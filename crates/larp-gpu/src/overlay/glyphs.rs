//! Procedural anti-aliased Xbox controller & app feature glyphs shared by
//! both the Classic panel (`overlay.rs`) and New Look (`look.rs`).

/// Controller equivalent (or app-exclusive feature) icon shown beside a control.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PadGlyph {
    A,
    B,
    X,
    Y,
    Lb,
    Rb,
    Lt,
    Rt,
    Ls,
    Rs,
    LsRs,
    LStick,
    RStick,
    DpadUp,
    DpadDown,
    DpadLeft,
    DpadRight,
    View,
    Menu,
    App,
}

impl PadGlyph {
    #[cfg(test)]
    pub(crate) const ALL: [Self; 20] = [
        Self::A,
        Self::B,
        Self::X,
        Self::Y,
        Self::Lb,
        Self::Rb,
        Self::Lt,
        Self::Rt,
        Self::Ls,
        Self::Rs,
        Self::LsRs,
        Self::LStick,
        Self::RStick,
        Self::DpadUp,
        Self::DpadDown,
        Self::DpadLeft,
        Self::DpadRight,
        Self::View,
        Self::Menu,
        Self::App,
    ];
}

#[inline]
fn sd_box(px: f32, py: f32, bx: f32, by: f32, r: f32) -> f32 {
    let dx = px.abs() - bx + r;
    let dy = py.abs() - by + r;
    let outside = (dx.max(0.0).powi(2) + dy.max(0.0).powi(2)).sqrt();
    let inside = dx.max(dy).min(0.0);
    outside + inside - r
}

#[inline]
fn sd_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let pax = px - ax;
    let pay = py - ay;
    let bax = bx - ax;
    let bay = by - ay;
    let denom = (bax * bax + bay * bay).max(1e-6);
    let h = ((pax * bax + pay * bay) / denom).clamp(0.0, 1.0);
    ((pax - bax * h).powi(2) + (pay - bay * h).powi(2)).sqrt()
}

#[inline]
fn cov(dist: f32, aa: f32) -> f32 {
    (0.5 - dist / aa).clamp(0.0, 1.0)
}

#[inline]
fn over(dst: [u8; 3], da: f32, src: [u8; 3], sa: f32) -> ([u8; 3], f32) {
    let out_a = sa + da * (1.0 - sa);
    if out_a <= 1e-5 {
        return ([0, 0, 0], 0.0);
    }
    let mix = |d: u8, s: u8| {
        ((f32::from(s) * sa + f32::from(d) * da * (1.0 - sa)) / out_a)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    ([mix(dst[0], src[0]), mix(dst[1], src[1]), mix(dst[2], src[2])], out_a)
}

/// Signed distance to a vector stroke glyph centered around `(ox, oy)` scaled by `(sx, sy)`.
fn char_dist(ch: char, px: f32, py: f32, ox: f32, oy: f32, sx: f32, sy: f32) -> f32 {
    let x = (px - ox) / sx;
    let y = (py - oy) / sy;
    let seg = |ax: f32, ay: f32, bx: f32, by: f32| sd_segment(x, y, ax, ay, bx, by);
    let d = match ch {
        'A' => seg(0.0, -1.0, -0.78, 1.0)
            .min(seg(0.0, -1.0, 0.78, 1.0))
            .min(seg(-0.46, 0.25, 0.46, 0.25)),
        'B' => seg(-0.65, -1.0, -0.65, 1.0)
            .min(seg(-0.65, -1.0, 0.35, -1.0))
            .min(seg(0.35, -1.0, 0.68, -0.55))
            .min(seg(0.68, -0.55, 0.35, -0.05))
            .min(seg(-0.65, -0.05, 0.42, -0.05))
            .min(seg(0.42, -0.05, 0.75, 0.48))
            .min(seg(0.75, 0.48, 0.38, 1.0))
            .min(seg(-0.65, 1.0, 0.38, 1.0)),
        'D' => seg(-0.65, -1.0, -0.65, 1.0)
            .min(seg(-0.65, -1.0, 0.25, -1.0))
            .min(seg(0.25, -1.0, 0.72, -0.45))
            .min(seg(0.72, -0.45, 0.72, 0.45))
            .min(seg(0.72, 0.45, 0.25, 1.0))
            .min(seg(-0.65, 1.0, 0.25, 1.0)),
        'X' => seg(-0.72, -1.0, 0.72, 1.0).min(seg(0.72, -1.0, -0.72, 1.0)),
        'Y' => seg(-0.76, -1.0, 0.0, 0.02)
            .min(seg(0.76, -1.0, 0.0, 0.02))
            .min(seg(0.0, 0.02, 0.0, 1.0)),
        'L' => seg(-0.55, -1.0, -0.55, 1.0).min(seg(-0.55, 1.0, 0.65, 1.0)),
        'R' => seg(-0.62, -1.0, -0.62, 1.0)
            .min(seg(-0.62, -1.0, 0.38, -1.0))
            .min(seg(0.38, -1.0, 0.68, -0.52))
            .min(seg(0.68, -0.52, 0.35, 0.02))
            .min(seg(-0.62, 0.02, 0.35, 0.02))
            .min(seg(0.05, 0.02, 0.72, 1.0)),
        'T' => seg(-0.78, -1.0, 0.78, -1.0).min(seg(0.0, -1.0, 0.0, 1.0)),
        'S' => seg(0.66, -0.95, -0.62, -0.95)
            .min(seg(-0.62, -0.95, -0.62, -0.02))
            .min(seg(-0.62, -0.02, 0.64, -0.02))
            .min(seg(0.64, -0.02, 0.64, 0.95))
            .min(seg(-0.66, 0.95, 0.64, 0.95)),
        '3' => seg(-0.62, -0.98, 0.56, -0.98)
            .min(seg(0.56, -0.98, 0.56, 0.98))
            .min(seg(-0.42, 0.0, 0.56, 0.0))
            .min(seg(-0.62, 0.98, 0.56, 0.98)),
        _ => 1e3,
    };
    d * sx.min(sy)
}

/// Rasterizes `kind` into a `w` x `h` box, calling `put(x, y, rgb, alpha)` for covered pixels.
pub fn draw_pad_glyph(kind: PadGlyph, w: u32, h: u32, mut put: impl FnMut(u32, u32, [u8; 3], f32)) {
    if w < 4 || h < 4 {
        return;
    }
    let fw = w as f32;
    let fh = h as f32;
    let cx = fw * 0.5;
    let cy = fh * 0.5;
    let r = (fh * 0.46).min(fw * 0.38).max(2.0);
    let aa = (1.15 / r).max(0.04);

    for y in 0..h {
        let py = (y as f32 + 0.5 - cy) / r;
        for x in 0..w {
            let px = (x as f32 + 0.5 - cx) / r;
            let (mut col, mut a) = ([0u8; 3], 0.0f32);
            let mut layer = |rgb: [u8; 3], alpha: f32| {
                if alpha > 0.002 {
                    (col, a) = over(col, a, rgb, alpha);
                }
            };

            match kind {
                PadGlyph::A | PadGlyph::B | PadGlyph::X | PadGlyph::Y => {
                    let (fill, ink, ch) = match kind {
                        PadGlyph::A => ([0x34, 0xB8, 0x48], [0xFF, 0xFF, 0xFF], 'A'),
                        PadGlyph::B => ([0xE0, 0x44, 0x44], [0xFF, 0xFF, 0xFF], 'B'),
                        PadGlyph::X => ([0x38, 0x86, 0xF2], [0xFF, 0xFF, 0xFF], 'X'),
                        _ => ([0xF2, 0xC4, 0x30], [0x16, 0x1A, 0x22], 'Y'),
                    };
                    let d_disc = (px * px + py * py).sqrt() - 0.94;
                    layer(fill, cov(d_disc, aa));
                    let d_rim = ((px * px + py * py).sqrt() - 0.88).abs() - 0.06;
                    layer([255, 255, 255], cov(d_rim, aa) * 0.22);
                    let d_ch = char_dist(ch, px, py, 0.0, 0.02, 0.46, 0.48) - 0.14;
                    layer(ink, cov(d_ch, aa));
                }
                PadGlyph::Lb | PadGlyph::Rb => {
                    let d = sd_box(px, py, 1.18, 0.70, 0.34);
                    layer([0x2B, 0x33, 0x42], cov(d, aa));
                    let rim = (d + 0.08).abs() - 0.08;
                    layer([0xC8, 0xD2, 0xE2], cov(rim, aa));
                    let ch0 = if kind == PadGlyph::Lb { 'L' } else { 'R' };
                    let d0 = char_dist(ch0, px, py, -0.42, 0.02, 0.34, 0.36) - 0.10;
                    let d1 = char_dist('B', px, py, 0.42, 0.02, 0.34, 0.36) - 0.10;
                    layer([0xF2, 0xF5, 0xFA], cov(d0.min(d1), aa));
                }
                PadGlyph::Lt | PadGlyph::Rt => {
                    // Tapered trigger silhouette: slightly wider at top than bottom.
                    let half_w = 1.06 - 0.16 * ((py + 0.8) / 1.6).clamp(0.0, 1.0);
                    let d = sd_box(px, py, half_w, 0.84, 0.30);
                    layer([0x23, 0x2A, 0x38], cov(d, aa));
                    let rim = (d + 0.08).abs() - 0.08;
                    layer([0xB4, 0xC4, 0xDC], cov(rim, aa));
                    let ch0 = if kind == PadGlyph::Lt { 'L' } else { 'R' };
                    let d0 = char_dist(ch0, px, py, -0.38, 0.02, 0.32, 0.38) - 0.10;
                    let d1 = char_dist('T', px, py, 0.38, 0.02, 0.32, 0.38) - 0.10;
                    layer([0xF2, 0xF5, 0xFA], cov(d0.min(d1), aa));
                }
                PadGlyph::Ls | PadGlyph::Rs => {
                    let dist = (px * px + py * py).sqrt();
                    layer([0x22, 0x28, 0x34], cov(dist - 0.96, aa));
                    layer([0xC2, 0xCC, 0xDC], cov((dist - 0.88).abs() - 0.08, aa));
                    layer([0x64, 0x72, 0x88], cov((dist - 0.66).abs() - 0.05, aa));
                    let ch0 = if kind == PadGlyph::Ls { 'L' } else { 'R' };
                    let d0 = char_dist(ch0, px, py, -0.32, 0.02, 0.28, 0.34) - 0.09;
                    let d1 = char_dist('3', px, py, 0.34, 0.02, 0.26, 0.34) - 0.09;
                    layer([0xF4, 0xF7, 0xFC], cov(d0.min(d1), aa));
                }
                PadGlyph::LsRs => {
                    let d = sd_box(px, py, 1.22, 0.74, 0.36);
                    layer([0x22, 0x28, 0x34], cov(d, aa));
                    layer([0x84, 0xCE, 0xFF], cov((d + 0.07).abs() - 0.07, aa));
                    let dl = char_dist('L', px, py, -0.58, 0.02, 0.28, 0.34) - 0.09;
                    let dr = char_dist('R', px, py, 0.58, 0.02, 0.28, 0.34) - 0.09;
                    let plus = sd_segment(px, py, -0.14, 0.02, 0.14, 0.02)
                        .min(sd_segment(px, py, 0.0, -0.12, 0.0, 0.16))
                        - 0.06;
                    layer([0xF2, 0xF6, 0xFC], cov(dl.min(dr), aa));
                    layer([0x84, 0xCE, 0xFF], cov(plus, aa));
                }
                PadGlyph::LStick | PadGlyph::RStick => {
                    let dist = (px * px + py * py).sqrt();
                    layer([0x24, 0x2B, 0x38], cov(dist - 0.76, aa));
                    layer([0x96, 0xA4, 0xBA], cov((dist - 0.70).abs() - 0.07, aa));
                    let ch = if kind == PadGlyph::LStick { 'L' } else { 'R' };
                    let dc = char_dist(ch, px, py, 0.0, 0.02, 0.30, 0.34) - 0.10;
                    layer([0xEE, 0xF2, 0xF8], cov(dc, aa));
                    // Four tiny cardinal directional ticks around the stick cap.
                    let tick = sd_segment(px, py, 0.0, -0.96, 0.0, -0.88)
                        .min(sd_segment(px, py, 0.0, 0.88, 0.0, 0.96))
                        .min(sd_segment(px, py, -0.96, 0.0, -0.88, 0.0))
                        .min(sd_segment(px, py, 0.88, 0.0, 0.96, 0.0))
                        - 0.07;
                    layer([0x7E, 0xCE, 0xFF], cov(tick, aa));
                }
                PadGlyph::DpadUp | PadGlyph::DpadDown | PadGlyph::DpadLeft | PadGlyph::DpadRight => {
                    let d_v = sd_box(px, py, 0.30, 0.90, 0.09);
                    let d_h = sd_box(px, py, 0.90, 0.30, 0.09);
                    let cross = d_v.min(d_h);
                    layer([0x36, 0x3F, 0x50], cov(cross, aa));
                    layer([0x7A, 0x88, 0xA0], cov((cross + 0.06).abs() - 0.06, aa));
                    let arm = match kind {
                        PadGlyph::DpadUp => sd_box(px, py + 0.56, 0.24, 0.30, 0.07),
                        PadGlyph::DpadDown => sd_box(px, py - 0.56, 0.24, 0.30, 0.07),
                        PadGlyph::DpadLeft => sd_box(px + 0.56, py, 0.30, 0.24, 0.07),
                        _ => sd_box(px - 0.56, py, 0.30, 0.24, 0.07),
                    };
                    layer([0x84, 0xD8, 0xFF], cov(arm, aa));
                    let center = (px * px + py * py).sqrt() - 0.14;
                    layer([0x1E, 0x24, 0x30], cov(center, aa));
                }
                PadGlyph::View => {
                    let dist = (px * px + py * py).sqrt();
                    layer([0x24, 0x2A, 0x36], cov(dist - 0.92, aa));
                    layer([0x8E, 0x9A, 0xB0], cov((dist - 0.85).abs() - 0.07, aa));
                    // Two overlapping hollow squares (Xbox View button).
                    let sq1 = sd_box(px + 0.18, py + 0.16, 0.28, 0.24, 0.03).abs() - 0.06;
                    let sq2_fill = sd_box(px - 0.16, py - 0.16, 0.28, 0.24, 0.03);
                    let sq2 = sq2_fill.abs() - 0.06;
                    layer([0xEB, 0xF0, 0xF8], cov(sq1, aa));
                    layer([0x24, 0x2A, 0x36], cov(sq2_fill, aa));
                    layer([0xEB, 0xF0, 0xF8], cov(sq2, aa));
                }
                PadGlyph::Menu => {
                    let dist = (px * px + py * py).sqrt();
                    layer([0x24, 0x2A, 0x36], cov(dist - 0.92, aa));
                    layer([0x8E, 0x9A, 0xB0], cov((dist - 0.85).abs() - 0.07, aa));
                    let bar = sd_segment(px, py, -0.44, -0.34, 0.44, -0.34)
                        .min(sd_segment(px, py, -0.44, 0.0, 0.44, 0.0))
                        .min(sd_segment(px, py, -0.44, 0.34, 0.44, 0.34))
                        - 0.08;
                    layer([0xEB, 0xF0, 0xF8], cov(bar, aa));
                }
                PadGlyph::App => {
                    let d = sd_box(px, py, 1.08, 0.86, 0.26);
                    layer([0x14, 0x16, 0x1E], cov(d, aa));
                    layer([0x4A, 0x56, 0x6C], cov((d + 0.08).abs() - 0.08, aa));
                    let dd = char_dist('D', px, py, -0.42, 0.02, 0.36, 0.48) - 0.12;
                    layer([0xF4, 0xF7, 0xFF], cov(dd, aa));
                    let dl = char_dist('L', px, py, 0.42, 0.02, 0.36, 0.48) - 0.12;
                    let t = ((py + 0.55) / 1.1).clamp(0.0, 1.0);
                    let l_col = [
                        (128.0 + (36.0 - 128.0) * t).round() as u8,
                        (216.0 + (116.0 - 216.0) * t).round() as u8,
                        255,
                    ];
                    layer(l_col, cov(dl, aa));
                }
            }

            if a > 0.002 {
                put(x, y, col, a);
            }
        }
    }
}
