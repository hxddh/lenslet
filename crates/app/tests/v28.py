"""Code run twice in one account. The first time (PASS=1) it stops half-way or
has a mistake; the second it is put right, and meets what the first left."""

import io
import json
import os
import sys
import time
import zipfile

import boto3
from botocore.exceptions import ClientError

SECOND = os.environ["PASS"] == "2"
ARN = "arn:aws:%s:us-east-1:000000000000:%s"
aws = boto3.client


def stop():
    if not SECOND:
        raise KeyError("price")


def role(name, *actions):
    trust = {
        "Effect": "Allow",
        "Principal": {"Service": "lambda.amazonaws.com"},
        "Action": "sts:AssumeRole",
    }
    allow = {"Effect": "Allow", "Action": [*actions, "logs:*"], "Resource": "*"}
    iam = aws("iam")
    made = iam.create_role(
        RoleName=name,
        AssumeRolePolicyDocument=json.dumps({"Version": "2012-10-17", "Statement": [trust]}),
    )
    iam.put_role_policy(
        RoleName=name,
        PolicyName="p",
        PolicyDocument=json.dumps({"Version": "2012-10-17", "Statement": [allow]}),
    )
    return made["Role"]["Arn"]


def function(name, code, *actions):
    data = io.BytesIO()
    with zipfile.ZipFile(data, "w") as z:
        z.writestr("app.py", code)
    aws("lambda").create_function(
        FunctionName=name,
        Runtime="python3.12",
        Handler="app.handler",
        Role=role(name + "-role", *actions),
        Code={"ZipFile": data.getvalue()},
        Timeout=30,
    )
    aws("lambda").get_waiter("function_active_v2").wait(FunctionName=name)


def table(name):
    db = aws("dynamodb")
    db.create_table(
        TableName=name,
        KeySchema=[{"AttributeName": "id", "KeyType": "HASH"}],
        AttributeDefinitions=[{"AttributeName": "id", "AttributeType": "S"}],
        BillingMode="PAY_PER_REQUEST",
    )
    db.get_waiter("table_exists").wait(TableName=name, WaiterConfig={"Delay": 1})
    return db


def there(make, *args):
    """Make it, unless it is there: how code goes on past what it left."""
    try:
        make(*args)
    except ClientError as e:
        if "Exist" not in str(e) and "exist" not in str(e):
            raise


def invoke(name, payload=b"{}"):
    r = aws("lambda").invoke(FunctionName=name, Payload=payload)
    assert "FunctionError" not in r, r["Payload"].read().decode()


# -- What the first run left is why the second fails ------------------------


def table_left():
    db = table("orders")
    stop()
    db.delete_table(TableName="orders")


def role_left():
    role("app", "s3:*")
    stop()


def secret_left():
    aws("secretsmanager").create_secret(Name="db", SecretString="x")
    stop()


def queue_changed():
    aws("sqs").create_queue(
        QueueName="jobs", Attributes={"VisibilityTimeout": "60" if SECOND else "30"}
    )
    stop()


def parameter_left():
    aws("ssm").put_parameter(Name="/shop/url", Value="x", Type="String")
    stop()


def item_left():
    there(table, "orders")
    aws("dynamodb").put_item(
        TableName="orders",
        Item={"id": {"S": "o-1"}},
        ConditionExpression="attribute_not_exists(id)",
    )
    stop()


def count_left():
    there(table, "orders")
    db = aws("dynamodb")
    db.put_item(TableName="orders", Item={"id": {"S": "o-2" if SECOND else "o-1"}})
    stop()
    n = db.scan(TableName="orders")["Count"]
    assert n == 1, f"expected 1 order, got {n}"


def only_count_left():
    there(table, "orders")
    db = aws("dynamodb")
    db.put_item(TableName="orders", Item={"id": {"S": "o-2" if SECOND else "o-1"}})
    stop()
    n = db.scan(TableName="orders", Select="COUNT")["Count"]
    assert n == 1, f"expected 1 order, got {n}"


def message_left():
    sqs = aws("sqs")
    url = sqs.create_queue(QueueName="jobs")["QueueUrl"]
    sqs.send_message(QueueUrl=url, MessageBody="new" if SECOND else "old")
    stop()
    got = sqs.receive_message(QueueUrl=url, WaitTimeSeconds=1)["Messages"][0]
    assert got["Body"] == "new", "got " + got["Body"]


def bucket_not_empty():
    s3 = aws("s3")
    s3.create_bucket(Bucket="uploads")
    key = "b.txt" if SECOND else "a.txt"
    s3.put_object(Bucket="uploads", Key=key, Body=b"x")
    stop()
    s3.delete_object(Bucket="uploads", Key=key)
    s3.delete_bucket(Bucket="uploads")


def objects_left():
    s3 = aws("s3")
    s3.create_bucket(Bucket="uploads")
    s3.put_object(Bucket="uploads", Key="b.txt" if SECOND else "a.txt", Body=b"x")
    stop()
    n = s3.list_objects_v2(Bucket="uploads")["KeyCount"]
    assert n == 1, f"expected 1 object, got {n}"


def rule_left():
    events, sqs = aws("events"), aws("sqs")
    url = sqs.create_queue(QueueName="audit")["QueueUrl"]
    allow = {"Effect": "Allow", "Principal": "*", "Action": "sqs:*", "Resource": "*"}
    policy = json.dumps({"Version": "2012-10-17", "Statement": [allow]})
    sqs.set_queue_attributes(QueueUrl=url, Attributes={"Policy": policy})
    name = "orders-v2" if SECOND else "orders-v1"
    events.put_rule(Name=name, EventPattern='{"source":["shop"]}')
    events.put_targets(Rule=name, Targets=[{"Id": "1", "Arn": ARN % ("sqs", "audit")}])
    stop()
    events.put_events(Entries=[{"Source": "shop", "DetailType": "o", "Detail": "{}"}])
    time.sleep(1)
    got = sqs.receive_message(QueueUrl=url, MaxNumberOfMessages=10, WaitTimeSeconds=1)
    n = len(got.get("Messages", []))
    assert n == 1, f"expected 1 event, got {n}"


def trigger_left():
    aws("sqs").create_queue(QueueName="in", Attributes={"VisibilityTimeout": "60"})
    there(function, "w", "def handler(e, c): pass", "sqs:*")
    aws("lambda").create_event_source_mapping(
        EventSourceArn=ARN % ("sqs", "in"), FunctionName="w"
    )
    stop()


def old_code():
    key = "price" if SECOND else "pric"
    there(function, "price", f"def handler(e, c): return e['{key}']")
    invoke("price", b'{"price": 1}')


def old_policy():
    there(table, "orders")
    code = (
        "import boto3\n"
        "def handler(e, c):\n"
        "    boto3.client('dynamodb').put_item(TableName='orders', Item={'id': {'S': '1'}})"
    )
    there(function, "w", code, *(["dynamodb:*"] if SECOND else []))
    invoke("w")


def fixture_left():
    import pytest

    @pytest.fixture(scope="module")
    def orders():
        db = table("orders")
        if not SECOND:
            os._exit(1)  # killed
        yield db
        db.delete_table(TableName="orders")

    def test_saves(orders):
        orders.put_item(TableName="orders", Item={"id": {"S": "1"}})

    def test_counts(orders):
        # (In either order.)
        assert orders.scan(TableName="orders")["Count"] in (0, 1)

    return dict(orders=orders, test_saves=test_saves, test_counts=test_counts)


# -- Where nothing was left by mistake --------------------------------------


def set_up():
    """What another command sets up on purpose."""
    db = table("orders")
    db.put_item(TableName="orders", Item={"id": {"S": "o-1"}})
    function("price", "def handler(e, c): return e['price']")
    url = aws("sqs").create_queue(QueueName="jobs")["QueueUrl"]
    aws("sqs").send_message(QueueUrl=url, MessageBody="job")


def reads_the_seed():
    n = aws("dynamodb").scan(TableName="orders")["Count"]
    assert n == 2, f"expected 2 orders, got {n}"


def takes_the_seed():
    sqs = aws("sqs")
    url = sqs.get_queue_url(QueueName="jobs")["QueueUrl"]
    got = sqs.receive_message(QueueUrl=url)["Messages"][0]
    assert got["Body"] == "work", "got " + got["Body"]


def calls_what_was_deployed():
    invoke("price", b'{"prise": 1}')


def makes_what_was_set_up():
    table("orders")


def makes_it_twice():
    if SECOND:
        table("orders")
        table("orders")


def writes_it_twice():
    if SECOND:
        table("orders")
        for _ in range(2):
            aws("dynamodb").put_item(
                TableName="orders",
                Item={"id": {"S": "o-1"}},
                ConditionExpression="attribute_not_exists(id)",
            )


def counts_its_own():
    there(table, "orders")
    db = aws("dynamodb")
    db.put_item(TableName="orders", Item={"id": {"S": "o-1"}})
    n = db.scan(TableName="orders")["Count"]
    assert n == 2, f"expected 2 orders, got {n}"


def updates_its_code():
    code = "def handler(e, c): return e['%s']" % ("prise" if SECOND else "pric")
    there(function, "price", code)
    data = io.BytesIO()
    with zipfile.ZipFile(data, "w") as z:
        z.writestr("app.py", code)
    aws("lambda").update_function_code(FunctionName="price", ZipFile=data.getvalue())
    aws("lambda").get_waiter("function_updated_v2").wait(FunctionName="price")
    invoke("price", b'{"price": 1}')


if __name__ == "__main__":
    case = globals()[sys.argv[1]]
    if sys.argv[1] == "fixture_left":
        import pytest

        sys.exit(pytest.main(["-q", "-p", "no:cacheprovider", __file__]))
    case()
elif "pytest" in sys.modules:
    globals().update(fixture_left())
