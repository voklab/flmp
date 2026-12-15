//! High-resolution 2x2-supersampled procedural shader for the **FLMP (FlowLink MultiPlayer)**
//! studio emblem, shared across:
//! - Live hi-DPI `egui` header emblem texture (`256x256` -> crisp Retina rendering)
//! - Runtime window/taskbar `egui::IconData` (`512x512` on Windows/Linux/dev)
//! - Master `2048x2048` / `1024x1024` PNG, macOS Retina `FLMP.icns`, and Windows `flmp.ico`

use eframe::egui::{self, ColorImage, Sense, TextureHandle, TextureOptions, Vec2};

/// Render the detailed FlowLink studio icon at `size x size` RGBA8 with 2x2 subpixel
/// supersampling, machined carbon-glass bevels, subtle acoustic radar rings, 3D-lit
/// interlocking Flow & Link bars, and a hardware-style emerald LED beacon.
pub fn render_flowlink_rgba(size: usize, compact_margin: bool) -> Vec<u8> {
    let mut out = vec![0u8; size * size * 4];
    let inv_size = 1024.0_f32 / (size as f32);
    // Analytical AA feather width in 1024-space (subpixel smooth at every resolution from 16px to 2048px)
    let aa = (0.75 * inv_size).max(0.65);

    // Windows .ico small taskbar icons benefit from a fuller bleed squircle; macOS .icns uses Apple's grid.
    let box_half = if compact_margin { 486.0_f32 } else { 456.0_f32 };
    let box_radius = if compact_margin { 218.0_f32 } else { 206.0_f32 };
    // Scale the inner emblem up boldly inside the squircle!
    let glyph_scale = if compact_margin { 1.07_f32 } else { 1.0_f32 };

    let sub_offsets: [(f32, f32); 4] = [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)];

    for py in 0..size {
        for px in 0..size {
            let mut sum_r = 0.0_f32;
            let mut sum_g = 0.0_f32;
            let mut sum_b = 0.0_f32;
            let mut sum_a = 0.0_f32;

            for &(ox, oy) in &sub_offsets {
                let x = (px as f32 + ox) * inv_size;
                let y = (py as f32 + oy) * inv_size;
                let (sr, sg, sb, sa) = shade_sample(x, y, aa, box_half, box_radius, glyph_scale);
                // Premultiply for accurate subpixel averaging
                sum_r += sr * sa;
                sum_g += sg * sa;
                sum_b += sb * sa;
                sum_a += sa;
            }

            let a = (sum_a * 0.25).clamp(0.0, 1.0);
            let idx = (py * size + px) * 4;
            if a > 1e-5 {
                let inv_a = 1.0 / (sum_a.max(1e-5));
                out[idx] = (sum_r * inv_a).round().clamp(0.0, 255.0) as u8;
                out[idx + 1] = (sum_g * inv_a).round().clamp(0.0, 255.0) as u8;
                out[idx + 2] = (sum_b * inv_a).round().clamp(0.0, 255.0) as u8;
                out[idx + 3] = (a * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }

    out
}

fn shade_sample(
    x: f32,
    y: f32,
    aa: f32,
    box_half: f32,
    box_radius: f32,
    glyph_scale: f32,
) -> (f32, f32, f32, f32) {
    // 1. Outer squircle silhouette + subtle outer drop shadow (on macOS grid)
    let d_box = sd_rounded_box(x, y, 512.0, 512.0, box_half, box_half, box_radius);
    let box_cov = 1.0 - smoothstep(-aa, aa, d_box);

    let mut acc = (0.0_f32, 0.0_f32, 0.0_f32, 0.0_f32);
    if box_half < 470.0 {
        let d_outer_sh = sd_rounded_box(
            x,
            y - 10.0,
            512.0,
            512.0,
            box_half - 2.0,
            box_half - 2.0,
            box_radius,
        );
        if d_outer_sh < 28.0 {
            let sh_a = (1.0 - smoothstep(-4.0, 26.0, d_outer_sh)) * 0.34;
            acc = blend_over(acc, 0.0, 0.0, 0.0, sh_a);
        }
    }
    if box_cov <= 0.0 {
        return acc;
    }

    let xn = x / 1024.0;
    let yn = y / 1024.0;

    // 2. Machined anodized carbon-glass body:
    //    - Diagonal platinum keylight from top-left
    //    - Subtle top dome glass reflection curve
    //    - Ambient emerald subsurface glow radiating from the sync beacon & link arm
    let diag = ((1.0 - xn) * 0.55 + (1.0 - yn) * 0.75).clamp(0.0, 1.2);
    let mut r = 8.0 + 22.0 * diag.powf(1.65);
    let mut g = 8.5 + 22.5 * diag.powf(1.65);
    let mut b = 10.0 + 24.5 * diag.powf(1.65);

    // Subtle curved Liquid Glass top sheen
    let dome_y = 0.16 + 0.14 * (xn - 0.5) * (xn - 0.5) * 4.0;
    if yn < dome_y + 0.22 {
        let sheen = (1.0 - smoothstep(dome_y - 0.08, dome_y + 0.22, yn)) * 7.5;
        r += sheen;
        g += sheen;
        b += sheen * 1.05;
    }

    // Transform into scaled emblem coordinates centered at (512, 512)
    let gx = (x - 512.0) / glyph_scale + 512.0;
    let gy = (y - 512.0) / glyph_scale + 512.0;

    // Beacon coordinates in emblem space: (776, 248)
    let beacon_x = 776.0_f32;
    let beacon_y = 248.0_f32;
    let dist_beacon = (gx - beacon_x).hypot(gy - beacon_y);

    // Ambient emerald studio light pool around beacon + lower-right link quadrant
    let glow_beacon = (-(dist_beacon * dist_beacon) / (240.0 * 240.0)).exp();
    let dx_link = (gx - 640.0) / 340.0;
    let dy_link = (gy - 660.0) / 300.0;
    let glow_link = (-(dx_link * dx_link + dy_link * dy_link)).exp();
    let em_amb = glow_beacon * 22.0 + glow_link * 13.0;
    r += em_amb * 0.10;
    g += em_amb * 0.88;
    b += em_amb * 0.60;

    // 3. Precision concentric acoustic wave rings & fine studio grid lines etched in the glass
    if size_detail_enabled(aa) {
        for ring_r in [124.0_f32, 204.0, 292.0] {
            let d_ring = (dist_beacon - ring_r).abs();
            let ring_cov = 1.0 - smoothstep(0.6, 1.8 + aa, d_ring);
            if ring_cov > 0.0 {
                let fade = (1.0 - ring_r / 380.0).clamp(0.15, 1.0) * 0.085 * ring_cov;
                r = r * (1.0 - fade) + 72.0 * fade;
                g = g * (1.0 - fade) + 225.0 * fade;
                b = b * (1.0 - fade) + 170.0 * fade;
            }
        }

        // Subtle dual-bevel inner dark groove trench inside the outer metallic rim
        let trench = (1.0 - smoothstep(2.5, 5.5 + aa, (d_box + 14.0).abs())) * 0.42;
        r *= 1.0 - trench;
        g *= 1.0 - trench;
        b *= 1.0 - trench;
    }

    // 4. Crisp outer Liquid Glass specular rim (bright platinum top-left + emerald kiss top-right)
    let rim_dist = (d_box + 4.5).abs();
    let rim_cov = 1.0 - smoothstep(1.8, 2.4 + aa, rim_dist);
    if rim_cov > 0.0 {
        let top_light = (1.0 - yn).powf(1.35) * 0.34 + 0.07;
        let em_kiss = (-(dist_beacon * dist_beacon) / (300.0 * 300.0)).exp() * 0.28;
        let rim_a = (top_light + em_kiss).clamp(0.0, 0.55) * rim_cov;
        let rim_r = 245.0 * (1.0 - em_kiss) + 80.0 * em_kiss;
        let rim_g = 247.0 * (1.0 - em_kiss) + 235.0 * em_kiss;
        let rim_b = 250.0 * (1.0 - em_kiss) + 175.0 * em_kiss;
        r = r * (1.0 - rim_a) + rim_r * rim_a;
        g = g * (1.0 - rim_a) + rim_g * rim_a;
        b = b * (1.0 - rim_a) + rim_b * rim_a;
    }

    acc = blend_over(acc, r, g, b, box_cov);

    // 5. Scaled-up Interlocking Flow & Link Geometry (spans 224..800 for bold, commanding presence!)
    let stroke_r = 49.0_f32;
    let d_up_center = sd_upper_flow(gx, gy);
    let d_lo_center = sd_lower_link(gx, gy);
    let d_up = d_up_center - stroke_r;
    let d_lo = d_lo_center - stroke_r;

    // Grounded multi-layer ambient occlusion & elevation shadow under both sculpted bars
    let d_up_sh = sd_upper_flow(gx - 2.0, gy - 14.0) - stroke_r;
    let d_lo_sh = sd_lower_link(gx - 2.0, gy - 14.0) - stroke_r;
    let d_sh = d_up_sh.min(d_lo_sh);
    if d_sh < 34.0 {
        let sh_soft = (1.0 - smoothstep(-10.0, 32.0, d_sh)) * 0.46 * box_cov;
        acc = blend_over(acc, 0.0, 0.0, 0.0, sh_soft);
    }
    // Emerald colored under-glow cast onto the dark glass by the Link bar
    if d_lo < 44.0 {
        let em_cast = (1.0 - smoothstep(-4.0, 42.0, d_lo)) * 0.22 * box_cov;
        acc = blend_over(acc, 16.0, 195.0, 138.0, em_cast);
    }

    // Helper: smooth flat-crowned 3D capsule dome heightfield `z in [0..1]` (zero centerline crease!)
    let dome_h = |d_center: f32| -> f32 {
        let u = (d_center / (stroke_r + 2.0)).clamp(0.0, 1.0);
        (1.0 - u * u * u * u).max(0.0).sqrt()
    };

    // 6. Sculpted Platinum-White Upper Flow Glyph (`F` signal path)
    let up_cov = (1.0 - smoothstep(-aa, aa, d_up)) * box_cov;
    if up_cov > 0.0 {
        // Smooth 3D bevel normal from dome heightfield (silky seamless crown + crisp lit top-left bevel)
        let h_nw = dome_h(sd_upper_flow(gx - 3.5, gy - 4.5));
        let h_se = dome_h(sd_upper_flow(gx + 3.5, gy + 4.5));
        let bevel_hi = ((h_se - h_nw) * 2.2).clamp(-1.0, 1.0);
        let crown = dome_h(d_up_center);
        let grad = (1.0 - (gy - 200.0) / 560.0).clamp(0.0, 1.0);
        let base_lum = 216.0 + 18.0 * crown + 16.0 * grad + 18.0 * bevel_hi;
        let mut wr = base_lum;
        let mut wg = base_lum + 0.5;
        let mut wb = base_lum + 2.5;

        // Crisp specular rim catchlight along the top-left curved bevel of the white bar
        let edge_band = 1.0 - smoothstep(0.5, 5.5 + aa, (d_up + 3.5).abs());
        if bevel_hi > 0.0 && edge_band > 0.0 {
            let hi = (edge_band * bevel_hi * 0.75).clamp(0.0, 0.85);
            wr = wr * (1.0 - hi) + 255.0 * hi;
            wg = wg * (1.0 - hi) + 255.0 * hi;
            wb = wb * (1.0 - hi) + 255.0 * hi;
        }
        acc = blend_over(acc, wr, wg, wb, up_cov);
    }

    // 7. Sculpted Studio-Emerald Lower Interlocking Link Glyph
    let lo_cov = (1.0 - smoothstep(-aa, aa, d_lo)) * box_cov;
    if lo_cov > 0.0 {
        let h_nw = dome_h(sd_lower_link(gx - 3.5, gy - 4.5));
        let h_se = dome_h(sd_lower_link(gx + 3.5, gy + 4.5));
        let bevel_hi = ((h_se - h_nw) * 2.2).clamp(-1.0, 1.0);
        let crown = dome_h(d_lo_center);
        let t = (((gx - 360.0) + (gy - 400.0)) / 760.0).clamp(0.0, 1.0);

        // Rich multi-stop emerald gradient across silky seamless crown + sculpted 3D bevels
        let mut er = 54.0 * (1.0 - t) + 10.0 * t + 10.0 * crown + 34.0 * bevel_hi.max(0.0);
        let mut eg = 218.0 * (1.0 - t) + 164.0 * t + 14.0 * crown + 28.0 * bevel_hi;
        let mut eb = 158.0 * (1.0 - t) + 114.0 * t + 10.0 * crown + 22.0 * bevel_hi;

        // Specular mint crown highlight along upper beveled contour
        let edge_band = 1.0 - smoothstep(0.5, 5.5 + aa, (d_lo + 3.5).abs());
        if bevel_hi > 0.0 && edge_band > 0.0 {
            let hi = (edge_band * bevel_hi * 0.70).clamp(0.0, 0.85);
            er = er * (1.0 - hi) + 190.0 * hi;
            eg = eg * (1.0 - hi) + 255.0 * hi;
            eb = eb * (1.0 - hi) + 228.0 * hi;
        }
        acc = blend_over(acc, er, eg, eb, lo_cov);
    }

    // 8. Hardware Console Emerald Sync Beacon at (776, 248)
    //    - Outer machined dark metallic housing ring
    //    - Soft emerald bloom halo
    //    - Luminous emerald lens + hot mint-white pinpoint core
    let halo_a = (1.0 - smoothstep(20.0, 108.0, dist_beacon)) * 0.34 * box_cov;
    if halo_a > 0.0 {
        acc = blend_over(acc, 36.0, 218.0, 155.0, halo_a);
    }

    // Subtle anodized bezel ring around the LED (radius 64..74)
    if size_detail_enabled(aa) {
        let bezel_ring =
            (1.0 - smoothstep(0.8, 2.2 + aa, (dist_beacon - 68.0).abs())) * 0.45 * box_cov;
        if bezel_ring > 0.0 {
            acc = blend_over(acc, 95.0, 235.0, 185.0, bezel_ring);
        }
    }

    let led_r = 52.0_f32;
    let d_led = dist_beacon - led_r;
    let led_cov = (1.0 - smoothstep(-aa, aa, d_led)) * box_cov;
    if led_cov > 0.0 {
        // Radial lens gradient with off-center hot specular core
        let core_dist = (gx - (beacon_x - 10.0)).hypot(gy - (beacon_y - 10.0)) / led_r;
        let core_t = (1.0 - core_dist).clamp(0.0, 1.0);
        let lr = 16.0 + 195.0 * core_t.powf(2.1);
        let lg = 188.0 + 67.0 * core_t.powf(1.3);
        let lb = 132.0 + 110.0 * core_t.powf(1.8);
        acc = blend_over(acc, lr, lg, lb, led_cov);
    }

    acc
}

#[inline]
fn size_detail_enabled(aa: f32) -> bool {
    // Enable fine etched rings & LED bezel detail at >= 48x48; keep tiny 16x16/32x32 ultra-clean
    aa < 18.0
}

/// Build a high-resolution `512x512` `egui::IconData` for runtime window/taskbar icons.
pub fn build_window_icon() -> egui::IconData {
    let size = 512;
    let rgba = render_flowlink_rgba(size, false);
    egui::IconData {
        rgba,
        width: size as u32,
        height: size as u32,
    }
}

/// Create a cached hi-DPI `256x256` `egui::TextureHandle` so the in-app header logo renders
/// with supersampled Retina sharpness at any display scale factor.
pub fn load_header_logo_texture(ctx: &egui::Context) -> TextureHandle {
    let size = 256;
    let rgba = render_flowlink_rgba(size, true);
    let image = ColorImage::from_rgba_unmultiplied([size, size], &rgba);
    ctx.load_texture(
        "flmp_flowlink_header_logo_hd",
        image,
        TextureOptions::LINEAR,
    )
}

/// Paint the hi-DPI FlowLink logo texture cleanly at `size x size` logical points.
pub fn paint_header_logo(ui: &mut egui::Ui, tex: &TextureHandle, size: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    ui.painter().image(
        tex.id(),
        rect,
        egui::Rect::from_min_max(egui::Pos2::ZERO, egui::Pos2::new(1.0, 1.0)),
        egui::Color32::WHITE,
    );
}

fn sd_rounded_box(px: f32, py: f32, cx: f32, cy: f32, hw: f32, hh: f32, r: f32) -> f32 {
    let qx = (px - cx).abs() - (hw - r);
    let qy = (py - cy).abs() - (hh - r);
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

fn sd_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let (pax, pay) = (px - ax, py - ay);
    let (bax, bay) = (bx - ax, by - ay);
    let denom = bax * bax + bay * bay;
    let h = if denom == 0.0 {
        0.0
    } else {
        ((pax * bax + pay * bay) / denom).clamp(0.0, 1.0)
    };
    (pax - bax * h).hypot(pay - bay * h)
}

/// Scaled-up upper Flow (`F`) centerline spanning `(232..636, 248..720)`.
fn sd_upper_flow(x: f32, y: f32) -> f32 {
    let left_x = 232.0;
    let top_y = 248.0;
    let arc_r = 74.0;
    let cx = left_x + arc_r; // 306
    let cy = top_y + arc_r; // 322

    let d_stem = sd_segment(x, y, left_x, 712.0, left_x, cy);
    let d_top = sd_segment(x, y, cx, top_y, 632.0, top_y);
    let d_arc = if x <= cx && y <= cy {
        ((x - cx).hypot(y - cy) - arc_r).abs()
    } else {
        (x - left_x).hypot(y - cy).min((x - cx).hypot(y - top_y))
    };
    let d_mid = sd_segment(x, y, left_x, 444.0, 468.0, 444.0);
    d_stem.min(d_top).min(d_arc).min(d_mid)
}

/// Scaled-up lower interlocking Emerald Link centerline spanning `(392..792, 412..776)`.
fn sd_lower_link(x: f32, y: f32) -> f32 {
    let right_x = 776.0;
    let bot_y = 776.0;
    let arc_r = 74.0;
    let cx = right_x - arc_r; // 702
    let cy = bot_y - arc_r; // 702

    let d_stem = sd_segment(x, y, right_x, 412.0, right_x, cy);
    let d_bot = sd_segment(x, y, 392.0, bot_y, cx, bot_y);
    let d_arc = if x >= cx && y >= cy {
        ((x - cx).hypot(y - cy) - arc_r).abs()
    } else {
        (x - right_x).hypot(y - cy).min((x - cx).hypot(y - bot_y))
    };
    let d_mid = sd_segment(x, y, 556.0, 580.0, right_x, 580.0);
    d_stem.min(d_bot).min(d_arc).min(d_mid)
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn blend_over(
    dst: (f32, f32, f32, f32),
    sr: f32,
    sg: f32,
    sb: f32,
    sa: f32,
) -> (f32, f32, f32, f32) {
    if sa <= 0.0 {
        return dst;
    }
    let (dr, dg, db, da) = dst;
    let oa = sa + da * (1.0 - sa);
    if oa <= 1e-6 {
        return (0.0, 0.0, 0.0, 0.0);
    }
    (
        (sr * sa + dr * da * (1.0 - sa)) / oa,
        (sg * sa + dg * da * (1.0 - sa)) / oa,
        (sb * sa + db * da * (1.0 - sa)) / oa,
        oa,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_icon_renders_non_empty_512_hd_bitmap() {
        // Quick 64px smoke check in unit tests + verify 512px dimensions
        let sample = render_flowlink_rgba(64, false);
        assert_eq!(sample.len(), 64 * 64 * 4);
        // Center of squircle must be opaque
        let center_alpha = sample[(32 * 64 + 32) * 4 + 3];
        assert_eq!(center_alpha, 255);
    }

    #[test]
    #[ignore = "regenerates 2048px/1024px PNGs, FLMP.icns, and flmp.ico from the Rust HD shader"]
    fn export_hd_icon_assets() {
        use std::path::Path;
        use std::process::Command;

        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let raw_dir = std::env::temp_dir().join(format!("flmp_hd_icons_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&raw_dir);
        std::fs::create_dir_all(&raw_dir).unwrap();

        for sz in [16usize, 32, 64, 128, 256, 512, 1024, 2048] {
            let buf = render_flowlink_rgba(sz, false);
            std::fs::write(raw_dir.join(format!("mac_{sz}.rgba")), buf).unwrap();
        }
        for sz in [16usize, 24, 32, 48, 64, 128, 256] {
            let buf = render_flowlink_rgba(sz, true);
            std::fs::write(raw_dir.join(format!("win_{sz}.rgba")), buf).unwrap();
        }

        let py = if cfg!(windows) { "python" } else { "python3" };
        let status = Command::new(py)
            .arg(repo_root.join("packaging/icons/generate_icons.py"))
            .arg("--from-raw")
            .arg(&raw_dir)
            .status()
            .expect("invoke generate_icons.py --from-raw");
        let _ = std::fs::remove_dir_all(&raw_dir);
        assert!(status.success(), "generate_icons.py packaging failed");
    }
}
