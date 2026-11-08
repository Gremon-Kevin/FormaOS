// fpm 信任根消费（只读）。
//
// dynlinker 不再内嵌硬编码 ed25519 公钥；启动时从 fpm 的
// /Config/fpm/trust/trust.json 读取 role=runtime 的公钥，用于验签
// generation/closure。本 crate 是 no_std 且无 JSON 库，而该文件格式由
// 构建期严格控制，这里只实现针对该结构的最小提取（不做通用 JSON 容错）：
// 逐个 `{...}` 对象（TrustKey 内部无嵌套花括号），定位同时满足
// "role":"runtime" 的条目，解码其 public_key 的 64 个 hex。
use alloc::vec::Vec;
use crate::os;

const TRUST_PATH: &[u8] = b"/Config/fpm/trust/trust.json\0";
const MAX_BYTES: usize = 4096;

/// 启动入口：读取并解析 fpm trust store，返回 runtime 签名公钥。
/// 文件缺失、损坏或无 runtime 条目时返回 None（调用方据此走 untrusted 回退）。
pub(crate) fn runtime_public_key() -> Option<[u8; 32]> {
    let bytes = read_trust()?;
    parse_runtime_public_key(&bytes)
}

fn read_trust() -> Option<Vec<u8>> {
    let fd = os::open(TRUST_PATH, os::O_RDONLY);
    if fd < 0 {
        return None;
    }
    let mut stat = os::FileStat::default();
    if os::fstat(fd as u32, &mut stat) < 0 || stat.size > MAX_BYTES as u64 {
        let _ = os::close(fd as u32);
        return None;
    }
    let size = usize::try_from(stat.size).ok()?;
    let mut bytes = Vec::new();
    if bytes.try_reserve_exact(size).is_err() {
        let _ = os::close(fd as u32);
        return None;
    }
    bytes.resize(size, 0);
    let mut offset = 0;
    while offset < size {
        let count = os::read(fd as u32, &mut bytes[offset..]);
        if count <= 0 {
            let _ = os::close(fd as u32);
            return None;
        }
        offset += usize::try_from(count).ok()?;
    }
    let _ = os::close(fd as u32);
    Some(bytes)
}

/// 纯解析逻辑（便于宿主单测）：提取 role=runtime 的 public_key。
pub(crate) fn parse_runtime_public_key(raw: &[u8]) -> Option<[u8; 32]> {
    let mut cursor = 0;
    while let Some(open) = raw[cursor..].iter().position(|b| *b == b'{') {
        let open = cursor + open;
        let close = raw[open + 1..].iter().position(|b| *b == b'}')? + open + 1;
        let span = &raw[open + 1..close];
        if string_field(span, b"role") == Some(b"runtime".as_slice()) {
            let hex_value = string_field(span, b"public_key")?;
            return decode_hex_32(hex_value);
        }
        cursor = close + 1;
    }
    None
}

/// 在对象片段内提取 `"name"` 的字符串值；跳过冒号前后空白。
fn string_field<'a>(span: &'a [u8], name: &[u8]) -> Option<&'a [u8]> {
    let pattern = quote(name);
    let key_at = span.windows(pattern.len()).position(|w| w == pattern)?;
    let rest = &span[key_at + pattern.len()..];
    let after_colon = skip_ws(rest).strip_prefix(b":")?;
    let mut value_rest = skip_ws(after_colon);
    value_rest = value_rest.strip_prefix(b"\"")?;
    let end = value_rest.iter().position(|b| *b == b'"')?;
    Some(&value_rest[..end])
}

fn quote(name: &[u8]) -> Vec<u8> {
    let mut pattern = Vec::with_capacity(name.len() + 2);
    pattern.push(b'"');
    pattern.extend_from_slice(name);
    pattern.push(b'"');
    pattern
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
    let mut output = [0u8; 32];
    for (index, byte) in output.iter_mut().enumerate() {
        *byte = (hex_digit(value[index * 2])? << 4) | hex_digit(value[index * 2 + 1])?;
    }
    Some(output)
}

fn hex_digit(value: u8) -> Option<u8> {
    match value {
        b'0'..=b'9' => Some(value - b'0'),
        b'a'..=b'f' => Some(value - b'a' + 10),
        b'A'..=b'F' => Some(value - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::parse_runtime_public_key;

    const SAMPLE: &[u8] = b"{\n  \"root\": null,\n  \"keys\": [\n    {\n      \"key_id\": \"forma-package\",\n      \"public_key\": \"abababababababababababababababababababababababababababababababab\",\n      \"epoch\": 1,\n      \"role\": \"package\"\n    },\n    {\n      \"key_id\": \"forma-runtime\",\n      \"public_key\": \"912fdabfc102bf46e6ea3f631fe977e520efd11fb6d75895fb152cf1c8398da1\",\n      \"epoch\": 1,\n      \"role\": \"runtime\"\n    }\n  ],\n  \"revoked\": []\n}\n";

    #[test]
    fn extracts_runtime_key_among_others() {
        let key = parse_runtime_public_key(SAMPLE).expect("runtime key");
        assert_eq!(key[0], 0x91);
        assert_eq!(key[31], 0xa1);
        assert_eq!(key.len(), 32);
    }

    #[test]
    fn compact_json_also_parses() {
        let compact = b"{\"keys\":[{\"public_key\":\"912fdabfc102bf46e6ea3f631fe977e520efd11fb6d75895fb152cf1c8398da1\",\"role\":\"runtime\"}]}";
        assert!(parse_runtime_public_key(compact).is_some());
    }

    #[test]
    fn missing_runtime_role_fails() {
        let package_only = b"{\"keys\":[{\"public_key\":\"abababababababababababababababababababababababababababababababab\",\"role\":\"package\"}]}";
        assert!(parse_runtime_public_key(package_only).is_none());
    }

    #[test]
    fn invalid_hex_fails() {
        let bad = b"{\"keys\":[{\"public_key\":\"zz2fdabfc102bf46e6ea3f631fe977e520efd11fb6d75895fb152cf1c8398da1\",\"role\":\"runtime\"}]}";
        assert!(parse_runtime_public_key(bad).is_none());
        let short = b"{\"keys\":[{\"public_key\":\"912f\",\"role\":\"runtime\"}]}";
        assert!(parse_runtime_public_key(short).is_none());
    }

    #[test]
    fn empty_input_fails() {
        assert!(parse_runtime_public_key(b"").is_none());
    }
}
