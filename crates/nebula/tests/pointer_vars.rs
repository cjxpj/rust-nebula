use nebula::runtime::dict::runner::{dic_run, NebulaDic};

#[test]
fn go_style_var_pointer_read_write() {
    nebula::init();
    let src = "指针测试\na:你好\np:%&a%\nq:%&p%\n读1:%*p%\n*q:世界\n读2:%a%\n读3:%p%\n%读1%/%读2%/%读3%\n";
    let dic = NebulaDic::from_text("ptr_vars.n", src);
    let out = dic_run(&dic, "指针测试");
    assert!(out.contains("你好/世界/世界"), "指针读写输出异常：{out}");
}

/// `*变量:初值` 创建自带目标槽位的指针变量，`%变量%` 与 `变量:值` 透明读写目标。
#[test]
fn star_creates_pointer_with_transparent_read_write() {
    nebula::init();
    let src = "\n[f]main\n*变量:内容\n初始:%变量%\n变量:修改\n改后:%变量%\n*变量:再改\n再改后:%变量%\n%初始%|%改后%|%再改后%\n";
    let dic = NebulaDic::from_text("ptr_create.n", src);
    let out = dic_run(&dic, "main");
    assert!(out.contains("内容|修改|再改"), "指针透明读写异常：{out}");
}

/// 指针创建后作为普通变量传入函数，函数内透明读出目标值。
#[test]
fn created_pointer_passes_as_normal_value() {
    nebula::init();
    let src = "\n[f]main\n*变量:内容\n$函数 %变量%$\n\n[f]函数 指针\n%指针%\n";
    let dic = NebulaDic::from_text("ptr_snippet.n", src);
    let out = dic_run(&dic, "main");
    assert_eq!(out, "内容");
}

/// 函数内用 `*变量:初值` 创建的指针带回外层后，目标槽位不随函数帧回收。
#[test]
fn owned_pointer_survives_creator_frame() {
    nebula::init();
    let src =
        "存:旧\n\n[f]main\n$造$\n读=%存%\n*存:改后\n外层=%存%\n\n[f]造\n*局部:初值\n存:%&局部%\n";
    let dic = NebulaDic::from_text("ptr_owned_life.n", src);
    let out = dic_run(&dic, "main");
    assert!(out.contains("读=初值"), "指针跨帧失效：{out}");
    assert!(out.contains("外层=改后"), "指针跨帧写入失效：{out}");
}

/// 指针自引用写入会被忽略，避免形成 Arc 循环引用导致无法回收。
#[test]
fn pointer_self_write_does_not_create_cycle() {
    nebula::init();
    let src = "\n[f]main\n*变量:初值\n*变量:%&变量%\n%变量%\n";
    let dic = NebulaDic::from_text("ptr_cycle_guard.n", src);
    let out = dic_run(&dic, "main");
    assert_eq!(out, "初值");
}

/// 透明写入改写的是指针目标，不会替换 / 回收指针本身，别名仍共享同一目标。
#[test]
fn transparent_write_keeps_pointer_and_alias() {
    nebula::init();
    let src = "\n[f]main\n*变量:初始\n别名:%&变量%\n变量:修改\n%变量%|%别名%\n";
    let dic = NebulaDic::from_text("ptr_alias_keep.n", src);
    let out = dic_run(&dic, "main");
    assert_eq!(out, "修改|修改");
}

/// `*参数` 声明指针类型参数：调用传指针，传普通值报类型错误。
#[test]
fn pointer_param_declaration_and_type_check() {
    nebula::init();
    let ok =
        "\n[f]改 *指针\n*指针:新值\n值=%指针%\n\n[f]main\n*变量:旧值\n$改 %&变量%$\n结果=%变量%\n";
    let dic = NebulaDic::from_text("ptr_param.n", ok);
    let out = dic_run(&dic, "main");
    assert!(out.contains("值=新值"), "函数内应透明读取指针目标：{out}");
    assert!(
        out.contains("结果=新值"),
        "函数应通过指针改写调用方目标：{out}"
    );

    let bad = "\n[f]改 *指针\n*指针:新值\n\n[f]main\n*变量:旧值\n$改 %变量%$\n";
    let dic = NebulaDic::from_text("ptr_param_bad.n", bad);
    let out = dic_run(&dic, "main");
    assert!(
        out.contains("需要指针类型"),
        "传普通值应报参数类型错误：{out}"
    );
}

/// 联合声明里的指针统一用 `|`、每个成员各自声明指针：`文本|*数值`、`*文本|*数值`、
/// `*文本|*数值|文本` 在参数、变量标注、返回类型与泛型声明中都可用；`*(文本|数值)` 不支持。
#[test]
fn pointer_union_type_declarations() {
    nebula::init();
    let bad = "\n[函数]坏返回 => *(文本|数值)\n文本\n";
    let warns =
        nebula::runtime::dict::runner::check_dic("ptr_union_bad.n", bad).expect("仍应能编译出诊断");
    assert!(
        warns.iter().any(|w| w.code == "NEB0052"),
        "`*(文本|数值)` 应报未知类型：{warns:?}"
    );
    let bad_comma = "\n[函数]坏逗号 => *(文本, 数值)\n文本\n";
    let warns = nebula::runtime::dict::runner::check_dic("ptr_union_bad2.n", bad_comma)
        .expect("仍应能编译出诊断");
    assert!(
        warns
            .iter()
            .any(|w| w.code == "NEB0052" && w.text.contains("多值返回")),
        "逗号只分割多值返回，不能写在 `*()` 内：{warns:?}"
    );
    let dup = "\n[函数]坏重复 => 文本|文本\n文本\n";
    let warns = nebula::runtime::dict::runner::check_dic("ptr_union_bad3.n", dup)
        .expect("仍应能编译出诊断");
    assert!(
        warns
            .iter()
            .any(|w| w.code == "NEB0052" && w.text.contains("重复声明")),
        "联合中重复类型应报 NEB0052：{warns:?}"
    );
    let dup_param = "\n[函数]坏重复参数 值=*文本|*文本\n%值%\n";
    let warns = nebula::runtime::dict::runner::check_dic("ptr_union_bad4.n", dup_param)
        .expect("仍应能编译出诊断");
    assert!(
        warns
            .iter()
            .any(|w| w.code == "NEB0052" && w.text.contains("重复声明")),
        "参数联合中重复指针类型应报 NEB0052：{warns:?}"
    );
    // 逗号只分割多值返回：不能写进数组 / 结果容器、字段类型与参数类型。
    let bad_container = "\n[函数]坏数组 => @[文本, 数值]\n[]\n";
    let warns = nebula::runtime::dict::runner::check_dic("ptr_union_bad5.n", bad_container)
        .expect("仍应能编译出诊断");
    assert!(
        warns
            .iter()
            .any(|w| w.code == "NEB0052" && w.text.contains("多值返回")),
        "数组元素类型内不能写逗号：{warns:?}"
    );
    let bad_field = "\n[JSON]坏\n键=文本, 数值\n";
    let warns = nebula::runtime::dict::runner::check_dic("ptr_union_bad6.n", bad_field)
        .expect("仍应能编译出诊断");
    assert!(
        warns.iter().any(|w| w.text.contains("多值返回")),
        "字段类型内不能写逗号：{warns:?}"
    );
    let bad_param = "\n[函数]坏逗号参数 值=文本,数值\n%值%\n";
    let warns = nebula::runtime::dict::runner::check_dic("ptr_union_bad7.n", bad_param)
        .expect("仍应能编译出诊断");
    assert!(
        warns
            .iter()
            .any(|w| w.code == "NEB0052" && w.text.contains("多值返回")),
        "参数类型内不能写逗号：{warns:?}"
    );
    // 多值返回里重复同一种类型不算联合重复声明，正常通过。
    let multi_ok = "\n[函数]多值 => 文本|数值, 文本|数值\n[\"a\",2]\n";
    let warns = nebula::runtime::dict::runner::check_dic("ptr_union_ok_multi.n", multi_ok)
        .expect("应能编译");
    assert!(
        !warns.iter().any(|w| w.code == "NEB0052"),
        "多值返回不应被误判为重复类型：{warns:?}"
    );
    // 结果<> 内的联合不被外层 | / , 误拆。
    let result_union = "\n[函数]结果联合 => 结果<文本|数值>\n[\"a\",2]\n";
    let warns = nebula::runtime::dict::runner::check_dic("ptr_union_ok_result.n", result_union)
        .expect("应能编译");
    assert!(
        !warns.iter().any(|w| w.code == "NEB0052"),
        "结果<文本|数值> 不应报类型错误：{warns:?}"
    );
    let src = r#"
[f]main
j:{"ok":true}
开关:$JSON解析 %j% ok$
*文本P:文本值
*数值P:2
*开关P:$JSON解析 %j% ok$
一:$混合 %文本P%$
二:$混合 %&数值P%$
三:$联合指针 %&文本P%$
四:$联合指针 %&数值P%$
五:$混写 %文本P%$
六:$混写 %&文本P%$
七:$混写 %&数值P%$
八:$泛型 %&数值P%$
九:$泛型 %文本P%$
try=错标一:
    let 标一=文本|*数值:%&数值P%
    标注一:true
结尾
如果:%错标一%!=
    标注一:false
如果尾
try=错标二:
    let 标二=文本|*数值:%&文本P%
    标注二:true
结尾
如果:%错标二%!=
    标注二:false
如果尾
try=错标三:
    let 标三=*文本|*数值:%&文本P%
    标注三:true
结尾
如果:%错标三%!=
    标注三:false
如果尾
try=错标四:
    let 标四=*文本|*数值|文本:%&数值P%
    标注四:true
结尾
如果:%错标四%!=
    标注四:false
如果尾
try=错标五:
    let 标五=*文本|*数值|文本:%文本P%
    标注五:true
结尾
如果:%错标五%!=
    标注五:false
如果尾
try=错标六:
    let 标六=*文本|*数值|文本:%&开关P%
    标注六:true
结尾
如果:%错标六%!=
    标注六:false
如果尾
返回一:$返回指针$
返回二:$返回文本$
一=%一%|%二%|%三%|%四%|%五%|%六%|%七%|%八%|%九%
标注=%标注一%|%标注二%|%标注三%|%标注四%|%标注五%|%标注六%
返回=%返回一%|%返回二%
try=错1:
    $混合 %&文本P%$
结尾
错一=%错1.类型%
try=错2:
    $联合指针 %&开关P%$
结尾
错二=%错2.类型%
try=错3:
    $混写 %开关%$
结尾
错三=%错3.类型%
try=错4:
    $返回坏$
结尾
错四=%错4.类型%
错四信息=%错4.信息%
x=文本|*数值:普通文本
y=*文本|*数值:%&数值P%
z=*文本|*数值|文本:%&文本P%
值一=%x%|%y%|%z%
try=错5:
    w=*文本|*数值:%&开关P%
结尾
错五=%错5.类型%

[f]混合 值=文本|*数值
%值%

[f]联合指针 值=*文本|*数值
%值%

[f]混写 值=*文本|*数值|文本
%值%

[f]泛型<T> 值=T|*数值
%值%

[函数]返回指针 => *文本|*数值|文本
*局部:局部值
%&局部%

[函数]返回文本 => *文本|*数值|文本
纯文本

[函数]返回坏 => *文本|*数值
纯文本
"#;
    let dic = NebulaDic::from_text("ptr_union.n", src);
    let out = dic_run(&dic, "main");
    assert!(
        out.contains("一=文本值|2|文本值|2|文本值|文本值|2|2|文本值"),
        "联合指针声明结果异常：{out}"
    );
    assert!(
        out.contains("标注=true|false|true|true|true|false"),
        "类型检查结果异常：{out}"
    );
    assert!(
        out.contains("返回=局部值|纯文本"),
        "返回类型应支持联合指针与文本：{out}"
    );
    assert!(
        out.contains("错一=类型"),
        "文本指针不应通过 `文本|*数值`：{out}"
    );
    assert!(
        out.contains("错二=类型"),
        "布尔指针不应通过 `*文本|*数值`：{out}"
    );
    assert!(
        out.contains("错三=类型"),
        "数值不应通过 `*文本|*数值|文本`：{out}"
    );
    assert!(
        out.contains("错四=类型") && out.contains("错四信息=") && out.contains("期望 *文本|*数值"),
        "文本不应通过 `*文本|*数值` 返回类型：{out}"
    );
    assert!(
        out.contains("值一=普通文本|2|文本值"),
        "变量类型标注应支持联合指针：{out}"
    );
    assert!(
        out.contains("错五=类型"),
        "布尔指针不应通过 `*文本|*数值` 标注：{out}"
    );
}

/// `%变量%` 传内容，`%&变量%` 传指针本身；函数内透明读取 / 通过指针改写调用方目标。
#[test]
fn pointer_pass_value_and_handle() {
    nebula::init();
    let src = "\n[f]main\n*变量:内容\n读:$取值 %变量%$\n$改值 %&变量%$\n改后:%变量%\n%读%|%改后%\n\n[f]取值 指针\n%指针%\n\n[f]改值 指针\n*指针:函数改\n";
    let dic = NebulaDic::from_text("ptr_pass.n", src);
    let out = dic_run(&dic, "main");
    assert!(out.contains("内容|函数改"), "指针传参异常：{out:?}");
}

#[test]
fn pointer_to_global() {
    nebula::init();
    let src = "指针测试\ng:旧\ngp:%&g%\n*gp:新\n%g%\n";
    let dic = NebulaDic::from_text("ptr_global.n", src);
    let out = dic_run(&dic, "指针测试");
    assert!(out.contains("新"), "全局变量指针写入异常：{out}");
}

#[test]
fn pointer_caches_until_file_changes() {
    nebula::init();
    let dir = std::env::temp_dir().join(format!("nebula_ptr_cache_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("target.n");
    std::fs::write(&file, "\n[函数]处理\n旧\n").unwrap();
    let ptr = nebula::runtime::core::value::PtrRef::Func {
        file: file.to_string_lossy().to_string(),
        trigger: "处理".to_string(),
        cache: std::sync::Arc::new(std::sync::Mutex::new(None)),
    };
    let out1 = nebula::runtime::dict::runner::ptr_run(&ptr, "");
    assert!(out1.contains("旧"), "首次指针调用异常：{out1}");

    std::fs::write(&file, "\n[函数]处理\n新版本内容\n").unwrap();
    let out2 = nebula::runtime::dict::runner::ptr_run(&ptr, "");
    assert!(
        out2.contains("新版本内容"),
        "指针缓存未随文件变化失效：{out2}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pointer_writes_exact_slot_not_shadowed_name() {
    nebula::init();
    // 块内 let 同名变量只是新槽位，指针必须改写取地址时的真实槽位。
    let src =
        "指针槽位\nx:1\np:%&x%\n如果:1\n    let x:2\n    *p:9\n    块内=%x%\n如果尾\n外层=%x%\n";
    let dic = NebulaDic::from_text("ptr_slot.n", src);
    let out = dic_run(&dic, "指针槽位");
    assert!(out.contains("块内=2"), "块内同名变量被指针误改：{out}");
    assert!(out.contains("外层=9"), "指针未写入取地址时的槽位：{out}");
}

#[test]
fn pointer_in_condition_and_loops() {
    nebula::init();
    let src = "指针流程\na:10\np:%&a%\n如果:%*p%>=10\n    *p:0\n否则\n    *p:20\n结尾\n条件读1=%a%\n计数:0\ncp:%&计数%\n循环:i=3\n    *cp+:1\n结尾\n循环读=%计数%\nn:0\nnp:%&n%\n条件循环:%*np%<3\n    *np+:1\n结尾\nwhile读=%n%\nx:1\ny:2\nq:%&x%\n如果:%x%==1\n    q:%&y%\n结尾\n切换=%*q%\n";
    let dic = NebulaDic::from_text("ptr_flow.n", src);
    let out = dic_run(&dic, "指针流程");
    assert!(out.contains("条件读1=0"), "条件判断指针输出异常：{out}");
    assert!(out.contains("循环读=3"), "循环指针累加异常：{out}");
    assert!(out.contains("while读=3"), "while 指针条件异常：{out}");
    assert!(out.contains("切换=2"), "指针切换目标异常：{out}");
}

#[test]
fn pointer_in_elseif_range_loop_and_break() {
    nebula::init();
    let src = "指针流程2\n分数:75\nsp:%&分数%\n如果:%*sp%>=90\n    等级:优秀\n否则如果:%*sp%>=60\n    等级:及格\n否则\n    等级:不及格\n结尾\n等级结果=%等级%\n和:0\nsum:%&和%\n循环:i=1~6\n    *sum+:%i%\n结尾\n求和=%和%\nn:0\nnp:%&n%\n条件循环:\n    *np+:1\n    如果:%*np%>=3\n        >终止循环\n    结尾\n结尾\n计数=%n%\n";
    let dic = NebulaDic::from_text("ptr_flow2.n", src);
    let out = dic_run(&dic, "指针流程2");
    assert!(out.contains("等级结果=及格"), "否则如果指针条件异常：{out}");
    assert!(out.contains("求和=15"), "范围循环指针累加异常：{out}");
    assert!(out.contains("计数=3"), "条件循环:+ 指针终止异常：{out}");
}
