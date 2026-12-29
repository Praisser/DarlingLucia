use super::*;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Layout {
    pub targets: [u32; 2],
    pub depth: u32,
}

pub(crate) fn layout(hash: &str, bytes: &[u8]) -> Option<Layout> {
    let has = |name: &[u8]| bytes.windows(name.len()).any(|s| s == name);
    match hash {
        "5053352ac4370ca1" | "3b4f6eb5edb79848" | "cf76630573822d04" | "2bed88a03a2f5558"
        | "34fb51b8a0312e82" | "2fc5d11ece80c884"
            if has(b"CS_ScreenProbes_TemporalResolve") =>
        {
            let at = if has(b"CS_ScreenProbes_TemporalResolve_CB") {
                168
            } else {
                160
            };
            Some(Layout {
                targets: [at, at],
                depth: 688,
            })
        }
        "0ffd3b911e35e7d0" | "6547aeeef562cc81" | "71883e40620a567a" | "3c9d23fa83d63d43"
        | "81c535cf85fd9fd5" | "4031c6c05fa7ec48" => {
            let targets = if has(b"CS_TemporalResolve2_Opaque") {
                [128, 144]
            } else if has(b"CS_TemporalResolve1_Opaque") {
                [136, 152]
            } else if has(b"CS_TemporalResolveOpaque") {
                [120, 136]
            } else {
                return None;
            };
            Some(Layout {
                targets,
                depth: 752,
            })
        }
        _ => None,
    }
}

/// Bit 1: rough-specular GI (`CS_ScreenProbes_TemporalResolve*`); bit 2: smooth
/// opaque reflections (`CS_TemporalResolve*Opaque*`). Off by default; `1` turns
/// both on, `rough` or `smooth` only that one.
fn parse(raw: Option<&str>) -> u8 {
    match raw.map(str::trim) {
        Some("0") | Some("off") => 0,
        Some("1") => 3,
        Some("rough") => 1,
        Some("smooth") => 2,
        // The smooth pass by default: it clears the sky sheen on glass objects
        // and leaves the outdoors seen through windows as it is; the rough pass
        // dimmed them and flickered near them, and alone does not fix glass.
        _ => 2,
    }
}
pub(crate) fn enabled(rough: bool) -> bool {
    static ON: OnceLock<u8> = OnceLock::new();
    let mode = *ON.get_or_init(|| parse(std::env::var("LARP_RT_OFF_GLOSS").ok().as_deref()));
    !crate::rt::active() && mode & if rough { 1 } else { 2 } != 0
}

const SOURCE: &str = include_str!("../shaders/ambient_gloss.hlsl");

struct Passes {
    root: ID3D12RootSignature,
    cache: ID3D12PipelineState,
    clamp: ID3D12PipelineState,
    mask: ID3D12Resource,
}
fn make() -> Option<Passes> {
    let h = host()?;
    let cache = crate::host::compile(SOURCE, s!("cache_interior"), s!("cs_5_1")).ok()?;
    let clamp = crate::host::compile(SOURCE, s!("clamp_spec"), s!("cs_5_1")).ok()?;
    let mask = h.uav_buffer(crate::hostmem::Pool::Bind, 160 * 90 * 8)?;
    // SAFETY: both entry points embed the same signature. Code and root live through creation.
    unsafe {
        let root: ID3D12RootSignature = h.device.CreateRootSignature(0, &cache).ok()?;
        let build = |code: &[u8]| {
            h.device
                .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE {
                        pShaderBytecode: code.as_ptr().cast(),
                        BytecodeLength: code.len(),
                    },
                    ..Default::default()
                })
                .ok()
        };
        Some(Passes {
            cache: build(&cache)?,
            clamp: build(&clamp)?,
            root,
            mask,
        })
    }
}

pub(crate) fn record(
    list: &HostList,
    size: [u32; 2],
    depth: D3D12_GPU_DESCRIPTOR_HANDLE,
    stencil: Option<D3D12_GPU_DESCRIPTOR_HANDLE>,
    target: D3D12_GPU_DESCRIPTOR_HANDLE,
) -> bool {
    static PASS: OnceLock<Option<Passes>> = OnceLock::new();
    if !KEPT.load(AtomicOrdering::Relaxed) {
        return false;
    }
    let (Some(p), Some(ambient)) = (PASS.get_or_init(make), super::pass()) else {
        return false;
    };
    let l = &list.raw();
    let words = [
        size[0],
        size[1],
        (crate::queue::presented() as u32).wrapping_add(1).max(1),
        u32::from(stencil.is_some()),
    ];
    crate::barriers::compute_uav_sync(list);
    // SAFETY: live descriptors from this dispatch, persistent buffers. The smooth
    // path never loads t1. Bind a valid SRV there even when stencil is absent.
    unsafe {
        l.SetComputeRootSignature(&p.root);
        l.SetComputeRoot32BitConstants(0, 4, words.as_ptr().cast(), 0);
        l.SetComputeRootDescriptorTable(1, depth);
        l.SetComputeRootDescriptorTable(2, stencil.unwrap_or(depth));
        l.SetComputeRootDescriptorTable(3, target);
        l.SetComputeRootUnorderedAccessView(4, p.mask.GetGPUVirtualAddress());
        l.SetComputeRootUnorderedAccessView(
            5,
            ambient.cells.GetGPUVirtualAddress() + INT_META_AT - 16,
        );
        if stencil.is_some() {
            l.SetPipelineState(&p.cache);
            l.Dispatch(20, 12, 1);
            crate::barriers::compute_uav_sync(list);
        }
        l.SetPipelineState(&p.clamp);
        l.Dispatch(size[0].div_ceil(8), size[1].div_ceil(8), 1);
    }
    crate::barriers::compute_uav_sync(list);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn settings() {
        assert_eq!([parse(None), parse(Some("1")), parse(Some(""))], [2, 3, 2]);
        assert_eq!([parse(Some(" 0 ")), parse(Some("off")), parse(Some("rough")), parse(Some(" smooth "))], [0, 0, 1, 2]);
    }
    #[test]
    fn shaders_compile() {
        for entry in [s!("cache_interior"), s!("clamp_spec")] {
            crate::host::compile(SOURCE, entry, s!("cs_5_1")).unwrap();
        }
    }
    #[test]
    fn rgb9e5_round_trip() {
        for c in [
            [0.0f32; 3],
            [0.125, 0.5, 1.0],
            [65408.0, 128.0, 0.0],
            [0.9999, 0.03, 0.11],
            [2f32.powi(-24); 3],
        ] {
            let peak = c.into_iter().fold(0.0, f32::max);
            let mut e = ((peak.max(1e-9).log2().floor() as i32) + 16).clamp(0, 31);
            if peak * 2f32.powi(24 - e) >= 511.5 {
                e = (e + 1).min(31)
            }
            let [r, g, b] = c.map(|x| (x * 2f32.powi(24 - e)).round() as u32);
            let packed = r | (g << 9) | (b << 18) | ((e as u32) << 27);
            let step = 2f32.powi((packed >> 27) as i32 - 24);
            for (i, x) in c.into_iter().enumerate() {
                let decoded = ((packed >> (9 * i)) & 511) as f32 * step;
                assert!((decoded - x).abs() <= step * 0.5);
            }
        }
    }
}
