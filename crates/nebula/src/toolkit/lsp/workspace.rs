use super::*;

/// `initialize` 参数里的全部工作区根：rootPath / rootUri + workspaceFolders（去重保序）。
pub(super) fn workspace_roots(params: &Value) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(path) = params.get("rootPath").and_then(Value::as_str) {
        if !path.trim().is_empty() {
            push_unique_root(&mut roots, PathBuf::from(path));
        }
    }
    if let Some(uri) = params.get("rootUri").and_then(Value::as_str) {
        if !uri.trim().is_empty() {
            push_unique_root(&mut roots, PathBuf::from(uri_to_path(uri)));
        }
    }
    if let Some(folders) = params.get("workspaceFolders").and_then(Value::as_array) {
        for folder in folders {
            if let Some(uri) = folder.get("uri").and_then(Value::as_str) {
                if !uri.trim().is_empty() {
                    push_unique_root(&mut roots, PathBuf::from(uri_to_path(uri)));
                }
            }
        }
    }
    roots
}

/// 追加工作区根：按文本路径去重（Windows 下大小写不敏感）。
pub(super) fn push_unique_root(out: &mut Vec<PathBuf>, root: PathBuf) {
    if root.as_os_str().is_empty() {
        return;
    }
    let same = |a: &Path, b: &Path| {
        if cfg!(windows) {
            a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy())
        } else {
            a == b
        }
    };
    if !out.iter().any(|existing| same(existing, &root)) {
        out.push(root);
    }
}

pub(super) fn push_unique_dir(out: &mut Vec<PathBuf>, dir: PathBuf) {
    if dir.is_dir() && !out.iter().any(|d| d == &dir) {
        out.push(dir);
    }
}

/// `$引入 目标$` → 目录：只在 pkg 根下按库路径解析；地址（如 `github.com/作者/库`）再按末段库名试一次。
pub(super) fn resolve_import_dir(target: &str, pkg_bases: &[PathBuf]) -> Option<PathBuf> {
    let target = target.trim();
    if target.is_empty() || target.starts_with('@') {
        return None;
    }
    let rel = target.replace('\\', "/");
    let rel = rel.trim_start_matches("./").trim_matches('/');
    if rel.is_empty() {
        return None;
    }
    let mut names = vec![rel.to_string()];
    if let Some(last) = rel.rsplit('/').next() {
        if !last.is_empty() && last != rel {
            names.push(last.to_string());
        }
    }
    for base in pkg_bases {
        for name in &names {
            let path = base.join(name);
            if crate::runtime::dict::imports::is_package_dir(&path.to_string_lossy()) {
                return Some(path);
            }
        }
    }
    None
}

pub(super) fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
}

/// 本地路径 → `file://` URI（非 ASCII / 空格按 UTF-8 百分号编码）。
pub(super) fn file_uri(path: &Path) -> String {
    let raw = path.to_string_lossy();
    // Windows canonicalize 会带 `\\?\` 前缀，不属于真实路径。
    let raw = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    let text = raw.replace('\\', "/");
    let mut out = String::from("file://");
    if !text.starts_with('/') {
        out.push('/');
    }
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'.'
            | b'_'
            | b'~'
            | b'/'
            | b':' => out.push(byte as char),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}
