//! 能力目录双向审计：旧安全表与目录元数据一致、能力代码可映射、纯函数 / 内部函数归属明确。

use nebula::builtins::Stability;
use nebula::security::capability::{self, Cap};

fn catalog_map() -> std::collections::BTreeMap<String, nebula::builtins::BuiltinMeta> {
    nebula::init();
    nebula::builtins::catalog()
        .into_iter()
        .map(|meta| (meta.name.clone(), meta))
        .collect()
}

#[test]
fn every_old_table_name_exists_in_catalog() {
    nebula::init();
    let catalog = catalog_map();
    for name in capability::audit_table_names() {
        assert!(
            catalog.contains_key(name),
            "旧安全表里的函数 {name} 不在目录中"
        );
    }
}

#[test]
fn catalog_cap_codes_map_to_capabilities() {
    nebula::init();
    for meta in nebula::builtins::catalog() {
        for use_ in meta.caps {
            let cap = Cap::parse(use_.cap)
                .unwrap_or_else(|| panic!("目录能力代码无法映射为 Cap：{}（函数 {}）", use_.cap, meta.name));
            assert_eq!(
                cap.code(),
                use_.cap,
                "能力代码必须使用 Cap::code() 稳定字符串：{}",
                meta.name
            );
        }
    }
}

#[test]
fn high_risk_functions_declare_capabilities() {
    nebula::init();
    let catalog = catalog_map();
    for (name, cap_code) in capability::audit_high_risk() {
        let meta = catalog
            .get(name)
            .unwrap_or_else(|| panic!("高危函数 {name} 不在目录中"));
        assert!(
            meta.caps.iter().any(|use_| use_.cap == cap_code),
            "高危函数 {name} 缺少能力声明 {cap_code}：{:?}",
            meta.caps
        );
    }
}

#[test]
fn catalog_caps_match_old_tables_bidirectionally() {
    nebula::init();
    let catalog = catalog_map();
    for (name, expected) in capability::audit_expected_caps() {
        let meta = catalog
            .get(&name)
            .unwrap_or_else(|| panic!("旧表函数 {name} 不在目录中"));
        let mut expected_norm: Vec<(String, Vec<u8>, bool)> = expected
            .iter()
            .map(|(cap, idxs, net)| ((*cap).to_string(), idxs.clone(), *net))
            .collect();
        let mut actual_norm: Vec<(String, Vec<u8>, bool)> = meta
            .caps
            .iter()
            .map(|use_| (use_.cap.to_string(), use_.arg_indexes.to_vec(), use_.net_resource))
            .collect();
        expected_norm.sort();
        actual_norm.sort();
        assert_eq!(
            actual_norm, expected_norm,
            "函数 {name} 的目录能力与旧表不一致"
        );
    }
}

#[test]
fn every_global_builtin_is_classified() {
    nebula::init();
    let catalog = catalog_map();
    let mut unclassified = Vec::new();
    for (name, meta) in &catalog {
        // 合成平台条目不是本构建注册的全局函数；只审计真实注册的全局函数。
        if !nebula::builtins::has_func(name) {
            continue;
        }
        // 其它测试临时注册的内置函数不参与审计（测试可能并行执行）。
        if name.starts_with("__测试_") {
            continue;
        }
        let declared = !meta.caps.is_empty();
        let pure = meta.pure;
        let internal = matches!(&meta.stability, Stability::Internal);
        if !declared && !pure && !internal {
            unclassified.push(name.clone());
        }
        if pure && !meta.caps.is_empty() {
            unclassified.push(format!("{name}（纯函数不应声明能力）"));
        }
    }
    assert!(
        unclassified.is_empty(),
        "以下全局函数既没有能力声明，也不在纯函数白名单内，也未标为 Internal：{unclassified:?}"
    );
}

#[test]
fn aliases_point_to_real_functions() {
    nebula::init();
    let catalog = catalog_map();
    for meta in catalog.values() {
        if let Some(canonical) = meta.alias_of {
            assert!(
                catalog.contains_key(canonical),
                "别名 {} 指向不存在的主名称 {canonical}",
                meta.name
            );
        }
    }
    let abs = catalog.get("abs").expect("abs 应在目录中");
    assert_eq!(abs.alias_of, Some("绝对值"));
}

#[test]
fn panic_isolated_builtin_reports_error_and_process_survives() {
    nebula::init();
    nebula::builtins::with_scope(
        nebula::builtins::Scope::new(nebula::builtins::BuiltinCategory::Core),
        || {
            nebula::builtins::register("__测试_目录_panic", 0, false, |_d| {
                panic!("内置崩了");
            });
            nebula::builtins::register("__测试_目录_ok", 0, false, |_d| {
                Ok(nebula::Value::Str("ok".to_string()))
            });
        },
    );
    let err = nebula::builtins::call_func("__测试_目录_panic", Vec::new())
        .expect("应已注册")
        .expect_err("panic 应转成错误");
    assert!(
        err.message.contains("内置函数 __测试_目录_panic 执行异常"),
        "{}",
        err.message
    );
    // 后续调用正常（注册表锁未被 panic 中毒）。
    let value = nebula::builtins::call_func("__测试_目录_ok", Vec::new())
        .expect("应已注册")
        .expect("应成功");
    assert_eq!(
        nebula::runtime::core::value::convert::any_to_string(&value),
        "ok"
    );
    nebula::builtins::unregister("__测试_目录_panic");
    nebula::builtins::unregister("__测试_目录_ok");
}
