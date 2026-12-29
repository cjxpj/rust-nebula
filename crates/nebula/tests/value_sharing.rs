//! S0/S2 值语义与共享一致性测试（plan §3.4 边界 5）：
//! 容器句柄共享、`b:%a%` 别名、`JSON设置` 原地修改、重新赋值、`@` 结构复制与 schema 共享。

use nebula::{dic_run, NebulaDic};

fn run_src(src: &str) -> String {
    nebula::init();
    let d = NebulaDic::from_text("t.n", src);
    dic_run(&d, "main")
}

/// S-04 共享容器：`a:{}` 是共享句柄，`b:%a%` 是别名；`JSON设置` 原地修改对两个名字都可见。
#[test]
fn s04_alias_and_json_set_modify_shared_handle_in_place() {
    let src = "\n[f]main\na:{\"x\":1}\nb:%a%\n$JSON设置 %b% x 2$\n读a=%a.x%\n读b=%b.x%\n";
    let out = run_src(src);
    assert!(out.contains("读a=2") && out.contains("读b=2"), "{out:?}");
}

/// S-04 `+:` 追加原地修改共享列表，别名同样可见。
#[test]
fn s04_append_mutates_shared_list_for_alias() {
    let src = "\n[f]main\n列:[]\n别名:%列%\n列+:1\n列+:2\n别名读=%别名%\n";
    let out = run_src(src);
    assert!(
        out.contains("别名读=[\"1\",\"2\"]"),
        "别名应看到共享列表的原地追加: {out:?}"
    );
}

/// S-04 重新赋值让变量指向新容器：别名仍指向旧句柄，两者互不影响。
#[test]
fn s04_reassignment_detaches_alias() {
    let src = "\n[f]main\na:{\"x\":1}\nb:%a%\nb:{\"x\":9}\n读a=%a.x%\n读b=%b.x%\n";
    let out = run_src(src);
    assert!(out.contains("读a=1") && out.contains("读b=9"), "{out:?}");
}

/// S-04 `@结构体` / `@%变量%` 复制模板：新句柄独立修改，不影响原值。
#[test]
fn s04_struct_copy_is_independent_handle() {
    let src = "\n[f]main\na:{\"x\":1}\nc:@%a%\n$JSON设置 %c% x 5$\n读a=%a.x%\n读c=%c.x%\n";
    let out = run_src(src);
    assert!(out.contains("读a=1") && out.contains("读c=5"), "{out:?}");
}

/// S-04 结构体 schema 随共享句柄共享：别名看到的字段类型约束一致，非法写入被拒绝并保持原值。
#[test]
fn s04_struct_schema_follows_shared_handle() {
    let src = "\n[JSON]用户\n名=文本:无名\n\n[f]main\nu:@用户\nv:%u%\n$JSON设置 %v% 名 张三$\n读u=%u.名%\ntry=错:\n    $JSON设置 %u% 不存在 1$\n结尾\n错信息=%错.信息%\n读v=%v.名%\n";
    let out = run_src(src);
    assert!(out.contains("读u=张三"), "{out:?}");
    assert!(out.contains("没有字段「不存在」"), "{out:?}");
    assert!(out.contains("读v=张三"), "{out:?}");
}

/// S-04 函数返回容器不复制：调用方与返回方共享同一句柄。
#[test]
fn s04_function_return_keeps_shared_handle() {
    let src = "\n[f]main\n列表:[]\n$填 %列表%$\n读=%列表%\n\n[函数]填 目标\n目标+:7\n";
    let out = run_src(src);
    assert!(
        out.contains("读=[\"7\"]"),
        "函数返回容器应保持共享句柄: {out:?}"
    );
}
