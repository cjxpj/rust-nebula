use nebula::runner::NebulaDic;

/// 执行词库的一个触发词，返回输出。
fn run(src: &str, trigger: &str) -> String {
    nebula::init();
    let dic = NebulaDic::from_text("t.n", src);
    nebula::dic_run(&dic, trigger)
}

#[test]
fn hex_and_byte_roundtrip() {
    let src = "\n事件\n明:0123456789abcdef\n六:$编码 十六进制 %明%$\n回:$十六进制解码字节 %六%$\n文:$字节转文本 %回%$\n%六%|%文%\n";
    assert_eq!(
        run(src, "事件").trim(),
        "30313233343536373839616263646566|0123456789abcdef"
    );
}

#[test]
fn byte_slice_and_b64_bytes() {
    let src = "\n事件\n明:$sha256 nebula$\n前:$字节截取 %明% 0 16$\n四:$B64编码字节 %前%$\n回:$B64解码 %四%$\n六:$编码 十六进制 %回%$\n%六%\n";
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

#[test]
fn sha1_and_hmac_sha256_are_bytes() {
    let src = "\n事件\n一:$sha1 abc$\n一:$编码 十六进制 %一%$\n二:$HMAC_SHA256 key msg$\n二:$编码 十六进制 %二%$\n%一%|%二%\n";
    let out = run(src, "事件");
    let (a, b) = out.trim().split_once('|').expect("应含分隔符");
    assert_eq!(a.len(), 40, "sha1 应为 40 位十六进制：{a}");
    assert_eq!(b.len(), 64, "HMAC-SHA256 应为 64 位十六进制：{b}");
}
