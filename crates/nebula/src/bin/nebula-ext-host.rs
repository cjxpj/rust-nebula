//! 进程外扩展宿主（R5）：只做协议与 DLL 加载，不暴露用户命令。

fn main() {
    std::process::exit(nebula::extension::ext_host::host_main());
}
