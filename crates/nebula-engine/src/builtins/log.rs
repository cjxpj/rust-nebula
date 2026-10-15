//! 日志类内置函数。

use super::reg;
use crate::value::Value;

pub fn register() {
    // 日志 <文本> [成功|失败]：成功走普通日志、失败走错误日志；返回空串。
    reg("日志", 2, false, |d| {
        let text = d.inputs.string(1).replace("\\n", "\n");
        match d.inputs.string_default(2, "成功").as_str() {
            "失败" => eprintln!("{}", text),
            _ => println!("{}", text),
        }
        Ok(Value::Str(String::new()))
    });

    // 打印 <...>：把参数以空格连接后打印；返回空串。
    reg("打印", 1, true, |d| {
        let parts: Vec<String> = d.inputs.list[1..]
            .iter()
            .map(crate::util::any_to_string)
            .collect();
        println!("{}", parts.join(" "));
        Ok(Value::Str(String::new()))
    });
}
