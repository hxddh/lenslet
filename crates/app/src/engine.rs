//! Lenslet's engine: the embedded emulator, the endpoint in front of it, the
//! session it records into, and the resource inventory. It runs on threads
//! of its own; the window holds an [`Engine`] and reads snapshots.

use crate::{
    emulator::Emulator,
    replay::{Replay, Replayed},
    resources::{self, Contents, Refresher},
    server,
    session::{Basis, Resource, Session, Snapshot},
};

/// The port Lenslet listens on unless `LENSLET_PORT` says otherwise; when it
/// is taken, Lenslet takes a free one.
pub const DEFAULT_PORT: u16 = 4510;
pub const ACCOUNT: &str = "000000000000";
pub const REGION: &str = "us-east-1";

/// Request handling runs the emulator's generated deserializers, which need
/// a deeper stack than tokio's default (AWS Emulator's binary uses the same).
const WORKER_STACK: usize = 16 * 1024 * 1024;

#[derive(Clone)]
pub struct Engine {
    pub port: u16,
    emulator: Emulator,
    session: Session,
    refresher: Refresher,
    runtime: tokio::runtime::Handle,
    /// Per-engine random Bearer token authenticating `/_lenslet/v1/*`.
    inspect_token: std::sync::Arc<str>,
    /// Shared drop guard: shuts down background tasks, detaches the observer,
    /// and removes window announcement/token files when the last handle drops.
    shutdown: std::sync::Arc<Shutdown>,
    /// A rewind is under way.
    rewinding: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// How far the account being rebuilt is.
    progress: crate::replay::Progress,
    /// Where this window keeps its account, once it does.
    keeper: std::sync::Arc<std::sync::OnceLock<Keeper>>,
}

struct Shutdown {
    port: u16,
    emulator: Emulator,
    stop: tokio::sync::watch::Sender<bool>,
    announced_base: std::sync::Mutex<Option<std::path::PathBuf>>,
}

impl Drop for Shutdown {
    fn drop(&mut self) {
        let _ = self.stop.send(true);
        crate::observe::detach(self.emulator.identity());
        if let Some(base) = self
            .announced_base
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            crate::windows::remove(&base, self.port);
        }
    }
}

/// Generate a random 128-bit lowercase hex Bearer token for `/_lenslet/v1/*`.
fn new_inspect_token() -> String {
    let mut bytes = [0u8; 16];
    let filled = std::fs::File::open("/dev/urandom")
        .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut bytes))
        .is_ok();
    if !filled {
        use std::hash::{BuildHasher, Hasher};
        for chunk in bytes.chunks_mut(8) {
            let mut h = std::collections::hash_map::RandomState::new().build_hasher();
            h.write_u64(crate::session::now_ms());
            h.write_u32(std::process::id());
            let v = h.finish().to_le_bytes();
            chunk.copy_from_slice(&v[..chunk.len()]);
        }
    }
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(32);
    for b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// The kept account's file, and how many changes it holds.
struct Keeper {
    dir: std::path::PathBuf,
    kept: std::sync::Mutex<u64>,
}

impl Keeper {
    /// Write the account down if it changed since it last was. An account
    /// that grew too large to keep leaves the file as it was: what made it
    /// before is still worth having, an empty one is not.
    fn write(&self, session: &Session) {
        let mut kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        let changes = session.log_changes();
        if changes == *kept {
            return;
        }
        let Ok(log) = session.log() else { return };
        if crate::account::keep(&self.dir, &log).is_ok() {
            *kept = changes;
        }
    }
}

/// Whether this window keeps the account in Lenslet's own file.
#[derive(Clone, Debug, PartialEq)]
pub enum Keeping {
    /// It does; the account kept as Lenslet last ran, if any, and when.
    Here(Option<(std::path::PathBuf, std::time::SystemTime)>),
    /// Another Lenslet window does.
    Elsewhere,
    /// There is nowhere to keep it.
    Off,
}

/// How soon after a change the account is kept, at the soonest.
const KEEP_EVERY: std::time::Duration = std::time::Duration::from_secs(5);

/// How long to rest before keeping the account again, after keeping it took
/// `took`: ten times that, so a large account is written seldom while calls
/// keep changing it; never sooner than [`KEEP_EVERY`].
pub fn keep_rest(took: std::time::Duration) -> std::time::Duration {
    (took * 10).max(KEEP_EVERY)
}

impl Engine {
    /// Start the emulator and the endpoint on `port`; on the default port,
    /// a free one when it is taken.
    pub fn start(port: u16) -> Result<Engine, String> {
        let chosen =
            (port != 0 && port != DEFAULT_PORT) || std::env::var_os("LENSLET_PORT").is_some();
        // `127.0.0.1`, and `[::1]` where the machine has IPv6: `localhost`
        // is either.
        let (listener, listener_v6) = server::bind_both(port, chosen)?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let endpoint = format!("http://127.0.0.1:{port}");
        let emulator = Emulator::new(&endpoint);
        let session = Session::default();
        let refresher = Refresher::default();
        let inspect_token: std::sync::Arc<str> = new_inspect_token().into();
        let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
        crate::observe::attach(emulator.identity(), session.clone(), refresher.clone());
        let (handle_tx, handle_rx) = std::sync::mpsc::channel();
        let background = (
            emulator.clone(),
            session.clone(),
            refresher.clone(),
            inspect_token.clone(),
            stop_rx,
        );
        std::thread::Builder::new()
            .name("lenslet-engine".into())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(4)
                    .thread_stack_size(WORKER_STACK)
                    .enable_all()
                    .build()
                    .expect("start the engine runtime");
                let _ = handle_tx.send(runtime.handle().clone());
                let (emulator, session, refresher, token, stop_rx) = background;
                runtime.block_on(async move {
                    let listener = tokio::net::TcpListener::from_std(listener).expect("listen");
                    tokio::spawn(refresher.clone().run(emulator.clone(), session.clone()));
                    tokio::spawn(crate::functions::watch(emulator.clone(), session.clone()));
                    tokio::spawn(crate::executions::watch(emulator.clone(), session.clone()));
                    tokio::spawn(crate::outside::watch(session.clone()));
                    if let Some(v6) =
                        listener_v6.and_then(|l| tokio::net::TcpListener::from_std(l).ok())
                    {
                        tokio::spawn(server::serve(
                            v6,
                            emulator.clone(),
                            session.clone(),
                            refresher.clone(),
                            token.clone(),
                            stop_rx.clone(),
                        ));
                    }
                    server::serve(listener, emulator, session, refresher, token, stop_rx).await;
                });
                runtime.shutdown_timeout(std::time::Duration::from_millis(200));
            })
            .map_err(|e| e.to_string())?;
        let runtime = handle_rx.recv().map_err(|e| e.to_string())?;
        let shutdown = std::sync::Arc::new(Shutdown {
            port,
            emulator: emulator.clone(),
            stop: stop_tx,
            announced_base: std::sync::Mutex::new(None),
        });
        Ok(Engine {
            port,
            emulator,
            session,
            refresher,
            runtime,
            inspect_token,
            shutdown,
            rewinding: Default::default(),
            progress: Default::default(),
            keeper: Default::default(),
        })
    }

    /// The port from `LENSLET_PORT`, else [`DEFAULT_PORT`].
    pub fn port_from_env() -> u16 {
        std::env::var("LENSLET_PORT")
            .ok()
            .and_then(|p| p.parse().ok())
            .unwrap_or(DEFAULT_PORT)
    }

    pub fn endpoint(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// The Bearer token required to authenticate local `/_lenslet/v1/*` calls.
    pub fn inspect_token(&self) -> &str {
        &self.inspect_token
    }

    pub fn snapshot(&self) -> Snapshot {
        self.session.snapshot()
    }

    /// The session, when it changed since `version`.
    pub fn snapshot_since(&self, version: Option<u64>) -> Option<Snapshot> {
        self.session.snapshot_since(version)
    }

    pub fn call_count(&self) -> usize {
        self.session.call_count()
    }

    /// A new, empty AWS account. Building the engine takes a moment, on the
    /// engine's threads; calls until it is ready go to the old account, and
    /// the session starts over once the new one serves. The future says when.
    pub fn fresh(&self) -> impl Future<Output = Result<(), String>> + use<> {
        let (emulator, session, refresher) = (
            self.emulator.clone(),
            self.session.clone(),
            self.refresher.clone(),
        );
        // A rewind or an opening account would go on filling the new one.
        let busy = self.take_turn();
        self.answer(async move {
            let _busy = busy?;
            let router = tokio::task::spawn_blocking(Emulator::build)
                .await
                .map_err(|_| "could not start a new engine".to_string())?;
            // The engine and the session change over together.
            let (old, new) = (emulator.identity(), router.identity());
            emulator.swap_with(router, || {
                session.fresh();
                crate::observe::attach(new, session.clone(), refresher.clone());
                Ok(())
            })?;
            crate::observe::detach(old);
            refresher.poke();
            Ok(())
        })
    }

    /// Run `work` on the engine's threads; the future is its answer.
    fn answer<T, F>(&self, work: F) -> impl Future<Output = Result<T, String>> + use<T, F>
    where
        T: Send + 'static,
        F: Future<Output = Result<T, String>> + Send + 'static,
    {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.runtime.spawn(async move {
            let _ = tx.send(work.await);
        });
        async move {
            rx.await
                .unwrap_or_else(|_| Err("the engine stopped".into()))
        }
    }

    /// Be the one replacing the account, until what this answers is dropped.
    fn take_turn(&self) -> Result<Turn, String> {
        if self
            .rewinding
            .swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            return Err(BUSY.to_string());
        }
        Ok(Turn {
            busy: self.rewinding.clone(),
            progress: self.progress.clone(),
            session: self.session.clone(),
        })
    }

    /// Build the account again from `basis`, on an engine of its own, and
    /// have it take over. Until it does, calls go to the account as it was,
    /// and what they change is sent to the new one as well: nothing your code
    /// writes after asking is lost, whichever way the account is replaced.
    fn replace(
        &self,
        basis: Box<dyn FnOnce() -> Result<Basis, String> + Send>,
    ) -> impl Future<Output = Result<Replayed, String>> + use<> {
        let (emulator, session, refresher) = (
            self.emulator.clone(),
            self.session.clone(),
            self.refresher.clone(),
        );
        // What your code does from here on is meant for the new account.
        let turn = self
            .take_turn()
            .inspect(|turn| turn.session.begin_rebuild());
        self.answer(async move {
            let turn = turn?;
            let (log, rebuilding) = session.rebuild(basis()?)?;
            let mut replay = Replay::start(&emulator, &turn.progress).await?;
            replay.history(&log).await;
            let mut rounds = 0;
            let replayed = loop {
                // Your code keeps writing faster than it is caught up with:
                // its next calls wait for the new account.
                rounds += 1;
                if rounds == CATCH_UP_ROUNDS {
                    session.hold(true);
                }
                let meanwhile = session.meanwhile()?;
                if !meanwhile.is_empty() {
                    replay.meanwhile(&meanwhile).await;
                }
                match take_over(&emulator, &session, &refresher, replay, &rebuilding) {
                    Ok(replayed) => break replayed,
                    Err(behind) => replay = behind,
                }
            };
            drop(turn);
            refresher.poke();
            Ok(replayed)
        })
    }

    /// How far the account being rebuilt (a rewind, an opened account) is:
    /// the calls sent again so far, of how many.
    /// The calls found failed after their run ended, since last asked.
    pub fn late_failures(&self) -> Vec<usize> {
        self.session.take_late()
    }

    pub fn rebuild_progress(&self) -> Option<(usize, usize)> {
        *self.progress.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// What the terminal's shell says about its commands: each one a run.
    pub fn on_mark(&self) -> crate::shell::OnMark {
        let session = self.session.clone();
        std::sync::Arc::new(move |mark| match mark {
            crate::shell::Mark::In(dir) => session.run_in(dir),
            crate::shell::Mark::Start(command) => {
                session.start_run(command);
            }
            crate::shell::Mark::Printed(text) => session.printed(&text),
            crate::shell::Mark::End(exit) => session.end_run(exit),
        })
    }

    /// Clear the list of calls; the resources stay.
    pub fn clear(&self) {
        self.session.clear();
    }

    /// Look at what exists again now.
    pub fn refresh(&self) {
        self.refresher.poke();
    }

    /// The IAM policy for every permission this session used.
    pub fn policy(&self) -> String {
        let accesses: Vec<_> = self.permissions().into_iter().map(|p| p.access).collect();
        lenslet_core::policy::compile(&accesses)
    }

    /// Every permission the session's calls needed, with those calls.
    pub fn permissions(&self) -> Vec<crate::session::Permission> {
        self.session.permissions()
    }

    /// The variables that point SDKs and the AWS CLI at Lenslet, from any
    /// shell.
    pub fn env_vars(&self) -> Vec<(&'static str, String)> {
        self.vars(crate::session::EXTERNAL_KEY)
    }

    /// The variables of the built-in terminal: its own access key, so its
    /// commands' calls are told from everyone else's.
    pub fn terminal_vars(&self) -> Vec<(&'static str, String)> {
        let mut vars = self.vars(crate::session::TERMINAL_KEY);
        // (Not in what is copied: it is this window's alone, and what is
        // pasted in a `.env` outlives it. The command line reads the file.)
        vars.push(("LENSLET_TOKEN", self.inspect_token.to_string()));
        vars
    }

    fn vars(&self, key: &str) -> Vec<(&'static str, String)> {
        vec![
            ("AWS_ENDPOINT_URL", self.endpoint()),
            // `lenslet diagnosis` and the like read this window, whichever
            // port it has.
            ("LENSLET_ENDPOINT", self.endpoint()),
            ("AWS_REGION", REGION.into()),
            ("AWS_DEFAULT_REGION", REGION.into()),
            ("AWS_ACCESS_KEY_ID", key.into()),
            ("AWS_SECRET_ACCESS_KEY", "lenslet".into()),
            // A profile's `ignore_configured_endpoint_urls` would send the
            // calls to AWS itself.
            ("AWS_IGNORE_CONFIGURED_ENDPOINT_URLS", "false".into()),
        ]
    }

    /// What to paste into a shell so SDKs and the AWS CLI talk to Lenslet.
    pub fn env(&self) -> String {
        self.env_vars()
            .into_iter()
            .map(|(name, value)| format!("export {name}={value}\n"))
            .collect()
    }

    /// What `resource` holds, fetched on the engine's threads.
    pub fn contents(
        &self,
        service: &'static str,
        resource: Resource,
    ) -> impl Future<Output = Contents> + use<> {
        let emulator = self.emulator.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.runtime.spawn(async move {
            let _ = tx.send(resources::contents(&emulator, service, &resource).await);
        });
        async move { rx.await.unwrap_or_default() }
    }

    /// Put the account back as it was before the run `run` started: a new,
    /// empty engine, and every call from outside that changed the account
    /// before then sent to it again, in order, and what Lenslet allowed roles
    /// since. What the account did in response (deliveries, functions)
    /// happens again too, unrecorded. The engine is built on its own and
    /// serves once it is done: until then, calls go to the account as it was.
    /// Answers how many calls were sent again, and how many of them failed.
    ///
    /// What your code writes after asking, to the account as it was, is in
    /// the one it gets too; the runs started since are not undone.
    pub fn rewind(&self, run: u64) -> impl Future<Output = Result<Replayed, String>> + use<> {
        self.replace(Box::new(move || Ok(Basis::BeforeRun(run))))
    }

    /// Allow `role` what `accesses` need, then put the account back as it
    /// was before `run`, with that allowed: the command can be run again as
    /// if it had been from the start.
    pub fn grant_and_rewind(
        &self,
        role: String,
        accesses: Vec<lenslet_core::access::Access>,
        run: u64,
    ) -> impl Future<Output = Result<Replayed, String>> + use<> {
        let engine = self.clone();
        async move {
            engine.grant(role, accesses).await?;
            engine.rewind(run).await
        }
    }

    /// Make `fix` in `region`, then put the account back as it was before
    /// `run`, with the fix (see [`Self::grant_and_rewind`]).
    pub fn fix_and_rewind(
        &self,
        fix: crate::fixes::Fix,
        region: Option<String>,
        run: u64,
    ) -> impl Future<Output = Result<Replayed, String>> + use<> {
        let engine = self.clone();
        async move {
            engine.fix_in(fix, region).await?;
            engine.rewind(run).await
        }
    }

    /// Keep the account in Lenslet's own file as it changes, and give back
    /// the one kept as Lenslet last ran (its file and when it was saved).
    /// One window keeps it at a time: another one keeps nothing, and is told
    /// so. For the window: an engine in a test keeps nothing.
    pub fn keep_account(&self) -> Keeping {
        let Some(base) = crate::account::kept_dir() else {
            return Keeping::Off;
        };
        let project = crate::account::project();
        let dir = crate::account::project_dir(&base, project.as_deref());
        // For the command line, run from any shell.
        let port = self.port;
        let token = self.inspect_token.clone();
        *self
            .shutdown
            .announced_base
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(base.clone());
        self.runtime.spawn_blocking(move || {
            let _ = crate::windows::announce(&base, &crate::windows::Window { port, project });
            let _ = crate::windows::write_token(&base, port, &token);
        });
        self.keep_account_in(dir)
    }

    /// [`Self::keep_account`], in `dir`.
    pub fn keep_account_in(&self, dir: std::path::PathBuf) -> Keeping {
        let Some(lock) = crate::account::claim(&dir) else {
            return Keeping::Elsewhere;
        };
        let last = crate::account::set_aside_last(&dir);
        let session = self.session.clone();
        let _ = self.keeper.set(Keeper {
            dir,
            kept: std::sync::Mutex::new(0),
        });
        let keeper = self.keeper.clone();
        self.runtime.spawn(async move {
            // Held as long as this window keeps the account.
            let _lock = lock;
            let mut rest = KEEP_EVERY;
            loop {
                tokio::time::sleep(rest).await;
                let (session, keeper) = (session.clone(), keeper.clone());
                let started = std::time::Instant::now();
                let _ = tokio::task::spawn_blocking(move || {
                    if let Some(keeper) = keeper.get() {
                        keeper.write(&session);
                    }
                })
                .await;
                rest = keep_rest(started.elapsed());
            }
        });
        Keeping::Here(last)
    }

    /// Keep the account now, not seconds from now: the window is closing.
    pub fn flush_account(&self) {
        if let Some(keeper) = self.keeper.get() {
            keeper.write(&self.session);
        }
    }

    /// The account as a file's text, to save it: made on the engine's
    /// threads (it can be large).
    pub fn save_account(&self) -> impl Future<Output = Result<String, String>> + use<> {
        self.save_account_to(None)
    }

    /// Save the account to `path` (or only make its text), on the engine's
    /// threads.
    pub fn save_account_to(
        &self,
        path: Option<std::path::PathBuf>,
    ) -> impl Future<Output = Result<String, String>> + use<> {
        let session = self.session.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.runtime.spawn_blocking(move || {
            let saved = session.log().map(|log| crate::account::to_json(&log));
            let _ = tx.send(match (saved, path) {
                (Ok(text), Some(path)) => crate::account::write_private(&path, text.as_bytes())
                    .map(|()| String::new())
                    .map_err(|e| e.to_string()),
                (saved, _) => saved,
            });
        });
        async move {
            rx.await
                .unwrap_or_else(|_| Err("the engine stopped".into()))
        }
    }

    /// Replace the account with the one saved in `text`: a new, empty
    /// engine, and the calls that made the saved one sent to it again; it
    /// serves once it is built.
    pub fn open_account(
        &self,
        text: String,
    ) -> impl Future<Output = Result<Replayed, String>> + use<> {
        self.replace(Box::new(move || {
            crate::account::from_json(&text).map(Basis::Saved)
        }))
    }

    /// Allow the role `role` what `accesses` need, as an inline policy (one
    /// per action, which each grant adds to). The change is part of the
    /// account: it is saved with it, stands through a rewind, and comes back
    /// when the role is created again.
    pub fn grant(
        &self,
        role: String,
        accesses: Vec<lenslet_core::access::Access>,
    ) -> impl Future<Output = Result<(), String>> + use<> {
        let (emulator, session, busy, refresher) = (
            self.emulator.clone(),
            self.session.clone(),
            self.rewinding.clone(),
            self.refresher.clone(),
        );
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.runtime.spawn(async move {
            // The account being rebuilt would not have it.
            if busy.load(std::sync::atomic::Ordering::SeqCst) {
                let _ = tx.send(Err(BUSY.to_string()));
                return;
            }
            let generation = session.generation();
            let result = resources::grant(&emulator, &role, &accesses).await;
            // An account built meanwhile took over without it.
            let result = result.and_then(|sent| {
                session
                    .keep(sent, generation)
                    .then_some(())
                    .ok_or_else(|| BUSY.to_string())
            });
            refresher.poke();
            let _ = tx.send(result);
        });
        async move {
            rx.await
                .unwrap_or_else(|_| Err("the engine stopped".into()))
        }
    }

    /// Take back Lenslet's change `key` (a grant, a fix): the account is
    /// built again from its history without it, so what stands is what
    /// your code made, and the rest of Lenslet's changes.
    pub fn revert(&self, key: String) -> impl Future<Output = Result<Replayed, String>> + use<> {
        self.replace(Box::new(move || Ok(Basis::Without(key))))
    }

    /// Make `fix` to the account. Like a grant it is part of the account:
    /// saved with it, standing through a rewind, made again when its
    /// resource is created again.
    pub fn fix(&self, fix: crate::fixes::Fix) -> impl Future<Output = Result<(), String>> + use<> {
        self.fix_in(fix, None)
    }

    /// Make `fix` to the account in `region` (defaulting to [`REGION`]).
    pub fn fix_in(
        &self,
        fix: crate::fixes::Fix,
        region: Option<String>,
    ) -> impl Future<Output = Result<(), String>> + use<> {
        let (emulator, session, busy, refresher) = (
            self.emulator.clone(),
            self.session.clone(),
            self.rewinding.clone(),
            self.refresher.clone(),
        );
        let region = region.unwrap_or_else(|| REGION.to_string());
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.runtime.spawn(async move {
            if busy.load(std::sync::atomic::Ordering::SeqCst) {
                let _ = tx.send(Err(BUSY.to_string()));
                return;
            }
            let generation = session.generation();
            let result = crate::fixes::make_in(&emulator, &fix, &region).await;
            // An account built meanwhile took over without it.
            let result = result.and_then(|sent| {
                session
                    .keep(sent, generation)
                    .then_some(())
                    .ok_or_else(|| BUSY.to_string())
            });
            refresher.poke();
            let _ = tx.send(result);
        });
        async move {
            rx.await
                .unwrap_or_else(|_| Err("the engine stopped".into()))
        }
    }

    /// What the function a call invoked did in that invocation (what it
    /// printed, how it ended), read on the engine's threads; `None` for a call
    /// that invoked none, or a run not logged yet.
    pub fn function_run(
        &self,
        call: &crate::session::Call,
    ) -> impl Future<Output = Option<crate::functions::Run>> + use<> {
        let emulator = self.emulator.clone();
        let invoked = crate::functions::invoked(call);
        let at_ms = call.at_ms;
        let region = call.region.clone().unwrap_or_else(|| REGION.to_string());
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.runtime.spawn(async move {
            let run = match invoked {
                Some((function, request_id)) => {
                    crate::functions::run_in(&emulator, &function, &request_id, at_ms, &region)
                        .await
                }
                None => None,
            };
            let _ = tx.send(run);
        });
        async move { rx.await.ok().flatten() }
    }

    /// An S3 object's text, fetched on the engine's threads.
    pub fn object_text(
        &self,
        bucket: String,
        key: String,
    ) -> impl Future<Output = Option<String>> + use<> {
        let emulator = self.emulator.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.runtime.spawn(async move {
            let _ = tx.send(resources::object_text(&emulator, &bucket, &key).await);
        });
        async move { rx.await.ok().flatten() }
    }
}

/// The one replacing the account. Dropped however that ends (done, refused,
/// a panic), the next may.
struct Turn {
    busy: std::sync::Arc<std::sync::atomic::AtomicBool>,
    progress: crate::replay::Progress,
    session: Session,
}

impl Drop for Turn {
    fn drop(&mut self) {
        self.session.give_up_rebuild();
        self.session.hold(false);
        crate::replay::set(&self.progress, None);
        self.busy.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

/// How many times what your code did meanwhile is caught up with before its
/// next calls are held back.
const CATCH_UP_ROUNDS: usize = 4;

/// The account `replay` built takes over, unless it is behind (your code
/// changed the one in use since): then it is given back.
fn take_over(
    emulator: &Emulator,
    session: &Session,
    refresher: &Refresher,
    replay: Replay,
    rebuilding: &crate::session::Rebuilding,
) -> Result<Replayed, Replay> {
    let (built, replayed) = (replay.built.clone(), replay.replayed);
    let (old, new) = (emulator.identity(), built.identity());
    let mut replay = Some(replay);
    // The engine, the session and its history change over together: what
    // arrives after belongs to the new one.
    let took = emulator.adopt(&built, || {
        let Some(mut done) = replay.take() else {
            return Err(String::new());
        };
        if !session.rebuilt(rebuilding, &mut done.history) {
            replay = Some(done);
            return Err(String::new());
        }
        // Its calls are news from here on: no longer the one being built,
        // then recorded.
        drop(done);
        crate::observe::attach(new, session.clone(), refresher.clone());
        Ok(())
    });
    match (took, replay) {
        (Err(_), Some(behind)) => Err(behind),
        _ => {
            crate::observe::detach(old);
            Ok(replayed)
        }
    }
}

/// Why the account cannot be rebuilt now.
const BUSY: &str = "Lenslet is rebuilding the account; try again when it is done.";

#[cfg(test)]
mod tests {
    use std::time::Duration;

    #[test]
    fn a_large_account_is_kept_seldom() {
        assert_eq!(
            super::keep_rest(Duration::from_millis(20)),
            super::KEEP_EVERY
        );
        // Keeping took two seconds: twenty before the next.
        assert_eq!(
            super::keep_rest(Duration::from_secs(2)),
            Duration::from_secs(20)
        );
    }
}
