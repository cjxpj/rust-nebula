use super::*;

#[test]
fn adapter_version_mismatch_warns_in_both_directions() {
    assert!(adapter_mismatch_text("QQ官方机器人", "1", 1).is_none());
    let stale = adapter_mismatch_text("QQ官方机器人", "1", 2).expect("落后应警告");
    assert!(stale.contains("低于当前引擎适配版本 2"));
    assert!(stale.contains("请更新该库"));
    let ahead = adapter_mismatch_text("QQ官方机器人", "3", 2).expect("超前应警告");
    assert!(ahead.contains("高于当前引擎适配版本 2"));
    assert!(ahead.contains("请升级引擎"));
    let bad = adapter_mismatch_text("QQ官方机器人", "v1", 1).expect("非法值应提示");
    assert!(bad.contains("不是正整数"));
}

/// 目录库（main.n + 其它 .n）必须把逐文件诊断带回包上：
/// 2026-11-14 的 Tab列表 事故就是 `$...$` 漏结尾 `$` 被静默当文本，
/// 而目录构建把 NEB0004 丢了，宿主 / 启动器都看不到任何提示。
#[test]
fn dir_build_keeps_file_level_warnings() {
    let dir = std::env::temp_dir().join(format!("nebula-dir-warn-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // 结尾少一个 `$`：整行会被当文本输出，必须报 NEB0004。
    std::fs::write(
        dir.join("main.n"),
        "\n[f]初始化\n上限:1\n\n[指令]坏行\n$世界.提示 %玩家名% \"坏\"\n",
    )
    .unwrap();
    std::fs::write(dir.join("其它.n"), "\n[函数]好\n文:1\n").unwrap();

    let pkg = build_dic_from_dir(&dir).unwrap();
    let unclosed: Vec<_> = pkg
        .warnings
        .iter()
        .filter(|w| w.code == crate::lang::diagnostic::code::UNCLOSED_DOLLAR)
        .collect();
    assert_eq!(
        unclosed.len(),
        1,
        "漏结尾 $ 必须报且只报一次（多文件会重复抄 stack 诊断）：{:?}",
        pkg.warnings
            .iter()
            .map(|w| (&w.code, &w.file, w.line))
            .collect::<Vec<_>>()
    );
    assert_eq!(unclosed[0].line, 6, "行号要对得上原文件");
    assert!(unclosed[0].file.ends_with("main.n"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// 绝对路径拼子路径不能丢根：Linux 上丢根会把库内子包判成相对路径，
/// 词库包退化成单文件编译，兄弟文件里的函数全部输出成字面文本（面板 WS 鉴权失效）。
#[test]
fn path_join_keeps_unix_root() {
    assert_eq!(
        path_join("/home/beer/星云/pkg/管理面板/WS", "main.n"),
        "/home/beer/星云/pkg/管理面板/WS/main.n"
    );
    assert_eq!(path_join("/home/beer", "../x"), "/home/x");
    assert_eq!(path_join("pkg/管理面板", "main.n"), "pkg/管理面板/main.n");
}

/// 绝对路径下的库内子包必须按词库包合并（Linux 的 `/` 根不能丢），且不依赖 main.n 入口。
#[test]
fn absolute_subpackage_is_package_dir() {
    let dir = std::env::temp_dir().join(format!("nebula-pkg-abs-{}", std::process::id()));
    let lib = dir.join("库");
    let sub = lib.join("WS");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(lib.join("nebula.ini"), "名称 = 库\n").unwrap();
    std::fs::write(sub.join("入口.n"), "\n[f]main\n").unwrap();
    std::fs::write(sub.join("兄弟.n"), "\n[函数]兄弟\n1\n").unwrap();

    let sub_text = sub.to_string_lossy().into_owned();
    assert!(
        is_package_dir(&sub_text),
        "绝对路径的库内子包必须按词库包合并"
    );
    let files = package_entry_files(&sub_text);
    assert_eq!(files.len(), 2, "子包目录下全部成员 .n 都并入包：{files:?}");
    assert!(files.iter().all(|f| !f.ends_with("main.n")));
    assert!(crate::runtime::dict::imports::package_dir_path(&sub_text).is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

/// 盘符大小写不同不应影响「是否在目录内」的判断。
#[cfg(windows)]
#[test]
fn drive_letter_case_does_not_break_path_relation() {
    let root = Path::new("c:\\work\\app\\private");
    let target = Path::new("C:\\work\\app\\pkg\\lib\\main.n");
    assert!(!is_within(root, target), "不同目录不应被判为在内部");
    let inside = Path::new("C:\\work\\app\\private\\a.n");
    assert!(is_within(root, inside), "同目录下应判为在内部");
    assert_eq!(
        rel_from(root, inside),
        PathBuf::from("a.n"),
        "同目录下的相对路径应只剩文件名"
    );
}

/// 编译产物序列化必须保留 private 与 owner：编译缓存命中后仍需按 owner 做运行时隔离。
#[test]
fn marshal_preserves_private_and_owner() {
    let mut v = BuildValue::new();
    let mut d = BuildDic::new("工具");
    d.private = true;
    d.owner = Some(Arc::<str>::from("LibX"));
    v.dic_funcs
        .entry("函数".to_string())
        .or_default()
        .push(Arc::new(d));

    let bytes = marshal_build_value(&v).unwrap();
    let back = unmarshal_build_value(&bytes).unwrap();
    let e = &back.dic_funcs["函数"][0];
    assert!(e.private);
    assert_eq!(e.owner.as_deref(), Some("LibX"));
}

/// 显式引入库时，库快照里的注入原生类不应搬进 my_func（否则会阻塞编译缓存序列化）。
#[test]
fn merge_import_skips_injected_class_snapshots() {
    let mut pkg = BuildValue::new();
    let mut z = BuildValue::new();
    let mut methods: HashMap<String, crate::runtime::core::model::NasFunc> = HashMap::new();
    methods.insert(
        "压缩".to_string(),
        Arc::new(
            |_d: &mut crate::runtime::core::inputs::DicInputs| -> crate::base::error::Result<Value> {
                Ok(Value::Str(String::new()))
            },
        ) as crate::runtime::core::model::NasFunc,
    );
    z.class.insert(
        "ZIP".to_string(),
        Arc::new(DicClass {
            local_value: Val::arc(),
            dic_funcs: Arc::new(HashMap::new()),
            fn_map: Arc::new(methods),
        }),
    );

    merge_import_value(&mut pkg, z, "");
    assert!(!pkg.class.contains_key("ZIP"));
    assert!(pkg.my_func.is_empty());
}

/// 接口声明和实现关系必须经过编译缓存往返仍然保留，否则缓存命中后接口校验会静默消失。
#[test]
fn marshal_preserves_interfaces() {
    let mut v = BuildValue::new();
    v.interfaces.insert(
        "可持久化".to_string(),
        InterfaceDecl {
            name: "可持久化".to_string(),
            methods: vec![InterfaceMethod {
                name: "保存".to_string(),
                params: Some(1),
                ret_type: Some("布尔".to_string()),
            }],
            line: 12,
        },
    );
    v.interface_impls.push(InterfaceImpl {
        class: "用户".to_string(),
        interfaces: vec!["可持久化".to_string()],
        line: 20,
    });

    let bytes = marshal_build_value(&v).unwrap();
    let back = unmarshal_build_value(&bytes).unwrap();
    let decl = back.interfaces.get("可持久化").expect("接口声明丢失");
    assert_eq!(decl.line, 12);
    assert_eq!(decl.methods.len(), 1);
    assert_eq!(decl.methods[0].name, "保存");
    assert_eq!(decl.methods[0].params, Some(1));
    assert_eq!(decl.methods[0].ret_type.as_deref(), Some("布尔"));
    assert_eq!(back.interface_impls.len(), 1);
    assert_eq!(back.interface_impls[0].class, "用户");
    assert_eq!(back.interface_impls[0].interfaces, vec!["可持久化"]);
    assert_eq!(back.interface_impls[0].line, 20);
}

/// 枚举声明必须经过编译缓存往返仍然保留，否则缓存命中后 `$枚举$` 会报未知枚举。
#[test]
fn marshal_preserves_enums() {
    let mut v = BuildValue::new();
    v.enums.insert(
        "结果".to_string(),
        EnumDecl {
            name: "结果".to_string(),
            variants: vec![
                EnumVariant {
                    name: "成功".to_string(),
                    fields: vec!["数据".to_string()],
                },
                EnumVariant {
                    name: "失败".to_string(),
                    fields: vec!["原因".to_string(), "代码".to_string()],
                },
            ],
            line: 7,
        },
    );

    let bytes = marshal_build_value(&v).unwrap();
    let back = unmarshal_build_value(&bytes).unwrap();
    let decl = back.enums.get("结果").expect("枚举声明丢失");
    assert_eq!(decl.line, 7);
    assert_eq!(decl.variants.len(), 2);
    assert_eq!(decl.variants[0].name, "成功");
    assert_eq!(decl.variants[0].fields, vec!["数据"]);
    assert_eq!(decl.variants[1].fields, vec!["原因", "代码"]);
    assert!(decl.variant("失败").is_some());
}

/// JSON 结构体字段元数据必须经过编译缓存往返保留（含内联嵌套结构），否则缓存命中后
/// `@结构体名 参数...` 无法填可选字段、`$创建JSON` 也无法校验嵌套结构。
#[test]
fn marshal_preserves_json_fields() {
    let mut v = BuildValue::new();
    v.json_fields.insert(
        "用户".to_string(),
        vec![
            ("名".to_string(), crate::lang::types::Type::Text),
            ("年龄".to_string(), crate::lang::types::Type::Any),
            (
                "私聊".to_string(),
                crate::lang::types::Type::Optional(Box::new(crate::lang::types::Type::Record(vec![
                    ("QQ".to_string(), crate::lang::types::Type::Optional(Box::new(crate::lang::types::Type::Any))),
                ]))),
            ),
        ],
    );

    let bytes = marshal_build_value(&v).unwrap();
    let back = unmarshal_build_value(&bytes).unwrap();
    let fields = back.json_fields.get("用户").expect("字段元数据丢失");
    assert_eq!(fields.len(), 3);
    assert_eq!(fields[0].0, "名");
    assert!(matches!(fields[0].1, crate::lang::types::Type::Text));
    assert_eq!(fields[1].0, "年龄");
    assert!(matches!(fields[1].1, crate::lang::types::Type::Any));
    let crate::lang::types::Type::Optional(inner) = &fields[2].1 else {
        panic!("可选结构字段类型丢失：{:?}", fields[2].1);
    };
    let crate::lang::types::Type::Record(sub) = &**inner else {
        panic!("嵌套结构字段类型丢失：{inner:?}");
    };
    assert_eq!(sub.len(), 1);
    assert_eq!(sub[0].0, "QQ");
}

/// 词条字节码分片：超目标大小时拆成多个分片，单文件超限的分片被跳过。
#[test]
fn cache_shards_pack_by_target_and_file_limit() {
    let entries: Vec<(String, String)> = (0..5)
        .map(|i| (format!("k{i}"), "x".repeat(40)))
        .collect();
    let shards = cache::pack_shards(entries.clone(), 120, 0);
    assert!(shards.len() >= 3, "应拆成多个分片，实际 {}", shards.len());
    let mut total = 0;
    for (name, bytes) in &shards {
        assert!(name.starts_with("shard_") && name.ends_with(".shard"));
        assert!(bytes.len() <= 120, "分片不应超过目标大小");
        let j: serde_json::Value = serde_json::from_slice(bytes).unwrap();
        total += j.as_object().unwrap().len();
    }
    assert_eq!(total, 5, "所有字节码条目都应保留");

    let skipped = cache::pack_shards(entries, 1024, 40);
    assert!(skipped.is_empty(), "单文件上限过小时分片应被跳过");
}
