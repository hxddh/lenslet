//! Lenslet says when a command failed of what an earlier run left in the
//! account, and going back to before that run lets it through. Each of
//! `v28.py`'s cases is run twice in an account of its own.
//!
//! `LENSLET_PYTHON=python3 cargo test -p lenslet --test v28 -- --ignored`

use std::{
    io::Read,
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use lenslet::{
    diagnosis::{Diagnosis, explain},
    engine::Engine,
    session::{Snapshot, TERMINAL_KEY},
    shell::Mark,
};

/// Run `case` as a command of the terminal: how it ended.
fn run(engine: &Engine, case: &str, pass: &str) -> i32 {
    let python = std::env::var("LENSLET_PYTHON").expect("LENSLET_PYTHON");
    let mark = engine.on_mark();
    mark(Mark::Start(format!("python v28.py {case}")));
    let mut child = Command::new("sh")
        .args(["-c", "exec \"$@\" 2>&1", "sh", &python])
        .args([concat!(env!("CARGO_MANIFEST_DIR"), "/tests/v28.py"), case])
        .env("PASS", pass)
        .env("COLUMNS", "80")
        .env_remove("CI")
        .env_remove("BUILD_NUMBER")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("AWS_ENDPOINT_URL", engine.endpoint())
        .env("AWS_ACCESS_KEY_ID", TERMINAL_KEY)
        .env("AWS_SECRET_ACCESS_KEY", "lenslet")
        .env("AWS_DEFAULT_REGION", "us-east-1")
        .stdout(Stdio::piped())
        .spawn()
        .expect("python");
    let mut out = child.stdout.take().unwrap();
    let mut buf = [0; 16 * 1024];
    while let Ok(n @ 1..) = out.read(&mut buf) {
        mark(Mark::Printed(buf[..n].to_vec()));
    }
    let exit = child.wait().unwrap().code().unwrap_or(1);
    mark(Mark::End(exit));
    exit
}

fn of_last(snap: &Snapshot) -> Option<Diagnosis> {
    explain(&snap.calls, snap.runs.last(), &snap.runs, &snap.resources).why
}

/// What Lenslet says of the last run: what was left and by whom, else the
/// error's code; of each of its failed tests, where they are told apart.
fn said(snap: &Snapshot) -> String {
    let of = |d: &Option<Diagnosis>| {
        let Some(d) = d else {
            return "nothing".into();
        };
        let left = d.left.as_ref().map(|left| {
            format!(
                "{} | {}",
                left.title(false),
                left.reason(false, "then").replace("python v28.py ", "")
            )
        });
        let root = snap.calls.iter().find(|c| c.seq == d.root).unwrap();
        let code = root.failure.as_ref().map_or("", |f| f.code.as_str());
        match left {
            Some(left) if d.left_over().is_some() => left,
            Some(left) => format!("{code} + {left}"),
            None => code.to_string(),
        }
    };
    let e = explain(&snap.calls, snap.runs.last(), &snap.runs, &snap.resources);
    if e.tests.is_empty() {
        return of(&e.why);
    }
    let tests = e
        .tests
        .iter()
        .map(|t| format!("{}: {}", t.name, of(&t.why)));
    let mut tests: Vec<_> = tests.collect();
    tests.sort();
    tests.join("\n")
}

/// Run `first`, then `second`, four pairs at once in accounts of their own,
/// and compare what is said of the second; where it `again` says to go back,
/// do, and see it pass.
fn explains(cases: &[(&'static str, &'static str, &'static str, bool)]) {
    let left = Arc::new(Mutex::new(cases.to_vec()));
    let wrong = Arc::new(Mutex::new(Vec::new()));
    let workers = (0..4).map(|_| {
        let (left, wrong) = (left.clone(), wrong.clone());
        std::thread::spawn(move || {
            loop {
                let Some((first, second, right, again)) = left.lock().unwrap().pop() else {
                    return;
                };
                let engine = Engine::start(0).expect("start the engine");
                run(&engine, first, "1");
                let exit = run(&engine, second, "2");
                let until = Instant::now() + Duration::from_secs(30);
                if right == "nothing" {
                    std::thread::sleep(Duration::from_secs(3));
                }
                let mut heard = said(&engine.snapshot());
                while heard != right && Instant::now() < until && right != "nothing" {
                    std::thread::sleep(Duration::from_millis(250));
                    heard = said(&engine.snapshot());
                }
                println!("{second} (exit {exit}): {heard}");
                let snap = engine.snapshot();
                let mut told = String::new();
                if heard != right || exit == 0 {
                    told = format!("{second}: {heard:?}, not {right:?} (exit {exit})\n");
                }
                let from = of_last(&snap)
                    .and_then(|d| d.left)
                    .filter(|l| l.again)
                    .and_then(|l| l.run);
                if from.is_some() != again {
                    told += &format!("{second}: goes back to {from:?}\n");
                } else if let Some(from) = from {
                    let went = pollster(engine.rewind(from));
                    let exit = run(&engine, second, "2");
                    if went.is_err() || exit != 0 {
                        told += &format!("{second}: after going back, exit {exit}\n");
                    }
                }
                if !told.is_empty() {
                    let snap = engine.snapshot();
                    told += &snap.runs.last().unwrap().printed;
                    for c in &snap.calls {
                        told += &format!(
                            "  #{} run {:?} {} {:?} {} {:?}\n",
                            c.seq,
                            c.run,
                            c.operation,
                            c.target,
                            c.status,
                            c.failure.as_ref().map(|f| &f.code),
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

fn pollster<T>(what: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(what)
}

#[test]
#[ignore = "needs LENSLET_PYTHON with boto3 and pytest"]
fn says_what_an_earlier_run_left() {
    let made = |what: &str, case: &str| -> &'static str {
        format!("{what} is already in the account | “{case}” made it, and nothing has deleted it since (then).").leak()
    };
    let of = |case: &'static str, right: &'static str| (case, case, right, true);
    let table = made("orders", "fixture_left");
    explains(&[
        of("table_left", made("orders", "table_left")),
        of("role_left", made("app", "role_left")),
        of("secret_left", made("db", "secret_left")),
        of("queue_changed", made("jobs", "queue_changed")),
        of("parameter_left", made("/shop/url", "parameter_left")),
        of(
            "item_left",
            "orders already has an item with id=\"o-1\" | “item_left” wrote it (then).",
        ),
        of(
            "count_left",
            "1 of what was read from orders is from before | “count_left” wrote it (then).",
        ),
        of(
            "only_count_left",
            "1 of what was read from orders is from before | “only_count_left” wrote it (then).",
        ),
        of(
            "message_left",
            "The message received from jobs is an earlier one | “message_left” sent it, and nothing has deleted it since (then).",
        ),
        of(
            "bucket_not_empty",
            "uploads still holds a.txt from before | “bucket_not_empty” put it there, and nothing has deleted it since (then).",
        ),
        of(
            "objects_left",
            "1 of what was read from uploads is from before | “objects_left” wrote it (then).",
        ),
        of(
            "rule_left",
            "The earlier rule orders-v1 delivers to audit too | “rule_left” made it, and nothing has deleted it since (then).",
        ),
        of(
            "trigger_left",
            "This trigger of w is already in the account | “trigger_left” made it, and nothing has deleted it since (then).",
        ),
        of(
            "old_code",
            "KeyError + This run did not update the code of price | “old_code” put the code there that runs now (then).",
        ),
        of(
            "old_policy",
            "AccessDeniedException + This run did not update the permissions of w-role | “old_policy” gave it the permissions it has now (then).",
        ),
        of(
            "fixture_left",
            format!("test_counts: {table}\ntest_saves: {table}").leak(),
        ),
    ]);
}

/// What another command set up on purpose, or the run did itself, was not
/// left by mistake.
#[test]
#[ignore = "needs LENSLET_PYTHON with boto3 and pytest"]
fn does_not_blame_what_was_meant() {
    explains(&[
        ("set_up", "reads_the_seed", "nothing", false),
        ("set_up", "takes_the_seed", "nothing", false),
        ("set_up", "calls_what_was_deployed", "KeyError", false),
        // True, but going back would undo the rest of what it set up.
        (
            "set_up",
            "makes_what_was_set_up",
            "orders is already in the account | “set_up” made it, and nothing has deleted it since (then).",
            false,
        ),
        (
            "makes_it_twice",
            "makes_it_twice",
            "ResourceInUseException",
            false,
        ),
        (
            "writes_it_twice",
            "writes_it_twice",
            "ConditionalCheckFailedException",
            false,
        ),
        ("counts_its_own", "counts_its_own", "nothing", false),
        ("updates_its_code", "updates_its_code", "KeyError", false),
    ]);
}
