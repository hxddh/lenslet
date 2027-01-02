//! `lenslet run -- <command>`: a command of any terminal, run against the
//! open window as one typed in its own.

use std::{
    io::{Read, Write},
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use serde_json::{Value, json};

use crate::{
    inspect::{http_request, print_diagnosis_to, resolve_window},
    session::{Session, TERMINAL_KEY},
};

/// As much of what it printed as is kept: an error is at the end.
const PRINTED: usize = 64 * 1024;

/// Ends the runs whose `lenslet run` was killed, and so never said they ended.
pub async fn watch(session: Session) {
    loop {
        tokio::time::sleep(Duration::from_secs(2)).await;
        session.end_lost_runs(there);
    }
}

/// Whether the process `pid` is there (0: it did not say which it is).
fn there(pid: u32) -> bool {
    #[cfg(unix)]
    if let Some(pid) = i32::try_from(pid).ok().filter(|&pid| pid > 0) {
        // SAFETY: signal 0 is sent to nobody; it only asks.
        let asked = unsafe { libc::kill(pid, 0) };
        return asked == 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH);
    }
    let _ = pid;
    true
}

/// Run the command in `args` (`[--json] [--] <command>…`) with a run and an
/// access key of its own, and say why it failed when it does. Its exit status
/// is the command's.
pub fn exec(args: &[String]) -> i32 {
    let mut as_json = false;
    let mut args = args;
    while let Some((first, rest)) = args.split_first() {
        match first.as_str() {
            "--json" => as_json = true,
            "--" => {
                args = rest;
                break;
            }
            other if other.starts_with('-') => {
                eprintln!("lenslet run: unknown option '{other}' (the command goes after `--`)");
                return 2;
            }
            _ => break,
        }
        args = rest;
    }
    let Some((program, given)) = args.split_first() else {
        eprintln!("lenslet run: expected a command (e.g. `lenslet run -- pytest`)");
        return 2;
    };

    let (window, token) = match resolve_window() {
        Ok(found) => found,
        Err(e) => {
            eprintln!("lenslet run: {e}");
            return 1;
        }
    };
    let ask = |method: &str, path: &str, body: Option<Value>| {
        let body = body.map(|b| b.to_string().into_bytes());
        http_request(
            &window,
            method,
            &format!("/_lenslet/v1/{path}"),
            body.as_deref(),
            token.as_deref(),
            Duration::from_secs(10),
        )
    };
    let here = std::env::var("AWS_ACCESS_KEY_ID").is_ok_and(|key| key == TERMINAL_KEY);
    let started = ask(
        "POST",
        "runs/start",
        Some(json!({
            "command": args.join(" "),
            "dir": std::env::current_dir().ok(),
            "pid": std::process::id(),
            "here": here,
        })),
    );
    let started: Value = match started {
        Ok((200, body)) => serde_json::from_str(&body).unwrap_or_default(),
        Ok((status, body)) => {
            eprintln!("lenslet run: failed to start run ({status}): {body}");
            return 1;
        }
        Err(e) => {
            eprintln!("lenslet run: {e}");
            return 1;
        }
    };
    let (Some(run), Some(key), Some(app)) = (
        started["runId"].as_u64(),
        started["accessKeyId"].as_str(),
        started["appId"].as_str(),
    ) else {
        eprintln!("lenslet run: the open window is another version of Lenslet");
        return 1;
    };

    let mut command = Command::new(program);
    command.args(given).stdin(Stdio::inherit());
    let endpoint = format!("http://{}:{}", window.0, window.1);
    surround(&mut command, &endpoint, key, app, |name| {
        std::env::var(name).ok().filter(|v| !v.is_empty())
    });
    let (exit, printed) = match watched(command, as_json) {
        Ok(ended) => ended,
        Err(e) => {
            let said = format!("lenslet run: failed to start '{program}': {e}");
            eprintln!("{said}");
            let missing = e.kind() == std::io::ErrorKind::NotFound;
            (if missing { 127 } else { 126 }, said.into_bytes())
        }
    };
    let _ = ask(
        "POST",
        &format!("runs/{run}/end"),
        Some(json!({ "exit": exit, "printed": String::from_utf8_lossy(&printed) })),
    );

    if (as_json || exit != 0)
        && let Ok((200, said)) = ask("GET", &format!("diagnosis?run={run}"), None)
    {
        if as_json {
            println!("{said}");
        } else if let Ok(v) = serde_json::from_str::<Value>(&said) {
            let explains = !v["cause"].is_null()
                || v["tests"].as_array().is_some_and(|t| !t.is_empty())
                || v["run"]["reachedAws"] == true
                || v["run"]["ownKeyCalls"].as_u64() > Some(0);
            if explains {
                eprintln!("\n--- Lenslet diagnosis (run #{run}) ---");
                print_diagnosis_to(&v, &mut std::io::stderr());
            }
        }
    }
    exit
}

/// What is around `command`: Lenslet's endpoint and the run's key, as in the
/// built-in terminal, and none of the user's own credentials or endpoints.
/// The Region is the user's where they set one (`theirs`).
fn surround(
    command: &mut Command,
    endpoint: &str,
    key: &str,
    app: &str,
    theirs: impl Fn(&str) -> Option<String>,
) {
    for name in crate::shell::DROPPED {
        command.env_remove(name);
    }
    for (name, _) in std::env::vars_os() {
        if name
            .to_str()
            .is_some_and(|n| n.starts_with("AWS_ENDPOINT_URL_"))
        {
            command.env_remove(name);
        }
    }
    let region = theirs("AWS_REGION")
        .or_else(|| theirs("AWS_DEFAULT_REGION"))
        .unwrap_or_else(|| crate::engine::REGION.into());
    command
        .env("AWS_ENDPOINT_URL", endpoint)
        .env("LENSLET_ENDPOINT", endpoint)
        .env("AWS_ACCESS_KEY_ID", key)
        .env("AWS_SECRET_ACCESS_KEY", "lenslet")
        .env("AWS_REGION", &region)
        .env(
            "AWS_DEFAULT_REGION",
            theirs("AWS_DEFAULT_REGION").unwrap_or(region),
        )
        .env("AWS_EC2_METADATA_DISABLED", "true")
        .env("AWS_IGNORE_CONFIGURED_ENDPOINT_URLS", "false")
        .env("AWS_PAGER", "");
    // Its calls say whose they are, whatever keys its code sets.
    if theirs("AWS_SDK_UA_APP_ID").is_none_or(|id| id.starts_with("lenslet-run-")) {
        command.env("AWS_SDK_UA_APP_ID", app);
    }
}

/// What was heard of a command so far.
struct Heard {
    printed: Vec<u8>,
    at: Instant,
}

/// Run `command`, showing what it prints as it does, to its end: its exit
/// status, and the end of what it printed. With `aside`, what it prints goes
/// to the error output, the other being for the answer.
fn watched(mut command: Command, aside: bool) -> std::io::Result<(i32, Vec<u8>)> {
    let heard = Arc::new(Mutex::new(Heard {
        printed: Vec::new(),
        at: Instant::now(),
    }));
    let (out, err) = streams(&mut command, aside)?;
    signals::hear();
    let mut child = command.spawn()?;
    signals::to(child.id());
    // (Its ends of the streams go with it: theirs is the last.)
    drop(command);
    let mut pumps = Vec::new();
    let sources = [
        (
            out.or_else(|| child.stdout.take().map(|s| Box::new(s) as Source)),
            aside,
        ),
        (
            err.or_else(|| child.stderr.take().map(|s| Box::new(s) as Source)),
            true,
        ),
    ];
    for (source, to_err) in sources {
        let Some(source) = source else { continue };
        let heard = heard.clone();
        pumps.push(std::thread::spawn(move || pump(source, to_err, &heard)));
    }
    let status = child.wait()?;
    signals::to(0);
    // What it left running may hold the streams open for as long as it likes.
    let ended = Instant::now();
    while !pumps.iter().all(|p| p.is_finished()) {
        let quiet = ended.max(heard.lock().unwrap_or_else(|e| e.into_inner()).at);
        if quiet.elapsed() > Duration::from_millis(300) {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let printed = std::mem::take(&mut heard.lock().unwrap_or_else(|e| e.into_inner()).printed);
    Ok((code(status), printed))
}

/// The status a shell would give.
fn code(status: std::process::ExitStatus) -> i32 {
    #[cfg(unix)]
    if let Some(signal) = std::os::unix::process::ExitStatusExt::signal(&status) {
        return 128 + signal;
    }
    status.code().unwrap_or(1)
}

type Source = Box<dyn Read + Send>;

fn pump(mut source: Source, to_err: bool, heard: &Mutex<Heard>) {
    let mut chunk = [0u8; 8192];
    loop {
        let n = match source.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            // (A terminal's other side closed.)
            Err(_) => break,
        };
        if to_err {
            let _ = std::io::stderr().write_all(&chunk[..n]);
        } else {
            let mut out = std::io::stdout();
            let _ = out.write_all(&chunk[..n]).and_then(|()| out.flush());
        }
        let mut heard = heard.lock().unwrap_or_else(|e| e.into_inner());
        heard.at = Instant::now();
        heard.printed.extend_from_slice(&chunk[..n]);
        if heard.printed.len() > 2 * PRINTED {
            let over = heard.printed.len() - PRINTED;
            heard.printed.drain(..over);
        }
    }
}

/// Give `command` its output streams. Where Lenslet's own is a terminal, so
/// is the command's: it prints as it goes, and in color.
#[cfg(unix)]
fn streams(
    command: &mut Command,
    aside: bool,
) -> std::io::Result<(Option<Source>, Option<Source>)> {
    use std::io::IsTerminal;
    let err = std::io::stderr().is_terminal();
    let out = if aside {
        err
    } else {
        std::io::stdout().is_terminal()
    };
    let (mut out_source, mut err_source) = (None, None);
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    if out {
        let (ours, theirs) = terminal::open(if aside { 2 } else { 1 })?;
        if err {
            // One terminal for both, in the order they are printed.
            command.stderr(theirs.try_clone()?);
        }
        command.stdout(theirs);
        out_source = Some(Box::new(ours) as Source);
    } else if err {
        let (ours, theirs) = terminal::open(2)?;
        command.stderr(theirs);
        err_source = Some(Box::new(ours) as Source);
    }
    Ok((out_source, err_source))
}

#[cfg(not(unix))]
fn streams(command: &mut Command, _: bool) -> std::io::Result<(Option<Source>, Option<Source>)> {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    Ok((None, None))
}

#[cfg(unix)]
mod terminal {
    use std::{
        fs::File,
        io::Read,
        os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
    };

    /// Our side of a terminal made for a command's output, as large as the
    /// one (`like`) it is shown in.
    pub struct Ours {
        side: File,
        like: RawFd,
        size: libc::winsize,
    }

    fn size(of: RawFd) -> libc::winsize {
        // SAFETY: a `winsize` is four integers, which the call fills in.
        unsafe {
            let mut size: libc::winsize = std::mem::zeroed();
            libc::ioctl(of, libc::TIOCGWINSZ, &mut size);
            size
        }
    }

    pub fn open(like: RawFd) -> std::io::Result<(Ours, OwnedFd)> {
        let mut size = size(like);
        let (mut ours, mut theirs) = (-1, -1);
        // SAFETY: both descriptors are new and ours alone; the structures are
        // plain data the calls read or fill in.
        unsafe {
            let (name, mode) = (std::ptr::null_mut(), std::ptr::null_mut());
            if libc::openpty(&mut ours, &mut theirs, name, mode, &mut size) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            libc::fcntl(ours, libc::F_SETFD, libc::FD_CLOEXEC);
            libc::fcntl(theirs, libc::F_SETFD, libc::FD_CLOEXEC);
            // The real terminal does what is to be done with the text.
            let mut mode: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(theirs, &mut mode) == 0 {
                mode.c_oflag &= !libc::OPOST;
                libc::tcsetattr(theirs, libc::TCSANOW, &mode);
            }
            let side = File::from_raw_fd(ours);
            Ok((Ours { side, like, size }, OwnedFd::from_raw_fd(theirs)))
        }
    }

    impl Read for Ours {
        fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
            let n = self.side.read(into)?;
            // Resized meanwhile.
            let now = size(self.like);
            if (now.ws_row, now.ws_col) != (self.size.ws_row, self.size.ws_col) {
                self.size = now;
                // SAFETY: as in `size`.
                unsafe { libc::ioctl(self.side.as_raw_fd(), libc::TIOCSWINSZ, &now) };
            }
            Ok(n)
        }
    }
}

/// Ctrl+C is the command's to answer: Lenslet waits for its end, and says
/// how it went. The terminal tells the command itself; what another program
/// tells Lenslet is told on.
#[cfg(unix)]
mod signals {
    use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

    static CHILD: AtomicI32 = AtomicI32::new(0);
    /// Whether Ctrl+C reaches Lenslet and the command alike, where a signal
    /// does not say that the keyboard sent it.
    static TYPED: AtomicBool = AtomicBool::new(false);

    extern "C" fn tell(signal: libc::c_int, from: *mut libc::siginfo_t, _: *mut libc::c_void) {
        let keys = signal == libc::SIGINT || signal == libc::SIGQUIT;
        // SAFETY: the system passes what it knows of the signal; on Linux, one
        // from the keyboard is of no process.
        let typed = match cfg!(target_os = "linux") {
            true => unsafe { (*from).si_pid() == 0 },
            false => TYPED.load(Ordering::Relaxed),
        };
        let child = CHILD.load(Ordering::Relaxed);
        if child > 0 && !(keys && typed) {
            // SAFETY: `kill` may be called in a signal handler.
            unsafe { libc::kill(child, signal) };
        }
    }

    pub fn to(child: u32) {
        CHILD.store(i32::try_from(child).unwrap_or(0), Ordering::Relaxed);
    }

    pub fn hear() {
        // SAFETY: the handler does only what one may; a handled signal is the
        // command's default again, and one ignored (`nohup`) stays so.
        unsafe {
            let typed = libc::isatty(0) == 1 && libc::tcgetpgrp(0) == libc::getpgrp();
            TYPED.store(typed, Ordering::Relaxed);
            for signal in [libc::SIGINT, libc::SIGQUIT, libc::SIGTERM, libc::SIGHUP] {
                let mut was: libc::sigaction = std::mem::zeroed();
                libc::sigaction(signal, std::ptr::null(), &mut was);
                if was.sa_sigaction == libc::SIG_IGN {
                    continue;
                }
                let mut now: libc::sigaction = std::mem::zeroed();
                let handler: extern "C" fn(_, _, _) = tell;
                now.sa_sigaction = handler as libc::sighandler_t;
                now.sa_flags = libc::SA_SIGINFO | libc::SA_RESTART;
                libc::sigaction(signal, &now, std::ptr::null_mut());
            }
        }
    }
}

#[cfg(not(unix))]
mod signals {
    pub fn to(_: u32) {}
    pub fn hear() {}
}

#[cfg(test)]
mod tests {
    use super::*;

    fn around(theirs: &[(&str, &str)]) -> std::collections::HashMap<String, Option<String>> {
        let mut command = Command::new("true");
        surround(
            &mut command,
            "http://127.0.0.1:1",
            "k",
            "lenslet-run-7",
            |name| {
                let found = theirs.iter().find(|(n, _)| *n == name);
                found.map(|(_, v)| v.to_string())
            },
        );
        let text = |s: &std::ffi::OsStr| s.to_string_lossy().into_owned();
        command
            .get_envs()
            .map(|(n, v)| (text(n), v.map(text)))
            .collect()
    }

    #[test]
    fn a_command_keeps_its_region_and_none_of_the_users_credentials() {
        let set = |v: &str| Some(v.to_string());
        let plain = around(&[]);
        assert_eq!(plain["AWS_REGION"], set("us-east-1"));
        assert_eq!(plain["AWS_SDK_UA_APP_ID"], set("lenslet-run-7"));
        for name in ["AWS_PROFILE", "AWS_SESSION_TOKEN", "AWS_ROLE_ARN"] {
            assert_eq!(plain[name], None, "{name}");
        }
        let theirs = around(&[
            ("AWS_DEFAULT_REGION", "eu-west-1"),
            ("AWS_SDK_UA_APP_ID", "shop"),
        ]);
        assert_eq!(theirs["AWS_REGION"], set("eu-west-1"));
        assert_eq!(theirs["AWS_DEFAULT_REGION"], set("eu-west-1"));
        assert!(!theirs.contains_key("AWS_SDK_UA_APP_ID"));
    }

    #[cfg(unix)]
    #[test]
    fn a_command_ends_as_a_shell_would_say_whatever_it_leaves_running() {
        let run = |line: &str| {
            let mut command = Command::new("sh");
            command.args(["-c", line]);
            watched(command, true).unwrap()
        };
        let at = Instant::now();
        let (exit, printed) = run("echo said; sleep 20 & exit 3");
        assert_eq!((exit, printed.as_slice()), (3, &b"said\n"[..]));
        assert!(at.elapsed() < Duration::from_secs(5));
        assert_eq!(run("kill -9 $$").0, 137);
        assert!(!there(i32::MAX as u32) && there(std::process::id()) && there(0));
    }
}
