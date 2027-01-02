//! The calls as a list: what each did and to what, when in the run it was
//! under way, and how long it took. Pure parts first (which calls, in what
//! order), then a row, its menu, and the filters over the list.

use std::sync::Arc;

use nsh_core::{
    element::desktop::{MenuItem, popup_menu, popup_menu_at},
    prelude::*,
};

use super::{
    CopyAs, Filter, Order, Page, Ui, engine,
    run::zh,
    sidebar::service_title,
    style::*,
    t,
    timeline::{Kind, Scale, track},
    ts,
};
use crate::{functions::ms_label, session::Call};

/// Whether a call matches a search (already lowercased).
pub fn matches(call: &Call, query: &str) -> bool {
    let has = |s: &str| s.to_lowercase().contains(query);
    has(&call.operation)
        || has(&call.service)
        || call.target.as_deref().is_some_and(has)
        || call
            .failure
            .as_ref()
            .is_some_and(|f| has(&f.code) || f.message.as_deref().is_some_and(has))
        || call.status.to_string() == query
        || call.client.as_deref().is_some_and(has)
        || call.request_id.as_deref().is_some_and(has)
}

/// One row of the list: a call, and how deep it sits in what caused it.
#[derive(Clone)]
pub struct Row {
    pub call: Arc<Call>,
    pub depth: u8,
}

/// Compared by identity: a call that changes is a new one, and its bodies
/// can be large.
impl PartialEq for Row {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.call, &other.call) && self.depth == other.depth
    }
}

/// The calls of `run` as a tree, each with what it caused inside AWS under
/// it: a run's from its first call on, as it went; with no run, every call,
/// the newest first.
pub fn tree(calls: &[Arc<Call>], run: Option<u64>) -> Vec<Row> {
    let in_scope: Vec<&Arc<Call>> = calls
        .iter()
        .filter(|c| run.is_none() || c.run == run)
        .collect();
    let ids: std::collections::HashSet<u64> = in_scope
        .iter()
        .filter(|c| c.id != 0)
        .map(|c| c.id)
        .collect();
    let mut children: std::collections::HashMap<u64, Vec<&Arc<Call>>> =
        std::collections::HashMap::new();
    let mut roots = Vec::new();
    for c in &in_scope {
        match c.parent.filter(|p| ids.contains(p)) {
            Some(p) => children.entry(p).or_default().push(c),
            None => roots.push(*c),
        }
    }
    for list in children.values_mut() {
        list.sort_by_key(|c| (c.at_ms, c.seq));
    }
    roots.sort_by_key(|c| (c.at_ms, c.seq));
    if run.is_none() {
        roots.reverse();
    }
    let mut out = Vec::with_capacity(in_scope.len());
    // A stack, not recursion: a chain of calls can be long.
    let mut todo: Vec<(&Arc<Call>, u8)> = roots.into_iter().rev().map(|c| (c, 0)).collect();
    while let Some((call, depth)) = todo.pop() {
        out.push(Row {
            call: call.clone(),
            depth,
        });
        if let Some(list) = children.remove(&call.id) {
            todo.extend(list.into_iter().rev().map(|c| (c, depth.saturating_add(1))));
        }
    }
    out
}

/// The rows of `tree` that pass the filters, in `order`: the tree itself
/// when nothing is asked of it, else flat.
pub fn sifted(
    tree: &[Row],
    query: &str,
    filter: Filter,
    service: Option<&str>,
    order: Order,
) -> Vec<Row> {
    let filtering = !query.is_empty() || filter != Filter::All || service.is_some();
    if !filtering && order == Order::AsItWent {
        return tree.to_vec();
    }
    let retried: std::collections::HashSet<&str> = tree
        .iter()
        .filter(|r| filter == Filter::Retried && r.call.is_retry())
        .filter_map(|r| r.call.invocation.as_deref())
        .collect();
    let mut flat: Vec<Row> = tree
        .iter()
        .filter(|r| match filter {
            Filter::All => true,
            Filter::Failed => r.call.failed() && !r.call.unsupported,
            Filter::NotEmulated => r.call.unsupported,
            Filter::Retried => r
                .call
                .invocation
                .as_deref()
                .is_some_and(|i| retried.contains(i)),
        })
        .filter(|r| service.is_none_or(|s| s == r.call.service))
        .filter(|r| query.is_empty() || matches(&r.call, query))
        .map(|r| Row {
            call: r.call.clone(),
            depth: 0,
        })
        .collect();
    match order {
        Order::AsItWent => {}
        Order::Slowest => flat.sort_by_key(|r| std::cmp::Reverse(r.call.ms)),
        Order::Service => flat.sort_by(|a, b| {
            (&a.call.service, &a.call.operation).cmp(&(&b.call.service, &b.call.operation))
        }),
    }
    flat
}

/// What a call acted on, as people write it: `uploads/cat.jpg`, `orders`.
/// Its service is beside it, so the kind of thing need not be said.
pub fn target(call: &Call) -> String {
    let Some(target) = call.target.as_deref() else {
        return String::new();
    };
    if let Some(rest) = target.strip_prefix("s3://") {
        return rest.to_string();
    }
    match target.split_once('/') {
        Some((
            "table" | "fn" | "queue" | "topic" | "stream" | "secret" | "key" | "param" | "bus"
            | "rule" | "role" | "sm" | "model" | "alarm" | "metric" | "api" | "identity" | "email",
            rest,
        )) => rest.to_string(),
        _ => target.to_string(),
    }
}

/// What a row says after the operation: the failure, else what it acted on.
fn about(call: &Call) -> String {
    if let Some(what) = &call.undelivered {
        return format!(
            "{} {} · {}",
            target(call),
            t("not delivered", "未送达"),
            crate::delivery::short(what, zh())
        );
    }
    match &call.failure {
        _ if call.unsupported => ts("Not emulated", "未模拟"),
        Some(f) if call.failed() => f.code.clone(),
        _ => target(call),
    }
}

/// How high a row is.
pub const ROW: f32 = 36.0;

/// One call of a list. `on_press` hears how many clicks it was.
pub fn row(
    ui: Ui,
    held: impl Fn() -> Option<Row> + Copy + 'static,
    scale: impl Fn() -> Scale + Copy + 'static,
) -> impl IntoElement {
    let row = computed(held);
    let kind = computed(move || row.with(|r| r.as_ref().map_or(Kind::Ok, |r| Kind::of(&r.call))));
    let seq = computed(move || row.with(|r| r.as_ref().map(|r| r.call.seq)));
    let depth = computed(move || row.with(|r| r.as_ref().map_or(0, |r| r.depth.min(6))));
    let service = computed(move || {
        row.with(|r| {
            r.as_ref()
                .map_or(Icon::Calls, |r| Icon::of_service(&r.call.service))
        })
    });
    let on = computed(move || seq.get().is_some() && ui.shown.get() == seq.get());
    // Said in color only when it is a failure, or not emulated.
    let tint = move |plain: AdaptiveColor| match kind.get() {
        Kind::Failed => red(),
        Kind::Unsupported | Kind::Refused => orange(),
        Kind::Filtered => ink3(),
        _ => plain,
    };
    let say = move |f: fn(&Call) -> String| {
        move || row.with(|r| r.as_ref().map(|r| f(&r.call)).unwrap_or_default())
    };
    // A guide for each call it sits inside.
    let guides = dynamic(move || {
        let mut guides = view().flex_row().flex_shrink_0();
        for _ in 0..depth.get() {
            guides = guides.child(
                view()
                    .w(px(25.0))
                    .h(px(ROW))
                    .pl(px(7.5))
                    .child(view().w(px(1.0)).flex_1().bg(line2())),
            );
        }
        guides
    });
    let operation = view()
        .flex_row()
        .items_center()
        .flex_1()
        .flex_grow(move || if ui.narrow.get() { 2.2_f32 } else { 1.15 })
        .child(guides)
        .child(icon_of(move || service.get(), 16.0, move || tint(ink2())))
        .child(
            words(say(|c| c.operation.clone()))
                .pl(px(9.0))
                .flex_shrink(1.0)
                .truncate()
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || tint(ink())),
        )
        .child(when(
            move || row.with(|r| r.as_ref().is_some_and(|r| r.call.is_retry())),
            move || {
                note(say(|c| {
                    format!("{} {}", t("try", "第"), c.attempt.unwrap_or(1)) + t("", " 次")
                }))
                .pl(px(7.0))
                .flex_shrink_0()
                .text_color(orange())
            },
        ));
    pressable(move || {
        if let Some(seq) = seq.get_untracked() {
            ui.pick(seq);
        }
    })
    .on_context_menu(move |e: &ContextMenuEvent| {
        let Some(call) = row.with_untracked(|r| r.as_ref().map(|r| r.call.clone())) else {
            return;
        };
        ui.pick(call.seq);
        drop(popup_menu_at(call_menu(ui, &call), e.page_position));
    })
    .label(say(|c| {
        format!("{} {} {}", service_title(&c.service), c.operation, about(c)).into()
    }))
    .gap(px(14.0))
    .h(px(ROW))
    .px(px(10.0))
    // Over the hover's own fill, not in its place.
    .child(
        view()
            .absolute()
            .top(px(0.0))
            .bottom(px(0.0))
            .left(px(0.0))
            .right(px(0.0))
            .rounded(radius())
            .bg(move || if on.get() { selected_bg() } else { clear() }),
    )
    .child(operation)
    .child(
        mono(say(about))
            .flex_1()
            .truncate()
            .text_color(move || tint(ink2())),
    )
    .child(when(
        move || !ui.narrow.get(),
        move || {
            view()
                .flex_1()
                .flex_grow(0.8)
                .min_w(px(80.0))
                .child(track(move || {
                    row.with(|r| {
                        r.as_ref()
                            .map(|r| (scale().bar(&r.call), Kind::of(&r.call)))
                            .unwrap_or((Default::default(), Kind::Ok))
                    })
                }))
        },
    ))
    .child(
        note(say(|c| match c.undelivered {
            Some(_) => String::new(),
            None => ms_label(c.ms as f64),
        }))
        .w(px(58.0))
        .flex_shrink_0()
        .text_right()
        .text_color(ink3()),
    )
}

/// The actions on one call.
pub fn call_menu(ui: Ui, call: &Call) -> Vec<MenuItem> {
    let called = call.undelivered.is_none();
    let mut items = vec![
        MenuItem::new(t("Copy as AWS CLI", "复制为 AWS CLI"))
            .disabled(crate::copy_as::aws_cli(call).is_none())
            .on_select(move || ui.copy_call_as(CopyAs::Cli)),
        MenuItem::new(t("Copy as curl", "复制为 curl"))
            .disabled(!called)
            .on_select(move || ui.copy_call_as(CopyAs::Curl)),
        MenuItem::new(t("Copy as boto3", "复制为 boto3"))
            .disabled(crate::copy_as::boto3(call).is_none())
            .on_select(move || ui.copy_call_as(CopyAs::Boto3)),
        MenuItem::separator(),
    ];
    let body = call.response.body.clone();
    items.push(
        MenuItem::new(t("Copy Response Body", "复制响应正文"))
            .disabled(body.is_empty())
            .on_select(move || ui.copy(body.clone(), "Copied the response", "已复制响应")),
    );
    if let Some(id) = call.request_id.clone() {
        items.push(
            MenuItem::new(t("Copy Request ID", "复制请求 ID"))
                .on_select(move || ui.copy(id.clone(), "Copied the request ID", "已复制请求 ID")),
        );
    }
    let resources: Vec<String> = call
        .access
        .iter()
        .map(|a| a.resource.clone())
        .filter(|r| r != "*")
        .collect();
    if let Some(arn) = resources.first().cloned() {
        items.push(
            MenuItem::new(t("Copy ARN", "复制 ARN"))
                .on_select(move || ui.copy(arn.clone(), "Copied the ARN", "已复制 ARN")),
        );
    }
    items.push(MenuItem::separator());
    let service = call.service.clone();
    items.push(
        MenuItem::new(format!(
            "{} {}",
            t("Show Only", "只看"),
            service_title(&call.service)
        ))
        .on_select(move || {
            ui.show_calls();
            ui.service.set(Some(service.clone()));
        }),
    );
    if let Some(page) = ui
        .snap
        .with_untracked(|s| resource_page(call, &s.resources))
    {
        items.push(
            MenuItem::new(t("Show Resource", "查看资源")).on_select(move || ui.open(page.clone())),
        );
    }
    items
}

/// The resource page a call acted on, when Lenslet lists that resource.
pub fn resource_page(call: &Call, resources: &[crate::session::Group]) -> Option<Page> {
    resources
        .iter()
        .find(|g| g.service == call.service)
        .and_then(|g| {
            g.items
                .iter()
                .map(|r| r.key(g.service))
                .find(|id| call.touches(id))
                .map(Page::Resource)
        })
}

/// Finding among the calls: a field for words, and a menu for the rest.
pub fn finder(ui: Ui) -> impl IntoElement {
    let field = element_ref();
    effect(move || {
        if ui.focus_search.get() == 0 {
            return;
        }
        ui.focus_search.set(0);
        // With no room for the field, the palette looks in the calls too.
        if ui.narrow.get_untracked() {
            ui.palette.set(true);
        } else {
            field.focus();
        }
    });
    let sifting = move || {
        ui.filter.get() != Filter::All
            || ui.service.with(|s| s.is_some())
            || ui.order.get() != Order::AsItWent
            || (ui.narrow.get() && ui.query.with(|q| !q.is_empty()))
    };
    // What the menu chose, said where it can be taken back.
    let chosen = when(
        move || sifting() && !ui.narrow.get(),
        move || {
            pressable(move || {
                ui.filter.set(Filter::All);
                ui.service.set(None);
                ui.order.set(Order::AsItWent);
            })
            .gap(px(4.0))
            .h(px(24.0))
            .pl(px(8.0))
            .pr(px(5.0))
            .bg(selected_bg())
            .label(move || SharedString::from(ts("Show all calls again", "恢复显示全部调用")))
            .child(
                note(move || {
                    let mut parts = Vec::new();
                    match ui.filter.get() {
                        Filter::All => {}
                        Filter::Failed => parts.push(ts("Failed", "失败")),
                        Filter::NotEmulated => parts.push(ts("Not emulated", "未模拟")),
                        Filter::Retried => parts.push(ts("Retried", "重试过")),
                    }
                    parts.extend(ui.service.get().map(|s| service_title(&s)));
                    match ui.order.get() {
                        Order::AsItWent => {}
                        Order::Slowest => parts.push(ts("Slowest first", "最慢在前")),
                        Order::Service => parts.push(ts("By service", "按服务")),
                    }
                    parts.join(" · ")
                })
                .text_color(accent()),
            )
            .child(icon_in(Icon::Close, 12.0, accent))
        },
    );
    view()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .flex_shrink_0()
        .child(chosen)
        .child(when(
            move || !ui.narrow.get(),
            move || {
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .w(px(168.0))
                    .h(px(26.0))
                    .px(px(8.0))
                    .rounded(radius())
                    .bg(sink())
                    .child(icon_in(Icon::Search, 14.0, ink3))
                    .child(
                        nsh_base::input()
                            .element_ref(&field)
                            .flex_1()
                            .text_size(px(12.0))
                            .value(move || ui.query.get())
                            .on_change(move |v: &str| ui.query.set(v.to_owned()))
                            .on_key_press(move |k: &str| {
                                if k == "Escape" {
                                    ui.query.set(String::new());
                                }
                            })
                            .placeholder(move || ts("Filter calls", "筛选调用"))
                            .return_key_type(ReturnKeyType::Search),
                    )
            },
        ))
        .child(tool_button(
            Icon::Filter,
            || ts("Filter and order", "筛选与排序"),
            sifting,
            move || drop(popup_menu(sift_menu(ui))),
        ))
}

/// Which calls show, of which service, in what order.
fn sift_menu(ui: Ui) -> Vec<MenuItem> {
    let tally = {
        let run = untracked(|| ui.run());
        ui.snap.with_untracked(|s| s.stats.of_run(run))
    };
    let filter = |label: String, n: Option<usize>, which: Filter| {
        MenuItem::new(match n {
            Some(n) => format!("{label} ({n})"),
            None => label,
        })
        .checked(ui.filter.get_untracked() == which)
        .disabled(n == Some(0))
        .on_select(move || ui.filter.set(which))
    };
    let order = |label: String, which: Order| {
        MenuItem::new(label)
            .checked(ui.order.get_untracked() == which)
            .on_select(move || ui.order.set(which))
    };
    let mut services: Vec<String> = ui
        .scope
        .with_untracked(|rows| rows.iter().map(|r| r.call.service.clone()).collect());
    services.sort();
    services.dedup();
    let now = ui.service.get_untracked();
    let mut of_service = vec![
        MenuItem::new(t("All Services", "全部服务"))
            .checked(now.is_none())
            .on_select(move || ui.service.set(None)),
        MenuItem::separator(),
    ];
    of_service.extend(services.into_iter().map(|s| {
        MenuItem::new(service_title(&s))
            .checked(now.as_deref() == Some(&s))
            .on_select(move || ui.service.set(Some(s.clone())))
    }));
    vec![
        MenuItem::new(ts("All Calls", "全部调用"))
            .checked(ui.filter.get_untracked() == Filter::All)
            .on_select(move || {
                ui.filter.set(Filter::All);
                ui.query.set(String::new());
            }),
        filter(ts("Failed", "失败"), Some(tally.failed), Filter::Failed),
        filter(
            ts("Not Emulated", "未模拟"),
            Some(tally.unsupported),
            Filter::NotEmulated,
        ),
        filter(
            ts("Retried", "重试过"),
            Some(tally.retried),
            Filter::Retried,
        ),
        MenuItem::separator(),
        MenuItem::submenu(t("Service", "服务"), of_service),
        MenuItem::separator(),
        order(ts("As They Happened", "按发生顺序"), Order::AsItWent),
        order(ts("Slowest First", "最慢在前"), Order::Slowest),
        order(ts("By Service", "按服务"), Order::Service),
    ]
}

/// What the list says with nothing to show: no calls at all, a command that
/// made none, or filters that leave none.
pub fn empty(ui: Ui) -> impl IntoElement {
    let said = move || {
        let run = ui.run();
        if ui.scope.with(|s| !s.is_empty()) {
            return (
                ts("No calls match", "没有符合条件的调用"),
                ts(
                    "Change the words or the filter above.",
                    "改一下上方的文字或筛选条件。",
                ),
            );
        }
        let reached_aws = |id| {
            ui.snap.with(|s| {
                let run = s.runs.iter().find(|r| r.id == id);
                run.is_some_and(crate::session::Run::reached_aws)
            })
        };
        match run {
            Some(id) if reached_aws(id) => (
                ts("It called AWS itself", "它调用了真正的 AWS"),
                ts(
                    "AWS refused it, as the terminal's keys are Lenslet's. Something sets an endpoint of its own: version 1 of the AWS CLI does for SQS, RDS and EMR. Use version 2, or add --endpoint-url $AWS_ENDPOINT_URL.",
                    "终端里的密钥只属于 Lenslet，所以 AWS 拒绝了它。有东西自己指定了地址：AWS CLI 第 1 版的 SQS、RDS 和 EMR 命令就会这样。请用第 2 版，或加上 --endpoint-url $AWS_ENDPOINT_URL。",
                ),
            ),
            Some(_) => (
                ts("No calls yet from this command", "没有收到这条命令的调用"),
                ts(
                    "Lenslet saw none under the terminal's own credentials. Code that sets its own keys shows under All Activity.",
                    "没有收到使用终端凭证的调用。自行设置了密钥的代码，它的调用显示在“全部活动”里。",
                ),
            ),
            None => (
                ts("No calls yet", "还没有调用"),
                format!(
                    "{} {}",
                    t(
                        "Run your code in the terminal below, or point any SDK at",
                        "在下方终端运行你的代码，或把任何 SDK 指向"
                    ),
                    engine().endpoint()
                ),
            ),
        }
    };
    view()
        .px(px(12.0))
        .py(px(22.0))
        .gap(px(3.0))
        .child(words(move || said().0).font_weight(FontWeight::MEDIUM))
        .child(words(move || said().1).text_color(ink2()).max_w(px(520.0)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(seq: usize, parent: Option<u64>, ms: u64, status: u16) -> Arc<Call> {
        Arc::new(Call {
            seq,
            id: seq as u64 + 1,
            parent,
            at_ms: 100 * seq as u64,
            ms,
            status,
            run: Some(1),
            service: "s3".into(),
            operation: format!("Op{seq}"),
            ..Default::default()
        })
    }

    fn seqs(rows: &[Row]) -> Vec<(usize, u8)> {
        rows.iter().map(|r| (r.call.seq, r.depth)).collect()
    }

    #[test]
    fn a_run_reads_as_it_went_and_everything_from_the_newest() {
        // 0 caused 2, which caused 3; 1 came between.
        let calls = [
            call(0, None, 9, 200),
            call(1, None, 5, 200),
            call(2, Some(1), 7, 200),
            call(3, Some(3), 1, 403),
        ];
        assert_eq!(
            seqs(&tree(&calls, Some(1))),
            [(0, 0), (2, 1), (3, 2), (1, 0)]
        );
        assert_eq!(seqs(&tree(&calls, None)), [(1, 0), (0, 0), (2, 1), (3, 2)]);
        assert!(tree(&calls, Some(2)).is_empty());
    }

    #[test]
    fn sifting_flattens_and_orders() {
        let calls = [
            call(0, None, 5, 200),
            call(1, Some(1), 9, 403),
            call(2, None, 7, 200),
        ];
        let all = tree(&calls, Some(1));
        let sift = |q: &str, f, o| seqs(&sifted(&all, q, f, None, o));
        assert_eq!(
            sift("", Filter::All, Order::AsItWent),
            [(0, 0), (1, 1), (2, 0)]
        );
        assert_eq!(
            sift("", Filter::All, Order::Slowest),
            [(1, 0), (2, 0), (0, 0)]
        );
        assert_eq!(sift("", Filter::Failed, Order::AsItWent), [(1, 0)]);
        assert_eq!(sift("op2", Filter::All, Order::AsItWent), [(2, 0)]);
        assert!(sifted(&all, "", Filter::All, Some("sqs"), Order::AsItWent).is_empty());
    }

    #[test]
    fn a_target_is_named_without_its_kind() {
        let of = |t: &str| {
            let mut c = Call::default();
            c.target = Some(t.into());
            target(&c)
        };
        assert_eq!(of("s3://uploads/cat.jpg"), "uploads/cat.jpg");
        assert_eq!(of("table/orders · id=\"1\""), "orders · id=\"1\"");
        assert_eq!(of("alias/app"), "alias/app");
    }
}
