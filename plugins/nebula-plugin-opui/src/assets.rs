//! 本插件内嵌的静态资源（**编译期内嵌**）。
//!
//! 归属控制面板的部分：控制面板前端（`dic/public/opui/**`）与管理面板
//! 启动所需的模板文件（`dic/system/**`、`dic/websocket/**`、`dic/public/**`）。
//! 发布时不再需要外部 `assets/` 目录：前端由内存直接托管，模板在启动时释放到应用/数据目录。

use include_dir::{include_dir, Dir};
use std::io::Read as _;
use std::path::Path;

/// 插件自带的静态资源树（相对 crate 根 `assets/`）。
pub static ASSETS: Dir<'static> = include_dir!("$CARGO_MANIFEST_DIR/assets");

/// 读取内嵌文件（路径相对 `assets/`，以 `/` 分隔）。
pub fn read(rel: &str) -> Option<&'static [u8]> {
    ASSETS
        .get_file(rel.trim_start_matches('/'))
        .map(|f| f.contents())
}

/// 列出 `prefix` 目录下（含各级子目录）的全部文件，返回相对 `assets/` 根的路径（以 `/` 分隔），按路径排序。
pub fn list(prefix: &str) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(dir) = ASSETS.get_dir(prefix.trim_matches('/')) {
        collect(dir, &mut out);
    }
    out.sort();
    out
}

fn collect(dir: &Dir, out: &mut Vec<String>) {
    for f in dir.files() {
        out.push(f.path().to_string_lossy().replace('\\', "/"));
    }
    for d in dir.dirs() {
        collect(d, out);
    }
}

/// 解压内嵌 `font.ttf.gz` 为 `<root>/private/ttf/font.ttf`（引擎 `$画布$` 按路径加载）。
pub fn ensure_font(root: &Path) {
    let dest = root.join("private/ttf/font.ttf");
    if dest.exists() {
        return;
    }
    let Some(gz) = read("font.ttf.gz") else {
        return;
    };
    let mut out = Vec::new();
    if flate2::read::GzDecoder::new(gz)
        .read_to_end(&mut out)
        .is_err()
    {
        return;
    }
    if let Some(parent) = dest.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&dest, &out);
}

/// 控制面板前端资源（`dic/public/opui/<rel>`）。
pub fn frontend(rel: &str) -> Option<&'static [u8]> {
    read(&format!("dic/public/opui/{}", rel.trim_start_matches('/')))
}

/// 内嵌资源的**资源版本**标记（写在文件首行注释里）：`//@资源版本 <版本>`。
///
/// 用于「按版本释放 / 更新」：只有**版本变化**才覆盖已释放的文件，从而保留用户改动。
/// 未标注版本的内嵌资源保持旧的「缺失才释放」语义（不覆盖用户已有文件）。
const VERSION_TAG: &str = "//@资源版本";

/// 取内容里的资源版本标记（无标记 → `None`）。容忍首行 BOM。
fn version_of(data: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(data).ok()?;
    for line in text.lines() {
        let line = line.trim_start_matches('\u{feff}');
        if let Some(rest) = line.trim().strip_prefix(VERSION_TAG) {
            let v = rest.trim();
            if !v.is_empty() {
                return Some(v.to_string());
            }
        }
    }
    None
}

/// 释放内嵌资源到 `dest`：
///
/// - 内嵌内容带 `//@资源版本 N`：**按版本更新** —— 缺失 / 版本不同 → 覆盖；版本相同 → 保留用户改动；
/// - 不带版本标记：退化为「缺失才释放」（不覆盖用户已有文件，如 `config.yaml` / 用户自定义模板）。
pub fn release(embedded: &str, dest: &str) {
    let Some(data) = read(embedded) else {
        return;
    };
    let new_ver = version_of(data);
    if Path::new(dest).exists() {
        let Some(nv) = new_ver else {
            // 无版本标记：保守起见不覆盖用户已有文件。
            return;
        };
        if std::fs::read(dest)
            .ok()
            .and_then(|d| version_of(&d))
            .as_deref()
            == Some(nv.as_str())
        {
            return;
        }
    }
    if let Some(parent) = Path::new(dest).parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(dest, data);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> std::path::PathBuf {
        let uniq = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let p = std::env::temp_dir().join(format!("nebula_opui_asset_{}_{}", tag, uniq));
        let _ = std::fs::create_dir_all(&p);
        p
    }

    /// 带 `//@资源版本` 的内嵌资源：缺失 → 释放；版本一致 → 保留用户改动；版本不同 → 覆盖。
    #[test]
    fn versioned_asset_release() {
        let dir = tmp("ver");
        let dest = dir.join("server.n");
        let dest_s = dest.to_string_lossy().to_string();

        // ① 缺失 → 释放（内容即内嵌，含版本标记）。
        release("dic/websocket/server.n", &dest_s);
        let after_first = std::fs::read_to_string(&dest).unwrap();
        assert!(after_first.contains("//@资源版本"), "应写入版本标记");
        assert!(after_first.contains("[函数]消息"), "应为新语义内容");

        // ② 版本一致 + 用户改动 → 保留（不覆盖）。
        // 版本号取自内嵌资源本身，避免硬编码随资源升级而失效。
        let ver_line = after_first
            .lines()
            .next()
            .expect("内嵌资源首行应为版本标记")
            .to_string();
        let user_edit = format!("{ver_line}\n我的改动\n");
        std::fs::write(&dest, &user_edit).unwrap();
        release("dic/websocket/server.n", &dest_s);
        assert_eq!(
            std::fs::read_to_string(&dest).unwrap(),
            user_edit,
            "版本一致时不应覆盖用户改动"
        );

        // ③ 版本不同（旧版残留，如旧的 `.*` 兜底版）→ 覆盖为新版。
        std::fs::write(&dest, "//@资源版本 1\n.*\n旧内容\n").unwrap();
        release("dic/websocket/server.n", &dest_s);
        let after_bump = std::fs::read_to_string(&dest).unwrap();
        assert!(
            after_bump.contains("[函数]消息"),
            "版本变化应覆盖：{after_bump}"
        );

        // ④ 无版本标记的内嵌资源：已存在则**不**覆盖（保留用户自定义）。
        let dest2 = dir.join("terminal.n");
        let dest2_s = dest2.to_string_lossy().to_string();
        std::fs::write(&dest2, "用户自定义\n").unwrap();
        release("dic/system/terminal.n", &dest2_s);
        assert_eq!(
            std::fs::read_to_string(&dest2).unwrap(),
            "用户自定义\n",
            "未标注版本的内嵌资源不应覆盖用户文件"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
