//! Nebula 命令行入口：全局分配器与子命令分发，具体实现按分类放在 `cli` 模块。

mod cli;

/// 可选的内存统计分配器：默认只多一次原子读，开启 MEM_TRACK_ALLOCS 后才记账。
#[global_allocator]
static GLOBAL: nebula::memtrack::TrackingAllocator = nebula::memtrack::TrackingAllocator;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match cli::run(&args) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("nebula: {e}");
            2
        }
    };
    std::process::exit(code);
}
