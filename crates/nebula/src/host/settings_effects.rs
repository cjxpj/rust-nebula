//! 宿主配置项的运行时副作用应用：由全局变量写入后调用。

use crate::host::settings::dic_cache_mem_enabled;

/// 应用配置修改后的运行时副作用（重建能力策略 / 沙箱 / 清理编译缓存）。
pub fn apply_runtime_side_effects(name: &str) {
    let key = name.trim().to_ascii_uppercase();
    match key.as_str() {
        "CAPABILITY_MODE" | "CAPABILITY_POLICY" => {
            let _ = crate::security::capability::install_from_settings();
        }
        "DISABLE_SANDBOX" | "ALLOW_PATHS" | "ALLOW_NET" => {
            crate::security::sandbox::apply_global_from_runtime();
        }
        "MEM_TRACK_ALLOCS" => {
            crate::base::memtrack::set_enabled(crate::host::settings::mem_track_allocs());
        }
        "DIC_CACHE_MEM" => {
            // 关闭时立即释放已驻留的编译产物，不再占用内存；重新开启后从空开始积累。
            crate::runtime::dict::compile_cache::set_config(Default::default());
            if !dic_cache_mem_enabled() {
                crate::runtime::dict::compile_cache::clear();
            }
        }
        k if k.starts_with("DIC_CACHE_") => {
            crate::runtime::dict::compile_cache::set_config(Default::default());
        }
        _ => {}
    }
}
