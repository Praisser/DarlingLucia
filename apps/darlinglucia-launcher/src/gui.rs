use std::cell::RefCell;
use std::env;
use std::ffi::{OsStr, OsString};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::ptr::null_mut;

use anyhow::{Context, Result};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CLEARTYPE_QUALITY, CreateFontW, DEFAULT_GUI_FONT, DeleteObject, GetStockObject, HFONT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows_sys::Win32::UI::Controls::{EM_SCROLLCARET, EM_SETSEL};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::backend::{self, Action, GraphicsCard, Session};
use crate::config::{CONFIG_NAME, Preset, Settings};
use crate::theme;

pub const OUTPUT: u16 = 200;
pub const PLAY: u16 = 201;
const PRESET: u16 = 202;
const GAME_BROWSE: u16 = 203;
const RUNTIME_BROWSE: u16 = 204;
const PRELOAD: u16 = 205;
const GET_D3D12: u16 = 206;
const GET_DLSS: u16 = 207;
const GET_FSR: u16 = 208;
const ZIP_LOGS: u16 = 209;
const SAVE: u16 = 210;

const CONSOLES: [(&str, &str); 2] = [("Xbox Series S (8 GB safe)", "series-s"), ("Xbox Series X", "series-x")];
const RESOLUTIONS: [(&str, &str); 6] = [
    ("Auto", "auto"),
    ("720p", "720p"),
    ("900p", "900p"),
    ("1080p", "1080p"),
    ("1440p", "1440p"),
    ("4K (2160p)", "4k"),
];
const UPSCALERS: [(&str, &str); 6] = [
    ("DLSS Quality", "quality"),
    ("DLSS Balanced", "balanced"),
    ("DLSS Performance", "performance"),
    ("DLSS Ultra Perf.", "ultra-performance"),
    ("DLAA", "dlaa"),
    ("Native / Title Upscaler", "off"),
];
const FRAMEGENS: [(&str, &str); 4] = [("Off", "off"), ("2x", "2x"), ("3x", "3x"), ("4x", "4x")];
const FG_TYPES: [(&str, &str); 3] = [("Auto", "auto"), ("DLSS FG", "dlss"), ("FSR 3 FG", "fsr")];
const FPS_CAPS: [(&str, u32); 5] = [
    ("Uncapped", 0),
    ("30 FPS", 30),
    ("40 FPS", 40),
    ("60 FPS", 60),
    ("120 FPS", 120),
];

pub fn wide(text: &str) -> Vec<u16> {
    OsStr::new(text).encode_wide().chain(std::iter::once(0)).collect()
}

pub fn show_startup_error(message: &str) {
    let title = wide("DarlingLucia Launcher");
    let body = wide(message);
    // SAFETY: null-terminated UTF-16 strings passed to MessageBoxW.
    unsafe {
        MessageBoxW(null_mut(), body.as_ptr(), title.as_ptr(), MB_OK | MB_ICONERROR);
    }
}

pub fn run() -> Result<()> {
    let exe = env::current_exe()?;
    let root = exe.parent().context("launcher directory")?.to_path_buf();
    let config_path = root.join(CONFIG_NAME);
    let stored = Settings::load(&config_path)?;
    let first_run = stored.is_none();
    let mut settings = stored.unwrap_or_default();
    let gpu = GraphicsCard::detect().unwrap_or_else(|err| GraphicsCard {
        name: format!("Default D3D12 adapter unavailable ({err})"),
        mib: 0,
        vendor_id: 0,
        gpu_upload: None,
    });
    if first_run || settings.preset == Preset::Auto {
        settings.apply_preset(Preset::Auto, gpu.mib, gpu.is_nvidia());
    }
    if settings.game_dir.as_os_str().is_empty()
        && let Some(found) = backend::resolve_game_dir(&root, &settings)
    {
        settings.game_dir = found;
    }

    // SAFETY: registers a Win32 window class, creates the main window, and pumps the UI thread message loop.
    unsafe {
        let instance = GetModuleHandleW(null_mut());
        let class = wide("DarlingLuciaV2Launcher");
        let window_class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            lpszClassName: class.as_ptr(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            ..Default::default()
        };
        if RegisterClassW(&window_class) == 0 {
            return Err(std::io::Error::last_os_error()).context("registering launcher window");
        }
        let title = wide("DarlingLucia v2 Launcher");
        let style = (WS_OVERLAPPEDWINDOW & !(WS_THICKFRAME | WS_MAXIMIZEBOX)) | WS_CLIPCHILDREN;
        let mut bounds = RECT {
            left: 0,
            top: 0,
            right: theme::SIZE.0,
            bottom: theme::SIZE.1,
        };
        AdjustWindowRectEx(&raw mut bounds, style, 0, 0);
        let window = CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            bounds.right - bounds.left,
            bounds.bottom - bounds.top,
            null_mut(),
            null_mut(),
            instance,
            null_mut(),
        );
        if window.is_null() {
            return Err(std::io::Error::last_os_error()).context("opening launcher window");
        }
        let app = RefCell::new(App::new(window, root, config_path, settings, gpu));
        SetWindowLongPtrW(window, GWLP_USERDATA, (&raw const app) as isize);
        SetTimer(window, 1, 250, None);
        ShowWindow(window, SW_SHOW);
        let mut msg = MSG::default();
        loop {
            match GetMessageW(&raw mut msg, null_mut(), 0, 0) {
                -1 => return Err(std::io::Error::last_os_error()).context("reading launcher messages"),
                0 => break,
                _ => {
                    if IsDialogMessageW(window, &raw const msg) == 0 {
                        TranslateMessage(&raw const msg);
                        DispatchMessageW(&raw const msg);
                    }
                }
            }
        }
    }
    Ok(())
}

extern "system" fn window_proc(window: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: GWLP_USERDATA points to the RefCell<App> alive for the full lifetime of the window.
    unsafe {
        if msg == WM_DESTROY {
            SetWindowLongPtrW(window, GWLP_USERDATA, 0);
            KillTimer(window, 1);
            PostQuitMessage(0);
            return 0;
        }
        let ptr = GetWindowLongPtrW(window, GWLP_USERDATA) as *const RefCell<App>;
        if !ptr.is_null() && matches!(msg, WM_TIMER | WM_COMMAND) {
            if let Ok(mut app) = (*ptr).try_borrow_mut() {
                if msg == WM_TIMER {
                    app.tick();
                } else {
                    let id = w as u16;
                    let notification = (w >> 16) as u32;
                    if app.is_manual_setting_edit(l as HWND, notification) {
                        app.mark_custom();
                    }
                    if (notification == BN_CLICKED || (id == PRESET && notification == CBN_SELCHANGE))
                        && let Err(err) = app.command(id)
                    {
                        app.set_status(&format!("{err:#}"));
                    }
                }
            }
            return 0;
        }
        theme::message(window, msg, w, l).unwrap_or_else(|| DefWindowProcW(window, msg, w, l))
    }
}

struct App {
    window: HWND,
    root: PathBuf,
    config_path: PathBuf,
    settings: Settings,
    gpu: GraphicsCard,
    session: Session,
    last_log: String,
    preset: HWND,
    preset_desc: HWND,
    game_dir: HWND,
    runtime_exe: HWND,
    console: HWND,
    resolution: HWND,
    upscaler: HWND,
    framegen: HWND,
    fg_type: HWND,
    fps: HWND,
    stream_budget: HWND,
    ray_tracing: HWND,
    skip_intro: HWND,
    dynres: HWND,
    output: HWND,
    status: HWND,
    play_btn: HWND,
    preload_btn: HWND,
    d3d12_btn: HWND,
    dlss_btn: HWND,
    fsr_btn: HWND,
    zip_btn: HWND,
    ui_font: HFONT,
    mono_font: HFONT,
}

impl Drop for App {
    fn drop(&mut self) {
        // SAFETY: fonts created with CreateFontW in App::new.
        unsafe {
            if !self.ui_font.is_null() {
                DeleteObject(self.ui_font);
            }
            if !self.mono_font.is_null() {
                DeleteObject(self.mono_font);
            }
        }
    }
}

impl App {
    fn new(window: HWND, root: PathBuf, config_path: PathBuf, settings: Settings, gpu: GraphicsCard) -> Self {
        let ui_font = make_font("Segoe UI", 14, 400);
        let mono_font = make_font("Consolas", 13, 400);

        label(window, &gpu.summary(), 24, 62, 1070, 20, ui_font);

        label(window, "Preset", 24, 128, 100, 20, ui_font);
        let preset = combo(window, PRESET, 132, 124, 466, 220, ui_font);
        for p in Preset::ALL {
            combo_add(preset, p.label());
        }
        let preset_desc = label(window, "", 132, 152, 466, 20, ui_font);

        label(window, "Game folder", 24, 184, 100, 20, ui_font);
        let game_dir = edit(window, 132, 180, 386, 24, ui_font);
        button(window, GAME_BROWSE, "Browse...", 526, 179, 72, 26, ui_font);

        label(window, "Runtime EXE", 24, 218, 100, 20, ui_font);
        let runtime_exe = edit(window, 132, 214, 386, 24, ui_font);
        button(window, RUNTIME_BROWSE, "Browse...", 526, 213, 72, 26, ui_font);

        label(window, "Console", 24, 302, 100, 20, ui_font);
        let console = combo(window, 0, 132, 298, 220, 120, ui_font);
        for (label, _) in CONSOLES {
            combo_add(console, label);
        }

        label(window, "Resolution", 368, 302, 74, 20, ui_font);
        let resolution = combo(window, 0, 448, 298, 150, 160, ui_font);
        for (label, _) in RESOLUTIONS {
            combo_add(resolution, label);
        }

        label(window, "Upscaler", 24, 338, 100, 20, ui_font);
        let upscaler = combo(window, 0, 132, 334, 220, 160, ui_font);
        for (label, _) in UPSCALERS {
            combo_add(upscaler, label);
        }

        label(window, "FPS Cap", 368, 338, 74, 20, ui_font);
        let fps = combo(window, 0, 448, 334, 150, 160, ui_font);
        for (label, _) in FPS_CAPS {
            combo_add(fps, label);
        }

        label(window, "Frame Gen", 24, 374, 100, 20, ui_font);
        let framegen = combo(window, 0, 132, 370, 220, 140, ui_font);
        for (label, _) in FRAMEGENS {
            combo_add(framegen, label);
        }

        label(window, "FG Type", 368, 374, 74, 20, ui_font);
        let fg_type = combo(window, 0, 448, 370, 150, 120, ui_font);
        for (label, _) in FG_TYPES {
            combo_add(fg_type, label);
        }

        label(window, "Stream MB", 24, 410, 100, 20, ui_font);
        let stream_budget = edit(window, 132, 406, 110, 24, ui_font);
        label(window, "(0 = Auto by GPU VRAM)", 250, 410, 220, 20, ui_font);

        let ray_tracing = checkbox(window, "Hardware Ray Tracing (recommended on v2)", 132, 444, 340, 22, ui_font);
        let skip_intro = checkbox(window, "Skip startup / non-looping intro movies", 132, 470, 340, 22, ui_font);
        let dynres = checkbox(window, "Enable dynamic resolution (LARP_DYNRES)", 132, 496, 340, 22, ui_font);

        let play_btn = button(window, PLAY, "Play", 24, 534, 164, 36, ui_font);
        let preload_btn = button(window, PRELOAD, "Preload Shaders", 198, 534, 132, 36, ui_font);
        let zip_btn = button(window, ZIP_LOGS, "Zip Logs", 340, 534, 124, 36, ui_font);
        button(window, SAVE, "Save", 474, 534, 124, 36, ui_font);

        let d3d12_btn = button(window, GET_D3D12, "Setup D3D12", 24, 576, 184, 28, ui_font);
        let dlss_btn = button(window, GET_DLSS, "Setup DLSS", 218, 576, 184, 28, ui_font);
        let fsr_btn = button(window, GET_FSR, "Setup FSR", 412, 576, 186, 28, ui_font);

        let output = console_box(window, OUTPUT, 642, 124, 454, 480, mono_font);
        let status = label(window, "Ready. Select your game folder and click Play.", 24, 632, 1070, 22, ui_font);

        let mut app = Self {
            window,
            root,
            config_path,
            settings,
            gpu,
            session: Session::new(),
            last_log: String::new(),
            preset,
            preset_desc,
            game_dir,
            runtime_exe,
            console,
            resolution,
            upscaler,
            framegen,
            fg_type,
            fps,
            stream_budget,
            ray_tracing,
            skip_intro,
            dynres,
            output,
            status,
            play_btn,
            preload_btn,
            d3d12_btn,
            dlss_btn,
            fsr_btn,
            zip_btn,
            ui_font,
            mono_font,
        };
        app.populate_controls();
        app.session.push_line("DarlingLucia v2 Launcher ready.");
        app.session.push_line("Tip: First-time users click 'Setup D3D12' once to download Agility SDK, then click 'Play'.");
        app.refresh_console();
        app
    }

    fn populate_controls(&self) {
        let preset_idx = Preset::ALL.iter().position(|&p| p == self.settings.preset).unwrap_or(0);
        combo_select(self.preset, preset_idx);
        set_text(self.preset_desc, self.settings.preset.description());

        set_text(self.game_dir, &self.settings.game_dir.to_string_lossy());
        let shown_rt = backend::resolve_runtime(&self.root, &self.settings)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.settings.runtime_exe.to_string_lossy().into_owned());
        set_text(self.runtime_exe, &shown_rt);

        combo_select(
            self.console,
            CONSOLES.iter().position(|(_, v)| *v == self.settings.console).unwrap_or(0),
        );
        combo_select(
            self.resolution,
            RESOLUTIONS.iter().position(|(_, v)| *v == self.settings.resolution).unwrap_or(3),
        );
        combo_select(
            self.upscaler,
            UPSCALERS.iter().position(|(_, v)| *v == self.settings.upscaler).unwrap_or(0),
        );
        combo_select(
            self.framegen,
            FRAMEGENS.iter().position(|(_, v)| *v == self.settings.framegen).unwrap_or(0),
        );
        combo_select(
            self.fg_type,
            FG_TYPES.iter().position(|(_, v)| *v == self.settings.fg_type).unwrap_or(0),
        );
        combo_select(
            self.fps,
            FPS_CAPS.iter().position(|(_, v)| *v == self.settings.fps).unwrap_or(3),
        );
        set_text(self.stream_budget, &self.settings.stream_budget_mb.to_string());
        set_checked(self.ray_tracing, self.settings.ray_tracing);
        set_checked(self.skip_intro, self.settings.skip_intro);
        set_checked(self.dynres, self.settings.dynres);
    }

    fn read_controls(&mut self) {
        let idx = combo_index(self.preset);
        self.settings.preset = *Preset::ALL.get(idx).unwrap_or(&Preset::Custom);
        self.settings.game_dir = PathBuf::from(get_text(self.game_dir).trim());
        let rt_text = get_text(self.runtime_exe);
        let rt_trimmed = rt_text.trim();
        let auto_rt = backend::resolve_runtime(&self.root, &Settings::default());
        if auto_rt.as_deref() == Some(Path::new(rt_trimmed)) {
            self.settings.runtime_exe = PathBuf::new();
        } else {
            self.settings.runtime_exe = PathBuf::from(rt_trimmed);
        }
        self.settings.console = CONSOLES.get(combo_index(self.console)).map_or("series-s", |x| x.1).to_owned();
        self.settings.resolution = RESOLUTIONS.get(combo_index(self.resolution)).map_or("1080p", |x| x.1).to_owned();
        self.settings.upscaler = UPSCALERS.get(combo_index(self.upscaler)).map_or("quality", |x| x.1).to_owned();
        self.settings.framegen = FRAMEGENS.get(combo_index(self.framegen)).map_or("off", |x| x.1).to_owned();
        self.settings.fg_type = FG_TYPES.get(combo_index(self.fg_type)).map_or("auto", |x| x.1).to_owned();
        self.settings.fps = FPS_CAPS.get(combo_index(self.fps)).map_or(60, |x| x.1);
        self.settings.stream_budget_mb = get_text(self.stream_budget).trim().parse().unwrap_or(0);
        self.settings.ray_tracing = is_checked(self.ray_tracing);
        self.settings.skip_intro = is_checked(self.skip_intro);
        self.settings.dynres = is_checked(self.dynres);
    }

    fn is_manual_setting_edit(&self, child: HWND, notification: u32) -> bool {
        let is_combo = matches!(
            child,
            c if c == self.console
                || c == self.resolution
                || c == self.upscaler
                || c == self.framegen
                || c == self.fg_type
                || c == self.fps
        );
        let is_check = child == self.ray_tracing || child == self.skip_intro || child == self.dynres;
        (is_combo && notification == CBN_SELCHANGE)
            || (is_check && notification == BN_CLICKED)
            || (child == self.stream_budget && notification == EN_CHANGE)
    }

    fn mark_custom(&mut self) {
        if self.settings.preset != Preset::Custom {
            self.settings.preset = Preset::Custom;
            let idx = Preset::ALL.iter().position(|&p| p == Preset::Custom).unwrap_or(6);
            combo_select(self.preset, idx);
            set_text(self.preset_desc, Preset::Custom.description());
        }
    }

    fn command(&mut self, id: u16) -> Result<()> {
        match id {
            PRESET => {
                let idx = combo_index(self.preset);
                let chosen = *Preset::ALL.get(idx).unwrap_or(&Preset::Auto);
                self.read_controls();
                self.settings.apply_preset(chosen, self.gpu.mib, self.gpu.is_nvidia());
                self.populate_controls();
                self.set_status(&format!("Applied preset: {}", chosen.label()));
            }
            GAME_BROWSE => {
                if let Some(file) = browse_file(
                    self.window,
                    "Select title executable",
                    "Title Executables (*.exe)\0*.exe\0All Files\0*.*\0\0",
                ) {
                    set_text(self.game_dir, &file.to_string_lossy());
                    self.settings.game_dir = file;
                    self.set_status("Selected title executable.");
                }
            }
            RUNTIME_BROWSE => {
                if let Some(file) = browse_file(
                    self.window,
                    "Select DarlingLucia.exe",
                    "Runtime Executables (*.exe)\0*.exe\0All Files\0*.*\0\0",
                ) {
                    set_text(self.runtime_exe, &file.to_string_lossy());
                    self.settings.runtime_exe = file;
                    self.set_status("Selected runtime executable.");
                }
            }
            SAVE => {
                self.read_controls();
                self.settings.save(&self.config_path)?;
                self.set_status(&format!("Saved settings to {}", self.config_path.display()));
            }
            PLAY => self.launch(Action::Play)?,
            PRELOAD => self.launch(Action::Preload)?,
            GET_D3D12 => self.launch(Action::GetD3d12)?,
            GET_DLSS => self.launch(Action::GetDlss)?,
            GET_FSR => self.launch(Action::GetFsr)?,
            ZIP_LOGS => self.launch(Action::ZipLogs)?,
            _ => {}
        }
        Ok(())
    }

    fn launch(&mut self, action: Action) -> Result<()> {
        self.read_controls();
        self.session.start(action, &self.settings, &self.config_path)?;
        self.set_busy(true);
        self.set_status(&format!("{} running...", action.label()));
        self.refresh_console();
        Ok(())
    }

    fn tick(&mut self) {
        if let Some((action, result)) = self.session.poll() {
            self.set_busy(false);
            match result {
                Ok(status) if status.success() => {
                    self.set_status(&format!("{} finished cleanly.", action.label()));
                }
                Ok(status) => {
                    self.set_status(&format!("{} exited with code {}.", action.label(), status));
                }
                Err(err) => {
                    self.set_status(&format!("{} error: {err:#}", action.label()));
                }
            }
        }
        self.refresh_console();
    }

    fn set_busy(&self, busy: bool) {
        let enabled = i32::from(!busy);
        for btn in [
            self.play_btn,
            self.preload_btn,
            self.d3d12_btn,
            self.dlss_btn,
            self.fsr_btn,
            self.zip_btn,
        ] {
            // SAFETY: valid child button HWND owned by the main window.
            unsafe {
                EnableWindow(btn, enabled);
            }
        }
    }

    fn refresh_console(&mut self) {
        let text = self.session.snapshot();
        if text != self.last_log {
            set_text(self.output, &text);
            let len = text.encode_utf16().count();
            // SAFETY: valid multiline edit control HWND.
            unsafe {
                SendMessageW(self.output, EM_SETSEL, len, len as isize);
                SendMessageW(self.output, EM_SCROLLCARET, 0, 0);
            }
            self.last_log = text;
        }
    }

    fn set_status(&self, msg: &str) {
        set_text(self.status, msg);
    }
}

fn make_font(face: &str, height: i32, weight: i32) -> HFONT {
    let name = wide(face);
    // SAFETY: standard Win32 GDI font creation with fallback to DEFAULT_GUI_FONT.
    unsafe {
        let font = CreateFontW(
            -height,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            0,
            0,
            0,
            CLEARTYPE_QUALITY as u32,
            0,
            name.as_ptr(),
        );
        if font.is_null() {
            GetStockObject(DEFAULT_GUI_FONT) as HFONT
        } else {
            font
        }
    }
}

fn apply_font(hwnd: HWND, font: HFONT) {
    // SAFETY: valid child control HWND and GDI font handle.
    unsafe {
        SendMessageW(hwnd, WM_SETFONT, font as usize, 1);
    }
}

fn label(parent: HWND, text: &str, x: i32, y: i32, w: i32, h: i32, font: HFONT) -> HWND {
    let class = wide("STATIC");
    let title = wide(text);
    // SAFETY: creates a child STATIC control on the live parent window.
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            WS_CHILD | WS_VISIBLE,
            x,
            y,
            w,
            h,
            parent,
            null_mut(),
            null_mut(),
            null_mut(),
        )
    };
    apply_font(hwnd, font);
    hwnd
}

fn edit(parent: HWND, x: i32, y: i32, w: i32, h: i32, font: HFONT) -> HWND {
    let class = wide("EDIT");
    let empty = wide("");
    // SAFETY: creates a child EDIT control on the live parent window.
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_CLIENTEDGE,
            class.as_ptr(),
            empty.as_ptr(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL as u32,
            x,
            y,
            w,
            h,
            parent,
            null_mut(),
            null_mut(),
            null_mut(),
        )
    };
    apply_font(hwnd, font);
    hwnd
}

fn console_box(parent: HWND, id: u16, x: i32, y: i32, w: i32, h: i32, font: HFONT) -> HWND {
    let class = wide("EDIT");
    let empty = wide("");
    // SAFETY: creates a read-only scrollable multiline EDIT control on the live parent window.
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_CLIENTEDGE,
            class.as_ptr(),
            empty.as_ptr(),
            WS_CHILD
                | WS_VISIBLE
                | WS_VSCROLL
                | ES_MULTILINE as u32
                | ES_AUTOVSCROLL as u32
                | ES_READONLY as u32,
            x,
            y,
            w,
            h,
            parent,
            id as HMENU,
            null_mut(),
            null_mut(),
        )
    };
    apply_font(hwnd, font);
    hwnd
}

fn combo(parent: HWND, id: u16, x: i32, y: i32, w: i32, h: i32, font: HFONT) -> HWND {
    let class = wide("COMBOBOX");
    let empty = wide("");
    // SAFETY: creates a dropdown-list COMBOBOX control on the live parent window.
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            empty.as_ptr(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32,
            x,
            y,
            w,
            h,
            parent,
            id as HMENU,
            null_mut(),
            null_mut(),
        )
    };
    apply_font(hwnd, font);
    hwnd
}

fn checkbox(parent: HWND, text: &str, x: i32, y: i32, w: i32, h: i32, font: HFONT) -> HWND {
    let class = wide("BUTTON");
    let title = wide(text);
    // SAFETY: creates an auto-checkbox BUTTON control on the live parent window.
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_AUTOCHECKBOX as u32,
            x,
            y,
            w,
            h,
            parent,
            null_mut(),
            null_mut(),
            null_mut(),
        )
    };
    apply_font(hwnd, font);
    hwnd
}

fn button(parent: HWND, id: u16, text: &str, x: i32, y: i32, w: i32, h: i32, font: HFONT) -> HWND {
    let class = wide("BUTTON");
    let title = wide(text);
    // SAFETY: creates an owner-drawn BUTTON control on the live parent window.
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_OWNERDRAW as u32,
            x,
            y,
            w,
            h,
            parent,
            id as HMENU,
            null_mut(),
            null_mut(),
        )
    };
    apply_font(hwnd, font);
    hwnd
}

fn combo_add(hwnd: HWND, text: &str) {
    let w = wide(text);
    // SAFETY: null-terminated UTF-16 string sent to CB_ADDSTRING.
    unsafe {
        SendMessageW(hwnd, CB_ADDSTRING, 0, w.as_ptr() as isize);
    }
}

fn combo_select(hwnd: HWND, idx: usize) {
    // SAFETY: valid COMBOBOX HWND.
    unsafe {
        SendMessageW(hwnd, CB_SETCURSEL, idx, 0);
    }
}

fn combo_index(hwnd: HWND) -> usize {
    // SAFETY: valid COMBOBOX HWND.
    let res = unsafe { SendMessageW(hwnd, CB_GETCURSEL, 0, 0) };
    res.max(0) as usize
}

fn set_text(hwnd: HWND, text: &str) {
    let w = wide(text);
    // SAFETY: null-terminated UTF-16 string passed to SetWindowTextW.
    unsafe {
        SetWindowTextW(hwnd, w.as_ptr());
    }
}

fn get_text(hwnd: HWND) -> String {
    // SAFETY: queries window text length and reads into a properly sized UTF-16 buffer.
    unsafe {
        let len = GetWindowTextLengthW(hwnd).max(0) as usize;
        let mut buf = vec![0u16; len + 1];
        let written = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32).max(0) as usize;
        String::from_utf16_lossy(&buf[..written])
    }
}

fn set_checked(hwnd: HWND, checked: bool) {
    // SAFETY: valid checkbox BUTTON HWND.
    unsafe {
        SendMessageW(hwnd, BM_SETCHECK, usize::from(checked), 0);
    }
}

fn is_checked(hwnd: HWND) -> bool {
    // SAFETY: valid checkbox BUTTON HWND.
    unsafe { SendMessageW(hwnd, BM_GETCHECK, 0, 0) != 0 }
}

fn browse_file(owner: HWND, title: &str, filter: &str) -> Option<PathBuf> {
    let mut buffer = vec![0u16; 4096];
    let title_w = wide(title);
    let filter_w: Vec<u16> = OsStr::new(filter).encode_wide().collect();
    let mut dialog = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: filter_w.as_ptr(),
        lpstrFile: buffer.as_mut_ptr(),
        nMaxFile: buffer.len() as u32,
        lpstrTitle: title_w.as_ptr(),
        Flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
        ..Default::default()
    };
    // SAFETY: OPENFILENAMEW points to live UTF-16 buffers for the duration of GetOpenFileNameW.
    let ok = unsafe { GetOpenFileNameW(&raw mut dialog) };
    if ok == 0 {
        return None;
    }
    let end = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
    Some(PathBuf::from(OsString::from_wide(&buffer[..end])))
}
