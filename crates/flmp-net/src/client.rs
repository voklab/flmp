//! P2P session guest client over `iroh 1.7` with synchronized local [`StateMirror`],
//! crash-recovery [`OpJournal`], low-priority bulk checkpoint/asset streams, and Tier-2 notes.

use crate::framing::{
    decode_datagram_msg, read_bulk_uni, read_frame, send_bulk_uni, send_datagram_msg, write_frame,
};
use crate::{InviteTicket, NetError, NetMode, bind_endpoint};
use flmp_protocol::{
    AssetOffer, BulkStreamMsg, ClientMsg, DatagramMsg, HostMsg, LiveOp, NoteBatch, OpJournal,
    OpValue, PROTOCOL_VERSION, PeerId, PeerInfo, PresenceState, StateMirror, TargetId,
};
use iroh::Endpoint;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Semaphore, mpsc, oneshot};
use tracing::{debug, info, warn};

const JOURNAL_FLUSH_INTERVAL: Duration = Duration::from_secs(10);
const CONNECT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_CONCURRENT_BULK_STREAMS: usize = 4;

#[derive(Debug, Clone)]
pub struct ClientConfig {
    pub name: String,
    pub color: [u8; 3],
    pub fl_version: String,
    pub net_mode: NetMode,
    pub journal_path: Option<PathBuf>,
}

pub enum ClientCommand {
    ProposeOps(Vec<LiveOp>),
    SendPreview {
        seq: u32,
        op: LiveOp,
    },
    SendPresence {
        focused_window: i32,
        active_pattern: u16,
        selected_channel: u16,
        selected_mixer: u16,
    },
    RequestUndo,
    AcquireBaton,
    ReleaseBaton,
    CommitCheckpoint {
        checkpoint_rev: u64,
        base_hash: Option<[u8; 32]>,
        parent_hash: Option<[u8; 32]>,
        mirror_rev: u64,
        new_hash: [u8; 32],
        uncompressed_size: u64,
        summary: String,
        required_plugins: Vec<String>,
        payload: Vec<u8>,
    },
    ProposeNotes(NoteBatch),
    AnnounceAsset(AssetOffer),
    RequestChunk {
        hash: [u8; 32],
    },
    SendCasChunk {
        hash: [u8; 32],
        raw_len: u32,
        compressed: bool,
        data: Vec<u8>,
    },
    RequestSnapshot,
    ExportMirror(oneshot::Sender<StateMirror>),
    Shutdown,
}

#[derive(Debug, Clone)]
pub enum ClientEvent {
    PeerJoined(PeerInfo),
    PeerLeft(PeerId),
    /// Authoritative remote ops (or rejection rollbacks) to apply to local FL Studio.
    ApplyToLocalFl(Vec<LiveOp>),
    RemotePreview {
        actor: PeerId,
        op: LiveOp,
    },
    RemotePresence(PresenceState),
    BatonChanged(Option<PeerId>),
    NotesCommitted {
        rev: u64,
        actor: PeerId,
        batch: NoteBatch,
    },
    CheckpointReceived {
        checkpoint_rev: u64,
        author: PeerId,
        base_hash: Option<[u8; 32]>,
        parent_hash: Option<[u8; 32]>,
        mirror_rev: u64,
        is_fork: bool,
        new_hash: [u8; 32],
        uncompressed_size: u64,
        summary: String,
        required_plugins: Vec<String>,
        payload: Vec<u8>,
    },
    AssetAvailable {
        owner: PeerId,
        offer: AssetOffer,
    },
    ChunkRequested {
        hash: [u8; 32],
    },
    CasChunkReceived {
        hash: [u8; 32],
        raw_len: u32,
        compressed: bool,
        data: Vec<u8>,
    },
    OpRejected {
        target: TargetId,
        reason: String,
    },
    Committed {
        rev: u64,
        root_hash: [u8; 32],
    },
    Disconnected(String),
}

pub struct SessionClient {
    pub peer_info: PeerInfo,
    pub session_name: String,
    pub initial_peers: Vec<PeerInfo>,
    pub initial_baton: Option<PeerId>,
    pub initial_ops: Vec<LiveOp>,
    pub initial_notes: Vec<NoteBatch>,
    pub initial_head_checkpoint_hash: Option<[u8; 32]>,
    pub cmd_tx: mpsc::UnboundedSender<ClientCommand>,
    pub evt_rx: mpsc::UnboundedReceiver<ClientEvent>,
    actor_handle: tokio::task::JoinHandle<()>,
    endpoint: Endpoint,
}

impl SessionClient {
    pub async fn connect(ticket: &InviteTicket, config: ClientConfig) -> Result<Self, NetError> {
        let target_addr = match &config.net_mode {
            NetMode::LocalOnly => {
                let local = ticket.local_only_addr();
                if local.addrs.is_empty() {
                    return Err(NetError::Connect(
                        "invite requires Internet mode ('Allow friends on other networks')".into(),
                    ));
                }
                local
            }
            NetMode::CustomRelay(_) | NetMode::PublicRelay => ticket.host_addr.clone(),
        };
        let expected_host_id = target_addr.id;
        let endpoint = bind_endpoint(&config.net_mode, None, false).await?;

        let handshake_res: Result<_, NetError> =
            tokio::time::timeout(CONNECT_HANDSHAKE_TIMEOUT, async {
                let conn = endpoint
                    .connect(target_addr, flmp_protocol::ALPN)
                    .await
                    .map_err(|e| NetError::Connect(e.to_string()))?;

                // Defense-in-depth MITM invariant: verify Ed25519 remote identity matches ticket
                // before transmitting `session_secret`.
                if conn.remote_id() != expected_host_id {
                    conn.close(1u32.into(), b"host identity mismatch");
                    return Err(NetError::Connect(
                        "cryptographic host EndpointId mismatch".into(),
                    ));
                }

                let (mut send, mut recv) = conn
                    .open_bi()
                    .await
                    .map_err(|e| NetError::Connect(e.to_string()))?;
                let _ = send.set_priority(100);

                write_frame(
                    &mut send,
                    &ClientMsg::Hello {
                        protocol_version: PROTOCOL_VERSION,
                        fl_version: config.fl_version,
                        session_secret: ticket.session_secret,
                        name: config.name,
                        color: config.color,
                        requested_role: ticket.role,
                    },
                )
                .await?;

                let welcome = read_frame::<HostMsg>(&mut recv).await?;
                Ok((conn, send, recv, welcome))
            })
            .await
            .map_err(|_| NetError::Connect("connection timed out".into()))?;

        let (conn, send, recv, welcome) = match handshake_res {
            Ok(ok) => ok,
            Err(err) => {
                endpoint.close().await;
                return Err(err);
            }
        };

        let (session_name, peer_info, snapshot) = match welcome {
            HostMsg::Welcome {
                session_name,
                assigned_peer,
                snapshot,
            } => (session_name, assigned_peer, snapshot),
            HostMsg::Reject { reason } => {
                endpoint.close().await;
                return Err(NetError::Rejected(reason));
            }
            other => {
                endpoint.close().await;
                return Err(NetError::Codec(format!(
                    "unexpected handshake reply: {other:?}"
                )));
            }
        };

        let mut mirror = StateMirror::new();
        mirror.load_snapshot(&snapshot);
        let initial_peers = snapshot.peers.clone();
        let initial_baton = snapshot.baton_holder;
        let initial_notes = snapshot.notes.clone();
        let initial_head_checkpoint_hash = snapshot.head_checkpoint_hash;
        let initial_ops: Vec<LiveOp> = mirror
            .entries()
            .into_iter()
            .map(|(target, value)| LiveOp {
                target,
                value,
                gesture_end: true,
            })
            .collect();

        info!(
            %session_name,
            peer = %peer_info.id,
            role = ?peer_info.role,
            rev = snapshot.rev,
            "connected to FLMP host"
        );

        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<ClientCommand>();
        let (evt_tx, evt_rx) = mpsc::unbounded_channel::<ClientEvent>();
        let (net_in_tx, mut net_in_rx) = mpsc::unbounded_channel::<HostMsg>();
        let (dg_in_tx, mut dg_in_rx) = mpsc::unbounded_channel::<DatagramMsg>();
        let (bulk_in_tx, mut bulk_in_rx) = mpsc::unbounded_channel::<BulkStreamMsg>();
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<ClientMsg>();

        // High-priority stream writer task.
        let mut send = send;
        let writer = tokio::spawn(async move {
            while let Some(msg) = out_rx.recv().await {
                if write_frame(&mut send, &msg).await.is_err() {
                    break;
                }
            }
            let _ = send.finish();
        });

        // High-priority stream reader task.
        let mut recv = recv;
        let reader = tokio::spawn(async move {
            while let Ok(msg) = read_frame::<HostMsg>(&mut recv).await {
                if net_in_tx.send(msg).is_err() {
                    break;
                }
            }
        });

        // Datagram reader task.
        let dg_conn = conn.clone();
        let dg_reader = tokio::spawn(async move {
            while let Ok(bytes) = dg_conn.read_datagram().await {
                if let Ok(msg) = decode_datagram_msg::<DatagramMsg>(&bytes)
                    && dg_in_tx.send(msg).is_err()
                {
                    break;
                }
            }
        });

        // Bounded low-priority unidirectional bulk stream reader (checkpoints & CAS chunks).
        let bulk_conn = conn.clone();
        let bulk_sem = Arc::new(Semaphore::new(MAX_CONCURRENT_BULK_STREAMS));
        let bulk_reader = tokio::spawn(async move {
            while let Ok(uni_recv) = bulk_conn.accept_uni().await {
                let Ok(permit) = bulk_sem.clone().acquire_owned().await else {
                    break;
                };
                let tx = bulk_in_tx.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    if let Ok(msg) = read_bulk_uni::<BulkStreamMsg>(uni_recv).await {
                        let _ = tx.send(msg);
                    }
                });
            }
        });

        // Client state actor.
        let my_id = peer_info.id;
        let my_role = peer_info.role;
        let actor_ep = endpoint.clone();
        let mut journal = config.journal_path.map(OpJournal::open);
        let actor_handle = tokio::spawn(async move {
            let mut client_seq: u32 = 0;
            let mut journal_tick = tokio::time::interval(JOURNAL_FLUSH_INTERVAL);
            let mut mismatch_streak: u8 = 0;
            let mut last_preview_seq: std::collections::HashMap<(PeerId, TargetId), u32> =
                std::collections::HashMap::new();
            let mut settled_target_fence: std::collections::HashMap<TargetId, std::time::Instant> =
                std::collections::HashMap::new();

            loop {
                tokio::select! {
                    Some(cmd) = cmd_rx.recv() => {
                        match cmd {
                            ClientCommand::ProposeOps(ops) => {
                                if !my_role.can_edit() {
                                    let revert: Vec<LiveOp> = ops
                                        .iter()
                                        .filter_map(|op| {
                                            mirror.get(&op.target).map(|v| LiveOp {
                                                target: op.target,
                                                value: v.clone(),
                                                gesture_end: true,
                                            })
                                        })
                                        .collect();
                                    if !revert.is_empty() {
                                        let _ = evt_tx.send(ClientEvent::ApplyToLocalFl(revert));
                                    }
                                    continue;
                                }
                                client_seq = client_seq.wrapping_add(1);
                                let _ = out_tx.send(ClientMsg::ProposeOps { client_seq, ops });
                            }
                            ClientCommand::SendPreview { seq, op } => {
                                if my_role.can_edit() {
                                    let _ = send_datagram_msg(
                                        &conn,
                                        &DatagramMsg::PreviewOp {
                                            seq,
                                            actor: my_id,
                                            target: op.target,
                                            value: op.value,
                                        },
                                    );
                                }
                            }
                            ClientCommand::SendPresence {
                                focused_window,
                                active_pattern,
                                selected_channel,
                                selected_mixer,
                            } => {
                                let _ = send_datagram_msg(
                                    &conn,
                                    &DatagramMsg::Presence(PresenceState {
                                        peer: my_id,
                                        focused_window,
                                        active_pattern,
                                        selected_channel,
                                        selected_mixer,
                                        editing_target: None,
                                    }),
                                );
                            }
                            ClientCommand::RequestUndo => {
                                if my_role.can_edit() {
                                    let _ = out_tx.send(ClientMsg::RequestUndo);
                                }
                            }
                            ClientCommand::AcquireBaton => {
                                if my_role.can_edit() {
                                    let _ = out_tx.send(ClientMsg::AcquireBaton);
                                }
                            }
                            ClientCommand::ReleaseBaton => {
                                let _ = out_tx.send(ClientMsg::ReleaseBaton);
                            }
                            ClientCommand::CommitCheckpoint {
                                checkpoint_rev,
                                base_hash,
                                parent_hash,
                                mirror_rev,
                                new_hash,
                                uncompressed_size,
                                summary,
                                required_plugins,
                                payload,
                            } => {
                                if my_role.can_edit() {
                                    let c = conn.clone();
                                    let bulk = BulkStreamMsg::CheckpointDelta {
                                        checkpoint_rev,
                                        author: my_id,
                                        base_hash,
                                        new_hash,
                                        uncompressed_size,
                                        summary,
                                        required_plugins,
                                        payload,
                                        parent_hash,
                                        mirror_rev,
                                        is_fork: false,
                                    };
                                    tokio::spawn(async move {
                                        if let Err(err) = send_bulk_uni(&c, &bulk).await {
                                            warn!(%err, "failed to upload checkpoint delta");
                                        }
                                    });
                                }
                            }
                            ClientCommand::ProposeNotes(batch) => {
                                if my_role.can_edit() {
                                    let _ = out_tx.send(ClientMsg::ProposeNotes { batch });
                                }
                            }
                            ClientCommand::AnnounceAsset(offer) => {
                                if my_role.can_edit() {
                                    let _ = out_tx.send(ClientMsg::AnnounceAsset(offer));
                                }
                            }
                            ClientCommand::RequestChunk { hash } => {
                                let _ = out_tx.send(ClientMsg::RequestChunk { hash });
                            }
                            ClientCommand::SendCasChunk { hash, raw_len, compressed, data } => {
                                let c = conn.clone();
                                let bulk = BulkStreamMsg::CasChunk {
                                    hash,
                                    raw_len,
                                    compressed,
                                    data,
                                };
                                tokio::spawn(async move {
                                    if let Err(err) = send_bulk_uni(&c, &bulk).await {
                                        warn!(%err, "failed to upload CAS chunk");
                                    }
                                });
                            }
                            ClientCommand::RequestSnapshot => {
                                let _ = out_tx.send(ClientMsg::RequestSnapshot);
                            }
                            ClientCommand::ExportMirror(reply) => {
                                let _ = reply.send(mirror.clone());
                            }
                            ClientCommand::Shutdown => {
                                if let Some(j) = &mut journal {
                                    let _ = j.flush_if_dirty(true);
                                }
                                conn.close(0u32.into(), b"client shutdown");
                                break;
                            }
                        }
                    }
                    msg = net_in_rx.recv() => {
                        let Some(msg) = msg else {
                            if let Some(j) = &mut journal {
                                let _ = j.flush_if_dirty(true);
                            }
                            let _ = evt_tx.send(ClientEvent::Disconnected("host closed connection".into()));
                            break;
                        };
                        match msg {
                            HostMsg::CommitOps { ops, root_hash } => {
                                if ops.len() > flmp_protocol::MAX_OPS_PER_BATCH {
                                    warn!(count = ops.len(), "ignored oversized CommitOps from host");
                                    continue;
                                }
                                let mut to_apply = Vec::new();
                                let now_commit = std::time::Instant::now();
                                for stamped in ops {
                                    if !stamped.op.is_valid() {
                                        continue;
                                    }
                                    mirror.apply_stamped(&stamped);
                                    if stamped.op.gesture_end {
                                        settled_target_fence.insert(stamped.op.target, now_commit);
                                    }
                                    if let Some(j) = &mut journal {
                                        j.push(stamped.clone());
                                    }
                                    if stamped.actor != my_id || stamped.is_undo {
                                        to_apply.push(stamped.op);
                                    }
                                }
                                if !to_apply.is_empty() {
                                    let _ = evt_tx.send(ClientEvent::ApplyToLocalFl(to_apply));
                                }
                                if mirror.root_hash() == root_hash {
                                    mismatch_streak = 0;
                                } else {
                                    debug!(rev = mirror.rev(), "root hash differs after CommitOps; awaiting next digest");
                                }
                                let _ = evt_tx.send(ClientEvent::Committed {
                                    rev: mirror.rev(),
                                    root_hash: mirror.root_hash(),
                                });
                            }
                            HostMsg::OpRejected { target, reason, authoritative_value, .. } => {
                                if target.is_in_bounds()
                                    && let Some(val) = authoritative_value
                                    && val.is_valid()
                                {
                                    apply_authoritative_revert(&mut mirror, target, val, &evt_tx);
                                }
                                let _ = evt_tx.send(ClientEvent::OpRejected { target, reason });
                            }
                            HostMsg::Snapshot(snap) => {
                                mirror.load_snapshot(&snap);
                                mismatch_streak = 0;
                                let ops: Vec<LiveOp> = mirror
                                    .entries()
                                    .into_iter()
                                    .map(|(target, value)| LiveOp {
                                        target,
                                        value,
                                        gesture_end: true,
                                    })
                                    .collect();
                                if !ops.is_empty() {
                                    let _ = evt_tx.send(ClientEvent::ApplyToLocalFl(ops));
                                }
                            }
                            HostMsg::PeerJoined(p) => {
                                let _ = evt_tx.send(ClientEvent::PeerJoined(p));
                            }
                            HostMsg::PeerLeft { peer } => {
                                let _ = evt_tx.send(ClientEvent::PeerLeft(peer));
                            }
                            HostMsg::BatonChanged { holder } => {
                                let _ = evt_tx.send(ClientEvent::BatonChanged(holder));
                            }
                            HostMsg::NotesCommitted { rev, actor, batch } => {
                                let _ = evt_tx.send(ClientEvent::NotesCommitted { rev, actor, batch });
                            }
                            HostMsg::AssetAvailable { owner, offer } => {
                                let _ = evt_tx.send(ClientEvent::AssetAvailable { owner, offer });
                            }
                            HostMsg::ServeChunk { hash } => {
                                let _ = evt_tx.send(ClientEvent::ChunkRequested { hash });
                            }
                            HostMsg::Welcome { .. }
                            | HostMsg::Reject { .. }
                            | HostMsg::Pong { .. } => {}
                        }
                    }
                    Some(bulk) = bulk_in_rx.recv() => {
                        match bulk {
                            BulkStreamMsg::CheckpointDelta {
                                checkpoint_rev,
                                author,
                                base_hash,
                                new_hash,
                                uncompressed_size,
                                summary,
                                required_plugins,
                                payload,
                                parent_hash,
                                mirror_rev,
                                is_fork,
                            } => {
                                let _ = evt_tx.send(ClientEvent::CheckpointReceived {
                                    checkpoint_rev,
                                    author,
                                    base_hash,
                                    parent_hash,
                                    mirror_rev,
                                    is_fork,
                                    new_hash,
                                    uncompressed_size,
                                    summary,
                                    required_plugins,
                                    payload,
                                });
                            }
                            BulkStreamMsg::CasChunk {
                                hash,
                                raw_len,
                                compressed,
                                data,
                            } => {
                                let _ = evt_tx.send(ClientEvent::CasChunkReceived {
                                    hash,
                                    raw_len,
                                    compressed,
                                    data,
                                });
                            }
                        }
                    }
                    Some(dg) = dg_in_rx.recv() => {
                        match dg {
                            DatagramMsg::PreviewOp { seq, actor, target, value } => {
                                if actor != my_id && target.is_in_bounds() && value.is_valid() {
                                    let fenced = settled_target_fence
                                        .get(&target)
                                        .is_some_and(|t| t.elapsed() < Duration::from_millis(250));
                                    let is_newer = last_preview_seq
                                        .get(&(actor, target))
                                        .is_none_or(|&prev| (seq.wrapping_sub(prev) as i32) > 0);
                                    if !fenced && is_newer {
                                        last_preview_seq.insert((actor, target), seq);
                                        let _ = evt_tx.send(ClientEvent::RemotePreview {
                                            actor,
                                            op: LiveOp { target, value, gesture_end: false },
                                        });
                                    }
                                }
                            }
                            DatagramMsg::Presence(pres) => {
                                if pres.peer != my_id {
                                    let _ = evt_tx.send(ClientEvent::RemotePresence(pres));
                                }
                            }
                            DatagramMsg::StateDigest { rev, root_hash } => {
                                if rev == mirror.rev() && root_hash != mirror.root_hash() {
                                    mismatch_streak = mismatch_streak.saturating_add(1);
                                    if mismatch_streak >= 2 {
                                        warn!(rev, "detected state root drift; requesting full snapshot repair");
                                        let _ = out_tx.send(ClientMsg::RequestSnapshot);
                                        mismatch_streak = 0;
                                    }
                                } else {
                                    mismatch_streak = 0;
                                }
                            }
                        }
                    }
                    _ = journal_tick.tick() => {
                        if let Some(j) = &mut journal
                            && let Err(err) = j.flush_if_dirty(false) {
                                warn!(%err, "failed to flush client op journal");
                            }
                    }
                }
            }
            bulk_reader.abort();
            writer.abort();
            reader.abort();
            dg_reader.abort();
            actor_ep.close().await;
        });

        Ok(Self {
            peer_info,
            session_name,
            initial_peers,
            initial_baton,
            initial_ops,
            initial_notes,
            initial_head_checkpoint_hash,
            cmd_tx,
            evt_rx,
            actor_handle,
            endpoint,
        })
    }

    /// Snapshot the client's synchronized local [`StateMirror`] (ready for 1-click re-hosting).
    pub async fn export_mirror(&self) -> Option<StateMirror> {
        let (tx, rx) = oneshot::channel();
        let _ = self.cmd_tx.send(ClientCommand::ExportMirror(tx));
        rx.await.ok()
    }

    pub async fn shutdown(self) {
        let _ = self.cmd_tx.send(ClientCommand::Shutdown);
        let _ = tokio::time::timeout(Duration::from_secs(2), self.actor_handle).await;
        self.endpoint.close().await;
    }
}

fn apply_authoritative_revert(
    mirror: &mut StateMirror,
    target: TargetId,
    val: OpValue,
    evt_tx: &mpsc::UnboundedSender<ClientEvent>,
) {
    mirror.set(target, val.clone());
    let _ = evt_tx.send(ClientEvent::ApplyToLocalFl(vec![LiveOp {
        target,
        value: val,
        gesture_end: true,
    }]));
}
