//! Picture settings as a file to keep or to give to someone. The window makes
//! and checks the contents; it never names a path, only the player does, in
//! the dialogs opened here.
use tauri::AppHandle;
use tauri_plugin_dialog::{DialogExt, FileDialogBuilder};

/// A full file is about 8 KB.
const MOST_BYTES: u64 = 256 << 10;

fn dialog(app: &AppHandle) -> FileDialogBuilder<tauri::Wry> {
    app.dialog().file().add_filter("DarlingLucia preset", &["json"])
}

/// Whether a file was written; not when the player closed the dialog.
#[tauri::command]
pub async fn export_preset(app: AppHandle, text: String) -> Result<bool, String> {
    if text.len() as u64 > MOST_BYTES {
        return Err("The preset is too large.".into());
    }
    let Some(file) = dialog(&app).set_file_name("DarlingLucia preset.json").blocking_save_file() else {
        return Ok(false);
    };
    let path = file.into_path().map_err(|e| e.to_string())?;
    std::fs::write(&path, text).map_err(|e| format!("Could not write {}: {e}", path.display()))?;
    Ok(true)
}

/// The text of the file the player picked.
#[tauri::command]
pub async fn import_preset(app: AppHandle) -> Result<Option<String>, String> {
    let Some(file) = dialog(&app).blocking_pick_file() else { return Ok(None) };
    let path = file.into_path().map_err(|e| e.to_string())?;
    let bytes = std::fs::metadata(&path).map_err(|e| e.to_string())?.len();
    if bytes > MOST_BYTES {
        return Err("This is not a preset: the file is too large.".into());
    }
    std::fs::read_to_string(&path).map(Some).map_err(|e| format!("Could not read {}: {e}", path.display()))
}
