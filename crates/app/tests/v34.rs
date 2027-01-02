//! `lenslet run` from any terminal is as good as the built-in one: its calls
//! are its own whatever keys its code sets, it ends as the command did, and
//! what is said of its permissions is of what it named. And what 33 broke:
//! large uploads, calls copied as curl.
//!
//! `LENSLET_PYTHON=python3 cargo test -p lenslet --test v34 -- --ignored`

use std::{
    io::{BufRead, BufReader, Read},
    process::{Child, Command, Output, Stdio},
    time::{Duration, Instant},
};

use lenslet::{copy_as, engine::Engine, session::Call};
use serde_json::Value;

const PROGRAMS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/v34.py");

fn python() -> String {
    std::env::var("LENSLET_PYTHON").expect("LENSLET_PYTHON")
}

/// `lenslet <args>` from a terminal that is not Lenslet's.
fn lenslet(engine: &Engine, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_lenslet"));
    command
        .args(args)
        .env("LENSLET_PORT", engine.port.to_string())
        .env("LENSLET_TOKEN", engine.inspect_token())
        // (No window's written down there.)
        .env("XDG_DATA_HOME", "/nonexistent/lenslet")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env_remove("AWS_REGION")
        .env_remove("AWS_DEFAULT_REGION");
    command
}

/// `lenslet run -- python v34.py <args>`.
fn program(engine: &Engine, args: &[&str]) -> Command {
    let python = python();
    let mut all = vec!["run", "--", &python, PROGRAMS];
    all.extend(args);
    lenslet(engine, &all)
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn answered(command: &mut Command) -> Value {
    let done = command.output().unwrap();
    assert!(done.status.success(), "{}", text(&done.stderr));
    serde_json::from_slice(&done.stdout).expect("JSON")
}

fn started(mut command: Command) -> Child {
    let piped = command.stdout(Stdio::piped()).stderr(Stdio::piped());
    piped.spawn().unwrap()
}

fn tell(child: &Child, signal: &str) {
    let child = child.id().to_string();
    let told = Command::new("kill").args([signal, &child]).status();
    assert!(told.unwrap().success());
}

#[test]
#[ignore = "needs LENSLET_PYTHON with boto3"]
fn calls_are_the_commands_whatever_keys_its_code_sets() {
    let engine = Engine::start(0).expect("start the engine");
    // Two at once, both signing as `test`.
    let two = ["orders", "users"].map(|t| (t, started(program(&engine, &["own_key", t]))));
    for (table, child) in two {
        let Output { status, stderr, .. } = child.wait_with_output().unwrap();
        let said = text(&stderr);
        assert_eq!(status.code(), Some(1), "{said}");
        let said = said.split("--- Lenslet diagnosis").nth(1).expect("why");
        assert!(
            said.contains(&format!("Resource '{table}' was not found")),
            "{said}"
        );
    }
    let said = text(&program(&engine, &["unsigned"]).output().unwrap().stderr);
    assert!(said.contains("Cause: "), "{said}");
    let snap = engine.snapshot();
    assert_eq!(snap.runs.len(), 3);
    assert!(snap.calls.iter().all(|c| c.run.is_some()));
}

#[test]
#[ignore = "needs LENSLET_PYTHON with boto3"]
fn a_command_has_its_region_and_none_of_the_users_credentials() {
    let engine = Engine::start(0).expect("start the engine");
    let mut command = program(&engine, &["around"]);
    let theirs = [
        ("AWS_REGION", "eu-west-1"),
        ("AWS_PROFILE", "work"),
        ("AWS_SESSION_TOKEN", "theirs"),
        ("AWS_ENDPOINT_URL_S3", "http://127.0.0.1:1"),
    ];
    let said = text(&command.envs(theirs).output().unwrap().stdout);
    let around: Value = serde_json::from_str(said.lines().next().unwrap()).unwrap();
    assert_eq!(around["AWS_REGION"], "eu-west-1");
    for name in ["AWS_PROFILE", "AWS_SESSION_TOKEN", "AWS_ENDPOINT_URL_S3"] {
        assert!(around[name].is_null(), "{around}");
    }
    assert!(said.contains("terminal False False"), "{said}");

    // In a terminal, it is in one.
    let run = program(&engine, &["around"]);
    let mut command = Command::new(python());
    command.args([
        "-c",
        "import pty, sys; sys.exit(pty.spawn(sys.argv[1:]))",
        env!("CARGO_BIN_EXE_lenslet"),
    ]);
    command.args(run.get_args());
    command.envs(run.get_envs().filter_map(|(n, v)| Some((n, v?))));
    let said = text(&command.stdin(Stdio::null()).output().unwrap().stdout);
    assert!(said.contains("terminal True True"), "{said}");
}

#[test]
#[ignore = "needs LENSLET_PYTHON with boto3"]
fn a_run_ends_as_its_command_does() {
    let engine = Engine::start(0).expect("start the engine");
    let mut child = started(program(&engine, &["tidies"]));
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    out.read_line(&mut line).unwrap();
    assert_eq!(line, "ready\n");
    tell(&child, "-INT");
    let mut rest = String::new();
    out.read_to_string(&mut rest).unwrap();
    assert_eq!(rest, "tidied\n");
    assert_eq!(child.wait().unwrap().code(), Some(5));
    assert_eq!(engine.snapshot().runs[0].exit, Some(5));

    // Killed, it says nothing more: the run is over all the same.
    let mut child = started(program(&engine, &["tidies"]));
    let mut out = BufReader::new(child.stdout.take().unwrap());
    out.read_line(&mut line).unwrap();
    tell(&child, "-KILL");
    child.wait().unwrap();
    let until = Instant::now() + Duration::from_secs(10);
    while engine.snapshot().runs[1].exit.is_none() {
        assert!(Instant::now() < until, "still running");
        std::thread::sleep(Duration::from_millis(100));
    }

    let unknown = lenslet(&engine, &["run", "--jsn", "--", "true"]).output();
    assert_eq!(unknown.unwrap().status.code(), Some(2));
    assert_eq!(engine.snapshot().runs.len(), 2);
}

#[test]
#[ignore = "needs LENSLET_PYTHON with boto3"]
fn a_large_object_is_put_in_one_request() {
    let engine = Engine::start(0).expect("start the engine");
    let done = program(&engine, &["large"]).output().unwrap();
    assert!(done.status.success(), "{}", text(&done.stderr));
}

#[test]
#[ignore = "needs LENSLET_PYTHON with boto3"]
fn a_policy_is_compared_with_what_the_code_named() {
    let engine = Engine::start(0).expect("start the engine");
    let done = program(&engine, &["shop"]).output().unwrap();
    assert!(done.status.success(), "{}", text(&done.stderr));

    // The function's calls are its role's.
    let by_role = answered(&mut lenslet(&engine, &["policy", "--by-role"]));
    let mut roles: Vec<&String> = by_role["roles"].as_object().unwrap().keys().collect();
    roles.sort();
    assert_eq!(roles, ["arn:aws:iam::000000000000:role/resize", "caller"]);

    // What was made a moment ago is there.
    let listed = answered(&mut lenslet(&engine, &["resources", "--json"]));
    assert!(listed.to_string().contains("resize"), "{listed}");

    // Narrower than the bucket, and enough; and one that is not.
    let file = std::env::temp_dir().join(format!("lenslet-v34-{}.json", std::process::id()));
    let compared = |key: &str| {
        let policy = format!(
            r#"{{"Statement":[
                {{"Effect":"Allow","Action":["iam:*","lambda:*","logs:*","s3:CreateBucket"],"Resource":"*"}},
                {{"Effect":"Allow","Action":["s3:GetObject","s3:PutObject"],"Resource":"arn:aws:s3:::shop/{key}"}}]}}"#
        );
        std::fs::write(&file, policy).unwrap();
        let file = file.to_str().unwrap();
        answered(&mut lenslet(&engine, &["policy", "--json", "--diff", file]))
    };
    let enough = compared("in/*");
    assert_eq!(enough["missing"], serde_json::json!([]), "{enough}");
    assert_eq!(enough["unused"], serde_json::json!([]), "{enough}");
    let short = compared("out/*");
    assert_eq!(short["missing"].as_array().unwrap().len(), 2, "{short}");
    assert_eq!(
        short["missing"][0]["exact"],
        serde_json::json!(["arn:aws:s3:::shop/in/a.txt"])
    );
    assert_eq!(short["unused"].as_array().unwrap().len(), 2, "{short}");
    std::fs::write(&file, "{}").unwrap();
    let args = ["policy", "--diff", file.to_str().unwrap()];
    let not_one = lenslet(&engine, &args).output().unwrap();
    assert_eq!(not_one.status.code(), Some(1));
    let _ = std::fs::remove_file(&file);
}

#[test]
#[ignore = "needs LENSLET_PYTHON with boto3"]
fn a_call_copied_as_curl_is_the_same_call() {
    let engine = Engine::start(0).expect("start the engine");
    let done = program(&engine, &["many"]).output().unwrap();
    assert!(done.status.success(), "{}", text(&done.stderr));
    let what = |c: &Call| (c.service.clone(), c.operation.clone(), c.region.clone());
    let calls = engine.snapshot().calls;
    assert_eq!(calls.len(), 9);
    for call in &calls {
        let line = copy_as::curl(call, &engine.endpoint());
        let done = Command::new("sh").args(["-c", &line]).output().unwrap();
        assert!(done.status.success(), "{line}\n{}", text(&done.stderr));
        let again = engine.snapshot().calls.last().unwrap().clone();
        assert_eq!(what(&again), what(call), "{line}");
        assert!(!again.failed(), "{line}\n{}", again.response.body);
    }
}
