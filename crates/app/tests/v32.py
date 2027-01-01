"""Requests AWS refuses for a mistake in them: one of each, run as its own
command; and some whose reason is not in what was recorded."""

import io
import json
import sys
import zipfile

import boto3
from boto3.dynamodb.conditions import Attr, Key

aws = boto3.client
db, s3, sqs, fn, iam = aws("dynamodb"), aws("s3"), aws("sqs"), aws("lambda"), aws("iam")
tables = boto3.resource("dynamodb").Table


def table(name, *keys, kind="S", index=None):
    """A table by `keys` (the hash, then the range); `kind` is the first's."""
    schema = lambda names: [{"AttributeName": n, "KeyType": k} for n, k in zip(names, ("HASH", "RANGE"))]
    keys = keys or ("id",)
    types = {k: "S" for k in (*keys, *([index] if index else []))} | {keys[0]: kind}
    more = {}
    if index:
        more["GlobalSecondaryIndexes"] = [
            {"IndexName": f"by-{index}", "KeySchema": schema([index]), "Projection": {"ProjectionType": "ALL"}}
        ]
    db.create_table(
        TableName=name,
        KeySchema=schema(keys),
        AttributeDefinitions=[{"AttributeName": n, "AttributeType": t} for n, t in types.items()],
        BillingMode="PAY_PER_REQUEST",
        **more,
    )
    db.get_waiter("table_exists").wait(TableName=name, WaiterConfig={"Delay": 1})
    return tables(name)


def update(of, key, change, **values):
    names = values.pop("names", None)
    more = {"ExpressionAttributeNames": names} if names else {}
    when = values.pop("when", None)
    more |= {"ConditionExpression": when} if when else {}
    of.update_item(
        Key=key, UpdateExpression=change, ExpressionAttributeValues={f":{k}": v for k, v in values.items()}, **more
    )


def role(name, service="lambda.amazonaws.com"):
    trust = {"Effect": "Allow", "Principal": {"Service": service}, "Action": "sts:AssumeRole"}
    policy = json.dumps({"Version": "2012-10-17", "Statement": [trust]})
    return iam.create_role(RoleName=name, AssumeRolePolicyDocument=policy)["Role"]["Arn"]


def function(name, code, role, handler="app.handler"):
    data = io.BytesIO()
    with zipfile.ZipFile(data, "w") as z:
        z.writestr("app.py", code)
    fn.create_function(
        FunctionName=name, Runtime="python3.12", Handler=handler, Role=role, Code={"ZipFile": data.getvalue()}
    )
    fn.get_waiter("function_active_v2").wait(FunctionName=name)
    answer = fn.invoke(FunctionName=name)
    assert "FunctionError" not in answer, answer["Payload"].read()


# -- DynamoDB: the key ---------------------------------------------------------------------


def key_of_another_name():
    table("orders").get_item(Key={"orderId": "1"})


def half_a_key():
    table("orders", "pk", "sk").get_item(Key={"pk": "a"})


def item_without_its_key():
    table("orders").put_item(Item={"orderId": "1", "total": 5})


def key_of_another_type():
    table("orders", kind="N").put_item(Item={"id": "7"})


def key_of_an_index():
    table("users", index="email").put_item(Item={"id": "1", "email": 5})


def empty_key():
    table("orders").put_item(Item={"id": ""})


def key_in_a_batch():
    table("orders")
    db.batch_get_item(RequestItems={"orders": {"Keys": [{"id": {"S": "1"}}, {"ID": {"S": "2"}}]}})


def twice_in_a_batch():
    table("orders")
    db.batch_write_item(RequestItems={"orders": [{"PutRequest": {"Item": {"id": {"S": "a"}}}}] * 2})


def too_many_in_a_batch():
    table("orders")
    puts = [{"PutRequest": {"Item": {"id": {"S": str(i)}}}} for i in range(26)]
    db.batch_write_item(RequestItems={"orders": puts})


# -- DynamoDB: the expression --------------------------------------------------------------


def reserved_word():
    update(table("orders"), {"id": "a"}, "SET status = :s", s="paid")


def undefined_value():
    update(table("orders"), {"id": "a"}, "SET st = :status", s="paid")


def undefined_name():
    update(table("orders"), {"id": "a"}, "SET #st = :s", s="paid")


def unused_value():
    update(table("orders"), {"id": "a"}, "SET st = :s", s="paid", t="y")


def query_without_its_key():
    table("orders", "pk", "sk").query(KeyConditionExpression=Key("sk").eq("b"))


def query_that_has_an_index():
    table("users", index="email").query(KeyConditionExpression=Key("email").eq("a@x.com"))


def no_such_index():
    table("users", index="email").query(IndexName="email-index", KeyConditionExpression=Key("email").eq("b"))


def filter_on_a_key():
    table("orders", "pk", "sk").query(KeyConditionExpression=Key("pk").eq("a"), FilterExpression=Attr("sk").eq("b"))


def path_to_nowhere():
    of = table("users")
    of.put_item(Item={"id": "a"})
    update(of, {"id": "a"}, "SET address.city = :c", c="Oslo")


def adds_to_text():
    of = table("posts")
    of.put_item(Item={"id": "a", "count": "3"})
    update(of, {"id": "a"}, "SET #c = #c + :one", names={"#c": "count"}, one=1)


def adds_to_nothing():
    of = table("posts")
    of.put_item(Item={"id": "a"})
    update(of, {"id": "a"}, "SET hits = hits + :one", one=1)


def defines_what_is_no_key():
    define = [{"AttributeName": n, "AttributeType": "S"} for n in ("id", "email")]
    keys = [{"AttributeName": "id", "KeyType": "HASH"}]
    db.create_table(TableName="users", KeySchema=keys, AttributeDefinitions=define, BillingMode="PAY_PER_REQUEST")


def too_large():
    table("posts").put_item(Item={"id": "a", "body": "x" * 410_000})


# -- DynamoDB: conditions ------------------------------------------------------------------


def there_already():
    of = table("orders")
    of.put_item(Item={"id": "a"})
    of.put_item(Item={"id": "a", "total": 2}, ConditionExpression="attribute_not_exists(id)")


def not_there():
    update(table("orders"), {"id": "zz"}, "SET amount = :t", when="attribute_exists(id)", t=3)


def old_version():
    of = table("orders")
    of.put_item(Item={"id": "a", "version": 3})
    update(of, {"id": "a"}, "SET version = :new", when="version = :old", new=3, old=2)


def one_of_two_conditions():
    of = table("orders")
    of.put_item(Item={"id": "a", "version": 2, "state": "sent"})
    when = "version = :old AND #s = :open"
    update(of, {"id": "a"}, "SET version = :new", when=when, names={"#s": "state"}, new=3, old=2, open="new")


def compared_with_text():
    of = table("orders")
    of.put_item(Item={"id": "a", "version": "2"})
    update(of, {"id": "a"}, "SET version = :new", when="version = :old", new=3, old=2)


def transaction():
    table("accounts").put_item(Item={"id": "acc#1", "balance": 5})
    put = {"TableName": "accounts", "Item": {"id": {"S": "tx#1"}}}
    take = {
        "TableName": "accounts",
        "Key": {"id": {"S": "acc#1"}},
        "UpdateExpression": "SET balance = balance - :a",
        "ConditionExpression": "balance >= :a",
        "ExpressionAttributeValues": {":a": {"N": "10"}},
    }
    db.transact_write_items(TransactItems=[{"Put": put}, {"Update": take}])


# -- Anything else -------------------------------------------------------------------------


def no_group():
    url = sqs.create_queue(QueueName="o.fifo", Attributes={"FifoQueue": "true"})["QueueUrl"]
    sqs.send_message(QueueUrl=url, MessageBody="x")


def no_deduplication():
    url = sqs.create_queue(QueueName="o.fifo", Attributes={"FifoQueue": "true"})["QueueUrl"]
    sqs.send_message(QueueUrl=url, MessageBody="x", MessageGroupId="g")


def queue_of_another_kind():
    sqs.create_queue(QueueName="jobs", Attributes={"VisibilityTimeout": "30"})
    sqs.create_queue(QueueName="jobs", Attributes={"VisibilityTimeout": "60"})


def not_a_receipt():
    url = sqs.create_queue(QueueName="jobs")["QueueUrl"]
    sqs.delete_message(QueueUrl=url, ReceiptHandle="abc")


def no_topic():
    aws("sns").publish(Message="x")


def bucket_not_empty():
    s3.create_bucket(Bucket="full-b")
    s3.put_object(Bucket="full-b", Key="a", Body=b"")
    s3.delete_bucket(Bucket="full-b")


def bucket_name():
    s3.create_bucket(Bucket="My_Bucket")


def bucket_region():
    aws("s3", region_name="eu-west-1").create_bucket(Bucket="eu-b")


def handler_of_another_name():
    function("resize", "def main(event, context):\n    return 1\n", role("resize"))


def handler_of_another_file():
    function("resize", "def handler(event, context):\n    return 1\n", role("resize"), handler="index.handler")


def import_of_what_is_not_there():
    function("resize", "import pillow_x\n\ndef handler(event, context):\n    return 1\n", role("resize"))


def role_of_another_service():
    function("resize", "def handler(event, context):\n    return 1\n", role("web", "ec2.amazonaws.com"))


def secret_being_deleted():
    secrets = aws("secretsmanager")
    secrets.create_secret(Name="db", SecretString="x")
    secrets.delete_secret(SecretId="db")
    secrets.create_secret(Name="db", SecretString="y")


def parameter_there_already():
    for value in "12":
        aws("ssm").put_parameter(Name="/a", Value=value, Type="String")


def no_such_state():
    machine = {"StartAt": "Go", "States": {"A": {"Type": "Pass", "End": True}}}
    steps = aws("stepfunctions")
    steps.create_state_machine(name="m", roleArn=role("m", "states.amazonaws.com"), definition=json.dumps(machine))


def detail_is_text():
    answer = aws("events").put_events(Entries=[{"Source": "a", "DetailType": "b", "Detail": "not json"}])
    assert not answer["FailedEntryCount"], answer


def unverified():
    message = {"Subject": {"Data": "x"}, "Body": {"Text": {"Data": "x"}}}
    aws("ses").send_email(Source="me@x.com", Destination={"ToAddresses": ["a@x.com"]}, Message=message)


def no_such_shard():
    kinesis = aws("kinesis")
    kinesis.create_stream(StreamName="clicks", ShardCount=1)
    kinesis.get_waiter("stream_exists").wait(StreamName="clicks", WaiterConfig={"Delay": 1})
    kinesis.get_shard_iterator(StreamName="clicks", ShardId="shard-1", ShardIteratorType="LATEST")


# -- Where no more can be said -------------------------------------------------------------


def either_of_two():
    """Which of an OR's sides was meant is not known."""
    of = table("orders")
    of.put_item(Item={"id": "a", "version": 3})
    update(of, {"id": "a"}, "SET version = :new", when="version = :old OR attribute_not_exists(id)", new=3, old=2)


def item_not_fully_seen():
    """What an update made of an item is not told: nor is what was there."""
    of = table("orders")
    of.put_item(Item={"id": "a", "version": 1})
    update(of, {"id": "a"}, "SET version = version + :one", one=1)
    update(of, {"id": "a"}, "SET amount = :t", when="version = :old", t=3, old=1)


def own_words():
    """AWS said it already."""
    iam.create_policy(PolicyName="p", PolicyDocument='{"Statement": [{"Effect": "Allow", "Action": "s3:*"}]}')


def caught_and_gone_on():
    """A refusal that was meant, and an error of the program's own."""
    of = table("orders")
    of.put_item(Item={"id": "a"})
    try:
        of.put_item(Item={"id": "a"}, ConditionExpression="attribute_not_exists(id)")
    except db.exceptions.ConditionalCheckFailedException:
        pass
    print(of.get_item(Key={"id": "a"})["Item"]["total"])


if __name__ == "__main__":
    globals()[sys.argv[1]]()
