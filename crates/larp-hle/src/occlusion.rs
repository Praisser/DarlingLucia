//! Three functions of the title's occluder rasteriser, written again for
//! this processor (`LARP_OCCLUSION`: on unless `0` or `off`).
//!
//! Before it draws, the title decides on its update threads what cannot be
//! seen: it projects a few hundred simple meshes (walls, buildings), sorts
//! their triangles into the twelve tiles of a small depth picture (128 by
//! 72, four samples a pixel), draws each tile's triangles into it, and
//! tests the scene's boxes against the result. Four functions do the
//! sorting and the drawing:
//!
//! - one takes a mesh, projects its vertices and sorts its triangles;
//! - one sets up a single triangle and sorts it (the first calls it once
//!   for every triangle, saving and restoring ten vector registers each
//!   time, and the path for meshes that cross the near plane calls it too);
//! - one draws a tile's large triangles, sixteen blocks of eight by six
//!   pixels, with a frame of 1.8 KiB on the stack for what it works out
//!   ahead for every block, hit or not;
//! - one draws a tile's small triangles (four pixels or less either way).
//!
//! This module has the first three in Rust, for AVX2 and FMA, and puts them
//! in place of the title's. What is different is only how the work is laid
//! out: the mesh function projects four vertices to a reciprocal and has
//! the triangle's set-up inside its loop, and the large-triangle function
//! works out a block's rows only for the blocks a triangle touches and
//! keeps them in registers. The arithmetic is the title's, operation for
//! operation and operand for operand wherever a result depends on it (the
//! approximate reciprocal and its two refinements, each fused multiply-add,
//! which operand a NaN is taken from), because the answer must be the same
//! bit for bit: a depth that differs in its last place is a wall that
//! hides, or does not hide, something else.
//!
//! That it is the same is what the last test of this file is for. Given the title's executable
//! (`LARP_TITLE_EXE`; nothing of it is kept), it runs the title's functions and these on the same
//! inputs and compares every byte they leave, then times both. A fourth function, for small
//! triangles, is not here: it was no faster. A mesh that crosses the near plane is not compared:
//! it goes to the title's own path, and the call to it here passes what the title's call passes.
//!
//! The places are those of the one build known. Each of the three, and the
//! near-plane path the mesh function still calls in the title, is compared
//! with a checksum of its whole code before anything is replaced; one that
//! differs and all three stay the title's. A processor without AVX2 and FMA
//! keeps the title's too. From another GPL-3.0 build of this runtime.

use std::arch::x86_64::*;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

const BUILD_1_0_2_1: &str = "b99f876b74d4a77f";

/// The mesh function, the single triangle's, the one that draws large
/// triangles, and the mesh function's path for a mesh that crosses the near
/// plane.
const BIN_MESH: usize = 0x04DE_9760;
const BIN_TRIANGLE: usize = 0x04DE_98B0;
const DRAW_LARGE: usize = 0x0528_3BF0;
const BIN_CLIPPED_MESH: usize = 0x04DE_A190;

/// A function this relies on: where, how many bytes, their FNV-1a checksum,
/// and the whole instructions at its start that a jump takes the place of
/// (none for the one that is only called). `load` is where in it the title
/// loads its thread's storage array ([`LOAD`] bytes), if it does: the
/// loader has made that a call by the time this looks (an executable
/// mapped as a library has another index), so the sum leaves those bytes
/// out. The first runs in the game found it: with the sum over them the
/// drawing of large triangles was refused, and with it the other two.
struct Code {
    what: &'static str,
    at: usize,
    len: usize,
    sum: u64,
    entry: &'static [u8],
    load: Option<usize>,
}

/// `mov r64, gs:[0x58]`, the load the loader rewrites.
const LOAD: usize = 9;

const CODE: [Code; 4] = [
    Code {
        what: "the mesh's projection and sorting",
        at: BIN_MESH,
        len: 332,
        sum: 0x4EFE_6036_8833_8187,
        entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54],
        load: None,
    },
    Code {
        what: "a triangle's set-up and sorting",
        at: BIN_TRIANGLE,
        len: 1611,
        sum: 0xEEFC_64C8_0660_ACBD,
        entry: &[0x56, 0x57, 0x48, 0x81, 0xEC, 0x38, 0x01, 0x00, 0x00],
        load: None,
    },
    Code {
        what: "the drawing of large triangles",
        at: DRAW_LARGE,
        len: 4414,
        sum: 0xE127_2455_9B30_4265,
        entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54],
        load: Some(0x7A),
    },
    Code { what: "the near-plane path of a mesh", at: BIN_CLIPPED_MESH, len: 64, sum: 0xB88B_5B68_93CA_A152, entry: &[], load: None },
];

/// The title's record of the occluders of one view. Twelve counts of large
/// triangles by tile (rising from 0), twelve of small ones (falling from
/// 0x6FF: a tile's list holds both, from either end), the projection, the
/// depth past which a tiny triangle is not worth drawing, three switches,
/// how many triangles it holds, each tile's list of triangle numbers, and
/// the triangles, 64 bytes each.
const LARGE_COUNTS: usize = 0x00;
const SMALL_COUNTS: usize = 0x30;
const MATRIX: usize = 0x60;
const DEPTH_SCALE: usize = 0xCC;
const TINY_DEPTH: usize = 0xF0;
const SWITCHES: usize = 0xF4;
const TRIANGLES: usize = 0xF8;
const LISTS: usize = 0xFC;
const LIST_BYTES: usize = 0xE00;
const RECORDS: usize = 0xA900;
const MOST_TRIANGLES: i32 = 0x700;
const TILES: usize = 12;
/// The switches: drop a tiny triangle that is far, one whose corners round
/// to one pixel, one that covers no sample.
const DROP_FAR: u32 = 1;
const DROP_ONE_PIXEL: u32 = 2;
const DROP_UNSAMPLED: u32 = 4;

/// The title's image, for the one function still called in it.
static BASE: AtomicUsize = AtomicUsize::new(0);

/// A projected vertex: x and y in pixels, depth, and 1 (w over itself).
#[repr(C, align(16))]
#[derive(Clone, Copy)]
struct Vertex([f32; 4]);

macro_rules! lanes {
    ($($name:ident = $mask:literal),*) => {$(
        #[target_feature(enable = "avx2,fma")]
        #[inline]
        fn $name(v: __m128) -> __m128 {
            _mm_shuffle_ps::<$mask>(v, v)
        }
    )*};
}
// A vector's lane 0, 1, 2 or 3 in all four.
lanes!(lane0 = 0x00, lane1 = 0x55, lane2 = 0xAA, lane3 = 0xFF);

macro_rules! wide_lanes {
    ($($name:ident = $mask:literal),*) => {$(
        #[target_feature(enable = "avx2,fma")]
        #[inline]
        fn $name(v: __m256) -> __m256 {
            _mm256_shuffle_ps::<$mask>(v, v)
        }
    )*};
}
// The same in each half of eight.
wide_lanes!(wide0 = 0x00, wide1 = 0x55, wide2 = 0xAA, wide3 = 0xFF);

/// Four lanes in both halves of eight.
#[target_feature(enable = "avx2,fma")]
#[inline]
fn twice(v: __m128) -> __m256 {
    _mm256_set_m128(v, v)
}

/// The title's reciprocal: the approximate one, refined twice. Each step is
/// the title's instruction, so the last bit is the title's.
#[target_feature(enable = "avx2,fma")]
#[inline]
fn reciprocal(x: __m128) -> __m128 {
    let one = _mm_set1_ps(1.0);
    let first = _mm_rcp_ps(x);
    let error = _mm_fmsub_ps(first, x, one);
    let second = _mm_fnmadd_ps(error, first, first);
    let error = _mm_fmsub_ps(x, second, one);
    _mm_fnmadd_ps(error, second, second)
}

/// A vertex by the projection's four rows, before the division.
///
/// # Safety
/// `vertex` is three floats or more.
#[target_feature(enable = "avx2,fma")]
#[inline]
unsafe fn projected(rows: &[__m128; 4], vertex: *const f32) -> __m128 {
    // SAFETY: three floats, by contract.
    let (x, y, z) = unsafe { (_mm_broadcast_ss(&*vertex), _mm_broadcast_ss(&*vertex.add(1)), _mm_broadcast_ss(&*vertex.add(2))) };
    _mm_fmadd_ps(z, rows[2], _mm_fmadd_ps(y, rows[1], _mm_fmadd_ps(x, rows[0], rows[3])))
}

/// Projects `count` vertices: x, y and w over w, and depth by the scale.
/// Four at a time share one reciprocal, whose lanes do not know of each
/// other, so each is what the title's one-by-one loop gives.
///
/// # Safety
/// `matrix` is the record's projection; `from` and `to` are `count` long.
#[target_feature(enable = "avx2,fma")]
unsafe fn project(matrix: *const u8, from: *const [f32; 4], to: *mut Vertex, count: usize) {
    // SAFETY: the projection's four rows and its depth scale, by contract.
    let (rows, scale) = unsafe {
        (
            [
                _mm_loadu_ps(matrix.cast()),
                _mm_loadu_ps(matrix.add(0x10).cast()),
                _mm_loadu_ps(matrix.add(0x20).cast()),
                _mm_loadu_ps(matrix.add(0x30).cast()),
            ],
            _mm_broadcast_ss(&*(matrix.add(DEPTH_SCALE - MATRIX) as *const f32)),
        )
    };
    let finished = |over_w: __m128, p: __m128| _mm_blend_ps::<0x04>(_mm_mul_ps(over_w, p), _mm_mul_ps(p, scale));
    let mut i = 0;
    while i + 4 <= count {
        // SAFETY: four vertices within `count`, read and written.
        unsafe {
            let p: [__m128; 4] = std::array::from_fn(|k| projected(&rows, from.add(i + k).cast()));
            let low = _mm_unpackhi_ps(p[0], p[1]);
            let high = _mm_unpackhi_ps(p[2], p[3]);
            let over_w = reciprocal(_mm_movehl_ps(high, low));
            _mm_store_ps(to.add(i).cast(), finished(lane0(over_w), p[0]));
            _mm_store_ps(to.add(i + 1).cast(), finished(lane1(over_w), p[1]));
            _mm_store_ps(to.add(i + 2).cast(), finished(lane2(over_w), p[2]));
            _mm_store_ps(to.add(i + 3).cast(), finished(lane3(over_w), p[3]));
        }
        i += 4;
    }
    while i < count {
        // SAFETY: one vertex within `count`.
        unsafe {
            let p = projected(&rows, from.add(i).cast());
            _mm_store_ps(to.add(i).cast(), finished(reciprocal(lane3(p)), p));
        }
        i += 1;
    }
}

/// Whether three edges are all passed at one sample of eight or more.
#[target_feature(enable = "avx2,fma")]
#[inline]
fn any_inside(e0: __m256, e1: __m256, e2: __m256, at0: __m256, at1: __m256, at2: __m256) -> bool {
    let m0 = _mm256_cmp_ps::<_CMP_LT_OS>(e0, at0);
    let m1 = _mm256_cmp_ps::<_CMP_LT_OS>(e1, at1);
    let m2 = _mm256_cmp_ps::<_CMP_LT_OS>(e2, at2);
    _mm256_testz_ps(_mm256_and_ps(m1, m2), m0) == 0
}

/// Whether a tiny triangle covers any sample of the four by four pixels at
/// its box's corner (the title's test, which takes a triangle past two
/// pixels by its measure to cover one).
#[target_feature(enable = "avx2,fma")]
#[inline]
fn covers_a_sample(c: __m128, a: __m128, b: __m128, bounds: __m128) -> bool {
    let reach = _mm_sub_ps(_mm_shuffle_ps::<0xFE>(bounds, bounds), bounds);
    if (!_mm_movemask_ps(_mm_cmp_ps::<_CMP_LE_OS>(reach, _mm_set1_ps(2.0))) & 3) != 0 {
        return true;
    }
    let down = _mm_set_ps(0.5, 0.5, 0.0, 0.0);
    let along = _mm_set_ps(0.5, 0.0, 0.5, 0.0);
    let sign = _mm_set1_ps(-0.0);
    let sign8 = _mm256_set1_ps(-0.0);

    // An edge's value at a pixel's four samples, less its value at the pixel.
    let mut s0 = twice(_mm_fnmadd_ps(along, lane0(b), _mm_mul_ps(lane0(a), down)));
    let mut s1 = twice(_mm_fnmadd_ps(along, lane1(b), _mm_mul_ps(lane1(a), down)));
    let mut s2 = twice(_mm_fnmadd_ps(along, lane2(b), _mm_mul_ps(lane2(a), down)));

    // The edges at the corner pixel and the one beside it.
    let corner = _mm_fnmadd_ps(b, lane0(bounds), _mm_fmadd_ps(lane2(bounds), a, c));
    let pixels = _mm256_fmadd_ps(twice(_mm_xor_ps(b, sign)), _mm256_set_ps(1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0), twice(corner));
    let (at0, at1, at2) = (wide0(pixels), wide1(pixels), wide2(pixels));

    if any_inside(_mm256_xor_ps(s0, sign8), _mm256_xor_ps(s1, sign8), _mm256_xor_ps(s2, sign8), at0, at1, at2) {
        return true;
    }
    let up = _mm_xor_ps(a, sign);
    let (d0, d1, d2) = (_mm256_broadcastss_ps(up), _mm256_broadcastss_ps(lane1(up)), _mm256_broadcastss_ps(lane2(up)));
    s0 = _mm256_sub_ps(d0, s0);
    s1 = _mm256_sub_ps(d1, s1);
    s2 = _mm256_sub_ps(d2, s2);
    if any_inside(s0, s1, s2, at0, at1, at2) {
        return true;
    }
    for _ in 0..2 {
        s0 = _mm256_add_ps(s0, d0);
        s1 = _mm256_add_ps(s1, d1);
        s2 = _mm256_add_ps(s2, d2);
        if any_inside(s0, s1, s2, at0, at1, at2) {
            return true;
        }
    }
    false
}

/// Which of a row's four tiles a triangle may touch: by its three edges at
/// the tiles' nearest corners, its box across (`columns`) and down
/// (`min_y`, `max_y` against the row's `top` and `bottom`), as the count's
/// step where it does.
#[target_feature(enable = "avx2,fma")]
#[inline]
#[allow(clippy::too_many_arguments)]
fn row_of_tiles(edges: __m128, at: [__m128; 3], columns: __m128, min_y: __m128, max_y: __m128, top: f32, bottom: f32, step: __m128) -> __m128 {
    let within = _mm_and_ps(_mm_cmp_ps::<_CMP_LT_OS>(min_y, _mm_set_ss(bottom)), _mm_cmp_ps::<_CMP_LT_OS>(_mm_set_ss(top), max_y));
    _mm_and_ps(
        _mm_and_ps(
            _mm_and_ps(_mm_cmp_ps::<_CMP_LT_OS>(lane0(edges), at[0]), _mm_cmp_ps::<_CMP_LT_OS>(lane1(edges), at[1])),
            _mm_and_ps(_mm_cmp_ps::<_CMP_LT_OS>(lane2(edges), at[2]), columns),
        ),
        _mm_and_ps(lane0(within), step),
    )
}

/// Sets up one triangle and sorts it into the tiles it may touch: its
/// record goes to `records + local * 64` and its number, `local + first`,
/// into every tile's list, of which the tiles it touches then count one
/// more. Returns 1 if it was kept.
///
/// # Safety
/// `scene` is the title's record; `records` has room at `local`.
#[target_feature(enable = "avx2,fma")]
#[inline]
unsafe fn bin_triangle(scene: *mut u8, v0: __m128, v1: __m128, v2: __m128, records: *mut u8, local: i32, first: i32) -> u64 {
    let zero = _mm_setzero_ps();
    let sign = _mm_set1_ps(-0.0);
    let x0x2 = _mm_unpacklo_ps(v0, v2);
    let x1 = _mm_unpacklo_ps(v1, zero);
    let xs = _mm_unpacklo_ps(x0x2, x1);
    let ys = _mm_unpackhi_ps(x0x2, x1);
    // Each corner less the next: the edges.
    let dx = _mm_sub_ps(xs, _mm_shuffle_ps::<0xC9>(xs, xs));
    let dy = _mm_sub_ps(ys, _mm_shuffle_ps::<0xC9>(ys, ys));
    let (dx0, dx2, dy0, dy2) = (lane0(dx), lane2(dx), lane0(dy), lane2(dy));
    let area = _mm_fmsub_ps(dx0, dy2, _mm_mul_ps(dy0, dx2));
    let faces = _mm_cmp_ps::<_CMP_NLE_US>(area, zero);
    if _mm_testz_ps(faces, faces) != 0 {
        return 0;
    }

    // SAFETY: the record's switches.
    let switches = unsafe { (scene.add(SWITCHES) as *const u32).read() };
    let low = _mm_round_ps::<0x01>(_mm_min_ps(_mm_min_ps(v0, v1), v2));
    let high = _mm_max_ps(_mm_max_ps(v0, v1), v2);
    let reach = _mm_sub_ps(high, low);
    let size = _mm_cvtss_f32(_mm_max_ss(reach, _mm_movehdup_ps(reach)));
    // Not for a NaN, either of them.
    let small = 4.0 >= size;
    let tiny = 2.0 >= size;
    if tiny {
        if switches & DROP_FAR != 0 {
            // SAFETY: the record's depth for tiny triangles.
            let far = unsafe { (scene.add(TINY_DEPTH) as *const f32).read() };
            let depth = |v: __m128| _mm_cvtss_f32(_mm_movehl_ps(v, v));
            if depth(v0) > far && depth(v1) > far && depth(v2) > far {
                return 0;
            }
        }
        if switches & DROP_ONE_PIXEL != 0 {
            let half = _mm_set1_ps(0.5);
            let p0 = _mm_round_ps::<0x03>(_mm_add_ps(half, v0));
            let p1 = _mm_round_ps::<0x03>(_mm_add_ps(v1, half));
            if (!_mm_movemask_ps(_mm_cmp_ps::<_CMP_EQ_OQ>(p0, p1)) & 3) == 0 {
                let p2 = _mm_round_ps::<0x03>(_mm_add_ps(half, v2));
                if (!_mm_movemask_ps(_mm_cmp_ps::<_CMP_EQ_OQ>(p2, p1)) & 3) == 0 {
                    return 0;
                }
            }
        }
    }

    // One over each corner's depth, and how that changes across and down.
    let over_z = reciprocal(_mm_unpacklo_ps(_mm_unpackhi_ps(v0, v2), _mm_unpackhi_ps(v1, zero)));
    let dz = _mm_sub_ps(over_z, _mm_shuffle_ps::<0xC9>(over_z, over_z));
    let (dz0, dz2) = (lane0(dz), lane2(dz));
    let across = _mm_fmsub_ps(dy0, dz2, _mm_mul_ps(dy2, dz0));
    let down = _mm_fmsub_ps(dx2, dz0, _mm_mul_ps(dz2, dx0));
    let over_area = reciprocal(area);
    let z_across = _mm_mul_ps(over_area, across);
    let z_down = _mm_mul_ps(over_area, down);
    let z_origin = _mm_fmadd_ps(z_down, lane1(v0), _mm_fmadd_ps(z_across, lane0(v0), lane0(over_z)));

    // The record: three edges and the depth, as `c + a * y - b * x`, and the box.
    let c = _mm_insert_ps::<0x30>(_mm_fnmadd_ps(ys, dx, _mm_mul_ps(dy, xs)), z_origin);
    let a = _mm_blend_ps::<0x08>(dx, _mm_xor_ps(sign, lane0(z_down)));
    let b = _mm_insert_ps::<0x30>(dy, z_across);
    let bounds = _mm_unpacklo_ps(low, high);

    if tiny && switches & DROP_UNSAMPLED != 0 && !covers_a_sample(c, a, b, bounds) {
        return 0;
    }

    // The tiles: four across of 32, three down of 24.
    let positive = _mm_cmp_ps::<_CMP_LT_OS>(_mm_xor_ps(area, sign), area);
    let step = _mm_and_ps(positive, _mm_castsi128_ps(_mm_set1_epi32(if small { -1 } else { 1 })));
    let c32 = _mm_set1_ps(32.0);
    let c24 = _mm_set1_ps(24.0);
    let nearest_x = _mm_and_ps(_mm_cmp_ps::<_CMP_LT_OS>(b, zero), c32);
    let nearest_y = _mm_and_ps(_mm_cmp_ps::<_CMP_NLT_US>(a, zero), c24);
    let a_row = _mm_mul_ps(a, c24);
    let row0 = _mm_fmsub_ps(b, nearest_x, _mm_mul_ps(a, nearest_y));
    let row1 = _mm_sub_ps(row0, a_row);
    let row2 = _mm_sub_ps(row1, a_row);
    let left = _mm_set_ps(96.0, 64.0, 32.0, 0.0);
    let right = _mm_set_ps(128.0, 96.0, 64.0, 32.0);
    let at = [
        _mm_fnmadd_ps(left, lane0(b), lane0(c)),
        _mm_fnmadd_ps(left, lane1(b), lane1(c)),
        _mm_fnmadd_ps(left, lane2(b), lane2(c)),
    ];
    let columns = _mm_and_ps(_mm_cmp_ps::<_CMP_LT_OS>(left, lane0(high)), _mm_cmp_ps::<_CMP_LT_OS>(lane0(low), right));
    let (min_y, max_y) = (_mm_movehdup_ps(low), _mm_movehdup_ps(high));
    let hit = [
        row_of_tiles(row0, at, columns, min_y, max_y, 0.0, 24.0, step),
        row_of_tiles(row1, at, columns, min_y, max_y, 24.0, 48.0, step),
        row_of_tiles(row2, at, columns, min_y, max_y, 48.0, 72.0, step),
    ];
    let any = _mm_castps_si128(_mm_or_ps(hit[2], _mm_or_ps(hit[1], hit[0])));
    if _mm_testz_si128(any, any) != 0 {
        return 0;
    }

    // SAFETY: the record at `local`, by contract; the counts and lists of
    // the title's record, a count being a place in its tile's list.
    unsafe {
        let record = records.offset((local as isize) << 6);
        _mm_storeu_ps(record.cast(), c);
        _mm_storeu_ps(record.add(0x10).cast(), a);
        _mm_storeu_ps(record.add(0x20).cast(), b);
        _mm_storeu_ps(record.add(0x30).cast(), bounds);

        // The number goes to the end of every list; only the lists of the
        // tiles hit then grow over it.
        let number = local.wrapping_add(first) as u16;
        let counts = scene.add(if small { SMALL_COUNTS } else { LARGE_COUNTS }) as *mut i32;
        for tile in 0..TILES {
            let list = scene.add(LISTS + tile * LIST_BYTES) as *mut u16;
            list.offset(counts.add(tile).read() as isize).write(number);
        }
        for (row, hit) in hit.into_iter().enumerate() {
            let of_row = counts.add(row * 4) as *mut __m128i;
            _mm_storeu_si128(of_row, _mm_add_epi32(_mm_castps_si128(hit), _mm_loadu_si128(of_row)));
        }
    }
    1
}

/// In place of the title's function for one triangle.
///
/// # Safety
/// The title's call: its record, three projected vertices, the records'
/// start and the triangle's place there.
#[target_feature(enable = "avx2,fma")]
unsafe extern "system" fn bin_triangle_entry(
    scene: *mut u8,
    v0: *const [f32; 4],
    v1: *const [f32; 4],
    v2: *const [f32; 4],
    records: *mut u8,
    local: i32,
    first: i32,
) -> u64 {
    // SAFETY: the title's vertices and record, as it passes them to its own.
    unsafe { bin_triangle(scene, _mm_loadu_ps(v0.cast()), _mm_loadu_ps(v1.cast()), _mm_loadu_ps(v2.cast()), records, local, first) }
}

type ClippedMesh = unsafe extern "system" fn(*mut u8, *const [f32; 4], *const u8, i32, i32, *mut u8, i32) -> i32;

/// In place of the title's function for a mesh: its vertices projected, and
/// its triangles (three one-byte indices each) set up and sorted, until the
/// record is full. A mesh that crosses the near plane goes to the title's
/// path for those, as before.
///
/// # Safety
/// The title's call: its record, `vertices` vertices and `indices` indices.
#[target_feature(enable = "avx2,fma")]
unsafe extern "system" fn bin_mesh_entry(scene: *mut u8, from: *const [f32; 4], index: *const u8, indices: i32, vertices: i32, crosses_near: u8) {
    // SAFETY: the title's record and mesh, as it passes them to its own.
    unsafe {
        let held = scene.add(TRIANGLES) as *mut i32;
        let first = held.read();
        if first > MOST_TRIANGLES - 3 {
            return;
        }
        let records = scene.add(RECORDS).offset((first as isize) << 6);
        if crosses_near != 0 {
            let clipped: ClippedMesh = std::mem::transmute(BASE.load(Relaxed) + BIN_CLIPPED_MESH);
            let added = clipped(scene, from, index, indices, vertices, records, first);
            held.write(held.read().wrapping_add(added));
            return;
        }
        // An index is a byte: 256 is every vertex a triangle can name, and
        // what the title has room for. An index past the mesh's vertices,
        // which the title would answer with whatever its stack held, names
        // the last one here.
        let mut projected = [const { std::mem::MaybeUninit::<Vertex>::uninit() }; 256];
        let known = vertices.clamp(0, 256) as usize;
        project(scene.add(MATRIX), from, projected.as_mut_ptr().cast(), known);
        if indices <= 0 {
            return;
        }
        if known == 0 {
            projected[0].write(Vertex([0.0; 4]));
        }
        let last = known.max(1) - 1;
        let corner = |at: usize| _mm_load_ps(projected.as_ptr().add((index.add(at).read() as usize).min(last)).cast());
        let end = indices as u32 as usize;
        let mut at = 3;
        let mut kept = 0i32;
        loop {
            kept = kept.wrapping_add(bin_triangle(scene, corner(at - 3), corner(at - 2), corner(at - 1), records, kept, first) as i32);
            if at >= end {
                break;
            }
            at += 3;
            if kept.wrapping_add(first) >= MOST_TRIANGLES {
                break;
            }
        }
        held.write(held.read().wrapping_add(kept));
    }
}

/// In place of the title's function that draws a tile's large triangles:
/// each into those of the tile's sixteen blocks (eight by six pixels) that
/// its box and its edges reach.
///
/// # Safety
/// The title's call: `count` triangle numbers, the records they name, the
/// tile's depth (24 rows of 128 samples) and the tile's corner.
#[target_feature(enable = "avx2,fma")]
unsafe extern "system" fn draw_large_entry(numbers: *const u16, count: i32, records: *const u8, depth: *mut f32, corner: *const [f32; 4]) {
    if count <= 0 {
        return;
    }
    // SAFETY: the tile's corner, by contract.
    let corner = unsafe { _mm_loadu_ps(corner.cast()) };
    let (left, top) = (lane0(corner), lane1(corner));
    let sample_x = _mm_add_ps(left, _mm_set_ps(0.5, 0.0, 0.5, 0.0));
    let sample_y = _mm_sub_ps(_mm_set_ps(-0.5, -0.5, -0.0, -0.0), top);
    let block_left = _mm_add_ps(left, _mm_set_ps(24.0, 16.0, 8.0, 0.0));
    let block_right = _mm_add_ps(left, _mm_set_ps(32.0, 24.0, 16.0, 8.0));
    let block_top = _mm_add_ps(top, _mm_set_ps(18.0, 12.0, 6.0, 0.0));
    let block_bottom = _mm_add_ps(top, _mm_set_ps(24.0, 18.0, 12.0, 6.0));
    let sign = _mm_set1_ps(-0.0);
    let eight = _mm_set1_ps(8.0);
    let six = _mm_set1_ps(6.0);
    let across = _mm256_set_ps(24.0, 16.0, 8.0, 0.0, 24.0, 16.0, 8.0, 0.0);
    let rows01 = _mm256_set_ps(-1.0, -1.0, -1.0, -1.0, -0.0, -0.0, -0.0, -0.0);
    let rows23 = _mm256_set_ps(-3.0, -3.0, -3.0, -3.0, -2.0, -2.0, -2.0, -2.0);
    let pixels = [
        _mm256_set_ps(1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0),
        _mm256_set_ps(3.0, 3.0, 3.0, 3.0, 2.0, 2.0, 2.0, 2.0),
        _mm256_set_ps(5.0, 5.0, 5.0, 5.0, 4.0, 4.0, 4.0, 4.0),
        _mm256_set_ps(7.0, 7.0, 7.0, 7.0, 6.0, 6.0, 6.0, 6.0),
    ];
    // A row of four blocks' bit for each of the four it is.
    let row_of = |rows: i32, row: i32| if rows & (1 << row) != 0 { 0xFu16 << (4 * row) } else { 0 };

    for i in 0..count as usize {
        // SAFETY: a number of the list and the record it names.
        let (c, a, b, bounds) = unsafe {
            let record = records.add((numbers.add(i).read() as usize) << 6);
            (_mm_loadu_ps(record.cast()), _mm_loadu_ps(record.add(0x10).cast()), _mm_loadu_ps(record.add(0x20).cast()), _mm_loadu_ps(record.add(0x30).cast()))
        };
        // The blocks its box reaches.
        let columns = (_mm_movemask_ps(_mm_and_ps(_mm_cmp_ps::<_CMP_LT_OS>(lane0(bounds), block_right), _mm_cmp_ps::<_CMP_LT_OS>(block_left, lane1(bounds)))) & 0xF) as u16;
        let rows = _mm_movemask_ps(_mm_and_ps(_mm_cmp_ps::<_CMP_LT_OS>(lane2(bounds), block_bottom), _mm_cmp_ps::<_CMP_LT_OS>(block_top, lane3(bounds)))) & 0xF;
        let boxed = (columns | columns << 4 | columns << 8 | columns << 12) & (row_of(rows, 0) | row_of(rows, 1) | row_of(rows, 2) | row_of(rows, 3));
        if boxed == 0 {
            continue;
        }
        // The blocks its three edges reach, by each block's nearest corner.
        let back = _mm_xor_ps(sign, b);
        let up = _mm_xor_ps(sign, a);
        let nearest_x = _mm_and_ps(_mm_cmp_ps::<_CMP_LT_OS>(b, back), eight);
        let nearest_y = _mm_and_ps(_mm_cmp_ps::<_CMP_NLT_US>(a, up), six);
        let mut edges = _mm_mul_ps(b, left);
        edges = _mm_fnmadd_ps(a, top, edges);
        edges = _mm_fnmadd_ps(a, nearest_y, edges);
        edges = _mm_fmadd_ps(b, nearest_x, edges);
        let a_block = twice(_mm_mul_ps(six, a));
        let down01 = _mm256_fmadd_ps(a_block, rows01, twice(edges));
        let down23 = _mm256_fmadd_ps(a_block, rows23, twice(edges));
        let at0 = _mm256_fmadd_ps(across, _mm256_broadcastss_ps(back), _mm256_broadcastss_ps(c));
        let at1 = _mm256_fmadd_ps(across, _mm256_broadcastss_ps(lane1(back)), _mm256_broadcastss_ps(lane1(c)));
        let at2 = _mm256_fmadd_ps(across, _mm256_broadcastss_ps(lane2(back)), _mm256_broadcastss_ps(lane2(c)));
        let reached = |down: __m256| {
            _mm256_movemask_ps(_mm256_and_ps(
                _mm256_and_ps(_mm256_cmp_ps::<_CMP_LT_OS>(wide0(down), at0), _mm256_cmp_ps::<_CMP_LT_OS>(wide1(down), at1)),
                _mm256_cmp_ps::<_CMP_LT_OS>(wide2(down), at2),
            )) as u16
        };
        let mut blocks = (reached(down01) | reached(down23) << 8) & boxed;
        if blocks == 0 {
            continue;
        }

        // The edges and the depth at the first row's samples, and a row's step.
        let first_row = [
            _mm_fmadd_ps(sample_y, lane0(a), _mm_mul_ps(sample_x, lane0(b))),
            _mm_fmadd_ps(sample_y, lane1(a), _mm_mul_ps(sample_x, lane1(b))),
            _mm_fmadd_ps(sample_y, lane2(a), _mm_mul_ps(sample_x, lane2(b))),
            _mm_fmadd_ps(sample_y, lane3(a), _mm_mul_ps(sample_x, lane3(b))),
        ];
        let step = [lane0(up), lane1(up), lane2(up), lane3(up)];
        let back8 = twice(back);

        while blocks != 0 {
            let block = blocks.trailing_zeros() as usize;
            blocks &= blocks - 1;
            let (bx, by) = (block & 3, block >> 2);
            let start = twice(_mm_fnmadd_ps(_mm_set1_ps((bx * 8) as f32), b, _mm_fmadd_ps(a, _mm_set1_ps((by * 6) as f32), c)));
            // The block's eight pixels across, two to a vector.
            let at = pixels.map(|pixels| {
                let p = _mm256_fmadd_ps(back8, pixels, start);
                (wide0(p), wide1(p), wide2(p), wide3(p))
            });
            // SAFETY: a block of the tile: six rows of 128 samples, 32 of them its own.
            let rows = unsafe { depth.add(by * 768 + bx * 32) };
            let mut row = first_row;
            for line in 0..6 {
                let (e0, e1, e2, ez) = (twice(row[0]), twice(row[1]), twice(row[2]), twice(row[3]));
                for (pair, at) in at.iter().enumerate() {
                    let inside = _mm256_and_ps(
                        _mm256_and_ps(_mm256_cmp_ps::<_CMP_LT_OS>(e0, at.0), _mm256_cmp_ps::<_CMP_LT_OS>(e1, at.1)),
                        _mm256_cmp_ps::<_CMP_LT_OS>(e2, at.2),
                    );
                    // SAFETY: eight samples of the block's row.
                    unsafe {
                        let samples = rows.add(line * 128 + pair * 8);
                        _mm256_storeu_ps(samples, _mm256_max_ps(_mm256_loadu_ps(samples), _mm256_and_ps(inside, _mm256_sub_ps(at.3, ez))));
                    }
                }
                if line < 5 {
                    row = [_mm_add_ps(row[0], step[0]), _mm_add_ps(row[1], step[1]), _mm_add_ps(row[2], step[2]), _mm_add_ps(row[3], step[3])];
                }
            }
        }
    }
}

/// What `LARP_OCCLUSION` asks: on unless `0`, `off`, `false` or `no`.
fn asked(value: Option<&str>) -> bool {
    !matches!(value.map(|v| v.trim().to_ascii_lowercase()).as_deref(), Some("0" | "off" | "false" | "no"))
}

fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xCBF2_9CE4_8422_2325, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01B3))
}

/// The checksum of a function's bytes without its load of the thread's
/// storage array, which is the title's or the loader's call.
fn sum_of(code: &Code, bytes: &[u8]) -> u64 {
    match code.load {
        Some(load) => fnv1a(&[&bytes[..load], &bytes[load + LOAD..]].concat()),
        None => fnv1a(bytes),
    }
}

/// The first of [`CODE`] that is not the build's in the image at `base`.
///
/// # Safety
/// `base` is a mapped image of the title's size.
unsafe fn other_code(base: usize) -> Option<&'static str> {
    // SAFETY: inside the image, by contract.
    CODE.iter().find(|code| sum_of(code, unsafe { std::slice::from_raw_parts((base + code.at) as *const u8, code.len) }) != code.sum).map(|code| code.what)
}

/// Puts the three functions in place of the title's, for the build this
/// knows and a processor with AVX2 and FMA.
///
/// # Safety
/// `base` is the mapped title image and no title thread runs yet.
pub unsafe fn install(blake3_hex: &str, base: usize) {
    if !asked(std::env::var("LARP_OCCLUSION").ok().as_deref()) {
        tracing::info!("occlusion: the title's own rasteriser (LARP_OCCLUSION=0)");
        return;
    }
    if !blake3_hex.to_ascii_lowercase().starts_with(BUILD_1_0_2_1) {
        return;
    }
    if !(std::arch::is_x86_feature_detected!("avx2") && std::arch::is_x86_feature_detected!("fma")) {
        tracing::info!("occlusion: no AVX2 and FMA here; the title's own rasteriser");
        return;
    }
    // SAFETY: the caller's image.
    if let Some(what) = unsafe { other_code(base) } {
        tracing::warn!("occlusion: {what} is not the build's code; the title's own rasteriser");
        return;
    }
    BASE.store(base, Relaxed);
    let hooks = [bin_mesh_entry as *const () as usize, bin_triangle_entry as *const () as usize, draw_large_entry as *const () as usize];
    let mut replaced = 0;
    for (code, hook) in CODE.iter().zip(hooks) {
        // SAFETY: the function checked above, before the title runs; the
        // hook has its signature and does all it did (the test below).
        match unsafe { larp_loader::replace(base + code.at, code.entry, hook) } {
            Ok(()) => replaced += 1,
            Err(error) => tracing::warn!(%error, "occlusion: {} stays the title's", code.what),
        }
    }
    tracing::info!(replaced, "occlusion: the occluder rasteriser's functions replaced, for AVX2 and FMA (LARP_OCCLUSION=0: the title's own)");
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCENE_BYTES: usize = RECORDS + MOST_TRIANGLES as usize * 64 + 0x40;

    fn able() -> bool {
        std::arch::is_x86_feature_detected!("avx2") && std::arch::is_x86_feature_detected!("fma")
    }

    /// A small generator of the same numbers every run.
    struct Numbers(u64);

    impl Numbers {
        fn next(&mut self) -> u32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 16) as u32
        }

        fn below(&mut self, n: u32) -> u32 {
            self.next() % n
        }

        fn between(&mut self, low: f32, high: f32) -> f32 {
            low + self.next() as f32 / u32::MAX as f32 * (high - low)
        }
    }

    /// An empty record with these switches.
    fn scene(to: &mut [u8], switches: u32, tiny_depth: f32) {
        to.fill(0);
        for tile in 0..TILES {
            to[SMALL_COUNTS + tile * 4..][..4].copy_from_slice(&0x6FFi32.to_le_bytes());
        }
        to[TINY_DEPTH..][..4].copy_from_slice(&tiny_depth.to_le_bytes());
        to[SWITCHES..][..4].copy_from_slice(&switches.to_le_bytes());
    }

    fn count(scene: &[u8], counts: usize, tile: usize) -> i32 {
        i32::from_le_bytes(scene[counts + tile * 4..][..4].try_into().unwrap())
    }

    type BinTriangle = unsafe extern "system" fn(*mut u8, *const [f32; 4], *const [f32; 4], *const [f32; 4], *mut u8, i32, i32) -> u64;
    type BinMesh = unsafe extern "system" fn(*mut u8, *const [f32; 4], *const u8, i32, i32, u8);
    type DrawLarge = unsafe extern "system" fn(*const u16, i32, *const u8, *mut f32, *const [f32; 4]);

    #[test]
    fn the_sum_is_the_same_once_the_loader_has_rewritten_the_load() {
        let code = &CODE[2];
        let load = code.load.unwrap();
        let mut bytes: Vec<u8> = (0..code.len).map(|i| (i * 7 + 3) as u8).collect();
        let before = sum_of(code, &bytes);
        bytes[load..load + LOAD].copy_from_slice(&[0xE8, 1, 2, 3, 4, 0x0F, 0x1F, 0x40, 0x00]);
        assert_eq!(sum_of(code, &bytes), before);
        bytes[load + LOAD] ^= 1;
        assert_ne!(sum_of(code, &bytes), before);
        assert!(CODE.iter().all(|code| code.load.is_none_or(|load| load + LOAD <= code.len)));
    }

    #[test]
    fn the_switch_is_on_unless_it_says_off() {
        assert!(asked(None) && asked(Some("1")) && asked(Some("")));
        assert!(["0", " off ", "False", "no"].iter().all(|v| !asked(Some(v))));
    }

    #[test]
    fn a_large_triangle_is_counted_in_the_tiles_it_covers_and_a_small_one_from_the_other_end() {
        if !able() {
            return;
        }
        let mut s = vec![0u8; SCENE_BYTES];
        scene(&mut s, 0, 100.0);
        // SAFETY (every call in this test): a record of our own, whole, its
        // triangles' records in it; AVX2 and FMA are here.
        let records = unsafe { s.as_mut_ptr().add(RECORDS) };
        // Across the first two tiles of the top row, facing the viewer.
        let (v0, v1, v2) = ([2.0, 2.0, 5.0, 1.0], [2.0, 20.0, 5.0, 1.0], [60.0, 2.0, 5.0, 1.0]);
        assert_eq!(unsafe { bin_triangle_entry(s.as_mut_ptr(), &v0, &v1, &v2, records, 0, 7) }, 1);
        let large: Vec<i32> = (0..TILES).map(|t| count(&s, LARGE_COUNTS, t)).collect();
        assert_eq!(large, [1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert!((0..TILES).all(|t| count(&s, SMALL_COUNTS, t) == 0x6FF));
        // Its number, the place there plus the first, heads the lists of both tiles.
        assert_eq!(u16::from_le_bytes(s[LISTS..][..2].try_into().unwrap()), 7);
        assert_eq!(u16::from_le_bytes(s[LISTS + LIST_BYTES..][..2].try_into().unwrap()), 7);
        // Its box: the least and the most across, then down.
        let bounds: Vec<f32> = (0..4).map(|k| f32::from_le_bytes(s[RECORDS + 0x30 + k * 4..][..4].try_into().unwrap())).collect();
        assert_eq!(bounds, [2.0, 60.0, 2.0, 20.0]);
        // The same turned away is not kept.
        assert_eq!(unsafe { bin_triangle_entry(s.as_mut_ptr(), &v0, &v2, &v1, records, 1, 7) }, 0);
        // A small one, in the last tile, counts down from the top of its list.
        let (v0, v1, v2) = ([100.0, 60.0, 5.0, 1.0], [100.0, 63.0, 5.0, 1.0], [103.0, 60.0, 5.0, 1.0]);
        assert_eq!(unsafe { bin_triangle_entry(s.as_mut_ptr(), &v0, &v1, &v2, records, 1, 7) }, 1);
        assert_eq!((count(&s, SMALL_COUNTS, 11), count(&s, SMALL_COUNTS, 10), count(&s, LARGE_COUNTS, 11)), (0x6FE, 0x6FF, 0));
        assert_eq!(u16::from_le_bytes(s[LISTS + 11 * LIST_BYTES + 0x6FF * 2..][..2].try_into().unwrap()), 8);
    }

    #[test]
    fn a_mesh_is_projected_and_its_triangles_kept_until_the_record_is_full() {
        if !able() {
            return;
        }
        let mut s = vec![0u8; SCENE_BYTES];
        scene(&mut s, 0, 100.0);
        // x and y as they are, depth as it is, w one.
        for (at, value) in [(0x00, 1.0f32), (0x14, 1.0), (0x28, 1.0), (0x3C, 1.0), (DEPTH_SCALE - MATRIX, 1.0)] {
            s[MATRIX + at..][..4].copy_from_slice(&value.to_le_bytes());
        }
        let vertices = [[2.0f32, 2.0, 5.0, 1.0], [2.0, 20.0, 5.0, 1.0], [60.0, 2.0, 5.0, 1.0], [60.0, 20.0, 5.0, 1.0], [0.0; 4]];
        // Two that face the viewer and one that does not.
        // SAFETY (every call in this test): a record of our own, whole, and
        // a mesh whose indices name its vertices; AVX2 and FMA are here.
        let index = [0u8, 1, 2, 2, 1, 3, 0, 2, 1];
        unsafe { bin_mesh_entry(s.as_mut_ptr(), vertices.as_ptr(), index.as_ptr(), 9, 5, 0) };
        assert_eq!(count(&s, TRIANGLES, 0), 2);
        assert_eq!((count(&s, LARGE_COUNTS, 0), count(&s, LARGE_COUNTS, 1), count(&s, LARGE_COUNTS, 2)), (2, 2, 0));
        // A record three short of full takes no more.
        s[TRIANGLES..][..4].copy_from_slice(&(MOST_TRIANGLES - 2).to_le_bytes());
        unsafe { bin_mesh_entry(s.as_mut_ptr(), vertices.as_ptr(), index.as_ptr(), 9, 5, 0) };
        assert_eq!(count(&s, TRIANGLES, 0), MOST_TRIANGLES - 2);
        // One with room for three takes three of four.
        s[TRIANGLES..][..4].copy_from_slice(&(MOST_TRIANGLES - 3).to_le_bytes());
        let index = [0u8, 1, 2, 2, 1, 3, 0, 1, 2, 2, 1, 3];
        unsafe { bin_mesh_entry(s.as_mut_ptr(), vertices.as_ptr(), index.as_ptr(), 12, 5, 0) };
        assert_eq!(count(&s, TRIANGLES, 0), MOST_TRIANGLES);
    }

    #[test]
    fn a_triangle_is_drawn_only_inside_itself_and_only_where_it_is_nearer() {
        if !able() {
            return;
        }
        let mut s = vec![0u8; SCENE_BYTES];
        scene(&mut s, 0, 100.0);
        // SAFETY (every call in this test): a record of our own, whole, and
        // a tile's depth of 24 rows of 128; AVX2 and FMA are here.
        let records = unsafe { s.as_mut_ptr().add(RECORDS) };
        // The upper left half of the first tile's first block and more, at depth 4.
        let (v0, v1, v2) = ([0.0, 0.0, 4.0, 1.0], [0.0, 20.0, 4.0, 1.0], [20.0, 0.0, 4.0, 1.0]);
        assert_eq!(unsafe { bin_triangle_entry(s.as_mut_ptr(), &v0, &v1, &v2, records, 0, 0) }, 1);
        let mut depth = vec![0.0f32; 24 * 128];
        unsafe { draw_large_entry([0u16].as_ptr(), 1, records, depth.as_mut_ptr(), &[0.0; 4]) };
        // What is kept is one over the depth; a pixel is four samples.
        let at = |x: usize, y: usize| depth[y * 128 + x * 4];
        assert!((at(1, 1) - 0.25).abs() < 1e-6 && (at(5, 5) - 0.25).abs() < 1e-6, "{} {}", at(1, 1), at(5, 5));
        assert_eq!((at(19, 19), at(31, 0), at(0, 23), at(15, 15)), (0.0, 0.0, 0.0, 0.0));
        let drawn = depth.iter().filter(|&&d| d != 0.0).count();
        assert!((700..=900).contains(&drawn), "{drawn} samples of a triangle of 200 pixels");
        // Something nearer already there stays.
        let mut nearer = vec![0.5f32; 24 * 128];
        unsafe { draw_large_entry([0u16].as_ptr(), 1, records, nearer.as_mut_ptr(), &[0.0; 4]) };
        assert!(nearer.iter().all(|&d| d == 0.5));
    }

    /// The title's image, its sections where they load, to call its
    /// functions in. Nothing else of it runs.
    struct Title {
        base: *mut u8,
    }

    impl Title {
        fn mapped(path: &std::path::Path) -> Title {
            use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc};
            let file = std::fs::read(path).expect("LARP_TITLE_EXE is read");
            let u16_at = |at: usize| u16::from_le_bytes(file[at..at + 2].try_into().unwrap()) as usize;
            let u32_at = |at: usize| u32::from_le_bytes(file[at..at + 4].try_into().unwrap()) as usize;
            let header = u32_at(0x3C);
            let size = u32_at(header + 24 + 56);
            // SAFETY: memory of our own, to copy the sections to.
            let base = unsafe { VirtualAlloc(std::ptr::null(), size, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE) } as *mut u8;
            assert!(!base.is_null(), "{size:#x} bytes for the title's image");
            let sections = header + 24 + u16_at(header + 20);
            for section in (0..u16_at(header + 6)).map(|i| sections + i * 40) {
                let (at, len, from) = (u32_at(section + 12), u32_at(section + 16), u32_at(section + 20));
                if len != 0 && from + len <= file.len() && at + len <= size {
                    // SAFETY: within the file and within the memory, as checked.
                    unsafe { std::ptr::copy_nonoverlapping(file.as_ptr().add(from), base.add(at), len) };
                }
            }
            // SAFETY: the image's size was allocated.
            assert_eq!(unsafe { other_code(base as usize) }, None, "LARP_TITLE_EXE is not the build these places are of");
            // The title's large-triangle function keeps a table of its
            // blocks' places, which it fills on its first call behind a
            // guard that needs the title's own start-up: the table filled
            // here, and the guard's instructions made to do nothing.
            // SAFETY: both inside the image's memory.
            unsafe {
                let table = base.add(0x09E4_FF40) as *mut i32;
                for block in 0..16 {
                    table.add(block).write((block as i32 >> 2) * 0xC0 + (block as i32 & 3) * 8);
                }
                std::ptr::write_bytes(base.add(0x0528_3C6A), 0x90, 0x0528_3C8F - 0x0528_3C6A);
            }
            Title { base }
        }

        fn function<F: Copy>(&self, at: usize) -> F {
            assert_eq!(size_of::<F>(), size_of::<usize>());
            // SAFETY: a function of the image, of the type the caller names.
            unsafe { std::mem::transmute_copy(&self.base.add(at)) }
        }
    }

    impl Drop for Title {
        fn drop(&mut self) {
            // SAFETY: the memory `mapped` allocated; no call into it is left.
            unsafe { windows_sys::Win32::System::Memory::VirtualFree(self.base.cast(), 0, windows_sys::Win32::System::Memory::MEM_RELEASE) };
        }
    }

    /// A triangle of one of the kinds that matter.
    fn triangle(n: &mut Numbers, kind: u32) -> [[f32; 4]; 3] {
        let depth = |n: &mut Numbers| n.between(0.05, 50.0);
        match kind {
            // Tiny: two pixels or less.
            0 | 1 => {
                let (x, y) = (n.between(-2.0, 128.0), n.between(-2.0, 72.0));
                [
                    [x, y, depth(n), 1.0],
                    [x + n.between(-0.5, 1.9), y + n.between(0.0, 1.9), depth(n), 1.0],
                    [x + n.between(0.0, 1.9), y + n.between(-0.5, 1.9), depth(n), 1.0],
                ]
            }
            // Small, and about the size where small ends.
            2 | 3 => {
                let (x, y) = (n.between(-4.0, 130.0), n.between(-4.0, 74.0));
                [
                    [x, y, depth(n), 1.0],
                    [x + n.between(-1.0, 4.5), y + n.between(0.0, 4.5), depth(n), 1.0],
                    [x + n.between(0.0, 4.5), y + n.between(-1.0, 4.5), depth(n), 1.0],
                ]
            }
            // Three corners in a line.
            4 => {
                let (x, y) = (n.between(0.0, 120.0), n.between(0.0, 70.0));
                [[x, y, 2.0, 1.0], [x + 5.0, y + 5.0, 2.0, 1.0], [x + 10.0, y + 10.0, 2.0, 1.0]]
            }
            // Numbers that are not, and the tiles' borders.
            5 => {
                const ODD: [f32; 12] = [0.0, -0.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 32.0, 24.0, -5.0, 128.0, 64.0, 48.0, 72.0];
                std::array::from_fn(|_| [ODD[n.below(12) as usize], ODD[n.below(12) as usize], ODD[n.below(12) as usize], 1.0])
            }
            // On whole pixels.
            6 => std::array::from_fn(|_| [n.below(130) as f32 - 1.0, n.below(74) as f32 - 1.0, n.below(40) as f32 * 0.5 - 1.0, 1.0]),
            // Anything, the picture and a margin over.
            _ => std::array::from_fn(|_| [n.between(-20.0, 148.0), n.between(-20.0, 92.0), depth(n), 1.0]),
        }
    }

    /// Memory on a 64-byte boundary, as the title's own is: its code moves
    /// whole vectors to and from its records and its depth.
    struct Aligned(Vec<Line>, usize);

    #[repr(C, align(64))]
    #[derive(Clone, Copy)]
    struct Line([u8; 64]);

    impl Aligned {
        fn bytes(len: usize) -> Aligned {
            Aligned(vec![Line([0; 64]); len.div_ceil(64)], len)
        }

        fn as_bytes(&mut self) -> &mut [u8] {
            // SAFETY: `len` bytes of the lines, which are plain bytes.
            unsafe { std::slice::from_raw_parts_mut(self.0.as_mut_ptr().cast(), self.1) }
        }

        fn as_floats(&mut self) -> &mut [f32] {
            // SAFETY: the same bytes, on a boundary a float is on.
            unsafe { std::slice::from_raw_parts_mut(self.0.as_mut_ptr().cast(), self.1 / 4) }
        }
    }

    fn same_depth(ours: &[f32], theirs: &[f32], what: &str) {
        if let Some(at) = (0..ours.len()).find(|&i| ours[i].to_bits() != theirs[i].to_bits()) {
            panic!("{what}: sample {at} is {} ({:#010x}) here and {} ({:#010x}) in the title", ours[at], ours[at].to_bits(), theirs[at], theirs[at].to_bits());
        }
    }

    /// Given the title's executable (`LARP_TITLE_EXE`), runs its
    /// three functions and ours on the same inputs and compares every byte
    /// they leave; then times both (`-- --nocapture` shows it). Only with
    /// `--release`, as in the game: unoptimised code may take a NaN from the
    /// other operand.
    #[test]
    fn the_three_functions_leave_what_the_titles_leave_bit_for_bit() {
        let Some(path) = std::env::var_os("LARP_TITLE_EXE").filter(|_| !cfg!(debug_assertions)) else { return };
        assert!(able(), "this processor has no AVX2 and FMA");
        let title = Title::mapped(std::path::Path::new(&path));
        BASE.store(title.base as usize, Relaxed);
        let their_triangle: BinTriangle = title.function(BIN_TRIANGLE);
        let their_mesh: BinMesh = title.function(BIN_MESH);
        let their_large: DrawLarge = title.function(DRAW_LARGE);
        let mut n = Numbers(0x5EED_0CC1_0DE5_2026);
        let (mut ours, mut theirs) = (Aligned::bytes(SCENE_BYTES), Aligned::bytes(SCENE_BYTES));
        let (ours, theirs) = (ours.as_bytes(), theirs.as_bytes());

        // 1. One triangle: every kind, every setting of the switches.
        let mut kept = 0;
        for case in 0..40_000usize {
            let switches = (case % 8) as u32;
            let tiny_depth = if case % 5 == 0 { 0.5 } else { n.between(-5.0, 50.0) };
            scene(ours, switches, tiny_depth);
            scene(theirs, switches, tiny_depth);
            let [v0, v1, v2] = triangle(&mut n, (case / 8 % 12) as u32).map(Vertex);
            let (local, first) = ((case % 32) as i32, (case / 32 % 64) as i32);
            // SAFETY: records and vertices of our own; the title's function
            // in its mapped image and ours, by the same contract.
            let (got, expected) = unsafe {
                (
                    bin_triangle_entry(ours.as_mut_ptr(), &v0.0, &v1.0, &v2.0, ours.as_mut_ptr().add(RECORDS), local, first),
                    their_triangle(theirs.as_mut_ptr(), &v0.0, &v1.0, &v2.0, theirs.as_mut_ptr().add(RECORDS), local, first),
                )
            };
            let corners = [v0.0, v1.0, v2.0];
            assert_eq!(got, expected, "triangle {case} {corners:?} switches {switches}: kept or not");
            assert!(ours == theirs, "triangle {case} {corners:?} switches {switches}: the record differs");
            kept += expected as usize;
        }
        println!("one triangle: 40000 the same, {kept} kept");

        // 2. A mesh: its projection, its triangles, the record's end.
        let mut triangles = 0;
        for case in 0..3_000usize {
            let switches = (case % 8) as u32;
            scene(ours, switches, 50.0);
            for (row, values) in [
                [n.between(10.0, 40.0), n.between(-5.0, 5.0), 0.0, n.between(-0.02, 0.02)],
                [n.between(-5.0, 5.0), n.between(10.0, 30.0), 0.0, n.between(-0.02, 0.02)],
                [0.0, 0.0, n.between(0.5, 2.0), n.between(0.05, 0.2)],
                [n.between(10.0, 110.0), n.between(5.0, 65.0), n.between(1.0, 10.0), n.between(1.0, 3.0)],
            ]
            .into_iter()
            .enumerate()
            {
                for (column, value) in values.into_iter().enumerate() {
                    ours[MATRIX + (row * 4 + column) * 4..][..4].copy_from_slice(&value.to_le_bytes());
                }
            }
            ours[DEPTH_SCALE..][..4].copy_from_slice(&n.between(0.5, 2.0).to_le_bytes());
            let first: i32 = match case % 50 {
                0 => MOST_TRIANGLES - 2,
                1 => MOST_TRIANGLES - 3,
                2 => MOST_TRIANGLES - 8,
                _ => (case % 16) as i32,
            };
            ours[TRIANGLES..][..4].copy_from_slice(&first.to_le_bytes());
            theirs.copy_from_slice(ours);
            let vertices: i32 = match case % 50 {
                3 => 1,
                4 => 3,
                5 => 5,
                6 => 256,
                _ => 3 + n.below(90) as i32,
            };
            let from: Vec<Vertex> = (0..vertices).map(|_| Vertex([n.between(-2.5, 2.5), n.between(-2.5, 2.5), n.between(0.2, 8.0), 1.0])).collect();
            let indices: i32 = match case % 50 {
                7 => 0,
                8 => -3,
                // Fewer than a triangle's three is still one triangle.
                9 => 2,
                10 => 4,
                _ => 3 * (1 + n.below(45) as i32),
            };
            let index: Vec<u8> = (0..indices.max(3) + 3).map(|_| n.below(vertices as u32) as u8).collect();
            // SAFETY: as above.
            unsafe {
                bin_mesh_entry(ours.as_mut_ptr(), from.as_ptr().cast(), index.as_ptr(), indices, vertices, 0);
                their_mesh(theirs.as_mut_ptr(), from.as_ptr().cast(), index.as_ptr(), indices, vertices, 0);
            }
            assert!(ours == theirs, "mesh {case}: {vertices} vertices, {indices} indices, from triangle {first}, switches {switches}");
            triangles += (count(theirs, TRIANGLES, 0) - first).max(0);
        }
        println!("a mesh: 3000 the same, {triangles} triangles kept");

        // 3. The drawing, of what the title's own sorting gives each tile.
        let mut large = 0;
        let (mut drawn, mut expected) = (Aligned::bytes((24 * 128 + 512) * 4), Aligned::bytes((24 * 128 + 512) * 4));
        let (drawn, expected) = (drawn.as_floats(), expected.as_floats());
        let mut workloads = Vec::new();
        for round in 0..600usize {
            scene(theirs, 7, 100.0);
            for local in 0..120 {
                let kind = if round % 3 == 0 { 7 } else { n.below(12) };
                let [v0, v1, v2] = triangle(&mut n, kind).map(Vertex);
                // SAFETY: as above.
                unsafe { their_triangle(theirs.as_mut_ptr(), &v0.0, &v1.0, &v2.0, theirs.as_mut_ptr().add(RECORDS), local, 0) };
            }
            for tile in 0..TILES {
                let corner = Vertex([(tile % 4 * 32) as f32, (tile / 4 * 24) as f32, 0.0, 0.0]);
                let numbers = |from: usize, to: usize| -> Vec<u16> {
                    (from..to).map(|at| u16::from_le_bytes(theirs[LISTS + tile * LIST_BYTES + at * 2..][..2].try_into().unwrap())).collect()
                };
                let large_numbers = numbers(0, count(theirs, LARGE_COUNTS, tile) as usize);
                // What is there before: nothing, or something in the way.
                for (at, d) in expected.iter_mut().enumerate() {
                    *d = match (round + tile) % 10 {
                        0 => -0.0,
                        1 if at % 17 == 0 => f32::NAN,
                        1 if at % 7 == 0 => -1.5,
                        2 => n.between(0.0, 1.0),
                        _ => 0.0,
                    };
                }
                drawn.copy_from_slice(expected);
                let records = theirs[RECORDS..].as_ptr();
                // SAFETY: the lists and records the title's sorting made;
                // a tile's depth with a margin either side.
                unsafe {
                    draw_large_entry(large_numbers.as_ptr(), large_numbers.len() as i32, records, drawn.as_mut_ptr().add(256), &corner.0);
                    their_large(large_numbers.as_ptr(), large_numbers.len() as i32, records, expected.as_mut_ptr().add(256), &corner.0);
                }
                same_depth(drawn, expected, &format!("large triangles, round {round} tile {tile}"));
                large += large_numbers.len();
                if round % 3 == 0 && workloads.len() < 600 {
                    let mut records = Aligned::bytes(120 * 64);
                    records.as_bytes().copy_from_slice(&theirs[RECORDS..RECORDS + 120 * 64]);
                    workloads.push((records, large_numbers, corner));
                }
            }
        }
        println!("the drawing: 7200 tiles the same, {large} large triangles");

        // 4. The time each takes, on what was just compared.
        let time = |run: &mut dyn FnMut()| {
            let mut best = std::time::Duration::MAX;
            for _ in 0..7 {
                let started = std::time::Instant::now();
                run();
                best = best.min(started.elapsed());
            }
            best.as_secs_f64() * 1e3
        };
        let mut depth = Aligned::bytes(24 * 128 * 4);
        let depth = depth.as_floats();
        let mut draw = |large_fn: DrawLarge| {
            for _ in 0..20 {
                for (records, large, corner) in &workloads {
                    depth.fill(0.0);
                    // SAFETY: as above.
                    unsafe { large_fn(large.as_ptr(), large.len() as i32, records.0.as_ptr().cast(), depth.as_mut_ptr(), &corner.0) };
                }
            }
        };
        let ours_large: DrawLarge = draw_large_entry;
        let (here, there) = (time(&mut || draw(ours_large)), time(&mut || draw(their_large)));
        println!("large triangles drawn: {here:.2} ms here, {there:.2} ms in the title ({:+.0}%)", (here / there - 1.0) * 100.0);
        scene(ours, 7, 100.0);
        for (at, value) in [(0x00, 30.0f32), (0x14, 22.0), (0x28, 1.0), (0x2C, 0.1), (0x30, 64.0), (0x34, 36.0), (0x38, 2.0), (0x3C, 1.5), (DEPTH_SCALE - MATRIX, 1.0)] {
            ours[MATRIX + at..][..4].copy_from_slice(&value.to_le_bytes());
        }
        let from: Vec<Vertex> = (0..64).map(|_| Vertex([n.between(-2.0, 2.0), n.between(-2.0, 2.0), n.between(0.5, 6.0), 1.0])).collect();
        let index: Vec<u8> = (0..288).map(|_| n.below(64) as u8).collect();
        let empty = ours.to_vec();
        let mut meshes = |mesh: BinMesh| {
            for _ in 0..4_000 {
                ours[..0x60].copy_from_slice(&empty[..0x60]);
                ours[TRIANGLES..][..4].fill(0);
                // SAFETY: as above.
                unsafe { mesh(ours.as_mut_ptr(), from.as_ptr().cast(), index.as_ptr(), 288, 64, 0) };
            }
        };
        let ours_mesh: BinMesh = bin_mesh_entry;
        let (here, there) = (time(&mut || meshes(ours_mesh)), time(&mut || meshes(their_mesh)));
        println!("meshes of 96 triangles sorted: {here:.2} ms here, {there:.2} ms in the title ({:+.0}%)", (here / there - 1.0) * 100.0);
    }
}
