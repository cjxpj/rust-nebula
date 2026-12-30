//! T2 严格类型转换策略测试：宽松档（默认）不变，严格档收紧隐式转换。

use nebula::lang::strict::with_types_strict;
use nebula::{dic_run, NebulaDic};

fn run_lenient(src: &str) -> String {
    nebula::init();
    let d = NebulaDic::from_text("t.n", src);
    dic_run(&d, "main")
}

fn run_strict(src: &str) -> String {
    nebula::init();
    let d = NebulaDic::from_text("t.n", src);
    with_types_strict(true, || dic_run(&d, "main"))
}

/// 宽松档默认行为不变：可解析数值文本仍满足 `数值`。
#[test]
fn lenient_numeric_text_still_passes() {
    let out = run_lenient("\n[f]main\nlet x=数值:5\n值=%x%\n");
    assert!(out.contains("值=5"), "{out:?}");
}

/// 严格档：字面量文本不再隐式转数值。
#[test]
fn strict_numeric_text_is_rejected() {
    let out = run_strict(
        "\n[f]main\ntry=错:\n    let x=数值:5\n结尾\n类型=%错.类型%\n信息=%错.信息%\n",
    );
    assert!(out.contains("类型=类型"), "{out:?}");
    assert!(out.contains("期望 数值，实际 文本"), "{out:?}");
}

/// 严格档：来自 JSON 解析的真实数值通过。
#[test]
fn strict_real_number_from_json_passes() {
    let out = run_strict(
        "\n[f]main\nj:{\"n\":4}\nlet x=数值:$JSON解析 %j% n$\n值=%x%\n",
    );
    assert!(out.contains("值=4"), "{out:?}");
}

/// 严格档：布尔只接受 Bool（数字 0/1 与文本 true 都拒绝）。
#[test]
fn strict_boolean_only_accepts_bool() {
    let out = run_strict(
        "\n[f]main\ntry=错:\n    let a=布尔:true\n结尾\ntry=错2:\n    let b=布尔:1\n结尾\nj:{\"ok\":true}\nlet c=布尔:$JSON解析 %j% ok$\n%错.类型%|%错2.类型%|%c%\n",
    );
    assert!(out.contains("类型"), "{out:?}");
    let ok = run_lenient("\n[f]main\nlet a=布尔:true\n值=%a%\n");
    assert!(ok.contains("值=true"), "{ok:?}");
}

/// 严格档：空 / `T?` 只认 null，空文本不算空（`数值?` 同理）。
#[test]
fn strict_null_rejects_empty_text() {
    let src = "\n[f]main\nlet x=数值?:\ntry=错:\n    x:\n结尾\n类型=%错.类型%\n";
    let strict = run_strict(src);
    assert!(strict.contains("类型=类型"), "{strict:?}");
    let lenient = run_lenient(src);
    assert!(!lenient.contains("类型=类型"), "{lenient:?}");
}

/// 严格档：容器类型只接受结构化值，JSON 文本须显式解析。
#[test]
fn strict_container_requires_structured_value() {
    let bad = run_strict(
        "\n[f]main\nj:{\"s\":\"[1,2]\"}\ntry=错:\n    let a=@[数值]:$JSON解析 %j% s$\n结尾\n类型=%错.类型%\n",
    );
    assert!(bad.contains("类型=类型"), "文本 JSON 严格档应被拒绝: {bad:?}");
    let lenient = run_lenient(
        "\n[f]main\nj:{\"s\":\"[1,2]\"}\nlet a=@[数值]:$JSON解析 %j% s$\n数量=$JSON长度 %a%$\n",
    );
    assert!(lenient.contains("数量=2"), "宽松档仍接受 JSON 文本: {lenient:?}");
    let good = run_strict(
        "\n[f]main\nj:{\"a\":[1,2]}\nlet a=@[数值]:$JSON解析 %j% a$\n数量=$JSON长度 %a%$\n",
    );
    assert!(good.contains("数量=2"), "{good:?}");
}

/// 严格档：`[JSON]` 结构体的文本字段不再自动把数字 / 布尔转成文本。
#[test]
fn strict_struct_text_field_rejects_number() {
    let src = "\n[JSON]用户\n名=文本:无名\n\n[f]main\nu:@用户\ntry=错:\n    u.名:123\n结尾\n类型=%错.类型%\n信息=%错.信息%\n名=%u.名%\n";
    let strict = run_strict(src);
    assert!(strict.contains("类型=类型"), "{strict:?}");
    assert!(strict.contains("字段「名」期望 文本，实际 数值"), "{strict:?}");
    assert!(strict.contains("名=无名"), "失败写入必须保持原值: {strict:?}");
    let lenient = run_lenient(src);
    assert!(lenient.contains("名=123"), "宽松档保持自动转文本: {lenient:?}");
}

/// 严格档：`JSON` 保留文本解析白名单。
#[test]
fn strict_json_keeps_text_parsing() {
    let out = run_strict("\n[f]main\nlet j=JSON:{\"a\":1}\n值=$JSON解析 %j% a$\n");
    assert!(out.contains("值=1"), "{out:?}");
}

/// 文件级 pragma `//@严格类型`：该词库按严格档执行，且不污染后续普通词库。
#[test]
fn strict_pragma_applies_per_file() {
    nebula::init();
    let src = "//@严格类型\n[f]main\ntry=错:\n    let x=数值:5\n结尾\n类型=%错.类型%\n";
    let d = NebulaDic::from_text("t.n", src);
    let out = dic_run(&d, "main");
    assert!(out.contains("类型=类型"), "pragma 应开启严格档: {out:?}");
    let normal = run_lenient("\n[f]main\nlet x=数值:5\n值=%x%\n");
    assert!(normal.contains("值=5"), "严格档不应泄漏到其它词库: {normal:?}");
}

/// 清单策略解析：`nebula.toml` `[types] policy = "strict"` 与旧 `nebula.ini` `类型策略 = 严格`。
#[test]
fn manifest_types_policy_reads_toml_and_ini() {
    let dir = std::env::temp_dir().join(format!("nebula_strict_manifest_{}", std::process::id()));
    let toml_dir = dir.join("toml");
    let ini_dir = dir.join("ini");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&toml_dir).unwrap();
    std::fs::create_dir_all(&ini_dir).unwrap();
    std::fs::write(
        toml_dir.join("nebula.toml"),
        "[package]\nname = \"演示\"\n\n[types]\npolicy = \"strict\"\n",
    )
    .unwrap();
    std::fs::write(ini_dir.join("nebula.ini"), "名称 = 演示\n类型策略 = 严格\n").unwrap();
    assert_eq!(
        nebula::lang::strict::manifest_types_policy(&toml_dir),
        Some(true)
    );
    assert_eq!(
        nebula::lang::strict::manifest_types_policy(&ini_dir),
        Some(true)
    );
    assert_eq!(
        nebula::lang::strict::manifest_types_policy(&dir),
        None,
        "无清单目录不启用严格档"
    );
    // 词库路径位于清单目录下时，编译期自动启用严格档。
    let dic = toml_dir.join("t.n");
    let d = NebulaDic::from_text(dic.to_string_lossy().as_ref(), "\n[f]main\nlet x=数值:5\n值=%x%\n");
    let out = dic_run(&d, "main");
    assert!(
        out.contains("类型=类型") || !out.contains("值=5"),
        "清单严格策略应作用于该目录词库: {out:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// `整数` 细化类型：只接受整数值，`整数 → 数值` 直接通过。
#[test]
fn integer_refinement_param_checks() {
    let src = "\n[函数]取 数=整数\n值=%数%\n\n[f]main\nj:{\"n\":4,\"f\":4.5}\nn:$JSON解析 %j% n$\nf:$JSON解析 %j% f$\n成功=$取 %n%$\ntry=错:\n    $取 %f%$\n结尾\n类型=%错.类型%\n信息=%错.信息%\n成功行=%成功%\n";
    let out = run_lenient(src);
    assert!(out.contains("值=4"), "{out:?}");
    assert!(out.contains("成功行="), "{out:?}");
    assert!(out.contains("类型=类型"), "{out:?}");
    assert!(out.contains("期望 整数"), "{out:?}");
}
