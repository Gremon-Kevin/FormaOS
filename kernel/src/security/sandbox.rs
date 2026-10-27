//! Sandbox policies and capability tokens.
//!
//! A sandbox is a monotonic set of restrictions.  Creating a token does not
//! restrict anything; `sandbox_enter` copies the token policy into the calling
//! process, and later calls can only tighten it.  Policies survive `fork` and
//! `exec` so a service cannot escape by re-executing itself.

use crate::sync::SpinLock;
use alloc::vec::Vec;
use abi::security as sb;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct SandboxPolicy {
    pub flags: u32,
    /// 0 = no explicit limit (the kernel's global FD_LIMIT still applies).
    pub max_fds: u32,
    /// True once a policy has been applied to a process.
    pub applied: bool,
}

impl SandboxPolicy {
    pub const fn none() -> Self {
        Self { flags: 0, max_fds: 0, applied: false }
    }

    /// Validate/clean a user-supplied policy.  Unknown flag bits are rejected
    /// rather than silently ignored so a typo cannot weaken a sandbox.
    pub fn sanitize(flags: u32, max_fds: u32) -> Option<Self> {
        if flags & !sb::SB_ALL != 0 {
            return None;
        }
        if max_fds > 65536 {
            return None;
        }
        Some(Self { flags, max_fds, applied: true })
    }

    /// Tighten `self` with `other`.  This is the only mutation allowed after a
    /// policy is installed: restrictions can be added, never removed.
    pub fn tighten(&mut self, other: &Self) {
        self.flags |= other.flags;
        if other.max_fds != 0 {
            self.max_fds = if self.max_fds == 0 {
                other.max_fds
            } else {
                self.max_fds.min(other.max_fds)
            };
        }
        self.applied |= other.applied;
    }

    pub fn has(&self, flag: u32) -> bool {
        self.flags & flag != 0
    }
}

#[derive(Clone, Copy)]
struct Token {
    policy: SandboxPolicy,
    refs: u32,
}

static TOKENS: SpinLock<Vec<Option<Token>>> = SpinLock::new(Vec::new());

/// Allocate a policy token.  Returns None only on table exhaustion/OOM.
pub fn create(policy: SandboxPolicy) -> Option<u32> {
    let mut table = TOKENS.lock();
    for (i, slot) in table.iter_mut().enumerate() {
        if slot.is_none() {
            *slot = Some(Token { policy, refs: 1 });
            return Some(i as u32);
        }
    }
    if table.try_reserve(1).is_err() {
        return None;
    }
    table.push(Some(Token { policy, refs: 1 }));
    Some((table.len() - 1) as u32)
}

pub fn addref(id: u32) {
    let mut table = TOKENS.lock();
    if let Some(Some(t)) = table.get_mut(id as usize) {
        t.refs = t.refs.saturating_add(1);
    }
}

pub fn close(id: u32) {
    let mut table = TOKENS.lock();
    if let Some(slot) = table.get_mut(id as usize) {
        if let Some(t) = slot.as_mut() {
            t.refs = t.refs.saturating_sub(1);
            if t.refs == 0 {
                *slot = None;
            }
        }
    }
}

pub fn get(id: u32) -> Option<SandboxPolicy> {
    let table = TOKENS.lock();
    table.get(id as usize).and_then(|s| s.as_ref()).map(|t| t.policy)
}

/// Tighten an existing token policy.  Returns false when the token is gone.
pub fn tighten(id: u32, flags: u32, max_fds: u32) -> Option<SandboxPolicy> {
    let patch = SandboxPolicy::sanitize(flags, max_fds)?;
    let mut table = TOKENS.lock();
    let slot = table.get_mut(id as usize)?.as_mut()?;
    slot.policy.tighten(&patch);
    Some(slot.policy)
}
