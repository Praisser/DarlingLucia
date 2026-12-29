//! The settings menu over the game: toggled with F1 or F10, driven by a pad's
//! d-pad or left stick, A and B and the shoulders, or by the keyboard's
//! arrows, Enter, Escape, Tab and the page keys (`crate::modules::gameinput`
//! gives the buttons held at each of its polls). While it is open, and
//! until everything is let go after it closes, the title is given no pad
//! or keyboard input. Drawn by `larp_gpu::overlay`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use larp_game::settings::{Page, Target, When};
use larp_gpu::overlay::{self, Band, Panel, Row, Span, Tone};

use crate::modules::gameinput::mouse;

use super::pointer::{self, Area, Click, Hit};
use super::{Pick, QUEUED, State, file, save, state};

/// The menu's actions, as bits of what is held.
pub const UP: u32 = 1;
pub const DOWN: u32 = 2;
pub const LEFT: u32 = 4;
pub const RIGHT: u32 = 8;
pub const CONFIRM: u32 = 0x10;
pub const BACK: u32 = 0x20;
pub const PREV_PAGE: u32 = 0x40;
pub const NEXT_PAGE: u32 = 0x80;
pub const TOGGLE: u32 = 0x100;
/// Not the menu's: switches the `first_person` option, menu open or not.
pub const FIRST_PERSON: u32 = 0x200;
/// The row picked back to its default (X on a pad, Space).
pub const RESET: u32 = 0x400;
/// Every option of the tab back to its default, asked first (Y on a pad, F).
pub const RESET_ALL: u32 = 0x800;
/// The section above or below (Page Up, Page Down).
pub const PREV_SECTION: u32 = 0x1000;
pub const NEXT_SECTION: u32 = 0x2000;

/// On a row of keys: no key at all (Delete), or all but the last (Backspace).
pub const CLEAR_KEYS: u32 = 0x4000;
pub const REMOVE_KEY: u32 = 0x8000;
/// Opens/focuses Search or clears active search filter (Controller `Y`).
pub const SEARCH: u32 = 0x1_0000;
/// Fast page-scroll up/down (Controller `Right Stick` / `RT`).
pub const FAST_UP: u32 = 0x2_0000;
pub const FAST_DOWN: u32 = 0x4_0000;

/// Whether the last press came from a pad (the new look shows its buttons).
pub fn from_pad(pad: bool) {
    if let Some(s) = state().as_mut() {
        s.menu.look.pad = pad;
    }
}

const DIRECTIONS: u32 = UP | DOWN | LEFT | RIGHT | FAST_UP | FAST_DOWN;
/// A direction held repeats after this, then this often.
const REPEAT_AFTER: Duration = Duration::from_millis(320);
const REPEAT_EVERY: Duration = Duration::from_millis(65);

static PREVIEW_PEEK: AtomicBool = AtomicBool::new(false);

pub fn set_preview_peek(on: bool) {
    if PREVIEW_PEEK.swap(on, Ordering::AcqRel) != on
        && let Some(s) = state().as_ref()
        && s.menu.open
    {
        show(s);
    }
}

pub(super) fn preview_peek() -> bool {
    PREVIEW_PEEK.load(Ordering::Acquire)
}
/// Upper bound on post-close / post-rebind input swallowing: long enough for
/// a slow controller close chord (e.g. holding View+Menu for ~1 s so View does
/// not leak into the title and open the map), yet short enough that a genuinely
/// stuck key or button cannot permanently lock out input devices (#1254).
pub(crate) const SWALLOW_MAX: Duration = Duration::from_secs(2);

/// Tracks every digital input held when closing the F1/F10 menu (or finishing
/// a key rebind) so held keys/buttons are swallowed until released or
/// [`SWALLOW_MAX`] elapses. Analog stick/trigger drift or unrelated inputs
/// pressed after close cannot hold input blocked (#1254).
#[derive(Clone, Debug)]
pub(crate) struct Swallow {
    actions: u32,
    pad_buttons: u32,
    vks: Vec<u8>,
    deadline: Instant,
}

impl Swallow {
    pub(crate) fn start(actions: u32, pad_buttons: u32, raw_vks: &[u8], now: Instant) -> Self {
        Self {
            actions,
            pad_buttons,
            vks: raw_vks.to_vec(),
            deadline: now + SWALLOW_MAX,
        }
    }

    fn any_held(&self, held: u32, pad_buttons: u32, raw_vks: &[u8]) -> bool {
        (held & self.actions) != 0
            || (pad_buttons & self.pad_buttons) != 0
            || self.vks.iter().any(|vk| raw_vks.contains(vk))
    }

    pub(crate) fn active(&self, held: u32, pad_buttons: u32, raw_vks: &[u8], now: Instant) -> bool {
        if now >= self.deadline {
            return false;
        }
        self.any_held(held, pad_buttons, raw_vks)
    }
}

/// A key just bound does nothing in the menu until it has been up this long:
/// it may bounce, or be tapped twice.
const SETTLE: Duration = Duration::from_millis(500);

const COLUMNS: u16 = 100;
const VISIBLE: usize = 14;
const CONTROLS_CATEGORIES: usize = 1 + mouse::Group::ALL.len();
const CONTROLS_VISIBLE: usize = CONTROLS_CATEGORIES;
const CONTROLS_COLUMNS: u16 = 133;
const CONTROLS_SPLIT: u16 = 31;
const CONTROLS_RIGHT_AT: u16 = 33;
const CONTROLS_RIGHT_GLYPH: u16 = 35;
const CONTROLS_RIGHT_LABEL: u16 = 39;
const CONTROLS_RIGHT_VALUE: u16 = 78;
const CONTROLS_RIGHT_WHEN: u16 = 115;
const SCROLL_STEP: usize = 3;
const LABEL_AT: u16 = 2;
const VALUE_AT: u16 = 44;
const WHEN_AT: u16 = 80;
/// The Controls tab's columns (when searching across all sections).
const CONTROL_VALUE_AT: u16 = 44;
const CONTROL_WHEN_AT: u16 = 86;
/// Rows of the selected option's description, and of when its change takes
/// effect or the notes on its keys.
const ABOUT_ROWS: usize = 6;
/// Extra lines on Controls so each structured metadata fact sits on its own row.
const CONTROLS_ABOUT_ROWS: usize = 8;
/// Rows of the answer to the last press.
const STATUS_ROWS: usize = 2;

const PAGE_COUNT: usize = 3;
const TAB_PICTURE: usize = 0;
const TAB_CONTROLS: usize = 1;
const TAB_UNTESTED: usize = 2;

/// Look sensitivity multiplier presets offered in `F1/F10 -> Controls`.
const SENS_STEPS: &[f32] = &[
    0.20, 0.35, 0.50, 0.75, 1.00, 1.25, 1.50, 2.00, 2.50, 3.00, 4.00, 5.00,
];

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(super) enum ControlsFilter {
    #[default]
    All,
    Changed,
    Conflicts,
    Unassigned,
}

fn t_static(key: &'static str) -> &'static str {
    larp_core::i18n::lookup(key).unwrap_or(key)
}

impl ControlsFilter {
    pub(super) const ALL: [Self; 4] = [Self::All, Self::Changed, Self::Conflicts, Self::Unassigned];

    pub(super) fn from_idx(i: usize) -> Self {
        Self::ALL.get(i).copied().unwrap_or(Self::All)
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::All => t_static("look.controls.filter.all"),
            Self::Changed => t_static("look.controls.filter.changed"),
            Self::Conflicts => t_static("look.controls.filter.conflicts"),
            Self::Unassigned => t_static("look.controls.filter.unassigned"),
        }
    }

    pub(super) fn matches_control(self, idx: usize, clashing: &[bool]) -> bool {
        let m = &mouse::CONTROLS[idx];
        match self {
            Self::All => true,
            Self::Changed => mouse::is_modified(m.key),
            Self::Conflicts => clashing.get(idx).copied().unwrap_or(false),
            Self::Unassigned => matches!(
                mouse::resolved_binding(m.key).source,
                mouse::Source::Ui(_) | mouse::Source::Base(_) | mouse::Source::Unset | mouse::Source::Disabled
            ),
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct NumEdit {
    pub(super) key: &'static str,
    pub(super) label: String,
    pub(super) text: String,
    pub(super) min: f32,
    pub(super) max: f32,
}

/// Rows of the `Controls` tab: MnK options, each situation's options and keys, and Reset.
#[derive(Clone, Copy, PartialEq, Debug)]
enum ControlRow {
    /// A situation's heading, which folds its rows up.
    Section(mouse::Group),
    /// One of `super::extra::STARTS`.
    Start(usize),
    Profile,
    Enabled,
    MouseCamera,
    Sensitivity,
    InvertY,
    WheelInvert,
    ScopeZoom,
    KeyboardLayout,
    KeyboardDriving,
    MenuControls,
    WeaponWheelMouse,
    WheelScrollReverse,
    VehicleAutoCenter,
    Bind(usize),
    AdoptSharedUi,
    ResetDefaults,
}

fn controls_sidebar(s: &State) -> bool {
    s.menu.page == TAB_CONTROLS && !s.menu.search.active() && s.menu.find_vk.is_none()
}

fn visible_rows(s: &State) -> usize {
    if controls_sidebar(s) { CONTROLS_VISIBLE } else { VISIBLE }
}

fn category_name(cat: usize) -> &'static str {
    if cat == 0 {
        super::extra::name("look.section.keys_preset")
    } else {
        super::extra::name(mouse::Group::ALL[cat - 1].title_key())
    }
}

fn group_rows(group: mouse::Group) -> Vec<ControlRow> {
    let mut rows: Vec<ControlRow> = super::extra::of_group(group)
        .iter()
        .filter_map(|&key| {
            Some(match key {
                "scroll_scope_zoom" => ControlRow::ScopeZoom,
                "weapon_wheel_mouse" => ControlRow::WeaponWheelMouse,
                "wheel_scroll_reverse" => ControlRow::WheelScrollReverse,
                "keyboard_driving" => ControlRow::KeyboardDriving,
                "vehicle_auto_center" => ControlRow::VehicleAutoCenter,
                "menu_controls" => ControlRow::MenuControls,
                _ => ControlRow::Start(super::extra::start(key)?),
            })
        })
        .collect();
    rows.extend(
        (0..mouse::CONTROLS.len())
            .filter(|&i| mouse::CONTROLS[i].group == group)
            .map(ControlRow::Bind),
    );
    rows
}

fn category_rows(cat: usize) -> Vec<ControlRow> {
    if cat == 0 {
        let mut rows = vec![
            ControlRow::Profile,
            ControlRow::Enabled,
            ControlRow::MouseCamera,
            ControlRow::Sensitivity,
        ];
        if let Some(ads) = super::extra::start("ads_sensitivity") {
            rows.push(ControlRow::Start(ads));
        }
        rows.extend([
            ControlRow::InvertY,
            ControlRow::WheelInvert,
            ControlRow::KeyboardLayout,
        ]);
        if mouse::adopt_shared_ui_preview() != (0, 0) {
            rows.push(ControlRow::AdoptSharedUi);
        }
        rows.push(ControlRow::ResetDefaults);
        rows
    } else if let Some(&group) = mouse::Group::ALL.get(cat - 1) {
        group_rows(group)
    } else {
        Vec::new()
    }
}

fn category_of_row(row: ControlRow) -> usize {
    match row {
        ControlRow::Section(group) => mouse::Group::ALL.iter().position(|&g| g == group).map_or(0, |i| i + 1),
        ControlRow::Bind(i) => mouse::Group::ALL
            .iter()
            .position(|&g| g == mouse::CONTROLS[i].group)
            .map_or(0, |idx| idx + 1),
        _ => (1..CONTROLS_CATEGORIES).find(|&cat| category_rows(cat).contains(&row)).unwrap_or(0),
    }
}

fn category_has_conflict(cat: usize, clashing: &[bool]) -> bool {
    let Some(&group) = cat.checked_sub(1).and_then(|i| mouse::Group::ALL.get(i)) else {
        return false;
    };
    mouse::CONTROLS
        .iter()
        .enumerate()
        .any(|(i, m)| m.group == group && clashing.get(i).copied().unwrap_or(false))
}

fn select_controls_category(s: &mut State, cat: usize) {
    s.menu.controls_cat = cat.min(CONTROLS_CATEGORIES - 1);
    s.menu.cursor[TAB_CONTROLS] = 0;
    s.menu.top[TAB_CONTROLS] = 0;
    s.menu.edit = None;
    s.menu.armed_edit = None;
    s.menu.armed_reset_cat = None;
    s.menu.note = None;
}

fn find_vk_rows(vk: u8) -> Vec<ControlRow> {
    let uses = mouse::controls_using_vk(vk);
    let mut rows = Vec::new();
    for group in mouse::Group::ALL {
        let mut added_heading = false;
        for (idx, m) in mouse::CONTROLS.iter().enumerate() {
            if m.group == group && uses.iter().any(|(u, _)| u.key == m.key) {
                if !added_heading {
                    rows.push(ControlRow::Section(group));
                    added_heading = true;
                }
                rows.push(ControlRow::Bind(idx));
            }
        }
    }
    rows
}

/// The rows of the `Controls` tab to show: key-lookup results, search results,
/// or the rows of the selected category filtered by `s.menu.filter`.
fn control_rows(s: &State) -> Vec<ControlRow> {
    if let Some(vk) = s.menu.find_vk {
        return find_vk_rows(vk);
    }
    if s.menu.search.active() {
        let all = all_control_rows();
        let rows = searched_controls(s, &all, false);
        return if rows.is_empty() { searched_controls(s, &all, true) } else { rows };
    }
    let rows = category_rows(s.menu.controls_cat);
    if s.menu.filter == ControlsFilter::All {
        return rows;
    }
    let clashing = mouse::clashing();
    rows.into_iter()
        .filter(|row| match *row {
            ControlRow::Bind(i) => s.menu.filter.matches_control(i, &clashing),
            _ => false,
        })
        .collect()
}

/// The rows searched for, under their headings, by name, keys and section;
/// `deep`: by what they do as well.
fn searched_controls(s: &State, all: &[ControlRow], deep: bool) -> Vec<ControlRow> {
    let mut rows = Vec::new();
    let (mut heading, mut title) = (None, "");
    for &row in all {
        match row {
            ControlRow::Section(group) => {
                (heading, title) = (Some(row), super::extra::name(group.title_key()));
                continue;
            }
            ControlRow::AdoptSharedUi | ControlRow::ResetDefaults => (heading, title) = (None, ""),
            _ => {}
        }
        let (label, value, _, about) = control_row_info(row);
        let key = match row {
            ControlRow::Bind(i) => mouse::CONTROLS[i].key,
            ControlRow::Start(i) => super::extra::STARTS[i].key,
            _ => "",
        };
        if s.menu.search.finds(&[label, &value, key, title, if deep { &about } else { "" }]) {
            rows.extend(heading.take());
            rows.push(row);
        }
    }
    rows
}

fn all_control_rows() -> Vec<ControlRow> {
    let mut rows = vec![
        ControlRow::Profile,
        ControlRow::Enabled,
        ControlRow::MouseCamera,
        ControlRow::Sensitivity,
    ];
    if let Some(ads) = super::extra::start("ads_sensitivity") {
        rows.push(ControlRow::Start(ads));
    }
    rows.extend([
        ControlRow::InvertY,
        ControlRow::WheelInvert,
        ControlRow::KeyboardLayout,
    ]);
    for group in mouse::Group::ALL {
        rows.push(ControlRow::Section(group));
        rows.extend(group_rows(group));
    }
    rows.push(ControlRow::ResetDefaults);
    rows
}

#[derive(Clone, Copy, Debug)]
struct Rebind {
    control_idx: usize,
    /// The key goes beside those the control has, instead of replacing them.
    add: bool,
    /// Wait for the Enter/A press that started rebinding to be released first.
    wait_release: bool,
    /// Escape or Delete, and since when it is down: let go soon it cancels or
    /// clears, held for [`HOLD_TO_BIND`] it is bound like any key.
    deciding: Option<(u8, Instant)>,
}

const HOLD_TO_BIND: Duration = Duration::from_millis(700);

/// What a row of keys is asked to do.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum KeyEdit {
    Replace,
    Add,
    RemoveLast,
    Clear,
    Default,
}

impl KeyEdit {
    /// The edit a press on a row of keys asks for, Left and Right aside.
    pub(super) fn of(act: u32) -> Option<KeyEdit> {
        [
            (CONFIRM, KeyEdit::Replace),
            (RESET, KeyEdit::Default),
            (CLEAR_KEYS, KeyEdit::Clear),
            (REMOVE_KEY, KeyEdit::RemoveLast),
        ]
        .into_iter()
        .find_map(|(key, edit)| (act & key != 0).then_some(edit))
    }
}

#[derive(Default)]
pub(super) struct Menu {
    open: bool,
    page: usize,
    controls_cat: usize,
    /// True while keyboard/controller focus is in the left category column of Controls.
    controls_cat_focus: bool,
    /// Per page: the option the cursor is on and the first one shown.
    cursor: [usize; PAGE_COUNT],
    top: [usize; PAGE_COUNT],
    /// While a value is being chosen: its index in the option's picks
    /// (0 the default on settings pages).
    edit: Option<usize>,
    /// While waiting for the user to press a key to rebind.
    rebind: Option<Rebind>,
    /// The edit asked for once that would replace the saved Custom setup.
    armed_edit: Option<(usize, KeyEdit)>,
    /// The press that asked for it. Any other only takes the question back.
    armed_act: u32,
    /// Ignore navigation keys until the bound key is released after a rebind
    /// finishes, and that key until [`SETTLE`] after it was last seen.
    rebind_swallow: Option<(Swallow, Instant)>,
    /// What was held at the last poll.
    held: u32,
    /// Digital gamepad button bitmask from the current poll (for targeted close swallow).
    last_pad_buttons: u32,
    /// Raw keyboard virtual keys from the current poll (for targeted close swallow).
    last_vks: Vec<u8>,
    /// The direction repeating and when it repeats next.
    repeat: Option<(u32, Instant)>,
    /// Closed, and the title ignores everything held at close until released (bounded by `SWALLOW_MAX`).
    swallow: Option<Swallow>,
    /// A line for the next panel (a confirmation or refused change).
    pub(super) note: Option<String>,
    /// The menu's own file (style, console, see-through and the start
    /// options), as key and value; `None` until read.
    values: Option<std::collections::BTreeMap<String, String>>,
    /// Start-option keys edited in F10 during this session (so `extra::selection`
    /// prefers the F10 edit over the startup launcher env var).
    pub(super) edited_starts: std::collections::BTreeSet<&'static str>,
    /// Where the cursor is in the new look.
    pub(super) look: super::look::Place,
    pub(super) search: pointer::Search,
    pub(super) filter: ControlsFilter,
    pub(super) find_key_listening: bool,
    pub(super) find_key_wait_release: bool,
    pub(super) find_vk: Option<u8>,
    pub(super) num_edit: Option<NumEdit>,
    pub(super) armed_reset_cat: Option<mouse::Group>,
    #[cfg(test)]
    force_classic: bool,
}

/// The menu's own file as it stands: read once, then as changed.
fn values(s: &State) -> std::collections::BTreeMap<String, String> {
    s.menu.values.clone().unwrap_or_else(|| super::menu_values(&s.path))
}

/// A value of the menu's own file.
pub(super) fn value(s: &State, key: &str) -> Option<String> {
    match &s.menu.values {
        Some(v) => v.get(key).cloned(),
        None => super::menu_values(&s.path).remove(key),
    }
}

/// A value of the menu's own file set (`None`: taken out) and the file written.
pub(super) fn set_value(s: &mut State, key: &str, to: Option<&str>) {
    let mut v = values(s);
    match to {
        Some(to) => v.insert(key.to_owned(), to.to_owned()),
        None => v.remove(key),
    };
    let text: String = v.iter().map(|(k, x)| format!("{k} = {x}\n")).collect();
    s.menu.values = Some(v);
    if let Err(e) = save(&super::menu_path(&s.path), &text) {
        println!("settings       menu: menu file not written ({e})");
    }
}

/// Unified frosted-glass UI replaces the legacy ASCII cell panel at runtime.
pub(super) fn classic(_s: &State) -> bool {
    #[cfg(test)]
    {
        return _s.menu.force_classic;
    }
    #[cfg(not(test))]
    {
        false
    }
}

/// The console chosen for the next start (true: Series S).
pub(super) fn series_s(s: &State) -> bool {
    if s.sync.active() && !s.menu.edited_starts.contains("console") {
        return crate::console::current() == crate::console::Console::SeriesS;
    }
    match value(s, "console").as_deref() {
        Some("series-s") => true,
        Some("series-x") => false,
        _ => crate::console::current() == crate::console::Console::SeriesS,
    }
}

/// Whether the command line fixed the console.
pub(super) fn console_fixed(s: &State) -> bool {
    !s.sync.active() && super::CONSOLE_FROM_COMMAND_LINE.load(std::sync::atomic::Ordering::Relaxed)
}

/// The see-through choices of the new look's background, in percent.
pub(super) const SEES: [u8; 9] = [0, 10, 20, 30, 40, 50, 60, 70, 80];
/// A fifth of the game shows through the menu backdrop.
pub(super) const SEE_DEFAULT: u8 = 20;

/// How much of the game shows through the new look, in percent.
pub(super) fn see(s: &State) -> u8 {
    value(s, "see").and_then(|v| v.parse().ok()).filter(|v| SEES.contains(v)).unwrap_or(SEE_DEFAULT)
}

/// The see-through set to `to` and kept in the menu's file.
pub(super) fn set_see(s: &mut State, to: u8) {
    set_value(s, "see", Some(&to.to_string()));
}

/// The other console for the next start.
pub(super) fn switch_console(s: &mut State) {
    let to = !series_s(s);
    let val = if to { "series-s" } else { "series-x" };
    s.menu.edited_starts.insert("console");
    set_value(s, "console", Some(val));
    s.sync.record("console", val);
    println!("settings       menu: console at the next start -> {}", if to { "Series S" } else { "Series X" });
}

pub(super) fn switch_style(s: &mut State) {
    if s.menu.search.active() {
        leave_search(s);
    }
    #[cfg(test)]
    {
        let to = !classic(s);
        s.menu.force_classic = to;
        if to {
            keep_cursor_in_view(s);
        } else {
            super::look::ensure_visible(s);
        }
    }
}

/// The options of a settings page (`TAB_PICTURE` or `TAB_UNTESTED`), by index.
fn on_page(s: &State, page: usize) -> Vec<usize> {
    let target = match page {
        TAB_PICTURE => Page::Picture,
        TAB_UNTESTED => Page::Untested,
        _ => return Vec::new(),
    };
    let mut list: Vec<usize> = (0..s.opts.len())
        .filter(|&i| s.opts[i].def.page == target)
        .collect();
    // The first page starts with the menu's text size, for those who cannot read
    // it, and ends with its style: the way to the new look.
    if page == TAB_PICTURE {
        list.insert(0, TEXT_ROW);
        list.push(STYLE_ROW);
    }
    if !s.menu.search.active() {
        return list;
    }
    let found = |deep: bool| -> Vec<usize> { list.iter().copied().filter(|&o| setting_found(s, o, deep)).collect() };
    let rows = found(false);
    if rows.is_empty() { found(true) } else { rows }
}

/// Whether the option `o` of a settings page is searched for, by name and
/// value; `deep`: by what it does as well.
fn setting_found(s: &State, o: usize, deep: bool) -> bool {
    use larp_core::i18n::text;
    let search = &s.menu.search;
    match o {
        STYLE_ROW => search.finds(&[text("look.menu_style.label"), if deep { text("look.menu_style.about") } else { "" }]),
        TEXT_ROW => search.finds(&[text("look.text.label"), if deep { text("look.text.about") } else { "" }]),
        _ => {
            let opt = &s.opts[o];
            let value = opt.display_text(opt.wanted);
            search.finds(&[setting_label(opt.def), &value, opt.def.key, if deep { setting_about(opt.def) } else { "" }])
        }
    }
}

/// How many options of a page the search finds.
fn found_on(s: &State, page: usize) -> usize {
    if page == TAB_CONTROLS {
        control_rows(s).iter().filter(|row| !matches!(row, ControlRow::Section(_))).count()
    } else {
        on_page(s, page).len()
    }
}

/// The search changed: the cursor goes to the first thing found, on this tab
/// if there is one.
fn search_changed(s: &mut State) {
    s.menu.note = None;
    if !classic(s) {
        super::look::search_changed(s);
        return;
    }
    (s.menu.edit, s.menu.top) = (None, [0; PAGE_COUNT]);
    s.menu.cursor = [0; PAGE_COUNT];
    if s.menu.search.active() && found_on(s, s.menu.page) == 0 {
        s.menu.page = (0..PAGE_COUNT).find(|&page| found_on(s, page) > 0).unwrap_or(s.menu.page);
    }
    if matches!(control_rows(s).first(), Some(ControlRow::Section(_))) {
        s.menu.cursor[TAB_CONTROLS] = 1;
    }
}

/// Ends the search with the cursor on what it was on, among the others again.
fn leave_search(s: &mut State) {
    if !classic(s) {
        super::look::leave_search(s);
        return;
    }
    let page = s.menu.page;
    let at = s.menu.cursor[page];
    let control = control_rows(s).get(at).copied().filter(|_| page == TAB_CONTROLS);
    let option = on_page(s, page).get(at).copied();
    s.menu.search = pointer::Search::default();
    (s.menu.edit, s.menu.top, s.menu.cursor) = (None, [0; PAGE_COUNT], [0; PAGE_COUNT]);
    s.menu.cursor[page] = if let Some(row) = control {
        s.menu.controls_cat = category_of_row(row);
        control_rows(s).iter().position(|&other| other == row).unwrap_or(0)
    } else {
        on_page(s, page).iter().position(|&o| Some(o) == option).unwrap_or(0)
    };
    keep_cursor_in_view(s);
}

/// Back: out of what is open in the menu, find-by-key, the search, then the menu itself.
fn back(s: &mut State) {
    if s.menu.num_edit.is_some() {
        s.menu.num_edit = None;
        s.menu.note = Some(larp_core::i18n::text("look.controls.canceled").to_owned());
        return;
    }
    if s.menu.find_vk.is_some() {
        s.menu.find_vk = None;
        s.menu.cursor[TAB_CONTROLS] = 0;
        s.menu.top[TAB_CONTROLS] = 0;
        s.menu.note = None;
        if !classic(s) {
            super::look::search_changed(s);
        }
        return;
    }
    if s.menu.search.active() && s.menu.edit.is_none() && s.menu.look.choosing.is_none() && !s.menu.look.asks() {
        leave_search(s);
    } else if s.menu.search.typing {
        s.menu.search.typing = false;
    } else {
        act_on(s, BACK);
    }
}

pub(super) fn set_filter(s: &mut State, idx: usize) {
    s.menu.filter = ControlsFilter::from_idx(idx);
    let was_finding = s.menu.find_vk.take().is_some();
    s.menu.cursor[TAB_CONTROLS] = 0;
    s.menu.top[TAB_CONTROLS] = 0;
    s.menu.edit = None;
    if !classic(s) {
        if was_finding {
            super::look::search_changed(s);
        }
        super::look::reset_keys_cursor(s);
    }
}

pub(super) fn start_find_key(s: &mut State) {
    if s.menu.find_vk.is_some() {
        s.menu.find_vk = None;
        s.menu.note = None;
        if !classic(s) {
            super::look::search_changed(s);
        }
        return;
    }
    s.menu.edit = None;
    s.menu.num_edit = None;
    s.menu.find_key_listening = true;
    s.menu.find_key_wait_release = true;
    REBIND_ACTIVE.store(true, Ordering::Relaxed);
    mouse::set_capturing_rebind(true);
    s.menu.note = Some(larp_core::i18n::text("look.controls.find_key_prompt").to_owned());
}

pub(super) fn trigger_undo(s: &mut State) {
    if !mouse::can_undo() {
        s.menu.note = Some(larp_core::i18n::text("look.controls.undo_empty").to_owned());
        return;
    }
    s.menu.note = Some(match mouse::undo_last_edit() {
        Ok(p) => {
            let file = p.file_name().unwrap_or_default().to_string_lossy();
            larp_core::i18n::format("look.controls.undo_saved", &[&file])
        }
        Err(e) => larp_core::i18n::format("look.controls.undo_failed", &[&e]),
    });
}

fn num_char_of_vk(vk: u8) -> Option<char> {
    match vk {
        0x30..=0x39 => Some((b'0' + (vk - 0x30)) as char),
        0x60..=0x69 => Some((b'0' + (vk - 0x60)) as char),
        0xBE | 0x6E => Some('.'),
        _ => None,
    }
}

fn selected_float_option(s: &State) -> Option<(&'static str, String)> {
    if !classic(s) {
        return super::look::selected_float_option(s);
    }
    if s.menu.page != TAB_CONTROLS || s.menu.controls_cat_focus {
        return None;
    }
    let rows = control_rows(s);
    let at = s.menu.cursor[TAB_CONTROLS].min(rows.len().saturating_sub(1));
    match rows.get(at) {
        Some(ControlRow::Sensitivity) => Some(("sensitivity", larp_core::i18n::text("look.start.sensitivity.label").to_owned())),
        Some(&ControlRow::Start(i)) => {
            let key = super::extra::STARTS[i].key;
            mouse::float_option_range(key).map(|_| (key, super::extra::text_of(i, "label").to_owned()))
        }
        _ => None,
    }
}

fn commit_num_edit(s: &mut State, ne: NumEdit) {
    let Ok(raw) = ne.text.trim().parse::<f32>() else {
        s.menu.note = Some(larp_core::i18n::format("look.controls.num_invalid_text", &[&ne.text]));
        return;
    };
    if !raw.is_finite() {
        s.menu.note = Some(larp_core::i18n::text("look.controls.num_invalid").to_owned());
        return;
    }
    let clamped = raw.clamp(ne.min, ne.max);
    let formatted = if ne.max >= 50.0 && (clamped - clamped.round()).abs() < 1e-4 {
        format!("{clamped:.0}")
    } else {
        format!("{clamped:.2}")
    };
    let res = if ne.key == "sensitivity" {
        s.sync.record("sensitivity", &formatted);
        mouse::set_sensitivity(clamped)
    } else {
        s.sync.record(ne.key, &formatted);
        mouse::set_option(ne.key, &formatted)
    };
    s.menu.note = Some(match res {
        Ok(p) => format!(
            "{} -> {} ({})",
            ne.label,
            formatted,
            p.file_name().unwrap_or_default().to_string_lossy()
        ),
        Err(e) => larp_core::i18n::format("look.controls.value_save_failed", &[&ne.label, &e]),
    });
}

fn jump_to_control_key(s: &mut State, target_key: &str) -> bool {
    if !classic(s) {
        return super::look::jump_to_key(s, target_key);
    }
    if let Some(idx) = mouse::CONTROLS.iter().position(|m| m.key == target_key) {
        let row = ControlRow::Bind(idx);
        let cat = category_of_row(row);
        s.menu.filter = ControlsFilter::All;
        s.menu.find_vk = None;
        select_controls_category(s, cat);
        if let Some(pos) = control_rows(s).iter().position(|&r| r == row) {
            s.menu.cursor[TAB_CONTROLS] = pos;
            keep_cursor_in_view(s);
            return true;
        }
    }
    let toggle_row = match target_key {
        "menu_controls" => Some(ControlRow::MenuControls),
        "keyboard_driving" => Some(ControlRow::KeyboardDriving),
        _ => super::extra::start(target_key).map(ControlRow::Start),
    };
    if let Some(row) = toggle_row {
        let cat = category_of_row(row);
        s.menu.filter = ControlsFilter::All;
        s.menu.find_vk = None;
        select_controls_category(s, cat);
        if let Some(pos) = control_rows(s).iter().position(|&r| r == row) {
            s.menu.cursor[TAB_CONTROLS] = pos;
            keep_cursor_in_view(s);
            return true;
        }
    }
    false
}

pub(super) fn jump_target_for_control(control_idx: usize) -> Option<&'static str> {
    let m = &mouse::CONTROLS[control_idx];
    if let Some(opt) = mouse::turned_off(m) {
        return Some(opt);
    }
    match mouse::resolved_binding(m.key).source {
        mouse::Source::Ui(parent) | mouse::Source::Base(parent) => Some(parent),
        _ => None,
    }
}

pub(super) fn trigger_jump_source(s: &mut State) {
    let target = if classic(s) {
        if s.menu.page != TAB_CONTROLS {
            return;
        }
        let rows = control_rows(s);
        let at = s.menu.cursor[TAB_CONTROLS].min(rows.len().saturating_sub(1));
        match rows.get(at) {
            Some(&ControlRow::Bind(i)) => jump_target_for_control(i),
            _ => None,
        }
    } else {
        super::look::selected_control_idx(s).and_then(jump_target_for_control)
    };
    if let Some(key) = target {
        if jump_to_control_key(s, key) {
            let label = mouse::meta(key)
                .map(mouse::control_label)
                .or_else(|| super::extra::start(key).map(|i| super::extra::text_of(i, "label")))
                .unwrap_or(key);
            s.menu.note = Some(larp_core::i18n::format("look.controls.jumped_to", &[&label]));
        }
    } else {
        s.menu.note = Some(larp_core::i18n::text("look.controls.jump_none").to_owned());
    }
}

pub(super) fn active_controls_group(s: &State) -> Option<mouse::Group> {
    if classic(s) {
        (s.menu.page == TAB_CONTROLS)
            .then(|| s.menu.controls_cat.checked_sub(1).and_then(|i| mouse::Group::ALL.get(i).copied()))
            .flatten()
    } else {
        super::look::active_keys_group(s)
    }
}

pub(super) fn trigger_reset_category(s: &mut State) {
    let Some(group) = active_controls_group(s) else {
        s.menu.note = Some(larp_core::i18n::text("look.controls.reset_cat_select").to_owned());
        return;
    };
    let cat_name = super::extra::name(group.title_key());
    let count = mouse::group_modified_count(group);
    if count == 0 {
        s.menu.armed_reset_cat = None;
        s.menu.note = Some(larp_core::i18n::format("look.controls.reset_cat_clean", &[&cat_name]));
        return;
    }
    if s.menu.armed_reset_cat != Some(group) {
        s.menu.armed_reset_cat = Some(group);
        s.menu.note = Some(larp_core::i18n::format("look.controls.reset_cat_confirm", &[&cat_name, &count]));
        return;
    }
    s.menu.armed_reset_cat = None;
    s.menu.note = Some(match mouse::reset_group(group) {
        Ok((n, p)) => {
            let file = p.file_name().unwrap_or_default().to_string_lossy();
            larp_core::i18n::format("look.controls.reset_cat_done", &[&cat_name, &n, &file])
        }
        Err(e) => larp_core::i18n::format("look.controls.reset_cat_failed", &[&e]),
    });
}

/// Folds every section of keys, or opens them all, with the cursor staying on
/// its section.
pub(super) fn fold_all_controls(s: &mut State) {
    let titles: Vec<&str> = mouse::Group::ALL.map(mouse::Group::title_key).into();
    if !classic(s) {
        super::look::fold_all(s, &titles);
        return;
    }
    let rows = control_rows(s);
    let at = s.menu.cursor[TAB_CONTROLS].min(rows.len().saturating_sub(1));
    let section = rows.iter().take(at + 1).rposition(|row| matches!(row, ControlRow::Section(_))).map(|i| rows[i]);
    pointer::fold_all(s, &titles);
    s.menu.cursor[TAB_CONTROLS] = control_rows(s).iter().position(|&row| Some(row) == section).unwrap_or(at);
    (s.menu.edit, s.menu.top[TAB_CONTROLS]) = (None, 0);
    keep_cursor_in_view(s);
}

/// A click of the mouse on `hit`.
pub(super) fn click(s: &mut State, kind: Click, hit: Option<Hit>) {
    s.menu.repeat = None;
    if kind == Click::Back {
        s.menu.search.typing = false;
        back(s);
        return;
    }
    s.menu.search.typing = hit == Some(Hit::Search);
    let act = match hit {
        None | Some(Hit::Search) => return,
        Some(Hit::SearchClear) => {
            s.menu.search = pointer::Search::default();
            super::look::search_changed(s);
            return;
        }
        Some(Hit::StepLeft(row)) => {
            super::look::go_to(s, row);
            LEFT
        }
        Some(Hit::StepRight(row)) => {
            super::look::go_to(s, row);
            RIGHT
        }
        Some(Hit::ResetYes) => CONFIRM,
        Some(Hit::ResetNo) => BACK,
        Some(Hit::FoldAll) => return fold_all_controls(s),
        Some(Hit::Filter(idx)) => return set_filter(s, idx),
        Some(Hit::FindKey) => return start_find_key(s),
        Some(Hit::Undo) => return trigger_undo(s),
        Some(Hit::JumpSource) => return trigger_jump_source(s),
        Some(Hit::ResetCategory) => return trigger_reset_category(s),
        Some(Hit::Category(cat)) => {
            s.menu.num_edit = None;
            if classic(s) {
                s.menu.controls_cat_focus = false;
                select_controls_category(s, cat);
            } else {
                super::look::select_category(s, cat);
            }
            return;
        }
        Some(Hit::Tab(tab)) => {
            (s.menu.edit, s.menu.note) = (None, None);
            if classic(s) { s.menu.page = tab.min(PAGE_COUNT - 1) } else { super::look::open_tab(s, tab) }
            return;
        }
        Some(Hit::Choice(choice)) => return super::look::choose(s, choice),
        Some(Hit::Act(act)) => act,
        Some(Hit::Row(row) | Hit::Value(row)) => {
            s.menu.num_edit = None;
            if classic(s) && s.menu.page == TAB_CONTROLS {
                s.menu.controls_cat_focus = false;
            }
            let moved = row_at(s) != row;
            if moved {
                (s.menu.edit, s.menu.armed_edit, s.menu.note) = (None, None, None);
                if classic(s) { s.menu.cursor[s.menu.page] = row } else { super::look::go_to(s, row) }
            }
            let value = matches!(hit, Some(Hit::Value(_)));
            match row_kind(s) {
                RowKind::Heading => CONFIRM,
                RowKind::Switch if value => {
                    if let Some(&item) = control_rows(s).get(row).filter(|_| classic(s)) {
                        s.menu.note = None;
                        apply_control_edit(s, item, 1 - control_current_edit_idx(s, item).min(1));
                        return;
                    }
                    CONFIRM
                }
                // Already open, from the first of the two clicks.
                _ if s.menu.edit.is_some() || s.menu.look.choosing.is_some() => return,
                RowKind::Choice if value && !moved => CONFIRM,
                _ if kind == Click::Twice => CONFIRM,
                _ => return,
            }
        }
    };
    act_on(s, act);
    s.menu.armed_act = act;
}

/// What a click does on the row the cursor is on.
pub(super) enum RowKind {
    Heading,
    /// One of two values, which a click changes to the other.
    Switch,
    Choice,
    Keys,
}

fn row_kind(s: &State) -> RowKind {
    if !classic(s) {
        return super::look::row_kind(s);
    }
    if s.menu.page != TAB_CONTROLS {
        return RowKind::Choice;
    }
    match control_rows(s).get(s.menu.cursor[TAB_CONTROLS]) {
        Some(ControlRow::Section(_)) => RowKind::Heading,
        Some(ControlRow::Bind(_)) => RowKind::Keys,
        Some(&row) if control_choice_count(row) == 2 && control_locked(row).is_none() => RowKind::Switch,
        _ => RowKind::Choice,
    }
}

/// Why a row of the `Controls` tab is not changed here, if so.
fn control_locked(row: ControlRow) -> Option<String> {
    match row {
        ControlRow::Enabled if mouse::controls_mode() == mouse::ControlsMode::Pad => {
            Some(larp_core::i18n::format("look.start.fixed_by", &[&"LARP_CONTROLS=pad"]))
        }
        ControlRow::MouseCamera if mouse::mouse_camera_env().is_some() => {
            Some(larp_core::i18n::format("look.start.fixed_by", &[&"LARP_MOUSE_CAMERA"]))
        }
        _ => None,
    }
}

/// The menu's style as a row of the classic panel (not one of the options).
const STYLE_ROW: usize = usize::MAX;
/// The size of the menu's text, likewise.
const TEXT_ROW: usize = usize::MAX - 1;

/// Where `pick` stands in an option's picks: the default first.
pub(super) fn index(pick: Pick) -> usize {
    pick.map_or(0, |i| i + 1)
}

pub(super) fn pick(index: usize) -> Pick {
    index.checked_sub(1)
}

/// Whether the menu is shown (the map's mouse stays out of the way while it is).
pub fn is_open() -> bool {
    super::menu_open()
}

static REBIND_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Whether the Controls tab is capturing a keybind or swallowing the bound key's release.
pub fn is_rebind_active() -> bool {
    REBIND_ACTIVE.load(Ordering::Relaxed)
}

fn nearest_sens_idx(sens: f32) -> usize {
    SENS_STEPS
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| {
            ((*a - sens).abs())
                .partial_cmp(&((*b - sens).abs()))
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .map_or(4, |(i, _)| i)
}

/// Advances the post-close swallow state when the menu is closed.
/// Returns `(block_title, expired_while_held)` and clears `swallow` once
/// released or past [`SWALLOW_MAX`].
fn post_close_step(
    swallow: &mut Option<Swallow>,
    held: u32,
    pad_buttons: u32,
    raw_vks: &[u8],
    now: Instant,
) -> (bool, bool) {
    let Some(sw) = swallow.as_ref() else {
        return (false, false);
    };
    if sw.active(held, pad_buttons, raw_vks, now) {
        return (true, false);
    }
    let expired_while_held = sw.any_held(held, pad_buttons, raw_vks);
    *swallow = None;
    (false, expired_while_held)
}

/// Picks the key or mouse button for live rebinding while skipping
/// `reserved`, the keys another app hotkey takes first ([`reserved_hotkeys`]).
fn pick_rebind_vk(mouse_vk: Option<u8>, raw_vks: &[u8], reserved: &[u8]) -> Option<u8> {
    let is_modifier = |vk: u8| matches!(vk, 0x10..=0x12 | 0xA0..=0xA5);
    let is_reserved = |vk: u8| reserved.iter().any(|&r| mouse::vk_matches(r, vk));
    mouse_vk
        .or_else(|| {
            raw_vks
                .iter()
                .copied()
                .find(|&vk| !is_reserved(vk) && !is_modifier(vk))
        })
        .or_else(|| raw_vks.iter().copied().find(|&vk| !is_reserved(vk)))
}

const MENU_NAV_VKS: &[u8] = &[
    0x26, 0x28, 0x25, 0x27, // arrows
    0x57, 0x41, 0x53, 0x44, // W, A, S, D
    0x0D, 0x09, 0x21, 0x22, // Enter, Tab, PgUp, PgDn
    0x51, 0x45, 0x20, 0x46, // Q, E, Space, F
    0x2E, 0x08, // Delete, Backspace
];

/// The keys DarlingLucia takes before any game control sees them, as `(key, owning
/// control)`, except those of `control_key` itself: rebinding a hotkey may
/// reuse its own keys. A hotkey also keeps off the others and off the keys
/// this menu is moved with.
fn reserved_hotkeys(control_key: &str) -> Vec<(u8, &'static str)> {
    let for_hotkey = mouse::is_keyboard_only_control(control_key);
    let mut reserved: Vec<(u8, &'static str)> = mouse::CONTROLS
        .iter()
        .filter(|m| m.group == mouse::Group::Hotkeys && m.key != control_key)
        .filter(|m| for_hotkey || matches!(m.key, "settings_menu" | "perf_overlay" | "screenshot"))
        .flat_map(|m| mouse::control_vks(m.key).into_iter().map(|vk| (vk, m.key)))
        .collect();
    reserved.extend(crate::modmenu::hotkey_vks().iter().copied().map(|vk| (vk, "mod_menu")));
    if for_hotkey {
        reserved.extend(MENU_NAV_VKS.iter().copied().map(|vk| (vk, "menu_nav")));
    }
    reserved
}

/// The label of control `key` for notes.
fn control_label(key: &str) -> &'static str {
    mouse::meta(key).map_or("", mouse::control_label)
}

/// Starts an edit of the keys of `mouse::CONTROLS[idx]`, or does it at once
/// when it needs no key.
pub(super) fn edit_keys(s: &mut State, idx: usize, what: KeyEdit) {
    let meta = mouse::CONTROLS[idx];
    if !mouse::is_keyboard_only_control(meta.key) && mouse::edit_replaces_custom() && s.menu.armed_edit != Some((idx, what)) {
        s.menu.armed_edit = Some((idx, what));
        s.menu.note = Some(larp_core::i18n::text("look.rebind.replaces_custom").to_owned());
        return;
    }
    s.menu.armed_edit = None;
    match what {
        KeyEdit::Replace | KeyEdit::Add => start_rebind(s, idx, what == KeyEdit::Add),
        KeyEdit::RemoveLast => save_keys(s, idx, mouse::Edit::RemoveLast),
        KeyEdit::Clear => save_keys(s, idx, mouse::Edit::Clear),
        KeyEdit::Default => save_keys(s, idx, mouse::Edit::Default),
    }
}

pub(super) fn adopt_shared_ui_with_confirm(s: &mut State, classic_idx: Option<usize>) {
    const ASKED: (usize, KeyEdit) = (usize::MAX, KeyEdit::Add);
    if mouse::edit_replaces_custom() && s.menu.armed_edit != Some(ASKED) {
        s.menu.armed_edit = Some(ASKED);
        if let Some(idx) = classic_idx {
            s.menu.edit = Some(idx);
        }
        s.menu.note = Some(larp_core::i18n::text("look.rebind.replaces_custom").to_owned());
        return;
    }
    s.menu.armed_edit = None;
    s.menu.note = Some(match mouse::adopt_shared_ui() {
        Ok((filled, removed, p)) => {
            let file = p.file_name().unwrap_or_default().to_string_lossy();
            println!("controls       menu: shared UI buttons applied: +{filled} UI, -{removed} overrides ({file}).");
            larp_core::i18n::format("look.adopt_ui.applied", &[&filled, &removed, &file])
        }
        Err(e) => larp_core::i18n::format("look.adopt_ui.failed", &[&e]),
    });
}

/// Changes the keys of `mouse::CONTROLS[idx]`, saves them and says so.
fn save_keys(s: &mut State, idx: usize, edit: mouse::Edit) {
    let meta = mouse::CONTROLS[idx];
    let label = mouse::control_label(&meta);
    if edit == mouse::Edit::Clear && meta.key == "settings_menu" {
        s.menu.note = Some(larp_core::i18n::format("look.rebind.needs_key", &[&label]));
        return;
    }
    s.menu.note = Some(match mouse::edit_control(meta.key, edit) {
        Ok((name, path)) => {
            println!("controls       rebound {} -> {name} (written to {})", meta.key, path.display());
            let file = path.file_name().unwrap_or_default().to_string_lossy();
            larp_core::i18n::format("look.rebind.saved", &[&label, &name, &file])
        }
        Err(e) => larp_core::i18n::format("look.rebind.save_failed", &[&label, &e]),
    });
}

/// What a poll while listening for a key comes to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum RebindStep {
    Wait,
    Bind(u8),
    Cancel,
    Clear,
}

/// A key pressed is bound at once, but Escape cancels and Delete clears when
/// let go within [`HOLD_TO_BIND`].
fn rebind_step(deciding: &mut Option<(u8, Instant)>, key: Option<u8>, raw_vks: &[u8], now: Instant) -> RebindStep {
    const ESCAPE: u8 = 0x1B;
    const DELETE: u8 = 0x2E;
    match (*deciding, key) {
        (Some((vk, _)), _) if !raw_vks.contains(&vk) => {
            if vk == ESCAPE { RebindStep::Cancel } else { RebindStep::Clear }
        }
        (Some((vk, since)), _) if now - since >= HOLD_TO_BIND => RebindStep::Bind(vk),
        (Some(_), _) | (None, None) => RebindStep::Wait,
        (None, Some(vk @ (ESCAPE | DELETE))) => {
            *deciding = Some((vk, now));
            RebindStep::Wait
        }
        (None, Some(vk)) => RebindStep::Bind(vk),
    }
}

/// The menu's share of a poll of the input: `held` menu actions, `pad_buttons`
/// (OR of digital button bitmasks across connected pads, excluding analog
/// stick/trigger drift), and `raw_vks` (currently held keyboard virtual keys).
/// Returns true if the title is to get no input from this poll.
pub fn input_with_state(held: u32, pad_buttons: u32, raw_vks: &[u8]) -> bool {
    state().as_mut().is_some_and(|s| step(s, held, pad_buttons, raw_vks, Instant::now()))
}

/// [`input_with_state`] at `now`.
pub(super) fn step(s: &mut State, held: u32, pad_buttons: u32, raw_vks: &[u8], now: Instant) -> bool {
    s.menu.last_pad_buttons = pad_buttons;
    let prev_vks = std::mem::take(&mut s.menu.last_vks);
    s.menu.last_vks.extend_from_slice(raw_vks);
    // While listening for Find-by-key-press, capture the next key or mouse button.
    if s.menu.open && s.menu.find_key_listening {
        if s.menu.find_key_wait_release {
            let _ = mouse::take_rebind_mouse_vk();
            if raw_vks.is_empty() {
                s.menu.find_key_wait_release = false;
            }
            s.menu.held = held;
            return true;
        }
        let key_vk = pick_rebind_vk(mouse::take_rebind_mouse_vk(), raw_vks, &[]);
        if let Some(vk) = key_vk {
            s.menu.find_key_listening = false;
            REBIND_ACTIVE.store(false, Ordering::Relaxed);
            mouse::set_capturing_rebind(false);
            s.menu.rebind_swallow = Some((Swallow::start(held, pad_buttons, raw_vks, now), now));
            s.menu.held = held;
            if vk == 0x1B {
                s.menu.note = Some(larp_core::i18n::text("look.controls.find_key_canceled").to_owned());
            } else {
                s.menu.find_vk = Some(vk);
                s.menu.cursor[TAB_CONTROLS] = 0;
                s.menu.top[TAB_CONTROLS] = 0;
                if !classic(s) {
                    super::look::search_changed(s);
                }
                let count = mouse::controls_using_vk(vk).len();
                s.menu.note = Some(larp_core::i18n::format(
                    "look.controls.find_key_results",
                    &[&count, &mouse::vk_name(vk)],
                ));
            }
            show(s);
        }
        return true;
    }

    // While listening for a keybind press, capture the next keyboard key.
    if s.menu.open
        && let Some(mut rb) = s.menu.rebind
    {
        if rb.wait_release {
            let _ = mouse::take_rebind_mouse_vk();
            if (held & CONFIRM) == 0 && raw_vks.is_empty() {
                rb.wait_release = false;
                s.menu.rebind = Some(rb);
            }
            s.menu.held = held;
            return true;
        }
        // Prefer a side/middle mouse button click or non-modifier keyboard key
        // if multiple keys are held at once, while still allowing standalone
        // Shift / Ctrl / Alt bindings.
        let meta = mouse::CONTROLS[rb.control_idx];
        let reserved = reserved_hotkeys(meta.key);
        let reserved_vks: Vec<u8> = reserved.iter().map(|&(vk, _)| vk).collect();
        let key_vk = pick_rebind_vk(mouse::take_rebind_mouse_vk(), raw_vks, &reserved_vks);
        if key_vk.is_none()
            && let Some(&(vk, owner)) = reserved.iter().find(|&&(r, _)| {
                raw_vks.iter().any(|&k| mouse::vk_matches(r, k)) && !prev_vks.iter().any(|&k| mouse::vk_matches(r, k))
            })
        {
            let vk_text = mouse::vk_name(vk);
            s.menu.note = Some(match owner {
                "menu_nav" => larp_core::i18n::format("look.rebind.reserved_nav", &[&vk_text]),
                "mod_menu" => larp_core::i18n::format("look.rebind.reserved_mod_menu", &[&vk_text]),
                _ => larp_core::i18n::format("look.rebind.reserved_hotkey", &[&vk_text, &control_label(owner)]),
            });
            s.menu.held = held;
            show(s);
            return true;
        }
        let pressed = match rebind_step(&mut rb.deciding, key_vk, raw_vks, now) {
            RebindStep::Wait if held & BACK != 0 && pad_buttons != 0 && raw_vks.is_empty() => RebindStep::Cancel,
            RebindStep::Wait => {
                s.menu.rebind = Some(rb);
                s.menu.held = held;
                return true;
            }
            pressed => pressed,
        };
        s.menu.rebind = None;
        mouse::set_capturing_rebind(false);
        s.menu.rebind_swallow = Some((Swallow::start(held, pad_buttons, raw_vks, now), now));
        s.menu.held = held;
        match pressed {
            RebindStep::Wait | RebindStep::Cancel => s.menu.note = Some(larp_core::i18n::text("look.rebind.canceled").to_owned()),
            RebindStep::Clear => save_keys(s, rb.control_idx, mouse::Edit::Clear),
            RebindStep::Bind(vk) => match mouse::refuses(meta.key, vk) {
                Some(why) => {
                    s.menu.note = Some(larp_core::i18n::format(
                        "look.rebind.refused",
                        &[&mouse::vk_name(vk), &mouse::control_label(&meta), &why],
                    ));
                }
                None => {
                    save_keys(s, rb.control_idx, if rb.add { mouse::Edit::Add(vk) } else { mouse::Edit::Set(vk) });
                }
            },
        }
        show(s);
        return true;
    }

    let mut notches = mouse::take_menu_wheel();
    if s.menu.open
        && let Some((sw, seen)) = &mut s.menu.rebind_swallow
    {
        if sw.active(held, pad_buttons, raw_vks, now) {
            *seen = now;
            s.menu.held = held;
            return true;
        }
        if notches != 0 {
            *seen = now;
            notches = 0;
        }
        if now - *seen >= SETTLE {
            s.menu.rebind_swallow = None;
        }
        REBIND_ACTIVE.store(false, Ordering::Relaxed);
    }

    let mut pressed = held & !s.menu.held;
    s.menu.held = held;
    let fresh: Vec<u8> = raw_vks.iter().copied().filter(|vk| !prev_vks.contains(vk)).collect();
    if s.menu.search.typing {
        // A pad has no letters: its buttons are the menu's again.
        s.menu.search.typing = pad_buttons == 0;
        if fresh.iter().any(|&vk| !pointer::typed(vk, raw_vks).is_empty()) {
            pressed &= !(TOGGLE | FIRST_PERSON);
        }
    }
    if pressed & FIRST_PERSON != 0
        && let Some(o) = s.opts.iter().position(|o| o.def.target == Target::FirstPerson)
    {
        // Its choices are off, on.
        change(s, o, Some(usize::from(!crate::firstperson::on())));
        if s.menu.open {
            show(s);
        }
    }
    if pressed & TOGGLE != 0 {
        s.menu.look.hovered_row = None;
        pointer::clear_hover();
        if s.menu.open {
            close(s);
        } else {
            s.menu.open = true;
            super::set_menu_open(true);
            let _ = (mouse::take_menu_wheel(), pointer::take(), pointer::take_scroll());
            pointer::clear_scroll_drag();
            s.menu.swallow = None;
            show(s);
        }
        return true;
    }
    if !s.menu.open {
        let snapshot = s.menu.swallow.as_ref().map(|sw| (sw.actions, sw.pad_buttons));
        let (block, expired_while_held) = post_close_step(&mut s.menu.swallow, held, pad_buttons, raw_vks, now);
        if expired_while_held && let Some((actions, sw_pad)) = snapshot {
            tracing::warn!(
                actions = held & actions,
                pad_buttons = pad_buttons & sw_pad,
                "settings menu: post-close input swallow expired after {} ms with closing input still held",
                SWALLOW_MAX.as_millis()
            );
        }
        return block;
    }
    let clicks = pointer::take();
    let clicked = !clicks.is_empty();
    if clicked {
        s.menu.look.pad = false;
        s.menu.look.hovered_row = None;
    }
    let mut hover_changed = false;
    if let Some(hovered) = pointer::poll_hover_row()
        && s.menu.look.hovered_row != hovered
    {
        s.menu.look.hovered_row = hovered;
        hover_changed = true;
    }
    for (kind, at) in clicks {
        click(s, kind, pointer::hit(at));
        if !s.menu.open {
            return true;
        }
        show(s);
        if s.menu.rebind.is_some() {
            return true;
        }
    }
    let dragged = if let Some(frac) = pointer::take_scroll() {
        scroll_to(s, frac);
        true
    } else {
        false
    };
    if pressed & SEARCH != 0 {
        s.menu.look.hovered_row = None;
        pointer::clear_hover();
        if s.menu.search.active() {
            leave_search(s);
        } else {
            (s.menu.search.typing, s.menu.edit, s.menu.look.choosing) = (true, None, None);
        }
        show(s);
        return true;
    }
    if s.menu.search.typing {
        if pressed & BACK != 0 {
            s.menu.search.typing = false;
            show(s);
            return true;
        }
        s.menu.repeat = None;
        if s.menu.search.type_keys(&fresh, raw_vks) {
            search_changed(s);
        }
        if !fresh.is_empty() || dragged || hover_changed {
            show(s);
        }
        if notches == 0 {
            return true;
        }
    } else if raw_vks.iter().any(|vk| matches!(vk, 0x11 | 0xA2 | 0xA3)) {
        if fresh.contains(&b'F') {
            (s.menu.search.typing, s.menu.edit, s.menu.look.choosing) = (true, None, None);
            show(s);
            return true;
        }
        if fresh.contains(&b'Z') {
            trigger_undo(s);
            show(s);
            return true;
        }
        if fresh.contains(&b'K') {
            start_find_key(s);
            show(s);
            return true;
        }
        if fresh.contains(&b'G') {
            trigger_jump_source(s);
            show(s);
            return true;
        }
        if fresh.contains(&b'R') {
            trigger_reset_category(s);
            show(s);
            return true;
        }
    }
    if s.menu.num_edit.is_some() {
        s.menu.repeat = None;
        let mut changed = false;
        for &vk in &fresh {
            if vk == 0x1B {
                s.menu.num_edit = None;
                s.menu.note = Some(larp_core::i18n::text("look.controls.canceled").to_owned());
                changed = true;
                break;
            } else if vk == 0x0D {
                if let Some(ne) = s.menu.num_edit.take() {
                    commit_num_edit(s, ne);
                }
                changed = true;
                break;
            } else if vk == 0x08 {
                if let Some(ne) = &mut s.menu.num_edit {
                    ne.text.pop();
                    changed = true;
                }
            } else if let Some(ch) = num_char_of_vk(vk)
                && let Some(ne) = &mut s.menu.num_edit
                && ne.text.len() < 8
                && (ch != '.' || !ne.text.contains('.'))
            {
                ne.text.push(ch);
                changed = true;
            }
        }
        if !changed && pressed & BACK != 0 {
            s.menu.num_edit = None;
            s.menu.note = Some(larp_core::i18n::text("look.controls.canceled").to_owned());
            changed = true;
        }
        if changed || dragged {
            show(s);
        }
        return true;
    }
    if !s.menu.search.typing
        && !raw_vks.iter().any(|vk| matches!(vk, 0x11 | 0xA2 | 0xA3))
        && let Some(ch) = fresh.iter().copied().find_map(num_char_of_vk)
        && let Some((key, label)) = selected_float_option(s)
        && let Some((min, max)) = mouse::float_option_range(key)
    {
        s.menu.edit = None;
        s.menu.look.choosing = None;
        s.menu.repeat = None;
        s.menu.num_edit = Some(NumEdit { key, label, text: ch.to_string(), min, max });
        s.menu.note = Some(larp_core::i18n::format("look.controls.num_prompt", &[&min, &max]));
        show(s);
        return true;
    }
    let mut act = if s.menu.search.typing { 0 } else { pressed };
    match s.menu.repeat {
        _ if pressed & DIRECTIONS != 0 => {
            let d = pressed & DIRECTIONS;
            s.menu.repeat = Some((d & d.wrapping_neg(), now + REPEAT_AFTER));
        }
        Some((d, _)) if held & d == 0 => s.menu.repeat = None,
        Some((d @ (LEFT | RIGHT), _)) if !classic(s) && super::look::on_keys(s) => s.menu.repeat = Some((d, now + REPEAT_AFTER)),
        Some((d, at)) if now >= at => {
            act |= d;
            s.menu.repeat = Some((d, now + REPEAT_EVERY));
        }
        _ => {}
    }
    if act != 0 && s.menu.armed_edit.is_some() && act != s.menu.armed_act {
        s.menu.armed_edit = None;
        s.menu.note = None;
        show(s);
        return true;
    }
    if act != 0 {
        s.menu.look.hovered_row = None;
        pointer::clear_hover();
        if act & BACK != 0 { back(s) } else { act_on(s, act) }
        s.menu.armed_act = act;
    }
    if s.menu.open {
        scroll(s, notches);
        if act != 0 || notches != 0 || clicked || dragged || hover_changed {
            show(s);
        }
    }
    true
}

fn page_len(s: &State) -> usize {
    if s.menu.page == TAB_CONTROLS { control_rows(s).len() } else { on_page(s, s.menu.page).len() }
}

fn scroll(s: &mut State, notches: i32) {
    if notches == 0 {
        return;
    }
    if !classic(s) {
        super::look::scroll_by(s, notches);
        return;
    }
    let max_top = page_len(s).saturating_sub(visible_rows(s));
    let top = &mut s.menu.top[s.menu.page];
    *top = (*top).min(max_top);
    let delta = notches.unsigned_abs() as usize * SCROLL_STEP;
    if notches > 0 {
        *top = top.saturating_sub(delta);
    } else {
        *top = top.saturating_add(delta).min(max_top);
    }
}

pub(super) fn scroll_to(s: &mut State, frac: f32) {
    if !classic(s) {
        super::look::scroll_to(s, frac);
        return;
    }
    let max_top = page_len(s).saturating_sub(visible_rows(s));
    s.menu.top[s.menu.page] = (frac.clamp(0.0, 1.0) * max_top as f32).round() as usize;
}

#[cfg(test)]
pub(super) fn top_at(s: &State) -> usize {
    s.menu.top[s.menu.page]
}

/// The row the cursor is on.
fn row_at(s: &State) -> usize {
    if classic(s) { s.menu.cursor[s.menu.page] } else { s.menu.look.row_at() }
}

pub(super) fn close(s: &mut State) {
    if s.menu.search.active() {
        leave_search(s);
    }
    s.menu.search = pointer::Search::default();
    s.menu.open = false;
    s.menu.look.choosing = None;
    super::set_menu_open(false);
    s.menu.edit = None;
    s.menu.rebind = None;
    s.menu.armed_edit = None;
    s.menu.rebind_swallow = None;
    s.menu.find_key_listening = false;
    s.menu.find_key_wait_release = false;
    let had_find = s.menu.find_vk.take().is_some();
    if had_find && !classic(s) {
        super::look::search_changed(s);
    }
    s.menu.num_edit = None;
    s.menu.controls_cat_focus = false;
    s.menu.armed_reset_cat = None;
    REBIND_ACTIVE.store(false, Ordering::Relaxed);
    mouse::set_capturing_rebind(false);
    s.menu.repeat = None;
    s.menu.note = None;
    pointer::clear_scroll_drag();
    s.menu.swallow = Some(Swallow::start(
        s.menu.held,
        s.menu.last_pad_buttons,
        &s.menu.last_vks,
        Instant::now(),
    ));
    PREVIEW_PEEK.store(false, Ordering::Release);
    overlay::hide();
}

fn keep_cursor_in_view(s: &mut State) {
    let page = s.menu.page;
    let vis = visible_rows(s);
    let at = s.menu.cursor[page];
    let top = &mut s.menu.top[page];
    if at < *top {
        *top = at;
    } else if at >= *top + vis {
        *top = at + 1 - vis;
    }
}

fn act_on(s: &mut State, act: u32) {
    if !classic(s) {
        super::look::act_on(s, act);
        return;
    }
    let page = s.menu.page;
    if page == TAB_CONTROLS {
        act_on_controls(s, act);
        return;
    }
    let list = on_page(s, page);
    let at = s.menu.cursor[page].min(list.len().saturating_sub(1));
    let Some(&o) = list.get(at) else { return turn_page(s, act) };
    s.menu.note = None;
    if o == STYLE_ROW && act & CONFIRM != 0 {
        switch_style(s);
        return;
    }
    if o == TEXT_ROW && act & CONFIRM != 0 {
        super::look::step_text_size(s, false);
        return;
    }
    if let Some(e) = s.menu.edit.filter(|_| o < TEXT_ROW) {
        let n = s.opts[o].choice_count() + 1;
        if act & (UP | LEFT) != 0 {
            s.menu.edit = Some((e + n - 1) % n);
        } else if act & (DOWN | RIGHT) != 0 {
            s.menu.edit = Some((e + 1) % n);
        } else if act & CONFIRM != 0 {
            s.menu.edit = None;
            change(s, o, pick(e));
        } else if act & BACK != 0 {
            s.menu.edit = None;
        }
        return;
    }
    if act & UP != 0 {
        s.menu.cursor[page] = (at + list.len() - 1) % list.len();
    } else if act & DOWN != 0 {
        s.menu.cursor[page] = (at + 1) % list.len();
    } else if act & (LEFT | PREV_PAGE | PREV_SECTION) != 0 {
        s.menu.page = (page + PAGE_COUNT - 1) % PAGE_COUNT;
    } else if act & (RIGHT | NEXT_PAGE | NEXT_SECTION) != 0 {
        s.menu.page = (page + 1) % PAGE_COUNT;
    } else if act & CONFIRM != 0 && o < TEXT_ROW {
        match s.opts[o].def.env.filter(|_| s.opts[o].is_env_locked()) {
            Some(var) => {
                s.menu.note = Some(larp_core::i18n::format("menu.note.fixed_by_env", &[&var]));
            }
            None => s.menu.edit = Some(index(s.opts[o].wanted).min(s.opts[o].choice_count())),
        }
    } else if act & BACK != 0 {
        close(s);
        return;
    }
    keep_cursor_in_view(s);
}

/// The tab before or after, where there is no row to act on.
fn turn_page(s: &mut State, act: u32) {
    if act & (LEFT | PREV_PAGE) != 0 {
        s.menu.page = (s.menu.page + PAGE_COUNT - 1) % PAGE_COUNT;
    } else if act & (RIGHT | NEXT_PAGE) != 0 {
        s.menu.page = (s.menu.page + 1) % PAGE_COUNT;
    } else if act & BACK != 0 {
        close(s);
    }
}

/// Begins live key/mouse-button rebinding for `mouse::CONTROLS[control_idx]`.
fn start_rebind(s: &mut State, control_idx: usize, add: bool) {
    REBIND_ACTIVE.store(true, Ordering::Relaxed);
    mouse::set_capturing_rebind(true);
    s.menu.rebind = Some(Rebind {
        control_idx,
        add,
        wait_release: true,
        deciding: None,
    });
    s.menu.note = Some(larp_core::i18n::text("look.rebind.listening").to_owned());
}

/// Active rebinding control index, if the menu is currently listening for a press.
pub(super) fn rebinding_control(s: &State) -> Option<usize> {
    s.menu.rebind.map(|rb| rb.control_idx)
}

/// Opens the classic panel with the cursor on control `key`.
#[cfg(test)]
pub(super) fn open_controls_at(s: &mut State, key: &str) {
    s.menu.force_classic = true;
    s.menu.open = true;
    s.menu.page = TAB_CONTROLS;
    let idx = mouse::CONTROLS.iter().position(|m| m.key == key).unwrap();
    s.menu.controls_cat = category_of_row(ControlRow::Bind(idx));
    let at = control_rows(s).iter().position(|&r| r == ControlRow::Bind(idx));
    s.menu.cursor[TAB_CONTROLS] = at.unwrap();
    s.menu.top[TAB_CONTROLS] = 0;
}

/// Shows every row of every tab of the classic panel.
#[cfg(test)]
pub(super) fn go_over_classic(s: &mut State) {
    let was = s.menu.force_classic;
    s.menu.force_classic = true;
    for page in 0..PAGE_COUNT {
        s.menu.page = page;
        if page == TAB_CONTROLS {
            for cat in 0..CONTROLS_CATEGORIES {
                select_controls_category(s, cat);
                let rows = control_rows(s).len();
                for at in 0..rows {
                    s.menu.cursor[page] = at;
                    keep_cursor_in_view(s);
                    show_classic(s);
                }
            }
            continue;
        }
        let rows = on_page(s, page).len();
        for at in 0..rows {
            s.menu.cursor[page] = at;
            keep_cursor_in_view(s);
            show_classic(s);
        }
    }
    s.menu.force_classic = was;
}

#[cfg(test)]
pub(super) fn shown(s: &State) -> bool {
    s.menu.open
}

/// The names of the rows of the `Controls` tab as shown.
#[cfg(test)]
pub(super) fn control_labels(s: &State) -> Vec<String> {
    control_rows(s).into_iter().map(|row| control_row_info(row).0.to_owned()).collect()
}

/// The page and the row the cursor is on.
#[cfg(test)]
pub(super) fn place(s: &State) -> (usize, usize) {
    (s.menu.page, s.menu.cursor[s.menu.page])
}

fn control_choice_count(row: ControlRow) -> usize {
    match row {
        ControlRow::Enabled
        | ControlRow::MouseCamera
        | ControlRow::InvertY
        | ControlRow::WheelInvert
        | ControlRow::ScopeZoom
        | ControlRow::KeyboardDriving
        | ControlRow::MenuControls
        | ControlRow::WeaponWheelMouse
        | ControlRow::WheelScrollReverse => 2,
        ControlRow::VehicleAutoCenter | ControlRow::ResetDefaults => 3,
        ControlRow::AdoptSharedUi => 2,
        ControlRow::Profile => mouse::Profile::ALL.len(),
        ControlRow::KeyboardLayout => 4,
        ControlRow::Sensitivity => SENS_STEPS.len(),
        ControlRow::Start(i) => super::extra::STARTS[i].values.len(),
        ControlRow::Bind(_) | ControlRow::Section(_) => 0,
    }
}

fn control_current_edit_idx(s: &State, row: ControlRow) -> usize {
    match row {
        ControlRow::Start(i) => super::extra::current(s, i),
        ControlRow::Profile => mouse::Profile::ALL
            .iter()
            .position(|&p| p == mouse::profile())
            .unwrap_or(0),
        ControlRow::Enabled => usize::from(mouse::live_enabled()),
        ControlRow::MouseCamera => usize::from(mouse::mouse_camera_direct()),
        ControlRow::Sensitivity => nearest_sens_idx(mouse::look_sensitivity()),
        ControlRow::InvertY => usize::from(mouse::look_invert_y()),
        ControlRow::WheelInvert => usize::from(mouse::wheel_invert()),
        ControlRow::ScopeZoom => usize::from(mouse::scope_wheel_zoom()),
        ControlRow::KeyboardLayout => mouse::keyboard_layout() as usize,
        ControlRow::KeyboardDriving => usize::from(mouse::keyboard_driving_wanted()),
        ControlRow::MenuControls => usize::from(mouse::menu_controls()),
        ControlRow::WeaponWheelMouse => usize::from(mouse::weapon_wheel_mouse()),
        ControlRow::WheelScrollReverse => usize::from(mouse::wheel_scroll_reverse()),
        ControlRow::VehicleAutoCenter => match mouse::vehicle_auto_center_mode() {
            mouse::AutoCenterMode::Off => 0,
            mouse::AutoCenterMode::Auto => 1,
            mouse::AutoCenterMode::On => 2,
        },
        ControlRow::ResetDefaults => 0, // 0 = cancel, 1 = Standard, 2 = Standard FPS
        ControlRow::AdoptSharedUi => 0, // 0 = cancel, 1 = apply
        ControlRow::Bind(_) | ControlRow::Section(_) => 0,
    }
}

fn control_edit_choice_text(row: ControlRow, idx: usize) -> String {
    match row {
        ControlRow::Profile => mouse::Profile::ALL[idx.min(mouse::Profile::ALL.len() - 1)]
            .label()
            .to_owned(),
        ControlRow::Enabled
        | ControlRow::InvertY
        | ControlRow::WheelInvert
        | ControlRow::ScopeZoom
        | ControlRow::KeyboardDriving
        | ControlRow::MenuControls
        | ControlRow::WeaponWheelMouse
        | ControlRow::WheelScrollReverse => {
            larp_core::i18n::text(if idx == 0 { "menu.choice.off" } else { "menu.choice.on" }).to_owned()
        }
        ControlRow::KeyboardLayout => match idx {
            1 => "QWERTY".to_owned(),
            2 => "AZERTY".to_owned(),
            3 => "QWERTZ".to_owned(),
            _ => larp_core::i18n::text("look.keyboard_layout.auto").to_owned(),
        },
        ControlRow::MouseCamera => {
            larp_core::i18n::text(if idx == 0 { "look.mouse_camera.stick" } else { "look.mouse_camera.direct" }).to_owned()
        }
        ControlRow::VehicleAutoCenter => match idx {
            0 => larp_core::i18n::text("menu.choice.off").to_owned(),
            1 => larp_core::i18n::text("menu.choice.auto").to_owned(),
            _ => larp_core::i18n::text("menu.choice.on").to_owned(),
        },
        ControlRow::Sensitivity => format!("{:.2}", SENS_STEPS[idx.min(SENS_STEPS.len() - 1)]),
        ControlRow::ResetDefaults => match idx {
            1 => "Modern PC".to_owned(),
            2 => "Standard FPS".to_owned(),
            _ => larp_core::i18n::text("look.controls.action.cancel").to_owned(),
        },
        ControlRow::AdoptSharedUi => {
            larp_core::i18n::text(if idx == 1 { "look.controls.action.apply" } else { "look.controls.action.cancel" }).to_owned()
        }
        ControlRow::Start(i) => super::extra::name(super::extra::STARTS[i].values[idx].1).to_owned(),
        ControlRow::Bind(_) | ControlRow::Section(_) => String::new(),
    }
}

fn apply_control_edit(s: &mut State, row: ControlRow, idx: usize) {
    let on_off = |on: bool| larp_core::i18n::text(if on { "menu.choice.on" } else { "menu.choice.off" });
    let arrow = |label_key: &str, val: &str, p: &std::path::Path| {
        format!(
            "{} -> {val} ({})",
            larp_core::i18n::text(label_key),
            p.file_name().unwrap_or_default().to_string_lossy()
        )
    };
    let res = match row {
        ControlRow::Profile => {
            let p = mouse::Profile::ALL[idx.min(mouse::Profile::ALL.len() - 1)];
            if p == mouse::profile() {
                return;
            }
            mouse::set_profile(p).map(|path| {
                let file = path.file_name().unwrap_or_default().to_string_lossy();
                let key = if p == mouse::Profile::Custom {
                    "look.controls.preset_restored_custom"
                } else {
                    "look.controls.preset_saved_custom_kept"
                };
                larp_core::i18n::format(key, &[&p.label(), &file])
            })
        }
        ControlRow::Enabled => {
            let on = idx != 0;
            s.sync.record("controls", if on { "mnk" } else { "pad" });
            mouse::set_live_enabled(on).map(|p| arrow("look.controls.mnk_toggle.label", on_off(on), &p))
        }
        ControlRow::MouseCamera => {
            let direct = idx != 0;
            s.sync
                .record("mouse_camera", if direct { "direct" } else { "stick" });
            mouse::set_mouse_camera_direct(direct).map(|p| {
                let val = larp_core::i18n::text(if direct { "look.mouse_camera.direct" } else { "look.mouse_camera.stick" });
                let file = p.file_name().unwrap_or_default().to_string_lossy();
                larp_core::i18n::format(
                    "look.controls.changed_restart",
                    &[&larp_core::i18n::text("look.start.mouse_camera.label"), &val, &file],
                )
            })
        }
        ControlRow::Sensitivity => {
            let sens = SENS_STEPS[idx.min(SENS_STEPS.len() - 1)];
            let val = format!("{sens:.2}");
            s.sync.record("sensitivity", &val);
            mouse::set_sensitivity(sens).map(|p| arrow("look.start.sensitivity.label", &val, &p))
        }
        ControlRow::InvertY => {
            let on = idx != 0;
            s.sync.record("invert_y", if on { "1" } else { "0" });
            mouse::set_invert_y(on).map(|p| arrow("look.start.invert_y.label", on_off(on), &p))
        }
        ControlRow::WheelInvert => {
            let on = idx != 0;
            s.sync.record("wheel_invert", if on { "1" } else { "0" });
            mouse::set_wheel_invert(on).map(|p| arrow("look.start.wheel_invert.label", on_off(on), &p))
        }
        ControlRow::ScopeZoom => {
            let on = idx != 0;
            s.sync.record("scroll_scope_zoom", if on { "1" } else { "0" });
            mouse::set_scope_wheel_zoom(on).map(|p| arrow("look.start.scroll_scope_zoom.label", on_off(on), &p))
        }
        ControlRow::KeyboardDriving => {
            let on = idx != 0;
            s.sync.record("keyboard_driving", if on { "1" } else { "0" });
            mouse::set_keyboard_driving(on).map(|p| arrow("look.start.keyboard_driving.label", on_off(on), &p))
        }
        ControlRow::KeyboardLayout => {
            let layout = match idx {
                1 => mouse::KeyboardLayout::Qwerty,
                2 => mouse::KeyboardLayout::Azerty,
                3 => mouse::KeyboardLayout::Qwertz,
                _ => mouse::KeyboardLayout::Auto,
            };
            let shown = match layout {
                mouse::KeyboardLayout::Auto => larp_core::i18n::text("look.keyboard_layout.auto"),
                mouse::KeyboardLayout::Qwerty => "QWERTY",
                mouse::KeyboardLayout::Azerty => "AZERTY",
                mouse::KeyboardLayout::Qwertz => "QWERTZ",
            };
            s.sync.record("keyboard_layout", layout.as_str());
            mouse::set_keyboard_layout(layout).map(|p| arrow("look.start.keyboard_layout.label", shown, &p))
        }
        ControlRow::MenuControls => {
            let on = idx != 0;
            s.sync.record("menu_controls", if on { "1" } else { "0" });
            mouse::set_menu_controls(on).map(|p| arrow("look.start.menu_controls.label", on_off(on), &p))
        }
        ControlRow::WeaponWheelMouse => {
            let on = idx != 0;
            s.sync.record("weapon_wheel_mouse", if on { "1" } else { "0" });
            mouse::set_weapon_wheel_mouse(on).map(|p| arrow("look.start.weapon_wheel_mouse.label", on_off(on), &p))
        }
        ControlRow::WheelScrollReverse => {
            let on = idx != 0;
            s.sync.record("wheel_scroll_reverse", if on { "1" } else { "0" });
            mouse::set_wheel_scroll_reverse(on).map(|p| arrow("look.start.wheel_scroll_reverse.label", on_off(on), &p))
        }
        ControlRow::VehicleAutoCenter => {
            let (mode, shown_key) = match idx {
                0 => (mouse::AutoCenterMode::Off, "menu.choice.off"),
                1 => (mouse::AutoCenterMode::Auto, "menu.choice.auto"),
                _ => (mouse::AutoCenterMode::On, "menu.choice.on"),
            };
            s.sync.record("vehicle_auto_center", mode.ini_value());
            mouse::set_vehicle_auto_center_mode(mode)
                .map(|p| arrow("look.start.vehicle_auto_center.label", larp_core::i18n::text(shown_key), &p))
        }
        ControlRow::ResetDefaults => match idx {
            1 => {
                let r = mouse::reset_defaults().map(|p| {
                    let file = p.file_name().unwrap_or_default().to_string_lossy();
                    larp_core::i18n::format("look.controls.reset_modern_saved", &[&file])
                });
                if r.is_ok() {
                    s.sync.record("sensitivity", "1.00");
                    s.sync.record("invert_y", "0");
                    s.sync.record("wheel_invert", "0");
                    s.sync.record("scroll_scope_zoom", "1");
                    s.sync.record("keyboard_layout", "auto");
                    s.sync.record("vehicle_auto_center", "auto");
                }
                r
            }
            2 => {
                // It becomes the Custom setup, so one kept is asked about first.
                const ASKED: (usize, KeyEdit) = (usize::MAX, KeyEdit::Default);
                if mouse::edit_replaces_custom() && s.menu.armed_edit != Some(ASKED) {
                    (s.menu.armed_edit, s.menu.edit) = (Some(ASKED), Some(idx));
                    s.menu.note = Some(larp_core::i18n::text("look.rebind.replaces_custom").to_owned());
                    return;
                }
                s.menu.armed_edit = None;
                let r = mouse::reset_standard_fps().map(|p| {
                    let file = p.file_name().unwrap_or_default().to_string_lossy();
                    larp_core::i18n::format("look.controls.reset_fps_saved", &[&file])
                });
                if r.is_ok() {
                    s.sync.record("sensitivity", "1.00");
                    s.sync.record("invert_y", "0");
                    s.sync.record("wheel_invert", "0");
                    s.sync.record("scroll_scope_zoom", "1");
                    s.sync.record("keyboard_layout", "auto");
                    s.sync.record("vehicle_auto_center", "auto");
                }
                r
            }
            _ => return,
        },
        ControlRow::AdoptSharedUi => {
            if idx != 1 {
                return;
            }
            adopt_shared_ui_with_confirm(s, Some(idx));
            return;
        }
        ControlRow::Start(i) => {
            super::extra::set(s, i, idx);
            if s.menu.note.is_none() {
                s.menu.note = Some(format!("{} -> {}", super::extra::text_of(i, "label"), super::extra::number_shown(i)));
            }
            return;
        }
        ControlRow::Bind(_) | ControlRow::Section(_) => return,
    };
    match res {
        Ok(msg) => {
            println!("controls       menu: {msg}");
            s.menu.note = Some(msg);
        }
        Err(e) => {
            s.menu.note = Some(larp_core::i18n::format("look.controls.change_save_failed", &[&e]));
        }
    }
}

fn act_on_controls(s: &mut State, act: u32) {
    let sidebar = controls_sidebar(s);
    if !sidebar {
        s.menu.controls_cat_focus = false;
    }
    let rows = control_rows(s);
    s.menu.note = None;

    if sidebar && s.menu.controls_cat_focus && s.menu.edit.is_none() {
        if act & (UP | PREV_SECTION) != 0 {
            let next = (s.menu.controls_cat + CONTROLS_CATEGORIES - 1) % CONTROLS_CATEGORIES;
            select_controls_category(s, next);
            s.menu.controls_cat_focus = true;
        } else if act & (DOWN | NEXT_SECTION) != 0 {
            let next = (s.menu.controls_cat + 1) % CONTROLS_CATEGORIES;
            select_controls_category(s, next);
            s.menu.controls_cat_focus = true;
        } else if act & (RIGHT | CONFIRM) != 0 {
            if !rows.is_empty() {
                s.menu.controls_cat_focus = false;
            }
        } else if act & PREV_PAGE != 0 {
            s.menu.controls_cat_focus = false;
            s.menu.page = (TAB_CONTROLS + PAGE_COUNT - 1) % PAGE_COUNT;
        } else if act & NEXT_PAGE != 0 {
            s.menu.controls_cat_focus = false;
            s.menu.page = (TAB_CONTROLS + 1) % PAGE_COUNT;
        } else if act & BACK != 0 {
            close(s);
        }
        return;
    }

    if sidebar && s.menu.edit.is_none() && act & LEFT != 0 {
        s.menu.controls_cat_focus = true;
        return;
    }

    let at = s.menu.cursor[TAB_CONTROLS].min(rows.len().saturating_sub(1));
    let Some(&cur) = rows.get(at) else { return turn_page(s, act) };

    if let Some(e) = s.menu.edit {
        let n = control_choice_count(cur);
        if act & (UP | LEFT) != 0 {
            s.menu.edit = Some((e + n - 1) % n);
        } else if act & (DOWN | RIGHT) != 0 {
            s.menu.edit = Some((e + 1) % n);
        } else if act & CONFIRM != 0 {
            s.menu.edit = None;
            apply_control_edit(s, cur, e);
        } else if act & BACK != 0 {
            s.menu.edit = None;
        }
        return;
    }

    let is_heading = |i: usize| matches!(rows[i], ControlRow::Section(_));
    if act & UP != 0 {
        s.menu.cursor[TAB_CONTROLS] = (at + rows.len() - 1) % rows.len();
    } else if act & DOWN != 0 {
        s.menu.cursor[TAB_CONTROLS] = (at + 1) % rows.len();
    } else if act & (PREV_SECTION | NEXT_SECTION) != 0 {
        if !s.menu.search.active() && s.menu.find_vk.is_none() {
            let next = if act & NEXT_SECTION != 0 {
                (s.menu.controls_cat + 1) % CONTROLS_CATEGORIES
            } else {
                (s.menu.controls_cat + CONTROLS_CATEGORIES - 1) % CONTROLS_CATEGORIES
            };
            select_controls_category(s, next);
            return;
        }
        let firsts: Vec<usize> = (0..rows.len()).filter(|&i| i == 0 || is_heading(i)).collect();
        s.menu.cursor[TAB_CONTROLS] = other_section(&firsts, at, act & NEXT_SECTION != 0);
    } else if let ControlRow::Section(group) = cur
        && act & (CONFIRM | RESET) != 0
    {
        // Everything found is shown.
        if s.menu.search.active() {
            return;
        }
        if act & CONFIRM != 0 { pointer::fold(s, group.title_key()) } else { fold_all_controls(s) }
    } else if let ControlRow::Bind(i) = cur
        && let Some(what) = KeyEdit::of(act).or((act & RESET_ALL != 0).then_some(KeyEdit::Add))
    {
        edit_keys(s, i, what);
    } else if act & PREV_PAGE != 0 || (!sidebar && act & LEFT != 0) {
        s.menu.page = (TAB_CONTROLS + PAGE_COUNT - 1) % PAGE_COUNT;
    } else if act & NEXT_PAGE != 0 || (!sidebar && act & RIGHT != 0) {
        s.menu.page = (TAB_CONTROLS + 1) % PAGE_COUNT;
    } else if act & CONFIRM != 0 {
        match control_locked(cur) {
            Some(why) => s.menu.note = Some(why),
            None => s.menu.edit = Some(control_current_edit_idx(s, cur)),
        }
    } else if act & BACK != 0 {
        close(s);
        return;
    }
    keep_cursor_in_view(s);
    // A section's first row comes with its heading.
    let at = s.menu.cursor[TAB_CONTROLS];
    if at > 0 && is_heading(at - 1) && s.menu.top[TAB_CONTROLS] == at {
        s.menu.top[TAB_CONTROLS] = at - 1;
    }
}

/// From row `at`, the heading of the section after (`forward`) or its own or
/// the one before; `firsts` are the sections' headings.
pub(super) fn other_section(firsts: &[usize], at: usize, forward: bool) -> usize {
    let found = if forward { firsts.iter().find(|&&f| f > at) } else { firsts.iter().rev().find(|&&f| f < at) };
    let wrapped = if forward { firsts.first() } else { firsts.last() };
    found.or(wrapped).copied().unwrap_or(at)
}

/// The file's value of option `o` becomes `to`: written to the file at
/// once, and given to the title at once or at the next start.
pub(super) fn change(s: &mut State, o: usize, to: Pick) {
    let opt = &mut s.opts[o];
    if opt.wanted == to && opt.env.is_none() {
        return;
    }
    let was = opt
        .env
        .as_ref()
        .map_or_else(|| opt.text(opt.wanted), |(t, _)| t.clone());
    let def = opt.def;
    opt.env = None;
    opt.wanted = to;
    let text = to.map_or("default", |i| def.choices[i].text);
    s.file.set(def.key, text, def.page);
    s.sync.record(def.key, text);
    let saved = match save(&s.path, &s.file.text()) {
        Ok(()) => format!("written to {}", s.path.display()),
        Err(e) => format!("not written to {} ({e})", s.path.display()),
    };
    let opt = &mut s.opts[o];
    let when = match opt.when(s.live) {
        w @ (When::Now | When::Reset) if !def.target.in_block() => {
            opt.running = to;
            super::ours(def.target, to.map(|i| def.choices[i].value));
            if w == When::Now {
                "at once, by the layer"
            } else {
                "at the title's frame reset, which the layer asks for"
            }
            .to_owned()
        }
        w @ (When::Now | When::Reset) => {
            opt.queued = Some(to);
            QUEUED.store(true, std::sync::atomic::Ordering::Release);
            if w == When::Now {
                "at once"
            } else {
                "at once, by the title's frame reset"
            }
            .to_owned()
        }
        When::Start(why) => format!("at the next start ({why})"),
    };
    println!(
        "settings       menu: {} {} -> {}, {when}; {saved}",
        def.key,
        was,
        opt.text(to)
    );
}

/// Words / characters of `text` in lines of at most `width` display columns.
fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines = vec![String::new()];
    let mut col = 0usize;
    let mut is_first_word = true;
    for word in text.split_whitespace() {
        let word_w = larp_core::i18n::display_width(word);
        let need_space = usize::from(!is_first_word && col > 0);
        if col > 0 && col + need_space + word_w <= width {
            let line = lines.last_mut().expect("one line at least");
            if need_space > 0 {
                line.push(' ');
                col += 1;
            }
            line.push_str(word);
            col += word_w;
        } else if word_w <= width {
            if col > 0 {
                lines.push(String::new());
            }
            let line = lines.last_mut().expect("one line at least");
            line.push_str(word);
            col = word_w;
        } else {
            // Long CJK run or unspaced token: break on char boundaries by display width.
            if col > 0 && need_space > 0 {
                let first_cw = word.chars().next().map_or(1, larp_core::i18n::char_width);
                if col + 1 + first_cw <= width {
                    lines.last_mut().expect("one line at least").push(' ');
                    col += 1;
                } else {
                    lines.push(String::new());
                    col = 0;
                }
            }
            for ch in word.chars() {
                let cw = larp_core::i18n::char_width(ch);
                if col > 0 && col + cw > width {
                    lines.push(String::new());
                    col = 0;
                }
                lines.last_mut().expect("one line at least").push(ch);
                col += cw;
            }
        }
        is_first_word = false;
    }
    lines
}

fn span(column: u16, text: impl Into<String>, tone: Tone) -> Span {
    Span {
        column,
        text: text.into(),
        tone,
    }
}

fn row(band: Band, spans: Vec<Span>) -> Row {
    Row { band, spans }
}

fn rule() -> Row {
    row(Band::Rule, Vec::new())
}

fn when_text(when: When) -> (&'static str, Tone) {
    match when {
        When::Now => (larp_core::i18n::text("menu.when.now"), Tone::Now),
        When::Reset => (larp_core::i18n::text("menu.when.reset"), Tone::Now),
        When::Start(_) => (larp_core::i18n::text("menu.when.start"), Tone::Later),
    }
}

pub(super) fn setting_label(def: &larp_game::settings::Setting) -> &str {
    let key = format!("setting.{}.label", def.key);
    larp_core::i18n::lookup(&key).unwrap_or(def.label)
}

pub(super) fn setting_about(def: &larp_game::settings::Setting) -> &str {
    let key = format!("setting.{}.about", def.key);
    larp_core::i18n::lookup(&key).unwrap_or(def.about)
}

/// The row under the title: a framed search input box (plus filter pills on Controls).
fn search_row(s: &State, columns: u16, places: &mut Vec<(Area, Hit)>) -> Row {
    let row_at = 1;
    let typing = s.menu.search.typing;
    let label = larp_core::i18n::text("look.search.label");
    let prefix = format!("{label}: ");
    let prefix_w = larp_core::i18n::display_width(&prefix) as u16;
    let (body, body_tone) = if typing {
        (format!("{}_", s.menu.search.query), Tone::Value)
    } else if s.menu.search.query.is_empty() {
        (larp_core::i18n::text("look.search.start").to_owned(), Tone::Dim)
    } else {
        (s.menu.search.query.clone(), Tone::Value)
    };
    let show_tools = s.menu.page == TAB_CONTROLS && !s.menu.search.active();
    let mut right_edge = columns.saturating_sub(2);
    let mut tool_spans = Vec::new();
    if show_tools {
        let find_label = if let Some(vk) = s.menu.find_vk {
            format!("[{}]", larp_core::i18n::format("look.controls.find_key_active", &[&mouse::vk_name(vk)]))
        } else {
            format!("[{}]", larp_core::i18n::text("look.controls.find_key"))
        };
        let fw = larp_core::i18n::display_width(&find_label) as u16;
        let fx = right_edge.saturating_sub(fw);
        places.push((Area::Cells(row_at, fx, fx + fw), Hit::FindKey));
        tool_spans.push(span(fx, find_label, if s.menu.find_vk.is_some() { Tone::Later } else { Tone::Now }));
        right_edge = fx.saturating_sub(2);
        for (idx, f) in ControlsFilter::ALL.into_iter().enumerate().rev() {
            let active = s.menu.filter == f && s.menu.find_vk.is_none();
            let text = if active { format!("[{}]", f.label()) } else { f.label().to_owned() };
            let w = larp_core::i18n::display_width(&text) as u16;
            let x = right_edge.saturating_sub(w);
            places.push((Area::Cells(row_at, x, x + w), Hit::Filter(idx)));
            tool_spans.push(span(x, text, if active { Tone::Value } else { Tone::Dim }));
            right_edge = x.saturating_sub(2);
        }
    }
    let search_end = if show_tools { right_edge } else { columns };
    let max_body = search_end.saturating_sub(prefix_w + 4);
    let mut spans = vec![
        span(2, prefix, if typing { Tone::Value } else { Tone::Heading }),
        span(2 + prefix_w, fit(&body, max_body), body_tone),
    ];
    spans.extend(tool_spans);
    places.push((Area::Cells(row_at, 0, search_end), Hit::Search));
    row(Band::Search { active: typing }, spans)
}

fn title_row(s: &State, page: usize, columns: u16, places: &mut Vec<(Area, Hit)>) -> Row {
    let mut title = vec![span(1, larp_core::i18n::text("menu.title"), Tone::Heading)];
    let page_names = [
        larp_core::i18n::text("menu.page.picture"),
        larp_core::i18n::text("menu.page.controls"),
        larp_core::i18n::text("menu.page.untested"),
    ];
    let mut tab = 0;
    let page_names = page_names.map(|name| {
        tab += 1;
        if s.menu.search.active() { format!("{name} ({})", found_on(s, tab - 1)) } else { name.to_owned() }
    });
    let tabs_width: u16 = page_names
        .iter()
        .map(|name| larp_core::i18n::display_width(name) as u16 + 4)
        .sum();
    let mut column = (columns - 2).saturating_sub(tabs_width);
    for (i, name) in page_names.iter().enumerate() {
        let tone = if i == page { Tone::Value } else { Tone::Dim };
        let text = if i == page {
            format!("[{name}]")
        } else {
            format!(" {name} ")
        };
        let width = larp_core::i18n::display_width(&text) as u16 + 2;
        places.push((Area::Cells(0, column, column + width), Hit::Tab(i)));
        title.push(span(column, text, tone));
        column += width;
    }
    row(Band::Title, title)
}

/// A row's label, its value, a word on when it applies (none when at once), and what it does.
fn control_row_info(item: ControlRow) -> (&'static str, String, &'static str, String) {
    use super::extra::{about, text_of};
    let on_off = |v: bool| larp_core::i18n::text(if v { "menu.choice.on" } else { "menu.choice.off" }).to_owned();
    match item {
        ControlRow::Profile => (
            t_static("look.keys_preset.label"),
            mouse::profile().label().to_owned(),
            t_static("look.controls.tag.preset"),
            larp_core::i18n::text("look.keys_preset.about").to_owned(),
        ),
        ControlRow::Enabled => (
            t_static("look.controls.mnk_toggle.label"),
            on_off(mouse::live_enabled()),
            if mouse::controls_mode() == mouse::ControlsMode::Pad {
                t_static("look.controls.tag.locked")
            } else {
                ""
            },
            larp_core::i18n::text("look.controls.mnk_toggle.about").to_owned(),
        ),
        ControlRow::MouseCamera => (
            t_static("look.start.mouse_camera.label"),
            larp_core::i18n::text(if mouse::mouse_camera_direct() {
                "look.mouse_camera.direct"
            } else {
                "look.mouse_camera.stick"
            })
            .to_owned(),
            if mouse::mouse_camera_env().is_some() {
                t_static("look.controls.tag.locked")
            } else {
                t_static("look.controls.tag.restart")
            },
            larp_core::i18n::text("look.start.mouse_camera.about").to_owned(),
        ),
        ControlRow::Sensitivity => (
            t_static("look.start.sensitivity.label"),
            format!("{:.2}", mouse::look_sensitivity()),
            "",
            larp_core::i18n::text("look.start.sensitivity.about").to_owned(),
        ),
        ControlRow::InvertY => (
            t_static("look.start.invert_y.label"),
            on_off(mouse::look_invert_y()),
            "",
            larp_core::i18n::text("look.start.invert_y.about").to_owned(),
        ),
        ControlRow::WheelInvert => (
            t_static("look.start.wheel_invert.label"),
            on_off(mouse::wheel_invert()),
            "",
            larp_core::i18n::text("look.start.wheel_invert.about").to_owned(),
        ),
        ControlRow::KeyboardDriving => (
            t_static("look.start.keyboard_driving.label"),
            on_off(mouse::keyboard_driving_wanted()),
            if crate::vehicle::known_build_loaded() {
                ""
            } else {
                t_static("look.controls.tag.unsupported")
            },
            about("keyboard_driving"),
        ),
        ControlRow::MenuControls => (
            t_static("look.start.menu_controls.label"),
            on_off(mouse::menu_controls()),
            "",
            about("menu_controls"),
        ),
        ControlRow::WeaponWheelMouse => (
            t_static("look.start.weapon_wheel_mouse.label"),
            on_off(mouse::weapon_wheel_mouse()),
            "",
            larp_core::i18n::text("look.start.weapon_wheel_mouse.about").to_owned(),
        ),
        ControlRow::WheelScrollReverse => (
            t_static("look.start.wheel_scroll_reverse.label"),
            on_off(mouse::wheel_scroll_reverse()),
            "",
            larp_core::i18n::text("look.start.wheel_scroll_reverse.about").to_owned(),
        ),
        ControlRow::ScopeZoom => (
            t_static("look.start.scroll_scope_zoom.label"),
            on_off(mouse::scope_wheel_zoom()),
            "",
            larp_core::i18n::text("look.start.scroll_scope_zoom.about").to_owned(),
        ),
        ControlRow::KeyboardLayout => (
            t_static("look.start.keyboard_layout.label"),
            match mouse::keyboard_layout() {
                mouse::KeyboardLayout::Auto => larp_core::i18n::text("look.keyboard_layout.auto").to_owned(),
                mouse::KeyboardLayout::Qwerty => "QWERTY".to_owned(),
                mouse::KeyboardLayout::Azerty => "AZERTY".to_owned(),
                mouse::KeyboardLayout::Qwertz => "QWERTZ".to_owned(),
            },
            "",
            larp_core::i18n::text("look.start.keyboard_layout.about").to_owned(),
        ),
        ControlRow::VehicleAutoCenter => (
            t_static("look.start.vehicle_auto_center.label"),
            match mouse::vehicle_auto_center_mode() {
                mouse::AutoCenterMode::Off => larp_core::i18n::text("menu.choice.off").to_owned(),
                mouse::AutoCenterMode::Auto => larp_core::i18n::text("menu.choice.auto").to_owned(),
                mouse::AutoCenterMode::On => larp_core::i18n::text("menu.choice.on").to_owned(),
            },
            if crate::vehicle::auto_center_hook_active() {
                ""
            } else {
                t_static("look.controls.tag.restart")
            },
            larp_core::i18n::text("look.start.vehicle_auto_center.about").to_owned(),
        ),
        ControlRow::Bind(i) => {
            let m = &mouse::CONTROLS[i];
            let tag = if mouse::turned_off(m).is_some() {
                t_static("look.controls.tag.inactive")
            } else {
                ""
            };
            (mouse::control_label(m), mouse::format_binding(m.key), tag, m.about.to_owned())
        }
        ControlRow::Section(group) => (super::extra::name(group.title_key()), String::new(), "", String::new()),
        ControlRow::Start(i) => {
            (text_of(i, "label"), super::extra::number_shown(i), "", about(super::extra::STARTS[i].key))
        }
        ControlRow::AdoptSharedUi => {
            let (filled, removed) = mouse::adopt_shared_ui_preview();
            (
                t_static("look.adopt_ui.label"),
                larp_core::i18n::format("look.adopt_ui.value", &[&filled, &removed]),
                t_static("look.controls.tag.action"),
                larp_core::i18n::text("look.adopt_ui.about").to_owned(),
            )
        }
        ControlRow::ResetDefaults => (
            t_static("look.controls.reset_fps.label"),
            larp_core::i18n::text("look.controls.action.choose").to_owned(),
            t_static("look.controls.tag.action"),
            larp_core::i18n::text("look.controls.reset_fps.about").to_owned(),
        ),
    }
}

#[cfg(test)]
thread_local! {
    /// The texts that were cut.
    pub(super) static CUT: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// `text` cut to `columns` of the panel, its end marked with `~` when cut, so
/// it never runs into the next column.
fn fit(text: &str, columns: u16) -> String {
    use larp_core::i18n::{char_width, display_width};
    let columns = usize::from(columns);
    if display_width(text) <= columns {
        return text.to_owned();
    }
    #[cfg(test)]
    CUT.with_borrow_mut(|cut| cut.push(text.to_owned()));
    let mut cut = String::new();
    let mut wide = 1;
    for c in text.chars() {
        wide += char_width(c);
        if wide > columns {
            break;
        }
        cut.push(c);
    }
    cut.push('~');
    cut
}

/// A row's label, the column of its value and the value, both as they fit
/// before the column `end`: a long label moves the value over as far as the
/// value leaves room, and only what then does not fit is cut.
fn label_and_value_from(label_at: u16, label: &str, value: &str, value_at: u16, end: u16) -> (String, u16, String) {
    let wide = |text: &str| larp_core::i18n::display_width(text) as u16;
    let after_label = label_at + wide(label) + 1;
    let at = after_label.min(end.saturating_sub(wide(value))).max(value_at);
    (fit(label, at - label_at - 1), at, fit(value, end - at))
}

fn label_and_value(label: &str, value: &str, value_at: u16, end: u16) -> (String, u16, String) {
    label_and_value_from(LABEL_AT, label, value, value_at, end)
}

/// The column a row's value has to end before, with `tag` at `tag_at`.
fn value_end(tag: &str, tag_at: u16, columns: u16) -> u16 {
    if tag.is_empty() { columns - 1 } else { tag_at - 1 }
}

/// `lines` of text wrapped into `count` rows of the panel; what does not fit
/// ends in "...".
fn text_rows(lines: &[(Band, Tone, String)], count: usize, columns: u16) -> Vec<Row> {
    let width = usize::from(columns - 2);
    let mut wrapped: Vec<(Band, Tone, String)> = lines
        .iter()
        .flat_map(|(band, tone, text)| wrap(text, width).into_iter().map(|line| (band.clone(), *tone, line)))
        .filter(|(_, _, line)| !line.is_empty())
        .collect();
    if wrapped.len() > count {
        #[cfg(test)]
        CUT.with_borrow_mut(|cut| cut.push(format!("{} of {count} lines: {}", wrapped.len(), lines[0].2)));
        wrapped.truncate(count);
        if let Some((_, _, last)) = wrapped.last_mut() {
            while larp_core::i18n::display_width(last) + 3 > width {
                last.pop();
            }
            last.push_str("...");
        }
    }
    wrapped.resize(count, (Band::Plain, Tone::Text, String::new()));
    wrapped.into_iter().map(|(band, tone, line)| row(band, vec![span(1, line, tone)])).collect()
}

/// Structured multi-line detail rows for a keybind: description, warnings,
/// and each colon-labeled metadata fact on its own color-coded line.
fn key_detail_rows(about: &str, notes: &super::extra::KeyNotes, count: usize, columns: u16) -> Vec<Row> {
    use super::extra::FactTone;
    let width = usize::from(columns - 2);
    let mut out: Vec<Row> = Vec::new();
    for line in wrap(about, width).into_iter().filter(|l| !l.is_empty()) {
        out.push(row(Band::Plain, vec![span(1, line, Tone::Text)]));
    }
    for warn in &notes.warnings {
        for line in wrap(&format!("! {warn}"), width).into_iter().filter(|l| !l.is_empty()) {
            out.push(row(Band::Warning, vec![span(1, line, Tone::Warn)]));
        }
    }
    for fact in &notes.facts {
        let (label_tone, val_tone) = match fact.tone {
            FactTone::Accent => (Tone::Now, Tone::Value),
            FactTone::Notice => (Tone::Later, Tone::Text),
            FactTone::Muted => (Tone::Dim, Tone::Value),
        };
        if fact.label.is_empty() {
            for line in wrap(&fact.value, width).into_iter().filter(|l| !l.is_empty()) {
                out.push(row(Band::Plain, vec![span(1, line, val_tone)]));
            }
            continue;
        }
        let lw = larp_core::i18n::display_width(&fact.label);
        let val_col = (1 + lw + 1) as u16;
        let val_width = width.saturating_sub(lw + 1).max(16);
        let val_lines: Vec<String> = wrap(&fact.value, val_width).into_iter().filter(|l| !l.is_empty()).collect();
        if val_lines.is_empty() {
            out.push(row(Band::Plain, vec![span(1, fact.label.clone(), label_tone)]));
        } else {
            for (idx, vline) in val_lines.into_iter().enumerate() {
                if idx == 0 {
                    out.push(row(
                        Band::Plain,
                        vec![span(1, fact.label.clone(), label_tone), span(val_col, vline, val_tone)],
                    ));
                } else {
                    out.push(row(Band::Plain, vec![span(val_col, vline, val_tone)]));
                }
            }
        }
    }
    if out.len() > count {
        #[cfg(test)]
        CUT.with_borrow_mut(|cut| cut.push(format!("{} of {count} detail lines: {about}", out.len())));
        out.truncate(count);
    }
    while out.len() < count {
        out.push(row(Band::Plain, Vec::new()));
    }
    out
}

fn show_controls(s: &State) {
    let sidebar = controls_sidebar(s);
    let columns = if sidebar { CONTROLS_COLUMNS } else { COLUMNS };
    let vis = visible_rows(s);
    let (glyph_col, label_col, value_col, when_col) = if sidebar {
        (CONTROLS_RIGHT_GLYPH, CONTROLS_RIGHT_LABEL, CONTROLS_RIGHT_VALUE, CONTROLS_RIGHT_WHEN)
    } else {
        (LABEL_AT, LABEL_AT + 4, CONTROL_VALUE_AT, CONTROL_WHEN_AT)
    };
    let list = control_rows(s);
    let at = s.menu.cursor[TAB_CONTROLS].min(list.len().saturating_sub(1));
    let top = s.menu.top[TAB_CONTROLS].min(list.len().saturating_sub(vis));
    let rows_in = |list: &[ControlRow]| list.iter().filter(|r| !matches!(r, ControlRow::Section(_))).count();
    let clashing = mouse::clashing();
    let mut places = Vec::new();
    let mut rows = vec![title_row(s, TAB_CONTROLS, columns, &mut places), search_row(s, columns, &mut places)];
    let mut header = Vec::new();
    if sidebar {
        header.push(span(1, larp_core::i18n::text("look.controls.col.category"), Tone::Heading));
    }
    let counter = format!("{}/{}", rows_in(&list[..list.len().min(at + 1)]), rows_in(&list));
    let counter_col = columns.saturating_sub(larp_core::i18n::display_width(&counter) as u16 + 1);
    header.extend([
        span(label_col, larp_core::i18n::text("look.controls.col.action"), Tone::Heading),
        span(value_col, larp_core::i18n::text("look.controls.col.keys"), Tone::Heading),
        span(when_col, larp_core::i18n::text("look.controls.col.note"), Tone::Heading),
    ]);
    let header_band = if sidebar {
        Band::SplitSelected { left: false, right: false, split: CONTROLS_SPLIT }
    } else {
        Band::Plain
    };
    rows.push(row(header_band, header));
    rows.push(rule());

    for slot in 0..vis {
        let line = rows.len();
        let mut spans = Vec::new();
        let cat_active = sidebar && slot == s.menu.controls_cat;
        if sidebar && slot < CONTROLS_CATEGORIES {
            let prefix = if cat_active && s.menu.controls_cat_focus { "> " } else { "" };
            let name = fit(&format!("{prefix}{}", category_name(slot)), CONTROLS_SPLIT - 4);
            let tone = if cat_active {
                if s.menu.controls_cat_focus { Tone::Value } else { Tone::Heading }
            } else {
                Tone::Text
            };
            spans.push(span(1, name, tone));
            if category_has_conflict(slot, &clashing) {
                spans.push(span(CONTROLS_SPLIT - 2, "!", Tone::Warn));
            }
            places.push((Area::Cells(line, 0, CONTROLS_SPLIT), Hit::Category(slot)));
        }

        let Some(&item) = list.get(top + slot) else {
            if sidebar {
                rows.push(row(
                    Band::SplitSelected { left: cat_active, right: false, split: CONTROLS_SPLIT },
                    spans,
                ));
            } else {
                rows.push(no_row(slot == 0 && list.is_empty()));
            }
            continue;
        };
        let selected = top + slot == at && !(sidebar && s.menu.controls_cat_focus);
        let (label, value, mut tag, _) = control_row_info(item);
        let row_from = if sidebar { CONTROLS_SPLIT + 1 } else { 0 };
        places.push((Area::Cells(line, row_from, columns), Hit::Row(top + slot)));
        if let ControlRow::Section(_) = item {
            let band = if selected { Band::Selected } else { Band::Section };
            rows.push(row(band, vec![span(1, "-", Tone::Now), span(3, label, Tone::Now)]));
            continue;
        }
        places.push((Area::Cells(line, value_col, when_col), Hit::Value(top + slot)));
        let mut tag_tone = Tone::Fixed;
        let has_conflict = matches!(item, ControlRow::Bind(i) if clashing[i]);
        if has_conflict {
            if sidebar {
                spans.push(span(CONTROLS_RIGHT_AT, "!", Tone::Warn));
            }
            (tag, tag_tone) = (t_static("look.controls.tag.conflict"), Tone::Warn);
        }
        if let ControlRow::Bind(i) = item {
            spans.push(span(glyph_col, "", Tone::Glyph(mouse::control_glyph(mouse::CONTROLS[i].key))));
        }
        let label_tone = if selected { Tone::Heading } else { Tone::Text };
        let listens = selected && s.menu.rebind.is_some();
        let typing_num = selected.then_some(s.menu.num_edit.as_ref()).flatten();
        let edit = s.menu.edit.filter(|_| selected && typing_num.is_none());
        let value = match (typing_num, edit) {
            (_, _) if listens => {
                (tag, tag_tone) = (t_static("look.controls.tag.listening"), Tone::Later);
                larp_core::i18n::text("look.rebind.press").to_owned()
            }
            (Some(ne), _) => {
                (tag, tag_tone) = (t_static("look.controls.tag.type_num"), Tone::Now);
                format!("[ {}_ ]", ne.text)
            }
            (None, Some(e)) => format!("< {} >", control_edit_choice_text(item, e)),
            (None, None) => value,
        };
        let (label, value_at, value) = label_and_value_from(label_col, label, &value, value_col, value_end(tag, when_col, columns));
        spans.push(span(label_col, label, label_tone));
        if listens {
            spans.push(span(value_at, value, Tone::Later));
        } else if typing_num.is_some() {
            spans.push(span(value_at, value, Tone::Value));
        } else if edit.is_some() {
            edit_places(&mut places, line, value_at, &value);
            spans.push(span(value_at, value, Tone::Value));
        } else {
            let is_inherited_or_off = matches!(
                item,
                ControlRow::Bind(i)
                    if matches!(
                        mouse::resolved_binding(mouse::CONTROLS[i].key).source,
                        mouse::Source::Ui(_) | mouse::Source::Base(_) | mouse::Source::Disabled
                    )
            );
            if is_inherited_or_off {
                spans.push(span(value_at, value, Tone::Dim));
            } else {
                // The first key stands out: it is the one the prompts show.
                let first = if matches!(item, ControlRow::Bind(_)) { value.find(", ").unwrap_or(value.len()) } else { value.len() };
                let (first, rest) = value.split_at(first);
                spans.push(span(value_at, first, Tone::Value));
                let after = value_at + larp_core::i18n::display_width(first) as u16;
                spans.push(span(after, rest, Tone::Dim));
            }
        }
        spans.push(span(when_col, tag, tag_tone));
        let band = if sidebar {
            Band::SplitSelected { left: cat_active, right: selected, split: CONTROLS_SPLIT }
        } else if selected {
            Band::Selected
        } else {
            Band::Plain
        };
        rows.push(row(band, spans));
    }

    rows.push(rule());
    let selected = list.get(at).copied();
    let about = selected.map(|item| control_row_info(item).3).unwrap_or_default();
    if s.menu.rebind.is_some() {
        let info = vec![
            (Band::Plain, Tone::Text, about),
            (Band::Plain, Tone::Later, larp_core::i18n::text("look.rebind.listening").to_owned()),
        ];
        rows.extend(text_rows(&info, CONTROLS_ABOUT_ROWS, columns));
    } else if let Some(ControlRow::Bind(i)) = selected {
        let notes = super::extra::key_notes(&mouse::CONTROLS[i]);
        rows.extend(key_detail_rows(&about, &notes, CONTROLS_ABOUT_ROWS, columns));
    } else {
        let info = vec![(Band::Plain, Tone::Text, about)];
        rows.extend(text_rows(&info, CONTROLS_ABOUT_ROWS, columns));
    }
    rows.push(rule());
    let active_group = active_controls_group(s);
    let status = match &s.menu.note {
        Some(note) => (Band::Plain, Tone::Later, note.clone()),
        None if matches!(active_group, Some(mouse::Group::Ui | mouse::Group::Base)) => (
            Band::Plain,
            Tone::Now,
            larp_core::i18n::text("look.controls.cascade").to_owned(),
        ),
        None => (
            Band::Plain,
            Tone::Dim,
            larp_core::i18n::format("look.controls.file_path", &[&mouse::controls_path().display()]),
        ),
    };
    rows.extend(text_rows(&[status], STATUS_ROWS, columns));
    let on_keys = matches!(selected, Some(ControlRow::Bind(_)))
        && s.menu.rebind.is_none()
        && !(sidebar && s.menu.controls_cat_focus);
    let on_float = selected_float_option(s).is_some();
    let mut spans = Vec::new();
    if s.menu.num_edit.is_some() {
        spans.push(span(
            1,
            larp_core::i18n::text("look.controls.hints.num_edit"),
            Tone::Now,
        ));
    } else if on_keys && !s.menu.search.typing {
        let mut column = 1;
        for (key, hit) in [
            ("look.controls.hint.replace", Some(Hit::Act(CONFIRM))),
            ("look.controls.hint.add", Some(Hit::Act(RESET_ALL))),
            ("look.controls.hint.remove", Some(Hit::Act(REMOVE_KEY))),
            ("look.controls.hint.clear", Some(Hit::Act(CLEAR_KEYS))),
            ("look.controls.hint.default", Some(Hit::Act(RESET))),
        ] {
            let hint = larp_core::i18n::text(key);
            let end = column + larp_core::i18n::display_width(hint) as u16;
            if let Some(h) = hit {
                places.push((Area::Cells(rows.len(), column, end), h));
            }
            spans.push(span(column, hint, Tone::Text));
            column = end + 3;
        }
        if let Some(ControlRow::Bind(i)) = selected
            && jump_target_for_control(i).is_some()
        {
            let hint = larp_core::i18n::text("look.controls.hint.jump");
            let end = column + larp_core::i18n::display_width(hint) as u16;
            places.push((Area::Cells(rows.len(), column, end), Hit::JumpSource));
            spans.push(span(column, hint, Tone::Now));
            column = end + 3;
        }
        if mouse::can_undo() {
            let hint = larp_core::i18n::text("look.controls.hint.undo");
            let end = column + larp_core::i18n::display_width(hint) as u16;
            places.push((Area::Cells(rows.len(), column, end), Hit::Undo));
            spans.push(span(column, hint, Tone::Later));
            column = end + 3;
        }
        if active_group.is_some_and(|g| mouse::group_modified_count(g) > 0) {
            let hint = larp_core::i18n::text("look.controls.hint.reset_cat");
            let end = column + larp_core::i18n::display_width(hint) as u16;
            places.push((Area::Cells(rows.len(), column, end), Hit::ResetCategory));
            spans.push(span(column, hint, Tone::Dim));
        }
    } else {
        let hints = if s.menu.search.typing {
            larp_core::i18n::text("look.search.hint").to_owned()
        } else if s.menu.rebind.is_some() {
            larp_core::i18n::text("look.controls.hints.rebind").to_owned()
        } else if s.menu.edit.is_some() {
            if on_float {
                larp_core::i18n::text("look.controls.hints.edit_float").to_owned()
            } else {
                larp_core::i18n::text("menu.hints.edit").to_owned()
            }
        } else if sidebar && s.menu.controls_cat_focus {
            larp_core::i18n::format("look.controls.hints.categories", &[&mouse::settings_menu_key_names()])
        } else if on_float {
            larp_core::i18n::format("look.controls.hints.browse_float", &[&mouse::settings_menu_key_names()])
        } else {
            larp_core::i18n::format("look.controls.hints.browse", &[&mouse::settings_menu_key_names()])
        };
        spans.push(span(1, hints, Tone::Dim));
    }
    spans.push(span(counter_col, counter, Tone::Dim));
    rows.push(row(Band::Plain, spans));
    pointer::show(places);
    pointer::set_scroll_track(None);
    overlay::show(Panel {
        columns,
        rows,
        scrollbar: (list.len() > vis).then_some(overlay::Scrollbar {
            first_row: 4,
            row_count: vis,
            offset: top,
            visible: vis,
            total: list.len(),
        }),
    });
}

/// A line with no row of the list; `nothing`: the search found none.
fn no_row(nothing: bool) -> Row {
    let text = if nothing { larp_core::i18n::text("look.search.none") } else { "" };
    row(Band::Plain, vec![span(LABEL_AT, text, Tone::Dim)])
}

/// The places of a value being chosen, `< value >`: a click on an arrow is
/// another one, and on the value takes it.
fn edit_places(places: &mut Vec<(Area, Hit)>, line: usize, from: u16, value: &str) {
    let end = from + larp_core::i18n::display_width(value) as u16;
    places.extend([
        (Area::Cells(line, from, end), Hit::Act(CONFIRM)),
        (Area::Cells(line, from.saturating_sub(1), from + 2), Hit::Act(LEFT)),
        (Area::Cells(line, end.saturating_sub(2), end + 1), Hit::Act(RIGHT)),
    ]);
}

/// The menu as it stands, shown from the next present: the new look, or
/// the classic panel if it is chosen or the new look cannot be painted.
fn show(s: &State) {
    overlay::set_menu_size(super::look::text_size(s).2);
    if !classic(s) && super::look::show(s) {
        return;
    }
    show_classic(s);
}

/// The classic panel for the menu as it stands.
fn show_classic(s: &State) {
    let page = s.menu.page;
    if page == TAB_CONTROLS {
        show_controls(s);
        return;
    }
    let list = on_page(s, page);
    let at = s.menu.cursor[page].min(list.len().saturating_sub(1));
    let top = s.menu.top[page].min(list.len().saturating_sub(VISIBLE));
    let mut places = Vec::new();
    let mut rows = vec![title_row(s, page, COLUMNS, &mut places), search_row(s, COLUMNS, &mut places)];
    let about_page = match page {
        TAB_PICTURE => larp_core::i18n::text("menu.page_about.picture"),
        _ => larp_core::i18n::text("menu.page_about.untested"),
    };
    let counter = format!("{}/{}", list.len().min(at + 1), list.len());
    let counter_col = COLUMNS.saturating_sub(larp_core::i18n::display_width(&counter) as u16 + 1);
    rows.push(row(
        Band::Plain,
        vec![span(1, about_page, Tone::Dim)],
    ));
    rows.push(rule());
    for slot in 0..VISIBLE {
        let Some(&o) = list.get(top + slot) else {
            rows.push(no_row(slot == 0 && list.is_empty()));
            continue;
        };
        let selected = top + slot == at;
        let line = rows.len();
        places.push((Area::Cells(line, 0, COLUMNS), Hit::Row(top + slot)));
        places.push((Area::Cells(line, VALUE_AT, WHEN_AT), Hit::Value(top + slot)));
        if o >= TEXT_ROW {
            let (label, value) = match o {
                STYLE_ROW => ("look.menu_style.label", "look.menu_style.classic"),
                _ => ("look.text.label", super::look::text_size(s).1),
            };
            let tone = if selected { Tone::Heading } else { Tone::Text };
            rows.push(row(
                if selected { Band::Selected } else { Band::Plain },
                vec![
                    span(LABEL_AT, larp_core::i18n::text(label), tone),
                    span(VALUE_AT, larp_core::i18n::text(value), Tone::Value),
                    span(WHEN_AT, larp_core::i18n::text("menu.when.now"), Tone::Now),
                ],
            ));
            continue;
        }
        let opt = &s.opts[o];
        let label_tone = if selected { Tone::Heading } else { Tone::Text };
        let edit = s.menu.edit.filter(|_| selected);
        let when = when_text(opt.when(s.live));
        let (value, tone, (tag, tag_tone)) = match (&opt.env, opt.is_env_locked(), edit) {
            (Some((text, _)), true, _) => (text.clone(), Tone::Fixed, (larp_core::i18n::text("menu.when.env"), Tone::Fixed)),
            (_, _, Some(e)) => (format!("< {} >", opt.display_text(pick(e))), Tone::Value, when),
            (Some((text, _)), false, None) => (text.clone(), Tone::Value, when),
            (None, _, None) => (opt.display_text(opt.wanted), Tone::Value, when),
        };
        let label = setting_label(opt.def);
        // A row too long for its columns: the when-column gives way to it.
        let wide = |text: &str| larp_core::i18n::display_width(text) as u16;
        let fits = wide(label).max(VALUE_AT - LABEL_AT - 1) + wide(&value) + LABEL_AT + 1 < WHEN_AT;
        let tag = if fits { tag } else { "" };
        let (label, value_at, value) = label_and_value(label, &value, VALUE_AT, value_end(tag, WHEN_AT, COLUMNS));
        if edit.is_some() && !opt.is_env_locked() {
            edit_places(&mut places, line, value_at, &value);
        }
        let mut spans = vec![span(LABEL_AT, label, label_tone), span(value_at, value, tone)];
        spans.push(span(WHEN_AT, tag, tag_tone));
        rows.push(row(
            if selected {
                Band::Selected
            } else {
                Band::Plain
            },
            spans,
        ));
    }
    rows.push(rule());
    let selected = list.get(at).filter(|&&o| o < TEXT_ROW).map(|&o| &s.opts[o]);
    let about = match selected {
        Some(o) => setting_about(o.def),
        None => match list.get(at) {
            Some(&STYLE_ROW) => larp_core::i18n::text("look.menu_style.about"),
            Some(&TEXT_ROW) => larp_core::i18n::text("look.text.about"),
            _ => "",
        },
    };
    let (effect, effect_tone, state_line) = match selected {
        Some(o) => match (o.env.as_ref().filter(|_| o.is_env_locked()), o.def.env) {
            (Some((text, _)), Some(var)) => (
                larp_core::i18n::format("menu.effect.env", &[&var, text]),
                Tone::Fixed,
                String::new(),
            ),
            _ => {
                let when = o.when(s.live);
                let tone = if matches!(when, When::Now | When::Reset) {
                    Tone::Now
                } else {
                    Tone::Later
                };
                let running = if o.wanted != o.running && !matches!(when, When::Now | When::Reset) {
                    larp_core::i18n::format("menu.status.this_run", &[&o.display_text(o.running)])
                } else {
                    super::ours_status(o.def.target)
                };
                (file::when_localized(when), tone, running)
            }
        },
        None => (String::new(), Tone::Dim, String::new()),
    };
    rows.extend(text_rows(&[(Band::Plain, Tone::Text, about.to_owned()), (Band::Plain, effect_tone, effect)], ABOUT_ROWS, COLUMNS));
    rows.push(rule());
    let status = if s.manager.is_none() && selected.is_some_and(|o| o.def.target.in_block()) {
        (Band::Warning, Tone::Warn, larp_core::i18n::text("menu.status.no_hooks").to_owned())
    } else {
        (Band::Plain, Tone::Later, s.menu.note.clone().unwrap_or(state_line))
    };
    rows.extend(text_rows(&[status], STATUS_ROWS, COLUMNS));
    let hints = if s.menu.search.typing {
        larp_core::i18n::text("look.search.hint").to_owned()
    } else if s.menu.edit.is_some() {
        larp_core::i18n::text("menu.hints.edit").to_owned()
    } else {
        larp_core::i18n::format("menu.hints.browse", &[&mouse::settings_menu_key_names()])
    };
    rows.push(row(
        Band::Plain,
        vec![span(1, hints, Tone::Dim), span(counter_col, counter, Tone::Dim)],
    ));
    pointer::show(places);
    pointer::set_scroll_track(None);
    overlay::show(Panel {
        columns: COLUMNS,
        rows,
        scrollbar: (list.len() > VISIBLE).then_some(overlay::Scrollbar {
            first_row: 4,
            row_count: VISIBLE,
            offset: top,
            visible: VISIBLE,
            total: list.len(),
        }),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_cuts_long_text_to_its_column() {
        assert_eq!(fit("Melee (X)", 12), "Melee (X)");
        assert_eq!(fit("Aircraft: pitch forward", 10), "Aircraft:~");
        assert_eq!(fit("exactly", 7), "exactly");
        let label_room = usize::from(CONTROL_VALUE_AT - LABEL_AT - 1);
        let tag_room = usize::from(COLUMNS - CONTROL_WHEN_AT);
        for item in all_control_rows() {
            let (label, _, tag, _) = control_row_info(item);
            // A heading has the whole line.
            let label_room = if matches!(item, ControlRow::Section(_)) { usize::from(COLUMNS) - 2 } else { label_room };
            assert!(
                label.chars().count() <= label_room,
                "{label} is cut in the Controls tab"
            );
            assert!(
                tag.chars().count() <= tag_room,
                "tag {tag:?} for {label} overflows the Controls tab"
            );
        }
        assert!("unsupported".len() <= tag_room);
    }

    #[test]
    fn rebind_skips_reserved_hotkeys() {
        let menu_keys = [0x70, 0x79];
        assert_eq!(pick_rebind_vk(None, &[0x70], &menu_keys), None);
        assert_eq!(pick_rebind_vk(None, &[0x79], &menu_keys), None);
        assert_eq!(pick_rebind_vk(None, &[0x70, b'E'], &menu_keys), Some(b'E'));
        assert_eq!(pick_rebind_vk(None, &[0x10, 0x79, b'R'], &menu_keys), Some(b'R'));
        assert_eq!(pick_rebind_vk(None, &[0x10], &menu_keys), Some(0x10));
        assert_eq!(pick_rebind_vk(Some(0x05), &[0x70], &menu_keys), Some(0x05));
        // Once the menu moved to F10, F1 binds; a Shift hotkey reserves both Shift keys.
        assert_eq!(pick_rebind_vk(None, &[0x70], &[0x79]), Some(0x70));
        assert_eq!(pick_rebind_vk(None, &[0xA1], &[0x10]), None);
        // Rebinding a hotkey itself reserves nothing of its own.
        assert_eq!(pick_rebind_vk(None, &[0x79], &[0x72]), Some(0x79));
        // A hotkey keeps off the others and off the keys that move this menu.
        let owner = |key: &str, vk: u8| reserved_hotkeys(key).iter().find(|r| r.0 == vk).map(|r| r.1);
        for key in ["settings_menu", "perf_overlay"] {
            assert_eq!(owner(key, 0x7B), Some("screenshot"));
            assert_eq!(owner(key, 0x76), Some("first_person"));
            assert_eq!(owner(key, 0x0D), Some("menu_nav"));
        }
        assert_eq!(owner("screenshot", 0x7B), None);
        // A game control keeps off the keys that never reach the game.
        assert_eq!(owner("jump", 0x7B), Some("screenshot"));
        assert_eq!(owner("jump", 0x76), None);
        assert_eq!(owner("jump", 0x0D), None);
    }

    #[test]
    fn escape_and_delete_are_bound_when_held_and_act_when_tapped() {
        let t0 = Instant::now();
        let later = t0 + HOLD_TO_BIND;
        for (vk, tapped) in [(0x1Bu8, RebindStep::Cancel), (0x2E, RebindStep::Clear)] {
            let mut deciding = None;
            assert_eq!(rebind_step(&mut deciding, Some(vk), &[vk], t0), RebindStep::Wait);
            assert_eq!(rebind_step(&mut deciding, None, &[], t0 + Duration::from_millis(50)), tapped);
            let mut deciding = None;
            assert_eq!(rebind_step(&mut deciding, Some(vk), &[vk], t0), RebindStep::Wait);
            assert_eq!(rebind_step(&mut deciding, Some(vk), &[vk], later), RebindStep::Bind(vk));
        }
        assert_eq!(rebind_step(&mut None, Some(b'E'), b"E", t0), RebindStep::Bind(b'E'));
        assert_eq!(rebind_step(&mut None, None, &[], t0), RebindStep::Wait);
    }

    #[test]
    fn page_keys_go_from_section_to_section() {
        let firsts = [0, 8, 20];
        assert_eq!([0, 5, 8, 25].map(|at| other_section(&firsts, at, true)), [8, 8, 20, 0]);
        assert_eq!([0, 5, 8, 25].map(|at| other_section(&firsts, at, false)), [20, 0, 0, 20]);
    }

    #[test]
    fn the_controls_tab_shows_every_control_once_under_its_heading() {
        let rows = all_control_rows();
        let binds: Vec<usize> = rows.iter().filter_map(|r| if let ControlRow::Bind(i) = r { Some(*i) } else { None }).collect();
        assert_eq!(binds, (0..mouse::CONTROLS.len()).collect::<Vec<_>>());
        // No heading is over nothing.
        for pair in rows.windows(2) {
            assert!(!matches!(pair, [ControlRow::Section(_), ControlRow::Section(_)]));
        }
        assert!(!matches!(rows.last(), Some(ControlRow::Section(_))));
        assert!(rows.iter().all(|r| !matches!(r, ControlRow::Start(i) if super::super::extra::STARTS[*i].store != super::super::extra::Store::Number)));
    }

    #[test]
    fn wasd_and_numeric_entry_helpers_work_cleanly() {
        use crate::modules::gameinput::settings_actions;
        assert_eq!(settings_actions(b"W"), UP);
        assert_eq!(settings_actions(b"S"), DOWN);
        assert_eq!(settings_actions(b"A"), LEFT);
        assert_eq!(settings_actions(b"D"), RIGHT);
        // Ctrl+letter shortcuts do not fire letter navigation actions.
        assert_eq!(settings_actions(&[0xA2, b'F']), 0);
        assert_eq!(settings_actions(&[0xA2, b'A']), 0);
        // Numeric entry helper handles top-row digits, numpad digits, and decimal point.
        assert_eq!(num_char_of_vk(b'4'), Some('4'));
        assert_eq!(num_char_of_vk(0x62), Some('2'));
        assert_eq!(num_char_of_vk(0xBE), Some('.'));
        assert_eq!(num_char_of_vk(b'W'), None);
    }
}

#[cfg(test)]
mod swallow_tests {
    use super::*;

    #[test]
    fn post_close_step_clears_swallow_on_release_and_reports_expiry_when_stuck() {
        let t0 = Instant::now();
        let mut sw = Some(Swallow::start(TOGGLE, 0x3, &[0x79], t0));
        // Held immediately after close: blocks title and keeps swallow armed.
        assert_eq!(post_close_step(&mut sw, TOGGLE, 0x3, &[0x79], t0 + Duration::from_millis(50)), (true, false));
        assert!(sw.is_some());
        // Released cleanly: unblocks title, clears swallow, no expiry warning.
        assert_eq!(post_close_step(&mut sw, 0, 0, &[], t0 + Duration::from_millis(80)), (false, false));
        assert!(sw.is_none());
        // Subsequent polls with no swallow stay unblocked.
        assert_eq!(post_close_step(&mut sw, 0, 0, b"W", t0 + Duration::from_millis(100)), (false, false));

        // Stuck key hitting SWALLOW_MAX: unblocks title, clears swallow, signals expiry.
        let mut stuck = Some(Swallow::start(TOGGLE, 0, &[0x79], t0));
        assert_eq!(post_close_step(&mut stuck, TOGGLE, 0, &[0x79], t0 + SWALLOW_MAX), (false, true));
        assert!(stuck.is_none());
    }

    #[test]
    fn closing_swallow_ignores_unrelated_keys_and_analog_drift() {
        let t0 = Instant::now();
        let t1 = t0 + Duration::from_millis(20);
        // Closed via Esc (0x1B) or gamepad B (bit 0x8):
        let sw = Swallow::start(BACK, 0x8, &[0x1B], t0);
        assert!(sw.active(BACK, 0x8, &[0x1B], t1));
        assert!(sw.active(0, 0x8, &[], t1));
        assert!(sw.active(0, 0, &[0x1B], t1));
        // Once closing inputs are released, unrelated movement keys, other
        // buttons, or analog stick drift (which does not set pad_buttons)
        // must not keep input blocked (#1254).
        assert!(!sw.active(0, 0, b"W", t1));
        assert!(!sw.active(0, 0x4, &[], t1));
        assert!(!sw.active(0, 0, &[], t1));
    }

    #[test]
    fn closing_swallow_holds_controller_chord_until_both_buttons_release() {
        const VIEW: u32 = 0x2;
        const MENU: u32 = 0x1;
        let t0 = Instant::now();
        let t1 = t0 + Duration::from_millis(20);
        let sw = Swallow::start(TOGGLE, VIEW | MENU, &[], t0);
        // Releasing View while Menu is still held keeps swallowing Menu so Pause does not leak.
        assert!(sw.active(0, MENU, &[], t1));
        // Once both buttons release, input resumes immediately.
        assert!(!sw.active(0, 0, &[], t1));
    }

    #[test]
    fn closing_swallow_keeps_slow_one_second_chord_swallowed_until_release_or_cap() {
        const VIEW: u32 = 0x2;
        const MENU: u32 = 0x1;
        let t0 = Instant::now();
        let sw = Swallow::start(TOGGLE, VIEW | MENU, &[], t0);
        let at_1s = t0 + Duration::from_secs(1);
        // Holding View+Menu for ~1 s (or releasing Menu first while View is
        // still held) must remain swallowed so View does not leak and open the
        // world map right after closing F10.
        assert!(sw.active(TOGGLE, VIEW | MENU, &[], at_1s));
        assert!(sw.active(0, VIEW, &[], at_1s));
        // Releasing the chord resumes title input immediately.
        assert!(!sw.active(0, 0, &[], at_1s + Duration::from_millis(50)));
        // If the chord stays held through the 2 s safety cap, input resumes at the cap.
        assert!(!sw.active(TOGGLE, VIEW | MENU, &[], t0 + SWALLOW_MAX));
    }

    #[test]
    fn closing_swallow_expires_at_deadline_even_if_key_stays_stuck() {
        let t0 = Instant::now();
        let sw = Swallow::start(TOGGLE, 0, &[0x79], t0);
        assert!(sw.active(TOGGLE, 0, &[0x79], t0 + Duration::from_secs(1)));
        assert!(!sw.active(TOGGLE, 0, &[0x79], t0 + SWALLOW_MAX));
    }
}
