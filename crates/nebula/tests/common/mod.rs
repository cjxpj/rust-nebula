use std::path::Path;
use std::sync::OnceLock;

use base64::Engine;

/// 测试数据目录：系统临时目录下的唯一目录，并冻结为应用数据目录。
///
/// `$创建临时目录`、上传落盘等都会落在 `<数据目录>/private`，不隔离就会写进仓库。
#[allow(dead_code)]
pub fn init_app_dir() -> std::path::PathBuf {
    static DIR: OnceLock<std::path::PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!(
            "nebula-test-app-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::create_dir_all(&dir);
        nebula::base::paths::set_app_dir(&dir.to_string_lossy());
        dir
    })
    .clone()
}

/// 读取一个 HTTP/1.1 响应：按 Content-Length 收满正文即返回，不依赖连接关闭。
///
/// 服务端默认启用长连接，测试客户端如果一直 `read_to_end` 会等到空闲超时。
/// HEAD 响应没有正文，收到头部即返回。
#[allow(dead_code)]
pub fn read_http_response(stream: &mut impl std::io::Read, request: &str) -> Vec<u8> {
    let head_only = request
        .split_whitespace()
        .next()
        .map(|method| method.eq_ignore_ascii_case("HEAD"))
        .unwrap_or(false);
    let mut buf = Vec::new();
    let mut tmp = [0u8; 8192];
    let mut need: Option<usize> = None;
    loop {
        match stream.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                if need.is_none() {
                    if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&buf[..p]);
                        let len = head
                            .lines()
                            .find_map(|line| {
                                let (key, value) = line.split_once(':')?;
                                if key.trim().eq_ignore_ascii_case("content-length") {
                                    value.trim().parse::<usize>().ok()
                                } else {
                                    None
                                }
                            })
                            .unwrap_or(0);
                        need = Some(p + 4 + if head_only { 0 } else { len });
                    }
                }
                if let Some(total) = need {
                    if buf.len() >= total {
                        break;
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    buf
}

/// 当前环境是否把删除虚拟化（删除返回成功但路径仍存在）。
///
/// 某些受限运行环境（IDE 沙箱、安全审计驱动）会拦截删除系统调用；这里用一次
/// 「创建 → 删除 → 检查」探测并缓存结果，无法探测时按虚拟化处理。
#[allow(dead_code)]
pub fn deletes_are_virtualized() -> bool {
    static FLAG: OnceLock<bool> = OnceLock::new();
    *FLAG.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!(
            "nebula-del-probe-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        if std::fs::create_dir_all(&dir).is_err() {
            return true;
        }
        let file = dir.join("probe.txt");
        if std::fs::write(&file, b"x").is_err() {
            let _ = std::fs::remove_dir_all(&dir);
            return true;
        }
        let virtualized = std::fs::remove_file(&file).is_ok() && file.exists();
        let _ = std::fs::remove_dir_all(&dir);
        virtualized
    })
}

/// 断言路径已删除；删除被虚拟化时打印提示并跳过。
#[allow(dead_code)]
pub fn assert_removed(path: &Path, what: &str) {
    if !path.exists() {
        return;
    }
    if deletes_are_virtualized() {
        eprintln!(
            "[测试跳过] 当前环境的删除被系统虚拟化，无法验证{}已删除：{}",
            what,
            path.display()
        );
        return;
    }
    panic!("{}应已删除，但路径仍存在：{}", what, path.display());
}

/// 断言没有临时残留；删除被虚拟化时打印提示并跳过。
#[allow(dead_code)]
pub fn assert_no_leftovers(clean: bool, what: &str) {
    if clean {
        return;
    }
    if deletes_are_virtualized() {
        eprintln!("[测试跳过] 当前环境的删除被系统虚拟化，无法验证{}", what);
        return;
    }
    panic!("{}", what);
}

/// 解析 ±img=<base64>±，返回 (PNG 字节, 宽, 高)；并校验 PNG 签名与尺寸。
#[allow(dead_code)]
pub fn png_of(out: &str) -> (Vec<u8>, u32, u32) {
    let rest = out
        .strip_prefix("±img=")
        .unwrap_or_else(|| panic!("缺少图片封装：{out:.120}"));
    let b64 = rest
        .strip_suffix('±')
        .unwrap_or_else(|| panic!("图片封装未闭合：{out:.120}"));
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(b64)
        .expect("图片 base64 解码失败");
    assert!(
        bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "解码结果不是 PNG（前 8 字节：{:02x?}）",
        &bytes[..bytes.len().min(8)]
    );
    assert!(bytes.len() > 64, "PNG 数据过短：{} 字节", bytes.len());
    assert!(bytes.len() >= 24, "PNG 缺少 IHDR");
    let w = u32::from_be_bytes(bytes[16..20].try_into().unwrap());
    let h = u32::from_be_bytes(bytes[20..24].try_into().unwrap());
    assert!(w > 0 && h > 0, "PNG 尺寸无效：{w}x{h}");
    (bytes, w, h)
}

/// 断言输出是一张指定尺寸的 PNG。
#[allow(dead_code)]
pub fn assert_png(out: &str, width: u32, height: u32) -> Vec<u8> {
    let (bytes, w, h) = png_of(out);
    assert_eq!((w, h), (width, height), "PNG 尺寸不符");
    bytes
}
