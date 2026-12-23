//! `@名称` 引用的诊断：库内找不到时必须告警（运行期作右值时按空对象起步，其他位置原样输出成文本）。
//!
//! 名字按「整库」收集，所以 `@错误` 这种声明在同库 `数据结构` 子包里的写法不能误报；
//! 库根解析不出来时直接跳过，避免在无法判断的场景下乱报。

use std::fs;

use nebula::lang::parser::build_dic;

fn lines_of(src: &str) -> Vec<String> {
    src.lines().map(|s| s.to_string()).collect()
}

fn ref_warnings(dic_path: &str, src: &str) -> Vec<i64> {
    let bv = build_dic(dic_path, &lines_of(src));
    bv.warnings
        .iter()
        .filter(|w| w.code == nebula::lang::diagnostic::code::UNKNOWN_STRUCT_REF)
        .map(|w| w.line)
        .collect()
}

/// `layout` 的目录是进程级全局量，两个用例必须串行，所以放在同一个测试里。
#[test]
fn struct_ref_diagnostics() {
    let tmp = std::env::temp_dir().join(format!("nebula-struct-ref-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    let lib = tmp.join("pkg").join("demo");
    fs::create_dir_all(lib.join("数据结构")).unwrap();
    fs::write(lib.join("main.n"), "[f]main\nok\n").unwrap();
    // 同库兄弟子包里声明的结构体：主文件里 `@共用` 必须算已知。
    fs::write(lib.join("数据结构").join("main.n"), "\n[JSON]共用\n值=?\n").unwrap();
    nebula::base::paths::set_program_dir(&tmp.to_string_lossy());

    // 声明在同库 数据结构 里 → 不报；本库没有 → 报。
    let src = "\n[函数]拿到\nlet _有:@共用 \"a\"\n%_有%\n\n[函数]拿不到\nlet _无:@没有这个 \"a\"\n%_无%\n";
    let hits = ref_warnings("pkg/demo/main.n", src);
    assert_eq!(hits, vec![7], "只应告警第 7 行的 @没有这个：{hits:?}");

    // 库根解析不出来（不在 <程序目录>/pkg 下）时不检查：无法区分漏写与跨库引用。
    let outside = ref_warnings("somewhere/main.n", "\n[函数]f\nlet _x:@随便 \"a\"\n%_x%\n");
    assert!(outside.is_empty(), "库根未知时不应告警：{outside:?}");

    // `@` 不在值位置（`%函数@路由%`、广播调用）与 JSON 字段类型声明 `键:=@结构` 都不算引用。
    let neg = "\n[JSON]甲\n值:@别的结构\n\n[函数]有声明\n定:%函数@路由处理%\nlet _体:@甲 \"a\"\n%_体%\n广播 $服务器启动 数据$\n";
    let neg_hits = ref_warnings("pkg/demo/main.n", neg);
    assert!(neg_hits.is_empty(), "这些写法都不应告警：{neg_hits:?}");

    let _ = fs::remove_dir_all(&tmp);
}
