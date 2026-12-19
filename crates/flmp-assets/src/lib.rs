//! Content-addressed sample/stem storage (BLAKE3 + FastCDC), zstd `--patch-from`
//! `.flp` checkpoint deltas, security quarantine, and read-only `.flp` preflight inspection.

pub mod cas;
pub mod delta;
pub mod flp_inspect;

use thiserror::Error;

pub use cas::{AssetManifest, CasStore, ChunkRef, is_already_compressed_audio};
pub use delta::{CheckpointDelta, CheckpointStore, QuarantinedCheckpoint, flmp_copies_of};
pub use flp_inspect::{
    FlpInspection, FlpSemanticDiff, PreflightReport, ResolvedSampleSet, diff_flp_inspections,
    inspect_flp_bytes, inspect_flp_file, is_saved_with_newer_fl, preflight_check,
    preflight_check_with_extra_dir, resolve_local_sample_paths, scan_installed_plugins,
};

#[derive(Debug, Error)]
pub enum AssetError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("compression error: {0}")]
    Compression(String),
    #[error("integrity mismatch (expected {expected}, actual {actual})")]
    HashMismatch { expected: String, actual: String },
    #[error("missing base checkpoint {0} required to apply delta")]
    MissingBase(String),
    #[error("missing CAS chunk {0}")]
    MissingChunk(String),
    #[error("invalid .flp file: {0}")]
    InvalidFlp(String),
    #[error("disallowed shared audio filename: {0:?}")]
    InvalidAssetName(String),
    #[error("checkpoint or chunk exceeds maximum allowed size ({0} bytes)")]
    TooLarge(usize),
}

pub fn hex_short(hash: &[u8; 32]) -> String {
    format!(
        "{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        hash[0], hash[1], hash[2], hash[3], hash[4], hash[5]
    )
}

pub fn hex_full(hash: &[u8; 32]) -> String {
    let mut s = String::with_capacity(64);
    for b in hash {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}
