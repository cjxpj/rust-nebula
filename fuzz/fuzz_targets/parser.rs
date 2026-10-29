#![cfg_attr(feature = "libfuzzer", no_main)]

// parser fuzz 目标：真实逻辑在 nebula::fuzz_support，这里只做入口适配。

#[cfg(feature = "libfuzzer")]
libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    nebula::fuzz_support::parse_dic_source(data);
});

// 离线冒烟模式（--no-default-features）：不链接 libFuzzer，
// 把命令行给出的文件依次喂给同一入口，便于无网/无 clang 环境做类型检查与冒烟。
#[cfg(not(feature = "libfuzzer"))]
fn main() {
    let paths: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    if paths.is_empty() {
        eprintln!(
            "用法: parser <语料文件...>（离线冒烟模式，真正的 fuzz 请用 cargo fuzz run parser）"
        );
        return;
    }
    for p in paths {
        match std::fs::read(&p) {
            Ok(data) => nebula::fuzz_support::parse_dic_source(&data),
            Err(e) => eprintln!("跳过 {}: {e}", p.to_string_lossy()),
        }
    }
}
