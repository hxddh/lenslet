//! A search that found nothing says why, and says nothing where that is not
//! known; a few failures are told by what lies behind the error. Each of
//! `v31.py`'s cases runs in an account of its own.
//!
//! `LENSLET_PYTHON=python3 cargo test -p lenslet --test v31 -- --ignored`

use std::{
    process::Command,
    time::{Duration, Instant},
};

use lenslet::{
    diagnosis::{Cause, explain},
    engine::Engine,
    session::{Snapshot, TERMINAL_KEY},
    shell::Mark,
};

/// What is said of the last command.
fn said(snap: &Snapshot) -> String {
    let why = explain(&snap.calls, snap.runs.last(), &snap.runs, &snap.resources).why;
    match why.map(|d| d.cause) {
        Some(Cause::Quiet(quiet)) => format!("{} | {}", quiet.title(false), quiet.reason(false)),
        Some(Cause::Missing(m)) => format!("{} | {}", m.name, m.told(false)),
        Some(Cause::BadAnswer { function, what }) => format!("{function} | {}", what.told(false)),
        Some(other) => format!("{other:?}"),
        None => "nothing".into(),
    }
}

fn explains(cases: &[(&str, &str)]) {
    let python = std::env::var("LENSLET_PYTHON").expect("LENSLET_PYTHON");
    let mut wrong = Vec::new();
    for (case, right) in cases {
        let engine = Engine::start(0).expect("start the engine");
        let mark = engine.on_mark();
        mark(Mark::Start(format!("python3 {case}.py")));
        let done = Command::new(&python)
            .args([concat!(env!("CARGO_MANIFEST_DIR"), "/tests/v31.py"), case])
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .env("PYTHONIOENCODING", "utf-8")
            .env("AWS_ENDPOINT_URL", engine.endpoint())
            .env("AWS_ACCESS_KEY_ID", TERMINAL_KEY)
            .env("AWS_SECRET_ACCESS_KEY", "lenslet")
            .env("AWS_DEFAULT_REGION", "us-east-1")
            .output()
            .expect("python");
        mark(Mark::Printed(done.stderr.clone()));
        mark(Mark::End(done.status.code().unwrap_or(1)));
        assert!(!done.status.success(), "{case} is to fail");
        // (A function's own error is read from its log a moment later.)
        let until = Instant::now() + Duration::from_secs(5);
        let mut heard = said(&engine.snapshot());
        while heard != *right && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(200));
            heard = said(&engine.snapshot());
        }
        if heard != *right {
            let printed = String::from_utf8_lossy(&done.stderr);
            let last = printed.lines().last().unwrap_or_default();
            wrong.push(format!("{case}: {heard}\n  not: {right}\n  ({last})"));
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
#[ignore = "needs LENSLET_PYTHON with boto3"]
fn a_search_of_a_table() {
    explains(&[
        (
            "key_in_capitals",
            "No item in events has pk = \"USER#1\" | Written to it: pk = \"user#1\".",
        ),
        (
            "sort_key",
            "No item in events has sk begins_with \"ORDER#\" | Written to it: sk = \"order#1\".",
        ),
        (
            "not_in_the_index",
            "The items in users have no email | An item without it is not in the index by-email. Did you mean Email?",
        ),
        (
            "index_leaves_out",
            "The index by-email leaves out name | users has it: read it from there, or project it into the index.",
        ),
        (
            "attribute_typo",
            "The items in goods have no stat | Did you mean state?",
        ),
        (
            "number_as_text",
            "price in goods is of another type than asked for | It is stored as a String and compared with a Number, which never match.",
        ),
        (
            "limit_before_filter",
            "Only one page of goods was read | The answer says there is more: ask again from where it ended, or use a paginator.",
        ),
        (
            "batch_leaves_out",
            "goods has no item with id=\"01\" | Written to it: id=\"1\".",
        ),
    ]);
}

#[test]
#[ignore = "needs LENSLET_PYTHON with boto3"]
fn a_search_of_anything_else() {
    explains(&[
        (
            "slash_first",
            "No object in logs-b begins with “/2026/01/” | Written to it: 2026/01/a.log.",
        ),
        (
            "stream_from_its_end",
            "clicks was read from its end | LATEST reads what is put afterwards, and it was put before: TRIM_HORIZON reads from the start.",
        ),
        (
            "trigger_too_late",
            "The trigger of copy was made after the write | It starts at LATEST: what orders got before is not passed on. Make it first, or start at TRIM_HORIZON.",
        ),
        (
            "deeper_parameter",
            "No parameter is directly under /shop/prod | /shop/prod/db/url is further down: ask with Recursive.",
        ),
        (
            "parameter_left_out",
            "/shop/key is not in this account | GetParameters leaves it out, and does not fail. Did you mean /shop/keys?",
        ),
        (
            "log_in_capitals",
            "No message in /app has “ERROR” | One says “Error: boom”: a filter tells capitals from small letters.",
        ),
    ]);
}

#[test]
#[ignore = "needs LENSLET_PYTHON with boto3"]
fn says_nothing_where_it_is_not_known() {
    explains(&[
        ("index_and_own_bug", "nothing"),
        ("either_or", "nothing"),
        ("empty_as_meant", "nothing"),
        ("list_of_what_was_deleted", "nothing"),
    ]);
}

#[test]
#[ignore = "needs LENSLET_PYTHON with boto3"]
fn a_step_further_than_the_error() {
    explains(&[
        (
            "encoded_key",
            "my+cat+%281%29.jpg | “my cat (1).jpg” is there: a key in an S3 event is encoded. Decode it first (unquote_plus in Python).",
        ),
        (
            "answers_no_text",
            "shape | Its body has to be a string: turn it into JSON text first.",
        ),
    ]);
}
