//! 表格类内置函数：CSV / TSV 解析与导出、选列、过滤、排序、分组聚合、连接、转 JSON / 矩阵。
//!
//! 表格统一用 JSON 对象承载：
//! `{"表头":["姓名","年龄"],"行":[["张三","18"],["李四","20"]]}`。
//! 单元格保留 JSON 类型（CSV 解析得到字符串，JSON 转表格保留数字 / 布尔等）。

use std::cmp::Ordering;
use std::collections::HashMap;

use serde_json::Value as J;

use super::reg;
use crate::error::Result;
use crate::inputs::DicInputs;
use crate::value::Value;

use super::err;

pub fn register() {
    // 表格解析 <CSV文本> [分隔符] [有表头=true] → 表格
    reg("表格解析", 3, false, parse_table);
    // 表格转CSV <表格> [分隔符] → 文本
    reg("表格转CSV", 2, false, to_csv);
    // 表格转JSON <表格> → 对象数组
    reg("表格转JSON", 1, false, table_to_objects);
    // JSON转表格 <对象数组> → 表格
    reg("JSON转表格", 1, false, objects_to_table);
    // 表格表头 / 行数 / 列数
    reg("表格表头", 1, false, table_header);
    reg("表格行数", 1, false, table_rows);
    reg("表格列数", 1, false, table_cols);
    // 表格取行 <表格> <索引>
    reg("表格取行", 2, false, table_row);
    // 表格选列 <表格> <列名或下标…>（也可传一个 JSON 数组）
    reg("表格选列", 1, true, table_select);
    // 表格过滤 <表格> <列> <运算符> <值>
    reg("表格过滤", 4, false, table_filter);
    // 表格排序 <表格> <列> [倒序]
    reg("表格排序", 3, false, table_sort);
    // 表格分组 <表格> <分组列> <聚合列> <方式>
    reg("表格分组", 4, false, table_group);
    // 表格连接 <左表> <右表> <左列> <右列> [内|左]
    reg("表格连接", 5, false, table_join);
    // 表格去重 <表格> [列…]
    reg("表格去重", 1, true, table_dedup);
    // 表格分页 <表格> <页码> <每页条数>（页码从 1 开始）
    reg("表格分页", 3, false, table_page);
    // 表格转矩阵 <表格> [列…] → 二维数字数组
    reg("表格转矩阵", 1, true, table_matrix);
}

// ===================== 数据结构 =====================

#[derive(Clone, Debug)]
struct Table {
    header: Vec<String>,
    rows: Vec<Vec<J>>,
}

impl Table {
    fn new(header: Vec<String>, mut rows: Vec<Vec<J>>) -> Table {
        // 列数与表头对齐：缺的补 null，多的补列名。
        let mut header = header;
        let max = rows.iter().map(|r| r.len()).max().unwrap_or(0);
        while header.len() < max {
            header.push(format!("列{}", header.len() + 1));
        }
        for row in &mut rows {
            row.resize(header.len(), J::Null);
        }
        Table { header, rows }
    }

    fn to_json(&self) -> J {
        let header = J::Array(self.header.iter().map(|s| J::String(s.clone())).collect());
        let rows = J::Array(self.rows.iter().map(|r| J::Array(r.clone())).collect());
        let mut obj = serde_json::Map::new();
        obj.insert("表头".into(), header);
        obj.insert("行".into(), rows);
        J::Object(obj)
    }

    fn to_value(&self) -> Value {
        Value::Str(self.to_json().to_string())
    }

    fn col_index(&self, selector: &str) -> Result<usize> {
        let s = selector.trim();
        if let Ok(i) = s.parse::<i64>() {
            let n = self.header.len() as i64;
            let i = if i < 0 { i + n } else { i };
            if i >= 0 && i < n {
                return Ok(i as usize);
            }
            return Err(err(format!("列下标越界：{s}")));
        }
        self.header
            .iter()
            .position(|h| h == s)
            .ok_or_else(|| err(format!("找不到列：{s}")))
    }
}

// ===================== 参数与转换 =====================

fn s_at(d: &DicInputs, i: usize) -> String {
    match d.inputs.get(i) {
        Some(Value::Str(s)) => s.clone(),
        Some(v) => crate::util::any_to_string(v),
        None => String::new(),
    }
}

fn table_arg(d: &DicInputs, i: usize) -> Result<Table> {
    let v = d.inputs.get(i).ok_or_else(|| err("缺少表格参数"))?;
    let j = match v {
        Value::Str(s) => {
            serde_json::from_str::<J>(s.trim()).map_err(|_| err("无法解析表格：应为 JSON 文本"))?
        }
        other => crate::util::value_to_json(other),
    };
    table_from_json(&j)
}

fn table_from_json(j: &J) -> Result<Table> {
    match j {
        J::Object(m) => {
            let header_j = m.get("表头").or_else(|| m.get("header"));
            let rows_j = m.get("行").or_else(|| m.get("rows"));
            let (Some(header_j), Some(rows_j)) = (header_j, rows_j) else {
                return Err(err("表格对象必须包含「表头」与「行」"));
            };
            let header_arr = header_j
                .as_array()
                .ok_or_else(|| err("表格「表头」必须是数组"))?;
            let header: Vec<String> = header_arr.iter().map(|v| cell_text(v)).collect();
            let rows_arr = rows_j
                .as_array()
                .ok_or_else(|| err("表格「行」必须是数组"))?;
            let mut rows = Vec::with_capacity(rows_arr.len());
            for r in rows_arr {
                let arr = r.as_array().ok_or_else(|| err("表格每一行必须是数组"))?;
                rows.push(arr.clone());
            }
            Ok(Table::new(header, rows))
        }
        J::Array(items) => objects_to_table_rows(items),
        _ => Err(err("表格必须是对象或对象数组")),
    }
}

fn objects_to_table_rows(items: &[J]) -> Result<Table> {
    let mut header: Vec<String> = Vec::new();
    let mut rows: Vec<Vec<J>> = Vec::new();
    for item in items {
        let J::Object(m) = item else {
            return Err(err("对象数组的每个元素都必须是 JSON 对象"));
        };
        for k in m.keys() {
            if !header.contains(k) {
                header.push(k.clone());
            }
        }
        rows.push(Vec::new());
    }
    // 第二遍按最终表头补齐（避免键顺序变化导致错位）。
    for (ri, item) in items.iter().enumerate() {
        if let J::Object(m) = item {
            let row = &mut rows[ri];
            for h in &header {
                row.push(m.get(h).cloned().unwrap_or(J::Null));
            }
        }
    }
    Ok(Table::new(header, rows))
}

fn cell_text(v: &J) -> String {
    match v {
        J::Null => String::new(),
        J::String(s) => s.clone(),
        J::Bool(b) => {
            if *b {
                "true".into()
            } else {
                "false".into()
            }
        }
        J::Number(n) => n.to_string(),
        other => other.to_string(),
    }
}

fn cell_num(v: &J) -> Option<f64> {
    match v {
        J::Number(n) => n.as_f64(),
        J::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                t.parse::<f64>().ok()
            }
        }
        J::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

fn delimiter_of(raw: &str) -> char {
    let t = raw.trim();
    if t.is_empty() {
        return ',';
    }
    if t == "tab" || t == "\\t" || t == "制表符" || t == "\t" {
        return '\t';
    }
    if t == "空格" {
        return ' ';
    }
    t.chars().next().unwrap_or(',')
}

// ===================== CSV =====================

fn parse_table(d: &mut DicInputs) -> Result<Value> {
    let text = s_at(d, 1);
    let delim = delimiter_of(&s_at(d, 2));
    let has_header = if d.inputs.len() >= 3 {
        arg_bool(d, 3)
    } else {
        true
    };
    let mut rows = parse_csv(&text, delim);
    if rows.is_empty() {
        return Ok(Table::new(Vec::new(), Vec::new()).to_value());
    }
    let header = if has_header {
        let h: Vec<String> = rows
            .remove(0)
            .into_iter()
            .map(|s| s.trim().to_string())
            .collect();
        h
    } else {
        let width = rows.iter().map(|r| r.len()).max().unwrap_or(0);
        (1..=width).map(|i| format!("列{i}")).collect()
    };
    let data: Vec<Vec<J>> = rows
        .into_iter()
        .map(|r| r.into_iter().map(J::String).collect())
        .collect();
    // 空表头名补成「列N」。
    let mut header = header;
    for (i, h) in header.iter_mut().enumerate() {
        if h.is_empty() {
            *h = format!("列{}", i + 1);
        }
    }
    Ok(Table::new(header, data).to_value())
}

/// 解析 CSV：支持引号包裹、字段内逗号 / 换行、`""` 转义；跳过完全空行。
fn parse_csv(text: &str, delim: char) -> Vec<Vec<String>> {
    let text = text.trim_start_matches('\u{feff}');
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut row_started = false;
    let mut chars = text.chars().peekable();

    macro_rules! end_row {
        () => {
            row.push(std::mem::take(&mut field));
            if row_started || row.len() > 1 || !row[0].is_empty() {
                rows.push(std::mem::take(&mut row));
            } else {
                row.clear();
            }
            row_started = false;
        };
    }

    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(c);
            }
            continue;
        }
        if c == '"' && field.is_empty() {
            in_quotes = true;
            row_started = true;
        } else if c == delim {
            row.push(std::mem::take(&mut field));
            row_started = true;
        } else if c == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            end_row!();
        } else if c == '\n' {
            end_row!();
        } else {
            field.push(c);
            row_started = true;
        }
    }
    if in_quotes {
        // 未闭合的引号：按读到结尾处理（宽容解析）。
    }
    if row_started || !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

fn csv_escape(s: &str, delim: char) -> String {
    let need = s.contains(delim)
        || s.contains('"')
        || s.contains('\n')
        || s.contains('\r')
        || s.starts_with(' ')
        || s.ends_with(' ');
    if need {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

fn to_csv(d: &mut DicInputs) -> Result<Value> {
    let t = table_arg(d, 1)?;
    if t.header.is_empty() && t.rows.is_empty() {
        return Ok(Value::Str(String::new()));
    }
    let delim = delimiter_of(&s_at(d, 2));
    let mut out = String::new();
    out.push_str(
        &t.header
            .iter()
            .map(|h| csv_escape(h, delim))
            .collect::<Vec<_>>()
            .join(&delim.to_string()),
    );
    out.push('\n');
    for row in &t.rows {
        out.push_str(
            &row.iter()
                .map(|v| csv_escape(&cell_text(v), delim))
                .collect::<Vec<_>>()
                .join(&delim.to_string()),
        );
        out.push('\n');
    }
    Ok(Value::Str(out))
}

// ===================== 转换 / 基本信息 =====================

fn table_to_objects(d: &mut DicInputs) -> Result<Value> {
    let t = table_arg(d, 1)?;
    let mut items = Vec::with_capacity(t.rows.len());
    for row in &t.rows {
        let mut obj = serde_json::Map::new();
        for (i, h) in t.header.iter().enumerate() {
            obj.insert(h.clone(), row.get(i).cloned().unwrap_or(J::Null));
        }
        items.push(J::Object(obj));
    }
    Ok(Value::Str(J::Array(items).to_string()))
}

fn objects_to_table(d: &mut DicInputs) -> Result<Value> {
    // 原样 JSON 框存下的对象数组直接使用，省去「序列化 → 解析」。
    let j: J = match d.inputs.get(1) {
        Some(v @ (Value::Map(_) | Value::List(_))) => crate::util::value_to_json(v),
        _ => {
            let text = s_at(d, 1);
            serde_json::from_str(text.trim())
                .map_err(|_| err("JSON转表格需要 JSON 数组文本"))?
        }
    };
    let J::Array(items) = j else {
        return Err(err("JSON转表格需要 JSON 数组"));
    };
    Ok(objects_to_table_rows(&items)?.to_value())
}

fn table_header(d: &mut DicInputs) -> Result<Value> {
    let t = table_arg(d, 1)?;
    let items: Vec<J> = t.header.into_iter().map(J::String).collect();
    Ok(Value::Str(J::Array(items).to_string()))
}

fn table_rows(d: &mut DicInputs) -> Result<Value> {
    Ok(Value::Int(table_arg(d, 1)?.rows.len() as i64))
}

fn table_cols(d: &mut DicInputs) -> Result<Value> {
    Ok(Value::Int(table_arg(d, 1)?.header.len() as i64))
}

fn table_row(d: &mut DicInputs) -> Result<Value> {
    let t = table_arg(d, 1)?;
    let raw = s_at(d, 2)
        .trim()
        .parse::<i64>()
        .map_err(|_| err("行下标不是整数"))?;
    let n = t.rows.len() as i64;
    let i = if raw < 0 { raw + n } else { raw };
    if i < 0 || i >= n {
        return Err(err(format!("行下标越界：{raw}（共 {n} 行）")));
    }
    let mut obj = serde_json::Map::new();
    for (ci, h) in t.header.iter().enumerate() {
        obj.insert(
            h.clone(),
            t.rows[i as usize].get(ci).cloned().unwrap_or(J::Null),
        );
    }
    Ok(Value::Str(J::Object(obj).to_string()))
}

/// 取列选择器：支持多个参数，或一个 JSON 数组。
fn selectors(d: &DicInputs, start: usize, t: &Table) -> Result<Vec<usize>> {
    let mut raw: Vec<String> = Vec::new();
    for i in start..=d.inputs.len() {
        // 原样 JSON 框存下的数组直接使用，省去「序列化 → 解析」。
        if let Some(Value::List(items)) = d.inputs.get(i) {
            raw.extend(items.iter().map(crate::util::any_to_string));
            continue;
        }
        let s = s_at(d, i);
        let s = s.trim();
        if s.is_empty() {
            continue;
        }
        raw.push(s.to_string());
    }
    if raw.len() == 1 && raw[0].starts_with('[') {
        let joined = raw.join(" ");
        let j: J = serde_json::from_str(&joined).map_err(|_| err("列选择数组不是合法 JSON"))?;
        let J::Array(items) = j else {
            return Err(err("列选择必须是数组"));
        };
        raw = items.iter().map(|v| cell_text(v)).collect();
    }
    if raw.is_empty() {
        return Ok((0..t.header.len()).collect());
    }
    raw.iter().map(|s| t.col_index(s)).collect()
}

fn table_select(d: &mut DicInputs) -> Result<Value> {
    let t = table_arg(d, 1)?;
    let idx = selectors(d, 2, &t)?;
    let header: Vec<String> = idx.iter().map(|&i| t.header[i].clone()).collect();
    let rows: Vec<Vec<J>> = t
        .rows
        .iter()
        .map(|r| idx.iter().map(|&i| r[i].clone()).collect())
        .collect();
    Ok(Table::new(header, rows).to_value())
}

// ===================== 过滤 / 排序 =====================

fn arg_bool(d: &DicInputs, i: usize) -> bool {
    matches!(
        s_at(d, i).trim().to_lowercase().as_str(),
        "true" | "1" | "是" | "真" | "yes"
    )
}

fn cell_match(cell: &J, op: &str, target: &str) -> bool {
    let text = cell_text(cell);
    match op {
        "为空" => text.is_empty(),
        "非空" => !text.is_empty(),
        "包含" => text.contains(target),
        "不包含" => !text.contains(target),
        _ => {
            let (a, b) = (cell_num(cell), target.trim().parse::<f64>().ok());
            let ord = match (a, b) {
                (Some(x), Some(y)) => x.partial_cmp(&y).unwrap_or(Ordering::Equal),
                _ => text.cmp(&target.to_string()),
            };
            match op {
                "=" | "==" => ord == Ordering::Equal,
                "!=" | "<>" => ord != Ordering::Equal,
                ">" => ord == Ordering::Greater,
                "<" => ord == Ordering::Less,
                ">=" => ord != Ordering::Less,
                "<=" => ord != Ordering::Greater,
                _ => false,
            }
        }
    }
}

fn table_filter(d: &mut DicInputs) -> Result<Value> {
    let t = table_arg(d, 1)?;
    let ci = t.col_index(&s_at(d, 2))?;
    let op = s_at(d, 3).trim().to_string();
    if !matches!(
        op.as_str(),
        "=" | "=="
            | "!="
            | "<>"
            | ">"
            | "<"
            | ">="
            | "<="
            | "包含"
            | "不包含"
            | "为空"
            | "非空"
    ) {
        return Err(err(format!("不支持的过滤运算符：{op}")));
    }
    let target = s_at(d, 4);
    let rows: Vec<Vec<J>> = t
        .rows
        .iter()
        .filter(|r| cell_match(&r[ci], &op, &target))
        .cloned()
        .collect();
    Ok(Table::new(t.header, rows).to_value())
}

fn cmp_cell(a: &J, b: &J) -> Ordering {
    match (cell_num(a), cell_num(b)) {
        (Some(x), Some(y)) => x.partial_cmp(&y).unwrap_or(Ordering::Equal),
        _ => cell_text(a).cmp(&cell_text(b)),
    }
}

fn table_sort(d: &mut DicInputs) -> Result<Value> {
    let t = table_arg(d, 1)?;
    let ci = t.col_index(&s_at(d, 2))?;
    let desc = arg_bool(d, 3);
    let mut rows = t.rows.clone();
    rows.sort_by(|a, b| {
        let o = cmp_cell(&a[ci], &b[ci]);
        if desc {
            o.reverse()
        } else {
            o
        }
    });
    Ok(Table::new(t.header, rows).to_value())
}

// ===================== 分组 / 连接 =====================

fn table_group(d: &mut DicInputs) -> Result<Value> {
    let t = table_arg(d, 1)?;
    let gi = t.col_index(&s_at(d, 2))?;
    let agg_sel = s_at(d, 3);
    let method = s_at(d, 4).trim().to_string();
    let agg = if agg_sel.trim().is_empty() {
        None
    } else {
        Some(t.col_index(&agg_sel)?)
    };
    if method != "计数" && agg.is_none() {
        return Err(err("该聚合方式需要指定聚合列"));
    }
    let mut order: Vec<String> = Vec::new();
    let mut groups: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, row) in t.rows.iter().enumerate() {
        let key = cell_text(&row[gi]);
        if !groups.contains_key(&key) {
            order.push(key.clone());
        }
        groups.entry(key).or_default().push(i);
    }
    let agg_name = agg.map(|i| t.header[i].clone()).unwrap_or_default();
    let out_header = vec![
        t.header[gi].clone(),
        if agg_name.is_empty() {
            method.clone()
        } else {
            format!("{method}({agg_name})")
        },
    ];
    let mut out_rows: Vec<Vec<J>> = Vec::new();
    for key in order {
        let idxs = &groups[&key];
        let value = match method.as_str() {
            "计数" => J::Number((idxs.len() as i64).into()),
            "去重计数" => {
                let ai = agg.unwrap();
                let mut seen: Vec<String> = Vec::new();
                for &i in idxs {
                    let v = cell_text(&t.rows[i][ai]);
                    if !seen.contains(&v) {
                        seen.push(v);
                    }
                }
                J::Number((seen.len() as i64).into())
            }
            "求和" | "平均" | "最大" | "最小" => {
                let ai = agg.unwrap();
                let nums: Vec<f64> = idxs
                    .iter()
                    .filter_map(|&i| cell_num(&t.rows[i][ai]))
                    .collect();
                if nums.is_empty() {
                    J::Null
                } else {
                    let v = match method.as_str() {
                        "求和" => nums.iter().sum::<f64>(),
                        "平均" => nums.iter().sum::<f64>() / nums.len() as f64,
                        "最大" => nums.iter().copied().fold(f64::NEG_INFINITY, f64::max),
                        _ => nums.iter().copied().fold(f64::INFINITY, f64::min),
                    };
                    num_json(v)
                }
            }
            other => return Err(err(format!("不支持的分组方式：{other}"))),
        };
        out_rows.push(vec![J::String(key), value]);
    }
    Ok(Table::new(out_header, out_rows).to_value())
}

fn num_json(v: f64) -> J {
    if v.is_finite() && v.fract() == 0.0 && v.abs() <= 9e15 {
        J::Number((v as i64).into())
    } else {
        serde_json::Number::from_f64(v)
            .map(J::Number)
            .unwrap_or(J::Null)
    }
}

fn table_join(d: &mut DicInputs) -> Result<Value> {
    let left = table_arg(d, 1)?;
    let right = table_arg(d, 2)?;
    let li = left.col_index(&s_at(d, 3))?;
    let ri = right.col_index(&s_at(d, 4))?;
    let how = {
        let s = s_at(d, 5);
        if s.trim().is_empty() {
            "内".to_string()
        } else {
            s.trim().to_string()
        }
    };
    if how != "内" && how != "左" && how != "left" && how != "inner" {
        return Err(err(format!("不支持的连接方式：{how}")));
    }
    let keep_right: Vec<usize> = (0..right.header.len()).filter(|&j| j != ri).collect();
    let mut header = left.header.clone();
    for &j in &keep_right {
        let mut name = right.header[j].clone();
        if header.contains(&name) {
            name = format!("右_{name}");
        }
        header.push(name);
    }
    let mut index: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, row) in right.rows.iter().enumerate() {
        index.entry(cell_text(&row[ri])).or_default().push(i);
    }
    let mut out: Vec<Vec<J>> = Vec::new();
    for lrow in &left.rows {
        let key = cell_text(&lrow[li]);
        match index.get(&key) {
            Some(matches) => {
                for &ri_row in matches {
                    let mut row = lrow.clone();
                    for &j in &keep_right {
                        row.push(right.rows[ri_row][j].clone());
                    }
                    out.push(row);
                }
            }
            None if how == "左" || how == "left" => {
                let mut row = lrow.clone();
                for _ in &keep_right {
                    row.push(J::Null);
                }
                out.push(row);
            }
            None => {}
        }
    }
    Ok(Table::new(header, out).to_value())
}

// ===================== 去重 / 分页 / 矩阵 =====================

fn table_dedup(d: &mut DicInputs) -> Result<Value> {
    let t = table_arg(d, 1)?;
    let idx = selectors(d, 2, &t)?;
    let mut seen: Vec<String> = Vec::new();
    let mut rows: Vec<Vec<J>> = Vec::new();
    for row in &t.rows {
        let key = idx
            .iter()
            .map(|&i| cell_text(&row[i]))
            .collect::<Vec<_>>()
            .join("\u{1f}");
        if !seen.contains(&key) {
            seen.push(key);
            rows.push(row.clone());
        }
    }
    Ok(Table::new(t.header, rows).to_value())
}

fn table_page(d: &mut DicInputs) -> Result<Value> {
    let t = table_arg(d, 1)?;
    let page = s_at(d, 2)
        .trim()
        .parse::<i64>()
        .map_err(|_| err("页码不是整数"))?;
    let size = s_at(d, 3)
        .trim()
        .parse::<i64>()
        .map_err(|_| err("每页条数不是整数"))?;
    if page < 1 {
        return Err(err("页码从 1 开始"));
    }
    if size < 1 {
        return Err(err("每页条数必须大于 0"));
    }
    let start = ((page - 1) * size) as usize;
    let rows: Vec<Vec<J>> = t
        .rows
        .iter()
        .skip(start)
        .take(size as usize)
        .cloned()
        .collect();
    Ok(Table::new(t.header, rows).to_value())
}

fn table_matrix(d: &mut DicInputs) -> Result<Value> {
    let t = table_arg(d, 1)?;
    let idx = selectors(d, 2, &t)?;
    let mut out = Vec::with_capacity(t.rows.len());
    for (ri, row) in t.rows.iter().enumerate() {
        let mut nums = Vec::with_capacity(idx.len());
        for &ci in &idx {
            let cell = &row[ci];
            let Some(v) = cell_num(cell) else {
                return Err(err(format!(
                    "第 {} 行「{}」不是数字：{}",
                    ri + 1,
                    t.header[ci],
                    cell_text(cell)
                )));
            };
            nums.push(num_json(v));
        }
        out.push(J::Array(nums));
    }
    Ok(Value::Str(J::Array(out).to_string()))
}
