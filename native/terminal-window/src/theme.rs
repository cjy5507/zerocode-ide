//! The terminal's look, as the page computed it: palette, ink, ground, face
//! and cell. It is the `look` the shell says first (`native_screen.rs`), in
//! the shape stage 0's `dom-replay.mjs` wrote as `dom-theme.json`; stage 0's
//! parser (`phase0-gpui/theme.rs`), kept, with the page's legibility lift
//! (`legibility.rs`) between the asked ink and the painted one.

use gpui::{Hsla, Rgba};
use serde_json::Value;
use zerocode_pty::{CellStyle, Color};

use crate::legibility::{Asked, Legibility, Rgb};

/// Bounds on theme metrics so malformed values never produce zero, negative,
/// non-finite, or absurdly large window dimensions.
pub const MIN_FONT_SIZE: f32 = 1.0;
pub const MAX_FONT_SIZE: f32 = 256.0;
pub const MIN_CELL_SIZE: f32 = 1.0;
pub const MAX_CELL_SIZE: f32 = 512.0;

#[derive(Debug, Clone)]
pub struct Theme {
    pub palette: Vec<Rgba>,
    pub fg: Rgba,
    pub bg: Rgba,
    pub cursor: Rgba,
    /// The families the page asked for, first choice first.
    pub families: Vec<String>,
    pub font_size: f32,
    pub weight: f32,
    pub bold_weight: f32,
    pub dim_ink: f32,
    pub cell_width: f32,
    pub cell_height: f32,
    channels: Channels,
    lift: Legibility,
}

/// The colours the lift reads, 0–255 a channel, as the page parsed them.
#[derive(Debug, Clone)]
struct Channels {
    palette: Vec<Rgb>,
    fg: Rgb,
    bg: Rgb,
}

impl Channels {
    fn of(&self, asked: Asked) -> Rgb {
        match asked {
            Asked::Palette(index) => self.palette[usize::from(index)],
            Asked::Rgb([r, g, b]) => [f64::from(r), f64::from(g), f64::from(b)],
            Asked::Fg => self.fg,
            Asked::BgSolid => self.bg,
        }
    }
}

/// `rgb(1, 2, 3)` or `rgba(1, 2, 3, 0.5)`, as `getComputedStyle` writes them:
/// the three channels 0–255 and the alpha.
fn css_channels(text: &str) -> Result<[f64; 4], String> {
    let inner = text
        .trim()
        .strip_prefix("rgba(")
        .or_else(|| text.trim().strip_prefix("rgb("))
        .and_then(|rest| rest.strip_suffix(')'))
        .ok_or_else(|| format!("not an rgb() colour: {text}"))?;
    let parts: Vec<f64> = inner
        .split([',', ' ', '/'])
        .filter(|part| !part.is_empty())
        .map(|part| {
            let parsed = part
                .parse::<f64>()
                .map_err(|error| format!("{text}: {error}"))?;
            if !parsed.is_finite() {
                return Err(format!("{text}: non-finite colour channel"));
            }
            Ok(parsed)
        })
        .collect::<Result<_, _>>()?;
    let at = |i: usize, or: f64| parts.get(i).copied().unwrap_or(or);
    Ok([at(0, 0.0), at(1, 0.0), at(2, 0.0), at(3, 1.0)])
}

fn rgba([r, g, b, a]: [f64; 4]) -> Rgba {
    Rgba {
        r: (r / 255.0) as f32,
        g: (g / 255.0) as f32,
        b: (b / 255.0) as f32,
        a: a as f32,
    }
}

fn rgb_of(channels: Rgb) -> Rgba {
    let [r, g, b] = channels;
    rgba([r, g, b, 1.0])
}

fn color(value: &Value, what: &str) -> Result<[f64; 4], String> {
    css_channels(
        value
            .as_str()
            .ok_or_else(|| format!("{what} is not text"))?,
    )
}

fn css_px(value: &Value, what: &str) -> Result<f32, String> {
    let text = value
        .as_str()
        .ok_or_else(|| format!("{what} is not text"))?;
    text.trim()
        .trim_end_matches("px")
        .parse::<f32>()
        .map_err(|error| format!("{what} {text}: {error}"))
}

fn number(value: &Value, what: &str) -> Result<f32, String> {
    value
        .as_f64()
        .map(|number| number as f32)
        .ok_or_else(|| format!("{what} is not a number"))
}

fn bounded_metric(value: f32, min: f32, max: f32, what: &str) -> Result<f32, String> {
    if !value.is_finite() || !(min..=max).contains(&value) {
        return Err(format!("{what} {value} is outside {min}..={max}"));
    }
    Ok(value)
}

/// A CSS `font-family` list, its quotes taken off.
fn families(list: &str) -> Vec<String> {
    list.split(',')
        .map(|family| family.trim().trim_matches(['"', '\'']).to_string())
        .filter(|family| !family.is_empty())
        .collect()
}

impl Theme {
    pub fn from_look(json: &Value) -> Result<Self, String> {
        let palette = json["palette"]
            .as_array()
            .ok_or("the look has no palette")?
            .iter()
            .map(|entry| color(entry, "a palette colour"))
            .collect::<Result<Vec<_>, _>>()?;
        if palette.len() != 256 {
            return Err(format!(
                "the palette holds {} colours, not 256",
                palette.len()
            ));
        }
        let fg = color(&json["fg"], "fg")?;
        let bg = color(&json["bgSolid"], "bgSolid")?;
        let three = |[r, g, b, _]: [f64; 4]| [r, g, b];
        let channels = Channels {
            palette: palette.iter().copied().map(three).collect(),
            fg: three(fg),
            bg: three(bg),
        };
        // The screen's ground at the root is `--term-screen-bg`, which `.term`
        // binds `--term-bg-solid` to (shell.css 15906).
        let lift = Legibility::new(channels.palette.clone(), Some(channels.bg));
        Ok(Self {
            palette: palette.into_iter().map(rgba).collect(),
            fg: rgba(fg),
            bg: rgba(bg),
            cursor: rgba(color(&json["cursor"], "cursor")?),
            families: families(json["font"]["family"].as_str().unwrap_or_default()),
            font_size: bounded_metric(
                css_px(&json["font"]["size"], "font size")?,
                MIN_FONT_SIZE,
                MAX_FONT_SIZE,
                "font size",
            )?,
            weight: json["font"]["weight"]
                .as_str()
                .and_then(|weight| weight.parse::<f32>().ok())
                .filter(|weight| weight.is_finite() && (1.0..=1000.0).contains(weight))
                .unwrap_or(400.0),
            bold_weight: json["boldWeight"]
                .as_str()
                .and_then(|weight| weight.parse::<f32>().ok())
                .filter(|weight| weight.is_finite() && (1.0..=1000.0).contains(weight))
                .unwrap_or(700.0),
            dim_ink: json["dimInk"]
                .as_str()
                .and_then(|ink| {
                    let ink = ink.trim();
                    ink.strip_suffix('%')
                        .and_then(|percent| percent.trim().parse::<f32>().ok())
                        .map(|percent| percent / 100.0)
                        .or_else(|| ink.parse::<f32>().ok())
                })
                .filter(|ink| ink.is_finite() && (0.0..=1.0).contains(ink))
                .unwrap_or(0.5),
            cell_width: bounded_metric(
                number(&json["cell"]["width"], "cell width")?,
                MIN_CELL_SIZE,
                MAX_CELL_SIZE,
                "cell width",
            )?,
            cell_height: bounded_metric(
                number(&json["cell"]["height"], "cell height")?,
                MIN_CELL_SIZE,
                MAX_CELL_SIZE,
                "cell height",
            )?,
            channels,
            lift,
        })
    }

    /// `cssColor(spec, fallback)`: what a run asks for.
    fn asked(color: Color, fallback: Option<Asked>) -> Option<Asked> {
        match color {
            Color::Default => fallback,
            Color::Indexed(index) => Some(Asked::Palette(index)),
            Color::Rgb(r, g, b) => Some(Asked::Rgb([r, g, b])),
        }
    }

    /// The ink and ground one cell is painted with, by the page's rules
    /// (`runsOf`, ui/shell-term.js): reverse swaps the two first, then bold
    /// lifts an ink from the low half of the 16-colour palette into its bright
    /// twin, then the lift makes the ink readable on the ground, and dim keeps
    /// `dim_ink` of it. The flag says the lift changed the ink.
    pub fn paint(&mut self, style: &CellStyle) -> (Rgba, Option<Rgba>, bool) {
        let (mut fg_spec, mut bg_spec) = (style.fg, style.bg);
        let (mut fg_fall, mut bg_fall) = (Asked::Fg, None);
        if style.reverse {
            std::mem::swap(&mut fg_spec, &mut bg_spec);
            fg_fall = Asked::BgSolid;
            bg_fall = Some(Asked::Fg);
        }
        if style.bold
            && let Color::Indexed(index) = fg_spec
            && index < 8
        {
            fg_spec = Color::Indexed(index + 8);
        }
        let bg_asked = Self::asked(bg_spec, bg_fall);
        let fg_asked = Self::asked(fg_spec, Some(fg_fall)).unwrap_or(fg_fall);
        let Self { lift, channels, .. } = self;
        let (ink, lifted) = lift.ink(fg_asked, bg_asked, |asked| channels.of(asked));
        let mut fg = rgb_of(ink);
        if style.dim {
            fg.a *= self.dim_ink;
        }
        let bg = bg_asked.map(|asked| rgb_of(self.channels.of(asked)));
        (fg, bg, lifted)
    }
}

pub fn hsla(color: Rgba) -> Hsla {
    Hsla::from(color)
}

/// `#rrggbbaa`, for the record a capture writes.
pub fn hex(color: Rgba) -> String {
    let byte = |channel: f32| (channel.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!(
        "#{:02x}{:02x}{:02x}{:02x}",
        byte(color.r),
        byte(color.g),
        byte(color.b),
        byte(color.a)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computed_colours_parse_in_both_spellings() {
        let red = rgba(css_channels("rgb(204, 102, 102)").unwrap());
        assert!((red.r - 0.8).abs() < 0.01 && (red.g - 0.4).abs() < 0.01);
        let half = rgba(css_channels("rgba(0, 0, 0, 0.5)").unwrap());
        assert!((half.a - 0.5).abs() < 0.001);
        let spaced = rgba(css_channels("rgb(1 2 3)").unwrap());
        assert!((spaced.b - 3.0 / 255.0).abs() < 0.001);
        assert!(css_channels("red").is_err());
    }

    #[test]
    fn a_font_family_list_loses_its_quotes() {
        assert_eq!(
            families(r#""SF Mono", SFMono-Regular, ui-monospace, 'Cascadia Code'"#),
            ["SF Mono", "SFMono-Regular", "ui-monospace", "Cascadia Code"]
        );
    }

    #[test]
    fn theme_rejects_non_positive_non_finite_and_oversized_metrics() {
        let valid: Value =
            serde_json::from_str(include_str!("../tests/fixtures/dom-theme.json")).unwrap();
        assert!(Theme::from_look(&valid).is_ok());

        type Mutate = fn(&mut Value);
        let cases: &[(&str, Mutate)] = &[
            ("zero cell width", |v| v["cell"]["width"] = 0.0.into()),
            ("negative cell height", |v| {
                v["cell"]["height"] = (-4.0).into()
            }),
            ("oversized cell width", |v| {
                v["cell"]["width"] = 1000.0.into()
            }),
            ("oversized cell height", |v| {
                v["cell"]["height"] = 1000.0.into()
            }),
            ("zero font size", |v| v["font"]["size"] = "0px".into()),
            ("negative font size", |v| v["font"]["size"] = "-14px".into()),
            ("NaN font size", |v| v["font"]["size"] = "NaNpx".into()),
            ("infinite font size", |v| v["font"]["size"] = "infpx".into()),
            ("oversized font size", |v| {
                v["font"]["size"] = "9999px".into()
            }),
            ("NaN colour channel", |v| v["fg"] = "rgb(NaN, 0, 0)".into()),
        ];
        for (label, mutate) in cases {
            let mut look = valid.clone();
            mutate(&mut look);
            assert!(Theme::from_look(&look).is_err(), "{label} must be rejected");
        }
    }
}
