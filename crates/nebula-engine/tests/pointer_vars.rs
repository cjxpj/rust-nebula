//! Go 风格变量指针：`%&a%` 取址、`*p` 读取、`*p:值` 写入。

use nebula_engine::runner::{dic_run, NebulaDic};

#[test]
fn go_style_var_pointer_read_write() {
    nebula_engine::init();
    let src = "\
指针测试
a:你好
p:%&a%
q:%p%
读1:%*p%
*q:世界
读2:%a%
pp:%&p%
**pp:最终
读3:%a%
%读1%/%读2%/%读3%
";
    let dic = NebulaDic::from_text("ptr_vars.n", src);
    let out = dic_run(&dic, "指针测试");
    assert!(out.contains("你好/世界/最终"), "指针读写输出异常：{out}");
}

#[test]
fn go_style_var_pointer_to_global() {
    nebula_engine::init();
    let src = "\
指针测试
var g:旧
gp:%&g%
*gp:新
%g%
";
    let dic = NebulaDic::from_text("ptr_global.n", src);
    let out = dic_run(&dic, "指针测试");
    assert!(out.contains("新"), "全局变量指针写入异常：{out}");
}

#[test]
fn pointer_caches_until_file_changes() {
    nebula_engine::init();
    let dir = std::env::temp_dir().join(format!("nebula_ptr_cache_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("target.n");
    std::fs::write(&file, "\n[函数]处理\n旧\n").unwrap();
    let ptr = nebula_engine::value::PtrRef::Func {
        file: file.to_string_lossy().to_string(),
        trigger: "处理".to_string(),
        cache: std::sync::Arc::new(std::sync::Mutex::new(None)),
    };
    let out1 = nebula_engine::runner::ptr_run(&ptr, "");
    assert!(out1.contains("旧"), "首次指针调用异常：{out1}");

    // 文件内容变化（长度不同 → 指纹变化）后应重新编译，而不是沿用缓存。
    std::fs::write(&file, "\n[函数]处理\n新版本内容\n").unwrap();
    let out2 = nebula_engine::runner::ptr_run(&ptr, "");
    assert!(
        out2.contains("新版本内容"),
        "指针缓存未随文件变化失效：{out2}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pointer_in_condition_and_loops() {
    nebula_engine::init();
    let src = "\
指针流程
a:10
p:%&a%
如果 %*p%>=10:
    *p:0
否则:
    *p:20
条件读1=%a%
计数:0
cp:%&计数%
循环 i=3:
    *cp+:1
循环读=%计数%
n:0
np:%&n%
死循环 %*np%<3:
    *np+:1
while读=%n%
x:1
y:2
q:%&x%
如果 %x%==1:
    q:%&y%
切换=%*q%
";
    let dic = NebulaDic::from_text("ptr_flow.n", src);
    let out = dic_run(&dic, "指针流程");
    assert!(out.contains("条件读1=0"), "条件判断指针输出异常：{out}");
    assert!(out.contains("循环读=3"), "循环指针累加异常：{out}");
    assert!(out.contains("while读=3"), "while 指针条件异常：{out}");
    assert!(out.contains("切换=2"), "指针切换目标异常：{out}");
}

#[test]
fn pointer_in_elseif_range_loop_and_break() {
    nebula_engine::init();
    let src = "\
指针流程2
分数:75
sp:%&分数%
如果 %*sp%>=90:
    等级:优秀
否则如果 %*sp%>=60:
    等级:及格
否则:
    等级:不及格
等级结果=%等级%
和:0
sum:%&和%
循环 i=1~5:
    *sum+:%i%
求和=%和%
n:0
np:%&n%
死循环:
    *np+:1
    如果 %*np%>=3:
        >终止循环
计数=%n%
";
    let dic = NebulaDic::from_text("ptr_flow2.n", src);
    let out = dic_run(&dic, "指针流程2");
    assert!(out.contains("等级结果=及格"), "否则如果指针条件异常：{out}");
    assert!(out.contains("求和=15"), "范围循环指针累加异常：{out}");
    assert!(out.contains("计数=3"), "死循环 + 指针终止异常：{out}");
}
