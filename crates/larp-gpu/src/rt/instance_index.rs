//! Optional hash index for the `INSTANCES` pass. Each `uint4` holds four tagged
//! one-based row numbers in the immutable, sorted BLAS table. Zero ends
//! a probe chain. A tag only filters loads, never establishes identity.
//! Keep the format, mix and probe limit in sync with `INSTANCES` / `INSTANCES_PTLAS`.

const ROW_BITS: u32 = 20;
const ROW_MASK: u32 = (1 << ROW_BITS) - 1;
const GROUPS: usize = 4;

fn hash(name: u64) -> u32 {
    let mut h = name as u32 ^ ((name >> 32) as u32).wrapping_mul(0x9e37_79b9);
    h ^= h >> 16;
    h = h.wrapping_mul(0x7feb_352d);
    h ^ (h >> 15)
}

pub(super) fn group_mask(index: &[u32]) -> u32 {
    (index.len() as u32 / 4).saturating_sub(1)
}

pub(super) fn build(table: &[u64]) -> Vec<u32> {
    let rows = table.len() / 2;
    if !(64..=ROW_MASK as usize).contains(&rows) {
        return Vec::new();
    }
    let mut slots = vec![0; (rows * 2).next_power_of_two()];
    let mask = group_mask(&slots);
    for (i, pair) in table.chunks_exact(2).enumerate() {
        let h = hash(pair[0]);
        // If all groups fill up, the shader exhausting these groups falls
        // back to the original binary search. Never evict another row.
        for step in 0..GROUPS {
            let at = ((h as usize + step) & mask as usize) * 4;
            if let Some(slot) = slots[at..at + 4].iter_mut().find(|s| **s == 0) {
                *slot = (h & !ROW_MASK) | (i as u32 + 1);
                break;
            }
        }
    }
    slots
}

#[cfg(test)]
mod tests {
    use super::*;

    // Model the shader, counting vector loads from the index and table.
    // The final position offset read is common to both paths.
    fn lookup(table: &[u64], index: &[u32], name: u64) -> (Option<usize>, usize) {
        let mut loads = 0;
        if !index.is_empty() {
            let h = hash(name);
            for step in 0..GROUPS {
                let start = (h.wrapping_add(step as u32) & group_mask(index)) as usize * 4;
                let group = &index[start..start + 4];
                loads += 1;
                if let Some(&slot) = group.iter().find(|&&s| (s ^ h) & !ROW_MASK == 0)
                    && slot != 0
                {
                    loads += 1;
                    let row = (slot & ROW_MASK) as usize - 1;
                    if table[2 * row] == name {
                        return (Some(row), loads);
                    }
                    break;
                }
                if group[3] == 0 {
                    return (None, loads);
                }
            }
        }
        let (mut lo, mut hi) = (0, table.len() / 2);
        while lo < hi {
            let mid = (lo + hi) / 2;
            loads += 1;
            if table[mid * 2] < name {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        loads += usize::from(lo < table.len() / 2);
        ((table.get(2 * lo) == Some(&name)).then_some(lo), loads)
    }

    #[test]
    fn sorted_and_indexed_search_agree_for_hits_holes_and_high_bits() {
        for n in [0, 1, 63, 64, 65, 1024, 4096] {
            let table: Vec<u64> = (0..n).flat_map(|i| [0x1_0000_0000 + i * 256, i]).collect();
            let index = build(&table);
            assert_eq!(group_mask(&index) == 0, n < 64);
            let (mut old, mut new) = (0, 0);
            for (i, pair) in table.chunks_exact(2).enumerate() {
                let name = pair[0];
                let (hit, cost) = lookup(&table, &index, name);
                assert_eq!(hit, Some(i));
                old += lookup(&table, &[], name).1;
                new += cost;
                for miss in [name - 1, name + 1, name ^ (1 << 32), u64::MAX] {
                    assert_eq!(lookup(&table, &index, miss).0, None);
                }
            }
            if n == 4096 {
                assert!(new < old / 4);
            }
        }
    }

    #[test]
    fn probe_overflow_wraps_and_falls_back_without_aliasing_names() {
        let seed = (0u32..).find(|&v| hash(v.into()) & 31 == 31).unwrap();
        let name = |i: u32| u64::from(i) << 32 | u64::from(seed ^ i.wrapping_mul(0x9e37_79b9));
        let table: Vec<_> = (1..=64).flat_map(|i| [name(i), u64::from(i)]).collect();
        let index = build(&table);
        assert_eq!(index.iter().filter(|&&v| v != 0).count(), 16);
        for i in 1..=64 {
            assert_eq!(lookup(&table, &index, name(i)).0, Some(i as usize - 1));
        }
        assert_eq!(lookup(&table, &index, name(65)).0, None);
    }
}
