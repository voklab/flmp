//! Write-once BLAKE3 + FastCDC content-addressed store for samples and owner-frozen stems.
//!
//! - Uses fixed streaming buffers (no `mmap`, avoiding Windows file-locking hazards and RSS bloat).
//! - Deduplicates chunks across versions (16 KiB min, 64 KiB avg, 256 KiB max).
//! - Skips re-compressing already-compressed audio formats (MP3, OGG, FLAC, Opus, M4A, WavPack).

use crate::{AssetError, hex_full, hex_short};
use fastcdc::v2020::StreamCDC;
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};

pub const CHUNK_MIN: usize = 16 * 1024;
pub const CHUNK_AVG: usize = 64 * 1024;
pub const CHUNK_MAX: usize = 256 * 1024;
pub const MAX_MANIFEST_CHUNKS: usize = 4_096;
pub const MAX_ASSET_BYTES: u64 = 256 * 1024 * 1024;

const ALLOWED_AUDIO_EXTENSIONS: &[&str] = &[
    "wav", "flac", "ogg", "mp3", "opus", "m4a", "wv", "aif", "aiff",
];

/// Validate and sanitize an untrusted audio filename across Windows and macOS:
/// strips `/` and `\`, blocks dotfiles, NTFS ADS (`:`), Windows reserved names, and non-audio extensions.
pub fn sanitize_audio_filename_strict(raw: &str) -> Result<String, AssetError> {
    let base = raw
        .rsplit(['/', '\\'])
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 200 && !s.starts_with('.'))
        .ok_or_else(|| AssetError::InvalidAssetName(raw.to_string()))?;

    if base.chars().any(|c| {
        c.is_control()
            || matches!(
                c,
                ':' | '<' | '>' | '"' | '|' | '?' | '*' | '/' | '\\' | '\u{200E}' | '\u{200F}'
                    | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
            )
    }) {
        return Err(AssetError::InvalidAssetName(raw.to_string()));
    }

    let clean = base.trim_end_matches(['.', ' ']);
    let (stem, ext) = clean
        .rsplit_once('.')
        .ok_or_else(|| AssetError::InvalidAssetName(raw.to_string()))?;
    let stem = stem.trim();
    if stem.is_empty() {
        return Err(AssetError::InvalidAssetName(raw.to_string()));
    }
    let ext_lower = ext.to_ascii_lowercase();
    if !ALLOWED_AUDIO_EXTENSIONS.contains(&ext_lower.as_str()) {
        return Err(AssetError::InvalidAssetName(raw.to_string()));
    }
    let stem_upper = stem
        .split('.')
        .next()
        .unwrap_or(stem)
        .trim()
        .to_ascii_uppercase();
    if matches!(
        stem_upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    ) {
        return Err(AssetError::InvalidAssetName(raw.to_string()));
    }
    Ok(format!("{stem}.{ext_lower}"))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChunkRef {
    pub hash: [u8; 32],
    pub length: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetManifest {
    pub file_hash: [u8; 32],
    pub file_name: String,
    pub total_bytes: u64,
    pub is_stem: bool,
    pub target_plugin: Option<String>,
    pub precompressed: bool,
    pub chunks: Vec<ChunkRef>,
}

/// Detect already-compressed audio formats by magic header so we don't waste CPU re-compressing them.
pub fn is_already_compressed_audio(header: &[u8]) -> bool {
    if header.len() >= 4 {
        // FLAC ("fLaC"), Ogg/Opus/Vorbis ("OggS"), WavPack ("wvpk"), MP3 ID3 ("ID3")
        if matches!(&header[..4], b"fLaC" | b"OggS" | b"wvpk") || header.starts_with(b"ID3") {
            return true;
        }
        // MP3 raw frame sync (0xFF 0xE0 mask)
        if header[0] == 0xFF && (header[1] & 0xE0) == 0xE0 {
            return true;
        }
    }
    // MP4 / M4A ("....ftyp")
    header.len() >= 8 && &header[4..8] == b"ftyp"
}

/// Local write-once content-addressed chunk store.
#[derive(Debug, Clone)]
pub struct CasStore {
    root: PathBuf,
}

impl CasStore {
    pub fn open(root: impl Into<PathBuf>) -> Result<Self, AssetError> {
        let root = root.into();
        fs::create_dir_all(root.join("chunks"))?;
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn chunk_path(&self, hash: &[u8; 32]) -> PathBuf {
        let hex = hex_full(hash);
        self.root.join("chunks").join(&hex[..2]).join(hex)
    }

    pub fn has_chunk(&self, hash: &[u8; 32]) -> bool {
        self.chunk_path(hash).exists()
    }

    /// Store one raw chunk verifying its BLAKE3 digest. Write-once (deduped on disk).
    pub fn put_chunk(&self, expected_hash: &[u8; 32], data: &[u8]) -> Result<bool, AssetError> {
        let actual = *blake3::hash(data).as_bytes();
        if &actual != expected_hash {
            return Err(AssetError::HashMismatch {
                expected: hex_short(expected_hash),
                actual: hex_short(&actual),
            });
        }
        let path = self.chunk_path(expected_hash);
        if path.exists() {
            return Ok(false);
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        {
            let mut f = File::create(&tmp)?;
            f.write_all(data)?;
            f.sync_data()?;
        }
        if let Err(err) = fs::rename(&tmp, &path) {
            let _ = fs::remove_file(&tmp);
            // Concurrent writer storing the identical content-addressed chunk is safe.
            if path.exists() {
                return Ok(false);
            }
            return Err(AssetError::Io(err));
        }
        Ok(true)
    }

    /// Read one chunk by hash, verifying integrity on read.
    pub fn read_chunk(&self, hash: &[u8; 32]) -> Result<Vec<u8>, AssetError> {
        let path = self.chunk_path(hash);
        if !path.exists() {
            return Err(AssetError::MissingChunk(hex_short(hash)));
        }
        let data = fs::read(&path)?;
        let actual = *blake3::hash(&data).as_bytes();
        if &actual != hash {
            return Err(AssetError::HashMismatch {
                expected: hex_short(hash),
                actual: hex_short(&actual),
            });
        }
        Ok(data)
    }

    /// Encode a chunk for wire transit (zstd level 3 unless already compressed audio).
    /// Returns `(compressed, raw_len, wire_bytes)`.
    pub fn encode_wire_chunk(
        &self,
        hash: &[u8; 32],
        precompressed: bool,
    ) -> Result<(bool, u32, Vec<u8>), AssetError> {
        let raw = self.read_chunk(hash)?;
        let raw_len = raw.len() as u32;
        if precompressed || raw.len() < 512 {
            return Ok((false, raw_len, raw));
        }
        let compressed =
            zstd::bulk::compress(&raw, 3).map_err(|e| AssetError::Compression(e.to_string()))?;
        if compressed.len() < raw.len() {
            Ok((true, raw_len, compressed))
        } else {
            Ok((false, raw_len, raw))
        }
    }

    /// Decode a wire chunk with strict `CHUNK_MAX` bounds (eliminating zstd allocation bombs)
    /// and store it into CAS with full BLAKE3 verification.
    pub fn receive_wire_chunk(
        &self,
        expected_hash: &[u8; 32],
        compressed: bool,
        expected_raw_len: usize,
        wire_bytes: &[u8],
    ) -> Result<bool, AssetError> {
        if expected_raw_len == 0 || expected_raw_len > CHUNK_MAX {
            return Err(AssetError::TooLarge(expected_raw_len));
        }
        if wire_bytes.is_empty() || wire_bytes.len() > CHUNK_MAX + 1024 {
            return Err(AssetError::TooLarge(wire_bytes.len()));
        }
        let raw = if compressed {
            let decoder = zstd::stream::read::Decoder::new(wire_bytes)
                .map_err(|e| AssetError::Compression(e.to_string()))?;
            let mut bounded = decoder.take((CHUNK_MAX + 1) as u64);
            let mut out = Vec::with_capacity(expected_raw_len.min(64 * 1024));
            bounded
                .read_to_end(&mut out)
                .map_err(|e| AssetError::Compression(e.to_string()))?;
            if out.len() > CHUNK_MAX || out.len() != expected_raw_len {
                return Err(AssetError::TooLarge(out.len()));
            }
            out
        } else {
            if wire_bytes.len() != expected_raw_len {
                return Err(AssetError::TooLarge(wire_bytes.len()));
            }
            wire_bytes.to_vec()
        };
        self.put_chunk(expected_hash, &raw)
    }

    /// Stream an audio sample or owner-frozen stem into the CAS without loading the entire file into RAM.
    pub fn ingest_file(
        &self,
        path: &Path,
        is_stem: bool,
        target_plugin: Option<String>,
    ) -> Result<AssetManifest, AssetError> {
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("sample.wav")
            .to_string();

        // Peek first 16 bytes for compressed audio detection.
        let mut head = [0u8; 16];
        let head_len = {
            let mut f = File::open(path)?;
            f.read(&mut head)?
        };
        let precompressed = is_already_compressed_audio(&head[..head_len]);

        let file = File::open(path)?;
        let reader = BufReader::with_capacity(256 * 1024, file);
        let chunker = StreamCDC::new(reader, CHUNK_MIN, CHUNK_AVG, CHUNK_MAX);

        let mut file_hasher = blake3::Hasher::new();
        let mut chunks = Vec::new();
        let mut total_bytes: u64 = 0;

        for chunk_res in chunker {
            let chunk =
                chunk_res.map_err(|e| AssetError::Io(std::io::Error::other(e.to_string())))?;
            let hash = *blake3::hash(&chunk.data).as_bytes();
            file_hasher.update(&chunk.data);
            self.put_chunk(&hash, &chunk.data)?;
            total_bytes += chunk.length as u64;
            chunks.push(ChunkRef {
                hash,
                length: chunk.length as u32,
            });
        }

        let file_hash = *file_hasher.finalize().as_bytes();
        Ok(AssetManifest {
            file_hash,
            file_name,
            total_bytes,
            is_stem,
            target_plugin,
            precompressed,
            chunks,
        })
    }

    /// Return which chunk hashes from `manifest` are missing locally.
    pub fn missing_chunks(&self, manifest: &AssetManifest) -> Vec<[u8; 32]> {
        manifest
            .chunks
            .iter()
            .filter(|c| !self.has_chunk(&c.hash))
            .map(|c| c.hash)
            .collect()
    }

    /// Reconstruct a verified audio file from CAS chunks into `dest_dir/<safe_file_name>` atomically.
    /// Enforces a strict audio extension allowlist, caps output size, and never clobbers an existing
    /// file with different contents.
    pub fn materialize_file(
        &self,
        manifest: &AssetManifest,
        dest_dir: &Path,
    ) -> Result<PathBuf, AssetError> {
        let safe_name = sanitize_audio_filename_strict(&manifest.file_name)?;
        if manifest.chunks.is_empty() || manifest.chunks.len() > MAX_MANIFEST_CHUNKS {
            return Err(AssetError::TooLarge(manifest.chunks.len()));
        }
        if manifest.total_bytes == 0 || manifest.total_bytes > MAX_ASSET_BYTES {
            return Err(AssetError::TooLarge(manifest.total_bytes as usize));
        }

        fs::create_dir_all(dest_dir)?;
        let target_path = resolve_non_clobbering_dest(dest_dir, &safe_name, &manifest.file_hash);
        if target_path.is_file()
            && fs::read(&target_path)
                .ok()
                .is_some_and(|b| *blake3::hash(&b).as_bytes() == manifest.file_hash)
        {
            return Ok(target_path);
        }

        let tmp_path = dest_dir.join(format!(
            ".{}.{}.flmp.tmp",
            safe_name,
            hex_short(&manifest.file_hash)
        ));

        let mut hasher = blake3::Hasher::new();
        let mut written: u64 = 0;
        {
            let mut out = File::create(&tmp_path)?;
            for c in &manifest.chunks {
                let data = self.read_chunk(&c.hash)?;
                written = written.saturating_add(data.len() as u64);
                if written > MAX_ASSET_BYTES {
                    let _ = fs::remove_file(&tmp_path);
                    return Err(AssetError::TooLarge(written as usize));
                }
                hasher.update(&data);
                out.write_all(&data)?;
            }
            out.sync_data()?;
        }
        let actual = *hasher.finalize().as_bytes();
        if actual != manifest.file_hash {
            let _ = fs::remove_file(&tmp_path);
            return Err(AssetError::HashMismatch {
                expected: hex_short(&manifest.file_hash),
                actual: hex_short(&actual),
            });
        }
        fs::rename(&tmp_path, &target_path)?;
        Ok(target_path)
    }
}

fn resolve_non_clobbering_dest(dest_dir: &Path, safe_name: &str, file_hash: &[u8; 32]) -> PathBuf {
    let primary = dest_dir.join(safe_name);
    if !primary.exists()
        || fs::read(&primary)
            .ok()
            .is_some_and(|b| blake3::hash(&b).as_bytes() == file_hash)
    {
        return primary;
    }
    let (stem, ext) = safe_name.rsplit_once('.').unwrap_or((safe_name, "wav"));
    let short = hex_short(file_hash);
    let hashed = dest_dir.join(format!("{stem}_{short}.{ext}"));
    if !hashed.exists()
        || fs::read(&hashed)
            .ok()
            .is_some_and(|b| blake3::hash(&b).as_bytes() == file_hash)
    {
        return hashed;
    }
    for n in 2..=10_000u32 {
        let candidate = dest_dir.join(format!("{stem}_{short}_{n}.{ext}"));
        if !candidate.exists()
            || fs::read(&candidate)
                .ok()
                .is_some_and(|b| blake3::hash(&b).as_bytes() == file_hash)
        {
            return candidate;
        }
    }
    hashed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cas_ingest_dedupe_wire_roundtrip_and_materialize() {
        let dir = std::env::temp_dir().join(format!("flmp_cas_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let src_store = CasStore::open(dir.join("src_cas")).unwrap();
        let dst_store = CasStore::open(dir.join("dst_cas")).unwrap();

        // Create a deterministic 200 KiB synthetic WAV-like file.
        let sample_path = dir.join("lead_stem.wav");
        let mut wav = Vec::with_capacity(200_000);
        wav.extend_from_slice(b"RIFF\x00\x00\x00\x00WAVEfmt ");
        for i in 0..50_000u32 {
            wav.extend_from_slice(&(i.wrapping_mul(13) as i32).to_le_bytes());
        }
        fs::write(&sample_path, &wav).unwrap();

        let manifest = src_store
            .ingest_file(&sample_path, true, Some("Serum 2".into()))
            .unwrap();
        assert!(!manifest.precompressed);
        assert!(manifest.chunks.len() >= 2);
        assert_eq!(
            dst_store.missing_chunks(&manifest).len(),
            manifest.chunks.len()
        );

        // Transfer chunks compressed over the wire to dst_store.
        for c in &manifest.chunks {
            let (compressed, raw_len, wire) = src_store
                .encode_wire_chunk(&c.hash, manifest.precompressed)
                .unwrap();
            assert_eq!(raw_len, c.length);
            assert!(
                dst_store
                    .receive_wire_chunk(&c.hash, compressed, raw_len as usize, &wire)
                    .unwrap()
            );
        }
        assert!(dst_store.missing_chunks(&manifest).is_empty());

        // Reject 4 GiB zstd allocation bomb (raw_len = usize::MAX / > CHUNK_MAX).
        assert!(
            dst_store
                .receive_wire_chunk(&[0u8; 32], true, u32::MAX as usize, &[0u8; 16])
                .is_err()
        );

        // Reject executable / non-audio filenames and path traversal.
        for bad in [
            "evil.exe",
            "../../Startup/autorun.bat",
            "..\\..\\evil.lnk",
            "payload.command",
            "script.pyscript",
            ".hidden.wav",
            "CON.wav",
            "kick.wav:ads.exe",
        ] {
            let mut bad_m = manifest.clone();
            bad_m.file_name = bad.into();
            assert!(
                dst_store
                    .materialize_file(&bad_m, &dir.join("FLMP_Samples"))
                    .is_err(),
                "expected rejection for {bad}"
            );
        }

        let out_file = dst_store
            .materialize_file(&manifest, &dir.join("FLMP_Samples"))
            .unwrap();
        assert_eq!(fs::read(&out_file).unwrap(), wav);

        // Existing different file with same name is never overwritten.
        let samples_dir = dir.join("FLMP_Samples");
        fs::write(samples_dir.join("lead_stem.wav"), b"different user audio").unwrap();
        let non_clobbered = dst_store.materialize_file(&manifest, &samples_dir).unwrap();
        assert_ne!(non_clobbered, samples_dir.join("lead_stem.wav"));
        assert_eq!(
            fs::read(samples_dir.join("lead_stem.wav")).unwrap(),
            b"different user audio"
        );
        assert_eq!(fs::read(&non_clobbered).unwrap(), wav);

        // Precompressed audio detection.
        assert!(is_already_compressed_audio(b"fLaC\x00\x00\x00\x22"));
        assert!(is_already_compressed_audio(b"OggS\x00\x02\x00\x00"));
        assert!(is_already_compressed_audio(b"ID3\x03\x00\x00\x00"));
        assert!(!is_already_compressed_audio(b"RIFF\x24\x00\x00\x00WAVE"));

        let _ = fs::remove_dir_all(&dir);
    }
}
