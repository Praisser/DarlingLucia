//! Compiles D3D12 Memory Allocator and the layer's two C functions over it (`d3d12ma/`), for
//! `src/texheap.rs`, the embedded DXIL denoiser compute shaders under `shaders/denoise/`, and
//! pre-compiles internal HLSL helper shaders into DXBC blobs in `OUT_DIR` so Wine/Proton
//! (`vkd3d-shader`) never needs to compile them at runtime. Only a Windows target has D3D12.

use std::path::{Path, PathBuf};
use std::process::Command;

const DENOISE_SHADERS: &[&str] = &[
    "reblur_temporal",
    "reblur_atrous",
    "reblur_stabilize",
    "ffx_refl_classify",
    "ffx_refl_reproject",
    "ffx_refl_prefilter",
    "ffx_refl_resolve",
    "ffx_shadow_denoise",
];

fn find_dxc() -> PathBuf {
    if let Some(named) = std::env::var_os("DXC").filter(|d| !d.is_empty()) {
        return named.into();
    }
    let kits = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let mut found: Vec<PathBuf> = std::fs::read_dir(kits)
        .into_iter()
        .flatten()
        .flatten()
        .map(|version| version.path().join("x64").join("dxc.exe"))
        .filter(|exe| exe.is_file())
        .collect();
    found.sort();
    found.pop().unwrap_or_else(|| "dxc".into())
}

fn compile_denoise_shaders() {
    let manifest_dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let src_dir = manifest_dir.join("shaders").join("denoise");
    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR")).join("denoise");
    std::fs::create_dir_all(&out_dir).expect("create OUT_DIR/denoise");
    println!("cargo:rerun-if-changed={}", src_dir.display());
    println!("cargo:rerun-if-env-changed=DXC");
    let dxc = find_dxc();
    for name in DENOISE_SHADERS {
        let from = src_dir.join(format!("{name}.hlsl"));
        let to = out_dir.join(format!("{name}.dxil"));
        let part = out_dir.join(format!("{name}.dxil.part"));
        println!("cargo:rerun-if-changed={}", from.display());
        let run = Command::new(&dxc)
            .args([
                "-nologo",
                "-T",
                "cs_6_6",
                "-E",
                "main",
                "-HV",
                "2021",
                "-O3",
                "-Qstrip_reflect",
            ])
            .arg(&from)
            .arg("-Fo")
            .arg(&part)
            .output()
            .unwrap_or_else(|e| panic!("dxc ({}) failed to start for {name}: {e}", dxc.display()));
        if !run.status.success() {
            panic!(
                "dxc failed compiling {}:\n{}",
                from.display(),
                String::from_utf8_lossy(&run.stderr)
            );
        }
        std::fs::rename(&part, &to).unwrap_or_else(|e| panic!("rename {}: {e}", to.display()));
    }
}

fn main() {
    println!("cargo:rerun-if-changed=d3d12ma");
    println!("cargo:rerun-if-changed=native");
    println!("cargo:rerun-if-changed=src/shaders");
    println!("cargo:rerun-if-changed=src/calm.hlsl");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        write_empty_precompiled();
        return;
    }
    compile_denoise_shaders();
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

#[cfg(windows)]
const SHADERS: &[(&str, &str, &str, &str)] = &[
    ("rt_decode", "src/shaders/rt_decode.hlsl", "main", "cs_5_1"),
    ("rt_positions", "src/shaders/rt_positions.hlsl", "main", "cs_5_1"),
    ("rt_instances", "src/shaders/rt_instances.hlsl", "main", "cs_5_1"),
    ("rt_instances_ptlas", "src/shaders/rt_instances_ptlas.hlsl", "main", "cs_5_1"),
    ("rt_triangles", "src/shaders/rt_triangles.hlsl", "main", "cs_5_1"),
    ("rt_copy", "src/shaders/rt_copy.hlsl", "main", "cs_5_1"),
    ("indirect_clamp", "src/shaders/indirect_clamp.hlsl", "main", "cs_5_1"),
    ("overlay_blend_vs", "src/shaders/overlay_blend.hlsl", "corner", "vs_5_1"),
    ("overlay_blend_ps", "src/shaders/overlay_blend.hlsl", "shade", "ps_5_1"),
    ("overlay_gpu_blur_vs", "src/shaders/overlay_gpu.hlsl", "blur_vs", "vs_5_1"),
    ("overlay_gpu_blur_down_decode_ps", "src/shaders/overlay_gpu.hlsl", "blur_down_decode_ps", "ps_5_1"),
    ("overlay_gpu_blur_down_ps", "src/shaders/overlay_gpu.hlsl", "blur_down_ps", "ps_5_1"),
    ("overlay_gpu_blur_up_ps", "src/shaders/overlay_gpu.hlsl", "blur_up_ps", "ps_5_1"),
    ("overlay_gpu_ui_vs", "src/shaders/overlay_gpu.hlsl", "ui_vs", "vs_5_1"),
    ("overlay_gpu_ui_ps", "src/shaders/overlay_gpu.hlsl", "ui_ps", "ps_5_1"),
    ("card_compare", "src/shaders/card_compare.hlsl", "main", "cs_5_1"),
    ("card_fetch", "src/shaders/card_fetch.hlsl", "main", "cs_5_1"),
    ("card_compare_and_fetch", "src/shaders/card_compare_and_fetch.hlsl", "main", "cs_5_1"),
    ("cardawake", "src/shaders/cardawake.hlsl", "main", "cs_5_0"),
    ("planes_vs", "src/shaders/planes.hlsl", "corner", "vs_5_1"),
    ("planes_ps", "src/shaders/planes.hlsl", "texel", "ps_5_1"),
    ("host_plane_corners", "src/shaders/host_plane_corners.hlsl", "corner", "vs_5_1"),
    ("host_plane_steps", "src/shaders/host_plane_steps.hlsl", "plane", "ps_5_1"),
    ("host_plane_floats", "src/shaders/host_plane_floats.hlsl", "plane", "ps_5_1"),
    ("denoise_raw_copy", "src/shaders/denoise_raw_copy.hlsl", "main", "cs_5_1"),
    ("ambient_zero", "src/shaders/ambient_zero.hlsl", "zero_distances", "cs_5_1"),
    ("ambient_gloss_cache_interior", "src/shaders/ambient_gloss.hlsl", "cache_interior", "cs_5_1"),
    ("ambient_gloss_clamp_spec", "src/shaders/ambient_gloss.hlsl", "clamp_spec", "cs_5_1"),
    ("framewarp_field", "src/shaders/framewarp_field.hlsl", "main", "cs_5_1"),
    ("framewarp_margin", "src/shaders/framewarp_margin.hlsl", "main", "cs_5_1"),
    ("calm", "src/calm.hlsl", "main", "cs_5_1"),
];

#[cfg(windows)]
const AMBIENT_PASSES: &[(&str, &str, &str)] = &[
    ("keep", "KEEP", "keep"),
    ("mean", "KEEP", "mean"),
    ("place", "PLACE", "place"),
    ("gather", "GATHER", "gather"),
    ("raise", "RAISE", "raise"),
    ("raise_outliers", "RAISE_OUTLIERS", "raise"),
    ("air", "AIR", "clear_air"),
    ("alpha", "ALPHA", "bound_alpha"),
    ("reflect", "REFLECT", "reflect_light"),
    ("bound", "BOUND", "bound_light"),
    ("place_stencil", "PLACE_STENCIL", "place_stencil"),
    ("gather_stencil", "GATHER_STENCIL", "gather_stencil"),
];

#[cfg(windows)]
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
    let mut compile_one = |name: &str, path: &str, source: &[u8], entry: &str, target: &str| {
        let hash = fnv1a_128(source);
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
    };

    for &(name, path, entry, target) in SHADERS {
        let source = std::fs::read(path).unwrap_or_else(|e| panic!("read {path}: {e}"));
        compile_one(name, path, &source, entry, target);
    }

    let ambient_path = "src/shaders/ambient.hlsl";
    let ambient_base = std::fs::read(ambient_path).unwrap_or_else(|e| panic!("read {ambient_path}: {e}"));
    for &(suffix, define, entry) in AMBIENT_PASSES {
        for (clean_suffix, clean_define) in [("", ""), ("_clean", "#define CLEAN\n")] {
            let name = format!("ambient_{suffix}{clean_suffix}");
            let prefix = format!("#define {define}\n{clean_define}");
            let mut source = Vec::with_capacity(prefix.len() + ambient_base.len());
            source.extend_from_slice(prefix.as_bytes());
            source.extend_from_slice(&ambient_base);
            compile_one(&name, ambient_path, &source, entry, "cs_5_1");
        }
    }
    table.push_str("];\n");
    std::fs::write(Path::new(&out_dir).join("precompiled_shaders.rs"), table)
        .expect("write precompiled_shaders.rs");
}
