//! JSON 基准：serde_json 原生解析/序列化，以及词库内置 JSON解析/JSON美化。
//!
//! 样本在内存中生成（约 40 个对象），不读取仓库外文件；内置函数用例把
//! JSON 文本预先放进局部变量表 P，避免把约 5KB 文本嵌进词库源码。

mod support;

use std::sync::Arc;

use nebula::runner::dic_run_with_p;
use nebula::value::{Val, Value};
use nebula::NebulaDic;
use serde_json::{json, Value as J};

fn sample_json() -> J {
    let items: Vec<J> = (0..40)
        .map(|i| {
            json!({
                "id": i,
                "name": format!("项目-{i}"),
                "tags": ["alpha", "beta", "gamma"],
                "enabled": i % 2 == 0,
                "score": (i as f64) * 1.5,
                "meta": {
                    "group": format!("组-{}", i % 4),
                    "nested": [1, 2, 3],
                },
            })
        })
        .collect();
    json!({ "version": 1, "items": items })
}

fn parse_dic() -> NebulaDic {
    NebulaDic::from_text(
        "bench_json_parse.n",
        "\n[f]main\n名字:$JSON解析 %json% items.0.name$\n%名字%\n",
    )
}

fn pretty_dic() -> NebulaDic {
    NebulaDic::from_text(
        "bench_json_pretty.n",
        "\n[f]main\n美化:$JSON美化 %json%$\n$长度 %美化%$\n",
    )
}

fn seeded(json_text: &str) -> Arc<Val> {
    let p = Val::arc();
    p.set("json", Value::Str(json_text.to_string()));
    p
}

fn main() {
    nebula::init();

    let value = sample_json();
    let text = serde_json::to_string(&value).expect("样本应能序列化");
    assert!(text.len() > 4000, "JSON 样本过小：{}", text.len());

    let p = seeded(&text);
    let parse = parse_dic();
    let pretty = pretty_dic();

    let name = dic_run_with_p(&parse, "main", p.clone());
    assert_eq!(name, "项目-0", "JSON解析结果不符");
    let pretty_len: usize = dic_run_with_p(&pretty, "main", p.clone())
        .parse()
        .expect("JSON美化应输出长度");
    assert!(pretty_len > 1000, "美化输出过短：{pretty_len}");

    if support::test_mode() {
        println!(
            "[test] json ok: compact={} bytes, query={}, pretty={} bytes",
            text.len(),
            name,
            pretty_len
        );
        return;
    }

    let started = std::time::Instant::now();
    support::banner("json", 4);
    support::measure("json/serde_parse", || {
        serde_json::from_str::<J>(&text).expect("serde 解析")
    });
    support::measure("json/serde_stringify", || {
        serde_json::to_string(&value).expect("serde 序列化")
    });
    support::measure("json/builtin_parse_query", || {
        dic_run_with_p(&parse, "main", p.clone())
    });
    support::measure("json/builtin_pretty", || {
        dic_run_with_p(&pretty, "main", p.clone())
    });
    support::total(started);
}
