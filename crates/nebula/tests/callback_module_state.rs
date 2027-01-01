use std::fs;

use nebula::{dic_run, init, NebulaDic};

/// 回调里的库作用域变量（`.变量` 与隐式写入）跨回调 / 跨线程实时共享：
/// 事件监听（同线程压平宿主）与异步命令回调（后台线程）都应读写到真实库模块 / 实例根。
#[test]
fn callback_module_state_shared_across_events_and_threads() {
    let base =
        std::env::temp_dir().join(format!("nebula_cb_state_{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir_all(base.join("pkg/CbStateLib")).unwrap();
    let body = concat!(
        "\n[f]初始化\n.次数:0\n.点次数:0\n\n",
        "[函数]事件处理\n次数+:1\n.点次数+:1\n\n",
        "[函数]终端更新 行\n次数+:1\n.点次数+:1\n",
    );
    fs::write(
        base.join("pkg/CbStateLib/main.n"),
        format!(
            "{}\n[公开函数]跑\n事:new $事件$\n$事.监听 cbstate_ev %函数@事件处理%$\n$事.发送 cbstate_ev 甲$\n$事.发送 cbstate_ev 乙$\ncmd:$创建Shell终端 \"echo A&&echo B\"$\n$cmd.异步执行 %函数@终端更新%$\n$延迟 900$\n\n[公开函数]值\n%次数%|%点次数%\n",
            body
        ),
    )
    .unwrap();
    nebula::base::paths::set_app_dir(&base.to_string_lossy());
    nebula::base::paths::set_program_dir(&base.to_string_lossy());
    init();

    let lib_main = NebulaDic::from_text(
        "lib_main.n",
        "*:$引入 CbStateLib$\n\n[f]main\n$跑$\n$值$\n",
    );
    let lib_res = dic_run(&lib_main, "main");
    assert!(
        lib_res.ends_with("4|4"),
        "两次事件回调 + 两次异步线程回调都应累加到库作用域变量：{lib_res:?}"
    );

    let plain_src = format!(
        "{}\n[f]main\n事:new $事件$\n$事.监听 cbstate_ev %函数@事件处理%$\n$事.发送 cbstate_ev 甲$\n$事.发送 cbstate_ev 乙$\ncmd:$创建Shell终端 \"echo A&&echo B\"$\n$cmd.异步执行 %函数@终端更新%$\n$延迟 900$\n%次数%|%点次数%\n",
        body
    );
    let plain = NebulaDic::from_text("plain.n", &plain_src);
    let plain_res = dic_run(&plain, "main");
    assert!(
        plain_res.ends_with("4|4"),
        "普通词库实例根变量同样应跨回调 / 线程累加：{plain_res:?}"
    );

    let _ = fs::remove_dir_all(&base);
    nebula::runtime::dict::runner::clear_lib_init_done();
    nebula::runtime::dict::imports::clear_imported_libs();
}
