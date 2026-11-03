# OI-UIR-01 技术方案：US-UIR-05b 真实中断

> 状态：**待评审**（本文只做可行性结论与实现设计，不含代码改动）
> 日期：2026-11-03
> 关联：`方案.md` §4.2 / DEC-UIR-01 / TR-UIR-01 / [待确认-UIR-4]
> 代码基线：`e62f13f`（`fix(UI-R5): 后台任务面板可重新打开 + 回填 PRD FR-16`）

---

## 1. 结论先行

**可行，但必须把名字改对：这不是“终止”，而是“请求中断 + 尽力而为”。**

四条硬结论：

1. **主进程无法直接给 helper 发信号。** `pkexec` 完成认证后以 root 运行，其 real/effective uid 都是 0；普通用户向其发送 `SIGTERM` 会得到 `EPERM`。信号只能由 **helper 自己**发给 apt。
2. **控制通道用 helper 的 stdin 管道。** 父进程持有写端，写入 `CANCEL\n`；helper 起一个读线程，读到标记后向 apt 进程组发 `SIGTERM`。不为多一个控制 socket 扩大 root 攻击面。
3. **只发 `SIGTERM`，绝不 `SIGKILL`。** 宽限期（建议 10s）过后若 apt/dpkg 仍未退出，如实告诉用户“仍在收尾”，继续等待，不强杀。
4. **`EOF` 不等于取消。** GUI 崩溃或退出时管道关闭，helper 看到 EOF 必须继续执行——绝不能因为界面没了就把正在写 dpkg 的安装过程杀死。

另有两项重要修正（推翻 `方案.md` §3.2 的部分假设）：

- **`lock.rs` 不需要重构。** 取消是“异步请求、同步收尾”：原 `apply_transaction` 的阻塞调用直到 helper 退出才返回，全局锁 guard 仍在作用域内自然释放。提前放锁反而会让第二次写操作与仍在收尾的 apt 撞车。
- **`update` / `clean` 的覆盖范围需要产品决策。** 建议分两阶段上线（见 §7），不要一次性把“取消安装”包装成无风险操作。

**前置门槛**：先做 §10 的实验 E1，确认 `pkexec` 会把 stdin 透传给 helper。若不通，降级到 §5.2 的 FIFO 方案，其余设计不变。

---

## 2. 现状核实（基于代码，不是推测）

### 2.1 进程树

```
apt-gui (普通用户)
  └─ pkexec (setuid root，认证后 setuid(0))
       └─ apt-gui-helper (root)
            └─ apt-get (root)
                 └─ dpkg (root)
```

### 2.2 关键事实与代码位置

| 事实 | 位置 | 影响 |
|---|---|---|
| 父进程 `spawn` 的是 `pkexec`，`stdin(Stdio::null())` | `src-tauri/src/priv_proxy.rs:90-99` | 当前没有任何控制通道；需改成 `Stdio::piped()` |
| 父进程逐行读 stdout/stderr，最后 `child.wait()` | `src-tauri/src/priv_proxy.rs:101-176` | 取消要由另一个线程写入 stdin，不能阻塞这条读循环 |
| helper 用 `cmd.status()` 阻塞等待 apt，无信号处理器 | `src-tauri/src/helper.rs:174-183` | 即使 helper 收到 SIGTERM，也只是 waitpid 返回后退出，**不会转发**给 apt |
| apt 的 stdin 为 null | `src-tauri/src/helper.rs:155` | 必须保持 null。若让 apt 继承控制管道，debconf/apt 可能消费 `CANCEL` |
| 全局锁覆盖整个执行段 | `src-tauri/src/apt_backend.rs:311-323` | helper 未退出前锁不释放，这是正确行为，不应改 |
| 命令在 `spawn_blocking` 中同步执行 | `src-tauri/src/commands.rs:186-193` | `cancel_run` 必须是**独立命令**，不能等原命令返回 |
| `WriteError` 已按 `kind` 序列化 | `src-tauri/src/model.rs:307-325` | 新增 `Cancelled` 变体即可让前端分支 |
| 直接依赖只有 tauri/serde/serde_json | `src-tauri/Cargo.toml` | 需要新增 `libc`（仅用于 `kill(2)`），Rust 1.99 已支持 `CommandExt::process_group` |

### 2.3 为什么父进程 `kill` 不行

Linux 的信号权限规则：非特权发送者的 real/effective uid 必须等于接收者的 real uid 或 saved-set uid。`pkexec` 认证后 uid 为 0，发送者是普通用户 → `EPERM`。

也不要走“再 `pkexec` 一次去 kill”的歪路：多一次授权弹窗、多一条 root 命令入口、多一个可被滥用的 PID 参数，安全收益为负。

---

## 3. 方案对比

| 方案 | 做法 | 结论 |
|---|---|---|
| **A. stdin 控制通道** | 父进程向 helper 的 stdin 写 `CANCEL\n`，helper 自己向 apt 进程组发信号 | **推荐**：无新端口/路径、无新 root 参数、权限天然收敛 |
| B. 父进程直接 kill | 对 pkexec/helper 发 `SIGTERM` | **不可行**：`EPERM` |
| C. FIFO / Unix socket | 父进程建 0600 FIFO 或 socket，把路径传给 helper | 可行，但 helper 需要校验属主（`PKEXEC_UID`）与模式，攻击面更大；作为 A 的降级 |
| D. pidfd | 父进程持有 pidfd 再 signal | 同样受权限限制，**不解决问题** |
| E. 二次 pkexec kill | 授权后执行 `kill` | **拒绝**：多一次授权、多个 root 入口 |
| F. 维持 05a | 仅关面板 | 现状；不能响应“我要停下来”的真实需求 |

---

## 4. 推荐方案总体设计

### 4.1 时序

```
前端                 commands.rs            priv_proxy          helper(root)              apt-get/dpkg
 │  apply_transaction   │                       │                    │                        │
 ├─────────────────────>│ spawn_blocking        │                    │                        │
 │                      ├──────────────────────>│ spawn pkexec       │                        │
 │                      │                       ├───────────────────>│ 读 stdin 线程启动       │
 │                      │                       │                    ├───────────────────────>│ process_group(0)
 │                      │                       │                    │   wait 循环             │
 │  cancel_run(run_id)  │                       │                    │                        │
 ├─────────────────────>│ registry.cancel       │                    │                        │
 │                      ├──────────────────────>│ write "CANCEL\n"   │                        │
 │                      │                       │                    │ watcher 置 flag         │
 │                      │                       │                    ├── kill(-pgid, SIGTERM)─>│
 │                      │                       │                    │   apt/dpkg 退出         │
 │                      │                       │<───────────────────┤   exit 130              │
 │  Err{kind:"cancelled"}<──────────────────────┤                    │                        │
 │  toast + broken 检测  │                       │                    │                        │
```

### 4.2 关键约束

1. **一个控制指令**：只认整行 `CANCEL`，其余输入一律忽略。helper 不接受任何新参数、路径或命令。
2. **信号目标是 apt 子进程组**：`kill(-pgid, SIGTERM)`，而不是只杀 apt。只杀 apt 会让 dpkg 变成孤儿继续跑，比不取消更糟。
3. **pgid 必须是本进程刚 spawn 的子进程**：`pgid > 1` 硬校验。`kill(-0)` 会打到 helper 自己所在的进程组，属于事故。
4. **宽限期后不强杀**：10s 内没退出就输出“仍在收尾”，继续等。用户可以关面板去干别的，任务最终会结束。
5. **EOF 不取消**：读线程 `read_line` 返回 `Ok(0)` 直接结束监听，flag 保持 false。
6. **锁不提前释放**：取消只写通道，不碰锁。

---

## 5. 实现设计

### 5.1 控制通道（首选）

#### helper 侧

```rust
use std::io::BufRead;
use std::os::unix::process::CommandExt;   // process_group
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const CANCEL_GRACE: Duration = Duration::from_secs(10);
const EXIT_CANCELLED: i32 = 130;          // 128 + SIGINT，沿用 shell 约定

/// 读 stdin 的取消监听线程。只认整行 CANCEL；EOF 不是取消。
fn spawn_cancel_watcher() -> Arc<AtomicBool> {
    let flag = Arc::new(AtomicBool::new(false));
    let f = flag.clone();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        let mut line = String::new();
        loop {
            line.clear();
            match stdin.lock().read_line(&mut line) {
                Ok(0) | Err(_) => break,          // GUI 退出/管道关闭：不取消
                Ok(_) if line.trim() == "CANCEL" => {
                    f.store(true, Ordering::SeqCst);
                    break;
                }
                Ok(_) => {}                        // 未知指令：忽略
            }
        }
    });
    flag
}

/// 执行 apt；返回 (退出码, 是否由本次请求中断)。
fn run_apt_interruptible(op: CommandOp, packages: &[String]) -> (i32, bool) {
    let cancel = spawn_cancel_watcher();

    let mut cmd = apt_cmd(op, packages);       // 内部已保持 stdin = null
    cmd.process_group(0);                      // apt 自成一个进程组，覆盖 dpkg 子树

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("PrivHelper 执行 apt-get 失败: {e}");
            return (3, false);
        }
    };

    let pgid = child.id() as i32;
    if pgid <= 1 {
        eprintln!("PrivHelper: 异常的子进程 pgid={pgid}，拒绝发送信号");
        let _ = child.wait();
        return (1, false);
    }

    let mut term_sent = false;
    let mut grace_reported = false;
    let mut term_at: Option<Instant> = None;

    loop {
        if !term_sent && cancel.load(Ordering::SeqCst) {
            // SAFETY: pgid 是本进程刚 spawn 的子进程组 id，已校验 > 1。
            let rc = unsafe { libc::kill(-pgid, libc::SIGTERM) };
            if rc != 0 {
                eprintln!("PrivHelper: 发送 SIGTERM 失败: {}", std::io::Error::last_os_error());
            }
            term_sent = true;
            term_at = Some(Instant::now());
            eprintln!("[apt-gui] 已请求中断，正在通知 apt 退出…");
        }

        if term_sent && !grace_reported {
            if let Some(t) = term_at {
                if t.elapsed() > CANCEL_GRACE {
                    eprintln!("[apt-gui] apt/dpkg 仍在收尾。为避免损坏系统，不会强制杀死进程。");
                    grace_reported = true;
                }
            }
        }

        match child.try_wait() {
            Ok(Some(status)) => {
                return if term_sent {
                    (EXIT_CANCELLED, true)
                } else {
                    (status.code().unwrap_or(1), false)
                };
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => {
                eprintln!("PrivHelper: 等待 apt 失败: {e}");
                return (1, term_sent);
            }
        }
    }
}
```

要点：

- `process_group(0)` 是 std 的稳定 API（Rust ≥ 1.64，本项目 1.99）。
- 轮询间隔 100ms，够用且实现简单；不值得为此上 `pidfd`。
- **不要把 stdin 传给 apt**：`apt_cmd` 里的 `stdin(Stdio::null())` 必须保留，否则 apt 可能把 `CANCEL` 当交互输入吃掉。
- 取消发生在 polkit 授权阶段时，`CANCEL` 已经躺在管道缓冲区；helper 一启动就置 flag，apt 甚至不会被执行——这是正确行为。

#### 父进程侧：注册表 + 写通道

```rust
// priv_proxy.rs
pub struct RunRegistry {
    current: Mutex<Option<ActiveRun>>,
}

struct ActiveRun {
    run_id: String,
    stdin: std::process::ChildStdin,
}

impl RunRegistry {
    /// 校验 run_id 后写入取消指令。返回 false 表示没有匹配的活动任务。
    pub fn cancel(&self, run_id: &str) -> Result<(), String> {
        let mut cur = self.current.lock().map_err(|_| "运行状态锁异常")?;
        let Some(run) = cur.as_mut() else {
            return Err("当前没有正在执行的任务".into());
        };
        if run.run_id != run_id {
            return Err("任务已结束或已被替换，请刷新界面".into());
        }
        use std::io::Write;
        // 写失败（EPIPE）= helper 已退出；取消自然失效，不必报错
        let _ = run.stdin.write_all(b"CANCEL\n");
        let _ = run.stdin.flush();
        Ok(())
    }
}
```

`execute_privileged` 的改动：

```rust
pub fn execute_privileged(
    runs: &RunRegistry,
    run_id: &str,
    op: &str,
    packages: &[String],
    mut on_line: impl FnMut(&str),
) -> Result<RunOutcome, String> {
    // ... 前置校验不变 ...
    cmd.stdin(Stdio::piped());          // 原为 null
    let mut child = cmd.spawn()?;
    let stdin = child.stdin.take().expect("piped stdin");
    runs.register(run_id, stdin)?;      // RAII guard，drop 时注销

    // ... 原有 stdout/stderr 读取循环不变 ...
    let status = child.wait()?;
    let cancelled = status.code() == Some(130);

    if cancelled {
        on_line("[已中断] 用户请求中断，apt/dpkg 已退出。");
        return Ok(RunOutcome { exit_code: 130, cancelled: true });
    }
    // ... 原有成功/失败映射 ...
}
```

> `RunGuard` 在 `drop` 时清空 `current`，保证取消请求不会误伤下一次任务；`run_id` 再兜一层。

#### 命令层

```rust
#[tauri::command]
pub async fn apply_transaction(
    state: State<'_, AptBackend>,
    app: AppHandle,
    txn: Transaction,
    run_id: String,
) -> Result<Transaction, WriteError> { /* 透传 run_id */ }

#[tauri::command]
pub fn cancel_run(state: State<'_, AptBackend>, run_id: String) -> Result<(), String> {
    state.cancel_run(&run_id)
}
```

`run_id` 由**前端生成并随命令传入**（`crypto.randomUUID()`）。理由：

- apply 的 `txn_id` 在 clean 流程里是固定值 `"clean-direct"`（`App.tsx:405`），不能当唯一运行标识；
- 前端生成则取消按钮从第一帧起就可用，无需等 `run-started` 事件，也没有事件到达前的竞态。

后端仍需校验：非空、长度 ≤ 64、仅 `[A-Za-z0-9-]`。

### 5.2 降级方案：FIFO 控制通道

仅当 E1 证明 pkexec 不透传 stdin 时启用：

1. 父进程在 `$XDG_RUNTIME_DIR/apt-gui-<run_id>.fifo` 建 FIFO，`0600`。
2. 以 `--control-fd 0` 之外的方式传路径？**不行**——新增 `--control` 参数会扩大 helper 的参数面。
3. 更安全的降级是**用 stdin 的 fd 号**而不是路径：父进程打开 FIFO 后把读端 dup 到 fd 3，spawn 时 `pre_exec` 保留 fd 3，helper 从固定 fd 3 读。仍然不新增命令行参数。

> 结论：降级方案实现成本约 +0.5 人日，但必须先证明 stdin 方案不可行。不要提前实现。

---

## 6. 覆盖范围：哪些操作允许真取消

### 6.1 风险分级

| 操作 | 中断风险 | 建议 |
|---|---|---|
| `update`（刷新源） | 低。apt 会丢弃不完整的 lists，下次重下 | 允许取消，无需额外确认 |
| `clean` | 低。只删 `/var/cache/apt/archives` 缓存 | 允许取消，无需额外确认 |
| `install` / `remove` / `purge` / `upgrade` / `dist-upgrade` / `autoremove` | **中高**。可能撞上 dpkg 写 `/var/lib/dpkg` 的瞬间 | 允许取消，但必须二次确认 + 事后 broken 检测 |

### 6.2 推荐策略：分两阶段

**05b-1（低风险）**
- 只给 `update` / `clean` 真取消。
- 包事务暂时保持 05a 语义（关闭面板 = 后台继续），按钮文案不变。

**05b-2（完整）**
- 包事务启用真取消，前置条件：
  1. PRD 补齐“中断后预期表现”的 FR/AC（TR-UIR-01 要求）；
  2. UI 提供明确的确认弹窗（§8.2）；
  3. 中断结束后自动跑 `detect_broken`，命中时给出可复制的修复命令。

> 如果只做 05b-1，US-UIR-05b 的核心诉求（“装到一半想停”）仍未满足。建议按 05b-1 + 05b-2 一次性排期，但分两个 commit，便于回滚。

---

## 7. 风险与缓解（TR-UIR-01）

| 风险 | 级别 | 缓解 |
|---|---|---|
| dpkg 在写状态/解包中途被 SIGTERM，留下半配置包 | 🔴 | 只发 SIGTERM；信号发给整个进程组；取消后强制 broken 检测；UI 明确告知可能需要 `dpkg --configure -a` |
| 只杀 apt 不杀 dpkg，dpkg 变孤儿继续写 | 🔴 | `process_group(0)` + `kill(-pgid)`；绝不 `child.kill()`（那是 SIGKILL 且只杀直接子进程） |
| `kill(-0)` 或错误 pgid 打到 helper 自身/系统进程 | 🔴 | 硬校验 `pgid > 1`；pgid 只来自刚 spawn 的 `child.id()` |
| GUI 崩溃触发 SIGPIPE 杀死 apt | 🟠 | **既有风险**，见 §11；与 05b 无关，但建议单独立项 |
| 取消请求误伤下一次任务 | 🟠 | `run_id` 匹配 + `RunGuard` 在退出时注销 |
| 提前释放全局锁，第二次写操作与收尾中的 apt 撞车 | 🟠 | 不释放；锁的生存期继续绑定 helper 进程退出 |
| 用户误以为“点了取消就一定安全” | 🟠 | 文案禁令（C6 扩展）：不得写“已安全停止”，必须写“已请求中断” |
| 取消后 apt 长时间不退出，用户以为卡死 | 🟡 | 宽限期后输出“仍在收尾”；面板保留实时输出 |
| `update` 中断后源列表半更新 | 🟡 | 下次刷新会覆盖；提示“部分源可能未更新” |

### 7.1 事后一致性

取消结束后：

1. 审计记录 `result = "cancelled"`，`error_code` 记录退出码与是否请求取消。
2. 调用 `detect_broken`。已有实现直接读 `/var/lib/dpkg/status`，零提权。
3. `has_broken == true` 时：
   - toast：`已中断，但检测到未完成的包状态。`
   - action：复制 `sudo dpkg --configure -a`（复用 `clipboard.ts`）。
   - 不自动执行修复——修复本身也是写操作，必须让用户确认。

> 现有的 `apply_transaction` 在真正执行前已经会 `detect_broken` 并在 broken 时拒绝，这是最后一道防线。取消流程只是把同一道防线提前到用户眼前。

---

## 8. UI / 交互

### 8.1 运行中的按钮

`LiveRunDialog` 从“一个关闭按钮”变成两个语义清晰的动作：

| 按钮 | 语义 | 行为 |
|---|---|---|
| `关闭面板（后台继续）` | 不改后端 | 隐藏面板，任务继续；可从底部状态栏重新打开 |
| `取消执行`（danger） | 真取消 | `cancel_run(runId)`；按钮变为“正在请求中断…”并禁用 |

**C6 文案约束继续生效**：关闭面板时仍然提示“操作仍在后台进行”，不得暗示已取消。

### 8.2 包事务的确认弹窗

只在 `op ∈ {install, remove, purge, upgrade, dist-upgrade, autoremove}` 时弹出：

```
中断可能发生在 dpkg 写系统状态的过程中，
导致部分软件包处于“半配置”状态。
中断后系统通常可通过修复命令恢复，但不保证一定干净。

[继续后台运行]  [仍要中断]
```

`update` / `clean` 不弹窗，只在按钮 tooltip 说明。

### 8.3 状态机

```
running ──点击取消──> cancelling ──进程退出(130)──> cancelled
   │                       │
   └──正常结束─────────────┴──> done / failed
```

`LiveRunState.status` 增加 `"cancelled"`；`running` 保持 true 直到进程真正退出，避免“按钮点了但后台还在跑”的错觉。

---

## 9. 测试计划

### 9.1 单元 / 集成（无需 root）

| 用例 | 方法 | 断言 |
|---|---|---|
| 取消监听只认 `CANCEL` | 注入一个 `Cursor<&[u8]>` 风格的 Reader | 未知行不置 flag |
| EOF 不取消 | 关闭写端 | flag 保持 false |
| 正确 run_id 才取消 | `RunRegistry` | 错误 id 返回 Err |
| 任务结束后取消 | 注销后调用 | 返回“没有正在执行的任务” |
| 信号只打子进程组 | 启动 `sleep 60` 并置 `process_group(0)` | `kill(-pgid, SIGTERM)` 后 `try_wait` 在 1s 内返回 |
| `pgid <= 1` 拒绝 | 构造非法输入 | 不调用 kill |
| 退出码映射 | 伪造 130 | `RunOutcome.cancelled == true` |

> 现有测试通过 `APT_GUI_HELPER` 注入 helper 路径（`priv_proxy.rs:44-48`），但 `pkexec` 本身需要授权。建议把 `wait_and_collect(child, cancel, grace)` 抽成独立函数，直接对普通子进程测试，不经过 pkexec。

### 9.2 虚拟机实机矩阵（必须）

在快照 VM 里做，不要在主力机第一次验证。

| # | 场景 | 验证点 |
|---|---|---|
| E1 | `printf 'CANCEL\n' \| pkexec /bin/cat` | 输出 `CANCEL` = stdin 透传可行 |
| E2 | 授权弹窗期间就点取消 | helper 启动后立即退出，apt 从未运行 |
| E3 | `apt update` 下载中取消 | 命令退出；再次 `apt update` 正常 |
| E4 | 安装大包，下载阶段取消 | 无 dpkg 变更；`dpkg --audit` 干净 |
| E5 | 安装中，`Unpacking` 阶段取消 | `dpkg --audit` 结果记录；`dpkg --configure -a` 可恢复 |
| E6 | 安装中，`Setting up` 阶段取消 | 同上 |
| E7 | 安装中直接关闭 GUI 进程 | apt 继续跑完（验证 EOF 语义；同时观察 §11 的 SIGPIPE） |
| E8 | 完成后再点取消 | 前端收到“任务已结束”，无副作用 |
| E9 | 取消后立刻发起新事务 | 被 broken 检测拦截或正常执行，不出现两把 dpkg 锁 |

E5/E6 是这份方案能否上线的判定点。如果实测发现 dpkg 中断后**无法**用 `--configure -a` 恢复，则应回退为 05b-1。

---

## 10. 待决策项

| 编号 | 决策 | 建议 |
|---|---|---|
| D1 | 取消是否覆盖包事务 | **覆盖**，但分 05b-1 / 05b-2 两阶段 |
| D2 | 宽限期 | 10s，硬编码常量，不做设置项 |
| D3 | 宽限期后是否 SIGKILL | **否**。继续等待并如实提示 |
| D4 | 是否需要二次确认弹窗 | 包事务需要，update/clean 不需要 |
| D5 | 是否新增“修复”命令 | 本期只给可复制命令；真正的修复 UI 单独立 FR |
| D6 | `run_id` 生成方 | **前端生成**，后端校验格式与匹配 |
| D7 | PRD 是否补 FR/AC | **必须**。TR-UIR-01 明确其为 05b 落地前提 |

---

## 11. 附带发现：GUI 退出可能杀死正在运行的 apt（既有风险）

当前链路里 apt 的 stdout/stderr **直接继承** pkexec 的管道，而管道的读端在主进程。主进程退出（崩溃、被 kill、会话结束）后：

1. 读端关闭；
2. apt 下一次写 stdout 收到 `SIGPIPE`，默认动作是**终止进程**；
3. 如果此时 dpkg 正在写状态 → 与 TR-UIR-01 同样的半配置风险，而且用户什么都没点。

这不是 05b 引入的问题，但和 05b 是同一类风险。建议单独立项（暂记 TR-UIR-02）：

- 方案一：helper 用 `signal(SIGPIPE, SIG_IGN)` 并自己接管 apt 的 stdout/stderr 转发（改动较大，但最稳）；
- 方案二：helper 把 apt 的输出重定向到临时文件，父进程另行 tail（复杂，不推荐）。

在 05b 落地前，至少应在 UI 上提示“执行期间不要退出应用”。这条建议与 05b 独立，可先做。

---

## 12. 工作量估算

| 阶段 | 内容 | 人日 |
|---|---|---|
| S0 | E1 实验（pkexec stdin 透传） | 0.25 |
| S1 | helper：取消监听 + 进程组 + 信号 + 退出码 | 0.75 |
| S2 | priv_proxy：RunRegistry + piped stdin + RunOutcome | 0.75 |
| S3 | commands / model / api / 前端 run_id 透传 | 0.5 |
| S4 | 前端：双按钮、状态机、确认弹窗、中断后 broken 检测 | 1.0 |
| S5 | 单测 + VM 矩阵 E1~E9 | 1.5 |
| S6 | PRD FR/AC 回填与验收记录 | 0.5 |
| **合计** | | **约 5.25 人日** |

风险缓冲：dpkg 行为不确定性 +1 人日。**建议按 6 人日排期。**

---

## 13. 实施顺序（如果方案通过）

1. PRD 补 FR/AC（D7）——没有它不要写代码。
2. E1 实验，确认 stdin 通道。
3. Rust 侧：helper → priv_proxy → commands → model。
4. 单测跑绿（`cargo test`）。
5. 前端：run_id、取消按钮、状态机、确认弹窗。
6. VM 矩阵 E2~E9。
7. 验收记录与审计字段核对。
8. 全量回归：`npx tsc --noEmit`、`npm run build`、`cargo test`。

---

## 14. 一句话总结

**能做，但要把“取消”当成一次有代价的系统操作来设计：信号只由 helper 发、只发 SIGTERM、只打 apt 进程组、EOF 不算取消、锁不提前放、事后必须查 broken。**

> 界面上的“停止”按钮只需要一次点击；系统里的“停下来”需要一串彼此不信任的进程达成一致。这中间的每一行代码，都是在替用户挡住“装到一半”的坏结局。
