# Lenslet

**A local AWS account in a window.**

Lenslet is a desktop app with AWS inside it. Open it and you have an empty
AWS account on `http://127.0.0.1:4510`: S3, DynamoDB, SQS, SNS, Lambda, IAM,
API Gateway, SES and fourteen more services, emulated in-process by
[AWS Emulator](https://github.com/aws/aws-emulator), and a terminal already
pointed at it. Run your code there, and Lenslet shows what happened, including
inside AWS:

- **Every command is a run.** Each command you run in the terminal (`pytest`,
  `aws s3 cp …`, your script) becomes a run: how it ended, every call it
  made, and the first thing that failed and why. It also shows what the run
  changed, the IAM policy it needed, and how it spent its time: waiting on
  AWS, its slowest calls, each service, the SDKs' retries and throttling,
  and what its functions spent (duration, cold starts, memory). Failures
  are grouped by what failed and how; F8 steps through them.
- **What AWS did because of it.** The calls are a tree. Under the upload sits
  the function its notification invoked, and under the function its own calls
  to DynamoDB, and why one was denied. Deliveries, triggers and your
  functions' code are all there: a function that failed is a failed call,
  with its error, what it printed and what its run spent, whether you
  invoked it or a notification did; so is a state machine's execution that
  failed, with the state it failed in, and so is a message that ended in a
  dead-letter queue. On AWS this takes CloudTrail, X-Ray and CloudWatch
  together.
- **What did not arrive, too.** A topic's message its subscription filtered
  out, a queue's its trigger did, an event that matched no rule or went to
  another bus, an upload whose notification did not
  apply, a queue or a function whose policy keeps the service out: AWS says
  nothing of these. Lenslet puts each under the call that sent it, with the
  condition that was not met and what was there instead.
- **Anything, in a few letters.** ⌘K (Ctrl+Shift+P on Linux and Windows)
  finds any run, resource or action, and looks for the rest in the calls.
- **Why it failed, and the fix.** Code handles failures all the time, so
  Lenslet reads which call the command's own error names. A failed run opens
  on the chain from that call to the failure at the bottom of it (an upload,
  the function it set off, the table write that function was denied) and what
  that failure says: the role is missing a permission, the table was deleted
  by an earlier command, the function ran out of time. A request AWS refused
  for a mistake in it says which: the key the table has and the one that was
  given, the condition that was not met and what was there, the part of the
  transaction. When no call failed
  and the command did, it says what was kept from arriving and why, shows
  the error a function printed and went on from, or says what is known of the
  last read (another key or type, an index without the item, a prefix no
  object begins with, a stream read from its end, a delayed message, only one
  page). In a run of
  tests (pytest, unittest, Jest, Vitest, Mocha, `node:test`, `go test`) each
  failed test has its own reason. Beside it is the line of your code it came
  from: press it to read it there. Run again, and it says which are fixed,
  which are new, and which fail for another reason now; `vitest` and
  `jest --watch` run again by themselves, each round a run of its own. Where
  Lenslet can make the fix (allow the role, let a topic into a queue or a
  bucket into a function, raise the timeout, bill the table per request, lengthen a queue's
  visibility timeout), it is one click, and it stays through Rewind and Run
  Again.
- **Its time, on a line.** A strip at the top of a run shows every call where
  it happened, failures in red: press one to open it. Each call in the list
  has its place on the same scale: what ran side by side and what waited on
  what.
- **Your code or the emulator?** When a call fails because AWS Emulator
  cannot do it yet, by the emulator's own list, Lenslet says so, with a link
  to the issue. Any other refusal is taken for what it says.
- **Fix it, then go back and run it again.** A function denied by its role?
  One click allows the role what it needed (and when a Deny, a boundary or
  the resource's own policy is in the way, Lenslet says which, and gives
  the statement a resource's policy needs). Rewind and Run Again puts the
  account back as it was before the run, in seconds, and runs the command
  again; the run says what changed since it last ran.
- **Stuck? What it waits for.** A command that never ends asks AWS the same
  thing over and over. Lenslet says what, and why it does not come: the
  table's name has a typo and the error was swallowed, the item goes by
  another key, the message was published to a topic nothing is subscribed to.
  It says so while the command runs, and after you stop it. Of a worker with
  nothing to do it says nothing.
- **What the last try left.** The code is right now, and still fails: the
  table is there already, the message is an old one, the function still runs
  the code from before. Lenslet says which command left it and when, and one
  click goes back to before that command and runs yours again.
- **Keep the account.** Lenslet offers the account you had when it starts
  again. Save the account to a file and open it again later,
  or on a teammate's machine: Lenslet builds it again from the calls that
  made it.
- **Every resource, opened.** Buckets, tables, queues, topics, functions, log
  groups, secrets and parameters, with their counts as they change. Open one
  to see how it is doing (its failures, a function's runs, where a queue's
  failed messages go and who takes its messages), what it holds and every
  call that touched it.
- **Every call, in full.** Request and response, headers and bodies, the
  client and its retry attempt, the request ID; copy any call as an AWS CLI
  command, curl or boto3.

![Lenslet](docs/lenslet.png)

## Use it

Open Lenslet and run your code in its terminal (`` Ctrl+` `` shows and hides
it). Opened in a project, the welcome page offers the project's own test
command (`pytest`, `npm test`, `make test`, `go test ./...`). The terminal is your own shell, started in the folder you opened
Lenslet from, with these already set:

```bash
AWS_ENDPOINT_URL=http://127.0.0.1:4510
AWS_REGION=us-east-1
AWS_ACCESS_KEY_ID=lenslet-terminal
AWS_SECRET_ACCESS_KEY=lenslet
```

```bash
aws sqs create-queue --queue-name orders
pytest                # or any program that uses an AWS SDK
```

From any other shell, copy the same variables with **File → Copy
Environment** (or click the account at the foot of the sidebar).

Every SDK that honors `AWS_ENDPOINT_URL` (boto3, the AWS SDKs for
JavaScript, Go, Rust, Java and .NET, and the AWS CLI v2) talks to Lenslet
with no code changes. The AWS CLI v1 sends SQS commands to AWS whatever the
endpoint says; the terminal's placeholder keys keep those away from your
account. If port 4510 is taken, Lenslet takes a free port and shows it; set
`LENSLET_PORT` to choose one.

Runs come from the terminal's shell integration (bash, zsh and fish): Lenslet adds
marks around each command, after your own startup files. A run holds only
the terminal's calls, told by the access key they are signed with (and the
keys AWS hands the terminal's programs, as an assumed role's, and those the
command's code sets itself, unless another program was just using them). What
a command prints is read for the error it ended with; its end is kept in
memory only. Calls from
other shells and programs appear under All activity.

Lenslet keeps the account on disk as it changes, and as the window closes,
so the next launch can open it again (never unasked): the calls that made
it, request bodies included, in a file only you can read. Each project
keeps its own, by the folder Lenslet was started in:
`<data>/projects/<folder>-<hash>/account.json`, where `<data>` is
`~/Library/Application Support/Lenslet` on macOS, `$XDG_DATA_HOME/lenslet`
(or `~/.local/share/lenslet`) on Linux, and `%APPDATA%\Lenslet` on Windows.
Started from the home folder or a launcher, it keeps `<data>/account.json`,
where every account was kept before 20.0. Save Account and Export Session
write their files the same way: whole or not at all, readable by you alone.

Lenslet's own changes (Allow for a role, a raised timeout or memory size, a
table billed per request, a longer visibility timeout) are listed under a
run's **Changes** as **local fixes**, each with the code that makes it
yours and **Take Back**. When your code sets the same thing itself, or gives
the role a policy of its own that allows the same, Lenslet's change retires
and says so.

You can also pass a project directory (`lenslet ./my-app`), run commands
directly against the running window from any shell or coding agent, or connect
an MCP client without opening any extra UI:

```bash
lenslet run -- pytest           # as in Lenslet's own terminal: a run of its own, and why it failed
lenslet mcp                     # the same answers for an MCP client (read-only)
lenslet status                  # active regions, call counts, latest run, active fixes
lenslet diagnosis               # root-cause chain, error, resource state, and Lambda logs (--json)
lenslet calls --failed          # recent AWS calls (--service, --region, --limit, --json)
lenslet call 12                 # full request/response + Lambda logs for call #12
lenslet policy --by-role        # least-privilege IAM policy (whole, --by-role, or --diff <file>)
lenslet resources               # current local AWS inventory
```

Every command is in the menu bar (macOS) or the main menu (☰), with its
shortcut, and on the context menu of what it acts on: Search or Do (⌘K),
Filter Calls (⌘F), Clear Calls (⇧⌘K), New Empty Account (⇧⌘N), Open Account (⌘O), Save Account (⌘S), Copy as
AWS CLI (⇧⌘C), Export Session (⌘E), Save IAM Policy (⇧⌘S). On Linux and
Windows the shortcuts that the terminal's shell needs take Ctrl+Shift
instead (Filter Calls is Ctrl+Shift+F, Save Account Ctrl+Shift+S, and
Search or Do Ctrl+Shift+P), so Ctrl+R, Ctrl+K
and the rest still reach your shell.

## Services

S3, DynamoDB, DynamoDB Streams, SQS, SNS, STS, IAM, KMS, Lambda, API
Gateway (REST v1 and HTTP/WebSocket v2), SES (v1 and v2, with sent-email
peek), Secrets Manager, SSM Parameter Store, EventBridge, CloudWatch
(metrics and alarms), CloudWatch Logs, Step Functions, Kinesis, Firehose
and Cognito user pools.

The account is `000000000000`, defaulting to `us-east-1` and automatically
following any additional regions your code calls. It lives in memory; Lenslet
also keeps it in a file of its own as it changes (readable by you only),
and offers it back (never opens it unasked) the next time it starts. Starting a new empty account
throws it away, unless you save it (File → Save Account). Request signatures are not checked, so any
credentials work.

## Install

Download the build for your system from the
[latest release](https://github.com/hxddh/lenslet/releases/latest): a DMG
for macOS (Apple silicon), a tar.gz for Linux (GTK 4.14 or newer).
The macOS app is not notarized by Apple: the first time, macOS refuses to open
it. Go to System Settings → Privacy & Security and choose Open Anyway.
On macOS, **Lenslet → Install the “lenslet” Command** puts `lenslet` on your PATH
(or run `sh /Applications/Lenslet.app/Contents/Resources/install-cli.sh`).

## Build

```bash
git clone --recurse-submodules --shallow-submodules https://github.com/hxddh/lenslet
cd lenslet
```

Apply Lenslet's patches to the emulator before the first build:

```bash
git -C third_party/aws-emulator apply ../../patches/aws-emulator-observer.patch
# macOS only: its Lambda service reads per-thread memory usage, which only Linux reports
git -C third_party/aws-emulator apply ../../patches/aws-emulator-macos.patch
```

Then build and run it:

```bash
cargo run --release
```

The observer patch lets Lenslet see the calls AWS makes inside the emulator
(a notification invoking a function, the function's own calls) and the
deliveries it decides not to make, and why. On macOS a
function's memory is not measured, so its memory size is not enforced; its
timeout is.

Format Lenslet's own crates with `cargo fmt -p lenslet -p lenslet-core`:
`cargo fmt --all` reaches the emulator's crates too, and rewrites them.

The tests that drive a whole app with boto3 (`chain`, `rewind`, and `v23`,
which runs a script for each common mistake and checks what Lenslet makes of
it) need a Python with boto3:

```bash
LENSLET_PYTHON=python3 cargo test -p lenslet --test chain --test rewind --test v23 -- --ignored
```

The window uses [Native Shell](https://github.com/longbridge/nsh): AppKit on
macOS, GTK 4 on Linux. On Linux, install `libgtk-4-dev` first. The first
build compiles the emulator and takes a while.

## How it works

`crates/app` embeds AWS Emulator's services behind a small HTTP server. Each
request goes to the emulator unchanged and comes back unchanged; on the way,
`crates/core` reads it: which service and operation it is, which IAM
permissions it needs on which resources, and why it failed. The observer
patch reports the calls AWS makes inside the emulator too; Lenslet hangs each
under its cause, on the same task, or through the X-Ray tracing header AWS
carries onto everything a call causes; a function a queue or a stream set off
hangs under the call that sent what it was given. Where SNS, EventBridge, S3,
API Gateway or a trigger passes nothing on, the patch reports that and the
reason from the code that decides it. A function's run is read from its log
group by the invocation's request id. Rewind sends the calls that changed the
account again, in order, to a new engine of its own, each once what the one
before set off is over, with the ids the emulator made up the first time
swapped for the new ones; a saved account is those calls in a file, and
opening it sends them the same way. The build indexes AWS Emulator's
`issues/things-that-do-not-work/` by service and operation for the known
differences a failed call shows. After a call that changes something, Lenslet
asks the emulator for its resources with the services' own List operations,
and opens a resource with their Describe and Get operations. A new empty
account swaps in a new, empty engine. The terminal is a pseudo-terminal
running your shell with the variables above.

## License

Apache-2.0. AWS Emulator is CC0-1.0.
