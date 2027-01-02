//! Go 风格上下文：派生树、显式传递、任务继承、超时取消、HTTP 请求上下文。
use std::collections::HashMap;

use nebula::net::http::http_types::HttpRequest;
use nebula::net::webdic;
use nebula::{dic_run, init, NebulaDic};

fn run(src: &str) -> String {
    init();
    let dic = NebulaDic::from_text("context.n", src);
    dic_run(&dic, "main")
}

/// 1. 值树派生：子覆盖父、不可变、全部值合并。
#[test]
fn derived_context_values_are_readonly_and_merge() {
    let out = run("\n[f]main
根:$创建上下文$
子:$根.带值 用户 张三$
孙:$子.带值 角色 管理员$
v1:$子.值 用户$
v2:$孙.值 用户$
v3:$孙.值 角色$
v4:$根.值 用户$
有:$孙.有 用户$
无:$孙.有 不存在$
全部:$孙.全部值$
%v1% %v2% %v3% 空=%v4% 有=%有% 无=%无% 全部=%全部%
");
    assert!(
        out.contains("张三 张三 管理员 空= 有=true 无=false 全部={\"用户\":\"张三\",\"角色\":\"管理员\"}"),
        "输出={out:?}"
    );
}

/// 2. 显式传递：`在上下文中执行` 让函数内部看到指定上下文；父链值可读。
#[test]
fn run_in_context_makes_context_visible_to_functions() {
    let out = run("\n[f]main
根:$创建上下文$
子:$根.带值 用户 李四$
结果:$在上下文中执行 %子% 处理 你好$
结果=%结果%

[函数]处理 称呼
    当前:$当前上下文$
    用户:$当前.值 用户$
    %称呼%-%用户%
结尾
");
    assert!(out.contains("结果=你好-李四"), "输出={out:?}");
}

/// 3. 取消沿父子链级联；取消原因可读；祖先节点不受影响。
#[test]
fn cancel_cascades_to_descendants_with_reason() {
    let out = run("\n[f]main
根:$创建上下文$
子:$根.带取消$
孙:$子.带值 k v$
$子.取消 用户取消$
子已:$子.已取消$
孙已:$孙.已取消$
根已:$根.已取消$
原因:$孙.原因$
子已%子已% 孙已%孙已% 根已%根已% 原因%原因%
");
    assert!(
        out.contains("子已true 孙已true 根已false 原因上下文已取消：用户取消"),
        "输出={out:?}"
    );
}

/// 4. 超时派生：0 毫秒立即超时，检查点给出细分错误文本，剩余毫秒为 0。
#[test]
fn zero_timeout_is_immediately_cancelled() {
    let out = run("\n[f]main
根:$创建上下文$
短:$根.带超时 0$
短已:$短.已取消$
剩余:$短.剩余$
try=错:
    $短.检查$
结尾
错:%错%
短已%短已% 剩余%剩余% 错%错%
");
    assert!(out.contains("短已true 剩余0 错上下文超时"), "输出={out:?}");
}

/// 5. 上下文超时打断阻塞延迟，错误文本为「上下文超时」。
#[test]
fn context_timeout_interrupts_blocking_delay() {
    let started = std::time::Instant::now();
    let out = run("\n[f]main
根:$创建上下文$
短:$根.带超时 40$
try=错:
    $在上下文中执行 %短% 慢慢来$
结尾
错=%错%

[函数]慢慢来
    $延迟 3000$
结尾
");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "超时没有生效"
    );
    assert!(out.contains("错=上下文超时"), "输出={out:?}");
}

/// 6. 任务继承创建时的上下文（值可读）。
#[test]
fn task_inherits_context_values() {
    let out = run("\n[f]main
根:$创建上下文$
子:$根.带值 用户 王五$
结果:$在上下文中执行 %子% 启动$
结果=%结果%

[函数]启动
    异步=任务:$完成$
    _:$任务.执行$
    结果:$任务.等待 3000$
    %结果%

[函数]完成
    当前:$当前上下文$
    用户:$当前.值 用户$
    %用户%
结尾
");
    assert!(out.contains("结果=王五"), "输出={out:?}");
}

/// 7. 任务取消打断任务体中的阻塞延迟，等待返回取消错误。
#[test]
fn task_cancel_interrupts_task_and_wait_reports_cancel() {
    let out = run("\n[f]main
异步=任务:$长任务$
_:$任务.执行$
$延迟 60$
_:$任务.取消$
try=错:
    $任务.等待 3000$
结尾
错=%错%

[函数]长任务
    $延迟 3000$
    done
结尾
");
    assert!(out.contains("错=任务已取消") || out.contains("错=执行已取消"), "输出={out:?}");
}

/// 8. 父上下文取消传播到已启动的任务，并立即打断外层的任务等待。
#[test]
fn parent_cancel_cascades_to_task_and_interrupts_wait() {
    let out = run("\n[f]main
根:$创建上下文$
子:$根.带取消$
结果:$在上下文中执行 %子% 协调$
结果=%结果%

[函数]协调
    异步=任务:$长任务$
    _:$任务.执行$
    $延迟 30$
    当前:$当前上下文$
    取消结果:$当前.取消 停$
    已:$当前.已取消$
    取消结果=%取消结果% 已=%已%
    try=错:
        $任务.等待 3000$
    结尾
    错=%错%

[函数]长任务
    $延迟 3000$
    done
结尾
");
    assert!(out.contains("错=上下文已取消：停"), "输出={out:?}");
}

/// 9. HTTP 请求入口自动安装请求级上下文，预置路径 / 方法 / IP / 查询。
#[test]
fn http_request_installs_request_context() {
    init();
    let mut query = HashMap::new();
    query.insert("q".to_string(), "1".to_string());
    let req = HttpRequest {
        method: "GET".to_string(),
        path: "/hello".to_string(),
        params: Default::default(),
        query,
        headers: HashMap::new(),
        body: Vec::new(),
        remote_addr: "10.0.0.7".to_string(),
    };
    let src = "\n[f]main\n当前:$当前上下文$\n路径:$当前.值 请求路径$\n方法:$当前.值 请求方法$\nip:$当前.值 客户端IP$\n查:$当前.值 查询$\n%路径%|%方法%|%ip%|%查.q%\n";
    let out = webdic::serve_content("t.n", ".n", src, ".", "main", &req).expect("执行失败");
    assert!(
        out.body.contains("/hello|GET|10.0.0.7|1"),
        "响应体={}",
        out.body
    );
}

/// 10. `%当前上下文%` 在无上下文时也能取到根上下文（非空插值），且派生互不共享。
#[test]
fn current_context_fallback_is_isolated_root() {
    let out = run("\n[f]main
根:%当前上下文%
用户:$根.带值 用户 张三$
根用户:$根.值 用户$
子用户:$用户.值 用户$
根空=%根用户% 子有=%子用户%
");
    assert!(out.contains("根空= 子有=张三"), "输出={out:?}");
}

/// 11. 显式传参：上下文对象可像 Go 的 ctx 一样作为函数参数原样传递。
#[test]
fn context_is_passed_as_function_argument() {
    let out = run("\n[f]main
根:$创建上下文$
子:$根.带值 用户 赵六$
结果:$处理 %子%$
结果=%结果%

[函数]处理 传入
    用户:$传入.值 用户$
    %用户%
结尾
");
    assert!(out.contains("结果=赵六"), "输出={out:?}");
}

/// 12. 被调函数返回的结构化值经 `在上下文中执行` 原样返回（不强制文本化）。
#[test]
fn run_in_context_preserves_structured_return() {
    let out = run("\n[f]main
根:$创建上下文$
结果:$在上下文中执行 %根% 造$
类型=%TYPE@结果%
结果=%结果%

[函数]造
    数据:{\"k\":\"v\"}
    %数据%
结尾
");
    assert!(out.contains("类型=映射"), "输出={out:?}");
    assert!(out.contains("结果={\"k\":\"v\"}"), "输出={out:?}");
}

/// 13. `%当前上下文%` 是系统变量：静态 lint 不报未定义。
#[test]
fn current_context_is_known_to_lint() {
    init();
    let findings = nebula::toolkit::precompile::lint::lint_text(
        "\n[f]main\n当前:%当前上下文%\n值:$当前.值 用户$\n",
        false,
    );
    let hits: Vec<(String, String)> = findings
        .iter()
        .filter(|f| f.message.contains("当前上下文") || f.message.contains("未定义"))
        .map(|f| (f.code.to_string(), f.message.clone()))
        .collect();
    assert!(hits.is_empty(), "lint 误报：{hits:?}");
}
