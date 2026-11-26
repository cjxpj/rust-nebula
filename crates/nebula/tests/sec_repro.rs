//! 临时复现：Secluded 协议在 WS 回调 / Sync 派发路径上的栈溢出。
//! 跑通后删除，不作为长期测试保留。

use std::fs;
use std::path::{Path, PathBuf};

use nebula::{dic_run, init, NebulaDic};

fn temp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("nebula_sec_{}_{}", tag, std::process::id()));
    let _ = fs::remove_dir_all(&d);
    let _ = fs::create_dir_all(&d);
    d
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for e in fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let p = e.path();
        let dst = to.join(e.file_name());
        if p.is_dir() {
            copy_dir(&p, &dst);
        } else {
            fs::copy(&p, &dst).unwrap();
        }
    }
}

fn setup(tag: &str) -> PathBuf {
    let dir = temp_dir(tag);
    nebula::layout::set_app_dir(&dir.to_string_lossy());
    nebula::layout::set_program_dir(&dir.to_string_lossy());
    init();

    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../nebula-launcher/assets/pkg/Secluded机器人");
    copy_dir(&src, &dir.join("pkg/Secluded机器人"));

    // 账号词库目录 + 一条最简单的用户词库
    let dic = dir.join("private/bot/secluded/dic");
    fs::create_dir_all(&dic).unwrap();
    fs::write(
        dic.join("_测试.n"),
        "\n[系统]启动\n$写文件 private/_trace_start.txt 启动已执行$\n\n[继承]你好\n你好呀\n",
    )
    .unwrap();

    dir
}

#[test]
fn sec_connect_flow() {
    let dir = setup("flow");
    let entry = dir.join("pkg/Secluded机器人/_复现.n");
    let src = "$引入 协议$\n$引入 用户端$\n\n[f]main\nP:new $Secluded协议$\n$P.WS已连接$\n$P.WS收到 {\"cmd\":\"Sync\",\"data\":{\"list\":[\"10001\"]}}$\n$P.WS收到 {\"cmd\":\"PushOicqMsg\",\"data\":[{\"Account\":\"10001\",\"Group\":\"Group\",\"GroupId\":\"123\",\"Uin\":\"456\",\"UinName\":\"甲\",\"MsgId\":\"9\",\"Text\":\"你好\"}]}$\n";
    fs::write(&entry, src).unwrap();

    let d = NebulaDic::from_file(entry.to_string_lossy().as_ref()).unwrap();
    let out = dic_run(&d, "main");
    eprintln!("输出：{out}");
    eprintln!(
        "启动词库是否执行：{}",
        dir.join("private/_trace_start.txt").exists()
    );
    let _ = fs::remove_dir_all(&dir);
}

/// 复现「异步任务体」里的那条调用：执行词库函数 长连接.n 收包 <报文>
#[test]
fn sec_exec_func() {
    let dir = setup("exec");
    let conn = dir.join("pkg/Secluded机器人/长连接.n");
    let entry = dir.join("pkg/Secluded机器人/_复现2.n");
    let src = format!(
        "$引入 协议$\n\n[f]main\n出:$执行词库函数 {} 收包 {{\"cmd\":\"Sync\",\"data\":{{\"list\":[\"10001\"]}}}}$\n%出%\n",
        conn.to_string_lossy().replace('\\', "/")
    );
    fs::write(&entry, src).unwrap();
    let d = NebulaDic::from_file(entry.to_string_lossy().as_ref()).unwrap();
    let out = dic_run(&d, "main");
    eprintln!("输出：{out}");
    let _ = fs::remove_dir_all(&dir);
}
