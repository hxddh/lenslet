//! The window. One structure on every platform, drawn the platform's way:
//! a full-height sidebar (the session's views and every resource), a toolbar
//! over the content, the content (overview, calls, permissions, or one
//! resource), an inspector for the selected call, and a terminal at the
//! bottom that is already pointed at Lenslet. Every action is in the menu
//! bar (macOS) or the main menu (☰ elsewhere), with its shortcut, and on the
//! context menu of what it acts on.

mod calls;
mod charts;
mod health;
mod inspector;
mod pages;
mod sidebar;
pub mod style;
mod summary;
mod terminal;
mod timeline;

use std::{
    rc::Rc,
    sync::{Arc, OnceLock},
    time::Duration,
};

use nsh_base::DataTableSort;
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
    session::{Call, Snapshot},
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
        "Timeout (s)" => "超时（秒）",
        "Memory (MB)" => "内存（MB）",
        "Environment" => "环境变量",
        "Description" => "描述",
        "Users" => "用户数",
        "User" => "用户",
        "Pool" => "用户池",
        "Stream" => "流",
        "Open shards" => "开放分片",
        "Retention (hours)" => "保留（小时）",
        "Reads (last hour)" => "读取（近一小时）",
        "Writes (last hour)" => "写入（近一小时）",
        "Billing" => "计费",
        "KMS key" => "KMS 密钥",
        "Usage" => "用途",
        "Enabled" => "已启用",
        "Metric" => "指标",
        "Namespace" => "命名空间",
        "Statistic" => "统计",
        "Period (s)" => "周期（秒）",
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
    Resource(&'static str, String),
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

/// The inspector's tabs.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Tab {
    #[default]
    Summary,
    Request,
    Response,
    Access,
}

/// The window's state: signals, so every part reads what it shows.
#[derive(Clone, Copy)]
pub struct Ui {
    pub snap: Signal<Rc<Snapshot>>,
    pub page: Signal<Page>,
    /// The selected call, by sequence number.
    pub selected: Signal<Option<usize>>,
    pub query: Signal<String>,
    pub filter: Signal<Filter>,
    /// The calls as a timeline rather than a list.
    pub timeline: Signal<bool>,
    pub service: Signal<Option<String>>,
    pub sort: Signal<Option<DataTableSort>>,
    /// The calls the list shows, filtered and sorted.
    pub visible: Signal<Rc<Vec<calls::Row>>>,
    pub sidebar: Signal<bool>,
    pub inspector: Signal<bool>,
    pub terminal: Signal<bool>,
    pub tab: Signal<Tab>,
    pub toast: Signal<Option<String>>,
    /// A call found failed after its run ended, and what to say of it.
    pub late: Signal<Option<(usize, String)>>,
    lates: Signal<u64>,
    /// Bumped to ask the search field for the focus.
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
pub fn last_account() -> Option<&'static (std::path::PathBuf, std::time::SystemTime)> {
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
        Ui {
            snap: signal_with(Rc::new(Snapshot::default()), SignalEquals::Never),
            page: signal(Page::Activity),
            selected: signal(None),
            query: signal(String::new()),
            filter: signal(Filter::All),
            timeline: signal(false),
            service: signal(None),
            sort: signal(None),
            visible: signal_with(Rc::new(Vec::new()), SignalEquals::Never),
            sidebar: signal(true),
            inspector: signal(true),
            terminal: signal(true),
            tab: signal(Tab::Summary),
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

    /// The selected call.
    pub fn call(&self) -> Option<Arc<Call>> {
        let seq = self.selected.get()?;
        self.snap
            .with(|s| s.calls.iter().rev().find(|c| c.seq == seq).cloned())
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
            self.page.set(page);
        }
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
        self.selected.set(Some(seq));
        self.inspector.set(true);
    }

    /// Select the next failed call in the list after the one selected (the
    /// one before it, `back`), around from the end.
    pub fn next_failure(&self, back: bool) {
        // On a resource's page, the failed calls that touched it; else the
        // failed calls the list shows.
        let failed: Vec<usize> = match self.page.get_untracked() {
            Page::Resource(service, name) => self.snap.with_untracked(|s| {
                s.calls
                    .iter()
                    .rev()
                    .filter(|c| c.failed() && !c.unsupported && c.touches(service, &name))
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
            .selected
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

    /// Show the calls (of the run on show, else of everything).
    pub fn show_calls(&self) {
        if let Page::Resource(..) = self.page.get_untracked() {
            self.page.set(Page::Activity);
        }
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
        // The services listed start over too.
        self.service.set(None);
        // Only the run still going stays.
        if let Page::Run(id) = self.page.get_untracked()
            && !engine().snapshot().runs.iter().any(|r| r.id == id)
        {
            self.page.set(Page::Activity);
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
                    ui.page.set(Page::Activity);
                }
                ui.hold(ts("Starting a new account…", "正在新建账户…"));
                match engine().fresh().await {
                    Ok(()) => ui.say(t("A new, empty account", "已换成全新的空账户")),
                    Err(e) => ui.say(engine_error(e)),
                }
            }
        });
    }

    /// Put the account back as it was before the run `id`, once the user
    /// confirms; `again`, then run its command again: the loop after a fix.
    pub fn rewind(&self, id: u64, again: bool) {
        let ui = *self;
        let command = self.snap.with_untracked(|s| {
            s.runs
                .iter()
                .find(|r| r.id == id)
                .map(|r| r.command.clone())
        });
        let Some(command) = command else { return };
        let answer = nsh_base::alert_dialog()
            .title(match (lang().get_untracked(), again) {
                (Lang::Zh, false) => format!("回到“{command}”运行之前？"),
                (Lang::En, false) => format!("Rewind to before “{command}”?"),
                (Lang::Zh, true) => format!("回到“{command}”运行之前，再运行一次？"),
                (Lang::En, true) => format!("Rewind to before “{command}” and run it again?"),
            })
            .description(t(
                "The account goes back to how it was when this command started: what it and later commands created, changed or deleted is undone. The calls stay in the list.",
                "账户会回到这条命令开始时的样子：它和之后的命令所做的创建、修改、删除都会撤销。调用记录保留。",
            ))
            .cancel("cancel", t("Cancel", "取消"))
            .destructive(
                "rewind",
                if again {
                    t("Rewind and Run", "回到之前并运行")
                } else {
                    t("Rewind", "回到之前")
                },
            )
            .close_on_escape(true)
            .show();
        ui.spawn(async move {
            if answer.await.ok().and_then(|r| r.action).as_deref() != Some("rewind") {
                return;
            }
            ui.hold(ts("Rewinding…", "正在回到之前…"));
            let rewound = engine().rewind(id).await;
            if again && rewound.is_ok() {
                ui.terminal.set(true);
                ui.run.set(Some(command));
            }
            match rewound {
                Ok(r) if r.failed == 0 => ui.say(format!(
                    "{} {} {}",
                    t("Rewound: replayed", "已回到之前：重放了"),
                    r.sent,
                    t("calls", "次调用")
                )),
                Ok(r) => ui.say(format!(
                    "{} {} {}, {} {}",
                    t("Rewound: replayed", "已回到之前：重放了"),
                    r.sent,
                    t("calls", "次调用"),
                    r.failed,
                    t("failed", "次失败")
                )),
                Err(e) => ui.say(engine_error(e)),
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

    pub fn save_policy(&self) {
        let ui = *self;
        let policy = self.policy();
        ui.spawn(async move {
            let dialog = nsh_core::file_dialog::SaveDialog::new()
                .file_name("lenslet-policy.json")
                .button_label(t("Save", "保存"));
            if let Ok(Some(path)) = pick_save_path(dialog).await {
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
            let dialog = nsh_core::file_dialog::SaveDialog::new()
                .file_name("account.lenslet.json")
                .filter(nsh_core::file_dialog::FileFilter::new(
                    t("Lenslet account", "Lenslet 账户"),
                    ["json"],
                ))
                .button_label(t("Save", "保存"));
            if let Ok(Some(path)) = pick_save_path(dialog).await {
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
            let dialog = nsh_core::file_dialog::OpenDialog::files()
                .filter(nsh_core::file_dialog::FileFilter::new(
                    t("Lenslet account", "Lenslet 账户"),
                    ["json"],
                ))
                .button_label(t("Open", "打开"));
            let Ok(Some(paths)) = pick_paths(dialog).await else {
                return;
            };
            if let Some(path) = paths.into_iter().next() {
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

    async fn open_account_file(&self, path: std::path::PathBuf) {
        let ui = *self;
        ui.hold(ts("Opening the account…", "正在打开账户…"));
        let read = offload(move || std::fs::read_to_string(&path)).await;
        let text = match read {
            Some(Ok(text)) => text,
            Some(Err(e)) => return ui.say(e.to_string()),
            None => return ui.say(t("Could not read the file", "无法读取文件")),
        };
        if let Page::Resource(..) = ui.page.get_untracked() {
            ui.page.set(Page::Activity);
        }
        match engine().open_account(text).await {
            Ok(r) if r.failed == 0 => ui.say(format!(
                "{} {} {}",
                t("Opened the account: replayed", "已打开账户：重放了"),
                r.sent,
                t("calls", "次调用")
            )),
            Ok(r) => ui.say(format!(
                "{} {} {}, {} {}",
                t("Opened the account: replayed", "已打开账户：重放了"),
                r.sent,
                t("calls", "次调用"),
                r.failed,
                t("failed", "次失败")
            )),
            Err(e) => ui.say(engine_error(e)),
        }
    }

    pub fn export_session(&self) {
        let ui = *self;
        let calls = self.snap.with_untracked(|s| s.calls.clone());
        ui.spawn(async move {
            let dialog = nsh_core::file_dialog::SaveDialog::new()
                .file_name("lenslet-session.json")
                .button_label(t("Export", "导出"));
            if let Ok(Some(path)) = pick_save_path(dialog).await {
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

/// The height of the window's top bar, where the system's controls sit.
pub fn bar_height() -> Points {
    match os() {
        Os::MacOs => px(52.0),
        Os::Windows => px(40.0),
        _ => px(46.0),
    }
}

#[component]
pub fn App() -> impl IntoElement {
    set_lang(system_lang());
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
    bar.height = Some(bar_height());
    let mut attributes = WindowAttributes::default();
    attributes.title_bar = Some(bar);
    // Room for the sidebar, the calls with their filters, the inspector and
    // the terminal: smaller, the calls had no room left.
    attributes.min_size = Some(Some(size(px(960.0), px(600.0))));
    if matches!(os(), Os::MacOs | Os::Windows) {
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
        // Linux restores the frame it saved as the content's size, so the
        // window came back a few points smaller at each launch: there it
        // opens at its default size.
        .restore_bounds(os() != Os::Linux)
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
        .text_color(label_text())
        .items_center()
        .justify_center()
        .gap(px(10.0))
        .bg(content_bg())
        .window_drag(true)
        .child(icon_colored(Icon::Warning, 40.0, orange()))
        .child(
            text(move || {
                ts(
                    "Lenslet could not start its endpoint",
                    "Lenslet 无法启动本地端点",
                )
            })
            .text_size(px(17.0))
            .font_weight(FontWeight::SEMIBOLD),
        )
        .child(
            text(error.clone())
                .font_family(MONO)
                .text_size(small())
                .text_color(secondary_text()),
        )
        .child(
            text(move || {
                ts(
                    "Set LENSLET_PORT to a free port, or quit what uses this one.",
                    "把 LENSLET_PORT 设为一个空闲端口，或退出占用它的程序。",
                )
            })
            .text_size(body())
            .text_color(secondary_text()),
        )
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
    // The list: the calls of the run on show that pass the filters, as a
    // tree of what caused what, or flat in the chosen order.
    // Only while the calls are on show, and only when they or the filters
    // changed (a resource count changing is a new snapshot too).
    let listed = std::rc::Rc::new(std::cell::RefCell::new(None));
    effect(move || {
        if matches!(ui.page.get(), Page::Resource(..)) {
            return;
        }
        let query = ui.query.get().to_lowercase();
        let filter = ui.filter.get();
        let service = ui.service.get();
        let sort = ui.sort.get();
        let run = ui.run();
        // The session's version too: a call found failed later (a function
        // a notification invoked) changes in place, and the list shows it.
        let key = ui.snap.with(|s| {
            (
                s.version,
                s.calls.len(),
                s.calls.first().map(|c| c.seq),
                s.calls.last().map(|c| c.seq),
                query.clone(),
                filter,
                service.clone(),
                sort.clone(),
                run,
            )
        });
        if listed.borrow().as_ref() == Some(&key) {
            return;
        }
        *listed.borrow_mut() = Some(key);
        let rows = ui.snap.with(|s| {
            calls::rows(
                &s.calls,
                run,
                &query,
                filter,
                service.as_deref(),
                sort.as_ref(),
            )
        });
        ui.visible.set(Rc::new(rows));
    });
    // A call selected on another run's page is not this page's.
    effect(move || {
        let Page::Run(id) = ui.page.get() else { return };
        if let Some(call) = untracked(|| ui.call())
            && call.run != Some(id)
        {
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
                    ui.page.set(Page::Run(id));
                    ui.selected.set(None);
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

    let sidebar_column = sidebar::sidebar(ui);
    let content_column = view()
        .flex_1()
        .bg(content_bg())
        .child(toolbar(ui))
        .child(hairline())
        .child(
            nsh_base::v_resizable()
                .flex_1()
                .handle_class("h-px bg-border")
                .child(
                    nsh_base::resizable_panel().child(
                        nsh_base::h_resizable()
                            .handle_class("w-px bg-border")
                            .child(nsh_base::resizable_panel().child(page(ui)))
                            .child(
                                nsh_base::resizable_panel()
                                    .size(px(360.0))
                                    .size_range(px(280.0)..px(720.0))
                                    .visible(move || {
                                        ui.inspector.get()
                                            && !matches!(ui.page.get(), Page::Resource(..))
                                    })
                                    .child(inspector::inspector(ui)),
                            ),
                    ),
                )
                .child(
                    nsh_base::resizable_panel()
                        .size(px(250.0))
                        .size_range(px(120.0)..px(700.0))
                        .visible(move || ui.terminal.get())
                        .child(terminal::panel(ui)),
                ),
        );

    view()
        .flex_1()
        .font_family(UI)
        .text_size(body())
        .text_color(label_text())
        .child(
            nsh_base::h_resizable()
                .flex_1()
                .handle_class("w-px bg-border")
                .child(
                    nsh_base::resizable_panel()
                        .size(px(230.0))
                        .size_range(px(180.0)..px(360.0))
                        .visible(move || ui.sidebar.get())
                        .child(sidebar_column),
                )
                .child(nsh_base::resizable_panel().child(content_column)),
        )
        .child(toast(ui))
        .child(late(ui))
        .into_element()
}

/// The content area for the page.
fn page(ui: Ui) -> AnyElement {
    let kind = computed(move || match ui.page.get() {
        Page::Activity if ui.snap.with(|s| s.calls.is_empty() && s.runs.is_empty()) => 0,
        Page::Activity | Page::Run(_) => 1,
        Page::Resource(..) => 2,
    });
    dynamic(move || match kind.get() {
        0 => pages::welcome(ui),
        1 => calls::calls(ui),
        _ => pages::resource(ui),
    })
}

/// The bar over the content: what it shows, and the actions on it.
fn toolbar(ui: Ui) -> impl IntoElement {
    let title = move || match ui.page.get() {
        Page::Activity => ts("All Activity", "全部活动"),
        Page::Run(id) => ui.snap.with(|s| {
            s.runs
                .iter()
                .find(|r| r.id == id)
                .map(|r| r.command.clone())
                .unwrap_or_default()
        }),
        Page::Resource(_, name) => name,
    };
    let subtitle = move || match ui.page.get() {
        Page::Activity | Page::Run(_) => {
            let shown = ui.visible.with(|v| v.len());
            format!("{shown} {}", t("calls", "次调用"))
        }
        Page::Resource(service, _) => sidebar::service_title(service),
    };
    // nsh's TitleBar keeps the bar clear of the window's controls where it
    // meets them: past the sidebar it needs no room for them, alone at the
    // window's edge it steps aside.
    let bar = view()
        .flex_1()
        .flex_row()
        .items_center()
        .h(bar_height())
        .px(px(10.0))
        .gap(px(6.0))
        .child(when(
            move || !ui.sidebar.get(),
            move || {
                tool_button(
                    Icon::Sidebar,
                    move || {
                        format!(
                            "{} ({})",
                            t("Show Sidebar", "显示侧栏"),
                            key_label(&sidebar_key())
                        )
                    },
                    || false,
                    move || ui.sidebar.set(true),
                )
            },
        ))
        // A long command line is cut short, never the buttons.
        .child(
            view()
                .flex_1()
                .px(px(4.0))
                .child(
                    text(title)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(body())
                        .truncate(),
                )
                .child(
                    text(subtitle)
                        .text_size(small())
                        .text_color(secondary_text())
                        .truncate(),
                ),
        )
        .child(view().flex_shrink_0().child(search_field(ui)))
        .child(tool_button(
            Icon::Clear,
            move || {
                format!(
                    "{} ({})",
                    t("Clear Calls", "清空调用"),
                    key_label(if os() == Os::MacOs {
                        "cmd+k"
                    } else {
                        "ctrl+shift+k"
                    })
                )
            },
            || false,
            move || ui.clear(),
        ))
        .child(tool_button(
            Icon::NewAccount,
            move || {
                format!(
                    "{} ({})",
                    t("New Empty Account…", "新建空账户…"),
                    key_label("mod+shift+n")
                )
            },
            || false,
            move || ui.new_account(),
        ))
        .child(tool_button(
            Icon::Terminal,
            move || format!("{} ({})", t("Terminal", "终端"), key_label("ctrl+`")),
            move || ui.terminal.get(),
            move || ui.terminal.update(|v| *v = !*v),
        ))
        .child(when(
            move || !matches!(ui.page.get(), Page::Resource(..)),
            move || {
                tool_button(
                    Icon::Inspector,
                    move || {
                        format!(
                            "{} ({})",
                            t("Inspector", "检查器"),
                            key_label(inspector_key())
                        )
                    },
                    move || ui.inspector.get(),
                    move || ui.inspector.update(|v| *v = !*v),
                )
            },
        ))
        .child(when(
            move || os() != Os::MacOs,
            move || {
                nsh_base::button()
                    .on_press(move || drop(popup_menu(menu(ui))))
                    .w(px(30.0))
                    .h(px(26.0))
                    .items_center()
                    .justify_center()
                    .rounded(radius())
                    .hover(|s| s.bg(hover_bg()))
                    .child(icon(Icon::Menu, 17.0))
            },
        ));
    view()
        .bg(chrome_bg())
        .child(nsh_base::title_bar().child(bar))
}

fn search_field(ui: Ui) -> impl IntoElement {
    let field = element_ref();
    effect(move || {
        if ui.focus_search.get() > 0 {
            field.focus();
        }
    });
    view()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .w(px(240.0))
        .h(px(26.0))
        .px(px(8.0))
        .rounded(radius())
        .bg(fill_bg())
        .window_drag(false)
        .child(icon(Icon::Search, 14.0))
        .child(
            nsh_base::input()
                .element_ref(&field)
                .flex_1()
                .text_size(body())
                .value(move || ui.query.get())
                .on_change(move |v: &str| {
                    ui.query.set(v.to_owned());
                    if !v.is_empty() {
                        ui.show_calls();
                    }
                })
                .on_key_press(move |k: &str| {
                    if k == "Escape" {
                        ui.query.set(String::new());
                    }
                })
                .placeholder(move || ts("Search calls", "搜索调用"))
                .return_key_type(ReturnKeyType::Search),
        )
}

/// A failure that came after its run ended, with a way to it.
fn late(ui: Ui) -> impl IntoElement {
    view()
        .absolute()
        .bottom(px(28.0))
        .right(px(20.0))
        .child(when(
            move || ui.late.with(|l| l.is_some()),
            move || {
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .px(px(12.0))
                    .py(px(8.0))
                    .rounded(px(9.0))
                    .bg(red().opacity(0.12))
                    .child(icon_colored(Icon::Warning, 14.0, red()))
                    .child(
                        text(move || {
                            ui.late
                                .with(|l| l.as_ref().map(|l| l.1.clone()).unwrap_or_default())
                        })
                        .text_size(body())
                        .text_color(red()),
                    )
                    .child(push_button(
                        || ts("Show", "查看"),
                        move || {
                            if let Some((seq, _)) = ui.late.get_untracked() {
                                ui.late.set(None);
                                ui.show_call(seq);
                            }
                        },
                    ))
            },
        ))
}

fn toast(ui: Ui) -> impl IntoElement {
    view()
        .absolute()
        .bottom(px(28.0))
        .left(px(0.0))
        .right(px(0.0))
        .items_center()
        .pointer_events(PointerEvents::None)
        .child(when(
            move || ui.toast.get().is_some(),
            move || {
                text(move || ui.toast.get().unwrap_or_default())
                    .px(px(14.0))
                    .py(px(7.0))
                    .rounded(px(9.0))
                    .bg(AdaptiveColor::rgb(0x1c1c1e, 0xf2f2f7).opacity(0.92))
                    .text_color(AdaptiveColor::rgb(0xffffff, 0x1c1c1e))
                    .text_size(body())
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
                MenuItem::new(t("Find", "查找")),
                "cmd+f",
                Some("ctrl+shift+f"),
            )
            .on_select(move || {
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
                .on_select(move || ui.page.set(Page::Activity)),
            MenuItem::new(t("Latest Run", "最近一次运行"))
                .shortcut("mod+2")
                .on_select(move || {
                    if let Some(id) = ui.snap.with_untracked(|s| s.runs.last().map(|r| r.id)) {
                        ui.page.set(Page::Run(id));
                    }
                }),
            MenuItem::separator(),
            check("All Calls", "全部调用", filter == Filter::All).on_select(move || {
                ui.filter.set(Filter::All);
                ui.show_calls();
            }),
            key(
                check("Failed Calls", "失败的调用", filter == Filter::Failed),
                "cmd+shift+f",
                None,
            )
            .on_select(move || {
                ui.filter.set(Filter::Failed);
                ui.show_calls();
            }),
            check(
                "Not Emulated",
                "未模拟的调用",
                filter == Filter::NotEmulated,
            )
            .on_select(move || {
                ui.filter.set(Filter::NotEmulated);
                ui.show_calls();
            }),
            check("Retried Calls", "重试过的调用", filter == Filter::Retried).on_select(
                move || {
                    ui.filter.set(Filter::Retried);
                    ui.show_calls();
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
            check("Inspector", "检查器", ui.inspector.get_untracked())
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
                        .on_select(|| set_lang(Lang::En)),
                    MenuItem::new("中文")
                        .checked(lang().get_untracked() == Lang::Zh)
                        .on_select(|| set_lang(Lang::Zh)),
                ],
            ),
        ],
    ));
    menus.push(MenuItem::submenu(
        t("Account", "账户"),
        [
            key(
                MenuItem::new(t("Clear Calls", "清空调用")),
                "cmd+k",
                Some("ctrl+shift+k"),
            )
            .on_select(move || ui.clear()),
            key(
                MenuItem::new(t("Refresh Resources", "刷新资源")),
                "cmd+r",
                Some("ctrl+shift+r"),
            )
            .on_select(|| engine().refresh()),
            MenuItem::new(t("Rewind to Before This Run…", "回到这次运行之前…"))
                .disabled(!match ui.page.get_untracked() {
                    Page::Run(id) => ui.snap.with_untracked(|s| s.can_rewind(id)),
                    _ => false,
                })
                .on_select(move || {
                    if let Page::Run(id) = ui.page.get_untracked() {
                        ui.rewind(id, false);
                    }
                }),
            MenuItem::new(t("Rewind and Run Again…", "回到之前并再运行一次…"))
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
