//! 「面向字节」的编解码与 NoPadding AES-CBC 内置函数测试。
//!
//! 这组函数是为「纯词库实现机器人插件」补的：飞书事件解密需要
//! `sha256(密钥) → 32字节原始密钥`、`base64 → 密文字节`、`NoPadding AES-CBC 原始解密`；
//! QQ 官方回调需要 `十六进制 → 字节`（ed25519 公私钥/签名）。

use nebula_engine::runner::NebulaDic;

/// 执行词库的一个触发词，返回输出。
fn run(src: &str, trigger: &str) -> String {
    nebula_engine::init();
    let dic = NebulaDic::from_text("t.n", src);
    nebula_engine::dic_run(&dic, trigger)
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
    // 取 sha256 前 16 字节 → base64（二进制安全）→ 解回 16 字节。
    let src = "\n事件\n明:$sha256 nebula$\n前:$字节截取 %明% 0 16$\n四:$B64编码字节 %前%$\n回:$B64解码 %四%$\n六:$编码 十六进制 %回%$\n%六%\n";
    assert_eq!(
        run(src, "事件").trim().len(),
        32,
        "16 字节应为 32 位十六进制"
    );
}

#[test]
fn no_padding_cbc_roundtrip() {
    // 32 字节密钥 = sha256(密钥)；16 字节 IV = 取 sha256 前 16 字节；明文恰为 16 字节 → 无需填充。
    let src = "\n事件\n秘:test-secret\n匙:$sha256 %秘%$\niv:$字节截取 %匙% 0 16$\n明:0123456789abcdef\n密:$AES_CBC加密原始 %匙% %iv% %明%$\n回:$AES_CBC解密原始 %匙% %iv% %密%$\n文:$字节转文本 %回%$\n%文%\n";
    assert_eq!(run(src, "事件").trim(), "0123456789abcdef");
}

#[test]
fn sha1_and_hmac_sha256_are_bytes() {
    // 摘要是原始字节 → `编码 十六进制` 后按长度校验（sha1=20B/40位，HMAC-SHA256=32B/64位）。
    let src = "\n事件\n一:$sha1 abc$\n一:$编码 十六进制 %一%$\n二:$HMAC_SHA256 key msg$\n二:$编码 十六进制 %二%$\n%一%|%二%\n";
    let out = run(src, "事件");
    let (a, b) = out.trim().split_once('|').expect("应含分隔符");
    assert_eq!(a.len(), 40, "sha1 应为 40 位十六进制：{a}");
    assert_eq!(b.len(), 64, "HMAC-SHA256 应为 64 位十六进制：{b}");
}
