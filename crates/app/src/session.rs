//! What the window shows: the calls, the resources that exist, and the IAM
//! permissions the session used, each with the calls that needed it. The
//! engine's threads write it; the window takes a snapshot when the version
//! changed, and calls are shared (`Arc`), so a snapshot copies pointers, not
//! bodies.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

use lenslet_core::access::Access;

use crate::rounds::{Rounds, Turn};

pub use crate::resource_id::ResourceId;

/// One AWS call, as the window shows it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Call {
    pub seq: usize,
    /// The call's id while it runs: the calls it causes name it as `parent`.
    pub id: u64,
    /// The call this one happened inside: the S3 put whose notification
    /// invoked a function, the function whose code made this call.
    pub parent: Option<u64>,
    /// AWS made it, not your code: a delivery, a trigger, a function's own call.
    pub internal: bool,
    /// The terminal command it belongs to.
    pub run: Option<u64>,
    /// Which fresh start it belongs to (0 is the first).
    pub generation: u64,
    /// Milliseconds since the Unix epoch, when the request arrived.
    pub at_ms: u64,
    pub service: String,
    pub operation: String,
    pub method: String,
    pub path: String,
    pub status: u16,
    pub ms: u64,
    pub region: Option<String>,
    /// `table/orders · id="1"`, `s3://bucket/key`, ...
    pub target: Option<String>,
    pub failure: Option<Failure>,
    /// The emulator does not serve this service or operation.
    pub unsupported: bool,
    /// The IAM permissions it needs (own, then implied).
    pub access: Vec<Access>,
    /// The same with the exact resources it named (`…:::shop/in/a.txt`, not
    /// `…:::shop/*`): what a policy is compared with.
    pub exact: Vec<Access>,
    /// What sent it: `boto3 1.35.0`, `AWS CLI 2.17.0`, ...
    pub client: Option<String>,
    /// The SDK's attempt number (1 for the first try) and its maximum.
    pub attempt: Option<u32>,
    pub max_attempts: Option<u32>,
    /// The SDK's id of the invocation, the same on every retry of it.
    pub invocation: Option<String>,
    /// The access key it was signed with, if any.
    pub key: Option<String>,
    /// The id the service gave the request.
    pub request_id: Option<String>,
    pub request: Exchange,
    pub response: Exchange,
    /// What the function it invoked spent, from its run's `REPORT`.
    pub function: Option<crate::functions::Report>,
    /// Not a call: what would have been one, that AWS did not make, and why.
    pub undelivered: Option<crate::delivery::Undelivered>,
    /// How much its command had printed when it arrived.
    pub after: u64,
    /// The answer is one page, and there is more to read.
    pub more: bool,
}

impl Call {
    /// It failed: an error answer, or a function whose own code failed
    /// (Lambda answers that 200, and says so).
    pub fn failed(&self) -> bool {
        self.status >= 400 || self.failure.is_some()
    }

    /// An answer that said the caller was going too fast.
    pub fn throttled(&self) -> bool {
        self.status == 429
            || self.failure.as_ref().is_some_and(|f| {
                matches!(
                    f.code.as_str(),
                    "Throttling"
                        | "ThrottlingException"
                        | "ThrottledException"
                        | "TooManyRequestsException"
                        | "ProvisionedThroughputExceededException"
                        | "RequestLimitExceeded"
                        | "RequestThrottled"
                        | "RequestThrottledException"
                        | "SlowDown"
                        | "LimitExceededException"
                )
            })
    }

    /// About how much memory it takes: its bodies and headers.
    fn size(&self) -> usize {
        let of = |e: &Exchange| {
            e.body.len()
                + e.raw.as_ref().map_or(0, |r| r.len())
                + e.headers
                    .iter()
                    .map(|(n, v)| n.len() + v.len() + 48)
                    .sum::<usize>()
        };
        std::mem::size_of::<Call>()
            + self.path.len()
            + of(&self.request)
            + of(&self.response)
            + self
                .failure
                .as_ref()
                .and_then(|f| f.message.as_ref())
                .map_or(0, String::len)
    }

    /// A retry of an earlier attempt of the same SDK call.
    pub fn is_retry(&self) -> bool {
        self.attempt.is_some_and(|a| a > 1)
    }

    /// Whether the call touched the resource `id`. A call signed for another
    /// Region touched another resource, whatever its name.
    pub fn touches(&self, id: &ResourceId) -> bool {
        let service = id.service.as_str();
        let service_matches = service.eq_ignore_ascii_case(&self.service)
            || (service.eq_ignore_ascii_case("apigateway")
                && (self.service.eq_ignore_ascii_case("execute-api")
                    || self.service.eq_ignore_ascii_case("apigatewayv2")));
        if !service_matches || id.name.is_empty() {
            return false;
        }
        // A call that says no Region (an unsigned one) can be any's.
        if let (Some(at), Some(signed)) = (&id.region, &self.region)
            && !at.eq_ignore_ascii_case(signed)
        {
            return false;
        }
        // A parameter's path (`/shop/db/url`) is named without its first `/`
        // in targets and ARNs; API Gateway resources may carry `v1:`/`v2:`.
        let name = match service {
            "ssm" => id.name.trim_start_matches('/'),
            "apigateway" | "apigatewayv2" | "execute-api" => id
                .name
                .strip_prefix("v1:")
                .or_else(|| id.name.strip_prefix("v2:"))
                .unwrap_or(id.name.as_str()),
            _ => id.name.as_str(),
        };
        let s3 = self.service.eq_ignore_ascii_case("s3");
        // A CloudWatch metric with dimensions is named `Namespace/Metric · K=V`;
        // calls name its `Namespace/Metric` (or `Namespace`).
        let name = if self.service.eq_ignore_ascii_case("monitoring") {
            name.split(" · ").next().unwrap_or(name)
        } else {
            name
        };
        let named = |s: &str| {
            if s3 {
                // A bucket: the first part of its ARN or URL, never a key.
                let rest = s
                    .strip_prefix("arn:aws:s3:::")
                    .or_else(|| s.strip_prefix("s3://"))
                    .unwrap_or(s);
                return rest.split('/').next() == Some(name);
            }
            if s == name {
                return true;
            }
            // Match `name` bounded by `/`, `:`, `//` on the left and end, `/`,
            // `:`, or ` ` on the right (covers ARNs, URLs, targets, and
            // qualified Lambda names like `fn/resize:prod`), or in a list
            // (`tables: carts, orders`).
            let bytes = s.as_bytes();
            let mut at = 0;
            while let Some(pos) = s[at..].find(name) {
                let start = at + pos;
                let end = start + name.len();
                let left_ok = start == 0
                    || matches!(bytes[start - 1], b'/' | b':')
                    || s[..start].ends_with(": ")
                    || s[..start].ends_with(", ");
                let right_ok =
                    end == bytes.len() || matches!(bytes[end], b'/' | b':' | b' ' | b',');
                if left_ok && right_ok {
                    return true;
                }
                at = start + 1;
                while !s.is_char_boundary(at) {
                    at += 1;
                }
            }
            false
        };
        self.target
            .as_deref()
            .is_some_and(|t| t.split(" · ").any(named))
            || self.access.iter().any(|a| named(&a.resource))
            || (self.service.eq_ignore_ascii_case("execute-api") && named(&self.path))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    pub code: String,
    pub message: Option<String>,
    pub hint: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Exchange {
    pub headers: Vec<(String, String)>,
    pub content_type: Option<String>,
    /// What the window shows: the body's text (decoded from CBOR, unframed,
    /// inflated), or a note for data.
    pub body: String,
    pub bytes: usize,
    /// `body` is all of what the body says, decoded (unframed, inflated,
    /// CBOR as JSON): the input to copy as a CLI command or boto3.
    pub complete: bool,
    /// `body` is exactly the bytes sent: what curl sends as it is.
    pub verbatim: bool,
    /// The bytes sent, when `body` is not them and they are small.
    pub raw: Option<bytes::Bytes>,
}

/// One resource the local AWS holds.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Resource {
    /// A bucket's, table's or queue's name, without its Region: show
    /// [`Resource::label`], and tell it from others by [`Resource::key`].
    pub name: String,
    /// How the service addresses it, when that is not the name (a queue's
    /// URL, a topic's or state machine's ARN).
    pub id: String,
    /// The region the resource lives in when not the default (`us-east-1`).
    pub region: Option<String>,
    /// A count: objects, items, messages.
    pub count: Option<u64>,
    /// A queue that is another queue's dead-letter queue.
    pub dead_letter: bool,
    /// The queue a queue's failed messages go to.
    pub redrive: Option<String>,
    /// The functions that take a queue's messages (its event source
    /// mappings).
    pub consumers: Vec<String>,
    /// A topic nothing is subscribed to.
    pub unheard: bool,
}

impl Resource {
    /// Which resource of `service` it is.
    pub fn key(&self, service: &str) -> ResourceId {
        ResourceId::new(service, self.region.as_deref(), self.name.clone())
    }

    /// What to show: its name, and its Region when that is not the default.
    pub fn label(&self) -> String {
        match &self.region {
            Some(region) => format!("{} ({region})", self.name),
            None => self.name.clone(),
        }
    }
}

/// The resources one service holds.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Group {
    /// The signing name (`s3`, `dynamodb`).
    pub service: &'static str,
    pub items: Vec<Resource>,
}

/// A permission and the calls that needed it.
#[derive(Clone, Debug, PartialEq)]
pub struct Permission {
    pub access: Access,
    pub calls: Vec<usize>,
}

/// One command run in the terminal, and the calls it made.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Run {
    pub id: u64,
    pub command: String,
    /// The folder it ran in, where the shell said.
    pub dir: Option<std::path::PathBuf>,
    pub started_ms: u64,
    /// When it ended, and with what status; `None` while it runs.
    pub ended_ms: Option<u64>,
    pub exit: Option<i32>,
    /// One round of a command that stays and runs its tests again
    /// ([`crate::rounds`]): the status is the round's.
    pub round: bool,
    /// It is over, and its command waits to run the next.
    pub waits: bool,
    /// Which fresh start it ran in.
    pub generation: u64,
    /// What it did is no longer in the account (a rewind or a new account
    /// undid it): it cannot be rewound to.
    pub undone: bool,
    /// Some of its calls are no longer kept (the list keeps the latest
    /// 20,000, and so many bytes of them): what is said of it is of the
    /// calls that are.
    pub cut: bool,
    /// The dead-letter queues and the messages each held as it started.
    pub dead_letters: Vec<(ResourceId, u64)>,
    /// The access keys that signed calls while it ran and were in use outside
    /// it as well, and how many calls each did: whose they are cannot be
    /// told, so they are not counted as its.
    pub own_keys: Vec<(String, usize)>,
    /// The end of what it printed, as plain text: the errors its code did
    /// not handle are there, by name. Kept in memory only.
    pub printed: Arc<str>,
    /// The tests it ran, where its output tells them apart.
    pub tests: Arc<Vec<crate::suite::Test>>,
}

impl Run {
    /// How many calls came in while it ran that may be another program's.
    pub fn own_key_calls(&self) -> usize {
        self.own_keys.iter().map(|(_, n)| n).sum()
    }

    /// Whether a call of its went to AWS itself, which knows no key of the
    /// terminal's: something in it says its own endpoint.
    pub fn reached_aws(&self) -> bool {
        [
            "InvalidClientTokenId",
            "UnrecognizedClientException",
            "InvalidAccessKeyId",
        ]
        .iter()
        .any(|code| self.printed.contains(code))
    }
}

/// A call from outside that changed the account, kept as it was sent, so
/// the account can be rebuilt by sending it again.
#[derive(Clone, Debug)]
pub struct Sent {
    pub at_ms: u64,
    pub method: http::Method,
    pub uri: http::Uri,
    pub headers: http::HeaderMap,
    pub body: bytes::Bytes,
    /// The ids the emulator made up in its answer (an S3 multipart upload's,
    /// the receipt handles of the messages a receive took): sent again, the
    /// call gets new ones, and the later calls that name these are sent with
    /// the new ones.
    pub issued: Vec<String>,
    /// Lenslet allowed this role what a denied call needed: the change stands
    /// through rewinds, and comes back when the role is created again.
    pub grant: Option<String>,
    /// A fix Lenslet made to a resource (a function's timeout, a table's
    /// billing, a queue's visibility timeout): like a grant, it stands through rewinds and comes back when the resource is
    /// created again; what your code changes after that wins.
    pub fix: Option<ResourceId>,
}

impl Sent {
    /// `request`, as it arrived at `at_ms`.
    pub fn of(request: &http::Request<bytes::Bytes>, at_ms: u64) -> Sent {
        Sent {
            at_ms,
            method: request.method().clone(),
            uri: request.uri().clone(),
            headers: request.headers().clone(),
            body: request.body().clone(),
            issued: Vec::new(),
            grant: None,
            fix: None,
        }
    }

    /// The resource this call created: a function, a table, a queue (what a
    /// fix can be made to).
    pub fn created(&self) -> Option<ResourceId> {
        self.resource_of(&[
            ("lambda", "CreateFunction", "FunctionName"),
            ("dynamodb", "CreateTable", "TableName"),
            ("sqs", "CreateQueue", "QueueName"),
        ])
    }

    /// The resource whose configuration this call changed: what a standing
    /// fix to it stands back from.
    pub fn changed(&self) -> Option<ResourceId> {
        self.resource_of(&[
            ("lambda", "UpdateFunctionConfiguration", ""),
            ("lambda", "AddPermission", ""),
            ("dynamodb", "UpdateTable", "TableName"),
            ("sqs", "SetQueueAttributes", "QueueUrl"),
        ])
    }

    /// The resource this call deleted.
    pub fn deleted(&self) -> Option<ResourceId> {
        self.resource_of(&[
            ("lambda", "DeleteFunction", ""),
            ("dynamodb", "DeleteTable", "TableName"),
            ("sqs", "DeleteQueue", "QueueUrl"),
        ])
    }

    /// The field of this call's body that names its resource, when it is
    /// one of `operations` (service, operation, field), in whichever wire
    /// its SDK wrote: JSON, a Query form or Smithy RPCv2 CBOR. A function
    /// is named in the address; a queue by its URL, whose last part names it.
    fn resource_of(&self, operations: &[(&str, &str, &str)]) -> Option<ResourceId> {
        let (service, operation) =
            crate::server::operation(&self.method, &self.uri, &self.headers, &self.body);
        let &(_, _, field) = operations
            .iter()
            .find(|(s, o, _)| *s == service && *o == operation)?;
        let name = if field.is_empty() {
            // `/2015-03-31/functions/{name}`
            let path = self.uri.path();
            let after = path.split("/functions/").nth(1)?;
            lenslet_core::wire::percent_decode_path(after.split('/').next()?)
        } else {
            let body = lenslet_core::body::decode(&self.headers, &self.body).bytes;
            let json = serde_json::from_slice::<serde_json::Value>(&body)
                .ok()
                .or_else(|| {
                    serde_json::from_str(&lenslet_core::cbor::decode_cbor_json(&body)?).ok()
                });
            json.and_then(|v| v[field].as_str().map(str::to_string))
                .or_else(|| {
                    lenslet_core::wire::form_field(std::str::from_utf8(&body).ok()?, field)
                })?
        };
        // A function named by its ARN (possibly qualified `...:function:name:alias`),
        // a queue by its URL: the resource's own name.
        let name = name.trim_end_matches('/');
        let name = if service == "lambda" {
            let bare = name.split(":function:").nth(1).unwrap_or(name);
            bare.split(':').next().unwrap_or(bare).to_string()
        } else {
            name.rsplit([':', '/']).next().unwrap_or(name).to_string()
        };
        (!name.is_empty()).then(|| ResourceId::of_sent(self, &service, &name))
    }

    /// The value this call's decoded body explicitly sets for `setting`
    /// (`Timeout`, `BillingMode`, `VisibilityTimeout`), in JSON, CBOR or a
    /// Query form: never a match inside an unrelated value like `Description`.
    pub(crate) fn setting_value(&self, setting: &str) -> Option<String> {
        let body = lenslet_core::body::decode(&self.headers, &self.body).bytes;
        let json = serde_json::from_slice::<serde_json::Value>(&body)
            .ok()
            .or_else(|| serde_json::from_str(&lenslet_core::cbor::decode_cbor_json(&body)?).ok());
        if let Some(v) = json {
            // The service a function's policy lets in is a setting of its own.
            if setting.ends_with(".amazonaws.com") {
                return (v["Principal"] == setting)
                    .then(|| v["Action"].as_str().unwrap_or_default().to_string());
            }
            let val = match setting {
                "VisibilityTimeout" | "Policy" => v.get("Attributes").and_then(|a| a.get(setting)),
                _ => v.get(setting),
            }?;
            return match val {
                serde_json::Value::Null => None,
                serde_json::Value::String(s) => Some(s.clone()),
                other => Some(other.to_string()),
            };
        }
        let form = std::str::from_utf8(&body).ok()?;
        if matches!(setting, "VisibilityTimeout" | "Policy") {
            for i in 1..=32 {
                for prefix in ["Attribute", "Attributes.entry"] {
                    if lenslet_core::wire::form_field(form, &format!("{prefix}.{i}.Name"))
                        .as_deref()
                        == Some(setting)
                    {
                        return lenslet_core::wire::form_field(
                            form,
                            &format!("{prefix}.{i}.Value"),
                        );
                    }
                }
            }
            return None;
        }
        lenslet_core::wire::form_field(form, setting)
    }

    /// Whether a `Create*` call's explicit `setting` value already satisfies
    /// Lenslet's fix (`value`), so the fix retires instead of clobbering it
    /// (while re-running an unfixed `CreateFunction(Timeout=1)` still keeps
    /// Lenslet's `Timeout=3` fix through Rewind and Run Again).
    pub(crate) fn created_satisfies(&self, setting: &str, fix_value: &str) -> bool {
        let Some(actual) = self.setting_value(setting) else {
            return false;
        };
        match setting {
            "Timeout" | "MemorySize" | "VisibilityTimeout" => actual
                .parse::<u64>()
                .ok()
                .zip(fix_value.parse::<u64>().ok())
                .is_some_and(|(a, f)| a >= f),
            // The policy the fix added to, as it was: the fix still adds to it;
            // once the code adds the fix's own statement (or writes a different
            // policy), the fix retires.
            "Policy" => policy_takes_over(&actual, fix_value),
            _ => actual == fix_value,
        }
    }

    /// Whether this call's decoded body explicitly sets `setting`.
    pub(crate) fn sets_setting(&self, setting: &str) -> bool {
        self.setting_value(setting).is_some()
    }

    /// Whether this change to a resource takes over Lenslet's fix `setting` =
    /// `value` to it: your code's own value wins, but for a policy without
    /// what the fix added, which is the one it was added to.
    pub(crate) fn takes_over(&self, setting: &str, value: &str) -> bool {
        match setting {
            "Policy" => self
                .setting_value(setting)
                .is_some_and(|theirs| policy_takes_over(&theirs, value)),
            _ => self.sets_setting(setting),
        }
    }

    /// The SigV4 signing region of this call, if signed.
    pub(crate) fn region(&self) -> Option<String> {
        let path = self.uri.path_and_query().map_or("/", |p| p.as_str());
        lenslet_core::wire::wire_info(&self.headers, path).region
    }

    /// Which setting this fix call changes (`Timeout`, `MemorySize`,
    /// `BillingMode`, `VisibilityTimeout`).
    pub(crate) fn fix_setting(&self) -> Option<&'static str> {
        let (_, operation) =
            crate::server::operation(&self.method, &self.uri, &self.headers, &self.body);
        match operation.as_str() {
            "UpdateFunctionConfiguration" => {
                if self.sets_setting("MemorySize") {
                    Some("MemorySize")
                } else {
                    Some("Timeout")
                }
            }
            "UpdateTable" => Some("BillingMode"),
            "SetQueueAttributes" if self.sets_setting("Policy") => Some("Policy"),
            "SetQueueAttributes" => Some("VisibilityTimeout"),
            "AddPermission" => [
                "s3.amazonaws.com",
                "sns.amazonaws.com",
                "events.amazonaws.com",
                "apigateway.amazonaws.com",
            ]
            .into_iter()
            .find(|p| self.sets_setting(p)),
            _ => None,
        }
    }

    /// Whether this fix is to a resource's own policy: who it lets in.
    pub(crate) fn lets_in(&self) -> bool {
        self.fix_setting()
            .is_some_and(|s| s == "Policy" || s.ends_with(".amazonaws.com"))
    }

    /// What a fix sets: its resource and the setting it changes (a later fix
    /// of the same setting to the same resource replaces it, while Timeout and
    /// MemorySize on the same function stand independently).
    pub(crate) fn fix_key(&self) -> Option<(ResourceId, &'static str)> {
        Some((self.fix.clone()?, self.fix_setting()?))
    }

    /// The request, to send again.
    pub fn request(&self) -> http::Request<bytes::Bytes> {
        let mut request = http::Request::new(self.body.clone());
        *request.method_mut() = self.method.clone();
        *request.uri_mut() = self.uri.clone();
        *request.headers_mut() = self.headers.clone();
        request
    }

    /// The role this call created, if it is IAM's `CreateRole`.
    pub fn created_role(&self) -> Option<String> {
        self.iam("CreateRole").map(|(role, _)| role)
    }

    /// The role this call deleted, if it is IAM's `DeleteRole`.
    pub fn deleted_role(&self) -> Option<String> {
        self.iam("DeleteRole").map(|(role, _)| role)
    }

    /// The role and inline policy Lenslet allowed with this call.
    pub fn granted(&self) -> Option<(String, String)> {
        self.grant.as_ref()?;
        self.iam("PutRolePolicy")
    }

    /// The role and inline policy this call deleted, if it is IAM's
    /// `DeleteRolePolicy`.
    pub fn deleted_policy(&self) -> Option<(String, String)> {
        self.iam("DeleteRolePolicy")
    }

    /// The role (and policy) an IAM Query call with `action` names, read
    /// under its wire encodings. Only IAM `POST /` Query calls are decoded so
    /// S3 objects and other services' bodies are never unpacked or misread.
    fn iam(&self, action: &str) -> Option<(String, String)> {
        if self.method != http::Method::POST
            || self.uri.path() != "/"
            || self.headers.contains_key("x-amz-target")
        {
            return None;
        }
        if self.grant.is_none() {
            let path = self.uri.path_and_query().map_or("/", |p| p.as_str());
            let service = lenslet_core::wire::wire_info(&self.headers, path).service;
            if service != "iam" && service != "aws" {
                return None;
            }
        }
        let form = lenslet_core::body::decode(&self.headers, &self.body).bytes;
        if lenslet_core::wire::form_action(&form).as_deref() != Some(action) {
            return None;
        }
        let form = std::str::from_utf8(&form).ok()?;
        let field = |name| lenslet_core::wire::form_field(form, name).unwrap_or_default();
        let role = field("RoleName");
        (!role.is_empty()).then(|| (role, field("PolicyName")))
    }

    /// About how much memory it takes: its body and headers.
    fn size(&self) -> usize {
        self.body.len()
            + self.uri.to_string().len()
            + self
                .headers
                .iter()
                .map(|(n, v)| n.as_str().len() + v.len() + 8)
                .sum::<usize>()
    }
}

/// A change Lenslet made to the account that stands until your code makes
/// it its own: what it is, and the code that would.
#[derive(Clone, Debug, PartialEq)]
pub struct Override {
    /// Which one, to take it back.
    pub key: String,
    pub what: OverrideKind,
    pub at_ms: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum OverrideKind {
    /// The role allowed these actions, each `action resource`.
    Grant { role: String, allowed: Vec<Access> },
    /// A setting of a resource set to a value.
    Fix {
        target: ResourceId,
        setting: &'static str,
        value: String,
    },
}

impl Override {
    /// What it lets in, when it is a fix to a resource's own policy.
    pub fn lets_in(&self) -> Option<String> {
        let OverrideKind::Fix { setting, value, .. } = &self.what else {
            return None;
        };
        if setting.ends_with(".amazonaws.com") {
            return Some(setting.to_string());
        }
        let policy: serde_json::Value = serde_json::from_str(value).ok()?;
        // The fix's own statement is the last.
        let last = policy["Statement"].as_array()?.last()?;
        last["Principal"]["Service"].as_str().map(str::to_string)
    }

    /// The code that makes it your own: the policy to give the role, or the
    /// call (boto3's) that sets the setting.
    pub fn snippet(&self) -> String {
        match &self.what {
            OverrideKind::Grant { allowed, .. } => lenslet_core::policy::compile(allowed),
            OverrideKind::Fix {
                target,
                setting,
                value,
            } => {
                let name = &target.name;
                let client =
                    crate::copy_as::boto3_client(&target.service, target.region.as_deref());
                match *setting {
                    "Timeout" | "MemorySize" => format!(
                        "{client}.update_function_configuration(FunctionName=\"{name}\", {setting}={value})"
                    ),
                    "Policy" => value.clone(),
                    principal if principal.ends_with(".amazonaws.com") => format!(
                        "{client}.add_permission(FunctionName=\"{name}\", StatementId=\"{}\", Action=\"{value}\", Principal=\"{principal}\", SourceArn=source_arn)",
                        principal.split('.').next().unwrap_or_default()
                    ),
                    "BillingMode" => format!(
                        "{client}.update_table(TableName=\"{name}\", BillingMode=\"{value}\")"
                    ),
                    _ => format!(
                        "{client}.set_queue_attributes(QueueUrl=queue_url, Attributes={{\"{setting}\": \"{value}\"}})  # {name}"
                    ),
                }
            }
        }
    }
}

/// Whether every statement of the policy `a` is one of `b`'s.
fn policy_statements(p: &str) -> Option<Vec<serde_json::Value>> {
    let mut p: serde_json::Value = serde_json::from_str(p).ok()?;
    Some(match p["Statement"].take() {
        serde_json::Value::Array(all) => all,
        serde_json::Value::Null => Vec::new(),
        one => vec![one],
    })
}

/// Whether user policy `theirs` replaces Lenslet's fixed policy `fix_value`:
/// false only while `theirs` is a strict subset of `fix_value` (i.e. still the
/// pre-fix policy without the statement Lenslet added).
fn policy_takes_over(theirs: &str, fix_value: &str) -> bool {
    match (policy_statements(theirs), policy_statements(fix_value)) {
        (Some(theirs), Some(fix)) => {
            if !theirs.iter().all(|s| fix.contains(s)) {
                return true;
            }
            !fix.is_empty() && fix.iter().all(|s| theirs.contains(s))
        }
        _ => !theirs.is_empty(),
    }
}

/// The key of the fix of `setting` to `target`, to take it back.
fn fix_override(target: &ResourceId, setting: &str) -> String {
    let ResourceId { service, name, .. } = target;
    format!("fix:{service}:{}:{name}:{setting}", target.region())
}

/// What stands of Lenslet's own changes at the end of `log`.
pub fn overrides(log: &[Sent]) -> Vec<Override> {
    let mut out: Vec<Override> = Vec::new();
    for sent in standing_grants(log) {
        let Some((role, policy)) = sent.granted() else {
            continue;
        };
        let form = lenslet_core::body::decode(&sent.headers, &sent.body).bytes;
        let document = std::str::from_utf8(&form)
            .ok()
            .and_then(|f| lenslet_core::wire::form_field(f, "PolicyDocument"))
            .unwrap_or_default();
        out.push(Override {
            key: format!("grant:{role}:{policy}"),
            what: OverrideKind::Grant {
                role,
                allowed: lenslet_core::policy::allowed(&document),
            },
            at_ms: sent.at_ms,
        });
    }
    for sent in standing_fixes(log) {
        let Some((target, setting)) = sent.fix_key() else {
            continue;
        };
        let body: serde_json::Value = serde_json::from_slice(&sent.body).unwrap_or_default();
        let value = match setting {
            "VisibilityTimeout" | "Policy" => &body["Attributes"][setting],
            s if s.ends_with(".amazonaws.com") => &body["Action"],
            _ => &body[setting],
        };
        let value = value
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| value.to_string());
        out.push(Override {
            key: fix_override(&target, setting),
            what: OverrideKind::Fix {
                target,
                setting,
                value,
            },
            at_ms: sent.at_ms,
        });
    }
    out.sort_by_key(|o| o.at_ms);
    out
}

/// The most calls the account's history keeps, whatever their size.
const MAX_LOG_CALLS: usize = 200_000;

/// The access key the built-in terminal's programs sign with: their calls,
/// and only theirs, make up a run.
pub const TERMINAL_KEY: &str = "lenslet-terminal";
/// Default external `env_vars()` access key: never hijacked into a built-in terminal run.
pub const EXTERNAL_KEY: &str = "lenslet";

/// The fixes that stand at the end of `log`, in order: the latest of each
/// kind for each resource.
pub fn standing_fixes(log: &[Sent]) -> Vec<&Sent> {
    let mut standing: Vec<((ResourceId, &str), &Sent)> = Vec::new();
    for sent in log {
        if let Some(key) = sent.fix_key() {
            standing.retain(|(k, _)| *k != key);
            standing.push((key, sent));
        }
    }
    standing.into_iter().map(|(_, sent)| sent).collect()
}

/// The grants that stand at the end of `log`, in order: the latest for each
/// role's policy, unless the policy was deleted after it.
pub fn standing_grants(log: &[Sent]) -> Vec<&Sent> {
    let mut standing: Vec<((String, String), &Sent)> = Vec::new();
    for sent in log {
        if let Some(key) = sent.granted() {
            standing.retain(|(k, _)| *k != key);
            standing.push((key, sent));
        } else if let Some(key) = sent.deleted_policy() {
            standing.retain(|(k, _)| *k != key);
        }
    }
    standing.into_iter().map(|(_, sent)| sent).collect()
}

/// Whether an object in `value` has all of `keys`.
fn has(value: &serde_json::Value, keys: &serde_json::Value, depth: usize) -> bool {
    use serde_json::Value;
    let holds = |o: &serde_json::Map<String, Value>| {
        keys.as_object()
            .is_some_and(|k| !k.is_empty() && k.iter().all(|(name, v)| o.get(name) == Some(v)))
    };
    match value {
        _ if depth > 16 => false,
        Value::Object(o) => holds(o) || o.values().any(|v| has(v, keys, depth + 1)),
        Value::Array(all) => all.iter().any(|v| has(v, keys, depth + 1)),
        _ => false,
    }
}

/// What a terminal shows of `bytes`: without the escape sequences that color
/// it, each run of blanks one space.
pub(crate) fn plain(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\x1b' => match chars.next() {
                // `ESC [ … letter`
                Some('[') => while chars.next().is_some_and(|c| !('@'..='~').contains(&c)) {},
                // `ESC ] … BEL`, or `ESC \`.
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == '\x07' || (c == '\x1b' && chars.next_if_eq(&'\\').is_some()) {
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\r' => {}
            ' ' | '\t' => {
                if !out.ends_with([' ', '\n']) {
                    out.push(' ');
                }
            }
            c if c == '\n' || !c.is_control() => out.push(c),
            _ => {}
        }
    }
    out
}

/// Whether a call's answer hands out credentials: STS's (`AssumeRole`,
/// `GetSessionToken`, …) and a new IAM user's access key. Only these name
/// keys the terminal's programs then sign with; an `AccessKeyId` anywhere
/// else (an object, an item, a function's answer) is data.
fn vends_keys(call: &Call) -> bool {
    match call.service.as_str() {
        "sts" => matches!(
            call.operation.as_str(),
            "AssumeRole"
                | "AssumeRoleWithWebIdentity"
                | "AssumeRoleWithSAML"
                | "AssumeRoot"
                | "GetSessionToken"
                | "GetFederationToken"
        ),
        "iam" => call.operation == "CreateAccessKey",
        _ => false,
    }
}

/// The access key ids in a response (STS's AssumeRole and the like, in XML
/// or JSON).
fn vended_keys(body: &str) -> Vec<String> {
    let mut keys = Vec::new();
    for (open, close) in [
        ("<AccessKeyId>", "</AccessKeyId>"),
        ("\"AccessKeyId\":\"", "\""),
        ("\"AccessKeyId\": \"", "\""),
    ] {
        let mut rest = body;
        while let Some(at) = rest.find(open) {
            rest = &rest[at + open.len()..];
            let Some(end) = rest.find(close) else { break };
            let key = rest[..end].trim();
            if !key.is_empty() && key.len() <= 128 {
                keys.push(key.to_string());
            }
            rest = &rest[end..];
        }
    }
    keys
}

/// The most calls the list keeps; older ones go first.
const MAX_CALLS: usize = 20_000;
/// The most memory the calls it keeps may take: their bodies and headers. A
/// session of large bodies keeps fewer calls.
const MAX_CALL_BYTES: usize = 256 * 1024 * 1024;
/// The most request bytes kept to rebuild the account; past it, rewinding is
/// off until the next new account.
const MAX_LOG_BYTES: usize = 512 * 1024 * 1024;

impl Inner {
    /// Take the override `key` out of the history: the grant's policy, or
    /// every fix of that kind to that resource.
    fn drop_override(&mut self, key: &str) {
        self.log.retain(|s| {
            if let Some((role, policy)) = s.granted()
                && format!("grant:{role}:{policy}") == key
            {
                return false;
            }
            if let Some((target, setting)) = s.fix_key()
                && fix_override(&target, setting) == key
            {
                return false;
            }
            true
        });
        self.log_bytes = self.log.iter().map(Sent::size).sum();
        self.refresh_overrides();
    }

    fn refresh_overrides(&mut self) {
        self.overrides = Arc::new(overrides(&self.log));
    }

    fn push_retired(&mut self, item: Override) {
        self.retired.retain(|r| r.key != item.key);
        self.retired.push(item);
        if self.retired.len() > 100 {
            let excess = self.retired.len() - 100;
            self.retired.drain(..excess);
        }
    }
}

#[derive(Default)]
struct Inner {
    /// What changed the account, in order, since it was last empty.
    log: Vec<Sent>,
    log_bytes: usize,
    /// The log no longer holds everything (it grew past its limit).
    log_broken: bool,
    /// How many times the log changed: whether the account kept on disk
    /// is behind.
    log_changes: u64,
    /// What changed the account since it began to be built again: the new
    /// one must have it too. `None` while none is being built.
    meanwhile: Option<Meanwhile>,
    /// The account in use took over from one built again (not an empty one):
    /// what your code sent to the one before is meant for it as well.
    carried_on: bool,
    /// Calls found failed after their run ended (a function a notification
    /// invoked, an execution), not yet told.
    late: Vec<usize>,
    /// When your code last changed each `(resource, setting)`: a fix
    /// made again after its resource is created never undoes that.
    changed: std::collections::HashMap<(ResourceId, &'static str), u64>,
    /// Lenslet's standing changes in `log`, cached so snapshots never scan `log`.
    overrides: Arc<Vec<Override>>,
    /// Lenslet's changes your code took over since the run began.
    retired: Vec<Override>,
    /// The calls, in order of `seq`.
    calls: Vec<Arc<Call>>,
    /// About how much memory they take.
    call_bytes: usize,
    /// The most they may take, when not [`MAX_CALL_BYTES`].
    #[cfg(test)]
    max_call_bytes: Option<usize>,
    next_seq: usize,
    /// Each call's `seq`, by its id.
    by_id: std::collections::HashMap<u64, usize>,
    runs: Vec<Run>,
    next_run: u64,
    /// The run of the command running now.
    current: Option<u64>,
    /// The access keys the terminal's programs sign with: its own, and the
    /// ones AWS handed them (an assumed role's).
    terminal_keys: std::collections::HashSet<String>,
    /// Isolated access keys owned by external `lenslet run` invocations,
    /// mapping access key id -> run id.
    external_runs: std::collections::HashMap<String, u64>,
    /// The process of each `lenslet run` going on, by its run.
    external_pids: std::collections::HashMap<u64, u32>,
    /// The keys the code of the command running now sets itself (`test`): no
    /// other program was using them when it began to.
    run_keys: std::collections::HashSet<String>,
    /// When each other key last signed a call that was no command's.
    elsewhere: std::collections::HashMap<String, u64>,
    /// The end of what the command running now printed, as it came.
    output: Vec<u8>,
    /// The tests it runs, as they go by.
    suite: crate::suite::Suite,
    /// Where it runs them again, if it does.
    rounds: Rounds,
    /// The folder the next command runs in.
    dir: Option<std::path::PathBuf>,
    /// More was printed than its run was told.
    unread: bool,
    /// The run of each call from outside still being served, decided as it
    /// arrived: the calls AWS makes inside it end, and are recorded, first.
    arriving: std::collections::HashMap<u64, (Option<u64>, u64)>,
    /// The caller of each call AWS makes, while its caller is not recorded.
    callers: std::collections::HashMap<u64, u64>,
    permissions: BTreeMap<Access, Vec<usize>>,
    stats: Arc<Stats>,
    resources: Arc<Vec<Group>>,
    /// Active AWS regions seen in this account (always starts with the default region).
    regions: Vec<String>,
    generation: u64,
    version: u64,
    /// Bumped whenever calls, runs, overrides, or generation change (never on
    /// background resource count refreshes alone).
    calls_version: u64,
}

/// The changes made to an account while it is built again.
#[derive(Default)]
struct Meanwhile {
    /// The last run there was as it began.
    last_run: u64,
    sent: Vec<Sent>,
    bytes: usize,
    /// There were more than can be kept.
    too_much: bool,
}

impl Meanwhile {
    fn add(&mut self, sent: &Sent) {
        self.bytes += sent.size();
        if self.bytes > MAX_LOG_BYTES || self.sent.len() >= MAX_LOG_CALLS {
            self.sent.clear();
            self.too_much = true;
        }
        if !self.too_much {
            self.sent.push(sent.clone());
        }
    }
}

/// What an account is built again from.
pub enum Basis {
    /// The account as it was before this run, with what Lenslet allowed and
    /// fixed since.
    BeforeRun(u64),
    /// A saved account's history.
    Saved(Vec<Sent>),
    /// The account without this change of Lenslet's.
    Without(String),
}

/// An account being built again, as [`Session::rebuild`] began it.
pub struct Rebuilding {
    basis: Basis,
    /// The last run there was: later ones go on in the new account.
    last_run: u64,
}

impl Inner {
    fn bump_calls(&mut self) {
        self.version += 1;
        self.calls_version += 1;
    }

    fn active_regions(&self) -> Vec<String> {
        if self.regions.is_empty() {
            vec![crate::engine::REGION.to_string()]
        } else {
            self.regions.clone()
        }
    }

    fn note_region(&mut self, region: &str) {
        if region.is_empty() || region == crate::engine::REGION {
            return;
        }
        if self.regions.is_empty() {
            self.regions.push(crate::engine::REGION.to_string());
        }
        if !self.regions.iter().any(|r| r == region) && self.regions.len() < 32 {
            self.regions.push(region.to_string());
        }
    }

    fn rebuild_regions_from_log(&mut self) {
        self.regions = vec![crate::engine::REGION.to_string()];
        let seen: Vec<String> = self.log.iter().filter_map(Sent::region).collect();
        for r in seen {
            self.note_region(&r);
        }
    }

    fn max_call_bytes(&self) -> usize {
        #[cfg(test)]
        if let Some(most) = self.max_call_bytes {
            return most;
        }
        MAX_CALL_BYTES
    }

    /// Let the oldest calls go once the list is over its limits, down to a
    /// tenth under them (so it is not done on every call after).
    fn trim_calls(&mut self) {
        let most = self.max_call_bytes();
        if self.calls.len() <= MAX_CALLS && self.call_bytes <= most {
            return;
        }
        let (mut kept, mut bytes) = (self.calls.len(), self.call_bytes);
        let mut cut = std::collections::HashSet::new();
        // The latest call stays, whatever its size.
        while kept > 1 && (kept > MAX_CALLS / 10 * 9 || bytes > most / 10 * 9) {
            let call = &self.calls[self.calls.len() - kept];
            bytes = bytes.saturating_sub(call.size());
            self.by_id.remove(&call.id);
            cut.extend(call.run);
            kept -= 1;
        }
        self.calls.drain(..self.calls.len() - kept);
        self.call_bytes = bytes;
        for run in self.runs.iter_mut().filter(|r| cut.contains(&r.id)) {
            run.cut = true;
        }
        self.stats = Arc::new(Stats::of(&self.calls));
        // The permissions keep only calls that are still listed.
        let oldest = self.calls.first().map_or(0, |c| c.seq);
        for seqs in self.permissions.values_mut() {
            seqs.retain(|&seq| seq >= oldest);
        }
        self.permissions.retain(|_, seqs| !seqs.is_empty());
    }

    fn trim_runs(&mut self) {
        const MAX_RUNS: usize = 500;
        if self.runs.len() <= MAX_RUNS {
            return;
        }
        let active_external: std::collections::HashSet<u64> =
            self.external_pids.keys().copied().collect();
        let current = self.current;
        let mut drop_n = self.runs.len() - MAX_RUNS;
        self.runs.retain(|r| {
            if drop_n == 0 || Some(r.id) == current || active_external.contains(&r.id) {
                true
            } else {
                drop_n -= 1;
                false
            }
        });
    }

    fn find(&self, seq: usize) -> Option<&Arc<Call>> {
        self.calls
            .binary_search_by_key(&seq, |c| c.seq)
            .ok()
            .map(|i| &self.calls[i])
    }

    /// Whether a call signed with `key`, sent by `client` (named from its
    /// `User-Agent`), came from the terminal: signed with one of its keys.
    /// An unsigned call could be anyone's: the terminal's only when a program
    /// that says what it is sent it (`curl`, an SDK), never a browser or a
    /// client that does not say.
    fn terminal(&self, key: Option<&str>, client: Option<&str>) -> bool {
        match key {
            Some(key) => {
                key == TERMINAL_KEY
                    || self.terminal_keys.contains(key)
                    || (self.current.is_some() && self.run_keys.contains(key))
            }
            None => client.is_some_and(|client| !client.starts_with("Mozilla")),
        }
    }

    /// The `lenslet run` going on, when it is the only command that is.
    fn only_outside(&self) -> Option<u64> {
        let mut runs = self.external_pids.keys();
        match (self.current, runs.next(), runs.next()) {
            (None, Some(&run), None) => Some(run),
            _ => None,
        }
    }

    /// The `lenslet run` a call is of: it says so itself (`said`, the
    /// application id its SDK sends, whatever key its code sets), its key was
    /// given to that run, or it is an unsigned program's and no other command
    /// is running.
    fn outside(&self, key: Option<&str>, client: Option<&str>, said: Option<u64>) -> Option<u64> {
        said.filter(|run| self.external_pids.contains_key(run))
            .or_else(|| match key {
                Some(key) => self.external_runs.get(key).copied(),
                None if self.terminal(None, client) => self.only_outside(),
                None => None,
            })
    }

    /// A call signed with `key` arrives. A command whose code sets a key of
    /// its own (tests that sign as `test`) makes its calls with it: a key
    /// first seen while a command runs is that command's. One that signed
    /// calls outside any command a moment ago is some other program's.
    fn meet(&mut self, key: &str) {
        /// How long a program may be quiet and still be thought to be there.
        const THERE_MS: u64 = 60_000;
        // Alone, an outside run's code is told like a terminal command's.
        let outside = self.only_outside();
        if key == TERMINAL_KEY
            || key == EXTERNAL_KEY
            || self.terminal_keys.contains(key)
            || self.run_keys.contains(key)
            || self.external_runs.contains_key(key)
        {
            return;
        }
        let now = now_ms();
        let there = self
            .elsewhere
            .get(key)
            .is_some_and(|&at| now.saturating_sub(at) < THERE_MS);
        if self.current.is_some() && !there {
            self.run_keys.insert(key.to_string());
        } else if let (Some(run), false) = (outside, there) {
            self.external_runs.insert(key.to_string(), run);
        } else if (self.current.is_none() && outside.is_none()) || !there {
            if self.elsewhere.len() > 10_000 {
                self.elsewhere.clear();
            }
            self.elsewhere.insert(key.to_string(), now);
        }
    }

    /// Tell the run of the command running now what it printed.
    fn read_output(&mut self) {
        if !std::mem::take(&mut self.unread) {
            return;
        }
        let text = plain(&self.output);
        let current = self.current;
        let tests = self.suite.tests();
        if let Some(run) = self.runs.iter_mut().find(|r| Some(r.id) == current) {
            run.printed = text.into();
            run.tests = Arc::new(tests);
        }
    }

    /// The command running now printed `text`.
    fn heard(&mut self, text: &[u8]) {
        /// As much as is kept: an error is at the end, after its traceback.
        const MOST: usize = 64 * 1024;
        if self.suite.read(text) {
            // A test ended, and with it its own calls: one not answered yet
            // is the next test's, that came before the mark was heard.
            let (now, current) = (self.suite.total, self.current);
            for (run, after) in self.arriving.values_mut() {
                if *run == current {
                    *after = now;
                }
            }
            self.bump_calls();
        }
        self.output.extend_from_slice(text);
        if self.output.len() > 2 * MOST {
            let gone = self.output.len() - MOST;
            self.output.drain(..gone);
        }
        self.unread = true;
    }

    /// The run going on is over, with `exit` (unless it said so before).
    fn leave(&mut self, exit: i32) {
        self.read_output();
        self.output.clear();
        self.suite = Default::default();
        self.run_keys.clear();
        if let Some(open) = self.current.take()
            && let Some(run) = self.runs.iter_mut().find(|r| r.id == open)
        {
            run.waits = false;
            if run.exit.is_none() {
                run.ended_ms = Some(now_ms());
                run.exit = Some(exit);
            }
        }
    }

    /// The command running now runs its tests again: a run of the same.
    fn next_round(&mut self) {
        let current = self.current;
        let Some(run) = self.runs.iter().find(|r| Some(r.id) == current) else {
            return;
        };
        let (command, dir) = (run.command.clone(), run.dir.clone());
        // (Cut short, where it had not said how it went.)
        self.leave(130);
        self.begin(command, dir);
    }

    /// A run of `command` starts.
    fn begin(&mut self, command: String, dir: Option<std::path::PathBuf>) -> u64 {
        // A run the shell never said the end of is over now.
        self.leave(-1);
        self.next_run += 1;
        self.retired.clear();
        let id = self.next_run;
        let dead_letters = self
            .resources
            .iter()
            .filter(|g| g.service == "sqs")
            .flat_map(|g| g.items.iter())
            .filter(|q| q.dead_letter)
            .map(|q| (q.key("sqs"), q.count.unwrap_or(0)))
            .collect();
        self.runs.push(Run {
            id,
            command,
            dir,
            started_ms: now_ms(),
            generation: self.generation,
            dead_letters,
            ..Run::default()
        });
        self.current = Some(id);
        self.trim_runs();
        self.bump_calls();
        id
    }

    /// When the run `id` started, if the account can go back to then.
    fn rewind_start(&self, id: u64) -> Result<u64, String> {
        if self.log_broken {
            return Err(
                "the session sent too much data to rewind; start a new account to rewind again"
                    .into(),
            );
        }
        let run = self.runs.iter().find(|r| r.id == id).ok_or("no such run")?;
        if run.undone {
            return Err("what this command did is no longer in the account".into());
        }
        if run.ended_ms.is_none() || self.runs.iter().any(|r| r.waits) {
            return Err("this command is still running".into());
        }
        Ok(run.started_ms)
    }

    /// What made the account as it was before the run `id` started, to
    /// build it again: the calls before then, and every grant/fix Lenslet
    /// made since that still stands (never a grant deleted by user code).
    fn log_before(&self, id: u64) -> Result<Vec<Sent>, String> {
        let at_ms = self.rewind_start(id)?;
        let grants: std::collections::HashSet<(String, String)> = standing_grants(&self.log)
            .into_iter()
            .filter_map(Sent::granted)
            .collect();
        let fixes: std::collections::HashSet<(ResourceId, &str)> = standing_fixes(&self.log)
            .into_iter()
            .filter_map(Sent::fix_key)
            .collect();
        Ok(self
            .log
            .iter()
            .filter(|s| {
                s.at_ms < at_ms
                    || s.granted().is_some_and(|k| grants.contains(&k))
                    || s.fix_key().is_some_and(|k| fixes.contains(&k))
            })
            .cloned()
            .collect())
    }

    /// The account's history without the override `key`: what your code
    /// made, with the rest of Lenslet's changes.
    fn log_without(&self, key: &str) -> Result<Vec<Sent>, String> {
        let mut without = Inner {
            log: self.log()?,
            ..Default::default()
        };
        without.drop_override(key);
        Ok(without.log)
    }

    /// What changed the account since it was empty.
    fn log(&self) -> Result<Vec<Sent>, String> {
        if self.log_broken {
            return Err("the session sent too much data to keep the account; start a new account to save one".into());
        }
        Ok(self.log.clone())
    }

    /// Forget what is of the account in use: another, made of other calls,
    /// takes its place.
    fn start_over(&mut self) {
        // The keys the old account handed out name nothing in the new one.
        self.terminal_keys.clear();
        self.log.clear();
        self.log_bytes = 0;
        self.log_broken = false;
        self.log_changes += 1;
        self.overrides = Arc::default();
        self.retired.clear();
        self.changed.clear();
        self.late.clear();
        self.permissions.clear();
        self.resources = Arc::default();
        self.regions.clear();
    }

    /// The run of the call `id`: recorded, still arriving, or inside one of
    /// those.
    fn run_of(&self, mut id: u64) -> Option<u64> {
        for _ in 0..64 {
            if let Some(call) = self.by_id.get(&id).and_then(|&seq| self.find(seq)) {
                return call.run;
            }
            if let Some(&(run, _)) = self.arriving.get(&id) {
                return run;
            }
            id = *self.callers.get(&id)?;
        }
        None
    }
}

#[derive(Clone, Default)]
pub struct Session {
    inner: Arc<Mutex<Inner>>,
    /// The calls that come wait: another account is about to take over.
    held: Arc<tokio::sync::watch::Sender<bool>>,
}

/// How many calls, failed calls and calls the emulator does not serve.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Tally {
    pub calls: usize,
    pub failed: usize,
    pub unsupported: usize,
    /// Retries: attempts after an SDK call's first.
    pub retried: usize,
}

impl Tally {
    fn add(&mut self, call: &Call) {
        self.calls += 1;
        if call.is_retry() {
            self.retried += 1;
        }
        if call.unsupported {
            self.unsupported += 1;
        } else if call.failed() {
            self.failed += 1;
        }
    }
}

/// Counts kept as calls arrive, so the window never counts them itself.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stats {
    pub all: Tally,
    pub runs: std::collections::HashMap<u64, Tally>,
    /// The services the calls went to.
    pub services: std::collections::BTreeSet<String>,
}

impl Stats {
    fn add(&mut self, call: &Call) {
        self.all.add(call);
        if let Some(run) = call.run {
            self.runs.entry(run).or_default().add(call);
        }
        if !self.services.contains(&call.service) {
            self.services.insert(call.service.clone());
        }
    }

    fn of(calls: &[Arc<Call>]) -> Stats {
        let mut stats = Stats::default();
        for call in calls.iter().filter(|c| c.undelivered.is_none()) {
            stats.add(call);
        }
        stats
    }

    /// The tally of the run `run`, or of every call.
    pub fn of_run(&self, run: Option<u64>) -> Tally {
        match run {
            Some(run) => self.runs.get(&run).copied().unwrap_or_default(),
            None => self.all,
        }
    }
}

/// The session at one version.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub version: u64,
    /// Bumped only when calls, runs, overrides, or generation change.
    pub calls_version: u64,
    pub calls: Vec<Arc<Call>>,
    pub runs: Vec<Run>,
    pub resources: Arc<Vec<Group>>,
    /// Active AWS regions seen in this account (default region first).
    pub regions: Vec<String>,
    pub stats: Arc<Stats>,
    pub generation: u64,
    /// What Lenslet changed in the account that stands: its grants and its
    /// fixes, oldest first.
    pub overrides: Arc<Vec<Override>>,
    /// The ones your code took over lately, retired.
    pub retired: Arc<Vec<Override>>,
}

impl Snapshot {
    /// Whether the account can go back to before the run `id` (as far as
    /// the window can tell: the engine has the last word).
    pub fn can_rewind(&self, id: u64) -> bool {
        !self.waits()
            && self
                .runs
                .iter()
                .any(|r| r.id == id && !r.undone && r.ended_ms.is_some())
    }

    /// Whether the terminal's command waits to run its tests again: what is
    /// typed now goes to it.
    pub fn waits(&self) -> bool {
        self.runs.iter().any(|r| r.waits)
    }
}

impl Session {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn generation(&self) -> u64 {
        self.lock().generation
    }

    pub fn version(&self) -> u64 {
        self.lock().version
    }

    /// Active AWS regions seen in this account, default region first.
    pub fn regions(&self) -> Vec<String> {
        self.lock().active_regions()
    }

    /// A call from outside arrives, signed with `key` and sent by `client`
    /// (named from its `User-Agent`): its run is the command running now
    /// when the terminal sent it, or the isolated `lenslet run` owning `key`.
    pub fn arrive(&self, id: u64, key: Option<&str>, client: Option<&str>) {
        self.arrive_saying(id, key, client, None);
    }

    /// As [`Self::arrive`], for a call that says which `lenslet run` it is of
    /// ([`run_said`]).
    pub fn arrive_saying(
        &self,
        id: u64,
        key: Option<&str>,
        client: Option<&str>,
        said: Option<u64>,
    ) {
        let mut inner = self.lock();
        if let Some(key) = key
            && inner.outside(None, None, said).is_none()
        {
            inner.meet(key);
        }
        let external = inner.outside(key, client, said);
        let run = if external.is_some() {
            external
        } else if inner.terminal(key, client) {
            inner.current
        } else {
            // Signed with a key another program is using: maybe the command's
            // own code all the same.
            let running = inner.current.or_else(|| inner.only_outside());
            if let (Some(key), Some(current)) = (key, running)
                && let Some(run) = inner.runs.iter_mut().find(|r| r.id == current)
            {
                match run.own_keys.iter().position(|(k, _)| k == key) {
                    Some(at) => run.own_keys[at].1 += 1,
                    None => run.own_keys.push((key.to_string(), 1)),
                }
            }
            None
        };
        if inner.arriving.len() > 100_000 {
            inner.arriving.clear();
        }
        let after = if external.is_some() {
            0
        } else {
            inner.suite.total
        };
        inner.arriving.insert(id, (run, after));
    }

    /// Whether a call like `call` was made inside `parent` and failed.
    pub fn failed_inside(&self, parent: u64, call: &Call) -> bool {
        self.lock().calls.iter().rev().take(1_000).any(|c| {
            c.parent == Some(parent)
                && c.failed()
                && c.undelivered.is_none()
                && (&c.service, &c.operation, &c.target)
                    == (&call.service, &call.operation, &call.target)
        })
    }

    /// The latest call `is` it, of those recorded lately.
    fn latest(&self, is: impl Fn(&Call) -> bool) -> Option<u64> {
        // It is most often one of the last: the others are not even copied.
        [200, 5_000].into_iter().find_map(|most| {
            let lately = {
                let inner = self.lock();
                inner.calls[inner.calls.len().saturating_sub(most)..].to_vec()
            };
            lately.iter().rfind(|c| c.id != 0 && is(c)).map(|c| c.id)
        })
    }

    /// The call that made the change a DynamoDB stream's record tells of: the
    /// latest to write the item with these keys to the table.
    pub fn wrote(&self, table: &str, keys: &serde_json::Value) -> Option<u64> {
        // The keys' values, to pass over what does not even mention them.
        let values: Vec<&str> = keys
            .as_object()?
            .values()
            .filter_map(|v| v.as_object()?.values().next()?.as_str())
            .filter(|v| v.bytes().all(|b| b.is_ascii_alphanumeric()))
            .collect();
        self.latest(|c| {
            let body = &c.request.body;
            c.service == "dynamodb"
                && c.status < 400
                && matches!(
                    c.operation.as_str(),
                    "PutItem"
                        | "UpdateItem"
                        | "DeleteItem"
                        | "BatchWriteItem"
                        | "TransactWriteItems"
                )
                && body.contains(table)
                && values.iter().all(|v| body.contains(v))
                && serde_json::from_str(body).is_ok_and(|body| has(&body, keys, 0))
        })
    }

    /// The call a Kinesis record was put with, by its sequence number.
    pub fn put_record(&self, sequence_number: &str) -> Option<u64> {
        self.latest(|c| {
            c.service == "kinesis"
                && c.operation.starts_with("PutRecord")
                && c.response.body.contains(sequence_number)
        })
    }

    /// AWS began the call `id` inside the call `caller`.
    pub fn link(&self, id: u64, caller: u64) {
        let mut inner = self.lock();
        if inner.callers.len() > 100_000 {
            inner.callers.clear();
        }
        inner.callers.insert(id, caller);
    }

    pub fn record(&self, mut call: Call) {
        let mut inner = self.lock();
        call.seq = inner.next_seq;
        inner.next_seq += 1;
        call.generation = inner.generation;
        if let Some(region) = call.region.as_deref() {
            inner.note_region(region);
        }
        // A call belongs to the run of the call it happened inside, else to
        // an isolated external `lenslet run` owning its key, else to the
        // command running now when the terminal sent it.
        let arrived = inner.arriving.get(&call.id).and_then(|&(run, _)| run);
        let external = inner.outside(call.key.as_deref(), None, arrived);
        let terminal =
            external.is_none() && inner.terminal(call.key.as_deref(), call.client.as_deref());
        if call.run.is_none() {
            call.run = match (call.internal, call.parent) {
                // Inside another call: that call's run, recorded or not yet.
                (true, Some(parent)) => inner.run_of(parent),
                (true, None) => None,
                // From outside: as it was when it arrived.
                (false, _) => match inner.arriving.get(&call.id) {
                    Some(&(run, _)) => run,
                    None if external.is_some() => external,
                    None if terminal => inner.current,
                    None => None,
                },
            };
        }
        call.after = match inner.arriving.remove(&call.id) {
            Some((_, after)) => after,
            None => inner.suite.total,
        };
        inner.callers.remove(&call.id);
        // Keys AWS hands the terminal's or an external run's programs belong
        // to that run too; keys handed to other programs are marked elsewhere.
        if call.status < 400 && vends_keys(&call) {
            for key in vended_keys(&call.response.body) {
                if let Some(run_id) = external {
                    if inner.external_runs.len() < 10_000 {
                        inner.external_runs.insert(key, run_id);
                    }
                } else if !terminal {
                    inner.elsewhere.insert(key, now_ms());
                } else if inner.terminal_keys.len() < 10_000 {
                    inner.terminal_keys.insert(key);
                }
            }
        }
        if call.id != 0 {
            let seq = call.seq;
            inner.by_id.insert(call.id, seq);
        }
        for access in &call.access {
            let calls = inner.permissions.entry(access.clone()).or_default();
            if calls.last() != Some(&call.seq) {
                calls.push(call.seq);
            }
        }
        // (What was not delivered is no call.)
        if call.undelivered.is_none() {
            Arc::make_mut(&mut inner.stats).add(&call);
        }
        inner.call_bytes += call.size();
        inner.calls.push(Arc::new(call));
        inner.trim_calls();
        inner.bump_calls();
    }

    /// The command running now printed `text`. Where that says it runs its
    /// tests again, what follows is another run's.
    pub fn printed(&self, text: &[u8]) {
        let mut inner = self.lock();
        if inner.current.is_none() {
            return;
        }
        let mut from = 0;
        for (at, turn) in inner.rounds.read(text) {
            inner.heard(&text[from..at]);
            from = at;
            match turn {
                Turn::Over(well) => {
                    let current = inner.current;
                    if let Some(run) = inner.runs.iter_mut().find(|r| Some(r.id) == current)
                        && run.exit.is_none()
                    {
                        run.ended_ms = Some(now_ms());
                        run.exit = Some(i32::from(!well));
                        (run.round, run.waits) = (true, true);
                        inner.bump_calls();
                    }
                }
                Turn::Again => inner.next_round(),
            }
        }
        inner.heard(&text[from..]);
    }

    /// The next command runs in `dir`.
    pub fn run_in(&self, dir: std::path::PathBuf) {
        self.lock().dir = Some(dir);
    }

    /// A command starts in the terminal.
    pub fn start_run(&self, command: String) -> u64 {
        let mut inner = self.lock();
        inner.rounds = Default::default();
        let dir = inner.dir.take();
        let dir = dir.map(|dir| crate::project::folder(dir, &command));
        inner.begin(command, dir)
    }

    /// The command running now ended with `exit`.
    pub fn end_run(&self, exit: i32) {
        let mut inner = self.lock();
        inner.leave(exit);
        inner.bump_calls();
    }

    /// Start an isolated external run (for `lenslet run -- <cmd>`, process
    /// `pid`): returns `(run_id, access_key)` without disturbing any built-in
    /// terminal run. Typed in the built-in terminal (`here`), it is the run:
    /// the line that started it is not one more.
    pub fn start_external_run(
        &self,
        command: String,
        dir: Option<std::path::PathBuf>,
        pid: u32,
        here: bool,
    ) -> (u64, String) {
        let mut inner = self.lock();
        if here && let Some(line) = inner.current {
            inner.leave(0);
            if !inner.calls.iter().any(|c| c.run == Some(line)) {
                inner.runs.retain(|r| r.id != line);
            }
        }
        inner.next_run += 1;
        let id = inner.next_run;
        let dead_letters = inner
            .resources
            .iter()
            .filter(|g| g.service == "sqs")
            .flat_map(|g| g.items.iter())
            .filter(|q| q.dead_letter)
            .map(|q| (q.key("sqs"), q.count.unwrap_or(0)))
            .collect();
        let dir = dir.map(|d| crate::project::folder(d, &command));
        let generation = inner.generation;
        inner.runs.push(Run {
            id,
            command,
            dir,
            started_ms: now_ms(),
            generation,
            dead_letters,
            ..Run::default()
        });
        let key = format!("lenslet-run-{id}-{:012x}", now_ms() ^ (id << 17));
        inner.external_runs.insert(key.clone(), id);
        inner.external_pids.insert(id, pid);
        inner.trim_runs();
        inner.bump_calls();
        (id, key)
    }

    /// Finish an isolated external run started by [`Self::start_external_run`].
    pub fn end_external_run(&self, run_id: u64, exit: i32, printed: String) -> bool {
        let mut inner = self.lock();
        inner.external_runs.retain(|_, &mut id| id != run_id);
        inner.external_pids.remove(&run_id);
        let Some(run) = inner.runs.iter_mut().find(|r| r.id == run_id) else {
            return false;
        };
        let mut suite = crate::suite::Suite::default();
        suite.read(printed.as_bytes());
        run.printed = plain(printed.as_bytes()).into();
        run.tests = Arc::new(suite.tests());
        run.ended_ms = Some(now_ms());
        run.exit = Some(exit);
        inner.bump_calls();
        true
    }

    /// End the `lenslet run`s whose process is gone without a word (killed).
    pub fn end_lost_runs(&self, there: impl Fn(u32) -> bool) {
        let lost: Vec<u64> = {
            let inner = self.lock();
            let gone = inner.external_pids.iter().filter(|&(_, &pid)| !there(pid));
            gone.map(|(&run, _)| run).collect()
        };
        for run in lost {
            self.end_external_run(run, 137, String::new());
        }
    }

    pub fn set_resources(&self, resources: Vec<Group>) {
        let mut inner = self.lock();
        if *inner.resources != resources {
            inner.resources = Arc::new(resources);
            inner.version += 1;
        }
    }

    /// A new, empty AWS: the calls stay (marked by their generation), the
    /// resources and the permissions start over.
    pub fn fresh(&self) {
        let mut inner = self.lock();
        inner.start_over();
        for run in &mut inner.runs {
            run.undone = true;
        }
        inner.generation += 1;
        inner.carried_on = false;
        inner.bump_calls();
    }

    /// Keep a call that changed the account, to send it again on a rewind;
    /// `generation` is the account it was sent to (a call that raced a new
    /// account belongs to the old one).
    ///
    /// Whether that account is still in use, or what your code sent to it is
    /// lost anyway: `false` when one built again from it took over first, which
    /// must be sent the call too.
    #[must_use]
    pub fn keep(&self, sent: Sent, generation: u64) -> bool {
        let mut inner = self.lock();
        if generation != inner.generation {
            return !inner.carried_on;
        }
        if let Some(meanwhile) = &mut inner.meanwhile {
            meanwhile.add(&sent);
        }
        if inner.log_broken {
            return true;
        }
        // A grant holds all its policy allows: the one it adds to goes. A
        // fix of the same kind to the same resource replaces the one before.
        let own = sent.grant.is_some() || sent.fix.is_some();
        let deletes_policy = !own && sent.deleted_policy().is_some();
        if let Some(key) = sent.granted() {
            inner.log.retain(|s| s.granted().as_ref() != Some(&key));
            inner.log_bytes = inner.log.iter().map(Sent::size).sum();
        }
        if let Some(key) = sent.fix_key() {
            inner.log.retain(|s| s.fix_key().as_ref() != Some(&key));
            inner.log_bytes = inner.log.iter().map(Sent::size).sum();
        }
        // What Lenslet itself changed shows at once (its active fixes).
        if own || deletes_policy {
            inner.bump_calls();
        }
        inner.log_bytes += sent.size();
        if inner.log_bytes > MAX_LOG_BYTES || inner.log.len() >= MAX_LOG_CALLS {
            inner.log.clear();
            inner.log_bytes = 0;
            inner.log_broken = true;
            inner.log_changes += 1;
            inner.overrides = Arc::default();
            for run in &mut inner.runs {
                run.undone = true;
            }
            inner.bump_calls();
            return true;
        }
        inner.log.push(sent);
        inner.log_changes += 1;
        if own || deletes_policy {
            inner.refresh_overrides();
        }
        true
    }

    /// The account is about to be built again: from now on what changes the
    /// one in use is kept aside as well ([`Self::meanwhile`]), until the new
    /// one takes over or [`Self::give_up_rebuild`].
    pub fn begin_rebuild(&self) {
        let mut inner = self.lock();
        inner.meanwhile = Some(Meanwhile {
            last_run: inner.next_run,
            ..Default::default()
        });
    }

    /// What to build the account from, first.
    pub fn rebuild(&self, basis: Basis) -> Result<(Vec<Sent>, Rebuilding), String> {
        let mut inner = self.lock();
        let log = match &basis {
            Basis::BeforeRun(run) => inner.log_before(*run)?,
            Basis::Saved(log) => log.clone(),
            Basis::Without(key) => inner.log_without(key)?,
        };
        let last_run = match &mut inner.meanwhile {
            Some(m) => {
                match basis {
                    // Its history ends before the run: of what was written
                    // since it was asked for, it has only what stays.
                    Basis::BeforeRun(_) => {
                        m.sent.retain(|s| s.grant.is_none() && s.fix.is_none());
                    }
                    // The account's own history has what changed it so far.
                    Basis::Without(_) => m.sent.clear(),
                    Basis::Saved(_) => {}
                }
                m.last_run
            }
            None => return Err("nothing is being built".into()),
        };
        Ok((log, Rebuilding { basis, last_run }))
    }

    /// What changed the account in use since last asked, while another is
    /// built to take its place.
    pub fn meanwhile(&self) -> Result<Vec<Sent>, String> {
        let mut inner = self.lock();
        let Some(meanwhile) = &mut inner.meanwhile else {
            return Ok(Vec::new());
        };
        if meanwhile.too_much {
            return Err("your code changed too much meanwhile; try again when it is done".into());
        }
        Ok(std::mem::take(&mut meanwhile.sent))
    }

    /// The account built again takes over, `log` its history: call it while
    /// no call can reach either. `false`, changing nothing, when something
    /// changed the account in use that the new one was not sent.
    pub fn rebuilt(&self, rebuilding: &Rebuilding, log: &mut Vec<Sent>) -> bool {
        let mut inner = self.lock();
        if inner
            .meanwhile
            .as_ref()
            .is_some_and(|m| m.too_much || !m.sent.is_empty())
        {
            return false;
        }
        inner.meanwhile = None;
        let last_run = rebuilding.last_run;
        let undone = match &rebuilding.basis {
            Basis::BeforeRun(run) => {
                inner.retired.clear();
                inner.changed.clear();
                *run..=last_run
            }
            Basis::Saved(_) => {
                inner.start_over();
                0..=last_run
            }
            #[allow(clippy::reversed_empty_ranges)]
            Basis::Without(_) => 1..=0,
        };
        inner.log = std::mem::take(log);
        inner.log_bytes = inner.log.iter().map(Sent::size).sum();
        inner.log_broken = false;
        inner.log_changes += 1;
        inner.rebuild_regions_from_log();
        inner.refresh_overrides();
        inner.generation += 1;
        inner.carried_on = true;
        let generation = inner.generation;
        for run in &mut inner.runs {
            run.undone |= undone.contains(&run.id);
            // Started while it was built: all it did is in the new one.
            if run.id > last_run {
                run.generation = generation;
            }
        }
        inner.resources = Arc::default();
        inner.bump_calls();
        true
    }

    /// Have the calls that come from now on wait, or go on.
    pub fn hold(&self, held: bool) {
        self.held.send_replace(held);
    }

    /// Wait while calls are held back, a while at most.
    pub async fn admitted(&self) {
        let mut held = self.held.subscribe();
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(30),
            held.wait_for(|held| !held),
        )
        .await;
    }

    /// The account being built will not take over.
    pub fn give_up_rebuild(&self) {
        self.lock().meanwhile = None;
    }

    /// What changed the account since it was empty, to save it.
    pub fn log(&self) -> Result<Vec<Sent>, String> {
        self.lock().log()
    }

    /// How many times what made the account has changed.
    pub fn log_changes(&self) -> u64 {
        self.lock().log_changes
    }

    /// Whether the account can go back to before the run `id`.
    pub fn can_rewind(&self, id: u64) -> bool {
        let inner = self.lock();
        !inner.log_broken
            && !inner.runs.iter().any(|r| r.waits)
            && inner
                .runs
                .iter()
                .any(|r| r.id == id && !r.undone && r.ended_ms.is_some())
    }

    /// Your code changed `target`'s `setting` now.
    pub fn code_changed(&self, target: ResourceId, sent: &Sent) {
        let mut inner = self.lock();
        if inner.changed.len() > 10_000 {
            inner.changed.clear();
        }
        let now = now_ms();
        for setting in [
            "Timeout",
            "MemorySize",
            "BillingMode",
            "VisibilityTimeout",
            "Policy",
        ] {
            if sent.sets_setting(setting) {
                inner.changed.insert((target.clone(), setting), now);
            }
        }
    }

    /// The fixes your code's call `sent` takes over: an update setting the
    /// same field, or a create whose own value already meets the fix. They
    /// are retired (no longer made again) and said so; what your code sets
    /// stands.
    pub fn retire_fixes(&self, sent: &Sent) -> usize {
        let (target, creating) = match (sent.changed(), sent.created()) {
            (Some(t), _) => (t, false),
            (None, Some(t)) => (t, true),
            (None, None) => return 0,
        };
        let mut inner = self.lock();
        let taken: Vec<Override> = inner
            .overrides
            .iter()
            .filter(|o| match &o.what {
                OverrideKind::Fix {
                    target: t,
                    setting,
                    value,
                } => {
                    *t == target
                        && if creating {
                            sent.created_satisfies(setting, value)
                        } else {
                            sent.takes_over(setting, value)
                        }
                }
                OverrideKind::Grant { .. } => false,
            })
            .cloned()
            .collect();
        for o in &taken {
            inner.drop_override(&o.key);
        }
        let n = taken.len();
        for o in taken {
            inner.push_retired(o);
        }
        if n > 0 {
            inner.log_changes += 1;
            inner.bump_calls();
        }
        n
    }

    /// Lenslet's grant `key` is no longer needed (your code's own policies
    /// allow all it did): retired, and said so.
    pub fn retire(&self, key: &str) {
        let mut inner = self.lock();
        let Some(o) = inner.overrides.iter().find(|o| o.key == key).cloned() else {
            return;
        };
        inner.drop_override(key);
        inner.push_retired(o);
        inner.log_changes += 1;
        inner.bump_calls();
    }

    /// Retire `key` only if the session is still on `generation` and `key`
    /// has not been replaced since `at_ms`. Returns whether it was retired.
    pub fn retire_if_unchanged(&self, key: &str, at_ms: u64, generation: u64) -> bool {
        let mut inner = self.lock();
        if inner.generation != generation {
            return false;
        }
        let Some(o) = inner
            .overrides
            .iter()
            .find(|o| o.key == key && o.at_ms == at_ms)
            .cloned()
        else {
            return false;
        };
        inner.drop_override(key);
        inner.push_retired(o);
        inner.log_changes += 1;
        inner.bump_calls();
        true
    }

    /// The Regions of the calls that needed `accesses` (a policy's ARNs do
    /// not say); every one in use, when none of them is listed any more.
    pub fn regions_of(&self, accesses: &[Access]) -> Vec<String> {
        let inner = self.lock();
        let mut regions: Vec<String> = accesses
            .iter()
            .filter_map(|a| inner.permissions.get(a))
            .flatten()
            .filter_map(|&seq| inner.find(seq)?.region.clone())
            .collect();
        regions.sort();
        regions.dedup();
        if regions.is_empty() {
            regions = inner.active_regions();
        }
        regions
    }

    /// Lenslet's grants that stand.
    pub fn grant_overrides(&self) -> Vec<Override> {
        self.lock()
            .overrides
            .iter()
            .filter(|o| matches!(o.what, OverrideKind::Grant { .. }))
            .cloned()
            .collect()
    }

    /// Whether your code changed `target`'s `setting` since `at_ms`.
    pub fn code_changed_since(
        &self,
        target: &ResourceId,
        setting: &'static str,
        at_ms: u64,
    ) -> bool {
        self.lock()
            .changed
            .get(&(target.clone(), setting))
            .is_some_and(|&t| t >= at_ms)
    }

    /// Whether a fix for `target` and `setting` still stands at `generation`.
    pub fn fix_still_stands(
        &self,
        target: &ResourceId,
        setting: &'static str,
        generation: u64,
    ) -> bool {
        let inner = self.lock();
        inner.generation == generation
            && inner.overrides.iter().any(|o| {
                matches!(
                    &o.what,
                    OverrideKind::Fix { target: t, setting: s, .. }
                        if t == target && *s == setting
                )
            })
    }

    /// The fixes that stand for the resource `target`, to make again when it
    /// is created again.
    pub fn fixes_for(&self, target: &ResourceId) -> Vec<Sent> {
        standing_fixes(&self.lock().log)
            .into_iter()
            .filter(|s| s.fix.as_ref() == Some(target))
            .cloned()
            .collect()
    }

    pub fn grants_for(&self, role: &str) -> Vec<Sent> {
        standing_grants(&self.lock().log)
            .into_iter()
            .filter(|s| s.grant.as_deref() == Some(role))
            .cloned()
            .collect()
    }

    pub fn run(&self, id: u64) -> Option<Run> {
        self.lock().runs.iter().find(|r| r.id == id).cloned()
    }

    /// Clear the list of calls, and the permissions they needed; the
    /// resources stay.
    pub fn clear(&self) {
        let mut inner = self.lock();
        inner.calls.clear();
        inner.call_bytes = 0;
        inner.by_id.clear();
        inner.permissions.clear();
        inner.late.clear();
        inner.callers.clear();
        inner.stats = Arc::default();
        let current = inner.current;
        let active_external: std::collections::HashSet<u64> =
            inner.external_pids.keys().copied().collect();
        inner
            .runs
            .retain(|r| Some(r.id) == current || active_external.contains(&r.id));
        inner.bump_calls();
    }

    /// The session, when it changed since `version`.
    pub fn snapshot_since(&self, version: Option<u64>) -> Option<Snapshot> {
        let mut inner = self.lock();
        if version == Some(inner.version) {
            return None;
        }
        inner.read_output();
        Some(Snapshot {
            version: inner.version,
            calls_version: inner.calls_version,
            calls: inner.calls.clone(),
            runs: inner.runs.clone(),
            resources: inner.resources.clone(),
            regions: inner.active_regions(),
            stats: inner.stats.clone(),
            generation: inner.generation,
            overrides: inner.overrides.clone(),
            retired: Arc::new(inner.retired.clone()),
        })
    }

    /// Every permission the session's calls needed, with those calls.
    pub fn permissions(&self) -> Vec<Permission> {
        self.lock()
            .permissions
            .iter()
            .map(|(access, calls)| Permission {
                access: access.clone(),
                calls: calls.clone(),
            })
            .collect()
    }

    pub fn snapshot(&self) -> Snapshot {
        self.snapshot_since(None).unwrap_or_default()
    }

    /// The calls recorded from the sequence number `seq` on, in order.
    pub fn calls_from(&self, seq: usize) -> Vec<Arc<Call>> {
        let inner = self.lock();
        let at = inner.calls.partition_point(|c| c.seq < seq);
        inner.calls[at..].to_vec()
    }

    /// The call `seq` failed after it was answered (an invoked function's
    /// run): it is a failed call from now on.
    pub fn fail(&self, seq: usize, failure: Failure) {
        self.change(seq, |call| call.failure = Some(failure));
    }

    /// The function the call `seq` invoked has run: what it spent, and how
    /// it failed, if it did and the call does not already say so.
    pub fn ran(&self, seq: usize, report: crate::functions::Report, failure: Option<Failure>) {
        self.change(seq, |call| {
            call.function = Some(report);
            if call.failure.is_none() {
                call.failure = failure;
            }
        });
    }

    fn change(&self, seq: usize, change: impl FnOnce(&mut Call)) {
        let mut inner = self.lock();
        let Ok(at) = inner.calls.binary_search_by_key(&seq, |c| c.seq) else {
            return;
        };
        let mut call = (*inner.calls[at]).clone();
        let failed = call.failed();
        let size = call.size();
        change(&mut call);
        inner.call_bytes = (inner.call_bytes + call.size()).saturating_sub(size);
        let refailed = call.failed() != failed;
        // Failed after its run ended: worth telling.
        if !failed
            && call.failed()
            && let Some(run) = call.run
            && inner
                .runs
                .iter()
                .any(|r| r.id == run && r.ended_ms.is_some())
        {
            inner.late.push(call.seq);
        }
        inner.calls[at] = Arc::new(call);
        if refailed {
            inner.stats = Arc::new(Stats::of(&inner.calls));
        }
        inner.bump_calls();
    }

    /// The calls found failed after their run ended since this was last
    /// asked, oldest first.
    pub fn take_late(&self) -> Vec<usize> {
        std::mem::take(&mut self.lock().late)
    }

    /// One call by its sequence number.
    pub fn call(&self, seq: usize) -> Option<Arc<Call>> {
        self.lock().find(seq).cloned()
    }

    pub fn call_count(&self) -> usize {
        self.lock().calls.len()
    }
}

/// The application id a `lenslet run`'s programs give their SDK
/// (`AWS_SDK_UA_APP_ID`), which every call then says in its `User-Agent`.
pub fn app_id(run: u64) -> String {
    format!("lenslet-run-{run}")
}

/// The `lenslet run` a `User-Agent` says it is of.
pub fn run_said(user_agent: &str) -> Option<u64> {
    let said = user_agent
        .split_whitespace()
        .find_map(|word| word.strip_prefix("app/lenslet-run-"))?;
    said.parse().ok()
}

/// What sent a request, from its `User-Agent`: `boto3 1.35.0`.
pub fn client_of(user_agent: &str) -> Option<String> {
    const KNOWN: &[(&str, &str)] = &[
        ("aws-cli/", "AWS CLI"),
        ("Boto3/", "boto3"),
        ("Botocore/", "botocore"),
        ("aws-sdk-js/", "AWS SDK for JavaScript"),
        ("aws-sdk-java/", "AWS SDK for Java"),
        ("aws-sdk-go-v2/", "AWS SDK for Go"),
        ("aws-sdk-go/", "AWS SDK for Go"),
        ("aws-sdk-rust/", "AWS SDK for Rust"),
        ("aws-sdk-dotnet-coreclr/", "AWS SDK for .NET"),
        ("aws-sdk-dotnet", "AWS SDK for .NET"),
        ("aws-sdk-ruby3/", "AWS SDK for Ruby"),
        ("aws-sdk-php/", "AWS SDK for PHP"),
        ("aws-sdk-kotlin/", "AWS SDK for Kotlin"),
        ("aws-sdk-swift/", "AWS SDK for Swift"),
        ("aws-sdk-cpp/", "AWS SDK for C++"),
        ("terraform-provider-aws/", "Terraform"),
        ("Terraform/", "Terraform"),
        ("aws-cdk/", "AWS CDK"),
    ];
    let first = user_agent.split_whitespace().collect::<Vec<_>>();
    for (prefix, name) in KNOWN {
        if let Some(token) = first.iter().find(|t| t.starts_with(prefix)) {
            let version = token[prefix.len()..]
                .split(['#', ' '])
                .next()
                .unwrap_or_default();
            return Some(if version.is_empty() {
                name.to_string()
            } else {
                format!("{name} {version}")
            });
        }
    }
    let token = first.first()?;
    Some(token.replace('/', " "))
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_the_client_from_its_user_agent() {
        assert_eq!(
            client_of("Boto3/1.35.0 md/Botocore#1.35.0 ua/2.0 os/linux#6.1 lang/python#3.12.1")
                .as_deref(),
            Some("boto3 1.35.0")
        );
        assert_eq!(
            client_of("aws-cli/2.17.0 md/awscrt#0.20.11 ua/2.0 os/macos#23.5.0").as_deref(),
            Some("AWS CLI 2.17.0")
        );
        assert_eq!(
            client_of("aws-sdk-js/3.600.0 ua/2.1 os/darwin#23.5.0 lang/js md/nodejs#20.14.0")
                .as_deref(),
            Some("AWS SDK for JavaScript 3.600.0")
        );
        assert_eq!(client_of("curl/8.5.0").as_deref(), Some("curl 8.5.0"));
        assert_eq!(client_of(""), None);
    }

    #[test]
    fn snapshots_only_when_changed_and_clear_keeps_resources() {
        let session = Session::default();
        let first = session.snapshot_since(None).unwrap();
        assert!(session.snapshot_since(Some(first.version)).is_none());
        session.set_resources(vec![Group {
            service: "s3",
            items: vec![Resource::default()],
        }]);
        session.record(call("s3", Some("bucket/a")));
        let s = session.snapshot_since(Some(first.version)).unwrap();
        assert_eq!(s.calls.len(), 1);
        let permissions = session.permissions();
        assert_eq!(permissions.len(), 1);
        assert_eq!(permissions[0].calls, vec![0]);
        session.clear();
        let s = session.snapshot();
        assert!(s.calls.is_empty() && session.permissions().is_empty());
        assert_eq!(s.resources.len(), 1);
        session.record(call("s3", None));
        assert_eq!(session.snapshot().calls[0].seq, 1);
    }

    #[test]
    fn matches_calls_to_the_resources_they_touched() {
        let mut c = call("sqs", None);
        c.target = Some("queue/orders".into());
        let id = |service: &str, name: &str| ResourceId::new(service, None, name);
        assert!(c.touches(&id("sqs", "orders")));
        assert!(!c.touches(&id("sqs", "order")));
        assert!(!c.touches(&id("sns", "orders")));
        let mut c = call("dynamodb", None);
        c.access = vec![Access::new(
            "dynamodb:PutItem",
            "arn:aws:dynamodb:*:*:table/orders",
        )];
        assert!(c.touches(&id("dynamodb", "orders")));
        // Each of a batch's tables.
        c.target = Some("tables: carts, orders".into());
        assert!(c.touches(&id("dynamodb", "orders")));
        assert!(c.touches(&id("dynamodb", "carts")));
        assert!(!c.touches(&id("dynamodb", "order")));
        // A parameter by its path, first slash and all.
        let mut c = call("ssm", None);
        c.target = Some("param/shop/db/url".into());
        assert!(c.touches(&id("ssm", "/shop/db/url")));
        assert!(!c.touches(&id("ssm", "/other/db/url")));
        // A bucket is the first part of an S3 name, never a key.
        let mut c = call("s3", None);
        c.target = Some("s3://shop/data/1.json".into());
        assert!(c.touches(&id("s3", "shop")));
        assert!(!c.touches(&id("s3", "data")));
        assert!(!c.touches(&id("s3", "1.json")));
        c.access = vec![Access::new("s3:GetObject", "arn:aws:s3:::other/shop")];
        assert!(c.touches(&id("s3", "other")));
    }

    #[test]
    fn a_rewind_undoes_the_run_and_the_ones_after_it() {
        let session = Session::default();
        let sent = |at_ms| Sent {
            at_ms,
            method: http::Method::POST,
            uri: http::Uri::from_static("/"),
            headers: http::HeaderMap::new(),
            body: bytes::Bytes::from_static(b"x"),
            issued: Vec::new(),
            grant: None,
            fix: None,
        };
        let rewind = |id| {
            session.begin_rebuild();
            let (log, rebuilding) = session.rebuild(Basis::BeforeRun(id))?;
            assert!(session.rebuilt(&rebuilding, &mut log.clone()));
            Ok::<_, String>(log)
        };
        let one = session.start_run("one".into());
        let _ = session.keep(sent(now_ms()), session.generation());
        session.end_run(0);
        std::thread::sleep(std::time::Duration::from_millis(5));
        let two = session.start_run("two".into());
        // Still running: not yet.
        assert!(rewind(two).is_err());
        let _ = session.keep(sent(now_ms()), session.generation());
        session.end_run(1);
        // Lenslet allows a role what run two was denied: it stands.
        let mut grant = sent(now_ms());
        grant.grant = Some("fn-role".into());
        grant.body = bytes::Bytes::from_static(
            b"Action=PutRolePolicy&RoleName=fn-role&PolicyName=p&PolicyDocument=d",
        );
        let _ = session.keep(grant, session.generation());
        assert!(session.can_rewind(two));
        let log = rewind(two).expect("rewind");
        assert_eq!(log.len(), 2, "what came before run two, and the grant");
        assert_eq!(log[1].grant.as_deref(), Some("fn-role"));
        assert_eq!(session.grants_for("fn-role").len(), 1);
        assert!(!session.can_rewind(two), "run two is undone");
        assert!(session.can_rewind(one));
        // A call sent to the account before the rewind is not kept for the new one.
        let _ = session.keep(sent(now_ms()), session.generation() - 1);
        let log = rewind(one).expect("rewind");
        assert_eq!(log.len(), 1, "only the grant");
        // What your code writes once a rewind is asked for, before it has
        // begun, is not of the run undone.
        let three = session.start_run("three".into());
        let _ = session.keep(sent(now_ms()), session.generation());
        session.end_run(0);
        session.begin_rebuild();
        let _ = session.keep(sent(now_ms()), session.generation());
        session.rebuild(Basis::BeforeRun(three)).expect("a rewind");
        assert_eq!(session.meanwhile().unwrap().len(), 1, "what came after");
        session.give_up_rebuild();
        // A new account has none.
        session.fresh();
        assert!(session.grants_for("fn-role").is_empty());
    }

    fn iam(form: &str, grant: bool, at_ms: u64) -> Sent {
        Sent {
            at_ms,
            method: http::Method::POST,
            uri: http::Uri::from_static("/"),
            headers: http::HeaderMap::new(),
            body: bytes::Bytes::from(form.to_string()),
            issued: Vec::new(),
            grant: grant.then(|| "fn-role".into()),
            fix: None,
        }
    }

    #[test]
    fn grants_keep_only_their_latest_and_not_what_was_deleted() {
        let session = Session::default();
        let g = session.generation();
        let put = |table: &str| {
            format!(
                "Action=PutRolePolicy&RoleName=fn-role&PolicyName=lenslet-dynamodb-PutItem&PolicyDocument={table}"
            )
        };
        let _ = session.keep(iam("Action=CreateRole&RoleName=fn-role", false, 1), g);
        let _ = session.keep(iam(&put("orders"), true, 2), g);
        let _ = session.keep(iam(&put("orders+carts"), true, 3), g);
        let other = "Action=PutRolePolicy&RoleName=fn-role&PolicyName=lenslet-sqs-SendMessage&PolicyDocument=q";
        let _ = session.keep(iam(other, true, 4), g);
        // The second grant of a policy holds the first: one each.
        let log = session.log().unwrap();
        assert_eq!(log.iter().filter(|s| s.grant.is_some()).count(), 2);
        assert!(log.iter().any(|s| s.body.ends_with(b"orders+carts")));
        assert!(!log.iter().any(|s| s.body.ends_with(b"=orders")));
        assert_eq!(session.grants_for("fn-role").len(), 2);
        // Deleted by the code since: no longer sent with the role.
        let _ = session.keep(
            iam(
                "Action=DeleteRolePolicy&RoleName=fn-role&PolicyName=lenslet-sqs-SendMessage",
                false,
                5,
            ),
            g,
        );
        let standing = session.grants_for("fn-role");
        assert_eq!(standing.len(), 1);
        assert!(standing[0].body.ends_with(b"orders+carts"));
        // Read under its wire encodings: a gzip'd CreateRole is one too.
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut gz, b"Action=CreateRole&RoleName=fn-role").unwrap();
        let mut created = iam("", false, 6);
        created.body = bytes::Bytes::from(gz.finish().unwrap());
        created
            .headers
            .insert("content-encoding", http::HeaderValue::from_static("gzip"));
        assert_eq!(created.created_role().as_deref(), Some("fn-role"));
    }

    /// A call as its SDK sent it: `uri`, `headers` and `body`.
    fn wire(uri: &str, headers: &[(&'static str, &'static str)], body: &[u8], at_ms: u64) -> Sent {
        let mut map = http::HeaderMap::new();
        for (n, v) in headers {
            map.insert(*n, http::HeaderValue::from_static(v));
        }
        Sent {
            at_ms,
            method: http::Method::POST,
            uri: uri.parse().unwrap(),
            headers: map,
            body: bytes::Bytes::copy_from_slice(body),
            issued: Vec::new(),
            grant: None,
            fix: None,
        }
    }

    #[test]
    fn a_queue_created_over_cbor_is_known_by_its_name() {
        // {"QueueName": "jobs"} in CBOR, as Smithy RPCv2 sends it.
        let mut body = vec![0xa1, 0x69];
        body.extend_from_slice(b"QueueName");
        body.push(0x64);
        body.extend_from_slice(b"jobs");
        let sent = wire(
            "/service/AmazonSQS/operation/CreateQueue",
            &[
                ("smithy-protocol", "rpc-v2-cbor"),
                ("content-type", "application/cbor"),
                (
                    "authorization",
                    "AWS4-HMAC-SHA256 Credential=a/20260101/us-east-1/sqs/aws4_request, SignedHeaders=host, Signature=0",
                ),
            ],
            &body,
            1,
        );
        assert_eq!(sent.created(), Some(ResourceId::new("sqs", None, "jobs")));
    }

    fn timeout_fix(seconds: u64, at_ms: u64) -> Sent {
        let fix = crate::fixes::Fix::Timeout {
            function: "resize".into(),
            seconds,
        };
        let mut sent = Sent::of(&fix.request_for_test(), at_ms);
        sent.fix = Some(fix.resource(None));
        sent
    }

    #[test]
    fn a_fix_made_again_stands_once_and_retires_when_the_code_sets_it() {
        let session = Session::default();
        let g = session.generation();
        let _ = session.keep(timeout_fix(6, 1), g);
        let _ = session.keep(timeout_fix(9, 2), g);
        let overrides = super::overrides(&session.log().unwrap());
        assert_eq!(overrides.len(), 1, "{overrides:?}");
        assert_eq!(
            overrides[0].what,
            OverrideKind::Fix {
                target: ResourceId::new("lambda", None, "resize"),
                setting: "Timeout",
                value: "9".into()
            }
        );
        assert!(overrides[0].snippet().contains("Timeout=9"));
        let update = |body: &'static [u8], at_ms| {
            wire(
                "/2015-03-31/functions/resize/configuration",
                &[
                    ("content-type", "application/json"),
                    (
                        "authorization",
                        "AWS4-HMAC-SHA256 Credential=a/20260101/us-east-1/lambda/aws4_request, SignedHeaders=host, Signature=0",
                    ),
                ],
                body,
                at_ms,
            )
        };
        let mut memory = update(br#"{"MemorySize":256}"#, 3);
        memory.method = http::Method::PUT;
        // Memory is not what the fix set: it stands.
        assert_eq!(session.retire_fixes(&memory), 0);
        let mut timeout = update(br#"{"Timeout":30}"#, 4);
        timeout.method = http::Method::PUT;
        assert_eq!(session.retire_fixes(&timeout), 1);
        let snap = session.snapshot();
        assert!(snap.overrides.is_empty());
        assert_eq!(snap.retired.len(), 1);
        // Said until the next run starts.
        session.start_run("pytest".into());
        assert!(session.snapshot().retired.is_empty());
    }

    #[test]
    fn a_fix_taken_back_leaves_the_rest_of_the_history() {
        let session = Session::default();
        let g = session.generation();
        let _ = session.keep(iam("Action=CreateRole&RoleName=fn-role", false, 1), g);
        let _ = session.keep(timeout_fix(6, 2), g);
        let key = session.snapshot().overrides[0].key.clone();
        let log = session.lock().log_without(&key).unwrap();
        assert_eq!(log.len(), 1);
        assert!(log[0].fix.is_none());
    }

    #[test]
    fn a_run_holds_the_terminals_calls_only() {
        let session = Session::default();
        let run = session.start_run("pytest".into());
        let signed = |key: &str| {
            let mut c = call("sqs", None);
            c.key = Some(key.into());
            c
        };
        session.record(signed(TERMINAL_KEY));
        // Another program, at the same time: not the run's.
        session.record(signed("lenslet"));
        // The terminal assumes a role: its keys are the terminal's too.
        let mut assumed = signed(TERMINAL_KEY);
        assumed.service = "sts".into();
        assumed.operation = "AssumeRole".into();
        assumed.response.body =
            "<Credentials><AccessKeyId>ASIAROLE</AccessKeyId></Credentials>".into();
        session.record(assumed);
        session.record(signed("ASIAROLE"));
        // A key named in an object's or a table's data is only data.
        let mut object = signed(TERMINAL_KEY);
        object.service = "s3".into();
        object.operation = "GetObject".into();
        object.response.body = r#"{"AccessKeyId":"AKIADATA"}"#.into();
        session.record(object);
        session.record(signed("AKIADATA"));
        // No key at all: the command's while it runs when a program sent it
        // (a curl), never a browser or a client that does not say.
        let mut curl = call("s3", None);
        curl.client = Some("curl 8.5.0".into());
        session.record(curl);
        let mut browser = call("s3", None);
        browser.client = Some("Mozilla 5.0".into());
        session.record(browser);
        session.record(call("s3", None));
        let runs: Vec<_> = session.snapshot().calls.iter().map(|c| c.run).collect();
        assert_eq!(
            runs,
            vec![
                Some(run),
                None,
                Some(run),
                Some(run),
                Some(run),
                None,
                Some(run),
                None,
                None
            ]
        );
        // A new account forgets the keys the old one handed out.
        session.fresh();
        session.record(signed("ASIAROLE"));
        assert_eq!(session.snapshot().calls.last().unwrap().run, None);
    }

    #[test]
    fn aws_own_calls_join_the_run_of_their_cause_before_it_is_recorded() {
        let session = Session::default();
        let run = session.start_run("aws lambda invoke".into());
        // The Invoke arrives; inside it the function's call, inside that a
        // delivery: both end, and are recorded, before the Invoke.
        session.arrive(10, Some(TERMINAL_KEY), Some("AWS CLI 2.17.0"));
        session.link(11, 10);
        session.link(12, 11);
        let inner = |id, parent| {
            let mut c = call("dynamodb", None);
            c.id = id;
            c.parent = Some(parent);
            c.internal = true;
            c
        };
        session.record(inner(12, 11));
        session.record(inner(11, 10));
        let mut outer = call("lambda", None);
        outer.id = 10;
        outer.key = Some(TERMINAL_KEY.into());
        session.record(outer);
        let runs: Vec<_> = session.snapshot().calls.iter().map(|c| c.run).collect();
        assert_eq!(runs, vec![Some(run); 3]);
    }

    #[test]
    fn what_changes_the_account_while_it_is_built_again_is_not_lost() {
        let session = Session::default();
        let put = |uri: &str| wire(uri, &[], b"x", now_ms());
        let run = session.start_run("seed".into());
        session.end_run(0);
        assert!(session.keep(put("/shop/before"), 0));
        for basis in [
            Basis::Without("none".into()),
            Basis::Saved(vec![put("/saved/a")]),
        ] {
            let g = session.generation();
            session.begin_rebuild();
            let (log, rebuilding) = session.rebuild(basis).unwrap();
            let later = session.start_run("goes on".into());
            assert!(session.keep(put("/shop/meanwhile"), g));
            // Not until the new one was sent it.
            let mut built = log.clone();
            assert!(!session.rebuilt(&rebuilding, &mut built));
            assert_eq!(built.len(), log.len());
            built.extend(session.meanwhile().unwrap());
            assert!(session.rebuilt(&rebuilding, &mut built));
            let now = session.log().unwrap();
            assert_eq!(now.last().unwrap().uri.path(), "/shop/meanwhile");
            // A call the old one was still answering is to be sent again.
            assert!(!session.keep(put("/shop/late"), g));
            // A command begun meanwhile goes on in the new account.
            session.end_run(0);
            assert!(!session.run(later).unwrap().undone);
            assert!(session.can_rewind(later));
        }
        assert!(session.run(run).unwrap().undone);
        // What raced a new, empty account belongs to the old one.
        let g = session.generation();
        session.fresh();
        assert!(session.keep(put("/shop/late"), g));
        assert!(session.log().unwrap().is_empty());
    }

    #[test]
    fn a_run_says_how_many_calls_came_with_other_keys_meanwhile() {
        let session = Session::default();
        // Before any command, and the terminal's own: not told.
        session.arrive(1, Some("AKIAOWN"), Some("boto3 1.35.0"));
        let run = session.start_run("python seed.py".into());
        session.arrive(2, Some(TERMINAL_KEY), Some("boto3 1.35.0"));
        session.arrive(3, Some("AKIAOWN"), Some("boto3 1.35.0"));
        session.arrive(4, Some("AKIAOWN"), Some("boto3 1.35.0"));
        session.arrive(5, None, Some("Mozilla 5.0"));
        session.end_run(0);
        session.arrive(6, Some("AKIAOWN"), Some("boto3 1.35.0"));
        let run = session.run(run).unwrap();
        assert_eq!(run.own_keys, vec![("AKIAOWN".to_string(), 2)]);
        assert_eq!(run.own_key_calls(), 2);
    }

    #[test]
    fn a_key_first_seen_in_a_run_is_that_runs() {
        let session = Session::default();
        let arrive = |id| {
            session.arrive(id, Some("test"), Some("boto3 1.35.0"));
            session.lock().arriving[&id].0
        };
        let first = session.start_run("pytest".into());
        assert_eq!(arrive(1), Some(first));
        session.end_run(1);
        // Between commands it is nobody's, so in the next one it is not told.
        assert_eq!(arrive(2), None);
        let second = session.start_run("pytest".into());
        assert_eq!(arrive(3), None);
        assert_eq!(session.run(second).unwrap().own_key_calls(), 1);
    }

    #[test]
    fn a_call_goes_to_the_test_it_was_made_in() {
        let session = Session::default();
        let run = session.start_run("pytest".into());
        let arrive = |id| session.arrive(id, Some(TERMINAL_KEY), None);
        let answer = |id| {
            session.record(Call {
                id,
                ..call("ssm", None)
            })
        };
        arrive(1);
        answer(1);
        // The next test's call is here before the mark of the last is heard.
        arrive(2);
        session.printed(b"F");
        answer(2);
        session.printed(b".");
        session.printed(b"\n1 failed, 1 passed in 0.10s\n");
        session.end_run(1);
        let tests = session.run(run).unwrap().tests;
        let of: Vec<_> = session
            .snapshot()
            .calls
            .iter()
            .map(|c| tests.partition_point(|t| t.to <= Some(c.after)))
            .collect();
        assert_eq!((tests.len(), of), (2, vec![0, 1]));
    }

    #[test]
    fn keeps_the_end_of_what_a_run_printed() {
        let session = Session::default();
        session.printed(b"a prompt");
        let id = session.start_run("make".into());
        session.printed(b"\x1b[31mred\x1b[0m  and\tplain\r\n");
        session.printed(b"\x1b]0;title\x07done\r\n");
        session.record(call("s3", None));
        assert_eq!(
            &*session.snapshot().runs[0].printed,
            "red and plain\ndone\n"
        );
        session.printed("é".repeat(200_000).as_bytes());
        session.printed(b"\nthe error");
        session.end_run(1);
        let printed = session.run(id).unwrap().printed;
        assert!(printed.ends_with("the error") && printed.len() < 140_000);
        session.printed(b"a prompt");
        session.start_run("true".into());
        session.end_run(0);
        assert_eq!(&*session.snapshot().runs[1].printed, "");
    }

    #[test]
    fn finds_the_write_a_streams_record_tells_of() {
        let session = Session::default();
        let write = |id, operation: &str, body: &str| {
            let mut c = call("dynamodb", None);
            (c.id, c.operation, c.status) = (id, operation.into(), 200);
            c.request.body = body.into();
            session.record(c);
        };
        write(
            1,
            "PutItem",
            r#"{"TableName":"orders","Item":{"id":{"S":"1"},"n":{"N":"2"}}}"#,
        );
        write(
            2,
            "BatchWriteItem",
            r#"{"RequestItems":{"orders":[{"PutRequest":{"Item":{"id":{"S":"2"}}}}]}}"#,
        );
        write(
            3,
            "GetItem",
            r#"{"TableName":"orders","Key":{"id":{"S":"1"}}}"#,
        );
        let of = |table, id| session.wrote(table, &serde_json::json!({ "id": { "S": id } }));
        assert_eq!(of("orders", "1"), Some(1));
        assert_eq!(of("orders", "2"), Some(2));
        assert_eq!(of("orders", "3"), None);
        assert_eq!(of("carts", "1"), None);
    }

    #[test]
    fn large_bodies_are_kept_only_so_far_and_the_run_says_it_was_cut() {
        let session = Session::default();
        session.lock().max_call_bytes = Some(1024 * 1024);
        let run = session.start_run("pytest".into());
        for _ in 0..100 {
            let mut c = call("s3", None);
            c.key = Some(TERMINAL_KEY.into());
            c.request.body = "x".repeat(100 * 1024);
            session.record(c);
        }
        let snap = session.snapshot();
        let held: usize = snap.calls.iter().map(|c| c.request.body.len()).sum();
        assert!(held <= 1024 * 1024, "{held} bytes held");
        assert!(snap.calls.len() >= 8, "{} calls", snap.calls.len());
        assert_eq!(snap.calls.last().unwrap().seq, 99);
        assert_eq!(snap.stats.all.calls, snap.calls.len());
        assert!(session.run(run).unwrap().cut);
        // One call larger than all of it is still kept: it is the latest.
        let mut c = call("s3", None);
        c.request.body = "x".repeat(2 * 1024 * 1024);
        session.record(c);
        assert_eq!(session.snapshot().calls.len(), 1);
    }

    #[test]
    fn a_fix_in_one_region_leaves_the_same_name_in_another_alone() {
        let session = Session::default();
        let g = session.generation();
        let fix = crate::fixes::Fix::Timeout {
            function: "resize".into(),
            seconds: 30,
        };
        for region in ["us-east-1", "eu-west-1"] {
            let mut sent = Sent::of(&fix.request_in_for_test(region), 1);
            sent.fix = Some(fix.resource(Some(region)));
            let _ = session.keep(sent, g);
        }
        let snap = session.snapshot();
        assert_eq!(snap.overrides.len(), 2, "{:?}", snap.overrides);
        assert!(snap.overrides.iter().any(|o| {
            o.snippet()
                .starts_with("boto3.client(\"lambda\", region_name=\"eu-west-1\")")
        }));
        // The code raises the one in Ireland: only that fix retires.
        let mut update = wire(
            "/2015-03-31/functions/resize/configuration",
            &[(
                "authorization",
                "AWS4-HMAC-SHA256 Credential=a/20260101/eu-west-1/lambda/aws4_request, SignedHeaders=host, Signature=0",
            )],
            br#"{"Timeout":60}"#,
            2,
        );
        update.method = http::Method::PUT;
        assert_eq!(session.retire_fixes(&update), 1);
        assert_eq!(
            session
                .fixes_for(&ResourceId::new("lambda", None, "resize"))
                .len(),
            1
        );
        assert!(
            session
                .fixes_for(&ResourceId::new("lambda", Some("eu-west-1"), "resize"))
                .is_empty()
        );
    }

    #[test]
    fn each_round_of_a_watching_runner_is_a_run() {
        const RED: &[u8] =
            b"Tests  1 failed (1)\n FAIL  Tests failed. Watching for file changes...\n";
        const GREEN: &[u8] =
            b" RERUN  a.test.ts x1\nTests  1 passed (1)\n PASS  Waiting for file changes...\n";
        let session = Session::default();
        let made = |id: u64| {
            session.arrive(id, Some(TERMINAL_KEY), None);
            session.record(Call {
                id,
                ..call("sqs", None)
            });
        };
        let one = session.start_run("vitest".into());
        made(1);
        session.printed(RED);
        let snap = session.snapshot();
        assert_eq!((snap.runs[0].exit, snap.runs[0].round), (Some(1), true));
        // What is typed now goes to the runner.
        assert!(snap.waits() && !snap.can_rewind(one) && !session.can_rewind(one));
        session.printed(GREEN);
        made(2);
        session.end_run(130);
        let snap = session.snapshot();
        let told: Vec<_> = snap.runs.iter().map(|r| (&*r.command, r.exit)).collect();
        assert_eq!(told, [("vitest", Some(1)), ("vitest", Some(0))]);
        assert_eq!(snap.calls[0].run, Some(one));
        assert_eq!(snap.calls[1].run, Some(snap.runs[1].id));
        assert!(!snap.runs[1].printed.contains("failed"));
        assert!(!snap.waits() && snap.can_rewind(one));
        // Changed again before it was through: that round says nothing.
        session.start_run("vitest".into());
        session.printed(b"RERUN  a.test.ts x1\n");
        assert_eq!(session.snapshot().runs[2].exit, Some(130));
    }

    #[test]
    fn a_run_left_open_ends_when_the_next_starts() {
        let session = Session::default();
        let one = session.start_run("exit".into());
        session.start_run("ls".into());
        let run = session.run(one).unwrap();
        assert_eq!(run.exit, Some(-1));
        assert!(run.ended_ms.is_some());
    }

    fn call(service: &str, resource: Option<&str>) -> Call {
        Call {
            seq: 0,
            id: 0,
            parent: None,
            internal: false,
            run: None,
            generation: 0,
            at_ms: 0,
            service: service.into(),
            operation: "Op".into(),
            method: "POST".into(),
            path: "/".into(),
            status: 200,
            ms: 1,
            region: None,
            target: None,
            failure: None,
            unsupported: false,
            access: resource
                .map(|r| vec![Access::new(format!("{service}:Op"), r)])
                .unwrap_or_default(),
            exact: vec![],
            client: None,
            attempt: None,
            max_attempts: None,
            invocation: None,
            key: None,
            request_id: None,
            request: Exchange::default(),
            response: Exchange::default(),
            function: None,
            undelivered: None,
            after: 0,
            more: false,
        }
    }

    #[test]
    fn a_failure_found_after_its_run_ended_is_told_once() {
        let session = Session::default();
        session.start_run("pytest".into());
        let mut invoke = call("lambda", None);
        invoke.key = Some(TERMINAL_KEY.into());
        session.record(invoke.clone());
        session.record(invoke);
        let failure = || Failure {
            code: "ValueError".into(),
            message: None,
            hint: None,
        };
        // While the run goes on, its own summary says so.
        session.fail(0, failure());
        session.end_run(0);
        // After it ended: told.
        session.fail(1, failure());
        assert_eq!(session.take_late(), vec![1]);
        assert!(session.take_late().is_empty());
        // Failed already: not again.
        session.fail(1, failure());
        assert!(session.take_late().is_empty());
    }

    #[test]
    fn non_iam_body_containing_delete_role_policy_never_cancels_a_grant() {
        let session = Session::default();
        let g = session.generation();
        let mut grant = wire(
            "/",
            &[],
            b"Action=PutRolePolicy&Version=2010-05-08&RoleName=worker&PolicyName=lenslet-grant&PolicyDocument=%7B%22Statement%22%3A%5B%7B%22Effect%22%3A%22Allow%22%2C%22Action%22%3A%22s3%3AGetObject%22%2C%22Resource%22%3A%22*%22%7D%5D%7D",
            10,
        );
        grant.grant = Some("worker".into());
        let _ = session.keep(grant, g);
        assert_eq!(session.snapshot().overrides.len(), 1);

        // An S3 PutObject whose payload happens to contain IAM form text.
        let mut s3 = wire(
            "/bucket/notes.txt",
            &[(
                "authorization",
                "AWS4-HMAC-SHA256 Credential=k/20260101/us-east-1/s3/aws4_request, SignedHeaders=host, Signature=0",
            )],
            b"Action=DeleteRolePolicy&RoleName=worker&PolicyName=lenslet-grant",
            20,
        );
        s3.method = http::Method::PUT;
        let _ = session.keep(s3, g);
        assert_eq!(session.snapshot().overrides.len(), 1);
    }

    #[test]
    fn fix_retirement_uses_structured_fields_and_create_satisfaction() {
        let session = Session::default();
        let g = session.generation();
        let _ = session.keep(timeout_fix(30, 10), g);
        assert_eq!(session.snapshot().overrides.len(), 1);

        let lambda_headers = [
            ("content-type", "application/json"),
            (
                "authorization",
                "AWS4-HMAC-SHA256 Credential=k/20260101/us-east-1/lambda/aws4_request, SignedHeaders=host, Signature=0",
            ),
        ];

        // Updating Description with the word "Timeout" must not retire the fix.
        let mut desc_only = wire(
            "/2015-03-31/functions/resize/configuration",
            &lambda_headers,
            br#"{"Description":"Raised Timeout in docs"}"#,
            20,
        );
        desc_only.method = http::Method::PUT;
        assert_eq!(session.retire_fixes(&desc_only), 0);
        assert_eq!(session.snapshot().overrides.len(), 1);

        // Re-running an unfixed CreateFunction(Timeout=1) keeps the fix standing.
        let unfixed_create = wire(
            "/2015-03-31/functions",
            &lambda_headers,
            br#"{"FunctionName":"resize","Timeout":1}"#,
            30,
        );
        assert_eq!(session.retire_fixes(&unfixed_create), 0);
        assert_eq!(session.snapshot().overrides.len(), 1);

        // Once CreateFunction itself sets Timeout >= 30, Lenslet's fix retires.
        let fixed_create = wire(
            "/2015-03-31/functions",
            &lambda_headers,
            br#"{"FunctionName":"resize","Timeout":30}"#,
            40,
        );
        assert_eq!(session.retire_fixes(&fixed_create), 1);
        assert!(session.snapshot().overrides.is_empty());
        assert_eq!(session.snapshot().retired.len(), 1);
    }

    #[test]
    fn rewind_log_does_not_resurrect_a_deleted_grant() {
        let session = Session::default();
        let g = session.generation();
        let run = session.start_run("pytest".into());
        let started_ms = session.run(run).unwrap().started_ms;
        session.end_run(0);
        let mut grant = wire(
            "/",
            &[],
            b"Action=PutRolePolicy&Version=2010-05-08&RoleName=worker&PolicyName=lenslet-grant&PolicyDocument=%7B%22Statement%22%3A%5B%7B%22Effect%22%3A%22Allow%22%2C%22Action%22%3A%22s3%3AGetObject%22%2C%22Resource%22%3A%22*%22%7D%5D%7D",
            started_ms + 200,
        );
        grant.grant = Some("worker".into());
        let _ = session.keep(grant, g);
        let _ = session.keep(
            wire(
                "/",
                &[],
                b"Action=DeleteRolePolicy&Version=2010-05-08&RoleName=worker&PolicyName=lenslet-grant",
                started_ms + 300,
            ),
            g,
        );
        assert!(session.snapshot().overrides.is_empty());
        let replay = session.lock().log_before(run).unwrap();
        assert!(
            replay.is_empty(),
            "deleted grant must not resurrect on rewind"
        );
    }

    #[test]
    fn touches_matches_dimensioned_metrics_and_qualified_lambda_targets() {
        let mut cw = call("monitoring", None);
        cw.target = Some("MyApp/Orders".into());
        let id = |service: &str, name: &str| ResourceId::new(service, None, name);
        assert!(cw.touches(&id("monitoring", "MyApp/Orders · env=prod")));
        assert!(!cw.touches(&id("monitoring", "MyApp/Order · env=prod")));

        let mut fn_call = call("lambda", None);
        fn_call.target = Some("fn/resize:prod".into());
        assert!(fn_call.touches(&id("lambda", "resize")));
        assert!(!fn_call.touches(&id("lambda", "res")));
    }

    #[test]
    fn memory_and_timeout_fixes_stand_and_retire_independently() {
        let session = Session::default();
        let g = session.generation();
        let _ = session.keep(timeout_fix(30, 10), g);
        let mem_fix = crate::fixes::Fix::Memory {
            function: "resize".into(),
            memory_mb: 512,
        };
        let mut mem_sent = Sent::of(&mem_fix.request_for_test(), 15);
        mem_sent.fix = Some(mem_fix.resource(None));
        let _ = session.keep(mem_sent, g);
        let snap = session.snapshot();
        assert_eq!(snap.overrides.len(), 2);
        assert!(
            snap.overrides
                .iter()
                .any(|o| o.snippet().contains("MemorySize=512"))
        );

        let lambda_headers = [
            ("content-type", "application/json"),
            (
                "authorization",
                "AWS4-HMAC-SHA256 Credential=k/20260101/us-east-1/lambda/aws4_request, SignedHeaders=host, Signature=0",
            ),
        ];
        // Updating MemorySize retires only the memory fix; Timeout stands.
        let mut update_mem = wire(
            "/2015-03-31/functions/resize/configuration",
            &lambda_headers,
            br#"{"MemorySize":512}"#,
            25,
        );
        update_mem.method = http::Method::PUT;
        assert_eq!(session.retire_fixes(&update_mem), 1);
        let snap = session.snapshot();
        assert_eq!(snap.overrides.len(), 1);
        assert!(snap.overrides[0].snippet().contains("Timeout=30"));
    }

    #[test]
    fn tracks_active_regions_and_tells_their_resources_apart() {
        let session = Session::default();
        assert_eq!(session.regions(), vec!["us-east-1".to_string()]);
        let mut tokyo = call("dynamodb", None);
        tokyo.region = Some("ap-northeast-1".into());
        tokyo.target = Some("table/orders".into());
        let orders = |region| ResourceId::new("dynamodb", region, "orders");
        assert!(tokyo.touches(&orders(Some("ap-northeast-1"))));
        assert!(!tokyo.touches(&orders(Some("eu-west-1"))));
        // Nor is it the default Region's table of that name.
        assert!(!tokyo.touches(&orders(None)));
        session.record(tokyo);
        assert_eq!(
            session.regions(),
            vec!["us-east-1".to_string(), "ap-northeast-1".to_string()]
        );
        session.fresh();
        assert_eq!(session.regions(), vec!["us-east-1".to_string()]);
    }

    #[test]
    fn external_runs_are_isolated_and_calls_version_ignores_resource_ticks() {
        let session = Session::default();
        let term = session.start_run("pytest".into());
        let (ext_id, ext_key) = session.start_external_run("pytest ext".into(), None, 1, false);

        let mut ext_call = call("sqs", None);
        ext_call.key = Some(ext_key);
        ext_call.operation = "CreateQueue".into();
        session.record(ext_call);

        // External default key ("lenslet") is not hijacked into the terminal run.
        let mut other_call = call("s3", None);
        other_call.key = Some(EXTERNAL_KEY.into());
        session.record(other_call);

        assert!(session.end_external_run(ext_id, 0, "ok".into()));
        session.end_run(0);

        let snap = session.snapshot();
        assert_eq!(snap.calls.len(), 2);
        assert_eq!(snap.calls[0].run, Some(ext_id));
        assert_ne!(snap.calls[1].run, Some(term));
        assert_ne!(snap.calls[1].run, Some(ext_id));

        // set_resources bumps version but NOT calls_version.
        let v_before = snap.version;
        let cv_before = snap.calls_version;
        session.set_resources(vec![Group {
            service: "sqs",
            items: vec![Resource {
                name: "q".into(),
                id: "q".into(),
                ..Default::default()
            }],
        }]);
        let snap2 = session.snapshot();
        assert!(snap2.version > v_before);
        assert_eq!(snap2.calls_version, cv_before);
    }
}
