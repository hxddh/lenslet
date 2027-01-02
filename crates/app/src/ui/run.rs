//! A run's page, and every run's together: the command and how it went in a
//! sentence, its time on a line, why it failed with the way to fix it, then
//! its calls, where its time went, what it changed and the permissions it
//! needed. All of it scrolls as one; the tabs stay at the top.

use nsh_core::{
    element::{
        ViewableItems,
        desktop::{MenuItem, popup_menu},
    },
    geometry::relative,
    keymap::When,
    prelude::*,
};

use super::{
    Filter, Lang, Page, Ui, View as Tab, calls, engine, lang,
    sidebar::service_title,
    style::*,
    summary::{Compared, Summary, Whole, segments},
    t,
    timeline::{Scale, strip},
    ts,
};
use crate::{
    diagnosis::{Cause, Missing},
    failures::Place,
    session::{Override, OverrideKind, ResourceId},
};

/// The sides of what is on the page.
const EDGE: f32 = 22.0;

pub(super) fn zh() -> bool {
    lang().get() == Lang::Zh
}

/// `640 ms`, `1.24 s`, `1 min 11 s`, in words.
pub fn took(ms: u64) -> String {
    let units = if zh() {
        ["毫秒", "秒", "分", "小时"]
    } else {
        ["ms", "s", "min", "h"]
    };
    crate::functions::duration(ms as f64, units)
}

/// `2 calls`, `1 call`, `2 次调用`.
pub fn count(n: usize, one: &str, many: &str, zh_unit: &str) -> String {
    match (zh(), n) {
        (true, n) => format!("{n} {zh_unit}"),
        (false, 1) => format!("1 {one}"),
        (false, n) => format!("{n} {many}"),
    }
}

// -- The page ------------------------------------------------------------------------

/// A row of the page's list: the tabs, a call (which one), or what another
/// tab shows.
#[derive(Clone, Copy, PartialEq)]
enum Part {
    Tabs,
    Call(usize),
    Rest,
}

pub fn work(ui: Ui) -> AnyElement {
    let calls = move || match ui.view.get() {
        Tab::Calls => ui.visible.with(|v| v.len()),
        _ => 0,
    };
    // The tabs, the calls, and, where there are none, one part to say so (or
    // the other tab's).
    let rows = move || 1 + calls().max(1);
    let scale = computed(move || {
        if ui.run().is_some() {
            ui.scope
                .with(|s| Scale::stretch(s.iter().map(|r| r.call.as_ref())))
        } else {
            ui.visible
                .with(|s| Scale::slowest(s.iter().map(|r| r.call.as_ref())))
        }
    });

    let list_ref = element_ref();
    let shown = std::rc::Rc::new(std::cell::Cell::new((0usize, usize::MAX)));
    // A call picked elsewhere (the strip, the cause, the inspector) comes
    // into view; new calls arriving never pull the list back to it.
    {
        let shown = shown.clone();
        let last = std::cell::Cell::new(None::<usize>);
        effect(move || {
            let picked = ui.selected.get();
            if last.replace(picked) == picked {
                return;
            }
            let at = picked.and_then(|seq| {
                ui.visible
                    .with_untracked(|v| v.iter().position(|r| r.call.seq == seq))
            });
            if let Some(at) = at
                && ui.view.get_untracked() == Tab::Calls
            {
                let (first, end) = shown.get();
                if !(first + 1..end.max(1)).contains(&(at + 1)) {
                    list_ref.scroll_to_index(
                        at as u32 + 1,
                        // Near the edge it is past: a step at a time
                        // stays a step.
                        Percentage(if at < first { 0.2 } else { 0.9 }),
                        px(0.0),
                        !reduce_motion(),
                    );
                }
            }
        });
    }
    let list = list(rows, move |at: Position| {
        let part = computed(move || match at.index() {
            0 => Part::Tabs,
            i if calls() > 0 => Part::Call(i - 1),
            _ => Part::Rest,
        });
        let kind = computed(move || match part.get() {
            Part::Tabs => 0,
            Part::Call(_) => 1,
            Part::Rest => 2,
        });
        dynamic(move || match kind.get() {
            0 => tabs(ui).into_element(),
            1 => view()
                .px(px(EDGE - 10.0))
                .child(calls::row(
                    ui,
                    move || match part.get() {
                        Part::Call(i) => ui.visible.with(|v| v.get(i).cloned()),
                        _ => None,
                    },
                    move || scale.get(),
                ))
                .into_element(),
            _ => dynamic(move || {
                let content = match ui.view.get() {
                    Tab::Calls => calls::empty(ui).into_element(),
                    Tab::Time => time(ui),
                    Tab::Changes => changes(ui),
                    Tab::Permissions => permissions(ui),
                };
                view()
                    .px(px(EDGE - 10.0))
                    .child(appear(content))
                    .into_element()
            }),
        })
    })
    .key_at(move |i| match (ui.view.get_untracked(), i) {
        (_, 0) => usize::MAX,
        (Tab::Calls, i) => ui
            .visible
            .with(|v| v.get(i - 1).map_or(usize::MAX - 1, |r| r.call.seq)),
        (_, i) => usize::MAX.saturating_sub(1 + i),
    })
    .element_ref(&list_ref)
    .header(head(ui))
    .footer(view().h(px(14.0)))
    .sticky_header_indices([0])
    .estimated_item_size(px(calls::ROW))
    .on_viewable_items_change(move |v: &ViewableItems| {
        shown.set(v.viewable.unwrap_or((0, usize::MAX)));
    })
    .flex_1();
    // The arrows move from call to call, but for what is typed in: the
    // terminal and the fields keep theirs.
    effect(move || {
        if ui.palette.get() || ui.view.get() != Tab::Calls {
            return;
        }
        for (key, by) in [("up", -1), ("down", 1)] {
            on_key_with(
                key,
                KeyOptions {
                    when: When::NotEditing,
                    repeat: true,
                    for_focus: true,
                    ..Default::default()
                },
                move |_| ui.step(by),
            );
        }
    });
    view()
        .flex_1()
        .on_layout(move |frame: &Bounds<Points>| {
            let narrow = frame.size.width.0 < 520.0;
            if ui.narrow.get_untracked() != narrow {
                ui.narrow.set(narrow);
            }
        })
        .child(list)
        .into_element()
}

/// What stands above the calls.
fn head(ui: Ui) -> impl IntoElement {
    let run = ui.run();
    let title = move || match run {
        None => ts("All activity", "全部活动"),
        Some(id) => ui
            .snap
            .with(|s| {
                s.runs
                    .iter()
                    .find(|r| r.id == id)
                    .map(|r| r.command.trim().to_string())
            })
            .unwrap_or_default(),
    };
    let mut heading = title_of(title, run.is_some());
    heading = heading.flex_1().selectable(true);
    let verdict = computed(move || ui.summary.with(|s| verdict(s)));
    view()
        .pb(px(16.0))
        .child(
            view()
                .px(px(EDGE))
                .child(
                    view()
                        .flex_row()
                        .items_start()
                        .gap(px(10.0))
                        .child(heading)
                        .child(when(
                            move || run.is_some(),
                            move || {
                                tool_button(
                                    Icon::More,
                                    || ts("This run", "这次运行"),
                                    || false,
                                    move || {
                                        if let Some(id) = run {
                                            drop(popup_menu(run_menu(ui, id)));
                                        }
                                    },
                                )
                            },
                        )),
                )
                .child(
                    words("")
                        .pt(px(4.0))
                        .text_color(ink2())
                        .tabular_nums()
                        .selectable(true)
                        .child(
                            text(move || verdict.get().0)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(ink()),
                        )
                        .child(text(move || verdict.get().1)),
                )
                .child(asides(ui)),
        )
        .child(when(
            // (With little room, why it failed comes before when.)
            move || {
                run.is_some()
                    && ui.scope.with(|s| !s.is_empty())
                    && !(ui.narrow.get() && ui.summary.with(|s| !s.reasons.is_empty()))
            },
            move || view().px(px(EDGE)).pt(px(12.0)).child(strip(ui)),
        ))
        .child(why(ui))
}

/// The page's title: a command as it was typed, or a name.
fn title_of(content: impl Fn() -> String + 'static, command: bool) -> Text {
    let it = super::style::title(content);
    if command {
        it.font_family(MONO)
            .font_weight(FontWeight::NORMAL)
            .text_size(px(19.0))
            .number_of_lines(3)
    } else {
        it
    }
}

/// How it went, in a sentence: what matters of it, and the rest.
fn verdict(s: &Summary) -> (String, String) {
    let zh = zh();
    let called = match (s.calls, s.failed) {
        (0, _) => ts("No AWS calls", "没有收到 AWS 调用"),
        (n, 0) => count(n, "AWS call", "AWS calls", "次 AWS 调用"),
        (n, bad) => {
            let mut said = if zh {
                format!("{n} 次调用中 {bad} 次失败")
            } else {
                format!("{bad} of {} failed", count(n, "call", "calls", ""))
            };
            if bad > 1 && s.one_cause {
                said.push_str(t(", all from one cause", "，源头是同一个"));
            }
            said
        }
    };
    let called = if s.unsupported > 0 {
        format!(
            "{called}{}{}",
            t(", ", "，"),
            if zh {
                format!("{} 次未模拟", s.unsupported)
            } else {
                format!("{} not emulated", s.unsupported)
            }
        )
    } else {
        called
    };
    let Some(run) = &s.run else {
        return (
            String::new(),
            format!(
                "{called}{}",
                t(" since Lenslet started", "，从 Lenslet 启动算起")
            ),
        );
    };
    let (Some(exit), Some(end)) = (run.exit, run.ended_ms) else {
        return (
            ts("Running", "运行中"),
            format!("{}{called}", t(". ", "，")),
        );
    };
    let lead = match exit {
        0 => ts("Passed", "通过"),
        130 => ts("Interrupted", "已中断"),
        // The shell ended (exit, restart) before it said.
        -1 => ts("Ended with the shell", "随终端结束"),
        _ if run.round => ts("Failed", "未通过"),
        n if zh => format!("退出码 {n}"),
        n => format!("Exit code {n}"),
    };
    let took = took(end.saturating_sub(run.started_ms));
    let rest = if zh {
        format!("，用时 {took}。{called}")
    } else {
        format!(" in {took}. {called}")
    };
    (lead, rest)
}

/// What became of the last run's failures; whether each is bad news.
fn since(c: &Compared) -> Vec<(String, bool)> {
    let mut said = Vec::new();
    let mut of = |names: &[String], what: String, bad: bool| {
        if !names.is_empty() {
            let names = named(names.iter().map(String::as_str));
            said.push((format!("{what}{names}"), bad));
        }
    };
    of(&c.fixed, ts("Fixed: ", "已修好："), false);
    of(
        &c.other,
        ts("Fails for another reason now: ", "换了一个原因失败："),
        true,
    );
    of(&c.new, ts("New since last time: ", "上次没有失败："), true);
    if said.is_empty() && c.still > 0 {
        said.push((
            ts("The same tests failed last time", "上次失败的也是这些"),
            false,
        ));
    }
    said.extend(c.whole.map(|whole| match whole {
        Whole::Fixed => (ts("It failed last time", "上次失败，这次通过了"), false),
        Whole::Broke => (ts("It passed last time", "上次是通过的"), true),
        Whole::Same => (
            ts("The same failure as last time", "与上次的失败相同"),
            false,
        ),
        Whole::Other => (
            ts("Another failure than last time", "和上次失败的原因不同"),
            true,
        ),
    }));
    said
}

/// What else is worth a word: what changed since the last time, messages
/// gone to a dead-letter queue, a function near its limits. Each opens what
/// it names.
fn asides(ui: Ui) -> impl IntoElement {
    #[derive(Clone, PartialEq)]
    enum To {
        Nothing,
        Call(usize),
        Queue(ResourceId),
        Changes,
        Activity,
    }
    let said = computed(move || {
        let zh = zh();
        let mut said: Vec<(String, bool, To)> = Vec::new();
        ui.summary.with(|s| {
            if let Some(c) = &s.compared {
                said.extend(since(c).into_iter().map(|(l, bad)| (l, bad, To::Nothing)));
            }
            for (name, holds, came) in &s.dead_letters {
                let line = match (s.run.is_some(), zh) {
                    (true, true) => format!("{came} 条消息进入死信队列 {name}"),
                    (true, false) => {
                        format!(
                            "{} went to {name}",
                            count(*came as usize, "message", "messages", "")
                        )
                    }
                    (false, true) => format!("死信队列 {name} 中有 {holds} 条消息"),
                    (false, false) => {
                        format!(
                            "{name} holds {}",
                            count(*holds as usize, "message", "messages", "")
                        )
                    }
                };
                said.push((line, true, To::Queue(name.clone())));
            }
            if let Some((seq, timeout)) = s.functions.near {
                said.push((
                    if timeout {
                        ts("A function came near its timeout", "有函数接近超时")
                    } else {
                        ts("A function came near its memory", "有函数接近内存上限")
                    },
                    true,
                    To::Call(seq),
                ));
            }
            if let Some(run) = &s.run {
                if run.undone {
                    said.push((
                        ts("What it did was undone since", "它的改动后来已撤销"),
                        false,
                        To::Nothing,
                    ));
                }
                let own = run.own_key_calls();
                if own > 0 {
                    said.push((
                        if zh {
                            format!("另有 {own} 次调用可能来自别的程序，记在全部活动里")
                        } else {
                            format!(
                                "{} maybe from another program, under All activity",
                                count(own, "more call", "more calls", "")
                            )
                        },
                        true,
                        To::Activity,
                    ));
                }
                if run.cut {
                    said.push((
                        ts("Its first calls are no longer kept", "最早的调用已不再保留"),
                        true,
                        To::Nothing,
                    ));
                }
            }
        });
        let fixes = ui.snap.with(|s| s.overrides.len());
        if fixes > 0 {
            said.push((
                if zh {
                    format!("{fixes} 处本地修复生效中")
                } else {
                    format!("{} in effect", count(fixes, "local fix", "local fixes", ""))
                },
                false,
                To::Changes,
            ));
        }
        said
    });
    dynamic(move || {
        let said = said.get();
        if said.is_empty() {
            return view().into_element();
        }
        let mut all = view()
            .flex_row()
            .flex_wrap()
            .pt(px(4.0))
            .gap_x(px(16.0))
            .gap_y(px(1.0));
        for (words, warns, to) in said {
            let color = if warns { orange() } else { ink2() };
            let label = note(words).text_color(color);
            all = all.child(match to {
                To::Nothing => label.into_element(),
                to => pressable(move || match &to {
                    To::Call(seq) => ui.show_call(*seq),
                    To::Queue(name) => ui.open(Page::Resource(name.clone())),
                    To::Activity => ui.open(Page::Activity),
                    To::Changes => ui.view.set(Tab::Changes),
                    To::Nothing => {}
                })
                .px(px(4.0))
                .mx(px(-4.0))
                .gap(px(2.0))
                .child(label)
                .child(icon_in(Icon::Next, 11.0, ink3))
                .into_element(),
            });
        }
        all.into_element()
    })
}

/// What to do with a run: here, and on it in the sidebar.
pub fn run_menu(ui: Ui, id: u64) -> Vec<MenuItem> {
    let (run, waits) = ui.snap.with_untracked(|s| {
        let run = s.runs.iter().find(|r| r.id == id).cloned();
        (run, s.waits())
    });
    let Some(run) = run else { return Vec::new() };
    let finished = run.ended_ms.is_some() && !run.undone && !waits;
    let (command, copied) = (run.command.clone(), run.command);
    vec![
        MenuItem::new(t("Run Again", "再运行一次"))
            .disabled(waits)
            .on_select(move || ui.type_command(&command)),
        MenuItem::new(t("Rewind and Run Again", "回到运行之前并再运行"))
            .disabled(!finished)
            .on_select(move || ui.rewind(id, true)),
        MenuItem::separator(),
        MenuItem::new(t("Rewind to Before This Run", "回到这次运行之前"))
            .disabled(!finished)
            .on_select(move || ui.rewind(id, false)),
        MenuItem::separator(),
        MenuItem::new(t("Copy Command", "复制命令"))
            .on_select(move || ui.copy(copied.clone(), "Copied the command", "已复制命令")),
    ]
}

// -- Why it failed ---------------------------------------------------------------------

/// The cause in a title, for people.
fn said(cause: &Cause, root: Option<&super::summary::Step>) -> String {
    let zh = zh();
    let caller = |role: &Option<String>| {
        role.clone()
            .unwrap_or_else(|| t("the caller", "调用者").into())
    };
    match cause {
        Cause::NotAllowed { role, accesses } => {
            let actions: Vec<&str> = accesses.iter().map(|a| a.action.as_str()).collect();
            let role = caller(role);
            if zh {
                format!("{role} 没有 {} 的权限", actions.join("、"))
            } else {
                format!("{role} may not {}", actions.join(", "))
            }
        }
        Cause::KeptFromRole { role, denial } => {
            use lenslet_core::problem::Denial;
            let role = caller(role);
            match (denial, zh) {
                (Denial::Denied, false) => format!("A policy of {role} denies this"),
                (Denial::Denied, true) => format!("{role} 的策略明确拒绝了这个操作"),
                (Denial::Boundary, false) => {
                    format!("The permissions boundary of {role} keeps it from this")
                }
                (Denial::Boundary, true) => format!("{role} 的权限边界不允许这个操作"),
                (_, false) => format!("The session policy of {role} keeps it from this"),
                (_, true) => format!("{role} 的会话策略不允许这个操作"),
            }
        }
        Cause::ResourcePolicy { .. } => ts(
            "The resource's own policy does not allow the caller",
            "资源自己的策略不允许这个调用者",
        ),
        Cause::Missing(Missing {
            name,
            elsewhere: Some((asked, _)),
            ..
        }) => {
            if zh {
                format!("{asked} 区域里没有 {name}")
            } else {
                format!("{name} is not in {asked}")
            }
        }
        Cause::Missing(m) if m.not_ready.is_some() => {
            if zh {
                format!("{} 还没有创建好", m.name)
            } else {
                format!("{} is not ready yet", m.name)
            }
        }
        Cause::Missing(m) if zh => format!("账户里没有 {}", m.name),
        Cause::Missing(m) => format!("{} is not in this account", m.name),
        Cause::TimedOut {
            function,
            timeout_s,
            ..
        } => {
            if zh {
                format!("{function} 运行超过了 {timeout_s} 秒的超时")
            } else {
                format!("{function} ran past its timeout of {timeout_s} s")
            }
        }
        Cause::OutOfMemory {
            function,
            memory_mb,
            ..
        } => {
            if zh {
                format!("{function} 用完了 {memory_mb} MB 内存")
            } else {
                format!("{function} used up its {memory_mb} MB of memory")
            }
        }
        Cause::Throttled { table, .. } => {
            if zh {
                format!("{table} 的预置容量用完了")
            } else {
                format!("{table} spent its provisioned capacity")
            }
        }
        Cause::Visibility { .. } => ts(
            "The queue's visibility timeout is shorter than the function's timeout",
            "队列的可见性超时短于函数的超时",
        ),
        Cause::YourApi { status } if zh => format!("你自己的 API 返回了 {status}"),
        Cause::YourApi { status } => format!("Your own API answered {status}"),
        Cause::ApiGateway { status } if zh => format!("API Gateway 拒绝了请求（{status}）"),
        Cause::ApiGateway { status } => format!("API Gateway refused the request ({status})"),
        Cause::BadAnswer { function, .. } if zh => {
            format!("API Gateway 用不了 {function} 返回的内容")
        }
        Cause::BadAnswer { function, .. } => {
            format!("API Gateway cannot use what {function} returned")
        }
        Cause::Undelivered { what, .. } => crate::delivery::title(what, zh),
        Cause::Printed { function, .. } if zh => {
            format!("没有调用失败，但 {function} 打印了这些")
        }
        Cause::Printed { function, .. } => {
            format!("No call failed, but {function} printed this")
        }
        Cause::Quiet(quiet) => {
            format!(
                "{}{}",
                t("Possible cause: ", "可能的原因："),
                quiet.title(zh)
            )
        }
        Cause::NotEmulated => ts(
            "AWS Emulator does not serve this operation",
            "AWS Emulator 不支持这个操作",
        ),
        Cause::KnownGap { .. } => ts(
            "AWS Emulator is known to differ from AWS here",
            "AWS Emulator 在这里与 AWS 有已知差异",
        ),
        Cause::Refused(refused) => refused.title(zh).into(),
        Cause::Other(words) if !words.is_empty() => words.clone(),
        Cause::Other(_) => match root {
            Some(step) if zh => format!("{} 失败", step.what),
            Some(step) => format!("{} failed", step.what),
            None => String::new(),
        },
    }
}

/// What the title leaves out: what became of a missing resource, what is
/// known of a gap. Else the failure's own words.
fn told(cause: &Cause, message: &str) -> String {
    let zh = zh();
    match cause {
        Cause::Missing(m) => match m.told(zh) {
            said if said.is_empty() => message.to_string(),
            said => said,
        },
        // The title says all of it; the message is beside.
        Cause::NotAllowed { role: Some(_), .. } => String::new(),
        Cause::KnownGap { title, .. } => title.to_string(),
        Cause::Refused(refused) => refused.reason(zh).into(),
        // (The title is all of it, or all but how it begins.)
        Cause::Other(words) if !words.is_empty() => String::new(),
        Cause::Undelivered { what, .. } => crate::delivery::reason(what, zh),
        Cause::Printed { lines, .. } => lines.join("\n"),
        Cause::Quiet(quiet) => quiet.reason(zh),
        Cause::YourApi { .. } => ts(
            "The function or integration behind the route chose this status.",
            "这个状态码由路由背后的函数或集成决定。",
        ),
        Cause::ApiGateway { .. } => ts(
            "It never reached your integration: check the route, its method and its authorizer.",
            "请求没有到达你的集成：检查路由、方法和授权方。",
        ),
        Cause::BadAnswer { what, .. } => what.told(zh).into(),
        Cause::Throttled { .. } => ts("The SDK retried, then gave up.", "SDK 重试之后放弃了。"),
        _ => message.to_string(),
    }
}

/// As many reasons as are told at once.
pub const REASONS: usize = 5;

/// Why the run failed, or each of its tests that did.
fn why(ui: Ui) -> impl IntoElement {
    let seen = computed(move || {
        ui.summary.with(|s| {
            // (Of several reasons, each says its own failures.)
            let groups = if s.one_cause || s.reasons.len() > 1 {
                Vec::new()
            } else {
                s.groups.clone()
            };
            (s.reasons.clone(), s.unexplained.clone(), groups)
        })
    });
    let rerun = computed(move || match ui.run() {
        Some(id) => ui.snap.with(|s| s.can_rewind(id)),
        None => false,
    });
    dynamic(move || {
        const MOST: usize = REASONS;
        let (reasons, unexplained, groups) = seen.get();
        let mut all = view();
        let more = reasons.len().saturating_sub(MOST);
        for reason in reasons.into_iter().take(MOST) {
            all = all.child(reason_card(ui, reason, rerun.get(), &groups));
        }
        let mut notes = Vec::new();
        if more > 0 {
            notes.push(if zh() {
                format!("还有 {more} 个原因，修好这些再运行就会看到。")
            } else {
                format!(
                    "{}: fix these and run again to see.",
                    count(more, "more reason", "more reasons", "")
                )
            });
        }
        if !unexplained.is_empty() {
            let names = named(unexplained.iter().map(|t| &*t.name));
            notes.push(if zh() {
                format!("{names}：没有 AWS 调用能解释，请看终端里的输出。")
            } else {
                format!("{names}: no AWS call explains it, see what the terminal shows.")
            });
        }
        for said in notes {
            all = all.child(note(said).mx(px(EDGE)).pt(px(10.0)).selectable(true));
        }
        if let Some(lines) = lines(ui, unexplained.iter().filter_map(|t| t.place.as_ref())) {
            all = all.child(lines.mx(px(EDGE)));
        }
        all.into_element()
    })
}

/// A few tests by name, and how many more.
fn named<'a>(tests: impl Iterator<Item = &'a str>) -> String {
    const MOST: usize = 4;
    let tests: Vec<&str> = tests.collect();
    let names = tests[..tests.len().min(MOST)].join(t(", ", "、"));
    match tests.len().saturating_sub(MOST) {
        0 => names,
        n if zh() => format!("{names} 等 {} 个测试", n + MOST),
        n => format!("{names} and {n} more"),
    }
}

/// The lines of your code a failure came from: each opens the file there.
fn lines<'a>(ui: Ui, places: impl Iterator<Item = &'a Place>) -> Option<View> {
    const MOST: usize = 3;
    let mut each: Vec<&Place> = Vec::new();
    for place in places {
        if !each.contains(&place) {
            each.push(place);
        }
    }
    each.truncate(MOST);
    if each.is_empty() {
        return None;
    }
    let (dir, ended) = ran(ui);
    let mut all = view().pt(px(8.0)).gap(px(2.0));
    for place in each {
        let label = place.label(dir.as_deref());
        let path = place.path(dir.as_deref());
        let code = path.as_ref().and_then(|p| line_of(p, place.line, ended));
        all = all.child(line_row(ui, label, path, place.line, code));
    }
    Some(all)
}

/// The line of its own code a function died at: opens the file of the
/// project it was made from, where that is known.
fn in_function(ui: Ui, place: Place, code: Option<String>) -> View {
    thread_local! {
        static CACHE: std::cell::RefCell<
            std::collections::HashMap<
                (std::path::PathBuf, String, u32, Option<String>),
                Option<std::path::PathBuf>,
            >,
        > = std::cell::RefCell::new(std::collections::HashMap::new());
    }
    let (dir, ended) = ran(ui);
    let path = dir.as_deref().and_then(|dir| {
        let key = (
            dir.to_path_buf(),
            place.file.clone(),
            place.line,
            code.clone(),
        );
        CACHE.with(|cache| {
            let mut cache = cache.borrow_mut();
            if let Some(hit) = cache.get(&key) {
                return hit.clone();
            }
            if cache.len() >= 64 {
                cache.clear();
            }
            let found = crate::project::source(dir, &place.file, place.line, code.as_deref());
            cache.insert(key, found.clone());
            found
        })
    });
    let label = match (&path, &dir) {
        (Some(path), Some(dir)) => Place {
            file: path.to_string_lossy().into_owned(),
            line: place.line,
        }
        .label(Some(dir)),
        _ => place.label(None),
    };
    let code = code.or_else(|| line_of(path.as_ref()?, place.line, ended));
    view()
        .pt(px(8.0))
        .child(line_row(ui, label, path, place.line, code))
}

/// The folder the run on show ran in, and when it ended.
fn ran(ui: Ui) -> (Option<std::path::PathBuf>, Option<u64>) {
    let run = ui.run();
    ui.snap.with_untracked(|s| {
        let run = s.runs.iter().find(|r| Some(r.id) == run);
        (
            run.and_then(|r| r.dir.clone()),
            run.and_then(|r| r.ended_ms),
        )
    })
}

/// A line of code by its place, and what it says: opens the file, where
/// there is one.
fn line_row(
    ui: Ui,
    label: String,
    path: Option<std::path::PathBuf>,
    line: u32,
    code: Option<String>,
) -> View {
    let opens = path.is_some();
    let name = mono(label.clone())
        .text_color(if opens { accent() } else { ink2() })
        .number_of_lines(1);
    let row = match path {
        Some(path) => pressable(move || ui.show_code(label.clone(), &path, line)),
        None => view().flex_row().items_center(),
    };
    let row = row
        .self_start()
        .max_w(relative(1.0))
        .gap(px(12.0))
        .px(px(6.0))
        .mx(px(-6.0))
        .py(px(2.0))
        .child(name);
    match code {
        Some(code) => row.child(
            mono(code)
                .flex_1()
                .min_w(px(0.0))
                .text_color(ink2())
                .number_of_lines(1),
        ),
        None => row,
    }
}

/// Line `line` of the file at `path`, as it was when the run ended.
fn line_of(path: &std::path::Path, line: u32, ended_ms: Option<u64>) -> Option<String> {
    let about = std::fs::metadata(path).ok()?;
    let changed = about.modified().ok()?.duration_since(std::time::UNIX_EPOCH);
    if about.len() > 4 << 20 || changed.ok()?.as_millis() as u64 > ended_ms? {
        return None;
    }
    let code = std::fs::read_to_string(path).ok()?;
    let code = code.lines().nth(line.saturating_sub(1) as usize)?.trim();
    (!code.is_empty()).then(|| code.chars().take(300).collect())
}

/// From what the run did to what failed first, what that says, and what to
/// do about it.
fn reason_card(
    ui: Ui,
    reason: super::summary::Reason,
    rerun: bool,
    groups: &[super::summary::FailureGroup],
) -> AnyElement {
    let super::summary::Reason {
        tests,
        place,
        thrown,
        diagnosis,
        chain,
        message,
    } = reason;
    let message = thrown.as_ref().map_or(message, |t| t.said.clone());
    let mut steps = view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_x(px(8.0))
        .gap_y(px(2.0));
    let last = chain.len().saturating_sub(1);
    for (i, step) in chain.iter().enumerate() {
        let seq = step.seq;
        // (What a function printed is not said to be the failure.)
        let failed =
            i == last && !diagnosis.quiet() && !matches!(diagnosis.cause, Cause::Printed { .. });
        let color = move || if failed { red() } else { ink2() };
        if i > 0 {
            steps = steps.child(icon_in(Icon::Next, 14.0, ink3));
        }
        let what = words(step.what.clone()).text_color(color());
        steps = steps.child(
            pressable(move || ui.show_call(seq))
                .gap(px(7.0))
                .px(px(4.0))
                .mx(px(-4.0))
                .child(icon_in(Icon::of_service(&step.service), 16.0, color))
                .child(if i == last {
                    what.font_weight(FontWeight::MEDIUM)
                } else {
                    what
                }),
        );
    }
    let mut title = said(&diagnosis.cause, chain.last());
    let mut told = told(&diagnosis.cause, &message);
    if let Some(left) = &diagnosis.left {
        let reason = left.reason(zh(), &super::time_label(left.at_ms));
        if left.beside() {
            // The failure's own words first, then why they may be old news.
            let beside = left.title(zh());
            let beside = format!("{beside}{}{reason}", t(". ", "："));
            told = format!("{told}\n{beside}").trim().to_string();
        } else {
            title = left.title(zh());
            told = reason;
        }
    }
    if let Some(waiting) = &diagnosis.waiting {
        told = format!("{told}\n{}", waiting.said(zh())).trim().to_string();
    }
    let guessed = diagnosis.unsure && !diagnosis.quiet();
    if guessed && !tests.is_empty() {
        // Likely this test's: its error does not say.
        title = format!("{}{title}", t("Possible cause: ", "可能的原因："));
        if tests.len() > 1 {
            // Their own errors name no call: which of them it is, is not known.
            let some = t(
                "It may be why only some of these tests failed.",
                "也许只有其中几个测试是因为它失败的。",
            );
            told = format!("{told}\n{some}").trim().to_string();
        }
    } else if guessed {
        // Only the last call that failed: what is said of it is no verdict.
        let known = match &diagnosis.cause {
            Cause::Other(words) => diagnosis.left_over().is_some() || !words.is_empty(),
            _ => true,
        };
        let what = chain.last().map(|s| s.what.clone()).unwrap_or_default();
        let of_it = std::mem::replace(
            &mut title,
            if zh() {
                format!("最后失败的调用是 {what}")
            } else {
                format!("The last call that failed is {what}")
            },
        );
        if known {
            told = match told.is_empty() {
                true => of_it,
                false => format!("{of_it}{}{told}", t(". ", "。")),
            };
        }
    }
    let mut card = view()
        .mx(px(EDGE))
        .mt(px(if ui.narrow.get() { 10.0 } else { 16.0 }))
        .px(px(if ui.narrow.get() { 14.0 } else { 18.0 }))
        .py(px(if ui.narrow.get() { 11.0 } else { 15.0 }))
        .rounded(card_radius())
        // (To wait is not yet to fail.)
        .bg(if diagnosis.waiting.is_some() {
            selected_bg()
        } else {
            red_bg()
        })
        .when(!tests.is_empty(), |card| {
            let names = named(tests.iter().map(|t| &*t.name));
            card.child(note(names).pb(px(6.0)).selectable(true))
        })
        .child(steps)
        .child(heading(title).pt(px(9.0)).selectable(true));
    if !told.is_empty() {
        card = card.child(
            words(told)
                .pt(px(2.0))
                .text_color(ink2())
                .number_of_lines(4)
                .selectable(true),
        );
    }
    let places = tests.iter().filter_map(|t| t.place.as_ref()).chain(&place);
    if let Some(lines) = lines(ui, places) {
        card = card.child(lines);
    }
    if let Some(line) = thrown.and_then(|t| Some(in_function(ui, t.place?, t.code))) {
        card = card.child(line);
    }
    if let Some(acts) = acts(ui, &diagnosis, rerun) {
        card = card.child(view().pt(px(13.0)).child(acts));
    }
    // What else failed, when it is not all of one.
    if groups.len() > 1 {
        let mut others = view()
            .flex_row()
            .flex_wrap()
            .items_center()
            .pt(px(12.0))
            .gap_x(px(14.0))
            .child(note(ts("All failures:", "全部失败：")));
        for g in groups.iter().take(5).cloned() {
            let mut label = format!("{} · {}", g.operation, g.code);
            if g.count > 1 {
                label.push_str(&format!(" ×{}", g.count));
            }
            others = others.child(link(label, move || {
                ui.view.set(Tab::Calls);
                ui.filter.set(Filter::Failed);
                ui.service.set(Some(g.service.clone()));
                ui.query.set(g.code.clone());
            }));
        }
        card = card.child(others);
    }
    card.into_element()
}

/// What the failure asks for, and what goes back to before what an earlier
/// run left.
fn acts(ui: Ui, diagnosis: &crate::diagnosis::Diagnosis, rerun: bool) -> Option<AnyElement> {
    let first = asked(ui, diagnosis, rerun);
    let Some(left) = &diagnosis.left else {
        return first;
    };
    let from = left
        .run
        .filter(|&from| rerun && left.again && ui.snap.with_untracked(|s| s.can_rewind(from)));
    let label = move || ts("Rewind Past It and Run Again", "回到它之前并重新运行");
    let seq = left.seq;
    let act = match (from.zip(ui.run()), first.is_some()) {
        (Some((from, run)), false) => {
            main_button(label(), move || ui.rewind_past(from, run)).into_element()
        }
        (Some((from, run)), true) => {
            push_button(label(), move || ui.rewind_past(from, run)).into_element()
        }
        (None, _) => push_button(
            ts("Show Where It Came From", "查看它的来源"),
            move || ui.show_call(seq),
        )
        .into_element(),
    };
    let row = view().flex_row().flex_wrap().gap(px(8.0));
    Some(row.children(first).child(act).into_element())
}

/// What the cause itself asks for: the one thing to do first, then the others.
fn asked(ui: Ui, diagnosis: &crate::diagnosis::Diagnosis, rerun: bool) -> Option<AnyElement> {
    let row = || view().flex_row().flex_wrap().gap(px(8.0));
    let run = ui.run();
    let region = diagnosis.region.clone();
    let fix_with = |fix: crate::fixes::Fix| {
        let label = fix.label();
        main_button(
            if rerun {
                format!("{label}{}", t(" and Run Again", "并重新运行"))
            } else {
                label
            },
            move || {
                let done = engine().fix_in(fix.clone(), region.clone());
                ui.then_rerun(done, rerun.then_some(run).flatten());
            },
        )
    };
    Some(match diagnosis.cause.clone() {
        Cause::NotAllowed {
            role: Some(role),
            accesses,
        } => {
            let policy = lenslet_core::policy::compile(&accesses);
            row()
                .child(main_button(
                    if rerun {
                        ts("Allow and Run Again", "允许并重新运行")
                    } else {
                        format!("{} {role}", t("Allow", "允许"))
                    },
                    move || {
                        let done = engine().grant(role.clone(), accesses.clone());
                        ui.then_rerun(done, rerun.then_some(run).flatten());
                    },
                ))
                .child(push_button(ts("Copy Policy", "复制策略"), move || {
                    ui.copy(
                        policy.clone(),
                        "Copied: add it to the role in your code",
                        "已复制：把它加到代码里的角色上",
                    )
                }))
                .into_element()
        }
        Cause::NotAllowed { role: None, .. } => return None,
        Cause::TimedOut { fix, .. }
        | Cause::OutOfMemory { fix, .. }
        | Cause::Throttled { fix, .. }
        | Cause::Visibility { fix: Some(fix) }
        | Cause::Undelivered { fix: Some(fix), .. } => row().child(fix_with(fix)).into_element(),
        Cause::KeptFromRole {
            role: Some(role), ..
        } => row()
            .child(main_button(
                ts("Show the Role", "查看角色"),
                move || ui.open(Page::Resource(ResourceId::new("iam", None, role.clone()))),
            ))
            .into_element(),
        Cause::ResourcePolicy {
            statement: Some(statement),
        } => row()
            .child(main_button(
                ts("Copy the Statement It Needs", "复制所需的语句"),
                move || {
                    ui.copy(
                        statement.clone(),
                        "Copied: add it to the resource's policy",
                        "已复制：把它加入该资源的策略",
                    )
                },
            ))
            .into_element(),
        Cause::Missing(m) => {
            let went = m.deleted_by.map(|d| d.0).or(m.made_before);
            // An object has no page of its own to open.
            let like = m.like.first().filter(|_| m.bucket.is_none()).cloned();
            if went.is_none() && like.is_none() {
                return None;
            }
            let mut buttons = row();
            if let Some(seq) = went {
                buttons = buttons.child(push_button(
                    ts("Show Where It Went", "查看它的去向"),
                    move || ui.show_call(seq),
                ));
            }
            if let Some(like) = like {
                buttons = buttons.child(push_button(
                    format!("{} {}", t("Open", "打开"), like.label()),
                    move || ui.open(Page::Resource(like.clone())),
                ));
            }
            buttons.into_element()
        }
        Cause::KnownGap { url, .. } => row()
            .child(push_button(
                ts("Open the Issue", "查看这个问题"),
                move || drop(open_url(&url)),
            ))
            .into_element(),
        _ => return None,
    })
}

// -- The tabs --------------------------------------------------------------------------

fn tabs(ui: Ui) -> impl IntoElement {
    let tab = move |which: Tab, label: fn() -> String, n: fn(&Summary) -> usize| {
        let on = move || ui.view.get() == which;
        nsh_base::tab()
            .selected(on)
            .on_press(move || ui.view.set(which))
            .flex_row()
            .items_center()
            .gap(px(5.0))
            .h(px(38.0))
            .flex_shrink_0()
            .relative()
            .child(
                words(label)
                    .font_weight(FontWeight::MEDIUM)
                    .transition_colors()
                    .duration(quick())
                    .text_color(move || if on() { ink() } else { ink2() }),
            )
            .child(
                note(move || match ui.summary.with(n) {
                    0 => String::new(),
                    _ if ui.narrow.get() && which != Tab::Calls => String::new(),
                    n => n.to_string(),
                })
                .text_color(ink3()),
            )
            .child(
                view()
                    .absolute()
                    .left(px(0.0))
                    .right(px(0.0))
                    .bottom(px(0.0))
                    .h(px(2.0))
                    .bg(move || if on() { ink() } else { clear() }),
            )
    };
    view().bg(pane()).pb(px(6.0)).child(
        view()
            .flex_row()
            .items_center()
            .px(px(EDGE))
            .border_b_1()
            .border_color(line())
            .child(
                nsh_base::tabs()
                    .flex_row()
                    .gap(move || px(if ui.narrow.get() { 13.0 } else { 20.0 }))
                    .flex_1()
                    .child(tab(Tab::Calls, || ts("Calls", "调用"), |s| s.calls))
                    .child(tab(Tab::Time, || ts("Time", "耗时"), |_| 0))
                    .child(tab(
                        Tab::Changes,
                        || ts("Changes", "改动"),
                        |s| s.changed.len(),
                    ))
                    .child(tab(
                        Tab::Permissions,
                        || ts("Permissions", "权限"),
                        |s| s.permissions.len(),
                    )),
            )
            .child(when(
                move || ui.view.get() == Tab::Calls,
                move || calls::finder(ui),
            )),
    )
}

/// A group of what a tab shows.
fn group(title: String) -> View {
    view()
        .px(px(10.0))
        .pt(px(16.0))
        .child(section(title).pb(px(6.0)))
}

/// Where the time went: in the command and in AWS, by service, in functions
/// and retries, and how long AWS took to act.
fn time(ui: Ui) -> AnyElement {
    let s = ui.summary;
    dynamic(move || {
        s.with(|s| {
            if s.calls == 0 {
                return calls::empty(ui).into_element();
            }
            let zh = zh();
            let mut page = view().pb(px(10.0));
            if let Some((own, aws_ms, after)) = segments(s.run.as_ref(), &s.timing)
                && own + aws_ms + after > 0
            {
                let parts = [
                    (own, bar(), ts("Your code", "你的代码")),
                    (aws_ms, accent(), ts("Waiting on AWS", "等待 AWS")),
                    (
                        after,
                        aws(),
                        ts("AWS, after it ended", "结束后 AWS 仍在处理"),
                    ),
                ];
                let all = (own + aws_ms + after) as f32;
                let mut whole = view()
                    .flex_row()
                    .h(px(10.0))
                    .rounded(px(4.0))
                    .overflow_hidden()
                    .gap(px(1.5));
                let mut legend = view().flex_row().flex_wrap().gap_x(px(20.0)).pt(px(8.0));
                for (ms, color, label) in parts.into_iter().filter(|p| p.0 > 0) {
                    whole = whole.child(
                        view()
                            .flex_1()
                            .flex_grow(ms as f32 / all)
                            .min_w(px(2.0))
                            .bg(color),
                    );
                    legend = legend.child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(7.0))
                            .child(view().w(px(8.0)).h(px(8.0)).rounded(px(2.0)).bg(color))
                            .child(note(label))
                            .child(note(took(ms)).text_color(ink())),
                    );
                }
                page = page.child(
                    group(ts("The whole run", "整次运行"))
                        .child(whole)
                        .child(legend),
                );
            }
            let slowest = s
                .timing
                .services
                .iter()
                .map(|x| x.max)
                .max()
                .unwrap_or(1)
                .max(1);
            let mut services = group(ts("By service", "按服务"));
            for x in &s.timing.services {
                let name = x.name.clone();
                let share = move |ms: u64| relative(ms as f32 / slowest as f32);
                services = services.child(
                    pressable(move || {
                        ui.service.set(Some(name.clone()));
                        ui.view.set(Tab::Calls);
                    })
                    .gap(px(14.0))
                    .h(px(32.0))
                    .px(px(8.0))
                    .mx(px(-8.0))
                    .child(icon(Icon::of_service(&x.name), 16.0))
                    .child(words(service_title(&x.name)).w(px(130.0)).truncate())
                    // To the slowest, over it to the median: how even they were.
                    .child(
                        view()
                            .relative()
                            .flex_1()
                            .h(px(6.0))
                            .child(
                                view()
                                    .absolute()
                                    .h(px(6.0))
                                    .min_w(px(3.0))
                                    .rounded(px(3.0))
                                    .w(share(x.max))
                                    .bg(bar().opacity(0.4)),
                            )
                            .child(
                                view()
                                    .absolute()
                                    .h(px(6.0))
                                    .min_w(px(3.0))
                                    .rounded(px(3.0))
                                    .w(share(x.p50))
                                    .bg(bar()),
                            ),
                    )
                    .child(
                        note(if zh {
                            format!("{} 次", x.calls)
                        } else {
                            count(x.calls, "call", "calls", "")
                        })
                        .w(px(58.0))
                        .text_right(),
                    )
                    .child(
                        note(format!(
                            "{} {} · {} {}",
                            t("median", "中位"),
                            took(x.p50),
                            t("slowest", "最慢"),
                            took(x.max)
                        ))
                        .w(px(210.0))
                        .text_right(),
                    ),
                );
            }
            page = page.child(services);

            let mut facts = group(ts("Worth knowing", "细节"));
            let calls_link = |seq: usize, label: String| {
                view()
                    .flex_row()
                    .child(link(label, move || ui.show_call(seq)))
                    .into_element()
            };
            if let Some((seq, what, ms)) = s.timing.slowest.first() {
                facts = facts.child(field(
                    ts("Slowest call", "最慢的调用"),
                    calls_link(*seq, format!("{what} · {}", took(*ms))),
                ));
            }
            let f = &s.functions;
            if f.runs > 0 {
                let mut parts = vec![if zh {
                    format!("运行 {} 次", f.runs)
                } else {
                    count(f.runs, "run", "runs", "")
                }];
                if f.cold > 0 {
                    parts.push(if zh {
                        format!("冷启动 {} 次", f.cold)
                    } else {
                        count(f.cold, "cold start", "cold starts", "")
                    });
                }
                if let Some((used, of)) = f.memory {
                    parts.push(format!("{} {used} / {of} MB", t("memory", "内存")));
                }
                facts = facts.child(field(
                    ts("Functions", "函数"),
                    note(parts.join(" · ")).text_color(ink()).into_element(),
                ));
            }
            let r = &s.retries;
            if r.attempts > 0 || r.throttled > 0 {
                let mut parts = Vec::new();
                if r.attempts > 0 {
                    parts.push(if zh {
                        format!("{} 次，{} 个调用最终成功", r.attempts, r.rescued)
                    } else {
                        format!(
                            "{}, {} came through",
                            count(r.attempts, "retry", "retries", ""),
                            r.rescued
                        )
                    });
                }
                if r.throttled > 0 {
                    parts.push(if zh {
                        format!("{} 次被限流", r.throttled)
                    } else {
                        format!("{} throttled", r.throttled)
                    });
                }
                facts = facts.child(field(
                    ts("Retries", "重试"),
                    view()
                        .flex_row()
                        .child(link(parts.join(" · "), move || {
                            ui.filter.set(Filter::Retried);
                            ui.view.set(Tab::Calls);
                        }))
                        .into_element(),
                ));
            }
            if let Some((seq, what, ms)) = &s.timing.lag {
                facts = facts.child(field(
                    ts("AWS reacted in", "AWS 响应"),
                    calls_link(
                        *seq,
                        if zh {
                            format!("最久 {}（{what}）", took(*ms))
                        } else {
                            format!("up to {} ({what})", took(*ms))
                        },
                    ),
                ));
            }
            page.child(facts).into_element()
        })
    })
    .into_element()
}

/// What it changed; and what Lenslet itself changed that still stands.
fn changes(ui: Ui) -> AnyElement {
    let changed = computed(move || ui.summary.with(|s| s.changed.clone()));
    let kept = computed(move || ui.snap.with(|s| (s.overrides.clone(), s.retired.clone())));
    dynamic(move || {
        let (changed, (standing, retired)) = (changed.get(), kept.get());
        let mut page = view().pb(px(10.0));
        if !standing.is_empty() || !retired.is_empty() {
            let mut fixes = group(ts("Local fixes", "本地修复")).child(
                note(ts(
                    "Lenslet changed these, not your code. Copy the code to make a fix yours.",
                    "这些是 Lenslet 改的，不是你的代码。复制代码，就能让修复成为代码的一部分。",
                ))
                .pb(px(4.0)),
            );
            for o in standing.iter() {
                let (key, code) = (o.key.clone(), o.snippet());
                fixes = fixes.child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .h(px(42.0))
                        .child(mono(fixed(o)).flex_1().truncate().selectable(true))
                        .child(push_button(ts("Copy Code", "复制代码"), move || {
                            ui.copy(code.clone(), "Copied", "已复制")
                        }))
                        .child(push_button(ts("Take Back", "撤回"), move || {
                            ui.revert(key.clone())
                        })),
                );
            }
            for o in retired.iter() {
                fixes = fixes.child(
                    note(format!(
                        "{} {}",
                        fixed(o),
                        t("(your code sets it now)", "（代码已自己设置）")
                    ))
                    .text_color(ink3())
                    .py(px(4.0)),
                );
            }
            page = page.child(fixes);
        }
        let mut list = group(if ui.run().is_some() {
            ts("This run changed", "这次运行改了")
        } else {
            ts("Changed so far", "到目前为止的改动")
        });
        if changed.is_empty() {
            list = list.child(nothing(ts("Nothing", "没有改动")));
        }
        const MOST: usize = 200;
        let more = changed.len().saturating_sub(MOST);
        for (seq, operation, what) in changed.into_iter().take(MOST) {
            list = list.child(
                pressable(move || ui.show_call(seq))
                    .gap(px(14.0))
                    .h(px(30.0))
                    .px(px(8.0))
                    .mx(px(-8.0))
                    .child(mono(what).flex_1().truncate())
                    .child(note(operation).text_color(ink3())),
            );
        }
        if more > 0 {
            list = list.child(note(format!("+{more}")));
        }
        page.child(list).into_element()
    })
    .into_element()
}

/// One of Lenslet's changes, in a line.
fn fixed(o: &Override) -> String {
    match &o.what {
        OverrideKind::Grant { role, allowed } => {
            let mut actions: Vec<&str> = allowed.iter().map(|a| a.action.as_str()).collect();
            actions.sort_unstable();
            actions.dedup();
            format!("{role}: {} {}", t("allowed", "允许"), actions.join(", "))
        }
        OverrideKind::Fix {
            target,
            setting,
            value,
        } => match o.lets_in() {
            Some(who) => format!("{target}: {} {who}", t("allowed", "允许")),
            None => format!("{target}: {setting} = {value}"),
        },
    }
}

/// The IAM permissions the calls needed, as a policy to take along.
fn permissions(ui: Ui) -> AnyElement {
    let needed = computed(move || ui.summary.with(|s| s.permissions.clone()));
    dynamic(move || {
        let needed = needed.get();
        let page = view().pb(px(10.0));
        if needed.is_empty() {
            return page
                .child(
                    group(ts("IAM permissions", "IAM 权限"))
                        .child(nothing(ts("None needed", "不需要权限"))),
                )
                .into_element();
        }
        let mut list = group(ts("What its calls needed", "这些调用需要的权限"));
        for a in needed.iter().take(300) {
            list = list.child(
                view()
                    .flex_row()
                    .gap(px(14.0))
                    .py(px(4.0))
                    .child(mono(a.action.clone()).flex_1().truncate().selectable(true))
                    .child(
                        mono(a.resource.clone())
                            .flex_1()
                            .flex_grow(1.6)
                            .truncate()
                            .text_color(ink2())
                            .selectable(true),
                    ),
            );
        }
        page.child(list)
            .child(
                view()
                    .flex_row()
                    .gap(px(8.0))
                    .px(px(10.0))
                    .pt(px(12.0))
                    .child(push_button(ts("Copy Policy", "复制策略"), move || {
                        ui.copy(ui.policy(), "Copied the IAM policy", "已复制 IAM 策略")
                    }))
                    .child(push_button(ts("Save…", "保存…"), move || {
                        ui.save_policy()
                    })),
            )
            .into_element()
    })
    .into_element()
}
