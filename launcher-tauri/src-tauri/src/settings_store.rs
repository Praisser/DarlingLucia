//! One writer across launcher windows and processes. Replay a complete
//! revision before serving another reader, including after an interrupted save.
use crate::{config::{self, LauncherSettings}, f10sync};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, fs, io::{ErrorKind, Write}, path::{Path, PathBuf}};

#[derive(Serialize, Deserialize)]
struct Pending {
    settings: Value,
    title: Option<PathBuf>,
}

pub(crate) fn atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = path.with_extension("writing");
    let write = || -> std::io::Result<()> {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, path)
    };
    write().map_err(|e| format!("Could not replace {}: {e}", path.display()))
}

// Only changed fields participate. This retains future nested fields from
// disk and edits acknowledged while a different window held an older snapshot.
fn apply_delta(current: &mut Value, before: &Value, after: &Value) {
    if before == after { return; }
    if let (Some(dst), Some(old), Some(new)) = (current.as_object_mut(), before.as_object(), after.as_object()) {
        for k in old.keys().filter(|k| !new.contains_key(*k)) {
            dst.remove(k);
        }
        for (key, value) in new {
            if let Some(prev) = old.get(key) {
                if prev != value {
                    apply_delta(dst.entry(key).or_insert(Value::Null), prev, value);
                }
            } else {
                dst.insert(key.clone(), value.clone());
            }
        }
    } else {
        current.clone_from(after);
    }
}

fn json(v: &impl Serialize) -> Result<Value, String> {
    serde_json::to_value(v).map_err(|e| e.to_string())
}

fn load<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>, String> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

enum Projection {
    Current,
    Session(Option<PathBuf>),
}

struct Store {
    _writer: fs::File,
    path: PathBuf,
    journal: PathBuf,
}

impl Store {
    fn open(root: &Path) -> Result<Self, String> {
        fs::create_dir_all(root).map_err(|e| e.to_string())?;
        let writer = fs::OpenOptions::new().create(true).truncate(false).write(true).read(true)
            .open(root.join("launcher-settings.lock")).map_err(|e| e.to_string())?;
        writer.lock().map_err(|e| e.to_string())?;
        let store = Self {
            _writer: writer,
            path: root.join("launcher-settings.json"),
            journal: root.join("launcher-settings.pending"),
        };
        if let Some(pending) = load(&store.journal)? {
            store.finish(pending)?;
        }
        Ok(store)
    }

    fn finish(&self, pending: Pending) -> Result<(), String> {
        let cfg: LauncherSettings = serde_json::from_value(pending.settings.clone()).map_err(|e| e.to_string())?;
        if let Some(dir) = pending.title {
            f10sync::flush_at(&dir, &cfg.f10_overrides)?;
        }
        atomic(&self.path, &serde_json::to_vec_pretty(&pending.settings).map_err(|e| e.to_string())?)?;
        fs::remove_file(&self.journal).map_err(|e| e.to_string())
    }

    fn snapshot(&self) -> Result<(LauncherSettings, Value), String> {
        let Some(raw) = load::<Value>(&self.path)? else {
            let cfg = LauncherSettings::default();
            return Ok((cfg.clone(), json(&cfg)?));
        };
        let mut cfg = serde_json::from_value(raw.clone()).map_err(|e| e.to_string())?;
        config::normalize(&mut cfg);
        Ok((cfg, raw))
    }

    fn update(&self, projection: Projection, edit: impl FnOnce(&mut LauncherSettings) -> Result<(), String>)
        -> Result<LauncherSettings, String>
    {
        let (mut cfg, mut raw) = self.snapshot()?;
        // Persist normalized legacy fields as well as the requested edit.
        // The typed comparison leaves unrecognized fields in raw untouched.
        let before = json(&serde_json::from_value::<LauncherSettings>(raw.clone()).map_err(|e| e.to_string())?)?;
        let revision = cfg.revision.checked_add(1).ok_or("Settings revision overflow")?;
        edit(&mut cfg)?;
        cfg.revision = revision;
        apply_delta(&mut raw, &before, &json(&config::stored(&cfg))?);
        let title = match projection {
            Projection::Current => f10sync::title_at(&config::effective_saves_dir(&cfg)),
            Projection::Session(dir) => dir,
        };
        let pending = Pending { settings: raw, title };
        atomic(&self.journal, &serde_json::to_vec(&pending).map_err(|e| e.to_string())?)?;
        self.finish(pending)?;
        Ok(cfg)
    }
}

pub(crate) fn read() -> Result<LauncherSettings, String> {
    Ok(Store::open(&config::data_root())?.snapshot()?.0)
}

pub(crate) fn with_settings<T>(operation: impl FnOnce(LauncherSettings) -> Result<T, String>) -> Result<T, String> {
    let store = Store::open(&config::data_root())?;
    operation(store.snapshot()?.0)
}

/// One change by the launcher itself, on the newest settings.
pub(crate) fn edit(change: impl FnOnce(&mut LauncherSettings) -> Result<(), String>) -> Result<LauncherSettings, String> {
    Store::open(&config::data_root())?.update(Projection::Current, change)
}

pub(crate) fn launch_snapshot() -> Result<(LauncherSettings, Option<PathBuf>), String> {
    let store = Store::open(&config::data_root())?;
    let cfg = store.snapshot()?.0;
    let dir = f10sync::title_at(&config::effective_saves_dir(&cfg));
    if let Some(path) = dir.as_ref() {
        f10sync::flush_at(path, &cfg.f10_overrides)?;
    }
    Ok((cfg, dir))
}

pub(crate) fn save(base: LauncherSettings, settings: LauncherSettings, values: Option<BTreeMap<String, String>>)
    -> Result<LauncherSettings, String>
{
    Store::open(&config::data_root())?.update(Projection::Current, |latest| {
        if base.revision > latest.revision || settings.revision != base.revision {
            return Err("Inconsistent settings revision. Reload settings.".into());
        }
        let mut merged = json(latest)?;
        apply_delta(&mut merged, &json(&base)?, &json(&settings)?);
        *latest = serde_json::from_value(merged).map_err(|e| e.to_string())?;
        if let Some(mut changes) = values {
            changes.retain(|k, v| base.f10_overrides.get(k) != Some(v));
            f10sync::apply_overrides(latest, changes);
        }
        Ok(())
    })
}

pub(crate) fn session_exit(title: Option<PathBuf>, stats: Option<config::LastRunStats>,
    changes: Option<BTreeMap<String, String>>) -> Result<(LauncherSettings, f10sync::SyncOutcome), String>
{
    let mut outcome = f10sync::SyncOutcome::default();
    let cfg = Store::open(&config::data_root())?.update(Projection::Session(title), |latest| {
        if let Some(stats) = stats { latest.last_run = Some(stats); }
        if let Some(changes) = changes {
            outcome = f10sync::reconcile(latest, &changes);
        }
        Ok(())
    })?;
    Ok((cfg, outcome))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_delta_keeps_concurrent_edits_and_unknown_fields() {
        let mut latest = serde_json::json!({"graphics":{"cap":60,"future":42},"env":{"a":"1","b":"2"}});
        apply_delta(&mut latest, &serde_json::json!({"graphics":{"cap":30},"env":{"a":"1"}}),
            &serde_json::json!({"graphics":{"cap":30,"aa":true},"env":{}}));
        assert_eq!(latest, serde_json::json!({"graphics":{"cap":60,"future":42,"aa":true},"env":{"b":"2"}}));
    }

    #[test]
    fn persistence_replays_after_json_replacement_and_preserves_session_path() {
        let root = std::env::temp_dir().join(format!("settings-replay-{}", std::process::id()));
        let store = Store::open(&root).unwrap();
        let old = root.join("old");
        let new = root.join("new");
        for dir in [&old, &new] {
            fs::create_dir_all(dir).unwrap();
            fs::write(dir.join("settings.ini"), "frame_generation = 2x\nfuture_row = kept\n").unwrap();
        }
        let mut cfg = LauncherSettings { revision: 9, saves_dir: new.display().to_string(), ..Default::default() };
        cfg.f10_overrides.insert("frame_generation".into(), "default".into());
        let pending = Pending { settings: json(&cfg).unwrap(), title: Some(old.clone()) };
        atomic(&store.journal, &serde_json::to_vec(&pending).unwrap()).unwrap();
        atomic(&store.path, &serde_json::to_vec(&cfg).unwrap()).unwrap();
        drop(store);
        for _ in 0..2 {
            let store = Store::open(&root).unwrap();
            assert_eq!(store.snapshot().unwrap().0.revision, 9);
            assert!(!store.journal.exists());
        }
        assert_eq!(fs::read_to_string(old.join("settings.ini")).unwrap(), "future_row = kept\n");
        assert!(fs::read_to_string(new.join("settings.ini")).unwrap().contains("2x"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn legacy_settings_and_failed_ini_write_recover_together() {
        let root = std::env::temp_dir().join(format!("launcher-legacy-{}", std::process::id()));
        let store = Store::open(&root).unwrap();
        let mut raw = json(&LauncherSettings::default()).unwrap();
        raw.as_object_mut().unwrap().remove("revision");
        raw["future"] = true.into();
        atomic(&store.path, &serde_json::to_vec(&raw).unwrap()).unwrap();
        let dir = root.join("session");
        fs::create_dir_all(&dir).unwrap();
        let ini = dir.join("settings.ini");
        fs::create_dir(&ini).unwrap(); // simulate an inaccessible destination
        assert!(store.update(Projection::Session(Some(dir)), |cfg| {
            cfg.f10_overrides.insert("frame_generation".into(), "4x".into());
            Ok(())
        }).is_err());
        assert_eq!(store.snapshot().unwrap().0.revision, 0);
        assert!(store.journal.is_file());
        drop(store);
        fs::remove_dir(&ini).unwrap();
        let (cfg, raw) = Store::open(&root).unwrap().snapshot().unwrap();
        assert_eq!(cfg.revision, 1);
        assert_eq!(raw["future"], true);
        assert!(fs::read_to_string(&ini).unwrap().contains("frame_generation = 4x"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn interrupted_projection_replays_before_concurrent_writes() {
        let root = std::env::temp_dir().join(format!("launcher-recovery-{}", std::process::id()));
        let dir = root.join("profile");
        fs::create_dir_all(&dir).unwrap();
        let store = Store::open(&root).unwrap();
        let mut settings = json(&LauncherSettings::default()).unwrap();
        settings["revision"] = 7.into();
        settings["graphics"]["future"] = 23.into();
        settings["f10Overrides"]["draw_scale"] = "default".into();
        let pending = Pending { settings, title: Some(dir.clone()) };
        fs::write(dir.join("settings.ini"), "draw_scale = 100%\nfuture_key = 1\n").unwrap();
        atomic(&store.journal, &serde_json::to_vec(&pending).unwrap()).unwrap();
        drop(store);
        std::thread::scope(|scope| {
            for i in 0..4 {
                let path = &root;
                scope.spawn(move || {
                    Store::open(path).unwrap().update(Projection::Session(None), |s| {
                        s.env_overrides.insert(i.to_string(), "value".into());
                        Ok(())
                    }).unwrap();
                });
            }
        });
        let (cfg, raw) = Store::open(&root).unwrap().snapshot().unwrap();
        assert_eq!(cfg.revision, 11);
        assert_eq!(cfg.env_overrides.len(), 4);
        assert_eq!(raw["graphics"]["future"], 23);
        assert_eq!(fs::read_to_string(dir.join("settings.ini")).unwrap(), "future_key = 1\n");
        fs::remove_dir_all(root).unwrap();
    }
}
