//! Redis 内置函数回归：用进程内最小 RESP2 服务端验证连接、读写、错误分类与失败默认值。
#![cfg(feature = "redis")]

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;

use nebula::{dic_run, init, NebulaDic};

#[derive(Default)]
struct Store {
    strings: HashMap<String, String>,
    hashes: HashMap<String, HashMap<String, String>>,
    lists: HashMap<String, Vec<String>>,
    sets: HashMap<String, Vec<String>>,
    zsets: HashMap<String, Vec<(String, f64)>>,
}

impl Store {
    fn kind(&self, key: &str) -> &'static str {
        if self.strings.contains_key(key) {
            "string"
        } else if self.hashes.contains_key(key) {
            "hash"
        } else if self.lists.contains_key(key) {
            "list"
        } else if self.sets.contains_key(key) {
            "set"
        } else if self.zsets.contains_key(key) {
            "zset"
        } else {
            "none"
        }
    }

    fn clear_key(&mut self, key: &str) {
        self.strings.remove(key);
        self.hashes.remove(key);
        self.lists.remove(key);
        self.sets.remove(key);
        self.zsets.remove(key);
    }

    fn delete(&mut self, key: &str) -> bool {
        let existed = self.kind(key) != "none";
        self.clear_key(key);
        existed
    }

    fn all_keys(&self) -> Vec<String> {
        let mut keys: Vec<String> = self
            .strings
            .keys()
            .chain(self.hashes.keys())
            .chain(self.lists.keys())
            .chain(self.sets.keys())
            .chain(self.zsets.keys())
            .cloned()
            .collect();
        keys.sort();
        keys.dedup();
        keys
    }

    fn size(&self) -> usize {
        self.all_keys().len()
    }
}

fn read_command(reader: &mut BufReader<TcpStream>) -> Option<Vec<String>> {
    let mut line = String::new();
    if reader.read_line(&mut line).ok()? == 0 {
        return None;
    }
    let line = line.trim_end();
    let n: usize = line.strip_prefix('*')?.parse().ok()?;
    let mut args = Vec::with_capacity(n);
    for _ in 0..n {
        let mut hdr = String::new();
        reader.read_line(&mut hdr).ok()?;
        let hdr = hdr.trim_end();
        let len: usize = hdr.strip_prefix('$')?.parse().ok()?;
        let mut buf = vec![0u8; len + 2];
        reader.read_exact(&mut buf).ok()?;
        buf.truncate(len);
        args.push(String::from_utf8_lossy(&buf).into_owned());
    }
    Some(args)
}

fn simple(w: &mut TcpStream, text: &str) -> std::io::Result<()> {
    write!(w, "+{text}\r\n")
}

fn integer(w: &mut TcpStream, n: i64) -> std::io::Result<()> {
    write!(w, ":{n}\r\n")
}

fn bulk(w: &mut TcpStream, text: Option<&str>) -> std::io::Result<()> {
    match text {
        Some(s) => {
            write!(w, "${}\r\n", s.len())?;
            w.write_all(s.as_bytes())?;
            w.write_all(b"\r\n")
        }
        None => w.write_all(b"$-1\r\n"),
    }
}

fn array(w: &mut TcpStream, items: &[String]) -> std::io::Result<()> {
    write!(w, "*{}\r\n", items.len())?;
    for item in items {
        bulk(w, Some(item))?;
    }
    Ok(())
}

fn wrongtype(w: &mut TcpStream) -> std::io::Result<()> {
    w.write_all(b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n")
}

fn glob_match(pattern: &str, text: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == text;
    }
    let mut rest = text;
    if let Some(first) = parts.first() {
        if !rest.starts_with(first) {
            return false;
        }
        rest = &rest[first.len()..];
    }
    for (i, part) in parts.iter().enumerate().skip(1) {
        if i == parts.len() - 1 {
            return rest.ends_with(part);
        }
        match rest.find(part) {
            Some(idx) => rest = &rest[idx + part.len()..],
            None => return false,
        }
    }
    true
}

fn slice_indices(len: usize, start: i64, stop: i64) -> Option<(usize, usize)> {
    if len == 0 {
        return None;
    }
    let len_i = len as i64;
    let mut start = if start < 0 { start + len_i } else { start };
    let mut stop = if stop < 0 { stop + len_i } else { stop };
    start = start.max(0);
    stop = stop.min(len_i - 1);
    if start > stop || start >= len_i {
        None
    } else {
        Some((start as usize, stop as usize + 1))
    }
}

fn handle(
    w: &mut TcpStream,
    store: &Arc<Mutex<Store>>,
    cmd: &str,
    args: &[String],
) -> std::io::Result<()> {
    match cmd {
        "PING" => simple(w, "PONG"),
        "AUTH" | "SELECT" | "CLIENT" => simple(w, "OK"),
        "SET" => {
            let key = &args[1];
            let val = &args[2];
            let mut s = store.lock().unwrap();
            s.clear_key(key);
            s.strings.insert(key.clone(), val.clone());
            simple(w, "OK")
        }
        "GET" => {
            let key = &args[1];
            let s = store.lock().unwrap();
            let kind = s.kind(key);
            if kind != "none" && kind != "string" {
                return wrongtype(w);
            }
            bulk(w, s.strings.get(key).map(String::as_str))
        }
        "DEL" => {
            let mut s = store.lock().unwrap();
            let mut n = 0i64;
            for key in &args[1..] {
                if s.delete(key) {
                    n += 1;
                }
            }
            integer(w, n)
        }
        "EXISTS" => {
            let s = store.lock().unwrap();
            integer(w, i64::from(s.kind(&args[1]) != "none"))
        }
        "INCRBY" => {
            let key = &args[1];
            let step: i64 = args[2].parse().unwrap_or(0);
            let mut s = store.lock().unwrap();
            let kind = s.kind(key);
            if kind != "none" && kind != "string" {
                return wrongtype(w);
            }
            let cur: i64 = s
                .strings
                .get(key)
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            let next = cur + step;
            s.strings.insert(key.clone(), next.to_string());
            integer(w, next)
        }
        "DECRBY" => {
            let key = &args[1];
            let step: i64 = args[2].parse().unwrap_or(0);
            let mut s = store.lock().unwrap();
            let kind = s.kind(key);
            if kind != "none" && kind != "string" {
                return wrongtype(w);
            }
            let cur: i64 = s
                .strings
                .get(key)
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            let next = cur - step;
            s.strings.insert(key.clone(), next.to_string());
            integer(w, next)
        }
        "TYPE" => {
            let s = store.lock().unwrap();
            simple(w, s.kind(&args[1]))
        }
        "TTL" => {
            let s = store.lock().unwrap();
            integer(w, if s.kind(&args[1]) == "none" { -2 } else { -1 })
        }
        "EXPIRE" | "PERSIST" => {
            let s = store.lock().unwrap();
            integer(w, i64::from(s.kind(&args[1]) != "none"))
        }
        "DBSIZE" => {
            let s = store.lock().unwrap();
            integer(w, s.size() as i64)
        }
        "FLUSHDB" => {
            let mut s = store.lock().unwrap();
            *s = Store::default();
            simple(w, "OK")
        }
        "SCAN" => {
            let pattern = args
                .iter()
                .position(|a| a.eq_ignore_ascii_case("MATCH"))
                .and_then(|i| args.get(i + 1))
                .map(String::as_str)
                .unwrap_or("*");
            let s = store.lock().unwrap();
            let keys: Vec<String> = s
                .all_keys()
                .into_iter()
                .filter(|k| glob_match(pattern, k))
                .collect();
            write!(w, "*2\r\n")?;
            bulk(w, Some("0"))?;
            array(w, &keys)
        }
        "PUBLISH" => integer(w, 0),
        "HSET" => {
            let key = &args[1];
            let field = &args[2];
            let val = &args[3];
            let mut s = store.lock().unwrap();
            let kind = s.kind(key);
            if kind != "none" && kind != "hash" {
                return wrongtype(w);
            }
            s.hashes
                .entry(key.clone())
                .or_default()
                .insert(field.clone(), val.clone());
            integer(w, 1)
        }
        "HGET" => {
            let key = &args[1];
            let s = store.lock().unwrap();
            let kind = s.kind(key);
            if kind != "none" && kind != "hash" {
                return wrongtype(w);
            }
            bulk(
                w,
                s.hashes
                    .get(key)
                    .and_then(|h| h.get(&args[2]))
                    .map(String::as_str),
            )
        }
        "HGETALL" => {
            let key = &args[1];
            let s = store.lock().unwrap();
            let kind = s.kind(key);
            if kind != "none" && kind != "hash" {
                return wrongtype(w);
            }
            let mut out = Vec::new();
            if let Some(h) = s.hashes.get(key) {
                for (k, v) in h {
                    out.push(k.clone());
                    out.push(v.clone());
                }
            }
            array(w, &out)
        }
        "HDEL" | "HEXISTS" | "HLEN" | "HKEYS" => {
            let key = &args[1];
            let mut s = store.lock().unwrap();
            let kind = s.kind(key);
            if kind != "none" && kind != "hash" {
                return wrongtype(w);
            }
            match cmd {
                "HDEL" => {
                    let mut n = 0i64;
                    if let Some(h) = s.hashes.get_mut(key) {
                        for field in &args[2..] {
                            if h.remove(field).is_some() {
                                n += 1;
                            }
                        }
                    }
                    integer(w, n)
                }
                "HEXISTS" => {
                    let hit = s
                        .hashes
                        .get(key)
                        .map(|h| h.contains_key(&args[2]))
                        .unwrap_or(false);
                    integer(w, i64::from(hit))
                }
                "HLEN" => {
                    let n = s.hashes.get(key).map(|h| h.len()).unwrap_or(0);
                    integer(w, n as i64)
                }
                _ => {
                    let keys: Vec<String> = s
                        .hashes
                        .get(key)
                        .map(|h| h.keys().cloned().collect())
                        .unwrap_or_default();
                    array(w, &keys)
                }
            }
        }
        "LPUSH" | "RPUSH" => {
            let key = &args[1];
            let mut s = store.lock().unwrap();
            let kind = s.kind(key);
            if kind != "none" && kind != "list" {
                return wrongtype(w);
            }
            let list = s.lists.entry(key.clone()).or_default();
            for v in &args[2..] {
                if cmd == "LPUSH" {
                    list.insert(0, v.clone());
                } else {
                    list.push(v.clone());
                }
            }
            integer(w, list.len() as i64)
        }
        "LPOP" | "RPOP" => {
            let key = &args[1];
            let mut s = store.lock().unwrap();
            let kind = s.kind(key);
            if kind != "none" && kind != "list" {
                return wrongtype(w);
            }
            let popped = s.lists.get_mut(key).and_then(|list| {
                if cmd == "LPOP" {
                    if list.is_empty() {
                        None
                    } else {
                        Some(list.remove(0))
                    }
                } else {
                    list.pop()
                }
            });
            bulk(w, popped.as_deref())
        }
        "LRANGE" => {
            let key = &args[1];
            let s = store.lock().unwrap();
            let kind = s.kind(key);
            if kind != "none" && kind != "list" {
                return wrongtype(w);
            }
            let list = s.lists.get(key).map(Vec::as_slice).unwrap_or(&[]);
            let start: i64 = args[2].parse().unwrap_or(0);
            let stop: i64 = args[3].parse().unwrap_or(-1);
            let out: Vec<String> = match slice_indices(list.len(), start, stop) {
                Some((a, b)) => list[a..b].to_vec(),
                None => Vec::new(),
            };
            array(w, &out)
        }
        "LLEN" => {
            let key = &args[1];
            let s = store.lock().unwrap();
            let kind = s.kind(key);
            if kind != "none" && kind != "list" {
                return wrongtype(w);
            }
            integer(w, s.lists.get(key).map(|l| l.len()).unwrap_or(0) as i64)
        }
        "SADD" | "SREM" => {
            let key = &args[1];
            let mut s = store.lock().unwrap();
            let kind = s.kind(key);
            if kind != "none" && kind != "set" {
                return wrongtype(w);
            }
            let set = s.sets.entry(key.clone()).or_default();
            let mut n = 0i64;
            for m in &args[2..] {
                if cmd == "SADD" {
                    if !set.contains(m) {
                        set.push(m.clone());
                        n += 1;
                    }
                } else if let Some(pos) = set.iter().position(|x| x == m) {
                    set.remove(pos);
                    n += 1;
                }
            }
            integer(w, n)
        }
        "SMEMBERS" | "SCARD" | "SISMEMBER" => {
            let key = &args[1];
            let s = store.lock().unwrap();
            let kind = s.kind(key);
            if kind != "none" && kind != "set" {
                return wrongtype(w);
            }
            let set = s.sets.get(key);
            match cmd {
                "SMEMBERS" => array(w, set.map(Vec::as_slice).unwrap_or(&[])),
                "SCARD" => integer(w, set.map(|x| x.len()).unwrap_or(0) as i64),
                _ => {
                    let hit = set
                        .map(|x| x.iter().any(|m| m == &args[2]))
                        .unwrap_or(false);
                    integer(w, i64::from(hit))
                }
            }
        }
        "ZADD" => {
            let key = &args[1];
            let score: f64 = args[2].parse().unwrap_or(0.0);
            let member = &args[3];
            let mut s = store.lock().unwrap();
            let kind = s.kind(key);
            if kind != "none" && kind != "zset" {
                return wrongtype(w);
            }
            let z = s.zsets.entry(key.clone()).or_default();
            let added = if let Some(item) = z.iter_mut().find(|(m, _)| m == member) {
                item.1 = score;
                0
            } else {
                z.push((member.clone(), score));
                1
            };
            integer(w, added)
        }
        "ZREM" => {
            let key = &args[1];
            let mut s = store.lock().unwrap();
            let kind = s.kind(key);
            if kind != "none" && kind != "zset" {
                return wrongtype(w);
            }
            let mut n = 0i64;
            if let Some(z) = s.zsets.get_mut(key) {
                for member in &args[2..] {
                    if let Some(pos) = z.iter().position(|(m, _)| m == member) {
                        z.remove(pos);
                        n += 1;
                    }
                }
            }
            integer(w, n)
        }
        "ZSCORE" => {
            let key = &args[1];
            let s = store.lock().unwrap();
            let kind = s.kind(key);
            if kind != "none" && kind != "zset" {
                return wrongtype(w);
            }
            let score = s
                .zsets
                .get(key)
                .and_then(|z| z.iter().find(|(m, _)| m == &args[2]))
                .map(|(_, score)| score.to_string());
            bulk(w, score.as_deref())
        }
        "ZRANGE" => {
            let key = &args[1];
            let s = store.lock().unwrap();
            let kind = s.kind(key);
            if kind != "none" && kind != "zset" {
                return wrongtype(w);
            }
            let mut z = s.zsets.get(key).cloned().unwrap_or_default();
            z.sort_by(|a, b| {
                a.1.partial_cmp(&b.1)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| a.0.cmp(&b.0))
            });
            let start: i64 = args[2].parse().unwrap_or(0);
            let stop: i64 = args[3].parse().unwrap_or(-1);
            let with_scores = args.iter().any(|a| a.eq_ignore_ascii_case("WITHSCORES"));
            let mut out = Vec::new();
            if let Some((a, b)) = slice_indices(z.len(), start, stop) {
                for (member, score) in &z[a..b] {
                    out.push(member.clone());
                    if with_scores {
                        out.push(score.to_string());
                    }
                }
            }
            array(w, &out)
        }
        "ZCARD" => {
            let key = &args[1];
            let s = store.lock().unwrap();
            let kind = s.kind(key);
            if kind != "none" && kind != "zset" {
                return wrongtype(w);
            }
            integer(w, s.zsets.get(key).map(|z| z.len()).unwrap_or(0) as i64)
        }
        _ => {
            write!(w, "-ERR unknown command '{}'\r\n", args[0])
        }
    }
}

fn serve(stream: TcpStream, store: Arc<Mutex<Store>>) {
    let Ok(reader_stream) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(reader_stream);
    let mut writer = stream;
    while let Some(args) = read_command(&mut reader) {
        if args.is_empty() {
            continue;
        }
        let cmd = args[0].to_ascii_uppercase();
        if handle(&mut writer, &store, &cmd, &args).is_err() {
            break;
        }
    }
}

fn start_fake_redis() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let store = Arc::new(Mutex::new(Store::default()));
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else {
                continue;
            };
            let store = Arc::clone(&store);
            thread::spawn(move || serve(stream, store));
        }
    });
    port
}

fn run(src: &str) -> String {
    init();
    let dic = NebulaDic::from_text("redis_test.n", src);
    dic_run(&dic, "main")
}

#[test]
fn redis_connection_methods_round_trip() {
    let port = start_fake_redis();
    let src = format!(
        r#"[f]main
连接:$创建redis 127.0.0.1:{port}$
ping:$连接.PING$
$连接.设置 名字 甲$
名字:$连接.获取 名字$
$连接.增加 计数 2$
计数:$连接.增加 计数 3$
$连接.哈希设置 用户 名字 乙$
哈希:$连接.哈希获取 用户 名字$
全部:$连接.哈希全部 用户$
$连接.列表左推 队列 a b$
列表:$连接.列表范围 队列 0 -1$
$连接.集合添加 标签 x y$
集合:$连接.集合成员 标签$
$连接.有序添加 分数 1.5 a$
有序:$连接.有序范围 分数 0 -1 true$
分数:$连接.有序分数 分数 a$
键列表:$连接.键列表
try=错:
    $连接.获取 队列$
结束
错误:%错.类型%
关闭:$连接.关闭$
连接2:$打开数据库 "redis" "127.0.0.1:{port}"$
名字2:$连接2.获取 名字$
ping=%ping%|名字=%名字%|计数=%计数%|哈希=%哈希%|全部=%全部%|列表=%列表%|集合=%集合%|有序=%有序%|分数=%分数%|错误=%错误%|关闭=%关闭%|名字2=%名字2%|键列表=%键列表%"#
    );
    let out = run(&src);
    assert!(out.contains("ping=true"), "{out}");
    assert!(out.contains("名字=甲"), "{out}");
    assert!(out.contains("计数=5"), "{out}");
    assert!(out.contains("哈希=乙"), "{out}");
    assert!(out.contains(r#"全部={"名字":"乙"}"#), "{out}");
    assert!(
        out.contains(r#"列表=["b","a"]"#) || out.contains(r#"列表=["a","b"]"#),
        "{out}"
    );
    assert!(out.contains(r#"集合=["x","y"]"#), "{out}");
    assert!(out.contains(r#"有序=[{"成员":"a","分数":1.5}]"#), "{out}");
    assert!(out.contains("分数=1.5"), "{out}");
    assert!(out.contains("错误=类型错误"), "{out}");
    assert!(out.contains("关闭=true"), "{out}");
    assert!(out.contains("名字2=甲"), "{out}");
    assert!(out.contains(r#""名字""#), "{out}");
}

#[test]
fn redis_open_failure_returns_default() {
    let out = run(
        r#"[f]main
连接:$打开数据库 "redis" "127.0.0.1:1" "失败默认"$
=结果=%连接%"#,
    );
    assert!(out.contains("结果=失败默认"), "{out}");
}

#[test]
fn closed_connection_reports_missing_handle() {
    let port = start_fake_redis();
    let src = format!(
        r#"[f]main
连接:$创建redis 127.0.0.1:{port}$
关闭:$连接.关闭$
try=错:
    $连接.获取 名字$
结束
错误类型:%错.类型%
错误信息:%错.信息%
关闭=%关闭%|错误=%错误类型%|%错误信息%"#
    );
    let out = run(&src);
    assert!(out.contains("关闭=true|错误=数据库|未找到Redis连接"), "{out}");
}
