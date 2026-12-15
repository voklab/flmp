//! Deterministic simulated FL Studio instance for testing multi-peer live sync without two DAWs.

use crate::sysex::{FLAG_NEEDS_ACK, SysExFrame, SysExMessage, SysExMsgType, chunk_ops_for_sysex};
use crate::types::{LiveOp, OpValue, TargetId};
use std::collections::BTreeMap;

/// Simulates FL Studio's state + `device_FLMP.py` SysEx bridge behavior in memory.
#[derive(Debug, Clone)]
pub struct MockFl {
    pub name: String,
    pub state: BTreeMap<TargetId, OpValue>,
    pub tx_seq: u16,
    pub last_rx_seq: u16,
    pub applied_remote_count: usize,
    pub echo_suppressed_count: usize,
    outbound_ops: Vec<LiveOp>,
}

impl MockFl {
    pub fn new(name: impl Into<String>) -> Self {
        let mut state = BTreeMap::new();
        // Default FL Studio empty template baseline: 130 BPM, Master + 4 tracks, 4 starter channels.
        state.insert(TargetId::Tempo, OpValue::I32(130_000));
        for track in 0..=4 {
            state.insert(TargetId::MixerVolume { track }, OpValue::F32(0.8));
            state.insert(TargetId::MixerPan { track }, OpValue::F32(0.0));
            state.insert(TargetId::MixerStereoSep { track }, OpValue::F32(0.0));
            state.insert(TargetId::MixerMute { track }, OpValue::Bool(false));
        }
        for channel in 0..4 {
            state.insert(TargetId::ChannelVolume { channel }, OpValue::F32(0.78125));
            state.insert(TargetId::ChannelPan { channel }, OpValue::F32(0.0));
            state.insert(TargetId::ChannelMute { channel }, OpValue::Bool(false));
            state.insert(TargetId::ChannelTargetMixer { channel }, OpValue::I32(0));
        }
        Self {
            name: name.into(),
            state,
            tx_seq: 0,
            last_rx_seq: 0,
            applied_remote_count: 0,
            echo_suppressed_count: 0,
            outbound_ops: Vec::new(),
        }
    }

    /// Simulate a local user edit inside FL Studio; queues it for outbound SysEx emission.
    pub fn user_edit(&mut self, op: LiveOp) {
        self.state.insert(op.target, op.value.clone());
        self.outbound_ops.push(op);
    }

    /// Drain pending local user edits into packed <=240B SysEx frames (simulating FL -> Daemon).
    pub fn drain_sysex_out(&mut self) -> Vec<Vec<u8>> {
        if self.outbound_ops.is_empty() {
            return Vec::new();
        }
        let ops = std::mem::take(&mut self.outbound_ops);
        chunk_ops_for_sysex(&ops)
            .into_iter()
            .map(|payload| {
                self.tx_seq = (self.tx_seq + 1) & 0x3FFF;
                SysExFrame {
                    msg_type: SysExMsgType::OpBatch,
                    seq: self.tx_seq,
                    ack: self.last_rx_seq,
                    flags: FLAG_NEEDS_ACK,
                    payload,
                }
                .encode()
            })
            .collect()
    }

    /// Handle an incoming SysEx frame from the daemon (simulating Daemon -> FL `OnSysEx`).
    pub fn handle_sysex_in(&mut self, bytes: &[u8]) -> Option<Vec<u8>> {
        let frame = SysExFrame::decode(bytes).ok()?;
        self.last_rx_seq = frame.seq;
        let msg = SysExMessage::from_frame(&frame).ok()?;
        match msg {
            SysExMessage::OpBatch(ops) => {
                for op in ops {
                    let same = self
                        .state
                        .get(&op.target)
                        .is_some_and(|cur| cur.approx_eq(&op.value));
                    if same {
                        self.echo_suppressed_count += 1;
                    } else {
                        self.state.insert(op.target, op.value);
                        self.applied_remote_count += 1;
                    }
                }
            }
            SysExMessage::RequestFullSync => {
                let all: Vec<LiveOp> = self
                    .state
                    .iter()
                    .map(|(&target, value)| LiveOp {
                        target,
                        value: value.clone(),
                        gesture_end: true,
                    })
                    .collect();
                self.outbound_ops.extend(all);
            }
            _ => {}
        }
        if (frame.flags & FLAG_NEEDS_ACK) != 0 {
            self.tx_seq = (self.tx_seq + 1) & 0x3FFF;
            Some(
                SysExFrame {
                    msg_type: SysExMsgType::Ack,
                    seq: self.tx_seq,
                    ack: frame.seq,
                    flags: 0,
                    payload: Vec::new(),
                }
                .encode(),
            )
        } else {
            None
        }
    }
}
