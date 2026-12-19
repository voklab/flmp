//! Standalone session helpers: probing, MIDI bridge lifecycle, checkpoint/asset staging, and Piano Roll sync.

use super::*;

pub(super) fn spawn_session_probes(
    view: &Arc<Mutex<SessionView>>,
    repaint: &Arc<dyn Fn() + Send + Sync>,
) {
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

pub(super) async fn recv_bridge(bridge: &mut Option<BridgeHandle>) -> Option<BridgeEvent> {
    match bridge {
        Some(b) => b.evt_rx.recv().await,
        None => std::future::pending().await,
    }
}

pub(super) async fn recv_net(net: &mut ActiveNet) -> Option<NetEvent> {
    match net {
        ActiveNet::Host(h) => h.evt_rx.recv().await.map(NetEvent::Host),
        ActiveNet::Client(c) => c.evt_rx.recv().await.map(NetEvent::Client),
        ActiveNet::None => std::future::pending().await,
    }
}

pub(super) async fn shutdown_net_only(net: &mut ActiveNet) {
    match std::mem::replace(net, ActiveNet::None) {
        ActiveNet::Host(h) => h.shutdown().await,
        ActiveNet::Client(c) => c.shutdown().await,
        ActiveNet::None => {}
    }
}

pub(super) fn try_open_ambient_live_bridge(
    daemon_port: &str,
    fl_port: &str,
) -> Option<BridgeHandle> {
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

pub(super) fn ensure_session_bridge(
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

pub(super) fn restore_ambient_live_bridge(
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

pub(super) fn open_bridge_for_ui(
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

pub(super) fn refresh_local_status(
    view: &Arc<Mutex<SessionView>>,
    daemon_port: &str,
    fl_port: &str,
    #[cfg_attr(windows, allow(unused_variables))] live_bridge_active: bool,
) -> bool {
    let st = loopback_status(daemon_port, fl_port).ok();
    let scripts_ok = are_scripts_installed(None);
    let fl_running = is_fl_studio_running();
    let mut v = view.lock().unwrap();
    let mut changed = false;
    if let Some(s) = st {
        if v.transport_available != s.transport_available {
            v.transport_available = s.transport_available;
            changed = true;
        }
        #[cfg(windows)]
        let next_loopback = scripts_ok && s.daemon_port_exists && s.fl_port_exists;
        #[cfg(not(windows))]
        let next_loopback = scripts_ok && (live_bridge_active || s.fl_port_exists);
        if v.loopback_ready != next_loopback {
            v.loopback_ready = next_loopback;
            changed = true;
        }
    }
    if v.fl_running != fl_running {
        v.fl_running = fl_running;
        changed = true;
    }
    if v.last_journal_path.is_none() {
        let latest = latest_recovery_journal();
        if latest.is_some() {
            v.last_journal_path = latest;
            changed = true;
        }
    }
    changed
}

pub(super) const FL_QUIT_POLL_INTERVAL: Duration = Duration::from_millis(500);
/// About a minute, so the user has time to answer FL Studio's save dialog.
pub(super) const FL_QUIT_WAIT_POLLS: u32 = 120;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum FlRestartOutcome {
    Relaunched,
    StillOpen,
    QuitFailed(String),
    LaunchFailed(String),
}

/// Restarts FL Studio without ever forcing it: `request_quit` is the only thing sent to a
/// running FL Studio, and `launch` runs only once `is_running` has reported that it exited,
/// so a second FL Studio is never started beside the first.
pub(super) fn restart_fl_studio(
    polls: u32,
    mut is_running: impl FnMut() -> bool,
    request_quit: impl FnOnce() -> Result<(), String>,
    mut wait: impl FnMut(),
    launch: impl FnOnce() -> Result<(), String>,
) -> FlRestartOutcome {
    if is_running() {
        if let Err(err) = request_quit() {
            return FlRestartOutcome::QuitFailed(err);
        }
        let exited = (0..polls).any(|_| {
            wait();
            !is_running()
        });
        if !exited {
            return FlRestartOutcome::StillOpen;
        }
    }
    match launch() {
        Ok(()) => FlRestartOutcome::Relaunched,
        Err(err) => FlRestartOutcome::LaunchFailed(err),
    }
}

pub(super) fn clear_quarantined_checkpoints(
    view: &Arc<Mutex<SessionView>>,
    ckpt_store: &CheckpointStore,
) {
    let removed: Vec<_> = {
        let mut v = view.lock().unwrap();
        v.quarantined_checkpoints
            .drain(..)
            .map(|c| c.quarantined)
            .collect()
    };
    for old_q in removed {
        ckpt_store.dismiss_quarantined(&old_q);
    }
}

pub(super) fn remove_quarantined_by_hash(
    view: &Arc<Mutex<SessionView>>,
    ckpt_store: &CheckpointStore,
    rejected_hash: [u8; 32],
) {
    let mut removed = Vec::new();
    {
        let mut v = view.lock().unwrap();
        v.quarantined_checkpoints.retain(|old| {
            if old.quarantined.hash == rejected_hash {
                removed.push(old.quarantined.clone());
                false
            } else {
                true
            }
        });
    }
    for old_q in removed {
        ckpt_store.dismiss_quarantined(&old_q);
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn spawn_incoming_note_apply(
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

pub(super) fn format_join_error(err: &flmp_net::NetError) -> String {
    match err {
        flmp_net::NetError::Rejected(reason) => format!("Host declined join: {reason}"),
        flmp_net::NetError::Connect(msg) if msg.contains("requires Internet mode") => {
            "This invite needs 'Allow friends on other networks (Internet)' turned on.".into()
        }
        flmp_net::NetError::Connect(msg) if msg.contains("LAN connection timed out") => {
            "Could not reach host on your local network — allow FLMP in macOS Local Network / Windows Firewall, or turn on Internet mode on both computers.".into()
        }
        flmp_net::NetError::Connect(msg) if msg.contains("timed out") => {
            "Connection timed out — check that the host's session is still open and both computers have Internet mode enabled if on different networks.".into()
        }
        flmp_net::NetError::Connect(msg) => format!("Could not connect: {msg}"),
        other => format!("Could not reach that session ({other})."),
    }
}

pub(super) fn count_ready_bundled_samples(
    bundled: &[BundledSampleRef],
    cas: &CasStore,
    manifests: &HashMap<[u8; 32], AssetManifest>,
) -> usize {
    bundled
        .iter()
        .filter(|b| {
            manifests
                .get(&b.file_hash)
                .is_some_and(|m| cas.missing_chunks(m).is_empty())
        })
        .count()
}

pub(super) fn active_session_dir_for_view(v: &SessionView) -> Option<PathBuf> {
    if let Some(p) = &v.active_project_path
        && let Some(parent) = p.parent()
    {
        return Some(parent.to_path_buf());
    }
    match &v.mode {
        SessionMode::Hosting { session_name }
        | SessionMode::Joined { session_name }
        | SessionMode::Reconnecting { session_name, .. } => {
            Some(session_project_folder(session_name))
        }
        SessionMode::Idle => None,
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_incoming_checkpoint(
    view: &Arc<Mutex<SessionView>>,
    ckpt_store: &CheckpointStore,
    cas: &CasStore,
    manifests: &HashMap<[u8; 32], AssetManifest>,
    installed_plugins: &BTreeSet<String>,
    prev_inspection: Option<&FlpInspection>,
    checkpoint_rev: u64,
    author: PeerId,
    base_hash: Option<[u8; 32]>,
    is_fork: bool,
    new_hash: [u8; 32],
    uncompressed_size: u64,
    summary: String,
    bundled_samples: Vec<BundledSampleRef>,
    payload: Vec<u8>,
) -> bool {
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
            let samples_ready = count_ready_bundled_samples(&bundled_samples, cas, manifests);
            let mut v = view.lock().unwrap();
            let sess_dir = active_session_dir_for_view(&v);
            let preflight = insp
                .as_ref()
                .map(|i| {
                    preflight_check_with_extra_dir(
                        i,
                        installed_plugins,
                        &samples_output_dir(),
                        sess_dir.as_deref(),
                    )
                })
                .unwrap_or_default();
            let author_name = v.peer_name(author);
            // Transfers can finish in any order, so an arrival replaces only its own
            // duplicate. Superseded cards leave when the host announces a new head.
            let mut removed = Vec::new();
            v.quarantined_checkpoints.retain(|old| {
                if old.quarantined.hash == q.hash {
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
                "Received project update #{} from {author_name} ({:.1} KiB{}, {}/{} bundled samples, {} missing plugins)",
                q.checkpoint_rev,
                q.delta_bytes as f64 / 1024.0,
                if is_fork { ", diverged" } else { "" },
                samples_ready,
                bundled_samples.len(),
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
                bundled_samples,
                samples_ready,
            });
            true
        }
        Err(err) => {
            view.lock().unwrap().error_banner = Some(format!(
                "Rejected corrupted checkpoint #{checkpoint_rev}: {err}"
            ));
            false
        }
    }
}

pub(super) fn track_remote_asset(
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

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_received_chunk(
    view: &Arc<Mutex<SessionView>>,
    cas: &CasStore,
    manifests: &HashMap<[u8; 32], AssetManifest>,
    installed_plugins: &BTreeSet<String>,
    hash: [u8; 32],
    raw_len: u32,
    compressed: bool,
    data: &[u8],
) -> bool {
    // Only store chunks that belong to an announced manifest in this session and are still missing.
    let expected_in_session = manifests.values().any(|m| {
        m.chunks
            .iter()
            .any(|c| c.hash == hash && c.length == raw_len)
    });
    if !expected_in_session || cas.has_chunk(&hash) {
        return false;
    }
    if cas
        .receive_wire_chunk(&hash, compressed, raw_len as usize, data)
        .is_err()
    {
        return false;
    }
    let out_dir = samples_output_dir();
    let mut v = view.lock().unwrap();
    let sess_dir = active_session_dir_for_view(&v);
    let mut ready_logs = Vec::new();
    let mut mat_err = None;
    let mut any_materialized = false;
    for asset in &mut v.assets {
        if asset.materialized_path.is_some() {
            continue;
        }
        if let Some(m) = manifests.get(&asset.file_hash) {
            let missing = cas.missing_chunks(m).len();
            asset.chunks_ready = m.chunks.len().saturating_sub(missing);
            if missing == 0 {
                // Co-locate a copy right inside the session folder so FL Studio resolves bare
                // filenames across Windows <-> macOS with zero missing-sample popups!
                if let Some(sdir) = &sess_dir {
                    let _ = cas.materialize_file(m, sdir);
                }
                match cas.materialize_file(m, &out_dir) {
                    Ok(path) => {
                        any_materialized = true;
                        ready_logs.push(format!("Sample ready: {}", asset.file_name));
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

    // Refresh audio-first readiness & preflight reports on any waiting incoming project cards.
    let mut newly_unblocked_card = false;
    if any_materialized {
        for card in &mut v.quarantined_checkpoints {
            let was_ready = card.all_bundled_samples_ready();
            card.samples_ready = count_ready_bundled_samples(&card.bundled_samples, cas, manifests);
            if !was_ready && card.all_bundled_samples_ready() {
                newly_unblocked_card = true;
            }
            if let Ok(insp) = inspect_flp_file(&card.quarantined.quarantine_path) {
                card.preflight = preflight_check_with_extra_dir(
                    &insp,
                    installed_plugins,
                    &out_dir,
                    sess_dir.as_deref(),
                );
            }
        }
    }

    if let Some(err) = mat_err {
        v.error_banner = Some(err);
    }
    for msg in ready_logs {
        v.push_log(msg);
    }
    newly_unblocked_card
}

pub(super) fn file_mtime(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).ok()?.modified().ok()
}

pub(super) fn valid_flp_blake3(path: &Path) -> Option<[u8; 32]> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() < 14 || &bytes[0..4] != b"FLhd" {
        return None;
    }
    Some(*blake3::hash(&bytes).as_bytes())
}

pub(super) fn rgb_to_fl_bgr(rgb: [u8; 3]) -> u32 {
    ((rgb[2] as u32) << 16) | ((rgb[1] as u32) << 8) | (rgb[0] as u32)
}

pub(super) fn filter_solo_ops(ops: Vec<LiveOp>, share_solo: bool) -> Vec<LiveOp> {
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

pub(super) fn record_names_from_ops(view: &mut SessionView, ops: &[LiveOp]) {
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

pub(super) fn normalize_notes_for_diff(notes: &[NoteItem]) -> Vec<NoteItem> {
    notes
        .iter()
        .cloned()
        .map(|mut n| {
            n.selected = false;
            n
        })
        .collect()
}

pub(super) async fn focus_and_run_note_sync_tx(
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
