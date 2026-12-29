//! What is beside the work: everything about the call on show, in the order
//! it is asked for (what came back and the way past it, where it came from,
//! what it sent and got), or what was opened of a resource.

use std::sync::Arc;

use nsh_base::{EditorApi, EditorDecoration, EditorPosition, EditorRange, EditorScrollBeyond};
use nsh_core::prelude::*;

use super::{
    CopyAs, Lang, Page, Preview, Ui, calls, engine, lang,
    run::{took, zh},
    sidebar::service_title,
    style::*,
    t, ts,
};
use crate::session::{Call, Exchange, ResourceId};

/// A call held for the views, compared by identity (bodies are large).
#[derive(Clone)]
struct Held(Arc<Call>);

impl PartialEq for Held {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

pub fn inspector(ui: Ui) -> impl IntoElement {
    let call = computed(move || ui.call().map(Held));
    // A card over the list says why this one failed, with what to do about
    // it: not said again here.
    let told = computed(move || {
        let seq = ui.shown.get();
        ui.summary.with(|s| {
            s.reasons.iter().take(super::run::REASONS).any(|r| {
                Some(r.diagnosis.root) == seq
                    && !matches!(r.diagnosis.cause, crate::diagnosis::Cause::Other)
            })
        })
    });
    let page = |content: View| {
        scroll()
            .flex_1()
            .child(content.px(px(18.0)).pt(px(16.0)).pb(px(22.0)).gap(px(18.0)))
            .into_element()
    };
    view().flex_1().child(dynamic(move || {
        if let Some(p) = ui.preview.get() {
            return match p.line {
                Some(line) => code(ui, p, line).into_element(),
                None => page(preview(ui, p)),
            };
        }
        match call.get() {
            Some(Held(call)) => page(about(ui, call, told.get())),
            None => view().into_element(),
        }
    }))
}

/// What was opened, by name, and the way to close it.
fn opened(ui: Ui, title: String) -> View {
    view()
        .flex_row()
        .items_start()
        .gap(px(8.0))
        .child(heading(title).flex_1().selectable(true))
        .child(tool_button(
            Icon::Close,
            || ts("Close", "关闭"),
            || false,
            move || ui.preview.set(None),
        ))
}

/// A file of your code, at the line a failure came from.
fn code(ui: Ui, p: Preview, line: u32) -> View {
    /// The lines shown above it.
    const ABOVE: u32 = 6;
    let editor = component_ref::<nsh_base::Editor>();
    let at = line.saturating_sub(1);
    let mut mark = EditorDecoration::default();
    mark.range = EditorRange::new(EditorPosition::new(at, 0), EditorPosition::new(at, 0));
    mark.line_class = Some("bg-[#c4283a]/[0.10] dark:bg-[#ff7a85]/[0.16]".into());
    effect(move || {
        if let Some(api) = editor.api::<EditorApi>() {
            api.reveal_line_at_top(at.saturating_sub(ABOVE));
        }
    });
    let name = p.title.rsplit_once(':').map_or(&*p.title, |(file, _)| file);
    view()
        .flex_1()
        .child(opened(ui, p.title.clone()).px(px(18.0)).pt(px(16.0)))
        .child(
            nsh_base::editor()
                .component_ref(&editor)
                .default_value(SharedString::from(p.body.clone()))
                .language(SharedString::from(name.to_string()))
                .read_only(true)
                .active_line(false)
                .scroll_beyond_last_line(EditorScrollBeyond::None)
                .decorations(vec![mark])
                .font_family(SharedString::from(MONO))
                .font_size(px(12.0))
                .line_height(px(18.0))
                .accessibility_label(SharedString::from(p.title))
                .flex_1()
                .mt(px(10.0)),
        )
}

/// An object, a message, an item, opened on a resource's page.
fn preview(ui: Ui, p: Preview) -> View {
    let copied = p.body.clone();
    view()
        .child(opened(ui, p.title))
        .child(json_block(p.body))
        .child(
            view()
                .flex_row()
                .child(push_button(ts("Copy", "复制"), move || {
                    ui.copy(copied.clone(), "Copied", "已复制")
                })),
        )
}

/// A part under its title.
fn part(title: String) -> View {
    view().child(section(title).pb(px(7.0)))
}

/// What was not delivered: why, and between what.
fn withheld(ui: Ui, call: &Arc<Call>, what: &crate::delivery::Undelivered, told: bool) -> View {
    let c = call.as_ref();
    let line = [service_title(&c.service), ts("not delivered", "未送达")].join(" · ");
    let mut why = part(ts("Why", "原因")).child(
        words(crate::delivery::reason(what, zh()))
            .text_color(ink2())
            .selectable(true),
    );
    if let Some(ways) = ways(ui, call).filter(|_| !told) {
        why = why.child(view().flex_row().pt(px(10.0)).child(ways));
    }
    let end = |title: String, arn: &str| {
        part(title).child(mono(arn.to_string()).selectable(true).into_element())
    };
    view()
        .child(
            view()
                .child(heading(crate::delivery::title(what, zh())).selectable(true))
                .child(note(line)),
        )
        .child(why)
        .child(end(ts("From", "来自"), &what.from))
        .child(end(ts("To", "送往"), &what.to))
        .child(origin(ui, call))
}

fn about(ui: Ui, call: Arc<Call>, told: bool) -> View {
    let c = call.as_ref();
    if let Some(what) = &c.undelivered {
        return withheld(ui, &call, what, told);
    }
    let mut line = vec![service_title(&c.service), took(c.ms)];
    line.push(if c.unsupported {
        ts("not emulated", "未模拟")
    } else {
        match &c.failure {
            Some(f) if c.failed() => f.code.clone(),
            _ => c.status.to_string(),
        }
    });
    let mut page = view().child(
        view()
            .child(heading(c.operation.clone()).selectable(true))
            .child(note(line.join(" · ")).selectable(true)),
    );
    if c.failure.is_some() || c.unsupported {
        page = page.child(returned(ui, &call, told));
    }
    if crate::functions::invoked(c).is_some() {
        page = page.child(printed(ui, &call));
    }
    page = page.child(origin(ui, &call));
    if !c.request.body.is_empty() {
        page = page.child(part(ts("Request", "请求")).child(body(&c.request)));
    }
    if !c.response.body.is_empty() {
        page = page.child(part(ts("Response", "响应")).child(body(&c.response)));
    }
    if !c.access.is_empty() {
        page = page.child(access(ui, &call));
    }
    page.child(more(ui, &call))
}

/// The most of a body shown: past it, the window would stall over text no
/// one reads there. Copying takes all of it.
const SHOWN: usize = 60_000;
/// And of a body that is one long line.
const LINE: usize = 1_000;

fn body(e: &Exchange) -> AnyElement {
    if e.body.len() > SHOWN {
        let end = (0..=SHOWN)
            .rev()
            .find(|i| e.body.is_char_boundary(*i))
            .unwrap_or(0);
        return code_block(format!("{}…", &e.body[..end])).into_element();
    }
    let text = e.body.trim_start();
    // One long line of anything: its start says what it is.
    if e.body.len() > LINE && !text.starts_with(['{', '[', '<']) && !e.body.contains(['\n', '&']) {
        let start: String = e.body.chars().take(LINE / 2).collect();
        let more = e.body.chars().count() - start.chars().count();
        let more = match lang().get() {
            Lang::Zh => format!("…（还有 {more} 个字符）"),
            Lang::En => format!("… ({more} more characters)"),
        };
        return code_block(format!("{start}{more}")).into_element();
    }
    let kind = e.content_type.as_deref().unwrap_or_default();
    if kind.starts_with("application/x-www-form-urlencoded") {
        return code_block(form_lines(&e.body)).into_element();
    }
    if e.body.trim_start().starts_with('<') {
        return code_block(xml_lines(&e.body)).into_element();
    }
    json_block(e.body.clone()).into_element()
}

/// A Query call's body, a parameter to a line, decoded.
fn form_lines(body: &str) -> String {
    body.split('&')
        .map(|pair| {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            let said = |s: &str| lenslet_core::wire::percent_decode_path(&s.replace('+', " "));
            format!("{}: {}", said(name), said(value))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// XML on one line, an element to a line; as it is where it has lines.
fn xml_lines(body: &str) -> String {
    let body = body.trim();
    if body.lines().count() > 3 {
        return body.to_string();
    }
    let mut out = String::with_capacity(body.len() * 2);
    let mut depth = 0usize;
    for (i, part) in body.replace("><", ">\n<").lines().enumerate() {
        let closes = part.starts_with("</");
        if closes {
            depth = depth.saturating_sub(1);
        }
        if i > 0 {
            out.push('\n');
        }
        out.push_str(&"  ".repeat(depth));
        out.push_str(part);
        let alone = part.starts_with("<?") || part.ends_with("/>") || part.contains("</");
        if !closes && !alone {
            depth += 1;
        }
    }
    out
}

// -- What came back -----------------------------------------------------------------------

/// The failure in its own words; and, where no card says it (`told`), what
/// is known of it and the ways past it.
fn returned(ui: Ui, call: &Arc<Call>, told: bool) -> View {
    let c = call.as_ref();
    let message = if c.unsupported {
        ts(
            "AWS Emulator does not serve this service or operation yet, or Lenslet does not include it. Your code may be right.",
            "AWS Emulator 还不支持这个服务或操作，或者 Lenslet 没有内置它。你的代码可能没有问题。",
        )
    } else {
        c.failure
            .as_ref()
            .and_then(|f| f.message.clone())
            .unwrap_or_default()
    };
    let mut it = part(ts("What came back", "返回"));
    if !message.is_empty() {
        it = it.child(code_block(message));
    }
    if told {
        return it;
    }
    if let Some(hint) = c.failure.as_ref().and_then(|f| f.hint.clone()) {
        it = it.child(
            words(hint_said(&hint))
                .pt(px(8.0))
                .text_color(ink2())
                .selectable(true),
        );
    }
    if let Some(gap) = known_gap(c) {
        it = it.child(gap);
    }
    if let Some(ways) = ways(ui, call) {
        it = it.child(
            view()
                .flex_row()
                .flex_wrap()
                .gap(px(8.0))
                .pt(px(10.0))
                .child(ways),
        );
    }
    it
}

/// A hint in the language of the window: the core writes them in English,
/// for the command line too.
fn hint_said(hint: &str) -> String {
    if lang().get() == Lang::En {
        return hint.to_string();
    }
    const ZH: &[(&str, &str)] = &[
        (
            "No policy of the caller's",
            "调用者的策略都没有允许这个操作：给它的角色加上所需的权限即可。",
        ),
        (
            "A policy of the caller's denies",
            "调用者的策略明确拒绝了这个操作：要去掉那条 Deny，加 Allow 没有用。",
        ),
        (
            "The session's own policy",
            "担任角色时传入的会话策略没有包含这个操作：在那里允许它。",
        ),
        (
            "The role's permissions boundary",
            "角色的权限边界没有包含这个操作：在边界里允许它。",
        ),
        (
            "The resource's own policy",
            "资源自己的策略（存储桶、密钥、队列或函数的）不允许：在那里允许调用者。",
        ),
        (
            "The function's own run failed",
            "函数在被调用之后运行失败，它的输出就在下面。",
        ),
        (
            "The execution failed",
            "执行在启动之后失败：打开状态机查看它的历史。",
        ),
        (
            "The function's own code failed",
            "函数自己的代码出错了：这是它的运行时给出的错误，它的输出就在下面。",
        ),
        (
            "API Gateway refused this",
            "API Gateway 直接拒绝了请求，没有到达你的集成：检查路由、方法或授权方。",
        ),
        (
            "Your own API answered",
            "这是你自己的 API 的回答：状态码由路由背后的函数或集成决定。",
        ),
        (
            "The SigV4 signature",
            "SigV4 签名没有通过：请求在签名后被改过，或密钥不对。",
        ),
        (
            "The emulator does not know these",
            "模拟器不认识这组凭证。请用 Lenslet 终端里的变量（文件 → 复制环境变量），不要用真实的 AWS 密钥。",
        ),
        (
            "Region mismatch",
            "区域不一致：请求签名用的区域与资源所在的区域不同。",
        ),
        (
            "Denied by the emulator's IAM",
            "模拟器的 IAM 判定拒绝了这个调用者。",
        ),
        (
            "The emulator does not implement",
            "模拟器没有实现这个操作，或 SDK 发来了未知的操作。",
        ),
        (
            "The resource does not exist",
            "账户里没有这个资源。它是在这次运行、同一个区域里创建的吗？",
        ),
        (
            "The resource already exists",
            "资源已经存在，多半是之前的运行留下的。",
        ),
        ("Throttled.", "被限流了。退避后重试。"),
        (
            "The emulator rejected",
            "请求参数没有通过校验，上面的信息指出了是哪个字段。",
        ),
        (
            "The emulator failed internally",
            "模拟器内部出错：是模拟器的缺陷或不支持的输入，不是你的错误。",
        ),
    ];
    ZH.iter()
        .find(|(start, _)| hint.starts_with(start))
        .map_or_else(|| hint.to_string(), |(_, said)| said.to_string())
}

/// One button for what the failure asks for, where Lenslet can do it.
fn ways(ui: Ui, call: &Arc<Call>) -> Option<AnyElement> {
    use lenslet_core::problem::{self, Denial};
    if call.undelivered.is_some() {
        return fix(ui, call);
    }
    let f = call.failure.as_ref()?;
    let message = f.message.as_deref().unwrap_or_default();
    let denial = problem::denial(&f.code, message);
    let role = crate::resources::denied_role(message);
    // A role its own policies do not allow: allow it what the call needed.
    // Only where that lets the call through: not a Deny, a boundary, or a
    // resource's own policy.
    if let Some(role) = role.clone()
        && !call.access.is_empty()
        && f.code.contains("AccessDenied")
        && denial.is_none_or(|d| d.grantable())
    {
        let accesses = call.access.clone();
        return Some(
            push_button(format!("{} {role}", t("Allow", "允许")), move || {
                ui.then_rerun(engine().grant(role.clone(), accesses.clone()), None)
            })
            .into_element(),
        );
    }
    // A Deny, a boundary, the session's policy: the fix is on the role.
    if let (Some(role), Some(Denial::Denied | Denial::Boundary | Denial::Session)) = (role, denial)
    {
        return Some(
            push_button(format!("{} {role}", t("Show", "查看")), move || {
                ui.open(Page::Resource(ResourceId::new("iam", None, role.clone())))
            })
            .into_element(),
        );
    }
    // A resource's own policy: the statement it needs, to add there.
    if denial == Some(Denial::Resource)
        && !call.access.is_empty()
        && message.contains("resource-based policy")
        && let Some(who) = lenslet_core::policy::caller(message)
    {
        let statement = lenslet_core::policy::resource_statement(&who, &call.access);
        return Some(
            push_button(
                ts("Copy the Statement It Needs", "复制所需的语句"),
                move || {
                    ui.copy(
                        statement.clone(),
                        "Copied: add it to the resource's policy",
                        "已复制：把它加入该资源的策略",
                    )
                },
            )
            .into_element(),
        );
    }
    fix(ui, call)
}

/// A fix Lenslet can make: a timeout, memory, a table's billing, a queue's
/// visibility timeout, who a queue or a function lets in.
fn fix(ui: Ui, call: &Arc<Call>) -> Option<AnyElement> {
    use crate::diagnosis::Cause;
    let cause = ui
        .snap
        .with_untracked(|s| crate::diagnosis::cause(call, &s.calls, &s.runs, &s.resources));
    let fix = match cause {
        Cause::TimedOut { fix, .. }
        | Cause::OutOfMemory { fix, .. }
        | Cause::Throttled { fix, .. }
        | Cause::Visibility { fix: Some(fix) }
        | Cause::Undelivered { fix: Some(fix), .. } => fix,
        _ => return None,
    };
    let region = call.region.clone();
    Some(
        push_button(fix.label(), move || {
            ui.then_rerun(engine().fix_in(fix.clone(), region.clone()), None)
        })
        .into_element(),
    )
}

/// Whether AWS Emulator is known to get this call wrong: then the failure
/// may be the emulator's, not your code's.
fn known_gap(c: &Call) -> Option<AnyElement> {
    let code = c.failure.as_ref().map(|f| f.code.clone());
    let k = crate::gaps::known(&c.service, &c.operation, code.as_deref())?;
    let (op, code) = (&c.operation, code.unwrap_or_default());
    // IAM said why it refused: other differences there have no part in it.
    let message = c.failure.as_ref().and_then(|f| f.message.as_deref());
    if !k.exact && lenslet_core::problem::denial(&code, message.unwrap_or_default()).is_some() {
        return None;
    }
    // Only an operation the emulator does not do yet is surely its fault;
    // otherwise this is what it is known to get wrong there, for you to weigh.
    let missing = k.exact && code == "NotImplemented";
    let said = match (missing, k.exact, lang().get()) {
        (true, _, Lang::Zh) => format!("AWS Emulator 还没有实现这个操作：{}", k.title),
        (true, _, Lang::En) => format!("AWS Emulator does not do this yet: {}", k.title),
        (false, true, Lang::Zh) => {
            format!(
                "AWS Emulator 列出了 {op} 返回 {code} 时的已知差异：{}",
                k.title
            )
        }
        (false, true, Lang::En) => format!(
            "AWS Emulator lists a known difference from AWS for {op} answering {code}: {}",
            k.title
        ),
        (false, false, Lang::Zh) => format!(
            "AWS Emulator 列出了 {op} 的 {} 个已知差异，例如：{}",
            k.count, k.title
        ),
        (false, false, Lang::En) => format!(
            "AWS Emulator lists {} known differences from AWS in {op}, such as: {}",
            k.count, k.title
        ),
    };
    let url = k.url.clone();
    Some(
        view()
            .pt(px(8.0))
            .gap(px(2.0))
            .child(note(said).selectable(true))
            .child(view().flex_row().child(link(
                ts("Open the issue", "查看这个问题"),
                move || drop(open_url(&url)),
            )))
            .into_element(),
    )
}

/// What the function a call invoked printed in that run, read from its log
/// group.
fn printed(ui: Ui, call: &Arc<Call>) -> View {
    // `None` while it is read; `Some(None)` when nothing of it is logged.
    let output = signal(None::<Option<crate::functions::Run>>);
    let fetch = engine().function_run(call);
    ui.spawn(async move {
        let run = fetch.await;
        // Another call may be on show meanwhile, and this one's view gone.
        if untracked(|| output.try_get()).is_some() {
            output.set(Some(run));
        }
    });
    part(ts("What the function printed", "函数的输出")).child(dynamic(move || {
        output.with(|o| match o {
            Some(Some(run)) if !run.lines.is_empty() => {
                code_block(run.lines.join("\n")).into_element()
            }
            Some(_) => note(ts(
                "Nothing logged for this run. A function writes its log only when its role may (logs:CreateLogStream, logs:PutLogEvents).",
                "这次运行没有日志。函数的角色有权限（logs:CreateLogStream、logs:PutLogEvents）时才会写日志。",
            ))
            .into_element(),
            None => note(ts("Reading its log…", "正在读取日志…")).into_element(),
        })
    }))
}

// -- Where it came from ----------------------------------------------------------------------

fn origin(ui: Ui, call: &Arc<Call>) -> View {
    let c = call.as_ref();
    let value = |v: String| mono(v).selectable(true).into_element();
    let mut it = part(ts("Where it came from", "来源"));

    // What caused it: the call it happened inside, or your code.
    let parent = c.parent.and_then(|p| {
        ui.snap
            .with_untracked(|s| s.calls.iter().rev().find(|c| c.id == p).cloned())
    });
    let because = match parent {
        Some(p) => {
            let said = match crate::functions::invoked(&p) {
                Some((function, _)) => match lang().get() {
                    Lang::Zh => format!("{function} 的代码"),
                    Lang::En => format!("the code of {function}"),
                },
                // How long AWS took to act on it.
                None => {
                    let what = format!("{} {}", service_title(&p.service), p.operation);
                    let lag = took(c.at_ms.saturating_sub(p.at_ms));
                    match lang().get() {
                        Lang::Zh => format!("{what}，{lag}后"),
                        Lang::En => format!("{what}, {lag} later"),
                    }
                }
            };
            let seq = p.seq;
            view()
                .flex_row()
                .child(
                    pressable(move || ui.show_call(seq))
                        .px(px(4.0))
                        .mx(px(-4.0))
                        .flex_shrink(1.0)
                        .child(note(said).text_color(accent()).flex_shrink(1.0)),
                )
                .into_element()
        }
        None if c.internal => note(ts("AWS itself", "AWS 自身"))
            .text_color(ink())
            .into_element(),
        None => note(ts("Your code", "你的代码"))
            .text_color(ink())
            .into_element(),
    };
    it = it.child(field(ts("Because of", "起因"), because));
    let target = calls::target(c);
    if !target.is_empty() {
        // A link once the resource is listed: it shows up a moment after
        // the call that made it.
        let held = call.clone();
        let page = computed(move || ui.snap.with(|s| calls::resource_page(&held, &s.resources)));
        it = it.child(field(
            ts("Resource", "资源"),
            dynamic(move || match page.get() {
                Some(to) => view()
                    .flex_row()
                    .child(
                        pressable(move || ui.open(to.clone()))
                            .px(px(4.0))
                            .mx(px(-4.0))
                            .flex_shrink(1.0)
                            .child(mono(target.clone()).text_color(accent()).flex_shrink(1.0)),
                    )
                    .into_element(),
                None => mono(target.clone()).selectable(true).into_element(),
            })
            .into_element(),
        ));
    }
    if let Some(r) = &c.function {
        let mut line = r.line();
        if r.near_timeout() {
            line.push_str(t(" · near its timeout", " · 接近超时"));
        }
        if r.near_memory() {
            line.push_str(t(" · near its memory size", " · 接近内存上限"));
        }
        it = it.child(field(
            ts("Function", "函数"),
            note(line).text_color(ink()).selectable(true).into_element(),
        ));
    }
    let facts = [
        (ts("At", "时间"), Some(super::exact_time(c.at_ms))),
        (ts("Region", "区域"), c.region.clone()),
        (ts("Sent by", "客户端"), c.client.clone()),
        (
            ts("Attempt", "尝试"),
            c.attempt
                .filter(|a| *a > 1 || c.failed())
                .map(|a| match c.max_attempts {
                    Some(most) => format!("{a} / {most}"),
                    None => a.to_string(),
                }),
        ),
    ];
    for (label, v) in facts {
        if let Some(v) = v {
            it = it.child(field(label, value(v)));
        }
    }
    it
}

fn access(ui: Ui, call: &Arc<Call>) -> View {
    let accesses = call.access.clone();
    let mut it = part(ts("Permissions it needed", "所需权限"));
    for a in &accesses {
        it = it.child(
            view()
                .py(px(2.0))
                .child(mono(a.action.clone()).selectable(true))
                .child(mono(a.resource.clone()).text_color(ink3()).selectable(true)),
        );
    }
    it.child(view().flex_row().pt(px(8.0)).child(push_button(
        ts("Copy Policy", "复制策略"),
        move || {
            ui.copy(
                lenslet_core::policy::compile(&accesses),
                "Copied the policy",
                "已复制策略",
            )
        },
    )))
}

/// The rest, for when it is needed: the request line, the ids, the headers,
/// and the forms to send it again.
fn more(ui: Ui, call: &Arc<Call>) -> View {
    let c = call.as_ref();
    let headers = |e: &Exchange| {
        e.headers
            .iter()
            .map(|(n, v)| format!("{n}: {v}"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let mut copies = view().flex_row().flex_wrap().gap(px(8.0));
    if crate::copy_as::aws_cli(c).is_some() {
        copies = copies.child(push_button("AWS CLI", move || ui.copy_call_as(CopyAs::Cli)));
    }
    copies = copies.child(push_button("curl", move || ui.copy_call_as(CopyAs::Curl)));
    if crate::copy_as::boto3(c).is_some() {
        copies = copies.child(push_button("boto3", move || ui.copy_call_as(CopyAs::Boto3)));
    }
    let mut http = part("HTTP".into())
        .child(field(
            ts("Request", "请求"),
            mono(format!("{} {}", c.method, c.path))
                .selectable(true)
                .into_element(),
        ))
        .child(field(
            ts("Sizes", "大小"),
            note(format!(
                "{} → {}",
                crate::resources::bytes_label(c.request.bytes as u64),
                crate::resources::bytes_label(c.response.bytes as u64)
            ))
            .text_color(ink())
            .into_element(),
        ));
    if let Some(id) = &c.request_id {
        http = http.child(field(
            ts("Request ID", "请求 ID"),
            mono(id.clone()).selectable(true).into_element(),
        ));
    }
    let (sent, got) = (headers(&c.request), headers(&c.response));
    view()
        .gap(px(18.0))
        .child(part(ts("Copy it as", "复制为")).child(copies))
        .child(http)
        .child(part(ts("Request headers", "请求头")).child(code_block(sent)))
        .child(part(ts("Response headers", "响应头")).child(code_block(got)))
}

#[cfg(test)]
mod tests {
    #[test]
    fn bodies_are_laid_out_to_read() {
        assert_eq!(
            super::form_lines("Action=CreateRole&Doc=%7B%22a%22%3A+1%7D"),
            "Action: CreateRole\nDoc: {\"a\": 1}"
        );
        assert_eq!(
            super::xml_lines("<?xml version=\"1.0\"?><A><B>x</B><C/><D><E>y</E></D></A>"),
            "<?xml version=\"1.0\"?>\n<A>\n  <B>x</B>\n  <C/>\n  <D>\n    <E>y</E>\n  </D>\n</A>"
        );
    }
}
