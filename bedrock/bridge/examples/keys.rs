//! 调试：打印词库的段落与触发词。
//! cargo run --example keys -- ../server/nebula/main.n

fn main() {
    let path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "../server/nebula/main.n".to_string());
    let dic = match nebula::NebulaDic::from_file(&path) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("load failed: {e}");
            return;
        }
    };
    for (section, entries) in dic.data.dic_funcs.iter() {
        let triggers: Vec<&str> = entries.iter().map(|e| e.trigger.as_str()).collect();
        println!("{section} => {triggers:?}");
    }
}
