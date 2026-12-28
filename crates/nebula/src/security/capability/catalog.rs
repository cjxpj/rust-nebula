//! 能力目录发布：把安全层能力映射写入 `runtime::registry` 的目录元数据。

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Once;

use super::guard::{builtin_path_cap, high_risk_cap, HIGH_RISK_CAPS};
use super::Cap;

/// 目录能力元数据是否已经发布。
static CATALOG_READY: AtomicBool = AtomicBool::new(false);
/// 懒发布只执行一次。
static ENSURE_ONCE: Once = Once::new();

/// 平台 / 宿主注入函数的目录占位：`(名称, 参数规则, 是否无上限)`。
const PLATFORM_STUBS: &[(&str, u32, bool)] = &[
    ("设备信息", 0, false),
    ("设备电量", 0, false),
    ("发送通知", 2, false),
    ("执行DEX", 4, false),
    ("Shizuku检查", 0, false),
    ("Shizuku执行", 1, false),
];

/// 桌面构建不再内置、由宿主注入或后续版本提供的旧表函数占位。
const HOST_STUBS: &[(&str, u32, bool)] = &[
    ("PHP", 0, true),
    ("Python", 0, true),
    ("打开浏览器", 0, true),
    ("回收站", 0, true),
    ("设置Ngrok", 0, true),
    ("音频转Silk", 0, true),
];

/// 需要 cargo feature 才注册的函数占位：`(名称, 参数规则, 是否无上限, 特性, 分组)`。
const FEATURE_STUBS: &[(&str, u32, bool, &str, crate::runtime::registry::BuiltinCategory)] = &[
    ("下载文件", 4, false, "http-client", crate::runtime::registry::BuiltinCategory::Io),
    ("访问", 2, false, "http-client", crate::runtime::registry::BuiltinCategory::Net),
    ("访问POST", 3, false, "http-client", crate::runtime::registry::BuiltinCategory::Net),
    ("访问转发", 1, false, "http-client", crate::runtime::registry::BuiltinCategory::Net),
    ("创建访问", 1, false, "http-client", crate::runtime::registry::BuiltinCategory::Net),
    ("访问上传", 6, false, "http-client", crate::runtime::registry::BuiltinCategory::Net),
    ("访问方法", 4, false, "http-client", crate::runtime::registry::BuiltinCategory::Net),
    ("腾讯接口", 7, false, "http-client", crate::runtime::registry::BuiltinCategory::Net),
    ("创建mysql", 5, false, "mysql", crate::runtime::registry::BuiltinCategory::Data),
    ("写图片", 2, false, "image", crate::runtime::registry::BuiltinCategory::Media),
    ("读图片", 2, false, "image", crate::runtime::registry::BuiltinCategory::Media),
    ("打开sqlite", 2, false, "sqlite", crate::runtime::registry::BuiltinCategory::Data),
    ("读sqlite", 3, false, "sqlite", crate::runtime::registry::BuiltinCategory::Data),
    ("写sqlite", 3, false, "sqlite", crate::runtime::registry::BuiltinCategory::Data),
    ("创建mongodb", 3, false, "mongodb", crate::runtime::registry::BuiltinCategory::Data),
    ("创建redis", 1, false, "redis", crate::runtime::registry::BuiltinCategory::Data),
    ("DNS解析", 2, false, "dns", crate::runtime::registry::BuiltinCategory::Net),
    ("监视目录", 5, false, "notify", crate::runtime::registry::BuiltinCategory::Io),
];

/// 旧表保留、当前只存在于注入类方法 / 历史版本的名称占位：`(名称, 分组)`。
const NON_GLOBAL_STUBS: &[(&str, crate::runtime::registry::BuiltinCategory)] = &[
    ("执行词库文件", crate::runtime::registry::BuiltinCategory::Io),
    ("加载证书", crate::runtime::registry::BuiltinCategory::System),
    ("加载域名证书", crate::runtime::registry::BuiltinCategory::System),
    ("设置客户端证书", crate::runtime::registry::BuiltinCategory::System),
    ("解压", crate::runtime::registry::BuiltinCategory::Io),
    ("全部解压", crate::runtime::registry::BuiltinCategory::Io),
    ("注册WS", crate::runtime::registry::BuiltinCategory::System),
    ("设置一键隔离", crate::runtime::registry::BuiltinCategory::System),
];

/// 确保目录与能力元数据已经发布（按需初始化内置函数注册表）。
pub fn ensure_catalog() {
    if CATALOG_READY.load(Ordering::Acquire) {
        return;
    }
    ENSURE_ONCE.call_once(|| {
        // 触发内置函数注册与目录发布；`crate::init` 是幂等的。
        crate::init();
        if !CATALOG_READY.load(Ordering::Acquire) {
            publish_catalog();
        }
        CATALOG_READY.store(true, Ordering::Release);
    });
}

/// 旧安全表里出现的全部函数名（去重、有序，供测试与目录审计使用）。
pub fn audit_table_names() -> Vec<&'static str> {
    let mut names: BTreeSet<&'static str> = BTreeSet::new();
    for (name, _) in crate::security::sandbox::PATH_FUNCS {
        names.insert(*name);
    }
    for (name, _) in crate::security::sandbox::NET_FUNCS {
        names.insert(*name);
    }
    for name in crate::security::sandbox::PROCESS_EXEC {
        names.insert(*name);
    }
    for (name, _) in HIGH_RISK_CAPS {
        names.insert(*name);
    }
    for name in crate::security::sandbox::BLOCKED {
        names.insert(*name);
    }
    names.into_iter().collect()
}

/// 旧表高危函数 → 能力代码（审计用）。
pub fn audit_high_risk() -> Vec<(&'static str, &'static str)> {
    let mut out: Vec<(&'static str, &'static str)> = HIGH_RISK_CAPS
        .iter()
        .map(|(name, cap)| (*name, cap.code()))
        .collect();
    out.sort();
    out
}

/// 旧表声明的能力快照：`(函数名, [(能力代码, 参数下标, 是否网络资源)])`。
pub fn audit_expected_caps() -> Vec<(String, Vec<(&'static str, Vec<u8>, bool)>)> {
    let mut names: BTreeSet<String> = audit_table_names()
        .into_iter()
        .map(str::to_string)
        .collect();
    names.extend(PLATFORM_STUBS.iter().map(|(name, _, _)| (*name).to_string()));
    let mut out = Vec::new();
    for name in names {
        let caps: Vec<(&'static str, Vec<u8>, bool)> = caps_for(&name)
            .into_iter()
            .map(|(cap, indexes, net)| (cap, indexes.to_vec(), net))
            .collect();
        out.push((name, caps));
    }
    out
}

/// 把旧安全表的能力声明发布到目录元数据（幂等）。
pub fn publish_catalog() {
    let mut names: BTreeSet<String> = crate::runtime::registry::list_funcs()
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    for (name, _) in crate::security::sandbox::PATH_FUNCS {
        names.insert((*name).to_string());
    }
    for (name, _) in crate::security::sandbox::NET_FUNCS {
        names.insert((*name).to_string());
    }
    for name in crate::security::sandbox::PROCESS_EXEC {
        names.insert((*name).to_string());
    }
    for (name, _) in HIGH_RISK_CAPS {
        names.insert((*name).to_string());
    }
    for name in crate::security::sandbox::BLOCKED {
        names.insert((*name).to_string());
    }
    // 桌面构建里不注册的平台函数用目录占位说明来源与能力。
    let availability = crate::runtime::registry::catalog::intern_availability(&[
        crate::runtime::registry::Availability::Platform("android"),
    ]);
    for (name, l, unlimited) in PLATFORM_STUBS {
        names.insert((*name).to_string());
        if !crate::runtime::registry::has_func(name) {
            crate::runtime::registry::declare_meta(
                name,
                *l,
                *unlimited,
                crate::runtime::registry::BuiltinCategory::System,
                availability,
                crate::runtime::registry::Stability::Stable,
            );
        }
    }
    let host_availability = crate::runtime::registry::catalog::intern_availability(&[
        crate::runtime::registry::Availability::Platform("host"),
    ]);
    for (name, l, unlimited) in HOST_STUBS {
        names.insert((*name).to_string());
        if !crate::runtime::registry::has_func(name) {
            crate::runtime::registry::declare_meta(
                name,
                *l,
                *unlimited,
                crate::runtime::registry::BuiltinCategory::System,
                host_availability,
                crate::runtime::registry::Stability::Stable,
            );
        }
    }
    // 特性开关裁剪掉的函数：目录保留占位并标明所需特性。
    for (name, l, unlimited, feature, category) in FEATURE_STUBS {
        names.insert((*name).to_string());
        if !crate::runtime::registry::has_func(name) {
            let availability = crate::runtime::registry::catalog::intern_availability(&[
                crate::runtime::registry::Availability::Desktop,
                crate::runtime::registry::Availability::Feature(feature),
            ]);
            crate::runtime::registry::declare_meta(
                name,
                *l,
                *unlimited,
                *category,
                availability,
                crate::runtime::registry::Stability::Stable,
            );
        }
    }
    // 旧表保留但当前只作为注入类方法存在的名称。
    for (name, category) in NON_GLOBAL_STUBS {
        names.insert((*name).to_string());
        if !crate::runtime::registry::has_func(name) {
            crate::runtime::registry::declare_meta(
                name,
                0,
                true,
                *category,
                host_availability,
                crate::runtime::registry::Stability::Stable,
            );
        }
    }
    for name in &names {
        for (cap, indexes, net_resource) in caps_for(name) {
            crate::runtime::registry::reg_cap(name, cap, indexes, net_resource);
        }
    }
    CATALOG_READY.store(true, Ordering::Release);
}

/// 计算一个函数在旧表中的能力声明（与旧 guard_builtin 的判定顺序一致）。
fn caps_for(name: &str) -> Vec<(&'static str, &'static [u8], bool)> {
    use crate::runtime::registry::catalog::intern_arg_indexes;
    let mut out: Vec<(&'static str, &'static [u8], bool)> = Vec::new();
    if let Some((_, idxs)) = crate::security::sandbox::PATH_FUNCS
        .iter()
        .find(|(rule, _)| *rule == name)
    {
        if let Some(cap) = builtin_path_cap(name) {
            let bytes: Vec<u8> = idxs.iter().map(|&i| i as u8).collect();
            out.push((cap.code(), intern_arg_indexes(&bytes), false));
        }
    }
    if let Some((_, idx)) = crate::security::sandbox::NET_FUNCS
        .iter()
        .find(|(rule, _)| *rule == name)
    {
        out.push((
            Cap::NetOut.code(),
            intern_arg_indexes(&[*idx as u8]),
            true,
        ));
    }
    if crate::security::sandbox::PROCESS_EXEC.contains(&name) {
        out.push((Cap::ProcSpawn.code(), intern_arg_indexes(&[1]), false));
    }
    if out.is_empty() {
        if let Some(cap) = high_risk_cap(name) {
            let net_resource = matches!(cap, Cap::NetOut | Cap::NetListen);
            out.push((cap.code(), intern_arg_indexes(&[1]), net_resource));
        } else if crate::security::sandbox::is_blocked(name) {
            // 旧逻辑对只进黑名单的函数直接以「共享状态 / 任意」拒绝，不读取参数。
            out.push((Cap::StateShared.code(), intern_arg_indexes(&[]), false));
        }
    }
    out
}
