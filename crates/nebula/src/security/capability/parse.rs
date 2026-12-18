use super::*;

// ---------------------------------------------------------------------------
// 策略解析
// ---------------------------------------------------------------------------

pub(super) const MANIFEST_SECTIONS: &[&str] = &["", "能力", "清单能力"];

pub(super) const TENANT_SECTIONS: &[&str] = &["租户能力", "租户"];

pub(super) const HOST_SECTIONS: &[&str] = &["宿主能力", "宿主"];

pub(super) fn is_capability_section(name: &str) -> bool {
    MANIFEST_SECTIONS.contains(&name)
        || TENANT_SECTIONS.contains(&name)
        || HOST_SECTIONS.contains(&name)
}

pub(super) fn is_meta_key(key: &str) -> bool {
    matches!(key, "能力版本" | "能力模式" | "version" | "mode")
}

/// 解析清单文本：[能力]/[清单能力] 为基线，[租户能力]/[宿主能力] 只能收窄。
pub fn from_ini(text: &str) -> std::result::Result<CapPolicy, String> {
    from_ini_with_mode(text, default_mode())
}

pub fn from_ini_with_mode(text: &str, default: CapMode) -> std::result::Result<CapPolicy, String> {
    let map = crate::base::config::parse_ini(text);
    let mode = ini_mode(&map, default)?;
    check_ini_version(&map)?;
    let manifest = ini_layer(&map, MANIFEST_SECTIONS, Layer::Manifest)?;
    let tenant = ini_layer(&map, TENANT_SECTIONS, Layer::Tenant)?;
    let host = ini_layer(&map, HOST_SECTIONS, Layer::Host)?;
    let mut layers = Vec::new();
    match manifest {
        Some(layer) => layers.push(layer),
        None if mode.is_enforce() => layers.push(CapLayer::new(Layer::Manifest)),
        None => {}
    }
    if let Some(layer) = tenant {
        layers.push(layer);
    }
    if let Some(layer) = host {
        layers.push(layer);
    }
    Ok(CapPolicy { mode, layers })
}

pub(super) fn ini_mode(map: &crate::base::config::IniMap, default: CapMode) -> std::result::Result<CapMode, String> {
    for section in MANIFEST_SECTIONS {
        if let Some(sec) = map.get(*section) {
            if let Some(value) = sec.get("能力模式") {
                let raw = value.as_text();
                return CapMode::parse(&raw)
                    .ok_or_else(|| format!("能力模式非法：{}（可选 声明/宽松）", raw.trim()));
            }
        }
    }
    Ok(default)
}

pub(super) fn check_ini_version(map: &crate::base::config::IniMap) -> std::result::Result<(), String> {
    for section in MANIFEST_SECTIONS {
        if let Some(sec) = map.get(*section) {
            if let Some(value) = sec.get("能力版本") {
                check_version(&value.as_text())?;
            }
        }
    }
    Ok(())
}

pub(super) fn check_version(raw: &str) -> std::result::Result<(), String> {
    let raw = raw.trim();
    if raw.is_empty() || raw == "1" {
        Ok(())
    } else {
        Err(format!("不支持的能力版本：{raw}（当前仅支持 1）"))
    }
}

pub(super) fn ini_layer(
    map: &crate::base::config::IniMap,
    sections: &[&str],
    layer: Layer,
) -> std::result::Result<Option<CapLayer>, String> {
    let mut found = false;
    let mut out = CapLayer::new(layer);
    for section in sections {
        let Some(sec) = map.get(*section) else {
            continue;
        };
        found = true;
        for (key, value) in sec {
            if is_meta_key(key) {
                continue;
            }
            let Some(cap) = Cap::parse(key) else {
                if key.starts_with("允许") {
                    return Err(format!("未知能力键：{key}"));
                }
                continue;
            };
            out.grant(cap, &value.as_text());
        }
    }
    Ok(if found { Some(out) } else { None })
}

pub(super) fn json_scalar(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Number(n) => n.to_string(),
        serde_json::Value::Bool(b) => b.to_string(),
        serde_json::Value::Null => String::new(),
        other => other.to_string(),
    }
}

pub(super) fn json_value_list(value: &serde_json::Value) -> Vec<String> {
    match value {
        serde_json::Value::String(s) => s
            .split(';')
            .map(|part| part.trim().to_string())
            .filter(|part| !part.is_empty())
            .collect(),
        serde_json::Value::Array(items) => items.iter().map(json_scalar).collect(),
        other => vec![json_scalar(other)],
    }
}

pub(super) fn json_grants(
    object: &serde_json::Map<String, serde_json::Value>,
) -> std::result::Result<BTreeMap<Cap, Vec<ResourcePattern>>, String> {
    let mut out: BTreeMap<Cap, Vec<ResourcePattern>> = BTreeMap::new();
    for (key, value) in object {
        if is_meta_key(key)
            || matches!(
                key.as_str(),
                "清单" | "manifest" | "能力" | "宿主" | "host" | "租户" | "tenant" | "layers"
            )
        {
            continue;
        }
        let Some(cap) = Cap::parse(key) else {
            if key.starts_with("允许") {
                return Err(format!("未知能力键：{key}"));
            }
            continue;
        };
        for part in json_value_list(value) {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            out.entry(cap)
                .or_default()
                .push(ResourcePattern::parse(cap, part));
        }
    }
    Ok(out)
}

pub(super) fn json_mode(
    object: &serde_json::Map<String, serde_json::Value>,
    default: CapMode,
) -> std::result::Result<CapMode, String> {
    for key in ["能力模式", "mode"] {
        if let Some(value) = object.get(key) {
            let raw = json_scalar(value);
            return CapMode::parse(&raw)
                .ok_or_else(|| format!("能力模式非法：{}（可选 声明/宽松）", raw.trim()));
        }
    }
    Ok(default)
}

/// 解析 JSON 宿主策略：顶层允许清单键，也接受 清单/tenant/host 子对象。
pub fn from_json(text: &str) -> std::result::Result<CapPolicy, String> {
    from_json_with_mode(text, default_mode())
}

pub fn from_json_with_mode(text: &str, default: CapMode) -> std::result::Result<CapPolicy, String> {
    let root: serde_json::Value =
        serde_json::from_str(text).map_err(|e| format!("能力策略 JSON 解析失败：{e}"))?;
    let object = root
        .as_object()
        .ok_or_else(|| "能力策略 JSON 顶层必须是对象".to_string())?;
    let mode = json_mode(object, default)?;
    for key in ["能力版本", "version"] {
        if let Some(value) = object.get(key) {
            check_version(&json_scalar(value))?;
        }
    }
    let mut layers = Vec::new();
    let mut manifest = CapLayer {
        layer: Layer::Manifest,
        grants: json_grants(object)?,
    };
    let mut has_manifest = !manifest.grants.is_empty();
    for key in ["清单", "manifest", "能力"] {
        if let Some(value) = object.get(key) {
            let sub = value
                .as_object()
                .ok_or_else(|| format!("{key} 必须是对象"))?;
            manifest.grants.extend(json_grants(sub)?);
            has_manifest = true;
            break;
        }
    }
    if has_manifest || mode.is_enforce() {
        layers.push(manifest);
    }
    for (keys, layer) in [
        (&["租户", "tenant"][..], Layer::Tenant),
        (&["宿主", "host"][..], Layer::Host),
    ] {
        for key in keys {
            if let Some(value) = object.get(*key) {
                let sub = value
                    .as_object()
                    .ok_or_else(|| format!("{key} 必须是对象"))?;
                layers.push(CapLayer {
                    layer,
                    grants: json_grants(sub)?,
                });
                break;
            }
        }
    }
    Ok(CapPolicy { mode, layers })
}

pub(super) fn has_capability_section(text: &str) -> bool {
    text.lines().any(|line| {
        let line = line.trim();
        line.starts_with('[')
            && line.ends_with(']')
            && is_capability_section(&line[1..line.len() - 1])
    })
}

pub(super) fn root_has_capability_keys(text: &str) -> bool {
    let map = crate::base::config::parse_ini(text);
    let Some(root) = map.get("") else {
        return false;
    };
    root.keys()
        .any(|key| key.starts_with("允许") || key == "能力模式" || key == "能力版本")
}

/// 宿主策略默认模式：运行期 `CAPABILITY_MODE` 优先，缺省用 settings。
pub fn default_mode() -> CapMode {
    match crate::host::settings::text_of("CAPABILITY_MODE", Some(crate::host::settings::CAPABILITY_MODE)) {
        Some(text) => CapMode::parse(&text).unwrap_or(CapMode::Legacy),
        None => CapMode::Legacy,
    }
}

pub fn load(path: &Path) -> std::result::Result<CapPolicy, String> {
    load_with_mode(path, default_mode())
}

pub fn load_with_mode(path: &Path, default: CapMode) -> std::result::Result<CapPolicy, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("能力策略文件读取失败：{}（{e}）", path.display()))?;
    let is_json = path
        .extension()
        .map(|ext| ext.to_string_lossy().eq_ignore_ascii_case("json"))
        .unwrap_or(false)
        || text.trim_start().starts_with('{');
    if is_json {
        from_json_with_mode(&text, default)
    } else {
        from_ini_with_mode(&text, default)
    }
}

/// 读取清单文件中的能力段；没有能力段时返回 None（不安装策略）。
pub fn load_manifest(path: &Path) -> std::result::Result<Option<CapPolicy>, String> {
    load_manifest_with_mode(path, default_mode())
}

pub fn load_manifest_with_mode(
    path: &Path,
    default: CapMode,
) -> std::result::Result<Option<CapPolicy>, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("清单文件读取失败：{}（{e}）", path.display()))?;
    let is_json = path
        .extension()
        .map(|ext| ext.to_string_lossy().eq_ignore_ascii_case("json"))
        .unwrap_or(false)
        || text.trim_start().starts_with('{');
    if is_json {
        return Ok(Some(from_json_with_mode(&text, default)?));
    }
    if !has_capability_section(&text) && !root_has_capability_keys(&text) {
        return Ok(None);
    }
    Ok(Some(from_ini_with_mode(&text, default)?))
}

/// Engine 启动时安装策略：宿主策略文件优先，其次 nebula.ini [能力]。
/// 运行期 `CAPABILITY_MODE = "enforce"` 时即使没有策略文件也安装空策略（全部拒绝）。
pub fn install_from_settings() -> std::result::Result<(), String> {
    let mode = default_mode();
    let configured = crate::host::settings::text_of("CAPABILITY_POLICY", crate::host::settings::CAPABILITY_POLICY);
    let configured = configured.as_deref().map(str::trim).filter(|path| !path.is_empty());
    let mut loaded = match configured {
        Some(path) => Some(load_with_mode(Path::new(path), mode)?),
        None => {
            let manifest = crate::base::paths::app_dir_path().join(crate::base::paths::PKG_MANIFEST_FILE);
            if manifest.is_file() {
                load_manifest_with_mode(&manifest, mode)?
            } else {
                None
            }
        }
    };
    if mode.is_enforce() {
        match loaded.as_mut() {
            Some(policy) => {
                policy.mode = CapMode::Enforce;
                policy.ensure_manifest_layer();
            }
            None => loaded = Some(CapPolicy::enforce_empty()),
        }
    }
    if let Some(policy) = loaded {
        set_policy(policy);
    }
    Ok(())
}
