//! End-to-end verification of Lenslet 21.0: API Gateway (v1 & v2), SES sent
//! email peek, automatic multi-Region following, and the local read-only
//! `/_lenslet/v1/...` inspection API.
//!
//! Run with a Python that has boto3:
//! `LENSLET_PYTHON=python3 cargo test -p lenslet --test v21 -- --ignored`

use std::{
    io::{Read, Write},
    net::TcpStream,
    time::{Duration, Instant},
};

use lenslet::{engine::Engine, session::Resource, shell::Mark};
use serde_json::Value;

fn py(engine: &Engine) -> Value {
    let python = std::env::var("LENSLET_PYTHON").expect("LENSLET_PYTHON");
    let out = std::process::Command::new(python)
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/v21.py"))
        .env("AWS_ENDPOINT_URL", engine.endpoint())
        .output()
        .expect("run python");
    assert!(
        out.status.success(),
        "v21.py failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("json output")
}

fn resource(engine: &Engine, service: &str, pick: impl Fn(&Resource) -> bool) -> Resource {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        engine.refresh();
        let found = engine
            .snapshot()
            .resources
            .iter()
            .filter(|g| g.service == service)
            .flat_map(|g| g.items.iter())
            .find(|r| pick(r))
            .cloned();
        if let Some(found) = found {
            return found;
        }
        assert!(Instant::now() < deadline, "no {service} resource found");
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn raw_http(port: u16, method: &str, path: &str, extra_headers: &[(&str, &str)]) -> (u16, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    let mut req =
        format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n");
    for (k, v) in extra_headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes()).unwrap();
    let mut buf = String::new();
    stream.read_to_string(&mut buf).unwrap();
    let (head, body) = buf.split_once("\r\n\r\n").expect("http response");
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .unwrap();
    (status, body.to_string())
}

#[test]
#[ignore = "needs LENSLET_PYTHON with boto3"]
fn apigateway_ses_multiregion_and_local_inspect() {
    let engine = Engine::start(0).expect("start the engine");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    let mark = engine.on_mark();
    mark(Mark::Start("python v21.py".into()));
    let out = py(&engine);
    mark(Mark::End(0));

    let api_id = out["api_id"].as_str().unwrap();
    assert_eq!(out["invoke_status"].as_u64(), Some(200));
    assert!(
        out["invoke_body"].as_str().unwrap().contains("true"),
        "{out}"
    );
    let http_ep = out["http_api_endpoint"].as_str().unwrap();
    assert!(
        !http_ep.starts_with("https://127.0.0.1") && !http_ep.starts_with("https://localhost"),
        "ApiEndpoint should be localized to plain HTTP: {http_ep}"
    );

    // 1. Unsigned execute-api invoke is recognized and targeted cleanly.
    let snap = engine.snapshot();
    let invoke = snap
        .calls
        .iter()
        .find(|c| c.service == "execute-api")
        .expect("execute-api call recorded");
    assert_eq!(invoke.operation, "Invoke");
    assert!(
        invoke
            .target
            .as_deref()
            .is_some_and(|t| t.contains(api_id) && t.contains("/prod/hello")),
        "{:?}",
        invoke.target
    );

    // API Gateway v1 & v2 resources open with endpoint and routes.
    let rest_api = resource(&engine, "apigateway", |r| r.name == "shop-api");
    let rest_page = runtime.block_on(engine.contents("apigateway", rest_api));
    assert!(
        rest_page.fields.iter().any(
            |(k, v)| k == "Endpoint" && v.contains(&format!("/_aws/execute-api/{api_id}/prod"))
        ),
        "{rest_page:?}"
    );
    assert!(
        rest_page
            .rows
            .iter()
            .any(|r| r[0] == "/hello" && r[1].contains("GET")),
        "{rest_page:?}"
    );
    let http_api = resource(&engine, "apigateway", |r| r.name == "fast-http");
    let http_page = runtime.block_on(engine.contents("apigateway", http_api));
    assert!(
        http_page.rows.iter().any(|r| r[0] == "GET /ping"),
        "{http_page:?}"
    );

    // 2. SES identity lists sent email count and zero-intrusion sent email peek.
    let ses_id = resource(&engine, "ses", |r| {
        r.name == "no-reply@example.com" && r.count == Some(1)
    });
    let ses_page = runtime.block_on(engine.contents("ses", ses_id));
    assert!(
        ses_page.rows.iter().any(|r| {
            r[0] == "no-reply@example.com"
                && r[1].contains("alice@example.com")
                && r[2] == "Welcome to Lenslet"
                && r[3].contains("Hello from Lenslet 21")
        }),
        "{ses_page:?}"
    );

    // 3. Multi-Region: DynamoDB `orders` appears in both us-east-1 and ap-northeast-1.
    let us_table = resource(&engine, "dynamodb", |r| {
        r.name == "orders" && r.region.is_none()
    });
    let jp_table = resource(&engine, "dynamodb", |r| {
        r.name == "orders" && r.region.as_deref() == Some("ap-northeast-1") && r.count == Some(1)
    });
    assert_eq!(us_table.count, Some(0));
    let jp_page = runtime.block_on(engine.contents("dynamodb", jp_table));
    assert!(
        jp_page
            .fields
            .iter()
            .any(|(k, v)| k == "Region" && v == "ap-northeast-1"),
        "{jp_page:?}"
    );
    assert!(
        jp_page
            .rows
            .iter()
            .any(|r| r.iter().any(|cell| cell.contains("jp-1"))),
        "{jp_page:?}"
    );

    // 4. Local inspection API (`/_lenslet/v1/...`) with Bearer authentication.
    let calls_before = engine.call_count();
    let bearer = format!("Bearer {}", engine.inspect_token());
    let auth = [("Authorization", bearer.as_str())];

    let (unauth_code, _) = raw_http(engine.port, "GET", "/_lenslet/v1/status", &[]);
    assert_eq!(unauth_code, 401);
    let (wrong_code, _) = raw_http(
        engine.port,
        "GET",
        "/_lenslet/v1/status",
        &[("Authorization", "Bearer wrong-token")],
    );
    assert_eq!(wrong_code, 401);

    let (status_code, status_body) = raw_http(engine.port, "GET", "/_lenslet/v1/status", &auth);
    assert_eq!(status_code, 200);
    let status_json: Value = serde_json::from_str(&status_body).unwrap();
    let regions: Vec<&str> = status_json["regions"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(regions.contains(&"us-east-1") && regions.contains(&"ap-northeast-1"));

    let (diag_code, diag_body) = raw_http(engine.port, "GET", "/_lenslet/v1/diagnosis", &auth);
    assert_eq!(diag_code, 200);
    let diag_json: Value = serde_json::from_str(&diag_body).unwrap();
    assert_eq!(diag_json["failed"], Value::Bool(false));

    let (pol_code, pol_body) = raw_http(engine.port, "GET", "/_lenslet/v1/policy", &auth);
    assert_eq!(pol_code, 200);
    assert!(pol_body.contains("dynamodb:PutItem"), "{pol_body}");

    // Security checks: cross-origin blocked, non-GET blocked, never recorded as AWS calls.
    let (cors_code, _) = raw_http(
        engine.port,
        "GET",
        "/_lenslet/v1/status",
        &[
            ("Origin", "https://evil.example"),
            ("Authorization", bearer.as_str()),
        ],
    );
    assert_eq!(cors_code, 403);
    let (post_code, _) = raw_http(engine.port, "POST", "/_lenslet/v1/status", &auth);
    assert_eq!(post_code, 405);
    assert_eq!(
        engine.call_count(),
        calls_before,
        "/_lenslet requests must never be recorded as AWS calls"
    );
}
