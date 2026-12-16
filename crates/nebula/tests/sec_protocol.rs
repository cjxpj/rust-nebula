//! Secluded 协议：派发时把消息上下文写进库模块，用户词库按名可见。
//!
//! 覆盖两个踩过的坑：
//! 1. 类方法里对「新名字」的隐式赋值只落本帧，`派发` 设的 `来源` / `secluded当前Account`
//!    出了方法就丢 —— 这些名字必须先在 `[f]初始化` 里声明成模块变量；
//! 2. `执行` 把这些值复制进执行帧时行尾多写 `$`，值会变成 `10001$` / 空串变 `$`
//!    （`%secluded当前Friend%` 因此非空，回复错走私聊分支）。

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

#[test]
fn dispatch_exposes_context_to_user_dic() {
    let dir = temp_dir("ctx");
    nebula::layout::set_app_dir(&dir.to_string_lossy());
    nebula::layout::set_program_dir(&dir.to_string_lossy());
    init();

    let cloud_dir = std::env::var("NEBULA_CLOUD_LIBS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../cloud-pkg"));
    let src = cloud_dir.join("Secluded机器人");
    if !src.is_dir() {
        eprintln!(
            "跳过：未找到云库源码目录 {}（设置 NEBULA_CLOUD_LIBS_DIR 后可运行）",
            src.display()
        );
        return;
    }
    copy_dir(&src, &dir.join("pkg/Secluded机器人"));

    let echo = dir.join("_echo.txt");
    let dic = dir.join("private/bot/secluded/dic");
    fs::create_dir_all(&dic).unwrap();
    // 文本里有空格，先落到变量再当实参传：`$函数 a b$` 会按空格切成多个实参。
    fs::write(
        dic.join("_回声.n"),
        format!(
            "\n你好\n文:来源=%来源% 群=%群号% 号=%QQ% 昵=%昵称% 账=%secluded当前Account% id=%MsgId% 友=%secluded当前Friend%\n$写文件 {} %文%$\n",
            echo.to_string_lossy().replace('\\', "/")
        ),
    )
    .unwrap();

    let entry = dir.join("private/_复现.n");
    let data = r#"[{"Group":"Group","GroupId":"123456","Uin":"10002","UinName":"tester","MsgId":"m1","Account":"10001"},{"Text":"你好"}]"#;
    let head = r#"{"Group":"Group","GroupId":"123456","Uin":"10002","UinName":"tester","MsgId":"m1","Account":"10001"}"#;
    // JSON 里必然有逗号 / 分号，不能直接当 `$...$` 实参，先落变量。
    // `派发` 是库内部函数（[函数]），用 执行词库函数 调用；加载入口会先执行库的 [f]初始化。
    let lib_main = dir
        .join("pkg/Secluded机器人/main.n")
        .to_string_lossy()
        .replace('\\', "/");
    fs::write(
        &entry,
        format!(
            "$引入 Secluded机器人$\n\n[f]main\n数:{data}\n头:{head}\n_:$执行词库函数 {lib_main} 派发 %数% %头%$\n"
        ),
    )
    .unwrap();

    let d = NebulaDic::from_file(entry.to_string_lossy().as_ref()).unwrap();
    let out = dic_run(&d, "main");
    assert!(out.is_empty(), "入口不应输出内容：{out}");

    let got = fs::read_to_string(&echo).unwrap_or_default();
    assert_eq!(
        got, "来源=群聊 群=123456 号=10002 昵=tester 账=10001 id=m1 友=",
        "用户词库应看到完整消息上下文（且值不带多余的 $）"
    );

    let _ = fs::remove_dir_all(&dir);
}
