use super::*;

pub(super) fn post_value(post: &PostData, key: &str) -> Option<String> {
    match post {
        PostData::Form(m) => m.get(key).cloned().filter(|s| !s.is_empty()),
        PostData::Json(Value::Map(m)) => m.get(key).map(|v| any_to_string(&v)),
        _ => None,
    }
}

/// 全部查询参数：按键排序的 JSON 对象。
pub(super) fn query_all_json(q: &HashMap<String, String>) -> String {
    let mut keys: Vec<&String> = q.keys().collect();
    keys.sort();
    let mut obj = serde_json::Map::new();
    for k in keys {
        if let Some(v) = q.get(k) {
            obj.insert(k.clone(), serde_json::Value::String(v.clone()));
        }
    }
    serde_json::to_string(&serde_json::Value::Object(obj)).unwrap_or_else(|_| "{}".to_string())
}

/// 全部 POST 字段：表单按键排序；JSON 体原样输出对象。
pub(super) fn post_all_json(post: &PostData) -> String {
    match post {
        PostData::Form(m) => query_all_json(m),
        PostData::Json(v) => {
            serde_json::to_string(&value_to_json(v)).unwrap_or_else(|_| "{}".to_string())
        }
        _ => "{}".to_string(),
    }
}

#[derive(Clone)]
pub(super) enum PostData {
    None,
    Form(HashMap<String, String>),
    Json(Value),
    Raw,
}

/// 解析请求体，返回 (POST 数据, post 值, postFile 值, 上传文件原始字节)。
pub(super) fn parse_request_post(req: &HttpRequest) -> (PostData, Value, Value, UploadFiles) {
    // 流式 multipart：正文不在 req.body 中，字段与文件由 multipart 上下文提供。
    if let Some((fields, files, file_info)) = crate::net::http::multipart::with_current(streamed_post) {
        let post_info = fields_to_value(&fields);
        return (PostData::Form(fields), post_info, file_info, files);
    }
    let body = &req.body;
    if body.is_empty() {
        return (
            PostData::None,
            Value::map_empty(),
            Value::map_empty(),
            HashMap::new(),
        );
    }
    let raw_content_type = header_lookup(&req.headers, "content-type").unwrap_or_default();
    let content_type = raw_content_type.to_lowercase();

    if let Ok(j) = serde_json::from_slice::<serde_json::Value>(body) {
        if j.is_object() {
            let v = json_to_value(&j);
            return (
                PostData::Json(v.clone()),
                v,
                Value::map_empty(),
                HashMap::new(),
            );
        }
    }

    if content_type.contains("multipart/form-data") {
        let boundary = multipart_boundary(&raw_content_type);
        let (fields, files) = parse_multipart(&boundary, body);
        let post_info = fields_to_value(&fields);
        let mut fm: IndexMap<String, Value> = IndexMap::new();
        for (name, list) in &files {
            let mut arr: Vec<Value> = Vec::with_capacity(list.len());
            for (fname, data) in list {
                let bytes = data.read();
                let mut o: IndexMap<String, Value> = IndexMap::new();
                o.insert("Name".to_string(), Value::Str(fname.clone()));
                o.insert("Size".to_string(), Value::number(bytes.len() as f64));
                o.insert("Data".to_string(), Value::Str(base64_encode(&bytes)));
                arr.push(Value::map(o));
            }
            fm.insert(name.clone(), Value::list(arr));
        }
        return (PostData::Form(fields), post_info, Value::map(fm), files);
    }

    if content_type.contains("application/x-www-form-urlencoded") {
        let fields = parse_form(&String::from_utf8_lossy(body));
        let post_info = fields_to_value(&fields);
        return (
            PostData::Form(fields),
            post_info,
            Value::map_empty(),
            HashMap::new(),
        );
    }

    let raw = String::from_utf8_lossy(body).to_string();
    (
        PostData::Raw,
        Value::Str(raw),
        Value::map_empty(),
        HashMap::new(),
    )
}

/// 把流式上传上下文转换为 webdic 的 post/postFile 视图（文件只记录路径，不读内容）。
pub(super) fn streamed_post(
    uploads: &crate::net::http::multipart::Uploads,
) -> (HashMap<String, String>, UploadFiles, Value) {
    let fields = uploads.fields().clone();
    let mut files: UploadFiles = HashMap::new();
    let mut grouped: IndexMap<String, Vec<Value>> = IndexMap::new();
    for f in uploads.files() {
        files
            .entry(f.field.clone())
            .or_default()
            .push((f.filename.clone(), UploadData::File(f.path.clone())));
        let mut o: IndexMap<String, Value> = IndexMap::new();
        o.insert("Name".to_string(), Value::Str(f.filename.clone()));
        o.insert("Size".to_string(), Value::number(f.size as f64));
        o.insert(
            "Path".to_string(),
            Value::Str(f.path.to_string_lossy().into_owned()),
        );
        grouped
            .entry(f.field.clone())
            .or_default()
            .push(Value::map(o));
    }
    let mut file_info: IndexMap<String, Value> = IndexMap::new();
    for (field, list) in grouped {
        file_info.insert(field, Value::list(list));
    }
    (fields, files, Value::map(file_info))
}

pub(super) fn fields_to_value(fields: &HashMap<String, String>) -> Value {
    let mut m = IndexMap::new();
    for (k, v) in fields {
        m.insert(k.clone(), Value::Str(v.clone()));
    }
    Value::map(m)
}

pub(super) fn header_lookup(headers: &HashMap<String, String>, name: &str) -> Option<String> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.clone())
}

pub(super) fn multipart_boundary(content_type: &str) -> String {
    content_type
        .split("boundary=")
        .nth(1)
        .map(|s| {
            s.trim()
                .split(';')
                .next()
                .unwrap_or("")
                .trim_matches('"')
                .to_string()
        })
        .unwrap_or_default()
}

/// 按原始字节解析 multipart 表单（二进制安全）：返回文本字段与按字段名分组的文件列表。
pub(super) fn parse_multipart(boundary: &str, body: &[u8]) -> (HashMap<String, String>, UploadFiles) {
    let mut fields: HashMap<String, String> = HashMap::new();
    let mut files: UploadFiles = HashMap::new();
    if boundary.is_empty() {
        return (fields, files);
    }
    let delim = format!("--{}", boundary).into_bytes();

    let mut starts: Vec<usize> = Vec::new();
    let mut from = 0usize;
    while let Some(p) = find_subslice(&body[from..], &delim) {
        let at = from + p;
        starts.push(at);
        from = at + delim.len();
    }
    if starts.len() < 2 {
        return (fields, files);
    }

    for w in starts.windows(2) {
        let seg = &body[w[0] + delim.len()..w[1]];
        let seg = strip_crlf_suffix(strip_crlf_prefix(seg));
        let Some(hpos) = find_subslice(seg, b"\r\n\r\n") else {
            continue;
        };
        let head = String::from_utf8_lossy(&seg[..hpos]);
        let content = &seg[hpos + 4..];
        let name = part_attr(&head, "name").unwrap_or_default();
        if name.is_empty() {
            continue;
        }
        let filename = part_attr(&head, "filename").unwrap_or_default();
        if filename.is_empty() {
            fields.insert(name, String::from_utf8_lossy(content).into_owned());
        } else {
            files
                .entry(name)
                .or_default()
                .push((filename, UploadData::Memory(content.to_vec())));
        }
    }
    (fields, files)
}

pub(super) fn strip_crlf_prefix(b: &[u8]) -> &[u8] {
    b.strip_prefix(b"\r\n".as_slice()).unwrap_or(b)
}

pub(super) fn strip_crlf_suffix(b: &[u8]) -> &[u8] {
    b.strip_suffix(b"\r\n".as_slice()).unwrap_or(b)
}

/// 子切片定位（字节级）。
pub(super) fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

pub(super) fn part_attr(head: &str, name: &str) -> Option<String> {
    let pattern = format!(r#"(?is)\b{}\s*=\s*"([^"]*)""#, regex::escape(name));
    let re = Regex::new(&pattern).ok()?;
    re.captures(head)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
}

/// 解析 application/x-www-form-urlencoded 正文字段（键值保留首个）。
pub(super) fn parse_form(s: &str) -> HashMap<String, String> {
    let mut m = HashMap::new();
    for pair in s.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = match pair.split_once('=') {
            Some((k, v)) => (k, v),
            None => (pair, ""),
        };
        m.entry(urldecode(k)).or_insert_with(|| urldecode(v));
    }
    m
}

pub(super) fn urldecode(s: &str) -> String {
    let s = s.replace('+', " ");
    percent_encoding::percent_decode_str(&s)
        .decode_utf8_lossy()
        .to_string()
}
