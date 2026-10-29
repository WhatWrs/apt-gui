//! MOD-Core：IPC 只读命令层（对应系分 IF-01 / IF-02）
//!
//! 只做：参数校验、调用 Backend、序列化返回。
//! 不含任何 apt 细节（apt 细节在 AptBackend）。

use tauri::State;

use crate::apt_backend::AptBackend;
use crate::backend::{Backend, ViewFilter};
use crate::model::{PackageDetail, Page, PackageEntry};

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

/// 包名是否合法（防注入白名单）
///
/// apt 包名仅含 `[a-zA-Z0-9+.-]`，且须以字母或数字开头。
/// 排除空串与纯点串（`.` / `..`）——它们虽含合法字符但不是有效包名。
fn is_valid_pkg_name(name: &str) -> bool {
    if name.is_empty() || name == "." || name == ".." {
        return false;
    }
    let first_ok = name
        .chars()
        .next()
        .map(|c| c.is_ascii_alphanumeric())
        .unwrap_or(false);
    first_ok
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c))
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
