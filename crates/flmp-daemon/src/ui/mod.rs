//! Minimal monochrome "Liquid Glass" dark studio UI for FLMP (FlowLink MultiPlayer).
//!
//! Palette: Pure carbon black, neutral zinc grays, crisp white typography, and Studio Emerald
//! signal accents — zero dark-blue tint and zero Image-Line orange overlap.

use crate::icon::{build_window_icon, load_header_logo_texture, paint_header_logo};
use crate::prefs::{CachedSession, SessionOnlineState, UserPrefs};
use crate::project_removal::{ProjectRemoval, TRASH_NAME};
use crate::session::{
    AssetUiEntry, FlRestart, SessionController, SessionMode, SessionView, SyncPhase, UiAction,
    flmp_data_root,
};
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

mod active_session;
mod lobby;
#[cfg(debug_assertions)]
mod screenshots;
mod widgets;

#[cfg(debug_assertions)]
pub use screenshots::capture_doc_screenshots;
use widgets::*;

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
    // Always attach our 512x512 hi-DPI runtime icon (including inside macOS `.app` bundles) so
    // the Dock & Cmd+Tab switcher show our FlowLink logo even if macOS IconServices cached an
    // older/quarantined placeholder icon.
    let viewport = egui::ViewportBuilder::default()
        .with_title("FLMP — FlowLink MultiPlayer")
        .with_inner_size([484.0, 784.0])
        .with_min_inner_size([336.0, 460.0])
        .with_icon(Arc::new(build_window_icon()));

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

    // Non-floating slim scrollbar pushed right of the cards (zero overlap) and smooth,
    // non-bouncing scroll physics (zero rubber-band overscroll).
    let mut scroll = egui::style::ScrollStyle::solid();
    scroll.floating = false;
    scroll.bar_width = 5.0;
    scroll.bar_inner_margin = 9.0;
    scroll.bar_outer_margin = 1.0;
    scroll.handle_min_length = 28.0;
    scroll.kinetic.rubber_band = false;
    scroll.kinetic.decay_time = 0.25;
    scroll.kinetic.stop_distance = 0.4;
    style.spacing.scroll = scroll;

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

/// A hosted session being renamed in "Previous Sessions".
struct SessionRename {
    id: String,
    name: String,
    focus_field: bool,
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
    renaming_session: Option<SessionRename>,
    dismissed_update_sha: Option<String>,
    confirming_revert: bool,
    confirming_leave: bool,
    confirming_uninstall: bool,
    /// The project the user is being asked to delete from disk, with what goes with it.
    confirming_delete: Option<ProjectRemoval>,
    scroll_to_uninstall_frames: u8,
    toast: Option<(String, Instant)>,
    changelog: Vec<crate::changelog::Release>,
    show_changelog: bool,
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
        let show_changelog = init_prefs.announces_update();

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
            renaming_session: None,
            dismissed_update_sha: None,
            confirming_revert: false,
            confirming_leave: false,
            confirming_uninstall: false,
            confirming_delete: None,
            scroll_to_uninstall_frames: 0,
            toast: None,
            changelog: crate::changelog::releases(),
            show_changelog,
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
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        // Work around egui 0.38 `WheelState::on_wheel_event` buffering macOS native trackpad
        // momentum events (`MouseWheelSource::Momentum`, `MouseWheelUnit::Point`) into the
        // notched-mouse-wheel smoother whenever `delta.length() >= 8.0` after `TouchPhase::End`.
        // Subdividing large momentum point deltas into `< 7.5pt` chunks preserves the exact total
        // delta and `Momentum` source while keeping post-release coasting 1:1 smooth at 60-120Hz!
        let needs_split = raw_input.events.iter().any(|ev| {
            matches!(
                ev,
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta,
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Momentum,
                    ..
                } if delta.length() >= 7.5
            )
        });
        if needs_split {
            let mut expanded = Vec::with_capacity(raw_input.events.len() + 8);
            for ev in raw_input.events.drain(..) {
                if let egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta,
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Momentum,
                    modifiers,
                } = ev
                    && delta.length() >= 7.5
                {
                    let steps = (delta.length() / 6.0).ceil().clamp(2.0, 32.0) as usize;
                    let step_delta = delta / (steps as f32);
                    for _ in 0..steps {
                        expanded.push(egui::Event::MouseWheel {
                            unit: egui::MouseWheelUnit::Point,
                            delta: step_delta,
                            phase: egui::TouchPhase::Move,
                            source: egui::MouseWheelSource::Momentum,
                            modifiers,
                        });
                    }
                } else {
                    expanded.push(ev);
                }
            }
            raw_input.events = expanded;
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let snap = self.controller.view.lock().unwrap().clone();
        let now = Instant::now();
        // A hover hint narrower than the window wraps its text instead of being cut off.
        let hint_width = (ui.ctx().content_rect().width() - 48.0).clamp(120.0, 320.0);
        if ui.ctx().global_style().spacing.tooltip_width != hint_width {
            ui.ctx()
                .global_style_mut(|style| style.spacing.tooltip_width = hint_width);
        }
        self.render_changelog_popup(ui.ctx(), snap.prefs.hide_whats_new);
        self.render_delete_project_popup(ui.ctx());
        // Capture scroll activity BEFORE `ScrollArea` consumes `smooth_scroll_delta` so we
        // stay at full 60-120Hz during trackpad/mousewheel coasting instead of throttling to 30Hz.
        let is_scrolling = ui
            .ctx()
            .input(|i| i.is_scrolling() || i.smooth_scroll_delta != Vec2::ZERO);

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
                self.confirming_delete = None;
                self.scroll_to_uninstall_frames = 0;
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
        // Keep the right panel margin slim so the solid scrollbar sits close to the window's
        // right edge while cards keep balanced breathing room on both left and right.
        let right_edge_pad: i8 = 4;
        let header_right_pad: i8 = (pad_x - right_edge_pad).max(0);

        let panel_frame = egui::Frame::NONE.fill(BG_CANVAS).inner_margin(Margin {
            left: pad_x,
            right: right_edge_pad,
            top: pad_y,
            bottom: pad_y,
        });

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

                egui::Frame::NONE
                    .inner_margin(Margin {
                        left: 0,
                        right: header_right_pad,
                        top: 0,
                        bottom: 0,
                    })
                    .show(ui, |ui| {
                        self.render_header(ui, &snap);
                        ui.add_space(12.0);

                        let banner_offset = Vec2::new(0.0, (1.0 - banner_ease) * -7.0);
                        let banner_alpha = 0.25 + 0.75 * banner_ease;

                        if let UpdateState::Updating { stage } = &snap.update_state {
                            tinted_glass_card(ui, ACCENT_EMERALD, |ui| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 10.0;
                                    paint_loading_spinner(ui, 20.0, ACCENT_EMERALD);
                                    ui.vertical(|ui| {
                                        ui.spacing_mut().item_spacing.y = 2.0;
                                        truncated_label(
                                            ui,
                                            RichText::new("Updating FLMP")
                                                .strong()
                                                .size(13.0)
                                                .color(TEXT_PRIMARY),
                                        );
                                        wrapped_label(
                                            ui,
                                            RichText::new(format!(
                                                "{stage} FLMP will restart automatically when ready."
                                            ))
                                            .size(11.5)
                                            .color(TEXT_SECONDARY),
                                        );
                                    });
                                });
                            });
                            ui.add_space(10.0);
                        } else if matches!(snap.update_state, UpdateState::Reverting) {
                            tinted_glass_card(ui, DOT_AMBER, |ui| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 10.0;
                                    paint_loading_spinner(ui, 20.0, DOT_AMBER);
                                    ui.vertical(|ui| {
                                        ui.spacing_mut().item_spacing.y = 2.0;
                                        truncated_label(
                                            ui,
                                            RichText::new("Reverting FLMP")
                                                .strong()
                                                .size(13.0)
                                                .color(TEXT_PRIMARY),
                                        );
                                        wrapped_label(
                                            ui,
                                            RichText::new(
                                                "Restoring previous working version and restarting...",
                                            )
                                            .size(11.5)
                                            .color(TEXT_SECONDARY),
                                        );
                                    });
                                });
                            });
                            ui.add_space(10.0);
                        }

                        if let Some(err) = &snap.error_banner {
                            let mut clear = false;
                            animate_slide_scope(ui, banner_offset, banner_alpha, |ui| {
                                if glass_banner(ui, Color32::from_rgb(239, 68, 68), err, true, None)
                                {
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
                            let exit_t =
                                ((TOAST_DURATION_MS as f32 - elapsed_ms) / 220.0).clamp(0.0, 1.0);
                            let toast_alpha = enter_t.min(exit_t);
                            let toast_y = (1.0 - enter_t) * -8.0 + (1.0 - exit_t) * -4.0;
                            let remain =
                                (1.0 - elapsed_ms / (TOAST_DURATION_MS as f32)).clamp(0.0, 1.0);
                            let msg_owned = msg.clone();
                            animate_slide_scope(ui, Vec2::new(0.0, toast_y), toast_alpha, |ui| {
                                glass_banner(ui, ACCENT_EMERALD, &msg_owned, false, Some(remain));
                            });
                            ui.add_space(10.0);
                        }
                    });

                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .wheel_scroll_multiplier(Vec2::new(1.0, 0.85))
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

        // Adaptive frame pacing: full 60-120Hz during transitions/toasts/scrolling, lightweight 30Hz
        // ambient breathing while focused, and ultra-quiet 4Hz when unfocused so FL Studio gets 100% DSP CPU.
        let actively_animating = mode_raw < 1.0
            || tab_raw < 1.0
            || banner_raw < 1.0
            || self.toast.is_some()
            || self.scroll_to_uninstall_frames > 0
            || is_scrolling;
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

    /// "What's new" as a popup over the app. It fades in and out, and closes on its button,
    /// on Escape and on a click beside it.
    fn render_changelog_popup(&mut self, ctx: &egui::Context, hidden_after_updates: bool) {
        let shown = ctx.animate_bool_with_time(
            egui::Id::unique("whats_new_fade"),
            self.show_changelog,
            0.16,
        );
        if shown <= 0.0 {
            return;
        }
        let window = ctx.content_rect();
        let frame = egui::Frame::NONE
            .fill(Color32::from_rgb(21, 21, 24).gamma_multiply(shown))
            .stroke(Stroke::new(
                1.0,
                Color32::from_rgba_unmultiplied(255, 255, 255, 30).gamma_multiply(shown),
            ))
            .corner_radius(CornerRadius::same(14))
            .inner_margin(Margin::symmetric(15, 13));
        let mut hide_after_updates = hidden_after_updates;
        let modal = egui::Modal::new(egui::Id::unique("whats_new"))
            .backdrop_color(Color32::from_black_alpha((150.0 * shown) as u8))
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_opacity(shown);
                ui.set_width((window.width() - 62.0).clamp(200.0, 400.0));
                let mut close = false;
                ui.horizontal(|ui| {
                    truncated_label(
                        ui,
                        RichText::new("What's new")
                            .strong()
                            .size(14.0)
                            .color(TEXT_PRIMARY),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        close = ghost_compact_button(ui, "Close").clicked();
                    });
                });
                ui.add_space(4.0);
                egui::ScrollArea::vertical()
                    .id_salt("changelog")
                    .max_height((window.height() - 200.0).clamp(120.0, 360.0))
                    .show(ui, |ui| {
                        for release in &self.changelog {
                            truncated_label(
                                ui,
                                RichText::new(format!("v{}", release.version))
                                    .strong()
                                    .size(12.5)
                                    .color(TEXT_PRIMARY),
                            );
                            for change in &release.changes {
                                wrapped_label(
                                    ui,
                                    RichText::new(format!("• {change}"))
                                        .size(11.5)
                                        .color(TEXT_SECONDARY),
                                );
                            }
                            ui.add_space(6.0);
                        }
                    });
                ui.add_space(4.0);
                ui.checkbox(
                    &mut hide_after_updates,
                    RichText::new("Don't show this after updates")
                        .size(11.5)
                        .color(TEXT_SECONDARY),
                )
                .on_hover_text(
                    "The What's new button at the bottom of the app still opens this list.",
                );
                close
            });
        if hide_after_updates != hidden_after_updates {
            self.controller
                .send(UiAction::SetWhatsNewHidden(hide_after_updates));
        }
        if self.show_changelog && (modal.inner || modal.should_close()) {
            self.show_changelog = false;
            self.controller.send(UiAction::MarkChangelogSeen);
        }
    }

    /// Opens the confirmation for deleting `project` from disk.
    fn ask_project_delete(&mut self, project: &Path, prefs: &UserPrefs) {
        if !project.is_file() {
            self.toast = Some((
                "That project file is no longer on disk.".into(),
                Instant::now(),
            ));
            return;
        }
        self.confirming_delete = Some(ProjectRemoval::plan(
            project,
            prefs,
            &flmp_data_root().join("journals"),
        ));
    }

    /// Asks before a project is deleted from disk, naming the file and what goes with it.
    fn render_delete_project_popup(&mut self, ctx: &egui::Context) {
        let Some(plan) = &self.confirming_delete else {
            return;
        };
        let counted = |n: usize, one: &str, many: &str| match n {
            0 => None,
            1 => Some(format!("• 1 {one}")),
            _ => Some(format!("• {n} {many}")),
        };
        let backups = plan
            .flmp_copies
            .iter()
            .filter(|copy| {
                copy.parent()
                    .is_some_and(|dir| dir.ends_with("FLMP_Backups"))
            })
            .count();
        let also_removed: Vec<String> = [
            counted(
                plan.flmp_copies.len() - backups,
                "update FLMP saved beside it",
                "updates FLMP saved beside it",
            ),
            counted(backups, "FLMP backup of it", "FLMP backups of it"),
            counted(
                plan.session_ids.len(),
                "previous session and its journal",
                "previous sessions and their journals",
            ),
        ]
        .into_iter()
        .flatten()
        .collect();

        let window = ctx.content_rect();
        let frame = egui::Frame::NONE
            .fill(Color32::from_rgb(21, 21, 24))
            .stroke(Stroke::new(
                1.0,
                Color32::from_rgba_unmultiplied(255, 255, 255, 30),
            ))
            .corner_radius(CornerRadius::same(14))
            .inner_margin(Margin::symmetric(15, 13));
        let (mut confirm, mut cancel) = (false, false);
        let modal = egui::Modal::new(egui::Id::unique("delete_project"))
            .backdrop_color(Color32::from_black_alpha(150))
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_width((window.width() - 62.0).clamp(200.0, 400.0));
                ui.spacing_mut().item_spacing.y = 4.0;
                truncated_label(
                    ui,
                    RichText::new("Delete this project from disk?")
                        .strong()
                        .size(14.0)
                        .color(TEXT_PRIMARY),
                );
                wrapped_label(
                    ui,
                    RichText::new(format!("This file moves to the {TRASH_NAME}:"))
                        .size(11.5)
                        .color(TEXT_SECONDARY),
                );
                wrapped_label(
                    ui,
                    RichText::new(plan.project.display().to_string())
                        .size(11.5)
                        .color(TEXT_PRIMARY),
                );
                if !also_removed.is_empty() {
                    ui.add_space(4.0);
                    wrapped_label(
                        ui,
                        RichText::new("Together with what FLMP made for it:")
                            .size(11.5)
                            .color(TEXT_SECONDARY),
                    );
                    for line in &also_removed {
                        wrapped_label(ui, RichText::new(line).size(11.5).color(TEXT_PRIMARY));
                    }
                }
                ui.add_space(4.0);
                wrapped_label(
                    ui,
                    RichText::new("Samples stay on disk.")
                        .size(11.0)
                        .color(TEXT_MUTED),
                );
                ui.add_space(6.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    confirm = danger_compact_button(ui, &format!("Move to {TRASH_NAME}")).clicked();
                    cancel = ghost_compact_button(ui, "Cancel").clicked();
                });
            });
        if confirm {
            self.controller
                .send(UiAction::DeleteProjectFromDisk(plan.project.clone()));
        }
        if confirm || cancel || modal.should_close() {
            self.confirming_delete = None;
        }
    }

    fn render_updater_footer(&mut self, ui: &mut egui::Ui, snap: &SessionView) {
        let ver_prefix = match &snap.local_short_sha {
            Some(sha) => format!("v{} Beta ({sha})", env!("CARGO_PKG_VERSION")),
            None => format!("v{} Beta", env!("CARGO_PKG_VERSION")),
        };

        let busy = matches!(
            snap.update_state,
            UpdateState::Checking | UpdateState::Updating { .. } | UpdateState::Reverting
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
                    UpdateState::ReleaseAvailable {
                        tag,
                        asset_url,
                        sha256_url,
                        ..
                    } => {
                        let can_in_app = asset_url.is_some() && sha256_url.is_some();
                        let primary_lbl = if can_in_app { "Update" } else { "Download" };
                        let snoozed = self.dismissed_update_sha.as_deref() == Some(tag.as_str());
                        if snoozed {
                            btn_labels.push(primary_lbl.into());
                        } else {
                            btn_labels.push(primary_lbl.into());
                            btn_labels.push("Later".into());
                        }
                    }
                    UpdateState::UpToDate | UpdateState::NotReachable { .. } => {
                        btn_labels.push("Check".into());
                    }
                    UpdateState::Checking
                    | UpdateState::Updating { .. }
                    | UpdateState::Reverting => {}
                }
                btn_labels.push("What's new".into());
                btn_labels.push("Logs".into());
                btn_labels.push("Uninstall".into());
            }
        }
        let label_refs: Vec<&str> = btn_labels.iter().map(String::as_str).collect();
        let right_w = compact_buttons_width(ui, &label_refs);
        let dismissed = |target: &str| self.dismissed_update_sha.as_deref() == Some(target);
        let (status_text, status_color, status_hint) = match &snap.update_state {
            UpdateState::Checking => (format!("{ver_prefix} • Checking..."), TEXT_MUTED, None),
            UpdateState::UpToDate => (format!("{ver_prefix} • Up to date"), DOT_OFFLINE, None),
            UpdateState::Available { target_sha, .. } if dismissed(target_sha) => {
                (format!("{ver_prefix} • Update snoozed"), DOT_OFFLINE, None)
            }
            UpdateState::Available { commits_behind, .. } => (
                if *commits_behind == 1 {
                    format!("{ver_prefix} • 1 update ready")
                } else {
                    format!("{ver_prefix} • {commits_behind} updates ready")
                },
                DOT_ONLINE,
                None,
            ),
            UpdateState::ReleaseAvailable { tag, .. } if dismissed(tag) => {
                (format!("{ver_prefix} • {tag} snoozed"), DOT_OFFLINE, None)
            }
            UpdateState::ReleaseAvailable { tag, .. } => (
                format!("{ver_prefix} • Update {tag} ready"),
                DOT_ONLINE,
                None,
            ),
            UpdateState::Updating { stage } => (stage.clone(), ACCENT_EMERALD, None),
            UpdateState::Reverting => (
                "Reverting to previous version...".to_string(),
                DOT_AMBER,
                None,
            ),
            UpdateState::NotReachable { detail } => (
                format!("{ver_prefix} • Updates not reachable"),
                DOT_OFFLINE,
                Some(detail.as_str()),
            ),
        };
        // The row stacks its buttons under the status instead of cutting the status short.
        let status_w = 15.0 + measure_text_width(ui, &status_text, 11.5, false);

        responsive_split_row(
            ui,
            right_w,
            status_w,
            |ui| {
                let status = if busy {
                    spinner_indicator(ui, status_color, &status_text)
                } else {
                    online_indicator(ui, status_color, &status_text)
                };
                if let Some(hint) = status_hint {
                    status.on_hover_text(hint);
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
                    if self.confirming_uninstall {
                        self.scroll_to_uninstall_frames = 2;
                    }
                }
                if rtl
                    && !self.confirming_revert
                    && ghost_compact_button(ui, "Logs")
                        .on_hover_text("Open FLMP session debug logs folder")
                        .clicked()
                {
                    crate::log_file::open_logs_folder();
                }
                if rtl
                    && !self.confirming_revert
                    && ghost_compact_button(ui, "What's new")
                        .on_hover_text("Changes in this and earlier versions")
                        .clicked()
                {
                    self.show_changelog = true;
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
                    UpdateState::ReleaseAvailable {
                        tag,
                        url,
                        asset_url,
                        sha256_url,
                        ..
                    } => {
                        let can_in_app = asset_url.is_some() && sha256_url.is_some();
                        let primary_lbl = if can_in_app { "Update" } else { "Download" };
                        let hover_tip = if can_in_app {
                            format!(
                                "Downloads {tag}, verifies SHA-256, backs up your current version, installs, and restarts FLMP"
                            )
                        } else {
                            "Open GitHub Releases to download the latest installer".into()
                        };
                        let snoozed = self.dismissed_update_sha.as_deref() == Some(tag.as_str());
                        if snoozed {
                            if ghost_compact_button(ui, primary_lbl)
                                .on_hover_text(&hover_tip)
                                .clicked()
                            {
                                self.dismissed_update_sha = None;
                                if can_in_app {
                                    self.controller.send(UiAction::RunAutoUpdate);
                                } else {
                                    open_url_in_browser(url);
                                }
                            }
                        } else if rtl {
                            if ghost_compact_button(ui, "Later").clicked() {
                                self.dismissed_update_sha = Some(tag.clone());
                            }
                            if accent_compact_button(ui, primary_lbl, true)
                                .on_hover_text(&hover_tip)
                                .clicked()
                            {
                                if can_in_app {
                                    self.controller.send(UiAction::RunAutoUpdate);
                                } else {
                                    open_url_in_browser(url);
                                }
                            }
                        } else {
                            if accent_compact_button(ui, primary_lbl, true)
                                .on_hover_text(&hover_tip)
                                .clicked()
                            {
                                if can_in_app {
                                    self.controller.send(UiAction::RunAutoUpdate);
                                } else {
                                    open_url_in_browser(url);
                                }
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
                    UpdateState::Checking
                    | UpdateState::Updating { .. }
                    | UpdateState::Reverting => {}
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
                    && ghost_compact_button(ui, "What's new")
                        .on_hover_text("Changes in this and earlier versions")
                        .clicked()
                {
                    self.show_changelog = true;
                }
                if !rtl
                    && !self.confirming_revert
                    && ghost_compact_button(ui, "Logs")
                        .on_hover_text("Open FLMP session debug logs folder")
                        .clicked()
                {
                    crate::log_file::open_logs_folder();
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
                    if self.confirming_uninstall {
                        self.scroll_to_uninstall_frames = 2;
                    }
                }
            },
        );
    }
}
