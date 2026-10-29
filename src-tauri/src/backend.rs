//! Backend trait：发行版中立的包管理后端契约（对应系分 Backend(trait)）
//!
//! 设计约束（NFR-10 / OI-06）：此接口**不得内嵌 apt 专有概念**。
//! 未来接入第二个后端（如 dnf）时，核心接口改动数必须为 0——
//! 只需新增一个 `impl Backend` 适配器。
//!
//! M1 阶段只交付**只读**能力（IF-01 search / IF-02 get_detail）。
//! 写能力（resolve/apply）属 M3+，届时再扩展本 trait。

use crate::model::{PackageDetail, PackageEntry, Page, PackageStatus};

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
    /// `query` 为子串匹配（名称或描述）；`filter` 限定安装状态视图。
    fn search_packages(
        &self,
        query: &str,
        filter: ViewFilter,
        offset: usize,
        limit: usize,
    ) -> Result<Page<PackageEntry>, String>;

    /// 获取包详情（对应 IF-02）
    fn get_package_detail(&self, name: &str) -> Result<PackageDetail, String>;

    /// 由名称取安装状态（内部便捷）
    fn package_status(&self, name: &str) -> PackageStatus;
}
