//! 二维码：独立模块，只依赖 `qrcode`，不依赖 `image`。
//!
//! 两种出口：
//!
//! - `$二维码矩阵 文本 [L|M|Q|H]$` → JSON 矩阵 `{"大小":N,"模块":["111010…", …]}`，
//!   `1` 是深色模块、`0` 是浅色。**平台无关**，wasm 下同样可用；
//!   宿主拿到矩阵自己画（canvas / CSS / SVG 都行），不需要引擎做图片编解码。
//! - [`draw_qr`]：往 `image` 的 RGBA 画布上画满，只供 `$绘图$` 的画布方法用。
//!   它依赖 `image` crate，因此 `#[cfg(not(wasm32))]`。

use crate::base::error::EngineError;
use crate::builtins::reg;
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::value::Value;
use qrcode::{EcLevel, QrCode};

/// 解析纠错级别：`L` / `M` / `Q` / `H`，缺省 `M`，其他值报错。
fn ec_level(raw: &str) -> Result<EcLevel, EngineError> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "" | "M" => Ok(EcLevel::M),
        "L" => Ok(EcLevel::L),
        "Q" => Ok(EcLevel::Q),
        "H" => Ok(EcLevel::H),
        other => Err(crate::builtins::err(format!(
            "二维码纠错级别只支持 L / M / Q / H，收到：{other}"
        ))),
    }
}

/// 生成模块矩阵，每行一个由 `0` / `1` 组成的等长字符串。
fn matrix_rows(code: &QrCode) -> Vec<String> {
    let size = code.width();
    let colors = code.to_colors();
    let mut rows = Vec::with_capacity(size);
    for y in 0..size {
        let mut row = String::with_capacity(size);
        for x in 0..size {
            let dark = matches!(colors[y * size + x], qrcode::Color::Dark);
            row.push(if dark { '1' } else { '0' });
        }
        rows.push(row);
    }
    rows
}

/// `$二维码矩阵 文本 [级别]$`：返回模块矩阵。
pub fn qr_matrix(d: &mut DicInputs) -> Result<Value, EngineError> {
    let text = d.inputs.string(1);
    if text.is_empty() {
        return Err(crate::builtins::err("二维码内容不能为空"));
    }
    let level = ec_level(&d.inputs.string_default(2, "M"))?;
    let code = QrCode::with_error_correction_level(text.as_bytes(), level)
        .map_err(|e| crate::builtins::err(format!("生成二维码失败：{e}")))?;
    let rows = matrix_rows(&code);

    let mut map = indexmap::IndexMap::new();
    map.insert("大小".to_string(), Value::number(rows.len() as f64));
    map.insert(
        "模块".to_string(),
        Value::list(rows.into_iter().map(Value::Str).collect()),
    );
    Ok(Value::Str(crate::runtime::core::value::convert::any_to_string(&Value::map(map))))
}

pub fn register() {
    // 名字不能叫 `二维码`：`lib/绘图工具.n` 里已有 `[公开函数]二维码`，
    // 公开函数与内置同名会让整库加载失败（禁止覆盖系统内置函数）。
    // 而且两者语义不同 —— 那个返回图片，这个返回矩阵。
    reg("二维码矩阵", 2, false, qr_matrix);
}

/// 生成二维码并拉伸覆盖整幅画布（`$绘图$.二维码` 用）。
///
/// 入参是 `image` 的 `RgbaImage`，所以整块只在非 wasm 编译。
#[cfg(all(feature = "image", not(target_arch = "wasm32")))]
pub fn draw_qr(img: &mut image::RgbaImage, text: &str) -> Result<(), EngineError> {
    let code = QrCode::new(text.as_bytes()).map_err(|_| crate::builtins::err("生成失败"))?;
    let modules = code.width() as i64;
    let colors = code.to_colors();
    let (w, h) = (img.width() as i64, img.height() as i64);
    for yy in 0..h {
        let sy = (yy * modules / h).min(modules - 1);
        for xx in 0..w {
            let sx = (xx * modules / w).min(modules - 1);
            let dark = matches!(colors[(sy * modules + sx) as usize], qrcode::Color::Dark);
            img.put_pixel(
                xx as u32,
                yy as u32,
                if dark {
                    image::Rgba([0, 0, 0, 255])
                } else {
                    image::Rgba([255, 255, 255, 255])
                },
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::core::inputs::Args;
    use crate::runtime::core::model::{BuildValue, SingleValue};
    use crate::runtime::core::value::DicVal;
    use std::sync::Arc;

    fn inputs(args: &[&str]) -> DicInputs {
        let mut list = vec!["二维码矩阵".to_string()];
        list.extend(args.iter().map(|s| s.to_string()));
        DicInputs::new(
            Arc::new(BuildValue::new()),
            DicVal::new(),
            Args::from_strings(list),
            SingleValue::arc(),
        )
    }

    fn matrix(v: Result<Value, EngineError>) -> serde_json::Value {
        serde_json::from_str(&crate::runtime::core::value::convert::any_to_string(&v.unwrap())).unwrap()
    }

    #[test]
    fn matrix_is_square_and_matches_size() {
        let m = matrix(qr_matrix(&mut inputs(&["hello"])));
        let rows = m["模块"].as_array().unwrap();
        let size = m["大小"].as_i64().unwrap() as usize;
        assert_eq!(rows.len(), size);
        for r in rows {
            let s = r.as_str().unwrap();
            assert_eq!(s.len(), size, "每行长度应等于矩阵边长");
            assert!(s.chars().all(|c| c == '0' || c == '1'));
        }
    }

    #[test]
    fn higher_error_correction_grows_matrix() {
        let low = matrix(qr_matrix(&mut inputs(&["https://example.com", "L"])));
        let high = matrix(qr_matrix(&mut inputs(&["https://example.com", "H"])));
        assert!(
            high["大小"].as_i64().unwrap() >= low["大小"].as_i64().unwrap(),
            "高纠错级别不应更小：L={} H={}",
            low["大小"],
            high["大小"]
        );
    }

    #[test]
    fn empty_text_and_bad_level_are_rejected() {
        assert!(qr_matrix(&mut inputs(&[""])).is_err());
        assert!(qr_matrix(&mut inputs(&["x", "Z"])).is_err());
    }
}
