//! Deterministic state mirror with O(1) incremental BLAKE3 multiset hashing,
//! host-ordered edit log, short per-control leases, read-only enforcement, and per-user undo.

use crate::types::{LiveOp, NoteBatch, OpValue, PeerId, PeerInfo, SnapshotState, StampedOp, TargetId};
use std::collections::{BTreeMap, HashMap, VecDeque};

pub const DEFAULT_LEASE_MS: u64 = 500;
const MAX_HISTORY_OPS: usize = 10_000;
const MAX_UNDO_PER_PEER: usize = 256;
pub const MAX_MIRROR_ENTRIES: usize = 65_536;

/// Short-lived edit lease on a single control while a peer drags it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lease {
    pub holder: PeerId,
    pub expires_ms: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum RejectReason {
    UnknownPeer,
    ReadOnly,
    InvalidOp,
    LockedByPeer(PeerId),
}

impl std::fmt::Display for RejectReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RejectReason::UnknownPeer => write!(f, "unknown peer"),
            RejectReason::ReadOnly => write!(f, "read-only viewer cannot modify project"),
            RejectReason::InvalidOp => write!(f, "invalid or out-of-bounds parameter operation"),
            RejectReason::LockedByPeer(p) => write!(f, "control currently held by peer {p}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum UndoResult {
    Applied(StampedOp),
    NothingToUndo,
    BlockedByNewerEdit { target: TargetId, by: PeerId },
    Rejected(RejectReason),
}

#[derive(Debug, Clone)]
struct UndoEntry {
    target: TargetId,
    prev_value: Option<OpValue>,
    committed_rev: u64,
}

fn leaf_hash(target: TargetId, value: &OpValue) -> [u8; 32] {
    let mut buf = Vec::with_capacity(24);
    let (tag, a, b, c) = target.to_wire_tuple();
    buf.push(tag);
    buf.extend_from_slice(&a.to_le_bytes());
    buf.extend_from_slice(&b.to_le_bytes());
    buf.extend_from_slice(&c.to_le_bytes());
    value.write_canonical(&mut buf);
    *blake3::hash(&buf).as_bytes()
}

fn xor_into(dst: &mut [u8; 32], src: &[u8; 32]) {
    for (d, s) in dst.iter_mut().zip(src.iter()) {
        *d ^= *s;
    }
}

/// Deterministic mirror of all live-synced FL Studio state, kept by both host and every peer.
///
/// Uses an O(1) incremental XOR multiset hash (`root_hash`) so drift detection costs ~200 ns
/// per mutation regardless of project size.
#[derive(Debug, Clone, Default)]
pub struct StateMirror {
    rev: u64,
    values: BTreeMap<TargetId, OpValue>,
    leaves: HashMap<TargetId, [u8; 32]>,
    root_hash: [u8; 32],
    last_actor: HashMap<TargetId, (PeerId, u64)>,
}

impl StateMirror {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn rev(&self) -> u64 {
        self.rev
    }

    pub fn root_hash(&self) -> [u8; 32] {
        self.root_hash
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    pub fn get(&self, target: &TargetId) -> Option<&OpValue> {
        self.values.get(target)
    }

    pub fn entries(&self) -> Vec<(TargetId, OpValue)> {
        self.values.iter().map(|(&k, v)| (k, v.clone())).collect()
    }

    /// Apply a canonical `(target, value)` update, returning the previous value (if any)
    /// and updating `root_hash` in O(1).
    pub fn set(&mut self, target: TargetId, value: OpValue) -> Option<OpValue> {
        if let Some(old_leaf) = self.leaves.remove(&target) {
            xor_into(&mut self.root_hash, &old_leaf);
        }
        let new_leaf = leaf_hash(target, &value);
        xor_into(&mut self.root_hash, &new_leaf);
        self.leaves.insert(target, new_leaf);
        self.values.insert(target, value)
    }

    /// Apply an authoritative stamped op from the host.
    pub fn apply_stamped(&mut self, stamped: &StampedOp) -> Option<OpValue> {
        if stamped.rev > self.rev {
            self.rev = stamped.rev;
        }
        self.last_actor
            .insert(stamped.op.target, (stamped.actor, stamped.rev));
        self.set(stamped.op.target, stamped.op.value.clone())
    }

    /// Replace the entire mirror from a host snapshot, filtering any invalid or out-of-bounds entries.
    pub fn load_snapshot(&mut self, snapshot: &SnapshotState) {
        self.values.clear();
        self.leaves.clear();
        self.last_actor.clear();
        self.root_hash = [0u8; 32];
        self.rev = snapshot.rev;
        for (target, value) in snapshot.entries.iter().take(MAX_MIRROR_ENTRIES) {
            if target.is_in_bounds() && value.is_valid() {
                self.set(*target, value.clone());
            }
        }
    }
}

/// Authoritative session state machine owned by the session Host (and recreatable by any Editor
/// from their local [`StateMirror`] during manual re-host!).
#[derive(Debug, Clone)]
pub struct HostEngine {
    session_name: String,
    mirror: StateMirror,
    peers: HashMap<PeerId, PeerInfo>,
    leases: HashMap<TargetId, Lease>,
    lease_ttl_ms: u64,
    baton_holder: Option<PeerId>,
    history: VecDeque<StampedOp>,
    undo_stacks: HashMap<PeerId, Vec<UndoEntry>>,
    active_gestures: HashMap<(PeerId, TargetId), Option<OpValue>>,
    notes: BTreeMap<(u16, u16), NoteBatch>,
    head_checkpoint_hash: Option<[u8; 32]>,
    project_generation: u64,
}

impl HostEngine {
    pub fn new(session_name: impl Into<String>, host_info: PeerInfo) -> Self {
        let mut peers = HashMap::new();
        peers.insert(host_info.id, host_info);
        Self {
            session_name: session_name.into(),
            mirror: StateMirror::new(),
            peers,
            leases: HashMap::new(),
            lease_ttl_ms: DEFAULT_LEASE_MS,
            baton_holder: None,
            history: VecDeque::with_capacity(256),
            undo_stacks: HashMap::new(),
            active_gestures: HashMap::new(),
            notes: BTreeMap::new(),
            head_checkpoint_hash: None,
            project_generation: 0,
        }
    }

    /// Promote a peer's synced [`StateMirror`] into a new authoritative host (manual re-host).
    pub fn rehost_from_mirror(
        session_name: impl Into<String>,
        new_host: PeerInfo,
        mirror: StateMirror,
    ) -> Self {
        let mut engine = Self::new(session_name, new_host);
        engine.mirror = mirror;
        engine
    }

    pub fn session_name(&self) -> &str {
        &self.session_name
    }

    pub fn mirror(&self) -> &StateMirror {
        &self.mirror
    }

    pub fn rev(&self) -> u64 {
        self.mirror.rev()
    }

    pub fn root_hash(&self) -> [u8; 32] {
        self.mirror.root_hash()
    }

    pub fn baton_holder(&self) -> Option<PeerId> {
        self.baton_holder
    }

    pub fn peers(&self) -> Vec<PeerInfo> {
        self.peers.values().cloned().collect()
    }

    pub fn peer(&self, id: &PeerId) -> Option<&PeerInfo> {
        self.peers.get(id)
    }

    pub fn add_peer(&mut self, info: PeerInfo) {
        self.peers.insert(info.id, info);
    }

    pub fn remove_peer(&mut self, id: PeerId) -> bool {
        self.leases.retain(|_, l| l.holder != id);
        if self.baton_holder == Some(id) {
            self.baton_holder = None;
        }
        self.undo_stacks.remove(&id);
        self.active_gestures.retain(|(p, _), _| *p != id);
        self.peers.remove(&id).is_some()
    }

    /// Seed initial project state read from the Host's FL Studio on startup (does not push undo).
    pub fn seed_host_state(
        &mut self,
        host_id: PeerId,
        ops: Vec<LiveOp>,
        now_ms: u64,
    ) -> Vec<StampedOp> {
        let mut out = Vec::with_capacity(ops.len());
        for op in ops {
            if !op.is_valid()
                || (self.mirror.len() >= MAX_MIRROR_ENTRIES
                    && self.mirror.get(&op.target).is_none())
            {
                continue;
            }
            if self
                .mirror
                .get(&op.target)
                .is_some_and(|cur| cur.approx_eq(&op.value))
            {
                continue;
            }
            let rev = self.mirror.rev + 1;
            let stamped = StampedOp {
                rev,
                actor: host_id,
                op,
                timestamp_ms: now_ms,
                is_undo: false,
            };
            self.mirror.apply_stamped(&stamped);
            out.push(stamped);
        }
        out
    }

    /// Validate and apply a live operation from `actor` at monotonic time `now_ms`.
    pub fn apply_op(
        &mut self,
        actor: PeerId,
        op: LiveOp,
        now_ms: u64,
    ) -> Result<Option<StampedOp>, RejectReason> {
        let Some(peer) = self.peers.get(&actor) else {
            return Err(RejectReason::UnknownPeer);
        };
        if !peer.role.can_edit() {
            return Err(RejectReason::ReadOnly);
        }
        if !op.is_valid()
            || (self.mirror.len() >= MAX_MIRROR_ENTRIES && self.mirror.get(&op.target).is_none())
        {
            return Err(RejectReason::InvalidOp);
        }

        // Check short control lease.
        if let Some(lease) = self.leases.get(&op.target)
            && lease.holder != actor
            && now_ms < lease.expires_ms
        {
            return Err(RejectReason::LockedByPeer(lease.holder));
        }

        // Capture the true pre-drag baseline on the first intermediate sample of a gesture.
        let gesture_baseline = if op.gesture_end {
            self.leases.remove(&op.target);
            self.active_gestures.remove(&(actor, op.target))
        } else {
            self.leases.insert(
                op.target,
                Lease {
                    holder: actor,
                    expires_ms: now_ms.saturating_add(self.lease_ttl_ms),
                },
            );
            self.active_gestures
                .entry((actor, op.target))
                .or_insert_with(|| self.mirror.get(&op.target).cloned());
            None
        };

        // Skip redundant identical values, but still commit the gesture's undo entry when a drag
        // settles on the same value as its last intermediate tick.
        if self
            .mirror
            .get(&op.target)
            .is_some_and(|cur| cur.approx_eq(&op.value))
        {
            if let Some(baseline) = gesture_baseline {
                let changed_from_start = baseline
                    .as_ref()
                    .is_none_or(|b| !b.approx_eq(&op.value));
                if changed_from_start {
                    let stack = self.undo_stacks.entry(actor).or_default();
                    if stack.len() >= MAX_UNDO_PER_PEER {
                        stack.remove(0);
                    }
                    stack.push(UndoEntry {
                        target: op.target,
                        prev_value: baseline,
                        committed_rev: self.mirror.rev,
                    });
                }
            }
            return Ok(None);
        }

        let rev = self.mirror.rev + 1;
        let stamped = StampedOp {
            rev,
            actor,
            op: op.clone(),
            timestamp_ms: now_ms,
            is_undo: false,
        };
        let prev = self.mirror.apply_stamped(&stamped);

        // Record per-user compensating undo on discrete edits or settled gestures.
        if op.gesture_end {
            let undo_prev = gesture_baseline.unwrap_or(prev);
            let changed_from_start = undo_prev
                .as_ref()
                .is_none_or(|b| !b.approx_eq(&op.value));
            if changed_from_start {
                let stack = self.undo_stacks.entry(actor).or_default();
                if stack.len() >= MAX_UNDO_PER_PEER {
                    stack.remove(0);
                }
                stack.push(UndoEntry {
                    target: op.target,
                    prev_value: undo_prev,
                    committed_rev: rev,
                });
            }
        }

        if self.history.len() >= MAX_HISTORY_OPS {
            self.history.pop_front();
        }
        self.history.push_back(stamped.clone());
        Ok(Some(stamped))
    }

    /// Validate whether an unreliable datagram preview from `actor` may be relayed to peers.
    pub fn can_preview(&mut self, actor: PeerId, target: TargetId, now_ms: u64) -> bool {
        let Some(peer) = self.peers.get(&actor) else {
            return false;
        };
        if !peer.role.can_edit() || !target.is_in_bounds() {
            return false;
        }
        if let Some(lease) = self.leases.get(&target)
            && lease.holder != actor
            && now_ms < lease.expires_ms
        {
            return false;
        }
        self.leases.insert(
            target,
            Lease {
                holder: actor,
                expires_ms: now_ms.saturating_add(self.lease_ttl_ms),
            },
        );
        true
    }

    /// Compensating per-user undo: reverts `actor`'s most recent committed gesture unless another
    /// peer has modified that target more recently.
    pub fn undo(&mut self, actor: PeerId, now_ms: u64) -> UndoResult {
        let Some(peer) = self.peers.get(&actor) else {
            return UndoResult::Rejected(RejectReason::UnknownPeer);
        };
        if !peer.role.can_edit() {
            return UndoResult::Rejected(RejectReason::ReadOnly);
        }
        let Some(stack) = self.undo_stacks.get_mut(&actor) else {
            return UndoResult::NothingToUndo;
        };
        let Some(entry) = stack.pop() else {
            return UndoResult::NothingToUndo;
        };
        if let Some(&(last_peer, last_rev)) = self.mirror.last_actor.get(&entry.target)
            && last_peer != actor
            && last_rev > entry.committed_rev
        {
            return UndoResult::BlockedByNewerEdit {
                target: entry.target,
                by: last_peer,
            };
        }
        let Some(prev_value) = entry.prev_value else {
            return UndoResult::NothingToUndo;
        };

        let rev = self.mirror.rev + 1;
        let stamped = StampedOp {
            rev,
            actor,
            op: LiveOp {
                target: entry.target,
                value: prev_value,
                gesture_end: true,
            },
            timestamp_ms: now_ms,
            is_undo: true,
        };
        self.mirror.apply_stamped(&stamped);
        if self.history.len() >= MAX_HISTORY_OPS {
            self.history.pop_front();
        }
        self.history.push_back(stamped.clone());
        UndoResult::Applied(stamped)
    }

    /// Acquire the single-writer structural checkpoint baton.
    pub fn acquire_baton(&mut self, actor: PeerId) -> Result<PeerId, RejectReason> {
        let Some(peer) = self.peers.get(&actor) else {
            return Err(RejectReason::UnknownPeer);
        };
        if !peer.role.can_edit() {
            return Err(RejectReason::ReadOnly);
        }
        if let Some(holder) = self.baton_holder
            && holder != actor
        {
            return Err(RejectReason::LockedByPeer(holder));
        }
        self.baton_holder = Some(actor);
        Ok(actor)
    }

    pub fn release_baton(&mut self, actor: PeerId) -> bool {
        if self.baton_holder == Some(actor) {
            self.baton_holder = None;
            true
        } else {
            false
        }
    }

    pub fn head_checkpoint_hash(&self) -> Option<[u8; 32]> {
        self.head_checkpoint_hash
    }

    pub fn project_generation(&self) -> u64 {
        self.project_generation
    }

    /// Record a new checkpoint submission against the authoritative session head.
    /// Returns `true` if `parent_hash` diverged from the existing head (a structural fork).
    pub fn record_checkpoint(
        &mut self,
        new_hash: [u8; 32],
        parent_hash: Option<[u8; 32]>,
        promote_head: bool,
    ) -> bool {
        let is_fork = match self.head_checkpoint_hash {
            Some(head) if head != new_hash => parent_hash != Some(head),
            _ => false,
        };
        if promote_head || (!is_fork && self.head_checkpoint_hash != Some(new_hash)) {
            self.head_checkpoint_hash = Some(new_hash);
            self.project_generation = self.project_generation.saturating_add(1);
        }
        is_fork
    }

    /// Commit a Piano Roll note batch into authoritative host state with monotonic revision ordering.
    pub fn commit_notes(&mut self, actor: PeerId, mut batch: NoteBatch) -> Result<u64, RejectReason> {
        let Some(peer) = self.peers.get(&actor) else {
            return Err(RejectReason::UnknownPeer);
        };
        if !peer.role.can_edit() {
            return Err(RejectReason::ReadOnly);
        }
        if !batch.is_valid() {
            return Err(RejectReason::InvalidOp);
        }
        for n in &mut batch.notes {
            n.selected = false;
        }
        self.mirror.rev += 1;
        let rev = self.mirror.rev;
        self.notes.insert((batch.pattern, batch.channel), batch);
        Ok(rev)
    }

    pub fn snapshot(&self) -> SnapshotState {
        SnapshotState {
            rev: self.mirror.rev(),
            root_hash: self.mirror.root_hash(),
            baton_holder: self.baton_holder,
            entries: self.mirror.entries(),
            peers: self.peers(),
            notes: self.notes.values().cloned().collect(),
            head_checkpoint_hash: self.head_checkpoint_hash,
            project_generation: self.project_generation,
        }
    }

    /// Prune expired leases to keep map tiny.
    pub fn gc_leases(&mut self, now_ms: u64) {
        self.leases.retain(|_, l| now_ms < l.expires_ms);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Role;

    fn peer(id: u8, name: &str, role: Role) -> PeerInfo {
        PeerInfo {
            id: PeerId([id; 32]),
            name: name.into(),
            color: [id, 128, 255],
            role,
        }
    }

    #[test]
    fn host_orders_ops_enforces_leases_and_readonly() {
        let host = peer(1, "Host", Role::Host);
        let editor = peer(2, "Editor", Role::Editor);
        let viewer = peer(3, "Viewer", Role::ReadOnly);

        let mut engine = HostEngine::new("Beat 1", host.clone());
        engine.add_peer(editor.clone());
        engine.add_peer(viewer.clone());

        // Read-only peer is rejected.
        let res = engine.apply_op(
            viewer.id,
            LiveOp {
                target: TargetId::Tempo,
                value: OpValue::I32(130_000),
                gesture_end: true,
            },
            100,
        );
        assert_eq!(res, Err(RejectReason::ReadOnly));

        // Host begins dragging Mixer 1 volume -> acquires 500ms lease.
        let s1 = engine
            .apply_op(
                host.id,
                LiveOp {
                    target: TargetId::MixerVolume { track: 1 },
                    value: OpValue::F32(0.5),
                    gesture_end: false,
                },
                1000,
            )
            .unwrap()
            .unwrap();
        assert_eq!(s1.rev, 1);

        // Editor tries to move Mixer 1 volume 100ms later -> blocked by lease.
        let conflict = engine.apply_op(
            editor.id,
            LiveOp {
                target: TargetId::MixerVolume { track: 1 },
                value: OpValue::F32(0.9),
                gesture_end: false,
            },
            1100,
        );
        assert_eq!(conflict, Err(RejectReason::LockedByPeer(host.id)));

        // Editor CAN simultaneously edit Mixer 2 volume.
        let s2 = engine
            .apply_op(
                editor.id,
                LiveOp {
                    target: TargetId::MixerVolume { track: 2 },
                    value: OpValue::F32(0.7),
                    gesture_end: true,
                },
                1100,
            )
            .unwrap()
            .unwrap();
        assert_eq!(s2.rev, 2);

        // Host finishes drag -> lease released immediately.
        let s3 = engine
            .apply_op(
                host.id,
                LiveOp {
                    target: TargetId::MixerVolume { track: 1 },
                    value: OpValue::F32(0.6),
                    gesture_end: true,
                },
                1200,
            )
            .unwrap()
            .unwrap();
        assert_eq!(s3.rev, 3);

        // Now Editor can edit Mixer 1 volume immediately.
        let s4 = engine
            .apply_op(
                editor.id,
                LiveOp {
                    target: TargetId::MixerVolume { track: 1 },
                    value: OpValue::F32(0.85),
                    gesture_end: true,
                },
                1250,
            )
            .unwrap()
            .unwrap();
        assert_eq!(s4.rev, 4);

        // Mirror hash matches fresh snapshot load (order-independent multiset hash).
        let mut fresh = StateMirror::new();
        fresh.load_snapshot(&engine.snapshot());
        assert_eq!(fresh.root_hash(), engine.root_hash());
        assert_eq!(fresh.rev(), 4);
    }

    #[test]
    fn per_user_undo_respects_newer_peer_edits() {
        let host = peer(1, "Host", Role::Host);
        let editor = peer(2, "Editor", Role::Editor);
        let mut engine = HostEngine::new("UndoTest", host.clone());
        engine.add_peer(editor.clone());

        engine
            .apply_op(
                host.id,
                LiveOp {
                    target: TargetId::ChannelVolume { channel: 0 },
                    value: OpValue::F32(0.5),
                    gesture_end: true,
                },
                10,
            )
            .unwrap();
        engine
            .apply_op(
                host.id,
                LiveOp {
                    target: TargetId::ChannelVolume { channel: 0 },
                    value: OpValue::F32(0.8),
                    gesture_end: true,
                },
                20,
            )
            .unwrap();

        // Host undoes -> reverts 0.8 back to 0.5.
        let UndoResult::Applied(u) = engine.undo(host.id, 30) else {
            panic!("expected undo applied");
        };
        assert_eq!(u.op.value, OpValue::F32(0.5));

        // Now host edits 0.5 -> 0.9, then editor edits 0.9 -> 0.3; host undo must NOT clobber editor!
        engine
            .apply_op(
                host.id,
                LiveOp {
                    target: TargetId::ChannelVolume { channel: 0 },
                    value: OpValue::F32(0.9),
                    gesture_end: true,
                },
                40,
            )
            .unwrap();
        engine
            .apply_op(
                editor.id,
                LiveOp {
                    target: TargetId::ChannelVolume { channel: 0 },
                    value: OpValue::F32(0.3),
                    gesture_end: true,
                },
                50,
            )
            .unwrap();
        assert_eq!(
            engine.undo(host.id, 60),
            UndoResult::BlockedByNewerEdit {
                target: TargetId::ChannelVolume { channel: 0 },
                by: editor.id,
            }
        );
    }

    #[test]
    fn continuous_drag_undo_restores_pre_drag_baseline_and_marks_is_undo() {
        let host = peer(1, "Host", Role::Host);
        let editor = peer(2, "Editor", Role::Editor);
        let mut engine = HostEngine::new("DragUndo", host.clone());
        engine.add_peer(editor.clone());

        let target = TargetId::MixerVolume { track: 1 };
        engine.seed_host_state(
            host.id,
            vec![LiveOp {
                target,
                value: OpValue::F32(0.8),
                gesture_end: true,
            }],
            10,
        );

        // Editor drags 0.8 -> 0.6 -> 0.4 -> settles on 0.4 (identical to last intermediate).
        engine
            .apply_op(
                editor.id,
                LiveOp {
                    target,
                    value: OpValue::F32(0.6),
                    gesture_end: false,
                },
                20,
            )
            .unwrap();
        engine
            .apply_op(
                editor.id,
                LiveOp {
                    target,
                    value: OpValue::F32(0.4),
                    gesture_end: false,
                },
                30,
            )
            .unwrap();
        let settled = engine
            .apply_op(
                editor.id,
                LiveOp {
                    target,
                    value: OpValue::F32(0.4),
                    gesture_end: true,
                },
                40,
            )
            .unwrap();
        assert!(settled.is_none());

        // Undo MUST restore the true pre-drag 0.8 (not 0.4 or NothingToUndo) with is_undo=true.
        let UndoResult::Applied(u) = engine.undo(editor.id, 50) else {
            panic!("expected drag undo applied");
        };
        assert!(u.is_undo);
        assert_eq!(u.op.value, OpValue::F32(0.8));
    }

    #[test]
    fn notes_commit_monotonically_into_snapshot_and_forks_are_detected() {
        let host = peer(1, "Host", Role::Host);
        let editor = peer(2, "Editor", Role::Editor);
        let mut engine = HostEngine::new("HeadTest", host.clone());
        engine.add_peer(editor.clone());

        let batch = NoteBatch {
            pattern: 1,
            channel: 0,
            ppq: 96,
            notes: vec![crate::NoteItem {
                number: 60,
                time: 0,
                length: 96,
                group: 0,
                pan: 0.0,
                velocity: 0.8,
                release: 0.0,
                color: 0,
                fcut: 0.0,
                fres: 0.0,
                pitchofs: 0.0,
                slide: false,
                porta: false,
                muted: false,
                selected: true,
                repeats: 0,
            }],
        };
        let r1 = engine.commit_notes(host.id, batch.clone()).unwrap();
        let r2 = engine.commit_notes(editor.id, batch).unwrap();
        assert!(r2 > r1);
        let snap = engine.snapshot();
        assert_eq!(snap.notes.len(), 1);
        assert!(!snap.notes[0].notes[0].selected);

        // Checkpoint lineage & fork detection.
        let h1 = [1u8; 32];
        let h2 = [2u8; 32];
        let h3 = [3u8; 32];
        assert!(!engine.record_checkpoint(h1, None, true));
        assert!(!engine.record_checkpoint(h2, Some(h1), false));
        assert!(engine.record_checkpoint(h3, Some(h1), false)); // parent is stale h1 != head h2 -> FORK!
        assert_eq!(engine.head_checkpoint_hash(), Some(h2));
    }
}
