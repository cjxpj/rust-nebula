//! O 线：官方能力包兼容映射与目录归属标注。
use nebula::builtins::{find_meta, official_compat_of, official_packages, Availability, OFFICIAL_COMPAT};

#[test]
fn official_compat_entries_exist_in_catalog_and_are_labelled() {
    nebula::init();
    for item in OFFICIAL_COMPAT {
        let meta = find_meta(item.builtin)
            .unwrap_or_else(|| panic!("兼容入口 {} 不在内置目录中", item.builtin));
        assert!(
            meta.availability
                .iter()
                .any(|a| matches!(a, Availability::Package(p) if *p == item.package)),
            "{} 缺少官方包标注 {}: {:?}",
            item.builtin,
            item.package,
            meta.availability
        );
        assert!(item.replacement.starts_with('$') && item.replacement.ends_with('$'));
    }
}

#[test]
fn official_packages_grouping_is_stable() {
    let groups = official_packages();
    let names: Vec<&str> = groups.iter().map(|(p, _)| *p).collect();
    assert!(names.contains(&"官方HTTP"));
    assert!(names.contains(&"官方数据库"));
    assert!(names.contains(&"官方机器人总线"));
    assert_eq!(official_compat_of("创建服务器").map(|c| c.package), Some("官方HTTP"));
    assert!(official_compat_of("不存在的入口").is_none());
}
