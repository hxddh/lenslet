//! Building an account again from the calls that made it, on an engine of
//! its own: each call sent again in order, with the ids the first account
//! made up swapped for the new account's, at the pace what it set off needs,
//! and Lenslet's grants sent with their roles.

use crate::{
    emulator::Emulator,
    session::{ResourceId, Sent},
};

/// What a rewind sent again: the calls that made the account (Lenslet's own
/// grants, sent with their roles, are not among them), and how many failed.
#[derive(Clone, Copy, Debug, Default)]
pub struct Replayed {
    pub sent: usize,
    pub failed: usize,
}

/// Why a call sent again failed, and whether to send it once more.
#[derive(PartialEq)]
enum Retry {
    /// What it acts on is busy (a function being created): it will be ready.
    Busy,
    /// What it names is not there yet: it may be on its way (a table being
    /// created), unless it was a handle the first account made up.
    Missing,
    /// Any other error is final.
    Never,
}

fn retry(status: u16, code: &str) -> Retry {
    let has = |words: &[&str]| words.iter().any(|w| code.contains(w));
    if matches!(status, 409 | 429 | 503)
        || has(&[
            "InUse",
            "Conflict",
            "Pending",
            "NotReady",
            "Throttl",
            "TooManyRequests",
        ])
    {
        return Retry::Busy;
    }
    // A handle the first account made up (a message's receipt, an upload's
    // id) names nothing in the new one, however long it waits.
    if has(&["ReceiptHandle", "NoSuchUpload", "Invalid"]) {
        return Retry::Never;
    }
    if has(&["NotFound", "NoSuch", "NonExistent", "DoesNotExist"]) {
        return Retry::Missing;
    }
    Retry::Never
}

/// How long a call sent again waits for what it acts on to be ready.
const READY_WAIT: std::time::Duration = std::time::Duration::from_secs(10);
/// How long it waits for what it names to appear, once nothing else is
/// going on (the emulator's resources settle in a few seconds).
const APPEAR_WAIT: std::time::Duration = std::time::Duration::from_millis(3500);

/// How far a rebuild is: the calls sent again so far, of how many. `None`
/// while no account is being rebuilt.
pub type Progress = std::sync::Arc<std::sync::Mutex<Option<(usize, usize)>>>;

/// The longest a call waits for what the one before it set off (a delivery,
/// a function's run) to finish before it is sent.
const MAX_PACE: std::time::Duration = std::time::Duration::from_secs(3);
/// What set off is over once AWS has done nothing for this long.
const QUIET: std::time::Duration = std::time::Duration::from_millis(150);

/// An account being built on a new engine of its own, not yet serving, from
/// the calls that made it. What it is sent first is the account's history;
/// then, round after round, what your code sent to the account in use
/// meanwhile, until nothing is left and the two change places.
pub(crate) struct Replay {
    pub built: Emulator,
    /// Tells the observer that this engine's calls are not news.
    rebuild: crate::observe::Rebuild,
    progress: Progress,
    pub replayed: Replayed,
    /// The history as the new account has it. It names the ids the new
    /// engine made up (its calls rewritten, each call's own made-up ids the
    /// new ones), so the calls made after it, which name those, rebuild
    /// again: a rewind after a rewind, a save after an open.
    pub history: Vec<Sent>,
    issued: Issued,
    /// What Lenslet allowed roles, and the roles the new account has: a grant
    /// is sent once its role exists, and once more each time it is created.
    standing: Vec<((String, String), Sent)>,
    roles: std::collections::HashSet<String>,
    /// The same for Lenslet's fixes and the resources they are to.
    fixes: Vec<((ResourceId, &'static str), Sent)>,
    made: std::collections::HashSet<ResourceId>,
    /// When the last call sent was first made.
    previous: Option<u64>,
    /// How much longer calls may wait for what they name to appear, once the
    /// history is sent (what your code did meanwhile can name what a rewind
    /// took back, and would each wait in vain).
    patience: Option<std::time::Duration>,
}

impl Replay {
    /// A new, empty engine for the account `emulator` serves.
    pub async fn start(emulator: &Emulator, progress: &Progress) -> Result<Replay, String> {
        let router = tokio::task::spawn_blocking(Emulator::build)
            .await
            .map_err(|_| "could not start a new engine".to_string())?;
        let built = emulator.offline(router);
        Ok(Replay {
            rebuild: crate::observe::Rebuild::start(built.identity()),
            built,
            progress: progress.clone(),
            replayed: Replayed::default(),
            history: Vec::new(),
            issued: Issued::default(),
            standing: Vec::new(),
            roles: Default::default(),
            fixes: Vec::new(),
            made: Default::default(),
            previous: None,
            patience: None,
        })
    }
}

pub(crate) fn set(progress: &Progress, to: Option<(usize, usize)>) {
    *progress.lock().unwrap_or_else(|e| e.into_inner()) = to;
}

/// The ids the first account made up, and the new account's for them.
#[derive(Default)]
struct Issued {
    new: std::collections::HashMap<String, String>,
    /// How long the ids beginning with these bytes are, longest first: a
    /// text is looked through once, however many ids there are.
    starts: std::collections::HashMap<[u8; ID_START], Vec<usize>>,
}

/// No made-up id is shorter: API Gateway's of a resource, a route.
const ID_START: usize = 6;
/// An id shorter than this is any word's length: only API Gateway's own
/// calls are looked through for one.
const SHORT_ID: usize = 8;
/// An id shorter than this counts only on its own, not inside a longer word.
const WORD_ID: usize = 16;

impl Issued {
    fn add(&mut self, old: String, new: String) {
        let Some(start) = old.as_bytes().first_chunk::<ID_START>() else {
            return;
        };
        let lengths = self.starts.entry(*start).or_default();
        if let Err(at) = lengths.binary_search_by(|len| old.len().cmp(len)) {
            lengths.insert(at, old.len());
        }
        self.new.insert(old, new);
    }

    /// The id `text` has at `at`, and the new one for it.
    fn at(&self, text: &str, at: usize, short: bool) -> Option<(usize, &str)> {
        let bytes = text.as_bytes();
        let lengths = self.starts.get(bytes[at..].first_chunk::<ID_START>()?)?;
        lengths.iter().find_map(|&len| {
            // `get`: an id never ends inside a character.
            let new = self.new.get(text.get(at..at + len)?)?;
            let word = |b: Option<&u8>| b.is_some_and(u8::is_ascii_alphanumeric);
            let inside = word(at.checked_sub(1).map(|i| &bytes[i])) || word(bytes.get(at + len));
            ((short || len >= SHORT_ID) && (len >= WORD_ID || !inside))
                .then_some((len, new.as_str()))
        })
    }

    /// `text` naming the new ids, if it named any of the old ones; `short`
    /// ones too, when it is of a call to API Gateway.
    fn swap(&self, text: &str, short: bool) -> Option<String> {
        let mut out = String::new();
        let (mut at, mut done) = (0, 0);
        while at + ID_START <= text.len() {
            match self.at(text, at, short) {
                Some((len, new)) => {
                    out.push_str(&text[done..at]);
                    out.push_str(new);
                    at += len;
                    done = at;
                }
                None => at += 1,
            }
        }
        (done > 0).then(|| {
            out.push_str(&text[done..]);
            out
        })
    }

    /// `sent` naming the new account's ids instead of the first one's: in its
    /// address, and in its body as its protocol writes it.
    fn apply<'a>(&self, sent: &'a Sent) -> std::borrow::Cow<'a, Sent> {
        if self.new.is_empty() {
            return std::borrow::Cow::Borrowed(sent);
        }
        let path = sent.uri.path_and_query().map_or("/", |p| p.as_str());
        let service = lenslet_core::wire::wire_info(&sent.headers, path).service;
        let short = matches!(service.as_str(), "apigateway" | "execute-api");
        let uri = self.uri(&sent.uri, short);
        let body = self.body(sent, &service, short);
        let headers = self.headers(&sent.headers, short);
        if uri.is_none() && body.is_none() && headers.is_none() {
            return std::borrow::Cow::Borrowed(sent);
        }
        let mut sent = sent.clone();
        if let Some(headers) = headers {
            sent.headers = headers;
        }
        if let Some(uri) = uri {
            sent.uri = uri;
        }
        if let Some(body) = body {
            plain(&mut sent.headers, body.len());
            sent.body = bytes::Bytes::from(body);
        }
        std::borrow::Cow::Owned(sent)
    }

    /// The headers with the new ids: a KMS key named for S3's encryption
    /// (`x-amz-server-side-encryption-aws-kms-key-id`) and the like. The
    /// signature's own headers are left as they are.
    fn headers(&self, headers: &http::HeaderMap, short: bool) -> Option<http::HeaderMap> {
        let mut changed = false;
        let mut out = headers.clone();
        for (name, value) in headers {
            if matches!(
                name.as_str(),
                "authorization" | "x-amz-date" | "x-amz-content-sha256" | "x-amz-security-token"
            ) {
                continue;
            }
            let Some(text) = value.to_str().ok().and_then(|v| self.swap(v, short)) else {
                continue;
            };
            if let Ok(value) = http::HeaderValue::from_str(&text) {
                out.insert(name.clone(), value);
                changed = true;
            }
        }
        changed.then_some(out)
    }

    /// The address with the new ids, each part of it read percent-decoded
    /// (a receipt handle's `+`, `/` and `=` travel as `%2B`, `%2F`, `%3D`).
    fn uri(&self, uri: &http::Uri, short: bool) -> Option<http::Uri> {
        let mut changed = false;
        let mut swap =
            |part: &str| match self.swap(&lenslet_core::wire::percent_decode_path(part), short) {
                Some(new) => {
                    changed = true;
                    encode(&new)
                }
                None => part.to_string(),
            };
        let path: Vec<String> = uri.path().split('/').map(&mut swap).collect();
        let mut local = path.join("/");
        if let Some(query) = uri.query() {
            let pairs: Vec<String> = query
                .split('&')
                .map(|pair| match pair.split_once('=') {
                    Some((key, value)) => format!("{key}={}", swap(value)),
                    None => pair.to_string(),
                })
                .collect();
            local = format!("{local}?{}", pairs.join("&"));
        }
        changed.then(|| local.parse().ok()).flatten()
    }

    /// The body with the new ids, unframed and inflated: CBOR rewritten item
    /// for item, a Query form field by field, JSON and XML as text. An S3
    /// body is an object's data (S3's ids are in the address): never touched.
    fn body(&self, sent: &Sent, service: &str, short: bool) -> Option<Vec<u8>> {
        if sent.body.is_empty() {
            return None;
        }
        // An S3 object's data is the code's own. A bucket's configuration
        // (its encryption naming a KMS key, its notifications) is not.
        if service == "s3" && !bucket_configuration(&sent.uri) {
            return None;
        }
        let payload = lenslet_core::body::decode(&sent.headers, &sent.body).bytes;
        let kind = sent
            .headers
            .get(http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        if kind.contains("cbor") {
            let out = lenslet_core::cbor::map_text(&payload, &|text| self.swap(text, short))?;
            return (out != *payload).then_some(out);
        }
        let text = std::str::from_utf8(&payload).ok()?;
        if kind.starts_with("application/x-www-form-urlencoded")
            || lenslet_core::wire::form_action(&payload).is_some()
        {
            let mut changed = false;
            let form: Vec<String> = text
                .split('&')
                .map(|pair| {
                    let swapped = pair.split_once('=').and_then(|(key, value)| {
                        let new =
                            self.swap(&lenslet_core::wire::percent_decode_query(value), short)?;
                        Some(format!("{key}={}", encode(&new)))
                    });
                    changed |= swapped.is_some();
                    swapped.unwrap_or_else(|| pair.to_string())
                })
                .collect();
            return changed.then(|| form.join("&").into_bytes());
        }
        self.swap(text, short).map(String::into_bytes)
    }
}

/// Percent-encoding for a URI part or a form value: all but the characters
/// that never need it.
fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// The headers of a request whose body is now its plain payload of `len`
/// bytes: no framing or compression said of it, no checksum of what it was.
fn plain(headers: &mut http::HeaderMap, len: usize) {
    let kept: Vec<String> = headers
        .get_all(http::header::CONTENT_ENCODING)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(|e| e.trim().to_string())
        .filter(|e| {
            !["aws-chunked", "gzip", "x-gzip", ""].contains(&e.to_ascii_lowercase().as_str())
        })
        .collect();
    headers.remove(http::header::CONTENT_ENCODING);
    if !kept.is_empty()
        && let Ok(value) = http::HeaderValue::from_str(&kept.join(", "))
    {
        headers.insert(http::header::CONTENT_ENCODING, value);
    }
    if headers
        .get("x-amz-content-sha256")
        .is_some_and(|v| v.as_bytes().starts_with(b"STREAMING-"))
    {
        headers.insert(
            "x-amz-content-sha256",
            http::HeaderValue::from_static("UNSIGNED-PAYLOAD"),
        );
    }
    let stale: Vec<http::HeaderName> = headers
        .keys()
        .filter(|name| {
            let name = name.as_str();
            name.starts_with("x-amz-checksum-")
                || matches!(
                    name,
                    "x-amz-decoded-content-length"
                        | "x-amz-trailer"
                        | "x-amz-sdk-checksum-algorithm"
                        | "content-md5"
                )
        })
        .cloned()
        .collect();
    for name in stale {
        headers.remove(name);
    }
    headers.insert(http::header::CONTENT_LENGTH, http::HeaderValue::from(len));
}

/// The ids a call's answer made up, in order: the ones each kind of call is
/// known to make up (an S3 multipart upload's, the receipt handles of the
/// messages an SQS receive took), and every UUID in the answer the request
/// did not hold (a KMS key's, an event source mapping's, a subscription's, an
/// execution's): what later calls name, and what the same call sent again
/// makes up anew, in the same places.
pub fn issued_ids(operation: &str, request: &[u8], response: &[u8]) -> Vec<String> {
    let text = match std::str::from_utf8(response) {
        Ok(text) => std::borrow::Cow::Borrowed(text),
        Err(_) => match lenslet_core::cbor::decode_cbor_json(response) {
            Some(json) => std::borrow::Cow::Owned(json),
            None => return Vec::new(),
        },
    };
    let tags = |tag: &str| -> Vec<String> {
        let (open, close) = (format!("<{tag}>"), format!("</{tag}>"));
        text.split(open.as_str())
            .skip(1)
            .filter_map(|rest| {
                rest.split_once(close.as_str())
                    .map(|(id, _)| id.to_string())
            })
            .collect()
    };
    let json = || serde_json::from_str::<serde_json::Value>(&text).unwrap_or_default();
    let mut ids = match operation {
        "CreateMultipartUpload" => tags("UploadId"),
        // A Cognito user pool's id is no UUID: `us-east-1_AbC123xyz`.
        "CreateUserPool" => json()["UserPool"]["Id"]
            .as_str()
            .map(|id| vec![id.to_string()])
            .unwrap_or_default(),
        // An app client's id, which the calls that sign users in name.
        "CreateUserPoolClient" => json()["UserPoolClient"]["ClientId"]
            .as_str()
            .map(|id| vec![id.to_string()])
            .unwrap_or_default(),
        // A table's stream: its ARN ends in the time it was made.
        "CreateTable" | "UpdateTable" => json()["TableDescription"]["LatestStreamArn"]
            .as_str()
            .map(|arn| vec![arn.to_string()])
            .unwrap_or_default(),
        // API Gateway's are no UUIDs: ten letters and digits, six for what is
        // in a REST API. v1 says `id`, v2 `apiId` or `ApiId` and the like.
        _ if minted_by_gateway(operation).is_some() => {
            let v = json();
            let field = |name: &str| {
                v.as_object()?.iter().find_map(|(key, value)| {
                    key.eq_ignore_ascii_case(name)
                        .then(|| value.as_str().map(str::to_string))?
                })
            };
            minted_by_gateway(operation)
                .into_iter()
                .flatten()
                .find_map(|name| field(name))
                .into_iter()
                .collect()
        }
        "ReceiveMessage" if text.starts_with('<') => tags("ReceiptHandle"),
        "ReceiveMessage" => json()["Messages"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|m| m["ReceiptHandle"].as_str().map(str::to_string))
            .collect(),
        _ => Vec::new(),
    };
    // A message's own content is the code's, not made up: only the kinds above.
    if operation != "ReceiveMessage" {
        let asked = String::from_utf8_lossy(request);
        // The request's own id is in some answers (the Query protocol's
        // `ResponseMetadata`): never named again.
        let answer = match (
            text.find("<ResponseMetadata>"),
            text.find("</ResponseMetadata>"),
        ) {
            (Some(a), Some(b)) if a < b => format!("{}{}", &text[..a], &text[b..]),
            _ => text.to_string(),
        };
        for id in uuids(&answer) {
            if !asked.contains(&id) && !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    // After the rest: an account saved before these were kept has the ones
    // before them, in the same places.
    let later = match operation {
        // The resource every other hangs under.
        "CreateRestApi" => json()["rootResourceId"].as_str().map(str::to_string),
        // A secret's ARN ends in letters of its own.
        "CreateSecret" => json()["ARN"].as_str().map(str::to_string),
        _ => None,
    };
    ids.extend(later);
    // Short ids would match more than themselves.
    let shortest = if minted_by_gateway(operation).is_some() {
        ID_START
    } else {
        SHORT_ID
    };
    ids.into_iter().filter(|id| id.len() >= shortest).collect()
}

/// The fields of API Gateway's answer to `operation` that name what it made,
/// v2's own first; `None` for an operation that makes nothing with an id.
fn minted_by_gateway(operation: &str) -> Option<&'static [&'static str]> {
    Some(match operation {
        "CreateRestApi"
        | "ImportRestApi"
        | "CreateResource"
        | "CreateUsagePlan"
        | "CreateApiKey"
        | "CreateRequestValidator" => &["id"],
        "CreateDeployment" => &["deploymentId", "id"],
        "CreateAuthorizer" => &["authorizerId", "id"],
        "CreateVpcLink" => &["vpcLinkId", "id"],
        "CreateModel" => &["modelId", "id"],
        "CreateApi" | "ImportApi" => &["apiId"],
        "CreateIntegration" => &["integrationId"],
        "CreateIntegrationResponse" => &["integrationResponseId"],
        "CreateRoute" => &["routeId"],
        "CreateRouteResponse" => &["routeResponseId"],
        _ => return None,
    })
}

/// The UUIDs (`8-4-4-4-12` hex digits) in `text`, in order.
fn uuids(text: &str) -> Vec<String> {
    const SHAPE: [usize; 5] = [8, 4, 4, 4, 12];
    let bytes = text.as_bytes();
    let hex = |b: u8| b.is_ascii_hexdigit();
    let mut found = Vec::new();
    let mut at = 0;
    while at + 36 <= bytes.len() {
        let candidate = &bytes[at..at + 36];
        let mut pos = 0;
        let shaped = SHAPE.iter().enumerate().all(|(i, len)| {
            let part = candidate[pos..pos + len].iter().all(|b| hex(*b));
            pos += len;
            let dash = i == 4 || candidate.get(pos) == Some(&b'-');
            pos += 1;
            part && dash
        });
        let bounded =
            (at == 0 || !hex(bytes[at - 1])) && bytes.get(at + 36).is_none_or(|b| !hex(*b));
        if shaped && bounded {
            found.push(text[at..at + 36].to_string());
            at += 36;
        } else {
            at += 1;
        }
    }
    found
}

impl Replay {
    /// Send the account's history to the engine being built, in order, each
    /// call once what the one before set off is over, then let what they set
    /// off finish.
    pub async fn history(&mut self, log: &[Sent]) {
        self.send(log).await;
        // Until AWS has been quiet a moment, for at most a while.
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        self.settle(
            std::time::Duration::from_millis(1500),
            std::time::Duration::from_secs(20),
        )
        .await;
    }

    /// Send what your code sent to the account in use meanwhile.
    pub async fn meanwhile(&mut self, sent: &[Sent]) {
        self.patience.get_or_insert(APPEAR_WAIT);
        self.send(sent).await;
        self.settle(QUIET, MAX_PACE).await;
    }

    async fn settle(&self, quiet: std::time::Duration, most: std::time::Duration) {
        let deadline = std::time::Instant::now() + most;
        while !self.rebuild.settled(quiet.as_millis() as u64)
            && std::time::Instant::now() < deadline
        {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    async fn send(&mut self, log: &[Sent]) {
        let theirs = |s: &&Sent| s.granted().is_none() && s.fix.is_none();
        let total = self.replayed.sent + log.iter().filter(theirs).count();
        set(&self.progress, Some((self.replayed.sent, total)));
        for sent in log {
            let appear = self.patience.unwrap_or(APPEAR_WAIT);
            if let Some(key) = sent.fix_key() {
                self.fixes.retain(|(k, _)| *k != key);
                let rewritten = self.issued.apply(sent).into_owned();
                if self.made.contains(&key.0) {
                    when_ready(&self.built, &rewritten).await;
                }
                self.fixes.push((key, sent.clone()));
                self.history.push(rewritten);
                continue;
            }
            if let Some(key) = sent.granted() {
                self.standing.retain(|(k, _)| *k != key);
                let rewritten = self.issued.apply(sent).into_owned();
                if self.roles.contains(&key.0) {
                    let _ = send_one(&self.built, &self.rebuild, &rewritten, appear).await;
                }
                self.standing.push((key, sent.clone()));
                self.history.push(rewritten);
                continue;
            }
            // Not the session's pace (the time the code's author took between
            // commands): only until what the call before set off (a delivery, a
            // function's run) is over, and never longer than that call waited.
            if let Some(previous) = self.previous.replace(sent.at_ms) {
                let gap = std::time::Duration::from_millis(sent.at_ms.saturating_sub(previous));
                self.settle(QUIET, gap.min(MAX_PACE)).await;
            }
            self.replayed.sent += 1;
            set(&self.progress, Some((self.replayed.sent, total)));
            let sent = self.issued.apply(sent).into_owned();
            let started = std::time::Instant::now();
            let Some(response) = send_one(&self.built, &self.rebuild, &sent, appear).await else {
                self.replayed.failed += 1;
                match &mut self.patience {
                    // Kept as it was: what it would have made is not in the account.
                    None => self.history.push(sent),
                    // It never was in this one.
                    Some(left) => *left = left.saturating_sub(started.elapsed()),
                }
                continue;
            };
            let mut kept = sent.clone();
            if !sent.issued.is_empty() {
                let (_, operation) =
                    crate::server::operation(&sent.method, &sent.uri, &sent.headers, &sent.body);
                let request = lenslet_core::body::decode(&sent.headers, &sent.body).bytes;
                let new = issued_ids(&operation, &request, response.body());
                for (old, new) in sent.issued.iter().zip(&new) {
                    self.issued.add(old.clone(), new.clone());
                }
                // What this account made up, for the next rebuild to follow.
                if !new.is_empty() {
                    kept.issued = new;
                }
            }
            self.history.push(kept);
            self.follow(&sent, appear).await;
        }
    }

    /// After your code's call `sent`: what Lenslet changed of the resource
    /// or the role it made is made again, and what it took over is not.
    async fn follow(&mut self, sent: &Sent, appear: std::time::Duration) {
        if let Some(target) = sent.created() {
            // If the code's own create call already satisfies a standing fix,
            // do not overwrite it with Lenslet's old fix, and drop it from
            // history so a future rewind does not resurrect it.
            let mut retired_keys: Vec<(ResourceId, &'static str)> = Vec::new();
            self.fixes.retain(|((t, setting), fix)| {
                let retired = *t == target
                    && fix
                        .setting_value(setting)
                        .is_some_and(|value| sent.created_satisfies(setting, &value));
                if retired {
                    retired_keys.push((t.clone(), *setting));
                }
                !retired
            });
            if !retired_keys.is_empty() {
                self.history.retain(|h| {
                    h.fix_key()
                        .is_none_or(|k| !retired_keys.iter().any(|r| *r == k))
                });
            }
            for (_, fix) in self.fixes.iter().filter(|((t, _), _)| *t == target) {
                when_ready(&self.built, &self.issued.apply(fix)).await;
            }
            self.made.insert(target);
        } else if let Some(target) = sent.changed() {
            let mut retired_keys: Vec<(ResourceId, &'static str)> = Vec::new();
            self.fixes.retain(|((t, setting), fix)| {
                let retired = *t == target
                    && fix
                        .setting_value(setting)
                        .is_some_and(|value| sent.takes_over(setting, &value));
                if retired {
                    retired_keys.push((t.clone(), *setting));
                }
                !retired
            });
            if !retired_keys.is_empty() {
                self.history.retain(|h| {
                    h.fix_key()
                        .is_none_or(|k| !retired_keys.iter().any(|r| *r == k))
                });
            }
            // The policy that was there before the fix: the fix adds to it.
            if sent.sets_setting("Policy") {
                for (_, fix) in self
                    .fixes
                    .iter()
                    .filter(|((t, setting), _)| *t == target && *setting == "Policy")
                {
                    when_ready(&self.built, &self.issued.apply(fix)).await;
                }
            }
        } else if let Some(target) = sent.deleted() {
            self.made.remove(&target);
        }
        if let Some(role) = sent.created_role() {
            for (_, grant) in self.standing.iter().filter(|((r, _), _)| *r == role) {
                let grant = self.issued.apply(grant);
                let _ = send_one(&self.built, &self.rebuild, &grant, appear).await;
            }
            self.roles.insert(role);
        } else if let Some(role) = sent.deleted_role() {
            self.roles.remove(&role);
        } else if let Some(key) = sent.deleted_policy() {
            self.standing.retain(|(k, _)| *k != key);
        }
    }
}

/// Whether an S3 call sets a bucket's configuration that can name a made-up
/// id (`PUT /bucket?encryption` naming a KMS key, `?notification`,
/// `?replication`), never an object or a part of one.
fn bucket_configuration(uri: &http::Uri) -> bool {
    uri.query().is_some_and(|q| {
        q.split('&').any(|p| {
            matches!(
                p.split('=').next(),
                Some("encryption" | "notification" | "replication")
            )
        })
    })
}

/// Make a fix to a resource just created: it can be busy a moment (a table
/// being created, a function pending), so the fix waits for it, a while.
pub async fn when_ready(emulator: &Emulator, fix: &Sent) {
    when_ready_while(emulator, fix, || true).await;
}

/// [`when_ready`], stopping early as soon as `keep_going` returns `false`
/// (your code changed the setting meanwhile, or the account was replaced).
pub async fn when_ready_while(
    emulator: &Emulator,
    fix: &Sent,
    mut keep_going: impl FnMut() -> bool,
) {
    let started = std::time::Instant::now();
    loop {
        if !keep_going() {
            return;
        }
        let response = emulator.handle(fix.request()).await;
        let status = response.status().as_u16();
        if status < 400 || started.elapsed() > READY_WAIT {
            return;
        }
        let headers = lenslet_core::trace::headers(response.headers());
        let text = String::from_utf8_lossy(&response.body()[..response.body().len().min(4096)]);
        let code = lenslet_core::problem::from_response(status, &headers, Some(&text))
            .map(|p| p.code)
            .unwrap_or_default();
        if retry(status, &code) == Retry::Never {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
}

/// Send one call again: its answer when it succeeds. Each call succeeded the
/// first time; sent again sooner than it was, it can find what it acts on
/// not ready yet, and waits for it as the code did.
async fn send_one(
    emulator: &Emulator,
    rebuild: &crate::observe::Rebuild,
    sent: &Sent,
    appear: std::time::Duration,
) -> Option<http::Response<bytes::Bytes>> {
    let started = std::time::Instant::now();
    loop {
        let id = rebuild.call();
        let mut request = sent.request();
        // What the call sets off is told apart by this call's tracing header.
        if let Ok(value) = http::HeaderValue::from_str(&crate::observe::trace_header(id)) {
            request.headers_mut().insert("x-amzn-trace-id", value);
        }
        crate::observe::chain_started(request.headers(), id);
        let (response, ()) = emulator.handle_traced(request, id, || ()).await;
        let status = response.status().as_u16();
        if status < 400 {
            return Some(response);
        }
        let headers = lenslet_core::trace::headers(response.headers());
        let text = String::from_utf8_lossy(&response.body()[..response.body().len().min(4096)]);
        let code = lenslet_core::problem::from_response(status, &headers, Some(&text))
            .map(|p| p.code)
            .unwrap_or_default();
        let waited = started.elapsed();
        // A grant to a role not there yet is sent again with the role.
        let again = sent.grant.is_none()
            && match retry(status, &code) {
                Retry::Busy => waited < READY_WAIT,
                // Something still under way may be making it; else it has a few
                // seconds to appear.
                Retry::Missing => {
                    waited < READY_WAIT
                        && (waited < appear || (appear == APPEAR_WAIT && !rebuild.settled(500)))
                }
                Retry::Never => false,
            };
        if !again {
            return None;
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn issued_as(ids: &[(&str, &str)]) -> Issued {
        let mut issued = Issued::default();
        for (old, new) in ids {
            issued.add(old.to_string(), new.to_string());
        }
        issued
    }

    #[test]
    fn a_rest_apis_ids_are_followed_into_the_calls_that_name_them() {
        let old = issued_ids(
            "CreateRestApi",
            b"{}",
            br#"{"id":"abc123def0","name":"shop","rootResourceId":"r00t01"}"#,
        );
        assert_eq!(old, ["abc123def0", "r00t01"]);
        assert_eq!(
            issued_ids("CreateResource", b"{}", br#"{"id":"res001"}"#),
            ["res001"]
        );
        // v2 as the wire has it, in either case.
        assert_eq!(
            issued_ids("CreateApi", b"{}", br#"{"apiId":"api45678"}"#),
            ["api45678"]
        );
        assert_eq!(
            issued_ids("CreateRoute", b"{}", br#"{"RouteId":"rte4567"}"#),
            ["rte4567"]
        );
        let issued = issued_as(&[
            ("abc123def0", "new456ghi7"),
            ("r00t01", "t00r99"),
            ("res001", "res999"),
        ]);
        let scoped = |service: &str, uri: &str, body: &str| {
            request(
                &[("authorization", &scope(service))],
                uri,
                body.as_bytes().to_vec(),
            )
        };
        let put = scoped(
            "apigateway",
            "/restapis/abc123def0/resources/res001/methods/GET",
            r#"{"parentId":"r00t01"}"#,
        );
        let swapped = issued.apply(&put);
        assert_eq!(
            swapped.uri.path(),
            "/restapis/new456ghi7/resources/res999/methods/GET"
        );
        assert_eq!(&swapped.body[..], br#"{"parentId":"t00r99"}"#);
        // The API's id in a function's permission; a word as short as a
        // resource's id is your data anywhere else, and so is an id that is
        // only part of a longer word.
        let allow = scoped(
            "lambda",
            "/2015-03-31/functions/f/policy",
            r#"{"SourceArn":"arn:aws:execute-api:us-east-1:0:abc123def0/*","Sid":"res001 xabc123def0"}"#,
        );
        assert_eq!(
            std::str::from_utf8(&issued.apply(&allow).body).unwrap(),
            r#"{"SourceArn":"arn:aws:execute-api:us-east-1:0:new456ghi7/*","Sid":"res001 xabc123def0"}"#
        );
    }

    #[test]
    fn a_secrets_arn_is_followed_after_the_ids_older_accounts_kept() {
        let version = "1234abcd-12ab-34cd-56ef-1234567890ab";
        let arn = "arn:aws:secretsmanager:us-east-1:000000000000:secret:db-AbCdEf";
        assert_eq!(
            issued_ids(
                "CreateSecret",
                br#"{"Name":"db"}"#,
                format!(r#"{{"ARN":"{arn}","VersionId":"{version}"}}"#).as_bytes()
            ),
            [version, arn]
        );
    }

    #[test]
    fn many_ids_are_followed_in_one_look_through() {
        // An id another begins with, and one that is new for another's old:
        // each is swapped once, the longest that fits.
        let issued = issued_as(&[
            ("handle-one", "handle-two"),
            ("handle-two", "handle-three"),
            ("handle-one-long", "x"),
        ]);
        assert_eq!(
            issued
                .swap("é handle-one, handle-two; handle-one-long", false)
                .as_deref(),
            Some("é handle-two, handle-three; x")
        );
        assert_eq!(issued.swap("handle-o", false), None);
        // As many as a session can hold, over as many calls.
        let mut issued = Issued::default();
        for i in 0..20_000 {
            issued.add(format!("AQEB{i:0>40}"), format!("AQEN{i:0>40}"));
        }
        let started = std::time::Instant::now();
        for i in 0..20_000 {
            let body = format!(r#"{{"QueueUrl":"q","ReceiptHandle":"AQEB{i:0>40}"}}"#);
            assert!(issued.swap(&body, false).unwrap().contains("AQEN"));
        }
        // Each id tried on each call took minutes.
        assert!(started.elapsed().as_secs() < 20, "{:?}", started.elapsed());
    }

    #[test]
    fn follows_made_up_ids_into_headers_and_bucket_configuration() {
        let issued = issued_as(&[("0f5a3369-old", "9b1c77d2-new")]);
        let mut headers = http::HeaderMap::new();
        headers.insert(
            "x-amz-server-side-encryption-aws-kms-key-id",
            "arn:aws:kms:us-east-1:000000000000:key/0f5a3369-old"
                .parse()
                .unwrap(),
        );
        headers.insert("authorization", "Credential=0f5a3369-old".parse().unwrap());
        let swapped = issued.headers(&headers, false).unwrap();
        assert!(
            swapped["x-amz-server-side-encryption-aws-kms-key-id"]
                .to_str()
                .unwrap()
                .ends_with("key/9b1c77d2-new")
        );
        // The signature's own are not touched.
        assert_eq!(swapped["authorization"], "Credential=0f5a3369-old");
        assert!(bucket_configuration(&"/assets?encryption".parse().unwrap()));
        assert!(!bucket_configuration(
            &"/k?partNumber=1&uploadId=x".parse().unwrap()
        ));
        assert!(!bucket_configuration(&"/assets/a.txt".parse().unwrap()));
    }

    #[test]
    fn waits_only_for_what_can_become_ready() {
        assert!(retry(409, "ResourceConflictException") == Retry::Busy);
        assert!(retry(400, "ResourceInUseException") == Retry::Busy);
        assert!(retry(400, "ResourceNotFoundException") == Retry::Missing);
        assert!(retry(404, "NoSuchBucket") == Retry::Missing);
        // A handle the first account made up never comes.
        assert!(retry(404, "ReceiptHandleIsInvalid") == Retry::Never);
        assert!(retry(404, "NoSuchUpload") == Retry::Never);
        assert!(retry(400, "ValidationException") == Retry::Never);
    }

    #[test]
    fn later_calls_name_the_new_accounts_ids() {
        let sent = |uri: &str, body: &'static str| Sent {
            at_ms: 0,
            method: http::Method::PUT,
            uri: uri.parse().unwrap(),
            headers: http::HeaderMap::new(),
            body: bytes::Bytes::from_static(body.as_bytes()),
            issued: Vec::new(),
            grant: None,
            fix: None,
        };
        assert_eq!(
            issued_ids(
                "CreateMultipartUpload",
                b"",
                b"<InitiateMultipartUploadResult><UploadId>old-upload-1</UploadId></InitiateMultipartUploadResult>"
            ),
            vec!["old-upload-1"]
        );
        assert_eq!(
            issued_ids(
                "ReceiveMessage",
                b"",
                br#"{"Messages":[{"ReceiptHandle":"handle-one-1"},{"ReceiptHandle":"handle-two-2"}]}"#
            ),
            vec!["handle-one-1", "handle-two-2"]
        );
        assert!(issued_ids("ReceiveMessage", b"", b"{}").is_empty());
        // Any UUID the answer made up, not the ones the request named, nor
        // the request's own id in the Query protocol's metadata.
        let key = "1234abcd-12ab-34cd-56ef-1234567890ab";
        let named = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
        let answer = format!(
            r#"<R><SubscriptionArn>arn:aws:sns:us-east-1:0:t:{key}</SubscriptionArn><Of>{named}</Of><ResponseMetadata><RequestId>99999999-8888-7777-6666-555555555555</RequestId></ResponseMetadata></R>"#
        );
        assert_eq!(
            issued_ids(
                "Subscribe",
                format!("Endpoint={named}").as_bytes(),
                answer.as_bytes()
            ),
            vec![key]
        );
        assert!(uuids("x1234abcd-12ab-34cd-56ef-1234567890abz").len() == 1);
        assert!(uuids("01234abcd-12ab-34cd-56ef-1234567890ab").is_empty());
        let issued = issued_as(&[("old-upload-1", "new-upload-9")]);
        let part = sent("/b/k?partNumber=1&uploadId=old-upload-1", "data");
        assert_eq!(
            issued.apply(&part).uri.to_string(),
            "/b/k?partNumber=1&uploadId=new-upload-9"
        );
        let key = sent("/", r#"{"KeyId":"old-upload-1"}"#);
        assert_eq!(&issued.apply(&key).body[..], br#"{"KeyId":"new-upload-9"}"#);
        let other = sent("/b/other", "x");
        assert!(matches!(
            issued.apply(&other),
            std::borrow::Cow::Borrowed(_)
        ));
    }

    /// A message's receipt handle, with the characters encodings change.
    const OLD: &str = "AQEB+old/handle==";
    const NEW: &str = "AQEB+new/handle/9=";

    fn request(headers: &[(&'static str, &str)], uri: &str, body: Vec<u8>) -> Sent {
        let mut map = http::HeaderMap::new();
        for (name, value) in headers {
            map.append(*name, value.parse().unwrap());
        }
        Sent {
            at_ms: 0,
            method: http::Method::POST,
            uri: uri.parse().unwrap(),
            headers: map,
            body: bytes::Bytes::from(body),
            issued: Vec::new(),
            grant: None,
            fix: None,
        }
    }

    fn scope(service: &str) -> String {
        format!(
            "AWS4-HMAC-SHA256 Credential=k/20260101/us-east-1/{service}/aws4_request, SignedHeaders=host, Signature=0"
        )
    }

    #[test]
    fn new_ids_are_written_as_each_encoding_writes_them() {
        let issued = issued_as(&[(OLD, NEW)]);
        let sqs = scope("sqs");

        // Smithy RPCv2 CBOR: valid CBOR, the new handle at its own length.
        let mut cbor = vec![0xa2, 0x68];
        cbor.extend_from_slice(b"QueueUrl");
        cbor.extend_from_slice(&[0x61, b'q', 0x6d]);
        cbor.extend_from_slice(b"ReceiptHandle");
        cbor.push(0x60 | OLD.len() as u8);
        cbor.extend_from_slice(OLD.as_bytes());
        let sent = request(
            &[
                ("authorization", &sqs),
                ("content-type", "application/cbor"),
                ("smithy-protocol", "rpc-v2-cbor"),
            ],
            "/service/AmazonSQS/operation/DeleteMessage",
            cbor,
        );
        let swapped = issued.apply(&sent);
        let value = lenslet_core::cbor::decode_cbor(&swapped.body).expect("valid CBOR");
        assert_eq!(value["ReceiptHandle"], NEW);
        assert_eq!(value["QueueUrl"], "q");

        // A gzip'd Query form, its handle percent-encoded: sent plain.
        let form = format!(
            "Action=DeleteMessage&QueueUrl=q&ReceiptHandle={}",
            encode(OLD)
        );
        assert!(form.contains("%2Bold%2Fhandle%3D%3D"));
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut gz, form.as_bytes()).unwrap();
        let sent = request(
            &[
                ("authorization", &sqs),
                ("content-type", "application/x-www-form-urlencoded"),
                ("content-encoding", "gzip"),
                ("content-length", "999"),
            ],
            "/",
            gz.finish().unwrap(),
        );
        let swapped = issued.apply(&sent);
        let body = std::str::from_utf8(&swapped.body).unwrap();
        assert_eq!(
            lenslet_core::wire::form_field(body, "ReceiptHandle").as_deref(),
            Some(NEW)
        );
        assert!(body.starts_with("Action=DeleteMessage&QueueUrl=q&"));
        assert!(!swapped.headers.contains_key("content-encoding"));
        assert_eq!(swapped.headers["content-length"], body.len().to_string());

        // aws-chunked JSON with a trailing checksum: unframed, its framing
        // and checksum headers gone.
        let json = format!(r#"{{"QueueUrl":"q","ReceiptHandle":"{OLD}"}}"#);
        let framed = format!(
            "{:x}\r\n{json}\r\n0\r\nx-amz-checksum-crc32:AAAAAA==\r\n\r\n",
            json.len()
        );
        let sent = request(
            &[
                ("authorization", &sqs),
                ("content-type", "application/x-amz-json-1.0"),
                ("content-encoding", "aws-chunked"),
                ("x-amz-content-sha256", "STREAMING-UNSIGNED-PAYLOAD-TRAILER"),
                ("x-amz-decoded-content-length", &json.len().to_string()),
                ("x-amz-trailer", "x-amz-checksum-crc32"),
            ],
            "/",
            framed.into_bytes(),
        );
        let swapped = issued.apply(&sent);
        assert_eq!(&swapped.body[..], json.replace(OLD, NEW).as_bytes());
        for gone in [
            "content-encoding",
            "x-amz-decoded-content-length",
            "x-amz-trailer",
        ] {
            assert!(!swapped.headers.contains_key(gone), "{gone}");
        }
        assert_eq!(swapped.headers["x-amz-content-sha256"], "UNSIGNED-PAYLOAD");

        // In the address, percent-encoded; an object's data is never changed.
        let sent = request(
            &[("authorization", &scope("s3"))],
            &format!("/b/k?partNumber=1&uploadId={}", encode(OLD)),
            format!("part data naming {OLD}").into_bytes(),
        );
        let swapped = issued.apply(&sent);
        assert_eq!(
            lenslet_core::wire::query_param(&swapped.uri.to_string(), "uploadId").as_deref(),
            Some(NEW)
        );
        assert_eq!(swapped.body, sent.body);
    }

    #[test]
    fn rewrites_made_up_ids_inside_standing_grants() {
        let issued = issued_as(&[("us-east-1_oldPool", "us-east-1_newPool")]);
        let doc = encode(
            r#"{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":"cognito-idp:AdminGetUser","Resource":"arn:aws:cognito-idp:us-east-1:000000000000:userpool/us-east-1_oldPool"}]}"#,
        );
        let mut sent = request(
            &[
                ("authorization", &scope("iam")),
                ("content-type", "application/x-www-form-urlencoded"),
            ],
            "/",
            format!(
                "Action=PutRolePolicy&Version=2010-05-08&RoleName=worker&PolicyName=lenslet-grant&PolicyDocument={doc}"
            )
            .into_bytes(),
        );
        sent.grant = Some("worker".into());
        let swapped = issued.apply(&sent);
        let body = std::str::from_utf8(&swapped.body).unwrap();
        let rewritten_doc = lenslet_core::wire::form_field(body, "PolicyDocument").unwrap();
        assert!(
            rewritten_doc.contains("us-east-1_newPool"),
            "{rewritten_doc}"
        );
        assert!(
            !rewritten_doc.contains("us-east-1_oldPool"),
            "{rewritten_doc}"
        );
    }
}
