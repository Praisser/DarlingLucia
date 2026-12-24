//! Shared by live stats, log history and the read-only benchmark command.
//! Keep this module std-only so logs can be compared without the launcher.

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sample {
    pub id: Option<u64>,
    pub frames: u64,
    pub elapsed_us: u64,
    pub fps: f64,
    pub draws: f64,
    pub preparation_ms: Option<f64>,
    pub wait_ms: Option<f64>,
    pub commit_mb: Option<u32>,
    pub vram_mb: Option<u32>,
    pub present_us: Vec<u32>,
    pub percentiles_ms: [Option<f64>; 3],
    pub refusals: Option<u64>,
    pub fg_multiplier: Option<u64>,
    pub observed_fg_multiplier: Option<u64>,
    pub presenter: Option<String>,
    pub bands: Option<[u64; 4]>,
    pub split_mode: Option<String>,
    pub counters: [Option<u64>; COUNTERS.len()],
}

pub const COUNTERS: [&str; 12] = [
    "calls", "split_attempts", "split_calls", "original_misses", "fallback_attempts",
    "split_fallbacks", "unsplit_plans", "unsplit_calls", "submissions", "queue_lead_us", "order_violations", "dependency_violations",
];

pub fn percentile(sorted: &[u32], share: usize) -> Option<f64> {
    let last = sorted.len().checked_sub(1)?;
    Some(f64::from(sorted[(last * share + 50) / 100]) / 1000.0)
}

fn v1(body: &str) -> Option<Sample> {
    let mut fields = std::collections::BTreeMap::new();
    for (key, value) in body.split_whitespace().filter_map(|s| s.split_once('=')) {
        if fields.insert(key, value).is_some() { return None; }
    }
    let get = |k: &str| fields.get(k).copied();
    let number = |k: &str| get(k)?.parse::<u64>().ok();
    let frames = number("base_frames")?;
    let elapsed_us = number("elapsed_us")?;
    if frames == 0 || elapsed_us == 0 { return None; }
    let per = |key| Some(number(key)? as f64 / frames as f64);
    let mb = |key| u32::try_from(number(key)? >> 20).ok();
    let mut present_us = match get("present_us")? {
        "-" => Vec::new(),
        list => list.split(',').map(str::parse).collect::<Result<Vec<u32>, _>>().ok()?,
    };
    // Only the very first frame may lack a previous present timestamp.
    if !(frames - 1..=frames).contains(&(present_us.len() as u64)) { return None; }
    // Early v1 records did not include the count. When supplied, use
    // it to distinguish a truncated line from the first frame of a run.
    if get("present_intervals").is_some() && number("present_intervals")? != present_us.len() as u64 {
        return None;
    }
    present_us.sort_unstable();
    Some(Sample {
        id: Some(number("sample_id")?), frames, elapsed_us,
        fps: frames as f64 * 1e6 / elapsed_us as f64,
        draws: per("draws")?,
        preparation_ms: Some(per("preparation_us")? / 1000.),
        wait_ms: Some(per("gpu_wait_us")? / 1000.),
        commit_mb: mb("private_commit_bytes"), vram_mb: mb("local_vram_bytes"),
        percentiles_ms: [50, 95, 99].map(|p| percentile(&present_us, p)),
        present_us, refusals: number("stream_refusals"), fg_multiplier: number("accepted_fg_multiplier"),
        observed_fg_multiplier: number("observed_fg_multiplier"),
        presenter: get("presenter").map(str::to_owned),
        bands: get("bands").and_then(|s| s.split(',').map(str::parse).collect::<Result<Vec<u64>, _>>().ok()?.try_into().ok()),
        split_mode: get("split_mode").map(str::to_owned), counters: COUNTERS.map(number),
    })
}

#[derive(Default)]
pub struct Reader {
    percentiles: [Option<f64>; 3],
    previous_id: Option<u64>,
    memory_pending: bool,
}

pub enum Event {
    Frame(Box<Sample>),
    Vram(u32),
    Invalid,
    Other,
}

fn positive(s: &str) -> Option<f64> {
    s.trim().parse::<f64>().ok().filter(|n| n.is_finite() && *n >= 0.)
}

impl Reader {
    pub fn ingest(&mut self, line: &str) -> Option<Event> {
        // The launcher can append a restarted process to the same log.
        if line.starts_with("DarlingLucia v") || line.starts_with("# version=DarlingLucia v") {
            *self = Self::default();
            return Some(Event::Other);
        }
        if let Some((_, tail)) = line.split_once("larp_interval_v") {
            self.percentiles = [None; 3];
            self.memory_pending = false;
            let Some(sample) = tail.strip_prefix("1 ").and_then(v1) else { return Some(Event::Invalid) };
            if self.previous_id == sample.id { return None; }
            if self.previous_id > sample.id { return Some(Event::Invalid); }
            self.previous_id = sample.id;
            return Some(Event::Frame(Box::new(sample)));
        }
        if let Some((_, tail)) = line.split_once("times between presents over ") {
            self.percentiles = ["median ", "95th percentile ", "99th "].map(|k| {
                positive(tail.split_once(k)?.1.split([',', ';', ' ']).next()?)
            });
            return None;
        }
        if let Some(mb) = local_vram_mb(line) {
            return std::mem::take(&mut self.memory_pending).then_some(Event::Vram(mb));
        }
        if line.contains("draws/frame") && line.contains(" fps, ") {
            let percentiles_ms = std::mem::take(&mut self.percentiles);
            let before = |key| positive(line.split_once(key)?.0.split_whitespace().last()?.trim_start_matches('('));
            let fps = host_fps(line)?;
            let draws = before(" draws/frame")?;
            self.memory_pending = true;
            return Some(Event::Frame(Box::new(Sample {
                fps, draws, percentiles_ms, preparation_ms: before(" ms preparing"),
                wait_ms: gpu_wait_ms(line).map(f64::from), commit_mb: commit_mb(line),
                ..Default::default()
            })));
        }
        Some(Event::Other)
    }
}

#[derive(Debug, Default)]
pub struct Summary {
    pub count: usize,
    pub fps: f64,
    pub low: f64,
    pub median_p99: f64,
    pub peak_commit_gib: f64,
    pub peak_vram: u32,
    pub avg_draws: u32,
}

pub fn summarize<'a>(rows: impl Iterator<Item = &'a Sample>) -> Summary {
    // Keep the launcher's existing gameplay threshold. The benchmark has
    // its own stricter draw bands. Never combine raw frames with periodic lows.
    let rows: Vec<_> = rows.filter(|s| s.draws >= 500.).collect();
    let count = rows.len();
    if count == 0 { return Summary::default(); }
    let mut times: Vec<u32> = rows.iter().flat_map(|s| s.present_us.iter().copied()).collect();
    times.sort_unstable();
    let mut p99: Vec<f64> = rows.iter().filter_map(|s| s.percentiles_ms[2]).collect();
    p99.sort_by(f64::total_cmp);
    let median = p99.get(p99.len() / 2).copied().unwrap_or(0.);
    let tail = percentile(&times, 99).unwrap_or(median);
    let round = |x: f64| (x * 10.).round() / 10.;
    let weighted = rows.iter().all(|s| s.elapsed_us > 0);
    let weight = |s: &Sample| if weighted { s.elapsed_us as f64 } else { 1. };
    let fps = rows.iter().map(|s| s.fps * weight(s)).sum::<f64>() / rows.iter().map(|s| weight(s)).sum::<f64>();
    Summary {
        count, fps: round(fps), low: if tail > 0. { round(1000. / tail) } else { 0. },
        median_p99: round(median),
        avg_draws: (rows.iter().map(|s| s.draws).sum::<f64>() / count as f64) as u32,
        peak_commit_gib: (f64::from(rows.iter().filter_map(|s| s.commit_mb).max().unwrap_or(0)) / 1024. * 100.).round() / 100.,
        peak_vram: rows.iter().filter_map(|s| s.vram_mb).max().unwrap_or(0),
    }
}

fn mb_after(line: &str, marker: &str) -> Option<u32> {
    let (_, tail) = line.split_once(marker)?;
    let (number, _) = tail.split_once(" MB")?;
    number.trim().parse().ok()
}

pub fn commit_mb(line: &str) -> Option<u32> {
    mb_after(line, "commit ")
}

pub fn local_vram_mb(line: &str) -> Option<u32> {
    let (_, card) = line.split_once("the card's own: budget ")?;
    mb_after(card.split(';').next()?, "in use ")
}

pub fn host_fps(line: &str) -> Option<f64> {
    let (prefix, _) = line.split_once(" fps, ")?;
    let fps: f64 = prefix.split_whitespace().last()?.parse().ok()?;
    (fps.is_finite() && fps >= 0.0).then_some(fps)
}

pub fn gpu_wait_ms(line: &str) -> Option<f32> {
    let (prefix, _) = line.split_once(" ms on the GPU")?;
    let ms: f32 = prefix.split_whitespace().last()?.parse().ok()?;
    (ms.is_finite() && ms >= 0.0).then_some(ms)
}

#[cfg(test)]
pub const HOST: &str = "host: 27.7 fps, 36.1 ms/frame (12.4 ms preparing: copies 0.0 ms 0.2 MB; 2.1 ms on the GPU; 0.0 ms copying back), 4956 draws/frame; RAM 4118 MB (4.02 GiB), commit 17597 MB (17.18 GiB)";


#[cfg(test)]
pub const INTERVAL: &str = "larp_interval_v1 sample_id=1 elapsed_us=200000 base_frames=4 draws=12000 preparation_us=49600 gpu_wait_us=8400 private_commit_bytes=18451791872 local_vram_bytes=6442450944 stream_refusals=3 bands=1,2,3,4 presenter=Native accepted_fg_multiplier=2 observed_fg_multiplier=1 split_mode=1 original_misses=2 fallback_attempts=1 split_fallbacks=1 dependency_violations=- present_intervals=4 present_us=20000,30000,40000,110000";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_and_restarted_intervals_do_not_corrupt_counts() {
        let mut reader = Reader::default();
        assert!(matches!(reader.ingest(INTERVAL.trim_end_matches(",110000")), Some(Event::Invalid)));
        assert!(matches!(reader.ingest(&format!("{INTERVAL} base_frames=3")), Some(Event::Invalid)));
        assert!(matches!(reader.ingest(&INTERVAL.replace("sample_id=1", "sample_id=2")), Some(Event::Frame(_))));
        assert!(matches!(reader.ingest(INTERVAL), Some(Event::Invalid)));
        reader.ingest("DarlingLucia v1 (abc) | Log: session");
        let Some(Event::Frame(s)) = reader.ingest(INTERVAL) else { panic!("missing first frame") };
        assert_eq!((s.fg_multiplier, s.observed_fg_multiplier), (Some(2), Some(1)));
    }

    #[test]
    fn interval_units_and_version_take_precedence_over_legacy_prefix() {
        let mut reader = Reader::default();
        let line = format!("{HOST} | {INTERVAL}");
        let Some(Event::Frame(row)) = reader.ingest(&line) else { panic!("missing sample") };
        assert_eq!((row.fps, row.draws), (20., 3000.));
        assert_eq!((row.preparation_ms, row.wait_ms), (Some(12.4), Some(2.1)));
        assert_eq!(row.percentiles_ms, [Some(40.), Some(110.), Some(110.)]);
        assert_eq!(row.vram_mb, Some(6144));
        assert_eq!(row.bands, Some([1, 2, 3, 4]));
        assert_eq!(row.presenter.as_deref(), Some("Native"));
        assert!(matches!(reader.ingest(&line.replace("40000,110000", "")), Some(Event::Invalid)));
        assert_eq!(row.counters[3..=5], [Some(2), Some(1), Some(1)]);
        assert_eq!(row.counters[11], None);
        assert!(reader.ingest(&line).is_none());
        assert!(matches!(reader.ingest(&line.replace("_v1 ", "_v2 ")), Some(Event::Invalid)));
        assert!(matches!(reader.ingest(&line.replace("base_frames=4", "base_frames=0")), Some(Event::Invalid)));
        assert!(matches!(reader.ingest(&line.replace("40000,", "bad,")), Some(Event::Invalid)));
    }
}
