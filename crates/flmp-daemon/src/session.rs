//! Unified async session runtime shared between the `egui` desktop UI and CLI.
//!
//! Wires together:
//! - Live FL Studio MIDI SysEx bridge (`flmp-midi`)
//! - P2P QUIC session host / client (`flmp-net`)
//! - FastCDC + BLAKE3 CAS & zstd `.flp` checkpoint quarantine (`flmp-assets`)
//! - Tier-2 Piano Roll note sync with pending-pattern safety guard

use crate::prefs::{CachedSession, SessionOnlineState, UserPrefs, ensure_private_dir, now_unix_s};
use crate::updater::{
    PullOutcome, RollbackMeta, UpdateState, check_for_updates, current_local_short_sha,
    load_rollback_info, pull_rebuild_and_restart, rollback_to_previous_version, trigger_relaunch,
};
use flmp_assets::{
    AssetManifest, CasStore, CheckpointDelta, CheckpointStore, ChunkRef, FlpInspection,
    PreflightReport, QuarantinedCheckpoint, diff_flp_inspections, hex_short, inspect_flp_file,
    preflight_check, scan_installed_plugins,
};
use flmp_midi::bridge::{BridgeEvent, BridgeHandle, spawn_live_midi_bridge, spawn_mock_bridge};
use flmp_midi::loopback::{ensure_loopback, loopback_status};
use flmp_midi::notes::run_note_sync_with_sender;
use flmp_midi::setup::{
    are_scripts_installed, are_scripts_up_to_date, default_fl_settings_dir,
    default_fl_user_data_dir, detect_fl_studio_path, detect_installed_fl_version, fl_display_name,
    focus_fl_studio, install_and_provision, is_fl_studio_running, is_mouse_button_down,
    launch_fl_studio, normalize_fl_install_path, piano_roll_scripts_dir, reveal_in_file_manager,
    validate_midi_port_name,
};
use flmp_net::{
    ClientCommand, ClientConfig, ClientEvent, HostCommand, HostConfig, HostEvent, InviteTicket,
    NetMode, SessionClient, SessionHost, probe_tickets_online,
};
use flmp_protocol::{
    AssetOffer, LiveOp, NoteBatch, NoteItem, OpJournal, OpValue, PeerId, PeerInfo, PresenceState,
    Role, StateMirror, TargetId, is_fl_version_supported,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::mpsc;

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

/// Read-only snapshot rendered by `egui` with zero background polling cost.
#[derive(Debug, Clone)]
pub struct SessionView {
    pub mode: SessionMode,
    pub transport_available: bool,
    pub loopback_ready: bool,
    pub fl_running: bool,
    pub fl_connected: bool,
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
    pub share_solo: bool,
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
            share_solo: false,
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
        if self.logs.len() >= MAX_LOG_LINES {
            self.logs.pop_front();
        }
        self.logs.push_back(msg.into());
    }

    pub fn peer_name(&self, id: PeerId) -> String {
        self.peers
            .iter()
            .find(|p| p.info.id == id)
            .map(|p| p.info.name.clone())
            .unwrap_or_else(|| id.short())
    }

    pub fn can_edit(&self) -> bool {
        self.my_role.is_some_and(Role::can_edit)
    }
}

pub enum UiAction {
    RefreshStatus,
    RunSetup,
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
    SetShareSolo(bool),
    AcquireBaton,
    ReleaseBaton,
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

async fn run_controller_loop(
    view: Arc<Mutex<SessionView>>,
    mut action_rx: mpsc::UnboundedReceiver<UiAction>,
    self_tx: mpsc::UnboundedSender<UiAction>,
    daemon_port: String,
    fl_port: String,
    repaint: Arc<dyn Fn() + Send + Sync>,
) {
    let data_root = flmp_data_root();
    let _ = ensure_private_dir(&data_root);
    let _ = ensure_private_dir(&data_root.join("journals"));
    let cas = CasStore::open(data_root.join("cas")).expect("open CAS store");
    let ckpt_store =
        CheckpointStore::open(data_root.join("checkpoints")).expect("open checkpoint store");

    // Publish CoreMIDI / loopback bridge BEFORE touching ~/Documents so FL Studio sees
    // "FLMP Link" immediately even if macOS displays a one-time Documents TCC prompt.
    let mut active_net = ActiveNet::None;
    let mut bridge: Option<BridgeHandle> = try_open_ambient_live_bridge(&daemon_port, &fl_port);
    let mut bridge_is_mock = false;
    let mut host_seeded = false;
    let mut live_sync_armed = false;
    let mut fl_version_supported = true;
    let mut auto_save_hold_until = Instant::now();
    let active_session_gen = Arc::new(std::sync::atomic::AtomicU64::new(1));
    let mut next_ckpt_rev: u64 = 1;
    let mut tracked_manifests: HashMap<[u8; 32], AssetManifest> = HashMap::new();
    let mut local_offered_chunks: HashSet<[u8; 32]> = HashSet::new();
    let mut last_synced_notes: HashMap<(u16, u16), Vec<NoteItem>> = HashMap::new();
    let mut auto_note_suppress_until = Instant::now();
    let mut last_presence_retry_at = Instant::now()
        .checked_sub(Duration::from_secs(10))
        .unwrap_or_else(Instant::now);
    let note_sync_lock = Arc::new(tokio::sync::Mutex::new(()));
    let (note_done_tx, mut note_done_rx) = mpsc::unbounded_channel::<NoteWorkerOutcome>();
    let (join_done_tx, mut join_done_rx) = mpsc::unbounded_channel::<JoinWorkerOutcome>();
    let mut active_join_gen: u64 = 0;
    let mut join_in_flight = false;
    let mut reconnect_target: Option<ReconnectTarget> = None;
    let mut reconnect_attempt: u8 = 0;
    let mut reconnect_due_at: Option<Instant> = None;
    let mut last_shared_flp_hash: Option<[u8; 32]> = None;
    let mut last_head_checkpoint_hash: Option<[u8; 32]> = None;
    let mut last_approved_inspection: Option<FlpInspection> = None;
    let mut last_seen_flp_mtime: Option<(PathBuf, SystemTime)> = None;

    // Scan installed plugins, recent .flp projects, and first-run setup asynchronously so a macOS
    // TCC Documents prompt never blocks the controller event loop or CoreMIDI connection.
    let installed_plugins: Arc<Mutex<BTreeSet<String>>> = Arc::new(Mutex::new(BTreeSet::new()));
    {
        let plugins_dst = installed_plugins.clone();
        let view_for_status = view.clone();
        let dp = daemon_port.clone();
        let fp = fl_port.clone();
        let repaint_after_tcc = repaint.clone();
        let bridge_live = bridge.is_some();
        let data_root_c = data_root.clone();
        let tx_after_init = self_tx.clone();
        tokio::task::spawn_blocking(move || {
            // Auto-provision or refresh FL Studio scripts silently when FL is closed so
            // upgraded FLMP versions always keep embedded controller/piano-roll scripts in sync.
            if !are_scripts_up_to_date(None, &fp) && !is_fl_studio_running() {
                let _ = install_and_provision(None, Some(&dp), Some(&fp), true);
            }
            if let Ok(dir) = default_fl_user_data_dir() {
                let scanned = scan_installed_plugins(&dir);
                *plugins_dst.lock().unwrap() = scanned;
            }
            let sha = current_local_short_sha();
            {
                let mut v = view_for_status.lock().unwrap();
                v.local_short_sha = sha;
                v.prefs.discover_documents_projects();
                if v.active_project_path.is_none() {
                    v.active_project_path = v.prefs.selected_project.clone();
                }
                v.prefs.save(&data_root_c);
            }
            refresh_local_status(&view_for_status, &dp, &fp, bridge_live);
            let _ = tx_after_init.send(UiAction::ProbePreviousSessions);
            let _ = tx_after_init.send(UiAction::CheckForUpdates);
            repaint_after_tcc();
        });
    }
    let pr_dir = default_fl_settings_dir()
        .map(|s| piano_roll_scripts_dir(&s))
        .unwrap_or_else(|_| data_root.join("piano_roll"));

    // Only check non-Documents status synchronously here; spawn_blocking updates scripts_ok once TCC resolves.
    {
        let mut v = view.lock().unwrap();
        v.transport_available = true;
        v.fl_running = is_fl_studio_running();
    }
    repaint();

    let mut status_tick = tokio::time::interval(Duration::from_secs(3));
    let mut probe_tick = tokio::time::interval(Duration::from_secs(30));
    let mut flp_watch_tick = tokio::time::interval(Duration::from_millis(1200));

    loop {
        tokio::select! {
            Some(action) = action_rx.recv() => {
                match action {
                    UiAction::RefreshStatus => {
                        let view_c = view.clone();
                        let dp = daemon_port.clone();
                        let fp = fl_port.clone();
                        let repaint_c = repaint.clone();
                        let live = bridge.is_some() && !bridge_is_mock;
                        tokio::task::spawn_blocking(move || {
                            refresh_local_status(&view_c, &dp, &fp, live);
                            repaint_c();
                        });
                    }
                    UiAction::RunSetup => {
                        match install_and_provision(None, Some(&daemon_port), Some(&fl_port), true) {
                            Ok(rep) => {
                                if bridge.is_none()
                                    && let Ok(b) = open_bridge_for_ui(false, &daemon_port, &fl_port) {
                                        bridge = Some(b);
                                        bridge_is_mock = false;
                                    }
                                let mut v = view.lock().unwrap();
                                v.error_banner = None;
                                v.status_banner = Some(if rep.fl_was_running {
                                    "FL Studio bridge installed. Restart FL Studio once to finish connecting.".into()
                                } else {
                                    "FL Studio bridge ready! Open FL Studio to start collaborating.".into()
                                });
                                v.push_log("FL Studio sync bridge configured.");
                            }
                            Err(err) => {
                                let mut v = view.lock().unwrap();
                                v.error_banner = Some(format!("Could not set up FL Studio bridge: {err}"));
                            }
                        }
                        refresh_local_status(&view, &daemon_port, &fl_port, bridge.is_some() && !bridge_is_mock);
                        repaint();
                    }
                    UiAction::UpdateProfile {
                        user_name,
                        color_idx,
                        internet_mode,
                    } => {
                        let mut v = view.lock().unwrap();
                        v.prefs.user_name = user_name;
                        v.prefs.color_idx = color_idx;
                        v.prefs.internet_mode = internet_mode;
                        v.prefs.save(&data_root);
                    }
                    UiAction::ScanFlStudio => {
                        let view_c = view.clone();
                        let data_root_c = data_root.clone();
                        let repaint_c = repaint.clone();
                        tokio::task::spawn_blocking(move || {
                            let found = detect_fl_studio_path();
                            let mut v = view_c.lock().unwrap();
                            match found {
                                Some(path) => {
                                    let label = fl_display_name(&path);
                                    v.prefs.fl_studio_path = Some(path);
                                    v.prefs.save(&data_root_c);
                                    v.error_banner = None;
                                    v.status_banner = Some(format!("Found {label}"));
                                }
                                None => {
                                    v.error_banner = Some(
                                        "Could not find FL Studio automatically. Click Browse to locate it.".into(),
                                    );
                                }
                            }
                            repaint_c();
                        });
                    }
                    UiAction::SetFlStudioPath(path) => {
                        let mut v = view.lock().unwrap();
                        if let Some(norm) = normalize_fl_install_path(&path) {
                            let label = fl_display_name(&norm);
                            v.prefs.fl_studio_path = Some(norm);
                            v.prefs.save(&data_root);
                            v.error_banner = None;
                            v.status_banner = Some(format!("Selected {label}"));
                        } else {
                            v.error_banner = Some(
                                "That path doesn't look like an FL Studio app or FL64.exe executable.".into(),
                            );
                        }
                        repaint();
                    }
                    UiAction::LaunchFlStudio { open_project } => {
                        let (fl_opt, proj_opt) = {
                            let v = view.lock().unwrap();
                            let p = if open_project {
                                v.active_project_path
                                    .clone()
                                    .or_else(|| v.prefs.selected_project.clone())
                            } else {
                                None
                            };
                            (v.prefs.fl_studio_path.clone(), p)
                        };
                        let view_c = view.clone();
                        let dp = daemon_port.clone();
                        let fp = fl_port.clone();
                        let data_root_c = data_root.clone();
                        let repaint_c = repaint.clone();
                        let live = bridge.is_some() && !bridge_is_mock;
                        tokio::task::spawn_blocking(move || {
                            let resolved_fl = fl_opt.or_else(detect_fl_studio_path);
                            let Some(fl_path) = resolved_fl else {
                                view_c.lock().unwrap().error_banner = Some(
                                    "Locate FL Studio first using Scan or Browse.".into(),
                                );
                                repaint_c();
                                return;
                            };
                            if !are_scripts_installed(None) {
                                let _ = install_and_provision(None, Some(&dp), Some(&fp), true);
                            }
                            match launch_fl_studio(&fl_path, proj_opt.as_deref()) {
                                Ok(()) => {
                                    let mut v = view_c.lock().unwrap();
                                    if v.prefs.fl_studio_path.is_none() {
                                        v.prefs.fl_studio_path = Some(fl_path.clone());
                                        v.prefs.save(&data_root_c);
                                    }
                                    v.error_banner = None;
                                    v.status_banner = Some(match &proj_opt {
                                        Some(flp) => {
                                            let name = flp
                                                .file_name()
                                                .and_then(|n| n.to_str())
                                                .unwrap_or("project");
                                            format!("Opening {name} in {}...", fl_display_name(&fl_path))
                                        }
                                        None => format!("Opening {}...", fl_display_name(&fl_path)),
                                    });
                                }
                                Err(err) => {
                                    view_c.lock().unwrap().error_banner =
                                        Some(format!("Could not open FL Studio: {err}"));
                                }
                            }
                            refresh_local_status(&view_c, &dp, &fp, live);
                            repaint_c();
                        });
                    }
                    UiAction::SelectProject(project) => {
                        if let Some(p) = &project {
                            last_shared_flp_hash = valid_flp_blake3(p);
                            last_seen_flp_mtime = file_mtime(p).map(|t| (p.clone(), t));
                        } else {
                            last_shared_flp_hash = None;
                            last_seen_flp_mtime = None;
                        }
                        let mut v = view.lock().unwrap();
                        v.prefs.set_project(project.clone());
                        v.active_project_path = project.clone();
                        if let Some(sid) = v.active_session_id.clone()
                            && let Some(entry) = v
                                .prefs
                                .previous_sessions
                                .iter_mut()
                                .find(|s| s.id == sid)
                            {
                                entry.project_path = project;
                            }
                        v.prefs.save(&data_root);
                        repaint();
                    }
                    UiAction::ProbePreviousSessions => {
                        spawn_session_probes(&view, &repaint);
                    }
                    UiAction::RemovePreviousSession(id) => {
                        let mut v = view.lock().unwrap();
                        v.prefs.remove_session(&id);
                        v.session_online.remove(&id);
                        v.prefs.save(&data_root);
                        repaint();
                    }
                    UiAction::RevealSamplesFolder => {
                        let dir = samples_output_dir();
                        let _ = std::fs::create_dir_all(&dir);
                        reveal_in_file_manager(&dir);
                    }
                    UiAction::CheckForUpdates => {
                        // Never run update checks while a collaboration session is active.
                        if !matches!(active_net, ActiveNet::None) {
                            continue;
                        }
                        {
                            let mut v = view.lock().unwrap();
                            if matches!(v.update_state, UpdateState::Updating | UpdateState::Reverting) {
                                continue;
                            }
                            v.update_state = UpdateState::Checking;
                        }
                        repaint();
                        let view_c = view.clone();
                        let repaint_c = repaint.clone();
                        let data_root_c = data_root.clone();
                        tokio::task::spawn_blocking(move || {
                            let state = check_for_updates();
                            let rb = load_rollback_info(&data_root_c);
                            let mut v = view_c.lock().unwrap();
                            v.update_state = state;
                            v.rollback_info = rb;
                            repaint_c();
                        });
                    }
                    UiAction::RunAutoUpdate => {
                        // Never interrupt an active collaboration session!
                        if !matches!(active_net, ActiveNet::None) {
                            continue;
                        }
                        {
                            let mut v = view.lock().unwrap();
                            if matches!(v.update_state, UpdateState::Updating | UpdateState::Reverting) {
                                continue;
                            }
                            v.update_state = UpdateState::Updating;
                            v.error_banner = None;
                            v.status_banner = Some("Pulling latest update from GitHub...".into());
                        }
                        repaint();
                        let view_c = view.clone();
                        let dp = daemon_port.clone();
                        let fp = fl_port.clone();
                        let data_root_c = data_root.clone();
                        let repaint_c = repaint.clone();
                        tokio::task::spawn_blocking(move || {
                            let res = pull_rebuild_and_restart(&data_root_c, || {
                                let _ = install_and_provision(None, Some(&dp), Some(&fp), !is_fl_studio_running());
                            });
                            let rb = load_rollback_info(&data_root_c);
                            let sha = current_local_short_sha();
                            let mut v = view_c.lock().unwrap();
                            v.rollback_info = rb;
                            v.local_short_sha = sha;
                            match res {
                                Ok(PullOutcome::AlreadyUpToDate) => {
                                    v.update_state = UpdateState::UpToDate;
                                    v.status_banner = Some("Already on the latest version.".into());
                                }
                                Ok(PullOutcome::UpdatedLive) => {
                                    v.update_state = UpdateState::UpToDate;
                                    v.status_banner = Some("Updated cleanly (no restart needed).".into());
                                }
                                Ok(PullOutcome::ReadyToRestart { exe_path, repo }) => {
                                    if matches!(v.mode, SessionMode::Idle) {
                                        drop(v);
                                        trigger_relaunch(&exe_path, Some(&repo));
                                    } else {
                                        v.update_state = UpdateState::UpToDate;
                                        v.status_banner = Some(
                                            "Update built — restart FLMP after your session finishes.".into(),
                                        );
                                    }
                                }
                                Err((new_state, msg)) => {
                                    v.update_state = new_state;
                                    v.status_banner = None;
                                    v.error_banner = Some(msg);
                                }
                            }
                            repaint_c();
                        });
                    }
                    UiAction::RollbackUpdate => {
                        if !matches!(active_net, ActiveNet::None) {
                            continue;
                        }
                        {
                            let mut v = view.lock().unwrap();
                            if matches!(v.update_state, UpdateState::Updating | UpdateState::Reverting) {
                                continue;
                            }
                            v.update_state = UpdateState::Reverting;
                            v.error_banner = None;
                            v.status_banner = Some("Reverting to previous version...".into());
                        }
                        repaint();
                        let view_c = view.clone();
                        let fl_port_c = fl_port.clone();
                        let data_root_c = data_root.clone();
                        let repaint_c = repaint.clone();
                        tokio::task::spawn_blocking(move || {
                            let res = rollback_to_previous_version(
                                &data_root_c,
                                |ctrl_src, pr_src| {
                                    restore_backed_up_fl_scripts(&fl_port_c, ctrl_src, pr_src);
                                },
                                true,
                            );
                            if let Err(err) = res {
                                let mut v = view_c.lock().unwrap();
                                v.update_state = check_for_updates();
                                v.rollback_info = load_rollback_info(&data_root_c);
                                v.status_banner = None;
                                v.error_banner = Some(err);
                                repaint_c();
                            }
                        });
                    }
                    UiAction::UninstallApp => {
                        if !matches!(active_net, ActiveNet::None) {
                            continue;
                        }
                        // Close live MIDI bridge handles first so no port or DLL lock remains open.
                        if let Some(old) = bridge.take() {
                            old.shutdown();
                        }
                        bridge_is_mock = false;
                        {
                            let mut v = view.lock().unwrap();
                            v.fl_connected = false;
                            v.error_banner = None;
                            v.status_banner = Some("Uninstalling FLMP...".into());
                        }
                        repaint();
                        let view_c = view.clone();
                        let fl_port_c = fl_port.clone();
                        let data_root_c = data_root.clone();
                        let repaint_c = repaint.clone();
                        tokio::task::spawn_blocking(move || {
                            match crate::uninstall::run_full_uninstall(
                                &data_root_c,
                                &fl_port_c,
                                true,
                            ) {
                                Ok(report) => {
                                    if report.app_removal_scheduled {
                                        std::process::exit(0);
                                    }
                                    let mut v = view_c.lock().unwrap();
                                    v.loopback_ready = false;
                                    v.fl_connected = false;
                                    v.rollback_info = None;
                                    v.prefs = UserPrefs::default();
                                    v.session_online.clear();
                                    let mut msg = "Removed FLMP's FL Studio scripts, virtual MIDI link, and local settings.".to_string();
                                    if report.fl_was_running {
                                        msg.push_str(" Restart FL Studio once to clear its MIDI list.");
                                    }
                                    if let Some(w) = report.warning {
                                        v.error_banner = Some(w);
                                    }
                                    v.status_banner = Some(msg);
                                }
                                Err(err) => {
                                    let mut v = view_c.lock().unwrap();
                                    v.status_banner = None;
                                    v.error_banner = Some(err);
                                }
                            }
                            repaint_c();
                        });
                    }
                    UiAction::StartHost {
                        session_name,
                        user_name,
                        color,
                        net_mode,
                        mock_fl,
                        project_path,
                        resume_session,
                    } => {
                        reconnect_target = None;
                        reconnect_attempt = 0;
                        reconnect_due_at = None;
                        shutdown_net_only(&mut active_net).await;
                        host_seeded = false;
                        ckpt_store.reset_base();
                        next_ckpt_rev = 1;

                        if !mock_fl && !are_scripts_installed(None) {
                            let _ = install_and_provision(None, Some(&daemon_port), Some(&fl_port), true);
                        }

                        if !ensure_session_bridge(
                            &mut bridge,
                            &mut bridge_is_mock,
                            mock_fl,
                            &daemon_port,
                            &fl_port,
                            &view,
                        ) {
                            repaint();
                            continue;
                        }

                        let resume_ref = resume_session.as_deref();
                        let journal_path = resume_ref
                            .and_then(|s| s.journal_path.clone())
                            .unwrap_or_else(|| {
                                let gen_id = active_session_gen
                                    .load(std::sync::atomic::Ordering::Relaxed);
                                let unique = format!("{}_{}", now_unix_s(), gen_id);
                                session_journal_path("host", &unique)
                            });
                        let internet_on = !matches!(net_mode, NetMode::LocalOnly);
                        let cfg = HostConfig {
                            session_name: session_name.clone(),
                            host_name: user_name.clone(),
                            host_color: color,
                            net_mode,
                            journal_path: Some(journal_path.clone()),
                        };

                        let replay_mirror = resume_ref
                            .and_then(|s| s.journal_path.as_ref())
                            .filter(|p| p.is_file())
                            .and_then(|p| OpJournal::replay(p).ok())
                            .map(|ops| {
                                let mut mirror = StateMirror::new();
                                for op in &ops {
                                    mirror.apply_stamped(op);
                                }
                                mirror
                            });

                        let host_res = match resume_ref
                            .and_then(|s| s.host_credentials.clone())
                        {
                            Some(creds) => SessionHost::resume(cfg, creds, replay_mirror).await,
                            None => match replay_mirror {
                                Some(mirror) => SessionHost::rehost(cfg, mirror).await,
                                None => SessionHost::start(cfg).await,
                            },
                        };

                        match host_res {
                            Ok(host) => {
                                join_in_flight = false;
                                active_join_gen = active_join_gen.wrapping_add(1);
                                active_session_gen.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                live_sync_armed = true;
                                auto_save_hold_until = Instant::now();
                                tracked_manifests.clear();
                                local_offered_chunks.clear();
                                last_synced_notes.clear();
                                last_shared_flp_hash = None;
                                last_head_checkpoint_hash = None;
                                last_approved_inspection = None;
                                last_seen_flp_mtime = None;
                                let missing_resumed_project = resume_ref
                                    .as_ref()
                                    .and_then(|s| s.project_path.as_ref())
                                    .is_some_and(|p| !p.is_file())
                                    && project_path.is_none();
                                // Stage attached `.flp` project immediately so any joining
                                // collaborator receives it automatically.
                                if let Some(flp) = project_path.as_ref().filter(|p| p.is_file()) {
                                    let insp = inspect_flp_file(flp).ok();
                                    let req_plugins = insp
                                        .as_ref()
                                        .map(|i| i.plugins.clone())
                                        .unwrap_or_default();
                                    last_approved_inspection = insp;
                                    let file_label = flp
                                        .file_name()
                                        .and_then(|n| n.to_str())
                                        .unwrap_or("Project.flp")
                                        .to_string();
                                    if let Ok(delta) = ckpt_store.commit_local_flp_portable(
                                        flp,
                                        next_ckpt_rev,
                                        &file_label,
                                    ) {
                                        next_ckpt_rev += 1;
                                        last_shared_flp_hash = Some(delta.new_hash);
                                        last_head_checkpoint_hash = Some(delta.new_hash);
                                        last_seen_flp_mtime =
                                            file_mtime(flp).map(|t| (flp.clone(), t));
                                        let _ = host.cmd_tx.send(HostCommand::CommitCheckpoint {
                                            checkpoint_rev: delta.checkpoint_rev,
                                            base_hash: delta.base_hash,
                                            parent_hash: None,
                                            mirror_rev: 0,
                                            new_hash: delta.new_hash,
                                            uncompressed_size: delta.uncompressed_size,
                                            summary: delta.summary,
                                            required_plugins: req_plugins,
                                            payload: delta.payload,
                                        });
                                    }
                                }

                                let session_id = host.editor_ticket.host_id_hex();
                                let ed_str = host.editor_ticket.encode();
                                let ro_str = host.readonly_ticket.encode();
                                let host_info = PeerInfo {
                                    id: host.host_id,
                                    name: user_name.clone(),
                                    color,
                                    role: Role::Host,
                                };
                                let auto_open_proj = project_path.clone();
                                let (already_fl_connected, fl_pref) = {
                                    let mut v = view.lock().unwrap();
                                    v.mode = SessionMode::Hosting {
                                        session_name: session_name.clone(),
                                    };
                                    v.my_peer_id = Some(host.host_id);
                                    v.my_role = Some(Role::Host);
                                    v.editor_ticket = Some(ed_str.clone());
                                    v.readonly_ticket = Some(ro_str);
                                    v.peers = vec![PeerUiEntry { info: host_info, presence: None }];
                                    v.baton_holder = None;
                                    v.last_journal_path = Some(journal_path.clone());
                                    v.active_project_path = project_path.clone();
                                    v.active_session_id = Some(session_id.clone());
                                    v.awaiting_project_load = false;
                                    v.quarantined_checkpoints.clear();
                                    v.pending_notes.clear();
                                    v.assets.clear();
                                    v.channel_names.clear();
                                    v.mixer_names.clear();
                                    v.pattern_names.clear();
                                    v.checkpoint_history.clear();
                                    v.prefs.set_project(project_path.clone());
                                    v.prefs.upsert_session(CachedSession {
                                        id: session_id,
                                        session_name,
                                        was_host: true,
                                        host_name: user_name,
                                        project_path,
                                        invite_ticket: Some(ed_str),
                                        host_credentials: Some(host.credentials.clone()),
                                        journal_path: Some(journal_path),
                                        internet_mode: internet_on,
                                        last_active_unix_s: now_unix_s(),
                                    });
                                    v.prefs.save(&data_root);
                                    v.error_banner = if missing_resumed_project {
                                        Some(
                                            "Previous project file was moved or deleted — relink it before sharing."
                                                .into(),
                                        )
                                    } else {
                                        None
                                    };
                                    v.status_banner = None;
                                    v.push_log("Session live — copy an invite link to add collaborators.");
                                    (v.fl_connected, v.prefs.fl_studio_path.clone())
                                };
                                if already_fl_connected
                                    && let Some(b) = &bridge
                                {
                                    b.request_full_sync();
                                } else if !already_fl_connected
                                    && !mock_fl
                                    && auto_open_proj.as_ref().is_some_and(|p| p.is_file())
                                {
                                    let dp = daemon_port.clone();
                                    let fp = fl_port.clone();
                                    tokio::task::spawn_blocking(move || {
                                        if !is_fl_studio_running()
                                            && let Some(fl_p) = fl_pref
                                                .filter(|p| p.exists())
                                                .or_else(detect_fl_studio_path)
                                        {
                                            if !are_scripts_installed(None) {
                                                let _ = install_and_provision(
                                                    None,
                                                    Some(&dp),
                                                    Some(&fp),
                                                    true,
                                                );
                                            }
                                            let _ =
                                                launch_fl_studio(&fl_p, auto_open_proj.as_deref());
                                        }
                                    });
                                }
                                active_net = ActiveNet::Host(host);
                            }
                            Err(err) => {
                                let mut v = view.lock().unwrap();
                                v.error_banner = Some(format!("Could not start session: {err}"));
                            }
                        }
                        repaint();
                    }
                    UiAction::JoinSession {
                        ticket,
                        user_name,
                        color,
                        net_mode,
                        mock_fl,
                    } => {
                        if join_in_flight {
                            continue;
                        }
                        let clean_ticket = ticket.trim().to_string();
                        let parsed = match InviteTicket::decode(&clean_ticket) {
                            Ok(t) => t,
                            Err(_) => {
                                let mut v = view.lock().unwrap();
                                v.error_banner = Some(
                                    "That invite code isn't valid. Ask the host to copy a fresh invite link.".into(),
                                );
                                repaint();
                                continue;
                            }
                        };

                        let reported_fl_version = {
                            let mut v = view.lock().unwrap();
                            let detected = if v.fl_connected {
                                v.fl_version.clone()
                            } else {
                                detect_installed_fl_version(v.prefs.fl_studio_path.as_deref())
                                    .or_else(|| v.fl_version.clone())
                            };
                            if let Some(ver) = &detected
                                && !is_fl_version_supported(ver)
                            {
                                v.error_banner = Some(format!(
                                    "FL Studio 2026.2 or newer is required for security (detected {ver}). Please update FL Studio."
                                ));
                                drop(v);
                                repaint();
                                continue;
                            }
                            detected.unwrap_or_else(|| "26.2.0".into())
                        };

                        // Remember target so unexpected disconnects can auto-reconnect cleanly.
                        reconnect_target = Some(ReconnectTarget {
                            ticket: clean_ticket.clone(),
                            user_name: user_name.clone(),
                            color,
                            net_mode: net_mode.clone(),
                            mock_fl,
                            session_name: reconnect_target
                                .as_ref()
                                .map(|r| r.session_name.clone())
                                .unwrap_or_else(|| "Session".into()),
                        });
                        reconnect_due_at = None;
                        shutdown_net_only(&mut active_net).await;
                        ckpt_store.reset_base();
                        ckpt_store.clear_quarantine();
                        tracked_manifests.clear();
                        local_offered_chunks.clear();
                        next_ckpt_rev = 1;
                        last_synced_notes.clear();
                        last_shared_flp_hash = None;
                        last_seen_flp_mtime = None;

                        if !mock_fl && !are_scripts_installed(None) {
                            let _ = install_and_provision(None, Some(&daemon_port), Some(&fl_port), true);
                        }

                        if !ensure_session_bridge(
                            &mut bridge,
                            &mut bridge_is_mock,
                            mock_fl,
                            &daemon_port,
                            &fl_port,
                            &view,
                        ) {
                            repaint();
                            continue;
                        }

                        active_join_gen = active_join_gen.wrapping_add(1);
                        let gen_id = active_join_gen;
                        join_in_flight = true;
                        {
                            let mut v = view.lock().unwrap();
                            v.error_banner = None;
                            v.status_banner = Some(format!(
                                "Connecting to \"{}\"...",
                                parsed.session_name
                            ));
                        }
                        repaint();

                        let journal_path = session_journal_path("guest", &parsed.host_id_hex());
                        let j_tx = join_done_tx.clone();
                        tokio::spawn(async move {
                            let res = SessionClient::connect(
                                &parsed,
                                ClientConfig {
                                    name: user_name,
                                    color,
                                    fl_version: reported_fl_version,
                                    net_mode,
                                    journal_path: Some(journal_path.clone()),
                                },
                            )
                            .await;
                            let _ = j_tx.send(JoinWorkerOutcome {
                                gen_id,
                                parsed,
                                clean_ticket,
                                journal_path,
                                result: res,
                            });
                        });
                    }
                    UiAction::Disconnect => {
                        join_in_flight = false;
                        active_join_gen = active_join_gen.wrapping_add(1);
                        active_session_gen.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        live_sync_armed = false;
                        reconnect_target = None;
                        reconnect_attempt = 0;
                        reconnect_due_at = None;
                        shutdown_net_only(&mut active_net).await;
                        ckpt_store.clear_quarantine();
                        tracked_manifests.clear();
                        local_offered_chunks.clear();
                        last_synced_notes.clear();
                        last_shared_flp_hash = None;
                        last_seen_flp_mtime = None;
                        restore_ambient_live_bridge(
                            &mut bridge,
                            &mut bridge_is_mock,
                            &daemon_port,
                            &fl_port,
                            &view,
                        );
                        {
                            let mut v = view.lock().unwrap();
                            v.mode = SessionMode::Idle;
                            v.editor_ticket = None;
                            v.readonly_ticket = None;
                            v.peers.clear();
                            v.baton_holder = None;
                            v.active_session_id = None;
                            v.awaiting_project_load = false;
                            v.quarantined_checkpoints.clear();
                            v.pending_notes.clear();
                            v.assets.clear();
                            v.channel_names.clear();
                            v.mixer_names.clear();
                            v.pattern_names.clear();
                            v.checkpoint_history.clear();
                            v.status_banner = None;
                            v.error_banner = None;
                            v.push_log("Left session.");
                        }
                        spawn_session_probes(&view, &repaint);
                        repaint();
                    }
                    UiAction::ArmLiveSyncOnCurrentProject => {
                        if matches!(active_net, ActiveNet::Client(_)) && !live_sync_armed {
                            live_sync_armed = true;
                            {
                                let mut v = view.lock().unwrap();
                                v.awaiting_project_load = false;
                                v.push_log("Live sync enabled for currently open FL project.");
                            }
                            if let ActiveNet::Client(c) = &active_net {
                                let _ = c.cmd_tx.send(ClientCommand::RequestSnapshot);
                            }
                            repaint();
                        }
                    }
                    UiAction::SetShareSolo(enabled) => {
                        let mut v = view.lock().unwrap();
                        v.share_solo = enabled;
                        v.push_log(if enabled {
                            "Shared Solo enabled — soloing tracks now syncs with peers."
                        } else {
                            "Local Solo mode — soloing tracks stays private on your machine."
                        });
                        repaint();
                    }
                    UiAction::AcquireBaton => match &active_net {
                        ActiveNet::Host(h) => {
                            let _ = h.cmd_tx.send(HostCommand::AcquireBaton);
                        }
                        ActiveNet::Client(c) => {
                            let _ = c.cmd_tx.send(ClientCommand::AcquireBaton);
                        }
                        ActiveNet::None => {}
                    },
                    UiAction::ReleaseBaton => match &active_net {
                        ActiveNet::Host(h) => {
                            let _ = h.cmd_tx.send(HostCommand::ReleaseBaton);
                        }
                        ActiveNet::Client(c) => {
                            let _ = c.cmd_tx.send(ClientCommand::ReleaseBaton);
                        }
                        ActiveNet::None => {}
                    },
                    UiAction::UndoMyEdit => {
                        match &active_net {
                            ActiveNet::Host(h) => { let _ = h.cmd_tx.send(HostCommand::LocalUndo); }
                            ActiveNet::Client(c) => { let _ = c.cmd_tx.send(ClientCommand::RequestUndo); }
                            ActiveNet::None => {}
                        }
                    }
                    UiAction::CommitCheckpoint { flp_path, summary } => {
                        // Safety invariant: forbid publishing checkpoints while unapplied remote notes remain.
                        let has_pending = !view.lock().unwrap().pending_notes.is_empty();
                        if has_pending {
                            let mut v = view.lock().unwrap();
                            v.error_banner = Some(
                                "Apply waiting Piano Roll notes before sharing a saved .flp file.".into(),
                            );
                            repaint();
                            continue;
                        }
                        let insp = inspect_flp_file(&flp_path).ok();
                        let req_plugins = insp
                            .as_ref()
                            .map(|i| i.plugins.clone())
                            .unwrap_or_default();
                        let cur_mirror_rev = view.lock().unwrap().rev;
                        let parent_hash = last_head_checkpoint_hash;
                        match ckpt_store.commit_local_flp_portable(&flp_path, next_ckpt_rev, &summary) {
                            Ok(delta) => {
                                next_ckpt_rev += 1;
                                last_shared_flp_hash = Some(delta.new_hash);
                                last_head_checkpoint_hash = Some(delta.new_hash);
                                if insp.is_some() {
                                    last_approved_inspection = insp;
                                }
                                last_seen_flp_mtime =
                                    file_mtime(&flp_path).map(|t| (flp_path.clone(), t));
                                match &active_net {
                                    ActiveNet::Host(h) => {
                                        let _ = h.cmd_tx.send(HostCommand::CommitCheckpoint {
                                            checkpoint_rev: delta.checkpoint_rev,
                                            base_hash: delta.base_hash,
                                            parent_hash,
                                            mirror_rev: cur_mirror_rev,
                                            new_hash: delta.new_hash,
                                            uncompressed_size: delta.uncompressed_size,
                                            summary: delta.summary.clone(),
                                            required_plugins: req_plugins,
                                            payload: delta.payload,
                                        });
                                    }
                                    ActiveNet::Client(c) => {
                                        let _ = c.cmd_tx.send(ClientCommand::CommitCheckpoint {
                                            checkpoint_rev: delta.checkpoint_rev,
                                            base_hash: delta.base_hash,
                                            parent_hash,
                                            mirror_rev: cur_mirror_rev,
                                            new_hash: delta.new_hash,
                                            uncompressed_size: delta.uncompressed_size,
                                            summary: delta.summary.clone(),
                                            required_plugins: req_plugins,
                                            payload: delta.payload,
                                        });
                                    }
                                    ActiveNet::None => {}
                                }
                                let mut v = view.lock().unwrap();
                                let fname = flp_path
                                    .file_name()
                                    .and_then(|n| n.to_str())
                                    .unwrap_or("project.flp")
                                    .to_string();
                                v.active_project_path = Some(flp_path.clone());
                                v.prefs.set_project(Some(flp_path.clone()));
                                if let Some(sid) = v.active_session_id.clone()
                                    && let Some(s) = v
                                        .prefs
                                        .previous_sessions
                                        .iter_mut()
                                        .find(|s| s.id == sid)
                                    {
                                        s.project_path = Some(flp_path);
                                    }
                                v.prefs.save(&data_root);
                                v.error_banner = None;
                                v.status_banner =
                                    Some(format!("Shared \"{fname}\" with everyone."));
                                v.checkpoint_history.push(CheckpointHistoryEntry {
                                    rev: delta.checkpoint_rev,
                                    author_name: "You".into(),
                                    summary: delta.summary.clone(),
                                    is_fork: false,
                                    diff_summary: None,
                                });
                                if v.checkpoint_history.len() > 16 {
                                    v.checkpoint_history.remove(0);
                                }
                                v.push_log(format!("Shared project update: {}", delta.summary));
                            }
                            Err(err) => {
                                view.lock().unwrap().error_banner =
                                    Some(format!("Could not share .flp file: {err}"));
                            }
                        }
                        repaint();
                    }
                    UiAction::ApproveCheckpoint {
                        author_id,
                        checkpoint_rev,
                        expected_hash,
                        dest_path,
                        open_in_fl,
                    } => {
                        let q_opt = {
                            let mut v = view.lock().unwrap();
                            if let Some(pos) = v.quarantined_checkpoints.iter().position(|c| {
                                c.author_id == author_id
                                    && c.quarantined.checkpoint_rev == checkpoint_rev
                                    && c.quarantined.hash == expected_hash
                            }) {
                                Some((pos, v.quarantined_checkpoints.remove(pos)))
                            } else {
                                v.error_banner = Some(
                                    "A newer project update arrived while choosing a file — please review the updated card and click Save again.".into(),
                                );
                                None
                            }
                        };
                        if let Some((orig_pos, item)) = q_opt {
                            // Enforce verified FL Studio >= 26.2 compatibility before auto-opening received `.flp` files.
                            if open_in_fl {
                                let verified_fl = {
                                    let v = view.lock().unwrap();
                                    if v.fl_connected {
                                        v.fl_version.clone()
                                    } else {
                                        detect_installed_fl_version(v.prefs.fl_studio_path.as_deref())
                                            .or_else(|| v.fl_version.clone())
                                    }
                                };
                                let incompatible = match &verified_fl {
                                    Some(ver) if !is_fl_version_supported(ver) => Some(format!(
                                        "Blocked opening shared .flp: your FL Studio ({ver}) is older than 2026.2. Update FL Studio or use 'Save Copy...'."
                                    )),
                                    None => Some(
                                        "Open FL Studio 2026.2+ once (or use 'Save Copy...') so FLMP can verify your FL Studio version before opening shared projects.".into(),
                                    ),
                                    Some(_) => None,
                                };
                                if let Some(msg) = incompatible {
                                    let mut v = view.lock().unwrap();
                                    let pos = orig_pos.min(v.quarantined_checkpoints.len());
                                    v.quarantined_checkpoints.insert(pos, item);
                                    v.error_banner = Some(msg);
                                    repaint();
                                    continue;
                                }
                            }
                            let approved_hash = item.quarantined.hash;
                            match ckpt_store.approve_quarantined(&item.quarantined, dest_path.as_deref()) {
                                Ok(saved) => {
                                    let should_link = open_in_fl
                                        || view.lock().unwrap().active_project_path.is_none();
                                    if should_link {
                                        last_synced_notes.clear();
                                        last_shared_flp_hash = Some(approved_hash);
                                        last_head_checkpoint_hash = Some(approved_hash);
                                        if let Ok(insp) = inspect_flp_file(&saved) {
                                            last_approved_inspection = Some(insp);
                                        }
                                        last_seen_flp_mtime =
                                            file_mtime(&saved).map(|t| (saved.clone(), t));
                                    }
                                    let fl_path_opt = {
                                        let mut v = view.lock().unwrap();
                                        if should_link {
                                            v.active_project_path = Some(saved.clone());
                                            v.prefs.set_project(Some(saved.clone()));
                                            if let Some(sid) = v.active_session_id.clone()
                                                && let Some(s) = v
                                                    .prefs
                                                    .previous_sessions
                                                    .iter_mut()
                                                    .find(|s| s.id == sid)
                                            {
                                                s.project_path = Some(saved.clone());
                                            }
                                            v.prefs.save(&data_root);
                                        }
                                        let fname = saved
                                            .file_name()
                                            .and_then(|n| n.to_str())
                                            .unwrap_or("project.flp");
                                        v.error_banner = None;
                                        v.status_banner = Some(if open_in_fl {
                                            format!("Saved \"{fname}\" and opening in FL Studio...")
                                        } else {
                                            format!("Saved copy \"{fname}\"")
                                        });
                                        v.push_log(format!("Saved project file -> {}", saved.display()));
                                        v.prefs.fl_studio_path.clone()
                                    };
                                    if open_in_fl {
                                        live_sync_armed = true;
                                        auto_save_hold_until =
                                            Instant::now() + Duration::from_secs(6);
                                        view.lock().unwrap().awaiting_project_load = false;
                                        if let ActiveNet::Client(c) = &active_net {
                                            let _ = c.cmd_tx.send(ClientCommand::RequestSnapshot);
                                        }
                                        let saved_c = saved.clone();
                                        let view_c = view.clone();
                                        let repaint_c = repaint.clone();
                                        tokio::task::spawn_blocking(move || {
                                            if let Some(fl_p) = fl_path_opt.or_else(detect_fl_studio_path)
                                                && let Err(err) = launch_fl_studio(&fl_p, Some(&saved_c)) {
                                                    view_c.lock().unwrap().error_banner = Some(format!(
                                                        "Saved .flp, but could not auto-open FL Studio: {err}"
                                                    ));
                                                    repaint_c();
                                                }
                                        });
                                    }
                                }
                                Err(err) => {
                                    let mut v = view.lock().unwrap();
                                    let pos = orig_pos.min(v.quarantined_checkpoints.len());
                                    v.quarantined_checkpoints.insert(pos, item);
                                    v.error_banner =
                                        Some(format!("Could not save project file (safety backup preserved): {err}"));
                                }
                            }
                        }
                        repaint();
                    }
                    UiAction::DismissCheckpoint {
                        author_id,
                        checkpoint_rev,
                        expected_hash,
                    } => {
                        let mut v = view.lock().unwrap();
                        if let Some(pos) = v.quarantined_checkpoints.iter().position(|c| {
                            c.author_id == author_id
                                && c.quarantined.checkpoint_rev == checkpoint_rev
                                && c.quarantined.hash == expected_hash
                        }) {
                            let item = v.quarantined_checkpoints.remove(pos);
                            let still_referenced = v
                                .quarantined_checkpoints
                                .iter()
                                .any(|c| c.quarantined.hash == item.quarantined.hash);
                            if !still_referenced {
                                ckpt_store.dismiss_quarantined(&item.quarantined);
                            }
                            v.push_log("Dismissed incoming project version.");
                        }
                        repaint();
                    }
                    UiAction::ClearErrorBanner => {
                        view.lock().unwrap().error_banner = None;
                        repaint();
                    }
                    UiAction::ClearStatusBanner => {
                        view.lock().unwrap().status_banner = None;
                        repaint();
                    }
                    UiAction::PushActiveNotes => {
                        if let Some(b) = &bridge {
                            let (pat, ch, fl_path) = {
                                let v = view.lock().unwrap();
                                (
                                    v.current_pattern,
                                    v.current_channel,
                                    v.prefs.fl_studio_path.clone(),
                                )
                            };
                            auto_note_suppress_until = Instant::now() + Duration::from_millis(1800);
                            let cmd_tx = b.cmd_tx.clone();
                            let pr_dir_c = pr_dir.clone();
                            let lock = note_sync_lock.clone();
                            let done_tx = note_done_tx.clone();
                            let worker_gen =
                                active_session_gen.load(std::sync::atomic::Ordering::Relaxed);
                            let gen_ref = active_session_gen.clone();
                            tokio::spawn(async move {
                                let _guard = lock.lock().await;
                                if gen_ref.load(std::sync::atomic::Ordering::Relaxed) != worker_gen
                                {
                                    return;
                                }
                                let res = focus_and_run_note_sync_tx(
                                    &cmd_tx,
                                    fl_path.as_deref(),
                                    &pr_dir_c,
                                    pat,
                                    ch,
                                    None,
                                    None,
                                )
                                .await;
                                let _ = done_tx.send(NoteWorkerOutcome::ReadLocal {
                                    session_gen: worker_gen,
                                    pattern: pat,
                                    channel: ch,
                                    manual: true,
                                    result: res.map_err(|e| e.to_string()),
                                });
                            });
                        }
                    }
                    UiAction::RetryPendingNotes => {
                        if let Some(b) = &bridge {
                            let (pending, fl_path) = {
                                let v = view.lock().unwrap();
                                (
                                    v.pending_notes
                                        .iter()
                                        .map(|(&k, batch)| (k, batch.clone()))
                                        .collect::<Vec<_>>(),
                                    v.prefs.fl_studio_path.clone(),
                                )
                            };
                            if !pending.is_empty() {
                                auto_note_suppress_until =
                                    Instant::now() + Duration::from_millis(1800);
                                let cmd_tx = b.cmd_tx.clone();
                                let pr_dir_c = pr_dir.clone();
                                let lock = note_sync_lock.clone();
                                let done_tx = note_done_tx.clone();
                                let worker_gen =
                                    active_session_gen.load(std::sync::atomic::Ordering::Relaxed);
                                let gen_ref = active_session_gen.clone();
                                tokio::spawn(async move {
                                    let _guard = lock.lock().await;
                                    let mut applied = Vec::new();
                                    let mut poisoned = Vec::new();
                                    for (idx, (key, batch)) in pending.into_iter().enumerate() {
                                        if gen_ref.load(std::sync::atomic::Ordering::Relaxed)
                                            != worker_gen
                                        {
                                            return;
                                        }
                                        let res = if idx == 0 {
                                            focus_and_run_note_sync_tx(
                                                &cmd_tx,
                                                fl_path.as_deref(),
                                                &pr_dir_c,
                                                batch.pattern,
                                                batch.channel,
                                                Some(&batch.notes),
                                                Some(batch.ppq),
                                            )
                                            .await
                                        } else {
                                            run_note_sync_with_sender(
                                                &cmd_tx,
                                                &pr_dir_c,
                                                batch.pattern,
                                                batch.channel,
                                                Some(&batch.notes),
                                                Some(batch.ppq),
                                                Duration::from_millis(1800),
                                            )
                                            .await
                                        };
                                        match res {
                                            Ok(Some(_)) => applied.push((key, batch.notes)),
                                            Ok(None) => {}
                                            Err(_) => poisoned.push(key),
                                        }
                                    }
                                    let _ = done_tx.send(NoteWorkerOutcome::AppliedPending {
                                        session_gen: worker_gen,
                                        manual: true,
                                        applied,
                                        poisoned,
                                    });
                                });
                            }
                        }
                    }
                    UiAction::ShareStem { file_path, target_plugin } => {
                        match cas.ingest_file(&file_path, true, target_plugin.clone()) {
                            Ok(manifest) => {
                                let offer = AssetOffer {
                                    file_hash: manifest.file_hash,
                                    file_name: manifest.file_name.clone(),
                                    total_bytes: manifest.total_bytes,
                                    is_stem: true,
                                    target_plugin: manifest.target_plugin.clone(),
                                    precompressed: manifest.precompressed,
                                    chunks: manifest.chunks.iter().map(|c| (c.hash, c.length)).collect(),
                                };
                                if !offer.is_valid() {
                                    view.lock().unwrap().error_banner = Some(
                                        "Only standard audio files (.wav, .flac, .ogg, .mp3, .m4a, .aiff) up to 256 MB can be shared.".into(),
                                    );
                                    repaint();
                                    continue;
                                }
                                for c in &manifest.chunks {
                                    local_offered_chunks.insert(c.hash);
                                }
                                tracked_manifests.insert(manifest.file_hash, manifest.clone());
                                match &active_net {
                                    ActiveNet::Host(h) => { let _ = h.cmd_tx.send(HostCommand::AnnounceAsset(offer)); }
                                    ActiveNet::Client(c) => { let _ = c.cmd_tx.send(ClientCommand::AnnounceAsset(offer)); }
                                    ActiveNet::None => {}
                                }
                                let mut v = view.lock().unwrap();
                                v.assets.push(AssetUiEntry {
                                    file_name: manifest.file_name.clone(),
                                    file_hash: manifest.file_hash,
                                    chunks_ready: manifest.chunks.len(),
                                    chunks_total: manifest.chunks.len(),
                                    materialized_path: Some(file_path),
                                });
                                v.push_log(format!("Shared frozen stem {} ({} chunks)", manifest.file_name, manifest.chunks.len()));
                            }
                            Err(err) => {
                                view.lock().unwrap().error_banner = Some(format!("Failed to ingest stem: {err}"));
                            }
                        }
                        repaint();
                    }
                }
            }
            Some(bevt) = recv_bridge(&mut bridge) => {
                match bevt {
                    BridgeEvent::FlConnected { api_version, fl_version, channel_count, mixer_track_count } => {
                        last_synced_notes.clear();
                        let supported = is_fl_version_supported(&fl_version);
                        fl_version_supported = supported;
                        {
                            let mut v = view.lock().unwrap();
                            v.fl_connected = true;
                            v.fl_version = Some(fl_version.clone());
                            v.fl_channels = channel_count;
                            v.fl_mixer_tracks = mixer_track_count;
                            if v.status_banner.as_deref().is_some_and(|s| {
                                s.starts_with("Opening ") || s.contains("opening in FL Studio")
                            }) {
                                v.status_banner = None;
                            }
                            if !supported {
                                v.error_banner = Some(format!(
                                    "FL Studio 2026.2 or newer is required for security (detected {fl_version}). Please update FL Studio."
                                ));
                            }
                            v.push_log(format!("FL Studio {fl_version} connected (API {api_version})"));
                        }
                        if supported
                            && let Some(b) = &bridge
                        {
                            match &active_net {
                                ActiveNet::Host(_) => b.request_full_sync(),
                                ActiveNet::Client(c) if live_sync_armed => {
                                    let _ = c.cmd_tx.send(ClientCommand::RequestSnapshot);
                                }
                                ActiveNet::Client(_) | ActiveNet::None => {}
                            }
                        }
                        repaint();
                    }
                    BridgeEvent::FlDisconnected => {
                        let mut v = view.lock().unwrap();
                        v.fl_connected = false;
                        v.push_log("FL Studio disconnected (waiting...)");
                        repaint();
                    }
                    BridgeEvent::LocalOps(ops) => {
                        if !fl_version_supported || !live_sync_armed {
                            continue;
                        }
                        let share_solo = {
                            let mut v = view.lock().unwrap();
                            record_names_from_ops(&mut v, &ops);
                            v.share_solo
                        };
                        let ops = filter_solo_ops(ops, share_solo);
                        match &active_net {
                            ActiveNet::Host(h) => {
                                if !host_seeded {
                                    host_seeded = true;
                                    let _ = h.cmd_tx.send(HostCommand::SeedState(ops));
                                } else if !ops.is_empty() {
                                    let _ = h.cmd_tx.send(HostCommand::LocalOps(ops));
                                }
                            }
                            ActiveNet::Client(c) => {
                                if !ops.is_empty() {
                                    let _ = c.cmd_tx.send(ClientCommand::ProposeOps(ops));
                                }
                            }
                            ActiveNet::None => {}
                        }
                    }
                    BridgeEvent::LocalPresence { focused_window, active_pattern, selected_channel, selected_mixer } => {
                        {
                            let mut v = view.lock().unwrap();
                            v.current_pattern = active_pattern;
                            v.current_channel = selected_channel;
                        }
                        match &active_net {
                            ActiveNet::Host(h) => {
                                let _ = h.cmd_tx.send(HostCommand::LocalPresence {
                                    focused_window: focused_window as i32,
                                    active_pattern,
                                    selected_channel,
                                    selected_mixer,
                                });
                            }
                            ActiveNet::Client(c) => {
                                let _ = c.cmd_tx.send(ClientCommand::SendPresence {
                                    focused_window: focused_window as i32,
                                    active_pattern,
                                    selected_channel,
                                    selected_mixer,
                                });
                            }
                            ActiveNet::None => {}
                        }
                        // If remote Piano Roll notes arrived while FL Studio wasn't focused, apply
                        // them in the background (with cooldown) once FL reports an active window.
                        if !matches!(active_net, ActiveNet::None)
                            && live_sync_armed
                            && fl_version_supported
                            && focused_window >= 0
                            && last_presence_retry_at.elapsed() >= Duration::from_secs(3)
                            && let Some(b) = &bridge
                            && let Ok(guard) = note_sync_lock.clone().try_lock_owned()
                        {
                            let queued: Vec<((u16, u16), NoteBatch)> = {
                                let v = view.lock().unwrap();
                                v.pending_notes
                                    .iter()
                                    .map(|(&k, batch)| (k, batch.clone()))
                                    .collect()
                            };
                            if !queued.is_empty() && !is_mouse_button_down() {
                                last_presence_retry_at = Instant::now();
                                auto_note_suppress_until =
                                    Instant::now() + Duration::from_millis(1600);
                                let cmd_tx = b.cmd_tx.clone();
                                let pr_dir_c = pr_dir.clone();
                                let done_tx = note_done_tx.clone();
                                let worker_gen =
                                    active_session_gen.load(std::sync::atomic::Ordering::Relaxed);
                                let gen_ref = active_session_gen.clone();
                                tokio::spawn(async move {
                                    let _guard = guard;
                                    let mut applied = Vec::new();
                                    let mut poisoned = Vec::new();
                                    for (key, batch) in queued {
                                        if gen_ref.load(std::sync::atomic::Ordering::Relaxed)
                                            != worker_gen
                                        {
                                            return;
                                        }
                                        match run_note_sync_with_sender(
                                            &cmd_tx,
                                            &pr_dir_c,
                                            batch.pattern,
                                            batch.channel,
                                            Some(&batch.notes),
                                            Some(batch.ppq),
                                            Duration::from_millis(1200),
                                        )
                                        .await
                                        {
                                            Ok(Some(_)) => applied.push((key, batch.notes)),
                                            Ok(None) => {}
                                            Err(_) => poisoned.push(key),
                                        }
                                    }
                                    if !applied.is_empty() || !poisoned.is_empty() {
                                        let _ = done_tx.send(NoteWorkerOutcome::AppliedPending {
                                            session_gen: worker_gen,
                                            manual: false,
                                            applied,
                                            poisoned,
                                        });
                                    }
                                });
                            }
                        }
                    }
                    BridgeEvent::LocalPianoRollDirty { pattern, channel } => {
                        let can_auto_sync = !matches!(active_net, ActiveNet::None)
                            && live_sync_armed
                            && fl_version_supported
                            && view.lock().unwrap().can_edit()
                            && Instant::now() >= auto_note_suppress_until;
                        if can_auto_sync
                            && let Some(b) = &bridge
                            && let Ok(guard) = note_sync_lock.clone().try_lock_owned()
                        {
                            auto_note_suppress_until = Instant::now() + Duration::from_millis(1200);
                            let cmd_tx = b.cmd_tx.clone();
                            let pr_dir_c = pr_dir.clone();
                            let done_tx = note_done_tx.clone();
                            let worker_gen =
                                active_session_gen.load(std::sync::atomic::Ordering::Relaxed);
                            let gen_ref = active_session_gen.clone();
                            tokio::spawn(async move {
                                let _guard = guard;
                                let wait_start = Instant::now();
                                while is_mouse_button_down()
                                    && wait_start.elapsed() < Duration::from_millis(1500)
                                {
                                    tokio::time::sleep(Duration::from_millis(50)).await;
                                }
                                if gen_ref.load(std::sync::atomic::Ordering::Relaxed) != worker_gen
                                {
                                    return;
                                }
                                if !is_mouse_button_down() {
                                    let res = run_note_sync_with_sender(
                                        &cmd_tx,
                                        &pr_dir_c,
                                        pattern,
                                        channel,
                                        None,
                                        None,
                                        Duration::from_millis(1300),
                                    )
                                    .await;
                                    let _ = done_tx.send(NoteWorkerOutcome::ReadLocal {
                                        session_gen: worker_gen,
                                        pattern,
                                        channel,
                                        manual: false,
                                        result: res.map_err(|e| e.to_string()),
                                    });
                                }
                            });
                        }
                    }
                }
            }
            Some(nevt) = recv_net(&mut active_net) => {
                match nevt {
                NetEvent::Host(hevt) => match hevt {
                    HostEvent::PeerJoined(info) => {
                        let mut v = view.lock().unwrap();
                        v.push_log(format!("{} joined ({:?})", info.name, info.role));
                        v.peers.retain(|p| p.info.id != info.id);
                        v.peers.push(PeerUiEntry { info, presence: None });
                        repaint();
                    }
                    HostEvent::PeerLeft(id) => {
                        let mut v = view.lock().unwrap();
                        let name = v.peer_name(id);
                        v.peers.retain(|p| p.info.id != id);
                        v.push_log(format!("{name} left"));
                        repaint();
                    }
                    HostEvent::ApplyToLocalFl(ops) => {
                        let share_solo = {
                            let mut v = view.lock().unwrap();
                            record_names_from_ops(&mut v, &ops);
                            v.share_solo
                        };
                        let filtered = filter_solo_ops(ops, share_solo);
                        if !filtered.is_empty() && let Some(b) = &bridge {
                            b.apply_ops(filtered);
                        }
                    }
                    HostEvent::RemotePreview { op, .. } => {
                        if let Some(b) = &bridge { b.apply_ops(vec![op]); }
                    }
                    HostEvent::RemotePresence(pres) => {
                        let peer_bgr = {
                            let mut v = view.lock().unwrap();
                            let bgr = v
                                .peers
                                .iter()
                                .find(|p| p.info.id == pres.peer)
                                .map(|p| rgb_to_fl_bgr(p.info.color))
                                .unwrap_or(0x00FFAA55);
                            if let Some(entry) = v.peers.iter_mut().find(|p| p.info.id == pres.peer) {
                                entry.presence = Some(pres.clone());
                            }
                            bgr
                        };
                        if let Some(b) = &bridge {
                            b.highlight_peer(peer_bgr, pres.selected_channel as i16, pres.selected_mixer as i16, 1500);
                        }
                        repaint();
                    }
                    HostEvent::BatonChanged(holder) => {
                        let mut v = view.lock().unwrap();
                        v.baton_holder = holder;
                        repaint();
                    }
                    HostEvent::NotesCommitted { actor, batch, .. } => {
                        let my_id = view.lock().unwrap().my_peer_id;
                        if Some(actor) != my_id {
                            last_synced_notes.insert(
                                (batch.pattern, batch.channel),
                                normalize_notes_for_diff(&batch.notes),
                            );
                            auto_note_suppress_until =
                                Instant::now() + Duration::from_millis(1600);
                            let worker_gen =
                                active_session_gen.load(std::sync::atomic::Ordering::Relaxed);
                            spawn_incoming_note_apply(
                                &view,
                                &bridge,
                                &pr_dir,
                                &note_sync_lock,
                                &active_session_gen,
                                worker_gen,
                                &repaint,
                                actor,
                                batch,
                            );
                        }
                    }
                    HostEvent::CheckpointReceived {
                        checkpoint_rev, author, base_hash, parent_hash: _, mirror_rev: _, is_fork, new_hash, uncompressed_size, summary, required_plugins: _, payload
                    } => {
                        let plugins_snap = installed_plugins.lock().unwrap().clone();
                        handle_incoming_checkpoint(
                            &view, &ckpt_store, &plugins_snap, last_approved_inspection.as_ref(),
                            checkpoint_rev, author, base_hash, is_fork, new_hash, uncompressed_size, summary, payload,
                        );
                        repaint();
                    }
                    HostEvent::AssetAvailable { offer, .. } => {
                        let missing = track_remote_asset(&view, &cas, &mut tracked_manifests, offer);
                        if let ActiveNet::Host(h) = &active_net {
                            for hash in missing {
                                let _ = h.cmd_tx.send(HostCommand::RequestChunk { hash });
                            }
                        }
                        repaint();
                    }
                    HostEvent::ChunkRequested { hash } => {
                        if local_offered_chunks.contains(&hash)
                            && let Ok((compressed, raw_len, data)) = cas.encode_wire_chunk(&hash, false)
                            && let ActiveNet::Host(h) = &active_net
                        {
                            let _ = h.cmd_tx.send(HostCommand::SendCasChunk {
                                hash,
                                raw_len,
                                compressed,
                                data,
                            });
                        }
                    }
                    HostEvent::CasChunkReceived { hash, raw_len, compressed, data } => {
                        handle_received_chunk(&view, &cas, &tracked_manifests, hash, raw_len, compressed, &data);
                        repaint();
                    }
                    HostEvent::Committed { rev, root_hash, .. } => {
                        let mut v = view.lock().unwrap();
                        v.rev = rev;
                        v.root_hash_short = hex_short(&root_hash);
                        repaint();
                    }
                },
                NetEvent::Client(cevt) => match cevt {
                    ClientEvent::PeerJoined(info) => {
                        let mut v = view.lock().unwrap();
                        v.push_log(format!("{} joined ({:?})", info.name, info.role));
                        v.peers.retain(|p| p.info.id != info.id);
                        v.peers.push(PeerUiEntry { info, presence: None });
                        repaint();
                    }
                    ClientEvent::PeerLeft(id) => {
                        let mut v = view.lock().unwrap();
                        let name = v.peer_name(id);
                        v.peers.retain(|p| p.info.id != id);
                        v.push_log(format!("{name} left"));
                        repaint();
                    }
                    ClientEvent::ApplyToLocalFl(ops) => {
                        let share_solo = {
                            let mut v = view.lock().unwrap();
                            record_names_from_ops(&mut v, &ops);
                            v.share_solo
                        };
                        if live_sync_armed && fl_version_supported && let Some(b) = &bridge {
                            let filtered = filter_solo_ops(ops, share_solo);
                            if !filtered.is_empty() {
                                b.apply_ops(filtered);
                            }
                        }
                    }
                    ClientEvent::RemotePreview { op, .. } => {
                        if live_sync_armed && fl_version_supported && let Some(b) = &bridge {
                            b.apply_ops(vec![op]);
                        }
                    }
                    ClientEvent::RemotePresence(pres) => {
                        let peer_bgr = {
                            let mut v = view.lock().unwrap();
                            let bgr = v
                                .peers
                                .iter()
                                .find(|p| p.info.id == pres.peer)
                                .map(|p| rgb_to_fl_bgr(p.info.color))
                                .unwrap_or(0x0055AAFF);
                            if let Some(entry) = v.peers.iter_mut().find(|p| p.info.id == pres.peer) {
                                entry.presence = Some(pres.clone());
                            }
                            bgr
                        };
                        if let Some(b) = &bridge {
                            b.highlight_peer(peer_bgr, pres.selected_channel as i16, pres.selected_mixer as i16, 1500);
                        }
                        repaint();
                    }
                    ClientEvent::BatonChanged(holder) => {
                        view.lock().unwrap().baton_holder = holder;
                        repaint();
                    }
                    ClientEvent::NotesCommitted { actor, batch, .. } => {
                        let my_id = view.lock().unwrap().my_peer_id;
                        if Some(actor) != my_id {
                            last_synced_notes.insert(
                                (batch.pattern, batch.channel),
                                normalize_notes_for_diff(&batch.notes),
                            );
                            if !live_sync_armed || !fl_version_supported {
                                let key = (batch.pattern, batch.channel);
                                let mut v = view.lock().unwrap();
                                if v.pending_notes.len() < MAX_PENDING_NOTE_PATTERNS
                                    || v.pending_notes.contains_key(&key)
                                {
                                    v.pending_notes.insert(key, batch);
                                }
                                repaint();
                            } else {
                                auto_note_suppress_until =
                                    Instant::now() + Duration::from_millis(1600);
                                let worker_gen =
                                    active_session_gen.load(std::sync::atomic::Ordering::Relaxed);
                                spawn_incoming_note_apply(
                                    &view,
                                    &bridge,
                                    &pr_dir,
                                    &note_sync_lock,
                                    &active_session_gen,
                                    worker_gen,
                                    &repaint,
                                    actor,
                                    batch,
                                );
                            }
                        }
                    }
                    ClientEvent::CheckpointReceived {
                        checkpoint_rev, author, base_hash, parent_hash: _, mirror_rev: _, is_fork, new_hash, uncompressed_size, summary, required_plugins: _, payload
                    } => {
                        let plugins_snap = installed_plugins.lock().unwrap().clone();
                        handle_incoming_checkpoint(
                            &view, &ckpt_store, &plugins_snap, last_approved_inspection.as_ref(),
                            checkpoint_rev, author, base_hash, is_fork, new_hash, uncompressed_size, summary, payload,
                        );
                        repaint();
                    }
                    ClientEvent::AssetAvailable { offer, .. } => {
                        let missing = track_remote_asset(&view, &cas, &mut tracked_manifests, offer);
                        if let ActiveNet::Client(c) = &active_net {
                            for hash in missing {
                                let _ = c.cmd_tx.send(ClientCommand::RequestChunk { hash });
                            }
                        }
                        repaint();
                    }
                    ClientEvent::ChunkRequested { hash } => {
                        if local_offered_chunks.contains(&hash)
                            && let Ok((compressed, raw_len, data)) = cas.encode_wire_chunk(&hash, false)
                            && let ActiveNet::Client(c) = &active_net
                        {
                            let _ = c.cmd_tx.send(ClientCommand::SendCasChunk {
                                hash,
                                raw_len,
                                compressed,
                                data,
                            });
                        }
                    }
                    ClientEvent::CasChunkReceived { hash, raw_len, compressed, data } => {
                        handle_received_chunk(&view, &cas, &tracked_manifests, hash, raw_len, compressed, &data);
                        repaint();
                    }
                    ClientEvent::OpRejected { reason, .. } => {
                        view.lock().unwrap().push_log(format!("Edit reverted: {reason}"));
                        repaint();
                    }
                    ClientEvent::Committed { rev, root_hash } => {
                        let mut v = view.lock().unwrap();
                        v.rev = rev;
                        v.root_hash_short = hex_short(&root_hash);
                        repaint();
                    }
                    ClientEvent::Disconnected(_) => {
                        active_net = ActiveNet::None;
                        active_session_gen.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        live_sync_armed = false;
                        ckpt_store.clear_quarantine();
                        tracked_manifests.clear();
                        local_offered_chunks.clear();
                        last_synced_notes.clear();
                        last_shared_flp_hash = None;
                        last_seen_flp_mtime = None;
                        if let Some(target) = &reconnect_target
                            && reconnect_attempt < MAX_RECONNECT_ATTEMPTS
                        {
                            reconnect_attempt += 1;
                            let delay_s = 1u64 << (reconnect_attempt - 1).min(3);
                            reconnect_due_at = Some(Instant::now() + Duration::from_secs(delay_s));
                            let mut v = view.lock().unwrap();
                            v.mode = SessionMode::Reconnecting {
                                session_name: target.session_name.clone(),
                                attempt: reconnect_attempt,
                            };
                            v.peers.clear();
                            v.baton_holder = None;
                            v.awaiting_project_load = false;
                            v.quarantined_checkpoints.clear();
                            v.pending_notes.clear();
                            v.assets.clear();
                            v.status_banner = Some(format!(
                                "Connection lost — reconnecting (attempt {}/{})...",
                                reconnect_attempt, MAX_RECONNECT_ATTEMPTS
                            ));
                            v.push_log(format!(
                                "Disconnected — auto-reconnecting in {delay_s}s (attempt {reconnect_attempt}/{MAX_RECONNECT_ATTEMPTS})."
                            ));
                            repaint();
                            continue;
                        }
                        reconnect_target = None;
                        reconnect_attempt = 0;
                        reconnect_due_at = None;
                        restore_ambient_live_bridge(
                            &mut bridge,
                            &mut bridge_is_mock,
                            &daemon_port,
                            &fl_port,
                            &view,
                        );
                        {
                            let mut v = view.lock().unwrap();
                            if let Some(sid) = v.active_session_id.take() {
                                v.session_online.insert(sid, SessionOnlineState::Offline);
                            }
                            v.mode = SessionMode::Idle;
                            v.peers.clear();
                            v.baton_holder = None;
                            v.awaiting_project_load = false;
                            v.quarantined_checkpoints.clear();
                            v.pending_notes.clear();
                            v.assets.clear();
                            v.error_banner = Some(
                                "Session ended by host. You can rejoin from Previous Sessions once they come back online.".into(),
                            );
                            v.push_log("Host ended the session.");
                        }
                        spawn_session_probes(&view, &repaint);
                        repaint();
                    }
                },
                }
            }
            Some(note_out) = note_done_rx.recv() => {
                let cur_gen = active_session_gen.load(std::sync::atomic::Ordering::Relaxed);
                match note_out {
                    NoteWorkerOutcome::ReadLocal {
                        session_gen,
                        pattern,
                        channel,
                        manual,
                        result,
                    } => {
                        if session_gen != cur_gen || matches!(active_net, ActiveNet::None) {
                            continue;
                        }
                        match result {
                            Ok(Some(batch)) => {
                                let norm = normalize_notes_for_diff(&batch.notes);
                                let changed =
                                    last_synced_notes.get(&(pattern, channel)) != Some(&norm);
                                if manual || changed {
                                    let count = batch.notes.len();
                                    last_synced_notes.insert((pattern, channel), norm);
                                    match &active_net {
                                        ActiveNet::Host(h) => {
                                            let _ = h.cmd_tx.send(HostCommand::ProposeNotes(batch));
                                        }
                                        ActiveNet::Client(c) => {
                                            let _ =
                                                c.cmd_tx.send(ClientCommand::ProposeNotes(batch));
                                        }
                                        ActiveNet::None => {}
                                    }
                                    let mut v = view.lock().unwrap();
                                    if manual {
                                        v.error_banner = None;
                                        v.status_banner = Some(format!(
                                            "Sent {count} Piano Roll notes (Pattern {pattern})"
                                        ));
                                    }
                                    v.push_log(format!(
                                        "Synced {count} Piano Roll notes (Pat {pattern}, Ch {channel})"
                                    ));
                                    repaint();
                                }
                            }
                            Ok(None) if manual => {
                                view.lock().unwrap().error_banner = Some(
                                    "Could not read Piano Roll notes — make sure FL Studio is open and connected.".into(),
                                );
                                repaint();
                            }
                            Ok(None) => {}
                            Err(err) if manual => {
                                view.lock().unwrap().error_banner =
                                    Some(format!("Note sync error: {err}"));
                                repaint();
                            }
                            Err(_) => {}
                        }
                    }
                    NoteWorkerOutcome::AppliedPending {
                        session_gen,
                        manual,
                        applied,
                        poisoned,
                    } => {
                        if session_gen != cur_gen || matches!(active_net, ActiveNet::None) {
                            continue;
                        }
                        for (key, notes) in &applied {
                            last_synced_notes.insert(*key, normalize_notes_for_diff(notes));
                        }
                        let mut v = view.lock().unwrap();
                        for (key, _) in &applied {
                            v.pending_notes.remove(key);
                        }
                        for key in &poisoned {
                            v.pending_notes.remove(key);
                        }
                        if manual {
                            if applied.is_empty() {
                                v.error_banner = Some(
                                    "Could not apply Piano Roll notes — make sure FL Studio is open.".into(),
                                );
                            } else {
                                v.error_banner = None;
                                v.push_log(format!(
                                    "Applied {} pending Piano Roll pattern(s).",
                                    applied.len()
                                ));
                            }
                        }
                        repaint();
                    }
                }
            }
            Some(joined) = join_done_rx.recv() => {
                if joined.gen_id != active_join_gen {
                    if let Ok(stale) = joined.result {
                        stale.shutdown().await;
                    }
                    continue;
                }
                join_in_flight = false;
                let parsed = joined.parsed;
                let clean_ticket = joined.clean_ticket;
                let journal_path = joined.journal_path;
                match joined.result {
                    Ok(client) => {
                        let session_id = parsed.host_id_hex();
                        let host_name = client
                            .initial_peers
                            .iter()
                            .find(|p| p.role == Role::Host)
                            .map(|p| p.name.clone())
                            .unwrap_or_else(|| "Host".into());
                        active_session_gen.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let init_ops = client.initial_ops.clone();
                        let init_notes = client.initial_notes.clone();
                        last_head_checkpoint_hash = client.initial_head_checkpoint_hash;
                        let (already_fl_connected, has_known_project) = {
                            let mut v = view.lock().unwrap();
                            let prev_proj = v
                                .prefs
                                .previous_sessions
                                .iter()
                                .find(|s| s.id == session_id)
                                .and_then(|s| s.project_path.clone())
                                .filter(|p| p.is_file());
                            let known = prev_proj.is_some();
                            if let Some(p) = &prev_proj {
                                last_approved_inspection = inspect_flp_file(p).ok();
                            }
                            v.mode = SessionMode::Joined {
                                session_name: client.session_name.clone(),
                            };
                            v.my_peer_id = Some(client.peer_info.id);
                            v.my_role = Some(client.peer_info.role);
                            v.editor_ticket = None;
                            v.readonly_ticket = None;
                            v.baton_holder = client.initial_baton;
                            v.peers = client
                                .initial_peers
                                .iter()
                                .cloned()
                                .map(|info| PeerUiEntry {
                                    info,
                                    presence: None,
                                })
                                .collect();
                            for nb in init_notes {
                                let k = (nb.pattern, nb.channel);
                                last_synced_notes.insert(k, normalize_notes_for_diff(&nb.notes));
                                if v.pending_notes.len() < MAX_PENDING_NOTE_PATTERNS {
                                    v.pending_notes.insert(k, nb);
                                }
                            }
                            v.last_journal_path = Some(journal_path.clone());
                            if let Some(p) = &prev_proj {
                                last_shared_flp_hash = valid_flp_blake3(p);
                                last_seen_flp_mtime = file_mtime(p).map(|t| (p.clone(), t));
                            }
                            v.active_project_path = prev_proj.clone();
                            v.active_session_id = Some(session_id.clone());
                            v.awaiting_project_load = !(known || bridge_is_mock);
                            record_names_from_ops(&mut v, &init_ops);
                            v.session_online
                                .insert(session_id.clone(), SessionOnlineState::Online);
                            v.prefs.upsert_session(CachedSession {
                                id: session_id,
                                session_name: client.session_name.clone(),
                                was_host: false,
                                host_name,
                                project_path: prev_proj,
                                invite_ticket: Some(clean_ticket),
                                host_credentials: None,
                                journal_path: Some(journal_path),
                                internet_mode: parsed.has_relays(),
                                last_active_unix_s: now_unix_s(),
                            });
                            v.prefs.save(&data_root);
                            v.error_banner = None;
                            v.status_banner = None;
                            v.push_log(format!("Joined \"{}\"", client.session_name));
                            (v.fl_connected, known)
                        };
                        live_sync_armed = has_known_project || bridge_is_mock;
                        reconnect_attempt = 0;
                        reconnect_due_at = None;
                        if let Some(t) = &mut reconnect_target {
                            t.session_name = client.session_name.clone();
                        }
                        if live_sync_armed
                            && already_fl_connected
                            && fl_version_supported
                            && let Some(b) = &bridge
                        {
                            b.apply_ops(init_ops);
                        }
                        active_net = ActiveNet::Client(client);
                    }
                    Err(err) => {
                        let session_id = parsed.host_id_hex();
                        let fatal_reject = matches!(err, flmp_net::NetError::Rejected(_));
                        if !fatal_reject
                            && reconnect_attempt > 0
                            && reconnect_attempt < MAX_RECONNECT_ATTEMPTS
                            && let Some(target) = &reconnect_target
                        {
                            reconnect_attempt += 1;
                            let delay_s = 1u64 << (reconnect_attempt - 1).min(3);
                            reconnect_due_at = Some(Instant::now() + Duration::from_secs(delay_s));
                            let mut v = view.lock().unwrap();
                            v.mode = SessionMode::Reconnecting {
                                session_name: target.session_name.clone(),
                                attempt: reconnect_attempt,
                            };
                            v.status_banner = Some(format!(
                                "Host unreachable — retrying in {delay_s}s ({}/{})...",
                                reconnect_attempt, MAX_RECONNECT_ATTEMPTS
                            ));
                        } else {
                            reconnect_target = None;
                            reconnect_attempt = 0;
                            reconnect_due_at = None;
                            let mut v = view.lock().unwrap();
                            v.mode = SessionMode::Idle;
                            v.status_banner = None;
                            v.session_online
                                .insert(session_id, SessionOnlineState::Offline);
                            v.error_banner = Some(match err {
                                flmp_net::NetError::Rejected(reason) => {
                                    format!("Host declined join: {reason}")
                                }
                                flmp_net::NetError::Connect(msg)
                                    if msg.contains("requires Internet mode") =>
                                {
                                    "This invite requires enabling 'Allow friends on other networks (Internet)'.".into()
                                }
                                _ => "Could not reach that session — the host may be offline.".into(),
                            });
                        }
                    }
                }
                repaint();
            }
                _ = status_tick.tick() => {
                    if let Some(due) = reconnect_due_at
                        && Instant::now() >= due
                        && !join_in_flight
                        && let Some(target) = reconnect_target.clone()
                    {
                        reconnect_due_at = None;
                        let _ = self_tx.send(UiAction::JoinSession {
                            ticket: target.ticket,
                            user_name: target.user_name,
                            color: target.color,
                            net_mode: target.net_mode,
                            mock_fl: target.mock_fl,
                        });
                    }
                    if matches!(active_net, ActiveNet::None) && reconnect_due_at.is_none() {
                        let view_c = view.clone();
                        let dp = daemon_port.clone();
                        let fp = fl_port.clone();
                        let repaint_c = repaint.clone();
                        let live = bridge.is_some() && !bridge_is_mock;
                        tokio::task::spawn_blocking(move || {
                            refresh_local_status(&view_c, &dp, &fp, live);
                            repaint_c();
                        });
                    }
                }
                _ = probe_tick.tick() => {
                    if matches!(active_net, ActiveNet::None) {
                        spawn_session_probes(&view, &repaint);
                    }
                }
                _ = flp_watch_tick.tick() => {
                    if !matches!(active_net, ActiveNet::None)
                        && live_sync_armed
                        && Instant::now() >= auto_save_hold_until
                    {
                        let candidate = {
                            let v = view.lock().unwrap();
                            if v.can_edit() && v.pending_notes.is_empty() {
                                v.active_project_path.clone()
                            } else {
                                None
                            }
                        };
                        if let Some(active_flp) = candidate {
                            // Also detect FL Studio's "Save new version" (`Save As` in the same folder).
                            let flp_path = find_newer_sibling_flp(&active_flp, last_seen_flp_mtime.as_ref().map(|(_, t)| *t))
                                .unwrap_or(active_flp);
                            if let Some(mtime) = file_mtime(&flp_path) {
                                let settled = mtime
                                    .elapsed()
                                    .unwrap_or_default()
                                    >= Duration::from_millis(650);
                                if settled
                                    && last_seen_flp_mtime.as_ref()
                                        != Some(&(flp_path.clone(), mtime))
                                {
                                    last_seen_flp_mtime = Some((flp_path.clone(), mtime));
                                    if let Some(hash) = valid_flp_blake3(&flp_path)
                                        && Some(hash) != last_shared_flp_hash {
                                            let summary = flp_path
                                                .file_name()
                                                .and_then(|n| n.to_str())
                                                .unwrap_or("Updated project.flp")
                                                .to_string();
                                            let _ = self_tx.send(UiAction::CommitCheckpoint {
                                                flp_path,
                                                summary,
                                            });
                                        }
                                }
                            }
                        }
                    }
                }
        }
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
            let _ = std::fs::write(pr_dir.join("(FLMP notes).pyscript"), pr);
        }
    }
}

fn spawn_session_probes(view: &Arc<Mutex<SessionView>>, repaint: &Arc<dyn Fn() + Send + Sync>) {
    let (entries, allow_relays): (Vec<(String, InviteTicket)>, bool) = {
        let mut v = view.lock().unwrap();
        if v.probing_sessions {
            return;
        }
        let allow_relays = v.prefs.internet_mode;
        let mut to_probe = Vec::new();
        for s in &v.prefs.previous_sessions {
            if !s.was_host
                && let Some(raw) = &s.invite_ticket
                && let Ok(t) = InviteTicket::decode(raw)
            {
                to_probe.push((s.id.clone(), t));
            }
        }
        if to_probe.is_empty() {
            return;
        }
        v.probing_sessions = true;
        for (id, _) in &to_probe {
            v.session_online
                .entry(id.clone())
                .or_insert(SessionOnlineState::Checking);
        }
        (to_probe, allow_relays)
    };

    let view_c = view.clone();
    let repaint_c = repaint.clone();
    tokio::spawn(async move {
        let results =
            probe_tickets_online(entries, Duration::from_millis(1800), allow_relays).await;
        {
            let mut v = view_c.lock().unwrap();
            for (id, online) in results {
                v.session_online.insert(
                    id,
                    if online {
                        SessionOnlineState::Online
                    } else {
                        SessionOnlineState::Offline
                    },
                );
            }
            v.probing_sessions = false;
        }
        repaint_c();
    });
}

async fn recv_bridge(bridge: &mut Option<BridgeHandle>) -> Option<BridgeEvent> {
    match bridge {
        Some(b) => b.evt_rx.recv().await,
        None => std::future::pending().await,
    }
}

async fn recv_net(net: &mut ActiveNet) -> Option<NetEvent> {
    match net {
        ActiveNet::Host(h) => h.evt_rx.recv().await.map(NetEvent::Host),
        ActiveNet::Client(c) => c.evt_rx.recv().await.map(NetEvent::Client),
        ActiveNet::None => std::future::pending().await,
    }
}

async fn shutdown_net_only(net: &mut ActiveNet) {
    match std::mem::replace(net, ActiveNet::None) {
        ActiveNet::Host(h) => h.shutdown().await,
        ActiveNet::Client(c) => c.shutdown().await,
        ActiveNet::None => {}
    }
}

fn try_open_ambient_live_bridge(daemon_port: &str, fl_port: &str) -> Option<BridgeHandle> {
    #[cfg(windows)]
    {
        if !are_scripts_installed(None) {
            return None;
        }
        let st = loopback_status(daemon_port, fl_port).ok()?;
        if !st.daemon_port_exists || !st.fl_port_exists {
            return None;
        }
        spawn_live_midi_bridge(daemon_port, fl_port).ok()
    }
    #[cfg(not(windows))]
    {
        // Publish CoreMIDI/ALSA virtual ports immediately when FLMP launches so FL Studio
        // always sees "FLMP Link" regardless of whether FL or a session starts first.
        spawn_live_midi_bridge(daemon_port, fl_port).ok()
    }
}

fn ensure_session_bridge(
    bridge: &mut Option<BridgeHandle>,
    bridge_is_mock: &mut bool,
    want_mock: bool,
    daemon_port: &str,
    fl_port: &str,
    view: &Arc<Mutex<SessionView>>,
) -> bool {
    if !want_mock && bridge.is_some() && !*bridge_is_mock {
        return true;
    }
    if let Some(old) = bridge.take() {
        old.shutdown();
    }
    view.lock().unwrap().fl_connected = false;
    match open_bridge_for_ui(want_mock, daemon_port, fl_port) {
        Ok(new_b) => {
            *bridge = Some(new_b);
            *bridge_is_mock = want_mock;
            true
        }
        Err(err) => {
            view.lock().unwrap().error_banner = Some(format!("MIDI bridge error: {err}"));
            false
        }
    }
}

fn restore_ambient_live_bridge(
    bridge: &mut Option<BridgeHandle>,
    bridge_is_mock: &mut bool,
    daemon_port: &str,
    fl_port: &str,
    view: &Arc<Mutex<SessionView>>,
) {
    if *bridge_is_mock {
        if let Some(old) = bridge.take() {
            old.shutdown();
        }
        *bridge_is_mock = false;
        view.lock().unwrap().fl_connected = false;
        *bridge = try_open_ambient_live_bridge(daemon_port, fl_port);
    } else if bridge.is_none() {
        *bridge = try_open_ambient_live_bridge(daemon_port, fl_port);
    }
}

fn open_bridge_for_ui(
    mock_fl: bool,
    daemon_port: &str,
    fl_port: &str,
) -> Result<BridgeHandle, String> {
    if mock_fl {
        let (handle, _, _) = spawn_mock_bridge("MockFL");
        return Ok(handle);
    }
    let _ = ensure_loopback(daemon_port, fl_port).map_err(|e| e.to_string())?;
    #[cfg(windows)]
    flmp_midi::bridge::wait_for_port(daemon_port, Duration::from_secs(3))
        .map_err(|e| e.to_string())?;
    spawn_live_midi_bridge(daemon_port, fl_port).map_err(|e| e.to_string())
}

fn refresh_local_status(
    view: &Arc<Mutex<SessionView>>,
    daemon_port: &str,
    fl_port: &str,
    #[cfg_attr(windows, allow(unused_variables))] live_bridge_active: bool,
) {
    let st = loopback_status(daemon_port, fl_port).ok();
    let scripts_ok = are_scripts_installed(None);
    let fl_running = is_fl_studio_running();
    let mut v = view.lock().unwrap();
    if let Some(s) = st {
        v.transport_available = s.transport_available;
        #[cfg(windows)]
        {
            v.loopback_ready = scripts_ok && s.daemon_port_exists && s.fl_port_exists;
        }
        #[cfg(not(windows))]
        {
            v.loopback_ready = scripts_ok && (live_bridge_active || s.fl_port_exists);
        }
    }
    v.fl_running = fl_running;
    if v.last_journal_path.is_none() {
        v.last_journal_path = latest_recovery_journal();
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_incoming_note_apply(
    view: &Arc<Mutex<SessionView>>,
    bridge: &Option<BridgeHandle>,
    pr_dir: &std::path::Path,
    note_sync_lock: &Arc<tokio::sync::Mutex<()>>,
    active_session_gen: &Arc<std::sync::atomic::AtomicU64>,
    worker_gen: u64,
    repaint: &Arc<dyn Fn() + Send + Sync>,
    actor: PeerId,
    batch: NoteBatch,
) {
    if !batch.is_valid() {
        return;
    }
    let key = (batch.pattern, batch.channel);
    let Some(b) = bridge else {
        let mut v = view.lock().unwrap();
        if v.pending_notes.len() < MAX_PENDING_NOTE_PATTERNS || v.pending_notes.contains_key(&key) {
            v.pending_notes.insert(key, batch);
        }
        repaint();
        return;
    };
    if is_mouse_button_down() {
        let mut v = view.lock().unwrap();
        if v.pending_notes.len() < MAX_PENDING_NOTE_PATTERNS || v.pending_notes.contains_key(&key) {
            v.pending_notes.insert(key, batch);
        }
        repaint();
        return;
    }

    let cmd_tx = b.cmd_tx.clone();
    let pr_dir_c = pr_dir.to_path_buf();
    let lock = note_sync_lock.clone();
    let gen_ref = active_session_gen.clone();
    let view_c = view.clone();
    let repaint_c = repaint.clone();
    tokio::spawn(async move {
        let _guard = lock.lock().await;
        if gen_ref.load(std::sync::atomic::Ordering::Relaxed) != worker_gen {
            return;
        }
        let outcome = if is_mouse_button_down() {
            Ok(None)
        } else {
            run_note_sync_with_sender(
                &cmd_tx,
                &pr_dir_c,
                batch.pattern,
                batch.channel,
                Some(&batch.notes),
                Some(batch.ppq),
                Duration::from_millis(1200),
            )
            .await
        };
        if gen_ref.load(std::sync::atomic::Ordering::Relaxed) != worker_gen {
            return;
        }
        let mut v = view_c.lock().unwrap();
        let who = v.peer_name(actor);
        match outcome {
            Ok(Some(_)) => {
                v.pending_notes.remove(&key);
                v.push_log(format!(
                    "Applied {} Piano Roll notes from {who} (Pat {}, Ch {})",
                    batch.notes.len(),
                    batch.pattern,
                    batch.channel
                ));
            }
            Ok(None) => {
                v.push_log(format!(
                    "Queued pending Piano Roll notes from {who} (Pat {}, Ch {}) — focus FL to apply",
                    batch.pattern, batch.channel
                ));
                if v.pending_notes.len() < MAX_PENDING_NOTE_PATTERNS
                    || v.pending_notes.contains_key(&key)
                {
                    v.pending_notes.insert(key, batch);
                }
            }
            Err(err) => {
                v.pending_notes.remove(&key);
                v.push_log(format!(
                    "Dropped invalid Piano Roll note batch from {who}: {err}"
                ));
            }
        }
        repaint_c();
    });
}

#[allow(clippy::too_many_arguments)]
fn handle_incoming_checkpoint(
    view: &Arc<Mutex<SessionView>>,
    ckpt_store: &CheckpointStore,
    installed_plugins: &BTreeSet<String>,
    prev_inspection: Option<&FlpInspection>,
    checkpoint_rev: u64,
    author: PeerId,
    base_hash: Option<[u8; 32]>,
    is_fork: bool,
    new_hash: [u8; 32],
    uncompressed_size: u64,
    summary: String,
    payload: Vec<u8>,
) {
    let delta = CheckpointDelta {
        checkpoint_rev,
        base_hash,
        new_hash,
        uncompressed_size,
        summary: summary.clone(),
        payload,
    };
    match ckpt_store.receive_into_quarantine(&delta) {
        Ok(q) => {
            let insp = inspect_flp_file(&q.quarantine_path).ok();
            let inspection_ok = insp.is_some();
            let plugins = insp.as_ref().map(|i| i.plugins.clone()).unwrap_or_default();
            let diff_summary = match (prev_inspection, insp.as_ref()) {
                (Some(prev), Some(next)) => diff_flp_inspections(prev, next).summary_line(),
                _ => None,
            };
            let preflight = insp
                .as_ref()
                .map(|i| preflight_check(i, installed_plugins, &samples_output_dir()))
                .unwrap_or_default();
            let mut v = view.lock().unwrap();
            let author_name = v.peer_name(author);
            // Deduplicate pending cards strictly by cryptographic `PeerId` (never by display name)
            // so one collaborator cannot overwrite or spoof another's project card.
            let mut removed = Vec::new();
            v.quarantined_checkpoints.retain(|old| {
                if old.author_id == author {
                    removed.push(old.quarantined.clone());
                    false
                } else {
                    true
                }
            });
            while v.quarantined_checkpoints.len() >= MAX_QUARANTINED_CARDS {
                let evicted = v.quarantined_checkpoints.remove(0);
                removed.push(evicted.quarantined);
            }
            for old_q in removed {
                let shared = old_q.hash == q.hash
                    || v.quarantined_checkpoints
                        .iter()
                        .any(|c| c.quarantined.hash == old_q.hash);
                if !shared {
                    ckpt_store.dismiss_quarantined(&old_q);
                }
            }
            v.push_log(format!(
                "Quarantined checkpoint #{} from {author_name} ({:.1} KiB{}, {} missing plugins)",
                q.checkpoint_rev,
                q.delta_bytes as f64 / 1024.0,
                if is_fork { ", FORK" } else { "" },
                preflight.missing_plugins.len()
            ));
            v.checkpoint_history.push(CheckpointHistoryEntry {
                rev: q.checkpoint_rev,
                author_name: author_name.clone(),
                summary: q.summary.clone(),
                is_fork,
                diff_summary: diff_summary.clone(),
            });
            if v.checkpoint_history.len() > 16 {
                v.checkpoint_history.remove(0);
            }
            v.quarantined_checkpoints.push(PendingCheckpointUi {
                author_id: author,
                author_name,
                quarantined: q,
                preflight,
                plugins,
                inspection_ok,
                is_fork,
                diff_summary,
            });
        }
        Err(err) => {
            view.lock().unwrap().error_banner = Some(format!(
                "Rejected corrupted checkpoint #{checkpoint_rev}: {err}"
            ));
        }
    }
}

fn find_newer_sibling_flp(active_flp: &Path, last_seen: Option<SystemTime>) -> Option<PathBuf> {
    let parent = active_flp.parent()?;
    let active_stem = active_flp.file_stem()?.to_str()?;
    let base_prefix = active_stem.split('_').next().unwrap_or(active_stem);
    if base_prefix.len() < 3 {
        return None;
    }
    let threshold = last_seen.unwrap_or(SystemTime::UNIX_EPOCH);
    let mut newest: Option<(SystemTime, PathBuf)> = None;
    for entry in std::fs::read_dir(parent).ok()?.flatten() {
        let p = entry.path();
        if p == active_flp || !p.extension().is_some_and(|e| e.eq_ignore_ascii_case("flp")) {
            continue;
        }
        let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if !stem.starts_with(base_prefix) {
            continue;
        }
        if let Ok(m) = entry.metadata().and_then(|m| m.modified())
            && m > threshold
            && m.elapsed().is_ok_and(|el| el <= Duration::from_secs(10))
            && newest.as_ref().is_none_or(|(prev_m, _)| m > *prev_m)
        {
            newest = Some((m, p));
        }
    }
    newest.map(|(_, p)| p)
}

fn track_remote_asset(
    view: &Arc<Mutex<SessionView>>,
    cas: &CasStore,
    manifests: &mut HashMap<[u8; 32], AssetManifest>,
    offer: AssetOffer,
) -> Vec<[u8; 32]> {
    if !offer.is_valid()
        || (manifests.len() >= MAX_TRACKED_ASSETS && !manifests.contains_key(&offer.file_hash))
    {
        return Vec::new();
    }
    let manifest = AssetManifest {
        file_hash: offer.file_hash,
        file_name: offer.file_name.clone(),
        total_bytes: offer.total_bytes,
        is_stem: offer.is_stem,
        target_plugin: offer.target_plugin.clone(),
        precompressed: offer.precompressed,
        chunks: offer
            .chunks
            .iter()
            .map(|&(hash, length)| ChunkRef { hash, length })
            .collect(),
    };
    let missing = cas.missing_chunks(&manifest);
    let total = manifest.chunks.len();
    let ready = total.saturating_sub(missing.len());
    let mut mat_err: Option<String> = None;
    let materialized = if missing.is_empty() {
        match cas.materialize_file(&manifest, &samples_output_dir()) {
            Ok(p) => Some(p),
            Err(e) => {
                mat_err = Some(format!(
                    "Could not save shared audio \"{}\": {e}",
                    offer.file_name
                ));
                None
            }
        }
    } else {
        None
    };
    manifests.insert(manifest.file_hash, manifest);
    let mut v = view.lock().unwrap();
    if let Some(err) = mat_err {
        v.error_banner = Some(err);
    }
    if let Some(existing) = v.assets.iter_mut().find(|a| a.file_hash == offer.file_hash) {
        existing.chunks_ready = ready;
        existing.chunks_total = total;
        if materialized.is_some() {
            existing.materialized_path = materialized;
        }
    } else {
        v.assets.push(AssetUiEntry {
            file_name: offer.file_name.clone(),
            file_hash: offer.file_hash,
            chunks_ready: ready,
            chunks_total: total,
            materialized_path: materialized,
        });
    }
    v.push_log(format!(
        "Synced asset offer: {} ({ready}/{total} chunks)",
        offer.file_name
    ));
    missing
}

fn handle_received_chunk(
    view: &Arc<Mutex<SessionView>>,
    cas: &CasStore,
    manifests: &HashMap<[u8; 32], AssetManifest>,
    hash: [u8; 32],
    raw_len: u32,
    compressed: bool,
    data: &[u8],
) {
    // Only store chunks that belong to an announced manifest in this session and are still missing.
    let expected_in_session = manifests.values().any(|m| {
        m.chunks
            .iter()
            .any(|c| c.hash == hash && c.length == raw_len)
    });
    if !expected_in_session || cas.has_chunk(&hash) {
        return;
    }
    if cas
        .receive_wire_chunk(&hash, compressed, raw_len as usize, data)
        .is_err()
    {
        return;
    }
    let out_dir = samples_output_dir();
    let mut v = view.lock().unwrap();
    let mut ready_logs = Vec::new();
    let mut mat_err = None;
    for asset in &mut v.assets {
        if asset.materialized_path.is_some() {
            continue;
        }
        if let Some(m) = manifests.get(&asset.file_hash) {
            let missing = cas.missing_chunks(m).len();
            asset.chunks_ready = m.chunks.len().saturating_sub(missing);
            if missing == 0 {
                match cas.materialize_file(m, &out_dir) {
                    Ok(path) => {
                        ready_logs.push(format!("Stem ready in FLMP_Samples: {}", path.display()));
                        asset.materialized_path = Some(path);
                    }
                    Err(e) => {
                        mat_err = Some(format!(
                            "Could not save shared audio \"{}\": {e}",
                            asset.file_name
                        ));
                    }
                }
            }
        }
    }
    if let Some(err) = mat_err {
        v.error_banner = Some(err);
    }
    for msg in ready_logs {
        v.push_log(msg);
    }
}

fn file_mtime(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).ok()?.modified().ok()
}

fn valid_flp_blake3(path: &Path) -> Option<[u8; 32]> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() < 14 || &bytes[0..4] != b"FLhd" {
        return None;
    }
    Some(*blake3::hash(&bytes).as_bytes())
}

fn rgb_to_fl_bgr(rgb: [u8; 3]) -> u32 {
    ((rgb[2] as u32) << 16) | ((rgb[1] as u32) << 8) | (rgb[0] as u32)
}

fn filter_solo_ops(ops: Vec<LiveOp>, share_solo: bool) -> Vec<LiveOp> {
    if share_solo {
        return ops;
    }
    ops.into_iter()
        .filter(|op| {
            !matches!(
                op.target,
                TargetId::MixerSolo { .. } | TargetId::ChannelSolo { .. }
            )
        })
        .collect()
}

fn record_names_from_ops(view: &mut SessionView, ops: &[LiveOp]) {
    for op in ops {
        if let OpValue::Text(name) = &op.value {
            let trimmed = name.trim();
            if trimmed.is_empty() {
                continue;
            }
            match op.target {
                TargetId::ChannelName { channel } => {
                    view.channel_names.insert(channel, trimmed.to_string());
                }
                TargetId::MixerName { track } => {
                    view.mixer_names.insert(track, trimmed.to_string());
                }
                TargetId::PatternName { pattern } => {
                    view.pattern_names.insert(pattern, trimmed.to_string());
                }
                _ => {}
            }
        }
    }
}

fn normalize_notes_for_diff(notes: &[NoteItem]) -> Vec<NoteItem> {
    notes
        .iter()
        .cloned()
        .map(|mut n| {
            n.selected = false;
            n
        })
        .collect()
}

async fn focus_and_run_note_sync_tx(
    cmd_tx: &mpsc::UnboundedSender<flmp_midi::bridge::BridgeCommand>,
    fl_install_path: Option<&Path>,
    pr_dir: &Path,
    pattern: u16,
    channel: u16,
    replacement: Option<&[NoteItem]>,
    source_ppq: Option<u16>,
) -> Result<Option<NoteBatch>, flmp_midi::MidiBridgeError> {
    let fl_opt = fl_install_path.map(Path::to_path_buf);
    let _ = tokio::task::spawn_blocking(move || focus_fl_studio(fl_opt.as_deref())).await;
    tokio::time::sleep(Duration::from_millis(180)).await;
    match run_note_sync_with_sender(
        cmd_tx,
        pr_dir,
        pattern,
        channel,
        replacement,
        source_ppq,
        Duration::from_millis(1600),
    )
    .await?
    {
        Some(batch) => Ok(Some(batch)),
        None => {
            // Retry once in case macOS was animating a full-screen Space switch (~700ms).
            tokio::time::sleep(Duration::from_millis(650)).await;
            run_note_sync_with_sender(
                cmd_tx,
                pr_dir,
                pattern,
                channel,
                replacement,
                source_ppq,
                Duration::from_millis(1600),
            )
            .await
        }
    }
}
