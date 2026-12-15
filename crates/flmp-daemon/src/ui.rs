//! Minimal monochrome "Liquid Glass" dark studio UI for FLMP (FlowLink MultiPlayer).
//!
//! Palette: Pure carbon black, neutral zinc grays, crisp white typography, and Studio Emerald
//! signal accents — zero dark-blue tint and zero Image-Line orange overlap.

use crate::icon::{build_window_icon, load_header_logo_texture, paint_header_logo};
use crate::prefs::{CachedSession, SessionOnlineState};
use crate::session::{AssetUiEntry, SessionController, SessionMode, SessionView, UiAction};
use crate::updater::{UpdateState, open_url_in_browser};
use eframe::egui::{
    self, Align, Color32, CornerRadius, Layout, Margin, Pos2, Rect, RichText, Sense, Stroke, Vec2,
};
use flmp_midi::setup::{default_fl_projects_dir, fl_display_name};
use flmp_net::NetMode;
use flmp_protocol::Role;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

const SWATCHES: [([u8; 3], &str); 6] = [
    ([52, 211, 153], "Emerald"),
    ([244, 244, 246], "Platinum"),
    ([167, 139, 250], "Violet"),
    ([244, 114, 182], "Rose"),
    ([248, 113, 113], "Coral"),
    ([234, 179, 8], "Gold"),
];

// Palette — Pure Matte Black + Neutral Zinc Gray + Crisp White + Studio Emerald
const BG_CANVAS: Color32 = Color32::from_rgb(9, 9, 11);
const TEXT_PRIMARY: Color32 = Color32::from_rgb(245, 245, 247);
const TEXT_SECONDARY: Color32 = Color32::from_rgb(161, 161, 170);
const TEXT_MUTED: Color32 = Color32::from_rgb(113, 113, 122);
const ACCENT_EMERALD: Color32 = Color32::from_rgb(16, 185, 129);
const ACCENT_EMERALD_HOVER: Color32 = Color32::from_rgb(42, 204, 148);
const DOT_ONLINE: Color32 = Color32::from_rgb(52, 211, 153);
const DOT_AMBER: Color32 = Color32::from_rgb(234, 179, 8);
const DOT_OFFLINE: Color32 = Color32::from_rgb(113, 113, 122);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LobbyTab {
    Host,
    Join,
}

pub fn run_desktop_ui(
    rt: tokio::runtime::Handle,
    daemon_port: String,
    fl_port: String,
) -> anyhow::Result<()> {
    let running_in_macos_bundle = cfg!(target_os = "macos")
        && std::env::current_exe()
            .ok()
            .is_some_and(|p| p.to_string_lossy().contains(".app/Contents/MacOS/"));

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("FLMP — FlowLink MultiPlayer")
        .with_inner_size([484.0, 784.0])
        .with_min_inner_size([336.0, 460.0]);

    // Inside a macOS `.app` bundle, let macOS render the native 1024x1024 multi-resolution
    // `FLMP.icns` Dock & App-Switcher icon directly; everywhere else (Windows 11, Linux,
    // and unbundled `cargo run`) attach our 512x512 hi-DPI runtime icon.
    if !running_in_macos_bundle {
        viewport = viewport.with_icon(Arc::new(build_window_icon()));
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "FLMP — FlowLink MultiPlayer",
        options,
        Box::new(move |cc| {
            apply_liquid_glass_theme(&cc.egui_ctx);
            let logo_tex = load_header_logo_texture(&cc.egui_ctx);
            let ctx = cc.egui_ctx.clone();
            let repaint_cb: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                ctx.request_repaint();
            });
            let controller = SessionController::start(&rt, daemon_port, fl_port, repaint_cb);
            Ok(Box::new(FlmpApp::new(controller, logo_tex)))
        }),
    )
    .map_err(|e| anyhow::anyhow!("UI error: {e}"))
}

fn apply_liquid_glass_theme(ctx: &egui::Context) {
    let mut style = (*ctx.global_style()).clone();
    style.spacing.item_spacing = Vec2::new(8.0, 8.0);
    style.spacing.button_padding = Vec2::new(11.0, 6.5);
    style.spacing.interact_size.y = 30.0;

    let mut visuals = egui::Visuals::dark();
    visuals.window_fill = BG_CANVAS;
    visuals.panel_fill = BG_CANVAS;
    visuals.extreme_bg_color = Color32::from_rgba_unmultiplied(8, 8, 10, 220);
    visuals.faint_bg_color = Color32::from_rgba_unmultiplied(255, 255, 255, 10);
    visuals.override_text_color = Some(TEXT_PRIMARY);

    let r = CornerRadius::same(10);
    visuals.widgets.noninteractive.corner_radius = r;
    visuals.widgets.noninteractive.bg_fill = Color32::from_rgba_unmultiplied(255, 255, 255, 10);
    visuals.widgets.noninteractive.bg_stroke =
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 18));

    visuals.widgets.inactive.corner_radius = r;
    visuals.widgets.inactive.bg_fill = Color32::from_rgba_unmultiplied(255, 255, 255, 14);
    visuals.widgets.inactive.bg_stroke =
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 24));
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);

    visuals.widgets.hovered.corner_radius = r;
    visuals.widgets.hovered.bg_fill = Color32::from_rgba_unmultiplied(255, 255, 255, 24);
    visuals.widgets.hovered.bg_stroke =
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 44));
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, Color32::WHITE);

    visuals.widgets.active.corner_radius = r;
    visuals.widgets.active.bg_fill = ACCENT_EMERALD;
    visuals.widgets.active.bg_stroke =
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 70));
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, Color32::WHITE);

    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(16, 185, 129, 90);
    visuals.selection.stroke = Stroke::new(1.0, DOT_ONLINE);

    style.visuals = visuals;
    ctx.set_global_style(style);
}

struct FlmpApp {
    controller: SessionController,
    header_logo: egui::TextureHandle,
    user_name: String,
    color_idx: usize,
    internet_mode: bool,
    lobby_tab: LobbyTab,
    tab_switched_at: Instant,
    tab_slide_dir: f32,
    last_mode_tag: u8,
    mode_switched_at: Instant,
    mode_slide_dir: f32,
    last_banner_key: Option<String>,
    banner_appeared_at: Instant,
    session_name: String,
    auto_named_from: Option<String>,
    join_ticket: String,
    dismissed_update_sha: Option<String>,
    confirming_revert: bool,
    confirming_leave: bool,
    confirming_uninstall: bool,
    toast: Option<(String, Instant)>,
}

impl FlmpApp {
    fn new(controller: SessionController, header_logo: egui::TextureHandle) -> Self {
        let init_prefs = controller.view.lock().unwrap().prefs.clone();
        let initial_stem = init_prefs
            .selected_project
            .as_deref()
            .and_then(project_stem_name);
        let session_name = initial_stem
            .clone()
            .unwrap_or_else(|| "Studio Session".into());
        let now = Instant::now();
        let settled = now.checked_sub(Duration::from_secs(5)).unwrap_or(now);

        Self {
            controller,
            header_logo,
            user_name: init_prefs.user_name,
            color_idx: init_prefs.color_idx % SWATCHES.len(),
            internet_mode: init_prefs.internet_mode,
            lobby_tab: LobbyTab::Host,
            tab_switched_at: settled,
            tab_slide_dir: 1.0,
            last_mode_tag: 0,
            mode_switched_at: now,
            mode_slide_dir: 1.0,
            last_banner_key: None,
            banner_appeared_at: settled,
            session_name,
            auto_named_from: initial_stem,
            join_ticket: String::new(),
            dismissed_update_sha: None,
            confirming_revert: false,
            confirming_leave: false,
            confirming_uninstall: false,
            toast: None,
        }
    }

    fn current_color(&self) -> [u8; 3] {
        SWATCHES[self.color_idx % SWATCHES.len()].0
    }

    fn current_net_mode(&self) -> NetMode {
        if self.internet_mode {
            NetMode::PublicRelay
        } else {
            NetMode::LocalOnly
        }
    }

    fn persist_profile(&self) {
        self.controller.send(UiAction::UpdateProfile {
            user_name: self.user_name.clone(),
            color_idx: self.color_idx,
            internet_mode: self.internet_mode,
        });
    }

    fn apply_selected_project(&mut self, path: Option<PathBuf>) {
        if let Some(p) = &path
            && let Some(stem) = project_stem_name(p)
        {
            let cur = self.session_name.trim();
            let should_autofill = cur.is_empty()
                || cur == "Studio Session"
                || cur == "Collab Session"
                || self.auto_named_from.as_deref() == Some(cur);
            if should_autofill {
                self.session_name = stem.clone();
                self.auto_named_from = Some(stem);
            }
        }
        self.controller.send(UiAction::SelectProject(path));
    }

    fn set_toast(&mut self, text: impl Into<String>) {
        self.toast = Some((text.into(), Instant::now()));
    }
}

const TOAST_DURATION_MS: u64 = 2600;

impl eframe::App for FlmpApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let snap = self.controller.view.lock().unwrap().clone();
        let now = Instant::now();

        if let Some((_, at)) = &self.toast
            && at.elapsed() > Duration::from_millis(TOAST_DURATION_MS)
        {
            self.toast = None;
        }

        // Detect Lobby <-> Hosting / Joined screen transitions for smooth directional glide + bloom.
        let cur_mode_tag = match &snap.mode {
            SessionMode::Idle => 0,
            SessionMode::Hosting { .. } => 1,
            SessionMode::Joined { .. } | SessionMode::Reconnecting { .. } => 2,
        };
        if cur_mode_tag != self.last_mode_tag {
            self.mode_slide_dir = if cur_mode_tag > 0 { 1.0 } else { -1.0 };
            self.mode_switched_at = now;
            self.last_mode_tag = cur_mode_tag;
            if cur_mode_tag > 0 {
                self.confirming_uninstall = false;
            }
        }

        // Detect newly surfaced error/status banner for smooth slide-down entrance.
        let cur_banner_key = snap
            .error_banner
            .clone()
            .or_else(|| snap.status_banner.clone());
        if cur_banner_key != self.last_banner_key {
            if cur_banner_key.is_some() {
                self.banner_appeared_at = now;
            }
            self.last_banner_key = cur_banner_key;
        }

        let mode_raw = (self.mode_switched_at.elapsed().as_secs_f32() / 0.26).clamp(0.0, 1.0);
        let mode_ease = ease_out_cubic(mode_raw);
        let tab_raw = (self.tab_switched_at.elapsed().as_secs_f32() / 0.21).clamp(0.0, 1.0);
        let banner_raw = (self.banner_appeared_at.elapsed().as_secs_f32() / 0.19).clamp(0.0, 1.0);
        let banner_ease = ease_out_cubic(banner_raw);
        let session_flash = if cur_mode_tag > 0 {
            (1.0 - (self.mode_switched_at.elapsed().as_secs_f32() / 0.55).clamp(0.0, 1.0)).powi(2)
        } else {
            0.0
        };

        let time_s = ui.ctx().input(|i| i.time) as f32;
        let window_focused = ui.ctx().input(|i| i.focused);
        let my_color = self.current_color();

        let win_w = ui.ctx().content_rect().width();
        let win_h = ui.ctx().content_rect().height();
        let pad_x: i8 = if win_w < 420.0 { 12 } else { 18 };
        let pad_y: i8 = if win_h < 600.0 { 12 } else { 16 };

        let panel_frame = egui::Frame::NONE
            .fill(BG_CANVAS)
            .inner_margin(Margin::symmetric(pad_x, pad_y));

        egui::CentralPanel::default()
            .frame(panel_frame)
            .show(ui, |ui| {
                let panel_w = ui.available_width();
                ui.set_max_width(panel_w);

                paint_ambient_backdrop(
                    ui,
                    time_s,
                    my_color,
                    cur_mode_tag > 0,
                    snap.fl_connected,
                    session_flash,
                );

                self.render_header(ui, &snap);
                ui.add_space(12.0);

                let banner_offset = Vec2::new(0.0, (1.0 - banner_ease) * -7.0);
                let banner_alpha = 0.25 + 0.75 * banner_ease;

                if let Some(err) = &snap.error_banner {
                    let mut clear = false;
                    animate_slide_scope(ui, banner_offset, banner_alpha, |ui| {
                        if glass_banner(ui, Color32::from_rgb(239, 68, 68), err, true, None) {
                            clear = true;
                        }
                    });
                    if clear {
                        self.controller.send(UiAction::ClearErrorBanner);
                    }
                    ui.add_space(10.0);
                }
                if let Some(info) = &snap.status_banner {
                    let mut clear = false;
                    animate_slide_scope(ui, banner_offset, banner_alpha, |ui| {
                        if glass_banner(ui, DOT_ONLINE, info, true, None) {
                            clear = true;
                        }
                    });
                    if clear {
                        self.controller.send(UiAction::ClearStatusBanner);
                    }
                    ui.add_space(10.0);
                }
                if let Some((msg, at)) = &self.toast {
                    let elapsed_ms = at.elapsed().as_secs_f32() * 1000.0;
                    let enter_t = ease_out_cubic((elapsed_ms / 180.0).clamp(0.0, 1.0));
                    let exit_t = ((TOAST_DURATION_MS as f32 - elapsed_ms) / 220.0).clamp(0.0, 1.0);
                    let toast_alpha = enter_t.min(exit_t);
                    let toast_y = (1.0 - enter_t) * -8.0 + (1.0 - exit_t) * -4.0;
                    let remain = (1.0 - elapsed_ms / (TOAST_DURATION_MS as f32)).clamp(0.0, 1.0);
                    let msg_owned = msg.clone();
                    animate_slide_scope(ui, Vec2::new(0.0, toast_y), toast_alpha, |ui| {
                        glass_banner(ui, ACCENT_EMERALD, &msg_owned, false, Some(remain));
                    });
                    ui.add_space(10.0);
                }

                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let scroll_w = ui.available_width().min(panel_w);
                        ui.set_max_width(scroll_w);
                        let view_offset = Vec2::new(
                            (1.0 - mode_ease) * 10.0 * self.mode_slide_dir,
                            (1.0 - mode_ease) * 10.0,
                        );
                        let view_alpha = 0.22 + 0.78 * mode_ease;
                        animate_slide_scope(ui, view_offset, view_alpha, |ui| match &snap.mode {
                            SessionMode::Idle => self.render_lobby(ui, &snap),
                            SessionMode::Hosting { session_name } => {
                                self.render_active_session(ui, &snap, session_name, true);
                            }
                            SessionMode::Joined { session_name } => {
                                self.render_active_session(ui, &snap, session_name, false);
                            }
                            SessionMode::Reconnecting {
                                session_name,
                                attempt,
                            } => {
                                tinted_glass_card(ui, DOT_AMBER, |ui| {
                                    section_heading(
                                        ui,
                                        &format!("Reconnecting to {session_name}..."),
                                        None,
                                    );
                                    ui.add_space(6.0);
                                    wrapped_label(
                                        ui,
                                        RichText::new(format!(
                                            "Connection dropped — retrying automatically (attempt {attempt} of 4)."
                                        ))
                                        .size(12.5)
                                        .color(TEXT_SECONDARY),
                                    );
                                    ui.add_space(10.0);
                                    if ghost_compact_button(ui, "Cancel & Return to Lobby").clicked()
                                    {
                                        self.controller.send(UiAction::Disconnect);
                                    }
                                });
                            }
                        });
                    });
            });

        // Adaptive frame pacing: full 60-120Hz during transitions/toasts, lightweight 30Hz ambient
        // breathing while focused, and ultra-quiet 4Hz when unfocused so FL Studio gets 100% DSP CPU.
        let actively_animating =
            mode_raw < 1.0 || tab_raw < 1.0 || banner_raw < 1.0 || self.toast.is_some();
        if actively_animating {
            ui.ctx().request_repaint();
        } else if window_focused {
            ui.ctx().request_repaint_after(Duration::from_millis(33));
        } else {
            ui.ctx().request_repaint_after(Duration::from_millis(250));
        }
    }
}

impl FlmpApp {
    fn render_header(&mut self, ui: &mut egui::Ui, snap: &SessionView) {
        let row_w = ui.available_width();
        ui.set_max_width(row_w);
        let compact = row_w < 360.0;
        let (dot, text) = if snap.fl_connected {
            (
                DOT_ONLINE,
                if compact {
                    "FL Connected"
                } else {
                    "FL Studio Connected"
                },
            )
        } else if snap.fl_running && !snap.loopback_ready {
            (DOT_AMBER, "Link Needed")
        } else if snap.fl_running {
            (
                DOT_AMBER,
                if compact { "FL Open" } else { "FL Studio Open" },
            )
        } else {
            (
                DOT_OFFLINE,
                if compact {
                    "FL Closed"
                } else {
                    "FL Studio Closed"
                },
            )
        };
        let pill_w = measure_text_width(ui, text, 11.5, true) + 38.0;
        let left_max_w = (row_w - pill_w - 8.0).max(80.0);

        ui.horizontal(|ui| {
            ui.set_max_width(row_w);
            paint_header_logo(ui, &self.header_logo, 36.0);
            ui.add_space(4.0);
            let text_w = (left_max_w - 44.0).max(40.0);
            ui.allocate_ui_with_layout(
                Vec2::new(text_w, 36.0),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.set_max_width(text_w);
                    ui.spacing_mut().item_spacing.y = 0.5;
                    truncated_label(
                        ui,
                        RichText::new("FLMP")
                            .strong()
                            .size(19.5)
                            .color(TEXT_PRIMARY),
                    );
                    truncated_label(
                        ui,
                        RichText::new("FlowLink MultiPlayer")
                            .size(11.5)
                            .color(TEXT_MUTED),
                    );
                },
            );

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                status_pill(ui, dot, text);
            });
        });
    }

    fn render_updater_footer(&mut self, ui: &mut egui::Ui, snap: &SessionView) {
        let ver_prefix = match &snap.local_short_sha {
            Some(sha) => format!("v{} ({sha})", env!("CARGO_PKG_VERSION")),
            None => format!("v{}", env!("CARGO_PKG_VERSION")),
        };

        let busy = matches!(
            snap.update_state,
            UpdateState::Checking | UpdateState::Updating | UpdateState::Reverting
        );

        let mut btn_labels: Vec<String> = Vec::new();
        if !busy {
            if let Some(rb) = &snap.rollback_info {
                if self.confirming_revert {
                    btn_labels.push(format!("Confirm Revert ({})", rb.prev_short_sha));
                    btn_labels.push("Cancel".into());
                } else {
                    btn_labels.push("Revert".into());
                }
            }
            if !self.confirming_revert {
                match &snap.update_state {
                    UpdateState::Available { target_sha, .. } => {
                        let snoozed =
                            self.dismissed_update_sha.as_deref() == Some(target_sha.as_str());
                        if snoozed {
                            btn_labels.push("Update".into());
                        } else {
                            btn_labels.push("Update".into());
                            btn_labels.push("Later".into());
                        }
                    }
                    UpdateState::ReleaseAvailable { tag, .. } => {
                        let snoozed = self.dismissed_update_sha.as_deref() == Some(tag.as_str());
                        if snoozed {
                            btn_labels.push("Download".into());
                        } else {
                            btn_labels.push("Download".into());
                            btn_labels.push("Later".into());
                        }
                    }
                    UpdateState::UpToDate | UpdateState::NotReachable { .. } => {
                        btn_labels.push("Check".into());
                    }
                    UpdateState::Checking | UpdateState::Updating | UpdateState::Reverting => {}
                }
                btn_labels.push("Uninstall".into());
            }
        }
        let label_refs: Vec<&str> = btn_labels.iter().map(String::as_str).collect();
        let right_w = compact_buttons_width(ui, &label_refs);
        let dismissed_sha = self.dismissed_update_sha.clone();

        responsive_split_row(
            ui,
            right_w,
            115.0,
            |ui| match &snap.update_state {
                UpdateState::Checking => {
                    online_indicator(ui, DOT_OFFLINE, &format!("{ver_prefix} • Checking..."));
                }
                UpdateState::UpToDate => {
                    online_indicator(ui, DOT_OFFLINE, &format!("{ver_prefix} • Up to date"));
                }
                UpdateState::Available {
                    commits_behind,
                    target_sha,
                } => {
                    if dismissed_sha.as_deref() == Some(target_sha.as_str()) {
                        online_indicator(
                            ui,
                            DOT_OFFLINE,
                            &format!("{ver_prefix} • Update snoozed"),
                        );
                    } else {
                        let label = if *commits_behind == 1 {
                            format!("{ver_prefix} • 1 update ready")
                        } else {
                            format!("{ver_prefix} • {commits_behind} updates ready")
                        };
                        online_indicator(ui, DOT_ONLINE, &label);
                    }
                }
                UpdateState::ReleaseAvailable { tag, .. } => {
                    if dismissed_sha.as_deref() == Some(tag.as_str()) {
                        online_indicator(ui, DOT_OFFLINE, &format!("{ver_prefix} • {tag} snoozed"));
                    } else {
                        online_indicator(
                            ui,
                            DOT_ONLINE,
                            &format!("{ver_prefix} • Release {tag} available"),
                        );
                    }
                }
                UpdateState::Updating => {
                    online_indicator(ui, DOT_AMBER, "Updating & restarting...");
                }
                UpdateState::Reverting => {
                    online_indicator(ui, DOT_AMBER, "Reverting to previous version...");
                }
                UpdateState::NotReachable { detail } => {
                    online_indicator(
                        ui,
                        DOT_OFFLINE,
                        &format!("{ver_prefix} • Updates not reachable"),
                    )
                    .on_hover_text(detail);
                }
            },
            |ui, rtl| {
                if busy {
                    return;
                }
                if rtl
                    && !self.confirming_revert
                    && ghost_compact_button(ui, "Uninstall")
                        .on_hover_text(
                            "Safely remove FLMP scripts, virtual MIDI link, local settings, and app",
                        )
                        .clicked()
                {
                    self.confirming_uninstall = !self.confirming_uninstall;
                }
                if let Some(rb) = &snap.rollback_info {
                    if self.confirming_revert {
                        let confirm_lbl = format!("Confirm Revert ({})", rb.prev_short_sha);
                        if rtl {
                            if ghost_compact_button(ui, "Cancel").clicked() {
                                self.confirming_revert = false;
                            }
                            if accent_compact_button(ui, &confirm_lbl, true).clicked() {
                                self.confirming_revert = false;
                                self.controller.send(UiAction::RollbackUpdate);
                            }
                        } else {
                            if accent_compact_button(ui, &confirm_lbl, true).clicked() {
                                self.confirming_revert = false;
                                self.controller.send(UiAction::RollbackUpdate);
                            }
                            if ghost_compact_button(ui, "Cancel").clicked() {
                                self.confirming_revert = false;
                            }
                        }
                        return;
                    } else if rtl
                        && ghost_compact_button(ui, "Revert")
                            .on_hover_text(format!(
                                "Something broken after updating? Restore previous version ({}) instantly",
                                rb.prev_short_sha
                            ))
                            .clicked()
                    {
                        self.confirming_revert = true;
                    }
                }

                match &snap.update_state {
                    UpdateState::Available { target_sha, .. } => {
                        let snoozed =
                            self.dismissed_update_sha.as_deref() == Some(target_sha.as_str());
                        if snoozed {
                            if ghost_compact_button(ui, "Update").clicked() {
                                self.dismissed_update_sha = None;
                                self.controller.send(UiAction::RunAutoUpdate);
                            }
                        } else if rtl {
                            if ghost_compact_button(ui, "Later")
                                .on_hover_text("Hide this update prompt until next launch")
                                .clicked()
                            {
                                self.dismissed_update_sha = Some(target_sha.clone());
                            }
                            if accent_compact_button(ui, "Update", true)
                                .on_hover_text(
                                    "Backs up current version for instant Revert, pulls latest, and restarts",
                                )
                                .clicked()
                            {
                                self.controller.send(UiAction::RunAutoUpdate);
                            }
                        } else {
                            if accent_compact_button(ui, "Update", true)
                                .on_hover_text(
                                    "Backs up current version for instant Revert, pulls latest, and restarts",
                                )
                                .clicked()
                            {
                                self.controller.send(UiAction::RunAutoUpdate);
                            }
                            if ghost_compact_button(ui, "Later")
                                .on_hover_text("Hide this update prompt until next launch")
                                .clicked()
                            {
                                self.dismissed_update_sha = Some(target_sha.clone());
                            }
                        }
                    }
                    UpdateState::ReleaseAvailable { tag, url } => {
                        let snoozed = self.dismissed_update_sha.as_deref() == Some(tag.as_str());
                        if snoozed {
                            if ghost_compact_button(ui, "Download").clicked() {
                                open_url_in_browser(url);
                            }
                        } else if rtl {
                            if ghost_compact_button(ui, "Later").clicked() {
                                self.dismissed_update_sha = Some(tag.clone());
                            }
                            if accent_compact_button(ui, "Download", true)
                                .on_hover_text(
                                    "Open GitHub Releases to download the latest installer",
                                )
                                .clicked()
                            {
                                open_url_in_browser(url);
                            }
                        } else {
                            if accent_compact_button(ui, "Download", true)
                                .on_hover_text(
                                    "Open GitHub Releases to download the latest installer",
                                )
                                .clicked()
                            {
                                open_url_in_browser(url);
                            }
                            if ghost_compact_button(ui, "Later").clicked() {
                                self.dismissed_update_sha = Some(tag.clone());
                            }
                        }
                    }
                    UpdateState::UpToDate | UpdateState::NotReachable { .. } => {
                        if ghost_compact_button(ui, "Check")
                            .on_hover_text("Check GitHub for new updates")
                            .clicked()
                        {
                            self.dismissed_update_sha = None;
                            self.controller.send(UiAction::CheckForUpdates);
                        }
                    }
                    UpdateState::Checking | UpdateState::Updating | UpdateState::Reverting => {}
                }

                if !rtl
                    && let Some(rb) = &snap.rollback_info
                        && !self.confirming_revert
                            && ghost_compact_button(ui, "Revert")
                                .on_hover_text(format!(
                                    "Something broken after updating? Restore previous version ({}) instantly",
                                    rb.prev_short_sha
                                ))
                                .clicked()
                        {
                            self.confirming_revert = true;
                        }
                if !rtl
                    && !self.confirming_revert
                    && ghost_compact_button(ui, "Uninstall")
                        .on_hover_text(
                            "Safely remove FLMP scripts, virtual MIDI link, local settings, and app",
                        )
                        .clicked()
                {
                    self.confirming_uninstall = !self.confirming_uninstall;
                }
            },
        );
    }

    fn render_lobby(&mut self, ui: &mut egui::Ui, snap: &SessionView) {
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

            ui.add_space(6.0);

            // Active `.flp` project row
            let current_proj = snap
                .active_project_path
                .as_ref()
                .or(snap.prefs.selected_project.as_ref());
            inset_row(ui, |ui| {
                let right_w = if current_proj.is_some() {
                    compact_buttons_width(ui, &["Open in FL", "Change", "×"])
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
                        if current_proj.is_some() {
                            if rtl {
                                if ghost_compact_button(ui, "×").clicked() {
                                    self.apply_selected_project(None);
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
                                if ghost_compact_button(ui, "×").clicked() {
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
                        if ghost_pill_button(ui, label)
                            .on_hover_text(rpath.display().to_string())
                            .clicked()
                        {
                            self.apply_selected_project(Some(rpath));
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
                        self.controller.send(UiAction::UninstallApp);
                    }
                    if ghost_compact_button(ui, "Cancel").clicked() {
                        self.confirming_uninstall = false;
                    }
                });
            });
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
            let right_w = if sess.was_host {
                compact_buttons_width(ui, &["Resume", "×"])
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
                    if rtl
                        && ghost_compact_button(ui, "×")
                            .on_hover_text("Remove from Previous Sessions")
                            .clicked()
                    {
                        self.controller
                            .send(UiAction::RemovePreviousSession(sess.id.clone()));
                    }

                    if sess.was_host {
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

                    if !rtl
                        && ghost_compact_button(ui, "×")
                            .on_hover_text("Remove from Previous Sessions")
                            .clicked()
                    {
                        self.controller
                            .send(UiAction::RemovePreviousSession(sess.id.clone()));
                    }
                },
            );
        });
    }

    fn render_active_session(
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

        // 1b. Project-identity join gate: keep live edits paused until the guest opens the
        // shared `.flp` (or explicitly confirms they already have it open in FL Studio).
        if snap.awaiting_project_load {
            ui.add_space(12.0);
            tinted_glass_card(ui, DOT_AMBER, |ui| {
                section_heading(ui, "Load Session Project to Go Live", None);
                ui.add_space(4.0);
                wrapped_label(
                    ui,
                    RichText::new(
                        "Live edits are paused so your currently open FL Studio beat is never overwritten. Click Save & Open below when the host's project arrives.",
                    )
                    .size(12.0)
                    .color(TEXT_SECONDARY),
                );
                ui.add_space(6.0);
                if ghost_compact_button(ui, "Already open in FL — Go Live").clicked() {
                    self.controller.send(UiAction::ArmLiveSyncOnCurrentProject);
                }
            });
        }

        // 2. Incoming `.flp` Project Files (bidirectional Host <-> Producer, fork-aware!)
        if !snap.quarantined_checkpoints.is_empty() {
            ui.add_space(12.0);
            let any_fork = snap.quarantined_checkpoints.iter().any(|c| c.is_fork);
            let card_tint = if any_fork { DOT_AMBER } else { ACCENT_EMERALD };
            tinted_glass_card(ui, card_tint, |ui| {
                section_heading(
                    ui,
                    if any_fork {
                        "Project Update (Diverged Save)"
                    } else {
                        "Project File Received"
                    },
                    None,
                );
                for item in &snap.quarantined_checkpoints {
                    let author_id = item.author_id;
                    let checkpoint_rev = item.quarantined.checkpoint_rev;
                    let expected_hash = item.quarantined.hash;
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
                                "Diverged from your version — both producers saved separately. Use 'Save As...' to keep both or 'Dismiss' to keep yours.",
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
                                "Missing plugins on this computer: {}",
                                item.preflight.missing_plugins.join(", ")
                            ))
                            .size(11.5)
                            .color(DOT_AMBER),
                        );
                    }
                    if !item.preflight.missing_samples.is_empty() {
                        wrapped_label(
                            ui,
                            RichText::new(format!(
                                "Missing {} sample(s) not in FLMP_Samples",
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
                            if accent_compact_button(ui, "Update & Open in FL", true)
                                .on_hover_text(format!(
                                    "Save as {} and open in FL Studio without overwriting your currently open file",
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
                            if accent_compact_button(ui, "Save & Open in FL Studio", true)
                                .on_hover_text(
                                    "If FL Studio asks about 'Invalid project data folder', select 'Reset project data folder' and click Ok",
                                )
                                .clicked()
                                && let Some(dest) = save_flp_dialog(&default_name) {
                                    self.controller.send(UiAction::ApproveCheckpoint {
                                        author_id,
                                        checkpoint_rev,
                                        expected_hash,
                                        dest_path: Some(dest),
                                        open_in_fl: true,
                                    });
                                }
                            if ghost_compact_button(ui, "Save Copy...").clicked()
                                && let Some(dest) = save_flp_dialog(&default_name) {
                                    self.controller.send(UiAction::ApproveCheckpoint {
                                        author_id,
                                        checkpoint_rev,
                                        expected_hash,
                                        dest_path: Some(dest),
                                        open_in_fl: false,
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

        ui.add_space(12.0);

        // 4. Connected Collaborators + Structural Edit Lock (Baton)
        glass_card(ui, |ui| {
            section_heading(ui, &format!("In This Session ({})", snap.peers.len()), None);
            if snap.can_edit() {
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    match snap.baton_holder {
                        Some(holder) if Some(holder) == snap.my_peer_id => {
                            ui.label(
                                RichText::new("Structure lock: You (released on save)")
                                    .size(11.5)
                                    .color(ACCENT_EMERALD),
                            );
                            if ghost_compact_button(ui, "Release").clicked() {
                                self.controller.send(UiAction::ReleaseBaton);
                            }
                        }
                        Some(holder) => {
                            ui.label(
                                RichText::new(format!(
                                    "Structure lock: {} is editing plugins/playlist",
                                    snap.peer_name(holder)
                                ))
                                .size(11.5)
                                .color(DOT_AMBER),
                            );
                        }
                        None => {
                            if ghost_compact_button(ui, "Reserve Structure Lock")
                                .on_hover_text(
                                    "Let peers know before adding plugins or editing playlist clips so saves don't conflict",
                                )
                                .clicked()
                            {
                                self.controller.send(UiAction::AcquireBaton);
                            }
                        }
                    }
                    let solo_label = if snap.share_solo {
                        "Solo: Shared"
                    } else {
                        "Solo: Local"
                    };
                    if ghost_compact_button(ui, solo_label)
                        .on_hover_text(
                            "Local by default so soloing a track to audition stays private; click to toggle shared solo",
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
                            format!("{pat_label} • {ch_label} • {mx_label}")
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
                            truncated_label(
                                ui,
                                RichText::new(&loc).size(11.5).color(TEXT_SECONDARY),
                            );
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
                            RichText::new(head)
                                .size(11.5)
                                .color(if entry.is_fork { DOT_AMBER } else { TEXT_PRIMARY }),
                        );
                        if let Some(diff) = &entry.diff_summary {
                            truncated_label(
                                ui,
                                RichText::new(diff).size(11.0).color(TEXT_MUTED),
                            );
                        }
                    });
                    ui.add_space(4.0);
                }
            });
        }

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
                        "Mixer, faders, tempo & Piano Roll notes sync automatically. Save ({save_shortcut}) in FL Studio to sync newly added plugins."
                    )),
                );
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
                    "Share Saved .flp"
                } else {
                    "Share .flp File..."
                };
                responsive_two_cols(
                    ui,
                    305.0,
                    |col| {
                        if secondary_full_button_enabled(col, share_lbl, 34.0, can_share_flp)
                            .on_hover_text(
                                "Save in FL Studio (Ctrl+S / Cmd+S) to auto-share, or click here to send a .flp manually",
                            )
                            .clicked()
                        {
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

// ---------------------------------------------------------------------------
// File Pickers (Cross-Platform Windows & macOS)
// ---------------------------------------------------------------------------

fn project_stem_name(path: &Path) -> Option<String> {
    path.file_stem()
        .and_then(|s| s.to_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn pick_fl_studio_dialog() -> Option<PathBuf> {
    let dlg = rfd::FileDialog::new();
    #[cfg(target_os = "macos")]
    let dlg = dlg
        .set_title("Select FL Studio Application")
        .set_directory("/Applications")
        .add_filter("macOS Application", &["app"]);
    #[cfg(windows)]
    let dlg = dlg
        .set_title("Select FL64.exe")
        .add_filter("FL Studio Executable", &["exe"]);
    #[cfg(not(any(target_os = "macos", windows)))]
    let dlg = dlg.set_title("Select FL Studio Executable");
    dlg.pick_file()
}

fn pick_flp_dialog() -> Option<PathBuf> {
    let mut dlg = rfd::FileDialog::new()
        .set_title("Select FL Studio Project (.flp)")
        .add_filter("FL Studio Project", &["flp"]);
    if let Some(dir) = default_fl_projects_dir() {
        dlg = dlg.set_directory(dir);
    }
    dlg.pick_file()
}

fn save_flp_dialog(default_name: &str) -> Option<PathBuf> {
    let mut dlg = rfd::FileDialog::new()
        .set_title("Save FL Studio Project (.flp)")
        .add_filter("FL Studio Project", &["flp"])
        .set_file_name(default_name);
    if let Some(dir) = default_fl_projects_dir() {
        dlg = dlg.set_directory(dir);
    }
    dlg.save_file()
}

fn pick_audio_dialog() -> Option<PathBuf> {
    let mut dlg = rfd::FileDialog::new()
        .set_title("Select Audio Bounce or Sample")
        .add_filter("Audio", &["wav", "flac", "ogg", "mp3"]);
    if let Some(dir) = default_fl_projects_dir() {
        dlg = dlg.set_directory(dir);
    }
    dlg.pick_file()
}

// ---------------------------------------------------------------------------
// Liquid Glass / Shadcn Visual & Motion Primitives (macOS, Linux & Windows)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PulseKind {
    Live,
    Busy,
    Calm,
    Static,
}

fn ease_out_cubic(t: f32) -> f32 {
    let x = t.clamp(0.0, 1.0);
    1.0 - (1.0 - x).powi(3)
}

/// Renders child widgets inside a sub-pixel translated + opacity-faded scope without altering
/// the parent layout width (preventing card border stretch during horizontal/vertical slides).
fn animate_slide_scope(
    ui: &mut egui::Ui,
    offset: Vec2,
    opacity: f32,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    let alpha = opacity.clamp(0.0, 1.0);
    if offset.length_sq() < 0.04 && alpha >= 0.995 {
        add_contents(ui);
        return;
    }

    let avail_w = ui.available_width();
    let start = ui.cursor().min;
    let parent_clip = ui.clip_rect();
    let child_rect = Rect::from_min_size(start + offset, Vec2::new(avail_w, 4096.0));

    let mut child_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(child_rect)
            .layout(Layout::top_down(Align::Min)),
    );
    child_ui.set_clip_rect(parent_clip);
    child_ui.set_max_width(avail_w);
    child_ui.multiply_opacity(alpha);

    add_contents(&mut child_ui);

    let used_h = (child_ui.min_rect().bottom() - child_rect.top()).max(0.0);
    ui.allocate_exact_size(Vec2::new(avail_w, used_h), Sense::hover());
}

fn paint_soft_radial_orb(
    painter: &egui::Painter,
    center: Pos2,
    max_radius: f32,
    rgb: [u8; 3],
    peak_alpha: f32,
) {
    const STEPS: usize = 18;
    for i in 0..STEPS {
        let frac = 1.0 - (i as f32 / STEPS as f32);
        let r = max_radius * (0.14 + 0.86 * frac);
        let falloff = (1.0 - frac * 0.85).max(0.08).powi(2);
        let a = (peak_alpha * falloff * 0.28).clamp(1.0, 22.0) as u8;
        painter.circle_filled(
            center,
            r,
            Color32::from_rgba_unmultiplied(rgb[0], rgb[1], rgb[2], a),
        );
    }
}

fn paint_ambient_backdrop(
    ui: &egui::Ui,
    time_s: f32,
    user_rgb: [u8; 3],
    in_session: bool,
    fl_connected: bool,
    session_flash: f32,
) {
    let rect = ui.max_rect();
    let painter = ui.painter();

    // 1. Upper-left frosted Platinum sheen orb (slow counter-phase drift)
    let plat_breath = 1.0 + 0.08 * (time_s * 0.72).sin();
    let top_left = Pos2::new(
        rect.left() + 58.0 + (time_s * 0.42).cos() * 14.0,
        rect.top() + 22.0 + (time_s * 0.56).sin() * 10.0,
    );
    paint_soft_radial_orb(
        painter,
        top_left,
        235.0 * plat_breath,
        [245, 245, 247],
        15.0,
    );

    // 2. Upper-right breathing Studio Emerald aurora orb (intensifies when live / connected)
    let em_breath = 1.0 + 0.13 * (time_s * 1.15).sin();
    let top_right = Pos2::new(
        rect.right() - 46.0 + (time_s * 0.53).sin() * 18.0,
        rect.top() + 104.0 + (time_s * 0.68).cos() * 15.0,
    );
    let base_em = if in_session {
        26.0
    } else if fl_connected {
        20.0
    } else {
        14.0
    };
    let em_peak =
        base_em * (0.88 + 0.22 * ((time_s * 1.15).sin() * 0.5 + 0.5)) + session_flash * 34.0;
    paint_soft_radial_orb(
        painter,
        top_right,
        (205.0 + session_flash * 65.0) * em_breath,
        [16, 185, 129],
        em_peak,
    );

    // 3. Lower-left subtle Producer Identity aura tinted by selected swatch color
    let id_breath = 1.0 + 0.10 * (time_s * 0.88 + 1.7).sin();
    let bottom_left = Pos2::new(
        rect.left() + 72.0 + (time_s * 0.37).sin() * 20.0,
        rect.bottom() - 88.0 + (time_s * 0.49).cos() * 14.0,
    );
    let id_alpha = if in_session { 16.0 } else { 11.0 };
    paint_soft_radial_orb(painter, bottom_left, 215.0 * id_breath, user_rgb, id_alpha);
}

fn paint_breathing_orb(
    ui: &egui::Ui,
    center: Pos2,
    core_r: f32,
    color: Color32,
    kind: PulseKind,
    phase_offset: f32,
) {
    let painter = ui.painter();
    let t = ui.ctx().input(|i| i.time) as f32 + phase_offset;

    match kind {
        PulseKind::Live => {
            // Expanding radar ripple ring + soft breathing inner halo
            let cycle = ((t * 0.44).fract() + 1.0).fract();
            let ring_r = core_r + cycle * (core_r * 1.55);
            let ring_a = ((1.0 - cycle).powi(2) * 118.0) as u8;
            if ring_a > 2 {
                painter.circle_stroke(
                    center,
                    ring_r,
                    Stroke::new(
                        1.1,
                        Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), ring_a),
                    ),
                );
            }
            let halo = 0.5 + 0.5 * (t * 2.4).sin();
            painter.circle_filled(
                center,
                core_r * (1.35 + 0.25 * halo),
                Color32::from_rgba_unmultiplied(
                    color.r(),
                    color.g(),
                    color.b(),
                    (36.0 + 34.0 * halo) as u8,
                ),
            );
        }
        PulseKind::Busy => {
            let halo = 0.5 + 0.5 * (t * 4.2).sin();
            painter.circle_filled(
                center,
                core_r * (1.30 + 0.45 * halo),
                Color32::from_rgba_unmultiplied(
                    color.r(),
                    color.g(),
                    color.b(),
                    (32.0 + 58.0 * halo) as u8,
                ),
            );
        }
        PulseKind::Calm => {
            let halo = 0.5 + 0.5 * (t * 1.6).sin();
            painter.circle_filled(
                center,
                core_r * (1.25 + 0.20 * halo),
                Color32::from_rgba_unmultiplied(
                    color.r(),
                    color.g(),
                    color.b(),
                    (24.0 + 22.0 * halo) as u8,
                ),
            );
        }
        PulseKind::Static => {}
    }

    painter.circle_filled(center, core_r, color);
    if kind != PulseKind::Static {
        painter.circle_filled(
            Pos2::new(center.x - core_r * 0.28, center.y - core_r * 0.28),
            (core_r * 0.32).max(0.9),
            Color32::from_rgba_unmultiplied(255, 255, 255, 95),
        );
    }
}

fn pulse_kind_for_color(dot_color: Color32) -> PulseKind {
    if dot_color == DOT_ONLINE || dot_color == ACCENT_EMERALD {
        PulseKind::Live
    } else if dot_color == DOT_AMBER {
        PulseKind::Busy
    } else {
        PulseKind::Static
    }
}

fn render_shared_asset_row(ui: &mut egui::Ui, asset: &AssetUiEntry) {
    inset_row(ui, |ui| {
        let is_ready = asset.materialized_path.is_some();
        let status = if is_ready {
            "Ready".to_string()
        } else {
            format!("Syncing ({}/{})", asset.chunks_ready, asset.chunks_total)
        };
        let status_w = measure_text_width(ui, &status, 11.5, false) + 22.0;
        responsive_split_row(
            ui,
            status_w,
            90.0,
            |ui| {
                truncated_label(
                    ui,
                    RichText::new(&asset.file_name)
                        .strong()
                        .size(12.0)
                        .color(TEXT_PRIMARY),
                );
            },
            |ui, _rtl| {
                let col = if is_ready { DOT_ONLINE } else { DOT_AMBER };
                online_indicator(ui, col, &status);
            },
        );

        if !is_ready {
            ui.add_space(5.0);
            let frac = if asset.chunks_total == 0 {
                0.15
            } else {
                (asset.chunks_ready as f32 / asset.chunks_total as f32).clamp(0.06, 1.0)
            };
            let anim_frac = ui.ctx().animate_value_with_time(
                ui.make_persistent_id(("flmp_asset_prog", asset.file_hash)),
                frac,
                0.22,
            );
            let bar_w = ui.available_width();
            let (track_rect, _) = ui.allocate_exact_size(Vec2::new(bar_w, 4.0), Sense::hover());
            ui.painter().rect_filled(
                track_rect,
                CornerRadius::same(99),
                Color32::from_rgba_unmultiplied(255, 255, 255, 16),
            );
            let fill_w = (bar_w * anim_frac).max(6.0);
            let fill_rect = Rect::from_min_size(track_rect.min, Vec2::new(fill_w, 4.0));
            ui.painter()
                .rect_filled(fill_rect, CornerRadius::same(99), ACCENT_EMERALD);

            // Travelling specular shimmer across active transfer bar
            let t = ui.ctx().input(|i| i.time) as f32;
            let sweep = ((t * 1.15).fract() + 1.0).fract();
            let shimmer_w = (fill_w * 0.35).clamp(10.0, 48.0);
            let sx = fill_rect.left() + (fill_w - shimmer_w).max(0.0) * sweep;
            let srect = Rect::from_min_size(
                Pos2::new(sx, fill_rect.top()),
                Vec2::new(shimmer_w.min(fill_rect.right() - sx), 4.0),
            );
            if srect.width() > 1.0 {
                ui.painter().rect_filled(
                    srect,
                    CornerRadius::same(99),
                    Color32::from_rgba_unmultiplied(255, 255, 255, 95),
                );
            }
        }
    });
}

fn glass_card(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) {
    let outer_w = ui.available_width();
    ui.set_max_width(outer_w);
    let compact = outer_w < 380.0;
    let margin = if compact {
        Margin::symmetric(12, 11)
    } else {
        Margin::symmetric(15, 13)
    };
    let resp = egui::Frame::NONE
        .fill(Color32::from_rgba_unmultiplied(21, 21, 24, 214))
        .stroke(Stroke::new(
            1.0,
            Color32::from_rgba_unmultiplied(255, 255, 255, 22),
        ))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(margin)
        .show(ui, |ui| {
            let inner_w = ui.available_width();
            ui.set_max_width(inner_w);
            ui.set_min_width(inner_w);
            add_contents(ui);
        });

    // Specular Liquid Glass top rim highlight
    let r = resp.response.rect;
    if r.width() > 32.0 {
        ui.painter().line_segment(
            [
                Pos2::new(r.left() + 14.0, r.top() + 0.75),
                Pos2::new(r.right() - 14.0, r.top() + 0.75),
            ],
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 44)),
        );
    }
}

fn tinted_glass_card(ui: &mut egui::Ui, tint: Color32, add_contents: impl FnOnce(&mut egui::Ui)) {
    let outer_w = ui.available_width();
    ui.set_max_width(outer_w);
    let compact = outer_w < 380.0;
    let margin = if compact {
        Margin::symmetric(12, 11)
    } else {
        Margin::symmetric(15, 13)
    };
    let t = ui.ctx().input(|i| i.time) as f32;
    let breath = 0.5 + 0.5 * (t * 2.3).sin();
    let fill = Color32::from_rgba_unmultiplied(
        (20 + tint.r() as u16 / 7) as u8,
        (20 + tint.g() as u16 / 7) as u8,
        (23 + tint.b() as u16 / 7) as u8,
        220,
    );
    let border_alpha = (82.0 + 48.0 * breath) as u8;
    let border = Color32::from_rgba_unmultiplied(tint.r(), tint.g(), tint.b(), border_alpha);
    let resp = egui::Frame::NONE
        .fill(fill)
        .stroke(Stroke::new(1.15, border))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(margin)
        .show(ui, |ui| {
            let inner_w = ui.available_width();
            ui.set_max_width(inner_w);
            ui.set_min_width(inner_w);
            add_contents(ui);
        });

    let r = resp.response.rect;
    if r.width() > 32.0 {
        ui.painter().line_segment(
            [
                Pos2::new(r.left() + 14.0, r.top() + 0.75),
                Pos2::new(r.right() - 14.0, r.top() + 0.75),
            ],
            Stroke::new(
                1.0,
                Color32::from_rgba_unmultiplied(
                    tint.r(),
                    tint.g(),
                    tint.b(),
                    (55.0 + 55.0 * breath) as u8,
                ),
            ),
        );
    }
}

fn inset_row(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) {
    let outer_w = ui.available_width();
    ui.set_max_width(outer_w);
    let margin = if outer_w < 340.0 {
        Margin::symmetric(10, 8)
    } else {
        Margin::symmetric(12, 9)
    };
    egui::Frame::NONE
        .fill(Color32::from_rgba_unmultiplied(12, 12, 14, 185))
        .stroke(Stroke::new(
            1.0,
            Color32::from_rgba_unmultiplied(255, 255, 255, 15),
        ))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(margin)
        .show(ui, |ui| {
            let inner_w = ui.available_width();
            ui.set_max_width(inner_w);
            ui.set_min_width(inner_w);
            add_contents(ui);
        });
}

fn glass_banner(
    ui: &mut egui::Ui,
    accent: Color32,
    text: &str,
    dismissible: bool,
    progress: Option<f32>,
) -> bool {
    let outer_w = ui.available_width();
    ui.set_max_width(outer_w);
    let fill = Color32::from_rgba_unmultiplied(
        accent.r() / 6 + 16,
        accent.g() / 6 + 16,
        accent.b() / 6 + 18,
        228,
    );
    let border = Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 100);
    let mut dismissed = false;
    let resp = egui::Frame::NONE
        .fill(fill)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            let inner_w = ui.available_width();
            ui.set_max_width(inner_w);
            ui.set_min_width(inner_w);
            let close_reserve = if dismissible { 26.0 } else { 0.0 };
            let text_w = (inner_w - 18.0 - close_reserve).max(40.0);
            ui.horizontal_top(|ui| {
                ui.set_max_width(inner_w);
                let (rect, _) = ui.allocate_exact_size(Vec2::new(10.0, 16.0), Sense::hover());
                paint_breathing_orb(
                    ui,
                    rect.center(),
                    3.4,
                    accent,
                    pulse_kind_for_color(accent),
                    0.0,
                );
                ui.allocate_ui_with_layout(
                    Vec2::new(text_w, 0.0),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ui.set_max_width(text_w);
                        wrapped_label(ui, RichText::new(text).size(12.0).color(TEXT_PRIMARY));
                    },
                );
                if dismissible {
                    ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
                        let btn =
                            egui::Button::new(RichText::new("×").size(12.5).color(TEXT_SECONDARY))
                                .fill(Color32::TRANSPARENT)
                                .stroke(Stroke::NONE)
                                .min_size(Vec2::new(18.0, 18.0));
                        if ui
                            .add(btn)
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text("Dismiss")
                            .clicked()
                        {
                            dismissed = true;
                        }
                    });
                }
            });
        });

    if let Some(rem) = progress {
        let r = resp.response.rect;
        let usable = (r.width() - 16.0).max(0.0);
        let line_w = usable * rem.clamp(0.0, 1.0);
        if line_w > 1.0 {
            ui.painter().line_segment(
                [
                    Pos2::new(r.left() + 8.0, r.bottom() - 1.2),
                    Pos2::new(r.left() + 8.0 + line_w, r.bottom() - 1.2),
                ],
                Stroke::new(
                    1.6,
                    Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 175),
                ),
            );
        }
    }
    dismissed
}

fn section_heading(ui: &mut egui::Ui, title: &str, subtitle: Option<&str>) {
    wrapped_label(
        ui,
        RichText::new(title).strong().size(14.0).color(TEXT_PRIMARY),
    );
    if let Some(sub) = subtitle {
        wrapped_label(ui, RichText::new(sub).size(11.5).color(TEXT_MUTED));
    }
}

fn status_pill(ui: &mut egui::Ui, dot_color: Color32, label: &str) {
    let pulse = pulse_kind_for_color(dot_color);
    let t = ui.ctx().input(|i| i.time) as f32;
    let border_boost = if pulse == PulseKind::Live {
        ((0.5 + 0.5 * (t * 2.2).sin()) * 26.0) as u8
    } else {
        0
    };
    let fill = Color32::from_rgba_unmultiplied(dot_color.r(), dot_color.g(), dot_color.b(), 24);
    let border = Color32::from_rgba_unmultiplied(
        dot_color.r(),
        dot_color.g(),
        dot_color.b(),
        62u8.saturating_add(border_boost),
    );
    egui::Frame::NONE
        .fill(fill)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(CornerRadius::same(99))
        .inner_margin(Margin::symmetric(10, 4))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                paint_breathing_orb(ui, rect.center(), 3.4, dot_color, pulse, 0.3);
                truncated_label(
                    ui,
                    RichText::new(label).size(11.5).strong().color(TEXT_PRIMARY),
                );
            });
        });
}

fn online_indicator(ui: &mut egui::Ui, dot_color: Color32, label: &str) -> egui::Response {
    let pulse = pulse_kind_for_color(dot_color);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
        paint_breathing_orb(ui, rect.center(), 3.5, dot_color, pulse, 0.6);
        truncated_label(ui, RichText::new(label).size(11.5).color(dot_color));
    })
    .response
}

/// Spring-gliding segmented control (`Host a Session` <-> `Join with Invite`).
/// Returns `Some(direction)` (`+1.0` sliding to Join, `-1.0` sliding to Host) when switched.
fn segmented_tabs(ui: &mut egui::Ui, active: &mut LobbyTab) -> Option<f32> {
    let outer_w = ui.available_width();
    ui.set_max_width(outer_w);
    let mut switched_dir = None;

    egui::Frame::NONE
        .fill(Color32::from_rgba_unmultiplied(11, 11, 13, 218))
        .stroke(Stroke::new(
            1.0,
            Color32::from_rgba_unmultiplied(255, 255, 255, 18),
        ))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(3))
        .show(ui, |ui| {
            let inner_w = ui.available_width();
            ui.set_max_width(inner_w);
            ui.set_min_width(inner_w);
            let compact = inner_w < 260.0;
            let (host_lbl, join_lbl) = if compact {
                ("Host", "Join")
            } else {
                ("Host a Session", "Join with Invite")
            };
            let gap = 4.0;
            let tab_w = ((inner_w - gap) * 0.5).max(40.0);
            let target_idx = match *active {
                LobbyTab::Host => 0.0,
                LobbyTab::Join => 1.0,
            };
            let glide = ui.ctx().animate_value_with_time(
                ui.make_persistent_id("flmp_lobby_tab_glide"),
                target_idx,
                0.20,
            );

            let row_origin = ui.cursor().min;
            let pill_x = row_origin.x + glide * (tab_w + gap);
            let pill_rect =
                Rect::from_min_size(Pos2::new(pill_x, row_origin.y), Vec2::new(tab_w, 30.0));

            // Paint the gliding frosted glass indicator pill behind the tab labels
            ui.painter().rect(
                pill_rect,
                CornerRadius::same(8),
                Color32::from_rgba_unmultiplied(40, 40, 46, 245),
                Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 38)),
                egui::StrokeKind::Inside,
            );
            if pill_rect.width() > 20.0 {
                ui.painter().line_segment(
                    [
                        Pos2::new(pill_rect.left() + 9.0, pill_rect.top() + 0.8),
                        Pos2::new(pill_rect.right() - 9.0, pill_rect.top() + 0.8),
                    ],
                    Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 56)),
                );
                ui.painter().line_segment(
                    [
                        Pos2::new(pill_rect.left() + 14.0, pill_rect.bottom() - 0.8),
                        Pos2::new(pill_rect.right() - 14.0, pill_rect.bottom() - 0.8),
                    ],
                    Stroke::new(1.1, Color32::from_rgba_unmultiplied(52, 211, 153, 105)),
                );
            }

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for (tab, title, idx_f) in [
                    (LobbyTab::Host, host_lbl, 0.0f32),
                    (LobbyTab::Join, join_lbl, 1.0f32),
                ] {
                    let proximity = (1.0 - (glide - idx_f).abs()).clamp(0.0, 1.0);
                    let lum = (161.0 + 86.0 * proximity) as u8;
                    let text_col = Color32::from_rgb(lum, lum, lum.saturating_add(4));
                    let btn =
                        egui::Button::new(RichText::new(title).strong().size(12.5).color(text_col))
                            .truncate()
                            .fill(Color32::TRANSPARENT)
                            .stroke(Stroke::NONE)
                            .corner_radius(CornerRadius::same(8))
                            .min_size(Vec2::new(tab_w, 30.0));

                    let resp = ui
                        .add_sized([tab_w, 30.0], btn)
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    if resp.hovered() && *active != tab {
                        ui.painter().rect_filled(
                            resp.rect,
                            CornerRadius::same(8),
                            Color32::from_rgba_unmultiplied(255, 255, 255, 10),
                        );
                    }
                    if resp.clicked() && *active != tab {
                        switched_dir = Some(if tab == LobbyTab::Join { 1.0 } else { -1.0 });
                        *active = tab;
                    }
                }
            });
        });

    switched_dir
}

fn primary_button(ui: &mut egui::Ui, label: &str, height: f32, enabled: bool) -> egui::Response {
    let w = ui.available_width();
    let fill = if enabled {
        ACCENT_EMERALD
    } else {
        Color32::from_rgba_unmultiplied(16, 185, 129, 60)
    };
    let text_col = if enabled {
        Color32::WHITE
    } else {
        Color32::from_rgba_unmultiplied(255, 255, 255, 125)
    };
    let btn = egui::Button::new(RichText::new(label).strong().size(13.0).color(text_col))
        .truncate()
        .fill(fill)
        .stroke(Stroke::new(
            1.0,
            Color32::from_rgba_unmultiplied(255, 255, 255, if enabled { 68 } else { 18 }),
        ))
        .corner_radius(CornerRadius::same(10))
        .min_size(Vec2::new(w, height));

    let resp = ui.add_enabled(enabled, btn);
    let hov_t = ui
        .ctx()
        .animate_bool_responsive(resp.id.with("hov"), enabled && resp.hovered());
    let down_t = ui.ctx().animate_bool_responsive(
        resp.id.with("down"),
        enabled && resp.is_pointer_button_down_on(),
    );

    if enabled && hov_t > 0.01 {
        // Smooth sheen brighten + soft Studio Emerald outer halo + top specular glass rim
        ui.painter().rect_filled(
            resp.rect,
            CornerRadius::same(10),
            Color32::from_rgba_unmultiplied(255, 255, 255, (22.0 * hov_t) as u8),
        );
        ui.painter().rect_stroke(
            resp.rect.expand(1.4 + hov_t * 1.2 - down_t * 1.0),
            CornerRadius::same(11),
            Stroke::new(
                1.5,
                Color32::from_rgba_unmultiplied(52, 211, 153, (58.0 * hov_t) as u8),
            ),
            egui::StrokeKind::Outside,
        );
        if resp.rect.width() > 24.0 {
            ui.painter().line_segment(
                [
                    Pos2::new(resp.rect.left() + 10.0, resp.rect.top() + 1.0),
                    Pos2::new(resp.rect.right() - 10.0, resp.rect.top() + 1.0),
                ],
                Stroke::new(
                    1.0,
                    Color32::from_rgba_unmultiplied(255, 255, 255, (76.0 * hov_t) as u8),
                ),
            );
        }
    }
    if enabled && down_t > 0.01 {
        ui.painter().rect_filled(
            resp.rect,
            CornerRadius::same(10),
            Color32::from_rgba_unmultiplied(0, 0, 0, (34.0 * down_t) as u8),
        );
    }
    if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    }
}

fn secondary_full_button(ui: &mut egui::Ui, label: &str, height: f32) -> egui::Response {
    secondary_full_button_enabled(ui, label, height, true)
}

fn secondary_full_button_enabled(
    ui: &mut egui::Ui,
    label: &str,
    height: f32,
    enabled: bool,
) -> egui::Response {
    let w = ui.available_width();
    let btn = egui::Button::new(RichText::new(label).strong().size(12.5).color(if enabled {
        TEXT_PRIMARY
    } else {
        TEXT_MUTED
    }))
    .truncate()
    .fill(Color32::from_rgba_unmultiplied(255, 255, 255, 14))
    .stroke(Stroke::new(
        1.0,
        Color32::from_rgba_unmultiplied(255, 255, 255, 26),
    ))
    .corner_radius(CornerRadius::same(10))
    .min_size(Vec2::new(w, height));

    let resp = ui.add_enabled(enabled, btn);
    let hov_t = ui
        .ctx()
        .animate_bool_responsive(resp.id.with("hov"), enabled && resp.hovered());
    if enabled && hov_t > 0.01 {
        ui.painter().rect(
            resp.rect,
            CornerRadius::same(10),
            Color32::from_rgba_unmultiplied(255, 255, 255, (12.0 * hov_t) as u8),
            Stroke::new(
                1.0,
                Color32::from_rgba_unmultiplied(255, 255, 255, (32.0 * hov_t) as u8),
            ),
            egui::StrokeKind::Inside,
        );
    }
    if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    }
}

fn accent_compact_button(ui: &mut egui::Ui, label: &str, enabled: bool) -> egui::Response {
    let fill = if enabled {
        ACCENT_EMERALD
    } else {
        Color32::from_rgba_unmultiplied(255, 255, 255, 10)
    };
    let text_col = if enabled { Color32::WHITE } else { TEXT_MUTED };
    let stroke = if enabled {
        Stroke::new(1.0, ACCENT_EMERALD_HOVER)
    } else {
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 16))
    };
    let btn = egui::Button::new(RichText::new(label).strong().size(11.5).color(text_col))
        .fill(fill)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(8))
        .min_size(Vec2::new(0.0, 26.0));
    let resp = ui.add_enabled(enabled, btn);
    let hov_t = ui
        .ctx()
        .animate_bool_responsive(resp.id.with("hov"), enabled && resp.hovered());
    if enabled && hov_t > 0.01 {
        ui.painter().rect_filled(
            resp.rect,
            CornerRadius::same(8),
            Color32::from_rgba_unmultiplied(255, 255, 255, (18.0 * hov_t) as u8),
        );
        ui.painter().rect_stroke(
            resp.rect.expand(1.2 * hov_t),
            CornerRadius::same(9),
            Stroke::new(
                1.2,
                Color32::from_rgba_unmultiplied(52, 211, 153, (52.0 * hov_t) as u8),
            ),
            egui::StrokeKind::Outside,
        );
    }
    if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    }
}

fn danger_compact_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    let danger = Color32::from_rgb(220, 38, 38);
    let btn = egui::Button::new(
        RichText::new(label)
            .strong()
            .size(11.5)
            .color(Color32::WHITE),
    )
    .fill(danger)
    .stroke(Stroke::new(1.0, Color32::from_rgb(248, 113, 113)))
    .corner_radius(CornerRadius::same(8))
    .min_size(Vec2::new(0.0, 26.0));
    let resp = ui.add(btn);
    let hov_t = ui
        .ctx()
        .animate_bool_responsive(resp.id.with("hov"), resp.hovered());
    if hov_t > 0.01 {
        ui.painter().rect_filled(
            resp.rect,
            CornerRadius::same(8),
            Color32::from_rgba_unmultiplied(255, 255, 255, (18.0 * hov_t) as u8),
        );
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn ghost_compact_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    let btn = egui::Button::new(RichText::new(label).size(11.5).color(TEXT_SECONDARY))
        .fill(Color32::from_rgba_unmultiplied(255, 255, 255, 12))
        .stroke(Stroke::new(
            1.0,
            Color32::from_rgba_unmultiplied(255, 255, 255, 20),
        ))
        .corner_radius(CornerRadius::same(8))
        .min_size(Vec2::new(0.0, 26.0));
    let resp = ui.add(btn);
    let hov_t = ui
        .ctx()
        .animate_bool_responsive(resp.id.with("hov"), resp.hovered());
    if hov_t > 0.01 {
        ui.painter().rect_filled(
            resp.rect,
            CornerRadius::same(8),
            Color32::from_rgba_unmultiplied(255, 255, 255, (11.0 * hov_t) as u8),
        );
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn ghost_pill_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    let btn = egui::Button::new(RichText::new(label).size(11.0).color(TEXT_SECONDARY))
        .truncate()
        .fill(Color32::from_rgba_unmultiplied(255, 255, 255, 10))
        .stroke(Stroke::new(
            1.0,
            Color32::from_rgba_unmultiplied(255, 255, 255, 18),
        ))
        .corner_radius(CornerRadius::same(99))
        .min_size(Vec2::new(0.0, 22.0));
    let resp = ui.add(btn);
    let hov_t = ui
        .ctx()
        .animate_bool_responsive(resp.id.with("hov"), resp.hovered());
    if hov_t > 0.01 {
        ui.painter().rect_stroke(
            resp.rect,
            CornerRadius::same(99),
            Stroke::new(
                1.0,
                Color32::from_rgba_unmultiplied(52, 211, 153, (70.0 * hov_t) as u8),
            ),
            egui::StrokeKind::Inside,
        );
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn truncated_label(ui: &mut egui::Ui, text: RichText) -> egui::Response {
    ui.add(egui::Label::new(text).truncate())
}

fn wrapped_label(ui: &mut egui::Ui, text: RichText) -> egui::Response {
    ui.add(egui::Label::new(text).wrap())
}

fn measure_text_width(ui: &egui::Ui, text: &str, font_size: f32, strong: bool) -> f32 {
    let mut rt = RichText::new(text).size(font_size);
    if strong {
        rt = rt.strong();
    }
    egui::WidgetText::from(rt)
        .into_galley(
            ui,
            Some(egui::TextWrapMode::Extend),
            f32::INFINITY,
            egui::TextStyle::Button,
        )
        .size()
        .x
}

fn compact_buttons_width(ui: &egui::Ui, labels: &[&str]) -> f32 {
    if labels.is_empty() {
        return 0.0;
    }
    let pad = ui.spacing().button_padding.x * 2.0 + 3.0;
    let gap = ui.spacing().item_spacing.x;
    let sum: f32 = labels
        .iter()
        .map(|l| measure_text_width(ui, l, 11.5, true) + pad)
        .sum();
    sum + gap * (labels.len().saturating_sub(1) as f32)
}

/// Responsive 2-part row: keeps `right_fn` pinned cleanly inside the right border while clamping
/// `left_fn` to the exact remaining width (so long filenames truncate instead of pushing buttons
/// off-screen), and automatically reflows into a vertical stack when the window is narrowed!
fn responsive_split_row(
    ui: &mut egui::Ui,
    right_w: f32,
    min_left_w: f32,
    left_fn: impl FnOnce(&mut egui::Ui),
    right_fn: impl FnOnce(&mut egui::Ui, bool),
) {
    let row_w = ui.available_width();
    ui.set_max_width(row_w);
    if right_w <= 0.0 {
        left_fn(ui);
        return;
    }

    if row_w >= right_w + min_left_w + 10.0 {
        let left_max_w = (row_w - right_w - 10.0).max(min_left_w);
        ui.horizontal(|ui| {
            ui.set_max_width(row_w);
            ui.allocate_ui_with_layout(
                Vec2::new(left_max_w, 26.0),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.set_max_width(left_max_w);
                    left_fn(ui);
                },
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                right_fn(ui, true);
            });
        });
    } else {
        ui.allocate_ui_with_layout(Vec2::new(row_w, 0.0), Layout::top_down(Align::Min), |ui| {
            ui.set_max_width(row_w);
            left_fn(ui);
        });
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.set_max_width(row_w);
            right_fn(ui, false);
        });
    }
}

/// Responsive 2-column grid that clamps both columns strictly to 50% of available width and
/// stacks vertically into 1 full-width column when the window is narrowed below `min_two_col_w`.
fn responsive_two_cols(
    ui: &mut egui::Ui,
    min_two_col_w: f32,
    col_a: impl FnOnce(&mut egui::Ui),
    col_b: impl FnOnce(&mut egui::Ui),
) {
    let avail = ui.available_width();
    ui.set_max_width(avail);
    if avail >= min_two_col_w {
        let gap = 8.0;
        let col_w = ((avail - gap) * 0.5).max(40.0);
        ui.horizontal_top(|ui| {
            ui.set_max_width(avail);
            ui.spacing_mut().item_spacing.x = gap;
            ui.allocate_ui_with_layout(Vec2::new(col_w, 0.0), Layout::top_down(Align::Min), |ui| {
                ui.set_max_width(col_w);
                ui.set_min_width(col_w);
                col_a(ui);
            });
            ui.allocate_ui_with_layout(Vec2::new(col_w, 0.0), Layout::top_down(Align::Min), |ui| {
                ui.set_max_width(col_w);
                ui.set_min_width(col_w);
                col_b(ui);
            });
        });
    } else {
        ui.allocate_ui_with_layout(Vec2::new(avail, 0.0), Layout::top_down(Align::Min), |ui| {
            ui.set_max_width(avail);
            ui.set_min_width(avail);
            col_a(ui);
            ui.add_space(6.0);
            col_b(ui);
        });
    }
}

#[cfg(debug_assertions)]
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
