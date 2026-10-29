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
    PackageDetail, PackageEntry, Page, PackageStatus, SourceRefresh, Transaction, TxnOp, TxnState,
};
use crate::txn_parser::{equivalent_command, parse_dry_run, parse_update_output};

/// apt 后端，持有一个只读索引
#[derive(Clone)]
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
        // 升级/全系统升级/autoremove 可为空包名（全系统语义）
        if !matches!(op, TxnOp::Upgrade | TxnOp::DistUpgrade | TxnOp::AutoRemove) {
            validate_pkg_names(packages)?;
        }
        // clean 豁免预览：不产生变更集
        if op.is_preview_exempt() {
            return Err("clean 不参与变更预览，请直接执行".into());
        }
        let out = self.run_dry_run(op, packages)?;
        let parsed = parse_dry_run(&out);

        let txn_id = crate::commands::new_txn_id();
        Ok(Transaction {
            txn_id,
            op,
            packages: packages.to_vec(),
            changes: parsed.changes,
            download_bytes: parsed.download_bytes,
            net_disk_delta: parsed.net_disk_delta,
            equivalent_cmd: Some(equivalent_command(op, packages)),
            state: TxnState::Pending,
        })
    }

    fn apply_transaction(&self, txn: &Transaction) -> Result<Transaction, String> {
        // 直接用事务记录的操作类型与原始包名执行（不再从变更集反推），
        // 对齐 DEC-05"apply 用用户确认的操作"。clean 豁免预览，直接执行。
        if txn.op.is_preview_exempt() {
            return self.run_clean();
        }
        if txn.changes.is_empty() {
            return Err("事务没有变更，无可执行".into());
        }

        // —— Q6 一致性校验：re-resolve 并与 pending 对比 ——
        self.re_resolve_guard(txn)?;

        // 执行：apt-get {op} -y {packages}
        let mut cmd = Self::apt_cmd();
        cmd.arg(txn.op.to_string())
            .arg("-y")
            .args(&txn.packages)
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

    /// 刷新包索引（IF-05，AC-FR10-01）：`apt update`，逐源返回结果。
    ///
    /// 解析 apt update 输出，按源拆分成功/失败/耗时。M4 降权执行（可能权限受限）。
    fn refresh_lists(&self) -> Result<Vec<SourceRefresh>, String> {
        let mut cmd = Self::apt_cmd();
        cmd.arg("update")
            .arg("-o")
            .arg("Dir::Etc::sourcelist=/dev/null")
            .arg("-o")
            .arg("Dir::Etc::sourceparts=/etc/apt/sources.list.d")
            .stdin(std::process::Stdio::null());
        let start = std::time::Instant::now();
        let out = cmd.output().map_err(|e| format!("执行 apt update 失败: {e}"))?;
        let elapsed_ms = start.elapsed().as_millis() as u64;
        let output = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let sources = parse_update_output(&output, elapsed_ms, out.status.success());
        Ok(sources)
    }
}

impl AptBackend {
    /// 清理 apt 缓存（FR-11 clean，豁免预览）：`apt-get clean`。
    fn run_clean(&self) -> Result<Transaction, String> {
        let mut cmd = Self::apt_cmd();
        cmd.arg("clean").stdin(std::process::Stdio::null());
        let out = cmd.output().map_err(|e| format!("执行 apt clean 失败: {e}"))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr).to_string();
            return Err(format!("apt clean 失败: {}", stderr.trim()));
        }
        Ok(Transaction {
            txn_id: crate::commands::new_txn_id(),
            op: TxnOp::Clean,
            packages: Vec::new(),
            changes: Vec::new(),
            download_bytes: 0,
            net_disk_delta: 0,
            equivalent_cmd: Some("apt-get clean".to_string()),
            state: TxnState::Done,
        })
    }

    /// Q6 一致性：apply 前重新 resolve 并与 pending 的变更集 diff。
    ///
    /// 若不一致（预览后系统状态已变），返回错误提示重新预览。
    fn re_resolve_guard(&self, txn: &Transaction) -> Result<(), String> {
        // 用事务记录的 op 与原始包名重新 dry-run
        let fresh = self.run_dry_run(txn.op, &txn.packages).map_err(|e| {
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn txn_op_removal_classification_includes_autoremove() {
        assert!(TxnOp::AutoRemove.is_removal());
        assert!(!TxnOp::Upgrade.is_removal());
        assert!(!TxnOp::Clean.is_removal());
    }

    #[test]
    fn txn_op_preview_exempt_only_clean() {
        assert!(TxnOp::Clean.is_preview_exempt());
        assert!(!TxnOp::Upgrade.is_preview_exempt());
        assert!(!TxnOp::AutoRemove.is_preview_exempt());
    }

    #[test]
    fn txn_op_high_risk_only_distupgrade() {
        assert!(TxnOp::DistUpgrade.is_high_risk());
        assert!(!TxnOp::Upgrade.is_high_risk());
    }

    #[test]
    fn txn_op_display_strings() {
        assert_eq!(TxnOp::Upgrade.to_string(), "upgrade");
        assert_eq!(TxnOp::DistUpgrade.to_string(), "dist-upgrade");
        assert_eq!(TxnOp::AutoRemove.to_string(), "autoremove");
        assert_eq!(TxnOp::Clean.to_string(), "clean");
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
