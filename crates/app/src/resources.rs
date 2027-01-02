//! What exists in the local AWS, asked of the emulator itself with each
//! service's own List, Describe and Get operations, called in-process (they
//! never show up as calls): the inventory, refreshed shortly after a call that
//! may have changed something, and one resource's contents when the window
//! opens it.

use std::{sync::Arc, time::Duration};

use bytes::Bytes;
use serde_json::{Value, json};
use tokio::sync::Notify;

use crate::{
    emulator::Emulator,
    session::{Group, Resource, Sent, Session},
};

/// Calls in a burst share one refresh.
const SETTLE: Duration = Duration::from_millis(150);
/// The most items a service lists.
const MAX_ITEMS: usize = 200;
/// The most rows one resource's contents show.
const MAX_ROWS: usize = 500;
/// The most text an object, secret or parameter shows.
const MAX_TEXT: usize = 256 * 1024;

#[derive(Clone, Default)]
pub struct Refresher {
    notify: Arc<Notify>,
}

impl Refresher {
    pub fn poke(&self) {
        self.notify.notify_one();
    }

    pub async fn run(self, emulator: Emulator, session: Session) {
        loop {
            self.notify.notified().await;
            tokio::time::sleep(SETTLE).await;
            let generation = session.generation();
            let started = std::time::Instant::now();
            let regions = session.regions();
            let groups = inventory_in(&emulator, &regions).await;
            // A fresh start during the refresh makes these stale.
            if session.generation() == generation {
                session.set_resources(groups);
            }
            // Under a stream of changes, look again only after resting as
            // long as looking took: the calls themselves keep most of the
            // engine.
            tokio::time::sleep(started.elapsed().min(std::time::Duration::from_secs(5))).await;
        }
    }
}

/// The signing names of the services the inventory lists, in its order.
pub const LISTED: &[&str] = &[
    "s3",
    "dynamodb",
    "sqs",
    "sns",
    "lambda",
    "apigateway",
    "ses",
    "logs",
    "secretsmanager",
    "ssm",
    "events",
    "states",
    "kinesis",
    "kms",
    "iam",
    "cognito-idp",
    "firehose",
    "monitoring",
];

pub async fn inventory(emulator: &Emulator) -> Vec<Group> {
    let default = [crate::engine::REGION.to_string()];
    inventory_in(emulator, &default).await
}

/// Inventory across every active region in `regions` (default region first).
/// Global services (S3, IAM, SES identities) are listed once; regional
/// services are merged across active regions, each resource saying its own
/// when it is not the default.
pub async fn inventory_in(emulator: &Emulator, regions: &[String]) -> Vec<Group> {
    let mut by_service: std::collections::HashMap<&'static str, Vec<Resource>> =
        std::collections::HashMap::new();
    let default_ask = Ask::new(emulator);

    // S3: buckets and how many objects each holds (global namespace).
    let mut buckets = Vec::new();
    if let Some(xml) = default_ask.rest("s3", "GET", "/").await {
        for name in tags(&xml, "Name").into_iter().take(MAX_ITEMS) {
            let count = default_ask
                .rest("s3", "GET", &format!("/{name}?list-type=2&max-keys=1000"))
                .await
                .and_then(|xml| tags(&xml, "KeyCount").first()?.parse::<u64>().ok());
            buckets.push(Resource {
                id: name.clone(),
                name,
                count,
                ..Default::default()
            });
        }
    }
    if !buckets.is_empty() {
        by_service.insert("s3", buckets);
    }

    // IAM: roles (global service).
    if let Some(xml) = default_ask
        .query("iam", "Action=ListRoles&Version=2010-05-08")
        .await
    {
        let roles: Vec<Resource> = tags(&xml, "RoleName")
            .into_iter()
            .take(MAX_ITEMS)
            .map(|n| Resource {
                id: n.clone(),
                name: n,
                count: None,
                ..Default::default()
            })
            .collect();
        if !roles.is_empty() {
            by_service.insert("iam", roles);
        }
    }

    // SES: identities (shared across v1 and v2 in the emulator) + sent emails.
    let (sent, _) = emulator.sent_emails(None, 500);
    let mut ses_items = Vec::new();
    let mut matched_email_ids = std::collections::HashSet::new();
    if let Some(v) = default_ask
        .rest_json("ses", "GET", "/v2/email/identities")
        .await
    {
        for item in v["EmailIdentities"]
            .as_array()
            .into_iter()
            .flatten()
            .take(MAX_ITEMS)
        {
            let Some(name) = item["IdentityName"].as_str() else {
                continue;
            };
            let count = sent
                .iter()
                .filter(|m| {
                    let hit = crate::emulator::sent_from(&m.from, name);
                    if hit {
                        matched_email_ids.insert(m.id.clone());
                    }
                    hit
                })
                .count() as u64;
            ses_items.push(Resource {
                id: name.to_string(),
                name: name.to_string(),
                count: (count > 0).then_some(count),
                ..Default::default()
            });
        }
    }
    let unmatched = sent
        .iter()
        .filter(|m| !matched_email_ids.contains(&m.id))
        .count() as u64;
    if unmatched > 0 || (ses_items.is_empty() && !sent.is_empty()) {
        ses_items.push(Resource {
            id: "*".to_string(),
            name: "Sent emails".to_string(),
            count: Some(sent.len() as u64),
            ..Default::default()
        });
    }
    if !ses_items.is_empty() {
        by_service.insert("ses", ses_items);
    }

    // Regional services across every active region.
    let active: Vec<&str> = if regions.is_empty() {
        vec![crate::engine::REGION]
    } else {
        regions.iter().map(String::as_str).collect()
    };
    for region in active {
        let regional = inventory_region(emulator, region).await;
        let non_default = region != crate::engine::REGION;
        for (service, mut items) in regional {
            if non_default {
                for r in &mut items {
                    r.region = Some(region.to_string());
                }
            }
            by_service.entry(service).or_default().extend(items);
        }
    }

    let mut groups = Vec::new();
    for &service in LISTED {
        if let Some(items) = by_service.remove(service)
            && !items.is_empty()
        {
            groups.push(Group { service, items });
        }
    }
    groups
}

async fn inventory_region(emulator: &Emulator, region: &str) -> Vec<(&'static str, Vec<Resource>)> {
    let ask = Ask::for_region(emulator, region);
    let mut groups: Vec<(&'static str, Vec<Resource>)> = Vec::new();
    let mut add = |service: &'static str, items: Vec<Resource>| {
        if !items.is_empty() {
            groups.push((service, items));
        }
    };

    // DynamoDB: tables and their item counts (read directly from state so
    // background refreshes never consume read capacity or pollute CloudWatch).
    let mut tables = Vec::new();
    let mut exclusive_start: Option<String> = None;
    for _ in 0..5 {
        let mut body = json!({});
        if let Some(start) = &exclusive_start {
            body["ExclusiveStartTableName"] = json!(start);
        }
        let Some(v) = ask
            .json("dynamodb", "DynamoDB_20120810.ListTables", "1.0", body)
            .await
        else {
            break;
        };
        for name in strings(&v["TableNames"]) {
            if tables.len() >= MAX_ITEMS {
                break;
            }
            let count = emulator.table_item_count(&name, region);
            tables.push(Resource {
                id: name.clone(),
                name,
                count,
                ..Default::default()
            });
        }
        exclusive_start = v["LastEvaluatedTableName"].as_str().map(str::to_string);
        if exclusive_start.is_none() || tables.len() >= MAX_ITEMS {
            break;
        }
    }
    add("dynamodb", tables);

    // SQS: queues and the messages waiting in them, and which are other
    // queues' dead-letter queues.
    let mut queues = Vec::new();
    let mut dead_letter_queues = std::collections::HashSet::new();
    if let Some(v) = ask
        .json("sqs", "AmazonSQS.ListQueues", "1.0", json!({}))
        .await
    {
        for url in strings(&v["QueueUrls"]).into_iter().take(MAX_ITEMS) {
            let waiting = ask
                .json(
                    "sqs",
                    "AmazonSQS.GetQueueAttributes",
                    "1.0",
                    json!({"QueueUrl": url, "AttributeNames": ["ApproximateNumberOfMessages", "RedrivePolicy"]}),
                )
                .await;
            let count = waiting.as_ref().and_then(|v| {
                v["Attributes"]["ApproximateNumberOfMessages"]
                    .as_str()?
                    .parse::<u64>()
                    .ok()
            });
            // The queue its failed messages go to.
            let redrive = waiting
                .as_ref()
                .and_then(|v| v["Attributes"]["RedrivePolicy"].as_str())
                .and_then(|p| serde_json::from_str::<Value>(p).ok())
                .and_then(|p| p["deadLetterTargetArn"].as_str().map(str::to_string))
                .map(|arn| arn.rsplit(':').next().unwrap_or_default().to_string());
            dead_letter_queues.extend(redrive.clone());
            let name = url.rsplit('/').next().unwrap_or(&url).to_string();
            queues.push(Resource {
                name,
                id: url,
                count,
                redrive,
                ..Default::default()
            });
        }
    }
    // The functions that take each queue's messages.
    let mut consumers: std::collections::HashMap<String, Vec<String>> = Default::default();
    if !queues.is_empty()
        && let Some(v) = ask
            .rest_json("lambda", "GET", "/2015-03-31/event-source-mappings/")
            .await
    {
        for mapping in v["EventSourceMappings"].as_array().into_iter().flatten() {
            let (Some(source), Some(function)) = (
                mapping["EventSourceArn"].as_str(),
                mapping["FunctionArn"].as_str(),
            ) else {
                continue;
            };
            if source.starts_with("arn:aws:sqs:") {
                let queue = source.rsplit(':').next().unwrap_or_default().to_string();
                let function = function
                    .split(":function:")
                    .nth(1)
                    .unwrap_or(function)
                    .split(':')
                    .next()
                    .unwrap_or_default()
                    .to_string();
                consumers.entry(queue).or_default().push(function);
            }
        }
    }
    for queue in &mut queues {
        queue.dead_letter = dead_letter_queues.contains(&queue.name);
        queue.consumers = consumers.remove(&queue.name).unwrap_or_default();
        queue.consumers.sort();
        queue.consumers.dedup();
    }
    add("sqs", queues);

    let mut topics: Vec<Resource> = ask
        .query("sns", "Action=ListTopics&Version=2010-03-31")
        .await
        .map(|xml| {
            let arns = tags(&xml, "TopicArn");
            arns.iter().map(|arn| named_by_arn(arn)).collect()
        })
        .unwrap_or_default();
    // (Of the first page alone it cannot be told.)
    if !topics.is_empty()
        && let Some(xml) = ask
            .query("sns", "Action=ListSubscriptions&Version=2010-03-31")
            .await
        && !xml.contains("<NextToken>")
    {
        let heard = tags(&xml, "TopicArn");
        for topic in &mut topics {
            topic.unheard = !heard.contains(&topic.id);
        }
    }
    add("sns", topics);
    add(
        "lambda",
        ask.rest_json("lambda", "GET", "/2015-03-31/functions/")
            .await
            .map(|v| list(&v["Functions"], "FunctionName", "FunctionName"))
            .unwrap_or_default(),
    );
    add(
        "logs",
        ask.json("logs", "Logs_20140328.DescribeLogGroups", "1.1", json!({}))
            .await
            .map(|v| list(&v["logGroups"], "logGroupName", "logGroupName"))
            .unwrap_or_default(),
    );
    add(
        "secretsmanager",
        ask.json(
            "secretsmanager",
            "secretsmanager.ListSecrets",
            "1.1",
            json!({}),
        )
        .await
        .map(|v| list(&v["SecretList"], "Name", "ARN"))
        .unwrap_or_default(),
    );
    add(
        "ssm",
        ask.json("ssm", "AmazonSSM.DescribeParameters", "1.1", json!({}))
            .await
            .map(|v| list(&v["Parameters"], "Name", "Name"))
            .unwrap_or_default(),
    );
    add(
        "events",
        ask.json("events", "AWSEvents.ListRules", "1.1", json!({}))
            .await
            .map(|v| list(&v["Rules"], "Name", "Name"))
            .unwrap_or_default(),
    );
    add(
        "states",
        ask.json(
            "states",
            "AWSStepFunctions.ListStateMachines",
            "1.0",
            json!({}),
        )
        .await
        .map(|v| list(&v["stateMachines"], "name", "stateMachineArn"))
        .unwrap_or_default(),
    );
    add(
        "kinesis",
        ask.json("kinesis", "Kinesis_20131202.ListStreams", "1.1", json!({}))
            .await
            .map(|v| {
                strings(&v["StreamNames"])
                    .into_iter()
                    .map(|n| Resource {
                        id: n.clone(),
                        name: n,
                        count: None,
                        ..Default::default()
                    })
                    .collect()
            })
            .unwrap_or_default(),
    );
    // Cognito: user pools and their users.
    let mut pools = Vec::new();
    if let Some(v) = ask
        .json(
            "cognito-idp",
            "AWSCognitoIdentityProviderService.ListUserPools",
            "1.1",
            json!({"MaxResults": 60}),
        )
        .await
    {
        for pool in v["UserPools"]
            .as_array()
            .into_iter()
            .flatten()
            .take(MAX_ITEMS)
        {
            let (Some(name), Some(id)) = (pool["Name"].as_str(), pool["Id"].as_str()) else {
                continue;
            };
            let count = ask
                .json(
                    "cognito-idp",
                    "AWSCognitoIdentityProviderService.DescribeUserPool",
                    "1.1",
                    json!({"UserPoolId": id}),
                )
                .await
                .and_then(|d| d["UserPool"]["EstimatedNumberOfUsers"].as_u64());
            pools.push(Resource {
                name: name.to_string(),
                id: id.to_string(),
                count,
                ..Default::default()
            });
        }
    }
    add("cognito-idp", pools);
    // Firehose: delivery streams.
    add(
        "firehose",
        ask.json(
            "firehose",
            "Firehose_20150804.ListDeliveryStreams",
            "1.1",
            json!({"Limit": 100}),
        )
        .await
        .map(|v| {
            strings(&v["DeliveryStreamNames"])
                .into_iter()
                .map(|n| Resource {
                    id: n.clone(),
                    name: n,
                    ..Default::default()
                })
                .collect()
        })
        .unwrap_or_default(),
    );
    // CloudWatch: your own metrics (not AWS's), and alarms.
    let mut watched = Vec::new();
    {
        // Each set of dimensions a metric was put with is a metric of its own.
        let mut seen = std::collections::BTreeMap::new();
        let mut token: Option<String> = None;
        for _ in 0..10 {
            let mut form = "Action=ListMetrics&Version=2010-08-01".to_string();
            if let Some(t) = &token {
                form.push_str(&format!("&NextToken={}", encode(t)));
            }
            let Some(xml) = ask.query("monitoring", &form).await else {
                break;
            };
            for metric in outer_blocks(&first_tag_raw(&xml, "Metrics"), "member") {
                let dimensions = first_tag_raw(&metric, "Dimensions");
                let own = metric.replacen(&dimensions, "", 1);
                let namespace = first_tag(&own, "Namespace");
                let name = first_tag(&own, "MetricName");
                if namespace.is_empty() || name.is_empty() || namespace.starts_with("AWS/") {
                    continue;
                }
                let mut dimensions: Vec<(String, String)> = blocks(&dimensions, "member")
                    .iter()
                    .map(|d| (first_tag(d, "Name"), first_tag(d, "Value")))
                    .collect();
                dimensions.sort();
                let mut shown = format!("{namespace}/{name}");
                for (k, v) in &dimensions {
                    shown.push_str(&format!(" · {k}={v}"));
                }
                let id = encode_metric_id(&namespace, &name, &dimensions);
                seen.insert(shown, id);
            }
            token = Some(first_tag(&xml, "NextToken")).filter(|t| !t.is_empty());
            if token.is_none() || seen.len() >= MAX_ITEMS {
                break;
            }
        }
        watched.extend(seen.into_iter().take(MAX_ITEMS).map(|(name, id)| Resource {
            id,
            name,
            ..Default::default()
        }));
    }
    {
        let mut alarm_count = 0;
        let mut token: Option<String> = None;
        for _ in 0..5 {
            let mut form =
                format!("Action=DescribeAlarms&Version=2010-08-01&MaxRecords=100{ALARM_TYPES}");
            if let Some(t) = &token {
                form.push_str(&format!("&NextToken={}", encode(t)));
            }
            let Some(xml) = ask.query("monitoring", &form).await else {
                break;
            };
            for name in tags(&xml, "AlarmName") {
                if alarm_count >= MAX_ITEMS {
                    break;
                }
                watched.push(Resource {
                    id: format!("alarm:{name}"),
                    name,
                    ..Default::default()
                });
                alarm_count += 1;
            }
            token = Some(first_tag(&xml, "NextToken")).filter(|t| !t.is_empty());
            if token.is_none() || alarm_count >= MAX_ITEMS {
                break;
            }
        }
    }
    add("monitoring", watched);
    add(
        "kms",
        ask.json("kms", "TrentService.ListAliases", "1.1", json!({}))
            .await
            .map(|v| {
                v["Aliases"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    // AWS's own aliases exist in every account.
                    .filter(|a| {
                        !a["AliasName"]
                            .as_str()
                            .unwrap_or_default()
                            .starts_with("alias/aws/")
                    })
                    .filter_map(|a| {
                        Some(Resource {
                            name: a["AliasName"].as_str()?.to_string(),
                            id: a["TargetKeyId"].as_str().unwrap_or_default().to_string(),
                            count: None,
                            ..Default::default()
                        })
                    })
                    .take(MAX_ITEMS)
                    .collect()
            })
            .unwrap_or_default(),
    );
    // API Gateway: v1 REST APIs and v2 HTTP/WebSocket APIs.
    let mut apis = Vec::new();
    if let Some(v) = ask.rest_json("apigateway", "GET", "/restapis").await {
        for api in v["item"]
            .as_array()
            .or_else(|| v["items"].as_array())
            .into_iter()
            .flatten()
            .take(MAX_ITEMS)
        {
            let Some(id) = api["id"].as_str() else {
                continue;
            };
            let name = api["name"].as_str().filter(|n| !n.is_empty()).unwrap_or(id);
            apis.push(Resource {
                name: name.to_string(),
                id: format!("v1:{id}"),
                count: None,
                ..Default::default()
            });
        }
    }
    if let Some(v) = ask.rest_json("apigateway", "GET", "/v2/apis").await {
        for api in v["Items"]
            .as_array()
            .or_else(|| v["items"].as_array())
            .into_iter()
            .flatten()
            .take(MAX_ITEMS)
        {
            let Some(id) = api["ApiId"].as_str().or_else(|| api["apiId"].as_str()) else {
                continue;
            };
            let name = api["Name"]
                .as_str()
                .or_else(|| api["name"].as_str())
                .filter(|n| !n.is_empty())
                .unwrap_or(id);
            apis.push(Resource {
                name: name.to_string(),
                id: format!("v2:{id}"),
                count: None,
                ..Default::default()
            });
        }
    }
    add("apigateway", apis);
    groups
}

/// One resource's contents, as the window shows them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Contents {
    /// Name and value pairs: configuration, attributes.
    pub fields: Vec<(String, String)>,
    /// Rows under named columns: objects, items, log events, executions.
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
    /// More rows exist than are shown.
    pub truncated: bool,
    /// A value: a secret's, a parameter's, an object's.
    pub text: Option<String>,
    /// Its numbers drawn small, above its fields: none, where it has none.
    pub charts: Vec<Chart>,
    /// Rows of something else it holds (a table's stream records), under
    /// their title.
    pub more: Option<(String, Vec<String>, Vec<Vec<String>>)>,
}

/// A small picture of a resource's numbers. Labels are in English, put in
/// the window's language as they are drawn.
#[derive(Clone, Debug, PartialEq)]
pub enum Chart {
    /// Values over time, oldest first, and the line an alarm fires at.
    Spark {
        label: String,
        points: Vec<f64>,
        threshold: Option<f64>,
    },
    /// One column per run, oldest first: a lead part (a cold start) and the
    /// rest, against a limit (the timeout), in milliseconds.
    Columns {
        label: String,
        columns: Vec<(f64, f64)>,
        limit: Option<f64>,
    },
    /// Named amounts, each a bar against the largest.
    Rows {
        label: String,
        rows: Vec<(String, f64)>,
    },
    /// What is used of a whole.
    Meter {
        label: String,
        used: f64,
        total: f64,
        note: Option<String>,
    },
    /// Counts side by side, as parts of one strip: where a queue's messages
    /// are.
    Flow {
        label: String,
        parts: Vec<(String, u64)>,
    },
}

/// What `resource` of `service` holds.
pub async fn contents(emulator: &Emulator, service: &str, resource: &Resource) -> Contents {
    let region = resource.region.as_deref().unwrap_or(crate::engine::REGION);
    let ask = Ask::for_region(emulator, region);
    let id = resource.id.as_str();
    let mut out = Contents::default();
    if let Some(r) = &resource.region {
        out.fields.push(("Region".into(), r.clone()));
    }
    match service {
        "s3" => {
            if let Some(xml) = ask
                .rest(
                    "s3",
                    "GET",
                    &format!("/{id}?list-type=2&max-keys={MAX_ROWS}"),
                )
                .await
            {
                out.columns = vec!["Key".into(), "Size".into(), "Last modified".into()];
                for object in blocks(&xml, "Contents") {
                    out.rows.push(vec![
                        first_tag(&object, "Key"),
                        first_tag(&object, "Size")
                            .parse::<u64>()
                            .map(bytes_label)
                            .unwrap_or_default(),
                        first_tag(&object, "LastModified"),
                    ]);
                }
                out.truncated = first_tag(&xml, "IsTruncated") == "true";
            }
        }
        "dynamodb" => {
            if let Some(v) = ask
                .json(
                    "dynamodb",
                    "DynamoDB_20120810.DescribeTable",
                    "1.0",
                    json!({"TableName": id}),
                )
                .await
            {
                let table = &v["Table"];
                let keys: Vec<String> = table["KeySchema"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|k| {
                        Some(format!(
                            "{} ({})",
                            k["AttributeName"].as_str()?,
                            k["KeyType"].as_str()?
                        ))
                    })
                    .collect();
                out.fields.push(("Key".into(), keys.join(", ")));
                push_str(&mut out.fields, "Status", &table["TableStatus"]);
                push_str(
                    &mut out.fields,
                    "Billing",
                    &table["BillingModeSummary"]["BillingMode"],
                );
                push_str(&mut out.fields, "ARN", &table["TableArn"]);
                // Its stream, which DynamoDB Streams serves.
                if table["StreamSpecification"]["StreamEnabled"].as_bool() == Some(true) {
                    push_str(
                        &mut out.fields,
                        "Stream",
                        &table["StreamSpecification"]["StreamViewType"],
                    );
                }
                // What it consumed in the last hour, as CloudWatch has it.
                let mut used = Vec::new();
                for (label, metric) in [
                    ("Reads", "ConsumedReadCapacityUnits"),
                    ("Writes", "ConsumedWriteCapacityUnits"),
                ] {
                    if let Some(units) = consumed(&ask, id, metric).await {
                        used.push((label.to_string(), units));
                    }
                }
                if !used.is_empty() {
                    out.charts.push(Chart::Rows {
                        label: "Capacity used (last hour)".into(),
                        rows: used,
                    });
                }
                // What its stream holds lately: each change, newest first.
                if let Some(stream) = table["LatestStreamArn"].as_str() {
                    let records = stream_records(&ask, stream).await;
                    if !records.is_empty() {
                        out.more = Some((
                            "Stream records".into(),
                            vec!["Time".into(), "Event".into(), "Keys".into()],
                            records,
                        ));
                    }
                }
                let key_names: Vec<String> = table["KeySchema"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|k| k["AttributeName"].as_str().map(str::to_string))
                    .collect();
                if let Some(scan) = ask
                    .json(
                        "dynamodb",
                        "DynamoDB_20120810.Scan",
                        "1.0",
                        json!({"TableName": id, "Limit": MAX_ROWS}),
                    )
                    .await
                {
                    let items: Vec<&serde_json::Map<String, Value>> = scan["Items"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_object)
                        .collect();
                    // Key attributes first, then the others in first-seen order.
                    let mut columns = key_names;
                    for item in &items {
                        for name in item.keys() {
                            if !columns.contains(name) {
                                columns.push(name.clone());
                            }
                        }
                    }
                    out.rows = items
                        .iter()
                        .map(|item| {
                            columns
                                .iter()
                                .map(|c| item.get(c).map(attribute_label).unwrap_or_default())
                                .collect()
                        })
                        .collect();
                    out.columns = columns;
                    out.truncated = scan.get("LastEvaluatedKey").is_some();
                }
            }
        }
        "sqs" => {
            if let Some(v) = ask
                .json(
                    "sqs",
                    "AmazonSQS.GetQueueAttributes",
                    "1.0",
                    json!({"QueueUrl": id, "AttributeNames": ["All"]}),
                )
                .await
            {
                out.fields.push(("URL".into(), id.to_string()));
                if let Some(attributes) = v["Attributes"].as_object() {
                    for (name, value) in attributes {
                        // (How many messages is on the strip.)
                        if !name.starts_with("ApproximateNumberOfMessages") {
                            out.fields
                                .push((name.clone(), value.as_str().unwrap_or_default().into()));
                        }
                    }
                    out.fields[1..].sort();
                    let count = |name: &str| {
                        attributes
                            .get(name)
                            .and_then(Value::as_str)
                            .and_then(|n| n.parse::<u64>().ok())
                            .unwrap_or(0)
                    };
                    let parts: Vec<(String, u64)> = [
                        ("Visible", "ApproximateNumberOfMessages"),
                        ("In flight", "ApproximateNumberOfMessagesNotVisible"),
                        ("Delayed", "ApproximateNumberOfMessagesDelayed"),
                    ]
                    .into_iter()
                    .map(|(label, name)| (label.to_string(), count(name)))
                    .collect();
                    out.charts.push(Chart::Flow {
                        label: "Messages".into(),
                        parts,
                    });
                }
                // What it holds, looked at where the engine keeps it: a
                // peek receives nothing.
                let name = id.trim_end_matches('/').rsplit('/').next().unwrap_or(id);
                let (held, truncated) = emulator.peek(name, region, MAX_ROWS);
                if !held.is_empty() {
                    out.truncated = truncated;
                    out.columns = vec![
                        "Body".into(),
                        "State".into(),
                        "Received".into(),
                        "Age".into(),
                        "Message ID".into(),
                    ];
                    out.rows = held
                        .into_iter()
                        .map(|m| {
                            vec![
                                m.body,
                                match m.state {
                                    crate::emulator::MessageState::Visible => "visible",
                                    crate::emulator::MessageState::InFlight => "in flight",
                                    crate::emulator::MessageState::Delayed => "delayed",
                                }
                                .into(),
                                m.received.to_string(),
                                crate::functions::ms_label(m.age_ms as f64),
                                m.id,
                            ]
                        })
                        .collect();
                }
            }
        }
        "sns" => {
            out.fields.push(("ARN".into(), id.to_string()));
            if let Some(xml) = ask
                .query(
                    "sns",
                    &format!(
                        "Action=ListSubscriptionsByTopic&Version=2010-03-31&TopicArn={}",
                        encode(id)
                    ),
                )
                .await
            {
                out.columns = vec!["Protocol".into(), "Endpoint".into(), "Subscription".into()];
                for member in blocks(&xml, "member") {
                    out.rows.push(vec![
                        first_tag(&member, "Protocol"),
                        first_tag(&member, "Endpoint"),
                        first_tag(&member, "SubscriptionArn"),
                    ]);
                }
            }
        }
        "lambda" => {
            if let Some(v) = ask
                .rest_json("lambda", "GET", &format!("/2015-03-31/functions/{id}"))
                .await
            {
                let c = &v["Configuration"];
                for (label, key) in [
                    ("Runtime", "Runtime"),
                    ("Handler", "Handler"),
                    ("Memory", "MemorySize"),
                    ("Timeout", "Timeout"),
                    ("Role", "Role"),
                    ("State", "State"),
                    ("Last modified", "LastModified"),
                    ("ARN", "FunctionArn"),
                ] {
                    push_str(&mut out.fields, label, &c[key]);
                }
                if let Some(vars) = c["Environment"]["Variables"].as_object() {
                    for (name, value) in vars {
                        out.fields.push((
                            format!("${name}"),
                            value.as_str().unwrap_or_default().to_string(),
                        ));
                    }
                }
                // Its runs lately, from their REPORTs: how long each took
                // against its timeout, and the most memory any used.
                let log_group = c["LoggingConfig"]["LogGroup"]
                    .as_str()
                    .filter(|g| !g.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("/aws/lambda/{id}"));
                let reports = reports(&ask, &log_group).await;
                if !reports.is_empty() {
                    let timeout = c["Timeout"].as_f64().map(|s| s * 1000.0);
                    out.charts.push(Chart::Columns {
                        label: "Recent runs".into(),
                        columns: reports
                            .iter()
                            .map(|r| {
                                let init = r.init_ms.unwrap_or(0.0);
                                (init, r.duration_ms)
                            })
                            .collect(),
                        limit: timeout,
                    });
                    let total = c["MemorySize"].as_f64().unwrap_or(0.0);
                    let used = reports.iter().map(|r| r.max_memory_mb).max().unwrap_or(0) as f64;
                    if total > 0.0 && (used > 0.0 || cfg!(target_os = "macos")) {
                        out.charts.push(Chart::Meter {
                            label: "Memory".into(),
                            used,
                            total,
                            // macOS gives no way to measure a process's peak
                            // memory from outside it.
                            note: (used == 0.0 && cfg!(target_os = "macos"))
                                .then(|| "Not measured on macOS".to_string()),
                        });
                    }
                }
            }
        }
        "logs" => {
            if let Some(v) = ask
                .json(
                    "logs",
                    "Logs_20140328.FilterLogEvents",
                    "1.1",
                    json!({"logGroupName": id, "limit": MAX_ROWS}),
                )
                .await
            {
                out.columns = vec!["Time".into(), "Stream".into(), "Message".into()];
                for e in v["events"].as_array().into_iter().flatten() {
                    out.rows.push(vec![
                        e["timestamp"].as_u64().map(clock).unwrap_or_default(),
                        e["logStreamName"].as_str().unwrap_or_default().to_string(),
                        e["message"]
                            .as_str()
                            .unwrap_or_default()
                            .trim_end()
                            .to_string(),
                    ]);
                }
                out.truncated = v.get("nextToken").is_some_and(|t| !t.is_null());
            }
        }
        "secretsmanager" => {
            if let Some(v) = ask
                .json(
                    "secretsmanager",
                    "secretsmanager.DescribeSecret",
                    "1.1",
                    json!({"SecretId": id}),
                )
                .await
            {
                push_str(&mut out.fields, "ARN", &v["ARN"]);
                push_str(&mut out.fields, "Description", &v["Description"]);
                push_str(&mut out.fields, "KMS key", &v["KmsKeyId"]);
            }
            if let Some(v) = ask
                .json(
                    "secretsmanager",
                    "secretsmanager.GetSecretValue",
                    "1.1",
                    json!({"SecretId": id}),
                )
                .await
            {
                out.text = v["SecretString"].as_str().map(|s| pretty_text(s));
            }
        }
        "ssm" => {
            if let Some(v) = ask
                .json(
                    "ssm",
                    "AmazonSSM.GetParameter",
                    "1.1",
                    json!({"Name": id, "WithDecryption": true}),
                )
                .await
            {
                let p = &v["Parameter"];
                push_str(&mut out.fields, "Type", &p["Type"]);
                push_str(&mut out.fields, "Version", &p["Version"]);
                push_str(&mut out.fields, "ARN", &p["ARN"]);
                out.text = p["Value"].as_str().map(|s| pretty_text(s));
            }
        }
        "events" => {
            if let Some(v) = ask
                .json(
                    "events",
                    "AWSEvents.DescribeRule",
                    "1.1",
                    json!({"Name": id}),
                )
                .await
            {
                push_str(&mut out.fields, "State", &v["State"]);
                push_str(&mut out.fields, "Schedule", &v["ScheduleExpression"]);
                push_str(&mut out.fields, "Event bus", &v["EventBusName"]);
                push_str(&mut out.fields, "ARN", &v["Arn"]);
                out.text = v["EventPattern"].as_str().map(|s| pretty_text(s));
            }
            if let Some(v) = ask
                .json(
                    "events",
                    "AWSEvents.ListTargetsByRule",
                    "1.1",
                    json!({"Rule": id}),
                )
                .await
            {
                out.columns = vec!["Target".into(), "ARN".into()];
                for t in v["Targets"].as_array().into_iter().flatten() {
                    out.rows.push(vec![
                        t["Id"].as_str().unwrap_or_default().to_string(),
                        t["Arn"].as_str().unwrap_or_default().to_string(),
                    ]);
                }
            }
        }
        "states" => {
            out.fields.push(("ARN".into(), id.to_string()));
            if let Some(v) = ask
                .json(
                    "states",
                    "AWSStepFunctions.ListExecutions",
                    "1.0",
                    json!({"stateMachineArn": id, "maxResults": 100}),
                )
                .await
            {
                out.columns = vec!["Execution".into(), "Status".into(), "Started".into()];
                for e in v["executions"].as_array().into_iter().flatten() {
                    out.rows.push(vec![
                        e["name"].as_str().unwrap_or_default().to_string(),
                        e["status"].as_str().unwrap_or_default().to_string(),
                        epoch_label(&e["startDate"]),
                    ]);
                }
            }
        }
        "kinesis" => {
            if let Some(v) = ask
                .json(
                    "kinesis",
                    "Kinesis_20131202.DescribeStreamSummary",
                    "1.1",
                    json!({"StreamName": id}),
                )
                .await
            {
                let d = &v["StreamDescriptionSummary"];
                for (label, key) in [
                    ("Status", "StreamStatus"),
                    ("Open shards", "OpenShardCount"),
                    ("Retention", "RetentionPeriodHours"),
                    ("ARN", "StreamARN"),
                ] {
                    push_str(&mut out.fields, label, &d[key]);
                }
            }
        }
        "kms" => {
            if let Some(v) = ask
                .json(
                    "kms",
                    "TrentService.DescribeKey",
                    "1.1",
                    json!({"KeyId": id}),
                )
                .await
            {
                let k = &v["KeyMetadata"];
                for (label, key) in [
                    ("Key", "KeyId"),
                    ("State", "KeyState"),
                    ("Usage", "KeyUsage"),
                    ("Spec", "KeySpec"),
                    ("ARN", "Arn"),
                ] {
                    push_str(&mut out.fields, label, &k[key]);
                }
            }
        }
        "iam" => {
            if let Some(xml) = ask
                .query(
                    "iam",
                    &format!("Action=GetRole&Version=2010-05-08&RoleName={}", encode(id)),
                )
                .await
            {
                out.fields.push(("ARN".into(), first_tag(&xml, "Arn")));
                out.fields
                    .push(("Created".into(), first_tag(&xml, "CreateDate")));
                let trust = percent_decode(&first_tag(&xml, "AssumeRolePolicyDocument"));
                if !trust.is_empty() {
                    out.text = Some(pretty_text(&trust));
                }
            }
            if let Some(xml) = ask
                .query(
                    "iam",
                    &format!(
                        "Action=ListAttachedRolePolicies&Version=2010-05-08&RoleName={}",
                        encode(id)
                    ),
                )
                .await
            {
                for member in blocks(&xml, "member") {
                    out.rows.push(vec![
                        first_tag(&member, "PolicyName"),
                        "Managed".into(),
                        first_tag(&member, "PolicyArn"),
                    ]);
                }
            }
            // Its own policies too: what Lenslet allowed it among them.
            if let Some(xml) = ask
                .query(
                    "iam",
                    &format!(
                        "Action=ListRolePolicies&Version=2010-05-08&RoleName={}",
                        encode(id)
                    ),
                )
                .await
            {
                for name in tags(&first_tag_raw(&xml, "PolicyNames"), "member") {
                    let document = ask
                        .query(
                            "iam",
                            &format!(
                                "Action=GetRolePolicy&Version=2010-05-08&RoleName={}&PolicyName={}",
                                encode(id),
                                encode(&name)
                            ),
                        )
                        .await
                        .map(|xml| {
                            compact_json(&percent_decode(&first_tag(&xml, "PolicyDocument")))
                        })
                        .unwrap_or_default();
                    out.rows.push(vec![name, "Inline".into(), document]);
                }
            }
            out.columns = vec!["Policy".into(), "Type".into(), "ARN or document".into()];
        }
        "cognito-idp" => {
            if let Some(v) = ask
                .json(
                    "cognito-idp",
                    "AWSCognitoIdentityProviderService.DescribeUserPool",
                    "1.1",
                    json!({"UserPoolId": id}),
                )
                .await
            {
                let pool = &v["UserPool"];
                push_str(&mut out.fields, "Pool", &pool["Id"]);
                push_str(&mut out.fields, "Users", &pool["EstimatedNumberOfUsers"]);
                push_str(&mut out.fields, "MFA", &pool["MfaConfiguration"]);
                push_str(&mut out.fields, "ARN", &pool["Arn"]);
            }
            if let Some(v) = ask
                .json(
                    "cognito-idp",
                    "AWSCognitoIdentityProviderService.ListUsers",
                    "1.1",
                    json!({"UserPoolId": id, "Limit": 60}),
                )
                .await
            {
                out.columns = vec!["User".into(), "Status".into(), "Enabled".into()];
                for user in v["Users"].as_array().into_iter().flatten() {
                    out.rows.push(vec![
                        user["Username"].as_str().unwrap_or_default().to_string(),
                        user["UserStatus"].as_str().unwrap_or_default().to_string(),
                        user["Enabled"]
                            .as_bool()
                            .map(|b| b.to_string())
                            .unwrap_or_default(),
                    ]);
                }
                out.truncated = v["PaginationToken"].is_string();
            }
        }
        "firehose" => {
            if let Some(v) = ask
                .json(
                    "firehose",
                    "Firehose_20150804.DescribeDeliveryStream",
                    "1.1",
                    json!({"DeliveryStreamName": id}),
                )
                .await
            {
                let d = &v["DeliveryStreamDescription"];
                push_str(&mut out.fields, "Status", &d["DeliveryStreamStatus"]);
                push_str(&mut out.fields, "Type", &d["DeliveryStreamType"]);
                let destinations: Vec<String> = d["Destinations"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|dest| {
                        dest.as_object()?.iter().find_map(|(k, v)| {
                            let arn = v["BucketARN"].as_str()?;
                            Some(format!(
                                "{} → {arn}",
                                k.trim_end_matches("DestinationDescription")
                            ))
                        })
                    })
                    .collect();
                if !destinations.is_empty() {
                    out.fields
                        .push(("Destination".into(), destinations.join(", ")));
                }
                push_str(&mut out.fields, "ARN", &d["DeliveryStreamARN"]);
            }
        }
        "monitoring" => {
            if let Some(metric) = id.strip_prefix("metric:") {
                // The last hour, minute by minute, of this metric with its
                // own dimensions: each set of dimensions is a metric of its
                // own, as CloudWatch keeps them.
                let (namespace, name, dimensions) = parse_metric_id(metric);
                for (k, v) in &dimensions {
                    out.fields.push((k.clone(), v.clone()));
                }
                let now = crate::session::now_ms() / 1000;
                let form = format!(
                    "Action=GetMetricStatistics&Version=2010-08-01&Namespace={}&MetricName={}{}&StartTime={}&EndTime={}&Period=60&Statistics.member.1=Sum&Statistics.member.2=Average&Statistics.member.3=Maximum&Statistics.member.4=SampleCount",
                    encode(&namespace),
                    encode(&name),
                    dimensions_form(&dimensions),
                    epoch_iso(now.saturating_sub(3600)),
                    epoch_iso(now + 60)
                );
                if let Some(xml) = ask.query("monitoring", &form).await {
                    out.columns = vec![
                        "Minute".into(),
                        "Samples".into(),
                        "Sum".into(),
                        "Average".into(),
                        "Maximum".into(),
                    ];
                    let mut points: Vec<Vec<String>> = blocks(&xml, "member")
                        .iter()
                        .filter(|p| !first_tag(p, "Timestamp").is_empty())
                        .map(|p| {
                            vec![
                                first_tag(p, "Timestamp"),
                                first_tag(p, "SampleCount"),
                                first_tag(p, "Sum"),
                                first_tag(p, "Average"),
                                first_tag(p, "Maximum"),
                            ]
                        })
                        .collect();
                    points.sort();
                    let values: Vec<f64> = points
                        .iter()
                        .filter_map(|p| p[2].parse::<f64>().ok())
                        .collect();
                    if !values.is_empty() {
                        out.charts.push(Chart::Spark {
                            label: "Sum per minute".into(),
                            points: values,
                            threshold: None,
                        });
                    }
                    points.reverse();
                    out.rows = points;
                }
            } else if let Some(alarm) = id.strip_prefix("alarm:") {
                let form = format!(
                    "Action=DescribeAlarms&Version=2010-08-01&AlarmNames.member.1={}{ALARM_TYPES}",
                    encode(alarm)
                );
                if let Some(xml) = ask.query("monitoring", &form).await {
                    for (label, tag) in [
                        ("State", "StateValue"),
                        ("Why", "StateReason"),
                        // A composite alarm watches other alarms, not a metric.
                        ("Rule", "AlarmRule"),
                        ("Metric", "MetricName"),
                        ("Namespace", "Namespace"),
                        ("Statistic", "Statistic"),
                        ("Comparison", "ComparisonOperator"),
                        ("Threshold", "Threshold"),
                        ("Period", "Period"),
                    ] {
                        let value = first_tag(&xml, tag);
                        if !value.is_empty() {
                            out.fields.push((label.into(), value));
                        }
                    }
                    // The metric it watches, as it watches it: its own
                    // dimensions, statistic and period, with the line it
                    // fires at.
                    let name = first_tag(&xml, "MetricName");
                    if !name.is_empty() {
                        let dimensions: Vec<(String, String)> =
                            blocks(&first_tag_raw(&xml, "Dimensions"), "member")
                                .iter()
                                .map(|d| (first_tag(d, "Name"), first_tag(d, "Value")))
                                .collect();
                        for (k, v) in &dimensions {
                            out.fields.push((k.clone(), v.clone()));
                        }
                        let statistic = Some(first_tag(&xml, "Statistic"))
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| "Average".into());
                        let period = first_tag(&xml, "Period")
                            .parse::<u64>()
                            .unwrap_or(60)
                            .max(1);
                        let points = series(
                            &ask,
                            &first_tag(&xml, "Namespace"),
                            &name,
                            &dimensions,
                            &statistic,
                            period,
                        )
                        .await;
                        if !points.is_empty() {
                            out.charts.push(Chart::Spark {
                                label: statistic,
                                points,
                                threshold: first_tag(&xml, "Threshold").parse().ok(),
                            });
                        }
                    }
                }
            }
        }
        "apigateway" => {
            if let Some(api_id) = id.strip_prefix("v1:") {
                out.fields.push(("API ID".into(), api_id.to_string()));
                out.fields.push(("Protocol".into(), "REST (v1)".into()));
                if let Some(v) = ask
                    .rest_json("apigateway", "GET", &format!("/restapis/{api_id}"))
                    .await
                {
                    push_str(&mut out.fields, "Name", &v["name"]);
                    push_str(&mut out.fields, "Description", &v["description"]);
                }
                if let Some(v) = ask
                    .rest_json("apigateway", "GET", &format!("/restapis/{api_id}/stages"))
                    .await
                {
                    let stages: Vec<String> = v["item"]
                        .as_array()
                        .or_else(|| v["items"].as_array())
                        .into_iter()
                        .flatten()
                        .filter_map(|s| s["stageName"].as_str().map(str::to_string))
                        .collect();
                    if !stages.is_empty() {
                        out.fields.push(("Stages".into(), stages.join(", ")));
                        let base = emulator.endpoint();
                        let urls: Vec<String> = stages
                            .iter()
                            .map(|st| format!("{base}/_aws/execute-api/{api_id}/{st}"))
                            .collect();
                        out.fields.push(("Endpoint".into(), urls.join("  ·  ")));
                    }
                }
                if let Some(v) = ask
                    .rest_json(
                        "apigateway",
                        "GET",
                        &format!("/restapis/{api_id}/resources"),
                    )
                    .await
                {
                    out.columns = vec!["Path".into(), "Methods".into(), "Resource ID".into()];
                    for r in v["item"]
                        .as_array()
                        .or_else(|| v["items"].as_array())
                        .into_iter()
                        .flatten()
                        .take(MAX_ROWS)
                    {
                        let path = r["path"].as_str().unwrap_or("/").to_string();
                        let mut methods: Vec<&str> = r["resourceMethods"]
                            .as_object()
                            .map(|m| m.keys().map(String::as_str).collect())
                            .unwrap_or_default();
                        methods.sort_unstable();
                        out.rows.push(vec![
                            path,
                            methods.join(", "),
                            r["id"].as_str().unwrap_or_default().to_string(),
                        ]);
                    }
                }
            } else if let Some(api_id) = id.strip_prefix("v2:") {
                out.fields.push(("API ID".into(), api_id.to_string()));
                if let Some(v) = ask
                    .rest_json("apigateway", "GET", &format!("/v2/apis/{api_id}"))
                    .await
                {
                    push_str(&mut out.fields, "Name", &v["Name"]);
                    push_str(&mut out.fields, "Protocol", &v["ProtocolType"]);
                    push_str(&mut out.fields, "Description", &v["Description"]);
                }
                let base = emulator.endpoint();
                out.fields.push((
                    "Endpoint".into(),
                    format!("{base}/_aws/execute-api/{api_id}"),
                ));
                if let Some(v) = ask
                    .rest_json("apigateway", "GET", &format!("/v2/apis/{api_id}/stages"))
                    .await
                {
                    let stages: Vec<String> = v["Items"]
                        .as_array()
                        .or_else(|| v["items"].as_array())
                        .into_iter()
                        .flatten()
                        .filter_map(|s| {
                            s["StageName"]
                                .as_str()
                                .or_else(|| s["stageName"].as_str())
                                .map(str::to_string)
                        })
                        .collect();
                    if !stages.is_empty() {
                        out.fields.push(("Stages".into(), stages.join(", ")));
                    }
                }
                if let Some(v) = ask
                    .rest_json("apigateway", "GET", &format!("/v2/apis/{api_id}/routes"))
                    .await
                {
                    out.columns = vec!["Route".into(), "Target".into(), "Route ID".into()];
                    for r in v["Items"]
                        .as_array()
                        .or_else(|| v["items"].as_array())
                        .into_iter()
                        .flatten()
                        .take(MAX_ROWS)
                    {
                        out.rows.push(vec![
                            r["RouteKey"]
                                .as_str()
                                .or_else(|| r["routeKey"].as_str())
                                .unwrap_or_default()
                                .to_string(),
                            r["Target"]
                                .as_str()
                                .or_else(|| r["target"].as_str())
                                .unwrap_or_default()
                                .to_string(),
                            r["RouteId"]
                                .as_str()
                                .or_else(|| r["routeId"].as_str())
                                .unwrap_or_default()
                                .to_string(),
                        ]);
                    }
                }
            }
        }
        "ses" => {
            let filter = (id != "*").then_some(id);
            if let Some(identity) = filter {
                out.fields.push(("Identity".into(), identity.to_string()));
                if let Some(v) = ask
                    .rest_json(
                        "ses",
                        "GET",
                        &format!("/v2/email/identities/{}", encode_path(identity)),
                    )
                    .await
                {
                    push_str(&mut out.fields, "Type", &v["IdentityType"]);
                    push_str(&mut out.fields, "Status", &v["VerificationStatus"]);
                    if let Some(verified) = v["VerifiedForSendingStatus"].as_bool() {
                        out.fields.push((
                            "Verified".into(),
                            if verified { "yes" } else { "no" }.into(),
                        ));
                    }
                }
            }
            let (sent, truncated) = emulator.sent_emails(filter, MAX_ROWS);
            if !sent.is_empty() {
                out.truncated = truncated;
                out.columns = vec![
                    "From".into(),
                    "To".into(),
                    "Subject".into(),
                    "Body".into(),
                    "Age".into(),
                    "Message ID".into(),
                ];
                out.rows = sent
                    .into_iter()
                    .map(|m| {
                        vec![
                            m.from,
                            m.to.join(", "),
                            m.subject,
                            m.body,
                            crate::functions::ms_label(m.age_ms as f64),
                            m.id,
                        ]
                    })
                    .collect();
            }
        }
        _ => {}
    }
    out.fields.retain(|(_, v)| !v.is_empty());
    out
}

/// Allow the role `role` what `accesses` need: its inline policy for their
/// action, with what it allowed before. Answers the call that did it, to keep
/// in the account's history.
pub async fn grant(
    emulator: &Emulator,
    role: &str,
    accesses: &[lenslet_core::access::Access],
) -> Result<Sent, String> {
    let ask = Ask::new(emulator);
    // One inline policy per action, so different grants add up.
    let name = accesses
        .first()
        .map(|a| format!("lenslet-{}", a.action.replace([':', '*'], "-")))
        .unwrap_or_else(|| "lenslet-granted".into());
    // The same action allowed on another resource before: both stay.
    let mut allowed = accesses.to_vec();
    if let Some(xml) = ask
        .query(
            "iam",
            &format!(
                "Action=GetRolePolicy&Version=2010-05-08&RoleName={}&PolicyName={}",
                encode(role),
                encode(&name)
            ),
        )
        .await
    {
        let document = percent_decode(&first_tag(&xml, "PolicyDocument"));
        allowed.extend(lenslet_core::policy::allowed(&document));
    }
    let policy = lenslet_core::policy::compile(&allowed);
    let form = format!(
        "Action=PutRolePolicy&Version=2010-05-08&RoleName={}&PolicyName={}&PolicyDocument={}",
        encode(role),
        encode(&name),
        encode(&policy)
    );
    let request = Ask::request("iam", query_request(), form)
        .ok_or_else(|| format!("could not change the role {role}"))?;
    let mut sent = Sent::of(&request, crate::session::now_ms());
    sent.grant = Some(role.to_string());
    if emulator.handle(request).await.status().is_success() {
        Ok(sent)
    } else {
        Err(format!("could not change the role {role}"))
    }
}

/// Whether the role's own policies allow everything in `accesses`: its
/// inline policies but Lenslet's, and the customer managed ones attached to
/// it. AWS's managed policies are not counted: they are not your code's.
/// `regions` are the ones it needs them in: a policy naming one Region does
/// not allow the same in another.
pub async fn own_policies_allow(
    emulator: &Emulator,
    role: &str,
    accesses: &[lenslet_core::access::Access],
    regions: &[String],
) -> bool {
    if accesses.is_empty() {
        return false;
    }
    let ask = Ask::new(emulator);
    let q = |action: &str, rest: String| format!("Action={action}&Version=2010-05-08&{rest}");
    let mut documents = Vec::new();
    let mut marker: Option<String> = None;
    for _ in 0..10 {
        let mut rest = format!("RoleName={}", encode(role));
        if let Some(m) = &marker {
            rest.push_str(&format!("&Marker={}", encode(m)));
        }
        let Some(xml) = ask.query("iam", &q("ListRolePolicies", rest)).await else {
            break;
        };
        for name in tags(&first_tag_raw(&xml, "PolicyNames"), "member") {
            if name.starts_with("lenslet-") {
                continue;
            }
            if let Some(xml) = ask
                .query(
                    "iam",
                    &q(
                        "GetRolePolicy",
                        format!("RoleName={}&PolicyName={}", encode(role), encode(&name)),
                    ),
                )
                .await
            {
                documents.push(percent_decode(&first_tag(&xml, "PolicyDocument")));
            }
        }
        marker = (first_tag(&xml, "IsTruncated") == "true")
            .then(|| first_tag(&xml, "Marker"))
            .filter(|m| !m.is_empty());
        if marker.is_none() {
            break;
        }
    }
    let mut marker: Option<String> = None;
    for _ in 0..10 {
        let mut rest = format!("RoleName={}", encode(role));
        if let Some(m) = &marker {
            rest.push_str(&format!("&Marker={}", encode(m)));
        }
        let Some(xml) = ask.query("iam", &q("ListAttachedRolePolicies", rest)).await else {
            break;
        };
        for arn in tags(&xml, "PolicyArn") {
            if arn.starts_with("arn:aws:iam::aws:policy/") {
                continue;
            }
            let Some(policy) = ask
                .query(
                    "iam",
                    &q("GetPolicy", format!("PolicyArn={}", encode(&arn))),
                )
                .await
            else {
                continue;
            };
            let version = first_tag(&policy, "DefaultVersionId");
            if let Some(xml) = ask
                .query(
                    "iam",
                    &q(
                        "GetPolicyVersion",
                        format!("PolicyArn={}&VersionId={}", encode(&arn), encode(&version)),
                    ),
                )
                .await
            {
                documents.push(percent_decode(&first_tag(&xml, "Document")));
            }
        }
        marker = (first_tag(&xml, "IsTruncated") == "true")
            .then(|| first_tag(&xml, "Marker"))
            .filter(|m| !m.is_empty());
        if marker.is_none() {
            break;
        }
    }
    let own: Vec<lenslet_core::access::Access> = documents
        .iter()
        .flat_map(|d| lenslet_core::policy::allowed(d))
        .collect();
    let denied: Vec<lenslet_core::access::Access> = documents
        .iter()
        .flat_map(|d| lenslet_core::policy::denied(d))
        .collect();
    let matches_in = |list: &[lenslet_core::access::Access],
                      need: &lenslet_core::access::Access,
                      region: &str| {
        list.iter().any(|has| {
            glob(
                &has.action.to_ascii_lowercase(),
                &need.action.to_ascii_lowercase(),
            ) && arn_allows(&has.resource, &need.resource, region)
        })
    };
    accesses.iter().all(|need| {
        regions
            .iter()
            .all(|region| matches_in(&own, need, region) && !matches_in(&denied, need, region))
    })
}

/// Whether a policy statement's `Resource` (`has`) covers a Footprint ARN
/// (`need`) in `region`. Footprint ARNs leave region and account as `*` (e.g.
/// `arn:aws:dynamodb:*:*:table/orders`), whereas real least-privilege user
/// policies name the account's concrete region and account id
/// (`arn:aws:dynamodb:us-east-1:000000000000:table/orders`).
fn arn_allows(has: &str, need: &str, region: &str) -> bool {
    if glob(has, need) {
        return true;
    }
    fn split(s: &str) -> Option<[&str; 6]> {
        let mut parts = s.splitn(6, ':');
        let arn = [
            parts.next()?,
            parts.next()?,
            parts.next()?,
            parts.next()?,
            parts.next()?,
            parts.next()?,
        ];
        (arn[0] == "arn").then_some(arn)
    }
    let (Some(h), Some(n)) = (split(has), split(need)) else {
        return false;
    };
    let region_ok = glob(h[3], n[3]) || (n[3] == "*" && glob(h[3], region));
    let account_ok = glob(h[4], n[4]) || (n[4] == "*" && glob(h[4], crate::engine::ACCOUNT));
    glob(h[1], n[1]) && glob(h[2], n[2]) && region_ok && account_ok && glob(h[5], n[5])
}

/// Whether `pattern` (IAM's `*` and `?`) matches `text`.
fn glob(pattern: &str, text: &str) -> bool {
    let (p, t): (Vec<char>, Vec<char>) = (pattern.chars().collect(), text.chars().collect());
    let (mut pi, mut ti, mut star, mut mark) = (0, 0, None, 0);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|c| *c == '*')
}

/// Take Lenslet's inline policy `policy` off the role: your code allows it
/// all now.
pub async fn take_back(emulator: &Emulator, role: &str, policy: &str) {
    let ask = Ask::new(emulator);
    let _ = ask
        .query(
            "iam",
            &format!(
                "Action=DeleteRolePolicy&Version=2010-05-08&RoleName={}&PolicyName={}",
                encode(role),
                encode(policy)
            ),
        )
        .await;
}

/// The role a call denied to an assumed role ran as: `assumed-role/<role>/...`.
pub fn denied_role(message: &str) -> Option<String> {
    let after = message.split("assumed-role/").nth(1)?;
    let role = after.split('/').next()?.trim();
    (!role.is_empty()).then(|| role.to_string())
}

/// An S3 object's text, when it is text.
pub async fn object_text(emulator: &Emulator, bucket: &str, key: &str) -> Option<String> {
    let ask = Ask::new(emulator);
    let path = format!("/{bucket}/{}", encode_path(key));
    let body = ask.rest("s3", "GET", &path).await?;
    Some(pretty_text(&body))
}

pub(crate) struct Ask<'a> {
    emulator: &'a Emulator,
    region: &'a str,
}

fn query_request() -> http::request::Builder {
    http::Request::builder()
        .method("POST")
        .uri("/")
        .header("content-type", "application/x-www-form-urlencoded")
}

impl<'a> Ask<'a> {
    /// Ask `emulator` in the default region, in-process (never a call of the session's).
    pub(crate) fn new(emulator: &'a Emulator) -> Self {
        Self::for_region(emulator, crate::engine::REGION)
    }

    /// Ask `emulator` in `region`, in-process (never a call of the session's).
    pub(crate) fn for_region(emulator: &'a Emulator, region: &'a str) -> Self {
        Ask { emulator, region }
    }

    pub(crate) fn request(
        service: &str,
        request: http::request::Builder,
        body: String,
    ) -> Option<http::Request<Bytes>> {
        Self::request_in(service, crate::engine::REGION, request, body)
    }

    pub(crate) fn request_in(
        service: &str,
        region: &str,
        request: http::request::Builder,
        body: String,
    ) -> Option<http::Request<Bytes>> {
        // Auth is off; the credential scope tells the router the region and service.
        let scope = format!(
            "AWS4-HMAC-SHA256 Credential=lenslet/20260101/{region}/{service}/aws4_request, SignedHeaders=host, Signature=0"
        );
        request
            .header("authorization", scope)
            .header("host", "localhost")
            .body(Bytes::from(body))
            .ok()
    }

    async fn send(
        &self,
        service: &str,
        request: http::request::Builder,
        body: String,
    ) -> Option<String> {
        let mut request = Self::request_in(service, self.region, request, body)?;
        // (Asked where your code asks: a queue's URL is then one it can use.)
        let (_, at) = self.emulator.endpoint().split_once("://")?;
        let at = http::HeaderValue::from_str(at).ok()?;
        request.headers_mut().insert(http::header::HOST, at);
        let response = self.emulator.handle(request).await;
        if !response.status().is_success() {
            return None;
        }
        String::from_utf8(response.into_body().to_vec()).ok()
    }

    async fn rest(&self, service: &str, method: &str, path: &str) -> Option<String> {
        self.send(
            service,
            http::Request::builder().method(method).uri(path),
            String::new(),
        )
        .await
    }

    pub(crate) async fn rest_json(&self, service: &str, method: &str, path: &str) -> Option<Value> {
        serde_json::from_str(&self.rest(service, method, path).await?).ok()
    }

    pub(crate) async fn json(
        &self,
        service: &str,
        target: &str,
        version: &str,
        body: Value,
    ) -> Option<Value> {
        let request = http::Request::builder()
            .method("POST")
            .uri("/")
            .header("content-type", format!("application/x-amz-json-{version}"))
            .header("x-amz-target", target);
        serde_json::from_str(&self.send(service, request, body.to_string()).await?).ok()
    }

    async fn query(&self, service: &str, form: &str) -> Option<String> {
        self.send(service, query_request(), form.to_string()).await
    }
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect()
}

fn list(value: &Value, name: &str, id: &str) -> Vec<Resource> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| {
            let name = v[name].as_str()?.to_string();
            let id = v[id]
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| name.clone());
            Some(Resource {
                name,
                id,
                count: None,
                ..Default::default()
            })
        })
        .take(MAX_ITEMS)
        .collect()
}

fn named_by_arn(arn: &str) -> Resource {
    Resource {
        name: arn.rsplit(':').next().unwrap_or(arn).to_string(),
        id: arn.to_string(),
        count: None,
        ..Default::default()
    }
}

fn push_str(fields: &mut Vec<(String, String)>, label: &str, value: &Value) {
    let text = match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        _ => return,
    };
    fields.push((label.to_string(), text));
}

/// A DynamoDB attribute value as one line: `"o-1"`, `30`, `[2 items]`.
fn attribute_label(value: &Value) -> String {
    let Some((kind, inner)) = value.as_object().and_then(|o| o.iter().next()) else {
        return String::new();
    };
    match kind.as_str() {
        "S" => inner.as_str().unwrap_or_default().to_string(),
        "N" => inner.as_str().unwrap_or_default().to_string(),
        "BOOL" => inner.as_bool().map(|b| b.to_string()).unwrap_or_default(),
        "NULL" => "null".into(),
        "B" => "(binary)".into(),
        "SS" | "NS" | "BS" | "L" => format!("[{}]", inner.as_array().map_or(0, Vec::len)),
        "M" => {
            let fields: Vec<String> = inner
                .as_object()
                .into_iter()
                .flatten()
                .map(|(k, v)| format!("{k}: {}", attribute_label(v)))
                .collect();
            format!("{{{}}}", fields.join(", "))
        }
        _ => inner.to_string(),
    }
}

/// Text as it reads best: JSON pretty-printed, capped.
fn pretty_text(text: &str) -> String {
    let mut out = serde_json::from_str::<Value>(text)
        .ok()
        .filter(|v| v.is_object() || v.is_array())
        .and_then(|v| serde_json::to_string_pretty(&v).ok())
        .unwrap_or_else(|| text.to_string());
    if out.len() > MAX_TEXT {
        let mut end = MAX_TEXT;
        while !out.is_char_boundary(end) {
            end -= 1;
        }
        out.truncate(end);
        out.push('…');
    }
    out
}

pub fn bytes_label(n: u64) -> String {
    match n {
        n if n < 1024 => format!("{n} B"),
        n if n < 1024 * 1024 => format!("{} KB", tenths(n as f64 / 1024.0)),
        n => format!("{} MB", tenths(n as f64 / 1024.0 / 1024.0)),
    }
}

/// To a tenth, and no `.0`.
fn tenths(n: f64) -> String {
    let said = format!("{n:.1}");
    said.strip_suffix(".0").unwrap_or(&said).to_string()
}

/// `14:03:07` from milliseconds since the epoch (UTC).
pub fn clock(ms: u64) -> String {
    let s = ms / 1000 % 86_400;
    format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

fn epoch_label(value: &Value) -> String {
    value
        .as_f64()
        .map(|s| clock((s * 1000.0) as u64))
        .unwrap_or_default()
}

/// Where the next `<tag>` (or `<tag attributes…>`) in `xml` starts, and
/// where its content does.
fn open_tag(xml: &str, tag: &str) -> Option<(usize, usize)> {
    let open = format!("<{tag}");
    let mut from = 0;
    while let Some(i) = xml[from..].find(&open).map(|i| i + from) {
        let after = i + open.len();
        match xml.as_bytes().get(after) {
            Some(b'>') => return Some((i, after + 1)),
            Some(b' ' | b'\t' | b'\n') => {
                let end = xml[after..].find('>')? + after;
                // `<tag/>`: empty, nothing inside.
                if xml.as_bytes()[end - 1] != b'/' {
                    return Some((i, end + 1));
                }
                from = end;
            }
            _ => from = after,
        }
    }
    None
}

fn tags(xml: &str, tag: &str) -> Vec<String> {
    let close = format!("</{tag}>");
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some((_, content)) = open_tag(rest, tag) {
        rest = &rest[content..];
        let Some(j) = rest.find(&close) else { break };
        out.push(xml_unescape(&rest[..j]));
        rest = &rest[j + close.len()..];
    }
    out
}

fn first_tag(xml: &str, tag: &str) -> String {
    tags(xml, tag).into_iter().next().unwrap_or_default()
}

/// The raw XML inside the first `<tag>…</tag>` block.
fn first_tag_raw(xml: &str, tag: &str) -> String {
    blocks(xml, tag).into_iter().next().unwrap_or_default()
}

/// JSON on one line; other text as it is.
fn compact_json(text: &str) -> String {
    serde_json::from_str::<Value>(text)
        .ok()
        .and_then(|v| serde_json::to_string(&v).ok())
        .unwrap_or_else(|| text.to_string())
}

/// The raw XML of each outermost `<tag>…</tag>` block: one that holds blocks
/// of the same tag (a metric's dimensions, each a `member` in a `member`)
/// is whole.
fn outer_blocks(xml: &str, tag: &str) -> Vec<String> {
    let close = format!("</{tag}>");
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some((_, content)) = open_tag(rest, tag) {
        rest = &rest[content..];
        let (mut depth, mut at) = (1usize, 0usize);
        let end = loop {
            let next_open = open_tag(&rest[at..], tag).map(|(o, c)| (o + at, c + at));
            let Some(next_close) = rest[at..].find(&close).map(|p| p + at) else {
                break None;
            };
            match next_open {
                Some((o, c)) if o < next_close => {
                    depth += 1;
                    at = c;
                }
                _ => {
                    depth -= 1;
                    if depth == 0 {
                        break Some(next_close);
                    }
                    at = next_close + close.len();
                }
            }
        };
        let Some(end) = end else { break };
        out.push(rest[..end].to_string());
        rest = &rest[end + close.len()..];
    }
    out
}

/// The raw XML of each `<tag>…</tag>` block.
fn blocks(xml: &str, tag: &str) -> Vec<String> {
    let close = format!("</{tag}>");
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some((_, content)) = open_tag(rest, tag) {
        rest = &rest[content..];
        let Some(j) = rest.find(&close) else { break };
        out.push(rest[..j].to_string());
        rest = &rest[j + close.len()..];
    }
    out
}

fn xml_unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#34;", "\"")
        .replace("&amp;", "&")
}

fn encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn encode_path(s: &str) -> String {
    s.split('/').map(encode).collect::<Vec<_>>().join("/")
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let digit = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (digit(bytes[i + 1]), digit(bytes[i + 2]))
        {
            out.push(hi << 4 | lo);
            i += 3;
            continue;
        }
        out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_tag_with_attributes() {
        let xml = r#"<Datapoints><member xmlns="x"><Sum>6.0</Sum></member><member><Sum>1</Sum></member><Sum/></Datapoints>"#;
        assert_eq!(tags(xml, "Sum"), ["6.0", "1"]);
        assert_eq!(blocks(xml, "member").len(), 2);
        // A longer tag that starts the same is another tag.
        assert!(tags("<Summary>no</Summary>", "Sum").is_empty());
    }

    #[test]
    fn iam_patterns_match_as_iam_does() {
        assert!(glob("sqs:*", "sqs:sendmessage"));
        assert!(glob("*", "arn:aws:sqs:us-east-1:000000000000:jobs"));
        assert!(glob(
            "arn:aws:sqs:*:*:job?",
            "arn:aws:sqs:us-east-1:000000000000:jobs"
        ));
        assert!(!glob(
            "arn:aws:sqs:*:*:orders",
            "arn:aws:sqs:us-east-1:000000000000:jobs"
        ));
        assert!(glob("s3:get*", "s3:getobject"));
    }

    #[test]
    fn a_metric_with_dimensions_is_a_metric_of_its_own() {
        let xml = "<ListMetricsResult><Metrics><member><Dimensions><member><Name>Queue</Name><Value>jobs</Value></member></Dimensions><MetricName>Depth</MetricName><Namespace>Shop</Namespace></member><member><MetricName>Orders</MetricName><Namespace>Shop</Namespace></member></Metrics></ListMetricsResult>";
        let metrics = outer_blocks(&first_tag_raw(xml, "Metrics"), "member");
        assert_eq!(metrics.len(), 2);
        assert!(metrics[0].contains("<Name>Queue</Name>") && metrics[0].contains("Depth"));
        let (ns, metric, dims) = parse_metric_id("Shop/Depth\nQueue=jobs");
        assert_eq!((ns.as_str(), metric.as_str()), ("Shop", "Depth"));
        assert_eq!(dims, vec![("Queue".to_string(), "jobs".to_string())]);
        assert_eq!(
            dimensions_form(&dims),
            "&Dimensions.member.1.Name=Queue&Dimensions.member.1.Value=jobs"
        );

        let special_dims = vec![
            ("env".to_string(), "a=b".to_string()),
            ("path".to_string(), "v1/orders".to_string()),
        ];
        let encoded = encode_metric_id("AWS/Custom/NS", "Latency/ms", &special_dims);
        for candidate in [encoded.as_str(), encoded.strip_prefix("metric:").unwrap()] {
            let (ns, name, parsed_dims) = parse_metric_id(candidate);
            assert_eq!(ns, "AWS/Custom/NS");
            assert_eq!(name, "Latency/ms");
            assert_eq!(parsed_dims, special_dims);
        }
    }

    #[test]
    fn concrete_local_arns_satisfy_footprint_wildcard_arns() {
        assert!(arn_allows(
            "arn:aws:dynamodb:us-east-1:000000000000:table/orders",
            "arn:aws:dynamodb:*:*:table/orders",
            "us-east-1"
        ));
        assert!(arn_allows(
            "arn:aws:s3:::demo-bucket/*",
            "arn:aws:s3:::demo-bucket/*",
            "us-east-1"
        ));
        assert!(!arn_allows(
            "arn:aws:dynamodb:eu-west-1:000000000000:table/orders",
            "arn:aws:dynamodb:*:*:table/orders",
            "us-east-1"
        ));
        assert!(!arn_allows(
            "arn:aws:dynamodb:us-east-1:111111111111:table/orders",
            "arn:aws:dynamodb:*:*:table/orders",
            "us-east-1"
        ));
        // Denied in Ireland: a policy for there allows it, one for Virginia
        // does not.
        let need = "arn:aws:dynamodb:*:*:table/orders";
        let ireland = "arn:aws:dynamodb:eu-west-1:000000000000:table/orders";
        let virginia = "arn:aws:dynamodb:us-east-1:000000000000:table/orders";
        assert!(arn_allows(ireland, need, "eu-west-1"));
        assert!(!arn_allows(virginia, need, "eu-west-1"));
    }

    #[test]
    fn writes_cloudwatchs_times() {
        assert_eq!(epoch_iso(0), "1970-01-01T00:00:00Z");
        assert_eq!(epoch_iso(1_795_933_618), "2026-11-29T06:26:58Z");
    }

    #[test]
    fn labels_dynamodb_attributes_on_one_line() {
        assert_eq!(attribute_label(&json!({"S": "o-1"})), "o-1");
        assert_eq!(attribute_label(&json!({"N": "30"})), "30");
        assert_eq!(
            attribute_label(&json!({"L": [{"S": "a"}, {"S": "b"}]})),
            "[2]"
        );
        assert_eq!(attribute_label(&json!({"M": {"a": {"N": "1"}}})), "{a: 1}");
    }

    #[test]
    fn finds_the_role_a_call_was_denied_to() {
        let message = "User: arn:aws:sts::000000000000:assumed-role/resize-role/resize is not authorized to perform: dynamodb:PutItem";
        assert_eq!(denied_role(message).as_deref(), Some("resize-role"));
        assert_eq!(
            denied_role("User: arn:aws:iam::0:user/bob is not authorized"),
            None
        );
    }

    #[test]
    fn reads_xml_blocks_and_escapes() {
        let xml = "<r><member><Key>a&amp;b</Key></member><member><Key>c</Key></member></r>";
        let keys: Vec<String> = blocks(xml, "member")
            .iter()
            .map(|m| first_tag(m, "Key"))
            .collect();
        assert_eq!(keys, vec!["a&b", "c"]);
        assert_eq!(percent_decode("%7B%22a%22%3A1%7D"), "{\"a\":1}");
        assert_eq!(
            encode("arn:aws:sns:us-east-1:0:t"),
            "arn%3Aaws%3Asns%3Aus-east-1%3A0%3At"
        );
        assert_eq!(clock(3_723_000), "01:02:03");
    }
}

/// The capacity units a table consumed in the last hour, as the emulator
/// publishes them to CloudWatch.
async fn consumed(ask: &Ask<'_>, table: &str, metric: &str) -> Option<f64> {
    let now = crate::session::now_ms() / 1000;
    let form = format!(
        "Action=GetMetricStatistics&Version=2010-08-01&Namespace=AWS%2FDynamoDB&MetricName={metric}&Dimensions.member.1.Name=TableName&Dimensions.member.1.Value={}&StartTime={}&EndTime={}&Period=3600&Statistics.member.1=Sum",
        encode(table),
        epoch_iso(now.saturating_sub(3600)),
        epoch_iso(now + 60)
    );
    let xml = ask.query("monitoring", &form).await?;
    let sum: f64 = blocks(&xml, "member")
        .iter()
        .filter_map(|p| first_tag(p, "Sum").parse::<f64>().ok())
        .sum();
    (sum > 0.0).then_some(sum)
}

/// Both kinds of alarm: `DescribeAlarms` answers metric alarms only unless
/// asked for composite ones too.
const ALARM_TYPES: &str = "&AlarmTypes.member.1=MetricAlarm&AlarmTypes.member.2=CompositeAlarm";

/// Encode a metric's namespace, name and sorted dimensions into an unambiguous
/// `Resource.id` (`metric:["ns","name",[["k","v"]]]`), safe for `/` in metric
/// names and `=` or newlines in dimension names/values.
fn encode_metric_id(namespace: &str, name: &str, dimensions: &[(String, String)]) -> String {
    format!("metric:{}", json!([namespace, name, dimensions]))
}

/// Decode a listed metric's id (with or without its `metric:` prefix): JSON
/// array when encoded by [`encode_metric_id`], falling back to the legacy
/// `ns/name\nk=v` form.
fn parse_metric_id(metric: &str) -> (String, String, Vec<(String, String)>) {
    let metric = metric.strip_prefix("metric:").unwrap_or(metric);
    if let Ok(serde_json::Value::Array(parts)) = serde_json::from_str::<serde_json::Value>(metric)
        && parts.len() == 3
        && let (Some(ns), Some(name), Some(dims)) =
            (parts[0].as_str(), parts[1].as_str(), parts[2].as_array())
    {
        let dimensions = dims
            .iter()
            .filter_map(|d| {
                let pair = d.as_array()?;
                Some((
                    pair.first()?.as_str()?.to_string(),
                    pair.get(1)?.as_str()?.to_string(),
                ))
            })
            .collect();
        return (ns.to_string(), name.to_string(), dimensions);
    }
    let mut lines = metric.split('\n');
    let head = lines.next().unwrap_or_default();
    let (namespace, name) = head.rsplit_once('/').unwrap_or(("", head));
    let dimensions = lines
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    (namespace.to_string(), name.to_string(), dimensions)
}

fn dimensions_form(dimensions: &[(String, String)]) -> String {
    dimensions
        .iter()
        .enumerate()
        .map(|(i, (k, v))| {
            format!(
                "&Dimensions.member.{n}.Name={}&Dimensions.member.{n}.Value={}",
                encode(k),
                encode(v),
                n = i + 1
            )
        })
        .collect()
}

/// The last hour of a metric with `dimensions`, by `statistic` every
/// `period` seconds, oldest first.
async fn series(
    ask: &Ask<'_>,
    namespace: &str,
    name: &str,
    dimensions: &[(String, String)],
    statistic: &str,
    period: u64,
) -> Vec<f64> {
    let now = crate::session::now_ms() / 1000;
    // Keep within CloudWatch's 1,440-datapoint cap for high-resolution periods.
    let window = 3600u64.min(period.max(1).saturating_mul(1400));
    let form = format!(
        "Action=GetMetricStatistics&Version=2010-08-01&Namespace={}&MetricName={}{}&StartTime={}&EndTime={}&Period={period}&Statistics.member.1={}",
        encode(namespace),
        encode(name),
        dimensions_form(dimensions),
        epoch_iso(now.saturating_sub(window)),
        epoch_iso(now + 60),
        encode(statistic)
    );
    let Some(xml) = ask.query("monitoring", &form).await else {
        return Vec::new();
    };
    let mut points: Vec<(String, f64)> = blocks(&xml, "member")
        .iter()
        .filter_map(|p| {
            let at = first_tag(p, "Timestamp");
            (!at.is_empty()).then_some(())?;
            let val = first_tag(p, statistic).parse::<f64>().ok()?;
            val.is_finite().then_some((at, val))
        })
        .collect();
    points.sort_by(|a, b| a.0.cmp(&b.0));
    points.into_iter().map(|p| p.1).collect()
}

/// The last REPORTs of `log_group`, oldest first: at most 30.
async fn reports(ask: &Ask<'_>, log_group: &str) -> Vec<crate::functions::Report> {
    let since = crate::session::now_ms().saturating_sub(3_600_000);
    let mut reports = Vec::new();
    let mut token: Option<String> = None;
    for _ in 0..6 {
        let mut body = json!({
            "logGroupName": log_group,
            "startTime": since,
            "limit": 10_000
        });
        if let Some(t) = &token {
            body["nextToken"] = json!(t);
        }
        let Some(v) = ask
            .json("logs", "Logs_20140328.FilterLogEvents", "1.1", body)
            .await
        else {
            break;
        };
        reports.extend(
            v["events"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|e| crate::functions::report_of(e["message"].as_str()?)),
        );
        token = v["nextToken"].as_str().map(str::to_string);
        if token.is_none() {
            break;
        }
    }
    let past = reports.len().saturating_sub(30);
    reports.drain(..past);
    reports
}

/// The latest changes a table's stream holds, newest first: when, what
/// happened, and to which item. Reading a stream takes nothing from it.
async fn stream_records(ask: &Ask<'_>, stream: &str) -> Vec<Vec<String>> {
    let target = |op: &str| format!("DynamoDBStreams_20120810.{op}");
    let mut shard_ids = Vec::new();
    let mut exclusive_start: Option<String> = None;
    for _ in 0..5 {
        let mut body = json!({"StreamArn": stream});
        if let Some(s) = &exclusive_start {
            body["ExclusiveStartShardId"] = json!(s);
        }
        let Some(described) = ask
            .json("dynamodb", &target("DescribeStream"), "1.0", body)
            .await
        else {
            break;
        };
        for shard in described["StreamDescription"]["Shards"]
            .as_array()
            .into_iter()
            .flatten()
        {
            if let Some(id) = shard["ShardId"].as_str() {
                shard_ids.push(id.to_string());
            }
        }
        exclusive_start = described["StreamDescription"]["LastEvaluatedShardId"]
            .as_str()
            .map(str::to_string);
        if exclusive_start.is_none() || shard_ids.len() >= 100 {
            break;
        }
    }
    // Prefer the most recent shards first if there were many splits.
    let mut rows: Vec<(f64, String, Vec<String>)> = Vec::new();
    for id in shard_ids.iter().rev().take(16) {
        let Some(iterator) = ask
            .json(
                "dynamodb",
                &target("GetShardIterator"),
                "1.0",
                json!({"StreamArn": stream, "ShardId": id, "ShardIteratorType": "TRIM_HORIZON"}),
            )
            .await
        else {
            continue;
        };
        let mut next = iterator["ShardIterator"].as_str().map(str::to_string);
        for _ in 0..20 {
            let Some(iter) = next.take() else { break };
            let Some(got) = ask
                .json(
                    "dynamodb",
                    &target("GetRecords"),
                    "1.0",
                    json!({"ShardIterator": iter, "Limit": 1000}),
                )
                .await
            else {
                break;
            };
            let batch = got["Records"].as_array().map(Vec::as_slice).unwrap_or(&[]);
            for r in batch {
                let at = r["dynamodb"]["ApproximateCreationDateTime"]
                    .as_f64()
                    .unwrap_or(0.0);
                let seq = r["dynamodb"]["SequenceNumber"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                let keys = r["dynamodb"]["Keys"]
                    .as_object()
                    .map(|k| {
                        k.iter()
                            .map(|(name, v)| format!("{name}={}", attribute_label(v)))
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .unwrap_or_default();
                rows.push((
                    at,
                    seq,
                    vec![
                        // Seconds, as DynamoDB Streams gives them.
                        clock((at * 1000.0) as u64),
                        r["eventName"].as_str().unwrap_or_default().to_string(),
                        keys,
                    ],
                ));
            }
            if batch.is_empty() {
                break;
            }
            next = got["NextShardIterator"].as_str().map(str::to_string);
        }
    }
    rows.sort_by(|a, b| {
        b.0.total_cmp(&a.0)
            .then_with(|| b.1.len().cmp(&a.1.len()))
            .then_with(|| b.1.cmp(&a.1))
    });
    rows.into_iter().take(50).map(|r| r.2).collect()
}

/// `2026-11-29T10:00:00Z` from seconds since the epoch: days to a civil date
/// by Howard Hinnant's algorithm.
fn epoch_iso(seconds: u64) -> String {
    let days = (seconds / 86_400) as i64;
    let rest = seconds % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        rest / 60 % 60,
        rest % 60
    )
}
