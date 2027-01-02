//! What an earlier run left in the account, and this one met: the table it
//! made and never deleted, the message nobody took, the function that still
//! runs the code it was given then. An account keeps what is done to it, so
//! code that was put right may fail of what the wrong code did.
//!
//! Facts from the calls Lenslet recorded, and only where this run shows it
//! meant to start without them: it makes the same thing, or sends and writes
//! its own beside them. What another command set up on purpose is no leftover.

use std::{collections::HashSet, sync::Arc};

use serde_json::Value;

use crate::{
    delivery,
    diagnosis::{Cause, name_of, object_of},
    functions,
    quiet::{changes, json},
    session::{Call, ResourceId, Run},
};

#[derive(Clone, Debug, PartialEq)]
pub struct Left {
    pub kind: Kind,
    /// What it is in, or is itself: a table, a queue, a function.
    pub name: String,
    /// The call that left it.
    pub seq: usize,
    pub at_ms: u64,
    /// The run that made that call; `None` for a call outside the terminal.
    pub run: Option<u64>,
    pub command: Option<String>,
    /// To go back to before that run is the way on: it was this very command,
    /// or it failed. (Another that went well may have set up what this needs.)
    pub again: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    /// This run could not make it: it is there.
    Exists,
    /// This run could not make the function's trigger: it is there.
    Trigger,
    /// This run could not delete the bucket: an object is in it.
    NotEmpty { key: String },
    /// A condition of this run's failed on an item that was there.
    Item { key: String },
    /// The message received was not this run's.
    Message,
    /// So many of the items or objects read were not this run's.
    Read { count: usize },
    /// A rule that sends the same events to the same place as this run's.
    Rule { to: String },
    /// The function's code was set then, and not since.
    Code,
    /// The role's permissions were.
    Role,
}

impl Left {
    /// Whether it is said beside the reason, and is not one itself.
    pub fn beside(&self) -> bool {
        matches!(self.kind, Kind::Code | Kind::Role)
    }

    /// Whether no call failed of it: known of what was read last.
    pub fn quiet(&self) -> bool {
        matches!(
            self.kind,
            Kind::Message | Kind::Read { .. } | Kind::Rule { .. }
        )
    }

    pub fn title(&self, zh: bool) -> String {
        let name = &self.name;
        match (&self.kind, zh) {
            (Kind::Exists, true) => format!("{name} 已经在账户里了"),
            (Kind::Exists, false) => format!("{name} is already in the account"),
            (Kind::Trigger, true) => format!("{name} 的这个触发器已经在账户里了"),
            (Kind::Trigger, false) => format!("This trigger of {name} is already in the account"),
            (Kind::NotEmpty { key }, true) => format!("{name} 里还有以前的 {key}"),
            (Kind::NotEmpty { key }, false) => format!("{name} still holds {key} from before"),
            (Kind::Item { key }, true) => format!("{name} 里已经有 {key} 这一条"),
            (Kind::Item { key }, false) => format!("{name} already has an item with {key}"),
            (Kind::Message, true) => format!("从 {name} 收到的是以前的消息"),
            (Kind::Message, false) => format!("The message received from {name} is an earlier one"),
            (Kind::Read { count }, true) => format!("从 {name} 读到的有 {count} 条是以前的"),
            (Kind::Read { count: 1 }, false) => {
                format!("1 of what was read from {name} is from before")
            }
            (Kind::Read { count }, false) => {
                format!("{count} of what was read from {name} are from before")
            }
            (Kind::Rule { to }, true) => format!("以前的规则 {name} 也在向 {to} 投递"),
            (Kind::Rule { to }, false) => format!("The earlier rule {name} delivers to {to} too"),
            (Kind::Code, true) => format!("{name} 的代码这次没有更新"),
            (Kind::Code, false) => format!("This run did not update the code of {name}"),
            (Kind::Role, true) => format!("{name} 的权限这次没有更新"),
            (Kind::Role, false) => format!("This run did not update the permissions of {name}"),
        }
    }

    /// Who left it, and when (`at`, as the window or the command line says a
    /// time).
    pub fn reason(&self, zh: bool, at: &str) -> String {
        let who = match &self.command {
            Some(command) => format!("“{}”", command.trim()),
            None if zh => "终端以外的调用".into(),
            None => "A call outside the terminal".into(),
        };
        let did = match (&self.kind, zh) {
            (Kind::Exists | Kind::Trigger | Kind::Rule { .. }, true) => "创建了它，之后没有删除",
            (Kind::Exists | Kind::Trigger | Kind::Rule { .. }, false) => {
                "made it, and nothing has deleted it since"
            }
            (Kind::NotEmpty { .. }, true) => "放入了它，之后没有删除",
            (Kind::NotEmpty { .. }, false) => "put it there, and nothing has deleted it since",
            (Kind::Item { .. }, true) => "写入了它",
            (Kind::Item { .. }, false) => "wrote it",
            (Kind::Message, true) => "发出了它，之后没有删除",
            (Kind::Message, false) => "sent it, and nothing has deleted it since",
            (Kind::Read { count: 1 }, true) => "写入了它",
            (Kind::Read { count: 1 }, false) => "wrote it",
            (Kind::Read { .. }, true) => "写入了最早的一条",
            (Kind::Read { .. }, false) => "wrote the oldest",
            (Kind::Code, true) => "放上了现在的代码",
            (Kind::Code, false) => "put the code there that runs now",
            (Kind::Role, true) => "设置了现在的权限",
            (Kind::Role, false) => "gave it the permissions it has now",
        };
        if zh {
            format!("{who}在 {at} {did}。")
        } else {
            format!("{who} {did} ({at}).")
        }
    }
}

/// How far back is looked, in calls to the same thing.
const FAR: usize = 500;

/// What stands in the account as `call` meets it.
struct Past<'a> {
    call: &'a Call,
    calls: &'a [Arc<Call>],
    runs: &'a [Run],
}

impl<'a> Past<'a> {
    fn run(&self, c: &Call) -> Option<&'a Run> {
        self.runs.iter().find(|r| Some(r.id) == c.run)
    }

    /// Whether what `c` did was not undone before `call`.
    fn stands(&self, c: &Call) -> bool {
        c.generation == self.call.generation || self.run(c).is_some_and(|r| !r.undone)
    }

    fn own(&self, c: &Call) -> bool {
        c.run == self.call.run
    }

    /// The calls before it that went well and still count, the latest first.
    fn before(&self) -> impl Iterator<Item = &'a Arc<Call>> + '_ {
        self.calls
            .iter()
            .rev()
            .filter(|c| c.seq < self.call.seq && !c.failed() && c.undelivered.is_none())
            .filter(|c| self.stands(c))
    }

    /// Those of them to the resource `id`.
    fn to<'s>(&'s self, id: &'s ResourceId) -> impl Iterator<Item = &'a Arc<Call>> + 's {
        self.before().filter(move |c| c.touches(id)).take(FAR)
    }

    fn left(&self, kind: Kind, name: String, by: &Call) -> Option<Left> {
        if self.own(by) {
            return None;
        }
        let run = self.run(by);
        // (A run the list no longer holds cannot be told of.)
        if by.run.is_some() && run.is_none() {
            return None;
        }
        let this = self.run(self.call);
        Some(Left {
            kind,
            name,
            seq: by.seq,
            at_ms: by.at_ms,
            run: by.run,
            command: run.map(|r| r.command.clone()),
            again: run.is_some_and(|r| {
                r.exit.is_some_and(|e| e != 0)
                    || this.is_some_and(|t| t.command.trim() == r.command.trim())
            }),
        })
    }
}

/// Whether an error says that what is to be made is there already.
fn exists(call: &Call) -> bool {
    let Some(failure) = &call.failure else {
        return false;
    };
    let message = failure.message.as_deref().unwrap_or_default();
    ["Create", "Put", "Add"]
        .iter()
        .any(|verb| call.operation.starts_with(verb))
        && (failure.code.contains("Exists")
            || failure.code.contains("AlreadyOwned")
            || message.to_ascii_lowercase().contains("already exist"))
}

/// What `call` failed of, when an earlier run left it.
pub fn met(call: &Call, calls: &[Arc<Call>], runs: &[Run]) -> Option<Left> {
    let failure = call.failure.as_ref()?;
    let past = Past { call, calls, runs };
    let name = name_of(call)?;
    if exists(call) {
        // What tells one of several of the same thing apart.
        let which = |c: &Call| {
            let body = json(&c.request.body);
            ["EventSourceArn", "StatementId"].map(|field| body[field].as_str().map(String::from))
        };
        let by = past.before().find(|c| {
            c.service == call.service
                && c.operation == call.operation
                && c.region == call.region
                && c.target == call.target
                && which(c) == which(call)
        })?;
        let kind = match call.operation.as_str() {
            "CreateEventSourceMapping" => Kind::Trigger,
            _ => Kind::Exists,
        };
        return past.left(kind, name, by);
    }
    match (call.service.as_str(), failure.code.as_str()) {
        ("s3", "BucketNotEmpty") => {
            let (own, mut old) = objects(&past, &name, |_| true);
            // (One of its own is in it as well: its code would fail anyway.)
            let (key, by) = old.pop().filter(|_| !own)?;
            past.left(Kind::NotEmpty { key }, name, by)
        }
        ("dynamodb", "ConditionalCheckFailedException") => {
            let req = json(&call.request.body);
            let expr = req["ConditionExpression"].as_str()?;
            if !expr.to_ascii_lowercase().contains("attribute_not_exists") {
                return None;
            }
            let item_val = if req["Key"].is_object() {
                &req["Key"]
            } else {
                &req["Item"]
            };
            let key_names = crate::empty::schema(&name, call, calls, runs)
                .map(|s| crate::empty::keys(&s))
                .filter(|k| !k.is_empty());
            let (key, by) = if let Some(names) = key_names
                && let Some(key) = crate::quiet::key_of(item_val, &names)
            {
                let id = ResourceId::of_call(call, &name);
                let by = past
                    .to(&id)
                    .find(|c| changes(c, &name, &names).into_iter().any(|(k, _)| k == key))?;
                if changes(by, &name, &names)
                    .into_iter()
                    .find(|(k, _)| k == &key)
                    .is_some_and(|(_, put)| !put)
                {
                    return None;
                }
                (key, by)
            } else {
                let (_, key) = call.target.as_deref()?.split_once(" · ")?;
                let by = past.before().find(|c| {
                    matches!(
                        c.operation.as_str(),
                        "PutItem" | "UpdateItem" | "DeleteItem"
                    ) && c.region == call.region
                        && c.target == call.target
                })?;
                if by.operation == "DeleteItem" {
                    return None;
                }
                (key.to_string(), by)
            };
            past.left(Kind::Item { key }, name, by)
        }
        _ => None,
    }
}

/// Whether this run put objects in the bucket that are there, and those
/// others did, the latest first; of the keys `among` holds.
fn objects<'a>(
    past: &Past<'a>,
    bucket: &str,
    among: impl Fn(&str) -> bool,
) -> (bool, Vec<(String, &'a Arc<Call>)>) {
    let mut known = HashSet::new();
    let mut own = false;
    let mut old = Vec::new();
    let id = ResourceId::of_call(past.call, bucket);
    for c in past.to(&id) {
        let put = match c.operation.as_str() {
            "PutObject" | "CopyObject" | "CompleteMultipartUpload" => true,
            "DeleteObject" => false,
            "DeleteObjects" => {
                known.extend(between(&c.request.body, "<Key>", "</Key>").map(String::from));
                continue;
            }
            _ => continue,
        };
        let Some((_, key)) = object_of(c).filter(|(b, _)| b == bucket) else {
            continue;
        };
        if !known.insert(key.clone()) || !put || !among(&key) {
            continue;
        }
        if past.own(c) {
            own = true;
        } else {
            old.push((key, c));
        }
    }
    (own, old)
}

fn between<'t>(
    text: &'t str,
    from: &'static str,
    to: &'static str,
) -> impl Iterator<Item = &'t str> {
    text.split(from)
        .skip(1)
        .filter_map(move |rest| Some(rest.split_once(to)?.0))
}

/// What the last thing `scope` read holds of an earlier run's beside its own,
/// else a rule of an earlier run's that repeats what this one's does.
pub fn found(scope: &[&Arc<Call>], calls: &[Arc<Call>], runs: &[Run]) -> Option<(usize, Left)> {
    let last = scope
        .iter()
        .rfind(|c| !c.internal && c.undelivered.is_none() && !c.operation.starts_with("Delete"))
        .filter(|c| !c.failed())?;
    let past = Past {
        call: last,
        calls,
        runs,
    };
    let read = match (last.service.as_str(), last.operation.as_str()) {
        ("sqs", "ReceiveMessage") => message(&past),
        ("dynamodb", "Scan" | "Query") => items(&past),
        ("s3", "ListObjectsV2" | "ListObjects") => {
            let bucket = name_of(last)?;
            let listed: HashSet<_> = between(&last.response.body, "<Key>", "</Key>").collect();
            let (own, old) = objects(&past, &bucket, |key| listed.contains(key));
            old.last()
                .filter(|_| own)
                .and_then(|(_, by)| past.left(Kind::Read { count: old.len() }, bucket, by))
        }
        _ => None,
    };
    read.map(|left| (last.seq, left))
        .or_else(|| rule(scope, &past))
}

/// The ids of the messages an answer names.
fn message_ids(body: &str) -> impl Iterator<Item = &str> {
    body.split("MessageId").skip(1).filter_map(|rest| {
        let rest = rest.trim_start_matches(['"', ':', ' ', '>', '\\']);
        let id = rest.get(..36)?;
        id.bytes()
            .all(|b| b.is_ascii_hexdigit() || b == b'-')
            .then_some(id)
    })
}

fn message(past: &Past) -> Option<Left> {
    let queue = name_of(past.call)?;
    let id = ResourceId::of_call(past.call, &queue);
    let got: HashSet<_> = message_ids(&past.call.response.body).collect();
    let sent = || {
        past.to(&id)
            .filter(|c| c.operation.starts_with("SendMessage"))
    };
    if got.is_empty() || !sent().any(|c| past.own(c)) {
        return None;
    }
    let by = sent()
        .filter(|c| !past.own(c))
        .filter(|c| message_ids(&c.response.body).any(|id| got.contains(id)))
        .last()?;
    past.left(Kind::Message, queue, by)
}

fn items(past: &Past) -> Option<Left> {
    let table = name_of(past.call)?;
    let id = ResourceId::of_call(past.call, &table);
    let made = past
        .to(&id)
        .find(|c| c.operation == "CreateTable")
        .map(|c| json(&c.request.body))?;
    let names: Vec<String> = made["KeySchema"]
        .as_array()?
        .iter()
        .filter_map(|k| k["AttributeName"].as_str().map(String::from))
        .collect();
    // What was read; of a count, all there is.
    let request = json(&past.call.request.body);
    let answer = json(&past.call.response.body);
    let read: Option<HashSet<String>> = match answer["Items"].as_array() {
        Some(items) => Some(
            items
                .iter()
                .filter_map(|item| crate::quiet::key_of(item, &names))
                .collect(),
        ),
        None if request["Select"] == "COUNT"
            && past.call.operation == "Scan"
            && request["FilterExpression"].is_null() =>
        {
            None
        }
        None => return None,
    };
    let mut known = HashSet::new();
    let mut own = false;
    let mut old: Vec<&Arc<Call>> = Vec::new();
    for c in past.to(&id) {
        for (key, put) in changes(c, &table, &names) {
            if !known.insert(key.clone())
                || !put
                || read.as_ref().is_some_and(|read| !read.contains(&key))
            {
                continue;
            }
            if past.own(c) {
                own = true;
            } else {
                old.push(c);
            }
        }
    }
    let by = old.last().filter(|_| own)?;
    past.left(Kind::Read { count: old.len() }, table, by)
}

/// The rules that stand, each with who put it last and where it sends to.
struct Rule<'a> {
    bus: String,
    name: String,
    put: &'a Arc<Call>,
    on: bool,
    /// By their ids.
    targets: Vec<(String, String)>,
}

fn rules<'a>(past: &Past<'a>) -> Vec<Rule<'a>> {
    let mut rules: Vec<Rule> = Vec::new();
    let mut each: Vec<_> = past.before().filter(|c| c.service == "events").collect();
    each.reverse();
    for c in each.into_iter().filter(|c| c.region == past.call.region) {
        let body = json(&c.request.body);
        let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
        let bus = match delivery::name(&text(&body["EventBusName"])) {
            "" => "default".to_string(),
            bus => bus.to_string(),
        };
        let name = match text(&body["Rule"]) {
            rule if rule.is_empty() => text(&body["Name"]),
            rule => rule,
        };
        let at = rules.iter().position(|r| r.bus == bus && r.name == name);
        match (c.operation.as_str(), at) {
            ("PutRule", at) => {
                // (One on a schedule alone sends no event on.)
                let on = body["State"] != "DISABLED" && body["EventPattern"].is_string();
                match at {
                    Some(at) => (rules[at].put, rules[at].on) = (c, on),
                    None => rules.push(Rule {
                        bus,
                        name,
                        put: c,
                        on,
                        targets: Vec::new(),
                    }),
                }
            }
            ("DeleteRule", Some(at)) => drop(rules.remove(at)),
            ("DisableRule", Some(at)) => rules[at].on = false,
            ("EnableRule", Some(at)) => rules[at].on = true,
            ("PutTargets", Some(at)) => {
                for target in body["Targets"].as_array().into_iter().flatten() {
                    let id = text(&target["Id"]);
                    rules[at].targets.retain(|t| t.0 != id);
                    rules[at].targets.push((id, text(&target["Arn"])));
                }
            }
            ("RemoveTargets", Some(at)) => {
                let gone = body["Ids"].as_array().cloned().unwrap_or_default();
                rules[at]
                    .targets
                    .retain(|t| !gone.iter().any(|g| *g == t.0));
            }
            _ => {}
        }
    }
    rules.retain(|r| r.on);
    rules
}

/// An earlier run's rule that sent on an event of this run's a second time.
fn rule(scope: &[&Arc<Call>], past: &Past) -> Option<(usize, Left)> {
    if !scope.iter().any(|c| c.operation == "PutEvents") {
        return None;
    }
    let rules = rules(past);
    let (own, old): (Vec<_>, Vec<_>) = rules.iter().partition(|r| past.own(r.put));
    for put in scope
        .iter()
        .filter(|c| c.operation == "PutEvents" && !c.failed() && c.id != 0)
    {
        let events = json(&put.request.body)["Entries"]
            .as_array()
            .map_or(0, Vec::len);
        for rule in &old {
            for (_, arn) in &rule.targets {
                let to = delivery::name(arn);
                let ours = own
                    .iter()
                    .filter(|r| r.bus == rule.bus)
                    .flat_map(|r| &r.targets)
                    .filter(|t| t.1 == *arn)
                    .count();
                let came: usize = past
                    .calls
                    .iter()
                    .filter(|c| c.internal && c.undelivered.is_none() && !c.failed())
                    .filter(|c| {
                        c.service == delivery::service(arn) && name_of(c).as_deref() == Some(to)
                    })
                    // (What two rules send to one queue goes in one batch, of
                    // neither: it is this call's if it came while it ran.)
                    .filter(|c| match c.parent {
                        Some(parent) => parent == put.id,
                        None => (put.at_ms..=put.at_ms + put.ms).contains(&c.at_ms),
                    })
                    .map(|c| {
                        json(&c.request.body)["Entries"]
                            .as_array()
                            .map_or(1, Vec::len)
                    })
                    .sum();
                if ours > 0 && came > ours * events {
                    let kind = Kind::Rule { to: to.into() };
                    let left = past.left(kind, rule.name.clone(), rule.put)?;
                    return Some((put.seq, left));
                }
            }
        }
    }
    None
}

/// What a failure happened in that this command itself sets up, and did not
/// this time: the function whose code failed, the role that was not allowed.
/// (`chain`: the calls from the command's own down to the failure.)
pub fn stale(
    chain: &[&Arc<Call>],
    cause: &Cause,
    calls: &[Arc<Call>],
    runs: &[Run],
) -> Option<Left> {
    let call = chain.last()?;
    let past = Past { call, calls, runs };
    let of = |kind: Kind, service: &str, name: &str, sets: &[&str]| {
        // (IAM is of no Region.)
        let region = call.region.as_deref().filter(|_| service != "iam");
        let id = ResourceId::new(service, region, name);
        let by = past.to(&id).find(|c| sets.contains(&&*c.operation))?;
        let left = past.left(kind, name.into(), by)?;
        // It is this command that sets it up, or it tried to and was refused:
        // for something the same run had made.
        let tried = past.calls.iter().any(|c| {
            c.run == call.run
                && c.seq < call.seq
                && exists(c)
                && met(c, calls, runs).is_some_and(|met| met.run == left.run)
        });
        let command = |run| {
            runs.iter()
                .find(|r| Some(r.id) == run)
                .map(|r| r.command.trim())
        };
        (tried || command(left.run).is_some_and(|c| Some(c) == command(call.run))).then_some(left)
    };
    match cause {
        Cause::NotAllowed {
            role: Some(role), ..
        } => of(
            Kind::Role,
            "iam",
            role,
            &[
                "CreateRole",
                "PutRolePolicy",
                "AttachRolePolicy",
                "DeleteRolePolicy",
                "DetachRolePolicy",
            ],
        ),
        // (More time, memory or capacity is not in its code.)
        Cause::TimedOut { .. } | Cause::OutOfMemory { .. } | Cause::Throttled { .. } => None,
        _ => {
            let (function, _) = chain.iter().rev().find_map(|c| functions::invoked(c))?;
            of(
                Kind::Code,
                "lambda",
                &function,
                &["CreateFunction", "UpdateFunctionCode"],
            )
        }
    }
}
