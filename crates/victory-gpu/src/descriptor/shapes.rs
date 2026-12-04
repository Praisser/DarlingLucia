//! The shapes of views of placed memory ([`super::Views`]), and the view
//! table's entries, kept so that the threads that make and read views share
//! no lock.
//!
//! In the world the title makes 13,000 to 17,000 views a frame and their
//! records are read back 110,000 to 140,000 times a frame (run 91), by its
//! own threads, eight that record lists and the helpers beside them. Every
//! one of those took the lock of the view table: shared, but a lock that is
//! taken is a word of memory written, and that word went from core to core
//! each time. With six threads at it, reading a record cost 130 to 150 ns
//! and making a placed view 400 (`shape_bench`: 13 to 19 and 60 now), and
//! `view_at` alone took 8.8 ms of processor time a frame (trace 91) with a
//! table of 40,000 shapes.
//!
//! Here nothing a reader touches is written by another reader:
//!
//! - [`Chunked`]: values in the order they came, in chunks that are never
//!   moved or freed. A value, once there, is read by its number alone.
//! - [`Index`]: the number of each value by its hash, in slots that are
//!   written once and read without a lock. A fuller index is made beside the
//!   old one, which stays for the readers still in it.
//! - [`Interned`]: the two together. Finding a value locks nothing; adding
//!   one (a few a second once the world is in) takes the table's own lock.
//! - [`Entries`]: the view table's entries, each with its generation, read
//!   without the lock while the table's writers change them under theirs.
//!
//! A shape is kept in two parts ([`number`]): its kind, and three numbers.
//! The world's shapes are nearly all buffers, a few dozen kinds of them
//! (format, stride, flags) in thousands of sizes each: 28,748 shapes of
//! shader views of buffers were 81 kinds (run 88). A shape is 116 bytes and
//! a kind's number with three numbers is 16.

use std::mem::MaybeUninit;
use std::sync::Mutex;
use std::sync::atomic::{AtomicPtr, AtomicU32, AtomicU64, Ordering::SeqCst};

/// Words of a shape.
pub(super) const WORDS: usize = 29;

/// A view of placed memory without its address: whether it is unordered
/// access (word 0), the resource description (words 1 to 14), and the
/// view's words but the two that hold the address (words 15 to 28: the
/// view's 0 to 9 and 12 to 15).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(super) struct Shape(pub(super) [u32; WORDS]);

impl Shape {
    /// A placed view's shape and its address.
    pub(super) fn of(unordered: bool, resource: &[u32; 14], desc: &[u32; 16]) -> (Shape, u64) {
        let mut words = [0u32; WORDS];
        words[0] = u32::from(unordered);
        words[1..15].copy_from_slice(resource);
        words[15..25].copy_from_slice(&desc[..10]);
        words[25..].copy_from_slice(&desc[12..]);
        (Shape(words), u64::from(desc[10]) | u64::from(desc[11]) << 32)
    }

    /// The view of this shape at `address`: whether it is unordered access,
    /// the resource description and the view's.
    pub(super) fn at(&self, address: u64) -> (bool, [u32; 14], [u32; 16]) {
        let mut resource = [0u32; 14];
        resource.copy_from_slice(&self.0[1..15]);
        let mut desc = [0u32; 16];
        desc[..10].copy_from_slice(&self.0[15..25]);
        (desc[10], desc[11]) = (address as u32, (address >> 32) as u32);
        desc[12..].copy_from_slice(&self.0[25..]);
        (self.0[0] != 0, resource, desc)
    }

    /// The three words of the shape that are numbers of the one view rather
    /// than of its kind: the low half of the resource's width (a buffer's
    /// bytes), and of the view's union the low half of a buffer's first
    /// element and the count of its elements. A shader view's union begins
    /// at its word 4 and an unordered one's at its word 2.
    fn numbers(&self) -> [usize; 3] {
        if self.0[0] != 0 { [5, 17, 19] } else { [5, 19, 21] }
    }

    /// The shape's kind (itself with its numbers at zero) and its numbers.
    fn split(&self) -> (Shape, [u32; 3]) {
        let at = self.numbers();
        let mut kind = *self;
        let numbers = at.map(|at| std::mem::take(&mut kind.0[at]));
        (kind, numbers)
    }

    /// The shape of `kind` with `numbers`.
    fn joined(kind: Shape, numbers: [u32; 3]) -> Shape {
        let mut shape = kind;
        for (at, number) in shape.numbers().into_iter().zip(numbers) {
            shape.0[at] = number;
        }
        shape
    }
}

/// Words hashed to 64 bits, two at a time through a 64 by 64 bit product
/// (both halves of it, folded): eight products for a shape.
fn hash(words: &[u32]) -> u64 {
    fn folded(a: u64, b: u64) -> u64 {
        let product = u128::from(a) * u128::from(b);
        product as u64 ^ (product >> 64) as u64
    }
    let mut hash = 0x2d35_8dcc_aa6c_78a5u64;
    for four in words.chunks(4) {
        let word = |n: usize| u64::from(four.get(n).copied().unwrap_or(0));
        let (a, b) = (word(0) | word(1) << 32, word(2) | word(3) << 32);
        hash = folded(a ^ 0x8bb8_4b93_962e_acc9, b ^ hash);
    }
    folded(hash ^ words.len() as u64, 0x4b33_a62e_d433_d4a3)
}

/// Values in the order they were added, `1 << BITS` to a chunk. A chunk is
/// made when the first value of it comes and is never moved or freed, so a
/// value that is there is read without a lock, by its number.
pub(super) struct Chunked<T, const BITS: u32, const CHUNKS: usize> {
    chunks: [AtomicPtr<T>; CHUNKS],
    len: AtomicU32,
}

impl<T, const BITS: u32, const CHUNKS: usize> Chunked<T, BITS, CHUNKS> {
    pub(super) const fn new() -> Self {
        Self { chunks: [const { AtomicPtr::new(std::ptr::null_mut()) }; CHUNKS], len: AtomicU32::new(0) }
    }

    /// How many values there are.
    pub(super) fn len(&self) -> u32 {
        self.len.load(SeqCst)
    }

    /// The most values there can be.
    pub(super) const fn most() -> u64 {
        (CHUNKS as u64) << BITS
    }

    /// Bytes of the chunks made so far.
    #[cfg(any(test, all(windows, feature = "diagnostics")))]
    pub(super) fn bytes(&self) -> u64 {
        (u64::from(self.len().div_ceil(1 << BITS)) * size_of::<T>() as u64) << BITS
    }

    /// Value `at`, if there is one.
    pub(super) fn get(&self, at: u32) -> Option<&T> {
        if at >= self.len.load(SeqCst) {
            return None;
        }
        let chunk = self.chunks[(at >> BITS) as usize].load(SeqCst);
        // SAFETY: a value below `len` was written whole into a chunk before
        // `len` passed it, and neither it nor the chunk changes place after.
        Some(unsafe { &*chunk.add((at & ((1 << BITS) - 1)) as usize) })
    }

    /// Adds `value` and returns its number; `None` when every chunk is full.
    /// One thread at a time (under the lock of whatever holds this).
    pub(super) fn push(&self, value: T) -> Option<u32> {
        let at = self.len.load(SeqCst);
        let chunk = (at >> BITS) as usize;
        let slot = self.chunks.get(chunk)?;
        let mut memory = slot.load(SeqCst);
        if memory.is_null() {
            let made: Box<[MaybeUninit<T>]> = Box::new_uninit_slice(1 << BITS);
            memory = Box::leak(made).as_mut_ptr().cast::<T>();
            slot.store(memory, SeqCst);
        }
        // SAFETY: inside the chunk, and no reader looks at a value at or
        // past `len`.
        unsafe { memory.add((at & ((1 << BITS) - 1)) as usize).write(value) };
        self.len.store(at + 1, SeqCst);
        Some(at)
    }
}

/// Where each value is, by its hash: slots of the hash's upper half and the
/// value's number plus one (0: none), looked through from the hash's place
/// on. At most half of them are taken, so a search ends at an empty one.
struct Index {
    slots: Box<[AtomicU64]>,
}

impl Index {
    fn with(slots: usize) -> Index {
        Index { slots: (0..slots).map(|_| AtomicU64::new(0)).collect() }
    }

    /// The number of the value with this `tag` (its hash's upper half) that
    /// `is` the one looked for.
    fn find(&self, tag: u64, is: impl Fn(u32) -> bool) -> Option<u32> {
        let mask = self.slots.len() - 1;
        let mut at = tag as usize & mask;
        loop {
            let slot = self.slots[at].load(SeqCst);
            if slot == 0 {
                return None;
            }
            let number = slot as u32 - 1;
            if slot >> 32 == tag && is(number) {
                return Some(number);
            }
            at = (at + 1) & mask;
        }
    }

    /// Notes value `number` under `tag`, in the first free slot from the
    /// tag's place on.
    fn put(&self, tag: u64, number: u32) {
        let mask = self.slots.len() - 1;
        let mut at = tag as usize & mask;
        while self.slots[at].load(SeqCst) != 0 {
            at = (at + 1) & mask;
        }
        self.slots[at].store(tag << 32 | u64::from(number + 1), SeqCst);
    }
}

/// Distinct values, each with a number: found without a lock, added under
/// this one's own.
struct Interned<T, const BITS: u32, const CHUNKS: usize> {
    values: Chunked<T, BITS, CHUNKS>,
    index: AtomicPtr<Index>,
    /// Held to add a value: the bytes of every index made so far (the ones
    /// replaced stay, for the readers still in them: together they are no
    /// bigger than the one in use).
    adding: Mutex<u64>,
}

impl<T: Copy + PartialEq, const BITS: u32, const CHUNKS: usize> Interned<T, BITS, CHUNKS> {
    const fn new() -> Self {
        Self { values: Chunked::new(), index: AtomicPtr::new(std::ptr::null_mut()), adding: Mutex::new(0) }
    }

    /// The number of `value`, whose hash is `hash`, if it is there.
    fn find(&self, hash: u64, value: &T) -> Option<u32> {
        // SAFETY: an index, once made, stays.
        let index = unsafe { self.index.load(SeqCst).as_ref() }?;
        index.find(hash >> 32, |number| self.values.get(number) == Some(value))
    }

    /// The number of `value`, a new one if it is not there yet (and
    /// whether it is new); `None` when there are `most` values already.
    fn number(&self, hash: u64, value: &T, most: u32) -> Option<(u32, bool)> {
        if let Some(number) = self.find(hash, value) {
            return Some((number, false));
        }
        let mut made = self.adding.lock().unwrap_or_else(|e| e.into_inner());
        // (Added by another thread meanwhile, or the index in use is one
        // this thread's search did not see.)
        if let Some(number) = self.find(hash, value) {
            return Some((number, false));
        }
        let count = self.values.len();
        if count >= most {
            return None;
        }
        // SAFETY: an index, once made, stays.
        let mut index = unsafe { self.index.load(SeqCst).as_ref() };
        if index.is_none_or(|index| (count as usize + 1) * 2 > index.slots.len()) {
            let wider: &Index = Box::leak(Box::new(Index::with(((count as usize + 1) * 4).next_power_of_two().max(1 << 10))));
            *made += (wider.slots.len() * size_of::<AtomicU64>()) as u64;
            for slot in index.map_or(&[][..], |index| &index.slots[..]) {
                let slot = slot.load(SeqCst);
                if slot != 0 {
                    wider.put(slot >> 32, slot as u32 - 1);
                }
            }
            self.index.store(std::ptr::from_ref(wider).cast_mut(), SeqCst);
            index = Some(wider);
        }
        let number = self.values.push(*value)?;
        index?.put(hash >> 32, number);
        Some((number, true))
    }

    /// Value `number`.
    fn at(&self, number: u32) -> Option<T> {
        self.values.get(number).copied()
    }

    /// Bytes held: the values' chunks and the indexes.
    #[cfg(any(test, all(windows, feature = "diagnostics")))]
    fn bytes(&self) -> u64 {
        self.values.bytes() + *self.adding.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The kinds of shapes: 256 to a chunk, a million at most.
static KINDS: Interned<Shape, 8, 4096> = Interned::new();
/// The shapes, each its kind's number and its three numbers: 4,096 to a
/// chunk.
static SHAPES: Interned<[u32; 4], 12, 1024> = Interned::new();

/// A shape's parts as they are kept and their hashes, if its kind is there.
fn parts(shape: &Shape, add: bool) -> Option<([u32; 4], u64)> {
    let (kind, numbers) = shape.split();
    let hashed = hash(&kind.0);
    let kind = if add { KINDS.number(hashed, &kind, u32::MAX)?.0 } else { KINDS.find(hashed, &kind)? };
    let kept = [kind, numbers[0], numbers[1], numbers[2]];
    Some((kept, hash(&kept)))
}

/// The number of `shape`, if it has one: nothing is locked.
pub(super) fn find(shape: &Shape) -> Option<u32> {
    let (kept, hashed) = parts(shape, false)?;
    SHAPES.find(hashed, &kept)
}

/// The number of `shape`, a new one if it has none yet (and whether it is
/// new); `None` when there are `most` shapes already.
pub(super) fn number(shape: &Shape, most: u32) -> Option<(u32, bool)> {
    let (kept, hashed) = parts(shape, true)?;
    SHAPES.number(hashed, &kept, most)
}

/// Shape `number`: nothing is locked.
pub(super) fn at(number: u32) -> Option<Shape> {
    let [kind, numbers @ ..] = SHAPES.at(number)?;
    Some(Shape::joined(KINDS.at(kind)?, numbers))
}

/// For the memory line: the shapes kept, their kinds, and the bytes both
/// hold.
#[cfg(any(test, all(windows, feature = "diagnostics")))]
pub(super) fn kept() -> [u64; 3] {
    [u64::from(SHAPES.values.len()), u64::from(KINDS.values.len()), SHAPES.bytes() + KINDS.bytes()]
}

/// An entry: its generation, then its view's words (a placed view's 31 are
/// the most; the first says which kind of view it is and so how many
/// follow). 128 bytes that begin a line of the processor's memory: a view of
/// a resource with its description, or a sampler, is read from one line.
#[repr(align(64))]
struct Entry([AtomicU32; 1 + super::VIEW_WORDS]);

/// The view table's entries ([`super::Views`]) as a reader finds them
/// without the table's lock: for each its generation and its view, as words
/// that are each read and written whole.
///
/// The table's writers (a view not seen before, a resource released) change
/// an entry under their lock: the generation goes to 0 (and stays there
/// while the entry is free), the view's words are written, and the
/// generation is set. A reader that finds the generation it looks for before
/// and after it has read the words has read that generation's view: an
/// entry's generations only go up, so none comes again while it reads.
pub(super) struct Entries {
    entries: Chunked<Entry, 10, 4096>,
}

impl Entries {
    pub(super) const fn new() -> Self {
        Self { entries: Chunked::new() }
    }

    /// Entry `at` is the view of `words` ([`super::View::words`]) at
    /// `generation`. Under the table's lock; entries come in order.
    pub(super) fn set(&self, at: u32, words: &[u32; super::VIEW_WORDS], generation: u32) {
        while self.entries.len() <= at {
            if self.entries.push(Entry([const { AtomicU32::new(0) }; 1 + super::VIEW_WORDS])).is_none() {
                return;
            }
        }
        let Some(Entry(entry)) = self.entries.get(at) else { return };
        entry[0].store(0, SeqCst);
        for (to, word) in entry[1..].iter().zip(words) {
            to.store(*word, SeqCst);
        }
        entry[0].store(generation, SeqCst);
    }

    /// Entry `at` holds no view any more (its resource was released): it
    /// is at no generation until it is [`Entries::set`] again. Under the
    /// table's lock.
    pub(super) fn free(&self, at: u32) {
        if let Some(Entry(entry)) = self.entries.get(at) {
            entry[0].store(0, SeqCst);
        }
    }

    /// Whether there is room for entry `at`.
    pub(super) fn holds(&self, at: u32) -> bool {
        u64::from(at) < Chunked::<Entry, 10, 4096>::most()
    }

    /// The words of entry `at`'s view if the entry is at `generation`; of
    /// them the first, which says what the view is, and as many more as
    /// `more` says a view that begins with it has (the rest are 0). No
    /// entry is at generation 0: one that is free or being written says 0.
    pub(super) fn read(&self, at: u32, generation: u32, more: impl Fn(u32) -> usize) -> Option<[u32; super::VIEW_WORDS]> {
        let Entry(entry) = self.entries.get(at)?;
        if generation == 0 || entry[0].load(SeqCst) != generation {
            return None;
        }
        let mut words = [0u32; super::VIEW_WORDS];
        words[0] = entry[1].load(SeqCst);
        let more = more(words[0]).min(super::VIEW_WORDS - 1);
        for (word, from) in words[1..].iter_mut().zip(&entry[2..]).take(more) {
            *word = from.load(SeqCst);
        }
        (entry[0].load(SeqCst) == generation).then_some(words)
    }

    /// Bytes held.
    #[cfg(all(windows, feature = "diagnostics"))]
    pub(super) fn bytes(&self) -> u64 {
        self.entries.bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A shape of words no other test makes, by `n`.
    fn shape(n: u32, unordered: bool) -> Shape {
        let mut words: [u32; WORDS] = std::array::from_fn(|k| 0x5a00_0000 + k as u32 * 0x101);
        words[0] = u32::from(unordered);
        // A size and a count that go with `n`, a kind that goes with its
        // low bits.
        (words[5], words[19], words[21], words[17]) = (n * 4, n, n / 3, n % 7);
        words[9] = n % 5;
        Shape(words)
    }

    #[test]
    fn a_shape_is_its_view_without_the_address() {
        let resource: [u32; 14] = std::array::from_fn(|k| 100 + k as u32);
        let desc: [u32; 16] = std::array::from_fn(|k| 200 + k as u32);
        for unordered in [false, true] {
            let (shape, address) = Shape::of(unordered, &resource, &desc);
            assert_eq!(address, 210 | 211 << 32);
            assert_eq!(shape.at(address), (unordered, resource, desc));
            let mut moved = desc;
            (moved[10], moved[11]) = (0x1234_5678, 9);
            assert_eq!(shape.at(0x9_1234_5678), (unordered, resource, moved));
            // In two parts and whole again.
            let (kind, numbers) = shape.split();
            assert_ne!(kind, shape);
            assert_eq!(Shape::joined(kind, numbers), shape);
        }
    }

    #[test]
    fn shapes_keep_their_numbers() {
        let most = Chunked::<[u32; 4], 12, 1024>::most() as u32;
        let shapes: Vec<Shape> = (0..20_000).map(|n| shape(n, n % 11 == 0)).collect();
        let numbers: Vec<u32> = shapes.iter().map(|s| number(s, most).expect("room").0).collect();
        for (shape, &n) in shapes.iter().zip(&numbers) {
            assert_eq!(at(n), Some(*shape));
            assert_eq!(find(shape), Some(n));
            assert_eq!(number(shape, most), Some((n, false)), "the same number again");
        }
        let mut distinct = numbers.clone();
        distinct.sort_unstable();
        distinct.dedup();
        assert_eq!(distinct.len(), shapes.len(), "a number each");
        // A shape never seen has none, and gets none where the table is
        // said to be full.
        let other = shape(0x00ff_ffff, false);
        assert_eq!(find(&other), None);
        assert_eq!(number(&other, 0), None);
        assert_eq!(find(&other), None);
    }

    /// Threads that add the same shapes at once agree on their numbers, and
    /// read each other's while more are added.
    #[test]
    fn shapes_are_added_by_many_threads_at_once() {
        let most = Chunked::<[u32; 4], 12, 1024>::most() as u32;
        const EACH: u32 = 30_000;
        let numbers: Vec<Vec<u32>> = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..8u32)
                .map(|t| {
                    scope.spawn(move || {
                        (0..EACH)
                            .map(|n| {
                                // Every thread the same shapes, each from its own start.
                                let n = 0x10_0000 + (n + t * 3_001) % EACH;
                                let made = shape(n, n % 3 == 0);
                                let (number, _) = number(&made, most).expect("room");
                                assert_eq!(at(number), Some(made));
                                (n, number)
                            })
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            threads
                .into_iter()
                .map(|t| {
                    let mut by_shape = t.join().unwrap();
                    by_shape.sort_unstable();
                    by_shape.into_iter().map(|(_, number)| number).collect()
                })
                .collect()
        });
        for other in &numbers[1..] {
            assert_eq!(other, &numbers[0]);
        }
    }

    /// A view's words, all of them `word`.
    fn all(word: u32) -> [u32; super::super::VIEW_WORDS] {
        [word; super::super::VIEW_WORDS]
    }

    #[test]
    fn entries_are_read_at_their_generation_alone() {
        let entries = Entries::new();
        assert_eq!(size_of::<Entry>(), 128);
        let whole = |_| super::super::VIEW_WORDS;
        assert_eq!(entries.read(0, 1, whole), None);
        entries.set(0, &all(7), 1);
        entries.set(1, &all(8), 1);
        assert_eq!(entries.read(0, 1, whole), Some(all(7)));
        assert_eq!(entries.read(1, 1, whole), Some(all(8)));
        assert_eq!(entries.read(0, 2, whole), None);
        assert_eq!(entries.read(2, 1, whole), None);
        // Only as many words as the first says: the rest are 0.
        let mut short = [0; super::super::VIEW_WORDS];
        short[..4].fill(7);
        assert_eq!(entries.read(0, 1, |first| (first - 4) as usize), Some(short));
        // Released: stale, and at no generation until it is taken again by
        // another view, which is read at the new generation alone.
        entries.free(0);
        assert_eq!(entries.read(0, 1, whole), None);
        assert_eq!(entries.read(0, 2, whole), None, "not before it is taken again");
        assert_eq!(entries.read(0, 0, whole), None);
        entries.set(0, &all(1), 2);
        assert_eq!(entries.read(0, 1, whole), None);
        assert_eq!(entries.read(0, 2, whole), Some(all(1)));
    }

    /// A reader never sees one generation's words under another's number:
    /// each view here is its generation, word for word, while a writer
    /// takes the entry again and again.
    #[test]
    fn entries_are_read_whole_while_they_change() {
        let entries = Entries::new();
        entries.set(0, &all(1), 1);
        // The generation the writer last set, and how often a reader read
        // the entry at the generation it asked for.
        let (now, read) = (AtomicU32::new(1), AtomicU64::new(0));
        let done = std::sync::atomic::AtomicBool::new(false);
        let check = |generation: u32| {
            if let Some(words) = entries.read(0, generation, |_| super::super::VIEW_WORDS) {
                assert!(words.iter().all(|w| *w == generation), "generation {generation}: {words:?}");
                read.fetch_add(1, SeqCst);
            }
        };
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    while !done.load(SeqCst) {
                        let last = now.load(SeqCst);
                        // The one being written, the one before, the next.
                        for generation in last.saturating_sub(1).max(1)..=last + 1 {
                            check(generation);
                        }
                    }
                });
            }
            // Until the readers have met the writer often enough (or far
            // longer than that takes).
            let mut generation = 1u32;
            while generation < 20_000_000 && (generation < 200_000 || read.load(SeqCst) < 100_000) {
                generation += 1;
                entries.free(0);
                entries.set(0, &all(generation), generation);
                now.store(generation, SeqCst);
            }
            done.store(true, SeqCst);
        });
        let last = now.load(SeqCst);
        check(last);
        assert_eq!(entries.read(0, last - 1, |_| super::super::VIEW_WORDS), None);
        assert!(read.load(SeqCst) > 0);
    }
}
