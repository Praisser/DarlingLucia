//! The mouse, the search and the folded sections of the settings menu, the
//! same for both of its looks.
//!
//! The window's thread queues the clicks ([`on_message`]), the menu's share of
//! a poll takes them ([`take`]), and [`hit`] says what each is on: a look gives
//! the places of what it shows with [`show`] each time it draws.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::UI::Input::KeyboardAndMouse as keys;
use windows_sys::Win32::UI::WindowsAndMessaging as wm;

use super::State;
use super::menu;

/// Something to click.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Hit {
    Tab(usize),
    /// A category in the Controls left sidebar.
    Category(usize),
    /// A row of the tab, by its place in the list.
    Row(usize),
    /// Where that row shows its value.
    Value(usize),
    /// One of the values listed for the row the cursor is on.
    Choice(usize),
    /// What these actions of the menu do.
    Act(u32),
    Search,
    SearchClear,
    StepLeft(usize),
    StepRight(usize),
    ResetYes,
    ResetNo,
    /// Folds every section, or unfolds them when all are.
    FoldAll,
    /// Controls list filter pill: 0=All, 1=Changed, 2=Conflicts, 3=Unassigned.
    Filter(usize),
    /// Starts or clears Find-by-key-press mode in Controls.
    FindKey,
    /// Undoes the last Controls change.
    Undo,
    /// Jumps from an inherited or inactive row to its source control or toggle.
    JumpSource,
    /// Resets the currently selected Controls category (arms, then confirms).
    ResetCategory,
}

/// The place of a [`Hit`].
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Area {
    /// A row of the classic panel, from a column to before another.
    Cells(usize, u16, u16),
    /// Left, top, right and bottom as shares of the painted picture.
    #[cfg_attr(not(test), allow(dead_code))]
    Shares([f32; 4]),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Click {
    Once,
    Twice,
    /// The right button: back.
    Back,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct ScrollTrack {
    pub(super) x0: f32,
    pub(super) x1: f32,
    pub(super) y0: f32,
    pub(super) y1: f32,
    pub(super) thumb: f32,
}

static CLICKS: Mutex<Vec<(Click, [f32; 2])>> = Mutex::new(Vec::new());
static SHOWN: Mutex<Vec<(Area, Hit)>> = Mutex::new(Vec::new());
static SCROLL_TRACK: Mutex<Option<ScrollTrack>> = Mutex::new(None);
static SCROLL_DRAG: Mutex<Option<f32>> = Mutex::new(None);
static DRAGGING_SCROLL: AtomicBool = AtomicBool::new(false);
static HOVER_AT: Mutex<Option<[f32; 2]>> = Mutex::new(None);
static HOVER_DIRTY: AtomicBool = AtomicBool::new(false);
const MOST_CLICKS: usize = 8;

pub(super) fn show(places: Vec<(Area, Hit)>) {
    *SHOWN.lock().unwrap_or_else(|e| e.into_inner()) = places;
}

pub(super) fn set_scroll_track(track: Option<ScrollTrack>) {
    *SCROLL_TRACK.lock().unwrap_or_else(|e| e.into_inner()) = track;
}

pub(super) fn clear_scroll_drag() {
    DRAGGING_SCROLL.store(false, Ordering::Relaxed);
    *SCROLL_DRAG.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

pub(super) fn take_scroll() -> Option<f32> {
    SCROLL_DRAG.lock().unwrap_or_else(|e| e.into_inner()).take()
}

pub(super) fn scroll_hit(at: [f32; 2], require_inside: bool) -> Option<f32> {
    if let Some(track) = larp_gpu::overlay::menu_hit_layout().scrollbar {
        if !require_inside
            || ((track.x0..=track.x1).contains(&at[0]) && (track.y0..=track.y1).contains(&at[1]))
        {
            let span = (track.y1 - track.y0 - track.thumb).max(1e-5);
            return Some(((at[1] - track.y0 - track.thumb * 0.5) / span).clamp(0.0, 1.0));
        }
    }
    if let Some(frac) = larp_gpu::overlay::menu_scrollbar_hit(at, require_inside) {
        return Some(frac);
    }
    let track = (*SCROLL_TRACK.lock().unwrap_or_else(|e| e.into_inner()))?;
    let share = larp_gpu::overlay::menu_share(at);
    if require_inside
        && (larp_gpu::overlay::menu_cell(at).is_some()
            || !(track.x0..=track.x1).contains(&share[0])
            || !(track.y0..=track.y1).contains(&share[1]))
    {
        return None;
    }
    let span = (track.y1 - track.y0 - track.thumb).max(1e-5);
    Some(((share[1] - track.y0 - track.thumb * 0.5) / span).clamp(0.0, 1.0))
}

/// What is at `at`, a point as shares of the output.
pub(super) fn hit(at: [f32; 2]) -> Option<Hit> {
    let native = larp_gpu::overlay::menu_hit_layout();
    if !native.rects.is_empty() {
        use larp_gpu::overlay::scene::UiHitKind;
        return native
            .rects
            .iter()
            .rev()
            .find(|r| {
                (r.rect[0]..=r.rect[2]).contains(&at[0]) && (r.rect[1]..=r.rect[3]).contains(&at[1])
            })
            .and_then(|r| match r.kind {
                UiHitKind::Tab(i) => Some(Hit::Tab(i)),
                UiHitKind::PrevTab => Some(Hit::Act(super::menu::PREV_PAGE)),
                UiHitKind::NextTab => Some(Hit::Act(super::menu::NEXT_PAGE)),
                UiHitKind::Search => Some(Hit::Search),
                UiHitKind::SearchClear => Some(Hit::SearchClear),
                UiHitKind::FoldAll => Some(Hit::FoldAll),
                UiHitKind::Category(i) => Some(Hit::Category(i)),
                UiHitKind::Row(i) => Some(Hit::Row(i)),
                UiHitKind::Value(i) => Some(Hit::Value(i)),
                UiHitKind::StepLeft(i) => Some(Hit::StepLeft(i)),
                UiHitKind::StepRight(i) => Some(Hit::StepRight(i)),
                UiHitKind::Choice(i) => Some(Hit::Choice(i)),
                UiHitKind::Filter(i) => Some(Hit::Filter(i)),
                UiHitKind::FindKey => Some(Hit::FindKey),
                UiHitKind::Undo => Some(Hit::Undo),
                UiHitKind::ResetCategory => Some(Hit::ResetCategory),
                UiHitKind::ResetYes => Some(Hit::ResetYes),
                UiHitKind::ResetNo => Some(Hit::ResetNo),
                UiHitKind::ModalBody => None,
            });
    }
    let cell = larp_gpu::overlay::menu_cell(at);
    let share = larp_gpu::overlay::menu_share(at);
    let shown = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
    let inside = |area: &Area| match *area {
        Area::Cells(row, from, to) => cell.is_some_and(|(r, column)| r == row && (from..to).contains(&column)),
        Area::Shares([x0, y0, x1, y1]) => cell.is_none() && (x0..x1).contains(&share[0]) && (y0..y1).contains(&share[1]),
    };
    shown.iter().rev().find(|(area, _)| inside(area)).map(|&(_, hit)| hit)
}

pub(crate) fn on_message(hwnd: HWND, message: u32, wparam: usize, lparam: isize) -> bool {
    static LAST: Mutex<Option<(Instant, i32, i32)>> = Mutex::new(None);
    if message == wm::WM_LBUTTONUP {
        return DRAGGING_SCROLL.swap(false, Ordering::Relaxed);
    }
    if message == wm::WM_MOUSEMOVE {
        let (x, y) = (i32::from(lparam as u16 as i16), i32::from((lparam >> 16) as u16 as i16));
        let mut rect = RECT::default();
        let known = unsafe { wm::GetClientRect(hwnd, &mut rect) != 0 };
        if !known || rect.right <= 0 || rect.bottom <= 0 {
            return false;
        }
        let at = [x as f32 / rect.right as f32, y as f32 / rect.bottom as f32];
        if !DRAGGING_SCROLL.load(Ordering::Relaxed) {
            if super::menu::is_open() {
                *HOVER_AT.lock().unwrap_or_else(|e| e.into_inner()) = Some(at);
                HOVER_DIRTY.store(true, Ordering::Release);
            }
            return false;
        }
        if (wparam & 1) == 0 {
            DRAGGING_SCROLL.store(false, Ordering::Relaxed);
            return false;
        }
        if let Some(frac) = scroll_hit(at, false) {
            *SCROLL_DRAG.lock().unwrap_or_else(|e| e.into_inner()) = Some(frac);
        }
        return true;
    }
    let left = matches!(message, wm::WM_LBUTTONDOWN | wm::WM_LBUTTONDBLCLK);
    if !left && message != wm::WM_RBUTTONDOWN {
        return false;
    }
    let (x, y) = (i32::from(lparam as u16 as i16), i32::from((lparam >> 16) as u16 as i16));
    let mut rect = RECT::default();
    let (known, apart_ms, apart) = unsafe {
        (wm::GetClientRect(hwnd, &mut rect) != 0, keys::GetDoubleClickTime(), wm::GetSystemMetrics(wm::SM_CXDOUBLECLK))
    };
    if !known || rect.right <= 0 || rect.bottom <= 0 {
        return false;
    }
    let at = [x as f32 / rect.right as f32, y as f32 / rect.bottom as f32];
    if left && let Some(frac) = scroll_hit(at, true) {
        DRAGGING_SCROLL.store(true, Ordering::Relaxed);
        *SCROLL_DRAG.lock().unwrap_or_else(|e| e.into_inner()) = Some(frac);
        return true;
    }
    DRAGGING_SCROLL.store(false, Ordering::Relaxed);
    let click = if left {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        let twice = last.is_some_and(|(at, lx, ly)| {
            at.elapsed() <= Duration::from_millis(u64::from(apart_ms)) && (x - lx).abs() <= apart && (y - ly).abs() <= apart
        });
        *last = (!twice).then(|| (Instant::now(), x, y));
        if twice { Click::Twice } else { Click::Once }
    } else {
        Click::Back
    };
    let mut clicks = CLICKS.lock().unwrap_or_else(|e| e.into_inner());
    if clicks.len() < MOST_CLICKS {
        clicks.push((click, at));
    }
    true
}

/// The clicks since the last call.
pub(super) fn take() -> Vec<(Click, [f32; 2])> {
    std::mem::take(&mut *CLICKS.lock().unwrap_or_else(|e| e.into_inner()))
}

pub(super) fn poll_hover_row() -> Option<Option<usize>> {
    if !HOVER_DIRTY.swap(false, Ordering::AcqRel) {
        return None;
    }
    let at = (*HOVER_AT.lock().unwrap_or_else(|e| e.into_inner()))?;
    let row = match hit(at) {
        Some(Hit::Row(r) | Hit::Value(r) | Hit::StepLeft(r) | Hit::StepRight(r)) => Some(r),
        _ => None,
    };
    Some(row)
}

pub(super) fn clear_hover() {
    HOVER_DIRTY.store(false, Ordering::Release);
    *HOVER_AT.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// What the player searches the settings for.
#[derive(Clone, Debug, Default)]
pub(super) struct Search {
    pub(super) query: String,
    /// The keys go into `query`, not to the menu.
    pub(super) typing: bool,
}

impl Search {
    pub(super) fn active(&self) -> bool {
        !self.query.trim().is_empty()
    }

    /// Whether every word searched for is in one of `texts`.
    pub(super) fn finds(&self, texts: &[&str]) -> bool {
        let texts: Vec<String> = texts.iter().map(|text| text.to_lowercase()).collect();
        self.query.to_lowercase().split_whitespace().all(|word| texts.iter().any(|text| text.contains(word)))
    }

    /// One poll's `pressed` keys with `held` down while typing; whether the
    /// query changed.
    pub(super) fn type_keys(&mut self, pressed: &[u8], held: &[u8]) -> bool {
        const MOST: usize = 40;
        let before = self.query.clone();
        for &vk in pressed {
            match u16::from(vk) {
                keys::VK_BACK => {
                    self.query.pop();
                }
                keys::VK_ESCAPE => *self = Self::default(),
                keys::VK_RETURN | keys::VK_UP | keys::VK_DOWN | keys::VK_TAB => self.typing = false,
                _ => {
                    let room = MOST.saturating_sub(self.query.chars().count());
                    self.query.extend(typed(vk, held).chars().filter(|c| !c.is_control()).take(room));
                }
            }
        }
        self.query != before
    }
}

/// The text a press of `vk` types on the player's keyboard layout.
pub(super) fn typed(vk: u8, held: &[u8]) -> String {
    let down = |vks: [u16; 3]| held.iter().any(|&k| vks.contains(&u16::from(k)));
    let control = down([keys::VK_CONTROL, keys::VK_LCONTROL, keys::VK_RCONTROL]);
    let alt = down([keys::VK_MENU, keys::VK_LMENU, keys::VK_RMENU]);
    // Both together are AltGr, which types.
    if control != alt {
        return String::new();
    }
    let mut state = [0u8; 256];
    for (key, is_down) in [
        (keys::VK_SHIFT, down([keys::VK_SHIFT, keys::VK_LSHIFT, keys::VK_RSHIFT])),
        (keys::VK_CONTROL, control),
        (keys::VK_MENU, alt),
    ] {
        state[usize::from(key)] = if is_down { 0x80 } else { 0 };
    }
    /// Leaves the keyboard's own state, a dead key waiting among it, as it is.
    const KEEP_STATE: u32 = 1 << 2;
    let mut text = [0u16; 8];
    // SAFETY: the buffers are as long as the call is told.
    let n = unsafe {
        let layout = keys::GetKeyboardLayout(0);
        let scan = keys::MapVirtualKeyExW(u32::from(vk), keys::MAPVK_VK_TO_VSC, layout);
        keys::ToUnicodeEx(u32::from(vk), scan, state.as_ptr(), text.as_mut_ptr(), text.len() as i32, KEEP_STATE, layout)
    };
    usize::try_from(n).map_or_else(|_| String::new(), |n| String::from_utf16_lossy(&text[..n.min(text.len())]))
}

const FOLDED: &str = "folded";
const TITLE_PREFIX: &str = "look.section.";

/// The message keys of the sections folded up, kept in the menu's file.
pub(super) fn folded(s: &State) -> BTreeSet<String> {
    let kept = menu::value(s, FOLDED).unwrap_or_default();
    kept.split(',').map(str::trim).filter(|name| !name.is_empty()).map(|name| format!("{TITLE_PREFIX}{name}")).collect()
}

/// Folds the section `title` up or opens it.
pub(super) fn fold(s: &mut State, title: &str) {
    let mut now = folded(s);
    if !now.remove(title) {
        now.insert(title.to_owned());
    }
    keep(s, &now);
}

/// Folds all of `titles` up, or opens them when they are.
pub(super) fn fold_all(s: &mut State, titles: &[&str]) {
    let mut now = folded(s);
    let all = titles.iter().all(|&title| now.contains(title));
    for &title in titles {
        if all {
            now.remove(title);
        } else {
            now.insert(title.to_owned());
        }
    }
    keep(s, &now);
}

fn keep(s: &mut State, folded: &BTreeSet<String>) {
    let names: Vec<&str> = folded.iter().map(|title| title.strip_prefix(TITLE_PREFIX).unwrap_or(title)).collect();
    menu::set_value(s, FOLDED, (!names.is_empty()).then_some(&names.join(",")));
}

/// The line that shows the search.
pub(super) fn search_text(s: &State) -> String {
    let search = &s.menu.search;
    let label = larp_core::i18n::text("look.search.label");
    if search.typing {
        format!("{label}: {}_", search.query)
    } else if search.query.is_empty() {
        format!("{label}: {}", larp_core::i18n::text("look.search.start"))
    } else {
        format!("{label}: {}", search.query)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_finds_every_word_anywhere() {
        let search = |query: &str| Search { query: query.to_owned(), typing: true };
        assert!(search("zoom SCOPE").finds(&["Wheel zooms scopes/binoculars", "Aiming"]));
        assert!(search("aim zoom").finds(&["Wheel zooms scopes/binoculars", "Aiming"]));
        assert!(!search("zoom phone").finds(&["Wheel zooms scopes/binoculars", "Aiming"]));
        assert!(!search("  ").active() && search("a").active());
    }

    #[test]
    fn keys_type_a_search_until_enter_and_escape_clears_it() {
        let mut search = Search { query: "ra".to_owned(), typing: true };
        assert!(search.type_keys(&[0x08], &[0x08]));
        assert_eq!(search.query, "r");
        assert!(!search.type_keys(&[0x0D], &[0x0D]) && !search.typing);
        search.typing = true;
        assert!(search.type_keys(&[0x1B], &[0x1B]));
        assert!(search.query.is_empty() && !search.typing);
        // A key with Control is no text.
        assert_eq!(typed(b'F', &[0x11, b'F']), "");
    }

    #[test]
    fn a_click_is_on_the_last_place_drawn_there() {
        show(vec![(Area::Shares([0.0, 0.0, 1.0, 0.5]), Hit::Row(1)), (Area::Shares([0.5, 0.0, 1.0, 0.5]), Hit::Value(1))]);
        assert_eq!((hit([0.2, 0.2]), hit([0.7, 0.2]), hit([0.7, 0.7])), (Some(Hit::Row(1)), Some(Hit::Value(1)), None));
        show(Vec::new());
    }
}
