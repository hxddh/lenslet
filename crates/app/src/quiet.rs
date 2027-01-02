//! Why a read came back with nothing, or with less than there is, when no
//! call failed and nothing was kept back: the item goes by another key, the
//! message is still on its way or someone has it, only the first page was
//! read, the trigger is off. Facts from the calls Lenslet recorded; that they
//! are why the command failed is not said.

use std::sync::Arc;

use serde_json::Value;

use crate::{
    delivery,
    diagnosis::name_of,
    empty::{self, Empty},
    session::{Call, Group, ResourceId, Run},
};

#[derive(Clone, Debug, PartialEq)]
pub enum Quiet {
    /// No item has the key; the keys written there lately, the nearest first.
    NoItem {
        table: String,
        key: String,
        written: Vec<String>,
    },
    /// The queue's message is not to be seen for so many seconds after it was
    /// sent.
    Delayed { queue: String, seconds: u64 },
    /// It was received before, and not deleted: hidden until its visibility
    /// timeout ends.
    InFlight { queue: String },
    /// The queue's trigger had it already.
    Taken { queue: String, function: String },
    /// The answer was one page, and there is more.
    OnePage { what: String },
    /// The trigger that would have passed on what was sent is disabled.
    Off { function: String, source: String },
    /// Nothing was sent to the queue; the command published to a topic that
    /// has no subscription.
    Unheard { queue: String, topic: String },
    /// Nothing was sent to the queue; the command sent to one named like it.
    SentElsewhere { queue: String, to: String },
    /// The trigger was made after what it would have passed on was written,
    /// and starts at what comes next.
    Late { function: String, source: String },
    /// A search found nothing, or not all of it.
    Empty(Empty),
}

impl Quiet {
    pub fn title(&self, zh: bool) -> String {
        match self {
            Quiet::NoItem { table, key, .. } if zh => format!("{table} 里没有 {key} 这一条"),
            Quiet::NoItem { table, key, .. } => format!("{table} has no item with {key}"),
            Quiet::Delayed { queue, .. } if zh => format!("{queue} 的消息还在延迟中"),
            Quiet::Delayed { queue, .. } => format!("The message in {queue} is still delayed"),
            Quiet::InFlight { queue } if zh => format!("{queue} 的消息之前已被取走，还没有删除"),
            Quiet::InFlight { queue } => {
                format!("The message in {queue} was received before, and not deleted")
            }
            Quiet::Taken { queue, function } if zh => {
                format!("{queue} 的消息已被触发器交给 {function}")
            }
            Quiet::Taken { queue, function } => {
                format!("The trigger of {function} took the message from {queue}")
            }
            Quiet::OnePage { what } if zh => format!("{what} 只读了第一页"),
            Quiet::OnePage { what } => format!("Only one page of {what} was read"),
            Quiet::Off { function, .. } if zh => format!("{function} 的触发器已停用"),
            Quiet::Off { function, .. } => format!("The trigger of {function} is disabled"),
            Quiet::Unheard { topic, .. } if zh => format!("主题 {topic} 没有任何订阅"),
            Quiet::Unheard { topic, .. } => format!("The topic {topic} has no subscription"),
            Quiet::SentElsewhere { queue, .. } if zh => format!("没有消息发到 {queue}"),
            Quiet::SentElsewhere { queue, .. } => format!("Nothing was sent to {queue}"),
            Quiet::Late { function, .. } if zh => format!("{function} 的触发器建得太晚"),
            Quiet::Late { function, .. } => {
                format!("The trigger of {function} was made after the write")
            }
            Quiet::Empty(empty) => empty.title(zh),
        }
    }

    pub fn reason(&self, zh: bool) -> String {
        match self {
            Quiet::NoItem { written, .. } if written.is_empty() => pick(
                zh,
                "Nothing written to it was seen.",
                "没有看到往里写过东西。",
            ),
            Quiet::NoItem { written, .. } if zh => format!("写进去的是 {}。", written.join("、")),
            Quiet::NoItem { written, .. } => format!("Written to it: {}.", written.join(", ")),
            Quiet::Delayed { seconds, .. } if zh => {
                format!("它要在发出 {seconds} 秒后才能收到，读的时候还没到。")
            }
            Quiet::Delayed { seconds, .. } => {
                format!(
                    "It can be received {seconds} s after it is sent, and was asked for sooner."
                )
            }
            Quiet::InFlight { .. } => pick(
                zh,
                "It stays hidden until its visibility timeout ends.",
                "可见性超时结束之前，别人收不到它。",
            ),
            Quiet::Taken { .. } => pick(
                zh,
                "A queue with a trigger is emptied by it.",
                "有触发器的队列，消息会先被触发器取走。",
            ),
            Quiet::OnePage { .. } => pick(
                zh,
                "The answer says there is more: ask again from where it ended, or use a paginator.",
                "返回里说明后面还有：从结束处接着读，或使用分页器。",
            ),
            Quiet::Off { source, .. } if zh => format!("发到 {source} 的内容没有交给它。"),
            Quiet::Off { source, .. } => format!("What was sent to {source} was not passed on."),
            Quiet::Unheard { queue, .. } if zh => {
                format!("发布到它的消息没有交给任何人，{queue} 收不到。")
            }
            Quiet::Unheard { queue, .. } => {
                format!("What was published to it went nowhere: {queue} did not get it.")
            }
            Quiet::SentElsewhere { to, .. } if zh => format!("这个命令发到的是 {to}。"),
            Quiet::SentElsewhere { to, .. } => format!("This command sent to {to}."),
            Quiet::Late { source, .. } if zh => {
                format!(
                    "它从 LATEST 开始，之前写进 {source} 的不会交给它：先建触发器，或用 TRIM_HORIZON。"
                )
            }
            Quiet::Late { source, .. } => {
                format!(
                    "It starts at LATEST: what {source} got before is not passed on. Make it first, or start at TRIM_HORIZON."
                )
            }
            Quiet::Empty(empty) => empty.reason(zh),
        }
    }
}

fn pick(zh: bool, en: &str, said: &str) -> String {
    if zh { said } else { en }.to_string()
}

/// What the last thing `scope` read says of why it found nothing, else that a
/// trigger it relied on is off or came late: the call that shows it, and what
/// it is. `said` is what the command died of.
pub fn found(
    scope: &[&Arc<Call>],
    calls: &[Arc<Call>],
    runs: &[Run],
    resources: &[Group],
    said: &str,
) -> Option<(usize, Quiet)> {
    // (Tests clean up after themselves.)
    let last = scope
        .iter()
        .rfind(|c| !c.internal && c.undelivered.is_none() && !c.operation.starts_with("Delete"));
    let read = last
        .filter(|c| !c.failed())
        .and_then(|c| Some((c.seq, of(c, scope, calls, runs, resources, said)?)));
    let late = last.is_some_and(|c| !c.failed() && empty::nothing(c));
    // (That nothing wrote what was read may be the trigger's doing.)
    match read {
        Some((_, Quiet::NoItem { ref written, .. })) if written.is_empty() => {
            trigger(scope, calls, late).or(read)
        }
        Some(_) => read,
        None => trigger(scope, calls, late),
    }
}

/// What is known of why `call`, of `scope`, found nothing.
pub fn of(
    call: &Call,
    scope: &[&Arc<Call>],
    calls: &[Arc<Call>],
    runs: &[Run],
    resources: &[Group],
    said: &str,
) -> Option<Quiet> {
    read(call, calls, runs, said).or_else(|| never_sent(call, scope, calls, runs, resources))
}

/// Where what `scope` meant for the queue `call` read went instead.
fn never_sent(
    call: &Call,
    scope: &[&Arc<Call>],
    calls: &[Arc<Call>],
    runs: &[Run],
    resources: &[Group],
) -> Option<Quiet> {
    if call.service != "sqs" || call.operation != "ReceiveMessage" || received(call) {
        return None;
    }
    let queue = name_of(call)?;
    let this = ResourceId::of_call(call, &queue);
    let got = |c: &Arc<Call>| {
        c.operation.starts_with("SendMessage") || (c.operation == "ReceiveMessage" && received(c))
    };
    if before(call, calls, runs, Some(&this)).any(got) {
        return None;
    }
    let sent = |service: &str, verb: &str| {
        scope
            .iter()
            .rev()
            .filter(|c| c.seq < call.seq && c.service == service && c.operation.starts_with(verb))
            .filter(|c| !c.internal && !c.failed())
            .filter_map(|c| Some(ResourceId::of_call(c, &name_of(c)?)))
            .collect::<Vec<_>>()
    };
    // (Of two the likeliest: the same name in another Region.)
    let mut near = sent("sqs", "SendMessage");
    near.retain(|q| *q != this && crate::diagnosis::alike(&q.name, &queue));
    near.sort_by_key(|q| q.name != queue);
    if let Some(to) = near.first() {
        let to = match to.name == queue {
            true => format!("{queue} ({})", to.region.clone()?),
            false => to.name.clone(),
        };
        return Some(Quiet::SentElsewhere { queue, to });
    }
    let topics = resources.iter().filter(|g| g.service == "sns");
    let unheard: Vec<_> = topics
        .flat_map(|g| g.items.iter().filter(|t| t.unheard).map(|t| t.key("sns")))
        .collect();
    let topic = sent("sns", "Publish")
        .into_iter()
        .find(|t| unheard.contains(t))?;
    Some(Quiet::Unheard {
        queue,
        topic: topic.name,
    })
}

pub(crate) fn json(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or_default()
}

fn read(call: &Call, calls: &[Arc<Call>], runs: &[Run], said: &str) -> Option<Quiet> {
    if let Some(quiet) = empty::of(call, calls, runs, said) {
        return Some(quiet);
    }
    let what = name_of(call)?;
    match (call.service.as_str(), call.operation.as_str()) {
        ("dynamodb", "GetItem") if no_item_in(call) => {
            let key = json(&call.request.body)["Key"].take();
            let names: Vec<String> = key.as_object()?.keys().cloned().collect();
            no_item(call, &what, &key_of(&key, &names)?, &names, calls, runs)
        }
        ("s3", "ListObjectsV2" | "ListObjects") => {
            (call.more && !call.path.contains("max-keys=")).then_some(Quiet::OnePage { what })
        }
        ("sqs", "ReceiveMessage") if !received(call) => no_message(call, what, calls, runs),
        _ => None,
    }
}

/// The calls before `call` that went to `id` (to anything, when not said) and
/// were not undone before it, the latest first.
pub(crate) fn before<'a>(
    call: &'a Call,
    calls: &'a [Arc<Call>],
    runs: &'a [Run],
    id: Option<&ResourceId>,
) -> impl Iterator<Item = &'a Arc<Call>> + use<'a> {
    let id = id.cloned();
    calls.iter().rev().filter(move |c| {
        c.seq < call.seq
            && (c.generation == call.generation
                || runs.iter().any(|r| Some(r.id) == c.run && !r.undone))
            && !c.failed()
            && c.undelivered.is_none()
            && id.as_ref().is_none_or(|id| c.touches(id))
    })
}

/// An item's key as a call's target says it: `id="o-1"`.
pub(crate) fn key_of(item: &Value, names: &[String]) -> Option<String> {
    let parts: Option<Vec<String>> = names
        .iter()
        .map(|name| {
            let value = item.get(name.as_str())?.as_object()?;
            let (kind, value) = value.iter().next()?;
            Some(match (kind.as_str(), value.as_str()) {
                ("S", Some(s)) => format!("{name}={s:?}"),
                (_, Some(s)) => format!("{name}={s}"),
                _ => return None,
            })
        })
        .collect();
    parts.map(|p| p.join(", "))
}

/// The items of `table` a call wrote or deleted: the key of each, and whether
/// it is there since.
pub(crate) fn changes(c: &Call, table: &str, names: &[String]) -> Vec<(String, bool)> {
    let body = json(&c.request.body);
    let one = match c.operation.as_str() {
        "PutItem" => key_of(&body["Item"], names).map(|k| (k, true)),
        "UpdateItem" => key_of(&body["Key"], names).map(|k| (k, true)),
        "DeleteItem" => key_of(&body["Key"], names).map(|k| (k, false)),
        _ => None,
    };
    let batch = body["RequestItems"][table].as_array();
    one.into_iter()
        .chain(batch.into_iter().flatten().filter_map(|r| {
            key_of(&r["PutRequest"]["Item"], names)
                .map(|k| (k, true))
                .or_else(|| key_of(&r["DeleteRequest"]["Key"], names).map(|k| (k, false)))
        }))
        .collect()
}

/// Whether an answer of `GetItem` holds none.
pub(crate) fn no_item_in(call: &Call) -> bool {
    let answer = json(&call.response.body);
    answer.is_object() && answer["Item"].is_null()
}

/// No item of `table` has the key `wanted`, of the attributes `names`: what
/// was written there.
pub(crate) fn no_item(
    call: &Call,
    table: &str,
    wanted: &str,
    names: &[String],
    calls: &[Arc<Call>],
    runs: &[Run],
) -> Option<Quiet> {
    let id = ResourceId::of_call(call, table);
    let mut gone: Vec<String> = Vec::new();
    let mut written: Vec<String> = Vec::new();
    for c in before(call, calls, runs, Some(&id)).take(500) {
        for (key, put) in changes(c, table, names) {
            // (The latest first: what was deleted since is not there.)
            if gone.contains(&key) || written.contains(&key) {
                continue;
            }
            if put { &mut written } else { &mut gone }.push(key);
        }
    }
    // It was there, and has expired or was deleted some other way.
    if written.iter().any(|k| k == wanted) {
        return None;
    }
    written.sort_by_key(|k| !crate::diagnosis::alike(k, wanted));
    written.truncate(3);
    Some(Quiet::NoItem {
        table: table.into(),
        key: wanted.into(),
        written,
    })
}

/// Whether an answer of `ReceiveMessage` holds a message.
pub(crate) fn received(call: &Call) -> bool {
    call.response.body.contains("ReceiptHandle")
}

fn no_message(call: &Call, queue: String, calls: &[Arc<Call>], runs: &[Run]) -> Option<Quiet> {
    let id = ResourceId::of_call(call, &queue);
    let earlier: Vec<_> = before(call, calls, runs, Some(&id)).take(500).collect();
    let at = earlier
        .iter()
        .position(|c| c.operation.starts_with("SendMessage"))?;
    let sent = earlier[at];
    let function = calls
        .iter()
        .filter(|c| c.internal && c.operation == "Invoke" && c.undelivered.is_none())
        .find(|c| sent.id != 0 && c.parent == Some(sent.id))
        .and_then(|c| name_of(c));
    if let Some(function) = function {
        return Some(Quiet::Taken { queue, function });
    }
    let since = &earlier[..at];
    if since
        .iter()
        .any(|c| c.operation.starts_with("DeleteMessage") || c.operation == "PurgeQueue")
    {
        return None;
    }
    if since
        .iter()
        .any(|c| c.operation == "ReceiveMessage" && received(c))
    {
        return Some(Quiet::InFlight { queue });
    }
    // The message's own delay, else its queue's as it was last set.
    let seconds = |v: &Value| v.as_u64().or_else(|| v.as_str()?.parse().ok());
    let body = json(&sent.request.body);
    let delay = seconds(&body["DelaySeconds"]).or_else(|| {
        earlier
            .iter()
            .filter(|c| matches!(c.operation.as_str(), "CreateQueue" | "SetQueueAttributes"))
            .find_map(|c| seconds(&json(&c.request.body)["Attributes"]["DelaySeconds"]))
    })?;
    let waited = (call.at_ms + call.ms).saturating_sub(sent.at_ms);
    (waited < delay * 1000).then_some(Quiet::Delayed {
        queue,
        seconds: delay,
    })
}

/// A trigger of something `scope` sent to that did not pass it on: it is
/// disabled, or `late`, where nothing came of it, made after what was sent.
fn trigger(scope: &[&Arc<Call>], calls: &[Arc<Call>], late: bool) -> Option<(usize, Quiet)> {
    struct Mapping {
        id: String,
        source: String,
        region: Option<String>,
        function: String,
        on: bool,
        /// When it was made, if it starts at what comes next.
        latest: Option<usize>,
    }
    let last = scope.last()?;
    let generation = last.generation;
    let end = last.seq;
    let mut mappings: Vec<Mapping> = Vec::new();
    for c in calls
        .iter()
        .filter(|c| {
            c.seq <= end && c.service == "lambda" && c.generation == generation && !c.failed()
        })
        .filter(|c| c.operation.ends_with("EventSourceMapping"))
    {
        let (asked, answer) = (json(&c.request.body), json(&c.response.body));
        let said = |name: &str| answer[name].as_str().unwrap_or_default().to_string();
        let id = said("UUID");
        let on = asked["Enabled"].as_bool();
        match c.operation.as_str() {
            "CreateEventSourceMapping" => mappings.push(Mapping {
                id,
                source: said("EventSourceArn"),
                region: c.region.clone(),
                function: delivery::name(&said("FunctionArn")).to_string(),
                on: on.unwrap_or(true),
                latest: (asked["StartingPosition"] == "LATEST").then_some(c.seq),
            }),
            "UpdateEventSourceMapping" => {
                if let (Some(m), Some(on)) = (mappings.iter_mut().find(|m| m.id == id), on) {
                    m.on = on;
                }
            }
            "DeleteEventSourceMapping" => mappings.retain(|m| m.id != id),
            _ => {}
        }
    }
    mappings.into_iter().find_map(|m| {
        let source = delivery::name(&m.source).to_string();
        let sent = scope.iter().rfind(|c| {
            c.service == delivery::service(&m.source)
                && c.region == m.region
                && c.undelivered.is_none()
                && !c.failed()
                && !matches!(
                    c.operation.as_str(),
                    "UpdateTable"
                        | "UpdateShardCount"
                        | "UpdateTimeToLive"
                        | "UpdateContinuousBackups"
                )
                && ["Send", "Put", "Update", "BatchWrite", "TransactWrite"]
                    .iter()
                    .any(|verb| c.operation.starts_with(verb))
                && name_of(c).or_else(|| empty::stream(c)).as_deref() == Some(&source)
        })?;
        let function = m.function;
        let quiet = if !m.on {
            Quiet::Off { function, source }
        } else if late && m.latest.is_some_and(|made| sent.seq < made) {
            Quiet::Late { function, source }
        } else {
            return None;
        };
        Some((sent.seq, quiet))
    })
}
