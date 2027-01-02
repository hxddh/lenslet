//! The engine end to end: real HTTP into the embedded emulator, the call it
//! records, the resources it finds, and a fresh start.

use std::{
    io::{Read, Write},
    net::TcpStream,
    time::{Duration, Instant},
};

use lenslet::engine::Engine;

/// One HTTP/1.1 request; returns the status and the body.
fn send(
    port: u16,
    service: &str,
    target: Option<&str>,
    content_type: &str,
    body: &str,
) -> (u16, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let mut request = format!(
        "POST / HTTP/1.1\r\nhost: 127.0.0.1:{port}\r\ncontent-type: {content_type}\r\n\
         authorization: AWS4-HMAC-SHA256 Credential=test/20260101/us-east-1/{service}/aws4_request, SignedHeaders=host, Signature=0\r\n\
         content-length: {}\r\nconnection: close\r\n",
        body.len()
    );
    if let Some(target) = target {
        request.push_str(&format!("x-amz-target: {target}\r\n"));
    }
    request.push_str("\r\n");
    request.push_str(body);
    stream.write_all(request.as_bytes()).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    let status = response[9..12].parse().unwrap();
    let body = response.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
    (status, body)
}

fn sqs(port: u16, op: &str, body: &str) -> (u16, String) {
    send(
        port,
        "sqs",
        Some(&format!("AmazonSQS.{op}")),
        "application/x-amz-json-1.0",
        body,
    )
}

fn ddb(port: u16, op: &str, body: &str) -> (u16, String) {
    send(
        port,
        "dynamodb",
        Some(&format!("DynamoDB_20120810.{op}")),
        "application/x-amz-json-1.0",
        body,
    )
}

fn runtime_block<T>(f: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(f)
}

fn wait_for(what: &str, mut ok: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ok() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn records_calls_finds_resources_explains_failures_and_starts_fresh() {
    let engine = Engine::start(0).expect("start");
    let port = engine.port;

    // A call is recorded with its service, operation and IAM access.
    let (status, _) = sqs(port, "CreateQueue", r#"{"QueueName":"orders"}"#);
    assert_eq!(status, 200);
    let call = engine.snapshot().calls[0].clone();
    assert_eq!(
        (call.service.as_str(), call.operation.as_str()),
        ("sqs", "CreateQueue")
    );
    assert_eq!(call.access[0].action, "sqs:CreateQueue");
    assert!(
        call.access[0].resource.ends_with(":orders"),
        "{:?}",
        call.access
    );

    // The emulator itself says the queue exists, and its URL names Lenslet.
    wait_for("the queue in the resources", || {
        engine
            .snapshot()
            .resources
            .iter()
            .any(|g| g.service == "sqs" && g.items.iter().any(|r| r.name == "orders"))
    });
    let (_, body) = sqs(port, "GetQueueUrl", r#"{"QueueName":"orders"}"#);
    assert!(
        body.contains(&format!("\"http://127.0.0.1:{port}/")),
        "{body}"
    );
    // `[::1]` is served too, where the machine has IPv6, and the URL it is
    // handed names it.
    if let Ok(mut stream) = TcpStream::connect((std::net::Ipv6Addr::LOCALHOST, port)) {
        let body = r#"{"QueueName":"orders"}"#;
        let request = format!(
            "POST / HTTP/1.1\r\nhost: [::1]:{port}\r\ncontent-type: application/x-amz-json-1.0\r\n\
             x-amz-target: AmazonSQS.GetQueueUrl\r\n\
             authorization: AWS4-HMAC-SHA256 Credential=test/20260101/us-east-1/sqs/aws4_request, SignedHeaders=host, Signature=0\r\n\
             content-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(request.as_bytes()).unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        assert!(
            response.contains(&format!("\"http://[::1]:{port}/")),
            "{response}"
        );
    }

    // A failure comes with its code; a conditional write is really checked.
    ddb(
        port,
        "CreateTable",
        r#"{"TableName":"carts","KeySchema":[{"AttributeName":"id","KeyType":"HASH"}],"AttributeDefinitions":[{"AttributeName":"id","AttributeType":"S"}],"BillingMode":"PAY_PER_REQUEST"}"#,
    );
    wait_for("the table to become active", || {
        ddb(port, "DescribeTable", r#"{"TableName":"carts"}"#)
            .1
            .contains(r#""TableStatus":"ACTIVE""#)
    });
    let item = r#"{"TableName":"carts","Item":{"id":{"S":"a"}},"ConditionExpression":"attribute_not_exists(id)"}"#;
    assert_eq!(ddb(port, "PutItem", item).0, 200);
    assert_eq!(ddb(port, "PutItem", item).0, 400);
    let failed = engine.snapshot().calls.last().cloned().unwrap();
    assert_eq!(
        failed.failure.clone().unwrap().code,
        "ConditionalCheckFailedException"
    );
    assert!(!failed.unsupported);

    // A service Lenslet does not include is marked as such.
    let (status, _) = send(
        port,
        "ec2",
        None,
        "application/x-www-form-urlencoded",
        "Action=DescribeInstances&Version=2016-11-15",
    );
    assert!(status >= 400);
    assert!(engine.snapshot().calls.last().unwrap().unsupported);

    // The session's permissions compile to a policy.
    assert!(engine.policy().contains("sqs:CreateQueue"));

    // A fresh start: an empty account, the calls kept and marked.
    let before = engine.snapshot().calls.len();
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(engine.fresh())
        .expect("a new account");
    assert_eq!(engine.snapshot().generation, 1);
    assert!(engine.permissions().is_empty());
    let (_, body) = sqs(port, "ListQueues", "{}");
    assert!(!body.contains("orders"), "{body}");
    let snapshot = engine.snapshot();
    assert_eq!(snapshot.calls.len(), before + 1);
    assert_eq!(snapshot.calls.last().unwrap().generation, 1);
    wait_for("the resources to empty", || {
        engine.snapshot().resources.is_empty()
    });
}

#[test]
fn opens_a_resource_and_counts_what_it_holds() {
    let engine = Engine::start(0).expect("start the engine");
    let port = engine.port;
    let (status, _) = sqs(port, "CreateQueue", r#"{"QueueName":"jobs"}"#);
    assert_eq!(status, 200);
    let url = format!("http://127.0.0.1:{port}/000000000000/jobs");
    let (status, _) = sqs(
        port,
        "SendMessage",
        &format!(r#"{{"QueueUrl":"{url}","MessageBody":"hi"}}"#),
    );
    assert_eq!(status, 200);
    engine.refresh();
    wait_for("the queue's waiting message", || {
        engine.snapshot().resources.iter().any(|g| {
            g.service == "sqs"
                && g.items
                    .iter()
                    .any(|r| r.name == "jobs" && r.count == Some(1))
        })
    });
    let queue = engine
        .snapshot()
        .resources
        .iter()
        .find(|g| g.service == "sqs")
        .unwrap()
        .items[0]
        .clone();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let contents = runtime.block_on(engine.contents("sqs", queue));
    // How many it holds is on its strip, and only there.
    assert!(
        contents.charts.iter().any(|c| matches!(
            c,
            lenslet::resources::Chart::Flow { parts, .. }
                if parts[0] == ("Visible".to_string(), 1)
        )),
        "{:?}",
        contents.charts
    );
    assert!(
        contents
            .fields
            .iter()
            .any(|(k, _)| k == "VisibilityTimeout")
            && !contents.fields.iter().any(|(k, _)| k.starts_with("Approx")),
        "{:?}",
        contents.fields
    );
    // Each call knows what sent it.
    let call = engine.snapshot().calls.last().cloned().unwrap();
    assert_eq!(call.operation, "SendMessage");
    assert!(call.touches(&lenslet::session::ResourceId::new("sqs", None, "jobs")));
}

#[test]
fn a_saved_account_opens_as_it_was() {
    let engine = Engine::start(0).expect("start the engine");
    let port = engine.port;
    assert_eq!(sqs(port, "CreateQueue", r#"{"QueueName":"kept"}"#).0, 200);
    let (status, _) = ddb(
        port,
        "CreateTable",
        r#"{"TableName":"kept","AttributeDefinitions":[{"AttributeName":"id","AttributeType":"S"}],"KeySchema":[{"AttributeName":"id","KeyType":"HASH"}],"BillingMode":"PAY_PER_REQUEST"}"#,
    );
    assert_eq!(status, 200);
    wait_for("the table to take items", || {
        ddb(
            port,
            "PutItem",
            r#"{"TableName":"kept","Item":{"id":{"S":"1"}}}"#,
        )
        .0 == 200
    });
    let saved = runtime_block(engine.save_account()).expect("save");

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(engine.fresh()).expect("a new account");
    assert!(!sqs(port, "ListQueues", "{}").1.contains("kept"));

    let opened = runtime.block_on(engine.open_account(saved)).expect("open");
    assert_eq!(opened.failed, 0, "{opened:?}");
    assert!(sqs(port, "ListQueues", "{}").1.contains("kept"));
    let (_, item) = ddb(
        port,
        "GetItem",
        r#"{"TableName":"kept","Key":{"id":{"S":"1"}}}"#,
    );
    assert!(item.contains("\"1\""), "{item}");
    // What was opened is the account's history now: it saves again whole.
    assert!(
        runtime_block(engine.save_account())
            .unwrap()
            .contains("PutItem")
    );
}

/// What Lenslet allows a role stands once in the account, however often it
/// was added to, and a rebuild counts only the calls that made the account.
#[test]
fn grants_stand_once_and_are_not_counted_as_calls_sent_again() {
    use lenslet::shell::Mark;
    use lenslet_core::access::Access;
    let engine = Engine::start(0).expect("start");
    let port = engine.port;
    let mark = engine.on_mark();
    let iam = |form: &str| send(port, "iam", None, "application/x-www-form-urlencoded", form);
    let trust = "%7B%22Version%22%3A%222012-10-17%22%2C%22Statement%22%3A%5B%7B%22Effect%22%3A%22Allow%22%2C%22Principal%22%3A%7B%22Service%22%3A%22lambda.amazonaws.com%22%7D%2C%22Action%22%3A%22sts%3AAssumeRole%22%7D%5D%7D";
    let run = |command: &str, work: &dyn Fn()| {
        mark(Mark::Start(command.into()));
        work();
        mark(Mark::End(0));
        std::thread::sleep(Duration::from_millis(5));
        engine.snapshot().runs.last().unwrap().id
    };
    let setup = run("setup", &|| {
        let (status, body) = iam(&format!(
            "Action=CreateRole&Version=2010-05-08&RoleName=fn-role&AssumeRolePolicyDocument={trust}"
        ));
        assert_eq!(status, 200, "{body}");
    });
    let two = run("two", &|| {
        assert_eq!(sqs(port, "CreateQueue", r#"{"QueueName":"two"}"#).0, 200);
    });
    let table = |t: &str| {
        Access::new(
            "dynamodb:PutItem",
            format!("arn:aws:dynamodb:*:*:table/{t}"),
        )
    };
    for t in ["orders", "carts"] {
        runtime_block(engine.grant("fn-role".into(), vec![table(t)])).expect("grant");
    }
    let policy = || {
        iam("Action=GetRolePolicy&Version=2010-05-08&RoleName=fn-role&PolicyName=lenslet-dynamodb-PutItem").1
    };
    assert!(policy().contains("orders") && policy().contains("carts"));

    // Back before run two: the role, and the grant once, not counted.
    let replayed = runtime_block(engine.rewind(two)).expect("rewind");
    assert_eq!((replayed.sent, replayed.failed), (1, 0));
    assert!(policy().contains("orders") && policy().contains("carts"));
    let saved = runtime_block(engine.save_account()).expect("save");
    let log = lenslet::account::from_json(&saved).expect("read back");
    assert_eq!(log.iter().filter(|s| s.grant.is_some()).count(), 1);
    assert_eq!(log.len(), 2);

    // Back before the role: nothing sent, the grant waits for its role.
    let replayed = runtime_block(engine.rewind(setup)).expect("rewind");
    assert_eq!((replayed.sent, replayed.failed), (0, 0));
    // The role created again gets it.
    iam(&format!(
        "Action=CreateRole&Version=2010-05-08&RoleName=fn-role&AssumeRolePolicyDocument={trust}"
    ));
    assert!(policy().contains("carts"));
}

/// One HTTP/1.1 request signed for `service`, at `path`.
fn rest(port: u16, service: &str, method: &str, path: &str, body: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let request = format!(
        "{method} {path} HTTP/1.1\r\nhost: 127.0.0.1:{port}\r\ncontent-type: application/json\r\n\
         authorization: AWS4-HMAC-SHA256 Credential=test/20260101/us-east-1/{service}/aws4_request, SignedHeaders=host, Signature=0\r\n\
         content-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    let status = response[9..12].parse().unwrap();
    let body = response.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
    (status, body)
}

/// A command in the terminal that does `work`: its run.
fn run(engine: &Engine, command: &str, work: impl FnOnce()) -> u64 {
    use lenslet::shell::Mark;
    let mark = engine.on_mark();
    mark(Mark::Start(command.into()));
    work();
    mark(Mark::End(0));
    // The next is told from it by its time.
    std::thread::sleep(Duration::from_millis(5));
    engine.snapshot().runs.last().unwrap().id
}

/// Your code goes on writing while the account is built again (a rewind, a
/// saved account opened, a fix taken back): what it was told was done is in
/// the account it goes on with.
#[test]
fn what_is_written_while_the_account_is_built_again_is_kept() {
    let engine = Engine::start(0).expect("start");
    let port = engine.port;
    run(&engine, "seed", || {
        assert_eq!(sqs(port, "CreateQueue", r#"{"QueueName":"seed"}"#).0, 200);
    });
    let undone = run(&engine, "undone", || {
        assert_eq!(sqs(port, "CreateQueue", r#"{"QueueName":"undone"}"#).0, 200);
    });
    let write_through = |what: &str, done: std::thread::JoinHandle<Result<(), String>>| {
        // One command starts while it is built, and is not undone by it.
        let mut told = Vec::new();
        let later = run(&engine, "later", || {
            while !done.is_finished() {
                let name = format!("{what}-{}", told.len());
                let (status, body) =
                    sqs(port, "CreateQueue", &format!(r#"{{"QueueName":"{name}"}}"#));
                assert_eq!(status, 200, "{body}");
                told.push(name);
                std::thread::sleep(Duration::from_millis(3));
            }
        });
        done.join().unwrap().expect(what);
        // (How many fit in is the machine's speed; that some did is the test.)
        assert!(told.len() > 1, "{what}: only {} meanwhile", told.len());
        for name in &told {
            let (status, body) = sqs(port, "GetQueueUrl", &format!(r#"{{"QueueName":"{name}"}}"#));
            assert_eq!(status, 200, "{what} lost {name} of {}: {body}", told.len());
        }
        // It is in the account's history too.
        let saved = runtime_block(engine.save_account()).unwrap();
        assert!(saved.contains(told.last().unwrap()));
        let snapshot = engine.snapshot();
        assert!(!snapshot.runs.iter().find(|r| r.id == later).unwrap().undone);
        assert_eq!(engine.rebuild_progress(), None);
    };
    let rewinding = engine.rewind(undone);
    write_through(
        "rewind",
        std::thread::spawn(|| runtime_block(rewinding).map(|_| ())),
    );
    assert_eq!(
        sqs(port, "GetQueueUrl", r#"{"QueueName":"undone"}"#).0,
        400,
        "the run is undone"
    );
    let saved = runtime_block(engine.save_account()).unwrap();
    let opening = engine.open_account(saved);
    write_through(
        "open",
        std::thread::spawn(|| runtime_block(opening).map(|_| ())),
    );
    let reverting = engine.revert("none".into());
    write_through(
        "revert",
        std::thread::spawn(|| runtime_block(reverting).map(|_| ())),
    );
    // Asked for what cannot be: nothing is left busy.
    assert!(runtime_block(engine.rewind(999)).is_err());
    assert!(runtime_block(engine.open_account("not an account".into())).is_err());
    runtime_block(engine.fresh()).expect("free to replace the account again");
}

/// A client that gives up on an answer made its call all the same.
#[test]
fn a_call_its_client_gave_up_on_is_recorded() {
    let engine = Engine::start(0).expect("start");
    let port = engine.port;
    let (_, url) = sqs(port, "CreateQueue", r#"{"QueueName":"slow"}"#);
    let url = url.split('"').nth(3).unwrap().to_string();
    let body = format!(r#"{{"QueueUrl":"{url}","WaitTimeSeconds":2}}"#);
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(
        stream,
        "POST / HTTP/1.1\r\nhost: 127.0.0.1:{port}\r\ncontent-type: application/x-amz-json-1.0\r\nx-amz-target: AmazonSQS.ReceiveMessage\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    std::thread::sleep(Duration::from_millis(300));
    drop(stream);
    wait_for("the call given up on", || {
        engine
            .snapshot()
            .calls
            .iter()
            .any(|c| c.operation == "ReceiveMessage")
    });
}

/// A REST API's calls name the ids the first account made up: the API's, its
/// root's, a resource's.
#[test]
fn a_rest_api_survives_a_rewind_and_another() {
    let engine = Engine::start(0).expect("start");
    let port = engine.port;
    let api = |method: &str, path: &str, body: &str| {
        let (status, answer) = rest(port, "apigateway", method, path, body);
        assert!(status < 300, "{method} {path}: {status} {answer}");
        serde_json::from_str::<serde_json::Value>(&answer).unwrap_or_default()
    };
    run(&engine, "deploy", || {
        let id = api("POST", "/restapis", r#"{"name":"shop"}"#)["id"].clone();
        let id = id.as_str().unwrap();
        // As code finds the root: by asking for the resources.
        let resources = api("GET", &format!("/restapis/{id}/resources"), "");
        let root = resources["item"][0]["id"]
            .as_str()
            .or_else(|| resources["_embedded"]["item"]["id"].as_str())
            .or_else(|| resources["items"][0]["id"].as_str())
            .unwrap_or_else(|| panic!("{resources}"))
            .to_string();
        let orders = api(
            "POST",
            &format!("/restapis/{id}/resources/{root}"),
            r#"{"pathPart":"orders"}"#,
        );
        let orders = orders["id"].as_str().unwrap();
        api(
            "PUT",
            &format!("/restapis/{id}/resources/{orders}/methods/GET"),
            r#"{"authorizationType":"NONE"}"#,
        );
    });
    let served = || {
        let apis = api("GET", "/restapis", "");
        let id = apis["item"][0]["id"]
            .as_str()
            .or_else(|| apis["items"][0]["id"].as_str())
            .unwrap_or_else(|| panic!("{apis}"))
            .to_string();
        api(
            "GET",
            &format!("/restapis/{id}/resources?embed=methods"),
            "",
        )
        .to_string()
    };
    assert!(served().contains("GET"));
    for again in ["once", "twice"] {
        let later = run(&engine, "later", || {});
        let replayed = runtime_block(engine.rewind(later)).expect("rewind");
        assert_eq!((replayed.sent, replayed.failed), (3, 0), "{again}");
        let served = served();
        assert!(
            served.contains("orders") && served.contains("GET"),
            "{served}"
        );
    }
}

/// Two fixes to one function are two: the second does not take the place of
/// the first when the account is built again.
#[test]
fn both_of_a_functions_fixes_stand_through_a_rewind() {
    use lenslet::fixes::Fix;
    let engine = Engine::start(0).expect("start");
    let port = engine.port;
    let iam = |form: &str| send(port, "iam", None, "application/x-www-form-urlencoded", form);
    let deploy = || {
        let (status, body) = iam(
            "Action=CreateRole&Version=2010-05-08&RoleName=fn-role&AssumeRolePolicyDocument=%7B%22Version%22%3A%222012-10-17%22%2C%22Statement%22%3A%5B%7B%22Effect%22%3A%22Allow%22%2C%22Principal%22%3A%7B%22Service%22%3A%22lambda.amazonaws.com%22%7D%2C%22Action%22%3A%22sts%3AAssumeRole%22%7D%5D%7D",
        );
        assert_eq!(status, 200, "{body}");
        // An archive of one empty file, `a`.
        let (status, body) = rest(
            port,
            "lambda",
            "POST",
            "/2015-03-31/functions",
            r#"{"FunctionName":"resize","Runtime":"python3.12","Handler":"a.b","Role":"arn:aws:iam::000000000000:role/fn-role","Code":{"ZipFile":"UEsDBAoAAAAAAAAAIQAAAAAAAAAAAAAAAAAEAAAAYS5weVBLAQIUAAoAAAAAAAAAIQAAAAAAAAAAAAAAAAAEAAAAAAAAAAAAAAAAAAAAAABhLnB5UEsFBgAAAAABAAEAMgAAACIAAAAAAA=="}}"#,
        );
        assert_eq!(status, 201, "{body}");
    };
    let deployed = run(&engine, "deploy", deploy);
    let configuration = || {
        rest(
            port,
            "lambda",
            "GET",
            "/2015-03-31/functions/resize/configuration",
            "",
        )
        .1
        .replace(' ', "")
    };
    wait_for("the function", || configuration().contains("Active"));
    for fix in [
        Fix::Timeout {
            function: "resize".into(),
            seconds: 30,
        },
        Fix::Memory {
            function: "resize".into(),
            memory_mb: 512,
        },
    ] {
        runtime_block(engine.fix(fix)).expect("fix");
    }
    // Before the function: both wait for it to be made again.
    runtime_block(engine.rewind(deployed)).expect("rewind");
    let again = run(&engine, "deploy", deploy);
    let both = || {
        let now = configuration();
        now.contains(r#""Timeout":30"#) && now.contains(r#""MemorySize":512"#)
    };
    wait_for("both fixes on the new function", both);
    // After it: it is made again, and both with it.
    let later = run(&engine, "later", || {});
    runtime_block(engine.rewind(later)).expect("rewind");
    assert!(both(), "{}", configuration());
    assert_eq!(engine.snapshot().overrides.len(), 2);
    assert!(again > deployed);
}

fn inspect_http(
    port: u16,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: &str,
) -> (u16, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let mut req = format!("{method} {path} HTTP/1.1\r\nhost: 127.0.0.1:{port}\r\n");
    if let Some(tok) = token {
        req.push_str(&format!("authorization: Bearer {tok}\r\n"));
    }
    if !body.is_empty() {
        req.push_str("content-type: application/json\r\n");
        req.push_str(&format!("content-length: {}\r\n", body.len()));
    }
    req.push_str("connection: close\r\n\r\n");
    req.push_str(body);
    stream.write_all(req.as_bytes()).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    let status = response[9..12].parse().unwrap();
    let body = response.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
    (status, body)
}

/// Asking for a run there is not is an error, and says so.
#[test]
fn inspecting_an_unknown_run_is_an_error() {
    let engine = Engine::start(0).expect("start");
    let port = engine.port;
    let tok = engine.inspect_token().to_string();
    run(&engine, "make", || {
        sqs(port, "CreateQueue", r#"{"QueueName":"a"}"#);
    });
    // Missing or wrong Bearer token is rejected with 401.
    assert_eq!(
        inspect_http(port, "GET", "/_lenslet/v1/status", None, "").0,
        401
    );
    assert_eq!(
        inspect_http(port, "GET", "/_lenslet/v1/status", Some("wrong"), "").0,
        401
    );
    for what in ["diagnosis", "calls", "policy"] {
        let ask = |run: &str| {
            inspect_http(
                port,
                "GET",
                &format!("/_lenslet/v1/{what}?run={run}"),
                Some(&tok),
                "",
            )
        };
        assert_eq!(ask("latest").0, 200, "{what}");
        let (status, body) = ask("99");
        assert_eq!(status, 404, "{what}: {body}");
        assert!(body.contains("no run #99"), "{body}");
    }
}

/// External run isolation (`POST /_lenslet/v1/runs/start` & `/end`) and
/// live resource inspection (`GET /_lenslet/v1/resource`).
#[test]
fn external_run_lifecycle_and_resource_inspect() {
    let engine = Engine::start(0).expect("start");
    let port = engine.port;
    let tok = engine.inspect_token().to_string();

    let (st, started) = inspect_http(
        port,
        "POST",
        "/_lenslet/v1/runs/start",
        Some(&tok),
        r#"{"command":"pytest tests/test_orders.py"}"#,
    );
    assert_eq!(st, 200, "{started}");
    let started: serde_json::Value = serde_json::from_str(&started).unwrap();
    let run_id = started["runId"].as_u64().unwrap();
    let access_key = started["accessKeyId"].as_str().unwrap().to_string();
    assert!(access_key.starts_with("lenslet-run-"));

    // Send a signed SQS CreateQueue with the external run's isolated access key.
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let payload = r#"{"QueueName":"ext-orders"}"#;
    let req = format!(
        "POST / HTTP/1.1\r\nhost: 127.0.0.1:{port}\r\ncontent-type: application/x-amz-json-1.0\r\n\
         x-amz-target: AmazonSQS.CreateQueue\r\n\
         authorization: AWS4-HMAC-SHA256 Credential={access_key}/20260101/us-east-1/sqs/aws4_request, SignedHeaders=host, Signature=0\r\n\
         content-length: {}\r\nconnection: close\r\n\r\n{payload}",
        payload.len()
    );
    stream.write_all(req.as_bytes()).unwrap();
    let mut resp = String::new();
    stream.read_to_string(&mut resp).unwrap();
    assert!(resp.starts_with("HTTP/1.1 200"), "{resp}");

    let (st, ended) = inspect_http(
        port,
        "POST",
        &format!("/_lenslet/v1/runs/{run_id}/end"),
        Some(&tok),
        r#"{"exit":0,"printed":"1 passed"}"#,
    );
    assert_eq!(st, 200, "{ended}");

    // The call is attributed specifically to `run_id`.
    let (st, calls_body) = inspect_http(
        port,
        "GET",
        &format!("/_lenslet/v1/calls?run={run_id}"),
        Some(&tok),
        "",
    );
    assert_eq!(st, 200, "{calls_body}");
    let calls_json: serde_json::Value = serde_json::from_str(&calls_body).unwrap();
    assert_eq!(calls_json["total"].as_u64(), Some(1));
    assert_eq!(calls_json["calls"][0]["operation"], "CreateQueue");

    // Resource endpoint returns live emulator state for `sqs/ext-orders`.
    wait_for("sqs queue appears in resources", || {
        engine.refresh();
        engine
            .snapshot()
            .resources
            .iter()
            .any(|g| g.service == "sqs" && g.items.iter().any(|r| r.name == "ext-orders"))
    });
    let (st, res_body) = inspect_http(
        port,
        "GET",
        "/_lenslet/v1/resource?service=sqs&name=ext-orders",
        Some(&tok),
        "",
    );
    assert_eq!(st, 200, "{res_body}");
    let res_json: serde_json::Value = serde_json::from_str(&res_body).unwrap();
    assert_eq!(res_json["service"], "sqs");
    assert_eq!(res_json["name"], "ext-orders");
}
