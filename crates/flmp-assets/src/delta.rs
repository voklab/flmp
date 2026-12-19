//! zstd `--patch-from` `.flp` checkpoint delta compression and security quarantine store.
//!
//! Security invariant: received `.flp` checkpoints NEVER overwrite the user's active project
//! and are NEVER auto-opened. They are reconstructed into `quarantine/`, hash-verified,
//! preflight-checked, and only copied to the approved working path after explicit user approval.

use crate::{AssetError, hex_short};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

const ZSTD_LEVEL: i32 = 3;
const ZSTD_WINDOW_LOG: u32 = 23; // 8 MiB max reference window
const MAX_FLP_SIZE: usize = 128 * 1024 * 1024; // 128 MiB hard safety cap
const SELF_CONTAINED_FLP_THRESHOLD: usize = 16 * 1024 * 1024; // <=16 MiB sent self-contained for order-independent sync
const MAX_RETAINED_DELTAS: usize = 5;
const MAX_RETAINED_BASES: usize = 8;

/// Self-verifying `.flp` checkpoint delta (or full compressed `.flp` if `base_hash` is `None`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckpointDelta {
    pub checkpoint_rev: u64,
    pub base_hash: Option<[u8; 32]>,
    pub new_hash: [u8; 32],
    pub uncompressed_size: u64,
    pub summary: String,
    pub payload: Vec<u8>,
}

/// A received checkpoint reconstructed safely inside `quarantine/`, awaiting explicit user approval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuarantinedCheckpoint {
    pub checkpoint_rev: u64,
    pub hash: [u8; 32],
    pub summary: String,
    pub uncompressed_size: u64,
    pub delta_bytes: usize,
    pub quarantine_path: PathBuf,
}

/// Encode `new_flp` as a compact zstd reference delta against `base_flp` (if present).
pub fn encode_checkpoint_delta(
    checkpoint_rev: u64,
    base_flp: Option<&[u8]>,
    new_flp: &[u8],
    summary: impl Into<String>,
) -> Result<CheckpointDelta, AssetError> {
    if new_flp.len() > MAX_FLP_SIZE {
        return Err(AssetError::TooLarge(new_flp.len()));
    }
    if new_flp.len() < 4 || &new_flp[..4] != b"FLhd" {
        return Err(AssetError::InvalidFlp("missing FLhd project header".into()));
    }
    let new_hash = *blake3::hash(new_flp).as_bytes();
    let base_hash = base_flp.map(|b| *blake3::hash(b).as_bytes());

    let mut comp = zstd::bulk::Compressor::new(ZSTD_LEVEL)
        .map_err(|e| AssetError::Compression(e.to_string()))?;
    comp.set_parameter(zstd::zstd_safe::CParameter::WindowLog(ZSTD_WINDOW_LOG))
        .map_err(|e| AssetError::Compression(e.to_string()))?;
    comp.set_parameter(zstd::zstd_safe::CParameter::ContentSizeFlag(true))
        .map_err(|e| AssetError::Compression(e.to_string()))?;

    let payload = match base_flp {
        Some(base) => comp
            .compress_with_prefix(new_flp, base)
            .map_err(|e| AssetError::Compression(e.to_string()))?,
        None => comp
            .compress(new_flp)
            .map_err(|e| AssetError::Compression(e.to_string()))?,
    };

    Ok(CheckpointDelta {
        checkpoint_rev,
        base_hash,
        new_hash,
        uncompressed_size: new_flp.len() as u64,
        summary: summary.into(),
        payload,
    })
}

/// Reconstruct the exact `.flp` bytes from `delta` + `base_flp`, verifying exact BLAKE3 digest.
pub fn decode_checkpoint_delta(
    base_flp: Option<&[u8]>,
    delta: &CheckpointDelta,
) -> Result<Vec<u8>, AssetError> {
    let expected_len = delta.uncompressed_size as usize;
    if !(4..=MAX_FLP_SIZE).contains(&expected_len) {
        return Err(AssetError::TooLarge(expected_len));
    }

    if let Some(req_base) = delta.base_hash {
        let Some(base) = base_flp else {
            return Err(AssetError::MissingBase(hex_short(&req_base)));
        };
        let actual_base = *blake3::hash(base).as_bytes();
        if actual_base != req_base {
            return Err(AssetError::HashMismatch {
                expected: hex_short(&req_base),
                actual: hex_short(&actual_base),
            });
        }
    }

    let mut decoder = match (delta.base_hash, base_flp) {
        (Some(_), Some(base)) => zstd::stream::read::Decoder::with_dictionary(
            std::io::BufReader::new(delta.payload.as_slice()),
            base,
        )
        .map_err(|e| AssetError::Compression(e.to_string()))?,
        _ => zstd::stream::read::Decoder::new(delta.payload.as_slice())
            .map_err(|e| AssetError::Compression(e.to_string()))?,
    };
    decoder
        .window_log_max(ZSTD_WINDOW_LOG)
        .map_err(|e| AssetError::Compression(e.to_string()))?;

    let mut out = Vec::with_capacity(expected_len.min(512 * 1024));
    {
        use std::io::Read;
        let mut bounded = (&mut decoder).take((MAX_FLP_SIZE + 1) as u64);
        bounded
            .read_to_end(&mut out)
            .map_err(|e| AssetError::Compression(e.to_string()))?;
    }
    if out.len() > MAX_FLP_SIZE || out.len() != expected_len {
        return Err(AssetError::TooLarge(out.len()));
    }
    if out.len() < 4 || &out[..4] != b"FLhd" {
        return Err(AssetError::InvalidFlp("missing FLhd project header".into()));
    }

    let actual_hash = *blake3::hash(&out).as_bytes();
    if actual_hash != delta.new_hash {
        return Err(AssetError::HashMismatch {
            expected: hex_short(&delta.new_hash),
            actual: hex_short(&actual_hash),
        });
    }
    Ok(out)
}

/// Manages local checkpoint bases, pruned delta history, and quarantined incoming `.flp` files.
#[derive(Debug, Clone)]
pub struct CheckpointStore {
    root: PathBuf,
}

impl CheckpointStore {
    pub fn open(root: impl Into<PathBuf>) -> Result<Self, AssetError> {
        let root = root.into();
        fs::create_dir_all(root.join("quarantine"))?;
        fs::create_dir_all(root.join("approved"))?;
        fs::create_dir_all(root.join("bases"))?;
        fs::create_dir_all(root.join("deltas"))?;
        Ok(Self { root })
    }

    pub fn approved_base_path(&self) -> PathBuf {
        self.root.join("approved").join("current.flp")
    }

    /// Clear any previous session's cached reference base so a new project's first share is
    /// self-contained (`base_hash: None`) for all collaborators.
    pub fn reset_base(&self) {
        let p = self.approved_base_path();
        if p.exists() {
            let _ = fs::remove_file(p);
        }
        if let Ok(entries) = fs::read_dir(self.root.join("bases")) {
            for entry in entries.flatten() {
                let _ = fs::remove_file(entry.path());
            }
        }
    }

    pub fn load_current_base(&self) -> Result<Option<Vec<u8>>, AssetError> {
        let p = self.approved_base_path();
        if !p.exists() {
            return Ok(None);
        }
        Ok(Some(fs::read(p)?))
    }

    fn load_base_for_delta(
        &self,
        req_base: Option<&[u8; 32]>,
    ) -> Result<Option<Vec<u8>>, AssetError> {
        if let Some(hash) = req_base {
            let keyed = self
                .root
                .join("bases")
                .join(format!("{}.flp", crate::hex_full(hash)));
            if keyed.is_file() {
                return Ok(Some(fs::read(keyed)?));
            }
        }
        self.load_current_base()
    }

    /// Create a delta from a local `.flp` file against our current approved base and save it as the new base.
    pub fn commit_local_flp(
        &self,
        flp_path: &Path,
        checkpoint_rev: u64,
        summary: impl Into<String>,
    ) -> Result<CheckpointDelta, AssetError> {
        let new_bytes = fs::read(flp_path)?;
        let base_bytes = self.load_current_base()?;
        let delta =
            encode_checkpoint_delta(checkpoint_rev, base_bytes.as_deref(), &new_bytes, summary)?;
        self.write_approved_base(&new_bytes)?;
        self.cache_keyed_base(&delta.new_hash, &new_bytes);
        self.save_delta_pruned(checkpoint_rev, &delta.payload)?;
        Ok(delta)
    }

    /// Order-independent checkpoint encoder for live multi-producer collaboration:
    /// sends a self-contained zstd-compressed `.flp` (`base_hash: None`) for normal projects
    /// (`<= 16 MiB`, typically 30–250 KiB on wire) so Host <-> Producer shares succeed in any
    /// order even if a peer skipped or hasn't yet opened an intermediate checkpoint, falling
    /// back to keyed reference deltas only for massive `> 16 MiB` `.flp` files.
    pub fn commit_local_flp_portable(
        &self,
        flp_path: &Path,
        checkpoint_rev: u64,
        summary: impl Into<String>,
    ) -> Result<CheckpointDelta, AssetError> {
        let new_bytes = fs::read(flp_path)?;
        let base_bytes = if new_bytes.len() > SELF_CONTAINED_FLP_THRESHOLD {
            self.load_current_base()?
        } else {
            None
        };
        let delta =
            encode_checkpoint_delta(checkpoint_rev, base_bytes.as_deref(), &new_bytes, summary)?;
        self.write_approved_base(&new_bytes)?;
        self.cache_keyed_base(&delta.new_hash, &new_bytes);
        self.save_delta_pruned(checkpoint_rev, &delta.payload)?;
        Ok(delta)
    }

    /// Receive an untrusted remote checkpoint delta into `quarantine/` without touching `approved/current.flp`
    /// or `bases/` before explicit user approval.
    pub fn receive_into_quarantine(
        &self,
        delta: &CheckpointDelta,
    ) -> Result<QuarantinedCheckpoint, AssetError> {
        let base_bytes = self.load_base_for_delta(delta.base_hash.as_ref())?;
        let flp_bytes = decode_checkpoint_delta(base_bytes.as_deref(), delta)?;
        let full_hex = crate::hex_full(&delta.new_hash);
        let q_path = self.root.join("quarantine").join(format!("{full_hex}.flp"));
        let tmp = q_path.with_extension(format!("flp.{}.tmp", std::process::id()));
        fs::write(&tmp, &flp_bytes)?;
        fs::rename(&tmp, &q_path)?;
        Ok(QuarantinedCheckpoint {
            checkpoint_rev: delta.checkpoint_rev,
            hash: delta.new_hash,
            summary: delta.summary.clone(),
            uncompressed_size: delta.uncompressed_size,
            delta_bytes: delta.payload.len(),
            quarantine_path: q_path,
        })
    }

    /// Explicitly approve a quarantined checkpoint, atomically writing `working_flp_dest` first
    /// (with a mandatory, uniquely named local safety backup if replacing an existing different `.flp`),
    /// then promoting `approved/current.flp` and `bases/`. Retains `q.quarantine_path` on any I/O error.
    pub fn approve_quarantined(
        &self,
        q: &QuarantinedCheckpoint,
        working_flp_dest: Option<&Path>,
    ) -> Result<PathBuf, AssetError> {
        let bytes = fs::read(&q.quarantine_path)?;
        let actual = *blake3::hash(&bytes).as_bytes();
        if actual != q.hash {
            return Err(AssetError::HashMismatch {
                expected: hex_short(&q.hash),
                actual: hex_short(&actual),
            });
        }
        let final_path = if let Some(dest) = working_flp_dest {
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent)?;
                // Mandatory safety backup before overwriting an existing `.flp` with different bytes.
                if dest.exists() {
                    let existing = fs::read(dest)?;
                    let prev_hash = *blake3::hash(&existing).as_bytes();
                    if prev_hash != q.hash {
                        let backup_dir = parent.join("FLMP_Backups");
                        fs::create_dir_all(&backup_dir)?;
                        let stem = dest
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or("project");
                        let ts_ms = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_millis())
                            .unwrap_or(0);
                        let prev_short = hex_short(&prev_hash);
                        let mut bpath =
                            backup_dir.join(format!("{stem}_backup_{ts_ms}_{prev_short}.flp"));
                        let mut suffix = 2u32;
                        while bpath.exists() {
                            bpath = backup_dir
                                .join(format!("{stem}_backup_{ts_ms}_{prev_short}_{suffix}.flp"));
                            suffix += 1;
                        }
                        {
                            use std::io::Write;
                            let mut bf = fs::File::create(&bpath)?;
                            bf.write_all(&existing)?;
                            bf.sync_data()?;
                        }
                        prune_flp_backups(&backup_dir, stem, 10);
                    }
                }
            }
            let tmp = dest.with_extension(format!("flp.{}.tmp", hex_short(&q.hash)));
            {
                use std::io::Write;
                let mut df = fs::File::create(&tmp)?;
                df.write_all(&bytes)?;
                df.sync_data()?;
            }
            if let Err(err) = fs::rename(&tmp, dest) {
                let _ = fs::remove_file(&tmp);
                return Err(AssetError::Io(err));
            }
            self.write_approved_base(&bytes)?;
            self.cache_keyed_base(&q.hash, &bytes);
            dest.to_path_buf()
        } else {
            self.write_approved_base(&bytes)?;
            self.cache_keyed_base(&q.hash, &bytes);
            self.approved_base_path()
        };
        let _ = fs::remove_file(&q.quarantine_path);
        Ok(final_path)
    }

    pub fn dismiss_quarantined(&self, q: &QuarantinedCheckpoint) {
        let _ = fs::remove_file(&q.quarantine_path);
    }

    /// Remove all unapproved files from `quarantine/` on session disconnect.
    pub fn clear_quarantine(&self) {
        if let Ok(entries) = fs::read_dir(self.root.join("quarantine")) {
            for entry in entries.flatten() {
                let _ = fs::remove_file(entry.path());
            }
        }
    }

    fn write_approved_base(&self, bytes: &[u8]) -> Result<(), AssetError> {
        let dst = self.approved_base_path();
        let tmp = dst.with_extension("flp.tmp");
        fs::write(&tmp, bytes)?;
        fs::rename(&tmp, &dst)?;
        Ok(())
    }

    fn cache_keyed_base(&self, hash: &[u8; 32], bytes: &[u8]) {
        let dir = self.root.join("bases");
        let _ = fs::create_dir_all(&dir);
        let dst = dir.join(format!("{}.flp", crate::hex_full(hash)));
        if !dst.exists() {
            let tmp = dst.with_extension("flp.tmp");
            if fs::write(&tmp, bytes).is_ok() {
                let _ = fs::rename(&tmp, &dst);
            }
        }
        if let Ok(rd) = fs::read_dir(&dir) {
            let mut entries: Vec<(std::time::SystemTime, PathBuf)> = rd
                .flatten()
                .filter_map(|e| {
                    let p = e.path();
                    if p.extension().is_some_and(|ext| ext == "flp") {
                        let m = e
                            .metadata()
                            .and_then(|m| m.modified())
                            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                        Some((m, p))
                    } else {
                        None
                    }
                })
                .collect();
            if entries.len() > MAX_RETAINED_BASES {
                entries.sort_by_key(|(m, _)| *m);
                for (_, old) in &entries[..entries.len() - MAX_RETAINED_BASES] {
                    let _ = fs::remove_file(old);
                }
            }
        }
    }

    fn save_delta_pruned(&self, rev: u64, payload: &[u8]) -> Result<(), AssetError> {
        let dir = self.root.join("deltas");
        let path = dir.join(format!("delta_{rev:08}.zst"));
        fs::write(&path, payload)?;
        let mut entries: Vec<PathBuf> = fs::read_dir(&dir)?.flatten().map(|e| e.path()).collect();
        entries.sort();
        if entries.len() > MAX_RETAINED_DELTAS {
            for old in &entries[..entries.len() - MAX_RETAINED_DELTAS] {
                let _ = fs::remove_file(old);
            }
        }
        Ok(())
    }
}

/// Build a non-destructive versioned `.flp` destination path next to `linked_path`
/// so opening an incoming checkpoint never overwrites the currently open project on disk.
pub fn versioned_checkpoint_path(
    linked_path: &Path,
    checkpoint_rev: u64,
    hash: &[u8; 32],
) -> PathBuf {
    let parent = linked_path.parent().unwrap_or_else(|| Path::new("."));
    let raw_stem = linked_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("project");
    let base_stem = strip_rev_suffix(raw_stem);
    let short = hex_short(hash);
    parent.join(format!("{base_stem}_r{checkpoint_rev}_{short}.flp"))
}

fn strip_rev_suffix(stem: &str) -> &str {
    // Strip trailing `_r<digits>_<8+ hex>` from previous FLMP versioned saves so names don't grow.
    if let Some((prefix, hex_part)) = stem.rsplit_once('_')
        && hex_part.len() >= 8
        && hex_part.bytes().all(|b| b.is_ascii_hexdigit())
        && let Some((base, rev_part)) = prefix.rsplit_once("_r")
        && !base.is_empty()
        && !rev_part.is_empty()
        && rev_part.bytes().all(|b| b.is_ascii_digit())
    {
        return base;
    }
    stem
}

/// The copies of `project` that FLMP wrote beside it: updates loaded under a versioned name
/// (see [`versioned_checkpoint_path`]) and safety backups in `FLMP_Backups/`. The project
/// itself is not in the list, and neither is any file with another name.
pub fn flmp_copies_of(project: &Path) -> Vec<PathBuf> {
    let (Some(dir), Some(stem)) = (
        project.parent(),
        project.file_stem().and_then(|s| s.to_str()),
    ) else {
        return Vec::new();
    };
    let flp_files_in = |dir: &Path| {
        fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|p| {
                p.extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("flp"))
            })
    };
    let stem_of = |p: &Path| p.file_stem().and_then(|s| s.to_str()).map(str::to_owned);

    let base_stem = strip_rev_suffix(stem);
    let versioned = flp_files_in(dir).filter(|p| {
        p != project
            && stem_of(p).is_some_and(|s| s != base_stem && strip_rev_suffix(&s) == base_stem)
    });
    let backup_prefix = format!("{stem}_backup_");
    let backups = flp_files_in(&dir.join("FLMP_Backups"))
        .filter(|p| stem_of(p).is_some_and(|s| s.starts_with(&backup_prefix)));

    let mut copies: Vec<PathBuf> = versioned.chain(backups).collect();
    copies.sort();
    copies
}

fn prune_flp_backups(dir: &Path, project_stem: &str, keep: usize) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    let prefix = format!("{project_stem}_backup_");
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = rd
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let fname = p.file_name()?.to_str()?;
            let is_owned_backup = fname.starts_with(&prefix)
                && p.extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("flp"));
            is_owned_backup.then(|| {
                let m = e
                    .metadata()
                    .and_then(|m| m.modified())
                    .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                (m, p)
            })
        })
        .collect();
    if files.len() > keep {
        files.sort_by_key(|(m, _)| *m);
        for (_, old) in &files[..files.len() - keep] {
            let _ = fs::remove_file(old);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zstd_patch_delta_shrinks_flp_and_quarantines_safely() {
        let dir = std::env::temp_dir().join(format!("flmp_delta_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);

        // Simulate a 2 MiB base .flp with valid FLhd header, mixed binary plugin chunks, and a tiny 128 B edit.
        let mut base = vec![0u8; 2 * 1024 * 1024];
        for (i, b) in base.iter_mut().enumerate() {
            *b = ((i.wrapping_mul(31) ^ (i >> 7)) & 0xFF) as u8;
        }
        base[..4].copy_from_slice(b"FLhd");
        let mut edited = base.clone();
        edited[1_000_000..1_000_128].fill(0xAA);

        // Non-FLP executable payloads disguised as checkpoints must be rejected.
        assert!(encode_checkpoint_delta(1, None, b"MZ\x90\x00not_an_flp", "evil").is_err());

        let host_store = CheckpointStore::open(dir.join("host")).unwrap();
        let peer_store = CheckpointStore::open(dir.join("peer")).unwrap();

        let f1 = dir.join("proj_v1.flp");
        let f2 = dir.join("proj_v2.flp");
        fs::write(&f1, &base).unwrap();
        fs::write(&f2, &edited).unwrap();

        let d1 = host_store
            .commit_local_flp(&f1, 1, "Initial project")
            .unwrap();
        let q1 = peer_store.receive_into_quarantine(&d1).unwrap();
        assert!(!peer_store.approved_base_path().exists()); // Still quarantined!
        peer_store.approve_quarantined(&q1, None).unwrap();
        assert_eq!(peer_store.load_current_base().unwrap().unwrap(), base);

        // Second checkpoint uses zstd --patch-from against base -> tiny delta!
        let d2 = host_store
            .commit_local_flp(&f2, 2, "Added lead synth")
            .unwrap();
        assert!(
            d2.payload.len() < 8 * 1024,
            "expected tiny zstd patch delta for 128B edit in 2MiB file, got {} bytes",
            d2.payload.len()
        );
        let q2 = peer_store.receive_into_quarantine(&d2).unwrap();
        let working = dir.join("peer_working.flp");
        peer_store.approve_quarantined(&q2, Some(&working)).unwrap();
        assert_eq!(fs::read(&working).unwrap(), edited);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn backup_pruning_only_touches_matching_stem_and_versioned_path_does_not_chain() {
        let dir = std::env::temp_dir().join(format!("flmp_backup_prune_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        // Create 4 backups for BeatA, 1 backup for BeatB, and 1 unrelated manual file.
        for i in 0..4 {
            fs::write(
                dir.join(format!("BeatA_backup_100{i}_abcd1234.flp")),
                b"FLhd",
            )
            .unwrap();
        }
        let other_backup = dir.join("BeatB_backup_1000_ffff0000.flp");
        let manual_file = dir.join("ManualSave.flp");
        fs::write(&other_backup, b"FLhd").unwrap();
        fs::write(&manual_file, b"FLhd").unwrap();

        prune_flp_backups(&dir, "BeatA", 2);

        let beat_a_left = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("BeatA_backup_"))
            .count();
        assert_eq!(beat_a_left, 2);
        assert!(
            other_backup.exists(),
            "must not delete other project's backups"
        );
        assert!(
            manual_file.exists(),
            "must not delete unrelated user .flp files"
        );

        let p1 = versioned_checkpoint_path(Path::new("/tmp/Midnight.flp"), 1, &[0xAB; 32]);
        let p2 = versioned_checkpoint_path(&p1, 2, &[0xCD; 32]);
        assert_eq!(
            p2.file_name().unwrap().to_str().unwrap(),
            "Midnight_r2_cdcdcdcdcdcd.flp"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn flmp_copies_are_only_the_updates_and_backups_of_that_project() {
        let dir = std::env::temp_dir().join(format!("flmp_copies_of_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("FLMP_Backups")).unwrap();
        let touch = |path: PathBuf| {
            fs::write(&path, b"FLhd").unwrap();
            path
        };

        let project = touch(dir.join("Beat.flp"));
        let update = touch(versioned_checkpoint_path(&project, 3, &[0xAB; 32]));
        let backup = touch(dir.join("FLMP_Backups/Beat_backup_1000_abcd1234.flp"));
        for other in [
            "Beats.flp",
            "Beat 2.flp",
            "Beat_remix.flp",
            "Beat_r3_notes.txt",
            "kick.wav",
            "FLMP_Backups/Beats_backup_1000_abcd1234.flp",
        ] {
            touch(dir.join(other));
        }
        assert_eq!(
            flmp_copies_of(&project),
            vec![update.clone(), backup.clone()]
        );

        // Seen from a loaded update, the copies are the other updates, never the original.
        let later_update = touch(versioned_checkpoint_path(&project, 4, &[0xCD; 32]));
        assert_eq!(flmp_copies_of(&update), vec![later_update]);

        let _ = fs::remove_dir_all(&dir);
    }
}
