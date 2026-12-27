//! Moves the shader cache to another folder, on another drive say. The old
//! folder goes only once every file of it lies in the new one and the setting
//! names that; whatever fails before leaves everything as it was.
use crate::config::{self, LauncherSettings};
use crate::runner::RunnerState;
use serde_json::json;
use std::fs;
use std::io::{Error, Result as IoResult};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, State};

static MOVING: AtomicBool = AtomicBool::new(false);
/// What must stay free on the new drive besides the files.
const SPARE: u64 = 2 << 30;
/// The folder made in one that holds other things.
const OWN_FOLDER: &str = "DarlingLucia Cache";

/// `Err` while the cache is being moved: nothing may start that uses it.
pub(crate) fn check_idle() -> Result<(), String> {
    if MOVING.load(Ordering::Acquire) {
        return Err("The shader cache is being moved. Wait until that is done.".into());
    }
    Ok(())
}

struct Moving;

impl Drop for Moving {
    fn drop(&mut self) {
        MOVING.store(false, Ordering::Release);
    }
}

/// The files below `root`, with their sizes. A link is refused: what it
/// leads to lies elsewhere already and is not ours to move.
fn files(root: &Path) -> IoResult<Vec<(PathBuf, u64)>> {
    fn walk(root: &Path, below: &Path, out: &mut Vec<(PathBuf, u64)>) -> IoResult<()> {
        for entry in fs::read_dir(root.join(below))? {
            let entry = entry?;
            let path = below.join(entry.file_name());
            let kind = entry.file_type()?;
            if kind.is_dir() {
                walk(root, &path, out)?;
            } else if kind.is_file() {
                out.push((path, entry.metadata()?.len()));
            } else {
                return Err(Error::other(format!("{} is a link to another place", root.join(path).display())));
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    if fs::symlink_metadata(root)?.file_type().is_symlink() {
        return Err(Error::other(format!("{} is a link to another place", root.display())));
    }
    walk(root, Path::new(""), &mut out)?;
    Ok(out)
}

fn is_empty(dir: &Path) -> IoResult<bool> {
    Ok(fs::read_dir(dir)?.next().is_none())
}

/// Where the files go: into `picked` if it is empty, else into a folder of
/// ours in it.
fn target(picked: &Path) -> Result<PathBuf, String> {
    if is_empty(picked).map_err(|e| format!("Could not read {}: {e}", picked.display()))? {
        return Ok(picked.to_path_buf());
    }
    let own = picked.join(OWN_FOLDER);
    match is_empty(&own) {
        Ok(false) => Err(format!("{} is not empty. Pick another folder.", own.display())),
        Ok(true) => Ok(own),
        Err(_) if !own.exists() => Ok(own),
        Err(e) => Err(format!("Could not read {}: {e}", own.display())),
    }
}

/// The real place of `path`, or of the nearest folder above it that exists.
fn real(path: &Path) -> Option<PathBuf> {
    path.ancestors().find_map(|p| fs::canonicalize(p).ok())
}

/// The old folder is removed whole, so nothing else may live in it, and the
/// new one may not lie in it.
fn check_apart(from: &Path, to: &Path, others: &[PathBuf]) -> Result<(), String> {
    let from = fs::canonicalize(from).map_err(|e| e.to_string())?;
    if from.parent().is_none() {
        return Err("The cache folder is a whole drive and cannot be moved.".into());
    }
    if real(to).is_none_or(|to| to.starts_with(&from)) {
        return Err("Pick a folder outside the present cache folder.".into());
    }
    match others.iter().find(|p| fs::canonicalize(p).is_ok_and(|p| p.starts_with(&from))) {
        Some(p) => Err(format!("The cache folder also holds {}. It cannot be moved as a whole.", p.display())),
        None => Ok(()),
    }
}

/// Copies `files` and looks at each copy's size. On a failure what was
/// copied is removed again; `to` was empty or not there.
fn copy(from: &Path, to: &Path, files: &[(PathBuf, u64)]) -> IoResult<()> {
    let made = !to.exists();
    let done = (|| {
        fs::create_dir_all(to)?;
        for (path, len) in files {
            let target = to.join(path);
            if let Some(dir) = target.parent() {
                fs::create_dir_all(dir)?;
            }
            fs::copy(from.join(path), &target)?;
            if fs::metadata(&target)?.len() != *len {
                return Err(Error::other(format!("{} was not copied whole", path.display())));
            }
            // On the disk before the old one goes. A file marked read-only
            // cannot be opened for this and is left to the system.
            if let Ok(file) = fs::OpenOptions::new().write(true).open(&target) {
                file.sync_all()?;
            }
        }
        Ok(())
    })();
    if done.is_err() {
        let _ = fs::remove_dir_all(to);
        if !made {
            let _ = fs::create_dir(to);
        }
    }
    done
}

fn others(settings: &LauncherSettings) -> Vec<PathBuf> {
    let data = config::effective_data_dir(settings);
    let mut all = vec![
        config::data_root(),
        config::effective_saves_dir(settings),
        config::effective_logs_dir(settings),
        data.join("Mods"),
        data.join("Backups"),
        data,
    ];
    all.extend(
        [&settings.runtime_exe, &settings.game_dir].into_iter().filter(|p| !p.trim().is_empty()).map(PathBuf::from),
    );
    all.extend(std::env::current_exe());
    all
}

/// The new folder, and the old one if some of it could not be removed.
fn relocate(picked: &Path) -> Result<(LauncherSettings, PathBuf, Option<PathBuf>), String> {
    let settings = config::load_settings()?;
    let from = config::effective_cache_dir(&settings);
    let to = target(picked)?;
    let have = from.is_dir();
    if have {
        check_apart(&from, &to, &others(&settings))?;
        let files = files(&from).map_err(|e| format!("The cache cannot be moved: {e}."))?;
        let bytes: u64 = files.iter().map(|f| f.1).sum();
        if crate::hardware::free_bytes(picked).is_some_and(|free| free < bytes.saturating_add(SPARE)) {
            return Err(format!("Not enough room there: the cache needs {} GB and some to spare.", (bytes >> 30) + 1));
        }
        copy(&from, &to, &files).map_err(|e| format!("The cache stays where it was: {e}."))?;
    } else {
        fs::create_dir_all(&to).map_err(|e| e.to_string())?;
    }
    let saved = crate::settings_store::edit(|latest| {
        if config::effective_cache_dir(latest) != from {
            return Err("The cache folder was changed meanwhile.".into());
        }
        latest.cache_dir = to.to_string_lossy().into_owned();
        Ok(())
    });
    let saved = match saved {
        Ok(saved) => saved,
        // Unless the new folder is in use after all, the copy goes.
        Err(e) => {
            if have && config::load_settings().is_ok_and(|s| config::effective_cache_dir(&s) == from) {
                let _ = fs::remove_dir_all(&to);
            }
            return Err(e);
        }
    };
    let left = (have && fs::remove_dir_all(&from).is_err() && from.exists()).then_some(from);
    Ok((saved, to, left))
}

/// What to tell the player.
#[tauri::command]
pub async fn move_shader_cache(app: AppHandle, state: State<'_, RunnerState>, path: String) -> Result<String, String> {
    let active = Arc::clone(&state.active_pid);
    tauri::async_runtime::spawn_blocking(move || {
        let _moving = {
            // A session starts with this lock held, and looks at `MOVING`.
            let active = active.lock().map_err(|e| e.to_string())?;
            if active.is_some() || crate::saves::game_running() {
                return Err("Close the game first.".to_string());
            }
            if MOVING.swap(true, Ordering::AcqRel) {
                return Err("The shader cache is being moved already.".into());
            }
            Moving
        };
        let (saved, to, left) = relocate(Path::new(&path))?;
        crate::preflight::invalidate_cache_sizes();
        let _ = app.emit("settings-synced", json!({ "settings": saved }));
        Ok(match left {
            None => format!("The shader cache is now in {}.", to.display()),
            Some(old) => format!(
                "The shader cache is now in {}. Some old files could not be removed; you can delete {} yourself.",
                to.display(),
                old.display()
            ),
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dl-cache-move-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_folder_with_other_things_gets_one_of_ours() {
        let dir = folder("target");
        assert_eq!(target(&dir).unwrap(), dir);
        fs::write(dir.join("other"), "x").unwrap();
        assert_eq!(target(&dir).unwrap(), dir.join(OWN_FOLDER));
        fs::create_dir(dir.join(OWN_FOLDER)).unwrap();
        fs::write(dir.join(OWN_FOLDER).join("file"), "x").unwrap();
        assert!(target(&dir).is_err());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn the_copy_is_whole_or_gone_and_nothing_else_moves_along() {
        let dir = folder("copy");
        let (from, to) = (dir.join("from"), dir.join("to"));
        fs::create_dir_all(from.join("a")).unwrap();
        fs::write(from.join("a").join("b"), "four").unwrap();
        let mut all = files(&from).unwrap();
        assert_eq!(all, [(Path::new("a").join("b"), 4)]);
        copy(&from, &to, &all).unwrap();
        assert_eq!(fs::read(to.join("a").join("b")).unwrap(), b"four");
        fs::remove_dir_all(&to).unwrap();
        all[0].1 = 5;
        assert!(copy(&from, &to, &all).is_err());
        assert!(!to.exists() && from.join("a").join("b").exists());

        assert!(check_apart(&from, &to, &[]).is_ok());
        assert!(check_apart(&from, &from.join("new").join("deep"), &[]).is_err());
        assert!(check_apart(&from, &to, &[from.join("a")]).is_err());
        assert!(check_apart(&from, &to, std::slice::from_ref(&dir)).is_ok(), "the cache may lie in the data folder");
        let _ = fs::remove_dir_all(dir);
    }
}
