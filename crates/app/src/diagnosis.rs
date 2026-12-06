//! Why a run failed: the chain from what the run did to the failure at the
//! bottom of it (an upload, the function its notification invoked, the
//! table write that function was denied), and what that failure says to do.
//!
//! Every answer comes from rules over what Lenslet recorded: the calls and
//! what caused them, their errors and the policies that denied them, the
//! account's history, what the function runs spent. Nothing is guessed.

use std::{collections::HashMap, sync::Arc};

use lenslet_core::{access::Access, problem::Denial};

use crate::{
    fixes::Fix,
    session::{Call, Group, Run},
};

/// A failed run, explained.
#[derive(Clone, Debug, PartialEq)]
pub struct Diagnosis {
    /// From the run's own call down to the failure that started it all:
    /// each call's `seq`.
    pub chain: Vec<usize>,
    /// The failure at the bottom.
    pub root: usize,
    /// The region of the root call, if signed for one.
    pub region: Option<String>,
    pub cause: Cause,
}

/// What the failure at the bottom of a chain says.
#[derive(Clone, Debug, PartialEq)]
pub enum Cause {
    /// No policy of the role allows it: allowing the role fixes it.
    NotAllowed {
        role: Option<String>,
        accesses: Vec<Access>,
    },
    /// A Deny, a permissions boundary or a session policy of the role is in
    /// the way: the fix is on the role.
    KeptFromRole {
        role: Option<String>,
        denial: Denial,
    },
    /// The resource's own policy is in the way: the statement it needs.
    ResourcePolicy { statement: Option<String> },
    /// What it names is not in the account.
    Missing(Missing),
    /// The function ran out of time.
    TimedOut {
        function: String,
        timeout_s: u64,
        fix: Fix,
    },
    /// The function ran out of memory.
    OutOfMemory {
        function: String,
        memory_mb: u64,
        fix: Fix,
    },
    /// A table's provisioned capacity was spent.
    Throttled { table: String, fix: Fix },
    /// A queue's visibility timeout is shorter than the function that would
    /// take its messages may run.
    Visibility { fix: Option<Fix> },
    /// AWS Emulator does not serve this.
    NotEmulated,
    /// AWS Emulator is known to differ from AWS here, with this very error.
    KnownGap { title: &'static str, url: String },
    /// Nothing more to say than the error itself.
    Other,
}

/// Why what a call named is not there.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Missing {
    /// Its name, as the call gave it.
    pub name: String,
    /// The call that deleted it, and the command that made that call.
    pub deleted_by: Option<(usize, Option<String>)>,
    /// The call that made it in an account since replaced (a rewind, a new
    /// account).
    pub made_before: Option<usize>,
    /// Resources of the same kind with names like it.
    pub like: Vec<String>,
}

/// Why the calls of `run` (or every call) failed: the first failure the run
/// made, followed down what it caused. `None` when nothing failed.
pub fn diagnose(
    calls: &[Arc<Call>],
    run: Option<&Run>,
    runs: &[Run],
    resources: &[Group],
) -> Option<Diagnosis> {
    let id = run.map(|r| r.id);
    let scope: Vec<&Arc<Call>> = calls
        .iter()
        .filter(|c| id.is_none() || c.run == id)
        .collect();
    let chain = chain(&scope)?;
    let root = *chain.last()?;
    let call = scope.iter().find(|c| c.seq == root)?;
    Some(Diagnosis {
        cause: cause(call, calls, runs, resources),
        region: call.region.clone(),
        chain,
        root,
    })
}

/// The first failure among `scope`, followed down: the call your code made,
/// then each call it caused on the way to the deepest failure.
fn chain(scope: &[&Arc<Call>]) -> Option<Vec<usize>> {
    let failing = |c: &Call| c.failed() || c.unsupported;
    let mut children: HashMap<u64, Vec<&Arc<Call>>> = HashMap::new();
    let ids: std::collections::HashSet<u64> =
        scope.iter().filter(|c| c.id != 0).map(|c| c.id).collect();
    for c in scope {
        if let Some(parent) = c.parent.filter(|p| ids.contains(p)) {
            children.entry(parent).or_default().push(c);
        }
    }
    // Whether a call, or anything it caused, failed.
    fn fails(
        c: &Call,
        children: &HashMap<u64, Vec<&Arc<Call>>>,
        failing: &dyn Fn(&Call) -> bool,
        depth: usize,
    ) -> bool {
        failing(c)
            || (depth < 32
                && children.get(&c.id).is_some_and(|kids| {
                    kids.iter().any(|k| fails(k, children, failing, depth + 1))
                }))
    }
    let top = scope
        .iter()
        .filter(|c| c.parent.is_none_or(|p| !ids.contains(&p)))
        .find(|c| fails(c, &children, &failing, 0))?;
    let mut chain = vec![top.seq];
    let mut at: &Call = top;
    for _ in 0..32 {
        let next = children.get(&at.id).and_then(|kids| {
            kids.iter()
                .find(|k| fails(k, &children, &failing, 0))
                .copied()
        });
        match next {
            Some(next) => {
                chain.push(next.seq);
                at = next;
            }
            None => break,
        }
    }
    Some(chain)
}

/// The errors that say what a call named is not there.
const MISSING: &[&str] = &[
    "NoSuchBucket",
    "NoSuchKey",
    "NoSuchEntity",
    "NoSuchEntityException",
    "QueueDoesNotExist",
    "AWS.SimpleQueueService.NonExistentQueue",
    "ResourceNotFoundException",
    "ResourceNotFound",
    "ResourceNotFoundFault",
    "NotFoundException",
    "NotFound",
    "ParameterNotFound",
    "StateMachineDoesNotExist",
    "ExecutionDoesNotExist",
];

/// What the failure of `call` says.
pub fn cause(call: &Call, calls: &[Arc<Call>], runs: &[Run], resources: &[Group]) -> Cause {
    if call.unsupported {
        return Cause::NotEmulated;
    }
    let Some(failure) = call.failure.as_ref() else {
        return Cause::Other;
    };
    let message = failure.message.as_deref().unwrap_or_default();
    let code = failure.code.as_str();
    if let Some(denial) = lenslet_core::problem::denial(code, message) {
        let role = crate::resources::denied_role(message);
        return match denial {
            Denial::NotAllowed => Cause::NotAllowed {
                role,
                accesses: call.access.clone(),
            },
            Denial::Resource => Cause::ResourcePolicy {
                statement: lenslet_core::policy::caller(message)
                    .filter(|_| !call.access.is_empty())
                    .map(|who| lenslet_core::policy::resource_statement(&who, &call.access)),
            },
            denial => Cause::KeptFromRole { role, denial },
        };
    }
    if MISSING.contains(&code) {
        return Cause::Missing(missing(call, calls, runs, resources));
    }
    if let Some(timed_out) = timed_out(call) {
        return timed_out;
    }
    if let Some(oom) = out_of_memory(call) {
        return oom;
    }
    if call.throttled()
        && call.service == "dynamodb"
        && let Some(table) = name_of(call)
    {
        return Cause::Throttled {
            fix: Fix::OnDemand {
                table: table.clone(),
            },
            table,
        };
    }
    if code == "InvalidParameterValueException" && message.contains("visibility timeout") {
        return Cause::Visibility {
            fix: visibility(call, message, calls, resources),
        };
    }
    if let Some(known) = crate::gaps::known(&call.service, &call.operation, Some(code))
        && known.exact
    {
        return Cause::KnownGap {
            title: known.title,
            url: known.url,
        };
    }
    Cause::Other
}

/// The resource a call named, from its target (`table/orders · id="1"`,
/// `s3://assets/a.txt`, `fn/resize:live`).
pub fn name_of(call: &Call) -> Option<String> {
    let target = call.target.as_deref()?.split(" · ").next()?.trim();
    let name = match target.strip_prefix("s3://") {
        Some(rest) => rest.split('/').next()?,
        None => {
            let rest = target.split_once('/').map_or(target, |(_, rest)| rest);
            rest.split('/').next()?.split(':').next()?
        }
    };
    (!name.is_empty()).then(|| name.to_string())
}

fn missing(call: &Call, calls: &[Arc<Call>], runs: &[Run], resources: &[Group]) -> Missing {
    let Some(name) = name_of(call) else {
        return Missing::default();
    };
    let ok = |c: &&Arc<Call>| c.seq < call.seq && !c.failed() && c.touches(&call.service, &name);
    let deleted_by = calls
        .iter()
        .filter(ok)
        .filter(|c| c.operation.starts_with("Delete") && c.generation == call.generation)
        .last()
        .map(|c| {
            let command = c
                .run
                .and_then(|id| runs.iter().find(|r| r.id == id))
                .map(|r| r.command.clone());
            (c.seq, command)
        });
    let made_before = calls
        .iter()
        .filter(ok)
        .filter(|c| c.operation.starts_with("Create") && c.generation < call.generation)
        .last()
        .map(|c| c.seq);
    let like = resources
        .iter()
        .filter(|g| g.service == call.service)
        .flat_map(|g| g.items.iter())
        .filter(|r| r.name != name && alike(&r.name, &name))
        .take(3)
        .map(|r| r.name.clone())
        .collect();
    Missing {
        name,
        deleted_by,
        made_before,
        like,
    }
}

/// Whether two names are near enough to be mistaken for each other: the
/// same but for case, one in the other, or a couple of letters apart.
fn alike(a: &str, b: &str) -> bool {
    let (a, b) = (a.to_lowercase(), b.to_lowercase());
    if a == b || (b.len() >= 3 && a.contains(&b)) || (a.len() >= 3 && b.contains(&a)) {
        return true;
    }
    // Levenshtein, for short names.
    if a.len() > 64 || b.len() > 64 {
        return false;
    }
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut previous = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let here = row[j + 1];
            row[j + 1] = (previous + usize::from(ca != cb))
                .min(row[j] + 1)
                .min(here + 1);
            previous = here;
        }
    }
    row[b.len()] <= 2
}

/// A function that ran out of time: its timeout, and a longer one.
fn timed_out(call: &Call) -> Option<Cause> {
    let report = call.function.as_ref()?;
    let failure = call.failure.as_ref()?;
    let timed_out = failure.code == "Sandbox.Timedout"
        || failure.code.contains("Timeout")
        || failure
            .message
            .as_deref()
            .is_some_and(|m| m.contains("timed out"))
        || report.near_timeout();
    if !timed_out {
        return None;
    }
    let (function, _) = crate::functions::invoked(call)?;
    let timeout_s = report.timeout_ms? / 1000;
    // Cut off at its timeout, how long it needs is not known: the next step
    // of a few common timeouts at least three times as long.
    let needed = ((report.duration_ms / 1000.0).ceil() as u64 + 1).max(timeout_s * 3);
    let seconds = [3, 10, 30, 60, 120, 300, 900]
        .into_iter()
        .find(|s| *s >= needed)
        .unwrap_or(900);
    Some(Cause::TimedOut {
        fix: Fix::Timeout {
            function: function.clone(),
            seconds,
        },
        function,
        timeout_s,
    })
}

/// A function that ran out of memory: its configured limit, and a larger one.
fn out_of_memory(call: &Call) -> Option<Cause> {
    let report = call.function.as_ref()?;
    let failure = call.failure.as_ref()?;
    let msg = failure.message.as_deref().unwrap_or_default();
    let lower = msg.to_ascii_lowercase();
    let explicit_oom = failure.code.contains("OutOfMemory")
        || lower.contains("out of memory")
        || lower.contains("memory limit")
        || lower.contains("oom");
    let killed_near_limit = report.near_memory()
        && (failure.code == "Runtime.ExitError"
            || lower.contains("signal: killed")
            || lower.contains("exit status 137"));
    if !explicit_oom && !killed_near_limit {
        return None;
    }
    let (function, _) = crate::functions::invoked(call)?;
    let current = report.memory_mb.max(128);
    let needed = current.saturating_mul(2);
    let memory_mb = [256, 512, 1024, 2048, 3008, 4096, 8192, 10240]
        .into_iter()
        .find(|m| *m >= needed)
        .unwrap_or(10240);
    Some(Cause::OutOfMemory {
        fix: Fix::Memory {
            function: function.clone(),
            memory_mb,
        },
        function,
        memory_mb: current,
    })
}

/// The queue an event source mapping was refused for, and the visibility
/// timeout AWS asks of it: six times the function's timeout.
fn visibility(call: &Call, message: &str, calls: &[Arc<Call>], resources: &[Group]) -> Option<Fix> {
    let function_timeout: u64 = message
        .split("Function timeout:")
        .nth(1)?
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    let request: serde_json::Value = serde_json::from_str(&call.request.body).ok()?;
    let queue = request["EventSourceArn"]
        .as_str()?
        .rsplit(':')
        .next()?
        .to_string();
    // The queue's URL as the inventory has it; before it has looked again (a
    // queue made a moment ago), as the call that made or named it was told.
    let url = resources
        .iter()
        .filter(|g| g.service == "sqs")
        .flat_map(|g| g.items.iter())
        .find(|q| q.name == queue)
        .map(|q| q.id.clone())
        .or_else(|| {
            calls.iter().rev().find_map(|c| {
                if c.service != "sqs" {
                    return None;
                }
                let answer: serde_json::Value = serde_json::from_str(&c.response.body).ok()?;
                let url = answer["QueueUrl"].as_str()?;
                url.ends_with(&format!("/{queue}")).then(|| url.to_string())
            })
        })?;
    Some(Fix::Visibility {
        queue,
        url,
        seconds: (function_timeout * 6).min(43_200),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{Failure, Resource};

    fn call(seq: usize, id: u64, parent: Option<u64>, service: &str, operation: &str) -> Call {
        Call {
            seq,
            id,
            parent,
            internal: parent.is_some(),
            run: Some(1),
            service: service.into(),
            operation: operation.into(),
            status: 200,
            ..Default::default()
        }
    }

    fn failed(mut c: Call, code: &str, message: &str) -> Call {
        c.status = 400;
        c.failure = Some(Failure {
            code: code.into(),
            message: Some(message.into()),
            hint: None,
        });
        c
    }

    #[test]
    fn follows_a_failure_down_to_its_cause() {
        let put = call(0, 10, None, "s3", "PutObject");
        let mut invoke = call(1, 11, Some(10), "lambda", "Invoke");
        invoke.target = Some("fn/resize".into());
        let invoke = failed(invoke, "ValueError", "boom");
        let mut write = call(2, 12, Some(11), "dynamodb", "PutItem");
        write.target = Some("table/images".into());
        write.access = vec![Access::new(
            "dynamodb:PutItem",
            "arn:aws:dynamodb:us-east-1:000000000000:table/images",
        )];
        let write = failed(
            write,
            "AccessDeniedException",
            "User: arn:aws:sts::000000000000:assumed-role/resize-role/resize is not authorized to perform: dynamodb:PutItem because no identity-based policy allows the dynamodb:PutItem action",
        );
        let ok = call(3, 13, None, "s3", "ListBuckets");
        let calls: Vec<Arc<Call>> = [ok, put, invoke, write].into_iter().map(Arc::new).collect();
        let d = diagnose(&calls, None, &[], &[]).unwrap();
        assert_eq!(d.chain, vec![0, 1, 2]);
        assert_eq!(d.root, 2);
        match d.cause {
            Cause::NotAllowed { role, accesses } => {
                assert_eq!(role.as_deref(), Some("resize-role"));
                assert_eq!(accesses.len(), 1);
            }
            other => panic!("{other:?}"),
        }
        // Nothing failed: nothing to say.
        let fine: Vec<Arc<Call>> = vec![Arc::new(call(0, 1, None, "s3", "ListBuckets"))];
        assert!(diagnose(&fine, None, &[], &[]).is_none());
    }

    #[test]
    fn says_why_what_a_call_named_is_not_there() {
        let mut create = call(0, 1, None, "dynamodb", "CreateTable");
        create.target = Some("table/orders".into());
        let mut delete = call(1, 2, None, "dynamodb", "DeleteTable");
        delete.target = Some("table/orders".into());
        let mut get = call(2, 3, None, "dynamodb", "GetItem");
        get.target = Some("table/orders · id=\"1\"".into());
        let get = failed(
            get,
            "ResourceNotFoundException",
            "Requested resource not found",
        );
        let calls: Vec<Arc<Call>> = [create, delete, get].into_iter().map(Arc::new).collect();
        let runs = vec![Run {
            id: 1,
            command: "make clean".into(),
            ..Default::default()
        }];
        let resources = vec![Group {
            service: "dynamodb",
            items: vec![Resource {
                name: "order".into(),
                ..Default::default()
            }],
        }];
        let d = diagnose(&calls, None, &runs, &resources).unwrap();
        match d.cause {
            Cause::Missing(m) => {
                assert_eq!(m.name, "orders");
                assert_eq!(m.deleted_by, Some((1, Some("make clean".into()))));
                assert_eq!(m.like, vec!["order".to_string()]);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn offers_the_fix_a_failure_asks_for() {
        let mut invoke = call(0, 1, None, "lambda", "Invoke");
        invoke.target = Some("fn/slow".into());
        invoke.request_id = Some("r".into());
        invoke.function = Some(crate::functions::Report {
            duration_ms: 3000.0,
            timeout_ms: Some(3000),
            ..Default::default()
        });
        let invoke = failed(
            invoke,
            "Sandbox.Timedout",
            "Task timed out after 3.00 seconds",
        );
        match cause(&invoke, &[], &[], &[]) {
            Cause::TimedOut { fix, timeout_s, .. } => {
                assert_eq!(timeout_s, 3);
                assert_eq!(
                    fix,
                    Fix::Timeout {
                        function: "slow".into(),
                        seconds: 10
                    }
                );
            }
            other => panic!("{other:?}"),
        }
        let mut write = call(0, 1, None, "dynamodb", "PutItem");
        write.target = Some("table/slow · id=\"k1\"".into());
        let write = failed(write, "ProvisionedThroughputExceededException", "");
        assert!(matches!(
            cause(&write, &[], &[], &[]),
            Cause::Throttled {
                fix: Fix::OnDemand { .. },
                ..
            }
        ));
        let mut mapping = call(0, 1, None, "lambda", "CreateEventSourceMapping");
        mapping.request.body = r#"{"EventSourceArn":"arn:aws:sqs:us-east-1:000000000000:orders","FunctionName":"crasher"}"#.into();
        let mapping = failed(
            mapping,
            "InvalidParameterValueException",
            "Queue visibility timeout: 1 seconds is less than Function timeout: 3 seconds",
        );
        let resources = vec![Group {
            service: "sqs",
            items: vec![Resource {
                name: "orders".into(),
                id: "https://localhost/000000000000/orders".into(),
                ..Default::default()
            }],
        }];
        match cause(&mapping, &[], &[], &resources) {
            Cause::Visibility {
                fix: Some(Fix::Visibility { seconds, queue, .. }),
            } => {
                assert_eq!((seconds, queue.as_str()), (18, "orders"));
            }
            other => panic!("{other:?}"),
        }
        let mut oom = call(0, 1, None, "lambda", "Invoke");
        oom.target = Some("fn/heavy".into());
        oom.request_id = Some("r2".into());
        oom.function = Some(crate::functions::Report {
            duration_ms: 420.0,
            memory_mb: 128,
            max_memory_mb: 128,
            ..Default::default()
        });
        let oom = failed(
            oom,
            "Runtime.ExitError",
            "RequestId: r2 Error: Runtime exited with error: signal: killed",
        );
        match cause(&oom, &[], &[], &[]) {
            Cause::OutOfMemory {
                function,
                memory_mb,
                fix,
            } => {
                assert_eq!(function, "heavy");
                assert_eq!(memory_mb, 128);
                assert_eq!(
                    fix,
                    Fix::Memory {
                        function: "heavy".into(),
                        memory_mb: 256,
                    }
                );
            }
            other => panic!("{other:?}"),
        }
        assert!(alike("orders", "order") && alike("Orders", "orders") && !alike("orders", "users"));
    }
}
