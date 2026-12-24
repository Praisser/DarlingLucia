//! Rank known graphics pipelines from recent slow waits. Read only on the
//! catalog thread. Logs supply priorities, never pipeline descriptions.
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const MAX_LOGS: usize = 4;
const TAIL_BYTES: u64 = 2 * 1024 * 1024;
const MAX_KEYS: usize = 256;
static CURRENT: OnceLock<PathBuf> = OnceLock::new();

/// Supply the active play log so warm-up can exclude it and use its siblings.
pub fn set_play_log(path: &Path) {
    let _ = CURRENT.set(path.to_owned());
}

fn wait(line: &str) -> Option<(&str, u64)> {
    // A pipeline the freeze guard left out: its wait was cut short, so what
    // ranks it is how long it was missing.
    let (_, fields) = line
        .split_once("larp_pipeline_wait_v1 ")
        .or_else(|| line.split_once("larp_pipeline_late_v1 "))?;
    let mut key = None;
    let mut us = None;
    let mut warmed = false;
    for field in fields.split_ascii_whitespace() {
        if let Some(value) = field.strip_prefix("key=") {
            key = Some(value.trim_matches('"'));
        } else if let Some(value) = field.strip_prefix("us=") {
            us = value.parse::<u64>().ok();
        } else if field == "warmed=true" {
            warmed = true;
        }
    }
    let key = key?;
    let us = us?;
    (warmed && us >= 100_000 && key.len() == 32 && key.bytes().all(|b| b.is_ascii_hexdigit()))
        .then_some((key, us.min(5_000_000)))
}

fn read_session(path: &Path) -> std::io::Result<HashMap<String, u64>> {
    let mut file = std::fs::File::open(path)?;
    let offset = file.metadata()?.len().saturating_sub(TAIL_BYTES);
    file.seek(SeekFrom::Start(offset))?;
    let mut bytes = Vec::new();
    file.take(TAIL_BYTES).read_to_end(&mut bytes)?;
    let mut peaks = HashMap::new();
    for line in bytes.split(|&b| b == b'\n').skip(usize::from(offset != 0)) {
        if line.len() > 1024 { continue; }
        let Some((key, us)) = std::str::from_utf8(line).ok().and_then(wait) else { continue };
        // Several recording threads waiting for one PSO are one stall.
        let peak = peaks.entry(key.to_owned()).or_insert(0u64);
        *peak = (*peak).max(us);
    }
    Ok(peaks)
}

fn recent(current: &Path) -> HashMap<String, u64> {
    let Some(dir) = current.parent() else { return HashMap::new() };
    let Ok(files) = std::fs::read_dir(dir) else { return HashMap::new() };
    let mut logs = Vec::new();
    for entry in files.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if name.starts_with("darlinglucia-play-") && name.ends_with(".log")
            && entry.path() != current && entry.file_type().is_ok_and(|t| t.is_file())
        {
            logs.push(entry.path());
        }
    }
    logs.sort_unstable();
    let mut scores = HashMap::<String, u64>::new();
    for (age, path) in logs.iter().rev().take(MAX_LOGS).enumerate() {
        if let Ok(peaks) = read_session(path) {
            for (key, us) in peaks {
                *scores.entry(key).or_default() += us >> age;
            }
        }
    }
    let mut ranked: Vec<_> = scores.into_iter().collect();
    ranked.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    ranked.truncate(MAX_KEYS);
    ranked.into_iter().collect()
}

pub(super) fn priorities() -> HashMap<String, u64> {
    CURRENT.get().map_or_else(HashMap::new, |path| recent(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_slow_previously_warmed_objects_are_ranked() {
        let key = "0123456789abcdef0123456789abcdef";
        let line = format!("INFO larp_pipeline_wait_v1 local=false us=301000 key=\"{key}\" warmed=true");
        assert_eq!(wait(&line), Some((key, 301000)));
        assert!(wait(&line.replace("301000", "99999")).is_none());
        assert!(wait(&line.replace("true", "false")).is_none());
        assert!(wait(&line.replace(key, "bad")).is_none());
        assert!(wait(&line.replace("wait_v1", "wait_v2")).is_none());
        let late = format!("INFO larp_pipeline_late_v1 key=\"{key}\" us=900000 warmed=true");
        assert_eq!(wait(&late), Some((key, 900000)));
    }

    #[test]
    fn recent_logs_rank_by_peak_and_discount_older_runs() {
        let dir = std::env::temp_dir().join(format!("larp-wait-history-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let current = dir.join("darlinglucia-play-20200103-000000.log");
        let line = |us| format!("larp_pipeline_wait_v1 key=0123456789abcdef0123456789abcdef us={us} warmed=true\n");
        let older = dir.join("darlinglucia-play-20200101-000000.log");
        let newer = dir.join("darlinglucia-play-20200102-000000.log");
        std::fs::write(&older, line(400000)).unwrap();
        std::fs::write(&newer, line(500000) + &line(300000)).unwrap();
        std::fs::write(&current, line(900000)).unwrap();
        let scores = recent(&current);
        for path in [current, older, newer] { std::fs::remove_file(path).unwrap(); }
        std::fs::remove_dir(dir).unwrap();
        assert_eq!(scores.len(), 1);
        assert_eq!(scores.values().next(), Some(&700000));
    }
}
