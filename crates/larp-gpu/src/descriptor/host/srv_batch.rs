use std::cell::{Cell, OnceCell};
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::{Arc, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;

const BATCH_SRVS: u32 = 256;

pub(crate) fn srv_remake_batch_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var("LARP_SRV_REMAKE_BATCH")
            .ok()
            .is_none_or(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"));
        tracing::info!(
            on,
            "descriptor heaps: batch SRV remakes through scratch heap (LARP_SRV_REMAKE_BATCH)"
        );
        on
    })
}

#[derive(Default)]
pub(super) struct SrvHasher(u64);

impl Hasher for SrvHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_u64(u64::from(b));
        }
    }
    #[inline]
    fn write_u64(&mut self, x: u64) {
        let h = (self.0 ^ x ^ (x >> 32)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        self.0 = h ^ (h >> 29);
    }
    #[inline]
    fn write_usize(&mut self, x: usize) {
        self.write_u64(x as u64);
    }
    #[inline]
    fn write_u32(&mut self, x: u32) {
        self.write_u64(u64::from(x));
    }
}

pub(super) type SrvKey = (usize, [u32; 10]);

pub(super) struct CachedSrv<O> {
    pub(super) cpu: D3D12_CPU_DESCRIPTOR_HANDLE,
    _owner: O,
}

pub(super) struct Scratch {
    _heap: ID3D12DescriptorHeap,
    start: usize,
    step: usize,
}

impl Scratch {
    pub(super) fn at(&self, i: u32) -> D3D12_CPU_DESCRIPTOR_HANDLE {
        D3D12_CPU_DESCRIPTOR_HANDLE { ptr: self.start + i as usize * self.step }
    }
}

#[derive(Default)]
pub(super) struct SrvCache {
    pub(super) scratch: OnceCell<Option<Scratch>>,
    pub(super) entries:
        HashMap<SrvKey, CachedSrv<Arc<crate::texevents::Hosted>>, BuildHasherDefault<SrvHasher>>,
}

thread_local! {
    static SPARE_SRVS: Cell<SrvCache> = Cell::default();
}

pub(crate) struct RemakeBatch {
    pub(super) cache: Option<SrvCache>,
}

impl RemakeBatch {
    pub(crate) fn new(count: usize) -> Self {
        Self {
            cache: (count > 1 && srv_remake_batch_on())
                .then(|| SPARE_SRVS.try_with(Cell::take).unwrap_or_default()),
        }
    }
}

impl Drop for RemakeBatch {
    fn drop(&mut self) {
        if let Some(mut cache) = self.cache.take() {
            cache.entries.clear();
            let _ = SPARE_SRVS.try_with(|spare| spare.set(cache));
        }
    }
}

impl SrvCache {}

pub(super) fn make_scratch(device: &ID3D12Device) -> Option<Scratch> {
    let kind = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
    unsafe {
        let heap: ID3D12DescriptorHeap = device
            .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: kind,
                NumDescriptors: BATCH_SRVS,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
                NodeMask: 0,
            })
            .ok()?;
        let start = heap.GetCPUDescriptorHandleForHeapStart().ptr;
        let step = device.GetDescriptorHandleIncrementSize(kind) as usize;
        Some(Scratch { _heap: heap, start, step })
    }
}

pub(super) fn write_batch_srv<O: Clone>(
    entries: &mut HashMap<SrvKey, CachedSrv<O>, BuildHasherDefault<SrvHasher>>,
    key: SrvKey,
    owner: &O,
    dst: D3D12_CPU_DESCRIPTOR_HANDLE,
    scratch: impl FnOnce(u32) -> Option<D3D12_CPU_DESCRIPTOR_HANDLE>,
    create: impl FnOnce(D3D12_CPU_DESCRIPTOR_HANDLE) -> Option<()>,
    copy: impl FnOnce(D3D12_CPU_DESCRIPTOR_HANDLE, D3D12_CPU_DESCRIPTOR_HANDLE, bool),
) -> Option<()> {
    let next = entries.len() as u32;
    let (cached, hit) = match entries.entry(key) {
        std::collections::hash_map::Entry::Occupied(e) => (e.into_mut(), true),
        std::collections::hash_map::Entry::Vacant(e) => {
            let Some(cpu) = (next < BATCH_SRVS).then(|| scratch(next)).flatten() else {
                return create(dst);
            };
            create(cpu)?;
            (e.insert(CachedSrv { cpu, _owner: owner.clone() }), false)
        }
    };
    copy(dst, cached.cpu, hit);
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_batch_srv_reuses_cached_handle_and_falls_back_past_cap() {
        let mut entries: HashMap<SrvKey, CachedSrv<u64>, BuildHasherDefault<SrvHasher>> =
            HashMap::default();
        let mut created = 0u32;
        let mut copied = 0u32;
        let dst = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: 0x9000 };
        let key: SrvKey = (0x1234, [1; 10]);

        write_batch_srv(
            &mut entries,
            key,
            &7,
            dst,
            |i| Some(D3D12_CPU_DESCRIPTOR_HANDLE { ptr: 0x2000 + i as usize * 32 }),
            |_| {
                created += 1;
                Some(())
            },
            |_, _, hit| {
                assert!(!hit);
                copied += 1;
            },
        )
        .unwrap();

        write_batch_srv(
            &mut entries,
            key,
            &7,
            dst,
            |_| unreachable!("hit should not allocate scratch"),
            |_| unreachable!("hit should not recreate"),
            |d, s, hit| {
                assert!(hit);
                assert_eq!(d.ptr, 0x9000);
                assert_eq!(s.ptr, 0x2000);
                copied += 1;
            },
        )
        .unwrap();

        assert_eq!(created, 1);
        assert_eq!(copied, 2);
    }
}
