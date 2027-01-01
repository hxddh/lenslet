//! What a run did, worked out from its calls: how many it made and how many
//! AWS made because of them, what failed first and why, what it changed, and
//! the IAM permissions it needed. And how it spent its time: in AWS and out
//! of it, the slowest calls, each service, the retries the SDKs made, what
//! its functions spent, and how long AWS took to act on what the run did.
//! `run` draws it.

use std::sync::Arc;

use lenslet_core::access::Access;

use super::sidebar::service_title;
use crate::diagnosis::{Cause, Diagnosis, Explained};
use crate::{
    failures::Place,
    functions::Thrown,
    server::changes_resources,
    session::{Call, ResourceId, Run},
};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Summary {
    pub run: Option<Run>,
    pub calls: usize,
    pub internal: usize,
    pub failed: usize,
    pub unsupported: usize,
    /// What it changed, each once: the first call that did, its operation,
    /// and what it changed.
    pub changed: Vec<(usize, String, String)>,
    /// The IAM permissions its calls needed.
    pub permissions: Vec<Access>,
    /// What changed since the last run of the same command.
    pub compared: Option<Compared>,
    pub functions: Functions,
    pub retries: Retries,
    pub timing: Timing,
    /// The failures, grouped by what failed and how, most first.
    pub groups: Vec<FailureGroup>,
    /// The dead-letter queues holding messages: each one's name, how many it
    /// holds, and how many came since the run started.
    pub dead_letters: Vec<(ResourceId, u64, u64)>,
    /// Why it failed, and what to do.
    pub diagnosis: Option<crate::diagnosis::Diagnosis>,
    /// The diagnoses to show: the run's one, or one for each different
    /// reason its tests failed for.
    pub reasons: Vec<Reason>,
    /// Its failed tests no AWS call explains.
    pub unexplained: Vec<Failed>,
    /// Every failure is on that chain: they are one.
    pub one_cause: bool,
}

/// A test that failed, and the line of your code it failed at.
#[derive(Clone, Debug, PartialEq)]
pub struct Failed {
    pub name: String,
    pub place: Option<Place>,
}

/// A diagnosis as the window shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct Reason {
    /// The tests that failed for it, where the run's can be told apart.
    pub tests: Vec<Failed>,
    /// Else the line of your code the command's own error came from.
    pub place: Option<Place>,
    pub diagnosis: Diagnosis,
    /// What a function's code died of, where that is what failed.
    pub thrown: Option<Thrown>,
    /// Its chain, from what the run did to what failed first.
    pub chain: Vec<Step>,
    /// The failure at the bottom of the chain, in its own words.
    pub message: String,
}

impl Reason {
    fn of(diagnosis: Diagnosis, scope: &[&Arc<Call>]) -> Reason {
        let call = |seq: usize| scope.iter().find(|c| c.seq == seq);
        Reason {
            tests: Vec::new(),
            place: None,
            thrown: call(diagnosis.root)
                .filter(|_| matches!(diagnosis.cause, Cause::Other(_)) && !diagnosis.quiet())
                .and_then(|c| crate::functions::thrown(c))
                .map(|thrown| Thrown {
                    // (The file at hand may not be the code that ran.)
                    place: thrown.place.filter(|_| diagnosis.left.is_none()),
                    ..thrown
                }),
            chain: diagnosis
                .chain
                .iter()
                .filter_map(|&seq| call(seq))
                .map(|c| Step {
                    seq: c.seq,
                    service: c.service.clone(),
                    what: step(c),
                })
                .collect(),
            message: call(diagnosis.root)
                .and_then(|c| c.failure.as_ref()?.message.clone())
                .unwrap_or_default(),
            diagnosis,
        }
    }

    /// Whether `other` is the same reason, met again.
    fn same(&self, other: &Reason) -> bool {
        let steps = |r: &Reason| r.chain.iter().map(|s| s.what.clone()).collect::<Vec<_>>();
        let (a, b) = (&self.diagnosis, &other.diagnosis);
        self.message == other.message
            && (a.unsure, &a.region, &a.left) == (b.unsure, &b.region, &b.left)
            && match (&a.cause, &b.cause) {
                // (What it is like, and where it went, changes as calls go by.)
                (Cause::Missing(a), Cause::Missing(b)) => {
                    (&a.name, &a.bucket) == (&b.name, &b.bucket)
                }
                (a, b) => a == b && steps(self) == steps(other),
            }
    }
}

/// A call of the chain: which one, of what service, and what it was.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub seq: usize,
    pub service: String,
    pub what: String,
}

/// Failures of one operation with one error.
#[derive(Clone, Debug, PartialEq)]
pub struct FailureGroup {
    pub service: String,
    pub operation: String,
    pub code: String,
    pub count: usize,
}

/// The run's failures grouped by service, operation and error, most first.
fn groups(scope: &[&Arc<Call>]) -> Vec<FailureGroup> {
    let mut counts: std::collections::BTreeMap<(&str, &str, String), usize> = Default::default();
    for c in scope.iter().filter(|c| c.failed() && !c.unsupported) {
        let code = c
            .failure
            .as_ref()
            .map_or_else(|| c.status.to_string(), |f| f.code.clone());
        *counts.entry((&c.service, &c.operation, code)).or_default() += 1;
    }
    let mut groups: Vec<FailureGroup> = counts
        .into_iter()
        .map(|((service, operation, code), count)| FailureGroup {
            service: service.to_string(),
            operation: operation.to_string(),
            code,
            count,
        })
        .collect();
    groups.sort_by_key(|g| std::cmp::Reverse(g.count));
    groups
}

/// The dead-letter queues that hold messages, and how many came since
/// `run` started (all of them, for no run).
fn dead_letters(
    resources: &[crate::session::Group],
    run: Option<&Run>,
) -> Vec<(ResourceId, u64, u64)> {
    resources
        .iter()
        .filter(|g| g.service == "sqs")
        .flat_map(|g| g.items.iter())
        .filter(|q| q.dead_letter)
        .filter_map(|q| {
            let now = q.count?;
            let came = match run {
                Some(run) => {
                    let then = run
                        .dead_letters
                        .iter()
                        .find(|(id, _)| *id == q.key("sqs"))
                        .map_or(0, |(_, n)| *n);
                    now.saturating_sub(then)
                }
                None => now,
            };
            (came > 0).then(|| (q.key("sqs"), now, came))
        })
        .collect()
}

/// What the functions a run invoked spent, from their runs' `REPORT`s.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Functions {
    pub runs: usize,
    /// Runs that started a new instance.
    pub cold: usize,
    /// The slowest run: its call, and how long it took.
    pub slowest: Option<(usize, f64)>,
    /// The most memory a run used, and what it could use.
    pub memory: Option<(u64, u64)>,
    /// The first run that came near its timeout or its memory, and which.
    pub near: Option<(usize, bool)>,
}

/// The retries the SDKs made.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Retries {
    /// Attempts after the first.
    pub attempts: usize,
    /// SDK calls that took more than one attempt, and how many of those
    /// came through in the end.
    pub calls: usize,
    pub rescued: usize,
    /// Answers that said slow down.
    pub throttled: usize,
}

/// How the run spent its time.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Timing {
    /// Time with a call of the run's own in flight.
    pub in_aws_ms: u64,
    /// The slowest calls: each one's `seq`, what it was, and how long.
    pub slowest: Vec<(usize, String, u64)>,
    /// Each service, most called first.
    pub services: Vec<ServiceTime>,
    /// AWS still at work after the run's own last call was answered (a
    /// trigger, a delivery, a state machine): until its last call ended.
    pub tail_ms: u64,
    /// When the last call (including async work AWS ran) finished.
    pub all_end: Option<u64>,
    /// The longest AWS took to act on a call (a delivery, a trigger; not a
    /// function's own calls): the call it made, from what to what, and how
    /// long after.
    pub lag: Option<(usize, String, u64)>,
}

/// How long one service's calls took.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ServiceTime {
    pub name: String,
    pub calls: usize,
    pub failed: usize,
    pub p50: u64,
    pub p95: u64,
    pub max: u64,
}

/// The run's time in three: in the command itself (its own code, between
/// calls), in the calls it made, and AWS still at work after the command ended.
pub fn segments(run: Option<&Run>, timing: &Timing) -> Option<(u64, u64, u64)> {
    let run = run?;
    let ended = run.ended_ms?;
    let all = ended.saturating_sub(run.started_ms);
    let aws = timing.in_aws_ms.min(all);
    let after = timing.all_end.map_or(0, |end| end.saturating_sub(ended));
    Some((all - aws, aws, after))
}

/// An answer that says the caller is going too fast.
pub fn throttled(call: &Call) -> bool {
    call.throttled()
}

fn percentile_sorted(ms: &[u64], at: f64) -> u64 {
    if ms.is_empty() {
        return 0;
    }
    if (at - 0.5).abs() < f64::EPSILON && ms.len() % 2 == 0 {
        let mid = ms.len() / 2;
        return ms[mid - 1] + (ms[mid] - ms[mid - 1]) / 2;
    }
    let i = ((ms.len() as f64 - 1.0) * at).round().max(0.0) as usize;
    ms[i.min(ms.len() - 1)]
}

fn name(c: &Call) -> String {
    format!("{} {}", service_title(&c.service), c.operation)
}

/// A step of the chain in a few words: the operation and what it acted on,
/// and of an invocation only the function, as people speak of it.
fn step(c: &Call) -> String {
    let target = crate::diagnosis::name_of(c);
    match (crate::functions::invoked(c), target) {
        (Some((function, _)), _) => function.to_string(),
        (None, Some(target)) => format!("{} {target}", c.operation),
        (None, None) => c.operation.clone(),
    }
}

fn functions(scope: &[&Arc<Call>]) -> Functions {
    let mut f = Functions::default();
    for c in scope {
        let Some(r) = &c.function else { continue };
        f.runs += 1;
        f.cold += r.init_ms.is_some() as usize;
        if f.slowest.is_none_or(|(_, ms)| r.duration_ms > ms) {
            f.slowest = Some((c.seq, r.duration_ms));
        }
        if r.max_memory_mb > 0 && f.memory.is_none_or(|(used, _)| r.max_memory_mb > used) {
            f.memory = Some((r.max_memory_mb, r.memory_mb));
        }
        if f.near.is_none() && (r.near_timeout() || r.near_memory()) {
            f.near = Some((c.seq, r.near_timeout()));
        }
    }
    f
}

fn retries(scope: &[&Arc<Call>]) -> Retries {
    // Each SDK call: its last attempt so far, and whether it failed.
    let mut last: std::collections::HashMap<&str, (u32, bool)> = Default::default();
    for c in scope {
        if let (Some(id), Some(attempt)) = (c.invocation.as_deref(), c.attempt) {
            let entry = last.entry(id).or_insert((attempt, c.failed()));
            if attempt >= entry.0 {
                *entry = (attempt, c.failed());
            }
        }
    }
    let retried: Vec<_> = last.values().filter(|(a, _)| *a > 1).collect();
    Retries {
        attempts: scope.iter().filter(|c| c.is_retry()).count(),
        calls: retried.len(),
        rescued: retried.iter().filter(|(_, failed)| !failed).count(),
        throttled: scope.iter().filter(|c| throttled(c)).count(),
    }
}

fn timing(scope: &[&Arc<Call>]) -> Timing {
    // The run's own calls in flight, as one stretch where they overlap.
    let mut spans: Vec<(u64, u64)> = scope
        .iter()
        .filter(|c| !c.internal)
        .map(|c| (c.at_ms, c.at_ms.saturating_add(c.ms)))
        .collect();
    spans.sort_unstable();
    let mut in_aws_ms = 0;
    let mut open: Option<(u64, u64)> = None;
    for (start, end) in spans {
        match &mut open {
            Some((_, e)) if start <= *e => *e = (*e).max(end),
            _ => {
                if let Some((s, e)) = open {
                    in_aws_ms += e - s;
                }
                open = Some((start, end));
            }
        }
    }
    if let Some((s, e)) = open {
        in_aws_ms += e - s;
    }
    let mut slowest: Vec<&&Arc<Call>> = scope.iter().filter(|c| c.ms > 0).collect();
    slowest.sort_by_key(|c| std::cmp::Reverse(c.ms));
    let slowest = slowest
        .into_iter()
        .take(3)
        .map(|c| (c.seq, name(c), c.ms))
        .collect();
    let mut by_service: std::collections::BTreeMap<&str, (usize, usize, Vec<u64>)> =
        Default::default();
    for c in scope {
        let entry = by_service.entry(&c.service).or_default();
        entry.0 += 1;
        entry.1 += (c.failed() && !c.unsupported) as usize;
        entry.2.push(c.ms);
    }
    let mut services: Vec<_> = by_service
        .into_iter()
        .map(|(s, (calls, failed, mut ms))| {
            ms.sort_unstable();
            ServiceTime {
                name: s.to_string(),
                calls,
                failed,
                p50: percentile_sorted(&ms, 0.5),
                p95: percentile_sorted(&ms, 0.95),
                max: ms.last().copied().unwrap_or(0),
            }
        })
        .collect();
    services.sort_by_key(|s| std::cmp::Reverse(s.calls));
    let own_end = scope
        .iter()
        .filter(|c| !c.internal)
        .map(|c| c.at_ms.saturating_add(c.ms))
        .max();
    let all_end = scope.iter().map(|c| c.at_ms.saturating_add(c.ms)).max();
    let tail_ms = match (own_end, all_end) {
        (Some(own), Some(all)) => all.saturating_sub(own),
        _ => 0,
    };
    let at: std::collections::HashMap<u64, &Arc<Call>> = scope
        .iter()
        .filter(|c| c.id != 0)
        .map(|c| (c.id, *c))
        .collect();
    let lag = scope
        .iter()
        .filter(|c| c.internal)
        .filter_map(|c| {
            let parent = at.get(&c.parent?)?;
            // A trigger or a delivery, not a function's own call from its code.
            if crate::functions::invoked(parent).is_some() {
                return None;
            }
            let after = c.at_ms.checked_sub(parent.at_ms)?;
            Some((c.seq, format!("{} → {}", name(parent), name(c)), after))
        })
        .max_by_key(|l| l.2);
    Timing {
        in_aws_ms,
        slowest,
        services,
        tail_ms,
        all_end,
        lag,
    }
}

/// A run against the last one of the same command: whether the fix worked.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Compared {
    /// The tests that failed then and no longer do, those that fail now and
    /// did not, and those that fail for another reason.
    pub fixed: Vec<String>,
    pub new: Vec<String>,
    pub other: Vec<String>,
    /// How many failed both times.
    pub still: usize,
    /// The command itself, where its tests are not known.
    pub whole: Option<Whole>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Whole {
    /// It failed then, and went well now.
    Fixed,
    /// It went well then, and failed now.
    Broke,
    /// It failed both times: for the same reason, or for another.
    Same,
    Other,
}

/// What a reason comes to, to know it again in another run: names a run makes
/// up (`orders-7f3a`) differ each time.
fn known_by(why: &Diagnosis, calls: &[Arc<Call>]) -> String {
    let mut said = String::new();
    for c in why
        .chain
        .iter()
        .filter_map(|seq| calls.iter().find(|c| c.seq == *seq))
    {
        let target = c.target.as_deref().unwrap_or_default();
        said.push_str(&format!("{} {} ", c.service, c.operation));
        for word in target.split(|c: char| !c.is_alphanumeric()) {
            let made_up = word.contains(|c: char| c.is_ascii_digit());
            said.push_str(if made_up { "#" } else { word });
            said.push(' ');
        }
        said.push_str(c.failure.as_ref().map_or("", |f| &f.code));
        if let Some(what) = &c.undelivered {
            said.push_str(&crate::delivery::title(what, false).replace(char::is_numeric, "#"));
        }
        said.push('\n');
    }
    if let Cause::Quiet(quiet) = &why.cause {
        said.push_str(&quiet.title(false).replace(char::is_numeric, "#"));
    }
    if let Cause::Refused(refused) = &why.cause {
        said.push_str(refused.kind);
    }
    if let Some(left) = why.left_over() {
        said.push_str(&left.title(false).replace(char::is_numeric, "#"));
    }
    said
}

/// The test's own name, without where it is: what is typed to run it alone.
fn own_name(test: &str) -> &str {
    let name = test.split('[').next().unwrap_or(test);
    let name = name.rsplit(" › ").next().unwrap_or(name);
    let name = name.rsplit(" > ").next().unwrap_or(name);
    // (A sentence may hold a dot or a slash; a function's name does not.)
    match name.contains(' ') {
        true => name,
        false => name.rsplit(['.', '/']).next().unwrap_or(name),
    }
}

/// `run`, which `now` explains, against the last run before it of the same
/// command. One of only some of the tests is held against the last run that
/// had them fail. A command that was interrupted says nothing.
fn compared(
    calls: &[Arc<Call>],
    runs: &[Run],
    resources: &[crate::session::Group],
    run: &Run,
    now: &Explained,
) -> Option<Compared> {
    let over = |r: &Run| r.exit.is_some_and(|e| !matches!(e, -1 | 130));
    let command = run.command.trim_start();
    if !over(run) {
        return None;
    }
    let earlier = || runs.iter().rev().filter(|r| r.id < run.id && over(r));
    let explained = |r: &Run| crate::diagnosis::explain(calls, Some(r), runs, resources);
    let names = |e: &Explained| e.tests.iter().map(|t| t.name.clone()).collect::<Vec<_>>();
    let failing = names(now);
    let Some(before) = earlier().find(|r| r.command.trim_start() == command) else {
        // A few tests of a longer run, run alone.
        let then = earlier()
            .filter(|r| r.exit != Some(0) && !r.tests.is_empty())
            .find_map(|r| {
                let failed = r.tests.iter().filter(|t| t.failed()).map(|t| &t.name);
                let typed = |name: &&String| {
                    let own = own_name(name);
                    own.len() > 3 && command.contains(own)
                };
                let mut asked: Vec<String> = failed.filter(typed).cloned().collect();
                asked.dedup();
                (!asked.is_empty()).then_some(asked)
            })?;
        let (still, gone): (Vec<_>, Vec<_>) = then.into_iter().partition(|n| failing.contains(n));
        return Some(Compared {
            still: still.len(),
            // (Else it may not have run.)
            fixed: if run.exit == Some(0) {
                gone
            } else {
                Vec::new()
            },
            ..Compared::default()
        });
    };
    let then = explained(before);
    // Reasons are of calls: they are compared while both runs' are kept.
    let same = |a: &Option<Diagnosis>, b: &Option<Diagnosis>| match (a, b) {
        (Some(a), Some(b)) if !run.cut && !before.cut => {
            Some(known_by(a, calls) == known_by(b, calls))
        }
        _ => None,
    };
    let failed = names(&then);
    let (was, is) = (before.exit != Some(0), run.exit != Some(0));
    if failed.is_empty() && failing.is_empty() {
        let whole = match (was, is) {
            (false, false) => return None,
            (true, false) => Whole::Fixed,
            (false, true) => Whole::Broke,
            (true, true) => match same(&then.why, &now.why)? {
                true => Whole::Same,
                false => Whole::Other,
            },
        };
        return Some(Compared {
            whole: Some(whole),
            ..Compared::default()
        });
    }
    // One of them failed before it came to its tests.
    if was && failed.is_empty() || is && failing.is_empty() {
        return None;
    }
    let only = |a: &[String], b: &[String]| -> Vec<String> {
        a.iter().filter(|n| !b.contains(n)).cloned().collect()
    };
    let other = now
        .tests
        .iter()
        .filter(|t| {
            then.tests
                .iter()
                .find(|b| b.name == t.name)
                .is_some_and(|b| same(&b.why, &t.why) == Some(false))
        })
        .map(|t| t.name.clone())
        .collect();
    Some(Compared {
        fixed: only(&failed, &failing),
        new: only(&failing, &failed),
        other,
        still: failing.iter().filter(|n| failed.contains(n)).count(),
        whole: None,
    })
}

impl Summary {
    pub fn of(
        calls: &[Arc<Call>],
        run: Option<Run>,
        runs: &[Run],
        resources: &[crate::session::Group],
    ) -> Summary {
        let id = run.as_ref().map(|r| r.id);
        let scope: Vec<&Arc<Call>> = calls
            .iter()
            .filter(|c| id.is_none() || c.run == id)
            .collect();
        let explained = crate::diagnosis::explain(calls, run.as_ref(), runs, resources);
        let compared = run
            .as_ref()
            .and_then(|r| compared(calls, runs, resources, r, &explained));
        let diagnosis = explained.why;
        let mut reasons: Vec<Reason> = Vec::new();
        let mut unexplained = Vec::new();
        for test in explained.tests {
            let (why, also) = (test.why, test.also);
            let test = Failed {
                name: test.name,
                place: test.place,
            };
            let Some(why) = why else {
                unexplained.push(test);
                continue;
            };
            for why in std::iter::once(why).chain(also) {
                let reason = Reason::of(why, &scope);
                match reasons.iter_mut().find(|r| r.same(&reason)) {
                    Some(known) => known.tests.push(test.clone()),
                    None => reasons.push(Reason {
                        tests: vec![test.clone()],
                        ..reason
                    }),
                }
            }
        }
        if reasons.is_empty() {
            let place = run
                .as_ref()
                .filter(|r| r.tests.is_empty())
                .and_then(|r| crate::failures::last_place(&r.printed));
            for d in diagnosis.iter().chain(&explained.others) {
                let reason = Reason::of(d.clone(), &scope);
                if !reasons.iter().any(|r| r.same(&reason)) {
                    reasons.push(reason);
                }
            }
            // (Whose line it is, of several, is not known.)
            if let [only] = &mut reasons[..] {
                only.place = place;
            }
        }
        // What did not arrive is no call: only the diagnosis speaks of it.
        let scope: Vec<&Arc<Call>> = scope
            .into_iter()
            .filter(|c| c.undelivered.is_none())
            .collect();
        let mut changed = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for c in scope
            .iter()
            .filter(|c| changes_resources(c) && !c.unsupported)
        {
            let what = c
                .target
                .clone()
                .unwrap_or_else(|| service_title(&c.service));
            if seen.insert(what.clone()) {
                changed.push((c.seq, c.operation.clone(), what));
            }
        }
        let mut permissions: Vec<_> = scope
            .iter()
            .flat_map(|c| c.access.iter().cloned())
            .collect();
        permissions.sort();
        permissions.dedup();
        Summary {
            calls: scope.len(),
            internal: scope.iter().filter(|c| c.internal).count(),
            failed: scope
                .iter()
                .filter(|c| c.failed() && !c.unsupported)
                .count(),
            unsupported: scope.iter().filter(|c| c.unsupported).count(),
            changed,
            permissions,
            compared,
            functions: functions(&scope),
            retries: retries(&scope),
            timing: timing(&scope),
            groups: groups(&scope),
            dead_letters: dead_letters(resources, run.as_ref()),
            diagnosis: diagnosis.clone(),
            one_cause: diagnosis.as_ref().is_some_and(|d| {
                scope
                    .iter()
                    .filter(|c| c.failed() && !c.unsupported)
                    .all(|c| d.chain.contains(&c.seq))
            }),
            reasons,
            unexplained,
            run,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(id: u64, command: &str) -> Run {
        Run {
            id,
            command: command.into(),
            started_ms: id,
            ended_ms: Some(id + 1),
            exit: Some(0),
            ..Run::default()
        }
    }

    fn failed(run: u64, code: &str) -> Arc<Call> {
        let mut c = Call {
            seq: run as usize,
            service: "lambda".into(),
            ..Default::default()
        };
        c.run = Some(run);
        c.operation = "Invoke".into();
        c.target = Some("fn/resize".into());
        c.failure = Some(crate::session::Failure {
            code: code.into(),
            message: None,
            hint: None,
        });
        Arc::new(c)
    }

    /// What is said of the last of `runs` against the ones before it.
    fn since(calls: &[Arc<Call>], runs: &[Run]) -> Option<Compared> {
        let run = runs.last().unwrap();
        let now = crate::diagnosis::explain(calls, Some(run), runs, &[]);
        compared(calls, runs, &[], run, &now)
    }

    fn ended(id: u64, command: &str, exit: i32, printed: &str) -> Run {
        Run {
            exit: Some(exit),
            printed: printed.into(),
            ..run(id, command)
        }
    }

    #[test]
    fn says_whether_the_fix_worked_since_the_command_last_ran() {
        let whole = |c: Option<Compared>| c.and_then(|c| c.whole);
        let calls = vec![
            failed(1, "AccessDeniedException"),
            failed(3, "AccessDeniedException"),
            failed(4, "ValueError"),
        ];
        let mut runs = vec![ended(1, "make", 1, ""), ended(2, "ls", 0, "")];
        // No earlier run of `ls`.
        assert!(since(&calls, &runs).is_none());
        // What fails inside is expected where the command goes well.
        runs.push(ended(3, "make", 0, ""));
        assert_eq!(whole(since(&calls, &runs)), Some(Whole::Fixed));
        runs[2].exit = Some(1);
        assert_eq!(whole(since(&calls, &runs)), Some(Whole::Same));
        runs.push(ended(4, " make", 1, ""));
        assert_eq!(whole(since(&calls, &runs)), Some(Whole::Other));
        // Calls of the earlier run are no longer all kept: no comparison.
        runs[2].cut = true;
        assert!(since(&calls, &runs).is_none());
        runs[2].exit = Some(0);
        assert_eq!(whole(since(&calls, &runs)), Some(Whole::Broke));
        // One that was interrupted tells nothing.
        runs[3].exit = Some(130);
        assert!(since(&calls, &runs).is_none());
    }

    #[test]
    fn holds_each_test_against_itself() {
        let tests = |names: &[&str]| {
            Arc::new(
                names
                    .iter()
                    .map(|name| crate::suite::Test {
                        mark: 'F',
                        name: name.to_string(),
                        ..Default::default()
                    })
                    .collect::<Vec<_>>(),
            )
        };
        let of = |id, command, exit, names: &[&str]| Run {
            tests: tests(names),
            ..ended(id, command, exit, "")
        };
        let mut runs = vec![
            of(1, "pytest", 1, &["T.test_a", "test_b"]),
            of(2, "pytest", 1, &["test_b", "test_c"]),
        ];
        let c = since(&[], &runs).unwrap();
        assert_eq!(c.fixed, ["T.test_a"]);
        assert_eq!(c.new, ["test_c"]);
        assert_eq!((c.still, c.whole), (1, None));
        // One of them, run alone: only it is spoken of.
        runs.push(of(3, "pytest x.py::test_b", 0, &[]));
        assert_eq!(since(&[], &runs).unwrap().fixed, ["test_b"]);
        runs[2] = of(3, "pytest x.py::test_b", 1, &["test_b"]);
        let c = since(&[], &runs).unwrap();
        assert_eq!((c.fixed.len(), c.still), (0, 1));
        // It did not come to its tests: nothing is known of them.
        runs[2] = of(3, "pytest", 2, &[]);
        assert!(since(&[], &runs).is_none());
        runs[2] = of(3, "pytest", 0, &[]);
        assert_eq!(since(&[], &runs).unwrap().fixed, ["test_b", "test_c"]);
    }

    fn call(seq: usize, at_ms: u64, ms: u64) -> Call {
        Call {
            seq,
            id: seq as u64 + 1,
            service: "s3".into(),
            operation: "PutObject".into(),
            at_ms,
            ms,
            status: 200,
            ..Default::default()
        }
    }

    #[test]
    fn says_how_a_run_spent_its_time() {
        let mut lambda = call(2, 120, 900);
        lambda.service = "lambda".into();
        lambda.operation = "Invoke".into();
        lambda.internal = true;
        lambda.parent = Some(1);
        lambda.function = Some(crate::functions::Report {
            duration_ms: 880.0,
            init_ms: Some(200.0),
            memory_mb: 128,
            max_memory_mb: 120,
            ..Default::default()
        });
        let calls: Vec<Arc<Call>> = vec![
            Arc::new(call(0, 100, 50)),
            Arc::new(lambda),
            // Overlaps the first: counted once.
            Arc::new(call(1, 110, 60)),
            Arc::new(call(3, 1000, 10)),
        ];
        let scope: Vec<&Arc<Call>> = calls.iter().collect();
        let t = timing(&scope);
        assert_eq!(t.in_aws_ms, 70 + 10);
        assert_eq!(t.slowest[0].0, 2);
        let s3 = &t.services[0];
        assert_eq!((s3.name.as_str(), s3.calls, s3.failed), ("s3", 3, 0));
        assert_eq!((s3.p50, s3.p95, s3.max), (50, 60, 60));
        // The function ended 10 ms after the run's own last call.
        assert_eq!(t.tail_ms, 10);
        // When the command ended at 1200, async work had already finished at 1020: no tail after the command.
        let (local, aws, tail) = segments(
            Some(&Run {
                started_ms: 0,
                ended_ms: Some(1200),
                ..Default::default()
            }),
            &t,
        )
        .unwrap();
        assert_eq!((local, aws, tail), (1120, 80, 0));
        // When the command ended at 1015, AWS kept working 5 ms after the command exited.
        let (local, aws, tail) = segments(
            Some(&Run {
                started_ms: 0,
                ended_ms: Some(1015),
                ..Default::default()
            }),
            &t,
        )
        .unwrap();
        assert_eq!((local, aws, tail), (935, 80, 5));
        // The function began 20 ms after the call that caused it.
        assert_eq!(t.lag.as_ref().map(|l| l.2), Some(20));
        let f = functions(&scope);
        assert_eq!((f.runs, f.cold, f.memory), (1, 1, Some((120, 128))));
        assert_eq!(f.near, Some((2, false)));
    }

    #[test]
    fn counts_the_retries_and_whether_they_came_through() {
        let attempt = |seq, invocation: &str, attempt, code: Option<&str>| {
            let mut c = call(seq, 0, 1);
            c.invocation = Some(invocation.into());
            c.attempt = Some(attempt);
            c.failure = code.map(|code| crate::session::Failure {
                code: code.into(),
                message: None,
                hint: None,
            });
            if code.is_some() {
                c.status = 400;
            }
            Arc::new(c)
        };
        let calls = vec![
            attempt(0, "a", 1, Some("ThrottlingException")),
            attempt(1, "a", 2, None),
            attempt(2, "b", 1, Some("SlowDown")),
            attempt(3, "b", 2, Some("SlowDown")),
            attempt(4, "c", 1, None),
        ];
        let scope: Vec<&Arc<Call>> = calls.iter().collect();
        assert_eq!(
            retries(&scope),
            Retries {
                attempts: 2,
                calls: 2,
                rescued: 1,
                throttled: 3
            }
        );
    }

    #[test]
    fn groups_failures_by_what_failed_and_how() {
        let calls = vec![
            failed(1, "AccessDeniedException"),
            failed(1, "ValueError"),
            failed(1, "AccessDeniedException"),
        ];
        let scope: Vec<&Arc<Call>> = calls.iter().collect();
        let g = groups(&scope);
        assert_eq!(g.len(), 2);
        assert_eq!(
            (g[0].code.as_str(), g[0].count),
            ("AccessDeniedException", 2)
        );
        assert_eq!(g[1].count, 1);
    }

    #[test]
    fn says_what_went_to_a_dead_letter_queue_since_a_run_started() {
        let queue = |name: &str, count: u64, dead_letter: bool| crate::session::Resource {
            name: name.into(),
            id: name.into(),
            count: Some(count),
            dead_letter,
            ..Default::default()
        };
        let resources = vec![crate::session::Group {
            service: "sqs",
            items: vec![
                queue("orders", 4, false),
                queue("orders-dlq", 5, true),
                queue("old-dlq", 2, true),
            ],
        }];
        let mut r = run(1, "pytest");
        let id = |name: &str| ResourceId::new("sqs", None, name);
        r.dead_letters = vec![(id("orders-dlq"), 2), (id("old-dlq"), 2)];
        assert_eq!(
            dead_letters(&resources, Some(&r)),
            vec![(id("orders-dlq"), 5, 3)]
        );
        // Everything since Lenslet started: what each holds.
        assert_eq!(dead_letters(&resources, None).len(), 2);
    }
}
