//! What v32's reasons come to for programs in Node and Go, whose SDKs print
//! their errors in words of their own.
//!
//! `npm install` in `tests/v32/node`, then
//! `cargo test -p lenslet --test v32_sdks -- --ignored`

use std::{path::Path, process::Command};

use lenslet::{
    diagnosis::{Cause, explain},
    engine::Engine,
    session::TERMINAL_KEY,
    shell::Mark,
};

const KEY: &str = "The key of orders is id | The item has no id. It has orderId.";
const NOT_THERE: &str = "orders has no item with id=\"USER#1\" | Written to it: id=\"user#1\".";

fn explains(language: &str, program: &[&str], file: &str, cases: &[(&str, &str)]) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/v32")
        .join(language);
    let mut wrong = Vec::new();
    for (case, right) in cases {
        let engine = Engine::start(0).expect("start the engine");
        let mark = engine.on_mark();
        mark(Mark::Start(format!("{} {case}", program.join(" "))));
        let done = Command::new(program[0])
            .args(&program[1..])
            .arg(case)
            .current_dir(&dir)
            .env("AWS_ENDPOINT_URL", engine.endpoint())
            .env("AWS_ACCESS_KEY_ID", TERMINAL_KEY)
            .env("AWS_SECRET_ACCESS_KEY", "lenslet")
            .env("AWS_REGION", "us-east-1")
            .output()
            .expect(program[0]);
        mark(Mark::Printed(done.stderr.clone()));
        mark(Mark::End(done.status.code().unwrap_or(1)));
        let printed = String::from_utf8_lossy(&done.stderr);
        assert!(!done.status.success(), "{case} is to fail");
        let snap = engine.snapshot();
        let why = explain(&snap.calls, snap.runs.last(), &snap.runs, &snap.resources).why;
        let heard = match why {
            // (That it printed the error makes it sure.)
            Some(d) if d.unsure && !matches!(d.cause, Cause::Quiet(_)) => "unsure".into(),
            Some(d) => match d.cause {
                Cause::Refused(r) => format!("{} | {}", r.title(false), r.reason(false)),
                Cause::Quiet(q) => format!("{} | {}", q.title(false), q.reason(false)),
                other => format!("{other:?}"),
            },
            None => "nothing".into(),
        };
        if heard != *right {
            wrong.push(format!("{case}: {heard}\n  not: {right}\n{printed}"));
        }
        if *case == "thrown" || *case == "panics" {
            let place = lenslet::failures::last_place(&printed).expect("a place");
            assert!(place.file.ends_with(file), "{place:?}");
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
#[ignore = "needs node, and the SDK installed"]
fn from_node() {
    let cases = [
        ("thrown", KEY),
        ("message_only", KEY),
        ("not_there", NOT_THERE),
    ];
    explains("node", &["node", "main.mjs"], "main.mjs", &cases);
}

#[test]
#[ignore = "needs go"]
fn from_go() {
    let cases = [("fatal", KEY), ("panics", KEY), ("not_there", NOT_THERE)];
    explains("go", &["go", "run", "."], "main.go", &cases);
}
