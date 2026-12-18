use super::*;

pub(super) fn split_ini_node(node: &str) -> (String, String) {
    match node.rfind('.') {
        Some(i) => (node[..i].to_string(), node[i + 1..].to_string()),
        None => (String::new(), node.to_string()),
    }
}

// ---------------------------------------------------------------------------
// INI
// ---------------------------------------------------------------------------

pub(crate) type IniMap = IndexMap<String, IndexMap<String, Node>>;

pub(crate) fn parse_ini(text: &str) -> IniMap {
    let mut map: IniMap = IndexMap::new();
    let mut section = String::new();
    let mut last_key: Option<String> = None;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    for raw in text.split('\n') {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        let line = raw.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].trim().to_string();
            last_key = None;
            continue;
        }
        // 缩进且不含 `=` 的行是上一个键的续行（描述可写多行）。
        if raw.starts_with([' ', '\t']) && !line.contains('=') {
            if let Some(key) = &last_key {
                if let Some(Node::Str(value)) = map
                    .get_mut(&section)
                    .and_then(|sec| sec.get_mut(key))
                {
                    if !value.is_empty() {
                        value.push('\n');
                    }
                    value.push_str(line);
                    continue;
                }
            }
        }
        if let Some((k, v)) = line.split_once('=').or_else(|| line.split_once(':')) {
            let key = k.trim().to_string();
            map.entry(section.clone())
                .or_default()
                .insert(key.clone(), Node::Str(v.trim().to_string()));
            last_key = Some(key);
        }
    }
    map
}

pub(super) fn root_from_ini(map: &IniMap) -> Node {
    let mut root = IndexMap::new();
    for (name, sec) in map {
        if name.is_empty() {
            for (k, v) in sec {
                root.insert(k.clone(), v.clone());
            }
        } else {
            let child = root
                .entry(name.clone())
                .or_insert_with(|| Node::Map(IndexMap::new()));
            if let Node::Map(m) = child {
                for (k, v) in sec {
                    m.insert(k.clone(), v.clone());
                }
            }
        }
    }
    Node::Map(root)
}

pub(super) fn dump_ini(map: &IniMap) -> String {
    let mut out = String::new();
    if let Some(sec) = map.get("") {
        for (k, v) in sec {
            out.push_str(&format!("{} = {}\n", k, v.as_text()));
        }
    }
    for (name, sec) in map {
        if name.is_empty() {
            continue;
        }
        out.push_str(&format!("\n[{}]\n", name));
        for (k, v) in sec {
            out.push_str(&format!("{} = {}\n", k, v.as_text()));
        }
    }
    out
}
