//! Compiles D3D12 Memory Allocator and the layer's two C functions over it (`d3d12ma/`), for
//! `src/texheap.rs`, and pre-compiles internal HLSL helper shaders into DXBC blobs in `OUT_DIR`
//! so Wine/Proton (`vkd3d-shader`) never needs to compile them at runtime.

use std::path::Path;

fn main() {
    println!("cargo:rerun-if-changed=d3d12ma");
    println!("cargo:rerun-if-changed=native");
    println!("cargo:rerun-if-changed=src/shaders");
    println!("cargo:rerun-if-changed=src/calm.hlsl");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        write_empty_precompiled();
        return;
    }
    cc::Build::new().file("native/guard.c").compile("larp_guard");
    cc::Build::new()
        .cpp(true)
        .std("c++17")
        .include("d3d12ma")
        .file("d3d12ma/D3D12MemAlloc.cpp")
        .file("d3d12ma/shim.cpp")
        .warnings(false)
        .compile("larp_d3d12ma");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu") {
        println!("cargo:rustc-link-lib=uuid");
    }
    precompile_internal_shaders();
}

const SHADERS: &[(&str, &str, &str, &str)] = &[
    ("rt_decode", "src/shaders/rt_decode.hlsl", "main", "cs_5_1"),
    ("rt_positions", "src/shaders/rt_positions.hlsl", "main", "cs_5_1"),
    ("rt_instances", "src/shaders/rt_instances.hlsl", "main", "cs_5_1"),
    ("rt_triangles", "src/shaders/rt_triangles.hlsl", "main", "cs_5_1"),
    ("rt_copy", "src/shaders/rt_copy.hlsl", "main", "cs_5_1"),
    ("indirect_clamp", "src/shaders/indirect_clamp.hlsl", "main", "cs_5_1"),
    ("overlay_blend_vs", "src/shaders/overlay_blend.hlsl", "corner", "vs_5_1"),
    ("overlay_blend_ps", "src/shaders/overlay_blend.hlsl", "shade", "ps_5_1"),
    ("card_compare", "src/shaders/card_compare.hlsl", "main", "cs_5_1"),
    ("card_fetch", "src/shaders/card_fetch.hlsl", "main", "cs_5_1"),
    ("card_compare_and_fetch", "src/shaders/card_compare_and_fetch.hlsl", "main", "cs_5_1"),
    ("planes_vs", "src/shaders/planes.hlsl", "corner", "vs_5_1"),
    ("planes_ps", "src/shaders/planes.hlsl", "texel", "ps_5_1"),
    ("calm", "src/calm.hlsl", "main", "cs_5_1"),
];

fn fnv1a_128(bytes: &[u8]) -> u128 {
    let mut hash: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    for &b in bytes {
        hash ^= u128::from(b);
        hash = hash.wrapping_mul(0x0000_0000_0100_0000_0000_0000_0000_013b);
    }
    hash
}

fn write_empty_precompiled() {
    let out_dir = std::env::var("OUT_DIR").expect("OUT_DIR");
    let dest = Path::new(&out_dir).join("precompiled_shaders.rs");
    std::fs::write(dest, "const TABLE: &[(u128, &str, &str, &[u8])] = &[];\n")
        .expect("write empty precompiled_shaders.rs");
}

#[cfg(not(windows))]
fn precompile_internal_shaders() {
    write_empty_precompiled();
}

#[cfg(windows)]
fn precompile_internal_shaders() {
    use std::ffi::{CString, c_void};
    use std::fmt::Write as _;

    #[repr(C)]
    struct ID3DBlobVtbl {
        _query_interface: unsafe extern "system" fn(*mut c_void, *const c_void, *mut *mut c_void) -> i32,
        _add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
        get_buffer_pointer: unsafe extern "system" fn(*mut c_void) -> *const u8,
        get_buffer_size: unsafe extern "system" fn(*mut c_void) -> usize,
    }

    #[repr(C)]
    struct ID3DBlobRaw {
        vtbl: *const ID3DBlobVtbl,
    }

    type D3DCompileFn = unsafe extern "system" fn(
        src_data: *const u8,
        src_data_size: usize,
        source_name: *const u8,
        defines: *const c_void,
        include: *const c_void,
        entrypoint: *const u8,
        target: *const u8,
        flags1: u32,
        flags2: u32,
        code: *mut *mut ID3DBlobRaw,
        error_msgs: *mut *mut ID3DBlobRaw,
    ) -> i32;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryA(name: *const u8) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, proc_name: *const u8) -> *const c_void;
    }

    let d3dcompile: D3DCompileFn = unsafe {
        let dll = LoadLibraryA(c"d3dcompiler_47.dll".as_ptr().cast());
        if dll.is_null() {
            println!("cargo:warning=d3dcompiler_47.dll unavailable on build host; internal shaders will compile at runtime");
            write_empty_precompiled();
            return;
        }
        let proc = GetProcAddress(dll, c"D3DCompile".as_ptr().cast());
        if proc.is_null() {
            println!("cargo:warning=D3DCompile export missing; internal shaders will compile at runtime");
            write_empty_precompiled();
            return;
        }
        std::mem::transmute(proc)
    };

    let out_dir = std::env::var("OUT_DIR").expect("OUT_DIR");
    let blob_dir = Path::new(&out_dir).join("precompiled");
    std::fs::create_dir_all(&blob_dir).expect("create precompiled dir");

    let mut table = String::from("const TABLE: &[(u128, &str, &str, &[u8])] = &[\n");
    for &(name, path, entry, target) in SHADERS {
        let source = std::fs::read(path).unwrap_or_else(|e| panic!("read {path}: {e}"));
        let hash = fnv1a_128(&source);
        let c_name = CString::new(name).unwrap();
        let c_entry = CString::new(entry).unwrap();
        let c_target = CString::new(target).unwrap();
        let mut code_blob: *mut ID3DBlobRaw = std::ptr::null_mut();
        let mut err_blob: *mut ID3DBlobRaw = std::ptr::null_mut();
        let hr = unsafe {
            d3dcompile(
                source.as_ptr(),
                source.len(),
                c_name.as_ptr().cast(),
                std::ptr::null(),
                std::ptr::null(),
                c_entry.as_ptr().cast(),
                c_target.as_ptr().cast(),
                0,
                0,
                &mut code_blob,
                &mut err_blob,
            )
        };
        if hr < 0 || code_blob.is_null() {
            let msg = if !err_blob.is_null() {
                unsafe {
                    let vtbl = &*(*err_blob).vtbl;
                    let ptr = (vtbl.get_buffer_pointer)(err_blob.cast());
                    let len = (vtbl.get_buffer_size)(err_blob.cast());
                    let text = String::from_utf8_lossy(std::slice::from_raw_parts(ptr, len)).into_owned();
                    (vtbl.release)(err_blob.cast());
                    text
                }
            } else {
                String::new()
            };
            panic!("D3DCompile failed for {name} ({path} {entry}/{target}, hr={hr:#x}): {msg}");
        }
        let bytes = unsafe {
            let vtbl = &*(*code_blob).vtbl;
            let ptr = (vtbl.get_buffer_pointer)(code_blob.cast());
            let len = (vtbl.get_buffer_size)(code_blob.cast());
            let v = std::slice::from_raw_parts(ptr, len).to_vec();
            (vtbl.release)(code_blob.cast());
            if !err_blob.is_null() {
                let ev = &*(*err_blob).vtbl;
                (ev.release)(err_blob.cast());
            }
            v
        };
        assert!(!bytes.is_empty(), "empty DXBC blob for {name}");
        let blob_path = blob_dir.join(format!("{name}.dxbc"));
        std::fs::write(&blob_path, &bytes).unwrap_or_else(|e| panic!("write {}: {e}", blob_path.display()));
        writeln!(
            table,
            "    ({hash:#034x}u128, {entry:?}, {target:?}, include_bytes!(concat!(env!(\"OUT_DIR\"), \"/precompiled/{name}.dxbc\"))),"
        )
        .unwrap();
    }
    table.push_str("];\n");
    std::fs::write(Path::new(&out_dir).join("precompiled_shaders.rs"), table)
        .expect("write precompiled_shaders.rs");
}
