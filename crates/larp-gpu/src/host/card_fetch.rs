//! Fused `uint4` `CARD_COMPARE_AND_FETCH` compute shader (`LARP_FUSED_CARD_FETCH`).
//! Eliminates the intermediate `differs` UAV barrier and second dispatch per flight.

use std::sync::OnceLock;
use windows::Win32::Graphics::Direct3D12::{
    D3D12_COMPUTE_PIPELINE_STATE_DESC, D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
    D3D12_DESCRIPTOR_RANGE_TYPE_UAV, D3D12_PIPELINE_STATE_FLAGS, D3D12_ROOT_PARAMETER,
    D3D12_ROOT_PARAMETER_0, D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
    D3D12_ROOT_PARAMETER_TYPE_SRV, D3D12_ROOT_PARAMETER_TYPE_UAV, D3D12_ROOT_SIGNATURE_DESC,
    D3D12_ROOT_SIGNATURE_FLAGS, D3D12_SHADER_BYTECODE, D3D12_SHADER_VISIBILITY_ALL,
    D3D_ROOT_SIGNATURE_VERSION_1_0, D3D12SerializeRootSignature, ID3D12Device,
    ID3D12PipelineState, ID3D12RootSignature,
};

#[inline]
pub(crate) fn fused_card_fetch_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_FUSED_CARD_FETCH").as_deref() == Ok("1"))
}

#[inline]
pub(crate) fn all_16_aligned(size: u64) -> bool {
    size != 0 && size.is_multiple_of(16)
}

pub(crate) const CARD_COMPARE_AND_FETCH: &str = r#"
#define SLOT_VEC4 4097u
#define NONE 0xffffffffu
cbuffer Span : register(b0) {
    uint first;
    uint skew;
    uint size;
    uint pieces;
    uint out_at;
    uint landed;
    uint slots;
    uint groups;
    uint compare;
};
StructuredBuffer<uint4> now : register(t0);
RWStructuredBuffer<uint> hashes : register(u0);
RWStructuredBuffer<uint> differs : register(u1);
RWStructuredBuffer<uint> table : register(u2);
RWStructuredBuffer<uint4> fetched : register(u3);
groupshared uint4 part[64];
groupshared uint ticket;
[numthreads(64, 1, 1)]
void main(uint3 group : SV_GroupID, uint t : SV_GroupIndex) {
    [loop]
    for (uint i = group.x; i < pieces; i += groups) {
        uint piece = first + i;
        uint lo = piece * 65536u;
        lo = lo > skew ? lo - skew : 0u;
        uint hi = min((piece + 1u) * 65536u - skew, size);
        lo = lo & ~15u;
        hi = (hi + 15u) & ~15u;
        uint4 h = uint4(0x9E3779B9u, 0x85EBCA6Bu, 0xC2B2AE35u, 0x27D4EB2Fu) ^ ((t + 1u) * 0x9E3779B1u);
        [loop]
        for (uint at = lo + t * 16u; at < hi; at += 1024u) {
            uint4 v = now[at >> 4u];
            h = (h ^ v) * uint4(0x01000193u, 0x9E3779B1u, 0x85EBCA77u, 0xC2B2AE3Du);
            h = h.yzwx ^ (h >> 15);
        }
        h = (h ^ (h >> 16)) * 0x85EBCA6Bu;
        h += h.yzwx;
        h = (h ^ (h >> 13)) * 0xC2B2AE35u;
        h += h.zwxy;
        h ^= h >> 16;
        part[t] = h;
        GroupMemoryBarrierWithGroupSync();
        if (t < 32u) part[t] += part[t + 32u];
        GroupMemoryBarrierWithGroupSync();
        if (t < 16u) part[t] += part[t + 16u];
        GroupMemoryBarrierWithGroupSync();
        if (t < 8u) part[t] += part[t + 8u];
        GroupMemoryBarrierWithGroupSync();
        if (t < 4u) part[t] += part[t + 4u];
        GroupMemoryBarrierWithGroupSync();
        if (t < 2u) part[t] += part[t + 2u];
        GroupMemoryBarrierWithGroupSync();
        if (t == 0u) {
            uint4 all = part[0] + part[1];
            uint hw = piece * 4u;
            uint4 old = uint4(hashes[hw], hashes[hw + 1u], hashes[hw + 2u], hashes[hw + 3u]);
            uint changed = any(all != old) ? 1u : 0u;
            differs[(out_at / 4u) + i] = changed;
            if (compare == 2u && changed != 0u) {
                hashes[hw] = all.x;
                hashes[hw + 1u] = all.y;
                hashes[hw + 2u] = all.z;
                hashes[hw + 3u] = all.w;
            }
            uint entry = NONE;
            if (changed != 0u) {
                uint k;
                InterlockedAdd(table[0], 1u, k);
                entry = k;
            }
            table[1u + (out_at / 4u) + i] = entry;
            ticket = entry;
        }
        GroupMemoryBarrierWithGroupSync();
        uint k = ticket;
        GroupMemoryBarrierWithGroupSync();
        if (k != NONE && (k - landed) < slots) {
            uint into = (k % slots) * SLOT_VEC4;
            [loop]
            for (uint at = lo + t * 16u; at < hi; at += 1024u) {
                fetched[into + ((at - lo) >> 4u)] = now[at >> 4u];
            }
        }
    }
}
"#;

pub(super) fn compile_fused(
    device: &ID3D12Device,
) -> Option<(ID3D12RootSignature, ID3D12PipelineState)> {
    use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
    use windows::Win32::Graphics::Direct3D::ID3DBlob;
    use windows::Win32::Graphics::Direct3D12::D3D12_ROOT_DESCRIPTOR;

    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    // SAFETY: static HLSL source string; output blobs owned by us.
    let compiled = unsafe {
        D3DCompile(
            CARD_COMPARE_AND_FETCH.as_ptr().cast(),
            CARD_COMPARE_AND_FETCH.len(),
            windows::core::s!("card compare and fetch"),
            None,
            None,
            windows::core::s!("main"),
            windows::core::s!("cs_5_1"),
            0,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    if let Err(e) = compiled {
        if let Some(errors) = errors {
            let text = unsafe {
                std::slice::from_raw_parts(
                    errors.GetBufferPointer().cast::<u8>(),
                    errors.GetBufferSize(),
                )
            };
            tracing::warn!(
                error = %e,
                "fused card compare+fetch shader compile failed, falling back to 2-pass: {}",
                String::from_utf8_lossy(text)
            );
        }
        return None;
    }
    let code = code?;
    let params = [
        D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                Constants: windows::Win32::Graphics::Direct3D12::D3D12_ROOT_CONSTANTS {
                    ShaderRegister: 0,
                    RegisterSpace: 0,
                    Num32BitValues: 9,
                },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        },
        D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_SRV,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                Descriptor: D3D12_ROOT_DESCRIPTOR { ShaderRegister: 0, RegisterSpace: 0 },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        },
        D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_UAV,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                Descriptor: D3D12_ROOT_DESCRIPTOR { ShaderRegister: 0, RegisterSpace: 0 },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        },
        D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_UAV,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                Descriptor: D3D12_ROOT_DESCRIPTOR { ShaderRegister: 1, RegisterSpace: 0 },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        },
        D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_UAV,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                Descriptor: D3D12_ROOT_DESCRIPTOR { ShaderRegister: 2, RegisterSpace: 0 },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        },
        D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_UAV,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                Descriptor: D3D12_ROOT_DESCRIPTOR { ShaderRegister: 3, RegisterSpace: 0 },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        },
    ];
    let desc = D3D12_ROOT_SIGNATURE_DESC {
        NumParameters: params.len() as u32,
        pParameters: params.as_ptr(),
        NumStaticSamplers: 0,
        pStaticSamplers: std::ptr::null(),
        Flags: D3D12_ROOT_SIGNATURE_FLAGS(0),
    };
    let mut sig_blob: Option<ID3DBlob> = None;
    let _ = (D3D12_DESCRIPTOR_RANGE_TYPE_SRV, D3D12_DESCRIPTOR_RANGE_TYPE_UAV);
    // SAFETY: valid root signature desc and blob outputs.
    unsafe {
        D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1_0, &mut sig_blob, None)
            .ok()?;
    }
    let sig_blob = sig_blob?;
    // SAFETY: valid serialized root signature blob and compiled CS bytecode.
    unsafe {
        let sig_bytes = std::slice::from_raw_parts(
            sig_blob.GetBufferPointer().cast::<u8>(),
            sig_blob.GetBufferSize(),
        );
        let root: ID3D12RootSignature = device.CreateRootSignature(0, sig_bytes).ok()?;
        let cs_bytes = std::slice::from_raw_parts(
            code.GetBufferPointer().cast::<u8>(),
            code.GetBufferSize(),
        );
        let pso: ID3D12PipelineState = device
            .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE {
                    pShaderBytecode: cs_bytes.as_ptr().cast(),
                    BytecodeLength: cs_bytes.len(),
                },
                NodeMask: 0,
                CachedPSO: Default::default(),
                Flags: D3D12_PIPELINE_STATE_FLAGS(0),
            })
            .ok()?;
        Some((root, pso))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fused_shader_compiles_with_d3dcompile_and_checks_alignment() {
        assert!(!all_16_aligned(0));
        assert!(!all_16_aligned(12));
        assert!(all_16_aligned(65536));
        assert_eq!(crate::host::INFLIGHT_SLOT, 4097 * 16);

        use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
        use windows::Win32::Graphics::Direct3D::ID3DBlob;
        let mut code: Option<ID3DBlob> = None;
        let mut errors: Option<ID3DBlob> = None;
        let res = unsafe {
            D3DCompile(
                CARD_COMPARE_AND_FETCH.as_ptr().cast(),
                CARD_COMPARE_AND_FETCH.len(),
                windows::core::s!("card_compare_and_fetch_test"),
                None,
                None,
                windows::core::s!("main"),
                windows::core::s!("cs_5_1"),
                0,
                0,
                &mut code,
                Some(&mut errors),
            )
        };
        assert!(res.is_ok(), "CARD_COMPARE_AND_FETCH failed to compile: {res:?}");
        assert!(code.is_some());
    }
}
