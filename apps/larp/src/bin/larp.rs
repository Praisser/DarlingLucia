#[cfg(all(windows, not(feature = "diagnostics")))]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[cfg(all(windows, feature = "diagnostics"))]
#[global_allocator]
static GLOBAL: larp_gpu::Counting<mimalloc::MiMalloc> = larp_gpu::Counting(mimalloc::MiMalloc);

#[cfg(windows)]
const MI_OPTION_PURGE_DELAY: i32 = 15;
#[cfg(windows)]
const MI_OPTION_PAGE_COMMIT_ON_DEMAND: i32 = 40;

#[cfg(windows)]
unsafe extern "C" {
    // In the mimalloc library the `mimalloc` crate links (v3 enum ids).
    fn mi_option_set_default(option: i32, value: std::ffi::c_long);
    #[cfg(feature = "diagnostics")]
    fn mi_is_in_heap_region(p: *const std::ffi::c_void) -> bool;
}

fn main() -> anyhow::Result<()> {
    #[cfg(windows)]
    // SAFETY: updates mimalloc's default option table; `MIMALLOC_*` env vars still override.
    unsafe {
        mi_option_set_default(MI_OPTION_PURGE_DELAY, 200);
        mi_option_set_default(MI_OPTION_PAGE_COMMIT_ON_DEMAND, 1);
    }
    #[cfg(all(windows, feature = "diagnostics"))]
    // SAFETY: a query of an address, no access through it.
    larp_gpu::set_allocator_owns(|at| unsafe { mi_is_in_heap_region(at as *const std::ffi::c_void) });
    larp::run_cli()
}
