use super::{MenuPos, data_file};

const FILE: &str = "aile-menu.ini";
pub(super) const KEYS: [&str; 4] = ["F4 / Insert", "Insert", "F4", "F3 / Insert"];
const KEY_CODES: [&[u8]; 4] = [&[0x73, 0x2D], &[0x2D], &[0x73], &[0x72, 0x2D]];
pub(super) const HIDE_KEYS: [&str; 2] = ["F6", "F5"];
pub(super) const SCALE_LABELS: [&str; 3] = ["Small", "Standard", "Large"];

#[derive(Clone, Copy)]
pub(super) struct Preferences {
    pub(super) hotkey: usize,
    pub(super) quick_hide: usize,
    pub(super) scale: usize,
    pub(super) controller: bool,
    pub(super) adult: bool,
    pub(super) pos: MenuPos,
    pub(super) opacity: usize,
}

impl Default for Preferences {
    fn default() -> Self {
        Self { hotkey: 0, quick_hide: 0, scale: 1, controller: true, adult: false, pos: MenuPos::Left, opacity: 1 }
    }
}

impl Preferences {
    pub(super) fn load() -> Self {
        let raw = data_file(FILE).and_then(|path| std::fs::read_to_string(path).ok()).unwrap_or_default();
        Self::parse(&raw)
    }

    pub(super) fn parse(raw: &str) -> Self {
        let mut p = Self::default();
        for (key, value) in raw.lines().filter_map(|line| line.split_once('=')) {
            let value = value.trim();
            let index = |max: usize| value.parse::<usize>().ok().filter(|&n| n < max);
            match key.trim() {
                "hotkey" => p.hotkey = index(KEYS.len()).unwrap_or(0),
                "quick_hide" => p.quick_hide = index(HIDE_KEYS.len()).unwrap_or(0),
                "scale" => p.scale = index(SCALE_LABELS.len()).unwrap_or(1),
                "controller" => p.controller = value != "off",
                "adult" => p.adult = value == "on",
                "position" => p.pos = match value { "Center" => MenuPos::Center, "Right" => MenuPos::Right, _ => MenuPos::Left },
                "opacity" => p.opacity = index(3).unwrap_or(1),
                _ => {}
            }
        }
        p
    }

    pub(super) fn save(self) -> std::io::Result<()> {
        let Some(path) = data_file(FILE) else { return Ok(()) };
        let flag = |on| if on { "on" } else { "off" };
        std::fs::write(path, format!(
            "hotkey = {}\nquick_hide = {}\nscale = {}\ncontroller = {}\nadult = {}\nposition = {}\nopacity = {}\n",
            self.hotkey, self.quick_hide, self.scale, flag(self.controller), flag(self.adult), self.pos.label(), self.opacity
        ))
    }

    pub(super) fn menu_keys(self) -> &'static [u8] {
        KEY_CODES[self.hotkey]
    }

    pub(super) fn menu_key_down(self, keys: &[u8]) -> bool {
        KEY_CODES[self.hotkey].iter().any(|key| keys.contains(key))
    }

    pub(super) fn uses_f3(self) -> bool { KEY_CODES[self.hotkey].contains(&0x72) }
    pub(super) fn hide_key(self) -> u8 { [0x75, 0x74][self.quick_hide] }
    pub(super) fn scale_factor(self) -> f32 { [0.82, 1.0, 1.2][self.scale] }
}
