//! 执行器隔离子进程入口：只把参数转交给 nebula::extension::worker::worker_main。

/// 可选的内存统计分配器：默认只多一次原子读，开启 MEM_TRACK_ALLOCS 后才记账。
#[global_allocator]
static GLOBAL: nebula::base::memtrack::TrackingAllocator = nebula::base::memtrack::TrackingAllocator;

fn main() {
    std::process::exit(nebula::extension::worker::worker_main());
}
