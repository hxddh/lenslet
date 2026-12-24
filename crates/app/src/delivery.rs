//! What a service was asked to pass on and did not: a topic whose
//! subscription's filter kept a message back, a rule an event did not match,
//! a queue or a function whose own policy does not let the service in. AWS
//! tells the caller nothing of these. The emulator says so where it decides
//! it (nothing here is worked out afterwards), and each hangs under the call
//! that set it off, like the deliveries that did arrive.

pub use smithy_server_runtime::observer::{Mismatch, Undelivered, Withheld};

use serde_json::Value;

use crate::session::{Call, now_ms};

/// The parts of an ARN: its service, Region and what it names.
fn parts(arn: &str) -> (&str, &str, &str) {
    let mut parts = arn.splitn(6, ':');
    let service = parts.nth(2).unwrap_or_default();
    let region = parts.next().unwrap_or_default();
    (service, region, parts.nth(1).unwrap_or(arn))
}

/// The name of what an ARN names, as people write it: a function's without
/// its version, a rule's without its bus.
pub fn name(arn: &str) -> &str {
    let (service, _, rest) = parts(arn);
    match service {
        "lambda" => rest
            .strip_prefix("function:")
            .and_then(|r| r.split(':').next())
            .unwrap_or(rest),
        "events" | "states" => rest.rsplit(['/', ':']).next().unwrap_or(rest),
        // `table/orders/stream/2026-…`, `stream/clicks`.
        "dynamodb" | "kinesis" => rest.split('/').nth(1).unwrap_or(rest),
        // `<api>/<stage>/<method>/<path>`
        "execute-api" => rest.splitn(3, '/').nth(2).unwrap_or(rest),
        _ => rest,
    }
}

/// The signing name of the service an ARN is of.
pub fn service(arn: &str) -> &str {
    parts(arn).0
}

pub fn region(arn: &str) -> Option<&str> {
    Some(parts(arn).1).filter(|r| !r.is_empty())
}

/// The principal a service delivers as.
pub fn principal(from: &str) -> &'static str {
    match service(from) {
        "sns" => "sns.amazonaws.com",
        "s3" => "s3.amazonaws.com",
        "execute-api" => "apigateway.amazonaws.com",
        _ => "events.amazonaws.com",
    }
}

/// The delivery that was not made, as the call it would have been.
pub fn call(id: u64, parent: Option<u64>, what: Undelivered) -> Call {
    let (service, region, _) = parts(&what.to);
    let named = name(&what.to);
    let (operation, target) = match service {
        "sqs" => ("SendMessage", format!("queue/{named}")),
        "lambda" => ("Invoke", format!("fn/{named}")),
        "sns" => ("Publish", format!("topic/{named}")),
        "states" => ("StartExecution", format!("sm/{named}")),
        "events" => ("PutEvents", format!("bus/{named}")),
        "kinesis" => ("PutRecord", format!("stream/{named}")),
        _ => ("Deliver", named.to_string()),
    };
    Call {
        id,
        parent,
        internal: true,
        at_ms: now_ms(),
        // An address or a phone number a topic would have told.
        service: if service.is_empty() { "sns" } else { service }.to_string(),
        operation: operation.into(),
        region: Some(region).filter(|r| !r.is_empty()).map(str::to_string),
        target: Some(target),
        undelivered: Some(what),
        ..Call::default()
    }
}

/// Whether a FIFO queue took a message for one it already had.
pub fn duplicate(what: &Undelivered) -> bool {
    matches!(&what.why, Withheld::Refused { code, .. } if code == "Duplicate")
}

/// What the rule itself has that keeps every event out: `State`, or
/// `EventBusName`, the bus it is on. No event has such a field.
fn aside(what: &Undelivered) -> Option<&Mismatch> {
    match &what.why {
        Withheld::Filtered(wrong) if service(&what.from) == "events" => wrong
            .first()
            .filter(|m| matches!(m.path.as_str(), "State" | "EventBusName")),
        _ => None,
    }
}

/// Whether the destination's own policy is what refused it: allowing the
/// service there lets the next one through.
pub fn kept_out(what: &Undelivered) -> bool {
    match &what.why {
        Withheld::Filtered(_) => false,
        // SQS does not tell a queue that is not there from one it may not
        // say anything of.
        Withheld::Refused { code, message } => {
            code.contains("AccessDenied")
                || code == "NO_PERMISSIONS"
                || message.contains("not have access")
        }
    }
}

/// The service that delivers, as people say it.
fn sender(from: &str) -> &'static str {
    match service(from) {
        "sns" => "SNS",
        "s3" => "S3",
        "execute-api" => "API Gateway",
        _ => "EventBridge",
    }
}

/// What did not arrive, and where.
pub fn title(what: &Undelivered, zh: bool) -> String {
    let (from, to) = (name(&what.from), name(&what.to));
    if duplicate(what) {
        return if zh {
            format!("{to} 把这条消息当作重复的，没有收下")
        } else {
            format!("{to} took the message for a duplicate and dropped it")
        };
    }
    if let Some(rule) = aside(what) {
        return match (rule.path.as_str(), zh) {
            ("State", true) => format!("规则 {from} 已停用，事件没有送到 {to}"),
            ("State", false) => {
                format!("The rule {from} is disabled, so the event did not reach {to}")
            }
            (_, true) => format!("事件发到了别的总线，规则 {from} 收不到，没有送到 {to}"),
            (_, false) => {
                format!("The event went to another bus than the rule {from} is on")
            }
        };
    }
    match (service(&what.from), &what.why, zh) {
        ("sqs" | "dynamodb" | "kinesis", _, true) => {
            format!("{from} 的记录被 {to} 的触发器过滤掉了")
        }
        ("sqs" | "dynamodb" | "kinesis", _, false) => {
            format!("The trigger of {to} filtered out what came from {from}")
        }
        ("execute-api", _, true) => format!("API Gateway 不能调用 {to}"),
        ("execute-api", _, false) => format!("API Gateway cannot invoke {to}"),
        ("sns", _, true) => format!("{from} 的消息没有送到 {to}"),
        ("sns", _, false) => format!("The message to {from} did not reach {to}"),
        // (Said as the notification is set up, too, before any event.)
        ("s3", Withheld::Refused { .. }, true) => format!("{from} 不能触发 {to}"),
        ("s3", Withheld::Refused { .. }, false) => format!("{from} cannot set off {to}"),
        ("s3", _, true) => format!("{from} 的对象事件没有送到 {to}"),
        ("s3", _, false) => format!("The object event of {from} did not reach {to}"),
        (_, Withheld::Filtered(_), true) => {
            format!("事件不符合规则 {from}，没有送到 {to}")
        }
        (_, Withheld::Filtered(_), false) => {
            format!("The event does not match the rule {from}, so it did not reach {to}")
        }
        (_, _, true) => format!("规则 {from} 的事件没有送到 {to}"),
        (_, _, false) => format!("The event of the rule {from} did not reach {to}"),
    }
}

/// Why, in a line.
pub fn reason(what: &Undelivered, zh: bool) -> String {
    let plain = |json: &str| json.trim_matches('"').to_string();
    if let Some(rule) = aside(what) {
        let (wanted, got) = (
            plain(&rule.wanted),
            plain(rule.got.as_deref().unwrap_or_default()),
        );
        return match (rule.path.as_str(), zh) {
            ("State", true) => "启用规则后，事件才会送出。".into(),
            ("State", false) => "Enable the rule to have its events delivered.".into(),
            (_, true) => format!("规则在总线 {wanted} 上，事件发到了 {got}。"),
            (_, false) => format!("The rule is on the bus {wanted}; the event was put on {got}."),
        };
    }
    match &what.why {
        Withheld::Refused { message, .. } if duplicate(what) => match (message.is_empty(), zh) {
            (true, true) => "五分钟内有过同样的消息。".into(),
            (true, false) => "The same message came within the last five minutes.".into(),
            (_, true) => format!("五分钟内有过同一个去重 ID 的消息：{message}。"),
            (_, false) => {
                format!(
                    "A message with the same deduplication ID came within the last five minutes: {message}."
                )
            }
        },
        Withheld::Refused { .. } if kept_out(what) => {
            let sender = sender(&what.from);
            match (service(&what.to), zh) {
                ("sqs", true) => format!("队列的策略不允许 {sender} 发送消息。"),
                ("sqs", false) => {
                    format!("The queue's policy does not allow {sender} to send to it.")
                }
                ("lambda", true) => format!("函数的策略不允许 {sender} 调用它。"),
                ("lambda", false) => {
                    format!("The function's policy does not allow {sender} to invoke it.")
                }
                (_, true) => format!("它的策略不允许 {sender}。"),
                (_, false) => format!("Its policy does not allow {sender}."),
            }
        }
        Withheld::Refused { code, message } => format!("{code}: {message}"),
        Withheld::Filtered(wrong) => wrong
            .iter()
            .take(3)
            .map(|m| mismatch(m, zh))
            .collect::<Vec<_>>()
            .join(if zh { "" } else { " " }),
    }
}

/// Why, in a few words: beside the name in a list.
pub fn short(what: &Undelivered, zh: bool) -> String {
    if duplicate(what) {
        return if zh { "重复消息" } else { "duplicate" }.into();
    }
    if let Some(rule) = aside(what) {
        return match (rule.path.as_str(), zh) {
            ("State", true) => "规则已停用",
            ("State", false) => "rule disabled",
            (_, true) => "总线不同",
            (_, false) => "another bus",
        }
        .into();
    }
    match (&what.why, zh) {
        (Withheld::Refused { .. }, true) if kept_out(what) => "策略不允许".into(),
        (Withheld::Refused { .. }, false) if kept_out(what) => "not allowed".into(),
        (Withheld::Refused { code, .. }, _) => code.clone(),
        (Withheld::Filtered(wrong), _) => {
            let paths: Vec<&str> = wrong.iter().map(|m| m.path.as_str()).collect();
            match (paths.is_empty(), zh) {
                (true, true) => "不符合过滤条件".into(),
                (true, false) => "filtered out".into(),
                (false, true) => format!("{} 不符合", paths.join("、")),
                (false, false) => format!("{} did not match", paths.join(", ")),
            }
        }
    }
}

/// One condition that was not met.
fn mismatch(m: &Mismatch, zh: bool) -> String {
    let wanted: Value = serde_json::from_str(&m.wanted).unwrap_or(Value::Null);
    let got: Option<Value> = m.got.as_deref().and_then(|g| serde_json::from_str(g).ok());
    // An object's key, against a notification's prefix or suffix.
    if let ("prefix" | "suffix", Some(want), Some(Value::String(key))) =
        (m.path.as_str(), wanted.as_str(), &got)
    {
        let near = key.to_lowercase();
        let near = match m.path.as_str() {
            "prefix" => near.starts_with(&want.to_lowercase()),
            _ => near.ends_with(&want.to_lowercase()),
        };
        return match (m.path.as_str(), near, zh) {
            ("prefix", true, true) => {
                format!("通知只要以 {want} 开头的对象（区分大小写），实际是 {key}。")
            }
            ("prefix", _, true) => format!("通知只要以 {want} 开头的对象，实际是 {key}。"),
            (_, true, true) => {
                format!("通知只要以 {want} 结尾的对象（区分大小写），实际是 {key}。")
            }
            (_, _, true) => format!("通知只要以 {want} 结尾的对象，实际是 {key}。"),
            (path, near, false) => format!(
                "The notification takes keys that {} with {want}{}; this one is {key}.",
                if path == "prefix" { "begin" } else { "end" },
                if near { " (case matters)" } else { "" }
            ),
        };
    }
    let path = &m.path;
    let asks = conditions(&wanted, &m.wanted, zh);
    let Some(shown) = &m.got else {
        return if zh {
            format!("{path} 要求 {asks}，实际没有这一项。")
        } else {
            format!("{path} must be {asks}; it is not there.")
        };
    };
    // The commonest slip of all: a number sent as text.
    let text = matches!(got, Some(Value::String(_)))
        && wanted.as_array().is_some_and(|all| {
            all.iter()
                .all(|w| w.is_number() || w.get("numeric").is_some())
        });
    match (text, zh) {
        (true, true) => format!("{path} 要求{asks}，实际是文本 {shown}，不是数字。"),
        (true, false) => format!("{path} must be {asks}; it is the text {shown}, not a number."),
        (false, true) => format!("{path} 要求 {asks}，实际是 {shown}。"),
        (false, false) => format!("{path} must be {asks}; it is {shown}."),
    }
}

/// What a condition list takes, as people say it where that is simple; else
/// as it is written.
fn conditions(wanted: &Value, written: &str, zh: bool) -> String {
    let Some(all) = wanted.as_array() else {
        return written.to_string();
    };
    let one = |w: &Value| -> Option<String> {
        match w {
            Value::Object(o) => {
                let numeric = o.get("numeric")?.as_array()?;
                let bounds: Vec<String> = numeric
                    .chunks(2)
                    .filter_map(|c| Some(format!("{} {}", c.first()?.as_str()?, c.get(1)?)))
                    .collect();
                let bounds = bounds.join(if zh { " 且 " } else { " and " });
                Some(if zh {
                    format!("数字 {bounds}")
                } else {
                    format!("a number {bounds}")
                })
            }
            Value::Array(_) => None,
            plain => Some(plain.to_string()),
        }
    };
    match all.iter().map(one).collect::<Option<Vec<_>>>() {
        Some(said) if !said.is_empty() => said.join(if zh { " 或 " } else { " or " }),
        _ => written.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filtered(from: &str, to: &str, path: &str, wanted: &str, got: Option<&str>) -> Undelivered {
        Undelivered {
            from: from.into(),
            to: to.into(),
            why: Withheld::Filtered(vec![Mismatch {
                path: path.into(),
                wanted: wanted.into(),
                got: got.map(str::to_string),
            }]),
        }
    }

    #[test]
    fn says_which_condition_was_not_met() {
        let rule = "arn:aws:events:us-east-1:000000000000:rule/shop/big";
        let queue = "arn:aws:sqs:us-east-1:000000000000:orders";
        let u = filtered(
            rule,
            queue,
            "detail.total",
            r#"[{"numeric":[">",100]}]"#,
            Some(r#""250""#),
        );
        assert_eq!(
            title(&u, false),
            "The event does not match the rule big, so it did not reach orders"
        );
        assert_eq!(
            reason(&u, false),
            r#"detail.total must be a number > 100; it is the text "250", not a number."#
        );
        assert_eq!(
            reason(&u, true),
            r#"detail.total 要求数字 > 100，实际是文本 "250"，不是数字。"#
        );
        let u = filtered(rule, queue, "kind", r#"["a","b"]"#, None);
        assert_eq!(
            reason(&u, false),
            r#"kind must be "a" or "b"; it is not there."#
        );
        let u = filtered(
            "arn:aws:s3:::photos",
            "arn:aws:lambda:eu-west-1:000000000000:function:resize:live",
            "suffix",
            r#"".jpg""#,
            Some(r#""cat.JPG""#),
        );
        assert_eq!(
            reason(&u, false),
            "The notification takes keys that end with .jpg (case matters); this one is cat.JPG."
        );
        let c = call(1, None, u);
        assert_eq!(
            (c.operation.as_str(), c.target.as_deref()),
            ("Invoke", Some("fn/resize"))
        );
        assert_eq!(c.region.as_deref(), Some("eu-west-1"));
        assert!(!c.failed());
    }
}
