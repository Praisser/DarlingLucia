#![allow(dead_code)]

//! Persistent TLAS (default ON, `LARP_PTLAS=0` opts out).
//!
//! The title creates and rebuilds its 4 per-partition TLASes from scratch every frame
//! (`scene=0, partitions 0..3`, zero `ALLOW_UPDATE`), reusing the same guest destination VAs
//! (`job.dest`) across frames. When enabled, this state machine:
//! - Adds `ALLOW_UPDATE` on initial / refresh full builds when destination and scratch budgets
//!   satisfy the `ALLOW_UPDATE` prebuild requirements.
//! - Converts steady-state subsequent builds at the same `guest_dest_va` with identical
//!   `num_descs`, compatible flags, and a resident prior TLAS into in-place `PERFORM_UPDATE`
//!   (`SourceAccelerationStructureData = DestAccelerationStructureData`, `ALLOW_UPDATE | PERFORM_UPDATE`).
//! - Periodically forces a clean SAH full rebuild every `LARP_PTLAS_REBUILD_EVERY` frames
//!   (default `30`), staggered across the 4 partition slots.
//! - Strictly fails closed to a normal non-`ALLOW_UPDATE` full build if `dest_size` or
//!   `scratch_size` cannot fit the `ALLOW_UPDATE` prebuild requirements.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R32G32B32_FLOAT;
use windows::core::Interface;

pub(super) const ALLOW_UPDATE: u32 =
    D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_ALLOW_UPDATE.0 as u32;
pub(super) const PERFORM_UPDATE: u32 =
    D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PERFORM_UPDATE.0 as u32;
pub(super) const DEFAULT_REBUILD_EVERY: u32 = 30;
const MAX_REBUILD_EVERY: u32 = 10_000;
const CADENCE_STAGGER_SLOTS: u64 = 4;
/// Root constants count for [`INSTANCES_PTLAS`]: `(count, entries, bias, group_mask, inert_lo, inert_hi)`.
pub(super) const INSTANCES_PTLAS_CONSTANTS: u32 = 6;

/// PTLAS-only variant of [`super::INSTANCES`].
///
/// DXR forbids an instance in a TLAS from transitioning between inactive (`AccelerationStructure == 0`)
/// and active across in-place `PERFORM_UPDATE` builds. When PTLAS is active, this pass
/// substitutes a layer-owned inert stand-in BLAS (`inert_lo | (inert_hi << 32)`, containing one NaN-x
/// inactive triangle) with `InstanceMask = 0` on both `Live`-table misses AND null title BLAS
/// addresses so every instance in every PTLAS-tracked TLAS keeps a valid non-null BLAS pointer across
/// full builds and updates.
pub(super) const INSTANCES_PTLAS: &str = r"
cbuffer C : register(b0) {
    uint count; uint entries; uint bias; uint group_mask;
    uint inert_lo; uint inert_hi;
};
ByteAddressBuffer src : register(t0);
ByteAddressBuffer table : register(t1);
ByteAddressBuffer copies : register(t2);
ByteAddressBuffer index_buf : register(t3);
RWByteAddressBuffer outb : register(u0);
RWByteAddressBuffer misses : register(u1);
RWByteAddressBuffer arrayb : register(u2);
bool before(uint2 a, uint2 b) { return a.y < b.y || (a.y == b.y && a.x < b.x); }
uint hash_name(uint2 name) {
    uint h = name.x ^ (name.y * 0x9e3779b9u);
    h ^= h >> 16;
    h *= 0x7feb352du;
    return h ^ (h >> 15);
}
[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint i = id.x;
    if (i >= count) return;
    uint at = bias + 64u * i;
    uint4 d0 = src.Load4(at);
    uint4 d1 = src.Load4(at + 16u);
    uint4 d2 = src.Load4(at + 32u);
    uint4 d3 = src.Load4(at + 48u);
    // Of the flags byte only the four D3D12 instance flags: the title's can hold 0xC0.
    d3.y &= 0x0FFFFFFFu;
    uint2 blas = d3.zw;
    uint copy = 4294967295u;
    if (blas.x != 0u || blas.y != 0u) {
        bool found = false;
        uint2 found_gpu = uint2(0u, 0u);
        uint found_row = 0u;
        bool decided_miss = false;
        if (group_mask != 0u) {
            uint h = hash_name(blas);
            uint tag_mask = 0xFFF00000u;
            uint row_mask = 0x000FFFFFu;
            [unroll]
            for (uint step = 0u; step < 4u; step++) {
                uint4 grp = index_buf.Load4(16u * ((h + step) & group_mask));
                uint4 slots = uint4(grp.x, grp.y, grp.z, grp.w);
                uint arr[4] = { slots.x, slots.y, slots.z, slots.w };
                bool matched_slot = false;
                for (uint j = 0u; j < 4u; j++) {
                    uint s = arr[j];
                    if (s != 0u && ((s ^ h) & tag_mask) == 0u) {
                        uint row = (s & row_mask) - 1u;
                        uint4 entry = table.Load4(16u * row);
                        if (entry.x == blas.x && entry.y == blas.y) {
                            found = true;
                            found_gpu = entry.zw;
                            found_row = row;
                        }
                        matched_slot = true;
                        break;
                    }
                }
                if (matched_slot) break;
                if (slots.w == 0u) {
                    decided_miss = true;
                    break;
                }
            }
        }
        if (!found && !decided_miss) {
            uint lo = 0u;
            uint hi = entries;
            while (lo < hi) {
                uint mid = (lo + hi) / 2u;
                if (before(table.Load2(16u * mid), blas)) lo = mid + 1u; else hi = mid;
            }
            if (lo < entries) {
                uint4 entry = table.Load4(16u * lo);
                found = entry.x == blas.x && entry.y == blas.y;
                found_gpu = entry.zw;
                found_row = lo;
            }
        }
        if (found) {
            d3.zw = found_gpu;
            copy = copies.Load(4u * found_row);
        } else {
            d3.x &= 0x00FFFFFFu;
            d3.zw = uint2(inert_lo, inert_hi);
            uint was;
            misses.InterlockedAdd(0, 1u, was);
        }
    } else {
        d3.x &= 0x00FFFFFFu;
        d3.zw = uint2(inert_lo, inert_hi);
    }
    outb.Store4(64u * i, d0);
    outb.Store4(64u * i + 16u, d1);
    outb.Store4(64u * i + 32u, d2);
    outb.Store4(64u * i + 48u, d3);
    arrayb.Store(4u * i, copy);
}
";

/// Whether persistent TLAS promotion is allowed to activate: requires PTLAS to be enabled and a valid
/// non-null layer-owned inert stand-in BLAS GPU VA so no instance can ever become inactive (`0`).
#[inline]
pub(super) fn can_activate(is_enabled: bool, inert_blas_gpu: Option<u64>) -> bool {
    is_enabled && inert_blas_gpu.is_some_and(|gpu| gpu != 0)
}

/// Builds a single layer-owned inert BLAS (1 triangle with `v0.x = NaN`, which DXR marks as an
/// inactive primitive) once at `Ready` creation when PTLAS is enabled. Kept alive for process
/// lifetime so PTLAS instances can safely swap between real BLASes and this stand-in under
/// `PERFORM_UPDATE` without ever writing a null `AccelerationStructure` address.
pub(super) fn build_inert_blas(
    host: &'static crate::host::Host,
    device: &ID3D12Device5,
) -> Option<(ID3D12Resource, u64)> {
    let (verts, vptr) = host.upload_buffer(crate::hostmem::Pool::RayTracing, 36)?;
    let nan_tri: [f32; 9] = [f32::NAN, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
    // SAFETY: 36 bytes mapped in `verts`.
    unsafe { std::ptr::copy_nonoverlapping(nan_tri.as_ptr().cast::<u8>(), vptr, 36) };
    let geometry = D3D12_RAYTRACING_GEOMETRY_DESC {
        Type: D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES,
        Flags: D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE,
        Anonymous: D3D12_RAYTRACING_GEOMETRY_DESC_0 {
            Triangles: D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC {
                VertexCount: 3,
                VertexFormat: DXGI_FORMAT_R32G32B32_FLOAT,
                VertexBuffer: D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE {
                    // SAFETY: `verts` is live through build completion.
                    StartAddress: unsafe { verts.GetGPUVirtualAddress() },
                    StrideInBytes: 12,
                },
                ..Default::default()
            },
        },
    };
    let inputs = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
        Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL,
        Flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE,
        NumDescs: 1,
        DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
        Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 { pGeometryDescs: &geometry },
    };
    let mut info = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
    // SAFETY: `geometry` lives through the prebuild query.
    unsafe { device.GetRaytracingAccelerationStructurePrebuildInfo(&inputs, &mut info) };
    if info.ResultDataMaxSizeInBytes == 0 {
        return None;
    }
    let structure = super::buffer(
        info.ResultDataMaxSizeInBytes,
        D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE,
        "ray tracing PTLAS inert stand-in BLAS",
    )?;
    let scratch = super::buffer(
        info.ScratchDataSizeInBytes.max(256),
        D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        "ray tracing PTLAS inert stand-in scratch",
    )?;
    crate::host::name(&structure, || "host ray tracing: PTLAS inert stand-in BLAS".into());
    let list = host.new_list().ok()?;
    let l4 = list.raw().cast::<ID3D12GraphicsCommandList4>().ok()?;
    // SAFETY: open list with live buffers held until `host.execute` finishes.
    let gpu = unsafe {
        let gpu = structure.GetGPUVirtualAddress();
        let desc = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
            DestAccelerationStructureData: gpu,
            Inputs: inputs,
            SourceAccelerationStructureData: 0,
            ScratchAccelerationStructureData: scratch.GetGPUVirtualAddress(),
        };
        l4.BuildRaytracingAccelerationStructure(&desc, None);
        list.raw().ResourceBarrier(&[super::uav_barrier_for(&structure)]);
        gpu
    };
    list.keep(&verts);
    list.keep(&scratch);
    list.close();
    host.execute(&[&list]);
    (gpu != 0).then_some((structure, gpu))
}

/// Pure CPU mirror of [`INSTANCES_PTLAS`] word-3 translation for unit tests.
#[cfg(test)]
fn translate_instance_word3(
    mut d3: [u32; 4],
    lookup: Option<(u64, u32)>,
    inert_blas_gpu: u64,
) -> ([u32; 4], u32, bool) {
    d3[1] &= 0x0FFF_FFFF;
    let blas = u64::from(d3[2]) | (u64::from(d3[3]) << 32);
    let mut copy = u32::MAX;
    let mut missed = false;
    if blas != 0 {
        if let Some((host_gpu, offset)) = lookup {
            d3[2] = host_gpu as u32;
            d3[3] = (host_gpu >> 32) as u32;
            copy = offset;
        } else {
            d3[0] &= 0x00FF_FFFF;
            d3[2] = inert_blas_gpu as u32;
            d3[3] = (inert_blas_gpu >> 32) as u32;
            missed = true;
        }
    } else {
        d3[0] &= 0x00FF_FFFF;
        d3[2] = inert_blas_gpu as u32;
        d3[3] = (inert_blas_gpu >> 32) as u32;
    }
    (d3, copy, missed)
}

/// Parse `LARP_PTLAS_REBUILD_EVERY` (default `30`, clamped to `1..=10_000`).
pub(super) fn parse_rebuild_every(value: Option<&str>) -> u32 {
    value
        .and_then(|v| v.trim().parse::<u32>().ok())
        .map_or(DEFAULT_REBUILD_EVERY, |n| n.clamp(1, MAX_REBUILD_EVERY))
}

/// Whether persistent TLAS is enabled. Defaults on and honors explicit opt-outs.
#[inline]
pub(super) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    if let Some(&on) = ON.get() {
        return on;
    }
    enabled_init(&ON)
}

#[cold]
#[inline(never)]
fn enabled_init(cell: &OnceLock<bool>) -> bool {
    *cell.get_or_init(|| {
        let on = crate::perf_flags::parse_default_on_flag(
            std::env::var_os("LARP_PTLAS").as_deref().map(OsStr::new),
        );
        if on {
            let every = rebuild_every();
            tracing::info!(
                every,
                "host ray tracing: persistent TLAS (LARP_PTLAS) enabled; SAH full rebuild every {every} frames"
            );
        }
        on
    })
}

/// Periodic SAH full-rebuild cadence (`LARP_PTLAS_REBUILD_EVERY`, default `30`).
#[inline]
pub(super) fn rebuild_every() -> u32 {
    static EVERY: OnceLock<u32> = OnceLock::new();
    *EVERY.get_or_init(|| {
        parse_rebuild_every(std::env::var("LARP_PTLAS_REBUILD_EVERY").ok().as_deref())
    })
}

/// Resident persistent TLAS slot keyed by `guest_dest_va`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Slot {
    pub(super) num_descs: u32,
    /// Host build flags without `PERFORM_UPDATE` (with `ALLOW_UPDATE` set).
    pub(super) base_flags: u32,
    /// Host GPU VA where the TLAS is resident.
    pub(super) gpu: u64,
    /// Resident TLAS byte span (for shadow overlap invalidation).
    pub(super) dest_bytes: u64,
    /// Consecutive `PERFORM_UPDATE`s completed since the last full `ALLOW_UPDATE` build.
    pub(super) updates_since_rebuild: u32,
    /// Recording ID that created/updated this slot (for unsubmitted-recording rollback).
    pub(super) record_id: u64,
}

/// Summary of the currently mapped host acceleration structure at `guest_dest_va`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Resident {
    pub(super) top: bool,
    pub(super) updatable: bool,
    pub(super) gpu: u64,
    pub(super) ready: bool,
}

/// Buffer room and `ALLOW_UPDATE` prebuild size requirements checked before promoting a TLAS.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SizeBudget {
    /// Available destination buffer room in bytes (`None` if unbounded/host-slab).
    pub(super) dest_size: Option<u64>,
    /// Available scratch buffer room in bytes (`None` if layer-allocated scratch).
    pub(super) scratch_size: Option<u64>,
    /// `ResultDataMaxSizeInBytes` returned by `GetRaytracingAccelerationStructurePrebuildInfo` with `ALLOW_UPDATE`.
    pub(super) result_bytes: u64,
    /// `ScratchDataSizeInBytes` returned by `GetRaytracingAccelerationStructurePrebuildInfo` with `ALLOW_UPDATE`.
    pub(super) build_scratch_bytes: u64,
    /// `UpdateScratchDataSizeInBytes` returned by `GetRaytracingAccelerationStructurePrebuildInfo` with `ALLOW_UPDATE`.
    pub(super) update_scratch_bytes: u64,
}

impl SizeBudget {
    /// True when the destination buffer fits `ResultDataMaxSizeInBytes` and the scratch buffer
    /// fits `UpdateScratchDataSizeInBytes` (and, for full builds, `ScratchDataSizeInBytes`).
    #[inline]
    pub(super) fn fits_for(&self, is_update: bool) -> bool {
        let dest_ok = self.dest_size.is_none_or(|room| room >= self.result_bytes);
        let update_scratch_ok = self.scratch_size.is_none_or(|room| room >= self.update_scratch_bytes);
        let build_scratch_ok =
            is_update || self.scratch_size.is_none_or(|room| room >= self.build_scratch_bytes);
        dest_ok && update_scratch_ok && build_scratch_ok
    }
}

/// Why a full `ALLOW_UPDATE` rebuild was chosen instead of `PERFORM_UPDATE`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FullReason {
    /// First build for this slot, or no ready resident TLAS at `guest_dest_va`.
    Initial,
    /// `num_descs` changed relative to the resident slot.
    CountChanged,
    /// Periodic SAH cadence (`updates_since_rebuild + 1 >= rebuild_every`) expired.
    CadenceRefresh,
    /// Build flags or host GPU address changed relative to the resident slot.
    Incompatible,
}

/// Per-build persistent TLAS decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Decision {
    /// Convert full build into in-place `PERFORM_UPDATE` (`ALLOW_UPDATE | PERFORM_UPDATE`, `Source == Dest`).
    PerformUpdate { next_updates: u32 },
    /// Perform a full rebuild with `ALLOW_UPDATE` so subsequent frames can refit in place.
    FullAllowUpdate(FullReason),
    /// Fail closed to a normal full build WITHOUT `ALLOW_UPDATE` (insufficient dest or scratch size).
    FallbackNormalFull,
}

/// Pure state-machine transition for one top-level acceleration structure build.
pub(super) fn decide(
    prev: Option<Slot>,
    resident: Option<Resident>,
    num_descs: u32,
    raw_flags: u32,
    sizes: SizeBudget,
    every: u32,
) -> Decision {
    let want_base_flags = (raw_flags & !PERFORM_UPDATE) | ALLOW_UPDATE;
    let cadence = every.max(1);

    if let (Some(slot), Some(res)) = (prev, resident)
        && res.top
        && res.updatable
        && res.ready
    {
        if slot.num_descs != num_descs {
            return if sizes.fits_for(false) {
                Decision::FullAllowUpdate(FullReason::CountChanged)
            } else {
                Decision::FallbackNormalFull
            };
        }
        if slot.gpu != res.gpu || slot.base_flags != want_base_flags {
            return if sizes.fits_for(false) {
                Decision::FullAllowUpdate(FullReason::Incompatible)
            } else {
                Decision::FallbackNormalFull
            };
        }
        if slot.updates_since_rebuild.saturating_add(1) >= cadence {
            return if sizes.fits_for(false) {
                Decision::FullAllowUpdate(FullReason::CadenceRefresh)
            } else {
                Decision::FallbackNormalFull
            };
        }
        return if sizes.fits_for(true) {
            Decision::PerformUpdate { next_updates: slot.updates_since_rebuild + 1 }
        } else {
            Decision::FallbackNormalFull
        };
    }

    if sizes.fits_for(false) {
        Decision::FullAllowUpdate(FullReason::Initial)
    } else {
        Decision::FallbackNormalFull
    }
}

static NEXT_SLOT_PHASE: AtomicU64 = AtomicU64::new(0);

#[inline]
pub(super) fn stagger_phase_offset(slot_index: u64, every: u32) -> u32 {
    let cadence = every.max(1);
    (((slot_index % CADENCE_STAGGER_SLOTS) * u64::from(cadence)) / CADENCE_STAGGER_SLOTS) as u32
}

#[inline]
pub(super) fn initial_updates_since_rebuild(reason: FullReason, every: u32) -> u32 {
    match reason {
        FullReason::Initial => {
            stagger_phase_offset(NEXT_SLOT_PHASE.fetch_add(1, Ordering::Relaxed), every)
        }
        FullReason::CountChanged | FullReason::CadenceRefresh | FullReason::Incompatible => 0,
    }
}

static SLOTS: Mutex<Option<HashMap<u64, Slot>>> = Mutex::new(None);
static SLOTS_STATE: AtomicU64 = AtomicU64::new(0);
static GUEST_MIN: AtomicU64 = AtomicU64::new(u64::MAX);
static GUEST_MAX: AtomicU64 = AtomicU64::new(0);
static GPU_MIN: AtomicU64 = AtomicU64::new(u64::MAX);
static GPU_MAX: AtomicU64 = AtomicU64::new(0);

fn expand_envelope(min: &AtomicU64, max: &AtomicU64, start: u64, end: u64) {
    if start < min.load(Ordering::Relaxed) {
        min.store(start, Ordering::Release);
    }
    if end > max.load(Ordering::Relaxed) {
        max.store(end, Ordering::Release);
    }
}

fn advance_slots_state() {
    let state = SLOTS_STATE.load(Ordering::Relaxed);
    SLOTS_STATE.store(state.wrapping_add(1), Ordering::Release);
}

fn clear_envelopes() {
    advance_slots_state();
    GUEST_MIN.store(u64::MAX, Ordering::Release);
    GUEST_MAX.store(0, Ordering::Release);
    GPU_MIN.store(u64::MAX, Ordering::Release);
    GPU_MAX.store(0, Ordering::Release);
}

#[inline]
pub(super) fn ranges_overlap(a_start: u64, a_end: u64, b_start: u64, b_end: u64) -> bool {
    a_start < a_end && b_start < b_end && a_start < b_end && b_start < a_end
}

pub(super) fn get(dest: u64) -> Option<Slot> {
    if SLOTS_STATE.load(Ordering::Acquire) & 1 == 0 {
        return None;
    }
    SLOTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|m| m.get(&dest).copied())
}

pub(super) fn note(dest: u64, slot: Option<Slot>) {
    if slot.is_none() && SLOTS_STATE.load(Ordering::Acquire) & 1 == 0 {
        return;
    }
    let mut guard = SLOTS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(s) = slot {
        let bytes = s.dest_bytes.max(1);
        expand_envelope(&GUEST_MIN, &GUEST_MAX, dest, dest.saturating_add(bytes));
        if s.gpu != 0 {
            expand_envelope(&GPU_MIN, &GPU_MAX, s.gpu, s.gpu.saturating_add(bytes));
        }
        let slots = guard.get_or_insert_with(HashMap::new);
        let was_empty = slots.is_empty();
        slots.insert(dest, s);
        if was_empty {
            advance_slots_state();
        }
    } else if let Some(slots) = guard.as_mut()
        && slots.remove(&dest).is_some()
        && slots.is_empty()
    {
        clear_envelopes();
    }
}

pub(super) fn cancel_recording(record_id: u64, dests: &[u64]) {
    if dests.is_empty() {
        return;
    }
    let mut guard = SLOTS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(slots) = guard.as_mut().filter(|slots| !slots.is_empty()) {
        for &dest in dests {
            if slots.get(&dest).is_some_and(|s| s.record_id == record_id) {
                slots.remove(&dest);
            }
        }
        if slots.is_empty() {
            clear_envelopes();
        }
    }
}

/// Stacking hazard guard (`PTLAS x shadow`): if a shadow upload (`Shadow::copy`) writes into
/// any live PTLAS slot's guest VA span or host GPU VA span between frames, invalidate that slot
/// so the next TLAS build performs a safe full rebuild instead of corrupting `PERFORM_UPDATE`.
#[inline]
pub(crate) fn invalidate_shadow_upload(guest_from: u64, guest_to: u64, gpu_from: u64, gpu_to: u64) -> u64 {
    let state = SLOTS_STATE.load(Ordering::Acquire);
    if state & 1 == 0 {
        return 0;
    }
    invalidate_shadow_upload_slow(state, guest_from, guest_to, gpu_from, gpu_to)
}

#[cold]
#[inline(never)]
fn invalidate_shadow_upload_slow(state: u64, guest_from: u64, guest_to: u64, gpu_from: u64, gpu_to: u64) -> u64 {
    let guest_may = ranges_overlap(
        guest_from,
        guest_to,
        GUEST_MIN.load(Ordering::Acquire),
        GUEST_MAX.load(Ordering::Acquire),
    );
    let gpu_may = ranges_overlap(
        gpu_from,
        gpu_to,
        GPU_MIN.load(Ordering::Acquire),
        GPU_MAX.load(Ordering::Acquire),
    );
    if !guest_may && !gpu_may && SLOTS_STATE.load(Ordering::Acquire) == state {
        return 0;
    }
    let mut removed = 0u64;
    {
        let mut guard = SLOTS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(m) = guard.as_mut() {
            m.retain(|&dest, slot| {
                let bytes = slot.dest_bytes.max(1);
                let hit_guest = ranges_overlap(guest_from, guest_to, dest, dest.saturating_add(bytes));
                let hit_gpu = slot.gpu != 0
                    && ranges_overlap(gpu_from, gpu_to, slot.gpu, slot.gpu.saturating_add(bytes));
                if hit_guest || hit_gpu {
                    removed += 1;
                    false
                } else {
                    true
                }
            });
            if removed > 0 && m.is_empty() {
                clear_envelopes();
            }
        }
    }
    if removed > 0 {
        let prev = PTLAS_SHADOW_OVERLAPS.fetch_add(removed, Ordering::Relaxed);
        let total = prev + removed;
        if prev == 0 || total.is_power_of_two() || total % 64 == 0 {
            tracing::warn!(
                guest_from = format_args!("{guest_from:#x}"),
                guest_to = format_args!("{guest_to:#x}"),
                gpu_from = format_args!("{gpu_from:#x}"),
                gpu_to = format_args!("{gpu_to:#x}"),
                invalidated = removed,
                ptlas_shadow_overlaps = total,
                "PTLAS: shadow upload overlapped live TLAS dest range; invalidated slot to force safe full rebuild"
            );
        }
    }
    removed
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Counters {
    pub(super) ptlas_updates: u64,
    pub(super) ptlas_full_rebuilds: u64,
    pub(super) ptlas_size_fallbacks: u64,
    pub(super) ptlas_cadence_refreshes: u64,
    pub(super) ptlas_count_change_rebuilds: u64,
    pub(super) ptlas_shadow_overlaps: u64,
}

static PTLAS_UPDATES: AtomicU64 = AtomicU64::new(0);
static PTLAS_FULL_REBUILDS: AtomicU64 = AtomicU64::new(0);
static PTLAS_SIZE_FALLBACKS: AtomicU64 = AtomicU64::new(0);
static PTLAS_CADENCE_REFRESHES: AtomicU64 = AtomicU64::new(0);
static PTLAS_COUNT_CHANGE_REBUILDS: AtomicU64 = AtomicU64::new(0);
static PTLAS_SHADOW_OVERLAPS: AtomicU64 = AtomicU64::new(0);
static SHUTDOWN_LOGGED: AtomicBool = AtomicBool::new(false);

pub(super) fn record_decision(decision: Decision) {
    match decision {
        Decision::PerformUpdate { .. } => {
            PTLAS_UPDATES.fetch_add(1, Ordering::Relaxed);
        }
        Decision::FullAllowUpdate(reason) => {
            PTLAS_FULL_REBUILDS.fetch_add(1, Ordering::Relaxed);
            match reason {
                FullReason::CadenceRefresh => {
                    PTLAS_CADENCE_REFRESHES.fetch_add(1, Ordering::Relaxed);
                }
                FullReason::CountChanged => {
                    PTLAS_COUNT_CHANGE_REBUILDS.fetch_add(1, Ordering::Relaxed);
                }
                FullReason::Initial | FullReason::Incompatible => {}
            }
        }
        Decision::FallbackNormalFull => {
            PTLAS_SIZE_FALLBACKS.fetch_add(1, Ordering::Relaxed);
        }
    }
}

pub(super) fn snapshot_counters() -> Counters {
    Counters {
        ptlas_updates: PTLAS_UPDATES.load(Ordering::Relaxed),
        ptlas_full_rebuilds: PTLAS_FULL_REBUILDS.load(Ordering::Relaxed),
        ptlas_size_fallbacks: PTLAS_SIZE_FALLBACKS.load(Ordering::Relaxed),
        ptlas_cadence_refreshes: PTLAS_CADENCE_REFRESHES.load(Ordering::Relaxed),
        ptlas_count_change_rebuilds: PTLAS_COUNT_CHANGE_REBUILDS.load(Ordering::Relaxed),
        ptlas_shadow_overlaps: PTLAS_SHADOW_OVERLAPS.load(Ordering::Relaxed),
    }
}

/// Logs persistent TLAS counters once at shutdown (when PTLAS is enabled or any counter is nonzero).
pub(super) fn log_shutdown() {
    let c = snapshot_counters();
    let any = c.ptlas_updates
        | c.ptlas_full_rebuilds
        | c.ptlas_size_fallbacks
        | c.ptlas_cadence_refreshes
        | c.ptlas_count_change_rebuilds
        | c.ptlas_shadow_overlaps;
    if (!enabled() && any == 0) || SHUTDOWN_LOGGED.swap(true, Ordering::AcqRel) {
        return;
    }
    tracing::info!(
        rebuild_every = rebuild_every(),
        ptlas_updates = c.ptlas_updates,
        ptlas_full_rebuilds = c.ptlas_full_rebuilds,
        ptlas_size_fallbacks = c.ptlas_size_fallbacks,
        ptlas_cadence_refreshes = c.ptlas_cadence_refreshes,
        ptlas_count_change_rebuilds = c.ptlas_count_change_rebuilds,
        ptlas_shadow_overlaps = c.ptlas_shadow_overlaps,
        "host ray tracing: persistent TLAS (LARP_PTLAS) shutdown counters"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    static SLOT_TESTS: Mutex<()> = Mutex::new(());

    fn generous_sizes() -> SizeBudget {
        SizeBudget {
            dest_size: Some(1 << 20),
            scratch_size: Some(1 << 20),
            result_bytes: 256 << 10,
            build_scratch_bytes: 128 << 10,
            update_scratch_bytes: 64 << 10,
        }
    }

    fn resident(gpu: u64) -> Resident {
        Resident { top: true, updatable: true, gpu, ready: true }
    }

    #[test]
    fn rebuild_cadence_defaults_and_clamps() {
        for (input, expected) in [(None, 30), (Some("invalid"), 30), (Some("0"), 1), (Some("15"), 15), (Some("999999"), 10_000)] {
            assert_eq!(parse_rebuild_every(input), expected);
        }
    }

    #[test]
    fn ptlas_defaults_on_and_honors_opt_out() {
        const EXPECTED: &str = "LARP_TEST_PTLAS_EXPECTED";
        if let Ok(expected) = std::env::var(EXPECTED) {
            assert_eq!(enabled(), expected == "on");
            return;
        }
        for setting in [None, Some("0"), Some("oFf"), Some(" false "), Some("no")] {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            child.args(["--exact", "rt::ptlas::tests::ptlas_defaults_on_and_honors_opt_out"]);
            if let Some(setting) = setting {
                child.env("LARP_PTLAS", setting).env(EXPECTED, "off");
            } else {
                child.env_remove("LARP_PTLAS").env(EXPECTED, "on");
            }
            let output = child.output().unwrap();
            assert!(output.status.success(), "PTLAS {setting:?}: {}", String::from_utf8_lossy(&output.stdout));
            assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
        }
    }

    #[test]
    fn initial_then_perform_update_then_cadence_refresh() {
        let sizes = generous_sizes();
        let gpu = 0x1_0000_0000;
        let raw_flags = 0x4;

        let d0 = decide(None, None, 2829, raw_flags, sizes, 4);
        assert_eq!(d0, Decision::FullAllowUpdate(FullReason::Initial));
        let mut slot = Slot {
            num_descs: 2829,
            base_flags: raw_flags | ALLOW_UPDATE,
            gpu,
            dest_bytes: 256 << 10,
            updates_since_rebuild: 0,
            record_id: 1,
        };

        for expected_updates in 1..=3 {
            let d = decide(Some(slot), Some(resident(gpu)), 2829, raw_flags, sizes, 4);
            assert_eq!(d, Decision::PerformUpdate { next_updates: expected_updates });
            slot.updates_since_rebuild = expected_updates;
        }

        let d4 = decide(Some(slot), Some(resident(gpu)), 2829, raw_flags, sizes, 4);
        assert_eq!(d4, Decision::FullAllowUpdate(FullReason::CadenceRefresh));
    }

    #[test]
    fn num_descs_change_triggers_full_rebuild() {
        let sizes = generous_sizes();
        let gpu = 0x2_0000_0000;
        let slot = Slot {
            num_descs: 2829,
            base_flags: 0x4 | ALLOW_UPDATE,
            gpu,
            dest_bytes: 256 << 10,
            updates_since_rebuild: 2,
            record_id: 10,
        };
        assert_eq!(
            decide(Some(slot), Some(resident(gpu)), 2830, 0x4, sizes, 30),
            Decision::FullAllowUpdate(FullReason::CountChanged)
        );
        assert_eq!(
            decide(Some(slot), Some(resident(gpu)), 2806, 0x4, sizes, 30),
            Decision::FullAllowUpdate(FullReason::CountChanged)
        );
    }

    #[test]
    fn incompatible_flags_gpu_or_unready_resident_forces_full_rebuild() {
        let sizes = generous_sizes();
        let gpu = 0x3_0000_0000;
        let slot = Slot {
            num_descs: 2829,
            base_flags: 0x4 | ALLOW_UPDATE,
            gpu,
            dest_bytes: 256 << 10,
            updates_since_rebuild: 1,
            record_id: 20,
        };
        assert_eq!(
            decide(Some(slot), Some(resident(gpu)), 2829, 0x8, sizes, 30),
            Decision::FullAllowUpdate(FullReason::Incompatible)
        );
        assert_eq!(
            decide(Some(slot), Some(resident(gpu + 0x1000)), 2829, 0x4, sizes, 30),
            Decision::FullAllowUpdate(FullReason::Incompatible)
        );
        assert_eq!(
            decide(Some(slot), Some(Resident { ready: false, ..resident(gpu) }), 2829, 0x4, sizes, 30),
            Decision::FullAllowUpdate(FullReason::Initial)
        );
        assert_eq!(
            decide(Some(slot), Some(Resident { updatable: false, ..resident(gpu) }), 2829, 0x4, sizes, 30),
            Decision::FullAllowUpdate(FullReason::Initial)
        );
        assert_eq!(
            decide(Some(slot), Some(Resident { top: false, ..resident(gpu) }), 2829, 0x4, sizes, 30),
            Decision::FullAllowUpdate(FullReason::Initial)
        );
    }

    #[test]
    fn insufficient_dest_or_scratch_size_fails_closed_to_normal_full_build() {
        let gpu = 0x4_0000_0000;
        let slot = Slot {
            num_descs: 2829,
            base_flags: 0x4 | ALLOW_UPDATE,
            gpu,
            dest_bytes: 256 << 10,
            updates_since_rebuild: 1,
            record_id: 30,
        };

        let short_dest = SizeBudget { dest_size: Some((256 << 10) - 1), ..generous_sizes() };
        assert_eq!(decide(None, None, 2829, 0x4, short_dest, 30), Decision::FallbackNormalFull);
        assert_eq!(
            decide(Some(slot), Some(resident(gpu)), 2829, 0x4, short_dest, 30),
            Decision::FallbackNormalFull
        );

        let short_update_scratch = SizeBudget {
            scratch_size: Some((64 << 10) - 1),
            build_scratch_bytes: 32 << 10,
            update_scratch_bytes: 64 << 10,
            ..generous_sizes()
        };
        assert_eq!(
            decide(Some(slot), Some(resident(gpu)), 2829, 0x4, short_update_scratch, 30),
            Decision::FallbackNormalFull
        );
        assert_eq!(
            decide(None, None, 2829, 0x4, short_update_scratch, 30),
            Decision::FallbackNormalFull
        );

        let update_only_scratch = SizeBudget {
            scratch_size: Some(64 << 10),
            build_scratch_bytes: 128 << 10,
            update_scratch_bytes: 64 << 10,
            ..generous_sizes()
        };
        assert_eq!(
            decide(Some(slot), Some(resident(gpu)), 2829, 0x4, update_only_scratch, 30),
            Decision::PerformUpdate { next_updates: 2 }
        );
        assert_eq!(
            decide(None, None, 2829, 0x4, update_only_scratch, 30),
            Decision::FallbackNormalFull
        );
        assert_eq!(
            decide(Some(slot), Some(resident(gpu)), 2830, 0x4, update_only_scratch, 30),
            Decision::FallbackNormalFull
        );
        assert_eq!(
            decide(
                Some(Slot { updates_since_rebuild: 29, ..slot }),
                Some(resident(gpu)),
                2829,
                0x4,
                update_only_scratch,
                30
            ),
            Decision::FallbackNormalFull
        );
    }

    #[test]
    fn slot_store_rollback_shadow_invalidation_and_counters() {
        let _serial = SLOT_TESTS.lock().unwrap();
        let dest_a = 0xDEAD_BEEF_0000_1000;
        let dest_b = 0xDEAD_BEEF_0000_2000;
        let rec1 = 900_001;
        let rec2 = 900_002;
        note(dest_a, Some(Slot { num_descs: 10, base_flags: 0x5, gpu: 0x1000, dest_bytes: 4096, updates_since_rebuild: 0, record_id: rec1 }));
        note(dest_b, Some(Slot { num_descs: 10, base_flags: 0x5, gpu: 0x2000, dest_bytes: 4096, updates_since_rebuild: 0, record_id: rec2 }));
        cancel_recording(rec1, &[dest_a, dest_b]);
        assert!(get(dest_a).is_none(), "discarded recording must drop its own slot");
        assert_eq!(get(dest_b).map(|s| s.record_id), Some(rec2), "newer owner must survive rollback");
        assert_eq!(invalidate_shadow_upload(dest_b + 512, dest_b + 1024, 0, 0), 1);
        assert!(get(dest_b).is_none(), "shadow upload overlap must invalidate slot");

        let before = snapshot_counters();
        record_decision(Decision::FullAllowUpdate(FullReason::Initial));
        record_decision(Decision::PerformUpdate { next_updates: 1 });
        record_decision(Decision::FullAllowUpdate(FullReason::CountChanged));
        record_decision(Decision::FullAllowUpdate(FullReason::CadenceRefresh));
        record_decision(Decision::FallbackNormalFull);
        let after = snapshot_counters();
        assert_eq!(after.ptlas_updates - before.ptlas_updates, 1);
        assert_eq!(after.ptlas_full_rebuilds - before.ptlas_full_rebuilds, 3);
        assert_eq!(after.ptlas_count_change_rebuilds - before.ptlas_count_change_rebuilds, 1);
        assert_eq!(after.ptlas_cadence_refreshes - before.ptlas_cadence_refreshes, 1);
        assert_eq!(after.ptlas_size_fallbacks - before.ptlas_size_fallbacks, 1);
    }

    #[test]
    fn stagger_phases_spread_four_slots() {
        assert_eq!(stagger_phase_offset(0, 30), 0);
        assert_eq!(stagger_phase_offset(1, 30), 7);
        assert_eq!(stagger_phase_offset(2, 30), 15);
        assert_eq!(stagger_phase_offset(3, 30), 22);
    }

    #[test]
    fn ptlas_stand_in_keeps_all_instances_non_null_across_flips() {
        assert!(
            super::super::compile_compute_blob("ptlas instances", INSTANCES_PTLAS).is_some(),
            "INSTANCES_PTLAS compute shader must compile cleanly"
        );
        assert!(!can_activate(false, Some(0xDEAD_0000)));
        assert!(!can_activate(true, None));
        assert!(!can_activate(true, Some(0)));
        assert!(can_activate(true, Some(0xDEAD_0000)));

        let inert_gpu: u64 = 0x0000_0001_2345_0000;
        let real_gpu: u64 = 0x0000_0002_ABCD_0000;
        let title_blas: u64 = 0x0000_0000_8888_0000;
        let active_d3 = [0xFF00_0007u32, 0xC000_0001u32, title_blas as u32, (title_blas >> 32) as u32];

        let (out_hit, copy_hit, missed_hit) =
            translate_instance_word3(active_d3, Some((real_gpu, 42)), inert_gpu);
        assert_eq!(out_hit[0], 0xFF00_0007);
        assert_eq!(out_hit[1], 0x0000_0001);
        assert_eq!(u64::from(out_hit[2]) | (u64::from(out_hit[3]) << 32), real_gpu);
        assert_eq!(copy_hit, 42);
        assert!(!missed_hit);

        let (out_miss, copy_miss, missed_miss) = translate_instance_word3(active_d3, None, inert_gpu);
        assert_eq!(out_miss[0] >> 24, 0, "miss must zero InstanceMask");
        assert_eq!(out_miss[0] & 0x00FF_FFFF, 7, "InstanceID preserved");
        assert_eq!(u64::from(out_miss[2]) | (u64::from(out_miss[3]) << 32), inert_gpu);
        assert_eq!(copy_miss, u32::MAX);
        assert!(missed_miss);

        let null_d3 = [0xFF00_0009u32, 0, 0, 0];
        let (out_null, copy_null, missed_null) = translate_instance_word3(null_d3, None, inert_gpu);
        assert_eq!(out_null[0] >> 24, 0, "null BLAS must zero InstanceMask");
        assert_eq!(u64::from(out_null[2]) | (u64::from(out_null[3]) << 32), inert_gpu);
        assert_eq!(copy_null, u32::MAX);
        assert!(!missed_null);
    }
}
