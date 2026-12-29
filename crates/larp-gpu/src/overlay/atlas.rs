//! GPU `R8_UNORM` glyph atlas backed by embedded SIL OFL subsets of
//! Inter (Regular & SemiBold) and JetBrains Mono (tabular numerals), with
//! Windows GDI (`Microsoft YaHei UI`) fallback for CJK and extended glyphs.

use std::collections::HashMap;
use std::sync::OnceLock;

use ab_glyph::{Font, FontRef, PxScale, ScaleFont};

const INTER_REGULAR_TTF: &[u8] = include_bytes!("../../assets/fonts/Inter-Regular.ttf");
const INTER_SEMIBOLD_TTF: &[u8] = include_bytes!("../../assets/fonts/Inter-SemiBold.ttf");
const JB_MONO_TTF: &[u8] = include_bytes!("../../assets/fonts/JetBrainsMono-Regular.ttf");

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FontFace {
    Sans = 0,
    SansSemiBold = 1,
    Mono = 2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct GlyphKey {
    face: FontFace,
    /// Quantized pixel height in quarter-pixels (`round(px * 4.0)`).
    px_q4: u16,
    ch: char,
}

#[derive(Clone, Copy, Debug)]
pub struct GlyphEntry {
    pub uv: [f32; 4],
    pub offset: [f32; 2],
    pub size: [f32; 2],
    pub advance: f32,
}

struct EmbeddedFonts {
    sans: FontRef<'static>,
    sans_bold: FontRef<'static>,
    mono: FontRef<'static>,
}

fn fonts() -> &'static EmbeddedFonts {
    static FONTS: OnceLock<EmbeddedFonts> = OnceLock::new();
    FONTS.get_or_init(|| EmbeddedFonts {
        sans: FontRef::try_from_slice(INTER_REGULAR_TTF).expect("valid embedded Inter-Regular.ttf"),
        sans_bold: FontRef::try_from_slice(INTER_SEMIBOLD_TTF)
            .expect("valid embedded Inter-SemiBold.ttf"),
        mono: FontRef::try_from_slice(JB_MONO_TTF)
            .expect("valid embedded JetBrainsMono-Regular.ttf"),
    })
}

impl EmbeddedFonts {
    fn get(&self, face: FontFace) -> &FontRef<'static> {
        match face {
            FontFace::Sans => &self.sans,
            FontFace::SansSemiBold => &self.sans_bold,
            FontFace::Mono => &self.mono,
        }
    }
}

pub struct GlyphAtlas {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
    entries: HashMap<GlyphKey, GlyphEntry>,
    tabular_adv: HashMap<(FontFace, u16), f32>,
    shelf_x: u32,
    shelf_y: u32,
    shelf_h: u32,
    /// Union dirty row span `(y_min, y_max_exclusive)` awaiting GPU upload.
    dirty_rows: Option<(u32, u32)>,
    pub generation: u64,
}

impl GlyphAtlas {
    pub fn new(size: u32) -> Self {
        let size = size.clamp(512, 2048);
        Self {
            width: size,
            height: size,
            pixels: vec![0u8; (size as usize) * (size as usize)],
            entries: HashMap::with_capacity(512),
            tabular_adv: HashMap::with_capacity(32),
            shelf_x: 1,
            shelf_y: 1,
            shelf_h: 0,
            dirty_rows: None,
            generation: 1,
        }
    }

    pub fn resize_clear(&mut self, size: u32) {
        let size = size.clamp(512, 2048);
        if self.width == size && self.height == size {
            return;
        }
        self.width = size;
        self.height = size;
        self.pixels.resize((size as usize) * (size as usize), 0);
        self.reset();
    }

    pub fn reset(&mut self) {
        self.pixels.fill(0);
        self.entries.clear();
        self.tabular_adv.clear();
        self.shelf_x = 1;
        self.shelf_y = 1;
        self.shelf_h = 0;
        self.dirty_rows = Some((0, self.height));
        self.generation += 1;
    }

    pub fn take_dirty_rows(&mut self) -> Option<(u32, u32)> {
        self.dirty_rows.take()
    }

    #[inline]
    fn quantize_px(px: f32) -> u16 {
        (px.clamp(8.0, 128.0) * 4.0).round() as u16
    }

    /// Fixed uniform digit advance (`'0'..='9'`) so changing counters never jitter.
    pub fn tabular_digit_advance(&mut self, face: FontFace, px: f32) -> f32 {
        let px_q4 = Self::quantize_px(px);
        if let Some(&adv) = self.tabular_adv.get(&(face, px_q4)) {
            return adv;
        }
        let scale = PxScale::from(f32::from(px_q4) * 0.25);
        let font = fonts().get(face).as_scaled(scale);
        let mut max_adv = 0.0f32;
        for ch in '0'..='9' {
            let gid = font.glyph_id(ch);
            max_adv = max_adv.max(font.h_advance(gid));
        }
        let adv = max_adv.max((f32::from(px_q4) * 0.25) * 0.52);
        self.tabular_adv.insert((face, px_q4), adv);
        adv
    }

    pub fn line_metrics(&self, face: FontFace, px: f32) -> (f32, f32, f32) {
        let scale = PxScale::from(px.clamp(8.0, 128.0));
        let f = fonts().get(face).as_scaled(scale);
        let ascent = f.ascent();
        let descent = f.descent();
        let gap = f.line_gap();
        (ascent, descent, (ascent - descent + gap).max(px * 1.15))
    }

    pub fn measure_text(&mut self, face: FontFace, px: f32, text: &str, tabular: bool) -> f32 {
        let px_q4 = Self::quantize_px(px);
        let scale_px = f32::from(px_q4) * 0.25;
        let scaled = fonts().get(face).as_scaled(PxScale::from(scale_px));
        let tab_adv = if tabular {
            Some(self.tabular_digit_advance(face, scale_px))
        } else {
            None
        };
        let mut total = 0.0f32;
        for ch in text.chars() {
            if let Some(t) = tab_adv
                && ch.is_ascii_digit()
            {
                total += t;
                continue;
            }
            if let Some(e) = self.entries.get(&GlyphKey { face, px_q4, ch }) {
                total += e.advance;
            } else {
                let gid = scaled.glyph_id(ch);
                if gid.0 != 0 || ch == ' ' {
                    total += scaled.h_advance(gid);
                } else {
                    total += self.get_or_insert(face, px, ch, tabular).advance;
                }
            }
        }
        total
    }

    /// Writes `text` truncated with `…` if wider than `max_w`, using `out` scratch.
    pub fn truncate_to_fit<'a>(
        &mut self,
        face: FontFace,
        px: f32,
        text: &'a str,
        max_w: f32,
        tabular: bool,
        out: &'a mut String,
    ) -> &'a str {
        out.clear();
        if max_w <= 4.0 {
            return "";
        }
        let full = self.measure_text(face, px, text, tabular);
        if full <= max_w {
            return text;
        }
        let ell = self.measure_text(face, px, "…", false);
        let budget = (max_w - ell).max(0.0);
        let mut acc = 0.0f32;
        let px_q4 = Self::quantize_px(px);
        let scale_px = f32::from(px_q4) * 0.25;
        let tab_adv = tabular.then(|| self.tabular_digit_advance(face, scale_px));
        for ch in text.chars() {
            let adv = if let Some(t) = tab_adv
                && ch.is_ascii_digit()
            {
                t
            } else {
                self.get_or_insert(face, px, ch, false).advance
            };
            if acc + adv > budget {
                break;
            }
            out.push(ch);
            acc += adv;
        }
        out.push('…');
        out.as_str()
    }

    pub fn get_or_insert(
        &mut self,
        face: FontFace,
        px: f32,
        ch: char,
        tabular: bool,
    ) -> GlyphEntry {
        let px_q4 = Self::quantize_px(px);
        let scale_px = f32::from(px_q4) * 0.25;
        let key = GlyphKey { face, px_q4, ch };
        let tab_adv = if tabular && ch.is_ascii_digit() {
            Some(self.tabular_digit_advance(face, scale_px))
        } else {
            None
        };
        if let Some(mut entry) = self.entries.get(&key).copied() {
            if let Some(t) = tab_adv {
                let extra = (t - entry.size[0]) * 0.5;
                if entry.size[0] > 0.0 {
                    entry.offset[0] = extra.max(0.0).floor();
                }
                entry.advance = t;
            }
            return entry;
        }

        let font = fonts().get(face);
        let scaled = font.as_scaled(PxScale::from(scale_px));
        let gid = font.glyph_id(ch);

        let (gw, gh, ox, oy, adv, coverage) = if ch == ' ' || ch.is_control() {
            let adv = if ch == '\t' {
                scaled.h_advance(font.glyph_id(' ')) * 4.0
            } else {
                scaled.h_advance(gid)
            };
            (0u32, 0u32, 0.0f32, 0.0f32, adv, Vec::new())
        } else if gid.0 != 0 {
            let adv = scaled.h_advance(gid);
            let glyph = gid.with_scale_and_position(PxScale::from(scale_px), ab_glyph::point(0.0, 0.0));
            if let Some(outlined) = font.outline_glyph(glyph) {
                let bounds = outlined.px_bounds();
                let gw = bounds.width().ceil().max(0.0) as u32;
                let gh = bounds.height().ceil().max(0.0) as u32;
                let mut cov = vec![0u8; (gw as usize) * (gh as usize)];
                outlined.draw(|x, y, c| {
                    if x < gw && y < gh {
                        cov[(y as usize) * (gw as usize) + (x as usize)] =
                            (c.clamp(0.0, 1.0) * 255.0).round() as u8;
                    }
                });
                (gw, gh, bounds.min.x, bounds.min.y + scaled.ascent(), adv, cov)
            } else {
                (0, 0, 0.0, 0.0, adv, Vec::new())
            }
        } else {
            rasterize_gdi_fallback(ch, scale_px, face == FontFace::SansSemiBold, scaled.ascent())
        };

        let mut entry = GlyphEntry {
            uv: [0.0; 4],
            offset: [ox, oy],
            size: [gw as f32, gh as f32],
            advance: adv,
        };

        if gw > 0 && gh > 0 {
            let pad = 1u32;
            let need_w = gw + pad;
            let need_h = gh + pad;
            if self.shelf_x + need_w >= self.width {
                self.shelf_x = 1;
                self.shelf_y += self.shelf_h + pad;
                self.shelf_h = 0;
            }
            if self.shelf_y + need_h >= self.height {
                self.reset();
            }
            let ax = self.shelf_x;
            let ay = self.shelf_y;
            self.shelf_x += need_w;
            self.shelf_h = self.shelf_h.max(gh);

            let aw = self.width as usize;
            for row in 0..gh as usize {
                let src = row * (gw as usize);
                let dst = (ay as usize + row) * aw + (ax as usize);
                self.pixels[dst..dst + gw as usize].copy_from_slice(&coverage[src..src + gw as usize]);
            }
            let y0 = ay;
            let y1 = (ay + gh).min(self.height);
            self.dirty_rows = Some(match self.dirty_rows {
                Some((min_y, max_y)) => (min_y.min(y0), max_y.max(y1)),
                None => (y0, y1),
            });

            let inv_w = 1.0 / self.width as f32;
            let inv_h = 1.0 / self.height as f32;
            entry.uv = [
                ax as f32 * inv_w,
                ay as f32 * inv_h,
                (ax + gw) as f32 * inv_w,
                (ay + gh) as f32 * inv_h,
            ];
        }

        self.entries.insert(key, entry);
        if let Some(t) = tab_adv {
            let mut adjusted = entry;
            if adjusted.size[0] > 0.0 {
                adjusted.offset[0] = ((t - adjusted.size[0]) * 0.5).max(0.0).floor();
            }
            adjusted.advance = t;
            return adjusted;
        }
        entry
    }
}

fn rasterize_gdi_fallback(
    ch: char,
    px: f32,
    _bold: bool,
    ascent: f32,
) -> (u32, u32, f32, f32, f32, Vec<u8>) {
    let h = px.ceil().max(10.0) as u32;
    let wide = if larp_core::i18n::char_width(ch) >= 2 { h } else { ((h as f32) * 0.65).ceil() as u32 };
    let trad = larp_core::i18n::language().eq_ignore_ascii_case("zh-TW");
    if let Some(cov) = super::font::rasterize_unicode(ch, wide, h, trad) {
        let oy = (ascent - h as f32 * 0.85).max(0.0);
        return (wide, h, 0.0, oy, wide as f32 + 1.0, cov);
    }
    (0, 0, 0.0, 0.0, px * 0.6, Vec::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_fonts_are_under_300_kb_and_tabular_digits_match() {
        let total = INTER_REGULAR_TTF.len() + INTER_SEMIBOLD_TTF.len() + JB_MONO_TTF.len();
        assert!(total < 300 * 1024, "embedded font subsets = {total} bytes");

        let mut atlas = GlyphAtlas::new(1024);
        let w0 = atlas.measure_text(FontFace::Mono, 14.0, "000.0", true);
        let w1 = atlas.measure_text(FontFace::Mono, 14.0, "111.1", true);
        let w8 = atlas.measure_text(FontFace::Mono, 14.0, "888.8", true);
        assert!((w0 - w1).abs() < 0.01);
        assert!((w1 - w8).abs() < 0.01);
    }
}
