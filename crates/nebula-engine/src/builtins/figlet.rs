//! FIGlet 文字渲染。
//!
//! 内嵌 go-figure 的 148 个 `.flf` 字体（`assets/figlet/`），忠实复刻其解析与渲染规则：
//!   - 字形从 ASCII 32（空格）起顺序解析；文件自带的空格字形被预置的 `letters[0]` 顶替，
//!     头部注释行因 `letterIndex==0` 被自然丢弃（go-figure 亦不显式跳过注释行）；
//!   - 每行按其是否为字形末行裁掉 1（普通行）或 2（末行，height>1）个终止符；
//!   - 渲染为各字形行**直接拼接（不做 smushing）**，hardblank 替换为空格；
//!   - 仅当 `行号 < baseline` 或该行非空白时输出该行，并去除行尾空格；每行以 `\n` 结尾。

use include_dir::{include_dir, Dir};

static FONTS: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/assets/figlet");

struct FigFont {
    height: usize,
    baseline: usize,
    hardblank: char,
    reverse: bool,
    letters: Vec<Vec<String>>,
}

/// 渲染 `text` 为 FIGlet 文字；`font` 为空时使用 `standard`，字体不存在返回 `Err`。
pub fn render(text: &str, font: &str) -> Result<String, String> {
    let name = if font.trim().is_empty() {
        "standard"
    } else {
        font.trim()
    };
    let f = parse_font(name).ok_or_else(|| "字体不存在".to_string())?;
    Ok(render_with(&f, text))
}

fn parse_font(name: &str) -> Option<FigFont> {
    let file = FONTS.get_file(format!("{}.flf", name))?;
    let content = file.contents_utf8()?;
    let mut lines: Vec<&str> = content
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    // 丢弃文件末尾换行产生的空元素（对齐 bufio.Scanner）。
    if lines.last() == Some(&"") {
        lines.pop();
    }
    let header = *lines.first()?;
    if !header.starts_with("flf2") {
        return None;
    }
    let fields: Vec<&str> = header.split_whitespace().collect();
    if fields.len() < 3 {
        return None;
    }
    let height: usize = fields[1].parse().ok()?;
    let baseline: usize = fields[2].parse().ok()?;
    let mut hardblank = fields[0].chars().last().unwrap_or('$');
    if hardblank == 'a' || hardblank == '2' {
        hardblank = ' ';
    }
    let reverse = fields.len() > 6 && fields[6] == "1";

    // letters[0] 预置为空格字形；文件中自带的空格字形因此被丢弃，其余字形顺次对齐。
    let mut letters: Vec<Vec<String>> = vec![vec!["  ".to_string(); height]];
    let mut letter_index = 0usize;
    for raw in lines.iter().skip(1) {
        let text = *raw;
        let last = last_char_line(text, height);
        let cut = if last && height > 1 { 2 } else { 1 };
        if last {
            letters.push(Vec::new());
        }
        if letter_index > 0 {
            let n = text.chars().count();
            let appended: String = if n > 1 {
                text.chars().take(n - cut).collect()
            } else {
                String::new()
            };
            letters[letter_index].push(appended);
        }
        if last {
            letter_index += 1;
        }
    }
    Some(FigFont {
        height,
        baseline,
        hardblank,
        reverse,
        letters,
    })
}

/// 是否字形末行（行尾为 1/2 个终止符 `@`/`#`/`$`）。
fn last_char_line(text: &str, height: usize) -> bool {
    let mut length = 2usize;
    if height == 1 && !text.is_empty() {
        length = 1;
    }
    let n = text.chars().count();
    let end: String = if n >= length {
        text.chars().skip(n - length).collect()
    } else {
        "  ".to_string()
    };
    end == "@".repeat(length) || end == "#".repeat(length) || end == "$".repeat(length)
}

fn render_with(f: &FigFont, text: &str) -> String {
    let phrase: Vec<char> = if f.reverse {
        text.chars().rev().collect()
    } else {
        text.chars().collect()
    };
    let mut out = String::new();
    for r in 0..f.height {
        let mut row = String::new();
        for &ch in &phrase {
            let c = if (ch as u32) < 32 || (ch as u32) > 126 {
                '?'
            } else {
                ch
            };
            let idx = (c as u32 - 32) as usize;
            if let Some(glyph) = f.letters.get(idx).and_then(|g| g.get(r)) {
                row.push_str(&glyph.replace(f.hardblank, " "));
            }
        }
        if r < f.baseline || !row.trim().is_empty() {
            out.push_str(row.trim_end_matches(' '));
            out.push('\n');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standard_font_renders_hello() {
        let s = render("Hi", "standard").unwrap();
        // standard 字体 height=6、baseline=5：至少输出 5 行（baseline 前的行恒输出），且含字形笔画。
        assert!(s.lines().count() >= 5, "输出行数不足: {s:?}");
        assert!(s.contains('|') || s.contains('/'), "未见字形笔画: {s:?}");
    }

    #[test]
    fn unknown_font_errors() {
        assert!(render("x", "no-such-font-xyz").is_err());
    }
}
