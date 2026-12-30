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
    let src = "[f]main\n如果:%开关%\n 数据:@{\n 名字:甲\n }\n结尾\n";
    let want = "\
[f]main
如果:%开关%
    数据:@{
        名字:甲
    }
结尾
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

/// 头部脚本里的 `'''` 文本块正文原样保留；被文本块隔断的对象调用不再续缩进。
#[test]
fn text_block_keeps_body_and_breaks_object_scope() {
    let src = "\
H:$创建窗口 主页$
$H.设置背景 深色$
样式:'''
.a {
  color: red;
}
'''
$H.设置样式 %样式%$
";
    let want = "\
H:$创建窗口 主页$
    $H.设置背景 深色$
样式:'''
.a {
  color: red;
}
'''
$H.设置样式 %样式%$
";
    assert_eq!(format_dic(src), want);
    assert_eq!(format_dic(want), want);
}

/// 单独成段的文本块（段首行即块头）正文与闭合行都原样保留。
#[test]
fn text_block_region_head_keeps_body() {
    let src = "[f]main\na:1\n\n块:'''\n  原样\n    再缩进\n'''\n尾部\n";
    assert_eq!(format_dic(src), src);
    let quoted = "[f]main\na:1\n\n块:\"\"\"\n  原样\n\"\"\"\n尾部\n";
    assert_eq!(format_dic(quoted), quoted);
}

/// 内联块里的文本框中的 `<?n` / `?>` 不被当作块结束标记。
#[test]
fn web_dic_inline_text_box_keeps_markers() {
    let src = "<div>\n<?n\n文本:'''\n<?n 与 ?>\n'''\n输出：%文本%\n?>\n</div>\n";
    let want = "<div>\n    <?n\n        文本:'''\n        <?n 与 ?>\n        '''\n        输出：%文本%\n    ?>\n</div>\n";
    let out = nebula::toolkit::format::format_web_dic(src);
    assert_eq!(out, want, "文本框里的标记不应提前结束内联块");
}

/// `创建布局` 与 `创建行布局` 句柄后的调用按对象层级缩进。
#[test]
fn span_wrapper_handle_indents_children() {
    let src = "[f]main\n标题:$H.创建行布局$\n$标题.设置标题 标题$\n$标题.设置动画 渐变 0.1$\n$H.获取$\n";
    let want = "[f]main\n标题:$H.创建行布局$\n    $标题.设置标题 标题$\n    $标题.设置动画 渐变 0.1$\n$H.获取$\n";
    assert_eq!(format_dic(src), want);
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
