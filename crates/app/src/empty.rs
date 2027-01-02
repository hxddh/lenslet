//! Why a search came back with nothing, or with less than was asked for: the
//! condition no item meets and what the items have there, the prefix no key
//! begins with, the stream read from its end. Worked out from what the calls
//! Lenslet recorded wrote; where that does not settle it, nothing is said.

use std::sync::Arc;

use serde_json::{Map, Value};

use crate::{
    delivery,
    diagnosis::{alike, name_of, object_of},
    quiet::{Quiet, before, json, key_of},
    session::{Call, ResourceId, Run},
};

/// How many calls back what was written is looked for.
const FAR: usize = 500;
/// As many of what is there instead as are told.
const SHOWN: usize = 3;
/// As many of an item's attributes.
const ATTRIBUTES: usize = 8;

#[derive(Clone, Debug, PartialEq)]
pub enum Empty {
    /// No item of the table meets the condition; what they have there.
    NoMatch {
        table: String,
        asked: String,
        there: Vec<String>,
    },
    /// The items do not have the attribute the search goes by.
    NoAttribute {
        table: String,
        attribute: String,
        index: Option<String>,
        meant: Option<String>,
        has: Vec<String>,
    },
    /// They have it, of another type, which never compares.
    OtherType {
        table: String,
        attribute: String,
        stored: &'static str,
        asked: &'static str,
    },
    /// The index leaves out what the command went on to use.
    NotProjected {
        table: String,
        index: String,
        attribute: String,
    },
    /// No object's key begins so; the keys put there.
    NoPrefix {
        bucket: String,
        prefix: String,
        there: Vec<String>,
    },
    /// The stream was read from its end, and what was put came before.
    FromLatest { stream: String },
    /// Parameters are there, further down the path.
    Deeper { path: String, there: String },
    /// No parameter is under the path; the ones put.
    NoPath { path: String, there: Vec<String> },
    /// Names the answer left out without failing.
    LeftOut { name: String, meant: Option<String> },
    /// The filter's word is there in other capitals.
    Capitals {
        group: String,
        asked: String,
        message: String,
    },
}

impl Empty {
    pub fn title(&self, zh: bool) -> String {
        match self {
            Empty::NoMatch { table, asked, .. } if zh => {
                format!("{table} 里没有符合 {asked} 的数据")
            }
            Empty::NoMatch { table, asked, .. } => format!("No item in {table} has {asked}"),
            Empty::NoAttribute {
                table, attribute, ..
            } if zh => {
                format!("{table} 里的数据没有 {attribute} 这个字段")
            }
            Empty::NoAttribute {
                table, attribute, ..
            } => {
                format!("The items in {table} have no {attribute}")
            }
            Empty::OtherType {
                table, attribute, ..
            } if zh => {
                format!("{table} 的 {attribute} 类型和条件里的不同")
            }
            Empty::OtherType {
                table, attribute, ..
            } => {
                format!("{attribute} in {table} is of another type than asked for")
            }
            Empty::NotProjected {
                index, attribute, ..
            } if zh => {
                format!("索引 {index} 不包含 {attribute}")
            }
            Empty::NotProjected {
                index, attribute, ..
            } => {
                format!("The index {index} leaves out {attribute}")
            }
            Empty::NoPrefix { bucket, prefix, .. } if zh => {
                format!("{bucket} 里没有以“{prefix}”开头的对象")
            }
            Empty::NoPrefix { bucket, prefix, .. } => {
                format!("No object in {bucket} begins with “{prefix}”")
            }
            Empty::FromLatest { stream } if zh => format!("{stream} 是从最新位置开始读的"),
            Empty::FromLatest { stream } => format!("{stream} was read from its end"),
            Empty::Deeper { path, .. } if zh => format!("{path} 下一层没有参数"),
            Empty::Deeper { path, .. } => format!("No parameter is directly under {path}"),
            Empty::NoPath { path, .. } if zh => format!("{path} 下没有参数"),
            Empty::NoPath { path, .. } => format!("No parameter is under {path}"),
            Empty::LeftOut { name, .. } if zh => format!("账户里没有 {name}"),
            Empty::LeftOut { name, .. } => format!("{name} is not in this account"),
            Empty::Capitals { group, asked, .. } if zh => {
                format!("{group} 的日志里没有“{asked}”")
            }
            Empty::Capitals { group, asked, .. } => {
                format!("No message in {group} has “{asked}”")
            }
        }
    }

    pub fn reason(&self, zh: bool) -> String {
        let written = |there: &[String]| match (there.is_empty(), zh) {
            (true, false) => "Nothing written to it was seen.".to_string(),
            (true, true) => "没有看到往里写过东西。".to_string(),
            (false, false) => format!("Written to it: {}.", there.join(", ")),
            (false, true) => format!("写进去的是 {}。", there.join("、")),
        };
        let mean = |meant: &str| match zh {
            true => format!("是不是指 {meant}？"),
            false => format!("Did you mean {meant}?"),
        };
        match self {
            Empty::NoMatch { there, .. }
            | Empty::NoPrefix { there, .. }
            | Empty::NoPath { there, .. } => written(there),
            Empty::NoAttribute {
                index, meant, has, ..
            } => {
                let mut said = match (index, zh) {
                    (Some(index), true) => {
                        format!("没有这个字段的数据不会进入索引 {index}。")
                    }
                    (Some(index), false) => {
                        format!("An item without it is not in the index {index}. ")
                    }
                    (None, _) => String::new(),
                };
                said += &match (meant, zh) {
                    (Some(meant), _) => mean(meant),
                    (None, true) => format!("它们有 {}。", has.join("、")),
                    (None, false) => format!("They have {}.", has.join(", ")),
                };
                said
            }
            Empty::OtherType { stored, asked, .. } => {
                match zh {
                    true => format!("存的是{}，条件给的是{}：不同类型永远不相等。", kind_zh(stored), kind_zh(asked)),
                    false => format!(
                        "It is stored as a {stored} and compared with a {asked}, which never match."
                    ),
                }
            }
            Empty::NotProjected { table, .. } if zh => {
                format!("{table} 里有这个字段：到表里读，或让索引包含它。")
            }
            Empty::NotProjected { table, .. } => {
                format!("{table} has it: read it from there, or project it into the index.")
            }
            Empty::FromLatest { .. } if zh => {
                "LATEST 只读之后写入的，之前写的读不到：用 TRIM_HORIZON 从头读。".into()
            }
            Empty::FromLatest { .. } => {
                "LATEST reads what is put afterwards, and it was put before: TRIM_HORIZON reads from the start.".into()
            }
            Empty::Deeper { there, .. } if zh => {
                format!("{there} 在更深的层级：读取时加上 Recursive。")
            }
            Empty::Deeper { there, .. } => {
                format!("{there} is further down: ask with Recursive.")
            }
            Empty::LeftOut { meant, .. } => {
                let said = match zh {
                    true => "GetParameters 不会为此报错，只是不返回它。",
                    false => "GetParameters leaves it out, and does not fail.",
                };
                match (meant, zh) {
                    (Some(meant), true) => format!("{said}{}", mean(meant)),
                    (Some(meant), false) => format!("{said} {}", mean(meant)),
                    (None, _) => said.into(),
                }
            }
            Empty::Capitals { message, .. } if zh => {
                format!("有一条是“{message}”：过滤条件区分大小写。")
            }
            Empty::Capitals { message, .. } => {
                format!("One says “{message}”: a filter tells capitals from small letters.")
            }
        }
    }
}

/// What is known of why `call` found nothing, or not all: `said` is what the
/// command died of.
pub fn of(call: &Call, calls: &[Arc<Call>], runs: &[Run], said: &str) -> Option<Quiet> {
    let found = match (call.service.as_str(), call.operation.as_str()) {
        ("dynamodb", "Query" | "Scan") => return search(call, calls, runs, said),
        ("dynamodb", "BatchGetItem") => return batch(call, calls, runs),
        ("s3", "ListObjectsV2" | "ListObjects") => prefix(call, calls, runs),
        ("kinesis", "GetRecords") => records(call, calls, runs),
        ("ssm", "GetParametersByPath") => path(call, calls, runs),
        ("ssm", "GetParameters") => parameters(call, calls, runs),
        ("logs", "FilterLogEvents") => messages(call, calls, runs),
        _ => None,
    };
    found.map(Quiet::Empty)
}

/// Whether a read was answered with nothing at all.
pub(crate) fn nothing(call: &Call) -> bool {
    let answer = json(&call.response.body);
    match (call.service.as_str(), call.operation.as_str()) {
        ("dynamodb", "GetItem") => crate::quiet::no_item_in(call),
        ("dynamodb", "Query" | "Scan") => answer["Count"] == 0 && !call.more,
        ("sqs", "ReceiveMessage") => !crate::quiet::received(call),
        ("s3", "ListObjectsV2" | "ListObjects") => !call.response.body.contains("<Contents>"),
        _ => false,
    }
}

/// The earlier calls of `call`'s service and Region that still count, the
/// latest first.
fn past<'a>(
    call: &'a Call,
    calls: &'a [Arc<Call>],
    runs: &'a [Run],
) -> impl Iterator<Item = &'a Arc<Call>> {
    before(call, calls, runs, None)
        .filter(|c| c.service == call.service && c.region == call.region)
        .take(FAR)
}

// -- DynamoDB ------------------------------------------------------------------------

/// An item as the calls wrote it. An update says only some of it.
pub(crate) struct Item {
    pub key: String,
    pub has: Map<String, Value>,
    pub whole: bool,
}

/// A table's items as the calls left them, the last written first.
pub(crate) fn items(
    table: &str,
    names: &[String],
    call: &Call,
    calls: &[Arc<Call>],
    runs: &[Run],
) -> Vec<Item> {
    let id = ResourceId::of_call(call, table);
    let mut seen: Vec<String> = Vec::new();
    let mut items = Vec::new();
    for c in before(call, calls, runs, Some(&id)).take(FAR) {
        let body = json(&c.request.body);
        let mut one: Vec<(&Value, bool, bool)> = match c.operation.as_str() {
            "PutItem" => vec![(&body["Item"], true, true)],
            "UpdateItem" => vec![(&body["Key"], true, false)],
            "DeleteItem" => vec![(&body["Key"], false, true)],
            _ => Vec::new(),
        };
        // (The last of a batch first, as of the calls.)
        for r in body["RequestItems"][table].as_array().into_iter().flatten() {
            one.push((&r["PutRequest"]["Item"], true, true));
            one.push((&r["DeleteRequest"]["Key"], false, true));
        }
        for r in body["TransactItems"].as_array().into_iter().flatten() {
            let of = |what: &str| r[what]["TableName"].as_str().map(delivery::name) == Some(table);
            if of("Put") {
                one.push((&r["Put"]["Item"], true, true));
            } else if of("Update") {
                one.push((&r["Update"]["Key"], true, false));
            } else if of("Delete") {
                one.push((&r["Delete"]["Key"], false, true));
            }
        }
        for (value, there, whole) in one {
            let (Some(key), Some(has)) = (key_of(value, names), value.as_object()) else {
                continue;
            };
            if seen.contains(&key) {
                continue;
            }
            seen.push(key.clone());
            if there {
                let has = has.clone();
                items.push(Item { key, has, whole });
            }
        }
    }
    items
}

/// What the calls say of how a table is made (`CreateTable`, else a
/// description of it).
pub(crate) fn schema(table: &str, call: &Call, calls: &[Arc<Call>], runs: &[Run]) -> Option<Value> {
    let id = ResourceId::of_call(call, table);
    before(call, calls, runs, Some(&id)).find_map(|c| {
        let made = match c.operation.as_str() {
            "CreateTable" => json(&c.request.body),
            "DescribeTable" => json(&c.response.body)["Table"].take(),
            _ => return None,
        };
        made["KeySchema"].is_array().then_some(made)
    })
}

pub(crate) fn keys(schema: &Value) -> Vec<String> {
    let each = schema["KeySchema"].as_array().into_iter().flatten();
    each.filter_map(|k| Some(k["AttributeName"].as_str()?.to_string()))
        .collect()
}

fn search(call: &Call, calls: &[Arc<Call>], runs: &[Run], said: &str) -> Option<Quiet> {
    let request = json(&call.request.body);
    let answer = json(&call.response.body);
    let table = name_of(call)?;
    let index = request["IndexName"].as_str();
    let filtered = request["FilterExpression"].is_string();
    let found = answer["Count"].as_u64();
    // (A limit counts what was looked at, not what the filter let through.)
    if call.more && (request["Limit"].is_null() || (found == Some(0) && filtered)) {
        return Some(Quiet::OnePage { what: table });
    }
    let schema = schema(&table, call, calls, runs)?;
    let names = keys(&schema);
    let of_index = ["GlobalSecondaryIndexes", "LocalSecondaryIndexes"]
        .iter()
        .flat_map(|kind| schema[*kind].as_array().into_iter().flatten())
        .find(|i| index.is_some() && i["IndexName"].as_str() == index);
    if found? > 0 {
        let (index, of_index) = (index?, of_index?);
        if of_index["Projection"]["ProjectionType"] == "ALL"
            || request["ProjectionExpression"].is_string()
        {
            return None;
        }
        let got = answer["Items"][0].as_object()?;
        let whole = items(&table, &names, call, calls, runs)
            .into_iter()
            .find(|i| i.whole && key_of(&answer["Items"][0], &names).as_ref() == Some(&i.key))?;
        let attribute = whole
            .has
            .keys()
            .find(|a| !got.contains_key(*a) && names_it(said, a))?;
        return Some(Quiet::Empty(Empty::NotProjected {
            attribute: attribute.clone(),
            table,
            index: index.into(),
        }));
    }
    if call.more {
        return None;
    }
    let mut asked = Vec::new();
    for expression in ["KeyConditionExpression", "FilterExpression"] {
        if let Some(text) = request[expression].as_str() {
            asked.extend(conditions(text, &request)?);
        }
    }
    // An index holds only the items that have its keys.
    let of_index = of_index.map(keys).unwrap_or_default();
    asked.extend(of_index.iter().map(|name| Condition {
        attribute: name.clone(),
        op: Op::Exists,
        values: Vec::new(),
    }));
    if asked.is_empty() {
        return None;
    }
    let items = items(&table, &names, call, calls, runs);
    // The item that comes nearest, and the first condition it does not meet.
    let mut nearest: Option<(&Item, usize, usize)> = None;
    for item in &items {
        let missed: Vec<usize> = (0..asked.len())
            .filter(|&at| asked[at].met(item) == Some(false))
            .collect();
        // Perhaps this one was meant to be found: then it is not known why
        // it was not.
        let first = *missed.first()?;
        // (Of two as near, the one that meets the key.)
        if nearest.is_none_or(|(_, n, at)| (missed.len(), at) < (n, first)) {
            nearest = Some((item, missed.len(), first));
        }
    }
    let Some((item, _, at)) = nearest else {
        // (Nothing in it: only a search by a value says what was expected.)
        let first = asked.iter().find(|c| c.op == Op::Is("="))?;
        return Some(Quiet::Empty(Empty::NoMatch {
            asked: first.text(),
            table,
            there: Vec::new(),
        }));
    };
    let missed = &asked[at];
    let attribute = missed.attribute.clone();
    let Some(value) = item.has.get(&attribute) else {
        if missed.op == Op::Absent {
            return None;
        }
        let mut has: Vec<String> = item.has.keys().cloned().collect();
        let meant = has.iter().find(|a| alike(a, &attribute)).cloned();
        has.truncate(ATTRIBUTES);
        return Some(Quiet::Empty(Empty::NoAttribute {
            table,
            index: index
                .filter(|_| of_index.contains(&attribute))
                .map(Into::into),
            meant,
            attribute,
            has,
        }));
    };
    if let Some(asked) = missed.values.first()
        && let (Some(stored), Some(asked)) = (kind(value), kind(asked))
        && stored != asked
        && missed.op != Op::Has("contains")
    {
        return Some(Quiet::Empty(Empty::OtherType {
            table,
            attribute,
            stored,
            asked,
        }));
    }
    // What the items have there, those that meet the rest first.
    let wanted = missed.values.first().and_then(text).unwrap_or_default();
    let mut there: Vec<(bool, bool, String)> = Vec::new();
    for item in items.iter().filter(|i| missed.met(i) == Some(false)) {
        let Some(value) = item.has.get(&attribute).and_then(text) else {
            continue;
        };
        if !there.iter().any(|(_, _, v)| *v == value) {
            let other = asked[..at].iter().any(|c| c.met(item) == Some(false));
            there.push((other, !alike(&value, &wanted), value));
        }
    }
    there.sort_by_key(|(other, far, _)| (*other, *far));
    Some(Quiet::Empty(Empty::NoMatch {
        table,
        asked: missed.text(),
        there: there
            .into_iter()
            .take(SHOWN)
            .map(|(_, _, v)| format!("{attribute} = {v}"))
            .collect(),
    }))
}

/// The items asked for by their keys, one of which was not there.
fn batch(call: &Call, calls: &[Arc<Call>], runs: &[Run]) -> Option<Quiet> {
    let request = json(&call.request.body);
    let answer = json(&call.response.body);
    if answer["UnprocessedKeys"]
        .as_object()
        .is_some_and(|k| !k.is_empty())
    {
        return None;
    }
    request["RequestItems"]
        .as_object()?
        .iter()
        .find_map(|(table, asked)| {
            let asked = asked["Keys"].as_array()?;
            let names: Vec<String> = asked.first()?.as_object()?.keys().cloned().collect();
            let got = answer["Responses"][table].as_array()?;
            // (Read without its key, an item does not say which it is.)
            let got: Option<Vec<_>> = got.iter().map(|i| key_of(i, &names)).collect();
            let got = got?;
            let missing = asked
                .iter()
                .filter_map(|k| key_of(k, &names))
                .find(|k| !got.contains(k))?;
            let table = delivery::name(table);
            crate::quiet::no_item(call, table, &missing, &names, calls, runs)
        })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Op {
    /// `=`, `<>`, `<`, `<=`, `>`, `>=`.
    Is(&'static str),
    /// `begins_with`, `contains`.
    Has(&'static str),
    Between,
    In,
    Exists,
    Absent,
}

/// One of the conditions an item has to meet, all of them.
#[derive(Debug)]
pub(crate) struct Condition {
    pub attribute: String,
    pub op: Op,
    pub values: Vec<Value>,
}

impl Condition {
    /// `None` when that is not known.
    pub fn met(&self, item: &Item) -> Option<bool> {
        let Some(value) = item.has.get(&self.attribute) else {
            return item
                .whole
                .then_some(matches!(self.op, Op::Absent | Op::Is("<>")));
        };
        let first = self.values.first();
        let order = |other: &Value| compare(value, other);
        let both_binary = |other: &Value| value["B"].is_string() && other["B"].is_string();
        Some(match self.op {
            Op::Exists => true,
            Op::Absent => false,
            Op::Is("=") => value == first? || order(first?) == Some(std::cmp::Ordering::Equal),
            Op::Is("<>") => !(value == first? || order(first?) == Some(std::cmp::Ordering::Equal)),
            Op::Is(op) => {
                let other = first?;
                if both_binary(other) {
                    return None;
                }
                order(other).is_some_and(|o| match op {
                    "<" => o.is_lt(),
                    "<=" => o.is_le(),
                    ">" => o.is_gt(),
                    _ => o.is_ge(),
                })
            }
            Op::Between => {
                let (lo, hi) = (first?, self.values.get(1)?);
                if both_binary(lo) || both_binary(hi) {
                    return None;
                }
                order(lo).is_some_and(|o| o.is_ge()) && order(hi).is_some_and(|o| o.is_le())
            }
            Op::In => self
                .values
                .iter()
                .any(|v| v == value || order(v) == Some(std::cmp::Ordering::Equal)),
            // (What a list or a set holds is not looked into.)
            Op::Has("contains") => value["S"].as_str()?.contains(first?["S"].as_str()?),
            Op::Has(_) => value["S"]
                .as_str()
                .zip(first?["S"].as_str())
                .is_some_and(|(v, start)| v.starts_with(start)),
        })
    }

    /// As it is told: `pk = "USER#1"`.
    pub fn text(&self) -> String {
        let values: Vec<String> = self.values.iter().filter_map(text).collect();
        let name = &self.attribute;
        match self.op {
            Op::Is(op) => format!("{name} {op} {}", values.join(", ")),
            Op::Has(op) => format!("{name} {op} {}", values.join(", ")),
            Op::Between => format!("{name} BETWEEN {}", values.join(" AND ")),
            Op::In => format!("{name} IN ({})", values.join(", ")),
            Op::Exists | Op::Absent => name.clone(),
        }
    }
}

fn compare(a: &Value, b: &Value) -> Option<std::cmp::Ordering> {
    if let (Some(a), Some(b)) = (a["S"].as_str(), b["S"].as_str()) {
        return Some(a.cmp(b));
    }
    let (a, b) = (a["N"].as_str()?, b["N"].as_str()?);
    if let (Ok(ai), Ok(bi)) = (a.parse::<i128>(), b.parse::<i128>()) {
        return Some(ai.cmp(&bi));
    }
    a.parse::<f64>().ok()?.partial_cmp(&b.parse::<f64>().ok()?)
}

pub(crate) fn kind(value: &Value) -> Option<&'static str> {
    Some(match value.as_object()?.keys().next()?.as_str() {
        "S" => "String",
        "N" => "Number",
        "BOOL" => "Boolean",
        "B" => "Binary",
        "NULL" => "Null",
        "L" => "List",
        "M" => "Map",
        "SS" | "NS" | "BS" => "Set",
        _ => return None,
    })
}

/// The name of a type, in Chinese.
pub(crate) fn kind_zh(kind: &str) -> &str {
    match kind {
        "String" => "字符串",
        "Number" => "数字",
        "Boolean" => "布尔值",
        "Binary" => "二进制",
        "Null" => "空值",
        "List" => "列表",
        "Map" => "对象",
        "Set" => "集合",
        other => other,
    }
}

/// A value in a few words: `"open"`, `5`.
pub(crate) fn text(value: &Value) -> Option<String> {
    let (kind, value) = value.as_object()?.iter().next()?;
    let shown = match (kind.as_str(), value) {
        ("S", Value::String(s)) => format!("{:?}", short(s)),
        ("N", Value::String(n)) => n.clone(),
        ("BOOL", Value::Bool(b)) => b.to_string(),
        _ => return None,
    };
    Some(shown)
}

pub(crate) fn short(text: &str) -> String {
    const LONG: usize = 60;
    let line = text.lines().next().unwrap_or_default();
    match line.char_indices().nth(LONG) {
        Some((at, _)) => format!("{}…", &line[..at]),
        None => line.to_string(),
    }
}

/// An expression's words, names and signs.
pub(crate) fn tokens(expression: &str) -> Vec<&str> {
    let mut tokens: Vec<&str> = Vec::new();
    let mut rest = expression.trim_start();
    while let Some(first) = rest.chars().next() {
        let word =
            |c: char| c.is_alphanumeric() || matches!(c, '_' | '#' | ':' | '.' | '[' | ']' | '-');
        let end = if word(first) {
            rest.find(|c| !word(c)).unwrap_or(rest.len())
        } else if ["<>", "<=", ">="].iter().any(|op| rest.starts_with(op)) {
            2
        } else {
            first.len_utf8()
        };
        tokens.push(&rest[..end]);
        rest = rest[end..].trim_start();
    }
    tokens
}

/// The conditions of an expression that wants them all. `None` for any other
/// (an `OR`, a `NOT`, a path into a value).
pub(crate) fn conditions(expression: &str, request: &Value) -> Option<Vec<Condition>> {
    let tokens = tokens(expression);
    let is = |token: &str, word: &str| token.eq_ignore_ascii_case(word);
    let attribute = |token: &str| {
        let name = match token.starts_with('#') {
            true => request["ExpressionAttributeNames"][token].as_str()?,
            false if token.contains(['.', '[']) || token.starts_with(':') => return None,
            false => token,
        };
        Some(name.to_string())
    };
    let value = |token: &str| {
        let value = &request["ExpressionAttributeValues"][token];
        value.is_object().then(|| value.clone())
    };
    let mut all = Vec::new();
    let mut at = 0;
    while at < tokens.len() {
        let token = tokens[at];
        // (All are wanted: how they are grouped changes nothing.)
        if matches!(token, "(" | ")") || is(token, "AND") {
            at += 1;
            continue;
        }
        let next = |n: usize| tokens.get(at + n).copied();
        let (one, took) = if next(1)? == "(" {
            let end = tokens[at..].iter().position(|t| *t == ")")?;
            let of: Vec<&str> = tokens
                .get(at + 2..at + end)?
                .iter()
                .copied()
                .filter(|t| *t != ",")
                .collect();
            let op = match token.to_ascii_lowercase().as_str() {
                "begins_with" => Op::Has("begins_with"),
                "contains" => Op::Has("contains"),
                "attribute_exists" => Op::Exists,
                "attribute_not_exists" => Op::Absent,
                _ => return None,
            };
            let values: Option<Vec<Value>> = of.get(1..)?.iter().map(|t| value(t)).collect();
            let one = Condition {
                attribute: attribute(of.first()?)?,
                op,
                values: values?,
            };
            (one, end + 1)
        } else if is(next(1)?, "BETWEEN") {
            is(next(3)?, "AND").then_some(())?;
            let one = Condition {
                attribute: attribute(token)?,
                op: Op::Between,
                values: vec![value(next(2)?)?, value(next(4)?)?],
            };
            (one, 5)
        } else if is(next(1)?, "IN") {
            let end = tokens[at..].iter().position(|t| *t == ")")?;
            let values: Option<Vec<Value>> = tokens
                .get(at + 3..at + end)?
                .iter()
                .filter(|t| **t != ",")
                .map(|t| value(t))
                .collect();
            let one = Condition {
                attribute: attribute(token)?,
                op: Op::In,
                values: values?,
            };
            (one, end + 1)
        } else {
            let op = ["=", "<>", "<=", ">=", "<", ">"]
                .into_iter()
                .find(|op| Some(*op) == next(1))?;
            let one = Condition {
                attribute: attribute(token)?,
                op: Op::Is(op),
                values: vec![value(next(2)?)?],
            };
            (one, 3)
        };
        all.push(one);
        at += took;
    }
    Some(all)
}

/// Whether what a command died of names `attribute`, as a word of its own.
fn names_it(said: &str, attribute: &str) -> bool {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    said.match_indices(attribute).any(|(at, _)| {
        !said[..at].ends_with(word) && !said[at + attribute.len()..].starts_with(word)
    })
}

// -- The others -----------------------------------------------------------------------

fn prefix(call: &Call, calls: &[Arc<Call>], runs: &[Run]) -> Option<Empty> {
    let prefix = lenslet_core::wire::query_param(&call.path, "prefix").filter(|p| !p.is_empty())?;
    let answer = &call.response.body;
    if !answer.contains("<ListBucketResult")
        || answer.contains("<Contents>")
        || answer.contains("<CommonPrefixes>")
    {
        return None;
    }
    let bucket = name_of(call)?;
    let id = ResourceId::of_call(call, &bucket);
    let mut gone: Vec<String> = Vec::new();
    let mut there: Vec<(bool, String)> = Vec::new();
    let bare = prefix.trim_matches('/').to_lowercase();
    for c in before(call, calls, runs, Some(&id)).take(FAR) {
        let put = matches!(
            c.operation.as_str(),
            "PutObject" | "CopyObject" | "CompleteMultipartUpload"
        );
        // Which of them it deleted is in its body: enough that it did.
        if c.operation == "DeleteObjects" {
            return None;
        }
        let Some((_, key)) = object_of(c).filter(|_| put || c.operation == "DeleteObject") else {
            continue;
        };
        if gone.contains(&key) || there.iter().any(|(_, k)| *k == key) {
            continue;
        }
        if put {
            let far = bare.is_empty() || !key.to_lowercase().contains(&bare);
            there.push((far, key));
        } else {
            gone.push(key);
        }
    }
    // What was there was deleted, as asked; or it was filled some other way.
    if (there.is_empty() && !gone.is_empty()) || there.iter().any(|(_, k)| k.starts_with(&prefix)) {
        return None;
    }
    there.sort_by_key(|(far, _)| *far);
    Some(Empty::NoPrefix {
        bucket,
        prefix,
        there: there.into_iter().take(SHOWN).map(|(_, k)| k).collect(),
    })
}

/// The stream a call of Kinesis names.
pub(crate) fn stream(c: &Call) -> Option<String> {
    let body = json(&c.request.body);
    let arn = || body["StreamARN"].as_str().map(delivery::name);
    body["StreamName"].as_str().or_else(arn).map(Into::into)
}

fn records(call: &Call, calls: &[Arc<Call>], runs: &[Run]) -> Option<Empty> {
    let answer = json(&call.response.body);
    if !answer["Records"].as_array()?.is_empty() {
        return None;
    }
    // Back from the iterator it read with to where that began.
    let mut iterator = json(&call.request.body)["ShardIterator"]
        .as_str()?
        .to_string();
    let mut began = None;
    for c in past(call, calls, runs) {
        let (asked, answer) = (json(&c.request.body), json(&c.response.body));
        match c.operation.as_str() {
            "GetRecords" if answer["NextShardIterator"].as_str() == Some(&iterator) => {
                if !answer["Records"].as_array()?.is_empty() {
                    return None;
                }
                iterator = asked["ShardIterator"].as_str()?.to_string();
            }
            "GetShardIterator" if answer["ShardIterator"].as_str() == Some(&iterator) => {
                if asked["ShardIteratorType"] != "LATEST" {
                    return None;
                }
                began = Some(c);
                break;
            }
            _ => {}
        }
    }
    let began = began?;
    let stream = stream(began)?;
    let puts = |c: &&Arc<Call>| {
        c.operation.starts_with("PutRecord") && self::stream(c).as_ref() == Some(&stream)
    };
    // (None came before, or one came after and is on another shard.)
    let last = past(call, calls, runs).find(puts)?;
    (last.seq < began.seq).then_some(Empty::FromLatest { stream })
}

/// The parameters put and not deleted since.
fn put_parameters(call: &Call, calls: &[Arc<Call>], runs: &[Run]) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut there = Vec::new();
    for c in past(call, calls, runs) {
        let body = json(&c.request.body);
        let put = match c.operation.as_str() {
            "PutParameter" => true,
            "DeleteParameter" | "DeleteParameters" => false,
            _ => continue,
        };
        let many = body["Names"].as_array().into_iter().flatten();
        for name in many
            .chain(std::iter::once(&body["Name"]))
            .filter_map(Value::as_str)
        {
            if seen.insert(name.to_string()) && put {
                there.push(name.to_string());
            }
        }
    }
    there.sort();
    there
}

fn path(call: &Call, calls: &[Arc<Call>], runs: &[Run]) -> Option<Empty> {
    if !json(&call.response.body)["Parameters"]
        .as_array()?
        .is_empty()
    {
        return None;
    }
    let request = json(&call.request.body);
    // (A filter of its own may have left them out.)
    if !request["ParameterFilters"].is_null() {
        return None;
    }
    let path = request["Path"].as_str()?.to_string();
    let under = format!("{}/", path.trim_end_matches('/'));
    let mut there = put_parameters(call, calls, runs);
    if let Some(at) = there.iter().position(|name| name.starts_with(&under)) {
        let deeper = request["Recursive"] != true && there[at][under.len()..].contains('/');
        return deeper.then(|| Empty::Deeper {
            path,
            there: there.swap_remove(at),
        });
    }
    there.sort_by_key(|name| !alike(name, &path));
    there.truncate(SHOWN);
    Some(Empty::NoPath { path, there })
}

fn parameters(call: &Call, calls: &[Arc<Call>], runs: &[Run]) -> Option<Empty> {
    let answer = json(&call.response.body);
    let name = answer["InvalidParameters"][0].as_str()?.to_string();
    let meant = put_parameters(call, calls, runs)
        .into_iter()
        .find(|n| alike(n, &name) && *n != name);
    Some(Empty::LeftOut { name, meant })
}

fn messages(call: &Call, calls: &[Arc<Call>], runs: &[Run]) -> Option<Empty> {
    let answer = json(&call.response.body);
    if !answer["events"].as_array()?.is_empty() || answer["nextToken"].is_string() {
        return None;
    }
    let request = json(&call.request.body);
    // One word, or one quoted phrase: a pattern of more is not read here.
    let pattern = request["filterPattern"].as_str()?.trim();
    let asked = match pattern.strip_prefix('"').and_then(|p| p.strip_suffix('"')) {
        Some(phrase) if !phrase.contains('"') => phrase,
        None if pattern.chars().all(|c| c.is_alphanumeric() || c == '_') => pattern,
        _ => return None,
    };
    if asked.is_empty() {
        return None;
    }
    let group = name_of(call)?;
    let small = asked.to_lowercase();
    let message = past(call, calls, runs)
        .filter(|c| c.operation == "PutLogEvents" && name_of(c).as_ref() == Some(&group))
        .find_map(|c| {
            let body = json(&c.request.body);
            let each = body["logEvents"].as_array()?.iter();
            each.filter_map(|e| e["message"].as_str())
                .find(|m| m.to_lowercase().contains(&small))
                .map(String::from)
        })?;
    // (It has the word as asked: the time asked for leaves it out.)
    (!message.contains(asked)).then(|| Empty::Capitals {
        group,
        asked: asked.into(),
        message: short(&message),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asks(expression: &str) -> Option<Vec<String>> {
        let request = serde_json::json!({
            "ExpressionAttributeNames": {"#n": "status"},
            "ExpressionAttributeValues": {":a": {"S": "a"}, ":n": {"N": "5"}, ":m": {"N": "9"}},
        });
        let all = conditions(expression, &request)?;
        Some(all.iter().map(Condition::text).collect())
    }

    #[test]
    fn reads_the_conditions_that_are_all_wanted() {
        let read = |expression: &str| asks(expression).unwrap().join("; ");
        assert_eq!(read("pk = :a"), "pk = \"a\"");
        assert_eq!(
            read("(pk = :a AND begins_with(#n, :a))"),
            "pk = \"a\"; status begins_with \"a\""
        );
        assert_eq!(
            read("pk=:a and price BETWEEN :n AND :m and #n<>:a"),
            "pk = \"a\"; price BETWEEN 5 AND 9; status <> \"a\""
        );
        assert_eq!(
            read("((a >= :n) AND b IN (:n, :m)) AND attribute_exists(#n)"),
            "a >= 5; b IN (5, 9); status"
        );
    }

    #[test]
    fn leaves_alone_what_it_does_not_read() {
        for expression in [
            "a = :a OR b = :a",
            "NOT a = :a",
            "a.b = :a",
            "#other = :a",
            "a = :other",
            "size(a) > :n",
            "a = b",
            "a =",
            "begins_with(a",
            "begins_with()",
            "a IN )",
        ] {
            assert_eq!(asks(expression), None, "{expression}");
        }
    }

    #[test]
    fn an_item_meets_a_condition_or_not_or_it_is_not_known() {
        let request = serde_json::json!({"ExpressionAttributeValues": {
            ":n": {"N": "5"}, ":s": {"S": "5"},
        }});
        let item = |whole| Item {
            key: String::new(),
            has: serde_json::json!({"n": {"N": "5.0"}, "l": {"L": []}})
                .as_object()
                .unwrap()
                .clone(),
            whole,
        };
        let met = |expression: &str, whole| {
            conditions(expression, &request).unwrap()[0].met(&item(whole))
        };
        assert_eq!(met("n = :n", true), Some(true));
        assert_eq!(met("n < :n", true), Some(false));
        assert_eq!(met("n = :s", true), Some(false));
        assert_eq!(met("gone = :n", true), Some(false));
        assert_eq!(met("gone = :n", false), None);
        assert_eq!(met("contains(l, :s)", true), None);
        assert_eq!(met("attribute_not_exists(gone)", true), Some(true));
    }

    #[test]
    fn a_name_is_a_word_of_its_own() {
        assert!(names_it("KeyError: 'name'", "name"));
        assert!(!names_it("KeyError: 'username'", "name"));
        assert!(!names_it("NameError: name_of", "name"));
    }
}
