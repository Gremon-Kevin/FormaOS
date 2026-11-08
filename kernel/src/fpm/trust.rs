// kernel/src/fpm/trust.rs — 内核信任根读取与 Ed25519 验签原语（只读）
//
// 内核 no_std 且无通用 JSON 库；trust.json 由构建期/受控接口严格控制，这里只做
// 针对该结构的最小提取（与 dynlinker trustroot 同模式）：逐个 `{...}` 对象
// （TrustKey 内部无嵌套花括号），定位 role=package 的条目并解码 32 字节公钥。
// 随后提供标准 Ed25519 验签函数，供 prepare 在写锁临界区内调用。
use crate::fs_driver::FsBackend;
use alloc::vec::Vec;

const TRUST_PATH: &str = "/Config/fpm/trust/trust.json";
const MAX_TRUST_BYTES: usize = 8192;

/// 读取整个文件到 Vec（FsBackend 路径）。stat 失败/超限返回 None。
fn read_full(path: &str) -> Option<Vec<u8>> {
    let backend = FsBackend::for_path(path);
    let st = backend.stat(path).ok()?;
    if st.is_dir || st.size == 0 || st.size as usize > MAX_TRUST_BYTES {
        return None;
    }
    let size = st.size as usize;
    let mut buf = Vec::new();
    buf.resize(size, 0u8);
    let mut off = 0usize;
    while off < size {
        match backend.read_at(path, off as u64, &mut buf[off..]) {
            Ok(0) => break,
            Ok(n) => off += n,
            Err(_) => return None,
        }
    }
    buf.truncate(off);
    Some(buf)
}

/// 提取 role=package 的公钥（prepare 验签用）。
pub fn package_public_key() -> Option<[u8; 32]> {
    let bytes = read_full(TRUST_PATH)?;
    parse_role_public_key(&bytes, b"package")
}

/// 纯解析：提取指定 role 的 32 字节公钥（便于宿主侧理解/复用）。
fn parse_role_public_key(raw: &[u8], role: &[u8]) -> Option<[u8; 32]> {
    let mut cursor = 0;
    while let Some(rel) = raw[cursor..].iter().position(|b| *b == b'{') {
        let open = cursor + rel;
        let close = raw[open + 1..].iter().position(|b| *b == b'}')? + open + 1;
        let span = &raw[open + 1..close];
        if string_field(span, b"role") == Some(role) {
            let hex_value = string_field(span, b"public_key")?;
            return decode_hex_32(hex_value);
        }
        cursor = close + 1;
    }
    None
}

fn string_field<'a>(span: &'a [u8], name: &[u8]) -> Option<&'a [u8]> {
    let mut pattern = Vec::with_capacity(name.len() + 2);
    pattern.push(b'"');
    pattern.extend_from_slice(name);
    pattern.push(b'"');
    let at = span.windows(pattern.len()).position(|w| w == pattern)?;
    let rest = &span[at + pattern.len()..];
    let after_colon = skip_ws(rest).strip_prefix(b":")?;
    let v = skip_ws(after_colon);
    let v = v.strip_prefix(b"\"")?;
    let end = v.iter().position(|b| *b == b'"')?;
    Some(&v[..end])
}

fn skip_ws(bytes: &[u8]) -> &[u8] {
    bytes
        .iter()
        .position(|b| !matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
        .map_or(&[][..], |at| &bytes[at..])
}

fn decode_hex_32(value: &[u8]) -> Option<[u8; 32]> {
    if value.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, b) in out.iter_mut().enumerate() {
        *b = (hex_digit(value[i * 2])? << 4) | hex_digit(value[i * 2 + 1])?;
    }
    Some(out)
}

fn hex_digit(v: u8) -> Option<u8> {
    match v {
        b'0'..=b'9' => Some(v - b'0'),
        b'a'..=b'f' => Some(v - b'a' + 10),
        b'A'..=b'F' => Some(v - b'A' + 10),
        _ => None,
    }
}

/// 密码学/输入错误（统一精简，不向调用方暴露内部细节）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerifyError {
    NoKey,
    BadKey,
    BadSignature,
}

/// Ed25519 验签：用 package 信任根公钥校验 message 上的 64 字节签名。
pub fn verify_package_signature(message: &[u8], signature: &[u8]) -> Result<(), VerifyError> {
    let pubkey = package_public_key().ok_or(VerifyError::NoKey)?;
    verify_with_key(&pubkey, message, signature)
}

/// 用指定公钥验签（便于测试与 install_system 复用）。
pub fn verify_with_key(
    pubkey: &[u8; 32],
    message: &[u8],
    signature: &[u8],
) -> Result<(), VerifyError> {
    use ed25519_dalek::{Verifier, VerifyingKey};
    if signature.len() != 64 {
        return Err(VerifyError::BadSignature);
    }
    let vk = VerifyingKey::from_bytes(pubkey).map_err(|_| VerifyError::BadKey)?;
    let sig = ed25519_dalek::Signature::from_slice(signature).map_err(|_| VerifyError::BadSignature)?;
    vk.verify(message, &sig).map_err(|_| VerifyError::BadSignature)
}
