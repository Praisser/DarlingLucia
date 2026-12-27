//! Exports the two data symbols the D3D12 loader reads to pick the Agility
//! SDK's runtime (`src/agility.rs`), embeds git metadata, compiles the
//! replacement shaders into `target/shader-replace/`, and generates the embedded
//! `shader-replace` table in `OUT_DIR` so `DarlingLucia.exe` runs single-file.
//!
//! An adjacent `shader-replace\` folder on disk (or `LARP_SHADER_REPLACE`)
//! still overrides the embedded table when present.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::SystemTime;

#[path = "src/version.rs"]
mod version;

fn main() {
    println!("cargo:rerun-if-changed=src/version.rs");
    println!("cargo:rustc-env=DL_VERSION={}", version::DL_VERSION);
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=agility-gnu.def");
    println!("cargo:rerun-if-env-changed=DARLINGLUCIA_GIT_SHA");
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV");
    if target_env.as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/EXPORT:D3D12SDKVersion,DATA");
        println!("cargo:rustc-link-arg-bins=/EXPORT:D3D12SDKPath,DATA");
        // A `winmm.dll` proxy beside the program is loaded by `mods::load_all`,
        // not while Windows starts the process: mods that read the host's
        // name then see `LARP_HOST_NAME` (`src/host_name.rs`).
        println!("cargo:rustc-link-arg-bins=/DELAYLOAD:winmm.dll");
        // Windows reads `D3D12SDKVersion` when `d3d12.dll` is loaded: on
        // its first use, after `agility::choose` set it at startup.
        println!("cargo:rustc-link-arg-bins=/DELAYLOAD:d3d12.dll");
        println!("cargo:rustc-link-arg-bins=delayimp.lib");
    } else if target_env.as_deref() == Ok("gnu") {
        let def = Path::new(env!("CARGO_MANIFEST_DIR")).join("agility-gnu.def");
        println!("cargo:rustc-link-arg-bins={}", def.display());
    }
    emit_git_sha();
    replacements();
}

/// What the runtime is built from, beside `shaders` ([`replacements`] watches
/// it): a change to any of it can change whether the build is a commit's own.
const BUILT_FROM: [&str; 6] = ["apps/larp", "crates", "Cargo.toml", "Cargo.lock", "rust-toolchain.toml", ".cargo"];

/// The commit, with `-dirty` when what the runtime is built from differs from
/// it. `DARLINGLUCIA_GIT_SHA` names the build as it stands instead.
fn emit_git_sha() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
    let named = std::env::var("DARLINGLUCIA_GIT_SHA").ok().filter(|s| !s.trim().is_empty());
    let sha = named
        .or_else(|| {
            // In a worktree `.git` is a file that never changes, and a commit
            // leaves `HEAD` itself alone: its log is what each one writes to.
            for name in ["logs/HEAD", "HEAD"] {
                let at = git(&repo, &["rev-parse", "--git-path", name]).map(|p| repo.join(p));
                if let Some(at) = at.filter(|p| p.is_file()) {
                    println!("cargo:rerun-if-changed={}", at.display());
                }
            }
            let sha = git(&repo, &["rev-parse", "--short=7", "HEAD"]).filter(|s| !s.is_empty())?;
            for path in BUILT_FROM.iter().map(|p| repo.join(p)).filter(|p| p.exists()) {
                println!("cargo:rerun-if-changed={}", path.display());
            }
            let mut status = vec!["--no-optional-locks", "status", "--porcelain", "--", "shaders"];
            status.extend(BUILT_FROM);
            // Unknown is not clean.
            let dirty = git(&repo, &status).is_none_or(|changes| !changes.is_empty());
            Some(format!("{sha}{}", if dirty { "-dirty" } else { "" }))
        })
        .unwrap_or_else(|| "dev".to_owned());
    println!("cargo:rustc-env=DARLINGLUCIA_GIT_SHA={sha}");
}

/// What `git` prints for `args` in `repo`; `None` if it cannot say.
fn git(repo: &Path, args: &[&str]) -> Option<String> {
    let run = Command::new("git").args(args).current_dir(repo).output().ok()?;
    run.status.success().then(|| String::from_utf8_lossy(&run.stdout).trim().to_owned())
}

/// A replacement's stage names and dxc's target profiles.
const STAGES: [(&str, &str); 4] = [
    ("compute", "cs_6_6"),
    ("pixel", "ps_6_6"),
    ("vertex", "vs_6_6"),
    ("mesh", "ms_6_6"),
];

/// The target profile of a file named `<16 hex>.<stage>` (without its
/// extension); `None` for any other name.
fn profile(name: &str) -> Option<&'static str> {
    let (hash, stage) = name.split_once('.')?;
    if hash.len() != 16
        || !hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return None;
    }
    STAGES.iter().find(|(s, _)| *s == stage).map(|(_, p)| *p)
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// The newest include under `dir`, by modification time.
fn newest_include(dir: &Path, newest: &mut Option<SystemTime>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            newest_include(&path, newest);
        } else if matches!(
            path.extension().and_then(|e| e.to_str()),
            Some("hlsli" | "h")
        ) {
            *newest = (*newest).max(modified(&path));
        }
    }
}

fn dxc() -> PathBuf {
    if let Some(named) = std::env::var_os("DXC").filter(|d| !d.is_empty()) {
        return named.into();
    }
    #[cfg(windows)]
    {
        let kits = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
        let mut found: Vec<PathBuf> = std::fs::read_dir(kits)
            .into_iter()
            .flatten()
            .flatten()
            .map(|version| version.path().join("x64").join("dxc.exe"))
            .filter(|exe| exe.is_file())
            .collect();
        found.sort();
        if let Some(newest) = found.pop() {
            return newest;
        }
    }
    "dxc".into()
}

/// The include of the sun's ray-traced shadow programs, and the define their second build has:
/// leaves tested by their texture (`LARP_SUN_LEAF_ALPHA` picks it at run time).
const SUN_LEAF_INCLUDE: &str = "#include \"sun_leaf.hlsli\"";
const SUN_LEAF_DEFINE: &str = "LARP_SUN_LEAF_ALPHA";

/// One file compiled, with `define` defined if named; written beside the output and renamed, so a reader
/// never sees half a file, and on failure the old output stays.
fn compile(dxc: &Path, from: &Path, to: &Path, profile: &str, define: Option<&str>) -> Result<(), String> {
    let part = to.with_extension("dxil.part");
    let run = Command::new(dxc)
        .args([
            "-nologo",
            "-T",
            profile,
            "-E",
            "main",
            "-HV",
            "2021",
            "-O3",
            "-Qstrip_reflect",
        ])
        .args(define.map(|d| format!("-D{d}")))
        .arg(from)
        .arg("-Fo")
        .arg(&part)
        .output()
        .map_err(|e| {
            format!(
                "dxc ({}) did not start: {e}; name the compiler in DXC",
                dxc.display()
            )
        })?;
    if !run.status.success() {
        return Err(format!(
            "{}:\n{}",
            from.display(),
            String::from_utf8_lossy(&run.stderr)
        ));
    }
    std::fs::rename(&part, to).map_err(|e| format!("{}: {e}", to.display()))
}

fn parallel_jobs() -> usize {
    if let Ok(val) = std::env::var("LARP_DXC_JOBS")
        && let Ok(n) = val.trim().parse::<usize>()
    {
        return n.clamp(1, 16);
    }
    std::thread::available_parallelism().map_or(2, |n| n.get().min(4))
}

fn copy_if_newer(from: &Path, to: &Path) -> Result<(), String> {
    if modified(to) >= modified(from) && to.is_file() {
        return Ok(());
    }
    std::fs::copy(from, to)
        .map(|_| ())
        .map_err(|e| format!("{}: {e}", to.display()))
}

fn replacements() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
    let shaders = repo.join("shaders");
    let sources = shaders.join("replace");
    let out = repo.join("target").join("shader-replace");
    let cargo_out = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    let embedded_dir = cargo_out.join("shader-replace");
    // The second build of the sun's shadow programs, under the same names.
    let leaf_out = repo.join("target").join("shader-replace-sun-leaf");
    let leaf_embedded_dir = cargo_out.join("shader-replace-sun-leaf");
    // The faster programs in a folder of their own, embedded in a table of their own.
    let fast_out = repo.join("target").join("shader-replace-fast");
    let fast_embedded_dir = cargo_out.join("shader-replace-fast");
    println!("cargo:rerun-if-changed={}", shaders.display());
    println!("cargo:rerun-if-changed={}", out.display());
    println!("cargo:rerun-if-env-changed=DXC");
    println!("cargo:rerun-if-env-changed=LARP_DXC_JOBS");
    for dir in [&embedded_dir, &leaf_out, &leaf_embedded_dir, &fast_out, &fast_embedded_dir] {
        std::fs::create_dir_all(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
    }

    // Keep the original DXIL available for the control configuration.
    for (kind, file, defines) in [
        ("water", "6871d6e4b3ac9a10", &["EDGE","FINITE","DEPTH","COMPOSITE"][..]),
        ("gi", "34fb51b8a0312e82", &["SPEC","HISTORY"][..]),
    ] {
        let path = sources.join(format!("{file}.compute.hlsl")).to_string_lossy().replace('\\', "/");
        for mask in 1usize..(1 << defines.len()) {
            let wrapper = cargo_out.join(format!("{kind}{mask}.hlsl"));
            let mut text = String::new();
            for (i, key) in defines.iter().enumerate() {
                writeln!(text, "#define NEON_{key} {}", (mask >> i) & 1).unwrap();
            }
            writeln!(text, "#include \"{path}\"").unwrap();
            std::fs::write(&wrapper, text).unwrap();
            compile(&dxc(), &wrapper, &cargo_out.join(format!("{kind}{mask}.dxil")), "cs_6_6", None).expect("neon variant");
        }
    }
    // The light's blend over time by the title's rule alone (`LARP_LIGHT_HOLD=0`), of both files.
    for (name, folder) in [("light-plain", ""), ("light-plain-fast", "fast/")] {
        let path = sources.join(format!("{folder}34fb51b8a0312e82.compute.hlsl")).to_string_lossy().replace('\\', "/");
        let wrapper = cargo_out.join(format!("{name}.hlsl"));
        std::fs::write(&wrapper, format!("#define LIGHT_HOLD 0\n#include \"{path}\"\n")).unwrap();
        compile(&dxc(), &wrapper, &cargo_out.join(format!("{name}.dxil")), "cs_6_6", None).expect("plain light blend");
    }
    let mut embedded_files: Vec<String> = Vec::new();
    let mut leaf_files: Vec<String> = Vec::new();
    let mut fast_files: Vec<String> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&sources) {
        let mut files: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        files.sort();
        let mut fast_sources: Vec<PathBuf> = std::fs::read_dir(sources.join("fast"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "hlsl"))
            .collect();
        fast_sources.sort();
        std::fs::create_dir_all(&out).unwrap_or_else(|e| panic!("{}: {e}", out.display()));
        let mut include = None;
        newest_include(&shaders, &mut include);
        let mut failed: Vec<String> = Vec::new();
        let mut jobs: Vec<(&Path, PathBuf, &'static str, Option<&'static str>)> = Vec::new();
        let mut embed_dxil: Vec<(PathBuf, String)> = Vec::new();
        for path in &files {
            let (Some(name), Some(kind)) = (
                path.file_stem().and_then(|s| s.to_str()),
                path.extension().and_then(|e| e.to_str()),
            ) else {
                continue;
            };
            if !matches!(
                kind,
                "hlsl" | "views" | "interface" | "cbvs" | "srvs" | "tsrvs" | "tuavs"
            ) {
                continue;
            }
            let Some(profile) = profile(name) else {
                failed.push(format!(
                    "{}: not named <16 hex digits>.<compute|pixel|vertex|mesh>.{kind}",
                    path.display()
                ));
                continue;
            };
            let from = modified(path);
            if kind != "hlsl" {
                let file_name = format!("{name}.{kind}");
                let to = out.join(&file_name);
                if modified(&to) < from
                    && let Err(e) = std::fs::copy(path, &to)
                {
                    failed.push(format!("{}: {e}", to.display()));
                    continue;
                }
                if let Err(e) = copy_if_newer(&to, &embedded_dir.join(&file_name)) {
                    failed.push(e);
                } else {
                    embedded_files.push(file_name);
                }
                continue;
            }
            let file_name = format!("{name}.dxil");
            let to = out.join(&file_name);
            let up_to_date =
                |to: &Path| modified(to).is_some_and(|made| Some(made) >= from && Some(made) >= include);
            if !up_to_date(&to) {
                jobs.push((path.as_path(), to.clone(), profile, None));
            }
            if std::fs::read_to_string(path).is_ok_and(|text| text.contains(SUN_LEAF_INCLUDE)) {
                let leaf = leaf_out.join(&file_name);
                if !up_to_date(&leaf) {
                    jobs.push((path.as_path(), leaf, profile, Some(SUN_LEAF_DEFINE)));
                }
                leaf_files.push(file_name.clone());
            }
            embed_dxil.push((to, file_name));
        }
        for path in &fast_sources {
            let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or_default();
            let Some(profile) = profile(name) else {
                failed.push(format!("{}: not named <16 hex digits>.<stage>.hlsl", path.display()));
                continue;
            };
            let file_name = format!("{name}.dxil");
            let to = fast_out.join(&file_name);
            let from = modified(path);
            if !modified(&to).is_some_and(|made| Some(made) >= from && Some(made) >= include) {
                jobs.push((path.as_path(), to, profile, None));
            }
            fast_files.push(file_name);
        }
        if !jobs.is_empty() {
            let compiler = dxc();
            // Keep large compute shaders (>150 KiB such as 191ecaed66eea3b1)
            // serialized so peak compiler RAM never stacks across parallel workers (#249).
            const HEAVY_SHADER_BYTES: u64 = 150 * 1024;
            let (serial_jobs, parallel_jobs_list): (Vec<_>, Vec<_>) = jobs
                .into_iter()
                .partition(|(from, ..)| std::fs::metadata(from).is_ok_and(|m| m.len() > HEAVY_SHADER_BYTES));
            for (from, to, profile, define) in serial_jobs {
                if let Err(e) = compile(&compiler, from, &to, profile, define) {
                    failed.push(e);
                }
            }
            if !parallel_jobs_list.is_empty() {
                let workers = parallel_jobs().min(parallel_jobs_list.len());
                let next = AtomicUsize::new(0);
                let compile_failed = Mutex::new(Vec::new());
                std::thread::scope(|scope| {
                    for _ in 0..workers {
                        scope.spawn(|| {
                            loop {
                                let index = next.fetch_add(1, Ordering::Relaxed);
                                let Some(&(from, ref to, profile, define)) = parallel_jobs_list.get(index) else {
                                    break;
                                };
                                if let Err(e) = compile(&compiler, from, to, profile, define) {
                                    compile_failed.lock().unwrap().push((index, e));
                                }
                            }
                        });
                    }
                });
                let mut compile_failed = compile_failed.into_inner().unwrap();
                compile_failed.sort_by_key(|(index, _)| *index);
                failed.extend(compile_failed.into_iter().map(|(_, e)| e));
            }
        }
        assert!(
            failed.is_empty(),
            "replacement shaders:\n{}",
            failed.join("\n")
        );
        for (to, file_name) in embed_dxil {
            if let Err(e) = copy_if_newer(&to, &embedded_dir.join(&file_name)) {
                failed.push(e);
            } else {
                embedded_files.push(file_name);
            }
        }
        for file_name in &leaf_files {
            if let Err(e) = copy_if_newer(&leaf_out.join(file_name), &leaf_embedded_dir.join(file_name)) {
                failed.push(e);
            }
        }
        for file_name in &fast_files {
            if let Err(e) = copy_if_newer(&fast_out.join(file_name), &fast_embedded_dir.join(file_name)) {
                failed.push(e);
            }
        }
        assert!(
            failed.is_empty(),
            "replacement shaders:\n{}",
            failed.join("\n")
        );
    }

    embedded_files.sort();
    embedded_files.dedup();
    let mut table = String::from("pub static EMBEDDED_SHADER_REPLACE: &[(&str, &[u8])] = &[\n");
    for name in &embedded_files {
        let _ = writeln!(
            table,
            "    ({name:?}, include_bytes!(concat!(env!(\"OUT_DIR\"), \"/shader-replace/{name}\"))),"
        );
    }
    table.push_str("];\n");
    table.push_str("pub static EMBEDDED_SUN_LEAF: &[(&str, &[u8])] = &[\n");
    for name in &leaf_files {
        let _ = writeln!(
            table,
            "    ({name:?}, include_bytes!(concat!(env!(\"OUT_DIR\"), \"/shader-replace-sun-leaf/{name}\"))),"
        );
    }
    table.push_str("];\n");
    table.push_str("pub static EMBEDDED_FAST: &[(&str, &[u8])] = &[\n");
    for name in &fast_files {
        let _ = writeln!(
            table,
            "    ({name:?}, include_bytes!(concat!(env!(\"OUT_DIR\"), \"/shader-replace-fast/{name}\"))),"
        );
    }
    table.push_str("];\n");
    let generated = cargo_out.join("embedded_shader_replace.rs");
    if std::fs::read_to_string(&generated).ok().as_deref() != Some(&table) {
        std::fs::write(&generated, table)
            .unwrap_or_else(|e| panic!("{}: {e}", generated.display()));
    }
}
