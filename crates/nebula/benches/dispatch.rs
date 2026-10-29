//! 解释执行分发基准：函数调用、算术循环、字符串拼接、内置函数调用。
//!
//! 每个用例在计时前先完整跑一遍并断言输出，确保测的是正确执行路径；
//! 词库样本直接写在文件内，不依赖仓库外文件。

mod support;

use nebula::{dic_run, NebulaDic};

fn compile(name: &str, src: &str) -> NebulaDic {
    NebulaDic::from_text(name, src)
}

fn main() {
    nebula::init();

    let call_src = r#"
[函数]加一(参数1)
[%参数1%+1]

[f]main
a:0
循环 i=2000:
    a:$加一 %a%$
%a%
"#;
    let loop_src = r#"
[f]main
a:0
循环 i=100000:
    a+:1
%a%
"#;
    let concat_src = r#"
[f]main
左:你好
右:世界
s:
循环 i=5000:
    s:[%左% + %右%]
%s%
"#;
    let builtin_src = r#"
[f]main
s:abcdefghij
n:0
循环 i=5000:
    n:$长度 %s%$
%n%
"#;

    let call = compile("bench_dispatch_call.n", call_src);
    let loop_arith = compile("bench_dispatch_loop.n", loop_src);
    let concat = compile("bench_dispatch_concat.n", concat_src);
    let builtin = compile("bench_dispatch_builtin.n", builtin_src);

    assert_eq!(dic_run(&call, "main"), "2000", "函数调用样本输出不符");
    assert_eq!(dic_run(&loop_arith, "main"), "100000", "循环样本输出不符");
    assert_eq!(
        dic_run(&concat, "main"),
        "你好世界",
        "字符串拼接样本输出不符"
    );
    assert_eq!(dic_run(&builtin, "main"), "10", "内置函数样本输出不符");

    if support::test_mode() {
        println!("[test] dispatch ok: function_call/loop_arith/string_concat/builtin_call");
        return;
    }

    let started = std::time::Instant::now();
    support::banner("dispatch", 4);
    support::measure("dispatch/function_call_2000", || dic_run(&call, "main"));
    support::measure("dispatch/loop_arith_100000", || {
        dic_run(&loop_arith, "main")
    });
    support::measure("dispatch/string_concat_5000", || dic_run(&concat, "main"));
    support::measure("dispatch/builtin_call_5000", || dic_run(&builtin, "main"));
    support::total(started);
}
