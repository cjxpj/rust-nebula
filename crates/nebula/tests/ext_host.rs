//! R5 进程外扩展宿主：默认关闭、宿主侧拒绝、超时/崩溃隔离与正常调用。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, MutexGuard, OnceLock};

use nebula::extension::ext_host;
use nebula::extension::extloader;
use nebula::security::extsign::{file_sha256, sign_file, sign_files, write_signature, KeyPair};
use nebula::builtins;
use nebula::runtime::core::inputs::{Args, DicInputs};
use nebula::runtime::core::model::SingleValue;
use nebula::runtime::dict::runner::NebulaDic;
use nebula::runtime::core::value::{DicVal, Value};

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn host_program() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_nebula-ext-host"))
}

fn temp_dir(tag: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("nebula-ext-host-{}-{}", std::process::id(), tag));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

fn seed_of(tag: &str) -> u8 {
    let n: u32 = tag.bytes().map(|b| b as u32).sum();
    (n % 200) as u8 + 17
}

struct Fixture {
    root: PathBuf,
    lib_dir: PathBuf,
    ext_dir: PathBuf,
    seal: PathBuf,
    key: KeyPair,
}

fn fixture(tag: &str) -> Fixture {
    let root = temp_dir(tag);
    let lib_dir = root.join("alice");
    let ext_dir = lib_dir.join("扩展");
    fs::create_dir_all(&ext_dir).unwrap();
    let seal = root.join("seal");
    fs::create_dir_all(&seal).unwrap();
    let key = KeyPair::from_seed("alice", &[seed_of(tag); 32]).unwrap();
    let mut keys = serde_json::Map::new();
    keys.insert(
        key.key_id.clone(),
        serde_json::json!({ "publisher": "alice", "public_key": key.public_base64() }),
    );
    let trust = serde_json::json!({ "version": 1, "keys": keys });
    fs::write(
        root.join("trusted-keys.json"),
        serde_json::to_vec_pretty(&trust).unwrap(),
    )
    .unwrap();
    Fixture {
        root,
        lib_dir,
        ext_dir,
        seal,
        key,
    }
}

fn install_unsigned(f: &Fixture) -> PathBuf {
    let ext = f.ext_dir.join("demo.dll");
    fs::copy(fake_dll(), &ext).unwrap();
    ext
}

fn install_signed(f: &Fixture) -> PathBuf {
    let ext = install_unsigned(f);
    let sig = sign_files(&ext, &[], &f.key).unwrap();
    write_signature(&ext, &sig, true).unwrap();
    ext
}

fn write_revocations(f: &Fixture, key_ids: &[&str], hashes: &[&str]) {
    let body = serde_json::json!({
        "version": 1,
        "key_ids": key_ids,
        "sha256": hashes,
    });
    fs::write(
        f.root.join("revoked-extensions.json"),
        serde_json::to_vec_pretty(&body).unwrap(),
    )
    .unwrap();
}

fn call_registered(owner: &str, func: &str) -> Result<String, String> {
    let def = builtins::get_func_owned(func, Some(owner))
        .ok_or_else(|| format!("函数 {func} 未在库 {owner} 注册"))?;
    let dic = NebulaDic::from_text("", "").data.clone();
    let args = Args::from_strings(vec![func.to_string()]);
    let mut di = DicInputs::new(dic, DicVal::new(), args, SingleValue::arc());
    match (def.func)(&mut di) {
        Ok(Value::Str(s)) => Ok(s),
        Ok(other) => Err(format!("返回类型不是字符串：{other:?}")),
        Err(e) => Err(e.to_string()),
    }
}

fn reset_env() {
    extloader::close_all();
    ext_host::reset_enabled();
    ext_host::reset_host_config();
}

fn enable_host(f: &Fixture, timeout_ms: u64, max_restarts: u32) {
    ext_host::set_enabled(true);
    ext_host::configure_host(host_program(), &f.seal, timeout_ms, max_restarts);
}

fn sealed_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            sealed_files(&p, out);
        } else {
            out.push(p);
        }
    }
}

const FAKE_EXT_SOURCE: &str = r#"
use std::ffi::{c_char, CStr, CString};
use std::sync::OnceLock;

fn names() -> &'static Vec<CString> {
    static NAMES: OnceLock<Vec<CString>> = OnceLock::new();
    NAMES.get_or_init(|| {
        vec![
            CString::new("测试正常").unwrap(),
            CString::new("测试崩溃").unwrap(),
            CString::new("测试超时").unwrap(),
        ]
    })
}

fn ls() -> &'static CString {
    static LS: OnceLock<CString> = OnceLock::new();
    LS.get_or_init(|| CString::new("0").unwrap())
}

#[no_mangle]
pub extern "C" fn ext_init() -> i32 {
    0
}

#[no_mangle]
pub extern "C" fn ext_close() {}

#[no_mangle]
pub extern "C" fn ext_count() -> i32 {
    names().len() as i32
}

#[no_mangle]
pub extern "C" fn ext_name(index: i32) -> *const c_char {
    names()
        .get(index as usize)
        .map(|s| s.as_ptr())
        .unwrap_or(std::ptr::null())
}

#[no_mangle]
pub extern "C" fn ext_l(_index: i32) -> *const c_char {
    ls().as_ptr()
}

#[no_mangle]
pub unsafe extern "C" fn ext_call(
    name: *const c_char,
    _args: *const *const c_char,
    _argc: i32,
    err: *mut *const c_char,
) -> *const c_char {
    if name.is_null() {
        return std::ptr::null();
    }
    let name = CStr::from_ptr(name).to_string_lossy().into_owned();
    if name == "测试正常" {
        static OUT: OnceLock<CString> = OnceLock::new();
        return OUT.get_or_init(|| CString::new("宿主正常").unwrap()).as_ptr();
    }
    if name == "测试崩溃" {
        std::process::abort();
    }
    if name == "测试超时" {
        loop {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
    if !err.is_null() {
        static E: OnceLock<CString> = OnceLock::new();
        *err = E.get_or_init(|| CString::new("未知函数").unwrap()).as_ptr();
    }
    std::ptr::null()
}
"#;

/// 合法的旁加载辅助库：只导出普通函数，不导出任何 `ext_*`。
const HELPER_SOURCE: &str = r#"
#[no_mangle]
pub extern "C" fn helper_value() -> i32 { 1 }
"#;

/// 用 rustc 现场编译假扩展 DLL，避免提交二进制夹具。
fn fake_dll() -> &'static Path {
    static DLL: OnceLock<PathBuf> = OnceLock::new();
    DLL.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("nebula-ext-host-dll-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let src = dir.join("fake_ext.rs");
        fs::write(&src, FAKE_EXT_SOURCE).unwrap();
        let dll = dir.join("fake_ext.dll");
        let rustc = nebula::base::config::env_var("RUSTC", "rustc");
        let output = Command::new(rustc)
            .arg("--crate-type=cdylib")
            .arg("-O")
            .arg("--edition=2021")
            .arg("-o")
            .arg(&dll)
            .arg(&src)
            .output()
            .expect("无法运行 rustc；测试需要 Rust 工具链");
        assert!(
            output.status.success(),
            "编译假扩展失败：\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(dll.is_file(), "rustc 未生成 {}", dll.display());
        dll
    })
    .as_path()
}

/// 用 rustc 现场编译一个没有 `ext_*` 导出的辅助库 DLL。
fn helper_dll() -> &'static Path {
    static DLL: OnceLock<PathBuf> = OnceLock::new();
    DLL.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("nebula-ext-host-helper-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let src = dir.join("helper.rs");
        fs::write(&src, HELPER_SOURCE).unwrap();
        let dll = dir.join("helper.dll");
        let rustc = nebula::base::config::env_var("RUSTC", "rustc");
        let output = Command::new(rustc)
            .arg("--crate-type=cdylib")
            .arg("-O")
            .arg("--edition=2021")
            .arg("-o")
            .arg(&dll)
            .arg(&src)
            .output()
            .expect("无法运行 rustc；测试需要 Rust 工具链");
        assert!(
            output.status.success(),
            "编译辅助库失败：\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(dll.is_file(), "rustc 未生成 {}", dll.display());
        dll
    })
    .as_path()
}

/// 宿主模式：同目录辅助库即使单独签名，也会被宿主识别为辅助库并跳过。
#[test]
fn host_skips_signed_helper_library() {
    let _g = serial();
    reset_env();
    let f = fixture("host-helper");
    install_signed(&f);
    let helper = f.ext_dir.join("helper.dll");
    fs::copy(helper_dll(), &helper).unwrap();
    let helper_sig = sign_file(&helper, &f.key).unwrap();
    write_signature(&helper, &helper_sig, true).unwrap();
    enable_host(&f, 20_000, 1);

    extloader::load_for_lib("宿主辅助", &f.lib_dir).expect("辅助库应被跳过而不是报错");
    assert_eq!(call_registered("宿主辅助", "测试正常").unwrap(), "宿主正常");
    assert!(builtins::get_func_owned("helper_value", Some("宿主辅助")).is_none());
    extloader::close_lib("宿主辅助");
    reset_env();
}

#[test]
fn default_off_rejects_unsigned_in_process_without_host() {
    let _g = serial();
    reset_env();
    let f = fixture("default-off");
    install_unsigned(&f);
    assert!(!ext_host::enabled(), "EXT_HOST 默认必须关闭");

    let err = extloader::load_for_lib("默认关闭", &f.lib_dir)
        .expect_err("未签名扩展必须被拒绝")
        .to_string();
    assert!(err.contains("扩展未签名"), "{err}");
    assert!(!err.contains("扩展宿主"), "默认关闭时不得启动宿主：{err}");
    assert!(!f.seal.exists() || fs::read_dir(&f.seal).unwrap().next().is_none());
    reset_env();
}

#[test]
fn host_rejects_unsigned_without_fallback() {
    let _g = serial();
    reset_env();
    let f = fixture("host-unsigned");
    install_unsigned(&f);
    enable_host(&f, 10_000, 0);

    let err = extloader::load_for_lib("宿主未签名", &f.lib_dir)
        .expect_err("宿主必须拒绝未签名扩展")
        .to_string();
    assert!(err.contains("扩展宿主"), "错误应标明宿主路径：{err}");
    assert!(err.contains("扩展未签名"), "{err}");
    // 主进程不得回退到进程内加载：函数不应被注册。
    assert!(builtins::get_func_owned("测试正常", Some("宿主未签名")).is_none());
    reset_env();
}

#[test]
fn host_rejects_revoked_key_and_hash() {
    let _g = serial();
    reset_env();
    let f = fixture("host-revoked");
    let ext = install_signed(&f);
    enable_host(&f, 10_000, 0);

    write_revocations(&f, &[f.key.key_id.as_str()], &[]);
    let err = extloader::load_for_lib("宿主吊销密钥", &f.lib_dir)
        .expect_err("吊销密钥必须拒绝")
        .to_string();
    assert!(err.contains("扩展宿主"), "{err}");
    assert!(err.contains("已被吊销"), "{err}");

    let hash = file_sha256(&ext).unwrap();
    write_revocations(&f, &[], &[hash.as_str()]);
    let err = extloader::load_for_lib("宿主吊销内容", &f.lib_dir)
        .expect_err("吊销内容必须拒绝")
        .to_string();
    assert!(err.contains("扩展内容已被吊销"), "{err}");

    // 清空吊销列表后同一扩展可以正常加载，证明前两次是吊销而非验签失败。
    write_revocations(&f, &[], &[]);
    extloader::load_for_lib("宿主吊销解除", &f.lib_dir).expect("清空吊销后应能加载");
    assert_eq!(
        call_registered("宿主吊销解除", "测试正常").unwrap(),
        "宿主正常"
    );
    extloader::close_lib("宿主吊销解除");
    reset_env();
}

#[test]
fn host_loads_seals_and_calls_extension() {
    let _g = serial();
    reset_env();
    let f = fixture("host-ok");
    install_signed(&f);
    enable_host(&f, 20_000, 1);

    extloader::load_for_lib("宿主正常", &f.lib_dir).expect("签名扩展应由宿主加载");
    assert_eq!(call_registered("宿主正常", "测试正常").unwrap(), "宿主正常");

    let mut files = Vec::new();
    sealed_files(&f.seal, &mut files);
    assert!(
        files
            .iter()
            .any(|p| p.file_name().is_some_and(|n| n == "demo.dll")),
        "宿主应只加载封存副本，封存目录内容：{files:?}"
    );

    extloader::close_lib("宿主正常");
    assert!(builtins::get_func_owned("测试正常", Some("宿主正常")).is_none());
    reset_env();
}

#[test]
fn host_crash_is_isolated_and_restart_limited() {
    let _g = serial();
    reset_env();
    let f = fixture("host-crash");
    install_signed(&f);
    enable_host(&f, 20_000, 1);
    extloader::load_for_lib("宿主崩溃", &f.lib_dir).expect("签名扩展应由宿主加载");

    let err = call_registered("宿主崩溃", "测试崩溃").expect_err("崩溃调用必须返回错误");
    assert!(err.contains("扩展宿主"), "{err}");
    assert!(
        err.contains("进程已退出") || err.contains("崩溃"),
        "应报告宿主崩溃：{err}"
    );

    // 主进程仍存活；下一次调用触发一次重启并重新验签/封存。
    assert_eq!(call_registered("宿主崩溃", "测试正常").unwrap(), "宿主正常");

    let err = call_registered("宿主崩溃", "测试崩溃").expect_err("第二次崩溃必须返回错误");
    assert!(err.contains("扩展宿主"), "{err}");
    let err = call_registered("宿主崩溃", "测试正常").expect_err("重启上限用尽后必须失败关闭");
    assert!(err.contains("已失败关闭"), "{err}");
    extloader::close_lib("宿主崩溃");
    reset_env();
}

#[test]
fn host_timeout_kills_process_and_fails_closed() {
    let _g = serial();
    reset_env();
    let f = fixture("host-timeout");
    install_signed(&f);
    enable_host(&f, 1_500, 0);
    extloader::load_for_lib("宿主超时", &f.lib_dir).expect("签名扩展应由宿主加载");

    let err = call_registered("宿主超时", "测试超时").expect_err("超时调用必须返回错误");
    assert!(err.contains("扩展宿主"), "{err}");
    assert!(err.contains("响应超时"), "应报告明确超时：{err}");
    assert!(err.contains("1500"), "{err}");

    let err = call_registered("宿主超时", "测试正常").expect_err("超时后必须失败关闭");
    assert!(err.contains("已失败关闭"), "{err}");
    extloader::close_lib("宿主超时");
    reset_env();
}

#[test]
fn host_reports_missing_program() {
    let _g = serial();
    reset_env();
    let f = fixture("host-missing");
    install_signed(&f);
    let missing = f.root.join("不存在-host.exe");
    ext_host::set_enabled(true);
    ext_host::configure_host(&missing, &f.seal, 2_000, 0);

    let err = extloader::load_for_lib("宿主缺失", &f.lib_dir)
        .expect_err("宿主程序缺失必须报错")
        .to_string();
    assert!(err.contains("扩展宿主程序不存在"), "{err}");
    assert!(err.contains("EXT_HOST_PROGRAM"), "{err}");
    reset_env();
}

#[test]
fn settings_defaults_are_safe() {
    let _g = serial();
    reset_env();
    const {
        assert!(!nebula::host::settings::EXT_HOST);
        assert!(!nebula::host::settings::ALLOW_EXTENSIONS);
        assert!(!nebula::host::settings::EXT_ALLOW_UNSIGNED);
        assert!(nebula::host::settings::EXT_HOST_MAX_RESTARTS <= 1);
        assert!(nebula::host::settings::EXT_HOST_TIMEOUT_MS >= 1_000);
    }
    reset_env();
}
