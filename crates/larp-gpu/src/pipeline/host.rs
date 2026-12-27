//! Host pipelines for title pipelines (decision 0007, step 3): the
//! title's graphics state with the translated shaders, under a root
//! signature of our own that the translated shaders' bindings define
//! (`larp_shader::emit`): per stage one block of root constants for the
//! user data, root views for the title's root views, static samplers for
//! the immediate samplers, and directly indexed heaps.

use std::borrow::Cow;
use std::ffi::{CStr, CString};
use std::sync::{Arc, OnceLock};

use larp_shader::emit::{ROOT_CBV_SPACE, SAMPLER_SPACE, USER_DATA_SPACE};
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::PCSTR;

use super::{Shader, Translated};
use crate::host::host;

#[cfg(test)]
#[path = "host/tests.rs"]
mod rect_fallback_tests;

/// A stream's graphics state, owned (the title's stream lives only for the
/// creation call). Subobjects the stream leaves out keep D3D12's defaults.
pub(crate) struct GraphicsState {
    blend: D3D12_BLEND_DESC,
    sample_mask: u32,
    rasterizer: D3D12_RASTERIZER_DESC,
    depth: D3D12_DEPTH_STENCIL_DESC,
    depth_bounds: bool,
    /// Input elements, their names pointing into `names`.
    inputs: Vec<D3D12_INPUT_ELEMENT_DESC>,
    names: Vec<CString>,
    strip_cut: D3D12_INDEX_BUFFER_STRIP_CUT_VALUE,
    pub(crate) topology: D3D12_PRIMITIVE_TOPOLOGY_TYPE,
    pub(crate) targets: D3D12_RT_FORMAT_ARRAY,
    depth_format: DXGI_FORMAT,
    samples: DXGI_SAMPLE_DESC,
    /// The depth bias as the title gave it, and whether its depth has 16 bits
    /// where the host's has 24 ([`Self::scale_bias`]).
    title_bias: i32,
    narrow_depth: bool,
}

// SAFETY: `inputs`'s `SemanticName` pointers reference the `CString` heap buffers owned by
// `names`; after construction the state is only read.
unsafe impl Send for GraphicsState {}
// SAFETY: as above.
unsafe impl Sync for GraphicsState {}

impl Default for GraphicsState {
    fn default() -> Self {
        let target = D3D12_RENDER_TARGET_BLEND_DESC {
            SrcBlend: D3D12_BLEND_ONE,
            DestBlend: D3D12_BLEND_ZERO,
            BlendOp: D3D12_BLEND_OP_ADD,
            SrcBlendAlpha: D3D12_BLEND_ONE,
            DestBlendAlpha: D3D12_BLEND_ZERO,
            BlendOpAlpha: D3D12_BLEND_OP_ADD,
            LogicOp: D3D12_LOGIC_OP_NOOP,
            RenderTargetWriteMask: D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8,
            ..Default::default()
        };
        let keep = D3D12_DEPTH_STENCILOP_DESC {
            StencilFailOp: D3D12_STENCIL_OP_KEEP,
            StencilDepthFailOp: D3D12_STENCIL_OP_KEEP,
            StencilPassOp: D3D12_STENCIL_OP_KEEP,
            StencilFunc: D3D12_COMPARISON_FUNC_ALWAYS,
        };
        GraphicsState {
            blend: D3D12_BLEND_DESC {
                RenderTarget: [target; 8],
                ..Default::default()
            },
            sample_mask: u32::MAX,
            rasterizer: D3D12_RASTERIZER_DESC {
                FillMode: D3D12_FILL_MODE_SOLID,
                CullMode: D3D12_CULL_MODE_BACK,
                DepthClipEnable: true.into(),
                ..Default::default()
            },
            depth: D3D12_DEPTH_STENCIL_DESC {
                DepthEnable: true.into(),
                DepthWriteMask: D3D12_DEPTH_WRITE_MASK_ALL,
                DepthFunc: D3D12_COMPARISON_FUNC_LESS,
                StencilReadMask: 0xff,
                StencilWriteMask: 0xff,
                FrontFace: keep,
                BackFace: keep,
                ..Default::default()
            },
            depth_bounds: false,
            inputs: Vec::new(),
            names: Vec::new(),
            strip_cut: D3D12_INDEX_BUFFER_STRIP_CUT_VALUE_DISABLED,
            topology: D3D12_PRIMITIVE_TOPOLOGY_TYPE_UNDEFINED,
            targets: D3D12_RT_FORMAT_ARRAY::default(),
            depth_format: DXGI_FORMAT_UNKNOWN,
            samples: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            title_bias: 0,
            narrow_depth: false,
        }
    }
}

/// The title's `D16_UNORM_S8_UINT`, which the host has as `D24_UNORM_S8_UINT`.
const D16_S8: u32 = 118;

/// Integer render target formats: D3D12 cannot blend into them.
fn integer_format(f: DXGI_FORMAT) -> bool {
    matches!(
        f,
        DXGI_FORMAT_R32G32B32A32_UINT
            | DXGI_FORMAT_R32G32B32A32_SINT
            | DXGI_FORMAT_R32G32B32_UINT
            | DXGI_FORMAT_R32G32B32_SINT
            | DXGI_FORMAT_R16G16B16A16_UINT
            | DXGI_FORMAT_R16G16B16A16_SINT
            | DXGI_FORMAT_R32G32_UINT
            | DXGI_FORMAT_R32G32_SINT
            | DXGI_FORMAT_R10G10B10A2_UINT
            | DXGI_FORMAT_R8G8B8A8_UINT
            | DXGI_FORMAT_R8G8B8A8_SINT
            | DXGI_FORMAT_R16G16_UINT
            | DXGI_FORMAT_R16G16_SINT
            | DXGI_FORMAT_R32_UINT
            | DXGI_FORMAT_R32_SINT
            | DXGI_FORMAT_R8G8_UINT
            | DXGI_FORMAT_R8G8_SINT
            | DXGI_FORMAT_R16_UINT
            | DXGI_FORMAT_R16_SINT
            | DXGI_FORMAT_R8_UINT
            | DXGI_FORMAT_R8_SINT
    )
}

/// The title's blend state as the host takes it: blending off on integer
/// render targets. The console ignores blending there, and titles leave it
/// on (the world sets it on an `R8_UINT` target), but D3D12 does not allow
/// it: vkd3d-proton refuses such a pipeline with `E_INVALIDARG` ("using
/// integer format is not supported"), and its draws are lost. With one
/// description for every target, each target gets its own copy so the
/// others keep theirs.
fn host_blend(blend: &D3D12_BLEND_DESC, targets: &D3D12_RT_FORMAT_ARRAY) -> D3D12_BLEND_DESC {
    let count = (targets.NumRenderTargets as usize).min(8);
    let per_target = blend.IndependentBlendEnable.as_bool();
    let blends = |i: usize| {
        blend.RenderTarget[if per_target { i } else { 0 }]
            .BlendEnable
            .as_bool()
    };
    if !(0..count).any(|i| integer_format(targets.RTFormats[i]) && blends(i)) {
        return *blend;
    }
    let mut host = *blend;
    if !per_target {
        host.IndependentBlendEnable = true.into();
        host.RenderTarget = [blend.RenderTarget[0]; 8];
    }
    for i in 0..count {
        if integer_format(targets.RTFormats[i]) {
            host.RenderTarget[i].BlendEnable = false.into();
        }
    }
    host
}

impl GraphicsState {
    /// The depth bias counts the depth format's smallest steps: one of 16 bits is
    /// 256 of the host's 24. Off with `LARP_D16_BIAS=0`.
    fn scale_bias(&mut self) {
        static ON: OnceLock<bool> = OnceLock::new();
        let scaled = self.narrow_depth && *ON.get_or_init(|| crate::switch_on("LARP_D16_BIAS"));
        self.rasterizer.DepthBias = if scaled { self.title_bias.saturating_mul(256) } else { self.title_bias };
    }

    /// Takes in one subobject of a stream: its type, then its data at +4
    /// (+8 for those holding pointers). Whether it took anything from it.
    ///
    /// # Safety
    /// `at` points at a whole subobject of type `kind`.
    pub(crate) unsafe fn read(&mut self, kind: u32, at: *const u8) -> bool {
        // SAFETY: the caller passes a whole subobject.
        unsafe {
            let data = at.add(4);
            match kind {
                8 => self.blend = data.cast::<D3D12_BLEND_DESC>().read_unaligned(),
                9 => self.sample_mask = data.cast::<u32>().read_unaligned(),
                10 => {
                    self.rasterizer = data.cast::<D3D12_RASTERIZER_DESC>().read_unaligned();
                    self.title_bias = self.rasterizer.DepthBias;
                    self.scale_bias();
                }
                11 => {
                    self.depth = data.cast::<D3D12_DEPTH_STENCIL_DESC>().read_unaligned();
                    self.depth_bounds = false;
                }
                21 => {
                    let d = data.cast::<D3D12_DEPTH_STENCIL_DESC1>().read_unaligned();
                    self.depth_bounds = d.DepthBoundsTestEnable.as_bool();
                    self.depth = D3D12_DEPTH_STENCIL_DESC {
                        DepthEnable: d.DepthEnable,
                        DepthWriteMask: d.DepthWriteMask,
                        DepthFunc: d.DepthFunc,
                        StencilEnable: d.StencilEnable,
                        StencilReadMask: d.StencilReadMask,
                        StencilWriteMask: d.StencilWriteMask,
                        FrontFace: d.FrontFace,
                        BackFace: d.BackFace,
                    };
                }
                12 => {
                    let layout = at.add(8).cast::<D3D12_INPUT_LAYOUT_DESC>().read_unaligned();
                    if layout.pInputElementDescs.is_null() {
                        return false;
                    }
                    let elements = std::slice::from_raw_parts(
                        layout.pInputElementDescs,
                        layout.NumElements as usize,
                    );
                    self.names = elements
                        .iter()
                        .map(|e| CStr::from_ptr(e.SemanticName.0.cast()).to_owned())
                        .collect();
                    self.inputs = elements
                        .iter()
                        .zip(&self.names)
                        .map(|(e, name)| D3D12_INPUT_ELEMENT_DESC {
                            SemanticName: PCSTR(name.as_ptr().cast()),
                            Format: DXGI_FORMAT(
                                crate::resource::pc_format(e.Format.0 as u32) as i32
                            ),
                            ..*e
                        })
                        .collect();
                }
                13 => {
                    self.strip_cut =
                        D3D12_INDEX_BUFFER_STRIP_CUT_VALUE(data.cast::<i32>().read_unaligned())
                }
                14 => {
                    self.topology =
                        D3D12_PRIMITIVE_TOPOLOGY_TYPE(data.cast::<i32>().read_unaligned())
                }
                15 => {
                    self.targets = data.cast::<D3D12_RT_FORMAT_ARRAY>().read_unaligned();
                    for f in &mut self.targets.RTFormats {
                        f.0 = crate::resource::target_format(crate::resource::pc_format(
                            f.0 as u32,
                        )) as i32;
                    }
                }
                16 => {
                    let f = data.cast::<u32>().read_unaligned();
                    self.depth_format = DXGI_FORMAT(crate::resource::pc_format(f) as i32);
                    self.narrow_depth = f == D16_S8;
                    self.scale_bias();
                }
                17 => self.samples = data.cast::<DXGI_SAMPLE_DESC>().read_unaligned(),
                _ => return false,
            }
        }
        true
    }

    /// Installs input layout elements directly from owned semantic names and
    /// `[semantic_index, format, input_slot, aligned_byte_offset, input_slot_class, instance_data_step_rate]`
    /// records (matching `read(12, ...)` without an intermediate copy).
    pub(crate) fn set_input_layout(
        &mut self,
        names: Vec<CString>,
        fields: impl IntoIterator<Item = [u32; 6]>,
    ) {
        self.names = names;
        self.inputs = self
            .names
            .iter()
            .zip(fields)
            .map(|(name, f)| D3D12_INPUT_ELEMENT_DESC {
                SemanticName: PCSTR(name.as_ptr().cast()),
                SemanticIndex: f[0],
                Format: DXGI_FORMAT(crate::resource::pc_format(f[1]) as i32),
                InputSlot: f[2],
                AlignedByteOffset: f[3],
                InputSlotClass: D3D12_INPUT_CLASSIFICATION(f[4] as i32),
                InstanceDataStepRate: f[5],
            })
            .collect();
    }

    /// Whether the draws are a pass over the screen:
    /// no vertex input, no depth or stencil test, a target, triangles. Such
    /// passes fill what later passes and frames read, so one is never
    /// skipped while its pipeline is made (`make::ready`).
    pub(crate) fn screen_pass(&self) -> bool {
        self.inputs.is_empty()
            && (self.depth_format == DXGI_FORMAT_UNKNOWN
                || (!self.depth.DepthEnable.as_bool() && !self.depth.StencilEnable.as_bool()))
            && self.targets.NumRenderTargets > 0
            && self.topology == D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE
    }

    /// Whether the draws are the scene's own geometry: colour written against
    /// a depth buffer, drawn anew every frame. Depth alone is left out (a
    /// shadow map may be kept for many frames), and so is what has no depth
    /// buffer (it may be composed once and kept).
    pub(crate) fn scene_geometry(&self) -> bool {
        self.targets.NumRenderTargets > 0 && self.depth_format != DXGI_FORMAT_UNKNOWN && !self.screen_pass()
    }

    /// Everything the state holds, as text: part of a pipeline's name in
    /// its blob on disk and of the key a title pipeline has across runs.
    pub(crate) fn describe(&self) -> String {
        let inputs: Vec<String> = self
            .inputs
            .iter()
            .zip(&self.names)
            .map(|(e, name)| {
                format!(
                    "{name:?} {} {} {} {} {} {}",
                    e.SemanticIndex, e.Format.0, e.InputSlot, e.AlignedByteOffset, e.InputSlotClass.0, e.InstanceDataStepRate
                )
            })
            .collect();
        let bounds = if self.depth_bounds {
            " depth-bounds"
        } else {
            ""
        };
        format!(
            "{:?} {} {:?} {:?}{bounds} {inputs:?} {} {} {:?} {} {:?}",
            self.blend,
            self.sample_mask,
            self.rasterizer,
            self.depth,
            self.strip_cut.0,
            self.topology.0,
            self.targets,
            self.depth_format.0,
            self.samples
        )
    }

    /// Hashes the exact same bytes as [`Self::describe`] without allocating a `String`.
    pub(crate) fn hash_description(&self, h: &mut blake3::Hasher) {
        use std::fmt::Write as _;

        struct HashWriter<'a>(&'a mut blake3::Hasher);
        impl std::fmt::Write for HashWriter<'_> {
            fn write_str(&mut self, s: &str) -> std::fmt::Result {
                self.0.update(s.as_bytes());
                Ok(())
            }
        }

        struct EscapedWriter<'a>(&'a mut blake3::Hasher);
        impl std::fmt::Write for EscapedWriter<'_> {
            fn write_str(&mut self, s: &str) -> std::fmt::Result {
                let bytes = s.as_bytes();
                let mut start = 0;
                for (idx, ch) in s.char_indices() {
                    if matches!(ch, '"' | '\\') || !(' '..='~').contains(&ch) {
                        if idx > start {
                            self.0.update(&bytes[start..idx]);
                        }
                        let mut buf = [0u8; 4];
                        for escaped in s[idx..idx + ch.len_utf8()].escape_debug() {
                            self.0.update(escaped.encode_utf8(&mut buf).as_bytes());
                        }
                        start = idx + ch.len_utf8();
                    }
                }
                if start < bytes.len() {
                    self.0.update(&bytes[start..]);
                }
                Ok(())
            }
        }

        let bounds = if self.depth_bounds { " depth-bounds" } else { "" };
        let mut w = HashWriter(h);
        let _ = write!(
            w,
            "{:?} {} {:?} {:?}{bounds} [",
            self.blend, self.sample_mask, self.rasterizer, self.depth,
        );
        for (i, (e, name)) in self.inputs.iter().zip(&self.names).enumerate() {
            if i > 0 {
                w.0.update(b", ");
            }
            w.0.update(b"\"");
            let mut ew = EscapedWriter(w.0);
            let _ = write!(
                ew,
                "{name:?} {} {} {} {} {} {}",
                e.SemanticIndex,
                e.Format.0,
                e.InputSlot,
                e.AlignedByteOffset,
                e.InputSlotClass.0,
                e.InstanceDataStepRate
            );
            w.0.update(b"\"");
        }
        let _ = write!(
            w,
            "] {} {} {:?} {} {:?}",
            self.strip_cut.0, self.topology.0, self.targets, self.depth_format.0, self.samples
        );
    }

    fn depth1(&self) -> D3D12_DEPTH_STENCIL_DESC1 {
        let d = &self.depth;
        D3D12_DEPTH_STENCIL_DESC1 {
            DepthEnable: d.DepthEnable,
            DepthWriteMask: d.DepthWriteMask,
            DepthFunc: d.DepthFunc,
            StencilEnable: d.StencilEnable,
            StencilReadMask: d.StencilReadMask,
            StencilWriteMask: d.StencilWriteMask,
            FrontFace: d.FrontFace,
            BackFace: d.BackFace,
            DepthBoundsTestEnable: self.depth_bounds.into(),
        }
    }

    /// The vertex buffer slots the input layout reads.
    fn slots(&self) -> u32 {
        self.inputs
            .iter()
            .fold(0, |m, e| m | 1 << e.InputSlot.min(31))
    }

    /// The input elements with their byte offsets worked out.
    fn elements(&self) -> Vec<Input> {
        let mut next = [0u32; 32];
        self.inputs
            .iter()
            .map(|e| {
                let slot = e.InputSlot.min(31) as usize;
                let format = e.Format.0 as u32;
                let offset = if e.AlignedByteOffset == D3D12_APPEND_ALIGNED_ELEMENT {
                    next[slot]
                } else {
                    e.AlignedByteOffset
                };
                let bytes = crate::resource::element(format).map_or(0, |(b, _)| b as u32);
                next[slot] = offset + bytes;
                Input {
                    slot: slot as u32,
                    offset,
                    format,
                    per_instance: e.InputSlotClass == D3D12_INPUT_CLASSIFICATION_PER_INSTANCE_DATA,
                }
            })
            .collect()
    }
}

/// One input element: vertex buffer slot, byte offset, format.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Input {
    pub(crate) slot: u32,
    pub(crate) offset: u32,
    pub(crate) format: u32,
    pub(crate) per_instance: bool,
}

/// The console's own primitive topology types.
const RECTANGLES: i32 = 19;
const QUADS: i32 = 32;

/// Number of mesh+pixel pipelines built with a shrunk pruned mesh shader.
pub(crate) static MESH_PRUNED_PIPELINES: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
/// Number of mesh+pixel pipelines that run their programs' packed variants, and of those listed
/// for it that run as translated ([`packs`]).
pub(crate) static MESH_PACKED_PIPELINES: [std::sync::atomic::AtomicU64; 2] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 2];
pub(crate) static WAVE32_SPLIT_PIPELINES: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
pub(crate) static EARLY_DEPTH_PIPELINES: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

/// A stage's bundle of promoted table SRVs or UAVs: one root descriptor table
/// of `count` views in consecutive registers.
pub(crate) struct BundlePlan {
    pub(crate) param: u32,
    pub(crate) count: u8,
    pub(crate) views: Vec<(u8, u8, u8, u32, u8)>,
}

/// One stage of a host pipeline and where its bindings go.
pub(crate) struct Stage {
    pub(crate) shader: Arc<Shader>,
    /// Optional translation made for this pipeline's stage (mesh outputs pruned or packed).
    pub(crate) own: Option<Arc<super::Translated>>,
    /// The variant `own` is.
    pub(crate) variant: Option<super::Variant>,
    /// The root parameter of its user data, and its size in dwords.
    pub(crate) user_data: Option<(u32, u32)>,
    /// Root parameters of its root views: (title root parameter, ours).
    pub(crate) root_cbvs: Vec<(u8, u32)>,
    /// Promoted static table CBVs: `(table_slot, entry, ours)`.
    pub(crate) promoted_cbvs: Vec<(u8, u32, u32)>,
    /// Promoted static constant-offset table buffer SRVs:
    /// `(srv_idx, table_slot, entry, max_bytes, ours)`.
    pub(crate) promoted_srvs: Vec<(u8, u8, u32, u32, u32)>,
    /// Promoted 1-DWORD descriptor-table SRVs (`space2`):
    /// `(raw_shift_idx_or_ff, table_slot, entry, shape, ours)`.
    pub(crate) promoted_table_srvs: Vec<(u8, u8, u32, u8, u32)>,
    /// Bundled promoted table SRVs behind one root descriptor table.
    pub(crate) promoted_bundle: Option<BundlePlan>,
    /// Promoted 1-DWORD descriptor-table UAVs (`space2`):
    /// `(raw_shift_idx_or_ff, table_slot, entry, shape, ours)`.
    pub(crate) promoted_table_uavs: Vec<(u8, u8, u32, u8, u32)>,
    /// Bundled promoted table UAVs behind one root descriptor table.
    pub(crate) promoted_uav_bundle: Option<BundlePlan>,
    pub(crate) root_srvs: Vec<(u8, u32)>,
    /// Root UAVs: one-view tables.
    pub(crate) root_uavs: Vec<(u8, u32)>,
    /// The program walks structures by the sites table
    /// (`larp_shader::emit::sites::listed`) and binds no host structure
    /// view: what `crate::rt::walks_bound` is told of at each bind.
    pub(crate) walks_listed: bool,
    /// Its replacement picks structures from the view heap
    /// (`crate::shader_replace::heap_structures`): each bind keeps what the
    /// heap's structure slots show (`crate::rt::heap_structures`).
    pub(crate) heap_structures: bool,
    /// The stage runs its program's quad mask variant (`Shader::quad_translated`).
    pub(crate) quad: bool,
    /// Whether this stage runs its unpromoted (`lean`) translation.
    pub(crate) lean: bool,
    /// What a bind reads of the stage's program ([`Plan`]).
    pub(crate) plan: Arc<Plan>,
}

/// What a bind of a stage reads of its program alone, laid out once when
/// the host pipeline is made (`crate::draw`'s `bind` and `table_lists`).
pub(crate) struct Plan {
    /// It reads its view tables through lists (`t<SLOT_TABLES>`).
    pub(crate) lists: bool,
    /// It reads title memory by address (`t<SLOT_MEMORY>`); it traces a
    /// host structure (a structure view's root SRV).
    pub(crate) memory: bool,
    pub(crate) structures: bool,
    pub(crate) raw_mode: bool,
    /// The root SRV slots whose raw view's early bytes the shader adds
    /// (`USER_VIEW_BIAS`), one bit per slot.
    pub(crate) biased: [u64; 4],
    /// The user-data entry that holds structure view k's title address:
    /// (root parameter, dword).
    pub(crate) structure_user: [Option<(u8, u32)>; larp_shader::emit::sites::RTAS_VIEWS as usize],
    /// The used-resource entries read through tables.
    pub(crate) table_used: Vec<larp_shader::UsedResource>,
    /// The tables whose user-data dword the stage reads or whose entries it
    /// names, by root parameter in order.
    pub(crate) tables: Vec<TablePlan>,
    /// Title root slot masks (< 64 && < SLOT_RTAS) for W12.1 delta-bind.
    pub(crate) table_root_mask: u64,
    pub(crate) indexed_const_mask: u64,
    #[allow(dead_code)]
    pub(crate) view_root_mask: u64,
    pub(crate) user_data_mask: u64,
    pub(crate) all_roots_mask: u64,
}

/// One table of a [`Plan`].
pub(crate) struct TablePlan {
    pub(crate) slot: u8,
    /// Its used-resource entries.
    pub(crate) used: Vec<larp_shader::UsedResource>,
    /// The kind the stage names entry k as (its first used-resource entry
    /// there), for k up to the highest entry it names.
    pub(crate) named: Vec<Option<larp_shader::ResourceType>>,
    /// The entries it names, a bit each (entry k: bit k % 64 of word
    /// k / 64): what a bind tests a list's owed entries against.
    pub(crate) named_bits: Vec<u64>,
    /// The views it picks by a root constant (`root_indexed_views`).
    pub(crate) indexed: Vec<larp_shader::resource::RootIndexedView>,
    /// The entries the shader moves halves through (`half_views`), in order,
    /// each once; and their dwords as the shader gives them.
    pub(crate) halves: Vec<u32>,
    pub(crate) half_dwords: Vec<u32>,
    /// The entries whose dword the shader takes as a view's slot alone
    /// (`slot_views`), as bits (entry k is bit k % 64 of word k / 64);
    /// `every_slot`: every entry of the table. At the others a buffer
    /// view's bytes may be named by their place.
    pub(crate) slot_bits: Vec<u64>,
    pub(crate) every_slot: bool,
    /// The constant views in the table the shader reads (`constant_reads`):
    /// dword of the view, end of its reads at fixed offsets, reads at
    /// computed ones. Diagnostics builds.
    #[cfg(feature = "diagnostics")]
    pub(crate) constant_reads: Vec<(u32, u32, u32)>,
}

impl Plan {
    pub(super) fn of(t: &Translated) -> Plan {
        use larp_shader::RootType;
        use larp_shader::emit::{SLOT_MEMORY, SLOT_TABLES, USER_VIEW_ADDRESS, USER_VIEW_BIAS, sites};
        #[inline(always)]
        fn title_slot_bit(slot: u32) -> u64 {
            if slot < 64 && slot < u32::from(sites::SLOT_RTAS) {
                1u64 << slot
            } else {
                0
            }
        }
        let host = &t.host;
        let mut biased = [0u64; 4];
        for u in host.user_data.iter().filter(|u| u.root == RootType::Other(USER_VIEW_BIAS)) {
            biased[usize::from(u.slot / 64)] |= 1 << (u.slot % 64);
        }
        let mut structure_user = [None; sites::RTAS_VIEWS as usize];
        for (k, user) in structure_user.iter_mut().enumerate() {
            *user = host
                .user_data
                .iter()
                .find(|u| u.root == RootType::Other(sites::USER_RTAS + k as u32))
                .map(|u| (u.slot, u.dword));
        }
        let table_used: Vec<_> = t.used.iter().filter(|u| u.root == RootType::Table).copied().collect();
        let mut slots: Vec<u8> = host
            .user_data
            .iter()
            .filter(|u| u.root == RootType::Table)
            .map(|u| u.slot)
            .chain(table_used.iter().map(|u| u.slot))
            .collect();
        slots.sort_unstable();
        slots.dedup();
        let tables: Vec<TablePlan> = slots
            .into_iter()
            .map(|slot| {
                let used: Vec<_> = table_used.iter().filter(|u| u.slot == slot).copied().collect();
                let mut named = Vec::new();
                for u in &used {
                    let k = (u.table_offset_dwords / 8) as usize;
                    if named.len() <= k {
                        named.resize(k + 1, None);
                    }
                    named[k].get_or_insert(u.kind);
                }
                let mut named_bits = vec![0u64; named.len().div_ceil(64)];
                for (k, _) in named.iter().enumerate().filter(|(_, kind)| kind.is_some()) {
                    named_bits[k / 64] |= 1 << (k % 64);
                }
                let half_dwords: Vec<u32> = host.half_views.iter().filter(|h| h.0 == slot).map(|h| h.1).collect();
                let mut halves: Vec<u32> = half_dwords.iter().map(|d| d / 8).collect();
                halves.sort_unstable();
                halves.dedup();
                TablePlan {
                    slot,
                    used,
                    named,
                    named_bits,
                    indexed: host.root_indexed_views.iter().filter(|v| v.table_slot == slot).copied().collect(),
                    halves,
                    half_dwords,
                    slot_bits: {
                        let mut bits = Vec::new();
                        for v in host.slot_views.iter().filter(|v| v.0 == slot && v.1 != larp_shader::emit::EVERY_ENTRY) {
                            let at = v.1 as usize / 64;
                            if bits.len() <= at {
                                bits.resize(at + 1, 0u64);
                            }
                            bits[at] |= 1 << (v.1 % 64);
                        }
                        bits
                    },
                    every_slot: host.slot_views.contains(&(slot, larp_shader::emit::EVERY_ENTRY)),
                    #[cfg(feature = "diagnostics")]
                    constant_reads: host
                        .constant_reads
                        .iter()
                        .filter(|r| r.0 == slot)
                        .map(|&(_, dword, end, computed)| (dword, end, computed))
                        .collect(),
                }
            })
            .collect();
        let mut table_root_mask = 0u64;
        let mut indexed_const_mask = 0u64;
        for tp in &tables {
            table_root_mask |= title_slot_bit(u32::from(tp.slot));
            for idx in &tp.indexed {
                indexed_const_mask |= title_slot_bit(u32::from(idx.constant_slot));
            }
        }
        let mut view_root_mask = 0u64;
        for &s in host.root_cbvs.iter().chain(host.root_srvs.iter()).chain(host.root_uavs.iter()) {
            view_root_mask |= title_slot_bit(u32::from(s));
        }
        let mut user_data_mask = 0u64;
        for u in &host.user_data {
            let tracked = matches!(u.root, RootType::Table | RootType::Constants)
                || u.root == RootType::Other(USER_VIEW_BIAS)
                || u.root == RootType::Other(USER_VIEW_ADDRESS)
                || u.root == RootType::Other(USER_VIEW_ADDRESS + 1)
                || u.root == RootType::Other(larp_shader::emit::USER_RAW)
                || u.root == RootType::Other(larp_shader::emit::USER_RAW + 1)
                || u.root == RootType::Other(larp_shader::emit::USER_PROMOTED_SRV_SHIFTS);
            if tracked {
                user_data_mask |= title_slot_bit(u32::from(u.slot));
            }
        }
        let raw_mode = host.user_data.iter().any(|u| {
            matches!(
                u.root,
                RootType::Other(k)
                    if (larp_shader::emit::USER_RAW..larp_shader::emit::USER_RAW + 2).contains(&k)
            )
        });
        let all_roots_mask = table_root_mask | indexed_const_mask | view_root_mask | user_data_mask;
        Plan {
            lists: host.root_srvs.contains(&SLOT_TABLES),
            memory: host.root_srvs.contains(&SLOT_MEMORY),
            structures: host.root_srvs.iter().any(|&s| sites::is_rtas_slot(s)),
            raw_mode,
            biased,
            structure_user,
            table_used,
            tables,
            table_root_mask,
            indexed_const_mask,
            view_root_mask,
            user_data_mask,
            all_roots_mask,
        }
    }

    /// Whether the shader adds the early bytes of root SRV `slot`'s raw view.
    pub(crate) fn biased(&self, slot: u8) -> bool {
        self.biased[usize::from(slot / 64)] & 1 << (slot % 64) != 0
    }
}

impl Stage {
    #[inline(always)]
    pub(crate) fn translated(&self) -> &Translated {
        if let Some(own) = self.own.as_deref() {
            return own;
        }
        if self.lean {
            self.shader.unpromoted_translated()
        } else if self.quad {
            self.shader.quad_translated()
        } else {
            self.shader.translated()
        }
        .expect("host pipelines are made from translated shaders")
    }
}

fn sun_tile_lean_compute_guard(shaders: &[Arc<Shader>]) -> bool {
    const SUN_TILE_HASHES: [&str; 2] = ["2f03a2df10503cef", "9991e29feaa26e3e"];
    matches!(shaders, [cs] if cs.stage == "compute" && SUN_TILE_HASHES.contains(&cs.hash.as_str()))
}

fn lean_shader_list() -> &'static [String] {
    static LIST: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    LIST.get_or_init(|| {
        let mut list = Vec::new();
        for item in std::env::var("LARP_LEAN_SHADERS")
            .unwrap_or_default()
            .split(|c: char| c == ',' || c == ';' || c.is_whitespace())
        {
            if item.is_empty() {
                continue;
            }
            let hash = item
                .strip_prefix("0x")
                .or_else(|| item.strip_prefix("0X"))
                .unwrap_or(item)
                .to_ascii_lowercase();
            if hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit()) && !list.contains(&hash) {
                list.push(hash);
            }
        }
        if !list.is_empty() {
            tracing::info!(?list, "LARP_LEAN_SHADERS: these shaders run with unpromoted bindings");
        }
        list
    })
}

fn listed_lean(shaders: &[Arc<Shader>], list: &[String]) -> bool {
    !list.is_empty() && shaders.iter().any(|s| list.iter().any(|h| *h == s.hash))
}

/// How a graphics pipeline handles console `TOPO(19)` (`RECTANGLES`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum RectMode {
    /// Not a rectangle pipeline, or falls back to CPU vertex-buffer expansion.
    None,
    /// Completed in a host geometry stage (`larp_shader::emit::rect_list_gs`):
    /// draws go out as 3 vertices per rectangle.
    GeometryShader,
    /// Completed directly in a zero-GS vertex shader replacement: no GS stage
    /// is attached and `draw` / `indirect` expand counts `3 -> 6` vertices per
    /// rectangle into a native `TRIANGLELIST`.
    ExpandTriangles,
}

/// Vertex shader hashes whose replacement (`shaders/replace/<hash>.vertex.hlsl`)
/// expands each console 3-vertex rectangle into 6 triangle-list vertices without
/// a geometry shader, reading only system values (`SV_VertexID`/`SV_InstanceID`).
/// Sorted for binary search.
const ZERO_GS_RECT_VS: &[&str] = &[
    "1d7b30217b395cd8", // tiled-lighting TOPO(19) VS
    "23f70fe3863757dc", // tiled-lighting TOPO(19) VS
    "25ebc92075b62822", // tiled-lighting TOPO(19) VS
    "72c739b61097456d", // tiled-lighting TOPO(19) VS
    "e732a8b4bea4c0dd", // VS_TileGridDefaultPass (DoF composite)
];

/// Parsed DXBC `ISG1`/`OSG1` signature element for zero-GS compatibility checks.
struct DxbcSigElem<'a> {
    name: &'a [u8],
    index: u32,
    sys_val: u32,
    mask: u8,
    rw_mask: u8,
}

/// Parses a DXBC `ISG1`/`OSG1` part into its signature elements.
fn parse_dxbc_sig(part: &[u8]) -> Option<Vec<DxbcSigElem<'_>>> {
    let u32_at = |at: usize| -> Option<u32> {
        let bytes: [u8; 4] = part.get(at..at + 4)?.try_into().ok()?;
        Some(u32::from_le_bytes(bytes))
    };
    let count = u32_at(0)? as usize;
    let base = u32_at(4)? as usize;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let at = base.checked_add(32usize.checked_mul(i)?)?;
        let name_at = u32_at(at + 4)? as usize;
        let name = part.get(name_at..)?.split(|&b| b == 0).next()?;
        out.push(DxbcSigElem {
            name,
            index: u32_at(at + 8)?,
            sys_val: u32_at(at + 12)?,
            mask: *part.get(at + 24)?,
            rw_mask: *part.get(at + 25)?,
        });
    }
    Some(out)
}

/// Whether a `RECTANGLES` (`TOPO(19)`) pipeline can bypass `rect_list_gs` and
/// run in `RectMode::ExpandTriangles`.
fn zero_gs_rect_eligible(vs_hash: &str, vs_replaced: bool, vs_dxil: &[u8], ps_dxil: Option<&[u8]>) -> bool {
    if !vs_replaced || ZERO_GS_RECT_VS.binary_search(&vs_hash).is_err() {
        return false;
    }
    let Ok(vs) = larp_shader::Container::parse(vs_dxil) else {
        return false;
    };
    if let Some(isg) = vs.part(larp_shader::FourCC::ISG1) {
        let Some(inputs) = parse_dxbc_sig(isg.data) else {
            return false;
        };
        if inputs.iter().any(|e| e.sys_val == 0) {
            return false;
        }
    }
    let Some(osg) = vs.part(larp_shader::FourCC::OSG1).and_then(|p| parse_dxbc_sig(p.data)) else {
        return false;
    };
    if !osg.iter().any(|e| e.sys_val == 1) {
        return false;
    }
    let Some(ps_bytes) = ps_dxil else {
        return true;
    };
    let Ok(ps) = larp_shader::Container::parse(ps_bytes) else {
        return false;
    };
    const D3D_SHADER_REQUIRES_BARYCENTRICS: u32 = 0x2_0000;
    if let Some(sfi) = ps.part(larp_shader::FourCC::SFI0) {
        let Some(flags) = sfi.data.get(0..4).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes) else {
            return false;
        };
        if flags & D3D_SHADER_REQUIRES_BARYCENTRICS != 0 {
            return false;
        }
    }
    if let Some(isg) = ps.part(larp_shader::FourCC::ISG1) {
        let Some(inputs) = parse_dxbc_sig(isg.data) else {
            return false;
        };
        for inp in inputs {
            if inp.sys_val == 7 || inp.sys_val == 23 {
                return false;
            }
            if inp.sys_val == 0 && inp.rw_mask != 0 {
                let matched = osg.iter().any(|o| {
                    o.sys_val == 0
                        && o.index == inp.index
                        && o.name.eq_ignore_ascii_case(inp.name)
                        && (o.mask & inp.mask) == inp.mask
                });
                if !matched {
                    return false;
                }
            }
        }
    }
    true
}

pub(crate) struct HostPipeline {
    /// A compute pipeline (else graphics).
    pub(crate) compute: bool,
    /// A mesh pipeline (graphics without vertex input).
    pub(crate) mesh: bool,
    pub(crate) pso: ID3D12PipelineState,
    pub(crate) root: ID3D12RootSignature,
    /// Vertex, then pixel stage, or the compute stage.
    pub(crate) stages: Vec<Stage>,
    /// The vertex buffer slots it reads (bit per slot).
    pub(crate) slots: u32,
    pub(crate) inputs: Vec<Input>,
    /// How `RECTANGLES` (`TOPO(19)`) are completed on this pipeline.
    pub(crate) rects: RectMode,
    /// Its shaders, for reports of slow submissions.
    pub(crate) name: String,
    /// Its depth, stencil, cull and blend state in short, for the frame
    /// listing (empty for compute).
    #[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
    pub(crate) state: String,
    /// The title's sample count and sample mask for it (1 and all enabled for
    /// compute): what the quad sample mask is compared with
    /// (`crate::draw::State::quad_class`).
    pub(crate) samples: u32,
    pub(crate) sample_mask: u32,
    /// A quad mask variant (`super::quad_pipeline`) of a title pipeline with
    /// no pixel stage, which it was given (`super::quad_mask_stage`).
    pub(crate) quad_stage: bool,
    /// Its marks in the card's time spent in it goes under (`crate::cardzones::pipeline`): made at its
    /// first mark and kept for the run.
    pub(crate) card_name: std::sync::OnceLock<&'static str>,
    /// Its first bind is made by one thread at a time.
    pub(crate) first_bind: super::first_bind::FirstBind,
    /// Precomputed indirect-dispatch bound exemption for the first stage's shader hash.
    pub(crate) indirect_bound: Option<crate::indirect::Bound>,
}

/// How [`with_rect_fallback`] ended.
#[derive(Debug)]
enum Fallback<T> {
    /// Made, with the rectangle geometry stage if the `bool`.
    Made(T, bool),
    /// Its blob is on disk: not made now (`super::blobs::unless_on_disk`),
    /// and not refused.
    PassedOver,
    /// The host refused it.
    Refused(windows::core::Error),
}

/// A graphics pipeline by `make(with_gs)`: with the rectangle geometry
/// stage if `gs`, once more without it (after `retrying`) if the host
/// refused that. A creation `passed_over` says was passed over, the first
/// or the one without the geometry stage, is neither tried again nor
/// refused.
fn with_rect_fallback<T>(
    gs: bool,
    mut make: impl FnMut(bool) -> windows::core::Result<T>,
    passed_over: impl Fn() -> bool,
    retrying: impl FnOnce(),
) -> Fallback<T> {
    let made = make(gs);
    if made.is_err() && passed_over() {
        return Fallback::PassedOver;
    }
    let (made, gs) = match made {
        Err(_) if gs => {
            retrying();
            (make(false), false)
        }
        made => (made, gs),
    };
    match made {
        Ok(pso) => Fallback::Made(pso, gs),
        Err(_) if passed_over() => Fallback::PassedOver,
        Err(e) => Fallback::Refused(e),
    }
}

/// `LARP_REFUSE_PIPELINES=<hash>[:all],...` (a test switch): compute programs whose
/// pipelines are treated as refused by the host (`E_INVALIDARG`) for testing
/// indirect-execution safety guards (`crate::indirect`).
fn refusal_asked(hash: &str) -> bool {
    static LISTED: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    LISTED
        .get_or_init(|| refusals(&std::env::var("LARP_REFUSE_PIPELINES").unwrap_or_default()))
        .iter()
        .any(|h| h == hash)
}

/// The entries of `LARP_REFUSE_PIPELINES`: 16-digit lowercase hashes (an optional
/// `:all` suffix is accepted and stripped).
fn refusals(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .filter_map(|e| {
            let hash = e.strip_suffix(":all").unwrap_or(e);
            let ok = hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit());
            if !ok {
                tracing::warn!(entry = e, "LARP_REFUSE_PIPELINES: expects 16-digit shader hashes, this one is ignored");
            }
            ok.then(|| hash.to_ascii_lowercase())
        })
        .collect()
}

/// Logs a pipeline that gets no host pipeline, once per reason.
fn refuse(reason: &'static str, shaders: &[Arc<Shader>]) -> Option<HostPipeline> {
    static SEEN: std::sync::Mutex<Vec<&str>> = std::sync::Mutex::new(Vec::new());
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if !seen.contains(&reason) {
        seen.push(reason);
        tracing::warn!(?shaders, "host pipeline: none for this pipeline, {reason}");
    }
    None
}

/// Whether the pipeline of `shaders` is one whose two programs hand their 16-bit values over
/// packed (`larp_shader::emit::packs_halves`); not where either's code is a replacement's.
fn packs(shaders: &[Arc<Shader>]) -> bool {
    let of = |stage| shaders.iter().find(|s| s.stage == stage);
    let (Some(ms), Some(ps)) = (of("mesh"), of("pixel")) else { return false };
    let hash = |s: &Shader| u64::from_str_radix(&s.hash, 16).ok();
    let (Some(m), Some(p)) = (hash(ms), hash(ps)) else { return false };
    larp_shader::emit::packs_halves(m, p) && [ms, ps].iter().all(|s| s.translated().is_some_and(|t| !t.replaced))
}

/// The packed variants of a pipeline's mesh and pixel programs, with the rows `kept` of the
/// pruning: both or neither, as the two agree on what goes between them. None too where the
/// mesh program's outputs, now of `bytes`, get no smaller by it.
fn packed_pair(ms: &Shader, ps: &Shader, kept: (u64, u64), bytes: u64) -> Option<[(Arc<Translated>, super::Variant); 2]> {
    let variant = super::Variant { kept_vtx: kept.0, kept_prim: kept.1, packed: true };
    let [m, p] = [ms.translate_variant(false, variant)?, ps.translate_variant(false, variant)?];
    if m.host.ms_output_bytes >= bytes {
        return None;
    }
    let code = |s: &Shader, t: &Translated| s.dxil_bytes_for_stage(false, Some(variant), Some(t));
    let binds = |s: &Shader, t: &Translated| {
        s.translated().is_some_and(|plain| larp_shader::emit::same_bindings(&plain.host, &t.host))
    };
    if !(binds(ms, &m) && binds(ps, &p)) {
        tracing::warn!(?ms, ?ps, "packed halves: the bindings are not the plain programs', they run as translated");
        return None;
    }
    if !larp_shader::emit::signatures_agree(&*code(ms, &m)?, &*code(ps, &p)?) {
        tracing::warn!(?ms, ?ps, "packed halves: the two programs do not agree, they run as translated");
        return None;
    }
    Some([(m, variant), (p, variant)])
}

impl HostPipeline {
    /// A host pipeline for vertex and pixel shaders with the graphics
    /// state `g`, or for one compute shader. With `quad`, the quad mask
    /// variant of the graphics one (`super::quad_pipeline`).
    ///
    /// A mesh pipeline listed for it runs both programs' packed variants ([`packs`]), and runs as
    /// translated where either has none or the host refuses the pipeline.
    pub(crate) fn new(shaders: &[Arc<Shader>], g: Option<&GraphicsState>, quad: bool) -> Option<HostPipeline> {
        if !quad && packs(shaders) {
            let made = HostPipeline::of(shaders, g, false, true);
            let done = made.is_some() || super::blobs::passed_over();
            MESH_PACKED_PIPELINES[usize::from(!done)].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if done {
                return made;
            }
        }
        HostPipeline::of(shaders, g, quad, false)
    }

    /// [`Self::new`], with `packed` of the packed variants, or none.
    fn of(shaders: &[Arc<Shader>], g: Option<&GraphicsState>, quad: bool, packed: bool) -> Option<HostPipeline> {
        let _zone = larp_tracy::zone!("host pipeline", "{shaders:?}");
        // For the report when the host device is removed: what this thread
        // has on disk from here on.
        super::blobs::label(format!("{shaders:?}"));
        let find = |stage| shaders.iter().find(|s| s.stage == stage);
        let compute = match shaders {
            [cs] if cs.stage == "compute" => Some(cs),
            _ => None,
        };
        if compute.is_none()
            && shaders
                .iter()
                .any(|s| !matches!(s.stage, "vertex" | "pixel" | "mesh"))
        {
            return refuse(
                "only vertex, mesh, pixel and compute stages are translated",
                shaders,
            );
        }
        let mesh = find("mesh");
        if quad && compute.is_some() {
            return refuse("a quad mask variant of a compute pipeline", shaders);
        }
        // The variant's pixel stage where the pipeline has none.
        let quad_stage = match (quad, find("pixel"), mesh.or(find("vertex"))) {
            (true, None, Some(first)) => Some(super::quad_mask_stage(first)?),
            _ => None,
        };
        // Each stage, and whether it runs its program's quad mask variant.
        let stages = if let Some(cs) = compute {
            vec![(cs, D3D12_SHADER_VISIBILITY_ALL, false)]
        } else {
            let first = match (mesh, find("vertex")) {
                (Some(ms), _) => (ms, D3D12_SHADER_VISIBILITY_MESH, false),
                (None, Some(vs)) => (vs, D3D12_SHADER_VISIBILITY_VERTEX, false),
                (None, None) => return refuse("no vertex or mesh shader", shaders),
            };
            let mut stages = vec![first];
            stages.extend(find("pixel").map(|ps| (ps, D3D12_SHADER_VISIBILITY_PIXEL, quad)));
            stages.extend(quad_stage.as_ref().map(|ps| (ps, D3D12_SHADER_VISIBILITY_PIXEL, false)));
            stages
        };
        if mesh.is_some() && !host()?.mesh_shaders() {
            return refuse("the host GPU has no mesh shaders (or no shader model 6.6)", shaders);
        }
        fn translation(s: &Shader, quad: bool) -> Option<&Translated> {
            if quad { s.quad_translated() } else { s.translated() }
        }
        for &(s, _, quad) in &stages {
            translation(s, quad)?;
        }
        // Mesh-output pruning for eligible Mesh+Pixel and depth/shadow-only (`ps == None`) pipelines (`LARP_MESH_PRUNE`).
        let mut own_pair: [Option<(Arc<super::Translated>, super::Variant)>; 2] = [None, None];
        let min_bytes = larp_shader::emit::mesh_prune::mesh_prune_min_bytes();
        if quad_stage.is_none()
            && let Some(ms) = mesh
            && larp_shader::emit::mesh_prune::mesh_prune_enabled()
            && let Some(ms_t) = ms.translated()
            && ms_t.host.ms_output_bytes >= min_bytes
        {
            let ps = find("pixel");
            let ps_t = ps.and_then(|p| translation(p, quad));
            let (ps_ok, ps_vtx, ps_prim, ps_mask_known) = match ps_t {
                Some(t) => (!t.replaced, t.host.ps_consumed_vtx, t.host.ps_consumed_prim, t.host.ps_mask_known),
                None => (ps.is_none(), 0, 0, true),
            };
            if ps_ok
                && larp_shader::emit::mesh_prune::eligible_for_prune(
                    ms_t.replaced,
                    false,
                    !ms_t.host.ms_prune_eligible,
                    ps_mask_known,
                )
            {
                let (_tier, kept_vtx, kept_prim) = larp_shader::emit::mesh_prune::quantize_prune_tier(
                    ms_t.host.ms_vtx_mask,
                    ms_t.host.ms_prim_mask,
                    ps_vtx,
                    ps_prim,
                );
                if kept_vtx != ms_t.host.ms_vtx_mask || kept_prim != ms_t.host.ms_prim_mask {
                    let variant = super::Variant { kept_vtx, kept_prim, packed: false };
                    let p_ms = ms.translate_variant(false, variant);
                    let p_ps = match ps {
                        Some(p) => p.translate_variant(quad, variant),
                        None => None,
                    };
                    if let Some(p_ms) = p_ms
                        && (ps.is_none() || p_ps.is_some())
                        && p_ms.host.ms_output_bytes < ms_t.host.ms_output_bytes
                    {
                        own_pair = [Some((p_ms, variant)), p_ps.map(|t| (t, variant))];
                        MESH_PRUNED_PIPELINES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                }
            }
        }
        if packed {
            let (ms, ps) = (mesh?, find("pixel")?);
            // (masks of all ones prune nothing)
            let (kept, bytes) = match &own_pair[0] {
                Some((t, v)) => ((v.kept_vtx, v.kept_prim), t.host.ms_output_bytes),
                None => ((u64::MAX, u64::MAX), ms.translated()?.host.ms_output_bytes),
            };
            own_pair = packed_pair(ms, ps, kept, bytes)?.map(Some);
        }
        let host = host()?;

        // The root signature the translated shaders' bindings define.
        let mut params: Vec<D3D12_ROOT_PARAMETER1> = Vec::new();
        // The ranges table parameters point at, alive until the root
        // signature is made.
        let mut ranges: Vec<Box<D3D12_DESCRIPTOR_RANGE1>> = Vec::new();
        let mut samplers = Vec::new();
        let mut bound = Vec::new();
        // Where the driver keeps the static samplers (`super::samplers`).
        let mut places = Vec::new();
        let lean_pipeline = sun_tile_lean_compute_guard(shaders) || listed_lean(shaders, lean_shader_list());
        for &(shader, visibility, quad) in &stages {
            let own = match visibility {
                D3D12_SHADER_VISIBILITY_MESH => own_pair[0].as_ref(),
                D3D12_SHADER_VISIBILITY_PIXEL => own_pair[1].as_ref(),
                _ => None,
            };
            let translated = if lean_pipeline {
                shader.unpromoted_translated()
            } else {
                own.map(|(t, _)| t.as_ref())
                    .or_else(|| translation(shader, quad))
            }?;
            let t = &translated.host;
            if t.wave32_split {
                WAVE32_SPLIT_PIPELINES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            if t.early_depth {
                EARLY_DEPTH_PIPELINES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            let mut stage = Stage {
                shader: shader.clone(),
                own: if lean_pipeline { None } else { own.map(|(t, _)| Arc::clone(t)) },
                variant: if lean_pipeline { None } else { own.map(|(_, v)| *v) },
                user_data: None,
                root_cbvs: Vec::new(),
                promoted_cbvs: Vec::new(),
                promoted_srvs: Vec::new(),
                promoted_table_srvs: Vec::new(),
                promoted_bundle: None,
                promoted_table_uavs: Vec::new(),
                promoted_uav_bundle: None,
                root_srvs: Vec::new(),
                root_uavs: Vec::new(),
                walks_listed: !t.root_srvs.iter().any(|&s| larp_shader::emit::sites::is_rtas_slot(s))
                    && u64::from_str_radix(&shader.hash, 16).is_ok_and(larp_shader::emit::sites::listed),
                heap_structures: crate::shader_replace::heap_structures(&shader.hash),
                quad,
                lean: lean_pipeline,
                plan: translated.plan(),
            };
            let dwords = t.user_data_dwords();
            if dwords > 0 {
                stage.user_data = Some((params.len() as u32, dwords));
                params.push(D3D12_ROOT_PARAMETER1 {
                    ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
                    Anonymous: D3D12_ROOT_PARAMETER1_0 {
                        Constants: D3D12_ROOT_CONSTANTS {
                            ShaderRegister: 0,
                            RegisterSpace: USER_DATA_SPACE,
                            Num32BitValues: dwords,
                        },
                    },
                    ShaderVisibility: visibility,
                });
            }
            for (slots, kind, out) in [
                (
                    &t.root_cbvs,
                    D3D12_ROOT_PARAMETER_TYPE_CBV,
                    &mut stage.root_cbvs,
                ),
                (
                    &t.root_srvs,
                    D3D12_ROOT_PARAMETER_TYPE_SRV,
                    &mut stage.root_srvs,
                ),
                (
                    &t.root_uavs,
                    D3D12_ROOT_PARAMETER_TYPE_UAV,
                    &mut stage.root_uavs,
                ),
            ] {
                for &slot in slots {
                    let uav = kind == D3D12_ROOT_PARAMETER_TYPE_UAV;
                    // A one-view table: the title's root UAVs, a view of
                    // the buffer's host copy whose size bounds the shader's
                    // writes, and our table lists (`SLOT_TABLES`), which the
                    // view of the scratch chunk bounds. Everything else is a
                    // root descriptor: the title's root SRVs and constant
                    // views, at their bytes in the host copy
                    // (`crate::draw`), and ours (the tables of strides and
                    // of raw view shifts, the directory of title memory by
                    // address and its fault notes, ray tracing's).
                    let tabled = if uav {
                        !(slot == larp_shader::emit::SLOT_FAULTS
                            || slot == larp_shader::emit::sites::SLOT_RT_COUNTS
                            || crate::rt::is_positions_slot(slot))
                    } else {
                        kind == D3D12_ROOT_PARAMETER_TYPE_SRV && slot == larp_shader::emit::SLOT_TABLES
                    };
                    if tabled {
                        ranges.push(Box::new(D3D12_DESCRIPTOR_RANGE1 {
                            RangeType: if uav {
                                D3D12_DESCRIPTOR_RANGE_TYPE_UAV
                            } else {
                                D3D12_DESCRIPTOR_RANGE_TYPE_SRV
                            },
                            NumDescriptors: 1,
                            BaseShaderRegister: u32::from(slot),
                            RegisterSpace: ROOT_CBV_SPACE,
                            Flags: D3D12_DESCRIPTOR_RANGE_FLAG_DESCRIPTORS_VOLATILE
                                | D3D12_DESCRIPTOR_RANGE_FLAG_DATA_VOLATILE,
                            OffsetInDescriptorsFromTableStart: 0,
                        }));
                        let range: *const D3D12_DESCRIPTOR_RANGE1 = &**ranges.last()?;
                        out.push((slot, params.len() as u32));
                        params.push(D3D12_ROOT_PARAMETER1 {
                            ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                            Anonymous: D3D12_ROOT_PARAMETER1_0 {
                                DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE1 {
                                    NumDescriptorRanges: 1,
                                    pDescriptorRanges: range,
                                },
                            },
                            ShaderVisibility: visibility,
                        });
                        continue;
                    }
                    out.push((slot, params.len() as u32));
                    params.push(D3D12_ROOT_PARAMETER1 {
                        ParameterType: kind,
                        Anonymous: D3D12_ROOT_PARAMETER1_0 {
                            Descriptor: D3D12_ROOT_DESCRIPTOR1 {
                                ShaderRegister: u32::from(slot),
                                RegisterSpace: ROOT_CBV_SPACE,
                                Flags: D3D12_ROOT_DESCRIPTOR_FLAG_DATA_VOLATILE,
                            },
                        },
                        ShaderVisibility: visibility,
                    });
                }
            }
            for &(b_reg, table_slot, entry) in &t.promoted_cbvs {
                if let Some(&(_, param)) = stage.root_cbvs.iter().find(|&&(s, _)| s == b_reg) {
                    stage.promoted_cbvs.push((table_slot, entry, param));
                }
            }
            for &(t_reg, table_slot, entry, max_bytes) in &t.promoted_srvs {
                if let Some(&(_, param)) = stage.root_srvs.iter().find(|&&(s, _)| s == t_reg) {
                    let srv_idx = t_reg.saturating_sub(larp_shader::emit::PROMOTED_SRV_BASE);
                    stage.promoted_srvs.push((srv_idx, table_slot, entry, max_bytes, param));
                }
            }
            let bundle_count = usize::from(t.promoted_bundle).min(t.promoted_table_srvs.len());
            let split_at = t.promoted_table_srvs.len().saturating_sub(bundle_count);
            for &(t_reg, table_slot, entry, shape) in &t.promoted_table_srvs[..split_at] {
                let raw_idx = if shape & 0x7f == 11 { t_reg } else { u8::MAX };
                ranges.push(Box::new(D3D12_DESCRIPTOR_RANGE1 {
                    RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
                    NumDescriptors: 1,
                    BaseShaderRegister: u32::from(t_reg),
                    RegisterSpace: larp_shader::emit::PROMOTED_TABLE_SRV_SPACE,
                    Flags: D3D12_DESCRIPTOR_RANGE_FLAG_DESCRIPTORS_VOLATILE
                        | D3D12_DESCRIPTOR_RANGE_FLAG_DATA_VOLATILE,
                    OffsetInDescriptorsFromTableStart: 0,
                }));
                let range: *const D3D12_DESCRIPTOR_RANGE1 = &**ranges.last()?;
                let param = params.len() as u32;
                stage.promoted_table_srvs.push((raw_idx, table_slot, entry, shape, param));
                params.push(D3D12_ROOT_PARAMETER1 {
                    ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                    Anonymous: D3D12_ROOT_PARAMETER1_0 {
                        DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE1 {
                            NumDescriptorRanges: 1,
                            pDescriptorRanges: range,
                        },
                    },
                    ShaderVisibility: visibility,
                });
            }
            if bundle_count >= 2 {
                let bundled = &t.promoted_table_srvs[split_at..];
                let first_reg = bundled[0].0;
                ranges.push(Box::new(D3D12_DESCRIPTOR_RANGE1 {
                    RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
                    NumDescriptors: bundle_count as u32,
                    BaseShaderRegister: u32::from(first_reg),
                    RegisterSpace: larp_shader::emit::PROMOTED_TABLE_SRV_SPACE,
                    Flags: D3D12_DESCRIPTOR_RANGE_FLAG_DESCRIPTORS_VOLATILE
                        | D3D12_DESCRIPTOR_RANGE_FLAG_DATA_VOLATILE,
                    OffsetInDescriptorsFromTableStart: 0,
                }));
                let range: *const D3D12_DESCRIPTOR_RANGE1 = &**ranges.last()?;
                let param = params.len() as u32;
                let views = bundled
                    .iter()
                    .enumerate()
                    .map(|(i, &(t_reg, table_slot, entry, shape))| {
                        let raw_idx = if shape & 0x7f == 11 { t_reg } else { u8::MAX };
                        (i as u8, raw_idx, table_slot, entry, shape)
                    })
                    .collect();
                stage.promoted_bundle = Some(BundlePlan {
                    param,
                    count: bundle_count as u8,
                    views,
                });
                params.push(D3D12_ROOT_PARAMETER1 {
                    ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                    Anonymous: D3D12_ROOT_PARAMETER1_0 {
                        DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE1 {
                            NumDescriptorRanges: 1,
                            pDescriptorRanges: range,
                        },
                    },
                    ShaderVisibility: visibility,
                });
            }
            if !t.promoted_table_uavs.is_empty() {
                let consecutive = t.promoted_table_uavs.len() >= 2
                    && t.promoted_table_uavs
                        .windows(2)
                        .all(|w| w[1].0 == w[0].0 + 1);
                if consecutive {
                    let first_reg = t.promoted_table_uavs[0].0;
                    let count = t.promoted_table_uavs.len() as u8;
                    ranges.push(Box::new(D3D12_DESCRIPTOR_RANGE1 {
                        RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_UAV,
                        NumDescriptors: u32::from(count),
                        BaseShaderRegister: u32::from(first_reg),
                        RegisterSpace: larp_shader::emit::PROMOTED_TABLE_SRV_SPACE,
                        Flags: D3D12_DESCRIPTOR_RANGE_FLAG_DESCRIPTORS_VOLATILE
                            | D3D12_DESCRIPTOR_RANGE_FLAG_DATA_VOLATILE,
                        OffsetInDescriptorsFromTableStart: 0,
                    }));
                    let range: *const D3D12_DESCRIPTOR_RANGE1 = &**ranges.last()?;
                    let param = params.len() as u32;
                    let views = t
                        .promoted_table_uavs
                        .iter()
                        .enumerate()
                        .map(|(i, &(u_reg, table_slot, entry, shape))| {
                            let raw_idx = if shape & 0x7f == 11 { u_reg } else { u8::MAX };
                            (i as u8, raw_idx, table_slot, entry, shape)
                        })
                        .collect();
                    stage.promoted_uav_bundle = Some(BundlePlan { param, count, views });
                    params.push(D3D12_ROOT_PARAMETER1 {
                        ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                        Anonymous: D3D12_ROOT_PARAMETER1_0 {
                            DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE1 {
                                NumDescriptorRanges: 1,
                                pDescriptorRanges: range,
                            },
                        },
                        ShaderVisibility: visibility,
                    });
                } else {
                    for &(u_reg, table_slot, entry, shape) in &t.promoted_table_uavs {
                        let raw_idx = if shape & 0x7f == 11 { u_reg } else { u8::MAX };
                        ranges.push(Box::new(D3D12_DESCRIPTOR_RANGE1 {
                            RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_UAV,
                            NumDescriptors: 1,
                            BaseShaderRegister: u32::from(u_reg),
                            RegisterSpace: larp_shader::emit::PROMOTED_TABLE_SRV_SPACE,
                            Flags: D3D12_DESCRIPTOR_RANGE_FLAG_DESCRIPTORS_VOLATILE
                                | D3D12_DESCRIPTOR_RANGE_FLAG_DATA_VOLATILE,
                            OffsetInDescriptorsFromTableStart: 0,
                        }));
                        let range: *const D3D12_DESCRIPTOR_RANGE1 = &**ranges.last()?;
                        let param = params.len() as u32;
                        stage
                            .promoted_table_uavs
                            .push((raw_idx, table_slot, entry, shape, param));
                        params.push(D3D12_ROOT_PARAMETER1 {
                            ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                            Anonymous: D3D12_ROOT_PARAMETER1_0 {
                                DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE1 {
                                    NumDescriptorRanges: 1,
                                    pDescriptorRanges: range,
                                },
                            },
                            ShaderVisibility: visibility,
                        });
                    }
                }
            }
            places.extend(super::samplers::places(&host.device, &t.static_samplers));
            for (n, s) in t.static_samplers.iter().enumerate() {
                samplers.push(D3D12_STATIC_SAMPLER_DESC {
                    Filter: D3D12_FILTER(s.filter as i32),
                    AddressU: D3D12_TEXTURE_ADDRESS_MODE(s.address[0] as i32),
                    AddressV: D3D12_TEXTURE_ADDRESS_MODE(s.address[1] as i32),
                    AddressW: D3D12_TEXTURE_ADDRESS_MODE(s.address[2] as i32),
                    MipLODBias: s.mip_lod_bias,
                    MaxAnisotropy: s.max_anisotropy,
                    ComparisonFunc: D3D12_COMPARISON_FUNC(s.comparison as i32),
                    BorderColor: D3D12_STATIC_BORDER_COLOR(s.border as i32),
                    MinLOD: s.min_lod,
                    MaxLOD: s.max_lod,
                    ShaderRegister: n as u32,
                    RegisterSpace: SAMPLER_SPACE,
                    ShaderVisibility: visibility,
                });
            }
            bound.push(stage);
        }
        // Also carry the sampler places in the serialized root signature so
        // NVIDIA's driver cache cannot serve pre-#1858 entries (or another run's
        // places), and already-poisoned v2.0.x/v1.2.2/v1.2.3 blobs are bypassed.
        samplers.extend(super::samplers::sentinel(&places));
        let (root, root_blob) = match root_signature(host, &params, &samplers, compute.is_some()) {
            Ok(root) => root,
            Err(e) => {
                tracing::warn!(error = %e, ?shaders, "host root signature: refused");
                return None;
            }
        };
        // Only names the cached blobs from here on (`root_blob` is cached in `host.root_signatures`).
        let root_blob_key: Cow<'_, [u8]> = if places.is_empty() {
            Cow::Borrowed(&*root_blob)
        } else {
            Cow::Owned([&*root_blob, places.as_slice()].concat())
        };
        let dxils: Vec<Option<Arc<[u8]>>> = stages
            .iter()
            .zip(bound.iter())
            .map(|(&(s, _, quad), st)| {
                if st.lean {
                    s.unpromoted_dxil_bytes()
                } else {
                    s.dxil_bytes_for_stage(quad, st.variant, st.own.as_deref())
                }
            })
            .collect();
        if dxils.iter().any(Option::is_none) {
            tracing::warn!(?shaders, "host pipeline: shader DXIL unavailable");
            return None;
        }
        // (No shed after the making: a shader a pipeline asks for after
        // warmup is a hot one, held again by `dxil_bytes`.)
        let code = |i: usize| {
            dxils.get(i).and_then(|o| o.as_deref()).map_or(
                D3D12_SHADER_BYTECODE::default(),
                |bytes| D3D12_SHADER_BYTECODE {
                    pShaderBytecode: bytes.as_ptr().cast(),
                    BytecodeLength: bytes.len(),
                },
            )
        };
        if compute.is_some() {
            let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                // SAFETY: a borrowed pointer the description never releases.
                pRootSignature: unsafe { std::mem::transmute_copy(&root) },
                CS: code(0),
                ..Default::default()
            };
            let name = super::blobs::name("compute", &root_blob_key, &[code_slice(&code(0))], "");
            // Before the host compiles it: a crash in the driver's compiler
            // leaves this line without the "made" line after it.
            tracing::trace!(?shaders, "host pipeline: creating");
            let made = if refusal_asked(&shaders[0].hash) {
                Err(windows::core::Error::from(windows::Win32::Foundation::E_INVALIDARG))
            } else {
                super::blobs::pipeline(
                    &name,
                    "compute",
                    // SAFETY: the description points at live data; the cached
                    // blob outlives the call.
                    |cached| unsafe {
                        let _driver = crate::prep_meter::wave8::span(1);
                        super::guard::compute(&host.device, &*with_cached(&desc, cached, |d, c| d.CachedPSO = c), &name)
                    },
                )
            };
            let pso = match made {
                Ok(pso) => pso,
                Err(e) => {
                    tracing::warn!(error = %e, ?shaders, "host pipeline: refused");
                    host.log_messages();
                    if let Some(standin) = super::standin::compute_standin(&host.device, &root, &name) {
                        standin
                    } else {
                        return None;
                    }
                }
            };
            tracing::trace!(?shaders, "host pipeline: made");
            crate::host::name(&pso, || format!("{shaders:?}"));
            return Some(HostPipeline {
                compute: true,
                mesh: false,
                pso,
                root,
                indirect_bound: bound.first().and_then(|s| crate::indirect::bounded(s.shader.hash.as_str())),
                stages: bound,
                name: format!("{shaders:?}"),
                slots: 0,
                inputs: Vec::new(),
                rects: RectMode::None,
                state: String::new(),
                samples: 1,
                sample_mask: u32::MAX,
                quad_stage: false,
                card_name: std::sync::OnceLock::new(),
                first_bind: Default::default(),
            });
        }
        let Some(g) = g else {
            return refuse("graphics state not kept (plain description)", shaders);
        };
        let depth_bounds = if g.depth_bounds {
            if host.depth_bounds() {
                true
            } else {
                static SEEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                if SEEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 4 {
                    tracing::warn!(
                        "depth bounds test: a pipeline enables it and the host GPU does not support it, its draws pass \
                         at every depth"
                    );
                }
                false
            }
        } else {
            false
        };
        // The variant's sample mask: all enabled, the quad mask in its place.
        let sample_mask = if quad { u32::MAX } else { g.sample_mask };
        let state = if quad { format!("{} quad mask", g.describe()) } else { g.describe() };
        if mesh.is_some() {
            // "triangles": the stream names its topology (`mesh_pipeline`).
            let name = super::blobs::name(
                "mesh triangles",
                &root_blob_key,
                &[code_slice(&code(0)), code_slice(&code(1))],
                &state,
            );
            // Before the host compiles it: a crash in the driver's compiler
            // leaves this line without the "made" line after it.
            tracing::trace!(?shaders, "host pipeline: creating");
            let pso = match mesh_pipeline(&host.device, &root, code(0), code(1), g, sample_mask, depth_bounds, &name) {
                Ok(pso) => pso,
                // Its blob is on disk: not made now (`super::blobs::unless_on_disk`).
                Err(_) if super::blobs::passed_over() => return None,
                Err(e) => {
                    tracing::warn!(error = %e, ?shaders, "host mesh pipeline: refused");
                    host.log_messages();
                    return None;
                }
            };
            tracing::trace!(?shaders, "host mesh pipeline: made");
            crate::host::name(&pso, || format!("{shaders:?}"));
            return Some(HostPipeline {
                compute: false,
                mesh: true,
                pso,
                root,
                indirect_bound: bound.first().and_then(|s| crate::indirect::bounded(s.shader.hash.as_str())),
                stages: bound,
                name: format!("{shaders:?}"),
                slots: 0,
                inputs: Vec::new(),
                rects: RectMode::None,
                state: String::new(),
                samples: g.samples.Count.max(1),
                sample_mask: g.sample_mask,
                quad_stage: quad_stage.is_some(),
                card_name: std::sync::OnceLock::new(),
                first_bind: Default::default(),
            });
        }

        // Zero-GS rectangle pipelines replace `rect_list_gs` with a vertex
        // shader that outputs 6 triangle-list vertices per rectangle directly.
        let mut rect_gs: Option<Arc<[u8]>> = None;
        let mut zero_gs_rect = false;
        if g.topology.0 == RECTANGLES {
            let vs_t = stages[0].0.translated()?;
            let ps_stage = stages.get(1).and_then(|&(s, _, quad)| Some((s, translation(s, quad)?)));
            let ps_dxil = dxils.get(1).and_then(|o| o.as_deref());
            zero_gs_rect = zero_gs_rect_eligible(
                &stages[0].0.hash,
                vs_t.replaced,
                dxils[0].as_deref().unwrap_or(&[]),
                ps_dxil,
            );
            if zero_gs_rect {
                tracing::debug!(?shaders, "host pipeline: zero-GS TOPO(19) rectangle expansion active");
            } else {
                let replaced = vs_t.replaced || ps_stage.as_ref().is_some_and(|(_, t)| t.replaced);
                let cache_key = (stages[0].0.full_hash, ps_stage.as_ref().map(|(s, _)| s.full_hash), quad);
                if !replaced
                    && let Some(cached) = rect_gs_cache()
                        .read()
                        .unwrap_or_else(|e| e.into_inner())
                        .get(&cache_key)
                        .cloned()
                {
                    rect_gs = Some(cached);
                } else {
                    match larp_shader::emit::rect_list_gs(
                        dxils[0].as_deref()?,
                        ps_dxil,
                    ) {
                        Ok(gs) => {
                            let gs: Arc<[u8]> = Arc::from(gs);
                            if !replaced {
                                rect_gs_cache()
                                    .write()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .insert(cache_key, gs.clone());
                            }
                            rect_gs = Some(gs);
                        }
                        Err(e) => tracing::warn!(error = %e, ?shaders, "rectangle geometry stage: not made, the draws fall back"),
                    }
                }
            }
        }
        let mut desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
            // SAFETY: a borrowed pointer the description never releases.
            pRootSignature: unsafe { std::mem::transmute_copy(&root) },
            VS: code(0),
            PS: code(1),
            GS: rect_gs.as_ref().map_or(D3D12_SHADER_BYTECODE::default(), |gs| {
                D3D12_SHADER_BYTECODE {
                    pShaderBytecode: gs.as_ptr().cast(),
                    BytecodeLength: gs.len(),
                }
            }),
            BlendState: host_blend(&g.blend, &g.targets),
            SampleMask: sample_mask,
            RasterizerState: g.rasterizer,
            DepthStencilState: g.depth,
            InputLayout: if zero_gs_rect {
                D3D12_INPUT_LAYOUT_DESC::default()
            } else {
                D3D12_INPUT_LAYOUT_DESC {
                    pInputElementDescs: g.inputs.as_ptr(),
                    NumElements: g.inputs.len() as u32,
                }
            },
            IBStripCutValue: g.strip_cut,
            // The console's rectangle and quad types draw as triangles on
            // the host (see `draw`).
            PrimitiveTopologyType: match g.topology.0 {
                RECTANGLES | QUADS => D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
                _ => g.topology,
            },
            NumRenderTargets: g.targets.NumRenderTargets,
            RTVFormats: g.targets.RTFormats,
            DSVFormat: g.depth_format,
            SampleDesc: g.samples,
            ..Default::default()
        };
        // A pipeline with the geometry stage or zero-GS expansion has a name
        // of its own on disk; the others keep theirs.
        let name = |gs: Option<&Arc<[u8]>>| match gs {
            Some(gs) => super::blobs::name(
                "graphics rectangles",
                &root_blob_key,
                &[code_slice(&code(0)), code_slice(&code(1)), &gs[..]],
                &state,
            ),
            None if zero_gs_rect => super::blobs::name(
                "graphics rectangles zero-gs",
                &root_blob_key,
                &[code_slice(&code(0)), code_slice(&code(1))],
                &state,
            ),
            None => super::blobs::name(
                "graphics",
                &root_blob_key,
                &[code_slice(&code(0)), code_slice(&code(1))],
                &state,
            ),
        };
        let make = |desc: &D3D12_GRAPHICS_PIPELINE_STATE_DESC, name: &str| {
            if depth_bounds {
                return graphics_depth_bounds_pipeline(&host.device, &root, desc, g.depth1(), name);
            }
            super::blobs::pipeline(
                name,
                "graphics",
                // SAFETY: the description points at live data; the cached
                // blob outlives the call.
                |cached| unsafe {
                    let _driver = crate::prep_meter::wave8::span(1);
                    super::guard::graphics(&host.device, &*with_cached(desc, cached, |d, c| d.CachedPSO = c), name)
                },
            )
        };
        // Before the host compiles it: a crash in the driver's compiler
        // leaves this line without the "made" line after it.
        tracing::trace!(?shaders, "host pipeline: creating");
        let made = with_rect_fallback(
            rect_gs.is_some(),
            |with_gs| {
                if !with_gs {
                    desc.GS = D3D12_SHADER_BYTECODE::default();
                }
                make(&desc, &name(rect_gs.as_ref().filter(|_| with_gs)))
            },
            super::blobs::passed_over,
            || {
                tracing::warn!(?shaders, "host pipeline: refused with the rectangle geometry stage, made again without it");
                host.log_messages();
            },
        );
        let pso = match made {
            Fallback::Made(pso, with_gs) => {
                if !with_gs {
                    rect_gs = None;
                }
                pso
            }
            // Its blob is on disk: not made now (`super::blobs::unless_on_disk`).
            Fallback::PassedOver => return None,
            Fallback::Refused(e) => {
                tracing::warn!(error = %e, ?shaders, "host pipeline: refused");
                host.log_messages();
                if let Some(standin) = super::standin::graphics_standin(&host.device, &root, &name(rect_gs.as_ref())) {
                    standin
                } else {
                    return None;
                }
            }
        };
        tracing::trace!(?shaders, "host pipeline: made");
        crate::host::name(&pso, || format!("{shaders:?}"));
        tracing::trace!(
            ?shaders,
            depth = ?g.depth,
            depth_bounds,
            dsv = g.depth_format.0,
            targets = ?&g.targets.RTFormats[..g.targets.NumRenderTargets.min(8) as usize],
            blend = ?g.blend.RenderTarget[0],
            cull = g.rasterizer.CullMode.0,
            "host pipeline: graphics state"
        );
        Some(HostPipeline {
            compute: false,
            mesh: false,
            pso,
            root,
            indirect_bound: bound.first().and_then(|s| crate::indirect::bounded(s.shader.hash.as_str())),
            stages: bound,
            name: format!("{shaders:?}"),
            slots: if zero_gs_rect { 0 } else { g.slots() },
            inputs: if zero_gs_rect { Vec::new() } else { g.elements() },
            rects: if zero_gs_rect {
                RectMode::ExpandTriangles
            } else if rect_gs.is_some() {
                RectMode::GeometryShader
            } else {
                RectMode::None
            },
            samples: g.samples.Count.max(1),
            sample_mask: g.sample_mask,
            quad_stage: quad_stage.is_some(),
            card_name: std::sync::OnceLock::new(),
            first_bind: Default::default(),
            state: {
                let (d, r, b) = (&g.depth, &g.rasterizer, &g.blend.RenderTarget[0]);
                let face = |f: &D3D12_DEPTH_STENCILOP_DESC| {
                    format!(
                        "fail {} depth-fail {} pass {} func {}",
                        f.StencilFailOp.0, f.StencilDepthFailOp.0, f.StencilPassOp.0, f.StencilFunc.0
                    )
                };
                let bounds = if depth_bounds { " bounds true" } else { "" };
                format!(
                    "depth {} write {} func {}{bounds}; stencil {} read {:#x} write {:#x} front [{}] back [{}]; cull {} front-ccw {}; blend {} src {} dst {} op {} mask {:#x}",
                    d.DepthEnable.as_bool(),
                    d.DepthWriteMask.0,
                    d.DepthFunc.0,
                    d.StencilEnable.as_bool(),
                    d.StencilReadMask,
                    d.StencilWriteMask,
                    face(&d.FrontFace),
                    face(&d.BackFace),
                    r.CullMode.0,
                    r.FrontCounterClockwise.as_bool(),
                    b.BlendEnable.as_bool(),
                    b.SrcBlend.0,
                    b.DestBlend.0,
                    b.BlendOp.0,
                    b.RenderTargetWriteMask
                )
            },
        })
    }
}

/// The host's cached pipeline in `cached` (none: an empty one), as a
/// description or a stream gives it at creation (`pipeline::blobs`).
fn cached_pso(cached: Option<&[u8]>) -> D3D12_CACHED_PIPELINE_STATE {
    cached.map_or(D3D12_CACHED_PIPELINE_STATE::default(), |bytes| D3D12_CACHED_PIPELINE_STATE {
        pCachedBlob: bytes.as_ptr().cast(),
        CachedBlobSizeInBytes: bytes.len(),
    })
}

/// A copy of `desc` with `cached` set in it by `set` (`pipeline::blobs`).
/// Bit for bit, and never dropped: the description's root signature is a
/// borrowed pointer that neither copy releases.
fn with_cached<D>(
    desc: &D,
    cached: Option<&[u8]>,
    set: impl FnOnce(&mut D, D3D12_CACHED_PIPELINE_STATE),
) -> std::mem::ManuallyDrop<D> {
    // SAFETY: a plain description; the copy is never dropped (above).
    let mut copy = std::mem::ManuallyDrop::new(unsafe { std::ptr::read(desc) });
    set(&mut copy, cached_pso(cached));
    copy
}

/// A stream subobject: its type, then its description, pointer-aligned.
#[repr(C, align(8))]
struct Sub<T>(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE, T);

fn stream_pipeline<S>(
    device: &ID3D12Device,
    stream: &mut S,
    name: &str,
    kind: &str,
) -> windows::core::Result<ID3D12PipelineState> {
    use windows::core::Interface;
    /// The stream with a cached pipeline after its subobjects
    /// (`pipeline::blobs`).
    #[repr(C)]
    struct Cached<S> {
        stream: std::mem::ManuallyDrop<S>,
        cached: Sub<D3D12_CACHED_PIPELINE_STATE>,
    }
    let desc = D3D12_PIPELINE_STATE_STREAM_DESC {
        SizeInBytes: size_of::<S>(),
        pPipelineStateSubobjectStream: std::ptr::from_mut(stream).cast(),
    };
    let cast;
    let device = match device2(device) {
        Some(device) => device,
        None => {
            cast = device.cast::<ID3D12Device2>()?;
            &cast
        }
    };
    super::blobs::pipeline(
        name,
        kind,
        |cached| match cached {
            // SAFETY: the stream holds whole subobjects pointing at live data.
            None => unsafe { let _driver = crate::prep_meter::wave8::span(1); super::guard::stream(device, &desc, name) },
            Some(_) => {
                let mut with = Cached {
                    // SAFETY: subobjects of plain data and borrowed
                    // pointers, copied bit for bit and never dropped.
                    stream: std::mem::ManuallyDrop::new(unsafe { std::ptr::read(&*stream) }),
                    cached: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_CACHED_PSO, cached_pso(cached)),
                };
                let desc = D3D12_PIPELINE_STATE_STREAM_DESC {
                    SizeInBytes: size_of::<Cached<S>>(),
                    pPipelineStateSubobjectStream: std::ptr::from_mut(&mut with).cast(),
                };
                // SAFETY: as above; the cached blob outlives the call.
                unsafe { let _driver = crate::prep_meter::wave8::span(1); super::guard::stream(device, &desc, name) }
            }
        },
    )
}

/// The host device's `ID3D12Device2`, asked of it once rather than at each
/// stream pipeline (mesh pipelines and those with the depth bounds test).
/// Shared between threads: D3D12 devices are free-threaded (as `make`'s
/// `Pending` relies on), and the binding marks the interface `Send + Sync`.
struct Device2(ID3D12Device2);

/// The `ID3D12Device2` of `device` if it is the device the first stream
/// pipeline was made on and has one; `None` for any other (a test's second
/// device), whose caller asks it afresh. The kept interface holds a
/// reference on that device, so its address is never reused by another.
fn device2(device: &ID3D12Device) -> Option<&'static ID3D12Device2> {
    use windows::core::Interface;
    static DEVICE2: OnceLock<(usize, Option<Device2>)> = OnceLock::new();
    let raw = device.as_raw() as usize;
    let (saved, device2) = DEVICE2.get_or_init(|| (raw, device.cast::<ID3D12Device2>().ok().map(Device2)));
    if *saved == raw { device2.as_ref().map(|d| &d.0) } else { None }
}

/// A graphics pipeline enabling the depth bounds test: `D3D12_GRAPHICS_PIPELINE_STATE_DESC`
/// has no field for `DepthBoundsTestEnable`, so it is created and loaded as a
/// pipeline-state stream with `DEPTH_STENCIL1`.
fn graphics_depth_bounds_pipeline(
    device: &ID3D12Device,
    root: &ID3D12RootSignature,
    d: &D3D12_GRAPHICS_PIPELINE_STATE_DESC,
    depth: D3D12_DEPTH_STENCIL_DESC1,
    name: &str,
) -> windows::core::Result<ID3D12PipelineState> {
    use windows::core::Interface;
    #[repr(C)]
    struct Stream {
        root: Sub<*mut std::ffi::c_void>,
        vs: Sub<D3D12_SHADER_BYTECODE>,
        ps: Sub<D3D12_SHADER_BYTECODE>,
        blend: Sub<D3D12_BLEND_DESC>,
        mask: Sub<u32>,
        raster: Sub<D3D12_RASTERIZER_DESC>,
        depth: Sub<D3D12_DEPTH_STENCIL_DESC1>,
        input: Sub<D3D12_INPUT_LAYOUT_DESC>,
        strip_cut: Sub<D3D12_INDEX_BUFFER_STRIP_CUT_VALUE>,
        topology: Sub<D3D12_PRIMITIVE_TOPOLOGY_TYPE>,
        targets: Sub<D3D12_RT_FORMAT_ARRAY>,
        dsv: Sub<DXGI_FORMAT>,
        samples: Sub<DXGI_SAMPLE_DESC>,
    }
    #[repr(C)]
    struct StreamGs {
        base: Stream,
        gs: Sub<D3D12_SHADER_BYTECODE>,
    }
    let targets = D3D12_RT_FORMAT_ARRAY {
        RTFormats: d.RTVFormats,
        NumRenderTargets: d.NumRenderTargets,
    };
    let base = Stream {
        root: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE, root.as_raw()),
        vs: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_VS, d.VS),
        ps: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS, d.PS),
        blend: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_BLEND, d.BlendState),
        mask: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_MASK, d.SampleMask),
        raster: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RASTERIZER, d.RasterizerState),
        depth: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL1, depth),
        input: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_INPUT_LAYOUT, d.InputLayout),
        strip_cut: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_IB_STRIP_CUT_VALUE, d.IBStripCutValue),
        topology: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PRIMITIVE_TOPOLOGY, d.PrimitiveTopologyType),
        targets: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RENDER_TARGET_FORMATS, targets),
        dsv: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL_FORMAT, d.DSVFormat),
        samples: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_DESC, d.SampleDesc),
    };
    if d.GS.pShaderBytecode.is_null() {
        let mut stream = base;
        stream_pipeline(device, &mut stream, name, "graphics")
    } else {
        let mut stream = StreamGs {
            base,
            gs: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_GS, d.GS),
        };
        stream_pipeline(device, &mut stream, name, "graphics")
    }
}

/// A mesh pipeline from the title's graphics state: the pipeline-state
/// stream form (no input layout).
///
/// The stream names a triangle topology, which D3D12 does not need for a
/// mesh shader but the debug layer wants to agree with the shader (1323).
/// The translation makes triangle mesh shaders only (`mesh_prologue`
/// refuses others).
fn mesh_pipeline(
    device: &ID3D12Device,
    root: &ID3D12RootSignature,
    ms: D3D12_SHADER_BYTECODE,
    ps: D3D12_SHADER_BYTECODE,
    g: &GraphicsState,
    sample_mask: u32,
    depth_bounds: bool,
    name: &str,
) -> windows::core::Result<ID3D12PipelineState> {
    use windows::core::Interface;
    #[repr(C)]
    struct Stream<D> {
        root: Sub<*mut std::ffi::c_void>,
        ms: Sub<D3D12_SHADER_BYTECODE>,
        ps: Sub<D3D12_SHADER_BYTECODE>,
        blend: Sub<D3D12_BLEND_DESC>,
        mask: Sub<u32>,
        raster: Sub<D3D12_RASTERIZER_DESC>,
        depth: Sub<D>,
        targets: Sub<D3D12_RT_FORMAT_ARRAY>,
        dsv: Sub<DXGI_FORMAT>,
        samples: Sub<DXGI_SAMPLE_DESC>,
        topology: Sub<D3D12_PRIMITIVE_TOPOLOGY_TYPE>,
    }
    let build = |depth: Sub<_>| {
        let mut stream = Stream {
            root: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE, root.as_raw()),
            ms: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS, ms),
            ps: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS, ps),
            blend: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_BLEND, host_blend(&g.blend, &g.targets)),
            mask: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_MASK, sample_mask),
            raster: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RASTERIZER, g.rasterizer),
            depth,
            targets: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RENDER_TARGET_FORMATS, g.targets),
            dsv: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL_FORMAT, g.depth_format),
            samples: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_DESC, g.samples),
            topology: Sub(
                D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PRIMITIVE_TOPOLOGY,
                D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
            ),
        };
        stream_pipeline(device, &mut stream, name, "mesh")
    };
    if depth_bounds {
        let mut stream = Stream {
            root: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE, root.as_raw()),
            ms: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS, ms),
            ps: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS, ps),
            blend: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_BLEND, host_blend(&g.blend, &g.targets)),
            mask: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_MASK, sample_mask),
            raster: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RASTERIZER, g.rasterizer),
            depth: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL1, g.depth1()),
            targets: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RENDER_TARGET_FORMATS, g.targets),
            dsv: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL_FORMAT, g.depth_format),
            samples: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_DESC, g.samples),
            topology: Sub(
                D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PRIMITIVE_TOPOLOGY,
                D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
            ),
        };
        stream_pipeline(device, &mut stream, name, "mesh")
    } else {
        build(Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL, g.depth))
    }
}

type RectGsCache = std::sync::RwLock<std::collections::HashMap<([u8; 32], Option<[u8; 32]>, bool), Arc<[u8]>>>;

fn rect_gs_cache() -> &'static RectGsCache {
    static CACHE: std::sync::OnceLock<RectGsCache> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::RwLock::new(std::collections::HashMap::new()))
}

/// The bytes of shader code (none for an absent stage).
fn code_slice<'a>(code: &D3D12_SHADER_BYTECODE) -> &'a [u8] {
    if code.pShaderBytecode.is_null() {
        return &[];
    }
    // SAFETY: a translation's own bytes, alive while its shader is.
    unsafe { std::slice::from_raw_parts(code.pShaderBytecode.cast::<u8>(), code.BytecodeLength) }
}

fn encode_root_signature_key(
    params: &[D3D12_ROOT_PARAMETER1],
    samplers: &[D3D12_STATIC_SAMPLER_DESC],
    compute: bool,
) -> Vec<u8> {
    let mut key = Vec::with_capacity(9 + params.len() * 20 + samplers.len() * 52);
    key.push(u8::from(compute));
    key.extend_from_slice(&(params.len() as u32).to_le_bytes());
    key.extend_from_slice(&(samplers.len() as u32).to_le_bytes());
    for p in params {
        key.extend_from_slice(&p.ParameterType.0.to_le_bytes());
        key.extend_from_slice(&p.ShaderVisibility.0.to_le_bytes());
        // SAFETY: `p.ParameterType` identifies which union arm is active and
        // `pDescriptorRanges` points at `NumDescriptorRanges` live entries.
        unsafe {
            match p.ParameterType {
                D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS => {
                    let c = p.Anonymous.Constants;
                    key.extend_from_slice(&c.ShaderRegister.to_le_bytes());
                    key.extend_from_slice(&c.RegisterSpace.to_le_bytes());
                    key.extend_from_slice(&c.Num32BitValues.to_le_bytes());
                }
                D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE => {
                    let t = p.Anonymous.DescriptorTable;
                    key.extend_from_slice(&t.NumDescriptorRanges.to_le_bytes());
                    let ranges = if t.NumDescriptorRanges == 0 || t.pDescriptorRanges.is_null() {
                        &[]
                    } else {
                        std::slice::from_raw_parts(t.pDescriptorRanges, t.NumDescriptorRanges as usize)
                    };
                    for r in ranges {
                        key.extend_from_slice(&r.RangeType.0.to_le_bytes());
                        key.extend_from_slice(&r.NumDescriptors.to_le_bytes());
                        key.extend_from_slice(&r.BaseShaderRegister.to_le_bytes());
                        key.extend_from_slice(&r.RegisterSpace.to_le_bytes());
                        key.extend_from_slice(&r.Flags.0.to_le_bytes());
                        key.extend_from_slice(&r.OffsetInDescriptorsFromTableStart.to_le_bytes());
                    }
                }
                _ => {
                    let d = p.Anonymous.Descriptor;
                    key.extend_from_slice(&d.ShaderRegister.to_le_bytes());
                    key.extend_from_slice(&d.RegisterSpace.to_le_bytes());
                    key.extend_from_slice(&d.Flags.0.to_le_bytes());
                }
            }
        }
    }
    for s in samplers {
        key.extend_from_slice(&s.Filter.0.to_le_bytes());
        key.extend_from_slice(&s.AddressU.0.to_le_bytes());
        key.extend_from_slice(&s.AddressV.0.to_le_bytes());
        key.extend_from_slice(&s.AddressW.0.to_le_bytes());
        key.extend_from_slice(&s.MipLODBias.to_bits().to_le_bytes());
        key.extend_from_slice(&s.MaxAnisotropy.to_le_bytes());
        key.extend_from_slice(&s.ComparisonFunc.0.to_le_bytes());
        key.extend_from_slice(&s.BorderColor.0.to_le_bytes());
        key.extend_from_slice(&s.MinLOD.to_bits().to_le_bytes());
        key.extend_from_slice(&s.MaxLOD.to_bits().to_le_bytes());
        key.extend_from_slice(&s.ShaderRegister.to_le_bytes());
        key.extend_from_slice(&s.RegisterSpace.to_le_bytes());
        key.extend_from_slice(&s.ShaderVisibility.0.to_le_bytes());
    }
    key
}

fn root_signature(
    host: &crate::host::Host,
    params: &[D3D12_ROOT_PARAMETER1],
    samplers: &[D3D12_STATIC_SAMPLER_DESC],
    compute: bool,
) -> windows::core::Result<(ID3D12RootSignature, Arc<[u8]>)> {
    let key = encode_root_signature_key(params, samplers, compute);
    if let Some(hit) = host
        .root_signatures
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .cloned()
    {
        return Ok(hit);
    }
    let bytes = serialize_root_signature(params, samplers, compute)?;
    // SAFETY: a plain call with live bytes.
    let (root, blob_bytes): (ID3D12RootSignature, Arc<[u8]>) =
        (unsafe { host.device.CreateRootSignature(0, &bytes)? }, Arc::from(bytes));
    let entry = host
        .root_signatures
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .entry(key)
        .or_insert_with(|| (root, blob_bytes))
        .clone();
    Ok(entry)
}

/// The serialized root signature (version 1.1) of [`root_signature`]: no
/// device needed.
pub(super) fn serialize_root_signature(
    params: &[D3D12_ROOT_PARAMETER1],
    samplers: &[D3D12_STATIC_SAMPLER_DESC],
    compute: bool,
) -> windows::core::Result<Vec<u8>> {
    let input = if compute {
        D3D12_ROOT_SIGNATURE_FLAG_NONE
    } else {
        D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT
    };
    let desc = D3D12_VERSIONED_ROOT_SIGNATURE_DESC {
        Version: windows::Win32::Graphics::Direct3D12::D3D_ROOT_SIGNATURE_VERSION_1_1,
        Anonymous: D3D12_VERSIONED_ROOT_SIGNATURE_DESC_0 {
            Desc_1_1: D3D12_ROOT_SIGNATURE_DESC1 {
                NumParameters: params.len() as u32,
                pParameters: params.as_ptr(),
                NumStaticSamplers: samplers.len() as u32,
                pStaticSamplers: samplers.as_ptr(),
                Flags: input
                    | D3D12_ROOT_SIGNATURE_FLAG_CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED
                    | D3D12_ROOT_SIGNATURE_FLAG_SAMPLER_HEAP_DIRECTLY_INDEXED,
            },
        },
    };
    // SAFETY: the description points at live arrays; the blob is read in
    // full before it is released.
    unsafe {
        let mut blob: Option<ID3DBlob> = None;
        let mut error: Option<ID3DBlob> = None;
        if let Err(e) = D3D12SerializeVersionedRootSignature(&desc, &mut blob, Some(&mut error)) {
            if let Some(error) = error {
                let text = std::slice::from_raw_parts(
                    error.GetBufferPointer().cast::<u8>(),
                    error.GetBufferSize(),
                );
                tracing::warn!("host root signature: not serialized: {}", String::from_utf8_lossy(text));
            }
            return Err(e);
        }
        let blob = blob.ok_or_else(windows::core::Error::empty)?;
        Ok(std::slice::from_raw_parts(
            blob.GetBufferPointer().cast::<u8>(),
            blob.GetBufferSize(),
        )
        .to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_hash_matches_describe(g: &GraphicsState) {
        let expected = blake3::hash(g.describe().as_bytes());
        let mut h = blake3::Hasher::new();
        g.hash_description(&mut h);
        assert_eq!(h.finalize(), expected);
    }

    #[test]
    fn only_colour_geometry_with_depth_is_the_scenes_own() {
        let state = |targets, depth_format, tested: bool| {
            let mut g = GraphicsState { depth_format, ..GraphicsState::default() };
            g.targets.NumRenderTargets = targets;
            g.depth.DepthEnable = tested.into();
            g.topology = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE;
            g
        };
        assert!(state(4, DXGI_FORMAT_D32_FLOAT, true).scene_geometry());
        assert!(!state(0, DXGI_FORMAT_D32_FLOAT, true).scene_geometry(), "a shadow map's");
        assert!(!state(1, DXGI_FORMAT_UNKNOWN, true).scene_geometry(), "no depth buffer");
        assert!(!state(1, DXGI_FORMAT_D32_FLOAT, false).scene_geometry(), "a pass over the screen");
    }

    #[test]
    fn hash_description_matches_describe_across_variants() {
        assert_hash_matches_describe(&GraphicsState::default());

        let mut blend_var = GraphicsState::default();
        blend_var.blend.AlphaToCoverageEnable = true.into();
        blend_var.blend.IndependentBlendEnable = true.into();
        blend_var.blend.RenderTarget[0].BlendEnable = true.into();
        blend_var.blend.RenderTarget[0].SrcBlend = D3D12_BLEND_SRC_ALPHA;
        blend_var.blend.RenderTarget[0].DestBlend = D3D12_BLEND_INV_SRC_ALPHA;
        blend_var.blend.RenderTarget[2].RenderTargetWriteMask = 0x3;
        blend_var.sample_mask = 0x0f0f_0f0f;
        assert_hash_matches_describe(&blend_var);

        let mut depth_bounds_var = GraphicsState {
            depth_bounds: true,
            ..GraphicsState::default()
        };
        depth_bounds_var.depth.DepthFunc = D3D12_COMPARISON_FUNC_GREATER_EQUAL;
        depth_bounds_var.depth.StencilEnable = true.into();
        depth_bounds_var.rasterizer.CullMode = D3D12_CULL_MODE_NONE;
        assert_hash_matches_describe(&depth_bounds_var);

        let mut input_var = GraphicsState::default();
        input_var.names = vec![
            CString::new("POSITION").unwrap(),
            CString::new("TEXCOORD\"'\\0").unwrap(),
        ];
        input_var.inputs = vec![
            D3D12_INPUT_ELEMENT_DESC {
                SemanticName: PCSTR(input_var.names[0].as_ptr().cast()),
                SemanticIndex: 0,
                Format: DXGI_FORMAT_R32G32B32_FLOAT,
                InputSlot: 0,
                AlignedByteOffset: 0,
                InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
            D3D12_INPUT_ELEMENT_DESC {
                SemanticName: PCSTR(input_var.names[1].as_ptr().cast()),
                SemanticIndex: 2,
                Format: DXGI_FORMAT_R16G16_FLOAT,
                InputSlot: 1,
                AlignedByteOffset: D3D12_APPEND_ALIGNED_ELEMENT,
                InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_INSTANCE_DATA,
                InstanceDataStepRate: 1,
            },
        ];
        assert_hash_matches_describe(&input_var);

        let target_var = GraphicsState {
            topology: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
            strip_cut: D3D12_INDEX_BUFFER_STRIP_CUT_VALUE_0xFFFF,
            targets: D3D12_RT_FORMAT_ARRAY {
                RTFormats: [
                    DXGI_FORMAT_R8G8B8A8_UNORM,
                    DXGI_FORMAT_R16G16B16A16_FLOAT,
                    DXGI_FORMAT_R32_FLOAT,
                    DXGI_FORMAT_UNKNOWN,
                    DXGI_FORMAT_UNKNOWN,
                    DXGI_FORMAT_UNKNOWN,
                    DXGI_FORMAT_UNKNOWN,
                    DXGI_FORMAT_UNKNOWN,
                ],
                NumRenderTargets: 3,
            },
            depth_format: DXGI_FORMAT_D32_FLOAT_S8X24_UINT,
            samples: DXGI_SAMPLE_DESC { Count: 4, Quality: 1 },
            ..GraphicsState::default()
        };
        assert_hash_matches_describe(&target_var);
    }

    #[test]
    fn a_pass_over_the_screen_is_told_from_geometry() {
        let mut g = GraphicsState { topology: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE, ..Default::default() };
        g.targets.NumRenderTargets = 1;
        assert!(g.screen_pass());
        // Depth bound but not tested: still over the screen (the default tests it).
        g.depth_format = DXGI_FORMAT_D32_FLOAT;
        assert!(!g.screen_pass());
        g.depth.DepthEnable = false.into();
        assert!(g.screen_pass());
        g.depth.StencilEnable = true.into();
        assert!(!g.screen_pass(), "stencil tested: geometry");
        g.depth.StencilEnable = false.into();
        g.inputs.push(D3D12_INPUT_ELEMENT_DESC::default());
        assert!(!g.screen_pass(), "vertex input: geometry");
        g.inputs.clear();
        g.targets.NumRenderTargets = 0;
        assert!(!g.screen_pass(), "no target: a depth-only pass");
    }

    #[test]
    fn refusals_are_read_by_hash() {
        assert_eq!(
            super::refusals(" eae3498e6553afa8, 67353810417F6C19:all,,bad,4e9b58cc637d9272:all "),
            ["eae3498e6553afa8", "67353810417f6c19", "4e9b58cc637d9272"]
        );
        assert!(super::refusals("").is_empty());
    }

    #[test]
    fn zero_gs_rect_vs_table_is_sorted() {
        assert!(super::ZERO_GS_RECT_VS.windows(2).all(|w| w[0] < w[1]));
    }
}
