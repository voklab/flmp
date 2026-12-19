//! Event handlers for FL Studio MIDI bridge events, P2P host/client network events, and background workers.

use super::runtime::SessionRuntime;
use super::*;

impl SessionRuntime {
    pub(super) async fn handle_bridge_event(&mut self, bevt: BridgeEvent) {
        match bevt {
            BridgeEvent::FlConnected {
                api_version,
                fl_version,
                channel_count,
                mixer_track_count,
            } => {
                self.last_synced_notes.clear();
                let supported = is_fl_version_supported(&fl_version);
                self.fl_version_supported = supported;
                {
                    let mut v = self.view.lock().unwrap();
                    v.fl_connected = true;
                    v.fl_restart = FlRestart::NotNeeded;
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
                    v.push_log(format!(
                        "FL Studio {fl_version} connected (API {api_version})"
                    ));
                }
                if supported && let Some(b) = &self.bridge {
                    // If FL Studio just launched fresh to open an incoming checkpoint, finish
                    // the LoadingCheckpoint transition cleanly on FlConnected.
                    if let SyncPhase::LoadingCheckpoint {
                        expected_generation,
                        ..
                    } = self.sync_phase
                    {
                        self.sync_phase = SyncPhase::Live;
                        self.loading_started_at = None;
                        self.local_generation = expected_generation;
                        {
                            let mut v = self.view.lock().unwrap();
                            v.sync_phase = SyncPhase::Live;
                            v.local_structure_dirty = None;
                            v.peer_structure_activity = None;
                            v.status_banner =
                                Some("Loaded update in FL Studio — back in sync!".into());
                        }
                        match &self.active_net {
                            ActiveNet::Host(_) => {
                                self.host_seeded = false;
                                b.request_full_sync();
                            }
                            ActiveNet::Client(c) => {
                                let _ = c.cmd_tx.send(ClientCommand::ConfirmLocalGeneration(
                                    self.local_generation,
                                ));
                                let _ = c.cmd_tx.send(ClientCommand::RequestSnapshot);
                            }
                            ActiveNet::None => {}
                        }
                    } else {
                        match &self.active_net {
                            ActiveNet::Host(_) => b.request_full_sync(),
                            ActiveNet::Client(c) if self.sync_phase.is_live() => {
                                let _ = c.cmd_tx.send(ClientCommand::RequestSnapshot);
                            }
                            ActiveNet::Client(_) | ActiveNet::None => {}
                        }
                    }
                }
                (self.repaint)();
            }
            BridgeEvent::LocalRecording(recording) => {
                self.view.lock().unwrap().fl_recording = recording;
            }
            BridgeEvent::FlDisconnected => {
                let mut v = self.view.lock().unwrap();
                v.fl_connected = false;
                v.push_log("FL Studio disconnected (waiting...)");
                (self.repaint)();
            }
            BridgeEvent::LocalOps(ops) => {
                if !self.fl_version_supported {
                    return;
                }
                let ops: Vec<LiveOp> = ops
                    .into_iter()
                    .filter(|op| self.sync_phase.allows_live_target(op.target))
                    .collect();
                if ops.is_empty() {
                    return;
                }
                let share_solo = {
                    let mut v = self.view.lock().unwrap();
                    record_names_from_ops(&mut v, &ops);
                    v.share_solo
                };
                let ops = filter_solo_ops(ops, share_solo);
                match &self.active_net {
                    ActiveNet::Host(h) => {
                        if !self.host_seeded {
                            self.host_seeded = true;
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
            BridgeEvent::LocalPresence {
                focused_window,
                active_pattern,
                selected_channel,
                selected_mixer,
            } => {
                {
                    let mut v = self.view.lock().unwrap();
                    v.current_pattern = active_pattern;
                    v.current_channel = selected_channel;
                }
                match &self.active_net {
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
                if !matches!(self.active_net, ActiveNet::None)
                    && self.sync_phase.applies_notes()
                    && self.fl_version_supported
                    && focused_window >= 0
                    && self.last_presence_retry_at.elapsed() >= Duration::from_secs(3)
                    && let Some(b) = &self.bridge
                    && let Ok(guard) = self.note_sync_lock.clone().try_lock_owned()
                {
                    let queued: Vec<((u16, u16), NoteBatch)> = {
                        let v = self.view.lock().unwrap();
                        v.pending_notes
                            .iter()
                            .map(|(&k, batch)| (k, batch.clone()))
                            .collect()
                    };
                    if !queued.is_empty() && !is_mouse_button_down() {
                        self.last_presence_retry_at = Instant::now();
                        self.auto_note_suppress_until =
                            Instant::now() + Duration::from_millis(1600);
                        let cmd_tx = b.cmd_tx.clone();
                        let pr_dir_c = self.pr_dir.clone();
                        let done_tx = self.note_done_tx.clone();
                        let worker_gen = self
                            .active_session_gen
                            .load(std::sync::atomic::Ordering::Relaxed);
                        let gen_ref = self.active_session_gen.clone();
                        tokio::spawn(async move {
                            let _guard = guard;
                            let mut applied = Vec::new();
                            let mut poisoned = Vec::new();
                            for (key, batch) in queued {
                                if gen_ref.load(std::sync::atomic::Ordering::Relaxed) != worker_gen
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
                let can_auto_sync = !matches!(self.active_net, ActiveNet::None)
                    && self.sync_phase.is_live()
                    && self.fl_version_supported
                    && self.view.lock().unwrap().can_edit()
                    && Instant::now() >= self.auto_note_suppress_until;
                if can_auto_sync
                    && let Some(b) = &self.bridge
                    && let Ok(guard) = self.note_sync_lock.clone().try_lock_owned()
                {
                    self.auto_note_suppress_until = Instant::now() + Duration::from_millis(1200);
                    let cmd_tx = b.cmd_tx.clone();
                    let pr_dir_c = self.pr_dir.clone();
                    let done_tx = self.note_done_tx.clone();
                    let worker_gen = self
                        .active_session_gen
                        .load(std::sync::atomic::Ordering::Relaxed);
                    let gen_ref = self.active_session_gen.clone();
                    tokio::spawn(async move {
                        let _guard = guard;
                        let wait_start = Instant::now();
                        while is_mouse_button_down()
                            && wait_start.elapsed() < Duration::from_millis(1500)
                        {
                            tokio::time::sleep(Duration::from_millis(50)).await;
                        }
                        if gen_ref.load(std::sync::atomic::Ordering::Relaxed) != worker_gen {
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
            BridgeEvent::LocalTopology(topo) => {
                self.local_topology = Some(topo);
                match &self.active_net {
                    ActiveNet::Host(h) => {
                        self.session_topology = Some(topo);
                        let _ = h.cmd_tx.send(HostCommand::UpdateTopology(topo));
                    }
                    ActiveNet::Client(c) => {
                        let _ = c.cmd_tx.send(ClientCommand::UpdateTopology(topo));
                        if self.sync_phase.is_live()
                            && let Some(expected) = self.session_topology
                            && expected.is_populated()
                            && topo.is_populated()
                            && expected != topo
                        {
                            self.sync_phase = SyncPhase::OutOfStep {
                                        reason: "Your plugins/channels differ from the session — load the latest update or sync your project.".into(),
                                        session_rows_intact: false,
                                    };
                            let mut v = self.view.lock().unwrap();
                            v.sync_phase = self.sync_phase.clone();
                            (self.repaint)();
                        }
                    }
                    ActiveNet::None => {}
                }
            }
            BridgeEvent::LocalStructureDirty {
                topology,
                summary,
                rows_kept,
            } => {
                self.local_topology = Some(topology);
                if matches!(self.active_net, ActiveNet::None) || !self.fl_version_supported {
                    return;
                }
                if matches!(self.sync_phase, SyncPhase::LoadingCheckpoint { .. }) {
                    return;
                }
                let shortcut = if cfg!(target_os = "macos") {
                    "Cmd+S"
                } else {
                    "Ctrl+S"
                };
                if let Some(b) = &self.bridge {
                    b.show_hint(format!(
                        "FLMP: {summary} — press {shortcut} or click Sync New Sounds"
                    ));
                }
                match &self.active_net {
                    ActiveNet::Host(h) => {
                        let _ = h.cmd_tx.send(HostCommand::LocalStructureChanged {
                            topology,
                            summary: summary.clone(),
                        });
                    }
                    ActiveNet::Client(c) => {
                        let _ = c.cmd_tx.send(ClientCommand::ReportStructureChanged {
                            topology,
                            summary: summary.clone(),
                        });
                    }
                    ActiveNet::None => {}
                }
                // Fence Channel Rack / Plugin ops until saved & synced so row-#2 overwrites cannot happen.
                let reason = format!(
                    "{summary} — click Sync New Sounds (or {shortcut}) so everyone gets it"
                );
                self.sync_phase = self
                    .sync_phase
                    .after_local_change(reason.clone(), rows_kept);
                // Schedule background change-triggered auto-sync (~3 s debounce) so bursts of
                // sample/plugin drops coalesce into one clean save without clashing on rows.
                let auto_on = {
                    let mut v = self.view.lock().unwrap();
                    v.local_structure_dirty = Some(summary.clone());
                    v.sync_phase = self.sync_phase.clone();
                    v.push_log(format!("Structure changed: {summary}"));
                    v.auto_sync_enabled && v.active_project_path.is_some()
                };
                if auto_on {
                    self.auto_sync_due_at = Some(Instant::now() + Duration::from_secs(3));
                }
                (self.repaint)();
            }
            BridgeEvent::ProjectLoaded { ok, topology } => {
                self.local_topology = Some(topology);
                if let SyncPhase::LoadingCheckpoint {
                    expected_generation,
                    ..
                } = self.sync_phase
                {
                    self.loading_started_at = None;
                    if ok {
                        self.sync_phase = SyncPhase::Live;
                        self.local_generation = expected_generation;
                        self.session_topology = Some(topology);
                        {
                            let mut v = self.view.lock().unwrap();
                            v.sync_phase = SyncPhase::Live;
                            v.awaiting_project_load = false;
                            v.local_structure_dirty = None;
                            v.peer_structure_activity = None;
                            v.status_banner =
                                Some("Loaded update in FL Studio — back in sync!".into());
                            v.push_log("FL Studio finished loading project update.");
                        }
                        if let Some(b) = &self.bridge {
                            b.show_hint("FLMP: Project loaded — live sync active!");
                        }
                        match &self.active_net {
                            ActiveNet::Host(h) => {
                                let _ = h.cmd_tx.send(HostCommand::UpdateTopology(topology));
                                self.host_seeded = false;
                                if let Some(b) = &self.bridge {
                                    b.request_full_sync();
                                }
                            }
                            ActiveNet::Client(c) => {
                                let _ = c.cmd_tx.send(ClientCommand::ConfirmLocalGeneration(
                                    self.local_generation,
                                ));
                                let _ = c.cmd_tx.send(ClientCommand::UpdateTopology(topology));
                                let _ = c.cmd_tx.send(ClientCommand::RequestSnapshot);
                            }
                            ActiveNet::None => {}
                        }
                    } else {
                        self.sync_phase = SyncPhase::OutOfStep {
                                    reason: "Project reload was cancelled or failed in FL Studio — live sync stays paused until loaded.".into(),
                                    session_rows_intact: false,
                                };
                        let mut v = self.view.lock().unwrap();
                        v.sync_phase = self.sync_phase.clone();
                        v.error_banner = Some(
                                    "FL Studio did not finish loading the update — live sync paused for safety.".into(),
                                );
                    }
                    (self.repaint)();
                } else if ok {
                    // User manually opened/reloaded a project while in session.
                    self.auto_sync_due_at = None;
                    if let ActiveNet::Host(h) = &self.active_net {
                        self.session_topology = Some(topology);
                        let _ = h.cmd_tx.send(HostCommand::UpdateTopology(topology));
                    }
                }
            }
        }
    }

    pub(super) async fn handle_net_event(&mut self, nevt: NetEvent) {
        match nevt {
            NetEvent::Host(hevt) => self.handle_host_event(hevt),
            NetEvent::Client(cevt) => self.handle_client_event(cevt).await,
        }
    }

    fn handle_host_event(&mut self, hevt: HostEvent) {
        match hevt {
            HostEvent::PeerJoined(info) => {
                let mut v = self.view.lock().unwrap();
                v.push_log(format!("{} joined ({:?})", info.name, info.role));
                v.peers.retain(|p| p.info.id != info.id);
                v.peers.push(PeerUiEntry {
                    info,
                    presence: None,
                });
                (self.repaint)();
            }
            HostEvent::PeerLeft(id) => {
                let mut v = self.view.lock().unwrap();
                let name = v.peer_name(id);
                v.peers.retain(|p| p.info.id != id);
                v.push_log(format!("{name} left"));
                (self.repaint)();
            }
            HostEvent::ApplyToLocalFl(ops) => {
                let share_solo = {
                    let mut v = self.view.lock().unwrap();
                    record_names_from_ops(&mut v, &ops);
                    v.share_solo
                };
                let filtered: Vec<LiveOp> = filter_solo_ops(ops, share_solo)
                    .into_iter()
                    .filter(|op| self.sync_phase.allows_live_target(op.target))
                    .collect();
                if !filtered.is_empty()
                    && let Some(b) = &self.bridge
                {
                    b.apply_ops(filtered);
                }
            }
            HostEvent::RemotePreview { op, .. } => {
                if self.sync_phase.allows_live_target(op.target)
                    && let Some(b) = &self.bridge
                {
                    b.apply_ops(vec![op]);
                }
            }
            HostEvent::RemotePresence(pres) => {
                let (peer_bgr, moved_hint) = {
                    let mut v = self.view.lock().unwrap();
                    let bgr = v
                        .peers
                        .iter()
                        .find(|p| p.info.id == pres.peer)
                        .map(|p| rgb_to_fl_bgr(p.info.color))
                        .unwrap_or(0x00FFAA55);
                    (bgr, v.set_peer_presence(pres.clone()))
                };
                if let Some(b) = &self.bridge {
                    b.highlight_peer(
                        peer_bgr,
                        pres.selected_channel as i16,
                        pres.selected_mixer as i16,
                        1500,
                    );
                    // Out of step, the hint bar belongs to the sync warnings.
                    if let Some(hint) = moved_hint
                        && self.sync_phase.is_live()
                    {
                        b.show_hint(hint);
                    }
                }
                (self.repaint)();
            }
            HostEvent::BatonChanged(holder) => {
                let mut v = self.view.lock().unwrap();
                v.baton_holder = holder;
                (self.repaint)();
            }
            HostEvent::StructureActivity(notice) => {
                let who = {
                    let mut v = self.view.lock().unwrap();
                    let name = v.peer_name(notice.peer);
                    v.peer_structure_activity = Some((name.clone(), notice.summary.clone()));
                    v.push_log(format!("{name}: {}", notice.summary));
                    name
                };
                if let Some(b) = &self.bridge {
                    b.show_hint(format!(
                        "FLMP: {who} — {} (hold off adding plugins until synced)",
                        notice.summary
                    ));
                }
                if self.local_topology != Some(notice.topology) {
                    self.sync_phase = SyncPhase::OutOfStep {
                        reason: format!(
                            "{who} {} — wait for their update before adding plugins",
                            notice.summary.to_lowercase()
                        ),
                        session_rows_intact: false,
                    };
                    self.view.lock().unwrap().sync_phase = self.sync_phase.clone();
                }
                (self.repaint)();
            }
            HostEvent::GenerationChanged {
                project_generation,
                head_checkpoint_hash,
                topology,
            } => {
                self.enter_generation(project_generation, head_checkpoint_hash);
                if topology.is_some() {
                    self.session_topology = topology;
                }
                if head_checkpoint_hash.is_some()
                    && head_checkpoint_hash == self.last_shared_flp_hash
                {
                    // Host's own save won as the authoritative head — clear any stale pending cards.
                    self.pending_commit_hash = None;
                    self.local_generation = project_generation;
                    clear_quarantined_checkpoints(&self.view, &self.ckpt_store);
                } else if head_checkpoint_hash.is_some() {
                    if self.pending_commit_hash.is_some() {
                        self.pending_commit_hash = None;
                        self.suppress_auto_load_until_manual = true;
                    }
                    self.maybe_auto_load_ready_checkpoint();
                }
                (self.repaint)();
            }
            HostEvent::NotesCommitted { actor, batch, .. } => {
                let my_id = self.view.lock().unwrap().my_peer_id;
                if Some(actor) != my_id {
                    self.last_synced_notes.insert(
                        (batch.pattern, batch.channel),
                        normalize_notes_for_diff(&batch.notes),
                    );
                    self.auto_note_suppress_until = Instant::now() + Duration::from_millis(1600);
                    let worker_gen = self
                        .active_session_gen
                        .load(std::sync::atomic::Ordering::Relaxed);
                    spawn_incoming_note_apply(
                        &self.view,
                        &self.bridge,
                        &self.pr_dir,
                        &self.note_sync_lock,
                        &self.active_session_gen,
                        worker_gen,
                        &self.repaint,
                        actor,
                        batch,
                    );
                }
            }
            HostEvent::CheckpointReceived {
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
                bundled_samples,
                payload,
            } => {
                // Defensive guard: never queue a losing simultaneous fork on the host.
                if is_fork {
                    let who = self.view.lock().unwrap().peer_name(author);
                    self.view.lock().unwrap().push_log(format!(
                        "{who} saved at the same moment — kept the active session beat so neither computer swaps projects."
                    ));
                    (self.repaint)();
                    return;
                }
                let plugins_snap = self.installed_plugins.lock().unwrap().clone();
                let ok = handle_incoming_checkpoint(
                    &self.view,
                    &self.ckpt_store,
                    &self.cas,
                    &self.tracked_manifests,
                    &plugins_snap,
                    self.last_approved_inspection.as_ref(),
                    checkpoint_rev,
                    author,
                    base_hash,
                    false,
                    new_hash,
                    uncompressed_size,
                    summary.clone(),
                    bundled_samples.clone(),
                    payload.clone(),
                );
                // Promote head & fan out to other peers ONLY after full BLAKE3/zstd/FLP verification!
                // Pass `promote_head: false` so host's CAS strictly enforces first-writer-wins.
                if ok && let ActiveNet::Host(h) = &self.active_net {
                    let _ = h.cmd_tx.send(HostCommand::ConfirmRemoteCheckpoint {
                        checkpoint_rev,
                        author,
                        base_hash,
                        parent_hash,
                        mirror_rev,
                        new_hash,
                        uncompressed_size,
                        summary: summary.clone(),
                        required_plugins,
                        bundled_samples: bundled_samples.clone(),
                        payload,
                        promote_head: false,
                    });
                    self.sync_phase = SyncPhase::OutOfStep {
                        reason: format!(
                            "New project update \"{summary}\" arrived — click Load Update to get in step"
                        ),
                        session_rows_intact: false,
                    };
                    self.view.lock().unwrap().sync_phase = self.sync_phase.clone();
                    if let Some(b) = &self.bridge {
                        b.show_hint(format!(
                            "FLMP: Update ready ({summary}) — click Load Update in FLMP"
                        ));
                    }
                }
                (self.repaint)();
            }
            HostEvent::CheckpointRejected {
                author,
                rejected_hash,
                summary,
                head_checkpoint_hash,
                project_generation,
            } => {
                remove_quarantined_by_hash(&self.view, &self.ckpt_store, rejected_hash);
                let my_id = self.view.lock().unwrap().my_peer_id;
                if Some(author) == my_id {
                    // Host saved at the exact same moment as a collaborator whose save arrived first.
                    self.pending_commit_hash = None;
                    self.suppress_auto_load_until_manual = true;
                    self.enter_generation(project_generation, head_checkpoint_hash);
                    self.sync_phase = SyncPhase::OutOfStep {
                        reason: "A collaborator saved just before you — click Load Update to stay on the same beat (your local save is still safely on disk).".into(),
                        session_rows_intact: false,
                    };
                    {
                        let mut v = self.view.lock().unwrap();
                        v.sync_phase = self.sync_phase.clone();
                        v.status_banner = Some(
                            "A collaborator saved at the same moment — kept their beat so neither computer swaps projects. Your save is safely on disk; click Load Update to sync up.".into(),
                        );
                        v.push_log(format!(
                            "Kept collaborator's beat instead of \"{summary}\" to prevent a simultaneous-save swap (your file is safely on disk)."
                        ));
                    }
                    if let Some(b) = &self.bridge {
                        b.show_hint(
                            "FLMP: Collaborator saved just before you — click Load Update in FLMP (your save is safe on disk)",
                        );
                    }
                } else {
                    let who = self.view.lock().unwrap().peer_name(author);
                    self.view.lock().unwrap().push_log(format!(
                        "{who} saved \"{summary}\" at the same moment — kept the current session beat so neither computer swaps projects."
                    ));
                }
                (self.repaint)();
            }
            HostEvent::AssetAvailable { offer, .. } => {
                let missing =
                    track_remote_asset(&self.view, &self.cas, &mut self.tracked_manifests, offer);
                if let ActiveNet::Host(h) = &self.active_net {
                    for hash in missing {
                        let _ = h.cmd_tx.send(HostCommand::RequestChunk { hash });
                    }
                }
                (self.repaint)();
            }
            HostEvent::ChunkRequested { hash } => {
                if self.local_offered_chunks.contains(&hash)
                    && let Ok((compressed, raw_len, data)) =
                        self.cas.encode_wire_chunk(&hash, false)
                    && let ActiveNet::Host(h) = &self.active_net
                {
                    let _ = h.cmd_tx.send(HostCommand::SendCasChunk {
                        hash,
                        raw_len,
                        compressed,
                        data,
                    });
                }
            }
            HostEvent::CasChunkReceived {
                hash,
                raw_len,
                compressed,
                data,
            } => {
                let plugins_snap = self.installed_plugins.lock().unwrap().clone();
                let newly_ready = handle_received_chunk(
                    &self.view,
                    &self.cas,
                    &self.tracked_manifests,
                    &plugins_snap,
                    hash,
                    raw_len,
                    compressed,
                    &data,
                );
                if newly_ready {
                    if let Some(b) = &self.bridge {
                        b.show_hint("FLMP: Audio samples downloaded — update ready to load!");
                    }
                    self.maybe_auto_load_ready_checkpoint();
                }
                (self.repaint)();
            }
            HostEvent::Committed { rev, root_hash, .. } => {
                let mut v = self.view.lock().unwrap();
                v.rev = rev;
                v.root_hash_short = hex_short(&root_hash);
                (self.repaint)();
            }
        }
    }

    async fn handle_client_event(&mut self, cevt: ClientEvent) {
        match cevt {
            ClientEvent::PeerJoined(info) => {
                let mut v = self.view.lock().unwrap();
                v.push_log(format!("{} joined ({:?})", info.name, info.role));
                v.peers.retain(|p| p.info.id != info.id);
                v.peers.push(PeerUiEntry {
                    info,
                    presence: None,
                });
                (self.repaint)();
            }
            ClientEvent::PeerLeft(id) => {
                let mut v = self.view.lock().unwrap();
                let name = v.peer_name(id);
                v.peers.retain(|p| p.info.id != id);
                v.push_log(format!("{name} left"));
                (self.repaint)();
            }
            ClientEvent::ApplyToLocalFl(ops) => {
                let share_solo = {
                    let mut v = self.view.lock().unwrap();
                    record_names_from_ops(&mut v, &ops);
                    v.share_solo
                };
                if self.fl_version_supported
                    && let Some(b) = &self.bridge
                {
                    let filtered: Vec<LiveOp> = filter_solo_ops(ops, share_solo)
                        .into_iter()
                        .filter(|op| self.sync_phase.allows_live_target(op.target))
                        .collect();
                    if !filtered.is_empty() {
                        b.apply_ops(filtered);
                    }
                }
            }
            ClientEvent::RemotePreview { op, .. } => {
                if self.fl_version_supported
                    && self.sync_phase.allows_live_target(op.target)
                    && let Some(b) = &self.bridge
                {
                    b.apply_ops(vec![op]);
                }
            }
            ClientEvent::RemotePresence(pres) => {
                let (peer_bgr, moved_hint) = {
                    let mut v = self.view.lock().unwrap();
                    let bgr = v
                        .peers
                        .iter()
                        .find(|p| p.info.id == pres.peer)
                        .map(|p| rgb_to_fl_bgr(p.info.color))
                        .unwrap_or(0x0055AAFF);
                    (bgr, v.set_peer_presence(pres.clone()))
                };
                if let Some(b) = &self.bridge {
                    b.highlight_peer(
                        peer_bgr,
                        pres.selected_channel as i16,
                        pres.selected_mixer as i16,
                        1500,
                    );
                    // Out of step, the hint bar belongs to the sync warnings.
                    if let Some(hint) = moved_hint
                        && self.sync_phase.is_live()
                    {
                        b.show_hint(hint);
                    }
                }
                (self.repaint)();
            }
            ClientEvent::BatonChanged(holder) => {
                self.view.lock().unwrap().baton_holder = holder;
                (self.repaint)();
            }
            ClientEvent::StructureActivity(notice) => {
                let who = {
                    let mut v = self.view.lock().unwrap();
                    let name = v.peer_name(notice.peer);
                    v.peer_structure_activity = Some((name.clone(), notice.summary.clone()));
                    v.push_log(format!("{name}: {}", notice.summary));
                    name
                };
                if let Some(b) = &self.bridge {
                    b.show_hint(format!(
                        "FLMP: {who} — {} (hold off adding plugins until synced)",
                        notice.summary
                    ));
                }
                if self.sync_phase.is_live() && self.local_topology != Some(notice.topology) {
                    self.sync_phase = SyncPhase::OutOfStep {
                        reason: format!(
                            "{who} {} — wait for their update before adding plugins",
                            notice.summary.to_lowercase()
                        ),
                        session_rows_intact: false,
                    };
                    self.view.lock().unwrap().sync_phase = self.sync_phase.clone();
                }
                (self.repaint)();
            }
            ClientEvent::GenerationChanged {
                project_generation,
                head_checkpoint_hash,
                topology,
            } => {
                self.enter_generation(project_generation, head_checkpoint_hash);
                if topology.is_some() {
                    self.session_topology = topology;
                }
                // If our own saved file just became the new head, confirm our local generation!
                if head_checkpoint_hash.is_some()
                    && head_checkpoint_hash == self.last_shared_flp_hash
                {
                    self.pending_commit_hash = None;
                    self.local_generation = project_generation;
                    clear_quarantined_checkpoints(&self.view, &self.ckpt_store);
                    if let ActiveNet::Client(c) = &self.active_net {
                        let _ = c
                            .cmd_tx
                            .send(ClientCommand::ConfirmLocalGeneration(self.local_generation));
                    }
                } else {
                    if self.pending_commit_hash.is_some() {
                        // Our simultaneous save lost the first-writer-wins race — hold off
                        // auto-loading so we don't silently reload over the user's screen,
                        // and explain clearly that their save is safely on disk.
                        self.pending_commit_hash = None;
                        self.suppress_auto_load_until_manual = true;
                        let mut v = self.view.lock().unwrap();
                        v.status_banner = Some(
                            "A collaborator saved at the same moment — kept their beat so neither computer swaps projects. Your save is safely on disk; click Load Update to sync up.".into(),
                        );
                        v.push_log(
                            "Simultaneous save resolved: kept collaborator's beat so neither computer swaps projects (your local save is safely on disk).",
                        );
                        drop(v);
                        if let Some(b) = &self.bridge {
                            b.show_hint(
                                "FLMP: Collaborator saved just before you — click Load Update in FLMP (your save is safe on disk)",
                            );
                        }
                    }
                    if self.local_generation != project_generation
                        && !matches!(
                            self.sync_phase,
                            SyncPhase::AwaitingProjectLoad | SyncPhase::LoadingCheckpoint { .. }
                        )
                    {
                        self.sync_phase = SyncPhase::OutOfStep {
                            reason: "A newer project update is ready — click Load Update to get back in step.".into(),
                            session_rows_intact: false,
                        };
                        self.view.lock().unwrap().sync_phase = self.sync_phase.clone();
                    }
                    self.maybe_auto_load_ready_checkpoint();
                }
                (self.repaint)();
            }
            ClientEvent::NotesCommitted { actor, batch, .. } => {
                let my_id = self.view.lock().unwrap().my_peer_id;
                if Some(actor) != my_id {
                    self.last_synced_notes.insert(
                        (batch.pattern, batch.channel),
                        normalize_notes_for_diff(&batch.notes),
                    );
                    if !self.sync_phase.applies_notes() || !self.fl_version_supported {
                        let key = (batch.pattern, batch.channel);
                        let mut v = self.view.lock().unwrap();
                        if v.pending_notes.len() < MAX_PENDING_NOTE_PATTERNS
                            || v.pending_notes.contains_key(&key)
                        {
                            v.pending_notes.insert(key, batch);
                        }
                        (self.repaint)();
                    } else {
                        self.auto_note_suppress_until =
                            Instant::now() + Duration::from_millis(1600);
                        let worker_gen = self
                            .active_session_gen
                            .load(std::sync::atomic::Ordering::Relaxed);
                        spawn_incoming_note_apply(
                            &self.view,
                            &self.bridge,
                            &self.pr_dir,
                            &self.note_sync_lock,
                            &self.active_session_gen,
                            worker_gen,
                            &self.repaint,
                            actor,
                            batch,
                        );
                    }
                }
            }
            ClientEvent::CheckpointReceived {
                checkpoint_rev,
                author,
                base_hash,
                parent_hash: _,
                mirror_rev: _,
                is_fork,
                new_hash,
                uncompressed_size,
                summary,
                required_plugins: _,
                bundled_samples,
                payload,
            } => {
                // Defensive guard: never queue or auto-load a losing simultaneous fork.
                if is_fork {
                    self.view.lock().unwrap().push_log(
                        "Ignored diverged simultaneous checkpoint to prevent project swap.",
                    );
                    (self.repaint)();
                    return;
                }
                if self.session_heads.is_superseded(&new_hash) {
                    self.view.lock().unwrap().push_log(format!(
                        "Skipped project update \"{summary}\": a newer one already replaced it."
                    ));
                    (self.repaint)();
                    return;
                }
                let plugins_snap = self.installed_plugins.lock().unwrap().clone();
                let ok = handle_incoming_checkpoint(
                    &self.view,
                    &self.ckpt_store,
                    &self.cas,
                    &self.tracked_manifests,
                    &plugins_snap,
                    self.last_approved_inspection.as_ref(),
                    checkpoint_rev,
                    author,
                    base_hash,
                    false,
                    new_hash,
                    uncompressed_size,
                    summary.clone(),
                    bundled_samples.clone(),
                    payload,
                );
                if ok && let Some(b) = &self.bridge {
                    if bundled_samples.is_empty() {
                        b.show_hint(format!(
                            "FLMP: Update ready ({summary}) — loading in FL Studio"
                        ));
                    } else {
                        b.show_hint(format!(
                            "FLMP: Receiving update ({summary}) + {} sample(s)...",
                            bundled_samples.len()
                        ));
                    }
                }
                if ok {
                    self.maybe_auto_load_ready_checkpoint();
                }
                (self.repaint)();
            }
            ClientEvent::AssetAvailable { offer, .. } => {
                let missing =
                    track_remote_asset(&self.view, &self.cas, &mut self.tracked_manifests, offer);
                if let ActiveNet::Client(c) = &self.active_net {
                    for hash in missing {
                        let _ = c.cmd_tx.send(ClientCommand::RequestChunk { hash });
                    }
                }
                (self.repaint)();
            }
            ClientEvent::ChunkRequested { hash } => {
                if self.local_offered_chunks.contains(&hash)
                    && let Ok((compressed, raw_len, data)) =
                        self.cas.encode_wire_chunk(&hash, false)
                    && let ActiveNet::Client(c) = &self.active_net
                {
                    let _ = c.cmd_tx.send(ClientCommand::SendCasChunk {
                        hash,
                        raw_len,
                        compressed,
                        data,
                    });
                }
            }
            ClientEvent::CasChunkReceived {
                hash,
                raw_len,
                compressed,
                data,
            } => {
                let plugins_snap = self.installed_plugins.lock().unwrap().clone();
                let newly_ready = handle_received_chunk(
                    &self.view,
                    &self.cas,
                    &self.tracked_manifests,
                    &plugins_snap,
                    hash,
                    raw_len,
                    compressed,
                    &data,
                );
                if newly_ready {
                    if let Some(b) = &self.bridge {
                        b.show_hint("FLMP: Audio samples downloaded — update ready to load!");
                    }
                    self.maybe_auto_load_ready_checkpoint();
                }
                (self.repaint)();
            }
            ClientEvent::OpRejected { reason, .. } => {
                if reason.contains("out of step") {
                    self.sync_phase = SyncPhase::OutOfStep {
                        reason: "Out of step with the session — click Load Update to reconnect."
                            .into(),
                        session_rows_intact: false,
                    };
                    self.view.lock().unwrap().sync_phase = self.sync_phase.clone();
                }
                self.view
                    .lock()
                    .unwrap()
                    .push_log(format!("Edit paused: {reason}"));
                (self.repaint)();
            }
            ClientEvent::Committed { rev, root_hash } => {
                let mut v = self.view.lock().unwrap();
                v.rev = rev;
                v.root_hash_short = hex_short(&root_hash);
                (self.repaint)();
            }
            ClientEvent::Disconnected(_) => {
                self.active_net = ActiveNet::None;
                self.active_session_gen
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                self.sync_phase = SyncPhase::Live;
                self.loading_started_at = None;
                self.ckpt_store.clear_quarantine();
                self.tracked_manifests.clear();
                self.local_offered_chunks.clear();
                self.last_synced_notes.clear();
                self.last_shared_flp_hash = None;
                self.session_heads.clear();
                self.pending_commit_hash = None;
                self.suppress_auto_load_until_manual = false;
                self.last_seen_flp_mtime = None;
                self.pending_flp_probe = None;
                if let Some(target) = &self.reconnect_target
                    && self.reconnect_attempt < MAX_RECONNECT_ATTEMPTS
                {
                    self.reconnect_attempt += 1;
                    let delay_s = 1u64 << (self.reconnect_attempt - 1).min(3);
                    self.reconnect_due_at = Some(Instant::now() + Duration::from_secs(delay_s));
                    let mut v = self.view.lock().unwrap();
                    v.mode = SessionMode::Reconnecting {
                        session_name: target.session_name.clone(),
                        attempt: self.reconnect_attempt,
                    };
                    v.peers.clear();
                    v.baton_holder = None;
                    v.awaiting_project_load = false;
                    v.quarantined_checkpoints.clear();
                    v.pending_notes.clear();
                    v.assets.clear();
                    v.status_banner = Some(format!(
                        "Connection lost — reconnecting (attempt {}/{})...",
                        self.reconnect_attempt, MAX_RECONNECT_ATTEMPTS
                    ));
                    v.push_log(format!(
                                "Disconnected — auto-reconnecting in {delay_s}s (attempt {}/{MAX_RECONNECT_ATTEMPTS}).",
                                self.reconnect_attempt
                            ));
                    (self.repaint)();
                    return;
                }
                self.reconnect_target = None;
                self.reconnect_attempt = 0;
                self.reconnect_due_at = None;
                if let Some(b) = &self.bridge {
                    b.cancel_save();
                }
                restore_ambient_live_bridge(
                    &mut self.bridge,
                    &mut self.bridge_is_mock,
                    &self.daemon_port,
                    &self.fl_port,
                    &self.view,
                );
                {
                    let mut v = self.view.lock().unwrap();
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
                spawn_session_probes(&self.view, &self.repaint);
                (self.repaint)();
            }
        }
    }

    pub(super) fn handle_note_outcome(&mut self, note_out: NoteWorkerOutcome) {
        let cur_gen = self
            .active_session_gen
            .load(std::sync::atomic::Ordering::Relaxed);
        match note_out {
            NoteWorkerOutcome::ReadLocal {
                session_gen,
                pattern,
                channel,
                manual,
                result,
            } => {
                if session_gen != cur_gen || matches!(self.active_net, ActiveNet::None) {
                    return;
                }
                match result {
                    Ok(Some(batch)) => {
                        let norm = normalize_notes_for_diff(&batch.notes);
                        let changed =
                            self.last_synced_notes.get(&(pattern, channel)) != Some(&norm);
                        if manual || changed {
                            let count = batch.notes.len();
                            self.last_synced_notes.insert((pattern, channel), norm);
                            match &self.active_net {
                                ActiveNet::Host(h) => {
                                    let _ = h.cmd_tx.send(HostCommand::ProposeNotes(batch));
                                }
                                ActiveNet::Client(c) => {
                                    let _ = c.cmd_tx.send(ClientCommand::ProposeNotes(batch));
                                }
                                ActiveNet::None => {}
                            }
                            let mut v = self.view.lock().unwrap();
                            if manual {
                                v.error_banner = None;
                                v.status_banner = Some(format!(
                                    "Sent {count} Piano Roll notes (Pattern {pattern})"
                                ));
                            }
                            v.push_log(format!(
                                "Synced {count} Piano Roll notes (Pat {pattern}, Ch {channel})"
                            ));
                            (self.repaint)();
                        }
                    }
                    Ok(None) if manual => {
                        self.view.lock().unwrap().error_banner = Some(
                                    "Could not read Piano Roll notes — make sure FL Studio is open and connected.".into(),
                                );
                        (self.repaint)();
                    }
                    Ok(None) => {}
                    Err(err) if manual => {
                        self.view.lock().unwrap().error_banner =
                            Some(format!("Note sync error: {err}"));
                        (self.repaint)();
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
                if session_gen != cur_gen || matches!(self.active_net, ActiveNet::None) {
                    return;
                }
                for (key, notes) in &applied {
                    self.last_synced_notes
                        .insert(*key, normalize_notes_for_diff(notes));
                }
                let mut v = self.view.lock().unwrap();
                for (key, _) in &applied {
                    v.pending_notes.remove(key);
                }
                for key in &poisoned {
                    v.pending_notes.remove(key);
                }
                if manual {
                    if applied.is_empty() {
                        v.error_banner = Some(
                            "Could not apply Piano Roll notes — make sure FL Studio is open."
                                .into(),
                        );
                    } else {
                        v.error_banner = None;
                        v.push_log(format!(
                            "Applied {} pending Piano Roll pattern(s).",
                            applied.len()
                        ));
                    }
                }
                (self.repaint)();
            }
        }
    }

    pub(super) fn handle_join_progress(&mut self, gen_id: u64, stage_msg: String) {
        if gen_id == self.active_join_gen && self.join_in_flight {
            self.view.lock().unwrap().status_banner = Some(stage_msg);
            (self.repaint)();
        }
    }

    pub(super) async fn handle_join_outcome(&mut self, joined: JoinWorkerOutcome) {
        if joined.gen_id != self.active_join_gen {
            if let Ok(stale) = joined.result {
                stale.shutdown().await;
            }
            return;
        }
        self.join_in_flight = false;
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
                self.active_session_gen
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let init_ops = client.initial_ops.clone();
                let init_notes = client.initial_notes.clone();
                self.session_heads.clear();
                if let Some(head) = client.initial_head_checkpoint_hash {
                    self.session_heads.announce(head);
                }
                self.pending_commit_hash = None;
                self.suppress_auto_load_until_manual = false;
                self.session_generation = client.initial_project_generation;
                self.local_generation = client.initial_project_generation;
                self.session_topology = client.initial_topology;
                let (already_fl_connected, has_known_project) = {
                    let mut v = self.view.lock().unwrap();
                    let prev_proj = v
                        .prefs
                        .previous_sessions
                        .iter()
                        .find(|s| s.id == session_id)
                        .and_then(|s| s.project_path.clone())
                        .filter(|p| p.is_file());
                    let known = prev_proj.is_some();
                    if let Some(p) = &prev_proj {
                        self.last_approved_inspection = inspect_flp_file(p).ok();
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
                        self.last_synced_notes
                            .insert(k, normalize_notes_for_diff(&nb.notes));
                        if v.pending_notes.len() < MAX_PENDING_NOTE_PATTERNS {
                            v.pending_notes.insert(k, nb);
                        }
                    }
                    v.last_journal_path = Some(journal_path.clone());
                    if let Some(p) = &prev_proj {
                        self.last_shared_flp_hash = valid_flp_blake3(p);
                        self.last_seen_flp_mtime = file_mtime(p).map(|t| (p.clone(), t));
                    }
                    v.active_project_path = prev_proj.clone();
                    v.active_session_id = Some(session_id.clone());
                    v.awaiting_project_load = !(known || self.bridge_is_mock);
                    v.sync_phase = if known || self.bridge_is_mock {
                        SyncPhase::Live
                    } else {
                        SyncPhase::AwaitingProjectLoad
                    };
                    v.local_structure_dirty = None;
                    v.peer_structure_activity = None;
                    v.active_missing_plugins.clear();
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
                    v.prefs.save(&self.data_root);
                    v.error_banner = None;
                    v.status_banner = None;
                    v.push_log(format!("Joined \"{}\"", client.session_name));
                    (v.fl_connected, known)
                };
                self.sync_phase = if has_known_project || self.bridge_is_mock {
                    SyncPhase::Live
                } else {
                    SyncPhase::AwaitingProjectLoad
                };
                self.loading_started_at = None;
                self.reconnect_attempt = 0;
                self.reconnect_due_at = None;
                if let Some(t) = &mut self.reconnect_target {
                    t.session_name = client.session_name.clone();
                }
                if self.sync_phase.is_live()
                    && already_fl_connected
                    && self.fl_version_supported
                    && let Some(b) = &self.bridge
                {
                    b.apply_ops(init_ops);
                }
                self.active_net = ActiveNet::Client(client);
            }
            Err(err) => {
                let session_id = parsed.host_id_hex();
                let fatal_reject = matches!(err, flmp_net::NetError::Rejected(_));
                if !fatal_reject
                    && self.reconnect_attempt > 0
                    && self.reconnect_attempt < MAX_RECONNECT_ATTEMPTS
                    && let Some(target) = &self.reconnect_target
                {
                    self.reconnect_attempt += 1;
                    let delay_s = 1u64 << (self.reconnect_attempt - 1).min(3);
                    self.reconnect_due_at = Some(Instant::now() + Duration::from_secs(delay_s));
                    let mut v = self.view.lock().unwrap();
                    v.mode = SessionMode::Reconnecting {
                        session_name: target.session_name.clone(),
                        attempt: self.reconnect_attempt,
                    };
                    v.status_banner = Some(format!(
                        "Host unreachable — retrying in {delay_s}s ({}/{})...",
                        self.reconnect_attempt, MAX_RECONNECT_ATTEMPTS
                    ));
                } else {
                    self.reconnect_target = None;
                    self.reconnect_attempt = 0;
                    self.reconnect_due_at = None;
                    let mut v = self.view.lock().unwrap();
                    v.mode = SessionMode::Idle;
                    v.status_banner = None;
                    v.session_online
                        .insert(session_id, SessionOnlineState::Offline);
                    v.error_banner = Some(format_join_error(&err));
                }
            }
        }
        (self.repaint)();
    }
}
