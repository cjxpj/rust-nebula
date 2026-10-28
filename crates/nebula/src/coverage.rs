//! 词库测试的行覆盖率收集。
//!
//! 只在显式调用 begin() 后记录执行到的源码行，默认零开销；记录按线程隔离，
//! 因为测试运行器为每条测试单独启动子进程。可执行行按解析后的词条文本与源码
//! 逐行匹配，导入库/内置库的行不会混入被测文件。

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::model::{BuildDic, BuildValue};

/// 单次测试最多记录的不同行数，防止异常输入撑大内存。
pub const MAX_COVERAGE_LINES: usize = 1_000_000;

static ENABLED: AtomicBool = AtomicBool::new(false);

thread_local! {
    static HITS: RefCell<BTreeMap<i64, u64>> = const { RefCell::new(BTreeMap::new()) };
}

/// 开始一次覆盖率收集；会清空当前线程已有的命中记录。
pub fn begin() {
    HITS.with(|h| h.borrow_mut().clear());
    ENABLED.store(true, Ordering::Relaxed);
}

/// 结束收集并返回 行号 -> 命中次数。
pub fn finish() -> BTreeMap<i64, u64> {
    ENABLED.store(false, Ordering::Relaxed);
    HITS.with(|h| std::mem::take(&mut *h.borrow_mut()))
}

/// 当前线程是否正在收集覆盖率。
pub fn is_active() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// 记录一条语句执行。owner 非空表示来自库依赖，不计入主词库覆盖率。
pub fn hit(owner: Option<&str>, line: i64) {
    if line <= 0 || owner.is_some() || !ENABLED.load(Ordering::Relaxed) {
        return;
    }
    HITS.with(|h| {
        let mut h = h.borrow_mut();
        if h.len() >= MAX_COVERAGE_LINES && !h.contains_key(&line) {
            return;
        }
        let slot = h.entry(line).or_insert(0);
        *slot = slot.saturating_add(1);
    });
}

/// 主词库中所有可执行语句的源码行号（不含 [测试] 等词条头）。
pub fn executable_lines(data: &BuildValue, source: &str) -> BTreeSet<i64> {
    let source_lines: Vec<&str> = source.lines().collect();
    let mut out = BTreeSet::new();
    for entry in &data.dic {
        add_entry(entry, &source_lines, &mut out);
    }
    for list in data.dic_funcs.values() {
        for entry in list {
            add_entry(entry, &source_lines, &mut out);
        }
    }
    for class in data.class.values() {
        for list in class.dic_funcs.values() {
            for entry in list {
                add_entry(entry, &source_lines, &mut out);
            }
        }
    }
    out
}

fn add_entry(entry: &BuildDic, source_lines: &[&str], out: &mut BTreeSet<i64>) {
    if entry.owner.is_some() {
        return;
    }
    for (line, text) in entry.line_nums.iter().zip(entry.text.iter()) {
        if *line <= 0 {
            continue;
        }
        let Some(actual) = source_lines.get((*line - 1) as usize) else {
            continue;
        };
        if actual.trim() == text.trim() {
            out.insert(*line);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inactive_hits_are_ignored() {
        assert!(finish().is_empty());
        hit(None, 3);
        assert!(finish().is_empty());
    }

    #[test]
    fn only_main_owner_lines_are_collected() {
        begin();
        hit(None, 2);
        hit(None, 2);
        hit(Some("库"), 3);
        hit(None, -1);
        let hits = finish();
        assert_eq!(hits.get(&2), Some(&2));
        assert!(!hits.contains_key(&3));
        assert!(!is_active());
    }
}
