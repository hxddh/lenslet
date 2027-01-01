//! A request AWS refused says what is wrong with it: the key it should have
//! had, the condition that did not hold and what was there. Where that is not
//! known, AWS's own words stand. Each of `v32.py`'s cases runs in an account
//! of its own.
//!
//! `LENSLET_PYTHON=python3 cargo test -p lenslet --test v32 -- --ignored`

use std::{
    process::Command,
    time::{Duration, Instant},
};

use lenslet::{
    diagnosis::{Cause, explain},
    engine::Engine,
    session::{Snapshot, TERMINAL_KEY},
    shell::Mark,
};

/// What is said of the last command.
fn said(snap: &Snapshot) -> String {
    let why = explain(&snap.calls, snap.runs.last(), &snap.runs, &snap.resources).why;
    match why.map(|d| d.cause) {
        Some(Cause::Refused(r)) => format!("{} | {}", r.title(false), r.reason(false)),
        Some(Cause::Other(words)) if !words.is_empty() => format!("AWS: {words}"),
        Some(other) => format!("{other:?}"),
        None => "nothing".into(),
    }
}

fn explains(cases: &[(&str, &str)]) {
    let python = std::env::var("LENSLET_PYTHON").expect("LENSLET_PYTHON");
    let mut wrong = Vec::new();
    for (case, right) in cases {
        let engine = Engine::start(0).expect("start the engine");
        let mark = engine.on_mark();
        mark(Mark::Start(format!("python3 {case}.py")));
        let done = Command::new(&python)
            .args([concat!(env!("CARGO_MANIFEST_DIR"), "/tests/v32.py"), case])
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .env("PYTHONIOENCODING", "utf-8")
            .env("AWS_ENDPOINT_URL", engine.endpoint())
            .env("AWS_ACCESS_KEY_ID", TERMINAL_KEY)
            .env("AWS_SECRET_ACCESS_KEY", "lenslet")
            .env("AWS_DEFAULT_REGION", "us-east-1")
            .output()
            .expect("python");
        mark(Mark::Printed(done.stderr.clone()));
        mark(Mark::End(done.status.code().unwrap_or(1)));
        assert!(!done.status.success(), "{case} is to fail");
        // (A function's own error is read from its log a moment later.)
        let until = Instant::now() + Duration::from_secs(5);
        let mut heard = said(&engine.snapshot());
        while heard != *right && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(200));
            heard = said(&engine.snapshot());
        }
        if heard != *right {
            let printed = String::from_utf8_lossy(&done.stderr);
            let last = printed.lines().last().unwrap_or_default();
            wrong.push(format!("{case}: {heard}\n  not: {right}\n  ({last})"));
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
#[ignore = "needs LENSLET_PYTHON with boto3"]
fn a_key_that_is_not_the_tables() {
    explains(&[
        (
            "key_of_another_name",
            "The key of orders is id | The call gave orderId.",
        ),
        (
            "half_a_key",
            "The key of orders is pk and sk | The call gave only pk.",
        ),
        (
            "item_without_its_key",
            "The key of orders is id | The item has no id. It has orderId, total.",
        ),
        (
            "key_of_another_type",
            "id, a key of orders, is a Number | The call gave the String \"7\".",
        ),
        (
            "key_of_an_index",
            "email, a key of users, is a String | The call gave the Number 5.",
        ),
        (
            "empty_key",
            "id, a key of orders, is empty | A key cannot be an empty string.",
        ),
        (
            "key_in_a_batch",
            "The key of orders is id | The call gave ID.",
        ),
        (
            "twice_in_a_batch",
            "The batch has id=\"a\" more than once | A batch takes each key once: keep one of them.",
        ),
        (
            "too_many_in_a_batch",
            "BatchWriteItem takes 25 at a time, and was given 26 | Send them in groups of 25 or fewer.",
        ),
    ]);
}

#[test]
#[ignore = "needs LENSLET_PYTHON with boto3"]
fn an_expression_that_does_not_hold_together() {
    explains(&[
        (
            "reserved_word",
            "“status” is a word DynamoDB keeps for itself | Write #status in the expression, and give ExpressionAttributeNames {\"#status\": \"status\"}.",
        ),
        (
            "undefined_value",
            "The expression uses :status, which ExpressionAttributeValues does not give | It gives :s.",
        ),
        (
            "undefined_name",
            "The expression uses #st, which ExpressionAttributeNames does not give | It gives none.",
        ),
        (
            "unused_value",
            ":t is given, and no expression uses it | DynamoDB refuses what it has no use for: take it out.",
        ),
        (
            "query_without_its_key",
            "A query of orders has to give pk, its key | This one gives sk. To find items by that alone, make it an index's key.",
        ),
        (
            "query_that_has_an_index",
            "A query of users has to give id, its key | This one gives email. The index by-email goes by that: give IndexName.",
        ),
        (
            "no_such_index",
            "users has no index email-index | It has by-email.",
        ),
        (
            "filter_on_a_key",
            "sk is a key, which a filter cannot go by | Put it in KeyConditionExpression.",
        ),
        (
            "path_to_nowhere",
            "The item has no address to put city in | Set address as a whole first, to a map.",
        ),
        (
            "adds_to_text",
            "count is a String, which cannot be added to | It holds \"3\". Store it as a number.",
        ),
        (
            "adds_to_nothing",
            "The item has no hits to add to | Give it a start: if_not_exists(hits, :start).",
        ),
        (
            "defines_what_is_no_key",
            "email is defined, but is no key | AttributeDefinitions is for the keys of the table and its indexes: take it out. Items may have any other attribute.",
        ),
        (
            "too_large",
            "An item can be 400 KB at most | This one is about 401 KB. Keep what is large in S3, and its key here.",
        ),
    ]);
}

#[test]
#[ignore = "needs LENSLET_PYTHON with boto3"]
fn a_condition_that_was_not_met() {
    explains(&[
        (
            "there_already",
            "orders has an item id=\"a\" already | attribute_not_exists(id) lets only a new one in.",
        ),
        (
            "not_there",
            "orders has no item id=\"zz\" | attribute_exists(id) wants it to be there.",
        ),
        (
            "old_version",
            "The condition version = 2 was not met | version was 3.",
        ),
        (
            "one_of_two_conditions",
            "The condition state = \"new\" was not met | state was \"sent\".",
        ),
        (
            "compared_with_text",
            "The condition version = 2 was not met | version is stored as a String and compared with a Number, which never match.",
        ),
        (
            "transaction",
            "Part 2 of the transaction: The condition balance >= 10 was not met | balance was 5.",
        ),
    ]);
}

#[test]
#[ignore = "needs LENSLET_PYTHON with boto3"]
fn a_request_to_anything_else() {
    explains(&[
        (
            "no_group",
            "o.fifo is a FIFO queue: a message needs a MessageGroupId | Messages of one group are delivered in the order they were sent.",
        ),
        (
            "no_deduplication",
            "o.fifo cannot tell a repeated message from a new one | Send a MessageDeduplicationId, or turn on the queue's ContentBasedDeduplication.",
        ),
        (
            "queue_of_another_kind",
            "jobs is there already, with another VisibilityTimeout | It has 30, and this asks for 60.",
        ),
        (
            "not_a_receipt",
            "“abc” is not a receipt handle | Give the ReceiptHandle the message came with when it was received, not its MessageId.",
        ),
        (
            "no_topic",
            "No topic was given to publish to | TopicArn was left out, or had no value.",
        ),
        (
            "bucket_not_empty",
            "full-b still holds something | Delete its objects first, every version of them.",
        ),
        (
            "bucket_name",
            "“My_Bucket” cannot be a bucket's name | It has 3 to 63 small letters, digits, dots and hyphens, and begins and ends with a letter or a digit.",
        ),
        (
            "bucket_region",
            "A bucket in eu-west-1 has to say so | Give CreateBucketConfiguration with the LocationConstraint eu-west-1.",
        ),
        (
            "secret_being_deleted",
            "db is waiting to be deleted | Its name is taken until then. Bring it back with RestoreSecret, or delete it with ForceDeleteWithoutRecovery.",
        ),
        (
            "parameter_there_already",
            "/a is there already | Give Overwrite to change its value.",
        ),
        (
            "no_such_state",
            "The state machine has no state Go | StartAt names it. Its states: A.",
        ),
        (
            "detail_is_text",
            "The event's Detail is not JSON | It has to be a JSON object, as text.",
        ),
        (
            "unverified",
            "SES has not verified me@x.com, a@x.com | In its sandbox SES sends only from and to addresses that are verified (VerifyEmailIdentity).",
        ),
        (
            "no_such_shard",
            "clicks has no shard shard-1 | Take its name from ListShards: they go like shardId-000000000000.",
        ),
    ]);
}

#[test]
#[ignore = "needs LENSLET_PYTHON with boto3"]
fn a_function_that_does_not_start() {
    explains(&[
        (
            "handler_of_another_name",
            "app in resize has no function “handler” | Its Handler is app.handler: rename the function, or change Handler.",
        ),
        (
            "handler_of_another_file",
            "The package of resize has no file index | Its Handler is index.handler: the file's path in the package has to be that.",
        ),
        (
            "import_of_what_is_not_there",
            "resize cannot import pillow_x | It is not in the function's package: put it there, or in a layer.",
        ),
        (
            "role_of_another_service",
            "web does not let Lambda use it | Its trust policy has to allow sts:AssumeRole to lambda.amazonaws.com.",
        ),
    ]);
}

#[test]
#[ignore = "needs LENSLET_PYTHON with boto3"]
fn guesses_nothing() {
    explains(&[
        (
            "either_of_two",
            "The condition was not met | version = 2 OR attribute_not_exists(id).",
        ),
        (
            "item_not_fully_seen",
            "The condition version = 1 was not met | ",
        ),
        ("own_words", "AWS: Policy statement must contain resources"),
        ("caught_and_gone_on", "nothing"),
    ]);
}
