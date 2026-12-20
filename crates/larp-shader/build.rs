fn main() {
    println!("cargo:rerun-if-changed=native/pso_seh.c");
    #[cfg(target_os = "windows")]
    cc::Build::new()
        .file("native/pso_seh.c")
        .warnings(false)
        .compile("larp_pso_seh");
}
