//! Buffer shader resource views by byte offset.
//!
//! `ID3D12Device::CreateShaderResourceView` places a buffer view by element
//! and, on Microsoft's runtime, takes none that ends past the buffer's
//! first 4 GiB: it removes the device (DXGI_ERROR_INVALID_CALL), with or
//! without the debug layer, for raw, typed and structured views alike
//! (measured on D3D12Core 10.0.26100.9278 and on the Agility SDK's
//! 1.620.2; a raw view ending at byte
//! 0xFFFFFFC0 is taken, one ending at 0xFFFFFFF0 is not; unordered access
//! views are not held to it; vkd3d-proton takes any). A view inside a
//! host copy longer than 4 GiB needs a byte offset; the buffers of pieces
//! (`crate::pieces`) are far shorter.
//!
//! `ID3D12Device15::TryCreateShaderResourceView` with
//! `D3D12_SRV_DIMENSION_BUFFER_BYTE_OFFSET` places the view by a 64-bit
//! byte offset and size (Microsoft's `D3D12RevisedCreateViews.md`), is
//! taken anywhere in the buffer, and answers a view it refuses with an
//! error in place of the removal. It needs the Agility SDK's runtime
//! (`apps/larp` names it to the loader) and a driver that reports
//! `D3D12_OPTIONS22.CreateByteOffsetViewsSupported`. Where the device has
//! it every buffer view is made that way; where it has not (vkd3d-proton),
//! by element as before.
//!
//! `LARP_BYTE_VIEWS=0` makes every buffer view by element, as on a device
//! without them, so a device removal that goes with this path can be told
//! from one that does not (a view ending past 4 GiB is then refused again).

use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;
use windows::core::{GUID, HRESULT, IUnknown, Interface};

/// `ID3D12Device15`.
const DEVICE15: GUID = GUID::from_u128(0x76cff76f_1e9b_4450_8cdc_34f1af788e5b);
/// `D3D12_FEATURE_D3D12_OPTIONS22`.
const OPTIONS22: D3D12_FEATURE = D3D12_FEATURE(65);
/// `D3D12_SRV_DIMENSION_BUFFER_BYTE_OFFSET`.
const BYTE_OFFSET: D3D12_SRV_DIMENSION = D3D12_SRV_DIMENSION(12);
/// Maximum byte end offset accepted for element-based SRVs by the runtime
/// (0xFFFF_FFC0 works, 0xFFFF_FFF0 fails and removes the device without byte-offset views).
const LIMIT: u64 = 0xFFFF_FFC0;

/// `D3D12_SHADER_RESOURCE_VIEW_DESC` with its `D3D12_BUFFER_SRV_BYTE_OFFSET`.
#[repr(C)]
struct Desc {
    format: DXGI_FORMAT,
    dimension: D3D12_SRV_DIMENSION,
    mapping: u32,
    offset: u64,
    size: u64,
    stride: u32,
    flags: D3D12_BUFFER_SRV_FLAGS,
}
const _: () = assert!(size_of::<Desc>() == size_of::<D3D12_SHADER_RESOURCE_VIEW_DESC>());

type TryCreate =
    unsafe extern "system" fn(*mut c_void, *mut c_void, *const Desc, D3D12_CPU_DESCRIPTOR_HANDLE) -> HRESULT;

/// The device as `ID3D12Device15`, with its `TryCreateShaderResourceView`.
struct ByOffset {
    device: IUnknown,
    create: TryCreate,
}
// SAFETY: a D3D12 device is free-threaded.
unsafe impl Send for ByOffset {}
// SAFETY: as above.
unsafe impl Sync for ByOffset {}

/// Whether the driver offers buffer views by byte offset (`D3D12_OPTIONS22`),
/// whatever `LARP_BYTE_VIEWS` says: distinguishes RDNA 2 from RDNA 3/4.
pub(crate) fn offered(device: &ID3D12Device) -> bool {
    let mut options = [0i32; 4];
    // SAFETY: writes `options` of the given size.
    let asked =
        unsafe { device.CheckFeatureSupport(OPTIONS22, options.as_mut_ptr().cast(), size_of_val(&options) as u32) };
    asked.is_ok() && options[1] != 0
}

/// Returns `Some(end)` when an element-based buffer view exceeds the 4 GiB runtime limit ([`LIMIT`]).
fn element_view_end(first_element: u64, num_elements: u32, element: u64) -> Option<u64> {
    if element == 0 {
        return None;
    }
    let end = first_element
        .saturating_add(u64::from(num_elements))
        .saturating_mul(element);
    (end > LIMIT).then_some(end)
}

/// Asked of the host device once, and said.
fn by_offset(device: &ID3D12Device) -> Option<&'static ByOffset> {
    static BY_OFFSET: OnceLock<Option<ByOffset>> = OnceLock::new();
    BY_OFFSET
        .get_or_init(|| {
            if std::env::var("LARP_BYTE_VIEWS").is_ok_and(|v| matches!(v.trim(), "0" | "off")) {
                tracing::info!(
                    "buffer views by byte offset: off (LARP_BYTE_VIEWS=0), every buffer view is made by element"
                );
                return None;
            }
            // `D3D12_FEATURE_DATA_D3D12_OPTIONS22`: BOOL ShaderExecutionReorderingActuallyReorders,
            // BOOL CreateByteOffsetViewsSupported, UINT Max1DDispatchSize, UINT Max1DDispatchMeshSize.
            let mut options = [0i32; 4];
            // SAFETY: writes `options` of the given size.
            let asked =
                unsafe { device.CheckFeatureSupport(OPTIONS22, options.as_mut_ptr().cast(), size_of_val(&options) as u32) };
            let supported = asked.is_ok() && options[1] != 0;
            let mut raw: *mut c_void = std::ptr::null_mut();
            // SAFETY: a live device; `raw` takes a reference of its own.
            let device15 = unsafe { device.query(&DEVICE15, &mut raw) }
                .ok()
                .ok()
                .filter(|()| !raw.is_null())
                // SAFETY: the reference `query` gave.
                .map(|()| unsafe { IUnknown::from_raw(raw) });
            tracing::info!(
                device15 = device15.is_some(),
                asked = ?asked.as_ref().err(),
                supported,
                "buffer views by byte offset (ID3D12Device15, D3D12_OPTIONS22): without them a view ending past a \
                 buffer's first 4 GiB is refused by Microsoft's runtime, which removes the device"
            );
            let device = device15.filter(|_| supported)?;
            // `ID3D12Device15` adds RegisterTrimNotificationCallback,
            // UnregisterTrimNotificationCallback and then
            // TryCreateShaderResourceView to `ID3D12Device14`'s methods.
            let index = size_of::<ID3D12Device14_Vtbl>() / size_of::<usize>() + 2;
            // SAFETY: a COM object's first word is its table of methods,
            // which for this interface has more than `index` entries.
            let create = unsafe { *(*device.as_raw().cast::<*const TryCreate>()).add(index) };
            Some(ByOffset { device, create })
        })
        .as_ref()
}

/// Builds a safe null-resource buffer SRV descriptor preserving `Format`,
/// `StructureByteStride`, and `Flags` while resetting `FirstElement = 0` and `NumElements = 1`.
fn safe_null_buffer_desc(desc: &D3D12_SHADER_RESOURCE_VIEW_DESC) -> D3D12_SHADER_RESOURCE_VIEW_DESC {
    // SAFETY: the caller's view is a buffer's.
    let view = unsafe { desc.Anonymous.Buffer };
    let mut safe_desc = *desc;
    safe_desc.Anonymous = D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
        Buffer: D3D12_BUFFER_SRV {
            FirstElement: 0,
            NumElements: 1,
            StructureByteStride: view.StructureByteStride,
            Flags: view.Flags,
        },
    };
    safe_desc
}

/// The buffer view `desc` (dimension BUFFER) of `buffer` into the slot `at`:
/// by byte offset where the device has it, else by element. `element` is the
/// bytes of one of its elements (4 for a raw view, the stride of a
/// structured one, the format's size of a typed one). A view the runtime
/// refuses writes a null buffer view, says so once, and returns `false`.
/// Per-frame `byteviews::srv` cache kill-switch (`LARP_BYTEVIEW_CACHE=0` disables).
#[inline(always)]
fn byteview_cache_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_BYTEVIEW_CACHE").as_deref() != Ok("0"))
}

const BYTEVIEW_CACHE_CAP: u32 = 4096;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct ByteViewKey {
    ptr: usize,
    offset: u64,
    size: u32,
    stride: u32,
    format: u32,
}

struct ByteViewCache {
    map: crate::host::FastMap<ByteViewKey, u32>,
    /// Strong COM refs kept until `reset_frame()` so no cached `ID3D12Resource*`
    /// pointer can be freed and ABA-reused within the same frame.
    kept: Vec<ID3D12Resource>,
    kept_ptrs: crate::host::FastSet<usize>,
    heap: Option<ID3D12DescriptorHeap>,
    cpu_base: usize,
    step: usize,
    next_slot: u32,
    cap: u32,
}

// SAFETY: `ID3D12DescriptorHeap` (CPU-only staging heap) is only accessed under the `CACHE` mutex.
unsafe impl Send for ByteViewCache {}

impl ByteViewCache {
    fn new(cap: u32) -> Self {
        Self {
            map: crate::host::FastMap::default(),
            kept: Vec::new(),
            kept_ptrs: crate::host::FastSet::default(),
            heap: None,
            cpu_base: 0,
            step: 0,
            next_slot: 0,
            cap,
        }
    }

    fn ensure_heap(&mut self, device: &ID3D12Device) -> bool {
        if self.heap.is_some() {
            return true;
        }
        // SAFETY: creating a CPU-only CBV/SRV/UAV staging heap of `self.cap` descriptors.
        let Ok(heap) = (unsafe {
            device.CreateDescriptorHeap::<ID3D12DescriptorHeap>(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: self.cap,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
                NodeMask: 0,
            })
        }) else {
            return false;
        };
        // SAFETY: valid heap created above.
        self.cpu_base = unsafe { heap.GetCPUDescriptorHandleForHeapStart().ptr };
        // SAFETY: valid device.
        self.step = unsafe { device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) } as usize;
        self.heap = Some(heap);
        true
    }

    #[inline]
    fn cpu(&self, slot: u32) -> D3D12_CPU_DESCRIPTOR_HANDLE {
        D3D12_CPU_DESCRIPTOR_HANDLE {
            ptr: self.cpu_base + slot as usize * self.step,
        }
    }

    #[inline]
    fn lookup(&self, key: &ByteViewKey) -> Option<u32> {
        self.map.get(key).copied()
    }

    #[inline]
    fn alloc_slot(&mut self) -> Option<u32> {
        if self.next_slot >= self.cap {
            return None;
        }
        let slot = self.next_slot;
        self.next_slot += 1;
        Some(slot)
    }

    #[inline]
    fn insert(&mut self, key: ByteViewKey, slot: u32, buffer: Option<&ID3D12Resource>) {
        if let Some(buf) = buffer
            && self.kept_ptrs.insert(key.ptr)
        {
            self.kept.push(buf.clone());
        }
        self.map.insert(key, slot);
    }

    fn reset(&mut self) {
        self.map.clear();
        self.kept.clear();
        self.kept_ptrs.clear();
        self.next_slot = 0;
    }
}

fn cache() -> &'static Mutex<ByteViewCache> {
    static CACHE: OnceLock<Mutex<ByteViewCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(ByteViewCache::new(BYTEVIEW_CACHE_CAP)))
}

/// Clears the per-frame `byteviews::srv` descriptor cache without freeing heap capacity.
pub(crate) fn reset_frame() {
    if !byteview_cache_enabled() {
        return;
    }
    cache().lock().unwrap_or_else(|e| e.into_inner()).reset();
}

pub(crate) fn srv(
    device: &ID3D12Device,
    buffer: &ID3D12Resource,
    desc: &D3D12_SHADER_RESOURCE_VIEW_DESC,
    element: u64,
    at: D3D12_CPU_DESCRIPTOR_HANDLE,
) -> bool {
    // SAFETY: the caller's view is a buffer's.
    let view = unsafe { desc.Anonymous.Buffer };
    let offset_bytes = view.FirstElement.saturating_mul(element);
    let size_bytes = u64::from(view.NumElements).saturating_mul(element);
    if byteview_cache_enabled() && element > 0 && size_bytes <= u64::from(u32::MAX) {
        let key = ByteViewKey {
            ptr: buffer.as_raw() as usize,
            offset: offset_bytes,
            size: size_bytes as u32,
            stride: view.StructureByteStride,
            format: desc.Format.0 as u32,
        };
        let mut guard = cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(slot) = guard.lookup(&key) {
            let src = guard.cpu(slot);
            drop(guard);
            // SAFETY: `src` is in our CPU-only staging heap and `at` is a live destination slot.
            unsafe {
                device.CopyDescriptorsSimple(1, at, src, D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
            }
            crate::shows::wrote(at, Some(buffer), "as a cached buffer view");
            return true;
        }
        if guard.ensure_heap(device)
            && let Some(slot) = guard.alloc_slot()
        {
            let src = guard.cpu(slot);
            drop(guard);
            if srv_uncached(device, buffer, desc, element, src) {
                cache().lock().unwrap_or_else(|e| e.into_inner()).insert(key, slot, Some(buffer));
                // SAFETY: `src` was just populated and `at` is a live destination slot.
                unsafe {
                    device.CopyDescriptorsSimple(1, at, src, D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
                }
                crate::shows::wrote(at, Some(buffer), "as a buffer view");
                return true;
            }
            // Refused view: fall through to write null view into `at`.
        }
    }
    srv_uncached(device, buffer, desc, element, at)
}

fn srv_uncached(
    device: &ID3D12Device,
    buffer: &ID3D12Resource,
    desc: &D3D12_SHADER_RESOURCE_VIEW_DESC,
    element: u64,
    at: D3D12_CPU_DESCRIPTOR_HANDLE,
) -> bool {
    let Some(by_offset) = by_offset(device).filter(|_| element > 0) else {
        // Without byte offset views (e.g. AMD RDNA 2), views ending past the buffer's
        // first 4 GiB are rejected by the runtime and fault/remove the device. Emit a null SRV
        // instead.
        // SAFETY: the caller's view is a buffer's.
        let view = unsafe { desc.Anonymous.Buffer };
        if let Some(end) = element_view_end(view.FirstElement, view.NumElements, element) {
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| {
                tracing::warn!(
                    end = format_args!("{end:#x}"),
                    first = view.FirstElement,
                    count = view.NumElements,
                    element,
                    "buffer view by element ending past 4 GiB (no byte offset views on this device): made null (said once)"
                );
            });
            let safe_desc = safe_null_buffer_desc(desc);
            // SAFETY: a null view of the same kind into a slot of a heap of ours.
            unsafe { device.CreateShaderResourceView(None, Some(&safe_desc), at) };
            crate::shows::wrote(at, None, "as a null buffer view");
            return false;
        }
        // SAFETY: a live buffer and a slot of a heap of ours.
        unsafe { device.CreateShaderResourceView(buffer, Some(desc), at) };
        crate::shows::wrote(at, Some(buffer), "as a buffer view");
        return true;
    };
    // SAFETY: the caller's view is a buffer's.
    let view = unsafe { desc.Anonymous.Buffer };
    let by_bytes = Desc {
        format: desc.Format,
        dimension: BYTE_OFFSET,
        mapping: desc.Shader4ComponentMapping,
        offset: view.FirstElement * element,
        size: u64::from(view.NumElements) * element,
        stride: view.StructureByteStride,
        flags: view.Flags,
    };
    // SAFETY: the device's own method, a live buffer, a slot of a heap of ours.
    let made = unsafe { (by_offset.create)(by_offset.device.as_raw(), buffer.as_raw(), &by_bytes, at) };
    if made.is_ok() {
        crate::shows::wrote(at, Some(buffer), "as a buffer view");
        return true;
    }
    static SAID: std::sync::Once = std::sync::Once::new();
    SAID.call_once(|| {
        tracing::warn!(
            error = %windows::core::Error::from(made),
            format = desc.Format.0,
            offset = format_args!("{:#x}", by_bytes.offset),
            size = format_args!("{:#x}", by_bytes.size),
            stride = by_bytes.stride,
            flags = by_bytes.flags.0,
            "buffer view by byte offset: refused, writing null view"
        );
    });
    let safe_desc = safe_null_buffer_desc(desc);
    // SAFETY: a slot of our heap; a null resource is allowed with a desc.
    unsafe { device.CreateShaderResourceView(None::<&ID3D12Resource>, Some(&safe_desc), at) };
    crate::shows::wrote(at, None, "null after refused byteview");
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn element_view_end_guards_4gib_limit() {
        assert_eq!(element_view_end(0, 1, 0), None);
        assert_eq!(element_view_end(0, 0x3FFF_FFF0, 4), None);
        assert_eq!(element_view_end(0, 0x3FFF_FFF1, 4), Some(0xFFFF_FFC4));
        assert_eq!(element_view_end(0x1_0000_0000, 1, 4), Some(0x4_0000_0004));
        assert_eq!(element_view_end(u64::MAX, 10, 16), Some(u64::MAX));
    }

    #[test]
    fn safe_null_buffer_desc_resets_range_and_preserves_kind() {
        let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT(41), // DXGI_FORMAT_R32_TYPELESS
            ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                Buffer: D3D12_BUFFER_SRV {
                    FirstElement: 0x1_0000_0000,
                    NumElements: 4096,
                    StructureByteStride: 16,
                    Flags: D3D12_BUFFER_SRV_FLAG_RAW,
                },
            },
        };
        let safe = safe_null_buffer_desc(&desc);
        assert_eq!(safe.Format, desc.Format);
        assert_eq!(safe.ViewDimension, desc.ViewDimension);
        assert_eq!(safe.Shader4ComponentMapping, desc.Shader4ComponentMapping);
        // SAFETY: buffer SRV union variant was initialized above.
        let buf = unsafe { safe.Anonymous.Buffer };
        assert_eq!(buf.FirstElement, 0);
        assert_eq!(buf.NumElements, 1);
        assert_eq!(buf.StructureByteStride, 16);
        assert_eq!(buf.Flags, D3D12_BUFFER_SRV_FLAG_RAW);
    }

    #[test]
    fn byteview_cache_dedups_identical_keys_and_resets_cleanly() {
        let mut c = ByteViewCache::new(16);
        let key = ByteViewKey {
            ptr: 0xDEAD_BEEF,
            offset: 4096,
            size: 1024,
            stride: 16,
            format: 41,
        };
        assert_eq!(c.lookup(&key), None);
        let slot0 = c.alloc_slot().expect("slot0");
        c.insert(key, slot0, None);
        assert_eq!(c.lookup(&key), Some(slot0));
        assert_eq!(c.next_slot, 1);

        let key2 = ByteViewKey { offset: 8192, ..key };
        let slot1 = c.alloc_slot().expect("slot1");
        c.insert(key2, slot1, None);
        assert_ne!(slot0, slot1);
        assert_eq!(c.lookup(&key), Some(slot0));
        assert_eq!(c.lookup(&key2), Some(slot1));

        let cap_before = c.map.capacity();
        c.reset();
        assert_eq!(c.next_slot, 0);
        assert_eq!(c.lookup(&key), None);
        assert_eq!(c.map.capacity(), cap_before);
    }
}
