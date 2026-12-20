#[cfg(all(windows, target_arch = "x86_64"))]
std::arch::global_asm!(
    ".global larp_has_x86_64_v3",
    "larp_has_x86_64_v3:",
    "push rbx",
    "xor eax, eax",
    "cpuid",
    "cmp eax, 7",
    "jb 2f",
    "mov eax, 1",
    "xor ecx, ecx",
    "cpuid",
    // ECX: OSXSAVE (27), AVX (28), FMA (12), MOVBE (22)
    "mov edx, ecx",
    "and edx, 0x18401000",
    "cmp edx, 0x18401000",
    "jne 2f",
    // XGETBV(0): XMM (bit 1) + YMM (bit 2) state enabled by OS
    "xor ecx, ecx",
    "xgetbv",
    "and eax, 6",
    "cmp eax, 6",
    "jne 2f",
    // CPUID leaf 7, subleaf 0: EBX has BMI1 (3), AVX2 (5), BMI2 (8)
    "mov eax, 7",
    "xor ecx, ecx",
    "cpuid",
    "and ebx, 0x00000128",
    "cmp ebx, 0x00000128",
    "jne 2f",
    "mov eax, 1",
    "pop rbx",
    "ret",
    "2:",
    "xor eax, eax",
    "pop rbx",
    "ret",
);

#[cfg(all(windows, target_arch = "x86_64"))]
unsafe extern "C" {
    fn larp_has_x86_64_v3() -> u32;
}

/// Ensures the host CPU and OS support `x86-64-v3` (AVX2, FMA, BMI1/2, OSXSAVE)
/// before any Rust code using AVX2 instructions executes.
pub fn require_x86_64_v3() {
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        // SAFETY: pure CPUID + XGETBV probe using only basic x86-64 instructions.
        if unsafe { larp_has_x86_64_v3() } != 0 {
            return;
        }
        use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
        let title: Vec<u16> = "DarlingLucia - Unsupported CPU\0".encode_utf16().collect();
        let body: Vec<u16> = "This build requires an x86-64-v3 CPU with AVX2, FMA, BMI1, and BMI2 support (Intel Haswell / AMD Excavator or newer).\0"
            .encode_utf16()
            .collect();
        // SAFETY: null owner window with static null-terminated UTF-16 strings.
        unsafe {
            MessageBoxW(std::ptr::null_mut(), body.as_ptr(), title.as_ptr(), MB_OK | MB_ICONERROR);
        }
        std::process::exit(1);
    }
}
