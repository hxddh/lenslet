//! The calls AWS makes inside the emulator: a bucket's notification invoking
//! a function, the function's own SDK calls, a topic delivering to a queue, a
//! rule reaching its target. The router tells the observer about every call
//! it serves; the ones made in-process (callback depth 1 and more) are
//! recorded as internal calls, under the call they happened inside.
//!
//! While an account is rebuilt (a rewind, an opened account), its calls go
//! to an engine of its own, and what that engine does is not recorded; the
//! account in use goes on being recorded as ever, its background work (a
//! queue's poller invoking a function) included. The router names the engine
//! each call is made in.
//!
//! The parent is found two ways. On the same task: a call from outside is
//! served inside [`within`], which holds a stack of the calls in progress on
//! that task. Across tasks: every call from outside carries an X-Ray tracing
//! header (Lenslet adds one when the caller did not), which AWS carries onto
//! everything the call causes, deliveries made later included; a call on a
//! chain hangs under the chain's innermost call still in progress, else under
//! the call from outside that started the chain.

use std::{
    cell::RefCell,
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};

use bytes::Bytes;
use smithy_server_runtime::observer::{
    CallObserver, ObservedCall, Undelivered, Work, set_call_observer,
};

use crate::{
    resources::Refresher,
    server::{Answered, Sent, changes_resources, record},
    session::{Session, now_ms},
};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// The engine an account is being rebuilt on, until it is done: what it does
/// is never news, whatever the account in use does meanwhile. Every call is
/// told by the engine that made it (its router's identity), so the account
/// in use goes on being recorded, its pollers' calls included.
#[derive(Default)]
struct Offline {
    /// The engine being built, while one is.
    router: Option<u64>,
    /// The calls it has in progress.
    open: usize,
    /// When it last began or ended one, in ms since the epoch.
    last_ms: u64,
}

static OFFLINE: std::sync::LazyLock<Mutex<Offline>> = std::sync::LazyLock::new(Default::default);

fn offline() -> std::sync::MutexGuard<'static, Offline> {
    OFFLINE.lock().unwrap_or_else(|e| e.into_inner())
}

/// An account being rebuilt on the engine `router` names, while this lives.
pub struct Rebuild(());

impl Rebuild {
    pub fn start(router: u64) -> Rebuild {
        *offline() = Offline {
            router: Some(router),
            open: 0,
            last_ms: 0,
        };
        Rebuild(())
    }

    /// An id for a call sent to the engine being built.
    pub fn call(&self) -> u64 {
        next_id()
    }

    /// The engine being built has nothing of its own in progress (a delivery,
    /// a function's run), and has done nothing for `quiet_ms`.
    pub fn settled(&self, quiet_ms: u64) -> bool {
        let offline = offline();
        offline.open == 0 && now_ms().saturating_sub(offline.last_ms) >= quiet_ms
    }
}

impl Drop for Rebuild {
    /// The engine is the account in use now, or gone: what it does from now
    /// on is recorded as any other.
    fn drop(&mut self) {
        *offline() = Offline::default();
    }
}

/// A fresh call id.
pub fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

tokio::task_local! {
    static STACK: RefCell<Vec<u64>>;
}

/// Run `work` as the call `id`: the calls it causes on this task name it.
pub async fn within<F: Future>(id: u64, work: F) -> F::Output {
    STACK.scope(RefCell::new(vec![id]), work).await
}

struct Open {
    parent: Option<u64>,
    started: Instant,
    at_ms: u64,
    /// The account it is recorded in: the engine's that made it; none for
    /// the engine being rebuilt, or one no longer serving.
    engine: Option<Recorder>,
    /// Made by the engine being rebuilt.
    offline: bool,
}

/// Where an engine's calls are recorded.
#[derive(Clone)]
struct Recorder {
    session: Session,
    refresher: Refresher,
}

struct Observer {
    /// The engines serving, by their router's identity.
    engines: Mutex<HashMap<u64, Recorder>>,
    open: Mutex<HashMap<u64, Open>>,
    chains: Mutex<Chains>,
}

/// The calls on each tracing chain.
#[derive(Default)]
struct Chains {
    /// The call from outside each chain started with, by the chain's root.
    started: HashMap<String, u64>,
    /// The calls on each chain still in progress, innermost last.
    open: HashMap<String, Vec<u64>>,
    /// The chain of each call in progress.
    chain_of: HashMap<u64, String>,
    /// The latest function invocation on each chain: a function runs after
    /// an asynchronous invocation returned, and its own calls hang under it.
    invoked: HashMap<String, u64>,
    /// The call that sent each SQS message, by the message's id.
    messages: HashMap<String, u64>,
}

impl Chains {
    /// The call that what happens on the chain `root` now hangs under.
    fn innermost(&self, root: &str) -> Option<u64> {
        self.open
            .get(root)
            .and_then(|open| open.last().copied())
            .or_else(|| self.invoked.get(root).copied())
            .or_else(|| self.started.get(root).copied())
    }
}

/// The X-Ray root of a tracing header: `Root=1-...;Parent=...` gives `1-...`.
pub fn trace_root(headers: &http::HeaderMap) -> Option<String> {
    root_of(headers.get("x-amzn-trace-id")?.to_str().ok()?)
}

fn root_of(value: &str) -> Option<String> {
    value
        .split(';')
        .find_map(|part| part.trim().strip_prefix("Root="))
        .map(str::to_string)
}

/// A tracing header for the call `id`, in X-Ray's form.
pub fn trace_header(id: u64) -> String {
    format!("Root=1-{:08x}-{:024x};Sampled=0", now_ms() / 1000, id)
}

/// Remember that the call from outside `id` starts the chain its request names.
pub fn chain_started(headers: &http::HeaderMap, id: u64) {
    if let (Some(root), Some(observer)) = (trace_root(headers), OBSERVER.get()) {
        let mut chains = observer.chains.lock().unwrap_or_else(|e| e.into_inner());
        if chains.started.len() > 100_000 {
            chains.started.clear();
        }
        chains.started.insert(root, id);
    }
}

static OBSERVER: std::sync::OnceLock<Arc<Observer>> = std::sync::OnceLock::new();

impl CallObserver for Observer {
    fn begin(&self, depth: u8, router: u64, headers: &mut http::HeaderMap, body: &[u8]) -> u64 {
        if depth == 0 {
            // Calls from outside are recorded where they arrive.
            return 0;
        }
        let id = next_id();
        let on_task = STACK
            .try_with(|stack| {
                let mut stack = stack.borrow_mut();
                let parent = stack.last().copied();
                stack.push(id);
                parent
            })
            .ok()
            .flatten();
        let engine = self
            .engines
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&router)
            .cloned();
        // On no chain, it starts one: what a function does hangs under its
        // invocation by it. A poller's invocation is on no task of yours
        // either: what it hands on says which call sent it.
        let sender = if trace_root(headers).is_none() {
            // (Whether to trace it stays the function's to say.)
            let chain = trace_header(id);
            let chain = chain.trim_end_matches(";Sampled=0");
            if let Ok(value) = http::HeaderValue::from_str(chain) {
                headers.insert("x-amzn-trace-id", value);
            }
            on_task
                .is_none()
                .then(|| self.sender_of(engine.as_ref(), body))
                .flatten()
        } else {
            None
        };
        let parent = {
            let mut chains = self.chains.lock().unwrap_or_else(|e| e.into_inner());
            let root = trace_root(headers);
            let on_chain = root.as_ref().and_then(|root| chains.innermost(root));
            if let Some(root) = root {
                chains.open.entry(root.clone()).or_default().push(id);
                chains.chain_of.insert(id, root);
            }
            on_task.or(on_chain).or(sender)
        };
        // Made by the engine being rebuilt, whatever it hangs under.
        let offline = {
            let mut offline = self::offline();
            let inside = offline.router == Some(router);
            if inside {
                offline.open += 1;
                offline.last_ms = now_ms();
            }
            inside
        };
        if let (Some(engine), Some(parent)) = (&engine, parent) {
            engine.session.link(id, parent);
        }
        self.open.lock().unwrap_or_else(|e| e.into_inner()).insert(
            id,
            Open {
                parent,
                started: Instant::now(),
                at_ms: now_ms(),
                engine,
                offline,
            },
        );
        id
    }

    fn abort(&self, token: u64, depth: u8) {
        if depth == 0 || token == 0 {
            return;
        }
        self.forget(token, false);
        self.close(token);
    }

    fn carry(&self, work: Work) -> Work {
        match STACK.try_with(|stack| stack.borrow().last().copied()) {
            Ok(Some(id)) => Box::pin(within(id, work)),
            _ => work,
        }
    }

    fn end(&self, token: u64, depth: u8, call: &ObservedCall<'_>) {
        self.note_messages(token, call);
        if depth == 0 || token == 0 {
            return;
        }
        self.forget(token, call.uri.path().ends_with("/invocations"));
        let Some(mut open) = self.close(token) else {
            return;
        };
        let Some(engine) = open.engine.clone() else {
            return;
        };
        // The poller took the message before its send had been answered.
        if open.parent.is_none() {
            open.parent = self.sender_of(Some(&engine), call.body);
        }
        let body = Bytes::copy_from_slice(call.body);
        let mut recorded = record(
            Sent {
                method: call.method,
                uri: call.uri,
                headers: call.headers,
            },
            &body,
            Answered {
                status: call.response.status(),
                headers: call.response.headers(),
            },
            call.response.body(),
            open.at_ms,
            open.started.elapsed().as_millis() as u64,
        );
        // AWS's own checks with nothing to hang under (S3 reading a function's
        // policy before it delivers) are plumbing, not part of any story.
        if open.parent.is_none() && !changes_resources(&recorded) {
            return;
        }
        // Nor is a function without a policy a failure of anyone's: the
        // service that asked says what it made of it (`undelivered`).
        if recorded.operation == "GetPolicy" && recorded.status == 404 {
            return;
        }
        recorded.id = token;
        recorded.parent = open.parent;
        recorded.internal = true;
        // The emulator's own requests carry no client of yours.
        recorded.client = None;
        if let Some(failure) = crate::executions::sync_failure(&recorded) {
            recorded.failure = Some(failure);
        }
        if changes_resources(&recorded) {
            engine.refresher.poke();
        }
        engine.session.record(recorded);
    }

    fn undelivered(&self, router: u64, trace: Option<&str>, what: Undelivered) {
        let engine = self
            .engines
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&router)
            .cloned();
        // (An account being rebuilt says nothing.)
        let Some(engine) = engine else { return };
        let on_task = STACK
            .try_with(|stack| stack.borrow().last().copied())
            .ok()
            .flatten();
        let parent = on_task.or_else(|| {
            let root = root_of(trace?)?;
            let chains = self.chains.lock().unwrap_or_else(|e| e.into_inner());
            chains.innermost(&root)
        });
        let Some(parent) = parent else { return };
        engine.kept_back(parent, what);
    }

    fn unhanded(&self, router: u64, record: &serde_json::Value, what: Undelivered) {
        let engine = self
            .engines
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&router)
            .cloned();
        let Some(engine) = engine else { return };
        if let Some(parent) = self.sender(Some(&engine), record) {
            engine.kept_back(parent, what);
            return;
        }
        // Taken before the call that sent it was answered: a moment later it
        // is known.
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let record = record.clone();
        runtime.spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            if let Some(parent) = observer().sender(Some(&engine), &record) {
                engine.kept_back(parent, what);
            }
        });
    }
}

impl Recorder {
    /// Record what was not passed on, under the call `parent` that sent it.
    fn kept_back(&self, parent: u64, what: Undelivered) {
        let id = next_id();
        let call = crate::delivery::call(id, Some(parent), what);
        // Refused by the destination's own answer: that call says so.
        if self.session.failed_inside(parent, &call) {
            return;
        }
        self.session.link(id, parent);
        self.session.record(call);
    }
}

/// The values of every `MessageId` in an SQS answer, JSON or XML.
fn message_ids(body: &str) -> impl Iterator<Item = &str> {
    body.split("MessageId").skip(1).filter_map(|rest| {
        let rest = rest.trim_start_matches(['"', ':', ' ', '>']);
        rest.split(['"', '<']).next().filter(|id| id.len() == 36)
    })
}

impl Observer {
    /// Remember which call sent the messages `call` sent, if it sent any.
    fn note_messages(&self, token: u64, call: &ObservedCall<'_>) {
        if !call.response.status().is_success() {
            return;
        }
        let sends = |bytes: &[u8]| bytes.windows(11).any(|w| w == b"SendMessage");
        let target = call.headers.get("x-amz-target");
        // (A form begins with its action; an object put in S3 can be large.)
        let form = &call.body[..call.body.len().min(4096)];
        if !target.map_or_else(|| sends(form), |t| sends(t.as_bytes())) {
            return;
        }
        // (A call from outside is told by its task.)
        let sender = match token {
            0 => STACK
                .try_with(|stack| stack.borrow().last().copied())
                .ok()
                .flatten(),
            token => Some(token),
        };
        let (Some(sender), Ok(answer)) = (sender, std::str::from_utf8(call.response.body())) else {
            return;
        };
        let mut chains = self.chains.lock().unwrap_or_else(|e| e.into_inner());
        if chains.messages.len() > 100_000 {
            chains.messages.clear();
        }
        for id in message_ids(answer) {
            chains.messages.insert(id.to_string(), sender);
        }
    }

    /// The call that sent the first record of the batch a poller hands a
    /// function.
    fn sender_of(&self, engine: Option<&Recorder>, event: &[u8]) -> Option<u64> {
        let event = std::str::from_utf8(event).ok()?;
        if !["\"aws:sqs\"", "\"aws:dynamodb\"", "\"aws:kinesis\""]
            .iter()
            .any(|source| event.contains(source))
        {
            return None;
        }
        let event: serde_json::Value = serde_json::from_str(event).ok()?;
        self.sender(engine, &event["Records"][0])
    }

    /// The call that sent `record`: a queue's message, a table's change, a
    /// stream's record.
    fn sender(&self, engine: Option<&Recorder>, record: &serde_json::Value) -> Option<u64> {
        match record["eventSource"].as_str()? {
            "aws:sqs" => {
                let id = record["messageId"].as_str()?;
                let chains = self.chains.lock().unwrap_or_else(|e| e.into_inner());
                chains.messages.get(id).copied()
            }
            "aws:dynamodb" => engine?.session.wrote(
                crate::delivery::name(record["eventSourceARN"].as_str()?),
                &record["dynamodb"]["Keys"],
            ),
            "aws:kinesis" => engine?
                .session
                .put_record(record["kinesis"]["sequenceNumber"].as_str()?),
            _ => None,
        }
    }

    /// The call `token` ended: the one still to record, if it is.
    fn close(&self, token: u64) -> Option<Open> {
        let open = self
            .open
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&token)?;
        if !open.offline {
            return Some(open);
        }
        let mut offline = offline();
        offline.open = offline.open.saturating_sub(1);
        offline.last_ms = now_ms();
        None
    }

    /// The call `token` is over: off its task's stack and its chain. A call
    /// to a function's invocations is where the function's own calls hang.
    fn forget(&self, token: u64, invocation: bool) {
        let _ = STACK.try_with(|stack| {
            let mut stack = stack.borrow_mut();
            if let Some(at) = stack.iter().rposition(|&id| id == token) {
                stack.truncate(at);
            }
        });
        let mut chains = self.chains.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(root) = chains.chain_of.remove(&token) {
            if let Some(open) = chains.open.get_mut(&root) {
                open.retain(|&id| id != token);
                if open.is_empty() {
                    chains.open.remove(&root);
                }
            }
            if invocation {
                if chains.invoked.len() > 100_000 {
                    chains.invoked.clear();
                }
                chains.invoked.insert(root, token);
            }
        }
    }
}

fn observer() -> &'static Arc<Observer> {
    OBSERVER.get_or_init(|| {
        let observer = Arc::new(Observer {
            engines: Mutex::new(HashMap::new()),
            open: Mutex::new(HashMap::new()),
            chains: Mutex::new(Chains::default()),
        });
        set_call_observer(Some(observer.clone()));
        observer
    })
}

/// Record the calls AWS makes inside the engine `router` names into
/// `session`, from now on.
pub fn attach(router: u64, session: Session, refresher: Refresher) {
    observer()
        .engines
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(router, Recorder { session, refresher });
}

/// The engine `router` names serves no longer (a new account took its
/// place): what it still does is no account's.
pub fn detach(router: u64) {
    observer()
        .engines
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&router);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An observer recording the engine `live` into `session`.
    fn observing(live: u64, session: &Session) -> Observer {
        let observer = Observer {
            engines: Mutex::new(HashMap::new()),
            open: Mutex::new(HashMap::new()),
            chains: Mutex::new(Chains::default()),
        };
        observer.engines.lock().unwrap().insert(
            live,
            Recorder {
                session: session.clone(),
                refresher: Refresher::default(),
            },
        );
        observer
    }

    /// An SQS poller's call to Lambda: made inside nothing, with no tracing.
    fn rootless(observer: &Observer, router: u64) -> u64 {
        let token = observer.begin(1, router, &mut http::HeaderMap::new(), b"{}");
        let (method, uri) = (
            http::Method::POST,
            http::Uri::from_static("/2015-03-31/functions/f/invocations"),
        );
        let response = http::Response::new(Bytes::from_static(b"{}"));
        observer.end(
            token,
            1,
            &ObservedCall {
                method: &method,
                uri: &uri,
                headers: &http::HeaderMap::new(),
                body: b"{}",
                response: &response,
            },
        );
        token
    }

    #[test]
    fn a_pollers_invocation_is_under_the_send_of_its_message() {
        let session = Session::default();
        let observer = observing(0x1000, &session);
        let id = "c1c23036-6013-453f-8322-7c1f50ca1934";
        let mut headers = http::HeaderMap::new();
        headers.insert(
            "x-amz-target",
            http::HeaderValue::from_static("AmazonSQS.SendMessage"),
        );
        let method = http::Method::POST;
        let call = |uri: &'static str, body: &'static [u8], answer: String, token: u64| {
            let response = http::Response::new(Bytes::from(answer));
            observer.end(
                token,
                1,
                &ObservedCall {
                    method: &method,
                    uri: &http::Uri::from_static(uri),
                    headers: &headers,
                    body,
                    response: &response,
                },
            );
        };
        let send = observer.begin(1, 0x1000, &mut headers.clone(), b"{}");
        call(
            "/",
            b"{}",
            format!(r#"{{"MD5OfMessageBody":"x","MessageId":"{id}"}}"#),
            send,
        );
        let event =
            format!(r#"{{"Records":[{{"messageId":"{id}","eventSource":"aws:sqs"}}]}}"#).leak();
        let mut given = http::HeaderMap::new();
        let invoke = observer.begin(1, 0x1000, &mut given, event.as_bytes());
        assert_eq!(
            observer.open.lock().unwrap()[&invoke].parent,
            Some(send),
            "the send of its message"
        );
        // What the function does hangs under its invocation.
        let does = observer.begin(1, 0x1000, &mut given.clone(), b"{}");
        assert_eq!(observer.open.lock().unwrap()[&does].parent, Some(invoke));
        let xml = format!("<SendMessageResult><MessageId>{id}</MessageId></SendMessageResult>");
        assert_eq!(message_ids(&xml).collect::<Vec<_>>(), [id]);
    }

    #[test]
    fn the_account_in_use_is_recorded_while_another_is_rebuilt() {
        let session = Session::default();
        let (live, building) = (0x1000, 0x2000);
        let observer = observing(live, &session);
        let rebuild = Rebuild::start(building);
        // The live account's poller invokes a function: recorded.
        let token = rootless(&observer, live);
        let calls = session.snapshot().calls;
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, token);
        assert!(calls[0].internal);
        // The engine being rebuilt does the same: not recorded, and while
        // its call is open it is not settled.
        let open = observer.begin(1, building, &mut http::HeaderMap::new(), b"{}");
        assert!(!rebuild.settled(0));
        observer.abort(open, 1);
        rootless(&observer, building);
        assert_eq!(session.snapshot().calls.len(), 1);
        assert!(rebuild.settled(0));
        // Once adopted, the rebuilt engine is the account in use, and the
        // one it replaced is no account's.
        drop(rebuild);
        observer.engines.lock().unwrap().insert(
            building,
            Recorder {
                session: session.clone(),
                refresher: Refresher::default(),
            },
        );
        observer.engines.lock().unwrap().remove(&live);
        rootless(&observer, building);
        rootless(&observer, live);
        assert_eq!(session.snapshot().calls.len(), 2);
    }
}
