//! MOD-Core：IPC 只读命令层（对应系分 IF-01 / IF-02）
//!
//! 只做：参数校验、调用 Backend、序列化返回。
//! 不含任何 apt 细节（apt 细节在 AptBackend）。

use tauri::State;

use crate::apt_backend::AptBackend;
use crate::backend::{is_valid_pkg_name, Backend, ViewFilter};
use crate::model::{PackageDetail, Page, PackageEntry, Transaction, TxnOp};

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

/// 生成事务唯一 id（DATA-03.txn_id）
///
/// 无需额外依赖：用纳秒时间戳 + 进程号组合，单进程内唯一且可读。
pub(crate) fn new_txn_id() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("txn-{}-{}", std::process::id(), nanos)
}

/// 前端传入的操作字符串 → TxnOp 枚举
///
/// 白名单式映射：非法/未知值直接报错，不静默兜底（写操作不可含糊）。
fn parse_txn_op(s: &str) -> Result<TxnOp, String> {
    match s {
        "install" => Ok(TxnOp::Install),
        "remove" => Ok(TxnOp::Remove),
        "purge" => Ok(TxnOp::Purge),
        other => Err(format!("未知的操作类型: {other}")),
    }
}

/// IF-03：预演写操作，返回待确认的事务（state=pending，不改系统）
///
/// 参数：op（install/remove/purge）、packages（包名列表，可为多包）。
#[tauri::command]
pub fn resolve_changes(
    state: State<AptBackend>,
    op: String,
    packages: Vec<String>,
) -> Result<Transaction, String> {
    let op = parse_txn_op(&op)?;
    if packages.is_empty() {
        return Err("未指定任何包".into());
    }
    state.resolve_changes(op, &packages)
}

/// IF-04：执行已确认的事务（M3 降权跑通，提权留 M5）
///
/// 参数：txn（resolve 返回的完整事务对象，含 txn_id 与变更集）。
#[tauri::command]
pub fn apply_transaction(
    state: State<AptBackend>,
    txn: Transaction,
) -> Result<Transaction, String> {
    if !is_valid_pkg_name(&txn.txn_id) && !txn.txn_id.starts_with("txn-") {
        return Err("非法的事务 id".into());
    }
    state.apply_transaction(&txn)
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
    fn parse_view_filter_mapping() {
        assert_eq!(parse_view_filter("all"), ViewFilter::All);
        assert_eq!(parse_view_filter("installed"), ViewFilter::Installed);
        assert_eq!(parse_view_filter("upgradable"), ViewFilter::Upgradable);
        // 未知值兜底为 All
        assert_eq!(parse_view_filter("whatever"), ViewFilter::All);
        assert_eq!(parse_view_filter(""), ViewFilter::All);
    }
}
