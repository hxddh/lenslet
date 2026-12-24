//! Lenslet blames the right failure. A script handles failures all the time;
//! the one it ended with is in what it printed. Each of `v24.py`'s cases is
//! run as the terminal runs it, in an account of its own.
//!
//! `LENSLET_PYTHON=python3 cargo test -p lenslet --test v24 -- --ignored`

use std::{
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use lenslet::{
    diagnosis::{Cause, Diagnosis, diagnose},
    engine::Engine,
    fixes::Fix,
    session::{Call, Snapshot, TERMINAL_KEY},
    shell::Mark,
};

fn python(engine: &Engine, case: &str, key: &str) -> Command {
    let python = std::env::var("LENSLET_PYTHON").expect("LENSLET_PYTHON");
    let mut command = Command::new(python);
    command
        .args([concat!(env!("CARGO_MANIFEST_DIR"), "/tests/v24.py"), case])
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("AWS_ENDPOINT_URL", engine.endpoint())
        .env("AWS_ACCESS_KEY_ID", key)
        .env("AWS_SECRET_ACCESS_KEY", "lenslet")
        .env("AWS_DEFAULT_REGION", "us-east-1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

/// Run `case` as a command of the terminal: how it ended.
fn run(engine: &Engine, case: &str) -> i32 {
    let mark = engine.on_mark();
    mark(Mark::Start(format!("python v24.py {case}")));
    let out = python(engine, case, TERMINAL_KEY).output().expect("python");
    mark(Mark::Printed([&out.stdout[..], &out.stderr[..]].concat()));
    let exit = out.status.code().unwrap_or(1);
    mark(Mark::End(exit));
    exit
}

fn diagnosed(snap: &Snapshot) -> Option<Diagnosis> {
    diagnose(&snap.calls, snap.runs.last(), &snap.runs, &snap.resources)
}

fn call(snap: &Snapshot, seq: usize) -> &Call {
    snap.calls.iter().find(|c| c.seq == seq).expect("a call")
}

/// What Lenslet says of the last run, in a line: the operations down to the
/// failure, then the title a person would read, or the error's code.
fn said(snap: &Snapshot) -> String {
    let Some(d) = diagnosed(snap) else {
        return "nothing".into();
    };
    let steps: Vec<_> = d.chain.iter().map(|s| &*call(snap, *s).operation).collect();
    let root = call(snap, d.root);
    let why = match &d.cause {
        Cause::Undelivered { what, .. } => lenslet::delivery::title(what, false),
        Cause::NotAllowed { role, .. } => format!("allow {}", role.as_deref().unwrap_or("?")),
        Cause::Missing(m) => format!("no {}", m.name),
        Cause::ApiGateway { status } => format!("API Gateway {status}"),
        _ => root
            .failure
            .as_ref()
            .map_or(String::new(), |f| f.code.clone()),
    };
    let unsure = if d.unsure { "maybe " } else { "" };
    format!("{unsure}{}: {why}", steps.join(" > "))
}

/// Run each case on its own, four at once, and compare what is said of it.
/// What a function did is told a moment after it ran, so an answer may take a
/// while; silence has to last.
fn explains(cases: &[(&'static str, &'static str)]) {
    let left = Arc::new(Mutex::new(cases.to_vec()));
    let wrong = Arc::new(Mutex::new(Vec::new()));
    let workers = (0..4).map(|_| {
        let (left, wrong) = (left.clone(), wrong.clone());
        std::thread::spawn(move || {
            loop {
                let Some((case, right)) = left.lock().unwrap().pop() else {
                    return;
                };
                let engine = Engine::start(0).expect("start the engine");
                let exit = run(&engine, case);
                let until = Instant::now() + Duration::from_secs(10);
                if right == "nothing" {
                    std::thread::sleep(Duration::from_secs(3));
                }
                let mut heard = said(&engine.snapshot());
                while heard != right && right != "nothing" && Instant::now() < until {
                    std::thread::sleep(Duration::from_millis(250));
                    heard = said(&engine.snapshot());
                }
                println!("{case} (exit {exit}): {heard}");
                if heard != right || (exit == 0) != case.ends_with("_passed") {
                    let snap = engine.snapshot();
                    let mut told = format!("{case}: {heard:?}, not {right:?}\n");
                    if let Some(run) = snap.runs.last() {
                        told += &run.printed;
                    }
                    for c in snap.calls.iter() {
                        told += &format!(
                            "  #{} run {:?} id {} in {:?} {} {:?} {} {:?} {:?}\n",
                            c.seq,
                            c.run,
                            c.id,
                            c.parent,
                            c.operation,
                            c.target,
                            c.status,
                            c.failure.as_ref().map(|f| &f.code),
                            c.undelivered,
                        );
                    }
                    wrong.lock().unwrap().push(told);
                }
            }
        })
    });
    for worker in workers.collect::<Vec<_>>() {
        worker.join().expect("a worker");
    }
    let wrong = wrong.lock().unwrap();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
#[ignore = "needs LENSLET_PYTHON with boto3"]
fn blames_the_failure_the_command_ended_with() {
    explains(&[
        ("ensure_then_typo", "PutItem: no ordres"),
        ("ensure_then_own_bug", "nothing"),
        ("last_handled_then_own_bug", "nothing"),
        ("logged_then_own_bug", "nothing"),
        ("lock_then_typo", "PutItem: no ordres"),
        (
            "handled_then_denied_function",
            "Invoke > PutItem: allow e06f-role",
        ),
        (
            "handled_then_filtered",
            "Publish > SendMessage: The message to e07t did not reach e07q",
        ),
        ("retried_then_typo", "PutItem: no ordres"),
        ("chained", "PutItem: no ordres"),
        ("own_message", "maybe PutItem: no ordres"),
        ("waiter", "maybe DescribeTable: no ordres"),
        ("handled_and_passed", "nothing"),
        ("handled_in_a_function", "Invoke: KeyError"),
        ("wrapped_in_a_function", "Invoke > Scan: no e41"),
    ]);
}

#[test]
#[ignore = "needs LENSLET_PYTHON with boto3"]
fn follows_a_run_wherever_it_went() {
    explains(&[
        ("keys_of_its_own", "PutItem: no ordres"),
        ("stream_function_fails", "PutItem > Invoke: KeyError"),
        ("kinesis_function_fails", "PutRecord > Invoke: KeyError"),
        (
            "machine_function_denied",
            "StartExecution > Invoke > PutItem: allow s03f-role",
        ),
        (
            "http_api_not_allowed",
            "Invoke > Invoke: API Gateway cannot invoke a01",
        ),
        ("http_api_no_route", "Invoke: API Gateway 404"),
        (
            "rest_api_not_allowed",
            "Invoke > Invoke: API Gateway cannot invoke a03",
        ),
    ]);
}

#[test]
#[ignore = "needs LENSLET_PYTHON with boto3"]
fn hears_what_went_wrong_in_silence() {
    explains(&[
        ("event_not_json", "PutEvents: MalformedDetail"),
        (
            "batch_entry_too_long",
            "SendMessageBatch: InvalidParameterValue",
        ),
        (
            "sent_twice",
            "SendMessage > SendMessage: p03.fifo took the message for a duplicate and dropped it",
        ),
        (
            "queue_trigger_filter",
            "SendMessage > Invoke: The trigger of p04f filtered out what came from p04",
        ),
        (
            "stream_trigger_filter",
            "PutItem > Invoke: The trigger of p05f filtered out what came from p05",
        ),
        (
            "another_bus",
            "PutEvents > SendMessage: The event went to another bus than the rule p06 is on",
        ),
        (
            "rule_disabled",
            "PutEvents > SendMessage: The rule p07 is disabled, so the event did not reach p07",
        ),
        ("filtered_as_meant", "nothing"),
        ("other_bus_and_own", "nothing"),
        ("entries_sent_again", "nothing"),
    ]);
}

/// A program that was calling before the command, and goes on while it runs,
/// is not the command, though it signs with a key the terminal does not know.
#[test]
#[ignore = "needs LENSLET_PYTHON with boto3"]
fn another_programs_calls_are_not_the_runs() {
    let engine = Engine::start(0).expect("start the engine");
    let start = |key| python(&engine, "slow", key).spawn().expect("python");
    let mut other = start("test");
    let until = Instant::now() + Duration::from_secs(20);
    while engine.snapshot().calls.is_empty() {
        assert!(Instant::now() < until, "the other program never called");
        std::thread::sleep(Duration::from_millis(20));
    }
    let mark = engine.on_mark();
    mark(Mark::Start("python v24.py slow".into()));
    let mut own = start("dev");
    other.wait().unwrap();
    own.wait().unwrap();
    mark(Mark::End(1));
    let snap = engine.snapshot();
    let run = snap.runs.last().unwrap();
    let of = |id| snap.calls.iter().filter(|c| c.run == id).count();
    assert_eq!((of(Some(run.id)), of(None)), (2, 2));
    assert_eq!(run.own_keys, vec![("test".to_string(), 1)]);
}

/// Where the function keeps API Gateway out, allowing it is one click.
#[test]
#[ignore = "needs LENSLET_PYTHON with boto3"]
fn lets_the_api_in() {
    let engine = Engine::start(0).expect("start the engine");
    assert_ne!(run(&engine, "http_api_not_allowed"), 0);
    let snap = engine.snapshot();
    let id = snap.runs.last().unwrap().id;
    let d = diagnosed(&snap).expect("a cause");
    let Cause::Undelivered { fix: Some(fix), .. } = d.cause else {
        panic!("{d:?}");
    };
    assert!(matches!(&fix, Fix::Invoke { function, .. } if function == "a01"));
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(engine.fix_and_rewind(fix, d.region, id))
        .expect("fix and rewind");
    let exit = run(&engine, "http_api_not_allowed");
    let snap = engine.snapshot();
    assert_eq!(exit, 0, "{}", snap.runs.last().unwrap().printed);
}
