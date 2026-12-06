"""End-to-end driver for Lenslet 21.0: API Gateway (v1 & v2), SES, and multi-Region."""

import json
import os
import sys
import time
import urllib.request

import boto3
from botocore.config import Config

ENDPOINT = os.environ["AWS_ENDPOINT_URL"]


def client(service: str, region: str = "us-east-1"):
    return boto3.client(
        service,
        endpoint_url=ENDPOINT,
        region_name=region,
        aws_access_key_id="lenslet-terminal",
        aws_secret_access_key="lenslet",
        config=Config(retries={"max_attempts": 1}),
    )


def run():
    # 1. API Gateway v1 REST API with a MOCK GET /hello deployed to prod.
    apigw = client("apigateway")
    api = apigw.create_rest_api(name="shop-api", description="Local shop")
    api_id = api["id"]
    resources = apigw.get_resources(restApiId=api_id)["items"]
    root_id = next(r["id"] for r in resources if r["path"] == "/")
    res = apigw.create_resource(restApiId=api_id, parentId=root_id, pathPart="hello")
    res_id = res["id"]
    apigw.put_method(
        restApiId=api_id,
        resourceId=res_id,
        httpMethod="GET",
        authorizationType="NONE",
    )
    apigw.put_integration(
        restApiId=api_id,
        resourceId=res_id,
        httpMethod="GET",
        type="MOCK",
        requestTemplates={"application/json": '{"statusCode": 200}'},
    )
    apigw.put_method_response(
        restApiId=api_id,
        resourceId=res_id,
        httpMethod="GET",
        statusCode="200",
    )
    apigw.put_integration_response(
        restApiId=api_id,
        resourceId=res_id,
        httpMethod="GET",
        statusCode="200",
        responseTemplates={"application/json": '{"ok": true}'},
    )
    apigw.create_deployment(restApiId=api_id, stageName="prod")

    # Call the deployed stage over plain loopback HTTP (unsigned execute-api call).
    invoke_url = f"{ENDPOINT}/_aws/execute-api/{api_id}/prod/hello"
    with urllib.request.urlopen(invoke_url, timeout=10) as resp:
        invoke_status = resp.status
        invoke_body = resp.read().decode("utf-8")

    # 2. API Gateway v2 HTTP API.
    apigw2 = client("apigatewayv2")
    http_api = apigw2.create_api(Name="fast-http", ProtocolType="HTTP")
    http_api_id = http_api["ApiId"]
    apigw2.create_route(ApiId=http_api_id, RouteKey="GET /ping")

    # 3. SES v2: verify sender + recipient (SES starts in sandbox; verification settles in ~3s) and send an email.
    ses = client("sesv2")
    for addr in ("no-reply@example.com", "alice@example.com"):
        ses.create_email_identity(EmailIdentity=addr)
    deadline = time.time() + 15
    while True:
        ready = all(
            ses.get_email_identity(EmailIdentity=addr).get("VerifiedForSendingStatus")
            for addr in ("no-reply@example.com", "alice@example.com")
        )
        if ready:
            break
        assert time.time() < deadline, "SES identities did not verify in time"
        time.sleep(0.5)
    send = ses.send_email(
        FromEmailAddress="no-reply@example.com",
        Destination={"ToAddresses": ["alice@example.com"]},
        Content={
            "Simple": {
                "Subject": {"Data": "Welcome to Lenslet"},
                "Body": {"Text": {"Data": "Hello from Lenslet 21"}},
            }
        },
    )

    # 4. Multi-Region: DynamoDB table `orders` in both us-east-1 and ap-northeast-1.
    for region, put_item in [("us-east-1", False), ("ap-northeast-1", True)]:
        ddb = client("dynamodb", region=region)
        ddb.create_table(
            TableName="orders",
            KeySchema=[{"AttributeName": "id", "KeyType": "HASH"}],
            AttributeDefinitions=[{"AttributeName": "id", "AttributeType": "S"}],
            BillingMode="PAY_PER_REQUEST",
        )
        ddb.get_waiter("table_exists").wait(
            TableName="orders", WaiterConfig={"Delay": 1, "MaxAttempts": 15}
        )
        if put_item:
            ddb.put_item(TableName="orders", Item={"id": {"S": "jp-1"}})

    print(
        json.dumps(
            {
                "api_id": api_id,
                "invoke_status": invoke_status,
                "invoke_body": invoke_body,
                "http_api_id": http_api_id,
                "http_api_endpoint": http_api.get("ApiEndpoint", ""),
                "message_id": send["MessageId"],
            }
        )
    )


if __name__ == "__main__":
    run()
