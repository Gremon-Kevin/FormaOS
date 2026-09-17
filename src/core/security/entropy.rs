//! Kernel random stream for ASLR and process startup data.

use crate::sync::SpinLock;
use chacha20::cipher::{KeyIvInit, StreamCipher};
use chacha20::ChaCha20;

struct EntropyState {
    cipher: ChaCha20,
    strong: bool,
}

static ENTROPY: SpinLock<Option<EntropyState>> = SpinLock::new(None);

pub fn init(seed: [u8; 32], strong: bool) {
    let nonce = [0u8; 12];
    *ENTROPY.lock() = Some(EntropyState {
        cipher: ChaCha20::new((&seed).into(), (&nonce).into()),
        strong,
    });
}

pub fn is_strong() -> bool {
    ENTROPY.lock().as_ref().map_or(false, |state| state.strong)
}

pub fn fill(bytes: &mut [u8]) -> bool {
    let mut guard = ENTROPY.lock();
    let Some(state) = guard.as_mut() else {
        return false;
    };
    state.cipher.apply_keystream(bytes);
    true
}

pub fn next_u64() -> Option<u64> {
    let mut bytes = [0u8; 8];
    fill(&mut bytes).then(|| u64::from_le_bytes(bytes))
}
