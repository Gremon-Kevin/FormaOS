use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{fs, io, path::{Path, PathBuf}, sync::atomic::{AtomicU64, Ordering}};

const JOURNAL_SCHEMA_VERSION: u32 = 1;
static UNIQUE_SUFFIX: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq, Clone, Copy)]
pub enum JournalState { Prepared, Committing, Committed, RolledBack }
#[derive(Debug, Serialize, Deserialize)]
pub struct Journal { #[serde(default = "journal_schema_version")] pub schema_version: u32, pub state: JournalState, pub staged: PathBuf, pub target: PathBuf, #[serde(default)] pub backup: Option<PathBuf>, #[serde(default)] pub payload_hash: String }
fn journal_schema_version() -> u32 { JOURNAL_SCHEMA_VERSION }

pub fn prepare(staged: &Path, target: &Path, journal_path: &Path) -> io::Result<Journal> { if !staged.is_dir() { return Err(io::Error::new(io::ErrorKind::NotFound, "staged payload directory missing")); } let journal = Journal { schema_version: JOURNAL_SCHEMA_VERSION, state: JournalState::Prepared, staged: staged.into(), target: target.into(), backup: None, payload_hash: directory_hash(staged)? }; write_journal(journal_path, &journal)?; Ok(journal) }
pub fn commit(mut journal: Journal, journal_path: &Path) -> io::Result<Journal> { ensure_schema(&journal)?; if directory_hash(&journal.staged)? != journal.payload_hash { return Err(io::Error::new(io::ErrorKind::InvalidData, "staged payload hash changed")); } journal.state = JournalState::Committing; let backup = journal.target.with_extension(format!("rollback.{}.{}", std::process::id(), UNIQUE_SUFFIX.fetch_add(1, Ordering::Relaxed))); if journal.target.exists() { if backup.exists() { return Err(io::Error::new(io::ErrorKind::AlreadyExists, "transaction backup already exists")); } fs::rename(&journal.target, &backup)?; journal.backup = Some(backup); } write_journal(journal_path, &journal)?; fs::rename(&journal.staged, &journal.target)?; journal.state = JournalState::Committed; write_journal(journal_path, &journal)?; Ok(journal) }
pub fn rollback(mut journal: Journal, journal_path: &Path) -> io::Result<Journal> { ensure_schema(&journal)?; if journal.staged.exists() { fs::remove_dir_all(&journal.staged)?; } if !journal.target.exists() { if let Some(backup) = &journal.backup { if backup.exists() { fs::rename(backup, &journal.target)?; } } } journal.state = JournalState::RolledBack; write_journal(journal_path, &journal)?; Ok(journal) }
pub fn recover(journal_path: &Path) -> io::Result<Journal> { let journal: Journal = serde_json::from_slice(&fs::read(journal_path)?).map_err(io::Error::other)?; ensure_schema(&journal)?; Ok(journal) }
pub fn recover_safely(journal_path: &Path) -> io::Result<Journal> { let mut journal = recover(journal_path)?; match journal.state { JournalState::Prepared => rollback(journal, journal_path), JournalState::Committing => { if journal.target.is_dir() && directory_hash(&journal.target).ok().as_deref() == Some(&journal.payload_hash) { journal.state = JournalState::Committed; write_journal(journal_path, &journal)?; Ok(journal) } else { rollback(journal, journal_path) } }, JournalState::Committed | JournalState::RolledBack => Ok(journal) } }
fn write_journal(path: &Path, journal: &Journal) -> io::Result<()> { let parent = path.parent().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "journal has no parent"))?; crate::ensure_dir(parent)?; let temp = path.with_extension(format!("{}.{}.tmp", std::process::id(), UNIQUE_SUFFIX.fetch_add(1, Ordering::Relaxed))); let mut file = fs::File::create(&temp)?; use std::io::Write; file.write_all(&serde_json::to_vec(journal).map_err(io::Error::other)?)?; file.sync_all()?; fs::rename(&temp, path)?; sync_parent(parent)?; Ok(()) }
#[cfg(not(windows))]
fn sync_parent(parent: &Path) -> io::Result<()> { fs::File::open(parent)?.sync_all() }
#[cfg(windows)]
fn sync_parent(_: &Path) -> io::Result<()> { Ok(()) }
fn ensure_schema(journal: &Journal) -> io::Result<()> { if journal.schema_version != JOURNAL_SCHEMA_VERSION { Err(io::Error::new(io::ErrorKind::InvalidData, "unsupported journal schema")) } else { Ok(()) } }
fn directory_hash(path: &Path) -> io::Result<String> { let mut files = Vec::new(); collect(path, &mut files)?; files.sort(); let mut hash = Sha256::new(); for file in files { let name = file.strip_prefix(path).map_err(io::Error::other)?.to_str().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "non UTF-8 transaction path"))?.replace('\\', "/"); hash.update(name.as_bytes()); hash.update([0]); hash.update(Sha256::digest(fs::read(file)?)); } Ok(hex::encode(hash.finalize())) }
fn collect(path: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> { for entry in fs::read_dir(path)? { let entry = entry?; let candidate = entry.path(); let kind = entry.file_type()?; if kind.is_symlink() || !(kind.is_dir() || kind.is_file()) { return Err(io::Error::new(io::ErrorKind::InvalidData, "unsafe transaction payload")); } if kind.is_dir() { collect(&candidate, out)?; } else { out.push(candidate); } } Ok(()) }
