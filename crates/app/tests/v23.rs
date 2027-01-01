//! Lenslet says why a command failed: each of `v23.py`'s cases is a script
//! with one mistake in it, run as the terminal runs it, and what Lenslet
//! makes of it. And the other way about: what a filter kept back as it was
//! meant to is never given as a reason.
//!
//! `LENSLET_PYTHON=python3 cargo test -p lenslet --test v23 -- --ignored`

use std::time::{Duration, Instant};

use lenslet::{
    delivery::Withheld,
    diagnosis::{Cause, Diagnosis, diagnose},
    engine::Engine,
    session::Call,
    shell::Mark,
};

/// Run `case` in the engine as a command of the terminal: whether it
/// succeeded, and the run's id.
fn run(engine: &Engine, case: &str) -> (bool, u64) {
    let python = std::env::var("LENSLET_PYTHON").expect("LENSLET_PYTHON");
    let mark = engine.on_mark();
    mark(Mark::Start(format!("python v23.py {case}")));
    let out = std::process::Command::new(python)
        .args([concat!(env!("CARGO_MANIFEST_DIR"), "/tests/v23.py"), case])
        .env("AWS_ENDPOINT_URL", engine.endpoint())
        .env("AWS_ACCESS_KEY_ID", lenslet::session::TERMINAL_KEY)
        .env("AWS_SECRET_ACCESS_KEY", "lenslet")
        .env("AWS_DEFAULT_REGION", "us-east-1")
        .output()
        .expect("run python");
    mark(Mark::Printed(out.stderr.clone()));
    mark(Mark::End(out.status.code().unwrap_or(1)));
    let error = String::from_utf8_lossy(&out.stderr);
    println!(
        "{case}: {} {}",
        out.status,
        error.lines().last().unwrap_or_default()
    );
    let id = engine.snapshot().runs.last().expect("a run").id;
    (out.status.success(), id)
}

fn diagnosed(engine: &Engine, id: u64) -> Option<Diagnosis> {
    let snap = engine.snapshot();
    let run = snap.runs.iter().find(|r| r.id == id);
    diagnose(&snap.calls, run, &snap.runs, &snap.resources)
}

/// What Lenslet makes of `case`, once it is what `right` says: what a
/// function did is told a moment after it ran.
#[track_caller]
fn explains(engine: &Engine, case: &str, right: impl Fn(&Cause) -> bool) -> (u64, Diagnosis) {
    let (passed, id) = run(engine, case);
    assert!(!passed, "{case} should fail");
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        let diagnosis = diagnosed(engine, id);
        if let Some(d) = &diagnosis
            && right(&d.cause)
        {
            println!("  {:?}", d.cause);
            return (id, d.clone());
        }
        if Instant::now() > until {
            dump(engine, id);
            panic!("{case}: {diagnosis:#?}");
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn of_run(engine: &Engine, id: u64) -> Vec<std::sync::Arc<Call>> {
    let calls = engine.snapshot().calls;
    calls.into_iter().filter(|c| c.run == Some(id)).collect()
}

fn dump(engine: &Engine, id: u64) {
    for c in of_run(engine, id) {
        println!(
            "  #{} id={} in={:?} {}.{} {:?} {} {:?} {:?}",
            c.seq,
            c.id,
            c.parent,
            c.service,
            c.operation,
            c.target,
            c.status,
            c.failure.as_ref().map(|f| (&f.code, &f.message)),
            c.undelivered
        );
    }
}

/// Nothing is given as a reason, however long one waits.
#[track_caller]
fn says_nothing(engine: &Engine, case: &str, passes: bool) -> u64 {
    let (passed, id) = run(engine, case);
    assert_eq!(passed, passes, "{case}");
    std::thread::sleep(Duration::from_secs(3));
    let diagnosis = diagnosed(engine, id);
    if diagnosis.is_some() {
        dump(engine, id);
    }
    assert_eq!(diagnosis, None, "{case}");
    id
}

/// The names an undelivered cause is between, and whether it was refused.
fn between(cause: &Cause) -> Option<(&str, &str, bool)> {
    let Cause::Undelivered { what, .. } = cause else {
        return None;
    };
    Some((
        lenslet::delivery::name(&what.from),
        lenslet::delivery::name(&what.to),
        matches!(what.why, Withheld::Refused { .. }),
    ))
}

fn reason(d: &Diagnosis) -> String {
    match &d.cause {
        Cause::Undelivered { what, .. } => lenslet::delivery::reason(what, false),
        other => panic!("{other:?}"),
    }
}

/// The operations of a diagnosis' chain.
fn steps(engine: &Engine, id: u64, d: &Diagnosis) -> Vec<String> {
    let calls = of_run(engine, id);
    let step = |seq: &usize| calls.iter().find(|c| c.seq == *seq);
    let steps = d.chain.iter().filter_map(step);
    steps.map(|c| c.operation.clone()).collect()
}

fn message(engine: &Engine, d: &Diagnosis) -> String {
    let snap = engine.snapshot();
    let root = snap.calls.iter().find(|c| c.seq == d.root).unwrap();
    let f = root.failure.as_ref().expect("a failure");
    format!("{}: {}", f.code, f.message.as_deref().unwrap_or_default())
}

#[test]
#[ignore = "needs LENSLET_PYTHON with boto3"]
fn explains_the_calls_that_fail() {
    let engine = Engine::start(0).expect("start the engine");
    let other = |c: &Cause| matches!(c, Cause::Other(_));
    let refused = |c: &Cause| matches!(c, Cause::Refused(_));

    let (_, d) = explains(&engine, "code_error", other);
    assert!(message(&engine, &d).contains("KeyError"), "{d:?}");
    let (_, d) = explains(&engine, "no_module", refused);
    assert!(message(&engine, &d).contains("requests"), "{d:?}");
    let (_, d) = explains(&engine, "bad_handler", refused);
    assert!(message(&engine, &d).contains("main"), "{d:?}");
    explains(&engine, "timeout", |c| {
        matches!(c, Cause::TimedOut { timeout_s: 1, .. })
    });
    let (_, d) = explains(&engine, "table_typo", |c| matches!(c, Cause::Missing(_)));
    let Cause::Missing(m) = &d.cause else {
        unreachable!()
    };
    assert_eq!(m.like.first().map(|r| r.name.as_str()), Some("orders05"));
    let (_, d) = explains(&engine, "wrong_key", refused);
    assert!(message(&engine, &d).contains("key"), "{d:?}");
    let (_, d) = explains(&engine, "reserved_word", refused);
    assert!(message(&engine, &d).contains("reserved"), "{d:?}");
    let (_, d) = explains(&engine, "wrong_region", |c| matches!(c, Cause::Missing(_)));
    let Cause::Missing(m) = &d.cause else {
        unreachable!()
    };
    assert_eq!(m.like.first().map(|r| r.name.as_str()), Some("table08"));
    // A name too short is the script's mistake, not the emulator's.
    explains(&engine, "short_bucket", refused);
    explains(&engine, "short_table", other);

    // The execution leads to the function that failed in it.
    let (id, d) = explains(&engine, "state_machine", |_| true);
    assert_eq!(
        steps(&engine, id, &d),
        ["StartExecution", "Invoke"],
        "{}",
        message(&engine, &d)
    );
    assert!(message(&engine, &d).contains("KeyError"));

    // So does a message to a queue: the function it set off, and what that
    // function was denied.
    let (id, d) = explains(
        &engine,
        "queue_function_denied",
        |c| matches!(c, Cause::NotAllowed { role: Some(role), .. } if role == "f20-role"),
    );
    assert_eq!(steps(&engine, id, &d), ["SendMessage", "Invoke", "PutItem"]);
}

#[test]
#[ignore = "needs LENSLET_PYTHON with boto3"]
fn explains_what_did_not_arrive() {
    let engine = Engine::start(0).expect("start the engine");
    let is = |from: &'static str, to: &'static str, refused: bool| {
        move |c: &Cause| between(c) == Some((from, to, refused))
    };

    let (_, d) = explains(&engine, "sns_filter", is("t10", "q10", false));
    assert_eq!(reason(&d), r#"kind must be "order"; it is "orders"."#);
    assert_eq!(d.chain.len(), 2, "under its Publish");
    let (id, d) = explains(&engine, "event_pattern", is("r11", "q11", false));
    assert_eq!(
        reason(&d),
        r#"detail.total must be a number > 100; it is the text "250", not a number."#
    );
    // What did not arrive is no call.
    let calls = of_run(&engine, id);
    let kept = calls.iter().filter(|c| c.undelivered.is_some()).count();
    assert_eq!(kept, 1);
    let counted = engine.snapshot().stats.of_run(Some(id));
    assert_eq!((counted.calls, counted.failed), (calls.len() - 1, 0));
    let (_, d) = explains(&engine, "s3_suffix", is("b13", "f13", false));
    assert!(reason(&d).contains(".jpg (case matters)"), "{}", reason(&d));

    let (id, d) = explains(&engine, "swallowed", |c| {
        matches!(c, Cause::Printed { function, lines }
            if function == "f14" && lines[0].starts_with("error"))
    });
    assert_eq!(steps(&engine, id, &d), ["SendMessage", "Invoke"]);
}

/// Where the destination kept the service out, allowing it is one click: the
/// same command, run again, succeeds, and it stands.
#[test]
#[ignore = "needs LENSLET_PYTHON with boto3"]
fn allowing_the_service_lets_the_next_one_through() {
    let engine = Engine::start(0).expect("start the engine");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    for (case, from, to) in [
        ("sns_not_allowed", "t09", "q09"),
        ("event_not_allowed", "r12", "q12"),
        ("its_own_policy_again", "t19", "q19"),
        ("s3_not_allowed", "b16", "f16"),
        ("sns_function_not_allowed", "t17", "f17"),
        ("event_function_not_allowed", "r18", "f18"),
    ] {
        let (id, d) = explains(&engine, case, |c| {
            between(c) == Some((from, to, true))
                && matches!(c, Cause::Undelivered { fix: Some(_), .. })
        });
        assert!(reason(&d).contains("does not allow"), "{}", reason(&d));
        let Cause::Undelivered { fix: Some(fix), .. } = d.cause else {
            unreachable!()
        };
        runtime
            .block_on(engine.fix_and_rewind(fix, d.region, id))
            .expect("fix and rewind");
        let (passed, id) = run(&engine, case);
        if !passed {
            dump(&engine, id);
        }
        assert!(passed, "{case} after the fix");
        let overrides = engine.snapshot().overrides;
        assert!(
            overrides
                .iter()
                .any(|o| o.key.contains(to) && o.lets_in().is_some()),
            "{case}: {overrides:?}"
        );
    }
}

#[test]
#[ignore = "needs LENSLET_PYTHON with boto3"]
fn what_is_meant_to_be_kept_back_is_no_reason() {
    let engine = Engine::start(0).expect("start the engine");
    let id = says_nothing(&engine, "meant_and_passed", true);
    // It is there to see, all the same.
    let kept = of_run(&engine, id);
    let kept: Vec<_> = kept
        .iter()
        .filter_map(|c| c.undelivered.as_ref())
        .map(|u| lenslet::delivery::name(&u.to))
        .collect();
    assert_eq!(kept, ["n01-refunds"]);
    says_nothing(&engine, "meant_and_failed_elsewhere", false);
    // An event of another kind is not even mentioned.
    for case in ["another_rules_event", "events_of_aws_itself"] {
        let id = says_nothing(&engine, case, false);
        let calls = of_run(&engine, id);
        assert!(calls.iter().all(|c| c.undelivered.is_none()), "{case}");
    }
    says_nothing(&engine, "other_objects", false);
    says_nothing(&engine, "allowed_later", false);
}
