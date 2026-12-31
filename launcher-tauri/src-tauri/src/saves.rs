//! Copies of the title's saves. One is made before a session whenever the
//! saves changed since the newest copy, one whenever the player asks, and one
//! before saves are replaced. Nothing here runs while the game does: it alone
//! writes the saves then.
//!
//! A copy is `Backups\saves\<unix time>-<kind>\<title>\saves\...`, a plain
//! folder the player can also copy by hand. It is written under `.new` and
//! removed under `.old`, so a folder without such an ending is a whole copy.
use crate::config::{self, LauncherSettings};
use serde::Serialize;
use std::io::{Error, ErrorKind, Result as IoResult};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use std::fs;
use tauri::State;

/// Copies the launcher made by itself; the player's own are never removed.
const KEEP_AUTOMATIC: usize = 10;
const STAGED: &str = "saves.restoring";
const REPLACED: &str = "saves.replaced";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    /// The player asked for it.
    Manual,
    /// Before a session.
    Automatic,
    /// Before the saves were replaced.
    Replaced,
}

impl Kind {
    const ALL: [(Kind, &'static str); 3] =
        [(Kind::Manual, "manual"), (Kind::Automatic, "auto"), (Kind::Replaced, "replaced")];

    fn word(self) -> &'static str {
        Self::ALL.iter().find(|(k, _)| *k == self).map_or("", |(_, w)| w)
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveBackup {
    pub id: String,
    pub epoch_s: u64,
    pub kind: Kind,
    pub bytes: u64,
}

/// `<unix time>-<kind>`; nothing else in the folder is ours.
fn parse_id(id: &str) -> Option<(u64, Kind)> {
    let (time, word) = id.split_once('-')?;
    if time.is_empty() || !time.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let kind = Kind::ALL.iter().find(|(_, w)| *w == word)?.0;
    Some((time.parse().ok()?, kind))
}

/// A file below a folder: its path from there, its size and its time.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Entry {
    path: PathBuf,
    len: u64,
    modified: SystemTime,
}

/// Every file below `root`. Links are not followed, and a version the game
/// never finished (`.new`) is not a save.
fn files(root: &Path) -> IoResult<Vec<Entry>> {
    fn walk(root: &Path, below: &Path, out: &mut Vec<Entry>) -> IoResult<()> {
        for entry in fs::read_dir(root.join(below))? {
            let entry = entry?;
            let path = below.join(entry.file_name());
            let kind = entry.file_type()?;
            if kind.is_dir() {
                if path.extension().is_none_or(|e| e != "new") {
                    walk(root, &path, out)?;
                }
            } else if kind.is_file() {
                let meta = entry.metadata()?;
                out.push(Entry { path, len: meta.len(), modified: meta.modified()? });
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(root, Path::new(""), &mut out)?;
    out.sort();
    Ok(out)
}

/// Copies keep their time, but some disks round it to two seconds.
fn same_files(a: &[Entry], b: &[Entry]) -> bool {
    let near = |a: SystemTime, b: SystemTime| {
        a.duration_since(b).unwrap_or_else(|e| e.duration()) <= Duration::from_secs(2)
    };
    a.len() == b.len()
        && a.iter().zip(b).all(|(a, b)| a.path == b.path && a.len == b.len && near(a.modified, b.modified))
}

fn copy_files(from: &Path, to: &Path) -> IoResult<u64> {
    fs::create_dir_all(to)?;
    let mut bytes = 0;
    for file in files(from)? {
        let target = to.join(&file.path);
        if let Some(dir) = target.parent() {
            fs::create_dir_all(dir)?;
        }
        bytes += fs::copy(from.join(&file.path), &target)?;
        // On disk before anything it stands in for is removed. A file marked
        // read-only cannot be opened for this and is left to the system.
        if let Ok(file) = fs::OpenOptions::new().write(true).open(&target) {
            file.sync_all()?;
        }
    }
    Ok(bytes)
}

fn is_title(name: &str) -> bool {
    name.len() == 8 && name.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The titles below `base` that have saves: name and saves folder.
fn titles(base: &Path) -> IoResult<Vec<(String, PathBuf)>> {
    let entries = match fs::read_dir(base) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let saves = entry.path().join("saves");
        if is_title(&name) && saves.is_dir() {
            out.push((name, saves));
        }
    }
    out.sort();
    Ok(out)
}

/// Every title's files, to tell whether two folders hold the same saves.
fn contents(base: &Path) -> IoResult<Vec<(String, Vec<Entry>)>> {
    let mut out = Vec::new();
    for (name, saves) in titles(base)? {
        let files = files(&saves)?;
        if !files.is_empty() {
            out.push((name, files));
        }
    }
    Ok(out)
}

fn same_saves(a: &[(String, Vec<Entry>)], b: &[(String, Vec<Entry>)]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.0.eq_ignore_ascii_case(&b.0) && same_files(&a.1, &b.1))
}

/// Where the title's saves and their copies are.
struct Places {
    saves: PathBuf,
    backups: PathBuf,
}

impl Places {
    fn of(settings: &LauncherSettings) -> Self {
        Self {
            saves: config::effective_saves_dir(settings),
            backups: config::effective_data_dir(settings).join("Backups").join("saves"),
        }
    }

    /// Newest first.
    fn list(&self) -> IoResult<Vec<SaveBackup>> {
        let entries = match fs::read_dir(&self.backups) {
            Ok(entries) => entries,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        let mut out = Vec::new();
        for entry in entries.flatten() {
            let id = entry.file_name().to_string_lossy().into_owned();
            let Some((epoch_s, kind)) = parse_id(&id) else { continue };
            let Ok(titles) = contents(&entry.path()) else { continue };
            let bytes = titles.iter().flat_map(|(_, files)| files).map(|f| f.len).sum();
            out.push(SaveBackup { id, epoch_s, kind, bytes });
        }
        out.sort_by_key(|b| std::cmp::Reverse(b.epoch_s));
        Ok(out)
    }

    /// Puts back what a replacement that never finished had moved away.
    fn recover(&self) -> IoResult<()> {
        let Ok(entries) = fs::read_dir(&self.saves) else { return Ok(()) };
        for entry in entries.flatten() {
            let (live, old) = (entry.path().join("saves"), entry.path().join(REPLACED));
            if is_title(&entry.file_name().to_string_lossy()) && old.is_dir() && !live.exists() {
                fs::rename(old, live)?;
            }
        }
        Ok(())
    }

    /// A copy of the saves as they are; none when there are no saves, or
    /// when `kind` is not the player's and the newest copy is the same.
    fn backup(&self, kind: Kind) -> IoResult<Option<SaveBackup>> {
        self.recover()?;
        let now = contents(&self.saves)?;
        if now.is_empty() {
            return Ok(None);
        }
        if kind != Kind::Manual {
            if let Some(newest) = self.list()?.first() {
                if contents(&self.backups.join(&newest.id)).is_ok_and(|old| same_saves(&now, &old)) {
                    return Ok(None);
                }
            }
        }
        fs::create_dir_all(&self.backups)?;
        let mut epoch_s = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let taken = |time: u64| Kind::ALL.iter().any(|(_, w)| self.backups.join(format!("{time}-{w}")).exists());
        while taken(epoch_s) {
            epoch_s += 1;
        }
        let id = format!("{epoch_s}-{}", kind.word());
        let staged = self.backups.join(format!("{id}.new"));
        let copied = (|| -> IoResult<u64> {
            if staged.exists() {
                fs::remove_dir_all(&staged)?;
            }
            let mut bytes = 0;
            for (title, _) in &now {
                bytes += copy_files(&self.saves.join(title).join("saves"), &staged.join(title).join("saves"))?;
            }
            fs::rename(&staged, self.backups.join(&id))?;
            Ok(bytes)
        })();
        if copied.is_err() {
            let _ = fs::remove_dir_all(&staged);
        }
        Ok(Some(SaveBackup { id, epoch_s, kind, bytes: copied? }))
    }

    /// Removes the oldest copies the launcher made by itself.
    fn prune(&self) {
        let Ok(all) = self.list() else { return };
        for old in all.iter().filter(|b| b.kind != Kind::Manual).skip(KEEP_AUTOMATIC) {
            // Renamed first, so that one only half removed is not listed.
            let _ = fs::rename(self.backups.join(&old.id), self.backups.join(format!("{}.old", old.id)));
        }
        let Ok(entries) = fs::read_dir(&self.backups) else { return };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let unfinished = name.strip_suffix(".old").or_else(|| name.strip_suffix(".new"));
            if unfinished.and_then(parse_id).is_some() {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
    }

    /// Puts `source` (title and saves folder) in place of the saves the same
    /// titles have now, after a copy of those. All of it is copied beside
    /// them first; two renames then change over.
    fn replace(&self, source: &[(String, PathBuf)]) -> IoResult<()> {
        self.backup(Kind::Replaced)?;
        for (title, from) in source {
            let dir = self.saves.join(title);
            let (live, staged, old) = (dir.join("saves"), dir.join(STAGED), dir.join(REPLACED));
            for left in [&staged, &old] {
                if left.exists() {
                    fs::remove_dir_all(left)?;
                }
            }
            if let Err(e) = copy_files(from, &staged) {
                let _ = fs::remove_dir_all(&staged);
                return Err(e);
            }
            let had = live.exists();
            if had {
                fs::rename(&live, &old)?;
            }
            if let Err(e) = fs::rename(&staged, &live) {
                if had {
                    fs::rename(&old, &live)?;
                }
                return Err(e);
            }
            if had {
                let _ = fs::remove_dir_all(&old);
            }
        }
        self.prune();
        Ok(())
    }

    fn restore(&self, id: &str) -> IoResult<()> {
        parse_id(id).ok_or_else(|| Error::new(ErrorKind::InvalidInput, "not a backup"))?;
        let source = titles(&self.backups.join(id))?;
        if source.is_empty() {
            return Err(Error::new(ErrorKind::NotFound, "this backup has no saves in it"));
        }
        self.replace(&source)
    }

    fn import(&self, picked: &Path) -> IoResult<usize> {
        let mut found = find_saves(picked)?;
        found.retain(|(_, saves)| complete_saves(saves) > 0);
        let count = found.iter().map(|(_, saves)| complete_saves(saves)).sum();
        if count == 0 {
            return Err(Error::new(
                ErrorKind::NotFound,
                "no saves found there. Pick the data folder of the other build, or the 'saves' folder in it",
            ));
        }
        self.replace(&found)?;
        Ok(count)
    }
}

/// Saves at or below the folder the player picked: a `saves` folder, a
/// title's folder, a data folder, or the folder that holds that one.
fn find_saves(picked: &Path) -> IoResult<Vec<(String, PathBuf)>> {
    let name = |p: Option<&Path>| p.and_then(Path::file_name).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let (own, parent) = (name(Some(picked)), name(picked.parent()));
    if own.eq_ignore_ascii_case("saves") && is_title(&parent) {
        return Ok(vec![(parent, picked.to_path_buf())]);
    }
    if is_title(&own) && picked.join("saves").is_dir() {
        return Ok(vec![(own, picked.join("saves"))]);
    }
    for base in [picked.to_path_buf(), picked.join("data"), picked.join("data").join("data")] {
        let found = titles(&base)?;
        if !found.is_empty() {
            return Ok(found);
        }
    }
    Ok(Vec::new())
}

/// How many saves below `<title>\saves` the game will read: the newest of the
/// versions of each `<user>\<configuration>\<save>` that is whole and whose
/// folder carries the name inside it (`larp-hle`'s `xgamesave.rs`).
fn complete_saves(saves: &Path) -> usize {
    let below = |dir: &Path| -> Vec<PathBuf> {
        let Ok(entries) = fs::read_dir(dir) else { return Vec::new() };
        entries.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect()
    };
    let user = saves.join(USER);
    below(&user)
        .iter()
        .flat_map(|configuration| below(configuration))
        .filter(|save| below(save).iter().any(|version| is_complete(save, version)))
        .count()
}

/// The only user the runtime has (`larp-hle`'s `XUID`).
const USER: &str = "0009000000000001";

fn is_complete(save: &Path, version: &Path) -> bool {
    let number = version.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_prefix('v'));
    if !number.is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())) {
        return false;
    }
    let Some(names) = fs::read(version.join("manifest")).ok().and_then(|bytes| manifest_names(&bytes)) else {
        return false;
    };
    let hash = names[0].bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3));
    let named = save
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.rsplit_once('~'))
        .is_some_and(|(_, end)| end.eq_ignore_ascii_case(&format!("{hash:016x}")));
    named && (0..names.len() - 2).all(|blob| version.join(blob.to_string()).is_file())
}

/// Length-prefixed strings: the save's name, its title, then its parts.
fn manifest_names(mut rest: &[u8]) -> Option<Vec<String>> {
    let mut out = Vec::new();
    while !rest.is_empty() {
        let (len, tail) = rest.split_first_chunk::<4>()?;
        let len = u32::from_le_bytes(*len) as usize;
        out.push(String::from_utf8(tail.get(..len)?.to_vec()).ok()?);
        rest = &tail[len..];
    }
    (out.len() >= 2).then_some(out)
}

/// Whether the game runs, whoever started it.
pub(crate) fn game_running() -> bool {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
        };
        unsafe {
            let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return false };
            let mut pe =
                PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
            let mut found = false;
            let mut more = Process32FirstW(snap, &mut pe).is_ok();
            while more && !found {
                let end = pe.szExeFile.iter().position(|c| *c == 0).unwrap_or(pe.szExeFile.len());
                let name = String::from_utf16_lossy(&pe.szExeFile[..end]);
                found = ["DarlingLucia.exe", "victory.exe"].iter().any(|n| name.eq_ignore_ascii_case(n));
                more = Process32NextW(snap, &mut pe).is_ok();
            }
            let _ = CloseHandle(snap);
            found
        }
    }
    #[cfg(not(windows))]
    false
}

/// Before a session, with the runner's lock held: the saves are copied when
/// they changed. `Err` is for the log; it never holds up the start.
pub(crate) fn before_session(settings: &LauncherSettings) -> Result<Option<SaveBackup>, String> {
    if game_running() {
        return Ok(None);
    }
    let places = Places::of(settings);
    let backup = places.backup(Kind::Automatic).map_err(|e| e.to_string())?;
    places.prune();
    Ok(backup)
}

/// Runs off the window's thread with the runner's lock, so no session starts
/// from this launcher meanwhile, and with the settings' lock against another.
async fn while_closed<T: Send + 'static>(
    state: State<'_, crate::runner::RunnerState>,
    operation: impl FnOnce(&Places) -> IoResult<T> + Send + 'static,
) -> Result<T, String> {
    let active = Arc::clone(&state.active_pid);
    tauri::async_runtime::spawn_blocking(move || {
        let active = active.lock().map_err(|e| e.to_string())?;
        if active.is_some() || game_running() {
            return Err("Close the game first.".to_string());
        }
        crate::settings_store::with_settings(|settings| operation(&Places::of(&settings)).map_err(|e| e.to_string()))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn list_save_backups() -> Result<Vec<SaveBackup>, String> {
    tauri::async_runtime::spawn_blocking(|| {
        Places::of(&config::load_settings()?).list().map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn create_save_backup(state: State<'_, crate::runner::RunnerState>) -> Result<SaveBackup, String> {
    while_closed(state, |places| places.backup(Kind::Manual))
        .await?
        .ok_or_else(|| "There are no saves yet.".into())
}

#[tauri::command]
pub async fn restore_save_backup(state: State<'_, crate::runner::RunnerState>, id: String) -> Result<(), String> {
    while_closed(state, move |places| places.restore(&id)).await
}

/// The number of saves taken over.
#[tauri::command]
pub async fn import_saves(state: State<'_, crate::runner::RunnerState>, path: String) -> Result<usize, String> {
    while_closed(state, move |places| places.import(Path::new(&path))).await
}

#[cfg(test)]
mod tests {
    use super::*;

    const TITLE: &str = "0000ABCD";

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("dl-saves-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            Self(dir)
        }

        fn places(&self) -> Places {
            Places { saves: self.0.join("data"), backups: self.0.join("Backups").join("saves") }
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Version `number` of a save called `slot` with one part.
    fn save(base: &Path, number: u64, part: &str) {
        let hash = "slot".bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3));
        let slot = base.join(TITLE).join("saves").join(USER).join("configuration").join(format!("slot~{hash:016x}"));
        let _ = fs::remove_dir_all(&slot);
        let dir = slot.join(format!("v{number}"));
        fs::create_dir_all(&dir).unwrap();
        let mut manifest = Vec::new();
        for s in ["slot", "Slot", "part"] {
            manifest.extend_from_slice(&(s.len() as u32).to_le_bytes());
            manifest.extend_from_slice(s.as_bytes());
        }
        fs::write(dir.join("manifest"), manifest).unwrap();
        fs::write(dir.join("0"), part).unwrap();
    }

    fn part(base: &Path) -> String {
        let all = files(&base.join(TITLE).join("saves")).unwrap();
        let file = all.iter().find(|f| f.path.ends_with("0")).unwrap();
        fs::read_to_string(base.join(TITLE).join("saves").join(&file.path)).unwrap()
    }

    #[test]
    fn a_restore_brings_a_backup_back_and_keeps_what_it_replaced() {
        let folder = Folder::new("restore");
        let places = folder.places();
        assert!(places.backup(Kind::Manual).unwrap().is_none(), "nothing to copy yet");
        save(&places.saves, 1, "early");
        let early = places.backup(Kind::Manual).unwrap().unwrap();
        save(&places.saves, 2, "late");
        places.restore(&early.id).unwrap();
        assert_eq!(part(&places.saves), "early");
        assert_eq!(files(&places.saves.join(TITLE)).unwrap().len(), 2, "no leftovers beside the saves");
        let kept = places.list().unwrap();
        let kept = kept.iter().find(|b| b.kind == Kind::Replaced).unwrap();
        assert_eq!(part(&places.backups.join(&kept.id)), "late");
        assert!(places.restore("..\\data").is_err());
        assert!(places.restore("1-auto").is_err(), "a backup that is not there");
        assert_eq!(part(&places.saves), "early");
    }

    #[test]
    fn automatic_backups_follow_changes_and_the_oldest_go() {
        let folder = Folder::new("automatic");
        let places = folder.places();
        save(&places.saves, 1, "mine");
        let mine = places.backup(Kind::Manual).unwrap().unwrap();
        assert!(places.backup(Kind::Automatic).unwrap().is_none(), "nothing changed since");
        for number in 2..KEEP_AUTOMATIC as u64 + 5 {
            save(&places.saves, number, "x");
            assert!(places.backup(Kind::Automatic).unwrap().is_some());
            places.prune();
        }
        let all = places.list().unwrap();
        assert_eq!(all.len(), KEEP_AUTOMATIC + 1);
        assert!(all.iter().any(|b| b.id == mine.id), "the player's own stays");
        // The oldest automatic one, with a full set of newer ones.
        save(&places.saves, 90, "y");
        let oldest = all.iter().rfind(|b| b.kind == Kind::Automatic).unwrap();
        places.restore(&oldest.id).unwrap();
        assert_eq!(part(&places.saves), "x");
    }

    #[test]
    fn an_interrupted_replacement_is_undone() {
        let folder = Folder::new("interrupted");
        let places = folder.places();
        save(&places.saves, 1, "mine");
        let dir = places.saves.join(TITLE);
        fs::rename(dir.join("saves"), dir.join(REPLACED)).unwrap();
        places.backup(Kind::Automatic).unwrap().unwrap();
        assert_eq!(part(&places.saves), "mine");
    }

    #[test]
    fn saves_of_another_build_are_found_at_every_level_and_checked() {
        let folder = Folder::new("import");
        let places = folder.places();
        save(&places.saves, 1, "mine");
        let other = folder.0.join("other");
        save(&other.join("data"), 7, "theirs");
        let title = other.join("data").join(TITLE);
        for picked in [other.clone(), other.join("data"), title.clone(), title.join("saves")] {
            save(&places.saves, 1, "mine");
            assert_eq!(places.import(&picked).unwrap(), 1);
            assert_eq!(part(&places.saves), "theirs");
        }
        save(&places.saves, 1, "mine");
        for file in files(&title.join("saves")).unwrap() {
            if file.path.ends_with("0") {
                fs::remove_file(title.join("saves").join(file.path)).unwrap();
            }
        }
        assert!(places.import(&other).is_err(), "a save with a part missing");
        assert_eq!(part(&places.saves), "mine");
    }
}
