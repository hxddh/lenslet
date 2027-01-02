"""The programs v34.rs runs with `lenslet run`, each named by its argument."""

import io
import json
import os
import signal
import sys
import time
import zipfile

import boto3
from botocore.config import Config


def own_key(table):
    """Tests often sign with keys of their own."""
    keys = dict(aws_access_key_id="test", aws_secret_access_key="test")
    db = boto3.client("dynamodb", **keys)
    for _ in range(5):
        db.list_tables()
        time.sleep(0.1)
    db.get_item(TableName=table, Key={"id": {"S": "1"}})


def unsigned():
    import urllib.request

    url = os.environ["AWS_ENDPOINT_URL"] + "/no-bucket/a.txt"
    urllib.request.urlopen(url)


def around():
    names = ["AWS_REGION", "AWS_PROFILE", "AWS_SESSION_TOKEN", "AWS_ENDPOINT_URL_S3"]
    print(json.dumps({n: os.environ.get(n) for n in names}))
    print("terminal", sys.stdout.isatty(), sys.stderr.isatty())


def tidies():
    def stop(*_):
        time.sleep(0.3)
        print("tidied", flush=True)
        sys.exit(5)

    signal.signal(signal.SIGINT, stop)
    print("ready", flush=True)
    time.sleep(30)


def large():
    s3 = boto3.client("s3", config=Config(retries={"max_attempts": 1}))
    s3.create_bucket(Bucket="large")
    s3.put_object(Bucket="large", Key="a", Body=b"x" * (70 << 20))
    assert s3.head_object(Bucket="large", Key="a")["ContentLength"] == 70 << 20


def shop():
    iam, fn, s3 = (boto3.client(s) for s in ("iam", "lambda", "s3"))
    may = {"Effect": "Allow", "Action": "*", "Resource": "*"}
    trust = {
        "Effect": "Allow",
        "Action": "sts:AssumeRole",
        "Principal": {"Service": "lambda.amazonaws.com"},
    }
    said = lambda statement: json.dumps({"Version": "2012-10-17", "Statement": [statement]})
    role = iam.create_role(RoleName="resize", AssumeRolePolicyDocument=said(trust))
    iam.put_role_policy(RoleName="resize", PolicyName="p", PolicyDocument=said(may))
    s3.create_bucket(Bucket="shop")
    s3.put_object(Bucket="shop", Key="in/a.txt", Body=b"a")
    code = io.BytesIO()
    with zipfile.ZipFile(code, "w") as z:
        z.writestr(
            "app.py",
            "import boto3\n"
            "def handler(e, c):\n"
            "    boto3.client('s3').get_object(Bucket='shop', Key='in/a.txt')\n",
        )
    fn.create_function(
        FunctionName="resize",
        Runtime="python3.13",
        Handler="app.handler",
        Role=role["Role"]["Arn"],
        Code={"ZipFile": code.getvalue()},
    )
    fn.get_waiter("function_active_v2").wait(FunctionName="resize")
    assert "FunctionError" not in fn.invoke(FunctionName="resize")


def many():
    """A call of each protocol, in two Regions."""
    boto3.client("s3").create_bucket(Bucket="bucket-one")
    boto3.client("s3").put_object(Bucket="bucket-one", Key="a b.txt", Body=b"hi")
    boto3.client("s3").list_objects_v2(Bucket="bucket-one")
    sqs = boto3.client("sqs", region_name="eu-west-1")
    url = sqs.create_queue(QueueName="jobs")["QueueUrl"]
    assert url.startswith(os.environ["AWS_ENDPOINT_URL"] + "/"), url
    sqs.send_message(QueueUrl=url, MessageBody="it's")
    boto3.client("sns").list_topics()
    boto3.client("iam").list_roles()
    boto3.client("lambda").list_functions()
    boto3.client("sts").get_caller_identity()


if __name__ == "__main__":
    globals()[sys.argv[1]](*sys.argv[2:])
