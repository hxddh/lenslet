# Lenslet 34.0.0

`lenslet run` from any terminal is now as good as Lenslet's own, and what 33
broke works again. Nothing new to learn.

## `lenslet run`
- **Its calls are its own**, whatever keys your code sets: tests that sign as
  `test`, and several commands at once, are each explained. 33 said that no AWS
  call explained them.
- **It behaves as the command does**: live output and color in a terminal,
  Ctrl+C left to the command to answer, its exit status (137 when it is killed),
  and no wait for what it leaves running. A run whose command was killed is no
  longer "Running" for ever.
- **Your Region is kept.** Your own AWS credentials, profile and per-service
  endpoints are not, as in Lenslet's terminal: no call leaves for AWS.
- Typed in Lenslet's own terminal, it is one run, not two.

## Permissions
- **`lenslet policy --diff`** compares your policy with the very resources your
  code named: `bucket/uploads/*` is no longer both missing and unused when
  uploads are all it touches. It says which statements it does not compare
  (`Condition`, `NotAction`, `NotResource`), and when a file is no policy.
- **`--by-role`** lists what a function did under the function's role.

## Works again
- **Large uploads**: an object over 64 MB in one request.
- **Copy as curl**: what is copied is the call. 33 took out the signature, which
  names the service and the Region.
- **The line that failed**, when your code is beside the folder the tests run in
  (`cd tests && pytest`).
- **`lenslet` in a shell or a `.env` that outlives the window**: the variables
  Lenslet copies hold no token, and an old one is not used.
- **A queue's URL** in `lenslet diagnosis` is one your code can use.
- **`lenslet resources`** has what was made a moment ago, and
  `lenslet calls | head` ends quietly.

AWS Emulator 1.0.1633: refusals of S3, DynamoDB, SQS and Cognito closer to
AWS's own, and queue URLs at the address they were asked at.

# Lenslet 33.0.0

Run your code from any terminal or coding agent with the same isolated diagnosis
as the window, expose Lenslet's ground truth directly over MCP, diff least-privilege
IAM policies against what you already ship, and harden security, diagnosis, and
stability across the entire stack.

## Run from anywhere & MCP for coding agents
- **`lenslet run [--json] -- <cmd> [args…]`**: Runs any command against the
  running Lenslet window with an isolated run ID and access key, streams output
  live, and prints a concise root-cause diagnosis on failure (or JSON with
  `--json`).
- **`lenslet mcp`**: Zero-dependency stdio Model Context Protocol server
  exposing six read-only truth tools (`lenslet_status`, `lenslet_diagnosis`,
  `lenslet_calls`, `lenslet_call`, `lenslet_policy`, `lenslet_resources`).
- **Live resource state in inspection & diagnosis**: `GET /_lenslet/v1/resource`
  fetches live emulator attributes and rows for any resource, and
  `/_lenslet/v1/diagnosis` enriches failures with the root call's live resource
  state.

## Production-ready IAM delivery
- **`lenslet policy --diff <existing.json>`**: Deny-aware comparison against an
  existing IAM policy document showing missing permissions (including explicit
  `Deny` overrides) and unused `Allow` entries.
- **`lenslet policy --by-role`**: Splits compiled least-privilege policies by
  assumed role, Lambda execution role, and caller.
- **IAM accuracy**: Covers `s3:ListAllMyBuckets`, `s3:HeadObject`,
  `dynamodb:BatchGetItem`/`BatchWriteItem`/`TransactGetItems`/`TransactWriteItems`
  multi-table permissions, `sts:AssumeRole` resource ARN, `sqs:SendMessageBatch`/
  `DeleteMessageBatch` target resolution, explicit `Deny` checks on role
  policies, and accurate `iam:PassRole` targets.

## Security & stability hardening
- **Local inspection authentication**: `/_lenslet/v1/*` now requires a per-launch
  128-bit Bearer token stored in owner-only (`0600`) window files and exported
  as `LENSLET_TOKEN` (auto-loaded by the CLI and MCP server).
- **Strict loopback & request bounds**: Tightened `Host` validation against DNS
  rebinding bypasses, enforced body size limits (HTTP 413), bounded wire
  decoders, and fixed `curl`/`boto3`/CLI code-generation escaping & sensitive
  header redaction.
- **Diagnosis, watchers & observer fixes**: Fixed HTTP API v2 `BadAnswer` false
  positives, Step Functions `Parallel`/`Map` failed-state tracing, sync Lambda
  `printed_failure` false flips, cross-run `ConditionalCheckFailedException`
  misattribution, FIFO/SNS observer lock-release ordering, EventBridge `$or`
  pseudo-path noise, API Gateway duplicate `GetFunctionConfiguration` calls, and
  S3 notification `withheld` merging.
- **Lifecycle, UI & packaging**: Clean shutdown of HTTP listener and stale
  window files, decoupled call-list refresh from resource polling ticks, capped
  file reads and failure maps, and hardened Linux/macOS packaging scripts.

# Lenslet 32.0.0

AWS refuses a request in few words: "The conditional request failed", "The
provided key element does not match the schema". Lenslet now says what is wrong
with it.

## Refused, and why
The request is held against what your calls made: the table, the item, the
queue.
- **Keys**: "The key of orders is id. The call gave orderId." Also half a key,
  a key of another type, an empty one, the key a batch has twice.
- **Conditions**: "The condition version = 2 was not met. version was 3." An
  item that is there already, or is not there. In a transaction, which part.
- **Expressions**: a reserved word and how to write it, a value or a name that
  is not given, a query without its key and the index that goes by it, a sum on
  text or on nothing.
- **Queues, buckets, functions and the rest**: a FIFO queue's MessageGroupId, a
  queue that is there with other settings, a bucket's name or Region, a handler
  that is not in the package, a role Lambda may not use, a secret waiting to be
  deleted, a state that is not in the state machine.

Where your calls do not settle it, AWS's own words are the title. They were
"Call failed" before.

## Your mistake, or the emulator's
Lenslet blamed AWS Emulator for some of these: an error code as common as
`ValidationException` was enough. It now does so only where the emulator
answers that it cannot do what was asked.

## Java, Ruby and PHP
The line of your code a failure came from is shown for them too, as it was for
Python, JavaScript and Go. An error printed by its message alone, as
`console.error(error.message)` does, is known as the call's, and so is PHP's.

## Fixed
- What your code wrote in the moment between asking for a rewind and its start
  could be missing from the account it got.

## Underneath
- AWS Emulator 1.0.1534.

# Lenslet 31.0.0

A search that finds nothing is no error, so nothing says why. Lenslet now does.

## Found nothing, and why
When a command fails after a read that came back empty, or without all it was
asked for, the run says what may be why:
- **DynamoDB**: what the condition asks for and what the items have there
  (`pk = "USER#1"`, written as `"user#1"`), an attribute they do not have or
  that goes by a name like it, a number compared with text, an item that is not
  in the index, an attribute the index leaves out, a key a batch did not find,
  a limit that counted before the filter.
- **S3**: no key begins with the prefix (`/2026/`), and the keys that are there.
- **Kinesis and triggers**: a stream read from its end, or a trigger made after
  the write it was to pass on.
- **Systems Manager and logs**: parameters further down the path, a name
  `GetParameters` left out, a filter in other capitals.

Where the calls do not settle it, Lenslet says nothing.

## Told better
- A function behind API Gateway that ran, but returned what API Gateway cannot
  use: Lenslet said the request never reached it. It now says what is wrong
  with the answer.
- An object an S3 event names by an encoded key (`my+cat.jpg`): Lenslet says
  the object is there, and to decode the key.
- A command that went to AWS itself instead of Lenslet: the run says so.
  Version 1 of the AWS CLI does this for SQS, RDS and EMR, whatever endpoint is
  set; AWS refuses it, as the terminal's keys are not real ones.
- `lenslet diagnosis` says who deleted what is missing, as the window does.

## Underneath
- Native Shell 0.12.0: a name cut short shows whole under the pointer, and
  programs in the terminal can use the mouse (Shift selects text). On Linux the
  window opens at the size you left it.
- macOS: the window's ground is a plain color. Its see-through material was
  drawn again on every frame.
- AWS Emulator 1.0.1523.

# Lenslet 30.0.0

Nothing new to learn: what was there is right more often, and reads better.

## Put right
- **An upload of nothing no longer holds up the next one.** With boto3, an
  empty object (an empty `__init__.py`, a folder's marker) made the next upload
  on its connection wait for a minute and time out.
- **Several tests failed, and none of their errors names a call**: Lenslet said
  “no AWS call explains it” even where a function they set off was not allowed
  to write. It now shows what went wrong inside AWS as what may be why. This is
  so for pytest-sugar, `pytest -n`, Node, Jest, Vitest, Mocha and Go, whose
  tests are told apart by what they print; plain pytest and unittest were right
  before. `lenslet diagnosis` says the same.
- **A resource's page no longer stays at “Reading…”.** Every other one opened
  did.

## Reads better
- **Resources**: each fact is said once. Settings read as people say them
  (4 days, 1 MB, on demand), tables use the room there is, a queue's address is
  the one your code is given, and a role's page begins with what it may do.
- **Time**: “<1 ms” rather than “0 ms”, “1 min 11 s” rather than “70.58 s”, and
  round times under the time line.
- **A failure is explained in one place**: the details beside the list no
  longer repeat the card's reason and its button.
- The list of resources has headings only where they help, and the welcome
  page fits its window.
- The language you choose is remembered.

## Underneath
- AWS Emulator 1.0.1502: DynamoDB, Firehose, CloudWatch alarms, EventBridge and
  Systems Manager are closer to AWS.

# Lenslet 29.0.0

A command that hangs prints no error. Lenslet now says what it waits for, and
why that does not come.

## A command that does not end
- **When it asks the same thing over and over and is answered the same, the
  run says so, and why**: a table's name with a typo behind a swallowed error,
  an item that goes by another key, a message still hidden or filtered out, a
  function that failed before it wrote the result.
- **New reasons for an empty queue**: what was published went to a topic
  nothing is subscribed to, or was sent to a queue with a name like it.
- It is said while the command runs, and stays after Ctrl+C. Waiting is not
  shown as a failure, and nothing is said of a worker that only has nothing to
  do.
- A command that kept trying and then gave up with an error of its own is
  told what it kept failing at.
- `lenslet diagnosis` says the same, and no longer “No failures” of a command
  that still runs.

## Said right
- **A table in another Region**: “orders is not in eu-west-1. It is in
  us-east-1”. It used to ask “Did you mean orders?”.
- **A table that was only just created** is not ready yet. It used to read “not
  in this account”.
- **Ruby**: the call an error names is the reason, no longer only a possible
  one. **Ruby, Java and .NET**: a mistake of the code's own (a nil, a null) is
  no longer put down to a call that failed before it and was handled.

## Underneath
- **AWS Emulator v1.0.1425** (it was v1.0.1414).

# Lenslet 28.0.0

You put the code right, run it again, and it still fails: of what the last try
left in the account. Lenslet now says so, and takes you past it.

## What the last try left
- **Which command left it, and when**: a table, role, secret, queue,
  parameter or trigger that is there already; a bucket that is not empty; an
  item a condition fails on; an old message, item or object among those just
  read; an old rule that delivers everything twice.
- **A function that still runs the code it was given before**, or a role with
  its old permissions: said beside the reason, when this run did not update
  them.
- **One click goes back to before that command and runs yours again.** When
  other commands ran since, it asks first: what they changed goes too.
- What another command set up and went well is not taken for a leftover to
  undo.
- `lenslet diagnosis` says the same.

## A new mark
- Your code and AWS, two circles, and the lens where they meet: the app icon
  and the window.

## Underneath
- **AWS Emulator v1.0.1414** (it was v1.0.1399).
- After a rewind, a read that found nothing could say that nothing had been
  written there, when an earlier command had. It no longer does.

## Downloads
- macOS is for Apple silicon only from this version on; Linux is for x86_64
  and aarch64. The macOS app is not notarized by Apple: the first time, go to
  System Settings → Privacy & Security and choose Open Anyway.

# Lenslet 27.0.0

What Lenslet says is of the code as it is now. While you edit and run, an old
failure no longer stands beside a green terminal.

## While you edit
- **`vitest` and `jest --watch` run the tests again as you save: each round is
  now a run of its own.** Lenslet says how the last one went, and what it fixed
  or broke since the one before. It used to go on showing the first round's
  failures, and to mix the calls of all of them.
- **A server that stays up shows each reason its requests failed for**, not
  only the last. One that went through since is left out.

## A function's own error
- **What a Lambda function died of is named in full** (`KeyError: 'price'`,
  not `'price'`), for functions in Python and Node.js, with the line of its
  code.
- **Press the line to read the file of your project** the function was made
  from. Where that file is not found for sure, the line is only shown.
- After `cd api; pytest`, the lines of your code open: they are looked for in
  the folder the command went to.

## Underneath
- **AWS Emulator v1.0.1399** (it was v1.0.823), with about 2,000 fixes in the
  services Lenslet serves: fewer failures that are the emulator's and not your
  code's. Its list of known gaps is up to date too.
- Native Shell 0.11.1.
- Four libraries with published security advisories are updated.

# Lenslet 26.0.0

Each failure: why, at which line, and whether it is fixed. 25.0.0 explained
each failed test of pytest and unittest as they usually run. This version does
so for the other ways tests are run, shows the line of your code, and tells
what became of each failure when you run again.

## Why
- **Each failed test has its own reason under Jest, Vitest, Mocha, `node:test`
  and `go test`**, and under pytest however it is run: side by side (`-n`),
  with coverage (`--cov`), with pytest-sugar.
- Where nothing says when a test ran, it is matched to its calls by its own
  error. A reason that is only likely is shown as a possible cause.

## At which line
- **The line of your code is beside the reason**, for tests and for a script
  or program that ends in an error; the SDK's and other packages' lines are
  passed over.
- **Press it to read the file there**, beside the run.
- `lenslet diagnosis` and its JSON name each failed test's file and line.

## Fixed or not
- **A command run again says which tests are fixed, which are new, and which
  fail for another reason now.** This used to go by the calls that failed: a
  command that passed could read "the same failures as last time", and names
  made up for each run looked like new failures.
- A single test, run alone after the whole suite, is compared too.

## The window
- Built on Native Shell 0.11.0. A resource's table keeps its place when you
  come back to it, and Enter opens the row.
- A file dialog that cannot be shown says why.

# Lenslet 25.0.0

Each failed test, its own reason. A run of tests is many small programs: some
expect an error and pass, one fails for a reason of its own. Lenslet used to
look at them all as one command, and could blame what a test that passed had
meant to happen.

## Tests
- **Each failed test is explained by itself.** Lenslet reads the marks pytest
  and unittest print as each test ends, so it knows which calls each one made.
  Tests that failed for the same reason share one card, with their names on it.
- **What a passing test saw fail is no reason.** A test that checks for a 404
  or a refused write no longer takes the blame for the one after it.
- **A test no AWS call explains is named as such**, so you know to look at its
  own code.
- Where the marks do not add up to the count at the end, or tests run side by
  side (`pytest -n`), the command is explained as a whole, as before.
- `lenslet diagnosis` lists the failed tests and why; its JSON has `tests`.

## Reasons that were wrong or missing
- A failure that later went through is no longer blamed, however often it was
  logged: a retry, a server's request that failed once.
- A condition that did not hold, in a transaction or a single write, is no
  longer called a known gap of the emulator.
- A service the emulator does not have is said to be that, where the SDK only
  shows an answer it could not read.
- A presigned URL that was refused is found from the HTTP error it ended in.
- A function that failed because the function it invoked did leads to that one.

## When nothing failed
A command can fail with every call answered. When there is no other reason,
Lenslet says what it knows of the last read, as a fact and not a verdict:
- the item that is not there, and the keys that were written;
- the message that is still delayed, was received and not deleted, or was
  taken by the queue's trigger;
- a scan, a query or a listing that was only the first page;
- a trigger that is disabled.

# Lenslet 24.0.0

The right reason. Code handles failures all the time: it looks for a bucket
and makes it when there is none, takes a lock that is taken, tests that an
error comes. Lenslet used to blame the first call that failed, handled or
not. Now it blames the one the command ended with, or says it does not know.

## Which failure it was
- **It reads the error your command ended with.** Every SDK names the call in
  it, in the operation or the request's id. The call named is the one the
  card explains, however many failed and were handled before. What a command
  prints is kept in memory while Lenslet runs, and never written to disk.
- **A command that succeeded shows no failure.** No red, no card; the calls
  that failed on the way are in the list, as calls that failed. One stopped
  with Ctrl+C is *Interrupted*, not failed.
- **Your own bug is your own.** When the command ended with a `KeyError` of
  its own, no call is blamed for it.
- **When it cannot tell, it says so:** *The last call that failed is …*, and
  no more than that.
- **The same inside a function.** What it caught and went on from is not why
  it failed.

## Runs that lost their calls
- **Code that sets keys of its own** (`test`/`test` in a test's client, a
  profile) is part of the run. Only a key some other program was just using
  is left out, and the run says so.
- **Functions a DynamoDB or Kinesis stream sets off** hang under the write
  that did it, as a queue's do.
- **What a state machine's functions call** is under them again, so a missing
  permission there has its *Allow and Run Again*.

## API Gateway
- A route's function that does not let API Gateway in was told as an answer
  of your own API. It is now said as it is, and allowing it is one click.
- So is a request no route matches.

## What failed in silence
- **An answer of 200 with failures in it:** entries of `PutEvents`,
  `SendMessageBatch`, `PublishBatch`, `PutRecords`, `DeleteObjects` that were
  not taken, and why.
- **A trigger's filter** that kept a queue's message or a stream's record from
  the function, with the condition that was not met.
- **An event put on another bus** than its rule is on, and a rule that is
  disabled.
- **A message a FIFO queue took for a duplicate,** and by which ID.

# Lenslet 23.0.0

What did not happen, and why. Until now Lenslet explained the calls that
failed. The hardest mistakes make none fail: the message is published, the
test finds the queue empty, and nothing anywhere says why. Now it does.

## What did not arrive
- **Every delivery kept back is there to see,** in the calls, under the one
  that sent it: SNS to a queue or a function, EventBridge to a rule's
  targets, an S3 notification. Lenslet has it, and the reason, from the
  emulator where it decides it; nothing is guessed.
- **It says what did not match.** `detail.total must be a number > 100; it is
  the text "250", not a number.` `The notification takes keys that end with
  .jpg (case matters); this one is cat.JPG.`
- **A policy in the way is one click.** A queue that does not let SNS or
  EventBridge send to it, a function that does not let S3, SNS or EventBridge
  invoke it: *Allow and Run Again*. It stands through Rewind, and gives way
  once your code sets it itself.
- **No false alarms.** Filters are there to keep things out. A command that
  passed is never marked for one, and one that failed is only told of a
  filter when nothing at all came of what was sent.

## Failures that had no explanation
- **A function that caught its own exception:** when the command failed and no
  call did, the run shows the error the function printed.
- **A function a queue set off is part of the run,** under the call that sent
  its message, with its own calls under it. It used to be left out. So are
  the functions a state machine's execution runs.
- **A state machine's failure leads to the function that failed in it,** in
  that function's own words, not a block of JSON.

## Conclusions that were wrong
- A bucket not allowed to invoke a function was told as a function that is
  not there.
- A bucket or table name too short was told as a known gap of the emulator.
  It is AWS's own rule.

# Lenslet 22.0.0

A new window, and conclusions you can lean on. The whole interface is
redrawn around one question, what happened when I ran this, and the engine
under it no longer loses, mixes up or misreads what it is asked to explain.

## A new window
- **A run is one page.** Its command, how it went in one sentence, its calls
  on a strip of time, why it failed, then the calls themselves. The summary,
  the list and the timeline used to be three views to go between; now each
  call carries its place in time on its own row.
- **One button for the fix.** *Allow and Run Again* allows the role (or
  makes the fix), puts the account back as it was before the run and runs
  the command again. It asks first only when later commands would be undone
  too.
- **Anything, in a few letters.** ⌘K (Ctrl+Shift+P on Linux and Windows)
  finds any run, resource or action, and looks for the rest in the calls.
  Clear Calls moved to ⇧⌘K.
- **The details beside it, in one column:** what came back, what the
  function printed, where the call came from, what it sent and got. No tabs.
- **Color that means something.** What went well has none. Red is a failure,
  indigo is something to press, teal is what AWS did by itself. Text keeps a
  contrast of 4.5:1 or more in light and dark.
- **Resources without their services in the way.** Services head the list
  only once it is long; a table, a queue or a bucket opens to what it holds
  and to every call that touched it.
- **Times where you are,** not in UTC.
- **A new icon.**

## Conclusions that were wrong
- **Resources of the same name in two Regions are two.** A table's page, its
  failures, its fixes and its dead-letter queue are of its own Region; a fix
  is made in the Region it was offered for.
- **Your own API's errors are yours.** A 404 from a deployed API is no longer
  a missing AWS resource, and API Gateway refusing a request is told apart
  from your integration answering with an error.
- **A missing object is not a missing bucket,** and a function's own error is
  neither its timeout nor its memory.
- SES v2 calls, DynamoDB batches and transactions, and senders with a display
  name are read for what they are, in the policy too.
- A command whose code sets its own AWS keys no longer reads as having made
  no calls: the run says how many came with other keys.

## An account that is not lost
- **What is written while the account is rebuilt is kept.** Rewind, Open
  Account and Take Back share one switch: calls made meanwhile are in the
  account it ends with.
- **A call its client gave up on is recorded.** A timeout or Ctrl-C drops the
  answer, not what AWS did.
- **REST APIs survive any number of rewinds,** and so do two fixes to one
  function: a longer timeout is no longer lost when its memory is raised.
- Rebuilding follows many ids in one pass, and what the session keeps is
  bounded by bytes as well as by count.

## The command line
- `lenslet` asks the window of the project it is run in, also when that
  window took another port. An unknown `--run` is an error, not every call.
- On macOS, **Install the `lenslet` Command** in the menu puts it on PATH.
- Copy as AWS CLI and boto3 name the Region when it is not the default, and
  write bytes as bytes.

## Under the hood
- Native Shell 0.10.1.

# Lenslet 21.0.0

The same window, now ready for real-world backends end to end: HTTP APIs
and outbound email join the call tree, every active region is followed
automatically with zero extra UI, Lambda out-of-memory gets a one-click
fix, and terminal scripts or coding agents can inspect the live session
from the CLI.

## API Gateway (v1 & v2) and SES
- **API Gateway REST (v1) and HTTP/WebSocket (v2).** Deployed stages run
  in-process behind Lenslet's loopback endpoint
  (`/_aws/execute-api/{api-id}/{stage}/…` and `{api-id}.execute-api.localhost`).
  Unsigned HTTP requests to your local API are recorded as `execute-api`
  with their method, route, and downstream Lambda / DynamoDB calls in one
  call tree; API Gateway v2 `ApiEndpoint` values are localized to plain
  HTTP; minted API, resource, route, integration, and deployment IDs are
  followed through Rewind and saved accounts.
- **SES (v1 & v2) with zero-intrusion sent email peek.** Verified
  identities appear in the sidebar with their sent email counts; opening
  an identity (or **Sent emails**) shows every accepted email (`From`,
  `To`, `Subject`, `Body`, `Age`, `Message ID`) read directly from engine
  state.

## Automatic multi-Region following
- **Zero-UI region discovery.** Single-region sessions in `us-east-1` look
  unchanged. When your code calls any other region (e.g. `ap-northeast-1`,
  `eu-west-1`), Lenslet automatically tracks active regions, refreshes
  regional resources across all of them with a subtle ` (region)` suffix
  on non-default regions, and routes resource inspection, SQS peek,
  DynamoDB item counts, Lambda log watching, Step Functions watching, and
  one-click fixes to the resource's own region.

## Lambda out-of-memory diagnosis and fix
- **One-click `Set memory to … MB`.** Failed Lambda invocations with OOM
  errors or `Runtime.ExitError` near their memory limit now diagnose as
  out of memory and offer a one-click memory increase that stands through
  Rewind and Run Again, retires independently from `Timeout` fixes when
  your code sets `MemorySize`, and provides a copyable boto3 snippet.

## CLI and local read-only inspection
- **Open a project directly:** `lenslet /path/to/project` launches the
  window in that folder.
- **Read-only CLI & loopback API (`/_lenslet/v1/…`):** `lenslet status`,
  `lenslet diagnosis`, `lenslet calls [--failed] [--service S] [--region R]`,
  `lenslet call <SEQ>`, `lenslet policy`, and `lenslet resources` (all
  supporting `--json`) let scripts and coding agents read the exact same
  causal chain, Lambda logs, and least-privilege IAM policy as the GUI.
  Cross-origin browser requests and non-GET methods are rejected, and
  inspection requests are never recorded as AWS calls.

## Under the hood
- Patched `aws-emulator`'s `build-support` crate to only emit
  `cargo::rerun-if-changed` for existing test paths, avoiding unnecessary
  recompiles of 40+ emulator services on incremental builds.
- New end-to-end test (`v21`) covering API Gateway v1/v2, SES sent email
  peek, multi-Region DynamoDB, and `/_lenslet/v1/…`.

# Lenslet 20.0.1

Sharpening 20.0.0: faster snapshots, exact local fix retirement,
side-effect-free inspection, live charts and timeline, and safer terminal
and shell integration.

## Rebuilds and local fixes
- **O(1) snapshots.** Standing overrides are cached instead of re-parsed on
  every snapshot, and non-IAM requests are skipped before body decoding so
  large S3 uploads are never re-decompressed or mistaken for IAM calls.
- **Exact retirement.** Local fixes retire from structured JSON, CBOR and
  form fields rather than raw text scans; `CreateFunction`, `CreateTable`
  and `CreateQueue` only retire a fix when the created value already
  satisfies it, and live background re-application stops immediately if
  your code changes that setting or the account resets.
- **IAM policy accuracy.** Concrete local ARNs
  (`arn:aws:...:us-east-1:000000000000:...`) now match Footprint's `*:*`
  ARNs, statements with a non-empty `Condition` are not treated as
  unconditional allows, IAM policy listings paginate through `Marker`,
  deleted grants never resurrect on rewind, and standing grants rewrite
  made-up IDs (such as Cognito user pool IDs) during rebuilds.

## Resource inspection and copy
- **Zero-side-effect DynamoDB counts.** The sidebar reads table item counts
  directly from engine state instead of calling `Scan(Select=COUNT)`, so
  browsing never consumes provisioned RCU or pollutes CloudWatch metrics.
- **Pagination and lossless IDs.** DynamoDB Streams, CloudWatch
  `ListMetrics` / `DescribeAlarms`, and Lambda `FilterLogEvents` paginate;
  CloudWatch metric IDs handle `/` and `=` losslessly without leaking
  internal encodings; SQS peek filters by region, reports truncation, and
  caps previewed bodies safely at 16 KiB.
- **Double-click to preview.** Double-clicking an SQS message, DynamoDB
  item, or CloudWatch Logs row opens its full text (pretty-printed when
  JSON) in the existing preview area.
- **Lambda logs and Copy as.** Plain-text `Status: success` and Python
  `logging.error` lines are no longer marked as failed invocations, missing
  `REPORT` lines stop at the next `START RequestId:`, and `DryRun`
  invocations are skipped. Copy as CLI/boto3 only coerces CloudWatch
  `MetricData` values to numbers, and `curl` uses `--data-raw` when a body
  starts with `@`.

## Live UI, charts, timeline and terminal
- **Live reactivity.** Resource charts, DynamoDB stream rows, Active local
  fixes (including Copy Code snippets), and resource call history now
  update in place on refreshes and language switches.
- **Charts and timeline.** Lambda's timeout red line sits at its true scale
  height, wide CloudWatch sparklines downsample cleanly, timeline rows key
  by `seq` instead of recreating on every tick, chains beyond 400 calls no
  longer dim all visible rows, and Run time no longer double-counts async
  work that finished before the command exited.
- **Responsiveness and safety.** Opening saved accounts and exporting
  sessions run off the UI thread, system menus follow the startup locale,
  secondary windows keep a subtle indicator under Local AWS, terminal
  re-attach cannot stick waiting, and `Run Again` strips bracketed-paste
  escapes and control characters before pasting.

# Lenslet 20.0.0

The same lens, sharper: what Lenslet rebuilds is the account your code
made, every service it serves is read end to end, its own changes say
they are its own and step aside when your code takes over, and where a run
spent its time is drawn, not tallied.

## Rebuilds that hold
- **Ids two hops on.** A rewind or an opened account carries every id the
  engine made up again through what named it later: a KMS key named in a
  bucket's encryption and in an object's `x-amz-server-side-encryption`
  headers, a user pool client's `ClientId` in a sign-up, a table's
  `LatestStreamArn`. The history kept after a rebuild names the new ids, so
  a second rewind holds as well as the first.
- **Encodings.** Ids are found in the request as decoded (gzip, chunked,
  CBOR), and a queue created over Smithy RPCv2 CBOR is known by its name.
- A resource your code deleted is no longer one Lenslet's fixes wait for.

## Every service, end to end
- KMS `Sign` and `Verify` are reads, not changes. Cognito's own URLs (a
  pool's `jwks_uri`, its endpoints) name Lenslet, and an unsigned sign-up is
  known as Cognito's. CloudWatch alarms and DynamoDB Streams have their
  targets and ARNs; Copy as boto3 writes CloudWatch's numbers as numbers.
  The known differences index covers every service Lenslet serves.

## Lenslet's fixes, in the open
- **Active local fixes.** The run's summary lists what Lenslet changed that
  stands (an allowed role, a timeout, a billing mode, a visibility timeout),
  each with **Copy Code** (the policy, or the boto3 call, that makes it
  yours) and **Take Back** (the account built again without it).
- **Your code wins.** When your code sets the same setting itself, or gives
  a role a policy of its own (inline or customer managed, never AWS's
  managed ones) that allows what Lenslet's grant did, Lenslet's change
  retires and says so. A fix made again after a resource is created again
  never undoes what your code set meanwhile.
- A fix shows at once, and the same fix made twice is kept once.

## Where the time went
- **Timeline**: the calls in the order they arrived, under a ruler, with
  depth guides; a failed run's chain drawn over the rest; colors for ok,
  AWS's own calls, failed and unsupported; a function's cold start ahead of
  its run, and a tick where an SDK retried. It follows the list live.
- **Run time** in three: the command itself, the AWS calls it waited on, and
  AWS still at work after them. **Services** as a strip: each one's calls,
  its median as a bar and its p95 and slowest past it; click to list them.
- Each run in the sidebar has a bar of how long it took beside the others.

## On a resource's page
- **CloudWatch**: each set of dimensions is a metric of its own, read with
  them; a minute-by-minute sparkline with min, average, max and latest;
  an alarm's metric with the line it fires at; composite alarms listed.
- **Lambda**: its recent runs against its timeout, cold starts lighter, and
  its memory headroom (not measured on macOS, and said so).
- **SQS**: where its messages are (visible, in flight, delayed), and the
  messages themselves, read where the engine keeps them: looking receives
  nothing, hides nothing and counts nothing.
- **DynamoDB**: the capacity it used in the last hour, and its stream's
  latest records.

## Terminal and account safety
- **fish** never erases a universal variable (`set -Ux`) any more: only
  globals are cleared, a universal token is exported empty and a service's
  own endpoint pointed at Lenslet, in that shell alone. With
  `fish_private_mode` on, a command is kept out of history when run again.
- **Run Again** types the line as it was: a leading space (kept out of
  history) and several lines, pasted whole, once the shell shows its prompt
  (a shell started again for it is waited for). bash weighs the line that
  ended the shell on the way out.
- **The kept account is per project**, by the folder Lenslet was started
  in; from the home folder it is where it always was. It is written as the
  window closes, never emptied when the history grew too large to keep, and
  Save Account and Export Session write whole files only you can read.
- Resource pages, columns and charts in Chinese too.

## Engineering
- macOS CI builds for one target. New end-to-end test (`lens`) for the
  rebuilds, the unsigned sign-up, the peek, dimensioned metrics, alarms,
  stream records and the kept account.

# Lenslet 19.0.0

From showing what happened to saying why, and fixing it: a failed run opens
on the chain down to what started it, what that failure says, and the fix,
which stays through Rewind and Run Again. A timeline of every run. And four
more services, already inside Lenslet, now served.

## Why it failed
- **The chain.** A failed run's summary starts from the call your code made
  and follows what it set off down to the failure at the bottom: `S3
  PutObject → Lambda Invoke resize · ValueError → DynamoDB PutItem images ·
  AccessDeniedException`. Each step opens its call.
- **What the failure says**, by rules over what Lenslet recorded, never a
  guess:
  - a role with no policy that allows the call, or a Deny, a boundary or a
    session policy in the way, or the resource's own policy;
  - something that is not there: which command deleted it, whether it was in
    the account before a rewind, which resources have a name like it;
  - a function that ran out of time, and its timeout;
  - a table that spent its provisioned capacity;
  - a queue whose visibility timeout is shorter than its function's timeout;
  - an operation AWS Emulator does not serve, or is known to answer
    differently from AWS.

## The fix, in one click, that stays
- Beside Allow for role, Lenslet now makes three more fixes: **raise a
  function's timeout**, **bill a table per request**, **lengthen a queue's
  visibility timeout**. In the run's summary and in the inspector.
- **A fix stands through Rewind and Run Again**, as an allowed role does: it
  is kept in the account's history, saved with it, and made again when its
  function, table or queue is created again (what your code changes after
  that wins). Fix, Rewind and Run Again, and the run says it is fixed.

## A timeline
- **List or Timeline** above the calls: each call a bar from when it arrived
  to when it was answered, under what caused it, on one time scale. Click a
  bar to open its call.

## Four more services
- **CloudWatch** (metrics and alarms), **DynamoDB Streams**, **Cognito user
  pools** and **Firehose**. AWS Emulator's code for them was already inside
  Lenslet; now they answer. Your own metrics, alarms, user pools (with their
  users) and delivery streams are in the sidebar, and a table's page shows
  the capacity it consumed in the last hour, from CloudWatch.

## Easier
- Opened in a project, the welcome page offers its test command, from the
  files that declare it (`pytest`, `npm test`/`yarn test`/`pnpm test`,
  `make test`, `go test ./...`, `cargo test`, `mvn test`, Gradle).

## Under the hood
- **AWS Emulator** is at its latest, with fixes in Lambda, DynamoDB
  (PartiQL), Secrets Manager (resource policies) and SSM.
- A Cognito user pool's made-up id is followed through rebuilds.
- Every Rust dependency is at its latest release.

## Known limits
- On macOS a function's memory is not measured, so its memory size is not
  enforced or shown; its timeout is.

# Lenslet 18.3.0

Open a resource and see how it is doing; a failure that comes after its run
ended is told, not only counted; and the account kept for next time is kept
safely.

## How a resource is doing
- A resource's page now opens on how it is doing, from the calls that
  touched it: calls, failures and the last one (click to open it),
  throttled writes.
- A function's page adds what its runs spent: runs, p95 duration, cold
  starts, memory used of memory size.
- A queue's page says where its failed messages go, which queues send
  theirs to it, and which functions take its messages, each a link.

## A late failure is told
- A function a notification invoked, a Step Functions execution: they can
  fail after the command that set them off has ended. Lenslet now says so
  ("After `pytest` ended: Lambda Invoke · ValueError"), with a way to the
  call, instead of only turning the run red.

## The account kept for next time, kept safely
- **Offered again.** A launch that changed nothing no longer loses the
  account from the time before: it is still offered.
- **Readable by you only.** The file holds what your calls sent (a secret's
  value, a parameter): it is now written for its owner only.
- **Light on a large account.** It is written at most every ten times as
  long as writing it took, so a large account is not rewritten every few
  seconds while your code runs.
- **One window keeps it.** With two Lenslet windows open, the first keeps
  its account for next time and the second says it does not.

## Under the hood
- **AWS Emulator** is at its latest, with fixes in S3 (conditional
  headers, metadata configuration), Lambda (layer versions), Step
  Functions, Kinesis and SSM.
- Every Rust dependency is at its latest release.

## Known limits
- On macOS a function's memory is not measured, so its memory size is not
  enforced or shown; its timeout is.

# Lenslet 18.2.0

Many failures, read at a glance; where an asynchronous failure ends up; and
the account you had, offered back when Lenslet starts.

## Many failures, read at a glance
- **Failures, grouped.** A run's summary groups its failures by what failed
  and how (`DynamoDB PutItem · AccessDeniedException ×8`), most first.
  Click one to list those calls.
- **Since the last run, by name.** The comparison with the last run of the
  same command names what is fixed and what is new, each opening its call.
- **Next Failure** (F8, and Shift+F8 back) steps through the failed calls in
  the list.

## Where an asynchronous failure ends up
- **Dead-letter queues.** Lenslet knows which queues are other queues'
  dead-letter queues. A run's summary says how many messages went to one
  since it started (a function that kept failing on them), and opens it.
- **The fix is on the role?** For a call an explicit Deny, a permissions
  boundary or a session policy kept from a role, the inspector opens the
  role.

## The account you had
- Lenslet keeps the account in a file of its own, a few seconds after each
  change. The next time it starts, the welcome page offers **Open the
  account from last time**, and so does File → Open Last Account. It is
  never opened unasked; a new empty account keeps nothing.

## Under the hood
- **AWS Emulator** is at its latest, with fixes in Step Functions (nested
  activity tasks, Map concurrency), DynamoDB, Lambda and SSM.
- A running Step Functions execution is looked at less often the longer it
  runs (at most every 5 seconds), not every second.
- Releases build each macOS architecture on its own runner at the same
  time.
- The retries a run's summary counts are now tested end to end: a table
  provisioned for one write a second, written to as fast as boto3 can.
- Every Rust dependency is at its latest release.

## Known limits
- On macOS a function's memory is not measured, so its memory size is not
  enforced or shown; its timeout is.

# Lenslet 18.1.0

What CloudWatch and X-Ray would tell you about a run, in its summary; the
loop after a fix in one click; and fish.

## How a run spent its time
- **Time.** How long the run took and how much of it was spent waiting on
  AWS calls, its three slowest calls, and the longest AWS took to act on
  something the run did (an upload to the function its notification
  invoked). Click any of them to open the call.
- **Services.** Each service the run called: calls, failures, p95. Click
  one to list its calls.
- **Retries.** How many retries the SDKs made, how many calls came through
  in the end, and how many answers said slow down. Click to list every
  attempt of those calls (a new Retried filter, also in the View menu).
- **Functions.** What a function's runs spent, from Lambda's own `REPORT`
  line: duration and billed duration, cold starts, memory used of memory
  size. The run's summary adds them up and warns when a run came near its
  timeout or its memory. The inspector shows each invocation's figures,
  and a call AWS made shows how long after its cause it began.

## The loop, closed
- **A Step Functions execution that fails is a failed call.**
  `StartExecution` is answered before the execution runs; Lenslet follows
  it to the end and marks the call failed with the state it failed in and
  why. (`StartSyncExecution` says so at once.)
- **Rewind and Run Again**, one action: after a fix, back to before the run
  and run the command again. In the run's summary, its menu and the main
  menu.
- **A resource's own policy in the way?** The inspector offers the
  statement that policy needs for the caller, ready to paste. Lenslet does
  not change the policy for you.
- **Run comparisons stay true.** The list keeps the latest 20,000 calls;
  a run whose first calls were let go now says so, and is not compared,
  where it used to show failures it had lost as fixed.

## Easier
- **fish marks its commands** as bash and zsh do: its commands become runs.
  A shell that does not is named in the terminal, with where its calls go.

## Under the hood
- **AWS Emulator** is at its latest, with fixes in DynamoDB (parallel
  scans), Lambda (the Python runtime's bundled SDK), SQS and CloudWatch
  Logs, and its list of what it does not do yet, which Lenslet quotes for a
  failed call, is current.
- Function runs are read once a second per function, for all of its runs
  together, not once per run: hundreds of notifications no longer load the
  emulator.
- Every Rust dependency is at its latest release; CI runs Python 3.14.

## Known limits
- On macOS a function's memory is not measured, so its memory size is not
  enforced or shown; its timeout is.

# Lenslet 18.0.0

The same loop (run your code, see what happened, fix it, go back, run it
again), with no step left to guess: every failure has its reason, every
rebuild is exact, and the loop does not keep you waiting. And a new mark.

## Every failure has its reason
- **A function that failed is a failed call.** Lambda answers a crashed
  function 200 and says so in a header; Lenslet counted it a success. Now
  the call fails with the function's own error (`ValueError: boom`) and
  where it was raised, and a run's first failure is that function.
- **The same for a function a notification invoked.** Its call was
  answered before it ran; Lenslet now follows the run to its end and marks
  the call failed when the run was.
- **What the function printed, with the call.** The inspector shows an
  invocation's log, read by its request id; when there is none, it says
  why (the function's role may not write logs).
- **Which policy denied a call.** Lenslet tells a role that no policy
  allows from a Deny, a session policy, a permissions boundary and the
  resource's own policy, and offers Allow for role only where it lets the
  call through.

## Every rebuild is exact
- **Ids the emulator makes up are all followed.** Beyond multipart
  uploads and receipt handles, any id an answer made up (a KMS key's, an
  SNS subscription's, an event source mapping's, a Step Functions
  execution's) is swapped for the new account's in the calls that name it.
  The known limit is gone; each kind is tested end to end.
- **Another account's background work stays out.** Each call is told by
  the engine that made it: what a replaced account still does is no
  account's, and several engines in one process each keep their own.

## The loop does not keep you waiting
- **Rewind in seconds.** The account is rebuilt at the pace of what the
  calls set off (a delivery, a function's run), not the time you took
  between commands, and the window says how far it is.
- **Run Again says whether the fix worked.** A run's summary compares it
  with the last run of the same command: what is fixed, what is new, what
  still fails.

## Smaller
- Queue URLs and other addresses in Smithy RPCv2 CBOR answers name Lenslet,
  as they do in JSON and XML.

## A new mark
- A call and the call it caused, an L seen through a lens: the app icon,
  and the window. Linux gets a 512 × 512 icon and a scalable one.

## Under the hood
- **AWS Emulator** is at its latest; the macOS patch now sits in its shared
  Python substrate.
- **Native Shell 0.7.2** redraws only what changed, and pans on the GPU:
  long call lists and the terminal draw less.
- base64 0.23 (one copy in the build, not two), hyper 1.13.
- CI on the current GitHub Actions (Node 24), Python 3.13; artifacts are
  checked against their digests before a release is published.
- Replaying moved to its own module; `cargo fmt -p lenslet -p lenslet-core`
  is how to format (README), as `--all` reaches the emulator.

## Known limits
- On macOS a function's memory is not measured, so its memory size is not
  enforced; its timeout is.
