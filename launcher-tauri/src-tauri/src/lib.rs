mod cache_move;
mod config;
mod explain;
mod settings_store;
mod f10sync;
#[cfg(windows)]
mod folder_trust;
mod hardware;
mod metrics;
mod mod_sets;
mod page_file;
mod portwatch;
mod preflight;
mod preset_file;
mod runner;
mod sampler;
mod saves;
mod telemetry;
mod uac;
mod updater;
mod virage;

#[tauri::command]
fn minimize_to_tray(window: tauri::WebviewWindow) -> Result<(), String> {
    let _ = window.minimize();
    runner::trim_working_set();
    Ok(())
}

#[tauri::command]
fn quit_launcher(app: tauri::AppHandle) {
    app.exit(0);
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let mut context = tauri::generate_context!();
    if let Some(dir) = config::enter_portable() {
        context.config_mut().app.app_directories_override = Some(tauri::utils::config::AppDirectoriesOverride::Root(dir));
    }
    if std::env::var_os("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS").is_none() {
        std::env::set_var(
            "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS",
            "--disable-extensions --disable-background-networking --disable-sync --renderer-process-limit=1 --js-flags=--max-old-space-size=32",
        );
    }

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(runner::RunnerState::default())
        .manage(virage::VirageState::default())
        .setup(|app| {
            use tauri::Manager;
            let backdrops = config::backdrop_dir();
            let _ = std::fs::create_dir_all(&backdrops);
            app.asset_protocol_scope()
                .allow_directory(&backdrops, false)
                .map_err(|e| e.to_string())?;
            portwatch::spawn_global_hotkey(app.handle().clone());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            minimize_to_tray,
            quit_launcher,
            runner::trim_working_set,
            hardware::scan_hardware,
            config::load_settings,
            config::save_settings,
            config::get_app_paths,
            config::import_backdrop,
            config::get_system_larp_env,
            f10sync::load_f10_menu,
            f10sync::save_f10_menu,
            f10sync::get_f10_schema,
            f10sync::load_f10_all,
            f10sync::save_f10_all,
            telemetry::get_storage_stats,
            telemetry::clear_old_logs,
            telemetry::list_telemetry_runs,
            telemetry::parse_run_telemetry,
            telemetry::read_raw_log,
            telemetry::export_support_zip,
            uac::apply_nv_shader_heap,
            page_file::repair_page_file,
            preflight::run_preflight,
            preflight::read_cache_sizes,
            preflight::toggle_mod,
            mod_sets::list_mod_sets,
            mod_sets::save_mod_set,
            mod_sets::apply_mod_set,
            mod_sets::delete_mod_set,
            preflight::clean_pipeline_cache,
            cache_move::move_shader_cache,
            preflight::uninstall_sdk,
            preflight::install_xess_sdk,
            preflight::import_latewarp_dll,
            preflight::open_folder,
            preflight::open_external_url,
            preset_file::export_preset,
            preset_file::import_preset,
            saves::list_save_backups,
            saves::create_save_backup,
            saves::restore_save_backup,
            saves::import_saves,
            runner::launch_game,
            runner::stop_game,
            runner::run_runtime_tool,
            updater::list_installed_builds,
            updater::fetch_github_releases,
            updater::download_release,
            updater::cancel_download,
            updater::check_shaders_warm,
            updater::sha256_runtime,
            updater::delete_cached_build,
            updater::verify_or_cache_sha256,
            updater::self_update_launcher,
            portwatch::get_portwatch_status,
            portwatch::set_windows_resolution,
            portwatch::download_presentmon,
            portwatch::start_presentmon_capture,
            portwatch::stop_presentmon_capture,
            portwatch::validate_frametime_log,
            virage::get_virage_status,
            virage::install_virage_bundle,
            virage::check_virage_idle,
            virage::run_virage_benchmark,
            virage::stop_virage_benchmark,
            virage::list_virage_results,
            virage::verify_virage_result,
            virage::open_virage_report,
            virage::export_virage_zip,
            virage::delete_virage_result,
        ])
        .run(context)
        .expect("error while running DarlingLucia Launcher");
}
