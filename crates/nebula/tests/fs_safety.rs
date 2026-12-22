//! S13 文件系统安全回归：原子写错误传播、受管临时目录、文件锁。

mod common;

use nebula::{dic_run, init, NebulaDic};

fn run(src: &str) -> String {
    common::init_app_dir();
    init();
    let d = NebulaDic::from_text("fs_safety.n", src);
    dic_run(&d, "main")
}

#[test]
fn temp_dir_is_managed_and_writable() {
    let vi = common::deletes_are_virtualized();
    // 删除被虚拟化时清理会失败，用 try 捕获以免中断后续输出。
    let cleanup = if vi {
        "try=删:\n    $清理临时目录 %目录%$\n结束"
    } else {
        "删:$清理临时目录 %目录%$"
    };
    let src = format!(
        "[f]main\n目录:$创建临时目录 测试$\n写:$写文件 %目录%/a.txt hello$\n读:$读文件 %目录%/a.txt 兜底$\n{cleanup}\n残留:$存在文件夹 %目录%$\n%目录%|%写%|%读%|%删%|%残留%\n"
    );
    let out = run(&src);
    let parts: Vec<&str> = out.trim().split('|').collect();
    assert_eq!(parts.len(), 5, "输出={out:?}");
    assert!(parts[0].contains("测试"), "输出={out:?}");
    assert_eq!(&parts[1..3], &["", "hello"], "输出={out:?}");
    if vi {
        assert!(parts[3].contains("清理临时目录失败"), "输出={out:?}");
        assert_eq!(parts[4], "true", "虚拟删除下目录应残留：{out:?}");
    } else {
        assert_eq!(&parts[3..], &["true", "false"], "输出={out:?}");
    }
}

#[test]
fn temp_cleanup_rejects_unmanaged_path() {
    let out = run("[f]main\ntry=错:\n    $清理临时目录 .$\n    $报错 不应成功$\n结束\n%错%\n");
    assert!(out.contains("不是由创建临时目录创建"), "输出={out:?}");
}

#[test]
fn write_errors_are_reported() {
    let vi = common::deletes_are_virtualized();
    let cleanup = if vi {
        "try=删:\n    $清理临时目录 %目录%$\n结束\n%删%"
    } else {
        "删:$清理临时目录 %目录%$\n%删%"
    };
    let src = format!(
        "[f]main\n目录:$创建临时目录 写错$\ntry=错:\n    $写文件 %目录% x$\n    $报错 不应成功$\n结束\n%错%\n{cleanup}\n"
    );
    let out = run(&src);
    assert!(out.contains("写文件失败"), "输出={out:?}");
    if vi {
        assert!(out.contains("清理临时目录失败"), "输出={out:?}");
    } else {
        assert!(out.ends_with("true"), "输出={out:?}");
    }
}

#[test]
fn read_write_initializes_only_when_missing() {
    let vi = common::deletes_are_virtualized();
    let cleanup = if vi {
        "try=删:\n    $清理临时目录 %目录%$\n结束"
    } else {
        "删:$清理临时目录 %目录%$"
    };
    let src = format!(
        "[f]main\n目录:$创建临时目录 读写$\n初:$读写 %目录%/d.txt 名 默认值$\n存:$读写 %目录%/d.txt 名 新值$\n初J:$读写 %目录%/j.json a.b 默认$\n存J:$读写 %目录%/j.json a.b 改后$\n{cleanup}\n%初%|%存%|%初J%|%存J%|%删%\n"
    );
    let out = run(&src);
    let parts: Vec<&str> = out.trim().split('|').collect();
    assert_eq!(
        &parts[0..4],
        &["默认值", "默认值", "默认", "默认"],
        "输出={out:?}"
    );
    if !vi {
        assert_eq!(parts[4], "true", "输出={out:?}");
    }
}

#[test]
fn file_locks_are_exclusive_and_releasable() {
    let vi = common::deletes_are_virtualized();
    let cleanup = if vi {
        "try=删:\n    $清理临时目录 %目录%$\n结束"
    } else {
        "删:$清理临时目录 %目录%$"
    };
    let src = format!(
        "[f]main\n目录:$创建临时目录 锁$\n锁1:$加文件锁 %目录%/x.lock 独占 0$\ntry=错:\n    $加文件锁 %目录%/x.lock 独占 0$\n    $报错 不应成功$\n结束\n冲突:%错%\n放1:$释放文件锁 %锁1%$\n锁2:$加文件锁 %目录%/x.lock 共享 1000$\n放2:$释放文件锁 %锁2%$\n{cleanup}\n%冲突%|%放1%|%放2%|%删%\n"
    );
    let out = run(&src);
    assert!(out.contains("文件锁超时"), "输出={out:?}");
    if vi {
        assert!(out.contains("|true|true|"), "输出={out:?}");
        assert!(out.contains("清理临时目录失败"), "输出={out:?}");
    } else {
        assert!(out.ends_with("|true|true|true"), "输出={out:?}");
    }
}

#[test]
fn invalid_lock_mode_and_timeout_are_rejected() {
    let vi = common::deletes_are_virtualized();
    let cleanup = if vi {
        "try=删:\n    $清理临时目录 %目录%$\n结束"
    } else {
        "删:$清理临时目录 %目录%$"
    };
    let src = format!(
        "[f]main\n目录:$创建临时目录 锁参数$\ntry=错:\n    $加文件锁 %目录%/x.lock 乱写 0$\n结束\n模式:%错%\ntry=错2:\n    $加文件锁 %目录%/x.lock 独占 -1$\n结束\n超时:%错2%\n{cleanup}\n%模式%|%超时%|%删%\n"
    );
    let out = run(&src);
    assert!(out.contains("模式需要"), "输出={out:?}");
    assert!(out.contains("参数错误") && out.contains("整数"), "输出={out:?}");
    if vi {
        assert!(out.contains("清理临时目录失败"), "输出={out:?}");
    } else {
        assert!(out.ends_with("|true"), "输出={out:?}");
    }
}
