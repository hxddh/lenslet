//! What a run did, above its calls: how it ended, how many calls it made and
//! how many AWS made because of them, the first thing that failed and why,
//! what it changed, and the IAM permissions it needed. And how it spent its
//! time: in AWS and out of it, the slowest calls, each service, the retries
//! the SDKs made, what its functions spent, and how long AWS took to act on
//! what the run did.

use std::sync::Arc;

use nsh_core::prelude::*;

use super::{Filter, Page, Ui, calls, sidebar::service_title, style::*, t, ts};
use crate::{
    resources::clock,
    server::changes_resources,
    session::{Call, ResourceId, Run},
};

#[derive(Clone, Debug, Default, PartialEq)]
struct Summary {
    run: Option<Run>,
    calls: usize,
    internal: usize,
    failed: usize,
    unsupported: usize,
    p95: u64,
    changed: Vec<String>,
    more_changed: usize,
    permissions: usize,
    /// What changed since the last run of the same command.
    compared: Option<Compared>,
    functions: Functions,
    retries: Retries,
    timing: Timing,
    /// The failures, grouped by what failed and how, most first.
    groups: Vec<FailureGroup>,
    /// The dead-letter queues holding messages: each one's name, how many it
    /// holds, and how many came since the run started.
    dead_letters: Vec<(ResourceId, u64, u64)>,
    /// Why it failed, and what to do.
    diagnosis: Option<crate::diagnosis::Diagnosis>,
    /// What each call of the diagnosis' chain was, by `seq`.
    chain: Vec<(usize, String)>,
    /// The failure at the bottom of the chain, in its own words.
    root_message: String,
}

/// Failures of one operation with one error.
#[derive(Clone, Debug, PartialEq)]
struct FailureGroup {
    service: String,
    operation: String,
    code: String,
    count: usize,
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
struct Functions {
    runs: usize,
    /// Runs that started a new instance.
    cold: usize,
    /// The slowest run: its call, and how long it took.
    slowest: Option<(usize, f64)>,
    /// The most memory a run used, and what it could use.
    memory: Option<(u64, u64)>,
    /// The first run that came near its timeout or its memory, and which.
    near: Option<(usize, bool)>,
}

/// The retries the SDKs made.
#[derive(Clone, Debug, Default, PartialEq)]
struct Retries {
    /// Attempts after the first.
    attempts: usize,
    /// SDK calls that took more than one attempt, and how many of those
    /// came through in the end.
    calls: usize,
    rescued: usize,
    /// Answers that said slow down.
    throttled: usize,
}

/// How the run spent its time.
#[derive(Clone, Debug, Default, PartialEq)]
struct Timing {
    /// Time with a call of the run's own in flight.
    in_aws_ms: u64,
    /// The slowest calls: each one's `seq`, what it was, and how long.
    slowest: Vec<(usize, String, u64)>,
    /// Each service, most called first.
    services: Vec<ServiceTime>,
    /// AWS still at work after the run's own last call was answered (a
    /// trigger, a delivery, a state machine): until its last call ended.
    tail_ms: u64,
    /// When the last call (including async work AWS ran) finished.
    all_end: Option<u64>,
    /// The longest AWS took to act on a call (a delivery, a trigger; not a
    /// function's own calls): the call it made, from what to what, and how
    /// long after.
    lag: Option<(usize, String, u64)>,
}

/// How long one service's calls took.
#[derive(Clone, Debug, Default, PartialEq)]
struct ServiceTime {
    name: String,
    calls: usize,
    failed: usize,
    p50: u64,
    p95: u64,
    max: u64,
}

/// The run's time in three: in the command itself (its own code, between
/// calls), in the calls it made, and AWS still at work after the command ended.
fn segments(run: Option<&Run>, timing: &Timing) -> Option<(u64, u64, u64)> {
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

fn p95(mut ms: Vec<u64>) -> u64 {
    ms.sort_unstable();
    percentile_sorted(&ms, 0.95)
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

/// The failures a run no longer has, and the ones it has anew, since the
/// last run of the same command: whether the fix worked.
#[derive(Clone, Debug, Default, PartialEq)]
struct Compared {
    /// Each with the call that failed so: in the run before, in this one.
    fixed: Vec<(String, usize)>,
    new: Vec<(String, usize)>,
    /// How many failures both have.
    still: usize,
}

/// The failures of the run `id`, each once: what failed, and how, and the
/// first call that failed so.
fn failures(calls: &[Arc<Call>], id: u64) -> std::collections::BTreeMap<String, usize> {
    let mut failures = std::collections::BTreeMap::new();
    for (what, seq) in calls
        .iter()
        .filter(|c| c.run == Some(id) && c.failed() && !c.unsupported)
        .map(|c| {
            let code = c
                .failure
                .as_ref()
                .map_or_else(|| c.status.to_string(), |f| f.code.clone());
            let target = c
                .target
                .as_deref()
                .map(|t| format!(" {t}"))
                .unwrap_or_default();
            (
                format!(
                    "{} {}{target} · {code}",
                    service_title(&c.service),
                    c.operation
                ),
                c.seq,
            )
        })
    {
        failures.entry(what).or_insert(seq);
    }
    failures
}

/// `run` against the last run before it of the same command, both over.
fn compared(calls: &[Arc<Call>], runs: &[Run], run: &Run) -> Option<Compared> {
    run.ended_ms?;
    let before = runs
        .iter()
        .filter(|r| {
            r.id < run.id
                && r.command.trim_start() == run.command.trim_start()
                && r.ended_ms.is_some()
        })
        .last()?;
    // A run whose calls are not all kept would show failures as fixed.
    if run.cut || before.cut {
        return None;
    }
    let (then, now) = (failures(calls, before.id), failures(calls, run.id));
    let only = |a: &std::collections::BTreeMap<String, usize>,
                b: &std::collections::BTreeMap<String, usize>| {
        a.iter()
            .filter(|(what, _)| !b.contains_key(*what))
            .map(|(what, seq)| (what.clone(), *seq))
            .collect()
    };
    Some(Compared {
        fixed: only(&then, &now),
        new: only(&now, &then),
        still: then.keys().filter(|what| now.contains_key(*what)).count(),
    })
}

impl Summary {
    fn of(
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
        let p95 = p95(scope.iter().map(|c| c.ms).collect());
        let diagnosis = crate::diagnosis::diagnose(calls, run.as_ref(), runs, resources);
        // The first few, in order, and how many more: a set, not a scan of
        // the list, so thousands of objects stay cheap.
        let mut changed: Vec<String> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for c in &scope {
            if changes_resources(c) && !c.unsupported {
                let what = c
                    .target
                    .clone()
                    .unwrap_or_else(|| format!("{} {}", service_title(&c.service), c.operation));
                if seen.insert(what.clone()) && changed.len() < 6 {
                    changed.push(what);
                }
            }
        }
        let more_changed = seen.len() - changed.len();
        let mut accesses: Vec<_> = scope
            .iter()
            .flat_map(|c| c.access.iter().cloned())
            .collect();
        accesses.sort();
        accesses.dedup();
        Summary {
            calls: scope.len(),
            internal: scope.iter().filter(|c| c.internal).count(),
            failed: scope
                .iter()
                .filter(|c| c.failed() && !c.unsupported)
                .count(),
            unsupported: scope.iter().filter(|c| c.unsupported).count(),
            p95,
            changed,
            more_changed,
            permissions: accesses.len(),
            compared: run.as_ref().and_then(|r| compared(calls, runs, r)),
            functions: functions(&scope),
            retries: retries(&scope),
            timing: timing(&scope),
            groups: groups(&scope),
            dead_letters: dead_letters(resources, run.as_ref()),
            diagnosis: diagnosis.clone(),
            chain: diagnosis
                .as_ref()
                .map(|d| {
                    d.chain
                        .iter()
                        .filter_map(|seq| scope.iter().find(|c| c.seq == *seq))
                        .map(|c| {
                            let mut what = name(c);
                            if let Some(target) = crate::diagnosis::name_of(c) {
                                what.push_str(&format!(" {target}"));
                            }
                            if c.failed() || c.unsupported {
                                let code = c
                                    .failure
                                    .as_ref()
                                    .map_or_else(|| c.status.to_string(), |f| f.code.clone());
                                what.push_str(&format!(" · {code}"));
                            }
                            (c.seq, what)
                        })
                        .collect()
                })
                .unwrap_or_default(),
            root_message: diagnosis
                .as_ref()
                .and_then(|d| scope.iter().find(|c| c.seq == d.root))
                .and_then(|c| c.failure.as_ref()?.message.clone())
                .unwrap_or_default(),
            run,
        }
    }
}

/// One line on what changed since the last run of the command; `None` when
/// neither run failed.
fn compared_line(c: &Compared) -> Option<String> {
    let names = |list: &[(String, usize)]| {
        let mut shown: Vec<&str> = list.iter().take(2).map(|(n, _)| n.as_str()).collect();
        if list.len() > 2 {
            shown.push("…");
        }
        shown.join(", ")
    };
    if c.fixed.is_empty() && c.new.is_empty() {
        return (c.still > 0).then(|| {
            ts(
                "Since the last run of this command: the same failures.",
                "与上次运行这条命令相比：失败相同。",
            )
        });
    }
    let mut parts = Vec::new();
    if !c.fixed.is_empty() {
        parts.push(format!(
            "{} {} ({})",
            c.fixed.len(),
            t("fixed", "个已修好"),
            names(&c.fixed)
        ));
    }
    if !c.new.is_empty() {
        parts.push(format!(
            "{} {} ({})",
            c.new.len(),
            t("new", "个新增"),
            names(&c.new)
        ));
    }
    if c.still > 0 {
        parts.push(format!("{} {}", c.still, t("still failing", "个仍失败")));
    }
    Some(format!(
        "{} {}",
        t(
            "Since the last run of this command:",
            "与上次运行这条命令相比："
        ),
        parts.join(t(", ", "，"))
    ))
}

pub fn summary(ui: Ui) -> impl IntoElement {
    let summary = computed(move || {
        let run = match ui.page.get() {
            Page::Run(id) => ui
                .snap
                .with(|s| s.runs.iter().find(|r| r.id == id).cloned()),
            _ => None,
        };
        ui.snap
            .with(|s| Summary::of(&s.calls, run, &s.runs, &s.resources))
    });
    let status = move || {
        summary.with(|s| match &s.run {
            None => (
                ts(
                    "Everything since Lenslet started",
                    "Lenslet 启动以来的全部调用",
                ),
                secondary_text(),
            ),
            Some(r) => {
                let when = clock(r.started_ms);
                match (r.exit, r.ended_ms) {
                    (Some(code), Some(end)) => {
                        let took = end.saturating_sub(r.started_ms);
                        let took = if took < 1000 {
                            format!("{took} ms")
                        } else {
                            format!("{:.1} s", took as f64 / 1000.0)
                        };
                        if code == 0 && s.failed == 0 {
                            (
                                format!("{} · {when} · {took}", t("Succeeded", "成功")),
                                green(),
                            )
                        } else if code == 0 {
                            (
                                format!(
                                    "{} · {when} · {took}",
                                    t("Finished, but calls failed", "已结束，但有调用失败")
                                ),
                                red(),
                            )
                        } else if code == -1 {
                            // The shell ended (exit, restart) before it said.
                            (
                                format!(
                                    "{} · {when} · {took}",
                                    t("Ended with the shell", "随 shell 结束")
                                ),
                                secondary_text(),
                            )
                        } else {
                            (
                                format!("{} {code} · {when} · {took}", t("Exited with", "退出码"),),
                                red(),
                            )
                        }
                    }
                    _ => (format!("{} · {when}", t("Running…", "运行中…")), accent()),
                }
            }
        })
    };
    let chip = move |label: Box<dyn Fn(&Summary) -> String>,
                     color: Box<dyn Fn(&Summary) -> AdaptiveColor>,
                     on_press: Box<dyn Fn()>| {
        let shown = {
            let label = std::rc::Rc::new(label);
            let l2 = label.clone();
            (move || summary.with(|s| !l2(s).is_empty()), label)
        };
        let (visible, label) = shown;
        let color = std::rc::Rc::new(color);
        let on_press = std::rc::Rc::new(on_press);
        when(visible, move || {
            let label = label.clone();
            let color = color.clone();
            let on_press = on_press.clone();
            text(move || summary.with(|s| label(s)))
                .text_size(small())
                .text_color(move || summary.with(|s| color(s)))
                .px(px(8.0))
                .py(px(2.0))
                .rounded(px(10.0))
                .bg(fill_bg())
                .on_press(move || on_press())
        })
    };
    let count = |n: usize, one: &'static str, many: &'static str, zh: &'static str| -> String {
        match n {
            0 => String::new(),
            1 if super::lang().get() == super::Lang::En => format!("1 {one}"),
            n if super::lang().get() == super::Lang::En => format!("{n} {many}"),
            n => format!("{n} {zh}"),
        }
    };
    let chips = view()
        .flex_row()
        .flex_wrap()
        .gap(px(6.0))
        .child(chip(
            Box::new(move |s| count(s.calls, "call", "calls", "次调用")),
            Box::new(|_| secondary_text()),
            Box::new(move || ui.filter.set(Filter::All)),
        ))
        .child(chip(
            Box::new(move |s| count(s.internal, "call by AWS", "calls by AWS", "次由 AWS 发起")),
            Box::new(|_| accent()),
            Box::new(|| {}),
        ))
        .child(chip(
            Box::new(move |s| count(s.failed, "failed", "failed", "次失败")),
            Box::new(|_| red()),
            Box::new(move || ui.filter.set(Filter::Failed)),
        ))
        .child(chip(
            Box::new(move |s| count(s.unsupported, "not emulated", "not emulated", "次未模拟")),
            Box::new(|_| orange()),
            Box::new(move || ui.filter.set(Filter::NotEmulated)),
        ))
        .child(chip(
            Box::new(|s| {
                if s.calls > 0 {
                    format!("p95 {} ms", s.p95)
                } else {
                    String::new()
                }
            }),
            Box::new(|_| secondary_text()),
            Box::new(|| {}),
        ))
        .child(chip(
            Box::new(move |s| {
                let r = &s.retries;
                let mut line = count(r.attempts, "retry", "retries", "次重试");
                if r.calls > 0 && super::lang().get() == super::Lang::Zh {
                    line.push_str(&format!("（{} 次后成功）", r.rescued));
                } else if r.calls > 0 {
                    line.push_str(&format!(" ({} came through)", r.rescued));
                }
                if r.throttled > 0 {
                    if !line.is_empty() {
                        line.push_str(" · ");
                    }
                    line.push_str(&count(r.throttled, "throttled", "throttled", "次被限流"));
                }
                line
            }),
            Box::new(|_| orange()),
            Box::new(move || ui.filter.set(Filter::Retried)),
        ));
    // Whether the fix worked: what changed since this command last ran.
    let since = when(
        move || summary.with(|s| s.compared.as_ref().and_then(compared_line).is_some()),
        move || {
            text(move || {
                summary.with(|s| {
                    s.compared
                        .as_ref()
                        .and_then(compared_line)
                        .unwrap_or_default()
                })
            })
            .text_size(body())
            .text_color(secondary_text())
            .selectable(true)
        },
    );
    let changed = when(
        move || summary.with(|s| !s.changed.is_empty()),
        move || {
            view()
                .flex_row()
                .gap(px(8.0))
                .child(
                    text(move || ts("Changed", "改动"))
                        .text_size(small())
                        .text_color(secondary_text())
                        .w(px(72.0)),
                )
                .child(
                    text(move || {
                        summary.with(|s| {
                            let mut line = s.changed.join(",  ");
                            if s.more_changed > 0 {
                                line.push_str(&format!("  +{}", s.more_changed));
                            }
                            line
                        })
                    })
                    .flex_1()
                    .text_size(small())
                    .font_family(MONO),
                )
        },
    );
    let permissions = when(
        move || summary.with(|s| s.permissions > 0),
        move || {
            view()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(
                    text(move || ts("Needs", "需要"))
                        .text_size(small())
                        .text_color(secondary_text())
                        .w(px(72.0)),
                )
                .child(
                    text(move || {
                        let n = summary.with(|s| s.permissions);
                        if super::lang().get() == super::Lang::Zh {
                            format!("{n} 项 IAM 权限")
                        } else if n == 1 {
                            "1 IAM permission".into()
                        } else {
                            format!("{n} IAM permissions")
                        }
                    })
                    .text_size(small()),
                )
                .child(push_button(
                    || ts("Copy Policy", "复制策略"),
                    move || ui.copy(ui.policy(), "Copied the IAM policy", "已复制 IAM 策略"),
                ))
                .child(push_button(
                    || ts("Save…", "保存…"),
                    move || ui.save_policy(),
                ))
        },
    );
    // A labelled line of the summary, as Changed and Needs are.
    let line = |label: fn() -> String, content: AnyElement| {
        view()
            .flex_row()
            .items_center()
            .flex_wrap()
            .gap(px(8.0))
            .child(
                text(label)
                    .text_size(small())
                    .text_color(secondary_text())
                    .w(px(72.0)),
            )
            .child(content)
    };
    // A part of a line that opens what it names.
    let link = move |label: Box<dyn Fn(&Summary) -> String>, on_press: Box<dyn Fn(&Summary)>| {
        nsh_base::button()
            .on_press(move || summary.with_untracked(|s| on_press(s)))
            .rounded(radius())
            .hover(|s| s.bg(hover_bg()))
            .child(
                text(move || summary.with(|s| label(s)))
                    .text_size(small())
                    .text_color(accent()),
            )
    };
    // The failures and fixes the comparison names, each opening its call.
    let compared_calls = when(
        move || {
            summary.with(|s| {
                s.compared
                    .as_ref()
                    .is_some_and(|c| !c.fixed.is_empty() || !c.new.is_empty())
            })
        },
        move || {
            let entry = |new: bool, i: usize| {
                when(
                    move || {
                        summary.with(|s| {
                            s.compared.as_ref().is_some_and(|c| {
                                if new {
                                    c.new.len() > i
                                } else {
                                    c.fixed.len() > i
                                }
                            })
                        })
                    },
                    move || {
                        link(
                            Box::new(move |s| {
                                let c = s.compared.as_ref();
                                let list = c.map(|c| if new { &c.new } else { &c.fixed });
                                list.and_then(|l| l.get(i))
                                    .map(|(what, _)| {
                                        format!(
                                            "{} {what}",
                                            if new {
                                                t("New:", "新增：")
                                            } else {
                                                t("Fixed:", "已修好：")
                                            }
                                        )
                                    })
                                    .unwrap_or_default()
                            }),
                            Box::new(move |s| {
                                let c = s.compared.as_ref();
                                let list = c.map(|c| if new { &c.new } else { &c.fixed });
                                if let Some((_, seq)) = list.and_then(|l| l.get(i)) {
                                    ui.show_call(*seq);
                                }
                            }),
                        )
                    },
                )
            };
            view()
                .flex_row()
                .flex_wrap()
                .gap(px(8.0))
                .child(entry(true, 0))
                .child(entry(true, 1))
                .child(entry(true, 2))
                .child(entry(false, 0))
                .child(entry(false, 1))
                .child(entry(false, 2))
        },
    );
    // The failures grouped: what failed how often, each listing its calls.
    let failure_groups = when(
        move || {
            summary.with(|s| s.groups.len() > 1 || s.groups.first().is_some_and(|g| g.count > 1))
        },
        move || {
            let group = |i: usize| {
                when(
                    move || summary.with(|s| s.groups.len() > i),
                    move || {
                        link(
                            Box::new(move |s| {
                                s.groups
                                    .get(i)
                                    .map(|g| {
                                        format!(
                                            "{} {} · {} ×{}",
                                            service_title(&g.service),
                                            g.operation,
                                            g.code,
                                            g.count
                                        )
                                    })
                                    .unwrap_or_default()
                            }),
                            Box::new(move |s| {
                                if let Some(g) = s.groups.get(i) {
                                    ui.filter.set(Filter::Failed);
                                    ui.service.set(Some(g.service.clone()));
                                    ui.query.set(g.code.clone());
                                }
                            }),
                        )
                    },
                )
            };
            let mut parts = view().flex_row().flex_wrap().gap(px(6.0)).flex_1();
            for i in 0..5 {
                parts = parts.child(group(i));
            }
            parts = parts.child(
                text(move || {
                    summary.with(|s| match s.groups.len() {
                        n if n > 5 => format!("+{}", n - 5),
                        _ => String::new(),
                    })
                })
                .text_size(small())
                .text_color(secondary_text()),
            );
            line(|| ts("Failures", "失败"), parts.into_element())
        },
    );
    // Messages that went to a dead-letter queue: an asynchronous failure's
    // last stop.
    let dead_letters = when(
        move || summary.with(|s| !s.dead_letters.is_empty()),
        move || {
            let queue = |i: usize| {
                when(
                    move || summary.with(|s| s.dead_letters.len() > i),
                    move || {
                        link(
                            Box::new(move |s| {
                                let in_run = s.run.is_some();
                                s.dead_letters
                                    .get(i)
                                    .map(|(name, holds, came)| {
                                        match (in_run, super::lang().get()) {
                                            (true, super::Lang::Zh) => {
                                                format!("运行开始后有 {came} 条消息进入 {name}")
                                            }
                                            (true, super::Lang::En) => format!(
                                                "{came} message{} went to {name} since the run started",
                                                if *came == 1 { "" } else { "s" }
                                            ),
                                            (false, super::Lang::Zh) => {
                                                format!("{name} 中有 {holds} 条消息")
                                            }
                                            (false, super::Lang::En) => format!(
                                                "{name} holds {holds} message{}",
                                                if *holds == 1 { "" } else { "s" }
                                            ),
                                        }
                                    })
                                    .unwrap_or_default()
                            }),
                            Box::new(move |s| {
                                if let Some((name, ..)) = s.dead_letters.get(i) {
                                    ui.page.set(Page::Resource(name.clone()));
                                }
                            }),
                        )
                    },
                )
            };
            let mut parts = view().flex_row().flex_wrap().gap(px(6.0)).flex_1();
            for i in 0..4 {
                parts = parts.child(queue(i));
            }
            line(|| ts("Dead letters", "死信"), parts.into_element())
        },
    );
    let took = |ms: u64| crate::functions::ms_label(ms as f64);
    // In AWS and out of it, the slowest calls, how long AWS took to act.
    let time = when(
        move || summary.with(|s| s.calls > 0),
        move || {
            let slow = |i: usize| {
                when(
                    move || summary.with(|s| s.timing.slowest.len() > i),
                    move || {
                        link(
                            Box::new(move |s| {
                                s.timing
                                    .slowest
                                    .get(i)
                                    .map(|(_, what, ms)| format!("{what} {}", took(*ms)))
                                    .unwrap_or_default()
                            }),
                            Box::new(move |s| {
                                if let Some((seq, ..)) = s.timing.slowest.get(i) {
                                    ui.show_call(*seq);
                                }
                            }),
                        )
                    },
                )
            };
            line(
                || ts("Time", "耗时"),
                view()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.0))
                    .flex_1()
                    .child(
                        text(move || {
                            summary.with(|s| {
                                match s
                                    .run
                                    .as_ref()
                                    .and_then(|r| Some(r.ended_ms?.saturating_sub(r.started_ms)))
                                {
                                    Some(all) if super::lang().get() == super::Lang::Zh => {
                                        let aws = took(s.timing.in_aws_ms.min(all));
                                        format!("{} 中 {aws} 在 AWS 调用里 · 最慢：", took(all))
                                    }
                                    Some(all) => {
                                        let aws = took(s.timing.in_aws_ms.min(all));
                                        format!("{aws} of {} in AWS calls · slowest:", took(all))
                                    }
                                    None => format!(
                                        "{} {}",
                                        took(s.timing.in_aws_ms),
                                        t("in AWS calls · slowest:", "在 AWS 调用里 · 最慢：")
                                    ),
                                }
                            })
                        })
                        .text_size(small()),
                    )
                    .child(slow(0))
                    .child(slow(1))
                    .child(slow(2))
                    .child(when(
                        move || summary.with(|s| s.timing.lag.is_some()),
                        move || {
                            link(
                                Box::new(move |s| {
                                    s.timing
                                        .lag
                                        .as_ref()
                                        .map(|(_, what, ms)| match super::lang().get() {
                                            super::Lang::Zh => {
                                                format!(
                                                    "· AWS 最晚在 {} 后才处理（{what}）",
                                                    took(*ms)
                                                )
                                            }
                                            super::Lang::En => {
                                                format!(
                                                    "· AWS acted up to {} later ({what})",
                                                    took(*ms)
                                                )
                                            }
                                        })
                                        .unwrap_or_default()
                                }),
                                Box::new(move |s| {
                                    if let Some((seq, ..)) = s.timing.lag {
                                        ui.show_call(seq);
                                    }
                                }),
                            )
                        },
                    ))
                    .into_element(),
            )
        },
    );
    // Each service the run called, as a strip: its calls, its median as a
    // bar, the p95 and the slowest as the line past it, all on one scale.
    // Click one to list its calls.
    let services = when(
        move || summary.with(|s| s.timing.services.len() > 1),
        move || {
            let service = |i: usize| {
                when(
                    move || summary.with(|s| s.timing.services.len() > i),
                    move || {
                        let get = move |f: fn(&ServiceTime, u64) -> f32| {
                            move || {
                                summary.with(|s| {
                                    let most = s
                                        .timing
                                        .services
                                        .iter()
                                        .map(|x| x.max)
                                        .max()
                                        .unwrap_or(1)
                                        .max(1);
                                    s.timing.services.get(i).map(|x| f(x, most)).unwrap_or(0.0)
                                })
                            }
                        };
                        nsh_base::button()
                            .on_press(move || {
                                summary.with_untracked(|s| {
                                    if let Some(service) = s.timing.services.get(i) {
                                        ui.service.set(Some(service.name.clone()));
                                    }
                                })
                            })
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .h(px(18.0))
                            .px(px(4.0))
                            .rounded(radius())
                            .hover(|s| s.bg(hover_bg()))
                            .child(
                                text(move || {
                                    summary.with(|s| {
                                        s.timing
                                            .services
                                            .get(i)
                                            .map(|x| {
                                                format!("{} {}", service_title(&x.name), x.calls)
                                            })
                                            .unwrap_or_default()
                                    })
                                })
                                .w(px(120.0))
                                .text_size(small())
                                .text_color(move || {
                                    if summary.with(|s| {
                                        s.timing.services.get(i).is_some_and(|x| x.failed > 0)
                                    }) {
                                        red()
                                    } else {
                                        label_text()
                                    }
                                }),
                            )
                            .child(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .w(px(220.0))
                                    .h(px(10.0))
                                    .child(
                                        view()
                                            .flex_grow(get(|x, m| {
                                                (x.p50 as f32 / m as f32).max(0.01)
                                            }))
                                            .h(px(8.0))
                                            .rounded(px(2.0))
                                            .bg(accent()),
                                    )
                                    .child(
                                        view()
                                            .flex_grow(get(|x, m| {
                                                (x.p95.saturating_sub(x.p50) as f32 / m as f32)
                                                    .max(0.0)
                                            }))
                                            .h(px(3.0))
                                            .bg(accent().opacity(0.6)),
                                    )
                                    .child(
                                        view()
                                            .flex_grow(get(|x, m| {
                                                (x.max.saturating_sub(x.p95) as f32 / m as f32)
                                                    .max(0.0)
                                            }))
                                            .h(px(1.0))
                                            .bg(accent().opacity(0.4)),
                                    )
                                    .child(view().flex_grow(get(|x, m| {
                                        (m.saturating_sub(x.max) as f32 / m as f32).max(0.0)
                                    }))),
                            )
                            .child(
                                text(move || {
                                    summary.with(|s| {
                                        s.timing
                                            .services
                                            .get(i)
                                            .map(|x| {
                                                let mut part = format!(
                                                    "p50 {} · p95 {} · max {}",
                                                    took(x.p50),
                                                    took(x.p95),
                                                    took(x.max)
                                                );
                                                if x.failed > 0 {
                                                    part.push_str(&format!(
                                                        " · {} {}",
                                                        x.failed,
                                                        t("failed", "失败")
                                                    ));
                                                }
                                                part
                                            })
                                            .unwrap_or_default()
                                    })
                                })
                                .text_size(small())
                                .text_color(secondary_text()),
                            )
                    },
                )
            };
            let mut rows = view().gap(px(1.0)).flex_1();
            for i in 0..8 {
                rows = rows.child(service(i));
            }
            line(|| ts("Services", "服务"), rows.into_element())
        },
    );
    // The run's time in three, as one bar: the command itself, the AWS
    // calls it waited on, and AWS still at work after them.
    let run_time = when(
        move || {
            summary.with(|s| {
                segments(s.run.as_ref(), &s.timing).is_some_and(|(l, a, t)| l + a + t > 0)
            })
        },
        move || {
            let share = move |pick: fn((u64, u64, u64)) -> u64| {
                move || {
                    summary.with(|s| {
                        segments(s.run.as_ref(), &s.timing)
                            .map(|seg| pick(seg) as f32)
                            .unwrap_or(0.0)
                    })
                }
            };
            let piece = move |pick: fn((u64, u64, u64)) -> u64, color: AdaptiveColor| {
                view().flex_grow(share(pick)).h(px(8.0)).bg(color)
            };
            line(
                || ts("Run time", "运行时间"),
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .flex_1()
                    .child(
                        view()
                            .flex_row()
                            .w(px(220.0))
                            .h(px(8.0))
                            .rounded(px(3.0))
                            .overflow_hidden()
                            .child(piece(|s| s.0, tertiary_text().opacity(0.5)))
                            .child(piece(|s| s.1, accent()))
                            .child(piece(|s| s.2, orange().opacity(0.7))),
                    )
                    .child(
                        text(move || {
                            summary.with(|s| {
                                let Some((local, aws, tail)) = segments(s.run.as_ref(), &s.timing)
                                else {
                                    return String::new();
                                };
                                let mut parts = vec![
                                    format!("{} {}", t("local", "本地"), took(local)),
                                    format!("{} {}", t("AWS", "AWS"), took(aws)),
                                ];
                                if tail > 0 {
                                    parts.push(format!("{} {}", t("after", "之后"), took(tail)));
                                }
                                parts.join(" · ")
                            })
                        })
                        .text_size(small())
                        .text_color(secondary_text()),
                    )
                    .into_element(),
            )
        },
    );
    // What the run's functions spent, from their REPORTs.
    let functions = when(
        move || summary.with(|s| s.functions.runs > 0),
        move || {
            line(
                || ts("Functions", "函数"),
                view()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.0))
                    .flex_1()
                    .child(link(
                        Box::new(move |s| {
                            let f = &s.functions;
                            let zh = super::lang().get() == super::Lang::Zh;
                            let mut parts = vec![if zh {
                                format!("运行 {} 次", f.runs)
                            } else if f.runs == 1 {
                                "1 run".into()
                            } else {
                                format!("{} runs", f.runs)
                            }];
                            match (f.cold, zh) {
                                (0, _) => {}
                                (n, true) => parts.push(format!("冷启动 {n} 次")),
                                (1, false) => parts.push("1 cold start".into()),
                                (n, false) => parts.push(format!("{n} cold starts")),
                            }
                            if let Some((_, ms)) = f.slowest {
                                parts.push(format!(
                                    "{} {}",
                                    t("slowest", "最慢"),
                                    crate::functions::ms_label(ms)
                                ));
                            }
                            if let Some((used, of)) = f.memory {
                                parts.push(format!("{} {used} / {of} MB", t("memory", "内存峰值")));
                            }
                            parts.join(" · ")
                        }),
                        Box::new(move |s| {
                            if let Some((seq, _)) = s.functions.slowest {
                                ui.show_call(seq);
                            }
                        }),
                    ))
                    .child(when(
                        move || summary.with(|s| s.functions.near.is_some()),
                        move || {
                            nsh_base::button()
                                .on_press(move || {
                                    if let Some((seq, _)) =
                                        summary.with_untracked(|s| s.functions.near)
                                    {
                                        ui.show_call(seq);
                                    }
                                })
                                .flex_row()
                                .items_center()
                                .gap(px(4.0))
                                .rounded(radius())
                                .hover(|s| s.bg(hover_bg()))
                                .child(icon_colored(Icon::Warning, 12.0, orange()))
                                .child(
                                    text(move || {
                                        summary.with(|s| match s.functions.near {
                                            Some((_, true)) => ts(
                                                "A run came near its timeout",
                                                "有一次运行接近超时",
                                            ),
                                            Some((_, false)) => ts(
                                                "A run came near its memory size",
                                                "有一次运行接近内存上限",
                                            ),
                                            None => String::new(),
                                        })
                                    })
                                    .text_size(small())
                                    .text_color(orange()),
                                )
                        },
                    ))
                    .into_element(),
            )
        },
    );
    // Some of the run's calls are no longer kept.
    let cut = when(
        move || summary.with(|s| s.run.as_ref().is_some_and(|r| r.cut)),
        move || {
            text(move || {
                ts(
                    "The run's first calls are no longer kept (the list keeps the latest 20,000): this is what the rest did.",
                    "这次运行最早的调用已不再保留（列表只保留最近 20,000 次）：以下是其余调用的情况。",
                )
            })
            .text_size(small())
            .text_color(orange())
        },
    );
    let rewind = when(
        move || {
            summary.with(|s| {
                s.run
                    .as_ref()
                    .is_some_and(|r| r.ended_ms.is_some() && !r.undone)
            })
        },
        move || {
            nsh_base::button()
                .on_press(move || {
                    if let Some(id) = summary.with_untracked(|s| s.run.as_ref().map(|r| r.id)) {
                        ui.rewind(id, false);
                    }
                })
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .px(px(8.0))
                .h(px(22.0))
                .rounded(radius())
                .hover(|s| s.bg(hover_bg()))
                .child(icon(Icon::NewAccount, 13.0))
                .child(text(move || ts("Rewind to Before", "回到运行之前")).text_size(small()))
        },
    );
    // After a fix: back to before the run, and run it again.
    let again = when(
        move || {
            summary.with(|s| {
                s.run
                    .as_ref()
                    .is_some_and(|r| r.ended_ms.is_some() && !r.undone)
            })
        },
        move || {
            nsh_base::button()
                .on_press(move || {
                    if let Some(id) = summary.with_untracked(|s| s.run.as_ref().map(|r| r.id)) {
                        ui.rewind(id, true);
                    }
                })
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .px(px(8.0))
                .h(px(22.0))
                .rounded(radius())
                .bg(fill_bg())
                .hover(|s| s.bg(hover_bg()))
                .child(icon(Icon::Restart, 13.0))
                .child(
                    text(move || ts("Rewind and Run Again", "回到之前并再运行")).text_size(small()),
                )
        },
    );
    view()
        .px(px(16.0))
        .pt(px(12.0))
        .pb(px(10.0))
        .gap(px(8.0))
        .child(
            view()
                .flex_row()
                .items_center()
                .child(
                    text(move || status().0)
                        .flex_1()
                        .text_size(small())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(move || status().1),
                )
                .child(rewind)
                .child(again),
        )
        .child(chips)
        .child(cut)
        .child(since)
        .child(compared_calls)
        .child(why(ui, summary))
        .child(local_fixes(ui))
        .child(failure_groups)
        .child(dead_letters)
        .child(time)
        .child(run_time)
        .child(functions)
        .child(services)
        .child(changed)
        .child(permissions)
}

/// What Lenslet changed in the account that stands, each with the code that
/// makes it yours and a way to take it back; and, briefly, the ones your
/// code took over. Not there while there are none.
fn local_fixes(ui: Ui) -> impl IntoElement {
    let overrides = computed(move || ui.snap.with(|s| (s.overrides.clone(), s.retired.clone())));
    let what = |o: &crate::session::Override| match &o.what {
        crate::session::OverrideKind::Grant { role, allowed } => {
            let mut actions: Vec<&str> = allowed.iter().map(|a| a.action.as_str()).collect();
            actions.sort_unstable();
            actions.dedup();
            format!("{role}: {} {}", t("allowed", "允许"), actions.join(", "))
        }
        crate::session::OverrideKind::Fix {
            target,
            setting,
            value,
        } => format!("{target}: {setting} = {value}"),
    };
    when(
        move || overrides.with(|(o, r)| !o.is_empty() || !r.is_empty()),
        move || {
            let item = move |o: ReadSignal<crate::session::Override>| {
                let key = o.get_untracked().key;
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(view().w(px(6.0)).h(px(6.0)).rounded(px(3.0)).bg(orange()))
                    .child(
                        text(move || what(&o.get()))
                            .flex_1()
                            .text_size(small())
                            .font_family(MONO)
                            .truncate(),
                    )
                    .child(push_button(
                        || ts("Copy Code", "复制代码"),
                        move || ui.copy(o.get_untracked().snippet(), "Copied", "已复制"),
                    ))
                    .child(push_button(
                        || ts("Take Back", "撤回"),
                        move || ui.revert(key.clone()),
                    ))
            };
            let retired = move |o: ReadSignal<crate::session::Override>| {
                text(move || {
                    format!(
                        "{} {}",
                        what(&o.get()),
                        t(
                            "— your code sets it now: Lenslet's change retired",
                            "—— 代码已自己设置：Lenslet 的改动已退役"
                        )
                    )
                })
                .text_size(small())
                .text_color(tertiary_text())
            };
            view()
                .gap(px(4.0))
                .p(px(10.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(move || {
                    if overrides.with(|(o, _)| o.is_empty()) {
                        separator()
                    } else {
                        orange().opacity(0.5)
                    }
                })
                .child(when(
                    move || overrides.with(|(o, _)| !o.is_empty()),
                    move || {
                        text(move || {
                            ts(
                                "Active local fixes: Lenslet changed these, not your code. Copy the code to make one yours.",
                                "生效中的本地修复：这些是 Lenslet 改的，不是代码改的。复制代码即可变成代码自己的。",
                            )
                        })
                        .text_size(small())
                        .text_color(secondary_text())
                    },
                ))
                .child(each(
                    move || overrides.with(|(o, _)| o.as_ref().clone()),
                    |o: &crate::session::Override| o.key.clone(),
                    move |o, _| item(o),
                ))
                .child(each(
                    move || overrides.with(|(_, r)| r.as_ref().clone()),
                    |o: &crate::session::Override| o.key.clone(),
                    move |o, _| retired(o),
                ))
        },
    )
}

/// Why the run failed: the chain from what it did to the failure at the
/// bottom, what that failure says, and what to do about it.
fn why(ui: Ui, summary: Memo<Summary>) -> impl IntoElement {
    use crate::diagnosis::Cause;
    let cause = move || summary.with(|s| s.diagnosis.as_ref().map(|d| d.cause.clone()));
    let step = move |i: usize| {
        when(
            move || summary.with(|s| s.chain.len() > i),
            move || {
                nsh_base::button()
                    .on_press(move || {
                        if let Some(seq) = summary.with_untracked(|s| s.chain.get(i).map(|c| c.0)) {
                            ui.show_call(seq);
                        }
                    })
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .rounded(radius())
                    .hover(|s| s.bg(hover_bg()))
                    .child(
                        text(move || if i == 0 { String::new() } else { "→".into() })
                            .text_size(small())
                            .text_color(secondary_text()),
                    )
                    .child(
                        text(move || {
                            summary
                                .with(|s| s.chain.get(i).map(|c| c.1.clone()).unwrap_or_default())
                        })
                        .text_size(small())
                        .text_color(move || {
                            let last = summary.with(|s| i + 1 == s.chain.len());
                            if last { red() } else { accent() }
                        }),
                    )
            },
        )
    };
    let mut chain = view().flex_row().flex_wrap().items_center().gap(px(4.0));
    for i in 0..8 {
        chain = chain.child(step(i));
    }
    // What the failure at the bottom says, in a sentence.
    let said = move || {
        let zh = super::lang().get() == super::Lang::Zh;
        match cause() {
            Some(Cause::NotAllowed { role, accesses }) => {
                let actions: Vec<String> = accesses.iter().map(|a| a.action.clone()).collect();
                let role = role.unwrap_or_else(|| t("the caller", "调用者").into());
                if zh {
                    format!("{role} 没有任何策略允许 {}。", actions.join("、"))
                } else {
                    format!("No policy of {role} allows {}.", actions.join(", "))
                }
            }
            Some(Cause::KeptFromRole { role, denial }) => {
                use lenslet_core::problem::Denial;
                let role = role.unwrap_or_else(|| t("the caller", "调用者").into());
                let what = match (denial, zh) {
                    (Denial::Denied, false) => "an explicit Deny in a policy of",
                    (Denial::Denied, true) => "显式 Deny 拒绝了",
                    (Denial::Boundary, false) => "the permissions boundary of",
                    (Denial::Boundary, true) => "权限边界不允许",
                    (_, false) => "the session policy of",
                    (_, true) => "会话策略不允许",
                };
                if zh {
                    format!("{what} {role} 的这个操作：要在角色上修改。")
                } else {
                    format!("Kept from it by {what} {role}: the fix is on the role.")
                }
            }
            Some(Cause::ResourcePolicy { .. }) => ts(
                "The resource's own policy does not allow the caller: it needs a statement for it.",
                "资源自己的策略不允许这个调用者：需要为它加一条语句。",
            ),
            Some(Cause::Missing(m)) => {
                let mut said = if zh {
                    format!("{} 不在这个账户里。", m.name)
                } else {
                    format!("{} is not in this account.", m.name)
                };
                if let Some((_, command)) = &m.deleted_by {
                    let by = command.clone().unwrap_or_else(|| {
                        t("a call outside the terminal", "终端以外的调用").into()
                    });
                    said.push_str(&if zh {
                        format!(" 它被“{by}”删掉了。")
                    } else {
                        format!(" “{by}” deleted it.")
                    });
                } else if m.made_before.is_some() {
                    said.push_str(t(
                        " It was made in the account before a rewind or a new account.",
                        " 它是在回到之前或新建账户前的账户里创建的。",
                    ));
                }
                if !m.like.is_empty() {
                    let like: Vec<String> = m.like.iter().map(ResourceId::label).collect();
                    said.push_str(&if zh {
                        format!(" 是不是指 {}？", like.join("、"))
                    } else {
                        format!(" Did you mean {}?", like.join(", "))
                    });
                }
                said
            }
            Some(Cause::TimedOut {
                function,
                timeout_s,
                ..
            }) => {
                if zh {
                    format!("{function} 运行超时：它的超时是 {timeout_s} 秒。")
                } else {
                    format!("{function} ran out of time: its timeout is {timeout_s} s.")
                }
            }
            Some(Cause::OutOfMemory {
                function,
                memory_mb,
                ..
            }) => {
                if zh {
                    format!("{function} 内存不足：它的内存上限是 {memory_mb} MB。")
                } else {
                    format!("{function} ran out of memory: its limit is {memory_mb} MB.")
                }
            }
            Some(Cause::Throttled { table, .. }) => {
                if zh {
                    format!("{table} 的预置写入容量用完了，SDK 重试后放弃。")
                } else {
                    format!("{table} spent its provisioned write capacity, and the SDK gave up.")
                }
            }
            Some(Cause::Visibility { .. }) => ts(
                "The queue's visibility timeout is shorter than the function's timeout, so Lambda would not connect them.",
                "队列的可见性超时短于函数的超时，所以 Lambda 拒绝把它们连接起来。",
            ),
            Some(Cause::YourApi { status }) => {
                if zh {
                    format!("这是你自己的 API 返回的 {status}：由路由背后的函数或集成决定。")
                } else {
                    format!("Your own API answered {status}: the function or integration behind the route chose it.")
                }
            }
            Some(Cause::ApiGateway { status }) => {
                if zh {
                    format!("API Gateway 直接拒绝了请求（{status}），没有到达你的集成：检查路由、方法和授权方。")
                } else {
                    format!("API Gateway refused the request ({status}) before your integration: check the route, its method and its authorizer.")
                }
            }
            Some(Cause::NotEmulated) => ts(
                "AWS Emulator does not serve this operation.",
                "AWS Emulator 不支持这个操作。",
            ),
            Some(Cause::KnownGap { title, .. }) => format!(
                "{} {title}",
                t(
                    "AWS Emulator is known to differ from AWS here:",
                    "AWS Emulator 在这里与 AWS 已知存在差异："
                )
            ),
            Some(Cause::Other) | None => String::new(),
        }
    };
    // What to do: one button for each thing the failure asks for.
    let act = |label: Box<dyn Fn() -> String>, on_press: Box<dyn Fn()>| {
        push_button(move || label(), move || on_press())
    };
    let fix_of = move || match cause() {
        Some(Cause::TimedOut { fix, .. })
        | Some(Cause::OutOfMemory { fix, .. })
        | Some(Cause::Throttled { fix, .. }) => Some(fix),
        Some(Cause::Visibility { fix }) => fix,
        _ => None,
    };
    let actions = view()
        .flex_row()
        .flex_wrap()
        .gap(px(6.0))
        .child(when(
            move || matches!(cause(), Some(Cause::NotAllowed { role: Some(_), .. })),
            move || {
                act(
                    Box::new(move || match cause() {
                        Some(Cause::NotAllowed { role: Some(role), .. }) => {
                            format!("{} {role}", t("Allow for role", "允许角色"))
                        }
                        _ => String::new(),
                    }),
                    Box::new(move || {
                        if let Some(Cause::NotAllowed { role: Some(role), accesses }) = cause() {
                            let done = super::engine().grant(role.clone(), accesses);
                            ui.spawn(async move {
                                match done.await {
                                    Ok(()) => ui.say(format!(
                                        "{} {role}{}",
                                        t("Allowed for", "已授权给"),
                                        t(": it stays through Rewind", "：回到之前后依然保留")
                                    )),
                                    Err(e) => ui.say(super::engine_error(e)),
                                }
                            });
                        }
                    }),
                )
            },
        ))
        .child(when(
            move || fix_of().is_some(),
            move || {
                act(
                    Box::new(move || fix_of().map(|f| f.label()).unwrap_or_default()),
                    Box::new(move || {
                        if let Some(fix) = fix_of() {
                            let region = summary
                                .with_untracked(|s| s.diagnosis.as_ref().and_then(|d| d.region.clone()));
                            let done = super::engine().fix_in(fix, region);
                            ui.spawn(async move {
                                match done.await {
                                    Ok(()) => ui.say(t(
                                        "Fixed: it stays through Rewind. Rewind and Run Again to try it.",
                                        "已修复：回到之前后依然保留。点“回到之前并再运行”试试。",
                                    )),
                                    Err(e) => ui.say(super::engine_error(e)),
                                }
                            });
                        }
                    }),
                )
            },
        ))
        .child(when(
            move || matches!(cause(), Some(Cause::KeptFromRole { role: Some(_), .. })),
            move || {
                act(
                    Box::new(|| ts("Show Role", "查看角色")),
                    Box::new(move || {
                        if let Some(Cause::KeptFromRole { role: Some(role), .. }) = cause() {
                            ui.page.set(Page::Resource(ResourceId::new("iam", None, role)));
                        }
                    }),
                )
            },
        ))
        .child(when(
            move || matches!(cause(), Some(Cause::ResourcePolicy { statement: Some(_) })),
            move || {
                act(
                    Box::new(|| ts("Copy Statement", "复制语句")),
                    Box::new(move || {
                        if let Some(Cause::ResourcePolicy { statement: Some(text) }) = cause() {
                            ui.copy(text, "Copied: add it to the resource's policy", "已复制：把它加入该资源的策略");
                        }
                    }),
                )
            },
        ))
        .child(when(
            move || matches!(cause(), Some(Cause::Missing(m)) if m.deleted_by.is_some() || m.made_before.is_some()),
            move || {
                act(
                    Box::new(|| ts("Show Where It Went", "查看它去了哪里")),
                    Box::new(move || {
                        if let Some(Cause::Missing(m)) = cause()
                            && let Some(seq) = m.deleted_by.map(|d| d.0).or(m.made_before)
                        {
                            ui.show_call(seq);
                        }
                    }),
                )
            },
        ))
        .child(when(
            move || matches!(cause(), Some(Cause::Missing(m)) if !m.like.is_empty() && m.bucket.is_none()),
            move || {
                act(
                    Box::new(move || match cause() {
                        Some(Cause::Missing(m)) => m
                            .like
                            .first()
                            .map(|id| format!("{} {}", t("Open", "打开"), id.label()))
                            .unwrap_or_default(),
                        _ => String::new(),
                    }),
                    Box::new(move || {
                        if let Some(Cause::Missing(m)) = cause()
                            && let Some(id) = m.like.first()
                        {
                            ui.page.set(Page::Resource(id.clone()));
                        }
                    }),
                )
            },
        ))
        .child(when(
            move || matches!(cause(), Some(Cause::KnownGap { .. })),
            move || {
                act(
                    Box::new(|| ts("Open the issue", "查看这个问题")),
                    Box::new(move || {
                        if let Some(Cause::KnownGap { url, .. }) = cause() {
                            drop(open_url(&url));
                        }
                    }),
                )
            },
        ));
    when(
        move || summary.with(|s| s.diagnosis.is_some()),
        move || {
            view()
                .gap(px(6.0))
                .px(px(10.0))
                .py(px(8.0))
                .rounded(px(8.0))
                .bg(red().opacity(0.09))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(icon_colored(Icon::Warning, 14.0, red()))
                        .child(
                            text(move || ts("Why it failed", "为什么失败"))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(red()),
                        ),
                )
                .child(chain.clone())
                .child(when(
                    move || !said().is_empty(),
                    move || text(said).text_size(body()).selectable(true),
                ))
                .child(when(
                    move || summary.with(|s| !s.root_message.is_empty()),
                    move || {
                        text(move || summary.with(|s| s.root_message.clone()))
                            .text_size(small())
                            .text_color(secondary_text())
                            .selectable(true)
                    },
                ))
                .child(actions.clone())
        },
    )
}

#[allow(dead_code)]
fn unused(row: &calls::Row) -> usize {
    row.depth as usize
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
            generation: 0,
            undone: false,
            cut: false,
            dead_letters: Vec::new(),
        }
    }

    fn failed(run: u64, code: &str) -> Arc<Call> {
        let mut c = Call {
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

    #[test]
    fn says_whether_the_fix_worked_since_the_command_last_ran() {
        let runs = vec![run(1, "pytest"), run(2, "ls"), run(3, "pytest")];
        let calls = vec![
            failed(1, "AccessDeniedException"),
            failed(1, "ValueError"),
            failed(3, "ValueError"),
        ];
        let c = compared(&calls, &runs, &runs[2]).expect("an earlier run of pytest");
        assert_eq!(
            c.fixed,
            vec![(
                "Lambda Invoke fn/resize · AccessDeniedException".to_string(),
                0
            )]
        );
        assert!(c.new.is_empty());
        assert_eq!(c.still, 1);
        // No earlier run of `ls`; the first `pytest` has none before it.
        assert!(compared(&calls, &runs, &runs[1]).is_none());
        assert!(compared(&calls, &runs, &runs[0]).is_none());
        // Calls of the earlier run are no longer all kept: no comparison.
        let mut cut = runs.clone();
        cut[0].cut = true;
        assert!(compared(&calls, &cut, &cut[2]).is_none());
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
