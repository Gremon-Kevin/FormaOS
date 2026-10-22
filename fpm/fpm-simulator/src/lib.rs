use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum Slot { A, B }

impl Slot { pub fn other(self) -> Self { match self { Self::A => Self::B, Self::B => Self::A } } }

#[derive(Debug, Serialize, Deserialize)]
pub struct BootState { pub active: Slot, pub pending: Option<Slot>, pub previous: Slot, pub attempts: u8, pub max_attempts: u8 }

impl BootState {
    pub fn new(active: Slot) -> Self { Self { active, pending: None, previous: active.other(), attempts: 0, max_attempts: 3 } }
    pub fn stage_upgrade(&mut self) -> Slot { let next = self.active.other(); self.previous = self.active; self.pending = Some(next); self.attempts = 0; next }
    pub fn boot_attempt(&mut self) -> Slot { if let Some(slot) = self.pending { self.attempts = self.attempts.saturating_add(1); if self.attempts >= self.max_attempts { self.pending = None; self.active = self.previous; } else { return slot; } } self.active }
    pub fn mark_boot_success(&mut self) { if let Some(slot) = self.pending.take() { self.previous = self.active; self.active = slot; self.attempts = 0; } }
    pub fn rollback(&mut self) { self.pending = None; let old = self.active; self.active = self.previous; self.previous = old; self.attempts = 0; }
}

#[derive(Debug, Default)]
pub struct CowStore { active: BTreeMap<String, Vec<u8>>, snapshot: Option<BTreeMap<String, Vec<u8>>>, rollback: Option<BTreeMap<String, Vec<u8>>> }

impl CowStore {
    pub fn begin_snapshot(&mut self) -> Result<(), &'static str> { if self.snapshot.is_some() { return Err("upgrade snapshot already active"); } self.snapshot = Some(self.active.clone()); Ok(()) }
    pub fn write(&mut self, path: impl Into<String>, bytes: Vec<u8>) -> Result<(), &'static str> { let snapshot = self.snapshot.as_mut().ok_or("no active upgrade snapshot")?; snapshot.insert(path.into(), bytes); Ok(()) }
    pub fn read(&self, path: &str) -> Option<&[u8]> { self.snapshot.as_ref().and_then(|snapshot| snapshot.get(path)).or_else(|| self.active.get(path)).map(Vec::as_slice) }
    pub fn commit_snapshot(&mut self) -> Result<(), &'static str> { let next = self.snapshot.take().ok_or("no active upgrade snapshot")?; self.rollback = Some(std::mem::replace(&mut self.active, next)); Ok(()) }
    pub fn rollback_committed(&mut self) -> Result<(), &'static str> { self.active = self.rollback.take().ok_or("no committed snapshot to roll back")?; Ok(()) }
    pub fn finalize_commit(&mut self) { self.rollback = None; }
    pub fn discard_snapshot(&mut self) { self.snapshot = None; }
    pub fn snapshot_active(&self) -> bool { self.snapshot.is_some() }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpgradePhase { Idle, Prepared, PendingReboot, Applied, RolledBack }

pub struct SystemUpgrade { pub boot: BootState, pub store: CowStore, pub phase: UpgradePhase, pub update_id: Option<String> }

impl SystemUpgrade {
    pub fn new(active: Slot) -> Self { Self { boot: BootState::new(active), store: CowStore::default(), phase: UpgradePhase::Idle, update_id: None } }
    pub fn prepare(&mut self, update_id: String) -> Result<(), &'static str> { if self.phase != UpgradePhase::Idle { return Err("upgrade already in progress"); } self.store.begin_snapshot()?; self.update_id = Some(update_id); self.phase = UpgradePhase::Prepared; Ok(()) }
    pub fn commit(&mut self) -> Result<Slot, &'static str> { if self.phase != UpgradePhase::Prepared { return Err("upgrade is not prepared"); } self.store.commit_snapshot()?; let slot = self.boot.stage_upgrade(); self.phase = UpgradePhase::PendingReboot; Ok(slot) }
    pub fn abort(&mut self) { self.store.discard_snapshot(); self.update_id = None; self.phase = UpgradePhase::RolledBack; }
    pub fn boot_attempt(&mut self) -> Slot { let slot = self.boot.boot_attempt(); if self.phase == UpgradePhase::PendingReboot && self.boot.pending.is_none() && slot == self.boot.previous { let _ = self.store.rollback_committed(); self.update_id = None; self.phase = UpgradePhase::RolledBack; } slot }
    pub fn boot_success(&mut self) -> Result<(), &'static str> { if self.phase != UpgradePhase::PendingReboot { return Err("no pending system upgrade"); } self.boot.mark_boot_success(); self.store.finalize_commit(); self.phase = UpgradePhase::Applied; Ok(()) }
}
