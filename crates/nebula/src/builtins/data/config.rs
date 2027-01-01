use std::path::{Path, PathBuf};

use indexmap::IndexMap;

use super::{err};
use crate::base::config::{self, ConfigDoc};
use crate::builtins::string::go_json_marshal_j;
use crate::runtime::core::value::Value;
use serde_json::Value as J;

fn config_path(file_name: &str) -> String {
    config::resolve_path(file_name)
}

fn load_doc(file_name: &str) -> Result<ConfigDoc, crate::base::error::EngineError> {
    if file_name.is_empty() {
        return Err(err("文件名不能为空"));
    }
    let path = PathBuf::from(config_path(file_name));
    ConfigDoc::load(&path).map_err(err)
}

/// 内置函数「读配置」实现。
pub(crate) fn config_read(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    if d.inputs.is_empty() {
        return Err(err("参数不足：$读配置 文件 [节点] [默认值]$"));
    }
    let doc = load_doc(&d.inputs.string(1))?;
    let node = d.inputs.string(2);
    if node.trim().is_empty() {
        return Ok(doc.root.to_value());
    }
    let default_val = d.inputs.string_default(3, "");
    Ok(Value::Str(doc.effective_text(&node, &default_val)))
}

/// 内置函数「读配置文本」实现。
pub(crate) fn config_read_text(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    if d.inputs.len() < 2 {
        return Err(err("参数不足：$读配置文本 文本 格式 [节点] [默认值]$"));
    }
    let text = d.inputs.string(1);
    let kind = config::kind_from_name(&d.inputs.string(2)).map_err(err)?;
    let doc = ConfigDoc::from_text(kind, &text).map_err(err)?;
    let node = d.inputs.string(3);
    if node.trim().is_empty() {
        return Ok(doc.root.to_value());
    }
    let default_val = d.inputs.string_default(4, "");
    Ok(Value::Str(doc.effective_text(&node, &default_val)))
}

/// 内置函数「配置值」实现。
pub(crate) fn config_value(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    if d.inputs.len() < 2 {
        return Err(err("参数不足：$配置值 文件 节点 [默认值]$"));
    }
    let doc = load_doc(&d.inputs.string(1))?;
    let node = d.inputs.string(2);
    let default_val = d.inputs.string_default(3, "");
    Ok(doc.effective_value(&node, &default_val))
}

/// 内置函数「配置节」实现。
pub(crate) fn config_section(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    if d.inputs.len() < 2 {
        return Err(err("参数不足：$配置节 文件 [前缀]$"));
    }
    let doc = load_doc(&d.inputs.string(1))?;
    let prefix = d.inputs.string_default(2, "");
    let arr: Vec<J> = doc
        .top_keys()
        .into_iter()
        .filter(|n| prefix.is_empty() || n.starts_with(&prefix))
        .map(J::String)
        .collect();
    Ok(Value::Str(go_json_marshal_j(&J::Array(arr))))
}

/// 内置函数「删配置节」实现。
pub(crate) fn config_section_delete(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    if d.inputs.len() < 2 {
        return Err(err("参数不足：$删配置节 文件 节名$"));
    }
    let file_name = d.inputs.string(1);
    if file_name.is_empty() {
        return Err(err("文件名不能为空"));
    }
    let section = d.inputs.string(2);
    if section.trim().is_empty() {
        return Err(err("节名不能为空"));
    }
    let path = PathBuf::from(config_path(&file_name));
    let mut doc = ConfigDoc::load(&path).map_err(err)?;
    if let config::Node::Map(m) = &mut doc.root {
        m.shift_remove(section.trim());
    }
    let text = config::yaml_dump(&doc.root, 0);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| err(format!("创建配置目录失败：{e}")))?;
    }
    std::fs::write(&path, text).map_err(|e| err(format!("写入配置失败：{e}")))?;
    Ok(Value::Str(String::new()))
}

/// 内置函数「写配置」实现。
pub(crate) fn config_write(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    if d.inputs.len() < 2 {
        return Err(err("参数不足：$写配置 文件 节点 [值]$"));
    }
    let file_name = d.inputs.string(1);
    if file_name.is_empty() {
        return Err(err("文件名不能为空"));
    }
    let path = config_path(&file_name);
    let node = d.inputs.string(2);
    let value = d.inputs.string_default(3, "");
    config::write_setting(Path::new(&path), &node, &value).map_err(err)?;
    Ok(Value::Str(String::new()))
}

/// 内置函数「校验配置」实现。
pub(crate) fn config_validate(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    if d.inputs.len() < 2 {
        return Err(err("参数不足：$校验配置 文件 规则$"));
    }
    let doc = load_doc(&d.inputs.string(1))?;
    let Some(rule_value) = d.inputs.get(2) else {
        return Err(err("参数不足：$校验配置 文件 规则$"));
    };
    let rules = rules_json(rule_value);
    let issues = config::validate(&doc, &rules);
    let mut out = IndexMap::new();
    out.insert("有效".to_string(), Value::Bool(issues.is_empty()));
    out.insert(
        "错误".to_string(),
        Value::list(issues.iter().map(issue_value).collect()),
    );
    Ok(Value::map(out))
}

/// 内置函数「配置密钥」实现。
pub(crate) fn config_secret(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    if d.inputs.len() < 2 {
        return Err(err("参数不足：$配置密钥 文件 节点$"));
    }
    let doc = load_doc(&d.inputs.string(1))?;
    let node = d.inputs.string(2);
    let raw = doc.effective_text(&node, "");
    if raw.trim().is_empty() {
        return Err(err(format!("配置项为空：{}", node)));
    }
    let secret = config::resolve_secret(&raw, &doc.path).map_err(err)?;
    Ok(Value::Str(secret))
}

fn rules_json(v: &Value) -> J {
    match v {
        Value::Str(s) => serde_json::from_str(s).unwrap_or_else(|_| J::String(s.clone())),
        _ => crate::runtime::core::value::convert::value_to_json(v),
    }
}

fn issue_value(issue: &config::SchemaIssue) -> Value {
    let mut m = IndexMap::new();
    m.insert("路径".to_string(), Value::Str(issue.path.clone()));
    m.insert("规则".to_string(), Value::Str(issue.rule.clone()));
    m.insert("预期".to_string(), Value::Str(issue.expected.clone()));
    m.insert("实际".to_string(), Value::Str(issue.actual.clone()));
    Value::map(m)
}
