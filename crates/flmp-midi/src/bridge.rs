//! Reliable, paced MIDI SysEx bridge between `flmp-daemon` and FL Studio's `device_FLMP.py`.
//!
//! Features:
//! - Reassembles WinMM >1024-byte SysEx fragments cleanly.
//! - 14-bit monotonic sequence numbers, piggybacked ACKs, and 80 ms automatic retransmit
//!   (handling occasional WinMM burst drops without losing any parameter update).
//! - Continuous-parameter coalescing while in-flight, plus <=240-byte frame chunking.
//! - Automatic detection of FL Studio startup and script reloads (whenever MIDI devices change).

use crate::MidiBridgeError;
use flmp_protocol::sysex::{
    FLAG_NEEDS_ACK, SysExFrame, SysExMessage, SysExMsgType, SysExReassembler, chunk_ops_for_sysex,
};
use flmp_protocol::{LiveOp, MockFl, TopologySummary};
use midir::{Ignore, MidiInput, MidiInputConnection, MidiOutput, MidiOutputConnection};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

const MAX_IN_FLIGHT: usize = 4;
const RETRANSMIT_INTERVAL: Duration = Duration::from_millis(80);
const MAX_RETRIES: u8 = 8;
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(1);
const FL_SILENCE_TIMEOUT: Duration = Duration::from_secs(5);

/// Events emitted by the local FL Studio bridge to the daemon core.
#[derive(Debug, Clone)]
pub enum BridgeEvent {
    FlConnected {
        api_version: u16,
        fl_version: String,
        channel_count: u16,
        mixer_track_count: u16,
    },
    FlDisconnected,
    LocalOps(Vec<LiveOp>),
    LocalPresence {
        focused_window: i16,
        active_pattern: u16,
        selected_channel: u16,
        selected_mixer: u16,
    },
    LocalPianoRollDirty {
        pattern: u16,
        channel: u16,
    },
    LocalTopology(TopologySummary),
    LocalStructureDirty {
        topology: TopologySummary,
        summary: String,
        rows_kept: bool,
    },
    ProjectLoaded {
        ok: bool,
        topology: TopologySummary,
    },
    /// FL Studio started or stopped recording a take.
    LocalRecording(bool),
}

/// Commands sent from the daemon core to the local FL Studio bridge.
#[derive(Debug, Clone)]
pub enum BridgeCommand {
    ApplyOps(Vec<LiveOp>),
    RequestFullSync,
    HighlightPeer {
        color_bgr: u32,
        channel_idx: i16,
        mixer_idx: i16,
        duration_ms: u16,
    },
    TriggerNoteSync {
        request_id: u32,
        pattern: u16,
        channel: u16,
        downs: u8,
    },
    ShowHint(String),
    TriggerSave {
        save_new: bool,
    },
    CancelSave,
    Shutdown,
}

#[derive(Debug, Clone)]
struct InFlightFrame {
    seq: u16,
    wire: Vec<u8>,
    last_sent: Instant,
    retries: u8,
}

/// Handle used by `flmp-daemon` to communicate asynchronously with FL Studio (live or mocked).
pub struct BridgeHandle {
    pub cmd_tx: mpsc::UnboundedSender<BridgeCommand>,
    pub evt_rx: mpsc::UnboundedReceiver<BridgeEvent>,
}

impl BridgeHandle {
    pub fn apply_ops(&self, ops: Vec<LiveOp>) {
        if !ops.is_empty() {
            let _ = self.cmd_tx.send(BridgeCommand::ApplyOps(ops));
        }
    }

    pub fn request_full_sync(&self) {
        let _ = self.cmd_tx.send(BridgeCommand::RequestFullSync);
    }

    pub fn highlight_peer(
        &self,
        color_bgr: u32,
        channel_idx: i16,
        mixer_idx: i16,
        duration_ms: u16,
    ) {
        let _ = self.cmd_tx.send(BridgeCommand::HighlightPeer {
            color_bgr,
            channel_idx,
            mixer_idx,
            duration_ms,
        });
    }

    pub fn show_hint(&self, text: impl Into<String>) {
        let _ = self.cmd_tx.send(BridgeCommand::ShowHint(text.into()));
    }

    pub fn trigger_save(&self, save_new: bool) {
        let _ = self.cmd_tx.send(BridgeCommand::TriggerSave { save_new });
    }

    /// Drops a requested save FL Studio has not run yet.
    pub fn cancel_save(&self) {
        let _ = self.cmd_tx.send(BridgeCommand::CancelSave);
    }

    pub fn shutdown(&self) {
        let _ = self.cmd_tx.send(BridgeCommand::Shutdown);
    }
}

/// Lists all currently visible MIDI input and output port names.
pub fn list_midi_ports() -> Result<(Vec<String>, Vec<String>), MidiBridgeError> {
    let midi_in =
        MidiInput::new("flmp-enum-in").map_err(|e| MidiBridgeError::Midi(e.to_string()))?;
    let ins = midi_in
        .ports()
        .iter()
        .filter_map(|p| midi_in.port_name(p).ok())
        .collect();
    let midi_out =
        MidiOutput::new("flmp-enum-out").map_err(|e| MidiBridgeError::Midi(e.to_string()))?;
    let outs = midi_out
        .ports()
        .iter()
        .filter_map(|p| midi_out.port_name(p).ok())
        .collect();
    Ok((ins, outs))
}

/// Wait up to `timeout` for a freshly created loopback port to appear in WinMM enumeration.
pub fn wait_for_port(port_name: &str, timeout: Duration) -> Result<(), MidiBridgeError> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok((ins, outs)) = list_midi_ports()
            && ins.iter().any(|n| n == port_name)
            && outs.iter().any(|n| n == port_name)
        {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(MidiBridgeError::PortNotFound(port_name.to_string()));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Spawn a live MIDI SysEx bridge bound to `daemon_port` (Windows loopback endpoint A) or
/// a native virtual CoreMIDI/ALSA port named `fl_port` (macOS/Linux).
pub fn spawn_live_midi_bridge(
    daemon_port: &str,
    fl_port: &str,
) -> Result<BridgeHandle, MidiBridgeError> {
    let (raw_rx_tx, mut raw_rx_rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<BridgeCommand>();
    let (evt_tx, evt_rx) = mpsc::unbounded_channel::<BridgeEvent>();

    let (in_conn, out_conn) = open_midi_connections(daemon_port, fl_port, raw_rx_tx)?;

    tokio::spawn(async move {
        // Keep MIDI connections alive for the lifetime of this task.
        let _in_conn = in_conn;
        let mut out_conn = out_conn;

        let started = Instant::now();
        let mut reassembler = SysExReassembler::default();
        let mut tx_seq: u16 = 0;
        let mut last_rx_seq: u16 = 0;
        let mut rx_seen_reliable: VecDeque<u16> = VecDeque::with_capacity(64);
        let mut in_flight: VecDeque<InFlightFrame> = VecDeque::new();
        let mut pending_queue: VecDeque<(SysExMsgType, Vec<u8>, bool)> = VecDeque::new();
        let mut fl_connected = false;
        let mut last_hello_sig: Option<(u16, u16, u16, u16, u16, u16)> = None;
        let mut last_fl_activity = Instant::now();

        let mut tick = tokio::time::interval(Duration::from_millis(20));
        let mut hb_tick = tokio::time::interval(HEARTBEAT_INTERVAL);

        // Immediately send an initial Hello/Heartbeat probe so FL answers if already open.
        enqueue_frame(
            &mut pending_queue,
            SysExMessage::Heartbeat { uptime_ms: 0 },
            false,
        );
        drain_outbound(
            &mut out_conn,
            &mut pending_queue,
            &mut in_flight,
            &mut tx_seq,
            last_rx_seq,
        );

        loop {
            tokio::select! {
                Some(raw) = raw_rx_rx.recv() => {
                    for frame_bytes in reassembler.push(&raw) {
                        match SysExFrame::decode(&frame_bytes) {
                            Ok(frame) => {
                                last_fl_activity = Instant::now();
                                // Process piggybacked ACK (clears matching or older frames in window).
                                if frame.ack != 0 {
                                    ack_in_flight(&mut in_flight, frame.ack);
                                }

                                let needs_ack = (frame.flags & FLAG_NEEDS_ACK) != 0;
                                let is_duplicate = needs_ack
                                    && frame.seq != 0
                                    && rx_seen_reliable.contains(&frame.seq);
                                if needs_ack && frame.seq != 0 {
                                    last_rx_seq = frame.seq;
                                    if !is_duplicate {
                                        if rx_seen_reliable.len() >= 64 {
                                            rx_seen_reliable.pop_front();
                                        }
                                        rx_seen_reliable.push_back(frame.seq);
                                    }
                                    // Send immediate lightweight ACK frame.
                                    send_ack(&mut out_conn, &mut tx_seq, frame.seq);
                                }
                                if is_duplicate {
                                    debug!(seq = frame.seq, "ignored duplicate FL SysEx frame");
                                    continue;
                                }

                                match SysExMessage::from_frame(&frame) {
                                    Ok(SysExMessage::Hello {
                                        api_version,
                                        fl_major,
                                        fl_minor,
                                        fl_release,
                                        channel_count,
                                        mixer_track_count,
                                    }) => {
                                        let sig = (
                                            api_version,
                                            fl_major,
                                            fl_minor,
                                            fl_release,
                                            channel_count,
                                            mixer_track_count,
                                        );
                                        let was_connected = fl_connected;
                                        fl_connected = true;
                                        if !was_connected || last_hello_sig != Some(sig) {
                                            last_hello_sig = Some(sig);
                                            let fl_version =
                                                format!("{fl_major}.{fl_minor}.{fl_release}");
                                            info!(
                                                %fl_version,
                                                api_version,
                                                channel_count,
                                                mixer_track_count,
                                                "FL Studio controller connected"
                                            );
                                            // Reset sequence tracking on initial connect or FL project reload.
                                            in_flight.clear();
                                            rx_seen_reliable.clear();
                                            let _ = evt_tx.send(BridgeEvent::FlConnected {
                                                api_version,
                                                fl_version,
                                                channel_count,
                                                mixer_track_count,
                                            });
                                        }
                                    }
                                    Ok(SysExMessage::Ack) => {}
                                    Ok(SysExMessage::Heartbeat { .. }) => {
                                        if !fl_connected {
                                            fl_connected = true;
                                            enqueue_frame(&mut pending_queue, SysExMessage::RequestFullSync, true);
                                        }
                                    }
                                    Ok(SysExMessage::OpBatch(ops)) => {
                                        if !ops.is_empty() {
                                            let _ = evt_tx.send(BridgeEvent::LocalOps(ops));
                                        }
                                    }
                                    Ok(SysExMessage::Presence {
                                        focused_window,
                                        active_pattern,
                                        selected_channel,
                                        selected_mixer,
                                    }) => {
                                        let _ = evt_tx.send(BridgeEvent::LocalPresence {
                                            focused_window,
                                            active_pattern,
                                            selected_channel,
                                            selected_mixer,
                                        });
                                    }
                                    Ok(SysExMessage::PianoRollDirty { pattern, channel }) => {
                                        let _ = evt_tx.send(BridgeEvent::LocalPianoRollDirty {
                                            pattern,
                                            channel,
                                        });
                                    }
                                    Ok(SysExMessage::Topology(topo)) => {
                                        let _ = evt_tx.send(BridgeEvent::LocalTopology(topo));
                                    }
                                    Ok(SysExMessage::StructureDirty { topology, summary, rows_kept }) => {
                                        let _ = evt_tx.send(BridgeEvent::LocalStructureDirty {
                                            topology,
                                            summary,
                                            rows_kept,
                                        });
                                    }
                                    Ok(SysExMessage::ProjectLoaded { ok, topology }) => {
                                        let _ = evt_tx.send(BridgeEvent::ProjectLoaded {
                                            ok,
                                            topology,
                                        });
                                    }
                                    Ok(SysExMessage::RecordingState { recording }) => {
                                        let _ = evt_tx.send(BridgeEvent::LocalRecording(recording));
                                    }
                                    Ok(_) => {}
                                    Err(err) => {
                                        warn!(%err, "malformed FL SysEx message payload");
                                    }
                                }

                                drain_outbound(
                                    &mut out_conn,
                                    &mut pending_queue,
                                    &mut in_flight,
                                    &mut tx_seq,
                                    last_rx_seq,
                                );
                            }
                            Err(err) => {
                                // Ignore non-FLMP SysEx traffic silently; warn only on CRC mismatch.
                                if matches!(err, flmp_protocol::SysExError::CrcMismatch { .. }) {
                                    warn!(%err, "FLMP SysEx CRC mismatch");
                                }
                            }
                        }
                    }
                }
                Some(cmd) = cmd_rx.recv() => {
                    match cmd {
                        BridgeCommand::ApplyOps(ops) => {
                            for payload in chunk_ops_for_sysex(&ops) {
                                pending_queue.push_back((SysExMsgType::OpBatch, payload, true));
                            }
                        }
                        BridgeCommand::RequestFullSync => {
                            enqueue_frame(&mut pending_queue, SysExMessage::RequestFullSync, true);
                        }
                        BridgeCommand::HighlightPeer { color_bgr, channel_idx, mixer_idx, duration_ms } => {
                            enqueue_frame(
                                &mut pending_queue,
                                SysExMessage::HighlightPeer { color_bgr, channel_idx, mixer_idx, duration_ms },
                                false,
                            );
                        }
                        BridgeCommand::TriggerNoteSync { request_id, pattern, channel, downs } => {
                            enqueue_frame(
                                &mut pending_queue,
                                SysExMessage::NoteTrigger { request_id, pattern, channel, downs },
                                true,
                            );
                        }
                        BridgeCommand::ShowHint(text) => {
                            enqueue_frame(
                                &mut pending_queue,
                                SysExMessage::HintMessage { text },
                                false,
                            );
                        }
                        BridgeCommand::TriggerSave { save_new } => {
                            enqueue_frame(
                                &mut pending_queue,
                                SysExMessage::TriggerSave { save_new },
                                true,
                            );
                        }
                        BridgeCommand::CancelSave => {
                            enqueue_frame(&mut pending_queue, SysExMessage::CancelSave, true);
                        }
                        BridgeCommand::Shutdown => {
                            break;
                        }
                    }
                    drain_outbound(
                        &mut out_conn,
                        &mut pending_queue,
                        &mut in_flight,
                        &mut tx_seq,
                        last_rx_seq,
                    );
                }
                _ = tick.tick() => {
                    let now = Instant::now();
                    // Retransmit overdue unacked frames.
                    let mut dropped_any = false;
                    in_flight.retain_mut(|frame| {
                        if now.duration_since(frame.last_sent) >= RETRANSMIT_INTERVAL {
                            if frame.retries >= MAX_RETRIES {
                                warn!(seq = frame.seq, "dropped unacked FL SysEx frame after retries; requesting full resync");
                                dropped_any = true;
                                return false;
                            }
                            frame.retries += 1;
                            frame.last_sent = now;
                            if let Err(err) = out_conn.send(&frame.wire) {
                                warn!(%err, seq = frame.seq, "SysEx retransmit send failed");
                            }
                        }
                        true
                    });
                    if dropped_any && fl_connected {
                        enqueue_frame(&mut pending_queue, SysExMessage::RequestFullSync, true);
                    }
                    drain_outbound(
                        &mut out_conn,
                        &mut pending_queue,
                        &mut in_flight,
                        &mut tx_seq,
                        last_rx_seq,
                    );
                }
                _ = hb_tick.tick() => {
                    let uptime_ms = started.elapsed().as_millis() as u32;
                    enqueue_frame(&mut pending_queue, SysExMessage::Heartbeat { uptime_ms }, false);
                    drain_outbound(
                        &mut out_conn,
                        &mut pending_queue,
                        &mut in_flight,
                        &mut tx_seq,
                        last_rx_seq,
                    );
                    if fl_connected && last_fl_activity.elapsed() > FL_SILENCE_TIMEOUT {
                        fl_connected = false;
                        last_hello_sig = None;
                        warn!("FL Studio controller went silent");
                        let _ = evt_tx.send(BridgeEvent::FlDisconnected);
                    }
                }
            }
        }
    });

    Ok(BridgeHandle { cmd_tx, evt_rx })
}

/// Spawn an in-memory simulated FL Studio bridge (for automated testing and `--mock-fl` demos).
pub fn spawn_mock_bridge(
    name: impl Into<String>,
) -> (
    BridgeHandle,
    Arc<Mutex<MockFl>>,
    mpsc::UnboundedSender<LiveOp>,
) {
    let mock = Arc::new(Mutex::new(MockFl::new(name)));
    let mock_task = mock.clone();
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<BridgeCommand>();
    let (evt_tx, evt_rx) = mpsc::unbounded_channel::<BridgeEvent>();
    let (inject_tx, mut inject_rx) = mpsc::unbounded_channel::<LiveOp>();

    tokio::spawn(async move {
        let _ = evt_tx.send(BridgeEvent::FlConnected {
            api_version: 45,
            fl_version: "26.2.0-mock".into(),
            channel_count: 4,
            mixer_track_count: 5,
        });

        loop {
            tokio::select! {
                Some(op) = inject_rx.recv() => {
                    let frames = {
                        let mut m = mock_task.lock().unwrap();
                        m.user_edit(op);
                        m.drain_sysex_out()
                    };
                    emit_decoded_ops(&frames, &evt_tx);
                }
                Some(cmd) = cmd_rx.recv() => {
                    match cmd {
                        BridgeCommand::ApplyOps(ops) => {
                            for payload in chunk_ops_for_sysex(&ops) {
                                let wire = SysExFrame {
                                    msg_type: SysExMsgType::OpBatch,
                                    seq: 1,
                                    ack: 0,
                                    flags: FLAG_NEEDS_ACK,
                                    payload,
                                }.encode();
                                let mut m = mock_task.lock().unwrap();
                                let _ = m.handle_sysex_in(&wire);
                            }
                        }
                        BridgeCommand::RequestFullSync => {
                            let frames = {
                                let mut m = mock_task.lock().unwrap();
                                let wire = SysExFrame {
                                    msg_type: SysExMsgType::RequestFullSync,
                                    seq: 1,
                                    ack: 0,
                                    flags: 0,
                                    payload: Vec::new(),
                                }.encode();
                                let _ = m.handle_sysex_in(&wire);
                                m.drain_sysex_out()
                            };
                            emit_decoded_ops(&frames, &evt_tx);
                        }
                        BridgeCommand::HighlightPeer { .. }
                        | BridgeCommand::TriggerNoteSync { .. }
                        | BridgeCommand::ShowHint(_)
                        | BridgeCommand::TriggerSave { .. }
                        | BridgeCommand::CancelSave => {}
                        BridgeCommand::Shutdown => break,
                    }
                }
            }
        }
    });

    (BridgeHandle { cmd_tx, evt_rx }, mock, inject_tx)
}

fn emit_decoded_ops(frames: &[Vec<u8>], evt_tx: &mpsc::UnboundedSender<BridgeEvent>) {
    for wire in frames {
        if let Ok(frame) = SysExFrame::decode(wire)
            && let Ok(SysExMessage::OpBatch(ops)) = SysExMessage::from_frame(&frame)
            && !ops.is_empty()
        {
            let _ = evt_tx.send(BridgeEvent::LocalOps(ops));
        }
    }
}

fn next_seq(seq: &mut u16) -> u16 {
    *seq = (*seq + 1) & 0x3FFF;
    if *seq == 0 {
        *seq = 1;
    }
    *seq
}

fn enqueue_frame(
    queue: &mut VecDeque<(SysExMsgType, Vec<u8>, bool)>,
    msg: SysExMessage,
    reliable: bool,
) {
    let (msg_type, payload) = msg.to_frame_parts();
    queue.push_back((msg_type, payload, reliable));
}

fn send_ack(out_conn: &mut MidiOutputConnection, tx_seq: &mut u16, ack_seq: u16) {
    let seq = next_seq(tx_seq);
    let wire = SysExFrame {
        msg_type: SysExMsgType::Ack,
        seq,
        ack: ack_seq,
        flags: 0,
        payload: Vec::new(),
    }
    .encode();
    let _ = out_conn.send(&wire);
}

fn ack_in_flight(in_flight: &mut VecDeque<InFlightFrame>, ack_seq: u16) {
    // Python acknowledges frames individually, so clear only the exact acked sequence
    // instead of cumulatively dropping earlier potentially lost frames.
    in_flight.retain(|f| f.seq != ack_seq);
}

fn drain_outbound(
    out_conn: &mut MidiOutputConnection,
    pending: &mut VecDeque<(SysExMsgType, Vec<u8>, bool)>,
    in_flight: &mut VecDeque<InFlightFrame>,
    tx_seq: &mut u16,
    last_rx_seq: u16,
) {
    while let Some(&(_, _, reliable)) = pending.front() {
        if reliable && in_flight.len() >= MAX_IN_FLIGHT {
            break;
        }
        let (msg_type, payload, reliable) = pending.pop_front().unwrap();
        let seq = next_seq(tx_seq);
        let flags = if reliable { FLAG_NEEDS_ACK } else { 0 };
        let wire = SysExFrame {
            msg_type,
            seq,
            ack: last_rx_seq,
            flags,
            payload,
        }
        .encode();
        if let Err(err) = out_conn.send(&wire) {
            warn!(%err, seq, "MIDI send failed");
        }
        if reliable {
            in_flight.push_back(InFlightFrame {
                seq,
                wire,
                last_sent: Instant::now(),
                retries: 0,
            });
        }
    }
}

fn open_midi_connections(
    #[cfg_attr(not(windows), allow(unused_variables))] daemon_port: &str,
    #[cfg_attr(windows, allow(unused_variables))] fl_port: &str,
    raw_rx_tx: mpsc::UnboundedSender<Vec<u8>>,
) -> Result<(MidiInputConnection<()>, MidiOutputConnection), MidiBridgeError> {
    #[cfg(windows)]
    {
        let mut midi_in =
            MidiInput::new("flmp-daemon-in").map_err(|e| MidiBridgeError::Midi(e.to_string()))?;
        midi_in.ignore(Ignore::None);
        let in_port = midi_in
            .ports()
            .into_iter()
            .find(|p| midi_in.port_name(p).is_ok_and(|n| n == daemon_port))
            .ok_or_else(|| MidiBridgeError::PortNotFound(daemon_port.to_string()))?;

        let midi_out =
            MidiOutput::new("flmp-daemon-out").map_err(|e| MidiBridgeError::Midi(e.to_string()))?;
        let out_port = midi_out
            .ports()
            .into_iter()
            .find(|p| midi_out.port_name(p).is_ok_and(|n| n == daemon_port))
            .ok_or_else(|| MidiBridgeError::PortNotFound(daemon_port.to_string()))?;

        let in_conn = midi_in
            .connect(
                &in_port,
                "flmp-daemon-in",
                move |_, data, _| {
                    let _ = raw_rx_tx.send(data.to_vec());
                },
                (),
            )
            .map_err(|e| MidiBridgeError::Midi(e.to_string()))?;

        let out_conn = midi_out
            .connect(&out_port, "flmp-daemon-out")
            .map_err(|e| MidiBridgeError::Midi(e.to_string()))?;

        Ok((in_conn, out_conn))
    }

    #[cfg(not(windows))]
    {
        use midir::ext::{VirtualInput, VirtualOutput};

        let mut midi_in =
            MidiInput::new("flmp-daemon-in").map_err(|e| MidiBridgeError::Midi(e.to_string()))?;
        midi_in.ignore(Ignore::None);
        let in_conn = midi_in
            .create_virtual(
                fl_port,
                move |_, data, _| {
                    let _ = raw_rx_tx.send(data.to_vec());
                },
                (),
            )
            .map_err(|e| MidiBridgeError::Midi(e.to_string()))?;

        let midi_out =
            MidiOutput::new("flmp-daemon-out").map_err(|e| MidiBridgeError::Midi(e.to_string()))?;
        let out_conn = midi_out
            .create_virtual(fl_port)
            .map_err(|e| MidiBridgeError::Midi(e.to_string()))?;

        Ok((in_conn, out_conn))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ack_in_flight_is_selective_and_preserves_earlier_unacked_frames() {
        let mut q = VecDeque::new();
        for seq in 1..=3u16 {
            q.push_back(InFlightFrame {
                seq,
                wire: vec![seq as u8],
                last_sent: Instant::now(),
                retries: 0,
            });
        }
        // Acking frame 2 while frame 1 was lost must NOT remove frame 1!
        ack_in_flight(&mut q, 2);
        let remaining: Vec<u16> = q.iter().map(|f| f.seq).collect();
        assert_eq!(remaining, vec![1, 3]);
    }
}
