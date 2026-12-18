use super::*;

// ---------------------------------------------------------------------------
// 写入、secret、schema
// ---------------------------------------------------------------------------

pub fn write_setting(path: &Path, node: &str, value: &str) -> Result<(), String> {
    let current = read_for_update(path)?;
    let out = match ConfigKind::for_path(path) {
        ConfigKind::Yaml => {
            let mut root = parse_yaml(&current);
            set_yaml_path(&mut root, &split_dot(node), value);
            yaml_dump(&root, 0)
        }
        ConfigKind::Ini => {
            let mut map = parse_ini(&current);
            let (section, key) = split_ini_node(node);
            map.entry(section)
                .or_default()
                .insert(key, Node::Str(value.to_string()));
            dump_ini(&map)
        }
    };
    if out.len() as u64 > MAX_CONFIG_BYTES {
        return Err(format!(
            "写入后的配置过大：{}（上限 {} 字节）",
            path.display(),
            MAX_CONFIG_BYTES
        ));
    }
    crate::base::fs::atomic_fs::write_atomic(path, out.as_bytes())
        .map_err(|e| format!("写入配置失败：{}（{}）", path.display(), e))
}

pub(super) fn read_for_update(path: &Path) -> Result<String, String> {
    match fs::metadata(path) {
        Ok(meta) => {
            if meta.len() > MAX_CONFIG_BYTES {
                return Err(format!(
                    "配置文件过大：{}（上限 {} 字节）",
                    path.display(),
                    MAX_CONFIG_BYTES
                ));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(String::new()),
        Err(e) => return Err(format!("读取配置失败：{}（{}）", path.display(), e)),
    }
    fs::read_to_string(path).map_err(|e| format!("读取配置失败：{}（{}）", path.display(), e))
}
