//! Sets of add-ons: which of the installed ones are on, kept under a name to
//! go back to with one click.
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

type Sets = BTreeMap<String, BTreeSet<String>>;

const OFF: &str = ".disabled";
const MOST_SETS: usize = 50;
const LONGEST_NAME: usize = 40;

/// One change of the sets or of the add-ons at a time.
static ONE: Mutex<()> = Mutex::new(());

fn mods_dir() -> PathBuf {
    crate::config::current_data_dir().join("Mods")
}

fn sets_file() -> PathBuf {
    crate::config::current_data_dir().join("mod-sets.json")
}

/// The sets kept; an unreadable file is an error, so that it is never
/// written over.
fn read(file: &Path) -> Result<Sets, String> {
    match std::fs::read(file) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| format!("{} is damaged: {e}", file.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Sets::new()),
        Err(e) => Err(format!("Could not read {}: {e}", file.display())),
    }
}

fn write(file: &Path, sets: &Sets) -> Result<(), String> {
    let text = serde_json::to_string_pretty(sets).map_err(|e| e.to_string())?;
    crate::settings_store::atomic(file, text.as_bytes())
}

/// The add-ons in `dir`: the name each has when it is on, and whether it is.
/// One that is there both ways counts as on.
fn installed(dir: &Path) -> Result<BTreeMap<String, bool>, String> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(e) => return Err(format!("Could not read {}: {e}", dir.display())),
    };
    let mut found = BTreeMap::new();
    for entry in entries.flatten().filter(|e| e.path().is_file()) {
        let Ok(name) = entry.file_name().into_string() else { continue };
        let (on_name, on) = match name.strip_suffix(OFF) {
            Some(plain) => (plain.to_owned(), false),
            None => (name, true),
        };
        let lower = on_name.to_ascii_lowercase();
        if lower.ends_with(".dll") || lower.ends_with(".asi") {
            *found.entry(on_name).or_insert(false) |= on;
        }
    }
    Ok(found)
}

/// Turns the add-on called `name` when on, in `dir`, on or off. Never writes
/// over another file.
pub(crate) fn switch(dir: &Path, name: &str, on: bool) -> Result<(), String> {
    let (plain, off) = (dir.join(name), dir.join(format!("{name}{OFF}")));
    let (from, to) = if on { (off, plain) } else { (plain, off) };
    if to.exists() {
        return Err(format!("{name} is in the folder twice, on and off. Remove one of the two."));
    }
    std::fs::rename(&from, &to).map_err(|e| format!("Could not change {name}: {e}"))
}

/// Turns on what `set` names and everything else off. What it names and is
/// not installed any more is returned.
fn apply(dir: &Path, set: &BTreeSet<String>) -> Result<Vec<String>, String> {
    let installed = installed(dir)?;
    let mut failed = Vec::new();
    for (name, &on) in &installed {
        if on != set.contains(name) {
            failed.extend(switch(dir, name, !on).err());
        }
    }
    if !failed.is_empty() {
        return Err(failed.join(" "));
    }
    Ok(set.iter().filter(|name| !installed.contains_key(*name)).cloned().collect())
}

fn checked(name: &str) -> Result<&str, String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > LONGEST_NAME || name.chars().any(char::is_control) {
        return Err(format!("Give the set a name of 1 to {LONGEST_NAME} characters."));
    }
    Ok(name)
}

#[tauri::command]
pub fn list_mod_sets() -> Result<Vec<String>, String> {
    Ok(read(&sets_file())?.into_keys().collect())
}

/// Keeps which add-ons are on now under `name`, in place of a set of that name.
#[tauri::command]
pub fn save_mod_set(name: String) -> Result<(), String> {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let name = checked(&name)?;
    let mut sets = read(&sets_file())?;
    if sets.len() >= MOST_SETS && !sets.contains_key(name) {
        return Err(format!("There are {MOST_SETS} sets already. Delete one first."));
    }
    let on = installed(&mods_dir())?.into_iter().filter(|&(_, on)| on).map(|(name, _)| name).collect();
    sets.insert(name.to_owned(), on);
    write(&sets_file(), &sets)
}

/// The names of the set's add-ons that are not installed any more.
#[tauri::command]
pub fn apply_mod_set(name: String) -> Result<Vec<String>, String> {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let sets = read(&sets_file())?;
    apply(&mods_dir(), sets.get(&name).ok_or("This set is not there any more.")?)
}

#[tauri::command]
pub fn delete_mod_set(name: String) -> Result<(), String> {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let mut sets = read(&sets_file())?;
    if sets.remove(&name).is_some() {
        write(&sets_file(), &sets)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_set_turns_its_add_ons_on_and_the_others_off_and_writes_over_nothing() {
        let dir = std::env::temp_dir().join(format!("dl-mod-sets-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for file in ["a.dll", "b.asi.disabled", "c.dll", "notes.txt"] {
            std::fs::write(dir.join(file), file).unwrap();
        }
        let set = BTreeSet::from(["b.asi".to_owned(), "c.dll".to_owned(), "gone.dll".to_owned()]);
        assert_eq!(apply(&dir, &set).unwrap(), ["gone.dll"]);
        let on: Vec<_> = installed(&dir).unwrap().into_iter().filter(|e| e.1).map(|e| e.0).collect();
        assert_eq!(on, ["b.asi", "c.dll"]);
        assert!(dir.join("notes.txt").exists());
        std::fs::write(dir.join("a.dll"), "new").unwrap();
        assert!(switch(&dir, "a.dll", false).is_err());
        assert_eq!(std::fs::read(dir.join("a.dll.disabled")).unwrap(), b"a.dll");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_damaged_file_of_sets_is_an_error_and_names_are_checked() {
        let file = std::env::temp_dir().join(format!("dl-mod-sets-{}.json", std::process::id()));
        std::fs::write(&file, "{").unwrap();
        assert!(read(&file).is_err());
        std::fs::remove_file(&file).unwrap();
        assert!(read(&file).unwrap().is_empty());
        assert_eq!(checked(" Night "), Ok("Night"));
        assert!(checked("  ").is_err() && checked(&"x".repeat(41)).is_err());
    }
}
