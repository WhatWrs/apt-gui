//! Backend trait：发行版中立的包管理后端契约（对应系分 Backend(trait)）
//!
//! 设计约束（NFR-10 / OI-06）：此接口**不得内嵌 apt 专有概念**。
//! 未来接入第二个后端（如 dnf）时，核心接口改动数必须为 0——
//! 只需新增一个 `impl Backend` 适配器。
//!
//! M1 交付只读能力（IF-01 search / IF-02 get_detail）。
//! M3 扩展写能力（IF-03 resolve / IF-04 apply），见 [`Backend::resolve_changes`]。
//!
//! **M3 边界**：`apply_transaction` 本期**不提权**（降权以普通用户 fork apt，
//! 真实装/卸可能因权限失败，但流程、错误码完整）。提权在 M5 引入。

use crate::model::{
    BrokenReport, FileOwners, HistoryEntry, PackageDetail, PackageEntry, PackageFiles, Page,
    PackageStatus, SourceRefresh, Transaction, TxnOp, WriteError,
};

/// 搜索字段：包名、描述，或两者。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SearchMode {
    Name,
    Description,
    #[default]
    Both,
}

/// 包名是否合法（防注入白名单）
///
/// apt 包名仅含 `[a-zA-Z0-9+.-]`，且须以字母或数字开头。
/// 排除空串与纯点串（`.` / `..`）——它们虽含合法字符但不是有效包名。
///
/// 供 command 层与 apt_backend 层共用：任何拼进 apt 命令的包名必须先过此关。
pub fn is_valid_pkg_name(name: &str) -> bool {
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

/// 校验一组包名，返回第一个非法包名
pub fn validate_pkg_names(packages: &[String]) -> Result<(), String> {
    for p in packages {
        if !is_valid_pkg_name(p) {
            return Err(format!("非法的包名: {p}"));
        }
    }
    Ok(())
}

/// 包规格是否合法：`name` 或 `name:arch`（如 `libgl1:amd64`）。
///
/// 多架构包必须保留 `:arch`，否则 `dpkg -L` 会因歧义失败。
/// 这里不复用/放宽 [`is_valid_pkg_name`]，避免写路径接受带冒号的包名。
pub fn is_valid_pkg_spec(spec: &str) -> bool {
    match spec.split_once(':') {
        None => is_valid_pkg_name(spec),
        Some((name, arch)) => {
            is_valid_pkg_name(name)
                && !arch.is_empty()
                && arch.len() <= 32
                && arch
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-')
        }
    }
}

/// 文件归属查询的路径校验（FR-14 / IF-09）。
///
/// 只接受绝对路径；拒绝通配符与控制字符，避免把 dpkg 的 pattern 语法
/// 暴露给用户，也避免把多行/终端控制序列带进 UI。
pub fn validate_file_query_path(path: &str) -> Result<(), String> {
    if path.is_empty() {
        return Err("请输入要查询的绝对路径".into());
    }
    if path.len() > 4096 {
        return Err("路径过长（最多 4096 字节）".into());
    }
    if !path.starts_with('/') {
        return Err("请输入以 / 开头的绝对路径".into());
    }
    if path.chars().any(char::is_control) {
        return Err("路径不能包含控制字符".into());
    }
    if path
        .chars()
        .any(|c| matches!(c, '*' | '?' | '[' | ']' | '\\'))
    {
        return Err("路径不支持通配符或转义字符（* ? [ ] \\）".into());
    }
    Ok(())
}

/// 列表视图筛选
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewFilter {
    /// 全部（已安装 + 可用 + 可升级）
    All,
    /// 仅已安装
    Installed,
    /// 仅可升级
    Upgradable,
}

/// 只读后端契约
///
/// 实现方（如 [`crate::apt_backend::AptBackend`]）负责把中立调用
/// 翻译为具体包管理器的命令与解析。
pub trait Backend: Send + Sync {
    /// 搜索包，返回分页摘要（对应 IF-01）。
    ///
    /// `query` 为正则表达式（大小写不敏感）；`mode` 限定匹配包名/描述；
    /// `filter` 限定安装状态视图。正则无效时返回错误。
    fn search_packages(
        &self,
        query: &str,
        mode: SearchMode,
        filter: ViewFilter,
        offset: usize,
        limit: usize,
    ) -> Result<Page<PackageEntry>, String>;

    /// 获取包详情（对应 IF-02）
    fn get_package_detail(&self, name: &str) -> Result<PackageDetail, String>;

    /// 由名称取安装状态（内部便捷）
    fn package_status(&self, name: &str) -> PackageStatus;

    /// 预演一次写操作，返回变更集（对应 IF-03 resolve_changes）。
    ///
    /// `op` 为中立操作（install/remove/purge），`packages` 为包名列表。
    /// 后端用 dry-run 预演并解析为 [`Transaction`]（state=pending），**不改系统状态**。
    fn resolve_changes(&self, op: TxnOp, packages: &[String]) -> Result<Transaction, String>;

    /// 执行一次已确认的事务（对应 IF-04 apply_transaction）。
    ///
    /// 入参为 resolve 生成的 [`Transaction`]（含 txn_id 与变更集）。
    /// `run_id` 由调用方生成，用于把「取消请求」绑定到本次执行（US-UIR-05b）。
    /// **实时反馈**：执行期间的 stdout 逐行经 `on_output` 回调（FR-07），
    /// 供命令层转成 `txn://output` 事件推给 UI。成功返回 state=done 的事务，
    /// 失败返回结构化 [`WriteError`]（M6：可区分 Busy/LockHeld/Cancelled/真实失败）。
    /// M5 起经提权（pkexec + helper）root 执行。
    fn apply_transaction(
        &self,
        txn: &Transaction,
        run_id: &str,
        on_output: &mut dyn FnMut(&str),
    ) -> Result<Transaction, WriteError>;

    /// 刷新包索引（对应 IF-05 refresh_lists，FR-10）。
    ///
    /// 逐源返回刷新结果，前端可据此展示哪些源成功/失败。不改已装包，仅刷新候选索引。
    /// 经提权执行（写 lists 需要 root），实时输出逐行经 `on_output` 回调。
    /// `run_id` 语义同 [`Backend::apply_transaction`]。
    /// M6 起返回结构化 [`WriteError`]（Busy/LockHeld 走等待-取消 UI）。
    fn refresh_lists(
        &self,
        run_id: &str,
        on_output: &mut dyn FnMut(&str),
    ) -> Result<Vec<SourceRefresh>, WriteError>;

    /// 检测 broken 包（对应 IF-07 detect_broken，NFR-06 / FLOW-03）。
    ///
    /// 返回是否检出 broken 及修复入口提示。启动及应用写操作前调用，
    /// 检出 broken 时应拒绝发起新写事务。只读，不走写锁。
    fn detect_broken(&self) -> Result<BrokenReport, String>;

    /// 读取包管理历史（对应 IF-06 get_history，FR-08）。
    ///
    /// 只读、零提权：合并系统 apt 历史日志（如 history.log，发行版具体来源由
    /// 实现方决定）与本工具自建审计，按时间倒序返回。`limit` 限制返回条数。
    /// 类型 [`HistoryEntry`] 发行版中立（NFR-10 / OI-06）。
    fn get_history(&self, limit: usize) -> Result<Vec<HistoryEntry>, String>;

    /// 查询已安装包登记的文件/目录清单（IF-08，FR-14）。
    ///
    /// 只读、零提权；`package` 可为 `name` 或 `name:arch`。
    /// 返回的是登记路径，不保证当前存在。
    fn list_package_files(&self, package: &str) -> Result<PackageFiles, String>;

    /// 查询某绝对路径由哪些已安装包登记（IF-09，FR-14）。
    ///
    /// 只读、零提权；无匹配返回空 `packages`，不视为错误。
    fn find_file_owners(&self, path: &str) -> Result<FileOwners, String>;
}

#[cfg(test)]
mod validation_tests {
    use super::*;

    #[test]
    fn valid_file_query_paths() {
        assert!(validate_file_query_path("/usr/bin/bash").is_ok());
        assert!(validate_file_query_path("/usr/share/doc/foo bar").is_ok());
        assert!(validate_file_query_path("/").is_ok());
    }

    #[test]
    fn rejects_relative_and_glob_paths() {
        assert!(validate_file_query_path("").is_err());
        assert!(validate_file_query_path("usr/bin/bash").is_err());
        assert!(validate_file_query_path("*").is_err());
        assert!(validate_file_query_path("/usr/*").is_err());
        assert!(validate_file_query_path("/usr/bin/?").is_err());
        assert!(validate_file_query_path("/usr/bin/[a]").is_err());
        assert!(validate_file_query_path("/a\\b").is_err());
        assert!(validate_file_query_path("/a\nb").is_err());

        let too_long = format!("/{}", "a".repeat(4096));
        assert!(validate_file_query_path(&too_long).is_err());
    }

    #[test]
    fn valid_pkg_specs() {
        assert!(is_valid_pkg_spec("bash"));
        assert!(is_valid_pkg_spec("libc6:amd64"));
        assert!(is_valid_pkg_spec("mesa-vulkan-drivers:i386"));
        assert!(is_valid_pkg_spec("libstdc++6"));
    }

    #[test]
    fn rejects_invalid_pkg_specs() {
        assert!(!is_valid_pkg_spec(""));
        assert!(!is_valid_pkg_spec(":amd64"));
        assert!(!is_valid_pkg_spec("pkg:"));
        assert!(!is_valid_pkg_spec("pkg:amd64:extra"));
        assert!(!is_valid_pkg_spec("pkg:amd64/x"));
        assert!(!is_valid_pkg_spec("rm -rf"));
        assert!(!is_valid_pkg_spec("-x"));
        assert!(!is_valid_pkg_spec("."));
        assert!(!is_valid_pkg_spec(".."));
    }
}
