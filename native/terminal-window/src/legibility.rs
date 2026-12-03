//! The page's legibility lift (ui/shell-term.js, `termMinContrast` through
//! `finiteColorClass`), ported function by function so a cell's ink here is
//! the colour the page paints it. The page keeps its own; this is a copy, and
//! `tests/lift_pairs.rs` checks it against the page's functions run as they
//! are (`tests/lift-pairs.mjs`).
//!
//! The page reads every colour it lifts from the document's root
//! (`readColor` → `resolveToken`, `getComputedStyle(document.documentElement)`).
//! The root holds the 256 palette tokens and `--term-screen-bg` (tokens.css,
//! `:root`); it does not hold `--term-fg` or `--term-bg-solid`, which are set
//! on `.term` (shell.css 15905–15906). So the page never lifts a default ink,
//! nor any ink over a reversed default ground: it cannot read them. This port
//! does the same — [`Asked::Fg`] and [`Asked::BgSolid`] read as nothing.

use std::collections::HashMap;

/// A colour as the page holds it: 0–255 a channel.
pub type Rgb = [f64; 3];

const BLACK: Rgb = [0.0, 0.0, 0.0];
const WHITE: Rgb = [255.0, 255.0, 255.0];
/// `TERM_PALETTE_SIZE`.
const PALETTE: usize = 256;
/// `nearestReadableIndex`'s answer when it can read nothing.
const NO_INDEX: u8 = 15;
/// Upper bound on each legibility cache so varying 24-bit RGB output
/// cannot grow memory without limit over a long-lived session.
pub const CACHE_LIMIT: usize = 4096;

/// What `cssColor` asks for: a palette token, a literal, or one of the two
/// defaults (`var(--term-fg)`, `var(--term-bg-solid)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Asked {
    Palette(u8),
    Rgb([u8; 3]),
    Fg,
    BgSolid,
}

/// WCAG relative luminance (`luminance`).
pub fn luminance([r, g, b]: Rgb) -> f64 {
    let channel = |raw: f64| {
        let part = raw / 255.0;
        if part <= 0.03928 {
            part / 12.92
        } else {
            ((part + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b)
}

/// `contrastRatio`.
pub fn contrast_ratio(ink: Rgb, ground: Rgb) -> f64 {
    let a = luminance(ink);
    let b = luminance(ground);
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// `Math.round`: the nearest integer, a half toward +∞.
fn js_round(x: f64) -> f64 {
    let floor = x.floor();
    if x - floor >= 0.5 { floor + 1.0 } else { floor }
}

/// The page's lift against one palette and one screen ground.
#[derive(Debug, Clone)]
pub struct Legibility {
    palette: Vec<Rgb>,
    /// `--term-screen-bg` as the root holds it.
    screen: Option<Rgb>,
    bar: f64,
    readable: HashMap<(Asked, Option<Asked>), Option<Rgb>>,
    nearest: HashMap<([u64; 3], Option<Asked>), u8>,
}

impl Legibility {
    pub fn new(palette: Vec<Rgb>, screen: Option<Rgb>) -> Self {
        // `termMinContrast`: 4.5 on a light screen, 3 on a dark one.
        let bar = match screen {
            Some(screen) if contrast_ratio(BLACK, screen) > contrast_ratio(WHITE, screen) => 4.5,
            _ => 3.0,
        };
        Self {
            palette,
            screen,
            bar,
            readable: HashMap::new(),
            nearest: HashMap::new(),
        }
    }

    pub fn bar(&self) -> f64 {
        self.bar
    }

    /// `readColor` at the root.
    fn read(&self, asked: Asked) -> Option<Rgb> {
        match asked {
            Asked::Palette(index) => self.palette.get(usize::from(index)).copied(),
            Asked::Rgb([r, g, b]) => Some([f64::from(r), f64::from(g), f64::from(b)]),
            Asked::Fg | Asked::BgSolid => None,
        }
    }

    /// The ground a run is read against: its own, or the screen's
    /// (`readColor(bg ?? TERM_SCREEN_GROUND)`).
    fn ground(&self, ground: Option<Asked>) -> Option<Rgb> {
        match ground {
            Some(asked) => self.read(asked),
            None => self.screen,
        }
    }

    /// `readableOn` / `computeReadable`: `Some` with the least lift that
    /// clears the bar, `None` when the ink stays as asked.
    pub fn readable(&mut self, ink: Asked, ground: Option<Asked>) -> Option<Rgb> {
        if matches!(ink, Asked::Fg | Asked::BgSolid)
            || matches!(ground, Some(Asked::Fg | Asked::BgSolid))
        {
            return None;
        }
        if let Some(held) = self.readable.get(&(ink, ground)) {
            return *held;
        }
        let answer = self.compute_readable(ink, ground);
        if self.readable.len() >= CACHE_LIMIT {
            self.readable.clear();
        }
        self.readable.insert((ink, ground), answer);
        answer
    }

    fn compute_readable(&self, ink: Asked, ground: Option<Asked>) -> Option<Rgb> {
        let ink = self.read(ink)?;
        let ground = self.ground(ground)?;
        if contrast_ratio(ink, ground) >= self.bar {
            return None;
        }
        let toward = if luminance(ground) > 0.5 {
            BLACK
        } else {
            WHITE
        };
        let (mut low, mut high) = (0.0_f64, 1.0_f64);
        let mut best = toward;
        for _ in 0..12 {
            let mid = (low + high) / 2.0;
            let tried: Rgb =
                std::array::from_fn(|at| js_round(ink[at] + (toward[at] - ink[at]) * mid));
            if contrast_ratio(tried, ground) >= self.bar {
                best = tried;
                high = mid;
            } else {
                low = mid;
            }
        }
        Some(best)
    }

    /// `nearestReadableIndex`: the palette entry closest to `target` that
    /// clears the bar, or the closest of all when none does.
    pub fn nearest_readable_index(&mut self, target: Rgb, ground: Option<Asked>) -> u8 {
        let key = (target.map(f64::to_bits), ground);
        if let Some(held) = self.nearest.get(&key) {
            return *held;
        }
        let Some(on) = self.ground(ground) else {
            return NO_INDEX;
        };
        let mut best = NO_INDEX;
        let mut best_distance = f64::INFINITY;
        let mut found_readable = false;
        for (index, candidate) in self.palette.iter().take(PALETTE).enumerate() {
            let reads = contrast_ratio(*candidate, on) >= self.bar;
            if found_readable && !reads {
                continue;
            }
            let distance = (0..3).fold(0.0, |sum, at| {
                let apart = candidate[at] - target[at];
                sum + apart * apart
            });
            if (reads && !found_readable) || distance < best_distance {
                found_readable = reads;
                best_distance = distance;
                best = index as u8;
            }
        }
        if self.nearest.len() >= CACHE_LIMIT {
            self.nearest.clear();
        }
        self.nearest.insert(key, best);
        best
    }

    /// `finiteColorClass(color, fallback, "fg", ground)`, as the colour it
    /// paints: a literal keeps the exact lift; a palette colour or a default
    /// that needed one becomes the nearest palette entry that reads. `resolve`
    /// gives a colour as asked; the flag says whether the ink painted is not
    /// the one asked, as the page tells a lifted run. A lift can end on the
    /// asked colour: white on a ground that white does not read on is still
    /// white.
    pub fn ink(
        &mut self,
        asked: Asked,
        ground: Option<Asked>,
        resolve: impl Fn(Asked) -> Rgb,
    ) -> (Rgb, bool) {
        let painted = match (asked, self.readable(asked, ground)) {
            (_, None) => return (resolve(asked), false),
            (Asked::Rgb(_), Some(best)) => best,
            (_, Some(best)) => {
                let index = self.nearest_readable_index(best, ground);
                resolve(Asked::Palette(index))
            }
        };
        (painted, painted != resolve(asked))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grey_palette() -> Vec<Rgb> {
        (0..PALETTE).map(|i| [i as f64; 3]).collect()
    }

    #[test]
    fn luminance_and_ratio_are_the_specifications() {
        assert_eq!(luminance(BLACK), 0.0);
        assert!((luminance(WHITE) - 1.0).abs() < 1e-12);
        assert!((contrast_ratio(BLACK, WHITE) - 21.0).abs() < 1e-9);
        assert_eq!(contrast_ratio(WHITE, BLACK), contrast_ratio(BLACK, WHITE));
    }

    #[test]
    fn a_half_rounds_up_as_math_round_does() {
        assert_eq!(js_round(2.5), 3.0);
        assert_eq!(js_round(2.4999), 2.0);
        assert_eq!(js_round(0.49999999999999994), 0.0);
        assert_eq!(js_round(254.5), 255.0);
    }

    #[test]
    fn the_bar_is_three_on_a_dark_screen_and_four_and_a_half_on_a_light_one() {
        assert_eq!(Legibility::new(grey_palette(), Some([10.0; 3])).bar(), 3.0);
        assert_eq!(Legibility::new(grey_palette(), Some([250.0; 3])).bar(), 4.5);
        assert_eq!(Legibility::new(grey_palette(), None).bar(), 3.0);
    }

    #[test]
    fn a_pair_that_reads_is_left_as_asked() {
        let mut lift = Legibility::new(grey_palette(), Some([10.0; 3]));
        assert_eq!(lift.readable(Asked::Palette(250), None), None);
        assert_eq!(lift.readable(Asked::Rgb([255, 255, 255]), None), None);
    }

    #[test]
    fn a_dark_ink_on_a_dark_screen_is_lifted_toward_white_just_past_the_bar() {
        let mut lift = Legibility::new(grey_palette(), Some([10.0; 3]));
        let best = lift.readable(Asked::Rgb([20, 20, 60]), None).unwrap();
        let ratio = contrast_ratio(best, [10.0; 3]);
        assert!(ratio >= 3.0, "{best:?} reads {ratio}");
        assert!(
            ratio < 3.2,
            "the least lift, not the safest colour: {ratio}"
        );
        assert!(best[2] > best[0], "the hue is kept: {best:?}");
    }

    #[test]
    fn the_defaults_are_never_lifted_because_the_root_holds_neither() {
        let mut lift = Legibility::new(grey_palette(), Some([10.0; 3]));
        // A ground the default ink cannot read on.
        assert_eq!(lift.readable(Asked::Fg, Some(Asked::Palette(255))), None);
        assert_eq!(lift.readable(Asked::BgSolid, None), None);
        // An ink that cannot be read on the reversed default ground.
        assert_eq!(lift.readable(Asked::Palette(250), Some(Asked::Fg)), None);
    }

    #[test]
    fn a_lifted_palette_ink_becomes_the_nearest_palette_entry_that_reads() {
        let mut lift = Legibility::new(grey_palette(), Some([10.0; 3]));
        let (ink, lifted) = lift.ink(Asked::Palette(20), None, |asked| match asked {
            Asked::Palette(i) => [f64::from(i); 3],
            _ => unreachable!(),
        });
        assert!(lifted);
        assert!(contrast_ratio(ink, [10.0; 3]) >= 3.0);
        let below = [ink[0] - 1.0; 3];
        assert!(
            contrast_ratio(below, [10.0; 3]) < 3.0,
            "{ink:?} is not the nearest"
        );
    }

    #[test]
    fn readable_and_nearest_caches_stay_bounded_under_varying_rgb_output() {
        let mut lift = Legibility::new(grey_palette(), Some([10.0; 3]));
        for i in 0..10_000usize {
            let r = (i & 0xff) as u8;
            let g = ((i >> 8) & 0xff) as u8;
            let b = ((i * 7) & 0xff) as u8;
            let _ = lift.readable(Asked::Rgb([r, g, b]), None);
            let _ = lift.nearest_readable_index([f64::from(r), f64::from(g), f64::from(b)], None);
        }
        assert!(
            lift.readable.len() <= 4096,
            "readable cache grew unbounded: {}",
            lift.readable.len()
        );
        assert!(
            lift.nearest.len() <= 4096,
            "nearest cache grew unbounded: {}",
            lift.nearest.len()
        );

        let mut fresh = Legibility::new(grey_palette(), Some([10.0; 3]));
        assert_eq!(
            lift.readable(Asked::Rgb([20, 20, 60]), None),
            fresh.readable(Asked::Rgb([20, 20, 60]), None)
        );
        assert_eq!(
            lift.nearest_readable_index([120.0, 120.0, 120.0], None),
            fresh.nearest_readable_index([120.0, 120.0, 120.0], None)
        );
    }
}
