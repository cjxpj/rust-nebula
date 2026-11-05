//! 调试：打印插件目录里每个词库的段落与触发词。
//!
//! ```bash
//! cargo run --example keys -- ../server/nebula                    # 插件根目录：逐个插件打印
//! cargo run --example keys -- ../server/nebula/连锁砍树           # 单个插件目录（合并全部 .n）
//! cargo run --example keys -- ../server/nebula/示例/main.n        # 单个词库文件
//! ```

use std::path::{Path, PathBuf};

fn main() {
    let path = PathBuf::from(
        std::env::args()
            .nth(1)
            .unwrap_or_else(|| "../server/nebula".to_string()),
    );

    let mut targets: Vec<(String, PathBuf)> = Vec::new();
    if path.join("main.n").is_file() {
        // 直接给了单个插件目录：按插件目录合并全部 .n。
        targets.push((path.display().to_string(), path));
    } else if path.is_dir() {
        // 顶层是插件根目录：每个子文件夹一个插件。
        let mut dirs: Vec<PathBuf> = std::fs::read_dir(&path)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        dirs.sort();
        for dir in dirs {
            let name = dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
            if name.starts_with('.') || name.starts_with('_') {
                println!("跳过（已禁用）：{name}");
                continue;
            }
            if dir.join("main.n").is_file() {
                targets.push((name, dir));
                continue;
            }
            let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_file() && p.extension().is_some_and(|x| x == "n"))
                .collect();
            files.sort();
            if files.len() == 1 {
                targets.push((name, files.remove(0)));
            } else {
                println!("插件 {name}：需要 main.n（当前 {} 个 .n 文件）", files.len());
            }
        }
        if targets.is_empty() {
            println!("{} 下没有可调试的插件词库", path.display());
        }
    } else {
        targets.push((path.display().to_string(), path));
    }

    for (name, file) in targets {
        println!("\n=== 插件 {name} · {} ===", file.display());
        dump(&file);
    }
}

fn dump(path: &Path) {
    let dic = if path.is_dir() {
        let main = path.join("main.n");
        match nebula::imports::build_dic_from_dir(path) {
            Ok(build) => nebula::NebulaDic::from_build_value(&main.to_string_lossy(), build),
            Err(e) => {
                eprintln!("load failed: {e}");
                return;
            }
        }
    } else {
        match nebula::NebulaDic::from_file(&path.to_string_lossy()) {
            Ok(d) => d,
            Err(e) => {
                eprintln!("load failed: {e}");
                return;
            }
        }
    };
    let mut sections: Vec<&String> = dic.data.dic_funcs.keys().collect();
    sections.sort();
    for section in sections {
        let triggers: Vec<&str> = dic.data.dic_funcs[section]
            .iter()
            .map(|e| e.trigger.as_str())
            .collect();
        println!("[{section}] => {triggers:?}");
    }
    let plain: Vec<&str> = dic.data.dic.iter().map(|e| e.trigger.as_str()).collect();
    if !plain.is_empty() {
        println!("[触发词] => {plain:?}");
    }
}
