//! 进程内原生扩展：辅助库跳过、带依赖加载、部分导出报错与关闭后拒绝调用。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use nebula::builtins;
use nebula::extension::extloader;
use nebula::runtime::core::inputs::{Args, DicInputs};
use nebula::runtime::core::model::SingleValue;
use nebula::runtime::core::value::{set_global_var, DicVal, Value};
use nebula::runtime::dict::runner::NebulaDic;

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn dylib_ext() -> &'static str {
    if cfg!(windows) {
        "dll"
    } else if cfg!(target_os = "macos") {
        "dylib"
    } else {
        "so"
    }
}

fn temp_dir(tag: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("nebula-ext-native-{}-{}", std::process::id(), tag));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

fn set_unsigned() {
    set_global_var("ALLOW_EXTENSIONS", Value::Str("开启".to_string()));
    set_global_var("EXT_ALLOW_UNSIGNED", Value::Str("开启".to_string()));
}

fn clear_unsigned() {
    set_global_var("ALLOW_EXTENSIONS", Value::Str(String::new()));
    set_global_var("EXT_ALLOW_UNSIGNED", Value::Str(String::new()));
}

fn call_owned(owner: &str, func: &str, args: &[&str]) -> Result<String, String> {
    let def = builtins::get_func_owned(func, Some(owner))
        .ok_or_else(|| format!("函数 {func} 未在库 {owner} 注册"))?;
    let dic = NebulaDic::from_text("", "").data.clone();
    let mut list = vec![func.to_string()];
    list.extend(args.iter().map(|s| s.to_string()));
    let mut di = DicInputs::new(
        dic,
        DicVal::new(),
        Args::from_strings(list),
        SingleValue::arc(),
    );
    match (def.func)(&mut di) {
        Ok(Value::Str(s)) => Ok(s),
        Ok(other) => Err(format!("返回类型不是字符串：{other:?}")),
        Err(e) => Err(e.to_string()),
    }
}

fn compile_rust_cdylib(tag: &str, source: &str) -> PathBuf {
    let dir = temp_dir(&format!("build-{tag}"));
    let src = dir.join("ext.rs");
    fs::write(&src, source).unwrap();
    let out = dir.join(format!("ext.{}", dylib_ext()));
    let rustc = nebula::base::config::env_var("RUSTC", "rustc");
    let output = Command::new(rustc)
        .arg("--crate-type=cdylib")
        .arg("-O")
        .arg("--edition=2021")
        .arg("-o")
        .arg(&out)
        .arg(&src)
        .output()
        .expect("无法运行 rustc；测试需要 Rust 工具链");
    assert!(
        output.status.success(),
        "编译测试扩展失败：\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(out.is_file(), "rustc 未生成 {}", out.display());
    out
}

fn good_dll() -> &'static PathBuf {
    static P: OnceLock<PathBuf> = OnceLock::new();
    P.get_or_init(|| compile_rust_cdylib("ext-good", GOOD_EXT))
}

const GOOD_EXT: &str = r#"
use std::ffi::{c_char, CStr, CString};
use std::sync::{Mutex, OnceLock};

fn names() -> &'static Vec<CString> {
    static N: OnceLock<Vec<CString>> = OnceLock::new();
    N.get_or_init(|| vec![CString::new("回显语").unwrap(), CString::new("报错").unwrap()])
}

fn ls() -> &'static Vec<CString> {
    static L: OnceLock<Vec<CString>> = OnceLock::new();
    L.get_or_init(|| vec![CString::new("1").unwrap(), CString::new("0").unwrap()])
}

fn store(s: &str) -> *const c_char {
    static OUT: OnceLock<Mutex<CString>> = OnceLock::new();
    let m = OUT.get_or_init(|| Mutex::new(CString::new("").unwrap()));
    let mut g = m.lock().unwrap();
    *g = CString::new(s).unwrap();
    g.as_ptr()
}

#[no_mangle]
pub extern "C" fn ext_init() -> i32 { 0 }

#[no_mangle]
pub extern "C" fn ext_close() {}

#[no_mangle]
pub extern "C" fn ext_count() -> i32 { 2 }

#[no_mangle]
pub extern "C" fn ext_name(i: i32) -> *const c_char {
    names().get(i as usize).map(|s| s.as_ptr()).unwrap_or(std::ptr::null())
}

#[no_mangle]
pub extern "C" fn ext_l(i: i32) -> *const c_char {
    ls().get(i as usize).map(|s| s.as_ptr()).unwrap_or(std::ptr::null())
}

#[no_mangle]
pub unsafe extern "C" fn ext_call(
    name: *const c_char,
    args: *const *const c_char,
    argc: i32,
    err: *mut *const c_char,
) -> *const c_char {
    if name.is_null() {
        return std::ptr::null();
    }
    let name = CStr::from_ptr(name).to_string_lossy();
    if name == "回显语" {
        let s = if argc > 0 && !args.is_null() {
            let a0 = *args;
            if a0.is_null() { String::new() } else { CStr::from_ptr(a0).to_string_lossy().into_owned() }
        } else {
            String::new()
        };
        return store(&s);
    }
    if !err.is_null() {
        static E: OnceLock<CString> = OnceLock::new();
        *err = E.get_or_init(|| CString::new("这是一个测试错误").unwrap()).as_ptr();
    }
    std::ptr::null()
}
"#;

const HELPER_LIB: &str = r#"
#[no_mangle]
pub extern "C" fn helper_value() -> i32 { 7 }
"#;

const PARTIAL_EXT: &str = r#"
#[no_mangle]
pub extern "C" fn ext_init() -> i32 { 0 }

#[no_mangle]
pub extern "C" fn ext_close() {}
"#;

#[test]
fn in_process_extension_skips_helper_and_reports_errors() {
    let _g = serial();
    set_unsigned();
    let root = temp_dir("helper");
    let lib = "ExtNativeA";
    let lib_dir = root.join(lib);
    let ext_dir = lib_dir.join("扩展");
    fs::create_dir_all(&ext_dir).unwrap();
    fs::copy(good_dll(), ext_dir.join(format!("good.{}", dylib_ext()))).unwrap();
    fs::copy(
        compile_rust_cdylib("ext-helper", HELPER_LIB),
        ext_dir.join(format!("helper.{}", dylib_ext())),
    )
    .unwrap();

    extloader::load_for_lib(lib, &lib_dir).expect("带辅助库的扩展应能加载");
    assert!(builtins::get_func_owned("回显语", Some(lib)).is_some());
    assert!(
        builtins::get_func_owned("helper_value", Some(lib)).is_none(),
        "辅助库不应注册为扩展函数"
    );
    assert_eq!(call_owned(lib, "回显语", &["你好"]).unwrap(), "你好");
    assert!(call_owned(lib, "报错", &[])
        .unwrap_err()
        .contains("这是一个测试错误"));

    let echo = builtins::get_func_owned("回显语", Some(lib)).unwrap();
    extloader::close_lib(lib);
    assert!(builtins::get_func_owned("回显语", Some(lib)).is_none());
    let dic = NebulaDic::from_text("", "").data.clone();
    let mut di = DicInputs::new(
        dic,
        DicVal::new(),
        Args::from_strings(vec!["回显语".to_string(), "x".to_string()]),
        SingleValue::arc(),
    );
    let err = (echo.func)(&mut di).err().expect("关闭后应报错");
    assert!(err.to_string().contains("已关闭"), "{err}");
    clear_unsigned();
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn partial_exports_report_missing_symbols() {
    let _g = serial();
    set_unsigned();
    let root = temp_dir("partial");
    let lib = "ExtNativeB";
    let lib_dir = root.join(lib);
    let ext_dir = lib_dir.join("扩展");
    fs::create_dir_all(&ext_dir).unwrap();
    fs::copy(
        compile_rust_cdylib("ext-partial", PARTIAL_EXT),
        ext_dir.join(format!("part.{}", dylib_ext())),
    )
    .unwrap();

    let err = extloader::load_for_lib(lib, &lib_dir)
        .expect_err("缺少导出符号应报错")
        .to_string();
    assert!(err.contains("找不到导出符号"), "{err}");
    assert!(err.contains("ext_count"), "{err}");
    assert!(err.contains("ext_call"), "{err}");
    assert!(builtins::get_func_owned("ext_init", Some(lib)).is_none());
    clear_unsigned();
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn close_waits_for_inflight_calls_without_crashing() {
    let _g = serial();
    set_unsigned();
    let root = temp_dir("race");
    let lib = "ExtNativeRace";
    let lib_dir = root.join(lib);
    let ext_dir = lib_dir.join("扩展");
    fs::create_dir_all(&ext_dir).unwrap();
    fs::copy(good_dll(), ext_dir.join(format!("good.{}", dylib_ext()))).unwrap();
    extloader::load_for_lib(lib, &lib_dir).unwrap();

    let def = builtins::get_func_owned("回显语", Some(lib)).unwrap();
    let worker = std::thread::spawn(move || {
        let dic = NebulaDic::from_text("", "").data.clone();
        for i in 0..300 {
            let mut di = DicInputs::new(
                dic.clone(),
                DicVal::new(),
                Args::from_strings(vec!["回显语".to_string(), format!("v{i}")]),
                SingleValue::arc(),
            );
            let _ = (def.func)(&mut di);
        }
    });
    std::thread::sleep(Duration::from_millis(5));
    extloader::close_lib(lib);
    worker.join().unwrap();
    assert!(builtins::get_func_owned("回显语", Some(lib)).is_none());
    clear_unsigned();
    let _ = fs::remove_dir_all(&root);
}

const DEP_C: &str = r#"
#if defined(_WIN32)
#define EXPORT __declspec(dllexport)
#else
#define EXPORT
#endif

EXPORT int dep_value(void) { return 42; }
"#;

const MAIN_C: &str = r#"
#include <stdio.h>

#if defined(_WIN32)
#define EXPORT __declspec(dllexport)
#define IMPORT __declspec(dllimport)
#else
#define EXPORT
#define IMPORT
#endif

IMPORT int dep_value(void);
static char buf[64];

EXPORT int ext_init(void) { return 0; }
EXPORT void ext_close(void) {}
EXPORT int ext_count(void) { return 1; }
EXPORT const char* ext_name(int i) { return i == 0 ? "依赖值" : NULL; }
EXPORT const char* ext_l(int i) { return i == 0 ? "0" : NULL; }
EXPORT const char* ext_call(const char* name, const char* const* args, int argc, const char** err) {
    (void)name; (void)args; (void)argc;
    if (err) *err = NULL;
    snprintf(buf, sizeof(buf), "dep=%d", dep_value());
    return buf;
}
"#;

/// 用本机 gcc 编译一对“主扩展 + 同目录依赖库”；gcc 不可用时返回 None 跳过。
fn build_dependent_ext(build: &Path) -> Option<()> {
    let gcc_ok = Command::new("gcc")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !gcc_ok {
        return None;
    }
    fs::write(build.join("dep.c"), DEP_C).unwrap();
    fs::write(build.join("main_ext.c"), MAIN_C).unwrap();
    let (dep_name, main_name) = if cfg!(windows) {
        ("dep.dll", "main_ext.dll")
    } else {
        ("libdep.so", "main_ext.so")
    };
    let ok = if cfg!(windows) {
        let implib = build.join("libdep.a");
        let flag = format!("-Wl,--out-implib,{}", implib.display());
        let dep = Command::new("gcc")
            .current_dir(build)
            .args(["-shared", "-Os", "-o"])
            .arg(dep_name)
            .arg("dep.c")
            .arg(&flag)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        let main = Command::new("gcc")
            .current_dir(build)
            .args(["-shared", "-Os", "-o"])
            .arg(main_name)
            .arg("main_ext.c")
            .arg(&implib)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        dep && main
    } else {
        let dep = Command::new("gcc")
            .current_dir(build)
            .args([
                "-shared",
                "-fPIC",
                "-Os",
                "-Wl,-soname,libdep.so",
                "-o",
                "libdep.so",
                "dep.c",
            ])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        let main = Command::new("gcc")
            .current_dir(build)
            .args([
                "-shared", "-fPIC", "-Os", "-o", "main_ext.so", "main_ext.c", "-L.", "-ldep",
            ])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        dep && main
    };
    if ok {
        Some(())
    } else {
        None
    }
}

#[test]
fn extension_with_sibling_dependency_loads() {
    if !cfg!(any(windows, target_os = "linux")) {
        return;
    }
    let _g = serial();
    let root = temp_dir("dep");
    let build = root.join("build");
    fs::create_dir_all(&build).unwrap();
    if build_dependent_ext(&build).is_none() {
        eprintln!("[测试跳过] 缺少可用的 gcc 或编译失败");
        let _ = fs::remove_dir_all(&root);
        return;
    }
    set_unsigned();
    let lib = "ExtNativeDep";
    let lib_dir = root.join(lib);
    let ext_dir = lib_dir.join("扩展");
    fs::create_dir_all(&ext_dir).unwrap();
    let (dep_name, main_name) = if cfg!(windows) {
        ("dep.dll", "main_ext.dll")
    } else {
        ("libdep.so", "main_ext.so")
    };
    fs::copy(build.join(dep_name), ext_dir.join(dep_name)).unwrap();
    fs::copy(build.join(main_name), ext_dir.join(main_name)).unwrap();

    extloader::load_for_lib(lib, &lib_dir).expect("带同目录依赖的扩展应能加载");
    assert_eq!(call_owned(lib, "依赖值", &[]).unwrap(), "dep=42");
    extloader::close_lib(lib);
    clear_unsigned();
    let _ = fs::remove_dir_all(&root);
}
