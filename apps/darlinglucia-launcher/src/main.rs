#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod config;

#[cfg(windows)]
mod backend;
#[cfg(windows)]
mod gui;
#[cfg(windows)]
mod theme;

#[cfg(windows)]
fn main() {
    if let Err(error) = gui::run() {
        gui::show_startup_error(&format!("{error:#}"));
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("DarlingLucia Launcher requires Windows.");
}
