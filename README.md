# apt-gui

面向 Debian / Ubuntu 桌面的 APT 图形化包管理器，界面使用 **GPUI + Ely** 原生渲染。

它不是把 `apt install` 包一层按钮，而是围绕**让包管理操作可见、可预览、可回滚、可中断**重新设计交互：写操作先 dry-run 预览，展示分类变更清单和等效 apt 命令，用户确认后才执行；主进程全程普通用户，只有执行段经 polkit 提权。

产品定位不是"比 apt 更聪明"，而是**把 apt 已经算好的结果，用人能看懂的方式呈现出来**。依赖求解、下载、dpkg 状态变更都交给 apt/dpkg 本身。

---

## 能做什么

| 能力 | 说明 |
|---|---|
| 搜索 / 浏览 / 详情 | 包列表虚拟滚动，详情含依赖、被依赖、安装状态（FR-01~03） |
| 安装 / 卸载 / purge | 先 dry-run 预览再执行（FR-04、FR-06） |
| 升级 | 区分 `upgrade` 与 `dist-upgrade`（FR-05） |
| 实时输出与中断 | 执行中逐行回传 stdout，可请求中断，只发 `SIGTERM`，中断后自动做 broken 检测（FR-07、FR-17） |
| 提权 | polkit + `pkexec` + 独立 helper；口令不进应用、不落日志（FR-09） |
| 源与缓存 | 刷新软件源、clean、autoremove（FR-10、FR-11） |
| 历史与审计 | `history.log` 解析 + 自建 `audit.jsonl`（FR-08） |
| 等效命令 | 每个写操作展示等价的命令行写法（FR-12） |
| 文件归属查询 | `dpkg -L` / `dpkg -S`，只读、零提权、不加锁（FR-14） |
| 偏好持久化 | 默认视图、默认主题等 UI 偏好，重启保持（FR-16） |
| 原生界面 | GPUI 列表/详情/历史/文件归属/设置；浅色/深色主题；窄屏详情全页 |

明确不做的：依赖求解器、直接改 `/var/lib/dpkg/status`、多后端实现（dnf/pacman）、"中断后系统一定干净"的承诺。

---

## 技术栈

| 层 | 技术 |
|---|---|
| 桌面界面 | GPUI（`gpui-pre`）+ Ely GPUI Components |
| 后端 | Rust（crate `apt-gui`，library `apt_gui_lib`） |
| 提权 | polkit + `pkexec` + 独立 helper 二进制 |
| 打包 | `deploy/build-deb.sh`（deb 含主程序、helper、policy、desktop、图标） |

旧的 Tauri / React 前端已经移除；`src-tauri/` 现在只是后端库与 helper 的目录名，不再包含 Tauri 入口。

---

## 快速开始

构建并运行原生界面：

```bash
cargo build --release --manifest-path gpui-app/Cargo.toml --bin apt-gui-gpui
./gpui-app/target/release/apt-gui-gpui
```

首次使用写操作前，先构建并安装 helper：

```bash
cargo build --release --manifest-path src-tauri/Cargo.toml --bin apt-gui-helper
sudo bash deploy/install-helper.sh src-tauri/target/release/apt-gui-helper
```

### 构建 deb

```bash
bash deploy/build-deb.sh
# → gpui-app/target/deb/apt-gui-gpui_<version>_<arch>.deb
```

deb 内含主程序、helper、polkit policy、desktop 文件和图标。

### 回归

```bash
cargo test --manifest-path src-tauri/Cargo.toml
cargo check --manifest-path gpui-app/Cargo.toml
```

---

## 目录结构

```text
gpui-app/                 GPUI 原生界面
├── src/main.rs           窗口、启动主题、单实例
├── src/app.rs            列表/详情/历史/文件归属/设置/预览/执行/取消
├── src/data.rs           DataService：全部走 AptBackend
└── src/single_instance.rs 用户级 Unix socket 单实例

src-tauri/                后端库与 helper（不再含 Tauri 界面）
├── src/apt_backend.rs    AptBackend：apt/dpkg 调用、解析、业务编排
├── src/backend.rs        Backend trait（发行版中立契约）+ 输入校验
├── src/priv_proxy.rs     pkexec 拉起 helper、输出回传、run_id 注册
├── src/helper.rs         特权 helper：op 白名单、apt 拼装、SIGTERM 转发
├── src/index.rs          读路径索引（dpkg status + apt lists 懒加载）
├── src/lock.rs           应用级全局事务锁 + 外部 dpkg/apt 锁探测
├── src/parser.rs         Debian control 文件解析
├── src/txn_parser.rs     apt-get -s 输出解析（变更预览）
├── src/history.rs        history.log 解析
├── src/audit.rs          审计日志（append-only）
├── src/settings.rs       UI 偏好持久化（原子写）
├── src/model.rs          后端数据结构与错误类型
└── src/bin/              apt-gui-helper / bench_read

deploy/                   polkit policy、helper 安装、GPUI deb 构建
doc/                      PRD / 系分 / 各轮方案与验收记录
```

### 三条安全边界

1. **前端不执行系统调用**，所有 apt/dpkg 操作都在 Rust 后端。
2. **主进程不是 root**，只有 helper 提权；每次执行独立拉起、结束即退出，不常驻、不缓存授权。
3. **读写路径分离**：读操作零提权；写操作才过 polkit，且只传结构化 `--op` / `--pkg`。

配套硬约束：全部外部命令用 `Command::arg()` 数组（禁止 shell 拼接）、包名白名单 `[A-Za-z0-9+.-]`、apt 的 stdin 必须为 `null`、取消只发 `SIGTERM` 不发 `SIGKILL`、EOF 不等于取消。完整红线清单见导览 §8。

---

## 文档在哪

**需求与设计的事实源是 `doc/PRD.md` 和 `doc/系分.md`，本 README 只是门面，会滞后。**

| 文档 | 用途 |
|---|---|
| [`doc/项目导览与更新指南.md`](doc/项目导览与更新指南.md) | **新人先读这个**：模块职责、改动流程、安全红线、常见坑 |
| [`doc/PRD.md`](doc/PRD.md) | 产品需求：背景、范围、FR/BR/NFR、AC、风险 |
| [`doc/系分.md`](doc/系分.md) | 系统设计：模块、数据结构、接口、流程、可靠性、TR |
| `doc/create-plan/M*/` | 真机采样记录（真实 apt/dpkg 输出、性能数字） |
| `doc/update-plan/<TOPIC>-<日期>/` | 较大改动的方案、OI 技术决策、阶段验收记录 |

改代码前的规矩：**需求先落 PRD，设计先落系分，代码最后写。** 顺序反了，文档就变成追认而不是约束。

---

## 当前状态

产品版本 `0.1.1`。界面已切换为 GPUI 原生实现，旧的 Tauri / React 前端已删除。

待实机验证的重点：真实 polkit 写操作（安装/卸载/升级/锁定/刷新/取消）、历史与文件页的键盘 Tab 顺序。详细验收记录见 `doc/update-plan/GPUI_MIGRATION-2026-12-08/实际改动.md`。
