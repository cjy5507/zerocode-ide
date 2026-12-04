//! Static effort-tier caret styling and neutral composer border.
//!
//! `Max`, `Ultra`, and `Smart` keep distinct prompt carets (`›`, `»`, `◆`)
//! without obscuring the footer or pulsing the border.

use crate::effort::Effort;

use super::ansi::{Color, Span, Style};

const BORDER_IDLE: (u8, u8, u8) = (128, 128, 128);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EffortTier {
    Max,
    Ultra,
    Smart,
}

impl EffortTier {
    #[must_use]
    pub const fn from_effort(effort: Effort) -> Option<Self> {
        match effort {
            Effort::Max => Some(Self::Max),
            Effort::Ultra => Some(Self::Ultra),
            Effort::Smart => Some(Self::Smart),
            Effort::Off | Effort::Low | Effort::Medium | Effort::High | Effort::Xhigh => None,
        }
    }

    const fn accent(self) -> (u8, u8, u8) {
        match self {
            // Codex dark-background hues from `EffortTier::hues`.
            Self::Max => (255, 178, 66),
            Self::Ultra => (186, 130, 255),
            // ZeroCode-only Smart extension: distinct from both static pins.
            Self::Smart => (80, 210, 190),
        }
    }

    /// tier 의 마커 **글자 하나** — codex `EffortTier::prompt_glyph`
    /// (`bottom_pane/effort_ignition.rs`: `Max => "›"`, `Ultra => "»"`).
    /// 뒤의 빈칸은 여기 없다: 그것은 스타일 없는 별개 스팬이다
    /// (`super::composer::CARET_GAP`).
    const fn caret(self) -> &'static str {
        match self {
            Self::Max => "›",
            Self::Ultra => "»",
            Self::Smart => "◆",
        }
    }

    #[must_use]
    pub fn caret_span(self) -> Span {
        let (red, green, blue) = self.accent();
        Span::new(
            self.caret(),
            Style::new().bold().fg(Color::Rgb(red, green, blue)),
        )
    }
}

#[must_use]
pub fn idle_border_style() -> Style {
    Style::new().fg(Color::Rgb(BORDER_IDLE.0, BORDER_IDLE.1, BORDER_IDLE.2))
}

#[cfg(test)]
mod tests {
    use super::{idle_border_style, EffortTier};
    use crate::effort::Effort;
    use crate::tui::ansi::Color;

    #[test]
    fn from_effort_maps_only_elevated_and_smart_tiers() {
        assert_eq!(EffortTier::from_effort(Effort::High), None);
        assert_eq!(EffortTier::from_effort(Effort::Max), Some(EffortTier::Max));
        assert_eq!(EffortTier::from_effort(Effort::Ultra), Some(EffortTier::Ultra));
        assert_eq!(EffortTier::from_effort(Effort::Smart), Some(EffortTier::Smart));
    }

    #[test]
    fn caret_spans_and_idle_border_keep_their_fixed_styles() {
        let max = EffortTier::Max.caret_span();
        assert_eq!(max.text, "›");
        assert!(max.style.bold);
        assert_eq!(max.style.fg, Some(Color::Rgb(255, 178, 66)));

        let smart = EffortTier::Smart.caret_span();
        assert_eq!(smart.text, "◆");
        assert_eq!(smart.style.fg, Some(Color::Rgb(80, 210, 190)));

        assert_eq!(idle_border_style().fg, Some(Color::Rgb(128, 128, 128)));
    }
}
