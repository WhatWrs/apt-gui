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

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, RwLock};

use crate::apt_query::{self, AptQueryOutcome};
use crate::audit::AuditStore;
use crate::backend::{
    is_valid_pkg_spec, validate_file_query_path, validate_pkg_names, Backend, SearchMode,
    ViewFilter,
};
use crate::history::parse_history_log;
use crate::icons;
use crate::index::PackageIndex;
use crate::lock::LockGuard;
use crate::model::{
    AuditRecord, BrokenReport, FileOwners, FileQueryExtensions, HistoryEntry, PackageDetail,
    PackageEntry, PackageFiles, Page, PackageStatus, SourceRefresh, Transaction, TxnOp, TxnState,
    WriteError,
};
use crate::polkit_session::Retention;
use crate::priv_proxy::{self, RunRegistry};
use crate::txn_parser::{equivalent_command, parse_dry_run, parse_update_output};
use crate::volume;

/// apt 后端，持有可重载的索引
#[derive(Clone)]
pub struct AptBackend {
    /// 索引本体不可变；写操作成功后**整体替换** `Arc`，读路径只持极短读锁。
    index: Arc<RwLock<Arc<PackageIndex>>>,
    /// 应用层全局事务锁（M6-1），覆盖 apply/refresh/clean 的执行段
    lock: LockGuard,
    /// 自建运行审计（M6-3），持久化到应用数据目录
    audit: AuditStore,
    /// 当前执行注册表（US-UIR-05b）：取消请求按 run_id 精确投递
    runs: RunRegistry,
    /// F4：polkit 临时授权保持策略，每次提权执行后按设置对账
    retention: Retention,
}

impl AptBackend {
    /// 从真实文件系统构建。
    ///
    /// `data_dir`：应用数据目录（Linux 下 `~/.local/share/<identifier>/`），
    /// 审计记录持久化于此（用户运行期可写，**不需要 root**）。
    pub fn new(data_dir: PathBuf, retention: Retention) -> Result<Self, String> {
        let mut index = PackageIndex::from_fs(
            "/var/lib/dpkg/status",
            "/var/lib/apt/lists",
            debian_arch(),
        )?;
        // 启动期校准：apt 是「可升级」的唯一权威。失败不阻断启动——
        // 索引退回版本比较，并在列表响应里带上「口径未校验」标志。
        // 这里没有输出通道，警告由 UInt 通过 Page.extensions 呈现。
        let _ = calibrate(&mut index);
        // 口径没校准成功时，至少把 hold 标记补上，保证列表行仍能显示锁定状态。
        if !index.is_calibrated() {
            if let Ok(held) = apt_query::held_packages() {
                index.apply_held(&held);
            }
        }
        Ok(Self {
            index: Arc::new(RwLock::new(Arc::new(index))),
            lock: LockGuard::default(),
            audit: AuditStore::new(data_dir),
            runs: RunRegistry::default(),
            retention,
        })
    }

    /// 取当前索引快照（读锁只持有到 clone 完成）。
    fn snapshot(&self) -> Arc<PackageIndex> {
        self.index
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// 写操作后重建索引。失败保留旧索引并向前端输出警告，**不得清空列表**。
    fn reload_index(&self, on_output: &mut dyn FnMut(&str)) {
        match PackageIndex::from_fs(
            "/var/lib/dpkg/status",
            "/var/lib/apt/lists",
            debian_arch(),
        ) {
            Ok(mut fresh) => {
                // 写操作后系统状态已变，可升级口径必须重新问 apt。
                // 问不到就降级并显式标注，绝不把版本比较的结果当真。
                if let Err(reason) = calibrate(&mut fresh) {
                    on_output(&format!(
                        "[警告] 可升级口径未与 apt 对齐（{reason}），本次按版本号推断"
                    ));
                    // hold 与可升级口径是两次独立查询：前者成功就先把锁标记补上，
                    // 否则列表会在口径校准失败时丢掉「已锁定」提示。
                    if let Ok(held) = apt_query::held_packages() {
                        fresh.apply_held(&held);
                    }
                }
                let mut guard = self.index.write().unwrap_or_else(|e| e.into_inner());
                *guard = Arc::new(fresh);
            }
            Err(e) => on_output(&format!("[警告] 包索引重载失败，仍使用旧索引：{e}")),
        }
    }

    /// 解析包的程序图标（FR-UXF-05）。
    ///
    /// 后端**不缓存 data URL**：前端 `packageIcons.ts` 已按包名去重缓存，
    /// 这里再存一份只会让同一张大 base64 字符串在内存里出现两次。
    /// 安装/卸载后前端会主动作废对应包名，下次调用自然读到新文件。
    pub fn package_icon(&self, name: &str) -> Result<Option<String>, String> {
        Ok(icons::package_icon(name, debian_arch()))
    }

    /// 从合成数据构建（供测试）
    #[cfg(test)]
    pub fn new_from_raw(
        status: Vec<crate::parser::RawPackage>,
        lists: Vec<crate::parser::RawPackage>,
    ) -> Self {
        let dir = std::env::temp_dir().join(format!("aptgui-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        Self {
            index: Arc::new(RwLock::new(Arc::new(PackageIndex::from_raw(status, lists)))),
            lock: LockGuard::default(),
            audit: AuditStore::new(dir),
            runs: RunRegistry::default(),
            retention: Retention::disabled(),
        }
    }

    /// 落一条审计记录（成败均落，失败带错误码）。失败不阻断主流程，仅记录。
    fn audit(&self, txn_id: &str, actor: &str, op: &str, result: &str, error_code: Option<String>) {
        let rec = AuditRecord {
            txn_id: txn_id.to_string(),
            ts: now_iso(),
            actor: actor.to_string(),
            op: op.to_string(),
            result: result.to_string(),
            error_code,
        };
        let _ = self.audit.record(&rec);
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
        mode: SearchMode,
        filter: ViewFilter,
        offset: usize,
        limit: usize,
    ) -> Result<Page<PackageEntry>, String> {
        self.snapshot()
            .search_with_mode(query, mode, filter, offset, limit)
    }

    fn get_package_detail(&self, name: &str) -> Result<PackageDetail, String> {
        let mut detail = self
            .snapshot()
            .detail(name)
            .ok_or_else(|| format!("未找到包: {name}"))?;

        // apt-cache show / policy 是只读补充；失败时保留索引字段，不阻断详情。
        if let Ok(info) = crate::apt_query::show_package(name, &detail.entry.version) {
            if let Some(value) = info.architecture {
                detail.architecture = Some(value);
            }
            if let Some(value) = info.priority {
                detail.priority = Some(value);
            }
            if let Some(value) = info.source_package {
                detail.source_package = Some(value);
            }
            if !info.tags.is_empty() {
                detail.tags = info.tags;
            }
            if let Some(value) = info.download_size {
                detail.download_size = Some(value);
            }
            if let Some(value) = info.description.filter(|value| !value.trim().is_empty()) {
                detail.description = Some(value);
            }
            if !info.repository_sources.is_empty() {
                detail.repository_sources = info.repository_sources;
            }
        }

        Ok(detail)
    }

    fn package_status(&self, name: &str) -> PackageStatus {
        self.snapshot()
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
        let mut parsed = parse_dry_run(&out);

        // apt 3.0.3 的 -s 不输出体积行，此时用 apt-cache / dpkg-query 估算。
        // 任一数据缺失则保持"未知"，不伪造 0。
        let mut download_known = parsed.download_known;
        let mut disk_known = parsed.disk_known;
        if parsed.changes.is_empty() {
            download_known = true;
            disk_known = true;
        } else if !download_known || !disk_known {
            let est = volume::estimate(&parsed.changes);
            if !download_known {
                if let Some(v) = est.download_bytes {
                    parsed.download_bytes = v;
                    download_known = true;
                }
            }
            if !disk_known {
                if let Some(v) = est.net_disk_delta {
                    parsed.net_disk_delta = v;
                    disk_known = true;
                }
            }
        }

        let txn_id = new_txn_id();
        Ok(Transaction {
            txn_id,
            op,
            packages: packages.to_vec(),
            has_essential_removal: Transaction::compute_has_essential_removal(&parsed.changes),
            changes: parsed.changes,
            download_bytes: parsed.download_bytes,
            net_disk_delta: parsed.net_disk_delta,
            download_known,
            disk_known,
            equivalent_cmd: Some(equivalent_command(op, packages)),
            state: TxnState::Pending,
        })
    }

    fn apply_transaction(
        &self,
        txn: &Transaction,
        run_id: &str,
        on_output: &mut dyn FnMut(&str),
    ) -> Result<Transaction, WriteError> {
        // 直接用事务记录的操作类型与原始包名执行（不再从变更集反推），
        // 对齐 DEC-05"apply 用用户确认的操作"。clean 豁免预览，直接执行。
        if txn.op.is_preview_exempt() {
            return self.run_clean(txn, run_id, on_output);
        }
        if txn.changes.is_empty() {
            return Err(WriteError::Failed {
                message: "事务没有变更，无可执行".into(),
            });
        }

        // —— Q6 一致性校验：re-resolve 并与 pending 对比（不持锁，见 FLOW-01 两阶段）——
        self.re_resolve_guard(txn)
            .map_err(|e| WriteError::Failed { message: e })?;

        // —— NFR-06：执行前再检一次 broken，防止在损坏状态下继续写 ——
        let broken = self
            .detect_broken()
            .map_err(|e| WriteError::Failed { message: e })?;
        if broken.has_broken {
            return Err(WriteError::Failed {
                message: format!(
                    "检测到 broken packages，已拒绝执行。请先修复：{}",
                    broken.detail
                ),
            });
        }

        // —— M6 两阶段锁：探测外部持锁（不持锁）→ 取全局锁 → 提权执行 → 落审计 → 释放 ——
        self.run_write_locked(
            &txn.op.to_string(),
            &txn.packages,
            txn,
            run_id,
            on_output,
        )
    }

    /// 刷新包索引（IF-05，AC-FR10-01）：`apt update`，逐源返回结果。
    ///
    /// 解析 apt update 输出，按源拆分成功/失败/耗时。走全局写锁（Busy 拒绝并发）。
    fn refresh_lists(
        &self,
        run_id: &str,
        on_output: &mut dyn FnMut(&str),
    ) -> Result<Vec<SourceRefresh>, WriteError> {
        let start = std::time::Instant::now();
        // —— M6 两阶段锁：探测外部 + 取全局锁 ——
        let _guard = self.acquire_write_lock()?;

        let mut collected: Vec<String> = Vec::new();
        // apt update 经提权执行（写 /var/lib/apt/lists 需 root）。
        // 实时输出既逐行回调给 UI，也收集起来用于逐源解析。
        let outcome = priv_proxy::execute_privileged(&self.runs, run_id, "update", &[], |line| {
            collected.push(line.to_string());
            on_output(line);
        });
        // F4：执行已结束，按设置处理这次授权（0 分钟立即撤销，1–4 分钟起计时）
        self.retention.after_run();
        let cancelled = matches!(&outcome, Ok(o) if o.cancelled);
        // 审计：refresh 也是写操作，成败均落一条（update 无 txn_id，用即时 id）
        self.audit(
            &new_txn_id(),
            "gui",
            "update",
            if cancelled {
                "cancelled"
            } else if outcome.is_ok() {
                "done"
            } else {
                "failed"
            },
            outcome.as_ref().err().cloned(),
        );
        // 索引重建放在释放全局写锁之后（避免持锁做磁盘 IO）。
        // update 即使中断/失败也可能已写入部分 lists，重载反映真实状态。
        drop(_guard);
        self.reload_index(on_output);
        if cancelled {
            // 中断后仍把已收集的行返回给调用方解析？不——中断意味着结果是残缺的，
            // 展示"部分源成功"会误导用户以为刷新完成，交给前端走中断流程。
            return Err(WriteError::Cancelled {
                message: "已按请求中断刷新。包索引可能未完整更新。".into(),
            });
        }
        let elapsed_ms = start.elapsed().as_millis() as u64;
        // update 即使某源失败（Err:），apt 退出码也可能非 0；此时 execute_privileged 返回 Err。
        // 但我们仍想展示逐源结果，故统一按"收集到的输出"解析，并把整体 ok 定为执行是否成功。
        let overall_ok = outcome.is_ok();
        let output = collected.join("\n");
        let sources = parse_update_output(&output, elapsed_ms, overall_ok);
        Ok(sources)
    }

    /// 读取历史（IF-06，FR-08）：合并 history.log 与本工具审计，按时间倒序。
    ///
    /// 只读、零提权（history.log 0644 普通用户可读；审计在应用数据目录）。
    fn get_history(&self, limit: usize) -> Result<Vec<HistoryEntry>, String> {
        // 1) 系统 apt 历史日志（Debian 发行版具体来源；若文件缺失则为空）
        let system = match std::fs::read_to_string("/var/log/apt/history.log") {
            Ok(contents) => parse_history_log(&contents),
            Err(_) => Vec::new(),
        };
        // 2) 本工具自建审计
        let audit = self.audit.read_all();
        Ok(merge_history_entries(system, audit, limit))
    }


    fn detect_broken(&self) -> Result<BrokenReport, String> {
        AptBackend::detect_broken(self)
    }

    fn list_package_files(&self, package: &str) -> Result<PackageFiles, String> {
        if !is_valid_pkg_spec(package) {
            return Err(format!("非法的包名: {package}"));
        }

        let out = run_dpkg(&["-L", "--", package])?;
        if out.status.success() {
            let (files, truncated) = parse_package_files(&String::from_utf8_lossy(&out.stdout));
            return Ok(PackageFiles {
                package: package.to_string(),
                files,
                truncated,
            });
        }

        let stderr = String::from_utf8_lossy(&out.stderr);
        if is_not_installed_stderr(&stderr) {
            return Err(format!("包 {package} 未安装，无法列出文件。"));
        }

        // 多架构同名包：裸名无法确定实例，回退到本机架构再试一次。
        if is_ambiguous_stderr(&stderr) && !package.contains(':') {
            let spec = format!("{package}:{}", debian_arch());
            let retry = run_dpkg(&["-L", "--", spec.as_str()])?;
            if retry.status.success() {
                let (files, truncated) =
                    parse_package_files(&String::from_utf8_lossy(&retry.stdout));
                return Ok(PackageFiles {
                    package: spec,
                    files,
                    truncated,
                });
            }
            let retry_err = String::from_utf8_lossy(&retry.stderr);
            return Err(format!(
                "包 {package} 有多个已安装架构实例，本机架构 {spec} 查询也失败：{}",
                retry_err.trim()
            ));
        }

        Err(format!("读取文件清单失败: {}", stderr.trim()))
    }

    fn find_file_owners(&self, path: &str) -> Result<FileOwners, String> {
        validate_file_query_path(path)?;
        let out = run_dpkg(&["-S", "--", path])?;
        let stdout = String::from_utf8_lossy(&out.stdout);
        let owners = parse_file_owners(&stdout, path);

        if out.status.success() {
            return Ok(owners);
        }

        let stderr = String::from_utf8_lossy(&out.stderr);
        if is_no_match_stderr(&stderr) {
            // 无匹配不是错误：返回空结果，前端展示空态。
            return Ok(owners);
        }
        Err(format!("查询文件归属失败: {}", stderr.trim()))
    }
}

impl AptBackend {
    /// 请求中断当前执行（US-UIR-05b）。
    ///
    /// 只向 **run_id 匹配**的 helper 控制通道写入 `CANCEL`——
    /// 晚到的取消不会误伤下一次执行。`Ok(false)` 表示通道已关闭
    /// （helper 已退出，取消自然失效，不算错误）。
    pub fn cancel_run(&self, run_id: &str) -> Result<bool, String> {
        self.runs.cancel(run_id)
    }

    /// 清理 apt 缓存（FR-11 clean，豁免预览）：`apt-get clean`，经提权执行，走全局写锁。
    fn run_clean(
        &self,
        txn_in: &Transaction,
        run_id: &str,
        on_output: &mut dyn FnMut(&str),
    ) -> Result<Transaction, WriteError> {
        let mut txn = txn_in.clone();
        if txn.txn_id.is_empty() {
            txn.txn_id = new_txn_id();
        }
        let _guard = self.acquire_write_lock()?;
        let outcome = priv_proxy::execute_privileged(
            &self.runs,
            run_id,
            &txn.op.to_string(),
            &txn.packages,
            |line| on_output(line),
        );
        self.retention.after_run();
        if matches!(&outcome, Ok(o) if o.cancelled) {
            self.audit(&txn.txn_id, "gui", "clean", "cancelled", None);
            return Err(WriteError::Cancelled {
                message: "已按请求中断清理。缓存可能只清理了一部分。".into(),
            });
        }
        let err = outcome.as_ref().err().cloned();
        self.audit(
            &txn.txn_id,
            "gui",
            "clean",
            if err.is_none() { "done" } else { "failed" },
            err.clone(),
        );
        if let Some(e) = err {
            return Err(WriteError::Failed { message: e });
        }
        txn.state = TxnState::Done;
        Ok(txn)
    }

    /// F3：锁定/解除锁定单个包（`apt-mark hold|unhold`）。
    ///
    /// 豁免预览（没有变更清单），但属于真正的写操作：探测外部锁 → 取全局锁 →
    /// 提权执行 → 释放 → 重载索引 → 复核 → 审计。复核是必要的：apt-mark 对
    /// 「匹配不到」也可能返回 0，只看退出码会把「什么都没做」当成成功。
    pub fn set_package_hold(
        &self,
        name: &str,
        hold: bool,
        run_id: &str,
        on_output: &mut dyn FnMut(&str),
    ) -> Result<Option<bool>, WriteError> {
        let op = if hold { "hold" } else { "unhold" };
        let txn_id = new_txn_id();
        self.probe_external()?;
        let guard = self.acquire_write_lock()?;
        let outcome = priv_proxy::execute_privileged(
            &self.runs,
            run_id,
            op,
            &[name.to_string()],
            &mut *on_output,
        );
        self.retention.after_run();
        let cancelled = matches!(&outcome, Ok(o) if o.cancelled);
        let exec_err = outcome.as_ref().err().cloned();
        drop(guard);
        self.reload_index(on_output);

        // 只有真正执行成功才复核；中断/失败保留各自的错误语义。
        // 成功时把**复核后的状态**返回给前端，前端据此立即更新详情，
        // 不再依赖第二次 get_package_detail（索引重载后口径可能暂不可用）。
        // 复核不可用时返回 None，前端显示「暂无法确认」，不猜测成败。
        let mut failure: Option<WriteError> = None;
        let mut verified: Option<bool> = None;
        let (result, error_code) = if cancelled {
            failure = Some(WriteError::Cancelled {
                message: "已按请求中断，版本锁定状态可能未改变。".into(),
            });
            ("cancelled", None)
        } else if let Some(e) = exec_err {
            failure = Some(WriteError::Failed { message: e.clone() });
            ("failed", Some(e))
        } else {
            match crate::apt_query::held_packages() {
                Ok(held) if held.contains(name) == hold => {
                    verified = Some(hold);
                    ("done", None)
                }
                Ok(_) => {
                    let action = if hold { "锁定" } else { "解除锁定" };
                    let msg =
                        format!("命令已执行，但复核发现包「{name}」未{action}，请检查 apt-mark 输出。");
                    failure = Some(WriteError::Failed { message: msg.clone() });
                    ("failed", Some(msg))
                }
                Err(reason) => {
                    // 复核不可用不推翻已执行的操作，但必须让用户知道校验缺失。
                    on_output(&format!(
                        "[警告] 无法复核版本锁定状态（{reason}），请稍后在详情页确认。"
                    ));
                    ("done", None)
                }
            }
        };
        self.audit(&txn_id, "gui", op, result, error_code);
        match failure {
            Some(e) => Err(e),
            None => Ok(verified),
        }
    }

    // -----------------------------------------------------------------------
    // M6 两阶段锁（FLOW-01 / FLOW-02）
    // -----------------------------------------------------------------------

    /// 两阶段锁的**第一段（不持全局锁）**：探测外部是否有 apt/dpkg 进程在改系统。
    ///
    /// 命中则返回 `WriteError::LockHeld`（前端弹等待-取消对话框）；空闲才继续。
    fn probe_external(&self) -> Result<(), WriteError> {
        match self.lock.probe_external() {
            Some(holder) => Err(WriteError::LockHeld { holder }),
            None => Ok(()),
        }
    }

    /// 两阶段锁的**第二段**：取应用全局事务锁。
    ///
    /// 本工具另一写操作持锁 → 立即 `Busy`（不排队不并行，IF-04）。
    /// 返回的 guard 在作用域结束自动释放。
    fn acquire_write_lock(&self) -> Result<crate::lock::GlobalLock<'_>, WriteError> {
        self.lock.try_acquire()
    }

    /// 完整写流程：探测外部锁 → 取全局锁 → 提权执行 → 落审计 → 释放。
    ///
    /// 持锁期间其他写请求立即得 Busy。审计**无论成败**都落一条（脱敏）。
    /// 仅"探测到外部锁(LockHeld) / 本工具忙(Busy) / 预览漂移"这三类**未真正执行**的
    /// 情况不落审计。
    fn run_write_locked(
        &self,
        op: &str,
        packages: &[String],
        txn: &Transaction,
        run_id: &str,
        on_output: &mut dyn FnMut(&str),
    ) -> Result<Transaction, WriteError> {
        // ① 外部持锁探测（不持锁）
        self.probe_external()?;
        // ② 取全局锁（不排队，忙即 Busy）
        let _guard = self.acquire_write_lock()?;
        // ③ 提权执行（实时输出透传；run_id 绑定本次执行的取消通道）
        let outcome =
            priv_proxy::execute_privileged(&self.runs, run_id, op, packages, &mut *on_output);
        self.retention.after_run();
        let cancelled = matches!(&outcome, Ok(o) if o.cancelled);
        // ④ 落审计（成败、中断均落）
        self.audit(
            &txn.txn_id,
            "gui",
            op,
            if cancelled {
                "cancelled"
            } else if outcome.is_ok() {
                "done"
            } else {
                "failed"
            },
            outcome.as_ref().err().cloned(),
        );
        // ⑤ 释放全局锁后再重建索引（可能已部分落盘，中断/失败也要同步）
        drop(_guard);
        self.reload_index(on_output);
        if cancelled {
            return Err(WriteError::Cancelled {
                message: "已按请求中断执行。系统可能处于中间状态，请检查受损包。".into(),
            });
        }
        outcome.map_err(|e| WriteError::Failed { message: e })?;
        let mut done = txn.clone();
        done.state = TxnState::Done;
        Ok(done)
    }

    /// NFR-06：检测 broken 包（IF-07 detect_broken / FLOW-03）。
    ///
    /// **直接读 `/var/lib/dpkg/status`**（权限 0644，普通用户可读），逐个包解析
    /// `Status:` 字段判定是否处于"未正常安装"的中间态。
    ///
    /// 为什么不用 `dpkg --audit`：该命令启动时会检查 dpkg 数据库目录的锁文件
    /// `/var/lib/dpkg/lock`（权限 0640 root:root），普通用户读不到即报
    /// `Permission denied`（实测退出码 2）。而 status 文件本身是 0644，只读解析
    /// 无需锁也无需提权——检测保持零提权、零授权弹框，与"写操作才提权"边界一致。
    ///
    /// 判定语义对齐 dpkg 状态模型：`Status: <want> <flag> <status>` 三字段，
    /// 凡 want=`install` 且第三字段不是 `installed` 的中间态（unpacked /
    /// half-configured / half-installed / triggers-pending / triggers-awaited /
    /// config-files 等）即视为 broken（这些正是 `dpkg --audit` 会报告的）。
    pub fn detect_broken(&self) -> Result<BrokenReport, String> {
        let contents =
            std::fs::read_to_string("/var/lib/dpkg/status").map_err(|e| {
                format!("读取 /var/lib/dpkg/status 失败: {e}")
            })?;
        Ok(parse_broken_status(&contents))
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

    #[test]
    fn merge_history_orders_descending_and_truncates() {
        let sys = vec![HistoryEntry {
            ts: "2026-10-28  14:58:38".into(),
            actor: "what".into(),
            op: "install".into(),
            pkg: "wechat".into(),
            version: "4.1.13.26".into(),
            source: "history.log".into(),
        }];
        let audit = vec![AuditRecord {
            txn_id: "txn-1".into(),
            ts: "2026-10-30T10:00:00".into(),
            actor: "gui".into(),
            op: "update".into(),
            result: "done".into(),
            error_code: None,
        }];
        let merged = merge_history_entries(sys, audit.clone(), 10);
        assert_eq!(merged.len(), 2);
        // 审计(2026-10-30)应排在 history.log(2026-10-28)之前（时间倒序）
        assert_eq!(merged[0].source, "audit");
        assert_eq!(merged[0].pkg, "txn-1");
        assert_eq!(merged[1].source, "history.log");
        // limit 截断
        let one = merge_history_entries(vec![], audit.clone(), 1);
        assert_eq!(one.len(), 1);
    }

    #[test]
    fn merge_history_failed_audit_shows_error_code_in_version() {
        let audit = vec![AuditRecord {
            txn_id: "txn-9".into(),
            ts: "2026-10-29T09:00:00".into(),
            actor: "gui".into(),
            op: "install".into(),
            result: "failed".into(),
            error_code: Some("S3cretPass".into()), // 应脱敏
        }];
        let merged = merge_history_entries(vec![], audit, 10);
        assert_eq!(merged.len(), 1);
        // 脱敏由 audit::redact 在落盘时做；此处 error_code 为已脱敏后内容。
        // 仅断言字段透传：
        assert_eq!(merged[0].version, "S3cretPass");
        assert_eq!(merged[0].op, "install");
    }
}

/// 合并系统历史 + 自建审计，按时间倒序并截断（纯函数，便于单测）。
///
/// 审计记录转成 HistoryEntry：成功操作以 txn_id 当 pkg、版本列留空；
/// 失败操作在 version 列展示 error_code（`source="audit"` 区分来源）。
fn merge_history_entries(
    system: Vec<HistoryEntry>,
    audit: Vec<AuditRecord>,
    limit: usize,
) -> Vec<HistoryEntry> {
    let mut entries = system;
    for rec in audit {
        entries.push(HistoryEntry {
            ts: rec.ts,
            actor: rec.actor,
            op: rec.op,
            pkg: rec.txn_id,
            version: match rec.result.as_str() {
                "failed" => rec.error_code.unwrap_or_else(|| "失败".into()),
                // US-UIR-05b：中断不是成功，历史里要能一眼看出来
                "cancelled" => rec.error_code.unwrap_or_else(|| "已中断".into()),
                _ => String::new(),
            },
            source: "audit".into(),
        });
    }
    // 按 ts 倒序（ISO 与 history.log 时间戳均为可比较的前缀型格式）
    entries.sort_by(|a, b| b.ts.cmp(&a.ts));
    entries.truncate(limit);
    entries
}

/// 用 apt 的权威口径校准索引中的「可升级」判定。
///
/// 成功则覆盖版本比较的初判；失败则把它标记为未校验（UI 必须显式提示），
/// **不返回空结果冒充「没有更新」**。
fn calibrate(index: &mut PackageIndex) -> Result<(), String> {
    match apt_query::query_system("/var/lib/apt/lists") {
        AptQueryOutcome::Ok(query) => {
            index.apply_apt_query(&query);
            Ok(())
        }
        AptQueryOutcome::Unavailable { reason } => {
            index.mark_uncalibrated(reason.clone());
            Err(reason)
        }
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

// ---------------------------------------------------------------------------
// FR-14：文件归属查询（IF-08 / IF-09）
// ---------------------------------------------------------------------------

/// 单次返回的路径上限。当前最大已安装包约 4 万条，正常不会触发。
const MAX_PACKAGE_FILES: usize = 100_000;

/// 构造 dpkg 查询命令：数组传参、英文输出、stdin 关闭。
fn dpkg_cmd() -> Command {
    let mut cmd = Command::new("dpkg");
    cmd.env("LC_ALL", "C")
        .stdin(std::process::Stdio::null());
    cmd
}

fn run_dpkg(args: &[&str]) -> Result<std::process::Output, String> {
    let mut cmd = dpkg_cmd();
    cmd.args(args);
    cmd.output()
        .map_err(|e| format!("无法执行 dpkg: {e}"))
}

/// 解析 `dpkg -L` 输出，只保留以 `/` 开头的登记路径。
///
/// config-files 包的提示（`Package 'x' does not contain any files (!)`）在
/// stdout，但不会以 `/` 开头，自然被忽略。目录项（`/.`、`/usr`）保留。
fn parse_package_files_with_limit(out: &str, limit: usize) -> (Vec<String>, bool) {
    let mut files = Vec::new();
    let mut truncated = false;
    for line in out.lines() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if !line.starts_with('/') {
            continue;
        }
        if files.len() >= limit {
            truncated = true;
            break;
        }
        files.push(line.to_string());
    }
    (files, truncated)
}

fn parse_package_files(out: &str) -> (Vec<String>, bool) {
    parse_package_files_with_limit(out, MAX_PACKAGE_FILES)
}

/// 解析 `dpkg -S` 输出。
///
/// 输出形如 `pkg1, pkg2, libgl-dev:amd64: /usr/bin`：
/// - 用 `split_once(": ")` 拆包列表与路径，路径中可能含空格或 `: `；
/// - 左侧按 `,` 拆分，保留 `:arch`，去重排序；
/// - diversion 行单独收集，不当作归属行。
fn parse_file_owners(out: &str, path: &str) -> FileOwners {
    let mut packages = BTreeSet::new();
    let mut diversions = Vec::new();

    for line in out.lines() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.starts_with("diversion by ") || line.starts_with("local diversion ") {
            diversions.push(line.to_string());
            continue;
        }
        // 防御性跳过可能混入 stdout 的 dpkg 诊断行；真实包名行形如
        // `dpkg: /usr/bin/dpkg`，不会命中这些前缀。
        if line.starts_with("dpkg-query: warning:")
            || line.starts_with("dpkg-query: error:")
            || line.starts_with("dpkg-query: no path found")
            || line.starts_with("dpkg: warning:")
            || line.starts_with("dpkg: error:")
        {
            continue;
        }

        let Some((left, _)) = line.split_once(": ") else {
            continue;
        };
        for token in left.split(',') {
            let token = token.trim();
            if is_valid_pkg_spec(token) {
                packages.insert(token.to_string());
            }
        }
    }

    FileOwners {
        path: path.to_string(),
        packages: packages.into_iter().collect(),
        extensions: FileQueryExtensions { diversions },
    }
}

fn is_no_match_stderr(stderr: &str) -> bool {
    stderr.contains("dpkg-query: no path found matching pattern")
}

fn is_not_installed_stderr(stderr: &str) -> bool {
    stderr.contains("is not installed")
}

fn is_ambiguous_stderr(stderr: &str) -> bool {
    stderr.contains("ambiguous package name")
}

/// 解析 `/var/lib/dpkg/status` 文件内容为 [`BrokenReport`]（NFR-06）。
///
/// 纯函数，便于单测。逐个包 `Status:` 三字段判定，仅把**安装/解包/配置到一半**
/// 的中间态视为阻塞性 broken（见 [`is_broken_status`]）。`config-files` 残留
/// 记录不拦截（apt 能自己处理，误拦会打扰正常使用）。
fn parse_broken_status(contents: &str) -> BrokenReport {
    let mut broken: Vec<String> = Vec::new();
    // 逐块扫描：`Package:` 起始记录，`Status:` 记录状态，空行结束记录
    let mut cur_pkg: Option<String> = None;
    let mut cur_status: Option<&str> = None;

    for line in contents.lines() {
        if line.trim().is_empty() {
            // 记录结束：结算上一个包
            if let (Some(name), Some(status)) = (cur_pkg.take(), cur_status.take()) {
                if is_broken_status(status) {
                    broken.push(name);
                }
            }
            continue;
        }
        let Some((field, value)) = line.split_once(':') else { continue };
        let value = value.trim();
        match field {
            "Package" => {
                // 前一条记录若未以空行结算（文件末尾），先结算
                if let (Some(name), Some(status)) = (cur_pkg.take(), cur_status.take()) {
                    if is_broken_status(status) {
                        broken.push(name);
                    }
                }
                cur_pkg = Some(value.to_string());
                cur_status = None;
            }
            "Status" => cur_status = Some(value),
            _ => {}
        }
    }
    // 文件末尾未以空行结束的最后一条记录
    if let (Some(name), Some(status)) = (cur_pkg.take(), cur_status.take()) {
        if is_broken_status(status) {
            broken.push(name);
        }
    }

    if broken.is_empty() {
        return BrokenReport::clean("未检出 broken 包，系统状态正常。");
    }
    BrokenReport {
        has_broken: true,
        broken,
        detail: "存在未完成安装的包，建议执行「dpkg --configure -a」或「apt --fix-broken install」修复（走提权流程）。".into(),
    }
}

/// 判断 `Status: <want> <flag> <status>` 是否为**真正阻塞写操作**的 broken 态。
///
/// 只把"安装到一半、文件系统可能不一致"的中间态视为阻塞性 broken：
/// `unpacked` / `half-installed` / `half-configured` / `triggers-pending` /
/// `triggers-awaited`。这些状态下继续写 apt 有撞库/状态不一致风险，必须拦。
///
/// **特意排除 `config-files`**（want=install 但文件已全部移除的残留记录）：
/// dpkg 数据库里常见这种孤儿记录（如安装被中断、源里已无此包），它**不影响**
/// apt 写操作——实测 `apt-get -s autoremove` 遇 `install ok config-files` 仍正常
/// （退出码 0），apt 能自己处理。把它当 broken 会误伤正常使用（用户看到的
/// 正是"明明没问题却报错"）。`dpkg --audit` 会报 config-files 属完整性检查的
/// 保守行为，但我们的 NFR-06 语义是"写前拦截真 broken"，不应跟着它误报。
///
/// 用**显式中间态白名单**（而非"非 installed 即 broken"）判断，安全且防误伤。
fn is_broken_status(status: &str) -> bool {
    let mut parts = status.split_whitespace();
    let want = parts.next();
    let state = parts.nth(1); // 跳过 flag，取第三字段
    if want != Some("install") {
        return false; // 仅 want=install 才可能是"试图安装但未完成"
    }
    match state {
        Some("unpacked"
        | "half-installed"
        | "half-configured"
        | "triggers-pending"
        | "triggers-awaited") => true,
        // installed（正常）、config-files（无害残留）、其他/缺失 → 不拦
        _ => false,
    }
}

#[cfg(test)]
mod audit_tests {
    use super::*;

    #[test]
    fn empty_status_is_clean() {
        let r = parse_broken_status("");
        assert!(!r.has_broken);
        assert!(r.broken.is_empty());
    }

    #[test]
    fn normal_installed_is_clean() {
        // 正常安装的包不报
        let r = parse_broken_status(
            "Package: libfoo\nVersion: 1.0\nStatus: install ok installed\n\n",
        );
        assert!(!r.has_broken);
    }

    #[test]
    fn normal_uninstalled_configfiles_is_clean() {
        // 已正常卸载、仅留配置文件（want=deinstall）不报
        let r = parse_broken_status(
            "Package: libfoo\nStatus: deinstall ok config-files\n\n",
        );
        assert!(!r.has_broken);
    }

    #[test]
    fn install_want_configfiles_residue_is_clean() {
        // 回归：真实系统常见的 `install ok config-files`（want=install 但文件已
        // 全部移除的孤儿残留，如 motrix-turbo）——不阻塞写操作，不得报 broken。
        // 这是此前"明明没问题却报错"的根因。
        let r = parse_broken_status(
            "Package: motrix-turbo\nStatus: install ok config-files\n\n",
        );
        assert!(!r.has_broken, "config-files 残留不应判为 broken");
    }

    #[test]
    fn half_configured_is_broken() {
        let r = parse_broken_status(
            "Package: libfoo\nStatus: install ok half-configured\n\n",
        );
        assert!(r.has_broken);
        assert_eq!(r.broken, vec!["libfoo"]);
    }

    #[test]
    fn multiple_broken_packages() {
        let r = parse_broken_status(
            "Package: pkg-a\nStatus: install ok half-installed\n\n\
             Package: pkg-b\nStatus: install ok unpacked\n\n\
             Package: pkg-c\nStatus: install ok triggers-pending\n\n\
             Package: ok\nStatus: install ok installed\n\n",
        );
        assert!(r.has_broken);
        assert_eq!(r.broken, vec!["pkg-a", "pkg-b", "pkg-c"]);
    }

    #[test]
    fn no_status_field_ignored() {
        // lists 风格记录没有 Status，不应误报
        let r = parse_broken_status("Package: foo\nVersion: 1.0\n\n");
        assert!(!r.has_broken);
    }

    #[test]
    fn status_without_install_want_not_broken() {
        // want 非 install（如已卸载的 not-installed）不报
        let r = parse_broken_status(
            "Package: libfoo\nStatus: deinstall ok not-installed\n\n",
        );
        assert!(!r.has_broken);
    }

    /// 对真实 `/var/lib/dpkg/status` 跑完整 `detect_broken()` 路径，
    /// 验证不再有 `dpkg --audit` 的锁文件 Permission denied（回归）。
    /// 该方法不依赖索引，用空索引构造实例即可。非 dpkg 环境忽略。
    #[test]
    #[ignore = "需要真实 /var/lib/dpkg/status"]
    fn real_system_detect_broken_no_permission_error() {
        let backend = AptBackend::new_from_raw(vec![], vec![]);
        let r = backend.detect_broken().expect("detect_broken 不应失败");
        assert!(!r.has_broken || !r.broken.is_empty());
    }
}

#[cfg(test)]
mod file_query_tests {
    use super::*;

    #[test]
    fn parse_files_keeps_absolute_paths_only() {
        let (files, truncated) = parse_package_files(
            "/.\n/etc\n/usr/bin/bash\nPackage 'x' does not contain any files (!)\n",
        );
        assert_eq!(files, vec!["/.", "/etc", "/usr/bin/bash"]);
        assert!(!truncated);
    }

    #[test]
    fn parse_files_marks_truncated_at_limit() {
        let (files, truncated) = parse_package_files_with_limit("/a\n/b\n/c\n/d\n/e\n", 3);
        assert_eq!(files, vec!["/a", "/b", "/c"]);
        assert!(truncated);

        let (files, truncated) = parse_package_files_with_limit("/a\n/b\n/c\n", 3);
        assert_eq!(files, vec!["/a", "/b", "/c"]);
        assert!(!truncated);
    }

    #[test]
    fn parse_owners_single_package() {
        let owners = parse_file_owners("bash: /usr/bin/bash\n", "/usr/bin/bash");
        assert_eq!(owners.packages, vec!["bash"]);
        assert!(owners.extensions.diversions.is_empty());
    }

    #[test]
    fn parse_owners_comma_separated_and_arch() {
        let owners = parse_file_owners(
            "pkg1, pkg2, libgl-dev:amd64: /usr/bin\n",
            "/usr/bin",
        );
        assert_eq!(owners.packages, vec!["libgl-dev:amd64", "pkg1", "pkg2"]);
    }

    #[test]
    fn parse_owners_collects_diversions() {
        let owners = parse_file_owners(
            "diversion by glx-diversions from: /usr/lib/libGL.so\n\
             diversion by glx-diversions to: /usr/lib/mesa/libGL.so\n\
             libgl1:amd64: /usr/lib/libGL.so\n",
            "/usr/lib/libGL.so",
        );
        assert_eq!(owners.packages, vec!["libgl1:amd64"]);
        assert_eq!(owners.extensions.diversions.len(), 2);
    }

    #[test]
    fn parse_owners_handles_local_diversion() {
        let owners = parse_file_owners(
            "local diversion from: /a\nlocal diversion to: /b\n",
            "/a",
        );
        assert!(owners.packages.is_empty());
        assert_eq!(owners.extensions.diversions.len(), 2);
    }

    #[test]
    fn parse_owners_path_with_colon_space() {
        let owners = parse_file_owners("pkg: /opt/a: b\n", "/opt/a: b");
        assert_eq!(owners.packages, vec!["pkg"]);
    }

    #[test]
    fn parse_owners_dedupes_and_sorts() {
        let owners = parse_file_owners("b, a, b:amd64, a:amd64: /x\n", "/x");
        assert_eq!(owners.packages, vec!["a", "a:amd64", "b", "b:amd64"]);
    }

    #[test]
    fn parse_owners_skips_invalid_token() {
        let owners = parse_file_owners("bad/name, good: /x\n", "/x");
        assert_eq!(owners.packages, vec!["good"]);
    }

    #[test]
    fn stderr_helpers_exact_messages() {
        let no_match = "dpkg-query: no path found matching pattern /nonexistent-xyz\n";
        let not_installed = "dpkg-query: package 'nonexistent-xyz' is not installed\n";
        let ambiguous = "dpkg-query: error: --listfiles needs a valid package name but \
                         'mesa-vulkan-drivers' is not: ambiguous package name \
                         'mesa-vulkan-drivers' with more than one installed instance\n";

        assert!(is_no_match_stderr(no_match));
        assert!(!is_not_installed_stderr(no_match));
        assert!(!is_ambiguous_stderr(no_match));

        assert!(is_not_installed_stderr(not_installed));
        assert!(!is_no_match_stderr(not_installed));
        assert!(!is_ambiguous_stderr(not_installed));

        assert!(is_ambiguous_stderr(ambiguous));
        assert!(!is_no_match_stderr(ambiguous));
        assert!(!is_not_installed_stderr(ambiguous));
    }

    #[test]
    #[ignore = "需要真实 dpkg 与 bash 包"]
    fn real_dpkg_list_bash_files() {
        let backend = AptBackend::new_from_raw(vec![], vec![]);
        let result = backend.list_package_files("bash").expect("bash 应可查询");
        assert!(result.files.iter().any(|f| f == "/usr/bin/bash"));
        assert!(!result.truncated);
        assert_eq!(result.package, "bash");
    }

    #[test]
    #[ignore = "需要真实 dpkg 与 bash 包"]
    fn real_dpkg_find_bash_owner() {
        let backend = AptBackend::new_from_raw(vec![], vec![]);
        let owners = backend
            .find_file_owners("/usr/bin/bash")
            .expect("查询不应失败");
        assert!(owners.packages.iter().any(|p| p == "bash"));
    }

    #[test]
    #[ignore = "需要真实 dpkg"]
    fn real_dpkg_no_match_is_empty_ok() {
        let backend = AptBackend::new_from_raw(vec![], vec![]);
        let owners = backend
            .find_file_owners("/nonexistent-apt-gui-path")
            .expect("无匹配应返回 Ok");
        assert!(owners.packages.is_empty());
    }

    #[test]
    #[ignore = "需要真实 dpkg"]
    fn real_dpkg_not_installed_is_error() {
        let backend = AptBackend::new_from_raw(vec![], vec![]);
        let err = backend
            .list_package_files("nonexistent-apt-gui-package")
            .expect_err("未安装包应返回错误");
        assert!(err.contains("未安装"), "unexpected error: {err}");
    }

    #[test]
    #[ignore = "需要真实 dpkg 且存在多架构同名包"]
    fn real_dpkg_multiarch_ambiguity_fallback() {
        let backend = AptBackend::new_from_raw(vec![], vec![]);
        let bare = run_dpkg(&["-L", "--", "mesa-vulkan-drivers"]).expect("dpkg 应可执行");
        if bare.status.success() {
            return; // 环境没有多架构歧义
        }
        let stderr = String::from_utf8_lossy(&bare.stderr);
        if !is_ambiguous_stderr(&stderr) {
            return; // 包未安装或其他错误
        }
        let result = backend
            .list_package_files("mesa-vulkan-drivers")
            .expect("歧义应回退本机架构成功");
        assert!(result.package.contains(':'));
    }
}

/// 生成事务唯一 id（DATA-03.txn_id）。
fn new_txn_id() -> String {
    format!("txn-{}-{}", std::process::id(), now_unix_nanos())
}

/// 当前时间的 ISO 8601 字符串（UTC 近似，用于审计记录排序与展示）。
fn now_iso() -> String {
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
