//! Cross-platform file pickers, ambient Liquid Glass visuals, buttons, and responsive layout helpers.

use super::*;

// ---------------------------------------------------------------------------
// File Pickers (Cross-Platform Windows & macOS)
// ---------------------------------------------------------------------------

pub(super) fn project_stem_name(path: &Path) -> Option<String> {
    path.file_stem()
        .and_then(|s| s.to_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub(super) fn pick_fl_studio_dialog() -> Option<PathBuf> {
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

pub(super) fn pick_flp_dialog() -> Option<PathBuf> {
    let mut dlg = rfd::FileDialog::new()
        .set_title("Select FL Studio Project (.flp)")
        .add_filter("FL Studio Project", &["flp"]);
    if let Some(dir) = default_fl_projects_dir() {
        dlg = dlg.set_directory(dir);
    }
    dlg.pick_file()
}

pub(super) fn save_flp_dialog(default_name: &str) -> Option<PathBuf> {
    let mut dlg = rfd::FileDialog::new()
        .set_title("Save FL Studio Project (.flp)")
        .add_filter("FL Studio Project", &["flp"])
        .set_file_name(default_name);
    if let Some(dir) = default_fl_projects_dir() {
        dlg = dlg.set_directory(dir);
    }
    dlg.save_file()
}

pub(super) fn pick_audio_dialog() -> Option<PathBuf> {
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
pub(super) enum PulseKind {
    Live,
    Busy,
    Calm,
    Static,
}

pub(super) fn ease_out_cubic(t: f32) -> f32 {
    let x = t.clamp(0.0, 1.0);
    1.0 - (1.0 - x).powi(3)
}

/// Renders child widgets inside a sub-pixel translated + opacity-faded scope without altering
/// the parent layout width (preventing card border stretch during horizontal/vertical slides).
pub(super) fn animate_slide_scope(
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

pub(super) fn paint_soft_radial_orb(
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

pub(super) fn paint_ambient_backdrop(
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

pub(super) fn paint_breathing_orb(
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

pub(super) fn pulse_kind_for_color(dot_color: Color32) -> PulseKind {
    if dot_color == DOT_ONLINE || dot_color == ACCENT_EMERALD {
        PulseKind::Live
    } else if dot_color == DOT_AMBER {
        PulseKind::Busy
    } else {
        PulseKind::Static
    }
}

/// Crisp rotating circular loading wheel rendered with smooth continuous animation.
pub(super) fn paint_loading_spinner(ui: &mut egui::Ui, diameter: f32, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(diameter), Sense::hover());
    ui.ctx().request_repaint();
    let painter = ui.painter();
    let center = rect.center();
    let radius = (diameter * 0.5 - 1.5).max(3.0);
    let stroke_w = (diameter * 0.14).clamp(1.6, 2.6);

    // Subtle track circle
    painter.circle_stroke(
        center,
        radius,
        Stroke::new(
            stroke_w,
            Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 38),
        ),
    );

    // Smoothly rotating tapered arc (~235 degrees)
    let t = ui.ctx().input(|i| i.time) as f32;
    let start_angle = t * 6.2;
    let sweep = std::f32::consts::TAU * 0.65;
    let segments = 20usize;
    let mut prev = Pos2::new(
        center.x + radius * start_angle.cos(),
        center.y + radius * start_angle.sin(),
    );
    for step in 1..=segments {
        let frac = step as f32 / segments as f32;
        let angle = start_angle + sweep * frac;
        let pt = Pos2::new(
            center.x + radius * angle.cos(),
            center.y + radius * angle.sin(),
        );
        let alpha = (35.0 + 220.0 * frac * frac).min(255.0) as u8;
        painter.line_segment(
            [prev, pt],
            Stroke::new(
                stroke_w,
                Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha),
            ),
        );
        prev = pt;
    }
    // Rounded glowing leading tip
    painter.circle_filled(prev, stroke_w * 0.55, color);
}

pub(super) fn spinner_indicator(ui: &mut egui::Ui, color: Color32, label: &str) -> egui::Response {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        paint_loading_spinner(ui, 13.0, color);
        truncated_label(ui, RichText::new(label).size(11.5).color(TEXT_SECONDARY));
    })
    .response
}

pub(super) fn render_shared_asset_row(ui: &mut egui::Ui, asset: &AssetUiEntry) {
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

pub(super) fn glass_card(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) {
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

pub(super) fn tinted_glass_card(
    ui: &mut egui::Ui,
    tint: Color32,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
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

pub(super) fn inset_row(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) {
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

pub(super) fn glass_banner(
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
            let galley = egui::WidgetText::from(RichText::new(text).size(12.0).color(TEXT_PRIMARY))
                .into_galley(
                    ui,
                    Some(egui::TextWrapMode::Wrap),
                    text_w,
                    egui::TextStyle::Body,
                );
            // The row has its final height before anything is placed, so the dot, the text
            // and the close button center on one line however often the text wraps.
            let tallest_fixed_item = if dismissible {
                ui.spacing().interact_size.y
            } else {
                16.0
            };
            let row_size = Vec2::new(inner_w, galley.size().y.max(tallest_fixed_item));
            ui.allocate_ui_with_layout(row_size, Layout::left_to_right(Align::Center), |ui| {
                let (rect, _) = ui.allocate_exact_size(Vec2::new(10.0, 16.0), Sense::hover());
                paint_breathing_orb(
                    ui,
                    rect.center(),
                    3.4,
                    accent,
                    pulse_kind_for_color(accent),
                    0.0,
                );
                ui.add(egui::Label::new(galley));
                if dismissible {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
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

pub(super) fn section_heading(ui: &mut egui::Ui, title: &str, subtitle: Option<&str>) {
    wrapped_label(
        ui,
        RichText::new(title).strong().size(14.0).color(TEXT_PRIMARY),
    );
    if let Some(sub) = subtitle {
        wrapped_label(ui, RichText::new(sub).size(11.5).color(TEXT_MUTED));
    }
}

const STATUS_PILL_MARGIN_Y: i8 = 4;

/// Height of a [`status_pill`], for rows that center other items on it.
pub(super) fn status_pill_height(ui: &egui::Ui) -> f32 {
    ui.spacing().interact_size.y + 2.0 * f32::from(STATUS_PILL_MARGIN_Y)
}

pub(super) fn status_pill(ui: &mut egui::Ui, dot_color: Color32, label: &str) {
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
        .inner_margin(Margin::symmetric(10, STATUS_PILL_MARGIN_Y))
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

pub(super) fn online_indicator(
    ui: &mut egui::Ui,
    dot_color: Color32,
    label: &str,
) -> egui::Response {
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
pub(super) fn segmented_tabs(ui: &mut egui::Ui, active: &mut LobbyTab) -> Option<f32> {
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

pub(super) fn primary_button(
    ui: &mut egui::Ui,
    label: &str,
    height: f32,
    enabled: bool,
) -> egui::Response {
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

pub(super) fn secondary_full_button(ui: &mut egui::Ui, label: &str, height: f32) -> egui::Response {
    secondary_full_button_enabled(ui, label, height, true)
}

pub(super) fn secondary_full_button_enabled(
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

pub(super) fn accent_compact_button(
    ui: &mut egui::Ui,
    label: &str,
    enabled: bool,
) -> egui::Response {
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

pub(super) fn danger_compact_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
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

pub(super) fn ghost_compact_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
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

const DANGER_HOVER: Color32 = Color32::from_rgb(248, 113, 113);

/// A small trash can drawn with lines, `size` points tall.
pub(super) fn paint_trash_icon(painter: &egui::Painter, center: Pos2, size: f32, color: Color32) {
    let unit = size / 12.0;
    let at = |x: f32, y: f32| center + Vec2::new(x, y) * unit;
    let stroke = Stroke::new(1.1, color);
    painter.line_segment([at(-5.0, -3.5), at(5.0, -3.5)], stroke);
    painter.line(
        vec![at(-1.8, -3.5), at(-1.8, -5.5), at(1.8, -5.5), at(1.8, -3.5)],
        stroke,
    );
    painter.line(
        vec![at(-3.8, -3.5), at(-3.1, 5.5), at(3.1, 5.5), at(3.8, -3.5)],
        stroke,
    );
    painter.line_segment([at(-1.3, -1.0), at(-1.3, 3.0)], stroke);
    painter.line_segment([at(1.3, -1.0), at(1.3, 3.0)], stroke);
}

/// The "delete from disk" control of a row. It has the size of that row's "×" button.
pub(super) fn trash_compact_button(ui: &mut egui::Ui) -> egui::Response {
    let width = measure_text_width(ui, "×", 11.5, false) + ui.spacing().button_padding.x * 2.0;
    let btn = egui::Button::new("")
        .fill(Color32::from_rgba_unmultiplied(255, 255, 255, 12))
        .stroke(Stroke::new(
            1.0,
            Color32::from_rgba_unmultiplied(255, 255, 255, 20),
        ))
        .corner_radius(CornerRadius::same(8))
        .min_size(Vec2::new(width, 26.0));
    let resp = ui.add(btn);
    let color = if resp.hovered() {
        DANGER_HOVER
    } else {
        TEXT_SECONDARY
    };
    paint_trash_icon(ui.painter(), resp.rect.center(), 12.0, color);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// What was clicked in a [`removable_pill`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PillClick {
    Label,
    Delete,
    Remove,
}

/// One pill holding a clickable label and, at its right end, a small trash can and a "×".
/// The pill has a known width before it is placed, so a wrapping row moves it to the next
/// line as one piece.
pub(super) fn removable_pill(
    ui: &mut egui::Ui,
    label: &str,
    label_hint: &str,
    delete_hint: &str,
    remove_hint: &str,
) -> Option<PillClick> {
    const HEIGHT: f32 = 22.0;
    const ICON: f32 = 18.0;
    let pad_left = ui.spacing().button_padding.x;
    let fixed_w = pad_left + 2.0 + ICON * 2.0 + 2.0;
    let galley = egui::WidgetText::from(RichText::new(label).size(11.0).color(TEXT_SECONDARY))
        .into_galley(
            ui,
            Some(egui::TextWrapMode::Truncate),
            (ui.max_rect().width() - fixed_w).max(ICON),
            egui::TextStyle::Button,
        );
    let (rect, pill_resp) =
        ui.allocate_exact_size(Vec2::new(galley.size().x + fixed_w, HEIGHT), Sense::hover());
    let icon_rect = egui::Rect::from_center_size(
        Pos2::new(rect.right() - 2.0 - ICON / 2.0, rect.center().y),
        Vec2::splat(ICON),
    );
    let delete_rect = icon_rect.translate(Vec2::new(-ICON, 0.0));
    let label_rect = rect.with_max_x(delete_rect.left());
    let id = pill_resp.id;
    let label_resp = ui
        .interact(label_rect, id.with("label"), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(label_hint);
    let delete_resp = ui
        .interact(delete_rect, id.with("delete"), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(delete_hint);
    let remove_resp = ui
        .interact(icon_rect, id.with("remove"), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(remove_hint);

    let painter = ui.painter();
    let round = CornerRadius::same(99);
    painter.rect_filled(
        rect,
        round,
        Color32::from_rgba_unmultiplied(255, 255, 255, 10),
    );
    painter.rect_stroke(
        rect,
        round,
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 18)),
        egui::StrokeKind::Inside,
    );
    let label_hov = ui
        .ctx()
        .animate_bool_responsive(id.with("label_hov"), label_resp.hovered());
    if label_hov > 0.01 {
        painter.rect_stroke(
            rect,
            round,
            Stroke::new(
                1.0,
                Color32::from_rgba_unmultiplied(52, 211, 153, (70.0 * label_hov) as u8),
            ),
            egui::StrokeKind::Inside,
        );
    }
    for (icon, resp) in [(delete_rect, &delete_resp), (icon_rect, &remove_resp)] {
        let hov = ui
            .ctx()
            .animate_bool_responsive(resp.id.with("hov"), resp.hovered());
        if hov > 0.01 {
            painter.circle_filled(
                icon.center(),
                ICON / 2.0,
                Color32::from_rgba_unmultiplied(255, 255, 255, (26.0 * hov) as u8),
            );
        }
    }
    paint_trash_icon(
        painter,
        delete_rect.center(),
        10.0,
        if delete_resp.hovered() {
            DANGER_HOVER
        } else {
            TEXT_MUTED
        },
    );
    painter.galley(
        Pos2::new(
            rect.left() + pad_left,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        TEXT_SECONDARY,
    );
    painter.text(
        icon_rect.center(),
        egui::Align2::CENTER_CENTER,
        "×",
        egui::FontId::proportional(12.0),
        if remove_resp.hovered() {
            TEXT_PRIMARY
        } else {
            TEXT_MUTED
        },
    );

    if remove_resp.clicked() {
        Some(PillClick::Remove)
    } else if delete_resp.clicked() {
        Some(PillClick::Delete)
    } else if label_resp.clicked() {
        Some(PillClick::Label)
    } else {
        None
    }
}

pub(super) fn truncated_label(ui: &mut egui::Ui, text: RichText) -> egui::Response {
    ui.add(egui::Label::new(text).truncate())
}

pub(super) fn wrapped_label(ui: &mut egui::Ui, text: RichText) -> egui::Response {
    ui.add(egui::Label::new(text).wrap())
}

pub(super) fn measure_text_width(ui: &egui::Ui, text: &str, font_size: f32, strong: bool) -> f32 {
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

pub(super) fn compact_buttons_width(ui: &egui::Ui, labels: &[&str]) -> f32 {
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
pub(super) fn responsive_split_row(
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
        const BUTTON_H: f32 = 26.0;
        let left_max_w = (row_w - right_w - 10.0).max(min_left_w);
        // A left part lower than the buttons is centered on them. Its height is only known
        // once it is laid out, so the offset comes from the height it had one frame earlier.
        let left_h_id = ui.next_auto_id().with("split_row_left_height");
        let last_left_h: Option<f32> = ui.data(|d| d.get_temp(left_h_id));
        ui.horizontal(|ui| {
            ui.set_max_width(row_w);
            ui.allocate_ui_with_layout(
                Vec2::new(left_max_w, BUTTON_H),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.set_max_width(left_max_w);
                    ui.add_space(((BUTTON_H - last_left_h.unwrap_or(BUTTON_H)) / 2.0).max(0.0));
                    let top = ui.cursor().top();
                    left_fn(ui);
                    let left_h = ui.min_rect().bottom() - top;
                    if last_left_h != Some(left_h) {
                        ui.data_mut(|d| d.insert_temp(left_h_id, left_h));
                        ui.ctx().request_repaint();
                    }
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
pub(super) fn responsive_two_cols(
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
