//! Lookahead prefetch stub for the RT collector loop (`LARP_RT_COLLECTOR_PREFETCH`, default ON).
//!
//! Verified on retail build `b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93`:
//! inserts `prefetcht0 [rdi + r14*8 + 96]` ahead of each record load at `0x0326_2703`.

const SELECT_RVA: usize = 0x0326_26dd;
const INDEX_RVA: usize = 0x0326_26fb;
const SITE: usize = 0x0326_2703;
const INDEX_LOAD: [u8; 8] = [0x4c, 0x8d, 0x34, 0x52, 0x4a, 0x8b, 0x0c, 0xf7];
const LOOKAHEAD: usize = 4;
const RECORD_BYTES: usize = 24;

const COUNTS: [u8; 16] = [
    0x8b, 0xae, 0xac, 0, 0, 0,
    0x44, 0x8b, 0xbe, 0x9c, 0, 0, 0,
    0x41, 0x01, 0xef,
];
const SELECT: [u8; 30] = [
    0x31, 0xc0, 0x41, 0x39, 0xed, 0x89, 0xe9, 0x44, 0x89, 0xea, 0x0f, 0x92, 0xc0, 0x41, 0x0f, 0x42,
    0xca, 0xc1, 0xe0, 0x04, 0x29, 0xca, 0x48, 0x8b, 0xbc, 0x06, 0xa0, 0, 0, 0,
];
const ADVANCE: [u8; 12] = [
    0x41, 0xff, 0xc5,
    0x45, 0x39, 0xfd,
    0x0f, 0x85, 0xd6, 0xfd, 0xff, 0xff,
];
const ORIGINAL: [u8; 11] = [
    0x48, 0x89, 0x8c, 0x24, 0xa0, 0, 0, 0,
    0x48, 0x85, 0xc9,
];

core::arch::global_asm!(
    r"
    .text
    .globl larp_rt_collector_prefetch_begin
    .globl larp_rt_collector_prefetch_end
larp_rt_collector_prefetch_begin:
    mov [rsp + 0xa8], rcx
    mov ecx, r15d
    sub ecx, ebp
    test eax, eax
    cmovne ecx, ebp
    sub ecx, edx
    jbe 2f
    cmp ecx, {lookahead}
    jbe 2f
    prefetcht0 [rdi + r14*8 + {lookahead_bytes}]
2:
    mov rcx, [rsp + 0xa8]
    test rcx, rcx
    ret
larp_rt_collector_prefetch_end:
    ",
    lookahead = const LOOKAHEAD,
    lookahead_bytes = const LOOKAHEAD * RECORD_BYTES,
);

unsafe extern "C" {
    static larp_rt_collector_prefetch_begin: u8;
    static larp_rt_collector_prefetch_end: u8;
}

fn stub() -> &'static [u8] {
    let begin = &raw const larp_rt_collector_prefetch_begin;
    let end = &raw const larp_rt_collector_prefetch_end;
    unsafe { std::slice::from_raw_parts(begin, end.addr() - begin.addr()) }
}

fn verify_loop(base: usize, info: &larp_pe::ImageInfo) -> Result<(), String> {
    let guards: [(usize, &[u8]); 5] = [
        (0x0326_25eb, &COUNTS),
        (SELECT_RVA, &SELECT),
        (INDEX_RVA, &INDEX_LOAD),
        (SITE, &ORIGINAL),
        (0x0326_28fb, &ADVANCE),
    ];
    for (rva, expected) in guards {
        if !info.sections.iter().any(|section| {
            section.characteristics & 0x2000_0000 != 0
                && rva >= section.rva as usize
                && rva + expected.len() <= section.rva as usize + section.virtual_size as usize
        }) {
            return Err(format!("guard at {rva:#x} outside executable image"));
        }
        let actual = unsafe { std::slice::from_raw_parts((base + rva) as *const u8, expected.len()) };
        if actual != expected {
            return Err(format!("loop bytes changed at {rva:#x}"));
        }
    }
    let mut spans = [(SELECT_RVA as u64, (SITE + ORIGINAL.len()) as u64, None)];
    super::verify_image_spans(base, info, &mut spans)
}

pub(super) fn install(base: usize, info: &larp_pe::ImageInfo) {
    if let Err(e) = verify_loop(base, info) {
        tracing::warn!("title_opt: RT collector prefetch skipped: {e}");
        return;
    }
    match unsafe { larp_loader::call_stub(base + SITE, &ORIGINAL, stub()) } {
        Ok(()) => tracing::info!(
            lookahead = LOOKAHEAD,
            "title_opt: RT collector prefetch active (LARP_RT_COLLECTOR_PREFETCH=1)"
        ),
        Err(e) => tracing::warn!("title_opt: RT collector prefetch skipped: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stub_is_nonempty_and_ends_with_ret() {
        let bytes = stub();
        assert!(bytes.len() >= 16);
        assert_eq!(bytes.last().copied(), Some(0xC3));
    }
}
