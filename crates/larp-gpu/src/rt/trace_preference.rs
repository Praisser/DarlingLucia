//! Build-flag preference for host ray-tracing acceleration structures (`LARP_RT_TRACE_PREF`,
//! default `FastBuildTops`).

use std::sync::OnceLock;

use super::{ALLOW_UPDATE, MINIMIZE_MEMORY, PERFORM_UPDATE, PREFER_FAST_BUILD, PREFER_FAST_TRACE};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Preference {
    Title,
    TopLevels,
    Static,
    FastBuildTops,
}

impl Preference {
    pub(super) fn from_setting(value: Option<&str>) -> Self {
        let off = |v: &str| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "no" | "false" | "title");
        match value.map(|v| v.trim().to_ascii_lowercase()) {
            Some(v) if off(v.as_str()) => Preference::Title,
            Some(v) if matches!(v.as_str(), "1" | "static" | "all") => Preference::Static,
            Some(v) if matches!(v.as_str(), "top" | "tops" | "top_levels") => Preference::TopLevels,
            _ => Preference::FastBuildTops,
        }
    }

    pub(super) fn get() -> Self {
        static ONCE: OnceLock<Preference> = OnceLock::new();
        *ONCE.get_or_init(|| {
            let value = std::env::var("LARP_RT_TRACE_PREF").ok();
            let preference = Preference::from_setting(value.as_deref());
            tracing::info!(
                ?preference,
                "host ray tracing: build preference (LARP_RT_TRACE_PREF=0|1|top|build)"
            );
            preference
        })
    }
}

pub(super) fn host_flags(top: bool, title: u32, preference: Preference) -> u32 {
    if preference == Preference::FastBuildTops && top {
        return (title & !PREFER_FAST_TRACE) | PREFER_FAST_BUILD;
    }
    let prefers = match preference {
        Preference::Title => false,
        Preference::TopLevels => top,
        Preference::Static => top || (title & ALLOW_UPDATE) == 0,
        Preference::FastBuildTops => (title & (ALLOW_UPDATE | PERFORM_UPDATE)) == 0,
    };
    if prefers {
        (title & !PREFER_FAST_BUILD) | PREFER_FAST_TRACE
    } else {
        title
    }
}

pub(super) fn with_memory(top: bool, flags: u32, minimize: bool) -> u32 {
    if minimize && !top && (flags & (ALLOW_UPDATE | PERFORM_UPDATE)) == 0 {
        flags | MINIMIZE_MEMORY
    } else {
        flags
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fast_build_tops_builds_top_fast_and_traces_static_bottom_fast() {
        let p = Preference::from_setting(Some(" build "));
        assert_eq!(p, Preference::FastBuildTops);
        assert_eq!(host_flags(true, PREFER_FAST_TRACE | ALLOW_UPDATE, p), PREFER_FAST_BUILD | ALLOW_UPDATE);
        assert_eq!(host_flags(true, 0, p), PREFER_FAST_BUILD);
        assert_eq!(host_flags(false, PREFER_FAST_BUILD, p), PREFER_FAST_TRACE);
        assert_eq!(host_flags(false, ALLOW_UPDATE | PREFER_FAST_BUILD, p), ALLOW_UPDATE | PREFER_FAST_BUILD);
        assert_eq!(host_flags(false, PERFORM_UPDATE, p), PERFORM_UPDATE);
    }

    #[test]
    fn default_preference_is_fast_build_tops_and_variants_parse() {
        assert_eq!(Preference::from_setting(None), Preference::FastBuildTops);
        assert_eq!(Preference::from_setting(Some("")), Preference::FastBuildTops);
        assert_eq!(Preference::from_setting(Some("Top")), Preference::TopLevels);
        assert_eq!(Preference::from_setting(Some("static")), Preference::Static);
        assert_eq!(Preference::from_setting(Some("0")), Preference::Title);
        assert_eq!(with_memory(false, PREFER_FAST_TRACE, true), PREFER_FAST_TRACE | MINIMIZE_MEMORY);
        assert_eq!(with_memory(true, PREFER_FAST_BUILD, true), PREFER_FAST_BUILD);
    }
}
