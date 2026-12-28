//! 子命令分类入口：语言工具（fmt / fix / lint / doc / types）、测试、调试器（lsp / dap / repl）、
//! 扩展签名。`run` 只做参数分发，各子命令实现放在同名模块。

mod compile;
mod dap;
mod doc;
mod files;
mod fix;
mod fmt;
mod libver;
mod lint;
mod repl;
mod run;
mod sign;
mod stdlib;
mod test;
mod types;

/// 按首个子命令分发；返回值即进程退出码。
pub fn run(args: &[String]) -> Result<i32, String> {
    let Some(cmd) = args.first() else {
        print_help();
        return Ok(2);
    };
    match cmd.as_str() {
        "fmt" | "format" => fmt::cmd_fmt(&args[1..]),
        "fix" => fix::cmd_fix(&args[1..]),
        "lint" => lint::cmd_lint(&args[1..]),
        "doc" => doc::cmd_doc(&args[1..]),
        "test" => test::cmd_test(&args[1..]),
        "lsp" => {
            nebula::init();
            nebula::toolkit::lsp::run_stdio().map(|_| 0)
        }
        "dap" => dap::cmd_dap(&args[1..]),
        "ext-sign" => sign::cmd_ext_sign(&args[1..]),
        "ext-verify" => sign::cmd_ext_verify(&args[1..]),
        "types" | "ts-type" => types::cmd_types(&args[1..]),
        "stdlib" => stdlib::cmd_stdlib(&args[1..]),
        "repl" => repl::cmd_repl(&args[1..]),
        "run" => run::cmd_run(&args[1..]),
        "compile" | "build" => compile::cmd_compile(&args[1..]),
        "-h" | "--help" | "help" => {
            print_help();
            Ok(0)
        }
        other => Err(format!("未知子命令：{other}（nebula --help 查看用法）")),
    }
}

fn print_help() {
    println!("Nebula 命令行工具");
    println!("用法：nebula fmt [--check] [--web] <文件或目录>...");
    println!("      nebula fix [--check] [--json] <文件或目录>...");
    println!("      nebula lint [--json] [--n] [--wn] [--strict] [--strict-types] [--deny CODE[,CODE]] [--max-warnings N] [--web] [文件或目录]...");
    println!("      nebula doc [--check] [--json] [路径...]");
    println!("      nebula doc --index [--json] [路径...]");
    println!("      nebula test [--filter REGEX] [--timeout MS] [--retries N] [--jobs N] [--coverage] [--lcov FILE] [--min-coverage PCT] [--json] <文件或目录>...");
    println!("      nebula lsp");
    println!("      nebula dap --stdio");
    println!(
        "      nebula ext-sign <扩展文件> --key <私钥文件> [--include <依赖文件>]... [--force]"
    );
    println!("      nebula ext-verify <扩展文件> [--root <库根>]");
    println!("      nebula types [--name 名称] '<类型表达式>'");
    println!("      nebula stdlib [--json] [--md] [--category <分组>] [--check]");
    println!("      nebula repl [--history <文件>] [--no-history] [--sandbox]");
    println!("      nebula run <文件.n> [触发词]");
    println!("      nebula compile <应用目录> --out <exe> [--mode bytecode|interpreter] [--runner <exe>] [--dll <文件>] [--force] [--store] [--json]");
    println!("  --check        只检查，不写回（fmt / fix / doc）；fix 发现可修正项、doc 发现漂移时退出码为 1");
    println!("  --web          把所有文件按网页词库（.wn）处理");
    println!("  --n / --wn     只检查 .n 词库 / .wn 网页词库");
    println!("  不给路径时从启动词库开始，沿 $引入 索引整棵依赖树（含 lib/）做全量预检");
    println!("  --json         lint/test/doc 输出 JSON");
    println!("  --index        doc：输出函数名到文档文件/标题的映射");
    println!("  --strict       追加静默失效检查（JSON 写法写反、实参含逗号分号等）");
    println!("  --strict-types 严格类型策略迁移审计：报告严格档下会因隐式转换失败的诊断点（只报告不改行为）");
    println!("  --deny CODE    把指定 lint 规则提升为错误（可重复，T3-001,T3-002）");
    println!("  --max-warnings N  lint 警告数超过 N 时退出码为 1");
    println!("                 lint 同时报告编译期 error / warning（NEB*，依赖解析类除外），error 计为错误");
    println!("  --filter REGEX 只运行名称匹配正则的测试");
    println!("  --timeout MS   单条测试超时，默认 30000，0 表示不限");
    println!("  --retries N    失败后重试次数，默认 0");
    println!("  --jobs N       并行子进程数，默认 1");
    println!("  --coverage     收集主词库行覆盖率");
    println!("  --lcov FILE    写 lcov 覆盖率文件（隐含 --coverage）");
    println!("  --min-coverage PCT  覆盖率低于百分比时退出码为 1");
    println!("  lsp            在标准输入输出上启动语言服务器（LSP）");
    println!("  dap --stdio    在标准输入输出上启动调试适配器（DAP），供编辑器调试词库");
    println!("  ext-sign       为 .dll/.so 生成同名 .sig 旁签（需要 keygen 生成的私钥）；");
    println!(
        "                 --include 把旁加载依赖写进 v2 签名的 files（可重复，需与主文件同目录）"
    );
    println!("  ext-verify     验证扩展旁签；--root 指定库根（默认向上查找 trusted-keys.json）");
    println!("  types          把 Nebula 类型表达式转成 TypeScript 类型，--name 生成 export type");
    println!("  repl           交互式执行 Nebula 代码：空行执行整段输入，:help 查看命令");
    println!("默认处理 .n（词库）与 .wn（网页词库），递归处理目录，跳过 .git/target。");
}
