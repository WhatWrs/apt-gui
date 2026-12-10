//! 第一阶段只读数据层。
//!
//! 只暴露 `search` / `detail` 两个只读调用；不触碰事务、提权、审计或设置写入。
//! `AptBackend::new` 会读取本机包索引并调用只读的 `apt list` / `apt-mark showhold`
//! 校准口径；`AuditStore` 只保存路径，本轮不会落盘。

use std::path::PathBuf;
use std::sync::Arc;

use apt_gui_lib::apt_backend::AptBackend;
use apt_gui_lib::backend::{
    Backend, SearchMode, ViewFilter, is_valid_pkg_spec, validate_file_query_path,
};
use apt_gui_lib::model::{
    BrokenReport, FileOwners, HistoryEntry, PackageDetail, PackageEntry, PackageFiles, Page,
    SourceRefresh, Transaction, TxnOp, WriteError,
};
use apt_gui_lib::polkit_session::Retention;
use apt_gui_lib::settings::{AppSettings, SettingsStore};

#[derive(Clone)]
pub struct DataService {
    backend: Arc<AptBackend>,
    retention: Retention,
    settings: SettingsStore,
}

impl DataService {
    /// 构造只读 + 写操作后端。失败时返回可展示给用户的原因，不降级成空数据。
    pub fn open() -> Result<Self, String> {
        if std::env::var_os("APT_GUI_GPUI_FORCE_ERROR").is_some() {
            return Err("模拟的数据源不可用（APT_GUI_GPUI_FORCE_ERROR=1）".into());
        }
        let dir = data_dir();
        let settings = SettingsStore::new(dir.clone());
        let loaded = settings.load();
        let retention = Retention::new(loaded.auth_keep_minutes);
        let backend = AptBackend::new(dir, retention.clone())?;
        Ok(Self {
            backend: Arc::new(backend),
            retention,
            settings,
        })
    }

    /// 读取现有应用的 UI 偏好（与 Tauri 应用共用同一数据目录）。
    pub fn settings(&self) -> AppSettings {
        self.settings.load()
    }

    /// 保存 UI 偏好，并同步 polkit 授权保持时长。
    pub fn save_settings(&self, settings: &AppSettings) -> Result<(), String> {
        self.settings.save(settings)?;
        self.retention.set_minutes(settings.auth_keep_minutes);
        Ok(())
    }

    /// 搜索 + 视图筛选。第一阶段一次取回全部匹配行，交给虚拟列表渲染。
    pub fn search(
        &self,
        query: &str,
        mode: SearchMode,
        view: ViewFilter,
    ) -> Result<Page<PackageEntry>, String> {
        self.backend
            .search_packages(query, mode, view, 0, usize::MAX)
    }

    /// 按包名取详情。
    pub fn detail(&self, name: &str) -> Result<PackageDetail, String> {
        self.backend.get_package_detail(name)
    }

    /// 包的桌面图标（data URL）；无图标返回 None。
    pub fn package_icon(&self, name: &str) -> Result<Option<String>, String> {
        self.backend.package_icon(name)
    }

    /// 预演写操作（dry-run，不修改系统）。第二阶段开始使用。
    pub fn resolve(&self, op: TxnOp, packages: &[String]) -> Result<Transaction, String> {
        self.backend.resolve_changes(op, packages)
    }

    /// 执行已确认的事务。实时输出经 `on_output` 回传。
    pub fn apply(
        &self,
        txn: &Transaction,
        run_id: &str,
        on_output: &mut dyn FnMut(&str),
    ) -> Result<Transaction, WriteError> {
        self.backend.apply_transaction(txn, run_id, on_output)
    }

    /// 刷新软件源索引。
    pub fn refresh(
        &self,
        run_id: &str,
        on_output: &mut dyn FnMut(&str),
    ) -> Result<Vec<SourceRefresh>, WriteError> {
        self.backend.refresh_lists(run_id, on_output)
    }

    /// 锁定 / 解除锁定单个包。
    pub fn hold(
        &self,
        name: &str,
        hold: bool,
        run_id: &str,
        on_output: &mut dyn FnMut(&str),
    ) -> Result<Option<bool>, WriteError> {
        self.backend.set_package_hold(name, hold, run_id, on_output)
    }

    /// 请求中断当前执行。
    pub fn cancel(&self, run_id: &str) -> Result<bool, String> {
        self.backend.cancel_run(run_id)
    }

    /// 检测 broken 包（只读）。
    pub fn detect_broken(&self) -> Result<BrokenReport, String> {
        self.backend.detect_broken()
    }

    /// 历史记录（只读）。
    pub fn history(&self, limit: usize) -> Result<Vec<HistoryEntry>, String> {
        self.backend.get_history(limit)
    }

    /// 包的登记文件清单（只读）。
    pub fn package_files(&self, package: &str) -> Result<PackageFiles, String> {
        let package = package.trim();
        if !is_valid_pkg_spec(package) {
            return Err(format!("非法的包规格：{package}"));
        }
        self.backend.list_package_files(package)
    }

    /// 路径的所属包（只读）。
    pub fn file_owners(&self, path: &str) -> Result<FileOwners, String> {
        let path = path.trim();
        validate_file_query_path(path)?;
        self.backend.find_file_owners(path)
    }
}

/// 与现有 Tauri 应用一致的数据目录（Linux）。
fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_DATA_HOME") {
        return PathBuf::from(dir).join("org.aptgui.app");
    }
    let home = std::env::var_os("HOME").unwrap_or_default();
    PathBuf::from(home).join(".local/share/org.aptgui.app")
}

/// 启动时读取默认主题，避免先闪一下深色再切浅色。
pub fn saved_theme() -> Option<String> {
    Some(SettingsStore::new(data_dir()).load().default_theme)
}
