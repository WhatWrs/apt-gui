# apt-gui

面向 Debian / Ubuntu 桌面的 APT 图形化包管理器。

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
| 偏好持久化 | 默认视图等 UI 偏好，重启保持（FR-16） |

明确不做的：依赖求解器、直接改 `/var/lib/dpkg/status`、多后端实现（dnf/pacman）、暗色主题、"中断后系统一定干净"的承诺。

---

## 技术栈

| 层 | 技术 |
|---|---|
| 桌面壳 | Tauri v2 |
| 前端 | React 18 + TypeScript + Vite |
| UI | shadcn/ui（Radix）+ Tailwind CSS 4 + lucide-react + sonner |
| 长列表 | `@tanstack/react-virtual` |
| 后端 | Rust（crate `apt-gui`，library `apt_gui_lib`） |
| 提权 | polkit + `pkexec` + 独立 helper 二进制 |

---

## 快速开始

```bash
npm install                 # 前端依赖
npm run tauri dev           # 开发运行（Tauri + Vite）
```

首次使用写操作前，必须先构建并安装 helper，否则提权链路不通：

```bash
cd src-tauri && cargo build --bin apt-gui-helper && cd ..
sudo bash deploy/install-helper.sh src-tauri/target/debug/apt-gui-helper
```

### 构建与回归

```bash
cd src-tauri && cargo test          # Rust 全量单测（不含 ignored）
npx tsc --noEmit                    # TS 类型检查
npm run build                       # 前端生产构建

npm run tauri build -- --no-bundle      # → src-tauri/target/release/apt-gui
npm run tauri build -- --bundles deb    # → .../bundle/deb/*.deb
```

> ⚠️ **不要直接跑 `npm run tauri build`**。`tauri.conf.json` 里 `bundle.targets = "all"`，Linux 上会同时尝试 rpm 和 AppImage——没有 `rpmbuild`、还要联网拉 `linuxdeploy`，结局要么失败要么干等。请显式指定 `--bundles`。

### 已知打包缺口

deb 内含 `usr/bin/{apt-gui, apt-gui-helper, bench_read}`，但 **polkit policy 不在包里**，且 `deploy/org.aptgui.policy` 声明的 `exec.path` 是 `/usr/libexec/apt-gui-helper`，与 deb 实际落盘的 `/usr/bin` 不一致。装完 deb 只完成一半，需补跑 `deploy/install-helper.sh`。

结论来自 `dpkg-deb -c` 与源码走查，**未在干净机器上实测安装行为**。

---

## 目录结构

```text
src/                      React 前端
├── App.tsx               主界面：标签页、包列表、详情、状态栏、弹窗编排
├── components/           FileQueryView / PreviewDialog / LiveRunDialog /
│                         LockWaitDialog / settings-dialog / ui/*（shadcn）
├── styles.css            设计系统唯一入口，视觉 token 只改这里
├── types.ts              与 Rust model.rs 对齐
└── lib/api.ts            invoke 封装，与 Tauri command 对齐

src-tauri/src/            Rust 后端
├── commands.rs           Tauri command 层：校验 + spawn_blocking + 事件推送
├── backend.rs            Backend trait（发行版中立契约）+ 输入校验
├── apt_backend.rs        AptBackend：apt/dpkg 调用、输出解析、业务编排
├── priv_proxy.rs         pkexec 拉起 helper、输出回传、run_id 注册
├── helper.rs             特权 helper：op 白名单、apt 拼装、SIGTERM 转发
├── index.rs              读路径索引（dpkg status + apt lists 懒加载）
├── lock.rs               应用级全局事务锁 + 外部 dpkg/apt 锁探测
├── parser.rs             Debian control 文件解析
├── txn_parser.rs         apt-get -s 输出解析（变更预览）
├── history.rs            history.log 解析
├── audit.rs              审计日志（append-only）
├── settings.rs           UI 偏好持久化（原子写）
└── model.rs              前后端共享数据结构与错误类型

deploy/                   polkit policy + helper 安装脚本
doc/                      PRD / 系分 / 各轮方案与验收记录
```

### 三条安全边界

1. **前端不执行系统调用**，所有 apt/dpkg 操作都在 Rust 侧。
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

产品版本 `0.1.0`，PRD v1.9 / 系分 v1.6。已实现 FR-01~12、14、16、17。

待实机验证的部分（VM 矩阵 E2~E9、FR-14 手工矩阵、UI 观感）和已知技术风险（`TR-08` dpkg 输出跨版本漂移等）统一记录在导览 §9，不在本文件维护——两份"当前状态"必然打架。
