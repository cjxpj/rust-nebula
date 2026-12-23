use nebula::runtime::dict::runner::NebulaDic;

/// 执行词库的一个触发词，返回输出。
fn run(src: &str, trigger: &str) -> String {
    nebula::init();
    let dic = NebulaDic::from_text("t.n", src);
    nebula::dic_run(&dic, trigger)
}

#[test]
fn hex_and_byte_roundtrip() {
    let src = "\n事件\n明:0123456789abcdef\n六:$编码 十六进制 %明%$\n回:$解码 十六进制 %六%$\n文:$字节转文本 %回%$\n%六%|%文%\n";
    assert_eq!(
        run(src, "事件").trim(),
        "30313233343536373839616263646566|0123456789abcdef"
    );
}

#[test]
fn byte_slice_and_b64_bytes() {
    let src = "\n事件\n明:$sha256 nebula$\n前:$字节截取 %明% 0 16$\n四:$B64编码 %前%$\n回:$B64解码 %四%$\n六:$编码 十六进制 %回%$\n%六%\n";
    assert_eq!(
        run(src, "事件").trim().len(),
        32,
        "16 字节应为 32 位十六进制"
    );
}

#[test]
fn no_padding_cbc_roundtrip() {
    let src = "\n事件\n秘:test-secret\n匙:$sha256 %秘%$\niv:$字节截取 %匙% 0 16$\n明:0123456789abcdef\n密:$AES_CBC加密原始 %匙% %iv% %明%$\n回:$AES_CBC解密原始 %匙% %iv% %密%$\n文:$字节转文本 %回%$\n%文%\n";
    assert_eq!(run(src, "事件").trim(), "0123456789abcdef");
}

#[test]
fn chacha20_poly1305_roundtrip() {
    let src = "\n事件\n匙:$sha256 nebula$\n密:$ChaCha20_Poly1305加密 %匙% 机密数据$\n回:$ChaCha20_Poly1305解密 %匙% %密%$\n%回%\n";
    assert_eq!(run(src, "事件").trim(), "机密数据");
}

#[test]
fn random_bytes_and_integer() {
    let hex = run(
        "\n事件\nb:$随机字节 16$\nh:$编码 十六进制 %b%$\n%h%\n",
        "事件",
    );
    let hex = hex.trim();
    assert_eq!(hex.len(), 32, "16 字节应为 32 位十六进制：{hex}");
    assert!(hex.chars().all(|c| c.is_ascii_hexdigit()), "{hex}");

    let n = run("\n事件\n$随机整数 1 10$\n", "事件")
        .trim()
        .parse::<i64>()
        .expect("随机整数应输出整数");
    assert!((1..=10).contains(&n), "随机整数越界：{n}");
}

/// 严格 RFC 3986 编码：仅保留 A-Za-z0-9-_.~，其余按 UTF-8 大写 %XX。
#[test]
fn url_strict_encode_matches_rfc3986_vectors() {
    let src = "\n事件\n甲:$URL规范编码 \"a b+c:d/e?f=g&h~i-_.\"$\n乙:$URL规范编码 中文$\n丙:$URL规范编码 \"!*'()\"$\n%甲%|%乙%|%丙%\n";
    let out = run(src, "事件");
    let parts: Vec<&str> = out.trim().split('|').collect();
    assert_eq!(
        parts[0], "a%20b%2Bc%3Ad%2Fe%3Ff%3Dg%26h~i-_.",
        "保留字符与保留字必须按 RFC 3986 编码"
    );
    assert_eq!(parts[1], "%E4%B8%AD%E6%96%87", "中文按 UTF-8 字节编码");
    assert_eq!(parts[2], "%21%2A%27%28%29", "非保留字之外的标点全部编码");
}

#[test]
fn hmac_sha1_matches_rfc2202_vector() {
    let src = "\n事件\n甲:$HMAC_SHA1 key \"The quick brown fox jumps over the lazy dog\"$\n乙:$编码 十六进制 %甲%$\n丙:$字节长度 %甲%$\n%乙%|%丙%\n";
    let out = run(src, "事件");
    let (hex, len) = out.trim().split_once('|').expect("应含分隔符");
    assert_eq!(
        hex, "de7c9b85b8b78aa6bc8a7a36f70a90701c9db4d9",
        "HMAC-SHA1 应符合 RFC 2202 向量"
    );
    assert_eq!(len, "20", "HMAC-SHA1 原始值应为 20 字节（字节返回类型）");
}

#[test]
fn sha1_and_hmac_sha256_are_bytes() {
    let src = "\n事件\n一:$sha1 abc$\n一:$编码 十六进制 %一%$\n二:$HMAC_SHA256 key msg$\n二:$编码 十六进制 %二%$\n%一%|%二%\n";
    let out = run(src, "事件");
    let (a, b) = out.trim().split_once('|').expect("应含分隔符");
    assert_eq!(a.len(), 40, "sha1 应为 40 位十六进制：{a}");
    assert_eq!(b.len(), 64, "HMAC-SHA256 应为 64 位十六进制：{b}");
}

#[test]
fn sha512_matches_known_vectors() {
    let src = "\n事件\n甲:$SHA512 abc$\n乙:$sha512 abc$\n乙:$编码 十六进制 %乙%$\n丙:$HMAC_SHA512 key \"The quick brown fox jumps over the lazy dog\"$\n丙:$编码 十六进制 %丙%$\n%甲%|%乙%|%丙%\n";
    let out = run(src, "事件");
    let parts: Vec<&str> = out.trim().split('|').collect();
    assert_eq!(parts.len(), 3, "{out}");
    assert_eq!(
        parts[0], "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f",
        "SHA512 十六进制"
    );
    assert_eq!(parts[0], parts[1], "$sha512 与 $SHA512 应一致");
    assert_eq!(
        parts[2], "b42af09057bac1e2d41708e48a902e09b5ff7f12ab428a4fe86653c73dd248fb82f948a549f7b791a5b41915ee4d1ec3935357e4e2317250d0372afa2ebeeb3a",
        "HMAC-SHA512 十六进制"
    );
}
