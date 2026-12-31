//! The settings menu's look, as the F1/F10 overlay draws it: the whole
//! picture in a plum gradient, the tabs along the top, the rows of the tab
//! on the left and what the row picked does on the right. The rows, their
//! values and what changing them does are the menu's (`super::menu`); this
//! file says which tab and section a row is in and how it all looks.
//!
//! Painted on the processor with GDI (Bahnschrift and Verdana) into a
//! picture the size of the output only when something changes, and blended
//! over the game by each pixel's alpha (`larp_gpu::overlay`): the
//! background 20% see-through, the text and the controls solid. The layout
//! is that of a 1920 x 1080 reference, scaled and kept in a 16:9 area in
//! the middle. M switches to the classic panel; if the picture cannot be
//! painted the classic panel is shown instead.

use std::collections::HashMap;
use std::ffi::c_void;

use larp_game::settings::{Page, When};

use super::State;
use super::menu::{self, BACK, CLEAR_KEYS, CONFIRM, DOWN, KeyEdit, LEFT, NEXT_PAGE, NEXT_SECTION, PREV_PAGE, PREV_SECTION, REMOVE_KEY, RESET, RESET_ALL, RIGHT, RowKind, UP};
use super::pointer::{self, Area, Hit};
use crate::modules::gameinput::mouse;

#[derive(Default)]
pub(super) struct Place {
    tab: usize,
    row: Vec<usize>,
    scroll: Vec<f32>,
    keys_cat: usize,
    keys_cat_focus: bool,
    ask_reset: bool,
    pub(super) choosing: Option<usize>,
    pub(super) hovered_row: Option<usize>,
    pub(super) pad: bool,
    before: Option<(usize, Vec<usize>, Vec<f32>)>,
}

impl Place {
    /// Whether a question is open.
    pub(super) fn asks(&self) -> bool {
        self.ask_reset
    }


    /// The row the cursor is on.
    pub(super) fn row_at(&self) -> usize {
        self.row.get(self.tab).copied().unwrap_or(0)
    }
}

/// A row of a tab: an option (an index into the state's) or the menu's style.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Item {
    /// The heading of a section that folds, by its message key.
    #[allow(dead_code)]
    Heading(&'static str),
    Opt(usize),
    Style,
    Console,
    See,
    /// The size of the new look's text.
    Text,
    /// Frosted-glass blur toggle (`interface_blur`).
    Blur,
    /// Tier 3 Expert HUD docking (`Adjacent` vs `Split`).
    ExpertLayout,
    /// Opt-in CSV telemetry logging (`Shift+F3`, never persisted `on`).
    TelemetryLog,
    /// In-game controller chords (`RB + D-Pad Up`, `RB + D-Pad Down`, `RB + X`).
    ControllerShortcuts,
    /// Fixed-8 GB hot-hash DirectStorage SSD cache toggle (`dstorage_disk_cache`).
    DiskCache,
    /// NVIDIA's shader heap.
    Heap,
    /// One of `super::extra::STARTS`.
    Start(usize),
    /// The set of keys in use (`mouse::Profile`).
    Profile,
    /// A live key/mouse-button binding (`mouse::CONTROLS[idx]`).
    Control(usize),
    /// Resets all keyboard & mouse bindings to defaults (two presses).
    ResetControls,
    /// Fills empty UI buttons from Enhanced PC and removes duplicate overrides.
    AdoptSharedUi,
    /// Starts the game again (two presses).
    Restart,
}

struct Section {
    title: &'static str,
    items: Vec<Item>,
}

struct Tab {
    name: &'static str,
    sections: Vec<Section>,
}

/// The tested options' places: tab, then its sections and their keys. A
/// key that is not an option is passed over; `*style` is the menu's style.
const LAYOUT: &[(&str, &[(&str, &[&str])])] = &[
    (
        "look.tab.display",
        &[
            ("look.section.menu", &["*text"]),
            (
                "look.section.output",
                &["*console", "+display_mode", "+hdr", "resolution", "frame_rate", "sync_interval"],
            ),
            ("look.section.image", &["gamma", "exposure"]),
            ("look.section.fov", &["fov_third_on_foot", "fov_third_vehicle", "fov_first_on_foot", "fov_first_vehicle"]),
            ("look.section.language", &["language"]),
            ("look.section.output", &["+stretch"]),
            ("look.section.fixes", &["+weather_fix", "+rain_fix"]),
            ("look.section.overlay", &["*blur", "*expert_layout", "*logging"]),
            ("look.section.menu", &["*style", "*see", "*restart"]),
        ],
    ),
    (
        "look.tab.controls",
        &[
            (
                "look.section.mouse",
                &[
                    "+mouse_camera",
                    "+sensitivity",
                    "+invert_y",
                    "+wheel_invert",
                ],
            ),
            ("look.section.keyboard", &["+keyboard_layout"]),
            ("look.section.camera", &["first_person"]),
            ("look.section.pad", &["+controls", "+prompts", "+pad_vibration", "*controller_shortcuts", "+ds_triggers", "+ds_trigger_strength", "+ds_lightbar", "+ds_haptics", "+haptics_gain"]),
        ],
    ),
    (
        "look.tab.hud",
        &[("look.section.indicators", &["+perf_overlay", "*logging", "*controller_shortcuts", "+advisor"])],
    ),
    (
        "look.tab.memory",
        &[("look.section.memory", &["+stream_budget", "+card_budget", "*disk_cache", "*heap", "nvapi_cvv"])],
    ),
    (
        "look.tab.upscaling",
        &[
            (
                "look.section.upscaler",
                &[
                    "upscaler",
                    "+fsr_version",
                    "scaling_mode",
                    "upscaler_mode",
                    "upscaler_sharpening",
                    "+ray_denoiser",
                    "+rr_preset",
                    "+beer_rr_scope",
                    "+denoise_skip_title",
                ],
            ),
            ("look.section.detail", &["taa", "texture_detail", "draw_scale", "crowd_density", "traffic_density"]),
        ],
    ),
    (
        "look.tab.frames",
        &[
            ("look.section.generation", &["frame_generation", "frame_generator", "+fg_backend", "+fsr_fg_version"]),
            ("look.section.compat", &["+mfg_unlocker"]),
            ("look.section.latency", &["reflex", "+reflex_sleep"]),
            ("look.section.blur", &["motion_blur", "motion_blur_limit", "motion_blur_scale"]),
        ],
    ),
];

/// The untested options' tabs, by their keys.
const UNTESTED_TABS: [&str; 4] = ["look.tab.quality", "look.tab.shadows", "look.tab.textures", "look.tab.water"];

fn untested_tab(key: &str) -> usize {
    if key.contains("shadow") || key.starts_with("rt_") {
        1
    } else if key.starts_with("water") || key.starts_with("volumetrics") {
        3
    } else if key.starts_with("tex_")
        || key.contains("lod")
        || key.contains("texture")
        || key.contains("mip")
        || key.contains("cull")
        || key.contains("decoration")
    {
        2
    } else {
        0
    }
}

fn tabs(s: &State) -> Vec<Tab> {
    let mut tabs = all_tabs(s);
    if let Some(vk) = s.menu.find_vk {
        let uses = mouse::controls_using_vk(vk);
        let sections = mouse::Group::ALL
            .into_iter()
            .filter_map(|group| {
                let items: Vec<Item> = (0..mouse::CONTROLS.len())
                    .filter(|&i| mouse::CONTROLS[i].group == group && uses.iter().any(|(u, _)| u.key == mouse::CONTROLS[i].key))
                    .map(Item::Control)
                    .collect();
                (!items.is_empty()).then_some(Section { title: group.title_key(), items })
            })
            .collect();
        return vec![Tab { name: "look.tab.found", sections }];
    }
    if s.menu.search.active() {
        let mut found = found_in(s, &tabs, false);
        if found.is_empty() {
            found = found_in(s, &tabs, true);
        }
        return vec![Tab { name: "look.tab.found", sections: found }];
    }
    if let Some(keys_tab) = tabs.iter_mut().find(|tab| tab.name == KEYS_TAB)
        && !keys_tab.sections.is_empty()
    {
        let cat = s.menu.look.keys_cat.min(keys_tab.sections.len() - 1);
        let mut chosen = keys_tab.sections.remove(cat);
        if s.menu.filter != menu::ControlsFilter::All {
            let clashing = mouse::clashing();
            chosen.items.retain(|item| matches!(*item, Item::Control(i) if s.menu.filter.matches_control(i, &clashing)));
        }
        keys_tab.sections = vec![chosen];
    }
    tabs
}

const KEYS_TAB: &str = "look.tab.keys";

fn keys_category_count(s: &State) -> usize {
    all_tabs(s).into_iter().find(|t| t.name == KEYS_TAB).map_or(0, |t| t.sections.len())
}

pub(super) fn reset_keys_cursor(s: &mut State) {
    let place = &mut s.menu.look;
    let tab = place.tab;
    if place.row.len() <= tab {
        place.row.resize(tab + 1, 0);
    }
    if place.scroll.len() <= tab {
        place.scroll.resize(tab + 1, 0.0);
    }
    place.row[tab] = 0;
    place.scroll[tab] = 0.0;
    place.choosing = None;
    place.keys_cat_focus = false;
}

pub(super) fn selected_control_idx(s: &State) -> Option<usize> {
    match row_of(s) {
        Some(Item::Control(i)) => Some(i),
        _ => None,
    }
}

pub(super) fn active_keys_group(s: &State) -> Option<mouse::Group> {
    let tabs = tabs(s);
    let tab = s.menu.look.tab.min(tabs.len().saturating_sub(1));
    if tabs.get(tab).is_none_or(|t_| t_.name != KEYS_TAB) {
        return None;
    }
    s.menu.look.keys_cat.checked_sub(1).and_then(|i| mouse::Group::ALL.get(i).copied())
}

pub(super) fn jump_to_key(s: &mut State, target_key: &str) -> bool {
    let target_item = mouse::CONTROLS
        .iter()
        .position(|m| m.key == target_key)
        .map(Item::Control)
        .or_else(|| super::extra::start(target_key).map(Item::Start));
    let Some(item) = target_item else { return false };
    let all = all_tabs(s);
    if let Some((tab_idx, keys_tab)) = all.iter().enumerate().find(|(_, t_)| t_.name == KEYS_TAB)
        && let Some(cat) = keys_tab.sections.iter().position(|sec| sec.items.contains(&item))
    {
        s.menu.filter = menu::ControlsFilter::All;
        s.menu.search = pointer::Search::default();
        s.menu.find_vk = None;
        search_changed(s);
        open_tab(s, tab_idx);
        select_category(s, cat);
        let cur_tabs = tabs(s);
        if let Some(tab) = cur_tabs.get(tab_idx)
            && let Some(row) = rows(tab).iter().position(|&r| r == item)
        {
            go_to(s, row);
            ensure_visible(s);
            return true;
        }
    }
    false
}

pub(super) fn select_category(s: &mut State, cat: usize) {
    let count = keys_category_count(s);
    if count == 0 {
        return;
    }
    let place = &mut s.menu.look;
    place.keys_cat = cat.min(count - 1);
    let tab = place.tab;
    if place.row.len() <= tab {
        place.row.resize(tab + 1, 0);
    }
    if place.scroll.len() <= tab {
        place.scroll.resize(tab + 1, 0.0);
    }
    place.row[tab] = 0;
    place.scroll[tab] = 0.0;
    place.choosing = None;
    place.keys_cat_focus = false;
    s.menu.note = None;
}

/// The sections of `tabs` with only what is searched for; `deep`: by what it
/// does as well as by its name, value and section.
fn found_in(s: &State, tabs: &[Tab], deep: bool) -> Vec<Section> {
    tabs.iter()
        .flat_map(|tab| &tab.sections)
        .map(|section| Section {
            title: section.title,
            items: section.items.iter().copied().filter(|&item| found(s, item, t(section.title), deep)).collect(),
        })
        .filter(|section| !section.items.is_empty())
        .collect()
}

fn found(s: &State, item: Item, section: &str, deep: bool) -> bool {
    let message = |id: &str| (t(&format!("look.{id}.label")).to_owned(), t(&format!("look.{id}.about")).to_owned());
    let mut value = String::new();
    let mut key = "";
    let (label, about) = match item {
        Item::Heading(_) => return false,
        Item::Opt(o) => {
            let opt = &s.opts[o];
            (value, key) = (opt.display_text(opt.wanted), opt.def.key);
            (menu::setting_label(opt.def).to_owned(), menu::setting_about(opt.def).to_owned())
        }
        Item::Start(i) => {
            let o = &super::extra::STARTS[i];
            (value, key) = (super::extra::name(o.values[super::extra::current(s, i)].1).to_owned(), o.key);
            (start_text(o.key, "label"), super::extra::about(o.key))
        }
        Item::Control(idx) => {
            let meta = mouse::CONTROLS[idx];
            (value, key) = (mouse::format_binding(meta.key), meta.key);
            (mouse::control_label(&meta).to_owned(), meta.about.to_owned())
        }
        Item::Profile => {
            value = mouse::profile().label().to_owned();
            message("keys_preset")
        }
        Item::ResetControls => (t("look.rebind.reset_label").to_owned(), t("look.rebind.reset_about").to_owned()),
        Item::AdoptSharedUi => (t("look.adopt_ui.label").to_owned(), t("look.adopt_ui.about").to_owned()),
        Item::Style => message("menu_style"),
        Item::Console => message("console"),
        Item::See => message("see"),
        Item::Text => message("text"),
        Item::Blur => (tr("look.blur.label", "Interface blur"), tr("look.blur.about", "Dual-Filter Kawase frosted glass.")),
        Item::ExpertLayout => (tr("look.expert_layout.label", "Expert HUD layout"), tr("look.expert_layout.about", "Adjacent or Split Tier 3 docking.")),
        Item::TelemetryLog => (tr("look.logging.label", "Telemetry logging"), tr("look.logging.about", "Writes opt-in CSV logs (Shift+F3). Always starts off.")),
        Item::ControllerShortcuts => (
            tr("look.controller_shortcuts.label", "Controller overlay shortcuts"),
            tr("look.controller_shortcuts.about", "Hold RB + D-Pad Up (F3), RB + D-Pad Down (Settings), RB + X (CSV)."),
        ),
        Item::DiskCache => (
            tr("look.disk_cache.label", "Disk decompression cache"),
            tr("look.disk_cache.about", "Fixed-8 GB one-time hot-hash DirectStorage SSD cache (zero NVMe writes once full) or Off."),
        ),
        Item::Heap => message("heap"),
        Item::Restart => message("restart"),
    };
    s.menu.search.finds(&[&label, &value, key, section, if deep { &about } else { "" }])
}

const LIST_TOP: f32 = 171.0;
const LIST_BOTTOM: f32 = 850.0;
const LINE_H: f32 = 68.0;
const SECTION_GAP: f32 = 30.0;
const SCROLL_LINES: usize = 3;

fn tab_layout(tab: &Tab, at: usize) -> (Vec<(f32, f32)>, usize, bool, f32) {
    let mut is_heading = Vec::new();
    let mut picked = 0;
    let mut n = 0;
    for section in &tab.sections {
        if !matches!(section.items.first(), Some(Item::Heading(_))) {
            is_heading.push(true);
        }
        for item in &section.items {
            if n == at {
                picked = is_heading.len();
            }
            n += 1;
            is_heading.push(matches!(item, Item::Heading(_)));
        }
    }
    let mut ys = Vec::with_capacity(is_heading.len());
    let mut y = LIST_TOP;
    for (i, &heading) in is_heading.iter().enumerate() {
        if heading && i > 0 {
            y += if is_heading[i - 1] { 0.0 } else { SECTION_GAP };
        }
        ys.push((y, y + LINE_H));
        y += LINE_H;
    }
    let after_heading = picked > 0 && !is_heading[picked] && is_heading[picked - 1];
    (ys, picked, after_heading, (y - LIST_BOTTOM).max(0.0))
}

pub(super) fn ensure_visible(s: &mut State) {
    let tabs = tabs(s);
    if tabs.is_empty() {
        return;
    }
    let tab = s.menu.look.tab.min(tabs.len() - 1);
    let list = rows(&tabs[tab]);
    let at = s.menu.look.row.get(tab).copied().unwrap_or(0).min(list.len().saturating_sub(1));
    let (ys, picked, after_heading, max_scroll) = tab_layout(&tabs[tab], at);
    if s.menu.look.scroll.len() <= tab {
        s.menu.look.scroll.resize(tab + 1, 0.0);
    }
    let mut scroll = s.menu.look.scroll[tab].clamp(0.0, max_scroll);
    if let Some(&(_, end)) = ys.get(picked) {
        let first = if after_heading { picked - 1 } else { picked };
        if end - scroll > LIST_BOTTOM {
            scroll = end - LIST_BOTTOM;
        }
        if ys[first].0 - scroll < LIST_TOP {
            scroll = ys[first].0 - LIST_TOP;
        }
    }
    s.menu.look.scroll[tab] = scroll.clamp(0.0, max_scroll);
}

pub(super) fn scroll_by(s: &mut State, notches: i32) {
    if notches == 0 || s.menu.look.ask_reset {
        return;
    }
    let tabs = tabs(s);
    if tabs.is_empty() {
        return;
    }
    let tab = s.menu.look.tab.min(tabs.len() - 1);
    let list = rows(&tabs[tab]);
    let at = s.menu.look.row.get(tab).copied().unwrap_or(0).min(list.len().saturating_sub(1));
    let (ys, _, _, max_scroll) = tab_layout(&tabs[tab], at);
    if s.menu.look.scroll.len() <= tab {
        s.menu.look.scroll.resize(tab + 1, 0.0);
    }
    if max_scroll <= 0.5 {
        s.menu.look.scroll[tab] = 0.0;
        return;
    }
    let cur = s.menu.look.scroll[tab].clamp(0.0, max_scroll);
    let top_idx = ys.iter().position(|&(y0, _)| y0 - cur >= LIST_TOP - 0.5).unwrap_or(ys.len().saturating_sub(1));
    let step = notches.unsigned_abs() as usize * SCROLL_LINES;
    let next = if notches > 0 {
        let idx = top_idx.saturating_sub(step);
        (ys[idx].0 - LIST_TOP).clamp(0.0, max_scroll)
    } else {
        let idx = top_idx.saturating_add(step);
        if idx >= ys.len() { max_scroll } else { (ys[idx].0 - LIST_TOP).min(max_scroll) }
    };
    s.menu.look.scroll[tab] = next;
}

pub(super) fn scroll_to(s: &mut State, frac: f32) {
    if s.menu.look.ask_reset {
        return;
    }
    let tabs = tabs(s);
    if tabs.is_empty() {
        return;
    }
    let tab = s.menu.look.tab.min(tabs.len() - 1);
    let list = rows(&tabs[tab]);
    let at = s.menu.look.row.get(tab).copied().unwrap_or(0).min(list.len().saturating_sub(1));
    let (ys, _, _, max_scroll) = tab_layout(&tabs[tab], at);
    if s.menu.look.scroll.len() <= tab {
        s.menu.look.scroll.resize(tab + 1, 0.0);
    }
    if max_scroll <= 0.5 {
        s.menu.look.scroll[tab] = 0.0;
        return;
    }
    let target = frac.clamp(0.0, 1.0) * max_scroll;
    let mut best = max_scroll;
    let mut best_dist = (max_scroll - target).abs();
    for &(y0, _) in &ys {
        let stop = (y0 - LIST_TOP).clamp(0.0, max_scroll);
        let dist = (stop - target).abs();
        if dist < best_dist {
            best = stop;
            best_dist = dist;
        }
    }
    s.menu.look.scroll[tab] = best;
}

#[cfg(test)]
pub(super) fn scroll_at(s: &State) -> f32 {
    s.menu.look.scroll.get(s.menu.look.tab).copied().unwrap_or(0.0)
}

pub(super) fn search_changed(s: &mut State) {
    let place = &mut s.menu.look;
    place.choosing = None;
    if s.menu.search.active() || s.menu.find_vk.is_some() {
        if place.before.is_none() {
            place.before = Some((place.tab, std::mem::take(&mut place.row), std::mem::take(&mut place.scroll)));
        }
        (place.tab, place.row, place.scroll) = (0, vec![0], vec![0.0]);
    } else if let Some((tab, row, scroll)) = place.before.take() {
        (place.tab, place.row, place.scroll) = (tab, row, scroll);
    }
}

pub(super) fn leave_search(s: &mut State) {
    let item = tabs(s).first().and_then(|found| rows(found).get(s.menu.look.row_at()).copied());
    s.menu.search = pointer::Search::default();
    search_changed(s);
    let Some(item) = item else { return };
    if let Some(cat) = all_tabs(s)
        .into_iter()
        .find(|tab| tab.name == KEYS_TAB)
        .and_then(|tab| tab.sections.iter().position(|sec| sec.items.contains(&item)))
    {
        s.menu.look.keys_cat = cat;
    }
    let tabs = tabs(s);
    if let Some((tab, row)) = tabs.iter().enumerate().find_map(|(i, tab)| Some((i, rows(tab).iter().position(|&other| other == item)?))) {
        open_tab(s, tab);
        go_to(s, row);
        ensure_visible(s);
    }
}

/// Folds the sections `titles` or opens them, the cursor staying in its own.
pub(super) fn fold_all(s: &mut State, titles: &[&str]) {
    let at = s.menu.look.row_at();
    let heading = |s: &State| -> Vec<(usize, Item)> {
        let tabs = tabs(s);
        let list = tabs.get(s.menu.look.tab).map(rows).unwrap_or_default();
        list.into_iter().enumerate().filter(|(_, item)| matches!(item, Item::Heading(_))).collect()
    };
    let own = heading(s).into_iter().rfind(|&(i, _)| i <= at).map(|(_, item)| item);
    pointer::fold_all(s, titles);
    if let Some((row, _)) = heading(s).into_iter().find(|&(_, item)| Some(item) == own) {
        go_to(s, row);
        ensure_visible(s);
    }
}

/// Goes to the tab `tab`.
pub(super) fn open_tab(s: &mut State, tab: usize) {
    let place = &mut s.menu.look;
    (place.tab, place.choosing, place.hovered_row, place.ask_reset) = (tab, None, None, false);
}

pub(super) fn go_to(s: &mut State, row: usize) {
    let place = &mut s.menu.look;
    if place.row.len() <= place.tab {
        place.row.resize(place.tab + 1, 0);
    }
    place.row[place.tab] = row;
    place.choosing = None;
    place.keys_cat_focus = false;
}

/// The row the cursor is on gets its value `to`, as the help lists them.
pub(super) fn choose(s: &mut State, to: usize) {
    (s.menu.look.choosing, s.menu.note) = (None, None);
    if let Some(item) = row_of(s)
        && values_of(s, &item).is_some_and(|(n, _)| to < n)
    {
        set_to(s, item, to);
    }
}

fn row_of(s: &State) -> Option<Item> {
    tabs(s).get(s.menu.look.tab).and_then(|tab| rows(tab).get(s.menu.look.row_at()).copied())
}

/// What a click does on the row the cursor is on.
pub(super) fn row_kind(s: &State) -> RowKind {
    match row_of(s) {
        Some(Item::Heading(_)) => RowKind::Heading,
        Some(Item::Control(_)) => RowKind::Keys,
        Some(item) if values_of(s, &item).is_some_and(|(n, _)| n == 2) => RowKind::Switch,
        _ => RowKind::Choice,
    }
}

/// The tabs with the options there are, every option in one of them.
fn all_tabs(s: &State) -> Vec<Tab> {
    let find = |key: &str| s.opts.iter().position(|o| o.def.key == key);
    let mut placed = vec![false; s.opts.len()];
    let mut tabs: Vec<Tab> = LAYOUT
        .iter()
        .map(|(name, sections)| Tab {
            name,
            sections: sections
                .iter()
                .map(|(title, keys)| Section {
                    title,
                    items: keys
                        .iter()
                        .filter_map(|&k| {
                            if k == "*style" {
                                return Some(Item::Style);
                            }
                            if k == "*see" {
                                return Some(Item::See);
                            }
                            if k == "*text" {
                                return Some(Item::Text);
                            }
                            if k == "*blur" {
                                return Some(Item::Blur);
                            }
                            if k == "*expert_layout" {
                                return Some(Item::ExpertLayout);
                            }
                            if k == "*logging" {
                                return Some(Item::TelemetryLog);
                            }
                            if k == "*controller_shortcuts" {
                                return Some(Item::ControllerShortcuts);
                            }
                            if k == "*disk_cache" {
                                return Some(Item::DiskCache);
                            }
                            if k == "*heap" {
                                return Some(Item::Heap);
                            }
                            if k == "*restart" {
                                return Some(Item::Restart);
                            }
                            if let Some(key) = k.strip_prefix('+') {
                                return super::extra::start(key).map(Item::Start);
                            }
                            if k == "*console" {
                                return Some(Item::Console);
                            }
                            let o = find(k).filter(|&o| s.opts[o].def.page == Page::Picture)?;
                            placed[o] = true;
                            Some(Item::Opt(o))
                        })
                        .collect(),
                })
                .collect(),
        })
        .collect();
    // Tested options this layout does not name: under "Other" in the first tab.
    let other: Vec<Item> = (0..s.opts.len())
        .filter(|&o| !placed[o] && s.opts[o].def.page == Page::Picture)
        .map(Item::Opt)
        .collect();
    tabs[0].sections.push(Section { title: "look.section.other", items: other });
    // The keys, by the situation they are for, beside the Controls tab.
    if let Some(at) = tabs.iter().position(|t| t.name == "look.tab.controls") {
        let mut preset_items = vec![Item::Profile];
        if let Some(ads) = super::extra::start("ads_sensitivity") {
            preset_items.push(Item::Start(ads));
        }
        if mouse::adopt_shared_ui_preview() != (0, 0) {
            preset_items.push(Item::AdoptSharedUi);
        }
        preset_items.push(Item::ResetControls);
        let mut sections = vec![Section { title: "look.section.keys_preset", items: preset_items }];
        sections.extend(mouse::Group::ALL.into_iter().map(|group| {
            let options = super::extra::of_group(group).iter().filter_map(|key| super::extra::start(key)).map(Item::Start);
            let keys = (0..mouse::CONTROLS.len()).filter(|&i| mouse::CONTROLS[i].group == group).map(Item::Control);
            Section { title: group.title_key(), items: options.chain(keys).collect() }
        }));
        tabs.insert(at + 1, Tab { name: KEYS_TAB, sections });
    }
    let mut untested: Vec<Vec<Item>> = vec![Vec::new(); UNTESTED_TABS.len()];
    for (o, opt) in s.opts.iter().enumerate() {
        if opt.def.page == Page::Untested {
            untested[untested_tab(opt.def.key)].push(Item::Opt(o));
        }
    }
    for (name, items) in UNTESTED_TABS.iter().zip(untested) {
        tabs.push(Tab { name, sections: vec![Section { title: "look.section.untested", items }] });
    }
    for t in &mut tabs {
        t.sections.retain(|s| !s.items.is_empty());
    }
    tabs.retain(|t| !t.sections.is_empty());
    tabs
}

fn rows(tab: &Tab) -> Vec<Item> {
    tab.sections.iter().flat_map(|s| s.items.iter().copied()).collect()
}

/// A Start row's `part` text ("label" or "about"); `{0}` stands for the
/// performance panel's keys (`perf_overlay`).
fn start_text(key: &str, part: &str) -> String {
    let id = format!("look.start.{key}.{part}");
    if matches!(key, "perf_overlay" | "perf_overlay_corner") {
        larp_core::i18n::format(&id, &[&crate::modules::gameinput::mouse::perf_overlay_key_names()])
    } else {
        t(&id).to_owned()
    }
}

/// Whether the cursor is on a row of keys.
pub(super) fn on_keys(s: &State) -> bool {
    matches!(row_of(s), Some(Item::Control(_)))
}

pub(super) fn selected_float_option(s: &State) -> Option<(&'static str, String)> {
    if s.menu.look.keys_cat_focus {
        return None;
    }
    match row_of(s) {
        Some(Item::Start(i)) => {
            let key = super::extra::STARTS[i].key;
            mouse::float_option_range(key).map(|_| (key, start_text(key, "label")))
        }
        _ => None,
    }
}

fn t(key: &str) -> &str {
    larp_core::i18n::text(key)
}

fn tr(key: &str, fallback: &str) -> String {
    let val = larp_core::i18n::text(key);
    if val == key { fallback.to_owned() } else { val.to_owned() }
}

/// The new look's share of a press: `act`, the actions pressed or repeating.
/// How many values a row has and the index of the one it has, in the order
/// the help lists them; none for a row whose value is not chosen here.
fn values_of(s: &State, item: &Item) -> Option<(usize, usize)> {
    match *item {
        Item::Opt(o) if !s.opts[o].is_env_locked() => Some((s.opts[o].choice_count() + 1, menu::index(s.opts[o].wanted).min(s.opts[o].choice_count()))),
        Item::Style => Some((2, usize::from(menu::classic(s)))),
        Item::Text => Some((TEXTS.len(), TEXTS.iter().position(|t| t.0 == text_size(s).0).unwrap_or(0))),
        Item::Blur => Some((2, usize::from(larp_gpu::overlay::scene::interface_blur_on()))),
        Item::ExpertLayout => Some((2, larp_gpu::overlay::scene::expert_layout() as usize)),
        Item::TelemetryLog => Some((2, usize::from(larp_gpu::overlay::scene::telemetry_logging_on()))),
        Item::ControllerShortcuts => Some((2, usize::from(super::controller_shortcuts_on()))),
        Item::DiskCache => {
            let st = crate::modules::dstorage::disk_cache_ui_state();
            if st.capture_mode || st.locked_by_env.is_some() {
                None
            } else {
                Some((2, usize::from(st.enabled)))
            }
        }
        Item::Heap => {
            let now = super::extra::asked().or(super::extra::heap().flatten());
            Some((super::extra::HEAPS.len(), super::extra::HEAPS.iter().position(|&mb| Some(mb) == now).unwrap_or(0)))
        }
        Item::Start(i) if !super::extra::fixed(s, i) => Some((super::extra::STARTS[i].values.len(), super::extra::current(s, i))),
        Item::See => Some((menu::SEES.len(), menu::SEES.iter().position(|&v| v == menu::see(s)).unwrap_or(0))),
        Item::Console if !menu::console_fixed(s) => Some((2, usize::from(menu::series_s(s)))),
        Item::Profile => Some((mouse::Profile::ALL.len(), profile_index())),
        _ => None,
    }
}

fn profile_index() -> usize {
    let now = mouse::profile();
    mouse::Profile::ALL.iter().position(|&p| p == now).unwrap_or(0)
}

fn choose_profile(s: &mut State, p: mouse::Profile) {
    if p == mouse::profile() {
        return;
    }
    s.menu.note = Some(match mouse::set_profile(p) {
        Ok(path) => {
            println!("controls       menu: preset -> {} (written to {})", p.as_str(), path.display());
            let file = path.file_name().unwrap_or_default().to_string_lossy();
            larp_core::i18n::format("look.controls.preset_saved", &[&p.label(), &file])
        }
        Err(e) => larp_core::i18n::format("look.controls.preset_save_failed", &[&p.label(), &e]),
    });
}

fn apply_disk_cache_toggle(s: &mut State, enable: bool) {
    match crate::modules::dstorage::set_disk_cache_enabled(enable) {
        Ok(()) => {
            let val = if enable { "hot_hash" } else { "off" };
            menu::set_value(s, "dstorage_disk_cache", Some(val));
            s.menu.note = None;
        }
        Err("missing_manifest") => {
            s.menu.note = Some(tr(
                "look.disk_cache.missing_manifest",
                "No hot_hashes.bin found — run once with LARP_DSTORAGE_HOT_PROFILE=1 to capture hot entries, or use Off.",
            ));
        }
        Err("needs_restart") => {
            menu::set_value(s, "dstorage_disk_cache", Some("hot_hash"));
            s.menu.note = Some(tr(
                "look.disk_cache.needs_restart",
                "Saved Hot-Hash 8 GB — restart once to replace the active legacy store.",
            ));
        }
        Err(why) => {
            s.menu.note = Some(why.to_owned());
        }
    }
}

/// The row given its value `to`, an index as [`values_of`] counts.
fn set_to(s: &mut State, item: Item, to: usize) {
    match item {
        Item::Opt(o) => {
            if menu::index(s.opts[o].wanted).min(s.opts[o].choice_count()) != to || s.opts[o].env.is_some() {
                menu::change(s, o, menu::pick(to));
            }
        }
        Item::Style => {
            if (to == 1) != menu::classic(s) {
                menu::switch_style(s);
            }
        }
        Item::Text => menu::set_value(s, "text", (to != 0).then_some(TEXTS[to].0)),
        Item::Blur => {
            let on = to == 1;
            menu::set_value(s, "interface_blur", Some(if on { "1" } else { "0" }));
            larp_gpu::overlay::scene::set_interface_blur(on);
        }
        Item::ExpertLayout => {
            let layout = larp_gpu::overlay::scene::ExpertLayout::from_u8(to as u8);
            menu::set_value(s, "expert_layout", Some(layout.as_setting()));
            larp_gpu::overlay::scene::set_expert_layout(layout);
        }
        Item::TelemetryLog => {
            larp_gpu::overlay::perf::set_logging(to == 1);
        }
        Item::ControllerShortcuts => {
            let on = to == 1;
            menu::set_value(s, "controller_overlay_shortcuts", Some(if on { "1" } else { "0" }));
            super::set_controller_shortcuts(on);
        }
        Item::DiskCache => apply_disk_cache_toggle(s, to == 1),
        Item::Heap => {
            let mb = super::extra::HEAPS[to];
            let now = super::extra::asked().or(super::extra::heap().flatten());
            if Some(mb) != now && !super::extra::set_heap(mb) {
                s.menu.note = Some(t("look.heap.refused").to_owned());
            }
        }
        Item::Start(i) => {
            if !super::extra::selection(s, i).selected(to) {
                super::extra::set(s, i, to);
            }
        }
        Item::See => menu::set_see(s, menu::SEES[to]),
        Item::Console => {
            if (to == 1) != menu::series_s(s) {
                menu::switch_console(s);
            }
        }
        Item::Profile => choose_profile(s, mouse::Profile::ALL[to]),
        Item::Heading(_) | Item::Control(_) | Item::ResetControls | Item::AdoptSharedUi | Item::Restart => {}
    }
}

/// The new look's share of a press: `act`, the actions pressed or repeating.
pub(super) fn act_on(s: &mut State, act: u32) {
    let tabs = tabs(s);
    let n = tabs.len();
    s.menu.look.row.resize(n, 0);
    s.menu.look.tab = s.menu.look.tab.min(n - 1);
    let tab = s.menu.look.tab;
    let list = rows(&tabs[tab]);
    let at = s.menu.look.row[tab].min(list.len().saturating_sub(1));
    let armed = s.menu.note.as_deref() == Some(t("look.restart.again"));
    let armed_reset_controls = s.menu.note.as_deref() == Some(t("look.rebind.reset_again"));
    s.menu.note = None;
    // Reset the tab? Yes or no, nothing else.
    if s.menu.look.ask_reset {
        if act & CONFIRM != 0 {
            for item in &list {
                if let Item::Opt(o) = *item
                    && !s.opts[o].is_env_locked()
                {
                    menu::change(s, o, None);
                }
            }
            if tabs[tab].name == KEYS_TAB {
                s.menu.note = Some(match mouse::restore_preset() {
                    Ok((p, path)) => {
                        let file = path.file_name().unwrap_or_default().to_string_lossy();
                        larp_core::i18n::format("look.controls.preset_restored", &[&p.label(), &file])
                    }
                    Err(e) => larp_core::i18n::format("look.controls.preset_restore_failed", &[&e]),
                });
            }
            s.menu.look.ask_reset = false;
        } else if act & BACK != 0 {
            s.menu.look.ask_reset = false;
        }
        return;
    }
    // Choosing from the row's list: up and down move, Enter takes, back leaves.
    if let Some(k) = s.menu.look.choosing {
        let Some((n, _)) = list.get(at).and_then(|i| values_of(s, i)) else {
            s.menu.look.choosing = None;
            return;
        };
        if act & super::menu::FAST_UP != 0 {
            s.menu.look.choosing = Some(k.saturating_sub(3));
        } else if act & super::menu::FAST_DOWN != 0 {
            s.menu.look.choosing = Some((k + 3).min(n - 1));
        } else if act & UP != 0 {
            s.menu.look.choosing = Some((k + n - 1) % n);
        } else if act & DOWN != 0 {
            s.menu.look.choosing = Some((k + 1) % n);
        } else if act & CONFIRM != 0 {
            s.menu.look.choosing = None;
            set_to(s, list[at], k);
        } else if act & BACK != 0 {
            s.menu.look.choosing = None;
        }
        return;
    }
    let has_keys_sidebar = tabs[tab].name == KEYS_TAB && !s.menu.search.active() && s.menu.find_vk.is_none();
    if !has_keys_sidebar {
        s.menu.look.keys_cat_focus = false;
    }
    if has_keys_sidebar && s.menu.look.keys_cat_focus && s.menu.look.choosing.is_none() {
        let count = keys_category_count(s);
        if act & (UP | PREV_SECTION) != 0 && count > 0 {
            let cur = s.menu.look.keys_cat.min(count - 1);
            select_category(s, (cur + count - 1) % count);
            s.menu.look.keys_cat_focus = true;
        } else if act & (DOWN | NEXT_SECTION) != 0 && count > 0 {
            let cur = s.menu.look.keys_cat.min(count - 1);
            select_category(s, (cur + 1) % count);
            s.menu.look.keys_cat_focus = true;
        } else if act & (RIGHT | CONFIRM) != 0 {
            if !list.is_empty() {
                s.menu.look.keys_cat_focus = false;
            }
        } else if act & PREV_PAGE != 0 {
            s.menu.look.keys_cat_focus = false;
            s.menu.look.tab = (tab + n - 1) % n;
        } else if act & NEXT_PAGE != 0 {
            s.menu.look.keys_cat_focus = false;
            s.menu.look.tab = (tab + 1) % n;
        } else if act & BACK != 0 {
            menu::close(s);
        }
        return;
    }
    if has_keys_sidebar && s.menu.look.choosing.is_none() && act & LEFT != 0 {
        s.menu.look.keys_cat_focus = true;
        return;
    }
    if list.is_empty() {
        // Nothing is found.
        if act & PREV_PAGE != 0 {
            s.menu.look.tab = (tab + n - 1) % n;
        } else if act & NEXT_PAGE != 0 {
            s.menu.look.tab = (tab + 1) % n;
        } else if act & BACK != 0 {
            menu::close(s);
        }
    } else if act & UP != 0 {
        s.menu.look.row[tab] = (at + list.len() - 1) % list.len();
        ensure_visible(s);
    } else if act & DOWN != 0 {
        s.menu.look.row[tab] = (at + 1) % list.len();
        ensure_visible(s);
    } else if act & super::menu::FAST_UP != 0 {
        s.menu.look.row[tab] = at.saturating_sub(4);
        ensure_visible(s);
    } else if act & super::menu::FAST_DOWN != 0 {
        s.menu.look.row[tab] = (at + 4).min(list.len() - 1);
        ensure_visible(s);
    } else if act & (PREV_SECTION | NEXT_SECTION) != 0 {
        if !s.menu.search.active() && tabs[tab].name == KEYS_TAB {
            let count = keys_category_count(s);
            if count > 0 {
                let cur = s.menu.look.keys_cat.min(count - 1);
                let next = if act & NEXT_SECTION != 0 { (cur + 1) % count } else { (cur + count - 1) % count };
                select_category(s, next);
            }
        } else {
            let firsts: Vec<usize> = tabs[tab]
                .sections
                .iter()
                .scan(0, |next, s| {
                    let first = *next;
                    *next += s.items.len();
                    Some(first)
                })
                .collect();
            s.menu.look.row[tab] = menu::other_section(&firsts, at, act & NEXT_SECTION != 0);
            ensure_visible(s);
        }
    } else if act & PREV_PAGE != 0 {
        s.menu.look.tab = (tab + n - 1) % n;
    } else if act & NEXT_PAGE != 0 {
        s.menu.look.tab = (tab + 1) % n;
    } else if act & RESET_ALL != 0 {
        // What is found is no tab to reset.
        s.menu.look.ask_reset = !s.menu.search.active();
    } else if act & CONFIRM != 0
        && let Some((n, now)) = list.get(at).and_then(|i| values_of(s, i))
        && n > 2
    {
        s.menu.look.choosing = Some(now);
    } else if act & (CLEAR_KEYS | REMOVE_KEY) != 0 {
        if let (Some(&Item::Control(idx)), Some(what)) = (list.get(at), KeyEdit::of(act)) {
            menu::edit_keys(s, idx, what);
        }
    } else if act & (LEFT | RIGHT | CONFIRM | RESET) != 0 {
        let back = act & LEFT != 0;
        match list.get(at) {
            Some(&Item::Heading(title)) => {
                if act & CONFIRM != 0 {
                    pointer::fold(s, title);
                    ensure_visible(s);
                } else if act & RESET != 0 {
                    menu::fold_all_controls(s);
                }
            }
            Some(Item::Restart) => {
                if act & CONFIRM != 0 {
                    if !armed {
                        s.menu.note = Some(t("look.restart.again").to_owned());
                    } else if !super::extra::restart() {
                        s.menu.note = Some(t("look.restart.failed").to_owned());
                    }
                }
            }
            Some(&Item::Control(idx)) => {
                if let Some(what) = KeyEdit::of(act) {
                    menu::edit_keys(s, idx, what);
                } else if !has_keys_sidebar {
                    let sideways = if back { KeyEdit::RemoveLast } else { KeyEdit::Add };
                    menu::edit_keys(s, idx, sideways);
                }
            }
            Some(Item::Profile) => {
                let n = mouse::Profile::ALL.len();
                let now = profile_index();
                let to = if act & RESET != 0 { 0 } else if back { (now + n - 1) % n } else { (now + 1) % n };
                choose_profile(s, mouse::Profile::ALL[to]);
            }
            Some(Item::AdoptSharedUi) => {
                if act & CONFIRM != 0 {
                    menu::adopt_shared_ui_with_confirm(s, None);
                }
            }
            Some(Item::ResetControls) => {
                if act & CONFIRM != 0 {
                    if !armed_reset_controls {
                        s.menu.note = Some(t("look.rebind.reset_again").to_owned());
                    } else {
                        match mouse::reset_defaults() {
                            Ok(path) => {
                                s.sync.record("sensitivity", "1.00");
                                s.sync.record("invert_y", "0");
                                s.sync.record("wheel_invert", "0");
                                s.sync.record("scroll_scope_zoom", "1");
                                s.sync.record("keyboard_layout", "auto");
                                s.sync.record("vehicle_auto_center", "auto");
                                let file = path.file_name().unwrap_or_default().to_string_lossy();
                                s.menu.note = Some(larp_core::i18n::format("look.controls.reset_saved", &[&file]));
                            }
                            Err(e) => {
                                s.menu.note = Some(larp_core::i18n::format("look.controls.reset_failed", &[&e]));
                            }
                        }
                    }
                }
            }
            Some(Item::Style) => {
                if act & RESET == 0 || menu::classic(s) {
                    menu::switch_style(s);
                }
            }
            Some(Item::Text) if act & RESET != 0 => menu::set_value(s, "text", None),
            Some(Item::Text) => step_text_size(s, back),
            Some(Item::Blur) => {
                let next = if act & RESET != 0 { true } else { !larp_gpu::overlay::scene::interface_blur_on() };
                menu::set_value(s, "interface_blur", Some(if next { "1" } else { "0" }));
                larp_gpu::overlay::scene::set_interface_blur(next);
            }
            Some(Item::ExpertLayout) => {
                let cur = larp_gpu::overlay::scene::expert_layout();
                let next = if act & RESET != 0 || cur == larp_gpu::overlay::scene::ExpertLayout::Split {
                    larp_gpu::overlay::scene::ExpertLayout::Adjacent
                } else {
                    larp_gpu::overlay::scene::ExpertLayout::Split
                };
                menu::set_value(s, "expert_layout", Some(next.as_setting()));
                larp_gpu::overlay::scene::set_expert_layout(next);
            }
            Some(Item::TelemetryLog) => {
                if act & RESET != 0 {
                    larp_gpu::overlay::perf::set_logging(false);
                } else {
                    larp_gpu::overlay::perf::toggle_logging();
                }
            }
            Some(Item::ControllerShortcuts) => {
                let next = if act & RESET != 0 { true } else { !super::controller_shortcuts_on() };
                menu::set_value(s, "controller_overlay_shortcuts", Some(if next { "1" } else { "0" }));
                super::set_controller_shortcuts(next);
            }
            Some(Item::DiskCache) => {
                let st = crate::modules::dstorage::disk_cache_ui_state();
                let next = if act & RESET != 0 { false } else { !st.enabled };
                apply_disk_cache_toggle(s, next);
            }
            Some(Item::Heap) => {
                if act & RESET == 0 {
                    let now = super::extra::asked().or(super::extra::heap().flatten());
                    let to = match now {
                        Some(1024) if !back => 2048,
                        Some(2048) if back => 1024,
                        Some(mb @ (1024 | 2048)) => mb,
                        _ => if back { 2048 } else { 1024 },
                    };
                    if Some(to) != now && !super::extra::set_heap(to) {
                        s.menu.note = Some(t("look.heap.refused").to_owned());
                    }
                }
            }
            Some(&Item::Start(i)) if super::extra::fixed(s, i) => {
                s.menu.note = Some(t("look.start.fixed").to_owned());
            }
            Some(&Item::Start(i)) => {
                let n = super::extra::STARTS[i].values.len();
                let now = super::extra::current(s, i);
                let to = if act & RESET != 0 { 0 } else if back { (now + n - 1) % n } else { (now + 1) % n };
                super::extra::set(s, i, to);
            }
            Some(Item::See) => {
                let now = menu::SEES.iter().position(|&v| v == menu::see(s)).unwrap_or(2);
                let count = menu::SEES.len();
                let to = if act & RESET != 0 {
                    menu::SEE_DEFAULT
                } else {
                    menu::SEES[if back { (now + count - 1) % count } else { (now + 1) % count }]
                };
                menu::set_see(s, to);
            }
            Some(Item::Console) if menu::console_fixed(s) => {
                s.menu.note = Some(t("look.console.cli").to_owned());
            }
            Some(Item::Console) => {
                if act & RESET == 0 || menu::series_s(s) {
                    menu::switch_console(s);
                }
            }
            Some(&Item::Opt(o)) => match s.opts[o].def.env.filter(|_| s.opts[o].is_env_locked()) {
                Some(var) => s.menu.note = Some(larp_core::i18n::format("menu.note.fixed_by_env", &[&var])),
                None if act & RESET != 0 => menu::change(s, o, None),
                None => {
                    let count = s.opts[o].choice_count() + 1;
                    let now = menu::index(s.opts[o].wanted).min(s.opts[o].choice_count());
                    let next = if back { (now + count - 1) % count } else { (now + 1) % count };
                    menu::change(s, o, menu::pick(next));
                }
            },
            None => {}
        }
    } else if act & BACK != 0 {
        menu::close(s);
    }
}

/// A row's control at the right of the list.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Control {
    /// Off or on, as a switch.
    Switch(bool),
    /// One of a list: the value, its place ("2 / 5") and both arrows.
    Choice,
}

/// A line of the list as it is laid out.
#[derive(Clone)]
#[cfg_attr(not(test), allow(dead_code))]
enum Line {
    Heading(String, Option<bool>),
    Row {
        label: String,
        value: String,
        values: Vec<String>,
        control: Control,
        dim: bool,
        pending: bool,
        conflict: bool,
        glyph: Option<larp_gpu::overlay::PadGlyph>,
    },
}

#[derive(Clone)]
#[cfg_attr(not(test), allow(dead_code))]
struct View {
    chinese: bool,
    title: String,
    tabs: Vec<String>,
    tab: usize,
    categories: Vec<(String, bool)>,
    category: usize,
    cat_focus: bool,
    filter: menu::ControlsFilter,
    find_vk: Option<u8>,
    lines: Vec<Line>,
    picked: usize,
    scroll: f32,
    help_title: String,
    help_text: String,
    options: Vec<(String, bool)>,
    /// The option the cursor is on while a value is chosen from the list.
    pub(super) choosing: Option<usize>,
    notes: Vec<String>,
    foot_note: Option<String>,
    pad: bool,
    ask_reset: bool,
    see: u8,
    /// The text's own scale (letters and button prompts, not the layout).
    text: f32,
    words: Words,
    /// The search, and whether keys go into it.
    search: (String, bool),
    /// What folds or opens every section, where there are any.
    fold_all: Option<String>,
}

/// The look's own words in the language shown.
#[derive(Clone)]
#[cfg_attr(not(test), allow(dead_code))]
struct Words {
    options: String,
    buttons: Vec<(String, char)>,
    reset_title: String,
    reset_text: String,
    yes: String,
    no: String,
}

fn upper(text: &str, chinese: bool) -> String {
    if chinese { text.to_owned() } else { text.to_uppercase() }
}

/// The sizes of the menu text: kept value, message key, scale.
const TEXTS: [(&str, &str, f32); 4] =
    [("small", "look.text.small", 1.0), ("medium", "look.text.medium", 1.12), ("large", "look.text.large", 1.25), ("xlarge", "look.text.xlarge", 1.4)];

pub(super) fn text_size(s: &State) -> (&'static str, &'static str, f32) {
    let kept = menu::value(s, "text");
    TEXTS.iter().copied().find(|t| Some(t.0) == kept.as_deref()).unwrap_or(TEXTS[0])
}

/// The next size of the text, or the one before.
pub(super) fn step_text_size(s: &mut State, back: bool) {
    let now = TEXTS.iter().position(|t| t.0 == text_size(s).0).unwrap_or(0);
    let n = TEXTS.len();
    let to = if back { (now + n - 1) % n } else { (now + 1) % n };
    menu::set_value(s, "text", (to != 0).then_some(TEXTS[to].0));
}

fn heap_name(mb: Option<u32>) -> String {
    match mb {
        Some(mb) => format!("{mb} MiB"),
        None => format!("512 MiB ({})", t("look.heap.driver_default")),
    }
}

fn console_name(series_s: bool) -> &'static str {
    if series_s { "Xbox Series S" } else { "Xbox Series X" }
}

fn view(s: &State) -> View {
    let chinese = larp_core::i18n::language().starts_with("zh");
    let tabs = tabs(s);
    let tab = s.menu.look.tab.min(tabs.len() - 1);
    let list = rows(&tabs[tab]);
    let at = s.menu.look.row.get(tab).copied().unwrap_or(0).min(list.len().saturating_sub(1));
    let style_words = [t("look.menu_style.new").to_owned(), t("look.menu_style.classic").to_owned()];
    let console_words = [console_name(false).to_owned(), console_name(true).to_owned()];
    let mut lines = Vec::new();
    let mut picked = 0;
    let mut n = 0;
    let mut pending_any = false;
    let conflicting = if !s.menu.search.active() && tabs[tab].name == KEYS_TAB
        || list.iter().any(|item| matches!(item, Item::Control(_)))
    {
        mouse::clashing()
    } else {
        Vec::new()
    };
    let (categories, category) = if !s.menu.search.active() && tabs[tab].name == KEYS_TAB {
        let cats: Vec<(String, bool)> = all_tabs(s)
            .into_iter()
            .find(|t_| t_.name == KEYS_TAB)
            .map(|t_| {
                t_.sections
                    .into_iter()
                    .map(|sec| {
                        let has_conflict = sec
                            .items
                            .iter()
                            .any(|item| matches!(*item, Item::Control(i) if conflicting.get(i) == Some(&true)));
                        (t(sec.title).to_owned(), has_conflict)
                    })
                    .collect()
            })
            .unwrap_or_default();
        let active = s.menu.look.keys_cat.min(cats.len().saturating_sub(1));
        (cats, active)
    } else {
        (Vec::new(), 0)
    };
    let folded = pointer::folded(s);
    for section in &tabs[tab].sections {
        if !matches!(section.items.first(), Some(Item::Heading(_))) {
            lines.push(Line::Heading(upper(t(section.title), chinese), None));
        }
        for item in &section.items {
            if n == at {
                picked = lines.len();
            }
            n += 1;
            lines.push(match *item {
                Item::Heading(title) => Line::Heading(upper(t(title), chinese), Some(folded.contains(title))),
                Item::Style => Line::Row {
                    label: t("look.menu_style.label").to_owned(),
                    value: style_words[usize::from(menu::classic(s))].clone(),
                    values: style_words.to_vec(),
                    control: Control::Choice,
                    dim: false,
                    pending: false,
                    conflict: false,
                    glyph: None,
                },
                Item::Restart => Line::Row {
                    label: t("look.restart.label").to_owned(),
                    value: t("look.restart.value").to_owned(),
                    values: vec![t("look.restart.value").to_owned()],
                    control: Control::Choice,
                    dim: false,
                    pending: false,
                    conflict: false,
                    glyph: None,
                },
                Item::Control(idx) => {
                    let meta = mouse::CONTROLS[idx];
                    let listening = menu::rebinding_control(s) == Some(idx);
                    let value = if listening {
                        t("look.rebind.press").to_owned()
                    } else {
                        mouse::format_binding(meta.key)
                    };
                    let inherited_or_off = matches!(
                        mouse::resolved_binding(meta.key).source,
                        mouse::Source::Ui(_) | mouse::Source::Base(_) | mouse::Source::Disabled
                    );
                    Line::Row {
                        label: mouse::control_label(&meta).to_owned(),
                        value: value.clone(),
                        values: vec![value],
                        control: Control::Choice,
                        dim: mouse::turned_off(&meta).is_some() || inherited_or_off,
                        pending: listening,
                        conflict: conflicting.get(idx) == Some(&true),
                        glyph: Some(mouse::control_glyph(meta.key)),
                    }
                }
                Item::AdoptSharedUi => {
                    let (filled, removed) = mouse::adopt_shared_ui_preview();
                    let val = larp_core::i18n::format("look.adopt_ui.value", &[&filled, &removed]);
                    Line::Row {
                        label: t("look.adopt_ui.label").to_owned(),
                        value: val.clone(),
                        values: vec![val],
                        control: Control::Choice,
                        dim: false,
                        pending: false,
                        conflict: false,
                        glyph: Some(larp_gpu::overlay::PadGlyph::App),
                    }
                }
                Item::Profile => Line::Row {
                    label: t("look.keys_preset.label").to_owned(),
                    value: mouse::profile().label().to_owned(),
                    values: mouse::Profile::ALL.iter().map(|p| p.label().to_owned()).collect(),
                    control: Control::Choice,
                    dim: false,
                    pending: false,
                    conflict: false,
                    glyph: None,
                },
                Item::ResetControls => Line::Row {
                    label: t("look.rebind.reset_label").to_owned(),
                    value: t("look.rebind.reset_value").to_owned(),
                    values: vec![t("look.rebind.reset_value").to_owned()],
                    control: Control::Choice,
                    dim: false,
                    pending: false,
                    conflict: false,
                    glyph: None,
                },
                Item::Text => Line::Row {
                    label: t("look.text.label").to_owned(),
                    value: t(text_size(s).1).to_owned(),
                    values: TEXTS.iter().map(|x| t(x.1).to_owned()).collect(),
                    control: Control::Choice,
                    dim: false,
                    pending: false,
                    conflict: false,
                    glyph: None,
                },
                Item::Blur => {
                    let on = larp_gpu::overlay::scene::interface_blur_on();
                    Line::Row {
                        label: tr("look.blur.label", "Interface blur"),
                        value: t(if on { "menu.choice.on" } else { "menu.choice.off" }).to_owned(),
                        values: vec![t("menu.choice.off").to_owned(), t("menu.choice.on").to_owned()],
                        control: Control::Switch(on),
                        dim: false,
                        pending: false,
                        conflict: false,
                        glyph: None,
                    }
                }
                Item::ExpertLayout => {
                    let layout = larp_gpu::overlay::scene::expert_layout();
                    let adj = tr("look.expert_layout.adjacent", "Adjacent");
                    let spl = tr("look.expert_layout.split", "Split");
                    Line::Row {
                        label: tr("look.expert_layout.label", "Expert HUD layout"),
                        value: if layout == larp_gpu::overlay::scene::ExpertLayout::Split { spl.clone() } else { adj.clone() },
                        values: vec![adj, spl],
                        control: Control::Choice,
                        dim: false,
                        pending: false,
                        conflict: false,
                        glyph: None,
                    }
                }
                Item::TelemetryLog => {
                    let on = larp_gpu::overlay::scene::telemetry_logging_on();
                    Line::Row {
                        label: tr("look.logging.label", "Telemetry logging"),
                        value: t(if on { "menu.choice.on" } else { "menu.choice.off" }).to_owned(),
                        values: vec![t("menu.choice.off").to_owned(), t("menu.choice.on").to_owned()],
                        control: Control::Switch(on),
                        dim: false,
                        pending: false,
                        conflict: false,
                        glyph: None,
                    }
                }
                Item::ControllerShortcuts => {
                    let on = super::controller_shortcuts_on();
                    Line::Row {
                        label: tr("look.controller_shortcuts.label", "Controller overlay shortcuts"),
                        value: t(if on { "menu.choice.on" } else { "menu.choice.off" }).to_owned(),
                        values: vec![t("menu.choice.off").to_owned(), t("menu.choice.on").to_owned()],
                        control: Control::Switch(on),
                        dim: false,
                        pending: false,
                        conflict: false,
                        glyph: None,
                    }
                }
                Item::DiskCache => {
                    let st = crate::modules::dstorage::disk_cache_ui_state();
                    let off_label = tr("look.disk_cache.off", "Off (Zero SSD)");
                    let hot_label = tr("look.disk_cache.hot_hash", "Hot-Hash 8 GB");
                    let value = if st.capture_mode {
                        tr("look.disk_cache.capture", "Capture Profile")
                    } else if st.enabled {
                        hot_label.clone()
                    } else if st.legacy_ro {
                        tr("look.disk_cache.legacy_ro", "Legacy Read-Only")
                    } else {
                        off_label.clone()
                    };
                    Line::Row {
                        label: tr("look.disk_cache.label", "Disk decompression cache"),
                        value,
                        values: vec![off_label, hot_label],
                        control: Control::Choice,
                        dim: st.capture_mode || st.locked_by_env.is_some(),
                        pending: st.needs_restart,
                        conflict: false,
                        glyph: None,
                    }
                }
                Item::Heap => {
                    let read = super::extra::heap();
                    let pending = super::extra::asked().is_some_and(|a| Some(Some(a)) != read);
                    pending_any |= pending;
                    let shown = super::extra::asked().map(Some).or(read);
                    Line::Row {
                        label: t("look.heap.label").to_owned(),
                        value: shown.map_or_else(|| t("look.heap.unknown").to_owned(), heap_name),
                        values: super::extra::HEAPS.iter().map(|&mb| heap_name(Some(mb))).collect(),
                        control: Control::Choice,
                        dim: read.is_none(),
                        pending,
                        conflict: false,
                        glyph: None,
                    }
                }
                Item::Start(i) => {
                    let o = &super::extra::STARTS[i];
                    let at = super::extra::selection(s, i);
                    let fixed = super::extra::fixed(s, i);
                    let values: Vec<String> = o.values.iter().map(|v| super::extra::name(v.1).to_owned()).collect();
                    let off_on = o.values.len() == 2 && o.values.iter().all(|v| v.1.starts_with("menu.choice.o"));
                    let typed_val = s.menu.num_edit.as_ref().filter(|ne| ne.key == o.key).map(|ne| format!("[ {}_ ]", ne.text));
                    Line::Row {
                        label: start_text(o.key, "label"),
                        value: typed_val.unwrap_or_else(|| at.custom.map_or_else(|| values[at.index].clone(), |sens| sens.to_string())),
                        control: if off_on { Control::Switch(o.values[at.index].0 == "1") } else { Control::Choice },
                        values,
                        dim: fixed,
                        pending: false,
                        conflict: false,
                        glyph: None,
                    }
                }
                Item::See => Line::Row {
                    label: t("look.see.label").to_owned(),
                    value: format!("{} %", menu::see(s)),
                    values: menu::SEES.iter().map(|v| format!("{v} %")).collect(),
                    control: Control::Choice,
                    dim: false,
                    pending: false,
                    conflict: false,
                    glyph: None,
                },
                Item::Console => {
                    let chosen = menu::series_s(s);
                    let running = crate::console::current() == crate::console::Console::SeriesS;
                    let pending = !menu::console_fixed(s) && chosen != running;
                    pending_any |= pending;
                    Line::Row {
                        label: t("look.console.label").to_owned(),
                        value: console_words[usize::from(chosen)].clone(),
                        values: console_words.to_vec(),
                        control: Control::Choice,
                        dim: menu::console_fixed(s),
                        pending,
                        conflict: false,
                        glyph: None,
                    }
                }
                Item::Opt(o) => {
                    let opt = &s.opts[o];
                    let label = menu::setting_label(opt.def).to_owned();
                    match (opt.is_env_locked(), &opt.env) {
                        (true, Some((text, _))) => Line::Row {
                            label,
                            value: text.clone(),
                            values: vec![text.clone()],
                            control: Control::Choice,
                            dim: true,
                            pending: false,
                            conflict: false,
                            glyph: None,
                        },
                        (_, env_unmatched) => {
                            let values: Vec<String> = std::iter::once(opt.display_text(None))
                                .chain((0..opt.choice_count()).map(|i| opt.display_text(Some(i))))
                                .collect();
                            let texts: Vec<&str> = opt.def.choices.iter().map(|c| c.text).collect();
                            let control = match opt.wanted {
                                Some(i) if env_unmatched.is_none() && texts == ["off", "on"] => Control::Switch(i == 1),
                                _ => Control::Choice,
                            };
                            let pending = opt.wanted != opt.running && matches!(opt.when(s.live), When::Start(_));
                            pending_any |= pending;
                            let values: Vec<String> = values.into_iter().enumerate().map(|(j, v)| with_size(s, opt, j.checked_sub(1), v)).collect();
                            let value = match env_unmatched {
                                Some((text, _)) => text.clone(),
                                None => with_size(s, opt, opt.wanted, opt.display_text(opt.wanted)),
                            };
                            Line::Row { label, value, values, control, dim: unused(s, opt), pending, conflict: false, glyph: None }
                        }
                    }
                }
            });
        }
    }
    let (help_title, help_text, options, mut notes) = match list.get(at) {
        Some(Item::Style) => (
            t("look.menu_style.label").to_owned(),
            t("look.menu_style.about").to_owned(),
            vec![(style_words[0].clone(), !menu::classic(s)), (style_words[1].clone(), menu::classic(s))],
            Vec::new(),
        ),
        Some(Item::Restart) => (
            t("look.restart.label").to_owned(),
            t("look.restart.about").to_owned(),
            Vec::new(),
            Vec::new(),
        ),
        Some(&Item::Control(idx)) => {
            let meta = mouse::CONTROLS[idx];
            let listening = menu::rebinding_control(s) == Some(idx);
            let super::extra::KeyNotes { warnings: mut notes, facts } = super::extra::key_notes(&meta);
            notes.push(t(if listening { "look.rebind.listening" } else { "look.rebind.hint" }).to_owned());
            for fact in facts {
                let tag = match fact.tone {
                    super::extra::FactTone::Accent => 'A',
                    super::extra::FactTone::Notice => 'N',
                    super::extra::FactTone::Muted => 'M',
                };
                notes.push(format!("\t{tag}\x1f{}\x1f{}", fact.label, fact.value));
            }
            (mouse::control_label(&meta).to_owned(), meta.about.to_owned(), Vec::new(), notes)
        }
        Some(Item::Profile) => (
            t("look.keys_preset.label").to_owned(),
            t("look.keys_preset.about").to_owned(),
            mouse::Profile::ALL.iter().enumerate().map(|(i, p)| (p.label().to_owned(), i == profile_index())).collect(),
            vec![format!("\t{}", t("look.keys_preset.custom"))],
        ),
        Some(Item::AdoptSharedUi) => (
            t("look.adopt_ui.label").to_owned(),
            t("look.adopt_ui.about").to_owned(),
            Vec::new(),
            Vec::new(),
        ),
        Some(Item::ResetControls) => (
            t("look.rebind.reset_label").to_owned(),
            t("look.rebind.reset_about").to_owned(),
            Vec::new(),
            Vec::new(),
        ),
        Some(Item::Text) => (
            t("look.text.label").to_owned(),
            t("look.text.about").to_owned(),
            TEXTS.iter().map(|x| (t(x.1).to_owned(), x.0 == text_size(s).0)).collect(),
            Vec::new(),
        ),
        Some(Item::Blur) => {
            let on = larp_gpu::overlay::scene::interface_blur_on();
            (
                tr("look.blur.label", "Interface blur"),
                tr("look.blur.about", "Dual-Filter Kawase frosted glass behind Standard HUD, Expert HUD, and Settings."),
                vec![(t("menu.choice.off").to_owned(), !on), (t("menu.choice.on").to_owned(), on)],
                vec![super::file::when_localized(When::Now)],
            )
        }
        Some(Item::ExpertLayout) => {
            let split = larp_gpu::overlay::scene::expert_layout() == larp_gpu::overlay::scene::ExpertLayout::Split;
            (
                tr("look.expert_layout.label", "Expert HUD layout"),
                tr("look.expert_layout.about", "Places the Tier 3 Diagnostic module beside the Standard HUD (Adjacent) or at top-right (Split)."),
                vec![
                    (tr("look.expert_layout.adjacent", "Adjacent"), !split),
                    (tr("look.expert_layout.split", "Split"), split),
                ],
                vec![super::file::when_localized(When::Now)],
            )
        }
        Some(Item::TelemetryLog) => {
            let on = larp_gpu::overlay::scene::telemetry_logging_on();
            (
                tr("look.logging.label", "Telemetry logging"),
                tr("look.logging.about", "Writes opt-in 4 Hz CSV telemetry into logs/perf-*.csv beside the executable (Shift+F3 or RB + X). Always starts off."),
                vec![(t("menu.choice.off").to_owned(), !on), (t("menu.choice.on").to_owned(), on)],
                vec![super::file::when_localized(When::Now)],
            )
        }
        Some(Item::ControllerShortcuts) => {
            let on = super::controller_shortcuts_on();
            (
                tr("look.controller_shortcuts.label", "Controller overlay shortcuts"),
                tr("look.controller_shortcuts.about", "Enables hold chords on any controller: RB + D-Pad Up cycles F3 overlay, RB + D-Pad Down toggles Settings, RB + X toggles CSV telemetry."),
                vec![(t("menu.choice.off").to_owned(), !on), (t("menu.choice.on").to_owned(), on)],
                vec![super::file::when_localized(When::Now)],
            )
        }
        Some(Item::DiskCache) => {
            let st = crate::modules::dstorage::disk_cache_ui_state();
            let off_label = tr("look.disk_cache.off", "Off (Zero SSD)");
            let hot_label = tr("look.disk_cache.hot_hash", "Hot-Hash 8 GB");
            let mut notes = vec![super::file::when_localized(When::Now)];
            if st.capture_mode {
                notes.push("Capture mode active (LARP_DSTORAGE_HOT_PROFILE=1).".to_owned());
            } else if let Some(v) = st.locked_by_env {
                notes.push(format!("Locked by LARP_DSTORAGE_HOT_HASH={}.", if v { "1" } else { "0" }));
            } else if st.missing_manifest {
                notes.push(tr(
                    "look.disk_cache.missing_manifest",
                    "No hot_hashes.bin found — run once with LARP_DSTORAGE_HOT_PROFILE=1 to capture hot entries, or use Off.",
                ));
            }
            (
                tr("look.disk_cache.label", "Disk decompression cache"),
                tr("look.disk_cache.about", "Fixed-8 GB one-time hot-hash DirectStorage SSD cache (zero NVMe writes once full) or Off."),
                vec![(off_label, !st.enabled), (hot_label, st.enabled)],
                notes,
            )
        }
        Some(Item::Heap) => {
            let read = super::extra::heap();
            let mut notes = vec![t("look.heap.admin").to_owned()];
            if read.is_none() {
                notes.push(t("look.heap.unknown").to_owned());
            }
            if let Some(a) = super::extra::asked() {
                notes.push(format!("\t{}", larp_core::i18n::format("look.heap.asked", &[&heap_name(Some(a))])));
            }
            (
                t("look.heap.label").to_owned(),
                t("look.heap.about").to_owned(),
                super::extra::HEAPS.iter().map(|&mb| (heap_name(Some(mb)), read == Some(Some(mb)))).collect(),
                notes,
            )
        }
        Some(&Item::Start(i)) => {
            let o = &super::extra::STARTS[i];
            let at = super::extra::selection(s, i);
            let mut notes = if super::extra::live_now(o) {
                Vec::new()
            } else if matches!(o.store, super::extra::Store::KeyboardDriving) {
                // Off the supported build a restart does not turn it on either.
                vec![t("look.start.unsupported_build").to_owned()]
            } else {
                vec![t("look.console.next").to_owned()]
            };
            if super::extra::fixed(s, i) {
                notes.push(larp_core::i18n::format("look.start.fixed_by", &[&o.first.unwrap_or("")]));
            }
            (
                start_text(o.key, "label"),
                super::extra::about(o.key),
                o.values.iter().enumerate().map(|(j, v)| (super::extra::name(v.1).to_owned(), at.selected(j))).collect(),
                notes,
            )
        }
        Some(Item::See) => (
            t("look.see.label").to_owned(),
            t("look.see.about").to_owned(),
            menu::SEES.iter().map(|&v| (format!("{v} %"), v == menu::see(s))).collect(),
            Vec::new(),
        ),
        Some(Item::Console) => {
            let chosen = menu::series_s(s);
            let running = crate::console::current() == crate::console::Console::SeriesS;
            let mut notes = vec![t("look.console.next").to_owned()];
            if menu::console_fixed(s) {
                notes.push(t("look.console.cli").to_owned());
            }
            notes.push(format!("\t{}", larp_core::i18n::format("menu.status.this_run", &[&console_name(running)])));
            (
                t("look.console.label").to_owned(),
                t("look.console.about").to_owned(),
                vec![(console_words[0].clone(), !chosen), (console_words[1].clone(), chosen)],
                notes,
            )
        }
        Some(&Item::Opt(o)) => {
            let opt = &s.opts[o];
            // The default named for whose it is: the game's or the layer's.
            let layer = opt.def.target.layer_default().is_some();
            let short = larp_core::i18n::text(if layer { "menu.value.default" } else { "menu.value.title" });
            let shown = opt.display_text(None);
            let whose = t(if layer { "look.default.layer_name" } else { "look.default.title_name" });
            // "Default (Larp): DLSS ...", the value known after a colon.
            let detail = shown.strip_prefix(short).map(str::trim).and_then(|d| d.strip_prefix('(')).and_then(|d| d.strip_suffix(')'));
            let default_text = match detail {
                Some(d) if !d.is_empty() => format!("{whose}: {d}"),
                _ => whose.to_owned(),
            };
            let mut options = vec![(with_size(s, opt, None, default_text), opt.wanted.is_none())];
            options.extend((0..opt.choice_count()).map(|i| (with_size(s, opt, Some(i), opt.display_text(Some(i))), opt.wanted == Some(i))));
            let mut notes = Vec::new();
            if matches!(opt.def.key, "scaling_mode" | "upscaler_mode") {
                let (w, h) = output_size(s);
                notes.push(larp_core::i18n::format("look.res.output", &[&format!("{w} × {h}")]));
                if unused(s, opt) {
                    notes.push(t(if opt.def.key == "scaling_mode" { "look.res.unused_upscaler" } else { "look.res.needs_upscaler" }).to_owned());
                }
            }
            match (opt.env.as_ref().filter(|_| opt.is_env_locked()), opt.def.env) {
                (Some((text, _)), Some(var)) => notes.push(larp_core::i18n::format("menu.effect.env", &[&var, text])),
                _ => {
                    let when = opt.when(s.live);
                    let soon = matches!(when, When::Now | When::Reset);
                    let running = if opt.wanted != opt.running && !soon {
                        larp_core::i18n::format("menu.status.this_run", &[&opt.display_text(opt.running)])
                    } else {
                        super::ours_status(opt.def.target)
                    };
                    // A line after a tab: plain help under the pink note, in white.
                    notes.push(format!("{}\t{running}", super::file::when_localized(when)));
                }
            }
            if !opt.is_env_locked() {
                // What the first value, the default, is.
                let key = if opt.def.target.layer_default().is_some() { "look.default.layer" } else { "look.default.title" };
                notes.push(format!("	{}", t(key)));
            }
            if s.manager.is_none() && opt.def.target.in_block() {
                notes.push(t("menu.status.no_hooks").to_owned());
            }
            (menu::setting_label(opt.def).to_owned(), menu::setting_about(opt.def).to_owned(), options, notes)
        }
        Some(&Item::Heading(title)) => (t(title).to_owned(), t("look.fold.hint").to_owned(), Vec::new(), Vec::new()),
        None => (t("look.search.label").to_owned(), t("look.search.none").to_owned(), Vec::new(), Vec::new()),
    };
    if s.menu.search.typing {
        notes.extend(t("look.search.hint").split("   ").map(|hint| format!("\t{hint}")));
    }
    if tabs[tab].sections.iter().any(|s| s.title == "look.section.untested") {
        notes.push(format!("\t{}", t("menu.page_about.untested")));
    }
    let active_group = active_keys_group(s);
    let foot_note = match &s.menu.note {
        Some(note) => Some(note.clone()),
        None if pending_any => Some(t("look.pending_restart").to_owned()),
        None if matches!(active_group, Some(mouse::Group::Ui | mouse::Group::Base)) => {
            Some(t("look.controls.cascade_short").to_owned())
        }
        None => None,
    };
    let headings: Vec<&str> = list.iter().filter_map(|item| if let Item::Heading(title) = item { Some(*title) } else { None }).collect();
    let all_folded = headings.iter().all(|&title| folded.contains(title));
    View {
        chinese,
        search: (pointer::search_text(s), s.menu.search.typing),
        fold_all: (!headings.is_empty()).then(|| t(if all_folded { "look.fold.open_all" } else { "look.fold.close_all" }).to_owned()),
        title: t("look.title").to_owned(),
        tabs: tabs.iter().map(|t_| upper(t(t_.name), chinese)).collect(),
        tab,
        categories,
        category,
        cat_focus: s.menu.look.keys_cat_focus,
        filter: s.menu.filter,
        find_vk: s.menu.find_vk,
        lines,
        picked,
        scroll: s.menu.look.scroll.get(tab).copied().unwrap_or(0.0),
        help_title: upper(&help_title, chinese),
        help_text,
        options,
        choosing: s.menu.look.choosing,
        notes,
        foot_note,
        pad: s.menu.look.pad,
        ask_reset: s.menu.look.ask_reset,
        see: menu::see(s),
        text: text_size(s).2,
        words: Words {
            options: t("look.options").to_owned(),
            buttons: [
                (upper(t("look.foot.reset_all"), chinese), 'Y'),
                (upper(t("look.foot.reset_default"), chinese), 'X'),
                (upper(t("look.foot.switch_tab"), chinese), 'T'),
                (upper(t("look.foot.select"), chinese), 'A'),
                (upper(t("look.foot.back"), chinese), 'B'),
            ]
            .into_iter()
            .filter(|&(_, key)| !s.menu.search.active() || !matches!(key, 'Y' | 'T'))
            .collect(),
            reset_title: upper(t("look.reset.title"), chinese),
            reset_text: t("look.reset.text").to_owned(),
            yes: upper(t("look.reset.yes"), chinese),
            no: upper(t("look.reset.no"), chinese),
        },
    }
}

fn opt_of<'a>(s: &'a State, key: &str) -> Option<&'a super::Opt> {
    s.opts.iter().find(|o| o.def.key == key)
}

/// The value an option has in the file (the environment's first), if any.
fn value_of(opt: &super::Opt) -> Option<f64> {
    match &opt.env {
        Some((_, v)) => Some(*v),
        None => opt.wanted.map(|i| opt.def.choices[i].value),
    }
}

/// The output size chosen (at the next start), else the console's default.
fn output_size(s: &State) -> (u32, u32) {
    match opt_of(s, "resolution").and_then(value_of) {
        Some(v) => larp_game::settings::size_of(v),
        None if crate::console::current() == crate::console::Console::SeriesS => (1920, 1080),
        None => (3840, 2160),
    }
}

/// Whether DLSS or FSR upscales (the default is the layer's DLSS or FSR).
fn upscaler_on(s: &State) -> bool {
    opt_of(s, "upscaler").and_then(value_of).is_none_or(|v| v != 0.0)
}

/// Whether the option does nothing as the others stand.
fn unused(s: &State, opt: &super::Opt) -> bool {
    match opt.def.key {
        "scaling_mode" => upscaler_on(s),
        "upscaler_mode" => !upscaler_on(s),
        _ => false,
    }
}

/// The render size of a value of the render scale or of the upscaler's mode,
/// after its name: "2/3 · 1280 × 720".
fn with_size(s: &State, opt: &super::Opt, pick: Option<usize>, text: String) -> String {
    let (w, h) = output_size(s);
    let size = match opt.def.key {
        "scaling_mode" => {
            let i = match pick {
                Some(i) => Some(i),
                None => opt.title.map(|v| v as usize),
            };
            i.and_then(|i| opt.def.choices.get(i)).and_then(|c| {
                let (a, b) = c.text.split_once('/')?;
                let (a, b): (f64, f64) = (a.parse().ok()?, b.parse().ok()?);
                Some(((w as f64 * a / b).round() as u32, (h as f64 * a / b).round() as u32))
            })
        }
        "upscaler_mode" => {
            let r = match &opt.env {
                Some((_, v)) => *v,
                None => pick.map_or(0.5, |i| opt.def.choices[i].value),
            };
            let side = |x: u32| (((x as f64 * r) / 16.0).round() as u32 * 16).max(16);
            Some((side(w), side(h)))
        }
        _ => None,
    };
    match size {
        Some((a, b)) => format!("{text} · {a} × {b}"),
        None => text,
    }
}

/// Builds concise single-word pill (`NOW` / `RESETS` / `RESTART`) + effect explanation
/// for the upper hover/focus status strip and picker sub-modal header.
fn describe_item_effect(
    s: &State,
    item: Item,
) -> (Option<(String, larp_gpu::overlay::scene::MenuTiming)>, Option<String>) {
    use larp_gpu::overlay::scene::MenuTiming;
    match item {
        Item::Opt(o) => {
            let opt = &s.opts[o];
            if let Some((val, _)) = &opt.env && opt.is_env_locked() {
                let var = opt.def.env.unwrap_or("ENV");
                return (
                    Some(("LOCKED".to_owned(), MenuTiming::NextStart)),
                    Some(format!("Overridden by {var}={val}.")),
                );
            }
            match opt.when(s.live) {
                When::Now => (
                    Some(("NOW".to_owned(), MenuTiming::Now)),
                    Some("Applies immediately.".to_owned()),
                ),
                When::Reset => (
                    Some(("RESETS".to_owned(), MenuTiming::NowResets)),
                    Some("Applies immediately — recreates renderer resources briefly.".to_owned()),
                ),
                When::Start(_) => {
                    let env_hint = opt.def.env.map(|v| format!(" ({v})")).unwrap_or_default();
                    (
                        Some(("RESTART".to_owned(), MenuTiming::NextStart)),
                        Some(format!("Applies on next launch{env_hint}.")),
                    )
                }
            }
        }
        Item::Blur
        | Item::ExpertLayout
        | Item::TelemetryLog
        | Item::ControllerShortcuts
        | Item::Text
        | Item::See
        | Item::Profile
        | Item::Style => (
            Some(("NOW".to_owned(), MenuTiming::Now)),
            Some("Applies immediately.".to_owned()),
        ),
        Item::Control(_) | Item::ResetControls | Item::AdoptSharedUi => (
            Some(("NOW".to_owned(), MenuTiming::Now)),
            Some("Applies immediately and saves to controls.ini.".to_owned()),
        ),
        Item::DiskCache => {
            let st = crate::modules::dstorage::disk_cache_ui_state();
            if st.capture_mode {
                (
                    Some(("CAPTURE".to_owned(), MenuTiming::NowResets)),
                    Some("Capture Mode active (LARP_DSTORAGE_HOT_PROFILE=1) — 0 SSD store I/O; collecting hot hashes.".to_owned()),
                )
            } else if st.locked_by_env == Some(false) {
                (
                    Some(("LOCKED".to_owned(), MenuTiming::NextStart)),
                    Some("Overridden by LARP_DSTORAGE_HOT_HASH=0 (0 SSD I/O).".to_owned()),
                )
            } else if st.missing_manifest {
                (
                    Some(("NOW".to_owned(), MenuTiming::Now)),
                    Some("No hot_hashes.bin found — run once with LARP_DSTORAGE_HOT_PROFILE=1 to capture hot entries, or use Off.".to_owned()),
                )
            } else if st.needs_restart {
                (
                    Some(("RESTART".to_owned(), MenuTiming::NextStart)),
                    Some("Restart once to replace the active legacy store with Hot-Hash 8 GB.".to_owned()),
                )
            } else if st.enabled && st.locked_read_only {
                (
                    Some(("NOW".to_owned(), MenuTiming::Now)),
                    Some(format!(
                        "Hot-Hash 8 GB active — complete & locked read-only ({}/{} entries, {} MB, 0 NVMe writes).",
                        st.stored, st.manifest_total, st.store_mb
                    )),
                )
            } else if st.enabled {
                (
                    Some(("NOW".to_owned(), MenuTiming::Now)),
                    Some(format!(
                        "Hot-Hash 8 GB active — populating one-time hot entries ({}/{} entries, {} MB).",
                        st.stored, st.manifest_total, st.store_mb
                    )),
                )
            } else if st.legacy_ro {
                (
                    Some(("NOW".to_owned(), MenuTiming::Now)),
                    Some("Legacy store read-only fallback (no hot_hashes.bin yet). Switch to Off for 0 SSD I/O.".to_owned()),
                )
            } else {
                (
                    Some(("NOW".to_owned(), MenuTiming::Now)),
                    Some("Applies immediately — Off uses pure RAM cache with 0 SSD store I/O.".to_owned()),
                )
            }
        }
        Item::Console => (
            Some(("RESTART".to_owned(), MenuTiming::NextStart)),
            Some("Applies on next launch (--console).".to_owned()),
        ),
        Item::Heap | Item::Restart => (
            Some(("RESTART".to_owned(), MenuTiming::NextStart)),
            Some("Applies on next launch.".to_owned()),
        ),
        Item::Start(idx) => {
            let o = &super::extra::STARTS[idx];
            if o.key == "ray_denoiser" {
                let m = larp_gpu::denoise::mode();
                let (pill, timing) = if m == larp_gpu::denoise::RayDenoiserMode::BeerRr {
                    ("RESETS".to_owned(), MenuTiming::NowResets)
                } else {
                    ("NOW".to_owned(), MenuTiming::Now)
                };
                (Some((pill, timing)), Some(larp_gpu::denoise::hover_status()))
            } else if o.key == "rr_preset" {
                let status = if larp_gpu::dlss::rr_dll_present() {
                    format!(
                        "Active RR preset {} · nvngx_dlssd.dll detected (recreates NGX RR live).",
                        larp_gpu::rr::preset_letter()
                    )
                } else {
                    "nvngx_dlssd.dll missing in bin\\ or bin\\dlss\\ — Beer RR unavailable.".to_owned()
                };
                (Some(("RESETS".to_owned(), MenuTiming::NowResets)), Some(status))
            } else if o.key == "beer_rr_scope" {
                (
                    Some(("NOW".to_owned(), MenuTiming::Now)),
                    Some("Applies immediately — Reflections Only avoids indirect lighting flicker.".to_owned()),
                )
            } else if o.key == "denoise_skip_title" {
                (
                    Some(("NOW".to_owned(), MenuTiming::Now)),
                    Some("Applies immediately — Auto keeps TemporalResolve2 active for safe camera/stat extraction.".to_owned()),
                )
            } else if super::extra::live_now(o) {
                (
                    Some(("NOW".to_owned(), MenuTiming::Now)),
                    Some("Applies immediately.".to_owned()),
                )
            } else {
                let env_hint = o.first.map(|v| format!(" ({v})")).unwrap_or_default();
                (
                    Some(("RESTART".to_owned(), MenuTiming::NextStart)),
                    Some(format!("Applies on next launch{env_hint}.")),
                )
            }
        }
        Item::Heading(_) => (None, None),
    }
}

/// Converts `View` + `State` into a typed native D3D12 `MenuScene` rendered
/// directly by `larp_gpu::overlay::gpu` ("Smoked Obsidian & Lucia Terracotta").
fn to_menu_scene(v: &View, s: &State) -> larp_gpu::overlay::scene::MenuScene {
    use larp_gpu::overlay::scene::{
        Accent, MenuCategoryItem, MenuChoiceItem, MenuControl, MenuInputDevice, MenuPromptItem,
        MenuRowKind, MenuScene,
    };

    let tabs_data = tabs(s);
    let tab_items = tabs_data.get(v.tab).map(rows).unwrap_or_default();
    let active_item_idx = s.menu.look.row.get(v.tab).copied().unwrap_or(0);
    let (_, _, _, max_scroll) = tabs_data
        .get(v.tab)
        .map(|tab| tab_layout(tab, active_item_idx))
        .unwrap_or_else(|| (Vec::new(), 0, false, 0.0));
    let scroll_frac = if max_scroll > 0.0 {
        (v.scroll / max_scroll).clamp(0.0, 1.0)
    } else {
        0.0
    };

    let hovered_item_idx = s.menu.look.hovered_row;

    // Map every item in `v.lines` to a clean 2-column row (zero timing pills on rows).
    let mut item_cursor = 0usize;
    let mut full_rows: Vec<(MenuRowKind, Option<usize>)> = Vec::with_capacity(v.lines.len());
    for (line_idx, line) in v.lines.iter().enumerate() {
        match line {
            Line::Heading(title, None) => {
                full_rows.push((MenuRowKind::Section { title: title.clone(), folded: None }, None));
            }
            Line::Heading(title, Some(folded)) => {
                let ii = item_cursor;
                item_cursor += 1;
                full_rows.push((MenuRowKind::Section { title: title.clone(), folded: Some(*folded) }, Some(ii)));
            }
            Line::Row { label, value, control, dim, pending, conflict, .. } => {
                let ii = item_cursor;
                item_cursor += 1;
                let item = tab_items.get(ii).copied();
                let mc = match item {
                    Some(Item::Control(_)) => MenuControl::Keybind {
                        value: value.clone(),
                        listening: menu::rebinding_control(s).is_some() && line_idx == v.picked,
                        conflict: *conflict,
                    },
                    Some(Item::Restart | Item::ResetControls | Item::AdoptSharedUi) => {
                        MenuControl::Action { value: value.clone() }
                    }
                    _ => match control {
                        Control::Switch(on) => MenuControl::Switch(*on),
                        Control::Choice => MenuControl::Stepper { value: value.clone() },
                    },
                };
                full_rows.push((
                    MenuRowKind::Option {
                        label: label.clone(),
                        control: mc,
                        dim: *dim,
                        selected: line_idx == v.picked,
                        hovered: hovered_item_idx == Some(ii),
                        pending: *pending,
                    },
                    Some(ii),
                ));
            }
        }
    }

    // Window visible rows cleanly around `scroll_frac` (~8 generous rows fit inside 720 dp modal).
    const VISIBLE_WINDOW: usize = 8;
    let total_lines = full_rows.len();
    let max_start = total_lines.saturating_sub(VISIBLE_WINDOW);
    let mut start = ((scroll_frac * max_start as f32).round() as usize).min(max_start);
    if v.picked < start {
        start = v.picked;
    } else if v.picked >= start + VISIBLE_WINDOW {
        start = v.picked + 1 - VISIBLE_WINDOW;
    }
    let end = (start + VISIBLE_WINDOW).min(total_lines);
    let mut rows_out = Vec::with_capacity(end - start);
    let mut indices_out = Vec::with_capacity(end - start);
    for (r, idx) in full_rows.into_iter().skip(start).take(end - start) {
        rows_out.push(r);
        indices_out.push(idx);
    }

    let option_total = tab_items.len().max(1);
    let counter_cur = (active_item_idx + 1).min(option_total);
    let counter_text = format!("{counter_cur} / {option_total}");

    let search_count = if s.menu.search.active() {
        let matched = full_rows_count_options(&tab_items);
        let all_opts: usize = all_tabs(s).iter().map(|t| rows(t).len()).sum();
        Some((matched, all_opts))
    } else {
        None
    };

    let categories: Vec<MenuCategoryItem> = v
        .categories
        .iter()
        .enumerate()
        .map(|(i, (label, conflict))| MenuCategoryItem {
            label: label.clone(),
            selected: i == v.category,
            conflict: *conflict,
        })
        .collect();

    let is_keys_tab = !categories.is_empty();
    let filter_pills = if is_keys_tab {
        menu::ControlsFilter::ALL
            .iter()
            .map(|&f| (f.label().to_owned(), f == v.filter))
            .collect()
    } else {
        Vec::new()
    };

    let find_key_label = is_keys_tab.then(|| {
        let active = s.menu.find_key_listening || v.find_vk.is_some();
        let label = if let Some(vk) = v.find_vk {
            format!("VK {vk:#04x}")
        } else {
            tr("look.controls.find_key", "Find Key")
        };
        (label, active)
    });
    let undo_label = (is_keys_tab && mouse::can_undo()).then(|| tr("look.controls.undo", "Undo"));
    let reset_cat_label = is_keys_tab.then(|| tr("look.controls.reset_cat", "Reset Category"));

    let focused_item = tab_items.get(active_item_idx).copied();
    let effect_item = hovered_item_idx
        .and_then(|ii| tab_items.get(ii).copied())
        .or_else(|| (!s.menu.search.typing).then_some(focused_item).flatten());
    let (effect_pill, effect_text) = match effect_item {
        Some(item) => describe_item_effect(s, item),
        None => (None, None),
    };

    let mut status_line = v.foot_note.as_ref().map(|n| (n.clone(), Accent::Warning));
    if status_line.is_none()
        && let Some(active_csv) = larp_gpu::overlay::scene::telemetry_logging_path()
    {
        status_line = Some((format!("CSV active: {active_csv}"), Accent::Healthy));
    } else if status_line.is_none()
        && matches!(focused_item, Some(Item::TelemetryLog))
    {
        let dir = larp_gpu::overlay::scene::default_telemetry_log_dir_display();
        status_line = Some((format!("CSV output folder: {dir}"), Accent::Secondary));
    }

    let input_device = if !v.pad {
        MenuInputDevice::KeyCaps
    } else if larp_game::prompts::active_style() == larp_game::prompts::Style::PlayStation {
        MenuInputDevice::PlayStation
    } else {
        MenuInputDevice::Xbox
    };

    let prompts = match input_device {
        MenuInputDevice::Xbox => vec![
            MenuPromptItem { keys: "D-Pad".into(), action: tr("look.foot.move", "Move") },
            MenuPromptItem { keys: "LB/RB".into(), action: tr("look.foot.switch_tab", "Tab") },
            MenuPromptItem { keys: "A".into(), action: tr("look.foot.select", "Select") },
            MenuPromptItem { keys: "B".into(), action: tr("look.foot.back", "Back") },
            MenuPromptItem { keys: "X".into(), action: tr("look.foot.reset", "Reset") },
            MenuPromptItem { keys: "Y".into(), action: tr("look.foot.search", "Search") },
            MenuPromptItem { keys: "LT".into(), action: tr("look.foot.peek", "Peek") },
        ],
        MenuInputDevice::PlayStation => vec![
            MenuPromptItem { keys: "D-Pad".into(), action: tr("look.foot.move", "Move") },
            MenuPromptItem { keys: "L1/R1".into(), action: tr("look.foot.switch_tab", "Tab") },
            MenuPromptItem { keys: "Cross".into(), action: tr("look.foot.select", "Select") },
            MenuPromptItem { keys: "Circle".into(), action: tr("look.foot.back", "Back") },
            MenuPromptItem { keys: "Square".into(), action: tr("look.foot.reset", "Reset") },
            MenuPromptItem { keys: "Triangle".into(), action: tr("look.foot.search", "Search") },
            MenuPromptItem { keys: "L2".into(), action: tr("look.foot.peek", "Peek") },
        ],
        MenuInputDevice::KeyCaps => vec![
            MenuPromptItem { keys: "↑/↓".into(), action: tr("look.foot.move", "Move") },
            MenuPromptItem { keys: "←/→".into(), action: tr("look.foot.adjust", "Adjust") },
            MenuPromptItem { keys: "Q/E".into(), action: tr("look.foot.switch_tab", "Tab") },
            MenuPromptItem { keys: "Enter".into(), action: tr("look.foot.select", "Edit") },
            MenuPromptItem { keys: "Alt".into(), action: tr("look.foot.peek", "Peek") },
            MenuPromptItem { keys: "Esc".into(), action: tr("look.foot.back", "Close") },
        ],
    };

    let (picker_title, choices) = if let Some(choosing_idx) = v.choosing {
        let sel = choosing_idx.min(v.options.len().saturating_sub(1));
        let items = v
            .options
            .iter()
            .enumerate()
            .map(|(idx, (label, current))| MenuChoiceItem {
                label: label.clone(),
                current: *current,
                selected: idx == sel,
            })
            .collect();
        (Some(v.help_title.clone()), items)
    } else {
        (None, Vec::new())
    };

    let ask_reset = v.ask_reset.then(|| {
        (
            v.words.reset_title.clone(),
            v.words.reset_text.clone(),
            v.words.yes.clone(),
            v.words.no.clone(),
        )
    });

    MenuScene {
        title: "DarlingLucia".to_owned(),
        subtitle: tr("look.subtitle", "Settings"),
        version_badge: larp_gpu::overlay::perf::build_version_badge(),
        input_device,
        tabs: v.tabs.clone(),
        active_tab: v.tab,
        pad: v.pad,
        blur: larp_gpu::overlay::scene::interface_blur_on(),
        peek: menu::preview_peek(),
        text_scale: v.text,
        search_query: s.menu.search.query.clone(),
        search_placeholder: tr("look.search.start", "Search settings..."),
        search_focused: s.menu.search.typing,
        search_count,
        source_caption: tr("look.source_caption", "Read in the title's code."),
        effect_pill,
        effect_text,
        fold_all_label: v.fold_all.clone(),
        categories,
        categories_focused: v.cat_focus,
        filter_pills,
        find_key_label,
        undo_label,
        reset_cat_label,
        rows: rows_out,
        scroll_frac,
        visible_fraction: (VISIBLE_WINDOW as f32 / total_lines.max(1) as f32).clamp(0.12, 1.0),
        has_scrollbar: total_lines > VISIBLE_WINDOW,
        help_title: v.help_title.clone(),
        help_text: v.help_text.clone(),
        status_line,
        empty_text: (total_lines == 0).then(|| t("look.search.none").to_owned()),
        prompts,
        counter_text,
        picker_title,
        choices,
        ask_reset,
        row_item_indices: indices_out,
    }
}

fn full_rows_count_options(items: &[Item]) -> usize {
    items.iter().filter(|i| !matches!(i, Item::Heading(_))).count()
}

/// Shows the menu as it stands in the native D3D12 frosted-glass UI from the next present on.
pub(super) fn show(s: &State) -> bool {
    if s.opts.is_empty() {
        return false;
    }
    let v = view(s);
    larp_gpu::overlay::show_menu_scene(to_menu_scene(&v, s));
    true
}

// ---------------------------------------------------------------- painting

type Rgb = (u8, u8, u8);

#[cfg_attr(not(test), allow(dead_code))]
const PLUM_TL: Rgb = (0x5A, 0x2E, 0x63);
#[cfg_attr(not(test), allow(dead_code))]
const PLUM_BL: Rgb = (0x45, 0x24, 0x56);
#[cfg_attr(not(test), allow(dead_code))]
const PLUM_TR: Rgb = (0x92, 0x4D, 0x8A);
#[cfg_attr(not(test), allow(dead_code))]
const PLUM_BR: Rgb = (0x5B, 0x25, 0x65);
#[cfg_attr(not(test), allow(dead_code))]
const WHITE: Rgb = (0xFF, 0xFF, 0xFF);
#[cfg_attr(not(test), allow(dead_code))]
const IVORY: Rgb = (0xFB, 0xF3, 0xED);
#[cfg_attr(not(test), allow(dead_code))]
const LILAC: Rgb = (0xD5, 0xA2, 0xD4);
#[cfg_attr(not(test), allow(dead_code))]
const INK: Rgb = (0x24, 0x00, 0x38);
#[cfg_attr(not(test), allow(dead_code))]
const PINK: Rgb = (0xFD, 0x74, 0xAF);
#[cfg_attr(not(test), allow(dead_code))]
const WARN: Rgb = (0xF5, 0xB7, 0x42);
#[cfg_attr(not(test), allow(dead_code))]
const DIM: Rgb = (0xB8, 0x9C, 0xC0);

#[cfg_attr(not(test), allow(dead_code))]
const TITLE_FACE: &str = "Bahnschrift SemiBold Condensed";
const HEAD_FACE: &str = "Bahnschrift SemiBold Condensed";
#[cfg_attr(not(test), allow(dead_code))]
const BODY_FACE: &str = "Verdana";
const CHINESE_FACE: &str = "Microsoft YaHei UI";

#[repr(C)]
struct BitmapInfoHeader {
    size: u32,
    width: i32,
    height: i32,
    planes: u16,
    bit_count: u16,
    compression: u32,
    size_image: u32,
    x_pels_per_meter: i32,
    y_pels_per_meter: i32,
    clr_used: u32,
    clr_important: u32,
}

#[repr(C)]
struct BitmapInfo {
    header: BitmapInfoHeader,
    colors: [u32; 1],
}

#[repr(C)]
struct GdiSize {
    cx: i32,
    cy: i32,
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateCompatibleDC(hdc: *mut c_void) -> *mut c_void;
    fn DeleteDC(hdc: *mut c_void) -> i32;
    fn CreateDIBSection(
        hdc: *mut c_void,
        info: *const BitmapInfo,
        usage: u32,
        bits: *mut *mut c_void,
        section: *mut c_void,
        offset: u32,
    ) -> *mut c_void;
    fn SelectObject(hdc: *mut c_void, object: *mut c_void) -> *mut c_void;
    fn DeleteObject(object: *mut c_void) -> i32;
    #[allow(clippy::too_many_arguments)]
    fn CreateFontW(
        height: i32,
        width: i32,
        escapement: i32,
        orientation: i32,
        weight: i32,
        italic: u32,
        underline: u32,
        strikeout: u32,
        charset: u32,
        out_precision: u32,
        clip_precision: u32,
        quality: u32,
        pitch_and_family: u32,
        face: *const u16,
    ) -> *mut c_void;
    fn SetBkMode(hdc: *mut c_void, mode: i32) -> i32;
    fn SetTextColor(hdc: *mut c_void, color: u32) -> u32;
    fn TextOutW(hdc: *mut c_void, x: i32, y: i32, text: *const u16, count: i32) -> i32;
    fn GetTextExtentPoint32W(hdc: *mut c_void, text: *const u16, count: i32, size: *mut GdiSize) -> i32;
    fn GdiFlush() -> i32;
}

const TRANSPARENT: i32 = 1;
const ANTIALIASED_QUALITY: u32 = 4;
const DEFAULT_CHARSET: u32 = 1;

type Font = (&'static str, u32, i32);

/// A DIB section to paint on: shapes into its pixels, text with GDI as it
/// comes (GDI leaves the alpha byte of the pixels it touched at 0, which
/// [`Canvas::finish`] makes solid).
struct Canvas {
    dc: *mut c_void,
    bitmap: *mut c_void,
    old: *mut c_void,
    bits: *mut u8,
    w: i32,
    h: i32,
    fonts: HashMap<Font, *mut c_void>,
    chinese: bool,
}

#[cfg_attr(not(test), allow(dead_code))]
impl Canvas {
    fn new(w: u32, h: u32, chinese: bool) -> Option<Canvas> {
        let info = BitmapInfo {
            header: BitmapInfoHeader {
                size: size_of::<BitmapInfoHeader>() as u32,
                width: w as i32,
                height: -(h as i32),
                planes: 1,
                bit_count: 32,
                compression: 0,
                size_image: 0,
                x_pels_per_meter: 0,
                y_pels_per_meter: 0,
                clr_used: 0,
                clr_important: 0,
            },
            colors: [0],
        };
        // SAFETY: a DC and a DIB section of our own, released in `drop`.
        unsafe {
            let dc = CreateCompatibleDC(std::ptr::null_mut());
            if dc.is_null() {
                return None;
            }
            let mut bits: *mut c_void = std::ptr::null_mut();
            let bitmap = CreateDIBSection(dc, &info, 0, &mut bits, std::ptr::null_mut(), 0);
            if bitmap.is_null() || bits.is_null() {
                DeleteDC(dc);
                return None;
            }
            let old = SelectObject(dc, bitmap);
            SetBkMode(dc, TRANSPARENT);
            Some(Canvas { dc, bitmap, old, bits: bits.cast(), w: w as i32, h: h as i32, fonts: HashMap::new(), chinese })
        }
    }

    fn px(&mut self) -> &mut [u8] {
        // SAFETY: the DIB section's pixels, 4 bytes each, ours while the canvas lives; GDI's
        // drawing so far is finished first.
        unsafe {
            GdiFlush();
            std::slice::from_raw_parts_mut(self.bits, (self.w * self.h * 4) as usize)
        }
    }

    fn font(&mut self, (face, px, weight): Font) -> *mut c_void {
        let face = if self.chinese { CHINESE_FACE } else { face };
        *self.fonts.entry((face, px, weight)).or_insert_with(|| {
            let name: Vec<u16> = face.encode_utf16().chain([0]).collect();
            // SAFETY: a font of our own, deleted in `drop`.
            unsafe { CreateFontW(-(px as i32), 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET, 0, 0, ANTIALIASED_QUALITY, 0, name.as_ptr()) }
        })
    }

    fn width(&mut self, text: &str, font: Font) -> f32 {
        let f = self.font(font);
        let wide: Vec<u16> = text.encode_utf16().collect();
        let mut size = GdiSize { cx: 0, cy: 0 };
        // SAFETY: our DC and font; the text and size are ours.
        unsafe {
            SelectObject(self.dc, f);
            GetTextExtentPoint32W(self.dc, wide.as_ptr(), wide.len() as i32, &mut size);
        }
        size.cx as f32
    }

    /// Text at `x` with its middle at `mid`.
    fn text(&mut self, x: f32, mid: f32, text: &str, font: Font, (r, g, b): Rgb) {
        let f = self.font(font);
        let wide: Vec<u16> = text.encode_utf16().collect();
        let top = mid - font.1 as f32 * if font.0 == BODY_FACE { 0.70 } else { 0.62 };
        // SAFETY: our DC and font; the text is ours.
        unsafe {
            SelectObject(self.dc, f);
            SetTextColor(self.dc, u32::from(r) | u32::from(g) << 8 | u32::from(b) << 16);
            TextOutW(self.dc, x.round() as i32, top.round() as i32, wide.as_ptr(), wide.len() as i32);
        }
    }

    fn text_right(&mut self, right: f32, mid: f32, text: &str, font: Font, rgb: Rgb) {
        let w = self.width(text, font);
        self.text(right - w, mid, text, font, rgb);
    }

    /// `text` cut with "…" to fit `room`.
    fn fitted(&mut self, text: &str, font: Font, room: f32) -> String {
        if self.width(text, font) <= room {
            return text.to_owned();
        }
        #[cfg(test)]
        menu::CUT.with_borrow_mut(|cut| cut.push(text.to_owned()));
        let chars: Vec<char> = text.chars().collect();
        for n in (0..chars.len()).rev() {
            let cut = chars[..n].iter().collect::<String>().trim_end().to_owned() + "…";
            if self.width(&cut, font) <= room {
                return cut;
            }
        }
        String::new()
    }

    /// `text` broken into lines no wider than `room`.
    fn wrap(&mut self, text: &str, font: Font, room: f32) -> Vec<String> {
        let mut lines = Vec::new();
        let mut line = String::new();
        let cjk = text.chars().any(|c| larp_core::i18n::char_width(c) > 1);
        let pieces: Vec<String> =
            if cjk { text.chars().map(String::from).collect() } else { text.split_whitespace().map(|w| format!("{w} ")).collect() };
        for p in pieces {
            let next = format!("{line}{p}");
            if !line.is_empty() && self.width(next.trim_end(), font) > room {
                lines.push(line.trim_end().to_owned());
                line = p;
            } else {
                line = next;
            }
        }
        if !line.trim().is_empty() {
            lines.push(line.trim_end().to_owned());
        }
        lines
    }

    /// `rgb` over pixel `(x, y)` by `a`; `solid`: the pixel becomes as solid as that much of it.
    fn put(px: &mut [u8], w: i32, h: i32, x: i32, y: i32, (r, g, b): Rgb, a: f32, solid: bool) {
        if x < 0 || y < 0 || x >= w || y >= h || a <= 0.0 {
            return;
        }
        let a = a.min(1.0);
        let i = (y * w + x) as usize * 4;
        let p = &mut px[i..i + 4];
        p[0] = mix(p[0], b, a);
        p[1] = mix(p[1], g, a);
        p[2] = mix(p[2], r, a);
        if solid {
            let old = if p[3] == 0 { 255.0 } else { f32::from(p[3]) };
            p[3] = (old + (255.0 - old) * a).round().clamp(1.0, 255.0) as u8;
        }
    }

    fn rect(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, rgb: Rgb, a: f32, solid: bool) {
        let (w, h) = (self.w, self.h);
        let px = self.px();
        for y in (y0.floor() as i32).max(0)..(y1.ceil() as i32).min(h) {
            let cy = (y1.min(y as f32 + 1.0) - y0.max(y as f32)).clamp(0.0, 1.0);
            for x in (x0.floor() as i32).max(0)..(x1.ceil() as i32).min(w) {
                let cx = (x1.min(x as f32 + 1.0) - x0.max(x as f32)).clamp(0.0, 1.0);
                Self::put(px, w, h, x, y, rgb, a * cx * cy, solid);
            }
        }
    }

    fn gradient(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, left: Rgb, right: Rgb) {
        let (w, h) = (self.w, self.h);
        let px = self.px();
        let span = (x1 - x0).max(1.0);
        for x in (x0.floor() as i32).max(0)..(x1.ceil() as i32).min(w) {
            let t = ((x as f32 + 0.5 - x0) / span).clamp(0.0, 1.0);
            let cx = (x1.min(x as f32 + 1.0) - x0.max(x as f32)).clamp(0.0, 1.0);
            let c = mix_rgb(left, right, t);
            for y in (y0.floor() as i32).max(0)..(y1.ceil() as i32).min(h) {
                let cy = (y1.min(y as f32 + 1.0) - y0.max(y as f32)).clamp(0.0, 1.0);
                Self::put(px, w, h, x, y, c, cx * cy, true);
            }
        }
    }

    fn outline(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, t: f32, rgb: Rgb, a: f32) {
        self.rect(x0, y0, x1, y0 + t, rgb, a, true);
        self.rect(x0, y1 - t, x1, y1, rgb, a, true);
        self.rect(x0, y0 + t, x0 + t, y1 - t, rgb, a, true);
        self.rect(x1 - t, y0 + t, x1, y1 - t, rgb, a, true);
    }

    /// A shape by its signed distance (negative inside) over its box, smoothed at the edge.
    fn shape(&mut self, (x0, y0, x1, y1): (f32, f32, f32, f32), rgb: Rgb, a: f32, solid: bool, d: impl Fn(f32, f32) -> f32) {
        let (w, h) = (self.w, self.h);
        let px = self.px();
        for y in (y0.floor() as i32 - 1).max(0)..(y1.ceil() as i32 + 1).min(h) {
            for x in (x0.floor() as i32 - 1).max(0)..(x1.ceil() as i32 + 1).min(w) {
                let cover = (0.5 - d(x as f32 + 0.5, y as f32 + 0.5)).clamp(0.0, 1.0);
                if cover > 0.0 {
                    Self::put(px, w, h, x, y, rgb, a * cover, solid);
                }
            }
        }
    }

    fn capsule(&mut self, x: f32, y: f32, w: f32, h: f32, rgb: Rgb) {
        let r = h / 2.0;
        let (ax, bx, cy) = (x + r, x + w - r, y + r);
        self.shape((x, y, x + w, y + h), rgb, 1.0, true, |px, py| {
            let qx = px.clamp(ax, bx);
            ((px - qx).powi(2) + (py - cy).powi(2)).sqrt() - r
        });
    }

    fn disc(&mut self, cx: f32, cy: f32, r: f32, rgb: Rgb) {
        self.shape((cx - r, cy - r, cx + r, cy + r), rgb, 1.0, true, |px, py| ((px - cx).powi(2) + (py - cy).powi(2)).sqrt() - r);
    }

    fn ring(&mut self, cx: f32, cy: f32, r: f32, t: f32, rgb: Rgb) {
        self.shape((cx - r - t, cy - r - t, cx + r + t, cy + r + t), rgb, 1.0, true, |px, py| {
            (((px - cx).powi(2) + (py - cy).powi(2)).sqrt() - r).abs() - t / 2.0
        });
    }

    fn line(&mut self, (ax, ay): (f32, f32), (bx, by): (f32, f32), t: f32, rgb: Rgb) {
        let (dx, dy) = (bx - ax, by - ay);
        let len2 = (dx * dx + dy * dy).max(1e-6);
        let r = t / 2.0;
        let b = (ax.min(bx) - r, ay.min(by) - r, ax.max(bx) + r, ay.max(by) + r);
        self.shape(b, rgb, 1.0, true, |px, py| {
            let s = (((px - ax) * dx + (py - ay) * dy) / len2).clamp(0.0, 1.0);
            ((px - ax - s * dx).powi(2) + (py - ay - s * dy).powi(2)).sqrt() - r
        });
    }

    /// A chevron pointing left or right, its middle at `(x, y)`, `h` high.
    fn chevron(&mut self, x: f32, y: f32, h: f32, right: bool, rgb: Rgb) {
        let w = h * 0.45 * if right { 1.0 } else { -1.0 };
        let t = (h * 0.13).max(1.4);
        self.line((x - w / 2.0, y - h / 2.0), (x + w / 2.0, y), t, rgb);
        self.line((x + w / 2.0, y), (x - w / 2.0, y + h / 2.0), t, rgb);
    }

    fn warn_icon(&mut self, cx: f32, cy: f32, size: f32) {
        let half_w = size * 0.56;
        let top = cy - size * 0.48;
        let bot = cy + size * 0.44;
        let h = bot - top;
        let slope_len = half_w.hypot(h);
        let r = (size * 0.08).max(1.0);
        self.shape((cx - half_w - r, top - r, cx + half_w + r, bot + r), WARN, 1.0, true, |px, py| {
            let dx = (px - cx).abs();
            let d_bot = py - bot;
            let d_side = (dx * h + (py - top) * half_w - half_w * h) / slope_len;
            let d_top = top - py;
            d_bot.max(d_side).max(d_top) - r
        });
        let bar_t = (size * 0.13).max(1.4);
        self.line((cx, cy - size * 0.22), (cx, cy + size * 0.06), bar_t, INK);
        self.disc(cx, cy + size * 0.25, (bar_t * 0.55).max(1.0), INK);
    }

    fn pad_glyph(&mut self, x0: f32, y0: f32, w: f32, h: f32, kind: larp_gpu::overlay::PadGlyph) {
        let (gx0, gy0) = (x0.round() as i32, y0.round() as i32);
        let (gw, gh) = (w.round().max(4.0) as u32, h.round().max(4.0) as u32);
        let (cw, ch) = (self.w, self.h);
        let px = self.px();
        larp_gpu::overlay::draw_pad_glyph(kind, gw, gh, |dx, dy, rgb, a| {
            let x = gx0 + dx as i32;
            let y = gy0 + dy as i32;
            if x >= 0 && y >= 0 && x < cw && y < ch {
                let i = ((y * cw + x) * 4) as usize;
                px[i] = mix(px[i], rgb[2], a);
                px[i + 1] = mix(px[i + 1], rgb[1], a);
                px[i + 2] = mix(px[i + 2], rgb[0], a);
                if a > 0.5 {
                    px[i + 3] = 255;
                }
            }
        });
    }

    /// The picture as RGBA: GDI's letters (alpha left at 0) made solid.
    fn finish(mut self) -> Vec<[u8; 4]> {
        self.px().chunks_exact(4).map(|p| [p[2], p[1], p[0], if p[3] == 0 { 255 } else { p[3] }]).collect()
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        // SAFETY: objects created by `new` and `font`, deselected before deletion.
        unsafe {
            SelectObject(self.dc, self.old);
            for &f in self.fonts.values() {
                DeleteObject(f);
            }
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

fn mix(a: u8, b: u8, t: f32) -> u8 {
    (f32::from(a) + (f32::from(b) - f32::from(a)) * t).round().clamp(0.0, 255.0) as u8
}

#[cfg_attr(not(test), allow(dead_code))]
fn mix_rgb(a: Rgb, b: Rgb, t: f32) -> Rgb {
    (mix(a.0, b.0, t), mix(a.1, b.1, t), mix(a.2, b.2, t))
}

/// The reference's measures scaled into the picture: `k` reference pixels to one, and the
/// 16:9 area's corner.
#[derive(Clone, Copy)]
#[cfg_attr(not(test), allow(dead_code))]
struct Geo {
    k: f32,
    ox: f32,
    oy: f32,
    /// The text's own scale ([`TEXTS`]).
    text: f32,
}

#[cfg_attr(not(test), allow(dead_code))]
impl Geo {
    fn x(&self, v: f32) -> f32 {
        self.ox + v * self.k
    }
    fn y(&self, v: f32) -> f32 {
        self.oy + v * self.k
    }
    fn s(&self, v: f32) -> f32 {
        v * self.k
    }
    fn px(&self, v: f32) -> u32 {
        (v * self.k * self.text).round().max(8.0) as u32
    }
}

#[cfg_attr(not(test), allow(dead_code))]
fn value_left(
    c: &mut Canvas,
    geo: Geo,
    control: Control,
    value: &str,
    values: &[String],
    font: Font,
    yes_no: (&str, &str),
    lx1: f32,
) -> f32 {
    let end = match control {
        Control::Choice if values.len() <= 1 => geo.x(lx1 - 24.0),
        _ => geo.x(lx1 - 115.0),
    };
    match control {
        Control::Switch(on) => end - c.width(if on { yes_no.0 } else { yes_no.1 }, font),
        Control::Choice => {
            let count = values.iter().position(|v| v == value).filter(|_| values.len() > 1);
            let count = count.map_or(0.0, |i| c.width(&format!("{}  /  {}", i + 1, values.len()), font) + geo.s(26.0));
            end - count - c.width(value, font)
        }
    }
}

#[cfg_attr(not(test), allow(dead_code))]
fn row_font(
    c: &mut Canvas,
    geo: Geo,
    (label, value, values, control): (&str, &str, &[String], Control),
    yes_no: (&str, &str),
    label_x: f32,
    lx1: f32,
) -> (Font, f32) {
    let mut fit = ((BODY_FACE, 0, 400), 0.0);
    for size in [24.0, 22.0, 20.0, 18.0, 16.0, 14.0, 12.0] {
        let font = (BODY_FACE, geo.px(size), 400);
        let room = value_left(c, geo, control, value, values, font, yes_no, lx1) - geo.x(label_x) - geo.s(32.0);
        fit = (font, room.max(geo.s(260.0)));
        if c.width(label, font) <= room {
            break;
        }
    }
    fit
}

#[allow(clippy::too_many_arguments)]
#[cfg_attr(not(test), allow(dead_code))]
fn draw_control(
    c: &mut Canvas,
    geo: Geo,
    control: Control,
    value: &str,
    values: &[String],
    mid: f32,
    lx1: f32,
    picked: bool,
    dim: bool,
    font: Font,
    label_end: f32,
    yes_no: (&str, &str),
) {
    let ink = if picked { INK } else if dim { DIM } else { WHITE };
    let chevron_h = geo.s(17.0);
    let arrow_right = lx1 - 45.0;
    match control {
        Control::Switch(on) => {
            let (x, wd, ht) = (geo.x(lx1 - 95.0), geo.s(61.0), geo.s(28.0));
            let track = if on { PINK } else if picked { (0xB9, 0xA6, 0xBE) } else { (0x8F, 0x7B, 0x96) };
            c.capsule(x, mid - ht / 2.0, wd, ht, track);
            let r = ht / 2.0 - geo.s(3.0);
            let cx = if on { x + wd - ht / 2.0 } else { x + ht / 2.0 };
            c.disc(cx, mid, r, IVORY);
            c.text_right(geo.x(lx1 - 115.0), mid, if on { yes_no.0 } else { yes_no.1 }, font, ink);
        }
        Control::Choice => {
            let left = geo.x(arrow_right - 36.0);
            let right = geo.x(arrow_right);
            let at = values.iter().position(|v| v == value);
            let mut end = if values.len() <= 1 { geo.x(lx1 - 24.0) } else { geo.x(lx1 - 115.0) };
            if let (Some(i), true) = (at, values.len() > 1) {
                let count = format!("{}  /  {}", i + 1, values.len());
                c.text_right(end, mid, &count, font, ink);
                end -= c.width(&count, font) + geo.s(26.0);
            }
            let room = (end - label_end - geo.s(24.0)).max(geo.s(180.0));
            let shown = c.fitted(value, font, room);
            c.text_right(end, mid, &shown, font, ink);
            if values.len() > 1 {
                c.chevron(left, mid, chevron_h, false, ink);
                c.chevron(right, mid, chevron_h, true, ink);
            }
        }
    }
}

/// A button's word and its key at the foot, ending at `right`. Where it begins.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(not(test), allow(dead_code))]
fn foot_button(c: &mut Canvas, geo: Geo, right: f32, mid: f32, word: &str, key: char, pad: bool, px: u32) -> f32 {
    let r = geo.s(17.0) * geo.text;
    let gap = geo.s(14.0) * geo.text;
    let key_font = (HEAD_FACE, geo.px(19.0), 400);
    let boxed = |c: &mut Canvas, k: &str| {
        let kw = c.width(k, key_font);
        let key_w = kw + geo.s(22.0);
        c.outline(right - key_w, mid - r, right, mid + r, geo.s(2.0).max(1.0), WHITE, 1.0);
        c.text(right - key_w + geo.s(11.0), mid, k, key_font, WHITE);
        key_w
    };
    let key_w = if key == 'T' {
        boxed(c, if pad { "LB / RB" } else { "Q / E" })
    } else if pad {
        let cx = right - r;
        c.ring(cx, mid, r - geo.s(1.0), geo.s(2.2), WHITE);
        let k = key.to_string();
        let kf = (HEAD_FACE, geo.px(22.0), 400);
        let kw = c.width(&k, kf);
        c.text(cx - kw / 2.0, mid, &k, kf, WHITE);
        2.0 * r
    } else {
        boxed(
            c,
            match key {
                'A' => "ENTER",
                'X' => "SPACE",
                'Y' => "F",
                _ => "ESC",
            },
        )
    };
    let font = (HEAD_FACE, px, 400);
    let ww = c.width(word, font);
    let x = right - key_w - gap - ww;
    c.text(x, mid, word, font, WHITE);
    x
}

/// What the button `key` at the foot does.
#[cfg_attr(not(test), allow(dead_code))]
fn foot_act(key: char) -> u32 {
    match key {
        'Y' => RESET_ALL,
        'X' => RESET,
        'T' => NEXT_PAGE,
        'A' => CONFIRM,
        _ => BACK,
    }
}

/// The keys of the weapon wheel's slots, each on the top edge of its slot: the
/// wheel's place and size are the title's at 2560 x 1440, from its middle.
pub(super) fn paint_slot_keys(keys: &[String; 8], w: u32, h: u32) -> Option<(u32, u32, Vec<[u8; 4]>)> {
    const SLOTS: [(f32, f32); 8] = [
        (0.0, -362.0),
        (307.5, -216.0),
        (388.0, 0.0),
        (307.5, 216.0),
        (0.0, 362.0),
        (-307.5, 216.0),
        (-388.0, 0.0),
        (-307.5, -216.0),
    ];
    const SLOT_W: f32 = 252.0;
    const SLOT_H: f32 = 162.0;
    /// How far the wheel's middle is above the picture's.
    const RAISED: f32 = 18.0;
    const KEY_H: f32 = 28.0;
    const CAP: Rgb = (0xF4, 0xF4, 0xF4);
    const LETTERS: Rgb = (0x12, 0x12, 0x12);
    let k = (w as f32 / 2560.0).min(h as f32 / 1440.0);
    let (mid_x, mid_y) = ((388.0 + SLOT_W / 2.0) * k, (362.0 + SLOT_H / 2.0 + RAISED + KEY_H) * k);
    let mut c = Canvas::new((2.0 * mid_x).ceil() as u32, (2.0 * mid_y).ceil() as u32, false)?;
    // An alpha of 0 is GDI's, and solid: 1 is as good as clear.
    for p in c.px().chunks_exact_mut(4) {
        p.copy_from_slice(&[0, 0, 0, 1]);
    }
    let font = (HEAD_FACE, (24.0 * k).round().max(8.0) as u32, 400);
    for (key, (x, y)) in keys.iter().zip(SLOTS).filter(|(key, _)| !key.is_empty()) {
        let wide = c.width(key, font);
        let (half_w, half_h) = ((wide / 2.0 + 8.0 * k).max(KEY_H * k / 2.0), KEY_H * k / 2.0);
        let (x, y) = (mid_x + x * k, mid_y + (y - SLOT_H / 2.0 - RAISED) * k);
        let r = 5.0 * k;
        c.shape((x - half_w, y - half_h, x + half_w, y + half_h), CAP, 1.0, true, |px, py| {
            let (dx, dy) = ((px - x).abs() - half_w + r, (py - y).abs() - half_h + r);
            dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - r
        });
        c.text(x - wide / 2.0, y, key, font, LETTERS);
    }
    let (w, h) = (c.w as u32, c.h as u32);
    Some((w, h, c.finish()))
}

/// Where things are clicked, and what makes a place of its edges.
#[cfg_attr(not(test), allow(dead_code))]
type Places<'a> = (&'a mut Vec<(Area, Hit)>, &'a dyn Fn(f32, f32, f32, f32) -> Area);

/// The help on the right with its text `size` times as large: the title level
/// with the first heading, a pink line under it, then the text 39 a line.
/// Where it ends; drawn only with somewhere to put its places.
#[cfg_attr(not(test), allow(dead_code))]
fn help(c: &mut Canvas, geo: Geo, v: &View, size: f32, mut draw: Option<Places>) -> f32 {
    let (hx0, hx1): (f32, f32) = (1182.0, 1869.0);
    let room = geo.s(hx1 - hx0);
    let body = |height: f32, weight| (BODY_FACE, geo.px(height * size), weight);
    let (plain_font, strong, note_font) = (body(25.0, 400), body(25.0, 600), body(23.0, 400));
    let step = 39.0 * size;
    let mut hy = 171.0;
    if draw.is_some() {
        let font = (HEAD_FACE, geo.px(35.0), 400);
        let title = c.fitted(&v.help_title, font, room);
        c.text(geo.x(hx0), geo.y(hy + 35.0), &title, font, WHITE);
        c.rect(geo.x(hx0), geo.y(hy + 63.0), geo.x(hx1), geo.y(hy + 63.0) + geo.s(1.5).max(1.0), PINK, 0.9, true);
    }
    hy += 109.0;
    for l in c.wrap(&v.help_text, plain_font, room) {
        if draw.is_some() {
            c.text(geo.x(hx0), geo.y(hy), &l, plain_font, WHITE);
        }
        hy += step;
    }
    if v.options.len() > 1 {
        hy += 18.0 * size;
        if draw.is_some() {
            c.text(geo.x(hx0), geo.y(hy), &v.words.options, strong, WHITE);
        }
        hy += 40.0 * size;
        let half = 19.0 * size;
        // A long list of short values is in two columns.
        let columns = if v.options.len() > 10 && v.options.iter().all(|(o, _)| c.width(o, strong) < room / 2.0 - geo.s(40.0)) { 2 } else { 1 };
        let per_column = v.options.len().div_ceil(columns);
        let wide = (hx1 - hx0) / columns as f32;
        for (n, (o, current)) in v.options.iter().enumerate() {
            if let Some((places, area)) = &mut draw {
                let hx0 = hx0 + wide * (n / per_column) as f32;
                let hy = hy + 2.0 * half * (n % per_column) as f32;
                let (x0, y0, x1, y1) = (geo.x(hx0), geo.y(hy - half), geo.x(hx0 + wide), geo.y(hy + half));
                if v.choosing == Some(n) {
                    c.rect(x0, y0, x1, y1, WHITE, 0.25, true);
                    c.rect(x0, y0, geo.x(hx0 + 6.0), y1, PINK, 0.9, true);
                }
                places.push((area(x0, y0, x1, y1), Hit::Choice(n)));
                let font = if *current { strong } else { plain_font };
                let o = c.fitted(o, font, geo.s(wide - 26.0));
                c.text(geo.x(hx0 + 26.0), geo.y(hy), &o, font, if *current { IVORY } else { WHITE });
            }
        }
        hy += 2.0 * half * per_column as f32;
    }
    if !v.notes.is_empty() {
        hy += 18.0 * size;
        for note in &v.notes {
            // A line after a tab: structured colored fact (`\t<tag>\x1f<label>\x1f<value>`) or plain white help.
            let (warn, plain) = note.split_once('\t').unwrap_or((note.as_str(), ""));
            if !warn.is_empty() {
                for l in c.wrap(warn, note_font, room) {
                    if draw.is_some() {
                        c.text(geo.x(hx0), geo.y(hy), &l, note_font, PINK);
                    }
                    hy += step;
                }
            }
            if !plain.is_empty() {
                let mut parts = plain.splitn(3, '\x1f');
                if let (Some(tag), Some(lbl), Some(val)) = (parts.next(), parts.next(), parts.next()) {
                    let lbl_col = match tag {
                        "A" => LILAC,
                        "N" => PINK,
                        _ => DIM,
                    };
                    let val_col = if tag == "M" { IVORY } else { WHITE };
                    if lbl.is_empty() {
                        for l in c.wrap(val, plain_font, room) {
                            if draw.is_some() {
                                c.text(geo.x(hx0), geo.y(hy), &l, plain_font, val_col);
                            }
                            hy += step;
                        }
                    } else {
                        let lbl_w = c.width(lbl, strong) + geo.s(10.0);
                        let val_room = (room - lbl_w).max(geo.s(140.0));
                        let wrapped = c.wrap(val, plain_font, val_room);
                        for (idx, l) in wrapped.into_iter().enumerate() {
                            if draw.is_some() {
                                if idx == 0 {
                                    c.text(geo.x(hx0), geo.y(hy), lbl, strong, lbl_col);
                                }
                                c.text(geo.x(hx0) + lbl_w, geo.y(hy), &l, plain_font, val_col);
                            }
                            hy += step;
                        }
                    }
                } else {
                    for l in c.wrap(plain, plain_font, room) {
                        if draw.is_some() {
                            c.text(geo.x(hx0), geo.y(hy), &l, plain_font, WHITE);
                        }
                        hy += step;
                    }
                }
            }
        }
    }
    hy - step
}

#[cfg_attr(not(test), allow(dead_code))]
fn category_font(c: &mut Canvas, geo: Geo, name: &str, room: f32, active: bool) -> Font {
    let weight = if active { 600 } else { 400 };
    let mut font = (BODY_FACE, geo.px(8.0), weight);
    for size in [20.0, 18.0, 16.0, 14.0, 12.0, 10.0, 9.0, 8.0] {
        let f = (BODY_FACE, geo.px(size), weight);
        font = f;
        if c.width(name, f) <= room {
            break;
        }
    }
    font
}

#[cfg_attr(not(test), allow(dead_code))]
fn paint(
    v: &View,
    w: u32,
    h: u32,
    places: &mut Vec<(Area, Hit)>,
) -> (Option<(u32, u32, Vec<[u8; 4]>)>, Option<pointer::ScrollTrack>) {
    if w < 64 || h < 36 {
        return (None, None);
    }
    let Some(mut c) = Canvas::new(w, h, v.chinese) else {
        return (None, None);
    };
    let k = (w as f32 / 1920.0).min(h as f32 / 1080.0);
    let geo = Geo { k, ox: (w as f32 - 1920.0 * k) / 2.0, oy: (h as f32 - 1080.0 * k) / 2.0, text: v.text };
    let area = |x0: f32, y0: f32, x1: f32, y1: f32| Area::Shares([x0 / w as f32, y0 / h as f32, x1 / w as f32, y1 / h as f32]);
    // The background: the plum gradient (darkest bottom left, lightest top right), see-through.
    {
        let alpha = (255.0 * (1.0 - f32::from(v.see) / 100.0)).round() as u8;
        let (fw, fh) = ((w.max(2) - 1) as f32, (h.max(2) - 1) as f32);
        let px = c.px();
        for y in 0..h as usize {
            let t = y as f32 / fh;
            let (l, r) = (mix_rgb(PLUM_TL, PLUM_BL, t), mix_rgb(PLUM_TR, PLUM_BR, t));
            for x in 0..w as usize {
                let col = mix_rgb(l, r, x as f32 / fw);
                let i = (y * w as usize + x) * 4;
                px[i..i + 4].copy_from_slice(&[col.2, col.1, col.0, alpha]);
            }
        }
    }
    let line_t = geo.s(1.5).max(1.0);
    let tab_font = (TITLE_FACE, geo.px(27.0), 400);
    let heading_font = (HEAD_FACE, geo.px(35.0), 400);
    let help_font = (BODY_FACE, geo.px(25.0), 400);

    // The title and the tabs.
    let title_font = (TITLE_FACE, geo.px(37.0), 400);
    c.text(geo.x(33.0), geo.y(45.0), &v.title, title_font, WHITE);
    {
        let (text, typing) = &v.search;
        let font = (BODY_FACE, geo.px(19.0), 400);
        let x0 = geo.x(560.0).max(geo.x(33.0) + c.width(&v.title, title_font) + geo.s(30.0));
        let (x1, y0, y1) = (geo.x(970.0), geo.y(26.0), geo.y(64.0));
        c.rect(x0, y0, x1, y1, WHITE, if *typing { 0.28 } else { 0.14 }, true);
        if *typing {
            c.outline(x0, y0, x1, y1, line_t, PINK, 1.0);
        }
        let text = c.fitted(text, font, x1 - x0 - geo.s(24.0));
        c.text(x0 + geo.s(12.0), (y0 + y1) / 2.0, &text, font, WHITE);
        places.push((area(x0, y0, x1, y1), Hit::Search));
    }
    // block as wide as its name, slanted at both sides, the tab shown white with dark letters.
    // What does not fit is hidden, faded out where it begins; the strip slides so the tab shown
    // is in sight. The keys that turn the tabs at both ends.
    let (ty0, ty1) = (geo.y(77.0), geo.y(112.0));
    let tmid = (ty0 + ty1) / 2.0;
    let (key_l, key_r) = if v.pad { ("LB", "RB") } else { ("Q", "E") };
    let (room0, room1) = (geo.x(76.0), geo.x(985.0));
    let (pad_x, gap, slant, fade) = (geo.s(15.0), geo.s(6.0), geo.s(6.0), geo.s(56.0));
    let widths: Vec<f32> = v.tabs.iter().map(|n| c.width(n, tab_font) + 2.0 * pad_x).collect();
    let mut starts = Vec::with_capacity(widths.len());
    let mut x = 0.0;
    for wd in &widths {
        starts.push(x);
        x += wd + gap;
    }
    let row_len = x - gap;
    let room = room1 - room0;
    let shown_end = starts[v.tab] + widths[v.tab] + if v.tab + 1 < widths.len() { fade } else { 0.0 };
    let shift = (shown_end - room).max(0.0).min((row_len - room).max(0.0));
    // The strip's ground before the tabs: what hidden parts and the fade go back to.
    let (sx0, sx1) = (0u32, ((room1 + slant * 2.0 + geo.s(400.0)) as u32).min(w));
    let (sy0, sy1) = ((ty0.floor() as u32).saturating_sub(1), (ty1.ceil() as u32 + 1).min(h));
    let ground: Vec<[u8; 4]> = {
        let bits = c.px();
        (sy0..sy1)
            .flat_map(|y| (sx0..sx1).map(move |x| (x, y)))
            .map(|(x, y)| {
                let i = ((y * w + x) * 4) as usize;
                [bits[i], bits[i + 1], bits[i + 2], bits[i + 3]]
            })
            .collect()
    };
    for (i, name) in v.tabs.iter().enumerate() {
        let x0 = room0 + starts[i] - shift;
        let x1 = x0 + widths[i];
        if x1 <= room0 - slant || x0 >= room1 + slant {
            continue;
        }
        let active = i == v.tab;
        let (hh, s) = (ty1 - ty0, slant);
        // Both sides lean as "/": the bottom further left than the top.
        c.shape((x0 - s, ty0, x1 + s, ty1), WHITE, if active { 1.0 } else { 0.16 }, !active, |px, py| {
            let off = s * ((py - ty0) / hh - 0.5);
            (x0 - off - px).max(px - (x1 - off)).max(ty0 - py).max(py - ty1)
        });
        places.push((area(x0.max(room0), ty0, x1.min(room1), ty1), Hit::Tab(i)));
        let tw = c.width(name, tab_font);
        c.text(x0 + (widths[i] - tw) / 2.0, tmid, name, tab_font, if active { INK } else { WHITE });
    }
    // Past the ends: the ground again; just inside an end with more hidden past it, a fade to it.
    let (hidden_l, hidden_r) = (shift > 0.5, row_len - shift > room + 0.5);
    {
        let out = c.px();
        for y in sy0..sy1 {
            for x in sx0..sx1 {
                let fx = x as f32 + 0.5;
                let back = if fx < room0 || fx > room1 {
                    1.0
                } else if hidden_r && fx > room1 - fade {
                    (fx - (room1 - fade)) / fade
                } else if hidden_l && fx < room0 + fade {
                    ((room0 + fade) - fx) / fade
                } else {
                    0.0
                };
                if back > 0.0 {
                    let g = ground[((y - sy0) * (sx1 - sx0) + (x - sx0)) as usize];
                    let (i, k) = (((y * w + x) * 4) as usize, back.min(1.0));
                    for b in 0..3 {
                        out[i + b] = (f32::from(out[i + b]) * (1.0 - k) + f32::from(g[b]) * k).round() as u8;
                    }
                    // GDI's letters leave the alpha at 0: the ground's is kept.
                    out[i + 3] = g[3].max(out[i + 3]);
                }
            }
        }
    }
    let right_key = (room0 + row_len.min(room) + geo.s(35.0)).min(room1 + geo.s(35.0));
    for (kname, kx, act) in [(key_l, geo.x(48.0), PREV_PAGE), (key_r, right_key, NEXT_PAGE)] {
        let kf = (HEAD_FACE, geo.px(19.0), 700);
        let kw = c.width(kname, kf);
        let (bw, bh) = ((kw + geo.s(12.0)).max(geo.s(30.0)), geo.s(22.0));
        c.rect(kx - bw / 2.0, tmid - bh / 2.0, kx + bw / 2.0, tmid + bh / 2.0, WHITE, 1.0, true);
        c.text(kx - kw / 2.0, tmid, kname, kf, INK);
        places.push((area(kx - bw / 2.0, ty0, kx + bw / 2.0, ty1), Hit::Act(act)));
    }

    let (top, bottom): (f32, f32) = (LIST_TOP, LIST_BOTTOM);
    let has_cats = !v.categories.is_empty();
    if has_cats {
        let (cx0, cx1): (f32, f32) = (33.0, 355.0);
        c.rect(geo.x(363.0), geo.y(top), geo.x(363.0) + line_t, geo.y(bottom), WHITE, 0.24, false);
        let cat_h = ((bottom - top) / v.categories.len() as f32).min(46.0);
        for (ci, (name, has_conflict)) in v.categories.iter().enumerate() {
            let cy0 = top + ci as f32 * cat_h;
            let cy1 = cy0 + cat_h;
            let cmid = geo.y((cy0 + cy1) / 2.0);
            let active = ci == v.category;
            if active {
                if v.cat_focus {
                    c.gradient(geo.x(cx0), geo.y(cy0 + 1.5), geo.x(cx1), geo.y(cy1 - 1.5), IVORY, LILAC);
                } else {
                    c.rect(geo.x(cx0), geo.y(cy0 + 1.5), geo.x(cx1), geo.y(cy1 - 1.5), WHITE, 0.16, true);
                }
                c.rect(geo.x(cx0), geo.y(cy0 + 1.5), geo.x(cx0 + 5.0), geo.y(cy1 - 1.5), PINK, 1.0, true);
            } else {
                c.rect(geo.x(cx0), geo.y(cy1) - line_t, geo.x(cx1 - 8.0), geo.y(cy1), WHITE, 0.10, false);
            }
            places.push((area(geo.x(cx0), geo.y(cy0), geo.x(cx1), geo.y(cy1)), Hit::Category(ci)));
            let text_right = if *has_conflict { cx1 - 34.0 } else { cx1 - 10.0 };
            let text_room = geo.s(text_right - (cx0 + 12.0));
            let cat_font = category_font(&mut c, geo, name, text_room, active);
            let shown_name = c.fitted(name, cat_font, text_room);
            let ink = if active && v.cat_focus { INK } else if active { IVORY } else { WHITE };
            c.text(geo.x(cx0 + 12.0), cmid, &shown_name, cat_font, ink);
            if *has_conflict {
                c.warn_icon(geo.x(cx1 - 17.0), cmid, geo.s(18.0));
            }
        }
    }
    let mut ys: Vec<(f32, f32)> = Vec::with_capacity(v.lines.len());
    let mut y = top;
    for (i, l) in v.lines.iter().enumerate() {
        if matches!(l, Line::Heading(..)) && i > 0 {
            y += if matches!(v.lines[i - 1], Line::Heading(..)) { 0.0 } else { SECTION_GAP };
        }
        ys.push((y, y + LINE_H));
        y += LINE_H;
    }
    let content_end = y;
    let max_scroll = (content_end - bottom).max(0.0);
    let scroll = v.scroll.clamp(0.0, max_scroll);
    let (lx0, lx1): (f32, f32) = if has_cats { (372.0, 1155.0) } else { (33.0, 970.0) };
    let arrow_right = lx1 - 45.0;
    let has_glyphs = v.lines.iter().any(|l| matches!(l, Line::Row { glyph: Some(_), .. }));
    let yes_no = (t("menu.choice.on"), t("menu.choice.off"));
    let mut counter = (0, 0);
    let mut next_row = 0;
    for (i, (l, &(y0, y1))) in v.lines.iter().zip(&ys).enumerate() {
        if matches!(l, Line::Row { .. }) {
            counter.1 += 1;
            if i == v.picked {
                counter.0 = counter.1;
            }
        }
        let is_row = !matches!(l, Line::Heading(_, None));
        let at = next_row;
        next_row += usize::from(is_row);
        let (y0, y1) = (y0 - scroll, y1 - scroll);
        if y0 < top - 0.5 || y1 > bottom + 0.5 {
            continue;
        }
        if i != v.picked && matches!(l, Line::Heading(_, None | Some(false))) && ys.get(i + 1).is_some_and(|&(_, next)| next - scroll > bottom + 0.5) {
            continue;
        }
        let mid = geo.y((y0 + y1) / 2.0);
        if is_row {
            places.push((area(geo.x(lx0), geo.y(y0), geo.x(lx1), geo.y(y1)), Hit::Row(at)));
        }
        match l {
            Line::Heading(title, None) => c.text(geo.x(lx0), geo.y(y0 + 35.0), title, heading_font, WHITE),
            Line::Heading(title, Some(folded)) => {
                let ink = if i == v.picked { INK } else { WHITE };
                if i == v.picked {
                    c.gradient(geo.x(lx0), geo.y(y0 + 2.0), geo.x(lx1), geo.y(y1 - 2.0), IVORY, LILAC);
                }
                let (x, y, half) = (geo.x(lx0 + 20.0), mid, geo.s(8.0));
                let t = geo.s(2.6).max(1.4);
                if *folded {
                    c.chevron(x, y, 2.0 * half, true, ink);
                } else {
                    c.line((x - half, y - half / 2.0), (x, y + half / 2.0), t, ink);
                    c.line((x, y + half / 2.0), (x + half, y - half / 2.0), t, ink);
                }
                c.text(geo.x(lx0 + 44.0), mid, title, heading_font, ink);
            }
            Line::Row { label, value, values, control, dim, pending, conflict, glyph } => {
                let picked = i == v.picked && !(has_cats && v.cat_focus);
                let ink = if picked { INK } else if *dim { DIM } else { WHITE };
                if picked {
                    c.gradient(geo.x(lx0), geo.y(y0 + 2.0), geo.x(lx1), geo.y(y1 - 2.0), IVORY, LILAC);
                } else {
                    c.rect(geo.x(lx0), geo.y(y1) - line_t, geo.x(lx1 - 20.0), geo.y(y1), WHITE, 0.18, false);
                }
                let label_x = if has_glyphs {
                    if *conflict {
                        c.warn_icon(geo.x(lx0 + 14.0), mid, geo.s(18.0));
                    } else if *pending {
                        c.disc(geo.x(lx0 + 7.0), mid, geo.s(3.5), PINK);
                    }
                    if let Some(kind) = *glyph {
                        let gw = geo.s(36.0);
                        let gh = geo.s(28.0);
                        c.pad_glyph(geo.x(lx0 + 28.0), mid - gh * 0.5, gw, gh, kind);
                    }
                    lx0 + 72.0
                } else if *conflict {
                    c.warn_icon(geo.x(lx0 + 18.0), mid, geo.s(20.0));
                    lx0 + 36.0
                } else {
                    if *pending {
                        c.disc(geo.x(lx0 + 7.0), mid, geo.s(3.5), PINK);
                    }
                    lx0 + 16.0
                };
                let (label_font, room) = row_font(&mut c, geo, (label, value, values, *control), yes_no, label_x, lx1);
                let label = c.fitted(label, label_font, room);
                c.text(geo.x(label_x), mid, &label, label_font, ink);
                let label_end = geo.x(label_x) + c.width(&label, label_font);
                draw_control(&mut c, geo, *control, value, values, mid, lx1, picked, *dim, label_font, label_end, yes_no);
                let mut place = |x0: f32, x1: f32, hit| places.push((area(x0, geo.y(y0), x1, geo.y(y1)), hit));
                place(label_end.max(geo.x(lx0 + (lx1 - lx0) * 0.42)), geo.x(lx1), Hit::Value(at));
                if picked && values.len() > 1 && *control == Control::Choice && v.choosing.is_none() {
                    let middle = arrow_right - 18.0;
                    place(geo.x(middle - 36.0), geo.x(middle), Hit::Act(LEFT));
                    place(geo.x(middle), geo.x(middle + 36.0), Hit::Act(RIGHT));
                }
            }
        }
    }
    if counter.0 > 0 {
        let (cf, cy) = ((BODY_FACE, geo.px(23.0), 400), geo.y(879.0));
        let here = counter.0.to_string();
        let rest = format!("  /  {}", counter.1);
        c.text(geo.x(lx0), cy, &here, cf, WHITE);
        let hw = c.width(&here, cf);
        c.text(geo.x(lx0) + hw, cy, &rest, cf, DIM);
        let heading = v.lines[..v.picked].iter().rposition(|l| matches!(l, Line::Heading(..)));
        if let Some(at) = heading.filter(|&at| ys[at].0 - scroll < top - 0.5)
            && let Line::Heading(title, _) = &v.lines[at]
        {
            let rw = c.width(&rest, cf);
            c.text(geo.x(lx0 + 24.0) + hw + rw, cy, title, cf, WHITE);
        }
    }
    if let Some(text) = &v.fold_all {
        let (font, right) = ((BODY_FACE, geo.px(23.0), 400), geo.x(lx1 - 20.0));
        let left = right - c.width(text, font);
        c.text(left, geo.y(879.0), text, font, LILAC);
        places.push((area(left - geo.s(10.0), geo.y(858.0), right + geo.s(10.0), geo.y(900.0)), Hit::FoldAll));
    } else if has_cats || v.find_vk.is_some() {
        let pf = (BODY_FACE, geo.px(19.0), 600);
        let py = geo.y(879.0);
        let mut right = geo.x(lx1 - 8.0);
        let find_txt = match v.find_vk {
            Some(vk) => larp_core::i18n::format("look.controls.find_key_active", &[&mouse::vk_name(vk)]),
            None => t("look.controls.find_key").to_owned(),
        };
        let fw = c.width(&find_txt, pf);
        let fx0 = right - fw - geo.s(14.0);
        c.rect(fx0, geo.y(862.0), right, geo.y(896.0), if v.find_vk.is_some() { PINK } else { WHITE }, if v.find_vk.is_some() { 0.35 } else { 0.14 }, true);
        c.text(fx0 + geo.s(7.0), py, &find_txt, pf, WHITE);
        places.push((area(fx0, geo.y(860.0), right, geo.y(898.0)), Hit::FindKey));
        right = fx0 - geo.s(14.0);
        for (idx, f) in menu::ControlsFilter::ALL.into_iter().enumerate().rev() {
            let active = v.filter == f && v.find_vk.is_none();
            let lbl = f.label();
            let w_pill = c.width(lbl, pf);
            let x0 = right - w_pill - geo.s(14.0);
            if active {
                c.rect(x0, geo.y(862.0), right, geo.y(896.0), LILAC, 0.35, true);
            }
            c.text(x0 + geo.s(7.0), py, lbl, pf, if active { IVORY } else { DIM });
            places.push((area(x0, geo.y(860.0), right, geo.y(898.0)), Hit::Filter(idx)));
            right = x0 - geo.s(8.0);
        }
    }
    let mut scroll_track = None;
    let total = content_end - top;
    if max_scroll > 0.5 {
        let track_h = bottom - top;
        let thumb_h = (track_h * (track_h / total)).max(36.0).min(track_h);
        let frac = (scroll / max_scroll).clamp(0.0, 1.0);
        let t0 = top + (track_h - thumb_h) * frac;
        let t1 = t0 + thumb_h;
        let (bx0, bx1) = (geo.x(lx1 + 8.0), geo.x(lx1 + 18.0));
        c.rect(bx0, geo.y(top), bx1, geo.y(bottom), WHITE, 0.14, true);
        c.rect(bx0, geo.y(t0), bx1, geo.y(t1), WHITE, 0.55, true);
        scroll_track = Some(pointer::ScrollTrack {
            x0: geo.x(lx1) / w as f32,
            x1: geo.x(lx1 + 26.0) / w as f32,
            y0: geo.y(top) / h as f32,
            y1: geo.y(bottom) / h as f32,
            thumb: (geo.y(t1) - geo.y(t0)) / h as f32,
        });
    }

    // The help on the right, as small as it has to be to show all of it.
    let sizes = [1.0, 0.9, 0.8, 0.7, 0.6];
    let size = sizes.into_iter().find(|&size| help(&mut c, geo, v, size, None) <= 1000.0).unwrap_or(sizes[4]);
    help(&mut c, geo, v, size, Some((places, &area)));

    // The foot: what the menu says, and the buttons.
    let foot_mid = geo.y(1036.0);
    let foot_px = geo.px(30.0);
    let mut right = geo.x(1884.0);
    for (word, key) in v.words.buttons.iter().rev() {
        let end = right;
        right = foot_button(&mut c, geo, right, foot_mid, word, *key, v.pad, foot_px);
        places.push((area(right, foot_mid - geo.s(24.0), end, foot_mid + geo.s(24.0)), Hit::Act(foot_act(*key))));
        right -= geo.s(36.0);
    }
    if let Some(note) = &v.foot_note {
        let f = (BODY_FACE, geo.px(24.0), 400);
        let beside = right - geo.x(33.0);
        let (mid, room) = if c.width(note, f) <= beside { (foot_mid, beside) } else { (geo.y(990.0), geo.s(1851.0)) };
        let note = c.fitted(note, f, room);
        c.text(geo.x(33.0), mid, &note, f, PINK);
    }

    // Reset the tab? Over all of it.
    if v.ask_reset {
        c.rect(0.0, 0.0, w as f32, h as f32, (0x72, 0x3A, 0x60), 1.0, true);
        let big = (HEAD_FACE, geo.px(80.0), 400);
        let mut yy = 448.0;
        for l in c.wrap(&v.words.reset_title, big, geo.s(900.0)) {
            c.text(geo.x(480.0), geo.y(yy), &l, big, WHITE);
            yy += 86.0;
        }
        let ly = yy - 86.0 + 53.0;
        c.gradient(geo.x(480.0), geo.y(ly), geo.x(1130.0), geo.y(ly) + geo.s(2.0).max(1.0), PINK, mix_rgb(PINK, (0x72, 0x3A, 0x60), 0.8));
        let mut ty = ly + 45.0;
        for l in c.wrap(&v.words.reset_text, help_font, geo.s(620.0)) {
            c.text(geo.x(480.0), geo.y(ty), &l, help_font, WHITE);
            ty += 39.0;
        }
        places.clear();
        scroll_track = None;
        let mut right = geo.x(1884.0);
        for (word, key) in [(&v.words.no, 'B'), (&v.words.yes, 'A')] {
            let end = right;
            right = foot_button(&mut c, geo, right, foot_mid, word, key, v.pad, foot_px);
            places.push((area(right, foot_mid - geo.s(24.0), end, foot_mid + geo.s(24.0)), Hit::Act(foot_act(key))));
            right -= geo.s(36.0);
        }
    }
    (Some((w, h, c.finish())), scroll_track)
}

#[cfg(test)]
mod tests {
    use super::super::pointer::Click;
    use super::*;

    #[test]
    fn untested_tabs() {
        assert_eq!(untested_tab("shadow_soft_shadows"), 1);
        assert_eq!(untested_tab("rt_local_shadows"), 1);
        assert_eq!(untested_tab("water_quality"), 3);
        assert_eq!(untested_tab("tex_lod_scale_hd"), 2);
        assert_eq!(untested_tab("lighting_quality"), 0);
    }

    // The input store initializes once per process. Run the named test again
    // with its own UTF-16 controls file and known environment defaults.
    fn with_controls(ini: &str, check: impl FnOnce(&mut State, &std::path::Path)) {
        const CHILD: &str = "LARP_TEST_F10_CONTROLS_CHILD";
        let thread = std::thread::current();
        let test = thread.name().expect("named test");
        let name = test.rsplit("::").next().unwrap();
        let scratch = |pid| std::env::temp_dir().join(format!("larp-{name}-{pid}"));
        if std::env::var_os(CHILD).is_none() {
            let dir = scratch(std::process::id());
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("controls.ini");
            let mut bytes = vec![0xff, 0xfe];
            bytes.extend(ini.encode_utf16().flat_map(u16::to_le_bytes));
            std::fs::write(&path, bytes).unwrap();
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", test, "--nocapture"])
                .env(CHILD, std::process::id().to_string())
                .env("LARP_CONTROLS_INI", &path)
                .env("LARP_MOUSE_SENS", "0.75")
                .env("LARP_MOUSE_INVERT_Y", "1")
                .env("LARP_WHEEL_SCROLL_INVERT", "1")
                .env("LARP_VEHICLE_AUTO_CENTER", "0")
                .output()
                .unwrap();
            let _ = std::fs::remove_dir_all(dir);
            assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
            assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
            return;
        }
        let parent: u32 = std::env::var(CHILD).unwrap().parse().unwrap();
        let path = scratch(parent).join("controls.ini");
        assert_eq!(crate::modules::gameinput::mouse::controls_path(), path);
        let mut s = State {
            path: path.with_extension("settings.ini"),
            file: super::super::file::File::parse(""),
            opts: Vec::new(),
            menu: menu::Menu::default(),
            sync: super::super::sync::SyncLog::new(std::path::Path::new(""), false),
            manager: None,
            live: false,
            applied: false,
        };
        check(&mut s, &path);
    }

    #[test]
    fn f10_controls_survive_a_key_rebind() {
        use super::super::extra::{STARTS, selection, start};
        let untouched = "; Caméra\r\nfocus = F\r\n";
        let ini = format!("{untouched}profile = custom\r\njump = E\r\nsensitivity = 1.48\r\ninvert_y = off\r\nwheel_invert = off\r\nvehicle_auto_center = on\r\n");
        with_controls(&ini, |s, path| {
            let sens = start("sensitivity").unwrap();
            let before = selection(s, sens);
            assert_eq!(before.custom, Some(1.48));
            assert_eq!(STARTS[sens].values[before.index].0, "1.5");
            assert!(!before.selected(before.index));
            set_to(s, Item::Start(sens), before.index);
            assert_eq!(mouse::look_sensitivity(), 1.5);
            // The first F10 save converts the UTF-16 fixture to UTF-8.
            assert!(std::fs::read_to_string(path).unwrap().starts_with(untouched));
            for (key, expected) in [("invert_y", "0"), ("wheel_invert", "0"), ("vehicle_auto_center", "1")] {
                let i = start(key).unwrap();
                let idx = STARTS[i].values.iter().position(|&(v, _)| v == expected).unwrap();
                assert!(selection(s, i).selected(idx), "{key} from controls.ini");
            }
            for (key, value) in [("sensitivity", "2"), ("invert_y", "1"), ("wheel_invert", "1"), ("vehicle_auto_center", "auto")] {
                let i = start(key).unwrap();
                let choice = STARTS[i].values.iter().position(|&(v, _)| v == value).unwrap();
                set_to(s, Item::Start(i), choice);
                assert!(selection(s, i).selected(choice), "{key}");
            }
            mouse::edit_control("jump", mouse::Edit::Set(b'Q')).unwrap();
            let after = std::fs::read_to_string(path).unwrap();
            assert!(after.starts_with(untouched));
            for line in ["jump = Q", "sensitivity = 2.00", "invert_y = 1", "wheel_invert = 1", "vehicle_auto_center = auto"] {
                assert!(after.lines().any(|l| l == line), "{line} missing from {after}");
            }
        });
    }

    /// Types `polls`, each the keys held at a poll 8 ms after the one before.
    fn type_keys(s: &mut State, polls: &[&[u8]]) {
        let t0 = std::time::Instant::now();
        for (i, keys) in polls.iter().enumerate() {
            let held = crate::modules::gameinput::settings_actions(keys);
            menu::step(s, held, 0, keys, t0 + std::time::Duration::from_millis(8 * i as u64));
        }
    }

    #[test]
    fn a_key_being_bound_does_nothing_else() {
        with_controls("profile = custom\nformat = 2\n", |s, _| {
            menu::open_controls_at(s, "horn");
            let place = menu::place(s);
            type_keys(s, &[&[0x0D], &[0x0D], &[], b"Q", b"Q", &[], &[]]);
            assert_eq!(mouse::control_vks("horn"), b"Q");
            assert_eq!(menu::place(s), place, "tapped");
            type_keys(s, &[&[0x0D], &[0x0D], &[], b"E", b"E", &[], b"E", &[], &[]]);
            assert_eq!(menu::place(s), place, "bounced");
            let up = [[].as_slice(); 70];
            type_keys(s, &up);
            type_keys(s, &[b"E"]);
            assert_ne!(menu::place(s), place, "pressed for the menu");
        });
    }

    #[test]
    fn a_question_before_an_edit_takes_the_next_key() {
        with_controls("profile = custom\nformat = 2\njump = J\n", |s, _| {
            set_to(s, Item::Profile, 1);
            menu::open_controls_at(s, "horn");
            let place = menu::place(s);
            type_keys(s, &[&[0x0D], &[], b"Q", &[]]);
            assert_eq!((menu::place(s), mouse::profile()), (place, mouse::Profile::Enhanced));
            type_keys(s, &[&[0x0D], &[], &[0x0D], &[], b"H", &[]]);
            assert_eq!((mouse::control_vks("horn"), mouse::profile()), (vec![b'H'], mouse::Profile::Custom));
        });
    }

    #[test]
    fn the_wheel_scrolls_the_settings_to_their_ends() {
        use windows_sys::Win32::UI::WindowsAndMessaging::WM_MOUSEWHEEL;
        with_controls("profile = custom\nformat = 2\n", |s, _| {
            let turn = |s: &mut State, notches: i16| {
                let wparam = usize::from((notches * 120) as u16) << 16;
                assert!(mouse::handle_window_message(0x2001 as _, WM_MOUSEWHEEL, wparam, 0));
                type_keys(s, &[&[]]);
            };
            menu::open_controls_at(s, "jump");
            super::super::set_menu_open(true);
            let picked = menu::place(s);
            let top0 = menu::top_at(s);
            turn(s, -1);
            assert_eq!(menu::place(s), picked);
            assert_eq!(menu::top_at(s), top0 + 3);
            turn(s, 2);
            assert_eq!(menu::place(s), picked);
            assert_eq!(menu::top_at(s), top0.saturating_sub(3));
            turn(s, 200);
            assert_eq!(menu::place(s), picked);
            assert_eq!(menu::top_at(s), 0);
            turn(s, -250);
            let end_top = menu::top_at(s);
            assert_eq!(menu::place(s), picked);
            assert!(end_top > top0);
            turn(s, -1);
            assert_eq!(menu::top_at(s), end_top);
            menu::scroll_to(s, 0.0);
            assert_eq!(menu::top_at(s), 0);
            assert_eq!(menu::place(s), picked);
            menu::scroll_to(s, 1.0);
            assert_eq!(menu::top_at(s), end_top);
            assert_eq!(menu::place(s), picked);

            menu::switch_style(s);
            let keys_tab = tabs(s).iter().position(|tab| tab.name == KEYS_TAB).unwrap();
            open_tab(s, keys_tab);
            select_category(s, 3);
            let new_picked = menu::place(s);
            assert_eq!(scroll_at(s), 0.0);
            turn(s, -1);
            assert_eq!(menu::place(s), new_picked);
            let after_one = scroll_at(s);
            assert!(after_one > 0.0);
            turn(s, -250);
            let new_end = scroll_at(s);
            assert!(new_end > after_one);
            assert_eq!(menu::place(s), new_picked);
            turn(s, 250);
            assert_eq!(scroll_at(s), 0.0);
            assert_eq!(menu::place(s), new_picked);
            scroll_to(s, 1.0);
            assert_eq!(scroll_at(s), new_end);
            assert_eq!(menu::place(s), new_picked);
            scroll_to(s, 0.0);
            assert_eq!(scroll_at(s), 0.0);
            let (_, track) = paint(&view(s), 1280, 720, &mut Vec::new());
            assert!(track.is_some());
            s.menu.look.ask_reset = true;
            let (_, reset_track) = paint(&view(s), 1280, 720, &mut Vec::new());
            assert!(reset_track.is_none());
        });
    }

    #[test]
    fn a_search_shows_what_it_finds_and_ends_on_it() {
        with_controls("profile = custom\nformat = 2\nhorn = H\n", |s, _| {
            menu::open_controls_at(s, "horn");
            let (tab, row) = menu::place(s);
            let driving = menu::control_labels(s);
            let horn_label = driving[row].clone();
            // Clicking another category shows only that category's rows.
            menu::click(s, Click::Once, Some(Hit::Category(1)));
            let on_foot = menu::control_labels(s);
            assert!(!on_foot.contains(&horn_label), "{on_foot:?}");
            // Searching finds Horn across categories under its Driving heading.
            menu::click(s, Click::Once, Some(Hit::Search));
            type_keys(s, &[b"H", &[], b"O", &[], b"R", &[], b"N", &[], &[0x0D], &[]]);
            assert_eq!((s.menu.search.query.as_str(), s.menu.search.typing), ("horn", false));
            let found = menu::control_labels(s);
            assert!(found.len() < 12 && found.contains(&super::super::extra::name(mouse::Group::Driving.title_key()).to_owned()), "{found:?}");
            let at = found.iter().position(|label| *label == horn_label).unwrap();
            menu::click(s, Click::Twice, Some(Hit::Row(at)));
            assert!(menu::rebinding_control(s).is_some());
            type_keys(s, &[&[0x01], &[], b"K", &[]]);
            assert_eq!(mouse::control_vks("horn"), b"K");
            // Escape ends the search and switches back to the control's category.
            type_keys(s, &[[].as_slice(); 70]);
            type_keys(s, &[&[0x1B], &[]]);
            assert!(menu::shown(s) && !s.menu.search.active());
            assert_eq!((menu::place(s), menu::control_labels(s)), ((tab, row), driving));
        });
    }

    #[test]
    fn clicks_change_rows_in_the_new_look() {
        with_controls("profile = custom\nformat = 2\n", |s, _| {
            menu::open_controls_at(s, "horn");
            menu::switch_style(s);
            let of = |s: &State, item: Item| {
                tabs(s).iter().enumerate().find_map(|(tab, t)| Some((tab, rows(t).iter().position(|&i| i == item)?))).unwrap()
            };
            let horn = Item::Control(mouse::CONTROLS.iter().position(|m| m.key == "horn").unwrap());
            let invert = Item::Start(super::super::extra::start("invert_y").unwrap());
            let (tab, row) = of(s, invert);
            menu::click(s, Click::Once, Some(Hit::Tab(tab)));
            let before = values_of(s, &invert).unwrap().1;
            menu::click(s, Click::Once, Some(Hit::Row(row)));
            assert_eq!(values_of(s, &invert).unwrap().1, before);
            menu::click(s, Click::Once, Some(Hit::Value(row)));
            assert_eq!(values_of(s, &invert).unwrap().1, 1 - before);
            menu::click(s, Click::Once, Some(Hit::Choice(before)));
            assert_eq!(values_of(s, &invert).unwrap().1, before);
            // Nothing found is nothing to act on.
            s.menu.search.query = "qqqq".to_owned();
            search_changed(s);
            assert!(rows(&tabs(s)[0]).is_empty());
            for act in [UP, DOWN, NEXT_SECTION, CONFIRM, RESET_ALL, LEFT] {
                act_on(s, act);
            }
            s.menu.search.query = "horn".to_owned();
            search_changed(s);
            let (_, row) = of(s, horn);
            menu::click(s, Click::Once, Some(Hit::Row(row)));
            menu::click(s, Click::Back, None);
            assert_eq!((s.menu.look.tab, s.menu.look.row_at()), of(s, horn));
            // Clicking a category switches only to that category, and key conflicts mark
            // both the row and category with an icon (no conflict text on the category).
            let on_foot_cat = 1 + mouse::Group::ALL.iter().position(|&g| g == mouse::Group::OnFoot).unwrap();
            menu::click(s, Click::Once, Some(Hit::Category(on_foot_cat)));
            assert_eq!(s.menu.look.keys_cat, on_foot_cat);
            let v = view(s);
            assert_eq!(v.categories.len(), 1 + mouse::Group::ALL.len());
            assert_eq!(v.category, on_foot_cat);
            assert!(!v.categories[on_foot_cat].1);
            let mut places = Vec::new();
            let _ = paint(&v, 1280, 720, &mut places);
            assert!(places.iter().any(|(_, h)| *h == Hit::Category(on_foot_cat)));
            mouse::edit_control("crouch", mouse::Edit::Set(0x20)).unwrap();
            let v = view(s);
            assert!(v.categories[on_foot_cat].1, "On foot category must flag conflict");
            assert!(!v.categories[on_foot_cat].0.to_ascii_lowercase().contains("conflict"), "category must not get conflict text");
            let conflict_rows = v.lines.iter().filter(|l| matches!(l, Line::Row { conflict: true, .. })).count();
            assert!(conflict_rows >= 2, "both conflicting rows must flag conflict");
        });
    }

    /// What is cut in either look, going over every row of every tab with the
    /// largest text.
    fn cut_texts(s: &mut State) -> std::collections::BTreeSet<String> {
        menu::set_value(s, "text", Some(TEXTS[3].0));
        menu::CUT.take();
        menu::go_over_classic(s);
        let mut c = Canvas::new(960, 540, larp_core::i18n::language().starts_with("zh")).unwrap();
        let geo = Geo { k: 0.5, ox: 0.0, oy: 0.0, text: TEXTS[3].2 };
        let tab_list = all_tabs(s);
        for (tab, tdef) in tab_list.iter().enumerate() {
            open_tab(s, tab);
            let cat_count = if tdef.name == KEYS_TAB { tdef.sections.len() } else { 1 };
            for cat in 0..cat_count {
                if tdef.name == KEYS_TAB {
                    select_category(s, cat);
                }
                for row in 0..rows(&tabs(s)[tab]).len() {
                    go_to(s, row);
                    let v = view(s);
                    let end = help(&mut c, geo, &v, 0.6, None);
                    if end > 1000.0 {
                        menu::CUT.with_borrow_mut(|cut| cut.push(format!("to {end}: {}", v.help_title)));
                    }
                    if row == 0 {
                        let (lx0, lx1): (f32, f32) = if v.categories.is_empty() { (33.0, 970.0) } else { (372.0, 1155.0) };
                        for (name, has_conflict) in &v.categories {
                            let text_right = if *has_conflict { 355.0 - 34.0 } else { 355.0 - 10.0 };
                            let text_room = geo.s(text_right - (33.0 + 12.0));
                            let cf = category_font(&mut c, geo, name, text_room, true);
                            if c.width(name, cf) > text_room {
                                menu::CUT.with_borrow_mut(|cut| cut.push(format!("category {name}")));
                            }
                        }
                        let has_glyphs = v.lines.iter().any(|l| matches!(l, Line::Row { glyph: Some(_), .. }));
                        for l in &v.lines {
                            if let Line::Row { label, value, values, control, conflict, .. } = l {
                                let words = (t("menu.choice.on"), t("menu.choice.off"));
                                let label_x = lx0 + if has_glyphs { 72.0 } else if *conflict { 36.0 } else { 16.0 };
                                let (font, room) = row_font(&mut c, geo, (label, value, values, *control), words, label_x, lx1);
                                if c.width(label, font) > room {
                                    menu::CUT.with_borrow_mut(|cut| cut.push(format!("row {label} = {value}")));
                                }
                            }
                        }
                    }
                }
            }
        }
        menu::CUT.take().into_iter().collect()
    }

    #[test]
    fn no_text_of_the_menu_is_cut() {
        with_controls("profile = custom\nformat = 2\n", |s, _| {
            s.opts = super::super::test_opts();
            mouse::set_profile(mouse::Profile::Enhanced).unwrap();
            let mut all = Vec::new();
            for (tag, _) in larp_core::i18n::languages() {
                larp_core::i18n::set_language(Some(tag));
                all.extend(cut_texts(s).into_iter().map(|text| format!("{tag}: {text}")));
            }
            assert!(all.is_empty(), "{}", all.join("\n"));
        });
    }

    #[test]
    fn f10_edits_keys_beside_a_preset_and_back() {
        with_controls("profile = enhanced\nformat = 2\n", |s, path| {
            let text = || std::fs::read_to_string(path).unwrap();
            let idx = |key: &str| mouse::CONTROLS.iter().position(|m| m.key == key).unwrap();
            // Written out, the preset's lines read as the same preset.
            set_to(s, Item::Profile, 0);
            set_to(s, Item::Profile, 1);
            assert_eq!(mouse::profile(), mouse::Profile::Enhanced);
            mouse::edit_control("menu_tab_next", mouse::Edit::Add(b'R')).unwrap();
            assert_eq!(mouse::profile(), mouse::Profile::Custom);
            assert_eq!(mouse::control_vks("menu_tab_next"), [b'E', b'R']);
            menu::edit_keys(s, idx("menu_tab_next"), KeyEdit::RemoveLast);
            assert_eq!(mouse::control_vks("menu_tab_next"), [b'E']);
            // First Clear removes the direct override (back to inherited ui_next); second Clear sets `none`.
            mouse::edit_control("menu_tab_next", mouse::Edit::Clear).unwrap();
            assert!(!text().contains("menu_tab_next = none"));
            mouse::edit_control("menu_tab_next", mouse::Edit::Clear).unwrap();
            assert!(text().contains("menu_tab_next = none"));
            // The default is the preset's the setup began as, not the built-in one.
            menu::edit_keys(s, idx("menu_tab_next"), KeyEdit::Default);
            assert_eq!(mouse::control_vks("menu_tab_next"), [b'E']);
            mouse::edit_control("jump", mouse::Edit::Set(b'J')).unwrap();

            // Back to the preset, the setup is kept; an edit there asks before replacing it.
            let (base, _) = mouse::restore_preset().unwrap();
            assert_eq!((base, mouse::control_vks("jump")), (mouse::Profile::Enhanced, vec![0x20]));
            menu::edit_keys(s, idx("cover"), KeyEdit::RemoveLast);
            assert_eq!(s.menu.note.as_deref(), Some(t("look.rebind.replaces_custom")));
            assert_eq!(mouse::profile(), mouse::Profile::Enhanced);
            menu::edit_keys(s, idx("screenshot"), KeyEdit::Default);
            assert_eq!(mouse::profile(), mouse::Profile::Enhanced, "a hotkey is no preset's");
            set_to(s, Item::Profile, 3);
            assert_eq!(mouse::control_vks("jump"), [b'J']);
            set_to(s, Item::Profile, 1);
            menu::edit_keys(s, idx("cover"), KeyEdit::RemoveLast);
            menu::edit_keys(s, idx("cover"), KeyEdit::RemoveLast);
            assert_eq!(mouse::profile(), mouse::Profile::Custom);
            assert_eq!((mouse::control_vks("cover"), mouse::control_vks("jump")), (vec![b'Q'], vec![0x20]));
        });
    }

    #[test]
    fn number_options_are_rows_too() {
        use super::super::extra::{STARTS, selection, start};
        with_controls("profile = custom\nwalk_scale = 0.55\nads_sensitivity = 0.5\nlmb_melee = on\n", |s, path| {
            let walk = start("walk_scale").unwrap();
            assert_eq!(selection(s, walk).custom, Some(0.55));
            let ads = start("ads_sensitivity").unwrap();
            assert_eq!(STARTS[ads].values[selection(s, ads).index].0, "0.5");
            assert!(selection(s, start("lmb_melee").unwrap()).selected(1));
            let drag = start("stick_drag_range").unwrap();
            set_to(s, Item::Start(drag), 4);
            assert_eq!(mouse::option("stick_drag_range"), 600.0);
            assert!(std::fs::read_to_string(path).unwrap().contains("stick_drag_range = 600"));
            // Reset puts them back at once too.
            mouse::reset_defaults().unwrap();
            assert_eq!((mouse::option("walk_scale"), mouse::option("lmb_melee"), mouse::option("stick_drag_range")), (0.4, 0.0, 400.0));
        });
    }

    #[test]
    fn f10_can_override_all_four_environment_defaults() {
        use super::super::extra::{STARTS, selection, start};
        with_controls("profile = custom\r\njump = E\r\n", |s, path| {
            for (key, initial, edit, saved) in [
                ("sensitivity", "0.75", "2", "2.00"),
                ("invert_y", "1", "0", "0"),
                ("wheel_invert", "1", "0", "0"),
                ("vehicle_auto_center", "0", "auto", "auto"),
            ] {
                let i = start(key).unwrap();
                let values = STARTS[i].values;
                let index = |value: &str| values.iter().position(|&(v, _)| v == value).unwrap();
                assert_eq!(values_of(s, &Item::Start(i)), Some((values.len(), index(initial))), "{key}");
                set_to(s, Item::Start(i), index(edit));
                assert!(selection(s, i).selected(index(edit)), "{key}");
                let text = std::fs::read_to_string(path).unwrap();
                let line = format!("{key} = {saved}");
                assert!(text.lines().any(|l| l == line), "{line} missing from {text}");
            }
        });
    }

    fn sample(ask_reset: bool) -> View {
        let row = |label: &str, control| Line::Row {
            label: label.into(),
            value: "b".into(),
            values: vec!["a".into(), "b".into()],
            control,
            dim: false,
            pending: true,
            conflict: false,
            glyph: None,
        };
        View {
            chinese: false,
            title: "DARLINGLUCIA SETTINGS".into(),
            tabs: (0..7).map(|i| format!("TAB NUMBER {i}")).collect(),
            tab: 5,
            categories: Vec::new(),
            category: 0,
            cat_focus: false,
            filter: menu::ControlsFilter::All,
            find_vk: None,
            lines: vec![Line::Heading("H".into(), None), row("one", Control::Choice), row("two", Control::Switch(true))],
            picked: 1,
            scroll: 0.0,
            help_title: "T".into(),
            help_text: "some help text that wraps".into(),
            options: vec![("a".into(), true), ("b".into(), false)],
            choosing: None,
            notes: vec!["note\tplain".into()],
            foot_note: Some("pending".into()),
            pad: false,
            ask_reset,
            see: 20,
            text: 1.0,
            search: ("Search".into(), false),
            fold_all: None,
            words: Words {
                options: "Options".into(),
                buttons: [('Y', "RESET ALL"), ('X', "RESET"), ('T', "TAB"), ('A', "SELECT"), ('B', "BACK")].map(|(k, w)| (w.to_owned(), k)).into(),
                reset_title: "RESET?".into(),
                reset_text: "text".into(),
                yes: "YES".into(),
                no: "NO".into(),
            },
        }
    }

    #[test]
    fn paints() {
        for ask in [false, true] {
            let (w, h, px) = paint(&sample(ask), 1280, 720, &mut Vec::new()).0.expect("painted");
            assert_eq!(px.len(), (w * h) as usize);
            assert!(px.iter().any(|p| p[3] == 255));
        }
        let (_, _, px) = paint(&sample(false), 1280, 720, &mut Vec::new()).0.unwrap();
        assert!(px.iter().any(|p| p[3] == 204));
    }

    #[test]
    fn jump_from_search_and_find_by_key_and_adopt_confirm_work_cleanly() {
        with_controls("profile = custom\nformat = 3\nfocus = K\n", |s, path| {
            let keys_tab = all_tabs(s).iter().position(|t| t.name == KEYS_TAB).unwrap();
            open_tab(s, keys_tab);
            s.menu.search.query = "partner".into();
            search_changed(s);
            assert_eq!(s.menu.look.tab, 0);
            assert!(jump_to_key(s, "ui_select"));
            assert!(!s.menu.search.active());
            assert_eq!(s.menu.look.tab, keys_tab);

            s.menu.find_vk = Some(0x20);
            search_changed(s);
            assert_eq!(s.menu.look.tab, 0);
            go_to(s, 1);
            assert!(row_of(s).is_some());
            s.menu.find_vk = None;
            search_changed(s);
            assert_eq!(s.menu.look.tab, keys_tab);

            mouse::set_profile(mouse::Profile::Modern).unwrap();
            assert!(mouse::edit_replaces_custom());
            menu::adopt_shared_ui_with_confirm(s, None);
            assert_eq!(mouse::profile(), mouse::Profile::Modern);
            menu::adopt_shared_ui_with_confirm(s, None);
            assert_eq!(mouse::profile(), mouse::Profile::Custom);

            mouse::set_sensitivity(2.0).unwrap();
            mouse::undo_last_edit().unwrap();
            assert!((mouse::look_sensitivity() - 2.0).abs() < 0.01);
            let disk = std::fs::read_to_string(path).unwrap();
            assert!(disk.contains("sensitivity = 2.00"));

            mouse::reset_defaults().unwrap();
            assert!((mouse::look_sensitivity() - 1.0).abs() < 0.01);
            mouse::undo_last_edit().unwrap();
            assert!((mouse::look_sensitivity() - 2.0).abs() < 0.01);
            let disk2 = std::fs::read_to_string(path).unwrap();
            assert!(disk2.contains("sensitivity = 2.00"));
        });
    }

    /// A picture of the look in `LARP_MENU_SHOT` (a .ppm file).
    #[test]
    #[ignore = "writes a picture; run with LARP_MENU_SHOT"]
    fn look_picture() {
        with_controls("profile = enhanced\nformat = 2\n", |s, _| {
            s.menu.look.tab = all_tabs(s).iter().position(|tab| tab.name == KEYS_TAB).unwrap();
            save_picture(&view(s));
        });
    }

    fn save_picture(v: &View) {
        let Some(path) = std::env::var_os("LARP_MENU_SHOT") else { return };
        let (w, h, px) = paint(v, 1920, 1080, &mut Vec::new()).0.unwrap();
        let mut ppm = format!("P6\n{w} {h}\n255\n").into_bytes();
        for p in px {
            ppm.extend_from_slice(&p[..3]);
        }
        std::fs::write(path, ppm).unwrap();
    }

    #[test]
    fn to_menu_scene_picker_effect_strip_and_dynamic_prompts() {
        with_controls("profile = enhanced\nformat = 2\n", |s, _| {
            use larp_gpu::overlay::scene::{MenuInputDevice, MenuRowKind, MenuTiming};

            // Add realistic options from Display & Upscaling so view/to_menu_scene exercise them.
            s.opts = super::super::test_opts();
            s.menu.look.pad = true;
            s.menu.look.tab = 0;
            let scene = to_menu_scene(&view(s), s);

            // Rows have no embedded timing pill fields anymore; Upper Strip holds the pill.
            assert!(matches!(scene.rows.first(), Some(MenuRowKind::Section { .. } | MenuRowKind::Option { .. })));
            assert!(scene.effect_pill.is_some());
            assert!(scene.effect_text.is_some());
            assert_eq!(scene.input_device, MenuInputDevice::Xbox);
            assert!(scene.prompts.iter().any(|p| p.keys == "A" && p.action == "Select"));

            // Keyboard mode switches prompts cleanly to KeyCaps.
            s.menu.look.pad = false;
            let kb_scene = to_menu_scene(&view(s), s);
            assert_eq!(kb_scene.input_device, MenuInputDevice::KeyCaps);
            assert!(kb_scene.prompts.iter().any(|p| p.keys == "Enter"));

            // Opening a multi-choice picker (e.g. Text size) reflects D-Pad Down inside choices.
            let tabs_list = tabs(s);
            let text_row = rows(&tabs_list[0]).iter().position(|i| matches!(i, Item::Text)).unwrap();
            go_to(s, text_row);
            act_on(s, CONFIRM);
            let init_sel = s.menu.look.choosing.unwrap();
            act_on(s, DOWN);
            let next_sel = s.menu.look.choosing.unwrap();
            assert_ne!(init_sel, next_sel);
            let picker_scene = to_menu_scene(&view(s), s);
            assert!(picker_scene.picker_title.is_some());
            assert!(picker_scene.choices[next_sel].selected);
            assert!(!picker_scene.choices[init_sel].selected);
            assert_eq!(picker_scene.effect_pill.as_ref().map(|p| p.1), Some(MenuTiming::Now));

            // B cancels picker without applying.
            act_on(s, BACK);
            assert!(s.menu.look.choosing.is_none());
        });
    }
}
