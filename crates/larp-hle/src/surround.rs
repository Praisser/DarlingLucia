//! All speakers of an output with more than two channels (`LARP_ALL_SPEAKERS`, on unless `0`).
//!
//! The title opens its playback device in one function, and tells it whether the player wears
//! headphones: two channels then, mixed for ears. It says so when any output of the PC is a pair of
//! headphones or a headset, whichever one it plays on, so that a receiver or a television with 5.1
//! speakers plays two channels while a headset is plugged in. Here the output itself is asked: where Windows mixes
//! more than two channels for it and it is no headphones, headset or pad, the function is told that
//! it is not headphones. Every other output gets the title's own answer.

use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};

use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::Audio::{IAudioClient, IMMDevice};
use windows::Win32::System::Com::{CLSCTX_ALL, STGM_READ};
use windows::core::{GUID, Interface as _};

const BUILD: &str = "b99f876b74d4a77f";
/// `init(manager, device, headphones, changed, config) -> 1` when it plays.
const INIT: usize = 0x1E7_F580;
/// push rbp, r15, r14, r13, r12, rsi, rdi, rbx.
const ENTRY: [u8; 12] = [0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53];

/// `PKEY_AudioEndpoint_FormFactor`.
const FORM_FACTOR: PROPERTYKEY =
    PROPERTYKEY { fmtid: GUID::from_u128(0x1da5d803_d492_4edd_8c23_e0c0ffee7f0e), pid: 0 };

type Init = unsafe extern "system" fn(*mut c_void, *mut c_void, u32, u32, *const c_void) -> u32;

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);

/// What the title is told of an output: `headphones` is its own answer, `form` the device's form
/// factor (3 headphones, 5 headset), `channels` those Windows mixes. Four channels is a pad's
/// output (two speakers and two motors), or old speakers: left alone.
fn told(headphones: u32, form: Option<u32>, channels: u16) -> u32 {
    let speakers = channels > 4 && !matches!(form, Some(3 | 5));
    if headphones & 0xFF != 0 && speakers { 0 } else { headphones }
}

/// The form factor and the mixed channels of a device.
///
/// # Safety
/// `device` is a live `IMMDevice`, and COM is up on this thread.
unsafe fn output(device: &IMMDevice) -> windows::core::Result<(Option<u32>, u16)> {
    // SAFETY: calls on a live device; the format is the callee's to free.
    unsafe {
        let form = device
            .OpenPropertyStore(STGM_READ)
            .and_then(|s| s.GetValue(&FORM_FACTOR))
            .ok()
            .and_then(|v| u32::try_from(&v).ok());
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        let format = client.GetMixFormat()?;
        if format.is_null() {
            return Ok((form, 0));
        }
        let channels = (&raw const (*format).nChannels).read_unaligned();
        crate::modules::gameinput::haptics::free_com(format.cast());
        Ok((form, channels))
    }
}

unsafe extern "system" fn init(
    manager: *mut c_void,
    device: *mut c_void,
    headphones: u32,
    changed: u32,
    config: *const c_void,
) -> u32 {
    let mut tell = headphones;
    // SAFETY: the title's device, which it holds over this call.
    if headphones & 0xFF != 0
        && let Some(device) = unsafe { IMMDevice::from_raw_borrowed(&device) }
    {
        // SAFETY: as above, on the title's thread, which made the device.
        match unsafe { output(device) } {
            Ok((form, channels)) => {
                tell = told(headphones, form, channels);
                if tell != headphones {
                    tracing::info!(
                        channels,
                        "audio output: taken for headphones by the title; it is told otherwise, so that all speakers \
                         play (LARP_ALL_SPEAKERS=0: the title's choice)"
                    );
                }
            }
            Err(e) => tracing::debug!(%e, "audio output: not read"),
        }
    }
    // SAFETY: set before the hook can run; the title's own function and arguments.
    let original: Init = unsafe { std::mem::transmute(ORIGINAL.load(Ordering::Acquire)) };
    // SAFETY: as above.
    unsafe { original(manager, device, tell, changed, config) }
}

/// Puts the hook in place for the known build.
///
/// # Safety
/// The title of hash `blake3_hex` is mapped at `base`, and none of its code runs yet.
pub unsafe fn install(blake3_hex: &str, base: usize) {
    let off = std::env::var("LARP_ALL_SPEAKERS")
        .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"));
    if off || !blake3_hex.to_ascii_lowercase().starts_with(BUILD) {
        return;
    }
    // SAFETY: the function's start in this very image, whole instructions without a relative
    // operand; `detour` checks the bytes.
    if let Err(e) =
        unsafe { larp_loader::detour(base + INIT, &ENTRY, &[], init as *const () as usize, &ORIGINAL) }
    {
        tracing::warn!("hook: the playback device's start is not watched: {e}");
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_an_output_of_more_than_four_channels_that_nobody_wears_is_told_otherwise() {
        for (headphones, form, channels, expected) in [
            (1, Some(9), 6, 0),
            (1, Some(1), 8, 0),
            (1, None, 6, 0),
            (1, Some(3), 8, 1),
            (1, Some(5), 6, 1),
            (1, Some(9), 2, 1),
            (1, Some(1), 4, 1),
            (0, Some(9), 6, 0),
            (0, Some(3), 2, 0),
        ] {
            assert_eq!(super::told(headphones, form, channels), expected, "{form:?} {channels}");
        }
    }
}
