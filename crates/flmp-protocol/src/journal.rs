//! Dirty-only sequential WAL journal for crash recovery and manual re-hosting.
//!
//! Designed for minimal SSD wear:
//! - Zero disk writes when idle.
//! - Buffered in RAM and flushed sequentially with `sync_data()` (`fsync`) when dirty
//!   (typically every 10 s and on clean shutdown).
//! - Records both live parameter ops and Piano Roll note commits.
//! - Each record is checksummed with BLAKE3 (first 8 bytes) so torn tails after power loss
//!   are cleanly ignored during replay.

use crate::state::StateMirror;
use crate::types::{NoteBatch, PeerId, StampedOp};
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use thiserror::Error;

const MAGIC: &[u8; 4] = b"FLMJ";
const VERSION_V1: u8 = 1;
const VERSION: u8 = 2;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum JournalEntry {
    Op(StampedOp),
    Notes {
        rev: u64,
        actor: PeerId,
        batch: NoteBatch,
    },
}

#[derive(Debug, Error)]
pub enum JournalError {
    #[error("journal I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("journal encoding error: {0}")]
    Codec(#[from] postcard::Error),
}

pub struct OpJournal {
    path: PathBuf,
    pending: Vec<JournalEntry>,
    file: Option<File>,
    total_bytes_written: u64,
}

impl OpJournal {
    pub fn open(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            pending: Vec::new(),
            file: None,
            total_bytes_written: 0,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    pub fn total_bytes_written(&self) -> u64 {
        self.total_bytes_written
    }

    /// Buffer an accepted op in RAM; does NOT touch the disk until [`flush_if_dirty`].
    pub fn push(&mut self, op: StampedOp) {
        self.pending.push(JournalEntry::Op(op));
    }

    /// Buffer an accepted Piano Roll note batch in RAM; flushed alongside live ops.
    pub fn push_notes(&mut self, rev: u64, actor: PeerId, batch: NoteBatch) {
        self.pending.push(JournalEntry::Notes { rev, actor, batch });
    }

    /// Append all pending records sequentially to disk if dirty. Does zero work when idle.
    pub fn flush_if_dirty(&mut self, sync_disk: bool) -> Result<usize, JournalError> {
        if self.pending.is_empty() {
            return Ok(0);
        }
        if self.file.is_none() {
            if let Some(parent) = self.path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let existed = self.path.exists() && std::fs::metadata(&self.path)?.len() > 0;
            // If an existing file is legacy v1, migrate it cleanly into v2 before appending v2 entries.
            let mut rewrite_v2 = !existed;
            let mut legacy_entries = Vec::new();
            if existed && let Ok(mut probe) = File::open(&self.path) {
                let mut hdr = [0u8; 5];
                if probe.read_exact(&mut hdr).is_ok() && &hdr[..4] == MAGIC && hdr[4] == VERSION_V1
                {
                    legacy_entries = Self::replay_entries(&self.path).unwrap_or_default();
                    rewrite_v2 = true;
                }
            }

            let file = if rewrite_v2 {
                let mut f = File::create(&self.path)?;
                let mut hdr = [0u8; 5];
                hdr[..4].copy_from_slice(MAGIC);
                hdr[4] = VERSION;
                f.write_all(&hdr)?;
                self.total_bytes_written += 5;
                if !legacy_entries.is_empty() {
                    let mut migrated = Vec::with_capacity(legacy_entries.len() * 48);
                    for entry in &legacy_entries {
                        encode_record(entry, &mut migrated)?;
                    }
                    f.write_all(&migrated)?;
                    self.total_bytes_written += migrated.len() as u64;
                }
                f
            } else {
                OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&self.path)?
            };
            if rewrite_v2 && sync_disk {
                file.sync_data()?;
            }
            self.file = Some(file);
        }

        let file = self.file.as_mut().unwrap();
        let mut batch_buf = Vec::with_capacity(self.pending.len() * 48);
        let count = self.pending.len();
        for entry in &self.pending {
            encode_record(entry, &mut batch_buf)?;
        }
        file.write_all(&batch_buf)?;
        if sync_disk {
            file.sync_data()?;
        }
        // Only clear buffered records once the disk write (+ optional fsync) succeeds.
        self.pending.clear();
        self.total_bytes_written += batch_buf.len() as u64;
        Ok(count)
    }

    /// Truncate journal after a durable checkpoint succeeds.
    pub fn truncate(&mut self) -> Result<(), JournalError> {
        self.pending.clear();
        self.file = None;
        if self.path.exists() {
            let mut f = File::create(&self.path)?;
            let mut hdr = [0u8; 5];
            hdr[..4].copy_from_slice(MAGIC);
            hdr[4] = VERSION;
            f.write_all(&hdr)?;
            f.sync_data()?;
            self.file = Some(f);
        }
        Ok(())
    }

    /// Replay valid records (both ops and Piano Roll notes) from a v1 or v2 journal file,
    /// stopping safely at any truncated/corrupt tail.
    pub fn replay_entries(path: impl AsRef<Path>) -> Result<Vec<JournalEntry>, JournalError> {
        let path = path.as_ref();
        if !path.exists() {
            return Ok(Vec::new());
        }
        let mut reader = BufReader::new(File::open(path)?);
        let mut hdr = [0u8; 5];
        if reader.read_exact(&mut hdr).is_err() || &hdr[..4] != MAGIC {
            return Ok(Vec::new());
        }
        let version = hdr[4];
        if version != VERSION_V1 && version != VERSION {
            return Ok(Vec::new());
        }
        let mut entries = Vec::new();
        loop {
            let mut len_buf = [0u8; 4];
            if reader.read_exact(&mut len_buf).is_err() {
                break;
            }
            let len = u32::from_le_bytes(len_buf) as usize;
            if len > 4 * 1024 * 1024 {
                break;
            }
            let mut expected_tag = [0u8; 8];
            if reader.read_exact(&mut expected_tag).is_err() {
                break;
            }
            let mut payload = vec![0u8; len];
            if reader.read_exact(&mut payload).is_err() {
                break;
            }
            let actual_tag = blake3::hash(&payload);
            if actual_tag.as_bytes()[..8] != expected_tag {
                break;
            }
            if version == VERSION_V1 {
                match postcard::from_bytes::<StampedOp>(&payload) {
                    Ok(op) => entries.push(JournalEntry::Op(op)),
                    Err(_) => break,
                }
            } else {
                match postcard::from_bytes::<JournalEntry>(&payload) {
                    Ok(entry) => entries.push(entry),
                    Err(_) => break,
                }
            }
        }
        Ok(entries)
    }

    /// Replay only `StampedOp` records (convenience wrapper over [`replay_entries`]).
    pub fn replay(path: impl AsRef<Path>) -> Result<Vec<StampedOp>, JournalError> {
        Ok(Self::replay_entries(path)?
            .into_iter()
            .filter_map(|e| match e {
                JournalEntry::Op(op) => Some(op),
                JournalEntry::Notes { .. } => None,
            })
            .collect())
    }

    /// Replay all valid ops and Piano Roll note batches directly into a reconstructed [`StateMirror`].
    /// Returns `(mirror, op_count, note_batch_count)`.
    pub fn replay_into_mirror(
        path: impl AsRef<Path>,
    ) -> Result<(StateMirror, usize, usize), JournalError> {
        let entries = Self::replay_entries(path)?;
        let mut mirror = StateMirror::new();
        let mut ops = 0usize;
        let mut notes = 0usize;
        for entry in entries {
            match entry {
                JournalEntry::Op(op) => {
                    if op.op.is_valid() {
                        mirror.apply_stamped(&op);
                        ops += 1;
                    }
                }
                JournalEntry::Notes { rev, batch, .. } => {
                    if batch.is_valid() {
                        mirror.apply_notes(rev, batch);
                        notes += 1;
                    }
                }
            }
        }
        Ok((mirror, ops, notes))
    }
}

fn encode_record(entry: &JournalEntry, out: &mut Vec<u8>) -> Result<(), JournalError> {
    let encoded = postcard::to_stdvec(entry)?;
    let tag = blake3::hash(&encoded);
    out.extend_from_slice(&(encoded.len() as u32).to_le_bytes());
    out.extend_from_slice(&tag.as_bytes()[..8]);
    out.extend_from_slice(&encoded);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{LiveOp, NoteItem, OpValue, PeerId, TargetId};

    #[test]
    fn journal_zero_writes_when_idle_and_recovers_ops_notes_and_torn_tail() {
        let dir = std::env::temp_dir().join(format!("flmp_journal_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("ops.flmj");

        let mut j = OpJournal::open(&path);
        assert_eq!(j.flush_if_dirty(false).unwrap(), 0);
        assert!(!path.exists());

        let actor = PeerId([7u8; 32]);
        for i in 1..=3u64 {
            j.push(StampedOp {
                rev: i,
                actor,
                op: LiveOp {
                    target: TargetId::MixerVolume { track: i as u16 },
                    value: OpValue::F32(0.1 * i as f32),
                    gesture_end: true,
                },
                timestamp_ms: i * 100,
                is_undo: false,
            });
        }
        let batch = NoteBatch {
            pattern: 1,
            channel: 0,
            ppq: 96,
            notes: vec![NoteItem {
                number: 60,
                time: 0,
                length: 96,
                group: 0,
                pan: 0.0,
                velocity: 0.8,
                release: 0.0,
                color: 0,
                fcut: 0.0,
                fres: 0.0,
                pitchofs: 0.0,
                slide: false,
                porta: false,
                muted: false,
                selected: true,
                repeats: 0,
            }],
        };
        j.push_notes(4, actor, batch);
        assert_eq!(j.flush_if_dirty(true).unwrap(), 4);
        drop(j);

        // Append garbage bytes simulating a power loss mid-write.
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(&[0x50, 0x00, 0x00, 0x00, 0xDE, 0xAD]).unwrap();
        drop(f);

        let replayed = OpJournal::replay(&path).unwrap();
        assert_eq!(replayed.len(), 3);
        assert_eq!(replayed[2].rev, 3);

        let (mirror, op_count, note_count) = OpJournal::replay_into_mirror(&path).unwrap();
        assert_eq!(op_count, 3);
        assert_eq!(note_count, 1);
        assert_eq!(mirror.rev(), 4);
        assert_eq!(mirror.notes().len(), 1);
        assert!(!mirror.notes()[0].notes[0].selected);
        assert_ne!(mirror.root_hash(), [0u8; 32]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
