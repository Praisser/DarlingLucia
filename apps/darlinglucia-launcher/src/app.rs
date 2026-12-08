use std::env;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use egui::{Color32, CornerRadius, FontId, RichText, ScrollArea, Stroke, StrokeKind, Ui, Vec2};

use crate::backend::{
    self, Action, CacheStatus, GraphicsCard, ModEntry, PastRun, Session, format_last_played,
    format_playtime,
};
use crate::config::{CONFIG_NAME, Preset, Settings};
use crate::theme::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NavTab {
    Library,
    Warmup,
    Mods,
    PastRuns,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LibrarySub {
    Overview,
    GameSettings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettingsCat {
    Picture,
    Upscaling,
    RayTracing,
    Controls,
}

pub struct LauncherApp {
    root: PathBuf,
    config_path: PathBuf,
    settings: Settings,
    gpu: GraphicsCard,
    cache: CacheStatus,
    mods: Vec<ModEntry>,
    runs: Vec<PastRun>,
    session: Session,
    nav: NavTab,
    lib_sub: LibrarySub,
    settings_cat: SettingsCat,
    search: String,
    status_msg: String,
    show_console: bool,
}

impl LauncherApp {
    pub fn new() -> Self {
        let exe = env::current_exe().unwrap_or_else(|_| PathBuf::from("."));
        let root = exe.parent().map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
        let config_path = root.join(CONFIG_NAME);
        let stored = Settings::load(&config_path).ok().flatten();
        let first_run = stored.is_none();
        let mut settings = stored.unwrap_or_default();
        let gpu = GraphicsCard::detect().unwrap_or_else(|err| GraphicsCard {
            name: format!("D3D12 Adapter ({err})"),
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
        let runtime = backend::resolve_runtime(&root, &settings);
        let cache = CacheStatus::inspect(&root, runtime.as_deref());
        let mods = backend::scan_mods(&root);
        let runs = backend::scan_past_runs(&root);
        let session = Session::new();
        session.push_line("DarlingLucia v2 Launcher ready.");

        Self {
            root,
            config_path,
            settings,
            gpu,
            cache,
            mods,
            runs,
            session,
            nav: NavTab::Library,
            lib_sub: LibrarySub::Overview,
            settings_cat: SettingsCat::Picture,
            search: String::new(),
            status_msg: "Ready".to_owned(),
            show_console: false,
        }
    }

    fn refresh_data(&mut self) {
        let runtime = backend::resolve_runtime(&self.root, &self.settings);
        self.cache = CacheStatus::inspect(&self.root, runtime.as_deref());
        self.mods = backend::scan_mods(&self.root);
        self.runs = backend::scan_past_runs(&self.root);
    }

    fn trigger(&mut self, action: Action) {
        match self.session.start(action, &self.settings, &self.config_path) {
            Ok(()) => {
                self.status_msg = format!("{} running...", action.label());
                if !matches!(action, Action::Play) {
                    self.show_console = true;
                }
            }
            Err(err) => {
                self.status_msg = format!("{err:#}");
                self.session.push_line(format!("[Error] {err:#}"));
                self.show_console = true;
            }
        }
    }

    fn save_settings(&mut self) {
        if let Err(err) = self.settings.save(&self.config_path) {
            self.status_msg = format!("Save failed: {err:#}");
        }
    }

    fn title_display_name(&self) -> String {
        if self.settings.game_dir.as_os_str().is_empty() {
            return "No title selected".to_owned();
        }
        self.settings
            .game_dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Configured Title".to_owned())
    }

    fn pick_title(&mut self) {
        if let Some(folder) = rfd::FileDialog::new()
            .set_title("Select Xbox Series Title Folder")
            .pick_folder()
        {
            self.settings.game_dir = folder;
            self.save_settings();
            self.status_msg = "Updated title folder.".to_owned();
        }
    }

    fn pick_runtime(&mut self) {
        if let Some(file) = rfd::FileDialog::new()
            .set_title("Select DarlingLucia.exe")
            .add_filter("Executable", &["exe"])
            .pick_file()
        {
            self.settings.runtime_exe = file;
            self.save_settings();
            self.refresh_data();
            self.status_msg = "Updated runtime executable.".to_owned();
        }
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        for path in dropped {
            if path.is_dir() {
                self.settings.game_dir = path;
                self.save_settings();
                self.status_msg = "Added title folder from drag-and-drop.".to_owned();
            } else if path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("dll") || e.eq_ignore_ascii_case("asi"))
            {
                match backend::install_mod_file(&self.root, &path) {
                    Ok(_) => {
                        self.mods = backend::scan_mods(&self.root);
                        self.status_msg = format!("Added mod {}", path.file_name().unwrap_or_default().to_string_lossy());
                    }
                    Err(err) => self.status_msg = format!("{err:#}"),
                }
            }
        }
    }
}

impl eframe::App for LauncherApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_dropped_files(ctx);

        if let Some((action, elapsed, res)) = self.session.poll() {
            if action == Action::Play && elapsed.as_secs() >= 5 {
                self.settings.play_seconds = self.settings.play_seconds.saturating_add(elapsed.as_secs());
                self.settings.last_played_epoch = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                self.save_settings();
            }
            match res {
                Ok(status) if status.success() => {
                    self.status_msg = format!("{} finished cleanly.", action.label());
                }
                Ok(status) => {
                    self.status_msg = format!("{} exited ({status}).", action.label());
                }
                Err(err) => {
                    self.status_msg = format!("{} error: {err:#}", action.label());
                }
            }
            self.refresh_data();
        }

        if self.session.running().is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }

        // Left navigation sidebar.
        egui::SidePanel::left("sidebar")
            .resizable(false)
            .exact_width(220.0)
            .frame(
                egui::Frame::new()
                    .fill(BG_SIDEBAR)
                    .stroke(Stroke::new(1.0_f32, BORDER))
                    .inner_margin(egui::Margin::symmetric(14, 18)),
            )
            .show(ctx, |ui| {
                self.draw_sidebar(ui);
            });

        // Bottom live console drawer (collapsible).
        if self.show_console {
            egui::TopBottomPanel::bottom("console_drawer")
                .resizable(true)
                .default_height(180.0)
                .frame(
                    egui::Frame::new()
                        .fill(BG_SIDEBAR)
                        .stroke(Stroke::new(1.0_f32, BORDER))
                        .inner_margin(egui::Margin::same(12)),
                )
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("RUNTIME CONSOLE").color(ACCENT_MINT).strong().size(12.0));
                        ui.label(RichText::new(&self.status_msg).color(TEXT_MUTED).size(12.0));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ghost_button(ui, "Hide", true).clicked() {
                                self.show_console = false;
                            }
                        });
                    });
                    ui.add_space(6.0);
                    let lines = self.session.lines_snapshot();
                    ScrollArea::vertical()
                        .stick_to_bottom(true)
                        .show(ui, |ui| {
                            for line in lines {
                                ui.label(RichText::new(line).monospace().size(11.5).color(TEXT_PRIMARY));
                            }
                        });
                });
        }

        // Main content area.
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(BG_CANVAS)
                    .inner_margin(egui::Margin::symmetric(24, 18)),
            )
            .show(ctx, |ui| {
                self.draw_top_bar(ui);
                ui.add_space(16.0);
                ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| match self.nav {
                    NavTab::Library => self.draw_library(ui),
                    NavTab::Warmup => self.draw_warmup(ui),
                    NavTab::Mods => self.draw_mods(ui),
                    NavTab::PastRuns => self.draw_past_runs(ui),
                    NavTab::Settings => self.draw_settings(ui),
                });
            });
    }
}

impl LauncherApp {
    fn draw_sidebar(&mut self, ui: &mut Ui) {
        // Brand header.
        ui.horizontal(|ui| {
            let (badge, _) = ui.allocate_exact_size(Vec2::new(28.0, 28.0), egui::Sense::hover());
            ui.painter().rect(
                badge,
                CornerRadius::same(6),
                ACCENT_MINT,
                Stroke::NONE,
                StrokeKind::Inside,
            );
            ui.painter().text(
                badge.center(),
                egui::Align2::CENTER_CENTER,
                "DL",
                FontId::proportional(13.0),
                TEXT_DARK,
            );
            ui.add_space(6.0);
            ui.label(RichText::new("DarlingLucia").color(TEXT_PRIMARY).strong().size(18.0));
        });

        ui.add_space(22.0);
        let title_count = if self.settings.game_dir.as_os_str().is_empty() { "0" } else { "1" };
        if sidebar_item(ui, "▣", "Library", Some(title_count), self.nav == NavTab::Library).clicked() {
            self.nav = NavTab::Library;
        }
        ui.add_space(4.0);
        if sidebar_item(ui, "⚡", "Warm-up", None, self.nav == NavTab::Warmup).clicked() {
            self.nav = NavTab::Warmup;
        }
        ui.add_space(4.0);
        let mod_badge = if self.mods.is_empty() {
            None
        } else {
            Some(self.mods.iter().filter(|m| m.enabled).count().to_string())
        };
        if sidebar_item(ui, "❖", "Mods", mod_badge.as_deref(), self.nav == NavTab::Mods).clicked() {
            self.nav = NavTab::Mods;
        }
        ui.add_space(4.0);
        if sidebar_item(ui, "📈", "Past runs", None, self.nav == NavTab::PastRuns).clicked() {
            self.runs = backend::scan_past_runs(&self.root);
            self.nav = NavTab::PastRuns;
        }
        ui.add_space(4.0);
        if sidebar_item(ui, "⚙", "Settings", None, self.nav == NavTab::Settings).clicked() {
            self.nav = NavTab::Settings;
        }

        // Bottom STATUS card.
        ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
            ui.add_space(4.0);
            ui.label(RichText::new("DarlingLucia v2 · GPL-3.0").color(TEXT_MUTED).size(11.0));
            ui.add_space(8.0);
            card_frame().inner_margin(egui::Margin::same(12)).show(ui, |ui| {
                ui.label(RichText::new("STATUS").color(TEXT_MUTED).strong().size(10.5));
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("●").color(ACCENT_MINT).size(10.0));
                    ui.label(RichText::new("Engine v2.0.2").color(TEXT_PRIMARY).size(12.0));
                });
                ui.horizontal(|ui| {
                    ui.label(RichText::new("●").color(ACCENT_MINT).size(10.0));
                    ui.label(RichText::new("Launcher v2.0").color(TEXT_PRIMARY).size(12.0));
                });
                ui.add_space(4.0);
                let vram_gb = self.gpu.mib as f32 / 1024.0;
                ui.label(
                    RichText::new(format!("{:.1} GB VRAM", vram_gb))
                        .color(TEXT_MUTED)
                        .size(11.0),
                );
                ui.add_space(6.0);
                if ghost_button(
                    ui,
                    if self.show_console { "Hide console" } else { "Show console" },
                    true,
                )
                .clicked()
                {
                    self.show_console = !self.show_console;
                }
            });
        });
    }

    fn draw_top_bar(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let search_edit = egui::TextEdit::singleline(&mut self.search)
                .hint_text("Search your library or settings...")
                .desired_width(340.0);
            ui.add(search_edit);

            ui.add_space(12.0);
            if let Some(act) = self.session.running() {
                ui.label(
                    RichText::new(format!("● Running: {}", act.label()))
                        .color(ACCENT_MINT)
                        .strong()
                        .size(12.5),
                );
            } else {
                ui.label(RichText::new(&self.status_msg).color(TEXT_MUTED).size(12.5));
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ghost_button(ui, "+ Add title", true).clicked() {
                    self.pick_title();
                }
                if ghost_button(ui, "↻ Refresh", true).clicked() {
                    self.refresh_data();
                    self.status_msg = "Refreshed status.".to_owned();
                }
            });
        });
    }

    fn draw_library(&mut self, ui: &mut Ui) {
        // Hero card.
        let hero_h = 210.0;
        let (hero_rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), hero_h), egui::Sense::hover());
        paint_hero_backdrop(ui.painter(), hero_rect);

        let content_rect = hero_rect.shrink2(Vec2::new(26.0, 22.0));
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(content_rect));
        child.label(RichText::new("━  JUMP BACK IN").color(ACCENT_MINT).strong().size(11.5));
        child.add_space(4.0);
        child.label(RichText::new(self.title_display_name()).color(TEXT_PRIMARY).strong().size(30.0));
        child.add_space(4.0);
        child.horizontal(|ui| {
            ui.label(RichText::new(format_playtime(self.settings.play_seconds)).color(TEXT_MUTED).size(12.5));
            ui.label(RichText::new("  ·  ").color(TEXT_MUTED));
            ui.label(
                RichText::new(format_last_played(self.settings.last_played_epoch))
                    .color(TEXT_MUTED)
                    .size(12.5),
            );
        });
        child.add_space(16.0);
        let busy = self.session.running().is_some();
        let console_tag = if self.settings.console == "series-x" { "Series X" } else { "Series S" };
        let shader_tag = if self.cache.ready { "Shaders ready" } else { "Warm-up recommended" };
        child.horizontal(|ui| {
            if hero_play_button(ui, "PLAY", &format!("{console_tag} · {shader_tag}"), !busy).clicked() {
                self.trigger(Action::Play);
            }
            ui.add_space(8.0);
            if let Some(last) = self.runs.first() {
                let lbl = format!("Past runs  ·  Last: {:.1} FPS", last.avg_fps);
                if ghost_button(ui, &lbl, true).clicked() {
                    self.nav = NavTab::PastRuns;
                }
                ui.add_space(6.0);
            }
            if ghost_button(ui, "⚡ Warm up", !busy).clicked() {
                self.trigger(Action::Preload);
            }
            ui.add_space(6.0);
            if ghost_button(ui, "ⓘ Game settings", true).clicked() {
                self.lib_sub = LibrarySub::GameSettings;
            }
        });

        ui.add_space(16.0);

        // Overview / Game settings sub-tabs.
        ui.horizontal(|ui| {
            let ov_active = self.lib_sub == LibrarySub::Overview;
            if ui
                .selectable_label(
                    ov_active,
                    RichText::new("Overview").size(14.0).color(if ov_active { ACCENT_MINT } else { TEXT_MUTED }),
                )
                .clicked()
            {
                self.lib_sub = LibrarySub::Overview;
            }
            ui.add_space(12.0);
            let gs_active = self.lib_sub == LibrarySub::GameSettings;
            if ui
                .selectable_label(
                    gs_active,
                    RichText::new("Game settings")
                        .size(14.0)
                        .color(if gs_active { ACCENT_MINT } else { TEXT_MUTED }),
                )
                .clicked()
            {
                self.lib_sub = LibrarySub::GameSettings;
            }
        });
        ui.add_space(12.0);

        match self.lib_sub {
            LibrarySub::Overview => self.draw_library_overview(ui),
            LibrarySub::GameSettings => self.draw_game_settings(ui),
        }
    }

    fn draw_library_overview(&mut self, ui: &mut Ui) {
        ui.columns(3, |cols| {
            card_frame().show(&mut cols[0], |ui| {
                ui.label(RichText::new("DETECTED GPU").color(TEXT_MUTED).strong().size(11.0));
                ui.add_space(6.0);
                ui.label(RichText::new(&self.gpu.name).color(TEXT_PRIMARY).strong().size(15.0));
                ui.add_space(4.0);
                let upload_str = match self.gpu.gpu_upload {
                    Some(true) => "GPU Upload Heaps: Supported",
                    Some(false) => "GPU Upload Heaps: Unavailable",
                    None => "GPU Upload Heaps: Unknown",
                };
                ui.label(
                    RichText::new(format!("{} MiB VRAM · {upload_str}", self.gpu.mib))
                        .color(TEXT_MUTED)
                        .size(12.0),
                );
            });

            card_frame().show(&mut cols[1], |ui| {
                ui.label(RichText::new("SHADER CACHE").color(TEXT_MUTED).strong().size(11.0));
                ui.add_space(6.0);
                let (state, color) = if self.cache.ready {
                    ("Shaders ready", ACCENT_MINT)
                } else {
                    ("Needs warm-up", ACCENT_AMBER)
                };
                ui.label(RichText::new(state).color(color).strong().size(15.0));
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!("{} cached files · {} MB", self.cache.blob_files, self.cache.total_mb))
                        .color(TEXT_MUTED)
                        .size(12.0),
                );
            });

            card_frame().show(&mut cols[2], |ui| {
                ui.label(RichText::new("COMPANION RUNTIMES").color(TEXT_MUTED).strong().size(11.0));
                ui.add_space(6.0);
                let d3d = if self.cache.d3d12_installed { "D3D12 ✓" } else { "D3D12 missing" };
                let dlss = if self.cache.dlss_installed { "DLSS ✓" } else { "DLSS —" };
                let fsr = if self.cache.fsr_installed { "FSR ✓" } else { "FSR —" };
                ui.label(
                    RichText::new(format!("{d3d}   {dlss}   {fsr}"))
                        .color(if self.cache.d3d12_installed { ACCENT_MINT } else { ACCENT_AMBER })
                        .strong()
                        .size(14.0),
                );
                ui.add_space(4.0);
                ui.label(
                    RichText::new("In-game: F1/F10 Settings · F3 Perf · F4 Mod Menu")
                        .color(TEXT_MUTED)
                        .size(12.0),
                );
            });
        });

        ui.add_space(14.0);
        card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Quick Presets").color(TEXT_PRIMARY).strong().size(15.0));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if mint_button(ui, "Optimize for this PC", true).clicked() {
                        self.settings.apply_preset(Preset::Auto, self.gpu.mib, self.gpu.is_nvidia());
                        self.save_settings();
                        self.status_msg = "Applied recommended GPU preset.".to_owned();
                    }
                });
            });
            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                for p in Preset::ALL {
                    if p == Preset::Custom {
                        continue;
                    }
                    let active = self.settings.preset == p;
                    let btn = egui::Button::new(
                        RichText::new(p.label())
                            .size(12.5)
                            .color(if active { ACCENT_MINT } else { TEXT_PRIMARY }),
                    )
                    .fill(if active { ACCENT_MINT_BG } else { BG_CARD_ALT })
                    .stroke(Stroke::new(1.0_f32, if active { ACCENT_MINT } else { BORDER }))
                    .corner_radius(CornerRadius::same(6));
                    if ui.add(btn).clicked() {
                        self.settings.apply_preset(p, self.gpu.mib, self.gpu.is_nvidia());
                        self.save_settings();
                        self.status_msg = format!("Applied preset: {}", p.label());
                    }
                }
            });
        });
    }

    fn draw_game_settings(&mut self, ui: &mut Ui) {
        // Recommendation banner (matching Image 2).
        let diffs = self.settings.diff_count_vs_recommended(self.gpu.mib, self.gpu.is_nvidia());
        card_frame().inner_margin(egui::Margin::symmetric(14, 10)).show(ui, |ui| {
            ui.horizontal(|ui| {
                let msg = if diffs == 0 {
                    "All settings match the recommended configuration for this PC.".to_owned()
                } else {
                    format!("{diffs} setting(s) differ from the recommendation for this PC.")
                };
                ui.label(RichText::new(msg).color(if diffs == 0 { ACCENT_MINT } else { TEXT_PRIMARY }).size(13.0));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if mint_button(ui, "Optimize...", true).clicked() {
                        self.settings.apply_preset(Preset::Auto, self.gpu.mib, self.gpu.is_nvidia());
                        self.save_settings();
                        self.status_msg = "Applied recommended PC settings.".to_owned();
                    }
                });
            });
        });

        ui.add_space(12.0);
        // Sub-category pills.
        ui.horizontal(|ui| {
            for (cat, label) in [
                (SettingsCat::Picture, "Picture"),
                (SettingsCat::Upscaling, "Upscaling & frame gen"),
                (SettingsCat::RayTracing, "Ray tracing & quality"),
                (SettingsCat::Controls, "Controls & mods"),
            ] {
                let active = self.settings_cat == cat;
                let btn = egui::Button::new(
                    RichText::new(label)
                        .size(13.0)
                        .strong()
                        .color(if active { TEXT_DARK } else { TEXT_MUTED }),
                )
                .fill(if active { ACCENT_MINT } else { Color32::TRANSPARENT })
                .corner_radius(CornerRadius::same(5));
                if ui.add(btn).clicked() {
                    self.settings_cat = cat;
                }
            }
        });
        ui.add_space(12.0);

        let mut changed = false;
        let busy = self.session.running().is_some();

        ui.columns(3, |cols| {
            // Left + center settings cards.
            card_frame().show(&mut cols[0], |ui| match self.settings_cat {
                SettingsCat::Picture => {
                    ui.label(RichText::new("Display").color(TEXT_PRIMARY).strong().size(15.0));
                    ui.add_space(10.0);
                    ui.label(RichText::new("Display mode").color(TEXT_MUTED).size(12.0));
                    if pill_selector(
                        ui,
                        &mut self.settings.display_mode,
                        &[
                            ("Borderless", "borderless"),
                            ("Fullscreen", "fullscreen"),
                            ("Windowed", "windowed"),
                        ],
                    ) {
                        changed = true;
                    }
                    ui.add_space(12.0);
                    ui.label(RichText::new("Output resolution").color(TEXT_MUTED).size(12.0));
                    if pill_selector(
                        ui,
                        &mut self.settings.resolution,
                        &[("Auto", "auto"), ("720p", "720p"), ("1080p", "1080p"), ("1440p", "1440p"), ("4K", "4k")],
                    ) {
                        changed = true;
                    }
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("HDR10 output").color(TEXT_PRIMARY).size(13.0));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if mint_toggle(ui, &mut self.settings.hdr).changed() {
                                changed = true;
                            }
                        });
                    });
                }
                SettingsCat::Upscaling => {
                    ui.label(RichText::new("Upscaler").color(TEXT_PRIMARY).strong().size(15.0));
                    ui.add_space(10.0);
                    ui.label(RichText::new("DLSS / Title upscaling").color(TEXT_MUTED).size(12.0));
                    if pill_selector(
                        ui,
                        &mut self.settings.upscaler,
                        &[("Quality", "quality"), ("Balanced", "balanced"), ("Perf", "performance")],
                    ) {
                        changed = true;
                    }
                    ui.add_space(4.0);
                    if pill_selector(
                        ui,
                        &mut self.settings.upscaler,
                        &[("Ultra Perf", "ultra-performance"), ("DLAA", "dlaa"), ("Native/Off", "off")],
                    ) {
                        changed = true;
                    }
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Dynamic resolution (LARP_DYNRES)").color(TEXT_PRIMARY).size(13.0));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if mint_toggle(ui, &mut self.settings.dynres).changed() {
                                changed = true;
                            }
                        });
                    });
                }
                SettingsCat::RayTracing => {
                    ui.label(RichText::new("Ray tracing").color(TEXT_PRIMARY).strong().size(15.0));
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Hardware DXR Ray Tracing").color(TEXT_PRIMARY).size(13.0));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if mint_toggle(ui, &mut self.settings.ray_tracing).changed() {
                                changed = true;
                            }
                        });
                    });
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new("When disabled, DarlingLucia uses its clean-room ambient compute fallback.")
                            .color(TEXT_MUTED)
                            .size(12.0),
                    );
                }
                SettingsCat::Controls => {
                    ui.label(RichText::new("Input & Controls").color(TEXT_PRIMARY).strong().size(15.0));
                    ui.add_space(10.0);
                    ui.label(RichText::new("Input mode").color(TEXT_MUTED).size(12.0));
                    if pill_selector(
                        ui,
                        &mut self.settings.controls,
                        &[("Auto", "auto"), ("Mouse & KB", "mnk"), ("Gamepad", "pad")],
                    ) {
                        changed = true;
                    }
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Skip startup intro movies").color(TEXT_PRIMARY).size(13.0));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if mint_toggle(ui, &mut self.settings.skip_intro).changed() {
                                changed = true;
                            }
                        });
                    });
                }
            });

            card_frame().show(&mut cols[1], |ui| match self.settings_cat {
                SettingsCat::Picture | SettingsCat::RayTracing => {
                    ui.label(RichText::new("Console & Budget").color(TEXT_PRIMARY).strong().size(15.0));
                    ui.add_space(10.0);
                    ui.label(RichText::new("Console profile").color(TEXT_MUTED).size(12.0));
                    if pill_selector(
                        ui,
                        &mut self.settings.console,
                        &[("Series S (8 GB safe)", "series-s"), ("Series X", "series-x")],
                    ) {
                        changed = true;
                    }
                    ui.add_space(12.0);
                    ui.label(RichText::new("Frame rate cap").color(TEXT_MUTED).size(12.0));
                    let mut fps_str = self.settings.fps.to_string();
                    if pill_selector(
                        ui,
                        &mut fps_str,
                        &[("Off", "0"), ("30", "30"), ("40", "40"), ("60", "60"), ("120", "120")],
                    ) {
                        self.settings.fps = fps_str.parse().unwrap_or(60);
                        changed = true;
                    }
                    ui.add_space(12.0);
                    ui.label(RichText::new("Stream budget (MB, 0 = Auto by VRAM)").color(TEXT_MUTED).size(12.0));
                    let mut budget_str = self.settings.stream_budget_mb.to_string();
                    if ui.text_edit_singleline(&mut budget_str).changed() {
                        self.settings.stream_budget_mb = budget_str.trim().parse().unwrap_or(0);
                        changed = true;
                    }
                }
                SettingsCat::Upscaling => {
                    ui.label(RichText::new("Frame Generation").color(TEXT_PRIMARY).strong().size(15.0));
                    ui.add_space(10.0);
                    ui.label(RichText::new("Multiplier").color(TEXT_MUTED).size(12.0));
                    if pill_selector(
                        ui,
                        &mut self.settings.framegen,
                        &[("Off", "off"), ("2x", "2x"), ("3x", "3x"), ("4x", "4x")],
                    ) {
                        changed = true;
                    }
                    ui.add_space(12.0);
                    ui.label(RichText::new("Backend").color(TEXT_MUTED).size(12.0));
                    if pill_selector(
                        ui,
                        &mut self.settings.fg_type,
                        &[("Auto", "auto"), ("DLSS FG", "dlss"), ("FSR 3 FG", "fsr")],
                    ) {
                        changed = true;
                    }
                }
                SettingsCat::Controls => {
                    ui.label(RichText::new("In-Game Mod Menu").color(TEXT_PRIMARY).strong().size(15.0));
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Enable built-in overlay (F4 / Insert)").color(TEXT_PRIMARY).size(13.0));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if mint_toggle(ui, &mut self.settings.mod_menu).changed() {
                                changed = true;
                            }
                        });
                    });
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new("Press F4 or Insert in-game to open the DarlingLucia Mod Menu, / to search, and F8 to hide.")
                            .color(TEXT_MUTED)
                            .size(12.0),
                    );
                }
            });

            // Right-hand info & NVIDIA profile card (matching Image 2).
            cols[2].vertical(|ui| {
                card_frame().show(ui, |ui| {
                    ui.label(RichText::new("What the launcher adds").color(TEXT_PRIMARY).strong().size(14.5));
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(format!(
                            "Profile: {} · {} · DLSS: {} · FG: {} · FPS cap: {}",
                            self.settings.console,
                            self.settings.resolution,
                            self.settings.upscaler,
                            self.settings.framegen,
                            if self.settings.fps == 0 {
                                "Unlocked".to_owned()
                            } else {
                                format!("{} fps", self.settings.fps)
                            }
                        ))
                        .color(TEXT_MUTED)
                        .size(12.0),
                    );
                });
                ui.add_space(10.0);
                card_frame().show(ui, |ui| {
                    ui.label(RichText::new("Recommended NVIDIA profile").color(TEXT_PRIMARY).strong().size(14.5));
                    ui.add_space(4.0);
                    let mb = if self.gpu.mib > 0 && self.gpu.mib <= 8704 { 1024 } else { 2048 };
                    ui.label(
                        RichText::new(format!(
                            "Raises NVIDIA's shader heap from 512 MiB to {mb} MiB to prevent 0x887A0005 Device Lost crashes."
                        ))
                        .color(TEXT_MUTED)
                        .size(12.0),
                    );
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if mint_button(ui, &format!("Apply {mb} MB"), !busy).clicked() {
                            self.trigger(Action::NvProfileApply(mb));
                        }
                        if ghost_button(ui, "Remove", !busy).clicked() {
                            self.trigger(Action::NvProfileRemove);
                        }
                    });
                });
            });
        });

        if changed {
            self.settings.preset = Preset::Custom;
            self.save_settings();
        }
    }

    fn draw_warmup(&mut self, ui: &mut Ui) {
        let busy = self.session.running().is_some();
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("Warm-up").color(TEXT_PRIMARY).strong().size(24.0));
                ui.label(
                    RichText::new("Pre-compiles known shaders into your cache folder so gameplay starts smooth.")
                        .color(TEXT_MUTED)
                        .size(13.0),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if mint_button(ui, "⚡ Warm up now", !busy).clicked() {
                    self.trigger(Action::Preload);
                }
            });
        });

        ui.add_space(16.0);
        ui.columns(3, |cols| {
            card_frame().show(&mut cols[0], |ui| {
                ui.label(RichText::new("✓ Shaders ready").color(TEXT_MUTED).size(12.5));
                ui.add_space(6.0);
                ui.label(
                    RichText::new(if self.cache.ready { "1" } else { "0" })
                        .color(ACCENT_MINT)
                        .strong()
                        .size(22.0),
                );
            });
            card_frame().show(&mut cols[1], |ui| {
                ui.label(RichText::new("△ Warm-up needed").color(TEXT_MUTED).size(12.5));
                ui.add_space(6.0);
                ui.label(
                    RichText::new(if self.cache.ready { "0" } else { "1" })
                        .color(ACCENT_AMBER)
                        .strong()
                        .size(22.0),
                );
            });
            card_frame().show(&mut cols[2], |ui| {
                ui.label(RichText::new("Cache footprint").color(TEXT_MUTED).size(12.5));
                ui.add_space(6.0);
                ui.label(
                    RichText::new(format!("{} MB ({} files)", self.cache.total_mb, self.cache.blob_files))
                        .color(TEXT_PRIMARY)
                        .strong()
                        .size(20.0),
                );
            });
        });

        ui.add_space(16.0);
        card_frame().show(ui, |ui| {
            ui.label(RichText::new("Configured Title").color(TEXT_MUTED).strong().size(12.0));
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new(self.title_display_name()).color(TEXT_PRIMARY).strong().size(16.0));
                    let dot_color = if self.cache.ready { ACCENT_MINT } else { ACCENT_AMBER };
                    let text = if self.cache.ready {
                        format!("Shaders ready · {} cached files · {} MB", self.cache.blob_files, self.cache.total_mb)
                    } else {
                        "Not warmed yet · Click Warm up to build pipeline cache".to_owned()
                    };
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("■").color(dot_color).size(11.0));
                        ui.label(RichText::new(text).color(TEXT_MUTED).size(12.5));
                    });
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ghost_button(ui, "⚡ Warm up again", !busy).clicked() {
                        self.trigger(Action::Preload);
                    }
                });
            });
        });
    }

    fn draw_mods(&mut self, ui: &mut Ui) {
        ui.label(RichText::new("Mods").color(TEXT_PRIMARY).strong().size(24.0));
        ui.add_space(6.0);
        ui.label(
            RichText::new("△ Mods run with full rights on your PC: only use .dll / .asi mods from authors you trust.")
                .color(ACCENT_AMBER)
                .size(12.5),
        );
        ui.add_space(14.0);

        // Built-in In-Game Mod Menu card.
        card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new("Built-in mod").color(TEXT_MUTED).size(11.5));
                    ui.label(
                        RichText::new("DarlingLucia In-Game Mod Menu (F4 / Insert)")
                            .color(TEXT_PRIMARY)
                            .strong()
                            .size(15.0),
                    );
                    ui.label(
                        RichText::new("Native D3D12 overlay: live performance/camera controls, skip movies, favorites, search (/), and custom data mods.")
                            .color(TEXT_MUTED)
                            .size(12.0),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if mint_toggle(ui, &mut self.settings.mod_menu).changed() {
                        self.save_settings();
                    }
                });
            });
        });

        ui.add_space(14.0);
        card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                if mint_button(ui, "+ Add a mod...", true).clicked()
                    && let Some(file) = rfd::FileDialog::new()
                        .set_title("Select .dll or .asi mod")
                        .add_filter("Native Mods", &["dll", "asi"])
                        .pick_file()
                {
                    match backend::install_mod_file(&self.root, &file) {
                        Ok(_) => {
                            self.mods = backend::scan_mods(&self.root);
                            self.status_msg = "Installed mod into mods\\.".to_owned();
                        }
                        Err(err) => self.status_msg = format!("{err:#}"),
                    }
                }
                ui.add_space(6.0);
                if ghost_button(ui, "Open mods folder", true).clicked() {
                    backend::open_in_explorer(&backend::mods_dir(&self.root));
                }
            });

            ui.add_space(14.0);
            if self.mods.is_empty() {
                ui.vertical_centered(|ui| {
                    ui.add_space(18.0);
                    ui.label(RichText::new("No external mods yet").color(TEXT_PRIMARY).strong().size(16.0));
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("Drop a .dll or .asi file anywhere on this window to add it to mods\\.")
                            .color(TEXT_MUTED)
                            .size(12.5),
                    );
                    ui.add_space(18.0);
                });
            } else {
                let mut toggled_idx = None;
                for (i, m) in self.mods.iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&m.name).color(TEXT_PRIMARY).strong().size(13.5));
                        ui.label(RichText::new(format!("({} KB)", m.size_kb)).color(TEXT_MUTED).size(12.0));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let mut en = m.enabled;
                            if mint_toggle(ui, &mut en).changed() {
                                toggled_idx = Some(i);
                            }
                        });
                    });
                    ui.separator();
                }
                if let Some(i) = toggled_idx {
                    if let Err(err) = backend::toggle_mod(&self.mods[i]) {
                        self.status_msg = format!("{err:#}");
                    } else {
                        self.mods = backend::scan_mods(&self.root);
                    }
                }
            }
        });
    }

    fn draw_past_runs(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("Past runs").color(TEXT_PRIMARY).strong().size(24.0));
                ui.label(
                    RichText::new("Parsed from your play logs. Green = Average FPS · Amber = 1% Low.")
                        .color(TEXT_MUTED)
                        .size(12.5),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ghost_button(ui, "Export CSV", !self.runs.is_empty()).clicked() {
                    let mut csv = String::from("Log,Console,Settings,AvgFPS,Low1Pct,Spikes100ms,Windows,MaxVRAM_MB\n");
                    for r in &self.runs {
                        csv.push_str(&format!(
                            "{},{},{},{:.1},{:.1},{},{},{}\n",
                            r.label, r.console, r.settings_tag, r.avg_fps, r.low_1pct, r.spikes_100ms, r.windows, r.vram_max_mb
                        ));
                    }
                    let out = self.root.join("logs").join("past-runs.csv");
                    if fs::write(&out, csv).is_ok() {
                        self.status_msg = format!("Exported {}", out.display());
                    }
                }
            });
        });

        ui.add_space(14.0);
        card_frame().show(ui, |ui| {
            fps_history_chart(ui, &self.runs);
            ui.add_space(14.0);
            egui::Grid::new("runs_table")
                .striped(true)
                .spacing([18.0, 8.0])
                .show(ui, |ui| {
                    for h in ["Session Log", "Console", "Settings", "Avg FPS", "1% Low", ">100ms", "Max VRAM", "Result"] {
                        ui.label(RichText::new(h).color(TEXT_MUTED).strong().size(12.0));
                    }
                    ui.end_row();
                    for r in &mut self.runs {
                        ui.label(RichText::new(&r.label).color(TEXT_PRIMARY).size(12.5));
                        ui.label(RichText::new(&r.console).color(TEXT_MUTED).size(12.5));
                        ui.label(RichText::new(&r.settings_tag).color(TEXT_MUTED).size(12.5));
                        ui.label(RichText::new(format!("{:.1}", r.avg_fps)).color(ACCENT_MINT).strong().size(12.5));
                        ui.label(RichText::new(format!("{:.1}", r.low_1pct)).color(ACCENT_AMBER).size(12.5));
                        ui.label(RichText::new(r.spikes_100ms.to_string()).color(TEXT_PRIMARY).size(12.5));
                        ui.label(RichText::new(format!("{} MB", r.vram_max_mb)).color(TEXT_MUTED).size(12.5));
                        ui.label(
                            RichText::new(if r.complete { "Complete" } else { "Short" })
                                .color(if r.complete { ACCENT_MINT } else { TEXT_MUTED })
                                .size(12.0),
                        );
                        ui.end_row();
                    }
                });
        });
    }

    fn draw_settings(&mut self, ui: &mut Ui) {
        let busy = self.session.running().is_some();
        ui.label(RichText::new("Launcher & Setup").color(TEXT_PRIMARY).strong().size(24.0));
        ui.add_space(14.0);

        card_frame().show(ui, |ui| {
            ui.label(RichText::new("Paths").color(TEXT_PRIMARY).strong().size(15.0));
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Title folder:").color(TEXT_MUTED).size(13.0));
                let mut g = self.settings.game_dir.to_string_lossy().into_owned();
                if ui.add(egui::TextEdit::singleline(&mut g).desired_width(520.0)).changed() {
                    self.settings.game_dir = PathBuf::from(g);
                    self.save_settings();
                }
                if ghost_button(ui, "Browse...", true).clicked() {
                    self.pick_title();
                }
            });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Runtime EXE:").color(TEXT_MUTED).size(13.0));
                let mut r = backend::resolve_runtime(&self.root, &self.settings)
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|| self.settings.runtime_exe.to_string_lossy().into_owned());
                if ui.add(egui::TextEdit::singleline(&mut r).desired_width(520.0)).changed() {
                    self.settings.runtime_exe = PathBuf::from(r);
                    self.save_settings();
                }
                if ghost_button(ui, "Browse...", true).clicked() {
                    self.pick_runtime();
                }
            });
        });

        ui.add_space(14.0);
        card_frame().show(ui, |ui| {
            ui.label(RichText::new("Companion SDKs & Logs").color(TEXT_PRIMARY).strong().size(15.0));
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if mint_button(ui, "Setup D3D12 (Agility SDK)", !busy).clicked() {
                    self.trigger(Action::GetD3d12);
                }
                if ghost_button(ui, "Setup DLSS", !busy).clicked() {
                    self.trigger(Action::GetDlss);
                }
                if ghost_button(ui, "Setup FSR", !busy).clicked() {
                    self.trigger(Action::GetFsr);
                }
                if ghost_button(ui, "Zip Logs", !busy).clicked() {
                    self.trigger(Action::ZipLogs);
                }
                if ghost_button(ui, "Open Logs Folder", true).clicked() {
                    backend::open_in_explorer(&self.root.join("logs"));
                }
            });
        });
    }
}
