//! AWS Emulator, embedded: a fresh in-memory engine behind a router of the
//! services Lenslet serves. Requests are handled in-process; a fresh start
//! swaps in a new engine, which is all a reset is (the emulator keeps its
//! state in memory only).

use std::sync::{Arc, RwLock};

use bytes::Bytes;
use emulator_server::EmulatorService;
use smithy_server_runtime::{MultiServiceRouter, UNSERVED_URL_BASE};

/// Assembling the router needs a deep stack (AWS Emulator's own binary uses
/// the same size); it runs on a thread of its own.
const BUILD_STACK: usize = 64 * 1024 * 1024;

/// The services Lenslet serves, by their signing names, for the window's
/// "not emulated here" answer.
pub const SERVICES: &[&str] = &[
    "s3",
    "dynamodb",
    "sqs",
    "sns",
    "sts",
    "iam",
    "kms",
    "lambda",
    "secretsmanager",
    "ssm",
    "events",
    "logs",
    "states",
    "kinesis",
    "monitoring",
    "cognito-idp",
    "firehose",
    "apigateway",
    "apigatewayv2",
    "execute-api",
    "ses",
    "sesv2",
    "email",
    "dynamodbstreams",
    "streams.dynamodb",
];

#[derive(Clone)]
pub struct Emulator {
    router: Arc<RwLock<Built>>,
    endpoint: Arc<str>,
}

impl Emulator {
    /// An emulator whose resources name `endpoint` (queue URLs, presigned URLs).
    pub fn new(endpoint: &str) -> Self {
        Self {
            router: Arc::new(RwLock::new(build())),
            endpoint: endpoint.into(),
        }
    }

    /// The loopback endpoint address this emulator's URLs name.
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    /// A new, empty engine, not yet serving (building it takes a moment).
    pub fn build() -> Built {
        build()
    }

    /// An engine of its own for `router`, naming the same endpoint: where an
    /// account is built before it is served.
    pub fn offline(&self, router: Built) -> Emulator {
        Emulator {
            router: Arc::new(RwLock::new(router)),
            endpoint: self.endpoint.clone(),
        }
    }

    /// Which engine this is: what the observer is told each of its calls is
    /// made in.
    pub fn identity(&self) -> u64 {
        self.router
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .router
            .identity()
    }

    /// The messages a queue holds, read where the engine keeps them: no
    /// `ReceiveMessage`, so none is hidden, counted as received, or moved
    /// to a dead-letter queue by looking. The first `most`, oldest first,
    /// and whether more remain.
    pub fn peek(&self, queue: &str, region: &str, most: usize) -> (Vec<Peeked>, bool) {
        /// Cap each peeked body while holding the SQS lock so large queues
        /// never stall concurrent requests with multi-megabyte copies.
        const MAX_PEEK_BODY: usize = 16 * 1024;
        let engine = self
            .router
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .engine
            .clone();
        let Some(state) = service_com_amazonaws_sqs_amazonsqs::state::service_state(&*engine)
        else {
            return (Vec::new(), false);
        };
        let state = state.lock();
        let now = std::time::SystemTime::now();
        let ago = |at: std::time::SystemTime| {
            now.duration_since(at)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0)
        };
        let mut items: Vec<Peeked> = state
            .queues
            .values()
            .filter(|q| q.name == queue && q.region == region)
            .flat_map(|q| q.messages.iter())
            .take(most.saturating_add(1))
            .map(|m| {
                let body = if m.body.len() > MAX_PEEK_BODY {
                    let mut cut = MAX_PEEK_BODY;
                    while !m.body.is_char_boundary(cut) {
                        cut -= 1;
                    }
                    format!("{}…", &m.body[..cut])
                } else {
                    m.body.clone()
                };
                Peeked {
                    id: m.message_id.clone(),
                    body,
                    received: m.receive_count,
                    state: if m.invisible_until.is_some_and(|until| until > now) {
                        MessageState::InFlight
                    } else if m.available_at > now {
                        MessageState::Delayed
                    } else {
                        MessageState::Visible
                    },
                    age_ms: ago(m.sent_at),
                }
            })
            .collect();
        let truncated = items.len() > most;
        items.truncate(most);
        (items, truncated)
    }

    /// How many items a DynamoDB table holds, read directly from engine
    /// state so inventory refreshes never consume read capacity or pollute
    /// CloudWatch `ConsumedReadCapacityUnits`.
    pub fn table_item_count(&self, table: &str, region: &str) -> Option<u64> {
        let engine = self
            .router
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .engine
            .clone();
        let state =
            service_com_amazonaws_dynamodb_dynamodb_20120810::state::service_state(&*engine)?;
        let state = state.lock();
        state
            .regions
            .get(region)
            .and_then(|tables| tables.get(table))
            .map(|t| t.items.len() as u64)
    }

    /// Emails accepted by SES (both v1 and v2), read directly from engine
    /// state without mutating quotas or logs. When `identity` is `Some`,
    /// filters to emails sent from that address or domain; newest first.
    pub fn sent_emails(&self, identity: Option<&str>, most: usize) -> (Vec<SentEmail>, bool) {
        const MAX_EMAIL_BODY: usize = 16 * 1024;
        let clip = |s: &str| {
            if s.len() > MAX_EMAIL_BODY {
                let mut cut = MAX_EMAIL_BODY;
                while !s.is_char_boundary(cut) {
                    cut -= 1;
                }
                format!("{}…", &s[..cut])
            } else {
                s.to_string()
            }
        };
        let matches_identity =
            |from: &str| -> bool { identity.is_none_or(|id| sent_from(from, id)) };
        let engine = self
            .router
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .engine
            .clone();
        let now = std::time::SystemTime::now();
        let ago = |at: std::time::SystemTime| {
            now.duration_since(at)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0)
        };
        let mut items: Vec<(std::time::SystemTime, SentEmail)> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        if let Some(state) =
            service_com_amazonaws_sesv2_simpleemailservice_v2::state::service_state(&*engine)
        {
            let state = state.lock();
            for m in &state.sent_messages {
                let from = m.from.as_deref().unwrap_or_default();
                if !matches_identity(from) || !seen.insert(m.message_id.clone()) {
                    continue;
                }
                let to: Vec<String> = m.recipients().cloned().collect();
                let body = m
                    .body
                    .as_deref()
                    .or(m.body_html.as_deref())
                    .map(&clip)
                    .unwrap_or_default();
                items.push((
                    m.sent_at,
                    SentEmail {
                        id: m.message_id.clone(),
                        from: from.to_string(),
                        to,
                        subject: m.subject.clone().unwrap_or_default(),
                        body,
                        age_ms: ago(m.sent_at),
                    },
                ));
            }
        }
        if let Some(state) =
            service_com_amazonaws_ses_simpleemailservice::state::service_state(&*engine)
        {
            let state = state.lock();
            for m in &state.sent_messages {
                if !matches_identity(&m.source) || !seen.insert(m.message_id.clone()) {
                    continue;
                }
                items.push((
                    m.sent_at,
                    SentEmail {
                        id: m.message_id.clone(),
                        from: m.source.clone(),
                        to: m.destinations.clone(),
                        subject: m.subject.clone().unwrap_or_default(),
                        body: m.body.as_deref().map(&clip).unwrap_or_default(),
                        age_ms: ago(m.sent_at),
                    },
                ));
            }
        }
        // Newest first.
        items.sort_by(|a, b| b.0.cmp(&a.0));
        let truncated = items.len() > most;
        items.truncate(most);
        (items.into_iter().map(|(_, e)| e).collect(), truncated)
    }

    /// Serve `router` from now on, if `commit` (run while no call can reach
    /// either engine) says so: the account and what is said about it change
    /// over together.
    pub fn swap_with<T>(
        &self,
        router: Built,
        commit: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        let mut serving = self.router.write().unwrap_or_else(|e| e.into_inner());
        let committed = commit()?;
        *serving = router;
        Ok(committed)
    }

    /// Serve the account `offline` holds from now on (see [`Self::swap_with`]).
    pub fn adopt<T>(
        &self,
        offline: &Emulator,
        commit: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        let router = offline
            .router
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        self.swap_with(router, commit)
    }

    pub async fn handle(&self, request: http::Request<Bytes>) -> http::Response<Bytes> {
        self.serve(request, None, || ()).await.0
    }

    /// Serve a call from outside with id `id`: the calls it causes inside the
    /// emulator are recorded under it. `pin` is asked as the call takes the
    /// engine, before another can take its place.
    pub async fn handle_traced<T>(
        &self,
        request: http::Request<Bytes>,
        id: u64,
        pin: impl FnOnce() -> T,
    ) -> (http::Response<Bytes>, T) {
        self.serve(request, Some(id), pin).await
    }

    async fn serve<T>(
        &self,
        request: http::Request<Bytes>,
        id: Option<u64>,
        pin: impl FnOnce() -> T,
    ) -> (http::Response<Bytes>, T) {
        let (router, pinned) = {
            let built = self.router.read().unwrap_or_else(|e| e.into_inner());
            (built.router.clone(), pin())
        };
        let path = request.uri().path();
        let host = request.headers().get(http::header::HOST).cloned();
        let host_str = host
            .as_ref()
            .and_then(|h| h.to_str().ok())
            .unwrap_or_default();
        let execute_api = path.starts_with("/_aws/execute-api/")
            || host_str.to_ascii_lowercase().contains(".execute-api.");
        let invocation = path.ends_with("/invocations")
            || path.ends_with("/invoke-async")
            || path.ends_with("/invoke-async/")
            || path.ends_with("/response-streaming-invocations");
        // (The address it was asked at, where that is this machine's.)
        let asked = host
            .filter(|h| crate::server::loopback_host(Some(h)))
            .and_then(|h| Some(format!("http://{}", h.to_str().ok()?)))
            .unwrap_or_else(|| self.endpoint.to_string());
        let work = async move { router.handle_request(request).await };
        // A panic in a service answers 500 instead of taking the window down.
        let task = match id {
            Some(id) => tokio::spawn(crate::observe::within(id, work)),
            None => tokio::spawn(work),
        };
        let response = match task.await {
            Ok(response) if execute_api => response,
            Ok(response) => localize(response, &self.endpoint, &asked, invocation),
            Err(_) => http::Response::builder()
                .status(500)
                .header("content-type", "application/json")
                .body(Bytes::from_static(
                    br#"{"__type":"InternalFailure","message":"The emulator failed on this request."}"#,
                ))
                .expect("static response"),
        };
        (response, pinned)
    }
}

/// Whether an email's `From` (`a@b.c`, or `Shop <a@b.c>`) is of `identity`:
/// that address, or any at that domain.
pub fn sent_from(from: &str, identity: &str) -> bool {
    let from = lenslet_core::wire::email_address(from);
    from.eq_ignore_ascii_case(identity)
        || (!identity.contains('@')
            && from
                .rsplit_once('@')
                .is_some_and(|(_, domain)| domain.eq_ignore_ascii_case(identity)))
}

/// The fields of the emulator's answers that carry an address it made up
/// for a later request: a queue's, an upload's, a function's URL, a
/// presigned download's.
const URL_FIELDS: &[&str] = &[
    "QueueUrl",
    "QueueUrls",
    "Location",
    "FunctionUrl",
    "SubscribeURL",
    "UnsubscribeURL",
    "SigningCertURL",
    "Url",
    "URL",
    // Cognito: a user pool's addresses, and its OpenID discovery document.
    "PreSignedUrl",
    "ImageUrl",
    "CSSUrl",
    "jwks_uri",
    "authorization_endpoint",
    "token_endpoint",
    "userinfo_endpoint",
    "revocation_endpoint",
    "end_session_endpoint",
    // API Gateway v2: HTTP and WebSocket API endpoints.
    "ApiEndpoint",
    "apiEndpoint",
];

/// The emulator names only `https://` URLs: [`UNSERVED_URL_BASE`] when
/// embedded, or `https://` and the request's host (`127.0.0.1`, `[::1]`,
/// `localhost`, a bucket's `shop.localhost`). Lenslet serves plain HTTP on
/// loopback, so the URLs it hands out are rewritten to name Lenslet: in the
/// `Location` header, and in the fields of its answers that carry one
/// ([`URL_FIELDS`]). Nothing else is touched: what your code stored (an
/// object, an item, a parameter, a secret, a message) and what a function
/// answered (`invocation`) come back as they went in.
fn localize(
    response: http::Response<Bytes>,
    endpoint: &str,
    asked: &str,
    invocation: bool,
) -> http::Response<Bytes> {
    let (mut parts, body) = response.into_parts();
    let at = At {
        endpoint,
        port: endpoint.rsplit(':').next().unwrap_or_default(),
        asked,
    };
    for name in [http::header::LOCATION, http::header::CONTENT_LOCATION] {
        if let Some(local) = parts
            .headers
            .get(&name)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| local_url(v, &at))
            .and_then(|v| http::HeaderValue::from_str(&v).ok())
        {
            parts.headers.insert(name, local);
        }
    }
    // Only service documents, never object data (an object, even one that is
    // JSON or XML, comes with its ETag) or a function's answer.
    let kind = parts
        .headers
        .get(http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    let document = !invocation && !parts.headers.contains_key(http::header::ETAG);
    let text = std::str::from_utf8(&body).ok().filter(|_| document);
    let local = match text {
        Some(text) if kind.contains("json") => localize_json(text, &at).map(Bytes::from),
        Some(text) if kind.contains("xml") => localize_xml(text, &at).map(Bytes::from),
        // Smithy RPCv2 CBOR: the same fields, each string at its new length.
        _ if document && kind.contains("cbor") => {
            lenslet_core::cbor::map_values(&body, &|key, text| {
                key.filter(|k| URL_FIELDS.contains(k))
                    .and_then(|_| local_url(text, &at))
            })
            .filter(|out| *out != body)
            .map(Bytes::from)
        }
        _ => None,
    };
    let body = match local {
        Some(local) => {
            parts.headers.remove(http::header::CONTENT_LENGTH);
            local
        }
        None => body,
    };
    http::Response::from_parts(parts, body)
}

/// Where Lenslet is.
struct At<'a> {
    endpoint: &'a str,
    port: &'a str,
    /// The address the call was sent to, which its sender can reach.
    asked: &'a str,
}

/// `url` naming Lenslet, when the emulator made it up: [`UNSERVED_URL_BASE`],
/// or `https://` and a loopback host on Lenslet's `port`.
fn local_url(url: &str, at: &At) -> Option<String> {
    if let Some(rest) = url.strip_prefix(UNSERVED_URL_BASE)
        && (rest.is_empty() || rest.starts_with(['/', '?']))
    {
        return Some(format!("{}{rest}", at.endpoint));
    }
    let rest = url.strip_prefix("https://")?;
    let authority = rest.split(['/', '?']).next().unwrap_or(rest);
    let (_, on) = authority.rsplit_once(':')?;
    let host = http::HeaderValue::from_str(authority).ok()?;
    if on != at.port || !crate::server::loopback_host(Some(&host)) {
        return None;
    }
    // A queue's is at `sqs.us-east-1.localhost`, a name not every machine
    // finds: where the call was made is found.
    let queue = authority.starts_with("sqs.") && authority.contains(".localhost:");
    Some(match queue {
        true => format!("{}{}", at.asked, &rest[authority.len()..]),
        false => format!("http://{rest}"),
    })
}

fn localize_json(text: &str, at: &At) -> Option<String> {
    use serde_json::Value;
    fn walk(value: &mut Value, url: bool, f: &dyn Fn(&str) -> Option<String>) -> bool {
        match value {
            Value::String(s) if url => f(s).map(|local| *s = local).is_some(),
            Value::Array(items) => items
                .iter_mut()
                .fold(false, |changed, v| walk(v, url, f) | changed),
            Value::Object(fields) => fields.iter_mut().fold(false, |changed, (k, v)| {
                walk(v, URL_FIELDS.contains(&k.as_str()), f) | changed
            }),
            _ => false,
        }
    }
    let mut value: Value = serde_json::from_str(text).ok()?;
    walk(&mut value, false, &|s| local_url(s, at))
        .then(|| serde_json::to_string(&value).ok())
        .flatten()
}

fn localize_xml(text: &str, here: &At) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let mut changed = false;
    let mut rest = text;
    while let Some(at) = rest.find('<') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let field = URL_FIELDS.iter().find(|f| {
            rest[1..]
                .strip_prefix(**f)
                .is_some_and(|r| r.starts_with('>'))
        });
        let close = field.map(|f| format!("</{f}>"));
        let found = field.zip(close.as_ref()).and_then(|(f, close)| {
            let open = f.len() + 2;
            rest[open..].find(close.as_str()).map(|end| (open, end))
        });
        let Some((open, end)) = found else {
            out.push('<');
            rest = &rest[1..];
            continue;
        };
        let value = &rest[open..open + end];
        out.push_str(&rest[..open]);
        match local_url(value, here) {
            Some(local) => {
                out.push_str(&local);
                changed = true;
            }
            None => out.push_str(value),
        }
        rest = &rest[open + end..];
    }
    out.push_str(rest);
    changed.then_some(out)
}

/// An engine and the router that serves it.
#[derive(Clone)]
pub struct Built {
    router: MultiServiceRouter,
    engine: Arc<engine::InMemoryEngine>,
}

impl Built {
    /// Which engine this is (see [`Emulator::identity`]).
    pub fn identity(&self) -> u64 {
        self.router.identity()
    }
}

/// A message a queue holds, as a peek sees it.
#[derive(Clone, Debug, PartialEq)]
pub struct Peeked {
    pub id: String,
    pub body: String,
    /// How many times a consumer received it without deleting it.
    pub received: u32,
    pub state: MessageState,
    pub age_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MessageState {
    Visible,
    /// Received, not yet deleted: hidden until its visibility timeout ends.
    InFlight,
    /// Sent with a delay that has not passed.
    Delayed,
}

/// An email accepted by SES (v1 or v2), read directly from engine state.
#[derive(Clone, Debug, PartialEq)]
pub struct SentEmail {
    pub id: String,
    pub from: String,
    pub to: Vec<String>,
    pub subject: String,
    pub body: String,
    pub age_ms: u64,
}

fn build() -> Built {
    std::thread::Builder::new()
        .name("lenslet-emulator-build".into())
        .stack_size(BUILD_STACK)
        .spawn(move || {
            let engine = Arc::new(engine::InMemoryEngine::new());
            let mut router = MultiServiceRouter::new();
            macro_rules! serve {
                ($($krate:ident),* $(,)?) => {
                    $(router.register_service($krate::EmulatedService::new(engine.clone()));)*
                };
            }
            serve!(
                service_com_amazonaws_s3_amazons3,
                service_com_amazonaws_dynamodb_dynamodb_20120810,
                service_com_amazonaws_sqs_amazonsqs,
                service_com_amazonaws_sns_amazonsimplenotificationservice,
                service_com_amazonaws_sts_awssecuritytokenservicev20110615,
                service_com_amazonaws_iam_awsidentitymanagementv20100508,
                service_com_amazonaws_kms_trentservice,
                service_com_amazonaws_lambda_awsgirapiservice,
                service_com_amazonaws_secretsmanager_secretsmanager,
                service_com_amazonaws_ssm_amazonssm,
                service_com_amazonaws_eventbridge_awsevents,
                service_com_amazonaws_cloudwatchlogs_logs_20140328,
                service_com_amazonaws_sfn_awsstepfunctions,
                service_com_amazonaws_kinesis_kinesis_20131202,
                service_com_amazonaws_cloudwatch_graniteserviceversion20100801,
                service_com_amazonaws_dynamodbstreams_dynamodbstreams_20120810,
                service_com_amazonaws_cognitoidentityprovider_awscognitoidentityproviderservice,
                service_com_amazonaws_firehose_firehose_20150804,
                service_com_amazonaws_apigateway_backplanecontrolservice,
                service_com_amazonaws_apigatewayv2_apigatewayv2,
                service_com_amazonaws_ses_simpleemailservice,
                service_com_amazonaws_sesv2_simpleemailservice_v2,
            );
            // Any credentials work: Lenslet is local, and keys that change on
            // every fresh start would break the code pointed at it.
            router.set_request_authentication(false);
            Built { router, engine }
        })
        .expect("spawn the emulator build thread")
        .join()
        .expect("build the emulator")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(kind: &str, body: &str) -> http::Response<Bytes> {
        http::Response::builder()
            .header("content-type", kind)
            .header("location", "https://shop.localhost:4510/a.txt")
            .body(Bytes::from(body.to_string()))
            .unwrap()
    }

    #[test]
    fn an_emails_sender_can_have_a_name() {
        assert!(sent_from("Shop <no-reply@shop.dev>", "no-reply@shop.dev"));
        assert!(sent_from("Shop <no-reply@shop.dev>", "Shop.dev"));
        assert!(sent_from("no-reply@shop.dev", "shop.dev"));
        assert!(!sent_from("Shop <no-reply@shop.dev>", "dev"));
        assert!(!sent_from("shop.dev <a@b.c>", "shop.dev"));
    }

    #[test]
    fn names_lenslet_only_in_the_urls_the_emulator_made_up() {
        let endpoint = "http://127.0.0.1:4510";
        let r = localize(
            response(
                "application/x-amz-json-1.0",
                r#"{"QueueUrl":"https://[::1]:4510/000000000000/jobs","Note":"https://127.0.0.1:4510/x"}"#,
            ),
            endpoint,
            endpoint,
            false,
        );
        assert_eq!(r.headers()["location"], "http://shop.localhost:4510/a.txt");
        assert_eq!(
            r.body(),
            r#"{"QueueUrl":"http://[::1]:4510/000000000000/jobs","Note":"https://127.0.0.1:4510/x"}"#
        );
        let r = localize(
            response(
                "text/xml",
                "<R><QueueUrls>https://emulator.invalid/0/q</QueueUrls><QueueUrl>https://localhost:4510/0/q</QueueUrl><Body>https://localhost:4510/0/q</Body></R>",
            ),
            endpoint,
            endpoint,
            false,
        );
        assert_eq!(
            r.body(),
            "<R><QueueUrls>http://127.0.0.1:4510/0/q</QueueUrls><QueueUrl>http://localhost:4510/0/q</QueueUrl><Body>https://localhost:4510/0/q</Body></R>"
        );
        // A queue's host is one not every machine finds.
        let queue = r#"{"QueueUrl":"https://sqs.us-east-1.localhost:4510/0/jobs"}"#;
        let r = localize(
            response("application/x-amz-json-1.0", queue),
            endpoint,
            "http://[::1]:4510",
            false,
        );
        assert_eq!(r.body(), r#"{"QueueUrl":"http://[::1]:4510/0/jobs"}"#);
        // CBOR: the URL rewritten in place, at its new length.
        let url = "https://localhost:4510/000000000000/jobs";
        let mut cbor = vec![0xa1, 0x68];
        cbor.extend_from_slice(b"QueueUrl");
        cbor.extend_from_slice(&[0x78, url.len() as u8]);
        cbor.extend_from_slice(url.as_bytes());
        let r = localize(
            http::Response::builder()
                .header("content-type", "application/cbor")
                .body(Bytes::from(cbor))
                .unwrap(),
            endpoint,
            endpoint,
            false,
        );
        assert_eq!(
            lenslet_core::cbor::decode_cbor(r.body()).unwrap()["QueueUrl"],
            "http://localhost:4510/000000000000/jobs"
        );
        // What your code stored or a function answered is left as it is.
        for (kind, body, invocation) in [
            (
                "application/json",
                r#"{"QueueUrl":"https://localhost:4510/0/q"}"#,
                true,
            ),
            (
                "application/x-amz-json-1.1",
                r#"{"Parameter":{"Value":"https://localhost:4510/0/q"}}"#,
                false,
            ),
            (
                "application/x-amz-json-1.0",
                r#"{"Item":{"QueueUrl":{"S":"https://localhost:4510/0/q"}}}"#,
                false,
            ),
            // Another port, or not this machine: not the emulator's.
            (
                "application/json",
                r#"{"Url":"https://localhost:9999/x"}"#,
                false,
            ),
            (
                "application/json",
                r#"{"Url":"https://example.com:4510/x"}"#,
                false,
            ),
        ] {
            let r = localize(response(kind, body), endpoint, endpoint, invocation);
            assert_eq!(r.body(), body);
        }
    }
}
