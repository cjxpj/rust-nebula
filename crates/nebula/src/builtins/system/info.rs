use super::{err};
use crate::runtime::core::value::Value;

/// 解析版本号：忽略开头的 `v` / `V`，按 `.` 拆段取每段开头的数字，非数字段按 0。
/// 整串没有任何数字时返回 None，调用方按「不更新」处理。
fn parse_version(version: &str) -> Option<Vec<u64>> {
    let text = version.trim();
    let text = text
        .strip_prefix('v')
        .or_else(|| text.strip_prefix('V'))
        .unwrap_or(text);
    let mut out = Vec::new();
    let mut has_digit = false;
    for part in text.split('.') {
        let digits: String = part.chars().take_while(|c| c.is_ascii_digit()).collect();
        has_digit |= !digits.is_empty();
        out.push(digits.parse().unwrap_or(0));
    }
    has_digit.then_some(out)
}

/// 逐段比较版本号：缺失段按 0，远端大于本地时返回 true。
fn version_newer(local: &[u64], remote: &[u64]) -> bool {
    for i in 0..local.len().max(remote.len()) {
        let local = local.get(i).copied().unwrap_or(0);
        let remote = remote.get(i).copied().unwrap_or(0);
        if remote != local {
            return remote > local;
        }
    }
    false
}

/// 内置函数「比较最新版本号」实现。
pub(crate) fn compare_latest_version(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let local = parse_version(&d.inputs.string(1));
    let remote = parse_version(&d.inputs.string(2));
    let newer = match (local, remote) {
        (Some(local), Some(remote)) => version_newer(&local, &remote),
        _ => false,
    };
    Ok(Value::Bool(newer))
}

/// 内置函数「环境变量」实现。
pub(crate) fn env_var(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let name = d.inputs.string(1);
    if name.trim().is_empty() {
        return Ok(Value::Str(d.inputs.string(2)));
    }
    Ok(Value::Str(crate::base::config::env_var(
        &name,
        &d.inputs.string(2),
    )))
}

/// 内置函数「主机」实现。
pub(crate) fn host_query(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let item = d.inputs.string(1);
    let res = match item.as_str() {
        "程序CPU" => "0".to_string(),
        "程序内存" => "0".to_string(),
        "CPU" => "0.00".to_string(),
        "CPU百分比" => "0".to_string(),
        "CPU信息" => "[]".to_string(),
        "内存" => "{}".to_string(),
        "内存百分比" => "0".to_string(),
        "磁盘" => "[]".to_string(),
        "网络" => "[]".to_string(),
        _ => return Err(err("未知参数")),
    };
    Ok(Value::Str(res))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn newer(local: &str, remote: &str) -> bool {
        match (parse_version(local), parse_version(remote)) {
            (Some(local), Some(remote)) => version_newer(&local, &remote),
            _ => false,
        }
    }

    #[test]
    fn compares_version_numbers() {
        assert!(newer("0.3.1", "v0.6.0"));
        assert!(newer("1.0", "1.0.1"));
        assert!(!newer("0.6.0", "v0.6.0"));
        assert!(!newer("1.4.0", "1.3.9"));
        assert!(!newer("1.0.0", "1.0.0.0"));
        assert!(!newer("dev", "1.0.0"));
    }

    #[test]
    fn parses_versions_with_prefix_and_suffix() {
        assert_eq!(parse_version("v1.2.3-beta"), Some(vec![1, 2, 3]));
        assert_eq!(parse_version(" 2.0 "), Some(vec![2, 0]));
        assert!(parse_version("dev").is_none());
    }
}
