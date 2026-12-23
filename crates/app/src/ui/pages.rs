//! The content pages besides the calls: the welcome (how to start, before
//! anything happened) and one resource (what it holds, and the calls that
//! touched it).

use nsh_base::{DataTableColumn, DataTablePress, DataTableRows};
use nsh_core::prelude::*;
use std::sync::Arc;

use super::{Page, Ui, calls, engine, sidebar::service_title, style::*, t, ts};
use crate::{
    resources::{Contents, clock},
    session::Resource,
};

// -- Welcome ---------------------------------------------------------------------

/// Before anything happened: what Lenslet is and how to start, in one step.
pub fn welcome(ui: Ui) -> AnyElement {
    scroll().flex_1().child(welcome_steps(ui)).into_element()
}

fn welcome_steps(ui: Ui) -> impl IntoElement {
    let project = std::rc::Rc::new(crate::project::test_commands(
        &crate::shell::default_folder(),
    ));
    let has_project = !project.is_empty();
    let example_owned = move |command: String, about: fn() -> String| {
        let run = command.clone();
        nsh_base::button()
            .on_press(move || {
                ui.terminal.set(true);
                ui.run.set(Some(run.clone()));
            })
            .flex_row()
            .items_center()
            .gap(px(10.0))
            .px(px(10.0))
            .py(px(8.0))
            .rounded(px(8.0))
            .bg(fill_bg())
            .hover(|s| s.bg(hover_bg()))
            .child(icon(Icon::Terminal, 15.0))
            .child(text(command).font_family(MONO).text_size(px(12.0)).flex_1())
            .child(text(about).text_size(small()).text_color(secondary_text()))
    };
    let example = move |command: &'static str, about: fn() -> String| {
        nsh_base::button()
            .on_press(move || {
                ui.terminal.set(true);
                ui.run.set(Some(command.to_string()));
            })
            .flex_row()
            .items_center()
            .gap(px(10.0))
            .px(px(10.0))
            .py(px(8.0))
            .rounded(px(8.0))
            .bg(fill_bg())
            .hover(|s| s.bg(hover_bg()))
            .child(icon(Icon::Terminal, 15.0))
            .child(text(command).font_family(MONO).text_size(px(12.0)).flex_1())
            .child(text(about).text_size(small()).text_color(secondary_text()))
    };
    view()
        .p(px(36.0))
        .gap(px(18.0))
        .max_w(px(720.0))
        .child(
            view()
                .gap(px(6.0))
                .child(mark(44.0))
                .child(
                    text(move || ts("Your local AWS account is ready", "你的本地 AWS 账户已就绪"))
                        .text_size(px(22.0))
                        .font_weight(FontWeight::BOLD),
                )
                .child(
                    text(move || {
                        format!(
                            "{} {} {}",
                            t("S3, DynamoDB, SQS, Lambda and fourteen more services, on", "S3、DynamoDB、SQS、Lambda 等 18 个服务，运行在"),
                            engine().endpoint(),
                            t("— in memory, in this app.", "——在内存里，就在这个应用中。"),
                        )
                    })
                    .text_size(body())
                    .text_color(secondary_text()),
                ),
        )
        .child(when(
            || super::last_account().is_some(),
            move || {
                // The account kept as Lenslet last ran: offered, never opened unasked.
                nsh_base::button()
                    .on_press(move || ui.open_last_account())
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .px(px(12.0))
                    .py(px(10.0))
                    .rounded(px(8.0))
                    .bg(fill_bg())
                    .hover(|s| s.bg(hover_bg()))
                    .child(icon(Icon::Restart, 15.0))
                    .child(
                        text(move || ts("Open the account from last time", "打开上次的账户"))
                            .font_weight(FontWeight::SEMIBOLD)
                            .flex_1(),
                    )
                    .child(
                        text(move || {
                            let saved = super::last_account().map(|(_, at)| super::ago(*at)).unwrap_or_default();
                            match super::lang().get() {
                                super::Lang::Zh => format!("{saved}保存"),
                                super::Lang::En => format!("saved {saved}"),
                            }
                        })
                        .text_size(small())
                        .text_color(secondary_text()),
                    )
            },
        ))
        .child(when(super::kept_elsewhere, move || {
            text(move || {
                ts(
                    "Another Lenslet window keeps its account for next time; this one does not. Save it to keep it (File → Save Account).",
                    "另一个 Lenslet 窗口会保留它的账户供下次打开；这个窗口不会。要保留这个账户，请保存它（文件 → 保存账户）。",
                )
            })
            .text_size(small())
            .text_color(secondary_text())
        }))
        // The project's own tests, as it says to run them: the first run.
        .child(when(
            has_project,
            move || {
                let mut row = view()
                    .gap(px(8.0))
                    .child(section(|| ts("Run this project's tests", "运行这个项目的测试")));
                for command in project.iter().cloned() {
                    row = row.child(example_owned(command, || ts("in the terminal below", "在下方终端里")));
                }
                row
            },
        ))
        .child(
            view()
                .gap(px(8.0))
                .child(section(|| ts("Run your code in the terminal below", "在下方终端里运行你的代码")))
                .child(
                    text(move || {
                        ts(
                            "It is already pointed here: any AWS SDK or the AWS CLI you run there talks to this account. Try:",
                            "它已经指向这里：在终端里运行的任何 AWS SDK 或 AWS CLI 都会访问这个账户。试试：",
                        )
                    })
                    .text_size(body()),
                )
                .child(example("aws s3 mb s3://demo-bucket", || ts("create a bucket", "创建存储桶")))
                .child(example(
                    "aws sqs create-queue --queue-name jobs",
                    || ts("create a queue", "创建队列"),
                ))
                .child(example(
                    "aws dynamodb create-table --table-name orders --attribute-definitions AttributeName=id,AttributeType=S --key-schema AttributeName=id,KeyType=HASH --billing-mode PAY_PER_REQUEST",
                    || ts("create a table", "创建表"),
                )),
        )
        .child(
            view()
                .gap(px(8.0))
                .child(section(|| ts("Or from any shell", "或者在任何终端里")))
                .child(
                    text(move || engine().env())
                        .font_family(MONO)
                        .text_size(px(12.0))
                        .selectable(true)
                        .p(px(10.0))
                        .rounded(px(8.0))
                        .bg(fill_bg()),
                )
                .child(view().flex_row().child(push_button(|| ts("Copy Environment", "复制环境变量"), move || ui.copy_env()))),
        )
}

fn col(key: &str, title: String, width: f32) -> DataTableColumn {
    let mut c = DataTableColumn::default();
    c.key = SharedString::from(key.to_string());
    c.title = Some(title.into());
    c.width = Some(px(width));
    c.min_width = Some(px(50.0));
    c.resizable = Some(true);
    c
}

/// A small read-only table, as tall as its rows.
fn table_of(
    columns: impl Fn() -> Vec<DataTableColumn> + 'static,
    data: impl Fn() -> DataTableRows + 'static,
    on_open: impl Fn(usize) + 'static,
    rows: impl Fn() -> usize + 'static,
) -> impl IntoElement {
    let mut classes = nsh_base::DataTableClasses::default();
    classes.header_cell = Some("text-[11px] font-medium text-muted-foreground px-2".into());
    classes.cell = Some("px-2".into());
    classes.row_hover = Some("bg-black/[0.03] dark:bg-white/[0.04]".into());
    nsh_base::data_table()
        .columns(columns)
        .data(data)
        .row_height(px(24.0))
        .header_height(px(26.0))
        .stripe(true)
        .resizable_columns(true)
        .text_size(px(12.5))
        .classes(classes)
        .on_row_press(move |p: &DataTablePress| {
            if p.clicks == 2 {
                on_open(p.row as usize)
            }
        })
        .h(move || px(26.0 + 24.0 * rows().clamp(1, 14) as f32 + 2.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(separator())
}

// -- One resource -------------------------------------------------------------

pub fn resource(ui: Ui) -> AnyElement {
    let which = computed(move || match ui.page.get() {
        Page::Resource(id) => Some(id),
        _ => None,
    });
    let holder = computed(move || {
        let id = which.get()?;
        ui.snap.with(|s| {
            let group = s.resources.iter().find(|g| g.service == id.service)?;
            let held = group.items.iter().find(|r| r.key(group.service) == id)?;
            Some((group.service, held.clone()))
        })
    });
    let contents = signal(None::<Contents>);
    let preview = signal(None::<(String, String)>);
    let fetch_seq = std::rc::Rc::new(std::cell::Cell::new(0u64));
    let preview_seq = std::rc::Rc::new(std::cell::Cell::new(0u64));
    // Fetch what it holds when it is opened, and again when what exists
    // changed (not on every call). A fetch for another resource than the
    // one now open, or superseded by a newer fetch, is dropped.
    let fetch = {
        let fetch_seq = fetch_seq.clone();
        move || {
            let Some((service, resource)) = holder.get_untracked() else {
                return;
            };
            let asked = which.get_untracked();
            let seq = fetch_seq.get().wrapping_add(1);
            fetch_seq.set(seq);
            let fetch = engine().contents(service, resource);
            let fetch_seq = fetch_seq.clone();
            ui.spawn(async move {
                let contents_of = fetch.await;
                // The page may have closed meanwhile (its memo gone with it).
                if fetch_seq.get() == seq && untracked(|| which.try_get()) == Some(asked) {
                    contents.set(Some(contents_of));
                }
            });
        }
    };
    let inventory = computed(move || ui.snap.with(|s| Arc::as_ptr(&s.resources) as usize));
    {
        let fetch_seq = fetch_seq.clone();
        let preview_seq = preview_seq.clone();
        effect(move || {
            let _ = which.get();
            fetch_seq.set(fetch_seq.get().wrapping_add(1));
            preview_seq.set(preview_seq.get().wrapping_add(1));
            contents.set(None);
            preview.set(None);
        });
    }
    {
        let fetch = fetch.clone();
        effect(move || {
            let _ = (which.get(), inventory.get());
            fetch();
        });
    }
    // Deleted while open: what it held is gone with it.
    effect(move || {
        if which.get().is_some() && holder.with(|h| h.is_none()) {
            contents.set(None);
            preview.set(None);
        }
    });
    let touched = computed(move || {
        let Some(id) = which.get() else {
            return Vec::new();
        };
        ui.snap.with(|s| {
            s.calls
                .iter()
                .rev()
                .filter(|c| c.touches(&id))
                .take(200)
                .map(|c| {
                    (
                        c.seq,
                        clock(c.at_ms),
                        c.operation.clone(),
                        calls::status_text(c),
                        c.failed(),
                    )
                })
                .collect::<Vec<_>>()
        })
    });

    // How it is doing, from the calls that touched it.
    let health = computed(move || {
        let Some(id) = which.get() else {
            return super::health::Health::default();
        };
        ui.snap
            .with(|s| super::health::of(&s.calls, &s.resources, &id))
    });
    let link = move |label: Box<dyn Fn(&super::health::Health) -> String>,
                     on_press: Box<dyn Fn(&super::health::Health)>| {
        nsh_base::button()
            .on_press(move || health.with_untracked(|h| on_press(h)))
            .rounded(radius())
            .hover(|s| s.bg(hover_bg()))
            .child(
                text(move || health.with(|h| label(h)))
                    .text_size(small())
                    .text_color(accent()),
            )
    };
    let plain = move |label: Box<dyn Fn(&super::health::Health) -> String>| {
        text(move || health.with(|h| label(h)))
            .text_size(small())
            .text_color(secondary_text())
    };
    // The `i`th queue or function `pick` names, opening its page in
    // `service`; the first one led by `lead`.
    let queue_link = move |pick: fn(&super::health::Queue) -> Vec<String>,
                           i: usize,
                           lead: fn() -> String,
                           service: &'static str| {
        when(
            move || health.with(|h| h.queue.as_ref().is_some_and(|q| pick(q).len() > i)),
            move || {
                link(
                    Box::new(move |h| {
                        let name = h
                            .queue
                            .as_ref()
                            .and_then(|q| pick(q).get(i).cloned())
                            .unwrap_or_default();
                        if i == 0 {
                            format!("{} {name}", lead())
                        } else {
                            name
                        }
                    }),
                    Box::new(move |h| {
                        if let Some(name) = h.queue.as_ref().and_then(|q| pick(q).get(i).cloned()) {
                            // In the queue's own Region.
                            let region = which.get_untracked().and_then(|id| id.region);
                            ui.page.set(Page::Resource(crate::session::ResourceId::new(
                                service,
                                region.as_deref(),
                                name,
                            )));
                        }
                    }),
                )
            },
        )
    };
    let overview = when(
        move || health.with(|h| h.calls > 0 || h.queue.is_some()),
        move || {
            view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(8.0))
                .child(plain(Box::new(|h| {
                    let mut parts = Vec::new();
                    if h.calls > 0 {
                        parts.push(match super::lang().get() {
                            super::Lang::Zh => format!("{} 次调用", h.calls),
                            super::Lang::En => {
                                format!("{} call{}", h.calls, if h.calls == 1 { "" } else { "s" })
                            }
                        });
                    }
                    if h.failed > 0 {
                        parts.push(format!("{} {}", h.failed, t("failed", "次失败")));
                    }
                    if h.throttled > 0 {
                        parts.push(format!("{} {}", h.throttled, t("throttled", "次被限流")));
                    }
                    if let Some(r) = &h.runs {
                        let mut run = match super::lang().get() {
                            super::Lang::Zh => format!("运行 {} 次", r.count),
                            super::Lang::En => {
                                format!("{} run{}", r.count, if r.count == 1 { "" } else { "s" })
                            }
                        };
                        if r.p95_ms > 0.0 {
                            run.push_str(&format!(
                                " · p95 {}",
                                crate::functions::ms_label(r.p95_ms)
                            ));
                        }
                        if r.cold > 0 {
                            run.push_str(&match super::lang().get() {
                                super::Lang::Zh => format!(" · 冷启动 {} 次", r.cold),
                                super::Lang::En => format!(
                                    " · {} cold start{}",
                                    r.cold,
                                    if r.cold == 1 { "" } else { "s" }
                                ),
                            });
                        }
                        if let Some((used, of)) = r.memory {
                            run.push_str(&format!(" · {used} / {of} MB"));
                        }
                        parts.push(run);
                    }
                    parts.join(" · ")
                })))
                .child(when(
                    move || health.with(|h| h.last_failure.is_some()),
                    move || {
                        link(
                            Box::new(|h| {
                                h.last_failure
                                    .as_ref()
                                    .map(|(_, what)| {
                                        format!("{} {what}", t("Last failure:", "最近一次失败："))
                                    })
                                    .unwrap_or_default()
                            }),
                            Box::new(move |h| {
                                if let Some((seq, _)) = h.last_failure {
                                    ui.show_call(seq);
                                }
                            }),
                        )
                    },
                ))
                .child(queue_link(
                    |q| q.redrive.iter().cloned().collect(),
                    0,
                    || ts("Failed messages go to", "失败的消息进入"),
                    "sqs",
                ))
                .child(queue_link(
                    |q| q.dead_letter_of.clone(),
                    0,
                    || ts("Dead-letter queue of", "是以下队列的死信队列："),
                    "sqs",
                ))
                .child(queue_link(
                    |q| q.dead_letter_of.clone(),
                    1,
                    String::new,
                    "sqs",
                ))
                .child(queue_link(
                    |q| q.dead_letter_of.clone(),
                    2,
                    String::new,
                    "sqs",
                ))
                .child(queue_link(
                    |q| q.consumers.clone(),
                    0,
                    || ts("Taken by", "消费者："),
                    "lambda",
                ))
                .child(queue_link(
                    |q| q.consumers.clone(),
                    1,
                    String::new,
                    "lambda",
                ))
                .child(queue_link(
                    |q| q.consumers.clone(),
                    2,
                    String::new,
                    "lambda",
                ))
        },
    );
    let header = view()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .child(dynamic(move || {
            let service = which.get().map_or("s3".to_string(), |id| id.service);
            icon_colored(Icon::of_service(service), 26.0, accent())
        }))
        .child(
            view()
                .flex_1()
                .child(
                    text(move || which.get().map(|id| id.label()).unwrap_or_default())
                        .text_size(px(18.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .selectable(true),
                )
                .child(
                    text(move || {
                        holder
                            .get()
                            .map(|(s, r)| {
                                if r.id == r.name || s == "monitoring" {
                                    service_title(s)
                                } else {
                                    format!("{} · {}", service_title(s), r.id)
                                }
                            })
                            .unwrap_or_else(|| ts("No longer exists", "已不存在"))
                    })
                    .text_size(small())
                    .text_color(secondary_text())
                    .selectable(true),
                ),
        )
        .child(push_button(
            || ts("Copy Name", "复制名称"),
            move || {
                if let Some((s, r)) = holder.get_untracked() {
                    let what = if s == "monitoring" { r.name } else { r.id };
                    ui.copy(what, "Copied", "已复制");
                }
            },
        ))
        .child(push_button(
            || ts("Refresh", "刷新"),
            move || {
                fetch();
            },
        ));

    let fields = each(
        move || contents.with(|c| c.as_ref().map(|c| c.fields.clone()).unwrap_or_default()),
        |f: &(String, String)| f.0.clone(),
        move |field, _| {
            let (label, _) = field.get_untracked();
            let label = move || super::label(&label);
            view()
                .flex_row()
                .gap(px(10.0))
                .py(px(2.0))
                .child(
                    text(label)
                        .w(px(150.0))
                        .text_size(small())
                        .text_color(secondary_text()),
                )
                .child(
                    text(move || field.get().1)
                        .flex_1()
                        .text_size(small())
                        .font_family(MONO)
                        .selectable(true),
                )
        },
    );
    let value = when(
        move || contents.with(|c| c.as_ref().is_some_and(|c| c.text.is_some())),
        move || {
            view()
                .gap(px(6.0))
                .child(section(|| ts("Value", "值")))
                .child(
                    text(move || {
                        contents
                            .with(|c| c.as_ref().and_then(|c| c.text.clone()).unwrap_or_default())
                    })
                    .font_family(MONO)
                    .text_size(px(11.5))
                    .selectable(true)
                    .p(px(10.0))
                    .rounded(px(8.0))
                    .bg(fill_bg()),
                )
        },
    );
    let rows_table = when(
        move || contents.with(|c| c.as_ref().is_some_and(|c| !c.columns.is_empty())),
        move || {
            let n = move || contents.with(|c| c.as_ref().map_or(0, |c| c.rows.len()));
            let preview_seq = preview_seq.clone();
            view()
                .gap(px(6.0))
                .child(
                    view()
                        .flex_row()
                        .child(section(move || match which.get().as_ref().map(|id| id.service.as_str()) {
                            Some("s3") => ts("Objects", "对象"),
                            Some("dynamodb") => ts("Items", "表项"),
                            Some("logs") => ts("Log events", "日志事件"),
                            Some("sns") => ts("Subscriptions", "订阅"),
                            Some("states") => ts("Executions", "执行"),
                            Some("events") => ts("Targets", "目标"),
                            Some("iam") => ts("Attached policies", "附加的策略"),
                            Some("sqs") => {
                                ts("Messages (peeked, none received)", "消息（仅查看，未接收）")
                            }
                            Some("monitoring") => ts("Datapoints", "数据点"),
                            _ => ts("Contents", "内容"),
                        }))
                        .child(view().flex_1())
                        .child(
                            text(move || {
                                let more =
                                    contents.with(|c| c.as_ref().is_some_and(|c| c.truncated));
                                format!("{}{}", n(), if more { "+" } else { "" })
                            })
                            .text_size(small())
                            .text_color(tertiary_text()),
                        ),
                )
                .child(table_of(
                    move || {
                        contents.with(|c| {
                            c.as_ref()
                                .map(|c| {
                                    c.columns
                                        .iter()
                                        .enumerate()
                                        .map(|(i, name)| {
                                            let width = if name == "Message" {
                                                520.0
                                            } else if i == 0 {
                                                240.0
                                            } else {
                                                160.0
                                            };
                                            col(&format!("c{i}"), super::label(name), width)
                                        })
                                        .collect()
                                })
                                .unwrap_or_default()
                        })
                    },
                    move || {
                        contents.with(|c| {
                            let Some(c) = c else {
                                return DataTableRows::new(0);
                            };
                            let mut rows = DataTableRows::new(c.rows.len());
                            for i in 0..c.columns.len() {
                                rows = rows.texts(
                                    &format!("c{i}"),
                                    c.rows.iter().map(|r| r.get(i).cloned().unwrap_or_default()),
                                );
                            }
                            rows
                        })
                    },
                    move |row| {
                        let Some((service, r)) = holder.get_untracked() else {
                            return;
                        };
                        match service {
                            "s3" => {
                                // An S3 object opens its text.
                                let Some(key) = contents.with_untracked(|c| {
                                    c.as_ref().and_then(|c| {
                                        c.rows.get(row).and_then(|r| r.first().cloned())
                                    })
                                }) else {
                                    return;
                                };
                                let seq = preview_seq.get().wrapping_add(1);
                                preview_seq.set(seq);
                                let fetch = engine().object_text(r.id.clone(), key.clone());
                                let asked = which.get_untracked();
                                let preview_seq = preview_seq.clone();
                                ui.spawn(async move {
                                    let text = fetch
                                        .await
                                        .unwrap_or_else(|| ts("(not text)", "（不是文本）"));
                                    // Another bucket or newer click happened meanwhile.
                                    if preview_seq.get() == seq
                                        && untracked(|| which.try_get()) == Some(asked)
                                    {
                                        preview.set(Some((key, text)));
                                    }
                                });
                            }
                            "sqs" => {
                                // A peeked SQS message shows its full body (pretty JSON if valid).
                                let msg = contents.with_untracked(|c| {
                                    let row = c.as_ref()?.rows.get(row)?;
                                    let body = row.first()?.clone();
                                    let id = row.get(3).cloned().unwrap_or_default();
                                    Some((id, body))
                                });
                                if let Some((id, body)) = msg {
                                    let title = if id.is_empty() {
                                        ts("Message", "消息")
                                    } else {
                                        format!("{} {id}", t("Message", "消息"))
                                    };
                                    preview.set(Some((title, pretty_if_json(&body))));
                                }
                            }
                            "dynamodb" => {
                                // A DynamoDB item shows all of its columns cleanly.
                                let item = contents.with_untracked(|c| {
                                    let c = c.as_ref()?;
                                    let row = c.rows.get(row)?;
                                    let title = row
                                        .first()
                                        .filter(|s| !s.is_empty())
                                        .cloned()
                                        .unwrap_or_else(|| ts("Item", "表项"));
                                    let mut lines = Vec::new();
                                    for (col, val) in c.columns.iter().zip(row.iter()) {
                                        if !val.is_empty() {
                                            lines.push(format!("{col}: {}", pretty_if_json(val)));
                                        }
                                    }
                                    Some((title, lines.join("\n")))
                                });
                                if let Some(item) = item {
                                    preview.set(Some(item));
                                }
                            }
                            "logs" => {
                                let event = contents.with_untracked(|c| {
                                    let row = c.as_ref()?.rows.get(row)?;
                                    let time = row.first()?.clone();
                                    let msg = row.get(1)?.clone();
                                    Some((time, pretty_if_json(&msg)))
                                });
                                if let Some(event) = event {
                                    preview.set(Some(event));
                                }
                            }
                            _ => {}
                        }
                    },
                    n,
                ))
        },
    );
    let object = when(
        move || preview.with(|p| p.is_some()),
        move || {
            view()
                .gap(px(6.0))
                .child(section(move || {
                    preview.with(|p| p.as_ref().map(|p| p.0.clone()).unwrap_or_default())
                }))
                .child(
                    text(move || {
                        preview.with(|p| p.as_ref().map(|p| p.1.clone()).unwrap_or_default())
                    })
                    .font_family(MONO)
                    .text_size(px(11.5))
                    .selectable(true)
                    .p(px(10.0))
                    .rounded(px(8.0))
                    .bg(fill_bg()),
                )
        },
    );
    let calls_list = each(
        move || touched.get(),
        |c: &(usize, String, String, String, bool)| c.0,
        move |row, _| {
            let (seq, time, operation, _, _) = row.get_untracked();
            nsh_base::button()
                .on_press(move || ui.show_call(seq))
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .px(px(8.0))
                .h(px(24.0))
                .rounded(radius())
                .hover(|s| s.bg(hover_bg()))
                .child(
                    text(time)
                        .font_family(MONO)
                        .text_size(small())
                        .text_color(secondary_text()),
                )
                .child(text(operation).flex_1().text_size(body()))
                .child(
                    text(move || row.get().3)
                        .text_size(small())
                        .text_color(move || if row.get().4 { red() } else { secondary_text() }),
                )
        },
    );
    scroll()
        .flex_1()
        .child(
            view()
                .p(px(24.0))
                .gap(px(18.0))
                .child(header)
                .child(overview)
                .child(when(
                    move || {
                        let exists = holder.with(|h| h.is_some());
                        contents.with(|c| state(exists, c.as_ref())) != State::Shown
                    },
                    move || {
                        text(move || {
                            let exists = holder.with(|h| h.is_some());
                            match contents.with(|c| state(exists, c.as_ref())) {
                                State::Loading => ts("Loading…", "加载中…"),
                                State::Gone => {
                                    ts("This resource no longer exists.", "此资源已不存在。")
                                }
                                State::Empty | State::Shown => {
                                    ts("Nothing in it.", "里面没有内容。")
                                }
                            }
                        })
                        .text_size(body())
                        .text_color(tertiary_text())
                    },
                ))
                .child(super::charts::charts(move || {
                    contents.with(|c| c.as_ref().map(|c| c.charts.clone()).unwrap_or_default())
                }))
                .child(view().gap(px(2.0)).child(fields))
                .child(value)
                .child(rows_table)
                .child(super::charts::more(move || {
                    contents.with(|c| c.as_ref().and_then(|c| c.more.clone()))
                }))
                .child(object)
                .child(
                    view()
                        .gap(px(6.0))
                        .child(section(|| ts("Calls that touched it", "访问过它的调用")))
                        .child(calls_list)
                        .child(when(
                            move || touched.with(|t| t.is_empty()),
                            move || {
                                text(move || ts("None in this list", "列表里没有"))
                                    .text_size(body())
                                    .text_color(tertiary_text())
                            },
                        )),
                ),
        )
        .into_element()
}

/// What a resource's page says of its contents.
#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    /// Asked for, not answered yet.
    Loading,
    /// The resource is no longer there (deleted, or a new account).
    Gone,
    /// Answered, with nothing in it.
    Empty,
    Shown,
}

/// The page's state: whether the resource `exists`, and its `contents` when
/// they came.
fn state(exists: bool, contents: Option<&Contents>) -> State {
    match contents {
        _ if !exists => State::Gone,
        None => State::Loading,
        Some(c)
            if c.fields.is_empty()
                && c.rows.is_empty()
                && c.text.is_none()
                && c.charts.is_empty()
                && c.more.is_none() =>
        {
            State::Empty
        }
        Some(_) => State::Shown,
    }
}

/// Format JSON cleanly when a previewed message or item is valid JSON,
/// leaving plain text untouched.
fn pretty_if_json(raw: &str) -> String {
    let trimmed = raw.trim();
    if matches!(trimmed.as_bytes().first(), Some(b'{' | b'['))
        && let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed)
        && let Ok(pretty) = serde_json::to_string_pretty(&v)
    {
        return pretty;
    }
    raw.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_deleted_or_empty_resource_is_said_to_be_so() {
        let empty = Contents::default();
        let full = Contents {
            text: Some("{}".into()),
            ..Default::default()
        };
        assert_eq!(state(true, None), State::Loading);
        assert_eq!(state(true, Some(&empty)), State::Empty);
        assert_eq!(state(true, Some(&full)), State::Shown);
        // Deleted while its contents were asked for, or after they came.
        assert_eq!(state(false, None), State::Gone);
        assert_eq!(state(false, Some(&full)), State::Gone);
    }
}

#[allow(dead_code)]
fn unused(_: Resource) -> &'static str {
    t("", "")
}
