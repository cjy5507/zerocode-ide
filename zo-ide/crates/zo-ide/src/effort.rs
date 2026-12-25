//! 노력(effort) 단계 — 사고 예산과 와이어 `api::EffortLevel` 매핑의 단일 진실.
//!
//! 포팅: forge-code `crates/zo-cli/src/tui/modals/effort_picker.rs` 의 `Effort`
//! 열거형과 그 impl 만 (슬라이더/모달 UI 는 가져오지 않음). 도메인 타입이
//! TUI 모듈에 살고 있었던 것을 엔진 곁으로 옮긴 것이다.

/// Canonical effort level. Single source of truth for the thinking
/// budget, the slash-command preset table ([`crate::tui`] re-exports it
/// for the dispatcher), and the slider stops in `EFFORT_STEPS`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effort {
    /// Extended thinking disabled.
    Off,
    Low,
    Medium,
    High,
    Xhigh,
    Max,
    /// The top tier, one rung above `Max`.
    Ultra,
    /// The level zo recommends, today `xhigh`. Formerly named `Ultracode`;
    /// still accepts `ultracode` as a legacy alias (including in persisted
    /// settings).
    Smart,
}

impl Effort {
    /// Every level in canonical order (`Off` first, `Smart` last).
    /// The slider in `EFFORT_STEPS` skips `Off`.
    pub const ALL: &'static [Effort] = &[
        Effort::Off,
        Effort::Low,
        Effort::Medium,
        Effort::High,
        Effort::Xhigh,
        Effort::Max,
        Effort::Ultra,
        Effort::Smart,
    ];

    /// Thinking-token budget. `0` disables extended thinking.
    #[must_use]
    pub const fn budget(self) -> u32 {
        match self {
            Effort::Off => 0,
            Effort::Low => api::EffortLevel::Low.preset_budget_tokens(),
            Effort::Medium => api::EffortLevel::Medium.preset_budget_tokens(),
            Effort::High => api::EffortLevel::High.preset_budget_tokens(),
            Effort::Xhigh | Effort::Smart => api::EffortLevel::Xhigh.preset_budget_tokens(),
            Effort::Max => api::EffortLevel::Max.preset_budget_tokens(),
            Effort::Ultra => api::EffortLevel::Ultra.preset_budget_tokens(),
        }
    }

    /// The provider-neutral [`api::EffortLevel`] this level sends on the wire, or
    /// `None` for [`Effort::Off`] (no effort control — the backend default
    /// applies). This is the single source of truth for the CLI level → wire
    /// effort mapping, so a headless `ZO_EFFORT=max` reaches Anthropic as
    /// `output_config.effort="max"` and reaches GPT through the model-specific
    /// projection (`max` only on confirmed GPT-5.6 families, otherwise `xhigh`)
    /// instead of being re-derived from a thinking budget and landing a tier low.
    ///
    /// `Smart` is `Xhigh` under its own name.
    #[must_use]
    pub const fn level(self) -> Option<api::EffortLevel> {
        use api::EffortLevel as L;
        match self {
            Effort::Off => None,
            Effort::Low => Some(L::Low),
            Effort::Medium => Some(L::Medium),
            Effort::High => Some(L::High),
            Effort::Xhigh | Effort::Smart => Some(L::Xhigh),
            Effort::Max => Some(L::Max),
            Effort::Ultra => Some(L::Ultra),
        }
    }

    /// Primary name shown in banners and under the slider.
    #[must_use]
    pub const fn canonical(self) -> &'static str {
        match self {
            Effort::Off => "off",
            Effort::Low => "low",
            Effort::Medium => "medium",
            Effort::High => "high",
            Effort::Xhigh => "xhigh",
            Effort::Max => "max",
            Effort::Ultra => "ultra",
            Effort::Smart => "smart",
        }
    }

    /// Accepted aliases (matched case-insensitively at parse time).
    #[must_use]
    pub const fn aliases(self) -> &'static [&'static str] {
        match self {
            Effort::Off => &["none", "disable"],
            Effort::Medium => &["med"],
            // Legacy spellings — `ultra` itself moved to its own level
            // (`Effort::Ultra`) and is deliberately NOT an alias here anymore;
            // `ultracode` MUST keep parsing (persisted settings/scripts) and
            // `smartcode`/`uc` are the new/short spellings for the same preset.
            Effort::Smart => &["smartcode", "ultracode", "uc"],
            Effort::Low | Effort::High | Effort::Xhigh | Effort::Max | Effort::Ultra => &[],
        }
    }

    /// One-line hint for the levels table and the slider.
    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Effort::Off => "no extended thinking",
            Effort::Low => "quick answers, short reasoning",
            Effort::Medium => "balanced reasoning",
            Effort::High => "deep reasoning, longer turns",
            Effort::Xhigh => "extended thinking + bigger budget",
            Effort::Max => "maximum thinking budget",
            Effort::Ultra => "true top-tier reasoning",
            // Deliberately arrow-free: this string is always shown in the
            // full levels table (`format_effort_levels`), including when
            // rendering a status banner for a DIFFERENT level — a "→" here
            // would make any "no arrow" assertion about that banner false
            // regardless of which level is actually active.
            Effort::Smart => "zo's recommended level: xhigh",
        }
    }

    /// Resolve a level from a token (canonical name or alias),
    /// case-insensitively. Returns `None` for unrecognized input.
    #[must_use]
    pub fn from_token(token: &str) -> Option<Effort> {
        Self::ALL.iter().copied().find(|level| {
            token.eq_ignore_ascii_case(level.canonical())
                || level
                    .aliases()
                    .iter()
                    .any(|alias| token.eq_ignore_ascii_case(alias))
        })
    }

    /// The preset that sends `level` — the road back from a wire level to the
    /// ladder's own thinking budget ([`Self::budget`]). The step effort
    /// governor lowers or raises a request's level by a rung, and a legacy
    /// budget model must then spend that rung's budget rather than the turn's.
    /// `None` only for a level no preset sends, which the ladder has none of
    /// today.
    #[must_use]
    pub fn for_level(level: api::EffortLevel) -> Option<Effort> {
        Self::ALL
            .iter()
            .copied()
            .find(|preset| preset.level() == Some(level))
    }
}

/// 와이어 effort 단계의 소문자 라벨(`/effort` 표기·상태 줄).
#[must_use]
pub fn effort_level_label(level: api::EffortLevel) -> &'static str {
    use api::EffortLevel as L;
    match level {
        L::Low => "low",
        L::Medium => "medium",
        L::High => "high",
        L::Xhigh => "xhigh",
        L::Max => "max",
        L::Ultra => "ultra",
    }
}
