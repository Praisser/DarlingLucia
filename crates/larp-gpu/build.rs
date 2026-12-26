//! Compiles D3D12 Memory Allocator and the layer's two C functions over it (`d3d12ma/`), for
//! `src/texheap.rs`, plus the embedded DXIL denoiser compute shaders under `shaders/denoise/`.
//! Only a Windows target has D3D12.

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
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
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
}
