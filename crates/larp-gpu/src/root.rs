//! Root signatures.
//!
//! Serializing goes to the host's `D3D12SerializeRootSignature` (or its
//! versioned form): the description is laid out as on PC, and the blob it
//! returns works as the console's, whose two methods sit in the same slots.
//! The console's own flags (bit 24 and up) are dropped first.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::ffi::{CStr, c_void};
use std::sync::OnceLock;

use crate::object::{
    self, E_INVALIDARG, E_NOTIMPL, HRESULT, Iid, Object, ROOT_SIGNATURE, Table, This, guid,
};
use crate::resource::PAGEABLE_IIDS;

const ROOT_SIGNATURE_IIDS: [Iid; 3] = [
    guid(
        0xc54a6b66,
        0x72df,
        0x4ee8,
        [0x8b, 0xe5, 0xa9, 0x46, 0xa1, 0x42, 0x92, 0x14],
    ),
    PAGEABLE_IIDS[1],
    PAGEABLE_IIDS[2],
];

const CONSOLE_FLAGS: u32 = 0xff00_0000;
/// `CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED | SAMPLER_HEAP_DIRECTLY_INDEXED` (0x400 | 0x800).
/// Older Windows 10 `d3d12.dll` runtimes reject these bits during serialization even
/// when the GPU driver supports SM 6.6 dynamic resources.
const NEWER_HOST_FLAGS: u32 = 0x0000_0c00;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Desc {
    parameter_count: u32,
    parameters: *const c_void,
    sampler_count: u32,
    samplers: *const c_void,
    flags: u32,
}

/// Every version's description starts with the fields of [`Desc`].
#[repr(C)]
#[derive(Clone, Copy)]
pub struct VersionedDesc {
    version: u32,
    desc: Desc,
}

type Serialize =
    unsafe extern "system" fn(*const Desc, u32, *mut *mut c_void, *mut *mut c_void) -> HRESULT;
type SerializeVersioned =
    unsafe extern "system" fn(*const VersionedDesc, *mut *mut c_void, *mut *mut c_void) -> HRESULT;

/// An export of the host's `d3d12.dll` in System32, looked up once.
fn host_export(cache: &OnceLock<Option<usize>>, name: &CStr) -> Option<usize> {
    *cache.get_or_init(|| {
        use windows_sys::Win32::System::LibraryLoader::{
            GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
        };
        let dll: Vec<u16> = "d3d12.dll".encode_utf16().chain([0]).collect();
        // SAFETY: a NUL-terminated name; System32 only.
        let module = unsafe {
            LoadLibraryExW(
                dll.as_ptr(),
                std::ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        };
        if module.is_null() {
            return None;
        }
        // SAFETY: a loaded module and a NUL-terminated name.
        unsafe { GetProcAddress(module, name.as_ptr().cast()) }.map(|f| f as usize)
    })
}

fn without_console_flags(desc: Desc) -> Desc {
    if desc.flags & CONSOLE_FLAGS != 0 {
        tracing::debug!(
            flags = format_args!("{:#x}", desc.flags),
            "root signature: the console's flags dropped"
        );
    }
    Desc {
        flags: desc.flags & !CONSOLE_FLAGS,
        ..desc
    }
}

/// Byte offset of the `Flags` field inside a D3D12 serialized root signature header
/// (`Version`, `NumParameters`, `RootParametersOffset`, `NumStaticSamplers`,
/// `StaticSamplersOffset`, `Flags`).
const SERIALIZED_FLAGS_OFFSET: usize = 20;

fn flags_at(bytes: &[u8]) -> Option<u32> {
    if bytes.len() < SERIALIZED_FLAGS_OFFSET + 4 {
        return None;
    }
    let version = u32::from_le_bytes(bytes[0..4].try_into().ok()?);
    if version != 1 && version != 2 {
        return None;
    }
    Some(u32::from_le_bytes(
        bytes[SERIALIZED_FLAGS_OFFSET..SERIALIZED_FLAGS_OFFSET + 4]
            .try_into()
            .ok()?,
    ))
}

fn restore_flags_in_slice(bytes: &mut [u8], expected: u32, restore: u32) -> bool {
    let Some(current) = flags_at(bytes) else {
        return false;
    };
    if current != expected {
        return false;
    }
    let updated = current | restore;
    bytes[SERIALIZED_FLAGS_OFFSET..SERIALIZED_FLAGS_OFFSET + 4]
        .copy_from_slice(&updated.to_le_bytes());
    true
}

/// Restores `restore` flag bits into a serialized `ID3DBlob` returned by `d3d12.dll`.
///
/// # Safety
/// `blob` must be a valid non-null `ID3DBlob` COM pointer returned by `D3D12Serialize*`.
unsafe fn restore_flags(blob: *mut c_void, expected: u32, restore: u32) {
    if blob.is_null() || restore == 0 {
        return;
    }
    // ID3DBlob vtable: 0=QI, 1=AddRef, 2=Release, 3=GetBufferPointer, 4=GetBufferSize.
    type GetBufferPointer = unsafe extern "system" fn(*mut c_void) -> *mut u8;
    type GetBufferSize = unsafe extern "system" fn(*mut c_void) -> usize;
    let vtable = unsafe { *(blob as *const *const *const c_void) };
    if vtable.is_null() {
        return;
    }
    let get_ptr: GetBufferPointer = unsafe { std::mem::transmute(*vtable.add(3)) };
    let get_size: GetBufferSize = unsafe { std::mem::transmute(*vtable.add(4)) };
    let ptr = unsafe { get_ptr(blob) };
    let size = unsafe { get_size(blob) };
    if ptr.is_null() || size < SERIALIZED_FLAGS_OFFSET + 4 {
        return;
    }
    let bytes = unsafe { std::slice::from_raw_parts_mut(ptr, size) };
    if !restore_flags_in_slice(bytes, expected, restore) {
        tracing::warn!(
            size,
            expected = format_args!("{expected:#x}"),
            restore = format_args!("{restore:#x}"),
            "root signature: could not restore newer host flags in serialized blob"
        );
    }
}

/// Releases a COM `ID3DBlob` error pointer if non-null and clears the slot.
unsafe fn release_blob(slot: *mut *mut c_void) {
    if slot.is_null() {
        return;
    }
    let ptr = unsafe { *slot };
    if ptr.is_null() {
        return;
    }
    type ReleaseFn = unsafe extern "system" fn(*mut c_void) -> u32;
    let vtable = unsafe { *(ptr as *const *const *const c_void) };
    if !vtable.is_null() {
        let release: ReleaseFn = unsafe { std::mem::transmute(*vtable.add(2)) };
        unsafe {
            release(ptr);
        }
    }
    unsafe {
        *slot = std::ptr::null_mut();
    }
}

/// Runs `call(flags)` and, if it fails while `NEWER_HOST_FLAGS` are set, retries without
/// those bits and restores them in the serialized blob header (for older Windows 10
/// `d3d12.dll` serializers).
unsafe fn serialized(
    flags: u32,
    blob: *mut *mut c_void,
    error: *mut *mut c_void,
    mut call: impl FnMut(u32) -> HRESULT,
) -> HRESULT {
    let hr = call(flags);
    let newer = flags & NEWER_HOST_FLAGS;
    if hr >= 0 || newer == 0 {
        return hr;
    }
    unsafe { release_blob(error) };
    let stripped = flags & !newer;
    let retry = call(stripped);
    if retry >= 0 && !blob.is_null() {
        unsafe { restore_flags(*blob, stripped, newer) };
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::info!(
                flags = format_args!("{newer:#x}"),
                "root signature: host serializer rejected newer heap flags; retried and restored in blob"
            );
        });
    }
    retry
}

/// `d3d12_xs!D3D12SerializeRootSignature`.
pub extern "system" fn serialize(
    desc: *const Desc,
    version: u32,
    blob: *mut *mut c_void,
    error: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: the title passes a description (null is tolerated).
    let Some(&desc) = (unsafe { desc.as_ref() }) else {
        return E_INVALIDARG;
    };
    static FUNCTION: OnceLock<Option<usize>> = OnceLock::new();
    let Some(address) = host_export(&FUNCTION, c"D3D12SerializeRootSignature") else {
        tracing::warn!("root signatures: no host d3d12.dll to serialize them");
        return E_NOTIMPL;
    };
    let clean = without_console_flags(desc);
    // SAFETY: the export has this signature; it takes what the title passed.
    unsafe {
        let f = std::mem::transmute::<usize, Serialize>(address);
        serialized(clean.flags, blob, error, |flags| {
            let attempt = Desc { flags, ..clean };
            f(&attempt, version, blob, error)
        })
    }
}

/// `d3d12_xs!D3D12SerializeVersionedRootSignature`.
pub extern "system" fn serialize_versioned(
    desc: *const VersionedDesc,
    blob: *mut *mut c_void,
    error: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: the title passes a description (null is tolerated).
    let Some(&desc) = (unsafe { desc.as_ref() }) else {
        return E_INVALIDARG;
    };
    static FUNCTION: OnceLock<Option<usize>> = OnceLock::new();
    let Some(address) = host_export(&FUNCTION, c"D3D12SerializeVersionedRootSignature") else {
        tracing::warn!("root signatures: no host d3d12.dll to serialize them");
        return E_NOTIMPL;
    };
    let clean = without_console_flags(desc.desc);
    // SAFETY: the export has this signature; it takes what the title passed.
    unsafe {
        let f = std::mem::transmute::<usize, SerializeVersioned>(address);
        serialized(clean.flags, blob, error, |flags| {
            let attempt = VersionedDesc {
                desc: Desc { flags, ..clean },
                ..desc
            };
            f(&attempt, blob, error)
        })
    }
}

type Deserialize =
    unsafe extern "system" fn(*const u8, usize, *const Iid, *mut *mut c_void) -> HRESULT;

/// `d3d12_xs!D3D12CreateRootSignatureDeserializer`: our blobs are the
/// host's serialization, so the host's deserializer reads them, and its
/// object (IUnknown, then the description getter) is laid out as the
/// console's. The title's upscaler asks with the PC interface id.
pub extern "system" fn create_deserializer(
    blob: *const u8,
    size: usize,
    iid: *const Iid,
    out: *mut *mut c_void,
) -> HRESULT {
    if blob.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    static FUNCTION: OnceLock<Option<usize>> = OnceLock::new();
    let Some(address) = host_export(&FUNCTION, c"D3D12CreateRootSignatureDeserializer") else {
        tracing::warn!("root signatures: no host d3d12.dll to deserialize them");
        return E_NOTIMPL;
    };
    // SAFETY: the export has this signature; it takes what the title passed.
    unsafe { std::mem::transmute::<usize, Deserialize>(address)(blob, size, iid, out) }
}

#[repr(C)]
struct RootSignature {
    object: Object,
    /// The serialized form, kept for translating pipelines later.
    blob: Vec<u8>,
}

/// Device method.
pub(crate) extern "system" fn create(
    _: This,
    _nodes: u32,
    blob: *const u8,
    size: usize,
    iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    if blob.is_null() || size == 0 {
        return E_INVALIDARG;
    }
    // SAFETY: the title passes `size` bytes.
    let blob = unsafe { std::slice::from_raw_parts(blob, size) }.to_vec();
    tracing::debug!(size, "root signature: created");
    let root = Box::new(RootSignature {
        object: Object::new(&FUNCTIONS),
        blob,
    });
    object::hand_out(ROOT_SIGNATURE, root, iid, &ROOT_SIGNATURE_IIDS, out)
}

extern "system" fn query(this: This, iid: *const Iid, out: *mut This) -> HRESULT {
    let found = object::is(iid, &ROOT_SIGNATURE_IIDS).then_some(this);
    object::answer(ROOT_SIGNATURE, iid, found, out)
}
extern "system" fn release(this: This) -> u32 {
    object::release_boxed::<RootSignature>(this)
}

/// IUnknown 3, object 4, device child 1.
static FUNCTIONS: Table<24> = {
    let mut f = object::d3d12_object(object::missing_table::<ROOT_SIGNATURE, 24>());
    f[0] = query as *const ();
    f[2] = release as *const ();
    f[7] = object::parent_device as *const (); // 0x38
    Table(f)
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_flags_in_serialized_header() {
        let mut blob = [0u8; 32];
        // Version 2 (v1.1) header with flags = 0x1 at offset 20.
        blob[0..4].copy_from_slice(&2u32.to_le_bytes());
        blob[SERIALIZED_FLAGS_OFFSET..SERIALIZED_FLAGS_OFFSET + 4]
            .copy_from_slice(&0x1u32.to_le_bytes());

        assert_eq!(flags_at(&blob), Some(0x1));
        assert!(restore_flags_in_slice(&mut blob, 0x1, NEWER_HOST_FLAGS));
        assert_eq!(flags_at(&blob), Some(0x1 | NEWER_HOST_FLAGS));

        // Wrong expected flags or unsupported version refuses to patch.
        assert!(!restore_flags_in_slice(&mut blob, 0x1, NEWER_HOST_FLAGS));
        blob[0..4].copy_from_slice(&99u32.to_le_bytes());
        assert_eq!(flags_at(&blob), None);
        assert!(!restore_flags_in_slice(&mut blob, 0x1 | NEWER_HOST_FLAGS, 0x400));
    }
}
