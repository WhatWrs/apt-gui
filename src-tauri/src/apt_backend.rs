//! AptBackend：apt 后端实现（对应系分 AptBackend）
//!
//! 把中立的 [`Backend`] trait 调用翻译为 apt 具体语义。
//! M1 阶段只实现只读能力，写能力（resolve/apply）属 M3+。

use std::sync::Arc;

use crate::backend::{Backend, ViewFilter};
use crate::index::PackageIndex;
use crate::model::{PackageDetail, PackageEntry, Page, PackageStatus};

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
