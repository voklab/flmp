//! Authoritative P2P session host over `iroh 1.7`.

use crate::framing::{
    decode_datagram_msg, read_bulk_uni, read_frame, read_hello_frame, send_bulk_uni,
    send_datagram_msg, write_frame,
};
use crate::{InviteTicket, NetError, NetMode, bind_endpoint, collect_dialable_addr, now_unix_ms};
use flmp_protocol::{
    AssetOffer, BulkStreamMsg, BundledSampleRef, ClientMsg, DatagramMsg, HostEngine, HostMsg,
    LiveOp, MAX_ASSET_CHUNK_BYTES, MAX_OPS_PER_BATCH, NoteBatch, OpJournal, PROTOCOL_VERSION,
    PeerId, PeerInfo, PresenceState, Role, SnapshotState, StampedOp, StateMirror, StructureNotice,
    TopologySummary, UndoResult, is_fl_version_supported, sanitize_display_name,
};
use iroh::endpoint::Connection;
use iroh::{Endpoint, SecretKey};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::sync::{Semaphore, mpsc, oneshot};
use tracing::{debug, info, warn};

const JOURNAL_FLUSH_INTERVAL: Duration = Duration::from_secs(10);
const DIGEST_INTERVAL: Duration = Duration::from_secs(1);
const PRE_AUTH_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const SNAPSHOT_RATE_LIMIT: Duration = Duration::from_secs(2);
const PEER_OUTBOUND_QUEUE_CAP: usize = 512;
const PEER_INBOUND_QUEUE_CAP: usize = 2048;
const MAX_CONCURRENT_CONNECTIONS: usize = 16;
const MAX_SESSION_PEERS: usize = 16;
const MAX_PEER_BULK_STREAMS: usize = 4;
const MAX_TRACKED_CHUNKS: usize = 32_768;
const MAX_CHECKPOINT_BYTES: u64 = 128 * 1024 * 1024;
const MAX_OP_BATCHES_PER_SEC: u32 = 60;
const MAX_OPS_PER_SEC: u32 = 512;
const MAX_NOTES_PER_SEC: u32 = 10;
const MAX_ANNOUNCE_PER_SEC: u32 = 30;
const MAX_CHUNK_REQS_PER_SEC: u32 = 400;
const MAX_CONTROL_MSGS_PER_SEC: u32 = 20;
const MAX_DATAGRAMS_PER_SEC: u32 = 120;

static NEXT_CONN_ID: AtomicU64 = AtomicU64::new(1);

/// Private cryptographic host identity & invite secrets saved locally so a producer can
/// resume hosting a previous session using the exact same invite link.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostCredentials {
    pub secret_key: [u8; 32],
    pub editor_secret: [u8; 32],
    pub readonly_secret: [u8; 32],
}

#[derive(Debug, Clone)]
pub struct HostConfig {
    pub session_name: String,
    pub host_name: String,
    pub host_color: [u8; 3],
    pub net_mode: NetMode,
    pub journal_path: Option<PathBuf>,
}

/// Commands sent from the local host daemon/FL bridge into the host actor.
pub enum HostCommand {
    SeedState(Vec<LiveOp>),
    LocalOps(Vec<LiveOp>),
    LocalPreview {
        seq: u32,
        op: LiveOp,
    },
    LocalPresence {
        focused_window: i32,
        active_pattern: u16,
        selected_channel: u16,
        selected_mixer: u16,
    },
    LocalUndo,
    AcquireBaton,
    ReleaseBaton,
    LocalStructureChanged {
        topology: TopologySummary,
        summary: String,
    },
    UpdateTopology(TopologySummary),
    CommitCheckpoint {
        checkpoint_rev: u64,
        base_hash: Option<[u8; 32]>,
        parent_hash: Option<[u8; 32]>,
        mirror_rev: u64,
        new_hash: [u8; 32],
        uncompressed_size: u64,
        summary: String,
        required_plugins: Vec<String>,
        bundled_samples: Vec<BundledSampleRef>,
        payload: Vec<u8>,
    },
    /// Confirm a quarantined remote checkpoint passed full BLAKE3/zstd/FLP verification
    /// so the host may safely promote head, bump generation, and relay it to other peers.
    ConfirmRemoteCheckpoint {
        checkpoint_rev: u64,
        author: PeerId,
        base_hash: Option<[u8; 32]>,
        parent_hash: Option<[u8; 32]>,
        mirror_rev: u64,
        new_hash: [u8; 32],
        uncompressed_size: u64,
        summary: String,
        required_plugins: Vec<String>,
        bundled_samples: Vec<BundledSampleRef>,
        payload: Vec<u8>,
        promote_head: bool,
    },
    ProposeNotes(NoteBatch),
    AnnounceAsset(AssetOffer),
    SendCasChunk {
        hash: [u8; 32],
        raw_len: u32,
        compressed: bool,
        data: Vec<u8>,
    },
    RequestChunk {
        hash: [u8; 32],
    },
    QuerySnapshot(oneshot::Sender<SnapshotState>),
    Shutdown,
}

/// Events emitted by the host actor to the local host daemon/FL bridge.
#[derive(Debug, Clone)]
pub enum HostEvent {
    PeerJoined(PeerInfo),
    PeerLeft(PeerId),
    /// Remote ops accepted by the host that must be applied to the host's own FL Studio.
    ApplyToLocalFl(Vec<LiveOp>),
    RemotePreview {
        actor: PeerId,
        op: LiveOp,
    },
    RemotePresence(PresenceState),
    BatonChanged(Option<PeerId>),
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
        bundled_samples: Vec<BundledSampleRef>,
        payload: Vec<u8>,
    },
    /// A simultaneous save lost the first-writer-wins race against the authoritative session head.
    /// Never broadcast to other peers so two simultaneous saves cannot swap projects between users.
    CheckpointRejected {
        author: PeerId,
        rejected_hash: [u8; 32],
        summary: String,
        head_checkpoint_hash: Option<[u8; 32]>,
        project_generation: u64,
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
    Committed {
        rev: u64,
        count: usize,
        root_hash: [u8; 32],
    },
}

enum PeerInbound {
    Connected {
        conn_id: u64,
        info: PeerInfo,
        conn: Connection,
        tx: mpsc::Sender<HostMsg>,
    },
    StreamMsg {
        peer: PeerId,
        msg: ClientMsg,
    },
    Datagram {
        peer: PeerId,
        msg: DatagramMsg,
    },
    Bulk {
        peer: PeerId,
        msg: BulkStreamMsg,
    },
    Disconnected {
        conn_id: u64,
        peer: PeerId,
    },
}

#[derive(Debug)]
struct FixedWindow {
    window_start: std::time::Instant,
    count: u32,
}

impl FixedWindow {
    fn new(now: std::time::Instant) -> Self {
        Self {
            window_start: now,
            count: 0,
        }
    }

    fn allow(&mut self, now: std::time::Instant, cost: u32, limit: u32) -> bool {
        if now.saturating_duration_since(self.window_start) >= Duration::from_secs(1) {
            self.window_start = now;
            self.count = 0;
        }
        let next = self.count.saturating_add(cost);
        if next > limit {
            return false;
        }
        self.count = next;
        true
    }
}

#[derive(Debug)]
struct PeerRateLimiter {
    last_snapshot_req: Option<std::time::Instant>,
    op_batches: FixedWindow,
    ops_count: FixedWindow,
    notes: FixedWindow,
    announces: FixedWindow,
    chunk_reqs: FixedWindow,
    control: FixedWindow,
    datagrams: FixedWindow,
}

impl PeerRateLimiter {
    fn new(now: std::time::Instant) -> Self {
        Self {
            last_snapshot_req: None,
            op_batches: FixedWindow::new(now),
            ops_count: FixedWindow::new(now),
            notes: FixedWindow::new(now),
            announces: FixedWindow::new(now),
            chunk_reqs: FixedWindow::new(now),
            control: FixedWindow::new(now),
            datagrams: FixedWindow::new(now),
        }
    }

    fn allow_snapshot(&mut self, now: std::time::Instant) -> bool {
        let allowed = self
            .last_snapshot_req
            .is_none_or(|t| now.saturating_duration_since(t) >= SNAPSHOT_RATE_LIMIT);
        if allowed {
            self.last_snapshot_req = Some(now);
        }
        allowed
    }

    fn allow_ops(&mut self, now: std::time::Instant, op_count: usize) -> bool {
        let cost = op_count.min(u32::MAX as usize) as u32;
        self.op_batches.allow(now, 1, MAX_OP_BATCHES_PER_SEC)
            && self.ops_count.allow(now, cost, MAX_OPS_PER_SEC)
    }

    fn allow_notes(&mut self, now: std::time::Instant) -> bool {
        self.notes.allow(now, 1, MAX_NOTES_PER_SEC)
    }

    fn allow_announce(&mut self, now: std::time::Instant) -> bool {
        self.announces.allow(now, 1, MAX_ANNOUNCE_PER_SEC)
    }

    fn allow_chunk_req(&mut self, now: std::time::Instant) -> bool {
        self.chunk_reqs.allow(now, 1, MAX_CHUNK_REQS_PER_SEC)
    }

    fn allow_control(&mut self, now: std::time::Instant) -> bool {
        self.control.allow(now, 1, MAX_CONTROL_MSGS_PER_SEC)
    }

    fn allow_datagram(&mut self, now: std::time::Instant) -> bool {
        self.datagrams.allow(now, 1, MAX_DATAGRAMS_PER_SEC)
    }
}

struct ConnectedPeer {
    conn_id: u64,
    conn: Connection,
    tx: mpsc::Sender<HostMsg>,
    rate: PeerRateLimiter,
}

impl ConnectedPeer {
    fn send_bounded(&self, msg: HostMsg) {
        if self.tx.try_send(msg).is_err() {
            warn!(
                conn_id = self.conn_id,
                "closing slow/flooding peer (outbound queue full)"
            );
            self.conn.close(2u32.into(), b"slow consumer");
        }
    }
}

/// Running FLMP session host handle.
pub struct SessionHost {
    pub host_id: PeerId,
    pub editor_ticket: InviteTicket,
    pub readonly_ticket: InviteTicket,
    pub credentials: HostCredentials,
    pub cmd_tx: mpsc::UnboundedSender<HostCommand>,
    pub evt_rx: mpsc::UnboundedReceiver<HostEvent>,
    actor_handle: tokio::task::JoinHandle<()>,
    endpoint: Endpoint,
}

impl SessionHost {
    pub async fn start(config: HostConfig) -> Result<Self, NetError> {
        Self::start_with_mirror(config, None, None).await
    }

    /// Re-host an existing session from a peer's locally synchronized [`StateMirror`].
    pub async fn rehost(config: HostConfig, mirror: StateMirror) -> Result<Self, NetError> {
        Self::start_with_mirror(config, Some(mirror), None).await
    }

    /// Resume a previously hosted session using its saved [`HostCredentials`] so existing
    /// collaborators see the session come back online and can rejoin with their cached invite.
    pub async fn resume(
        config: HostConfig,
        credentials: HostCredentials,
        initial_mirror: Option<StateMirror>,
    ) -> Result<Self, NetError> {
        Self::start_with_mirror(config, initial_mirror, Some(credentials)).await
    }

    async fn start_with_mirror(
        config: HostConfig,
        initial_mirror: Option<StateMirror>,
        saved_creds: Option<HostCredentials>,
    ) -> Result<Self, NetError> {
        let (sk, editor_secret, readonly_secret) = match saved_creds {
            Some(c) => (
                SecretKey::from_bytes(&c.secret_key),
                c.editor_secret,
                c.readonly_secret,
            ),
            None => {
                let mut sk_bytes = [0u8; 32];
                let mut ed = [0u8; 32];
                let mut ro = [0u8; 32];
                rand::rng().fill_bytes(&mut sk_bytes);
                rand::rng().fill_bytes(&mut ed);
                rand::rng().fill_bytes(&mut ro);
                (SecretKey::from_bytes(&sk_bytes), ed, ro)
            }
        };
        let credentials = HostCredentials {
            secret_key: sk.to_bytes(),
            editor_secret,
            readonly_secret,
        };

        let endpoint = bind_endpoint(&config.net_mode, Some(sk), true).await?;
        let host_addr = collect_dialable_addr(&endpoint);
        let host_id = PeerId::from_bytes(*endpoint.id().as_bytes());

        let editor_ticket = InviteTicket {
            session_name: config.session_name.clone(),
            host_addr: host_addr.clone(),
            session_secret: editor_secret,
            role: Role::Editor,
        };
        let readonly_ticket = InviteTicket {
            session_name: config.session_name.clone(),
            host_addr,
            session_secret: readonly_secret,
            role: Role::ReadOnly,
        };

        let host_info = PeerInfo {
            id: host_id,
            name: {
                let clean = sanitize_display_name(&config.host_name, 32);
                if clean.is_empty() {
                    "Host".into()
                } else {
                    clean
                }
            },
            color: config.host_color,
            role: Role::Host,
        };

        let clean_session_name = {
            let clean = sanitize_display_name(&config.session_name, 64);
            if clean.is_empty() {
                "FLMP Session".into()
            } else {
                clean
            }
        };

        let engine = match initial_mirror {
            Some(mirror) => HostEngine::rehost_from_mirror(&clean_session_name, host_info, mirror),
            None => HostEngine::new(&clean_session_name, host_info),
        };

        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (evt_tx, evt_rx) = mpsc::unbounded_channel();
        let (peer_in_tx, peer_in_rx) = mpsc::channel(PEER_INBOUND_QUEUE_CAP);

        // Spawn bounded accept loop for incoming iroh QUIC connections.
        let accept_ep = endpoint.clone();
        let accept_tx = peer_in_tx.clone();
        let session_name_accept = clean_session_name.clone();
        let conn_sem = Arc::new(Semaphore::new(MAX_CONCURRENT_CONNECTIONS));
        tokio::spawn(async move {
            while let Some(incoming) = accept_ep.accept().await {
                let Ok(permit) = conn_sem.clone().try_acquire_owned() else {
                    warn!("dropping incoming connection: max concurrent peer limit reached");
                    continue;
                };
                let peer_in = accept_tx.clone();
                let sname = session_name_accept.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    match tokio::time::timeout(PRE_AUTH_HANDSHAKE_TIMEOUT, incoming).await {
                        Ok(Ok(conn)) => {
                            handle_incoming_connection(
                                conn,
                                sname,
                                editor_secret,
                                readonly_secret,
                                peer_in,
                            )
                            .await;
                        }
                        Ok(Err(err)) => {
                            debug!(%err, "incoming iroh connection failed handshake");
                        }
                        Err(_) => {
                            debug!("incoming iroh QUIC handshake timed out");
                        }
                    }
                });
            }
        });

        // Spawn authoritative host state actor.
        let actor_ep = endpoint.clone();
        let journal = config.journal_path.map(OpJournal::open);
        let actor_handle = tokio::spawn(run_host_actor(
            host_id, engine, journal, cmd_rx, evt_tx, peer_in_rx, actor_ep,
        ));

        Ok(Self {
            host_id,
            editor_ticket,
            readonly_ticket,
            credentials,
            cmd_tx,
            evt_rx,
            actor_handle,
            endpoint,
        })
    }

    pub async fn snapshot(&self) -> Option<SnapshotState> {
        let (tx, rx) = oneshot::channel();
        let _ = self.cmd_tx.send(HostCommand::QuerySnapshot(tx));
        rx.await.ok()
    }

    pub async fn shutdown(self) {
        let _ = self.cmd_tx.send(HostCommand::Shutdown);
        let _ = tokio::time::timeout(Duration::from_secs(2), self.actor_handle).await;
        self.endpoint.close().await;
    }
}

fn ct_eq_32(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for i in 0..32 {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

async fn handle_incoming_connection(
    conn: Connection,
    _session_name: String,
    editor_secret: [u8; 32],
    readonly_secret: [u8; 32],
    peer_in_tx: mpsc::Sender<PeerInbound>,
) {
    let conn_id = NEXT_CONN_ID.fetch_add(1, Ordering::Relaxed);
    let peer_id = PeerId::from_bytes(*conn.remote_id().as_bytes());

    // Strict 5-second timeout and 4 KiB pre-authentication cap on opening bi-stream + reading Hello.
    let pre_auth = tokio::time::timeout(PRE_AUTH_HANDSHAKE_TIMEOUT, async {
        let (send, mut recv) = conn.accept_bi().await.ok()?;
        let _ = send.set_priority(100);
        let first = read_hello_frame::<ClientMsg>(&mut recv).await.ok()?;
        Some((send, recv, first))
    })
    .await;

    let Ok(Some((mut send, mut recv, first))) = pre_auth else {
        conn.close(0u32.into(), b"handshake timeout");
        return;
    };

    let ClientMsg::Hello {
        protocol_version,
        fl_version,
        session_secret,
        name,
        color,
        requested_role: _,
    } = first
    else {
        let _ = write_frame(
            &mut send,
            &HostMsg::Reject {
                reason: "expected Hello".into(),
            },
        )
        .await;
        return;
    };

    if protocol_version != PROTOCOL_VERSION {
        let _ = write_frame(
            &mut send,
            &HostMsg::Reject {
                reason: format!(
                    "FLMP version mismatch — update both computers to the latest FLMP (host protocol v{PROTOCOL_VERSION}, yours v{protocol_version})"
                ),
            },
        )
        .await;
        return;
    }

    if !is_fl_version_supported(&fl_version) {
        let clean_ver = sanitize_display_name(&fl_version, 24);
        let _ = write_frame(
            &mut send,
            &HostMsg::Reject {
                reason: format!(
                    "FL Studio 26.2 or newer is required for security (client reported {clean_ver:?})"
                ),
            },
        )
        .await;
        return;
    }

    // Cryptographically determine role from the presented invite secret (evaluate both in constant time).
    let is_editor = ct_eq_32(&session_secret, &editor_secret);
    let is_readonly = ct_eq_32(&session_secret, &readonly_secret);
    let role = if is_editor {
        Role::Editor
    } else if is_readonly {
        Role::ReadOnly
    } else {
        let _ = write_frame(
            &mut send,
            &HostMsg::Reject {
                reason: "invalid session secret".into(),
            },
        )
        .await;
        return;
    };

    let clean_name = sanitize_display_name(&name, 32);
    let info = PeerInfo {
        id: peer_id,
        name: if clean_name.is_empty() {
            format!("Peer-{}", peer_id.short())
        } else {
            clean_name
        },
        color,
        role,
    };

    let (out_tx, mut out_rx) = mpsc::channel::<HostMsg>(PEER_OUTBOUND_QUEUE_CAP);
    if peer_in_tx
        .send(PeerInbound::Connected {
            conn_id,
            info,
            conn: conn.clone(),
            tx: out_tx,
        })
        .await
        .is_err()
    {
        return;
    }

    // Writer task for reliable HostMsg frames (high priority +100).
    let writer_handle = tokio::spawn(async move {
        while let Some(msg) = out_rx.recv().await {
            if write_frame(&mut send, &msg).await.is_err() {
                break;
            }
        }
        let _ = send.finish();
    });

    // Datagram reader task (ephemeral mid-drag previews & presence; drops cleanly under backpressure).
    let dg_conn = conn.clone();
    let dg_tx = peer_in_tx.clone();
    let dg_handle = tokio::spawn(async move {
        while let Ok(bytes) = dg_conn.read_datagram().await {
            if let Ok(msg) = decode_datagram_msg::<DatagramMsg>(&bytes) {
                match dg_tx.try_send(PeerInbound::Datagram { peer: peer_id, msg }) {
                    Ok(()) | Err(mpsc::error::TrySendError::Full(_)) => {}
                    Err(mpsc::error::TrySendError::Closed(_)) => break,
                }
            }
        }
    });

    // Low-priority unidirectional bulk stream reader (ONLY permitted for Editors, bounded to 4 streams).
    let bulk_handle = if role.can_edit() {
        let bulk_conn = conn.clone();
        let bulk_tx = peer_in_tx.clone();
        let bulk_sem = Arc::new(Semaphore::new(MAX_PEER_BULK_STREAMS));
        Some(tokio::spawn(async move {
            while let Ok(uni_recv) = bulk_conn.accept_uni().await {
                let Ok(permit) = bulk_sem.clone().acquire_owned().await else {
                    break;
                };
                let tx = bulk_tx.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    match read_bulk_uni::<BulkStreamMsg>(uni_recv).await {
                        Ok(msg) => {
                            let _ = tx.send(PeerInbound::Bulk { peer: peer_id, msg }).await;
                        }
                        Err(err) => {
                            debug!(%err, peer = %peer_id, "bulk stream read failed");
                        }
                    }
                });
            }
        }))
    } else {
        None
    };

    // Reliable ClientMsg reader loop (awaits bounded channel so QUIC flow control slows flooding peers).
    while let Ok(msg) = read_frame::<ClientMsg>(&mut recv).await {
        if peer_in_tx
            .send(PeerInbound::StreamMsg { peer: peer_id, msg })
            .await
            .is_err()
        {
            break;
        }
    }

    if let Some(h) = bulk_handle {
        h.abort();
    }
    dg_handle.abort();
    writer_handle.abort();
    let _ = peer_in_tx
        .send(PeerInbound::Disconnected {
            conn_id,
            peer: peer_id,
        })
        .await;
}

fn spawn_broadcast_bulk(
    peers: &HashMap<PeerId, ConnectedPeer>,
    exclude: Option<PeerId>,
    msg: BulkStreamMsg,
) {
    for (&pid, p) in peers {
        if Some(pid) == exclude {
            continue;
        }
        let conn = p.conn.clone();
        let msg_c = msg.clone();
        tokio::spawn(async move {
            if let Err(err) = send_bulk_uni(&conn, &msg_c).await {
                debug!(%err, "failed to forward bulk stream to peer");
            }
        });
    }
}

async fn run_host_actor(
    host_id: PeerId,
    mut engine: HostEngine,
    mut journal: Option<OpJournal>,
    mut cmd_rx: mpsc::UnboundedReceiver<HostCommand>,
    evt_tx: mpsc::UnboundedSender<HostEvent>,
    mut peer_in_rx: mpsc::Receiver<PeerInbound>,
    endpoint: Endpoint,
) {
    let mut peers: HashMap<PeerId, ConnectedPeer> = HashMap::new();
    let mut journal_tick = tokio::time::interval(JOURNAL_FLUSH_INTERVAL);
    let mut digest_tick = tokio::time::interval(DIGEST_INTERVAL);
    // Track which peer owns which announced CAS chunk so chunk requests route cleanly.
    let mut chunk_owners: HashMap<[u8; 32], PeerId> = HashMap::new();
    // Track active asset offers so late joiners automatically receive session samples/stems.
    let mut active_asset_offers: HashMap<[u8; 32], (PeerId, AssetOffer)> = HashMap::new();
    // Track which peers explicitly requested a chunk so served chunks go only to requesters (no broadcast amplification).
    let mut chunk_requesters: HashMap<[u8; 32], HashSet<PeerId>> = HashMap::new();
    // Keep the session's self-contained starter `.flp` checkpoint so collaborators who join
    // after hosting starts automatically receive the hosted project file.
    let mut starter_checkpoint: Option<BulkStreamMsg> = None;

    loop {
        tokio::select! {
            Some(cmd) = cmd_rx.recv() => {
                match cmd {
                    HostCommand::SeedState(ops) => {
                        let stamped = engine.seed_host_state(host_id, ops, now_unix_ms());
                        if !stamped.is_empty() {
                            broadcast_commit(&peers, &mut journal, stamped, engine.root_hash(), &evt_tx);
                        }
                    }
                    HostCommand::LocalOps(ops) => {
                        let now = now_unix_ms();
                        let mut committed = Vec::new();
                        let mut reverts = Vec::new();
                        for op in ops {
                            let target = op.target;
                            match engine.apply_op(host_id, op, now) {
                                Ok(Some(s)) => committed.push(s),
                                Ok(None) => {}
                                Err(reason) => {
                                    debug!(%reason, "host local op blocked by active peer lease");
                                    if let Some(val) = engine.mirror().get(&target).cloned() {
                                        reverts.push(LiveOp {
                                            target,
                                            value: val,
                                            gesture_end: true,
                                        });
                                    }
                                }
                            }
                        }
                        if !reverts.is_empty() {
                            let _ = evt_tx.send(HostEvent::ApplyToLocalFl(reverts));
                        }
                        if !committed.is_empty() {
                            broadcast_commit(&peers, &mut journal, committed, engine.root_hash(), &evt_tx);
                        }
                    }
                    HostCommand::LocalPreview { seq, op } => {
                        let now = now_unix_ms();
                        if engine.can_preview(host_id, op.target, now) {
                            let dg = DatagramMsg::PreviewOp {
                                seq,
                                actor: host_id,
                                target: op.target,
                                value: op.value,
                            };
                            for p in peers.values() {
                                let _ = send_datagram_msg(&p.conn, &dg);
                            }
                        }
                    }
                    HostCommand::LocalPresence {
                        focused_window,
                        active_pattern,
                        selected_channel,
                        selected_mixer,
                    } => {
                        let dg = DatagramMsg::Presence(PresenceState {
                            peer: host_id,
                            focused_window,
                            active_pattern,
                            selected_channel,
                            selected_mixer,
                            editing_target: None,
                        });
                        for p in peers.values() {
                            let _ = send_datagram_msg(&p.conn, &dg);
                        }
                    }
                    HostCommand::LocalUndo => {
                        if let UndoResult::Applied(s) = engine.undo(host_id, now_unix_ms()) {
                            let _ = evt_tx.send(HostEvent::ApplyToLocalFl(vec![s.op.clone()]));
                            broadcast_commit(&peers, &mut journal, vec![s], engine.root_hash(), &evt_tx);
                        }
                    }
                    HostCommand::AcquireBaton => {
                        if engine.acquire_baton(host_id).is_ok() {
                            let _ = evt_tx.send(HostEvent::BatonChanged(Some(host_id)));
                            for p in peers.values() {
                                p.send_bounded(HostMsg::BatonChanged { holder: Some(host_id) });
                            }
                        }
                    }
                    HostCommand::ReleaseBaton => {
                        if engine.release_baton(host_id) {
                            let _ = evt_tx.send(HostEvent::BatonChanged(None));
                            for p in peers.values() {
                                p.send_bounded(HostMsg::BatonChanged { holder: None });
                            }
                        }
                    }
                    HostCommand::LocalStructureChanged { topology, summary } => {
                        let clean = sanitize_display_name(&summary, 120);
                        // Auto-claim soft structure baton if currently free so peers know who is adding plugins.
                        if engine.baton_holder().is_none() && engine.acquire_baton(host_id).is_ok() {
                            let _ = evt_tx.send(HostEvent::BatonChanged(Some(host_id)));
                            for p in peers.values() {
                                p.send_bounded(HostMsg::BatonChanged { holder: Some(host_id) });
                            }
                        }
                        let notice = StructureNotice {
                            peer: host_id,
                            topology,
                            summary: clean,
                        };
                        for p in peers.values() {
                            p.send_bounded(HostMsg::StructureActivity(notice.clone()));
                        }
                    }
                    HostCommand::UpdateTopology(topology) => {
                        engine.set_topology(topology);
                    }
                    HostCommand::CommitCheckpoint {
                        checkpoint_rev,
                        base_hash,
                        parent_hash,
                        mirror_rev,
                        new_hash,
                        uncompressed_size,
                        summary,
                        required_plugins,
                        bundled_samples,
                        payload,
                    } => {
                        if engine.baton_holder() == Some(host_id) || engine.baton_holder().is_none() {
                            // Strict first-writer-wins CAS: never overwrite a newer already-accepted
                            // session head if the host saved simultaneously from an older revision.
                            let is_fork = engine.record_checkpoint(new_hash, parent_hash, false);
                            if is_fork {
                                warn!("rejected stale host checkpoint commit to prevent simultaneous-save swap");
                                let _ = evt_tx.send(HostEvent::CheckpointRejected {
                                    author: host_id,
                                    rejected_hash: new_hash,
                                    summary: sanitize_display_name(&summary, 128),
                                    head_checkpoint_hash: engine.head_checkpoint_hash(),
                                    project_generation: engine.project_generation(),
                                });
                            } else {
                                if let Some(j) = &mut journal {
                                    let _ = j.truncate();
                                }
                                let proj_gen = engine.project_generation();
                                let topo = engine.topology();
                                let bulk = BulkStreamMsg::CheckpointDelta {
                                    checkpoint_rev,
                                    author: host_id,
                                    base_hash,
                                    new_hash,
                                    uncompressed_size,
                                    summary,
                                    required_plugins,
                                    payload,
                                    parent_hash,
                                    mirror_rev,
                                    is_fork: false,
                                    bundled_samples,
                                };
                                if base_hash.is_none() {
                                    starter_checkpoint = Some(bulk.clone());
                                }
                                spawn_broadcast_bulk(&peers, None, bulk);
                                let gen_msg = HostMsg::GenerationChanged {
                                    project_generation: proj_gen,
                                    head_checkpoint_hash: engine.head_checkpoint_hash(),
                                    topology: topo,
                                };
                                for p in peers.values() {
                                    p.send_bounded(gen_msg.clone());
                                }
                                let _ = evt_tx.send(HostEvent::GenerationChanged {
                                    project_generation: proj_gen,
                                    head_checkpoint_hash: engine.head_checkpoint_hash(),
                                    topology: topo,
                                });
                            }
                            // Automatically release structural baton once host publishes save.
                            if engine.release_baton(host_id) {
                                let _ = evt_tx.send(HostEvent::BatonChanged(None));
                                for p in peers.values() {
                                    p.send_bounded(HostMsg::BatonChanged { holder: None });
                                }
                            }
                        } else {
                            warn!("host cannot commit checkpoint while another peer holds the baton");
                        }
                    }
                    HostCommand::ConfirmRemoteCheckpoint {
                        checkpoint_rev,
                        author,
                        base_hash,
                        parent_hash,
                        mirror_rev,
                        new_hash,
                        uncompressed_size,
                        summary,
                        required_plugins,
                        bundled_samples,
                        payload,
                        promote_head,
                    } => {
                        let is_fork = engine.record_checkpoint(new_hash, parent_hash, promote_head);
                        let clean_summary = sanitize_display_name(&summary, 128);
                        let accepted = promote_head || !is_fork;
                        if accepted {
                            let fwd = BulkStreamMsg::CheckpointDelta {
                                checkpoint_rev,
                                author,
                                base_hash,
                                new_hash,
                                uncompressed_size,
                                summary: clean_summary,
                                required_plugins,
                                payload,
                                parent_hash,
                                mirror_rev,
                                is_fork: false,
                                bundled_samples,
                            };
                            if base_hash.is_none() {
                                starter_checkpoint = Some(fwd.clone());
                            }
                            spawn_broadcast_bulk(&peers, Some(author), fwd);
                            let proj_gen = engine.project_generation();
                            let topo = engine.topology();
                            let gen_msg = HostMsg::GenerationChanged {
                                project_generation: proj_gen,
                                head_checkpoint_hash: engine.head_checkpoint_hash(),
                                topology: topo,
                            };
                            for p in peers.values() {
                                p.send_bounded(gen_msg.clone());
                            }
                            let _ = evt_tx.send(HostEvent::GenerationChanged {
                                project_generation: proj_gen,
                                head_checkpoint_hash: engine.head_checkpoint_hash(),
                                topology: topo,
                            });
                        } else {
                            // Never relay a losing simultaneous fork to other peers — that would
                            // cause user A to load user B's save while user B loads user A's save!
                            warn!(%author, "dropped diverged simultaneous checkpoint to prevent project swap");
                            if let Some(p) = peers.get(&author) {
                                p.send_bounded(HostMsg::GenerationChanged {
                                    project_generation: engine.project_generation(),
                                    head_checkpoint_hash: engine.head_checkpoint_hash(),
                                    topology: engine.topology(),
                                });
                            }
                            let _ = evt_tx.send(HostEvent::CheckpointRejected {
                                author,
                                rejected_hash: new_hash,
                                summary: clean_summary,
                                head_checkpoint_hash: engine.head_checkpoint_hash(),
                                project_generation: engine.project_generation(),
                            });
                        }
                        if engine.release_baton(author) {
                            let _ = evt_tx.send(HostEvent::BatonChanged(None));
                            for p in peers.values() {
                                p.send_bounded(HostMsg::BatonChanged { holder: None });
                            }
                        }
                    }
                    HostCommand::ProposeNotes(batch) => {
                        if let Ok(rev) = engine.commit_notes(host_id, batch.clone()) {
                            if let Some(j) = &mut journal {
                                j.push_notes(rev, host_id, batch.clone());
                            }
                            let msg = HostMsg::NotesCommitted {
                                rev,
                                actor: host_id,
                                batch: batch.clone(),
                            };
                            for p in peers.values() {
                                p.send_bounded(msg.clone());
                            }
                            let _ = evt_tx.send(HostEvent::NotesCommitted {
                                rev,
                                actor: host_id,
                                batch,
                            });
                        }
                    }
                    HostCommand::AnnounceAsset(offer) => {
                        if offer.is_valid()
                            && chunk_owners.len().saturating_add(offer.chunks.len())
                                <= MAX_TRACKED_CHUNKS
                        {
                            for &(h, _) in &offer.chunks {
                                chunk_owners.entry(h).or_insert(host_id);
                            }
                            if active_asset_offers.len() < 128
                                || active_asset_offers.contains_key(&offer.file_hash)
                            {
                                active_asset_offers.insert(offer.file_hash, (host_id, offer.clone()));
                            }
                            let msg = HostMsg::AssetAvailable {
                                owner: host_id,
                                offer,
                            };
                            for p in peers.values() {
                                p.send_bounded(msg.clone());
                            }
                        }
                    }
                    HostCommand::SendCasChunk { hash, raw_len, compressed, data } => {
                        let targets = chunk_requesters.remove(&hash);
                        let bulk = BulkStreamMsg::CasChunk {
                            hash,
                            raw_len,
                            compressed,
                            data,
                        };
                        match targets {
                            Some(set) => {
                                let conns: Vec<Connection> = set
                                    .into_iter()
                                    .filter_map(|pid| peers.get(&pid).map(|p| p.conn.clone()))
                                    .collect();
                                if !conns.is_empty() {
                                    tokio::spawn(async move {
                                        for conn in conns {
                                            let _ = send_bulk_uni(&conn, &bulk).await;
                                        }
                                    });
                                }
                            }
                            None => spawn_broadcast_bulk(&peers, None, bulk),
                        }
                    }
                    HostCommand::RequestChunk { hash } => {
                        if let Some(&owner) = chunk_owners.get(&hash)
                            && owner != host_id
                            && let Some(p) = peers.get(&owner)
                        {
                            if chunk_requesters.len() < MAX_TRACKED_CHUNKS {
                                chunk_requesters.entry(hash).or_default().insert(host_id);
                            }
                            p.send_bounded(HostMsg::ServeChunk { hash });
                        }
                    }
                    HostCommand::QuerySnapshot(reply) => {
                        let _ = reply.send(engine.snapshot());
                    }
                    HostCommand::Shutdown => {
                        if let Some(j) = &mut journal {
                            let _ = j.flush_if_dirty(true);
                        }
                        for p in peers.values() {
                            p.conn.close(0u32.into(), b"host shutdown");
                        }
                        endpoint.close().await;
                        break;
                    }
                }
            }
            Some(inbound) = peer_in_rx.recv() => {
                match inbound {
                    PeerInbound::Connected {
                        conn_id,
                        mut info,
                        conn,
                        tx,
                    } => {
                        let pid = info.id;
                        if !peers.contains_key(&pid) && peers.len() >= MAX_SESSION_PEERS {
                            let _ = tx.try_send(HostMsg::Reject {
                                reason: "session is full".into(),
                            });
                            conn.close(1u32.into(), b"session full");
                            continue;
                        }
                        // Disambiguate display name if another connected participant uses the same name,
                        // preventing authorship spoofing on project cards.
                        let name_taken = engine.peers().iter().any(|existing| {
                            existing.id != pid && existing.name.eq_ignore_ascii_case(&info.name)
                        });
                        if name_taken {
                            let base: String = info.name.chars().take(24).collect();
                            info.name = format!("{base} ({})", pid.short());
                        }
                        if let Some(prev_conn) = peers.remove(&pid) {
                            prev_conn.conn.close(0u32.into(), b"reconnected");
                        }
                        engine.add_peer(info.clone());
                        let snapshot = engine.snapshot();
                        let _ = tx.try_send(HostMsg::Welcome {
                            session_name: engine.session_name().to_string(),
                            assigned_peer: info.clone(),
                            snapshot,
                        });
                        for (&existing_id, existing) in &peers {
                            if existing_id != pid {
                                existing.send_bounded(HostMsg::PeerJoined(info.clone()));
                            }
                        }
                        if let Some(ckpt) = starter_checkpoint.clone() {
                            let peer_conn = conn.clone();
                            tokio::spawn(async move {
                                let _ = send_bulk_uni(&peer_conn, &ckpt).await;
                            });
                        }
                        for (owner, offer) in active_asset_offers.values() {
                            let _ = tx.try_send(HostMsg::AssetAvailable {
                                owner: *owner,
                                offer: offer.clone(),
                            });
                        }
                        peers.insert(
                            pid,
                            ConnectedPeer {
                                conn_id,
                                conn,
                                tx,
                                rate: PeerRateLimiter::new(std::time::Instant::now()),
                            },
                        );
                        info!(peer = %pid, name = %info.name, role = ?info.role, "peer joined session");
                        let _ = evt_tx.send(HostEvent::PeerJoined(info));
                    }
                    PeerInbound::StreamMsg { peer, msg } => {
                        handle_peer_stream_msg(
                            host_id,
                            peer,
                            msg,
                            &mut engine,
                            &mut peers,
                            &mut chunk_owners,
                            &mut active_asset_offers,
                            &mut chunk_requesters,
                            &mut journal,
                            &evt_tx,
                        );
                    }
                    PeerInbound::Datagram { peer, msg } => {
                        let now_inst = std::time::Instant::now();
                        if !peers
                            .get_mut(&peer)
                            .is_some_and(|p| p.rate.allow_datagram(now_inst))
                        {
                            continue;
                        }
                        match msg {
                            DatagramMsg::PreviewOp { seq, target, value, .. } => {
                                if value.is_valid() && engine.can_preview(peer, target, now_unix_ms()) {
                                    let fwd = DatagramMsg::PreviewOp {
                                        seq,
                                        actor: peer,
                                        target,
                                        value: value.clone(),
                                    };
                                    for (&pid, p) in &peers {
                                        if pid != peer {
                                            let _ = send_datagram_msg(&p.conn, &fwd);
                                        }
                                    }
                                    let _ = evt_tx.send(HostEvent::RemotePreview {
                                        actor: peer,
                                        op: LiveOp { target, value, gesture_end: false },
                                    });
                                }
                            }
                            DatagramMsg::Presence(mut pres) => {
                                if pres.active_pattern <= 1024
                                    && pres.selected_channel <= 1024
                                    && pres.selected_mixer <= 512
                                {
                                    pres.peer = peer;
                                    pres.editing_target = None;
                                    let fwd = DatagramMsg::Presence(pres.clone());
                                    for (&pid, p) in &peers {
                                        if pid != peer {
                                            let _ = send_datagram_msg(&p.conn, &fwd);
                                        }
                                    }
                                    let _ = evt_tx.send(HostEvent::RemotePresence(pres));
                                }
                            }
                            DatagramMsg::StateDigest { .. } => {}
                        }
                    }
                    PeerInbound::Bulk { peer, msg } => {
                        match msg {
                            BulkStreamMsg::CheckpointDelta {
                                checkpoint_rev,
                                author: _,
                                base_hash,
                                new_hash,
                                uncompressed_size,
                                summary,
                                required_plugins,
                                payload,
                                parent_hash,
                                mirror_rev,
                                is_fork: _,
                                bundled_samples,
                            } => {
                                let allowed = match engine.baton_holder() {
                                    Some(holder) => holder == peer,
                                    None => engine.peer(&peer).is_some_and(|p| p.role.can_edit()),
                                };
                                if !allowed {
                                    warn!(%peer, "rejected checkpoint delta from unauthorized peer");
                                    continue;
                                }
                                if uncompressed_size == 0
                                    || uncompressed_size > MAX_CHECKPOINT_BYTES
                                    || summary.len() > 256
                                    || required_plugins.len() > 512
                                    || required_plugins.iter().any(|p| p.len() > 128)
                                    || bundled_samples.len() > 256
                                {
                                    warn!(%peer, "rejected out-of-bounds checkpoint delta metadata");
                                    continue;
                                }
                                // Do NOT mutate `engine.head_checkpoint_hash` or broadcast to other peers
                                // until the host daemon reconstructs and BLAKE3-verifies the `.flp`
                                // and sends `HostCommand::ConfirmRemoteCheckpoint`.
                                // If `parent_hash` already diverges from the authoritative head (a
                                // simultaneous save that lost the race), drop it immediately here so
                                // neither the host nor any peer can ever swap onto the losing branch.
                                let is_fork = engine.is_checkpoint_fork(new_hash, parent_hash);
                                let clean_summary = sanitize_display_name(&summary, 128);
                                if is_fork {
                                    warn!(%peer, "rejected simultaneous diverged checkpoint delta");
                                    if let Some(p) = peers.get(&peer) {
                                        p.send_bounded(HostMsg::GenerationChanged {
                                            project_generation: engine.project_generation(),
                                            head_checkpoint_hash: engine.head_checkpoint_hash(),
                                            topology: engine.topology(),
                                        });
                                    }
                                    if engine.release_baton(peer) {
                                        let _ = evt_tx.send(HostEvent::BatonChanged(None));
                                        for p in peers.values() {
                                            p.send_bounded(HostMsg::BatonChanged { holder: None });
                                        }
                                    }
                                    let _ = evt_tx.send(HostEvent::CheckpointRejected {
                                        author: peer,
                                        rejected_hash: new_hash,
                                        summary: clean_summary,
                                        head_checkpoint_hash: engine.head_checkpoint_hash(),
                                        project_generation: engine.project_generation(),
                                    });
                                    continue;
                                }
                                let _ = evt_tx.send(HostEvent::CheckpointReceived {
                                    checkpoint_rev,
                                    author: peer,
                                    base_hash,
                                    parent_hash,
                                    mirror_rev,
                                    is_fork: false,
                                    new_hash,
                                    uncompressed_size,
                                    summary: clean_summary,
                                    required_plugins,
                                    bundled_samples,
                                    payload,
                                });
                            }
                            BulkStreamMsg::CasChunk {
                                hash,
                                raw_len,
                                compressed,
                                data,
                            } => {
                                // Enforce Editor role, verified chunk ownership, and strict CHUNK_MAX bounds.
                                if !engine.peer(&peer).is_some_and(|p| p.role.can_edit())
                                    || chunk_owners.get(&hash) != Some(&peer)
                                    || raw_len == 0
                                    || raw_len > MAX_ASSET_CHUNK_BYTES
                                    || data.is_empty()
                                    || data.len() > (MAX_ASSET_CHUNK_BYTES as usize) + 1024
                                {
                                    warn!(%peer, "dropped unauthorized or out-of-bounds CasChunk");
                                    continue;
                                }
                                let targets = chunk_requesters.remove(&hash).unwrap_or_default();
                                let want_host = targets.contains(&host_id);
                                let peer_conns: Vec<Connection> = targets
                                    .into_iter()
                                    .filter(|&pid| pid != peer && pid != host_id)
                                    .filter_map(|pid| peers.get(&pid).map(|p| p.conn.clone()))
                                    .collect();
                                if !peer_conns.is_empty() {
                                    let fwd = BulkStreamMsg::CasChunk {
                                        hash,
                                        raw_len,
                                        compressed,
                                        data: data.clone(),
                                    };
                                    tokio::spawn(async move {
                                        for conn in peer_conns {
                                            let _ = send_bulk_uni(&conn, &fwd).await;
                                        }
                                    });
                                }
                                if want_host {
                                    let _ = evt_tx.send(HostEvent::CasChunkReceived {
                                        hash,
                                        raw_len,
                                        compressed,
                                        data,
                                    });
                                }
                            }
                        }
                    }
                    PeerInbound::Disconnected { conn_id, peer } => {
                        if peers.get(&peer).is_some_and(|c| c.conn_id == conn_id) {
                            peers.remove(&peer);
                            let prev_baton = engine.baton_holder();
                            engine.remove_peer(peer);
                            chunk_owners.retain(|_, owner| *owner != peer);
                            for reqs in chunk_requesters.values_mut() {
                                reqs.remove(&peer);
                            }
                            chunk_requesters.retain(|_, reqs| !reqs.is_empty());
                            info!(%peer, "peer left session");
                            for p in peers.values() {
                                p.send_bounded(HostMsg::PeerLeft { peer });
                                if prev_baton == Some(peer) {
                                    p.send_bounded(HostMsg::BatonChanged { holder: None });
                                }
                            }
                            if prev_baton == Some(peer) {
                                let _ = evt_tx.send(HostEvent::BatonChanged(None));
                            }
                            let _ = evt_tx.send(HostEvent::PeerLeft(peer));
                        }
                    }
                }
            }
            _ = journal_tick.tick() => {
                engine.gc_leases(now_unix_ms());
                if let Some(j) = &mut journal
                    && let Err(err) = j.flush_if_dirty(true) {
                        warn!(%err, "failed to flush op journal");
                    }
            }
            _ = digest_tick.tick() => {
                if !peers.is_empty() {
                    let dg = DatagramMsg::StateDigest {
                        rev: engine.rev(),
                        root_hash: engine.root_hash(),
                    };
                    for p in peers.values() {
                        let _ = send_datagram_msg(&p.conn, &dg);
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_peer_stream_msg(
    host_id: PeerId,
    peer: PeerId,
    msg: ClientMsg,
    engine: &mut HostEngine,
    peers: &mut HashMap<PeerId, ConnectedPeer>,
    chunk_owners: &mut HashMap<[u8; 32], PeerId>,
    active_asset_offers: &mut HashMap<[u8; 32], (PeerId, AssetOffer)>,
    chunk_requesters: &mut HashMap<[u8; 32], HashSet<PeerId>>,
    journal: &mut Option<OpJournal>,
    evt_tx: &mpsc::UnboundedSender<HostEvent>,
) {
    let now_inst = std::time::Instant::now();
    match msg {
        ClientMsg::ProposeOps {
            client_seq,
            project_generation,
            ops,
        } => {
            if ops.len() > MAX_OPS_PER_BATCH {
                warn!(%peer, count = ops.len(), "dropped oversized ProposeOps batch");
                return;
            }
            if !peers
                .get_mut(&peer)
                .is_some_and(|p| p.rate.allow_ops(now_inst, ops.len()))
            {
                debug!(%peer, count = ops.len(), "rate-limited ProposeOps");
                return;
            }
            let now = now_unix_ms();
            let mut committed = Vec::new();
            for op in ops {
                let target = op.target;
                match engine.apply_op_in_generation(peer, project_generation, op, now) {
                    Ok(Some(stamped)) => committed.push(stamped),
                    Ok(None) => {}
                    Err(reason) => {
                        if let Some(p) = peers.get(&peer) {
                            let is_stale = matches!(
                                reason,
                                flmp_protocol::RejectReason::StaleGeneration { .. }
                            );
                            p.send_bounded(HostMsg::OpRejected {
                                client_seq,
                                target,
                                reason: reason.to_string(),
                                authoritative_value: if is_stale {
                                    None
                                } else {
                                    engine.mirror().get(&target).cloned()
                                },
                            });
                        }
                    }
                }
            }
            if !committed.is_empty() {
                let local_apply: Vec<LiveOp> = committed.iter().map(|s| s.op.clone()).collect();
                let _ = evt_tx.send(HostEvent::ApplyToLocalFl(local_apply));
                broadcast_commit(peers, journal, committed, engine.root_hash(), evt_tx);
            }
        }
        ClientMsg::RequestUndo => {
            if !peers
                .get_mut(&peer)
                .is_some_and(|p| p.rate.allow_control(now_inst))
            {
                return;
            }
            if let UndoResult::Applied(stamped) = engine.undo(peer, now_unix_ms()) {
                let _ = evt_tx.send(HostEvent::ApplyToLocalFl(vec![stamped.op.clone()]));
                broadcast_commit(peers, journal, vec![stamped], engine.root_hash(), evt_tx);
            }
        }
        ClientMsg::AcquireBaton => {
            if !peers
                .get_mut(&peer)
                .is_some_and(|p| p.rate.allow_control(now_inst))
            {
                return;
            }
            match engine.acquire_baton(peer) {
                Ok(holder) => {
                    let _ = evt_tx.send(HostEvent::BatonChanged(Some(holder)));
                    for p in peers.values() {
                        p.send_bounded(HostMsg::BatonChanged {
                            holder: Some(holder),
                        });
                    }
                }
                Err(reason) => {
                    debug!(%peer, %reason, "baton acquire denied");
                }
            }
        }
        ClientMsg::ReleaseBaton => {
            if !peers
                .get_mut(&peer)
                .is_some_and(|p| p.rate.allow_control(now_inst))
            {
                return;
            }
            if engine.release_baton(peer) {
                let _ = evt_tx.send(HostEvent::BatonChanged(None));
                for p in peers.values() {
                    p.send_bounded(HostMsg::BatonChanged { holder: None });
                }
            }
        }
        ClientMsg::ProposeNotes {
            project_generation,
            batch,
        } => {
            if !peers
                .get_mut(&peer)
                .is_some_and(|p| p.rate.allow_notes(now_inst))
            {
                debug!(%peer, "rate-limited ProposeNotes");
                return;
            }
            if let Ok(rev) =
                engine.commit_notes_in_generation(peer, project_generation, batch.clone())
            {
                if let Some(j) = journal {
                    j.push_notes(rev, peer, batch.clone());
                }
                for p in peers.values() {
                    p.send_bounded(HostMsg::NotesCommitted {
                        rev,
                        actor: peer,
                        batch: batch.clone(),
                    });
                }
                let _ = evt_tx.send(HostEvent::NotesCommitted {
                    rev,
                    actor: peer,
                    batch,
                });
            }
        }
        ClientMsg::StructureChanged { topology, summary } => {
            if !peers
                .get_mut(&peer)
                .is_some_and(|p| p.rate.allow_control(now_inst))
            {
                return;
            }
            if engine.peer(&peer).is_some_and(|p| p.role.can_edit()) {
                let clean = sanitize_display_name(&summary, 120);
                // Auto-claim soft structure baton if free so peers know immediately.
                if engine.baton_holder().is_none() && engine.acquire_baton(peer).is_ok() {
                    let _ = evt_tx.send(HostEvent::BatonChanged(Some(peer)));
                    for p in peers.values() {
                        p.send_bounded(HostMsg::BatonChanged { holder: Some(peer) });
                    }
                }
                let notice = StructureNotice {
                    peer,
                    topology,
                    summary: clean,
                };
                for (&pid, p) in peers.iter() {
                    if pid != peer {
                        p.send_bounded(HostMsg::StructureActivity(notice.clone()));
                    }
                }
                let _ = evt_tx.send(HostEvent::StructureActivity(notice));
            }
        }
        ClientMsg::UpdateTopology(topology) => {
            if !peers
                .get_mut(&peer)
                .is_some_and(|p| p.rate.allow_control(now_inst))
            {
                return;
            }
            if engine.peer(&peer).is_some_and(|p| p.role.can_edit()) && engine.topology().is_none()
            {
                engine.set_topology(topology);
            }
        }
        ClientMsg::AnnounceAsset(offer) => {
            if !peers
                .get_mut(&peer)
                .is_some_and(|p| p.rate.allow_announce(now_inst))
            {
                debug!(%peer, "rate-limited AnnounceAsset");
                return;
            }
            if engine.peer(&peer).is_some_and(|p| p.role.can_edit())
                && offer.is_valid()
                && chunk_owners.len().saturating_add(offer.chunks.len()) <= MAX_TRACKED_CHUNKS
            {
                for &(h, _) in &offer.chunks {
                    chunk_owners.entry(h).or_insert(peer);
                }
                if active_asset_offers.len() < 128
                    || active_asset_offers.contains_key(&offer.file_hash)
                {
                    active_asset_offers.insert(offer.file_hash, (peer, offer.clone()));
                }
                for (&pid, p) in peers.iter() {
                    if pid != peer {
                        p.send_bounded(HostMsg::AssetAvailable {
                            owner: peer,
                            offer: offer.clone(),
                        });
                    }
                }
                let _ = evt_tx.send(HostEvent::AssetAvailable { owner: peer, offer });
            }
        }
        ClientMsg::RequestChunk { hash } => {
            if !peers
                .get_mut(&peer)
                .is_some_and(|p| p.rate.allow_chunk_req(now_inst))
            {
                debug!(%peer, "rate-limited RequestChunk");
                return;
            }
            if let Some(&owner) = chunk_owners.get(&hash)
                && owner != peer
            {
                let already_inflight = chunk_requesters.contains_key(&hash);
                if chunk_requesters.len() < MAX_TRACKED_CHUNKS || already_inflight {
                    chunk_requesters.entry(hash).or_default().insert(peer);
                }
                if !already_inflight {
                    if owner == host_id {
                        let _ = evt_tx.send(HostEvent::ChunkRequested { hash });
                    } else if let Some(p) = peers.get(&owner) {
                        p.send_bounded(HostMsg::ServeChunk { hash });
                    }
                }
            }
        }
        ClientMsg::RequestSnapshot => {
            // Rate-limit snapshots per peer (2s cooldown) so a listen-only or misbehaving client
            // can never spam snapshots to exhaust host memory/CPU.
            if let Some(p) = peers.get_mut(&peer) {
                if p.rate.allow_snapshot(now_inst) {
                    p.send_bounded(HostMsg::Snapshot(engine.snapshot()));
                } else {
                    debug!(%peer, "rate-limited repeated RequestSnapshot");
                }
            }
        }
        ClientMsg::Ping { nonce } => {
            if let Some(p) = peers.get_mut(&peer)
                && p.rate.allow_control(now_inst)
            {
                p.send_bounded(HostMsg::Pong {
                    nonce,
                    server_time_ms: now_unix_ms(),
                });
            }
        }
        ClientMsg::Hello { .. } => {}
    }
}

fn broadcast_commit(
    peers: &HashMap<PeerId, ConnectedPeer>,
    journal: &mut Option<OpJournal>,
    ops: Vec<StampedOp>,
    root_hash: [u8; 32],
    evt_tx: &mpsc::UnboundedSender<HostEvent>,
) {
    let rev = ops.last().map(|o| o.rev).unwrap_or(0);
    let count = ops.len();
    if let Some(j) = journal {
        for op in &ops {
            j.push(op.clone());
        }
    }
    let msg = HostMsg::CommitOps { ops, root_hash };
    for p in peers.values() {
        p.send_bounded(msg.clone());
    }
    let _ = evt_tx.send(HostEvent::Committed {
        rev,
        count,
        root_hash,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peer_rate_limiter_enforces_snapshot_cooldown_and_op_burst_caps() {
        let t0 = std::time::Instant::now();
        let mut lim = PeerRateLimiter::new(t0);

        // Snapshot cooldown: first allowed, immediate repeat rejected, allowed after 2s.
        assert!(lim.allow_snapshot(t0));
        assert!(!lim.allow_snapshot(t0 + Duration::from_millis(500)));
        assert!(lim.allow_snapshot(t0 + SNAPSHOT_RATE_LIMIT));

        // ProposeOps: up to MAX_OP_BATCHES_PER_SEC batches / MAX_OPS_PER_SEC ops per second.
        for _ in 0..MAX_OP_BATCHES_PER_SEC {
            assert!(lim.allow_ops(t0, 4));
        }
        assert!(
            !lim.allow_ops(t0, 1),
            "61st batch in same second must be rate-limited"
        );
        // Window resets cleanly after 1 second.
        let t1 = t0 + Duration::from_secs(1);
        assert!(lim.allow_ops(t1, 16));

        // Control messages & datagrams also enforce per-second caps.
        for _ in 0..MAX_CONTROL_MSGS_PER_SEC {
            assert!(lim.allow_control(t1));
        }
        assert!(!lim.allow_control(t1));
        for _ in 0..MAX_DATAGRAMS_PER_SEC {
            assert!(lim.allow_datagram(t1));
        }
        assert!(!lim.allow_datagram(t1));
    }
}
