//! Lenslet says what a command that does not end waits for, and why that does
//! not come; it says nothing of one that only has nothing to do. Each of
//! `v29.py`'s cases runs in an account of its own.
//!
//! `LENSLET_PYTHON=python3 cargo test -p lenslet --test v29 -- --ignored`

use std::{
    io::Read,
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use lenslet::{
    diagnosis::{Cause, explain},
    engine::Engine,
    session::{Snapshot, TERMINAL_KEY},
    shell::Mark,
};

/// Run `case` as a command of the terminal, what it prints read as it does.
fn start(engine: &Engine, case: &str) -> (Child, std::thread::JoinHandle<()>) {
    let python = std::env::var("LENSLET_PYTHON").expect("LENSLET_PYTHON");
    let mark = engine.on_mark();
    mark(Mark::Start(format!("python v29.py {case}")));
    let mut child = Command::new("sh")
        .args(["-c", "exec \"$@\" 2>&1", "sh", &python])
        .args([concat!(env!("CARGO_MANIFEST_DIR"), "/tests/v29.py"), case])
        .env("COLUMNS", "80")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("AWS_ENDPOINT_URL", engine.endpoint())
        .env("AWS_ACCESS_KEY_ID", TERMINAL_KEY)
        .env("AWS_SECRET_ACCESS_KEY", "lenslet")
        .env("AWS_DEFAULT_REGION", "us-east-1")
        .stdout(Stdio::piped())
        .spawn()
        .expect("python");
    let mut out = child.stdout.take().unwrap();
    let reads = std::thread::spawn(move || {
        let mut buf = [0; 16 * 1024];
        while let Ok(n @ 1..) = out.read(&mut buf) {
            mark(Mark::Printed(buf[..n].to_vec()));
        }
    });
    (child, reads)
}

/// What Lenslet says of the last run, in a few words.
fn said(snap: &Snapshot) -> String {
    let e = explain(&snap.calls, snap.runs.last(), &snap.runs, &snap.resources);
    let Some(d) = e.why else {
        return "nothing".into();
    };
    let root = snap.calls.iter().find(|c| c.seq == d.root).unwrap();
    let why = match &d.cause {
        Cause::Quiet(quiet) => format!("{} | {}", quiet.title(false), quiet.reason(false)),
        Cause::Missing(m) => match (&m.elsewhere, m.not_ready) {
            (Some((asked, there)), _) => format!("{} in {there}, not {asked}", m.name),
            (_, Some(_)) => format!("{} not ready", m.name),
            _ => format!("no {}", m.name),
        },
        Cause::Undelivered { what, .. } => lenslet::delivery::title(what, false),
        _ => root.failure.as_ref().map_or("?".into(), |f| f.code.clone()),
    };
    let how = match (d.waiting, d.unsure) {
        (Some(_), _) => "waits: ",
        (None, true) => "maybe ",
        (None, false) => "",
    };
    format!("{how}{why}")
}

/// Run each of `cases`, a few at once, and compare what is said of it: while
/// it runs and once it is stopped, or, of one that `ends`, then.
fn explains(ends: bool, cases: &[(&'static str, &'static str)]) {
    let left = Arc::new(Mutex::new(cases.to_vec()));
    let wrong = Arc::new(Mutex::new(Vec::new()));
    let workers = (0..5).map(|_| {
        let (left, wrong) = (left.clone(), wrong.clone());
        std::thread::spawn(move || {
            loop {
                let Some((case, right)) = left.lock().unwrap().pop() else {
                    return;
                };
                let engine = Engine::start(0).expect("start the engine");
                let (mut child, reads) = start(&engine, case);
                let end = |child: &mut Child, exit: Option<i32>| {
                    let status = child.wait().unwrap();
                    engine.on_mark()(Mark::End(exit.or(status.code()).unwrap_or(1)));
                };
                let mut reads = Some(reads);
                if ends {
                    reads.take().unwrap().join().unwrap();
                    end(&mut child, None);
                }
                let until = Instant::now() + Duration::from_secs(40);
                if right == "nothing" {
                    // (Long enough that it would have been said.)
                    std::thread::sleep(Duration::from_secs(if ends { 3 } else { 14 }));
                }
                let mut heard = said(&engine.snapshot());
                while heard != right && Instant::now() < until {
                    std::thread::sleep(Duration::from_millis(200));
                    heard = said(&engine.snapshot());
                }
                if heard != right {
                    let of = format!("{case}: {heard}\n    not {right}");
                    wrong.lock().unwrap().push(of);
                }
                if ends {
                    continue;
                }
                assert!(child.try_wait().unwrap().is_none(), "{case} ended");
                Command::new("kill")
                    .args(["-INT", &child.id().to_string()])
                    .status()
                    .unwrap();
                reads.take().unwrap().join().unwrap();
                end(&mut child, Some(130));
                let heard = said(&engine.snapshot());
                if heard != right {
                    let of = format!("{case}, stopped: {heard}\n    not {right}");
                    wrong.lock().unwrap().push(of);
                }
            }
        })
    });
    for worker in workers.collect::<Vec<_>>() {
        worker.join().unwrap();
    }
    let wrong = wrong.lock().unwrap();
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
#[ignore = "needs LENSLET_PYTHON with boto3"]
fn says_what_a_command_waits_for() {
    explains(
        false,
        &[
            ("retries_a_typo", "waits: no w01x"),
            (
                "waits_for_an_item",
                "waits: w02 has no item with id=\"o-7\" | Written to it: id=\"o-1\".",
            ),
            (
                "nobody_subscribed",
                "waits: The topic w03-done has no subscription | What was published to it went nowhere: w03 did not get it.",
            ),
            (
                "another_queue",
                "waits: Nothing was sent to w04-jobs | This command sent to w04-job.",
            ),
            (
                "filtered_out",
                "waits: The message to w05-done did not reach w05",
            ),
            (
                "in_flight",
                "waits: The message in w06 was received before, and not deleted | It stays hidden until its visibility timeout ends.",
            ),
            ("waits_for_an_object", "waits: no reports.csv"),
            ("another_region", "waits: w08 in eu-west-1, not us-east-1"),
            ("its_function_failed", "KeyError"),
        ],
    );
}

#[test]
#[ignore = "needs LENSLET_PYTHON with boto3"]
fn a_command_with_nothing_to_do_does_not_wait_for_a_reason() {
    explains(
        false,
        &[
            ("idle_worker", "nothing"),
            ("busy_worker", "nothing"),
            ("drained_worker", "nothing"),
            ("watches_a_state", "nothing"),
            ("looks_up_many", "nothing"),
            ("writes_on", "nothing"),
        ],
    );
}

#[test]
#[ignore = "needs LENSLET_PYTHON with boto3"]
fn says_where_a_table_is_and_that_it_is_not_ready() {
    explains(
        true,
        &[
            ("not_ready", "e01 not ready"),
            ("wrong_region", "e02 in us-east-1, not eu-west-1"),
            ("deleted", "no e03"),
            ("gave_up", "maybe no e04"),
            ("gave_up_of_its_own", "nothing"),
        ],
    );
}
