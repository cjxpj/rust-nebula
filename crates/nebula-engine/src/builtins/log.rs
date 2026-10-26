use super::reg;
use crate::value::Value;

pub fn register() {
    reg("日志", 2, false, |d| {
        let text = d.inputs.string(1).replace("\\n", "\n");
        match d.inputs.string_default(2, "成功").as_str() {
            "失败" => eprintln!("{}", text),
            _ => println!("{}", text),
        }
        Ok(Value::Str(String::new()))
    });

    reg("打印", 1, true, |d| {
        let parts: Vec<String> = d.inputs.list[1..]
            .iter()
            .map(crate::util::any_to_string)
            .collect();
        println!("{}", parts.join(" "));
        Ok(Value::Str(String::new()))
    });
}
