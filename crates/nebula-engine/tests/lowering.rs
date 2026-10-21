//! 编译期 lowering 的验证（无开关，运行时恒定采用最新路径）。
//!
//! 1) **行为锁定**：对每种 lowering/折叠形态断言**精确输出**（golden），回归即失败。
//! 2) **生效性**：确认 `Op::Line` 输出行挂上了分段计划、常量算术在条件/参数里被折叠。
//!
//! `nebula_engine::init()` 与若干运行期全局表为进程级，本文件各用例以互斥锁串行。

use std::sync::Mutex;

use nebula_engine::ast::parse_body;
use nebula_engine::compile::{compile, compile_with, Op};
use nebula_engine::runner::{dic_run, NebulaDic};

static LOCK: Mutex<()> = Mutex::new(());

/// 编译并运行（`main` 触发），返回输出。
/// 本文件用例沿用旧语法（显式 `如果>` 等），统一在头部补 `//@Nebula`。
fn run(src: &str) -> String {
    nebula_engine::init();
    let src = if src
        .lines()
        .any(|l| matches!(l.trim(), "//@Nebula" | "//@Nebula2"))
    {
        src.to_string()
    } else {
        // 指令追加在末尾，避免改变 `$跳行` 等依赖行号的用例。
        format!("{src}\n//@Nebula")
    };
    let d = NebulaDic::from_text("t.n", &src);
    dic_run(&d, "main")
}

/// 断言源码经 `main` 触发的输出（逐字节）。
fn assert_out(src: &str, expected: &str) {
    let out = run(src);
    assert_eq!(out, expected, "输出不符\n源码:\n{}", src);
}

/// 各 lowering / 折叠形态的行为锁定。
#[test]
fn lowering_golden_suite() {
    let _g = LOCK.lock().unwrap();

    // 模板：头部变量 + 输出行
    assert_out("问候:你好\n\n[f]main\n输出：%问候%\n", "输出：你好");
    // 模板：字面量 + 未定义变量 + 字面量（未定义原样保留）
    assert_out("\n[f]main\na%i%b\n", "a%i%b");
    // 纯输出行
    assert_out("\n[f]main\n纯文本\n", "纯文本");
    // 循环计数 + 行内 %i%
    assert_out("\n[f]main\n循环>i=3\n第%i%次,\n<循环\n", "第1次,第2次,第3次,");
    // 循环：变量与字面量混合
    assert_out(
        "\n[f]main\n循环>i=4\n内前=%i%\n<循环\n",
        "内前=1内前=2内前=3内前=4",
    );
    // 未定义变量：原样输出 %名%
    assert_out("\n[f]main\n<%不存在%>\n", "<%不存在%>");
    // 转义变量 %val1%=%，%空格%=空格
    assert_out("\n[f]main\n%val1%%空格%x\n", "% x");
    // JSON 值经 %var% 插值
    assert_out("\n[f]main\nj:{\"a\":1}\n%j%\n", "{\"a\":1}");
    // 条件中的常量算术折叠
    assert_out("\n[f]main\n如果>[1+2*3]==7\n对\n>否则\n错\n<如果\n", "对");
    // 条件：常量算术 + 变量比较
    assert_out("\n[f]main\nx:1\n如果>%x%<[1+1]\n小\n>否则\n大\n<如果\n", "小");
    // 条件：单个常量算术段整体折叠
    assert_out("\n[f]main\n如果>[1+9-4]==6\n命中\n<如果\n", "命中");
    // 循环次数由常量算术决定
    assert_out("\n[f]main\n循环>i=[2+3]\n%i%-\n<循环\n", "1-2-3-4-5-");
    // 嵌套循环（不同层用不同循环变量名）
    assert_out(
        "\n[f]main\n循环>o=2\nA%o%\n循环>j=2\nB%j%\n<循环\n<循环\n",
        "A1B1B2A2B1B2",
    );
    // 判断循环（while）中的常量算术条件（无输出）
    assert_out("\n[f]main\nn:0\n判断循环>[3-3]==0\nn+:1\n>中断\n<循环\n", "");
    // 函数参数（$...$）：内置函数 `计算`
    assert_out("\n[f]main\n$计算 [1+2] 加 3$\n", "6");
    // 函数参数：局部函数调用
    assert_out(
        "\n[f]main\n$打招呼 [1+2]$\n\n[函数=1]打招呼\n值=%参数1%\n",
        "值=3",
    );
    // 未知函数：原样回显 `$...$`
    assert_out("\n[f]main\n$未注册 [1+2]$\n", "$未注册 [1+2]$");
    // 参数内含空格的 `[...]`：保守不折叠（运行期按参数切分后的原样求值）
    assert_out("\n[f]main\n$计算 [1 + 2] 加 3$\n", "Error");
    // `$...$` 之外的字面 `[1+2]` 保持原样（输出行不参与算术求值）
    assert_out("\n[f]main\n[1+2]\n", "[1+2]");
    // 类对象调用 `$.类名 方法 …$`：参数被求值
    assert_out(
        "\n[成员:演示]值\n空\n\n[函数:演示=1]回显\nE=%参数1%\n\n[f]main\n$.演示 回显 [1+2]$\n",
        "E=3",
    );
    // 实例方法 `$a.方法$`：参数语义与全局函数一致（被求值）
    assert_out(
        "\n[成员:玩家]名字\n无名\n\n[函数:玩家]new\n.名字:%参数1%\n\n[函数:玩家=1]回声\nX=%参数1%\n\n[f]main\na:$new 玩家 张三$\n$a.回声 [1+2]$\n",
        "X=3",
    );
    // `$跳行`：语句为跳转指令，跳过 B 落到 C
    assert_out("\n[f]main\nA\n$跳行 [5+1]$\nB\nC\n", "AC");
}

/// 确认 lower / 折叠确实生效（编译产物层面）。
#[test]
fn lowering_actually_engages() {
    let _g = LOCK.lock().unwrap();
    nebula_engine::init();

    // 输出行 `%i%` 应带上分段计划。
    let owned: Vec<String> = vec![
        "循环>i=3".to_string(),
        "%i%".to_string(),
        "<循环".to_string(),
    ];
    let nums: Vec<i64> = (1..=owned.len() as i64).collect();
    let instrs = compile(&parse_body(&owned, &nums));
    let has_plan = instrs
        .iter()
        .any(|i| i.lower.is_some() || i.body.iter().any(|b| b.lower.is_some()));
    assert!(has_plan, "输出行 %i% 应生成 lowering 计划");

    // 条件 `[1+2*3]==7` 应在编译期折叠为 `7==7`。
    let owned2: Vec<String> = vec![
        "如果>[1+2*3]==7".to_string(),
        "对".to_string(),
        "<如果".to_string(),
    ];
    let nums2: Vec<i64> = (1..=owned2.len() as i64).collect();
    let instrs2 = compile(&parse_body(&owned2, &nums2));
    let cond = instrs2
        .iter()
        .find(|i| i.op == Op::JumpIfFalse)
        .map(|i| i.text.clone())
        .expect("应存在 JumpIfFalse");
    assert_eq!(cond, "7==7", "条件常量算术应被编译期折叠");

    // 内置函数参数 `$计算 [1+2] 加 1$`：参数折叠为 `3`。
    let owned3: Vec<String> = vec!["$计算 [1+2] 加 1$".to_string()];
    let nums3: Vec<i64> = vec![1];
    let instrs3 = compile(&parse_body(&owned3, &nums3));
    assert_eq!(
        instrs3[0].text, "$计算 3 加 1$",
        "内置函数参数的常量算术应被编译期折叠"
    );

    // `!` 捕获错误前缀：仍折叠。
    let owned6: Vec<String> = vec!["$!计算 [1+2] 加 1$".to_string()];
    let nums6: Vec<i64> = vec![1];
    let instrs6 = compile(&parse_body(&owned6, &nums6));
    assert_eq!(instrs6[0].text, "$!计算 3 加 1$", "`!` 前缀不应阻止折叠");

    // 未知函数 `$未注册 [1+2]$`：不折叠，保持原样。
    let owned4: Vec<String> = vec!["$未注册 [1+2]$".to_string()];
    let nums4: Vec<i64> = vec![1];
    let instrs4 = compile(&parse_body(&owned4, &nums4));
    assert_eq!(instrs4[0].text, "$未注册 [1+2]$", "未知函数参数不应被折叠");

    // 本地函数：经 `fold_env` 后参数被折叠。
    let d = NebulaDic::from_text(
        "t.n",
        "\n[f]main\n$打招呼 [1+2]$\n\n[函数=1]打招呼\n值=%参数1%\n",
    );
    let env = d.data.fold_env();
    assert!(env.funcs.contains("打招呼"), "本地函数名应进入可调用集合");
    let owned5: Vec<String> = vec!["$打招呼 [1+2]$".to_string()];
    let nums5: Vec<i64> = vec![1];
    let instrs5 = compile_with(&parse_body(&owned5, &nums5), env.clone());
    assert_eq!(instrs5[0].text, "$打招呼 3$", "本地函数参数应被折叠");

    // 类对象调用 `$.类名 方法 …$`：类 + 方法可解析 ⇒ 折叠。
    let dc = NebulaDic::from_text(
        "c.n",
        "\n[成员:演示]值\n空\n\n[函数:演示=1]回显\nE=%参数1%\n\n[f]main\n$.演示 回显 [1+2]$\n",
    );
    let cenv = dc.data.fold_env();
    assert!(
        cenv.class_methods
            .get("演示")
            .map_or(false, |s| s.contains("回显")),
        "类对象方法名应进入折叠环境"
    );
    let owned7: Vec<String> = vec!["$.演示 回显 [1+2]$".to_string()];
    let nums7: Vec<i64> = vec![1];
    let instrs7 = compile_with(&parse_body(&owned7, &nums7), cenv);
    assert_eq!(instrs7[0].text, "$.演示 回显 3$", "类对象调用参数应被折叠");

    // 实例变量形态 `$a.方法$` / `new` 构造：接收者/方法不可知 ⇒ 不折叠。
    let owned8: Vec<String> = vec!["$new 玩家 [1+2]$".to_string()];
    let nums8: Vec<i64> = vec![1];
    let instrs8 = compile(&parse_body(&owned8, &nums8));
    assert_eq!(
        instrs8[0].text, "$new 玩家 [1+2]$",
        "new 构造参数不应被折叠"
    );
    let owned9: Vec<String> = vec!["$a.回声 [1+2]$".to_string()];
    let nums9: Vec<i64> = vec![1];
    let instrs9 = compile_with(&parse_body(&owned9, &nums9), env.clone());
    assert_eq!(instrs9[0].text, "$a.回声 [1+2]$", "实例方法参数不应被折叠");
}

/// `$跳行`（跳转）不受函数参数 folding 影响：编译期先被识别为 `Op::JumpAbs` 并提前返回，
/// 表达式只做常量折叠（同样不改行号与指令数，故「行号 -> PC」映射不受影响）。
#[test]
fn jump_abs_is_not_func_folded() {
    let _g = LOCK.lock().unwrap();
    nebula_engine::init();

    let owned: Vec<String> = vec!["$跳行 [1+2]$".to_string()];
    let nums: Vec<i64> = vec![1];
    let instrs = compile(&parse_body(&owned, &nums));
    assert_eq!(instrs[0].op, Op::JumpAbs, "`$跳行` 应编译为跳转指令");
    assert_eq!(instrs[0].expr, "3", "`$跳行` 表达式应被常量折叠");
}
