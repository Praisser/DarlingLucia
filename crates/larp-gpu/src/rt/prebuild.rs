//! Collision-safe memoization of the host device's
//! `GetRaytracingAccelerationStructurePrebuildInfo` answers, keyed by complete
//! `u32` input shape (`LARP_RT_PREBUILD_MEMO`, on by default).
//!
//! Bounded to [`PREBUILD_KEPT_MOST`] shapes via CLOCK eviction and scoped to
//! a single D3D12 device: another device, a removed device, or a zero-size
//! answer is queried directly and never cached. Diagnostics builds spot-check
//! one hit in [`VALIDATE_EVERY`] against the driver and disable caching if
//! a discrepancy is observed.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, RwLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

type Inputs = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS;
type Info = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO;

/// Maximum number of unique acceleration structure shapes retained in the CLOCK cache.
pub(super) const PREBUILD_KEPT_MOST: usize = 4096;

/// Diagnostics builds spot-check one cache hit in this many against the driver.
#[cfg(feature = "diagnostics")]
const VALIDATE_EVERY: u64 = 1024;

#[derive(Default)]
pub(super) struct PrebuildKept {
    sizes: HashMap<Arc<[u32]>, ([u64; 3], AtomicBool)>,
    order: VecDeque<Arc<[u32]>>,
}

impl PrebuildKept {
    pub(super) fn get(&self, key: &[u32]) -> Option<[u64; 3]> {
        let (value, used) = self.sizes.get(key)?;
        used.store(true, Ordering::Relaxed);
        Some(*value)
    }

    pub(super) fn insert(&mut self, key: &[u32], sizes: [u64; 3]) {
        self.put(key, sizes, PREBUILD_KEPT_MOST);
    }

    fn put(&mut self, key: &[u32], sizes: [u64; 3], cap: usize) {
        if self.sizes.contains_key(key) {
            return;
        }
        while self.order.len() >= cap {
            let oldest = self.order.pop_front().unwrap();
            if self.sizes[&oldest].1.swap(false, Ordering::Relaxed) {
                self.order.push_back(oldest);
            } else {
                self.sizes.remove(&oldest);
            }
        }
        let key = Arc::<[u32]>::from(key);
        self.order.push_back(key.clone());
        self.sizes.insert(key, (sizes, AtomicBool::new(false)));
    }
}

static PREBUILD_KEPT: LazyLock<RwLock<PrebuildKept>> = LazyLock::new(RwLock::default);
static PREBUILD_DEVICE: AtomicUsize = AtomicUsize::new(0);
static PREBUILD_OFF: AtomicBool = AtomicBool::new(false);
static PREBUILD_HITS: AtomicU64 = AtomicU64::new(0);
static PREBUILD_ASKED: AtomicU64 = AtomicU64::new(0);

/// Serializes every CPU field of `inputs` and its geometry descriptions (plus
/// null/non-null presence of GPU addresses) into `key`. Returns `false` for
/// array-of-pointers layouts or unsupported geometry types.
///
/// # Safety
/// For a bottom level with `NumDescs > 0`, `pGeometryDescs` must point to
/// `NumDescs` valid `D3D12_RAYTRACING_GEOMETRY_DESC` entries.
pub(super) unsafe fn prebuild_key(inputs: &Inputs, key: &mut Vec<u32>) -> bool {
    key.clear();
    if inputs.DescsLayout != D3D12_ELEMENTS_LAYOUT_ARRAY {
        return false;
    }
    let top = inputs.Type == D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL;
    key.extend_from_slice(&[inputs.Type.0 as u32, inputs.Flags.0 as u32, inputs.NumDescs]);
    if top {
        // SAFETY: top-level union member.
        key.push(u32::from(unsafe { inputs.Anonymous.InstanceDescs } != 0));
        return true;
    }
    if inputs.NumDescs == 0 {
        return true;
    }
    // SAFETY: caller guarantees `pGeometryDescs` points to `NumDescs` entries.
    let geometries = unsafe { std::slice::from_raw_parts(inputs.Anonymous.pGeometryDescs, inputs.NumDescs as usize) };
    key.reserve(geometries.len() * 10);
    for d in geometries {
        key.extend_from_slice(&[d.Type.0 as u32, d.Flags.0 as u32]);
        if d.Type == D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES {
            // SAFETY: `d.Type` is `TRIANGLES`.
            let t = unsafe { d.Anonymous.Triangles };
            let stride = t.VertexBuffer.StrideInBytes;
            let present = u32::from(t.Transform3x4 != 0)
                | (u32::from(t.IndexBuffer != 0) << 1)
                | (u32::from(t.VertexBuffer.StartAddress != 0) << 2);
            key.extend_from_slice(&[
                t.IndexFormat.0 as u32,
                t.VertexFormat.0 as u32,
                t.IndexCount,
                t.VertexCount,
                stride as u32,
                (stride >> 32) as u32,
                present,
            ]);
        } else if d.Type == D3D12_RAYTRACING_GEOMETRY_TYPE_PROCEDURAL_PRIMITIVE_AABBS {
            // SAFETY: `d.Type` is `PROCEDURAL_PRIMITIVE_AABBS`.
            let a = unsafe { d.Anonymous.AABBs };
            let stride = a.AABBs.StrideInBytes;
            key.extend_from_slice(&[
                a.AABBCount as u32,
                (a.AABBCount >> 32) as u32,
                stride as u32,
                (stride >> 32) as u32,
                u32::from(a.AABBs.StartAddress != 0),
            ]);
        } else {
            key.clear();
            return false;
        }
    }
    true
}

thread_local! {
    static PREBUILD_KEY: std::cell::RefCell<Vec<u32>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn owned_by(owner: &AtomicUsize, device: usize) -> bool {
    match owner.compare_exchange(0, device, Ordering::Relaxed, Ordering::Relaxed) {
        Ok(_) => true,
        Err(current) => current == device,
    }
}

fn keepable(info: &Info, healthy: bool) -> bool {
    healthy && info.ResultDataMaxSizeInBytes != 0
}

fn sizes(info: &Info) -> [u64; 3] {
    [info.ResultDataMaxSizeInBytes, info.ScratchDataSizeInBytes, info.UpdateScratchDataSizeInBytes]
}

/// Queries `GetRaytracingAccelerationStructurePrebuildInfo` on `device`,
/// serving from the collision-safe CLOCK cache when enabled and valid.
///
/// # Safety
/// Same contract as `ID3D12Device5::GetRaytracingAccelerationStructurePrebuildInfo`.
pub(super) unsafe fn prebuild_info(device: &ID3D12Device5, inputs: &Inputs) -> Info {
    let ask = || {
        let mut info = Info::default();
        // SAFETY: caller's guarantee.
        unsafe { device.GetRaytracingAccelerationStructurePrebuildInfo(inputs, &mut info) };
        info
    };
    if !super::prebuild_memo_on()
        || PREBUILD_OFF.load(Ordering::Relaxed)
        || !owned_by(&PREBUILD_DEVICE, device.as_raw() as usize)
    {
        return ask();
    }
    PREBUILD_KEY.with_borrow_mut(|key| {
        // SAFETY: caller's guarantee.
        if !unsafe { prebuild_key(inputs, key) } {
            return ask();
        }
        let kept = PREBUILD_KEPT.read().unwrap_or_else(|e| e.into_inner()).get(key);
        if let Some([result, scratch, update]) = kept {
            #[cfg_attr(not(feature = "diagnostics"), allow(unused_variables))]
            let hits = PREBUILD_HITS.fetch_add(1, Ordering::Relaxed);
            let info = Info {
                ResultDataMaxSizeInBytes: result,
                ScratchDataSizeInBytes: scratch,
                UpdateScratchDataSizeInBytes: update,
            };
            #[cfg(feature = "diagnostics")]
            if hits % VALIDATE_EVERY == VALIDATE_EVERY - 1 {
                let fresh = ask();
                if sizes(&fresh) != sizes(&info) {
                    PREBUILD_OFF.store(true, Ordering::Relaxed);
                    tracing::error!(
                        kept = ?sizes(&info),
                        driver = ?sizes(&fresh),
                        "host ray tracing: kept prebuild size disagrees with driver; prebuild memo disabled"
                    );
                    return fresh;
                }
            }
            return info;
        }
        let info = ask();
        PREBUILD_ASKED.fetch_add(1, Ordering::Relaxed);
        // SAFETY: plain query on a live device.
        let healthy = unsafe { device.GetDeviceRemovedReason() }.is_ok();
        if keepable(&info, healthy) {
            PREBUILD_KEPT.write().unwrap_or_else(|e| e.into_inner()).insert(key, sizes(&info));
        }
        info
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_retains_recent_shapes_and_bounds_misses() {
        let mut cache = PrebuildKept::default();
        for i in 1..=3 {
            cache.put(&[i], [i as u64; 3], 3);
        }
        assert_eq!(cache.get(&[1]), Some([1; 3]));
        cache.put(&[4], [4; 3], 3);
        assert!(cache.get(&[2]).is_none());
        assert_eq!(cache.get(&[1]), Some([1; 3]));
        assert_eq!(cache.order.len(), 3);
    }

    #[test]
    fn prebuild_cache_hits_under_concurrent_read_locks() {
        let cache = RwLock::new(PrebuildKept::default());
        cache.write().unwrap().insert(&[7, 8], [1, 2, 3]);
        let a = cache.read().unwrap();
        let b = cache
            .try_read()
            .expect("a second reader while the first holds its lock");
        assert_eq!(a.get(&[7, 8]), Some([1, 2, 3]));
        assert_eq!(b.get(&[7, 8]), Some([1, 2, 3]));
        assert!(cache.try_write().is_err());
        drop((a, b));
        cache.write().unwrap().insert(&[9], [4, 5, 6]);
        assert_eq!(cache.read().unwrap().sizes.len(), 2);
    }

    #[test]
    fn prebuild_cache_deduplicates_concurrent_misses_and_evicts_one_answer() {
        let mut cache = PrebuildKept::default();
        let cap = PREBUILD_KEPT_MOST as u32;
        assert_eq!(cap, 4096);
        for n in 0..=cap {
            cache.insert(&[n], [n as u64, 2, 3]);
            cache.insert(&[n], [n as u64, 2, 3]);
        }
        assert_eq!(cache.order.len(), cap as usize);
        assert_eq!(cache.sizes.len(), cap as usize);
        assert!(!cache.sizes.contains_key(&[0][..]));
        assert_eq!(cache.sizes[&[1][..]].0, [1, 2, 3]);
        assert_eq!(cache.sizes[&[cap][..]].0, [cap as u64, 2, 3]);
    }

    #[test]
    fn the_memo_is_kept_for_the_first_device_only() {
        let owner = AtomicUsize::new(0);
        assert!(owned_by(&owner, 0x1000));
        assert!(owned_by(&owner, 0x1000));
        assert!(!owned_by(&owner, 0x2000), "another device asks the driver directly");
    }

    #[test]
    fn removed_devices_and_zero_answers_are_never_kept() {
        let sized = Info {
            ResultDataMaxSizeInBytes: 4096,
            ScratchDataSizeInBytes: 512,
            UpdateScratchDataSizeInBytes: 0,
        };
        assert!(keepable(&sized, true));
        assert!(!keepable(&sized, false));
        assert!(!keepable(&Info::default(), true));
        assert_eq!(sizes(&sized), [4096, 512, 0]);
    }

    #[test]
    fn prebuild_key_distinguishes_shapes_and_supports_procedural_aabbs() {
        let aabb_desc = D3D12_RAYTRACING_GEOMETRY_DESC {
            Type: D3D12_RAYTRACING_GEOMETRY_TYPE_PROCEDURAL_PRIMITIVE_AABBS,
            Flags: D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE,
            Anonymous: D3D12_RAYTRACING_GEOMETRY_DESC_0 {
                AABBs: D3D12_RAYTRACING_GEOMETRY_AABBS_DESC {
                    AABBCount: 16,
                    AABBs: D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE { StartAddress: 0x1000, StrideInBytes: 24 },
                },
            },
        };
        let inputs_a = Inputs {
            Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL,
            Flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE,
            NumDescs: 1,
            DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
            Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 {
                pGeometryDescs: &aabb_desc,
            },
        };
        let mut aabb_desc_b = aabb_desc;
        aabb_desc_b.Anonymous.AABBs.AABBCount = 17;
        let inputs_b = Inputs {
            Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 {
                pGeometryDescs: &aabb_desc_b,
            },
            ..inputs_a
        };
        let (mut key_a, mut key_b) = (Vec::new(), Vec::new());
        assert!(unsafe { prebuild_key(&inputs_a, &mut key_a) });
        assert!(unsafe { prebuild_key(&inputs_b, &mut key_b) });
        assert_ne!(key_a, key_b);
    }
}
