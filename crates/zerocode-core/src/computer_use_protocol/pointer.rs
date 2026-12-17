//! The pointer's own picture on a window list (t-12979).
//!
//! On some displays the window server draws the cursor as a window of its
//! own and lists it with every other: read 09-30 off this Mac's window list,
//! a window of "Window Server" at the cursor's level stood first on the
//! list, under the pointer, wherever it rested — 23×22 with a 1080×1920
//! display beside a 1920×1080 one, 28×40 right after the built-in display
//! closed. It hides nothing a hand presses — a press lands where the
//! pointer points, through it — so what covers a window, and a check that
//! nothing stands over a fixture, leave it out.
//!
//! It is known by three facts together, never by one: the cursor's level,
//! the window server as its owner, and a size no bigger than a pointer. A
//! window at that level that is bigger, or another app's, is a cover all the
//! same. Nothing here reads a title or what a window shows.

/// The cursor's window level: `CGWindowLevelForKey(kCGCursorWindowLevelKey)`
/// on macOS, the level the pointer's window was listed at when measured.
pub const CURSOR_WINDOW_LAYER: i64 = 2_147_483_630;

/// The window server's name as the window list gives a window's owner
/// (`kCGWindowOwnerName`), as read: with a space — its process is named
/// `WindowServer`, which is not this.
pub const WINDOW_SERVER_OWNER: &str = "Window Server";

/// The most points a side of the pointer's picture spans: the largest
/// picture read at the normal pointer size, 28×40, drawn at the largest size
/// the pointer takes, four times (Accessibility › Display › Pointer size) —
/// 112×160.
pub const POINTER_PICTURE_MAX_SIDE_PT: f64 = 160.0;

/// Whether a listed window — its `layer`, its owner's name `owner`, and its
/// size in points — is the pointer's own picture: all three facts, or not.
#[must_use]
pub fn is_pointer_picture(layer: i64, owner: &str, width: f64, height: f64) -> bool {
    layer == CURSOR_WINDOW_LAYER
        && owner == WINDOW_SERVER_OWNER
        && width <= POINTER_PICTURE_MAX_SIDE_PT
        && height <= POINTER_PICTURE_MAX_SIDE_PT
}

/// Shortest glide duration in milliseconds for a smooth pointer reach.
pub const GLIDE_MIN_MS: u64 = 90;

/// Longest glide duration in milliseconds for a smooth pointer reach.
pub const GLIDE_MAX_MS: u64 = 320;

/// Shortest glide duration in milliseconds for a fast (`--speed fast`) pointer reach.
pub const FAST_GLIDE_MIN_MS: u64 = 24;

/// Longest glide duration in milliseconds for a fast (`--speed fast`) pointer reach.
pub const FAST_GLIDE_MAX_MS: u64 = 110;

/// Reach distance in points at which glide duration saturates at
/// [`GLIDE_MAX_MS`] (or [`FAST_GLIDE_MAX_MS`] in fast mode).
pub const GLIDE_REFERENCE_DISTANCE_PT: f64 = 1200.0;

/// Midpoint perpendicular bow of a human-like pointer arc, as a share of the
/// chord distance.
pub const HAND_ARC_SHARE: f64 = 0.08;

/// Midpoint perpendicular bow of a fast (`--speed fast`) pointer arc, as a share
/// of the chord distance.
pub const FAST_HAND_ARC_SHARE: f64 = 0.04;

/// Maximum midpoint perpendicular bow of a pointer arc, in points.
pub const HAND_ARC_MAX_PT: f64 = 48.0;

const GLIDE_ARRIVED_DISTANCE_PT: f64 = 0.5;
const HAND_ARC_MIN_DISTANCE_PT: f64 = 1.0;
const BEZIER_FIRST_CHORD_SHARE: f64 = 0.30;
const BEZIER_SECOND_CHORD_SHARE: f64 = 0.70;
const BEZIER_FIRST_ARC_MULTIPLIER: f64 = 1.6;
const BEZIER_SECOND_ARC_MULTIPLIER: f64 = 8.0 / 3.0 - BEZIER_FIRST_ARC_MULTIPLIER;

/// Minimum-jerk progress along a reach for normalized time `u` in `0.0..=1.0`.
#[must_use]
pub fn minimum_jerk(u: f64) -> f64 {
    let t = u.clamp(0.0, 1.0);
    t * t * t * (10.0 + t * (-15.0 + 6.0 * t))
}

/// Duration in milliseconds for a smooth pointer glide from `from` to `to`,
/// using the fast profile when `fast` is true.
#[must_use]
pub fn glide_duration_ms_with_speed(from: (f64, f64), to: (f64, f64), fast: bool) -> u64 {
    let dist = (to.0 - from.0).hypot(to.1 - from.1);
    if !dist.is_finite() || dist < GLIDE_ARRIVED_DISTANCE_PT {
        return 0;
    }
    let (min_ms, max_ms) = if fast {
        (FAST_GLIDE_MIN_MS, FAST_GLIDE_MAX_MS)
    } else {
        (GLIDE_MIN_MS, GLIDE_MAX_MS)
    };
    min_ms
        + ((max_ms - min_ms) as f64 * (dist / GLIDE_REFERENCE_DISTANCE_PT).clamp(0.0, 1.0)).round()
            as u64
}

/// Duration in milliseconds for a smooth pointer glide from `from` to `to`.
#[must_use]
pub fn glide_duration_ms(from: (f64, f64), to: (f64, f64)) -> u64 {
    glide_duration_ms_with_speed(from, to, false)
}

/// Waypoints along an asymmetric cubic-Bezier pointer path paced by
/// [`minimum_jerk`], ending exactly on `to`, using a tighter arc when `fast` is true.
#[must_use]
pub fn hand_points_with_speed(
    from: (f64, f64),
    to: (f64, f64),
    count: usize,
    fast: bool,
) -> Vec<(f64, f64)> {
    if count == 0 {
        return Vec::new();
    }
    let dx = to.0 - from.0;
    let dy = to.1 - from.1;
    let dist = dx.hypot(dy);
    if count == 1 || !dist.is_finite() || dist < HAND_ARC_MIN_DISTANCE_PT {
        return vec![to];
    }
    let arc_share = if fast {
        FAST_HAND_ARC_SHARE
    } else {
        HAND_ARC_SHARE
    };
    let arc = (dist * arc_share).min(HAND_ARC_MAX_PT);
    let nx = -dy / dist;
    let ny = dx / dist;
    let c1 = (
        from.0 + dx * BEZIER_FIRST_CHORD_SHARE + nx * arc * BEZIER_FIRST_ARC_MULTIPLIER,
        from.1 + dy * BEZIER_FIRST_CHORD_SHARE + ny * arc * BEZIER_FIRST_ARC_MULTIPLIER,
    );
    let c2 = (
        from.0 + dx * BEZIER_SECOND_CHORD_SHARE + nx * arc * BEZIER_SECOND_ARC_MULTIPLIER,
        from.1 + dy * BEZIER_SECOND_CHORD_SHARE + ny * arc * BEZIER_SECOND_ARC_MULTIPLIER,
    );
    (1..=count)
        .map(|step| {
            if step == count {
                return to;
            }
            let s = minimum_jerk(step as f64 / count as f64);
            let inv = 1.0 - s;
            let inv2 = inv * inv;
            let s2 = s * s;
            (
                inv2 * inv * from.0 + 3.0 * inv2 * s * c1.0 + 3.0 * inv * s2 * c2.0 + s2 * s * to.0,
                inv2 * inv * from.1 + 3.0 * inv2 * s * c1.1 + 3.0 * inv * s2 * c2.1 + s2 * s * to.1,
            )
        })
        .collect()
}

/// Waypoints along an asymmetric cubic-Bezier pointer path paced by
/// [`minimum_jerk`], ending exactly on `to`.
#[must_use]
pub fn hand_points(from: (f64, f64), to: (f64, f64), count: usize) -> Vec<(f64, f64)> {
    hand_points_with_speed(from, to, count, false)
}

#[cfg(test)]
mod tests;
