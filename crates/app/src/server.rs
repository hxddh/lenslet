//! The endpoint your code talks to: every request goes to the embedded
//! emulator and comes back unchanged, and on the way Lenslet records the call
//! with the facts lenslet-core derives from it.

use std::{convert::Infallible, net::SocketAddr, time::Instant};

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::{Request, Response, server::conn::http1, service::service_fn};
use hyper_util::rt::TokioIo;
use lenslet_core::{
    access, cbor, problem,
    trace::{BodyTrace, HeaderTrace, Message, Trace},
    wire,
};

use crate::{
    emulator::{Emulator, SERVICES},
    resources::Refresher,
    session::{Call, Exchange, Failure, Session, now_ms},
};

/// The largest body read as text (to find what a call names); larger ones
/// are data, as an object's.
const MAX_TEXT: usize = 32 * 1024 * 1024;

/// The most body text a call keeps for the window.
const MAX_BODY: usize = 256 * 1024;

/// Maximum request body accepted by `/_lenslet/v1/*` endpoints (1 MiB).
const MAX_INSPECT_BYTES: usize = 1024 * 1024;

pub async fn serve(
    listener: tokio::net::TcpListener,
    emulator: Emulator,
    session: Session,
    refresher: Refresher,
    token: std::sync::Arc<str>,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) {
    loop {
        let stream = tokio::select! {
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }
                continue;
            }
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => stream,
                Err(_) => {
                    // Out of file descriptors, say: wait instead of spinning.
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                    continue;
                }
            }
        };
        let (emulator, session, refresher, token) = (
            emulator.clone(),
            session.clone(),
            refresher.clone(),
            token.clone(),
        );
        tokio::spawn(async move {
            let service = service_fn(move |request| {
                handle(
                    request,
                    emulator.clone(),
                    session.clone(),
                    refresher.clone(),
                    token.clone(),
                )
            });
            let _ = http1::Builder::new()
                .keep_alive(true)
                .serve_connection(TokioIo::new(stream), service)
                .await;
        });
    }
}

pub fn bind(port: u16) -> std::io::Result<std::net::TcpListener> {
    let listener = std::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], port)))?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

/// The same port on IPv6's loopback.
fn bind_v6(port: u16) -> std::io::Result<std::net::TcpListener> {
    let listener =
        std::net::TcpListener::bind(SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, port)))?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

/// Listeners on `port` for both loopbacks: `127.0.0.1`, and `[::1]` where the
/// machine has IPv6. On the default port (not `chosen`), a port another
/// program holds on either one is passed over for a free port on both, so a
/// client that resolves `localhost` to `::1` never reaches that program.
pub fn bind_both(
    port: u16,
    chosen: bool,
) -> Result<(std::net::TcpListener, Option<std::net::TcpListener>), String> {
    bind_pair(port, chosen, bind, bind_v6, |l| {
        l.local_addr().map(|a| a.port()).unwrap_or_default()
    })
}

/// [`bind_both`], with the binding given.
fn bind_pair<L>(
    port: u16,
    chosen: bool,
    v4: impl Fn(u16) -> std::io::Result<L>,
    v6: impl Fn(u16) -> std::io::Result<L>,
    port_of: impl Fn(&L) -> u16,
) -> Result<(L, Option<L>), String> {
    use std::io::ErrorKind::AddrInUse;
    let mut listener = match v4(port) {
        Ok(listener) => listener,
        Err(e) if !chosen && e.kind() == AddrInUse => {
            v4(0).map_err(|e| format!("127.0.0.1: {e}"))?
        }
        Err(e) => return Err(format!("127.0.0.1:{port}: {e}")),
    };
    // A free port on one loopback can be taken on the other: a few tries.
    for _ in 0..16 {
        let port = port_of(&listener);
        match v6(port) {
            Ok(both) => return Ok((listener, Some(both))),
            Err(e) if e.kind() == AddrInUse && chosen => {
                return Err(format!("[::1]:{port}: {e}"));
            }
            Err(e) if e.kind() == AddrInUse => {
                listener = v4(0).map_err(|e| format!("127.0.0.1: {e}"))?;
            }
            // No IPv6 here (no `::1`, or none at all): IPv4 alone.
            Err(_) => return Ok((listener, None)),
        }
    }
    Err("no port is free on both 127.0.0.1 and [::1]".into())
}

/// [`answered`], and the end of the connection where the client asked to be
/// told to go on (`Expect: 100-continue`) with nothing to send: hyper answers
/// at once, without the 100 it waits for, and botocore then waits on that
/// connection for its next answer until it times out.
async fn handle(
    request: Request<hyper::body::Incoming>,
    emulator: Emulator,
    session: Session,
    refresher: Refresher,
    token: std::sync::Arc<str>,
) -> Result<Response<Full<Bytes>>, Infallible> {
    use hyper::body::Body;
    let unasked =
        request.headers().contains_key(http::header::EXPECT) && request.body().is_end_stream();
    let mut response = answered(request, emulator, session, refresher, token).await?;
    if unasked {
        response.headers_mut().insert(
            http::header::CONNECTION,
            http::HeaderValue::from_static("close"),
        );
    }
    Ok(response)
}

async fn read_body_limited(
    body: hyper::body::Incoming,
    limit: usize,
) -> Result<Bytes, http::StatusCode> {
    match http_body_util::Limited::new(body, limit).collect().await {
        Ok(collected) => Ok(collected.to_bytes()),
        Err(err) => {
            if err
                .downcast_ref::<http_body_util::LengthLimitError>()
                .is_some()
            {
                Err(http::StatusCode::PAYLOAD_TOO_LARGE)
            } else {
                Err(http::StatusCode::BAD_REQUEST)
            }
        }
    }
}

async fn answered(
    request: Request<hyper::body::Incoming>,
    emulator: Emulator,
    session: Session,
    refresher: Refresher,
    token: std::sync::Arc<str>,
) -> Result<Response<Full<Bytes>>, Infallible> {
    // Only this machine's names: a web page whose name was made to point at
    // 127.0.0.1 (DNS rebinding) must not reach the account.
    if !loopback_host(request.headers().get(http::header::HOST)) {
        return Ok(Response::builder()
            .status(403)
            .header("content-type", "text/plain; charset=utf-8")
            .body(Full::new(Bytes::from_static(
                b"Lenslet serves this machine only: use 127.0.0.1 or localhost.\n",
            )))
            .expect("static response"));
    }
    // Local inspection API (`/_lenslet/v1/...`), never forwarded to the
    // emulator and never recorded as an AWS call.
    if crate::inspect::is_inspect_path(request.uri().path()) {
        let (parts, body) = request.into_parts();
        let body = match read_body_limited(body, MAX_INSPECT_BYTES).await {
            Ok(b) => b,
            Err(status) => {
                return Ok(Response::builder()
                    .status(status)
                    .body(Full::new(Bytes::new()))
                    .expect("static response"));
            }
        };
        return Ok(crate::inspect::handle(
            &parts.method,
            &parts.uri,
            &parts.headers,
            &body,
            &token,
            &emulator,
            &session,
        )
        .await);
    }
    // A browser or a readiness check, not an AWS SDK: say what this is.
    if request.method() == http::Method::GET
        && request.uri().path() == "/"
        && request.uri().query().is_none()
        && !request.headers().contains_key(http::header::AUTHORIZATION)
        && !request
            .headers()
            .keys()
            .any(|k| k.as_str().starts_with("x-amz"))
        && request
            .headers()
            .get(http::header::USER_AGENT)
            .and_then(|v| v.to_str().ok())
            .is_none_or(|ua| ua.is_empty() || ua.starts_with("Mozilla") || ua.starts_with("curl"))
    {
        let text = "Lenslet: a local AWS endpoint. Set AWS_ENDPOINT_URL to this address.\n";
        return Ok(Response::builder()
            .header("content-type", "text/plain; charset=utf-8")
            .body(Full::new(Bytes::from_static(text.as_bytes())))
            .expect("static response"));
    }
    let started = Instant::now();
    let at_ms = now_ms();
    let (parts, body) = request.into_parts();
    // (As large as it is: S3 takes 5 GB in one request.)
    let body = match body.collect().await {
        Ok(body) => body.to_bytes(),
        // The client went away mid-request: nothing was sent to AWS.
        Err(_) => {
            return Ok(Response::builder()
                .status(400)
                .body(Full::new(Bytes::new()))
                .expect("static response"));
        }
    };
    // On a task of its own: a client that gives up on the answer (a timeout,
    // Ctrl-C) drops this one, and AWS did what it was asked all the same.
    let answered = tokio::spawn(answer(
        parts, body, at_ms, started, emulator, session, refresher,
    ));
    Ok(answered.await.unwrap_or_else(|_| {
        Response::builder()
            .status(500)
            .body(Full::new(Bytes::new()))
            .expect("static response")
    }))
}

/// Send one call to the emulator and record it: its answer.
async fn answer(
    parts: http::request::Parts,
    body: Bytes,
    at_ms: u64,
    started: Instant,
    emulator: Emulator,
    session: Session,
    refresher: Refresher,
) -> Response<Full<Bytes>> {
    let path = parts.uri.path_and_query().map_or("/", |p| p.as_str());
    let key = lenslet_core::wire::wire_info(&parts.headers, path).access_key_id;
    let agent = header(&parts.headers, "user-agent").unwrap_or_default();
    let client = crate::session::client_of(&agent);
    let said = crate::session::run_said(&agent);
    let has_caller_trace = parts.headers.contains_key("x-amzn-trace-id");
    // Asked again of the account that took over while this one answered: what
    // your code changed must be in the one it goes on with.
    let mut asked = 0;
    let (rparts, rbody, call) = loop {
        asked += 1;
        // Fresh call id on each attempt so retries after an account swap do not
        // collide with the previous attempt's tracing chain or arriving entry.
        let id = crate::observe::next_id();
        let mut sent = parts.clone();
        if !has_caller_trace
            && let Ok(value) = http::HeaderValue::from_str(&crate::observe::trace_header(id))
        {
            sent.headers.insert("x-amzn-trace-id", value);
        }
        crate::observe::chain_started(&sent.headers, id);
        session.arrive_saying(id, key.as_deref(), client.as_deref(), said);
        session.admitted().await;
        let request = http::Request::from_parts(sent, body.clone());
        // The account this call goes to, told as it takes the engine: an account
        // that takes its place meanwhile does not get it in its log.
        let (response, generation) = emulator
            .handle_traced(request, id, || session.generation())
            .await;
        let (rparts, rbody) = response.into_parts();
        let mut call = record(
            Sent {
                method: &parts.method,
                uri: &parts.uri,
                headers: &parts.headers,
            },
            &body,
            Answered {
                status: rparts.status,
                headers: &rparts.headers,
            },
            &rbody,
            at_ms,
            started.elapsed().as_millis() as u64,
        );
        call.id = id;
        // Read under its encodings: an id the request carried, gzip'd or framed,
        // is the code's own, not one the emulator made up.
        let issued = crate::replay::issued_ids(
            &call.operation,
            &lenslet_core::body::decode_within(&parts.headers, &body, MAX_DOCUMENT).bytes,
            &rbody,
        );
        // A receive that took messages changed the queue, and the handles it got
        // are what the deletes after it name.
        let received = call.operation == "ReceiveMessage" && !issued.is_empty();
        if changes_resources(&call) || received {
            refresher.poke();
            if !call.unsupported && call.status < 400 {
                let sent = crate::session::Sent {
                    at_ms,
                    method: parts.method.clone(),
                    uri: parts.uri.clone(),
                    headers: parts.headers.clone(),
                    body: body.clone(),
                    issued,
                    grant: None,
                    fix: None,
                };
                // Check account generation ownership BEFORE mutating fixes/grants
                // so a call racing an account swap never corrupts the new account.
                if !session.keep(sent.clone(), generation) && asked < 3 {
                    continue;
                }
                if session.generation() == generation {
                    // A role created again gets what Lenslet allowed it before.
                    if let Some(role) = sent.created_role() {
                        for grant in session.grants_for(&role) {
                            emulator.handle(grant.request()).await;
                        }
                    }
                    // A function, table or queue created again gets Lenslet's fixes
                    // to it back (unless the create call already satisfies the fix,
                    // or your code changes that setting meanwhile).
                    if call.status < 300
                        && let Some(target) = sent.created()
                    {
                        session.retire_fixes(&sent);
                        let fixes = session.fixes_for(&target);
                        // Who a resource lets in counts from its very first
                        // delivery: at once, before your code hears of it.
                        let (policies, fixes): (Vec<_>, Vec<_>) =
                            fixes.into_iter().partition(crate::session::Sent::lets_in);
                        for fix in policies {
                            crate::replay::when_ready(&emulator, &fix).await;
                        }
                        if !fixes.is_empty() {
                            let (emulator, session) = (emulator.clone(), session.clone());
                            tokio::spawn(async move {
                                for fix in fixes {
                                    let Some(setting) = fix.fix_setting() else {
                                        continue;
                                    };
                                    crate::replay::when_ready_while(&emulator, &fix, || {
                                        session.fix_still_stands(&target, setting, generation)
                                            && !session.code_changed_since(&target, setting, at_ms)
                                    })
                                    .await;
                                }
                            });
                        }
                    }
                    if let Some(target) = sent.changed() {
                        session.code_changed(target.clone(), &sent);
                        // What your code sets itself, Lenslet stops setting for it.
                        session.retire_fixes(&sent);
                        // It set the policy that was there before the fix.
                        if sent.sets_setting("Policy") {
                            for fix in session.fixes_for(&target) {
                                if fix.fix_setting() == Some("Policy") {
                                    crate::replay::when_ready(&emulator, &fix).await;
                                }
                            }
                        }
                    }
                    // Your code gave a role a policy of its own: Lenslet's grants it
                    // now covers are retired (and their policies taken away), so the
                    // account is what your code makes it. AWS's own managed policies
                    // never count: they are not your code's to keep.
                    if matches!(
                        call.operation.as_str(),
                        "PutRolePolicy"
                            | "AttachRolePolicy"
                            | "CreatePolicyVersion"
                            | "SetDefaultPolicyVersion"
                    ) && call.service == "iam"
                    {
                        let grants = session.grant_overrides();
                        if !grants.is_empty() {
                            let (emulator, session) = (emulator.clone(), session.clone());
                            tokio::spawn(async move {
                                for grant in grants {
                                    let crate::session::OverrideKind::Grant { role, allowed } =
                                        &grant.what
                                    else {
                                        continue;
                                    };
                                    if session.generation() != generation {
                                        break;
                                    }
                                    if crate::resources::own_policies_allow(
                                        &emulator,
                                        role,
                                        allowed,
                                        &session.regions_of(allowed),
                                    )
                                    .await
                                        && session.retire_if_unchanged(
                                            &grant.key,
                                            grant.at_ms,
                                            generation,
                                        )
                                    {
                                        let policy =
                                            grant.key.rsplit(':').next().unwrap_or_default();
                                        crate::resources::take_back(&emulator, role, policy).await;
                                    }
                                }
                            });
                        }
                    }
                }
            }
        }
        if let Some(failure) = crate::executions::sync_failure(&call) {
            call.failure = Some(failure);
        }
        break (rparts, rbody, call);
    };
    session.record(call);
    Response::from_parts(rparts, Full::new(rbody))
}

/// Whether a request's `Host` names this machine: 127.0.0.1, ::1,
/// localhost or a name under it (an S3 bucket's virtual host). A request
/// with no `Host` (HTTP/1.0) comes from a local client.
pub fn loopback_host(host: Option<&http::HeaderValue>) -> bool {
    let Some(host) = host.and_then(|h| h.to_str().ok()) else {
        return host.is_none();
    };
    if host.is_empty()
        || host
            .bytes()
            .any(|b| b.is_ascii_whitespace() || matches!(b, b'/' | b'@' | b'?' | b'#' | b'\\'))
    {
        return false;
    }
    let port_ok = |port: &str| !port.is_empty() && port.parse::<u16>().is_ok();
    if let Some(rest) = host.strip_prefix('[') {
        let Some((addr, after)) = rest.split_once(']') else {
            return false;
        };
        let suffix_ok = after.is_empty() || after.strip_prefix(':').is_some_and(port_ok);
        return suffix_ok
            && addr
                .parse::<std::net::Ipv6Addr>()
                .is_ok_and(|ip| ip.is_loopback());
    }
    if host.contains(']') {
        return false;
    }
    let name = match host.split_once(':') {
        Some((name, port)) => {
            if !port_ok(port) {
                return false;
            }
            name
        }
        None => host,
    };
    let name = name.strip_suffix('.').unwrap_or(name).to_ascii_lowercase();
    if name == "localhost" {
        return true;
    }
    if let Some(sub) = name.strip_suffix(".localhost") {
        return !sub.is_empty()
            && sub.split('.').all(|label| {
                !label.is_empty()
                    && label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            });
    }
    name.parse::<std::net::Ipv4Addr>()
        .is_ok_and(|ip| ip.is_loopback())
}

/// What a request was: its method, address and headers.
pub struct Sent<'a> {
    pub method: &'a http::Method,
    pub uri: &'a http::Uri,
    pub headers: &'a http::HeaderMap,
}

/// What came back: its status and headers.
pub struct Answered<'a> {
    pub status: http::StatusCode,
    pub headers: &'a http::HeaderMap,
}

/// The call as lenslet-core sees it, and the facts it derives.
pub fn record(
    request: Sent<'_>,
    body: &Bytes,
    response: Answered<'_>,
    rbody: &Bytes,
    at_ms: u64,
    ms: u64,
) -> Call {
    let path = request
        .uri
        .path_and_query()
        .map(|p| p.as_str().to_string())
        .unwrap_or_else(|| "/".into());
    let info = wire::wire_info(request.headers, &path);
    let content_type = header(request.headers, "content-type");
    let (_, operation) = self::operation(request.method, request.uri, request.headers, body);
    let status = response.status.as_u16();
    let request_text = text_of(request.headers, body, content_type.as_deref());
    let response_type = header(&response.headers, "content-type");
    let response_text = text_of(response.headers, rbody, response_type.as_deref());

    let mut trace = Trace {
        method: request.method.to_string(),
        path: path.clone(),
        host: header(&request.headers, "host").unwrap_or_default(),
        service: info.service.clone(),
        operation: operation.clone(),
        status,
        region: info.region.clone(),
        request: Message {
            headers: lenslet_core::trace::headers(&request.headers),
            content_type: content_type.clone(),
            body: body_trace(body, &request_text),
        },
        response: Message {
            headers: lenslet_core::trace::headers(&response.headers),
            content_type: response_type.clone(),
            body: body_trace(rbody, &response_text),
        },
        ..Default::default()
    };
    let needs = access::derive_call(&trace);
    let read = if trace.service == "execute-api" {
        problem::api_response
    } else {
        problem::from_response
    };
    trace.problem =
        read(status, &trace.response.headers, Some(&response_text.shown)).or_else(|| {
            (status < 400)
                .then(|| problem::partly_failed(&trace.service, &operation, &response_text.shown))?
        });
    let target = lenslet_core::target::summary(&trace);
    let failure = trace.problem.as_ref().map(|p| Failure {
        code: p.code.clone(),
        message: p.message.clone(),
        hint: p.hint.clone(),
    });
    // (Read from all of it: a page is larger than what is kept of it.)
    let more = match operation.as_str() {
        "Scan" | "Query" => response_text.shown.contains("\"LastEvaluatedKey\":{"),
        "ListObjectsV2" | "ListObjects" => response_text
            .shown
            .contains("<IsTruncated>true</IsTruncated>"),
        _ => false,
    };
    let unsupported = status == 501
        || failure.as_ref().is_some_and(|f| f.code == "UnknownService")
        || (info.service != "aws" && !SERVICES.contains(&info.service.as_str()) && status >= 400);
    Call {
        seq: 0,
        id: 0,
        parent: None,
        internal: false,
        run: None,
        generation: 0,
        at_ms,
        service: info.service,
        operation,
        method: request.method.to_string(),
        path,
        status,
        ms,
        region: info.region.clone(),
        target,
        failure,
        unsupported,
        client: header(&request.headers, "user-agent")
            .and_then(|ua| crate::session::client_of(&ua)),
        attempt: info.attempt,
        max_attempts: info.max_attempts,
        invocation: info.invocation_id.clone(),
        key: info.access_key_id.clone(),
        request_id: ["x-amzn-requestid", "x-amz-request-id", "x-amz-id-2"]
            .iter()
            .find_map(|name| header(&response.headers, name)),
        access: needs.own.into_iter().chain(needs.implied).collect(),
        exact: needs
            .concrete_own
            .into_iter()
            .chain(needs.concrete_implied)
            .collect(),
        request: exchange(&trace.request.headers, content_type, request_text, body),
        response: exchange(&trace.response.headers, response_type, response_text, rbody),
        function: None,
        undelivered: None,
        after: 0,
        more,
    }
}

/// The service and operation a request is for.
pub fn operation(
    method: &http::Method,
    uri: &http::Uri,
    headers: &http::HeaderMap,
    body: &[u8],
) -> (String, String) {
    let path = uri.path_and_query().map_or("/", |p| p.as_str());
    let info = wire::wire_info(headers, path);
    // Query-protocol services (SNS, IAM, STS) name the action in the body,
    // which may be framed or compressed.
    let operation = info
        .operation
        .clone()
        .or_else(|| {
            wire::form_action(&lenslet_core::body::decode_within(headers, body, 256 * 1024).bytes)
        })
        .unwrap_or_else(|| wire::fallback_operation(&info.service, method.as_str(), path, headers));
    (info.service, operation)
}

fn header(headers: &http::HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

/// A body as the window and lenslet-core read it.
struct Text {
    /// What the window shows: the text, or a note for data.
    shown: String,
    /// `shown` is what the body says (not a note about it).
    readable: bool,
    /// `shown` is only the first part of what it says.
    truncated: bool,
    /// The encodings undone to read it (`aws-chunked`, `gzip`, `cbor`).
    encoding: Vec<&'static str>,
}

/// The most of a body read as a document: API requests and answers are far
/// smaller; past it, a body (an object's, a large inflated one) is read only
/// that far, and said to be cut short.
const MAX_DOCUMENT: usize = 4 * 1024 * 1024;

/// The body as text: its wire encodings undone (`aws-chunked` framing,
/// gzip), CBOR decoded to JSON, UTF-8 as is, binary as a note.
fn text_of(headers: &http::HeaderMap, body: &Bytes, content_type: Option<&str>) -> Text {
    let note = |shown: String| Text {
        shown,
        readable: false,
        truncated: false,
        encoding: Vec::new(),
    };
    if body.is_empty() {
        return Text {
            shown: String::new(),
            readable: true,
            truncated: false,
            encoding: Vec::new(),
        };
    }
    // An object's data, not a request to read: never copied whole.
    if body.len() > MAX_TEXT {
        return note(format!("({} bytes)", body.len()));
    }
    let decoded = lenslet_core::body::decode_within(headers, body, MAX_DOCUMENT);
    let (mut encoding, truncated) = (decoded.encoding, decoded.truncated);
    if !truncated
        && content_type.is_some_and(|t| t.contains("cbor"))
        && let Some(json) = cbor::decode_cbor_json(&decoded.bytes)
    {
        encoding.push("cbor");
        return Text {
            shown: json,
            readable: true,
            truncated: false,
            encoding,
        };
    }
    // Text cut short may end inside a character: what comes before it.
    let text = match std::str::from_utf8(&decoded.bytes) {
        Ok(text) => Some(text),
        Err(e) if truncated && e.error_len().is_none() => {
            std::str::from_utf8(&decoded.bytes[..e.valid_up_to()]).ok()
        }
        Err(_) => None,
    };
    match text {
        Some(text) => Text {
            shown: text.to_string(),
            readable: true,
            truncated,
            encoding,
        },
        None => note(format!("({} bytes of binary data)", body.len())),
    }
}

fn body_trace(body: &Bytes, text: &Text) -> Option<BodyTrace> {
    (!body.is_empty()).then(|| BodyTrace {
        // What lenslet-core reads: the payload, never the frames or a note.
        text: text.readable.then(|| text.shown.clone()),
        encoding: (!text.encoding.is_empty()).then(|| text.encoding.join(", ")),
        bytes: body.len() as u64,
        truncated: text.truncated,
        binary: !text.readable,
        ..Default::default()
    })
}

/// The most of a body that is not its own text (binary, CBOR, framed,
/// compressed) a call keeps, to copy it as curl.
const MAX_RAW: usize = 64 * 1024;

fn exchange(
    headers: &[HeaderTrace],
    content_type: Option<String>,
    text: Text,
    raw: &Bytes,
) -> Exchange {
    let mut body = text.shown;
    let mut complete = text.readable && !text.truncated;
    if body.len() > MAX_BODY {
        let mut end = MAX_BODY;
        while !body.is_char_boundary(end) {
            end -= 1;
        }
        body.truncate(end);
        complete = false;
    }
    if !complete && text.readable {
        body.push_str("\n…");
    }
    // What was sent, byte for byte: the text, unless it had to be decoded.
    let verbatim = complete && text.encoding.is_empty();
    Exchange {
        headers: headers
            .iter()
            .map(|h| (h.name.clone(), h.value.clone()))
            .collect(),
        content_type,
        body,
        bytes: raw.len(),
        complete,
        verbatim,
        raw: (!verbatim && !raw.is_empty() && raw.len() <= MAX_RAW).then(|| raw.clone()),
    }
}

/// Whether a call may have created, changed or removed a resource (anything
/// but a read that succeeded or failed).
pub fn changes_resources(call: &Call) -> bool {
    let op = call.operation.as_str();
    // An operation Lenslet could not name is its HTTP method.
    let raw_read = matches!(op, "GET" | "HEAD" | "OPTIONS");
    let read = raw_read
        || [
            "Get",
            "List",
            "Describe",
            "Head",
            "Query",
            "Scan",
            "BatchGet",
            "Select",
            "Search",
            "Lookup",
            "Filter",
            "Receive",
            "Decrypt",
            "Encrypt",
            "ReEncrypt",
            "GenerateDataKey",
            "GenerateRandom",
            "GenerateMac",
            "VerifyMac",
            "Simulate",
            "Test",
            "Validate",
            "Preview",
            "Estimate",
            "Check",
        ]
        .iter()
        .any(|prefix| {
            // A whole word: "Tag…" and "Test…" are not the same.
            op.strip_prefix(prefix).is_some_and(|rest| {
                rest.is_empty() || rest.starts_with(|c: char| c.is_ascii_uppercase())
            })
        });
    // KMS's `Sign` and `Verify` read a key; Cognito's `SignUp` and
    // `VerifyUserAttribute` change the account, as their words say.
    let read = read || matches!(op, "Sign" | "Verify");
    !read && call.status < 400
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recorded(headers: &[(&str, &str)], method: &str, path: &str, body: &[u8]) -> Call {
        let mut map = http::HeaderMap::new();
        for (name, value) in headers {
            map.append(
                http::HeaderName::from_bytes(name.as_bytes()).unwrap(),
                value.parse().unwrap(),
            );
        }
        let uri: http::Uri = path.parse().unwrap();
        let method: http::Method = method.parse().unwrap();
        record(
            Sent {
                method: &method,
                uri: &uri,
                headers: &map,
            },
            &Bytes::copy_from_slice(body),
            Answered {
                status: http::StatusCode::OK,
                headers: &http::HeaderMap::new(),
            },
            &Bytes::new(),
            0,
            1,
        )
    }

    fn scope(service: &str) -> String {
        format!(
            "AWS4-HMAC-SHA256 Credential=AKID/20260101/us-east-1/{service}/aws4_request, SignedHeaders=host, Signature=0"
        )
    }

    #[test]
    fn reads_what_calls_say_under_their_wire_encodings() {
        // An SDK's streaming upload: the object, not its frames.
        let call = recorded(
            &[
                ("authorization", &scope("s3")),
                ("host", "127.0.0.1:4510"),
                ("content-encoding", "aws-chunked"),
                ("x-amz-content-sha256", "STREAMING-UNSIGNED-PAYLOAD-TRAILER"),
                ("x-amz-trailer", "x-amz-checksum-crc32"),
            ],
            "PUT",
            "/shop/notes.txt?x-id=PutObject",
            b"5\r\nhello\r\n0\r\nx-amz-checksum-crc32:NhCmhg==\r\n\r\n",
        );
        assert_eq!(call.request.body, "hello");
        assert!(!call.request.verbatim && call.request.raw.is_some());
        assert_eq!(call.target.as_deref(), Some("s3://shop/notes.txt"));

        // A compressed Query form: its action and what it names.
        let form = b"Action=Publish&Version=2010-03-31&TopicArn=arn%3Aaws%3Asns%3Aus-east-1%3A000000000000%3Anews&Message=hi";
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut gz, form).unwrap();
        let call = recorded(
            &[
                ("authorization", &scope("sns")),
                (
                    "content-type",
                    "application/x-www-form-urlencoded; charset=utf-8",
                ),
                ("content-encoding", "gzip"),
            ],
            "POST",
            "/",
            &gz.finish().unwrap(),
        );
        assert_eq!(call.operation, "Publish");
        assert_eq!(call.target.as_deref(), Some("topic/news"));
        assert_eq!(
            call.access.first().map(|a| a.resource.as_str()),
            Some("arn:aws:sns:*:*:news")
        );

        // Smithy RPCv2 CBOR: `{"QueueUrl": ".../jobs", "MessageBody": "x"}`,
        // whose bytes are not text, reads as its JSON.
        let mut cbor = vec![0xa2, 0x68];
        cbor.extend_from_slice(b"QueueUrl");
        let url = b"http://127.0.0.1:4510/000000000000/jobs";
        cbor.extend_from_slice(&[0x78, url.len() as u8]);
        cbor.extend_from_slice(url);
        cbor.push(0x6b);
        cbor.extend_from_slice(b"MessageBody");
        cbor.extend_from_slice(&[0x61, b'x', 0xff]);
        let call = recorded(
            &[
                ("authorization", &scope("sqs")),
                ("smithy-protocol", "rpc-v2-cbor"),
                ("content-type", "application/cbor"),
            ],
            "POST",
            "/service/AmazonSQS/operation/SendMessage",
            &cbor[..cbor.len() - 1],
        );
        assert_eq!(call.operation, "SendMessage");
        assert!(
            call.request.body.contains("\"QueueUrl\""),
            "{}",
            call.request.body
        );
        assert_eq!(
            call.access
                .iter()
                .map(|a| a.resource.as_str())
                .collect::<Vec<_>>(),
            vec!["arn:aws:sqs:*:*:jobs"],
            "no `*` for a body that was read"
        );
        assert_eq!(call.target.as_deref(), Some("queue/jobs"));
    }

    #[test]
    fn framed_and_compressed_calls_copy_as_their_input_and_their_bytes() {
        let framed = b"5\r\nhello\r\n0\r\nx-amz-checksum-crc32:NhCmhg==\r\n\r\n";
        let put = recorded(
            &[
                ("authorization", &scope("s3")),
                ("host", "127.0.0.1:4510"),
                ("content-encoding", "aws-chunked"),
                ("x-amz-content-sha256", "STREAMING-UNSIGNED-PAYLOAD-TRAILER"),
            ],
            "PUT",
            "/shop/notes.txt?x-id=PutObject",
            framed,
        );
        assert!(put.request.complete && !put.request.verbatim);
        assert_eq!(
            crate::copy_as::aws_cli(&put).as_deref(),
            Some("aws s3api put-object --bucket 'shop' --key 'notes.txt' --body 'notes.txt'")
        );
        let py = crate::copy_as::boto3(&put).unwrap();
        assert!(py.contains("\"Body\": \"hello\""), "{py}");
        // curl sends the frames, as the SDK did.
        let curl = crate::copy_as::curl(&put, "http://127.0.0.1:4510");
        assert!(
            curl.starts_with(
                "printf '5\\015\\012hello\\015\\0120\\015\\012x-amz-checksum-crc32:NhCmhg=="
            ) && curl.ends_with("--data-binary @-"),
            "{curl}"
        );

        let form = b"Action=Publish&Version=2010-03-31&TopicArn=arn%3Aaws%3Asns%3Aus-east-1%3A000000000000%3Anews&Message=hi";
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut gz, form).unwrap();
        let publish = recorded(
            &[
                ("authorization", &scope("sns")),
                ("content-type", "application/x-www-form-urlencoded"),
                ("content-encoding", "gzip"),
            ],
            "POST",
            "/",
            &gz.finish().unwrap(),
        );
        assert_eq!(
            crate::copy_as::aws_cli(&publish).as_deref(),
            Some(
                "aws sns publish --message 'hi' --topic-arn 'arn:aws:sns:us-east-1:000000000000:news'"
            )
        );
        assert!(crate::copy_as::boto3(&publish).is_some());
        assert!(
            crate::copy_as::curl(&publish, "http://127.0.0.1:4510")
                .starts_with("printf '\\037\\213")
        );
    }

    #[test]
    fn a_body_that_inflates_far_is_read_only_so_far() {
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
        let mut json = b"{\"Message\":\"".to_vec();
        json.resize(MAX_DOCUMENT * 2, b'a');
        std::io::Write::write_all(&mut gz, &json).unwrap();
        let call = recorded(
            &[
                ("authorization", &scope("sqs")),
                ("content-type", "application/x-amz-json-1.0"),
                ("x-amz-target", "AmazonSQS.SendMessage"),
                ("content-encoding", "gzip"),
            ],
            "POST",
            "/",
            &gz.finish().unwrap(),
        );
        assert!(call.request.body.len() <= MAX_BODY + 4);
        assert!(!call.request.complete && call.request.body.ends_with('…'));
        // What it names cannot be read in full: the permission stands as `*`.
        assert_eq!(call.access[0].resource, "*");
        assert!(crate::copy_as::aws_cli(&call).is_none());
    }

    #[test]
    fn a_port_held_on_ipv6_is_passed_over_for_one_free_on_both() {
        use std::io::{Error, ErrorKind};
        let next = std::cell::Cell::new(50_000u16);
        let v4 = |port: u16| {
            Ok(if port == 0 {
                next.set(next.get() + 1);
                next.get()
            } else {
                port
            })
        };
        // Another program holds [::1]:4510 and the first free port.
        let taken = |port: u16| {
            if port == 4510 || port == 50_001 {
                Err(Error::from(ErrorKind::AddrInUse))
            } else {
                Ok(port)
            }
        };
        let same = |l: &u16| *l;
        assert_eq!(
            bind_pair(4510, false, v4, taken, same),
            Ok((50_002, Some(50_002)))
        );
        // A port the user chose is not changed: said why instead.
        assert!(
            bind_pair(4510, true, v4, taken, same)
                .unwrap_err()
                .starts_with("[::1]:4510")
        );
        // No IPv6 at all: IPv4 alone, on the port asked for.
        let none = |_: u16| Err::<u16, _>(Error::from(ErrorKind::AddrNotAvailable));
        assert_eq!(bind_pair(4510, false, v4, none, same), Ok((4510, None)));
        let unsupported = |_: u16| Err::<u16, _>(Error::from(ErrorKind::Unsupported));
        assert_eq!(
            bind_pair(4510, true, v4, unsupported, same),
            Ok((4510, None))
        );
        // Free on both: as asked.
        assert_eq!(bind_pair(4510, false, v4, Ok, same), Ok((4510, Some(4510))));
    }

    #[test]
    fn only_this_machines_names_are_served() {
        let ok = |h: &str| loopback_host(Some(&http::HeaderValue::from_str(h).unwrap()));
        assert!(ok("127.0.0.1:4510"));
        assert!(ok("localhost:4510"));
        assert!(ok("shop.localhost:4510"));
        assert!(ok("[::1]:4510"));
        assert!(ok("127.0.0.1"));
        assert!(!ok("evil.example:4510"));
        assert!(!ok("192.168.1.5:4510"));
        assert!(!ok("localhost.evil.example"));
        assert!(!ok("127.0.0.1.evil.com:4510"));
        assert!(!ok("127.0.0.1@evil.com:4510"));
        assert!(!ok("[::1]evil:4510"));
        assert!(!ok("127.0.0.1:notaport"));
        assert!(!ok(".localhost:4510"));
        assert!(!ok("a..localhost:4510"));
        assert!(loopback_host(None));
    }

    #[test]
    fn cognitos_sign_up_changes_the_account_and_kms_sign_does_not() {
        let call = |operation: &str| Call {
            operation: operation.into(),
            status: 200,
            ..Default::default()
        };
        assert!(changes_resources(&call("SignUp")));
        assert!(changes_resources(&call("VerifyUserAttribute")));
        assert!(changes_resources(&call("VerifySoftwareToken")));
        assert!(!changes_resources(&call("Sign")));
        assert!(!changes_resources(&call("Verify")));
        assert!(!changes_resources(&call("VerifyMac")));
    }
}
