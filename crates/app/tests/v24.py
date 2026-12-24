"""Failures a script handled beside the one it ended with, and things that
went wrong though every answer was a success (`python3 v24.py CASE`)."""

import json
import os
import sys
import time
import urllib.request

import boto3
from botocore.exceptions import ClientError

from v23 import ARN, c, event, fn, got, items, queue, role, rule, subscribe, table, topic, writes


def swallow(f, **k):
    try:
        f(**k)
    except ClientError:
        pass


def ensure(bucket):
    """Make the bucket unless it is there: a HEAD that fails, as it should."""
    try:
        c("s3").head_bucket(Bucket=bucket)
    except ClientError:
        c("s3").create_bucket(Bucket=bucket)


def typo(client=None):
    (client or c("dynamodb")).put_item(TableName="ordres", Item={"id": {"S": "1"}})


def invoke(name):
    assert "FunctionError" not in c("lambda").invoke(FunctionName=name)


# -- Which failure it was --------------------------------------------------------------

def ensure_then_typo():
    table("orders")
    ensure("e01")
    typo()


def ensure_then_own_bug():
    ensure("e02")
    {}["total"]


def last_handled_then_own_bug():
    queue("e03")
    swallow(c("s3").head_object, Bucket="e03", Key="k")
    {}["total"]


def logged_then_own_bug():
    try:
        c("ssm").get_parameter(Name="/optional")
    except ClientError as e:
        print("using defaults:", e, flush=True)
    queue("e04")
    {}["total"]


def lock_then_typo():
    d = table("e05")
    one = dict(TableName="e05", Item={"id": {"S": "1"}})
    d.put_item(**one)
    swallow(d.put_item, **one, ConditionExpression="attribute_not_exists(id)")
    typo()


def handled_then_denied_function():
    ensure("e06")
    table("e06t")
    fn("e06f", writes("e06t"))
    invoke("e06f")


def handled_then_filtered():
    ensure("e07")
    q, t = queue("e07q"), topic("e07t")
    subscribe(t, "sqs", ARN % ("sqs", "e07q"), FilterPolicy='{"kind":["order"]}')
    c("sns").publish(TopicArn=t, Message="x")
    got(q)


def retried_then_typo():
    fn("e08", 'import os\ndef handler(e, c):\n  if not os.path.exists("/tmp/e08"):\n'
              '    open("/tmp/e08", "w").close()\n    raise Exception("first time")')
    c("lambda").invoke(FunctionName="e08")
    c("lambda").invoke(FunctionName="e08")
    typo()


def chained():
    try:
        c("s3").head_bucket(Bucket="e09")
    except ClientError:
        typo()


def own_message():
    ensure("e10")
    try:
        typo()
    except ClientError:
        sys.exit("could not save the order")


def waiter():
    ensure("e11")
    c("dynamodb").get_waiter("table_exists").wait(
        TableName="ordres", WaiterConfig={"Delay": 1, "MaxAttempts": 2})


def handled_and_passed():
    ensure("e12")


def handled_in_a_function():
    """The function goes on from one failure, and falls over its own bug."""
    fn("e13", 'import boto3\ndef handler(e, c):\n  try: boto3.client("s3").head_bucket(Bucket="e13")\n'
              '  except Exception: pass\n  return e["order"]', "s3:*")
    invoke("e13")


def wrapped_in_a_function():
    table("e14")
    fn("e14f", 'import boto3\ndef handler(e, c):\n  try: boto3.client("dynamodb").scan(TableName="e41")\n'
               '  except Exception: raise RuntimeError("could not read the orders")', "dynamodb:*")
    invoke("e14f")


# -- Whose calls -----------------------------------------------------------------------

def keys_of_its_own():
    typo(boto3.client("dynamodb", aws_access_key_id="test", aws_secret_access_key="test"))


def stream(name, view="NEW_AND_OLD_IMAGES"):
    d = table(name).update_table(TableName=name, StreamSpecification={
        "StreamEnabled": True, "StreamViewType": view})
    return d["TableDescription"]["LatestStreamArn"]


def mapping(source, function, **k):
    c("lambda").create_event_source_mapping(EventSourceArn=source, FunctionName=function, **k)


def stream_function_fails():
    a = stream("s01", "KEYS_ONLY")
    table("s01out")
    fn("s01f", 'def handler(e, c): print(e["Records"][0]["dynamodb"]["NewImage"])', "dynamodb:*")
    mapping(a, "s01f", StartingPosition="TRIM_HORIZON")
    c("dynamodb").put_item(TableName="s01", Item={"id": {"S": "1"}})
    items("s01out", wait=6)


def kinesis_function_fails():
    k = c("kinesis")
    k.create_stream(StreamName="s02", ShardCount=1)
    k.get_waiter("stream_exists").wait(StreamName="s02", WaiterConfig={"Delay": 1})
    table("s02out")
    fn("s02f", 'def handler(e, c): return e["Records"][0]["order"]', "kinesis:*")
    mapping(ARN % ("kinesis", "stream/s02"), "s02f", StartingPosition="TRIM_HORIZON")
    k.put_record(StreamName="s02", Data=b"x", PartitionKey="1")
    items("s02out", wait=6)


def machine_function_denied():
    table("s03")
    f = fn("s03f", writes("s03"))
    states = {"W": {"Type": "Task", "Resource": f, "End": True}}
    m = c("stepfunctions").create_state_machine(
        name="s03", roleArn=role("s03r", "lambda:*"),
        definition=json.dumps({"StartAt": "W", "States": states}))["stateMachineArn"]
    c("stepfunctions").start_execution(stateMachineArn=m)
    items("s03")


# -- Before your API's function --------------------------------------------------------

def http_api(name, allow=True, method="POST"):
    f = fn(name, 'def handler(e, c): return {"statusCode": 200, "body": "ok"}')
    g = c("apigatewayv2")
    api = g.create_api(Name=name, ProtocolType="HTTP")
    i = g.create_integration(ApiId=api["ApiId"], IntegrationType="AWS_PROXY", IntegrationUri=f,
                             PayloadFormatVersion="2.0")["IntegrationId"]
    g.create_route(ApiId=api["ApiId"], RouteKey="POST /orders", Target="integrations/" + i)
    g.create_stage(ApiId=api["ApiId"], StageName="$default", AutoDeploy=True)
    if allow:
        c("lambda").add_permission(FunctionName=name, StatementId="g", Action="lambda:InvokeFunction",
                                   Principal="apigateway.amazonaws.com")
    ask(api["ApiEndpoint"] + "/orders", method)


def ask(url, method):
    urllib.request.urlopen(urllib.request.Request(url, data=b"{}", method=method)).read()


def http_api_not_allowed():
    http_api("a01", allow=False)


def http_api_no_route():
    http_api("a02", method="PUT")


def rest_api_not_allowed():
    f = fn("a03", 'def handler(e, c): return {"statusCode": 200, "body": "ok"}')
    g = c("apigateway")
    api = g.create_rest_api(name="a03")["id"]
    root = g.get_resources(restApiId=api)["items"][0]["id"]
    at = dict(restApiId=api, resourceId=root, httpMethod="POST")
    g.put_method(**at, authorizationType="NONE")
    g.put_integration(**at, type="AWS_PROXY", integrationHttpMethod="POST",
                      uri=f"arn:aws:apigateway:us-east-1:lambda:path/2015-03-31/functions/{f}/invocations")
    g.create_deployment(restApiId=api, stageName="prod")
    ask(os.environ["AWS_ENDPOINT_URL"] + f"/_aws/execute-api/{api}/prod/", "POST")


# -- All of it answered 200 ------------------------------------------------------------

def event_not_json():
    q = queue("p01")
    rule("p01", ARN % ("sqs", "p01"), {"source": ["shop"]})
    c("events").put_events(Entries=[{"Source": "shop", "DetailType": "x", "Detail": "not json"}])
    got(q)


def batch_entry_too_long():
    q = queue("p02", MaximumMessageSize="1024")
    c("sqs").send_message_batch(QueueUrl=q, Entries=[{"Id": "1", "MessageBody": "x" * 2000}])
    got(q)


def sent_twice():
    q = c("sqs").create_queue(QueueName="p03.fifo", Attributes={
        "FifoQueue": "true", "ContentBasedDeduplication": "true"})["QueueUrl"]
    for _ in range(2):
        c("sqs").send_message(QueueUrl=q, MessageBody="ping", MessageGroupId="g")
    got(q, 2)


def queue_trigger_filter():
    table("p04")
    q = queue("p04")
    fn("p04f", writes("p04"), "sqs:*", "dynamodb:*")
    mapping(ARN % ("sqs", "p04"), "p04f",
            FilterCriteria={"Filters": [{"Pattern": '{"body":{"kind":["order"]}}'}]})
    c("sqs").send_message(QueueUrl=q, MessageBody='{"kind":"Order"}')
    items("p04", wait=6)


def stream_trigger_filter():
    a = stream("p05")
    table("p05out")
    fn("p05f", writes("p05out"), "dynamodb:*")
    mapping(a, "p05f", StartingPosition="TRIM_HORIZON",
            FilterCriteria={"Filters": [{"Pattern": '{"eventName":["REMOVE"]}'}]})
    c("dynamodb").put_item(TableName="p05", Item={"id": {"S": "1"}})
    items("p05out", wait=6)


def another_bus():
    c("events").create_event_bus(Name="shop")
    q = queue("p06")
    on = dict(EventBusName="shop")
    c("events").put_rule(Name="p06", EventPattern='{"source":["shop"]}', **on)
    c("events").put_targets(Rule="p06", Targets=[{"Id": "1", "Arn": ARN % ("sqs", "p06")}], **on)
    event("shop", {})
    got(q)


def rule_disabled():
    q = queue("p07")
    rule("p07", ARN % ("sqs", "p07"), {"source": ["shop"]})
    c("events").disable_rule(Name="p07")
    event("shop", {})
    got(q)


# -- Nothing to say --------------------------------------------------------------------

def filtered_as_meant():
    """The trigger passes one message on and keeps the other; the failure is
    the script's own."""
    table("n21")
    q = queue("n21")
    fn("n21f", writes("n21"), "sqs:*", "dynamodb:*")
    mapping(ARN % ("sqs", "n21"), "n21f",
            FilterCriteria={"Filters": [{"Pattern": '{"body":{"kind":["order"]}}'}]})
    for kind in "order", "refund":
        c("sqs").send_message(QueueUrl=q, MessageBody=json.dumps({"kind": kind}))
    items("n21", wait=8)
    time.sleep(1)
    {}["total"]


def other_bus_and_own():
    """Rules of the same kind on two buses: the event reached its own."""
    q = queue("n22")
    rule("n22", ARN % ("sqs", "n22"), {"source": ["shop"]})
    c("events").create_event_bus(Name="n22")
    on = dict(EventBusName="n22")
    c("events").put_rule(Name="n22b", EventPattern='{"source":["shop"]}', **on)
    c("events").put_targets(Rule="n22b", Targets=[{"Id": "1", "Arn": ARN % ("sqs", "n22")}], **on)
    event("shop", {})
    got(q)
    {}["total"]


def entries_sent_again():
    q = queue("n23", MaximumMessageSize="1024")
    send = c("sqs").send_message_batch
    send(QueueUrl=q, Entries=[{"Id": "1", "MessageBody": "x" * 2000}])
    send(QueueUrl=q, Entries=[{"Id": "1", "MessageBody": "x"}])
    {}["total"]


def slow():
    """One call, a while of nothing, another call."""
    c("sqs").list_queues()
    time.sleep(2)
    c("sqs").list_queues()
    sys.exit(1)


if __name__ == "__main__":
    globals()[sys.argv[1]]()
