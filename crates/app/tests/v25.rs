//! Lenslet explains each failed test by itself, and says what is known when a
//! read found nothing. Each of `v25.py`'s cases is run as the terminal runs
//! it, its output heard as it is printed, in an account of its own.
//!
//! `LENSLET_PYTHON=python3 cargo test -p lenslet --test v25 -- --ignored`

use std::{
    io::Read,
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use lenslet::{
    diagnosis::{Cause, Diagnosis, explain},
    engine::Engine,
    session::{Call, Snapshot, TERMINAL_KEY},
    shell::Mark,
};

fn python(engine: &Engine, case: &str) -> Command {
    let python = std::env::var("LENSLET_PYTHON").expect("LENSLET_PYTHON");
    let mut command = Command::new("sh");
    command
        .args(["-c", "exec \"$@\" 2>&1", "sh", &python])
        .args([concat!(env!("CARGO_MANIFEST_DIR"), "/tests/v25.py"), case])
        .env("COLUMNS", "80")
        // (pytest shows its list of failures whole there, and cut to the
        // terminal's width elsewhere.)
        .env_remove("CI")
        .env_remove("BUILD_NUMBER")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("AWS_ENDPOINT_URL", engine.endpoint())
        .env("AWS_ACCESS_KEY_ID", TERMINAL_KEY)
        .env("AWS_SECRET_ACCESS_KEY", "lenslet")
        .env("AWS_DEFAULT_REGION", "us-east-1")
        .stdout(Stdio::piped());
    command
}

/// Run `case` as a command of the terminal: how it ended.
fn run(engine: &Engine, case: &str) -> i32 {
    let mark = engine.on_mark();
    mark(Mark::Start(format!("python v25.py {case}")));
    let mut child = python(engine, case).spawn().expect("python");
    let mut out = child.stdout.take().unwrap();
    let mut buf = [0; 16 * 1024];
    while let Ok(n @ 1..) = out.read(&mut buf) {
        mark(Mark::Printed(buf[..n].to_vec()));
    }
    let exit = child.wait().unwrap().code().unwrap_or(1);
    mark(Mark::End(exit));
    exit
}

fn call(snap: &Snapshot, seq: usize) -> &Call {
    snap.calls.iter().find(|c| c.seq == seq).expect("a call")
}

/// What Lenslet says of the last run, or of each of its failed tests.
fn said(snap: &Snapshot) -> String {
    let e = explain(&snap.calls, snap.runs.last(), &snap.runs, &snap.resources);
    let of = |d: &Option<Diagnosis>| d.as_ref().map_or("nothing".into(), |d| why(snap, d));
    if e.tests.is_empty() {
        return of(&e.why);
    }
    let mut tests: Vec<_> = e
        .tests
        .iter()
        .map(|t| format!("{}: {}", t.name, of(&t.why)))
        .collect();
    // (Those run side by side end in any order.)
    if snap.runs.last().is_some_and(|r| r.tests[0].to.is_none()) {
        tests.sort();
    }
    tests.join(" | ")
}

/// The operations down to the failure, then the title a person would read,
/// or the error's code.
fn why(snap: &Snapshot, d: &Diagnosis) -> String {
    let steps: Vec<_> = d.chain.iter().map(|s| &*call(snap, *s).operation).collect();
    let root = call(snap, d.root);
    let why = match &d.cause {
        Cause::Undelivered { what, .. } => lenslet::delivery::title(what, false),
        Cause::NotAllowed { role, .. } => format!("allow {}", role.as_deref().unwrap_or("?")),
        Cause::Missing(m) => format!("no {}", m.name),
        Cause::Quiet(quiet) => {
            return format!(
                "{}: {} {}",
                steps[0],
                quiet.title(false),
                quiet.reason(false)
            );
        }
        Cause::NotEmulated => "not emulated".into(),
        Cause::KnownGap { .. } => "known gap".into(),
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
                let until = Instant::now() + Duration::from_secs(30);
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
#[ignore = "needs LENSLET_PYTHON with boto3 and pytest"]
fn explains_each_test_by_itself() {
    explains(&[
        (
            "t1_three_reasons",
            "test_a: PutItem: no ordres | test_b: Invoke > PutItem: allow t1bf-role | test_c: GetParameter: no /shop/key",
        ),
        ("t2_expected_function_error", "test_total: nothing"),
        ("t3_expected_404_of_the_api", "test_total: nothing"),
        (
            "t4_expected_404_then_filter",
            "test_notice: Publish > SendMessage: The message to t4t did not reach t4q",
        ),
        (
            "t5_unittest_two",
            "test_a: PutItem: no ordres | test_b: nothing",
        ),
        (
            "t6_aws_failure_then_assert",
            "test_a: PutItem: no ordres | test_b: nothing",
        ),
        (
            "t7_filter_and_typo",
            "test_a: Publish > SendMessage: The message to t7t did not reach t7q | test_b: PutItem: no ordres",
        ),
        (
            "t8_shared_fixture",
            "test_a: PutItem: no ordres | test_b: PutItem: no ordres",
        ),
        (
            "t9_all_pass_then_script_fails",
            "GetParameter: no /shop/key",
        ),
        (
            "t11_verbose",
            "T.test_a: PutItem: no ordres | T.test_c: GetParameter: no /shop/key",
        ),
        (
            "t12_no_tracebacks",
            "T.test_a: maybe PutItem: no ordres | T.test_c: maybe GetParameter: no /shop/key",
        ),
        (
            "t13_unittest_verbose",
            "test_a: PutItem: no ordres | test_c: GetParameter: no /shop/key",
        ),
        (
            "t10_same_reason_twice",
            "test_a: PutItem: no ordres | test_b: PutItem: no ordres",
        ),
    ]);
}

/// Where nothing says when each test ran, its own error does.
#[test]
#[ignore = "needs LENSLET_PYTHON with boto3, pytest, pytest-xdist, pytest-cov and pytest-sugar"]
fn explains_tests_however_they_are_run() {
    let each = |maybe: &str| {
        format!(
            "test_a: PutItem: no ordres | test_b: {maybe}Publish > SendMessage: The message to ut did not reach uq | test_c: GetParameter: no /shop/key"
        )
    };
    let (sure, maybe) = (each("").leak(), each("maybe ").leak());
    explains(&[
        ("u1_side_by_side", maybe),
        ("u2_coverage", sure),
        ("u3_sugar", maybe),
    ]);
}

#[test]
#[ignore = "needs LENSLET_PYTHON with boto3 and pytest"]
fn names_what_failed_and_not_what_was_handled() {
    explains(&[
        ("s1_server_logs_traceback", "PutItem: no ordres"),
        ("s2_server_handles_conflict", "nothing"),
        ("s3_failed_then_later_ok", "nothing"),
        ("p1_logged_retry_then_exit", "nothing"),
        ("p2_presigned_expired", "GetObject: no a.txt"),
        ("p3_upload_file", "PutObject: no p3nob"),
        (
            "p4_transaction",
            "TransactWriteItems: TransactionCanceledException",
        ),
        ("p5_stack_bad_name", "CreateStack: not emulated"),
        ("p6_stack_bad_role", "CreateStack: not emulated"),
        ("p7_function_calls_function", "Invoke > Invoke: KeyError"),
        ("p8_two_denied", "Invoke > PutItem: allow p8f-role"),
    ]);
}

#[test]
#[ignore = "needs LENSLET_PYTHON with boto3 and pytest"]
fn says_what_is_known_of_a_read_that_found_nothing() {
    explains(&[
        (
            "r1_get_missing_item",
            "GetItem: r1tb has no item with id=\"0-1\" Written to it: id=\"o-1\".",
        ),
        (
            "r2_number_as_text",
            "Scan: n in r2tb is of another type than asked for It is stored as a Number and compared with a String, which never match.",
        ),
        (
            "r3_one_page",
            "Scan: Only one page of r3tb was read The answer says there is more: ask again from where it ended, or use a paginator.",
        ),
        (
            "r4_delay",
            "ReceiveMessage: The message in r4 is still delayed It can be received 30 s after it is sent, and was asked for sooner.",
        ),
        (
            "r5_in_flight",
            "ReceiveMessage: The message in r5 was received before, and not deleted It stays hidden until its visibility timeout ends.",
        ),
        ("r6_batch_item_failures", "nothing"),
        (
            "r7_mapping_disabled",
            "SendMessage: The trigger of r7f is disabled What was sent to r7tb was not passed on.",
        ),
        ("r8_other_s3_event", "nothing"),
        (
            "r9_queue_taken_by_trigger",
            "ReceiveMessage: The trigger of r9f took the message from r9 A queue with a trigger is emptied by it.",
        ),
        (
            "r10_no_rule_matches_kind",
            "PutEvents > SendMessage: The event does not match the rule r10, so it did not reach r10",
        ),
        (
            "r11_query_wrong_region_empty",
            "ListObjectsV2: No object in r11b begins with “orders/” Written to it: Orders/1.",
        ),
        (
            "r12_other_item_written",
            "GetItem: r12 has no item with id=\"1\" Written to it: id=\"order#1\".",
        ),
    ]);
}

/// Each call goes to the test that made it, however quick they are.
#[test]
#[ignore = "needs LENSLET_PYTHON with boto3 and pytest"]
fn gives_each_call_to_its_test() {
    let engine = Engine::start(0).expect("start the engine");
    assert_eq!(run(&engine, "quick"), 1);
    let snap = engine.snapshot();
    let tests = &snap.runs.last().unwrap().tests;
    assert_eq!(tests.len(), 60, "{}", snap.runs.last().unwrap().printed);
    let mut wrong = Vec::new();
    for call in snap.calls.iter().filter(|c| c.operation == "PutParameter") {
        let at = tests.partition_point(|t| t.to <= Some(call.after));
        let name = call.target.as_deref().unwrap_or_default();
        if !name.ends_with(&format!("/{at}")) {
            wrong.push(format!("{name} in {at}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}

/// What a function died of, though AWS looked for its role in vain and went
/// on: its error and the line of its code.
#[test]
#[ignore = "needs LENSLET_PYTHON with boto3"]
fn a_functions_own_error_and_its_line() {
    let engine = Engine::start(0).expect("start the engine");
    assert_eq!(run(&engine, "crash_later"), 1);
    // (How one that nobody waited for ended is read from its log.)
    let deadline = Instant::now() + Duration::from_secs(30);
    let (snap, why) = loop {
        let snap = engine.snapshot();
        let e = explain(&snap.calls, snap.runs.last(), &snap.runs, &snap.resources);
        if let Some(why) = e.why {
            break (snap, why);
        }
        assert!(Instant::now() < deadline, "no reason: {:?}", snap.calls);
        std::thread::sleep(Duration::from_millis(250));
    };
    let blamed = call(&snap, why.root);
    assert_eq!(blamed.operation, "Invoke", "{blamed:?}");
    let thrown = lenslet::functions::thrown(blamed).expect("its own error");
    assert_eq!(thrown.said, "KeyError: 'price'");
    let place = thrown.place.expect("its line");
    assert_eq!((place.file.as_str(), place.line), ("index.py", 2));
    assert_eq!(thrown.code.as_deref(), Some("return event['price']"));
}

/// Each round of a runner that watches is a run, with its own calls.
#[test]
#[ignore = "needs LENSLET_PYTHON with boto3"]
fn each_round_is_a_run() {
    let engine = Engine::start(0).expect("start the engine");
    run(&engine, "rounds");
    let snap = engine.snapshot();
    let made: Vec<Vec<&str>> = snap
        .runs
        .iter()
        .map(|r| {
            let own = snap.calls.iter().filter(|c| c.run == Some(r.id));
            own.map(|c| c.operation.as_str()).collect()
        })
        .collect();
    let ended: Vec<_> = snap.runs.iter().map(|r| r.exit).collect();
    assert_eq!(ended, [Some(1), Some(0)], "{:?}", snap.runs);
    assert!(made[0].contains(&"PutItem") && !made[0].contains(&"CreateQueue"));
    assert!(made[1].contains(&"CreateQueue") && !made[1].contains(&"PutItem"));
}
