//! Lobby screen: FL Studio setup, Host/Join tabs, color swatches, and Previous Sessions.

use super::*;
use crate::prefs::{CachedSession, SessionOnlineState};
use crate::project_removal::TRASH_NAME;

impl FlmpApp {
    pub(super) fn render_lobby(&mut self, ui: &mut egui::Ui, snap: &SessionView) {
        // 1. FL Studio & Project Glass Card
        glass_card(ui, |ui| {
            section_heading(ui, "FL Studio & Project", None);
            ui.add_space(8.0);

            // FL Studio installation row
            inset_row(ui, |ui| {
                let (fl_title, fl_tooltip, found) = match &snap.prefs.fl_studio_path {
                    Some(p) => (fl_display_name(p), p.display().to_string(), true),
                    None => (
                        "FL Studio not detected".into(),
                        "Click Scan or Browse to locate FL Studio".into(),
                        false,
                    ),
                };
                let open_text = if snap.fl_running { "Focus" } else { "Open" };
                let right_w = compact_buttons_width(ui, &["Scan", "Browse", open_text]);

                responsive_split_row(
                    ui,
                    right_w,
                    100.0,
                    |ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        truncated_label(
                            ui,
                            RichText::new("Application").size(11.0).color(TEXT_MUTED),
                        );
                        truncated_label(
                            ui,
                            RichText::new(fl_title).strong().size(13.0).color(if found {
                                TEXT_PRIMARY
                            } else {
                                DOT_AMBER
                            }),
                        )
                        .on_hover_text(fl_tooltip);
                    },
                    |ui, rtl| {
                        if rtl {
                            if accent_compact_button(ui, open_text, found).clicked() {
                                self.controller.send(UiAction::LaunchFlStudio {
                                    open_project: false,
                                });
                            }
                            if ghost_compact_button(ui, "Browse").clicked()
                                && let Some(picked) = pick_fl_studio_dialog()
                            {
                                self.controller.send(UiAction::SetFlStudioPath(picked));
                            }
                            if ghost_compact_button(ui, "Scan").clicked() {
                                self.controller.send(UiAction::ScanFlStudio);
                            }
                        } else {
                            if accent_compact_button(ui, open_text, found).clicked() {
                                self.controller.send(UiAction::LaunchFlStudio {
                                    open_project: false,
                                });
                            }
                            if ghost_compact_button(ui, "Scan").clicked() {
                                self.controller.send(UiAction::ScanFlStudio);
                            }
                            if ghost_compact_button(ui, "Browse").clicked()
                                && let Some(picked) = pick_fl_studio_dialog()
                            {
                                self.controller.send(UiAction::SetFlStudioPath(picked));
                            }
                        }
                    },
                );
            });

            if snap.fl_running && !snap.loopback_ready && !snap.fl_connected {
                ui.add_space(6.0);
                inset_row(ui, |ui| {
                    let right_w = compact_buttons_width(ui, &["Connect FL Studio"]);
                    responsive_split_row(
                        ui,
                        right_w,
                        110.0,
                        |ui| {
                            wrapped_label(
                                ui,
                                RichText::new("Finish one-time FL Studio link")
                                    .size(12.0)
                                    .color(DOT_AMBER),
                            );
                        },
                        |ui, _rtl| {
                            if accent_compact_button(ui, "Connect FL Studio", true).clicked() {
                                self.controller.send(UiAction::RunSetup);
                            }
                        },
                    );
                });
            }

            let restart_row = match snap.fl_restart {
                FlRestart::Restarting => Some((
                    "Restarting FL Studio...",
                    "If it asks about unsaved changes, answer it there.",
                )),
                FlRestart::Needed if snap.fl_running => Some((
                    "Restart FL Studio to finish connecting",
                    "It asks about unsaved changes before it closes.",
                )),
                FlRestart::StillOpen if snap.fl_running => Some((
                    "FL Studio is still open",
                    "Close it or answer its question, then restart.",
                )),
                _ => None,
            };
            if let Some((title, detail)) = restart_row {
                ui.add_space(6.0);
                inset_row(ui, |ui| {
                    let right_w = compact_buttons_width(ui, &["Restart now"]);
                    responsive_split_row(
                        ui,
                        right_w,
                        110.0,
                        |ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            wrapped_label(ui, RichText::new(title).size(12.0).color(DOT_AMBER));
                            wrapped_label(ui, RichText::new(detail).size(11.0).color(TEXT_MUTED));
                        },
                        |ui, _rtl| {
                            let idle = snap.fl_restart != FlRestart::Restarting;
                            if accent_compact_button(ui, "Restart now", idle).clicked() {
                                self.controller.send(UiAction::RestartFlStudio);
                            }
                        },
                    );
                });
            }

            ui.add_space(6.0);

            // Active `.flp` project row
            let current_proj = snap
                .active_project_path
                .as_ref()
                .or(snap.prefs.selected_project.as_ref());
            inset_row(ui, |ui| {
                let right_w = if current_proj.is_some() {
                    compact_buttons_width(ui, &["Open in FL", "Change", "×", "×"])
                } else {
                    compact_buttons_width(ui, &["Add Project..."])
                };

                responsive_split_row(
                    ui,
                    right_w,
                    100.0,
                    |ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        truncated_label(
                            ui,
                            RichText::new("Project (.flp)").size(11.0).color(TEXT_MUTED),
                        );
                        match current_proj {
                            Some(p) => {
                                let fname = p
                                    .file_name()
                                    .and_then(|n| n.to_str())
                                    .unwrap_or("Project.flp");
                                truncated_label(
                                    ui,
                                    RichText::new(fname).strong().size(13.0).color(TEXT_PRIMARY),
                                )
                                .on_hover_text(p.display().to_string());
                            }
                            None => {
                                truncated_label(
                                    ui,
                                    RichText::new("None selected (syncs open project)")
                                        .size(12.5)
                                        .color(TEXT_SECONDARY),
                                );
                            }
                        }
                    },
                    |ui, rtl| {
                        if let Some(project) = current_proj {
                            let delete_clicked = |ui: &mut egui::Ui| {
                                trash_compact_button(ui)
                                    .on_hover_text(format!(
                                        "Delete this project from disk (moves it to the {TRASH_NAME})"
                                    ))
                                    .clicked()
                            };
                            if rtl {
                                if ghost_compact_button(ui, "×")
                                    .on_hover_text("Deselect (the file stays on disk)")
                                    .clicked()
                                {
                                    self.apply_selected_project(None);
                                }
                                if delete_clicked(ui) {
                                    self.ask_project_delete(project, &snap.prefs);
                                }
                                if ghost_compact_button(ui, "Change").clicked()
                                    && let Some(flp) = pick_flp_dialog()
                                {
                                    self.apply_selected_project(Some(flp));
                                }
                                if accent_compact_button(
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
                                if accent_compact_button(
                                    ui,
                                    "Open in FL",
                                    snap.prefs.fl_studio_path.is_some(),
                                )
                                .clicked()
                                {
                                    self.controller
                                        .send(UiAction::LaunchFlStudio { open_project: true });
                                }
                                if ghost_compact_button(ui, "Change").clicked()
                                    && let Some(flp) = pick_flp_dialog()
                                {
                                    self.apply_selected_project(Some(flp));
                                }
                                if delete_clicked(ui) {
                                    self.ask_project_delete(project, &snap.prefs);
                                }
                                if ghost_compact_button(ui, "×")
                                    .on_hover_text("Deselect (the file stays on disk)")
                                    .clicked()
                                {
                                    self.apply_selected_project(None);
                                }
                            }
                        } else if accent_compact_button(ui, "Add Project...", true).clicked()
                            && let Some(flp) = pick_flp_dialog()
                        {
                            self.apply_selected_project(Some(flp));
                        }
                    },
                );
            });

            // Quick-pick recent `.flp` pills (auto-discovered from FL Studio's Projects folder)
            let recent_candidates: Vec<PathBuf> = snap
                .prefs
                .recent_projects
                .iter()
                .filter(|p| Some(*p) != current_proj)
                .take(3)
                .cloned()
                .collect();
            if !recent_candidates.is_empty() {
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Recent:").size(11.0).color(TEXT_MUTED));
                    for rpath in recent_candidates {
                        let label = rpath
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("beat.flp");
                        match removable_pill(
                            ui,
                            label,
                            &rpath.display().to_string(),
                            &format!("Delete {label} from disk (moves it to the {TRASH_NAME})"),
                            &format!("Remove {label} from this list (the file stays on disk)"),
                        ) {
                            Some(PillClick::Label) => self.apply_selected_project(Some(rpath)),
                            Some(PillClick::Delete) => {
                                self.ask_project_delete(&rpath, &snap.prefs);
                            }
                            Some(PillClick::Remove) => {
                                self.controller.send(UiAction::RemoveRecentProject(rpath));
                            }
                            None => {}
                        }
                    }
                });
            }
        });

        ui.add_space(12.0);

        // 2. Identity + Host / Join Segmented Glass Card
        glass_card(ui, |ui| {
            // Compact responsive profile row
            let swatches_w = SWATCHES.len() as f32 * 20.0 + (SWATCHES.len() - 1) as f32 * 5.0;
            let prof_w = ui.available_width();
            if prof_w >= 335.0 {
                let left_w = (prof_w - swatches_w - 10.0).max(120.0);
                ui.horizontal(|ui| {
                    ui.set_max_width(prof_w);
                    ui.allocate_ui_with_layout(
                        Vec2::new(left_w, 30.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.set_max_width(left_w);
                            ui.label(RichText::new("Your Name").size(12.5).color(TEXT_SECONDARY));
                            let edit_w = (ui.available_width()).max(65.0);
                            let name_resp = ui.add(
                                egui::TextEdit::singleline(&mut self.user_name)
                                    .hint_text("Producer name")
                                    .desired_width(edit_w),
                            );
                            if name_resp.changed() {
                                self.persist_profile();
                            }
                        },
                    );

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        self.render_color_swatches(ui, true);
                    });
                });
            } else {
                ui.horizontal(|ui| {
                    ui.set_max_width(prof_w);
                    ui.label(RichText::new("Your Name").size(12.5).color(TEXT_SECONDARY));
                    let name_resp = ui.add(
                        egui::TextEdit::singleline(&mut self.user_name)
                            .hint_text("Producer name")
                            .desired_width(ui.available_width()),
                    );
                    if name_resp.changed() {
                        self.persist_profile();
                    }
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Color").size(11.5).color(TEXT_MUTED));
                    self.render_color_swatches(ui, false);
                });
            }

            ui.add_space(10.0);
            if let Some(dir) = segmented_tabs(ui, &mut self.lobby_tab) {
                self.tab_slide_dir = dir;
                self.tab_switched_at = Instant::now();
            }
            ui.add_space(10.0);

            let tab_raw = (self.tab_switched_at.elapsed().as_secs_f32() / 0.21).clamp(0.0, 1.0);
            let tab_ease = ease_out_cubic(tab_raw);
            let tab_offset = Vec2::new((1.0 - tab_ease) * 16.0 * self.tab_slide_dir, 0.0);
            let tab_alpha = 0.24 + 0.76 * tab_ease;

            animate_slide_scope(ui, tab_offset, tab_alpha, |ui| match self.lobby_tab {
                LobbyTab::Host => {
                    ui.label(
                        RichText::new("Session Name")
                            .size(12.0)
                            .color(TEXT_SECONDARY),
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut self.session_name)
                            .hint_text("e.g. Late Night Beat")
                            .desired_width(f32::INFINITY),
                    );

                    ui.add_space(8.0);
                    inset_row(ui, |ui| {
                        let changed = ui
                            .checkbox(
                                &mut self.internet_mode,
                                RichText::new("Allow friends on other networks (Internet)")
                                    .size(12.5)
                                    .color(TEXT_PRIMARY),
                            )
                            .changed();
                        if changed {
                            self.persist_profile();
                        }
                        let sub = if self.internet_mode {
                            "Direct encrypted peer-to-peer connection — no account or cloud storage."
                        } else {
                            "Local Wi-Fi / LAN only — everyone must be on the same network."
                        };
                        wrapped_label(ui, RichText::new(sub).size(11.0).color(TEXT_MUTED));
                    });

                    ui.add_space(10.0);
                    let title = if self.session_name.trim().is_empty() {
                        "Studio Session".to_string()
                    } else {
                        self.session_name.trim().to_string()
                    };
                    if primary_button(ui, "Start Session", 38.0, true).clicked() {
                        let proj = snap
                            .active_project_path
                            .clone()
                            .or_else(|| snap.prefs.selected_project.clone());
                        self.controller.send(UiAction::StartHost {
                            session_name: title,
                            user_name: self.user_name.clone(),
                            color: self.current_color(),
                            net_mode: self.current_net_mode(),
                            mock_fl: false,
                            project_path: proj,
                            resume_session: None,
                        });
                    }
                }
                LobbyTab::Join => {
                    let paste_hint = if cfg!(target_os = "macos") {
                        "Paste invite code from host (Cmd+V)..."
                    } else {
                        "Paste invite code from host (Ctrl+V)..."
                    };
                    ui.label(
                        RichText::new("Invite Code")
                            .size(12.0)
                            .color(TEXT_SECONDARY),
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut self.join_ticket)
                            .hint_text(paste_hint)
                            .desired_width(f32::INFINITY),
                    );
                    wrapped_label(
                        ui,
                        RichText::new("Ask the host to click \"Copy Producer Invite\" and send the code to you.")
                            .size(11.0)
                            .color(TEXT_MUTED),
                    );

                    ui.add_space(8.0);
                    inset_row(ui, |ui| {
                        let changed = ui
                            .checkbox(
                                &mut self.internet_mode,
                                RichText::new("Allow friends on other networks (Internet)")
                                    .size(12.5)
                                    .color(TEXT_PRIMARY),
                            )
                            .changed();
                        if changed {
                            self.persist_profile();
                        }
                        let sub = if self.internet_mode {
                            "Direct encrypted peer-to-peer connection — no account or cloud storage."
                        } else {
                            "Local Wi-Fi / LAN only — everyone must be on the same network."
                        };
                        wrapped_label(ui, RichText::new(sub).size(11.0).color(TEXT_MUTED));
                    });

                    ui.add_space(10.0);
                    let can_join = !self.join_ticket.trim().is_empty();
                    if primary_button(ui, "Join Session", 38.0, can_join).clicked() {
                        self.controller.send(UiAction::JoinSession {
                            ticket: self.join_ticket.trim().to_string(),
                            user_name: self.user_name.clone(),
                            color: self.current_color(),
                            net_mode: self.current_net_mode(),
                            mock_fl: false,
                        });
                    }
                }
            });
        });

        // 3. Previous Sessions Glass Card (cached sessions with green Online / grey Offline status & Rejoin!)
        if !snap.prefs.previous_sessions.is_empty() {
            ui.add_space(12.0);
            self.render_previous_sessions(ui, snap);
        }

        // 4. Quiet, non-intrusive version, update & built-in uninstaller strip (Idle menu only!)
        ui.add_space(12.0);
        inset_row(ui, |ui| {
            self.render_updater_footer(ui, snap);
        });
        if self.confirming_uninstall {
            ui.add_space(10.0);
            let card_top = ui.cursor().min.y;
            tinted_glass_card(ui, Color32::from_rgb(239, 68, 68), |ui| {
                section_heading(ui, "Uninstall FLMP?", None);
                ui.add_space(4.0);
                wrapped_label(
                    ui,
                    RichText::new(
                        "Removes FLMP's FL Studio scripts, virtual MIDI link, saved settings, and the FLMP app. Your FL Studio projects (.flp) and shared audio samples are never deleted.",
                    )
                    .size(12.0)
                    .color(TEXT_PRIMARY),
                );
                if snap.fl_running {
                    ui.add_space(4.0);
                    wrapped_label(
                        ui,
                        RichText::new(
                            "Tip: Close FL Studio first so its MIDI setting can be unbound automatically.",
                        )
                        .size(11.5)
                        .color(DOT_AMBER),
                    );
                }
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    if danger_compact_button(ui, "Uninstall & Quit").clicked() {
                        self.confirming_uninstall = false;
                        self.scroll_to_uninstall_frames = 0;
                        self.controller.send(UiAction::UninstallApp);
                    }
                    if ghost_compact_button(ui, "Cancel").clicked() {
                        self.confirming_uninstall = false;
                        self.scroll_to_uninstall_frames = 0;
                    }
                });
            });
            ui.add_space(6.0);
            if self.scroll_to_uninstall_frames > 0 {
                let card_rect = Rect::from_min_max(
                    Pos2::new(ui.min_rect().left(), card_top),
                    Pos2::new(ui.min_rect().right(), ui.cursor().min.y),
                );
                ui.scroll_to_rect_animation(
                    card_rect,
                    Some(Align::BOTTOM),
                    egui::style::ScrollAnimation::duration(0.28),
                );
                self.scroll_to_uninstall_frames -= 1;
                ui.ctx().request_repaint();
            }
        }
    }

    fn render_color_swatches(&mut self, ui: &mut egui::Ui, reverse: bool) {
        ui.spacing_mut().item_spacing.x = 5.0;
        let indices: Vec<usize> = if reverse {
            (0..SWATCHES.len()).rev().collect()
        } else {
            (0..SWATCHES.len()).collect()
        };
        for idx in indices {
            let (rgb, label) = SWATCHES[idx];
            let c = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
            let selected = idx == self.color_idx;
            let (rect, resp) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::click());
            let hov_t = ui
                .ctx()
                .animate_bool_responsive(resp.id.with("hov"), resp.hovered());
            let sel_t = ui
                .ctx()
                .animate_bool_responsive(resp.id.with("sel"), selected);
            let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
            let glow_t = sel_t.max(hov_t * 0.65);
            if glow_t > 0.01 {
                ui.painter().circle_filled(
                    rect.center(),
                    9.0 + glow_t * 2.8,
                    Color32::from_rgba_unmultiplied(rgb[0], rgb[1], rgb[2], (48.0 * glow_t) as u8),
                );
            }
            let r = 7.0 + hov_t * 0.7 + sel_t * 0.6;
            ui.painter().circle_filled(rect.center(), r, c);
            if sel_t > 0.01 {
                ui.painter().circle_stroke(
                    rect.center(),
                    8.8 + sel_t * 0.8,
                    Stroke::new(
                        1.7,
                        Color32::from_rgba_unmultiplied(255, 255, 255, (255.0 * sel_t) as u8),
                    ),
                );
            }
            if resp.on_hover_text(label).clicked() {
                self.color_idx = idx;
                self.persist_profile();
            }
        }
    }

    fn render_previous_sessions(&mut self, ui: &mut egui::Ui, snap: &SessionView) {
        glass_card(ui, |ui| {
            let refresh_lbl = if snap.probing_sessions {
                "Checking..."
            } else {
                "Refresh"
            };
            let right_w = compact_buttons_width(ui, &[refresh_lbl]);
            responsive_split_row(
                ui,
                right_w,
                110.0,
                |ui| section_heading(ui, "Previous Sessions", None),
                |ui, _rtl| {
                    if ghost_compact_button(ui, refresh_lbl).clicked() && !snap.probing_sessions {
                        self.controller.send(UiAction::ProbePreviousSessions);
                    }
                },
            );
            ui.add_space(8.0);

            for (i, sess) in snap.prefs.previous_sessions.iter().enumerate() {
                if i > 0 {
                    ui.add_space(6.0);
                }
                self.render_cached_session_row(ui, snap, sess);
            }
        });
    }

    fn render_cached_session_row(
        &mut self,
        ui: &mut egui::Ui,
        snap: &SessionView,
        sess: &CachedSession,
    ) {
        if self
            .renaming_session
            .as_ref()
            .is_some_and(|rename| rename.id == sess.id)
        {
            self.render_session_rename_row(ui);
            return;
        }
        inset_row(ui, |ui| {
            let state = snap
                .session_online
                .get(&sess.id)
                .copied()
                .unwrap_or(SessionOnlineState::Offline);
            let is_online = state == SessionOnlineState::Online;
            let (dot_color, status_text) = match state {
                SessionOnlineState::Online => (DOT_ONLINE, "Online"),
                SessionOnlineState::Offline | SessionOnlineState::Checking => {
                    (DOT_OFFLINE, "Offline")
                }
            };
            let delete_w = if sess.project_path.is_some() {
                compact_buttons_width(ui, &["×"]) + ui.spacing().item_spacing.x
            } else {
                0.0
            };
            let right_w = delete_w
                + if sess.was_host {
                    compact_buttons_width(ui, &["Resume", "Rename", "×"])
                } else {
                    compact_buttons_width(ui, &["Rejoin", "×"])
                        + measure_text_width(ui, status_text, 11.5, false)
                        + 26.0
                };

            responsive_split_row(
                ui,
                right_w,
                95.0,
                |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    truncated_label(
                        ui,
                        RichText::new(&sess.session_name)
                            .strong()
                            .size(13.0)
                            .color(TEXT_PRIMARY),
                    );
                    let proj_tag = sess
                        .project_path
                        .as_ref()
                        .and_then(|p| p.file_name())
                        .and_then(|n| n.to_str())
                        .map(|n| format!(" • {n}"))
                        .unwrap_or_default();
                    let sub = if sess.was_host {
                        format!("Hosted by you{proj_tag}")
                    } else {
                        format!("Host: {}{proj_tag}", sess.host_name)
                    };
                    truncated_label(ui, RichText::new(sub).size(11.0).color(TEXT_MUTED));
                },
                |ui, rtl| {
                    let delete_clicked = |ui: &mut egui::Ui| {
                        sess.project_path.is_some()
                            && trash_compact_button(ui)
                                .on_hover_text(format!(
                                    "Delete this session's project from disk (moves it to the {TRASH_NAME})"
                                ))
                                .clicked()
                    };
                    if rtl
                        && ghost_compact_button(ui, "×")
                            .on_hover_text(
                                "Remove from Previous Sessions (the project stays on disk)",
                            )
                            .clicked()
                    {
                        self.controller
                            .send(UiAction::RemovePreviousSession(sess.id.clone()));
                    }
                    let mut delete = rtl && delete_clicked(ui);

                    if sess.was_host {
                        let rename_clicked = |ui: &mut egui::Ui| {
                            ghost_compact_button(ui, "Rename")
                                .on_hover_text("Change the name your collaborators see")
                                .clicked()
                        };
                        let mut rename = rtl && rename_clicked(ui);
                        if accent_compact_button(ui, "Resume", true)
                            .on_hover_text("Re-open this hosted session with the same invite link")
                            .clicked()
                        {
                            let net_mode = if sess.internet_mode {
                                NetMode::PublicRelay
                            } else {
                                NetMode::LocalOnly
                            };
                            // Never fall back to an unrelated active_project_path when resuming a
                            // hosted session whose original `.flp` was moved or unlinked.
                            let proj = sess.project_path.clone().filter(|p| p.is_file());
                            self.controller.send(UiAction::StartHost {
                                session_name: sess.session_name.clone(),
                                user_name: self.user_name.clone(),
                                color: self.current_color(),
                                net_mode,
                                mock_fl: false,
                                project_path: proj,
                                resume_session: Some(Box::new(sess.clone())),
                            });
                        }
                        rename |= !rtl && rename_clicked(ui);
                        if rename {
                            self.renaming_session = Some(SessionRename {
                                id: sess.id.clone(),
                                name: sess.session_name.clone(),
                                focus_field: true,
                            });
                        }
                    } else if rtl {
                        if accent_compact_button(ui, "Rejoin", is_online).clicked()
                            && let Some(ticket) = &sess.invite_ticket
                        {
                            self.controller.send(UiAction::JoinSession {
                                ticket: ticket.clone(),
                                user_name: self.user_name.clone(),
                                color: self.current_color(),
                                net_mode: self.current_net_mode(),
                                mock_fl: false,
                            });
                        }
                        ui.add_space(4.0);
                        online_indicator(ui, dot_color, status_text);
                    } else {
                        online_indicator(ui, dot_color, status_text);
                        if accent_compact_button(ui, "Rejoin", is_online).clicked()
                            && let Some(ticket) = &sess.invite_ticket
                        {
                            self.controller.send(UiAction::JoinSession {
                                ticket: ticket.clone(),
                                user_name: self.user_name.clone(),
                                color: self.current_color(),
                                net_mode: self.current_net_mode(),
                                mock_fl: false,
                            });
                        }
                    }

                    delete |= !rtl && delete_clicked(ui);
                    if delete && let Some(project) = &sess.project_path {
                        self.ask_project_delete(project, &snap.prefs);
                    }
                    if !rtl
                        && ghost_compact_button(ui, "×")
                            .on_hover_text(
                                "Remove from Previous Sessions (the project stays on disk)",
                            )
                            .clicked()
                    {
                        self.controller
                            .send(UiAction::RemovePreviousSession(sess.id.clone()));
                    }
                },
            );
        });
    }

    fn render_session_rename_row(&mut self, ui: &mut egui::Ui) {
        let Some(mut rename) = self.renaming_session.take() else {
            return;
        };
        let has_name = !rename.name.trim().is_empty();
        let (mut entered, mut save, mut cancel) = (false, false, false);
        inset_row(ui, |ui| {
            let right_w = compact_buttons_width(ui, &["Save", "Cancel"]);
            responsive_split_row(
                ui,
                right_w,
                95.0,
                |ui| {
                    let field = ui.add(
                        egui::TextEdit::singleline(&mut rename.name)
                            .hint_text("Session name")
                            .desired_width(f32::INFINITY),
                    );
                    if rename.focus_field {
                        field.request_focus();
                        rename.focus_field = false;
                    }
                    entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                },
                |ui, rtl| {
                    if rtl {
                        cancel = ghost_compact_button(ui, "Cancel").clicked();
                    }
                    save = accent_compact_button(ui, "Save", has_name).clicked();
                    if !rtl {
                        cancel = ghost_compact_button(ui, "Cancel").clicked();
                    }
                },
            );
        });
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            cancel = true;
        }
        if save || entered {
            self.controller.send(UiAction::RenamePreviousSession {
                id: rename.id,
                name: rename.name,
            });
        } else if !cancel {
            self.renaming_session = Some(rename);
        }
    }
}
