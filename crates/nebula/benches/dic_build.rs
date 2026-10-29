//! 词库解析/编译基准：小/中等规模词库的 build_dic、from_text、from_file。
//!
//! 样本由本文件程序化生成，不读取仓库外的文件；from_file 写临时目录并在结束时清理。

mod support;

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use nebula::parser::build_dic;
use nebula::{dic_run, NebulaDic};

const SMALL_FUNCS: usize = 4;
const MEDIUM_FUNCS: usize = 40;

/// 生成含 `funcs` 个函数的词库行；函数体含赋值、算术、条件块与返回值。
fn sample_lines(funcs: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::with_capacity(funcs * 12 + 8);
    lines.push(String::new());
    for i in 0..funcs {
        lines.push(format!("[函数]算术{i}(参数1,参数2)"));
        lines.push("和:[%参数1%+%参数2%]".to_string());
        lines.push("积:[%参数1%*%参数2%]".to_string());
        lines.push("如果:%和%==0:".to_string());
        lines.push("    零".to_string());
        lines.push("否则:".to_string());
        lines.push("    [%和%+%积%]".to_string());
        lines.push(String::new());
    }
    lines.push("[f]main".to_string());
    lines.push("n:0".to_string());
    lines.push(format!("循环 i={funcs}:"));
    lines.push("    n+:1".to_string());
    lines.push("%n%".to_string());
    lines
}

struct TempDic {
    dir: PathBuf,
    path: String,
}

impl TempDic {
    fn new(text: &str) -> TempDic {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("nebula_bench_dic_{}_{}", std::process::id(), stamp));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("medium.n");
        std::fs::write(&path, text).unwrap();
        TempDic {
            dir,
            path: path.to_string_lossy().into_owned(),
        }
    }
}

impl Drop for TempDic {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn main() {
    nebula::init();

    let small_lines = sample_lines(SMALL_FUNCS);
    let medium_lines = sample_lines(MEDIUM_FUNCS);
    let medium_text = medium_lines.join("\n");
    let temp = TempDic::new(&medium_text);

    // 冒烟：先确认样本能编译、能跑，再进入计时。
    let small = build_dic("bench_small.n", &small_lines);
    let small_funcs = small
        .dic_funcs
        .values()
        .flatten()
        .filter(|d| d.trigger.starts_with("算术"))
        .count();
    assert_eq!(small_funcs, SMALL_FUNCS);

    let medium = NebulaDic::from_text("bench_medium.n", &medium_text);
    assert_eq!(dic_run(&medium, "main"), MEDIUM_FUNCS.to_string());
    let from_file = NebulaDic::from_file(&temp.path).expect("from_file 应能读取临时词库");
    assert_eq!(dic_run(&from_file, "main"), MEDIUM_FUNCS.to_string());

    if support::test_mode() {
        println!(
            "[test] dic_build ok: small funcs={small_funcs}, medium funcs={MEDIUM_FUNCS}, main={}",
            MEDIUM_FUNCS
        );
        return;
    }

    let started = std::time::Instant::now();
    support::banner("dic_build", 4);
    support::measure("build_dic/small", || {
        build_dic("bench_small.n", &small_lines)
    });
    support::measure("build_dic/medium", || {
        build_dic("bench_medium.n", &medium_lines)
    });
    support::measure("from_text/medium", || {
        NebulaDic::from_text("bench_medium.n", &medium_text)
    });
    support::measure("from_file/medium", || {
        NebulaDic::from_file(&temp.path).expect("from_file 应能读取临时词库")
    });
    support::total(started);
}
