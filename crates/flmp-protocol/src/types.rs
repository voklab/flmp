use serde::{Deserialize, Serialize};
use std::fmt;

pub const MAX_OP_TEXT_BYTES: usize = 256;
pub const MAX_OPS_PER_BATCH: usize = 4_096;
pub const MAX_NOTES_PER_BATCH: usize = 16_384;
pub const MAX_ASSET_CHUNKS: usize = 4_096;
pub const MAX_ASSET_CHUNK_BYTES: u32 = 256 * 1024;
pub const MAX_ASSET_TOTAL_BYTES: u64 = 256 * 1024 * 1024;

const ALLOWED_AUDIO_EXTENSIONS: &[&str] = &[
    "wav", "flac", "ogg", "mp3", "opus", "m4a", "wv", "aif", "aiff",
];

fn is_bidi_char(c: char) -> bool {
    matches!(
        c,
        '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

/// Strip control characters and Unicode bidirectional overrides, trim whitespace, and cap length.
pub fn sanitize_display_name(raw: &str, max_chars: usize) -> String {
    raw.chars()
        .filter(|&c| !c.is_control() && !is_bidi_char(c))
        .collect::<String>()
        .trim()
        .chars()
        .take(max_chars)
        .collect()
}

/// Sanitize and validate an untrusted shared audio filename across Windows and macOS:
/// strips any `/` or `\` path components, forbids dotfiles, Windows reserved device names,
/// NTFS alternate data streams (`:`), and non-audio extensions (preventing `.exe`/`.bat`/`.command` drops).
pub fn sanitize_audio_filename(raw: &str) -> Option<String> {
    let base = raw.rsplit(['/', '\\']).next()?.trim();
    if base.is_empty() || base.len() > 200 || base.starts_with('.') {
        return None;
    }
    if base.chars().any(|c| {
        c.is_control()
            || is_bidi_char(c)
            || matches!(c, ':' | '<' | '>' | '"' | '|' | '?' | '*' | '/' | '\\')
    }) {
        return None;
    }
    let clean = base.trim_end_matches(['.', ' ']);
    let (stem, ext) = clean.rsplit_once('.')?;
    let stem = stem.trim();
    if stem.is_empty() {
        return None;
    }
    let ext_lower = ext.to_ascii_lowercase();
    if !ALLOWED_AUDIO_EXTENSIONS.contains(&ext_lower.as_str()) {
        return None;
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
        return None;
    }
    Some(format!("{stem}.{ext_lower}"))
}

/// 32-byte Ed25519 peer identity (matches `iroh::EndpointId`).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PeerId(pub [u8; 32]);

impl PeerId {
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Short human-readable hex prefix for logs and presence UI.
    pub fn short(&self) -> String {
        format!(
            "{:02x}{:02x}{:02x}{:02x}",
            self.0[0], self.0[1], self.0[2], self.0[3]
        )
    }
}

impl fmt::Debug for PeerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Peer({})", self.short())
    }
}

impl fmt::Display for PeerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.short())
    }
}

/// Access role assigned by the session host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    Host,
    Editor,
    ReadOnly,
}

impl Role {
    pub fn can_edit(self) -> bool {
        matches!(self, Role::Host | Role::Editor)
    }
}

/// Public identity of a connected participant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerInfo {
    pub id: PeerId,
    pub name: String,
    pub color: [u8; 3],
    pub role: Role,
}

/// Canonical address of any live-synchronized parameter in FL Studio 2026.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum TargetId {
    // Global transport & project controls
    Tempo,
    MainVolume,
    MainShuffle,
    MainPitch,

    // Mixer track parameters (track 0 = Master, 1..=511 = Inserts)
    MixerVolume {
        track: u16,
    },
    MixerPan {
        track: u16,
    },
    MixerStereoSep {
        track: u16,
    },
    MixerMute {
        track: u16,
    },
    MixerSolo {
        track: u16,
    },
    MixerPolarity {
        track: u16,
    },
    MixerSwapLR {
        track: u16,
    },
    MixerName {
        track: u16,
    },
    MixerColor {
        track: u16,
    },
    MixerRoute {
        src: u16,
        dst: u16,
    },
    MixerRouteLevel {
        src: u16,
        dst: u16,
    },
    MixerEqGain {
        track: u16,
        band: u16,
    },
    MixerEqFreq {
        track: u16,
        band: u16,
    },
    MixerEqBw {
        track: u16,
        band: u16,
    },
    MixerArm {
        track: u16,
    },
    MixerSlotsEnabled {
        track: u16,
    },
    MixerSlotMute {
        track: u16,
        slot: u16,
    },
    MixerSlotMix {
        track: u16,
        slot: u16,
    },

    // Channel rack parameters (global unfiltered channel index)
    ChannelVolume {
        channel: u16,
    },
    ChannelPan {
        channel: u16,
    },
    ChannelPitch {
        channel: u16,
    },
    ChannelMute {
        channel: u16,
    },
    ChannelSolo {
        channel: u16,
    },
    ChannelTargetMixer {
        channel: u16,
    },
    ChannelName {
        channel: u16,
    },
    ChannelColor {
        channel: u16,
    },

    // Step sequencer grid bit (pattern 1-based, global channel index, step 0-based)
    StepBit {
        pattern: u16,
        channel: u16,
        step: u16,
    },

    // Plugin parameter (slot == -1 => generator channel; slot >= 0 => mixer track effect slot)
    PluginParam {
        index: u16,
        slot: i16,
        param: u16,
    },

    // Pattern metadata
    PatternName {
        pattern: u16,
    },
    PatternColor {
        pattern: u16,
    },
}

impl TargetId {
    /// Whether this target represents a continuous drag control (eligible for deadband & datagram preview).
    pub fn is_continuous(self) -> bool {
        matches!(
            self,
            TargetId::Tempo
                | TargetId::MainVolume
                | TargetId::MainShuffle
                | TargetId::MainPitch
                | TargetId::MixerVolume { .. }
                | TargetId::MixerPan { .. }
                | TargetId::MixerStereoSep { .. }
                | TargetId::MixerRouteLevel { .. }
                | TargetId::MixerEqGain { .. }
                | TargetId::MixerEqFreq { .. }
                | TargetId::MixerEqBw { .. }
                | TargetId::MixerSlotMix { .. }
                | TargetId::ChannelVolume { .. }
                | TargetId::ChannelPan { .. }
                | TargetId::ChannelPitch { .. }
                | TargetId::PluginParam { .. }
        )
    }

    pub fn is_in_bounds(self) -> bool {
        match self {
            TargetId::Tempo
            | TargetId::MainVolume
            | TargetId::MainShuffle
            | TargetId::MainPitch => true,
            TargetId::MixerVolume { track }
            | TargetId::MixerPan { track }
            | TargetId::MixerStereoSep { track }
            | TargetId::MixerMute { track }
            | TargetId::MixerSolo { track }
            | TargetId::MixerPolarity { track }
            | TargetId::MixerSwapLR { track }
            | TargetId::MixerName { track }
            | TargetId::MixerColor { track }
            | TargetId::MixerArm { track }
            | TargetId::MixerSlotsEnabled { track } => track <= 512,
            TargetId::MixerSlotMute { track, slot } | TargetId::MixerSlotMix { track, slot } => {
                track <= 512 && slot < 64
            }
            TargetId::MixerEqGain { track, band }
            | TargetId::MixerEqFreq { track, band }
            | TargetId::MixerEqBw { track, band } => track <= 512 && band <= 2,
            TargetId::MixerRoute { src, dst } | TargetId::MixerRouteLevel { src, dst } => {
                src <= 512 && dst <= 512
            }
            TargetId::ChannelVolume { channel }
            | TargetId::ChannelPan { channel }
            | TargetId::ChannelPitch { channel }
            | TargetId::ChannelMute { channel }
            | TargetId::ChannelSolo { channel }
            | TargetId::ChannelTargetMixer { channel }
            | TargetId::ChannelName { channel }
            | TargetId::ChannelColor { channel } => channel <= 1024,
            TargetId::StepBit {
                pattern,
                channel,
                step,
            } => pattern <= 1024 && channel <= 1024 && step <= 1024,
            TargetId::PluginParam { index, slot, param } => {
                index <= 1024 && (-1..=64).contains(&slot) && param <= 32_768
            }
            TargetId::PatternName { pattern } | TargetId::PatternColor { pattern } => {
                pattern <= 1024
            }
        }
    }

    /// Fixed numeric tuple `(tag, a, b, c)` matching the Python FL controller script wire encoding.
    pub fn to_wire_tuple(self) -> (u8, u16, u16, u16) {
        match self {
            TargetId::Tempo => (1, 0, 0, 0),
            TargetId::MainVolume => (2, 0, 0, 0),
            TargetId::MainShuffle => (3, 0, 0, 0),
            TargetId::MainPitch => (4, 0, 0, 0),
            TargetId::MixerVolume { track } => (10, track, 0, 0),
            TargetId::MixerPan { track } => (11, track, 0, 0),
            TargetId::MixerStereoSep { track } => (12, track, 0, 0),
            TargetId::MixerMute { track } => (13, track, 0, 0),
            TargetId::MixerSolo { track } => (14, track, 0, 0),
            TargetId::MixerPolarity { track } => (15, track, 0, 0),
            TargetId::MixerSwapLR { track } => (16, track, 0, 0),
            TargetId::MixerName { track } => (17, track, 0, 0),
            TargetId::MixerColor { track } => (18, track, 0, 0),
            TargetId::MixerRoute { src, dst } => (19, src, dst, 0),
            TargetId::MixerRouteLevel { src, dst } => (20, src, dst, 0),
            TargetId::MixerEqGain { track, band } => (21, track, band, 0),
            TargetId::MixerEqFreq { track, band } => (22, track, band, 0),
            TargetId::MixerEqBw { track, band } => (23, track, band, 0),
            TargetId::MixerArm { track } => (24, track, 0, 0),
            TargetId::MixerSlotsEnabled { track } => (25, track, 0, 0),
            TargetId::MixerSlotMute { track, slot } => (26, track, slot, 0),
            TargetId::MixerSlotMix { track, slot } => (27, track, slot, 0),
            TargetId::ChannelVolume { channel } => (30, channel, 0, 0),
            TargetId::ChannelPan { channel } => (31, channel, 0, 0),
            TargetId::ChannelPitch { channel } => (32, channel, 0, 0),
            TargetId::ChannelMute { channel } => (33, channel, 0, 0),
            TargetId::ChannelSolo { channel } => (34, channel, 0, 0),
            TargetId::ChannelTargetMixer { channel } => (35, channel, 0, 0),
            TargetId::ChannelName { channel } => (36, channel, 0, 0),
            TargetId::ChannelColor { channel } => (37, channel, 0, 0),
            TargetId::StepBit {
                pattern,
                channel,
                step,
            } => (40, pattern, channel, step),
            TargetId::PluginParam { index, slot, param } => (50, index, slot as u16, param),
            TargetId::PatternName { pattern } => (60, pattern, 0, 0),
            TargetId::PatternColor { pattern } => (61, pattern, 0, 0),
        }
    }

    pub fn from_wire_tuple(tag: u8, a: u16, b: u16, c: u16) -> Option<Self> {
        Some(match tag {
            1 => TargetId::Tempo,
            2 => TargetId::MainVolume,
            3 => TargetId::MainShuffle,
            4 => TargetId::MainPitch,
            10 => TargetId::MixerVolume { track: a },
            11 => TargetId::MixerPan { track: a },
            12 => TargetId::MixerStereoSep { track: a },
            13 => TargetId::MixerMute { track: a },
            14 => TargetId::MixerSolo { track: a },
            15 => TargetId::MixerPolarity { track: a },
            16 => TargetId::MixerSwapLR { track: a },
            17 => TargetId::MixerName { track: a },
            18 => TargetId::MixerColor { track: a },
            19 => TargetId::MixerRoute { src: a, dst: b },
            20 => TargetId::MixerRouteLevel { src: a, dst: b },
            21 => TargetId::MixerEqGain { track: a, band: b },
            22 => TargetId::MixerEqFreq { track: a, band: b },
            23 => TargetId::MixerEqBw { track: a, band: b },
            24 => TargetId::MixerArm { track: a },
            25 => TargetId::MixerSlotsEnabled { track: a },
            26 => TargetId::MixerSlotMute { track: a, slot: b },
            27 => TargetId::MixerSlotMix { track: a, slot: b },
            30 => TargetId::ChannelVolume { channel: a },
            31 => TargetId::ChannelPan { channel: a },
            32 => TargetId::ChannelPitch { channel: a },
            33 => TargetId::ChannelMute { channel: a },
            34 => TargetId::ChannelSolo { channel: a },
            35 => TargetId::ChannelTargetMixer { channel: a },
            36 => TargetId::ChannelName { channel: a },
            37 => TargetId::ChannelColor { channel: a },
            40 => TargetId::StepBit {
                pattern: a,
                channel: b,
                step: c,
            },
            50 => TargetId::PluginParam {
                index: a,
                slot: b as i16,
                param: c,
            },
            60 => TargetId::PatternName { pattern: a },
            61 => TargetId::PatternColor { pattern: a },
            _ => return None,
        })
    }
}

/// Typed value carried by a live operation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum OpValue {
    F32(f32),
    I32(i32),
    Bool(bool),
    Text(String),
}

impl OpValue {
    pub fn is_valid(&self) -> bool {
        match self {
            OpValue::F32(v) => v.is_finite(),
            OpValue::I32(_) | OpValue::Bool(_) => true,
            OpValue::Text(s) => {
                s.len() <= MAX_OP_TEXT_BYTES
                    && !s.chars().any(|c| c.is_control() || is_bidi_char(c))
            }
        }
    }

    /// Float deadband equality (used for echo suppression and no-op filtering).
    pub fn approx_eq(&self, other: &Self) -> bool {
        match (self, other) {
            (OpValue::F32(a), OpValue::F32(b)) => (a - b).abs() < 1e-4,
            (OpValue::I32(a), OpValue::I32(b)) => a == b,
            (OpValue::Bool(a), OpValue::Bool(b)) => a == b,
            (OpValue::Text(a), OpValue::Text(b)) => a == b,
            _ => false,
        }
    }

    /// Canonical deterministic byte representation for hashing (normalizes -0.0 and NaN).
    pub fn write_canonical(&self, out: &mut Vec<u8>) {
        match self {
            OpValue::F32(v) => {
                out.push(0);
                let norm = if *v == 0.0 {
                    0.0f32.to_bits()
                } else if v.is_nan() {
                    f32::NAN.to_bits()
                } else {
                    // Quantize to 1e-4 buckets so tiny float jitter between FL versions stays hash-stable.
                    let q = (*v * 10_000.0).round() as i32;
                    q as u32
                };
                out.extend_from_slice(&norm.to_le_bytes());
            }
            OpValue::I32(v) => {
                out.push(1);
                out.extend_from_slice(&v.to_le_bytes());
            }
            OpValue::Bool(b) => {
                out.push(2);
                out.push(u8::from(*b));
            }
            OpValue::Text(s) => {
                out.push(3);
                let bytes = s.as_bytes();
                out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
                out.extend_from_slice(bytes);
            }
        }
    }
}

/// A single live parameter edit proposed by a peer or FL controller script.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LiveOp {
    pub target: TargetId,
    pub value: OpValue,
    /// True for discrete edits or the final settled value of a knob/fader drag.
    pub gesture_end: bool,
}

impl LiveOp {
    pub fn is_valid(&self) -> bool {
        self.target.is_in_bounds() && self.value.is_valid()
    }
}

/// An operation accepted and monotonically ordered by the session host.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StampedOp {
    pub rev: u64,
    pub actor: PeerId,
    pub op: LiveOp,
    pub timestamp_ms: u64,
    #[serde(default)]
    pub is_undo: bool,
}

/// Semantic presence update (no raw screen coordinates; uses FL's semantic focus & selection).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresenceState {
    pub peer: PeerId,
    pub focused_window: i32,
    pub active_pattern: u16,
    pub selected_channel: u16,
    pub selected_mixer: u16,
    pub editing_target: Option<TargetId>,
}

/// Full 16-field FL Studio Piano Roll note representation (`flpianoroll.Note`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NoteItem {
    pub number: i32,
    pub time: i32,
    pub length: i32,
    pub group: i32,
    pub pan: f32,
    pub velocity: f32,
    pub release: f32,
    pub color: i32,
    pub fcut: f32,
    pub fres: f32,
    pub pitchofs: f32,
    pub slide: bool,
    pub porta: bool,
    pub muted: bool,
    pub selected: bool,
    pub repeats: i32,
}

impl NoteItem {
    pub fn is_valid(&self) -> bool {
        (0..=131).contains(&self.number)
            && self.time >= 0
            && self.length >= 0
            && self.pan.is_finite()
            && self.velocity.is_finite()
            && self.release.is_finite()
            && self.fcut.is_finite()
            && self.fres.is_finite()
            && self.pitchofs.is_finite()
    }
}

/// Tier-2 note payload for one `(pattern, channel)` piano roll.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NoteBatch {
    pub pattern: u16,
    pub channel: u16,
    pub ppq: u16,
    pub notes: Vec<NoteItem>,
}

impl NoteBatch {
    pub fn is_valid(&self) -> bool {
        self.pattern <= 1024
            && self.channel <= 1024
            && (24..=960).contains(&self.ppq)
            && self.notes.len() <= MAX_NOTES_PER_BATCH
            && self.notes.iter().all(NoteItem::is_valid)
    }
}

/// Compact structural fingerprint of the local FL Studio project (excludes editable display names/colors/knobs).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TopologySummary {
    pub channel_count: u16,
    pub fx_slot_count: u16,
    pub topology_hash: u64,
}

impl TopologySummary {
    pub fn is_populated(&self) -> bool {
        self.topology_hash != 0 || self.channel_count > 0 || self.fx_slot_count > 0
    }
}

/// Instant broadcast when a collaborator adds/replaces/deletes a plugin, FX slot, or sample.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StructureNotice {
    pub peer: PeerId,
    pub topology: TopologySummary,
    pub summary: String,
}

/// Sample file reference bundled with a `.flp` checkpoint so receivers hold Load until audio arrives.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundledSampleRef {
    pub file_hash: [u8; 32],
    pub file_name: String,
    pub total_bytes: u64,
}

/// Full live-state snapshot exchanged on join, reconnect, or hash mismatch repair.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SnapshotState {
    pub rev: u64,
    pub root_hash: [u8; 32],
    pub baton_holder: Option<PeerId>,
    pub entries: Vec<(TargetId, OpValue)>,
    pub peers: Vec<PeerInfo>,
    #[serde(default)]
    pub notes: Vec<NoteBatch>,
    #[serde(default)]
    pub head_checkpoint_hash: Option<[u8; 32]>,
    #[serde(default)]
    pub project_generation: u64,
    #[serde(default)]
    pub topology: Option<TopologySummary>,
}

/// Content-addressed audio sample or owner-frozen stem announcement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetOffer {
    pub file_hash: [u8; 32],
    pub file_name: String,
    pub total_bytes: u64,
    pub is_stem: bool,
    pub target_plugin: Option<String>,
    pub precompressed: bool,
    pub chunks: Vec<([u8; 32], u32)>,
}

impl AssetOffer {
    pub fn is_valid(&self) -> bool {
        if sanitize_audio_filename(&self.file_name).is_none() {
            return false;
        }
        if self
            .target_plugin
            .as_ref()
            .is_some_and(|s| s.len() > 128 || s.chars().any(char::is_control))
        {
            return false;
        }
        if self.chunks.is_empty()
            || self.chunks.len() > MAX_ASSET_CHUNKS
            || self.total_bytes == 0
            || self.total_bytes > MAX_ASSET_TOTAL_BYTES
        {
            return false;
        }
        let mut sum = 0u64;
        for &(_, len) in &self.chunks {
            if len == 0 || len > MAX_ASSET_CHUNK_BYTES {
                return false;
            }
            let Some(next) = sum.checked_add(len as u64) else {
                return false;
            };
            sum = next;
        }
        sum == self.total_bytes
    }
}

/// Low-priority bulk stream payloads (`QUIC priority = -100`) so checkpoint deltas
/// and audio chunks never head-of-line block live parameter edits (`priority = +100`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BulkStreamMsg {
    CheckpointDelta {
        checkpoint_rev: u64,
        author: PeerId,
        base_hash: Option<[u8; 32]>,
        new_hash: [u8; 32],
        uncompressed_size: u64,
        summary: String,
        required_plugins: Vec<String>,
        payload: Vec<u8>,
        #[serde(default)]
        parent_hash: Option<[u8; 32]>,
        #[serde(default)]
        mirror_rev: u64,
        #[serde(default)]
        is_fork: bool,
        #[serde(default)]
        bundled_samples: Vec<BundledSampleRef>,
    },
    CasChunk {
        hash: [u8; 32],
        raw_len: u32,
        compressed: bool,
        data: Vec<u8>,
    },
}

/// Security floor: require FL Studio 26.2 or newer (Image-Line confirmed malicious `.flp`
/// code execution prior to 2026.2).
pub fn is_fl_version_supported(fl_version: &str) -> bool {
    let clean = fl_version.split('-').next().unwrap_or(fl_version);
    let mut parts = clean.split('.').filter_map(|p| p.parse::<u32>().ok());
    let Some(major) = parts.next() else {
        return false;
    };
    let minor = parts.next().unwrap_or(0);
    major > 26 || (major == 26 && minor >= 2)
}

/// Reliable control & state messages sent from Guest -> Host on QUIC streams (`priority = +100`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ClientMsg {
    Hello {
        protocol_version: u16,
        fl_version: String,
        session_secret: [u8; 32],
        name: String,
        color: [u8; 3],
        requested_role: Role,
    },
    ProposeOps {
        client_seq: u32,
        #[serde(default)]
        project_generation: u64,
        ops: Vec<LiveOp>,
    },
    RequestUndo,
    AcquireBaton,
    ReleaseBaton,
    ProposeNotes {
        #[serde(default)]
        project_generation: u64,
        batch: NoteBatch,
    },
    StructureChanged {
        topology: TopologySummary,
        summary: String,
    },
    UpdateTopology(TopologySummary),
    AnnounceAsset(AssetOffer),
    RequestChunk {
        hash: [u8; 32],
    },
    RequestSnapshot,
    Ping {
        nonce: u64,
    },
}

/// Reliable control & state messages sent from Host -> Guest on QUIC streams (`priority = +100`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum HostMsg {
    Welcome {
        session_name: String,
        assigned_peer: PeerInfo,
        snapshot: SnapshotState,
    },
    Reject {
        reason: String,
    },
    PeerJoined(PeerInfo),
    PeerLeft {
        peer: PeerId,
    },
    CommitOps {
        ops: Vec<StampedOp>,
        root_hash: [u8; 32],
    },
    OpRejected {
        client_seq: u32,
        target: TargetId,
        reason: String,
        authoritative_value: Option<OpValue>,
    },
    Snapshot(SnapshotState),
    BatonChanged {
        holder: Option<PeerId>,
    },
    StructureActivity(StructureNotice),
    GenerationChanged {
        project_generation: u64,
        head_checkpoint_hash: Option<[u8; 32]>,
        topology: Option<TopologySummary>,
    },
    NotesCommitted {
        rev: u64,
        actor: PeerId,
        batch: NoteBatch,
    },
    AssetAvailable {
        owner: PeerId,
        offer: AssetOffer,
    },
    ServeChunk {
        hash: [u8; 32],
    },
    Pong {
        nonce: u64,
        server_time_ms: u64,
    },
}

/// Unreliable, zero-HOL-blocking QUIC datagrams for ephemeral previews and presence.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum DatagramMsg {
    PreviewOp {
        seq: u32,
        actor: PeerId,
        target: TargetId,
        value: OpValue,
    },
    Presence(PresenceState),
    StateDigest {
        rev: u64,
        root_hash: [u8; 32],
    },
}
