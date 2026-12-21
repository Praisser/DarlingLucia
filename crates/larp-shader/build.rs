use std::path::Path;

fn strip_comments_and_tests_normalized(src: &str) -> String {
    let normalized = src.replace("\r\n", "\n");
    let mut out = String::with_capacity(normalized.len());
    let mut in_block_comment = false;
    for line in normalized.lines() {
        let trimmed = line.trim();
        if trimmed == "#[cfg(test)]" {
            break;
        }
        let mut chars = line.chars().peekable();
        let mut line_out = String::new();
        while let Some(c) = chars.next() {
            if in_block_comment {
                if c == '*' && chars.peek() == Some(&'/') {
                    let _ = chars.next();
                    in_block_comment = false;
                }
                continue;
            }
            if c == '/' && chars.peek() == Some(&'/') {
                break;
            }
            if c == '/' && chars.peek() == Some(&'*') {
                let _ = chars.next();
                in_block_comment = true;
                continue;
            }
            line_out.push(c);
        }
        let t = line_out.trim();
        if !t.is_empty() {
            out.push_str(t);
            out.push('\n');
        }
    }
    out
}

fn collect_rs_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<_> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for p in paths {
        if p.is_dir() {
            collect_rs_files(&p, out);
        } else if p.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(p);
        }
    }
}

fn compute_translator_digest(src_dir: &Path) -> String {
    let mut files = Vec::new();
    collect_rs_files(src_dir, &mut files);
    // 256-bit deterministic FNV/Sip-style 4x64 digest over normalized, stripped sources.
    let mut h: [u64; 4] = [
        0xcbf2_9ce4_8422_2325,
        0xaf63_bd4c_8601_b7df,
        0x1000_0000_01b3_9e37,
        0x9e37_79b9_7f4a_7c15,
    ];
    for file in files {
        let rel = file.strip_prefix(src_dir).unwrap_or(&file);
        let rel_norm = rel.to_string_lossy().replace('\\', "/");
        for &b in rel_norm.as_bytes() {
            h[0] = (h[0] ^ u64::from(b)).wrapping_mul(0x1000_0000_01b3);
            h[1] = h[1].rotate_left(7) ^ h[0];
        }
        if let Ok(content) = std::fs::read_to_string(&file) {
            let stripped = strip_comments_and_tests_normalized(&content);
            for (idx, &b) in stripped.as_bytes().iter().enumerate() {
                let lane = idx & 3;
                h[lane] = (h[lane] ^ u64::from(b)).wrapping_mul(0x1000_0000_01b3);
                h[(lane + 1) & 3] ^= h[lane].rotate_right(13);
            }
        }
    }
    format!("{:016x}{:016x}{:016x}{:016x}", h[0], h[1], h[2], h[3])
}

fn main() {
    println!("cargo:rerun-if-changed=native/pso_seh.c");
    println!("cargo:rerun-if-changed=src");
    let manifest_dir = std::env::var_os("CARGO_MANIFEST_DIR").unwrap();
    let digest = compute_translator_digest(&Path::new(&manifest_dir).join("src"));
    println!("cargo:rustc-env=LARP_TRANSLATOR_DIGEST={digest}");
    #[cfg(target_os = "windows")]
    cc::Build::new()
        .file("native/pso_seh.c")
        .warnings(false)
        .compile("larp_pso_seh");
}
