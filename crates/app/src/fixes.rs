//! Fixes Lenslet makes for you, from what a failure says: a function's
//! timeout raised, a table billed per request, a queue's visibility timeout
//! lengthened. A fix is a call like any other, made to the account and kept
//! in its history; like an allowed role, it stands through a rewind and is
//! made again when its resource is created again (what your code changes
//! after that wins).

use bytes::Bytes;
use serde_json::json;

use crate::{emulator::Emulator, resources::Ask, session::Sent};

#[derive(Clone, Debug, PartialEq)]
pub enum Fix {
    /// A function's timeout, in seconds.
    Timeout { function: String, seconds: u64 },
    /// A table billed per request instead of its provisioned capacity.
    OnDemand { table: String },
    /// A queue's visibility timeout, in seconds; the queue by its URL too.
    Visibility {
        queue: String,
        url: String,
        seconds: u64,
    },
}

impl Fix {
    /// The resource it is made to, as `service:name`.
    pub fn target(&self) -> String {
        match self {
            Fix::Timeout { function, .. } => format!("lambda:{function}"),
            Fix::OnDemand { table } => format!("dynamodb:{table}"),
            Fix::Visibility { queue, .. } => format!("sqs:{queue}"),
        }
    }

    /// What the window offers: `Set the timeout to 6 s`.
    pub fn label(&self) -> String {
        let t = crate::ui::t;
        match self {
            Fix::Timeout { seconds, .. } => {
                format!("{} {seconds} s", t("Set the timeout to", "把超时设为"))
            }
            Fix::OnDemand { .. } => t("Bill the table per request", "把表改为按需计费").to_string(),
            Fix::Visibility { seconds, .. } => format!(
                "{} {seconds} s",
                t("Set the visibility timeout to", "把可见性超时设为")
            ),
        }
    }

    #[cfg(test)]
    pub fn request_for_test(&self) -> http::Request<Bytes> {
        self.request().unwrap()
    }

    /// The call that makes it.
    fn request(&self) -> Option<http::Request<Bytes>> {
        let json_call = |target: &str| {
            http::Request::builder()
                .method("POST")
                .uri("/")
                .header("content-type", "application/x-amz-json-1.0")
                .header("x-amz-target", target)
        };
        match self {
            Fix::Timeout { function, seconds } => Ask::request(
                "lambda",
                http::Request::builder()
                    .method("PUT")
                    .uri(format!("/2015-03-31/functions/{function}/configuration"))
                    .header("content-type", "application/json"),
                json!({ "Timeout": seconds }).to_string(),
            ),
            Fix::OnDemand { table } => Ask::request(
                "dynamodb",
                json_call("DynamoDB_20120810.UpdateTable"),
                json!({ "TableName": table, "BillingMode": "PAY_PER_REQUEST" }).to_string(),
            ),
            Fix::Visibility { url, seconds, .. } => Ask::request(
                "sqs",
                json_call("AmazonSQS.SetQueueAttributes"),
                json!({
                    "QueueUrl": url,
                    "Attributes": { "VisibilityTimeout": seconds.to_string() },
                })
                .to_string(),
            ),
        }
    }
}

/// Make `fix` to the account: the call, kept as a fix, when it took.
pub async fn make(emulator: &Emulator, fix: &Fix) -> Result<Sent, String> {
    // On the engine's threads: no window language here.
    let failed = || format!("could not change {}", fix.target());
    let request = fix.request().ok_or_else(failed)?;
    let mut sent = Sent::of(&request, crate::session::now_ms());
    sent.fix = Some(fix.target());
    let response = emulator.handle(request).await;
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
        let request = fix.request().unwrap();
        assert_eq!(
            request.uri().path(),
            "/2015-03-31/functions/resize/configuration"
        );
        assert_eq!(&request.body()[..], br#"{"Timeout":6}"#);
        let queue = Fix::Visibility {
            queue: "orders".into(),
            url: "https://localhost/000000000000/orders".into(),
            seconds: 30,
        };
        assert_eq!(queue.target(), "sqs:orders");
        assert!(
            String::from_utf8_lossy(queue.request().unwrap().body())
                .contains(r#""VisibilityTimeout":"30""#)
        );
    }
}
