//! A recorded call as something to paste: an AWS CLI command, a curl command,
//! or a boto3 call. The CLI and boto3 forms come from the operation's input,
//! read back from the request: the body of the JSON and CBOR protocols, the
//! form of the Query protocol, and the path, query and headers (and body) of
//! S3's and Lambda's REST APIs.

use lenslet_core::wire;
use serde_json::{Map, Value};

use crate::session::Call;

/// The AWS CLI's name for a service, by signing name.
fn cli_service(service: &str) -> &str {
    match service {
        "states" => "stepfunctions",
        "s3" => "s3api",
        "monitoring" => "cloudwatch",
        "email" => "ses",
        other => other,
    }
}

/// The AWS CLI's name for a call's service: DynamoDB Streams signs as
/// DynamoDB, and is told by its operations.
fn cli_service_of(call: &Call) -> &str {
    if call.service == "dynamodb"
        && matches!(
            call.operation.as_str(),
            "ListStreams" | "DescribeStream" | "GetShardIterator" | "GetRecords"
        )
    {
        return "dynamodbstreams";
    }
    cli_service(&call.service)
}

/// Format a string as a valid Python double-quoted string literal.
fn py_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x00'..='\x1f' | '\x7f' => {
                out.push_str(&format!("\\x{:02x}", c as u32));
            }
            c if c.is_control() => {
                let code = c as u32;
                if code <= 0xffff {
                    out.push_str(&format!("\\u{code:04x}"));
                } else {
                    out.push_str(&format!("\\U{code:08x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `boto3.client("lambda")`, naming its Region when that is not the default.
pub fn boto3_client(service: &str, region: Option<&str>) -> String {
    let service = py_string(service);
    match other_region(region) {
        Some(region) => format!("boto3.client({service}, region_name={})", py_string(region)),
        None => format!("boto3.client({service})"),
    }
}

/// The Region, unless it is the one the terminal's variables say already.
fn other_region(region: Option<&str>) -> Option<&str> {
    region.filter(|r| *r != crate::engine::REGION)
}

/// Whether the field `name` of an input to `service` is bytes, which JSON
/// writes in base64 (as boto3 does by itself, given bytes).
fn is_blob(service: &str, parent: &str, name: &str) -> bool {
    match service {
        // An attribute's value (`{"B": "aGk="}`), not a name mapped to one.
        "dynamodb" => name == "B" && parent != "ExpressionAttributeNames",
        "kinesis" | "firehose" => name == "Data",
        "kms" => matches!(
            name,
            "Plaintext"
                | "CiphertextBlob"
                | "Message"
                | "Signature"
                | "Mac"
                | "EncryptedKeyMaterial"
                | "ImportToken"
                | "PublicKey"
        ),
        "secretsmanager" => name == "SecretBinary",
        "lambda" => name == "ZipFile",
        "sqs" | "sns" => name == "BinaryValue",
        "ses" | "sesv2" => name == "Data" && matches!(parent, "Raw" | "RawMessage"),
        _ => false,
    }
}

/// Render a JSON value directly as a Python literal, turning known base64
/// blob fields into `base64.b64decode(...)` structurally (never via string
/// sentinel replacement).
fn render_python(
    service: &str,
    parent: &str,
    name: &str,
    value: &Value,
    indent: usize,
    has_bytes: &mut bool,
    out: &mut String,
) {
    match value {
        Value::Null => out.push_str("None"),
        Value::Bool(true) => out.push_str("True"),
        Value::Bool(false) => out.push_str("False"),
        Value::Number(n) => out.push_str(&n.to_string()),
        Value::String(text) if is_blob(service, parent, name) => {
            *has_bytes = true;
            out.push_str("base64.b64decode(");
            out.push_str(&py_string(text));
            out.push(')');
        }
        Value::String(text) => out.push_str(&py_string(text)),
        Value::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            let item_name = if service == "dynamodb" && name == "BS" {
                "B"
            } else {
                name
            };
            out.push_str("[\n");
            let next = indent + 2;
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(",\n");
                }
                for _ in 0..next {
                    out.push(' ');
                }
                render_python(service, parent, item_name, item, next, has_bytes, out);
            }
            out.push('\n');
            for _ in 0..indent {
                out.push(' ');
            }
            out.push(']');
        }
        Value::Object(fields) => {
            if fields.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push_str("{\n");
            let next = indent + 2;
            for (i, (field, val)) in fields.iter().enumerate() {
                if i > 0 {
                    out.push_str(",\n");
                }
                for _ in 0..next {
                    out.push(' ');
                }
                out.push_str(&py_string(field));
                out.push_str(": ");
                render_python(service, name, field, val, next, has_bytes, out);
            }
            out.push('\n');
            for _ in 0..indent {
                out.push(' ');
            }
            out.push('}');
        }
    }
}

/// The request's header `name`.
fn header<'a>(call: &'a Call, name: &str) -> Option<&'a str> {
    call.request
        .headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

/// The protocols whose body is the operation's input: AWS JSON and Smithy
/// RPCv2 CBOR (its body shown decoded, as JSON).
fn json_protocol(call: &Call) -> bool {
    header(call, "x-amz-target").is_some()
        || header(call, "smithy-protocol").is_some()
        || call
            .request
            .content_type
            .as_deref()
            .is_some_and(|t| t.contains("cbor"))
}

fn query_protocol(call: &Call) -> bool {
    call.request
        .content_type
        .as_deref()
        .is_some_and(|t| t.starts_with("application/x-www-form-urlencoded"))
        || call.request.body.starts_with("Action=")
}

/// What a call asked for, as the operation's input.
struct Input {
    params: Map<String, Value>,
    /// A blob parameter's text: S3's `Body`, Lambda's `Payload`.
    blob: Option<(&'static str, String)>,
    /// The file the CLI writes the answer to (`get-object`, `invoke`).
    outfile: Option<String>,
}

impl Input {
    fn of(params: Map<String, Value>) -> Self {
        Input {
            params,
            blob: None,
            outfile: None,
        }
    }
}

/// The input of a call made over the Query, S3 or Lambda REST protocols.
fn input(call: &Call) -> Option<Input> {
    if !call.request.complete {
        // Its body is data, or only part of it is kept.
        return None;
    }
    match call.service.as_str() {
        "s3" => s3_input(call),
        "lambda" => lambda_input(call),
        _ if query_protocol(call) => Some(Input::of(form_input(&call.service, &call.request.body))),
        _ => None,
    }
}

/// A Query form as the input it encodes: `Tags.member.1.Key=k` is
/// `{"Tags": [{"Key": "k"}]}`, `Attributes.entry.1.key=a&…value=b` is
/// `{"Attributes": {"a": "b"}}`.
fn form_input(service: &str, body: &str) -> Map<String, Value> {
    #[derive(Default)]
    struct Node {
        leaf: Option<String>,
        children: std::collections::BTreeMap<String, Node>,
    }
    fn value(service: &str, parent: &str, name: &str, node: Node) -> Value {
        if node.children.is_empty() {
            return scalar_in(service, parent, name, node.leaf.unwrap_or_default());
        }
        let mut children = node.children;
        // `member` wraps a list's items, `entry` a map's.
        let mut wrapper = None;
        for kind in ["member", "entry"] {
            if children.len() == 1
                && let Some(inner) = children.remove(kind)
            {
                children = inner.children;
                wrapper = Some(kind);
            }
        }
        let numbered = !children.is_empty() && children.keys().all(|k| k.parse::<u32>().is_ok());
        if !numbered {
            return Value::Object(
                children
                    .into_iter()
                    .map(|(k, v)| (k.clone(), value(service, name, &k, v)))
                    .collect(),
            );
        }
        let mut items: Vec<(u32, Node)> = children
            .into_iter()
            .map(|(k, v)| (k.parse().unwrap_or_default(), v))
            .collect();
        items.sort_by_key(|(i, _)| *i);
        // A map's entries: `entry.N.key`/`value`, or a flattened map's
        // `Name`/`Value` pairs (SQS's `Attribute.N.Name`).
        let pair = |n: &Node, key: &str| {
            n.children.len() == 2
                && n.children.keys().any(|c| c.eq_ignore_ascii_case(key))
                && n.children.keys().any(|c| c.eq_ignore_ascii_case("value"))
        };
        let map = match wrapper {
            Some("entry") => items.iter().all(|(_, n)| pair(n, "key") || pair(n, "Name")),
            Some(_) => false,
            None => items.iter().all(|(_, n)| pair(n, "Name")),
        };
        if !items.is_empty() && map {
            return Value::Object(
                items
                    .into_iter()
                    .map(|(_, n)| {
                        let mut key = String::new();
                        let mut val = Value::Null;
                        for (k, v) in n.children {
                            if k.eq_ignore_ascii_case("value") {
                                val = value(service, name, &k, v);
                            } else {
                                key = v.leaf.unwrap_or_default();
                            }
                        }
                        (key, val)
                    })
                    .collect(),
            );
        }
        Value::Array(
            items
                .into_iter()
                .map(|(_, n)| value(service, name, name, n))
                .collect(),
        )
    }
    let mut root = Node::default();
    for pair in body.split('&') {
        let Some((key, raw)) = pair.split_once('=') else {
            continue;
        };
        let key = wire::percent_decode_query(key);
        if key == "Action" || key == "Version" {
            continue;
        }
        let mut node = &mut root;
        for part in key.split('.') {
            node = node.children.entry(part.to_string()).or_default();
        }
        node.leaf = Some(wire::percent_decode_query(raw));
    }
    root.children
        .into_iter()
        .map(|(k, v)| (k.clone(), value(service, "", &k, v)))
        .collect()
}

/// A form value as its type: `true`, and a count (`MaxItems=100`) as a
/// number; anything else stays text.
fn scalar_in(service: &str, parent: &str, name: &str, text: String) -> Value {
    let string_container = matches!(parent, "Dimensions" | "Tags" | "Attribute" | "Attributes");
    if !string_container && (text == "true" || text == "false") {
        return Value::Bool(text == "true");
    }
    let counted = !string_container
        && (name.starts_with("Max")
            || [
                "Seconds", "Size", "Count", "Limit", "Items", "Days", "Number",
            ]
            .iter()
            .any(|s| name.ends_with(s)));
    match text.parse::<u64>() {
        Ok(n) if counted && (text == "0" || !text.starts_with('0')) => Value::from(n),
        _ => measured(service, parent, name, text),
    }
}

/// CloudWatch's numbers: a period, a number of evaluation periods, a
/// threshold or a metric's value (`MetricData.member.1.Value=3.5`) is a
/// number to boto3, never a dimension or tag value.
fn measured(service: &str, parent: &str, name: &str, text: String) -> Value {
    let numeric = service == "monitoring"
        && (matches!(
            name,
            "Period"
                | "EvaluationPeriods"
                | "DatapointsToAlarm"
                | "Threshold"
                | "StorageResolution"
                | "Sum"
                | "Minimum"
                | "Maximum"
                | "SampleCount"
        ) || (matches!(name, "Value" | "Values" | "Counts") && parent == "MetricData"));
    let leading_zero = text.starts_with('0') && text.len() > 1 && !text.starts_with("0.");
    match text.parse::<f64>() {
        Ok(n) if numeric && n.is_finite() && !leading_zero => {
            if n.fract() == 0.0 && n.abs() < 1e15 {
                Value::from(n as i64)
            } else {
                serde_json::Number::from_f64(n).map_or(Value::String(text), Value::Number)
            }
        }
        _ => Value::String(text),
    }
}

/// S3's REST input: the bucket and key from the host or path, the query's
/// parameters, the headers that carry input, and the object's body.
fn s3_input(call: &Call) -> Option<Input> {
    let (path, query) = call.path.split_once('?').unwrap_or((&call.path, ""));
    let path = path.strip_prefix('/').unwrap_or(path);
    let host = header(call, "host").unwrap_or_default();
    let (bucket, key) = match wire::s3_host_bucket(host) {
        Some(bucket) => (bucket.to_string(), wire::percent_decode_path(path)),
        None => match path.split_once('/') {
            Some((b, k)) => (wire::percent_decode_path(b), wire::percent_decode_path(k)),
            None => (wire::percent_decode_path(path), String::new()),
        },
    };
    let mut params = Map::new();
    if !bucket.is_empty() {
        params.insert("Bucket".into(), bucket.into());
    }
    if !key.is_empty() {
        params.insert("Key".into(), key.clone().into());
    }
    const QUERY: &[(&str, &str)] = &[
        ("prefix", "Prefix"),
        ("delimiter", "Delimiter"),
        ("max-keys", "MaxKeys"),
        ("continuation-token", "ContinuationToken"),
        ("start-after", "StartAfter"),
        ("marker", "Marker"),
        ("encoding-type", "EncodingType"),
        ("fetch-owner", "FetchOwner"),
        ("uploadId", "UploadId"),
        ("partNumber", "PartNumber"),
        ("versionId", "VersionId"),
        ("max-uploads", "MaxUploads"),
        ("max-parts", "MaxParts"),
        ("key-marker", "KeyMarker"),
        ("upload-id-marker", "UploadIdMarker"),
        ("version-id-marker", "VersionIdMarker"),
        ("part-number-marker", "PartNumberMarker"),
    ];
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (name, raw) = pair.split_once('=').unwrap_or((pair, ""));
        if let Some((_, param)) = QUERY.iter().find(|(q, _)| *q == name) {
            params.insert(
                param.to_string(),
                scalar_in("s3", "", param, wire::percent_decode_query(raw)),
            );
        }
    }
    const HEADERS: &[(&str, &str)] = &[
        ("content-type", "ContentType"),
        ("cache-control", "CacheControl"),
        ("content-disposition", "ContentDisposition"),
        ("content-language", "ContentLanguage"),
        ("x-amz-copy-source", "CopySource"),
        ("x-amz-storage-class", "StorageClass"),
        ("x-amz-server-side-encryption", "ServerSideEncryption"),
        ("x-amz-tagging", "Tagging"),
        ("x-amz-acl", "ACL"),
        ("range", "Range"),
    ];
    let uploads = matches!(
        call.operation.as_str(),
        "PutObject" | "CopyObject" | "CreateMultipartUpload"
    );
    let mut metadata = Map::new();
    for (name, value) in &call.request.headers {
        let name = name.to_ascii_lowercase();
        if let Some(meta) = name.strip_prefix("x-amz-meta-") {
            metadata.insert(meta.to_string(), value.clone().into());
        } else if let Some((_, param)) = HEADERS.iter().find(|(h, _)| *h == name)
            && (uploads || !matches!(*param, "ContentType" | "CacheControl"))
        {
            params.insert(param.to_string(), value.clone().into());
        }
    }
    if !metadata.is_empty() {
        params.insert("Metadata".into(), metadata.into());
    }
    let mut input = Input::of(params);
    let body = &call.request.body;
    match call.operation.as_str() {
        "PutObject" | "UploadPart" if !body.is_empty() => {
            input.blob = Some(("Body", body.clone()));
        }
        "PutBucketPolicy" => {
            input.params.insert("Policy".into(), body.clone().into());
        }
        "GetObject" => {
            let file = key.rsplit('/').next().filter(|f| !f.is_empty());
            input.outfile = Some(file.unwrap_or("object").to_string());
        }
        // Input S3 takes as an XML document is not read back.
        _ if !body.is_empty() => return None,
        _ => {}
    }
    Some(input)
}

/// Lambda's REST input: the function (alias, mapping, statement) the path
/// names, its query, and the JSON body; `Invoke`'s body is its payload.
fn lambda_input(call: &Call) -> Option<Input> {
    let (path, query) = call.path.split_once('?').unwrap_or((&call.path, ""));
    let segments: Vec<String> = path
        .split('/')
        .filter(|s| !s.is_empty())
        .skip(1)
        .map(wire::percent_decode_path)
        .collect();
    let segments: Vec<&str> = segments.iter().map(String::as_str).collect();
    let mut params = Map::new();
    let mut put = |name: &str, value: &str| {
        params.insert(name.to_string(), value.into());
    };
    match segments.as_slice() {
        ["functions", name, rest @ ..] => {
            put("FunctionName", name);
            match rest {
                ["aliases", alias] => put("Name", alias),
                ["policy", sid] => put("StatementId", sid),
                _ => {}
            }
        }
        ["event-source-mappings", uuid] => put("UUID", uuid),
        ["tags", arn] => put("Resource", arn),
        _ => {}
    }
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (name, raw) = pair.split_once('=').unwrap_or((pair, ""));
        if let Some(param) = [
            "Qualifier",
            "Marker",
            "MaxItems",
            "FunctionVersion",
            "EventSourceArn",
        ]
        .iter()
        .find(|p| **p == name)
        {
            params.insert(
                param.to_string(),
                scalar_in("lambda", "", param, wire::percent_decode_query(raw)),
            );
        }
    }
    let body = &call.request.body;
    if call.operation == "Invoke" {
        for (name, param) in [
            ("x-amz-invocation-type", "InvocationType"),
            ("x-amz-log-type", "LogType"),
            ("x-amz-client-context", "ClientContext"),
        ] {
            if let Some(value) = header(call, name) {
                params.insert(param.into(), value.into());
            }
        }
        let mut input = Input::of(params);
        if !body.is_empty() {
            input.blob = Some(("Payload", body.clone()));
        }
        input.outfile = Some("response.json".into());
        return Some(input);
    }
    if !body.trim().is_empty() {
        let Value::Object(fields) = serde_json::from_str(body).ok()? else {
            return None;
        };
        params.extend(fields);
    }
    Some(Input::of(params))
}

/// `PutItem` as the CLI writes it: `put-item`.
pub fn kebab(operation: &str) -> String {
    let mut out = String::new();
    let chars: Vec<char> = operation.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        if c.is_uppercase() && i > 0 {
            let prev_lower = chars[i - 1].is_lowercase() || chars[i - 1].is_ascii_digit();
            let next_lower = chars.get(i + 1).is_some_and(|n| n.is_lowercase());
            if prev_lower || (next_lower && chars[i - 1].is_uppercase()) {
                out.push('-');
            }
        }
        out.extend(c.to_lowercase());
    }
    out
}

/// `PutItem` as boto3 writes it: `put_item`.
pub fn snake(operation: &str) -> String {
    kebab(operation).replace('-', "_")
}

/// Shell single-quoting.
fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r#"'\''"#))
}

/// Whether `token` is a safe CLI identifier (ASCII letters, digits, hyphens).
fn is_cli_token(token: &str) -> bool {
    !token.is_empty()
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// Whether `name` is a valid Python identifier.
fn is_py_ident(name: &str) -> bool {
    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Whether a `Host` header value refers to plain loopback (`localhost`,
/// `127.0.0.1`, `[::1]`) rather than a virtual-hosted bucket or API host.
fn is_plain_loopback_host(host: &str) -> bool {
    let name = if let Some(rest) = host.strip_prefix('[') {
        rest.split_once(']').map_or(host, |(h, _)| h)
    } else {
        host.split_once(':').map_or(host, |(h, _)| h)
    };
    name.eq_ignore_ascii_case("localhost") || name == "127.0.0.1" || name == "::1"
}

/// The call as an AWS CLI command.
pub fn aws_cli(call: &Call) -> Option<String> {
    let service = cli_service_of(call);
    let operation = kebab(&call.operation);
    if !is_cli_token(service) || !is_cli_token(&operation) {
        return None;
    }
    let mut command = format!("aws {service} {operation}");
    if let Some(region) = other_region(call.region.as_deref()) {
        command.push_str(&format!(" --region {}", quote(region)));
    }
    if json_protocol(call) {
        if !call.request.complete {
            return None;
        }
        let body = compact(&call.request.body)?;
        if body != "{}" {
            command.push_str(&format!(" --cli-input-json {}", quote(&body)));
        }
        return Some(command);
    }
    let input = input(call)?;
    for (name, value) in &input.params {
        let flag = kebab(name);
        if !is_cli_token(&flag) {
            return None;
        }
        match value {
            Value::Bool(true) => command.push_str(&format!(" --{flag}")),
            Value::Bool(false) => command.push_str(&format!(" --no-{flag}")),
            Value::String(text) => command.push_str(&format!(" --{flag} {}", quote(text))),
            Value::Number(n) => command.push_str(&format!(" --{flag} {n}")),
            other => command.push_str(&format!(" --{flag} {}", quote(&other.to_string()))),
        }
    }
    match &input.blob {
        // The CLI reads an object's body from a file: the one it came from.
        Some(("Body", _)) => {
            let key = input.params.get("Key").and_then(Value::as_str);
            let file = key
                .and_then(|k| k.rsplit('/').next())
                .filter(|f| !f.is_empty())
                .unwrap_or("body");
            command.push_str(&format!(" --body {}", quote(file)));
        }
        Some((_, payload)) => command.push_str(&format!(
            " --cli-binary-format raw-in-base64-out --payload {}",
            quote(payload)
        )),
        None => {}
    }
    if let Some(file) = &input.outfile {
        command.push_str(&format!(" {}", quote(file)));
    }
    Some(command)
}

/// The call as boto3.
pub fn boto3(call: &Call) -> Option<String> {
    let mut blob = None;
    let mut params = if json_protocol(call) {
        if !call.request.complete {
            return None;
        }
        match serde_json::from_str(&call.request.body).ok()? {
            Value::Object(params) => params,
            _ => return None,
        }
    } else {
        let input = input(call)?;
        blob = input.blob;
        input.params
    };
    params.retain(|_, v| !v.is_null() || json_protocol(call));
    let method = snake(&call.operation);
    if !is_py_ident(&method) {
        return None;
    }
    // An object's or a payload's text, which is what it says.
    if let Some((name, text)) = blob {
        params.insert(name.into(), text.into());
    }
    let client = boto3_client(
        &cli_service_of(call).replace("s3api", "s3"),
        call.region.as_deref(),
    );
    if params.is_empty() {
        return Some(format!("{client}.{method}()"));
    }
    let mut out = String::new();
    let mut bytes = false;
    render_python(
        &call.service,
        "",
        "",
        &Value::Object(params),
        0,
        &mut bytes,
        &mut out,
    );
    let import = if bytes { "import base64\n\n" } else { "" };
    Some(format!("{import}{client}.{method}(**{out})"))
}

/// The exact request, replayable with curl: a body that is not text (binary,
/// CBOR, framed or compressed) goes as its bytes, never as what the window
/// shows for it.
pub fn curl(call: &Call, endpoint: &str) -> String {
    // `-X HEAD` waits for the body its answer never has.
    let method = match call.method.as_str() {
        "HEAD" => "--head".to_string(),
        m if !m.is_empty() && m.bytes().all(|b| b.is_ascii_uppercase() || b == b'-') => {
            format!("-X {m}")
        }
        m => format!("-X {}", quote(m)),
    };
    let mut command = format!(
        "curl -sS -g {method} {}",
        quote(&format!("{endpoint}{}", call.path))
    );
    const SKIP: &[&str] = &[
        "content-length",
        "connection",
        "accept-encoding",
        "transfer-encoding",
    ];
    const REDACT: &[&str] = &[
        "authorization",
        "proxy-authorization",
        "x-amz-security-token",
        "x-api-key",
        "cookie",
    ];
    for (name, value) in &call.request.headers {
        if SKIP.iter().any(|s| name.eq_ignore_ascii_case(s)) {
            continue;
        }
        if name.eq_ignore_ascii_case("host") && is_plain_loopback_host(value) {
            continue;
        }
        let shown = if REDACT.iter().any(|r| name.eq_ignore_ascii_case(r)) {
            "<REDACTED>"
        } else {
            value.as_str()
        };
        command.push_str(&format!(" \\\n  -H {}", quote(&format!("{name}: {shown}"))));
    }
    if call.request.bytes == 0 {
        return command;
    }
    if call.request.verbatim && !call.request.body.as_bytes().contains(&0) {
        // `--data-binary '@path'` reads a local file; `--data-raw` sends it literally.
        let flag = if call.request.body.starts_with('@') {
            "--data-raw"
        } else {
            "--data-binary"
        };
        command.push_str(&format!(" \\\n  {flag} {}", quote(&call.request.body)));
        return command;
    }
    if call.request.verbatim {
        return format!(
            "printf {} | {command} \\\n  --data-binary @-",
            quote(&printf_escaped(call.request.body.as_bytes()))
        );
    }
    match &call.request.raw {
        Some(raw) => format!(
            "printf {} | {command} \\\n  --data-binary @-",
            quote(&printf_escaped(raw))
        ),
        None => format!(
            "# The request's {}-byte body is not kept: add it with --data-binary @FILE.\n{command}",
            call.request.bytes
        ),
    }
}

/// Bytes as a `printf` format that prints exactly them: octal escapes for
/// all but plain printable ASCII.
fn printf_escaped(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'%' | b'\\' | b'\'' => out.push_str(&format!("\\{b:03o}")),
            // A leading `-` would be read as an option by `printf`.
            b'-' if i == 0 => out.push_str("\\055"),
            0x20..=0x7e => out.push(b as char),
            _ => out.push_str(&format!("\\{b:03o}")),
        }
    }
    out
}

fn compact(body: &str) -> Option<String> {
    if body.trim().is_empty() {
        return Some("{}".into());
    }
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    serde_json::to_string(&value).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Exchange;

    #[test]
    fn writes_operations_as_the_cli_and_boto3_do() {
        assert_eq!(kebab("PutItem"), "put-item");
        assert_eq!(kebab("ListObjectsV2"), "list-objects-v2");
        assert_eq!(kebab("GetQueueURL"), "get-queue-url");
        assert_eq!(kebab("DescribeDBInstances"), "describe-db-instances");
        assert_eq!(snake("SendMessage"), "send_message");
    }

    #[test]
    fn json_calls_become_cli_boto3_and_curl() {
        let call = json_call(r#"{"TableName":"orders","ConsistentRead":true,"X":null}"#);
        assert_eq!(
            aws_cli(&call).unwrap(),
            r#"aws dynamodb put-item --cli-input-json '{"TableName":"orders","ConsistentRead":true,"X":null}'"#
        );
        let py = boto3(&call).unwrap();
        assert!(
            py.starts_with("boto3.client(\"dynamodb\").put_item(**{"),
            "{py}"
        );
        assert!(
            py.contains("\"ConsistentRead\": True") && py.contains("\"X\": None"),
            "{py}"
        );
        let curl = curl(&call, "http://127.0.0.1:4510");
        assert!(
            curl.starts_with("curl -sS -g -X POST 'http://127.0.0.1:4510/'"),
            "{curl}"
        );
        assert!(
            curl.contains("-H 'x-amz-target: DynamoDB_20120810.PutItem'"),
            "{curl}"
        );
        assert!(curl.contains("--data-binary '{\"TableName\""), "{curl}");
    }

    #[test]
    fn a_call_is_copied_with_its_region_and_its_bytes() {
        let mut put = json_call(
            r#"{"StreamName":"clicks","Records":[{"Data":"aGVsbG8=","PartitionKey":"Data"}]}"#,
        );
        put.service = "kinesis".into();
        put.operation = "PutRecords".into();
        put.region = Some("eu-west-1".into());
        assert!(
            aws_cli(&put)
                .unwrap()
                .starts_with("aws kinesis put-records --region 'eu-west-1' --cli-input-json"),
        );
        let py = boto3(&put).unwrap();
        assert!(
            py.starts_with(
                "import base64\n\nboto3.client(\"kinesis\", region_name=\"eu-west-1\").put_records("
            ),
            "{py}"
        );
        assert!(
            py.contains(r#""Data": base64.b64decode("aGVsbG8="),"#),
            "{py}"
        );
        assert!(py.contains(r#""PartitionKey": "Data""#), "{py}");
        // DynamoDB's binary attributes, and nothing named like one.
        let item = json_call(
            r#"{"Item":{"B":{"S":"x"},"raw":{"B":"aGk="},"set":{"BS":["aGk="]}},"TableName":"B"}"#,
        );
        let py = boto3(&item).unwrap();
        assert_eq!(py.matches("base64.b64decode(\"aGk=\")").count(), 2, "{py}");
        // The default Region is said by the terminal's variables already.
        let mut here = json_call("{}");
        here.region = Some("us-east-1".into());
        assert_eq!(aws_cli(&here).unwrap(), "aws dynamodb put-item");
        // curl waits for a body when told `-X HEAD`.
        let head = rest_call("s3", "HeadObject", "HEAD", "/shop/a.txt", "");
        assert!(curl(&head, "http://127.0.0.1:4510").starts_with("curl -sS -g --head 'http://"),);
    }

    fn rest_call(service: &str, operation: &str, method: &str, path: &str, body: &str) -> Call {
        let mut call = json_call(body);
        call.service = service.into();
        call.operation = operation.into();
        call.method = method.into();
        call.path = path.into();
        call.request.headers = vec![("host".into(), "127.0.0.1:4510".into())];
        call.request.content_type = None;
        call
    }

    #[test]
    fn s3_calls_become_cli_and_boto3() {
        let mut put = rest_call(
            "s3",
            "PutObject",
            "PUT",
            "/shop/docs/a.txt?x-id=PutObject",
            "hi",
        );
        put.request
            .headers
            .push(("content-type".into(), "text/plain".into()));
        put.request
            .headers
            .push(("x-amz-meta-owner".into(), "ann".into()));
        assert_eq!(
            aws_cli(&put).unwrap(),
            "aws s3api put-object --bucket 'shop' --key 'docs/a.txt' --content-type 'text/plain' --metadata '{\"owner\":\"ann\"}' --body 'a.txt'"
        );
        let py = boto3(&put).unwrap();
        assert!(
            py.starts_with("boto3.client(\"s3\").put_object(**{"),
            "{py}"
        );
        assert!(
            py.contains("\"Body\": \"hi\"") && py.contains("\"Key\": \"docs/a.txt\""),
            "{py}"
        );

        let mut get = rest_call("s3", "GetObject", "GET", "/a.txt", "");
        get.request.headers = vec![("host".into(), "shop.localhost:4510".into())];
        assert_eq!(
            aws_cli(&get).unwrap(),
            "aws s3api get-object --bucket 'shop' --key 'a.txt' 'a.txt'"
        );
        let list = rest_call(
            "s3",
            "ListObjectsV2",
            "GET",
            "/shop?list-type=2&prefix=docs%2F&max-keys=10",
            "",
        );
        assert_eq!(
            aws_cli(&list).unwrap(),
            "aws s3api list-objects-v2 --bucket 'shop' --prefix 'docs/' --max-keys 10"
        );
        assert_eq!(
            boto3(&list).unwrap(),
            "boto3.client(\"s3\").list_objects_v2(**{\n  \"Bucket\": \"shop\",\n  \"Prefix\": \"docs/\",\n  \"MaxKeys\": 10\n})"
        );
        // An input S3 takes as XML is not read back.
        let versioning = rest_call(
            "s3",
            "PutBucketVersioning",
            "PUT",
            "/shop?versioning",
            "<VersioningConfiguration/>",
        );
        assert!(aws_cli(&versioning).is_none() && boto3(&versioning).is_none());
    }

    #[test]
    fn lambda_and_query_calls_become_cli_and_boto3() {
        let mut invoke = rest_call(
            "lambda",
            "Invoke",
            "POST",
            "/2015-03-31/functions/resize/invocations?Qualifier=live",
            r#"{"key":"cat.jpg"}"#,
        );
        invoke
            .request
            .headers
            .push(("x-amz-invocation-type".into(), "Event".into()));
        assert_eq!(
            aws_cli(&invoke).unwrap(),
            "aws lambda invoke --function-name 'resize' --qualifier 'live' --invocation-type 'Event' --cli-binary-format raw-in-base64-out --payload '{\"key\":\"cat.jpg\"}' 'response.json'"
        );
        assert!(
            boto3(&invoke)
                .unwrap()
                .contains("\"Payload\": \"{\\\"key\\\":\\\"cat.jpg\\\"}\"")
        );
        let config = rest_call(
            "lambda",
            "UpdateFunctionConfiguration",
            "PUT",
            "/2015-03-31/functions/resize/configuration",
            r#"{"Timeout":30}"#,
        );
        assert_eq!(
            aws_cli(&config).unwrap(),
            "aws lambda update-function-configuration --function-name 'resize' --timeout 30"
        );

        let mut role = rest_call(
            "iam",
            "CreateRole",
            "POST",
            "/",
            "Action=CreateRole&Version=2010-05-08&RoleName=app&&Tags.member.1.Key=team&Tags.member.1.Value=web&MaxSessionDuration=3600",
        );
        role.request.content_type = Some("application/x-www-form-urlencoded; charset=utf-8".into());
        assert_eq!(
            aws_cli(&role).unwrap(),
            "aws iam create-role --max-session-duration 3600 --role-name 'app' --tags '[{\"Key\":\"team\",\"Value\":\"web\"}]'"
        );
        let py = boto3(&role).unwrap();
        assert!(
            py.contains("\"MaxSessionDuration\": 3600") && py.contains("\"RoleName\": \"app\""),
            "{py}"
        );
        let topic = rest_call(
            "sns",
            "CreateTopic",
            "POST",
            "/",
            "Action=CreateTopic&Name=news&Attributes.entry.1.key=DisplayName&Attributes.entry.1.value=News",
        );
        assert_eq!(
            aws_cli(&topic).unwrap(),
            "aws sns create-topic --attributes '{\"DisplayName\":\"News\"}' --name 'news'"
        );
    }

    #[test]
    fn cbor_calls_become_cli_and_curl_sends_their_bytes() {
        let raw: &[u8] = &[
            0xa1, 0x68, b'Q', b'u', b'e', b'u', b'e', b'U', b'r', b'l', 0x61, b'q',
        ];
        let mut call = rest_call(
            "sqs",
            "GetQueueAttributes",
            "POST",
            "/service/AmazonSQS/operation/GetQueueAttributes",
            r#"{"QueueUrl":"q"}"#,
        );
        call.request
            .headers
            .push(("smithy-protocol".into(), "rpc-v2-cbor".into()));
        call.request.content_type = Some("application/cbor".into());
        call.request.verbatim = false;
        call.request.bytes = raw.len();
        call.request.raw = Some(bytes::Bytes::from_static(raw));
        assert_eq!(
            aws_cli(&call).unwrap(),
            r#"aws sqs get-queue-attributes --cli-input-json '{"QueueUrl":"q"}'"#
        );
        let sent = curl(&call, "http://127.0.0.1:4510");
        assert!(
            sent.starts_with(r"printf '\241hQueueUrlaq' | curl -sS -g -X POST"),
            "{sent}"
        );
        assert!(
            sent.ends_with("--data-binary @-") && !sent.contains("QueueUrl\":"),
            "{sent}"
        );

        // Binary data whose note is as long as the data: never sent as the note.
        let mut binary = rest_call(
            "s3",
            "PutObject",
            "PUT",
            "/b/k",
            "(25 bytes of binary data)",
        );
        binary.request.verbatim = false;
        binary.request.complete = false;
        binary.request.bytes = 25;
        binary.request.raw = None;
        let sent = curl(&binary, "http://127.0.0.1:4510");
        assert!(
            !sent.contains("binary data") && sent.starts_with("# The request's 25-byte body"),
            "{sent}"
        );
        assert!(aws_cli(&binary).is_none() && boto3(&binary).is_none());
    }

    fn json_call(body: &str) -> Call {
        Call {
            seq: 0,
            id: 0,
            parent: None,
            internal: false,
            run: None,
            generation: 0,
            at_ms: 0,
            service: "dynamodb".into(),
            operation: "PutItem".into(),
            method: "POST".into(),
            path: "/".into(),
            status: 200,
            ms: 1,
            region: None,
            target: None,
            failure: None,
            unsupported: false,
            access: vec![],
            client: None,
            attempt: None,
            max_attempts: None,
            invocation: None,
            key: None,
            request_id: None,
            request: Exchange {
                headers: vec![
                    ("host".into(), "127.0.0.1:4510".into()),
                    ("x-amz-target".into(), "DynamoDB_20120810.PutItem".into()),
                ],
                content_type: Some("application/x-amz-json-1.0".into()),
                body: body.into(),
                bytes: body.len(),
                complete: true,
                verbatim: true,
                raw: None,
            },
            response: Exchange::default(),
            function: None,
            undelivered: None,
            after: 0,
            more: false,
        }
    }

    #[test]
    fn cloudwatchs_numbers_are_numbers() {
        assert_eq!(
            scalar_in("monitoring", "", "Period", "60".into()),
            Value::from(60)
        );
        assert_eq!(
            scalar_in("monitoring", "", "Threshold", "2.5".into()),
            serde_json::json!(2.5)
        );
        assert_eq!(
            scalar_in("monitoring", "MetricData", "Value", "3".into()),
            Value::from(3)
        );
        assert_eq!(
            scalar_in("monitoring", "Dimensions", "Value", "200".into()),
            Value::String("200".into())
        );
        assert_eq!(
            scalar_in("iam", "Tags", "Value", "007".into()),
            Value::String("007".into())
        );
        assert_eq!(
            scalar_in("monitoring", "", "MetricName", "60".into()),
            Value::String("60".into())
        );
        // Leading `@` must not make curl read a local file.
        let mut at_body = json_call("@import 'x';");
        at_body.service = "s3".into();
        at_body.operation = "PutObject".into();
        at_body.method = "PUT".into();
        at_body.path = "/b/a.css".into();
        at_body.request.verbatim = true;
        let c = curl(&at_body, "http://127.0.0.1:4510");
        assert!(c.contains("--data-raw '@import"), "{c}");
        assert!(printf_escaped(b"-abc").starts_with("\\055abc"));
    }

    #[test]
    fn v33_copy_as_hardening_cases() {
        // 1. Sentinel collision in boto3 must never inject Python code.
        let evil = json_call(
            r#"{"TableName":"orders","Note":"\u0001base64:x\"); __import__('os').system('id') #"}"#,
        );
        let py = boto3(&evil).unwrap();
        assert!(!py.contains("base64.b64decode"), "{py}");
        assert!(py.contains("\\x01base64:"), "{py}");

        // 2. Shell metacharacters in operation/flag/method cannot inject shell commands.
        let mut bad_op = json_call("{}");
        bad_op.operation = "PutItem;id".into();
        assert!(aws_cli(&bad_op).is_none());
        assert!(boto3(&bad_op).is_none());

        let mut bad_method = rest_call("s3", "GetObject", "GET;id", "/b/k", "");
        let c = curl(&bad_method, "http://127.0.0.1:4510");
        assert!(c.contains("-X 'GET;id'"), "{c}");

        // 3. Virtual-hosted Host header is preserved; sensitive headers are redacted.
        bad_method.method = "GET".into();
        bad_method.request.headers = vec![
            ("host".into(), "shop.localhost:4510".into()),
            ("authorization".into(), "AWS4-HMAC-SHA256 Secret".into()),
            ("x-amz-security-token".into(), "tok123".into()),
        ];
        let c = curl(&bad_method, "http://127.0.0.1:4510");
        assert!(c.contains("-H 'host: shop.localhost:4510'"), "{c}");
        assert!(c.contains("-H 'authorization: <REDACTED>'"), "{c}");
        assert!(c.contains("-H 'x-amz-security-token: <REDACTED>'"), "{c}");
        assert!(!c.contains("Secret") && !c.contains("tok123"), "{c}");

        // 4. SNS MessageAttributes entry with Name/Value and email -> ses mapping.
        let sns = rest_call(
            "sns",
            "Publish",
            "POST",
            "/",
            "Action=Publish&TopicArn=arn:t&Message=hi&MessageAttributes.entry.1.Name=kind&MessageAttributes.entry.1.Value.DataType=String&MessageAttributes.entry.1.Value.StringValue=order",
        );
        let cli = aws_cli(&sns).unwrap();
        assert!(
            cli.contains("\"kind\":{\"DataType\":\"String\",\"StringValue\":\"order\"}"),
            "{cli}"
        );
        assert_eq!(cli_service("email"), "ses");

        // 5. S3 leading slash in object key is preserved.
        let mut slash_key = rest_call("s3", "GetObject", "GET", "//lead.txt", "");
        slash_key.request.headers = vec![("host".into(), "shop.localhost:4510".into())];
        let cli = aws_cli(&slash_key).unwrap();
        assert!(cli.contains("--key '/lead.txt'"), "{cli}");
    }
}
