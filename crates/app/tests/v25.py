"""Runs of several tests, servers left running, answers that were right and not
what was meant (`python3 v25.py CASE`)."""

import json
import os
import pathlib
import subprocess
import sys
import tempfile
import time
import traceback
import urllib.request

import boto3
from botocore.exceptions import ClientError

from v23 import notify
from v24 import *

H = os.path.dirname(os.path.abspath(__file__))
PRE = f"import sys; sys.path.insert(0, {H!r})\nfrom v24 import *\nimport pytest\n"
def pyt(body, runner="pytest", *more):
    """Run `body` as a file of tests."""
    with tempfile.TemporaryDirectory() as d:
        (pathlib.Path(d) / "test_shop.py").write_text(PRE + body)
        a = ["pytest", *"-p no:cacheprovider -p no:sugar -p no:randomly".split()] if runner == "pytest" else ["unittest", "test_shop"]
        sys.exit(subprocess.run([sys.executable, "-m", *a, *more], cwd=d).returncode)


# -- several tests in one run
def t1_three_reasons(): pyt('''
def test_a(): typo()
def test_b():
    table("t1b"); fn("t1bf", writes("t1b")); invoke("t1bf")
def test_c(): c("ssm").get_parameter(Name="/shop/key")
''')
def t2_expected_function_error(): pyt('''
def test_bad_input_is_refused():
    fn("t2f", 'def handler(e, c): return e["order"]'); assert "FunctionError" in c("lambda").invoke(FunctionName="t2f")
def test_total():
    queue("t2"); assert 1 + 1 == 3
''')
API = '''
def api(name, code):
    f = fn(name, code); g = c("apigatewayv2"); a = g.create_api(Name=name, ProtocolType="HTTP")
    i = g.create_integration(ApiId=a["ApiId"], IntegrationType="AWS_PROXY", IntegrationUri=f, PayloadFormatVersion="2.0")["IntegrationId"]
    g.create_route(ApiId=a["ApiId"], RouteKey="$default", Target="integrations/" + i); g.create_stage(ApiId=a["ApiId"], StageName="$default", AutoDeploy=True)
    c("lambda").add_permission(FunctionName=name, StatementId="g", Action="lambda:InvokeFunction", Principal="apigateway.amazonaws.com"); return a["ApiEndpoint"]
def status(url):
    import urllib.request, urllib.error
    try: return urllib.request.urlopen(url).status
    except urllib.error.HTTPError as e: return e.code
'''
def t3_expected_404_of_the_api(): pyt(API + '''
def test_unknown_order(): assert status(api("t3", 'def handler(e,c): return {"statusCode": 404, "body": "no such order"}') + "/9") == 404
def test_total():
    queue("t3"); assert 1 + 1 == 3
''')
def t4_expected_404_then_filter(): pyt(API + '''
def test_unknown_order(): assert status(api("t4", 'def handler(e,c): return {"statusCode": 404, "body": "no"}') + "/9") == 404
def test_notice():
    q, t = queue("t4q"), topic("t4t"); subscribe(t, "sqs", ARN % ("sqs", "t4q"), FilterPolicy='{"kind":["order"]}')
    c("sns").publish(TopicArn=t, Message="x"); got(q)
''')
def t5_unittest_two(): pyt('''
import unittest
class T(unittest.TestCase):
    def test_a(self): typo()
    def test_b(self): queue("t5"); self.assertEqual(1, 2)
''', "unittest")
def t6_aws_failure_then_assert(): pyt('''
def test_a(): typo()
def test_b():
    queue("t6"); assert 1 == 2
''')
def t7_filter_and_typo(): pyt('''
def test_a():
    q, t = queue("t7q"), topic("t7t"); subscribe(t, "sqs", ARN % ("sqs", "t7q"), FilterPolicy='{"kind":["order"]}')
    c("sns").publish(TopicArn=t, Message="x"); got(q)
def test_b(): typo()
''')
# a server left running
def serve(handler):
    import http.server, threading
    class S(http.server.BaseHTTPRequestHandler):
        def do_GET(self): self.send_response(handler(self.path)); self.end_headers()
        def log_message(self, *a): print(*a, flush=True)
    s = http.server.HTTPServer(("127.0.0.1", 0), S); threading.Thread(target=s.serve_forever, daemon=True).start(); return f"http://127.0.0.1:{s.server_port}"
def hit(u):
    try: urllib.request.urlopen(u).read()
    except Exception as e: print(e)
def s1_server_logs_traceback():
    def h(p):
        try: typo(); return 200
        except ClientError: traceback.print_exc(); return 500
    hit(serve(h) + "/o"); sys.exit(130)
def s2_server_handles_conflict():
    d = table("s2t")
    def h(p):
        try: d.put_item(TableName="s2t", Item={"id": {"S": "1"}}, ConditionExpression="attribute_not_exists(id)"); return 200
        except ClientError: return 409
    u = serve(h); hit(u + "/a"); hit(u + "/a"); sys.exit(130)
def s3_failed_then_later_ok():
    n = []
    def h(p):
        try: typo(); return 200
        except ClientError: traceback.print_exc(); return 500
    u = serve(h); hit(u + "/a"); table("ordres"); hit(u + "/a"); sys.exit(130)
# scripts
def p1_logged_retry_then_exit():
    for i in range(3):
        try: typo(); break
        except ClientError as e: print("retry:", e, flush=True); table("ordres") if i == 0 else None
    queue("p1"); sys.exit("expected 3 orders, got 1")
def p2_presigned_expired():
    ensure("p2b"); u = c("s3").generate_presigned_url("get_object", Params={"Bucket": "p2b", "Key": "a.txt"}); urllib.request.urlopen(u)
def p3_upload_file():
    p = tempfile.mkstemp()[1]; open(p, "w").write("x"); c("s3").upload_file(p, "p3nob", "a.txt")
def p4_transaction():
    d = table("p4t"); d.put_item(TableName="p4t", Item={"id": {"S": "1"}})
    d.transact_write_items(TransactItems=[{"Put": {"TableName": "p4t", "Item": {"id": {"S": "2"}}}}, {"Put": {"TableName": "p4t", "Item": {"id": {"S": "1"}}, "ConditionExpression": "attribute_not_exists(id)"}}])
def p5_stack(t):
    f = c("cloudformation"); f.create_stack(StackName=sys.argv[1].replace("_", "-"), TemplateBody=json.dumps({"Resources": t}), Capabilities=["CAPABILITY_NAMED_IAM"])
    f.get_waiter("stack_create_complete").wait(StackName=sys.argv[1].replace("_", "-"), WaiterConfig={"Delay": 1, "MaxAttempts": 20})
def p5_stack_bad_name(): p5_stack({"Q": {"Type": "AWS::SQS::Queue"}, "B": {"Type": "AWS::S3::Bucket", "Properties": {"BucketName": "Bad_Name"}}})
def p6_stack_bad_role(): p5_stack({"F": {"Type": "AWS::Lambda::Function", "Properties": {"Runtime": "python3.12", "Handler": "index.handler", "Role": "arn:aws:iam::000000000000:role/nope", "Code": {"ZipFile": "def handler(e,c): pass"}}}})
def p7_function_calls_function():
    fn("p7in", 'def handler(e,c): return e["order"]'); fn("p7out", 'import boto3,json\ndef handler(e,c):\n r=boto3.client("lambda").invoke(FunctionName="p7in",Payload=b"{}")\n return json.loads(r["Payload"].read())["total"]', "lambda:*"); invoke("p7out")
def p8_two_denied():
    table("p8tb"); queue("p8tb")
    fn("p8f", 'import boto3\ndef handler(e,c):\n try: boto3.client("sqs").get_queue_url(QueueName="p8tb")\n except Exception as x: print("no queue", x)\n boto3.client("dynamodb").put_item(TableName="p8tb",Item={"id":{"S":"1"}})'); invoke("p8f")
# an answer that is right, and not what was meant
def r1_get_missing_item():
    d = table("r1tb"); d.put_item(TableName="r1tb", Item={"id": {"S": "o-1"}}); d.get_item(TableName="r1tb", Key={"id": {"S": "0-1"}})["Item"]
def r2_number_as_text():
    d = table("r2tb"); d.put_item(TableName="r2tb", Item={"id": {"S": "1"}, "n": {"N": "5"}}); assert d.scan(TableName="r2tb", FilterExpression="n = :n", ExpressionAttributeValues={":n": {"S": "5"}})["Count"] == 1
def r3_one_page():
    d = table("r3tb"); [d.put_item(TableName="r3tb", Item={"id": {"S": str(i)}, "p": {"S": "x" * 300000}}) for i in range(6)]
    n = len(d.scan(TableName="r3tb")["Items"]); assert n == 6, n
def r4_delay(): q = queue("r4", DelaySeconds="30"); c("sqs").send_message(QueueUrl=q, MessageBody="1"); got(q)
def r5_in_flight(): q = queue("r5"); c("sqs").send_message(QueueUrl=q, MessageBody="1"); got(q); got(q)
def r6_batch_item_failures():
    table("r6tb"); q = queue("r6tb"); fn("r6f", 'def handler(e,c): return {"batchItemFailures":[{"itemIdentifier":r["messageId"]} for r in e["Records"]]}', "sqs:*"); mapping(ARN % ("sqs", "r6tb"), "r6f"); c("sqs").send_message(QueueUrl=q, MessageBody="1"); items("r6tb")
def r7_mapping_disabled():
    table("r7tb"); q = queue("r7tb"); fn("r7f", writes("r7tb"), "sqs:*", "dynamodb:*"); mapping(ARN % ("sqs", "r7tb"), "r7f", Enabled=False); c("sqs").send_message(QueueUrl=q, MessageBody="1"); items("r7tb")
def r8_other_s3_event():
    table("r8tb"); fn("r8f", writes("r8tb"), "dynamodb:*"); notify("r8b", "r8f"); c("s3").put_object(Bucket="r8b", Key="a", Body=b""); items("r8tb"); c("dynamodb").delete_item(TableName="r8tb", Key={"id": {"S": "1"}}); c("s3").delete_object(Bucket="r8b", Key="a"); items("r8tb")
def taken(q):
    """Wait for the trigger to have the message, however slow the machine."""
    for _ in range(60):
        time.sleep(0.5)
        a = c("sqs").get_queue_attributes(QueueUrl=q, AttributeNames=["ApproximateNumberOfMessages"])
        if a["Attributes"]["ApproximateNumberOfMessages"] == "0":
            return


def r9_queue_taken_by_trigger():
    q = queue("r9"); fn("r9f", "def handler(e,c): pass", "sqs:*"); mapping(ARN % ("sqs", "r9"), "r9f"); c("sqs").send_message(QueueUrl=q, MessageBody="1"); taken(q); got(q)
def r10_no_rule_matches_kind():
    q = queue("r10"); rule("r10", ARN % ("sqs", "r10"), {"source": ["shop"], "detail-type": ["OrderPlaced"]}); c("events").put_events(Entries=[{"Source": "shop", "DetailType": "order placed", "Detail": "{}"}]); got(q)
def r11_query_wrong_region_empty():
    d = c("s3"); d.create_bucket(Bucket="r11b"); d.put_object(Bucket="r11b", Key="Orders/1", Body=b"x"); assert d.list_objects_v2(Bucket="r11b", Prefix="orders/")["KeyCount"] == 1
def r12_other_item_written():
    table("r12"); fn("r12f", 'import boto3\ndef handler(e,c): boto3.client("dynamodb").put_item(TableName="r12",Item={"id":{"S":"order#1"}})', "dynamodb:*"); invoke("r12f"); c("dynamodb").get_item(TableName="r12", Key={"id": {"S": "1"}})["Item"]

def t8_shared_fixture():
    pyt("""
@pytest.fixture(scope="module")
def shop(): typo()
def test_a(shop): pass
def test_b(shop): pass
def test_c(): pass
""")


def t9_all_pass_then_script_fails():
    try:
        pyt("""
def test_refused():
    with pytest.raises(ClientError): typo()
def test_b(): queue("t9")
""")
    except SystemExit as e:
        assert e.code == 0
    c("ssm").get_parameter(Name="/shop/key")


def t10_same_reason_twice():
    pyt("""
def test_a(): typo()
def test_b(): typo()
""")


THREE = """
import unittest
class T(unittest.TestCase):
    def test_a(self): typo()
    def test_b(self):
        with self.assertRaises(ClientError): typo()
    def test_c(self): print("hello"); c("ssm").get_parameter(Name="/shop/key")
"""


def t11_verbose():
    pyt(THREE, "pytest", "-v", "--tb=short")


def t12_no_tracebacks():
    pyt(THREE, "pytest", "-q", "--tb=no")


SHOP = """
def test_a(): typo()
def test_b():
    q, t = queue("uq"), topic("ut"); subscribe(t, "sqs", ARN % ("sqs", "uq"), FilterPolicy='{"kind":["order"]}')
    c("sns").publish(TopicArn=t, Message="x"); got(q)
def test_c(): c("ssm").get_parameter(Name="/shop/key")
def test_d():
    with pytest.raises(ClientError): c("sqs").get_queue_url(QueueName="nope")
"""


def u1_side_by_side():
    pyt(SHOP, "pytest", "-n", "2")


def u2_coverage():
    pyt(SHOP, "pytest", "--cov=.")


def u3_sugar():
    pyt(SHOP, "pytest", "-p", "pytest_sugar", "--force-sugar")


def t13_unittest_verbose():
    pyt(THREE, "unittest", "-v")


def quick():
    """Sixty tests that take no time, each with one call that says whose it is."""
    pyt("""
ssm = c("ssm")
@pytest.mark.parametrize("n", range(60))
def test_one(n):
    ssm.put_parameter(Name=f"/quick/{n}", Value="1", Type="String"); assert n % 2
""", "pytest", "--tb=short")


def crash_later():
    """A function of a role that is not there dies on its own, after it was asked to run."""
    import io, zipfile
    with (files := zipfile.ZipFile(packed := io.BytesIO(), "w")):
        files.writestr("index.py", "def handler(event, context):\n    return event['price']\n")
    lam = c("lambda")
    lam.create_function(FunctionName="late", Runtime="python3.12", Handler="index.handler", Role="arn:aws:iam::000000000000:role/nobody", Code={"ZipFile": packed.getvalue()})
    lam.get_waiter("function_active_v2").wait(FunctionName="late")
    lam.invoke(FunctionName="late", InvocationType="Event", Payload=b"{}")
    time.sleep(5)
    sys.exit("no total was written")


def rounds():
    """A runner that watches: the first round fails, and the second passes."""
    say = lambda s: print(s, flush=True)
    say("\n RUN  v5.1.2 /shop\n")
    try: typo()
    except ClientError as e: say(f" FAIL  shop.test.ts > saves an order\n{type(e).__name__}: {e}\n")
    say(" Test Files  1 failed (1)\n      Tests  1 failed (1)\n\n FAIL  Tests failed. Watching for file changes...")
    time.sleep(1)
    say("\n RERUN  shop.test.ts x1\n"); queue("rounds")
    say(" Test Files  1 passed (1)\n      Tests  1 passed (1)\n\n PASS  Waiting for file changes...")
    time.sleep(1)
    sys.exit(130)


if __name__ == "__main__":
    globals()[sys.argv[1]]()
