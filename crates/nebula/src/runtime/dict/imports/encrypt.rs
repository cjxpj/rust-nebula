use super::*;

pub(super) static DICT_KEY: LazyLock<Mutex<Vec<u8>>> = LazyLock::new(|| Mutex::new(Vec::new()));

/// 设置词库解密密钥。
pub fn set_dic_key(key: &[u8]) {
    *DICT_KEY.lock().unwrap() = key.to_vec();
}

/// 读取当前词库解密密钥。
pub fn dic_key() -> Vec<u8> {
    DICT_KEY.lock().unwrap().clone()
}

pub(super) type Aes192Gcm = aes_gcm::AesGcm<aes::Aes192, U12>;

/// AES-GCM 解密：base64(nonce||ciphertext||tag)。
pub fn decrypt_dic(text: &str, key: &[u8]) -> Result<String> {
    let data =
        crate::base::util::base64_decode(text).ok_or_else(|| EngineError::new("密文 base64 解码失败"))?;
    if data.len() < 12 {
        return Err(EngineError::new("ciphertext too short"));
    }
    let (nonce, body) = data.split_at(12);
    let n = aes_gcm::Nonce::<U12>::from_slice(nonce);
    let pt = decrypt_aes_gcm(key, n, body)?;
    Ok(String::from_utf8_lossy(&pt).into_owned())
}

pub(super) fn decrypt_aes_gcm(key: &[u8], nonce: &aes_gcm::Nonce<U12>, body: &[u8]) -> Result<Vec<u8>> {
    let out = match key.len() {
        16 => Aes128Gcm::new_from_slice(key)
            .map_err(|_| EngineError::new("AES密钥长度错误"))?
            .decrypt(nonce, body),
        24 => Aes192Gcm::new_from_slice(key)
            .map_err(|_| EngineError::new("AES密钥长度错误"))?
            .decrypt(nonce, body),
        32 => Aes256Gcm::new_from_slice(key)
            .map_err(|_| EngineError::new("AES密钥长度错误"))?
            .decrypt(nonce, body),
        n => {
            return Err(EngineError::new(format!(
                "AES密钥长度必须为16/24/32字节，实际{}",
                n
            )))
        }
    };
    out.map_err(|e| EngineError::new(format!("GCM 解密失败：{}", e)))
}

/// AES-GCM 加密：输出 base64(nonce||ciphertext||tag)。
pub fn encrypt_dic(plaintext: &str, key: &[u8]) -> Result<String> {
    let mut nonce = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut nonce);
    let n = aes_gcm::Nonce::<U12>::from_slice(&nonce);
    let ct = match key.len() {
        16 => Aes128Gcm::new_from_slice(key)
            .map_err(|_| EngineError::new("AES密钥长度错误"))?
            .encrypt(n, plaintext.as_bytes()),
        24 => Aes192Gcm::new_from_slice(key)
            .map_err(|_| EngineError::new("AES密钥长度错误"))?
            .encrypt(n, plaintext.as_bytes()),
        32 => Aes256Gcm::new_from_slice(key)
            .map_err(|_| EngineError::new("AES密钥长度错误"))?
            .encrypt(n, plaintext.as_bytes()),
        n => {
            return Err(EngineError::new(format!(
                "AES密钥长度必须为16/24/32字节，实际{}",
                n
            )))
        }
    }
    .map_err(|e| EngineError::new(format!("GCM 加密失败：{}", e)))?;
    let mut out = Vec::with_capacity(12 + ct.len());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    Ok(crate::base::util::base64_encode(&out))
}
