//! 结构块（`@…{` / `@…[` / `键:{`）的格式化缩进。
//!
//! 结构块的层级不靠源码缩进表达——展开器只按块头与闭合行配对，
//! 所以格式化必须自己算出层级：块体比块头深一层，闭合行回到块头层级。

use nebula::toolkit::format::format_dic;

/// 未缩进的多层结构块：格式化按块结构补齐层级。
#[test]
fn nested_struct_blocks_are_indented() {
    let src = "[函数]建\n数据:@{\n名字:甲\n子:@{\n值:1\n}\n列表:@[\n甲\n乙\n]\n}\n";
    let want = "\
[函数]建
数据:@{
    名字:甲
    子:@{
        值:1
    }
    列表:@[
        甲
        乙
    ]
}
";
    assert_eq!(format_dic(src), want);
}

/// 结构块嵌在缩进块里：块头的层级来自源码缩进，块体再深一层。
#[test]
fn struct_block_inside_indent_block() {
    let src = "[f]main\n如果:%开关%\n 数据:@{\n 名字:甲\n }\n结束\n";
    let want = "\
[f]main
如果:%开关%
    数据:@{
        名字:甲
    }
结束
";
    assert_eq!(format_dic(src), want);
}

/// `键:{` 内联 JSON 块同样按结构缩进。
#[test]
fn inline_json_block_is_indented() {
    let src = "[f]main\n出:@{\n内:{\na:1\nb:2\n}\n}\n";
    let want = "\
[f]main
出:@{
    内:{
        a:1
        b:2
    }
}
";
    assert_eq!(format_dic(src), want);
}

/// 块内空行属于块内，不能把词条切成两段（切成两段会让后半段丢掉缩进）。
#[test]
fn blank_line_inside_struct_block_is_kept() {
    let src = "[f]main\n数据:@{\n甲:1\n\n乙:2\n}\n输出:1\n";
    let want = "\
[f]main
数据:@{
    甲:1

    乙:2
}
输出:1
";
    assert_eq!(format_dic(src), want);
}

/// 单行写法不是块头：`@{}` / `@{"k":1}` / `+:@["a"]` 保持原样。
#[test]
fn single_line_literals_are_not_block_headers() {
    let src = "[f]main\n单:@{\"k\":1}\n空:@{}\n数组:@[\"x\",\"y\"]\n追加+:@[\"x\"]\n输出:1\n";
    assert_eq!(format_dic(src), src, "单行写法不该被当成块头");
}

/// 已经缩进好的源码格式化后不变，且二次格式化仍相同。
#[test]
fn struct_block_formatting_is_idempotent() {
    let src = "[f]main\n数据:@{\n    名字:甲\n    子:@{\n        值:1\n    }\n}\n";
    let once = format_dic(src);
    assert_eq!(once, src, "已缩进源码应保持不变");
    assert_eq!(format_dic(&once), once);
}

/// 网页词库里的 `type="nebula"` 脚本块走同一套规则。
#[test]
fn web_dic_script_block_is_indented() {
    let src = "<div>\n<script type=\"nebula\">\n数据:@{\n名字:甲\n}\n</script>\n</div>\n";
    let out = nebula::toolkit::format::format_web_dic(src);
    assert!(
        out.contains("<script type=\"nebula\">\n        数据:@{\n            名字:甲\n        }\n"),
        "脚本块里的结构块应缩进：{out:?}"
    );
}
