//! Wave 10 uses the existing per-list query heaps and completed-flight readback.
use std::sync::OnceLock;
#[derive(Clone, Copy)]
pub(crate) struct Options {
    pub passes: bool,
    pub rt: bool,
    pub barriers: bool,
    pub transfers: bool,
    pub queues: bool,
    pub dlss: bool,
}
impl Options {
    pub(crate) fn active(self) -> bool {
        self.passes || self.rt || self.barriers || self.transfers || self.queues || self.dlss
    }
}
pub(crate) fn options() -> Options {
    static CFG: OnceLock<Options> = OnceLock::new();
    *CFG.get_or_init(|| {
        Options {
            passes: super::enabled() && super::switch("LARP_WAVE10_PASSES", true),
            rt: super::enabled() && super::switch("LARP_WAVE10_RT", true),
            barriers: super::enabled() && super::switch("LARP_WAVE10_BARRIERS", true),
            transfers: super::enabled() && super::switch("LARP_WAVE10_TRANSFERS", true),
            queues: super::enabled() && super::switch("LARP_WAVE10_QUEUES", true),
            dlss: super::enabled() && super::switch("LARP_WAVE10_DLSS", true),
        }
    })
}
pub(crate) fn report(report_frames: u64) {
    let Options {
        passes,
        rt,
        barriers,
        transfers,
        queues,
        dlss,
    } = options();
    if options().active() {
        tracing::info!(
            report_frames,
            passes,
            rt,
            barriers,
            transfers,
            queues,
            dlss,
            "wave10 detail:"
        );
    }
}
pub(crate) fn sample(frame: u64) -> bool {
    if crate::neon::options()[0] { frame % 32 == 3 || crate::neon::active() } else { frame % 8 == 3 }
}
pub(crate) fn structure(top: bool, update: bool) -> &'static str {
    match (top, update) {
        (true, true) => "w10 TLAS update",
        (true, false) => "w10 TLAS build",
        (false, true) => "w10 BLAS update",
        (false, false) => "w10 BLAS build",
    }
}
pub(crate) fn group(s: &str) -> usize {
    match s {
        "w10 BLAS build" => 0,
        "w10 BLAS update" => 1,
        "w10 TLAS build" => 2,
        "w10 TLAS update" => 3,
        "w10 barrier" => 4,
        "w10 buffer" => 5,
        "w10 texture" => 6,
        "w10 resource" => 7,
        "w10 resolve" => 8,
        "w10 DLSS inputs" => 9,
        "layer: DLSS upscaling" => 10,
        "w10 DLSS post" => 11,
        "layer: NIS sharpening of DLSS's picture" => 12,
        "w10 draws" | "draws" => 13,
        "w10 dispatch" | "dispatches" => 14,
        "layer: position copies for the builds" => 15,
        "layer: ray-tracing structure builds" => 16,
        _ if s.starts_with("draws: ") => 13,
        _ if s.starts_with("w10 compute ") => 14,
        _ if s.starts_with("layer:") && (s.contains("cop") || s.contains("upload")) => 17,
        _ => 18,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn groups_are_distinct() {
        assert_eq!(
            [
                structure(false, false),
                structure(false, true),
                structure(true, false),
                structure(true, true)
            ]
            .map(group),
            [0, 1, 2, 3]
        );
    }
    #[test]
    fn sampling() {
        assert_eq!((0..800).filter(|&f| sample(f)).count(), 100);
    }
    #[test]
    fn classification() {
        assert_eq!(group("draws: vertex + pixel"), 13);
        assert_eq!(group("layer: texture uploads"), 17);
        assert_eq!(group("layer: DLSS upscaling"), 10);
        assert_eq!(group("unknown"), 18);
    }
}
