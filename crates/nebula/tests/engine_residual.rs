use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use nebula::{dic_run, init, NebulaDic};

/// 生成唯一临时目录，避免并行测试互相干扰。
fn temp_dir(tag: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!("nebula_test_{}_{}_{}", tag, std::process::id(), n));
    let _ = fs::create_dir_all(&d);
    d
}

/// 写出子词库文件，返回可在词库源码中使用的路径（正斜杠）。
fn write_child(dir: &Path, name: &str, body: &str) -> String {
    let p = dir.join(name);
    fs::write(&p, body).unwrap();
    p.to_string_lossy().replace('\\', "/")
}

/// 把正文行拼成词库并执行 main。
fn run_body(body: &[&str]) -> String {
    let mut src = String::from("\n[f]main\n");
    for line in body {
        src.push_str(line);
        src.push('\n');
    }
    let d = NebulaDic::from_text("t.n", &src);
    dic_run(&d, "main")
}

/// #: 单行：新线程执行，不阻塞调用方、不回写调用方变量表（结果只写子词库 # 并打印）。
#[test]
fn async_hash_line_is_fire_and_forget() {
    init();
    assert_eq!(run_body(&["#:A:1", "尾"]), "尾");
    assert_eq!(run_body(&["#:A:1", "A=%A%"]), "A=%A%");
}

/// #:>>> 框：异步变体，父词库输出不含块内容。
#[test]
fn async_val_chain_block_is_fire_and_forget() {
    init();
    assert_eq!(run_body(&["#:>>>", "A:1", "<<<", "尾"]), "尾");
}

/// 函数框异步调用（#:$变量$）：父词库不等待、不共享局部变量。
#[test]
fn async_exec_func_block_is_fire_and_forget() {
    init();
    assert_eq!(
        run_body(&["函数框:[函数]", "let r:1", "结尾", "#:$函数框$", "尾部"]),
        "尾部"
    );
}

const CHILD_VAR: &str = "\n[f]main\n子库看到 %问候%\n";

/// 独立：子词库使用全新局部变量表，看不到调用方变量（%问候% 保持字面量）。
#[test]
fn exec_dic_file_independent_mode() {
    init();
    let dir = temp_dir("indep");
    let child = write_child(&dir, "child.n", CHILD_VAR);
    let src = format!("问候:你好\n\n[f]main\n$执行词库文件 {} main 独立$\n", child);
    let d = NebulaDic::from_text("caller.n", &src);
    assert_eq!(dic_run(&d, "main"), "子库看到 %问候%");
}

/// 继承：子词库局部变量表为调用方 P 的快照，能看到调用方变量。
#[test]
fn exec_dic_file_inherit_mode() {
    init();
    let dir = temp_dir("inherit");
    let child = write_child(&dir, "child.n", CHILD_VAR);
    let src = format!("问候:你好\n\n[f]main\n$执行词库文件 {} main 继承$\n", child);
    let d = NebulaDic::from_text("caller.n", &src);
    assert_eq!(dic_run(&d, "main"), "子库看到 你好");
}

/// 继承函数：子词库继承调用方函数词条（尽管局部变量表仍为全新）。
#[test]
fn exec_dic_file_inherit_func_mode() {
    init();
    let dir = temp_dir("inherfunc");
    let child = write_child(&dir, "child.n", "\n[f]main\n$我的问候$\n");
    let src = format!(
        "\n[f]main\n$执行词库文件 {} main 继承函数$\n\n[函数]我的问候\n你好呀\n",
        child
    );
    let d = NebulaDic::from_text("caller.n", &src);
    assert_eq!(dic_run(&d, "main"), "你好呀");
}

/// 执行器并入子词库的调用方函数只供代码调用：不能被子词库的触发词命中执行
/// （否则机器人聊天里发“状态”这类文本会跑到库内同名私有函数）。
#[test]
fn exec_dic_file_inherited_func_not_triggerable_by_text() {
    init();
    let dir = temp_dir("inherit_trigger");
    let child = write_child(&dir, "child.n", "\n[函数]子函数\n子库自己的\n");
    let src = format!(
        "\n[函数]状态\n面板状态JSON\n\n[f]main\n$执行词库文件 {} 状态 继承$\n",
        child
    );
    let d = NebulaDic::from_text("caller.n", &src);
    assert_eq!(dic_run(&d, "main").trim(), "");

    // 机器人库用的是 `独立` 模式（父函数同样并入），消息文本也不能命中调用方函数。
    let src_indep = format!(
        "\n[函数]状态\n面板状态JSON\n\n[f]main\n$执行词库文件 {} 状态 独立$\n",
        child
    );
    let d_indep = NebulaDic::from_text("caller_indep.n", &src_indep);
    assert_eq!(dic_run(&d_indep, "main").trim(), "");

    // 子词库自身的同名全局函数仍可按触发词执行。
    let own_child = write_child(&dir, "own_trigger.n", "\n[函数]状态\n子库状态\n");
    let src_own = format!(
        "\n[函数]状态\n面板状态JSON\n\n[f]main\n$执行词库文件 {} 状态 继承$\n",
        own_child
    );
    let d_own = NebulaDic::from_text("caller_own.n", &src_own);
    assert_eq!(dic_run(&d_own, "main").trim(), "子库状态");

    // 子词库代码里仍可调用继承来的调用方函数。
    let child_call = write_child(&dir, "call.n", "\n[f]main\n$状态$\n");
    let src_call = format!(
        "\n[函数]状态\n面板状态JSON\n\n[f]main\n$执行词库文件 {} main 继承$\n",
        child_call
    );
    let d_call = NebulaDic::from_text("caller_call.n", &src_call);
    assert_eq!(dic_run(&d_call, "main").trim(), "面板状态JSON");
}

/// 互通：子词库与调用方共享同一局部变量表 P，子词库写回的变量调用方可读。
#[test]
fn exec_dic_file_shared_mode() {
    init();
    let dir = temp_dir("shared");
    let child = write_child(&dir, "child.n", "\n[f]main\nX:来自子库\n");
    let src = format!("\n[f]main\n$执行词库文件 {} main 互通$\n读回 %X%\n", child);
    let d = NebulaDic::from_text("caller.n", &src);
    assert_eq!(dic_run(&d, "main"), "读回 来自子库");
}

/// 内部模式：按 [内部]触发词 执行子词库（普通触发词不参与）。
#[test]
fn exec_dic_file_internal_mode() {
    init();
    let dir = temp_dir("internal");
    let child = write_child(
        &dir,
        "child.n",
        "\n[内部]戳一戳\n内部命中\n\n戳一戳\n普通命中\n",
    );
    let src = format!("\n[f]main\n$执行词库文件 {} 戳一戳 内部$\n", child);
    let d = NebulaDic::from_text("caller.n", &src);
    assert_eq!(dic_run(&d, "main"), "内部命中");
}

/// 子词库的类不能被父词库同名类覆盖：调用方与子库都有 `文档问答` 时用子库的方法。
#[test]
fn exec_dic_file_prefers_child_class_over_parent() {
    init();
    let dir = temp_dir("child_class");
    let child = write_child(
        &dir,
        "doc-qa.n",
        "\n[f]main\n助手:new $文档问答 子$\n结果:$助手.处理$\n%结果%\n\n[函数:文档问答]new 问题\n文档问答.问题:$去除左右 %参数1%$\n\n[函数:文档问答]处理\n子类%文档问答.问题%\n",
    );
    let src = format!(
        "\n[f]main\n$执行词库文件 {} main 独立$\n\n[函数:文档问答]new 问题\n文档问答.问题:%参数1%\n",
        child
    );
    let d = NebulaDic::from_text("caller.n", &src);
    assert_eq!(dic_run(&d, "main"), "子类子");
}

/// 第 4 参数「真实路径」：内容取自该文件（虚拟路径只作执行上下文），供宿主下发的外部词库。
#[test]
fn exec_dic_file_real_path_content_source() {
    init();
    let dir = temp_dir("realpath");
    let real = write_child(&dir, "云词库.n", "\n[f]main\n来自真实文件\n");
    let virtual_path = dir.join("dic").join("云词库.n");
    let src = format!(
        "\n[f]main\n$执行词库文件 {} main 独立 {}$\n",
        virtual_path.to_string_lossy().replace('\\', "/"),
        real
    );
    let d = NebulaDic::from_text("caller.n", &src);
    assert_eq!(dic_run(&d, "main"), "来自真实文件");
}

/// 执行词库（数据形式）：已迁移到自动引入库 lib/词库执行.n，经 创建执行 执行数据文本。
#[test]
fn exec_dic_data_runs_from_variable() {
    init();
    let src = "\n[f]main\n数据:[f]main\\r来自数据\n$执行词库 %数据% main$\n";
    let d = NebulaDic::from_text("caller.n", src);
    assert_eq!(dic_run(&d, "main"), "来自数据");
}

/// 文档示例：结果面对象可分别取输出（结果）与执行后的局部变量（变量）。
#[test]
fn exec_result_example_matches_docs() {
    init();
    let src = "\n[f]main\n数据:[f]main\\r问候:你好\\r%名字%，%问候%\n执行器:$创建执行$\n$执行器.设置变量 名字 张三$\n结:$执行器.执行 %数据% main$\n行1:$结.结果$\n行2:$结.变量 问候$\n%行1%|%行2%\n";
    let d = NebulaDic::from_text("t.n", src);
    assert_eq!(dic_run(&d, "main"), "张三，你好|你好");
}

/// 继承 的变量来源是调用该快捷函数的帧：从函数内调用时继承函数帧变量（而非触发词帧）。
#[test]
fn exec_dic_file_inherit_from_calling_function_frame() {
    init();
    let dir = temp_dir("inherit_callfn");
    let child = write_child(&dir, "child.n", "\n[f]main\n子库看到 %上下文%\n");
    let src = format!(
        "\n[f]main\n$包装 {}$\n\n[函数]包装 参数1\n上下文:来自函数\n$执行词库文件 %参数1% main 继承$\n",
        child
    );
    let d = NebulaDic::from_text("caller.n", &src);
    assert_eq!(dic_run(&d, "main"), "子库看到 来自函数");
}

/// 快捷函数默认不启用执行器沙箱：子词库可以调用内置高危名单里的函数。
#[test]
fn exec_dic_file_defaults_to_no_sandbox() {
    init();
    let dir = temp_dir("sandbox_default");
    let child = write_child(&dir, "child.n", "\n[f]main\n$定时任务列表$\n");
    let src = format!("\n[f]main\n$执行词库文件 {} main 独立$\n", child);
    let d = NebulaDic::from_text("caller.n", &src);
    let out = dic_run(&d, "main");
    assert!(
        !out.contains("沙箱模式下禁止调用函数"),
        "快捷函数不应默认启用沙箱，实际输出={out:?}"
    );
}

/// 缺少必填参数时用 $报错 明确失败（不再静默终止）。
#[test]
fn exec_dic_shortcuts_report_missing_args() {
    init();
    let data = NebulaDic::from_text("t.n", "\n[f]main\n数据:\n$执行词库 %数据%$\n");
    let out = dic_run(&data, "main");
    assert!(out.contains("词库数据不能为空"), "实际输出={out:?}");

    let file = NebulaDic::from_text("t.n", "\n[f]main\n路径:\n$执行词库文件 %路径%$\n");
    let out2 = dic_run(&file, "main");
    assert!(out2.contains("文件路径不能为空"), "实际输出={out2:?}");
}

/// 外部词库 <词库根>：返回宿主下发的外部词库 [{"虚拟","真实"}]。
#[test]
fn builtin_extra_dics_round_trip() {
    init();
    nebula::runtime::state::runtime_bus::set_extra_dics(
        "/acct/机器人",
        vec![
            (
                "/acct/机器人/dic/a.n".to_string(),
                "/public/a.n".to_string(),
            ),
            (
                "/acct/机器人/dic/b.n".to_string(),
                "/public/b.n".to_string(),
            ),
        ],
    );
    let d = NebulaDic::from_text("t.n", "\n[f]main\n$外部词库 /acct/机器人$\n");
    let out = dic_run(&d, "main");
    assert!(
        out.contains("\"虚拟\":\"/acct/机器人/dic/a.n\""),
        "got {out}"
    );
    assert!(out.contains("\"真实\":\"/public/b.n\""), "got {out}");

    let d = NebulaDic::from_text("t.n", "\n[f]main\n$外部词库 /acct/别的$\n");
    assert_eq!(dic_run(&d, "main"), "[]");
    nebula::runtime::state::runtime_bus::set_extra_dics("/acct/机器人", Vec::new());
}

/// 环境变量 <名称> [默认值]：未设置时取默认值。
#[test]
fn builtin_env_var_with_default() {
    init();
    let d = NebulaDic::from_text(
        "t.n",
        "\n[f]main\n$环境变量 NEBULA_TEST_NOT_SET_XYZ 兜底$\n",
    );
    assert_eq!(dic_run(&d, "main"), "兜底");
}

/// 默认相对「当前执行词库所在目录」；裸文件名回退私有目录。
#[test]
fn import_path_resolution_rules() {
    use nebula::runtime::dict::imports::resolve_import_path;
    assert_eq!(
        resolve_import_path("private/a/main.n", "b.n", "private"),
        "private/a/b.n"
    );
    assert_eq!(
        resolve_import_path("private/a/main.n", "sub/c.n", "private"),
        "private/a/sub/c.n"
    );
    assert_eq!(resolve_import_path("t.n", "b.n", "private"), "private/b.n");
    assert_eq!(
        resolve_import_path("private/a/main.n", "@/b.n", "private"),
        "private/a/@/b.n"
    );
}

/// 资源词库仍可登记与查询；单文件 `$引入` 已移除，不再回退资源词库。
#[test]
fn resource_dic_single_file_import_is_rejected() {
    init();
    use nebula::runtime::dict::imports::{register_resource_dic, resource_dic};

    let dir = temp_dir("respriority");
    nebula::base::paths::set_app_dir(&dir.to_string_lossy());

    register_resource_dic("GreetLib.n", "\n[公开函数]问好\n来自资源词库\n");
    assert!(resource_dic("GreetLib").is_some(), "缺省 .n 后缀应可命中");
    assert!(resource_dic("GreetLib.n").is_some());
    assert!(resource_dic("NoSuchLib").is_none());

    let d = NebulaDic::from_text("t.n", "*:$引入 GreetLib.n$\n\n[f]main\n$问好$\n");
    assert!(
        d.data
            .warnings
            .iter()
            .any(|w| w.level == "error" && w.text.contains("库不存在")),
        "{:?}",
        d.data
            .warnings
            .iter()
            .map(|w| (&w.code, &w.text))
            .collect::<Vec<_>>()
    );
}

/// 隐式声明与 let 在词库顶层都能被后续行读取。
#[test]
fn decl_let_and_implicit_top_level() {
    init();
    assert_eq!(run_body(&["let a:1", "%a%"]), "1");
    assert_eq!(run_body(&["a:1", "%a%"]), "1");
}

/// 旧 `var` 声明关键字已移除：按普通文本行输出，不再声明变量。
#[test]
fn var_decl_syntax_is_plain_text() {
    init();
    assert_eq!(run_body(&["var a:1", "%a%"]), "var a:1%a%");
    assert_eq!(run_body(&["n:1", "let AT%n%:x", "%AT1%"]), "x");
}

/// const：声明即锁定，之后同名赋值不再生效。
#[test]
fn decl_const_locks_against_reassignment() {
    init();
    assert_eq!(run_body(&["const c:1", "c:2", "%c%"]), "1");
}

/// `如果:` 块内 let 只在块内可见。
#[test]
fn let_in_if_block_does_not_leak() {
    init();
    let src = "\n[f]main\n如果:\n    let a:1\n    块内 %a%\n结尾\n块外 %a%\n";
    let d = NebulaDic::from_text("t.n", src);
    assert_eq!(dic_run(&d, "main"), "块内 1块外 %a%");
}

/// 循环体内 let 每轮结束即释放，循环外不可见。
#[test]
fn let_in_loop_body_does_not_leak() {
    init();
    let src = "\n[f]main\n循环:i=1~3\n    let t:%i%\n    %t%\n结尾\n外 %t%\n";
    let d = NebulaDic::from_text("t.n", src);
    assert_eq!(dic_run(&d, "main"), "12外 %t%");
}

/// 块内 let 遮蔽外层同名变量，退出块后恢复外层值。
#[test]
fn let_in_block_shadows_outer() {
    init();
    let src = "\n[f]main\nlet a:outer\n如果:\n    let a:inner\n    %a%\n结尾\n%a%\n";
    let d = NebulaDic::from_text("t.n", src);
    assert_eq!(dic_run(&d, "main"), "innerouter");
}

/// 嵌套块：内层块必须能看到外层块的 let。
#[test]
fn nested_block_reads_outer_let() {
    init();
    let src = "\n[f]main\n如果:\n    let a:外层\n    如果:\n        let b:内层\n        %a%%b%\n    结尾\n结尾\n";
    let d = NebulaDic::from_text("t.n", src);
    assert_eq!(dic_run(&d, "main"), "外层内层");
}

/// 嵌套块：内层块赋值应写回外层块已声明的变量，而不是另建变量。
#[test]
fn nested_block_assigns_outer_let() {
    init();
    let src =
        "\n[f]main\n如果:\n    let a:原值\n    如果:\n        let b:1\n        a:改后\n    结尾\n    %a%\n结尾\n";
    let d = NebulaDic::from_text("t.n", src);
    assert_eq!(dic_run(&d, "main"), "改后");
}

/// 函数帧隔离：函数看不到调用方的局部（let）变量。
#[test]
fn function_frame_ignores_caller_locals() {
    init();
    let src = "\n[函数]看\n%x%\n\n[f]main\n如果:\n    let x:调用方\n    $看$\n结尾\n";
    let d = NebulaDic::from_text("t.n", src);
    assert_eq!(dic_run(&d, "main"), "%x%");
}

/// 函数内 let 不泄漏到调用方，函数返回即失效。
#[test]
fn function_let_is_local() {
    init();
    let src = "\n[函数]局部写\nlet y:1\n%y%\n\n[f]main\n$局部写$\n%y%\n";
    let d = NebulaDic::from_text("t.n", src);
    assert_eq!(dic_run(&d, "main"), "1%y%");
}

/// 函数内隐式赋值同样是局部变量，调用方读不到。
#[test]
fn function_implicit_is_local() {
    init();
    let src = "\n[函数]隐式写\nr:1\n%r%\n\n[f]main\n$隐式写$\n%r%\n";
    let d = NebulaDic::from_text("t.n", src);
    assert_eq!(dic_run(&d, "main"), "1%r%");
}

/// 函数内隐式赋值可更新词库顶层（实例根）已定义的包级变量。
#[test]
fn function_writes_root_package_var() {
    init();
    let src = "\n[f]初始化\n计数:0\n\n[函数]加\n计数+:1\n\n[f]main\n$加$\n%计数%\n";
    let d = NebulaDic::from_text("t.n", src);
    assert_eq!(dic_run(&d, "main"), "1");
}

/// `[JSON]` 结构体常量不可被裸名赋值覆盖：函数 / 顶层写入都落当前执行帧。
#[test]
fn implicit_assign_does_not_overwrite_json_const() {
    init();
    let src = "\n[JSON]甲\n名:原\n\n[函数]改\n甲:改后\n\n[函数]查看\n%甲%\n\n[函数]中间\n$查看$\n\n[f]main\n甲:改后\n$改$\n$中间$\n";
    let d = NebulaDic::from_text("t.n", src);
    assert_eq!(dic_run(&d, "main"), r#"{"名":"原"}"#);
}

/// 函数不读调用方执行帧的局部实例：main 里复制出来改过的常量副本不会漏给别的函数。
#[test]
fn function_ignores_caller_frame_json_instance() {
    init();
    let src = "\n[JSON]甲\n名:原\n\n[函数]查看\n%甲%\n\n[f]main\n甲:@甲\n甲.名:改后\n$查看$\n";
    let d = NebulaDic::from_text("t.n", src);
    assert_eq!(dic_run(&d, "main"), r#"{"名":"原"}"#);
}

/// 函数内旧 `var` 写法按普通文本行输出。
#[test]
fn var_in_function_is_plain_text() {
    init();
    let src = "\n[函数]局部写\nvar y:2\n\n[f]main\n$局部写$\n%y%\n";
    let d = NebulaDic::from_text("t.n", src);
    assert_eq!(dic_run(&d, "main"), "var y:2%y%");
}

/// 键:{ … } 存真实结构：不带引号的 %名% 按类型注入，带引号的 "%名%" 专门注入字符串。
#[test]
fn json_box_stores_real_structure_with_both_placeholder_styles() {
    init();
    let src = "[f]main\nn:2\n名:张三\n列:[\n1,\n2\n]\n盒:{\n\"裸\": %n%,\n\"引号\": \"%n%\",\n\"文字\": \"s%n%\",\n\"姓\": \"%名%\",\n\"嵌套\": {\"列表\": [1, 2]},\n\"裸列\": %列%,\n\"引号列\": \"%列%\"\n}\n裸=%盒.裸%\n引号=%盒.引号%\n文字=%盒.文字%\n姓=%盒.姓%\n嵌套=%盒.嵌套.列表.1%\n裸值:$JSON解析 %盒% 裸$\n引值:$JSON解析 %盒% 引号$\n文值:$JSON解析 %盒% 文字$\n列值:$JSON解析 %盒% 裸列$\n列文:$JSON解析 %盒% 引号列$\n类型=%TYPE@裸值%/%TYPE@引值%/%TYPE@文值%/%TYPE@列值%/%TYPE@列文%\n";
    let d = NebulaDic::from_text("t.n", src);
    assert_eq!(
        dic_run(&d, "main"),
        "裸=2引号=2文字=2姓=张三嵌套=2类型=number/string/string/[]interface {}/string",
        "不带引号按类型注入，带引号只注入字符串"
    );
}

/// 根为数组的原样 JSON 框同样是真实 List，%名.下标% 可按路径读取。
#[test]
fn json_box_array_root_reads_by_index() {
    init();
    let src = "[f]main\n列:[\n1,\n2,\n3\n]\n一=%列.0%\n三=%列.2%\n";
    let d = NebulaDic::from_text("t.n", src);
    assert_eq!(dic_run(&d, "main"), "一=1三=3");
}

/// 非 JSON 值（类实例）也能存进原样 JSON 框，并由 $JSON解析$ 原样取回调用。
#[test]
fn json_box_keeps_class_instance() {
    init();
    let src = "\n[函数:问候]说\n对象还在\n\n[f]main\nc:new $问候$\n盒:{\n\"对象\": %c%\n}\n取:$JSON解析 %盒% 对象$\n$取.说$\n";
    let d = NebulaDic::from_text("t.n", src);
    assert_eq!(dic_run(&d, "main"), "对象还在");
}

/// 事件.监听 传函数值（%函数@名%）时，触发会注入接口数据并返回监听结果。
#[test]
fn event_listen_accepts_function_value() {
    init();
    let src = "\n[函数]状态\n数:%接口数据%\n{\"status\":\"ok\",\"n\":%数.n%}\n\n[f]main\nE:new $事件$\n$E.监听 回归_函数值事件 %函数@状态%$\n发:$E.发送 回归_函数值事件 {\"n\":7}$\n$E.取消 回归_函数值事件$\n%发%\n";
    let d = NebulaDic::from_text("t.n", src);
    assert_eq!(
        dic_run(&d, "main").trim(),
        "{\"status\":\"ok\",\"n\":7}"
    );
}
