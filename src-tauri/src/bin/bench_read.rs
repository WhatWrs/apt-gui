//! M0 性能原型：读路径索引解析耗时基准（对应 NFR-01）
//!
//! 用法：
//!   cargo run --bin bench_read -- <path-to-Packages-file>
//!
//! 从真实 `/var/lib/apt/lists/*_Packages` 文件测量全量索引构建耗时。
//! 对应系分 DEC-02/MOD-Index 与 PRD NFR-01（6万包首屏 <3s）。

use std::fs;
use std::time::Instant;

fn main() {
    let path = std::env::args().nth(1).unwrap_or_else(|| {
        eprintln!("用法: bench_read <Packages文件路径>");
        std::process::exit(1);
    });

    // 读取整个文件（对 54MB 用 mmap 风格一次性读入）
    let read_start = Instant::now();
    let content = match fs::read_to_string(&path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("读取失败 {}: {}", path, e);
            std::process::exit(1);
        }
    };
    let read_time = read_start.elapsed();
    let file_mb = content.len() as f64 / 1_048_576.0;

    // 解析
    let parse_start = Instant::now();
    let entries = apt_gui_lib::parser::parse_index(&content);
    let parse_time = parse_start.elapsed();

    println!("═══ 读路径性能原型 ═══");
    println!("文件: {}", path);
    println!("文件大小: {:.1} MB", file_mb);
    println!("包记录数: {}", entries.len());
    println!("磁盘读取耗时: {:.2} ms", read_time.as_secs_f64() * 1000.0);
    println!(
        "索引解析耗时: {:.2} ms",
        parse_time.as_secs_f64() * 1000.0
    );
    println!(
        "总耗时: {:.2} ms",
        (read_time + parse_time).as_secs_f64() * 1000.0
    );
    println!(
        "吞吐: {:.0} 包/秒",
        entries.len() as f64 / (read_time + parse_time).as_secs_f64().max(1e-9)
    );
    println!("=== 首屏(<3s)判定 ===");
    if (read_time + parse_time) < std::time::Duration::from_millis(3000) {
        println!("✅ 满足 NFR-01（<3s）");
    } else {
        println!("❌ 未满足 NFR-01（>=3s）");
    }
    println!("=== 抽样前 3 条 ===");
    for e in entries.iter().take(3) {
        println!("  {} ({} | {}KB | {})", e.name, e.version, e.size, e.section);
    }
}
