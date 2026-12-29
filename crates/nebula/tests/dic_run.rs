use nebula::{dic_run, dic_run_timeout, NebulaDic};

#[test]
fn header_variable_and_output() {
    let src = "问候:你好\n\n[f]main\n输出：%问候%\n";
    let d = NebulaDic::from_text("t.n", src);
    let out = dic_run(&d, "main");
    assert_eq!(out, "输出：你好", "got {:?}", out);
}

/// 未命中只表示「没有正文可跑」：头部与 `[f]初始化` 仍在执行范围内。
#[test]
fn miss_runs_header_and_init_without_body() {
    nebula::init();
    let src = "H\n\n[f]初始化\nI\n\n[f]main\nM\n";
    let d = NebulaDic::from_text("miss_header_only.n", src);
    assert_eq!(
        dic_run(&d, "无此触发词"),
        "HI",
        "未命中：头部与初始化都跑，正文不跑"
    );
    assert_eq!(
        dic_run(&d, "main"),
        "HIM",
        "命中后按 头部 → 初始化 → 正文 执行"
    );
}

/// `%本机IP%` 是引擎特殊变量：输出本机局域网 IP（取不到时回退回环地址）。
#[test]
fn local_ip_variable_renders() {
    nebula::init();
    let src = "\n[f]main\nip:%本机IP%\n%ip%\n";
    let d = NebulaDic::from_text("t.n", src);
    let out = dic_run(&d, "main");
    assert!(!out.is_empty(), "本机IP 不应为空");
    assert!(
        out.parse::<std::net::IpAddr>().is_ok(),
        "本机IP 应是 IP 地址：{out:?}"
    );
    assert_ne!(out, "0.0.0.0", "本机IP 不应是未指定地址");
}

/// 只传一个键时整串就是字面键：键里的 `.` 不拆分（文件锁表这类路径键靠它）。
#[test]
fn json_single_key_is_literal() {
    nebula::init();
    let src = "\n[f]main\n体:{\"private/locked.txt\":\"abc\"}\n值:$JSON解析 %体% private/locked.txt$\n%值%\n";
    let d = NebulaDic::from_text("t.n", src);
    assert_eq!(dic_run(&d, "main"), "abc");
}

/// 参数 2.. 每个是一层键：对象按键取、列表按数字下标取。
#[test]
fn json_multi_arg_reads_nested() {
    nebula::init();
    let src = "\n[f]main\n体:{\"a\":{\"b\":[{\"c\":\"命中\"}]}}\n值:$JSON解析 %体% a b 0 c$\n%值%\n";
    let d = NebulaDic::from_text("t.n", src);
    assert_eq!(dic_run(&d, "main"), "命中");
}

/// 规范块头：如果:条件 / 遍历:数据 / 条件循环:条件 都能按缩进正常执行。
#[test]
fn colon_block_heads_run() {
    nebula::init();
    let src = "\n[f]main\nx:2\n如果:%x% == 2\n    命中\n否则\n    落空\n结尾\n";
    let d = NebulaDic::from_text("t.n", src);
    assert_eq!(dic_run(&d, "main"), "命中");

    let src = "\n[f]main\n列表::[\"a\",\"b\"]\n遍历:k,v=%列表%\n    %v%\n结尾\n";
    let d = NebulaDic::from_text("t.n", src);
    assert_eq!(dic_run(&d, "main"), "ab");

    let src = "\n[f]main\nn:0\n条件循环:%n% < 3\n    n:$计算 %n% + 1$\n结尾\n%n%\n";
    let d = NebulaDic::from_text("t.n", src);
    assert_eq!(dic_run(&d, "main"), "3");
}

/// 返回 文案 的文案与普通输出行一样求值（%变量% / $函数$）。
#[test]
fn halt_out_evaluates_text() {
    nebula::init();
    let src = "\n[f]main\n名:世界\n返回 你好%名% $计算 1 + 2$\n不该出现\n";
    let d = NebulaDic::from_text("t.n", src);
    assert_eq!(dic_run(&d, "main"), "你好世界 3");
}

/// return 是 返回 的别名（无文案 / 带文案两种写法）。
#[test]
fn return_alias() {
    let d = NebulaDic::from_text("t.n", "\n[f]main\nreturn\n不该出现\n");
    assert_eq!(dic_run(&d, "main"), "");

    let d = NebulaDic::from_text("t.n", "\n[f]main\n名:世界\nreturn 你好%名%\n不该出现\n");
    assert_eq!(dic_run(&d, "main"), "你好世界");
}

/// JSON 赋值快捷：变量.键:值 / 变量.键.键:值 写路径（等价 $JSON设置），变量+:值 追加元素； 编译期快路径（常量 / 变量 / 表达式 / 整数自增）不能绕过这两条语义。
#[test]
fn json_path_write_and_append_shortcuts() {
    nebula::init();
    let src = r#"
[f]main
a::{"x":1}
a.y:2
a.x:9
x:$JSON解析 %a% x$
y:$JSON解析 %a% y$
b::[1,2]
b+:3
v:$JSON解析 %b% 2$
c::{"x":1}
c.deep.v:[1,2]
d:$JSON解析 %c% deep v$
e::[1]
循环:i=3
    e+:1
结尾
l:$JSON长度 %e%$
g:{
"x": 1
}
g.y:2
gy:$JSON解析 %g% y$
h:[
1
]
h+:2
hl:$JSON长度 %h%$
n::{"x":1}
n.x:9
n.deep.y:2
n.arr:[1,2]
v9:7
n.v:%v9%
nx:$JSON解析 %n% x$
ny:$JSON解析 %n% deep y$
na:$JSON解析 %n% arr 1$
nv:$JSON解析 %n% v$
%x%|%y%|%v%|%d%|%l%|%gy%|%hl%|%nx%|%ny%|%na%|%nv%
"#;
    let out = dic_run(&NebulaDic::from_text("t.n", src), "main");
    assert_eq!(out, "9|2|3|[1,2]|4|2|2|9|2|2|7", "got {:?}", out);
}

/// `+::` 追加时右值一律按纯文本存（等同 `$JSON追加文本`），不解析成 JSON 结构。
#[test]
fn json_append_raw_text_shortcut() {
    nebula::init();
    let src = r#"
[f]main
obj::{"x":1}
a::[]
a+:{"x":1}
b::[]
b+::{"x":1}
c::[]
c+::%obj%
%a%|%b%|%c%
"#;
    let out = dic_run(&NebulaDic::from_text("t.n", src), "main");
    assert_eq!(
        out,
        r#"[{"x":1}]|["{\"x\":1}"]|["{\"x\":1}"]"#,
        "got {:?}",
        out
    );
}

/// %...% 取值快捷：? / ! / valN / URL编码@ / B64编码@ / B64@ / >>> 值链。
#[test]
fn percent_value_shortcuts() {
    let src = r#"
[f]main
名:你好
空:
真:true
假:false
q:%?名%
q2:%?空%
n1:%!真%
n2:%!假%
v2:%val2%
b64:%B64编码@名%
b64d:%B64@b64%
url:%URL编码@名%
c:1>>>2
块:>>>
    甲
    %块%乙
<<<
体::{"a":{"b":5}}
j:%@体.a.b%
k:%@体.a.b%
p:%体.a.b%
r:%体.x.y%
%q%|%q2%|%n1%|%n2%|%v2%|%b64%|%b64d%|%url%|%c%|%块%|%j%|%k%|%p%|%r%
"#;
    let out = dic_run(&NebulaDic::from_text("t.n", src), "main");
    assert_eq!(
        out, "你好||false|true|:|5L2g5aW9|你好|%E4%BD%A0%E5%A5%BD|2|甲乙|5|5|5|",
        "got {:?}",
        out
    );
}

/// 三目 / 逻辑运算只写在 `[...]` 里；赋值行裸写按普通文本处理，不参与求值。
#[test]
fn bracket_ternary_and_logic_evaluate() {
    nebula::init();
    let src = "\n[f]main\na:1\nb:[%a%>0?\"是\":\"否\"]\nc:[%a%&&1]\nd:%a%?是:否\n%b%|%c%|%d%\n";
    let d = NebulaDic::from_text("t.n", src);
    assert_eq!(dic_run(&d, "main"), "是|1|1?是:否");
}

/// JSON解析 / JSON设置 / JSON删 按参数分层（键里的 . 不拆分）；追加 / 存在 仍按 . 拆分。
#[test]
fn json_paths_follow_syntax_separator() {
    nebula::init();
    let src = r#"
[f]main
a::{}
a:$JSON设置 %a% x.y 1$
b:$JSON解析 %a% x.y$
a:$JSON设置 %a% x z 9$
n:$JSON解析 %a% x z$
c::{}
c:$JSON设置文本 %c% x.y 1$
d:$JSON解析 %c% x.y$
e::{"k":{"v":1}}
e2:$JSON删 %e% k v$
f:$JSON存在 %e2% k.v$
g::{"k":{"v":1}}
g2:$JSON追加 %g% k.v 2$
h:$JSON解析 %g2% k v$
i::{"k":{"v":1}}
j1:$JSON存在 %i% k.v$
i2:$JSON删 %i% k v$
j3:$JSON存在 %i2% k.v$
m::{"a":1}
m.b::%d%
m.c:9
m.d::true
%a%|%b%|%n%|%c%|%d%|%f%|%g2%|%h%|%j1%|%j3%|%m%
"#;
    let out = dic_run(&NebulaDic::from_text("t.n", src), "main");
    assert_eq!(
        out,
        r#"{"x.y":1,"x":{"z":9}}|1|9|{"x.y":"1"}|1|false|{"k":{"v":2}}|2|true|false|{"a":1,"b":"1","c":9,"d":"true"}"#,
        "got {:?}",
        out
    );
}

/// JSON删值：删除数组中所有等于任一指定值的元素，共享列表就地修改。
#[test]
fn json_delete_value_array() {
    nebula::init();
    let src = r#"
[f]main
a:[
1,2,3,2
]
a1:$JSON删值 %a% 2$
b:[
1,2,3,2
]
b1:$JSON删值 %b% 1 3$
c:[
"a","b","a"
]
c1:$JSON删值 %c% a$
d:[
{"k":1},{"k":2},{"k":1}
]
d1:$JSON删值 %d% {"k":1}$
s::[1,3,2]
s1:$JSON删值 %s% 2$
%a%|%a1%|%b%|%b1%|%c%|%c1%|%d%|%d1%|%s%|%s1%
"#;
    let out = dic_run(&NebulaDic::from_text("t.n", src), "main");
    assert_eq!(
        out,
        r#"[1,3]|[1,3]|[2,2]|[2,2]|["b"]|["b"]|[{"k":2}]|[{"k":2}]|[1,3,2]|[1,3]"#,
        "got {:?}",
        out
    );
}

/// `+:` 追加类实例：把实例字段展开成 JSON 对象；元素可再解析回来。
#[test]
fn json_append_class_instance_expands_fields() {
    nebula::init();
    let src = r#"
[函数:伐木块]new
伐木块.名称:原木
伐木块.维度:0
伐木块.x:3
伐木块.y:64
伐木块.z:-7

[f]main
p:new $伐木块$
队::[]
队+:%p%
队=%队%
点:$JSON解析 %队% 0$
坐标=%点.x%,%点.y%,%点.z%,%点.维度%
"#;
    let out = dic_run(&NebulaDic::from_text("t.n", src), "main");
    assert!(
        out.contains(r#"队=[{"x":"3","y":"64","z":"-7","名称":"原木","维度":"0"}]"#),
        "got {out:?}"
    );
    assert!(out.contains("坐标=3,64,-7,0"), "got {out:?}");
}

/// break 跳出最内层循环（循环 与 遍历 都支持）。
#[test]
fn break_alias_exits_innermost_loop() {
    let src = "\n[f]main\n结果:\n循环:i=1~6\n    结果:%结果%%i%\n    如果:%i%==2\n        break\n    结尾\n结尾\n%结果%\n";
    let d = NebulaDic::from_text("t.n", src);
    assert_eq!(dic_run(&d, "main"), "12");

    let src = concat!(
        "\n[f]main\n",
        "列表:[\"a\",\"b\",\"c\"]\n",
        "结果:\n",
        "遍历:键,值=%列表%\n",
        "    结果:%结果%%值%\n",
        "    如果:%值%==b\n",
        "        break\n",
        "    结尾\n",
        "结尾\n",
        "%结果%\n",
    );
    let d = NebulaDic::from_text("t.n", src);
    assert_eq!(dic_run(&d, "main"), "ab");
}

#[test]
fn if_block_branches() {
    let src = "\n[f]main\n如果:1==1\n    命中\n否则\n    未命中\n结尾\n";
    let d = NebulaDic::from_text("t.n", src);
    let out = dic_run(&d, "main");
    assert_eq!(out, "命中", "got {:?}", out);
}

#[test]
fn loop_literal_count() {
    let src = "\n[f]main\n循环:i=3\n    第%i%次,\n结尾\n";
    let d = NebulaDic::from_text("t.n", src);
    let out = dic_run(&d, "main");
    assert_eq!(out, "第0次,第1次,第2次,", "got {:?}", out);
}

#[test]
fn arithmetic_in_condition() {
    let src = "\n[f]main\n如果:[1+2*3]==7\n    对\n否则\n    错\n结尾\n";
    let d = NebulaDic::from_text("t.n", src);
    let out = dic_run(&d, "main");
    assert_eq!(out, "对", "got {:?}", out);
}

#[test]
fn text_block() {
    let src = "\n[f]main\n\"\"\"-\n甲\n乙\n\"\"\"\n";
    let d = NebulaDic::from_text("t.n", src);
    let out = dic_run(&d, "main");
    assert_eq!(out, "甲-乙", "got {:?}", out);
}

#[test]
fn text_block_default_newline() {
    let src = "\n[f]main\n\"\"\"\n甲\n乙\n\"\"\"\n";
    let d = NebulaDic::from_text("t.n", src);
    let out = dic_run(&d, "main");
    assert_eq!(out, "甲\n乙", "got {:?}", out);
}

#[test]
fn text_block_assignment() {
    let src = "\n[f]main\na:\"\"\"-\n甲\n乙\n\"\"\"\n%a%\n";
    let d = NebulaDic::from_text("t.n", src);
    let out = dic_run(&d, "main");
    assert_eq!(out, "甲-乙", "got {:?}", out);
}

#[test]
fn raw_text_block_no_interpolation() {
    let src = "问候:你好\n\n[f]main\n'''\n%问候%\n'''\n";
    let d = NebulaDic::from_text("t.n", src);
    let out = dic_run(&d, "main");
    assert_eq!(out, "%问候%", "got {:?}", out);
}

#[test]
fn function_definition_and_call() {
    let src = "\n[f]main\n$打招呼 世界$\n\n[函数]打招呼 参数1\n你好，%参数1%！\n";
    let d = NebulaDic::from_text("t.n", src);
    let out = dic_run(&d, "main");
    assert_eq!(out, "你好，世界！", "got {:?}", out);
}

#[test]
fn function_args_padded_to_max_and_capped() {
    let body = "1=%参数1% 2=%参数2% 3=%参数3%";
    let def = format!("\n[f]main\n{{call}}\n\n[函数]取参 参数1 参数2 参数3\n{body}\n");

    let d = NebulaDic::from_text("t.n", &def.replace("{call}", "$取参$"));
    assert_eq!(dic_run(&d, "main"), "1= 2= 3=");

    let d = NebulaDic::from_text("t.n", &def.replace("{call}", "$取参 甲$"));
    assert_eq!(dic_run(&d, "main"), "1=甲 2= 3=");

    let d = NebulaDic::from_text("t.n", &def.replace("{call}", "$取参 甲 乙 丙 丁$"));
    assert!(dic_run(&d, "main").contains("参数数量错误"), "超上限应报错");
}

#[test]
fn trigger_not_matched_falls_back() {
    let src = "\n[f]main\nok\n";
    let d = NebulaDic::from_text("t.n", src);
    assert_eq!(dic_run(&d, "Nope"), "");
}

#[test]
fn compile_dic_returns_runnable_data() {
    nebula::init();
    let def = nebula::builtins::get_func("编译词库").expect("compile_dic 未注册");
    let src = "[f]main\n你好\n";
    let inputs = nebula::runtime::core::inputs::Args {
        list: vec![
            nebula::Value::Str("编译词库".to_string()),
            nebula::Value::Str(src.to_string()),
        ],
    };
    let mut d = nebula::runtime::core::inputs::DicInputs::new(
        std::sync::Arc::new(nebula::runtime::core::model::BuildValue::new()),
        nebula::runtime::core::value::DicVal::new(),
        inputs,
        std::sync::Arc::new(nebula::runtime::core::model::SingleValue::new()),
    );
    let out = (def.func)(&mut d).expect("调用 compile_dic 失败");

    let compiled = match &out {
        nebula::Value::Map(m) => match m.get("编译数据") {
            Some(nebula::Value::Bytes(b)) if !b.is_empty() => b.clone(),
            _ => panic!("「编译数据」应为非空 Bytes"),
        },
        _ => panic!("compile_dic 应返回 map"),
    };
    let bv = nebula::runtime::dict::imports::unmarshal_build_value(compiled.as_slice()).expect("反序列化失败");
    let dic = NebulaDic::from_build_value("服务器", bv);
    assert_eq!(dic_run(&dic, "main"), "你好");
}

/// 条件循环自身不设保护，靠「词库执行时间限制」兜底：限时到点即取消执行并标记超时。
#[test]
fn forever_loop_is_stopped_by_run_timeout() {
    let src = "\n[f]main\nn:0\n条件循环:\n    n+:1\n结尾\n";
    let d = std::sync::Arc::new(NebulaDic::from_text("t.n", src));
    let began = std::time::Instant::now();
    let outcome = dic_run_timeout(&d, "main", 300);
    assert!(
        outcome.timed_out,
        "应被执行时间限制中断，实际 {:?}",
        outcome.output
    );
    assert!(
        began.elapsed() < std::time::Duration::from_secs(5),
        "应在限时内返回，实际耗时 {:?}",
        began.elapsed()
    );
}

/// 同上，但循环体内含判断块（不融合，走 OpLoopEnd 路径）。
#[test]
fn forever_loop_with_block_is_stopped_by_run_timeout() {
    let src = "\n[f]main\nn:0\n条件循环:\n    如果:\n        n+:1\n    结尾\n结尾\n";
    let d = std::sync::Arc::new(NebulaDic::from_text("t.n", src));
    let outcome = dic_run_timeout(&d, "main", 300);
    assert!(
        outcome.timed_out,
        "应被执行时间限制中断，实际 {:?}",
        outcome.output
    );
}

/// 条件循环框体内的 >终止循环 能正常退出（不是靠超时兜底）。
#[test]
fn forever_loop_with_break_finishes() {
    let src = "\n[f]main\nn:0\n条件循环:\n    n:$计算 %n% + 1$\n    第%n%轮,\n    如果:%n%>=3\n        >终止循环\n    结尾\n结尾\n尾\n";
    let d = NebulaDic::from_text("t.n", src);
    assert_eq!(dic_run(&d, "main"), "第1轮,第2轮,第3轮,尾");
}

/// 嵌套循环复用同名变量：外层进度独立维护，不被内层留下的值带乱。
#[test]
fn nested_loop_reusing_same_variable() {
    let src = "\n[f]main\n循环:i=5\n    %i%-\n    循环:i=2\n        %i%\\r\n    结尾\n结尾\n";
    let d = std::sync::Arc::new(NebulaDic::from_text("t.n", src));
    let outcome = dic_run_timeout(&d, "main", 3000);
    assert!(!outcome.timed_out, "不应超时：外层计数被内层同名变量污染了");
    assert_eq!(outcome.output, "0-0\n1\n1-0\n1\n2-0\n1\n3-0\n1\n4-0\n1\n");
}

/// 循环变量按 `let` 语义绑定：内层同名循环只遮蔽外层，退出内层后外层值自动恢复。
#[test]
fn inner_loop_exit_restores_outer_value() {
    let src = "\n[f]main\n循环:i=3\n    内前=%i%\n    循环:i=2\n        内=%i%\n    结尾\n    外后=%i%\n结尾\n";
    let d = std::sync::Arc::new(NebulaDic::from_text("t.n", src));
    let outcome = dic_run_timeout(&d, "main", 3000);
    assert!(!outcome.timed_out, "不应超时");
    assert_eq!(
        outcome.output,
        "内前=0内=0内=1外后=0内前=1内=0内=1外后=1内前=2内=0内=1外后=2"
    );
}

/// 循环体内直接改写循环变量 ⇒ 循环按改写值继续步进（保留的既有语义）。
#[test]
fn loop_body_can_step_loop_variable() {
    let d = NebulaDic::from_text("t.n", "\n[f]main\n循环:i=3\n    %i%\n    i:3\n结尾\n");
    assert_eq!(dic_run(&d, "main"), "0", "i:3 后跳到 3、+1 超过次数即结束");

    let d = NebulaDic::from_text("t.n", "\n[f]main\n循环:i=5\n    i+:1\n    %i%\n结尾\n");
    assert_eq!(dic_run(&d, "main"), "135", "每轮自增写入按改写值步进");
}

/// 三层同名嵌套：每层各自独立计数（变量只是普通变量，不参与进度）。
#[test]
fn triple_nested_loop_reusing_same_variable() {
    let src = "\n[f]main\n循环:i=2\n    A%i%\n    循环:i=2\n        B%i%\n        循环:i=2\n            C%i%\n        结尾\n    结尾\n结尾\n";
    let d = std::sync::Arc::new(NebulaDic::from_text("t.n", src));
    let outcome = dic_run_timeout(&d, "main", 3000);
    assert!(!outcome.timed_out, "不应超时");
    assert_eq!(outcome.output, "A0B0C0C1B1C0C1A1B0C0C1B1C0C1");
}

/// 遍历变量按 `let` 语义绑定：内外层复用同名变量时，内层只遮蔽外层，退出即恢复。
#[test]
fn nested_foreach_reusing_same_variable() {
    let src = "\n[f]main\n外:[\"a\",\"b\"]\n内:[\"x\",\"y\"]\n遍历:k,v=%外%\n    外%k%%v%\n    遍历:k,v=%内%\n        内%k%%v%\n    结尾\n    回%k%%v%\n结尾\n";
    let d = NebulaDic::from_text("t.n", src);
    assert_eq!(dic_run(&d, "main"), "外0a内0x内1y回0a外1b内0x内1y回1b");
}

/// `循环:10`：自动匹配整数次数，不带循环变量。
#[test]
fn loop_with_integer_count() {
    let src = "\n[f]main\n循环:3\n    跑\n结尾\n尾\n";
    let d = NebulaDic::from_text("t.n", src);
    assert_eq!(dic_run(&d, "main"), "跑跑跑尾");
}

/// 整数次数为 0 / 负数时循环体一次都不执行（与 `循环:i=-1` 语义一致）。
#[test]
fn loop_with_zero_or_negative_count_skips_body() {
    for n in ["0", "-2"] {
        let src = format!("\n[f]main\n循环:{n}\n    不该出现\n结尾\n尾\n");
        let d = NebulaDic::from_text("t.n", &src);
        assert_eq!(dic_run(&d, "main"), "尾", "n = {n}");
    }
}

/// 非整数又不带 = 的写法（如 `循环:abc`）仍报错；整数写法不报。
#[test]
fn loop_count_must_be_integer_without_eq() {
    let bad = nebula::runtime::dict::runner::check_dic("t.n", "\n[f]main\n循环:abc\n    X\n结尾\n").unwrap();
    assert!(
        bad.iter()
            .any(|w| w.level == "error" && w.text.contains("循环框缺少")),
        "非整数写法应报错，实际 {:?}",
        bad.iter().map(|w| &w.text).collect::<Vec<_>>()
    );
    let bad = nebula::runtime::dict::runner::check_dic("t.n", "\n[f]main\n循环:i\n    X\n结尾\n").unwrap();
    assert!(
        bad.iter()
            .any(|w| w.level == "error" && w.text.contains("循环框缺少")),
        "冒号写法缺少次数也应报错，实际 {:?}",
        bad.iter().map(|w| &w.text).collect::<Vec<_>>()
    );
    let ok = nebula::runtime::dict::runner::check_dic("t.n", "\n[f]main\n循环:10\n    X\n结尾\n").unwrap();
    assert!(
        !ok.iter().any(|w| w.level == "error"),
        "整数次数不应报错，实际 {:?}",
        ok.iter().map(|w| &w.text).collect::<Vec<_>>()
    );
    // 缺次数的 `循环:头` 不再退化成无限循环：正文一次都不执行。
    let d = NebulaDic::from_text("t.n", "\n[f]main\n循环:i\n    不该出现\n结尾\n尾\n");
    assert_eq!(dic_run(&d, "main"), "尾");
}

/// 次数循环：`循环:i=3` / `循环:3`（正文缩进，用 `结尾` 闭合）。
#[test]
fn loop_forms_run() {
    let src = "\n[f]main\n循环:i=3\n    第%i%次,\n结尾\n";
    let d = NebulaDic::from_text("t.n", src);
    assert_eq!(dic_run(&d, "main"), "第0次,第1次,第2次,");

    let src = "\n[f]main\n循环:2\n    跑\n结尾\n";
    let d = NebulaDic::from_text("t.n", src);
    assert_eq!(dic_run(&d, "main"), "跑跑");
}

/// 执行词库函数：以继承模式调用子词库文件里的函数（%参数1..N% 为实参）； 函数不存在时返回空串（不报错）。
#[test]
fn exec_dic_func_calls_target_function_with_args() {
    nebula::init();
    let dir = std::env::temp_dir().join(format!("nebula_execfunc_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let target = dir.join("target.n");
    std::fs::write(
        &target,
        "\n[函数]打招呼 参数1\n你好%参数1%\n\n[公开函数]相加 参数1 参数2\n和=%参数1%+%参数2%\n\n[函数]读全局\n%传入%\n",
    )
    .unwrap();
    let tp = target.to_string_lossy().to_string();

    let src = format!("\n[f]main\n$执行词库函数 {} 打招呼 世界$\n", tp);
    let d = NebulaDic::from_text("caller.n", &src);
    assert_eq!(dic_run(&d, "main"), "你好世界");

    let src2 = format!("\n[f]main\n$执行词库函数 {} 相加 A B$\n", tp);
    let d2 = NebulaDic::from_text("caller.n", &src2);
    assert_eq!(dic_run(&d2, "main"), "和=A+B");

    let src4 = format!("\n[f]main\n传入:共享值\n$执行词库函数 {} 读全局$\n", tp);
    let d4 = NebulaDic::from_text("caller.n", &src4);
    assert_eq!(dic_run(&d4, "main"), "共享值");

    let src3 = format!("\n[f]main\n$执行词库函数 {} 不存在$\n", tp);
    let d3 = NebulaDic::from_text("caller.n", &src3);
    assert_eq!(dic_run(&d3, "main"), "");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 源码 ⇄ IR 往返保留「整数次数」写法（不补 =、不补变量）。
#[test]
fn integer_count_loop_ir_round_trip() {
    let text = nebula::lang::ir::ir_to_nebula(&nebula::lang::ir::nebula_to_ir("循环:4\n    X\n"));
    assert!(text.contains("循环:4"), "got {text:?}");
    assert!(!text.contains("循环:4="), "不应补 `=`，got {text:?}");
}

/// 源码 ⇄ IR 往返保留「公开函数」类别（[G] 缩写归一为 [公开函数]、参数规则保留）。
#[test]
fn public_func_ir_round_trip() {
    let out = nebula::lang::ir::ir_to_nebula(&nebula::lang::ir::nebula_to_ir(
        "\n[公开函数]甲\nX\n\n[G]乙\nY\n\n[公开函数]丙 参数1 参数2\nZ\n",
    ));
    assert!(out.contains("[公开函数]甲"), "got {out:?}");
    assert!(out.contains("[公开函数]乙"), "got {out:?}");
    assert!(out.contains("[公开函数]丙 参数1 参数2"), "got {out:?}");

    let priv_ = nebula::lang::ir::ir_to_nebula(&nebula::lang::ir::nebula_to_ir("\n[函数]丁\nX\n"));
    assert!(priv_.contains("[函数]丁"), "got {priv_:?}");
}

/// 整数次数循环与带变量循环可混合嵌套。
#[test]
fn integer_count_loop_nests_with_variable_loop() {
    let src = "\n[f]main\n循环:2\n    [外]\n    循环:i=2\n        内%i%\n    结尾\n结尾\n";
    let d = NebulaDic::from_text("t.n", src);
    assert_eq!(dic_run(&d, "main"), "[外]内0内1[外]内0内1");
}

/// dic_run 按名执行 [函数] / [公开函数]：机器人框架以函数名执行管理词库 / 路由词库。
#[test]
fn dic_run_falls_back_to_named_function() {
    let src = "\n[函数]重载\n好\n\n[公开函数]公开记\n公开\n\n普通\n普通触发\n\n[函数]普通\n函数\n";
    let d = NebulaDic::from_text("t.n", src);
    assert_eq!(dic_run(&d, "重载"), "好");
    assert_eq!(dic_run(&d, "公开记"), "公开");
    assert_eq!(dic_run(&d, "普通"), "普通触发");
    assert_eq!(dic_run(&d, "不存在"), "");
}

/// 同值多赋 `a,b,c:值`：右值只求值一次，每个变量都得到同一个值。
#[test]
fn multi_key_assignment_writes_same_value() {
    nebula::init();
    let src = "\n[f]main\n横,纵,宽,高:0\nlet 甲,乙:%横%\n丙,丁,戊:\n%横%|%纵%|%宽%|%高%|%甲%|%乙%|%丙%|%丁%|%戊%|\n";
    let d = NebulaDic::from_text("t.n", src);
    assert_eq!(
        dic_run(&d, "main"),
        "0|0|0|0|0|0||||",
        "多值同答应写入每个变量"
    );
}

/// 库作用域声明也支持多值赋值：`.甲,.乙:0` 同值多赋、`.丙,.丁:$函数$` 数组解构。
#[test]
fn multi_key_dot_assignment_writes_module_scope() {
    nebula::init();
    let src = "\n[f]main\n.甲,.乙:0\n.丙,.丁:$两值$\n%甲%|%乙%|%丙%|%丁%\n\n[函数]两值\n返回 [\"左\",\"右\"]\n";
    let d = NebulaDic::from_text("t.n", src);
    assert_eq!(dic_run(&d, "main"), "0|0|左|右");
}

/// 同值多赋的右值含函数调用时只执行一次（两个变量都拿到同一次结果）。
#[test]
fn multi_key_assignment_evaluates_value_once() {
    nebula::init();
    let src = "\n[f]main\n次数:0\n甲,乙:$累加$!\n%甲%|%乙%|%次数%\n\n[函数]累加\n次数+:1\n算\n";
    let d = NebulaDic::from_text("t.n", src);
    assert_eq!(
        dic_run(&d, "main"),
        "算!|算!|1",
        "右值只求值一次"
    );
}

/// 函数整体输出只有对象 / 数组 / 类实例时保留原值，不再退化成 JSON 文本。
#[test]
fn function_return_preserves_structured_value() {
    nebula::init();
    let src = "\n[函数]取表\n表:{\"a\":1}\n%表%\n\n[函数]显式表\n表:{\"a\":1}\n返回 %表%\n\n[f]main\nx:$取表$\n忽:$x.写 b 2$\n读:$x.读 b$\ny:$显式表$\n忽:$y.写 c 3$\n读2:$y.读 c$\n%TYPE@x%|%读%|%TYPE@y%|%读2%\n";
    let d = NebulaDic::from_text("t.n", src);
    assert_eq!(
        dic_run(&d, "main"),
        "map[string]interface {}|2|map[string]interface {}|3"
    );

    let src_list = "\n[函数]取列\n列:[]\n列+::甲\n%列%\n\n[f]main\nx:$取列$\n值:$x.取 0$\n%TYPE@x%|%值%\n";
    let d_list = NebulaDic::from_text("t.n", src_list);
    assert_eq!(dic_run(&d_list, "main"), "[]interface {}|甲");

    let src_cls = "\n[函数:盒]new\n盒.值:0\n\n[函数:盒]设置 数\n盒.值:%数%\n\n[函数:盒]取值\n%盒.值%\n\n[函数]取盒\n盒:new $盒$\n$盒.设置 7$\n%盒%\n\n[f]main\nx:$取盒$\n忽:$x.设置 9$\nv:$x.取值$\n%v%\n";
    let d_cls = NebulaDic::from_text("t.n", src_cls);
    assert_eq!(dic_run(&d_cls, "main"), "9");
}

/// 混排文本、多行输出或显式 `=> 文本` 时函数返回值仍按文本处理。
#[test]
fn function_return_degrades_to_text_when_mixed() {
    nebula::init();
    let src = "\n[函数]取表\n表:{\"a\":1}\n%表%\n\n[函数]多行\n表:{\"a\":1}\n首\n%表%\n\n[函数]文本表 => 文本\n表:{\"a\":1}\n%表%\n\n[f]main\nx:前$取表$后\nm:$多行$\nt:$文本表$\n%TYPE@x%|%x%|%TYPE@m%|%m%|%TYPE@t%|%t%\n";
    let d = NebulaDic::from_text("t.n", src);
    assert_eq!(
        dic_run(&d, "main"),
        "string|前{\"a\":1}后|string|首{\"a\":1}|string|{\"a\":1}"
    );
}
