//! Unified async session runtime shared between the `egui` desktop UI and CLI.
//!
//! Wires together:
//! - Live FL Studio MIDI SysEx bridge (`flmp-midi`)
//! - P2P QUIC session host / client (`flmp-net`)
//! - FastCDC + BLAKE3 CAS & zstd `.flp` checkpoint quarantine (`flmp-assets`)
//! - Tier-2 Piano Roll note sync with pending-pattern safety guard

use crate::prefs::{CachedSession, SessionOnlineState, UserPrefs, ensure_private_dir, now_unix_s};
use crate::project_removal::{ProjectRemoval, TRASH_NAME};
use crate::updater::{
    PullOutcome, RollbackMeta, UpdateState, check_for_updates, current_local_short_sha,
    load_rollback_info, rollback_to_previous_version, run_auto_update, trigger_relaunch,
};
use flmp_assets::{
    AssetManifest, CasStore, CheckpointDelta, CheckpointStore, ChunkRef, FlpInspection,
    PreflightReport, QuarantinedCheckpoint, diff_flp_inspections, hex_short, inspect_flp_file,
    is_saved_with_newer_fl, preflight_check_with_extra_dir, resolve_local_sample_paths,
    scan_installed_plugins,
};
use flmp_midi::bridge::{BridgeEvent, BridgeHandle, spawn_live_midi_bridge, spawn_mock_bridge};
use flmp_midi::loopback::{ensure_loopback, loopback_status};
use flmp_midi::notes::run_note_sync_with_sender;
use flmp_midi::setup::{
    are_scripts_installed, are_scripts_up_to_date, default_fl_settings_dir,
    default_fl_user_data_dir, detect_fl_studio_path, detect_installed_fl_version,
    find_fl_starter_template, fl_display_name, focus_fl_studio, install_and_provision,
    is_fl_studio_running, is_mouse_button_down, launch_fl_studio, move_to_trash,
    normalize_fl_install_path, piano_roll_scripts_dir, request_fl_studio_quit,
    reveal_in_file_manager, validate_midi_port_name,
};
use flmp_net::{
    ClientCommand, ClientConfig, ClientEvent, HostCommand, HostConfig, HostEvent, InviteTicket,
    NetMode, SessionClient, SessionHost, probe_tickets_online,
};
use flmp_protocol::{
    AssetOffer, BundledSampleRef, LiveOp, NoteBatch, NoteItem, OpJournal, OpValue, PeerId,
    PeerInfo, PresenceState, Role, TargetId, TopologySummary, is_fl_version_supported,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::mpsc;

mod actions;
mod events;
mod helpers;
mod runtime;

use helpers::*;
use runtime::run_controller_loop;

const MAX_LOG_LINES: usize = 80;
const MAX_QUARANTINED_CARDS: usize = 8;
const MAX_TRACKED_ASSETS: usize = 64;
const MAX_PENDING_NOTE_PATTERNS: usize = 256;

const MAX_RECONNECT_ATTEMPTS: u8 = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionMode {
    Idle,
    Hosting { session_name: String },
    Joined { session_name: String },
    Reconnecting { session_name: String, attempt: u8 },
}

/// Explicit project synchronization lifecycle replacing loose boolean flags so illegal
/// states (e.g. applying old-generation channel ops during a `.flp` reload) cannot occur.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum SyncPhase {
    #[default]
    Live,
    AwaitingProjectLoad,
    LoadingCheckpoint {
        expected_generation: u64,
        expected_hash: [u8; 32],
    },
    OutOfStep {
        reason: String,
        /// The only difference from the session is a local change that left every channel
        /// on its row, so a collaborator's notes still land on the channel they were written for.
        session_rows_intact: bool,
    },
}

impl SyncPhase {
    pub fn is_live(&self) -> bool {
        matches!(self, SyncPhase::Live)
    }

    /// True if a collaborator's notes can go into FL Studio now. Otherwise they queue.
    pub fn applies_notes(&self) -> bool {
        matches!(
            self,
            SyncPhase::Live
                | SyncPhase::OutOfStep {
                    session_rows_intact: true,
                    ..
                }
        )
    }

    /// The phase a local structural change leads to. Notes keep applying only if they did
    /// before and the change moved no channel to another row.
    pub fn after_local_change(&self, reason: String, rows_kept: bool) -> SyncPhase {
        SyncPhase::OutOfStep {
            reason,
            session_rows_intact: rows_kept && self.applies_notes(),
        }
    }

    /// True if a local structural change may be saved and shared automatically in this phase.
    /// `OutOfStep` must stay allowed: a local structural change is what enters it.
    pub fn allows_auto_sync(&self) -> bool {
        !matches!(
            self,
            SyncPhase::AwaitingProjectLoad | SyncPhase::LoadingCheckpoint { .. }
        )
    }

    /// True if live ops on `target` may safely flow in this phase.
    /// When `OutOfStep`, structural-index targets (Channel Rack, Steps, Plugin Params, Mixer FX)
    /// are fenced so mismatched rows (e.g. Zenology vs FL Keys on Row #2) can never overwrite each other!
    pub fn allows_live_target(&self, target: TargetId) -> bool {
        match self {
            SyncPhase::Live => true,
            SyncPhase::AwaitingProjectLoad | SyncPhase::LoadingCheckpoint { .. } => false,
            SyncPhase::OutOfStep { .. } => matches!(
                target,
                TargetId::Tempo
                    | TargetId::MainVolume
                    | TargetId::MainShuffle
                    | TargetId::MainPitch
                    | TargetId::MixerVolume { .. }
                    | TargetId::MixerPan { .. }
                    | TargetId::MixerStereoSep { .. }
                    | TargetId::MixerMute { .. }
                    | TargetId::MixerSolo { .. }
            ),
        }
    }
}

#[derive(Clone)]
struct ReconnectTarget {
    ticket: String,
    user_name: String,
    color: [u8; 3],
    net_mode: NetMode,
    mock_fl: bool,
    session_name: String,
}

#[derive(Debug, Clone)]
pub struct PeerUiEntry {
    pub info: PeerInfo,
    pub presence: Option<PresenceState>,
}

#[derive(Debug, Clone)]
pub struct CheckpointHistoryEntry {
    pub rev: u64,
    pub author_name: String,
    pub summary: String,
    pub is_fork: bool,
    pub diff_summary: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PendingCheckpointUi {
    pub author_id: PeerId,
    pub author_name: String,
    pub quarantined: QuarantinedCheckpoint,
    pub preflight: PreflightReport,
    pub plugins: Vec<String>,
    pub inspection_ok: bool,
    pub is_fork: bool,
    pub diff_summary: Option<String>,
    pub bundled_samples: Vec<BundledSampleRef>,
    pub samples_ready: usize,
}

impl PendingCheckpointUi {
    pub fn all_bundled_samples_ready(&self) -> bool {
        self.samples_ready >= self.bundled_samples.len()
    }
}

struct JoinWorkerOutcome {
    gen_id: u64,
    parsed: InviteTicket,
    clean_ticket: String,
    journal_path: PathBuf,
    result: Result<SessionClient, flmp_net::NetError>,
}

enum NoteWorkerOutcome {
    ReadLocal {
        session_gen: u64,
        pattern: u16,
        channel: u16,
        manual: bool,
        result: Result<Option<NoteBatch>, String>,
    },
    AppliedPending {
        session_gen: u64,
        manual: bool,
        applied: Vec<((u16, u16), Vec<NoteItem>)>,
        poisoned: Vec<(u16, u16)>,
    },
}

#[derive(Debug, Clone)]
pub struct AssetUiEntry {
    pub file_name: String,
    pub file_hash: [u8; 32],
    pub chunks_ready: usize,
    pub chunks_total: usize,
    pub materialized_path: Option<PathBuf>,
}

/// Whether FL Studio has to be restarted to pick up a bridge installed while it was open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FlRestart {
    #[default]
    NotNeeded,
    Needed,
    /// Asked to quit; waiting for it to exit before starting it again.
    Restarting,
    /// The wait ran out with FL Studio still open, for example on its save dialog.
    StillOpen,
}

/// Read-only snapshot rendered by `egui` with zero background polling cost.
#[derive(Debug, Clone)]
pub struct SessionView {
    pub mode: SessionMode,
    pub transport_available: bool,
    pub loopback_ready: bool,
    pub fl_running: bool,
    pub fl_connected: bool,
    pub fl_restart: FlRestart,
    /// FL Studio last reported recording a take: record is armed and the transport runs or
    /// counts in. Only meaningful while `fl_connected`.
    pub fl_recording: bool,
    pub fl_version: Option<String>,
    pub fl_channels: u16,
    pub fl_mixer_tracks: u16,
    pub my_peer_id: Option<PeerId>,
    pub my_role: Option<Role>,
    pub editor_ticket: Option<String>,
    pub readonly_ticket: Option<String>,
    pub peers: Vec<PeerUiEntry>,
    pub baton_holder: Option<PeerId>,
    pub rev: u64,
    pub root_hash_short: String,
    pub current_pattern: u16,
    pub current_channel: u16,
    pub pending_notes: BTreeMap<(u16, u16), NoteBatch>,
    pub quarantined_checkpoints: Vec<PendingCheckpointUi>,
    pub assets: Vec<AssetUiEntry>,
    pub last_journal_path: Option<PathBuf>,
    pub prefs: UserPrefs,
    pub active_project_path: Option<PathBuf>,
    pub active_session_id: Option<String>,
    pub awaiting_project_load: bool,
    pub sync_phase: SyncPhase,
    pub local_structure_dirty: Option<String>,
    pub peer_structure_activity: Option<(String, String)>,
    pub active_missing_plugins: Vec<String>,
    pub share_solo: bool,
    pub auto_sync_enabled: bool,
    pub auto_load_updates: bool,
    pub channel_names: HashMap<u16, String>,
    pub mixer_names: HashMap<u16, String>,
    pub pattern_names: HashMap<u16, String>,
    pub checkpoint_history: Vec<CheckpointHistoryEntry>,
    pub session_online: HashMap<String, SessionOnlineState>,
    pub probing_sessions: bool,
    pub update_state: UpdateState,
    pub rollback_info: Option<RollbackMeta>,
    pub local_short_sha: Option<String>,
    pub status_banner: Option<String>,
    pub error_banner: Option<String>,
    pub logs: VecDeque<String>,
}

impl Default for SessionView {
    fn default() -> Self {
        Self {
            mode: SessionMode::Idle,
            transport_available: false,
            loopback_ready: false,
            fl_running: false,
            fl_connected: false,
            fl_restart: FlRestart::NotNeeded,
            fl_recording: false,
            fl_version: None,
            fl_channels: 0,
            fl_mixer_tracks: 0,
            my_peer_id: None,
            my_role: None,
            editor_ticket: None,
            readonly_ticket: None,
            peers: Vec::new(),
            baton_holder: None,
            rev: 0,
            root_hash_short: "000000000000".into(),
            current_pattern: 1,
            current_channel: 0,
            pending_notes: BTreeMap::new(),
            quarantined_checkpoints: Vec::new(),
            assets: Vec::new(),
            last_journal_path: None,
            prefs: UserPrefs::default(),
            active_project_path: None,
            active_session_id: None,
            awaiting_project_load: false,
            sync_phase: SyncPhase::Live,
            local_structure_dirty: None,
            peer_structure_activity: None,
            active_missing_plugins: Vec::new(),
            share_solo: false,
            auto_sync_enabled: true,
            auto_load_updates: true,
            channel_names: HashMap::new(),
            mixer_names: HashMap::new(),
            pattern_names: HashMap::new(),
            checkpoint_history: Vec::new(),
            session_online: HashMap::new(),
            probing_sessions: false,
            update_state: UpdateState::default(),
            rollback_info: None,
            local_short_sha: None,
            status_banner: None,
            error_banner: None,
            logs: VecDeque::with_capacity(MAX_LOG_LINES),
        }
    }
}

impl SessionView {
    pub fn push_log(&mut self, msg: impl Into<String>) {
        let text = msg.into();
        tracing::info!(target: "flmp::session", "{text}");
        if self.logs.len() >= MAX_LOG_LINES {
            self.logs.pop_front();
        }
        self.logs.push_back(text);
    }

    pub fn peer_name(&self, id: PeerId) -> String {
        self.peers
            .iter()
            .find(|p| p.info.id == id)
            .map(|p| p.info.name.clone())
            .unwrap_or_else(|| id.short())
    }

    /// Where a collaborator is working, named with this side's pattern, channel and mixer names.
    pub fn presence_location(&self, pr: &PresenceState, narrow: bool) -> String {
        let pattern = self
            .pattern_names
            .get(&pr.active_pattern)
            .cloned()
            .unwrap_or_else(|| {
                if narrow {
                    format!("Pat {}", pr.active_pattern)
                } else {
                    format!("Pattern {}", pr.active_pattern)
                }
            });
        let channel = self
            .channel_names
            .get(&pr.selected_channel)
            .cloned()
            .unwrap_or_else(|| format!("Ch {}", pr.selected_channel + 1));
        let mixer = self
            .mixer_names
            .get(&pr.selected_mixer)
            .cloned()
            .unwrap_or_else(|| {
                if narrow {
                    format!("M{}", pr.selected_mixer)
                } else {
                    format!("Mixer {}", pr.selected_mixer)
                }
            });
        presence_location(pr.focused_window, &pattern, &channel, &mixer)
    }

    /// Stores a collaborator's presence. Returns the FL Studio hint to show when they moved.
    pub fn set_peer_presence(&mut self, pres: PresenceState) -> Option<String> {
        let index = self.peers.iter().position(|p| p.info.id == pres.peer)?;
        let location = self.presence_location(&pres, false);
        let moved = self.peers[index]
            .presence
            .as_ref()
            .is_none_or(|before| self.presence_location(before, false) != location);
        let entry = &mut self.peers[index];
        entry.presence = Some(pres);
        moved.then(|| format!("{}: {location}", entry.info.name))
    }

    pub fn can_edit(&self) -> bool {
        self.my_role.is_some_and(Role::can_edit)
    }

    /// What a due auto-sync does with the local structural change.
    fn auto_sync_step(&self) -> AutoSyncStep {
        let wanted = self.auto_sync_enabled
            && self.can_edit()
            && self.fl_connected
            && self.active_project_path.is_some()
            && self.local_structure_dirty.is_some();
        if !wanted {
            return AutoSyncStep::Cancel;
        }
        if self.quarantined_checkpoints.is_empty() && self.pending_notes.is_empty() {
            AutoSyncStep::Save
        } else {
            AutoSyncStep::Wait
        }
    }

    /// The received update that may load without a click, if any. A first join takes the
    /// host's project whatever the settings say. Nothing loads while a take is recorded:
    /// reloading the project would throw the take away.
    fn auto_load_candidate(
        &self,
        first_join: bool,
        held_for_manual_load: bool,
        head: Option<[u8; 32]>,
    ) -> Option<&PendingCheckpointUi> {
        let mid_session =
            self.auto_load_updates && !held_for_manual_load && self.local_structure_dirty.is_none();
        let recording = self.fl_connected && self.fl_recording;
        if recording || (!first_join && !mid_session) {
            return None;
        }
        self.quarantined_checkpoints.iter().rev().find(|item| {
            let is_head = head.is_none_or(|h| h == item.quarantined.hash);
            item.inspection_ok
                && item.all_bundled_samples_ready()
                && (first_join || (!item.is_fork && is_head))
        })
    }
}

/// Session heads in the order the host announced them. The last is the current head and
/// the ones before it are superseded.
#[derive(Debug, Default)]
struct SessionHeads(Vec<[u8; 32]>);

impl SessionHeads {
    const REMEMBERED: usize = 32;

    fn current(&self) -> Option<[u8; 32]> {
        self.0.last().copied()
    }

    /// Makes `head` the current head. Returns the head it replaced, if it changed.
    fn announce(&mut self, head: [u8; 32]) -> Option<[u8; 32]> {
        let previous = self.current();
        if previous == Some(head) {
            return None;
        }
        self.0.retain(|known| *known != head);
        self.0.push(head);
        if self.0.len() > Self::REMEMBERED {
            self.0.remove(0);
        }
        previous
    }

    fn is_superseded(&self, hash: &[u8; 32]) -> bool {
        self.current() != Some(*hash) && self.0.contains(hash)
    }

    fn clear(&mut self) {
        self.0.clear();
    }
}

#[derive(Debug, PartialEq, Eq)]
enum AutoSyncStep {
    Save,
    /// Incoming notes or a received update are still pending; the save stays due.
    Wait,
    Cancel,
}

pub enum UiAction {
    RefreshStatus,
    RunSetup,
    RestartFlStudio,
    UpdateProfile {
        user_name: String,
        color_idx: usize,
        internet_mode: bool,
    },
    ScanFlStudio,
    SetFlStudioPath(PathBuf),
    LaunchFlStudio {
        open_project: bool,
    },
    SelectProject(Option<PathBuf>),
    ProbePreviousSessions,
    RemovePreviousSession(String),
    RenamePreviousSession {
        id: String,
        name: String,
    },
    RemoveRecentProject(PathBuf),
    /// Moves the project file and what FLMP made for it off the disk.
    DeleteProjectFromDisk(PathBuf),
    RevealSamplesFolder,
    CheckForUpdates,
    RunAutoUpdate,
    RollbackUpdate,
    StartHost {
        session_name: String,
        user_name: String,
        color: [u8; 3],
        net_mode: NetMode,
        mock_fl: bool,
        project_path: Option<PathBuf>,
        resume_session: Option<Box<CachedSession>>,
    },
    JoinSession {
        ticket: String,
        user_name: String,
        color: [u8; 3],
        net_mode: NetMode,
        mock_fl: bool,
    },
    Disconnect,
    ArmLiveSyncOnCurrentProject,
    SyncStructureNow,
    SetShareSolo(bool),
    SetAutoSync(bool),
    SetAutoLoadUpdates(bool),
    UndoMyEdit,
    CommitCheckpoint {
        flp_path: PathBuf,
        summary: String,
    },
    ApproveCheckpoint {
        author_id: PeerId,
        checkpoint_rev: u64,
        expected_hash: [u8; 32],
        dest_path: Option<PathBuf>,
        open_in_fl: bool,
    },
    DismissCheckpoint {
        author_id: PeerId,
        checkpoint_rev: u64,
        expected_hash: [u8; 32],
    },
    ClearErrorBanner,
    ClearStatusBanner,
    MarkChangelogSeen,
    SetWhatsNewHidden(bool),
    PushActiveNotes,
    RetryPendingNotes,
    ShareStem {
        file_path: PathBuf,
        target_plugin: Option<String>,
    },
    UninstallApp,
}

pub fn flmp_data_root() -> PathBuf {
    #[cfg(windows)]
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    #[cfg(not(windows))]
    let base = std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join(".local").join("share"))
        .unwrap_or_else(std::env::temp_dir);
    base.join("flmp")
}

pub fn samples_output_dir() -> PathBuf {
    default_fl_user_data_dir()
        .map(|d| d.join("Projects").join("FLMP_Samples"))
        .unwrap_or_else(|_| flmp_data_root().join("FLMP_Samples"))
}

/// Dedicated session project folder (`Documents/Image-Line/FL Studio/Projects/FLMP_Sessions/<name>`)
/// so fresh sessions and joined guests are always disk-anchored and bundled `.wav` samples sit
/// directly beside the `.flp` for zero-popup cross-OS resolution.
pub fn session_project_folder(session_name: &str) -> PathBuf {
    let safe: String = session_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect::<String>()
        .trim()
        .chars()
        .take(48)
        .collect();
    let folder = if safe.is_empty() {
        "FLMP_Beat".to_string()
    } else {
        safe
    };
    default_fl_user_data_dir()
        .map(|d| d.join("Projects").join("FLMP_Sessions").join(&folder))
        .unwrap_or_else(|_| flmp_data_root().join("FLMP_Sessions").join(&folder))
}

/// Auto-create a real starter `.flp` inside `FLMP_Sessions/<session_name>/` from FL Studio's own
/// official template (`Basic with limiter.flp` or `Empty.flp`) when a Host starts a fresh beat.
fn create_disk_anchored_starter_flp(
    session_name: &str,
    fl_install_path: Option<&Path>,
) -> Option<PathBuf> {
    let template = find_fl_starter_template(fl_install_path)?;
    let dir = session_project_folder(session_name);
    std::fs::create_dir_all(&dir).ok()?;
    let stem = dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("Session");
    let mut dest = dir.join(format!("{stem}.flp"));
    if dest.exists() {
        dest = dir.join(format!("{stem}_{}.flp", now_unix_s()));
    }
    std::fs::copy(&template, &dest).ok()?;
    Some(dest)
}

pub fn default_journal_path(role_tag: &str) -> PathBuf {
    flmp_data_root()
        .join("journals")
        .join(format!("{role_tag}.flmj"))
}

pub fn session_journal_path(role_tag: &str, session_key: &str) -> PathBuf {
    let clean: String = session_key
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(24)
        .collect();
    let suffix = if clean.is_empty() {
        format!("{}", now_unix_s())
    } else {
        clean
    };
    flmp_data_root()
        .join("journals")
        .join(format!("{role_tag}_{suffix}.flmj"))
}

pub fn latest_recovery_journal() -> Option<PathBuf> {
    let dir = flmp_data_root().join("journals");
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let p = entry.path();
        if p.extension().is_some_and(|e| e == "flmj")
            && let Ok(meta) = entry.metadata()
            && meta.len() > 5
        {
            let mtime = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
            if best.as_ref().is_none_or(|(t, _)| mtime > *t) {
                best = Some((mtime, p));
            }
        }
    }
    best.map(|(_, p)| p)
}

enum ActiveNet {
    None,
    Host(SessionHost),
    Client(SessionClient),
}

enum NetEvent {
    Host(HostEvent),
    Client(ClientEvent),
}

/// Background controller owning Tokio tasks for networking, MIDI bridge, CAS, and checkpoints.
pub struct SessionController {
    pub view: Arc<Mutex<SessionView>>,
    pub action_tx: mpsc::UnboundedSender<UiAction>,
}

impl SessionController {
    pub fn start(
        rt: &tokio::runtime::Handle,
        daemon_port: String,
        fl_port: String,
        repaint_cb: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        let root = flmp_data_root();
        let initial_prefs = UserPrefs::load_fast(&root);
        let init_view = SessionView {
            active_project_path: initial_prefs.selected_project.clone(),
            rollback_info: load_rollback_info(&root),
            prefs: initial_prefs,
            ..Default::default()
        };
        let view = Arc::new(Mutex::new(init_view));
        let (action_tx, action_rx) = mpsc::unbounded_channel();

        let view_clone = view.clone();
        let tx_clone = action_tx.clone();
        rt.spawn(run_controller_loop(
            view_clone,
            action_rx,
            tx_clone,
            daemon_port,
            fl_port,
            repaint_cb,
        ));
        let _ = action_tx.send(UiAction::RefreshStatus);
        Self { view, action_tx }
    }

    pub fn send(&self, action: UiAction) {
        let _ = self.action_tx.send(action);
    }
}

pub fn restore_backed_up_fl_scripts(fl_port: &str, ctrl_src: Option<&str>, pr_src: Option<&str>) {
    let Ok(settings_dir) = default_fl_settings_dir() else {
        return;
    };
    if let Some(ctrl) = ctrl_src
        && let Ok(safe_port) = validate_midi_port_name(fl_port)
    {
        let hw_dir = settings_dir
            .join("Hardware")
            .join(flmp_midi::SCRIPT_FOLDER_NAME);
        if std::fs::create_dir_all(&hw_dir).is_ok() {
            let rendered = ctrl.replace(
                "# supportedDevices=FLMP Link",
                &format!("# supportedDevices={safe_port}"),
            );
            let _ = std::fs::write(hw_dir.join("device_FLMP.py"), rendered);
        }
    }
    if let Some(pr) = pr_src {
        let pr_dir = piano_roll_scripts_dir(&settings_dir);
        if std::fs::create_dir_all(&pr_dir).is_ok() {
            for name in flmp_midi::setup::PIANOROLL_SCRIPT_FILES {
                let _ = std::fs::write(pr_dir.join(name), pr);
            }
        }
    }
}

/// Where a collaborator is working, from the FL Studio `midi.widXXX` window id that
/// `device_FLMP.py` reports plus their active pattern, channel and mixer track.
fn presence_location(focused_window: i32, pattern: &str, channel: &str, mixer: &str) -> String {
    match focused_window {
        0 => format!("Mixer • {mixer}"),
        1 => format!("Channel Rack • {pattern} • {channel}"),
        2 => "Playlist".into(),
        3 => format!("Piano Roll • {pattern} • {channel}"),
        4 => "Browser".into(),
        6 => format!("Mixer FX • {mixer}"),
        7 => format!("Instrument • {channel}"),
        _ => format!("{pattern} • {channel} • {mixer}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peer_presence_gives_a_hint_only_when_the_collaborator_moved() {
        let peer = PeerId::from_bytes([7; 32]);
        let mut view = SessionView::default();
        view.peers.push(PeerUiEntry {
            info: PeerInfo {
                id: peer,
                name: "Alex".into(),
                color: [0, 200, 150],
                role: Role::Editor,
            },
            presence: None,
        });
        view.channel_names.insert(2, "Serum 2".into());
        let in_window = |focused_window, selected_channel| PresenceState {
            peer,
            focused_window,
            active_pattern: 4,
            selected_channel,
            selected_mixer: 9,
            editing_target: None,
        };

        assert_eq!(
            view.set_peer_presence(in_window(3, 2)).as_deref(),
            Some("Alex: Piano Roll • Pattern 4 • Serum 2")
        );
        assert_eq!(view.set_peer_presence(in_window(3, 2)), None);
        assert_eq!(
            view.set_peer_presence(in_window(0, 2)).as_deref(),
            Some("Alex: Mixer • Mixer 9")
        );
        // The Mixer label names no channel, so a channel change there is not a move.
        assert_eq!(view.set_peer_presence(in_window(0, 5)), None);
        assert_eq!(view.peers[0].presence.as_ref().unwrap().selected_channel, 5);

        let stranger = PresenceState {
            peer: PeerId::from_bytes([9; 32]),
            ..in_window(3, 2)
        };
        assert_eq!(view.set_peer_presence(stranger), None);
    }

    #[test]
    fn presence_location_names_the_focused_fl_window() {
        let loc = |window| presence_location(window, "Verse", "Serum 2", "Bass Bus");
        assert_eq!(loc(3), "Piano Roll • Verse • Serum 2");
        assert_eq!(loc(0), "Mixer • Bass Bus");
        assert_eq!(loc(7), "Instrument • Serum 2");
        assert_eq!(loc(-1), "Verse • Serum 2 • Bass Bus");
    }

    #[test]
    fn sync_phase_fences_channel_and_plugin_ops_when_out_of_step_or_loading() {
        let live = SyncPhase::Live;
        let out_of_step = SyncPhase::OutOfStep {
            reason: "Added FL Keys".into(),
            session_rows_intact: false,
        };
        let loading = SyncPhase::LoadingCheckpoint {
            expected_generation: 2,
            expected_hash: [0xAA; 32],
        };

        let row2_name = TargetId::ChannelName { channel: 2 };
        let row2_plugin = TargetId::PluginParam {
            index: 2,
            slot: -1,
            param: 5,
        };
        let fx_mix = TargetId::MixerSlotMix { track: 1, slot: 0 };
        let tempo = TargetId::Tempo;

        assert!(live.allows_live_target(row2_name));
        assert!(live.allows_live_target(row2_plugin));
        assert!(live.allows_live_target(fx_mix));

        // OutOfStep MUST block Channel Rack, Plugin, and Mixer FX slot writes (kills Row #2 overwrite!).
        assert!(!out_of_step.allows_live_target(row2_name));
        assert!(!out_of_step.allows_live_target(row2_plugin));
        assert!(!out_of_step.allows_live_target(fx_mix));
        assert!(out_of_step.allows_live_target(tempo));

        // LoadingCheckpoint MUST suspend ALL live ops until FL Studio confirms PL_LoadOk.
        assert!(!loading.allows_live_target(row2_name));
        assert!(!loading.allows_live_target(tempo));
    }

    #[test]
    fn notes_keep_applying_after_a_local_change_that_left_channels_on_their_rows() {
        let appended = SyncPhase::Live.after_local_change("Added Sampler".into(), true);
        let moved = SyncPhase::Live.after_local_change("Removed a channel".into(), false);
        let loading = SyncPhase::LoadingCheckpoint {
            expected_generation: 2,
            expected_hash: [0xAA; 32],
        };

        assert!(SyncPhase::Live.applies_notes());
        assert!(appended.applies_notes());
        assert!(!moved.applies_notes());
        assert!(!loading.applies_notes());
        assert!(!SyncPhase::AwaitingProjectLoad.applies_notes());

        // A later change cannot bring back rows an earlier one moved.
        let then_added = |phase: &SyncPhase| phase.after_local_change("Added FL Keys".into(), true);
        assert!(then_added(&appended).applies_notes());
        assert!(!then_added(&moved).applies_notes());
        assert!(!then_added(&loading).applies_notes());
        assert!(
            !appended
                .after_local_change("Removed a channel".into(), false)
                .applies_notes()
        );
    }

    #[test]
    fn local_structure_change_does_not_block_its_own_auto_sync() {
        // A local structural change is what enters `OutOfStep`, and it is all auto-sync shares.
        let after_local_change = SyncPhase::OutOfStep {
            reason: "Added Sampler".into(),
            session_rows_intact: false,
        };
        let loading = SyncPhase::LoadingCheckpoint {
            expected_generation: 2,
            expected_hash: [0xAA; 32],
        };

        assert!(SyncPhase::Live.allows_auto_sync());
        assert!(after_local_change.allows_auto_sync());
        assert!(!SyncPhase::AwaitingProjectLoad.allows_auto_sync());
        assert!(!loading.allows_auto_sync());
    }

    #[test]
    fn due_auto_sync_waits_for_pending_notes_instead_of_dropping_the_save() {
        let mut view = SessionView {
            my_role: Some(Role::Editor),
            fl_connected: true,
            active_project_path: Some(PathBuf::from("song.flp")),
            local_structure_dirty: Some("Added FL Keys".into()),
            ..SessionView::default()
        };
        assert_eq!(view.auto_sync_step(), AutoSyncStep::Save);

        view.pending_notes.insert(
            (1, 0),
            NoteBatch {
                pattern: 1,
                channel: 0,
                ppq: 96,
                notes: Vec::new(),
            },
        );
        assert_eq!(view.auto_sync_step(), AutoSyncStep::Wait);

        view.local_structure_dirty = None;
        assert_eq!(view.auto_sync_step(), AutoSyncStep::Cancel);
    }

    fn ready_update(hash: [u8; 32]) -> PendingCheckpointUi {
        PendingCheckpointUi {
            author_id: PeerId::from_bytes([7; 32]),
            author_name: "Alex".into(),
            quarantined: QuarantinedCheckpoint {
                checkpoint_rev: 1,
                hash,
                summary: "song.flp".into(),
                uncompressed_size: 0,
                delta_bytes: 0,
                quarantine_path: PathBuf::new(),
            },
            preflight: PreflightReport::default(),
            plugins: Vec::new(),
            inspection_ok: true,
            is_fork: false,
            diff_summary: None,
            bundled_samples: Vec::new(),
            samples_ready: 0,
        }
    }

    #[test]
    fn notes_queued_while_out_of_step_do_not_hold_back_the_update() {
        let head = [0xB0; 32];
        let mut view = SessionView::default();
        view.quarantined_checkpoints.push(ready_update(head));
        view.pending_notes.insert(
            (1, 0),
            NoteBatch {
                pattern: 1,
                channel: 0,
                ppq: 96,
                notes: Vec::new(),
            },
        );

        let chosen = view.auto_load_candidate(false, false, Some(head));

        assert_eq!(chosen.map(|update| update.quarantined.hash), Some(head));
    }

    #[test]
    fn no_update_loads_by_itself_while_fl_studio_records_a_take() {
        let head = [0xB0; 32];
        let mut view = SessionView::default();
        view.quarantined_checkpoints.push(ready_update(head));
        view.fl_connected = true;
        view.fl_recording = true;

        assert!(view.auto_load_candidate(false, false, Some(head)).is_none());
        assert!(view.auto_load_candidate(true, false, Some(head)).is_none());

        view.fl_recording = false;
        assert!(view.auto_load_candidate(false, false, Some(head)).is_some());

        // A report from an FL Studio that has since gone away holds nothing back.
        view.fl_recording = true;
        view.fl_connected = false;
        assert!(view.auto_load_candidate(false, false, Some(head)).is_some());
    }

    #[test]
    fn late_older_transfer_keeps_the_winning_update() {
        let dir = std::env::temp_dir().join(format!("flmp_late_transfer_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let ckpt_store = CheckpointStore::open(dir.join("checkpoints")).unwrap();
        let cas = CasStore::open(dir.join("cas")).unwrap();
        let view = Arc::new(Mutex::new(SessionView::default()));
        let receive = |rev: u64, flp: &[u8]| {
            let delta =
                flmp_assets::delta::encode_checkpoint_delta(rev, None, flp, "song.flp").unwrap();
            let accepted = handle_incoming_checkpoint(
                &view,
                &ckpt_store,
                &cas,
                &HashMap::new(),
                &BTreeSet::new(),
                None,
                rev,
                PeerId::from_bytes([7; 32]),
                None,
                false,
                delta.new_hash,
                delta.uncompressed_size,
                delta.summary,
                Vec::new(),
                delta.payload,
            );
            assert!(accepted);
            delta.new_hash
        };

        let winner = receive(2, b"FLhd the session head");
        receive(1, b"FLhd an older save that arrives late");

        let winner_file_kept = view
            .lock()
            .unwrap()
            .quarantined_checkpoints
            .iter()
            .find(|update| update.quarantined.hash == winner)
            .map(|update| update.quarantined.quarantine_path.exists());
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(winner_file_kept, Some(true));
    }

    #[test]
    fn the_session_head_loads_even_when_another_update_arrived_after_it() {
        let head = [0xB0; 32];
        let mut view = SessionView::default();
        view.quarantined_checkpoints.push(ready_update(head));
        view.quarantined_checkpoints.push(ready_update([0xA0; 32]));

        let chosen = view.auto_load_candidate(false, false, Some(head));

        assert_eq!(chosen.map(|update| update.quarantined.hash), Some(head));
    }

    #[test]
    fn an_announced_head_supersedes_the_one_before_it() {
        let (first, second) = ([0xA0; 32], [0xB0; 32]);
        let mut heads = SessionHeads::default();
        assert_eq!(heads.announce(first), None);
        assert_eq!(heads.announce(first), None);
        assert!(!heads.is_superseded(&first));

        assert_eq!(heads.announce(second), Some(first));
        assert_eq!(heads.current(), Some(second));
        assert!(heads.is_superseded(&first));
        assert!(!heads.is_superseded(&[0xC0; 32]));

        // Saving the same bytes again makes an old head current again.
        assert_eq!(heads.announce(first), Some(second));
        assert!(!heads.is_superseded(&first));
        assert!(heads.is_superseded(&second));

        heads.clear();
        assert_eq!(heads.current(), None);
        assert!(!heads.is_superseded(&second));
    }

    #[test]
    fn join_error_diagnostics_surface_actionable_causes() {
        let lan = format_join_error(&flmp_net::NetError::Connect(
            "LAN connection timed out".into(),
        ));
        assert!(
            lan.contains("Local Network") && lan.contains("Windows Firewall"),
            "LAN timeout must mention firewall / Local Network permissions, got: {lan}"
        );

        let internet = format_join_error(&flmp_net::NetError::Connect(
            "invite requires Internet mode".into(),
        ));
        assert!(internet.contains("Internet"));

        let rejected = format_join_error(&flmp_net::NetError::Rejected(
            "FLMP version mismatch".into(),
        ));
        assert!(rejected.contains("FLMP version mismatch"));
    }

    /// Runs a restart against an FL Studio that reports running for the first `open_checks`
    /// checks. Returns the outcome with how often it was asked to quit and was launched.
    fn restart_with(
        open_checks: u32,
        quit_result: Result<(), String>,
    ) -> (FlRestartOutcome, u32, u32) {
        use std::cell::Cell;
        let (checks, quits, launches) = (Cell::new(0), Cell::new(0), Cell::new(0));
        let still_open = Cell::new(false);
        let outcome = restart_fl_studio(
            4,
            || {
                checks.set(checks.get() + 1);
                still_open.set(checks.get() <= open_checks);
                still_open.get()
            },
            || {
                quits.set(quits.get() + 1);
                quit_result
            },
            || {},
            || {
                assert!(!still_open.get(), "launched beside an open FL Studio");
                launches.set(launches.get() + 1);
                Ok(())
            },
        );
        (outcome, quits.get(), launches.get())
    }

    #[test]
    fn fl_studio_restart_launches_only_after_the_old_one_has_exited() {
        assert_eq!(
            restart_with(3, Ok(())),
            (FlRestartOutcome::Relaunched, 1, 1)
        );
        // Already closed: nothing to quit, it is just opened.
        assert_eq!(
            restart_with(0, Ok(())),
            (FlRestartOutcome::Relaunched, 0, 1)
        );
    }

    #[test]
    fn fl_studio_restart_gives_up_without_forcing_when_it_stays_open() {
        assert_eq!(
            restart_with(u32::MAX, Ok(())),
            (FlRestartOutcome::StillOpen, 1, 0)
        );
        assert_eq!(
            restart_with(u32::MAX, Err("refused".into())),
            (FlRestartOutcome::QuitFailed("refused".into()), 1, 0)
        );
    }
}
