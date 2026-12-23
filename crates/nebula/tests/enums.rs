use std::sync::Mutex;

use nebula::runtime::core::model::BuildWarning;
use nebula::{dic_run, NebulaDic};

static APP_LOCK: Mutex<()> = Mutex::new(());

fn check(src: &str) -> Vec<BuildWarning> {
    nebula::runtime::dict::runner::check_dic("enums.n", src).expect("应能编译")
}

fn enum_warnings(src: &str) -> Vec<String> {
    check(src)
        .into_iter()
        .filter(|w| w.code == nebula::lang::diagnostic::code::ENUM_INVALID)
        .map(|w| w.text)
        .collect()
}

/// 枚举匹配穷尽性警告（NEB0081）的文本。
fn enum_match_warnings(src: &str) -> Vec<String> {
    check(src)
        .into_iter()
        .filter(|w| w.code == nebula::lang::diagnostic::code::ENUM_MATCH_INCOMPLETE)
        .map(|w| w.text)
        .collect()
}

fn run(src: &str) -> String {
    // 枚举注册表与 app 目录是进程级全局状态，同进程并行用例会互相覆盖。
    let _g = APP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    nebula::init();
    let dic = NebulaDic::from_text("enums.n", src);
    dic_run(&dic, "main")
}

/// 1. 无载荷枚举：构造后可以读回枚举名与变体名。
#[test]
fn payloadless_variant_roundtrips() {
    let out = run(r#"
[枚举:颜色]
红
绿
蓝

[f]main
值:$枚举 颜色 红$
型:%值.枚举%
变:%值.变体%
型%型% 变%变%
"#);
    assert!(out.contains("型颜色 变红"), "{out}");
}

/// 2. 带载荷变体：载荷列表与命名字段都能读，匹配按变体名分支。
#[test]
fn variant_payload_and_match() {
    let out = run(r#"
[枚举:结果]
成功 数据
失败 原因

[f]main
值:$枚举 结果 成功 42$
变:%值.变体%
载荷:%值.值%
数据:%值.数据%
变%变% 载荷%载荷% 数据%数据%
匹配:%值.变体%
    如果是:成功
        走了成功分支
    否则
        走了失败分支
结束
"#);
    assert!(out.contains("变成功"), "{out}");
    assert!(out.contains("载荷[\"42\"]"), "{out}");
    assert!(out.contains("数据42"), "{out}");
    assert!(out.contains("走了成功分支"), "{out}");
    assert!(!out.contains("走了失败分支"), "{out}");
}

/// 3. 不同变体可以比较：用 JSON 文本做全等。
#[test]
fn enum_values_compare_by_json_text() {
    let out = run(r#"
[枚举:开关]
开
关

[f]main
甲:$枚举 开关 开$
乙:$枚举 开关 开$
丙:$枚举 开关 关$
甲%甲% 丙%丙%
"#);
    assert!(
        out.contains("\"变体\":\"开\"") || out.contains("\"变体\": \"开\""),
        "{out}"
    );
    assert!(
        out.contains("\"变体\":\"关\"") || out.contains("\"变体\": \"关\""),
        "{out}"
    );
    assert!(
        out.contains("\"枚举\":\"开关\"") || out.contains("\"枚举\": \"开关\""),
        "{out}"
    );
}

/// 4. 未知枚举、未知变体、载荷个数不符都报清晰错误。
#[test]
fn construction_errors_are_explicit() {
    let out = run(r#"
[枚举:结果]
成功 数据
失败 原因

[f]main
try=错1:
    $枚举 不存在 红$
结束
一:%错1.信息%
try=错2:
    $枚举 结果 未知$
结束
二:%错2.信息%
try=错3:
    $枚举 结果 成功$
结束
三:%错3.信息%
try=错4:
    $枚举 结果 成功 甲 乙$
结束
四:%错4.信息%
一%一%|二%二%|三%三%|四%四%
"#);
    assert!(out.contains("一未知枚举：不存在"), "{out}");
    assert!(out.contains("枚举「结果」没有变体「未知」"), "{out}");
    assert!(
        out.contains("三变体「结果.成功」需要 1 个载荷，实际 0"),
        "{out}"
    );
    assert!(
        out.contains("四变体「结果.成功」需要 1 个载荷，实际 2"),
        "{out}"
    );
}

/// 5. 重复变体、非法字段、空枚举、与类同名都报 NEB0080。
#[test]
fn declaration_diagnostics() {
    let dup = enum_warnings(
        r#"
[枚举:颜色]
红
红

[f]main
x
"#,
    );
    assert!(dup.iter().any(|t| t.contains("变体「红」重复")), "{dup:?}");

    let empty = enum_warnings(
        r#"
[枚举:空]

[f]main
x
"#,
    );
    assert!(
        empty.iter().any(|t| t.contains("没有任何变体")),
        "{empty:?}"
    );

    let conflict = enum_warnings(
        r#"
[枚举:玩家]
甲

[函数:玩家]名
x

[f]main
x
"#,
    );
    assert!(
        conflict.iter().any(|t| t.contains("与类同名")),
        "{conflict:?}"
    );

    let bad_field = enum_warnings(
        r#"
[枚举:结果]
成功 数据 数据

[f]main
x
"#,
    );
    assert!(
        bad_field.iter().any(|t| t.contains("载荷字段「数据」重复")),
        "{bad_field:?}"
    );
}

/// 7. 引入的库声明的枚举可以在当前词库构造。
#[test]
fn imported_enum_declarations_are_merged() {
    let _guard = APP_LOCK.lock().unwrap();
    nebula::init();
    let dir = std::env::temp_dir().join(format!("nebula_enum_import_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("private")).unwrap();
    nebula::base::paths::set_app_dir_force(&dir.to_string_lossy());
    nebula::base::paths::set_program_dir(&dir.to_string_lossy());
    std::fs::create_dir_all(dir.join("pkg").join("状态库")).unwrap();
    std::fs::write(
        dir.join("pkg").join("状态库").join("main.n"),
        "\n[枚举:状态]\n开启\n关闭\n\n[公开函数]占位\n占位\n",
    )
    .unwrap();
    let main = dir.join("private").join("main.n");
    std::fs::write(
        &main,
        "*:$引入 状态库$\n\n[f]main\n值:$枚举 状态 开启$\n变:%值.变体%\n变%变%\n",
    )
    .unwrap();
    let d = NebulaDic::from_file(main.to_str().unwrap()).unwrap();
    assert_eq!(dic_run(&d, "main"), "变开启");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 6. 类型标注 `枚举` 接受枚举值，拒绝普通文本。
#[test]
fn enum_type_checks_constructed_values() {
    let out = run(r#"
[枚举:颜色]
红
绿

[函数]读变体 值:枚举
%值.变体%

[f]main
值:$枚举 颜色 绿$
变:$读变体 %值%$
是否:$类型检查 %值% 枚举$
普通:$类型检查 文本 枚举$
变%变% 是否%是否% 普通%普通%
"#);
    assert!(out.contains("变绿"), "{out}");
    assert!(out.contains("是否true"), "{out}");
    assert!(out.contains("普通false"), "{out}");
}

/// 7. 匹配覆盖全部变体时不报穷尽性警告。
#[test]
fn exhaustive_enum_match_is_clean() {
    let ws = enum_match_warnings(r#"
[枚举:结果]
成功 数据
失败 原因

[f]main
值:$枚举 结果 成功 1$
匹配:%值.变体%
    如果是:成功
        好
    如果是:失败
        坏
结束
"#);
    assert!(ws.is_empty(), "{ws:?}");
}

/// 8. 缺少变体时报 NEB0081，并点名缺失的变体。
#[test]
fn incomplete_enum_match_warns_missing_variant() {
    let ws = enum_match_warnings(r#"
[枚举:结果]
成功 数据
失败 原因
超时

[f]main
值:$枚举 结果 成功 1$
匹配:%值.变体%
    如果是:成功
        好
结束
"#);
    assert_eq!(ws.len(), 1, "{ws:?}");
    assert!(ws[0].contains("失败"), "{ws:?}");
    assert!(ws[0].contains("超时"), "{ws:?}");
}

/// 9. `否则` 兜底后不再报缺项。
#[test]
fn enum_match_with_default_is_clean() {
    let ws = enum_match_warnings(r#"
[枚举:结果]
成功
失败

[f]main
值:$枚举 结果 成功$
匹配:%值.变体%
    如果是:成功
        好
    否则
        其它
结束
"#);
    assert!(ws.is_empty(), "{ws:?}");
}

/// 10. `如果:_` 也算兜底。
#[test]
fn enum_match_with_wildcard_is_clean() {
    let ws = enum_match_warnings(r#"
[枚举:结果]
成功
失败

[f]main
值:$枚举 结果 成功$
匹配:%值.变体%
    如果是:成功
        好
    如果是:_
        其它
结束
"#);
    assert!(ws.is_empty(), "{ws:?}");
}

/// 11. 匹配对象不是 `%X.变体%`（枚举无法静态确定）时不检查。
#[test]
fn non_variant_match_target_is_not_checked() {
    let ws = enum_match_warnings(r#"
[枚举:结果]
成功
失败

[f]main
值:$枚举 结果 成功$
匹配:%值%
    如果是:成功
        好
结束
"#);
    assert!(ws.is_empty(), "{ws:?}");
}

/// 12. 变量被重新赋成另一个枚举后按最新类型判定；分支不属于该枚举时不报。
#[test]
fn reassigned_enum_variable_uses_latest_type() {
    let ws = enum_match_warnings(r#"
[枚举:结果]
成功
失败

[枚举:颜色]
红
绿

[f]main
值:$枚举 结果 成功$
值:$枚举 颜色 红$
匹配:%值.变体%
    如果是:成功
        好
结束
"#);
    assert!(ws.is_empty(), "{ws:?}");
}

/// 13. 分支里出现不属于该枚举的取值时不报（匹配的可能是别的文本）。
#[test]
fn foreign_branch_value_is_not_checked() {
    let ws = enum_match_warnings(r#"
[枚举:结果]
成功
失败

[f]main
值:$枚举 结果 成功$
匹配:%值.变体%
    如果是:成功
        好
    如果是:别的文本
        别的
结束
"#);
    assert!(ws.is_empty(), "{ws:?}");
}

/// 14. 分支体内嵌套 `如果:`（缩进更深、用 `如果尾` 闭合）不会被当成枚举分支。
#[test]
fn nested_if_inside_branch_is_not_a_branch() {
    let ws = enum_match_warnings(r#"
[枚举:结果]
成功
失败

[f]main
值:$枚举 结果 成功$
匹配:%值.变体%
    如果是:成功
        如果:%值.变体%==成功
            内层
        如果尾
    如果是:失败
        坏
结束
"#);
    assert!(ws.is_empty(), "{ws:?}");
}

/// 15. 分支体内嵌套循环（用 `结束` 闭合）后，匹配块仍能正常结算。
#[test]
fn nested_loop_inside_branch_keeps_match_context() {
    let ws = enum_match_warnings(r#"
[枚举:结果]
成功
失败
超时

[f]main
值:$枚举 结果 成功$
匹配:%值.变体%
    如果是:成功
        循环:i=2
            一次
        结束
    如果是:失败
        坏
结束
"#);
    assert_eq!(ws.len(), 1, "{ws:?}");
    assert!(ws[0].contains("超时"), "{ws:?}");
}

/// 16. 先把 `%值.变体%` 存进变量再匹配，仍能确定枚举并检查穷尽性。
#[test]
fn variant_alias_match_is_checked() {
    let ws = enum_match_warnings(r#"
[枚举:结果]
成功 数据
失败 原因

[f]main
值:$枚举 结果 成功 1$
变:%值.变体%
匹配:%变%
    如果是:成功
        好
结束
"#);
    assert_eq!(ws.len(), 1, "{ws:?}");
    assert!(ws[0].contains("失败"), "{ws:?}");
}

/// 17. 点路径成员写入与整值复制别名都能保留枚举归属。
#[test]
fn enum_alias_and_member_path_are_tracked() {
    let dotted = enum_match_warnings(r#"
[枚举:状态]
开启
关闭

[f]main
对象:@{}
对象.状态:$枚举 状态 开启$
匹配:%对象.状态.变体%
    如果是:开启
        好
结束
"#);
    assert_eq!(dotted.len(), 1, "{dotted:?}");
    assert!(dotted[0].contains("关闭"), "{dotted:?}");

    let copied = enum_match_warnings(r#"
[枚举:状态]
开启
关闭

[f]main
值:$枚举 状态 开启$
副本:%值%
匹配:%副本.变体%
    如果是:开启
        好
结束
"#);
    assert_eq!(copied.len(), 1, "{copied:?}");
    assert!(copied[0].contains("关闭"), "{copied:?}");
}

/// 18. 变量被重新赋成普通值、成员写入或 `$JSON设置` 改写后，不再按枚举检查。
#[test]
fn reassignment_and_mutation_invalidate_enum_type() {
    let plain = enum_match_warnings(r#"
[枚举:结果]
成功
失败

[f]main
值:$枚举 结果 成功$
值:普通文本
匹配:%值.变体%
    如果是:成功
        好
结束
"#);
    assert!(plain.is_empty(), "{plain:?}");

    let member = enum_match_warnings(r#"
[枚举:结果]
成功
失败

[f]main
值:$枚举 结果 成功$
值.变体:普通文本
匹配:%值.变体%
    如果是:成功
        好
结束
"#);
    assert!(member.is_empty(), "{member:?}");

    let json = enum_match_warnings(r#"
[枚举:结果]
成功
失败

[f]main
值:$枚举 结果 成功$
$JSON设置 %值% 变体 普通文本$
匹配:%值.变体%
    如果是:成功
        好
结束
"#);
    assert!(json.is_empty(), "{json:?}");
}

/// 19. 判断分支闭合时按「各路径类型一致才保留」合并，不会猜类型。
#[test]
fn branch_merge_keeps_only_consistent_types() {
    let same = enum_match_warnings(r#"
[枚举:结果]
成功
失败

[f]main
如果:%开关%==真
    值:$枚举 结果 成功$
否则
    值:$枚举 结果 失败$
如果尾
匹配:%值.变体%
    如果是:成功
        好
结束
"#);
    assert_eq!(same.len(), 1, "{same:?}");
    assert!(same[0].contains("失败"), "{same:?}");

    let missing_else = enum_match_warnings(r#"
[枚举:结果]
成功
失败

[f]main
如果:%开关%==真
    值:$枚举 结果 成功$
如果尾
匹配:%值.变体%
    如果是:成功
        好
结束
"#);
    assert!(missing_else.is_empty(), "{missing_else:?}");

    let mixed = enum_match_warnings(r#"
[枚举:结果]
成功
失败

[枚举:颜色]
红
绿

[f]main
如果:%开关%==真
    值:$枚举 结果 成功$
否则
    值:$枚举 颜色 红$
如果尾
匹配:%值.变体%
    如果是:成功
        好
结束
"#);
    assert!(mixed.is_empty(), "{mixed:?}");
}

/// 20. 不同词条的同名变量互不冲突，各自独立检查。
#[test]
fn entries_have_independent_enum_scopes() {
    let ws = enum_match_warnings(r#"
[枚举:结果]
成功 数据
失败 原因

[枚举:颜色]
红
绿

[f]甲
值:$枚举 结果 成功 1$
匹配:%值.变体%
    如果是:成功
        好
结束

[f]乙
值:$枚举 颜色 红$
匹配:%值.变体%
    如果是:红
        好
结束
"#);
    assert_eq!(ws.len(), 2, "{ws:?}");
    assert!(ws.iter().any(|t| t.contains("失败")), "{ws:?}");
    assert!(ws.iter().any(|t| t.contains("绿")), "{ws:?}");
}

/// 21. `[f]初始化` 留下的模块变量在其它词条里仍按枚举检查，本词条重新赋值后失效。
#[test]
fn init_module_enum_vars_are_visible_to_other_entries() {
    let ws = enum_match_warnings(r#"
[枚举:结果]
成功
失败

[f]初始化
当前:$枚举 结果 成功$

[f]处理
匹配:%当前.变体%
    如果是:成功
        好
结束
"#);
    assert_eq!(ws.len(), 1, "{ws:?}");
    assert!(ws[0].contains("失败"), "{ws:?}");

    let shadowed = enum_match_warnings(r#"
[枚举:结果]
成功
失败

[f]初始化
当前:$枚举 结果 成功$

[f]处理
当前:普通文本
匹配:%当前.变体%
    如果是:成功
        好
结束
"#);
    assert!(shadowed.is_empty(), "{shadowed:?}");
}
