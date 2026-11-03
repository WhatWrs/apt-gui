//! MOD-Core：IPC 只读命令层（对应系分 IF-01 / IF-02）
//!
//! 只做：参数校验、调用 Backend、序列化返回。
//! 不含任何 apt 细节（apt 细节在 AptBackend）。

use tauri::{AppHandle, Emitter, State};

use crate::apt_backend::AptBackend;
use crate::backend::{
    is_valid_pkg_name, is_valid_pkg_spec, validate_file_query_path, Backend, ViewFilter,
};
use crate::model::{
    BrokenReport, FileOwners, HistoryEntry, PackageDetail, PackageEntry, PackageFiles, Page,
    SourceRefresh, Transaction, TxnOp, WriteError,
};
use crate::settings::{AppSettings, SettingsStore};

/// 实时输出事件名（FR-07 / FLOW-01，Rust emit `txn://output` → UI 逐行滚动显示）
pub(crate) const EVENT_OUTPUT: &str = "txn://output";

/// 前端传入的视图筛选字符串 → ViewFilter 枚举
fn parse_view_filter(s: &str) -> ViewFilter {
    match s {
        "installed" => ViewFilter::Installed,
        "upgradable" => ViewFilter::Upgradable,
        _ => ViewFilter::All,
    }
}

/// IF-01：搜索包（分页）
///
/// 参数：query（子串）、view（all/installed/upgradable）、offset、limit
#[tauri::command]
pub fn search_packages(
    state: State<AptBackend>,
    query: String,
    view: String,
    offset: usize,
    limit: usize,
) -> Result<Page<PackageEntry>, String> {
    let filter = parse_view_filter(&view);
    let limit = limit.clamp(1, 1000);
    state.search_packages(&query, filter, offset, limit)
}

/// IF-02：获取包详情
#[tauri::command]
pub fn get_package_detail(
    state: State<AptBackend>,
    name: String,
) -> Result<PackageDetail, String> {
    if !is_valid_pkg_name(&name) {
        return Err("非法的包名".into());
    }
    state.get_package_detail(&name)
}

/// IF-08：查看已安装包登记的文件/目录清单（FR-14）。
///
/// `dpkg -L` 可能耗时数十毫秒到数秒，必须放到阻塞线程池，避免卡住 UI。
#[tauri::command]
pub async fn list_package_files(
    state: State<'_, AptBackend>,
    name: String,
) -> Result<PackageFiles, String> {
    let name = name.trim().to_string();
    if !is_valid_pkg_spec(&name) {
        return Err("非法的包名".into());
    }
    let backend = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || backend.list_package_files(&name))
        .await
        .map_err(|e| format!("文件清单任务失败: {e}"))?
}

/// IF-09：反查某绝对路径由哪些已安装包登记（FR-14）。
#[tauri::command]
pub async fn find_file_owners(
    state: State<'_, AptBackend>,
    path: String,
) -> Result<FileOwners, String> {
    validate_file_query_path(&path)?;
    let backend = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || backend.find_file_owners(&path))
        .await
        .map_err(|e| format!("文件归属查询任务失败: {e}"))?
}

/// 生成事务唯一 id（DATA-03.txn_id）
///
/// 无需额外依赖：用纳秒时间戳 + 进程号组合，单进程内唯一且可读。
pub(crate) fn new_txn_id() -> String {
    format!("txn-{}-{}", std::process::id(), now_unix_nanos())
}

/// 当前时间的 ISO 8601 字符串（用于审计记录时间戳）。
///
/// 避免额外依赖 chrono：用系统时钟的 unix 秒 + 微秒，输出固定前缀格式
/// `YYYY-MM-DDTHH:MM:SS`（UTC 近似，仅用于排序与展示，无需时区精确）。
/// 前端历史页按此排序，故必须可与 history.log 时间戳做字符串比较——
/// ISO 前缀 `YYYY-MM-DD...` 与 history.log 的 `YYYY-MM-DD  HH:MM:SS` 首 10 位同构。
pub(crate) fn now_iso() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (days, rem) = (secs / 86400, secs % 86400);
    let (y, m, d) = civil_from_days(days);
    let (hh, mm, ss) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}")
}

/// 公历日（自 1970-01-01 起天数）→ (年, 月, 日)。Howard Hinnant 算法。
fn civil_from_days(days: u64) -> (u64, u64, u64) {
    let z = days as i64 + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y as u64, m as u64, d as u64)
}

fn now_unix_nanos() -> u128 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

/// 前端传入的操作字符串 → TxnOp 枚举
///
/// 白名单式映射：非法/未知值直接报错，不静默兜底（写操作不可含糊）。
fn parse_txn_op(s: &str) -> Result<TxnOp, String> {
    match s {
        "install" => Ok(TxnOp::Install),
        "remove" => Ok(TxnOp::Remove),
        "purge" => Ok(TxnOp::Purge),
        "upgrade" => Ok(TxnOp::Upgrade),
        "dist-upgrade" => Ok(TxnOp::DistUpgrade),
        "autoremove" => Ok(TxnOp::AutoRemove),
        "clean" => Ok(TxnOp::Clean),
        other => Err(format!("未知的操作类型: {other}")),
    }
}

/// 需要用户显式指定包的操作：install/remove/purge/upgrade(单包)
fn needs_packages(op: TxnOp) -> bool {
    // upgrade 可为空（全系统）也可指定单包；dist-upgrade/autoremove/clean 为空或全系统。
    // 判据：install/remove/purge 必须显式给包。
    matches!(op, TxnOp::Install | TxnOp::Remove | TxnOp::Purge)
}

/// IF-03：预演写操作，返回待确认的事务（state=pending，不改系统）
///
/// 参数：op（install/remove/purge/upgrade/dist-upgrade/autoremove）、packages（可为空=全系统）。
/// clean 豁免预览（无变更集），直接执行。
///
/// **必须 async**：`resolve_changes` 会同步 fork apt 子进程（实测 1.5~2s），
/// 若用同步 `fn`，Tauri 会在主线程执行，阻塞整个 UI——弹窗会等 apt 算完才渲染。
/// 改成 async + `spawn_blocking`，把阻塞调用放到线程池，UI 即时响应。
#[tauri::command]
pub async fn resolve_changes(
    state: State<'_, AptBackend>,
    op: String,
    packages: Vec<String>,
) -> Result<Transaction, String> {
    let op = parse_txn_op(&op)?;
    if needs_packages(op) && packages.is_empty() {
        return Err("未指定任何包".into());
    }
    let backend = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || backend.resolve_changes(op, &packages))
        .await
        .map_err(|e| format!("预演任务失败: {e}"))?
}

/// 校验前端生成的 run_id（US-UIR-05b）。
///
/// 只允许 `[A-Za-z0-9-]`、非空、≤64。run_id 仅用于把取消请求绑定到本次执行，
/// 不参与命令拼接；此处与 priv_proxy 双重校验，命令层尽早给出可读错误。
fn validate_run_id(run_id: &str) -> Result<(), WriteError> {
    if run_id.is_empty()
        || run_id.len() > 64
        || !run_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        return Err(WriteError::Failed {
            message: "非法的 run_id".into(),
        });
    }
    Ok(())
}

/// IF-05：刷新包索引（FR-10，逐源返回结果）。
///
/// 经提权执行（写 lists 需 root）；实时输出逐行 emit `txn://output`。
/// `run_id` 由前端生成，用于把「取消执行」绑定到本次运行（US-UIR-05b）。
#[tauri::command]
pub async fn refresh_lists(
    state: State<'_, AptBackend>,
    app: AppHandle,
    run_id: String,
) -> Result<Vec<SourceRefresh>, WriteError> {
    validate_run_id(&run_id)?;
    let backend = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        backend.refresh_lists(&run_id, &mut |line: &str| {
            let _ = app.emit(EVENT_OUTPUT, line);
        })
    })
    .await
    .map_err(|e| WriteError::Failed { message: format!("刷新任务失败: {e}") })?
}

/// IF-04：执行已确认的事务（M5 起经提权 + 实时反馈）。
///
/// 参数：txn（resolve 返回的完整事务对象，含 txn_id 与变更集）；
/// `run_id` 用于绑定「取消执行」请求（US-UIR-05b）。
/// 实时输出逐行 emit `txn://output`（FR-07）。
/// 失败返回结构化 [`WriteError`]：前端按 `kind` 分支
/// （busy/lockheld/previewdrifted/cancelled/failed）。
#[tauri::command]
pub async fn apply_transaction(
    state: State<'_, AptBackend>,
    app: AppHandle,
    txn: Transaction,
    run_id: String,
) -> Result<Transaction, WriteError> {
    if !is_valid_pkg_name(&txn.txn_id) && !txn.txn_id.starts_with("txn-") {
        return Err(WriteError::Failed {
            message: "非法的事务 id".into(),
        });
    }
    validate_run_id(&run_id)?;
    let backend = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        backend.apply_transaction(&txn, &run_id, &mut |line: &str| {
            let _ = app.emit(EVENT_OUTPUT, line);
        })
    })
    .await
    .map_err(|e| WriteError::Failed { message: format!("执行任务失败: {e}") })?
}

/// US-UIR-05b：请求中断当前执行。
///
/// 只向 `run_id` 匹配的执行发送取消信号；`Ok(false)` 表示通道已关闭
/// （执行已结束，取消无意义但不算失败）。
#[tauri::command]
pub fn cancel_run(state: State<'_, AptBackend>, run_id: String) -> Result<bool, String> {
    if run_id.is_empty()
        || run_id.len() > 64
        || !run_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        return Err("非法的 run_id".into());
    }
    state.cancel_run(&run_id)
}

/// IF-06：读取包管理历史（FR-08）。
///
/// 只读、零提权。合并系统 apt 历史日志与本工具自建审计，按时间倒序返回 `limit` 条。
#[tauri::command]
pub fn get_history(state: State<'_, AptBackend>, limit: usize) -> Result<Vec<HistoryEntry>, String> {
    let limit = limit.clamp(1, 500);
    state.get_history(limit)
}

/// IF-07：检测 broken 包（NFR-06 / FLOW-03）。
///
/// 启动及写操作前调用；检出 broken 时前端应提示修复入口，拒绝新写事务。
#[tauri::command]
pub fn detect_broken(state: State<'_, AptBackend>) -> Result<BrokenReport, String> {
    state.detect_broken()
}

/// UI-R3 / US-UIR-02：读取 UI 偏好设置。
///
/// 轻量读操作（读本地 JSON 文件），同步命令即可。文件缺失/损坏回退默认值。
#[tauri::command]
pub fn get_settings(state: State<'_, SettingsStore>) -> AppSettings {
    state.load()
}

/// UI-R3 / US-UIR-02：保存 UI 偏好设置。
///
/// 校验 `default_view` 取值（白名单），非法值拒绝写入。原子写落盘。
#[tauri::command]
pub fn set_settings(
    state: State<'_, SettingsStore>,
    settings: AppSettings,
) -> Result<(), String> {
    // 白名单校验：只接受三视图取值，避免脏数据污染偏好
    match settings.default_view.as_str() {
        "all" | "installed" | "upgradable" => {}
        other => return Err(format!("非法的默认视图: {other}")),
    }
    state.save(&settings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_pkg_names() {
        for ok in ["bash", "libc6", "0ad-data", "firefox-esr", "libstdc++6", "python3.12"] {
            assert!(is_valid_pkg_name(ok), "应合法: {ok}");
        }
    }

    #[test]
    fn rejects_invalid_pkg_names() {
        for bad in [
            "",
            ".",
            "..",
            "rm -rf",
            "a;b",
            "pkg name",
            "-leading-dash",
            "x' OR '1",
            "a/b",
        ] {
            assert!(!is_valid_pkg_name(bad), "应非法: {bad}");
        }
    }

    #[test]
    fn parse_txn_op_mapping() {
        assert_eq!(parse_txn_op("install").unwrap(), TxnOp::Install);
        assert_eq!(parse_txn_op("remove").unwrap(), TxnOp::Remove);
        assert_eq!(parse_txn_op("purge").unwrap(), TxnOp::Purge);
        assert_eq!(parse_txn_op("upgrade").unwrap(), TxnOp::Upgrade);
        assert_eq!(parse_txn_op("dist-upgrade").unwrap(), TxnOp::DistUpgrade);
        assert_eq!(parse_txn_op("autoremove").unwrap(), TxnOp::AutoRemove);
        assert_eq!(parse_txn_op("clean").unwrap(), TxnOp::Clean);
        assert!(parse_txn_op("hack").is_err());
    }

    #[test]
    fn needs_packages_gating() {
        assert!(needs_packages(TxnOp::Install));
        assert!(needs_packages(TxnOp::Remove));
        assert!(!needs_packages(TxnOp::Upgrade)); // 可为空=全系统
        assert!(!needs_packages(TxnOp::DistUpgrade));
        assert!(!needs_packages(TxnOp::AutoRemove));
        assert!(!needs_packages(TxnOp::Clean));
    }

    #[test]
    fn parse_view_filter_mapping() {
        assert_eq!(parse_view_filter("all"), ViewFilter::All);
        assert_eq!(parse_view_filter("installed"), ViewFilter::Installed);
        assert_eq!(parse_view_filter("upgradable"), ViewFilter::Upgradable);
        // 未知值兜底为 All
        assert_eq!(parse_view_filter("whatever"), ViewFilter::All);
        assert_eq!(parse_view_filter(""), ViewFilter::All);
    }

    #[test]
    fn civil_from_days_known_epochs() {
        // 1970-01-01 = 0
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        // 2000-01-01 = 10957
        assert_eq!(civil_from_days(10957), (2000, 1, 1));
        // 2026-10-29（UTC 历日，算法为 UTC 基准）
        assert_eq!(civil_from_days(20755), (2026, 10, 29));
    }

    #[test]
    fn now_iso_has_expected_shape() {
        let iso = now_iso();
        // `YYYY-MM-DDTHH:MM:SS`，共 19 字符
        assert_eq!(iso.len(), 19);
        assert_eq!(&iso[4..5], "-");
        assert_eq!(&iso[7..8], "-");
        assert_eq!(&iso[10..11], "T");
    }
}
