//! Fixes Lenslet makes for you, from what a failure says: a function's
//! timeout raised, a table billed per request, a queue's visibility timeout
//! lengthened. A fix is a call like any other, made to the account and kept
//! in its history; like an allowed role, it stands through a rewind and is
//! made again when its resource is created again (what your code changes
//! after that wins).

use bytes::Bytes;
use serde_json::json;

use crate::{
    emulator::Emulator,
    resources::Ask,
    session::{ResourceId, Sent},
};

#[derive(Clone, Debug, PartialEq)]
pub enum Fix {
    /// A function's timeout, in seconds.
    Timeout { function: String, seconds: u64 },
    /// A function's memory size, in megabytes.
    Memory { function: String, memory_mb: u64 },
    /// A table billed per request instead of its provisioned capacity.
    OnDemand { table: String },
    /// A queue's visibility timeout, in seconds; the queue by its URL too.
    Visibility {
        queue: String,
        url: String,
        region: Option<String>,
        seconds: u64,
    },
    /// A queue's policy that lets a service send what `source` has for it.
    QueuePolicy {
        queue: String,
        principal: &'static str,
        source: String,
    },
    /// A function's policy that lets a service invoke it.
    Invoke {
        function: String,
        principal: &'static str,
    },
}

impl Fix {
    /// The service and the name of the resource it is made to.
    fn named(&self) -> (&'static str, &str) {
        match self {
            Fix::Timeout { function, .. }
            | Fix::Memory { function, .. }
            | Fix::Invoke { function, .. } => ("lambda", function),
            Fix::OnDemand { table } => ("dynamodb", table),
            Fix::Visibility { queue, .. } | Fix::QueuePolicy { queue, .. } => ("sqs", queue),
        }
    }

    /// The resource it is made to, as `service:name`: for people and scripts
    /// to read.
    pub fn target(&self) -> String {
        let (service, name) = self.named();
        format!("{service}:{name}")
    }

    /// The resource it is made to in `region` (the default one, if not said).
    pub fn resource(&self, region: Option<&str>) -> ResourceId {
        let (service, name) = self.named();
        let region = match self {
            Fix::Visibility {
                region: Some(r), ..
            } => Some(r.as_str()),
            _ => region,
        };
        ResourceId::new(service, region, name)
    }

    /// What the window offers: `Set the timeout to 6 s`.
    pub fn label(&self) -> String {
        let t = crate::ui::t;
        match self {
            Fix::Timeout { seconds, .. } => {
                format!("{} {seconds} s", t("Set the timeout to", "把超时设为"))
            }
            Fix::Memory { memory_mb, .. } => {
                format!("{} {memory_mb} MB", t("Set memory to", "把内存设为"))
            }
            Fix::OnDemand { .. } => t("Bill the table per request", "把表改为按需计费").to_string(),
            Fix::Visibility { seconds, .. } => format!(
                "{} {seconds} s",
                t("Set the visibility timeout to", "把可见性超时设为")
            ),
            Fix::QueuePolicy { .. } | Fix::Invoke { .. } => t("Allow", "允许").to_string(),
        }
    }

    #[cfg(test)]
    pub fn request_for_test(&self) -> http::Request<Bytes> {
        self.request_in_for_test(crate::engine::REGION)
    }

    #[cfg(test)]
    pub fn request_in_for_test(&self, region: &str) -> http::Request<Bytes> {
        self.request(region).unwrap()
    }

    /// The call that makes it, signed for `region`.
    fn request(&self, region: &str) -> Option<http::Request<Bytes>> {
        let json_call = |target: &str| {
            http::Request::builder()
                .method("POST")
                .uri("/")
                .header("content-type", "application/x-amz-json-1.0")
                .header("x-amz-target", target)
        };
        match self {
            Fix::Timeout { function, seconds } => Ask::request_in(
                "lambda",
                region,
                http::Request::builder()
                    .method("PUT")
                    .uri(format!("/2015-03-31/functions/{function}/configuration"))
                    .header("content-type", "application/json"),
                json!({ "Timeout": seconds }).to_string(),
            ),
            Fix::Memory {
                function,
                memory_mb,
            } => Ask::request_in(
                "lambda",
                region,
                http::Request::builder()
                    .method("PUT")
                    .uri(format!("/2015-03-31/functions/{function}/configuration"))
                    .header("content-type", "application/json"),
                json!({ "MemorySize": memory_mb }).to_string(),
            ),
            Fix::OnDemand { table } => Ask::request_in(
                "dynamodb",
                region,
                json_call("DynamoDB_20120810.UpdateTable"),
                json!({ "TableName": table, "BillingMode": "PAY_PER_REQUEST" }).to_string(),
            ),
            Fix::Visibility {
                url,
                region: queue_region,
                seconds,
                ..
            } => Ask::request_in(
                "sqs",
                queue_region.as_deref().unwrap_or(region),
                json_call("AmazonSQS.SetQueueAttributes"),
                json!({
                    "QueueUrl": url,
                    "Attributes": { "VisibilityTimeout": seconds.to_string() },
                })
                .to_string(),
            ),
            // Made of the policy the queue has: see `queue_policy`.
            Fix::QueuePolicy { .. } => None,
            Fix::Invoke {
                function,
                principal,
            } => Ask::request_in(
                "lambda",
                region,
                http::Request::builder()
                    .method("POST")
                    .uri(format!("/2015-03-31/functions/{function}/policy"))
                    .header("content-type", "application/json"),
                json!({
                    "StatementId": format!("lenslet-{}", principal.split('.').next()?),
                    "Action": "lambda:InvokeFunction",
                    "Principal": principal,
                })
                .to_string(),
            ),
        }
    }
}

/// The call that adds to the queue's policy what lets `principal` send it what
/// comes from `source`: the statements it has stay.
async fn queue_policy(
    emulator: &Emulator,
    region: &str,
    queue: &str,
    principal: &str,
    source: &str,
) -> Option<http::Request<Bytes>> {
    let ask = Ask::for_region(emulator, region);
    let url = ask
        .json(
            "sqs",
            "AmazonSQS.GetQueueUrl",
            "1.0",
            json!({ "QueueName": queue }),
        )
        .await?;
    let url = url["QueueUrl"].as_str()?.to_string();
    let has = ask
        .json(
            "sqs",
            "AmazonSQS.GetQueueAttributes",
            "1.0",
            json!({ "QueueUrl": url, "AttributeNames": ["All"] }),
        )
        .await?;
    let has = &has["Attributes"];
    let mut policy: serde_json::Value = has["Policy"]
        .as_str()
        .and_then(|p| serde_json::from_str(p).ok())
        .filter(serde_json::Value::is_object)
        .unwrap_or_else(|| json!({ "Version": "2012-10-17", "Statement": [] }));
    if policy["Statement"].is_null() {
        policy["Statement"] = json!([]);
    } else if !policy["Statement"].is_array() {
        policy["Statement"] = json!([policy["Statement"].take()]);
    }
    let statement = json!({
        "Effect": "Allow",
        "Principal": { "Service": principal },
        "Action": "sqs:SendMessage",
        "Resource": has["QueueArn"],
        "Condition": { "ArnEquals": { "aws:SourceArn": source } },
    });
    let statements = policy["Statement"].as_array_mut()?;
    if !statements.contains(&statement) {
        statements.push(statement);
    }
    Ask::request_in(
        "sqs",
        region,
        http::Request::builder()
            .method("POST")
            .uri("/")
            .header("content-type", "application/x-amz-json-1.0")
            .header("x-amz-target", "AmazonSQS.SetQueueAttributes"),
        json!({ "QueueUrl": url, "Attributes": { "Policy": policy.to_string() } }).to_string(),
    )
}

/// Make `fix` to the account in the default region.
pub async fn make(emulator: &Emulator, fix: &Fix) -> Result<Sent, String> {
    make_in(emulator, fix, crate::engine::REGION).await
}

/// Make `fix` to the account in `region`: the call, kept as a fix, when it took.
pub async fn make_in(emulator: &Emulator, fix: &Fix, region: &str) -> Result<Sent, String> {
    // On the engine's threads: no window language here.
    let failed = || format!("could not change {}", fix.target());
    let request = match fix {
        Fix::QueuePolicy {
            queue,
            principal,
            source,
        } => queue_policy(emulator, region, queue, principal, source).await,
        _ => fix.request(region),
    };
    let request = request.ok_or_else(failed)?;
    let mut sent = Sent::of(&request, crate::session::now_ms());
    sent.fix = Some(fix.resource(Some(region)));
    // A function or table still taking its last change (another fix, a
    // moment ago) refuses the next one until it is done.
    let until = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
    let response = loop {
        let response = emulator.handle(sent.request()).await;
        let busy = String::from_utf8_lossy(response.body());
        // (Allowed already, by the statement of an earlier fix.)
        if matches!(fix, Fix::Invoke { .. }) && busy.contains("already exists") {
            return Ok(sent);
        }
        let busy = busy.contains("ResourceConflictException") || busy.contains("ResourceInUse");
        if response.status().is_success() || !busy || tokio::time::Instant::now() > until {
            break response;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    };
    if response.status().is_success() {
        Ok(sent)
    } else {
        let text = String::from_utf8_lossy(response.body());
        Err(format!(
            "{}: {}",
            failed(),
            text.chars().take(200).collect::<String>()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fix_is_kept_with_its_resource() {
        let fix = Fix::Timeout {
            function: "resize".into(),
            seconds: 6,
        };
        assert_eq!(fix.target(), "lambda:resize");
        let request = fix.request(crate::engine::REGION).unwrap();
        assert_eq!(
            request.uri().path(),
            "/2015-03-31/functions/resize/configuration"
        );
        assert_eq!(&request.body()[..], br#"{"Timeout":6}"#);
        let mem = Fix::Memory {
            function: "resize".into(),
            memory_mb: 512,
        };
        assert_eq!(mem.target(), "lambda:resize");
        let mem_req = mem.request("eu-west-1").unwrap();
        assert_eq!(&mem_req.body()[..], br#"{"MemorySize":512}"#);
        assert!(
            mem_req.headers()["authorization"]
                .to_str()
                .unwrap()
                .contains("/eu-west-1/lambda/")
        );
        let queue = Fix::Visibility {
            queue: "orders".into(),
            url: "https://localhost/000000000000/orders".into(),
            region: Some("eu-west-1".into()),
            seconds: 30,
        };
        assert_eq!(queue.target(), "sqs:orders");
        let q_req = queue.request(crate::engine::REGION).unwrap();
        assert!(String::from_utf8_lossy(q_req.body()).contains(r#""VisibilityTimeout":"30""#));
        assert!(
            q_req.headers()["authorization"]
                .to_str()
                .unwrap()
                .contains("/eu-west-1/sqs/")
        );
    }
}
