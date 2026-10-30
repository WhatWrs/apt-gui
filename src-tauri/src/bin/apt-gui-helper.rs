//! apt-gui-helper：PrivHelper 独立二进制入口
//!
//! 由主进程经 `pkexec` 以 root 身份拉起。只接受结构化参数（--op / --pkg），
//! 拒绝任何原始命令字符串。具体逻辑在 [`apt_gui_lib::helper`]（可单测）。
//!
//! # 用法
//! ```text
//! apt-gui-helper --op install --pkg bash --pkg coreutils
//! apt-gui-helper --op autoremove
//! apt-gui-helper --op clean
//! ```
//!
//! 退出码约定：0=成功；2=参数非法；3=apt 子进程拉起失败；其他=apt 退出码。

fn main() {
    let argv: Vec<String> = std::env::args().collect();
    std::process::exit(apt_gui_lib::helper::run_as_root(&argv));
}
