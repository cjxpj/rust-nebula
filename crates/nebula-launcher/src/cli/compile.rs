//! `compile` 子命令：把应用目录编译成独立可执行文件（字节码 / 解释器两种模式）。

use std::path::PathBuf;

use crate::compile::{compile_app, CompileMode, CompileOptions};

pub(super) fn cmd_compile(args: &[String]) -> Result<i32, String> {
    let mut mode = CompileMode::Bytecode;
    let mut source: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut runner: Option<PathBuf> = None;
    let mut dll: Option<PathBuf> = None;
    let mut force = false;
    let mut compress = true;
    let mut json = false;

    let mut i = 0usize;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "-h" | "--help" => {
                print_compile_help();
                return Ok(0);
            }
            "--mode" => {
                let Some(value) = args.get(i + 1) else {
                    return Err("--mode 需要参数（bytecode / interpreter）".to_string());
                };
                mode = CompileMode::parse(value).ok_or_else(|| {
                    format!("未知编译模式：{value}（可选 bytecode / interpreter）")
                })?;
                i += 2;
            }
            "--out" => {
                let Some(value) = args.get(i + 1) else {
                    return Err("--out 缺少输出文件路径".to_string());
                };
                out = Some(PathBuf::from(value));
                i += 2;
            }
            "--runner" => {
                let Some(value) = args.get(i + 1) else {
                    return Err("--runner 缺少启动器模板路径".to_string());
                };
                runner = Some(PathBuf::from(value));
                i += 2;
            }
            "--dll" => {
                let Some(value) = args.get(i + 1) else {
                    return Err("--dll 缺少原生库路径".to_string());
                };
                dll = Some(PathBuf::from(value));
                i += 2;
            }
            "--force" => {
                force = true;
                i += 1;
            }
            "--store" => {
                compress = false;
                i += 1;
            }
            "--json" => {
                json = true;
                i += 1;
            }
            s if s.starts_with('-') => return Err(format!("未知参数：{s}（--help 查看用法）")),
            s => {
                if source.is_some() {
                    return Err(format!("多余的参数：{s}（只接受一个应用目录）"));
                }
                source = Some(PathBuf::from(s));
                i += 1;
            }
        }
    }

    let source = source.ok_or_else(|| "compile 需要应用目录（含 start/main.n）".to_string())?;
    let out = out.ok_or_else(|| "compile 需要 --out <输出可执行文件>".to_string())?;
    let result = compile_app(&CompileOptions {
        mode,
        source,
        out,
        runner,
        dll,
        force,
        compress,
    })?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&result.json()).unwrap_or_else(|_| "{}".into())
        );
    } else {
        println!(
            "已编译（{}模式）：{}",
            result.mode.label(),
            result.path.display()
        );
        println!("内嵌文件：{} 个", result.files);
        if !result.libs.is_empty() {
            println!("预编译库：{}", result.libs.join("、"));
        }
        println!(
            "载荷：{} KB → 输出：{} KB",
            result.payload_bytes / 1024,
            result.output_bytes / 1024
        );
        if result.mode == CompileMode::Bytecode {
            println!("提示：字节码模式仅执行内嵌预编译词库，不支持外部词库创建执行；需要全部生态请用 --mode interpreter。");
        }
    }
    Ok(0)
}

fn print_compile_help() {
    println!("用法：nebula compile <应用目录> --out <输出可执行文件> [选项]");
    println!("  --mode <bytecode|interpreter>  编译模式，默认 bytecode");
    println!("      bytecode     词库源码 → AST → 预编译字节码（JIT VM 可加速）直接内嵌，启动快、体积小；");
    println!("                   不支持从外部源码创建 / 执行词库");
    println!("      interpreter  内嵌完整解释器与 pkg/start/原生库，启动释放到运行目录运行；");
    println!("                   不限制外部词库创建执行，保留全部生态能力");
    println!("  --runner <exe>  启动器模板（默认当前可执行文件，自动去掉已有尾部载荷）");
    println!("  --dll <文件>    解释器模式内嵌的原生库（默认复用模板内嵌库或同目录原生库）");
    println!("  --force         覆盖已存在的输出文件");
    println!("  --store         不压缩载荷（调试用）");
    println!("  --json          输出 JSON 结果");
    println!("应用目录布局：<目录>/start/main.n（必需）、<目录>/pkg/（可选）、<目录>/lib/（可选）");
}
