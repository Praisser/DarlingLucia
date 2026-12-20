mod cpu_guard;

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

#[cfg(windows)]
fn mimalloc_purge_delay_ms() -> std::ffi::c_long {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut mem = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: `dwLength` initialized to struct size.
    if unsafe { GlobalMemoryStatusEx(&mut mem) } != 0
        && mem.ullTotalPhys <= 16u64 * 1024 * 1024 * 1024
    {
        10
    } else {
        200
    }
}

fn main() -> anyhow::Result<()> {
    cpu_guard::require_x86_64_v3();
    #[cfg(windows)]
    // SAFETY: updates mimalloc's default option table; `MIMALLOC_*` env vars still override.
    unsafe {
        mi_option_set_default(MI_OPTION_PURGE_DELAY, mimalloc_purge_delay_ms());
        mi_option_set_default(MI_OPTION_PAGE_COMMIT_ON_DEMAND, 1);
    }
    #[cfg(all(windows, feature = "diagnostics"))]
    // SAFETY: a query of an address, no access through it.
    larp_gpu::set_allocator_owns(|at| unsafe { mi_is_in_heap_region(at as *const std::ffi::c_void) });
    larp::run_cli()
}
