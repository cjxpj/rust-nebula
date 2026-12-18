use super::*;

#[test]
fn ini_manifest_parses_mode_and_grants() {
    let text = "[能力]\n能力版本 = 1\n能力模式 = 声明\n允许文件写 = C:/data;D:/lib\n允许网络出 = *.example.com\n";
    let policy = from_ini_with_mode(text, CapMode::Legacy).expect("清单应解析成功");
    assert!(policy.is_enforce());
    assert!(policy
        .evaluate(Cap::FsWrite, "C:/data/a.txt", "写")
        .is_allow());
    assert!(!policy
        .evaluate(Cap::FsWrite, "D:/other/a.txt", "写")
        .is_allow());
    assert!(policy
        .evaluate(Cap::NetOut, "api.example.com", "访问")
        .is_allow());
    assert!(!policy
        .evaluate(Cap::NetOut, "example.net", "访问")
        .is_allow());
}

#[test]
fn unknown_version_is_rejected() {
    let text = "[能力]\n能力版本 = 2\n能力模式 = 声明\n";
    assert!(from_ini_with_mode(text, CapMode::Legacy).is_err());
}

#[test]
fn exact_path_pattern_does_not_match_children() {
    let pattern = ResourcePattern::parse(Cap::FsRead, "=C:/data/a.txt");
    assert!(pattern.matches("C:/data/a.txt"));
    assert!(!pattern.matches("C:/data/a.txt.bak"));
}

#[test]
fn json_policy_accepts_layers() {
    let text = r#"{"能力模式":"声明","清单":{"允许文件读":["C:/data"]},"宿主":{"允许文件读":["C:/data/sub"]}}"#;
    let policy = from_json_with_mode(text, CapMode::Legacy).expect("JSON 应解析成功");
    assert!(policy.is_enforce());
    assert!(policy
        .evaluate(Cap::FsRead, "C:/data/sub/x", "读文件")
        .is_allow());
    assert!(!policy
        .evaluate(Cap::FsRead, "C:/data/x", "读文件")
        .is_allow());
}

#[test]
fn net_patterns_support_port_scheme_and_wildcards() {
    let exact = ResourcePattern::parse(Cap::NetOut, "https://api.example.com:8443");
    assert!(exact.matches("https://api.example.com:8443/x"));
    assert!(!exact.matches("http://api.example.com:8443/x"));
    assert!(!exact.matches("https://api.example.com:443/x"));
    assert!(!exact.matches("https://api.example.com/x"));

    let bare = ResourcePattern::parse(Cap::NetOut, "example.com");
    assert!(bare.matches("http://example.com:8080"));
    assert!(bare.matches("https://example.com:443/a"));
    assert!(!bare.matches("http://example.net:80"));

    let sub = ResourcePattern::parse(Cap::NetOut, "*.example.com:443");
    // 守卫传入的资源已归一化并补默认端口，端口维度按归一化后的值比较。
    assert!(sub.matches("https://api.example.com:443"));
    assert!(!sub.matches("https://api.example.com:8443"));

    let listen = ResourcePattern::parse(Cap::NetListen, "127.0.0.1:8080");
    assert!(listen.matches("tcp://127.0.0.1:8080"));
    assert!(!listen.matches("tcp://127.0.0.1:9090"));
    assert!(!listen.matches("tcp://0.0.0.0:8080"));

    let any = ResourcePattern::parse(Cap::NetListen, ":8080");
    assert!(any.matches("tcp://0.0.0.0:8080"));
    assert!(any.matches("tcp://192.168.1.2:8080"));
    assert!(!any.matches("tcp://192.168.1.2:8081"));

    // 网络入的协议前缀不参与匹配：写 ws:// 或 tcp:// 等价于只写 host:port。
    let ws = ResourcePattern::parse(Cap::NetListen, "ws://127.0.0.1:8080");
    assert!(ws.matches("tcp://127.0.0.1:8080"));
    assert!(!ws.matches("tcp://127.0.0.1:9090"));
}

#[test]
fn net_resource_carries_scheme_and_default_port() {
    assert_eq!(
        net_resource(Cap::NetOut, "访问", "https://api.example.com/x"),
        "https://api.example.com:443"
    );
    assert_eq!(
        net_resource(Cap::NetOut, "访问", "api.example.com/x"),
        "http://api.example.com:80"
    );
    assert_eq!(
        net_resource(Cap::NetOut, "访问", "http://api.example.com:81/x"),
        "http://api.example.com:81"
    );
    assert_eq!(
        net_resource(Cap::NetOut, "DNS解析", "api.example.com"),
        "api.example.com"
    );
    assert_eq!(
        net_resource(Cap::NetOut, "创建mysql", "db.local"),
        "mysql://db.local:3306"
    );
    assert_eq!(
        net_resource(Cap::NetListen, "创建服务器", "127.0.0.1:8080"),
        "tcp://127.0.0.1:8080"
    );
    assert_eq!(
        net_resource(Cap::NetListen, "创建服务器", "8080"),
        "tcp://:8080"
    );
}

#[test]
fn scope_snapshot_reproduces_child_stack() {
    let base = child_policies().len();
    let snapshot = {
        let _inner = enter_child(CapPolicy::enforce_empty());
        assert_eq!(child_policies().len(), base + 1);
        capture_scope()
    };
    assert_eq!(child_policies().len(), base);
    assert!(!snapshot.is_empty());
    {
        let _outer = snapshot.enter();
        assert_eq!(child_policies().len(), base + 1);
        assert!(check(Cap::FsWrite, "C:/tmp/x", "写").is_err());
        {
            let _extra = enter_child(CapPolicy::legacy());
            assert_eq!(child_policies().len(), base + 2);
        }
        assert_eq!(child_policies().len(), base + 1);
    }
    assert_eq!(child_policies().len(), base);
    assert!(ScopeSnapshot::default().is_empty());
}
