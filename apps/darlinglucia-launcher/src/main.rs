#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(windows)]
mod app;
#[cfg(windows)]
mod backend;
mod config;
#[cfg(windows)]
mod theme;

#[cfg(windows)]
fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("DarlingLucia v2")
            .with_inner_size([1240.0, 780.0])
            .with_min_inner_size([1020.0, 660.0]),
        ..Default::default()
    };
    eframe::run_native(
        "DarlingLucia v2",
        options,
        Box::new(|cc| {
            theme::apply_style(&cc.egui_ctx);
            Ok(Box::new(app::LauncherApp::new()))
        }),
    )
}

#[cfg(not(windows))]
fn main() {
    eprintln!("DarlingLucia Launcher requires Windows.");
}
