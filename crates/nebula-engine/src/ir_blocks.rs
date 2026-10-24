//! 积木编程：Blockly 工作区 JSON ↔ 词库 IR。
//!
//! 积木编程页把「积木 ↔ IR」的映射交给后端：前端只负责渲染与保存/载入
//! Blockly 工作区 JSON（`Blockly.serialization.workspaces` 的产物），
//! 后端负责工作区 JSON ↔ IR ↔ `.n` 源码，格式与语义由后端统一保证。
//!
//! 与前端 nebulaBlocks.js 的 workspaceToIr / irToWorkspace 严格互逆，
//! 字段名、注释挂载、顶层块排序、载入布局全部保持一致。

use std::cmp::Ordering;
use std::collections::BTreeMap;

use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::EngineError;
use crate::ir::{Ir, IrCase, IrEntry, IrIfBranch, IrStmt};

const BLOCK_LANGUAGE_VERSION: i64 = 0;
const COMMENT_ICON_TYPE: &str = "comment"; // Blockly 注释图标在 icons 中的序列化键
const INIT_FUNC_NAME: &str = "初始化"; // 初始化积木固定的函数名
const FUNC_BLOCK_PREFIX: &str = "nebulaFn_"; // 内置函数积木类型前缀
const METHOD_BLOCK_PREFIX: &str = "nebulaMethod_"; // 对象方法积木类型前缀

const IF_MAX_ELIF: i64 = 8; // nbc_if 「否则如果」分支上限
const MATCH_MAX_CASE: i64 = 16; // nbc_match 「如果」分支上限
const JSON_MAX_ROW: i64 = 16; // nbc_json「键=值」行上限

/// `scanOffset`：Blockly getTopBlocks(true) 排序用的偏移量（sin(3°)）。
static SCAN_OFFSET: Lazy<f64> = Lazy::new(|| (3.0_f64).to_radians().sin());

/// `triggerKinds`：触发词积木类型 → 词条 IR kind。
fn trigger_kind(typ: &str) -> Option<&'static str> {
    match typ {
        "nbc_trigger" => Some("normal"),
        "nbc_trigger_func" => Some("func"),
        "nbc_trigger_public_func" => Some("public_func"),
        "nbc_trigger_inner" => Some("inner"),
        "nbc_trigger_class_func" => Some("func_class"),
        "nbc_trigger_class_inner" => Some("inner_class"),
        _ => None,
    }
}

// ===================== Blockly 工作区序列化结构 =====================

/// `blockState`：Blockly 序列化后的一块积木。字段名与 `Blockly.serialization.blocks` 一致。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct BlockState {
    #[serde(rename = "type", default)]
    typ: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "ser_opt_f64"
    )]
    x: Option<f64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "ser_opt_f64"
    )]
    y: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fields: Option<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    inputs: Option<BTreeMap<String, ConnectionState>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    next: Option<ConnectionState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    icons: Option<Map<String, Value>>,
    #[serde(
        rename = "extraState",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    extra_state: Option<Map<String, Value>>,
}

/// 序列化 x/y：整数值输出为整数。
fn ser_opt_f64<S: serde::Serializer>(v: &Option<f64>, s: S) -> Result<S::Ok, S::Error> {
    match v {
        Some(f) if f.is_finite() && f.fract() == 0.0 => s.serialize_i64(*f as i64),
        Some(f) => s.serialize_f64(*f),
        None => s.serialize_none(),
    }
}

/// `connectionState`：一个连接上的影子块 / 子块。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ConnectionState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    shadow: Option<Box<BlockState>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    block: Option<Box<BlockState>>,
}

/// `blockContainer`：工作区里的积木集合（工作区状态 `state.blocks` 的值）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct BlockContainer {
    #[serde(rename = "languageVersion", default)]
    language_version: i64,
    #[serde(default)]
    blocks: Vec<BlockState>,
}

/// `workspaceState`：整份工作区状态（save 产物 / load 入参）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct WorkspaceState {
    #[serde(default)]
    blocks: BlockContainer,
}

/// `fp`：构造浮点指针（区分「未设置」与 0）。
fn fp(v: f64) -> Option<f64> {
    Some(v)
}

/// `newBlock`：造一块带字段的积木。
fn new_block(typ: &str, fields: Map<String, Value>) -> BlockState {
    BlockState {
        typ: typ.to_string(),
        fields: Some(fields),
        ..Default::default()
    }
}

/// 构造一个字段 map。
fn map_of(pairs: Vec<(&str, Value)>) -> Map<String, Value> {
    let mut m = Map::new();
    for (k, v) in pairs {
        m.insert(k.to_string(), v);
    }
    m
}

/// `strings.TrimSpace` 口径的字符串裁剪。
fn trim_s(s: &str) -> String {
    s.trim().to_string()
}

impl BlockState {
    /// `field`：取字段值（字段均为文本 / 下拉，统一按字符串读取）。
    fn field(&self, name: &str) -> String {
        self.fields
            .as_ref()
            .and_then(|m| m.get(name))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    }

    /// 是否存在某字段。
    fn has_field(&self, name: &str) -> bool {
        self.fields.as_ref().is_some_and(|m| m.contains_key(name))
    }

    /// 是否存在某输入连接。
    fn has_input(&self, name: &str) -> bool {
        self.inputs.as_ref().is_some_and(|m| m.contains_key(name))
    }

    /// `inputBlock`：取某个输入上挂的积木（目标块优先，其次影子块）。
    fn input_block(&self, name: &str) -> Option<&BlockState> {
        let c = self.inputs.as_ref()?.get(name)?;
        c.block.as_deref().or(c.shadow.as_deref())
    }

    /// `nextBlock`：取 nextConnection 上挂的积木。
    fn next_block(&self) -> Option<&BlockState> {
        let c = self.next.as_ref()?;
        c.block.as_deref().or(c.shadow.as_deref())
    }

    /// `setInput`：设置一个输入连接。
    fn set_input(&mut self, name: &str, c: ConnectionState) {
        self.inputs
            .get_or_insert_with(BTreeMap::new)
            .insert(name.to_string(), c);
    }

    /// `extraInt`：取 extraState 中的整数，缺失返回 -1。
    fn extra_int(&self, name: &str) -> i64 {
        self.extra_state
            .as_ref()
            .and_then(|m| m.get(name))
            .and_then(|v| v.as_f64())
            .map(|f| f as i64)
            .unwrap_or(-1)
    }

    /// `extraBool`：取 extraState 中的布尔值，缺失返回 def。
    fn extra_bool(&self, name: &str, def: bool) -> bool {
        self.extra_state
            .as_ref()
            .and_then(|m| m.get(name))
            .and_then(|v| v.as_bool())
            .unwrap_or(def)
    }

    /// 取 x 坐标（缺失按 0）。
    fn x(&self) -> f64 {
        self.x.unwrap_or(0.0)
    }

    /// 取 y 坐标（缺失按 0）。
    fn y(&self) -> f64 {
        self.y.unwrap_or(0.0)
    }
}

// ===================== 工作区 → IR =====================

/// Blockly 工作区 JSON（`workspaces.save` 产物）→ IR。
///
/// 入参是 `workspaces.save` 的「工作区状态」：
/// `{"blocks": {"languageVersion": 0, "blocks": [...]}}`。
pub fn blocks_to_ir(data: &[u8]) -> Result<Ir, EngineError> {
    let state: WorkspaceState = serde_json::from_slice(data)?;
    Ok(blocks_state_to_ir(&state))
}

/// `BlocksToIR` 主体。
fn blocks_state_to_ir(state: &WorkspaceState) -> Ir {
    let mut ir = Ir {
        header: Vec::new(),
        entries: Vec::new(),
    };
    for b in sort_top_blocks(&state.blocks.blocks) {
        if b.typ == "nbc_middleware" {
            // 中间件积木对应文件头部：块自身的注释排在最前，正文语句按顺序展开。
            ir.header.extend(comment_stmts_of(b));
            ir.header.extend(blocks_chain_to_ir(b.next_block()));
        } else if b.typ == "nbc_init" {
            // 初始化积木固定生成 [函数]初始化 词条；内容为空时整块跳过。
            let body = blocks_chain_to_ir(b.next_block());
            if !body.is_empty() {
                ir.entries.extend(comment_entries_of(b));
                ir.entries.push(IrEntry {
                    kind: "func".to_string(),
                    name: INIT_FUNC_NAME.to_string(),
                    body,
                    ..Default::default()
                });
            }
        } else if trigger_kind(&b.typ).is_some() || b.typ == "nbc_comment" {
            // 触发词 / 注释积木的内置注释还原为「前置注释词条」。
            ir.entries.extend(comment_entries_of(b));
            if let Some(e) = blocks_build_entry(b) {
                ir.entries.push(e);
            }
        }
        // 顶层自由语句积木直接忽略（不归入文件头部）。
    }
    ir
}

/// `sortTopBlocks`：复刻 Blockly getTopBlocks(true)（sortByOrigin）：
/// 按 `y + sin(3°)·x` 升序稳定排序，x/y 缺失按 0。
fn sort_top_blocks(list: &[BlockState]) -> Vec<&BlockState> {
    let mut out: Vec<&BlockState> = list.iter().collect();
    out.sort_by(|a, b| {
        let ka = a.y() + *SCAN_OFFSET * a.x();
        let kb = b.y() + *SCAN_OFFSET * b.x();
        ka.partial_cmp(&kb).unwrap_or(Ordering::Equal)
    });
    out
}

/// `blocksBuildEntry`：把词条积木（nbc_comment / 各类触发词）转换为词条 IR。
fn blocks_build_entry(b: &BlockState) -> Option<IrEntry> {
    if b.typ == "nbc_comment" {
        return Some(IrEntry {
            kind: "normal".to_string(),
            name: text_to_comment(&b.field("TEXT")),
            body: blocks_chain_to_ir(b.next_block()),
            ..Default::default()
        });
    }
    let kind = trigger_kind(&b.typ)?;
    // 参数规则仅函数类别（[函数]/[公开函数]/[函数:类]）使用，其余类别忽略 RULE 字段。
    // 积木的 RULE 兼容旧的数字写法：`2` → `参数1,参数2`，`2..` → `参数1,参数2,..`。
    let rule = if kind == "func" || kind == "public_func" || kind == "func_class" {
        named_rule(&b.field("RULE"))
    } else {
        String::new()
    };
    Some(IrEntry {
        kind: kind.to_string(),
        class_name: trim_s(&b.field("CLASS")),
        name: trim_s(&b.field("NAME")),
        rule,
        body: blocks_chain_to_ir(b.next_block()),
    })
}

/// 把积木「参数规则」里的数字写法展开为命名参数（新语法只接受命名参数）。
fn named_rule(rule: &str) -> String {
    let rule = rule.trim();
    if rule.is_empty() {
        return String::new();
    }
    let (bound, unlimited) = match rule.strip_suffix("..") {
        Some(b) => (b.trim(), true),
        None => (rule, false),
    };
    if let Ok(n) = bound.parse::<usize>() {
        let mut names: Vec<String> = (1..=n).map(|i| format!("参数{}", i)).collect();
        if unlimited {
            names.push("..".to_string());
        }
        return names.join(",");
    }
    rule.to_string()
}

/// `blocksChainToIR`：沿 nextConnection 把语句块链构建为 IR 数组；
/// 每块先输出其内置注释对应的注释语句，再输出语句本身，保证注释位置不变。
fn blocks_chain_to_ir(first: Option<&BlockState>) -> Vec<IrStmt> {
    let mut out: Vec<IrStmt> = Vec::new();
    let mut cur = first;
    while let Some(b) = cur {
        out.extend(comment_stmts_of(b));
        if let Some(s) = blocks_stmt_to_ir(b) {
            out.push(s);
        }
        cur = b.next_block();
    }
    out
}

/// `blocksStmtToIR`：把单个语句块转换为 IR；无法识别返回 None。
fn blocks_stmt_to_ir(b: &BlockState) -> Option<IrStmt> {
    // 对象方法积木：语句级 `$对象.方法 参数$` 行，与 `$函数$` 一样以 raw 行承载。
    if let Some(suffix) = b.typ.strip_prefix(METHOD_BLOCK_PREFIX) {
        let name = method_call_name(suffix);
        return Some(IrStmt {
            t: "raw".to_string(),
            text: blocks_method_call_text(b, &name),
            ..Default::default()
        });
    }
    // 内置函数积木：作语句使用时同样生成 `$函数名 参数$` 行（返回值被丢弃）。
    if b.typ.starts_with(FUNC_BLOCK_PREFIX) {
        return Some(IrStmt {
            t: "raw".to_string(),
            text: blocks_value_to_text(Some(b)),
            ..Default::default()
        });
    }
    match b.typ.as_str() {
        "nbc_set_var" => Some(IrStmt {
            t: "assign".to_string(),
            name: trim_s(&b.field("NAME")),
            op: b.field("OP"),
            v: blocks_value_input_to_text(b, "V"),
            ..Default::default()
        }),
        "nbc_raw" => {
            // 新格式正文由圆形积木插槽 V 承载；旧格式兼容直接写字段 RAW。
            let text = if b.input_block("V").is_some() {
                blocks_value_input_to_text(b, "V")
            } else {
                b.field("RAW")
            };
            Some(IrStmt {
                t: "raw".to_string(),
                text,
                ..Default::default()
            })
        }
        "nbc_comment" => Some(IrStmt {
            t: "comment".to_string(),
            text: b.field("TEXT"),
            ..Default::default()
        }),
        "nbc_import" => Some(IrStmt {
            t: "import".to_string(),
            path: trim_s(&b.field("PATH")),
            ..Default::default()
        }),
        "nbc_import_as" => Some(IrStmt {
            t: "import".to_string(),
            name: trim_s(&b.field("NAME")),
            path: trim_s(&b.field("PATH")),
            ..Default::default()
        }),
        "nbc_global_import" => Some(IrStmt {
            t: "importGlobal".to_string(),
            path: trim_s(&b.field("PATH")),
            ..Default::default()
        }),
        "nbc_if" => {
            let mut elifs: Vec<IrIfBranch> = Vec::new();
            for i in 0..blocks_if_elif_count(b) {
                let n = i.to_string();
                elifs.push(IrIfBranch {
                    cond: blocks_value_input_to_text(b, &format!("ELIFCOND{}", n)),
                    body: blocks_chain_to_ir(b.input_block(&format!("ELIFDO{}", n))),
                });
            }
            let mut s = IrStmt {
                t: "if".to_string(),
                cond: blocks_value_input_to_text(b, "COND"),
                do_: blocks_chain_to_ir(b.input_block("DO")),
                elifs,
                ..Default::default()
            };
            // 「否则」区被收起时不输出，避免生成空的 >否则 行。
            if b.extra_bool("hasElse", true) {
                s.else_ = blocks_chain_to_ir(b.input_block("ELSE"));
            }
            Some(s)
        }
        "nbc_match" => {
            let mut cases: Vec<IrCase> = Vec::new();
            for i in 0..blocks_match_case_count(b) {
                let n = i.to_string();
                cases.push(IrCase {
                    v: trim_s(&b.field(&format!("CASEVAL{}", n))),
                    body: blocks_chain_to_ir(b.input_block(&format!("CASEBODY{}", n))),
                });
            }
            let mut s = IrStmt {
                t: "match".to_string(),
                expr: blocks_value_input_to_text(b, "EXPR"),
                cases,
                ..Default::default()
            };
            // 「否则」区被收起时不输出（后端要求其体非空）。
            if b.extra_bool("hasElse", true) {
                s.def = blocks_chain_to_ir(b.input_block("ELSE"));
            }
            Some(s)
        }
        "nbc_loop_count" => Some(IrStmt {
            // 变量留空 = `循环>10`（自动匹配整数次数，不带循环变量）。
            t: "loopCount".to_string(),
            var: trim_s(&b.field("VAR")),
            count: blocks_value_input_to_text(b, "COUNT"),
            body: blocks_chain_to_ir(b.input_block("BODY")),
            ..Default::default()
        }),
        "nbc_loop_range" => Some(IrStmt {
            t: "loopRange".to_string(),
            var: loop_var(b),
            from: blocks_value_input_to_text(b, "FROM"),
            to: blocks_value_input_to_text(b, "TO"),
            body: blocks_chain_to_ir(b.input_block("BODY")),
            ..Default::default()
        }),
        "nbc_loop_while" => Some(IrStmt {
            t: "loopWhile".to_string(),
            cond: blocks_value_input_to_text(b, "COND"),
            body: blocks_chain_to_ir(b.input_block("BODY")),
            ..Default::default()
        }),
        "nbc_loop_forever" => Some(IrStmt {
            // 死循环框：`死循环>` / `死循环>变量`（VAR 留空则不带变量）。
            t: "loopForever".to_string(),
            var: trim_s(&b.field("VAR")),
            body: blocks_chain_to_ir(b.input_block("BODY")),
            ..Default::default()
        }),
        "nbc_foreach" => Some(IrStmt {
            t: "foreach".to_string(),
            mode: b.field("MODE"),
            key: trim_s(&b.field("KEY")),
            val: trim_s(&b.field("VAL")),
            target: blocks_value_input_to_text(b, "TARGET"),
            body: blocks_chain_to_ir(b.input_block("BODY")),
            ..Default::default()
        }),
        "nbc_break" => Some(IrStmt {
            t: "break".to_string(),
            ..Default::default()
        }),
        "nbc_continue" => Some(IrStmt {
            t: "continue".to_string(),
            ..Default::default()
        }),
        "nbc_stop" => Some(IrStmt {
            t: "stop".to_string(),
            ..Default::default()
        }),
        "nbc_return" => Some(IrStmt {
            t: "return".to_string(),
            ..Default::default()
        }),
        "nbc_stop_loop" => Some(IrStmt {
            t: "stopLoop".to_string(),
            ..Default::default()
        }),
        "nbc_stop_foreach" => Some(IrStmt {
            t: "stopForeach".to_string(),
            ..Default::default()
        }),
        "nbc_json" => {
            let kind = if b.field("KIND") == "arr" {
                "arr"
            } else {
                "obj"
            };
            let mut body: Vec<IrStmt> = Vec::new();
            for i in 0..blocks_json_row_count(b) {
                let n = i.to_string();
                let mode = if b.field(&format!("MODE{}", n)) == ":=" {
                    ":="
                } else {
                    "="
                };
                body.push(IrStmt {
                    t: "kv".to_string(),
                    key: trim_s(&b.field(&format!("KEY{}", n))),
                    mode: mode.to_string(),
                    v: blocks_value_input_to_text(b, &format!("VAL{}", n)),
                    ..Default::default()
                });
            }
            Some(IrStmt {
                t: "json".to_string(),
                name: trim_s(&b.field("NAME")),
                kind: kind.to_string(),
                body,
                ..Default::default()
            })
        }
        "nbc_textblock" => Some(IrStmt {
            t: "textblock".to_string(),
            name: trim_s(&b.field("NAME")),
            sep: b.field("SEP"),
            body: blocks_chain_to_ir(b.input_block("BODY")),
            ..Default::default()
        }),
        "nbc_try" => Some(IrStmt {
            t: "try".to_string(),
            name: trim_s(&b.field("NAME")),
            body: blocks_chain_to_ir(b.input_block("BODY")),
            ..Default::default()
        }),
        _ => None,
    }
}

/// `loopVar`：循环变量（缺失 / 为空时与积木默认值一致，取 i）。
fn loop_var(b: &BlockState) -> String {
    let v = trim_s(&b.field("VAR"));
    if v.is_empty() {
        "i".to_string()
    } else {
        v
    }
}

/// `blocksValueInputToText`：取某个 value input 的值文本。
fn blocks_value_input_to_text(b: &BlockState, name: &str) -> String {
    blocks_value_to_text(b.input_block(name))
}

/// `blocksValueToText`：把值块（output 块）序列化为字符串。
fn blocks_value_to_text(b: Option<&BlockState>) -> String {
    let b = match b {
        Some(b) => b,
        None => return String::new(),
    };
    match b.typ.as_str() {
        "nebulaText" => return b.field("TEXT"),
        "nbc_var_get" => return format!("%{}%", trim_s(&b.field("NAME"))),
        "nbc_expr" => return format!("[{}]", trim_s(&b.field("EXPR"))),
        "nbc_quoted_text" => return quoted_text(&b.field("TEXT")),
        _ => {}
    }
    // 对象方法积木作值使用（如 `页面:$H.创建布局 页面$`、`网页:$H.获取$`）。
    if let Some(suffix) = b.typ.strip_prefix(METHOD_BLOCK_PREFIX) {
        return blocks_method_call_text(b, &method_call_name(suffix));
    }
    // 函数块类型即「前缀 + 函数名」，直接去前缀取回函数名。
    let name = match b.typ.strip_prefix(FUNC_BLOCK_PREFIX) {
        Some(n) => n,
        None => return String::new(),
    };
    let count = func_arg_count(b).min(64);
    let mut args: Vec<String> = Vec::with_capacity(count as usize);
    for i in 0..count {
        // 空槽保留占位（生成空参数），保证参数位置与积木上一致。
        args.push(trim_s(&blocks_value_to_text(
            b.input_block(&format!("ARG{}", i)),
        )));
    }
    if args.is_empty() {
        format!("${}$", name)
    } else {
        format!("${} {}$", name, args.join(" "))
    }
}

/// `quotedText`：「引号文本」积木 → `.n` 参数文本：用双引号包裹整段，
/// 内部的 `"` 转义为 `\"`、`$` 转义为 `\$`。
fn quoted_text(text: &str) -> String {
    let mut s = String::with_capacity(text.len() + 2);
    s.push('"');
    for c in text.chars() {
        match c {
            '"' => s.push_str("\\\""),
            '$' => s.push_str("\\$"),
            _ => s.push(c),
        }
    }
    s.push('"');
    s
}

/// `methodCallName`：从对象方法积木的类型后缀取回方法名。
/// 新格式为 `<类前缀>.<方法名>`（取分隔符后的方法名）；旧格式无分隔符原样返回。
fn method_call_name(suffix: &str) -> String {
    match suffix.find('.') {
        Some(i) if i > 0 => suffix[i + 1..].to_string(),
        _ => suffix.to_string(),
    }
}

/// `blocksMethodCallText`：把对象方法积木序列化为 `$对象.方法 参数$` 行文本。
fn blocks_method_call_text(b: &BlockState, name: &str) -> String {
    let obj = {
        let v = trim_s(&b.field("VAR"));
        if v.is_empty() {
            "H".to_string()
        } else {
            v
        }
    };
    let count = func_arg_count(b).min(64);
    let mut args: Vec<String> = Vec::with_capacity(count as usize);
    for i in 0..count {
        args.push(trim_s(&blocks_value_to_text(
            b.input_block(&format!("ARG{}", i)),
        )));
    }
    let call = format!("{}.{}", obj, name);
    if args.is_empty() {
        format!("${}$", call)
    } else {
        format!("${} {}$", call, args.join(" "))
    }
}

/// `funcArgCount`：函数块的参数槽数（extraState.paramCount 为准，缺失时探测 ARG* 输入）。
fn func_arg_count(b: &BlockState) -> i64 {
    let n = b.extra_int("paramCount");
    if n >= 0 {
        return n;
    }
    let mut n = 0i64;
    while n < 64 {
        if !b.has_input(&format!("ARG{}", n)) {
            break;
        }
        n += 1;
    }
    n
}

/// `blocksIfElifCount`：「否则如果」分支数（extraState.elifCount 为准，缺失时探测 ELIFCOND*）。
fn blocks_if_elif_count(b: &BlockState) -> i64 {
    let n = b.extra_int("elifCount");
    if n >= 0 {
        return n;
    }
    let mut n = 0i64;
    while n <= IF_MAX_ELIF {
        if !b.has_input(&format!("ELIFCOND{}", n)) {
            break;
        }
        n += 1;
    }
    n
}

/// `blocksMatchCaseCount`：「如果」分支数（extraState.caseCount 为准，缺失时探测 CASEVAL* 字段）。
fn blocks_match_case_count(b: &BlockState) -> i64 {
    let n = b.extra_int("caseCount");
    if n >= 0 {
        return n;
    }
    let mut n = 0i64;
    while n <= MATCH_MAX_CASE {
        if !b.has_field(&format!("CASEVAL{}", n)) {
            break;
        }
        n += 1;
    }
    n
}

/// `blocksJSONRowCount`：JSON 构建的「键=值」行数（extraState.rowCount 为准，缺失时探测 VAL*）。
fn blocks_json_row_count(b: &BlockState) -> i64 {
    let n = b.extra_int("rowCount");
    if n >= 0 {
        return n;
    }
    let mut n = 0i64;
    while n <= JSON_MAX_ROW {
        if !b.has_input(&format!("VAL{}", n)) {
            break;
        }
        n += 1;
    }
    n
}

// ===================== 注释辅助（与 ir_parse 的注释口径一致） =====================

/// `isCommentLine`：判断是否为注释行（`//`、`/*`、`*/` 开头）。
fn is_comment_line(t: &str) -> bool {
    t.starts_with("//") || t.starts_with("/*") || t.starts_with("*/")
}

/// `isBlockCommentOpen`：是否为「未在本行闭合的跨行注释起始行」。
fn is_block_comment_open(t: &str) -> bool {
    let t2 = t.trim_start_matches([' ', '\t']);
    t2.starts_with("/*") && !t2[2..].contains("*/")
}

/// `isCommentText`：判断文本（可含前导缩进）是否为注释行。
fn is_comment_text(t: &str) -> bool {
    is_comment_line(t.trim_start_matches([' ', '\t']))
}

/// `textToComment`：注释积木文本 → 注释行（非注释形态补回 `// ` 前缀）。
fn text_to_comment(text: &str) -> String {
    if is_comment_text(text) {
        text.to_string()
    } else {
        format!("// {}", text)
    }
}

/// `commentStmtOf`：注释行 → IR 语句（`// ` 转 comment，其余如 `/* */` 转 raw 原样保留）。
fn comment_stmt_of(line: &str) -> IrStmt {
    if let Some(rest) = line.strip_prefix("// ") {
        return IrStmt {
            t: "comment".to_string(),
            text: rest.to_string(),
            ..Default::default()
        };
    }
    IrStmt {
        t: "raw".to_string(),
        text: line.to_string(),
        ..Default::default()
    }
}

/// `commentTextLines`：把内置注释文本切成注释行数组（CRLF 归一、去空行、非注释行补 `// ` 前缀）。
/// `/* ... */` 跨行注释内部的行原样保留。
fn comment_text_lines(text: &str) -> Vec<String> {
    let s = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut out: Vec<String> = Vec::new();
    let mut in_block = false;
    for raw in s.split('\n') {
        let l = raw
            .trim_end_matches(|c: char| c.is_whitespace())
            .to_string();
        if l.trim().is_empty() {
            continue;
        }
        if in_block {
            out.push(l.clone());
            if l.contains("*/") {
                in_block = false;
            }
        } else if is_block_comment_open(&l) {
            in_block = true;
            out.push(l);
        } else {
            out.push(text_to_comment(&l));
        }
    }
    out
}

/// `blockCommentLines`：读取积木的内置注释（Blockly 注释图标）并转为注释行数组。
fn block_comment_lines(b: &BlockState) -> Vec<String> {
    let icons = match b.icons.as_ref() {
        Some(i) => i,
        None => return Vec::new(),
    };
    let c = match icons.get(COMMENT_ICON_TYPE) {
        Some(v) => v,
        None => return Vec::new(),
    };
    let obj = match c.as_object() {
        Some(o) => o,
        None => return Vec::new(),
    };
    let text = obj.get("text").and_then(|v| v.as_str()).unwrap_or("");
    comment_text_lines(text)
}

/// `commentStmtsOf`：积木的内置注释 → IR 注释语句数组。
fn comment_stmts_of(b: &BlockState) -> Vec<IrStmt> {
    block_comment_lines(b)
        .iter()
        .map(|l| comment_stmt_of(l))
        .collect()
}

/// `commentEntriesOf`：积木的内置注释 → 前置注释词条
/// （首行作 name，其余行作 body 注释语句，保证往返幂等）。
fn comment_entries_of(b: &BlockState) -> Vec<IrEntry> {
    let lines = block_comment_lines(b);
    if lines.is_empty() {
        return Vec::new();
    }
    let body: Vec<IrStmt> = lines[1..].iter().map(|l| comment_stmt_of(l)).collect();
    vec![IrEntry {
        kind: "normal".to_string(),
        name: lines[0].clone(),
        body,
        ..Default::default()
    }]
}

/// `isCommentEntry`：判断词条是否为「触发词上方的注释」（kind=normal、name 为注释行）。
fn is_comment_entry(e: &IrEntry) -> bool {
    e.kind == "normal" && is_comment_text(&e.name)
}

/// `entryCommentLines`：注释词条 → 注释行数组（name 为首行，body 顺序展开）。
fn entry_comment_lines(e: &IrEntry) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    if !e.name.is_empty() {
        lines.push(e.name.clone());
    }
    for s in &e.body {
        match s.t.as_str() {
            "comment" => lines.push(text_to_comment(&s.text)),
            "raw" => lines.push(s.text.clone()),
            _ => {}
        }
    }
    lines.into_iter().filter(|l| !l.trim().is_empty()).collect()
}

// ===================== IR → 工作区 =====================

/// IR → Blockly 工作区载入状态 JSON（可直接喂给 `workspaces.load`）。
///
/// 注释不生成独立积木：词条上方的注释挂到该词条积木的内置注释（comment 图标）上；
/// 末尾无处挂载的注释才降级为注释积木链，保证内容不丢。
pub fn ir_to_blocks(ir: &Ir) -> Value {
    let state = ir_to_workspace(ir);
    serde_json::to_value(&state).unwrap_or(Value::Null)
}

/// `IRToBlocks` 主体。
fn ir_to_workspace(ir: &Ir) -> WorkspaceState {
    let mut blocks: Vec<BlockState> = Vec::new();
    let mut pending: Vec<String> = Vec::new();
    let mut y = 40.0f64;

    if has_non_comment(&ir.header) {
        let mut b = BlockState {
            typ: "nbc_middleware".to_string(),
            x: fp(40.0),
            y: fp(y),
            ..Default::default()
        };
        if let Some(body) = ir_chain(&ir.header) {
            b.next = Some(ConnectionState {
                block: Some(Box::new(body)),
                shadow: None,
            });
        }
        blocks.push(b);
        y += 40.0;
    } else {
        for s in &ir.header {
            if s.t == "comment" {
                pending.push(text_to_comment(&s.text));
            }
        }
    }

    for e in &ir.entries {
        // 注释词条（后端把词条上方的注释解析成独立词条）：不建积木，累积给下一个词条。
        if is_comment_entry(e) {
            pending.extend(entry_comment_lines(e));
            continue;
        }
        let mut b = match ir_entry_to_block(e, ir_chain(&e.body)) {
            Some(b) => b,
            None => continue,
        };
        attach_comment(&mut b, &pending);
        pending.clear();
        b.x = fp(40.0);
        b.y = fp(y);
        y += 40.0;
        blocks.push(b);
    }

    if let Some(mut orphan) = comment_blocks(&pending) {
        orphan.x = fp(40.0);
        orphan.y = fp(y);
        blocks.push(orphan);
    }

    WorkspaceState {
        blocks: BlockContainer {
            language_version: BLOCK_LANGUAGE_VERSION,
            blocks,
        },
    }
}

/// `hasNonComment`：头部是否含非注释语句（决定头部是否建中间件积木）。
fn has_non_comment(stmts: &[IrStmt]) -> bool {
    stmts.iter().any(|s| s.t != "comment")
}

/// `irEntryToBlock`：把一条词条 IR 转成触发词积木 JSON。
fn ir_entry_to_block(e: &IrEntry, body: Option<BlockState>) -> Option<BlockState> {
    if e.kind.is_empty() {
        return None;
    }
    if e.kind == "func" && e.name == INIT_FUNC_NAME {
        let mut b = BlockState {
            typ: "nbc_init".to_string(),
            ..Default::default()
        };
        if let Some(body) = body {
            b.next = Some(ConnectionState {
                block: Some(Box::new(body)),
                shadow: None,
            });
        }
        return Some(b);
    }
    if e.kind == "func_class" || e.kind == "inner_class" {
        let typ = if e.kind == "func_class" {
            "nbc_trigger_class_func"
        } else {
            "nbc_trigger_class_inner"
        };
        let mut fields = map_of(vec![
            ("CLASS", Value::from(e.class_name.clone())),
            ("NAME", Value::from(e.name.clone())),
        ]);
        if e.kind == "func_class" {
            // 参数规则仅函数类别（含类方法）写入积木。
            fields.insert("RULE".to_string(), Value::from(e.rule.clone()));
        }
        let mut b = new_block(typ, fields);
        if let Some(body) = body {
            b.next = Some(ConnectionState {
                block: Some(Box::new(body)),
                shadow: None,
            });
        }
        return Some(b);
    }
    let typ = match e.kind.as_str() {
        "func" => "nbc_trigger_func",
        "public_func" => "nbc_trigger_public_func",
        "inner" => "nbc_trigger_inner",
        _ => "nbc_trigger",
    };
    let mut fields = map_of(vec![("NAME", Value::from(e.name.clone()))]);
    if e.kind == "func" || e.kind == "public_func" {
        fields.insert("RULE".to_string(), Value::from(e.rule.clone()));
    }
    let mut b = new_block(typ, fields);
    if let Some(body) = body {
        b.next = Some(ConnectionState {
            block: Some(Box::new(body)),
            shadow: None,
        });
    }
    Some(b)
}

/// `nbcRawBlock`：造一个「词块」积木：正文放在圆形积木插槽 V 上。
fn nbc_raw_block(text: &str) -> BlockState {
    let mut b = BlockState {
        typ: "nbc_raw".to_string(),
        ..Default::default()
    };
    b.set_input("V", ir_value_shadow(text));
    b
}

/// `irStmtToBlock`：把一条语句 IR 转成 Blockly 块 JSON；未知类型返回 None。
fn ir_stmt_to_block(s: &IrStmt) -> Option<BlockState> {
    match s.t.as_str() {
        // output（普通文本行）与 raw（原样行）在 .n 里都是一行文本，统一用「词块」承载。
        "output" => Some(nbc_raw_block(&s.v)),
        "raw" => Some(nbc_raw_block(&s.text)),
        "assign" => {
            let op = if s.op == "set" || s.op == "add" || s.op == "sub" || s.op == "raw" {
                s.op.clone()
            } else {
                "set".to_string()
            };
            let mut b = new_block(
                "nbc_set_var",
                map_of(vec![
                    ("NAME", Value::from(s.name.clone())),
                    ("OP", Value::from(op)),
                ]),
            );
            b.set_input("V", ir_value_shadow(&s.v));
            Some(b)
        }
        "import" => {
            // 赋予值形式：带实例变量名时映射到「引入赋值」积木。
            if !s.name.is_empty() {
                Some(new_block(
                    "nbc_import_as",
                    map_of(vec![
                        ("NAME", Value::from(s.name.clone())),
                        ("PATH", Value::from(s.path.clone())),
                    ]),
                ))
            } else {
                Some(new_block(
                    "nbc_import",
                    map_of(vec![("PATH", Value::from(s.path.clone()))]),
                ))
            }
        }
        "importGlobal" => Some(new_block(
            "nbc_global_import",
            map_of(vec![("PATH", Value::from(s.path.clone()))]),
        )),
        "if" => {
            let mut b = BlockState {
                typ: "nbc_if".to_string(),
                ..Default::default()
            };
            b.set_input("COND", ir_value_shadow(&s.cond));
            if let Some(c) = ir_stmt_input(&s.do_) {
                b.set_input("DO", c);
            }
            for (i, e) in s.elifs.iter().enumerate() {
                let n = i.to_string();
                b.set_input(&format!("ELIFCOND{}", n), ir_value_shadow(&e.cond));
                if let Some(c) = ir_stmt_input(&e.body) {
                    b.set_input(&format!("ELIFDO{}", n), c);
                }
            }
            if let Some(c) = ir_stmt_input(&s.else_) {
                b.set_input("ELSE", c);
            }
            // 分支数量与「否则」区显隐状态；空「否则」导入后收起。
            b.extra_state = Some(map_of(vec![
                ("elifCount", Value::from(s.elifs.len())),
                ("hasElse", Value::from(!s.else_.is_empty())),
            ]));
            Some(b)
        }
        "match" => {
            let mut b = BlockState {
                typ: "nbc_match".to_string(),
                ..Default::default()
            };
            b.set_input("EXPR", ir_value_shadow(&s.expr));
            let mut fields = Map::new();
            for (i, c) in s.cases.iter().enumerate() {
                let n = i.to_string();
                fields.insert(format!("CASEVAL{}", n), Value::from(c.v.clone()));
                if let Some(cc) = ir_stmt_input(&c.body) {
                    b.set_input(&format!("CASEBODY{}", n), cc);
                }
            }
            b.fields = Some(fields);
            if let Some(c) = ir_stmt_input(&s.def) {
                b.set_input("ELSE", c);
            }
            // 分支数量与「否则」区显隐状态；空「否则」导入后收起。
            b.extra_state = Some(map_of(vec![
                ("caseCount", Value::from(s.cases.len())),
                ("hasElse", Value::from(!s.def.is_empty())),
            ]));
            Some(b)
        }
        "loopCount" => {
            let mut b = new_block(
                "nbc_loop_count",
                map_of(vec![("VAR", Value::from(s.var.clone()))]),
            );
            b.set_input("COUNT", ir_value_shadow(&s.count));
            if let Some(c) = ir_stmt_input(&s.body) {
                b.set_input("BODY", c);
            }
            Some(b)
        }
        "loopRange" => {
            let mut b = new_block(
                "nbc_loop_range",
                map_of(vec![("VAR", Value::from(s.var.clone()))]),
            );
            b.set_input("FROM", ir_value_shadow(&s.from));
            b.set_input("TO", ir_value_shadow(&s.to));
            if let Some(c) = ir_stmt_input(&s.body) {
                b.set_input("BODY", c);
            }
            Some(b)
        }
        "loopWhile" => {
            let mut b = BlockState {
                typ: "nbc_loop_while".to_string(),
                ..Default::default()
            };
            b.set_input("COND", ir_value_shadow(&s.cond));
            if let Some(c) = ir_stmt_input(&s.body) {
                b.set_input("BODY", c);
            }
            Some(b)
        }
        "loopForever" => {
            let mut b = new_block(
                "nbc_loop_forever",
                map_of(vec![("VAR", Value::from(s.var.clone()))]),
            );
            if let Some(c) = ir_stmt_input(&s.body) {
                b.set_input("BODY", c);
            }
            Some(b)
        }
        "foreach" => {
            let mode = if s.mode == "kv" { "kv" } else { "v" };
            let mut b = new_block(
                "nbc_foreach",
                map_of(vec![
                    ("MODE", Value::from(mode)),
                    ("KEY", Value::from(s.key.clone())),
                    ("VAL", Value::from(s.val.clone())),
                ]),
            );
            b.set_input("TARGET", ir_value_shadow(&s.target));
            if let Some(c) = ir_stmt_input(&s.body) {
                b.set_input("BODY", c);
            }
            Some(b)
        }
        "break" => Some(BlockState {
            typ: "nbc_break".to_string(),
            ..Default::default()
        }),
        "continue" => Some(BlockState {
            typ: "nbc_continue".to_string(),
            ..Default::default()
        }),
        "stop" => Some(BlockState {
            typ: "nbc_stop".to_string(),
            ..Default::default()
        }),
        "return" => Some(BlockState {
            typ: "nbc_return".to_string(),
            ..Default::default()
        }),
        "stopLoop" => Some(BlockState {
            typ: "nbc_stop_loop".to_string(),
            ..Default::default()
        }),
        "stopForeach" => Some(BlockState {
            typ: "nbc_stop_foreach".to_string(),
            ..Default::default()
        }),
        "json" => {
            let kind = if s.kind == "arr" { "arr" } else { "obj" };
            let mut b = BlockState {
                typ: "nbc_json".to_string(),
                fields: Some(map_of(vec![
                    ("NAME", Value::from(s.name.clone())),
                    ("KIND", Value::from(kind)),
                ])),
                ..Default::default()
            };
            for (i, kv) in s.body.iter().enumerate() {
                let n = i.to_string();
                let mode = if kv.mode == ":=" { ":=" } else { "=" };
                {
                    let f = b.fields.as_mut().unwrap();
                    f.insert(format!("KEY{}", n), Value::from(kv.key.clone()));
                    f.insert(format!("MODE{}", n), Value::from(mode));
                }
                b.set_input(&format!("VAL{}", n), ir_value_shadow(&kv.v));
            }
            b.extra_state = Some(map_of(vec![("rowCount", Value::from(s.body.len()))]));
            Some(b)
        }
        "textblock" => {
            let mut b = new_block(
                "nbc_textblock",
                map_of(vec![
                    ("NAME", Value::from(s.name.clone())),
                    ("SEP", Value::from(s.sep.clone())),
                ]),
            );
            if let Some(c) = ir_stmt_input(&s.body) {
                b.set_input("BODY", c);
            }
            Some(b)
        }
        "try" => {
            let mut b = new_block(
                "nbc_try",
                map_of(vec![("NAME", Value::from(s.name.clone()))]),
            );
            if let Some(c) = ir_stmt_input(&s.body) {
                b.set_input("BODY", c);
            }
            Some(b)
        }
        _ => None,
    }
}

/// `irValueShadow`：把 IR 的字符串值转成值输入（文本影子块）。
fn ir_value_shadow(v: &str) -> ConnectionState {
    ConnectionState {
        shadow: Some(Box::new(new_block(
            "nebulaText",
            map_of(vec![("TEXT", Value::from(v.to_string()))]),
        ))),
        block: None,
    }
}

/// `irStmtInput`：把语句数组转成 input_statement 的连接；空数组返回 None（省略该输入）。
fn ir_stmt_input(stmts: &[IrStmt]) -> Option<ConnectionState> {
    ir_chain(stmts).map(|head| ConnectionState {
        block: Some(Box::new(head)),
        shadow: None,
    })
}

/// `irChain`：把语句 IR 数组串成块链。
fn ir_chain(stmts: &[IrStmt]) -> Option<BlockState> {
    ir_chain_blocks(ir_stmt_blocks(stmts))
}

/// `irStmtBlocks`：把语句 IR 数组转成块 JSON 数组；连续的注释语句挂到其后方首个积木的内置注释上，
/// 末尾无处挂载的注释降级为 `//` 注释积木链，保证内容不丢。
fn ir_stmt_blocks(stmts: &[IrStmt]) -> Vec<BlockState> {
    let mut list: Vec<BlockState> = Vec::new();
    let mut pending: Vec<String> = Vec::new();
    for s in stmts {
        if s.t == "comment" {
            pending.push(text_to_comment(&s.text));
            continue;
        }
        if let Some(mut b) = ir_stmt_to_block(s) {
            if !pending.is_empty() {
                attach_comment(&mut b, &pending);
                pending.clear();
            }
            list.push(b);
        }
    }
    if let Some(tail) = comment_blocks(&pending) {
        list.push(tail);
    }
    list
}

/// `irChainBlocks`：把块数组沿 nextConnection 串成链，返回首块。
fn ir_chain_blocks(list: Vec<BlockState>) -> Option<BlockState> {
    // 自尾向首串接：每块的 next 指向已串好的后继链。
    let mut next: Option<BlockState> = None;
    for mut b in list.into_iter().rev() {
        if let Some(n) = next.take() {
            b.next = Some(ConnectionState {
                block: Some(Box::new(n)),
                shadow: None,
            });
        }
        next = Some(b);
    }
    next
}

/// `attachComment`：把注释行写入积木 JSON 的内置注释（Blockly 注释图标，序列化键为 "comment"）。
fn attach_comment(b: &mut BlockState, lines: &[String]) {
    if lines.is_empty() {
        return;
    }
    let icons = b.icons.get_or_insert_with(Map::new);
    icons.insert(
        COMMENT_ICON_TYPE.to_string(),
        Value::Object(map_of(vec![("text", Value::from(lines.join("\n")))])),
    );
}

/// `commentBlocks`：把注释行转成 `//` 注释 / 词块积木链（仅在注释无处挂载时兜底）。
fn comment_blocks(lines: &[String]) -> Option<BlockState> {
    let mut list: Vec<BlockState> = Vec::new();
    for l in lines {
        let s = comment_stmt_of(l);
        if s.t == "comment" {
            list.push(new_block(
                "nbc_comment",
                map_of(vec![("TEXT", Value::from(s.text))]),
            ));
        } else {
            list.push(nbc_raw_block(&s.text));
        }
    }
    ir_chain_blocks(list)
}
