//! 第一阶段只读界面：包列表、三视图、搜索、详情、主题与状态。
//!
//! 设计约束：只读；不提供安装/卸载/升级/锁定入口，不触发提权。
//!
//! 视觉约束（refactoring-ui）：
//! - 每屏一个 Primary；详情有「安装/升级」时，全局「全部升级」降为 Secondary。
//! - Secondary = surface + 1px border；Tertiary = Link（仅返回/主页）；复制用 CopyButton。
//! - 危险：卸载用填充 Danger，清除用 Outline；确认弹窗统一填充 Danger。
//! - 列表/详情 = surface + 1px border，不叠阴影；分组间距 16 > 组内 12/8。

use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use apt_gui_lib::backend::ViewFilter;
use apt_gui_lib::model::{
    BrokenReport, FileOwners, HistoryEntry, ListExtensions, PackageDetail, PackageEntry,
    PackageFiles, PackageStatus, SourceRefresh, Transaction, TxnOp, TxnState, WriteError,
};
use apt_gui_lib::settings::AppSettings;
use ely_gpui_component::{
    buttons::{Button, ButtonVariant, CopyButton, SegmentedControl},
    data_display::{Badge, Tone},
    feedback::{EmptyState, ErrorView},
    forms::{Input, InputEvent, SearchInput, TextInput},
    layout::SplitPane,
    lists::{ListItem, VirtualList},
    motion::Spinner,
    overlays::Dialog,
    primitives::{FocusRing, FocusScope, IconName},
    theme::{ActiveTheme, ControlSize, IconSize, Mode, Radius, Theme},
    typography::Heading,
};
use gpui::{
    prelude::FluentBuilder, px, AnyElement, App, AppContext, Axis, Context, ElementId, FocusHandle,
    Focusable, Image, ImageFormat, InteractiveElement, IntoElement, ParentElement, Render,
    ScrollHandle, SharedString, StatefulInteractiveElement, Styled, Subscription, Window,
};

use crate::data::DataService;

const SEARCH_WIDTH: f32 = 360.0;

static ID_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Clone)]
enum RunKind {
    Apply(Transaction),
    Hold { name: String, hold: bool },
    Refresh,
}

impl RunKind {
    fn title(&self) -> String {
        match self {
            Self::Apply(txn) => format!("{} · 执行", op_label(txn.op)),
            Self::Hold { name, hold } => {
                format!("{}「{name}」", if *hold { "锁定" } else { "解除锁定" })
            }
            Self::Refresh => "刷新软件源".into(),
        }
    }
}

enum RunOutcome {
    Apply(Result<Transaction, WriteError>),
    Hold(Result<Option<bool>, WriteError>),
    Refresh(Result<Vec<SourceRefresh>, WriteError>),
}

enum RunMessage {
    Line(String),
    Done(RunOutcome),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RunStatus {
    Running,
    Done,
    Failed,
    Cancelled,
}

struct RunState {
    title: String,
    lines: Vec<String>,
    running: bool,
    status: RunStatus,
    run_id: String,
    kind: RunKind,
    cancel_requested: bool,
    retry: Option<RunKind>,
    retry_preview: Option<(TxnOp, Vec<String>, String)>,
}

struct PreviewState {
    txn: Transaction,
    title: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PackageAction {
    Install,
    Remove,
    Purge,
    Upgrade,
}

/// Visual weight for actions. One Primary per view; Secondary for ordinary
/// actions; Tertiary only for navigation links. Danger is a semantic fill for
/// the common destructive action and its confirmation; Outline is the quieter
/// variant for rarer destructive actions such as purge.
#[derive(Clone, Copy, PartialEq, Eq)]
enum BtnLevel {
    Primary,
    Secondary,
    Tertiary,
    Outline,
    Danger,
}

fn level_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    level: BtnLevel,
) -> Button {
    let variant = match level {
        BtnLevel::Primary => ButtonVariant::Primary,
        BtnLevel::Secondary => ButtonVariant::Secondary,
        BtnLevel::Tertiary => ButtonVariant::Link,
        BtnLevel::Outline => ButtonVariant::Outline,
        BtnLevel::Danger => ButtonVariant::Danger,
    };
    Button::new(id, label).variant(variant)
}

/// A surface card for the list and detail panes: one boundary, one radius.
fn panel(content: impl IntoElement, cx: &App) -> gpui::Div {
    let theme = cx.theme();
    gpui::div()
        .size_full()
        .min_h_0()
        .min_w_0()
        .flex()
        .flex_col()
        .overflow_hidden()
        .rounded(theme.radius(Radius::Lg))
        .border_1()
        .border_color(theme.colors.border)
        .bg(theme.colors.surface)
        .child(content)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MainView {
    Packages,
    History,
    Files,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FileMode {
    Package,
    Path,
}

enum FileQueryResult {
    Package(PackageFiles),
    Owners(FileOwners),
}

pub struct AppView {
    focus: FocusHandle,
    list_focus: FocusHandle,
    search: gpui::Entity<TextInput>,
    _search_sub: Subscription,
    data: Option<DataService>,
    loading: bool,
    load_error: Option<String>,
    entries: Rc<Vec<PackageEntry>>,
    total: usize,
    calibration: Option<ListExtensions>,
    view: ViewFilter,
    query: String,
    selected: Option<String>,
    detail: Option<PackageDetail>,
    icon: Option<Arc<Image>>,
    detail_loading: bool,
    detail_error: Option<String>,
    detail_generation: u64,
    list_generation: u64,
    busy: bool,
    preview: Option<PreviewState>,
    run: Option<RunState>,
    op_error: Option<(String, String)>,
    hold_confirm: Option<(String, bool)>,
    confirm_action: Option<(String, String, RunKind)>,
    broken_report: Option<BrokenReport>,
    run_scroll: ScrollHandle,
    settings_open: bool,
    settings_draft: AppSettings,
    main_view: MainView,
    history: Option<Vec<HistoryEntry>>,
    history_loading: bool,
    history_error: Option<String>,
    split_sizes: Vec<f32>,
    file_mode: FileMode,
    file_input: gpui::Entity<TextInput>,
    file_filter: gpui::Entity<TextInput>,
    _file_filter_sub: Subscription,
    file_result: Option<FileQueryResult>,
    file_loading: bool,
    file_error: Option<String>,
}

impl AppView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder("搜索包名或描述")
                .label("搜索包名或描述")
        });
        let sub = cx.subscribe(&search, |this: &mut Self, input, event: &InputEvent, cx| {
            if *event == InputEvent::Changed {
                this.query = input.read(cx).text().to_string();
                if this.data.is_some() {
                    this.refilter(cx);
                } else {
                    cx.notify();
                }
            }
        });
        let search_focus = search.read(cx).focus_handle(cx);
        let list_focus = cx.focus_handle().tab_stop(true);
        if std::env::var_os("APT_GUI_GPUI_FOCUS_LIST").is_some() {
            window.focus(&list_focus, cx);
        } else {
            window.focus(&search_focus, cx);
        }
        let file_input = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder("输入包名或绝对路径")
                .label("文件归属查询")
        });
        let file_filter = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder("过滤路径或包名")
                .label("过滤结果")
        });
        let file_filter_sub =
            cx.subscribe(&file_filter, |_: &mut Self, _, event: &InputEvent, cx| {
                if *event == InputEvent::Changed {
                    cx.notify();
                }
            });
        let view = match std::env::var("APT_GUI_GPUI_VIEW").as_deref() {
            Ok("all") => ViewFilter::All,
            Ok("upgradable") => ViewFilter::Upgradable,
            _ => ViewFilter::Installed,
        };
        let mut view = Self {
            focus: cx.focus_handle(),
            list_focus,
            search,
            _search_sub: sub,
            data: None,
            loading: true,
            load_error: None,
            entries: Rc::new(Vec::new()),
            total: 0,
            calibration: None,
            view,
            query: String::new(),
            selected: None,
            detail: None,
            icon: None,
            detail_loading: false,
            detail_error: None,
            detail_generation: 0,
            list_generation: 0,
            busy: false,
            preview: None,
            run: None,
            op_error: None,
            hold_confirm: None,
            confirm_action: None,
            broken_report: None,
            run_scroll: ScrollHandle::new(),
            settings_open: false,
            settings_draft: AppSettings::default(),
            main_view: MainView::Packages,
            history: None,
            history_loading: false,
            history_error: None,
            split_sizes: vec![0.62, 0.38],
            file_mode: FileMode::Package,
            file_input,
            file_filter,
            _file_filter_sub: file_filter_sub,
            file_result: None,
            file_loading: false,
            file_error: None,
        };
        view.start_load(cx);
        view
    }

    fn start_load(&mut self, cx: &mut Context<Self>) {
        self.loading = true;
        self.load_error = None;
        self.entries = Rc::new(Vec::new());
        self.total = 0;
        self.calibration = None;
        self.selected = None;
        self.detail = None;
        self.icon = None;
        self.detail_error = None;
        self.detail_loading = false;
        self.detail_generation += 1;
        cx.notify();

        let this = cx.entity();
        cx.spawn(async move |_, cx| {
            let result = cx.background_spawn(async { DataService::open() }).await;
            let _ = this.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok(data) => {
                        if std::env::var("APT_GUI_GPUI_VIEW").is_err() {
                            let settings = data.settings();
                            this.view = parse_view_str(&settings.default_view);
                        }
                        this.data = Some(data);
                        this.refilter(cx);
                        if let Ok(name) = std::env::var("APT_GUI_GPUI_SELECT") {
                            if !name.trim().is_empty() {
                                this.select(name, cx);
                            }
                        }
                        if let Ok(spec) = std::env::var("APT_GUI_GPUI_PREVIEW") {
                            if let Some((op, name)) = spec.split_once(':') {
                                if let Some(action) = parse_package_action(op) {
                                    this.begin_operation(action, name.to_string(), cx);
                                }
                            }
                        }
                        if let Ok(main) = std::env::var("APT_GUI_GPUI_MAIN") {
                            match main.as_str() {
                                "history" => this.set_main_view(MainView::History, cx),
                                "files" => this.set_main_view(MainView::Files, cx),
                                _ => {}
                            }
                        }
                        if let Ok(spec) = std::env::var("APT_GUI_GPUI_FILE_QUERY") {
                            if let Some((mode, query)) = spec.split_once(':') {
                                let query = query.to_string();
                                this.set_file_mode(
                                    if mode == "path" {
                                        FileMode::Path
                                    } else {
                                        FileMode::Package
                                    },
                                    cx,
                                );
                                this.file_input
                                    .update(cx, |input, cx| input.set_text(query, cx));
                                this.run_file_query(cx);
                                if let Ok(filter) = std::env::var("APT_GUI_GPUI_FILE_FILTER") {
                                    this.file_filter
                                        .update(cx, |input, cx| input.set_text(filter, cx));
                                }
                            }
                        }
                    }
                    Err(error) => {
                        this.load_error = Some(error);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn refilter(&mut self, cx: &mut Context<Self>) {
        let Some(data) = self.data.as_ref() else {
            return;
        };
        self.list_generation += 1;
        self.detail_generation += 1;
        match data.search(&self.query, self.view) {
            Ok(page) => {
                let removed = self
                    .selected
                    .as_ref()
                    .is_some_and(|name| !page.items.iter().any(|e| &e.name == name));
                if removed {
                    self.selected = None;
                    self.detail = None;
                    self.icon = None;
                    self.detail_error = None;
                    self.detail_loading = false;
                }
                self.entries = Rc::new(page.items);
                self.total = page.total;
                self.calibration = Some(page.extensions);
                self.load_error = None;
            }
            Err(error) => {
                self.entries = Rc::new(Vec::new());
                self.total = 0;
                self.load_error = Some(error);
            }
        }
        cx.notify();
    }

    fn select(&mut self, name: String, cx: &mut Context<Self>) {
        let Some(data) = self.data.clone() else {
            return;
        };
        self.selected = Some(name.clone());
        self.detail = None;
        self.icon = None;
        self.detail_error = None;
        self.detail_loading = true;
        self.detail_generation += 1;
        let generation = self.detail_generation;
        cx.notify();

        let icon_data = data.clone();
        let icon_name = name.clone();
        let this = cx.entity();
        cx.spawn(async move |_, cx| {
            let result = cx.background_spawn(async move { data.detail(&name) }).await;
            let _ = this.update(cx, |this, cx| {
                if this.detail_generation != generation {
                    return;
                }
                this.detail_loading = false;
                match result {
                    Ok(detail) => {
                        this.detail = Some(detail);
                        this.detail_error = None;
                    }
                    Err(error) => {
                        this.detail_error = Some(error);
                    }
                }
                cx.notify();
            });
        })
        .detach();

        let this_icon = cx.entity();
        cx.spawn(async move |_, cx| {
            let icon_name_bg = icon_name.clone();
            let result = cx
                .background_spawn(async move { icon_data.package_icon(&icon_name_bg) })
                .await;
            let _ = this_icon.update(cx, |this, cx| {
                if this.selected.as_deref() != Some(icon_name.as_str()) {
                    return;
                }
                this.icon = result.ok().flatten().and_then(|url| decode_data_url(&url));
                cx.notify();
            });
        })
        .detach();
    }

    fn set_view(&mut self, view: ViewFilter, cx: &mut Context<Self>) {
        if self.view == view {
            return;
        }
        self.view = view;
        self.refilter(cx);
    }

    fn open_settings(&mut self, cx: &mut Context<Self>) {
        if let Some(data) = self.data.as_ref() {
            self.settings_draft = data.settings();
        }
        self.settings_open = true;
        cx.notify();
    }

    fn save_settings(&mut self, cx: &mut Context<Self>) {
        let Some(data) = self.data.clone() else {
            return;
        };
        match data.save_settings(&self.settings_draft) {
            Ok(()) => {
                self.settings_open = false;
                let mode = if self.settings_draft.default_theme == "light" {
                    Mode::Light
                } else {
                    Mode::Dark
                };
                Theme::set_mode(mode, cx);
            }
            Err(error) => {
                self.settings_open = false;
                self.op_error = Some(("保存设置失败".into(), error));
            }
        }
        cx.notify();
    }

    fn set_main_view(&mut self, view: MainView, cx: &mut Context<Self>) {
        if self.main_view == view {
            return;
        }
        self.main_view = view;
        if view == MainView::History && self.history.is_none() {
            self.load_history(cx);
        }
        cx.notify();
    }

    fn back_to_list(&mut self, cx: &mut Context<Self>) {
        self.selected = None;
        self.detail = None;
        self.icon = None;
        self.detail_error = None;
        self.detail_loading = false;
        self.detail_generation += 1;
        cx.notify();
    }

    fn load_history(&mut self, cx: &mut Context<Self>) {
        let Some(data) = self.data.clone() else {
            return;
        };
        self.history_loading = true;
        self.history_error = None;
        cx.notify();
        let this = cx.entity();
        cx.spawn(async move |_, cx| {
            let result = cx.background_spawn(async move { data.history(200) }).await;
            let _ = this.update(cx, |this, cx| {
                this.history_loading = false;
                match result {
                    Ok(history) => this.history = Some(history),
                    Err(error) => this.history_error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn set_file_mode(&mut self, mode: FileMode, cx: &mut Context<Self>) {
        if self.file_mode == mode {
            return;
        }
        self.file_mode = mode;
        self.file_result = None;
        self.file_error = None;
        self.file_filter
            .update(cx, |input, cx| input.set_text("", cx));
        cx.notify();
    }

    fn open_package_files(&mut self, name: String, cx: &mut Context<Self>) {
        self.main_view = MainView::Files;
        self.file_mode = FileMode::Package;
        self.file_result = None;
        self.file_error = None;
        self.file_filter
            .update(cx, |input, cx| input.set_text("", cx));
        self.file_input
            .update(cx, |input, cx| input.set_text(name, cx));
        self.run_file_query(cx);
        cx.notify();
    }

    fn run_file_query(&mut self, cx: &mut Context<Self>) {
        let Some(data) = self.data.clone() else {
            return;
        };
        let query = self.file_input.read(cx).text().trim().to_string();
        if query.is_empty() {
            self.file_error = Some(if self.file_mode == FileMode::Package {
                "请输入包名".into()
            } else {
                "请输入以 / 开头的绝对路径".into()
            });
            cx.notify();
            return;
        }
        let mode = self.file_mode;
        self.file_loading = true;
        self.file_error = None;
        self.file_result = None;
        self.file_filter
            .update(cx, |input, cx| input.set_text("", cx));
        cx.notify();
        let this = cx.entity();
        cx.spawn(async move |_, cx| {
            let result = cx
                .background_spawn(async move {
                    match mode {
                        FileMode::Package => {
                            data.package_files(&query).map(FileQueryResult::Package)
                        }
                        FileMode::Path => data.file_owners(&query).map(FileQueryResult::Owners),
                    }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.file_loading = false;
                match result {
                    Ok(result) => this.file_result = Some(result),
                    Err(error) => this.file_error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn begin_operation(&mut self, action: PackageAction, name: String, cx: &mut Context<Self>) {
        let (op, title) = match action {
            PackageAction::Install => (TxnOp::Install, format!("安装「{name}」")),
            PackageAction::Remove => (TxnOp::Remove, format!("卸载「{name}」")),
            PackageAction::Purge => (TxnOp::Purge, format!("清除「{name}」")),
            PackageAction::Upgrade => (TxnOp::Upgrade, format!("升级「{name}」")),
        };
        self.begin_resolve(op, vec![name], title, cx);
    }

    fn begin_global(&mut self, op: TxnOp, title: impl Into<String>, cx: &mut Context<Self>) {
        self.begin_resolve(op, Vec::new(), title.into(), cx);
    }

    fn begin_resolve(
        &mut self,
        op: TxnOp,
        packages: Vec<String>,
        title: String,
        cx: &mut Context<Self>,
    ) {
        if self.busy || self.run.is_some() || self.preview.is_some() {
            return;
        }
        let Some(data) = self.data.clone() else {
            return;
        };
        self.busy = true;
        cx.notify();

        let this = cx.entity();
        let preview_title = title.clone();
        cx.spawn(async move |_, cx| {
            let result = cx
                .background_spawn(async move { data.resolve(op, &packages) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(txn) if txn.changes.is_empty() => {
                        this.op_error = Some((preview_title, "没有需要变更的内容。".into()));
                    }
                    Ok(txn) => {
                        this.preview = Some(PreviewState {
                            txn,
                            title: preview_title,
                        });
                    }
                    Err(error) => {
                        this.op_error = Some((preview_title, error));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn confirm_clean(&mut self, cx: &mut Context<Self>) {
        if self.busy
            || self.run.is_some()
            || self.preview.is_some()
            || self.confirm_action.is_some()
        {
            return;
        }
        let txn = Transaction {
            txn_id: new_local_id("txn"),
            op: TxnOp::Clean,
            packages: Vec::new(),
            changes: Vec::new(),
            download_bytes: 0,
            net_disk_delta: 0,
            download_known: true,
            disk_known: true,
            equivalent_cmd: Some("apt-get clean".into()),
            has_essential_removal: false,
            state: TxnState::Pending,
        };
        self.confirm_action = Some((
            "清理缓存".into(),
            "将执行 apt-get clean，删除 /var/cache/apt/archives 中的包缓存；不会卸载已安装包。"
                .into(),
            RunKind::Apply(txn),
        ));
        cx.notify();
    }

    fn start_hold(&mut self, name: String, hold: bool, cx: &mut Context<Self>) {
        self.hold_confirm = None;
        self.start_run(RunKind::Hold { name, hold }, cx);
    }

    fn start_run(&mut self, kind: RunKind, cx: &mut Context<Self>) {
        let Some(data) = self.data.clone() else {
            return;
        };
        if self.run.is_some() {
            return;
        }
        let run_id = new_local_id("run");
        let title = kind.title();
        self.preview = None;
        self.confirm_action = None;
        self.busy = false;
        self.run = Some(RunState {
            title: title.clone(),
            lines: Vec::new(),
            running: true,
            status: RunStatus::Running,
            run_id: run_id.clone(),
            kind: kind.clone(),
            cancel_requested: false,
            retry: None,
            retry_preview: None,
        });
        cx.notify();

        let (tx, rx) = mpsc::channel::<RunMessage>();
        std::thread::spawn(move || {
            let line_tx = tx.clone();
            let mut output = |line: &str| {
                let _ = line_tx.send(RunMessage::Line(line.to_string()));
            };
            let outcome = match &kind {
                RunKind::Apply(txn) => RunOutcome::Apply(data.apply(txn, &run_id, &mut output)),
                RunKind::Hold { name, hold } => {
                    RunOutcome::Hold(data.hold(name, *hold, &run_id, &mut output))
                }
                RunKind::Refresh => RunOutcome::Refresh(data.refresh(&run_id, &mut output)),
            };
            let _ = tx.send(RunMessage::Done(outcome));
        });

        let this = cx.entity();
        cx.spawn(async move |_, cx| loop {
            let mut done = false;
            loop {
                match rx.try_recv() {
                    Ok(RunMessage::Line(line)) => {
                        let _ = this.update(cx, |this, cx| {
                            let mut scroll = false;
                            if let Some(run) = this.run.as_mut() {
                                run.lines.push(line);
                                if run.lines.len() > 5000 {
                                    run.lines.drain(0..1000);
                                }
                                scroll = true;
                            }
                            if scroll {
                                this.run_scroll.scroll_to_bottom();
                            }
                            cx.notify();
                        });
                    }
                    Ok(RunMessage::Done(outcome)) => {
                        let _ = this.update(cx, |this, cx| this.finish_run(outcome, cx));
                        done = true;
                        break;
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        done = true;
                        break;
                    }
                }
            }
            if done {
                break;
            }
            cx.background_executor()
                .timer(Duration::from_millis(50))
                .await;
        })
        .detach();
    }

    fn finish_run(&mut self, outcome: RunOutcome, cx: &mut Context<Self>) {
        let mut refresh = false;
        let mut check_broken = false;
        if let Some(run) = self.run.as_mut() {
            run.running = false;
            run.cancel_requested = false;
            match outcome {
                RunOutcome::Apply(result) => {
                    refresh = true;
                    check_broken = true;
                    let kind = run.kind.clone();
                    match result {
                        Ok(_) => {
                            run.status = RunStatus::Done;
                            run.lines.push("[完成] 操作成功。".into());
                        }
                        Err(WriteError::Cancelled { message }) => {
                            run.status = RunStatus::Cancelled;
                            run.lines.push(format!("[已中断] {message}"));
                        }
                        Err(WriteError::Busy) => {
                            run.status = RunStatus::Failed;
                            run.lines
                                .push("[失败] 另一操作正在进行，请稍后重试。".into());
                            run.retry = Some(kind);
                        }
                        Err(WriteError::LockHeld { holder }) => {
                            run.status = RunStatus::Failed;
                            run.lines
                                .push(format!("[失败] 系统包管理锁被外部进程占用：{holder}"));
                            run.retry = Some(kind);
                        }
                        Err(WriteError::PreviewDrifted) => {
                            run.status = RunStatus::Failed;
                            run.lines
                                .push("[失败] 预览后系统状态已变化，请重新预览。".into());
                            if let RunKind::Apply(txn) = &kind {
                                run.retry_preview = Some((
                                    txn.op,
                                    txn.packages.clone(),
                                    format!("重新预览：{}", op_label(txn.op)),
                                ));
                            }
                        }
                        Err(WriteError::Failed { message }) => {
                            run.status = RunStatus::Failed;
                            run.lines.push(format!("[失败] {message}"));
                        }
                    }
                }
                RunOutcome::Hold(result) => {
                    refresh = true;
                    match result {
                        Ok(Some(verified)) => {
                            run.status = RunStatus::Done;
                            run.lines.push(format!(
                                "[完成] 版本锁定已更新，复核结果：{}。",
                                if verified { "已锁定" } else { "未锁定" }
                            ));
                        }
                        Ok(None) => {
                            run.status = RunStatus::Done;
                            run.lines.push(
                                "[完成] 命令已执行，但未能复核锁定状态，请稍后刷新详情确认。"
                                    .into(),
                            );
                        }
                        Err(WriteError::Cancelled { message }) => {
                            run.status = RunStatus::Cancelled;
                            run.lines.push(format!("[已中断] {message}"));
                        }
                        Err(error) => {
                            run.status = RunStatus::Failed;
                            run.lines.push(format!("[失败] {error}"));
                            if matches!(error, WriteError::Busy | WriteError::LockHeld { .. }) {
                                run.retry = Some(run.kind.clone());
                            }
                        }
                    }
                }
                RunOutcome::Refresh(result) => {
                    refresh = true;
                    match result {
                        Ok(sources) => {
                            run.status = RunStatus::Done;
                            for source in sources {
                                run.lines.push(format!(
                                    "[源] {}：{} {}",
                                    source.name,
                                    if source.ok { "成功" } else { "失败" },
                                    source.detail
                                ));
                            }
                            run.lines.push("[完成] 刷新结束。".into());
                        }
                        Err(WriteError::Cancelled { message }) => {
                            run.status = RunStatus::Cancelled;
                            run.lines.push(format!("[已中断] {message}"));
                        }
                        Err(error) => {
                            run.status = RunStatus::Failed;
                            run.lines.push(format!("[失败] {error}"));
                            if matches!(error, WriteError::Busy | WriteError::LockHeld { .. }) {
                                run.retry = Some(run.kind.clone());
                            }
                        }
                    }
                }
            }
        }
        if check_broken {
            self.check_broken(cx);
        }
        if refresh {
            self.refresh_after_write(cx);
        }
        self.run_scroll.scroll_to_bottom();
        cx.notify();
    }

    fn refresh_after_write(&mut self, cx: &mut Context<Self>) {
        let selected = self.selected.clone();
        self.refilter(cx);
        if let Some(name) = selected {
            if self.entries.iter().any(|entry| entry.name == name) {
                self.select(name, cx);
            }
        }
    }

    fn check_broken(&mut self, cx: &mut Context<Self>) {
        let Some(data) = self.data.clone() else {
            return;
        };
        match data.detect_broken() {
            Ok(report) if report.has_broken => {
                if let Some(run) = self.run.as_mut() {
                    run.lines
                        .push(format!("[警告] 检测到 broken 包：{}", report.detail));
                }
                self.broken_report = Some(report);
            }
            Ok(_) => {
                self.broken_report = None;
            }
            Err(error) => {
                if let Some(run) = self.run.as_mut() {
                    run.lines.push(format!("[警告] broken 检测失败：{error}"));
                }
            }
        }
        cx.notify();
    }

    fn request_cancel(&mut self, cx: &mut Context<Self>) {
        let Some(run) = self.run.as_mut() else {
            return;
        };
        if !run.running || run.cancel_requested {
            return;
        }
        let run_id = run.run_id.clone();
        run.cancel_requested = true;
        run.lines.push("[中断] 已请求取消，等待执行停止…".into());
        cx.notify();
        let Some(data) = self.data.clone() else {
            return;
        };
        let this = cx.entity();
        cx.spawn(async move |_, cx| {
            let result = cx
                .background_spawn(async move { data.cancel(&run_id) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Some(run) = this.run.as_mut() {
                    match result {
                        Ok(true) => run.lines.push("[中断] 取消请求已送达。".into()),
                        Ok(false) => {
                            run.cancel_requested = false;
                            run.lines.push(
                                "[中断] 执行已结束或尚未进入可中断阶段，取消请求未送达；可重试。"
                                    .into(),
                            );
                        }
                        Err(error) => {
                            run.cancel_requested = false;
                            run.lines
                                .push(format!("[中断] {error}；取消请求未送达，可重试。"));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn render_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        if self.loading {
            return centered(
                gpui::div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_3()
                    .child(Spinner::new("loading").size(IconSize::Lg))
                    .child(
                        gpui::div()
                            .text_sm()
                            .text_color(theme.colors.fg_muted)
                            .child("正在读取本机包索引…"),
                    ),
            );
        }
        if let Some(error) = &self.load_error {
            let this = cx.entity();
            return centered(
                ErrorView::new("load-error", IconName::CircleAlert, "无法读取包数据")
                    .body(error.clone())
                    .action(Button::new("retry-load", "重试").on_click(move |_, _, cx| {
                        this.update(cx, |this, cx| this.start_load(cx));
                    }))
                    .into_any_element(),
            );
        }
        if self.entries.is_empty() {
            let (title, body) = if self.query.trim().is_empty() {
                ("当前视图没有包", "可以切换到其他视图查看。")
            } else {
                ("没有匹配的包", "换一个包名关键字再试。")
            };
            return centered(
                EmptyState::new("empty", IconName::Search, title)
                    .body(body)
                    .into_any_element(),
            );
        }

        let rows = self.entries.clone();
        let selected = self.selected.clone();
        let this = cx.entity();
        let list_focus = self.list_focus.clone();
        let key_rows = rows.clone();
        let key_selected = selected.clone();
        let key_this = this.clone();
        let accent = theme.colors.accent;
        gpui::div()
            .id("pkg-list-focus")
            .track_focus(&self.list_focus)
            .focusable()
            .focus_ring(cx)
            .flex_1()
            .min_h_0()
            .on_key_down(move |event, _, cx| {
                let key = event.keystroke.key.as_str();
                if key != "down" && key != "up" {
                    return;
                }
                cx.stop_propagation();
                let current = key_selected
                    .as_ref()
                    .and_then(|name| key_rows.iter().position(|entry| &entry.name == name));
                let next = if key == "down" {
                    current
                        .map(|ix| (ix + 1).min(key_rows.len().saturating_sub(1)))
                        .unwrap_or(0)
                } else {
                    current.map(|ix| ix.saturating_sub(1)).unwrap_or(0)
                };
                if let Some(entry) = key_rows.get(next) {
                    let name = entry.name.clone();
                    key_this.update(cx, |this, cx| this.select(name, cx));
                }
            })
            .child(
                VirtualList::new(
                    ("pkg-list", self.list_generation),
                    rows.len(),
                    move |ix, _, _| {
                        let entry = &rows[ix];
                        let name = entry.name.clone();
                        let is_selected = selected.as_deref() == Some(name.as_str());
                        let update = this.clone();
                        let focus = list_focus.clone();
                        let item = ListItem::new(entry.name.clone(), entry.name.clone())
                            .description(format!(
                                "{} · {}",
                                status_label(entry.status),
                                entry.version
                            ))
                            .trailing(trailing_badges(entry))
                            .selected(is_selected)
                            .on_click(move |_, window, cx| {
                                window.focus(&focus, cx);
                                let name = name.clone();
                                update.update(cx, |this, cx| this.select(name, cx));
                            });
                        gpui::div()
                            .w_full()
                            .border_l_2()
                            .border_color(if is_selected {
                                accent
                            } else {
                                gpui::transparent_black()
                            })
                            .child(item)
                            .into_any_element()
                    },
                )
                .size_full(),
            )
            .into_any_element()
    }

    fn action_buttons(
        &self,
        entry: &PackageEntry,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let base_this = cx.entity();
        let base_name = entry.name.clone();
        let disabled = self.busy || self.run.is_some() || self.preview.is_some();
        let mut row = gpui::div().flex().flex_wrap().items_center().gap_2();
        if entry.installed_version.is_some() {
            let name = base_name.clone();
            let this = base_this.clone();
            row = row.child(
                level_button("pkg-files", "文件清单", BtnLevel::Secondary)
                    .disabled(disabled)
                    .on_click(move |_, _, cx| {
                        let name = name.clone();
                        this.update(cx, |this, cx| this.open_package_files(name, cx));
                    }),
            );
        }

        if entry.installed_version.is_none() {
            let name = base_name.clone();
            let this = base_this.clone();
            row = row.child(
                level_button("pkg-install", "安装", BtnLevel::Primary)
                    .disabled(disabled)
                    .on_click(move |_, _, cx| {
                        let name = name.clone();
                        this.update(cx, |this, cx| {
                            this.begin_operation(PackageAction::Install, name, cx)
                        });
                    }),
            );
        } else {
            if entry.status == PackageStatus::Upgradable {
                let name = base_name.clone();
                let this = base_this.clone();
                row = row.child(
                    level_button("pkg-upgrade", "升级", BtnLevel::Primary)
                        .disabled(disabled)
                        .on_click(move |_, _, cx| {
                            let name = name.clone();
                            this.update(cx, |this, cx| {
                                this.begin_operation(PackageAction::Upgrade, name, cx)
                            });
                        }),
                );
            }
            let name = base_name.clone();
            let this = base_this.clone();
            row = row.child(
                level_button("pkg-remove", "卸载", BtnLevel::Danger)
                    .disabled(disabled)
                    .on_click(move |_, _, cx| {
                        let name = name.clone();
                        this.update(cx, |this, cx| {
                            this.begin_operation(PackageAction::Remove, name, cx)
                        });
                    }),
            );
            let name = base_name.clone();
            let this = base_this.clone();
            row = row.child(
                level_button("pkg-purge", "清除", BtnLevel::Outline)
                    .disabled(disabled)
                    .on_click(move |_, _, cx| {
                        let name = name.clone();
                        this.update(cx, |this, cx| {
                            this.begin_operation(PackageAction::Purge, name, cx)
                        });
                    }),
            );
        }

        row.into_any_element()
    }

    fn render_detail(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let Some(name) = &self.selected else {
            return centered(
                EmptyState::new("no-selection", IconName::Search, "选择一个包")
                    .body("在左侧列表中点击包名，查看版本、描述和依赖。")
                    .into_any_element(),
            );
        };

        if self.detail_loading {
            return centered(
                gpui::div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_3()
                    .child(Spinner::new("detail-loading"))
                    .child(
                        gpui::div()
                            .text_sm()
                            .text_color(theme.colors.fg_muted)
                            .child("正在读取包详情…"),
                    ),
            );
        }

        if let Some(error) = &self.detail_error {
            let this = cx.entity();
            let retry_name = name.clone();
            return centered(
                ErrorView::new("detail-error", IconName::CircleAlert, "详情加载失败")
                    .body(error.clone())
                    .action(
                        Button::new("retry-detail", "重试").on_click(move |_, _, cx| {
                            let name = retry_name.clone();
                            this.update(cx, |this, cx| this.select(name, cx));
                        }),
                    )
                    .into_any_element(),
            );
        }

        let Some(detail) = &self.detail else {
            return centered(
                EmptyState::new("no-detail", IconName::CircleAlert, "暂无详情").into_any_element(),
            );
        };

        let entry = &detail.entry;
        let hold = detail.extensions.hold;
        let hold_value = hold;
        let hold_entity = cx.entity();
        let hold_name = entry.name.clone();
        let hold_disabled = self.busy
            || self.run.is_some()
            || self.preview.is_some()
            || hold_value.is_none();
        let version_lock = gpui::div()
            .w_full()
            .flex()
            .items_start()
            .gap_3()
            .child(
                gpui::div()
                    .w(px(110.0))
                    .flex_none()
                    .text_xs()
                    .text_color(theme.colors.fg_subtle)
                    .child("版本锁定"),
            )
            .child(
                gpui::div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        gpui::div()
                            .text_sm()
                            .text_color(theme.colors.fg)
                            .child(hold_label(hold)),
                    )
                    .when(entry.installed_version.is_some(), |row| {
                        row.child(
                            level_button(
                                "pkg-hold",
                                if hold_value == Some(true) {
                                    "解除锁定"
                                } else {
                                    "锁定版本"
                                },
                                BtnLevel::Secondary,
                            )
                            .size(ControlSize::Sm)
                            .disabled(hold_disabled)
                            .on_click(move |_, _, cx| {
                                let name = hold_name.clone();
                                hold_entity.update(cx, |this, cx| {
                                    this.hold_confirm =
                                        Some((name, hold_value != Some(true)));
                                    cx.notify();
                                });
                            }),
                        )
                    }),
            );
        let meta = gpui::div()
            .flex()
            .flex_col()
            .gap_2()
            .child(meta_item("可用版本", entry.version.clone(), cx))
            .child(meta_item(
                "已安装版本",
                entry
                    .installed_version
                    .clone()
                    .unwrap_or_else(|| "未安装".into()),
                cx,
            ))
            .child(meta_item("安装后大小（估）", format_size(entry.size), cx))
            .child(meta_item(
                "分类",
                if entry.section.is_empty() {
                    "—".into()
                } else {
                    entry.section.clone()
                },
                cx,
            ))
            .child(meta_item(
                "维护者",
                detail.maintainer.clone().unwrap_or_else(|| "—".into()),
                cx,
            ))
            .child(meta_item(
                "候选来源",
                if entry.extensions.candidate_suites.is_empty() {
                    "—".into()
                } else {
                    entry.extensions.candidate_suites.join(", ")
                },
                cx,
            ))
            .child(version_lock);

        gpui::div()
            .flex()
            .flex_col()
            .gap_4()
            .p_4()
            .child(
                gpui::div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child({
                        let icon = self
                            .icon
                            .clone()
                            .map(|icon| gpui::img(icon).w(px(36.0)).h(px(36.0)).into_any_element());
                        gpui::div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .children(icon)
                            .child(Heading::h2(entry.name.clone()))
                            .child(CopyButton::new(
                                "copy-package-name",
                                entry.name.clone(),
                            ))
                    })
                    .child(
                        gpui::div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(status_badge(entry.status))
                            .when(entry.extensions.hold, |row| {
                                row.child(Badge::new("已锁定").tone(Tone::Warning))
                            })
                            .child(
                                gpui::div()
                                    .text_xs()
                                    .text_color(theme.colors.fg_muted)
                                    .child(format!("apt-gui · {}", entry.name)),
                            ),
                    )
                    .child(self.action_buttons(entry, cx)),
            )
            .child(meta)
            .child(homepage_section(detail.homepage.as_deref(), cx))
            .child(detail_section(
                "描述",
                detail.description.clone().unwrap_or_else(|| "—".into()),
                cx,
            ))
            .child(detail_section("依赖", join_or_dash(&detail.depends), cx))
            .child(detail_section(
                "被依赖",
                join_or_dash(&detail.reverse_depends),
                cx,
            ))
            .into_any_element()
    }
    fn render_preview_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let preview = self.preview.as_ref()?;
        let txn = &preview.txn;
        let title = format!("{} · 确认", preview.title);
        let theme = cx.theme();
        let close_entity = cx.entity();
        let close = move |_: &mut Window, cx: &mut App| {
            close_entity.update(cx, |this, cx| {
                this.preview = None;
                cx.notify();
            });
        };
        let summary = gpui::div()
            .flex()
            .flex_wrap()
            .gap_3()
            .child(preview_stat(
                "变更",
                format!("{} 项", txn.changes.len()),
                cx,
            ))
            .child(preview_stat(
                "下载",
                if txn.download_known {
                    format_bytes(txn.download_bytes)
                } else {
                    "未知".into()
                },
                cx,
            ))
            .child(preview_stat(
                "磁盘",
                if txn.disk_known {
                    format_delta(txn.net_disk_delta)
                } else {
                    "未知".into()
                },
                cx,
            ));
        let warning = txn.has_essential_removal.then(|| {
            gpui::div()
                .text_xs()
                .text_color(theme.colors.danger)
                .child("变更包含卸载 Essential 系统必需包；本工具不允许绕过，确认执行已禁用。")
                .into_any_element()
        });
        let rows: Vec<AnyElement> = txn
            .changes
            .iter()
            .map(|change| {
                let versions = match (&change.from_ver, &change.to_ver) {
                    (Some(from), Some(to)) => format!("{from} → {to}"),
                    (None, Some(to)) => to.clone(),
                    (Some(from), None) => from.clone(),
                    (None, None) => "—".into(),
                };
                gpui::div()
                    .flex()
                    .justify_between()
                    .gap_3()
                    .py_1()
                    .border_b_1()
                    .border_color(theme.colors.border)
                    .child(
                        gpui::div()
                            .text_xs()
                            .text_color(theme.colors.fg)
                            .child(change.pkg.clone()),
                    )
                    .child(
                        gpui::div()
                            .text_xs()
                            .text_color(theme.colors.fg_muted)
                            .child(format!("{} · {versions}", action_label(&change.action))),
                    )
                    .into_any_element()
            })
            .collect();
        let changes = gpui::div()
            .id("preview-changes")
            .max_h(px(220.0))
            .overflow_y_scroll()
            .child(gpui::div().flex().flex_col().children(rows));
        let equivalent = gpui::div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                gpui::div()
                    .text_xs()
                    .text_color(theme.colors.fg_subtle)
                    .child("等效命令"),
            )
            .child(
                gpui::div()
                    .text_xs()
                    .text_color(theme.colors.fg_muted)
                    .child(txn.equivalent_cmd.clone().unwrap_or_else(|| "—".into())),
            );

        let confirm_entity = cx.entity();
        let confirm_txn = txn.clone();
        let confirm_disabled = txn.has_essential_removal || txn.changes.is_empty();
        let confirm_level = if txn.op.is_removal() {
            BtnLevel::Danger
        } else {
            BtnLevel::Primary
        };
        let mut dialog = Dialog::new("preview-dialog", title, close)
            .detail("确认后经 pkexec 提权执行；执行中可请求中断。")
            .child(summary)
            .children(warning)
            .child(changes)
            .child(equivalent)
            .action(|close| {
                level_button("preview-cancel", "取消", BtnLevel::Secondary)
                    .on_click(move |_, window, cx| close(window, cx))
            });
        dialog = dialog.action(move |close| {
            let this = confirm_entity.clone();
            let txn = confirm_txn.clone();
            level_button("preview-confirm", "确认执行", confirm_level)
                .disabled(confirm_disabled)
                .on_click(move |_, window, cx| {
                    close(window, cx);
                    let txn = txn.clone();
                    this.update(cx, |this, cx| {
                        this.preview = None;
                        this.start_run(RunKind::Apply(txn), cx);
                    });
                })
        });
        Some(dialog.into_any_element())
    }

    fn render_run_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let run = self.run.as_ref()?;
        let theme = cx.theme();
        let running = run.running;
        let cancel_requested = run.cancel_requested;
        let close_entity = cx.entity();
        let close = move |_: &mut Window, cx: &mut App| {
            close_entity.update(cx, |this, cx| {
                if this.run.as_ref().is_some_and(|run| run.running) {
                    return;
                }
                this.run = None;
                cx.notify();
            });
        };
        let status = match run.status {
            RunStatus::Running => "执行中…",
            RunStatus::Done => "完成",
            RunStatus::Failed => "失败",
            RunStatus::Cancelled => "已中断",
        };
        let lines: Vec<AnyElement> = run
            .lines
            .iter()
            .map(|line| {
                gpui::div()
                    .text_xs()
                    .text_color(theme.colors.fg_muted)
                    .child(line.clone())
                    .into_any_element()
            })
            .collect();
        let log = gpui::div()
            .id("run-log")
            .max_h(px(320.0))
            .overflow_y_scroll()
            .track_scroll(&self.run_scroll)
            .child(gpui::div().flex().flex_col().gap_0p5().children(lines));
        let cancel_entity = cx.entity();
        let retry_entity = cx.entity();
        let retry_preview_entity = cx.entity();
        let retry_kind = run.retry.clone();
        let retry_preview = run.retry_preview.clone();
        let has_retry = retry_kind.is_some();
        let mut dialog = Dialog::new("run-dialog", run.title.clone(), close)
            .held()
            .detail(status)
            .child(log)
            .action(move |close| {
                if running {
                    level_button(
                        "run-cancel",
                        if cancel_requested {
                            "正在取消…"
                        } else {
                            "取消执行"
                        },
                        BtnLevel::Secondary,
                    )
                    .disabled(cancel_requested)
                    .on_click(move |_, _, cx| {
                        cancel_entity.update(cx, |this, cx| this.request_cancel(cx));
                    })
                    .into_any_element()
                } else {
                    level_button(
                        "run-close",
                        "关闭",
                        if has_retry {
                            BtnLevel::Secondary
                        } else {
                            BtnLevel::Primary
                        },
                    )
                    .on_click(move |_, window, cx| close(window, cx))
                    .into_any_element()
                }
            });
        if let Some(kind) = retry_kind {
            dialog = dialog.action(move |_close| {
                let this = retry_entity.clone();
                level_button("run-retry", "重试", BtnLevel::Primary).on_click(move |_, _, cx| {
                    let kind = kind.clone();
                    this.update(cx, |this, cx| {
                        this.run = None;
                        this.start_run(kind, cx);
                    });
                })
            });
        }
        if let Some((op, packages, title)) = retry_preview {
            dialog = dialog.action(move |_close| {
                let this = retry_preview_entity.clone();
                level_button(
                    "run-repreview",
                    "重新预览",
                    if has_retry {
                        BtnLevel::Secondary
                    } else {
                        BtnLevel::Primary
                    },
                )
                .on_click(move |_, _, cx| {
                    let packages = packages.clone();
                    let title = title.clone();
                    this.update(cx, |this, cx| {
                        this.run = None;
                        this.begin_resolve(op, packages, title, cx);
                    });
                })
            });
        }
        Some(dialog.into_any_element())
    }

    fn render_error_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (title, message) = self.op_error.as_ref()?;
        let close_entity = cx.entity();
        let close = move |_: &mut Window, cx: &mut App| {
            close_entity.update(cx, |this, cx| {
                this.op_error = None;
                cx.notify();
            });
        };
        Some(
            Dialog::new("op-error", title.clone(), close)
                .detail(message.clone())
                .action(|close| {
                    Button::new("op-error-close", "关闭")
                        .variant(ButtonVariant::Primary)
                        .on_click(move |_, window, cx| close(window, cx))
                })
                .into_any_element(),
        )
    }

    fn render_hold_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (name, hold) = self.hold_confirm.as_ref()?;
        let name = name.clone();
        let hold = *hold;
        let close_entity = cx.entity();
        let close = move |_: &mut Window, cx: &mut App| {
            close_entity.update(cx, |this, cx| {
                this.hold_confirm = None;
                cx.notify();
            });
        };
        let confirm_entity = cx.entity();
        let confirm_name = name.clone();
        Some(
            Dialog::new(
                "hold-confirm",
                if hold { "锁定版本" } else { "解除锁定" },
                close,
            )
            .detail(if hold {
                format!("锁定后 apt 的普通升级不会改动「{name}」，之后可以随时解除。")
            } else {
                format!("解除后「{name}」会重新参与 apt 的升级。")
            })
            .action(|close| {
                level_button("hold-cancel", "取消", BtnLevel::Secondary)
                    .on_click(move |_, window, cx| close(window, cx))
            })
            .action(move |close| {
                let this = confirm_entity.clone();
                let name = confirm_name.clone();
                Button::new("hold-confirm", "继续")
                    .variant(ButtonVariant::Primary)
                    .on_click(move |_, window, cx| {
                        close(window, cx);
                        let name = name.clone();
                        this.update(cx, |this, cx| {
                            this.hold_confirm = None;
                            this.start_hold(name, hold, cx);
                        });
                    })
            })
            .into_any_element(),
        )
    }

    fn render_confirm_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (title, body, kind) = self.confirm_action.as_ref()?;
        let title = title.clone();
        let body = body.clone();
        let kind = kind.clone();
        let close_entity = cx.entity();
        let close = move |_: &mut Window, cx: &mut App| {
            close_entity.update(cx, |this, cx| {
                this.confirm_action = None;
                cx.notify();
            });
        };
        let confirm_entity = cx.entity();
        Some(
            Dialog::new("confirm-action", title, close)
                .detail(body)
                .action(|close| {
                    level_button("confirm-action-cancel", "取消", BtnLevel::Secondary)
                        .on_click(move |_, window, cx| close(window, cx))
                })
                .action(move |close| {
                    let this = confirm_entity.clone();
                    let kind = kind.clone();
                    Button::new("confirm-action-run", "继续")
                        .variant(ButtonVariant::Primary)
                        .on_click(move |_, window, cx| {
                            close(window, cx);
                            let kind = kind.clone();
                            this.update(cx, |this, cx| {
                                this.confirm_action = None;
                                this.start_run(kind, cx);
                            });
                        })
                })
                .into_any_element(),
        )
    }

    fn render_settings_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.settings_open {
            return None;
        }
        let theme = cx.theme();
        let close_entity = cx.entity();
        let close = move |_: &mut Window, cx: &mut App| {
            close_entity.update(cx, |this, cx| {
                this.settings_open = false;
                cx.notify();
            });
        };
        let view_entity = cx.entity();
        let theme_entity = cx.entity();
        let keep_entity = cx.entity();
        let save_entity = cx.entity();
        let view_value = self.settings_draft.default_view.clone();
        let theme_value = self.settings_draft.default_theme.clone();
        let keep_value = self.settings_draft.auth_keep_minutes.to_string();
        Some(
            Dialog::new("settings-dialog", "设置", close)
                .detail("偏好仅保存在本地，不含凭据或遥测数据。")
                .child(
                    gpui::div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            gpui::div()
                                .text_xs()
                                .text_color(theme.colors.fg_subtle)
                                .child("启动时的默认视图"),
                        )
                        .child(
                            SegmentedControl::new("settings-default-view", view_value)
                                .segment("all", "全部", None)
                                .segment("installed", "已安装", None)
                                .segment("upgradable", "可升级", None)
                                .on_change(move |value, _, cx| {
                                    let value = value.to_string();
                                    view_entity.update(cx, |this, cx| {
                                        this.settings_draft.default_view = value;
                                        cx.notify();
                                    });
                                }),
                        ),
                )
                .child(
                    gpui::div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            gpui::div()
                                .text_xs()
                                .text_color(theme.colors.fg_subtle)
                                .child("默认主题"),
                        )
                        .child(
                            SegmentedControl::new("settings-theme", theme_value)
                                .segment("dark", "深色", None)
                                .segment("light", "浅色", None)
                                .on_change(move |value, _, cx| {
                                    let value = value.to_string();
                                    theme_entity.update(cx, |this, cx| {
                                        this.settings_draft.default_theme = value;
                                        cx.notify();
                                    });
                                }),
                        ),
                )
                .child(
                    gpui::div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            gpui::div()
                                .text_xs()
                                .text_color(theme.colors.fg_subtle)
                                .child("管理员授权保持时长（最长 5 分钟）"),
                        )
                        .child(
                            SegmentedControl::new("settings-keep-minutes", keep_value)
                                .segment("0", "每次", None)
                                .segment("1", "1 分", None)
                                .segment("2", "2 分", None)
                                .segment("3", "3 分", None)
                                .segment("4", "4 分", None)
                                .segment("5", "5 分", None)
                                .on_change(move |value, _, cx| {
                                    let minutes = value.as_ref().parse::<u8>().unwrap_or(0);
                                    keep_entity.update(cx, |this, cx| {
                                        this.settings_draft.auth_keep_minutes = minutes;
                                        cx.notify();
                                    });
                                }),
                        ),
                )
                .action(|close| {
                    level_button("settings-cancel", "取消", BtnLevel::Secondary)
                        .on_click(move |_, window, cx| close(window, cx))
                })
                .action(move |_close| {
                    let this = save_entity.clone();
                    Button::new("settings-save", "保存")
                        .variant(ButtonVariant::Primary)
                        .on_click(move |_, _, cx| {
                            this.update(cx, |this, cx| this.save_settings(cx));
                        })
                })
                .into_any_element(),
        )
    }

    fn render_history(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let fg_muted = theme.colors.fg_muted;
        let fg_subtle = theme.colors.fg_subtle;
        let this = cx.entity();
        let refresh_entity = this.clone();
        let header = gpui::div()
            .flex()
            .items_start()
            .justify_between()
            .gap_4()
            .child(
                gpui::div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(Heading::h2("历史记录"))
                    .child(
                        gpui::div()
                            .text_sm()
                            .text_color(fg_muted)
                            .child("来自 apt history.log 与本工具审计"),
                    ),
            )
            .child(
                level_button("history-refresh", "刷新", BtnLevel::Secondary).on_click(
                    move |_, _, cx| {
                        refresh_entity.update(cx, |this, cx| this.load_history(cx));
                    },
                ),
            );

        let body = if self.history_loading {
            centered(Spinner::new("history-loading").size(IconSize::Lg))
        } else if let Some(error) = &self.history_error {
            centered(
                ErrorView::new("history-error", IconName::CircleAlert, "历史记录加载失败")
                    .body(error.clone())
                    .into_any_element(),
            )
        } else if let Some(history) = &self.history {
            if history.is_empty() {
                centered(
                    EmptyState::new("history-empty", IconName::Search, "暂无历史记录")
                        .body("执行安装、卸载或升级后，这里会出现记录。")
                        .into_any_element(),
                )
            } else {
                let rows: Vec<AnyElement> = history
                    .iter()
                    .map(|entry| {
                        let audit_txn = entry.source == "audit" && entry.pkg.starts_with("txn-");
                        let title = format!(
                            "{} · {}",
                            action_label(&entry.op),
                            if audit_txn {
                                "审计事务"
                            } else {
                                &entry.pkg
                            }
                        );
                        let detail = if audit_txn {
                            entry.pkg.clone()
                        } else if entry.version.is_empty() {
                            "—".into()
                        } else {
                            entry.version.clone()
                        };
                        gpui::div()
                            .flex()
                            .justify_between()
                            .gap_3()
                            .py_2()
                            .border_b_1()
                            .border_color(theme.colors.border)
                            .child(
                                gpui::div()
                                    .flex()
                                    .flex_col()
                                    .gap_0p5()
                                    .min_w_0()
                                    .child(
                                        gpui::div()
                                            .text_sm()
                                            .text_color(theme.colors.fg)
                                            .child(title),
                                    )
                                    .child(
                                        gpui::div().text_xs().text_color(fg_muted).child(detail),
                                    ),
                            )
                            .child(
                                gpui::div()
                                    .flex()
                                    .flex_col()
                                    .items_end()
                                    .gap_0p5()
                                    .child(
                                        gpui::div()
                                            .text_xs()
                                            .text_color(fg_muted)
                                            .child(entry.ts.clone()),
                                    )
                                    .child(
                                        gpui::div()
                                            .text_xs()
                                            .text_color(fg_subtle)
                                            .child(format!("{} · {}", entry.source, entry.actor)),
                                    ),
                            )
                            .into_any_element()
                    })
                    .collect();
                gpui::div()
                    .id("history-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(gpui::div().flex().flex_col().children(rows))
                    .into_any_element()
            }
        } else {
            centered(
                EmptyState::new("history-idle", IconName::Search, "尚未加载历史")
                    .into_any_element(),
            )
        };

        gpui::div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_3()
            .child(header)
            .child(body)
            .into_any_element()
    }

    fn render_files(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let this = cx.entity();
        let mode_entity = this.clone();
        let query_entity = this.clone();
        let mode = match self.file_mode {
            FileMode::Package => "package",
            FileMode::Path => "path",
        };
        let filter = self.file_filter.read(cx).text().trim().to_lowercase();
        let body = if self.file_loading {
            centered(Spinner::new("file-loading").size(IconSize::Lg))
        } else if let Some(error) = &self.file_error {
            centered(
                ErrorView::new("file-error", IconName::CircleAlert, "查询失败")
                    .body(error.clone())
                    .into_any_element(),
            )
        } else {
            match &self.file_result {
                Some(FileQueryResult::Package(files)) => {
                    let matching: Vec<&String> = files
                        .files
                        .iter()
                        .filter(|path| filter.is_empty() || path.to_lowercase().contains(&filter))
                        .collect();
                    let rows: Vec<AnyElement> = matching
                        .iter()
                        .enumerate()
                        .map(|(ix, path)| {
                            let copy = (*path).clone();
                            gpui::div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    gpui::div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_sm()
                                        .text_color(theme.colors.fg_muted)
                                        .child((*path).clone()),
                                )
                                .child(CopyButton::new(
                                    ("copy-file-path", ix),
                                    copy,
                                ))
                                .into_any_element()
                        })
                        .collect();
                    let title = format!(
                        "{} · {} 个登记路径{}{}",
                        files.package,
                        files.files.len(),
                        if files.truncated {
                            "（已截断）"
                        } else {
                            ""
                        },
                        if filter.is_empty() {
                            String::new()
                        } else {
                            format!("，匹配 {} 条", matching.len())
                        }
                    );
                    let list_or_empty: AnyElement = if matching.is_empty() {
                        centered(
                            EmptyState::new(
                                "file-empty-filter",
                                IconName::Search,
                                "没有匹配该过滤词的路径",
                            )
                            .body("清空过滤词或换个关键词再试。")
                            .into_any_element(),
                        )
                    } else {
                        gpui::div()
                            .id("file-list-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .child(gpui::div().flex().flex_col().gap_0p5().children(rows))
                            .into_any_element()
                    };
                    gpui::div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            gpui::div()
                                .text_sm()
                                .text_color(theme.colors.fg)
                                .child(title),
                        )
                        .child(list_or_empty)
                        .into_any_element()
                }
                Some(FileQueryResult::Owners(owners)) => {
                    let matching: Vec<&String> = owners
                        .packages
                        .iter()
                        .filter(|pkg| filter.is_empty() || pkg.to_lowercase().contains(&filter))
                        .collect();
                    let packages = if owners.packages.is_empty() {
                        "没有已安装包登记此路径。".to_string()
                    } else if matching.is_empty() {
                        "没有匹配该过滤词的包。".to_string()
                    } else {
                        matching
                            .iter()
                            .map(|pkg| pkg.as_str())
                            .collect::<Vec<_>>()
                            .join("、")
                    };
                    gpui::div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            gpui::div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    gpui::div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_sm()
                                        .text_color(theme.colors.fg)
                                        .child(owners.path.clone()),
                                )
                                .child(CopyButton::new(
                                    "copy-owner-path",
                                    owners.path.clone(),
                                )),
                        )
                        .child(
                            gpui::div()
                                .text_sm()
                                .text_color(theme.colors.fg_muted)
                                .child(packages),
                        )
                        .when(!owners.extensions.diversions.is_empty(), |view| {
                            view.child(
                                gpui::div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .text_xs()
                                    .text_color(theme.colors.warning)
                                    .child("存在 dpkg diversion：")
                                    .children(owners.extensions.diversions.iter().map(|line| {
                                        gpui::div().child(line.clone()).into_any_element()
                                    })),
                            )
                        })
                        .into_any_element()
                }
                None => centered(
                    EmptyState::new("file-idle", IconName::Search, "查询包的登记文件")
                        .body("选择「按包」输入包名，或选择「按路径」输入绝对路径。")
                        .into_any_element(),
                ),
            }
        };

        gpui::div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_3()
            .pt_2()
            .child(
                gpui::div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(Heading::h2("文件归属查询"))
                    .child(
                        gpui::div()
                            .text_sm()
                            .text_color(theme.colors.fg_muted)
                            .child("只读查询 dpkg -L / dpkg -S，零提权。"),
                    ),
            )
            .child(
                gpui::div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_3()
                    .child(
                        SegmentedControl::new("file-mode", mode)
                            .segment("package", "按包", None)
                            .segment("path", "按路径", None)
                            .on_change(move |value, _, cx| {
                                let mode = if value.as_ref() == "path" {
                                    FileMode::Path
                                } else {
                                    FileMode::Package
                                };
                                mode_entity.update(cx, |this, cx| this.set_file_mode(mode, cx));
                            }),
                    )
                    .child(gpui::div().w(px(420.0)).child(Input::new(&self.file_input)))
                    .child(
                        Button::new("file-query", "查询")
                            .variant(ButtonVariant::Primary)
                            .disabled(self.file_loading)
                            .on_click(move |_, _, cx| {
                                query_entity.update(cx, |this, cx| this.run_file_query(cx));
                            }),
                    ),
            )
            .children(self.file_result.as_ref().map(|_| {
                gpui::div()
                    .w(px(420.0))
                    .child(Input::new(&self.file_filter))
                    .into_any_element()
            }))
            .child(body)
            .into_any_element()
    }

    fn render_history_page(&self, cx: &mut Context<Self>) -> AnyElement {
        gpui::div()
            .flex_1()
            .min_h_0()
            .child(panel(
                gpui::div()
                    .size_full()
                    .p_6()
                    .flex()
                    .flex_col()
                    .child(self.render_history(cx)),
                cx,
            ))
            .into_any_element()
    }

    fn render_files_page(&self, cx: &mut Context<Self>) -> AnyElement {
        gpui::div()
            .flex_1()
            .min_h_0()
            .child(panel(
                gpui::div()
                    .size_full()
                    .p_6()
                    .flex()
                    .flex_col()
                    .child(self.render_files(cx)),
                cx,
            ))
            .into_any_element()
    }

    fn render_dialogs(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut dialogs = Vec::new();
        if let Some(dialog) = self.render_preview_dialog(cx) {
            dialogs.push(dialog);
        }
        if let Some(dialog) = self.render_run_dialog(cx) {
            dialogs.push(dialog);
        }
        if let Some(dialog) = self.render_error_dialog(cx) {
            dialogs.push(dialog);
        }
        if let Some(dialog) = self.render_hold_dialog(cx) {
            dialogs.push(dialog);
        }
        if let Some(dialog) = self.render_confirm_dialog(cx) {
            dialogs.push(dialog);
        }
        if let Some(dialog) = self.render_settings_dialog(cx) {
            dialogs.push(dialog);
        }
        dialogs
    }
}

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let viewport = window.viewport_size();
        let narrow =
            std::env::var_os("APT_GUI_GPUI_NARROW").is_some() || viewport.width < px(900.0);
        // Keep the count beside the view switch at the minimum window width.
        let search_width = if viewport.width < px(700.0) {
            px(250.0)
        } else {
            px(SEARCH_WIDTH)
        };
        let is_dark = theme.is_dark();
        let bg = theme.colors.bg;
        let fg = theme.colors.fg;
        let fg_muted = theme.colors.fg_muted;
        let border = theme.colors.border;
        let warning_subtle = theme.colors.warning_subtle;
        let warning = theme.colors.warning;
        let radius_sm = theme.radius(ely_gpui_component::theme::Radius::Sm);
        let this = cx.entity();
        let settings_entity = this.clone();
        let nav_entity = this.clone();
        let next = if is_dark { Mode::Light } else { Mode::Dark };
        let calibration_warning = self
            .calibration
            .as_ref()
            .filter(|c| !c.upgradable_calibrated)
            .map(|c| {
                gpui::div()
                    .px_3()
                    .py_2()
                    .rounded(radius_sm)
                    .bg(warning_subtle)
                    .text_xs()
                    .text_color(warning)
                    .child(format!(
                        "「可升级」口径未与 apt 对齐：{}",
                        c.calibration_error.as_deref().unwrap_or("原因未知")
                    ))
                    .into_any_element()
            });
        let count_label = if self.loading {
            "加载中…".to_string()
        } else if self.load_error.is_some() {
            "数据不可用".to_string()
        } else {
            format!("共 {} 个包", self.total)
        };
        let upgrade_count = self
            .entries
            .iter()
            .filter(|entry| entry.status == PackageStatus::Upgradable)
            .count();
        // One primary per screen: when the detail pane shows 安装/升级, the
        // batch upgrade is no longer the screen's lead action.
        let detail_primary = self
            .selected
            .as_ref()
            .and_then(|name| self.entries.iter().find(|entry| &entry.name == name))
            .map(|entry| {
                entry.installed_version.is_none() || entry.status == PackageStatus::Upgradable
            })
            .or_else(|| {
                self.detail.as_ref().map(|detail| {
                    detail.entry.installed_version.is_none()
                        || detail.entry.status == PackageStatus::Upgradable
                })
            })
            .unwrap_or(false);
        let upgrade_label = if upgrade_count == 0 {
            "全部升级".to_string()
        } else {
            format!("全部升级（{upgrade_count}）")
        };
        let upgrade_level = if upgrade_count == 0 || detail_primary {
            BtnLevel::Secondary
        } else {
            BtnLevel::Primary
        };
        let danger = theme.colors.danger;
        let broken_warning = self
            .broken_report
            .as_ref()
            .filter(|report| report.has_broken)
            .map(|report| {
                gpui::div()
                    .px_3()
                    .py_2()
                    .text_xs()
                    .text_color(danger)
                    .child(format!(
                        "检测到 broken 包：{}{}",
                        report.detail,
                        if report.broken.is_empty() {
                            String::new()
                        } else {
                            format!("（{}）", report.broken.join("、"))
                        }
                    ))
                    .into_any_element()
            });
        let dialogs = self.render_dialogs(cx);
        let capture_this = this.clone();
        let capture_entries = self.entries.clone();
        let capture_selected = self.selected.clone();
        let capture_blocked = self.preview.is_some()
            || self.run.is_some()
            || self.settings_open
            || self.op_error.is_some()
            || self.hold_confirm.is_some()
            || self.confirm_action.is_some()
            || self.main_view != MainView::Packages;

        gpui::div()
            .id("app-root")
            .size_full()
            .capture_key_down(move |event, _, cx| {
                if capture_blocked {
                    return;
                }
                let key = event.keystroke.key.as_str();
                if key != "down" && key != "up" {
                    return;
                }
                if capture_entries.is_empty() {
                    return;
                }
                cx.stop_propagation();
                let current = capture_selected
                    .as_ref()
                    .and_then(|name| capture_entries.iter().position(|entry| &entry.name == name));
                let next = if key == "down" {
                    current
                        .map(|ix| (ix + 1).min(capture_entries.len().saturating_sub(1)))
                        .unwrap_or(0)
                } else {
                    current.map(|ix| ix.saturating_sub(1)).unwrap_or(0)
                };
                if let Some(entry) = capture_entries.get(next) {
                    let name = entry.name.clone();
                    capture_this.update(cx, |this, cx| this.select(name, cx));
                }
            })
            .child(
                FocusScope::new(&self.focus)
                    .root()
                    .size_full()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .p_6()
                    .bg(bg)
                    .text_color(fg)
                    .child(
                        gpui::div()
                            .flex()
                            .items_start()
                            .justify_between()
                            .gap_4()
                            .child(
                                gpui::div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(Heading::h1("APT 图形化包管理器")),
                            )
                            .child(
                                gpui::div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .justify_end()
                                    .gap_2()
                                    .child(
                                        SegmentedControl::new(
                                            "main-nav",
                                            main_view_key(self.main_view),
                                        )
                                        .segment("packages", "包管理", None)
                                        .segment("history", "历史", None)
                                        .segment("files", "文件归属", None)
                                        .on_change(
                                            move |value, _, cx| {
                                                let view = match value.as_ref() {
                                                    "history" => MainView::History,
                                                    "files" => MainView::Files,
                                                    _ => MainView::Packages,
                                                };
                                                nav_entity.update(cx, |this, cx| {
                                                    this.set_main_view(view, cx)
                                                });
                                            },
                                        ),
                                    )
                                    .child(
                                        level_button("settings", "设置", BtnLevel::Secondary)
                                            .on_click(move |_, _, cx| {
                                                settings_entity
                                                    .update(cx, |this, cx| this.open_settings(cx));
                                            }),
                                    )
                                    .child(
                                        level_button(
                                            "theme",
                                            if is_dark { "浅色" } else { "深色" },
                                            BtnLevel::Secondary,
                                        )
                                        .on_click(move |_, _, cx| Theme::set_mode(next, cx)),
                                    ),
                            ),
                    )
                    .child(
                        gpui::div().when(self.main_view == MainView::Packages, |parent| {
                            parent.child({
                                let search_view = this.clone();
                                gpui::div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_3()
                                    .child(
                                        gpui::div()
                                            .w(search_width)
                                            .child(SearchInput::new("search", &self.search)),
                                    )
                                    .child(
                                        SegmentedControl::new("view", view_key(self.view))
                                            .segment("all", "全部", None)
                                            .segment("installed", "已安装", None)
                                            .segment("upgradable", "可升级", None)
                                            .on_change(move |value, _, cx| {
                                                let view = parse_view(value);
                                                search_view
                                                    .update(cx, |this, cx| this.set_view(view, cx));
                                            }),
                                    )
                                    .child(
                                        gpui::div()
                                            .text_xs()
                                            .text_color(fg_muted)
                                            .child(count_label),
                                    )
                            })
                        }),
                    )
                    .child(
                        gpui::div().when(self.main_view == MainView::Packages, |parent| {
                            parent.child({
                                let disabled =
                                    self.busy || self.run.is_some() || self.preview.is_some();
                                let refresh = this.clone();
                                let upgrade_all = this.clone();
                                let dist_upgrade = this.clone();
                                let autoremove = this.clone();
                                let clean = this.clone();
                                gpui::div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        level_button("upgrade-all", upgrade_label, upgrade_level)
                                            .disabled(disabled)
                                            .on_click(move |_, _, cx| {
                                                upgrade_all.update(cx, |this, cx| {
                                                    this.begin_global(
                                                        TxnOp::Upgrade,
                                                        "升级全部可升级包",
                                                        cx,
                                                    )
                                                });
                                            }),
                                    )
                                    .child(
                                        level_button(
                                            "refresh-sources",
                                            "刷新源",
                                            BtnLevel::Secondary,
                                        )
                                        .disabled(disabled)
                                        .on_click(
                                            move |_, _, cx| {
                                                refresh.update(cx, |this, cx| {
                                                    this.start_run(RunKind::Refresh, cx)
                                                });
                                            },
                                        ),
                                    )
                                    .child(
                                        level_button(
                                            "dist-upgrade",
                                            "完整升级",
                                            BtnLevel::Secondary,
                                        )
                                        .disabled(disabled)
                                        .on_click(
                                            move |_, _, cx| {
                                                dist_upgrade.update(cx, |this, cx| {
                                                    this.begin_global(
                                                        TxnOp::DistUpgrade,
                                                        "完整升级（可能增删依赖）",
                                                        cx,
                                                    )
                                                });
                                            },
                                        ),
                                    )
                                    .child(
                                        level_button("autoremove", "自动清理", BtnLevel::Secondary)
                                            .disabled(disabled)
                                            .on_click(move |_, _, cx| {
                                                autoremove.update(cx, |this, cx| {
                                                    this.begin_global(
                                                        TxnOp::AutoRemove,
                                                        "自动移除孤儿依赖",
                                                        cx,
                                                    )
                                                });
                                            }),
                                    )
                                    .child(
                                        gpui::div()
                                            .flex()
                                            .items_center()
                                            .ml_2()
                                            .pl_3()
                                            .border_l_1()
                                            .border_color(border)
                                            .child(
                                                level_button(
                                                    "clean-cache",
                                                    "清理缓存",
                                                    BtnLevel::Secondary,
                                                )
                                                .disabled(disabled)
                                                .on_click(move |_, _, cx| {
                                                    clean.update(cx, |this, cx| {
                                                        this.confirm_clean(cx)
                                                    });
                                                }),
                                            ),
                                    )
                            })
                        }),
                    )
                    .children(calibration_warning)
                    .children(broken_warning)
                    .child(match self.main_view {
                        MainView::History => self.render_history_page(cx),
                        MainView::Files => self.render_files_page(cx),
                        MainView::Packages => {
                            if narrow {
                                if self.selected.is_some() {
                                    let this = cx.entity();
                                    gpui::div()
                                        .flex_1()
                                        .min_h_0()
                                        .child(panel(
                                            gpui::div()
                                                .size_full()
                                                .flex()
                                                .flex_col()
                                                .child(
                                                    gpui::div()
                                                        .flex()
                                                        .items_center()
                                                        .px_3()
                                                        .py_2()
                                                        .border_b_1()
                                                        .border_color(border)
                                                        .child(
                                                            level_button(
                                                                "back-to-list",
                                                                "← 返回列表",
                                                                BtnLevel::Tertiary,
                                                            )
                                                            .on_click(move |_, _, cx| {
                                                                this.update(cx, |this, cx| {
                                                                    this.back_to_list(cx)
                                                                });
                                                            }),
                                                        ),
                                                )
                                                .child(
                                                    gpui::div()
                                                        .id("detail-narrow-scroll")
                                                        .flex_1()
                                                        .min_h_0()
                                                        .overflow_y_scroll()
                                                        .child(self.render_detail(cx)),
                                                ),
                                            cx,
                                        ))
                                        .into_any_element()
                                } else {
                                    gpui::div()
                                        .flex_1()
                                        .min_h_0()
                                        .child(panel(self.render_list(cx), cx))
                                        .into_any_element()
                                }
                            } else {
                                let split_entity = cx.entity();
                                gpui::div()
                                    .flex_1()
                                    .min_h_0()
                                    .child(
                                        SplitPane::new("pkg-split", Axis::Horizontal, px(260.0))
                                            .sizes(&self.split_sizes)
                                            .pane(panel(
                                                gpui::div()
                                                    .size_full()
                                                    .min_w_0()
                                                    .flex()
                                                    .flex_col()
                                                    .child(self.render_list(cx)),
                                                cx,
                                            ))
                                            .pane(panel(
                                                gpui::div()
                                                    .id("detail-wide-scroll")
                                                    .size_full()
                                                    .min_h_0()
                                                    .overflow_y_scroll()
                                                    .child(self.render_detail(cx)),
                                                cx,
                                            ))
                                            .on_resize(move |sizes, _, cx| {
                                                let next = sizes.to_vec();
                                                split_entity.update(cx, |this, cx| {
                                                    this.split_sizes = next;
                                                    cx.notify();
                                                });
                                            }),
                                    )
                                    .into_any_element()
                            }
                        }
                    })
                    .children(dialogs),
            )
    }
}

fn centered(content: impl IntoElement) -> AnyElement {
    gpui::div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .child(content)
        .into_any_element()
}

fn status_label(status: PackageStatus) -> &'static str {
    match status {
        PackageStatus::Available => "可用",
        PackageStatus::Installed => "已安装",
        PackageStatus::Upgradable => "可升级",
    }
}

fn status_badge(status: PackageStatus) -> Badge {
    let tone = match status {
        PackageStatus::Available => Tone::Neutral,
        PackageStatus::Installed => Tone::Success,
        PackageStatus::Upgradable => Tone::Accent,
    };
    Badge::new(status_label(status)).tone(tone)
}

fn op_label(op: TxnOp) -> &'static str {
    match op {
        TxnOp::Install => "安装",
        TxnOp::Remove => "卸载",
        TxnOp::Purge => "清除",
        TxnOp::Upgrade => "升级",
        TxnOp::DistUpgrade => "完整升级",
        TxnOp::AutoRemove => "自动清理",
        TxnOp::Clean => "清理缓存",
    }
}

fn action_label(action: &str) -> &'static str {
    match action {
        "install" => "安装",
        "remove" => "卸载",
        "purge" => "清除",
        "upgrade" => "升级",
        _ => "变更",
    }
}

fn preview_stat(label: &'static str, value: String, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    gpui::div()
        .flex()
        .flex_col()
        .gap_0p5()
        .child(
            gpui::div()
                .text_xs()
                .text_color(theme.colors.fg_subtle)
                .child(label),
        )
        .child(
            gpui::div()
                .text_xs()
                .text_color(theme.colors.fg)
                .child(value),
        )
}

fn decode_data_url(url: &str) -> Option<Arc<Image>> {
    use base64::Engine as _;
    let payload = url.strip_prefix("data:")?;
    let (meta, data) = payload.split_once(',')?;
    let mime = meta.strip_suffix(";base64")?;
    let format = match mime {
        "image/png" => ImageFormat::Png,
        "image/jpeg" => ImageFormat::Jpeg,
        "image/webp" => ImageFormat::Webp,
        "image/gif" => ImageFormat::Gif,
        "image/svg+xml" => ImageFormat::Svg,
        "image/bmp" => ImageFormat::Bmp,
        "image/tiff" => ImageFormat::Tiff,
        "image/x-icon" | "image/vnd.microsoft.icon" => ImageFormat::Ico,
        _ => return None,
    };
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .ok()?;
    Some(Arc::new(Image::from_bytes(format, bytes)))
}

fn format_bytes(bytes: u64) -> String {
    if bytes == 0 {
        return "0 B".into();
    }
    let bytes = bytes as f64;
    if bytes < 1024.0 {
        format!("{:.0} B", bytes)
    } else if bytes < 1024.0 * 1024.0 {
        format!("{:.1} KB", bytes / 1024.0)
    } else if bytes < 1024.0 * 1024.0 * 1024.0 {
        format!("{:.1} MB", bytes / (1024.0 * 1024.0))
    } else {
        format!("{:.2} GB", bytes / (1024.0 * 1024.0 * 1024.0))
    }
}

fn format_delta(bytes: i64) -> String {
    let sign = if bytes > 0 {
        "+"
    } else if bytes < 0 {
        "-"
    } else {
        ""
    };
    format!("{sign}{}", format_bytes(bytes.unsigned_abs()))
}

fn new_local_id(prefix: &str) -> String {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    let seq = ID_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{millis}-{seq}")
}

fn parse_package_action(value: &str) -> Option<PackageAction> {
    match value {
        "install" => Some(PackageAction::Install),
        "remove" => Some(PackageAction::Remove),
        "purge" => Some(PackageAction::Purge),
        "upgrade" => Some(PackageAction::Upgrade),
        _ => None,
    }
}

fn trailing_badges(entry: &PackageEntry) -> AnyElement {
    let width = if entry.extensions.hold { 132.0 } else { 76.0 };
    gpui::div()
        .flex()
        .items_center()
        .justify_end()
        .gap_1()
        .w(px(width))
        .child(status_badge(entry.status))
        .when(entry.extensions.hold, |row| {
            row.child(Badge::new("已锁定").tone(Tone::Warning))
        })
        .into_any_element()
}

fn meta_item(label: &'static str, value: String, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    gpui::div()
        .w_full()
        .flex()
        .items_start()
        .gap_3()
        .child(
            gpui::div()
                .w(px(110.0))
                .flex_none()
                .text_xs()
                .text_color(theme.colors.fg_subtle)
                .child(label),
        )
        .child(
            gpui::div()
                .flex_1()
                .min_w_0()
                .text_sm()
                .text_color(theme.colors.fg)
                .child(value),
        )
}

fn homepage_section(homepage: Option<&str>, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let content = match homepage {
        Some(url) if url.starts_with("http://") || url.starts_with("https://") => {
            let url = url.to_string();
            Button::new("open-homepage", "打开主页")
                .variant(ButtonVariant::Link)
                .on_click(move |_, _, _| {
                    let _ = open::that(url.clone());
                })
                .into_any_element()
        }
        Some(url) => gpui::div()
            .text_sm()
            .text_color(theme.colors.fg)
            .child(url.to_string())
            .into_any_element(),
        None => gpui::div()
            .text_sm()
            .text_color(theme.colors.fg)
            .child("—")
            .into_any_element(),
    };
    gpui::div()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            gpui::div()
                .text_xs()
                .text_color(theme.colors.fg_subtle)
                .child("主页"),
        )
        .child(content)
}

fn detail_section(label: &'static str, value: String, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    gpui::div()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            gpui::div()
                .text_xs()
                .text_color(theme.colors.fg_subtle)
                .child(label),
        )
        .child(
            gpui::div()
                .text_sm()
                .text_color(theme.colors.fg)
                .child(value),
        )
}

fn format_size(kb: u64) -> String {
    if kb == 0 {
        return "—".into();
    }
    let bytes = kb as f64 * 1024.0;
    if bytes < 1024.0 * 1024.0 {
        format!("{:.0} KB", bytes / 1024.0)
    } else if bytes < 1024.0 * 1024.0 * 1024.0 {
        format!("{:.1} MB", bytes / (1024.0 * 1024.0))
    } else {
        format!("{:.2} GB", bytes / (1024.0 * 1024.0 * 1024.0))
    }
}

fn hold_label(hold: Option<bool>) -> String {
    match hold {
        Some(true) => "已锁定（只读）".into(),
        Some(false) => "未锁定".into(),
        None => "暂无法确认".into(),
    }
}

fn join_or_dash(items: &[String]) -> String {
    if items.is_empty() {
        "—".into()
    } else {
        items.join("、")
    }
}

fn view_key(view: ViewFilter) -> &'static str {
    match view {
        ViewFilter::All => "all",
        ViewFilter::Installed => "installed",
        ViewFilter::Upgradable => "upgradable",
    }
}

fn parse_view(value: &SharedString) -> ViewFilter {
    parse_view_str(value.as_ref())
}

fn parse_view_str(value: &str) -> ViewFilter {
    match value {
        "all" => ViewFilter::All,
        "upgradable" => ViewFilter::Upgradable,
        _ => ViewFilter::Installed,
    }
}

fn main_view_key(view: MainView) -> &'static str {
    match view {
        MainView::Packages => "packages",
        MainView::History => "history",
        MainView::Files => "files",
    }
}
