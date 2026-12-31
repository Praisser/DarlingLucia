use std::fs;
use std::path::Path;

struct CrashPattern {
    tokens: &'static [&'static str],
    explanation: &'static str,
}

const KNOWN_CRASHES: &[CrashPattern] = &[
    CrashPattern {
        tokens: &["23cf683", "2215c35", "2215da9", "29e0880"],
        explanation: "The game's 30 s watchdog ended the session after the GPU froze — lower graphics settings or update your GPU driver, then attach logs.",
    },
    CrashPattern {
        tokens: &["2237178", "2237320"],
        explanation: "A core title data archive appears missing or damaged — verify your local title files.",
    },
    CrashPattern {
        tokens: &["4da6315", "1ce6e13", "29defb1", "1330a44"],
        explanation: "A streamed or loaded game file appears damaged — verify your local game files.",
    },
    CrashPattern {
        tokens: &["56a2afd"],
        explanation: "Output resolution is too large for the menu surface — choose a smaller resolution.",
    },
    CrashPattern {
        tokens: &["7b5799"],
        explanation: "Long or particle shadows were toggled mid-world — change shadow settings from the launcher or main menu before loading in.",
    },
    CrashPattern {
        tokens: &["0x887a0005", "0x887a0007", "dxgi_error_device_removed", "dxgi_error_device_reset", "host gpu device removed"],
        explanation: "GPU device removed (TDR or VRAM exhaustion) — lower resolution/texture settings or raise NVIDIA Shader Cache to 1024-2048 MiB.",
    },
    CrashPattern {
        tokens: &["0x8007000e", "0x800705af", "e_outofmemory", "error_commitment_limit"],
        explanation: "Out of system RAM or Windows commit limit — close heavy background apps or increase your Windows page file.",
    },
];

pub fn explain_text(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    for pat in KNOWN_CRASHES {
        if pat.tokens.iter().any(|t| lower.contains(t)) {
            return Some(pat.explanation.to_string());
        }
    }
    None
}

/// Reads the tail of the session log on non-zero exit and returns a clear,
/// player-facing explanation when a known crash signature is present.
pub fn explain_session_log(log_path: &Path, exit_code: i32) -> Option<String> {
    if exit_code == 0 {
        return None;
    }
    let raw = fs::read_to_string(log_path).ok()?;
    let tail_start = raw.len().saturating_sub(16 * 1024);
    let tail = &raw[raw.ceil_char_boundary(tail_start)..];
    explain_text(tail)
}

#[cfg(test)]
mod tests {
    use super::explain_text;

    #[test]
    fn explains_watchdog_and_corrupt_files() {
        assert!(explain_text("exception at +0x23cf683").is_some_and(|s| s.contains("30 s watchdog")));
        assert!(explain_text("fault at 0x142237178").is_some_and(|s| s.contains("core title data archive")));
        assert!(explain_text("DXGI_ERROR_DEVICE_REMOVED 0x887A0005").is_some_and(|s| s.contains("GPU device removed")));
        assert!(explain_text("normal shutdown ok").is_none());
    }
}
