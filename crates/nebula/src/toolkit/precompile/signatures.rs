//! 库接口签名导出（T-G4）：公开函数 / 类方法 / 构造器 / 公开结构体 / 接口成员的结构化签名。
//!
//! 供 `nebula types --lib`、LSP 索引与跨库静态检查共用；`$引入` 的签名合并由
//! [crate::lang::parser] 编译产物负责，[crate::toolkit::precompile::typecheck] 消费。

use std::collections::HashMap;
use std::sync::Arc;

use crate::runtime::core::inputs::parse_param_spec;
use crate::runtime::core::model::{BuildDic, DicClass, InterfaceDecl};
use crate::lang::types::Type;

/// 单个形参的签名。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParamSig {
    pub name: String,
    pub ty: Option<String>,
    pub ptr: bool,
    pub optional: bool,
    pub default: Option<String>,
}

/// 函数 / 方法 / 构造器签名。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FuncSig {
    pub name: String,
    /// `公开函数` / `函数`。
    pub category: String,
    pub public: bool,
    pub params: Vec<ParamSig>,
    pub rest: Option<ParamSig>,
    pub ret: Option<String>,
    pub type_params: Vec<String>,
    pub owner: Option<String>,
}

impl FuncSig {
    /// 单行可读签名：`[公开函数]名 甲=数值, 乙=文本? => 数值`。
    pub fn summary(&self) -> String {
        let mut out = format!("[{}]{}", self.category, self.name);
        if !self.type_params.is_empty() {
            out.push('<');
            out.push_str(&self.type_params.join(", "));
            out.push('>');
        }
        let mut parts: Vec<String> = self.params.iter().map(ParamSig::summary).collect();
        if let Some(rest) = &self.rest {
            parts.push(format!("...{}", rest.summary()));
        }
        for part in parts {
            out.push(' ');
            out.push_str(&part);
        }
        if let Some(ret) = &self.ret {
            out.push_str(" => ");
            out.push_str(ret);
        }
        out
    }
}

impl ParamSig {
    /// 单行形参：`*甲=数值` / `乙=文本:默认`。
    pub fn summary(&self) -> String {
        let mut out = String::new();
        if self.ptr {
            out.push('*');
        }
        out.push_str(&self.name);
        if let Some(ty) = &self.ty {
            out.push('=');
            out.push_str(ty);
        }
        if let Some(d) = &self.default {
            out.push(':');
            out.push_str(d);
        }
        out
    }
}

/// 类签名：父类、构造器与方法。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClassSig {
    pub name: String,
    pub parent: Option<String>,
    pub constructors: Vec<FuncSig>,
    pub methods: Vec<FuncSig>,
}

/// 结构体签名（`[JSON]` / `[公开JSON]`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StructSig {
    pub name: String,
    pub fields: Vec<(String, String)>,
}

/// 接口成员签名。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InterfaceMethodSig {
    pub name: String,
    pub params: Option<usize>,
    pub ret: Option<String>,
}

/// 接口签名。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InterfaceSig {
    pub name: String,
    pub methods: Vec<InterfaceMethodSig>,
}

/// 单个词库文件的接口签名表。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LibrarySignatures {
    pub path: String,
    pub functions: Vec<FuncSig>,
    pub classes: Vec<ClassSig>,
    pub structs: Vec<StructSig>,
    pub interfaces: Vec<InterfaceSig>,
}

impl LibrarySignatures {
    /// 按名字查函数签名（公开优先）。
    pub fn find_function(&self, name: &str) -> Option<&FuncSig> {
        self.functions
            .iter()
            .find(|f| f.name == name && f.public)
            .or_else(|| self.functions.iter().find(|f| f.name == name))
    }

    /// 单行摘要：函数 / 类 / 结构体 / 接口数量。
    pub fn brief(&self) -> String {
        format!(
            "{}：函数 {}，类 {}，结构体 {}，接口 {}",
            self.path,
            self.functions.len(),
            self.classes.len(),
            self.structs.len(),
            self.interfaces.len()
        )
    }

    /// 机器可读 JSON 导出（`nebula types --json`）。
    pub fn to_json(&self) -> serde_json::Value {
        let funcs: Vec<serde_json::Value> = self.functions.iter().map(FuncSig::to_json).collect();
        let classes: Vec<serde_json::Value> = self
            .classes
            .iter()
            .map(|c| {
                serde_json::json!({
                    "name": c.name,
                    "parent": c.parent,
                    "constructors": c.constructors.iter().map(FuncSig::to_json).collect::<Vec<_>>(),
                    "methods": c.methods.iter().map(FuncSig::to_json).collect::<Vec<_>>(),
                })
            })
            .collect();
        let structs: Vec<serde_json::Value> = self
            .structs
            .iter()
            .map(|s| {
                serde_json::json!({
                    "name": s.name,
                    "fields": s.fields.iter().map(|(n, t)| serde_json::json!({"name": n, "type": t})).collect::<Vec<_>>(),
                })
            })
            .collect();
        let interfaces: Vec<serde_json::Value> = self
            .interfaces
            .iter()
            .map(|i| {
                serde_json::json!({
                    "name": i.name,
                    "methods": i.methods.iter().map(|m| serde_json::json!({
                        "name": m.name,
                        "params": m.params,
                        "ret": m.ret,
                    })).collect::<Vec<_>>(),
                })
            })
            .collect();
        serde_json::json!({
            "path": self.path,
            "functions": funcs,
            "classes": classes,
            "structs": structs,
            "interfaces": interfaces,
        })
    }
}

impl FuncSig {
    /// 机器可读 JSON。
    fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "name": self.name,
            "category": self.category,
            "public": self.public,
            "params": self.params.iter().map(ParamSig::to_json).collect::<Vec<_>>(),
            "rest": self.rest.as_ref().map(ParamSig::to_json),
            "ret": self.ret,
            "type_params": self.type_params,
            "owner": self.owner,
        })
    }
}

impl ParamSig {
    /// 机器可读 JSON。
    fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "name": self.name,
            "type": self.ty,
            "ptr": self.ptr,
            "optional": self.optional,
            "default": self.default,
        })
    }
}

/// 把词条转成函数签名。
fn entry_sig(e: &BuildDic, category: &str) -> FuncSig {
    let spec = parse_param_spec(&e.param_rule);
    let params = spec
        .names
        .iter()
        .map(|p| ParamSig {
            name: p.name.clone(),
            ty: p.ty.clone(),
            ptr: p.ptr,
            optional: p.default.is_some()
                || p.ty
                    .as_deref()
                    .is_some_and(|t| crate::lang::types::strip_optional_mark(t.trim()).is_some()),
            default: p.default.clone(),
        })
        .collect();
    let rest = spec.rest.as_ref().map(|p| ParamSig {
        name: p.name.clone(),
        ty: p.ty.clone(),
        ptr: p.ptr,
        optional: true,
        default: p.default.clone(),
    });
    FuncSig {
        name: e.trigger.clone(),
        category: category.to_string(),
        public: category == "公开函数",
        params,
        rest,
        ret: e.ret_type.as_ref().map(Type::display),
        type_params: e.type_params.clone(),
        owner: e.owner.as_ref().map(|o| o.to_string()),
    }
}

/// 从一次编译产物的函数 / 类 / 结构 / 接口表收集结构化签名。
pub fn collect_signatures(
    funcs: &HashMap<String, Vec<Arc<BuildDic>>>,
    classes: &HashMap<String, Arc<DicClass>>,
    structs: &HashMap<String, Vec<(String, Type)>>,
    interfaces: &HashMap<String, InterfaceDecl>,
    path: &str,
) -> LibrarySignatures {
    let mut out = LibrarySignatures {
        path: path.to_string(),
        ..LibrarySignatures::default()
    };
    let mut fn_names: Vec<&String> = funcs.keys().collect();
    fn_names.sort();
    for cat in fn_names {
        // 只导出公开函数 / 普通函数；生命周期等保留词条不进签名表。
        if !matches!(cat.as_str(), "函数" | "公开函数") {
            continue;
        }
        let Some(list) = funcs.get(cat) else {
            continue;
        };
        for e in list {
            if e.trigger.is_empty() || crate::runtime::core::model::is_reserved_trigger(&e.trigger) {
                continue;
            }
            out.functions.push(entry_sig(e, cat));
        }
    }
    let mut class_names: Vec<&String> = classes.keys().collect();
    class_names.sort();
    for name in class_names {
        let Some(c) = classes.get(name) else {
            continue;
        };
        let parent = crate::runtime::core::model::class_parent(classes, name);
        let mut constructors = Vec::new();
        let mut methods = Vec::new();
        for cat in ["函数", "公开函数"] {
            let Some(list) = c.dic_funcs.get(cat) else {
                continue;
            };
            for e in list {
                if e.trigger.is_empty() || crate::runtime::core::model::is_reserved_trigger(&e.trigger) {
                    continue;
                }
                if e.trigger == "new" {
                    constructors.push(entry_sig(e, cat));
                } else {
                    methods.push(entry_sig(e, cat));
                }
            }
        }
        if constructors.is_empty() && methods.is_empty() {
            continue;
        }
        out.classes.push(ClassSig {
            name: name.clone(),
            parent,
            constructors,
            methods,
        });
    }
    let mut struct_names: Vec<&String> = structs.keys().collect();
    struct_names.sort();
    for name in struct_names {
        let Some(fields) = structs.get(name) else {
            continue;
        };
        out.structs.push(StructSig {
            name: name.clone(),
            fields: fields
                .iter()
                .map(|(n, t)| (n.clone(), t.display()))
                .collect(),
        });
    }
    let mut iface_names: Vec<&String> = interfaces.keys().collect();
    iface_names.sort();
    for name in iface_names {
        let Some(decl) = interfaces.get(name) else {
            continue;
        };
        out.interfaces.push(InterfaceSig {
            name: name.clone(),
            methods: decl
                .methods
                .iter()
                .map(|m| InterfaceMethodSig {
                    name: m.name.clone(),
                    params: m.params,
                    ret: m.ret_type.clone(),
                })
                .collect(),
        });
    }
    out
}

/// 编译单文件源码并导出接口签名（`nebula types --lib <dir>` / LSP 索引用）。
pub fn signatures_from_text(path: &str, text: &str) -> LibrarySignatures {
    let lines: Vec<String> = text.lines().map(|s| s.to_string()).collect();
    let value = crate::lang::parser::build_dic(path, &lines);
    collect_signatures(
        &value.dic_funcs,
        &value.class,
        &value.json_fields,
        &value.interfaces,
        path,
    )
}
