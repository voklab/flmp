//! Core async session runtime state and event loop dispatcher.

use super::*;

pub(super) struct SessionRuntime {
    pub(super) view: Arc<Mutex<SessionView>>,
    pub(super) self_tx: mpsc::UnboundedSender<UiAction>,
    pub(super) daemon_port: String,
    pub(super) fl_port: String,
    pub(super) repaint: Arc<dyn Fn() + Send + Sync>,
    pub(super) data_root: PathBuf,
    pub(super) cas: CasStore,
    pub(super) ckpt_store: CheckpointStore,
    pub(super) active_net: ActiveNet,
    pub(super) bridge: Option<BridgeHandle>,
    pub(super) bridge_is_mock: bool,
    pub(super) host_seeded: bool,
    pub(super) sync_phase: SyncPhase,
    pub(super) session_generation: u64,
    pub(super) local_generation: u64,
    pub(super) local_topology: Option<TopologySummary>,
    pub(super) session_topology: Option<TopologySummary>,
    pub(super) loading_started_at: Option<Instant>,
    pub(super) fl_version_supported: bool,
    pub(super) auto_save_hold_until: Instant,
    pub(super) auto_sync_due_at: Option<Instant>,
    pub(super) last_auto_sync_at: Option<Instant>,
    pub(super) active_session_gen: Arc<std::sync::atomic::AtomicU64>,
    pub(super) next_ckpt_rev: u64,
    pub(super) tracked_manifests: HashMap<[u8; 32], AssetManifest>,
    pub(super) local_offered_chunks: HashSet<[u8; 32]>,
    pub(super) last_synced_notes: HashMap<(u16, u16), Vec<NoteItem>>,
    pub(super) auto_note_suppress_until: Instant,
    pub(super) last_presence_retry_at: Instant,
    pub(super) note_sync_lock: Arc<tokio::sync::Mutex<()>>,
    pub(super) note_done_tx: mpsc::UnboundedSender<NoteWorkerOutcome>,
    pub(super) join_done_tx: mpsc::UnboundedSender<JoinWorkerOutcome>,
    pub(super) join_progress_tx: mpsc::UnboundedSender<(u64, String)>,
    pub(super) active_join_gen: u64,
    pub(super) join_in_flight: bool,
    pub(super) reconnect_target: Option<ReconnectTarget>,
    pub(super) reconnect_attempt: u8,
    pub(super) reconnect_due_at: Option<Instant>,
    pub(super) last_shared_flp_hash: Option<[u8; 32]>,
    pub(super) last_head_checkpoint_hash: Option<[u8; 32]>,
    pub(super) pending_commit_hash: Option<[u8; 32]>,
    pub(super) suppress_auto_load_until_manual: bool,
    pub(super) status_tick_count: u64,
    pub(super) last_approved_inspection: Option<FlpInspection>,
    pub(super) last_seen_flp_mtime: Option<(PathBuf, SystemTime)>,
    pub(super) pending_flp_probe: Option<(PathBuf, u64, SystemTime)>,
    pub(super) installed_plugins: Arc<Mutex<BTreeSet<String>>>,
    pub(super) pr_dir: PathBuf,
}

pub(super) async fn run_controller_loop(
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
    let bridge: Option<BridgeHandle> = try_open_ambient_live_bridge(&daemon_port, &fl_port);
    let (note_done_tx, mut note_done_rx) = mpsc::unbounded_channel::<NoteWorkerOutcome>();
    let (join_done_tx, mut join_done_rx) = mpsc::unbounded_channel::<JoinWorkerOutcome>();
    let (join_progress_tx, mut join_progress_rx) = mpsc::unbounded_channel::<(u64, String)>();
    let installed_plugins: Arc<Mutex<BTreeSet<String>>> = Arc::new(Mutex::new(BTreeSet::new()));

    // Scan installed plugins, recent .flp projects, and first-run setup asynchronously so a macOS
    // TCC Documents prompt never blocks the controller event loop or CoreMIDI connection.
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

    {
        let mut v = view.lock().unwrap();
        v.transport_available = true;
        v.fl_running = is_fl_studio_running();
    }
    repaint();

    let mut rt = SessionRuntime {
        view,
        self_tx,
        daemon_port,
        fl_port,
        repaint,
        data_root,
        cas,
        ckpt_store,
        active_net: ActiveNet::None,
        bridge,
        bridge_is_mock: false,
        host_seeded: false,
        sync_phase: SyncPhase::Live,
        session_generation: 0,
        local_generation: 0,
        local_topology: None,
        session_topology: None,
        loading_started_at: None,
        fl_version_supported: true,
        auto_save_hold_until: Instant::now(),
        auto_sync_due_at: None,
        last_auto_sync_at: None,
        active_session_gen: Arc::new(std::sync::atomic::AtomicU64::new(1)),
        next_ckpt_rev: 1,
        tracked_manifests: HashMap::new(),
        local_offered_chunks: HashSet::new(),
        last_synced_notes: HashMap::new(),
        auto_note_suppress_until: Instant::now(),
        last_presence_retry_at: Instant::now()
            .checked_sub(Duration::from_secs(10))
            .unwrap_or_else(Instant::now),
        note_sync_lock: Arc::new(tokio::sync::Mutex::new(())),
        note_done_tx,
        join_done_tx,
        join_progress_tx,
        active_join_gen: 0,
        join_in_flight: false,
        reconnect_target: None,
        reconnect_attempt: 0,
        reconnect_due_at: None,
        last_shared_flp_hash: None,
        last_head_checkpoint_hash: None,
        pending_commit_hash: None,
        suppress_auto_load_until_manual: false,
        status_tick_count: 0,
        last_approved_inspection: None,
        last_seen_flp_mtime: None,
        pending_flp_probe: None,
        installed_plugins,
        pr_dir,
    };

    let mut status_tick = tokio::time::interval(Duration::from_secs(3));
    let mut probe_tick = tokio::time::interval(Duration::from_secs(30));
    let mut flp_watch_tick = tokio::time::interval(Duration::from_millis(1200));

    loop {
        tokio::select! {
            Some(action) = action_rx.recv() => rt.handle_ui_action(action).await,
            Some(bevt) = recv_bridge(&mut rt.bridge) => rt.handle_bridge_event(bevt).await,
            Some(nevt) = recv_net(&mut rt.active_net) => rt.handle_net_event(nevt).await,
            Some(note_out) = note_done_rx.recv() => rt.handle_note_outcome(note_out),
            Some((gen_id, stage_msg)) = join_progress_rx.recv() => {
                rt.handle_join_progress(gen_id, stage_msg);
            }
            Some(joined) = join_done_rx.recv() => rt.handle_join_outcome(joined).await,
            _ = status_tick.tick() => rt.handle_status_tick(),
            _ = probe_tick.tick() => rt.handle_probe_tick(),
            _ = flp_watch_tick.tick() => rt.handle_flp_watch_tick(),
        }
    }
}

impl SessionRuntime {
    fn handle_status_tick(&mut self) {
        if let (SyncPhase::LoadingCheckpoint { .. }, Some(started)) =
            (&self.sync_phase, self.loading_started_at)
            && started.elapsed() >= Duration::from_secs(25)
        {
            self.loading_started_at = None;
            self.sync_phase = SyncPhase::OutOfStep {
                            reason: "Still waiting for FL Studio to finish loading — if FL showed a 'Save changes?' dialog, confirm it or click 'Already open in FL'.".into(),
                        };
            let mut v = self.view.lock().unwrap();
            v.sync_phase = self.sync_phase.clone();
            v.status_banner = Some(
                            "FL Studio hasn't confirmed loading the update yet (check FL Studio for a popup dialog).".into(),
                        );
            (self.repaint)();
        }
        if let Some(due) = self.reconnect_due_at
            && Instant::now() >= due
            && !self.join_in_flight
            && let Some(target) = self.reconnect_target.clone()
        {
            self.reconnect_due_at = None;
            let _ = self.self_tx.send(UiAction::JoinSession {
                ticket: target.ticket,
                user_name: target.user_name,
                color: target.color,
                net_mode: target.net_mode,
                mock_fl: target.mock_fl,
            });
        }
        self.status_tick_count = self.status_tick_count.wrapping_add(1);
        if matches!(self.active_net, ActiveNet::None)
            && self.reconnect_due_at.is_none()
            && self.status_tick_count.is_multiple_of(2)
        {
            let view_c = self.view.clone();
            let dp = self.daemon_port.clone();
            let fp = self.fl_port.clone();
            let repaint_c = self.repaint.clone();
            let live = self.bridge.is_some() && !self.bridge_is_mock;
            tokio::task::spawn_blocking(move || {
                if refresh_local_status(&view_c, &dp, &fp, live) {
                    repaint_c();
                }
            });
        }
    }

    fn handle_probe_tick(&mut self) {
        if matches!(self.active_net, ActiveNet::None) {
            spawn_session_probes(&self.view, &self.repaint);
        }
    }

    pub(super) fn maybe_auto_load_ready_checkpoint(&mut self) {
        if matches!(self.active_net, ActiveNet::None)
            || !self.fl_version_supported
            || matches!(self.sync_phase, SyncPhase::LoadingCheckpoint { .. })
            || self.bridge_is_mock
        {
            return;
        }
        let is_first_join_inherit = self.sync_phase == SyncPhase::AwaitingProjectLoad
            && matches!(self.active_net, ActiveNet::Client(_));

        let action = {
            let v = self.view.lock().unwrap();
            let allow_mid_session = v.auto_load_updates
                && !self.suppress_auto_load_until_manual
                && v.local_structure_dirty.is_none()
                && v.pending_notes.is_empty();
            if !is_first_join_inherit && !allow_mid_session {
                return;
            }
            if !is_first_join_inherit && is_mouse_button_down() {
                return;
            }
            v.quarantined_checkpoints
                .iter()
                .rev()
                .find(|item| {
                    let matches_head = self.last_head_checkpoint_hash.is_none()
                        || Some(item.quarantined.hash) == self.last_head_checkpoint_hash;
                    item.inspection_ok
                        && item.all_bundled_samples_ready()
                        && (is_first_join_inherit || (!item.is_fork && matches_head))
                })
                .map(|item| {
                    let dest_path = v.active_project_path.as_ref().map(|linked| {
                        flmp_assets::delta::versioned_checkpoint_path(
                            linked,
                            item.quarantined.checkpoint_rev,
                            &item.quarantined.hash,
                        )
                    });
                    UiAction::ApproveCheckpoint {
                        author_id: item.author_id,
                        checkpoint_rev: item.quarantined.checkpoint_rev,
                        expected_hash: item.quarantined.hash,
                        dest_path,
                        open_in_fl: true,
                    }
                })
        };
        if let Some(act) = action {
            let _ = self.self_tx.send(act);
        }
    }

    fn handle_flp_watch_tick(&mut self) {
        // 1. Change-triggered background auto-sync (~3s after adding a plugin, Mixer FX, sample, or Playlist edit).
        if let Some(due) = self.auto_sync_due_at
            && Instant::now() >= due
        {
            let cooldown_ok = self
                .last_auto_sync_at
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(6));
            let phase_ok = !matches!(self.active_net, ActiveNet::None)
                && self.fl_version_supported
                && !matches!(
                    self.sync_phase,
                    SyncPhase::AwaitingProjectLoad
                        | SyncPhase::LoadingCheckpoint { .. }
                        | SyncPhase::OutOfStep { .. }
                );
            if phase_ok && cooldown_ok {
                let ready = {
                    let v = self.view.lock().unwrap();
                    v.auto_sync_enabled
                        && v.can_edit()
                        && v.fl_connected
                        && v.active_project_path.is_some()
                        && v.quarantined_checkpoints.is_empty()
                        && v.pending_notes.is_empty()
                        && v.active_missing_plugins.is_empty()
                        && v.local_structure_dirty.is_some()
                };
                if ready {
                    if is_mouse_button_down() {
                        // Wait until the user finishes dragging before triggering save.
                        self.auto_sync_due_at = Some(Instant::now() + Duration::from_millis(1500));
                    } else {
                        self.auto_sync_due_at = None;
                        self.last_auto_sync_at = Some(Instant::now());
                        let _ = self.self_tx.send(UiAction::SyncStructureNow);
                    }
                } else {
                    self.auto_sync_due_at = None;
                }
            }
        }

        // 2. Auto-load ready incoming checkpoints on first join (or when Auto-Load is enabled).
        self.maybe_auto_load_ready_checkpoint();

        let can_watch_save = !matches!(self.active_net, ActiveNet::None)
            && !matches!(
                self.sync_phase,
                SyncPhase::AwaitingProjectLoad | SyncPhase::LoadingCheckpoint { .. }
            )
            && Instant::now() >= self.auto_save_hold_until;
        if can_watch_save {
            let candidate = {
                let v = self.view.lock().unwrap();
                if v.can_edit() && v.pending_notes.is_empty() {
                    v.active_project_path.clone()
                } else {
                    None
                }
            };
            if let Some(flp_path) = candidate
                && let Ok(meta) = std::fs::metadata(&flp_path)
                && let Ok(mtime) = meta.modified()
            {
                let size = meta.len();
                let already_seen =
                    self.last_seen_flp_mtime.as_ref() == Some(&(flp_path.clone(), mtime));
                if !already_seen && size >= 14 {
                    // Require two consecutive identical `(path, size, mtime)` observations
                    // and >=650 ms settle time so partial writes or transient Windows locks
                    // retry cleanly instead of being permanently skipped!
                    let stable_two_reads =
                        self.pending_flp_probe.as_ref() == Some(&(flp_path.clone(), size, mtime));
                    let settled = mtime.elapsed().unwrap_or_default() >= Duration::from_millis(650);
                    if stable_two_reads && settled {
                        if let Some(hash) = valid_flp_blake3(&flp_path) {
                            self.last_seen_flp_mtime = Some((flp_path.clone(), mtime));
                            self.pending_flp_probe = None;
                            if Some(hash) != self.last_shared_flp_hash {
                                let summary = flp_path
                                    .file_name()
                                    .and_then(|n| n.to_str())
                                    .unwrap_or("Updated project.flp")
                                    .to_string();
                                let _ = self
                                    .self_tx
                                    .send(UiAction::CommitCheckpoint { flp_path, summary });
                            }
                        }
                    } else {
                        self.pending_flp_probe = Some((flp_path, size, mtime));
                    }
                }
            }
        }
    }
}
