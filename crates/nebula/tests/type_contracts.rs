//! T-G5 编译期绑定类型表 / T-G4 跨库公开签名 / T1e 接口返回类型 / T2 严格档迁移审计。

use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

use nebula::runtime::core::model::BuildWarning;

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn warnings(src: &str) -> Vec<BuildWarning> {
    nebula::init();
    nebula::runtime::dict::runner::check_dic("t.n", src).expect("词库应能编译")
}

fn has(warns: &[BuildWarning], code: &str, text: &str) -> bool {
    warns
        .iter()
        .any(|w| w.code == code && w.text.contains(text))
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nebula_contract_{}_{}_{}",
        tag,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// T-G5：带类型绑定的后续字面量写入按声明类型检查（NEB0051）。
#[test]
fn binding_reassignment_literal_mismatch_is_warned() {
    let warns = warnings("\n[f]main\nlet x=数值:1\nx:很多\n");
    assert!(
        has(&warns, "NEB0051", "变量「x」") && has(&warns, "NEB0051", "实际值「很多」"),
        "warnings: {warns:?}"
    );
    let ok = warnings("\n[f]main\nlet x=数值:1\nx:2\n");
    assert!(!has(&ok, "NEB0051", "变量「x」"), "合法数值写入不应告警: {ok:?}");
    // 动态右值无法证明时不误报。
    let dynamic = warnings("\n[f]main\ny:abc\nlet x=数值:1\nx:%y%\n");
    assert!(
        !has(&dynamic, "NEB0051", "变量「x」"),
        "动态右值不应误报: {dynamic:?}"
    );
}

/// T-G5：新 `let` 声明是阴影新绑定：替换类型后按新类型检查，`任意` 解除约束。
#[test]
fn binding_shadow_and_any_clear_type_table() {
    let shadow = warnings("\n[f]main\nlet x=数值:1\nlet x=文本:abc\nx:很多\n");
    assert!(!has(&shadow, "NEB0051", "变量「x」"), "新绑定应按文本接受: {shadow:?}");
    let escape = warnings("\n[f]main\nlet x=数值:1\nlet x=任意:abc\nx:很多\n");
    assert!(!has(&escape, "NEB0051", "变量「x」"), "任意标注应解除约束: {escape:?}");
}

/// T-G5：返回已知类型变量与返回标注可证明不兼容时报告 NEB0051。
#[test]
fn return_known_variable_incompatible_is_warned() {
    let warns = warnings("\n[函数]取 => @[文本]\nlet x=数值:1\n返回 %x%\n");
    assert!(
        has(&warns, "NEB0051", "返回类型不符") && has(&warns, "NEB0051", "变量「x」"),
        "warnings: {warns:?}"
    );
}

/// T-G5：实参是已知类型变量且与形参声明可证明不兼容时报告 NEB0051；文本可转数值不误报。
#[test]
fn call_arg_known_variable_incompatible_is_warned() {
    let warns = warnings("\n[函数]看 列=@[文本]\n%列%\n\n[f]main\nlet x=数值:1\n$看 %x%$\n");
    assert!(
        has(&warns, "NEB0051", "参数「列」") && has(&warns, "NEB0051", "变量「x」"),
        "warnings: {warns:?}"
    );
    let ok = warnings("\n[函数]加 甲=数值\n%甲%\n\n[f]main\nlet x=文本:5\n$加 %x%$\n");
    assert!(
        !has(&ok, "NEB0051", "参数「甲」"),
        "文本可能可解析为数值，不应误报: {ok:?}"
    );
}

/// T-G4：跨库 `$别名.函数$` 调用按依赖库公开签名检查实参。
#[test]
fn cross_library_alias_call_is_checked() {
    let _g = serial();
    nebula::init();
    let base = temp_dir("cross");
    let app = base.join("data");
    let pkg = base.join("pkg");
    let lib = pkg.join("计算库");
    fs::create_dir_all(&app).unwrap();
    fs::create_dir_all(&lib).unwrap();
    fs::write(
        lib.join("main.n"),
        "\n[公开函数]加 甲=数值 乙=数值 => 数值\n[%甲%+%乙%]\n",
    )
    .unwrap();
    nebula::base::paths::set_app_dir(&app.to_string_lossy());
    nebula::base::paths::set_program_dir(&base.to_string_lossy());

    let bad = "别名:$引入 计算库$\n\n[f]main\n$别名.加 1 很多$\n";
    let warns = nebula::runtime::dict::runner::check_dic("app.n", bad).expect("编译");
    assert!(
        has(&warns, "NEB0051", "别名.加") && has(&warns, "NEB0051", "参数「乙」"),
        "跨库调用实参应做静态检查: {warns:?}"
    );
    let good = "别名:$引入 计算库$\n\n[f]main\n$别名.加 1 2$\n";
    let ok = nebula::runtime::dict::runner::check_dic("app.n", good).expect("编译");
    assert!(
        !has(&ok, "NEB0051", "别名.加"),
        "合法跨库调用不应告警: {ok:?}"
    );
    let _ = fs::remove_dir_all(&base);
}

/// T-G4：结构化接口签名导出（函数参数 / 返回 / 类方法与构造器 / 结构体 / 接口）。
#[test]
fn library_signatures_are_exported() {
    nebula::init();
    let src = "\n[公开函数]加<T> 甲=T 乙=T => T\n%乙%\n\n[函数:玩家]new 名=文本\n玩家.名:%名%\n\n[函数:玩家]介绍 => 文本\n%玩家.名%\n\n[JSON]用户\n名=文本:无名\n\n[接口:可打印]\n打印(1) => 文本\n";
    let sig = nebula::toolkit::precompile::signatures::signatures_from_text("lib.n", src);
    let add = sig.find_function("加").expect("应导出公开函数");
    assert!(add.public, "公开函数应标记 public");
    assert_eq!(add.type_params, vec!["T".to_string()]);
    assert_eq!(add.params.len(), 2);
    assert_eq!(add.ret.as_deref(), Some("T"));
    assert!(sig.find_function("加").unwrap().summary().contains("=> T"));
    let player = sig.classes.iter().find(|c| c.name == "玩家").expect("应导出类");
    assert!(player.constructors.iter().any(|c| c.name == "new"));
    assert!(player.methods.iter().any(|m| m.name == "介绍"));
    assert!(sig.structs.iter().any(|s| s.name == "用户"));
    assert!(sig.interfaces.iter().any(|i| i.name == "可打印"));
    let json = sig.to_json();
    assert!(json["functions"].as_array().is_some_and(|a| !a.is_empty()));
}

/// T1e：接口返回类型允许收窄（`整数 → 数值`），不兼容类型仍报 NEB0076。
#[test]
fn interface_return_type_checked_with_refinement() {
    let ok = warnings(
        "\n[接口:可打印]\n打印 => 数值\n\n[函数:甲]new\n甲.值:1\n\n[函数:甲]打印 => 整数\n1\n\n[实现:甲]可打印\n",
    );
    assert!(
        !ok.iter().any(|w| w.code == "NEB0076"),
        "整数返回应满足数值接口: {ok:?}"
    );
    let bad = warnings(
        "\n[接口:可打印]\n打印 => 数值\n\n[函数:乙]new\n乙.值:1\n\n[函数:乙]打印 => 文本\n一\n\n[实现:乙]可打印\n",
    );
    assert!(
        bad.iter().any(|w| w.code == "NEB0076"),
        "文本返回不满足数值接口: {bad:?}"
    );
}

/// T-G5：结构体 / JSON 对象变量传给文本参数时，预编译报 NEB0051。
#[test]
fn struct_variable_passed_to_text_param_is_warned() {
    let warns = warnings(
        "\n[JSON]载荷\n内容?=\n\n[函数]发 路径=文本 体=文本\n%体%\n\n[函数]主\n体:@载荷{\n    内容:hi\n}\n$发 /x %体%$\n",
    );
    assert!(
        has(&warns, "NEB0051", "参数「体」") && has(&warns, "NEB0051", "变量「体」"),
        "结构体变量传给文本参数应告警: {warns:?}"
    );
    // 类方法（跨文件同名类调用）同样检查。
    let method_warns = warnings(
        "\n[JSON]载荷\n内容?=\n\n[函数:发送器]new\n\n[函数:发送器]请求 体=文本\n%体%\n\n[函数]主\n体:@载荷{\n    内容:hi\n}\n$发送器.请求 %体%$\n",
    );
    assert!(
        has(&method_warns, "NEB0051", "发送器.请求")
            && has(&method_warns, "NEB0051", "参数「体」"),
        "类方法实参应检查: {method_warns:?}"
    );
}

/// T-G5：同包兄弟文件定义类方法时，实参检查仍能解析方法签名（含 `$!` 调用）。
#[test]
fn sibling_class_method_signature_is_checked() {
    let _g = serial();
    nebula::init();
    let base = temp_dir("sibling");
    let app = base.join("data");
    let pkg = base.join("pkg");
    let lib = pkg.join("测试库");
    fs::create_dir_all(&app).unwrap();
    fs::create_dir_all(lib.join("接口")).unwrap();
    fs::write(lib.join("nebula.ini"), "名称 = 测试库\n版本 = 1.0.0\n").unwrap();
    fs::write(
        lib.join("接口").join("入口.n"),
        "\n[函数:发送器]请求 路径=文本 体=文本\n%体%\n",
    )
    .unwrap();
    let src = "\n[JSON]载荷\n内容?=\n\n[函数:发送器]发\n体:@载荷{\n    内容:hi\n}\n$!发送器.请求 /x %体%$\n";
    let send = lib.join("接口").join("发送.n");
    fs::write(&send, src).unwrap();
    nebula::base::paths::set_app_dir(&app.to_string_lossy());
    nebula::base::paths::set_program_dir(&base.to_string_lossy());
    let warns = nebula::runtime::dict::runner::check_dic(&send.to_string_lossy(), src).expect("编译");
    assert!(
        has(&warns, "NEB0051", "发送器.请求")
            && has(&warns, "NEB0051", "参数「体」")
            && has(&warns, "NEB0051", "变量「体」"),
        "兄弟文件类方法签名应参与实参检查: {warns:?}"
    );
    let _ = fs::remove_dir_all(&base);
}

/// T-G5：结构体传给非文本参数或文本变量传给文本参数不误报。
#[test]
fn struct_variable_allowed_for_any_or_map_param() {
    let any_param = warnings(
        "\n[JSON]载荷\n内容?=\n\n[函数]发 路径=文本 体=任意\n%体%\n\n[函数]主\n体:@载荷{\n    内容:hi\n}\n$发 /x %体%$\n",
    );
    assert!(
        !has(&any_param, "NEB0051", "参数「体」"),
        "任意参数不应告警: {any_param:?}"
    );
    let map_param = warnings(
        "\n[JSON]载荷\n内容?=\n\n[函数]发 路径=文本 体=JSON\n%体%\n\n[函数]主\n体:@载荷{\n    内容:hi\n}\n$发 /x %体%$\n",
    );
    assert!(
        !has(&map_param, "NEB0051", "参数「体」"),
        "JSON 参数不应告警: {map_param:?}"
    );
    let text_var = warnings(
        "\n[函数]发 路径=文本 体=文本\n%体%\n\n[函数]主\n体:abc\n$发 /x %体%$\n",
    );
    assert!(
        !has(&text_var, "NEB0051", "参数「体」"),
        "文本变量不应告警: {text_var:?}"
    );
}

/// T-G5：`$读配置 文件$` 返回映射，传给文本参数报 NEB0051；传给映射参数、列表 JSON 追加不误报。
#[test]
fn config_map_value_passed_to_text_param_is_warned() {
    let bad = warnings(
        "\n[函数]条目 节=文本 整=文本\n%整%\n\n[函数]主\n整:$读配置 cfg/QQ.yaml$\n$条目 QQ %整%$\n",
    );
    assert!(
        has(&bad, "NEB0051", "参数「整」") && has(&bad, "NEB0051", "变量「整」"),
        "读配置映射传给文本参数应告警: {bad:?}"
    );
    let inline = warnings(
        "\n[函数]条目 节=文本 整=文本\n%整%\n\n[函数]主\n文:key = 1\n整:$读配置文本 %文% ini$\n$条目 QQ %整%$\n",
    );
    assert!(
        has(&inline, "NEB0051", "参数「整」"),
        "读配置文本映射传给文本参数应告警: {inline:?}"
    );
    let ok = warnings(
        "\n[函数]条目 节=文本 整=JSON{文本:任意}\n%整%\n\n[函数]主\n整:$读配置 cfg/QQ.yaml$\n$条目 QQ %整%$\n",
    );
    assert!(
        !has(&ok, "NEB0051", "参数「整」"),
        "JSON 对象参数不应告警: {ok:?}"
    );
    let list_param = warnings(
        "\n[函数]存 值=JSON[文本]\n%值%\n\n[函数]主\n旧:[]\n新:$JSON追加 %旧% 1$\n$存 %新%$\n",
    );
    assert!(
        !has(&list_param, "NEB0051", "参数「值」"),
        "JSON 数组参数不应告警: {list_param:?}"
    );
    let json_list_to_text = warnings(
        "\n[函数]存 值=文本\n%值%\n\n[函数]主\n列表=JSON[文本]:[]\n$存 %列表%$\n",
    );
    assert!(
        has(&json_list_to_text, "NEB0051", "参数「值」"),
        "JSON 数组变量传给文本参数应告警: {json_list_to_text:?}"
    );
    let list = warnings(
        "\n[函数]存 值=@[任意]\n%值%\n\n[函数]主\n旧:[]\n新:$JSON追加 %旧% 1$\n$存 %新%$\n",
    );
    assert!(
        !has(&list, "NEB0051", "参数「值」"),
        "JSON追加沿用列表输入，不应误报为映射: {list:?}"
    );
}

/// T-G5：`$JSON解析$` 结果类型加入静态推断：动态来源传给文本参数报 NEB0051，
/// 已知结构体的文本字段不误报。
#[test]
fn json_parse_value_passed_to_text_param_is_warned() {
    let bad = warnings(
        "\n[函数]发 值=文本\n%值%\n\n[函数]取 配=JSON\n原:$JSON解析 %配% open$\n$发 %原%$\n",
    );
    assert!(
        has(&bad, "NEB0051", "参数「值」") && has(&bad, "NEB0051", "变量「原」"),
        "JSON解析结果传给文本参数应告警: {bad:?}"
    );
    let whole = warnings(
        "\n[函数]发 值=文本\n%值%\n\n[函数]取 输入\n原:$JSON解析 %输入$\n$发 %原%$\n",
    );
    assert!(
        has(&whole, "NEB0051", "参数「值」"),
        "整段 JSON解析 结果传给文本参数应告警: {whole:?}"
    );
    let known_text = warnings(
        "\n[JSON]用户\n名=文本:无名\n\n[函数]发 值=文本\n%值%\n\n[函数]主\nu:@用户\n名:$JSON解析 %u% 名$\n$发 %名%$\n",
    );
    assert!(
        !has(&known_text, "NEB0051", "参数「值」"),
        "已知结构体文本字段不应误报: {known_text:?}"
    );
    // 面板保存配置的原始错误形态：JSON 布尔字段传给文本形参。
    let panel = warnings(
        "\n[函数]布尔值 文本=文本 默认=文本\n%文本%\n\n[函数]存QQ 请求数据=JSON\n配:$JSON解析 %请求数据% config$\n原:$JSON解析 %配% open$\n开:$布尔值 %原% false$\n",
    );
    assert!(
        has(&panel, "NEB0051", "调用「布尔值」参数「文本」类型不符"),
        "面板配置布尔值传给文本参数应告警: {panel:?}"
    );
}

/// 多行匿名结构类型块本身不产生多余编译告警。
#[test]
fn multiline_anon_struct_block_is_clean() {
    let w = warnings("\n[f]main\na=@{\n键=文本\n键2=任意\n键3=@[文本]\n}\n");
    assert!(w.iter().all(|x| x.level != "error"), "warnings: {w:?}");
    assert!(
        !w.iter().any(|x| x.code == "NEB0051" || x.code == "NEB0052"),
        "不应有类型错误告警: {w:?}"
    );
}

/// 多行匿名结构类型块：声明类型进入静态绑定表，传文本参数 / 明显不符的字面量写入报 NEB0051。
#[test]
fn multiline_anon_struct_block_binding_is_checked() {
    let block = "a=@{\n键=文本\n键2=任意\n键3=@[文本]\n}\n";
    let bad_param = warnings(&format!(
        "\n[函数]看 值=文本\n%值%\n\n[函数]主\n{block}$看 %a%$\n"
    ));
    assert!(
        has(&bad_param, "NEB0051", "参数「值」") && has(&bad_param, "NEB0051", "变量「a」"),
        "匿名结构变量传给文本参数应告警: {bad_param:?}"
    );
    let bad_write = warnings(&format!(
        "\n[函数]主\n{block}a:不是JSON\n"
    ));
    assert!(
        has(&bad_write, "NEB0051", "变量「a」"),
        "类型不符的字面量写入应告警: {bad_write:?}"
    );
    let ok = warnings(&format!(
        "\n[函数]主\n{block}a:{{\"键\":\"甲\",\"键2\":1,\"键3\":[]}}\n"
    ));
    assert!(
        !has(&ok, "NEB0051", "变量「a」"),
        "合法 JSON 写入不应告警: {ok:?}"
    );
}

/// 多行匿名结构类型块变量（不依赖 `[JSON]` 定义）的字段写入做编译期校验。
#[test]
fn multiline_anon_struct_block_field_writes_are_checked() {
    let block = "a=@{\n键=文本\n键3=@[文本]\n}:{\"键\":\"甲\",\"键3\":[]}\n";
    let missing = warnings(&format!(
        "\n[函数]主\n{block}a.不存在:1\n"
    ));
    assert!(
        has(&missing, "NEB0054", "没有字段「不存在」"),
        "未知字段应告警 NEB0054: {missing:?}"
    );
    let bad_ty = warnings(&format!(
        "\n[函数]主\n{block}a.键3+:{{\"x\":1}}\n"
    ));
    assert!(
        has(&bad_ty, "NEB0051", "字段「键3」"),
        "数组元素类型不符应告警: {bad_ty:?}"
    );
}

/// `@[文本]` 数组类型变量传给文本参数报 NEB0051；传给数组参数不误报。
#[test]
fn at_array_type_is_checked() {
    let bad = warnings(
        "\n[函数]存 值=文本\n%值%\n\n[函数]主\n列=@[文本]:[\"x\"]\n$存 %列%$\n",
    );
    assert!(
        has(&bad, "NEB0051", "参数「值」") && has(&bad, "NEB0051", "变量「列」"),
        "`@[文本]` 变量传给文本参数应告警: {bad:?}"
    );
    let ok = warnings(
        "\n[函数]存 值=@[文本]\n%值%\n\n[函数]主\n列=@[文本]:[\"x\"]\n$存 %列%$\n",
    );
    assert!(
        !has(&ok, "NEB0051", "参数「值」"),
        "`@[文本]` 传给同类型参数不应告警: {ok:?}"
    );
}

/// T2 迁移审计：只报告严格档下会失败的隐式转换点，宽松档默认行为不变。
#[test]
fn strict_audit_reports_implicit_conversion_sites() {
    nebula::init();
    let lit = nebula::toolkit::precompile::typecheck::audit_strict_text(
        "t.n",
        "\n[f]main\nlet x=数值:42\n",
    );
    assert!(
        lit.iter().any(|w| w.code == "NEB0051" && w.text.contains("变量「x」")),
        "字面量文本转数值应列入审计: {lit:?}"
    );
    let real = nebula::toolkit::precompile::typecheck::audit_strict_text(
        "t.n",
        "\n[f]main\nj:{\"n\":4}\nlet x=数值:$JSON解析 %j% n$\n",
    );
    assert!(
        !real.iter().any(|w| w.code == "NEB0051" && w.text.contains("变量「x」")),
        "真实数值来源不应列入审计: {real:?}"
    );
    let untyped = nebula::toolkit::precompile::typecheck::audit_strict_text(
        "t.n",
        "\n[f]main\nx:1\n%x%\n",
    );
    assert!(untyped.is_empty(), "未标注代码无严格档诊断: {untyped:?}");
}
