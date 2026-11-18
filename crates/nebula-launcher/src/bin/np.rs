//! `np`：Nebula 库管理器 CLI（逻辑在 `nebula_launcher::pkg::cli`，启动器也内置同一入口）。

fn main() {
    std::process::exit(nebula_launcher::pkg::cli::run(std::env::args().skip(1).collect()));
}
