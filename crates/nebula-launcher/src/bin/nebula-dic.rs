use std::process::ExitCode;

use nebula::runtime::dict::imports::unmarshal_build_value;
use nebula::runtime::dict::runner::{dic_run, NebulaDic};

const RUNNER_MARKER: &str = "NEBULADIC-RUNNER-V1";

const PAYLOAD_MAGIC: &[u8; 16] = b"NEBULADICPAYLOAD";

const FOOTER_LEN: usize = PAYLOAD_MAGIC.len() + 8;

/// 从自身可执行文件尾部读取追加的词库编译产物（未追加时返回 None）。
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
    if std::env::args().nth(1).as_deref() == Some("--probe") {
        println!("{}", RUNNER_MARKER);
        return ExitCode::SUCCESS;
    }

    let Some(payload) = load_payload() else {
        eprintln!("未嵌入词库：运行器尾部没有词库编译产物");
        return ExitCode::FAILURE;
    };
    nebula::init();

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
