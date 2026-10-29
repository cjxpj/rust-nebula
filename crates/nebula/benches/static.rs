//! 静态文件基准：Accept-Encoding 协商、路径穿越拒绝、协商 + ETag 计算。
//!
//! 不启动真实 HTTP 服务器；临时目录里的样本文件在跑完后清理。ETag 公式与
//! `httpd::static_etag` 一致，但该函数是私有的，这里做等价复算（不覆盖
//! 完整 HTTP handler 的其它开销）。

mod support;

use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use nebula::util::{serve_static_negotiated, StaticEncoding};

struct TempPublic {
    dir: PathBuf,
    base: String,
}

impl TempPublic {
    fn new() -> TempPublic {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "nebula_bench_static_{}_{}",
            std::process::id(),
            stamp
        ));
        let public = dir.join("public");
        fs::create_dir_all(&public).unwrap();

        let mut html = String::from("<!doctype html><html><head><title>bench</title></head><body>");
        while html.len() < 4096 {
            html.push_str("<p>静态文件协商基准</p>");
        }
        html.push_str("</body></html>");
        fs::write(public.join("index.html"), &html).unwrap();
        // 预压缩表示只参与选择与读取，不在 bench 中解压，内容无需是有效 Brotli。
        fs::write(public.join("index.html.br"), vec![0u8; 1024]).unwrap();

        let mut js = String::from("// bench\n");
        while js.len() < 16 * 1024 {
            js.push_str("function bench(){return 1;}\n");
        }
        fs::write(public.join("app.js"), &js).unwrap();

        let mut css = String::from("/* bench */\n");
        while css.len() < 8 * 1024 {
            css.push_str(".bench{color:#123456;}\n");
        }
        fs::write(public.join("style.css"), &css).unwrap();
        fs::write(public.join("style.css.gz"), vec![0u8; 512]).unwrap();

        TempPublic {
            base: public.to_string_lossy().into_owned(),
            dir,
        }
    }
}

impl Drop for TempPublic {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// 与 `httpd::static_etag` 相同的格式：长度 + 修改时间纳秒 + 可选编码。
fn etag(data: &[u8], modified: Option<SystemTime>, encoding: Option<StaticEncoding>) -> String {
    let stamp = modified
        .and_then(|m| m.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    match encoding {
        Some(enc) => format!("\"{:x}-{:x}-{}\"", data.len(), stamp, enc.content_coding()),
        None => format!("\"{:x}-{:x}\"", data.len(), stamp),
    }
}

fn main() {
    nebula::init();
    let temp = TempPublic::new();

    let (asset, encoding) =
        serve_static_negotiated(&temp.base, "index.html", Some("gzip, deflate, br"))
            .expect("index.html 应可协商");
    assert_eq!(encoding, Some(StaticEncoding::Br));
    assert_eq!(asset.mime, "text/html; charset=utf-8");
    let tag = etag(&asset.data, asset.modified, encoding);
    assert!(tag.starts_with(&format!("\"{:x}-", asset.data.len())));

    let (js, js_enc) =
        serve_static_negotiated(&temp.base, "app.js", Some("gzip")).expect("app.js 应可读取");
    assert_eq!(js_enc, None, "app.js 没有 .gz，应回退 identity");
    assert_eq!(js.mime, "text/javascript; charset=utf-8");

    assert!(
        serve_static_negotiated(&temp.base, "../secret", None).is_none(),
        "路径穿越必须被拒绝"
    );

    if support::test_mode() {
        println!(
            "[test] static ok: br={:?}, identity={:?}, etag={}",
            encoding, js_enc, tag
        );
        return;
    }

    let started = std::time::Instant::now();
    support::banner("static", 4);
    support::measure("static/negotiate_br", || {
        serve_static_negotiated(&temp.base, "index.html", Some("gzip, deflate, br"))
    });
    support::measure("static/negotiate_identity", || {
        serve_static_negotiated(&temp.base, "app.js", Some("gzip"))
    });
    support::measure("static/reject_traversal", || {
        serve_static_negotiated(&temp.base, "../secret", None)
    });
    support::measure("static/negotiate_br_etag", || {
        let (asset, enc) = serve_static_negotiated(&temp.base, "index.html", Some("gzip, br"))
            .expect("index.html 应可协商");
        etag(&asset.data, asset.modified, enc)
    });
    support::total(started);
}
