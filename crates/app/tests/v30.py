"""Uploads of nothing at all, and test runs whose failed tests' own errors
name no call (told apart by what each printed alone, as Node's are)."""

import io
import json
import sys
import time
import zipfile

import boto3
from botocore.config import Config

aws = boto3.client
db, s3, iam, fn = aws("dynamodb"), aws("s3"), aws("iam"), aws("lambda")
ASSERTS = "AssertionError [ERR_ASSERTION]: The expression evaluated to a falsy value:"


def uploads_nothing():
    """An empty object, then others on the same connection."""
    s3 = aws("s3", config=Config(read_timeout=12, retries={"total_max_attempts": 1}))
    s3.create_bucket(Bucket="e-01")
    for i in range(3):
        s3.put_object(Bucket="e-01", Key=f"dir-{i}/", Body=b"")
        s3.put_object(Bucket="e-01", Key=f"dir-{i}/a.txt", Body=b"hello")
    s3.upload_fileobj(io.BytesIO(b""), "e-01", "__init__.py")
    s3.upload_fileobj(io.BytesIO(b"x = 1"), "e-01", "main.py")
    sizes = [o["Size"] for o in s3.list_objects_v2(Bucket="e-01")["Contents"]]
    assert sorted(sizes) == [0, 0, 0, 0, 5, 5, 5, 5], sizes


def table(name):
    db.create_table(
        TableName=name,
        KeySchema=[{"AttributeName": "id", "KeyType": "HASH"}],
        AttributeDefinitions=[{"AttributeName": "id", "AttributeType": "S"}],
        BillingMode="PAY_PER_REQUEST",
    )
    db.get_waiter("table_exists").wait(TableName=name, WaiterConfig={"Delay": 1})


def uploads_to(bucket, code, *actions):
    """A bucket whose uploads run a function of that code, which may do that."""
    trust = {"Effect": "Allow", "Principal": {"Service": "lambda.amazonaws.com"}, "Action": "sts:AssumeRole"}
    may = {"Effect": "Allow", "Action": ["logs:*", *actions], "Resource": "*"}
    policy = lambda statement: json.dumps({"Version": "2012-10-17", "Statement": [statement]})
    role = iam.create_role(RoleName=bucket, AssumeRolePolicyDocument=policy(trust))["Role"]["Arn"]
    iam.put_role_policy(RoleName=bucket, PolicyName="p", PolicyDocument=policy(may))
    data = io.BytesIO()
    with zipfile.ZipFile(data, "w") as z:
        z.writestr("app.py", code)
    arn = fn.create_function(
        FunctionName=bucket, Runtime="python3.12", Handler="app.handler", Role=role, Code={"ZipFile": data.getvalue()}
    )["FunctionArn"]
    fn.get_waiter("function_active_v2").wait(FunctionName=bucket)
    fn.add_permission(FunctionName=bucket, StatementId="s3", Action="lambda:InvokeFunction", Principal="s3.amazonaws.com")
    s3.create_bucket(Bucket=bucket)
    s3.put_bucket_notification_configuration(
        Bucket=bucket,
        NotificationConfiguration={
            "LambdaFunctionConfigurations": [{"LambdaFunctionArn": arn, "Events": ["s3:ObjectCreated:*"]}]
        },
    )


WRITES = """import boto3
def handler(event, context):
    key = event["Records"][0]["s3"]["object"]["key"]
    boto3.client("dynamodb").put_item(TableName="images", Item={"id": {"S": key}})
"""
BREAKS = "def handler(event, context):\n    return event['price']\n"


def failed(**tests):
    """What `node --test` prints of its failed tests."""
    print("✖ failing tests:")
    for line, (name, said) in enumerate(tests.items(), 4):
        name = name.replace("_", " ")
        print(f"\ntest at t/shop.test.mjs:{line}:1\n✖ {name} (11.5ms)\n  {said}\n")
    sys.exit(1)


def stored(key):
    return db.get_item(TableName="images", Key={"id": {"S": key}}).get("Item")


def two_say_nothing():
    table("images")
    uploads_to("up-1", WRITES)
    for key in "ab":
        s3.put_object(Bucket="up-1", Key=key, Body=b"x")
    time.sleep(4)
    assert not stored("a") and not stored("b")
    failed(stores_a=ASSERTS, stores_b=ASSERTS)


def two_reasons():
    table("images")
    uploads_to("up-1", WRITES)
    uploads_to("up-2", BREAKS)
    s3.put_object(Bucket="up-1", Key="a", Body=b"x")
    s3.put_object(Bucket="up-2", Key="b", Body=b"x")
    time.sleep(5)
    failed(stores_a=ASSERTS, prices_b=ASSERTS)


def one_says_which():
    table("images")
    uploads_to("up-1", WRITES)
    s3.put_object(Bucket="up-1", Key="a", Body=b"x")
    time.sleep(4)
    try:
        db.get_item(TableName="orders", Key={"id": {"S": "1"}})
    except Exception as e:
        said = "ResourceNotFoundException: " + e.response["Error"]["Message"]
    failed(stores_a=ASSERTS, reads_order=said, stores_b=ASSERTS)


def their_own_fault():
    table("images")
    stored("a")
    failed(adds_up=ASSERTS, sorts=ASSERTS)


if __name__ == "__main__":
    globals()[sys.argv[1]]()
