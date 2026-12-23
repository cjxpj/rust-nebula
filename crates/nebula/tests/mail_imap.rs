use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nebula_mail_{}_{}_{}",
        tag,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn slash(path: &std::path::Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn mail(subject: &str, body: &str) -> Vec<u8> {
    let subject = format!(
        "=?UTF-8?B?{}?=",
        nebula::base::util::base64_encode(subject.as_bytes())
    );
    format!(
        "From: =?UTF-8?B?{}?= <a@example.com>\r\nTo: b@example.com\r\nSubject: {}\r\nDate: Sat, 6 Dec 2026 10:00:00 +0800\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: 8bit\r\n\r\n{}\r\n",
        nebula::base::util::base64_encode("张三".as_bytes()),
        subject,
        body
    )
    .into_bytes()
}

/// 最小 IMAP 服务器：只实现测试需要的 CAPABILITY / LOGIN / SELECT / SEARCH / FETCH / LOGOUT。
fn spawn_fake_imap(messages: Arc<Mutex<Vec<Vec<u8>>>>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(stream) = conn else { break };
            let msgs = messages.clone();
            std::thread::spawn(move || serve(stream, msgs));
        }
    });
    port
}

fn serve(stream: TcpStream, messages: Arc<Mutex<Vec<Vec<u8>>>>) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut writer = stream;
    writer.write_all(b"* OK fake imap ready\r\n").unwrap();
    let _ = writer.flush();
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            continue;
        }
        let (tag, cmd) = trimmed.split_once(' ').unwrap_or((trimmed, ""));
        let upper = cmd.to_ascii_uppercase();
        if upper.starts_with("CAPABILITY") {
            let _ = writer.write_all(b"* CAPABILITY IMAP4rev1 AUTH=PLAIN\r\n");
            write_tag(&mut writer, tag, "OK", "CAPABILITY completed");
        } else if upper.starts_with("LOGIN") {
            write_tag(&mut writer, tag, "OK", "LOGIN completed");
        } else if upper.starts_with("SELECT") {
            let count = messages.lock().unwrap().len();
            let _ = writer.write_all(
                format!(
                    "* {} EXISTS\r\n* OK [UIDVALIDITY 1] UIDs valid\r\n* OK [UIDNEXT {}] Predicted next UID\r\n",
                    count,
                    count + 1
                )
                .as_bytes(),
            );
            write_tag(&mut writer, tag, "OK", "[READ-WRITE] SELECT completed");
        } else if upper.starts_with("UID SEARCH") {
            let query = cmd["UID SEARCH".len()..].trim();
            let count = messages.lock().unwrap().len();
            let uids: Vec<usize> = if query.eq_ignore_ascii_case("ALL") {
                (1..=count).collect()
            } else {
                let query = query.strip_prefix("UID ").unwrap_or(query);
                let start = query
                    .split(':')
                    .next()
                    .unwrap_or("1")
                    .parse::<usize>()
                    .unwrap_or(1);
                (start..=count).collect()
            };
            let list = uids
                .iter()
                .map(|u| u.to_string())
                .collect::<Vec<_>>()
                .join(" ");
            if list.is_empty() {
                let _ = writer.write_all(b"* SEARCH\r\n");
            } else {
                let _ = writer.write_all(format!("* SEARCH {}\r\n", list).as_bytes());
            }
            write_tag(&mut writer, tag, "OK", "SEARCH completed");
        } else if upper.starts_with("UID FETCH") {
            let rest = &cmd["UID FETCH".len()..];
            let uid = rest
                .split_whitespace()
                .next()
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(0);
            let raw = messages.lock().unwrap().get(uid.saturating_sub(1)).cloned();
            match raw {
                Some(raw) => {
                    let _ = writer.write_all(
                        format!("* 1 FETCH (UID {} BODY[] {{{}}}\r\n", uid, raw.len()).as_bytes(),
                    );
                    let _ = writer.write_all(&raw);
                    let _ = writer.write_all(b")\r\n");
                    write_tag(&mut writer, tag, "OK", "FETCH completed");
                }
                None => write_tag(&mut writer, tag, "NO", "no such message"),
            }
        } else if upper.starts_with("LOGOUT") {
            let _ = writer.write_all(b"* BYE bye\r\n");
            write_tag(&mut writer, tag, "OK", "LOGOUT completed");
            break;
        } else {
            write_tag(&mut writer, tag, "BAD", "unsupported");
        }
    }
}

fn write_tag(writer: &mut TcpStream, tag: &str, status: &str, text: &str) {
    let _ = write!(writer, "{} {} {}\r\n", tag, status, text);
    let _ = writer.flush();
}

#[test]
fn imap_receive_returns_latest_mail_json() {
    nebula::init();
    let messages = Arc::new(Mutex::new(vec![
        mail("旧邮件", "旧内容"),
        mail("测试邮件", "你好，世界"),
    ]));
    let port = spawn_fake_imap(messages);
    let base = temp_dir("receive");
    let out = base.join("out.json");
    let src = format!(
        "\n[f]main\n收:$创建邮件 127.0.0.1 {} user pass$\n列表:$收.接收 1$\n$写文件 {} %列表%$\n",
        port,
        slash(&out)
    );
    let dic = nebula::NebulaDic::from_text("mail_receive.n", &src);
    nebula::dic_run(&dic, "main");

    let text = fs::read_to_string(&out).unwrap();
    assert!(
        text.contains("\"主题\":\"测试邮件\""),
        "未取到最新邮件：{text}"
    );
    assert!(!text.contains("旧邮件"), "不应返回更早的邮件：{text}");
    assert!(text.contains("你好，世界"), "未解析正文：{text}");
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn imap_listen_runs_callback_for_new_mail() {
    nebula::init();
    let messages = Arc::new(Mutex::new(vec![mail("旧邮件", "旧内容")]));
    let port = spawn_fake_imap(messages.clone());
    let base = temp_dir("listen");
    let out = base.join("new.json");
    let src = format!(
        "\n[函数]新邮件 邮件\n$写文件 {} %邮件%$\n\n[f]main\n收:$创建邮件 127.0.0.1 {} user pass$\n$收.监听 %函数@新邮件% 1$\n$延迟 3000$\n$收.停止监听$\n",
        slash(&out),
        port
    );
    let dic = nebula::NebulaDic::from_text("mail_listen.n", &src);
    let runner = std::thread::spawn(move || nebula::dic_run(&dic, "main"));

    // 等第一次轮询完成基线后，再投递一封新邮件。
    std::thread::sleep(Duration::from_millis(600));
    messages.lock().unwrap().push(mail("新邮件", "新内容"));
    let main_out = runner.join().unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    while !out.is_file() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(out.is_file(), "监听没有触发回调；主词库输出：{main_out:?}");
    let text = fs::read_to_string(&out).unwrap();
    assert!(text.contains("\"主题\":\"新邮件\""), "回调邮件不对：{text}");
    assert!(
        !text.contains("旧邮件"),
        "启动前的旧邮件不应触发回调：{text}"
    );
    let _ = fs::remove_dir_all(&base);
}
