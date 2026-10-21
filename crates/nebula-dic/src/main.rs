//! Nebula 词库独立运行器（控制面板「编译词库」产物）。
//!
//! **只静态链接引擎** `nebula-engine`（不含宿主与任何插件）。运行时读取**自身可执行文件
//! 尾部追加的词库编译产物**（由编译器插件在「编译词库」时追加），执行给定触发词
//! （默认 `main`）并输出结果。生成单文件 exe 全程不调用外部工具链。

use std::process::ExitCode;

use nebula_engine::imports::unmarshal_build_value;
use nebula_engine::runner::{dic_run, NebulaDic};

/// 运行器格式标记：供编译器插件校验候选运行器是否为**当前版本**，跳过过期/损坏的旧二进制。
/// 必须与 `nebula-plugin-dic-build::compiler::RUNNER_MARKER` 保持一致。
const RUNNER_MARKER: &str = "NEBULADIC-RUNNER-V1";

/// 追加在可执行文件尾部的编译产物标识（16 字节）。文件末尾布局为
/// `[编译产物][MAGIC][长度 u64 小端]`；本常量与编译器插件
/// `nebula-plugin-dic-build::compiler::PAYLOAD_MAGIC` **必须保持一致**。
const PAYLOAD_MAGIC: &[u8; 16] = b"NEBULADICPAYLOAD";

/// 尾部固定长度：MAGIC（16）+ 长度（8）。
const FOOTER_LEN: usize = PAYLOAD_MAGIC.len() + 8;

/// 从自身可执行文件尾部读取追加的词库编译产物（未追加时返回 `None`）。
fn load_payload() -> Option<Vec<u8>> {
    let exe = std::env::current_exe().ok()?;
    let data = std::fs::read(exe).ok()?;
    if data.len() < FOOTER_LEN + 1 {
        return None;
    }
    let (body, footer) = data.split_at(data.len() - FOOTER_LEN);
    if &footer[..PAYLOAD_MAGIC.len()] != PAYLOAD_MAGIC {
        return None;
    }
    let len = u64::from_le_bytes(footer[PAYLOAD_MAGIC.len()..FOOTER_LEN].try_into().ok()?) as usize;
    if len == 0 || len > body.len() {
        return None;
    }
    Some(body[body.len() - len..].to_vec())
}

fn main() -> ExitCode {
    // `--probe`：打印格式标记后退出（供编译器插件/排查校验运行器版本）。
    if std::env::args().nth(1).as_deref() == Some("--probe") {
        println!("{}", RUNNER_MARKER);
        return ExitCode::SUCCESS;
    }

    let Some(payload) = load_payload() else {
        eprintln!("未嵌入词库：请通过控制面板「编译词库」生成运行器");
        return ExitCode::FAILURE;
    };
    // 注册内置函数。
    nebula_engine::init();

    let trigger = std::env::args_os()
        .nth(1)
        .map(|a| a.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "main".to_string());

    let data = match unmarshal_build_value(&payload) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("编译产物加载失败：{}", e.message);
            return ExitCode::FAILURE;
        }
    };
    let dic = NebulaDic::from_build_value("词库", data);
    print!("{}", dic_run(&dic, &trigger));
    ExitCode::SUCCESS
}
