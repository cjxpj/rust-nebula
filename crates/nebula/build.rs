//! 构建脚本：把内嵌字体 `assets/font.ttf` 压缩成 gzip 后放进 OUT_DIR。
//!
//! 原始字体约 3 MiB，直接 `include_bytes!` 会让每个非 wasm 产物带上全部字节；
//! 压缩后在 `release_builtin_lib` 首次释放到数据目录 `lib/font.ttf`，
//! 运行时优先读已释放文件，嵌入副本只作兜底。构建期压缩保证仓库里只保留一份字体源。

use std::fs::File;
use std::io::Write;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=assets/font.ttf");
    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR 未设置"));
    let src = PathBuf::from("assets/font.ttf");
    let data = std::fs::read(&src).expect("读取 assets/font.ttf 失败");
    let dst = out_dir.join("font.ttf.gz");
    let file = File::create(&dst).expect("创建 font.ttf.gz 失败");
    let mut enc = flate2::write::GzEncoder::new(file, flate2::Compression::best());
    enc.write_all(&data).expect("压缩字体失败");
    enc.finish().expect("写入压缩字体失败");
}
