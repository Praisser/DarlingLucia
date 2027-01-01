//! Samplers as the host describes them, from the console's sampler
//! description (`CreateSamplerX`), which names the hardware's sampler
//! fields. (Immediate samplers in shader code come decoded with the
//! translation.)

use windows::Win32::Graphics::Direct3D12::*;

/// The fields both forms share.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Fields {
    /// Point 0, bilinear 1, anisotropic point 2, anisotropic bilinear 3.
    mag: u32,
    min: u32,
    /// None 0, point 1, linear 2.
    mip: u32,
    /// Plain 0, minimum 1, maximum 2.
    mode: u32,
    /// Host address modes.
    address: [u32; 3],
    anisotropy: u32,
    /// Host comparison function.
    compare: u32,
    min_lod: f32,
    max_lod: f32,
    bias: f32,
    border: [f32; 4],
}

pub(crate) fn anisotropy_cap() -> u32 {
    static CAP: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *CAP.get_or_init(|| {
        std::env::var("LARP_ANISOTROPY")
            .ok()
            .and_then(|v| v.trim().parse::<u32>().ok())
            .map_or(16, |v| v.min(16))
    })
}

impl Fields {
    fn host(&self) -> D3D12_SAMPLER_DESC {
        self.host_with_aniso(anisotropy_cap())
    }

    fn host_with_aniso(&self, cap: u32) -> D3D12_SAMPLER_DESC {
        let linear = |f: u32| u32::from(f == 1 || f == 3);
        // The console compares when the instruction says so, with the
        // sampler's function; the host needs a comparison sampler for that.
        // A sampler given a real test (less ... greater-or-equal) is one;
        // never, always and none are plain samplers.
        const LESS: u32 = 2;
        const GREATER_EQUAL: u32 = 7;
        let compares = (LESS..=GREATER_EQUAL).contains(&self.compare);
        let reduction = match self.mode {
            1 => 2,
            2 => 3,
            _ => u32::from(compares),
        };
        let is_linear = linear(self.min) == 1 && linear(self.mag) == 1 && self.mip == 2;
        let upgrade_aniso = cap > 0 && !compares && self.mode == 0 && (self.mag >= 2 || self.min >= 2 || is_linear);
        let aniso = self.mag >= 2 || self.min >= 2 || upgrade_aniso;
        let filter = if aniso {
            0x55
        } else {
            linear(self.min) << 4 | linear(self.mag) << 2 | u32::from(self.mip == 2)
        };
        D3D12_SAMPLER_DESC {
            Filter: D3D12_FILTER((reduction << 7 | filter) as i32),
            AddressU: D3D12_TEXTURE_ADDRESS_MODE(self.address[0] as i32),
            AddressV: D3D12_TEXTURE_ADDRESS_MODE(self.address[1] as i32),
            AddressW: D3D12_TEXTURE_ADDRESS_MODE(self.address[2] as i32),
            MipLODBias: self.bias,
            MaxAnisotropy: if aniso {
                let base = self.anisotropy.clamp(1, 16);
                if !compares && self.mode == 0 && cap > 0 {
                    base.max(cap)
                } else {
                    base
                }
            } else {
                1
            },
            ComparisonFunc: D3D12_COMPARISON_FUNC(self.compare.max(1) as i32),
            BorderColor: self.border,
            MinLOD: self.min_lod,
            // Without a mip filter the console samples mip 0 only.
            MaxLOD: if self.mip == 0 {
                self.min_lod
            } else {
                self.max_lod
            },
        }
    }
}

fn level_bias(first: f32, second: f32, with_second: bool) -> f32 {
    const SECOND: (f32, f32) = (-2.0, 1.9375);
    let finite = |v: f32| if v.is_finite() { v } else { 0.0 };
    let second = if with_second {
        finite(second).clamp(SECOND.0, SECOND.1)
    } else {
        0.0
    };
    (finite(first) + second).clamp(D3D12_MIP_LOD_BIAS_MIN, D3D12_MIP_LOD_BIAS_MAX)
}

fn second_bias() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var("LARP_SECOND_LOD_BIAS")
            .ok()
            .is_none_or(|v| v.trim() != "0");
        tracing::info!(on, "samplers: secondary LOD bias enabled={on}");
        on
    })
}

/// Returns whether the NVIDIA DLSS `auto` mip-bias curve under RR is enabled
/// (`LARP_RR_MIP_BIAS`, default `1`; `0` disables).
pub(crate) fn rr_mip_bias_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("LARP_RR_MIP_BIAS")
            .ok()
            .is_none_or(|v| v.trim() != "0")
    })
}

/// Returns whether the coupled negative mip-bias ramp for DLSS SR & FSR is enabled
/// (`LARP_UPSCALER_MIP_BIAS`, default `1`; `0` falls back to plain `log2(render/output)`).
pub(crate) fn upscaler_mip_bias_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_UPSCALER_MIP_BIAS")
            .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}

/// Returns whether streaming mip-reach scales with negative mip bias (`2^-bias`)
/// (`LARP_STREAM_MIP_REACH`, default `1`; `0` keeps unscaled streaming reach).
pub fn stream_mip_reach_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_STREAM_MIP_REACH")
            .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}

/// Scale factor (`>= 1.0`) for texture streaming mip-selection reach under a
/// negative sampler LOD bias, ensuring streamed mips match what samplers read.
#[inline]
pub fn tex_stream_mip_bias_reach(bias: f32) -> f32 {
    if !stream_mip_reach_enabled() || bias >= 0.0 || !bias.is_finite() {
        return 1.0;
    }
    2.0f32.powf((-bias).min(3.0))
}

/// NVIDIA DLSS `auto` mip-bias curve for sharp road/surface textures under RR,
/// and (when `LARP_UPSCALER_MIP_BIAS` is enabled) DLSS SR / FSR.
pub(crate) fn dlss_auto_mip_bias(render_w: u32, output_w: u32, rr_active: bool) -> f32 {
    const DLSS_MIP_BIAS_EPSILON: f32 = 0.05;
    const DLAA_SCALE: f32 = 0.99;
    const FULL_BIAS_SCALE: f32 = 0.85;
    const SHARPEST_BIAS: f32 = -3.0;
    if render_w == 0 || output_w == 0 {
        return 0.0;
    }
    if !rr_active && !upscaler_mip_bias_enabled() {
        return if render_w < output_w {
            (render_w as f32 / output_w as f32).log2().clamp(SHARPEST_BIAS, 0.0)
        } else {
            0.0
        };
    }
    let scale = (render_w as f32 / output_w as f32).clamp(0.1, 1.0);
    if scale >= DLAA_SCALE {
        return 0.0;
    }
    let ramp = ((DLAA_SCALE - scale) / (DLAA_SCALE - FULL_BIAS_SCALE)).clamp(0.0, 1.0);
    let nvidia = scale.log2() - ramp * (1.0 - DLSS_MIP_BIAS_EPSILON);
    nvidia.max(SHARPEST_BIAS).min(0.0)
}

/// Mip-bias hook target for `0x28F_19D0`, logging once when active.
pub extern "system" fn upscaler_mip_bias(render_w: u32, output_w: u32) -> f32 {
    let rr_active = crate::rr::ready() && rr_mip_bias_enabled();
    let bias = dlss_auto_mip_bias(render_w, output_w, rr_active);
    if (rr_active || upscaler_mip_bias_enabled()) && bias < 0.0 {
        static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !SAID.swap(true, std::sync::atomic::Ordering::Relaxed) {
            tracing::info!(
                render_w,
                output_w,
                bias,
                reach = tex_stream_mip_bias_reach(bias),
                rr_active,
                "samplers: upscaler texture mip LOD bias active"
            );
        }
    }
    bias
}

/// Sampler-key secondary bias hook target for `0x12B_9680`.
pub extern "system" fn sampler_key_bias(authored: f32, global: f32) -> f32 {
    if global != 0.0 {
        global
    } else if rr_mip_bias_enabled() && crate::rr::ready() && authored.is_finite() && authored < 0.0 {
        authored.clamp(-3.0, 0.0)
    } else {
        authored
    }
}

/// The console's sampler description (27 words): flags, magnification,
/// minification, mip and depth filters, filter mode, three address modes,
/// minimum and maximum LOD, LOD bias, secondary bias, anisotropy, its bias
/// and threshold, comparison, border color, then tuning words.
pub(crate) fn console(words: &[u32; 27]) -> D3D12_SAMPLER_DESC {
    let f = |i: usize| f32::from_bits(words[i]);
    Fields {
        mag: words[1],
        min: words[2],
        mip: words[3],
        mode: words[5],
        address: [words[6], words[7], words[8]],
        min_lod: f(9),
        max_lod: f(10),
        bias: level_bias(f(11), f(12), second_bias()),
        anisotropy: words[13],
        compare: words[16],
        border: [f(17), f(18), f(19), f(20)],
    }
    .host()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linear_sampler_upgrades_to_16x_af_while_point_and_comparison_stay_unchanged() {
        let base = Fields {
            mag: 1,
            min: 1,
            mip: 2,
            mode: 0,
            address: [1, 1, 1],
            anisotropy: 1,
            compare: 1,
            min_lod: 0.0,
            max_lod: 12.0,
            bias: 0.0,
            border: [0.0; 4],
        };
        let upgraded = base.host_with_aniso(16);
        assert_eq!(upgraded.Filter, D3D12_FILTER_ANISOTROPIC);
        assert_eq!(upgraded.MaxAnisotropy, 16);

        let disabled = base.host_with_aniso(0);
        assert_eq!(disabled.Filter, D3D12_FILTER_MIN_MAG_MIP_LINEAR);
        assert_eq!(disabled.MaxAnisotropy, 1);

        let point = Fields { mag: 0, min: 0, mip: 1, ..base }.host_with_aniso(16);
        assert_eq!(point.Filter, D3D12_FILTER_MIN_MAG_MIP_POINT);
        assert_eq!(point.MaxAnisotropy, 1);

        let compare = Fields { compare: 4, ..base }.host_with_aniso(16);
        assert_eq!(compare.Filter, D3D12_FILTER_COMPARISON_MIN_MAG_MIP_LINEAR);
        assert_eq!(compare.MaxAnisotropy, 1);
    }

    #[test]
    fn dlss_auto_mip_bias_sharpens_rr_performance_without_overbias() {
        assert_eq!(dlss_auto_mip_bias(1920, 1920, true), 0.0);
        assert_eq!(dlss_auto_mip_bias(1920, 1920, false), 0.0);
        let sr_balanced = dlss_auto_mip_bias(1120, 1920, false);
        assert!((sr_balanced - (-1.73)).abs() < 0.02, "expected ~-1.73 at Balanced, got {sr_balanced}");
        let perf = dlss_auto_mip_bias(960, 1920, true);
        assert!((perf - (-1.95)).abs() < 0.01, "expected ~-1.95 at 0.5x, got {perf}");
        assert!((dlss_auto_mip_bias(960, 1920, false) - perf).abs() < 1e-6);
        assert!(tex_stream_mip_bias_reach(-1.0) > 1.99 && tex_stream_mip_bias_reach(0.0) == 1.0);
        let ultra = dlss_auto_mip_bias(640, 1920, true);
        assert!(ultra >= -3.0 && ultra < perf);
    }
}
