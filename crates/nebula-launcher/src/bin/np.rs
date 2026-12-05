//! `np`：Nebula 库管理器 CLI（逻辑在 `nebula_launcher::pkg::cli`，启动器也内置同一入口）。
//! 面板下载队列的 pid / 进度文件钩子在 `pkg::cli::run` 里，两个入口共用。

fn main() {
    let code = nebula_launcher::pkg::cli::run(std::env::args().skip(1).collect());
    std::process::exit(code);
}
