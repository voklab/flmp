//! Reliable 7-bit MIDI SysEx framing shared byte-for-byte with FL Studio's `device_FLMP.py`.
//!
//! Frame structure (every byte between `0xF0` and `0xF7` has MSB = 0):
//! ```text
//! [0]       0xF0             SysEx start
//! [1..4]    0x7D, 0x46, 0x4C Private manufacturer ID (7D) + "FL"
//! [4]       ver              0x01
//! [5]       msg_type         SysExMsgType
//! [6..8]    seq_lo, seq_hi   14-bit monotonic sequence number (0..16383)
//! [8..10]   ack_lo, ack_hi   14-bit piggybacked last-received sequence number
//! [10]      flags            bit0=needs_ack
//! [11..N-4] packed_payload   7-in-8 MIDI packed raw binary payload
//! [N-4..N-1] crc0,crc1,crc2  CRC-16/CCITT-FALSE over bytes [4..N-4], split into 3x 7-bit bytes
//! [N-1]     0xF7             SysEx end
//! ```
//!
//! Frames are kept <= `FL_SYSEX_MAX_FRAME_LEN` (240 bytes) so neither WinMM (1024 B chunks)
//! nor CoreMIDI fragments them and FL Studio's UI thread never stalls.

use crate::types::{LiveOp, OpValue, TargetId, TopologySummary};
use thiserror::Error;

pub const SYSEX_START: u8 = 0xF0;
pub const SYSEX_END: u8 = 0xF7;
pub const SYSEX_HEADER: [u8; 4] = [SYSEX_START, 0x7D, 0x46, 0x4C];
pub const SYSEX_VERSION: u8 = 1;
pub const FL_SYSEX_MAX_FRAME_LEN: usize = 240;
pub const SYSEX_OVERHEAD: usize = 15; // 4 hdr + 1 ver + 1 type + 2 seq + 2 ack + 1 flags + 3 crc + 1 F7
pub const MAX_RAW_PAYLOAD_PER_FRAME: usize = ((FL_SYSEX_MAX_FRAME_LEN - SYSEX_OVERHEAD) / 8) * 7; // 196 bytes

pub const FLAG_NEEDS_ACK: u8 = 0x01;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum SysExError {
    #[error("frame too short ({0} bytes)")]
    TooShort(usize),
    #[error("invalid SysEx prefix or terminator")]
    BadFraming,
    #[error("unsupported SysEx version {0}")]
    UnsupportedVersion(u8),
    #[error("unknown SysEx message type {0}")]
    UnknownMsgType(u8),
    #[error("non-7-bit data byte 0x{0:02x} inside SysEx body")]
    NonSevenBitByte(u8),
    #[error("CRC mismatch (expected 0x{expected:04x}, got 0x{actual:04x})")]
    CrcMismatch { expected: u16, actual: u16 },
    #[error("truncated or malformed payload: {0}")]
    MalformedPayload(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum SysExMsgType {
    Hello = 0x01,
    Ack = 0x02,
    OpBatch = 0x03,
    Presence = 0x04,
    RequestFullSync = 0x05,
    Heartbeat = 0x06,
    NoteTrigger = 0x07,
    HighlightPeer = 0x08,
    PianoRollDirty = 0x09,
    Topology = 0x0A,
    StructureDirty = 0x0B,
    HintMessage = 0x0C,
    TriggerSave = 0x0D,
    ProjectLoaded = 0x0E,
    CancelSave = 0x0F,
    RecordingState = 0x10,
}

impl SysExMsgType {
    pub fn from_byte(b: u8) -> Result<Self, SysExError> {
        match b {
            0x01 => Ok(Self::Hello),
            0x02 => Ok(Self::Ack),
            0x03 => Ok(Self::OpBatch),
            0x04 => Ok(Self::Presence),
            0x05 => Ok(Self::RequestFullSync),
            0x06 => Ok(Self::Heartbeat),
            0x07 => Ok(Self::NoteTrigger),
            0x08 => Ok(Self::HighlightPeer),
            0x09 => Ok(Self::PianoRollDirty),
            0x0A => Ok(Self::Topology),
            0x0B => Ok(Self::StructureDirty),
            0x0C => Ok(Self::HintMessage),
            0x0D => Ok(Self::TriggerSave),
            0x0E => Ok(Self::ProjectLoaded),
            0x0F => Ok(Self::CancelSave),
            0x10 => Ok(Self::RecordingState),
            other => Err(SysExError::UnknownMsgType(other)),
        }
    }
}

/// Decoded SysEx frame header + raw (8-bit unpacked) payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SysExFrame {
    pub msg_type: SysExMsgType,
    pub seq: u16,
    pub ack: u16,
    pub flags: u8,
    pub payload: Vec<u8>,
}

/// High-level semantic message exchanged between `flmp-daemon` and `device_FLMP.py`.
#[derive(Debug, Clone, PartialEq)]
pub enum SysExMessage {
    Hello {
        api_version: u16,
        fl_major: u16,
        fl_minor: u16,
        fl_release: u16,
        channel_count: u16,
        mixer_track_count: u16,
    },
    Ack,
    OpBatch(Vec<LiveOp>),
    Presence {
        focused_window: i16,
        active_pattern: u16,
        selected_channel: u16,
        selected_mixer: u16,
    },
    RequestFullSync,
    Heartbeat {
        uptime_ms: u32,
    },
    NoteTrigger {
        request_id: u32,
        pattern: u16,
        channel: u16,
        downs: u8,
    },
    HighlightPeer {
        color_bgr: u32,
        channel_idx: i16,
        mixer_idx: i16,
        duration_ms: u16,
    },
    PianoRollDirty {
        pattern: u16,
        channel: u16,
    },
    Topology(TopologySummary),
    StructureDirty {
        topology: TopologySummary,
        summary: String,
        /// Every channel that was there is still on its row. Absent from older controller
        /// scripts, which reads as false.
        rows_kept: bool,
    },
    HintMessage {
        text: String,
    },
    TriggerSave {
        save_new: bool,
    },
    ProjectLoaded {
        ok: bool,
        topology: TopologySummary,
    },
    /// Drops a save the controller still holds for a moment FL Studio can take it.
    CancelSave,
    /// FL Studio started or stopped recording a take (record armed and transport running).
    RecordingState {
        recording: bool,
    },
}

/// CRC-16/CCITT-FALSE (poly 0x1021, init 0xFFFF). Identical algorithm implemented in Python.
pub fn crc16_ccitt(data: &[u8]) -> u16 {
    let mut crc: u16 = 0xFFFF;
    for &b in data {
        crc ^= (b as u16) << 8;
        for _ in 0..8 {
            if (crc & 0x8000) != 0 {
                crc = (crc << 1) ^ 0x1021;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

/// Standard MIDI 7-in-8 encoding: each chunk of up to 7 raw bytes becomes
/// `1` MSB collector byte + `k` low-7-bit bytes (all bytes in `0x00..=0x7F`).
pub fn encode_7bit(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len() + raw.len().div_ceil(7));
    for chunk in raw.chunks(7) {
        let mut msbs = 0u8;
        for (i, &b) in chunk.iter().enumerate() {
            if (b & 0x80) != 0 {
                msbs |= 1 << i;
            }
        }
        out.push(msbs);
        for &b in chunk {
            out.push(b & 0x7F);
        }
    }
    out
}

/// Inverse of [`encode_7bit`].
pub fn decode_7bit(encoded: &[u8]) -> Result<Vec<u8>, SysExError> {
    let mut out = Vec::with_capacity(encoded.len());
    let mut idx = 0;
    while idx < encoded.len() {
        let msbs = encoded[idx];
        if msbs >= 0x80 {
            return Err(SysExError::NonSevenBitByte(msbs));
        }
        idx += 1;
        let remain = encoded.len() - idx;
        if remain == 0 {
            return Err(SysExError::MalformedPayload("dangling 7-bit MSB header"));
        }
        let count = remain.min(7);
        for bit in 0..count {
            let low = encoded[idx + bit];
            if low >= 0x80 {
                return Err(SysExError::NonSevenBitByte(low));
            }
            let high = if (msbs & (1 << bit)) != 0 { 0x80 } else { 0 };
            out.push(low | high);
        }
        idx += count;
    }
    Ok(out)
}

impl SysExFrame {
    pub fn encode(&self) -> Vec<u8> {
        let packed = encode_7bit(&self.payload);
        let mut out = Vec::with_capacity(SYSEX_OVERHEAD + packed.len());
        out.extend_from_slice(&SYSEX_HEADER);
        out.push(SYSEX_VERSION);
        out.push(self.msg_type as u8);
        out.push((self.seq & 0x7F) as u8);
        out.push(((self.seq >> 7) & 0x7F) as u8);
        out.push((self.ack & 0x7F) as u8);
        out.push(((self.ack >> 7) & 0x7F) as u8);
        out.push(self.flags & 0x7F);
        out.extend_from_slice(&packed);
        let crc = crc16_ccitt(&out[4..]);
        out.push((crc & 0x7F) as u8);
        out.push(((crc >> 7) & 0x7F) as u8);
        out.push(((crc >> 14) & 0x03) as u8);
        out.push(SYSEX_END);
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, SysExError> {
        if bytes.len() < SYSEX_OVERHEAD {
            return Err(SysExError::TooShort(bytes.len()));
        }
        if bytes[..4] != SYSEX_HEADER || *bytes.last().unwrap() != SYSEX_END {
            return Err(SysExError::BadFraming);
        }
        for &b in &bytes[1..bytes.len() - 1] {
            if b >= 0x80 {
                return Err(SysExError::NonSevenBitByte(b));
            }
        }
        let ver = bytes[4];
        if ver != SYSEX_VERSION {
            return Err(SysExError::UnsupportedVersion(ver));
        }
        let msg_type = SysExMsgType::from_byte(bytes[5])?;
        let seq = (bytes[6] as u16) | ((bytes[7] as u16) << 7);
        let ack = (bytes[8] as u16) | ((bytes[9] as u16) << 7);
        let flags = bytes[10];

        let crc_pos = bytes.len() - 4;
        let expected_crc = crc16_ccitt(&bytes[4..crc_pos]);
        let actual_crc = (bytes[crc_pos] as u16)
            | ((bytes[crc_pos + 1] as u16) << 7)
            | ((bytes[crc_pos + 2] as u16) << 14);
        if expected_crc != actual_crc {
            return Err(SysExError::CrcMismatch {
                expected: expected_crc,
                actual: actual_crc,
            });
        }

        let payload = decode_7bit(&bytes[11..crc_pos])?;
        Ok(Self {
            msg_type,
            seq,
            ack,
            flags,
            payload,
        })
    }
}

/// Encode a single [`LiveOp`] into the compact binary format understood by `device_FLMP.py`.
pub fn encode_op(op: &LiveOp, out: &mut Vec<u8>) {
    let (tag, a, b, c) = op.target.to_wire_tuple();
    out.push(tag);
    out.extend_from_slice(&a.to_le_bytes());
    out.extend_from_slice(&b.to_le_bytes());
    out.extend_from_slice(&c.to_le_bytes());
    out.push(u8::from(op.gesture_end));
    match &op.value {
        OpValue::F32(v) => {
            out.push(0);
            out.extend_from_slice(&v.to_le_bytes());
        }
        OpValue::I32(v) => {
            out.push(1);
            out.extend_from_slice(&v.to_le_bytes());
        }
        OpValue::Bool(v) => {
            out.push(2);
            out.push(u8::from(*v));
        }
        OpValue::Text(s) => {
            out.push(3);
            let bytes = s.as_bytes();
            // Truncate safely on a UTF-8 char boundary to at most 120 bytes so it always fits one frame.
            let mut end = bytes.len().min(120);
            while end > 0 && !s.is_char_boundary(end) {
                end -= 1;
            }
            out.push(end as u8);
            out.extend_from_slice(&bytes[..end]);
        }
    }
}

/// Decode a single [`LiveOp`] advancing `cursor`.
pub fn decode_op(buf: &[u8], cursor: &mut usize) -> Result<LiveOp, SysExError> {
    if buf.len().saturating_sub(*cursor) < 9 {
        return Err(SysExError::MalformedPayload("op header truncated"));
    }
    let tag = buf[*cursor];
    let a = u16::from_le_bytes([buf[*cursor + 1], buf[*cursor + 2]]);
    let b = u16::from_le_bytes([buf[*cursor + 3], buf[*cursor + 4]]);
    let c = u16::from_le_bytes([buf[*cursor + 5], buf[*cursor + 6]]);
    let flags = buf[*cursor + 7];
    let val_kind = buf[*cursor + 8];
    *cursor += 9;

    let target = TargetId::from_wire_tuple(tag, a, b, c)
        .ok_or(SysExError::MalformedPayload("unknown target tag"))?;
    let gesture_end = (flags & 0x01) != 0;

    let value = match val_kind {
        0 => {
            if buf.len().saturating_sub(*cursor) < 4 {
                return Err(SysExError::MalformedPayload("f32 truncated"));
            }
            let v = f32::from_le_bytes(buf[*cursor..*cursor + 4].try_into().unwrap());
            *cursor += 4;
            OpValue::F32(v)
        }
        1 => {
            if buf.len().saturating_sub(*cursor) < 4 {
                return Err(SysExError::MalformedPayload("i32 truncated"));
            }
            let v = i32::from_le_bytes(buf[*cursor..*cursor + 4].try_into().unwrap());
            *cursor += 4;
            OpValue::I32(v)
        }
        2 => {
            if buf.len().saturating_sub(*cursor) < 1 {
                return Err(SysExError::MalformedPayload("bool truncated"));
            }
            let v = buf[*cursor] != 0;
            *cursor += 1;
            OpValue::Bool(v)
        }
        3 => {
            if buf.len().saturating_sub(*cursor) < 1 {
                return Err(SysExError::MalformedPayload("text len truncated"));
            }
            let len = buf[*cursor] as usize;
            *cursor += 1;
            if buf.len().saturating_sub(*cursor) < len {
                return Err(SysExError::MalformedPayload("text bytes truncated"));
            }
            let s = std::str::from_utf8(&buf[*cursor..*cursor + len])
                .map_err(|_| SysExError::MalformedPayload("invalid utf-8 text"))?
                .to_string();
            *cursor += len;
            OpValue::Text(s)
        }
        _ => return Err(SysExError::MalformedPayload("unknown value kind")),
    };

    Ok(LiveOp {
        target,
        value,
        gesture_end,
    })
}

/// Partition a slice of [`LiveOp`]s into `OpBatch` payloads that each fit inside a single
/// <= 240-byte SysEx frame.
pub fn chunk_ops_for_sysex(ops: &[LiveOp]) -> Vec<Vec<u8>> {
    let mut batches = Vec::new();
    let mut cur = vec![0u8]; // byte 0 = count
    let mut count = 0u8;
    let mut scratch = Vec::with_capacity(64);

    for op in ops {
        scratch.clear();
        encode_op(op, &mut scratch);
        if count > 0 && (cur.len() + scratch.len() > MAX_RAW_PAYLOAD_PER_FRAME || count == u8::MAX)
        {
            cur[0] = count;
            batches.push(cur);
            cur = vec![0u8];
            count = 0;
        }
        cur.extend_from_slice(&scratch);
        count += 1;
    }
    if count > 0 {
        cur[0] = count;
        batches.push(cur);
    }
    batches
}

impl SysExMessage {
    pub fn to_frame_parts(&self) -> (SysExMsgType, Vec<u8>) {
        match self {
            SysExMessage::Hello {
                api_version,
                fl_major,
                fl_minor,
                fl_release,
                channel_count,
                mixer_track_count,
            } => {
                let mut p = Vec::with_capacity(12);
                p.extend_from_slice(&api_version.to_le_bytes());
                p.extend_from_slice(&fl_major.to_le_bytes());
                p.extend_from_slice(&fl_minor.to_le_bytes());
                p.extend_from_slice(&fl_release.to_le_bytes());
                p.extend_from_slice(&channel_count.to_le_bytes());
                p.extend_from_slice(&mixer_track_count.to_le_bytes());
                (SysExMsgType::Hello, p)
            }
            SysExMessage::Ack => (SysExMsgType::Ack, Vec::new()),
            SysExMessage::OpBatch(ops) => {
                let mut p = Vec::with_capacity(1 + ops.len() * 14);
                p.push(ops.len().min(u8::MAX as usize) as u8);
                for op in ops.iter().take(u8::MAX as usize) {
                    encode_op(op, &mut p);
                }
                (SysExMsgType::OpBatch, p)
            }
            SysExMessage::Presence {
                focused_window,
                active_pattern,
                selected_channel,
                selected_mixer,
            } => {
                let mut p = Vec::with_capacity(8);
                p.extend_from_slice(&focused_window.to_le_bytes());
                p.extend_from_slice(&active_pattern.to_le_bytes());
                p.extend_from_slice(&selected_channel.to_le_bytes());
                p.extend_from_slice(&selected_mixer.to_le_bytes());
                (SysExMsgType::Presence, p)
            }
            SysExMessage::RequestFullSync => (SysExMsgType::RequestFullSync, Vec::new()),
            SysExMessage::Heartbeat { uptime_ms } => {
                (SysExMsgType::Heartbeat, uptime_ms.to_le_bytes().to_vec())
            }
            SysExMessage::NoteTrigger {
                request_id,
                pattern,
                channel,
                downs,
            } => {
                let mut p = Vec::with_capacity(9);
                p.extend_from_slice(&request_id.to_le_bytes());
                p.extend_from_slice(&pattern.to_le_bytes());
                p.extend_from_slice(&channel.to_le_bytes());
                p.push(*downs);
                (SysExMsgType::NoteTrigger, p)
            }
            SysExMessage::HighlightPeer {
                color_bgr,
                channel_idx,
                mixer_idx,
                duration_ms,
            } => {
                let mut p = Vec::with_capacity(10);
                p.extend_from_slice(&color_bgr.to_le_bytes());
                p.extend_from_slice(&channel_idx.to_le_bytes());
                p.extend_from_slice(&mixer_idx.to_le_bytes());
                p.extend_from_slice(&duration_ms.to_le_bytes());
                (SysExMsgType::HighlightPeer, p)
            }
            SysExMessage::PianoRollDirty { pattern, channel } => {
                let mut p = Vec::with_capacity(4);
                p.extend_from_slice(&pattern.to_le_bytes());
                p.extend_from_slice(&channel.to_le_bytes());
                (SysExMsgType::PianoRollDirty, p)
            }
            SysExMessage::Topology(topo) => {
                let mut p = Vec::with_capacity(12);
                p.extend_from_slice(&topo.channel_count.to_le_bytes());
                p.extend_from_slice(&topo.fx_slot_count.to_le_bytes());
                p.extend_from_slice(&topo.topology_hash.to_le_bytes());
                (SysExMsgType::Topology, p)
            }
            SysExMessage::StructureDirty {
                topology,
                summary,
                rows_kept,
            } => {
                let bytes = summary.as_bytes();
                let mut end = bytes.len().min(120);
                while end > 0 && !summary.is_char_boundary(end) {
                    end -= 1;
                }
                let mut p = Vec::with_capacity(14 + end);
                p.extend_from_slice(&topology.channel_count.to_le_bytes());
                p.extend_from_slice(&topology.fx_slot_count.to_le_bytes());
                p.extend_from_slice(&topology.topology_hash.to_le_bytes());
                p.push(end as u8);
                p.extend_from_slice(&bytes[..end]);
                p.push(u8::from(*rows_kept));
                (SysExMsgType::StructureDirty, p)
            }
            SysExMessage::HintMessage { text } => {
                let bytes = text.as_bytes();
                let mut end = bytes.len().min(160);
                while end > 0 && !text.is_char_boundary(end) {
                    end -= 1;
                }
                let mut p = Vec::with_capacity(1 + end);
                p.push(end as u8);
                p.extend_from_slice(&bytes[..end]);
                (SysExMsgType::HintMessage, p)
            }
            SysExMessage::TriggerSave { save_new } => {
                (SysExMsgType::TriggerSave, vec![u8::from(*save_new)])
            }
            SysExMessage::ProjectLoaded { ok, topology } => {
                let mut p = Vec::with_capacity(13);
                p.push(u8::from(*ok));
                p.extend_from_slice(&topology.channel_count.to_le_bytes());
                p.extend_from_slice(&topology.fx_slot_count.to_le_bytes());
                p.extend_from_slice(&topology.topology_hash.to_le_bytes());
                (SysExMsgType::ProjectLoaded, p)
            }
            SysExMessage::CancelSave => (SysExMsgType::CancelSave, Vec::new()),
            SysExMessage::RecordingState { recording } => {
                (SysExMsgType::RecordingState, vec![u8::from(*recording)])
            }
        }
    }

    pub fn from_frame(frame: &SysExFrame) -> Result<Self, SysExError> {
        let p = &frame.payload;
        match frame.msg_type {
            SysExMsgType::Hello => {
                if p.len() < 12 {
                    return Err(SysExError::MalformedPayload("hello too short"));
                }
                Ok(SysExMessage::Hello {
                    api_version: u16::from_le_bytes([p[0], p[1]]),
                    fl_major: u16::from_le_bytes([p[2], p[3]]),
                    fl_minor: u16::from_le_bytes([p[4], p[5]]),
                    fl_release: u16::from_le_bytes([p[6], p[7]]),
                    channel_count: u16::from_le_bytes([p[8], p[9]]),
                    mixer_track_count: u16::from_le_bytes([p[10], p[11]]),
                })
            }
            SysExMsgType::Ack => Ok(SysExMessage::Ack),
            SysExMsgType::OpBatch => {
                if p.is_empty() {
                    return Err(SysExError::MalformedPayload("empty op batch"));
                }
                let count = p[0] as usize;
                let mut cursor = 1;
                let mut ops = Vec::with_capacity(count);
                for _ in 0..count {
                    ops.push(decode_op(p, &mut cursor)?);
                }
                Ok(SysExMessage::OpBatch(ops))
            }
            SysExMsgType::Presence => {
                if p.len() < 8 {
                    return Err(SysExError::MalformedPayload("presence too short"));
                }
                Ok(SysExMessage::Presence {
                    focused_window: i16::from_le_bytes([p[0], p[1]]),
                    active_pattern: u16::from_le_bytes([p[2], p[3]]),
                    selected_channel: u16::from_le_bytes([p[4], p[5]]),
                    selected_mixer: u16::from_le_bytes([p[6], p[7]]),
                })
            }
            SysExMsgType::RequestFullSync => Ok(SysExMessage::RequestFullSync),
            SysExMsgType::Heartbeat => {
                if p.len() < 4 {
                    return Err(SysExError::MalformedPayload("heartbeat too short"));
                }
                Ok(SysExMessage::Heartbeat {
                    uptime_ms: u32::from_le_bytes([p[0], p[1], p[2], p[3]]),
                })
            }
            SysExMsgType::NoteTrigger => {
                if p.len() < 9 {
                    return Err(SysExError::MalformedPayload("note trigger too short"));
                }
                Ok(SysExMessage::NoteTrigger {
                    request_id: u32::from_le_bytes([p[0], p[1], p[2], p[3]]),
                    pattern: u16::from_le_bytes([p[4], p[5]]),
                    channel: u16::from_le_bytes([p[6], p[7]]),
                    downs: p[8],
                })
            }
            SysExMsgType::HighlightPeer => {
                if p.len() < 10 {
                    return Err(SysExError::MalformedPayload("highlight too short"));
                }
                Ok(SysExMessage::HighlightPeer {
                    color_bgr: u32::from_le_bytes([p[0], p[1], p[2], p[3]]),
                    channel_idx: i16::from_le_bytes([p[4], p[5]]),
                    mixer_idx: i16::from_le_bytes([p[6], p[7]]),
                    duration_ms: u16::from_le_bytes([p[8], p[9]]),
                })
            }
            SysExMsgType::PianoRollDirty => {
                if p.len() < 4 {
                    return Err(SysExError::MalformedPayload("piano roll dirty too short"));
                }
                Ok(SysExMessage::PianoRollDirty {
                    pattern: u16::from_le_bytes([p[0], p[1]]),
                    channel: u16::from_le_bytes([p[2], p[3]]),
                })
            }
            SysExMsgType::Topology => {
                if p.len() < 12 {
                    return Err(SysExError::MalformedPayload("topology too short"));
                }
                Ok(SysExMessage::Topology(TopologySummary {
                    channel_count: u16::from_le_bytes([p[0], p[1]]),
                    fx_slot_count: u16::from_le_bytes([p[2], p[3]]),
                    topology_hash: u64::from_le_bytes(p[4..12].try_into().unwrap()),
                }))
            }
            SysExMsgType::StructureDirty => {
                if p.len() < 13 {
                    return Err(SysExError::MalformedPayload("structure dirty too short"));
                }
                let topology = TopologySummary {
                    channel_count: u16::from_le_bytes([p[0], p[1]]),
                    fx_slot_count: u16::from_le_bytes([p[2], p[3]]),
                    topology_hash: u64::from_le_bytes(p[4..12].try_into().unwrap()),
                };
                let slen = p[12] as usize;
                if p.len() < 13 + slen {
                    return Err(SysExError::MalformedPayload("structure summary truncated"));
                }
                let summary = std::str::from_utf8(&p[13..13 + slen])
                    .map_err(|_| SysExError::MalformedPayload("invalid utf-8 structure summary"))?
                    .to_string();
                Ok(SysExMessage::StructureDirty {
                    topology,
                    summary,
                    rows_kept: p.get(13 + slen) == Some(&1),
                })
            }
            SysExMsgType::HintMessage => {
                if p.is_empty() {
                    return Err(SysExError::MalformedPayload("hint message empty"));
                }
                let slen = p[0] as usize;
                if p.len() < 1 + slen {
                    return Err(SysExError::MalformedPayload("hint text truncated"));
                }
                let text = std::str::from_utf8(&p[1..1 + slen])
                    .map_err(|_| SysExError::MalformedPayload("invalid utf-8 hint text"))?
                    .to_string();
                Ok(SysExMessage::HintMessage { text })
            }
            SysExMsgType::TriggerSave => {
                if p.is_empty() {
                    return Err(SysExError::MalformedPayload("trigger save empty"));
                }
                Ok(SysExMessage::TriggerSave {
                    save_new: p[0] != 0,
                })
            }
            SysExMsgType::ProjectLoaded => {
                if p.len() < 13 {
                    return Err(SysExError::MalformedPayload("project loaded too short"));
                }
                Ok(SysExMessage::ProjectLoaded {
                    ok: p[0] != 0,
                    topology: TopologySummary {
                        channel_count: u16::from_le_bytes([p[1], p[2]]),
                        fx_slot_count: u16::from_le_bytes([p[3], p[4]]),
                        topology_hash: u64::from_le_bytes(p[5..13].try_into().unwrap()),
                    },
                })
            }
            SysExMsgType::CancelSave => Ok(SysExMessage::CancelSave),
            SysExMsgType::RecordingState => {
                if p.is_empty() {
                    return Err(SysExError::MalformedPayload("recording state empty"));
                }
                Ok(SysExMessage::RecordingState {
                    recording: p[0] != 0,
                })
            }
        }
    }
}

/// Reassembles incoming MIDI bytes from WinMM (which splits >1024 B SysEx into chunks)
/// or concatenated packets into clean `0xF0 ..= 0xF7` frames.
#[derive(Debug, Default)]
pub struct SysExReassembler {
    buf: Vec<u8>,
    in_frame: bool,
}

impl SysExReassembler {
    pub fn push(&mut self, data: &[u8]) -> Vec<Vec<u8>> {
        let mut completed = Vec::new();
        for &b in data {
            if b == SYSEX_START {
                self.buf.clear();
                self.buf.push(b);
                self.in_frame = true;
            } else if self.in_frame {
                if b == SYSEX_END {
                    self.buf.push(b);
                    completed.push(std::mem::take(&mut self.buf));
                    self.in_frame = false;
                } else if b >= 0x80 {
                    // Unexpected realtime/status byte inside SysEx; abort broken frame unless realtime (0xF8..0xFF).
                    if b < 0xF8 {
                        self.buf.clear();
                        self.in_frame = false;
                    }
                } else {
                    if self.buf.len() < 4096 {
                        self.buf.push(b);
                    } else {
                        self.buf.clear();
                        self.in_frame = false;
                    }
                }
            }
        }
        completed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seven_bit_roundtrip_all_byte_values() {
        let raw: Vec<u8> = (0u8..=255).collect();
        let encoded = encode_7bit(&raw);
        assert!(encoded.iter().all(|&b| b < 0x80));
        let decoded = decode_7bit(&encoded).unwrap();
        assert_eq!(decoded, raw);
    }

    #[test]
    fn cancel_save_roundtrips_under_the_id_the_controller_script_uses() {
        let (msg_type, payload) = SysExMessage::CancelSave.to_frame_parts();
        let wire = SysExFrame {
            msg_type,
            seq: 7,
            ack: 0,
            flags: FLAG_NEEDS_ACK,
            payload,
        }
        .encode();

        let parsed = SysExFrame::decode(&wire).unwrap();

        // `MSG_CANCEL_SAVE` in scripts/fl_controller/device_FLMP.py.
        assert_eq!(parsed.msg_type as u8, 0x0F);
        assert_eq!(
            SysExMessage::from_frame(&parsed).unwrap(),
            SysExMessage::CancelSave
        );
    }

    #[test]
    fn recording_state_roundtrips_under_the_id_the_controller_script_uses() {
        let msg = SysExMessage::RecordingState { recording: true };
        let (msg_type, payload) = msg.to_frame_parts();
        let wire = SysExFrame {
            msg_type,
            seq: 8,
            ack: 0,
            flags: FLAG_NEEDS_ACK,
            payload,
        }
        .encode();

        let parsed = SysExFrame::decode(&wire).unwrap();

        // `MSG_RECORDING_STATE` in scripts/fl_controller/device_FLMP.py.
        assert_eq!(parsed.msg_type as u8, 0x10);
        assert_eq!(SysExMessage::from_frame(&parsed).unwrap(), msg);
    }

    #[test]
    fn structure_change_says_whether_channels_kept_their_rows() {
        let topology = TopologySummary {
            channel_count: 3,
            fx_slot_count: 1,
            topology_hash: 7,
        };
        let change = |rows_kept| SysExMessage::StructureDirty {
            topology,
            summary: "Added FL Keys".into(),
            rows_kept,
        };
        let (msg_type, payload) = change(true).to_frame_parts();
        let frame = |payload: &[u8]| SysExFrame {
            msg_type,
            seq: 9,
            ack: 0,
            flags: FLAG_NEEDS_ACK,
            payload: payload.to_vec(),
        };

        assert_eq!(
            SysExMessage::from_frame(&frame(&payload)).unwrap(),
            change(true)
        );

        // A controller script from before 0.3.8 ends the payload after the summary.
        let from_old_script = &payload[..payload.len() - 1];
        assert_eq!(
            SysExMessage::from_frame(&frame(from_old_script)).unwrap(),
            change(false)
        );
    }

    #[test]
    fn sysex_frame_roundtrip_and_crc_detection() {
        let ops = vec![
            LiveOp {
                target: TargetId::Tempo,
                value: OpValue::I32(140_000),
                gesture_end: true,
            },
            LiveOp {
                target: TargetId::MixerVolume { track: 3 },
                value: OpValue::F32(0.78125),
                gesture_end: false,
            },
            LiveOp {
                target: TargetId::StepBit {
                    pattern: 1,
                    channel: 2,
                    step: 15,
                },
                value: OpValue::Bool(true),
                gesture_end: true,
            },
            LiveOp {
                target: TargetId::MixerName { track: 1 },
                value: OpValue::Text("Kick Bus".into()),
                gesture_end: true,
            },
            LiveOp {
                target: TargetId::PluginParam {
                    index: 0,
                    slot: -1,
                    param: 42,
                },
                value: OpValue::F32(0.33),
                gesture_end: true,
            },
        ];
        let msg = SysExMessage::OpBatch(ops.clone());
        let (msg_type, payload) = msg.to_frame_parts();
        let frame = SysExFrame {
            msg_type,
            seq: 1234,
            ack: 987,
            flags: FLAG_NEEDS_ACK,
            payload,
        };
        let mut wire = frame.encode();
        assert!(wire.len() <= FL_SYSEX_MAX_FRAME_LEN);
        assert!(wire[1..wire.len() - 1].iter().all(|&b| b < 0x80));

        let parsed = SysExFrame::decode(&wire).unwrap();
        assert_eq!(parsed.seq, 1234);
        assert_eq!(parsed.ack, 987);
        assert_eq!(SysExMessage::from_frame(&parsed).unwrap(), msg);

        // Corrupt a payload byte and confirm CRC rejects it.
        wire[14] ^= 0x01;
        assert!(matches!(
            SysExFrame::decode(&wire),
            Err(SysExError::CrcMismatch { .. })
        ));
    }

    #[test]
    fn chunking_stays_within_240_bytes() {
        let ops: Vec<LiveOp> = (0..50)
            .map(|i| LiveOp {
                target: TargetId::MixerVolume { track: i },
                value: OpValue::F32(0.8),
                gesture_end: true,
            })
            .collect();
        let chunks = chunk_ops_for_sysex(&ops);
        assert!(chunks.len() >= 4);
        let mut recovered = Vec::new();
        for (i, payload) in chunks.into_iter().enumerate() {
            let f = SysExFrame {
                msg_type: SysExMsgType::OpBatch,
                seq: i as u16,
                ack: 0,
                flags: FLAG_NEEDS_ACK,
                payload,
            };
            let wire = f.encode();
            assert!(wire.len() <= FL_SYSEX_MAX_FRAME_LEN);
            let decoded = SysExFrame::decode(&wire).unwrap();
            let SysExMessage::OpBatch(part) = SysExMessage::from_frame(&decoded).unwrap() else {
                panic!("expected op batch");
            };
            recovered.extend(part);
        }
        assert_eq!(recovered, ops);
    }

    #[test]
    fn reassembler_handles_split_chunks() {
        let (mt, payload) = SysExMessage::Heartbeat { uptime_ms: 42_000 }.to_frame_parts();
        let wire = SysExFrame {
            msg_type: mt,
            seq: 7,
            ack: 6,
            flags: 0,
            payload,
        }
        .encode();
        let mut r = SysExReassembler::default();
        assert!(r.push(&wire[..6]).is_empty());
        assert!(r.push(&wire[6..12]).is_empty());
        let done = r.push(&wire[12..]);
        assert_eq!(done.len(), 1);
        assert_eq!(done[0], wire);
    }
}
