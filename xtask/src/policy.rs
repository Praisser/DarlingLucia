//! Rule #1, statically: the repository only ever contains small text files
//! that we wrote. See docs/asset-policy.md.
//!
//! This is an allowlist, not a blocklist: a file passes only if its name is
//! on the list, it is not too big, it is text, and it does not smuggle data
//! inside text (long hex/base64 runs).

use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};

// Non-shader source files stay capped at 768 KiB (`larp-gpu/src/host.rs` is ~656 KiB);
// hand-written HLSL replacement shaders in `shaders/replace/` may reach 4 MiB.
const MAX_FILE_SIZE: usize = 768 * 1024;
const MAX_SHADER_REPLACE_SIZE: usize = 4 * 1024 * 1024;
const MAX_ENCODED_RUN: usize = 512;

const ALLOWED_EXTENSIONS: &[&str] = &[
    "rs", "toml", "md", "txt", "lock", "yml", "yaml", "json", "hlsl", "hlsli", "ps1", "cmd", "sh",
    "py", "c", "cpp", "h", "mk", "def", "views", "interface", "cbvs", "srvs", "tsrvs", "tuavs", "ini", "ftl", "cs", "xaml",
    "ts", "tsx", "js", "jsx", "css", "html", "svg", "nsi",
];
const ALLOWED_NAMES: &[&str] = &[
    ".gitignore",
    ".gitattributes",
    ".editorconfig",
    ".larp-root",
    ".victory-root",
    "1.portwatch",
    "pre-commit",
    "LICENSE",
    "LICENSE-MIT",
    "LICENSE-APACHE",
    "COPYING",
    "AUTHORS",
    "NOTICE",
    "bindings.ini",
];

/// Paths explicitly exempted, with a reason. Keep this empty if at all possible.
const EXCEPTIONS: &[(&str, &str)] = &[
    (
        "crates/larp-formats/src/bcpack-tables.bin",
        "the BCPack format's constant tables: nothing decodes without them and they cannot be derived (owner's decision, 2026-11-23; docs/asset-policy.md)",
    ),
    (
        "launcher-wpf/Fonts/Poppins-Regular.ttf",
        "SIL OFL 1.1 open-source Poppins font embedded by launcher-wpf/Build.ps1",
    ),
    (
        "launcher-wpf/Fonts/Poppins-SemiBold.ttf",
        "SIL OFL 1.1 open-source Poppins font embedded by launcher-wpf/Build.ps1",
    ),
    (
        "crates/larp-gpu/assets/fonts/Inter-Regular.ttf",
        "SIL OFL 1.1 Inter Regular subset (51.8 KB) for native D3D12 overlay",
    ),
    (
        "crates/larp-gpu/assets/fonts/Inter-SemiBold.ttf",
        "SIL OFL 1.1 Inter SemiBold subset (51.9 KB) for native D3D12 overlay",
    ),
    (
        "crates/larp-gpu/assets/fonts/JetBrainsMono-Regular.ttf",
        "SIL OFL 1.1 JetBrains Mono Regular subset (63.7 KB) for tabular D3D12 overlay numerals",
    ),
    (
        "launcher-tauri/public/backdrops/vice-twilight.jpg",
        "Original Figma launcher backdrop artwork compressed to JPEG (<=256 KiB)",
    ),
    (
        "launcher-tauri/public/backdrops/coastal-night.jpg",
        "Original Figma launcher backdrop artwork compressed to JPEG (<=256 KiB)",
    ),
    (
        "crates/larp-hle/assets/hot_hashes.bin",
        "Verified 128-bit BLAKE3 DirectStorage hot-hash manifest (948 KB) embedded via include_bytes!",
    ),
];

/// Signatures of formats that must never be committed.
const FORBIDDEN_MAGIC: &[(&[u8], &str)] = &[
    (b"MZ", "PE executable"),
    (b"DXBC", "shader container"),
    (b"DDS ", "DDS texture"),
    (b"RIFF", "RIFF (audio/video)"),
    (b"BC\xC0\xDE", "LLVM bitcode"),
    (b"Microsoft C/C++ MSF", "PDB"),
    (b"!<arch>", "library archive"),
    (b"PK\x03\x04", "zip"),
    (b"7z\xBC\xAF", "7-zip"),
    (b"MSCF", "cabinet"),
    (b"\xD0\xCF\x11\xE0", "MSI/OLE"),
];

fn cache_input(path: &str) -> bool {
    path.starts_with("crates/larp-shader/") || path.starts_with("shaders/replace/")
}

pub fn impact(root: &Path, base: &str) -> Result<()> {
    let mut largest = Vec::new();
    for path in list_files(root, false)? {
        if path.ends_with(".rs") && root.join(&path).is_file() {
            largest.push((std::fs::metadata(root.join(&path))?.len(), path));
        }
    }
    largest.sort_unstable_by(|a, b| b.cmp(a));
    println!("### Rust source headroom (limit {MAX_FILE_SIZE} bytes)");
    for (size, path) in largest.iter().take(10) {
        let left = (MAX_FILE_SIZE as u64).saturating_sub(*size);
        println!("- {path} — {size} bytes, {left} remaining");
    }
    let git = |args: &[&str]| -> Result<Option<Vec<String>>> {
        let result = Command::new("git").args(args).current_dir(root).output()?;
        Ok(result.status.success().then(|| String::from_utf8_lossy(&result.stdout)
            .split_terminator('\0').map(str::to_owned).collect()))
    };
    // Disable rename detection so moves out of either tree count as deletions.
    let changes = git(&["diff", "--name-only", "--no-renames", "-z", "--end-of-options", base, "--"])?;
    let new = git(&["ls-files", "--others", "--exclude-standard", "-z"])?;
    if let (Some(paths), Some(new)) = (changes, new) {
        let count = paths.iter().chain(&new).filter(|p| cache_input(p)).count();
        let impact = if count == 0 { "NONE" } else { "FULL" };
        println!("### Cache: {impact} ({count} changed shader inputs)");
    } else {
        println!("### Cache: UNKNOWN (comparison revision unavailable)");
    }
    Ok(())
}

pub fn verify_stage(runtime: &Path, bin: &Path, sdl: &Path) -> Result<()> {
    for (source, names) in [(runtime, &["DarlingLucia.exe", "victory.exe"][..]), (sdl, &["SDL3.dll"][..])] {
        let expected = std::fs::read(source).with_context(|| source.display().to_string())?;
        anyhow::ensure!(!expected.is_empty(), "empty release input {}", source.display());
        for name in names {
            let path = bin.join(name);
            let staged = std::fs::read(&path).with_context(|| path.display().to_string())?;
            anyhow::ensure!(staged == expected, "stale or inconsistent staged {name}");
        }
    }
    println!("Staged runtime, alias and SDL match release inputs");
    Ok(())
}

pub fn run(root: &Path, staged: bool) -> Result<()> {
    let files = list_files(root, staged)?;
    let mut violations = Vec::new();
    for path in &files {
        if EXCEPTIONS.iter().any(|(p, _)| p == path) {
            continue;
        }
        let content = if staged {
            let out = Command::new("git")
                .args(["show", &format!(":{path}")])
                .current_dir(root)
                .output()?;
            if !out.status.success() {
                continue; // deleted in the index
            }
            out.stdout
        } else {
            match std::fs::read(root.join(path)) {
                Ok(c) => c,
                Err(_) => continue,
            }
        };
        for problem in check(path, &content) {
            violations.push(format!("{path}: {problem}"));
        }
    }
    if violations.is_empty() {
        println!("asset policy: {} files ok", files.len());
        return Ok(());
    }
    for v in &violations {
        eprintln!("POLICY: {v}");
    }
    bail!(
        "{} asset-policy violation(s). Nothing from the game may be committed; \
         see docs/asset-policy.md",
        violations.len()
    )
}

fn list_files(root: &Path, staged: bool) -> Result<Vec<String>> {
    let git = |args: &[&str]| -> Result<Option<Vec<String>>> {
        let out = Command::new("git")
            .args(args)
            .current_dir(root)
            .output()
            .context("running git")?;
        if !out.status.success() {
            return Ok(None);
        }
        Ok(Some(
            out.stdout
                .split(|&b| b == 0)
                .filter(|s| !s.is_empty())
                .map(|s| String::from_utf8_lossy(s).replace('\\', "/"))
                .collect(),
        ))
    };
    if staged {
        return git(&[
            "diff",
            "--cached",
            "--name-only",
            "--diff-filter=ACMR",
            "-z",
        ])?
        .context("--staged needs a git repository");
    }
    if let Some(mut tracked) = git(&[
        "ls-files",
        "-z",
        "--cached",
        "--others",
        "--exclude-standard",
    ])? {
        tracked.sort();
        tracked.dedup();
        return Ok(tracked);
    }
    // Not a git repository: walk everything except build output.
    Ok(walkdir::WalkDir::new(root)
        .into_iter()
        .filter_entry(|e| !matches!(e.file_name().to_str(), Some("target" | ".git")))
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file())
        .filter_map(|e| {
            e.path()
                .strip_prefix(root)
                .ok()
                .map(|p| p.to_string_lossy().replace('\\', "/"))
        })
        .collect())
}

/// All problems with one file. Pure, for testing.
pub fn check(path: &str, content: &[u8]) -> Vec<String> {
    let mut problems = Vec::new();
    let name = path.rsplit('/').next().unwrap_or(path);
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    let allowed = ALLOWED_NAMES.contains(&name)
        || ext
            .as_deref()
            .is_some_and(|e| ALLOWED_EXTENSIONS.contains(&e));
    if !allowed {
        problems.push("file type not on the allowlist".to_owned());
    }
    let max_size = if path.starts_with("shaders/replace/") && ext.as_deref() == Some("hlsl") {
        MAX_SHADER_REPLACE_SIZE
    } else {
        MAX_FILE_SIZE
    };
    if content.len() > max_size || (ext.as_deref() == Some("rs") && content.len() == max_size) {
        problems.push(format!(
            "{} bytes reaches or exceeds the {max_size}-byte limit",
            content.len()
        ));
    }
    for (magic, what) in FORBIDDEN_MAGIC {
        if content.starts_with(magic) {
            problems.push(format!("looks like a {what}"));
        }
    }
    if content.contains(&0) {
        problems.push("binary content (NUL bytes)".to_owned());
    } else if !path.starts_with("third-party/") {
        if let Some(run) = longest_encoded_run(content)
            && run > MAX_ENCODED_RUN
        {
            problems.push(format!("{run}-character hex/base64 run (embedded data?)"));
        } else {
            let digits = longest_hex_literal_run(content);
            if digits > MAX_ENCODED_RUN {
                problems.push(format!(
                    "{digits} hex digits in one run of \\x/0x literals (embedded data?)"
                ));
            }
        }
        if let Ok(text) = std::str::from_utf8(content) {
            problems.extend(clean_room_text_problems(text));
        }
    }
    problems
}

#[derive(Clone, Copy)]
enum Boundary {
    Any,
    AsciiAlnum,
    AsciiDigit,
}

fn contains_bounded(haystack: &str, needle: &str, boundary: Boundary) -> bool {
    let bytes = haystack.as_bytes();
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(needle) {
        let abs = start + pos;
        let end = abs + needle.len();
        let before_ok = match boundary {
            Boundary::Any => true,
            Boundary::AsciiAlnum => abs == 0 || !bytes[abs - 1].is_ascii_alphanumeric(),
            Boundary::AsciiDigit => abs == 0 || !bytes[abs - 1].is_ascii_digit(),
        };
        let after_ok = match boundary {
            Boundary::Any => true,
            Boundary::AsciiAlnum => end >= bytes.len() || !bytes[end].is_ascii_alphanumeric(),
            Boundary::AsciiDigit => end >= bytes.len() || !bytes[end].is_ascii_digit(),
        };
        if before_ok && after_ok {
            return true;
        }
        start = abs + 1;
    }
    false
}

/// Checks text files for hardcoded retail executable filenames, title IDs,
/// build versions, or retail title/publisher identifiers.
fn clean_room_text_problems(text: &str) -> Vec<String> {
    // Fragments are joined at runtime so this source file never embeds contiguous
    // retail identifiers itself.
    const RULES: &[(&[&str], Boundary, &str)] = &[
        (&["game", "_scarlett_", "master"], Boundary::Any, "hardcoded retail executable filename"),
        (&["7952", "987a"], Boundary::Any, "hardcoded retail title ID"),
        (&["grand ", "theft ", "auto"], Boundary::Any, "retail title name"),
        (&["rockstar", " games"], Boundary::Any, "retail publisher name"),
        (&["gta", "6"], Boundary::AsciiAlnum, "retail title identifier"),
        (&["gta", " 6"], Boundary::AsciiAlnum, "retail title identifier"),
        (&["gta", " vi"], Boundary::AsciiAlnum, "retail title identifier"),
        (&["1.0.2.", "1"], Boundary::AsciiDigit, "hardcoded retail build version"),
        (&["leon", "ida"], Boundary::AsciiAlnum, "retail location name"),
        (&["vice ", "city"], Boundary::AsciiAlnum, "retail location name"),
        (&["supply your ", "own"], Boundary::Any, "non-clean-room wording"),
        (&["your own ", "copy"], Boundary::Any, "non-clean-room wording"),
        (&["user's ", "dump"], Boundary::Any, "non-clean-room dump wording"),
        (&["your ", "dump"], Boundary::Any, "non-clean-room dump wording"),
        (&["game ", "dump"], Boundary::Any, "non-clean-room dump wording"),
        (&["title ", "dump"], Boundary::Any, "non-clean-room dump wording"),
        (&["appdata", "0.rpf"], Boundary::Any, "retail archive filename"),
        (&["ttdb_", "graphics"], Boundary::Any, "retail asset filename"),
        (&["story000", "_restofworld"], Boundary::Any, "retail archive filename"),
        (&["c:\\path\\", "to\\"], Boundary::Any, "placeholder Windows path"),
    ];
    let lower = text.to_ascii_lowercase();
    let mut problems = Vec::new();
    for (parts, boundary, reason) in RULES {
        let needle: String = parts.concat();
        if contains_bounded(&lower, &needle, *boundary) {
            problems.push(format!("clean-room policy violation: {reason}"));
        }
    }
    problems
}

/// Longest run of characters that could be hex or base64 payload.
fn longest_encoded_run(content: &[u8]) -> Option<usize> {
    let is_payload = |b: &u8| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=');
    content.split(|b| !is_payload(b)).map(<[u8]>::len).max()
}

/// Most hex digits in `\xNN` escapes or `0x` literals with only commas,
/// whitespace or backslashes between them: a byte string or `xxd -i` array,
/// which `longest_encoded_run` sees as many 3- or 4-character runs.
/// shortcut: decimal arrays (`[77, 90, ...]`) still pass, add a literal count if one shows up.
fn longest_hex_literal_run(content: &[u8]) -> usize {
    let (mut i, mut run, mut longest) = (0, 0, 0);
    while i < content.len() {
        match &content[i..] {
            [b'\\' | b'0', b'x' | b'X', rest @ ..] => {
                let len = rest
                    .iter()
                    .take_while(|b| b.is_ascii_hexdigit() || **b == b'_')
                    .count();
                run += rest[..len].iter().filter(|b| b.is_ascii_hexdigit()).count();
                longest = longest.max(run);
                // Skip a type suffix such as `u8` or `u32`.
                let suffix = rest[len..]
                    .iter()
                    .take_while(|b| b.is_ascii_alphanumeric())
                    .count();
                i += 2 + len + suffix;
            }
            [b, ..] if matches!(b, b',' | b'\\') || b.is_ascii_whitespace() => i += 1,
            _ => {
                run = 0;
                i += 1;
            }
        }
    }
    longest
}

#[cfg(test)]
mod tests {
    use super::check;

    /// Enforces the policy wherever tests run, even in clones without the hook.
    #[test]
    fn repository_passes_policy() {
        super::run(&crate::workspace_root(), false).unwrap();
    }

    #[test]
    fn release_staging_rejects_missing_and_stale_files() {
        let root = std::env::temp_dir().join(format!("stage-policy-{}", std::process::id()));
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let runtime = root.join("runtime");
        let sdl = root.join("sdl");
        std::fs::write(&runtime, b"fresh").unwrap();
        std::fs::write(&sdl, b"companion").unwrap();
        std::fs::copy(&runtime, bin.join("DarlingLucia.exe")).unwrap();
        std::fs::copy(&sdl, bin.join("SDL3.dll")).unwrap();
        assert!(super::verify_stage(&runtime, &bin, &sdl).is_err());
        std::fs::write(bin.join("victory.exe"), b"stale").unwrap();
        assert!(super::verify_stage(&runtime, &bin, &sdl).is_err());
        std::fs::copy(&runtime, bin.join("victory.exe")).unwrap();
        super::verify_stage(&runtime, &bin, &sdl).unwrap();
        std::fs::write(bin.join("SDL3.dll"), b"").unwrap();
        assert!(super::verify_stage(&runtime, &bin, &sdl).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn cache_impact_and_source_size_boundaries() {
        assert!(super::cache_input("crates/larp-shader/src/lib.rs"));
        assert!(super::cache_input("shaders/replace/example.hlsl"));
        assert!(!super::cache_input("crates/larp-gpu/src/host.rs"));
        assert!(!super::cache_input("shaders/replacements/example.hlsl"));
        let bytes = vec![b' '; super::MAX_FILE_SIZE];
        assert!(!check("src/file.rs", &bytes).is_empty());
        assert!(check("src/file.rs", &bytes[1..]).is_empty());
    }

    #[test]
    fn accepts_source() {
        assert!(check("crates/x/src/lib.rs", b"fn main() {}\n").is_empty());
        assert!(check(".gitignore", b"/target/\n").is_empty());
        assert!(check(".githooks/pre-commit", b"#!/bin/sh\n").is_empty());
    }

    #[test]
    fn rejects_game_like_files() {
        assert!(!check("assets/tex.dds", b"DDS \x7c\0\0\0").is_empty());
        assert!(
            !check("notes.txt", b"MZ\x90\0").is_empty(),
            "magic wins over extension"
        );
        assert!(
            !check("data.bin", b"hello").is_empty(),
            "extension not allowed"
        );
        assert!(
            !check("a.rs", &vec![b'x'; 800 * 1024]).is_empty(),
            "too big"
        );
        assert!(
            !check(
                "a.rs",
                &(0..800 * 1024).map(|i| b'a' + (i % 13) as u8).collect::<Vec<u8>>()
            )
            .is_empty(),
            "exceeds 768 KiB"
        );
        assert!(check(".larp-root", b"").is_empty());
        assert!(check("apps/larp/agility-gnu.def", b"EXPORTS\n").is_empty());
    }

    #[test]
    fn rejects_data_smuggled_into_text() {
        let blob = format!("const DATA: &str = \"{}\";", "A1".repeat(400));
        assert!(!check("src/blob.rs", blob.as_bytes()).is_empty());
    }

    /// Synthetic bytes, never game data.
    fn synthetic(n: u32) -> impl Iterator<Item = u32> {
        (0..n).map(|i| (i * 37 + 11) % 256)
    }

    #[test]
    fn rejects_data_smuggled_as_an_escaped_byte_string() {
        // 4096 bytes as one unbroken `\xNN` hex run, the shape a byte-string
        // literal of copied data takes.
        let esc: String = synthetic(4096).map(|b| format!("\\x{b:02x}")).collect();
        let src = format!("pub const DATA: &[u8] = b\"{esc}\";\n");
        assert!(
            !check("src/data.rs", src.as_bytes()).is_empty(),
            "{} bytes of \\x-escaped hex passed",
            src.len()
        );
    }

    #[test]
    fn rejects_data_smuggled_as_a_hex_byte_array() {
        // `xxd -i` style: 4096 bytes as hex literals.
        let lits: Vec<String> = synthetic(4096).map(|b| format!("0x{b:02x}")).collect();
        let src = format!("pub const DATA: [u8; 4096] = [{}];\n", lits.join(", "));
        assert!(
            !check("src/data.rs", src.as_bytes()).is_empty(),
            "{} bytes of hex array passed",
            src.len()
        );
        // A short constant table, like the 16-entry ones in the tree, stays legal.
        let table: Vec<String> = synthetic(16).map(|w| format!("0x{w:08x}_u32")).collect();
        let src = format!(
            "const T: [u32; 16] = [\n    {},\n];\n",
            table.join(",\n    ")
        );
        assert!(check("src/table.rs", src.as_bytes()).is_empty());
    }

    #[test]
    fn rejects_hardcoded_title_identifiers_and_versions() {
        let exe_sample = ["exe = \"", "game", "_scarlett_", "master", ".exe\""].concat();
        assert!(!check("src/play.rs", exe_sample.as_bytes()).is_empty());

        let tid_sample = ["data/", "7952", "987A", "/saves"].concat();
        assert!(!check("README.md", tid_sample.as_bytes()).is_empty());

        let name_sample = ["For ", "Grand ", "Theft ", "Auto"].concat();
        assert!(!check("README.md", name_sample.as_bytes()).is_empty());

        let pub_sample = ["By ", "Rockstar", " Games"].concat();
        assert!(!check("README.md", pub_sample.as_bytes()).is_empty());

        for bad in [
            ["See ", "GTA", "6"].concat(),
            ["See ", "gta", " 6", "!"].concat(),
            ["See ", "GTA", " VI", "."].concat(),
            ["build ", "1.0.2.", "1", " only"].concat(),
            ["supply your ", "own files"].concat(),
            ["user's ", "dump"].concat(),
            ["In ", "Leon", "ida"].concat(),
        ] {
            assert!(!check("docs/note.md", bad.as_bytes()).is_empty(), "expected reject: {bad}");
        }

        // Bounded checks must allow longer unrelated numbers/words.
        for ok in [
            "version 11.0.2.10 supported\n",
            "symbol digta6x helper\n",
            "parse MicrosoftGame.config Executable Name\n",
        ] {
            assert!(check("docs/note.md", ok.as_bytes()).is_empty(), "unexpected reject: {ok}");
        }
    }
}
