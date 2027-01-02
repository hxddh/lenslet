//! What is wrong with a request AWS refused. Its own words often do not say:
//! "The conditional request failed" names no condition, "The provided key
//! element does not match the schema" no key. The request is held against
//! what the calls Lenslet recorded say of the table, the item, the queue;
//! where they do not settle it, nothing is said and AWS's words stand.

use std::sync::Arc;

use serde_json::Value;

use crate::{
    delivery,
    diagnosis::name_of,
    empty::{self, Condition, Item, Op, conditions, items, keys, kind, kind_zh, schema, tokens},
    quiet::{before, json, key_of},
    session::{Call, ResourceId, Run},
};

/// As many names as are listed.
const LISTED: usize = 6;

#[derive(Clone, Debug, PartialEq)]
pub struct Refused {
    /// What sort of mistake it is, whatever the names in it: to know it again
    /// in another run.
    pub kind: &'static str,
    /// In English and in Chinese.
    title: [String; 2],
    reason: [String; 2],
}

impl Refused {
    pub fn title(&self, zh: bool) -> &str {
        &self.title[usize::from(zh)]
    }

    /// Empty where AWS's own words say the rest.
    pub fn reason(&self, zh: bool) -> &str {
        &self.reason[usize::from(zh)]
    }
}

fn say<T: Into<String>, R: Into<String>>(
    kind: &'static str,
    title: [T; 2],
    reason: [R; 2],
) -> Option<Refused> {
    Some(Refused {
        kind,
        title: title.map(Into::into),
        reason: reason.map(Into::into),
    })
}

/// What is wrong with the request `call` made, where that is known.
pub fn of(call: &Call, calls: &[Arc<Call>], runs: &[Run]) -> Option<Refused> {
    let failure = call.failure.as_ref()?;
    let code = failure.code.rsplit('#').next().unwrap_or_default();
    let message = failure.message.as_deref().unwrap_or_default();
    let seen = Seen { call, calls, runs };
    let request = json(&call.request.body);
    if let Some(many) = too_many(call, &request) {
        return Some(many);
    }
    match call.service.as_str() {
        "dynamodb" => match code {
            "TransactionCanceledException" => seen.transaction(&request),
            "ConditionalCheckFailedException" => {
                seen.condition(&request, &json(&call.response.body)["Item"])
            }
            _ => seen.table(&request, message),
        },
        "sqs" => seen.queue(&request, code, message),
        "sns" => message
            .contains("TopicArn or TargetArn Reason: no value")
            .then(|| {
                say(
                    "topic",
                    ["No topic was given to publish to", "没有给出要发布到哪个主题"],
                    [
                        "TopicArn was left out, or had no value.",
                        "TopicArn 没有传，或者是空值。",
                    ],
                )
            })?,
        "s3" => seen.bucket(code),
        "lambda" => seen.function(&request, code, message),
        "secretsmanager" => message
            .contains("already scheduled for deletion")
            .then(|| {
                let name = name_of(call)?;
                say(
                    "deleted",
                    [
                        format!("{name} is waiting to be deleted"),
                        format!("{name} 正在等待删除"),
                    ],
                    [
                        "Its name is taken until then. Bring it back with RestoreSecret, or delete it with ForceDeleteWithoutRecovery.",
                        "在那之前名字仍被占用。用 RestoreSecret 恢复它，或删除时加上 ForceDeleteWithoutRecovery。",
                    ],
                )
            })?,
        "ssm" if code == "ParameterAlreadyExists" => {
            let name = request["Name"].as_str()?;
            say(
                "exists",
                [
                    format!("{name} is there already"),
                    format!("{name} 已经存在"),
                ],
                [
                    "Give Overwrite to change its value.",
                    "要改它的值，请加上 Overwrite。",
                ],
            )
        }
        "events" if code == "MalformedDetail" => say(
            "detail",
            ["The event's Detail is not JSON", "事件的 Detail 不是 JSON"],
            [
                "It has to be a JSON object, as text.",
                "它必须是写成文本的 JSON 对象。",
            ],
        ),
        "ses" if message.contains("not verified") => {
            let who = message.rsplit_once(": ")?.1.trim();
            who.contains(['@', '.']).then_some(())?;
            say(
                "unverified",
                [
                    format!("SES has not verified {who}"),
                    format!("SES 还没有验证 {who}"),
                ],
                [
                    "In its sandbox SES sends only from and to addresses that are verified (VerifyEmailIdentity).",
                    "在沙盒里，SES 的发件和收件地址都要先验证（VerifyEmailIdentity）。",
                ],
            )
        }
        "kinesis" => {
            let (shard, rest) = message
                .strip_prefix("Could not find shard ")?
                .split_once(" in stream ")?;
            let stream = rest.split(' ').next()?;
            say(
                "shard",
                [
                    format!("{stream} has no shard {shard}"),
                    format!("{stream} 里没有分片 {shard}"),
                ],
                [
                    "Take its name from ListShards: they go like shardId-000000000000.",
                    "分片名要从 ListShards 取，形如 shardId-000000000000。",
                ],
            )
        }
        "states" => state(&request, message),
        _ => None,
    }
}

/// More in one call than it takes.
fn too_many(call: &Call, request: &Value) -> Option<Refused> {
    let len = |v: &Value| v.as_array().map_or(0, Vec::len);
    let each = |of: &dyn Fn(&Value) -> usize| {
        let tables = request["RequestItems"].as_object();
        tables.map_or(0, |t| t.values().map(of).sum())
    };
    let (given, most) = match (call.service.as_str(), call.operation.as_str()) {
        ("dynamodb", "BatchWriteItem") => (each(&len), 25),
        ("dynamodb", "BatchGetItem") => (each(&|t| len(&t["Keys"])), 100),
        ("dynamodb", "TransactWriteItems" | "TransactGetItems") => {
            (len(&request["TransactItems"]), 100)
        }
        ("sqs", "SendMessageBatch" | "DeleteMessageBatch") => (len(&request["Entries"]), 10),
        ("events", "PutEvents") => (len(&request["Entries"]), 10),
        ("kinesis", "PutRecords") => (len(&request["Records"]), 500),
        _ => return None,
    };
    if given <= most {
        return None;
    }
    let op = &call.operation;
    say(
        "too many",
        [
            format!("{op} takes {most} at a time, and was given {given}"),
            format!("{op} 一次最多 {most} 条，这次给了 {given} 条"),
        ],
        [
            format!("Send them in groups of {most} or fewer."),
            format!("分批发送，每批不超过 {most} 条。"),
        ],
    )
}

/// A state machine that goes to a state it does not have.
fn state(request: &Value, message: &str) -> Option<Refused> {
    let (_, rest) = message.split_once("Missing 'Next' target: ")?;
    let (name, rest) = rest.split_once(" at /")?;
    let place = rest.split([',', '\'', ' ']).next()?;
    let machine = json(request["definition"].as_str()?);
    let states: Vec<String> = machine["States"].as_object()?.keys().cloned().collect();
    say(
        "state",
        [
            format!("The state machine has no state {name}"),
            format!("状态机里没有 {name} 这个状态"),
        ],
        [
            format!("{place} names it. Its states: {}.", list(&states, false)),
            format!("{place} 指向了它。现有的状态：{}。", list(&states, true)),
        ],
    )
}

/// `a, b, c`.
fn list(names: &[String], zh: bool) -> String {
    let shown = names[..names.len().min(LISTED)].join(if zh { "、" } else { ", " });
    match names.len() > LISTED {
        true => shown + "…",
        false => shown,
    }
}

/// A key's attributes: `pk and sk`.
fn both(names: &[String], zh: bool) -> String {
    names.join(if zh { " 和 " } else { " and " })
}

/// The text of `message` after `start`, up to a blank.
fn after<'a>(message: &'a str, start: &str) -> Option<&'a str> {
    let (_, rest) = message.split_once(start)?;
    let word = rest.split([' ', ',', '}', '\n']).next()?;
    let word = word.trim_end_matches(['.', ']']);
    (!word.is_empty()).then_some(word)
}

/// An attribute's name as an expression gives it, `#status` too.
fn attribute<'a>(token: &'a str, request: &'a Value) -> Option<&'a str> {
    let starts = |c: char| c.is_alphabetic() || c == '_';
    match token.starts_with('#') {
        true => request["ExpressionAttributeNames"][token].as_str(),
        false => token.starts_with(starts).then_some(token),
    }
}

struct Seen<'a> {
    call: &'a Call,
    calls: &'a [Arc<Call>],
    runs: &'a [Run],
}

impl Seen<'_> {
    fn schema(&self, table: &str) -> Option<Value> {
        schema(table, self.call, self.calls, self.runs)
    }

    /// The item at `key`, as the calls wrote it.
    fn item(&self, table: &str, names: &[String], key: &str) -> Option<Item> {
        items(table, names, self.call, self.calls, self.runs)
            .into_iter()
            .find(|i| i.key == key)
    }

    /// The item an update is of.
    fn updated(&self, request: &Value) -> Option<Item> {
        let names: Vec<String> = request["Key"].as_object()?.keys().cloned().collect();
        let table = delivery::name(request["TableName"].as_str()?);
        let item = self.item(table, &names, &key_of(&request["Key"], &names)?)?;
        item.whole.then_some(item)
    }

    // -- DynamoDB: conditions ----------------------------------------------------

    /// The condition that did not hold, and what was there. `stored` is the
    /// item, where the call asked to be given it.
    fn condition(&self, request: &Value, stored: &Value) -> Option<Refused> {
        let expression = request["ConditionExpression"].as_str()?;
        let table = delivery::name(request["TableName"].as_str()?);
        let of = match request["Key"].is_object() {
            true => &request["Key"],
            false => &request["Item"],
        };
        let names = match self.schema(table) {
            Some(schema) => keys(&schema),
            None => request["Key"].as_object()?.keys().cloned().collect(),
        };
        let key = key_of(of, &names)?;
        let item = match stored.as_object() {
            Some(has) => Some(Item {
                key: key.clone(),
                has: has.clone(),
                whole: true,
            }),
            None => self.item(table, &names, &key),
        };
        let all = conditions(expression, request);
        let missed = all.as_ref().and_then(|all| {
            let missed = |c: &&Condition| item.as_ref().and_then(|i| c.met(i)) == Some(false);
            // (The only one is the one, whatever was there.)
            all.iter()
                .find(missed)
                .or_else(|| all.first().filter(|_| all.len() == 1))
        });
        let unseen = || match &item {
            Some(_) => Default::default(),
            None => [
                format!("No item {key} was seen written."),
                format!("没有看到写入过 {key}。"),
            ],
        };
        let Some(missed) = missed else {
            let filled = filled(expression, request);
            let [en, zh] = unseen();
            return say(
                "condition",
                ["The condition was not met", "条件不成立"],
                [
                    format!("{filled}. {en}").trim().to_string(),
                    format!("{filled}。{zh}"),
                ],
            );
        };
        let name = &missed.attribute;
        let of_key = names.contains(name);
        let value = item.as_ref().and_then(|i| i.has.get(name));
        let shown = value.and_then(empty::text);
        match missed.op {
            Op::Absent if of_key => say(
                "there already",
                [
                    format!("{table} has an item {key} already"),
                    format!("{table} 里已经有 {key}"),
                ],
                [
                    format!("attribute_not_exists({name}) lets only a new one in."),
                    format!("attribute_not_exists({name}) 只允许写入新数据。"),
                ],
            ),
            Op::Exists if of_key => say(
                "not there",
                [
                    format!("{table} has no item {key}"),
                    format!("{table} 里没有 {key}"),
                ],
                [
                    format!("attribute_exists({name}) wants it to be there."),
                    format!("attribute_exists({name}) 要求它已经存在。"),
                ],
            ),
            Op::Absent => say(
                "has it",
                [
                    format!("The item has {name} already"),
                    format!("这条数据已经有 {name}"),
                ],
                match shown {
                    Some(v) => [format!("It is {v}."), format!("它是 {v}。")],
                    None => [
                        format!("attribute_not_exists({name}) wants it not to be there."),
                        format!("attribute_not_exists({name}) 要求它不存在。"),
                    ],
                },
            ),
            Op::Exists => say(
                "lacks it",
                [
                    format!("The item has no {name}"),
                    format!("这条数据没有 {name}"),
                ],
                unseen(),
            ),
            _ => {
                let asked = missed.values.first().and_then(kind);
                let reason = match (value.and_then(kind), shown) {
                    (Some(is), _) if asked.is_some_and(|a| a != is) => {
                        let asked = asked.unwrap_or_default();
                        [
                            format!(
                                "{name} is stored as a {is} and compared with a {asked}, which never match."
                            ),
                            format!(
                                "{name} 存的是{}，条件给的是{}：不同类型永远不相等。",
                                kind_zh(is),
                                kind_zh(asked)
                            ),
                        ]
                    }
                    (_, Some(v)) => [format!("{name} was {v}."), format!("当时 {name} 是 {v}。")],
                    _ if item.as_ref().is_some_and(|i| i.whole) && value.is_none() => [
                        format!("The item has no {name}."),
                        format!("这条数据没有 {name}。"),
                    ],
                    _ => unseen(),
                };
                let text = missed.text();
                say(
                    "condition",
                    [
                        format!("The condition {text} was not met"),
                        format!("条件 {text} 不成立"),
                    ],
                    reason,
                )
            }
        }
    }

    /// The first part of a transaction that was refused, and why.
    fn transaction(&self, request: &Value) -> Option<Refused> {
        let answer = json(&self.call.response.body);
        let reasons = answer["CancellationReasons"].as_array()?;
        let at = reasons
            .iter()
            .position(|r| r["Code"].as_str().is_some_and(|c| c != "None"))?;
        let why = &reasons[at];
        let part = request["TransactItems"][at].as_object()?.values().next()?;
        let message = why["Message"].as_str().unwrap_or_default();
        let found = match why["Code"].as_str()? {
            "ConditionalCheckFailed" => self.condition(part, &why["Item"]),
            _ => self.table(part, message),
        };
        let n = at + 1;
        match found {
            Some(Refused {
                kind,
                title: [en, zh],
                reason,
            }) => say(
                kind,
                [
                    format!("Part {n} of the transaction: {en}"),
                    format!("事务第 {n} 项：{zh}"),
                ],
                reason,
            ),
            None => say(
                "transaction",
                [
                    format!("Part {n} of the transaction was refused"),
                    format!("事务的第 {n} 项没有通过"),
                ],
                [message, message],
            ),
        }
    }

    // -- DynamoDB: what the request itself has wrong -------------------------------

    fn table(&self, request: &Value, message: &str) -> Option<Refused> {
        let said = |text: &str| message.contains(text);
        let table = || Some(delivery::name(request["TableName"].as_str()?));
        if said("does not match the schema")
            || said("Missing the key")
            || said("Type mismatch for")
            || said("cannot contain an empty string")
        {
            return self.keyed(request);
        }
        if let Some(word) = after(message, "reserved keyword: ") {
            return say(
                "reserved",
                [
                    format!("“{word}” is a word DynamoDB keeps for itself"),
                    format!("“{word}”是 DynamoDB 的保留字"),
                ],
                [
                    format!(
                        "Write #{word} in the expression, and give ExpressionAttributeNames {{\"#{word}\": \"{word}\"}}."
                    ),
                    format!(
                        "表达式里改写成 #{word}，并加上 ExpressionAttributeNames {{\"#{word}\": \"{word}\"}}。"
                    ),
                ],
            );
        }
        for (start, given) in [
            (
                "is not defined; attribute value: ",
                "ExpressionAttributeValues",
            ),
            (
                "is not defined; attribute name: ",
                "ExpressionAttributeNames",
            ),
        ] {
            let Some(name) = after(message, start) else {
                continue;
            };
            let has: Vec<String> = request[given]
                .as_object()
                .map(|v| v.keys().cloned().collect())
                .unwrap_or_default();
            return say(
                "undefined",
                [
                    format!("The expression uses {name}, which {given} does not give"),
                    format!("表达式用了 {name}，但 {given} 里没有它"),
                ],
                match has.is_empty() {
                    true => ["It gives none.".to_string(), "里面什么都没给。".into()],
                    false => [
                        format!("It gives {}.", list(&has, false)),
                        format!("里面给的是 {}。", list(&has, true)),
                    ],
                },
            );
        }
        if said("unused in expressions")
            && let Some(name) = after(message, "keys: {")
        {
            return say(
                "unused",
                [
                    format!("{name} is given, and no expression uses it"),
                    format!("给了 {name}，但没有表达式用到它"),
                ],
                [
                    "DynamoDB refuses what it has no use for: take it out.",
                    "DynamoDB 不接受用不到的值：把它去掉。",
                ],
            );
        }
        if let Some(name) = after(message, "missed key schema element: ") {
            return self.query(request, table()?, name);
        }
        if said("does not have the specified index") {
            let (table, index) = (table()?, request["IndexName"].as_str()?);
            let has = indexes(&self.schema(table)?)
                .map(|(name, _)| name)
                .collect::<Vec<_>>();
            return say(
                "index",
                [
                    format!("{table} has no index {index}"),
                    format!("{table} 没有索引 {index}"),
                ],
                match has.is_empty() {
                    true => ["It has none.".to_string(), "它一个索引也没有。".into()],
                    false => [
                        format!("It has {}.", list(&has, false)),
                        format!("它有 {}。", list(&has, true)),
                    ],
                },
            );
        }
        if let Some(name) = after(message, "Primary key attribute: ") {
            return say(
                "filter",
                [
                    format!("{name} is a key, which a filter cannot go by"),
                    format!("{name} 是键，不能写在过滤条件里"),
                ],
                [
                    "Put it in KeyConditionExpression.",
                    "把它放进 KeyConditionExpression。",
                ],
            );
        }
        if said("contains duplicates") {
            return self.twice(request);
        }
        if said("document path provided in the update expression") {
            return path(request, &self.updated(request)?);
        }
        if said("refers to an attribute that does not exist in the item") {
            let item = self.updated(request);
            let used = operands(request);
            let name = match &item {
                Some(item) => used.iter().find(|a| !item.has.contains_key(**a)),
                // (An update of one thing, that reads one.)
                None => used
                    .first()
                    .filter(|_| used.len() == 1)
                    .filter(|_| request["UpdateExpression"].to_string().matches('=').count() == 1),
            }?;
            return say(
                "lacks it",
                [
                    format!("The item has no {name} to add to"),
                    format!("这条数据没有 {name}，没法在它上面加减"),
                ],
                [
                    format!("Give it a start: if_not_exists({name}, :start)."),
                    format!("给它一个初始值：if_not_exists({name}, :start)。"),
                ],
            );
        }
        if said("operand in the update expression has an incorrect data type") {
            let item = self.updated(request)?;
            let list_append = request["UpdateExpression"]
                .as_str()
                .is_some_and(|u| u.to_ascii_lowercase().contains("list_append("));
            let (name, is, value) = operands(request).into_iter().find_map(|name| {
                let value = item.has.get(name)?;
                let is = kind(value).filter(|k| {
                    if list_append {
                        *k != "List"
                    } else {
                        !matches!(*k, "Number" | "Set" | "List")
                    }
                })?;
                Some((name, is, value))
            })?;
            let value = empty::text(value).map_or(Default::default(), |v| {
                [format!("It holds {v}. "), format!("它存的是 {v}。")]
            });
            if list_append {
                return say(
                    "operand",
                    [
                        format!("{name} is a {is}, not a list"),
                        format!("{name} 是{}，不是列表", kind_zh(is)),
                    ],
                    [
                        format!("{}list_append needs a List.", value[0]),
                        format!("{}list_append 需要列表类型。", value[1]),
                    ],
                );
            }
            return say(
                "operand",
                [
                    format!("{name} is a {is}, which cannot be added to"),
                    format!("{name} 是{}，不能加减", kind_zh(is)),
                ],
                [
                    format!("{}Store it as a number.", value[0]),
                    format!("{}要存成数字。", value[1]),
                ],
            );
        }
        if said("exactly match number of attributes defined")
            || said("attributes are not defined in AttributeDefinitions")
        {
            return defined(request);
        }
        if said("size has exceeded") {
            let size = match self.call.operation.as_str() {
                "PutItem" => {
                    let kb = self.call.request.bytes.div_ceil(1024);
                    [
                        format!("This one is about {kb} KB. "),
                        format!("这条约 {kb} KB。"),
                    ]
                }
                _ => Default::default(),
            };
            return say(
                "too large",
                ["An item can be 400 KB at most", "一条数据最大只能有 400 KB"],
                [
                    format!("{}Keep what is large in S3, and its key here.", size[0]),
                    format!("{}大的内容放到 S3，这里只存它的键。", size[1]),
                ],
            );
        }
        None
    }

    /// The first key or item a request gives that its table does not take.
    fn keyed(&self, request: &Value) -> Option<Refused> {
        let mut given: Vec<(&str, &Value, bool)> = Vec::new();
        if let Some(table) = request["TableName"].as_str() {
            given.push((table, &request["Key"], false));
            given.push((table, &request["Item"], true));
        }
        for (table, of) in request["RequestItems"].as_object().into_iter().flatten() {
            for key in of["Keys"].as_array().into_iter().flatten() {
                given.push((table, key, false));
            }
            for write in of.as_array().into_iter().flatten() {
                given.push((table, &write["PutRequest"]["Item"], true));
                given.push((table, &write["DeleteRequest"]["Key"], false));
            }
        }
        for part in request["TransactItems"].as_array().into_iter().flatten() {
            for of in part.as_object().into_iter().flat_map(|p| p.values()) {
                if let Some(table) = of["TableName"].as_str() {
                    given.push((table, &of["Key"], false));
                    given.push((table, &of["Item"], true));
                }
            }
        }
        given
            .into_iter()
            .filter(|(_, value, _)| value.is_object())
            .find_map(|(table, value, item)| {
                let table = delivery::name(table);
                unfit(table, &self.schema(table)?, value, item)
            })
    }

    fn query(&self, request: &Value, table: &str, name: &str) -> Option<Refused> {
        let index = request["IndexName"].as_str();
        let given: Vec<String> = conditions(
            request["KeyConditionExpression"]
                .as_str()
                .unwrap_or_default(),
            request,
        )
        .into_iter()
        .flatten()
        .map(|c| c.attribute)
        .collect();
        let schema = self.schema(table);
        let by = schema.as_ref().and_then(|s| {
            indexes(s).find(|(_, keys)| keys.first().is_some_and(|k| given.contains(k)))
        });
        let of = index.unwrap_or(table);
        let (en, zh) = (list(&given, false), list(&given, true));
        say(
            "query",
            [
                format!("A query of {of} has to give {name}, its key"),
                format!("查询 {of} 必须给出它的键 {name}"),
            ],
            match (by, given.is_empty()) {
                (_, true) => Default::default(),
                (Some((by, _)), _) if Some(by.as_str()) != index => [
                    format!("This one gives {en}. The index {by} goes by that: give IndexName."),
                    format!("这次给的是 {zh}。索引 {by} 就是按它查的：加上 IndexName。"),
                ],
                _ => [
                    format!(
                        "This one gives {en}. To find items by that alone, make it an index's key."
                    ),
                    format!("这次给的是 {zh}。要单独按它查，得给它建一个索引。"),
                ],
            },
        )
    }

    /// The key a batch gives twice.
    fn twice(&self, request: &Value) -> Option<Refused> {
        let tables = request["RequestItems"].as_object()?;
        tables.iter().find_map(|(table, of)| {
            let table = delivery::name(table);
            let writes =
                of.as_array()
                    .into_iter()
                    .flatten()
                    .map(|w| match w["PutRequest"].is_object() {
                        true => &w["PutRequest"]["Item"],
                        false => &w["DeleteRequest"]["Key"],
                    });
            let given = of["Keys"].as_array().into_iter().flatten().chain(writes);
            let names = keys(&self.schema(table)?);
            let mut seen: Vec<String> = Vec::new();
            for key in given.filter_map(|v| key_of(v, &names)) {
                if seen.contains(&key) {
                    return say(
                        "twice",
                        [
                            format!("The batch has {key} more than once"),
                            format!("同一批里 {key} 出现了不止一次"),
                        ],
                        [
                            "A batch takes each key once: keep one of them.",
                            "一批里每个键只能出现一次：只保留其中一条。",
                        ],
                    );
                }
                seen.push(key);
            }
            None
        })
    }

    // -- The others ----------------------------------------------------------------

    fn queue(&self, request: &Value, code: &str, message: &str) -> Option<Refused> {
        if let Some(handle) = request["ReceiptHandle"].as_str()
            && code.starts_with("ReceiptHandleIsInvalid")
        {
            let handle = empty::short(handle);
            return say(
                "receipt",
                [
                    format!("“{handle}” is not a receipt handle"),
                    format!("“{handle}”不是接收句柄"),
                ],
                [
                    "Give the ReceiptHandle the message came with when it was received, not its MessageId.",
                    "要用接收消息时返回的 ReceiptHandle，不是 MessageId。",
                ],
            );
        }
        let name = name_of(self.call)?;
        if message.contains("parameter MessageGroupId") && name.ends_with(".fifo") {
            return say(
                "group",
                [
                    format!("{name} is a FIFO queue: a message needs a MessageGroupId"),
                    format!("{name} 是 FIFO 队列：每条消息都要带 MessageGroupId"),
                ],
                [
                    "Messages of one group are delivered in the order they were sent.",
                    "同一组的消息按发送顺序送达。",
                ],
            );
        }
        if message.contains("ContentBasedDeduplication") {
            return say(
                "deduplication",
                [
                    format!("{name} cannot tell a repeated message from a new one"),
                    format!("{name} 分不清哪些是重复的消息"),
                ],
                [
                    "Send a MessageDeduplicationId, or turn on the queue's ContentBasedDeduplication.",
                    "发送时带上 MessageDeduplicationId，或打开队列的 ContentBasedDeduplication。",
                ],
            );
        }
        let attribute = after(message, "different value for attribute ")?;
        let asked = request["Attributes"][attribute].as_str()?;
        let id = ResourceId::of_call(self.call, &name);
        let had = before(self.call, self.calls, self.runs, Some(&id)).find_map(|c| {
            matches!(c.operation.as_str(), "CreateQueue" | "SetQueueAttributes")
                .then(|| json(&c.request.body)["Attributes"][attribute].take())
                .filter(Value::is_string)
        });
        let had = had.as_ref().and_then(Value::as_str);
        say(
            "differs",
            [
                format!("{name} is there already, with another {attribute}"),
                format!("{name} 已经存在，{attribute} 却不一样"),
            ],
            match had {
                Some(had) => [
                    format!("It has {had}, and this asks for {asked}."),
                    format!("它的是 {had}，这次要的是 {asked}。"),
                ],
                None => [
                    format!("This asks for {asked}: change it with SetQueueAttributes."),
                    format!("这次要的是 {asked}：用 SetQueueAttributes 修改。"),
                ],
            },
        )
    }

    fn bucket(&self, code: &str) -> Option<Refused> {
        let name = name_of(self.call)?;
        match code {
            "BucketNotEmpty" => say(
                "not empty",
                [
                    format!("{name} still holds something"),
                    format!("{name} 里还有东西"),
                ],
                [
                    "Delete its objects first, every version of them.",
                    "先删掉里面的对象，包括它们的所有版本。",
                ],
            ),
            "InvalidBucketName" => say(
                "name",
                [
                    format!("“{name}” cannot be a bucket's name"),
                    format!("“{name}”不能用作桶名"),
                ],
                [
                    "It has 3 to 63 small letters, digits, dots and hyphens, and begins and ends with a letter or a digit.",
                    "桶名由 3 到 63 个小写字母、数字、点和连字符组成，开头和结尾必须是字母或数字。",
                ],
            ),
            "IllegalLocationConstraintException" | "InvalidLocationConstraint" => {
                let region = self.call.region.as_deref().unwrap_or(crate::engine::REGION);
                let body = &self.call.request.body;
                let asked = body
                    .split_once("<LocationConstraint>")
                    .and_then(|(_, rest)| rest.split_once('<'))
                    .map(|(asked, _)| asked.trim())
                    .filter(|s| !s.is_empty());
                match asked {
                    Some(asked) if asked == region && region == "us-east-1" => say(
                        "location",
                        [
                            format!("us-east-1 does not take a LocationConstraint for {name}"),
                            format!("在 us-east-1 创建 {name} 时不能传 LocationConstraint"),
                        ],
                        [
                            "Omit CreateBucketConfiguration when creating a bucket in us-east-1.",
                            "在 us-east-1 创建桶时去掉 CreateBucketConfiguration。",
                        ],
                    ),
                    Some(asked) => say(
                        "location",
                        [
                            format!("{name} is asked for in {asked}, by a call to {region}"),
                            format!("要在 {asked} 创建 {name}，调用却发到了 {region}"),
                        ],
                        [
                            "The client's Region and LocationConstraint have to be the same.",
                            "客户端的区域和 LocationConstraint 必须一致。",
                        ],
                    ),
                    None => say(
                        "location",
                        [
                            format!("A bucket in {region} has to say so"),
                            format!("在 {region} 创建桶时必须写明区域"),
                        ],
                        [
                            format!(
                                "Give CreateBucketConfiguration with the LocationConstraint {region}."
                            ),
                            format!(
                                "加上 CreateBucketConfiguration，其中 LocationConstraint 为 {region}。"
                            ),
                        ],
                    ),
                }
            }
            _ => None,
        }
    }

    fn function(&self, request: &Value, code: &str, message: &str) -> Option<Refused> {
        if message.contains("cannot be assumed by Lambda") {
            let role = request["Role"].as_str()?.rsplit('/').next()?;
            return say(
                "trust",
                [
                    format!("{role} does not let Lambda use it"),
                    format!("{role} 不允许 Lambda 使用它"),
                ],
                [
                    "Its trust policy has to allow sts:AssumeRole to lambda.amazonaws.com.",
                    "它的信任策略要允许 lambda.amazonaws.com 执行 sts:AssumeRole。",
                ],
            );
        }
        if !code.starts_with("Runtime.") {
            return None;
        }
        let (function, _) = crate::functions::invoked(self.call)?;
        let quoted = |start: &str| {
            let (_, rest) = message.split_once(start)?;
            Some(rest.split_once('\'')?.0)
        };
        let id = ResourceId::of_call(self.call, &function);
        let handler = before(self.call, self.calls, self.runs, Some(&id)).find_map(|c| {
            let body = json(&c.request.body);
            Some(body["Handler"].as_str()?.to_string())
        });
        if code == "Runtime.HandlerNotFound" {
            let (name, module) = match quoted("Handler '") {
                Some(name) => (name.to_string(), quoted("on module '")?.to_string()),
                None => {
                    let whole = message.split_once(" is undefined or not exported")?.0;
                    let whole = whole.rsplit([' ', ':']).next()?;
                    let (module, name) = whole.rsplit_once('.')?;
                    (name.to_string(), module.to_string())
                }
            };
            let handler = handler.unwrap_or_else(|| format!("{module}.{name}"));
            return say(
                "handler",
                [
                    format!("{module} in {function} has no function “{name}”"),
                    format!("{function} 的 {module} 里没有“{name}”这个函数"),
                ],
                [
                    format!("Its Handler is {handler}: rename the function, or change Handler."),
                    format!("它的 Handler 是 {handler}：改函数名，或者改 Handler。"),
                ],
            );
        }
        if code != "Runtime.ImportModuleError" {
            return None;
        }
        let missing = quoted("No module named '").or_else(|| quoted("Cannot find module '"))?;
        let module = handler.as_deref().and_then(|h| h.rsplit_once('.'));
        // The handler's own file, or what it needs.
        let own = missing.starts_with("/var/task/")
            || module.is_some_and(|(m, _)| m.replace('/', ".") == missing);
        if own {
            let handler = handler?;
            let file = handler.rsplit_once('.')?.0;
            return say(
                "file",
                [
                    format!("The package of {function} has no file {file}"),
                    format!("{function} 的代码包里没有 {file} 这个文件"),
                ],
                [
                    format!(
                        "Its Handler is {handler}: the file's path in the package has to be that."
                    ),
                    format!("它的 Handler 是 {handler}：文件在包里的路径要和它一致。"),
                ],
            );
        }
        say(
            "import",
            [
                format!("{function} cannot import {missing}"),
                format!("{function} 导入不了 {missing}"),
            ],
            [
                "It is not in the function's package: put it there, or in a layer.",
                "函数的代码包里没有它：把它打包进去，或放进层里。",
            ],
        )
    }
}

/// A table's indexes and their keys.
fn indexes(schema: &Value) -> impl Iterator<Item = (String, Vec<String>)> + '_ {
    ["GlobalSecondaryIndexes", "LocalSecondaryIndexes"]
        .into_iter()
        .flat_map(|kind| schema[kind].as_array().into_iter().flatten())
        .filter_map(|i| Some((i["IndexName"].as_str()?.to_string(), keys(i))))
}

/// Why `value`, a key or a whole `item`, is not one of `table`'s.
fn unfit(table: &str, schema: &Value, value: &Value, item: bool) -> Option<Refused> {
    let names = keys(schema);
    let has: Vec<String> = value.as_object()?.keys().cloned().collect();
    let missing: Vec<String> = names.iter().filter(|n| !has.contains(n)).cloned().collect();
    if !missing.is_empty() || (!item && has.len() != names.len()) {
        let (en, zh) = (list(&has, false), list(&has, true));
        return say(
            "key",
            [
                format!("The key of {table} is {}", both(&names, false)),
                format!("{table} 的主键是 {}", both(&names, true)),
            ],
            match (item, has.iter().all(|n| names.contains(n))) {
                (true, _) => [
                    format!("The item has no {}. It has {en}.", both(&missing, false)),
                    format!("这条数据没有 {}，它有 {zh}。", both(&missing, true)),
                ],
                (_, true) => [
                    format!("The call gave only {en}."),
                    format!("这次只给了 {zh}。"),
                ],
                (_, false) => [format!("The call gave {en}."), format!("这次给的是 {zh}。")],
            },
        );
    }
    let of_index = indexes(schema).flat_map(|(_, keys)| keys);
    names.iter().cloned().chain(of_index).find_map(|name| {
        let given = value.get(&name)?;
        let wanted = schema["AttributeDefinitions"]
            .as_array()?
            .iter()
            .find(|d| d["AttributeName"] == name.as_str())?["AttributeType"]
            .as_str()?;
        let wanted = match wanted {
            "S" => "String",
            "N" => "Number",
            _ => "Binary",
        };
        let is = kind(given)?;
        if is != wanted {
            let shown = empty::text(given).map_or(String::new(), |v| format!(" {v}"));
            return say(
                "key type",
                [
                    format!("{name}, a key of {table}, is a {wanted}"),
                    format!("{table} 的键 {name} 是{}", kind_zh(wanted)),
                ],
                [
                    format!("The call gave the {is}{shown}."),
                    format!("这次给的是{}{shown}。", kind_zh(is)),
                ],
            );
        }
        (given["S"] == "").then(|| {
            say(
                "empty key",
                [
                    format!("{name}, a key of {table}, is empty"),
                    format!("{table} 的键 {name} 是空的"),
                ],
                ["A key cannot be an empty string.", "键不能是空字符串。"],
            )
        })?
    })
}

/// An update of something within a value that `item` does not have.
fn path(request: &Value, item: &Item) -> Option<Refused> {
    let update = request["UpdateExpression"].as_str()?;
    let paths: Vec<&str> = tokens(update)
        .into_iter()
        .filter(|t| t.contains(['.', '[']) && !t.starts_with(':'))
        .collect();
    let [path] = paths[..] else {
        return None;
    };
    let named: Option<Vec<&str>> = path
        .split('.')
        .map(|p| attribute(p.split('[').next().unwrap_or(p), request))
        .collect();
    let named = named?;
    if named.len() < 2 || path.contains('[') {
        return None;
    }
    // The first of it that is not there. (What is there and is no map is
    // another mistake.)
    let mut at = item.has.get(named[0]);
    let mut depth = 1;
    while let Some(value) = at {
        at = value["M"].as_object()?.get(*named.get(depth)?);
        depth += 1;
    }
    let (within, last) = (named[..depth].join("."), named.get(depth)?);
    say(
        "path",
        [
            format!("The item has no {within} to put {last} in"),
            format!("这条数据没有 {within}，没法往里面写 {last}"),
        ],
        [
            format!("Set {within} as a whole first, to a map."),
            format!("先把 {within} 整个设成一个对象。"),
        ],
    )
}

/// The attributes an update adds to, or takes from.
fn operands(request: &Value) -> Vec<&str> {
    let update = request["UpdateExpression"].as_str().unwrap_or_default();
    let tokens = tokens(update);
    let sign = |at: Option<usize>| {
        at.and_then(|at| tokens.get(at))
            .is_some_and(|t| matches!(*t, "+" | "-"))
    };
    let mut adds = false;
    let mut found = Vec::new();
    for (at, token) in tokens.iter().enumerate() {
        let word = token.to_ascii_uppercase();
        if matches!(word.as_str(), "SET" | "ADD" | "REMOVE" | "DELETE") {
            adds = word == "ADD";
            continue;
        }
        let list = at >= 2 && tokens[at - 1] == "(" && tokens[at - 2] == "list_append";
        if (adds || list || sign(at.checked_sub(1)) || sign(Some(at + 1)))
            && let Some(name) = attribute(token, request)
            && !name.contains(['.', '['])
            && tokens.get(at + 1) != Some(&"(")
        {
            found.push(name);
        }
    }
    found
}

/// A new table's attributes and keys that do not go together.
fn defined(request: &Value) -> Option<Refused> {
    let defined: Vec<String> = request["AttributeDefinitions"]
        .as_array()?
        .iter()
        .filter_map(|d| Some(d["AttributeName"].as_str()?.to_string()))
        .collect();
    let mut used = keys(request);
    used.extend(indexes(request).flat_map(|(_, keys)| keys));
    if let Some(name) = used.iter().find(|n| !defined.contains(n)) {
        return say(
            "definitions",
            [
                format!("{name} is a key, and its type is not given"),
                format!("{name} 是键，但没有说明它的类型"),
            ],
            [
                "Add it to AttributeDefinitions.",
                "把它加进 AttributeDefinitions。",
            ],
        );
    }
    let name = defined.iter().find(|n| !used.contains(n))?;
    say(
        "definitions",
        [
            format!("{name} is defined, but is no key"),
            format!("{name} 有定义，却不是任何键"),
        ],
        [
            "AttributeDefinitions is for the keys of the table and its indexes: take it out. Items may have any other attribute.",
            "AttributeDefinitions 只写表和索引的键：把它去掉。数据里可以有任何其他字段。",
        ],
    )
}

/// An expression with its names and values put in.
fn filled(expression: &str, request: &Value) -> String {
    let mut given: Vec<(&String, String)> = Vec::new();
    for (name, is) in request["ExpressionAttributeNames"]
        .as_object()
        .into_iter()
        .flatten()
    {
        if !name.is_empty() {
            given.push((name, is.as_str().unwrap_or_default().into()));
        }
    }
    for (name, is) in request["ExpressionAttributeValues"]
        .as_object()
        .into_iter()
        .flatten()
    {
        if !name.is_empty() {
            given.extend(empty::text(is).map(|is| (name, is)));
        }
    }
    // (The longest first: `:v` begins `:version` too.)
    given.sort_by_key(|(name, _)| std::cmp::Reverse(name.len()));
    let is_ident = |c: char| c.is_alphanumeric() || c == '_';
    let mut said = String::new();
    let mut rest = expression;
    while let Some(first) = rest.chars().next() {
        match given.iter().find(|(name, _)| {
            rest.starts_with(name.as_str()) && !rest[name.len()..].starts_with(is_ident)
        }) {
            Some((name, is)) => {
                said.push_str(is);
                rest = &rest[name.len()..];
            }
            None => {
                said.push(first);
                rest = &rest[first.len_utf8()..];
            }
        }
    }
    said
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn said(found: Option<Refused>) -> String {
        found.map_or("nothing".into(), |r| {
            format!("{} | {}", r.title(false), r.reason(false))
        })
    }

    #[test]
    fn puts_names_and_values_in() {
        let request = json!({
            "ExpressionAttributeNames": {"#s": "state"},
            "ExpressionAttributeValues": {":v": {"N": "2"}, ":value": {"S": "é"}},
        });
        assert_eq!(
            filled("#s = :value OR v > :v OR a = :x", &request),
            "state = \"é\" OR v > 2 OR a = :x"
        );
    }

    #[test]
    fn finds_what_an_update_adds_to() {
        let of = |update: &str| {
            let request = json!({
                "UpdateExpression": update,
                "ExpressionAttributeNames": {"#c": "count"},
            });
            operands(&request).join(", ")
        };
        assert_eq!(of("SET a = b, #c = #c + :one"), "count");
        assert_eq!(of("SET total = :one - paid REMOVE x"), "paid");
        assert_eq!(of("ADD hits :one SET seen = :now"), "hits");
        assert_eq!(of("SET n = if_not_exists(n, :zero) + :one"), "");
        assert_eq!(of("SET tags = list_append(tags, :more)"), "tags");
    }

    #[test]
    fn finds_where_a_path_ends() {
        let request = json!({"UpdateExpression": "SET address.home.city = :c"});
        let of = |address: Value| {
            let has = json!({"id": {"S": "a"}, "address": address});
            let item = Item {
                key: String::new(),
                has: has.as_object().unwrap().clone(),
                whole: true,
            };
            said(path(&request, &item))
        };
        assert_eq!(
            of(json!({"M": {}})),
            "The item has no address.home to put city in | Set address.home as a whole first, to a map."
        );
        // It is there, and is no map.
        assert_eq!(of(json!({"S": "Oslo"})), "nothing");
        assert_eq!(of(json!({"M": {"home": {"S": "Oslo"}}})), "nothing");
    }

    #[test]
    fn holds_keys_against_the_table() {
        let table = json!({
            "KeySchema": [
                {"AttributeName": "pk", "KeyType": "HASH"},
                {"AttributeName": "n", "KeyType": "RANGE"},
            ],
            "AttributeDefinitions": [
                {"AttributeName": "pk", "AttributeType": "S"},
                {"AttributeName": "n", "AttributeType": "N"},
            ],
        });
        let of = |key: Value| said(unfit("orders", &table, &key, false));
        assert_eq!(of(json!({"pk": {"S": "a"}, "n": {"N": "1"}})), "nothing");
        assert_eq!(
            of(json!({"pk": {"S": "a"}, "n": {"S": "1"}})),
            "n, a key of orders, is a Number | The call gave the String \"1\"."
        );
        assert_eq!(
            of(json!({"pk": {"S": "a"}, "n": {"N": "1"}, "x": {"S": "b"}})),
            "The key of orders is pk and n | The call gave pk, n, x."
        );
        let item = unfit("orders", &table, &json!({"pk": {"S": "a"}}), true);
        assert_eq!(
            said(item),
            "The key of orders is pk and n | The item has no n. It has pk."
        );
    }

    #[test]
    fn says_nothing_of_what_it_does_not_know() {
        let call = |service: &str, code: &str, message: &str, body: Value| Call {
            service: service.into(),
            operation: "PutItem".into(),
            status: 400,
            request: crate::session::Exchange {
                body: body.to_string(),
                ..Default::default()
            },
            failure: Some(crate::session::Failure {
                code: code.into(),
                message: Some(message.into()),
                hint: None,
            }),
            ..Default::default()
        };
        // The table was made by no call that was seen.
        let body = json!({"TableName": "t", "Item": {"a": {"S": "b"}}});
        for c in [
            call(
                "dynamodb",
                "ValidationException",
                "The provided key element does not match the schema",
                body.clone(),
            ),
            call(
                "dynamodb",
                "ConditionalCheckFailedException",
                "The conditional request failed",
                body,
            ),
            call(
                "sqs",
                "InvalidParameterValue",
                "Value is invalid",
                json!({}),
            ),
            call(
                "iam",
                "MalformedPolicyDocument",
                "Syntax errors in policy.",
                json!({}),
            ),
        ] {
            assert_eq!(of(&c, &[], &[]), None);
        }
    }

    #[test]
    fn filled_handles_empty_placeholder_and_identifier_boundaries() {
        let req = json!({
            "ExpressionAttributeValues": {
                "": {"S": "bad"},
                ":v": {"N": "1"},
                ":val": {"N": "2"},
            },
            "ExpressionAttributeNames": {
                "": "bad",
                "#s": "status",
                "#st": "state",
            }
        });
        let out = filled("#s = :v AND #st = :val", &req);
        assert_eq!(out, "status = 1 AND state = 2");
    }
}
