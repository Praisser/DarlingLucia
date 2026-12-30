//! One more of the [faults](super): `detail`. The area in which the title keeps objects in full detail
//! holds still while the camera does.
//!
//! The title finds that area from the four far corners of its view, some 10,000 units away. A corner is a
//! point of the screen taken back through the view's three matrices: multiplied together, turned round and
//! applied, all in single precision. The far plane is so far beyond the near one that the depths of the two
//! ends differ by five millionths of the whole, which is what single precision has left after the
//! translation of the camera, thousands of units from the origin. So the corners jump by hundreds of units
//! from one picture to the next as the sub-pixel jitter alone changes, the area's sides swing with them, and
//! a small thing next to the player (a flower, a bottle) that a side sweeps over is gone for one picture.
//!
//! The eight calls that ask for these corners now come here. The title's function runs as before, for the
//! near points and for whatever it is asked of a view that cannot be turned round; then the far point is
//! worked out again from the same three matrices and the same point of the screen in double precision
//! ([`seen_through`]) and put in place of the title's. Nothing else is asked of the corners, the function's
//! other callers keep it as it is, and neither the matrices nor any distance change: where the title's figure
//! was right, this one is the same.
//!
//! Nothing is placed unless the function and all eight calls are the ones read. One line, after
//! [`SAY_AFTER`] corners, says how far off the title's were.

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use super::Installed;

/// `(view, x, y, near, far)`, a leaf function: where it is, its bytes and their FNV-1a hash. Compared, not
/// changed.
const CORNER: (usize, usize, u64) = (0x55c_a220, 964, 0x50f0_f85c_1e64_7a6c);
/// The calls for the area: four of a view with a lens, then four of one without.
const CALLS: [usize; 8] = [0xa1_c6c9, 0xa1_c6e6, 0xa1_c703, 0xa1_c720, 0xa1_c8ab, 0xa1_c8cd, 0xa1_c8ef, 0xa1_c914];

/// In a view, three matrices of 16 `f32`, for points written as rows: the world as the camera sees it, the
/// lens, and the picture's place in pixels.
const CAMERA: usize = 0x40;
const LENS: usize = 0x80;
const SCREEN: usize = 0x200;

fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3))
}

/// The call at `at` of the function above.
fn call_of(at: usize) -> [u8; 5] {
    let to = (CORNER.0 as i64 - (at as i64 + 5)) as i32;
    let mut code = [0xe8; 5];
    code[1..].copy_from_slice(&to.to_le_bytes());
    code
}

/// The corners after which the line is said: two minutes of play or so.
const SAY_AFTER: u32 = 30_000;

/// The title's function `(view, x, y, near, far)`: a point of the screen in pixels, and where it lies in the world on
/// the view's near and far planes (each with a fourth component of 1).
type Corner = unsafe extern "system" fn(*const u8, f32, f32, *mut [f32; 4], *mut [f32; 4]);

static TITLE: AtomicUsize = AtomicUsize::new(0);
static ASKED: AtomicU32 = AtomicU32::new(0);
/// The most the title's far point was off along an axis, as the bits of a number that is not negative (they compare as
/// the numbers do).
static OFF: AtomicU32 = AtomicU32::new(0);

/// Rows of four, for points written as rows.
type Matrix = [[f64; 4]; 4];

/// # Safety
/// A matrix of 16 numbers can be read at `at` of `view`.
unsafe fn matrix(view: *const u8, at: usize) -> Matrix {
    // SAFETY: this function's contract.
    unsafe { view.add(at).cast::<[[f32; 4]; 4]>().read_unaligned() }.map(|row| row.map(f64::from))
}

/// `first`, then `then`.
fn product(first: &Matrix, then: &Matrix) -> Matrix {
    std::array::from_fn(|r| std::array::from_fn(|c| (0..4).map(|k| first[r][k] * then[k][c]).sum()))
}

/// The determinant, by the pairs of columns of the two upper rows with those of the two lower ones.
fn determinant(m: &Matrix) -> f64 {
    let pair = |r: usize, a: usize, b: usize| m[r][a] * m[r + 1][b] - m[r][b] * m[r + 1][a];
    pair(0, 0, 1) * pair(2, 2, 3) - pair(0, 0, 2) * pair(2, 1, 3)
        + pair(0, 0, 3) * pair(2, 1, 2)
        + pair(0, 1, 2) * pair(2, 0, 3)
        - pair(0, 1, 3) * pair(2, 0, 2)
        + pair(0, 2, 3) * pair(2, 0, 1)
}

/// The point of the world that `to_screen` takes to `on_screen`, up to the scale both have. By Cramer's rule each of its
/// components is the determinant with that row replaced, over one that all four share: the fourth divides it out.
/// `None` where there is no such point.
fn seen_through(to_screen: &Matrix, on_screen: [f64; 4]) -> Option<[f32; 4]> {
    let [x, y, z, w] = std::array::from_fn(|row| {
        let mut replaced = *to_screen;
        replaced[row] = on_screen;
        determinant(&replaced)
    });
    let point = [x / w, y / w, z / w].map(|v| v as f32);
    point
        .iter()
        .all(|v| v.is_finite())
        .then_some([point[0], point[1], point[2], 1.0])
}

/// The far point of (`x`, `y`) in `view`.
///
/// # Safety
/// `view` is one of the title's views.
unsafe fn far_point(view: *const u8, x: f32, y: f32) -> Option<[f32; 4]> {
    // SAFETY: this function's contract.
    let [camera, lens, screen] = [CAMERA, LENS, SCREEN]
        .map(|at| unsafe { matrix(view, at) });
    seen_through(
        &product(&product(&camera, &lens), &screen),
        [f64::from(x), f64::from(y), 1.0, 1.0],
    )
}

/// Counts a corner and how far off the title's was; the line's text when it is due.
fn note(asked: &AtomicU32, off: &AtomicU32, title: [f32; 4], ours: [f32; 4]) -> Option<String> {
    let apart = (0..3)
        .map(|i| (title[i] - ours[i]).abs())
        .fold(0.0, f32::max);
    if apart.is_finite() {
        off.fetch_max(apart.to_bits(), Ordering::Relaxed);
    }
    (asked.fetch_add(1, Ordering::Relaxed) + 1 == SAY_AFTER).then(|| {
        format!(
            "picture fault detail: over {SAY_AFTER} far corners of the view the title's were up to {:.0} units off",
            f32::from_bits(off.load(Ordering::Relaxed))
        )
    })
}

/// In place of the title's function in the eight calls.
unsafe extern "system" fn corner(
    view: *const u8,
    x: f32,
    y: f32,
    near: *mut [f32; 4],
    far: *mut [f32; 4],
) {
    // SAFETY: stored before the first call is changed; the title's own function and arguments.
    unsafe {
        std::mem::transmute::<usize, Corner>(TITLE.load(Ordering::Acquire))(view, x, y, near, far)
    };
    // SAFETY: the title's view, which its function has just read, and the point it has just written.
    unsafe {
        let Some(point) = far_point(view, x, y) else {
            return;
        };
        if let Some(line) = note(&ASKED, &OFF, far.read_unaligned(), point) {
            tracing::info!("{line}");
        }
        far.write_unaligned(point);
    }
}

/// Changes the eight calls, or none where any of the code is not the one read.
///
/// # Safety
/// As [`super::install`].
pub(super) unsafe fn steady(base: usize) -> Installed {
    // SAFETY: the caller's promise.
    let code = |at: usize, len: usize| unsafe { std::slice::from_raw_parts((base + at) as *const u8, len) };
    if fnv(code(CORNER.0, CORNER.1)) != CORNER.2 || CALLS.iter().any(|&at| code(at, 5) != call_of(at)) {
        return Err("not the code expected".into());
    }
    TITLE.store(base + CORNER.0, Ordering::Release);
    for at in CALLS {
        // SAFETY: a direct call of this image, compared above; the hook has the called function's signature.
        unsafe { larp_loader::call_site(base + at, &call_of(at), corner as *const () as usize) }
            .map_err(|e| format!("title+{at:#x}: {e}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: [f32; 2] = [2560.0, 1440.0];
    const CORNERS: [[f32; 2]; 4] = [[0.0, 0.0], [SIZE[0], 0.0], SIZE, [0.0, SIZE[1]]];
    const NEAR: f64 = 0.05;
    const FAR: f64 = 10_000.0;
    /// Tangents of half the angles of view, across and up.
    const HALF: [f64; 2] = [0.8, 0.45];

    /// A view as the title keeps them, in its own precision: the matrices the function reads, among bytes of ours.
    #[repr(C, align(16))]
    struct View([u8; 0x240]);

    /// The camera at `eye`, turned `turn` about the vertical, its picture moved by `jitter` pixels.
    fn view(eye: [f64; 3], turn: f64, jitter: [f64; 2]) -> View {
        let (sin, cos) = turn.sin_cos();
        // Right, up and back, z being the world's vertical.
        let axes = [[cos, sin, 0.0], [0.0, 0.0, 1.0], [sin, -cos, 0.0]];
        let mut camera = [[0.0; 4]; 4];
        for (c, axis) in axes.iter().enumerate() {
            for r in 0..3 {
                camera[r][c] = axis[r];
                camera[3][c] -= axis[r] * eye[r];
            }
        }
        camera[3][3] = 1.0;
        let size = SIZE.map(f64::from);
        let [jx, jy] = [2.0 * jitter[0] / size[0], 2.0 * jitter[1] / size[1]];
        let deep = FAR / (NEAR - FAR);
        let lens = [
            [1.0 / HALF[0], 0.0, 0.0, 0.0],
            [0.0, 1.0 / HALF[1], 0.0, 0.0],
            [jx, jy, deep, -1.0],
            [0.0, 0.0, deep * NEAR, 0.0],
        ];
        let [w, h] = size.map(|v| v / 2.0);
        let screen = [
            [w, 0.0, 0.0, 0.0],
            [0.0, -h, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [w, h, 0.0, 1.0],
        ];
        let mut bytes = [0xa5; 0x240];
        for (at, m) in [
            (CAMERA, camera),
            (LENS, lens),
            (SCREEN, screen),
        ] {
            for (i, value) in m.iter().flatten().enumerate() {
                bytes[at + 4 * i..at + 4 * i + 4].copy_from_slice(&(*value as f32).to_le_bytes());
            }
        }
        View(bytes)
    }

    fn ours(view: &View, [x, y]: [f32; 2]) -> [f32; 4] {
        // SAFETY: a view of ours with every matrix in it.
        unsafe { far_point(view.0.as_ptr(), x, y) }.expect("a view that can be turned round")
    }

    /// The jitters of a still camera, in pixels.
    const JITTERS: [[f64; 2]; 6] = [
        [0.0, 0.0],
        [0.25, -0.17],
        [-0.375, 0.28],
        [0.125, 0.39],
        [-0.44, -0.06],
        [0.31, 0.11],
    ];
    const EYE: [f64; 3] = [-3805.5, -6096.5, 12.5];

    /// How far a still camera's corners move from picture to picture, along an axis.
    fn swing(mut corner: impl FnMut(&View, [f32; 2]) -> [f32; 4]) -> f32 {
        let mut most = 0.0f32;
        for turn in [0.3, 1.9, 4.4] {
            for at in CORNERS {
                let seen: Vec<_> = JITTERS
                    .iter()
                    .map(|&jitter| corner(&view(EYE, turn, jitter), at))
                    .collect();
                for axis in 0..3 {
                    let along = || seen.iter().map(|p| p[axis]);
                    most = most
                        .max(along().fold(f32::MIN, f32::max) - along().fold(f32::MAX, f32::min));
                }
            }
        }
        most
    }

    /// What a pixel's jitter moves the far plane's corner by, truly: half a pixel's width there, twice, and the rounding
    /// of what the title keeps in single precision.
    const TRULY: f32 = 10.0;

    #[test]
    fn a_still_camera_s_far_corners_hold_still() {
        let most = swing(ours);
        assert!(most < TRULY, "{most} units");
    }

    #[test]
    fn the_far_corners_are_where_the_lens_puts_them() {
        for turn in [0.0_f64, 0.7, 2.5, -1.3] {
            let (sin, cos) = turn.sin_cos();
            let there = view(EYE, turn, [0.0, 0.0]);
            // The far plane the title's own rounded figures give, some way from the one asked for.
            // SAFETY: a view of ours.
            let lens = unsafe { matrix(there.0.as_ptr(), LENS) };
            let far = lens[3][2] / (lens[2][2] + 1.0);
            assert!((far / FAR - 1.0).abs() < 0.02, "{far}");
            for at in CORNERS {
                let side = [
                    2.0 * f64::from(at[0] / SIZE[0]) - 1.0,
                    1.0 - 2.0 * f64::from(at[1] / SIZE[1]),
                ];
                let [right, up] = [side[0] * HALF[0] * far, side[1] * HALF[1] * far];
                let expected = [
                    EYE[0] + right * cos - far * sin,
                    EYE[1] + right * sin + far * cos,
                    EYE[2] + up,
                ];
                let seen = ours(&there, at);
                for axis in 0..3 {
                    assert!(
                        (f64::from(seen[axis]) - expected[axis]).abs() < 0.1,
                        "{turn} {at:?}: {seen:?}, not {expected:?}"
                    );
                }
                assert_eq!(seen[3], 1.0);
            }
        }
    }

    #[test]
    fn a_view_that_cannot_be_turned_round_has_no_corner() {
        let mut flat = view(EYE, 0.3, [0.0, 0.0]);
        flat.0[LENS..LENS + 64].fill(0);
        // SAFETY: a view of ours.
        assert_eq!(unsafe { far_point(flat.0.as_ptr(), 0.0, 0.0) }, None);
    }

    #[test]
    fn the_line_says_the_most_the_title_was_off_once() {
        let (asked, off) = (AtomicU32::new(0), AtomicU32::new(0));
        let mut lines = Vec::new();
        for n in 0..SAY_AFTER + 5 {
            let title = match n {
                7 => [0.0, -300.0, 0.0, 1.0],
                8 => [f32::NAN, 9999.0, 0.0, 1.0],
                9 => [f32::INFINITY, 0.0, 0.0, 1.0],
                _ => [20.0, 0.0, 0.0, 1.0],
            };
            lines.extend(note(&asked, &off, title, [0.0, 0.0, 0.0, 1.0]));
        }
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("up to 9999 units"), "{}", lines[0]);
    }
}
