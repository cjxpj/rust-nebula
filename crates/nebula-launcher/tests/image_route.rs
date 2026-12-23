//! 路由返回图片字节：`±img=<base64>±` 信封必须还原成二进制，并补 `image/*` Content-Type。
//!
//! 背景：`$输出图 png$` 之类返回 `Value::Bytes`，dic_run 文本化成 `±img=…±` 信封。
//! 以前这个信封被原样当响应体发出，浏览器看到一串 base64 文本；这里守住「直出图片」的契约。

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::time::Duration;

/// 全局布局（程序目录 / 数据目录）是进程级的，用例必须串行。
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// 1×1 红点 PNG（最小合法样本）。
const PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53,
    0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08, 0xD7, 0x63, 0xF8, 0xCF, 0xC0, 0x00,
    0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D, 0xB0, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E,
    0x44, 0xAE, 0x42, 0x60, 0x82,
];

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// 最简 GET：返回（状态码，响应头文本，响应体原始字节）。
fn http_get(port: u16, path: &str) -> (u16, String, Vec<u8>) {
    let mut sock = TcpStream::connect(("127.0.0.1", port)).unwrap();
    sock.set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let req = format!(
        "GET {} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
        path, port
    );
    sock.write_all(req.as_bytes()).unwrap();
    sock.flush().unwrap();
    let mut raw = Vec::new();
    sock.read_to_end(&mut raw).unwrap();
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("响应缺少头尾分隔");
    let head = String::from_utf8_lossy(&raw[..split]).to_string();
    let body = raw[split + 4..].to_vec();
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    (status, head, body)
}

/// 与其它面板测试一致：程序目录指回仓库资源，数据目录落到临时目录。
fn prepare(tag: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "nebula-image-route-{}-{}",
        tag,
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("private")).unwrap();
    let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets");
    nebula::base::paths::set_program_dir(&assets.to_string_lossy());
    nebula::base::paths::set_app_dir_force(&root.to_string_lossy());
    root
}

fn call_method(
    cls: &nebula::runtime::core::model::ClassInstance,
    name: &str,
    list: Vec<nebula::Value>,
) -> nebula::Value {
    let f = cls
        .fn_map
        .get(name)
        .unwrap_or_else(|| panic!("缺少 {name} 方法"))
        .clone();
    let mut inputs = nebula::runtime::core::inputs::DicInputs::new(
        std::sync::Arc::new(nebula::runtime::core::model::BuildValue::new()),
        nebula::runtime::core::value::DicVal::new(),
        nebula::runtime::core::inputs::Args { list },
        std::sync::Arc::new(nebula::runtime::core::model::SingleValue::new()),
    );
    (f)(&mut inputs).unwrap_or_else(|e| panic!("{name} 失败：{e}"))
}

#[test]
fn image_route_returns_binary() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    nebula::init();
    let root = prepare("png");

    // 路由词库：正文就是图片信封 `±img=<base64>±`（等价于 `$输出图 png$` 的文本化结果）。
    let marker = format!("±img={}±", nebula::base::util::base64_encode(PNG));
    std::fs::write(root.join("route.n"), format!("\n[函数]图\n{marker}\n")).unwrap();

    let port = free_port();
    let create = nebula::builtins::get_func("创建服务器").expect("缺少 创建服务器");
    let mut inputs = nebula::runtime::core::inputs::DicInputs::new(
        std::sync::Arc::new(nebula::runtime::core::model::BuildValue::new()),
        nebula::runtime::core::value::DicVal::new(),
        nebula::runtime::core::inputs::Args {
            list: vec![
                nebula::Value::Str("创建服务器".into()),
                nebula::Value::Str(format!("127.0.0.1:{port}")),
            ],
        },
        std::sync::Arc::new(nebula::runtime::core::model::SingleValue::new()),
    );
    let srv = (create.func)(&mut inputs).expect("创建服务器失败");
    let nebula::Value::Class(cls) = &srv else {
        panic!("服务器应是对象");
    };
    call_method(
        cls,
        "注册路由",
        vec![
            nebula::Value::Str("注册路由".into()),
            nebula::Value::Str("GET".into()),
            nebula::Value::Str("/img".into()),
            nebula::Value::Str(root.join("route.n").to_string_lossy().to_string()),
            nebula::Value::Str("图".into()),
        ],
    );
    call_method(cls, "启动", vec![nebula::Value::Str("启动".into())]);
    std::thread::sleep(Duration::from_millis(300));

    let (status, head, body) = http_get(port, "/img");
    assert_eq!(status, 200, "路由应返回 200：{head}");
    assert!(
        head.to_ascii_lowercase().contains("content-type: image/png"),
        "Content-Type 应是 image/png：{head}"
    );
    assert_eq!(body, PNG.to_vec(), "响应体应是原始 PNG 字节，而不是 ±img= 文本");
}
