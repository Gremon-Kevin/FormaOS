use alloc::vec::Vec;
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use libos as os;

const PATH: &[u8] = b"/System/Cache/dynlinker.generation\0";
const CLOSURE_PATH: &[u8] = b"/System/Cache/dynlinker.closure\0";
const MAGIC: &[u8] = b"FORMAOS-GENERATION 1\n";
const MAX_BYTES: usize = 256 * 1024;
const TARGET: &[u8] = b"x86_64-forma";
const ABI: u32 = 1;
const PAGE_SIZE: u32 = 4096;

// Release builds are accepted only when signed by this embedded public key.
const TRUSTED_PUBLIC_KEY: [u8; 32] = [
    0x53, 0xa1, 0xa3, 0xb5, 0x6d, 0xaa, 0x35, 0x84, 0xf6, 0x06, 0x8d, 0x29, 0x19, 0x6f, 0x0f, 0x86, 0x17, 0x32, 0x91, 0x02, 0xcc, 0xa2, 0xe8, 0x91, 0xd2, 0xec, 0xa3, 0xfb, 0xc8, 0x52, 0x89, 0xbb,
];

#[derive(Clone, Copy)]
pub(crate) struct ImageIdentity {
    pub(crate) digest: [u8; 32],
}

pub(crate) struct Generation {
    pub(crate) id: [u8; 16],
    pub(crate) images: Vec<ImageIdentity>,
    pub(crate) shared_digest: Option<[u8; 32]>,
}

pub(crate) struct LaunchClosure {
    pub(crate) generation: [u8; 16],
    pub(crate) images: Vec<LaunchImage>,
}

pub(crate) struct LaunchImage {
    pub(crate) identity: ImageIdentity,
    pub(crate) path: Vec<u8>,
}

impl Generation {
    pub(crate) fn present() -> bool {
        let fd = os::open(PATH, os::O_RDONLY);
        if fd < 0 {
            return false;
        }
        let _ = os::close(fd as u32);
        true
    }

    pub(crate) fn load() -> Option<Self> {
        let bytes = read_file()?;
        parse_and_verify(&bytes)
    }

    /// Read only the generation ID line without ed25519 verification.
    /// Used on the launch-closure path: the closure itself is signed, and
    /// GENERATION matching keeps the pair consistent; libraries load by
    /// closure digests, so the full IMAGE list is not needed here.
    pub(crate) fn load_id() -> Option<[u8; 16]> {
        let bytes = read_file()?;
        let body_end = bytes.windows(4).position(|window| window == b"SIG=")?;
        let body = bytes.get(..body_end)?;
        if !body.starts_with(MAGIC) {
            return None;
        }
        for line in body.split(|byte| *byte == b'\n').skip(1) {
            if line.is_empty() {
                continue;
            }
            let separator = line.iter().position(|byte| *byte == b'=')?;
            let (key, value) = line.split_at(separator);
            if key == b"ID" {
                return decode_hex_fixed::<16>(value.get(1..)?);
            }
        }
        None
    }

    pub(crate) fn contains_all(&self, images: &[ImageIdentity]) -> bool {
        images.iter().all(|image| {
            self.images
                .iter()
                .any(|candidate| candidate.digest == image.digest)
        })
    }

    pub(crate) fn shared_digest(&self) -> Option<[u8; 32]> {
        self.shared_digest
    }

    pub(crate) fn contains_closure(&self, images: &[LaunchImage]) -> bool {
        images
            .iter()
            .all(|image| self.contains_all(&[image.identity]))
    }

    pub(crate) fn load_closure() -> Option<LaunchClosure> {
        let raw = read_path(CLOSURE_PATH)?;
        parse_closure(&raw)
    }
}

fn read_file() -> Option<Vec<u8>> {
    read_path(PATH)
}

fn read_path(path: &[u8]) -> Option<Vec<u8>> {
    let fd = os::open(path, os::O_RDONLY);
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

fn parse_and_verify(raw: &[u8]) -> Option<Generation> {
    let body_end = raw.windows(4).position(|window| window == b"SIG=")?;
    let body = raw.get(..body_end)?;
    if !body.starts_with(MAGIC) {
        return None;
    }
    let mut id = None;
    let mut target = None;
    let mut abi = None;
    let mut page_size = None;
    let mut images = Vec::new();
    let mut shared_digest = None;
    for line in body.split(|byte| *byte == b'\n').skip(1) {
        if line.is_empty() {
            continue;
        }
        let separator = line.iter().position(|byte| *byte == b'=')?;
        let (key, value) = line.split_at(separator);
        let value = value.get(1..)?;
        match key {
            b"ID" => id = decode_hex_fixed::<16>(value),
            b"TARGET" => target = Some(value),
            b"ABI" => abi = parse_u32(value),
            b"PAGESIZE" => page_size = parse_u32(value),
            b"IMAGE" => images.push(ImageIdentity {
                digest: decode_hex_fixed::<32>(value)?,
            }),
            b"SHARED" => shared_digest = decode_hex_fixed::<32>(value),
            _ => return None,
        }
    }
    if target? != TARGET || abi? != ABI || page_size? != PAGE_SIZE || images.is_empty() {
        return None;
    }
    let signature =
        decode_hex_fixed::<64>(raw.get(body_end + 4..)?.split(|b| *b == b'\n').next()?)?;
    let key = VerifyingKey::from_bytes(&TRUSTED_PUBLIC_KEY).ok()?;
    key.verify(body, &Signature::from_bytes(&signature)).ok()?;
    Some(Generation {
        id: id?,
        images,
        shared_digest,
    })
}

fn parse_closure(raw: &[u8]) -> Option<LaunchClosure> {
    const CLOSURE_MAGIC: &[u8] = b"FORMAOS-CLOSURE 1\n";
    let body_end = raw.windows(4).position(|window| window == b"SIG=")?;
    let body = raw.get(..body_end)?;
    if !body.starts_with(CLOSURE_MAGIC) {
        return None;
    }
    let mut generation = None;
    let mut images = Vec::new();
    for line in body.split(|byte| *byte == b'\n').skip(1) {
        if line.is_empty() {
            continue;
        }
        let separator = line.iter().position(|byte| *byte == b'=')?;
        let (key, value) = line.split_at(separator);
        let value = value.get(1..)?;
        match key {
            b"GENERATION" => generation = decode_hex_fixed::<16>(value),
            b"IMAGE" => {
                let mut fields = value.split(|byte| *byte == b' ');
                let digest = decode_hex_fixed::<32>(fields.next()?)?;
                let path = fields.next()?.to_vec();
                if fields.next().is_some() || !path.starts_with(b"/System/lib/") {
                    return None;
                }
                if images.iter().any(|image: &LaunchImage| image.path == path) {
                    return None;
                }
                images.push(LaunchImage {
                    identity: ImageIdentity { digest },
                    path,
                });
            }
            _ => return None,
        }
    }
    let signature =
        decode_hex_fixed::<64>(raw.get(body_end + 4..)?.split(|b| *b == b'\n').next()?)?;
    let key = VerifyingKey::from_bytes(&TRUSTED_PUBLIC_KEY).ok()?;
    key.verify(body, &Signature::from_bytes(&signature)).ok()?;
    Some(LaunchClosure {
        generation: generation?,
        images,
    })
}

fn parse_u32(value: &[u8]) -> Option<u32> {
    core::str::from_utf8(value).ok()?.parse().ok()
}

fn decode_hex_fixed<const N: usize>(value: &[u8]) -> Option<[u8; N]> {
    if value.len() != N * 2 {
        return None;
    }
    let mut output = [0u8; N];
    for (index, byte) in output.iter_mut().enumerate() {
        *byte = (hex(value[index * 2])? << 4) | hex(value[index * 2 + 1])?;
    }
    Some(output)
}

fn hex(value: u8) -> Option<u8> {
    match value {
        b'0'..=b'9' => Some(value - b'0'),
        b'a'..=b'f' => Some(value - b'a' + 10),
        b'A'..=b'F' => Some(value - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{decode_hex_fixed, parse_u32};

    #[test]
    fn parses_bounded_metadata() {
        assert_eq!(parse_u32(b"4096"), Some(4096));
        assert_eq!(decode_hex_fixed::<2>(b"aB01"), Some([0xab, 1]));
        assert!(decode_hex_fixed::<2>(b"abc").is_none());
    }
}
