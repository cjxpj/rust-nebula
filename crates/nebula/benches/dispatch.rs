//! 解释执行分发基准：函数调用、算术循环、字符串拼接、内置函数调用、混合模板、JSON 点路径与分支。

mod support;

use nebula::{dic_run, NebulaDic};

fn compile(name: &str, src: &str) -> NebulaDic {
    NebulaDic::from_text(name, src)
}

fn main() {
    nebula::init();

    let call_src = r#"
[函数]加一 参数1
r:[%参数1%+1]
%r%

[f]main
a:0
循环:i=2000
    a:$加一 %a%$
结束
%a%
"#;
    let loop_src = r#"
[f]main
a:0
循环:i=100000
    a+:1
结束
%a%
"#;
    let concat_src = r#"
[f]main
左:你好
右:世界
s:
循环:i=5000
    s:[%左% + %右%]
结束
%s%
"#;
    let builtin_src = r#"
[f]main
s:abcdefghij
n:0
循环:i=5000
    n:$长度 %s%$
结束
%n%
"#;
    let template_src = r#"
[f]main
左:你好
右:世界
x:7
s:
循环:i=3000
    s:[%左% + %右%]%x%
结束
%s%
"#;
    let json_src = r#"
[f]main
j:{"a":{"b":7}}
n:0
循环:i=2000
    n:[%n%+%j.a.b%]
结束
%n%
"#;
    let branch_src = r#"
[f]main
n:0
循环:i=2000
    如果:[%i%<1000]
        n+:1
    结束
结束
%n%
"#;

    let call = compile("bench_dispatch_call.n", call_src);
    let loop_arith = compile("bench_dispatch_loop.n", loop_src);
    let concat = compile("bench_dispatch_concat.n", concat_src);
    let builtin = compile("bench_dispatch_builtin.n", builtin_src);
    let template = compile("bench_dispatch_template.n", template_src);
    let json = compile("bench_dispatch_json.n", json_src);
    let branch = compile("bench_dispatch_branch.n", branch_src);

    assert_eq!(dic_run(&call, "main"), "2000", "函数调用样本输出不符");
    assert_eq!(dic_run(&loop_arith, "main"), "100000", "循环样本输出不符");
    assert_eq!(
        dic_run(&concat, "main"),
        "你好世界",
        "字符串拼接样本输出不符"
    );
    assert_eq!(dic_run(&builtin, "main"), "10", "内置函数样本输出不符");
    assert_eq!(
        dic_run(&template, "main"),
        "[你好 + 世界]7",
        "混合模板输出样本不符"
    );
    assert_eq!(dic_run(&json, "main"), "14000", "JSON 点路径样本输出不符");
    assert_eq!(dic_run(&branch, "main"), "1000", "分支样本输出不符");

    if support::test_mode() {
        println!("[test] dispatch ok: function_call/loop_arith/string_concat/builtin_call/template/json/branch");
        return;
    }

    let started = std::time::Instant::now();
    support::banner("dispatch", 7);
    support::measure("dispatch/function_call_2000", || dic_run(&call, "main"));
    support::measure("dispatch/loop_arith_100000", || {
        dic_run(&loop_arith, "main")
    });
    support::measure("dispatch/string_concat_5000", || dic_run(&concat, "main"));
    support::measure("dispatch/builtin_call_5000", || dic_run(&builtin, "main"));
    support::measure("dispatch/mixed_template_3000", || {
        dic_run(&template, "main")
    });
    support::measure("dispatch/json_path_2000", || dic_run(&json, "main"));
    support::measure("dispatch/branch_2000", || dic_run(&branch, "main"));
    let cache = nebula::runtime::dict::compile_cache::stats();
    let ic = nebula::runtime::exec::inline_cache::stats();
    println!(
        "cache: entries={} bytes={} mem_hits={} disk_hits={} misses={} evictions={} dep_checks={}",
        cache.entries(),
        cache.bytes(),
        cache.memory_hits,
        cache.disk_hits,
        cache.misses,
        cache.evictions,
        cache.dep_checks
    );
    println!(
        "inline_cache: call_hits={} call_misses={} call_invalidations={} out_hits={} out_misses={}",
        ic.call_hits, ic.call_misses, ic.call_invalidations, ic.out_hits, ic.out_misses
    );
    #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
    {
        let j = nebula::runtime::exec::jit::stats();
        println!(
            "jit: enabled={} compiled={} skipped_quota={} skipped_cap={} skipped_budget={} ineligible={} deopts={}",
            j.enabled, j.compiled, j.skipped_quota, j.skipped_cap, j.skipped_budget, j.ineligible, j.deopts
        );
    }
    support::total(started);
}
