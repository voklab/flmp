//! UI action handlers for the active session runtime.

use super::runtime::SessionRuntime;
use super::*;

impl SessionRuntime {
    pub(super) async fn handle_ui_action(&mut self, action: UiAction) {
        match action {
            UiAction::RefreshStatus => {
                let view_c = self.view.clone();
                let dp = self.daemon_port.clone();
                let fp = self.fl_port.clone();
                let repaint_c = self.repaint.clone();
                let live = self.bridge.is_some() && !self.bridge_is_mock;
                tokio::task::spawn_blocking(move || {
                    refresh_local_status(&view_c, &dp, &fp, live);
                    repaint_c();
                });
            }
            UiAction::RunSetup => {
                match install_and_provision(
                    None,
                    Some(&self.daemon_port),
                    Some(&self.fl_port),
                    true,
                ) {
                    Ok(rep) => {
                        if self.bridge.is_none()
                            && let Ok(b) =
                                open_bridge_for_ui(false, &self.daemon_port, &self.fl_port)
                        {
                            self.bridge = Some(b);
                            self.bridge_is_mock = false;
                        }
                        let mut v = self.view.lock().unwrap();
                        v.error_banner = None;
                        if rep.fl_was_running {
                            v.fl_restart = FlRestart::Needed;
                            v.status_banner = None;
                        } else {
                            v.status_banner = Some(
                                "FL Studio bridge ready! Open FL Studio to start collaborating."
                                    .into(),
                            );
                        }
                        v.push_log("FL Studio sync bridge configured.");
                    }
                    Err(err) => {
                        let mut v = self.view.lock().unwrap();
                        v.error_banner = Some(format!("Could not set up FL Studio bridge: {err}"));
                    }
                }
                refresh_local_status(
                    &self.view,
                    &self.daemon_port,
                    &self.fl_port,
                    self.bridge.is_some() && !self.bridge_is_mock,
                );
                (self.repaint)();
            }
            UiAction::RestartFlStudio => {
                let fl_pref = {
                    let mut v = self.view.lock().unwrap();
                    if v.fl_restart == FlRestart::Restarting {
                        return;
                    }
                    v.fl_restart = FlRestart::Restarting;
                    v.error_banner = None;
                    v.prefs.fl_studio_path.clone()
                };
                (self.repaint)();
                let view_c = self.view.clone();
                let dp = self.daemon_port.clone();
                let fp = self.fl_port.clone();
                let repaint_c = self.repaint.clone();
                let live = self.bridge.is_some() && !self.bridge_is_mock;
                tokio::task::spawn_blocking(move || {
                    let outcome = restart_fl_studio(
                        FL_QUIT_WAIT_POLLS,
                        is_fl_studio_running,
                        || request_fl_studio_quit().map_err(|e| e.to_string()),
                        || std::thread::sleep(FL_QUIT_POLL_INTERVAL),
                        || {
                            let fl_path = fl_pref
                                .or_else(detect_fl_studio_path)
                                .ok_or("Locate FL Studio first using Scan or Browse.")?;
                            install_and_provision(None, Some(&dp), Some(&fp), true)
                                .map_err(|e| e.to_string())?;
                            launch_fl_studio(&fl_path, None).map_err(|e| e.to_string())
                        },
                    );
                    {
                        let mut v = view_c.lock().unwrap();
                        match outcome {
                            FlRestartOutcome::Relaunched => {
                                v.fl_restart = FlRestart::NotNeeded;
                                v.status_banner = Some("Opening FL Studio...".into());
                            }
                            FlRestartOutcome::StillOpen => v.fl_restart = FlRestart::StillOpen,
                            FlRestartOutcome::QuitFailed(err) => {
                                v.fl_restart = FlRestart::Needed;
                                v.error_banner = Some(format!(
                                    "Could not close FL Studio: {err}. Close it yourself, then open it again."
                                ));
                            }
                            FlRestartOutcome::LaunchFailed(err) => {
                                v.fl_restart = FlRestart::NotNeeded;
                                v.error_banner = Some(format!("Could not open FL Studio: {err}"));
                            }
                        }
                    }
                    refresh_local_status(&view_c, &dp, &fp, live);
                    repaint_c();
                });
            }
            UiAction::UpdateProfile {
                user_name,
                color_idx,
                internet_mode,
            } => {
                let mut v = self.view.lock().unwrap();
                v.prefs.user_name = user_name;
                v.prefs.color_idx = color_idx;
                v.prefs.internet_mode = internet_mode;
                v.prefs.save(&self.data_root);
            }
            UiAction::ScanFlStudio => {
                let view_c = self.view.clone();
                let data_root_c = self.data_root.clone();
                let repaint_c = self.repaint.clone();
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
                let mut v = self.view.lock().unwrap();
                if let Some(norm) = normalize_fl_install_path(&path) {
                    let label = fl_display_name(&norm);
                    v.prefs.fl_studio_path = Some(norm);
                    v.prefs.save(&self.data_root);
                    v.error_banner = None;
                    v.status_banner = Some(format!("Selected {label}"));
                } else {
                    v.error_banner = Some(
                        "That path doesn't look like an FL Studio app or FL64.exe executable."
                            .into(),
                    );
                }
                (self.repaint)();
            }
            UiAction::LaunchFlStudio { open_project } => {
                let (fl_opt, proj_opt) = {
                    let v = self.view.lock().unwrap();
                    let p = if open_project {
                        v.active_project_path
                            .clone()
                            .or_else(|| v.prefs.selected_project.clone())
                    } else {
                        None
                    };
                    (v.prefs.fl_studio_path.clone(), p)
                };
                let view_c = self.view.clone();
                let dp = self.daemon_port.clone();
                let fp = self.fl_port.clone();
                let data_root_c = self.data_root.clone();
                let repaint_c = self.repaint.clone();
                let live = self.bridge.is_some() && !self.bridge_is_mock;
                tokio::task::spawn_blocking(move || {
                    let resolved_fl = fl_opt.or_else(detect_fl_studio_path);
                    let Some(fl_path) = resolved_fl else {
                        view_c.lock().unwrap().error_banner =
                            Some("Locate FL Studio first using Scan or Browse.".into());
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
                    self.last_shared_flp_hash = valid_flp_blake3(p);
                    self.last_seen_flp_mtime = file_mtime(p).map(|t| (p.clone(), t));
                } else {
                    self.last_shared_flp_hash = None;
                    self.last_seen_flp_mtime = None;
                }
                let mut v = self.view.lock().unwrap();
                v.prefs.set_project(project.clone());
                v.active_project_path = project.clone();
                if let Some(sid) = v.active_session_id.clone()
                    && let Some(entry) = v.prefs.previous_sessions.iter_mut().find(|s| s.id == sid)
                {
                    entry.project_path = project;
                }
                v.prefs.save(&self.data_root);
                (self.repaint)();
            }
            UiAction::ProbePreviousSessions => {
                spawn_session_probes(&self.view, &self.repaint);
            }
            UiAction::RemovePreviousSession(id) => {
                let mut v = self.view.lock().unwrap();
                v.prefs.remove_session(&id);
                v.session_online.remove(&id);
                v.prefs.save(&self.data_root);
                (self.repaint)();
            }
            UiAction::RenamePreviousSession { id, name } => {
                let mut v = self.view.lock().unwrap();
                v.prefs.rename_session(&id, &name);
                v.prefs.save(&self.data_root);
                (self.repaint)();
            }
            UiAction::RemoveRecentProject(project) => {
                let mut v = self.view.lock().unwrap();
                v.prefs.remove_recent_project(&project);
                v.prefs.save(&self.data_root);
                (self.repaint)();
            }
            UiAction::DeleteProjectFromDisk(project) => {
                if !matches!(self.active_net, ActiveNet::None)
                    || self.join_in_flight
                    || self.reconnect_due_at.is_some()
                {
                    self.view.lock().unwrap().error_banner =
                        Some("Leave the session before deleting a project from disk.".into());
                    (self.repaint)();
                    return;
                }
                let plan = ProjectRemoval::plan(
                    &project,
                    &self.view.lock().unwrap().prefs,
                    &flmp_data_root().join("journals"),
                );
                // With no session running these only hold the last session's cached updates.
                self.ckpt_store.reset_base();
                self.ckpt_store.clear_quarantine();
                let view_c = self.view.clone();
                let data_root_c = self.data_root.clone();
                let repaint_c = self.repaint.clone();
                tokio::task::spawn_blocking(move || {
                    let outcome = plan.carry_out(|p| move_to_trash(p).map_err(|e| e.to_string()));
                    let name = plan
                        .project
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("The project");
                    let mut v = view_c.lock().unwrap();
                    match outcome {
                        Ok(left_behind) => {
                            plan.forget(&mut v.prefs);
                            v.prefs.save(&data_root_c);
                            for id in &plan.session_ids {
                                v.session_online.remove(id);
                            }
                            if v.active_project_path.as_ref().is_some_and(|open| {
                                *open == plan.project || plan.flmp_copies.contains(open)
                            }) {
                                v.active_project_path = None;
                            }
                            v.push_log(format!(
                                "Moved {} to the {TRASH_NAME}",
                                plan.project.display()
                            ));
                            if left_behind.is_empty() {
                                v.error_banner = None;
                                v.status_banner = Some(format!("{name} is in the {TRASH_NAME}."));
                            } else {
                                v.error_banner = Some(format!(
                                    "{name} is in the {TRASH_NAME}, but {} of its copies could not be moved.",
                                    left_behind.len()
                                ));
                            }
                        }
                        Err(err) => {
                            v.error_banner = Some(format!("Nothing was deleted: {err}"));
                        }
                    }
                    drop(v);
                    repaint_c();
                });
            }
            UiAction::RevealSamplesFolder => {
                let dir = samples_output_dir();
                let _ = std::fs::create_dir_all(&dir);
                reveal_in_file_manager(&dir);
            }
            UiAction::CheckForUpdates => {
                // Never run update checks while a collaboration session is active.
                if !matches!(self.active_net, ActiveNet::None) {
                    return;
                }
                {
                    let mut v = self.view.lock().unwrap();
                    if matches!(
                        v.update_state,
                        UpdateState::Updating { .. } | UpdateState::Reverting
                    ) {
                        return;
                    }
                    v.update_state = UpdateState::Checking;
                }
                (self.repaint)();
                let view_c = self.view.clone();
                let repaint_c = self.repaint.clone();
                let data_root_c = self.data_root.clone();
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
                if !matches!(self.active_net, ActiveNet::None) {
                    return;
                }
                let prior_update_state = {
                    let mut v = self.view.lock().unwrap();
                    if matches!(
                        v.update_state,
                        UpdateState::Updating { .. } | UpdateState::Reverting
                    ) {
                        return;
                    }
                    let prev = v.update_state.clone();
                    v.update_state = UpdateState::Updating {
                        stage: "Starting update...".into(),
                    };
                    v.error_banner = None;
                    v.status_banner = None;
                    prev
                };
                (self.repaint)();
                let view_c = self.view.clone();
                let dp = self.daemon_port.clone();
                let fp = self.fl_port.clone();
                let data_root_c = self.data_root.clone();
                let repaint_c = self.repaint.clone();
                tokio::task::spawn_blocking(move || {
                    let stage_view = view_c.clone();
                    let stage_repaint = repaint_c.clone();
                    let res = run_auto_update(
                        &data_root_c,
                        &prior_update_state,
                        move |stage| {
                            let mut v = stage_view.lock().unwrap();
                            v.update_state = UpdateState::Updating {
                                stage: stage.to_string(),
                            };
                            drop(v);
                            stage_repaint();
                        },
                        || {
                            let _ = install_and_provision(
                                None,
                                Some(&dp),
                                Some(&fp),
                                !is_fl_studio_running(),
                            );
                        },
                    );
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
                                trigger_relaunch(&exe_path, repo.as_deref());
                            } else {
                                v.update_state = UpdateState::UpToDate;
                                v.status_banner = Some(
                                    "Update installed — restart FLMP after your session finishes."
                                        .into(),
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
                if !matches!(self.active_net, ActiveNet::None) {
                    return;
                }
                {
                    let mut v = self.view.lock().unwrap();
                    if matches!(
                        v.update_state,
                        UpdateState::Updating { .. } | UpdateState::Reverting
                    ) {
                        return;
                    }
                    v.update_state = UpdateState::Reverting;
                    v.error_banner = None;
                    v.status_banner = Some("Reverting to previous version...".into());
                }
                (self.repaint)();
                let view_c = self.view.clone();
                let fl_port_c = self.fl_port.clone();
                let data_root_c = self.data_root.clone();
                let repaint_c = self.repaint.clone();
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
                if !matches!(self.active_net, ActiveNet::None) {
                    return;
                }
                // Close live MIDI bridge handles first so no port or DLL lock remains open.
                if let Some(old) = self.bridge.take() {
                    old.shutdown();
                }
                self.bridge_is_mock = false;
                {
                    let mut v = self.view.lock().unwrap();
                    v.fl_connected = false;
                    v.error_banner = None;
                    v.status_banner = Some("Uninstalling FLMP...".into());
                }
                (self.repaint)();
                let view_c = self.view.clone();
                let fl_port_c = self.fl_port.clone();
                let data_root_c = self.data_root.clone();
                let repaint_c = self.repaint.clone();
                tokio::task::spawn_blocking(move || {
                    match crate::uninstall::run_full_uninstall(&data_root_c, &fl_port_c, true) {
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
                self.action_start_host(
                    session_name,
                    user_name,
                    color,
                    net_mode,
                    mock_fl,
                    project_path,
                    resume_session,
                )
                .await;
            }
            UiAction::JoinSession {
                ticket,
                user_name,
                color,
                net_mode,
                mock_fl,
            } => {
                self.action_join_session(ticket, user_name, color, net_mode, mock_fl)
                    .await;
            }
            UiAction::Disconnect => {
                self.join_in_flight = false;
                self.active_join_gen = self.active_join_gen.wrapping_add(1);
                self.active_session_gen
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                self.sync_phase = SyncPhase::Live;
                self.loading_started_at = None;
                self.session_generation = 0;
                self.local_generation = 0;
                self.session_topology = None;
                self.reconnect_target = None;
                self.reconnect_attempt = 0;
                self.reconnect_due_at = None;
                shutdown_net_only(&mut self.active_net).await;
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
                    v.mode = SessionMode::Idle;
                    v.editor_ticket = None;
                    v.readonly_ticket = None;
                    v.peers.clear();
                    v.baton_holder = None;
                    v.active_session_id = None;
                    v.awaiting_project_load = false;
                    v.sync_phase = SyncPhase::Live;
                    v.local_structure_dirty = None;
                    v.peer_structure_activity = None;
                    v.active_missing_plugins.clear();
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
                spawn_session_probes(&self.view, &self.repaint);
                (self.repaint)();
            }
            UiAction::ArmLiveSyncOnCurrentProject => {
                if !matches!(self.active_net, ActiveNet::None) && !self.sync_phase.is_live() {
                    self.sync_phase = SyncPhase::Live;
                    self.loading_started_at = None;
                    self.local_generation = self.session_generation;
                    self.session_topology = self.local_topology;
                    {
                        let mut v = self.view.lock().unwrap();
                        v.awaiting_project_load = false;
                        v.sync_phase = SyncPhase::Live;
                        v.local_structure_dirty = None;
                        v.push_log("Live sync enabled for currently open FL project.");
                    }
                    match &self.active_net {
                        ActiveNet::Client(c) => {
                            let _ = c
                                .cmd_tx
                                .send(ClientCommand::ConfirmLocalGeneration(self.local_generation));
                            let _ = c.cmd_tx.send(ClientCommand::RequestSnapshot);
                        }
                        ActiveNet::Host(h) => {
                            if let Some(topo) = self.local_topology {
                                let _ = h.cmd_tx.send(HostCommand::UpdateTopology(topo));
                            }
                        }
                        ActiveNet::None => {}
                    }
                    (self.repaint)();
                }
            }
            UiAction::SyncStructureNow => {
                let (linked_opt, fl_conn) = {
                    let v = self.view.lock().unwrap();
                    (v.active_project_path.clone(), v.fl_connected)
                };
                if !fl_conn {
                    self.view.lock().unwrap().error_banner = Some(
                        "Open FL Studio first so FLMP can save and sync your new sounds.".into(),
                    );
                    (self.repaint)();
                    return;
                }
                if linked_opt.is_none() {
                    let shortcut = if cfg!(target_os = "macos") {
                        "Cmd+S"
                    } else {
                        "Ctrl+S"
                    };
                    self.view.lock().unwrap().status_banner = Some(format!(
                        "Save your project once in FL Studio ({shortcut}), then click Choose .flp to link it."
                    ));
                    (self.repaint)();
                    return;
                }
                if let Some(b) = &self.bridge {
                    // MIDI `FPT_Save` runs directly inside FL Studio without needing to steal OS focus.
                    b.trigger_save(false);
                    let mut v = self.view.lock().unwrap();
                    v.error_banner = None;
                    v.status_banner = Some("Saving in FL Studio and syncing new sounds...".into());
                    (self.repaint)();
                }
            }
            UiAction::SetShareSolo(enabled) => {
                let mut v = self.view.lock().unwrap();
                v.share_solo = enabled;
                v.push_log(if enabled {
                    "Private Solo Off — soloing tracks now syncs with everyone."
                } else {
                    "Private Solo On — soloing tracks stays private on your speakers."
                });
                (self.repaint)();
            }
            UiAction::SetAutoSync(enabled) => {
                if !enabled {
                    self.auto_sync_due_at = None;
                    if let Some(b) = &self.bridge {
                        b.cancel_save();
                    }
                }
                let mut v = self.view.lock().unwrap();
                v.auto_sync_enabled = enabled;
                v.push_log(if enabled {
                    "Auto-Sync On — new plugins, FX & samples sync automatically after a 3s pause."
                } else {
                    "Auto-Sync Off — click Sync New Sounds (or Cmd+S/Ctrl+S) to share changes."
                });
                (self.repaint)();
            }
            UiAction::SetAutoLoadUpdates(enabled) => {
                let mut v = self.view.lock().unwrap();
                v.auto_load_updates = enabled;
                v.push_log(if enabled {
                    "Auto-Load On — incoming updates open in FL Studio automatically when idle."
                } else {
                    "Auto-Load Off — click Load Update in FL when you're ready."
                });
                (self.repaint)();
            }
            UiAction::UndoMyEdit => match &self.active_net {
                ActiveNet::Host(h) => {
                    let _ = h.cmd_tx.send(HostCommand::LocalUndo);
                }
                ActiveNet::Client(c) => {
                    let _ = c.cmd_tx.send(ClientCommand::RequestUndo);
                }
                ActiveNet::None => {}
            },
            UiAction::CommitCheckpoint { flp_path, summary } => {
                self.action_commit_checkpoint(flp_path, summary);
            }
            UiAction::ApproveCheckpoint {
                author_id,
                checkpoint_rev,
                expected_hash,
                dest_path,
                open_in_fl,
            } => {
                self.action_approve_checkpoint(
                    author_id,
                    checkpoint_rev,
                    expected_hash,
                    dest_path,
                    open_in_fl,
                );
            }
            UiAction::DismissCheckpoint {
                author_id,
                checkpoint_rev,
                expected_hash,
            } => {
                let mut v = self.view.lock().unwrap();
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
                        self.ckpt_store.dismiss_quarantined(&item.quarantined);
                    }
                    v.push_log("Dismissed incoming project version.");
                }
                (self.repaint)();
            }
            UiAction::ClearErrorBanner => {
                self.view.lock().unwrap().error_banner = None;
                (self.repaint)();
            }
            UiAction::ClearStatusBanner => {
                self.view.lock().unwrap().status_banner = None;
                (self.repaint)();
            }
            UiAction::MarkChangelogSeen => {
                let mut v = self.view.lock().unwrap();
                v.prefs.last_seen_version = Some(env!("CARGO_PKG_VERSION").into());
                v.prefs.save(&self.data_root);
            }
            UiAction::SetWhatsNewHidden(hidden) => {
                let mut v = self.view.lock().unwrap();
                v.prefs.hide_whats_new = hidden;
                v.prefs.save(&self.data_root);
            }
            UiAction::PushActiveNotes => {
                if let Some(b) = &self.bridge {
                    let (pat, ch, fl_path) = {
                        let v = self.view.lock().unwrap();
                        (
                            v.current_pattern,
                            v.current_channel,
                            v.prefs.fl_studio_path.clone(),
                        )
                    };
                    self.auto_note_suppress_until = Instant::now() + Duration::from_millis(1800);
                    let cmd_tx = b.cmd_tx.clone();
                    let pr_dir_c = self.pr_dir.clone();
                    let lock = self.note_sync_lock.clone();
                    let done_tx = self.note_done_tx.clone();
                    let worker_gen = self
                        .active_session_gen
                        .load(std::sync::atomic::Ordering::Relaxed);
                    let gen_ref = self.active_session_gen.clone();
                    tokio::spawn(async move {
                        let _guard = lock.lock().await;
                        if gen_ref.load(std::sync::atomic::Ordering::Relaxed) != worker_gen {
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
                if let Some(b) = &self.bridge {
                    let (pending, fl_path) = {
                        let v = self.view.lock().unwrap();
                        (
                            v.pending_notes
                                .iter()
                                .map(|(&k, batch)| (k, batch.clone()))
                                .collect::<Vec<_>>(),
                            v.prefs.fl_studio_path.clone(),
                        )
                    };
                    if !pending.is_empty() {
                        self.auto_note_suppress_until =
                            Instant::now() + Duration::from_millis(1800);
                        let cmd_tx = b.cmd_tx.clone();
                        let pr_dir_c = self.pr_dir.clone();
                        let lock = self.note_sync_lock.clone();
                        let done_tx = self.note_done_tx.clone();
                        let worker_gen = self
                            .active_session_gen
                            .load(std::sync::atomic::Ordering::Relaxed);
                        let gen_ref = self.active_session_gen.clone();
                        tokio::spawn(async move {
                            let _guard = lock.lock().await;
                            let mut applied = Vec::new();
                            let mut poisoned = Vec::new();
                            for (idx, (key, batch)) in pending.into_iter().enumerate() {
                                if gen_ref.load(std::sync::atomic::Ordering::Relaxed) != worker_gen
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
            UiAction::ShareStem {
                file_path,
                target_plugin,
            } => {
                match self
                    .cas
                    .ingest_file(&file_path, true, target_plugin.clone())
                {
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
                            self.view.lock().unwrap().error_banner = Some(
                                        "Only standard audio files (.wav, .flac, .ogg, .mp3, .m4a, .aiff) up to 256 MB can be shared.".into(),
                                    );
                            (self.repaint)();
                            return;
                        }
                        for c in &manifest.chunks {
                            self.local_offered_chunks.insert(c.hash);
                        }
                        self.tracked_manifests
                            .insert(manifest.file_hash, manifest.clone());
                        match &self.active_net {
                            ActiveNet::Host(h) => {
                                let _ = h.cmd_tx.send(HostCommand::AnnounceAsset(offer));
                            }
                            ActiveNet::Client(c) => {
                                let _ = c.cmd_tx.send(ClientCommand::AnnounceAsset(offer));
                            }
                            ActiveNet::None => {}
                        }
                        let mut v = self.view.lock().unwrap();
                        v.assets.push(AssetUiEntry {
                            file_name: manifest.file_name.clone(),
                            file_hash: manifest.file_hash,
                            chunks_ready: manifest.chunks.len(),
                            chunks_total: manifest.chunks.len(),
                            materialized_path: Some(file_path),
                        });
                        v.push_log(format!(
                            "Shared frozen stem {} ({} chunks)",
                            manifest.file_name,
                            manifest.chunks.len()
                        ));
                    }
                    Err(err) => {
                        self.view.lock().unwrap().error_banner =
                            Some(format!("Failed to ingest stem: {err}"));
                    }
                }
                (self.repaint)();
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn action_start_host(
        &mut self,
        session_name: String,
        user_name: String,
        color: [u8; 3],
        net_mode: NetMode,
        mock_fl: bool,
        project_path: Option<PathBuf>,
        resume_session: Option<Box<CachedSession>>,
    ) {
        self.reconnect_target = None;
        self.reconnect_attempt = 0;
        self.reconnect_due_at = None;
        shutdown_net_only(&mut self.active_net).await;
        self.host_seeded = false;
        self.ckpt_store.reset_base();
        self.next_ckpt_rev = 1;

        if !mock_fl && !are_scripts_installed(None) {
            let _ = install_and_provision(None, Some(&self.daemon_port), Some(&self.fl_port), true);
        }

        if !ensure_session_bridge(
            &mut self.bridge,
            &mut self.bridge_is_mock,
            mock_fl,
            &self.daemon_port,
            &self.fl_port,
            &self.view,
        ) {
            (self.repaint)();
            return;
        }

        let resume_ref = resume_session.as_deref();
        let journal_path = resume_ref
            .and_then(|s| s.journal_path.clone())
            .unwrap_or_else(|| {
                let gen_id = self
                    .active_session_gen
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
            .and_then(|p| OpJournal::replay_into_mirror(p).ok())
            .map(|(mirror, _, _)| mirror);

        let host_res = match resume_ref.and_then(|s| s.host_credentials.clone()) {
            Some(creds) => SessionHost::resume(cfg, creds, replay_mirror).await,
            None => match replay_mirror {
                Some(mirror) => SessionHost::rehost(cfg, mirror).await,
                None => SessionHost::start(cfg).await,
            },
        };

        match host_res {
            Ok(host) => {
                self.join_in_flight = false;
                self.active_join_gen = self.active_join_gen.wrapping_add(1);
                self.active_session_gen
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                self.sync_phase = SyncPhase::Live;
                self.loading_started_at = None;
                self.session_generation = 0;
                self.local_generation = 0;
                self.session_topology = self.local_topology;
                self.auto_save_hold_until = Instant::now();
                self.auto_sync_due_at = None;
                self.last_auto_sync_at = None;
                self.tracked_manifests.clear();
                self.local_offered_chunks.clear();
                self.last_synced_notes.clear();
                self.last_shared_flp_hash = None;
                self.session_heads.clear();
                self.pending_commit_hash = None;
                self.suppress_auto_load_until_manual = false;
                self.last_approved_inspection = None;
                self.last_seen_flp_mtime = None;
                self.pending_flp_probe = None;
                let missing_resumed_project = resume_ref
                    .as_ref()
                    .and_then(|s| s.project_path.as_ref())
                    .is_some_and(|p| !p.is_file())
                    && project_path.is_none();

                // Disk-anchored fresh sessions: if the host started a brand-new beat
                // without selecting an `.flp`, create a real starter `.flp` from FL
                // Studio's official template inside `Projects/FLMP_Sessions/<name>/`
                // so structural saves & sample bundling work cleanly from minute 1!
                let mut created_starter = false;
                let fl_pref_for_starter = self.view.lock().unwrap().prefs.fl_studio_path.clone();
                let project_path = if project_path.is_none() && !mock_fl && !missing_resumed_project
                {
                    if let Some(created) = create_disk_anchored_starter_flp(
                        &session_name,
                        fl_pref_for_starter.as_deref(),
                    ) {
                        created_starter = true;
                        Some(created)
                    } else {
                        None
                    }
                } else {
                    project_path
                };

                // Stage attached `.flp` project (and auto-bundle any local `.wav` samples)
                // immediately so joining collaborators receive the complete beat automatically.
                if let Some(flp) = project_path.as_ref().filter(|p| p.is_file()) {
                    let insp = inspect_flp_file(flp).ok();
                    let req_plugins = insp.as_ref().map(|i| i.plugins.clone()).unwrap_or_default();
                    let mut bundled_samples = Vec::new();
                    if let Some(i) = &insp {
                        let fl_ud = default_fl_user_data_dir().ok();
                        let resolved =
                            resolve_local_sample_paths(&i.samples, flp, fl_ud.as_deref());
                        for sample_file in &resolved.files {
                            if let Ok(manifest) = self.cas.ingest_file(sample_file, false, None) {
                                let offer = AssetOffer {
                                    file_hash: manifest.file_hash,
                                    file_name: manifest.file_name.clone(),
                                    total_bytes: manifest.total_bytes,
                                    is_stem: false,
                                    target_plugin: None,
                                    precompressed: manifest.precompressed,
                                    chunks: manifest
                                        .chunks
                                        .iter()
                                        .map(|c| (c.hash, c.length))
                                        .collect(),
                                };
                                if offer.is_valid() {
                                    for c in &manifest.chunks {
                                        self.local_offered_chunks.insert(c.hash);
                                    }
                                    self.tracked_manifests
                                        .insert(manifest.file_hash, manifest.clone());
                                    bundled_samples.push(BundledSampleRef {
                                        file_hash: offer.file_hash,
                                        file_name: offer.file_name.clone(),
                                        total_bytes: offer.total_bytes,
                                    });
                                    let _ = host.cmd_tx.send(HostCommand::AnnounceAsset(offer));
                                }
                            }
                        }
                    }
                    self.last_approved_inspection = insp;
                    let file_label = flp
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("Project.flp")
                        .to_string();
                    if let Ok(delta) = self.ckpt_store.commit_local_flp_portable(
                        flp,
                        self.next_ckpt_rev,
                        &file_label,
                    ) {
                        self.next_ckpt_rev += 1;
                        self.last_shared_flp_hash = Some(delta.new_hash);
                        self.session_heads.announce(delta.new_hash);
                        self.pending_commit_hash = Some(delta.new_hash);
                        self.last_seen_flp_mtime = file_mtime(flp).map(|t| (flp.clone(), t));
                        let _ = host.cmd_tx.send(HostCommand::CommitCheckpoint {
                            checkpoint_rev: delta.checkpoint_rev,
                            base_hash: delta.base_hash,
                            parent_hash: None,
                            mirror_rev: 0,
                            new_hash: delta.new_hash,
                            uncompressed_size: delta.uncompressed_size,
                            summary: delta.summary,
                            required_plugins: req_plugins,
                            bundled_samples,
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
                    let mut v = self.view.lock().unwrap();
                    v.mode = SessionMode::Hosting {
                        session_name: session_name.clone(),
                    };
                    v.my_peer_id = Some(host.host_id);
                    v.my_role = Some(Role::Host);
                    v.editor_ticket = Some(ed_str.clone());
                    v.readonly_ticket = Some(ro_str);
                    v.peers = vec![PeerUiEntry {
                        info: host_info,
                        presence: None,
                    }];
                    v.baton_holder = None;
                    v.last_journal_path = Some(journal_path.clone());
                    v.active_project_path = project_path.clone();
                    v.active_session_id = Some(session_id.clone());
                    v.awaiting_project_load = false;
                    v.sync_phase = self.sync_phase.clone();
                    v.local_structure_dirty = None;
                    v.peer_structure_activity = None;
                    v.active_missing_plugins.clear();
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
                    v.prefs.save(&self.data_root);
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
                if already_fl_connected && let Some(b) = &self.bridge {
                    b.request_full_sync();
                    if created_starter && let Some(starter) = auto_open_proj.clone() {
                        #[cfg(target_os = "macos")]
                        {
                            let fl_p_opt = fl_pref.clone();
                            tokio::task::spawn_blocking(move || {
                                if let Some(fl_p) = fl_p_opt
                                    .filter(|p| p.exists())
                                    .or_else(detect_fl_studio_path)
                                {
                                    let _ = launch_fl_studio(&fl_p, Some(&starter));
                                }
                            });
                        }
                        #[cfg(not(target_os = "macos"))]
                        {
                            let _ = starter;
                            let mut v = self.view.lock().unwrap();
                            v.status_banner = Some(
                                "Empty starter beat ready — click 'Open in FL' (or press Ctrl+S in FL to sync your beat)."
                                    .into(),
                            );
                        }
                    }
                } else if !already_fl_connected
                    && !mock_fl
                    && auto_open_proj.as_ref().is_some_and(|p| p.is_file())
                {
                    let dp = self.daemon_port.clone();
                    let fp = self.fl_port.clone();
                    tokio::task::spawn_blocking(move || {
                        if !is_fl_studio_running()
                            && let Some(fl_p) = fl_pref
                                .filter(|p| p.exists())
                                .or_else(detect_fl_studio_path)
                        {
                            if !are_scripts_installed(None) {
                                let _ = install_and_provision(None, Some(&dp), Some(&fp), true);
                            }
                            let _ = launch_fl_studio(&fl_p, auto_open_proj.as_deref());
                        }
                    });
                }
                self.active_net = ActiveNet::Host(host);
            }
            Err(err) => {
                let mut v = self.view.lock().unwrap();
                v.error_banner = Some(format!("Could not start session: {err}"));
            }
        }
        (self.repaint)();
    }

    async fn action_join_session(
        &mut self,
        ticket: String,
        user_name: String,
        color: [u8; 3],
        net_mode: NetMode,
        mock_fl: bool,
    ) {
        if self.join_in_flight {
            return;
        }
        let clean_ticket = ticket.trim().to_string();
        let parsed = match InviteTicket::decode(&clean_ticket) {
            Ok(t) => t,
            Err(_) => {
                let mut v = self.view.lock().unwrap();
                v.error_banner = Some(
                    "That invite code isn't valid. Ask the host to copy a fresh invite link."
                        .into(),
                );
                (self.repaint)();
                return;
            }
        };

        let reported_fl_version = {
            let mut v = self.view.lock().unwrap();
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
                (self.repaint)();
                return;
            }
            detected.unwrap_or_else(|| "26.2.0".into())
        };

        // Remember target so unexpected disconnects can auto-reconnect cleanly.
        self.reconnect_target = Some(ReconnectTarget {
            ticket: clean_ticket.clone(),
            user_name: user_name.clone(),
            color,
            net_mode: net_mode.clone(),
            mock_fl,
            session_name: self
                .reconnect_target
                .as_ref()
                .map(|r| r.session_name.clone())
                .unwrap_or_else(|| "Session".into()),
        });
        self.reconnect_due_at = None;
        shutdown_net_only(&mut self.active_net).await;
        self.ckpt_store.reset_base();
        self.ckpt_store.clear_quarantine();
        self.tracked_manifests.clear();
        self.local_offered_chunks.clear();
        self.next_ckpt_rev = 1;
        self.last_synced_notes.clear();
        self.last_shared_flp_hash = None;
        self.session_heads.clear();
        self.pending_commit_hash = None;
        self.suppress_auto_load_until_manual = false;
        self.last_seen_flp_mtime = None;

        if !mock_fl && !are_scripts_installed(None) {
            let _ = install_and_provision(None, Some(&self.daemon_port), Some(&self.fl_port), true);
        }

        if !ensure_session_bridge(
            &mut self.bridge,
            &mut self.bridge_is_mock,
            mock_fl,
            &self.daemon_port,
            &self.fl_port,
            &self.view,
        ) {
            (self.repaint)();
            return;
        }

        self.active_join_gen = self.active_join_gen.wrapping_add(1);
        let gen_id = self.active_join_gen;
        self.join_in_flight = true;
        {
            let mut v = self.view.lock().unwrap();
            v.error_banner = None;
            v.status_banner = Some(format!("Connecting to \"{}\"...", parsed.session_name));
        }
        (self.repaint)();

        let journal_path = session_journal_path("guest", &parsed.host_id_hex());
        let j_tx = self.join_done_tx.clone();
        let p_tx = self.join_progress_tx.clone();
        let (stage_tx, mut stage_rx) = mpsc::unbounded_channel::<String>();
        tokio::spawn(async move {
            while let Some(msg) = stage_rx.recv().await {
                if p_tx.send((gen_id, msg)).is_err() {
                    break;
                }
            }
        });
        tokio::spawn(async move {
            let res = SessionClient::connect_with_progress(
                &parsed,
                ClientConfig {
                    name: user_name,
                    color,
                    fl_version: reported_fl_version,
                    net_mode,
                    journal_path: Some(journal_path.clone()),
                },
                Some(stage_tx),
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

    fn action_commit_checkpoint(&mut self, flp_path: PathBuf, summary: String) {
        // Safety invariant: forbid publishing checkpoints while unapplied remote notes remain.
        let has_pending = !self.view.lock().unwrap().pending_notes.is_empty();
        if has_pending {
            let mut v = self.view.lock().unwrap();
            v.error_banner =
                Some("Apply waiting Piano Roll notes before sharing a saved .flp file.".into());
            (self.repaint)();
            return;
        }
        let insp = inspect_flp_file(&flp_path).ok();
        let req_plugins = insp.as_ref().map(|i| i.plugins.clone()).unwrap_or_default();

        // Automatically bundle all non-factory local audio samples referenced by this `.flp`
        // and announce them over CAS BEFORE transmitting the checkpoint so receivers
        // download `.wav` files first and never see missing-sample popups!
        let mut bundled_samples: Vec<BundledSampleRef> = Vec::new();
        let mut unresolved_samples: Vec<String> = Vec::new();
        let mut collision_warnings: Vec<String> = Vec::new();
        if let Some(i) = &insp {
            let fl_ud = default_fl_user_data_dir().ok();
            let resolved = resolve_local_sample_paths(&i.samples, &flp_path, fl_ud.as_deref());
            unresolved_samples = resolved.unresolved;
            collision_warnings = resolved.basename_collisions;
            for sample_file in &resolved.files {
                if let Ok(manifest) = self.cas.ingest_file(sample_file, false, None) {
                    let offer = AssetOffer {
                        file_hash: manifest.file_hash,
                        file_name: manifest.file_name.clone(),
                        total_bytes: manifest.total_bytes,
                        is_stem: false,
                        target_plugin: None,
                        precompressed: manifest.precompressed,
                        chunks: manifest.chunks.iter().map(|c| (c.hash, c.length)).collect(),
                    };
                    if offer.is_valid() {
                        let newly_announced =
                            !self.tracked_manifests.contains_key(&manifest.file_hash);
                        for c in &manifest.chunks {
                            self.local_offered_chunks.insert(c.hash);
                        }
                        self.tracked_manifests
                            .insert(manifest.file_hash, manifest.clone());
                        bundled_samples.push(BundledSampleRef {
                            file_hash: offer.file_hash,
                            file_name: offer.file_name.clone(),
                            total_bytes: offer.total_bytes,
                        });
                        if newly_announced {
                            match &self.active_net {
                                ActiveNet::Host(h) => {
                                    let _ = h.cmd_tx.send(HostCommand::AnnounceAsset(offer));
                                }
                                ActiveNet::Client(c) => {
                                    let _ = c.cmd_tx.send(ClientCommand::AnnounceAsset(offer));
                                }
                                ActiveNet::None => {}
                            }
                            let mut v = self.view.lock().unwrap();
                            if !v.assets.iter().any(|a| a.file_hash == manifest.file_hash) {
                                v.assets.push(AssetUiEntry {
                                    file_name: manifest.file_name.clone(),
                                    file_hash: manifest.file_hash,
                                    chunks_ready: manifest.chunks.len(),
                                    chunks_total: manifest.chunks.len(),
                                    materialized_path: Some(sample_file.clone()),
                                });
                            }
                        }
                    }
                }
            }
        }

        // Never upload a stale local save when a newer authoritative session head is already
        // waiting on this machine — otherwise two simultaneous/unsynced saves would fight or swap.
        let is_chaining_own_pending = self.pending_commit_hash.is_some()
            && self.pending_commit_hash == self.last_shared_flp_hash;
        let behind_known_head = self.session_heads.current().is_some_and(|head| {
            self.last_shared_flp_hash != Some(head) && !is_chaining_own_pending
        });
        if behind_known_head {
            self.last_seen_flp_mtime = file_mtime(&flp_path).map(|t| (flp_path.clone(), t));
            self.pending_flp_probe = None;
            {
                let mut v = self.view.lock().unwrap();
                v.status_banner = Some(
                    "A collaborator already saved a newer beat — load their update first so neither computer swaps projects (your local save is still safely on disk).".into(),
                );
                v.push_log(
                    "Held local save from uploading because a newer session beat is waiting to load.",
                );
            }
            if let Some(b) = &self.bridge {
                b.show_hint(
                    "FLMP: Load the incoming update first before sharing changes (your save is safe on disk)",
                );
            }
            (self.repaint)();
            return;
        }

        let cur_mirror_rev = self.view.lock().unwrap().rev;
        // Always report the actual on-disk ancestor (`last_shared_flp_hash`), NEVER the
        // network-announced head (`session_heads`), so simultaneous saves are
        // detected with 100% accuracy by the host's first-writer-wins CAS.
        let parent_hash = self.last_shared_flp_hash;
        match self
            .ckpt_store
            .commit_local_flp_portable(&flp_path, self.next_ckpt_rev, &summary)
        {
            Ok(delta) => {
                self.next_ckpt_rev += 1;
                self.last_shared_flp_hash = Some(delta.new_hash);
                self.pending_commit_hash = Some(delta.new_hash);
                if insp.is_some() {
                    self.last_approved_inspection = insp;
                }
                self.last_seen_flp_mtime = file_mtime(&flp_path).map(|t| (flp_path.clone(), t));
                self.pending_flp_probe = None;
                if let Some(topo) = self.local_topology {
                    self.session_topology = Some(topo);
                    match &self.active_net {
                        ActiveNet::Host(h) => {
                            let _ = h.cmd_tx.send(HostCommand::UpdateTopology(topo));
                        }
                        ActiveNet::Client(c) => {
                            let _ = c.cmd_tx.send(ClientCommand::UpdateTopology(topo));
                        }
                        ActiveNet::None => {}
                    }
                }
                let bundled_count = bundled_samples.len();
                match &self.active_net {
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
                            bundled_samples,
                            payload: delta.payload,
                        });
                        self.sync_phase = SyncPhase::Live;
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
                            bundled_samples,
                            payload: delta.payload,
                        });
                        self.sync_phase = SyncPhase::Live;
                    }
                    ActiveNet::None => {}
                }
                if let Some(b) = &self.bridge {
                    b.show_hint(if bundled_count > 0 {
                        format!("FLMP: Synced project + {bundled_count} sample(s) to collaborators")
                    } else {
                        "FLMP: Synced project update to collaborators".into()
                    });
                }
                let mut v = self.view.lock().unwrap();
                let fname = flp_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("project.flp")
                    .to_string();
                v.active_project_path = Some(flp_path.clone());
                v.sync_phase = self.sync_phase.clone();
                v.local_structure_dirty = None;
                v.peer_structure_activity = None;
                v.prefs.set_project(Some(flp_path.clone()));
                if let Some(sid) = v.active_session_id.clone()
                    && let Some(s) = v.prefs.previous_sessions.iter_mut().find(|s| s.id == sid)
                {
                    s.project_path = Some(flp_path);
                }
                v.prefs.save(&self.data_root);
                v.error_banner = None;
                v.status_banner = Some(if bundled_count > 0 {
                    format!("Synced \"{fname}\" (+{bundled_count} audio sample(s)) with everyone.")
                } else {
                    format!("Synced \"{fname}\" with everyone.")
                });
                if !unresolved_samples.is_empty() {
                    v.push_log(format!(
                        "Note: {} referenced sample(s) could not be found on disk ({})",
                        unresolved_samples.len(),
                        unresolved_samples.join(", ")
                    ));
                }
                if !collision_warnings.is_empty() {
                    v.push_log(format!(
                        "Warning: duplicate sample filename(s) detected: {}",
                        collision_warnings.join(", ")
                    ));
                }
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
                self.view.lock().unwrap().error_banner =
                    Some(format!("Could not share .flp file: {err}"));
            }
        }
        (self.repaint)();
    }

    fn action_approve_checkpoint(
        &mut self,
        author_id: PeerId,
        checkpoint_rev: u64,
        expected_hash: [u8; 32],
        dest_path: Option<PathBuf>,
        open_in_fl: bool,
    ) {
        let q_opt = {
            let mut v = self.view.lock().unwrap();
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
            let verified_fl = open_in_fl
                .then(|| {
                    let v = self.view.lock().unwrap();
                    if v.fl_connected {
                        v.fl_version.clone()
                    } else {
                        detect_installed_fl_version(v.prefs.fl_studio_path.as_deref())
                            .or_else(|| v.fl_version.clone())
                    }
                })
                .flatten();
            if open_in_fl {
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
                    let mut v = self.view.lock().unwrap();
                    let pos = orig_pos.min(v.quarantined_checkpoints.len());
                    v.quarantined_checkpoints.insert(pos, item);
                    v.error_banner = Some(msg);
                    (self.repaint)();
                    return;
                }
            }
            let approved_hash = item.quarantined.hash;
            let missing_plugins_for_ckpt = item.preflight.missing_plugins.clone();
            let bundled_refs = item.bundled_samples.clone();
            // If opening in FL without an explicit Save As path, save directly into
            // FLMP's dedicated session folder so there is zero Save As dialog!
            let resolved_dest = dest_path.or_else(|| {
                if !open_in_fl {
                    return None;
                }
                let sname = match &self.view.lock().unwrap().mode {
                    SessionMode::Hosting { session_name }
                    | SessionMode::Joined { session_name }
                    | SessionMode::Reconnecting { session_name, .. } => session_name.clone(),
                    SessionMode::Idle => "Session".into(),
                };
                let folder = session_project_folder(&sname);
                let _ = std::fs::create_dir_all(&folder);
                let raw_base = item
                    .quarantined
                    .summary
                    .rsplit(['/', '\\'])
                    .next()
                    .unwrap_or("")
                    .trim();
                let fname =
                    if !raw_base.is_empty() && raw_base.to_ascii_lowercase().ends_with(".flp") {
                        raw_base.to_string()
                    } else {
                        format!("{sname}.flp")
                    };
                Some(folder.join(fname))
            });

            match self
                .ckpt_store
                .approve_quarantined(&item.quarantined, resolved_dest.as_deref())
            {
                Ok(saved) => {
                    // Co-locate every bundled `.wav` right beside the saved `.flp`
                    // so FL Studio resolves cross-OS sample paths with zero popups!
                    if let Some(proj_dir) = saved.parent() {
                        for bref in &bundled_refs {
                            if let Some(m) = self.tracked_manifests.get(&bref.file_hash)
                                && self.cas.missing_chunks(m).is_empty()
                            {
                                let _ = self.cas.materialize_file(m, proj_dir);
                            }
                        }
                    }
                    let should_link =
                        open_in_fl || self.view.lock().unwrap().active_project_path.is_none();
                    if should_link {
                        self.last_synced_notes.clear();
                        self.last_shared_flp_hash = Some(approved_hash);
                        self.session_heads.announce(approved_hash);
                        self.pending_commit_hash = None;
                        self.suppress_auto_load_until_manual = false;
                        if let Ok(insp) = inspect_flp_file(&saved) {
                            self.last_approved_inspection = Some(insp);
                        }
                        self.last_seen_flp_mtime = file_mtime(&saved).map(|t| (saved.clone(), t));
                        self.pending_flp_probe = None;
                    }
                    let fl_path_opt = {
                        let mut v = self.view.lock().unwrap();
                        if should_link {
                            v.active_project_path = Some(saved.clone());
                            v.active_missing_plugins = missing_plugins_for_ckpt;
                            v.prefs.set_project(Some(saved.clone()));
                            if let Some(sid) = v.active_session_id.clone()
                                && let Some(s) =
                                    v.prefs.previous_sessions.iter_mut().find(|s| s.id == sid)
                            {
                                s.project_path = Some(saved.clone());
                            }
                            v.prefs.save(&self.data_root);
                        }
                        let fname = saved
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("project.flp");
                        let newer_fl = item
                            .preflight
                            .fl_version
                            .as_deref()
                            .zip(verified_fl.as_deref())
                            .filter(|(saved, local)| is_saved_with_newer_fl(saved, local));
                        v.error_banner = None;
                        v.status_banner = Some(if let Some((saved, local)) = newer_fl {
                            format!(
                                "Loading \"{fname}\": it was saved with FL Studio {saved} and yours is {local}, so FL Studio asks before opening it. Confirm there to continue."
                            )
                        } else if open_in_fl {
                            format!(
                                "Loading \"{fname}\" in FL Studio — live sync resumes once loaded..."
                            )
                        } else {
                            format!("Saved copy \"{fname}\"")
                        });
                        v.push_log(format!("Saved project file -> {}", saved.display()));
                        v.prefs.fl_studio_path.clone()
                    };
                    if open_in_fl {
                        // Safe reload state machine: suspend live ops until FL Studio
                        // confirms `OnProjectLoad(PL_LoadOk)` (or fresh `FlConnected`).
                        if self.bridge_is_mock {
                            self.sync_phase = SyncPhase::Live;
                            self.loading_started_at = None;
                            self.local_generation = self.session_generation;
                        } else {
                            self.sync_phase = SyncPhase::LoadingCheckpoint {
                                expected_generation: self.session_generation,
                                expected_hash: approved_hash,
                            };
                            self.loading_started_at = Some(Instant::now());
                        }
                        self.auto_save_hold_until = Instant::now() + Duration::from_secs(6);
                        {
                            let mut v = self.view.lock().unwrap();
                            v.awaiting_project_load = false;
                            v.sync_phase = self.sync_phase.clone();
                            v.local_structure_dirty = None;
                        }
                        if self.bridge_is_mock
                            && let ActiveNet::Client(c) = &self.active_net
                        {
                            let _ = c
                                .cmd_tx
                                .send(ClientCommand::ConfirmLocalGeneration(self.local_generation));
                            let _ = c.cmd_tx.send(ClientCommand::RequestSnapshot);
                        }
                        let saved_c = saved.clone();
                        let view_c = self.view.clone();
                        let repaint_c = self.repaint.clone();
                        tokio::task::spawn_blocking(move || {
                            if let Some(fl_p) = fl_path_opt.or_else(detect_fl_studio_path)
                                && let Err(err) = launch_fl_studio(&fl_p, Some(&saved_c))
                            {
                                view_c.lock().unwrap().error_banner = Some(format!(
                                    "Saved .flp, but could not auto-open FL Studio: {err}"
                                ));
                                repaint_c();
                            }
                        });
                    }
                }
                Err(err) => {
                    let mut v = self.view.lock().unwrap();
                    let pos = orig_pos.min(v.quarantined_checkpoints.len());
                    v.quarantined_checkpoints.insert(pos, item);
                    v.error_banner = Some(format!(
                        "Could not save project file (safety backup preserved): {err}"
                    ));
                }
            }
        }
        (self.repaint)();
    }
}
