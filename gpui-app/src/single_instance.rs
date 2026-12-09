//! 单实例：第一个进程在运行时创建一个用户级 Unix socket；
//! 后续进程连接后发送 SHOW 并退出，由第一个进程把窗口带到前台。
//!
//! 不依赖 Tauri；socket 放在 `$XDG_RUNTIME_DIR`，没有则退到 `/tmp`。

use std::io::Write;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};

pub struct InstanceGuard {
    path: Option<PathBuf>,
}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        if let Some(path) = &self.path {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// 返回 `Some((rx, guard))` 表示本进程是第一个实例；
/// 返回 `None` 表示已有实例，已通知它显示窗口，本进程应退出。
pub fn acquire() -> Option<(Receiver<()>, InstanceGuard)> {
    let path = socket_path();
    if let Ok(mut stream) = UnixStream::connect(&path) {
        let _ = stream.write_all(b"SHOW\n");
        return None;
    }

    // 连接失败：多半是上次异常退出留下的 socket。
    let _ = std::fs::remove_file(&path);
    match UnixListener::bind(&path) {
        Ok(listener) => {
            let (tx, rx) = channel();
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    if stream.is_ok() {
                        let _ = tx.send(());
                    }
                }
            });
            Some((
                rx,
                InstanceGuard {
                    path: Some(path),
                },
            ))
        }
        Err(error) => {
            eprintln!("[apt-gui] 单实例 socket 创建失败（{error}），继续运行");
            let (_tx, rx) = channel();
            Some((rx, InstanceGuard { path: None }))
        }
    }
}

fn socket_path() -> PathBuf {
    match std::env::var_os("XDG_RUNTIME_DIR") {
        Some(dir) => PathBuf::from(dir).join("apt-gui-gpui.sock"),
        None => PathBuf::from("/tmp/apt-gui-gpui.sock"),
    }
}
