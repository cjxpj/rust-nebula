//! 帧推流：面板运行期间把图片帧按名字暂存在进程内，供前端轮询取最新一帧。
//!
//! 画布类库在绘制过程中调用 `$帧流推$`，面板通过 `$帧流取$` 轮询，
//! 取到后转成 data URI 直接显示；只保留每个流的最新一帧，不落盘。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use indexmap::IndexMap;

use super::{err, reg};
use crate::util::{base64_encode, decode_image_marker};
use crate::value::Value;

/// 同时存在的流上限：面板每次运行一个随机流名，正常只会有一两个；
/// 超过时淘汰最早写入的那条，避免异常调用把内存撑大。
const MAX_STREAMS: usize = 64;

struct Stream {
    seq: u64,
    /// 创建顺序，用于超过上限时淘汰最早的一条。
    created: u64,
    bytes: Vec<u8>,
    mime: &'static str,
}

fn next_created() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn registry() -> &'static Mutex<HashMap<String, Stream>> {
    static REG: OnceLock<Mutex<HashMap<String, Stream>>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 按文件头识别图片 MIME；不是图片返回 None。
fn mime_of(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if b.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if b.len() >= 12 && b.starts_with(b"RIFF") && &b[8..12] == b"WEBP" {
        Some("image/webp")
    } else if b.starts_with(b"BM") {
        Some("image/bmp")
    } else {
        None
    }
}

/// 清空一个流：下次运行开始时调用，避免读到上一轮的旧帧。
pub fn reset(name: &str) {
    if name.trim().is_empty() {
        return;
    }
    registry().lock().unwrap().remove(name.trim());
}

/// 写入最新一帧：序号自增，只保留这一帧。
fn push(name: &str, bytes: Vec<u8>) -> crate::error::Result<()> {
    let mime = mime_of(&bytes).ok_or_else(|| err("帧数据不是图片"))?;
    let mut map = registry().lock().unwrap();
    if map.len() >= MAX_STREAMS && !map.contains_key(name) {
        if let Some(oldest) = map
            .iter()
            .min_by_key(|(_, s)| s.created)
            .map(|(k, _)| k.clone())
        {
            map.remove(&oldest);
        }
    }
    let created = map.get(name).map(|s| s.created).unwrap_or_else(next_created);
    let seq = map.get(name).map(|s| s.seq).unwrap_or(0) + 1;
    map.insert(
        name.to_string(),
        Stream {
            seq,
            created,
            bytes,
            mime,
        },
    );
    Ok(())
}

/// 取一帧：有比 `since` 更新的帧时返回 `{seq, src}`，否则 `src` 为空。
fn snapshot(name: &str, since: u64) -> Value {
    let mut out = IndexMap::new();
    let map = registry().lock().unwrap();
    match map.get(name) {
        Some(s) if s.seq > since => {
            out.insert("seq".to_string(), Value::Int(s.seq as i64));
            out.insert(
                "src".to_string(),
                Value::Str(format!("data:{};base64,{}", s.mime, base64_encode(&s.bytes))),
            );
        }
        Some(s) => {
            out.insert("seq".to_string(), Value::Int(s.seq as i64));
            out.insert("src".to_string(), Value::Str(String::new()));
        }
        None => {
            out.insert("seq".to_string(), Value::Int(0));
            out.insert("src".to_string(), Value::Str(String::new()));
        }
    }
    Value::map(out)
}

pub fn register() {
    // 帧流重置：清空指定流；空名忽略。
    reg("帧流重置", 1, false, |d| {
        reset(&d.inputs.string(1));
        Ok(Value::Null)
    });

    // 帧流推：写一帧（图片字节 / ±img=…± 信封 / data URI）；流名为空时忽略。
    reg("帧流推", 2, false, |d| {
        let name = d.inputs.string(1).trim().to_string();
        if name.is_empty() {
            return Ok(Value::Null);
        }
        let bytes = match d.inputs.get(2) {
            Some(Value::Bytes(b)) => b.as_ref().clone(),
            Some(Value::Str(s)) => {
                let s = s.trim();
                if let Some((b, _)) = decode_image_marker(s) {
                    b
                } else if let Some(b64) = s.split_once(',').map(|(_, b)| b).filter(|_| s.starts_with("data:")) {
                    crate::util::base64_decode(b64).ok_or_else(|| err("帧数据不是合法图片"))?
                } else {
                    return Err(err("帧数据不是合法图片"));
                }
            }
            _ => return Err(err("帧数据不是合法图片")),
        };
        push(&name, bytes)?;
        Ok(Value::Null)
    });

    // 帧流取：轮询最新帧；第二参数是前端已拿到的序号，没新帧时 src 为空。
    reg("帧流取", 2, false, |d| {
        let name = d.inputs.string(1).trim().to_string();
        let since = d.inputs.string(2).trim().parse::<u64>().unwrap_or(0);
        if name.is_empty() {
            return Ok(Value::map(IndexMap::new()));
        }
        Ok(snapshot(&name, since))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png() -> Vec<u8> {
        b"\x89PNG\r\n\x1a\nframe".to_vec()
    }

    fn field(v: &Value, key: &str) -> Value {
        match v {
            Value::Map(m) => m.get(key).cloned().unwrap_or(Value::Null),
            _ => Value::Null,
        }
    }

    #[test]
    fn push_snapshot_and_reset() {
        let name = format!("test-frame-{}", std::process::id());
        reset(&name);
        let empty = snapshot(&name, 0);
        assert!(matches!(field(&empty, "seq"), Value::Int(0)));

        push(&name, png()).unwrap();
        let first = snapshot(&name, 0);
        assert!(matches!(field(&first, "seq"), Value::Int(1)));
        match field(&first, "src") {
            Value::Str(s) => assert!(s.starts_with("data:image/png;base64,")),
            other => panic!("src 不是字符串: {other:?}"),
        }

        // 同一序号不重复返回画面
        assert!(matches!(field(&snapshot(&name, 1), "src"), Value::Str(s) if s.is_empty()));

        push(&name, png()).unwrap();
        assert!(matches!(field(&snapshot(&name, 1), "seq"), Value::Int(2)));

        reset(&name);
        assert!(matches!(field(&snapshot(&name, 0), "seq"), Value::Int(0)));
    }

    #[test]
    fn rejects_non_image() {
        assert!(push("test-frame-bad", b"not an image".to_vec()).is_err());
    }

    /// 面板响应模板 `[JSON]响应` 能直接包住 `$帧流取$` 返回的结构。
    #[test]
    fn response_template_wraps_frame_map() {
        use crate::{dic_run, init, NebulaDic};
        init();
        let src = concat!(
            "\n[JSON]响应\nid:?\ndata:?\n",
            "\n[f]main\n",
            "r:$帧流取 test-missing-stream-",
            "0 0$\n",
            "体:@响应 \"1\" %r%\n",
            "%体%\n",
        );
        let out = dic_run(&NebulaDic::from_text("t.n", src), "main");
        assert!(out.contains("\"seq\":0"), "{out}");
        assert!(out.contains("\"src\":\"\""), "{out}");
    }

    /// 词库侧完整链路：画布编码 PNG → `$帧流推$` → `$帧流取$` 取 data URI。
    #[test]
    fn dic_roundtrip() {
        use crate::{dic_run, init, NebulaDic};
        init();
        let name = format!("test-dic-frame-{}", std::process::id());
        let src = format!(
            concat!(
                "\n[f]main\n",
                "c:$创建画布 2 2$\n",
                "_:$c.设置颜色 #FF0000$\n",
                "_:$c.设像素 0 0$\n",
                "图:$c.获取 png$\n",
                "_:$帧流推 {name} %图%$\n",
                "r:$帧流取 {name} 0$\n",
                "$JSON解析 %r% src$\n",
            ),
            name = name
        );
        let out = dic_run(&NebulaDic::from_text("t.n", &src), "main");
        assert!(out.starts_with("data:image/png;base64,"), "{out}");
        reset(&name);
    }
}
