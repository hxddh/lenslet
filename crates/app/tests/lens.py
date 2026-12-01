"""Phases of a session against Lenslet for what 20.0 reads and rebuilds.

python lens.py build   -> ids carried two hops and more: a KMS key named by a
                          bucket's encryption and an object's; a user pool,
                          its client, a sign-up through the client; a table's
                          stream; a queue with a message; a metric with
                          dimensions, its alarm and a composite alarm
python lens.py noop    -> nothing that changes the account
python lens.py receive -> receive from the queue: prints how many came
python lens.py dump    -> what the account holds, as JSON, ids left out
"""
import json, os, sys

import boto3
from botocore.config import Config

c = dict(endpoint_url=os.environ["AWS_ENDPOINT_URL"], region_name="us-east-1",
         aws_access_key_id="x", aws_secret_access_key="x", config=Config(retries={"max_attempts": 1}))
s3, ddb, sqs, kms, cognito, cw = (boto3.client(n, **c) for n in (
    "s3", "dynamodb", "sqs", "kms", "cognito-idp", "cloudwatch"))


def build():
    key = kms.create_key(Description="lens")["KeyMetadata"]["KeyId"]
    s3.create_bucket(Bucket="sealed")
    s3.put_bucket_encryption(Bucket="sealed", ServerSideEncryptionConfiguration={"Rules": [
        {"ApplyServerSideEncryptionByDefault": {"SSEAlgorithm": "aws:kms", "KMSMasterKeyID": key}}]})
    s3.put_object(Bucket="sealed", Key="a.txt", Body=b"hello",
                  ServerSideEncryption="aws:kms", SSEKMSKeyId=key)
    pool = cognito.create_user_pool(PoolName="shoppers")["UserPool"]["Id"]
    client = cognito.create_user_pool_client(UserPoolId=pool, ClientName="web")["UserPoolClient"]["ClientId"]
    # Unsigned, as a browser's sign-up is.
    unsigned = boto3.client("cognito-idp", endpoint_url=c["endpoint_url"], region_name="us-east-1",
                            config=Config(signature_version=__import__("botocore").UNSIGNED))
    unsigned.sign_up(ClientId=client, Username="ada", Password="Passw0rd!long")
    ddb.create_table(TableName="carts", KeySchema=[{"AttributeName": "id", "KeyType": "HASH"}],
                     AttributeDefinitions=[{"AttributeName": "id", "AttributeType": "S"}],
                     BillingMode="PAY_PER_REQUEST",
                     StreamSpecification={"StreamEnabled": True, "StreamViewType": "NEW_IMAGE"})
    ddb.get_waiter("table_exists").wait(TableName="carts", WaiterConfig={"Delay": 1})
    ddb.put_item(TableName="carts", Item={"id": {"S": "c1"}})
    url = sqs.create_queue(QueueName="jobs")["QueueUrl"]
    sqs.send_message(QueueUrl=url, MessageBody="peek at me")
    for v in (3.0, 5.0, 8.0):
        cw.put_metric_data(Namespace="Shop", MetricData=[{
            "MetricName": "Depth", "Dimensions": [{"Name": "Queue", "Value": "jobs"}], "Value": v}])
    cw.put_metric_alarm(AlarmName="deep", Namespace="Shop", MetricName="Depth",
                        Dimensions=[{"Name": "Queue", "Value": "jobs"}], Statistic="Maximum",
                        Period=60, EvaluationPeriods=1, Threshold=6.0,
                        ComparisonOperator="GreaterThanThreshold")
    cw.put_composite_alarm(AlarmName="any-deep", AlarmRule='ALARM("deep")')


def noop():
    s3.list_buckets()


def receive():
    url = sqs.get_queue_url(QueueName="jobs")["QueueUrl"]
    got = sqs.receive_message(QueueUrl=url, MaxNumberOfMessages=10, WaitTimeSeconds=0)
    print(len(got.get("Messages", [])), end="")


def dump():
    keys = [k["KeyId"] for k in kms.list_keys()["Keys"]]
    enc = s3.get_bucket_encryption(Bucket="sealed")["ServerSideEncryptionConfiguration"]["Rules"][0]
    bucket_key = enc["ApplyServerSideEncryptionByDefault"]["KMSMasterKeyID"]
    head = s3.head_object(Bucket="sealed", Key="a.txt")
    pool = [p for p in cognito.list_user_pools(MaxResults=10)["UserPools"] if p["Name"] == "shoppers"][0]["Id"]
    clients = cognito.list_user_pool_clients(UserPoolId=pool)["UserPoolClients"]
    users = [u["Username"] for u in cognito.list_users(UserPoolId=pool)["Users"]]
    table = ddb.describe_table(TableName="carts")["Table"]
    streams = boto3.client("dynamodbstreams", **c)
    stream = streams.describe_stream(StreamArn=table["LatestStreamArn"])["StreamDescription"]
    alarms = cw.describe_alarms(AlarmTypes=["MetricAlarm", "CompositeAlarm"])
    print(json.dumps({
        "bucket key is a key": any(bucket_key.endswith(k) for k in keys),
        "object key is a key": any(head.get("SSEKMSKeyId", "").endswith(k) for k in keys),
        "clients": [x["ClientName"] for x in clients],
        "users": users,
        "stream": stream["StreamStatus"],
        "alarms": sorted(a["AlarmName"] for a in alarms["MetricAlarms"] + alarms["CompositeAlarms"]),
    }, sort_keys=True))


globals()[sys.argv[1]]()
