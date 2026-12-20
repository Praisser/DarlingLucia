#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

/// Keep DLL loads by name restricted to System32 (process-local; does not affect
/// child processes such as `DarlingLucia.exe` / `victory.exe` and their mods).
#[cfg(windows)]
fn restrict_dll_search() {
    const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x0000_0800;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetDefaultDllDirectories(directory_flags: u32) -> i32;
    }
    unsafe {
        let _ = SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);
    }
}

fn main() {
    #[cfg(windows)]
    restrict_dll_search();
    darlinglucia_launcher_lib::run();
}
