//! What 20.0 reads and rebuilds, end to end: ids carried two hops and more
//! through a rebuild, an unsigned sign-up, a queue looked at without
//! receiving, a metric with dimensions and its alarm, a table's stream, and
//! the account kept as the window closes. Run with a Python that has boto3
//! (`LENSLET_PYTHON=... cargo test -p lenslet --test lens -- --ignored`).

use std::time::{Duration, Instant};

use lenslet::{engine::Engine, resources::Chart, session::Resource, shell::Mark};

fn py(engine: &Engine, phase: &str) -> String {
    let python = std::env::var("LENSLET_PYTHON").expect("LENSLET_PYTHON");
    let out = std::process::Command::new(python)
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/lens.py"))
        .arg(phase)
        .env("AWS_ENDPOINT_URL", engine.endpoint())
        .output()
        .expect("run python");
    assert!(
        out.status.success(),
        "{phase}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

/// The resource of `service` whose name `pick` likes, once the inventory
/// has it.
fn resource(engine: &Engine, service: &str, pick: impl Fn(&str) -> bool) -> Resource {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        engine.refresh();
        let found = engine
            .snapshot()
            .resources
            .iter()
            .filter(|g| g.service == service)
            .flat_map(|g| g.items.iter())
            .find(|r| pick(&r.name))
            .cloned();
        if let Some(found) = found {
            return found;
        }
        assert!(Instant::now() < deadline, "no {service} resource found");
        std::thread::sleep(Duration::from_millis(300));
    }
}

#[test]
#[ignore = "needs LENSLET_PYTHON with boto3"]
fn what_lenslet_reads_and_rebuilds() {
    let engine = Engine::start(0).expect("start the engine");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    // The account kept in a folder of the test's own.
    let kept = std::env::temp_dir().join(format!("lenslet-lens-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&kept);
    engine.keep_account_in(kept.clone());

    let mark = engine.on_mark();
    mark(Mark::Start("build".into()));
    py(&engine, "build");
    mark(Mark::End(0));
    let before = py(&engine, "dump");
    assert!(before.contains(r#""users": ["ada"]"#), "{before}");

    // The sign-up was unsigned: still known as Cognito's.
    let snapshot = engine.snapshot();
    let sign_up = snapshot
        .calls
        .iter()
        .find(|c| c.operation == "SignUp")
        .expect("the sign-up is recorded");
    assert_eq!(sign_up.service, "cognito-idp");

    // Kept as the window closes, not seconds later.
    engine.flush_account();
    let file = std::fs::read_to_string(kept.join("account.json")).expect("kept at once");
    assert!(
        file.contains("SignUp"),
        "the sign-up is part of the account"
    );

    // A queue looked at: its message shown, and still there to receive.
    let queue = resource(&engine, "sqs", |n| n == "jobs");
    let page = runtime.block_on(engine.contents("sqs", queue));
    assert!(
        page.rows
            .iter()
            .any(|r| r[0] == "peek at me" && r[2] == "0"),
        "{page:?}"
    );
    assert!(page.charts.iter().any(|c| matches!(c, Chart::Flow { .. })));

    // A metric with dimensions is its own, drawn with its values; its
    // alarm's line where it fires; the composite alarm listed too.
    let metric = resource(&engine, "monitoring", |n| {
        n.contains("Depth") && n.contains("Queue=jobs")
    });
    let page = runtime.block_on(engine.contents("monitoring", metric));
    assert!(
        page.fields.iter().any(|f| f.0 == "Queue" && f.1 == "jobs"),
        "{page:?}"
    );
    assert!(
        page.charts
            .iter()
            .any(|c| matches!(c, Chart::Spark { points, .. } if !points.is_empty())),
        "{page:?}"
    );
    let alarm = resource(&engine, "monitoring", |n| n == "deep");
    let page = runtime.block_on(engine.contents("monitoring", alarm));
    assert!(
        page.charts
            .iter()
            .any(|c| matches!(c, Chart::Spark { threshold: Some(t), .. } if *t == 6.0)),
        "{page:?}"
    );
    resource(&engine, "monitoring", |n| n == "any-deep");

    // A table's stream: the item put, as its record.
    let table = resource(&engine, "dynamodb", |n| n == "carts");
    let page = runtime.block_on(engine.contents("dynamodb", table));
    let (_, _, records) = page.more.expect("the stream's records");
    assert!(
        records
            .iter()
            .any(|r| r[1] == "INSERT" && r[2].contains("c1")),
        "{records:?}"
    );

    // Built again from the history: every id two hops on is the new one.
    mark(Mark::Start("noop".into()));
    py(&engine, "noop");
    mark(Mark::End(0));
    let noop = engine
        .snapshot()
        .runs
        .iter()
        .find(|r| r.command == "noop")
        .unwrap()
        .id;
    let replayed = runtime.block_on(engine.rewind(noop)).expect("rewind");
    assert_eq!(replayed.failed, 0, "every call sent again succeeded");
    assert_eq!(before, py(&engine, "dump"), "the account is as it was");
    // The message, peeked before, was never received: it is still there.
    assert_eq!(py(&engine, "receive"), "1");
    let _ = std::fs::remove_dir_all(&kept);
}
