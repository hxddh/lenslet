//! The rail, on the window's own ground: the runs, then every resource the
//! local account holds, each with its count, and at the bottom the account
//! itself.

use std::collections::HashMap;

use nsh_core::{
    element::desktop::{MenuItem, popup_menu_at},
    platform::Os,
    prelude::*,
};

use super::{BAR, GAP, Page, Ui, engine, run::took, style::*, t, time_label, ts};
use crate::session::{Resource, Run, now_ms};

/// A resource that just appeared stays marked this long.
const NEW_FOR_MS: u64 = 4000;

/// A service's name as AWS writes it.
pub fn service_title(service: &str) -> String {
    match service {
        "s3" => "S3",
        "dynamodb" => "DynamoDB",
        "sqs" => "SQS",
        "sns" => "SNS",
        "sts" => "STS",
        "iam" => "IAM",
        "kms" => "KMS",
        "lambda" => "Lambda",
        "secretsmanager" => "Secrets Manager",
        "ssm" => "Parameter Store",
        "events" => "EventBridge",
        "logs" => "CloudWatch Logs",
        "states" => "Step Functions",
        "kinesis" => "Kinesis",
        "monitoring" => "CloudWatch",
        "cognito-idp" => "Cognito",
        "firehose" => "Firehose",
        "apigateway" | "execute-api" => "API Gateway",
        "ses" => "SES",
        "aws" => "AWS",
        other => return other.to_uppercase(),
    }
    .to_string()
}

/// Past this many resources, each service has a heading: where most have
/// several, for a heading over each one alone only doubles the list.
const FLAT: usize = 12;
const EACH: usize = 3;

pub fn count_label(service: &str, n: u64) -> String {
    let (one, many, zh) = match service {
        "s3" => ("object", "objects", "个对象"),
        "dynamodb" => ("item", "items", "项"),
        "sqs" => ("message", "messages", "条消息"),
        "cognito-idp" => ("user", "users", "个用户"),
        "ses" => ("email", "emails", "封邮件"),
        _ => return n.to_string(),
    };
    if super::lang().get() == super::Lang::Zh {
        format!("{n} {zh}")
    } else if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

pub fn sidebar(ui: Ui) -> impl IntoElement {
    // macOS's window controls sit at the top; elsewhere the app's name does.
    let header = view()
        .h(px(BAR + 2.0 * GAP))
        .px(px(18.0))
        .flex_row()
        .items_center()
        .gap(px(9.0))
        .window_drag(true)
        .child(when(
            move || os() != Os::MacOs,
            move || {
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(9.0))
                    .child(mark(22.0))
                    .child(
                        words("Lenslet")
                            .text_size(px(14.0))
                            .font_weight(FontWeight::SEMIBOLD),
                    )
            },
        ));
    view()
        .flex_1()
        .child(header)
        .child(
            scroll().flex_1().child(
                view()
                    .px(px(10.0))
                    .pb(px(14.0))
                    .child(runs(ui))
                    .child(resources(ui)),
            ),
        )
        .child(account(ui))
}

fn title(words: fn() -> String) -> impl IntoElement {
    section(words).px(px(8.0)).pb(px(5.0))
}

/// A row that opens `page`: raised while it is the one on show.
fn row(ui: Ui, page: Page, high: f32) -> View {
    let (target, me) = (page.clone(), page);
    let on = computed(move || ui.page.with(|p| *p == me));
    view()
        .role(AccessibilityRole::Button)
        .on_press(move || ui.open(target.clone()))
        .flex_row()
        .items_center()
        .gap(px(9.0))
        .px(px(8.0))
        .h(px(high))
        .rounded(radius())
        .transition_colors()
        .duration(quick())
        .ease_out()
        .hover(|s| s.bg(hover_bg()))
        // Over the hover's own fill, not in its place.
        .child(
            view()
                .absolute()
                .top(px(0.0))
                .bottom(px(0.0))
                .left(px(0.0))
                .right(px(0.0))
                .rounded(radius())
                .border_1()
                .border_color(move || if on.get() { line() } else { clear() })
                .bg(move || if on.get() { raised() } else { clear() }),
        )
}

/// The fill of the row on show: a pane's own, so it reads as the tab of it.
fn raised() -> AdaptiveColor {
    AdaptiveColor::rgb(0xffffff, 0x26262e)
}

// -- Runs ----------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum State {
    Running,
    Passed,
    Failed,
}

fn runs(ui: Ui) -> impl IntoElement {
    let failed_of = move |id: u64| ui.snap.with(|s| s.stats.of_run(Some(id)).failed);
    let list = each(
        move || {
            ui.snap
                .with(|s| s.runs.iter().rev().take(50).cloned().collect::<Vec<Run>>())
        },
        |r: &Run| r.id,
        move |run, _| {
            let id = run.get_untracked().id;
            let failed = computed(move || failed_of(id));
            let state = computed(move || match run.get().exit {
                None => State::Running,
                // (Interrupted is no failure.)
                Some(0 | 130) => State::Passed,
                _ => State::Failed,
            });
            let facts = move || {
                let r = run.get();
                let at = time_label(r.started_ms);
                let mut line = match r.ended_ms {
                    Some(end) => format!("{at} · {}", took(end.saturating_sub(r.started_ms))),
                    None => format!("{at} · {}", t("running", "运行中")),
                };
                match (failed.get(), super::lang().get()) {
                    (0, _) => {}
                    (n, super::Lang::Zh) => line.push_str(&format!(" · {n} 次失败")),
                    (n, super::Lang::En) => line.push_str(&format!(" · {n} failed")),
                }
                line
            };
            row(ui, Page::Run(id), 46.0)
                .on_context_menu(move |e: &ContextMenuEvent| {
                    ui.open(Page::Run(id));
                    drop(popup_menu_at(super::run::run_menu(ui, id), e.page_position));
                })
                .child(pip(state))
                .child(
                    view()
                        .flex_1()
                        .child(
                            mono(move || run.get().command.trim().to_string())
                                .truncate()
                                // What it did was undone (a rewind, a new account).
                                .text_color(move || if run.get().undone { ink3() } else { ink() }),
                        )
                        .child(note(facts).text_color(ink3()).truncate()),
                )
        },
    );
    let none = when(
        move || ui.snap.with(|s| s.runs.is_empty()),
        move || {
            note(|| {
                ts(
                    "Commands you run in the terminal are kept here.",
                    "在终端里运行的命令会记在这里。",
                )
            })
            .text_color(ink3())
            .px(px(8.0))
            .py(px(4.0))
        },
    );
    view()
        .gap(px(1.0))
        .child(title(|| ts("Runs", "运行")))
        .child(
            row(ui, Page::Activity, 30.0)
                .child(icon(Icon::Calls, 16.0))
                .child(words(|| ts("All activity", "全部活动")).flex_1())
                .child(
                    note(move || match ui.snap.with(|s| s.stats.all.calls) {
                        0 => String::new(),
                        n => n.to_string(),
                    })
                    .text_color(ink3()),
                ),
        )
        .child(list)
        .child(none)
}

/// How a run ended: filled red, it failed; a ring, it did not; it breathes
/// while it runs.
fn pip(state: Memo<State>) -> impl IntoElement {
    let bright = signal(true);
    set_interval(std::time::Duration::from_millis(700), move || {
        if state.get_untracked() == State::Running && !reduce_motion() {
            bright.update(|b| *b = !*b);
        }
    });
    view()
        .w(px(8.0))
        .h(px(8.0))
        .mx(px(4.0))
        .flex_shrink_0()
        .rounded(px(4.0))
        .border(px(1.5))
        .border_color(move || match state.get() {
            State::Failed => red(),
            State::Running => accent(),
            State::Passed => ink3(),
        })
        .bg(move || match state.get() {
            State::Failed => red(),
            State::Running => accent(),
            State::Passed => clear(),
        })
        .opacity(move || {
            if state.get() == State::Running && !bright.get() {
                0.35_f32
            } else {
                1.0
            }
        })
        .transition_opacity()
        .duration(600.0)
}

// -- Resources --------------------------------------------------------------------------

/// A line of the list of resources.
#[derive(Clone, PartialEq)]
enum Line {
    Service(&'static str),
    One(&'static str, Resource),
}

fn resources(ui: Ui) -> impl IntoElement {
    // When each was first seen, to mark the new ones; what was there before
    // the window opened is not new.
    let first_seen = signal(HashMap::<String, u64>::new());
    let now = signal(now_ms());
    let opened = now_ms();
    let lines = computed(move || {
        let groups = ui.snap.with(|s| s.resources.clone());
        let all: usize = groups.iter().map(|g| g.items.len()).sum();
        let services = groups.iter().filter(|g| !g.items.is_empty()).count();
        let headed = all > FLAT && all >= services * EACH;
        let mut lines = Vec::new();
        for g in groups.iter() {
            if headed && !g.items.is_empty() {
                lines.push(Line::Service(g.service));
            }
            // Every account has the roles AWS makes for itself; they are not
            // what your code made.
            let yours =
                |r: &&Resource| !(g.service == "iam" && r.name.starts_with("AWSServiceRoleFor"));
            lines.extend(
                g.items
                    .iter()
                    .filter(yours)
                    .map(|r| Line::One(g.service, r.clone())),
            );
        }
        lines
    });
    effect(move || {
        let present: Vec<String> = lines.with(|l| {
            l.iter()
                .filter_map(|l| match l {
                    Line::One(service, r) => Some(format!("{service}/{}", r.label())),
                    Line::Service(_) => None,
                })
                .collect()
        });
        let at = now_ms();
        first_seen.update(|seen| {
            seen.retain(|k, _| present.contains(k));
            for key in present {
                seen.entry(key).or_insert(at);
            }
        });
        now.set(at);
    });
    set_interval(std::time::Duration::from_millis(1000), move || {
        let at = now_ms();
        if first_seen.with_untracked(|s| {
            s.values()
                .any(|&seen| at.saturating_sub(seen) < NEW_FOR_MS + 1000)
        }) {
            now.set(at);
        }
    });
    let list = each(
        move || lines.get(),
        |l: &Line| match l {
            Line::Service(s) => format!("{s}/"),
            Line::One(s, r) => format!("{s}/{}", r.label()),
        },
        move |held, _| match held.get_untracked() {
            Line::Service(service) => view()
                .pt(px(9.0))
                .pb(px(2.0))
                .px(px(8.0))
                .child(note(move || service_title(service)).text_color(ink3()))
                .into_element(),
            Line::One(service, r) => {
                let key = format!("{service}/{}", r.label());
                let is_new = computed(move || {
                    let at = now.get();
                    first_seen.with(|s| {
                        s.get(&key).is_some_and(|&seen| {
                            seen > opened + 2000 && at.saturating_sub(seen) < NEW_FOR_MS
                        })
                    })
                });
                row(ui, Page::Resource(r.key(service)), 30.0)
                    .child(icon(Icon::of_service(service), 16.0))
                    .child(words(r.label()).flex_1().truncate())
                    .child(when(
                        move || is_new.get(),
                        || {
                            view()
                                .w(px(6.0))
                                .h(px(6.0))
                                .flex_shrink_0()
                                .rounded(px(3.0))
                                .bg(accent())
                        },
                    ))
                    .child(
                        note(move || match held.get() {
                            Line::One(service, r) => {
                                r.count.map(|n| count_label(service, n)).unwrap_or_default()
                            }
                            Line::Service(_) => String::new(),
                        })
                        .flex_shrink_0()
                        .text_color(ink3()),
                    )
                    .into_element()
            }
        },
    );
    view()
        .pt(px(20.0))
        .gap(px(1.0))
        .child(title(|| ts("Resources", "资源")))
        .child(when(
            move || lines.with(|l| l.is_empty()),
            move || {
                note(|| {
                    ts(
                        "What your code creates appears here.",
                        "代码创建的资源会出现在这里。",
                    )
                })
                .text_color(ink3())
                .px(px(8.0))
                .py(px(4.0))
            },
        ))
        .child(list)
}

// -- The account -------------------------------------------------------------------------

/// The account, at its address: press to take the environment along.
fn account(ui: Ui) -> impl IntoElement {
    view().p(px(10.0)).child(
        view()
            .tooltip(tip(|| {
                ts(
                    "Copy the environment that points an SDK here",
                    "复制环境变量，让任何 SDK 指向这里",
                )
            }))
            .child(
                pressable(move || ui.copy_env())
                    .on_context_menu(move |e: &ContextMenuEvent| {
                        drop(popup_menu_at(
                            vec![
                                MenuItem::new(t("Copy Environment", "复制环境变量"))
                                    .on_select(move || ui.copy_env()),
                                MenuItem::new(t("Copy Endpoint URL", "复制端点地址")).on_select(
                                    move || {
                                        ui.copy(
                                            engine().endpoint(),
                                            "Copied the endpoint",
                                            "已复制端点",
                                        )
                                    },
                                ),
                                MenuItem::separator(),
                                MenuItem::new(t("Save Account…", "保存账户…"))
                                    .on_select(move || ui.save_account()),
                                MenuItem::new(t("New Empty Account…", "新建空账户…"))
                                    .on_select(move || ui.new_account()),
                            ],
                            e.page_position,
                        ))
                    })
                    .px(px(8.0))
                    .py(px(7.0))
                    .child(
                        view()
                            .flex_1()
                            .child(
                                words(|| ts("Local account", "本地账户"))
                                    .font_weight(FontWeight::MEDIUM),
                            )
                            .child(
                                mono(|| {
                                    engine()
                                        .endpoint()
                                        .trim_start_matches("http://")
                                        .to_string()
                                })
                                .text_color(ink3()),
                            )
                            .child(when(super::kept_elsewhere, || {
                                note(|| {
                                    ts(
                                        "Not kept: another window keeps its own",
                                        "不自动保留：已有另一个窗口",
                                    )
                                })
                                .text_color(orange())
                            })),
                    ),
            ),
    )
}
