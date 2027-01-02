//! The content pages besides the calls: the welcome (how to start, before
//! anything happened) and one resource (what it holds, and the calls that
//! touched it).

use nsh_base::{DataTableApi, DataTableColumn, DataTableEvent, DataTablePress, DataTableRows};
use nsh_core::prelude::*;
use std::{cell::RefCell, collections::HashMap, rc::Rc, sync::Arc, time::Duration};

use super::{
    Page, Preview, Ui, calls, engine,
    run::{count, took},
    sidebar::service_title,
    style::*,
    t,
    timeline::Scale,
    ts,
};
use crate::{resources::Contents, session::ResourceId};

// -- Welcome ---------------------------------------------------------------------

/// Before anything happened: what Lenslet is and how to start, in one step.
pub fn welcome(ui: Ui) -> AnyElement {
    // The project's own tests, as it says to run them, before any example.
    let project = crate::project::test_commands(&crate::shell::default_folder());
    let example = move |command: String, about: String| {
        let run = command.clone();
        pressable(move || ui.type_command(&run))
            .gap(px(12.0))
            .px(px(12.0))
            .h(px(42.0))
            .child(icon(Icon::Terminal, 16.0))
            .child(mono(command).flex_1().truncate())
            .child(note(about).text_color(ink3()))
            .child(icon_in(Icon::Next, 13.0, ink3))
    };
    let rows = |rows: Vec<AnyElement>| {
        let mut box_ = view()
            .rounded(card_radius())
            .border_1()
            .border_color(line2())
            .overflow_hidden();
        for (i, row) in rows.into_iter().enumerate() {
            if i > 0 {
                box_ = box_.child(hairline());
            }
            box_ = box_.child(row);
        }
        box_
    };
    let part = |title: String| view().gap(px(8.0)).child(section(title));
    let mut page = view()
        .w_full()
        .max_w(px(640.0))
        .px(px(22.0))
        .pt(px(10.0))
        .pb(px(28.0))
        .gap(px(20.0))
        .child(
            view()
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(12.0))
                        .child(mark(36.0))
                        .child(title(move || {
                            ts("Your local AWS account is ready", "本地 AWS 账户已就绪")
                        })),
                )
                .child(
                    words(move || {
                        let n = crate::emulator::SERVICES.len();
                        match super::lang().get() {
                            super::Lang::Zh => format!(
                                "S3、DynamoDB、SQS、Lambda 等 {n} 个服务，就在这个应用里运行。下方终端已经指向它：运行你的代码，每次调用、失败的原因和所需的权限都会显示在这里。"
                            ),
                            super::Lang::En => format!(
                                "S3, DynamoDB, SQS, Lambda and {} more services, running inside this app. The terminal below already points at them: run your code, and every call, why it failed and the permissions it needed show here.",
                                n - 4
                            ),
                        }
                    })
                    .pt(px(10.0))
                    .text_color(ink2()),
                ),
        );
    if let Some((_, saved)) = super::last_account() {
        // Offered, never opened unasked.
        let saved = super::ago(*saved);
        page = page.child(rows(vec![
            pressable(move || ui.open_last_account())
                .gap(px(12.0))
                .px(px(12.0))
                .h(px(46.0))
                .child(icon(Icon::Rewind, 17.0))
                .child(
                    words(move || ts("Open the account from last time", "打开上次的账户"))
                        .font_weight(FontWeight::MEDIUM)
                        .flex_1(),
                )
                .child(note(saved).text_color(ink3()))
                .child(icon_in(Icon::Next, 13.0, ink3))
                .into_element(),
        ]));
    }
    if super::kept_elsewhere() {
        page = page.child(note(move || {
            ts(
                "Another Lenslet window keeps its account for next time; this one does not. To keep this one, save it (File → Save Account).",
                "另一个 Lenslet 窗口会保留它的账户供下次打开；这个窗口不会。要保留这个账户，请保存它（文件 → 保存账户）。",
            )
        }));
    }
    if !project.is_empty() {
        page = page.child(
            part(ts("This project's tests", "这个项目的测试")).child(rows(
                project
                    .into_iter()
                    .map(|command| example(command, String::new()).into_element())
                    .collect(),
            )),
        );
    }
    page = page
        .child(
            part(ts("Or try one of these", "或者先试试")).child(rows(vec![
                example("aws s3 mb s3://demo-bucket".into(), ts("a bucket", "创建存储桶"))
                    .into_element(),
                example("aws sqs create-queue --queue-name jobs".into(), ts("a queue", "创建队列"))
                    .into_element(),
                example(
                    "aws dynamodb create-table --table-name orders --attribute-definitions AttributeName=id,AttributeType=S --key-schema AttributeName=id,KeyType=HASH --billing-mode PAY_PER_REQUEST".into(),
                    ts("a table", "创建表"),
                )
                .into_element(),
            ])),
        )
        .child(
            part(ts("From any other shell", "在其他终端里"))
                .child(code_block(engine().env().trim_end().to_string()))
                .child(
                    view()
                        .flex_row()
                        .child(push_button(ts("Copy Environment", "复制环境变量"), move || {
                            ui.copy_env()
                        })),
                ),
        );
    scroll().flex_1().child(page).into_element()
}

fn col(key: &str, title: String) -> DataTableColumn {
    let mut c = DataTableColumn::default();
    c.key = SharedString::from(key.to_string());
    c.title = Some(title.into());
    c.width = Some(px(160.0));
    c.min_width = Some(px(50.0));
    // As wide as what it holds, within reason.
    c.auto_fit = true;
    c.fit_padding = Some(px(26.0));
    c.max_width = Some(px(560.0));
    c.resizable = Some(true);
    c
}

const HEAD: f32 = 32.0;
const LINE: f32 = 34.0;

thread_local! {
    /// How far down each resource's table was, to come back to.
    static SCROLLED: RefCell<HashMap<ResourceId, Point<Points>>> = RefCell::default();
}

/// A read-only table, as tall as its rows up to a dozen; `of` is the resource
/// its rows are of, once they are there.
fn table_of(
    of: impl Fn() -> Option<ResourceId> + 'static,
    columns: impl Fn() -> Vec<DataTableColumn> + 'static,
    data: impl Fn() -> DataTableRows + 'static,
    on_open: impl Fn(usize) + 'static,
    rows: impl Fn() -> usize + 'static,
) -> impl IntoElement {
    let mut classes = nsh_base::DataTableClasses::default();
    classes.header = Some("bg-transparent".into());
    classes.header_cell = Some("text-[12px] font-medium text-muted-foreground px-[10px]".into());
    classes.cell = Some("px-[10px] font-mono text-[12px]".into());
    classes.row_hover = Some("bg-black/[0.045] dark:bg-white/[0.06]".into());
    classes.row_selected = Some("bg-[#4f4bd8]/[0.085] dark:bg-[#8f8cff]/[0.16]".into());
    let table = component_ref::<nsh_base::DataTable>();
    // The resource whose rows are on show, and whether its place is still to
    // be come back to.
    let back = Rc::new(RefCell::new((None, false)));
    let scrolled = move |now: Point<Points>, content: Size<Points>| {
        let Some(id) = untracked(&of).filter(|_| content.height > px(0.0)) else {
            return;
        };
        if back.borrow().0.as_ref() != Some(&id) {
            let then = SCROLLED.with_borrow(|all| all.get(&id).copied());
            *back.borrow_mut() = (Some(id.clone()), then.is_some());
            if let Some(then) = then {
                // Once the rows are laid out: before, there is nowhere to go.
                let back = back.clone();
                set_timeout(Duration::from_millis(50), move || {
                    back.borrow_mut().1 = false;
                    if let Some(api) = table.api::<DataTableApi>() {
                        api.scroll_to_offset(then, None);
                    }
                });
            }
        }
        if !back.borrow().1 {
            SCROLLED.with_borrow_mut(|all| all.insert(id, now));
        }
    };
    let on_open = Rc::new(on_open);
    let on_enter = on_open.clone();
    nsh_base::data_table()
        .component_ref(&table)
        .on_scroll(move |e: &DataTableEvent| {
            if let DataTableEvent::Scroll(now, content, _) = e {
                scrolled(*now, *content);
            }
        })
        .on_row_activate(move |row: &u32| on_enter(*row as usize))
        .columns(columns)
        .data(data)
        .row_height(px(LINE))
        .header_height(px(HEAD))
        .row_selectable(true)
        .resizable_columns(true)
        .text_size(px(12.0))
        .classes(classes)
        .on_row_press(move |p: &DataTablePress| on_open(p.row as usize))
        .h(move || px(HEAD + LINE * rows().clamp(1, 12) as f32 + 2.0))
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
    let show = move |title: String, body: String| {
        ui.selected.set(None);
        ui.inspector.set(true);
        ui.preview.set(Some(Preview {
            title,
            body,
            line: None,
        }));
    };
    let fetch_seq = std::rc::Rc::new(std::cell::Cell::new(0u64));
    let preview_seq = std::rc::Rc::new(std::cell::Cell::new(0u64));
    // Fetch what it holds when it is opened, and again when what exists
    // changed (not on every call). A fetch superseded by a newer one, or of
    // a page closed since, is dropped. (Each resource's page is its own.)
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
                let mut contents_of = fetch.await;
                // A queue's in the order they are asked about, its address first.
                contents_of.fields.sort_by_key(|(name, _)| {
                    super::QUEUE
                        .iter()
                        .position(|q| q.0 == name)
                        .map(|at| at + 1)
                });
                // The page may have closed meanwhile (its memo gone with it).
                if fetch_seq.get() == seq && untracked(|| which.try_get()) == Some(asked) {
                    contents.set(Some(contents_of));
                }
            });
        }
    };
    let inventory = computed(move || ui.snap.with(|s| Arc::as_ptr(&s.resources) as usize));
    {
        let fetch = fetch.clone();
        effect(move || {
            let _ = (holder.with(|h| h.is_some()), inventory.get());
            fetch();
        });
    }
    // Deleted while open: what it held is gone with it.
    effect(move || {
        if which.get().is_some() && holder.with(|h| h.is_none()) {
            contents.set(None);
            ui.preview.set(None);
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
                .map(|c| calls::Row {
                    call: c.clone(),
                    depth: 0,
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
    let of = which.get_untracked();
    let region = of.as_ref().and_then(|id| id.region.clone());
    let of = of.map_or("s3".to_string(), |id| id.service);
    // A role is opened for what it may do.
    let trust_last = of == "iam";
    let asides = dynamic(move || {
        let h = health.get();
        let zh = super::lang().get() == super::Lang::Zh;
        let mut line = view().flex_row().flex_wrap().gap_x(px(16.0)).pt(px(4.0));
        let mut parts = Vec::new();
        if h.failed > 0 {
            parts.push(format!("{} {}", h.failed, t("failed", "次失败")));
        }
        if h.throttled > 0 {
            parts.push(format!("{} {}", h.throttled, t("throttled", "次被限流")));
        }
        if let Some(r) = &h.runs {
            parts.push(if zh {
                format!("运行 {} 次", r.count)
            } else {
                count(r.count, "run", "runs", "")
            });
            if r.p95_ms > 0.0 {
                parts.push(format!("p95 {}", took(r.p95_ms.round() as u64)));
            }
            if r.cold > 0 {
                parts.push(if zh {
                    format!("冷启动 {} 次", r.cold)
                } else {
                    count(r.cold, "cold start", "cold starts", "")
                });
            }
            if let Some((used, of)) = r.memory {
                parts.push(format!("{used} / {of} MB"));
            }
        }
        if !parts.is_empty() {
            line = line.child(note(parts.join(" · ")));
        }
        if let Some((seq, what)) = h.last_failure {
            line = line.child(link(
                format!("{} {what}", t("Last failure:", "最近一次失败：")),
                move || ui.pick(seq),
            ));
        }
        if let Some(q) = h.queue {
            let mut named = |lead: String, names: Vec<String>, service: &'static str| {
                for (i, name) in names.into_iter().take(3).enumerate() {
                    let label = if i == 0 {
                        format!("{lead} {name}")
                    } else {
                        name.clone()
                    };
                    let row = std::mem::replace(&mut line, view());
                    // In the queue's own Region.
                    let id = ResourceId::new(service, region.as_deref(), name);
                    line = row.child(link(label, move || ui.open(Page::Resource(id.clone()))));
                }
            };
            named(
                ts("Failed messages go to", "失败的消息进入"),
                q.redrive.into_iter().collect(),
                "sqs",
            );
            named(
                ts("Dead-letter queue of", "死信来自"),
                q.dead_letter_of,
                "sqs",
            );
            named(ts("Taken by", "消费者"), q.consumers, "lambda");
        }
        line
    });
    let header = view()
        .flex_row()
        .items_start()
        .gap(px(12.0))
        .child(
            view()
                .w(px(38.0))
                .h(px(38.0))
                .mt(px(2.0))
                .items_center()
                .justify_center()
                .rounded(px(9.0))
                .bg(sink())
                .child(icon_in(Icon::of_service(&of), 21.0, accent)),
        )
        .child(
            view()
                .flex_1()
                .child(
                    title(move || which.get().map(|id| id.name).unwrap_or_default())
                        .selectable(true),
                )
                .child(
                    note(move || {
                        holder
                            .get()
                            .map(|(s, r)| {
                                let mut parts = vec![service_title(s)];
                                parts.extend(r.count.map(|n| super::sidebar::count_label(s, n)));
                                parts.extend(r.region.clone());
                                // (An ARN or an address is among the fields.)
                                let long = r.id.starts_with("arn:") || r.id.contains("://");
                                if r.id != r.name && s != "monitoring" && !long {
                                    parts.push(r.id);
                                }
                                parts.join(" · ")
                            })
                            .unwrap_or_else(|| ts("No longer exists", "已不存在"))
                    })
                    .selectable(true),
                )
                .child(asides),
        )
        .child(push_button(
            move || {
                let id = holder.with(|h| h.as_ref().map(|(_, r)| r.id.clone()));
                match id.unwrap_or_default() {
                    id if id.starts_with("arn:") => ts("Copy ARN", "复制 ARN"),
                    id if id.contains("://") => ts("Copy URL", "复制 URL"),
                    _ => ts("Copy Name", "复制名称"),
                }
            },
            move || {
                if let Some((s, r)) = holder.get_untracked() {
                    let what = if s == "monitoring" { r.name } else { r.id };
                    ui.copy(super::address(&what), "Copied", "已复制");
                }
            },
        ))
        .child(tool_button(
            Icon::Restart,
            || ts("Read it again", "重新读取"),
            || false,
            move || fetch(),
        ));

    let fields = move || {
        each(
            move || contents.with(|c| c.as_ref().map(|c| c.fields.clone()).unwrap_or_default()),
            |f: &(String, String)| f.0.clone(),
            move |field, _| {
                let (label, _) = field.get_untracked();
                let label = move || super::label(&label);
                view()
                    .flex_row()
                    .gap(px(12.0))
                    .py(px(3.0))
                    .child(note(label).w(px(164.0)).flex_shrink_0().text_color(ink3()))
                    .child(
                        mono(move || field.with(|(name, value)| super::field_value(name, value)))
                            .flex_1()
                            .selectable(true),
                    )
            },
        )
    };
    let value = when(
        move || contents.with(|c| c.as_ref().is_some_and(|c| c.text.is_some())),
        move || {
            view()
                .gap(px(6.0))
                .child(section(move || {
                    match which.get().as_ref().map(|id| id.service.as_str()) {
                        Some("events") => ts("Event pattern", "事件模式"),
                        Some("iam") => ts("Who may take the role", "谁可以担任这个角色"),
                        _ => ts("Value", "值"),
                    }
                }))
                .child(dynamic(move || {
                    json_block(
                        contents
                            .with(|c| c.as_ref().and_then(|c| c.text.clone()).unwrap_or_default()),
                    )
                }))
        },
    );
    let rows_table = when(
        move || {
            contents.with(|c| {
                c.as_ref()
                    .is_some_and(|c| !c.columns.is_empty() && !c.rows.is_empty())
            })
        },
        move || {
            let n = move || contents.with(|c| c.as_ref().map_or(0, |c| c.rows.len()));
            let preview_seq = preview_seq.clone();
            view()
                .gap(px(6.0))
                .child(
                    view()
                        .flex_row()
                        .child(section(move || {
                            match which.get().as_ref().map(|id| id.service.as_str()) {
                                Some("s3") => ts("Objects", "对象"),
                                Some("dynamodb") => ts("Items", "表项"),
                                Some("logs") => ts("Log events", "日志事件"),
                                Some("sns") => ts("Subscriptions", "订阅"),
                                Some("states") => ts("Executions", "执行"),
                                Some("events") => ts("Targets", "目标"),
                                Some("iam") => ts("What it may do", "它可以做什么"),
                                Some("sqs") => {
                                    ts("Messages (peeked, none received)", "消息（仅查看，未接收）")
                                }
                                Some("monitoring") => ts("Datapoints", "数据点"),
                                _ => ts("Contents", "内容"),
                            }
                        }))
                        .child(view().flex_1())
                        .child(
                            note(move || {
                                let more =
                                    contents.with(|c| c.as_ref().is_some_and(|c| c.truncated));
                                format!("{}{}", n(), if more { "+" } else { "" })
                            })
                            .text_color(ink3()),
                        ),
                )
                .child(table_of(
                    move || which.get().filter(|_| contents.with(|c| c.is_some())),
                    move || {
                        contents.with(|c| {
                            c.as_ref()
                                .map(|c| {
                                    let wide = c
                                        .columns
                                        .iter()
                                        .position(|n| n == "Body" || n == "Message")
                                        .unwrap_or_else(|| c.columns.len().saturating_sub(1));
                                    c.columns
                                        .iter()
                                        .enumerate()
                                        .map(|(i, name)| {
                                            let mut c = col(&format!("c{i}"), super::label(name));
                                            // What reads as text takes the room
                                            // left, else the last.
                                            c.grow = (i == wide).then_some(1.0);
                                            if name == "State" {
                                                // (It changes once fitted.)
                                                c.min_width = Some(px(100.0));
                                            }
                                            c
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
                                    c.rows.iter().map(|r| {
                                        r.get(i)
                                            .map(|v| match &*c.columns[i] {
                                                "State" => super::label(v),
                                                _ => super::legible(v),
                                            })
                                            .unwrap_or_default()
                                    }),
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
                                        show(key, text);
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
                                    show(title, pretty_if_json(&body));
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
                                if let Some((title, body)) = item {
                                    show(title, body);
                                }
                            }
                            "logs" => {
                                let event = contents.with_untracked(|c| {
                                    let row = c.as_ref()?.rows.get(row)?;
                                    let time = row.first()?.clone();
                                    let msg = row.get(1)?.clone();
                                    Some((time, pretty_if_json(&msg)))
                                });
                                if let Some((title, body)) = event {
                                    show(title, body);
                                }
                            }
                            _ => {}
                        }
                    },
                    n,
                ))
        },
    );
    // A role that may do nothing: said, for it is what a denied call is about.
    let powerless = when(
        move || {
            let role = which.with(|id| id.as_ref().is_some_and(|id| id.service == "iam"));
            role && contents.with(|c| {
                c.as_ref()
                    .is_some_and(|c| !c.fields.is_empty() && c.rows.is_empty())
            })
        },
        move || {
            view()
                .gap(px(6.0))
                .child(section(|| ts("What it may do", "它可以做什么")))
                .child(note(|| {
                    ts(
                        "Nothing: it has no policy.",
                        "什么都不能做：它没有任何策略。",
                    )
                }))
        },
    );
    // The calls that touched it, newest first, drawn as the list of calls is.
    let scale =
        computed(move || touched.with(|t| Scale::slowest(t.iter().map(|r| r.call.as_ref()))));
    let calls_list = each(
        move || touched.get(),
        |r: &calls::Row| r.call.seq,
        move |held, _| {
            view().mx(px(-10.0)).child(calls::row(
                ui,
                move || Some(held.get()),
                move || scale.get(),
            ))
        },
    );
    scroll()
        .flex_1()
        .child(
            view()
                .px(px(22.0))
                .pt(px(2.0))
                .pb(px(24.0))
                .gap(px(20.0))
                .child(header)
                .child(when(
                    move || {
                        let exists = holder.with(|h| h.is_some());
                        contents.with(|c| state(exists, c.as_ref())) != State::Shown
                    },
                    move || {
                        nothing(move || {
                            let exists = holder.with(|h| h.is_some());
                            match contents.with(|c| state(exists, c.as_ref())) {
                                State::Loading => ts("Reading…", "正在读取…"),
                                State::Gone => {
                                    ts("This resource no longer exists.", "这个资源已不存在。")
                                }
                                State::Empty | State::Shown => ts("Nothing in it.", "里面是空的。"),
                            }
                        })
                    },
                ))
                .child(when(
                    move || contents.with(|c| c.as_ref().is_some_and(|c| !c.charts.is_empty())),
                    move || {
                        super::charts::charts(move || {
                            contents
                                .with(|c| c.as_ref().map(|c| c.charts.clone()).unwrap_or_default())
                        })
                    },
                ))
                .child(when(
                    move || contents.with(|c| c.as_ref().is_some_and(|c| !c.fields.is_empty())),
                    move || view().child(fields()),
                ))
                .child(powerless)
                .children(if trust_last {
                    [rows_table.into_element(), value.into_element()]
                } else {
                    [value.into_element(), rows_table.into_element()]
                })
                .child(super::charts::more(move || {
                    contents.with(|c| c.as_ref().and_then(|c| c.more.clone()))
                }))
                .child(
                    view()
                        .child(
                            section(move || {
                                let n = touched.with(|t| t.len());
                                let all = ts("Calls that touched it", "访问过它的调用");
                                match n {
                                    0 => all,
                                    n => format!("{all}  {n}"),
                                }
                            })
                            .pb(px(6.0)),
                        )
                        .child(calls_list)
                        .child(when(
                            move || touched.with(|t| t.is_empty()),
                            move || nothing(|| ts("None so far", "还没有")),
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
