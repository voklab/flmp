//! Debug-only deterministic screenshot generator for documentation.

use super::*;

pub fn capture_doc_screenshots(out_dir: &Path) -> anyhow::Result<()> {
    use crate::prefs::UserPrefs;
    use crate::session::PeerUiEntry;
    use flmp_protocol::{PeerId, PeerInfo, PresenceState};
    use std::collections::HashMap;
    use std::sync::Mutex;

    std::fs::create_dir_all(out_dir)?;
    let out_root = out_dir.to_path_buf();

    let (action_tx, _action_rx) = tokio::sync::mpsc::unbounded_channel();
    let lobby_view = {
        let mut online = HashMap::new();
        online.insert("sess_maya".to_string(), SessionOnlineState::Online);
        let prefs = UserPrefs {
            user_name: "Alex".into(),
            color_idx: 0,
            internet_mode: true,
            fl_studio_path: Some(PathBuf::from("/Applications/FL Studio 2026.app")),
            selected_project: Some(PathBuf::from("Midnight_Tape.flp")),
            recent_projects: vec![
                PathBuf::from("Midnight_Tape.flp"),
                PathBuf::from("808_Sketch.flp"),
                PathBuf::from("Neon_Chords.flp"),
            ],
            recent_projects_curated: false,
            previous_sessions: vec![
                CachedSession {
                    id: "sess_maya".into(),
                    session_name: "Sunset Bounce".into(),
                    was_host: false,
                    host_name: "Maya".into(),
                    project_path: Some(PathBuf::from("Sunset_Bounce.flp")),
                    invite_ticket: Some("flmp1demo".into()),
                    host_credentials: None,
                    journal_path: None,
                    internet_mode: true,
                    last_active_unix_s: 200,
                },
                CachedSession {
                    id: "sess_vault".into(),
                    session_name: "Vault Drums".into(),
                    was_host: true,
                    host_name: "Alex".into(),
                    project_path: Some(PathBuf::from("Vault_Drums.flp")),
                    invite_ticket: Some("flmp1demo2".into()),
                    host_credentials: None,
                    journal_path: None,
                    internet_mode: true,
                    last_active_unix_s: 100,
                },
            ],
            last_seen_version: Some(env!("CARGO_PKG_VERSION").into()),
            hide_whats_new: false,
        };
        SessionView {
            mode: SessionMode::Idle,
            transport_available: true,
            loopback_ready: true,
            fl_running: true,
            fl_connected: true,
            fl_version: Some("26.2.1".into()),
            active_project_path: Some(PathBuf::from("Midnight_Tape.flp")),
            session_online: online,
            update_state: UpdateState::UpToDate,
            local_short_sha: None,
            prefs,
            ..Default::default()
        }
    };

    let active_view = {
        let p1 = PeerId::from_bytes([1u8; 32]);
        let p2 = PeerId::from_bytes([2u8; 32]);
        let p3 = PeerId::from_bytes([3u8; 32]);
        let mut v = lobby_view.clone();
        v.mode = SessionMode::Hosting {
            session_name: "Midnight Tape".into(),
        };
        v.my_peer_id = Some(p1);
        v.my_role = Some(Role::Host);
        v.current_pattern = 2;
        v.editor_ticket = Some("flmp1producer".into());
        v.readonly_ticket = Some("flmp1listen".into());
        v.peers = vec![
            PeerUiEntry {
                info: PeerInfo {
                    id: p1,
                    name: "Alex".into(),
                    color: [52, 211, 153],
                    role: Role::Host,
                },
                presence: Some(PresenceState {
                    peer: p1,
                    focused_window: 3,
                    active_pattern: 2,
                    selected_channel: 0,
                    selected_mixer: 4,
                    editing_target: None,
                }),
            },
            PeerUiEntry {
                info: PeerInfo {
                    id: p2,
                    name: "Maya".into(),
                    color: [167, 139, 250],
                    role: Role::Editor,
                },
                presence: Some(PresenceState {
                    peer: p2,
                    focused_window: 1,
                    active_pattern: 2,
                    selected_channel: 2,
                    selected_mixer: 7,
                    editing_target: None,
                }),
            },
            PeerUiEntry {
                info: PeerInfo {
                    id: p3,
                    name: "Leo".into(),
                    color: [244, 244, 246],
                    role: Role::ReadOnly,
                },
                presence: None,
            },
        ];
        v.assets = vec![AssetUiEntry {
            file_name: "lead_synth_bounce.wav".into(),
            file_hash: [9u8; 32],
            chunks_ready: 4,
            chunks_total: 4,
            materialized_path: Some(PathBuf::from("lead_synth_bounce.wav")),
        }];
        v
    };

    let join_lobby_view = lobby_view.clone();

    let received_view = {
        use crate::session::PendingCheckpointUi;
        use flmp_assets::{PreflightReport, QuarantinedCheckpoint};
        let p1 = PeerId::from_bytes([1u8; 32]);
        let p2 = PeerId::from_bytes([2u8; 32]);
        let mut v = lobby_view.clone();
        v.mode = SessionMode::Joined {
            session_name: "Midnight Tape".into(),
        };
        v.my_peer_id = Some(p2);
        v.my_role = Some(Role::Editor);
        v.active_project_path = None;
        v.current_pattern = 1;
        v.peers = vec![
            PeerUiEntry {
                info: PeerInfo {
                    id: p1,
                    name: "Alex".into(),
                    color: [52, 211, 153],
                    role: Role::Host,
                },
                presence: Some(PresenceState {
                    peer: p1,
                    focused_window: 3,
                    active_pattern: 1,
                    selected_channel: 0,
                    selected_mixer: 1,
                    editing_target: None,
                }),
            },
            PeerUiEntry {
                info: PeerInfo {
                    id: p2,
                    name: "Maya".into(),
                    color: [167, 139, 250],
                    role: Role::Editor,
                },
                presence: Some(PresenceState {
                    peer: p2,
                    focused_window: 1,
                    active_pattern: 1,
                    selected_channel: 1,
                    selected_mixer: 2,
                    editing_target: None,
                }),
            },
        ];
        v.quarantined_checkpoints = vec![PendingCheckpointUi {
            author_id: p1,
            author_name: "Alex".into(),
            quarantined: QuarantinedCheckpoint {
                checkpoint_rev: 1,
                hash: [0xAB; 32],
                summary: "Midnight_Tape.flp".into(),
                uncompressed_size: 420_000,
                delta_bytes: 38_000,
                quarantine_path: PathBuf::from("rev1.flp"),
            },
            preflight: PreflightReport {
                fl_version: Some("26.2.1".into()),
                version_safe_26_2_plus: true,
                missing_plugins: Vec::new(),
                present_plugins: vec!["FL Keys".into(), "Fruity Limiter".into()],
                missing_samples: Vec::new(),
            },
            plugins: vec!["FL Keys".into(), "Fruity Limiter".into()],
            inspection_ok: true,
            is_fork: false,
            diff_summary: None,
            bundled_samples: Vec::new(),
            samples_ready: 0,
        }];
        v
    };

    struct CaptureDriver {
        app: FlmpApp,
        active_view: SessionView,
        join_lobby_view: SessionView,
        received_view: SessionView,
        out_root: PathBuf,
        frame_idx: u32,
        stage: Arc<Mutex<u8>>,
    }

    impl eframe::App for CaptureDriver {
        fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
            use eframe::glow::{self, HasContext};

            let ctx = ui.ctx().clone();
            let cur_stage = *self.stage.lock().unwrap();
            if cur_stage == 1 && self.frame_idx > 4 {
                *self.app.controller.view.lock().unwrap() = self.active_view.clone();
                self.frame_idx = 0;
                *self.stage.lock().unwrap() = 2;
            } else if cur_stage == 3 && self.frame_idx > 4 {
                *self.app.controller.view.lock().unwrap() = self.join_lobby_view.clone();
                self.app.lobby_tab = LobbyTab::Join;
                self.app.join_ticket = "flmp1q9x7k2m4p8v3n5c6w2r8t4y1u...".into();
                self.app.tab_switched_at = Instant::now() - Duration::from_secs(5);
                self.frame_idx = 0;
                *self.stage.lock().unwrap() = 4;
            } else if cur_stage == 5 && self.frame_idx > 4 {
                *self.app.controller.view.lock().unwrap() = self.received_view.clone();
                self.frame_idx = 0;
                *self.stage.lock().unwrap() = 6;
            } else if cur_stage == 7 {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }

            self.app.ui(ui, frame);
            self.frame_idx += 1;

            let st = *self.stage.lock().unwrap();
            let capture_ready = matches!(st, 0 | 2 | 4 | 6)
                && self.frame_idx >= 36
                && self.app.mode_switched_at.elapsed() >= Duration::from_millis(420);
            if capture_ready {
                let ppp = ctx.pixels_per_point();
                let rect = ctx.content_rect();
                let pw = (rect.width() * ppp).round() as i32;
                let ph = (rect.height() * ppp).round() as i32;
                let out_file = match st {
                    0 => self.out_root.join("lobby.raw"),
                    2 => self.out_root.join("session.raw"),
                    4 => self.out_root.join("join.raw"),
                    _ => self.out_root.join("received.raw"),
                };
                let next_st = st + 1;
                let stage_arc = self.stage.clone();
                ui.painter().add(egui::PaintCallback {
                    rect,
                    callback: Arc::new(eframe::egui_glow::CallbackFn::new(
                        move |_info, painter| {
                            if *stage_arc.lock().unwrap() != st {
                                return;
                            }
                            let gl = painter.gl();
                            let len = (pw as usize) * (ph as usize) * 4;
                            let mut buf = vec![0u8; len];
                            unsafe {
                                gl.read_pixels(
                                    0,
                                    0,
                                    pw,
                                    ph,
                                    glow::RGBA,
                                    glow::UNSIGNED_BYTE,
                                    glow::PixelPackData::Slice(Some(&mut buf)),
                                );
                            }
                            let row_bytes = (pw as usize) * 4;
                            let mut out = Vec::with_capacity(8 + len);
                            out.extend_from_slice(&(pw as u32).to_le_bytes());
                            out.extend_from_slice(&(ph as u32).to_le_bytes());
                            // Flip OpenGL bottom-up rows to top-down RGBA with opaque alpha.
                            for row in (0..(ph as usize)).rev() {
                                let slice = &buf[row * row_bytes..(row + 1) * row_bytes];
                                for px in slice.as_chunks::<4>().0 {
                                    out.extend_from_slice(&[px[0], px[1], px[2], 255]);
                                }
                            }
                            let _ = std::fs::write(&out_file, &out);
                            *stage_arc.lock().unwrap() = next_st;
                        },
                    )),
                });
            }
            ctx.request_repaint();
        }
    }

    let viewport = egui::ViewportBuilder::default()
        .with_title("FLMP — FlowLink MultiPlayer")
        .with_inner_size([484.0, 888.0]);
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    let view_arc = Arc::new(Mutex::new(lobby_view));
    let ctrl = SessionController {
        view: view_arc,
        action_tx,
    };

    eframe::run_native(
        "FLMP — FlowLink MultiPlayer",
        options,
        Box::new(move |cc| {
            apply_liquid_glass_theme(&cc.egui_ctx);
            let logo_tex = load_header_logo_texture(&cc.egui_ctx);
            let mut app = FlmpApp::new(ctrl, logo_tex);
            app.session_name = "Midnight Tape".into();
            Ok(Box::new(CaptureDriver {
                app,
                active_view,
                join_lobby_view,
                received_view,
                out_root,
                frame_idx: 0,
                stage: Arc::new(Mutex::new(0)),
            }))
        }),
    )
    .map_err(|e| anyhow::anyhow!("screenshot capture failed: {e}"))
}
