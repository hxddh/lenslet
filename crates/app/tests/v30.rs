//! An upload of nothing does not hold up the next one on its connection; and
//! of several failed tests whose errors name no call, what went wrong inside
//! AWS is told as what may be why. Each of `v30.py`'s cases runs in an
//! account of its own.
//!
//! `LENSLET_PYTHON=python3 cargo test -p lenslet --test v30 -- --ignored`

use std::{
    io::{Read, Write},
    net::TcpStream,
    process::{Command, Output},
    time::{Duration, Instant},
};

use lenslet::{
    diagnosis::{Diagnosis, explain},
    engine::Engine,
    session::{Snapshot, TERMINAL_KEY},
    shell::Mark,
};

/// Run `case` as a command of the terminal.
fn run(engine: &Engine, case: &str) -> Output {
    let python = std::env::var("LENSLET_PYTHON").expect("LENSLET_PYTHON");
    let mark = engine.on_mark();
    mark(Mark::Start(format!("node --test # {case}")));
    let done = Command::new(python)
        .args([concat!(env!("CARGO_MANIFEST_DIR"), "/tests/v30.py"), case])
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .env("AWS_ENDPOINT_URL", engine.endpoint())
        .env("AWS_ACCESS_KEY_ID", TERMINAL_KEY)
        .env("AWS_SECRET_ACCESS_KEY", "lenslet")
        .env("AWS_DEFAULT_REGION", "us-east-1")
        .output()
        .expect("python");
    mark(Mark::Printed(done.stdout.clone()));
    mark(Mark::End(done.status.code().unwrap_or(1)));
    done
}

/// Each failed test, and what may have failed it.
fn said(snap: &Snapshot) -> Vec<String> {
    let why = |d: &Diagnosis| {
        let root = snap.calls.iter().find(|c| c.seq == d.root).unwrap();
        let code = root.failure.as_ref().map_or("?", |f| f.code.as_str());
        let maybe = if d.unsure { "maybe " } else { "" };
        format!("{maybe}{} {code}", root.operation)
    };
    explain(&snap.calls, snap.runs.last(), &snap.runs, &snap.resources)
        .tests
        .iter()
        .map(|t| {
            let whys: Vec<_> = t.why.iter().chain(&t.also).map(why).collect();
            format!("{}: {}", t.name, whys.join(", "))
        })
        .collect()
}

fn explains(case: &str, right: &[&str]) {
    let engine = Engine::start(0).expect("start the engine");
    let done = run(&engine, case);
    let err = String::from_utf8_lossy(&done.stderr);
    assert!(!err.contains("Traceback"), "{case}: {err}");
    // (A function's own error is read from its log a moment later.)
    let until = Instant::now() + Duration::from_secs(20);
    let mut heard = said(&engine.snapshot());
    while heard != right && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(200));
        heard = said(&engine.snapshot());
    }
    assert_eq!(heard, right, "{case}");
}

#[test]
#[ignore = "needs LENSLET_PYTHON with boto3"]
fn an_empty_upload_does_not_hold_up_the_next() {
    let engine = Engine::start(0).expect("start the engine");
    let started = Instant::now();
    let done = run(&engine, "uploads_nothing");
    let err = String::from_utf8_lossy(&done.stderr);
    assert!(done.status.success(), "{err}");
    assert!(started.elapsed() < Duration::from_secs(11), "{err}");
}

#[test]
fn a_request_that_waits_to_send_nothing_is_the_last_of_its_connection() {
    let engine = Engine::start(0).expect("start the engine");
    let port: u16 = engine
        .endpoint()
        .rsplit(':')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    let ask = |extra: &str| {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let wait = Some(Duration::from_secs(2));
        stream.set_read_timeout(wait).unwrap();
        let head = format!("PUT /a/b HTTP/1.1\r\nhost: 127.0.0.1:{port}\r\ncontent-length: 0\r\n");
        stream
            .write_all(format!("{head}{extra}\r\n").as_bytes())
            .unwrap();
        // Read to the end of the connection, if it ends.
        let mut answer = Vec::new();
        let ended = stream.read_to_end(&mut answer).is_ok();
        (String::from_utf8_lossy(&answer).to_lowercase(), ended)
    };
    let (answer, ended) = ask("expect: 100-continue\r\n");
    assert!(ended && answer.contains("connection: close"), "{answer}");
    let (answer, ended) = ask("");
    assert!(!ended && !answer.contains("connection: close"), "{answer}");
}

#[test]
#[ignore = "needs LENSLET_PYTHON with boto3"]
fn says_what_may_have_failed_several_tests() {
    let cases: [(&str, &[&str]); 4] = [
        (
            "two_say_nothing",
            &[
                "stores a: maybe PutItem AccessDeniedException",
                "stores b: maybe PutItem AccessDeniedException",
            ],
        ),
        (
            "two_reasons",
            &[
                "stores a: maybe PutItem AccessDeniedException, maybe Invoke KeyError",
                "prices b: maybe PutItem AccessDeniedException, maybe Invoke KeyError",
            ],
        ),
        (
            "one_says_which",
            &[
                "stores a: maybe PutItem AccessDeniedException",
                "reads order: GetItem ResourceNotFoundException",
                "stores b: maybe PutItem AccessDeniedException",
            ],
        ),
        ("their_own_fault", &["adds up: ", "sorts: "]),
    ];
    std::thread::scope(|all| {
        for (case, right) in cases {
            all.spawn(move || explains(case, right));
        }
    });
}
