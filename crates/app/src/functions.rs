//! What a function did in one invocation: what it printed, and how it ended.
//! The emulator logs each run as Lambda does, in the function's log group,
//! from `START RequestId: <id>` to `REPORT RequestId: <id>`; the call that
//! invoked it carries the same request id.
//!
//! A function invoked synchronously says it failed in its answer
//! (`X-Amz-Function-Error`); one invoked asynchronously (an `Event` invoke, a
//! bucket's notification) has been answered 202 before it runs. Lenslet
//! watches those runs' logs to the end and marks the invoking call failed
//! when the run was.
//!
//! Every run ends on its `REPORT`: how long it took, how long it was billed
//! for, how long a cold start spent, and how much of its memory it used.
//! Lenslet reads it for every invocation, as CloudWatch's metrics would.

use std::{collections::HashMap, time::Duration};

use serde_json::{Value, json};

use crate::{
    emulator::Emulator,
    failures::Place,
    resources::Ask,
    session::{Call, Failure, Session},
};

/// One invocation's run, as its log tells it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Run {
    /// What it printed, and the runtime's lines about it, in order.
    pub lines: Vec<String>,
    /// Its `REPORT` line is in: it is over.
    pub ended: bool,
    /// How it failed, if it did.
    pub failure: Option<Failure>,
    /// What its `REPORT` said it spent.
    pub report: Option<Report>,
}

/// What one run spent, from its `REPORT`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    pub duration_ms: f64,
    pub billed_ms: u64,
    /// A cold start: the time its new instance took to start.
    pub init_ms: Option<f64>,
    /// The memory it may use, and the most it used (0 where the emulator
    /// cannot measure it, as on macOS).
    pub memory_mb: u64,
    pub max_memory_mb: u64,
    /// The function's timeout when it ran.
    pub timeout_ms: Option<u64>,
    /// What the function itself printed that speaks of an error, though the
    /// run succeeded: an exception it caught, and carried on.
    pub grumbles: Vec<String>,
}

impl Report {
    /// It came within a fifth of its timeout.
    pub fn near_timeout(&self) -> bool {
        self.timeout_ms
            .is_some_and(|t| t > 0 && self.duration_ms >= t as f64 * 0.8)
    }

    /// It used nine tenths of its memory or more.
    pub fn near_memory(&self) -> bool {
        self.memory_mb > 0
            && self.max_memory_mb.saturating_mul(10) >= self.memory_mb.saturating_mul(9)
    }

    /// `812 ms (billed 813 ms) · cold start 240 ms · 92 of 128 MB`.
    pub fn line(&self) -> String {
        let mut parts = vec![format!(
            "{} ({} {} ms)",
            ms_label(self.duration_ms),
            crate::ui::t("billed", "计费"),
            self.billed_ms
        )];
        if let Some(init) = self.init_ms {
            parts.push(format!(
                "{} {}",
                crate::ui::t("cold start", "冷启动"),
                ms_label(init)
            ));
        }
        if self.max_memory_mb > 0 {
            parts.push(format!("{} / {} MB", self.max_memory_mb, self.memory_mb));
        }
        parts.join(" · ")
    }
}

/// `12 ms`, `1.24 s`.
pub fn ms_label(ms: f64) -> String {
    duration(ms, ["ms", "s", "min", "h"])
}

/// How long `ms` is, in the `units` for milliseconds to hours, to the two or
/// three digits that say something.
pub fn duration(ms: f64, [milli, second, minute, hour]: [&str; 4]) -> String {
    let s = ms / 1000.0;
    let whole = |n: u64, of: &str, rest: u64, part: &str| match rest {
        0 => format!("{n} {of}"),
        rest => format!("{n} {of} {rest} {part}"),
    };
    match ms {
        ms if ms < 0.5 => format!("<1 {milli}"),
        ms if ms < 999.5 => format!("{ms:.0} {milli}"),
        _ if s < 9.995 => format!("{s:.2} {second}"),
        _ if s < 59.95 => format!("{s:.1} {second}"),
        _ if s < 3599.5 => {
            let s = s.round() as u64;
            whole(s / 60, minute, s % 60, second)
        }
        _ => {
            let m = (s / 60.0).round() as u64;
            whole(m / 60, hour, m % 60, minute)
        }
    }
}

/// The function a call invoked, and the request id its run is logged under.
pub fn invoked(call: &Call) -> Option<(String, String)> {
    if call.service != "lambda" || !matches!(call.operation.as_str(), "Invoke" | "InvokeAsync") {
        return None;
    }
    let name = call.target.as_deref()?.strip_prefix("fn/")?;
    let name = name.split(':').next().filter(|n| !n.is_empty())?;
    Some((name.to_string(), call.request_id.clone()?))
}

/// The run of the invocation `request_id` of `function`, from its log group,
/// looking from `since_ms` on; `None` while nothing of it is logged.
pub async fn run(
    emulator: &Emulator,
    function: &str,
    request_id: &str,
    since_ms: u64,
) -> Option<Run> {
    run_in(
        emulator,
        function,
        request_id,
        since_ms,
        crate::engine::REGION,
    )
    .await
}

/// [`run`], in `region`.
pub async fn run_in(
    emulator: &Emulator,
    function: &str,
    request_id: &str,
    since_ms: u64,
    region: &str,
) -> Option<Run> {
    let ask = Ask::for_region(emulator, region);
    let (group, timeout_ms) = configuration(&ask, function).await;
    let events = events(&ask, &group, since_ms).await?;
    read(&events, request_id).map(|run| with_timeout(run, timeout_ms))
}

/// A function's log group, and its timeout.
async fn configuration(ask: &Ask<'_>, function: &str) -> (String, Option<u64>) {
    let configuration = ask
        .rest_json(
            "lambda",
            "GET",
            &format!("/2015-03-31/functions/{function}/configuration"),
        )
        .await;
    let group = configuration
        .as_ref()
        .and_then(|c| c["LoggingConfig"]["LogGroup"].as_str().map(str::to_string))
        .filter(|g| !g.is_empty())
        .unwrap_or_else(|| format!("/aws/lambda/{function}"));
    let timeout_ms = configuration
        .as_ref()
        .and_then(|c| c["Timeout"].as_u64())
        .map(|s| s * 1000);
    (group, timeout_ms)
}

/// The events of a log group from about `since_ms` on, in order.
/// One line of a log group: the stream it is in (one per function
/// instance), and what it says.
#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    pub stream: String,
    pub message: String,
}

async fn events(ask: &Ask<'_>, group: &str, since_ms: u64) -> Option<Vec<Event>> {
    let mut events = Vec::new();
    let mut token: Option<String> = None;
    // A few pages: an invocation's lines are near when it was made.
    for _ in 0..10 {
        let mut ask_for = json!({
            "logGroupName": group,
            "startTime": since_ms.saturating_sub(5_000),
            "limit": 10_000,
        });
        if let Some(token) = &token {
            ask_for["nextToken"] = token.clone().into();
        }
        let page = ask
            .json("logs", "Logs_20140328.FilterLogEvents", "1.1", ask_for)
            .await?;
        events.extend(
            page["events"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|e| {
                    Some(Event {
                        stream: e["logStreamName"].as_str().unwrap_or_default().to_string(),
                        message: e["message"].as_str()?.to_string(),
                    })
                }),
        );
        token = page["nextToken"].as_str().map(str::to_string);
        if token.is_none() {
            break;
        }
    }
    Some(events)
}

fn with_timeout(mut run: Run, timeout_ms: Option<u64>) -> Run {
    if let Some(report) = &mut run.report {
        report.timeout_ms = timeout_ms;
    }
    run
}

/// The run of `request_id` in a log group's `events`, in order: from its
/// first line, in the stream that line is in. An instance runs one
/// invocation at a time, so the lines of the others running beside it (in
/// streams of their own) are never taken for this one's.
pub fn read(events: &[Event], request_id: &str) -> Option<Run> {
    let start = events
        .iter()
        .position(|e| {
            e.message
                .starts_with(&format!("START RequestId: {request_id}"))
                || (e.message.contains("\"platform.start\"") && e.message.contains(request_id))
        })
        .or_else(|| events.iter().position(|e| e.message.contains(request_id)))?;
    let stream = events[start].stream.as_str();
    let mut run = Run::default();
    for (idx, event) in events[start..]
        .iter()
        .filter(|e| e.stream == stream)
        .map(|e| e.message.as_str())
        .enumerate()
    {
        // Stop if another invocation began in the same stream without a REPORT
        // for ours.
        if idx > 0 && is_other_start(event, request_id) {
            break;
        }
        let report = is_report(event, request_id);
        if report {
            match report_status(event) {
                Some("success") => run.failure = None,
                _ => run.failure = run.failure.or_else(|| report_failure(event)),
            }
            run.report = spent(event);
        } else if run.failure.is_none() {
            run.failure = printed_failure(event);
        }
        run.lines.push(event.trim_end().to_string());
        if report {
            run.ended = true;
            break;
        }
    }
    Some(run)
}

/// The lines of a run that speak of an error, with what follows them (a
/// traceback is many lines): the first few.
fn grumbles(lines: &[String]) -> Vec<String> {
    const MOST: usize = 8;
    let own = |line: &&String| {
        let platform = ["START ", "END ", "REPORT ", "INIT_START ", "XRAY "];
        !platform.iter().any(|p| line.starts_with(p)) && !line.contains("\"platform.")
    };
    let speaks = |line: &str| {
        let line = line.to_lowercase();
        [
            "error",
            "exception",
            "traceback",
            "failed",
            "failure",
            "fatal",
        ]
        .iter()
        .any(|w| line.contains(w))
    };
    let own: Vec<&String> = lines.iter().filter(own).collect();
    let Some(first) = own.iter().position(|l| speaks(l)) else {
        return Vec::new();
    };
    own[first..]
        .iter()
        .flat_map(|l| l.lines())
        .take(MOST)
        .map(|l| l.chars().take(400).collect())
        .collect()
}

fn is_other_start(event: &str, request_id: &str) -> bool {
    (event.starts_with("START RequestId:") && !event.contains(request_id))
        || (event.contains("\"platform.start\"") && !event.contains(request_id))
}

fn is_report(event: &str, request_id: &str) -> bool {
    event
        .strip_prefix("REPORT RequestId: ")
        .and_then(|rest| rest.strip_prefix(request_id))
        .is_some_and(|after| after.is_empty() || after.starts_with(['\t', ' ', '\r', '\n']))
        || (event.contains("\"platform.report\"") && event.contains(request_id))
}

fn report_status(event: &str) -> Option<&str> {
    if event.trim_start().starts_with('{') {
        // Handled cleanly in `report_failure`; quick check for explicit success.
        if event.contains("\"status\":\"success\"") || event.contains("\"status\": \"success\"") {
            return Some("success");
        }
        return None;
    }
    event
        .split('\t')
        .find_map(|f| f.trim().strip_prefix("Status:").map(str::trim))
}

/// What a log event says a run spent, if it is a `REPORT`.
pub fn report_of(event: &str) -> Option<Report> {
    (event.starts_with("REPORT RequestId:") || event.contains("\"platform.report\""))
        .then(|| spent(event))
        .flatten()
}

/// What a `REPORT` line (plain, or the JSON `platform.report`) says the run
/// spent.
fn spent(event: &str) -> Option<Report> {
    if let Ok(report) = serde_json::from_str::<Value>(event) {
        let m = &report["record"]["metrics"];
        return Some(Report {
            duration_ms: m["durationMs"].as_f64()?,
            billed_ms: m["billedDurationMs"].as_u64().unwrap_or(0),
            init_ms: m["initDurationMs"].as_f64(),
            memory_mb: m["memorySizeMB"].as_u64().unwrap_or(0),
            max_memory_mb: m["maxMemoryUsedMB"].as_u64().unwrap_or(0),
            timeout_ms: None,
            grumbles: Vec::new(),
        });
    }
    let field = |name: &str| {
        event.split('\t').find_map(|f| {
            let value = f.trim().strip_prefix(name)?.trim();
            value.split(' ').next()?.parse::<f64>().ok()
        })
    };
    Some(Report {
        duration_ms: field("Duration:")?,
        billed_ms: field("Billed Duration:").unwrap_or(0.0) as u64,
        init_ms: field("Init Duration:"),
        memory_mb: field("Memory Size:").unwrap_or(0.0) as u64,
        max_memory_mb: field("Max Memory Used:").unwrap_or(0.0) as u64,
        timeout_ms: None,
        grumbles: Vec::new(),
    })
}

/// A failure the runtime printed: Python's `[ERROR] Type: message`, Node's
/// `ERROR` field.
fn printed_failure(event: &str) -> Option<Failure> {
    let line = event.lines().next()?.trim();
    let rest = match line.strip_prefix("[ERROR]") {
        // Python runtime crashes format as `[ERROR] ValueError: ...`;
        // Python's own `logging.error()` emits `[ERROR]\t<timestamp>\t...`.
        Some(rest) if !rest.starts_with('\t') => rest.trim(),
        Some(_) => return None,
        None => line.split("\tERROR\t").nth(1)?.trim(),
    };
    let (code, message) = rest
        .split_once(':')
        .map_or((rest, ""), |(c, m)| (c.trim(), m.trim()));
    let code = if code.is_empty() || code.contains(' ') {
        "Error"
    } else {
        code
    };
    Some(Failure {
        code: code.to_string(),
        message: Some(event.trim_end().to_string())
            .filter(|_| !message.is_empty() || event.contains('\n')),
        hint: Some(FAILED_RUN.into()),
    })
}

/// A failure the platform reported: `Status: timeout` (or `error`) on the
/// `REPORT` line, with its `Error Type`.
fn report_failure(event: &str) -> Option<Failure> {
    if let Ok(report) = serde_json::from_str::<Value>(event) {
        let status = report["record"]["status"].as_str()?;
        return (status != "success").then(|| Failure {
            code: report["record"]["errorType"]
                .as_str()
                .unwrap_or(status)
                .to_string(),
            message: None,
            hint: Some(FAILED_RUN.into()),
        });
    }
    let field = |name: &str| {
        event
            .split('\t')
            .find_map(|f| f.trim().strip_prefix(name).map(|v| v.trim().to_string()))
    };
    let status = field("Status:")?;
    if status == "success" {
        return None;
    }
    let code = field("Error Type:").unwrap_or_else(|| match status.as_str() {
        "timeout" => "Sandbox.Timedout".to_string(),
        other => other.to_string(),
    });
    Some(Failure {
        code,
        message: Some(format!("The run ended: {status}.")),
        hint: Some(FAILED_RUN.into()),
    })
}

const FAILED_RUN: &str =
    "The function's own run failed after it was invoked: what it printed is with the call.";

/// The error a function's own code died of.
#[derive(Clone, Debug, PartialEq)]
pub struct Thrown {
    /// `KeyError: 'price'`.
    pub said: String,
    /// The line of its code, as the function names it.
    pub place: Option<Place>,
    /// What that line says.
    pub code: Option<String>,
}

/// Where a function's own code is as it runs.
const TASK: &str = "/var/task/";

/// What the function `call` ran died of, where that is an error its code
/// raised: `None` when it is the platform that ended it.
pub fn thrown(call: &Call) -> Option<Thrown> {
    let f = call.failure.as_ref().filter(|_| call.failed())?;
    invoked(call)?;
    let message = f.message.as_deref()?;
    // What the runtime logged: Python's with its traceback, Node's as JSON.
    let logged: Value = message
        .split_once('{')
        .and_then(|(_, json)| serde_json::from_str(&format!("{{{json}")).ok())
        .unwrap_or_default();
    let text = |name: &str| logged[name].as_str().filter(|s| !s.is_empty());
    let (kind, said, stack) = match (text("errorType"), text("errorMessage")) {
        (Some(kind), said) => {
            let stack = logged["stack"]
                .as_array()
                .or_else(|| logged["stackTrace"].as_array())
                .into_iter()
                .flatten();
            let stack = stack.filter_map(Value::as_str).collect::<Vec<_>>();
            (kind, said.unwrap_or_default().to_string(), stack.join("\n"))
        }
        _ => {
            let logged = message.strip_prefix("[ERROR] ");
            let own = logged.map_or(message, |m| {
                m.strip_prefix(f.code.as_str())
                    .map_or(m, |m| m.trim_start_matches(':').trim_start())
            });
            let framed = |l: &str| {
                let l = l.trim_start();
                l.starts_with("File \"") || l.starts_with("at ") || l.starts_with("Traceback (")
            };
            let said: Vec<&str> = own.lines().take_while(|l| !framed(l)).collect();
            (f.code.as_str(), said.join("\n"), own.to_string())
        }
    };
    // (`Sandbox.Timedout`, `Runtime.ExitError`: no line of code's.)
    if kind.starts_with("Sandbox.") || kind.starts_with("Runtime.") || kind == "Unhandled" {
        return None;
    }
    let has_task = stack.contains(TASK);
    let (mut place, mut code) = (None, None);
    let mut lines = stack.lines().map(str::trim).peekable();
    while let Some(line) = lines.next() {
        if has_task && !line.contains(TASK) {
            continue;
        }
        let before = place.clone();
        crate::failures::placed(&mut place, line);
        if place != before {
            code = lines
                .peek()
                .filter(|_| line.starts_with("File \""))
                .filter(|next| !next.starts_with("File \"") && !next.is_empty())
                .map(|next| next.to_string());
        }
    }
    let place = place.map(|p| Place {
        file: p.file.strip_prefix(TASK).unwrap_or(&p.file).to_string(),
        line: p.line,
    });
    Some(Thrown {
        said: if said.trim().is_empty() {
            kind.to_string()
        } else {
            format!("{kind}: {}", said.trim())
        },
        place,
        code,
    })
}

/// How long a run is watched for: Lambda's longest timeout, and its retries.
const WATCH_FOR: Duration = Duration::from_secs(20 * 60);

/// Watch every invocation's run to its end: keep what its `REPORT` says it
/// spent, and mark the invoking call failed when its run failed (Lambda
/// answered an asynchronous one 202 before it ran). Each function's log is
/// read once a second for all of its runs still going.
pub async fn watch(emulator: Emulator, session: Session) {
    struct Pending {
        seq: usize,
        request_id: String,
        at_ms: u64,
        generation: u64,
        /// A synchronous HTTP 200 invocation that already succeeded without
        /// `X-Amz-Function-Error`: log `[ERROR]` lines are grumbles, not crashes.
        sync_ok: bool,
    }
    let mut pending: HashMap<(String, String), Vec<Pending>> = HashMap::new();
    let mut seen = 0usize;
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        for call in session.calls_from(seen) {
            seen = call.seq + 1;
            let dry_run = call.request.headers.iter().any(|(n, v)| {
                n.eq_ignore_ascii_case("x-amz-invocation-type") && v.eq_ignore_ascii_case("DryRun")
            });
            // A call Lambda refused or DryRun never ran.
            if call.status < 300
                && !dry_run
                && call.function.is_none()
                && let Some((function, request_id)) = invoked(&call)
            {
                let async_invoke = call.operation == "InvokeAsync"
                    || call.status == 202
                    || call.request.headers.iter().any(|(n, v)| {
                        n.eq_ignore_ascii_case("x-amz-invocation-type")
                            && v.eq_ignore_ascii_case("Event")
                    });
                let sync_ok = !async_invoke && call.status == 200 && !call.failed();
                let region = call
                    .region
                    .clone()
                    .unwrap_or_else(|| crate::engine::REGION.to_string());
                pending
                    .entry((region, function))
                    .or_default()
                    .push(Pending {
                        seq: call.seq,
                        request_id,
                        at_ms: call.at_ms,
                        generation: call.generation,
                        sync_ok,
                    });
            }
        }
        let generation = session.generation();
        let now = crate::session::now_ms();
        for ((region, function), runs) in pending.iter_mut() {
            // The account it ran in is gone, or it has had its time.
            runs.retain(|p| {
                p.generation == generation
                    && now.saturating_sub(p.at_ms) <= WATCH_FOR.as_millis() as u64
            });
            let Some(since) = runs.iter().map(|p| p.at_ms).min() else {
                continue;
            };
            let ask = Ask::for_region(&emulator, region);
            let (group, timeout_ms) = configuration(&ask, function).await;
            let Some(events) = events(&ask, &group, since).await else {
                continue;
            };
            runs.retain(|p| match read(&events, &p.request_id) {
                Some(run) if run.ended => {
                    let mut run = with_timeout(run, timeout_ms);
                    if p.sync_ok {
                        run.failure = None;
                    }
                    if run.failure.is_none()
                        && let Some(report) = &mut run.report
                    {
                        report.grumbles = grumbles(&run.lines);
                    }
                    session.ran(p.seq, run.report.unwrap_or_default(), run.failure);
                    false
                }
                _ => true,
            });
        }
        pending.retain(|_, runs| !runs.is_empty());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn events(lines: &[&str]) -> Vec<Event> {
        lines
            .iter()
            .map(|l| Event {
                stream: "one".into(),
                message: l.to_string(),
            })
            .collect()
    }

    #[test]
    fn a_length_of_time_has_the_digits_that_say_something() {
        let said = [
            (0.0, "<1 ms"),
            (0.4, "<1 ms"),
            (640.4, "640 ms"),
            (999.7, "1.00 s"),
            (1_240.0, "1.24 s"),
            (12_340.0, "12.3 s"),
            (59_980.0, "1 min"),
            (71_650.0, "1 min 12 s"),
            (3_599_800.0, "1 h"),
            (3_900_000.0, "1 h 5 min"),
        ];
        for (ms, right) in said {
            assert_eq!(ms_label(ms), right);
        }
    }

    #[test]
    fn says_what_a_functions_code_died_of_and_where() {
        let call = |code: &str, message: &str| Call {
            service: "lambda".into(),
            operation: "Invoke".into(),
            status: 200,
            request_id: Some("r-1".into()),
            target: Some("fn/total".into()),
            failure: Some(Failure {
                code: code.into(),
                message: Some(message.into()),
                hint: None,
            }),
            ..Default::default()
        };
        const PYTHON: &str = "  File \"/var/task/src/app.py\", line 9, in handler\n    return total(event)\n  File \"/var/task/src/app.py\", line 4, in total\n    return order[\"price\"]\n  File \"/var/task/site-packages/x.py\", line 1, in x\n    x()";
        let line = Thrown {
            said: "KeyError: 'price'".into(),
            place: Some(Place {
                file: "src/app.py".into(),
                line: 4,
            }),
            code: Some("return order[\"price\"]".into()),
        };
        // As the call was answered, and as its log has it.
        assert_eq!(
            thrown(&call("KeyError", &format!("'price'\n{PYTHON}"))),
            Some(line.clone())
        );
        let logged =
            format!("[ERROR] KeyError: 'price'\nTraceback (most recent call last):\n{PYTHON}");
        assert_eq!(thrown(&call("KeyError", &logged)), Some(line));
        let node = r#"2026-12-26T00:00:00.000Z	r-1	ERROR	Invoke Error 	{"errorType":"TypeError","errorMessage":"no price","stack":["TypeError: no price","    at total (/var/task/index.mjs:3:9)","    at Runtime.handler (/var/task/index.mjs:7:2)"]}"#;
        let answered = "no price\n    at total (file:///var/task/index.mjs:3:9)\n    at Runtime.handler (file:///var/task/index.mjs:7:2)";
        for said in [node, answered] {
            let thrown = thrown(&call("TypeError", said)).expect("told");
            assert!(thrown.said.starts_with("TypeError: no price"), "{thrown:?}");
            let place = thrown.place.expect("placed");
            assert_eq!((&*place.file, place.line), ("index.mjs", 3));
            assert_eq!(thrown.code, None);
        }
        // The platform's doing is not the code's.
        assert_eq!(thrown(&call("Sandbox.Timedout", "timed out")), None);
    }

    #[test]
    fn hears_what_a_run_that_succeeded_grumbled() {
        let lines = |all: &[&str]| all.iter().map(|l| l.to_string()).collect::<Vec<_>>();
        assert_eq!(
            grumbles(&lines(&[
                "START RequestId: failed-1 Version: $LATEST",
                "got 1 record",
                "error Expecting value",
                "REPORT RequestId: failed-1\tDuration: 1.00 ms",
            ])),
            ["error Expecting value"]
        );
        assert!(grumbles(&lines(&["END RequestId: error", "done"])).is_empty());
    }

    #[test]
    fn keeps_to_its_own_stream_beside_another_run() {
        let line = |stream: &str, message: &str| Event {
            stream: stream.into(),
            message: message.into(),
        };
        // Two invocations at once, on two instances, their lines interleaved.
        let log = vec![
            line("a", "START RequestId: ok Version: $LATEST"),
            line("b", "START RequestId: bad Version: $LATEST"),
            line("b", "[ERROR] ValueError: boom"),
            line("a", "all good"),
            line("b", "REPORT RequestId: bad\tDuration: 2.00 ms"),
            line("a", "REPORT RequestId: ok\tDuration: 3.00 ms"),
        ];
        let ok = read(&log, "ok").unwrap();
        assert!(ok.ended && ok.failure.is_none(), "{ok:?}");
        assert_eq!(ok.lines.len(), 3);
        assert_eq!(
            read(&log, "bad").unwrap().failure.unwrap().code,
            "ValueError"
        );
    }

    #[test]
    fn reads_one_invocations_run_out_of_its_log_group() {
        let log = events(&[
            "START RequestId: aaa Version: $LATEST",
            "other run",
            "REPORT RequestId: aaa\tDuration: 1.00 ms",
            "START RequestId: bbb Version: $LATEST",
            "hello from bbb\n",
            "[ERROR] KeyError: 'id'\nTraceback (most recent call last):\n  File \"/var/task/app.py\", line 3",
            "END RequestId: bbb",
            "REPORT RequestId: bbb\tDuration: 2.00 ms\tBilled Duration: 2 ms\tMemory Size: 128 MB\tMax Memory Used: 30 MB\t",
            "START RequestId: ccc Version: $LATEST",
        ]);
        let run = read(&log, "bbb").expect("logged");
        assert!(run.ended);
        assert_eq!(
            run.lines.first().unwrap(),
            "START RequestId: bbb Version: $LATEST"
        );
        assert_eq!(run.lines.len(), 5);
        assert_eq!(run.failure.as_ref().unwrap().code, "KeyError");
        let spent = run.report.as_ref().unwrap();
        assert_eq!(
            (spent.billed_ms, spent.memory_mb, spent.max_memory_mb),
            (2, 128, 30)
        );
        assert_eq!(spent.init_ms, None);
        let ok = read(&log, "aaa").unwrap();
        assert!(ok.ended && ok.failure.is_none());
        // Still running: not over yet.
        let running = read(&log, "ccc").unwrap();
        assert!(!running.ended);
        assert!(read(&log, "zzz").is_none());
    }

    #[test]
    fn a_run_the_platform_ended_failed() {
        let log = events(&[
            "START RequestId: t Version: 1",
            "REPORT RequestId: t\tDuration: 3000.00 ms\tBilled Duration: 3000 ms\tMemory Size: 128 MB\tMax Memory Used: 30 MB\tStatus: timeout",
        ]);
        let run = read(&log, "t").unwrap();
        assert_eq!(run.failure.unwrap().code, "Sandbox.Timedout");
        // Node's way of saying so.
        let node = events(&[
            "START RequestId: n Version: 1",
            "2026-11-27T00:00:00.000Z\tn\tERROR\tInvoke Error \t{\"errorType\":\"TypeError\"}",
            "REPORT RequestId: n\tDuration: 1.00 ms",
        ]);
        assert!(read(&node, "n").unwrap().failure.is_some());
    }

    #[test]
    fn reads_what_a_run_spent() {
        let plain = spent("REPORT RequestId: r\tDuration: 812.35 ms\tBilled Duration: 813 ms\tMemory Size: 128 MB\tMax Memory Used: 120 MB\tInit Duration: 240.10 ms\t").unwrap();
        assert_eq!(plain.duration_ms, 812.35);
        assert_eq!(plain.init_ms, Some(240.10));
        assert!(plain.near_memory());
        let json = spent(r#"{"time":"t","type":"platform.report","record":{"requestId":"r","metrics":{"durationMs":2900.5,"billedDurationMs":2901,"memorySizeMB":256,"maxMemoryUsedMB":0},"status":"success"}}"#).unwrap();
        assert_eq!((json.billed_ms, json.max_memory_mb), (2901, 0));
        // Memory not measured: never near it.
        assert!(!json.near_memory());
        let timed = Report {
            timeout_ms: Some(3000),
            ..json
        };
        assert!(timed.near_timeout());
        assert!(spent("START RequestId: r").is_none());
    }

    #[test]
    fn ignores_success_status_and_python_logging_error() {
        let ok = events(&[
            "START RequestId: s1 Version: $LATEST",
            "[ERROR]\t2026-11-27T00:00:00.000Z\ts1\thandled warning in app code",
            "REPORT RequestId: s1\tDuration: 5.00 ms\tStatus: success",
        ]);
        let run = read(&ok, "s1").unwrap();
        assert!(run.ended);
        assert!(
            run.failure.is_none(),
            "expected success, got {:?}",
            run.failure
        );
    }

    #[test]
    fn stops_before_next_invocation_when_report_is_missing() {
        let log = events(&[
            "START RequestId: a1 Version: $LATEST",
            "working on a1",
            "START RequestId: a2 Version: $LATEST",
            "[ERROR] RuntimeError: boom in a2",
            "REPORT RequestId: a2\tDuration: 2.00 ms",
        ]);
        let a1 = read(&log, "a1").unwrap();
        assert!(!a1.ended);
        assert!(a1.failure.is_none(), "must not bleed a2's failure into a1");
        assert_eq!(a1.lines.len(), 2);
    }
}
