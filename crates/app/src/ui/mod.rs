//! The window. One structure on every platform: a rail on the window's own
//! ground (the runs and every resource), and on it two panes, the work (a
//! run, everything, or one resource, with what is selected beside it) and a
//! terminal already pointed at Lenslet. Every action is in the menu bar
//! (macOS) or the main menu elsewhere, with its shortcut; in the palette,
//! which also finds any run and resource; and on the context menu of what it
//! acts on.

mod calls;
mod charts;
mod health;
mod inspector;
mod pages;
mod palette;
mod run;
mod sidebar;
pub mod style;
mod summary;
mod terminal;
mod timeline;

use std::{
    path::PathBuf,
    rc::Rc,
    sync::{Arc, OnceLock},
    time::Duration,
};

use nsh_core::{
    desktop::{Backdrop, MenuRole, QuitMode, TitleBarOptions, TitleBarStyle, WindowAttributes},
    element::desktop::{
        MenuItem, popup_menu, set_application_menu, set_quit_mode, window as app_window,
    },
    platform::Os,
    prelude::*,
};

use crate::{
    copy_as,
    engine::Engine,
    session::{Call, ResourceId, Snapshot},
};
use style::*;

// -- Language -------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Default)]
pub enum Lang {
    #[default]
    En,
    Zh,
}

pub fn lang() -> Signal<Lang> {
    global::<Lang>()
}

/// English or Chinese, following the window's language.
pub fn t(en: &'static str, zh: &'static str) -> &'static str {
    if lang().get() == Lang::Zh { zh } else { en }
}

/// `t` for a string to own.
pub fn ts(en: &'static str, zh: &'static str) -> String {
    t(en, zh).to_string()
}

/// A resource page's label (a field's, a column's) in the window's
/// language. The names AWS gives its own fields stay as AWS spells them.
pub fn label(en: &str) -> String {
    if let Some((_, en, zh)) = QUEUE.iter().find(|q| q.0 == en) {
        return t(en, zh).to_string();
    }
    if lang().get() != Lang::Zh {
        return en.to_string();
    }
    let zh = match en {
        "State" => "状态",
        "Status" => "状态",
        "Key" => "键",
        "Type" => "类型",
        "Size" => "大小",
        "Last modified" => "修改时间",
        "Name" => "名称",
        "Value" => "值",
        "Version" => "版本",
        "Runtime" => "运行时",
        "Handler" => "处理程序",
        "Role" => "角色",
        "Timeout" => "超时",
        "Environment" => "环境变量",
        "Description" => "描述",
        "Users" => "用户数",
        "User" => "用户",
        "Pool" => "用户池",
        "Stream" => "流",
        "Open shards" => "开放分片",
        "Retention" => "保留",
        "Reads" => "读取",
        "Writes" => "写入",
        "Billing" => "计费",
        "KMS key" => "KMS 密钥",
        "Usage" => "用途",
        "Enabled" => "已启用",
        "Metric" => "指标",
        "Namespace" => "命名空间",
        "Statistic" => "统计",
        "Period" => "周期",
        "Threshold" => "阈值",
        "Comparison" => "比较",
        "Why" => "原因",
        "Schedule" => "计划",
        "Event bus" => "事件总线",
        "Targets" => "目标",
        "Target" => "目标",
        "Rule" => "规则",
        "Subscription" => "订阅",
        "Protocol" => "协议",
        "Endpoint" => "终端节点",
        "Destination" => "目标位置",
        "Destinations" => "目标位置",
        "Time" => "时间",
        "Message" => "消息",
        "Started" => "开始时间",
        "Execution" => "执行",
        "Created" => "创建时间",
        "Policy" => "策略",
        "Inline" => "内联",
        "Managed" => "托管",
        "Samples" => "样本数",
        "Sum" => "总和",
        "Average" => "平均",
        "Maximum" => "最大",
        "Minimum" => "最小",
        "Minute" => "分钟",
        "Table" => "表",
        "Items" => "项目",
        "Attributes" => "属性",
        "Contents" => "内容",
        "Configuration" => "配置",
        "Limit" => "上限",
        "Timestamp" => "时间戳",
        "All" => "全部",
        "Parameter" => "参数",
        "Body" => "正文",
        "Received" => "接收次数",
        "Visible" => "可见",
        "Duration" => "耗时",
        "Event" => "事件",
        "Keys" => "键",
        "Age" => "存在时长",
        "Message ID" => "消息 ID",
        "In flight" => "处理中",
        "visible" => "可见",
        "in flight" => "处理中",
        "delayed" => "延迟",
        "Delayed" => "延迟",
        "Messages" => "消息",
        "Memory" => "内存",
        "Recent runs" => "最近运行",
        "Sum per minute" => "每分钟总和",
        "Capacity used (last hour)" => "已用容量（近一小时）",
        "Stream records" => "流记录",
        "Not measured on macOS" => "macOS 上不测量内存",
        "ARN or document" => "ARN 或文档",
        "Region" => "区域",
        "API ID" => "API ID",
        "Stages" => "阶段",
        "Path" => "路径",
        "Methods" => "方法",
        "Resource ID" => "资源 ID",
        "Route" => "路由",
        "Route ID" => "路由 ID",
        "Identity" => "身份",
        "Verified" => "已验证",
        "From" => "发件人",
        "To" => "收件人",
        "Subject" => "主题",
        _ => return en.to_string(),
    };
    zh.to_string()
}

/// Show the window in `lang`, the system's own menu items (Undo, Copy,
/// Quit) too.
fn set_lang(to: Lang) {
    lang().set(to);
    nsh_core::i18n::set_locale(nsh_core::platform::Locale::parse(match to {
        Lang::En => "en-US",
        Lang::Zh => "zh-CN",
    }));
}

/// Show it, and next time too.
fn choose_lang(to: Lang) {
    set_lang(to);
    if let Some(dir) = crate::account::kept_dir() {
        let said = if to == Lang::Zh { "zh" } else { "en" };
        let _ =
            std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(dir.join("language"), said));
    }
}

/// The one chosen before, if any was.
fn chosen_lang() -> Option<Lang> {
    let said = std::fs::read_to_string(crate::account::kept_dir()?.join("language")).ok()?;
    match said.trim() {
        "zh" => Some(Lang::Zh),
        "en" => Some(Lang::En),
        _ => None,
    }
}

fn system_lang() -> Lang {
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()))
        .unwrap_or_else(|| locale().to_string());
    if locale.starts_with("zh") {
        Lang::Zh
    } else {
        Lang::En
    }
}

// -- State --------------------------------------------------------------------------

/// What the content area shows.
#[derive(Clone, Debug, PartialEq)]
pub enum Page {
    /// Every call, of every run.
    Activity,
    /// One command run in the terminal, by its id.
    Run(u64),
    /// One resource: its service and name.
    Resource(ResourceId),
}

/// Which calls the list shows.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Filter {
    #[default]
    All,
    Failed,
    NotEmulated,
    /// The SDK calls that took more than one attempt, every attempt.
    Retried,
}

/// The order of the list of calls.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Order {
    /// What caused what, as it happened.
    #[default]
    AsItWent,
    Slowest,
    Service,
}

/// What a run's page shows under its head.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum View {
    #[default]
    Calls,
    Time,
    Changes,
    Permissions,
}

/// Something of a resource shown beside it: an object, a message, an item.
#[derive(Clone, Debug, PartialEq)]
pub struct Preview {
    pub title: String,
    pub body: String,
    /// Of a file of code: the line to show, from 1.
    pub line: Option<u32>,
}

/// The window's state: signals, so every part reads what it shows.
#[derive(Clone, Copy)]
pub struct Ui {
    pub snap: Signal<Rc<Snapshot>>,
    pub page: Signal<Page>,
    /// The call picked, by sequence number.
    pub selected: Signal<Option<usize>>,
    /// The call on show beside the list: the one picked, else the one a
    /// failed run is about, else the first.
    pub shown: Memo<Option<usize>>,
    pub query: Signal<String>,
    pub filter: Signal<Filter>,
    pub service: Signal<Option<String>>,
    pub order: Signal<Order>,
    /// The calls of the page, every one; and those the list shows, filtered
    /// and sorted.
    pub scope: Signal<Rc<Vec<calls::Row>>>,
    pub visible: Signal<Rc<Vec<calls::Row>>>,
    /// What the page's calls come to.
    pub summary: Memo<summary::Summary>,
    pub view: Signal<View>,
    pub preview: Signal<Option<Preview>>,
    /// Whether the work has little room beside the details: its list then
    /// leaves out what the strip above says too.
    pub narrow: Signal<bool>,
    pub palette: Signal<bool>,
    pub sidebar: Signal<bool>,
    pub inspector: Signal<bool>,
    pub terminal: Signal<bool>,
    pub toast: Signal<Option<String>>,
    /// A call found failed after its run ended, and what to say of it.
    pub late: Signal<Option<(usize, String)>>,
    lates: Signal<u64>,
    /// Bumped to ask the filter field for the focus.
    pub focus_search: Signal<u64>,
    /// A command for the terminal to run.
    pub run: Signal<Option<String>>,
    /// Which message the toast shows, so an older one's timer leaves a newer
    /// one alone.
    toasts: Signal<u64>,
    /// The window's owner: work that outlives the menu or button that
    /// started it (a dialog, a rewind) runs under it.
    owner: Owner,
}

static ENGINE: OnceLock<Engine> = OnceLock::new();
/// Whether this window keeps the account, and the one kept as Lenslet last
/// ran.
static KEEPING: OnceLock<crate::engine::Keeping> = OnceLock::new();

/// The account kept as Lenslet last ran, to offer back.
pub fn last_account() -> Option<&'static (PathBuf, std::time::SystemTime)> {
    match KEEPING.get()? {
        crate::engine::Keeping::Here(last) => last.as_ref(),
        _ => None,
    }
}

/// Another Lenslet window keeps the account: this one does not.
pub fn kept_elsewhere() -> bool {
    KEEPING.get() == Some(&crate::engine::Keeping::Elsewhere)
}

/// `5 minutes ago`, `3 days ago`.
pub fn ago(when: std::time::SystemTime) -> String {
    let s = when.elapsed().map_or(0, |d| d.as_secs());
    let (n, en, zh) = match s {
        s if s < 60 => return ts("just now", "刚才"),
        s if s < 3600 => (s / 60, "minute", "分钟"),
        s if s < 86_400 => (s / 3600, "hour", "小时"),
        s => (s / 86_400, "day", "天"),
    };
    match lang().get_untracked() {
        Lang::Zh => format!("{n} {zh}前"),
        Lang::En => format!("{n} {en}{} ago", if n == 1 { "" } else { "s" }),
    }
}

/// The engine the window shows.
pub fn engine() -> &'static Engine {
    ENGINE.get().expect("the engine started")
}

impl Ui {
    fn new() -> Ui {
        let snap = signal_with(Rc::new(Snapshot::default()), SignalEquals::Never);
        let page = signal(Page::Activity);
        let selected = signal(None);
        let scope = signal_with(Rc::new(Vec::<calls::Row>::new()), SignalEquals::Never);
        let visible = signal_with(Rc::new(Vec::<calls::Row>::new()), SignalEquals::Never);
        let summary = computed(move || {
            let id = match page.get() {
                Page::Run(id) => Some(id),
                Page::Activity => None,
                Page::Resource(..) => return summary::Summary::default(),
            };
            snap.with(|s| {
                let run = s.runs.iter().find(|r| Some(r.id) == id).cloned();
                summary::Summary::of(&s.calls, run, &s.runs, &s.resources)
            })
        });
        let shown = computed(move || {
            let first = || visible.with(|v| v.first().map(|r| r.call.seq));
            selected.get().or_else(|| match page.get() {
                Page::Resource(..) => None,
                Page::Activity => first(),
                Page::Run(_) => summary
                    .with(|s| s.diagnosis.as_ref().map(|d| d.root))
                    .or_else(first),
            })
        });
        Ui {
            snap,
            page,
            selected,
            shown,
            query: signal(String::new()),
            filter: signal(Filter::All),
            service: signal(None),
            order: signal(Order::AsItWent),
            scope,
            visible,
            summary,
            view: signal(View::Calls),
            preview: signal(None),
            narrow: signal(false),
            palette: signal(false),
            sidebar: signal(true),
            inspector: signal(true),
            terminal: signal(true),
            toast: signal(None),
            late: signal(None),
            lates: signal(0),
            focus_search: signal(0),
            run: signal(None),
            toasts: signal(0),
            owner: Owner::current(),
        }
    }

    /// Run `future` for as long as the window lives.
    pub fn spawn(&self, future: impl Future<Output = ()> + 'static) {
        self.owner.run(|| drop(spawn(future)));
    }

    /// Show `message` until another one replaces it.
    fn hold(&self, message: impl Into<String>) -> u64 {
        let n = self.toasts.get_untracked() + 1;
        self.toasts.set(n);
        self.toast.set(Some(message.into()));
        n
    }

    /// Say that the call `seq` failed after its run ended, for a while.
    fn tell_late(&self, seq: usize) {
        let said = self.snap.with_untracked(|s| {
            let call = s.calls.iter().rev().find(|c| c.seq == seq)?;
            let mut command = s
                .runs
                .iter()
                .find(|r| Some(r.id) == call.run)?
                .command
                .clone();
            // A long command line is named by its start.
            if command.chars().count() > 40 {
                command = command.chars().take(39).collect::<String>() + "…";
            }
            let code = call
                .failure
                .as_ref()
                .map_or_else(|| call.status.to_string(), |f| f.code.clone());
            let what = format!(
                "{} {} · {code}",
                sidebar::service_title(&call.service),
                call.operation
            );
            Some(match lang().get_untracked() {
                Lang::Zh => format!("“{command}”结束后：{what}"),
                Lang::En => format!("After “{command}” ended: {what}"),
            })
        });
        let Some(said) = said else { return };
        let n = self.lates.get_untracked() + 1;
        self.lates.set(n);
        self.late.set(Some((seq, said)));
        let (late, lates) = (self.late, self.lates);
        self.owner.run(|| {
            set_timeout(Duration::from_secs(10), move || {
                if lates.get_untracked() == n {
                    late.set(None);
                }
            })
        });
    }

    /// The call on show.
    pub fn call(&self) -> Option<Arc<Call>> {
        let seq = self.shown.get()?;
        self.snap
            .with(|s| s.calls.iter().rev().find(|c| c.seq == seq).cloned())
    }

    /// Open a page, with nothing picked on it.
    pub fn open(&self, page: Page) {
        if self.page.get_untracked() != page {
            self.view.set(View::Calls);
            self.query.set(String::new());
            self.filter.set(Filter::All);
            self.service.set(None);
            self.order.set(Order::AsItWent);
        }
        self.selected.set(None);
        self.preview.set(None);
        self.page.set(page);
    }

    /// Pick a call of the page on show.
    pub fn pick(&self, seq: usize) {
        self.preview.set(None);
        self.selected.set(Some(seq));
    }

    /// Pick the call after the one on show (`by` 1), or before it.
    pub fn step(&self, by: isize) {
        let shown = self.shown.get_untracked();
        let next = self.visible.with_untracked(|rows| {
            let at = rows.iter().position(|r| Some(r.call.seq) == shown);
            let to = at.map_or(0, |at| at.saturating_add_signed(by));
            rows.get(to).map(|r| r.call.seq)
        });
        if let Some(seq) = next {
            self.pick(seq);
        }
    }

    /// Have the terminal run `command`.
    pub fn type_command(&self, command: &str) {
        self.terminal.set(true);
        self.run.set(Some(command.to_string()));
    }

    pub fn say(&self, message: impl Into<String>) {
        let n = self.hold(message);
        let (toast, toasts) = (self.toast, self.toasts);
        self.owner.run(|| {
            set_timeout(Duration::from_millis(2000), move || {
                if toasts.get_untracked() == n {
                    toast.set(None);
                }
            })
        });
    }

    pub fn copy(&self, what: String, said: &'static str, said_zh: &'static str) {
        // The system says whether the copy reached it.
        let copied = set_clipboard_text(what);
        let ui = *self;
        self.spawn(async move {
            match copied.await {
                nsh_core::element::ClipboardWrite::Failed => {
                    ui.say(t("Could not copy", "无法复制"))
                }
                _ => ui.say(t(said, said_zh)),
            }
        });
    }

    /// Show a call in the list and the inspector.
    pub fn show_call(&self, seq: usize) {
        let run = self
            .snap
            .with_untracked(|s| s.calls.iter().find(|c| c.seq == seq).and_then(|c| c.run));
        let page = run.map(Page::Run).unwrap_or(Page::Activity);
        if self.page.get_untracked() != page {
            self.open(page);
        }
        self.view.set(View::Calls);
        // A call the filters hide is shown with them off.
        let hidden = !self
            .visible
            .with_untracked(|rows| rows.iter().any(|r| r.call.seq == seq));
        if hidden
            && (self.filter.get_untracked() != Filter::All
                || !self.query.get_untracked().is_empty()
                || self.service.get_untracked().is_some())
        {
            self.filter.set(Filter::All);
            self.query.set(String::new());
            self.service.set(None);
        }
        self.pick(seq);
        self.inspector.set(true);
    }

    /// Open the file at `path` beside the work, at `line`.
    pub fn show_code(&self, title: String, path: &std::path::Path, line: u32) {
        const MAX_CODE_BYTES: u64 = 2 * 1024 * 1024;
        let meta = match std::fs::metadata(path) {
            Ok(meta) => meta,
            Err(e) => return self.say(format!("{}: {e}", path.display())),
        };
        if !meta.is_file() || meta.len() > MAX_CODE_BYTES {
            return self.say(t(
                "This file is too large to preview here",
                "这个文件太大，无法在这里预览",
            ));
        }
        match std::fs::read(path) {
            Ok(code) => {
                self.selected.set(None);
                self.inspector.set(true);
                self.preview.set(Some(Preview {
                    title,
                    body: String::from_utf8_lossy(&code).into_owned(),
                    line: Some(line),
                }));
            }
            Err(e) => self.say(format!("{}: {e}", path.display())),
        }
    }

    /// Select the next failed call in the list after the one selected (the
    /// one before it, `back`), around from the end.
    pub fn next_failure(&self, back: bool) {
        // On a resource's page, the failed calls that touched it; else the
        // failed calls the list shows.
        let failed: Vec<usize> = match self.page.get_untracked() {
            Page::Resource(id) => self.snap.with_untracked(|s| {
                s.calls
                    .iter()
                    .rev()
                    .filter(|c| c.failed() && !c.unsupported && c.touches(&id))
                    .map(|c| c.seq)
                    .collect()
            }),
            _ => self.visible.with_untracked(|rows| {
                rows.iter()
                    .filter(|r| r.call.failed() && !r.call.unsupported)
                    .map(|r| r.call.seq)
                    .collect()
            }),
        };
        if failed.is_empty() {
            self.say(t("No failed calls here", "这里没有失败的调用"));
            return;
        }
        let at = self
            .shown
            .get_untracked()
            .and_then(|seq| failed.iter().position(|&s| s == seq));
        let next = match (at, back) {
            (Some(i), false) => (i + 1) % failed.len(),
            (Some(i), true) => (i + failed.len() - 1) % failed.len(),
            (None, false) => 0,
            (None, true) => failed.len() - 1,
        };
        self.show_call(failed[next]);
    }

    /// Show the calls (of the run on show, else of everything). From a
    /// resource's page this opens all activity, which starts unfiltered: set
    /// a filter after it, not before.
    pub fn show_calls(&self) {
        if let Page::Resource(..) = self.page.get_untracked() {
            self.open(Page::Activity);
        }
        self.view.set(View::Calls);
    }

    /// The run on show, if any.
    pub fn run(&self) -> Option<u64> {
        match self.page.get() {
            Page::Run(id) => Some(id),
            _ => None,
        }
    }

    pub fn copy_env(&self) {
        self.copy(engine().env(), "Copied the environment", "已复制环境变量");
    }

    pub fn clear(&self) {
        engine().clear();
        self.selected.set(None);
        self.preview.set(None);
        self.late.set(None);
        // The services listed start over too.
        self.service.set(None);
        // Only the run still going stays.
        if let Page::Run(id) = self.page.get_untracked()
            && !engine().snapshot().runs.iter().any(|r| r.id == id)
        {
            self.open(Page::Activity);
        }
        self.say(t("Cleared the calls", "已清空调用"));
    }

    /// A new, empty account, once the user confirms it.
    pub fn new_account(&self) {
        let ui = *self;
        let answer = nsh_base::alert_dialog()
            .title(t("Start with a new, empty account?", "换成一个全新的空账户？"))
            .description(t(
                "Every bucket, table, queue and other resource in the local account is deleted. The calls stay in the list.",
                "本地账户里的所有存储桶、表、队列等资源都会被删除。调用记录保留。",
            ))
            .cancel("cancel", t("Cancel", "取消"))
            .destructive("new", t("New Account", "新建账户"))
            .close_on_escape(true)
            .show();
        ui.spawn(async move {
            if answer.await.ok().and_then(|r| r.action).as_deref() == Some("new") {
                if let Page::Resource(..) = ui.page.get_untracked() {
                    ui.open(Page::Activity);
                }
                ui.hold(ts("Starting a new account…", "正在新建账户…"));
                match engine().fresh().await {
                    Ok(()) => ui.say(t("A new, empty account", "已换成全新的空账户")),
                    Err(e) => ui.say(engine_error(e)),
                }
            }
        });
    }

    /// Put the account back as it was before the run `id`; `again`, then run
    /// its command again: the loop after a fix. What later commands did goes
    /// too, and only then is it asked about.
    pub fn rewind(&self, id: u64, again: bool) {
        self.rewind_to(id, again.then_some(id));
    }

    /// Put the account back as it was before the run `from`, which left what
    /// the run `run` met, and run that one's command again.
    pub fn rewind_past(&self, from: u64, run: u64) {
        self.rewind_to(from, Some(run));
    }

    fn rewind_to(&self, id: u64, again: Option<u64>) {
        let ui = *self;
        let (command, next, later) = self.snap.with_untracked(|s| {
            let command = |id| {
                let run = s.runs.iter().find(|r| r.id == id);
                run.map(|r| r.command.trim().to_string())
            };
            // (What the one to run again did is no loss.)
            let later = s
                .runs
                .iter()
                .filter(|r| r.id > id && !r.undone && again != Some(r.id))
                .count();
            (command(id), again.and_then(command), later)
        });
        let Some(command) = command else { return };
        let ask = (later > 0).then(|| {
            nsh_base::alert_dialog()
                .title(match lang().get_untracked() {
                    Lang::Zh => format!("回到“{command}”运行之前？"),
                    Lang::En => format!("Rewind to before “{command}”?"),
                })
                .description(match (lang().get_untracked(), later) {
                    (Lang::Zh, n) => format!(
                        "之后运行的 {n} 条命令对账户的改动也会撤销。调用记录保留。"
                    ),
                    (Lang::En, 1) => "What the command run after it changed in the account is undone too. The calls stay in the list.".to_string(),
                    (Lang::En, n) => format!(
                        "What the {n} commands run after it changed in the account is undone too. The calls stay in the list."
                    ),
                })
                .cancel("cancel", t("Cancel", "取消"))
                .destructive(
                    "rewind",
                    if next.is_some() {
                        t("Rewind and Run", "回到之前并运行")
                    } else {
                        t("Rewind", "回到之前")
                    },
                )
                .close_on_escape(true)
                .show()
        });
        ui.spawn(async move {
            if let Some(ask) = ask
                && ask.await.ok().and_then(|r| r.action).as_deref() != Some("rewind")
            {
                return;
            }
            ui.hold(ts("Rewinding…", "正在回到之前…"));
            let rewound = engine().rewind(id).await;
            if let Some(next) = next.filter(|_| rewound.is_ok()) {
                ui.type_command(&next);
            }
            match rewound {
                Ok(r) => ui.say(replayed(t("Rewound", "已回到之前"), &r)),
                Err(e) => ui.say(engine_error(e)),
            }
        });
    }

    /// Once `fixed` is done, go back to before the run `again` and run its
    /// command: the fix stands through the rewind, so this tries it.
    pub fn then_rerun(
        &self,
        fixed: impl Future<Output = Result<(), String>> + 'static,
        again: Option<u64>,
    ) {
        let ui = *self;
        ui.spawn(async move {
            match (fixed.await, again) {
                (Ok(()), Some(id)) => ui.rewind(id, true),
                (Ok(()), None) => ui.say(t(
                    "Done: it stays through a rewind",
                    "已完成：回到之前后依然保留",
                )),
                (Err(e), _) => ui.say(engine_error(e)),
            }
        });
    }

    /// Take back one of Lenslet's changes: the account is built again
    /// without it (no question asked: what it changed is the code's again,
    /// and the change can be made again from the same place).
    pub fn revert(&self, key: String) {
        let ui = *self;
        ui.spawn(async move {
            ui.hold(ts("Taking it back…", "正在撤回…"));
            match engine().revert(key).await {
                Ok(_) => ui.say(t(
                    "Taken back: the account is as your code makes it",
                    "已撤回：账户回到代码所设的样子",
                )),
                Err(e) => ui.say(engine_error(e)),
            }
        });
    }

    /// The IAM policy for the calls on show: the run's, else everything's.
    pub fn policy(&self) -> String {
        let run = match self.page.get_untracked() {
            Page::Run(id) => Some(id),
            _ => None,
        };
        let accesses: Vec<_> = self.snap.with_untracked(|s| {
            let mut all: Vec<_> = s
                .calls
                .iter()
                .filter(|c| run.is_none() || c.run == run)
                .flat_map(|c| c.access.iter().cloned())
                .collect();
            all.sort();
            all.dedup();
            all
        });
        lenslet_core::policy::compile(&accesses)
    }

    /// The file picked in a dialog; or say why the dialog did not show.
    pub fn picked(&self, answer: Result<Option<PathBuf>, String>) -> Option<PathBuf> {
        answer.unwrap_or_else(|why| {
            self.say(why);
            None
        })
    }

    pub fn save_policy(&self) {
        let ui = *self;
        let policy = self.policy();
        ui.spawn(async move {
            let dialog = file_dialog()
                .file_name("lenslet-policy.json")
                .button_label(t("Save", "保存"));
            if let Some(path) = ui.picked(dialog.save_file().await) {
                match std::fs::write(&path, policy) {
                    Ok(()) => ui.say(t("Saved the IAM policy", "已保存 IAM 策略")),
                    Err(e) => ui.say(e.to_string()),
                }
            }
        });
    }

    /// Keep the account in a file, to open again later or elsewhere.
    pub fn save_account(&self) {
        let ui = *self;
        ui.spawn(async move {
            let dialog = file_dialog()
                .file_name("account.lenslet.json")
                .filter(nsh_core::file_dialog::FileFilter::new(
                    t("Lenslet account", "Lenslet 账户"),
                    ["json"],
                ))
                .button_label(t("Save", "保存"));
            if let Some(path) = ui.picked(dialog.save_file().await) {
                // Written on the engine's threads: the account can be large.
                ui.hold(ts("Saving the account…", "正在保存账户…"));
                match engine().save_account_to(Some(path)).await {
                    Ok(_) => ui.say(t("Saved the account", "已保存账户")),
                    Err(e) => ui.say(engine_error(e)),
                }
            }
        });
    }

    /// Replace the account with one saved before: its resources are built
    /// again, in a new engine.
    pub fn open_account(&self) {
        let ui = *self;
        ui.spawn(async move {
            let dialog = file_dialog()
                .filter(nsh_core::file_dialog::FileFilter::new(
                    t("Lenslet account", "Lenslet 账户"),
                    ["json"],
                ))
                .button_label(t("Open", "打开"));
            if let Some(path) = ui.picked(dialog.open_file().await) {
                ui.open_account_file(path).await;
            }
        });
    }

    /// Open the account Lenslet kept as it last ran.
    pub fn open_last_account(&self) {
        let Some((path, _)) = last_account() else {
            return;
        };
        let ui = *self;
        ui.spawn(async move { ui.open_account_file(path.clone()).await });
    }

    async fn open_account_file(&self, path: PathBuf) {
        const MAX_ACCOUNT_BYTES: u64 = 64 * 1024 * 1024;
        let ui = *self;
        ui.hold(ts("Opening the account…", "正在打开账户…"));
        let read = offload(move || {
            let meta = std::fs::metadata(&path)?;
            if !meta.is_file() || meta.len() > MAX_ACCOUNT_BYTES {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "Account file exceeds the 64 MB limit.",
                ));
            }
            std::fs::read_to_string(&path)
        })
        .await;
        let text = match read {
            Some(Ok(text)) => text,
            Some(Err(e)) => return ui.say(e.to_string()),
            None => return ui.say(t("Could not read the file", "无法读取文件")),
        };
        if let Page::Resource(..) = ui.page.get_untracked() {
            ui.open(Page::Activity);
        }
        match engine().open_account(text).await {
            Ok(r) => ui.say(replayed(t("Opened the account", "已打开账户"), &r)),
            Err(e) => ui.say(engine_error(e)),
        }
    }

    pub fn export_session(&self) {
        let ui = *self;
        let calls = self.snap.with_untracked(|s| s.calls.clone());
        ui.spawn(async move {
            let dialog = file_dialog()
                .file_name("lenslet-session.json")
                .button_label(t("Export", "导出"));
            if let Some(path) = ui.picked(dialog.save_file().await) {
                ui.hold(ts("Exporting the session…", "正在导出会话…"));
                let written = offload(move || {
                    let json = session_json(&calls);
                    // What the calls sent is in it: its owner's alone.
                    crate::account::write_private(&path, json.as_bytes())
                })
                .await;
                match written {
                    Some(Ok(())) => ui.say(t("Exported the session", "已导出会话")),
                    Some(Err(e)) => ui.say(e.to_string()),
                    None => ui.say(t("Could not export the session", "无法导出会话")),
                }
            }
        });
    }

    pub fn copy_call_as(&self, form: CopyAs) {
        let Some(call) = self.call() else {
            self.say(t("Select a call first", "请先选中一次调用"));
            return;
        };
        if call.undelivered.is_some() {
            self.say(t(
                "Undelivered events have no HTTP request to copy",
                "未投递的事件没有可复制的 HTTP 请求",
            ));
            return;
        }
        let text = match form {
            CopyAs::Cli => copy_as::aws_cli(&call),
            CopyAs::Curl => Some(copy_as::curl(&call, &engine().endpoint())),
            CopyAs::Boto3 => copy_as::boto3(&call),
        };
        match text {
            Some(text) => self.copy(text, "Copied", "已复制"),
            None => self.say(t(
                "Only calls with a JSON body can be copied this way; copy as curl instead",
                "只有 JSON 正文的调用能这样复制；可以复制为 curl",
            )),
        }
    }
}

/// What a rebuild did: how many calls it sent again, and how many failed.
fn replayed(what: &str, r: &crate::replay::Replayed) -> String {
    match (lang().get_untracked(), r.failed) {
        (Lang::Zh, 0) => format!("{what}，重放了 {} 次调用", r.sent),
        (Lang::Zh, bad) => format!("{what}，重放了 {} 次调用，{bad} 次失败", r.sent),
        (Lang::En, 0) => format!("{what}: {} calls replayed", r.sent),
        (Lang::En, bad) => format!("{what}: {} calls replayed, {bad} failed", r.sent),
    }
}

/// A queue's attributes as SQS names them, in the order they are asked about,
/// and what each is called here.
pub const QUEUE: [(&str, &str, &str); 17] = [
    ("ApproximateNumberOfMessages", "Visible", "可见"),
    (
        "ApproximateNumberOfMessagesNotVisible",
        "In flight",
        "处理中",
    ),
    ("ApproximateNumberOfMessagesDelayed", "Delayed", "延迟"),
    ("VisibilityTimeout", "Visibility timeout", "可见性超时"),
    ("RedrivePolicy", "Redrive policy", "死信策略"),
    (
        "RedriveAllowPolicy",
        "Redrive allowed from",
        "允许的死信来源",
    ),
    ("ReceiveMessageWaitTimeSeconds", "Receive wait", "接收等待"),
    ("DelaySeconds", "Delay", "投递延迟"),
    ("MessageRetentionPeriod", "Retention", "保留"),
    ("MaximumMessageSize", "Largest message", "消息上限"),
    ("FifoQueue", "FIFO", "FIFO"),
    (
        "ContentBasedDeduplication",
        "Deduplicated by content",
        "按内容去重",
    ),
    ("SqsManagedSseEnabled", "Encrypted by SQS", "SQS 加密"),
    ("Policy", "Policy", "策略"),
    ("CreatedTimestamp", "Created", "创建时间"),
    ("LastModifiedTimestamp", "Last modified", "修改时间"),
    ("QueueArn", "ARN", "ARN"),
];

/// A value as it reads: a time AWS writes out (`2026-12-23T06:26:46.353+0000`)
/// to the second, where the window is; anything else as it came.
pub fn legible(value: &str) -> String {
    use chrono::{DateTime, Local};
    let bytes = value.as_bytes();
    if !(20..=35).contains(&bytes.len()) || bytes[4] != b'-' || bytes[10] != b'T' {
        return value.to_string();
    }
    DateTime::parse_from_rfc3339(value)
        .or_else(|_| DateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%S%.f%z"))
        .map_or_else(|_| value.to_string(), |at| stamp(at.with_timezone(&Local)))
}

/// The value of the field `name` as it reads: a time, a length of time, a
/// size, a state in words. What is not known is as it came.
pub fn field_value(name: &str, value: &str) -> String {
    match name {
        "URL" => address(value),
        _ => field_said(name, value, lang().get() == Lang::Zh),
    }
}

fn field_said(name: &str, value: &str, zh: bool) -> String {
    use chrono::{Local, TimeZone};
    let ts = |en: &str, in_zh: &str| if zh { in_zh } else { en }.to_string();
    let number = value.parse::<u64>().ok();
    let said = match (name, number) {
        (_, Some(at)) if name.ends_with("Timestamp") => {
            Local.timestamp_opt(at as i64, 0).single().map(stamp)
        }
        (
            "VisibilityTimeout"
            | "ReceiveMessageWaitTimeSeconds"
            | "DelaySeconds"
            | "MessageRetentionPeriod"
            | "Timeout"
            | "Period",
            Some(seconds),
        ) => Some(span(seconds, zh)),
        ("Retention", Some(hours)) => Some(span(hours * 3600, zh)),
        ("MaximumMessageSize", Some(n)) => Some(crate::resources::bytes_label(n)),
        ("Memory", Some(mb)) => Some(format!("{mb} MB")),
        ("FifoQueue" | "ContentBasedDeduplication" | "SqsManagedSseEnabled", _) => match value {
            "true" => Some(ts("Yes", "是")),
            "false" => Some(ts("No", "否")),
            _ => None,
        },
        ("Billing", _) => match value {
            "PAY_PER_REQUEST" => Some(ts("On demand", "按请求计费")),
            "PROVISIONED" => Some(ts("Provisioned", "预置容量")),
            _ => None,
        },
        ("State" | "Status", _) => match value {
            "ACTIVE" | "Active" => Some(ts("Active", "可用")),
            "ENABLED" | "Enabled" => Some(ts("Enabled", "已启用")),
            "DISABLED" | "Disabled" => Some(ts("Disabled", "已停用")),
            "CREATING" => Some(ts("Being created", "正在创建")),
            "UPDATING" => Some(ts("Being updated", "正在更新")),
            "DELETING" => Some(ts("Being deleted", "正在删除")),
            _ => None,
        },
        ("RedrivePolicy", _) => redrive(value, zh),
        _ => None,
    };
    said.unwrap_or_else(|| legible(value))
}

/// A setting in seconds, in the largest unit it is a whole number of.
fn span(seconds: u64, zh: bool) -> String {
    let (n, en, in_zh) = match seconds {
        s if s >= 86_400 && s % 86_400 == 0 => (s / 86_400, "day", "天"),
        s if s >= 3600 && s % 3600 == 0 => (s / 3600, "h", "小时"),
        s if s >= 60 && s % 60 == 0 => (s / 60, "min", "分钟"),
        s => (s, "s", "秒"),
    };
    let en = if en == "day" && n != 1 { "days" } else { en };
    format!("{n} {}", if zh { in_zh } else { en })
}

/// Where a queue's failed messages go, and when.
fn redrive(policy: &str, zh: bool) -> Option<String> {
    let policy: serde_json::Value = serde_json::from_str(policy).ok()?;
    let to = policy["deadLetterTargetArn"].as_str()?.rsplit(':').next()?;
    let after = &policy["maxReceiveCount"];
    let after = after.as_u64().or_else(|| after.as_str()?.parse().ok())?;
    Some(match (zh, after) {
        (true, _) => format!("接收 {after} 次后进入 {to}"),
        (false, 1) => format!("To {to} after 1 receive"),
        (false, _) => format!("To {to} after {after} receives"),
    })
}

/// A resource's address as your code is given it: the account answers
/// itself with a host of its own.
pub fn address(id: &str) -> String {
    // (`localhost`, or a queue's `sqs.us-east-1.localhost`.)
    let own = |(host, _): &(&str, &str)| *host == "localhost" || host.ends_with(".localhost");
    let parts = id.strip_prefix("https://").and_then(|r| r.split_once('/'));
    match parts.filter(own) {
        Some((_, path)) => format!("{}/{path}", engine().endpoint()),
        None => id.to_string(),
    }
}

fn stamp(at: chrono::DateTime<chrono::Local>) -> String {
    at.format("%Y-%m-%d %H:%M:%S").to_string()
}

/// `14:03`, where the window is; of another day, with the day.
pub fn time_label(ms: u64) -> String {
    use chrono::{Local, TimeZone};
    let Some(at) = Local.timestamp_millis_opt(ms as i64).single() else {
        return String::new();
    };
    if at.date_naive() == Local::now().date_naive() {
        at.format("%H:%M").to_string()
    } else {
        at.format("%m-%d %H:%M").to_string()
    }
}

/// `14:03:07.123`, where the window is.
pub fn exact_time(ms: u64) -> String {
    use chrono::{Local, TimeZone};
    Local
        .timestamp_millis_opt(ms as i64)
        .single()
        .map(|at| at.format("%H:%M:%S%.3f").to_string())
        .unwrap_or_default()
}

/// What puts `lenslet` on PATH, inside the macOS app; none in a build run by
/// hand.
fn install_script() -> Option<PathBuf> {
    let script = std::env::current_exe()
        .ok()?
        .parent()?
        .parent()?
        .join("Resources/install-cli.sh");
    script.is_file().then_some(script)
}

fn install_command(ui: Ui) {
    let Some(script) = install_script() else {
        return;
    };
    ui.spawn(async move {
        let done = offload(move || {
            std::process::Command::new("/bin/sh")
                .arg(script)
                .stdin(std::process::Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        })
        .await;
        ui.say(if done == Some(true) {
            t(
                "Installed: run lenslet in any shell",
                "已安装：在任何终端里都能运行 lenslet",
            )
        } else {
            t("Not installed", "没有安装")
        });
    });
}

/// Run blocking file or JSON work off the UI thread.
async fn offload<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let _ = tx.send(work());
    });
    rx.await.ok()
}

#[derive(Clone, Copy)]
pub enum CopyAs {
    Cli,
    Curl,
    Boto3,
}

/// What the engine says went wrong, in the window's language.
fn engine_error(e: String) -> String {
    if lang().get_untracked() == Lang::En {
        return e;
    }
    let zh = match e.as_str() {
        "Lenslet is rebuilding the account; try again when it is done." => {
            "Lenslet 正在重建账户，完成后再试。"
        }
        "this command is still running" => "这条命令还在运行",
        "what this command did is no longer in the account" => "这条命令做的改动已不在账户里",
        "the session sent too much data to rewind; start a new account to rewind again" => {
            "这次会话发送的数据太多，无法回到之前；新建账户后才能再回到之前"
        }
        "the session sent too much data to keep the account; start a new account to save one" => {
            "这次会话发送的数据太多，无法保存账户；新建账户后才能保存"
        }
        "no such run" => "没有这次运行",
        "could not start a new engine" => "无法启动新的引擎",
        "the engine stopped" => "引擎已停止",
        "This file is not a saved Lenslet account." => "这个文件不是保存的 Lenslet 账户。",
        "This account was saved by a newer Lenslet." => "这个账户是用更新版本的 Lenslet 保存的。",
        _ => return e,
    };
    zh.to_string()
}

fn session_json(calls: &[Arc<Call>]) -> String {
    let entries: Vec<serde_json::Value> = calls
        .iter()
        .map(|c| {
            serde_json::json!({
                "time": c.at_ms,
                "service": c.service,
                "operation": c.operation,
                "method": c.method,
                "path": c.path,
                "status": c.status,
                "ms": c.ms,
                "target": c.target,
                "client": c.client,
                "attempt": c.attempt,
                "requestId": c.request_id,
                "error": c.failure.as_ref().map(|f| serde_json::json!({"code": f.code, "message": f.message})),
                "notEmulated": c.unsupported,
                "permissions": c.access.iter().map(|a| serde_json::json!({"action": a.action, "resource": a.resource})).collect::<Vec<_>>(),
                "request": {"headers": c.request.headers, "body": c.request.body},
                "response": {"headers": c.response.headers, "body": c.response.body},
            })
        })
        .collect();
    serde_json::to_string_pretty(&serde_json::json!({"lenslet": 1, "calls": entries}))
        .unwrap_or_default()
}

// -- The window ---------------------------------------------------------------------

/// The height of the bar at the top of the work, where the system's window
/// controls sit.
pub const BAR: f32 = 48.0;
/// What shows of the window's ground around the panes.
pub const GAP: f32 = 8.0;

#[component]
pub fn App() -> impl IntoElement {
    set_lang(chosen_lang().unwrap_or_else(system_lang));
    if let Some(colors) = part_colors() {
        nsh_core::element::set_tokens(colors);
    }
    let started = Engine::start(Engine::port_from_env());
    if let Ok(engine) = &started {
        let _ = ENGINE.set(engine.clone());
        let _ = KEEPING.set(engine.keep_account());
        // The last changes, kept as the window goes rather than seconds
        // after: quitting never loses what was just done.
        let engine = engine.clone();
        nsh_core::element::desktop::on_app_quit(move || {
            engine.flush_account();
            async {}
        });
    }
    let mut bar = TitleBarOptions::default();
    bar.style = TitleBarStyle::Hidden;
    bar.height = Some(px(BAR + 2.0 * GAP));
    let mut attributes = WindowAttributes::default();
    attributes.title_bar = Some(bar);
    // Room for the sidebar, the calls with their filters, the inspector and
    // the terminal: smaller, the calls had no room left.
    attributes.min_size = Some(Some(size(px(960.0), px(600.0))));
    if os() == Os::Windows {
        attributes.backdrop = Some(Backdrop::Sidebar);
    }
    // One window, the app: closing it quits Lenslet on every platform (the
    // account lives in memory, there is nothing to come back to). The
    // platform's own host window stays hidden.
    set_quit_mode(QuitMode::LastWindowClosed);
    app_window()
        .id("main")
        .title("Lenslet")
        .default_size(size(px(1320.0), px(840.0)))
        .restore_bounds(true)
        .attributes(attributes)
        .on_close_press(|_| {
            if let Some(engine) = ENGINE.get() {
                engine.flush_account();
            }
        })
        .content(move || match &started {
            Ok(_) => workbench(),
            Err(error) => cannot_start(error.clone()),
        })
}

fn cannot_start(error: String) -> AnyElement {
    view()
        .flex_1()
        .items_center()
        .justify_center()
        .gap(px(8.0))
        .bg(pane())
        .text_color(ink())
        .font_family(UI)
        .window_drag(true)
        .child(mark(56.0))
        .child(
            heading(move || {
                ts(
                    "Lenslet could not start its endpoint",
                    "Lenslet 无法启动本地端点",
                )
            })
            .pt(px(10.0)),
        )
        .child(
            words(move || {
                ts(
                    "Set LENSLET_PORT to a free port, or quit what uses this one.",
                    "把 LENSLET_PORT 设为一个空闲端口，或退出占用它的程序。",
                )
            })
            .text_color(ink2()),
        )
        .child(mono(error).text_color(ink3()).pt(px(6.0)).selectable(true))
        .into_element()
}

fn workbench() -> AnyElement {
    let ui = Ui::new();

    // Take the session when it changed: a pointer copy, not the bodies.
    {
        let version = std::cell::Cell::new(None::<u64>);
        let taken = std::cell::Cell::new(std::time::Instant::now());
        set_interval(Duration::from_millis(80), move || {
            // A large session is redrawn less often while calls stream in,
            // so the window keeps up with the hand rather than the calls.
            let calls = ui.snap.with_untracked(|s| s.calls.len());
            let pace = Duration::from_millis(80 + (calls as u64 / 40).min(420));
            if taken.get().elapsed() < pace {
                return;
            }
            // An account being rebuilt says how far it is.
            if let Some((done, total)) = engine().rebuild_progress() {
                ui.toast.set(Some(format!(
                    "{} {done} / {total}",
                    t("Rebuilding the account:", "正在重建账户：")
                )));
            }
            if let Some(next) = engine().snapshot_since(version.get()) {
                version.set(Some(next.version));
                taken.set(std::time::Instant::now());
                ui.snap.set(Rc::new(next));
            }
            // A failure that came after its run ended: told, not only counted.
            if let Some(&seq) = engine().late_failures().last() {
                ui.tell_late(seq);
            }
        });
    }
    // The calls of the page, as a tree of what caused what: only while they
    // are on show, and only when they changed (a resource count changing is
    // a new snapshot too).
    let listed = std::cell::Cell::new(None);
    effect(move || {
        if matches!(ui.page.get(), Page::Resource(..)) {
            return;
        }
        let run = ui.run();
        let key = ui.snap.with(|s| {
            // Only rebuild when calls/runs/overrides changed, not on background
            // resource inventory refreshes.
            (
                s.calls_version,
                s.calls.len(),
                s.calls.last().map(|c| c.seq),
                run,
            )
        });
        if listed.replace(Some(key)) == Some(key) {
            return;
        }
        ui.scope
            .set(Rc::new(ui.snap.with(|s| calls::tree(&s.calls, run))));
    });
    effect(move || {
        let query = ui.query.get().to_lowercase();
        let (filter, service, order) = (ui.filter.get(), ui.service.get(), ui.order.get());
        let rows = ui
            .scope
            .with(|all| calls::sifted(all, &query, filter, service.as_deref(), order));
        ui.visible.set(Rc::new(rows));
    });
    // A call selected on another run's page is not this page's.
    effect(move || {
        let Page::Run(id) = ui.page.get() else { return };
        let picked = ui.selected.get_untracked();
        let elsewhere = ui.snap.with_untracked(|s| {
            s.calls
                .iter()
                .rev()
                .find(|c| Some(c.seq) == picked)
                .is_some_and(|c| c.run != Some(id))
        });
        if elsewhere {
            ui.selected.set(None);
        }
    });
    // A command that starts shows its run, when the latest run or everything was on show.
    {
        let latest = std::cell::Cell::new(None::<u64>);
        effect(move || {
            let newest = ui.snap.with(|s| s.runs.last().map(|r| r.id));
            if newest != latest.get() {
                let following = match ui.page.get_untracked() {
                    Page::Activity => true,
                    Page::Run(id) => Some(id) == latest.get(),
                    Page::Resource(..) => false,
                };
                if following && let Some(id) = newest {
                    ui.open(Page::Run(id));
                }
                latest.set(newest);
            }
        });
    }
    // The Dock's badge counts the failed calls.
    effect(move || {
        let failed = ui.snap.with(|s| s.stats.all.failed);
        set_badge(failed as u32);
    });
    let rewindable = computed(move || match ui.page.get() {
        Page::Run(id) => ui.snap.with(|s| s.can_rewind(id)),
        _ => false,
    });
    effect(move || {
        // Follows the language and the views' state, so checks stay right.
        let _ = (
            rewindable.get(),
            lang().get(),
            ui.sidebar.get(),
            ui.inspector.get(),
            ui.terminal.get(),
            ui.filter.get(),
            ui.page.get(),
        );
        set_application_menu(menu(ui));
    });

    // What is beside the work: the call on show, or of a resource, what was
    // opened in it.
    let beside = move || {
        ui.inspector.get()
            && match ui.page.get() {
                Page::Resource(..) => {
                    ui.preview.with(|p| p.is_some()) || ui.selected.get().is_some()
                }
                _ => ui.preview.with(|p| p.is_some()) || ui.shown.get().is_some(),
            }
    };
    let work = card().flex_1().child(toolbar(ui)).child(
        nsh_base::h_resizable()
            .flex_1()
            .handle_class("w-px bg-border")
            .child(nsh_base::resizable_panel().child(page(ui)))
            .child(
                nsh_base::resizable_panel()
                    .size(px(336.0))
                    .size_range(px(260.0)..px(720.0))
                    .visible(beside)
                    .child(inspector::inspector(ui)),
            ),
    );
    let panes = view()
        .flex_1()
        .py(px(GAP))
        .pr(px(GAP))
        .pl(move || px(if ui.sidebar.get() { 0.0 } else { GAP }))
        .child(
            nsh_base::v_resizable()
                .flex_1()
                .gap(px(GAP))
                .handle_class("h-px bg-transparent")
                .child(nsh_base::resizable_panel().child(work))
                .child(
                    nsh_base::resizable_panel()
                        .size(px(212.0))
                        .size_range(px(110.0)..px(700.0))
                        .visible(move || ui.terminal.get())
                        .child(terminal::panel(ui)),
                ),
        );
    view()
        .flex_1()
        .bg(ground())
        .font_family(UI)
        .text_size(px(13.0))
        .text_color(ink())
        .child(
            nsh_base::h_resizable()
                .flex_1()
                .handle_class("w-px bg-transparent")
                .child(
                    nsh_base::resizable_panel()
                        .size(px(244.0))
                        .size_range(px(190.0)..px(380.0))
                        .visible(move || ui.sidebar.get())
                        .child(sidebar::sidebar(ui)),
                )
                .child(nsh_base::resizable_panel().child(panes)),
        )
        .child(toast(ui))
        .child(late(ui))
        .child(palette::palette(ui))
        .into_element()
}

/// The content area for the page: made anew for each run and resource, so
/// it opens at its top.
fn page(ui: Ui) -> AnyElement {
    #[derive(Clone, PartialEq)]
    enum Shows {
        Welcome,
        Calls(Option<u64>),
        Resource(ResourceId),
    }
    let shows = computed(move || match ui.page.get() {
        Page::Activity if ui.snap.with(|s| s.calls.is_empty() && s.runs.is_empty()) => {
            Shows::Welcome
        }
        Page::Activity => Shows::Calls(None),
        Page::Run(id) => Shows::Calls(Some(id)),
        Page::Resource(id) => Shows::Resource(id),
    });
    dynamic(move || match shows.get() {
        Shows::Welcome => pages::welcome(ui),
        Shows::Calls(_) => run::work(ui),
        Shows::Resource(..) => pages::resource(ui),
    })
    .into_element()
}

/// The bar at the top of the work: finding anything, and what shows.
fn toolbar(ui: Ui) -> impl IntoElement {
    let find = pressable(move || ui.palette.set(true))
        .gap(px(8.0))
        .h(px(30.0))
        .w(px(208.0))
        .px(px(9.0))
        .bg(sink())
        .child(icon_in(Icon::Search, 15.0, ink3))
        .child(
            words(|| ts("Search or do", "搜索或执行"))
                .flex_1()
                .text_color(ink3()),
        )
        .child(
            note(move || key_label(palette_key()))
                .text_size(px(11.0))
                .text_color(ink3()),
        );
    // nsh's TitleBar keeps the bar clear of the window's controls where it
    // meets them: past the rail it needs no room for them, alone at the
    // window's edge it steps aside.
    let bar = view()
        .flex_1()
        .flex_row()
        .items_center()
        .h(px(BAR))
        .pl(px(12.0))
        .pr(px(10.0))
        .gap(px(4.0))
        .child(tool_button(
            Icon::Sidebar,
            move || format!("{} ({})", t("Sidebar", "侧栏"), key_label(&sidebar_key())),
            move || ui.sidebar.get(),
            move || ui.sidebar.update(|v| *v = !*v),
        ))
        .child(view().flex_1())
        .child(view().window_drag(false).mr(px(4.0)).child(find))
        .child(tool_button(
            Icon::Terminal,
            move || format!("{} ({})", t("Terminal", "终端"), key_label("ctrl+`")),
            move || ui.terminal.get(),
            move || ui.terminal.update(|v| *v = !*v),
        ))
        .child(tool_button(
            Icon::Inspector,
            move || format!("{} ({})", t("Details", "详情"), key_label(inspector_key())),
            move || ui.inspector.get(),
            move || ui.inspector.update(|v| *v = !*v),
        ))
        .child(when(
            move || os() != Os::MacOs,
            move || {
                tool_button(
                    Icon::More,
                    || ts("Menu", "菜单"),
                    || false,
                    move || drop(popup_menu(menu(ui))),
                )
            },
        ));
    // The controls are centered in the window's bar, which this one, within
    // the pane, is the middle of.
    nsh_base::title_bar().min_h(px(BAR)).child(bar)
}

/// A failure that came after its run ended, with a way to it.
fn late(ui: Ui) -> impl IntoElement {
    view()
        .absolute()
        .bottom(px(24.0))
        .right(px(24.0))
        .child(when(
            move || ui.late.with(|l| l.is_some()),
            move || {
                appear(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(10.0))
                        .pl(px(14.0))
                        .pr(px(9.0))
                        .py(px(8.0))
                        .rounded(card_radius())
                        .bg(lift())
                        .border_1()
                        .border_color(line2())
                        .shadow_lg()
                        .child(view().w(px(8.0)).h(px(8.0)).rounded(px(4.0)).bg(red()))
                        .child(words(move || {
                            ui.late
                                .with(|l| l.as_ref().map(|l| l.1.clone()).unwrap_or_default())
                        }))
                        .child(push_button(
                            || ts("Show", "查看"),
                            move || {
                                if let Some((seq, _)) = ui.late.get_untracked() {
                                    ui.late.set(None);
                                    ui.show_call(seq);
                                }
                            },
                        )),
                )
            },
        ))
}

fn toast(ui: Ui) -> impl IntoElement {
    view()
        .absolute()
        .bottom(px(24.0))
        .left(px(0.0))
        .right(px(0.0))
        .items_center()
        .pointer_events(PointerEvents::None)
        .child(when(
            move || ui.toast.with(|t| t.is_some()),
            move || {
                appear(
                    view()
                        .px(px(14.0))
                        .py(px(8.0))
                        .rounded(card_radius())
                        .bg(AdaptiveColor::rgb(0x23232a, 0xf1f1f4))
                        .shadow_lg()
                        .child(
                            words(move || ui.toast.get().unwrap_or_default())
                                .text_color(AdaptiveColor::rgb(0xffffff, 0x17171c)),
                        ),
                )
            },
        ))
}

// -- Menus and shortcuts --------------------------------------------------------------------

fn sidebar_key() -> String {
    if os() == Os::MacOs {
        "ctrl+cmd+s".into()
    } else {
        // Not Ctrl+Alt: on Windows it is AltGr, which types letters.
        "ctrl+shift+b".into()
    }
}

/// Finding anything. Off macOS Ctrl+K is the shell's.
fn palette_key() -> &'static str {
    if os() == Os::MacOs {
        "cmd+k"
    } else {
        "ctrl+shift+p"
    }
}

fn inspector_key() -> &'static str {
    if os() == Os::MacOs {
        "cmd+alt+i"
    } else {
        "ctrl+shift+i"
    }
}

/// The application's menus: the menu bar on macOS, the main menu (☰)
/// elsewhere. Each command is here with its shortcut.
fn menu(ui: Ui) -> Vec<MenuItem> {
    let mac = os() == Os::MacOs;
    // Off macOS the shortcuts use Ctrl, which the terminal's shell needs
    // (Ctrl+R searches history, Ctrl+K cuts, Ctrl+Shift+C copies): there
    // they take Ctrl+Shift, or none.
    let key = |item: MenuItem, on_mac: &str, elsewhere: Option<&str>| match (mac, elsewhere) {
        (true, _) => item.shortcut(on_mac),
        (false, Some(k)) => item.shortcut(k),
        (false, None) => item,
    };
    let check = |label: &'static str, label_zh: &'static str, on: bool| {
        MenuItem::new(t(label, label_zh)).checked(on)
    };
    let mut menus = Vec::new();
    if mac {
        menus.push(MenuItem::submenu(
            "Lenslet",
            [
                MenuItem::role(MenuRole::About),
                MenuItem::separator(),
                MenuItem::new(t("Install the “lenslet” Command…", "安装 lenslet 命令…"))
                    .disabled(install_script().is_none())
                    .on_select(move || install_command(ui)),
                MenuItem::separator(),
                MenuItem::role(MenuRole::Hide),
                MenuItem::role(MenuRole::HideOthers),
                MenuItem::role(MenuRole::ShowAll),
                MenuItem::separator(),
                MenuItem::role(MenuRole::Quit),
            ],
        ));
    }
    let mut file = vec![
        key(
            MenuItem::new(t("Open Account…", "打开账户…")),
            "cmd+o",
            Some("ctrl+shift+o"),
        )
        .on_select(move || ui.open_account()),
        MenuItem::new(t("Open Last Account", "打开上次的账户"))
            .disabled(last_account().is_none())
            .on_select(move || ui.open_last_account()),
        key(
            MenuItem::new(t("Save Account…", "保存账户…")),
            "cmd+s",
            Some("ctrl+shift+s"),
        )
        .on_select(move || ui.save_account()),
        MenuItem::separator(),
        key(
            MenuItem::new(t("Export Session…", "导出会话…")),
            "cmd+e",
            Some("ctrl+shift+e"),
        )
        .on_select(move || ui.export_session()),
        key(
            MenuItem::new(t("Save IAM Policy…", "保存 IAM 策略…")),
            "cmd+shift+s",
            None,
        )
        .on_select(move || ui.save_policy()),
        MenuItem::separator(),
        key(
            MenuItem::new(t("Copy Environment", "复制环境变量")),
            "cmd+shift+e",
            None,
        )
        .on_select(move || ui.copy_env()),
        MenuItem::separator(),
        MenuItem::role(MenuRole::Close),
    ];
    if !mac {
        file.push(MenuItem::role(MenuRole::Quit));
    }
    menus.push(MenuItem::submenu(t("File", "文件"), file));
    menus.push(MenuItem::submenu(
        t("Edit", "编辑"),
        [
            MenuItem::role(MenuRole::Undo),
            MenuItem::role(MenuRole::Redo),
            MenuItem::separator(),
            MenuItem::role(MenuRole::Cut),
            MenuItem::role(MenuRole::Copy),
            MenuItem::role(MenuRole::Paste),
            MenuItem::role(MenuRole::SelectAll),
            MenuItem::separator(),
            key(
                MenuItem::new(t("Search or Do…", "搜索或执行…")),
                "cmd+k",
                Some("ctrl+shift+p"),
            )
            .on_select(move || ui.palette.update(|v| *v = !*v)),
            key(
                MenuItem::new(t("Filter Calls", "筛选调用")),
                "cmd+f",
                Some("ctrl+shift+f"),
            )
            .on_select(move || {
                ui.show_calls();
                ui.focus_search.update(|n| *n += 1);
            }),
            MenuItem::separator(),
            key(
                MenuItem::new(t("Copy as AWS CLI", "复制为 AWS CLI")),
                "cmd+shift+c",
                None,
            )
            .on_select(move || ui.copy_call_as(CopyAs::Cli)),
            key(
                MenuItem::new(t("Copy as curl", "复制为 curl")),
                "cmd+alt+c",
                None,
            )
            .on_select(move || ui.copy_call_as(CopyAs::Curl)),
            MenuItem::new(t("Copy as boto3", "复制为 boto3"))
                .on_select(move || ui.copy_call_as(CopyAs::Boto3)),
        ],
    ));
    let filter = ui.filter.get_untracked();
    menus.push(MenuItem::submenu(
        t("View", "显示"),
        [
            MenuItem::new(t("All Activity", "全部活动"))
                .shortcut("mod+1")
                .on_select(move || ui.open(Page::Activity)),
            MenuItem::new(t("Latest Run", "最近一次运行"))
                .shortcut("mod+2")
                .on_select(move || {
                    if let Some(id) = ui.snap.with_untracked(|s| s.runs.last().map(|r| r.id)) {
                        ui.open(Page::Run(id));
                    }
                }),
            MenuItem::separator(),
            check("All Calls", "全部调用", filter == Filter::All).on_select(move || {
                ui.show_calls();
                ui.filter.set(Filter::All);
            }),
            key(
                check("Failed Calls", "失败的调用", filter == Filter::Failed),
                "cmd+shift+f",
                None,
            )
            .on_select(move || {
                ui.show_calls();
                ui.filter.set(Filter::Failed);
            }),
            check(
                "Not Emulated",
                "未模拟的调用",
                filter == Filter::NotEmulated,
            )
            .on_select(move || {
                ui.show_calls();
                ui.filter.set(Filter::NotEmulated);
            }),
            check("Retried Calls", "重试过的调用", filter == Filter::Retried).on_select(
                move || {
                    ui.show_calls();
                    ui.filter.set(Filter::Retried);
                },
            ),
            MenuItem::separator(),
            MenuItem::new(t("Next Failure", "下一个失败"))
                .shortcut("f8")
                .on_select(move || ui.next_failure(false)),
            MenuItem::new(t("Previous Failure", "上一个失败"))
                .shortcut("shift+f8")
                .on_select(move || ui.next_failure(true)),
            MenuItem::separator(),
            check("Sidebar", "侧栏", ui.sidebar.get_untracked())
                .shortcut(&sidebar_key())
                .on_select(move || ui.sidebar.update(|v| *v = !*v)),
            check("Details", "详情", ui.inspector.get_untracked())
                .shortcut(inspector_key())
                .on_select(move || ui.inspector.update(|v| *v = !*v)),
            check("Terminal", "终端", ui.terminal.get_untracked())
                .shortcut("ctrl+`")
                .on_select(move || ui.terminal.update(|v| *v = !*v)),
            MenuItem::separator(),
            MenuItem::submenu(
                t("Language", "语言"),
                [
                    MenuItem::new("English")
                        .checked(lang().get_untracked() == Lang::En)
                        .on_select(|| choose_lang(Lang::En)),
                    MenuItem::new("中文")
                        .checked(lang().get_untracked() == Lang::Zh)
                        .on_select(|| choose_lang(Lang::Zh)),
                ],
            ),
        ],
    ));
    menus.push(MenuItem::submenu(
        t("Account", "账户"),
        [
            key(
                MenuItem::new(t("Clear Calls", "清空调用")),
                "cmd+shift+k",
                Some("ctrl+shift+k"),
            )
            .on_select(move || ui.clear()),
            key(
                MenuItem::new(t("Refresh Resources", "刷新资源")),
                "cmd+r",
                Some("ctrl+shift+r"),
            )
            .on_select(|| engine().refresh()),
            MenuItem::new(t("Rewind to Before This Run", "回到这次运行之前"))
                .disabled(!match ui.page.get_untracked() {
                    Page::Run(id) => ui.snap.with_untracked(|s| s.can_rewind(id)),
                    _ => false,
                })
                .on_select(move || {
                    if let Page::Run(id) = ui.page.get_untracked() {
                        ui.rewind(id, false);
                    }
                }),
            MenuItem::new(t("Rewind and Run Again", "回到运行之前并再运行"))
                .disabled(!match ui.page.get_untracked() {
                    Page::Run(id) => ui.snap.with_untracked(|s| s.can_rewind(id)),
                    _ => false,
                })
                .on_select(move || {
                    if let Page::Run(id) = ui.page.get_untracked() {
                        ui.rewind(id, true);
                    }
                }),
            MenuItem::separator(),
            MenuItem::new(t("New Empty Account…", "新建空账户…"))
                .shortcut("mod+shift+n")
                .on_select(move || ui.new_account()),
        ],
    ));
    if mac {
        menus.push(MenuItem::submenu(
            t("Window", "窗口"),
            [
                MenuItem::role(MenuRole::Minimize),
                MenuItem::role(MenuRole::Zoom),
                MenuItem::role(MenuRole::ToggleFullScreen),
                MenuItem::separator(),
                MenuItem::role(MenuRole::Close),
            ],
        ));
    }
    menus.push(MenuItem::submenu(
        t("Help", "帮助"),
        [
            MenuItem::new(t("Lenslet on GitHub", "Lenslet 的 GitHub 主页"))
                .on_select(|| drop(open_url("https://github.com/hxddh/lenslet"))),
        ],
    ));
    menus
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_read_as_people_say_them() {
        for (name, value, right) in [
            ("MessageRetentionPeriod", "345600", "4 days"),
            ("MessageRetentionPeriod", "86400", "1 day"),
            ("VisibilityTimeout", "30", "30 s"),
            ("VisibilityTimeout", "43200", "12 h"),
            ("Timeout", "900", "15 min"),
            ("Timeout", "90", "90 s"),
            ("Retention", "24", "1 day"),
            ("MaximumMessageSize", "1048576", "1 MB"),
            ("Memory", "128", "128 MB"),
            ("Billing", "PAY_PER_REQUEST", "On demand"),
            ("Status", "ACTIVE", "Active"),
            ("State", "INSUFFICIENT_DATA", "INSUFFICIENT_DATA"),
            ("SqsManagedSseEnabled", "true", "Yes"),
            (
                "RedrivePolicy",
                r#"{"deadLetterTargetArn":"arn:aws:sqs:us-east-1:000000000000:jobs-dlq","maxReceiveCount":"3"}"#,
                "To jobs-dlq after 3 receives",
            ),
            // A function's own variables are as your code set them.
            ("$TIMEOUT", "345600", "345600"),
            ("$FLAG", "true", "true"),
        ] {
            assert_eq!(field_said(name, value, false), right, "{name}");
        }
        assert_eq!(field_said("MessageRetentionPeriod", "345600", true), "4 天");
    }

    #[test]
    fn times_read_as_times_and_the_rest_as_it_came() {
        // Whichever zone this runs in, the same instant reads the same.
        let at = legible("2026-12-23T06:26:46.353+0000");
        assert_eq!(at.len(), "2026-12-23 06:26:46".len(), "{at}");
        assert_eq!(at, legible("2026-12-23T06:26:46Z"));
        assert_eq!(at, field_said("CreatedTimestamp", "1798007206", false));
        for plain in [
            "",
            "345600",
            "2026-12-23Tnot a time at all",
            "日期日期日期日期日期",
        ] {
            assert_eq!(legible(plain), plain);
            assert_eq!(field_said("Description", plain, false), plain);
        }
    }
}
