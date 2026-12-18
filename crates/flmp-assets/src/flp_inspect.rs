//! Pure read-only `.flp` TLV preflight inspector and local FL Studio plugin database scanner.
//!
//! NEVER writes or mutates `.flp` files. Used purely to detect:
//! - FL Studio version (enforcing >= 26.2 security policy),
//! - Required native / VST / VST3 / CLAP plugins compared against locally installed plugins,
//! - Referenced external sample paths.

use crate::AssetError;
use crate::cas::sanitize_audio_filename_strict;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

// Standard documented `.flp` text/data TLV event IDs.
const EV_TEXT_SAMPLE_PATH: u8 = 196;
const EV_TEXT_VERSION: u8 = 199;
const EV_TEXT_PLUGIN_NAME: u8 = 201;
const EV_TEXT_DISPLAY_NAME: u8 = 203;
const EV_DATA_PLUGIN_PARAMS: u8 = 212;
const EV_DATA_PLUGIN_STATE: u8 = 213;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlpSemanticDiff {
    pub added_plugins: Vec<String>,
    pub removed_plugins: Vec<String>,
    pub added_samples: Vec<String>,
    pub removed_samples: Vec<String>,
    pub channel_delta: i32,
    pub ppq_changed: Option<(u16, u16)>,
}

impl FlpSemanticDiff {
    pub fn is_empty(&self) -> bool {
        self.added_plugins.is_empty()
            && self.removed_plugins.is_empty()
            && self.added_samples.is_empty()
            && self.removed_samples.is_empty()
            && self.channel_delta == 0
            && self.ppq_changed.is_none()
    }

    pub fn summary_line(&self) -> Option<String> {
        let mut parts = Vec::new();
        if self.channel_delta > 0 {
            parts.push(format!("+{} channel(s)", self.channel_delta));
        } else if self.channel_delta < 0 {
            parts.push(format!("{} channel(s)", self.channel_delta));
        }
        if !self.added_plugins.is_empty() {
            parts.push(format!("+plugin: {}", self.added_plugins.join(", ")));
        }
        if !self.removed_plugins.is_empty() {
            parts.push(format!("-plugin: {}", self.removed_plugins.join(", ")));
        }
        if !self.added_samples.is_empty() {
            parts.push(format!("+{} sample(s)", self.added_samples.len()));
        }
        if let Some((old, new)) = self.ppq_changed {
            parts.push(format!("PPQ {old}->{new}"));
        }
        (!parts.is_empty()).then(|| parts.join(" • "))
    }
}

pub fn diff_flp_inspections(prev: &FlpInspection, next: &FlpInspection) -> FlpSemanticDiff {
    let prev_plugins: BTreeSet<&str> = prev.plugins.iter().map(String::as_str).collect();
    let next_plugins: BTreeSet<&str> = next.plugins.iter().map(String::as_str).collect();
    let prev_samples: BTreeSet<&str> = prev.samples.iter().map(String::as_str).collect();
    let next_samples: BTreeSet<&str> = next.samples.iter().map(String::as_str).collect();

    FlpSemanticDiff {
        added_plugins: next_plugins
            .difference(&prev_plugins)
            .map(|s| (*s).to_string())
            .collect(),
        removed_plugins: prev_plugins
            .difference(&next_plugins)
            .map(|s| (*s).to_string())
            .collect(),
        added_samples: next_samples
            .difference(&prev_samples)
            .map(|s| (*s).to_string())
            .collect(),
        removed_samples: prev_samples
            .difference(&next_samples)
            .map(|s| (*s).to_string())
            .collect(),
        channel_delta: next.channel_count_header as i32 - prev.channel_count_header as i32,
        ppq_changed: (prev.ppq != next.ppq && prev.ppq > 0 && next.ppq > 0)
            .then_some((prev.ppq, next.ppq)),
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlpInspection {
    pub fl_version: Option<String>,
    pub ppq: u16,
    pub channel_count_header: u16,
    pub plugins: Vec<String>,
    pub samples: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreflightReport {
    pub fl_version: Option<String>,
    pub version_safe_26_2_plus: bool,
    pub missing_plugins: Vec<String>,
    pub present_plugins: Vec<String>,
    pub missing_samples: Vec<String>,
}

/// Inspect `.flp` bytes read-only to extract FL version, plugins, and sample references.
pub fn inspect_flp_bytes(data: &[u8]) -> Result<FlpInspection, AssetError> {
    if data.len() < 22 || &data[0..4] != b"FLhd" {
        return Err(AssetError::InvalidFlp("missing FLhd header".into()));
    }
    let hdr_len = u32::from_le_bytes(data[4..8].try_into().unwrap()) as usize;
    let Some(dt_start) = 8usize.checked_add(hdr_len) else {
        return Err(AssetError::InvalidFlp("overflowing FLhd chunk".into()));
    };
    if hdr_len < 6 || dt_start.checked_add(8).is_none_or(|min| min > data.len()) {
        return Err(AssetError::InvalidFlp("truncated FLhd chunk".into()));
    }
    let channel_count_header = u16::from_le_bytes(data[10..12].try_into().unwrap());
    let ppq = u16::from_le_bytes(data[12..14].try_into().unwrap());

    if &data[dt_start..dt_start + 4] != b"FLdt" {
        return Err(AssetError::InvalidFlp("missing FLdt chunk".into()));
    }
    let dt_len = u32::from_le_bytes(data[dt_start + 4..dt_start + 8].try_into().unwrap()) as usize;
    let mut pos = dt_start + 8;
    let Some(end) = pos.checked_add(dt_len) else {
        return Err(AssetError::InvalidFlp("overflowing FLdt chunk".into()));
    };
    if end > data.len() {
        return Err(AssetError::InvalidFlp("truncated FLdt chunk".into()));
    }

    let mut fl_version = None;
    let mut plugins_set = BTreeSet::new();
    let mut samples_set = BTreeSet::new();
    let mut last_internal_plugin: Option<String> = None;

    while pos < end {
        let ev = data[pos];
        pos += 1;
        if ev < 64 {
            if pos + 1 > end {
                return Err(AssetError::InvalidFlp("truncated 1-byte event".into()));
            }
            pos += 1;
        } else if ev < 128 {
            if pos + 2 > end {
                return Err(AssetError::InvalidFlp("truncated 2-byte event".into()));
            }
            pos += 2;
        } else if ev < 192 {
            if pos + 4 > end {
                return Err(AssetError::InvalidFlp("truncated 4-byte event".into()));
            }
            pos += 4;
        } else {
            // Variable-length LEB128 data event.
            let mut len: usize = 0;
            let mut shift = 0u32;
            let mut terminated = false;
            while pos < end {
                let b = data[pos];
                pos += 1;
                len |= ((b & 0x7F) as usize) << shift;
                if (b & 0x80) == 0 {
                    terminated = true;
                    break;
                }
                shift += 7;
                if shift > 28 {
                    return Err(AssetError::InvalidFlp("overflowing LEB128 length".into()));
                }
            }
            if !terminated {
                return Err(AssetError::InvalidFlp("unterminated LEB128 length".into()));
            }
            let Some(next_pos) = pos.checked_add(len) else {
                return Err(AssetError::InvalidFlp("overflowing event length".into()));
            };
            if next_pos > end {
                return Err(AssetError::InvalidFlp(
                    "truncated variable-length event".into(),
                ));
            }
            let payload = &data[pos..next_pos];
            pos = next_pos;

            match ev {
                EV_TEXT_VERSION => {
                    let s = decode_flp_string(payload);
                    if !s.is_empty() {
                        fl_version = Some(s);
                    }
                }
                EV_TEXT_SAMPLE_PATH => {
                    let s = decode_flp_string(payload);
                    if !s.is_empty() {
                        samples_set.insert(s);
                    }
                }
                EV_TEXT_PLUGIN_NAME => {
                    let s = decode_flp_string(payload);
                    if !s.is_empty() {
                        if !s.eq_ignore_ascii_case("Fruity Wrapper") {
                            plugins_set.insert(s.clone());
                        }
                        last_internal_plugin = Some(s);
                    } else {
                        last_internal_plugin = None;
                    }
                }
                EV_TEXT_DISPLAY_NAME => {
                    // When Fruity Wrapper wraps a third-party VST/VST3/CLAP, event 203 often holds
                    // the wrapped plugin's default display name if not renamed.
                    if last_internal_plugin
                        .as_deref()
                        .is_some_and(|p| p.eq_ignore_ascii_case("Fruity Wrapper"))
                    {
                        let s = decode_flp_string(payload);
                        if !s.is_empty() {
                            plugins_set.insert(s);
                        }
                    }
                }
                EV_DATA_PLUGIN_PARAMS | EV_DATA_PLUGIN_STATE
                    if last_internal_plugin
                        .as_deref()
                        .is_some_and(|p| p.eq_ignore_ascii_case("Fruity Wrapper")) =>
                {
                    if let Some(vst_name) = extract_wrapper_plugin_name(payload) {
                        plugins_set.insert(vst_name);
                    }
                }
                _ => {}
            }
        }
    }

    Ok(FlpInspection {
        fl_version,
        ppq,
        channel_count_header,
        plugins: plugins_set.into_iter().collect(),
        samples: samples_set.into_iter().collect(),
    })
}

pub fn inspect_flp_file(path: &Path) -> Result<FlpInspection, AssetError> {
    let bytes = fs::read(path)?;
    inspect_flp_bytes(&bytes)
}

/// Scan FL Studio's local Plugin Database (`Documents/Image-Line/FL Studio/Presets/Plugin database`,
/// including `Installed`, `Generators`, and `Effects`) plus standard macOS system audio plugin
/// folders (`/Library/Audio/Plug-Ins` & `~/Library/Audio/Plug-Ins`) to collect installed native,
/// VST, VST3, AU, and CLAP plugin names (case-normalized).
pub fn scan_installed_plugins(fl_user_data_dir: &Path) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    // Always include built-in FL core devices that don't have separate .fst entries.
    for builtin in [
        "sampler",
        "fruity wrapper",
        "layer",
        "audio clip",
        "automation clip",
    ] {
        insert_plugin_variants(&mut found, builtin);
    }
    let db_root = fl_user_data_dir.join("Presets").join("Plugin database");
    walk_fst_names(&db_root, &mut found, 0);

    #[cfg(target_os = "macos")]
    {
        let mut roots = vec![std::path::PathBuf::from("/Library/Audio/Plug-Ins")];
        if let Some(home) = std::env::var_os("HOME") {
            roots.push(std::path::PathBuf::from(home).join("Library/Audio/Plug-Ins"));
        }
        for root in roots {
            for sub in ["VST3", "CLAP", "VST", "Components"] {
                walk_macos_plugin_bundles(&root.join(sub), &mut found, 0);
            }
        }
    }

    found
}

const MAX_PLUGIN_SCAN_DEPTH: usize = 8;

fn insert_plugin_variants(out: &mut BTreeSet<String>, raw: &str) {
    let lower = normalize_plugin_name(raw);
    if !lower.is_empty() {
        out.insert(lower);
    }
    let compact = compact_plugin_name(raw);
    if !compact.is_empty() {
        out.insert(compact);
    }
}

fn walk_fst_names(dir: &Path, out: &mut BTreeSet<String>, depth: usize) {
    if depth > MAX_PLUGIN_SCAN_DEPTH {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let p = entry.path();
        if ft.is_dir() {
            walk_fst_names(&p, out, depth + 1);
        } else if ft.is_file()
            && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("fst"))
            && let Some(stem) = p.file_stem().and_then(|s| s.to_str())
        {
            insert_plugin_variants(out, stem);
        }
    }
}

#[cfg(target_os = "macos")]
fn walk_macos_plugin_bundles(dir: &Path, out: &mut BTreeSet<String>, depth: usize) {
    if depth > MAX_PLUGIN_SCAN_DEPTH {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let p = entry.path();
        let is_bundle = p.extension().is_some_and(|ext| {
            ext.eq_ignore_ascii_case("vst3")
                || ext.eq_ignore_ascii_case("clap")
                || ext.eq_ignore_ascii_case("vst")
                || ext.eq_ignore_ascii_case("component")
        });
        if is_bundle {
            if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                insert_plugin_variants(out, stem);
            }
        } else if ft.is_dir() {
            walk_macos_plugin_bundles(&p, out, depth + 1);
        }
    }
}

fn normalize_plugin_name(name: &str) -> String {
    name.trim().to_ascii_lowercase()
}

fn compact_plugin_name(name: &str) -> String {
    name.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// Check whether an FL version string satisfies the >= 26.2 security floor.
pub fn is_fl_version_26_2_or_newer(version: &str) -> bool {
    let mut parts = version.split('.').filter_map(|p| p.parse::<u32>().ok());
    let Some(major) = parts.next() else {
        return false;
    };
    let minor = parts.next().unwrap_or(0);
    major > 26 || (major == 26 && minor >= 2)
}

/// True if a project saved with FL Studio `saved` is newer than the local FL Studio `local`,
/// which makes FL Studio ask before opening it. Compares major.minor.release only: a
/// `.flp` also records the build number, the running FL Studio does not report one.
pub fn is_saved_with_newer_fl(saved: &str, local: &str) -> bool {
    match (fl_release(saved), fl_release(local)) {
        (Some(saved), Some(local)) => saved > local,
        _ => false,
    }
}

/// `[major, minor, release]` of an FL Studio version string such as `26.2.0.5858`.
fn fl_release(version: &str) -> Option<[u32; 3]> {
    let mut parts = version.split('.').map(|p| p.parse::<u32>().ok());
    Some([parts.next()??, parts.next()??, parts.next()??])
}

/// Result of resolving `.flp`-referenced sample paths on the sender's machine before bundling.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResolvedSampleSet {
    pub files: Vec<PathBuf>,
    pub unresolved: Vec<String>,
    pub basename_collisions: Vec<String>,
}

/// Safely resolve non-factory sample paths referenced inside an `.flp` on the sender's machine.
///
/// Security invariants:
/// - NEVER probes UNC / network paths (`\\server\share`, `//server/share`) — prevents Windows NTLM leaks.
/// - Skips factory content (`%FLStudioFactoryData%`) shipped with every FL Studio install.
/// - Enforces strict audio extension allowlist via `sanitize_audio_filename_strict`.
/// - Detects case-insensitive basename collisions across resolved files.
pub fn resolve_local_sample_paths(
    samples: &[String],
    flp_path: &Path,
    fl_user_data_dir: Option<&Path>,
) -> ResolvedSampleSet {
    let mut out = ResolvedSampleSet::default();
    let mut seen_canon: BTreeSet<PathBuf> = BTreeSet::new();
    let mut seen_basenames: BTreeMap<String, PathBuf> = BTreeMap::new();
    let flp_dir = flp_path.parent();
    let flmp_samples_dir = fl_user_data_dir.map(|d| d.join("Projects").join("FLMP_Samples"));

    for raw in samples {
        let trimmed = raw.trim();
        if trimmed.is_empty()
            || trimmed.starts_with("%FLStudioFactoryData%")
            || trimmed.starts_with("\\\\")
            || trimmed.starts_with("//")
        {
            continue;
        }
        let Some(safe_base) = safe_sample_basename(trimmed) else {
            continue;
        };
        if sanitize_audio_filename_strict(safe_base).is_err() {
            continue;
        }

        let mut candidates: Vec<PathBuf> = Vec::new();
        // 1. Expand FL Studio user-data macros (`%FLStudioUserData%`, `%FLStudioProjects%`).
        if let Some(ud) = fl_user_data_dir {
            if let Some(rest) = trimmed
                .strip_prefix("%FLStudioUserData%")
                .or_else(|| trimmed.strip_prefix("%FLStudioUserData%\\"))
                .or_else(|| trimmed.strip_prefix("%FLStudioUserData%/"))
            {
                let rel = normalize_rel_path(rest);
                if !rel.as_os_str().is_empty() {
                    candidates.push(ud.join(rel));
                }
            } else if let Some(rest) = trimmed
                .strip_prefix("%FLStudioProjects%")
                .or_else(|| trimmed.strip_prefix("%FLStudioProjects%\\"))
                .or_else(|| trimmed.strip_prefix("%FLStudioProjects%/"))
            {
                let rel = normalize_rel_path(rest);
                if !rel.as_os_str().is_empty() {
                    candidates.push(ud.join("Projects").join(rel));
                }
            }
        }

        // 2. Direct local path (only if it has no leading UNC prefix and no unresolved `%...%` macro).
        if !trimmed.starts_with('%') {
            let direct = PathBuf::from(trimmed);
            if direct.is_absolute() {
                candidates.push(direct);
            } else if let Some(dir) = flp_dir {
                let rel = normalize_rel_path(trimmed);
                if !rel.as_os_str().is_empty() {
                    candidates.push(dir.join(rel));
                }
            }
        }

        // 3. Co-located next to the `.flp` (or `<flp_dir>/Samples/`) and `FLMP_Samples/`.
        if let Some(dir) = flp_dir {
            candidates.push(dir.join(safe_base));
            candidates.push(dir.join("Samples").join(safe_base));
        }
        if let Some(sdir) = &flmp_samples_dir {
            candidates.push(sdir.join(safe_base));
        }

        let resolved = candidates.into_iter().find_map(|cand| {
            let meta = fs::symlink_metadata(&cand).ok()?;
            if meta.file_type().is_symlink() || !meta.is_file() {
                return None;
            }
            fs::canonicalize(&cand).ok().filter(|p| p.is_file())
        });

        match resolved {
            Some(canon) => {
                if seen_canon.insert(canon.clone()) {
                    let base_lower = safe_base.to_ascii_lowercase();
                    if let Some(prev) = seen_basenames.get(&base_lower)
                        && prev != &canon
                    {
                        out.basename_collisions.push(safe_base.to_string());
                    } else {
                        seen_basenames.insert(base_lower, canon.clone());
                    }
                    out.files.push(canon);
                }
            }
            None => {
                out.unresolved.push(safe_base.to_string());
            }
        }
    }

    out
}

fn normalize_rel_path(raw: &str) -> PathBuf {
    let mut out = PathBuf::new();
    for seg in raw.split(['/', '\\']) {
        let s = seg.trim();
        if s.is_empty() || s == "." || s == ".." || s.contains(':') {
            continue;
        }
        out.push(s);
    }
    out
}

/// Compare an inspected `.flp` against the local peer's installed plugins and sample directory.
pub fn preflight_check(
    inspection: &FlpInspection,
    installed_plugins: &BTreeSet<String>,
    samples_dir: &Path,
) -> PreflightReport {
    preflight_check_with_extra_dir(inspection, installed_plugins, samples_dir, None)
}

/// Compare an inspected `.flp` against installed plugins plus both `samples_dir` and an optional
/// co-located session project directory.
pub fn preflight_check_with_extra_dir(
    inspection: &FlpInspection,
    installed_plugins: &BTreeSet<String>,
    samples_dir: &Path,
    session_dir: Option<&Path>,
) -> PreflightReport {
    let mut missing_plugins = Vec::new();
    let mut present_plugins = Vec::new();
    for p in &inspection.plugins {
        let norm = normalize_plugin_name(p);
        let compact = compact_plugin_name(p);
        if installed_plugins.contains(&norm)
            || (!compact.is_empty() && installed_plugins.contains(&compact))
        {
            present_plugins.push(p.clone());
        } else {
            missing_plugins.push(p.clone());
        }
    }

    let mut missing_samples = Vec::new();
    for s in &inspection.samples {
        // Factory packs (%FLStudioFactoryData%) ship with FL Studio installs.
        if s.starts_with("%FLStudioFactoryData%") {
            continue;
        }
        // SECURITY INVARIANT: NEVER call `.exists()` / `metadata()` on raw sample path strings
        // extracted from untrusted `.flp` files — on Windows, probing a UNC path such as
        // `\\attacker\share\sample.wav` triggers an automatic outbound SMB connection that leaks
        // the user's Net-NTLMv2 hash with zero clicks. Check ONLY the sanitized basename inside
        // our local `samples_dir`.
        let is_unc_or_network = s.starts_with("\\\\") || s.starts_with("//");
        let in_synced = !is_unc_or_network
            && safe_sample_basename(s).is_some_and(|base| {
                samples_dir.join(base).is_file()
                    || session_dir.is_some_and(|dir| dir.join(base).is_file())
            });
        if !in_synced {
            missing_samples.push(s.clone());
        }
    }

    let version_safe_26_2_plus = inspection
        .fl_version
        .as_deref()
        .is_some_and(is_fl_version_26_2_or_newer);

    PreflightReport {
        fl_version: inspection.fl_version.clone(),
        version_safe_26_2_plus,
        missing_plugins,
        present_plugins,
        missing_samples,
    }
}

fn safe_sample_basename(raw: &str) -> Option<&str> {
    let base = raw.rsplit(['/', '\\']).next()?.trim();
    if base.is_empty()
        || base == "."
        || base == ".."
        || base.starts_with('.')
        || base.contains(':')
        || base.chars().any(char::is_control)
    {
        return None;
    }
    Some(base)
}

fn decode_flp_string(payload: &[u8]) -> String {
    // FL Studio >= 12 stores most strings as UTF-16LE with trailing NUL; older/version strings as ASCII/UTF-8.
    let looks_utf16 = payload.len() >= 4
        && payload.len().is_multiple_of(2)
        && payload[1] == 0
        && payload[0].is_ascii_graphic();
    if looks_utf16 {
        let units: Vec<u16> = payload
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&u| u != 0)
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        let trimmed = match payload.iter().position(|&b| b == 0) {
            Some(i) => &payload[..i],
            None => payload,
        };
        String::from_utf8_lossy(trimmed).into_owned()
    }
}

/// Best-effort read-only scan of Fruity Wrapper TLV header (type 54 / 55 holds plugin filename/name).
fn extract_wrapper_plugin_name(payload: &[u8]) -> Option<String> {
    // Fruity Wrapper TLV subchunks: [type: u32 LE][len: u32 LE][reserved: u32][data: len bytes]
    // Starts after a 4-byte wrapper header version.
    if payload.len() < 16 {
        return None;
    }
    let mut pos = 4usize;
    while pos + 12 <= payload.len() {
        let sub_type = u32::from_le_bytes(payload[pos..pos + 4].try_into().ok()?);
        let sub_len = u32::from_le_bytes(payload[pos + 4..pos + 8].try_into().ok()?) as usize;
        pos += 12;
        if sub_len > 512 || pos + sub_len > payload.len() {
            break;
        }
        // Type 54 = VST/VST3 plugin name, Type 55 = filename
        if sub_type == 54 || sub_type == 55 {
            let s = decode_flp_string(&payload[pos..pos + sub_len]);
            if !s.is_empty() && s.is_ascii() {
                return Some(s);
            }
        }
        pos += sub_len;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspects_synthetic_flp_and_preflights_missing_plugins() {
        let mut flp = Vec::new();
        flp.extend_from_slice(b"FLhd");
        flp.extend_from_slice(&6u32.to_le_bytes());
        flp.extend_from_slice(&0u16.to_le_bytes());
        flp.extend_from_slice(&2u16.to_le_bytes()); // 2 channels
        flp.extend_from_slice(&96u16.to_le_bytes()); // PPQ 96

        let mut dt = Vec::new();
        // Version event 199: "26.2.0.5858\0"
        let ver = b"26.2.0.5858\0";
        dt.push(EV_TEXT_VERSION);
        dt.push(ver.len() as u8);
        dt.extend_from_slice(ver);

        // Plugin event 201: "Serum 2\0"
        let plug = b"Serum 2\0";
        dt.push(EV_TEXT_PLUGIN_NAME);
        dt.push(plug.len() as u8);
        dt.extend_from_slice(plug);

        // Sample event 196: Windows path + hostile UNC path (must never trigger SMB probe)
        let smp = b"C:\\definitely_not_on_disk_flmp_kick.wav\0";
        dt.push(EV_TEXT_SAMPLE_PATH);
        dt.push(smp.len() as u8);
        dt.extend_from_slice(smp);

        let unc = b"\\\\198.51.100.99\\share\\ntlm_trap.wav\0";
        dt.push(EV_TEXT_SAMPLE_PATH);
        dt.push(unc.len() as u8);
        dt.extend_from_slice(unc);

        flp.extend_from_slice(b"FLdt");
        flp.extend_from_slice(&(dt.len() as u32).to_le_bytes());
        flp.extend_from_slice(&dt);

        let info = inspect_flp_bytes(&flp).unwrap();
        assert_eq!(info.fl_version.as_deref(), Some("26.2.0.5858"));
        assert_eq!(info.ppq, 96);
        assert_eq!(info.plugins, vec!["Serum 2"]);
        assert_eq!(info.samples.len(), 2);

        let mut installed = BTreeSet::new();
        installed.insert("fruity limiter".to_string());
        let report = preflight_check(&info, &installed, Path::new("nonexistent"));
        assert!(report.version_safe_26_2_plus);
        assert_eq!(report.missing_plugins, vec!["Serum 2"]);
        assert_eq!(report.missing_samples.len(), 2);
        assert!(!is_fl_version_26_2_or_newer("26.1.7"));
        assert!(is_fl_version_26_2_or_newer("26.2.0.5858"));
    }

    #[test]
    fn newer_fl_is_detected_from_major_minor_release() {
        assert!(is_saved_with_newer_fl("26.2.2.5735", "26.2.0"));
        assert!(is_saved_with_newer_fl("27.0.0.1", "26.9.9"));
        assert!(!is_saved_with_newer_fl("26.2.0.5858", "26.2.0"));
        assert!(!is_saved_with_newer_fl("26.2.0.5858", "26.2.2"));
        assert!(!is_saved_with_newer_fl("unknown", "26.2.0"));
        assert!(!is_saved_with_newer_fl("26.2.2.5735", ""));
    }

    #[test]
    fn rejects_truncated_flp_and_computes_semantic_diff() {
        let mut truncated = Vec::new();
        truncated.extend_from_slice(b"FLhd");
        truncated.extend_from_slice(&6u32.to_le_bytes());
        truncated.extend_from_slice(&[0, 0, 2, 0, 96, 0]);
        truncated.extend_from_slice(b"FLdt");
        truncated.extend_from_slice(&50u32.to_le_bytes());
        truncated.extend_from_slice(&[199, 2, b'2', b'6']);
        assert!(inspect_flp_bytes(&truncated).is_err());

        let prev = FlpInspection {
            fl_version: Some("26.2.0".into()),
            ppq: 96,
            channel_count_header: 4,
            plugins: vec!["FL Keys".into()],
            samples: vec!["Kick.wav".into()],
        };
        let next = FlpInspection {
            fl_version: Some("26.2.0".into()),
            ppq: 96,
            channel_count_header: 6,
            plugins: vec!["FL Keys".into(), "Serum 2".into()],
            samples: vec!["Kick.wav".into(), "Snare.wav".into()],
        };
        let diff = diff_flp_inspections(&prev, &next);
        let line = diff.summary_line().unwrap();
        assert!(line.contains("+2 channel(s)"));
        assert!(line.contains("Serum 2"));
        assert!(line.contains("+1 sample(s)"));
    }

    #[test]
    fn resolves_local_samples_with_macros_and_detects_collisions_without_probing_unc() {
        let dir = std::env::temp_dir().join(format!("flmp_sample_resolve_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let ud = dir.join("FL_UserData");
        let proj = dir.join("BeatFolder");
        let alt = dir.join("AltFolder");
        fs::create_dir_all(ud.join("Audio")).unwrap();
        fs::create_dir_all(&proj).unwrap();
        fs::create_dir_all(&alt).unwrap();

        let flp_path = proj.join("beat.flp");
        fs::write(&flp_path, b"FLhd").unwrap();
        let s1 = ud.join("Audio").join("808_Spin.wav");
        let s2 = proj.join("kick.wav");
        let s3 = alt.join("KICK.WAV");
        fs::write(&s1, b"RIFF1").unwrap();
        fs::write(&s2, b"RIFF2").unwrap();
        fs::write(&s3, b"RIFF3").unwrap();

        let refs = vec![
            "%FLStudioFactoryData%\\Packs\\Drums\\Kicks\\Stock.wav".to_string(),
            "%FLStudioUserData%\\Audio\\808_Spin.wav".to_string(),
            "kick.wav".to_string(),
            s3.to_string_lossy().into_owned(),
            "\\\\198.51.100.99\\share\\ntlm.wav".to_string(),
            "C:\\nonexistent\\missing_snare.wav".to_string(),
        ];

        let res = resolve_local_sample_paths(&refs, &flp_path, Some(&ud));
        assert_eq!(res.files.len(), 3, "expected 3 resolved local samples");
        assert_eq!(
            res.unresolved,
            vec!["missing_snare.wav"],
            "missing sample should be reported while factory & UNC paths are skipped"
        );
        assert_eq!(
            res.basename_collisions.len(),
            1,
            "case-insensitive basename collision (kick.wav vs KICK.WAV) must be detected"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
