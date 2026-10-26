use figlet_rs::FIGlet;

/// 渲染 text 为 FIGlet 文字；font 为空时使用 standard，字体不存在返回 Err。
pub fn render(text: &str, font: &str) -> Result<String, String> {
    let font = match font.trim() {
        "" | "standard" => FIGlet::standard(),
        "small" => FIGlet::small(),
        "big" => FIGlet::big(),
        "slant" => FIGlet::slant(),
        _ => return Err("字体不存在".to_string()),
    }
    .map_err(|e| format!("字体加载失败: {e}"))?;
    Ok(font
        .convert(text)
        .map(|fig| fig.to_string())
        .unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standard_font_renders_hello() {
        let s = render("Hi", "standard").unwrap();
        assert_eq!(s.lines().count(), 6, "输出行数不符: {s:?}");
        assert!(s.contains('|') || s.contains('/'), "未见字形笔画: {s:?}");
    }

    #[test]
    fn empty_font_uses_standard() {
        assert_eq!(render("Hi", "").unwrap(), render("Hi", "standard").unwrap());
    }

    #[test]
    fn unknown_font_errors() {
        assert!(render("x", "no-such-font-xyz").is_err());
    }
}
