//! R3 能力策略集成测试：Legacy 沿用旧行为、Enforce 拒绝/放行、执行器子策略收窄。

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use nebula::security::capability::{self, Cap, CapLayer, CapMode, CapPolicy, Layer};
use nebula::runtime::core::inputs::Args;
use nebula::security::sandbox::{self, Sandbox};

/// 策略与沙箱都是进程级状态，测试内部串行，避免互相污染。
static LOCK: Mutex<()> = Mutex::new(());

fn lock() -> std::sync::MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn reset() {
    capability::clear_policy();
    sandbox::set_sandbox(Sandbox::new());
}

fn args(items: &[&str]) -> Args {
    Args::from_strings(items.iter().map(|item| item.to_string()).collect())
}

fn temp_root(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("nebula-cap-{}-{}", tag, std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn allow_layer(cap: Cap, root: &Path, layer: Layer) -> CapLayer {
    CapLayer::new(layer).allow(cap, &root.to_string_lossy())
}

fn write_policy(root: &Path) -> CapPolicy {
    CapPolicy::new(CapMode::Enforce).with_layer(allow_layer(Cap::FsWrite, root, Layer::Manifest))
}

#[test]
fn legacy_mode_keeps_old_behavior() {
    let _guard = lock();
    reset();
    capability::set_policy(CapPolicy::legacy());
    let root = temp_root("legacy");
    let inside = root.join("a.txt");
    let inside = inside.to_string_lossy().to_string();
    assert!(sandbox::guard_call("写", &args(&["写", &inside])).is_ok());
    // 旧沙箱未启用时网络访问不受限制，Legacy 能力模式必须保持这一点。
    assert!(sandbox::guard_call("访问", &args(&["访问", "http://127.0.0.1:9/x"])).is_ok());
    reset();
}

#[test]
fn enforce_empty_rejects_fs_write_with_capability_error() {
    let _guard = lock();
    reset();
    capability::set_policy(CapPolicy::enforce_empty());
    let err = sandbox::guard_call("写", &args(&["写", "C:/nebula-cap-denied.txt"]))
        .expect_err("未声明文件写必须拒绝");
    let text = err.to_string();
    assert!(text.contains("权限不足：文件写"), "错误应含能力名：{text}");
    assert!(text.contains("（函数 写）"), "错误应含函数名：{text}");
    assert!(text.contains("需要"), "错误应含资源占位：{text}");
    reset();
}

#[test]
fn manifest_path_grant_allows_inside_and_rejects_outside() {
    let _guard = lock();
    reset();
    let root = temp_root("grant");
    capability::set_policy(write_policy(&root));
    let inside = root.join("sub").join("a.txt");
    let inside = inside.to_string_lossy().to_string();
    assert!(sandbox::guard_call("写", &args(&["写", &inside])).is_ok());
    let outside = std::env::temp_dir()
        .join("nebula-cap-outside")
        .join("b.txt")
        .to_string_lossy()
        .to_string();
    let err = sandbox::guard_call("写", &args(&["写", &outside]))
        .expect_err("路径越界必须拒绝");
    assert!(err.to_string().contains("权限不足：文件写"), "{err}");
    reset();
}

#[test]
fn ini_manifest_grants_are_enforced() {
    let _guard = lock();
    reset();
    let root = temp_root("ini");
    let text = format!(
        "[能力]\n能力版本 = 1\n能力模式 = 声明\n允许文件写 = {}\n",
        root.display()
    );
    let policy = capability::from_ini(&text).expect("清单应解析成功");
    assert!(policy.is_enforce());
    capability::set_policy(policy);
    let inside = root.join("a.txt").to_string_lossy().to_string();
    assert!(sandbox::guard_call("写", &args(&["写", &inside])).is_ok());
    let outside = std::env::temp_dir()
        .join("nebula-cap-ini-outside")
        .join("b.txt")
        .to_string_lossy()
        .to_string();
    assert!(sandbox::guard_call("写", &args(&["写", &outside])).is_err());
    reset();
}

#[test]
fn net_host_grant_allows_declared_and_rejects_others() {
    let _guard = lock();
    reset();
    let policy = CapPolicy::new(CapMode::Enforce).with_layer(
        CapLayer::new(Layer::Manifest).allow(Cap::NetOut, "example.com"),
    );
    capability::set_policy(policy);
    assert!(sandbox::guard_call(
        "访问",
        &args(&["访问", "http://example.com/data"])
    )
    .is_ok());
    let err = sandbox::guard_call("访问", &args(&["访问", "http://evil.example.net/x"]))
        .expect_err("未声明主机必须拒绝");
    let text = err.to_string();
    assert!(text.contains("权限不足：网络出"), "{text}");
    assert!(text.contains("（函数 访问）"), "{text}");
    reset();
}

#[test]
fn child_policy_can_only_narrow() {
    let _guard = lock();
    reset();
    let root = temp_root("child");
    capability::set_policy(write_policy(&root));
    let inside = root.join("a.txt").to_string_lossy().to_string();
    {
        let _scope = capability::enter_child(CapPolicy::enforce_empty());
        assert!(
            sandbox::guard_call("写", &args(&["写", &inside])).is_err(),
            "子策略 Enforce 应拒绝父策略允许的写入"
        );
    }
    assert!(sandbox::guard_call("写", &args(&["写", &inside])).is_ok());

    // 反向：父策略拒绝时，子策略即使声明允许也不能放宽。
    capability::set_policy(CapPolicy::enforce_empty());
    {
        let _scope = capability::enter_child(write_policy(&root));
        assert!(
            sandbox::guard_call("写", &args(&["写", &inside])).is_err(),
            "子策略不能放宽父策略"
        );
    }
    reset();
}

#[test]
fn native_method_guard_enforces_capability() {
    let _guard = lock();
    reset();
    let root = temp_root("native");
    let zip = root.join("a.zip");
    let out = root.join("out");
    let zip = zip.to_string_lossy().to_string();
    let out = out.to_string_lossy().to_string();
    capability::set_policy(CapPolicy::enforce_empty());
    let err = sandbox::guard_native("ZIP工具", "解压", &[zip.clone(), out.clone()])
        .expect_err("未声明文件写时原生解压必须拒绝");
    let text = err.to_string();
    assert!(text.contains("权限不足：文件写"), "{text}");
    assert!(text.contains("ZIP工具.解压"), "{text}");
    capability::set_policy(write_policy(&root));
    assert!(sandbox::guard_native("ZIP工具", "解压", &[zip, out]).is_ok());
    reset();
}

#[test]
fn unmapped_high_risk_function_is_denied_by_default() {
    let _guard = lock();
    reset();
    capability::set_policy(CapPolicy::enforce_empty());
    let err = sandbox::guard_call("备份服务器", &args(&["备份服务器"]))
        .expect_err("未映射的高危函数在 Enforce 下必须默认拒绝");
    let text = err.to_string();
    assert!(text.contains("权限不足：共享状态"), "{text}");
    assert!(text.contains("（函数 备份服务器）"), "{text}");
    reset();
}
