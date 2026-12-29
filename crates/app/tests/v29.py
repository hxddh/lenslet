"""Commands that do not end by themselves (stopped by the test), and a few that
end of what they did too soon or in the wrong Region."""

import io
import json
import sys
import threading
import time
import zipfile

import boto3

ARN = "arn:aws:%s:us-east-1:000000000000:%s"
aws = boto3.client
db, sqs, sns, s3 = aws("dynamodb"), aws("sqs"), aws("sns"), aws("s3")


def table(name, wait=True, **region):
    db = aws("dynamodb", **region)
    db.create_table(
        TableName=name,
        KeySchema=[{"AttributeName": "id", "KeyType": "HASH"}],
        AttributeDefinitions=[{"AttributeName": "id", "AttributeType": "S"}],
        BillingMode="PAY_PER_REQUEST",
    )
    if wait:
        db.get_waiter("table_exists").wait(TableName=name, WaiterConfig={"Delay": 1})


def queue(name, **attributes):
    return sqs.create_queue(QueueName=name, Attributes=attributes)["QueueUrl"]


def item(table, id):
    return db.get_item(TableName=table, Key={"id": {"S": id}}).get("Item")


def until(done, every=0.5):
    while not done():
        time.sleep(every)


def receive(url):
    return sqs.receive_message(QueueUrl=url, WaitTimeSeconds=1).get("Messages")


def try_put(name, region="us-east-1"):
    try:
        aws("dynamodb", region_name=region).put_item(TableName=name, Item={"id": {"S": "1"}})
        return True
    except Exception:
        return False


# -- It waits for what does not come -------------------------------------------------


def retries_a_typo():
    table("w01")
    until(lambda: try_put("w01x"))


def waits_for_an_item():
    table("w02")
    db.put_item(TableName="w02", Item={"id": {"S": "o-1"}})
    until(lambda: item("w02", "o-7"))


def nobody_subscribed():
    url = queue("w03")
    topic = sns.create_topic(Name="w03-done")["TopicArn"]
    sns.publish(TopicArn=topic, Message="x")
    until(lambda: receive(url), 0)


def another_queue():
    url, other = queue("w04-jobs"), queue("w04-job")
    sqs.send_message(QueueUrl=other, MessageBody="x")
    until(lambda: receive(url), 0)


def filtered_out():
    url = queue("w05")
    arn = ARN % ("sqs", "w05")
    topic = sns.create_topic(Name="w05-done")["TopicArn"]
    policy = {"Statement": [{"Effect": "Allow", "Principal": "*", "Action": "sqs:SendMessage", "Resource": arn}]}
    sqs.set_queue_attributes(QueueUrl=url, Attributes={"Policy": json.dumps(policy)})
    sns.subscribe(
        TopicArn=topic, Protocol="sqs", Endpoint=arn, Attributes={"FilterPolicy": json.dumps({"kind": ["order"]})}
    )
    sns.publish(TopicArn=topic, Message="x")
    until(lambda: receive(url), 0)


def in_flight():
    url = queue("w06", VisibilityTimeout="600")
    sqs.send_message(QueueUrl=url, MessageBody="x")
    receive(url)
    until(lambda: receive(url), 0)


def waits_for_an_object():
    s3.create_bucket(Bucket="w07-b")
    s3.put_object(Bucket="w07-b", Key="report.csv", Body=b"x")
    s3.get_waiter("object_exists").wait(Bucket="w07-b", Key="reports.csv", WaiterConfig={"Delay": 1})


def another_region():
    table("w08", region_name="eu-west-1")
    until(lambda: try_put("w08"))


def its_function_failed():
    table("w09")
    iam, fn = aws("iam"), aws("lambda")
    trust = {"Effect": "Allow", "Principal": {"Service": "lambda.amazonaws.com"}, "Action": "sts:AssumeRole"}
    role = iam.create_role(
        RoleName="w09", AssumeRolePolicyDocument=json.dumps({"Version": "2012-10-17", "Statement": [trust]})
    )["Role"]["Arn"]
    # (What it died of is in its log.)
    logs = {"Effect": "Allow", "Action": "logs:*", "Resource": "*"}
    iam.put_role_policy(
        RoleName="w09", PolicyName="p", PolicyDocument=json.dumps({"Version": "2012-10-17", "Statement": [logs]})
    )
    data = io.BytesIO()
    with zipfile.ZipFile(data, "w") as z:
        z.writestr("app.py", "def handler(event, context):\n    return event['price']\n")
    fn.create_function(
        FunctionName="w09", Runtime="python3.12", Handler="app.handler", Role=role, Code={"ZipFile": data.getvalue()}
    )
    fn.get_waiter("function_active_v2").wait(FunctionName="w09")
    fn.invoke(FunctionName="w09", InvocationType="Event", Payload=b"{}")
    until(lambda: item("w09", "o-7"))


# -- It only has nothing to do, or gets on -------------------------------------------


def idle_worker():
    url = queue("n01")
    until(lambda: receive(url), 0)


def busy_worker():
    url = queue("n02")

    def feed():
        while True:
            aws("sqs").send_message(QueueUrl=url, MessageBody="x")
            time.sleep(2)

    threading.Thread(target=feed, daemon=True).start()
    while True:
        for m in receive(url) or []:
            sqs.delete_message(QueueUrl=url, ReceiptHandle=m["ReceiptHandle"])


def drained_worker():
    url = queue("n03")
    sqs.send_message(QueueUrl=url, MessageBody="x")
    while True:
        for m in receive(url) or []:
            sqs.delete_message(QueueUrl=url, ReceiptHandle=m["ReceiptHandle"])


def watches_a_state():
    table("n04")
    until(lambda: db.describe_table(TableName="n04")["Table"]["TableStatus"] == "GONE")


def looks_up_many():
    table("n05")
    n = iter(range(10**6))
    until(lambda: item("n05", str(next(n))))


def writes_on():
    table("n06")
    while True:
        db.put_item(TableName="n06", Item={"id": {"S": "beat"}})
        time.sleep(0.5)


# -- It ended ------------------------------------------------------------------------


def not_ready():
    table("e01", wait=False)
    db.put_item(TableName="e01", Item={"id": {"S": "1"}})


def wrong_region():
    table("e02")
    aws("dynamodb", region_name="eu-west-1").get_item(TableName="e02", Key={"id": {"S": "1"}})


def deleted():
    table("e03")
    db.delete_table(TableName="e03")
    db.get_waiter("table_not_exists").wait(TableName="e03", WaiterConfig={"Delay": 1})
    item("e03", "1")


def gave_up():
    for _ in range(8):
        if try_put("e04"):
            return
        time.sleep(1)
    raise TimeoutError("could not save the order")


def gave_up_of_its_own():
    for _ in range(8):
        try_put("e05")
        time.sleep(1)
    {}["price"]


globals()[sys.argv[1]]()
