//! Dirty-only sequential WAL journal for crash recovery and manual re-hosting.
//!
//! Designed for minimal SSD wear:
//! - Zero disk writes when idle.
//! - Buffered in RAM and flushed sequentially only when dirty (typically every 5–10 s).
//! - Each record is checksummed with BLAKE3 (first 8 bytes) so torn tails after power loss
//!   are cleanly ignored during replay.

use crate::types::StampedOp;
use std::fs::{File, OpenOptions};
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use thiserror::Error;

const MAGIC: &[u8; 4] = b"FLMJ";
const VERSION: u8 = 1;

#[derive(Debug, Error)]
pub enum JournalError {
    #[error("journal I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("journal encoding error: {0}")]
    Codec(#[from] postcard::Error),
}

pub struct OpJournal {
    path: PathBuf,
    pending: Vec<StampedOp>,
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
        self.pending.push(op);
    }

    /// Append all pending ops sequentially to disk if dirty. Does zero work when idle.
    pub fn flush_if_dirty(&mut self, sync_disk: bool) -> Result<usize, JournalError> {
        if self.pending.is_empty() {
            return Ok(0);
        }
        if self.file.is_none() {
            if let Some(parent) = self.path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let existed = self.path.exists() && std::fs::metadata(&self.path)?.len() > 0;
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)?;
            if !existed {
                let mut hdr = [0u8; 5];
                hdr[..4].copy_from_slice(MAGIC);
                hdr[4] = VERSION;
                file.write_all(&hdr)?;
                self.total_bytes_written += 5;
            }
            self.file = Some(file);
        }

        let file = self.file.as_mut().unwrap();
        let mut batch_buf = Vec::with_capacity(self.pending.len() * 48);
        let count = self.pending.len();
        for op in &self.pending {
            let encoded = postcard::to_stdvec(op)?;
            let tag = blake3::hash(&encoded);
            batch_buf.extend_from_slice(&(encoded.len() as u32).to_le_bytes());
            batch_buf.extend_from_slice(&tag.as_bytes()[..8]);
            batch_buf.extend_from_slice(&encoded);
        }
        file.write_all(&batch_buf)?;
        if sync_disk {
            file.sync_data()?;
        }
        // Only clear buffered ops once the disk write (+ optional fsync) succeeds.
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

    /// Replay valid records from an existing journal file, stopping safely at any truncated/corrupt tail.
    pub fn replay(path: impl AsRef<Path>) -> Result<Vec<StampedOp>, JournalError> {
        let path = path.as_ref();
        if !path.exists() {
            return Ok(Vec::new());
        }
        let mut reader = BufReader::new(File::open(path)?);
        let mut hdr = [0u8; 5];
        if reader.read_exact(&mut hdr).is_err() || &hdr[..4] != MAGIC || hdr[4] != VERSION {
            return Ok(Vec::new());
        }
        let mut ops = Vec::new();
        loop {
            let mut len_buf = [0u8; 4];
            if reader.read_exact(&mut len_buf).is_err() {
                break;
            }
            let len = u32::from_le_bytes(len_buf) as usize;
            if len > 1024 * 1024 {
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
            match postcard::from_bytes::<StampedOp>(&payload) {
                Ok(op) => ops.push(op),
                Err(_) => break,
            }
        }
        Ok(ops)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{LiveOp, OpValue, PeerId, TargetId};

    #[test]
    fn journal_zero_writes_when_idle_and_recovers_torn_tail() {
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
        assert_eq!(j.flush_if_dirty(true).unwrap(), 3);
        drop(j);

        // Append garbage bytes simulating a power loss mid-write.
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(&[0x50, 0x00, 0x00, 0x00, 0xDE, 0xAD]).unwrap();
        drop(f);

        let replayed = OpJournal::replay(&path).unwrap();
        assert_eq!(replayed.len(), 3);
        assert_eq!(replayed[2].rev, 3);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
