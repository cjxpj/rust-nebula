//! 模糊测试目标的薄包装（仅 `fuzz-support` 特性下编译）。

use crate::lang::parser;
use crate::runtime::render::template;
use crate::base::util;
use crate::runtime::core::value::Val;

/// 解析一段词库源码并跑完整构建流程（与 `build_dic` 的调用方式一致）。
///
/// 虚拟路径只用于导入栈与诊断信息，`build_dic` 本身不读磁盘。
/// 构建诊断/错误一律丢弃；panic 说明存在缺陷，不在此吞掉。
pub fn parse_dic_source(data: &[u8]) {
    crate::init();
    let lines = util::split_lines(data);
    let _ = parser::build_dic("模糊测试/dic.n", &lines);
}

/// 渲染一段模板文本（空根变量），覆盖 `%...%` 分段与各类变量解析。
pub fn render_template(data: &[u8]) {
    let s = String::from_utf8_lossy(data);
    let v = Val::new();
    let _ = template::val_text_str(&v, None, &s);
}

/// 把字节流写成临时 zip，再交给生产解压入口。
///
/// 路径穿越、符号链接、条目大小上限等都由 `funcs::archive::unzip` 自身拦截；
/// 临时目录按进程 + 序号隔离，结束后尽力清理。
#[cfg(not(target_arch = "wasm32"))]
pub fn unzip_bytes(data: &[u8]) {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let base = std::env::temp_dir().join(format!("nebula-fuzz-{}-{}", std::process::id(), seq));
    let zip_path = base.with_extension("zip");
    let out_dir = base.join("out");
    if std::fs::write(&zip_path, data).is_err() {
        return;
    }
    let _ = crate::builtins::archive::unzip(&zip_path.to_string_lossy(), &out_dir.to_string_lossy());
    let _ = std::fs::remove_dir_all(&out_dir);
    let _ = std::fs::remove_dir_all(&base);
    let _ = std::fs::remove_file(&zip_path);
}

/// JSON 公共入口：语法判定 + `Value` 双向转换（与内置 JSON 函数同一套 util）。
pub fn json_roundtrip(data: &[u8]) {
    let s = String::from_utf8_lossy(data);
    let _ = crate::runtime::core::value::convert::is_json(&s);
    if let Some(v) = crate::runtime::core::value::convert::is_json_result(&s) {
        let j = crate::runtime::core::value::convert::value_to_json(&v);
        let _ = crate::runtime::core::value::convert::json_to_value(&j);
    }
}
