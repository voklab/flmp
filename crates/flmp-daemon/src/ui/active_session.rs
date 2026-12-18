//! Active session view: header & invites, sync guard banners, incoming updates, collaborators, and Studio Sync.

use super::*;

impl FlmpApp {
    pub(super) fn render_active_session(
        &mut self,
        ui: &mut egui::Ui,
        snap: &SessionView,
        session_name: &str,
        is_host: bool,
    ) {
        self.render_session_header_card(ui, snap, session_name, is_host);
        self.render_sync_guard_banners(ui, snap);
        self.render_incoming_updates_section(ui, snap, session_name);
        ui.add_space(12.0);
        self.render_collaborators_and_history_cards(ui, snap);
        self.render_studio_sync_card(ui, snap);
    }

    fn render_session_header_card(
        &mut self,
        ui: &mut egui::Ui,
        snap: &SessionView,
        session_name: &str,
        is_host: bool,
    ) {
        // 1. Session Header & Invite Links
        glass_card(ui, |ui| {
            let role_label = match snap.my_role.unwrap_or(Role::ReadOnly) {
                Role::Host => "Host",
                Role::Editor => "Producer",
                Role::ReadOnly => "Listen Only",
            };
            let needs_host_confirm = is_host && snap.peers.len() > 1;
            if !needs_host_confirm {
                self.confirming_leave = false;
            }
            let leave_btns: &[&str] = if self.confirming_leave {
                &["End for All", "Cancel"]
            } else if is_host {
                &["End Session"]
            } else {
                &["Leave"]
            };
            let leave_w = compact_buttons_width(ui, leave_btns);
            responsive_split_row(
                ui,
                leave_w,
                120.0,
                |ui| {
                    ui.horizontal_wrapped(|ui| {
                        truncated_label(
                            ui,
                            RichText::new(session_name)
                                .strong()
                                .size(17.0)
                                .color(TEXT_PRIMARY),
                        );
                        status_pill(ui, ACCENT_EMERALD, role_label);
                    });
                },
                |ui, rtl| {
                    if self.confirming_leave {
                        if rtl {
                            if ghost_compact_button(ui, "Cancel").clicked() {
                                self.confirming_leave = false;
                            }
                            if accent_compact_button(ui, "End for All", true).clicked() {
                                self.confirming_leave = false;
                                self.controller.send(UiAction::Disconnect);
                            }
                        } else {
                            if accent_compact_button(ui, "End for All", true).clicked() {
                                self.confirming_leave = false;
                                self.controller.send(UiAction::Disconnect);
                            }
                            if ghost_compact_button(ui, "Cancel").clicked() {
                                self.confirming_leave = false;
                            }
                        }
                    } else {
                        let lbl = if is_host { "End Session" } else { "Leave" };
                        if ghost_compact_button(ui, lbl).clicked() {
                            if needs_host_confirm {
                                self.confirming_leave = true;
                            } else {
                                self.controller.send(UiAction::Disconnect);
                            }
                        }
                    }
                },
            );

            ui.add_space(8.0);

            // Linked project quick bar
            inset_row(ui, |ui| {
                let proj_btns: &[&str] = if snap.active_project_path.is_some() {
                    &["Open in FL", "Choose .flp"]
                } else {
                    &["Choose .flp"]
                };
                let right_w = compact_buttons_width(ui, proj_btns);
                responsive_split_row(
                    ui,
                    right_w,
                    100.0,
                    |ui| match &snap.active_project_path {
                        Some(p) => {
                            let fname = p
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or("Project.flp");
                            truncated_label(
                                ui,
                                RichText::new(format!("Project: {fname}"))
                                    .size(12.5)
                                    .color(TEXT_PRIMARY),
                            )
                            .on_hover_text(p.display().to_string());
                        }
                        None => {
                            truncated_label(
                                ui,
                                RichText::new("No .flp file linked yet")
                                    .size(12.0)
                                    .color(TEXT_MUTED),
                            );
                        }
                    },
                    |ui, rtl| {
                        if rtl {
                            if ghost_compact_button(ui, "Choose .flp").clicked()
                                && let Some(flp) = pick_flp_dialog()
                            {
                                self.apply_selected_project(Some(flp));
                            }
                            if snap.active_project_path.is_some()
                                && accent_compact_button(
                                    ui,
                                    "Open in FL",
                                    snap.prefs.fl_studio_path.is_some(),
                                )
                                .clicked()
                            {
                                self.controller
                                    .send(UiAction::LaunchFlStudio { open_project: true });
                            }
                        } else {
                            if snap.active_project_path.is_some()
                                && accent_compact_button(
                                    ui,
                                    "Open in FL",
                                    snap.prefs.fl_studio_path.is_some(),
                                )
                                .clicked()
                            {
                                self.controller
                                    .send(UiAction::LaunchFlStudio { open_project: true });
                            }
                            if ghost_compact_button(ui, "Choose .flp").clicked()
                                && let Some(flp) = pick_flp_dialog()
                            {
                                self.apply_selected_project(Some(flp));
                            }
                        }
                    },
                );
            });

            if is_host {
                ui.add_space(10.0);
                let mut copied_ed = false;
                let mut copied_ro = false;
                responsive_two_cols(
                    ui,
                    305.0,
                    |col| {
                        if let Some(ed) = &snap.editor_ticket
                            && primary_button(col, "Copy Producer Invite", 34.0, true).clicked()
                        {
                            col.ctx().copy_text(ed.clone());
                            copied_ed = true;
                        }
                    },
                    |col| {
                        if let Some(ro) = &snap.readonly_ticket
                            && secondary_full_button(col, "Copy Listen-Only Invite", 34.0).clicked()
                        {
                            col.ctx().copy_text(ro.clone());
                            copied_ro = true;
                        }
                    },
                );
                if copied_ed {
                    self.set_toast("Copied Producer invite code to clipboard");
                } else if copied_ro {
                    self.set_toast("Copied Listen-Only invite code to clipboard");
                }
            }
        });
    }

    fn render_sync_guard_banners(&mut self, ui: &mut egui::Ui, snap: &SessionView) {
        // 1b. Live Sync Lifecycle & Structural Guard Banners (single clear card — never stack yellow + green!)
        let has_incoming_update = !snap.quarantined_checkpoints.is_empty();
        if let Some(dirty_summary) = &snap.local_structure_dirty
            && snap.can_edit()
        {
            ui.add_space(12.0);
            tinted_glass_card(ui, ACCENT_EMERALD, |ui| {
                let will_auto_sync = snap.auto_sync_enabled
                    && snap.active_project_path.is_some()
                    && snap.active_missing_plugins.is_empty()
                    && snap.pending_notes.is_empty();
                section_heading(
                    ui,
                    if will_auto_sync {
                        "Auto-Syncing New Sounds..."
                    } else {
                        "New Sounds Ready to Share"
                    },
                    None,
                );
                ui.add_space(4.0);
                let body = if will_auto_sync {
                    format!(
                        "{dirty_summary} — FLMP will save & share automatically in a few seconds (or click Sync Now)."
                    )
                } else {
                    format!(
                        "{dirty_summary} — Channel Rack knobs are paused until you share this update so everyone's track rows stay aligned."
                    )
                };
                wrapped_label(ui, RichText::new(body).size(12.0).color(TEXT_SECONDARY));
                if !snap.active_missing_plugins.is_empty() {
                    ui.add_space(4.0);
                    wrapped_label(
                        ui,
                        RichText::new(format!(
                            "Auto-sync paused: this computer is missing {}. Have the plugin owner save structural changes so their preset isn't lost.",
                            snap.active_missing_plugins.join(", ")
                        ))
                        .size(11.5)
                        .color(DOT_AMBER),
                    );
                }
                ui.add_space(8.0);
                let can_sync = snap.pending_notes.is_empty() && snap.fl_connected;
                let btn_lbl = if will_auto_sync {
                    "Sync Now"
                } else {
                    "Sync New Sounds"
                };
                if primary_button(ui, btn_lbl, 34.0, can_sync)
                    .on_hover_text(
                        "Saves your beat in FL Studio, bundles any new .wav samples automatically, and sends to everyone",
                    )
                    .clicked()
                {
                    self.controller.send(UiAction::SyncStructureNow);
                }
            });
        } else if matches!(snap.sync_phase, SyncPhase::LoadingCheckpoint { .. }) {
            ui.add_space(12.0);
            tinted_glass_card(ui, DOT_AMBER, |ui| {
                section_heading(ui, "Opening Update in FL Studio...", None);
                ui.add_space(4.0);
                wrapped_label(
                    ui,
                    RichText::new(
                        "Live knobs are paused while FL Studio loads the new project. If FL Studio is showing a 'Save changes?' popup, confirm it to finish loading.",
                    )
                    .size(12.0)
                    .color(TEXT_SECONDARY),
                );
                ui.add_space(6.0);
                if ghost_compact_button(ui, "Already Loaded — Resume Live Sync").clicked() {
                    self.controller.send(UiAction::ArmLiveSyncOnCurrentProject);
                }
            });
        } else if let SyncPhase::OutOfStep { reason } = &snap.sync_phase
            && !has_incoming_update
        {
            ui.add_space(12.0);
            tinted_glass_card(ui, DOT_AMBER, |ui| {
                section_heading(ui, "Channel Rack Out of Sync", None);
                ui.add_space(4.0);
                wrapped_label(ui, RichText::new(reason).size(12.0).color(TEXT_SECONDARY));
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    if snap.can_edit()
                        && snap.active_project_path.is_some()
                        && snap.fl_connected
                        && accent_compact_button(ui, "Sync New Sounds", true).clicked()
                    {
                        self.controller.send(UiAction::SyncStructureNow);
                    }
                    if ghost_compact_button(ui, "Use Current Layout")
                        .on_hover_text(
                            "Resume Channel Rack & plugin knob sync using the project currently open in FL Studio",
                        )
                        .clicked()
                    {
                        self.controller.send(UiAction::ArmLiveSyncOnCurrentProject);
                    }
                });
            });
        } else if snap.awaiting_project_load && !has_incoming_update {
            ui.add_space(12.0);
            tinted_glass_card(ui, DOT_AMBER, |ui| {
                section_heading(ui, "Waiting for Host's Beat...", None);
                ui.add_space(4.0);
                wrapped_label(
                    ui,
                    RichText::new(
                        "Your FL Studio will automatically load the host's template & presets once received so both computers match.",
                    )
                    .size(12.0)
                    .color(TEXT_SECONDARY),
                );
                ui.add_space(6.0);
                if ghost_compact_button(ui, "Skip — Use My Current FL Beat").clicked() {
                    self.controller.send(UiAction::ArmLiveSyncOnCurrentProject);
                }
            });
        }

        if let Some((who, what)) = &snap.peer_structure_activity
            && snap.quarantined_checkpoints.is_empty()
            && !matches!(snap.sync_phase, SyncPhase::OutOfStep { .. })
        {
            ui.add_space(10.0);
            tinted_glass_card(ui, DOT_AMBER, |ui| {
                wrapped_label(
                    ui,
                    RichText::new(format!("{who}: {what} — waiting for them to sync..."))
                        .size(12.0)
                        .color(TEXT_PRIMARY),
                );
            });
        }

        if !snap.active_missing_plugins.is_empty() && snap.local_structure_dirty.is_none() {
            ui.add_space(10.0);
            inset_row(ui, |ui| {
                wrapped_label(
                    ui,
                    RichText::new(format!(
                        "Missing on this computer: {} — let the plugin owner save structural changes so their presets stay intact.",
                        snap.active_missing_plugins.join(", ")
                    ))
                    .size(11.5)
                    .color(DOT_AMBER),
                );
            });
        }
    }

    fn render_incoming_updates_section(
        &mut self,
        ui: &mut egui::Ui,
        snap: &SessionView,
        session_name: &str,
    ) {
        // 2. Incoming `.flp` Project Updates (bidirectional, audio-first gated, zero Save-As dialog!)
        if !snap.quarantined_checkpoints.is_empty() {
            ui.add_space(12.0);
            let any_fork = snap.quarantined_checkpoints.iter().any(|c| c.is_fork);
            let card_tint = if any_fork { DOT_AMBER } else { ACCENT_EMERALD };
            tinted_glass_card(ui, card_tint, |ui| {
                section_heading(
                    ui,
                    if any_fork {
                        "Update Received (Both Edited)"
                    } else {
                        "New Sounds Ready to Load"
                    },
                    None,
                );
                for item in &snap.quarantined_checkpoints {
                    let author_id = item.author_id;
                    let checkpoint_rev = item.quarantined.checkpoint_rev;
                    let expected_hash = item.quarantined.hash;
                    let audio_ready = item.all_bundled_samples_ready();
                    ui.add_space(6.0);
                    let clean_summary_base = item
                        .quarantined
                        .summary
                        .rsplit(['/', '\\'])
                        .next()
                        .unwrap_or("")
                        .trim();
                    let default_name = if !clean_summary_base.is_empty()
                        && clean_summary_base.to_ascii_lowercase().ends_with(".flp")
                    {
                        clean_summary_base.to_string()
                    } else {
                        format!("{session_name}.flp")
                    };
                    wrapped_label(
                        ui,
                        RichText::new(format!(
                            "{} shared \"{}\"",
                            item.author_name, item.quarantined.summary
                        ))
                        .size(13.0)
                        .color(TEXT_PRIMARY),
                    );
                    if item.is_fork {
                        wrapped_label(
                            ui,
                            RichText::new(
                                "Both of you saved separately. Click 'Load Update' to switch to theirs (your version is backed up automatically) or 'Save As...' to keep both.",
                            )
                            .size(11.5)
                            .color(DOT_AMBER),
                        );
                    }
                    if let Some(diff) = &item.diff_summary {
                        wrapped_label(
                            ui,
                            RichText::new(format!("Changes: {diff}"))
                                .size(11.5)
                                .color(ACCENT_EMERALD),
                        );
                    }
                    if !item.bundled_samples.is_empty() {
                        if audio_ready {
                            wrapped_label(
                                ui,
                                RichText::new(format!(
                                    "Audio samples ready ({} file(s) included — zero missing samples)",
                                    item.bundled_samples.len()
                                ))
                                .size(11.5)
                                .color(ACCENT_EMERALD),
                            );
                        } else {
                            wrapped_label(
                                ui,
                                RichText::new(format!(
                                    "Downloading included audio ({}/{}) — Load unlocks once audio finishes...",
                                    item.samples_ready,
                                    item.bundled_samples.len()
                                ))
                                .size(11.5)
                                .color(DOT_AMBER),
                            );
                        }
                    }
                    if !item.inspection_ok {
                        wrapped_label(
                            ui,
                            RichText::new(
                                "Could not verify plugin list in this .flp — open only if you trust the sender.",
                            )
                            .size(11.5)
                            .color(DOT_AMBER),
                        );
                    } else if let Some(fl_ver) = &item.preflight.fl_version
                        && !item.preflight.version_safe_26_2_plus
                    {
                        wrapped_label(
                            ui,
                            RichText::new(format!(
                                "Saved with older FL Studio ({fl_ver}) — open only in FL Studio 2026.2 or newer."
                            ))
                            .size(11.5)
                            .color(DOT_AMBER),
                        );
                    }
                    if !item.plugins.is_empty() {
                        wrapped_label(
                            ui,
                            RichText::new(format!("Plugins: {}", item.plugins.join(", ")))
                                .size(11.5)
                                .color(TEXT_SECONDARY),
                        );
                    }
                    if !item.preflight.missing_plugins.is_empty() {
                        wrapped_label(
                            ui,
                            RichText::new(format!(
                                "Not installed on this computer: {}",
                                item.preflight.missing_plugins.join(", ")
                            ))
                            .size(11.5)
                            .color(DOT_AMBER),
                        );
                    }
                    if audio_ready && !item.preflight.missing_samples.is_empty() {
                        wrapped_label(
                            ui,
                            RichText::new(format!(
                                "Missing {} sample(s) not bundled by sender",
                                item.preflight.missing_samples.len()
                            ))
                            .size(11.5)
                            .color(DOT_AMBER),
                        );
                    }
                    ui.add_space(5.0);
                    ui.horizontal_wrapped(|ui| {
                        if let Some(linked_path) = &snap.active_project_path {
                            let versioned_dest = flmp_assets::delta::versioned_checkpoint_path(
                                linked_path,
                                checkpoint_rev,
                                &expected_hash,
                            );
                            let btn_lbl = if audio_ready {
                                "Load Update in FL"
                            } else {
                                "Downloading Audio..."
                            };
                            if accent_compact_button(ui, btn_lbl, audio_ready)
                                .on_hover_text(format!(
                                    "Save as {} alongside bundled samples and open in FL Studio (previous file backed up)",
                                    versioned_dest
                                        .file_name()
                                        .and_then(|n| n.to_str())
                                        .unwrap_or("updated.flp")
                                ))
                                .clicked()
                            {
                                self.controller.send(UiAction::ApproveCheckpoint {
                                    author_id,
                                    checkpoint_rev,
                                    expected_hash,
                                    dest_path: Some(versioned_dest),
                                    open_in_fl: true,
                                });
                            }
                            if ghost_compact_button(ui, "Save As...").clicked()
                                && let Some(dest) = save_flp_dialog(&default_name) {
                                    self.controller.send(UiAction::ApproveCheckpoint {
                                        author_id,
                                        checkpoint_rev,
                                        expected_hash,
                                        dest_path: Some(dest),
                                        open_in_fl: true,
                                    });
                                }
                        } else {
                            let btn_lbl = if audio_ready {
                                "Open Beat in FL Studio"
                            } else {
                                "Downloading Audio..."
                            };
                            if accent_compact_button(ui, btn_lbl, audio_ready)
                                .on_hover_text(
                                    "Automatically saves into FLMP_Sessions with included samples and opens in FL Studio — no Save As dialog needed",
                                )
                                .clicked()
                            {
                                self.controller.send(UiAction::ApproveCheckpoint {
                                    author_id,
                                    checkpoint_rev,
                                    expected_hash,
                                    dest_path: None,
                                    open_in_fl: true,
                                });
                            }
                            if ghost_compact_button(ui, "Save As...").clicked()
                                && let Some(dest) = save_flp_dialog(&default_name) {
                                    self.controller.send(UiAction::ApproveCheckpoint {
                                        author_id,
                                        checkpoint_rev,
                                        expected_hash,
                                        dest_path: Some(dest),
                                        open_in_fl: true,
                                    });
                                }
                        }
                        if ghost_compact_button(ui, "Dismiss").clicked() {
                            self.controller.send(UiAction::DismissCheckpoint {
                                author_id,
                                checkpoint_rev,
                                expected_hash,
                            });
                        }
                    });
                }
            });
        }

        // 3. Waiting Piano Roll Notes prompt (when FL Studio wasn't focused)
        if !snap.pending_notes.is_empty() {
            ui.add_space(12.0);
            tinted_glass_card(ui, DOT_AMBER, |ui| {
                section_heading(ui, "New Piano Roll Notes Waiting", None);
                ui.add_space(4.0);
                wrapped_label(
                    ui,
                    RichText::new("Tap below (or click inside FL Studio) to apply waiting notes:")
                        .size(12.0)
                        .color(TEXT_SECONDARY),
                );
                ui.add_space(6.0);
                if primary_button(ui, "Apply Notes to FL Studio", 34.0, true).clicked() {
                    self.controller.send(UiAction::RetryPendingNotes);
                }
            });
        }
    }

    fn render_collaborators_and_history_cards(&mut self, ui: &mut egui::Ui, snap: &SessionView) {
        // 4. Connected Collaborators
        glass_card(ui, |ui| {
            section_heading(ui, &format!("In This Session ({})", snap.peers.len()), None);
            if snap.can_edit() {
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    if let Some(holder) = snap.baton_holder
                        && Some(holder) != snap.my_peer_id
                    {
                        ui.label(
                            RichText::new(format!(
                                "{} is adding new sounds...",
                                snap.peer_name(holder)
                            ))
                            .size(11.5)
                            .color(DOT_AMBER),
                        );
                    }
                    let solo_label = if snap.share_solo {
                        "Private Solo: Off"
                    } else {
                        "Private Solo: On"
                    };
                    if ghost_compact_button(ui, solo_label)
                        .on_hover_text(
                            "When On, soloing a track only affects your own speakers so you don't mute your partner. Click to share solos.",
                        )
                        .clicked()
                    {
                        self.controller.send(UiAction::SetShareSolo(!snap.share_solo));
                    }
                });
            }
            ui.add_space(8.0);
            for (i, p) in snap.peers.iter().enumerate() {
                if i > 0 {
                    ui.add_space(5.0);
                }
                let c = Color32::from_rgb(p.info.color[0], p.info.color[1], p.info.color[2]);
                let role_tag = match p.info.role {
                    Role::Host => "Host",
                    Role::Editor => "Producer",
                    Role::ReadOnly => "Listening",
                };
                inset_row(ui, |ui| {
                    let narrow = ui.available_width() < 305.0;
                    let loc = match &p.presence {
                        Some(pr) => {
                            let pat_label = snap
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
                            let ch_label = snap
                                .channel_names
                                .get(&pr.selected_channel)
                                .cloned()
                                .unwrap_or_else(|| format!("Ch {}", pr.selected_channel + 1));
                            let mx_label = snap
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
                            presence_location(pr.focused_window, &pat_label, &ch_label, &mx_label)
                        }
                        None => "Connected".into(),
                    };
                    let loc_w = measure_text_width(ui, &loc, 11.5, false) + 6.0;
                    responsive_split_row(
                        ui,
                        loc_w,
                        95.0,
                        |ui| {
                            ui.horizontal(|ui| {
                                let (rect, _) =
                                    ui.allocate_exact_size(Vec2::splat(13.0), Sense::hover());
                                let pulse = if p.presence.is_some() {
                                    PulseKind::Live
                                } else {
                                    PulseKind::Calm
                                };
                                paint_breathing_orb(
                                    ui,
                                    rect.center(),
                                    4.2,
                                    c,
                                    pulse,
                                    i as f32 * 0.85,
                                );
                                let role_w = measure_text_width(ui, role_tag, 11.0, false) + 10.0;
                                let name_max = (ui.available_width() - role_w).max(36.0);
                                ui.add_sized(
                                    [
                                        measure_text_width(ui, &p.info.name, 13.0, true)
                                            .min(name_max),
                                        18.0,
                                    ],
                                    egui::Label::new(
                                        RichText::new(&p.info.name)
                                            .strong()
                                            .size(13.0)
                                            .color(TEXT_PRIMARY),
                                    )
                                    .truncate(),
                                );
                                truncated_label(ui, RichText::new(role_tag).size(11.0).color(c));
                            });
                        },
                        |ui, _rtl| {
                            let loc_color = if p.presence.is_some() {
                                c
                            } else {
                                TEXT_SECONDARY
                            };
                            truncated_label(ui, RichText::new(&loc).size(11.5).color(loc_color));
                        },
                    );
                });
            }
        });

        // 4b. Session Project History (compact audit trail of shared checkpoints + semantic diffs)
        if !snap.checkpoint_history.is_empty() {
            ui.add_space(12.0);
            glass_card(ui, |ui| {
                section_heading(
                    ui,
                    &format!("Project History ({})", snap.checkpoint_history.len()),
                    None,
                );
                ui.add_space(6.0);
                for entry in snap.checkpoint_history.iter().rev().take(5) {
                    inset_row(ui, |ui| {
                        let fork_tag = if entry.is_fork { " [Fork]" } else { "" };
                        let head = format!(
                            "r{} • {} — {}{}",
                            entry.rev, entry.author_name, entry.summary, fork_tag
                        );
                        truncated_label(
                            ui,
                            RichText::new(head).size(11.5).color(if entry.is_fork {
                                DOT_AMBER
                            } else {
                                TEXT_PRIMARY
                            }),
                        );
                        if let Some(diff) = &entry.diff_summary {
                            truncated_label(ui, RichText::new(diff).size(11.0).color(TEXT_MUTED));
                        }
                    });
                    ui.add_space(4.0);
                }
            });
        }
    }

    fn render_studio_sync_card(&mut self, ui: &mut egui::Ui, snap: &SessionView) {
        // 5. Producer Actions (Notes, Undo, 1-click Share Saved .flp, Audio Stems)
        if snap.can_edit() {
            ui.add_space(12.0);
            glass_card(ui, |ui| {
                let save_shortcut = if cfg!(target_os = "macos") {
                    "Cmd+S"
                } else {
                    "Ctrl+S"
                };
                section_heading(
                    ui,
                    "Studio Sync",
                    Some(&format!(
                        "Knobs, mixer, FX mix & Piano Roll stream live. New plugins, FX & .wav samples auto-sync after a 3s pause (or press {save_shortcut})."
                    )),
                );
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    let auto_sync_lbl = if snap.auto_sync_enabled {
                        "Auto-Sync: On"
                    } else {
                        "Auto-Sync: Manual"
                    };
                    if ghost_compact_button(ui, auto_sync_lbl)
                        .on_hover_text(
                            "Automatically saves & shares ~3 seconds after you add a plugin, Mixer FX, sample, or Playlist clip",
                        )
                        .clicked()
                    {
                        self.controller
                            .send(UiAction::SetAutoSync(!snap.auto_sync_enabled));
                    }
                    let auto_load_lbl = if snap.auto_load_updates {
                        "Auto-Load: On"
                    } else {
                        "Auto-Load: 1-Click"
                    };
                    if ghost_compact_button(ui, auto_load_lbl)
                        .on_hover_text(
                            "When On, incoming updates open in FL Studio automatically when you're idle; when 1-Click, click 'Load Update in FL' when ready",
                        )
                        .clicked()
                    {
                        self.controller
                            .send(UiAction::SetAutoLoadUpdates(!snap.auto_load_updates));
                    }
                });
                ui.add_space(8.0);

                let note_lbl = format!("Send Pattern {} Notes", snap.current_pattern);
                responsive_two_cols(
                    ui,
                    305.0,
                    |col| {
                        if primary_button(col, &note_lbl, 34.0, true)
                            .on_hover_text(
                                "Immediately focus FL Studio and sync your active Piano Roll notes to everyone",
                            )
                            .clicked()
                        {
                            self.controller.send(UiAction::PushActiveNotes);
                        }
                    },
                    |col| {
                        if secondary_full_button(col, "Undo My Last Tweak", 34.0).clicked() {
                            self.controller.send(UiAction::UndoMyEdit);
                        }
                    },
                );

                ui.add_space(8.0);

                let can_share_flp = snap.pending_notes.is_empty();
                let share_lbl = if snap.active_project_path.is_some() {
                    "Sync New Sounds"
                } else {
                    "Share .flp File..."
                };
                responsive_two_cols(
                    ui,
                    305.0,
                    |col| {
                        if secondary_full_button_enabled(col, share_lbl, 34.0, can_share_flp)
                            .on_hover_text(
                                "Saves in FL Studio, auto-bundles all new .wav samples, and syncs plugins/FX/Playlist to everyone",
                            )
                            .clicked()
                        {
                            if snap.active_project_path.is_some() && snap.fl_connected {
                                self.controller.send(UiAction::SyncStructureNow);
                            } else {
                                let chosen = snap
                                    .active_project_path
                                    .clone()
                                    .filter(|p| p.is_file())
                                    .or_else(pick_flp_dialog);
                                if let Some(flp) = chosen {
                                    let summary = flp
                                        .file_name()
                                        .and_then(|n| n.to_str())
                                        .unwrap_or("Updated project.flp")
                                        .to_string();
                                    self.controller.send(UiAction::CommitCheckpoint {
                                        flp_path: flp,
                                        summary,
                                    });
                                }
                            }
                        }
                    },
                    |col| {
                        if secondary_full_button(col, "Share Audio / Sample...", 34.0)
                            .on_hover_text(
                                "Send a custom drum sample (.wav) or bounced WAV/FLAC/OGG/MP3 stem to everyone",
                            )
                            .clicked()
                            && let Some(path) = pick_audio_dialog()
                        {
                            self.controller.send(UiAction::ShareStem {
                                file_path: path,
                                target_plugin: None,
                            });
                        }
                    },
                );

                if !snap.assets.is_empty() {
                    ui.add_space(10.0);
                    let open_w = compact_buttons_width(ui, &["Open Folder"]);
                    responsive_split_row(
                        ui,
                        open_w,
                        100.0,
                        |ui| {
                            truncated_label(
                                ui,
                                RichText::new("Shared Audio Files")
                                    .strong()
                                    .size(12.0)
                                    .color(TEXT_SECONDARY),
                            );
                        },
                        |ui, _rtl| {
                            if ghost_compact_button(ui, "Open Folder").clicked() {
                                self.controller.send(UiAction::RevealSamplesFolder);
                            }
                        },
                    );
                    for a in &snap.assets {
                        ui.add_space(4.0);
                        render_shared_asset_row(ui, a);
                    }
                }
            });
        } else if !snap.assets.is_empty() {
            ui.add_space(12.0);
            glass_card(ui, |ui| {
                let open_w = compact_buttons_width(ui, &["Open Folder"]);
                responsive_split_row(
                    ui,
                    open_w,
                    100.0,
                    |ui| section_heading(ui, "Shared Audio Files", None),
                    |ui, _rtl| {
                        if ghost_compact_button(ui, "Open Folder").clicked() {
                            self.controller.send(UiAction::RevealSamplesFolder);
                        }
                    },
                );
                for a in &snap.assets {
                    ui.add_space(4.0);
                    render_shared_asset_row(ui, a);
                }
            });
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
    use super::presence_location;

    #[test]
    fn presence_location_names_the_focused_fl_window() {
        let loc = |window| presence_location(window, "Verse", "Serum 2", "Bass Bus");
        assert_eq!(loc(3), "Piano Roll • Verse • Serum 2");
        assert_eq!(loc(0), "Mixer • Bass Bus");
        assert_eq!(loc(7), "Instrument • Serum 2");
        assert_eq!(loc(-1), "Verse • Serum 2 • Bass Bus");
    }
}
