//! The palette: type a few letters of a run, a resource or an action, and
//! press Return. What nothing answers to is looked for in the calls.

use nsh_base::{CommandEntry, CommandItem};
use nsh_core::prelude::*;

use super::{Page, Ui, engine, sidebar::service_title, style::*, t, ts};

/// What an entry does.
#[derive(Clone)]
enum Does {
    Open(Page),
    Find(String),
    Act(fn(Ui)),
}

struct Entry {
    item: CommandItem,
    icon: Icon,
    note: String,
    does: Does,
}

/// How many runs and resources show before anything is typed.
const FEW: usize = 5;

fn entries(ui: Ui, query: &str) -> Vec<Entry> {
    let q = query.trim().to_lowercase();
    let has = |words: &[&str]| {
        q.is_empty()
            || q.split_whitespace()
                .all(|part| words.iter().any(|w| w.to_lowercase().contains(part)))
    };
    let mut out = Vec::new();
    let most = if q.is_empty() { FEW } else { 30 };
    let (runs, resources) = ui.snap.with(|s| (s.runs.clone(), s.resources.clone()));
    let group = ts("Runs", "运行");
    out.extend(
        runs.iter()
            .rev()
            .filter(|r| has(&[&r.command]))
            .take(most)
            .map(|r| Entry {
                item: CommandItem::new(format!("run:{}", r.id), r.command.trim().to_string())
                    .group(group.clone()),
                icon: Icon::Terminal,
                note: super::time_label(r.started_ms),
                does: Does::Open(Page::Run(r.id)),
            }),
    );
    let group = ts("Resources", "资源");
    out.extend(
        resources
            .iter()
            .flat_map(|g| g.items.iter().map(move |r| (g.service, r)))
            .filter(|(service, r)| has(&[&r.label(), &service_title(service)]))
            .take(most)
            .map(|(service, r)| Entry {
                item: CommandItem::new(format!("res:{service}/{}", r.label()), r.label())
                    .group(group.clone()),
                icon: Icon::of_service(service),
                note: service_title(service),
                does: Does::Open(Page::Resource(r.key(service))),
            }),
    );
    let group = ts("Actions", "操作");
    let acts: [(&str, &str, Icon, fn(Ui)); 12] = [
        ("All Activity", "全部活动", Icon::Calls, |ui| {
            ui.open(Page::Activity)
        }),
        ("Next Failure", "下一个失败", Icon::Warning, |ui| {
            ui.next_failure(false)
        }),
        (
            "Copy Environment",
            "复制环境变量",
            Icon::Parameter,
            |ui| ui.copy_env(),
        ),
        ("Copy IAM Policy", "复制 IAM 策略", Icon::Role, |ui| {
            ui.copy(ui.policy(), "Copied the IAM policy", "已复制 IAM 策略")
        }),
        (
            "Rewind and Run Again",
            "回到运行之前并再运行",
            Icon::Rewind,
            |ui| match ui.page.get_untracked() {
                Page::Run(id) if ui.snap.with_untracked(|s| s.can_rewind(id)) => {
                    ui.rewind(id, true)
                }
                _ => ui.say(t("Open a finished run first", "请先打开一次已结束的运行")),
            },
        ),
        ("Save Account…", "保存账户…", Icon::Folder, |ui| {
            ui.save_account()
        }),
        ("Open Account…", "打开账户…", Icon::Folder, |ui| {
            ui.open_account()
        }),
        (
            "New Empty Account…",
            "新建空账户…",
            Icon::Restart,
            |ui| ui.new_account(),
        ),
        (
            "Export Session…",
            "导出会话…",
            Icon::Delivery,
            |ui| ui.export_session(),
        ),
        ("Clear Calls", "清空调用", Icon::Close, |ui| ui.clear()),
        ("Refresh Resources", "刷新资源", Icon::Restart, |_| {
            engine().refresh()
        }),
        (
            "Show or Hide Terminal",
            "显示或隐藏终端",
            Icon::Terminal,
            |ui| ui.terminal.update(|v| *v = !*v),
        ),
    ];
    out.extend(acts.into_iter().filter(|(en, zh, ..)| has(&[en, zh])).map(
        |(en, zh, icon, act)| Entry {
            item: CommandItem::new(format!("act:{en}"), t_of(en, zh)).group(group.clone()),
            icon,
            note: String::new(),
            does: Does::Act(act),
        },
    ));
    if !q.is_empty() {
        let words = query.trim().to_string();
        out.push(Entry {
            item: CommandItem::new(
                "find",
                match super::lang().get() {
                    super::Lang::Zh => format!("在调用中查找“{words}”"),
                    super::Lang::En => format!("Find “{words}” in the calls"),
                },
            )
            .group(ts("Calls", "调用")),
            icon: Icon::Search,
            note: String::new(),
            does: Does::Find(words),
        });
    }
    out
}

fn t_of(en: &str, zh: &str) -> String {
    match super::lang().get() {
        super::Lang::Zh => zh.to_string(),
        super::Lang::En => en.to_string(),
    }
}

#[derive(Clone)]
struct Found(std::rc::Rc<Vec<Entry>>);

impl PartialEq for Found {
    fn eq(&self, other: &Self) -> bool {
        std::rc::Rc::ptr_eq(&self.0, &other.0)
    }
}

pub fn palette(ui: Ui) -> impl IntoElement {
    when(
        move || ui.palette.get(),
        move || {
            let query = signal(String::new());
            let found = computed(move || Found(std::rc::Rc::new(entries(ui, &query.get()))));
            let close = move || ui.palette.set(false);
            let choose = move |id: &SharedString| {
                let does = found.with_untracked(|list| {
                    list.0
                        .iter()
                        .find(|e| e.item.id == *id)
                        .map(|e| e.does.clone())
                });
                close();
                match does {
                    Some(Does::Open(page)) => ui.open(page),
                    Some(Does::Find(words)) => {
                        ui.show_calls();
                        ui.query.set(words);
                    }
                    Some(Does::Act(act)) => act(ui),
                    None => {}
                }
            };
            let look = move |id: &SharedString| {
                found
                    .with_untracked(|list| {
                        list.0
                            .iter()
                            .find(|e| e.item.id == *id)
                            .map(|e| (e.icon, e.note.clone()))
                    })
                    .unwrap_or((Icon::Next, String::new()))
            };
            let list = nsh_base::command()
                .items(move || {
                    found.with(|list| list.0.iter().map(|e| e.item.clone()).collect::<Vec<_>>())
                })
                .filterable(false)
                .auto_focus(true)
                .placeholder(move || {
                    Some(SharedString::from(ts(
                        "A run, a resource, an action",
                        "运行、资源、操作",
                    )))
                })
                .on_query_change(move |q: &SharedString| query.set(q.to_string()))
                .on_select(choose)
                .on_cancel(close)
                .search_bar_class("h-[50px] px-[18px] flex-row items-center border-b border-border")
                .search_class("flex-1 text-[15px]")
                .list_class("px-[6px] pb-[6px]")
                .group_class("px-[10px] pt-[10px] pb-[4px] text-[12px] text-muted-foreground")
                .item_class(
                    "h-[34px] px-[10px] rounded-[7px] flex-row items-center focus:bg-accent",
                )
                .render_item(move |e: &CommandEntry| {
                    let (picture, more) = look(&e.id);
                    let command = e.id.starts_with("run:");
                    let label = e.label.clone();
                    view()
                        .flex_1()
                        .flex_row()
                        .items_center()
                        .gap(px(10.0))
                        .child(icon(picture, 16.0))
                        .child(
                            if command { mono(label) } else { words(label) }
                                .flex_1()
                                .truncate(),
                        )
                        .child(note(more).text_color(ink3()))
                })
                .h(move || {
                    // As tall as what it lists, up to eight or so.
                    found.with(|list| {
                        let mut groups: Vec<_> =
                            list.0.iter().map(|e| e.item.group.clone()).collect();
                        groups.dedup();
                        let tall = 62.0 + 34.0 * list.0.len() as f32 + 32.0 * groups.len() as f32;
                        px(tall.min(400.0))
                    })
                });
            view()
                .absolute()
                .top(px(0.0))
                .bottom(px(0.0))
                .left(px(0.0))
                .right(px(0.0))
                .z_index(10)
                .child(
                    view()
                        .absolute()
                        .top(px(0.0))
                        .bottom(px(0.0))
                        .left(px(0.0))
                        .right(px(0.0))
                        .bg(AdaptiveColor::rgb(0x17171c, 0x000000).opacity(0.22))
                        .focusable(false)
                        .on_press(close),
                )
                .child(
                    view()
                        .absolute()
                        .top(px(92.0))
                        .left(px(0.0))
                        .right(px(0.0))
                        .items_center()
                        .pointer_events(PointerEvents::BoxNone)
                        .child(appear(
                            view()
                                .w(px(540.0))
                                .rounded(px(12.0))
                                .bg(lift())
                                .border_1()
                                .border_color(line2())
                                .shadow_2xl()
                                .overflow_hidden()
                                .child(list),
                        )),
                )
        },
    )
}
