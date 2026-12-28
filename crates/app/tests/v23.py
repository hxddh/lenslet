"""What people get wrong, each in a script that fails for it (`python3 v23.py
CASE`): the shapes of mistake Lenslet should explain, then the ones where
something was kept back as it was meant to be."""

import io
import json
import sys
import time
import zipfile

import boto3

ARN = "arn:aws:%s:us-east-1:000000000000:%s"


def c(name, **k):
    return boto3.client(name, **k)


def role(name, *actions):
    trust = {"Effect": "Allow", "Action": "sts:AssumeRole",
             "Principal": {"Service": ["lambda.amazonaws.com", "states.amazonaws.com"]}}
    allow = {"Effect": "Allow", "Action": [*actions, "logs:*"], "Resource": "*"}
    policy = lambda s: json.dumps({"Version": "2012-10-17", "Statement": [s]})
    arn = c("iam").create_role(RoleName=name, AssumeRolePolicyDocument=policy(trust))["Role"]["Arn"]
    c("iam").put_role_policy(RoleName=name, PolicyName="p", PolicyDocument=policy(allow))
    return arn


def fn(name, code, *actions, handler="app.handler", **k):
    b = io.BytesIO()
    with zipfile.ZipFile(b, "w") as z:
        z.writestr("app.py", code)
    # Long enough to import boto3 on a busy machine: AWS's own default is 3 s.
    k.setdefault("Timeout", 30)
    c("lambda").create_function(FunctionName=name, Runtime="python3.12", Handler=handler,
                                Role=role(name + "-role", *actions), Code={"ZipFile": b.getvalue()}, **k)
    c("lambda").get_waiter("function_active_v2").wait(FunctionName=name, WaiterConfig={"Delay": 1})
    return ARN % ("lambda", "function:" + name)


def table(name):
    d = c("dynamodb")
    d.create_table(TableName=name, KeySchema=[{"AttributeName": "id", "KeyType": "HASH"}],
                   AttributeDefinitions=[{"AttributeName": "id", "AttributeType": "S"}],
                   BillingMode="PAY_PER_REQUEST")
    d.get_waiter("table_exists").wait(TableName=name, WaiterConfig={"Delay": 1})
    return d


def queue(name, open_to_all=True, **attributes):
    if open_to_all:
        attributes["Policy"] = json.dumps({"Version": "2012-10-17", "Statement": [
            {"Effect": "Allow", "Principal": "*", "Action": "sqs:SendMessage", "Resource": ARN % ("sqs", name)}]})
    return c("sqs").create_queue(QueueName=name, Attributes=attributes)["QueueUrl"]


def got(url, wanted=1):
    n = len(c("sqs").receive_message(QueueUrl=url, WaitTimeSeconds=2, MaxNumberOfMessages=10).get("Messages", []))
    assert n == wanted, f"expected {wanted} messages, got {n}"


def subscribe(topic, protocol, endpoint, **attributes):
    c("sns").subscribe(TopicArn=topic, Protocol=protocol, Endpoint=endpoint, Attributes=attributes)


def topic(name):
    return c("sns").create_topic(Name=name)["TopicArn"]


def kind(value):
    return {"kind": {"DataType": "String", "StringValue": value}}


def rule(name, target, pattern):
    c("events").put_rule(Name=name, EventPattern=json.dumps(pattern))
    c("events").put_targets(Rule=name, Targets=[{"Id": "1", "Arn": target}])


def event(source, detail):
    c("events").put_events(Entries=[{"Source": source, "DetailType": "x", "Detail": json.dumps(detail)}])


def notify(bucket, function, allowed=True, **filter):
    c("s3").create_bucket(Bucket=bucket)
    if allowed:
        c("lambda").add_permission(FunctionName=function, StatementId="s3", Action="lambda:InvokeFunction",
                                   Principal="s3.amazonaws.com")
    c("s3").put_bucket_notification_configuration(Bucket=bucket, NotificationConfiguration={
        "LambdaFunctionConfigurations": [dict(LambdaFunctionArn=ARN % ("lambda", "function:" + function),
                                              Events=["s3:ObjectCreated:*"], **filter)]})


def suffix(value):
    return {"Filter": {"Key": {"FilterRules": [{"Name": "suffix", "Value": value}]}}}


def writes(table):
    """A function that puts one item in `table`."""
    return f'import boto3\ndef handler(e, c): boto3.client("dynamodb").put_item(TableName="{table}", Item={{"id": {{"S": "1"}}}})'


def items(name, wanted=1, wait=4):
    until = time.time() + wait
    while (n := c("dynamodb").scan(TableName=name)["Count"]) != wanted:
        assert time.time() < until, f"expected {wanted} items, got {n}"
        time.sleep(0.5)


# -- Mistakes that make a call fail ----------------------------------------------------

def code_error():
    fn("f01", 'def handler(e, c):\n return e["Records"][0]["s3"]["bucket"]["nam"]')
    notify("b01", "f01")
    c("s3").put_object(Bucket="b01", Key="a", Body=b"x")
    time.sleep(2)
    sys.exit(1)


def no_module():
    fn("f02", "import requests\ndef handler(e, c): return 1")
    assert "FunctionError" not in c("lambda").invoke(FunctionName="f02")


def bad_handler():
    fn("f03", "def handler(e, c): return 1", handler="main.handler")
    assert "FunctionError" not in c("lambda").invoke(FunctionName="f03")


def timeout():
    fn("f04", "import time\ndef handler(e, c): time.sleep(5)", Timeout=1)
    assert "FunctionError" not in c("lambda").invoke(FunctionName="f04")


def table_typo():
    table("orders05").put_item(TableName="order05", Item={"id": {"S": "1"}})


def wrong_key():
    table("table06").put_item(TableName="table06", Item={"orderId": {"S": "1"}})


def reserved_word():
    d = table("table07")
    d.update_item(TableName="table07", Key={"id": {"S": "1"}}, UpdateExpression="SET status = :s",
                  ExpressionAttributeValues={":s": {"S": "x"}})


def wrong_region():
    table("table08")
    c("dynamodb", region_name="eu-west-1").get_item(TableName="table08", Key={"id": {"S": "1"}})


def state_machine():
    f = fn("f15", 'def handler(e, c): return e["order"]')
    m = c("stepfunctions").create_state_machine(
        name="m15", roleArn=role("m15-role", "lambda:*"),
        definition=json.dumps({"StartAt": "Charge", "States": {
            "Charge": {"Type": "Task", "Resource": f, "End": True}}}))["stateMachineArn"]
    e = c("stepfunctions").start_execution(stateMachineArn=m, input="{}")["executionArn"]
    while (s := c("stepfunctions").describe_execution(executionArn=e)["status"]) == "RUNNING":
        time.sleep(0.5)
    assert s == "SUCCEEDED", s


def s3_not_allowed():
    fn("f16", "def handler(e, c): return 1")
    notify("b16", "f16", allowed=False)


def queue_function_denied():
    q = queue("q20", VisibilityTimeout="3")
    table("table20")
    fn("f20", writes("table20"), "sqs:*", Timeout=3)
    c("lambda").create_event_source_mapping(EventSourceArn=ARN % ("sqs", "q20"), FunctionName="f20")
    c("sqs").send_message(QueueUrl=q, MessageBody="{}")
    items("table20")


def short_bucket():
    c("s3").create_bucket(Bucket="b1")


def short_table():
    table("t1")


# -- Mistakes no call fails of -----------------------------------------------------------

def sns_not_allowed():
    q, t = queue("q09", open_to_all=False), topic("t09")
    subscribe(t, "sqs", ARN % ("sqs", "q09"))
    c("sns").publish(TopicArn=t, Message="hi")
    got(q)


def sns_filter():
    q, t = queue("q10"), topic("t10")
    subscribe(t, "sqs", ARN % ("sqs", "q10"), FilterPolicy='{"kind":["order"]}')
    c("sns").publish(TopicArn=t, Message="hi", MessageAttributes=kind("orders"))
    got(q)


def event_pattern():
    q = queue("q11")
    rule("r11", ARN % ("sqs", "q11"), {"source": ["shop11"], "detail": {"total": [{"numeric": [">", 100]}]}})
    event("shop11", {"total": "250"})
    got(q)


def event_not_allowed():
    q = queue("q12", open_to_all=False)
    rule("r12", ARN % ("sqs", "q12"), {"source": ["shop12"]})
    event("shop12", {})
    got(q)


def s3_suffix():
    table("table13")
    fn("f13", writes("table13"), "dynamodb:*")
    notify("b13", "f13", **suffix(".jpg"))
    c("s3").put_object(Bucket="b13", Key="cat.JPG", Body=b"x")
    items("table13", wait=2)


def swallowed():
    q = queue("q14", VisibilityTimeout="3")
    table("table14")
    fn("f14", 'import json\ndef handler(e, c):\n try: json.loads(e["Records"][0]["body"])["id"]\n'
              ' except Exception as x: print("error", x)', "dynamodb:*", "sqs:*", Timeout=3)
    c("lambda").create_event_source_mapping(EventSourceArn=ARN % ("sqs", "q14"), FunctionName="f14")
    c("sqs").send_message(QueueUrl=q, MessageBody="not json")
    items("table14")


def sns_function_not_allowed():
    table("table17")
    f, t = fn("f17", writes("table17"), "dynamodb:*"), topic("t17")
    subscribe(t, "lambda", f)
    c("sns").publish(TopicArn=t, Message="hi")
    items("table17")


def event_function_not_allowed():
    table("table18")
    rule("r18", fn("f18", writes("table18"), "dynamodb:*"), {"source": ["shop18"]})
    event("shop18", {})
    items("table18")


# -- Kept back, as it was meant to be ------------------------------------------------------

def fan_out(name):
    """An order goes to the orders' queue, and not to the refunds'."""
    orders, refunds, t = queue(name + "-orders"), queue(name + "-refunds"), topic(name)
    subscribe(t, "sqs", ARN % ("sqs", name + "-orders"), FilterPolicy='{"kind":["order"]}')
    subscribe(t, "sqs", ARN % ("sqs", name + "-refunds"), FilterPolicy='{"kind":["refund"]}')
    c("sns").publish(TopicArn=t, Message="hi", MessageAttributes=kind("order"))
    got(orders)
    got(refunds, 0)


def meant_and_passed():
    fan_out("n01")


def meant_and_failed_elsewhere():
    fan_out("n02")
    raise SystemExit("a mistake of the script's own")


def another_rules_event():
    q = queue("n03")
    rule("n03-mine", ARN % ("sqs", "n03"), {"source": ["n03"]})
    rule("n03-other", ARN % ("sqs", "n03"), {"source": ["someone.else"]})
    event("n03", {})
    got(q)
    sys.exit(1)


def other_objects():
    table("n04")
    fn("n04", writes("n04"), "dynamodb:*")
    notify("n04", "n04", **suffix(".jpg"))
    c("s3").put_object(Bucket="n04", Key="notes.txt", Body=b"x")
    c("s3").put_object(Bucket="n04", Key="cat.jpg", Body=b"x")
    items("n04")
    sys.exit(1)


def events_of_aws_itself():
    """A state machine tells the bus how its executions went; a rule for something else is no news."""
    rule("n06", ARN % ("sqs", "n06"), {"source": ["n06"]})
    m = c("stepfunctions").create_state_machine(
        name="n06", roleArn=role("n06-role"),
        definition='{"StartAt": "Done", "States": {"Done": {"Type": "Succeed"}}}')["stateMachineArn"]
    c("stepfunctions").start_execution(stateMachineArn=m, input="{}")
    time.sleep(1)
    sys.exit(1)


def allowed_later():
    q, t = queue("n05", open_to_all=False), topic("n05")
    subscribe(t, "sqs", ARN % ("sqs", "n05"))
    c("sns").publish(TopicArn=t, Message="lost")
    queue_policy = {"Version": "2012-10-17", "Statement": [
        {"Effect": "Allow", "Principal": "*", "Action": "sqs:SendMessage", "Resource": ARN % ("sqs", "n05")}]}
    c("sqs").set_queue_attributes(QueueUrl=q, Attributes={"Policy": json.dumps(queue_policy)})
    c("sns").publish(TopicArn=t, Message="hi")
    got(q)
    sys.exit(1)


def its_own_policy_again():
    """The queue is given a policy after it is made, one that is not enough."""
    q, t = queue("q19", open_to_all=False), topic("t19")
    c("sqs").set_queue_attributes(QueueUrl=q, Attributes={"Policy": json.dumps({
        "Version": "2012-10-17", "Statement": [
            {"Effect": "Allow", "Principal": {"Service": "s3.amazonaws.com"}, "Action": "sqs:SendMessage",
             "Resource": ARN % ("sqs", "q19")}]})})
    subscribe(t, "sqs", ARN % ("sqs", "q19"))
    c("sns").publish(TopicArn=t, Message="hi")
    got(q)


if __name__ == "__main__":
    globals()[sys.argv[1]]()
