//! 执行器隔离子进程入口：只把参数转交给 nebula::worker::worker_main。
//!
//! 引擎用隐藏参数 --nebula-internal=exec-worker 启动本程序；直接运行会打印用法并
//! 以退出码 2 结束（见 worker_main）。独立成 bin 而不是复用到 nebula-cli：worker
//! 需要尽可能小的启动面（不解析用户命令、不带宿主 CLI 的依赖初始化）。

/// 可选的内存统计分配器：默认只多一次原子读，开启 MEM_TRACK_ALLOCS 后才记账。
#[global_allocator]
static GLOBAL: nebula::memtrack::TrackingAllocator = nebula::memtrack::TrackingAllocator;

fn main() {
    std::process::exit(nebula::worker::worker_main());
}
