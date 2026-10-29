//! AptBackend：apt 后端实现（对应系分 AptBackend）
//!
//! 把中立的 [`Backend`] trait 调用翻译为 apt 具体语义。
//! M1 实现只读能力（search/get_detail）；M3 扩展写能力（resolve/apply）。
//!
//! # 安全执行（不可协商）
//! - 一律走 `std::process::Command::arg()` **数组**传参，**禁止 shell 拼接**
//! - 包名先过 [`validate_pkg_names`] 白名单
//! - 强制 `LC_ALL=C` 保证 dry-run 输出英文、可稳定解析
//!
//! # M3 边界
//! `apply_transaction` 本期**不提权**：以普通用户 fork `apt-get` 实际执行，
//! 真实装/卸可能因缺 root 而失败，但流程、错误码完整。提权在 M5 引入。

use std::process::Command;
use std::sync::Arc;

use crate::backend::{validate_pkg_names, Backend, ViewFilter};
use crate::index::PackageIndex;
use crate::model::{
    PackageDetail, PackageEntry, Page, PackageStatus, Transaction, TxnOp, TxnState,
};
use crate::txn_parser::{equivalent_command, parse_dry_run};

/// apt 后端，持有一个只读索引
pub struct AptBackend {
    index: Arc<PackageIndex>,
}

impl AptBackend {
    /// 从真实文件系统构建
    pub fn new() -> Result<Self, String> {
        let index = PackageIndex::from_fs(
            "/var/lib/dpkg/status",
            "/var/lib/apt/lists",
            debian_arch(),
        )?;
        Ok(Self {
            index: Arc::new(index),
        })
    }

    /// 从合成数据构建（供测试）
    #[cfg(test)]
    pub fn new_from_raw(
        status: Vec<crate::parser::RawPackage>,
        lists: Vec<crate::parser::RawPackage>,
    ) -> Self {
        Self {
            index: Arc::new(PackageIndex::from_raw(status, lists)),
        }
    }

    /// 构造 apt-get 命令（数组传参，禁 shell；强制 LC_ALL=C）
    fn apt_cmd() -> Command {
        let mut cmd = Command::new("apt-get");
        cmd.env("LC_ALL", "C");
        cmd
    }

    /// 跑一次 dry-run（预演），返回 stdout；失败返回错误信息。
    fn run_dry_run(&self, op: TxnOp, packages: &[String]) -> Result<String, String> {
        validate_pkg_names(packages)?;
        let mut cmd = Self::apt_cmd();
        cmd.arg(op.to_string())
            .arg("-s")
            .args(packages)
            .stdin(std::process::Stdio::null());
        let out = cmd.output().map_err(|e| format!("执行 apt 失败: {e}"))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr).to_string();
            return Err(format!("apt 预演失败: {}", stderr.trim()));
        }
        Ok(String::from_utf8_lossy(&out.stdout).to_string())
    }
}

impl Backend for AptBackend {
    fn search_packages(
        &self,
        query: &str,
        filter: ViewFilter,
        offset: usize,
        limit: usize,
    ) -> Result<Page<PackageEntry>, String> {
        Ok(self.index.search(query, filter, offset, limit))
    }

    fn get_package_detail(&self, name: &str) -> Result<PackageDetail, String> {
        self.index
            .detail(name)
            .ok_or_else(|| format!("未找到包: {name}"))
    }

    fn package_status(&self, name: &str) -> PackageStatus {
        self.index
            .detail(name)
            .map(|d| d.entry.status)
            .unwrap_or(PackageStatus::Available)
    }

    fn resolve_changes(&self, op: TxnOp, packages: &[String]) -> Result<Transaction, String> {
        validate_pkg_names(packages)?;
        let out = self.run_dry_run(op, packages)?;
        let parsed = parse_dry_run(&out);

        let txn_id = crate::commands::new_txn_id();
        Ok(Transaction {
            txn_id,
            changes: parsed.changes,
            download_bytes: parsed.download_bytes,
            net_disk_delta: parsed.net_disk_delta,
            equivalent_cmd: Some(equivalent_command(op, packages)),
            state: TxnState::Pending,
        })
    }

    fn apply_transaction(&self, txn: &Transaction) -> Result<Transaction, String> {
        // 由变更集还原出要操作的包与动作（取用户请求的主包；M3 简化）
        // 注：变更集含连带包，但 apply 只需针对用户选中的主包执行，
        // apt 会自动处理连带依赖。这里取 changes 里用户请求的包。
        if txn.changes.is_empty() {
            return Err("事务没有变更，无可执行".into());
        }
        // 从等效命令还原操作与包（更稳妥：重新 resolve 一次确认，见 Q6）
        // M3 简化：基于 changes 首包的 action 推断，但 actions 可能混合。
        // 采用最稳妥方式：重新 resolve 并 diff（apply 一致性，Q6）。

        // —— Q6 一致性校验：re-resolve 并与 pending 对比 ——
        self.re_resolve_guard(txn)?;

        // 提取要实际执行的 (op, packages)
        let op = Self::op_for_changes(&txn.changes)?;
        let packages: Vec<String> = Self::primary_packages(&txn.changes);

        let mut cmd = Self::apt_cmd();
        // 非交互确认，避免等待输入
        cmd.arg(op.to_string())
            .arg("-y")
            .args(&packages)
            .stdin(std::process::Stdio::null());
        let out = cmd.output().map_err(|e| format!("执行 apt 失败: {e}"))?;

        let mut result = txn.clone();
        if out.status.success() {
            result.state = TxnState::Done;
            Ok(result)
        } else {
            result.state = TxnState::Failed;
            let stderr = String::from_utf8_lossy(&out.stderr).to_string();
            Err(format!("apt 执行失败: {}", stderr.trim()))
        }
    }
}

impl AptBackend {
    /// Q6 一致性：apply 前重新 resolve 并与 pending 的变更集 diff。
    ///
    /// 若不一致（预览后系统状态已变），返回错误提示重新预览。
    fn re_resolve_guard(&self, txn: &Transaction) -> Result<(), String> {
        let op = Self::op_for_changes(&txn.changes)?;
        let packages = Self::primary_packages(&txn.changes);
        let fresh = self.run_dry_run(op, &packages).map_err(|e| {
            format!("预览后系统状态可能已变化，请重新预览。({e})")
        })?;
        let fresh_parsed = parse_dry_run(&fresh);

        // 对比变更集（包名 + 动作）是否一致
        let old: Vec<(String, String)> = txn
            .changes
            .iter()
            .map(|c| (c.pkg.clone(), c.action.clone()))
            .collect();
        let new: Vec<(String, String)> = fresh_parsed
            .changes
            .iter()
            .map(|c| (c.pkg.clone(), c.action.clone()))
            .collect();
        if old != new {
            return Err("预览后系统状态可能已变化，请重新预览。".into());
        }
        Ok(())
    }

    /// 由变更集推断操作类型（安装为主 install，删除为主 remove/purge）
    fn op_for_changes(changes: &[crate::model::Change]) -> Result<TxnOp, String> {
        let removal = changes
            .iter()
            .filter(|c| c.action == "remove" || c.action == "purge")
            .count();
        let install = changes
            .iter()
            .filter(|c| c.action == "install" || c.action == "upgrade")
            .count();
        if removal > 0 && install == 0 {
            // 删除操作，看是否 purge
            if changes.iter().any(|c| c.action == "purge") {
                Ok(TxnOp::Purge)
            } else {
                Ok(TxnOp::Remove)
            }
        } else if install > 0 && removal == 0 {
            Ok(TxnOp::Install)
        } else {
            Err("变更集混合安装与删除，暂不支持单事务混操作".into())
        }
    }

    /// 提取主包：优先取用户请求变更里 install/remove 的核心包。
    /// M3 简化：取第一个非 Conf 的变更包。
    fn primary_packages(changes: &[crate::model::Change]) -> Vec<String> {
        changes
            .iter()
            .map(|c| c.pkg.clone())
            .collect::<Vec<_>>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Change;

    fn change(action: &str) -> Change {
        Change {
            pkg: "p".into(),
            action: action.into(),
            from_ver: None,
            to_ver: None,
        }
    }

    #[test]
    fn op_for_install_detected() {
        let changes = vec![change("install"), change("install")];
        assert_eq!(AptBackend::op_for_changes(&changes).unwrap(), TxnOp::Install);
    }

    #[test]
    fn op_for_upgrade_treated_as_install() {
        let changes = vec![change("upgrade")];
        assert_eq!(AptBackend::op_for_changes(&changes).unwrap(), TxnOp::Install);
    }

    #[test]
    fn op_for_remove_detected() {
        let changes = vec![change("remove"), change("remove")];
        assert_eq!(AptBackend::op_for_changes(&changes).unwrap(), TxnOp::Remove);
    }

    #[test]
    fn op_for_purge_detected() {
        let changes = vec![change("purge"), change("remove")];
        assert_eq!(AptBackend::op_for_changes(&changes).unwrap(), TxnOp::Purge);
    }

    #[test]
    fn op_for_mixed_rejected() {
        let changes = vec![change("install"), change("remove")];
        assert!(AptBackend::op_for_changes(&changes).is_err());
    }

    #[test]
    fn op_for_empty_rejected() {
        assert!(AptBackend::op_for_changes(&[]).is_err());
    }
}

/// Rust 架构名 → Debian 架构名映射
///
/// `std::env::consts::ARCH` 返回编译目标架构（x86_64 / aarch64 等），
/// 而 apt lists 文件名用的是 Debian arch 名（amd64 / arm64）。需转换。
pub fn debian_arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        "x86" => "i386",
        "arm" => "armhf",
        other => other,
    }
}
