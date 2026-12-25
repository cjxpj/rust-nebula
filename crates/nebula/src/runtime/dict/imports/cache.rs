use super::*;

pub(super) fn build_dic_to_json(d: &BuildDic) -> serde_json::Value {
    let code = crate::lang::compile::encode_instrs(&d.precompiled_instrs());
    serde_json::json!({
        "trigger": d.trigger,
        "text": d.text,
        "line_nums": d.line_nums,
        "param_rule": d.param_rule,
        "ret_type": d.ret_type.as_ref().map(|t| t.display()),
        "type_params": d.type_params,
        "desc": d.desc,
        "trigger_line": d.trigger_line,
        "private": d.private,
        "owner": d.owner.as_deref(),
        "source_lib": d.source_lib.as_deref(),
        "source_path": d.source_path.as_ref(),
        "auto_import": d.auto_import,
        "decorators": d.decorators,
        "pointer_var": d.pointer_var,
        "code": code,
    })
}

pub(super) fn build_dic_from_json(j: &serde_json::Value) -> BuildDic {
    let strs = |k: &str| -> Vec<String> {
        j.get(k)
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default()
    };
    let nums = |k: &str| -> Vec<i64> {
        j.get(k)
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_i64()).collect())
            .unwrap_or_default()
    };
    // 预编译字节码同时挂到两个槽位：函数调用与词条入口都直接执行预编译指令，不再回退源码编译。
    let compiled = match j.get("code").and_then(|c| c.as_str()) {
        Some(code) => std::sync::Arc::new(crate::runtime::core::model::CompiledBody::lazy(code.to_string())),
        None => std::sync::Arc::new(crate::runtime::core::model::CompiledBody::none()),
    };
    let compiled_lines = compiled.clone();
    let type_params = strs("type_params");
    BuildDic {
        trigger: j
            .get("trigger")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        text: strs("text"),
        line_nums: nums("line_nums"),
        param_rule: j
            .get("param_rule")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        param_spec: std::sync::OnceLock::new(),
        ret_type: j
            .get("ret_type")
            .and_then(|v| v.as_str())
            .and_then(|s| crate::lang::types::parse_type_in(s, &type_params).ok()),
        type_params,
        desc: j
            .get("desc")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        trigger_line: j.get("trigger_line").and_then(|v| v.as_i64()).unwrap_or(0),
        owner: j
            .get("owner")
            .and_then(|v| v.as_str())
            .map(|s| Arc::<str>::from(s)),
        source_lib: j
            .get("source_lib")
            .and_then(|v| v.as_str())
            .map(|s| Arc::<str>::from(s)),
        source_path: Arc::<str>::from(j.get("source_path").and_then(|v| v.as_str()).unwrap_or("")),
        private: j.get("private").and_then(|v| v.as_bool()).unwrap_or(false),
        auto_import: j
            .get("auto_import")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        decorators: j
            .get("decorators")
            .cloned()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default(),
        pointer_var: j
            .get("pointer_var")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()),
        compiled,
        compiled_lines,
        compiled_debug: Arc::new(crate::runtime::core::model::CompiledBody::none()),
        compiled_lines_debug: Arc::new(crate::runtime::core::model::CompiledBody::none()),
        var_needs: std::sync::OnceLock::new(),
        #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
        jit: Arc::new(Default::default()),
    }
}

pub(super) fn funcs_to_json(m: &HashMap<String, Vec<Arc<BuildDic>>>) -> serde_json::Value {
    let mut o = serde_json::Map::new();
    for (k, v) in m {
        o.insert(
            k.clone(),
            serde_json::Value::Array(v.iter().map(|d| build_dic_to_json(d)).collect()),
        );
    }
    serde_json::Value::Object(o)
}

pub(super) fn funcs_from_json(j: &serde_json::Value) -> HashMap<String, Vec<Arc<BuildDic>>> {
    let mut m = HashMap::new();
    if let Some(o) = j.as_object() {
        for (k, v) in o {
            if let Some(a) = v.as_array() {
                m.insert(
                    k.clone(),
                    a.iter().map(|d| Arc::new(build_dic_from_json(d))).collect(),
                );
            }
        }
    }
    m
}

/// 序列化可序列化的编译产物子集；含 bot 注入（my_func 非空或非注入类的方法非空）时返回 None。
pub(super) fn build_value_serializable(v: &BuildValue) -> Option<serde_json::Value> {
    if !v.my_func.is_empty() {
        return None;
    }
    let injected = injected_class_names();
    for (name, c) in &v.class {
        if !c.fn_map.is_empty() && !injected.contains(name) {
            return None;
        }
    }
    let mut class_obj = serde_json::Map::new();
    for (name, c) in &v.class {
        class_obj.insert(name.clone(), funcs_to_json(&c.dic_funcs));
    }
    let mut interface_obj = serde_json::Map::new();
    for (name, decl) in &v.interfaces {
        let methods: Vec<serde_json::Value> = decl
            .methods
            .iter()
            .map(|m| {
                serde_json::json!({
                    "name": m.name,
                    "params": m.params,
                    "ret_type": m.ret_type,
                })
            })
            .collect();
        interface_obj.insert(
            name.clone(),
            serde_json::json!({ "methods": methods, "line": decl.line }),
        );
    }
    let interface_impls: Vec<serde_json::Value> = v
        .interface_impls
        .iter()
        .map(
            |i| serde_json::json!({ "class": i.class, "interfaces": i.interfaces, "line": i.line }),
        )
        .collect();
    let mut enum_obj = serde_json::Map::new();
    for (name, decl) in &v.enums {
        let variants: Vec<serde_json::Value> = decl
            .variants
            .iter()
            .map(|x| serde_json::json!({ "name": x.name, "fields": x.fields }))
            .collect();
        enum_obj.insert(
            name.clone(),
            serde_json::json!({ "variants": variants, "line": decl.line }),
        );
    }
    let mut json_fields_obj = serde_json::Map::new();
    for (name, fields) in &v.json_fields {
        let fields: Vec<serde_json::Value> = fields
            .iter()
            .map(|(field, ty)| serde_json::json!({ "name": field, "type": ty.display() }))
            .collect();
        json_fields_obj.insert(name.clone(), serde_json::Value::Array(fields));
    }
    let mut res_obj = serde_json::Map::new();
    for (k, val) in &v.resources {
        res_obj.insert(k.clone(), crate::runtime::core::value::convert::value_to_json(val));
    }
    let mut json_names: Vec<String> = v.json_names.iter().cloned().collect();
    json_names.sort();
    let once: Vec<String> = v.once_resources.iter().cloned().collect();
    let deco_vars: Vec<serde_json::Value> = v
        .deco_vars
        .iter()
        .map(|(owner, name, funcs)| serde_json::json!({ "owner": owner, "name": name, "funcs": funcs }))
        .collect();
    let injections: Vec<serde_json::Value> = v
        .injections
        .iter()
        .map(|i| {
            let target = match &i.target {
                crate::runtime::core::model::InjectionTarget::Local { var, index } => {
                    serde_json::json!({ "kind": "local", "var": var, "index": index })
                }
                crate::runtime::core::model::InjectionTarget::Library { lib, name } => {
                    serde_json::json!({ "kind": "library", "lib": lib, "name": name })
                }
                crate::runtime::core::model::InjectionTarget::LibraryList { lib, var, index } => {
                    serde_json::json!({ "kind": "library_list", "lib": lib, "var": var, "index": index })
                }
            };
            serde_json::json!({ "target": target, "entry": build_dic_to_json(&i.entry) })
        })
        .collect();
    let warnings: Vec<serde_json::Value> = v
        .warnings
        .iter()
        .map(|w| {
            serde_json::json!({
                "code": w.code,
                "line": w.line,
                "column": w.column,
                "file": w.file,
                "text": w.text,
                "level": w.level,
            })
        })
        .collect();
    // 运行期画像：合并已有提示与当前 JIT 热点（不保存任何用户值）。
    let mut hot_funcs = v.profile.hot_funcs.clone();
    #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
    hot_funcs.extend(crate::runtime::exec::jit::hot_funcs(v));
    hot_funcs.sort();
    hot_funcs.dedup();
    Some(serde_json::json!({
        "version": DIC_CACHE_VERSION,
        "profile": { "hot_funcs": hot_funcs },
        "dic": v.dic.iter().map(|d| build_dic_to_json(d)).collect::<Vec<_>>(),
        "dic_funcs": funcs_to_json(&v.dic_funcs),
        "class": serde_json::Value::Object(class_obj),
        "interfaces": serde_json::Value::Object(interface_obj),
        "interface_impls": interface_impls,
        "enums": serde_json::Value::Object(enum_obj),
        "json_fields": serde_json::Value::Object(json_fields_obj),
        "json_names": json_names,
        "bot_imports": v.bot_imports,
        "warnings": warnings,
        "resources": serde_json::Value::Object(res_obj),
        "once_resources": once,
        "deco_vars": deco_vars,
        "injections": injections,
    }))
}

/// 从序列化 JSON 重建 BuildValue（MyFunc 与 Class.Fn 为空）。
pub(super) fn build_value_from_json(j: &serde_json::Value) -> Option<BuildValue> {
    let mut v = BuildValue::new();
    if let Some(p) = j.get("profile") {
        if let Some(a) = p.get("hot_funcs").and_then(|x| x.as_array()) {
            v.profile.hot_funcs = a
                .iter()
                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                .collect();
            v.profile.hot_funcs.sort();
            v.profile.hot_funcs.dedup();
        }
    }
    if let Some(a) = j.get("dic").and_then(|x| x.as_array()) {
        v.dic = a.iter().map(|d| Arc::new(build_dic_from_json(d))).collect();
    }
    if let Some(df) = j.get("dic_funcs") {
        v.dic_funcs = funcs_from_json(df);
    }
    if let Some(co) = j.get("class").and_then(|x| x.as_object()) {
        let mut m = HashMap::new();
        for (name, cf) in co {
            let local_value = Val::arc();
            local_value.set_class_name(Some(name.clone()));
            m.insert(
                name.clone(),
                Arc::new(DicClass {
                    local_value,
                    dic_funcs: Arc::new(funcs_from_json(cf)),
                    fn_map: Arc::new(HashMap::new()),
                }),
            );
        }
        v.class = m;
        // 缓存不保存类定义 Val：重建后按 dic_funcs 里的 静态/属性 词条还原。
        crate::runtime::core::model::apply_class_metadata(&v.class);
        v.refresh_has_classes();
    }
    if let Some(io) = j.get("interfaces").and_then(|x| x.as_object()) {
        for (name, decl) in io {
            let methods = decl
                .get("methods")
                .and_then(|x| x.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|m| {
                            let mname = m.get("name")?.as_str()?.to_string();
                            let params =
                                m.get("params").and_then(|x| x.as_u64()).map(|n| n as usize);
                            let ret_type = m
                                .get("ret_type")
                                .and_then(|x| x.as_str())
                                .map(|s| s.to_string());
                            Some(InterfaceMethod {
                                name: mname,
                                params,
                                ret_type,
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            let line = decl.get("line").and_then(|x| x.as_i64()).unwrap_or(0);
            v.interfaces.insert(
                name.clone(),
                InterfaceDecl {
                    name: name.clone(),
                    methods,
                    line,
                },
            );
        }
    }
    if let Some(a) = j.get("interface_impls").and_then(|x| x.as_array()) {
        for i in a {
            let Some(class) = i.get("class").and_then(|x| x.as_str()) else {
                continue;
            };
            let interfaces = i
                .get("interfaces")
                .and_then(|x| x.as_array())
                .map(|xs| {
                    xs.iter()
                        .filter_map(|x| x.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            let line = i.get("line").and_then(|x| x.as_i64()).unwrap_or(0);
            v.interface_impls.push(InterfaceImpl {
                class: class.to_string(),
                interfaces,
                line,
            });
        }
    }
    if let Some(eo) = j.get("enums").and_then(|x| x.as_object()) {
        for (name, decl) in eo {
            let variants = decl
                .get("variants")
                .and_then(|x| x.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|v| {
                            let vname = v.get("name")?.as_str()?.to_string();
                            let fields = v
                                .get("fields")
                                .and_then(|f| f.as_array())
                                .map(|fs| {
                                    fs.iter()
                                        .filter_map(|f| f.as_str().map(|s| s.to_string()))
                                        .collect()
                                })
                                .unwrap_or_default();
                            Some(EnumVariant {
                                name: vname,
                                fields,
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            let line = decl.get("line").and_then(|x| x.as_i64()).unwrap_or(0);
            v.enums.insert(
                name.clone(),
                EnumDecl {
                    name: name.clone(),
                    variants,
                    line,
                },
            );
        }
    }
    if let Some(jf) = j.get("json_fields").and_then(|x| x.as_object()) {
        for (name, fields) in jf {
            let defs = fields
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|f| {
                            let field = f.get("name")?.as_str()?.to_string();
                            let ty = f
                                .get("type")
                                .and_then(|x| x.as_str())
                                .and_then(|t| crate::lang::types::parse_type(t).ok())
                                .unwrap_or(crate::lang::types::Type::Any);
                            Some((field, ty))
                        })
                        .collect()
                })
                .unwrap_or_default();
            v.json_fields.insert(name.clone(), defs);
        }
    }
    if let Some(a) = j.get("json_names").and_then(|x| x.as_array()) {
        v.json_names = a
            .iter()
            .filter_map(|x| x.as_str().map(|s| s.to_string()))
            .collect();
    }
    merge_injected_classes(&mut v.class);
    v.refresh_has_classes();
    if let Some(a) = j.get("bot_imports").and_then(|x| x.as_array()) {
        v.bot_imports = a
            .iter()
            .filter_map(|x| x.as_str().map(|s| s.to_string()))
            .collect();
    }
    if let Some(a) = j.get("warnings").and_then(|x| x.as_array()) {
        v.warnings = a
            .iter()
            .map(|w| BuildWarning {
                code: w
                    .get("code")
                    .and_then(|x| x.as_str())
                    .unwrap_or(crate::lang::diagnostic::code::GENERIC)
                    .to_string(),
                line: w.get("line").and_then(|x| x.as_i64()).unwrap_or(0),
                column: w.get("column").and_then(|x| x.as_i64()).unwrap_or(1),
                file: w
                    .get("file")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string(),
                text: w
                    .get("text")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string(),
                level: w
                    .get("level")
                    .and_then(|x| x.as_str())
                    .unwrap_or("warning")
                    .to_string(),
            })
            .collect();
    }
    if let Some(ro) = j.get("resources").and_then(|x| x.as_object()) {
        let mut m = HashMap::new();
        for (k, val) in ro {
            m.insert(k.clone(), crate::runtime::core::value::convert::json_to_value(val));
        }
        v.resources = m;
    }
    if let Some(a) = j.get("once_resources").and_then(|x| x.as_array()) {
        v.once_resources = a
            .iter()
            .filter_map(|x| x.as_str().map(|s| s.to_string()))
            .collect();
    }
    if let Some(a) = j.get("deco_vars").and_then(|x| x.as_array()) {
        v.deco_vars = a
            .iter()
            .filter_map(|x| {
                let owner = x
                    .get("owner")
                    .and_then(|o| o.as_str())
                    .map(|s| s.to_string());
                let name = x.get("name")?.as_str()?.to_string();
                let funcs = x
                    .get("funcs")
                    .and_then(|f| f.as_array())
                    .map(|fs| {
                        fs.iter()
                            .filter_map(|f| f.as_str().map(|s| s.to_string()))
                            .collect()
                    })
                    .unwrap_or_default();
                Some((owner, name, funcs))
            })
            .collect();
    }
    if let Some(a) = j.get("injections").and_then(|x| x.as_array()) {
        for item in a {
            let Some(t) = item.get("target") else { continue };
            let Some(entry) = item.get("entry") else { continue };
            let kind = t.get("kind").and_then(|x| x.as_str()).unwrap_or("");
            let str_of = |k: &str| t.get(k).and_then(|x| x.as_str()).map(|s| s.to_string());
            let target = match kind {
                "local" => match (str_of("var"), str_of("index")) {
                    (Some(var), Some(index)) => {
                        crate::runtime::core::model::InjectionTarget::Local { var, index }
                    }
                    _ => continue,
                },
                "library" => match (str_of("lib"), str_of("name")) {
                    (Some(lib), Some(name)) => {
                        crate::runtime::core::model::InjectionTarget::Library { lib, name }
                    }
                    _ => continue,
                },
                "library_list" => match (str_of("lib"), str_of("var"), str_of("index")) {
                    (Some(lib), Some(var), Some(index)) => {
                        crate::runtime::core::model::InjectionTarget::LibraryList { lib, var, index }
                    }
                    _ => continue,
                },
                _ => continue,
            };
            v.injections.push(crate::runtime::core::model::FuncInjection {
                target,
                entry: std::sync::Arc::new(build_dic_from_json(entry)),
            });
        }
    }
    Some(v)
}

/// 将编译产物序列化为 JSON 字节。
pub fn marshal_build_value(v: &BuildValue) -> Result<Vec<u8>> {
    let j = build_value_serializable(v)
        .ok_or_else(|| EngineError::new("词库含自定义函数（bot 注入），暂不支持序列化"))?;
    serde_json::to_vec(&j).map_err(|e| EngineError::new(e.to_string()))
}

/// 反序列化编译产物并重建 BuildValue。
pub fn unmarshal_build_value(data: &[u8]) -> Result<BuildValue> {
    let j: serde_json::Value =
        serde_json::from_slice(data).map_err(|e| EngineError::new(e.to_string()))?;
    if let Some(ver) = j.get("version").and_then(|x| x.as_i64()) {
        if ver != DIC_CACHE_VERSION {
            return Err(EngineError::new(format!(
                "编译产物版本不匹配：期望 {}，实际 {}",
                DIC_CACHE_VERSION, ver
            )));
        }
    }
    build_value_from_json(&j).ok_or_else(|| EngineError::new("解码编译产物失败"))
}

/// 词库编译缓存目录（应用数据目录下的「私有目录/.dic_cache」）。
pub fn dic_cache_dir() -> String {
    crate::base::paths::app_dir_path()
        .join(crate::base::paths::private_dir_name())
        .join(".dic_cache")
        .to_string_lossy()
        .into_owned()
}

/// 返回某词库应使用的缓存目录： 词库在账号目录内时收敛到 <账号>/<私有目录>/.dic_cache，避免缓存散落到各机器人目录、 或混进网站词库目录被当作词库列出；否则用默认目录。
pub fn dic_cache_dir_for(dic_path: &str) -> String {
    if let Some(account) = crate::base::paths::account_root_of(dic_path) {
        return Path::new(&account)
            .join(crate::base::paths::private_dir_name())
            .join(".dic_cache")
            .to_string_lossy()
            .into_owned();
    }
    dic_cache_dir()
}

/// 某词库在指定缓存目录下的缓存文件路径（<sha256 摘要>.gob）。
pub fn dic_cache_path(cache_dir: &str, dic_path: &str) -> String {
    Path::new(cache_dir)
        .join(format!("{}.gob", dic_hash(dic_path)))
        .to_string_lossy()
        .into_owned()
}

pub(super) fn build_cache_json(
    value: &BuildValue,
    deps: &HashMap<String, String>,
) -> Option<serde_json::Value> {
    let mut j = build_value_serializable(value)?;
    if let Some(o) = j.as_object_mut() {
        o.insert("version".to_string(), serde_json::json!(DIC_CACHE_VERSION));
        o.insert("deps".to_string(), serde_json::json!(deps));
    }
    Some(j)
}

/// 将编译结果写入磁盘缓存（临时文件 + 原子替换）。
pub fn save_dic_cache(
    cache_dir: &str,
    dic_path: &str,
    value: &BuildValue,
    deps: &HashMap<String, String>,
) {
    let Some(j) = build_cache_json(value, deps) else {
        return;
    };
    let Ok(data) = serde_json::to_vec(&j) else {
        return;
    };
    write_dic_cache_file(cache_dir, dic_path, &data);
}

/// 将已编码的缓存字节写入磁盘（唯一临时文件 + 原子替换）。
pub fn write_dic_cache_file(cache_dir: &str, dic_path: &str, data: &[u8]) {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);

    let p = dic_cache_path(cache_dir, dic_path);
    let pb = PathBuf::from(&p);
    if let Some(dir) = pb.parent() {
        if !dir.as_os_str().is_empty() {
            let _ = fs::create_dir_all(dir);
        }
    }
    let tmp = format!(
        "{}.{}.{}.tmp",
        p,
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    );
    if fs::write(&tmp, data).is_err() {
        let _ = fs::remove_file(&tmp);
        return;
    }
    if fs::rename(&tmp, &p).is_err() {
        let _ = fs::remove_file(&tmp);
    }
}

/// 读取并校验磁盘编译缓存；命中则返回重建的 BuildValue。
pub fn load_dic_cache(cache_dir: &str, dic_path: &str, main_hash: &str) -> Option<BuildValue> {
    let p = dic_cache_path(cache_dir, dic_path);
    let data = fs::read(&p).ok()?;
    let j: serde_json::Value = serde_json::from_slice(&data).ok()?;
    if j.get("version").and_then(|v| v.as_i64()) != Some(DIC_CACHE_VERSION) {
        return None;
    }
    let deps: HashMap<String, String> = j
        .get("deps")
        .and_then(|d| serde_json::from_value(d.clone()).ok())
        .unwrap_or_default();
    if deps.get(dic_path).map(|s| s.as_str()) != Some(main_hash) {
        return None;
    }
    for (dep, h) in deps.iter() {
        if dep == dic_path {
            continue;
        }
        let (hash, encrypted) = memoized_dep_fingerprint(dep)?;
        if &hash != h {
            return None;
        }
        if encrypted {
            return None;
        }
    }
    let mut v = build_value_from_json(&j)?;
    v.deps = deps;
    Some(v)
}

/// 删除单个词库的磁盘编译缓存（引入失败的结果不落盘，避免补装库后仍读到旧错误）。
pub fn remove_dic_cache(cache_dir: &str, dic_path: &str) {
    let _ = fs::remove_file(dic_cache_path(cache_dir, dic_path));
}

/// 清空磁盘编译缓存目录。
pub fn clear_dic_cache(cache_dir: &str) {
    let _ = fs::remove_dir_all(cache_dir);
}

pub struct DicCacheItem {
    pub name: String,
    pub dic_path: String,
    pub size: i64,
    pub mod_time: i64,
    pub deps: usize,
}

/// 列出磁盘编译缓存，按写入时间倒序。
pub fn list_dic_cache() -> Vec<DicCacheItem> {
    let dir = dic_cache_dir();
    let mut items: Vec<DicCacheItem> = Vec::new();
    let Ok(rd) = fs::read_dir(&dir) else {
        return items;
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !name.ends_with(".gob") {
            continue;
        }
        let Ok(md) = e.metadata() else {
            continue;
        };
        if md.is_dir() {
            continue;
        }
        let mod_time = md
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let mut item = DicCacheItem {
            name: name.clone(),
            dic_path: String::new(),
            size: md.len() as i64,
            mod_time,
            deps: 0,
        };
        if let Ok(data) = fs::read(e.path()) {
            if let Ok(j) = serde_json::from_slice::<serde_json::Value>(&data) {
                if let Some(deps) = j.get("deps").and_then(|d| d.as_object()) {
                    item.deps = deps.len();
                    for dep in deps.keys() {
                        if format!("{}.gob", dic_hash(dep)) == name {
                            item.dic_path = dep.clone();
                            break;
                        }
                    }
                }
            }
        }
        items.push(item);
    }
    items.sort_by(|a, b| b.mod_time.cmp(&a.mod_time));
    items
}
