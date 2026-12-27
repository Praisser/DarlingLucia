//! A streaming pool past the title's own (`LARP_STREAM_POOL_RAISE=1`, off by
//! default): on a card with far more memory than the console, the title may
//! keep more of its textures loaded than its budget of 6236 MB holds.
//!
//! The title's pool and category budgets are raised in one ratio, once, where
//! they would otherwise be lowered ([`super::lower_budget`]). How far goes by
//! the least of what the card, the arena and the PC's free memory allow
//! ([`raised_budget`]); where that is no real gain the title's budget stays.
//!
//! One of the title's functions, the allocation of a mip job, is given the
//! pool's free bytes. It keeps them as a count of 64 KiB pages, which is
//! later turned back into bytes in 32 bits with a sign. The title's budget
//! was made for that and a larger one is not, so with a raised pool the
//! function is told of at most [`FREE_PAGES_MOST`] pages ([`job_free_bytes`]).
//! Without that hook in place the pool is never raised.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering::{Acquire, Relaxed, Release}};

use super::{BudgetSource, CATEGORIES, PAGE, RESERVED, record_effective_budget, title};

const GIB: u64 = 1 << 30;
/// The one budget that is raised: the title's as Series X. (The smaller
/// console's is chosen to save memory.)
const TITLES: u64 = 6236 << 20;
/// The least memory of a card whose pool is raised: a 16 GB card reports
/// somewhat less than 16 GiB.
const CARD_LEAST: u64 = 14 * GIB;
/// From here on a card may go to [`MOST_LARGE`], under it to [`MOST`].
const CARD_LARGE: u64 = 19 * GIB;
const MOST: u64 = 8 * GIB;
const MOST_LARGE: u64 = 12 * GIB;
/// The least memory of the PC: 24 GB, less what the system keeps of it.
const RAM_LEAST: u64 = 22 * GIB;
/// Free memory and free commit left to the rest of the game, which has
/// hardly begun to load when the pool is made. Half of what is over them may
/// go to the pool.
const RAM_KEPT: u64 = 12 * GIB;
const COMMIT_KEPT: u64 = 14 * GIB;
/// Less than this is not worth a raise.
const GAIN_LEAST: u64 = 256 << 20;
/// The most pages whose bytes fit 32 bits with a sign.
const FREE_PAGES_MOST: u64 = 0x7FFF;

/// The hook of the title's function is in place.
static HOOKED: AtomicBool = AtomicBool::new(false);
/// The pool was raised.
static RAISED: AtomicBool = AtomicBool::new(false);

/// `LARP_STREAM_POOL_RAISE=1`: whether the pool may be raised.
pub fn asked() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("LARP_STREAM_POOL_RAISE")
            .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes"))
    })
}

/// The front end placed the hook that gives the title's function
/// [`job_free_bytes`]. Call before the title runs.
pub fn hooked() {
    HOOKED.store(true, Release);
}

/// What the title's allocation of a mip job is told is free: `free` as it is
/// until the pool was raised.
pub fn job_free_bytes(free: i64) -> i64 {
    if RAISED.load(Acquire) { clamped(free) } else { free }
}

fn clamped(free: i64) -> i64 {
    free.min((FREE_PAGES_MOST * PAGE as u64) as i64)
}

/// What the card and the PC have, in bytes.
#[derive(Clone, Copy)]
struct Have {
    /// The card's dedicated memory, and the pool its live budget has room for.
    card: u64,
    room: u64,
    /// The reservation the pool's memory is handed out of.
    arena: u64,
    /// The PC's memory: installed, free, and free to commit.
    ram: u64,
    ram_free: u64,
    commit_free: u64,
}

/// The budget the title's `own` is raised to, `asked` for at launch (0: as
/// far as it goes); `None` where it is not raised.
fn raised_budget(own: u64, asked: u64, have: Have) -> Option<u64> {
    if own != TITLES || have.card < CARD_LEAST || have.ram < RAM_LEAST {
        return None;
    }
    let most = if have.card < CARD_LARGE { MOST } else { MOST_LARGE };
    let spare = have.ram_free.saturating_sub(RAM_KEPT).min(have.commit_free.saturating_sub(COMMIT_KEPT));
    let to = if asked == 0 { most } else { asked.min(most) }
        .min(have.room)
        .min(have.arena / 4 * 3)
        .min(own.saturating_add(spare / 2))
        & !(PAGE as u64 - 1);
    (to >= own + GAIN_LEAST).then_some(to)
}

/// A category's budget with the pool's raised from `own` to `to`: in the
/// same ratio. One that is no share of the pool stays.
fn raised_category(category: u64, own: u64, to: u64) -> u64 {
    if category > own || !category.is_multiple_of(PAGE as u64) {
        return category;
    }
    (u128::from(category) * u128::from(to) / u128::from(own)) as u64 & !(PAGE as u64 - 1)
}

/// Raises the title's budgets, as [`super::lower_budget`] lowers them and at
/// the same moment: `own` is the title's, `asked` the one asked for at
/// launch (0: none), `card` the card's memory and `room` the pool its budget
/// has room for. False, with nothing changed, where they are not raised.
pub(super) fn raise(own: u64, asked_for: u64, card: u64, room: u64) -> bool {
    if !asked() {
        return false;
    }
    if !HOOKED.load(Acquire) {
        tracing::warn!("streamed memory: the pool is not raised, the hook it needs is not in place (LARP_STREAM_POOL_RAISE)");
        return false;
    }
    if asked_for != 0 && asked_for <= own {
        tracing::info!(
            asked_mb = asked_for >> 20,
            "streamed memory: the pool is not raised, a smaller stream budget was chosen (LARP_STREAM_POOL_RAISE)"
        );
        return false;
    }
    let have = Have {
        card,
        room,
        arena: RESERVED.load(Relaxed) as u64,
        // Not known counts as none.
        ram: crate::host::total_physical_ram().unwrap_or(0),
        ram_free: crate::host::available_physical_ram().unwrap_or(0),
        commit_free: crate::host::commit_headroom().unwrap_or(0),
    };
    let Some(to) = raised_budget(own, asked_for, have) else {
        tracing::info!(
            title_mb = own >> 20,
            card_mb = have.card >> 20,
            card_room_mb = have.room >> 20,
            arena_mb = have.arena >> 20,
            ram_mb = have.ram >> 20,
            ram_free_mb = have.ram_free >> 20,
            commit_free_mb = have.commit_free >> 20,
            "streamed memory: the pool is not raised, the card or the PC has no room for it (LARP_STREAM_POOL_RAISE)"
        );
        return false;
    };
    RAISED.store(true, Release);
    let t = title();
    let mut said = Vec::with_capacity(CATEGORIES);
    for i in 0..CATEGORIES {
        let at = (t.categories + i * 8) as *mut u64;
        // SAFETY: the title's ten budgets, eight bytes each, in its mapped
        // image; its init thread is in the pager's init and nothing reads
        // them before a hand-out.
        unsafe {
            let was = at.read_volatile();
            let now = raised_category(was, own, to);
            at.write_volatile(now);
            said.push(format!("{} to {}", was >> 20, now >> 20));
        }
    }
    // SAFETY: the title's pool budget, eight bytes, as above.
    unsafe { (t.budget as *mut u64).write_volatile(to) };
    record_effective_budget(to, BudgetSource::Raised);
    tracing::info!(
        "streamed memory: the title's pool budget raised from {} MB to {} MB (LARP_STREAM_POOL_RAISE), its category \
         budgets in MB: {}",
        own >> 20,
        to >> 20,
        said.join(", ")
    );
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLENTY: Have = Have {
        card: 16 * GIB,
        room: 10 * GIB,
        arena: 64 * GIB,
        ram: 32 * GIB,
        ram_free: 26 * GIB,
        commit_free: 40 * GIB,
    };

    #[test]
    fn the_pool_is_raised_as_far_as_card_and_pc_allow() {
        assert_eq!(raised_budget(TITLES, 0, PLENTY), Some(MOST));
        let large = Have { card: 24 * GIB, room: 18 * GIB, ..PLENTY };
        assert_eq!(raised_budget(TITLES, 0, large), Some(MOST_LARGE));
        // Asked for: that much, and no more than the card's most.
        assert_eq!(raised_budget(TITLES, 7 * GIB, PLENTY), Some(7 * GIB));
        assert_eq!(raised_budget(TITLES, 11 * GIB, PLENTY), Some(MOST));
        // The least of the limits holds.
        assert_eq!(raised_budget(TITLES, 0, Have { room: 7 * GIB, ..PLENTY }), Some(7 * GIB));
        assert_eq!(raised_budget(TITLES, 0, Have { arena: 10 * GIB, ..PLENTY }), Some(7680 << 20));
        assert_eq!(raised_budget(TITLES, 0, Have { ram_free: 14 * GIB, ..PLENTY }), Some(TITLES + GIB));
        assert_eq!(raised_budget(TITLES, 0, Have { commit_free: 16 * GIB, ..PLENTY }), Some(TITLES + GIB));
    }

    #[test]
    fn the_titles_budget_stays_without_the_room() {
        for have in [
            Have { card: 12 * GIB, ..PLENTY },
            Have { ram: 16 * GIB, ..PLENTY },
            Have { room: 6 * GIB, ..PLENTY },
            Have { arena: 8 * GIB, ..PLENTY },
            Have { ram_free: 12 * GIB, ..PLENTY },
            Have { commit_free: 0, ..PLENTY },
        ] {
            assert_eq!(raised_budget(TITLES, 0, have), None);
        }
        assert_eq!(raised_budget(3977 << 20, 0, PLENTY), None, "the smaller console's");
        assert_eq!(raised_budget(0, 0, PLENTY), None);
    }

    #[test]
    fn categories_grow_with_the_pool() {
        let own = TITLES;
        assert_eq!(raised_category(own, own, MOST), MOST);
        assert_eq!(raised_category(0, own, MOST), 0);
        let grown = raised_category(100 << 20, own, MOST);
        assert!(grown > 100 << 20 && grown.is_multiple_of(PAGE as u64));
        assert_eq!(raised_category(u64::MAX, own, MOST), u64::MAX, "no share of the pool");
    }

    #[test]
    fn a_jobs_free_bytes_fit_32_bits() {
        assert_eq!(clamped(-5), -5);
        assert_eq!(clamped(3 << 20), 3 << 20);
        assert!(i32::try_from(clamped(8 << 30)).is_ok());
        assert_eq!(job_free_bytes(8 << 30), 8 << 30, "as it is until the pool was raised");
    }
}
