"""Searches that find nothing though no call fails, and a few failures whose
reason lies a step further than the error: one of each, run as its own command."""

import io
import json
import os
import sys
import time
import urllib.request
import zipfile

import boto3

aws = boto3.client
db, s3, iam, fn = aws("dynamodb"), aws("s3"), aws("iam"), aws("lambda")
ARN = "arn:aws:%s:us-east-1:000000000000:%s"


def table(name, *keys, index=None, projection="ALL", **more):
    """A table by `keys` (the hash, then the range), all strings."""
    schema = lambda names: [{"AttributeName": n, "KeyType": k} for n, k in zip(names, ("HASH", "RANGE"))]
    keys = keys or ("id",)
    names = {*keys, *([index] if index else [])}
    if index:
        more["GlobalSecondaryIndexes"] = [
            {"IndexName": f"by-{index}", "KeySchema": schema([index]), "Projection": {"ProjectionType": projection}}
        ]
    db.create_table(
        TableName=name,
        KeySchema=schema(keys),
        AttributeDefinitions=[{"AttributeName": n, "AttributeType": "S"} for n in names],
        BillingMode="PAY_PER_REQUEST",
        **more,
    )
    db.get_waiter("table_exists").wait(TableName=name, WaiterConfig={"Delay": 1})


def put(name, /, **item):
    kind = lambda v: {"S": v} if isinstance(v, str) else {"N": str(v)}
    db.put_item(TableName=name, Item={k: kind(v) for k, v in item.items()})


def function(name, code, *actions):
    policy = lambda s: json.dumps({"Version": "2012-10-17", "Statement": [s]})
    trust = {"Effect": "Allow", "Principal": {"Service": "lambda.amazonaws.com"}, "Action": "sts:AssumeRole"}
    may = {"Effect": "Allow", "Action": ["logs:*", *actions], "Resource": "*"}
    role = iam.create_role(RoleName=name, AssumeRolePolicyDocument=policy(trust))["Role"]["Arn"]
    iam.put_role_policy(RoleName=name, PolicyName="p", PolicyDocument=policy(may))
    data = io.BytesIO()
    with zipfile.ZipFile(data, "w") as z:
        z.writestr("app.py", code)
    arn = fn.create_function(
        FunctionName=name, Runtime="python3.12", Handler="app.handler", Role=role, Code={"ZipFile": data.getvalue()}
    )["FunctionArn"]
    fn.get_waiter("function_active_v2").wait(FunctionName=name)
    return arn


# -- DynamoDB --------------------------------------------------------------------------


def key_in_capitals():
    table("events", "pk", "sk")
    put("events", pk="user#1", sk="2026-01-01")
    query = boto3.resource("dynamodb").Table("events").query
    key = boto3.dynamodb.conditions.Key
    assert query(KeyConditionExpression=key("pk").eq("USER#1") & key("sk").begins_with("2026"))["Items"]


def sort_key():
    table("events", "pk", "sk")
    put("events", pk="user#1", sk="order#1")
    put("events", pk="user#2", sk="ORDER#7")
    found = db.query(
        TableName="events",
        KeyConditionExpression="pk = :p AND begins_with(sk, :s)",
        ExpressionAttributeValues={":p": {"S": "user#1"}, ":s": {"S": "ORDER#"}},
    )
    assert found["Items"]


def not_in_the_index():
    table("users", index="email")
    put("users", id="1", Email="a@b.c")
    found = by_email("users")
    assert found["Items"], "no user"


def by_email(name):
    return db.query(
        TableName=name,
        IndexName="by-email",
        KeyConditionExpression="email = :e",
        ExpressionAttributeValues={":e": {"S": "a@b.c"}},
    )


def index_leaves_out():
    table("users", index="email", projection="KEYS_ONLY")
    put("users", id="1", email="a@b.c", name="Ann")
    print(by_email("users")["Items"][0]["name"])


def index_and_own_bug():
    table("users", index="email", projection="KEYS_ONLY")
    put("users", id="1", email="a@b.c", name="Ann")
    by_email("users")
    assert 1 + 1 == 3


def scan(name, expression, value, **more):
    return db.scan(TableName=name, FilterExpression=expression, ExpressionAttributeValues={":v": value}, **more)


def attribute_typo():
    table("goods")
    put("goods", id="1", state="live")
    found = scan("goods", "#s = :v", {"S": "live"}, ExpressionAttributeNames={"#s": "stat"})
    assert found["Count"] == 1


def number_as_text():
    table("goods")
    put("goods", id="1", price="5")
    assert scan("goods", "price > :v", {"N": "1"})["Count"] == 1


def limit_before_filter():
    table("goods")
    for i in range(6):
        put("goods", id=str(i), state="live" if i == 5 else "old")
    found = [scan("goods", "#s = :v", {"S": "live"}, ExpressionAttributeNames={"#s": "state"}, Limit=1)]
    assert found[0]["Count"] == 1


def batch_leaves_out():
    table("goods")
    put("goods", id="1")
    keys = [{"id": {"S": "1"}}, {"id": {"S": "01"}}]
    found = db.batch_get_item(RequestItems={"goods": {"Keys": keys}})
    assert len(found["Responses"]["goods"]) == 2


def either_or():
    """More than Lenslet reads: it says nothing."""
    table("goods")
    put("goods", id="1", price=5)
    assert scan("goods", "price > :v OR attribute_not_exists(price)", {"N": "9"})["Count"] == 1


def empty_as_meant():
    table("goods")
    assert db.scan(TableName="goods")["Count"] == 0
    assert 1 + 1 == 3


# -- The others --------------------------------------------------------------------------


def slash_first():
    s3.create_bucket(Bucket="logs-b")
    s3.put_object(Bucket="logs-b", Key="2026/01/a.log", Body=b"x")
    print(s3.list_objects_v2(Bucket="logs-b", Prefix="/2026/01/")["Contents"])


def list_of_what_was_deleted():
    s3.create_bucket(Bucket="logs-b")
    s3.put_object(Bucket="logs-b", Key="a.log", Body=b"x")
    s3.delete_object(Bucket="logs-b", Key="a.log")
    s3.list_objects_v2(Bucket="logs-b", Prefix="a")
    assert 1 + 1 == 3


def stream_from_its_end():
    kinesis = aws("kinesis")
    kinesis.create_stream(StreamName="clicks", ShardCount=1)
    kinesis.get_waiter("stream_exists").wait(StreamName="clicks", WaiterConfig={"Delay": 1})
    kinesis.put_record(StreamName="clicks", Data=b"a", PartitionKey="1")
    at = kinesis.get_shard_iterator(
        StreamName="clicks", ShardId="shardId-000000000000", ShardIteratorType="LATEST"
    )["ShardIterator"]
    for _ in range(2):
        found = kinesis.get_records(ShardIterator=at)
        at = found["NextShardIterator"]
    assert found["Records"], "no records"


def trigger_too_late():
    table("orders", StreamSpecification={"StreamEnabled": True, "StreamViewType": "NEW_IMAGE"})
    table("copies")
    put("orders", id="1")
    arn = db.describe_table(TableName="orders")["Table"]["LatestStreamArn"]
    copy = """import boto3
def handler(event, context):
    for r in event["Records"]:
        boto3.client("dynamodb").put_item(TableName="copies", Item=r["dynamodb"]["NewImage"])
"""
    function("copy", copy, "dynamodb:*")
    fn.create_event_source_mapping(EventSourceArn=arn, FunctionName="copy", StartingPosition="LATEST")
    time.sleep(3)
    assert "Item" in db.get_item(TableName="copies", Key={"id": {"S": "1"}})


def deeper_parameter():
    ssm = aws("ssm")
    ssm.put_parameter(Name="/shop/prod/db/url", Value="x", Type="String")
    print(ssm.get_parameters_by_path(Path="/shop/prod")["Parameters"][0]["Value"])


def parameter_left_out():
    ssm = aws("ssm")
    ssm.put_parameter(Name="/shop/keys", Value="x", Type="String")
    found = ssm.get_parameters(Names=["/shop/key"])["Parameters"]
    print({p["Name"]: p["Value"] for p in found}["/shop/key"])


def log_in_capitals():
    logs = aws("logs")
    logs.create_log_group(logGroupName="/app")
    logs.create_log_stream(logGroupName="/app", logStreamName="s")
    event = {"timestamp": int(time.time() * 1000), "message": "Error: boom"}
    logs.put_log_events(logGroupName="/app", logStreamName="s", logEvents=[event])
    assert logs.filter_log_events(logGroupName="/app", filterPattern="ERROR")["events"], "no events"


def encoded_key():
    code = """import boto3
def handler(event, context):
    r = event["Records"][0]["s3"]
    boto3.client("s3").get_object(Bucket=r["bucket"]["name"], Key=r["object"]["key"])
"""
    arn = function("thumb", code, "s3:*")
    fn.add_permission(FunctionName="thumb", StatementId="s3", Action="lambda:InvokeFunction", Principal="s3.amazonaws.com")
    s3.create_bucket(Bucket="photos")
    on = {"LambdaFunctionConfigurations": [{"LambdaFunctionArn": arn, "Events": ["s3:ObjectCreated:*"]}]}
    s3.put_bucket_notification_configuration(Bucket="photos", NotificationConfiguration=on)
    s3.put_object(Bucket="photos", Key="my cat (1).jpg", Body=b"x")
    time.sleep(4)
    assert 0, "no thumbnail"


def answers_no_text():
    arn = function("shape", 'def handler(event, context):\n    return {"statusCode": 200, "body": {"id": 1}}\n')
    api = aws("apigateway")
    id = api.create_rest_api(name="shop")["id"]
    root = api.get_resources(restApiId=id)["items"][0]["id"]
    at = dict(restApiId=id, resourceId=root, httpMethod="GET")
    api.put_method(**at, authorizationType="NONE")
    api.put_integration(
        **at,
        type="AWS_PROXY",
        integrationHttpMethod="POST",
        uri=f"arn:aws:apigateway:us-east-1:lambda:path/2015-03-31/functions/{arn}/invocations",
    )
    api.create_deployment(restApiId=id, stageName="dev")
    fn.add_permission(FunctionName="shape", StatementId="a", Action="lambda:InvokeFunction", Principal="apigateway.amazonaws.com")
    urllib.request.urlopen(f"{os.environ['AWS_ENDPOINT_URL']}/_aws/execute-api/{id}/dev/")


if __name__ == "__main__":
    globals()[sys.argv[1]]()
