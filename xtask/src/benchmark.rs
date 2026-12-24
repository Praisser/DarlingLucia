//! Read-only analysis of interval logs. No runtime or graphics dependencies.
use crate::metrics::{self, Event, Reader, Sample};
use anyhow::{Context, Result, ensure};
use std::collections::BTreeSet;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;

#[derive(clap::Args)]
pub struct Args {
    /// Baseline logs. Repeat for matched warm runs.
    #[arg(long, required = true)]
    baseline: Vec<PathBuf>,
    /// Optional candidate logs, compared against the same draw bands.
    #[arg(long)]
    candidate: Vec<PathBuf>,
    /// Known first runs. Report separately, even without a cache miss counter.
    #[arg(long)]
    cold: Vec<PathBuf>,
}

const BANDS: [&str; 4] = ["1501-3999", "4000-5999", "6000-7999", "8000+"];

fn band(draws: f64) -> Option<usize> {
    if draws <= 1500. { return None; }
    Some([4000., 6000., 8000.].partition_point(|&n| n <= draws))
}

#[derive(Default)]
struct Run {
    builds: BTreeSet<String>,
    rows: Vec<Sample>,
    cold: bool,
    invalid: usize,
}

fn parse(reader: impl BufRead) -> Result<Run> {
    let mut out = Run::default();
    let mut decoder = Reader::default();
    for line in reader.lines() {
        let line = line?;
        if let Some((_, version)) = line.split_once("DarlingLucia v")
            && let Some((stamp, _)) = version.split_once(')')
            && stamp.contains(" (")
        {
            let (_, revision) = stamp.rsplit_once(" (").unwrap();
            let build = match revision.trim() {
                "" | "dev" | "unknown" => "unknown".to_owned(),
                _ => format!("v{stamp})"),
            };
            out.builds.insert(build);
        }
        if let Some((_, tail)) = line.split_once("shader_cache_misses=") {
            out.cold |= tail.split(|c: char| !c.is_ascii_digit()).next()
                .and_then(|v| v.parse::<u64>().ok()).is_some_and(|n| n > 0);
        }
        match decoder.ingest(&line) {
            Some(Event::Frame(s)) => out.rows.push(*s),
            Some(Event::Vram(mb)) => {
                if let Some(s) = out.rows.last_mut() { s.vram_mb = Some(mb); }
            }
            Some(Event::Invalid) => out.invalid += 1,
            _ => {}
        }
    }
    Ok(out)
}

#[derive(Default)]
struct Group {
    runs: usize,
    builds: BTreeSet<String>,
    schemas: BTreeSet<&'static str>,
    bands: [Vec<Sample>; 4],
    invalid: usize,
}

impl Group {
    fn add(&mut self, run: Run) {
        self.runs += 1;
        self.invalid += run.invalid;
        if run.builds.is_empty() { self.builds.insert("unknown".into()); }
        self.builds.extend(run.builds);
        for row in run.rows {
            self.schemas.insert(if row.id.is_some() { "v1" } else { "legacy" });
            if let Some(i) = band(row.draws) { self.bands[i].push(row); }
        }
    }

    fn compatible(&self, other: &Self) -> bool {
        self.builds.len() == 1 && !self.builds.contains("unknown") && self.builds == other.builds
            && self.schemas.len() == 1 && self.schemas == other.schemas
            && self.invalid == 0 && other.invalid == 0
    }

    fn report(&self, name: &str) {
        if self.runs == 0 { return; }
        println!("\n{name} runs={} build={:?} schema={:?} invalid_records={}", self.runs, self.builds, self.schemas, self.invalid);
        if self.runs < 3 { println!("Fewer than three runs. Treat results as exploratory."); }
        if self.schemas.contains("legacy") {
            println!("Legacy present percentiles are medians of reported percentiles. Raw stalls unavailable.");
        }
        if self.builds.len() != 1 || (self.builds.contains("unknown") && self.runs > 1) || self.schemas.len() != 1 {
            println!("Incompatible or unidentified build/schema data. No pooled report.");
            return;
        }
        for (label, rows) in BANDS.iter().zip(&self.bands) {
            if rows.is_empty() { println!("{label} no gameplay samples"); continue; }
            let s = stats(rows);
            let avg = rows.iter().map(|r| r.fps).sum::<f64>() / rows.len() as f64;
            let prep = distribution(rows.iter().filter_map(|r| r.preparation_ms));
            let draws = distribution(rows.iter().map(|r| r.draws));
            let peak = |f: fn(&Sample) -> Option<u32>| rows.iter().filter_map(f).max().map(f64::from);
            let refusals = rows.iter().try_fold(0u64, |n, r| n.checked_add(r.refusals?));
            let multipliers: BTreeSet<_> = rows.iter().filter_map(|r| r.fg_multiplier).collect();
            let observed: BTreeSet<_> = rows.iter().filter_map(|r| r.observed_fg_multiplier).collect();
            let presenters: BTreeSet<_> = rows.iter().filter_map(|r| r.presenter.as_deref()).collect();
            let modes: BTreeSet<_> = rows.iter().filter_map(|r| r.split_mode.as_deref()).collect();
            let counter = |v: Option<u64>| v.map_or_else(|| "-".into(), |n| n.to_string());
            println!("{label} windows={} FPS median/mean={:.2}/{avg:.2} present_ms p50/p95/p99={}/{}/{} >100ms={} \
                prep_ms median/max={}/{} draws median/max={}/{} peak_VRAM_MB={} peak_commit_GiB={} \
                refusals={} presenter={presenters:?} accepted_FG={multipliers:?} observed_FG={observed:?} split={modes:?}",
                rows.len(), s.fps, show(s.percentiles[0]), show(s.percentiles[1]), show(s.percentiles[2]),
                counter(s.stalls), show(prep.0), show(prep.1), show(draws.0), show(draws.1),
                show(peak(|r| r.vram_mb)), show(peak(|r| r.commit_mb).map(|mb| mb / 1024.)),
                counter(refusals));
            for (i, key) in metrics::COUNTERS.iter().enumerate() {
                let total = rows.iter().try_fold(0u64, |n, r| n.checked_add(r.counters[i]?));
                print!(" {key}={}", counter(total));
            }
            println!();
        }
    }
}

fn show(n: Option<f64>) -> String { n.map_or_else(|| "-".into(), |v| format!("{v:.2}")) }

fn distribution(values: impl Iterator<Item = f64>) -> (Option<f64>, Option<f64>) {
    let mut values: Vec<_> = values.collect();
    values.sort_by(f64::total_cmp);
    let n = values.len();
    if n == 0 { return (None, None); }
    (Some((values[n / 2] + values[(n - 1) / 2]) / 2.), values.last().copied())
}

struct Stats {
    fps: f64,
    percentiles: [Option<f64>; 3],
    stalls: Option<u64>,
}

fn stats(rows: &[Sample]) -> Stats {
    let mut times: Vec<_> = rows.iter().flat_map(|s| s.present_us.iter().copied()).collect();
    times.sort_unstable();
    let percentiles = std::array::from_fn(|i| {
        if times.is_empty() { distribution(rows.iter().filter_map(|r| r.percentiles_ms[i])).0 }
        else { metrics::percentile(&times, [50, 95, 99][i]) }
    });
    Stats {
        fps: distribution(rows.iter().map(|s| s.fps)).0.unwrap_or_default(),
        percentiles,
        stalls: (!times.is_empty()).then(|| times.iter().filter(|&&v| v > 100_000).count() as u64),
    }
}

pub fn run(args: Args) -> Result<()> {
    let mut seen = BTreeSet::new();
    let (mut baseline, mut candidate, mut cold) = (Group::default(), Group::default(), Group::default());
    for (name, files) in [("baseline", args.baseline), ("candidate", args.candidate), ("cold", args.cold)] {
        for path in files {
            ensure!(seen.insert(path.canonicalize()?), "duplicate log {}", path.display());
            let run = parse(BufReader::new(std::fs::File::open(&path)?)).with_context(|| path.display().to_string())?;
            ensure!(!run.rows.is_empty(), "no supported host intervals in {}", path.display());
            let exclude = run.cold || name == "cold";
            println!("{} [{}] {}", name, if exclude { "cold/excluded" } else { "warm" }, path.display());
            if exclude { cold.add(run); } else if name == "baseline" { baseline.add(run); } else { candidate.add(run); }
        }
    }
    baseline.report("baseline");
    candidate.report("candidate");
    cold.report("cold (excluded)");
    if baseline.runs == 0 { println!("No warm baseline."); }
    if candidate.runs == 0 { return Ok(()); }
    if !baseline.compatible(&candidate) {
        println!("Incompatible or unknown builds, schemas or invalid records. Deltas withheld.");
        return Ok(());
    }
    let delta = |a: f64, b: f64| (a > 0.).then(|| (b / a - 1.) * 100.);
    for (i, band) in BANDS.iter().enumerate() {
        let (a, b) = (&baseline.bands[i], &candidate.bands[i]);
        if a.is_empty() || b.is_empty() { continue; }
        let (a, b) = (stats(a), stats(b));
        let p99 = a.percentiles[2].zip(b.percentiles[2]).and_then(|(a, b)| delta(a, b));
        println!("{band} candidate vs baseline median FPS change={}%, present p99 change={}%", show(delta(a.fps, b.fps)), show(p99));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boundaries_and_pooled_stalls() {
        assert_eq!([1500., 1501., 3999., 4000., 5999., 6000., 7999., 8000.].map(band),
            [None, Some(0), Some(0), Some(1), Some(1), Some(2), Some(2), Some(3)]);
        let log = format!("DarlingLucia v1 (test)\n{}\nshader_cache_misses=3", metrics::INTERVAL);
        let run = parse(log.as_bytes()).unwrap();
        assert!(run.cold);
        let s = stats(&run.rows);
        assert_eq!(s.stalls, Some(1));
        assert_eq!(s.percentiles[2], Some(110.));
    }

    #[test]
    fn distinct_builds_and_unknown_versions_do_not_compare() {
        let make = |stamp| {
            let mut group = Group::default();
            group.add(parse(format!("DarlingLucia v1 ({stamp})\n{}", metrics::HOST).as_bytes()).unwrap());
            group
        };
        assert!(make("same").compatible(&make("same")));
        assert!(!make("a").compatible(&make("b")));
        assert!(!make("dev").compatible(&make("dev")));
        assert!(!Group::default().compatible(&Group::default()));
    }
}
