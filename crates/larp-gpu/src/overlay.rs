//! Panels of text the layer draws over the frame it presents: the settings
//! menu (`larp_hle::settings`) in the middle, the performance panel
//! ([`perf`]) in the top left corner, and the pipelines' progress
//! (`crate::pipeline`) in the middle of the top, each shown and hidden on
//! its own.
//! Drawn on the host side, at the output size, after the title's frame is
//! copied into the swap chain's buffer.
//!
//! A panel is opaque. It is drawn into pixels on the processor once per
//! change of its content, into an upload buffer of its own, and each
//! present while it shows copies that buffer into the back buffer
//! (`CopyTextureRegion`), on either path a picture reaches the swap chain
//! by (`Host::present`, and frame generation's own presents). With none
//! shown, the present reads one flag and nothing else is done; nothing runs
//! on the recording threads.

pub mod atlas;
mod font;
mod glyphs;
pub mod gpu;
pub mod layout;
pub mod perf;
pub mod scene;

pub use glyphs::{PadGlyph, draw_pad_glyph};

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

/// The colour of a span of text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Heading,
    Text,
    Dim,
    /// A value as it stands.
    Value,
    /// A value fixed elsewhere (by the environment).
    Fixed,
    /// "Takes effect at once".
    Now,
    /// "Takes effect at the next start".
    Later,
    /// Something the player should look at.
    Warn,
    /// A colour of its own (the performance panel's memory pools).
    Rgb([u8; 3]),
    /// A procedural pad glyph drawn in a 3-cell slot at `Span::column`.
    Glyph(PadGlyph),
}

/// What a row is, which sets its height and its background.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Band {
    Plain,
    /// The panel's title row.
    Title,
    /// The row the cursor is on.
    Selected,
    /// Two-column row with independent left/right selection highlights around `split`
    /// and a continuous vertical divider between the panes.
    SplitSelected { left: bool, right: bool, split: u16 },
    /// A framed search input field (`active`: focused / typing).
    Search { active: bool },
    /// A heading over rows that belong together.
    Section,
    /// A row to look at: a warning, or an answer to the last press.
    Warning,
    /// A thin row with a line across.
    Rule,
    /// A bar graph across the row, oldest bar first, the newest against
    /// the right margin: each bar's height (255 the row's) and colour.
    /// Its spans are not drawn.
    Bars(Vec<(u8, Tone)>),
    /// A row of two lines' height whose first span is drawn at twice the
    /// size (each of its characters takes two columns); the other spans
    /// stand on its baseline.
    Head,
    /// A thin bar across the row, `thick` pixels high before scaling, a
    /// pixel below the row's top: a dim track, the parts laid on it from
    /// the left (each's length in 65,535ths of the track, and its colour),
    /// and a light mark across the row's height at `mark` (the same
    /// scale). The row is three pixels higher than the bar. Its spans are
    /// not drawn.
    Meter { parts: Vec<(u16, [u8; 3])>, mark: Option<u16>, thick: u8 },
}

/// Text at a column of the panel's grid.
#[derive(Debug, Clone, PartialEq)]
pub struct Span {
    pub column: u16,
    pub text: String,
    pub tone: Tone,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub band: Band,
    pub spans: Vec<Span>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scrollbar {
    pub first_row: usize,
    pub row_count: usize,
    pub offset: usize,
    pub visible: usize,
    pub total: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Panel {
    pub columns: u16,
    pub rows: Vec<Row>,
    pub scrollbar: Option<Scrollbar>,
}

/// A place a panel is drawn at, each with a panel of its own: the middle
/// of the output (the menu's, [`show`]), its top left corner
/// ([`show_in_corner`]), the middle of its top ([`show_at_top`]) and, under
/// the others, the title's weapon wheel ([`show_on_wheel`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Middle = 0,
    Corner = 1,
    Top = 2,
    Wheel = 3,
}

const PLACES: [Place; 4] = [Place::Wheel, Place::Middle, Place::Corner, Place::Top];

/// A place's panel: whether it shows, and the panel with its number (one
/// more at each show, over all places).
struct Slot {
    shown: AtomicBool,
    panel: Mutex<Option<(u64, Content)>>,
}

/// Paints a picture for an output `width` x `height`: its size and its
/// pixels (RGBA in display values, rows top to bottom; the alpha is how
/// solid each pixel is over the frame), or none if it does not fit.
pub type Painter = std::sync::Arc<dyn Fn(u32, u32) -> Option<(u32, u32, Vec<[u8; 4]>)> + Send + Sync>;

/// Horizontal alignment of a painted overlay. Its height remains centered.
#[derive(Clone, Copy, Default)]
pub enum PaintedAlignment {
    Left,
    #[default]
    Center,
    Right,
}

impl PaintedAlignment {
    fn x(self, available: u32) -> u32 {
        let inset = available.min(24);
        match self {
            Self::Left => inset,
            Self::Center => available / 2,
            Self::Right => available - inset,
        }
    }
}

/// What a place shows: a panel of text, or a picture painted by its owner.
#[derive(Clone)]
enum Content {
    Panel(Panel),
    Painted(Painter, PaintedAlignment),
}

static SLOTS: [Slot; 4] = [const { Slot { shown: AtomicBool::new(false), panel: Mutex::new(None) } }; 4];
/// Whether any legacy panel shows: read lock-free while none does.
static SHOWN: AtomicBool = AtomicBool::new(false);
/// Whether any native D3D12 scene (F3 HUD or F1/F10 Settings) is visible.
static NATIVE_SHOWN: AtomicBool = AtomicBool::new(false);
static NATIVE_PERF: Mutex<Option<scene::PerfScene>> = Mutex::new(None);
static NATIVE_MENU: Mutex<Option<scene::MenuScene>> = Mutex::new(None);
static NATIVE_HITS: Mutex<scene::MenuHitLayout> = Mutex::new(scene::MenuHitLayout { rects: Vec::new(), scrollbar: None });
static CHANGING: Mutex<()> = Mutex::new(());
static NUMBER: AtomicU64 = AtomicU64::new(0);

fn sync_native_shown() {
    let perf = NATIVE_PERF.lock().unwrap_or_else(|e| e.into_inner()).is_some();
    let menu = NATIVE_MENU.lock().unwrap_or_else(|e| e.into_inner()).is_some();
    NATIVE_SHOWN.store(perf || menu, Ordering::Release);
}

pub fn show_perf_scene(scene: scene::PerfScene) {
    *NATIVE_PERF.lock().unwrap_or_else(|e| e.into_inner()) = Some(scene);
    sync_native_shown();
}

pub fn hide_perf_scene() {
    *NATIVE_PERF.lock().unwrap_or_else(|e| e.into_inner()) = None;
    sync_native_shown();
}

pub fn show_menu_scene(scene: scene::MenuScene) {
    take_away(Place::Middle);
    *NATIVE_MENU.lock().unwrap_or_else(|e| e.into_inner()) = Some(scene);
    sync_native_shown();
}

pub fn hide_menu_scene() {
    *NATIVE_MENU.lock().unwrap_or_else(|e| e.into_inner()) = None;
    NATIVE_HITS.lock().unwrap_or_else(|e| e.into_inner()).rects.clear();
    NATIVE_HITS.lock().unwrap_or_else(|e| e.into_inner()).scrollbar = None;
    sync_native_shown();
}

pub fn menu_hit_layout() -> scene::MenuHitLayout {
    NATIVE_HITS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn put(place: Place, panel: Panel) {
    put_content(place, Content::Panel(panel));
}

fn put_content(place: Place, panel: Content) {
    let slot = &SLOTS[place as usize];
    let number = NUMBER.fetch_add(1, Ordering::Relaxed) + 1;
    *slot.panel.lock().unwrap_or_else(|e| e.into_inner()) = Some((number, panel));
    let _changing = CHANGING.lock().unwrap_or_else(|e| e.into_inner());
    slot.shown.store(true, Ordering::Release);
    SHOWN.store(true, Ordering::Release);
}

fn take_away(place: Place) {
    let _changing = CHANGING.lock().unwrap_or_else(|e| e.into_inner());
    SLOTS[place as usize].shown.store(false, Ordering::Release);
    SHOWN.store(SLOTS.iter().any(|s| s.shown.load(Ordering::Acquire)), Ordering::Release);
}

/// Shows `panel` in the middle from the next present on, in place of the
/// one shown there.
pub fn show(panel: Panel) {
    put(Place::Middle, panel);
}

/// Shows in the middle, from the next present on, the picture `painter`
/// paints for the output (called again on each show and output change).
pub fn show_painted(painter: Painter) {
    show_painted_aligned(painter, PaintedAlignment::Center);
}

/// Shows a painted panel in the menu slot with an explicit horizontal alignment.
pub fn show_painted_aligned(painter: Painter, alignment: PaintedAlignment) {
    put_content(Place::Middle, Content::Painted(painter, alignment));
}

/// Shows no panel in the middle from the next present on.
pub fn hide() {
    take_away(Place::Middle);
    hide_menu_scene();
}

/// Shows over the title's weapon wheel, in the middle, the picture `painter`
/// paints, where the output can have one blended over it.
pub fn show_on_wheel(painter: Painter) {
    put_content(Place::Wheel, Content::Painted(painter, PaintedAlignment::Center));
}

/// Shows nothing over the weapon wheel from the next present on.
pub fn hide_on_wheel() {
    take_away(Place::Wheel);
}

/// Shows `panel` in the top left corner from the next present on, in place
/// of the one shown there.
#[allow(dead_code)]
pub(crate) fn show_in_corner(panel: Panel) {
    put(Place::Corner, panel);
}

/// Shows no panel in the corner from the next present on.
pub(crate) fn hide_corner() {
    take_away(Place::Corner);
}

/// Shows `panel` in the middle of the top from the next present on, in
/// place of the one shown there.
pub(crate) fn show_at_top(panel: Panel) {
    put(Place::Top, panel);
}

/// Shows no panel at the top from the next present on.
pub(crate) fn hide_top() {
    take_away(Place::Top);
}

/// Whether a panel is to be drawn.
pub(crate) fn shown() -> bool {
    SHOWN.load(Ordering::Acquire) || NATIVE_SHOWN.load(Ordering::Acquire)
}

/// A cell of the grid before scaling: the smoothed glyph (10 x 18) and a
/// pixel of space on either side and below it.
const CELL_W: u32 = 12;
const GLYPH_H: u32 = 18;
/// Rows' heights before scaling, and the panel's margin.
const ROW_H: u32 = 26;
const TITLE_H: u32 = 34;
const RULE_H: u32 = 12;
const MARGIN: u32 = 20;

/// How a panel is drawn: the scale of its pixels, and its spacing before
/// scaling.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Look {
    /// Pixels of the picture for one before scaling; need not be whole.
    scale: f32,
    /// Around the rows, and between the panel's sides and its text.
    margin: u32,
    /// A plain row's height.
    row: u32,
    /// A line around the panel.
    border: bool,
}

impl Look {
    /// The settings menu's.
    fn menu(scale: f32) -> Look {
        Look { scale, margin: MARGIN, row: ROW_H, border: true }
    }

    /// The corner panel's: closer set, with no line around it.
    fn corner(scale: f32) -> Look {
        Look { scale, margin: 12, row: 22, border: false }
    }

    /// A length before scaling, in the picture's pixels.
    fn px(&self, v: u32) -> u32 {
        (v as f32 * self.scale).round() as u32
    }
}

const BACKGROUND: [u8; 3] = [16, 18, 24];
const SEARCH_BG: [u8; 3] = [10, 12, 18];
const BORDER: [u8; 3] = [58, 74, 102];
const TITLE_BAND: [u8; 3] = [26, 32, 46];
const SELECTED_BAND: [u8; 3] = [36, 54, 86];
const SECTION_BAND: [u8; 3] = [22, 27, 38];
const WARNING_BAND: [u8; 3] = [66, 30, 26];
const RULE: [u8; 3] = [46, 54, 70];
const MARK: [u8; 3] = [238, 241, 246];

fn tone(tone: Tone) -> [u8; 3] {
    match tone {
        Tone::Heading => [238, 241, 246],
        Tone::Text => [214, 220, 230],
        Tone::Dim => [128, 138, 152],
        Tone::Value => [146, 210, 255],
        Tone::Fixed => [228, 182, 100],
        Tone::Now => [132, 204, 148],
        Tone::Later => [212, 170, 112],
        Tone::Warn => [255, 140, 112],
        Tone::Rgb(colour) => colour,
        Tone::Glyph(_) => [214, 220, 230],
    }
}

fn row_height(band: &Band, look: &Look) -> u32 {
    match band {
        Band::Title => TITLE_H,
        Band::Rule => RULE_H,
        Band::Bars(_) | Band::Head => 2 * look.row,
        Band::Meter { thick, .. } => u32::from(*thick) + 3,
        Band::Plain | Band::Selected | Band::SplitSelected { .. } | Band::Search { .. } | Band::Section | Band::Warning => look.row,
    }
}

/// Where the first row starts before scaling: a title row against the
/// border, any other a margin below it.
fn top(panel: &Panel, look: &Look) -> u32 {
    if panel.rows.first().is_some_and(|r| r.band == Band::Title) { 1 } else { look.margin }
}

/// The panel's size in pixels before scaling.
fn size(panel: &Panel, look: &Look) -> (u32, u32) {
    let width = 2 * look.margin + u32::from(panel.columns) * CELL_W;
    let height = top(panel, look) + look.margin + panel.rows.iter().map(|r| row_height(&r.band, look)).sum::<u32>();
    (width, height)
}

/// The size of the settings menu's panel the player chose, as `f32` bits.
static MENU_SIZE: AtomicU32 = AtomicU32::new(0x3f80_0000);

/// Sizes the settings menu's panel `to` times its usual size.
pub fn set_menu_size(to: f32) {
    MENU_SIZE.store(to.to_bits(), Ordering::Relaxed);
}

fn menu_size() -> f32 {
    f32::from_bits(MENU_SIZE.load(Ordering::Relaxed))
}

/// Where the middle's panel was last drawn: left, top, width and height as
/// shares of the output.
static MIDDLE_AT: Mutex<[f32; 4]> = Mutex::new([0.0, 0.0, 1.0, 1.0]);

/// The row and the column of the panel in the middle that is at `at`, a point
/// as shares of the output; none beside it or over a painted picture.
pub fn menu_cell(at: [f32; 2]) -> Option<(usize, u16)> {
    if !SLOTS[Place::Middle as usize].shown.load(Ordering::Acquire) {
        return None;
    }
    let rect = *MIDDLE_AT.lock().unwrap_or_else(|e| e.into_inner());
    let panel = SLOTS[Place::Middle as usize].panel.lock().unwrap_or_else(|e| e.into_inner());
    match panel.as_ref() {
        Some((_, Content::Panel(panel))) => cell(panel, rect, at),
        _ => None,
    }
}

/// `at`, a point as shares of the output, as shares of the painted picture in
/// the middle, which is narrower where the window stretches the output.
pub fn menu_share(at: [f32; 2]) -> [f32; 2] {
    let [left, top, wide, high] = *MIDDLE_AT.lock().unwrap_or_else(|e| e.into_inner());
    [(at[0] - left) / wide, (at[1] - top) / high]
}

pub fn menu_scrollbar_hit(at: [f32; 2], require_inside: bool) -> Option<f32> {
    if !SLOTS[Place::Middle as usize].shown.load(Ordering::Acquire) {
        return None;
    }
    let rect = *MIDDLE_AT.lock().unwrap_or_else(|e| e.into_inner());
    let panel = SLOTS[Place::Middle as usize].panel.lock().unwrap_or_else(|e| e.into_inner());
    match panel.as_ref() {
        Some((_, Content::Panel(panel))) => scrollbar_fraction(panel, rect, at, require_inside),
        _ => None,
    }
}

fn scrollbar_bounds(panel: &Panel, look: &Look) -> Option<(u32, u32, u32, u32)> {
    let bar = panel.scrollbar?;
    if bar.total <= bar.visible || bar.row_count == 0 || bar.first_row + bar.row_count > panel.rows.len() {
        return None;
    }
    let mut y = top(panel, look);
    for row in &panel.rows[..bar.first_row] {
        y += row_height(&row.band, look);
    }
    let track_y0 = y;
    for row in &panel.rows[bar.first_row..bar.first_row + bar.row_count] {
        y += row_height(&row.band, look);
    }
    let track_y1 = y;
    let track_h = track_y1.saturating_sub(track_y0);
    if track_h == 0 {
        return None;
    }
    let thumb_h = ((u64::from(track_h) * bar.visible as u64) / bar.total as u64)
        .max(u64::from(look.row))
        .min(u64::from(track_h)) as u32;
    let max_offset = bar.total - bar.visible;
    let offset = bar.offset.min(max_offset);
    let travel = track_h.saturating_sub(thumb_h);
    let thumb_y0 = track_y0 + ((u64::from(travel) * offset as u64) / max_offset as u64) as u32;
    let thumb_y1 = (thumb_y0 + thumb_h).min(track_y1);
    Some((track_y0, track_y1, thumb_y0, thumb_y1))
}

fn scrollbar_fraction(
    panel: &Panel,
    [left, top_edge, wide, high]: [f32; 4],
    at: [f32; 2],
    require_inside: bool,
) -> Option<f32> {
    if wide <= 0.0 || high <= 0.0 {
        return None;
    }
    let look = Look::menu(1.0);
    let (track_y0, track_y1, thumb_y0, thumb_y1) = scrollbar_bounds(panel, &look)?;
    let (w, h) = size(panel, &look);
    let x = (at[0] - left) / wide * w as f32;
    let y = (at[1] - top_edge) / high * h as f32;
    let (y0, y1) = (track_y0 as f32, track_y1 as f32);
    if require_inside && (x < (w.saturating_sub(look.margin + CELL_W)) as f32 || x > w as f32 || y < y0 || y > y1) {
        return None;
    }
    let thumb_h = (thumb_y1.saturating_sub(thumb_y0)) as f32;
    let span = (y1 - y0 - thumb_h).max(1.0);
    Some(((y - y0 - thumb_h * 0.5) / span).clamp(0.0, 1.0))
}

fn cell(panel: &Panel, [left, top_edge, wide, high]: [f32; 4], at: [f32; 2]) -> Option<(usize, u16)> {
    let look = Look::menu(1.0);
    let (w, h) = size(panel, &look);
    if wide <= 0.0 || high <= 0.0 {
        return None;
    }
    let x = (at[0] - left) / wide * w as f32 - look.margin as f32;
    let y = (at[1] - top_edge) / high * h as f32 - top(panel, &look) as f32;
    if x < 0.0 || y < 0.0 {
        return None;
    }
    let column = (x / CELL_W as f32) as u32;
    let mut below = 0.0;
    let row = panel.rows.iter().position(|row| {
        below += row_height(&row.band, &look) as f32;
        y < below
    })?;
    (column < u32::from(panel.columns)).then_some((row, column as u16))
}

/// The scale of the menu's panel, in eighths: one for each 1080 rows of the
/// output or `dpi` (1 at 96 DPI), whichever is larger, times `chosen`, and
/// less where the panel would not fit. `None` if it does not fit at a half.
fn scale(panel: &Panel, width: u32, height: u32, dpi: f32, chosen: f32) -> Option<f32> {
    let (w, h) = size(panel, &Look::menu(1.0));
    let wanted = ((height / 1080).max(1) as f32).max(dpi) * chosen;
    let fits = (width as f32 / w as f32).min(height as f32 / h as f32);
    let s = ((wanted * 8.0).round() / 8.0).min((fits * 8.0).floor() / 8.0);
    (s >= 0.5).then_some(s)
}

/// A panel drawn: `width` x `height` pixels, RGB, rows top to bottom.
pub(crate) struct Picture {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) pixels: Vec<[u8; 3]>,
    /// A painted picture's own pixels with their alpha: blended over the
    /// frame where the pass for it can be made (`blend`).
    pub(crate) rgba: Option<Vec<[u8; 4]>>,
}

/// Draws `panel` as `look` has it. An edge is its place before scaling
/// times the look's scale, rounded to a pixel. A glyph's pixels are laid
/// over the picture by how much of each of the picture's they cover, so
/// text keeps its shape at a scale that is not whole; at a whole scale
/// every pixel is covered wholly or not at all.
fn raster(panel: &Panel, look: Look) -> Picture {
    let (w, h) = size(panel, &look);
    let px = |v: u32| look.px(v);
    let (width, height) = (px(w).max(1), px(h).max(1));
    let one = px(1).max(1);
    let mut pixels = vec![BACKGROUND; (width * height) as usize];
    let mut fill = |x0: u32, y0: u32, x1: u32, y1: u32, colour: [u8; 3]| {
        let (x0, x1) = (x0.min(width), x1.min(width));
        for y in y0..y1.min(height) {
            let row = (y * width) as usize;
            if x0 < x1 {
                pixels[row + x0 as usize..row + x1 as usize].fill(colour);
            }
        }
    };
    if look.border {
        fill(0, 0, width, one, BORDER);
        fill(0, height - one, width, height, BORDER);
        fill(0, 0, one, height, BORDER);
        fill(width - one, 0, width, height, BORDER);
    }
    let mut y = top(panel, &look);
    // Text, drawn once the bands are down: column, top before scaling, the
    // glyphs' size (1, or 2 for a head row's first span), text, colour.
    let mut texts: Vec<(u32, u32, u32, &str, [u8; 3])> = Vec::new();
    let mut pad_glyphs: Vec<(u32, u32, u32, PadGlyph)> = Vec::new();
    let scrollbar = scrollbar_bounds(panel, &look);
    let inner = (
        px(look.margin / 2),
        if scrollbar.is_some() { width - px(look.margin) } else { width - px(look.margin / 2) },
    );
    for row in &panel.rows {
        let rh = row_height(&row.band, &look);
        let (y0, y1) = (px(y), px(y + rh));
        match &row.band {
            Band::Title => fill(one, y0, width - one, y1, TITLE_BAND),
            Band::Selected => fill(inner.0, y0, inner.1, y1, SELECTED_BAND),
            Band::SplitSelected { left, right, split } => {
                let div_x = px(look.margin + u32::from(*split) * CELL_W + CELL_W / 2).clamp(inner.0, inner.1);
                let div_w = px(2).max(one);
                let gap = px(6).max(one * 2);
                if *left && div_x > inner.0 + gap {
                    fill(inner.0, y0, div_x - gap, y1, SELECTED_BAND);
                }
                if *right && div_x + div_w + gap < inner.1 {
                    fill(div_x + div_w + gap, y0, inner.1, y1, SELECTED_BAND);
                }
                fill(div_x, y0, (div_x + div_w).min(inner.1), y1, BORDER);
            }
            Band::Search { active } => {
                let bx0 = inner.0;
                let bx1 = inner.1;
                let by0 = y0 + one;
                let by1 = y1.saturating_sub(one).max(by0 + one);
                let edge = if *active { tone(Tone::Value) } else { BORDER };
                fill(bx0, by0, bx1, by1, SEARCH_BG);
                fill(bx0, by0, bx1, by0 + one, edge);
                fill(bx0, by1 - one, bx1, by1, edge);
                fill(bx0, by0, bx0 + one, by1, edge);
                fill(bx1 - one, by0, bx1, by1, edge);
            }
            Band::Section => fill(inner.0, y0, inner.1, y1, SECTION_BAND),
            Band::Warning => fill(inner.0, y0, inner.1, y1, WARNING_BAND),
            Band::Rule => {
                let line = px(y + rh / 2);
                fill(px(look.margin), line, width - px(look.margin), line + one, RULE);
            }
            Band::Bars(bars) => {
                // A baseline, and the bars standing on it in slots of three
                // (two of bar, one of gap) before scaling.
                let (left, right) = (look.margin, w - look.margin);
                let base = y + rh - 1;
                fill(px(left), px(base), px(right), y1, RULE);
                let shown = bars.len().min(((right - left) / 3) as usize);
                let mut x = right - shown as u32 * 3;
                for &(tall, tone_of) in &bars[bars.len() - shown..] {
                    let bar = (u32::from(tall) * (rh - 2) / 255).max(u32::from(tall > 0));
                    fill(px(x), px(base - bar), px(x + 2), px(base), tone(tone_of));
                    x += 3;
                }
                y += rh;
                continue;
            }
            Band::Meter { parts, mark, thick } => {
                let (left, right) = (px(look.margin), px(w - look.margin));
                let (top, bottom) = (px(y + 1), px(y + 1 + u32::from(*thick)));
                let bottom = bottom.max(top + 1);
                fill(left, top, right, bottom, RULE);
                let along = |at: u64| left + (at * u64::from(right - left) / u64::from(u16::MAX)) as u32;
                let mut at = 0u64;
                for &(len, colour) in parts {
                    let next = (at + u64::from(len)).min(u64::from(u16::MAX));
                    fill(along(at), top, along(next), bottom, colour);
                    at = next;
                }
                if let Some(mark) = mark {
                    let x = along(u64::from(*mark)).min(right - one);
                    fill(x, y0, x + one, y1, MARK);
                }
                y += rh;
                continue;
            }
            Band::Plain | Band::Head => {}
        }
        // Glyphs sit in the middle of their row. In a head row the first
        // span's are twice the size and the others stand on its baseline (a
        // glyph's is 14 of its 18 rows down).
        let head = row.band == Band::Head;
        let first = y + rh.saturating_sub(GLYPH_H * if head { 2 } else { 1 }) / 2;
        for (n, span) in row.spans.iter().enumerate() {
            if let Tone::Glyph(kind) = span.tone {
                pad_glyphs.push((u32::from(span.column), y0, y1, kind));
                continue;
            }
            let (big, at) = match (head, n) {
                (true, 0) => (2, first),
                (true, _) => (1, first + 14),
                (false, _) => (1, first),
            };
            texts.push((u32::from(span.column), at, big, span.text.as_str(), tone(span.tone)));
        }
        y += rh;
    }
    if let Some((track_y0, track_y1, thumb_y0, thumb_y1)) = scrollbar {
        let bx0 = px(w.saturating_sub(look.margin) + 5);
        let bx1 = px(w.saturating_sub(look.margin) + 13).max(bx0 + one);
        fill(bx0, px(track_y0), bx1, px(track_y1), RULE);
        fill(bx0, px(thumb_y0), bx1, px(thumb_y1), tone(Tone::Value));
    }
    let is_zh_tw = larp_core::i18n::language() == "zh-TW";
    for (column, top, big, text, colour) in texts {
        let mut col = column;
        for c in text.chars() {
            let cw = larp_core::i18n::char_width(c) as u32 * big;
            if col + cw > u32::from(panel.columns) {
                break;
            }
            if c == ' ' {
                col += cw;
                continue;
            }
            if c.is_ascii() {
                let glyph = font::glyph(c);
                let left = look.margin + col * CELL_W + big;
                // The picture's pixels for one of the glyph's.
                let k = look.scale * big as f32;
                let (x0, y0) = (px(left), px(top));
                let x1 = px(left + glyph[0].len() as u32 * big).min(width);
                let y1 = px(top + GLYPH_H * big).min(height);
                for y in y0..y1 {
                    let (v0, v1) = ((y - y0) as f32 / k, (y + 1 - y0) as f32 / k);
                    for x in x0..x1 {
                        let (u0, u1) = ((x - x0) as f32 / k, (x + 1 - x0) as f32 / k);
                        let mut cover = 0.0f32;
                        for gy in (v0 as usize)..glyph.len().min(v1.ceil() as usize) {
                            let tall = v1.min(gy as f32 + 1.0) - v0.max(gy as f32);
                            for gx in (u0 as usize)..glyph[gy].len().min(u1.ceil() as usize) {
                                if glyph[gy][gx] {
                                    cover += tall * (u1.min(gx as f32 + 1.0) - u0.max(gx as f32));
                                }
                            }
                        }
                        let cover = (cover / ((u1 - u0) * (v1 - v0))).clamp(0.0, 1.0);
                        if cover > 0.0 {
                            let at = (y * width + x) as usize;
                            let under = pixels[at];
                            pixels[at] = std::array::from_fn(|n| {
                                (f32::from(under[n]) + (f32::from(colour[n]) - f32::from(under[n])) * cover).round() as u8
                            });
                        }
                    }
                }
            } else {
                let left = look.margin + col * CELL_W;
                let (x0, y0) = (px(left), px(top));
                let cell_w_px = px(cw * CELL_W).max(1);
                let cell_h_px = px(GLYPH_H * big).max(1);
                if let Some(mask) = font::rasterize_unicode(c, cell_w_px, cell_h_px, is_zh_tw) {
                    let x1 = (x0 + cell_w_px).min(width);
                    let y1 = (y0 + cell_h_px).min(height);
                    for y in y0..y1 {
                        let my = (y - y0) as usize;
                        for x in x0..x1 {
                            let mx = (x - x0) as usize;
                            let alpha = mask[my * cell_w_px as usize + mx];
                            if alpha > 0 {
                                let cover = f32::from(alpha) / 255.0;
                                let at = (y * width + x) as usize;
                                let under = pixels[at];
                                pixels[at] = std::array::from_fn(|n| {
                                    (f32::from(under[n]) + (f32::from(colour[n]) - f32::from(under[n])) * cover).round()
                                        as u8
                                });
                            }
                        }
                    }
                }
            }
            col += cw;
        }
    }
    for (col, y0, y1, kind) in pad_glyphs {
        let gx0 = px(look.margin + col * CELL_W);
        let gw = px(3 * CELL_W).max(4);
        let gh = y1.saturating_sub(y0).saturating_sub(one * 2).max(4);
        let gy0 = y0 + (y1.saturating_sub(y0).saturating_sub(gh)) / 2;
        draw_pad_glyph(kind, gw, gh, |dx, dy, rgb, cover| {
            let x = gx0 + dx;
            let y = gy0 + dy;
            if x < width && y < height {
                let at = (y * width + x) as usize;
                let under = pixels[at];
                pixels[at] = std::array::from_fn(|n| {
                    (f32::from(under[n]) + (f32::from(rgb[n]) - f32::from(under[n])) * cover).round() as u8
                });
            }
        });
    }
    Picture {
        width,
        height,
        pixels,
        rgba: None,
    }
}

/// How a back buffer's texel is laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Texel {
    Rgba8,
    Bgra8,
    Rgb10a2,
    /// Four half floats; the colours are made linear.
    Rgba16f,
}

impl Texel {
    pub(crate) fn bytes(self) -> usize {
        if self == Texel::Rgba16f { 8 } else { 4 }
    }
}

/// An f32 in [0, 1] as an IEEE half (normal values and zero only).
fn half(v: f32) -> u16 {
    if v <= 0.0 {
        return 0;
    }
    let bits = v.to_bits();
    let exp = ((bits >> 23) & 0xFF) as i32 - 127 + 15;
    if exp <= 0 {
        return 0;
    }
    ((exp as u16) << 10) | ((bits >> 13) & 0x3FF) as u16
}

/// Writes `picture` into `to`, rows `pitch` bytes apart, as `texel`s.
/// The colours are display values: stored as they are in the eight- and
/// ten-bit formats (which the title's frame fills with display values),
/// made linear for the float one.
///
/// # Safety
/// `to` must be writable for `pitch * picture.height` bytes, and `pitch`
/// at least `picture.width * texel.bytes()`.
pub(crate) unsafe fn encode(picture: &Picture, texel: Texel, to: *mut u8, pitch: usize) {
    let linear = |v: u8| {
        let c = f32::from(v) / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    for y in 0..picture.height as usize {
        let row = &picture.pixels[y * picture.width as usize..(y + 1) * picture.width as usize];
        // SAFETY: inside the caller's rows.
        let out = unsafe { to.add(y * pitch) };
        for (x, &[r, g, b]) in row.iter().enumerate() {
            // SAFETY: as above; `x` is below the width.
            unsafe {
                match texel {
                    Texel::Rgba8 => out
                        .add(4 * x)
                        .cast::<[u8; 4]>()
                        .write_unaligned([r, g, b, 255]),
                    Texel::Bgra8 => out
                        .add(4 * x)
                        .cast::<[u8; 4]>()
                        .write_unaligned([b, g, r, 255]),
                    Texel::Rgb10a2 => {
                        let ten = |v: u8| u32::from(v) * 1023 / 255;
                        let v = ten(r) | ten(g) << 10 | ten(b) << 20 | 3 << 30;
                        out.add(4 * x).cast::<u32>().write_unaligned(v);
                    }
                    Texel::Rgba16f => {
                        let v = [half(linear(r)), half(linear(g)), half(linear(b)), half(1.0)];
                        out.add(8 * x).cast::<[u16; 4]>().write_unaligned(v);
                    }
                }
            }
        }
    }
}

/// The panel to draw at `place`: its number, its picture and the look it
/// was drawn with (`look_of` gives it, or none if the panel does not fit),
/// unless it is the one numbered `drawn`. Drawn outside the place's lock,
/// which [`show`] takes.
fn picture(
    place: Place,
    drawn: u64,
    output: (u32, u32),
    squeeze_by: (f32, f32),
    draw: impl FnOnce(&Panel) -> Option<(Picture, u32)>,
) -> Option<(u64, Picture, u32, PaintedAlignment)> {
    let (number, panel) = {
        let panel = SLOTS[place as usize].panel.lock().unwrap_or_else(|e| e.into_inner());
        let (number, panel) = panel.as_ref()?;
        if *number == drawn {
            return None;
        }
        (*number, panel.clone())
    };
    match panel {
        Content::Panel(panel) => {
            let (picture, inset) = draw(&panel)?;
            Some((number, picture, inset, PaintedAlignment::Center))
        }
        Content::Painted(paint, alignment) => {
            let (width, height, pixels) = paint(output.0, output.1)?;
            if width == 0 || height == 0 || pixels.len() != (width * height) as usize {
                return None;
            }
            let rgb = pixels.iter().map(|&[r, g, b, _]| [r, g, b]).collect();
            let picture = Picture { width, height, pixels: rgb, rgba: Some(pixels) };
            Some((number, squeeze(picture, squeeze_by.0, squeeze_by.1), 0, alignment))
        }
    }
}

/// `picture` made `fx` as wide and `fy` as high, each pixel the mean of what it covers:
/// the window stretches the swap chain's buffer to another shape (a monitor wider than
/// 16:9), and the title's picture is drawn narrower to make up for it
/// (`planes::aspect_viewport`); so is a panel, or the window would stretch it.
fn squeeze(picture: Picture, fx: f32, fy: f32) -> Picture {
    let (w, h) = (picture.width as usize, picture.height as usize);
    let nw = ((w as f32 * fx).round() as usize).clamp(1, w.max(1));
    let nh = ((h as f32 * fy).round() as usize).clamp(1, h.max(1));
    if nw == w && nh == h {
        return picture;
    }
    // Each of `to` taking the mean of the `from` it covers, along one axis.
    fn weights(from: usize, to: usize) -> Vec<Vec<(usize, f32)>> {
        let step = from as f32 / to as f32;
        (0..to)
            .map(|i| {
                let (a, b) = (i as f32 * step, (i + 1) as f32 * step);
                (a.floor() as usize..(b.ceil() as usize).min(from))
                    .map(|j| (j, ((j + 1) as f32).min(b) - (j as f32).max(a)))
                    .filter(|&(_, wt)| wt > 0.0)
                    .map(|(j, wt)| (j, wt / step))
                    .collect()
            })
            .collect()
    }
    // The pixels of `N` channels, `w` x `h`, made `nw` x `nh`.
    fn resample<const N: usize>(from: &[[u8; N]], (w, h): (usize, usize), (nw, nh): (usize, usize)) -> Vec<[u8; N]> {
        let (wx, wy) = (weights(w, nw), weights(h, nh));
        let mut across = vec![[0f32; N]; nw * h];
        for y in 0..h {
            for (x, taps) in wx.iter().enumerate() {
                let mut sum = [0f32; N];
                for &(j, wt) in taps {
                    let p = from[y * w + j];
                    for n in 0..N {
                        sum[n] += f32::from(p[n]) * wt;
                    }
                }
                across[y * nw + x] = sum;
            }
        }
        let mut pixels = vec![[0u8; N]; nw * nh];
        for (y, taps) in wy.iter().enumerate() {
            for x in 0..nw {
                let mut sum = [0f32; N];
                for &(j, wt) in taps {
                    let p = across[j * nw + x];
                    for n in 0..N {
                        sum[n] += p[n] * wt;
                    }
                }
                pixels[y * nw + x] = sum.map(|v| v.round().clamp(0.0, 255.0) as u8);
            }
        }
        pixels
    }
    let rgba = picture.rgba.as_deref().map(|p| resample(p, (w, h), (nw, nh)));
    let pixels = match &rgba {
        Some(rgba) => rgba.iter().map(|&[r, g, b, _]| [r, g, b]).collect(),
        None => resample(&picture.pixels, (w, h), (nw, nh)),
    };
    Picture { width: nw as u32, height: nh as u32, pixels, rgba }
}

/// How much narrower (or lower) a panel is drawn on an output `width` x `height`, so that
/// the window's stretch gives it back its shape, in 4096ths: `(4096, 4096)` when the
/// window has the buffer's shape.
fn squeeze_of(width: u32, height: u32) -> (u32, u32) {
    match crate::planes::aspect_viewport([width, height]) {
        Some(vp) if width > 0 && height > 0 => (
            ((vp.Width / width as f32) * 4096.0).round().clamp(256.0, 4096.0) as u32,
            ((vp.Height / height as f32) * 4096.0).round().clamp(256.0, 4096.0) as u32,
        ),
        _ => (4096, 4096),
    }
}

pub(crate) use copy::record;

/// A painted picture blended over the back buffer by each pixel's alpha:
/// one triangle whose pixel shader reads the picture from an upload
/// buffer (see-through overlay pass).
mod blend {
    use std::sync::{Mutex, OnceLock};

    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::*;
    use windows::core::s;

    use crate::host::{Host, transition};

    const SOURCE: &str = r#"
#define RS "RootConstants(num32BitConstants=8, b0), SRV(t0)"
cbuffer Set : register(b0) { uint left; uint top; uint pitch; uint linear_light; uint wide; uint high; uint pq; float paper_white; };
ByteAddressBuffer picture : register(t0);
static const float PQ_M1 = 0.1593017578125, PQ_M2 = 78.84375;
static const float PQ_C1 = 0.8359375, PQ_C2 = 18.8515625, PQ_C3 = 18.6875;
static const float3x3 BT709_TO_BT2020 = {
    0.6274039, 0.3292830, 0.0433131,
    0.0690973, 0.9195404, 0.0113623,
    0.0163914, 0.0880133, 0.8955953,
};
[RootSignature(RS)]
float4 corner(uint i : SV_VertexID) : SV_Position {
    return float4(float(i & 1) * 4.0 - 1.0, float(i >> 1) * 4.0 - 1.0, 0.0, 1.0);
}
[RootSignature(RS)]
float4 shade(float4 at : SV_Position) : SV_Target {
    // Kept inside the picture: helper lanes past its edge must not read
    // outside the buffer (a root view has no bounds check).
    uint2 p = uint2(clamp(int2(at.xy) - int2(left, top), int2(0, 0), int2(wide, high) - 1));
    uint word = picture.Load(p.y * pitch + p.x * 4);
    float4 c = float4(word & 255, (word >> 8) & 255, (word >> 16) & 255, word >> 24) / 255.0;
    if (linear_light != 0) {
        float3 lo = c.rgb / 12.92;
        float3 hi = pow((c.rgb + 0.055) / 1.055, 2.4);
        c.rgb = lerp(hi, lo, step(c.rgb, 0.04045));
    }
    if (pq != 0) {
        c.rgb = mul(BT709_TO_BT2020, pow(c.rgb, 2.2)) * (paper_white / 10000.0);
        float3 q = pow(saturate(c.rgb), PQ_M1);
        c.rgb = pow((PQ_C1 + PQ_C2 * q) / (1 + PQ_C3 * q), PQ_M2);
    }
    return c;
}
"#;

    struct Pass {
        root: ID3D12RootSignature,
        vs: Vec<u8>,
        ps: Vec<u8>,
        made: Mutex<Vec<(i32, Option<ID3D12PipelineState>)>>,
    }
    // SAFETY: D3D12 objects are free-threaded.
    unsafe impl Send for Pass {}
    // SAFETY: as above.
    unsafe impl Sync for Pass {}

    fn pass(host: &Host) -> Option<&'static Pass> {
        static PASS: OnceLock<Option<Pass>> = OnceLock::new();
        PASS.get_or_init(|| {
            let made = || -> windows::core::Result<Pass> {
                let vs = crate::host::compile(SOURCE, s!("corner"), s!("vs_5_1"))?;
                let ps = crate::host::compile(SOURCE, s!("shade"), s!("ps_5_1"))?;
                // SAFETY: the root signature is inside the pixel shader.
                let root: ID3D12RootSignature = unsafe { host.device.CreateRootSignature(0, &ps[..])? };
                Ok(Pass { root, vs, ps, made: Mutex::default() })
            };
            made().inspect_err(|e| tracing::warn!(error = %e, "overlay: no blend pass, the menu is drawn solid")).ok()
        })
        .as_ref()
    }

    fn pipeline(host: &Host, pass: &Pass, format: DXGI_FORMAT) -> Option<ID3D12PipelineState> {
        let mut made = pass.made.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, p)) = made.iter().find(|m| m.0 == format.0) {
            return p.clone();
        }
        let code = |bytes: &[u8]| D3D12_SHADER_BYTECODE { pShaderBytecode: bytes.as_ptr().cast(), BytecodeLength: bytes.len() };
        let mut blend = D3D12_BLEND_DESC::default();
        blend.RenderTarget[0] = D3D12_RENDER_TARGET_BLEND_DESC {
            BlendEnable: true.into(),
            SrcBlend: D3D12_BLEND_SRC_ALPHA,
            DestBlend: D3D12_BLEND_INV_SRC_ALPHA,
            BlendOp: D3D12_BLEND_OP_ADD,
            SrcBlendAlpha: D3D12_BLEND_ZERO,
            DestBlendAlpha: D3D12_BLEND_ONE,
            BlendOpAlpha: D3D12_BLEND_OP_ADD,
            RenderTargetWriteMask: 0x7,
            ..Default::default()
        };
        let mut formats = [DXGI_FORMAT(0); 8];
        formats[0] = format;
        // SAFETY: the description points at live data and never releases its pointer.
        let p = unsafe {
            let desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&pass.root),
                VS: code(&pass.vs[..]),
                PS: code(&pass.ps[..]),
                BlendState: blend,
                SampleMask: u32::MAX,
                RasterizerState: D3D12_RASTERIZER_DESC {
                    FillMode: D3D12_FILL_MODE_SOLID,
                    CullMode: D3D12_CULL_MODE_NONE,
                    DepthClipEnable: true.into(),
                    ..Default::default()
                },
                PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
                NumRenderTargets: 1,
                RTVFormats: formats,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                ..Default::default()
            };
            host.device.CreateGraphicsPipelineState::<ID3D12PipelineState>(&desc)
        }
        .inspect_err(|e| tracing::warn!(error = %e, format = format.0, "overlay: no blend pipeline for this format"))
        .ok();
        made.push((format.0, p.clone()));
        p
    }

    fn takes(format: DXGI_FORMAT) -> bool {
        [DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R10G10B10A2_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT]
            .contains(&format)
    }

    /// Whether a picture can be blended over a back buffer of `format`.
    pub(super) fn ready(host: &Host, format: DXGI_FORMAT) -> bool {
        takes(format) && pass(host).is_some_and(|p| pipeline(host, p, format).is_some())
    }

    /// Records `picture` (RGBA rows `pitch` bytes apart, `size` pixels)
    /// blended over `back` (a copy destination, left so) at `at`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw(
        host: &Host,
        list: &ID3D12GraphicsCommandList,
        back: &ID3D12Resource,
        format: DXGI_FORMAT,
        (width, height): (u32, u32),
        picture: &ID3D12Resource,
        pitch: u32,
        at: (u32, u32),
        size: (u32, u32),
    ) -> bool {
        if !takes(format) || at.0 >= width || at.1 >= height {
            return false;
        }
        let Some(pass) = pass(host) else { return false };
        let Some(pipeline) = pipeline(host, pass, format) else { return false };
        let rtv = host.rtv(0, Some(back), None);
        let linear = u32::from(format == DXGI_FORMAT_R16G16B16A16_FLOAT);
        let pq = u32::from(format == DXGI_FORMAT_R10G10B10A2_UNORM && crate::hdr::hdr_active());
        let words = [at.0, at.1, pitch, linear, size.0.max(1), size.1.max(1), pq, crate::hdr::paper_white().to_bits()];
        let rect = RECT {
            left: at.0 as i32,
            top: at.1 as i32,
            right: (at.0 + size.0).min(width) as i32,
            bottom: (at.1 + size.1).min(height) as i32,
        };
        // SAFETY: an open list; live resources; the pass lives as long as the process.
        unsafe {
            list.ResourceBarrier(&[transition(back, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_RENDER_TARGET)]);
            list.SetGraphicsRootSignature(&pass.root);
            list.SetPipelineState(&pipeline);
            list.SetGraphicsRoot32BitConstants(0, words.len() as u32, words.as_ptr().cast(), 0);
            list.SetGraphicsRootShaderResourceView(1, picture.GetGPUVirtualAddress());
            list.OMSetRenderTargets(1, Some(&rtv), false, None);
            list.RSSetViewports(&[D3D12_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: width as f32,
                Height: height as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            }]);
            list.RSSetScissorRects(&[rect]);
            list.IASetPrimitiveTopology(windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY(4));
            list.DrawInstanced(3, 1, 0, 0);
            list.ResourceBarrier(&[transition(back, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_COPY_DEST)]);
        }
        true
    }
}

/// The copy of the drawn panel into the back buffer (D3D12).
mod copy {
    use std::sync::Mutex;

    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::*;

    use super::{Look, PLACES, PaintedAlignment, Panel, Place, SLOTS, Texel, encode, picture, raster, scale, size, squeeze, squeeze_of};

    /// A place's drawn panel: an upload buffer laid out as a texture of the
    /// back buffer's format, for one output, and the number of the panel in
    /// it. A changed panel is drawn into a new buffer; the one before lives
    /// on with the lists that copy from it.
    struct Drawn {
        output: (u32, u32, i32, (u32, u32)),
        buffer: Option<(ID3D12Resource, D3D12_PLACED_SUBRESOURCE_FOOTPRINT)>,
        number: u64,
        /// How far the picture stands in from the output's edges (the
        /// corner's panel).
        inset: u32,
        /// The buffer holds RGBA blended over the frame, not a texture copied.
        blend: bool,
        alignment: PaintedAlignment,
    }

    /// Between the corner's panel and the output's edges, before scaling.
    const CORNER_INSET: u32 = 16;

    /// The scale the corner's panel is drawn at: the monitor's scale for
    /// text (its DPI over 96) times how much the picture is stretched into
    /// the window, so that the panel is as large on the screen as the
    /// system's setting asks of text. At 96 DPI it is 3/4: the font's lines
    /// are 18 pixels, a little above the system's own text. In eighths, so
    /// that the panel's edges fall the same from one drawing to the next.
    fn corner_scale(back_height: u32) -> f32 {
        const AT_96_DPI: f32 = 0.75;
        ((dpi_scale(back_height) * AT_96_DPI * 8.0).round() / 8.0).clamp(0.5, 4.0)
    }

    /// The monitor's DPI over 96, in pixels of the back buffer.
    fn dpi_scale(back_height: u32) -> f32 {
        let (dpi, client_height) = crate::host::shown_dpi().unwrap_or((96, back_height));
        let stretch = if client_height > 0 { back_height as f32 / client_height as f32 } else { 1.0 };
        dpi as f32 / 96.0 * stretch
    }

    static DRAWN: [Mutex<Option<Drawn>>; 4] = [const { Mutex::new(None) }; 4];

    fn texel(format: DXGI_FORMAT) -> Option<Texel> {
        Some(match format {
            DXGI_FORMAT_R8G8B8A8_UNORM => Texel::Rgba8,
            DXGI_FORMAT_B8G8R8A8_UNORM => Texel::Bgra8,
            DXGI_FORMAT_R10G10B10A2_UNORM => Texel::Rgb10a2,
            DXGI_FORMAT_R16G16B16A16_FLOAT => Texel::Rgba16f,
            _ => return None,
        })
    }

    /// Records into `list` the copies of the panels shown into `back` (in
    /// the copy-destination state, `width` x `height` of `format`), drawing
    /// a panel first if it changed. Returns the buffers copied from, which
    /// the caller keeps until the list has run; `None` if nothing was
    /// recorded.
    pub(crate) fn record(
        host: &crate::host::Host,
        list: &ID3D12GraphicsCommandList,
        back: &ID3D12Resource,
        format: DXGI_FORMAT,
        width: u32,
        height: u32,
    ) -> Option<Vec<ID3D12Resource>> {
        let texel = texel(format)?;
        let mut buffers: Vec<ID3D12Resource> = PLACES
            .iter()
            .filter(|&&place| SLOTS[place as usize].shown.load(std::sync::atomic::Ordering::Acquire))
            .filter_map(|&place| record_one(host, list, back, format, texel, width, height, place))
            .collect();
        if super::NATIVE_SHOWN.load(std::sync::atomic::Ordering::Acquire) {
            let perf_snap = super::NATIVE_PERF
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let menu_snap = super::NATIVE_MENU
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if perf_snap.is_some() || menu_snap.is_some() {
                let mut r_guard = super::gpu::renderer().lock().unwrap_or_else(|e| e.into_inner());
                let renderer = r_guard.get_or_insert_with(super::gpu::UiGpuRenderer::new);
                let dpi = dpi_scale(height);
                let super::gpu::UiGpuRenderer { atlas, cmds, .. } = renderer;
                cmds.clear();
                let mut trunc = String::new();
                let mut draw = super::gpu::UiDraw {
                    atlas,
                    cmds,
                    trunc_scratch: &mut trunc,
                    alpha_mul: 1.0,
                    clip: [0.0; 4],
                };
                let mut blur_rect: Option<[f32; 4]> = None;
                let merge_rect = |cur: Option<[f32; 4]>, add: Option<[f32; 4]>| -> Option<[f32; 4]> {
                    match (cur, add) {
                        (None, x) | (x, None) => x,
                        (Some(a), Some(b)) => Some([
                            a[0].min(b[0]),
                            a[1].min(b[1]),
                            a[2].max(b[2]),
                            a[3].max(b[3]),
                        ]),
                    }
                };
                if let Some(ref perf) = perf_snap {
                    draw.alpha_mul = 1.0;
                    let r = super::layout::build_perf_scene(perf, width, height, dpi, &mut draw);
                    blur_rect = merge_rect(blur_rect, r);
                }
                if let Some(ref menu) = menu_snap {
                    draw.alpha_mul = if menu.peek { 0.15 } else { 1.0 };
                    let (r, hits) =
                        super::layout::build_menu_scene(menu, width, height, dpi, &mut draw);
                    blur_rect = merge_rect(blur_rect, r);
                    *super::NATIVE_HITS.lock().unwrap_or_else(|e| e.into_inner()) = hits;
                }
                if let Some(held) = renderer.render(
                    host,
                    list,
                    back,
                    format,
                    (width, height),
                    blur_rect,
                    1.0,
                    &mut buffers,
                ) {
                    buffers.extend(held);
                }
            }
        } else if let Ok(mut guard) = super::gpu::renderer().try_lock()
            && let Some(renderer) = guard.as_mut()
        {
            renderer.drop_blur(&mut buffers);
        }
        (!buffers.is_empty()).then_some(buffers)
    }

    /// [`record`] for the panel at `place`.
    #[allow(clippy::too_many_arguments)]
    fn record_one(
        host: &crate::host::Host,
        list: &ID3D12GraphicsCommandList,
        back: &ID3D12Resource,
        format: DXGI_FORMAT,
        texel: Texel,
        width: u32,
        height: u32,
        place: Place,
    ) -> Option<ID3D12Resource> {
        let mut drawn = DRAWN[place as usize].lock().unwrap_or_else(|e| e.into_inner());
        let sq = squeeze_of(width, height);
        let output = (width, height, format.0, sq);
        if drawn.as_ref().is_some_and(|d| d.output != output) {
            *drawn = None;
        }
        let d = drawn.get_or_insert_with(|| Drawn {
            output, buffer: None, number: 0, inset: 0, blend: false, alignment: PaintedAlignment::Center,
        });
        let (fx, fy) = (sq.0 as f32 / 4096.0, sq.1 as f32 / 4096.0);
        let can_blend = super::blend::ready(host, format);
        if place == Place::Wheel && !can_blend {
            return None;
        }
        let draw = |panel: &Panel| {
            let (picture, inset) = match place {
                Place::Middle | Place::Wheel => {
                    let s = scale(panel, width, height, dpi_scale(height), super::menu_size())?;
                    (raster(panel, Look::menu(s)), 0)
                }
                Place::Corner | Place::Top => {
                    let look = Look::corner(corner_scale(height));
                    let (w, h) = size(panel, &look);
                    (look.px(w + 2 * CORNER_INSET) <= width && look.px(h + 2 * CORNER_INSET) <= height).then_some(())?;
                    (raster(panel, look), look.px(CORNER_INSET))
                }
            };
            Some((squeeze(picture, fx, fy), inset))
        };
        if let Some((number, picture, inset, alignment)) = picture(place, d.number, (width, height), (fx, fy), draw) {
            d.alignment = alignment;
            if let Some(rgba) = picture.rgba.as_ref().filter(|_| super::blend::ready(host, format)) {
                let pitch = u64::from(picture.width) * 4;
                let (resource, data) = host.upload_buffer(crate::hostmem::Pool::Upload, pitch * u64::from(picture.height))?;
                // SAFETY: the new buffer, mapped, holds the picture's rows; nothing reads it yet.
                unsafe { std::ptr::copy_nonoverlapping(rgba.as_ptr().cast::<u8>(), data, rgba.len() * 4) };
                let footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                    Offset: 0,
                    Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                        Width: picture.width,
                        Height: picture.height,
                        Depth: 1,
                        RowPitch: pitch as u32,
                    },
                };
                d.buffer = Some((resource, footprint));
                d.number = number;
                d.inset = 0;
                d.blend = true;
                return blended(host, list, back, format, width, height, place, d);
            }
            d.blend = false;
            let pitch = (picture.width as u64 * texel.bytes() as u64)
                .next_multiple_of(u64::from(D3D12_TEXTURE_DATA_PITCH_ALIGNMENT));
            let (resource, data) = host.upload_buffer(crate::hostmem::Pool::Upload, pitch * u64::from(picture.height))?;
            let footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                Offset: 0,
                Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                    Format: format,
                    Width: picture.width,
                    Height: picture.height,
                    Depth: 1,
                    RowPitch: pitch as u32,
                },
            };
            // SAFETY: the new buffer, mapped, is `pitch` bytes a row for the
            // picture's rows, and nothing reads it yet.
            unsafe { encode(&picture, texel, data, pitch as usize) };
            d.buffer = Some((resource, footprint));
            d.number = number;
            d.inset = inset;
        }
        if d.blend {
            return blended(host, list, back, format, width, height, place, d);
        }
        let (buffer, footprint) = d.buffer.as_ref()?;
        let f = footprint.Footprint;
        let inset = d.inset;
        if f.Width + inset > width || f.Height + inset > height {
            return None;
        }
        let (x, y) = match place {
            Place::Middle => (d.alignment.x(width - f.Width), (height - f.Height) / 2),
            Place::Wheel => ((width - f.Width) / 2, (height - f.Height) / 2),
            Place::Corner => (inset, inset),
            Place::Top => ((width - f.Width) / 2, inset),
        };
        note_place(place, ((x, y), f.Width, f.Height), (width, height));
        let from = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: a borrowed pointer the location never releases.
            pResource: unsafe { std::mem::transmute_copy(buffer) },
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: *footprint },
        };
        let to = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: as above.
            pResource: unsafe { std::mem::transmute_copy(back) },
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
        };
        // SAFETY: an open list; the back buffer is a copy destination and
        // holds the footprint at (x, y); the caller keeps the buffer until
        // the list has run.
        unsafe { list.CopyTextureRegion(&to, x, y, 0, &from, None) };
        Some(buffer.clone())
    }

    /// Keeps where the middle's picture is, for [`super::menu_cell`].
    fn note_place(place: Place, ((x, y), w, h): ((u32, u32), u32, u32), (width, height): (u32, u32)) {
        if place == Place::Middle {
            let share = |v: u32, of: u32| v as f32 / of.max(1) as f32;
            *super::MIDDLE_AT.lock().unwrap_or_else(|e| e.into_inner()) =
                [share(x, width), share(y, height), share(w, width), share(h, height)];
        }
    }

    /// The painted picture in `d`, blended over the output at `place`.
    #[allow(clippy::too_many_arguments)]
    fn blended(
        host: &crate::host::Host,
        list: &ID3D12GraphicsCommandList,
        back: &ID3D12Resource,
        format: DXGI_FORMAT,
        width: u32,
        height: u32,
        place: Place,
        d: &Drawn,
    ) -> Option<ID3D12Resource> {
        let (buffer, footprint) = d.buffer.as_ref()?;
        let f = footprint.Footprint;
        if f.Width > width || f.Height > height {
            return None;
        }
        let at = (d.alignment.x(width - f.Width), (height - f.Height) / 2);
        note_place(place, (at, f.Width, f.Height), (width, height));
        super::blend::draw(host, list, back, format, (width, height), buffer, f.RowPitch, at, (f.Width, f.Height))
            .then(|| buffer.clone())
    }
}

#[cfg(test)]
mod menu_scale_tests {
    use super::*;

    #[test]
    fn the_menu_goes_by_the_dpi_and_the_chosen_size_and_fits() {
        let panel = Panel { columns: 80, rows: Vec::new(), scrollbar: None };
        let at = |height: u32, dpi, chosen| scale(&panel, height * 16 / 9, height, dpi, chosen);
        assert_eq!([at(1440, 1.0, 1.0), at(2160, 1.0, 1.0), at(1440, 1.25, 1.0)], [Some(1.0), Some(2.0), Some(1.25)]);
        assert_eq!(at(1440, 1.0, 1.25), Some(1.25));
        let (w, _) = size(&panel, &Look::menu(1.0));
        assert_eq!(scale(&panel, w, 1440, 1.5, 1.0), Some(1.0));
        assert_eq!(scale(&panel, w / 3, 1440, 1.5, 1.0), None);
    }

    #[test]
    fn a_point_is_in_the_row_and_column_drawn_there() {
        let rows = [Band::Title, Band::Plain, Band::Selected].map(|band| Row { band, spans: Vec::new() });
        let panel = Panel { columns: 40, rows: rows.into(), scrollbar: None };
        let look = Look::menu(1.0);
        let (w, h) = size(&panel, &look);
        // Drawn twice as large, in an output four times as large.
        let rect = [0.25, 0.25, 0.5, 0.5];
        let at = |x: u32, y: u32| {
            let share = |v: u32, of: u32| 0.25 + 0.5 * (v as f32 + 0.5) / of as f32;
            cell(&panel, rect, [share(x, w), share(y, h)])
        };
        let first = look.margin;
        assert_eq!(at(first, 1), Some((0, 0)));
        assert_eq!(at(first + 3 * CELL_W, 1 + TITLE_H), Some((1, 3)));
        assert_eq!(at(first + 39 * CELL_W, 1 + TITLE_H + look.row), Some((2, 39)));
        assert_eq!((at(first + 40 * CELL_W, 1), at(first, h - 1)), (None, None));
        assert_eq!(cell(&panel, rect, [0.1, 0.5]), None);
    }

    #[test]
    fn scrollbar_hit_and_raster_track_bounds() {
        let mut rows = vec![Row { band: Band::Title, spans: Vec::new() }];
        rows.extend((0..14).map(|_| Row { band: Band::Plain, spans: Vec::new() }));
        let panel = Panel {
            columns: 100,
            rows,
            scrollbar: Some(Scrollbar { first_row: 1, row_count: 14, offset: 7, visible: 14, total: 28 }),
        };
        let look = Look::menu(1.0);
        let (w, h) = size(&panel, &look);
        let rect = [0.0, 0.0, 1.0, 1.0];
        let bar_x = (w - look.margin + 8) as f32 / w as f32;
        let top_y = (1 + TITLE_H + 1) as f32 / h as f32;
        let bot_y = (1 + TITLE_H + 14 * ROW_H - 1) as f32 / h as f32;
        assert_eq!(scrollbar_fraction(&panel, rect, [bar_x, top_y], true), Some(0.0));
        assert_eq!(scrollbar_fraction(&panel, rect, [bar_x, bot_y], true), Some(1.0));
        assert_eq!(scrollbar_fraction(&panel, rect, [0.1, top_y], true), None);
        assert_eq!(scrollbar_fraction(&panel, rect, [0.1, 0.0], false), Some(0.0));
        assert_eq!(scrollbar_fraction(&panel, rect, [0.1, 1.0], false), Some(1.0));
        let pic = raster(&panel, look);
        assert!(pic.pixels.contains(&tone(Tone::Value)));
    }

    #[test]
    fn every_pad_glyph_rasterizes_cleanly() {
        for kind in PadGlyph::ALL {
            let mut count = 0usize;
            draw_pad_glyph(kind, 30, 20, |x, y, _, a| {
                assert!(x < 30 && y < 20);
                if a > 0.2 {
                    count += 1;
                }
            });
            assert!(count >= 20, "{kind:?} drew too few pixels ({count})");
        }
    }
}
