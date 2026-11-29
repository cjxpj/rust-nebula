//! SQLite 并发写压测：事务写吞吐、延迟分位、锁冲突错误分布与落盘一致性校验。
//!
//! 每个写入都是「插入一行 + 计数器 +1」的同一个事务，因此并发结束后可以验证
//! 表行数、计数器、按 writer 分组计数与 `pragma integrity_check` 是否完全一致；
//! 任何丢失写、重复写或半提交都会让校验失败。
//!
//! 用法：
//!   cargo bench -p nebula --bench sqlite_concurrency -- --writers 8 --seconds 15
//!   cargo bench -p nebula --bench sqlite_concurrency -- --writers 64 --seconds 30
//!   cargo bench -p nebula --bench sqlite_concurrency -- --db target/bench/my.db --json target/bench/sqlite.json

mod support;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::{Duration, Instant};

use nebula::{dic_run, NebulaDic};
use serde_json::{json, Value};
use support::load;

struct WorkerOut {
    id: usize,
    ok: u64,
    failed: u64,
    errors: BTreeMap<String, u64>,
    first_errors: Vec<String>,
    latency: load::Sampler,
    buckets: Vec<Vec<u32>>,
}

fn main() {
    let args = load::Args::parse();
    if args.flag("help") {
        println!("{}", usage());
        return;
    }

    load::banner("SQLite 并发写压测");

    let writers: usize = args.num("writers", 8).max(1);
    let seconds = args.num::<f64>("seconds", 10.0).max(0.5);
    let txns_per_round: usize = args.num("txns-per-round", 50).max(1);
    let json_out = args.opt("json");

    nebula::init();

    let db_arg = args
        .opt("db")
        .unwrap_or_else(|| "target/bench/sqlite-concurrency.db".to_string());
    let db = absolute(&db_arg);
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{db}{suffix}"));
    }
    if let Some(parent) = Path::new(&db).parent() {
        std::fs::create_dir_all(parent).expect("创建数据库目录失败");
    }

    let setup = format!(
        r#"[f]main
库:$打开数据库 "sqlite" "{db}"$
$库.执行 "create table bench(id integer primary key autoincrement, writer integer not null, payload text not null)"$
$库.执行 "create table counter(id integer primary key, n integer not null)"$
$库.执行 "insert into counter(id, n) values(1, 0)"$
=初始化完成"#
    );
    let setup_out = run_dic("setup.n", &setup);
    assert!(
        setup_out.contains("初始化完成"),
        "建表失败：{setup_out}"
    );

    println!(
        "数据库 {}  并发写 {}  时长 {:.1}s  每事务 2 次写  每轮 {} 事务",
        db, writers, seconds, txns_per_round
    );

    let total = Duration::from_secs_f64(seconds);
    let span = seconds.ceil() as usize + 2;
    let barrier = Arc::new(Barrier::new(writers));
    let ok_total = Arc::new(AtomicU64::new(0));
    let err_total = Arc::new(AtomicU64::new(0));
    let started = Instant::now();

    let mut handles = Vec::with_capacity(writers);
    for id in 0..writers {
        let db = db.clone();
        let barrier = Arc::clone(&barrier);
        let ok_total = Arc::clone(&ok_total);
        let err_total = Arc::clone(&err_total);
        handles.push(thread::spawn(move || {
            barrier.wait();
            let source = writer_source(&db, id, txns_per_round);
            let dic = NebulaDic::from_text(&format!("writer{id}.n"), &source);
            let mut out = WorkerOut {
                id,
                ok: 0,
                failed: 0,
                errors: BTreeMap::new(),
                first_errors: Vec::new(),
                latency: load::Sampler::new(),
                buckets: Vec::with_capacity(span),
            };
            let local_start = Instant::now();
            let deadline = local_start + total;
            while Instant::now() < deadline {
                let begin = Instant::now();
                let output = dic_run(&dic, "main");
                let us = begin.elapsed().as_micros().min(u32::MAX as u128) as u32;
                let sec = local_start.elapsed().as_secs() as usize;
                let successes: u64 = field(&output, "成功")
                    .and_then(|v| v.trim().parse().ok())
                    .unwrap_or(0);
                let failed_here = (txns_per_round as u64).saturating_sub(successes);
                out.ok += successes;
                out.failed += failed_here;
                ok_total.fetch_add(successes, Ordering::Relaxed);
                err_total.fetch_add(failed_here, Ordering::Relaxed);
                if successes > 0 {
                    // 一轮内共用一条连接，按每事务平摊耗时计入分位。
                    let per = (us / successes as u32).max(1);
                    load::push_bucket(&mut out.buckets, sec, per);
                    out.latency.push(per);
                }
                if failed_here > 0 {
                    let text = field(&output, "末错").unwrap_or("").to_string();
                    let kind = error_kind(&text);
                    *out.errors.entry(kind).or_insert(0) += failed_here;
                    if out.first_errors.len() < 4 && !text.is_empty() {
                        out.first_errors.push(text.chars().take(160).collect());
                    }
                }
            }
            out
        }));
    }

    let mut samples = Vec::new();
    let rss_start = load::rss_mb();
    let mut rss_end = rss_start;
    let mut sec_idx = 0usize;
    let (mut prev_ok, mut prev_err) = (0u64, 0u64);
    while started.elapsed() < total {
        let sec = started.elapsed().as_secs() as usize;
        if sec > sec_idx {
            sec_idx = sec;
            let ok = ok_total.load(Ordering::Relaxed);
            let err = err_total.load(Ordering::Relaxed);
            let rss = load::rss_mb();
            rss_end = rss;
            println!(
                "[{:>3}s] 提交={:<8} 失败={:<5} rss={}",
                sec,
                ok - prev_ok,
                err - prev_err,
                rss.map(|v| format!("{v:.1}MB"))
                    .unwrap_or_else(|| "n/a".into())
            );
            samples.push(json!({
                "sec": sec,
                "ok": ok - prev_ok,
                "failed": err - prev_err,
                "rss_mb": rss.map(|v| (v * 10.0).round() / 10.0),
            }));
            prev_ok = ok;
            prev_err = err;
        }
        thread::sleep(Duration::from_millis(20));
    }

    let mut ok_sum = 0u64;
    let mut err_sum = 0u64;
    let mut errors: BTreeMap<String, u64> = BTreeMap::new();
    let mut latency = Vec::new();
    let mut buckets = Vec::new();
    let mut first_errors: Vec<String> = Vec::new();
    let mut per_writer_ok: BTreeMap<String, u64> = BTreeMap::new();
    for handle in handles {
        let out = handle.join().expect("写入线程 panic");
        ok_sum += out.ok;
        err_sum += out.failed;
        per_writer_ok.insert(out.id.to_string(), out.ok);
        for (kind, count) in out.errors {
            *errors.entry(kind).or_insert(0) += count;
        }
        latency.extend(out.latency.into_values());
        buckets.push(out.buckets);
        for text in out.first_errors {
            if first_errors.len() < 8 && !first_errors.contains(&text) {
                first_errors.push(text);
            }
        }
    }

    let wall = started.elapsed().as_secs_f64();
    let summary = load::summarize(latency);
    let ops_per_sec = if wall > 0.0 { ok_sum as f64 / wall } else { 0.0 };

    println!();
    println!(
        "提交 {}  失败 {}  吞吐 {:.1} 事务/s（耗时 {:.2}s）",
        ok_sum, err_sum, ops_per_sec, wall
    );
    summary.print();
    for (kind, count) in &errors {
        println!("失败分类 {kind}: {count}");
    }
    for text in &first_errors {
        println!("失败样例：{text}");
    }
    if let (Some(a), Some(b)) = (rss_start, rss_end) {
        println!("RSS {a:.1}MB → {b:.1}MB（{:+0.1}MB）", b - a);
    }

    let verify = verify(&db, &per_writer_ok);
    println!();
    println!("一致性校验：{}", if verify.passed { "PASS" } else { "FAIL" });
    println!(
        "  表行数 {}，计数器 {}，按 writer 分组一致={}，journal_mode={}，integrity_check={}",
        verify.rows, verify.counter, verify.per_writer_match, verify.journal_mode, verify.integrity
    );
    if !verify.passed {
        for (writer, ok) in &per_writer_ok {
            let rows = verify.grouped.get(writer).copied().unwrap_or(0);
            if rows != *ok {
                println!("  writer {writer}：本地成功 {ok}，落盘 {rows}，差 {:+}", rows as i64 - *ok as i64);
            }
        }
    }
    if !verify.passed {
        println!("  期望成功写入 {} 次；差异说明存在丢写、重复写或半提交。", ok_sum);
    }

    let merged = load::merge_buckets(&buckets, span);
    let latency_by_second: Vec<Value> = merged
        .iter()
        .enumerate()
        .filter(|(_, samples)| !samples.is_empty())
        .map(|(i, samples)| {
            let s = load::summarize(samples.clone());
            json!({
                "sec": i + 1,
                "count": s.count,
                "p50_us": s.p50_us,
                "p99_us": s.p99_us,
                "max_us": s.max_us,
            })
        })
        .collect();

    let report = json!({
        "scenario": "sqlite_concurrency",
        "started_at": chrono::Local::now().to_rfc3339(),
        "build": {
            "profile": if cfg!(debug_assertions) { "debug" } else { "bench" },
            "version": env!("CARGO_PKG_VERSION"),
        },
        "machine": {
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "cpus": std::thread::available_parallelism().map(|n| n.get()).unwrap_or(0),
        },
        "config": {
            "db": db,
            "writers": writers,
            "seconds": seconds,
            "writes_per_txn": 2,
            "txns_per_round": txns_per_round,
        },
        "result": {
            "ok": ok_sum,
            "failed": err_sum,
            "txn_per_sec": (ops_per_sec * 10.0).round() / 10.0,
            "wall_secs": (wall * 1000.0).round() / 1000.0,
            "latency_us": summary.to_json(),
            "error_kinds": errors,
            "first_errors": first_errors,
            "rss_mb": {
                "start": rss_start.map(|v| (v * 10.0).round() / 10.0),
                "end": rss_end.map(|v| (v * 10.0).round() / 10.0),
            },
        },
        "consistency": {
            "expected": ok_sum,
            "rows": verify.rows,
            "counter": verify.counter,
            "per_writer_match": verify.per_writer_match,
            "per_writer_ok": per_writer_ok,
            "per_writer_rows": verify.grouped,
            "journal_mode": verify.journal_mode,
            "integrity_check": verify.integrity,
            "passed": verify.passed,
        },
        "samples": samples,
        "latency_by_second": latency_by_second,
    });
    if let Some(path) = json_out {
        load::write_json(&path, &report);
    }

    if !verify.passed || ok_sum == 0 {
        std::process::exit(1);
    }
}

struct Verify {
    rows: u64,
    counter: u64,
    per_writer_match: bool,
    grouped: BTreeMap<String, u64>,
    journal_mode: String,
    integrity: String,
    passed: bool,
}

/// 停写后重新打开数据库，核对行数 / 计数器 / 分组计数 / 完整性。
fn verify(db: &str, per_writer_ok: &BTreeMap<String, u64>) -> Verify {
    let source = format!(
        r#"[f]main
库:$打开数据库 "sqlite" "{db}"$
模式:$库.查询 "pragma journal_mode"$
行:$库.查询 "select (select count(*) from bench) as rows, (select n from counter where id=1) as counter"$
分组:$库.查询 "select writer, count(*) as n from bench group by writer"$
完整:$库.查询 "pragma integrity_check"$
=模式%模式%|行%行%|分组%分组%|完整%完整%"#
    );
    let out = run_dic("verify.n", &source);
    let journal_mode = field(&out, "模式")
        .and_then(|text| serde_json::from_str::<Vec<Value>>(text).ok())
        .and_then(|rows| rows.first().cloned())
        .and_then(|row| row.get("journal_mode").and_then(|v| v.as_str()).map(str::to_string))
        .unwrap_or_else(|| "unknown".to_string());
    let counts = field(&out, "行")
        .and_then(|text| serde_json::from_str::<Vec<Value>>(text).ok())
        .and_then(|rows| rows.first().cloned());
    let rows = counts
        .as_ref()
        .and_then(|row| row.get("rows").and_then(Value::as_u64))
        .unwrap_or(0);
    let counter = counts
        .as_ref()
        .and_then(|row| row.get("counter").and_then(Value::as_u64))
        .unwrap_or(0);

    // 按 writer 分组计数必须与各写线程自己记的成功次数完全一致：
    // 多一行说明重复提交，少一行说明丢写，写错 writer 说明串号。
    let grouped: BTreeMap<String, u64> = field(&out, "分组")
        .and_then(|text| serde_json::from_str::<Vec<Value>>(text).ok())
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    let writer = row.get("writer").and_then(Value::as_u64)?;
                    let n = row.get("n").and_then(Value::as_u64)?;
                    Some((writer.to_string(), n))
                })
                .collect()
        })
        .unwrap_or_default();
    let expected_map: BTreeMap<String, u64> = per_writer_ok
        .iter()
        .filter(|(_, n)| **n > 0)
        .map(|(k, v)| (k.clone(), *v))
        .collect();
    let per_writer_match = grouped == expected_map;

    let integrity = field(&out, "完整")
        .and_then(|text| serde_json::from_str::<Vec<Value>>(text).ok())
        .map(|rows| {
            rows.iter()
                .any(|row| row.get("integrity_check") == Some(&json!("ok")))
        })
        .unwrap_or(false);

    let expected: u64 = per_writer_ok.values().sum();
    let passed = rows == expected && counter == expected && per_writer_match && integrity;
    Verify {
        rows,
        counter,
        per_writer_match,
        grouped,
        journal_mode,
        integrity: if integrity { "ok".into() } else { "failed".into() },
        passed,
    }
}

/// 取 `key`（可带一个 `=`）到下一个 `|` 之间的文本。
fn field<'a>(out: &'a str, key: &str) -> Option<&'a str> {
    let start = out.find(key)? + key.len();
    let rest = out[start..].strip_prefix('=').unwrap_or(&out[start..]);
    let end = rest.find('|').unwrap_or(rest.len());
    Some(rest[..end].trim())
}

fn error_kind(output: &str) -> String {
    let text = output.to_lowercase();
    if text.contains("database is locked") || text.contains("database table is locked") {
        "locked".into()
    } else if text.contains("busy") {
        "busy".into()
    } else if text.contains("readonly") || text.contains("read-only") {
        "readonly".into()
    } else if text.contains("foreign key") {
        "foreign_key".into()
    } else if text.contains("timeout") || text.contains("超时") {
        "timeout".into()
    } else {
        "other".into()
    }
}

/// 一轮 = 同一条连接上连续执行 N 个「插入 + 计数器 +1」事务；单个事务失败会回滚，
/// 因此每个成功事务在表里恰好留下 1 行、计数器恰好 +1，停写后可精确核对。
fn writer_source(db: &str, id: usize, rounds: usize) -> String {
    format!(
        r#"[f]main
库:$打开数据库 "sqlite" "{db}"$
成功:0
末错:
循环:i={rounds}
    try=错:
        $库.开始事务$
        $库.执行 "insert into bench(writer, payload) values({id}, 'payload')"$
        $库.执行 "update counter set n = n + 1 where id = 1"$
        $库.提交事务$
        成功+:1
    结束
    如果:%错%
        末错:%错.信息%
        try=略:
            $库.回滚事务$
        结束
    如果尾
结束
$库.关闭$
=成功%成功%|末错%末错%"#
    )
}

fn run_dic(name: &str, source: &str) -> String {
    let dic = NebulaDic::from_text(name, source);
    dic_run(&dic, "main")
}

fn absolute(path: &str) -> String {
    let p = PathBuf::from(path);
    let p = if p.is_absolute() {
        p
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(&p))
            .unwrap_or(p)
    };
    p.to_string_lossy().replace('\\', "/")
}

fn usage() -> &'static str {
    "SQLite 并发写压测（每事务：插入一行 + 计数器 +1）\n\
     \n\
     --writers <数>    并发写线程数，默认 8\n\
     --seconds <秒>    压测时长，默认 10\n\
     --txns-per-round <数> 每轮在同一连接上连续执行的事务数，默认 50\n\
     --db <路径>       数据库文件，默认 target/bench/sqlite-concurrency.db（每次重建）\n\
     --json <路径>     额外写出 JSON 报告（自动建父目录）\n\
     --help            显示本帮助"
}
