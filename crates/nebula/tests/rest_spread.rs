use nebula::{dic_run, NebulaDic};

fn run(src: &str) -> String {
    nebula::init();
    let d = NebulaDic::from_text("rest_spread.n", src);
    dic_run(&d, "main")
}

/// `[函数]名 首 ...余`：其余实参收进参数组 `%余%`，展示成 `(A, B)`。
#[test]
fn named_rest_collects_tail_args() {
    let out = run(
        "\n[f]main\nx:$打包 A B C$\nx=%x%\n\n[函数]打包 首 ...余\n一=%首% 组=%余%|\n",
    );
    assert_eq!(out, "x=一=A 组=(B, C)|", "got {out:?}");
}

/// 未传够时变长参数是空参数组 `()`。
#[test]
fn named_rest_without_tail_is_empty_list() {
    let out = run("\n[f]main\nx:$打包 A$\nx=%x%\n\n[函数]打包 首 ...余\n一=%首% 组=%余%|\n");
    assert_eq!(out, "x=一=A 组=()|", "got {out:?}");
}

/// `$函数 ...%数组%$`：数组元素逐个变成实参，可与普通实参混用。
#[test]
fn spread_expands_list_into_args() {
    let out = run(
        "\n[f]main\n集:[\"X\",\"Y\"]\nx:$拼 1 ...%集% 4$\nx=%x%\n\n[函数]拼 甲 乙 丙 丁\n%甲%|%乙%|%丙%|%丁%|\n",
    );
    assert_eq!(out, "x=1|X|Y|4|", "got {out:?}");
}

/// `$函数 ...%文本%$`：字符串按字符拆成独立实参（相当于 `b(*a)`）。
#[test]
fn spread_splits_string_into_chars() {
    let out = run(
        "\n[f]main\n文:ok\nx:$取 ...%文%$\nx=%x%\n\n[函数]取 甲 乙\n%甲%-%乙%|\n",
    );
    assert_eq!(out, "x=o-k|", "got {out:?}");
    let multi = run(
        "\n[f]main\n文:中文好\nx:$取 ...%文%$\nx=%x%\n\n[函数]取 甲 乙 丙\n%甲%-%乙%-%丙%|\n",
    );
    assert_eq!(multi, "x=中-文-好|", "got {multi:?}");
}

/// 展开与变长参数组合：展开后的元素同样进入 `%余%`。
#[test]
fn spread_feeds_rest_param() {
    let out = run(
        "\n[f]main\n自:[\"X\",\"Y\"]\nx:$收 A ...%自%$\nx=%x%\n\n[函数]收 首 ...余\n一=%首% 组=%余%|\n",
    );
    assert_eq!(out, "x=一=A 组=(X, Y)|", "got {out:?}");
}

/// 展开数组时保留元素原始类型：结构化元素（数组 / 对象）不被转成字符串。
#[test]
fn spread_keeps_structured_values() {
    let out = run(
        "\n[f]main\n集:[{\"a\":1},{\"b\":2}]\nx:$取 ...%集%$\nx=%x%\n\n[函数]取 甲 乙\n一:$类型检查 %甲% JSON{}$\n二:$类型检查 %乙% JSON{}$\n%一%-%二%|\n",
    );
    assert_eq!(out, "x=true-true|", "got {out:?}");
    let nums = run(
        "\n[f]main\n集:[1,2]\nx:$取 ...%集%$\nx=%x%\n\n[函数]取 甲 乙\n%甲%-%乙%|\n",
    );
    assert_eq!(nums, "x=1-2|", "got {nums:?}");
    let method = run(
        "\n[函数:演示]收 甲 乙\n%甲%-%乙%|\n\n[f]main\np:new $演示$\n集:[1,2]\nx:$p.收 ...%集%$\nx=%x%\n",
    );
    assert_eq!(method, "x=1-2|", "got {method:?}");
}

/// 参数组可按数组读取：`JSON长度` / `JSON解析` 下标取值，并能再次被 `...` 展开。
#[test]
fn rest_tuple_reads_like_array() {
    let out = run(
        "\n[f]main\n$收 A B C$\n\n[函数]收 首 ...余\n长:$JSON长度 %余%$\n一:$JSON解析 %余% 0$\n展开:$拼 ...%余%$\n%长%|%一%|%展开%|\n\n[函数]拼 甲 乙\n%甲%-%乙%\n",
    );
    assert_eq!(out, "2|B|B-C|", "got {out:?}");
}

/// 参数组可被 `遍历` 逐项读取。
#[test]
fn rest_tuple_iterates() {
    let out = run(
        "\n[f]main\n$收 A B$\n\n[函数]收 ...余\n遍历:键,值=%余%\n%键%=%值%|\n结尾\n",
    );
    assert_eq!(out, "0=A|1=B|", "got {out:?}");
}

/// 参数组不可修改、不可追加。
#[test]
fn rest_tuple_is_immutable() {
    let set = run(
        "\n[f]main\n$收 A B$\n\n[函数]收 ...余\n$JSON设置 %余% 0 X$\n",
    );
    assert!(set.contains("不可修改"), "JSON设置 got {set:?}");
    let add = run("\n[f]main\n$收 A B$\n\n[函数]收 ...余\n余+:X\n%余%|\n");
    assert!(add.contains("不可追加"), "追加 got {add:?}");
}

/// 单独的 `..` 已移除：声明它的函数按 0 参数处理，传参直接报「参数数量错误」。
#[test]
fn standalone_dotdot_is_rejected() {
    let out = run("\n[f]main\nx:$旧 1$\nx=%x%\n\n[函数]旧 参数1 ..\n%参数1%|\n");
    assert!(out.contains("参数数量错误"), "got {out:?}");
}

/// `[公开函数]名 参数1 ...其余`：正文被空格分成多个实参时按空格拼回完整文本。
/// 机器人库的裸名发送函数都按这个形状写，账号词库因此能直接 `$发送 频道 你好 世界$`。
#[test]
fn public_function_rest_joins_text() {
    let out = run(
        "\n[公开函数]发送 参数1 ...其余\n文:$字符拼接 \" \" %其余%$\n%参数1%|%文%|\n\n[f]main\n$发送 频道 你好 世界$\n",
    );
    assert_eq!(out, "频道|你好 世界|", "got {out:?}");
    let out = run(
        "\n[公开函数]发送 参数1 ...其余\n文:$字符拼接 \" \" %其余%$\n%参数1%|%文%|\n\n[f]main\n$发送 频道 一整段文本$\n",
    );
    assert_eq!(out, "频道|一整段文本|", "got {out:?}");
}

/// 类方法同样支持变长参数与展开。
#[test]
fn class_method_rest_and_spread() {
    let out = run(
        "\n[函数:演示]new\n\n[函数:演示]收 首 ...余\n一=%首% 组=%余%|\n\n[f]main\np:new $演示$\n集:[\"X\",\"Y\"]\nx:$p.收 A ...%集%$\nx=%x%\n",
    );
    assert_eq!(out, "x=一=A 组=(X, Y)|", "got {out:?}");
}
