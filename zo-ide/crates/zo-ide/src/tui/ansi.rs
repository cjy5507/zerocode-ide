//! 스타일 있는 텍스트 모델과 SGR 방출.
//!
//! ratatui 를 쓰지 않는다. codex 가 `Line`/`Span`/`Style` 로 표현하는 것을 이
//! 파일이 최소한으로 되풀이하고, 그 표현을 터미널 바이트로 옮긴다. 값 타입이
//! 작고 순수해서 캡처 기반 바이트 테스트가 painter 를 통과하지 않고도
//! 스타일 규칙 하나를 핀할 수 있다.
//!
//! 방출 규율은 codex `insert_history.rs::write_spans` + `ModifierDiff::queue`
//! **그대로**다. 스팬마다 (1) 속성 차분을 끄는 것부터 켜는 것 순서로,
//! (2) 그 다음 색을 `SetColors` 한 방에 낸다. `ESC[0m` 되감기는 없다 — 줄
//! 끝에서만 한 번 나간다([`LINE_TAIL`]).
//!
//! 그 차분에는 눈에 띄는 지문 하나가 있다: bold 를 끄는데 새 스타일이 dim 이면
//! `ESC[22m ESC[2m` 을 내고, 이어지는 "dim 을 켠다" 가 `ESC[2m` 을 **한 번 더**
//! 낸다. 캡처의 부팅 카드 제목줄이 바로 그 모양이다 —
//! `ESC[2m│ >_ ESC[22mESC[1mOpenAI CodexESC[22mESC[2mESC[2m (v0.149.1)`
//! (`docs/captures/codex-tui-v0.149.1-boot-trust.bin`, 히스토리 2행). 원본의
//! 군더더기지만 바이트가 기준이므로 그대로 복제한다.

use std::fmt::Write as _;
use std::sync::Arc;

use unicode_width::UnicodeWidthStr;

use super::ground::{self, Ground};
use super::palette::{self, ColorLevel, TerminalPalette};

/// Semantic colour roles carried to `Style::resolved_for` so the active theme
/// and measured background decide the final ink right before emitting SGR.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    Code,
    Link,
    Heading,
    Caret,
    Model,
    Cwd,
    Warning,
}

impl Role {
    /// This role's fixed colour in the default `terminal` theme. The screen
    /// writes [`Self::terminal_ink`], which keeps it outside the window.
    #[must_use]
    pub const fn terminal_color(self) -> Color {
        match self {
            Self::Code | Self::Link => Color::CYAN,
            Self::Heading => Color::Rgb(249, 226, 175),
            Self::Caret => Color::Rgb(255, 178, 66),
            Self::Model => Color::Rgb(246, 226, 183),
            Self::Cwd => Color::Rgb(171, 223, 167),
            Self::Warning => Color::Rgb(196, 167, 103),
        }
    }

    /// This role's colour in the default `terminal` theme — every road from a
    /// role to a terminal colour takes it ([`Self::terminal_ink_in`]). `None`
    /// is the terminal's own ink (`39`).
    #[must_use]
    pub fn terminal_ink(self) -> Option<Color> {
        self.terminal_ink_in(super::palette::window_lifts_slot_colours())
    }

    /// This role's colour under `terminal`, in the ZeroCode window (`window`)
    /// or another terminal; `None` is the terminal's own ink. Inline code is
    /// the blue slot: a theme's own inline-code colour, else its blue, which is
    /// also where the window puts Claude Code's inline code — a slot, so a
    /// change of the terminal's theme recolours it in place, and not the cyan
    /// of links. In the window the heading, the caret, the model's name and
    /// the folder take the window's own ink, as its body text does, and a
    /// warning the slot of `⚠` and `Full Access`: a change of the window's
    /// theme reaches them, and on screen a slot keeps one meaning — the
    /// footer's mode marks (`Full Access`, `Plan mode`, a goal, a loop) are
    /// the only colour beside the model and the folder, and the heading and
    /// the caret are told by their weight, never by the colour of a caution.
    /// Another terminal keeps their fixed colours.
    #[must_use]
    pub const fn terminal_ink_in(self, window: bool) -> Option<Color> {
        match self {
            Self::Code => Some(Color::BLUE),
            Self::Heading | Self::Caret | Self::Model | Self::Cwd if window => None,
            Self::Warning if window => Some(super::palette::NOTICE_WARN),
            other => Some(other.terminal_color()),
        }
    }
}

/// 전경색. 30번대 기본색·256색·트루컬러 셋 다 캡처에 나온다
/// (`ESC[38;5;6m` 은 부팅 카드의 `/model`, `ESC[38;2;…m` 은 shimmer·푸터).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Color {
    /// 30~37 기본색.
    Base(u8),
    /// 90~97 밝은 기본색. ratatui의 `Light*` 어휘와 같은 SGR이다.
    BrightBase(u8),
    /// `ESC[38;5;<n>m`.
    Indexed(u8),
    /// `ESC[38;2;<r>;<g>;<b>m`.
    Rgb(u8, u8, u8),
    /// A semantic role resolved in `Style::resolved_for_level`.
    Role(Role),
}

/// Append an unsigned byte as ASCII decimal without `fmt::Write` overhead.
#[inline]
pub(super) fn push_u8(out: &mut String, n: u8) {
    if n >= 100 {
        out.push((b'0' + n / 100) as char);
        out.push((b'0' + (n / 10) % 10) as char);
        out.push((b'0' + n % 10) as char);
    } else if n >= 10 {
        out.push((b'0' + n / 10) as char);
        out.push((b'0' + n % 10) as char);
    } else {
        out.push((b'0' + n) as char);
    }
}

/// Append a `usize` as ASCII decimal without `fmt::Write` overhead.
#[inline]
pub(super) fn push_usize(out: &mut String, mut n: usize) {
    if n < 10 {
        out.push((b'0' + u8::try_from(n).unwrap_or(0)) as char);
        return;
    }
    let mut buf = [0u8; 20];
    let mut len = 0usize;
    while n > 0 {
        buf[len] = b'0' + u8::try_from(n % 10).unwrap_or(0);
        n /= 10;
        len += 1;
    }
    while len > 0 {
        len -= 1;
        out.push(buf[len] as char);
    }
}

impl Color {
    pub const RED: Self = Self::Base(1);
    pub const GREEN: Self = Self::Base(2);
    pub const YELLOW: Self = Self::Base(3);
    pub const BLUE: Self = Self::Base(4);
    pub const MAGENTA: Self = Self::Base(5);
    pub const CYAN: Self = Self::Base(6);
    pub const LIGHT_BLUE: Self = Self::BrightBase(4);

    /// 이 색의 SGR **파라미터**만. codex 는 전경·배경을 `SetColors` 하나로
    /// 묶어 `ESC[<fg>;<bg>m` 을 내므로(crossterm `SetColors::write_ansi` 의
    /// "one command resulted in about 20% more FPS" 주석) 색 하나가 완결된
    /// 이스케이프를 만들지 않는다.
    fn params(self, out: &mut String) {
        match self {
            Self::Base(index) => push_u8(out, 30 + index),
            Self::BrightBase(index) => push_u8(out, 90 + index),
            Self::Indexed(index) => {
                out.push_str("38;5;");
                push_u8(out, index);
            }
            Self::Rgb(r, g, b) => {
                out.push_str("38;2;");
                push_u8(out, r);
                out.push(';');
                push_u8(out, g);
                out.push(';');
                push_u8(out, b);
            }
            Self::Role(role) => match role.terminal_ink() {
                Some(color) => color.params(out),
                None => out.push_str("39"),
            },
        }
    }

    /// The same color as a background parameter — every foreground base
    /// shifted by ten, which is the whole of the SGR rule (30→40, 38→48).
    fn background_params(self, out: &mut String) {
        match self {
            Self::Base(index) => push_u8(out, 40 + index),
            Self::BrightBase(index) => push_u8(out, 100 + index),
            Self::Indexed(index) => {
                out.push_str("48;5;");
                push_u8(out, index);
            }
            Self::Rgb(r, g, b) => {
                out.push_str("48;2;");
                push_u8(out, r);
                out.push(';');
                push_u8(out, g);
                out.push(';');
                push_u8(out, b);
            }
            Self::Role(role) => match role.terminal_ink() {
                Some(color) => color.background_params(out),
                None => out.push_str("49"),
            },
        }
    }
}

/// 한 스팬의 표시 속성. 캡처에 나오는 것만 있다(90번대 없음).
///
/// 불리언이 넷인 건 SGR 속성이 넷이기 때문이다 — 묶어 봐야 비트필드 이름을
/// 새로 지어야 하고, 그러면 `Style::new().bold().dim()` 이 읽히지 않는다.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Style {
    pub fg: Option<Color>,
    /// Background. `None` is the terminal's own — the only value the screen
    /// had until diffs needed a tinted line, so every existing pin still
    /// renders `;49m`.
    pub bg: Option<Color>,
    pub bold: bool,
    pub dim: bool,
    /// Keeps SGR 2 (`\x1b[2m`) even when the marks look resolves dim spans
    /// to measured RGB ink, so the window can still read `cell.style.dim`.
    pub sgr_dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    /// SGR reverse video uses the terminal background as the selection ink.
    pub reverse: bool,
}

impl Style {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            fg: None,
            bg: None,
            bold: false,
            dim: false,
            sgr_dim: false,
            italic: false,
            underline: false,
            strike: false,
            reverse: false,
        }
    }

    #[must_use]
    pub const fn fg(mut self, color: Color) -> Self {
        self.fg = Some(color);
        self
    }

    #[must_use]
    pub const fn bg(mut self, color: Color) -> Self {
        self.bg = Some(color);
        self
    }

    #[must_use]
    pub const fn bold(mut self) -> Self {
        self.bold = true;
        self
    }

    #[must_use]
    pub const fn dim(mut self) -> Self {
        self.dim = true;
        self
    }

    /// Marks the span as dim while requiring SGR 2 (`\x1b[2m`) instead of
    /// measured secondary RGB ink.
    #[must_use]
    pub const fn sgr_dim(mut self) -> Self {
        self.dim = true;
        self.sgr_dim = true;
        self
    }

    #[must_use]
    pub const fn italic(mut self) -> Self {
        self.italic = true;
        self
    }

    #[must_use]
    pub const fn underline(mut self) -> Self {
        self.underline = true;
        self
    }

    #[must_use]
    pub const fn strike(mut self) -> Self {
        self.strike = true;
        self
    }

    #[must_use]
    pub const fn reversed(mut self) -> Self {
        self.reverse = true;
        self
    }

    fn resolved_for_level(mut self, ground: Ground, color_level: ColorLevel) -> Self {
        let keep_sgr_dim = self.sgr_dim;
        self.sgr_dim = false;
        let use_named_theme = !super::theme::is_terminal() && color_level != ColorLevel::Ansi16;
        if !use_named_theme {
            self.fg = self.fg.and_then(lower_role_to_terminal);
            self.bg = self.bg.and_then(lower_role_to_terminal);
            match ground {
                Ground::Measured(palette) => self.resolve_terminal_palette(palette, keep_sgr_dim),
                Ground::Lightness { light } => self.resolve_terminal_lightness(light),
                Ground::Unknown => {}
            }
            return self;
        }
        self.resolve_named_theme(ground, color_level, keep_sgr_dim);
        self
    }

    /// On a ground only known to be light, the `terminal` theme's roles take
    /// their light-ground colours; on one known to be dark they stay. Nothing
    /// is measured against the ground and nothing is lowered to the depth —
    /// that takes the ground's own colours.
    fn resolve_terminal_lightness(&mut self, light: bool) {
        if light {
            self.fg = self.fg.map(palette::light_ground_color);
            self.bg = self.bg.map(palette::light_ground_color);
        }
    }

    fn resolve_terminal_palette(&mut self, palette: TerminalPalette, keep_sgr_dim: bool) {
        self.resolve_terminal_fg(palette, keep_sgr_dim);
        self.bg = self.bg.and_then(|color| palette.resolve(color));
    }

    fn resolve_terminal_fg(&mut self, palette: TerminalPalette, keep_sgr_dim: bool) {
        let explicit_bg = explicit_rgb(self.bg);
        let marks_truecolor = !keep_sgr_dim && palette.color_level() != ColorLevel::Ansi16;
        if marks_truecolor {
            if self.dim && self.fg.is_none() {
                let ink = match explicit_bg {
                    Some(bg) => palette.secondary_foreground(bg),
                    None => palette::secondary_foreground_cached(palette),
                };
                self.dim = false;
                self.fg = Some(Color::Rgb(ink.0, ink.1, ink.2));
            } else if let Some(slot) = self.fg.and_then(ansi16_slot) {
                if let Some(ink) =
                    palette::resolved_ansi16_ink(palette, slot, self.dim, explicit_bg)
                {
                    self.dim = false;
                    self.fg = Some(Color::Rgb(ink.0, ink.1, ink.2));
                }
            }
        }
        self.fg = self.fg.and_then(|color| palette.resolve(color));
    }

    fn resolve_named_theme(&mut self, ground: Ground, color_level: ColorLevel, keep_sgr_dim: bool) {
        let raw_bg = explicit_rgb(self.bg);
        let dimmed = self.dim && !keep_sgr_dim;
        let palette = ground.palette();
        match self.fg {
            None => {
                if let Some(palette) = palette {
                    self.resolve_terminal_fg(palette, keep_sgr_dim);
                }
            }
            Some(fg) => {
                let theme_rgb = super::theme::with_active(|theme| match fg {
                    Color::Role(role) => theme.role_color(role),
                    other => ansi16_slot(other).and_then(|slot| theme.ansi_slot(slot)),
                });
                if let Some(rgb) = theme_rgb {
                    let resolved_rgb = match ground {
                        Ground::Measured(palette) => {
                            let bg = raw_bg.unwrap_or(palette.background());
                            if dimmed {
                                self.dim = false;
                            }
                            palette::fit_text_contrast_cached(palette, rgb, bg, dimmed)
                        }
                        // Only the lightness: the colour keeps the floor on the
                        // stand-in ground, or on the span's own. A dim span
                        // stays SGR 2 — no ground to blend it toward.
                        Ground::Lightness { light } => ground::fit_without_body_ink(
                            rgb,
                            raw_bg.unwrap_or(ground::stand_in(light)),
                        ),
                        Ground::Unknown => rgb,
                    };
                    self.fg = Some(Color::Rgb(resolved_rgb.0, resolved_rgb.1, resolved_rgb.2));
                } else {
                    self.fg = lower_role_to_terminal(fg);
                    match ground {
                        Ground::Measured(palette) => {
                            // Keep literal RGB (like syntax ink) until the contrast-aware
                            // conversion below; terminal slots still use their own rules.
                            if color_level != ColorLevel::Ansi256 || explicit_rgb(self.fg).is_none() {
                                self.resolve_terminal_fg(palette, keep_sgr_dim);
                            }
                        }
                        // A role this theme has no colour for is drawn as
                        // `terminal` draws it.
                        Ground::Lightness { light: true } => {
                            self.fg = self.fg.map(palette::light_ground_color);
                        }
                        Ground::Lightness { light: false } | Ground::Unknown => {}
                    }
                }
            }
        }
        if let Some(Color::Role(role)) = self.bg {
            self.bg = super::theme::with_active(|theme| theme.role_color(role))
                .map_or_else(|| role.terminal_ink(), |(r, g, b)| Some(Color::Rgb(r, g, b)));
        }
        if let Some(palette) = palette {
            self.bg = self.bg.and_then(|color| palette.resolve_depth(color));
        } else if color_level == ColorLevel::Ansi256 {
            if let Some(rgb) = explicit_rgb(self.bg) {
                self.bg = Some(Color::Indexed(palette::nearest_xterm_index(rgb)));
            }
        }
        if color_level == ColorLevel::Ansi256 {
            if let Some(mut rgb) = explicit_rgb(self.fg) {
                // An explicit band may itself round to a different xterm colour.
                let explicit_bg = match self.bg {
                    Some(Color::Indexed(index @ 16..=255)) => Some(palette::xterm_rgb(index)),
                    _ => explicit_rgb(self.bg),
                };
                let index = match ground {
                    Ground::Measured(palette) => {
                        let bg = explicit_bg.unwrap_or(palette.background());
                        let floor = if dimmed {
                            if self.dim {
                                rgb = palette::fit_text_contrast_cached(palette, rgb, bg, true);
                                self.dim = false;
                            }
                            palette.text_contrast_floor(bg)
                        } else {
                            palette.primary_contrast_floor(bg)
                        };
                        palette::nearest_readable_xterm_index(rgb, bg, floor)
                    }
                    Ground::Lightness { light } => palette::nearest_readable_xterm_index(
                        rgb,
                        explicit_bg.unwrap_or(ground::stand_in(light)),
                        palette::MIN_SECONDARY_CONTRAST,
                    ),
                    Ground::Unknown => palette::nearest_xterm_index(rgb),
                };
                self.fg = Some(Color::Indexed(index));
            }
        }
    }

    /// This span's style on a row whose style is `line`: the row's colours
    /// and attributes laid over the span's — codex's merge, so the escapes
    /// carry the row's background — except that a background the span set
    /// for itself stands. That is a changed word on a changed row's band.
    #[must_use]
    pub fn on_line(self, line: Self) -> Self {
        let mut merged = self.patch(line);
        if self.bg.is_some() {
            merged.bg = self.bg;
        }
        merged
    }

    /// `other` 의 켜진 속성·색을 덮어씌운다 (ratatui `patch` 대응).
    #[must_use]
    pub fn patch(mut self, other: Self) -> Self {
        if other.fg.is_some() {
            self.fg = other.fg;
        }
        if other.bg.is_some() {
            self.bg = other.bg;
        }
        self.bold |= other.bold;
        self.dim |= other.dim;
        self.sgr_dim |= other.sgr_dim;
        self.italic |= other.italic;
        self.underline |= other.underline;
        self.strike |= other.strike;
        self.reverse |= other.reverse;
        self
    }

}

/// `color` with a role lowered to its `terminal` colour; `None` where the role
/// takes the terminal's own ink ([`Role::terminal_ink`]).
fn lower_role_to_terminal(color: Color) -> Option<Color> {
    match color {
        Color::Role(role) => role.terminal_ink(),
        other => Some(other),
    }
}

const fn explicit_rgb(color: Option<Color>) -> Option<(u8, u8, u8)> {
    match color {
        Some(Color::Rgb(red, green, blue)) => Some((red, green, blue)),
        _ => None,
    }
}

const fn ansi16_slot(color: Color) -> Option<u8> {
    match color {
        Color::Base(index) if index < 8 => Some(index),
        Color::BrightBase(index) if index < 8 => Some(index + 8),
        Color::Indexed(index) if index < 16 => Some(index),
        _ => None,
    }
}

/// 창이 여는 주소의 머리. 이 밖의 목적지 — `javascript:`, `data:`, 앱 전용
/// 스킴, 상대 경로 — 는 링크가 되지 않고 이름표만 그려진다.
const HYPERLINK_SCHEMES: [&str; 3] = ["http://", "https://", "file://"];

/// OSC 8 의 머리. 주소와 [`HYPERLINK_END`] 가 뒤따르면 링크가 열리고, 주소
/// 없이 바로 [`HYPERLINK_END`] 가 오면 닫힌다.
const HYPERLINK_START: &str = "\u{1b}]8;;";

/// OSC 8 을 끝내는 문자열 종결자(ST).
const HYPERLINK_END: &str = "\u{1b}\\";

/// 검사를 마친 링크 주소. 터미널로 나가는 이스케이프 안에 그대로 들어가므로
/// [`Hyperlink::checked`] 와 정해진 주소만 만드는 [`Hyperlink::run_row`] 말고는
/// 만들 길이 없다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hyperlink(Arc<str>);

impl Hyperlink {
    /// 마크다운 링크의 목적지를 터미널에 쓸 주소로. `http://`·`https://`·`file://` 로
    /// 시작하는 절대 주소만 받고, ASCII 밖의 바이트와 공백은 퍼센트 인코딩한다.
    /// 제어 바이트(ESC·BEL 같은)가 하나라도 있으면 링크가 아니다.
    #[must_use]
    pub fn checked(destination: &str) -> Option<Self> {
        if !HYPERLINK_SCHEMES.iter().any(|scheme| destination.starts_with(scheme)) {
            return None;
        }
        let mut address = String::with_capacity(destination.len());
        for byte in destination.bytes() {
            if byte == b' ' || !byte.is_ascii() {
                let _ = write!(address, "%{byte:02X}");
            } else if byte.is_ascii_graphic() {
                address.push(char::from(byte));
            } else {
                return None;
            }
        }
        Some(Self(Arc::from(address)))
    }

    /// The link a row of the run list under the prompt carries, `id` the
    /// row's helper or shell (t-167212). The window answers a click on it by
    /// asking this zo, over its channel, to open that row, and types nothing
    /// into the pane (`zerocode_core::run_link`). An id of any other shape
    /// has none, and [`Self::checked`] never makes one.
    #[must_use]
    pub fn run_row(id: &str) -> Option<Self> {
        zerocode_core::run_link::is_run_id(id)
            .then(|| Self(Arc::from(format!("{}{id}", zerocode_core::run_link::SCHEME))))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// 한 스팬 — 같은 스타일의 연속 텍스트.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub style: Style,
    /// 이 글이 가리키는 주소 — [`write_spans`] 가 OSC 8 로 감싼다.
    pub link: Option<Hyperlink>,
}

impl Span {
    #[must_use]
    pub fn new(text: impl Into<String>, style: Style) -> Self {
        Self {
            text: text.into(),
            style,
            link: None,
        }
    }

    /// 같은 글이 `link` 를 가리킨다.
    #[must_use]
    pub fn linked(mut self, link: Option<Hyperlink>) -> Self {
        self.link = link;
        self
    }

    #[must_use]
    pub fn raw(text: impl Into<String>) -> Self {
        Self::new(text, Style::new())
    }

    #[must_use]
    pub fn dim(text: impl Into<String>) -> Self {
        Self::new(text, Style::new().dim())
    }

    #[must_use]
    pub fn bold(text: impl Into<String>) -> Self {
        Self::new(text, Style::new().bold())
    }

    #[must_use]
    pub fn width(&self) -> usize {
        UnicodeWidthStr::width(self.text.as_str())
    }
}

/// 한 줄 — 스팬의 나열과 **줄 자체의 스타일**.
///
/// [`Line::style`] 은 ratatui `Line::style` 자리다. codex `insert_history.rs`
/// 가 행을 쓸 때 두 군데서 쓴다: (1) 행 머리의 `SetColors` 가 스팬이 아니라
/// **줄**의 색을 낸다(`ESC[38;2;…;49m ESC[K`), (2) 스팬마다
/// `s.style.patch(line.style)` 로 줄 스타일을 접어 넣는다 — "Merge line-level
/// style into each span so that ANSI colors reflect line styles (e.g.
/// blockquotes with green fg)". 표 헤더 행이 그 두 규칙의 실측이다
/// (`docs/captures/codex-tui-v0.149.1-table.bin`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools, reason = "each flag says one thing about how the row is laid out, not a state")]
pub struct Line {
    pub spans: Vec<Span>,
    /// 줄 전체에 깔리는 스타일 — 스팬 스타일이 이것을 `patch` 한다.
    pub style: Style,
    /// The indent a wrapped continuation row of this line starts with — the
    /// list or quote prefix the line sits under, so a long item wraps under
    /// its own text rather than under its marker (codex's `subsequent_indent`).
    /// `None` wraps flush left. Not shown, not counted in [`Self::width`].
    pub continuation: Option<Span>,
    /// The logical line this row was wrapped from, when it is a wrapped row
    /// of a longer line — carrying the cell prefix and its own
    /// [`Self::continuation`], so a rebuild at another width re-wraps the
    /// line instead of reprinting rows cut for the old one. `None` for a
    /// line that is its own row.
    pub origin: Option<std::sync::Arc<Line>>,
    /// A completed turn refits its facts on resize instead of wrapping or
    /// truncating the actions it happened to show at the previous width.
    pub turn_end: Option<Arc<super::turns::EndLine>>,
    /// A row of a code block. With `codeBlocksFlush` a cell draws it from
    /// column 0, without the cell's prefix ([`super::cells::prefixed`]).
    pub code: bool,
    /// A row laid out for the pane's whole width — a table's — which the
    /// reading width does not cut ([`super::cells::prefixed`]).
    pub wide: bool,
    /// The widest this line is drawn when it is wrapped again: the reading
    /// width it was first wrapped to. `None` wraps to the screen.
    pub measure: Option<u16>,
    /// A row laid out to fill the width it was drawn at — a rule, a row with
    /// words at both ends — and to stand on one row: a narrower screen takes
    /// the columns from its filler, never a second row (the painter's
    /// rebuild, `fit_to`).
    pub fill: bool,
    /// A filled row whose words at its start matter more than the ones at
    /// its end — a turn's verdict before its actions: a narrower screen takes
    /// the columns from its end first, however long its start is (`fit_to`).
    pub keeps_lead: bool,
}

impl Line {
    #[must_use]
    pub fn new(spans: Vec<Span>) -> Self {
        Self {
            spans,
            style: Style::new(),
            continuation: None,
            origin: None,
            turn_end: None,
            code: false,
            wide: false,
            measure: None,
            fill: false,
            keeps_lead: false,
        }
    }

    /// 줄 스타일을 입힌다 — ratatui `Line::style`.
    #[must_use]
    pub const fn styled(mut self, style: Style) -> Self {
        self.style = style;
        self
    }

    #[must_use]
    pub fn empty() -> Self {
        Self::new(Vec::new())
    }

    /// Name the indent a wrapped continuation row of this line starts with.
    #[must_use]
    pub fn with_continuation(mut self, indent: Option<Span>) -> Self {
        self.continuation = indent;
        self
    }

    #[must_use]
    fn inheriting(mut self, source: &Self) -> Self {
        self.style = source.style;
        self.continuation.clone_from(&source.continuation);
        self
    }

    #[must_use]
    pub fn from_text(text: impl Into<String>) -> Self {
        Self::new(vec![Span::raw(text)])
    }

    #[must_use]
    pub fn width(&self) -> usize {
        self.spans.iter().map(Span::width).sum()
    }

    /// 장식을 벗긴 본문 — 테스트와 폭 계산의 기준.
    #[must_use]
    pub fn plain(&self) -> String {
        self.spans.iter().map(|span| span.text.as_str()).collect()
    }

    /// Cover every terminal cell, including the padding after a short label.
    pub(super) fn fill_style(&mut self, style: Style, width: usize) {
        let padding = width.saturating_sub(self.width());
        if padding > 0 {
            self.spans.push(Span::new(" ".repeat(padding), style));
        }
        self.style = self.style.patch(style);
        for span in &mut self.spans {
            span.style = span.style.patch(style);
        }
    }

    /// 모든 스팬에 `style` 을 덧입힌다(reasoning 셀의 dim+italic 처리).
    #[must_use]
    pub fn patched(mut self, style: Style) -> Self {
        for span in &mut self.spans {
            span.style = span.style.patch(style);
        }
        self
    }

    /// 첫 줄에는 `initial`, 그 뒤로는 `subsequent` 접두어를 붙인다.
    #[must_use]
    pub fn prefixed(mut self, prefix: Span) -> Self {
        self.spans.insert(0, prefix);
        self
    }

    /// 표시 폭이 `width` 를 넘으면 `…` 로 자른다.
    #[must_use]
    pub fn truncated(self, width: usize) -> Self {
        if width == 0 {
            return Self::empty().inheriting(&self);
        }
        if self.width() <= width {
            return self;
        }
        let budget = width.saturating_sub(1);
        let style = self.style;
        let mut used = 0usize;
        let mut spans: Vec<Span> = Vec::new();
        for span in self.spans {
            if used >= budget {
                break;
            }
            let mut text = String::new();
            for ch in span.text.chars() {
                let cell = char_width(ch);
                if used + cell > budget {
                    break;
                }
                used += cell;
                text.push(ch);
            }
            if !text.is_empty() {
                spans.push(Span::new(text, span.style).linked(span.link));
            }
        }
        spans.push(Span::dim("…"));
        Self {
            spans,
            style,
            continuation: self.continuation,
            origin: None,
            turn_end: self.turn_end,
            code: self.code,
            wide: self.wide,
            measure: self.measure,
            fill: self.fill,
            keeps_lead: self.keeps_lead,
        }
    }
}

/// 문자열의 표시 폭.
///
/// 문자별 폭을 더하는 판이 따로 있었는데(경로 축약), 결합 문자·ZWJ 이모지·
/// 가변 선택자에서 문자열 단위 계산보다 크게 나온다 — 표 격자와 경로 축약이
/// 서로 다른 폭 모델로 같은 화면에 붙던 자리다. 폭은 여기 한 곳에서 잰다.
#[must_use]
pub fn str_width(text: &str) -> usize {
    UnicodeWidthStr::width(text)
}

/// 한 글자의 표시 폭. 제어문자는 0 으로 친다.
#[must_use]
pub fn char_width(ch: char) -> usize {
    let mut buffer = [0u8; 4];
    UnicodeWidthStr::width(ch.encode_utf8(&mut buffer) as &str)
}

/// 스팬 사이의 SGR 전이를 흘리는 작은 상태기계 — codex
/// `insert_history.rs` 의 `write_spans` + `ModifierDiff::queue` 그대로다.
///
/// 두 단계다. 먼저 **속성** 차분을 codex 의 순서대로 낸다(끄는 것 전부, 그
/// 다음 켜는 것 전부), 그 다음 색이 하나라도 바뀌었으면 전경·배경을 한
/// `SetColors` SGR 로 낸다. 순서가 뒤바뀌면 캡처와 바이트가 어긋난다 —
/// 부팅 카드 `model:` 줄의 `ESC[2mESC[39;49m` 가 속성-먼저의 증거다.
#[derive(Debug, Clone)]
pub struct StyleWriter {
    current: Style,
    ground: Ground,
    color_level: ColorLevel,
}

impl Default for StyleWriter {
    fn default() -> Self {
        let ground = ground::current();
        let color_level = ground
            .palette()
            .map_or_else(palette::color_level_from_env, TerminalPalette::color_level);
        Self {
            current: Style::new(),
            ground,
            color_level,
        }
    }
}

impl StyleWriter {
    /// 줄 머리의 상태 — 색은 터미널 기본값, 속성은 전부 꺼짐.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn with_palette(palette: Option<TerminalPalette>) -> Self {
        let color_level = palette.map_or(ColorLevel::TrueColor, TerminalPalette::color_level);
        Self {
            current: Style::new(),
            ground: Ground::from(palette),
            color_level,
        }
    }

    /// 터미널이 지금 아무 속성도 색도 안 켠 상태라고 이 작성기가 아는가.
    #[must_use]
    pub fn is_plain(&self) -> bool {
        self.current == Style::new()
    }

    /// `ESC[0m` 이 나갔다 — 터미널은 처음 상태이고, 다음 전이는 거기서 시작한다.
    pub fn reset(&mut self) {
        self.current = Style::new();
    }

    /// 터미널이 지금 켜 둔 (팔레트로 옮긴) 스타일.
    #[must_use]
    pub const fn current(&self) -> Style {
        self.current
    }

    /// 지금 이대로 공백을 쓰면 빈 칸이 남는가 — 공백에서는 글자색·굵기·희미함·
    /// 기울임이 안 보이지만 배경·밑줄·취소선은 보이고, 지우기(`ESC[K`)도 지금
    /// 켜 둔 배경으로 칠한다.
    #[must_use]
    pub const fn leaves_blank(&self) -> bool {
        self.current.bg.is_none() && !self.current.reverse && !self.current.underline && !self.current.strike
    }

    /// 지금 켜 둔 스타일로 쓴 공백이 `style` 로 쓴 공백과 같아 보이는가. 같으면
    /// 그 공백을 쓰려고 스타일을 바꿀 필요가 없다.
    #[must_use]
    pub fn blank_looks_alike(&self, style: Style) -> bool {
        let wanted = style.resolved_for_level(self.ground, self.color_level);
        let same_ground = if wanted.reverse { self.current.fg == wanted.fg } else { self.current.bg == wanted.bg };
        self.current.reverse == wanted.reverse && same_ground
            && self.current.underline == wanted.underline
            && self.current.strike == wanted.strike
    }

    /// `style` 로 전이하는 데 필요한 바이트를 `out` 에 붙인다.
    pub fn transition(&mut self, style: Style, out: &mut String) {
        let style = style.resolved_for_level(self.ground, self.color_level);
        let previous = self.current;
        self.current = style;
        Self::modifier_diff(previous, style, out);
        if previous.fg != style.fg || previous.bg != style.bg {
            Self::set_colors(style.fg, style.bg, out);
        }
    }

    /// codex `ModifierDiff::queue` — 끄는 속성 먼저, 켜는 속성 나중.
    ///
    /// bold 를 끄면서 새 스타일이 dim 이면 `ESC[22m ESC[2m` 이 나가고, 아래
    /// "dim 을 켠다" 가 `ESC[2m` 을 한 번 더 낸다. 원본의 중복이지만 캡처에
    /// 그대로 찍혀 있으므로 지우지 않는다.
    fn modifier_diff(from: Style, to: Style, out: &mut String) {
        if from.reverse && !to.reverse {
            out.push_str("\u{1b}[27m");
        }
        if from.bold && !to.bold {
            out.push_str("\u{1b}[22m");
            if to.dim {
                out.push_str("\u{1b}[2m");
            }
        }
        if from.italic && !to.italic {
            out.push_str("\u{1b}[23m");
        }
        if from.underline && !to.underline {
            out.push_str("\u{1b}[24m");
        }
        if from.dim && !to.dim {
            out.push_str("\u{1b}[22m");
        }
        if from.strike && !to.strike {
            out.push_str("\u{1b}[29m");
        }
        if to.reverse && !from.reverse {
            out.push_str("\u{1b}[7m");
        }
        if to.bold && !from.bold {
            out.push_str("\u{1b}[1m");
        }
        if to.italic && !from.italic {
            out.push_str("\u{1b}[3m");
        }
        if to.underline && !from.underline {
            out.push_str("\u{1b}[4m");
        }
        if to.dim && !from.dim {
            out.push_str("\u{1b}[2m");
        }
        if to.strike && !from.strike {
            out.push_str("\u{1b}[9m");
        }
    }

    /// crossterm `SetColors` — 전경과 배경을 한 SGR 로. 없으면 각각 기본값
    /// (`39`·`49`)이다. 배경이 `None` 인 동안 바이트는 예전과 한 글자도
    /// 다르지 않다 — diff 의 색칠한 줄만 새 꼬리를 낸다.
    pub fn set_colors(fg: Option<Color>, bg: Option<Color>, out: &mut String) {
        out.push_str("\u{1b}[");
        Self::foreground_params(fg, out);
        out.push(';');
        Self::background_params(bg, out);
        out.push('m');
    }

    fn set_colors_for_ground_and_level(
        ground: Ground,
        color_level: ColorLevel,
        fg: Option<Color>,
        bg: Option<Color>,
        out: &mut String,
    ) {
        let resolved = Style {
            fg,
            bg,
            ..Style::new()
        }
        .resolved_for_level(ground, color_level);
        Self::set_colors(resolved.fg, resolved.bg, out);
    }

    /// crossterm `SetForegroundColor` — 전경만 켜고 끄는 한 SGR
    /// (`ESC[36m` · `ESC[39m`). 화면 차분기 **밖**의 자리가 이것을 쓴다:
    /// codex `main.rs::format_exit_messages` 는 TUI 를 놓은 뒤 재개 명령을
    /// 이 문법으로 감싼다([`super::summary`]).
    pub fn set_foreground(fg: Option<Color>, out: &mut String) {
        out.push_str("\u{1b}[");
        Self::foreground_params(fg, out);
        out.push('m');
    }

    fn foreground_params(fg: Option<Color>, out: &mut String) {
        match fg {
            Some(color) => color.params(out),
            None => out.push_str("39"),
        }
    }

    /// Background half of the same SGR. `Color::params` writes the foreground
    /// form (`38;…`/`3x`), so the background base is shifted by ten — the SGR
    /// convention that makes 30→40 and 38→48.
    fn background_params(bg: Option<Color>, out: &mut String) {
        match bg {
            Some(color) => color.background_params(out),
            None => out.push_str("49"),
        }
    }
}

/// SGR 0.
pub const RESET: &str = "\u{1b}[0m";

/// 히스토리 한 행의 꼬리 — codex `write_spans` 가 스팬을 다 쓰고 내는
/// `SetForegroundColor(Reset)` · `SetBackgroundColor(Reset)` ·
/// `SetAttribute(Reset)` 세 명령이다. `SetColors` 와 달리 묶이지 않는다.
pub const LINE_TAIL: &str = "\u{1b}[39m\u{1b}[49m\u{1b}[0m";

/// 행 머리의 `SetColors` — codex `write_history_line` 이 `ESC[K` 앞에 내는
/// 것으로, **줄 스타일**의 전경색이다(스팬의 것이 아니다). 색이 없으면
/// `ESC[39;49m` 이고, 표 헤더처럼 줄에 색이 있으면 그 색이 여기 나온다.
/// Write a line's head `SetColors` directly into `out` using an existing
/// frame-scoped [`StyleWriter`] (zero intermediate allocation).
pub fn write_line_lead_into(line: &Line, writer: &StyleWriter, out: &mut String) {
    StyleWriter::set_colors_for_ground_and_level(
        writer.ground,
        writer.color_level,
        line.style.fg,
        line.style.bg,
        out,
    );
}

#[must_use]
pub fn line_lead(line: &Line) -> String {
    let mut out = String::new();
    let writer = StyleWriter::new();
    write_line_lead_into(line, &writer, &mut out);
    out
}

/// 한 줄의 스팬을 바이트로. 줄 끝의 [`LINE_TAIL`] 은 호출자가 붙인다.
///
/// 스팬 스타일은 **줄 스타일을 `patch` 한 것**이다 — codex `write_history_line`
/// 의 "Merge line-level style into each span" 그대로다. 차분의 시작 상태는
/// 줄 스타일이 아니라 빈 스타일이라(`write_spans` 의 `fg = Color::Reset`),
/// 줄에 색이 있으면 첫 스팬에서 `SetColors` 가 **한 번 더** 나간다. 표 헤더
/// 행의 실측이 그렇다.
pub fn write_spans(line: &Line, out: &mut String) {
    let mut writer = StyleWriter::new();
    write_spans_with_writer(line, &mut writer, out);
}

/// Like [`write_spans`], reusing a frame-scoped [`StyleWriter`] after resetting
/// its active SGR state to plain.
pub fn write_spans_with(line: &Line, writer: &mut StyleWriter, out: &mut String) {
    writer.reset();
    write_spans_with_writer(line, writer, out);
}

/// 명시한 터미널 팔레트로 한 줄의 스팬을 바이트화한다.
///
/// production은 [`write_spans`]가 startup probe 캐시를 주입하고, 골든은
/// `Some`/`None`을 직접 넣는다. 환경 변수를 바꾸는 테스트 하네스보다 이 순수
/// 인자가 병렬 테스트에서도 결정적이다.
pub fn write_spans_for_palette(
    line: &Line,
    palette: Option<TerminalPalette>,
    out: &mut String,
) {
    let mut writer = StyleWriter::with_palette(palette);
    write_spans_with_writer(line, &mut writer, out);
}

/// [`write_spans_for_palette`] at a colour depth handed in: a terminal that
/// answered no colour question has no palette, and the writer then takes its
/// depth from the environment, which a test must not read.
#[cfg(test)]
pub(crate) fn write_spans_for_palette_and_level(
    line: &Line,
    palette: Option<TerminalPalette>,
    color_level: ColorLevel,
    out: &mut String,
) {
    write_spans_for_ground_and_level(line, Ground::from(palette), color_level, out);
}

fn write_spans_with_writer(line: &Line, writer: &mut StyleWriter, out: &mut String) {
    // 링크가 바뀌는 자리에서는 옛 링크를 스타일 전이 앞에서 닫고 새 링크를 그
    // 뒤에서 연다. 행 끝까지 열린 링크는 행이 끝나기 전에 닫는다 — 줄바꿈·
    // 커서 이동·지우기가 링크 안에 들면 그 칸들까지 링크가 된다.
    let mut open: Option<&Hyperlink> = None;
    for span in &line.spans {
        let target = span.link.as_ref();
        let changes = open != target;
        if changes && open.is_some() {
            close_hyperlink(out);
        }
        writer.transition(span.style.on_line(line.style), out);
        if changes {
            if let Some(target) = target {
                open_hyperlink(target, out);
            }
            open = target;
        }
        out.push_str(&span.text);
    }
    if open.is_some() {
        close_hyperlink(out);
    }
}

/// 이 뒤의 글이 `link` 를 가리킨다.
fn open_hyperlink(link: &Hyperlink, out: &mut String) {
    out.push_str(HYPERLINK_START);
    out.push_str(link.as_str());
    out.push_str(HYPERLINK_END);
}

/// 열린 링크를 닫는다 — 주소가 빈 OSC 8.
fn close_hyperlink(out: &mut String) {
    out.push_str(HYPERLINK_START);
    out.push_str(HYPERLINK_END);
}

/// 색을 지운 평문 — `NO_COLOR` 경로.
pub fn write_plain(line: &Line, out: &mut String) {
    for span in &line.spans {
        out.push_str(&span.text);
    }
}

/// One line's spans on a ground and at a colour depth handed in — a ground
/// whose lightness alone is known among them, which no palette stands for.
#[cfg(test)]
pub(crate) fn write_spans_for_ground_and_level(
    line: &Line,
    ground: Ground,
    color_level: ColorLevel,
    out: &mut String,
) {
    let mut writer = StyleWriter {
        current: Style::new(),
        ground,
        color_level,
    };
    write_spans_with_writer(line, &mut writer, out);
}

#[cfg(test)]
mod tests {
    use super::{write_spans, Color, Line, Span, Style};

    #[test]
    fn named_theme_rgb_syntax_quantizes_against_the_ground_or_the_code_band() {
        use super::{ground, palette, ColorLevel, Ground, TerminalPalette};
        let floor = palette::MIN_SECONDARY_CONTRAST;
        let light = ground::stand_in(true);
        let measured = TerminalPalette::new((30, 30, 30), (255, 255, 255), ColorLevel::Ansi256);
        let cases = [
            (Ground::Measured(measured), Some((222, 222, 222)), (218, 218, 218), (98, 98, 98)),
            (Ground::Lightness { light: true }, None, light, (92, 92, 92)),
        ];
        for (ground, explicit_bg, bg, rgb) in cases {
            let nearest = palette::xterm_rgb(palette::nearest_xterm_index(rgb));
            assert!(palette::contrast_ratio(nearest, bg) < floor);
            let mut style = Style::new().fg(Color::Rgb(rgb.0, rgb.1, rgb.2));
            style.bg = explicit_bg.map(|(r, g, b)| Color::Rgb(r, g, b));
            style.resolve_named_theme(ground, ColorLevel::Ansi256, false);
            let Some(Color::Indexed(index)) = style.fg else { panic!("not quantized: {style:?}") };
            assert!(palette::contrast_ratio(palette::xterm_rgb(index), bg) >= floor);
            if let Some(requested) = explicit_bg {
                let Some(Color::Indexed(bg_index)) = style.bg else { panic!("not quantized: {style:?}") };
                assert_eq!(palette::xterm_rgb(bg_index), bg);
                assert!(palette::contrast_ratio(nearest, requested) >= floor);
            }
        }
    }

    #[test]
    fn reversed_padding_is_visible_and_the_next_row_resets_it() {
        let mut writer = super::StyleWriter::new();
        let ink = Style::new().fg(Color::YELLOW).reversed();
        let mut bytes = String::new();
        writer.transition(ink, &mut bytes);
        assert!(bytes.contains("\x1b[7m"));
        assert!(!writer.leaves_blank());
        assert!(!writer.blank_looks_alike(Style::new()));
        assert!(!writer.blank_looks_alike(Style::new().fg(Color::CYAN).reversed()));
        bytes.clear();
        writer.transition(Style::new(), &mut bytes);
        assert!(bytes.contains("\x1b[27m") && writer.leaves_blank());
    }

    #[test]
    fn plain_spans_emit_no_escapes() {
        let mut out = String::new();
        write_spans(&Line::from_text("hello"), &mut out);
        assert_eq!(out, "hello");
    }

    #[test]
    fn additive_transitions_only_add() {
        let mut out = String::new();
        write_spans(
            &Line::new(vec![
                Span::new("a", Style::new().bold()),
                Span::new("b", Style::new().bold().italic()),
            ]),
            &mut out,
        );
        assert_eq!(out, "\u{1b}[1ma\u{1b}[3mb");
    }

    /// 캡처(`codex-tui-v0.149.1-turn.bin`, 히스토리 19행)의 유저 셀:
    /// `ESC[1mESC[2m› ESC[22mESC[22m<본문>`. bold 와 dim 을 각각 끄므로
    /// `ESC[22m` 이 **두 번** 나가고 `ESC[0m` 은 나가지 않는다 — 색을 건드리지
    /// 않아 앞 스팬의 전경색이 살아 있는 것이 원본의 의도다.
    #[test]
    fn turning_attributes_off_uses_the_captured_per_attribute_codes() {
        let mut out = String::new();
        write_spans(
            &Line::new(vec![
                Span::new("› ", Style::new().bold().dim()),
                Span::new("b", Style::new()),
            ]),
            &mut out,
        );
        assert_eq!(out, "\u{1b}[1m\u{1b}[2m› \u{1b}[22m\u{1b}[22mb");
    }

    /// 캡처(`codex-tui-v0.149.1-boot-trust.bin`, 히스토리 2행)의 지문:
    /// bold → dim 전이가 `ESC[22mESC[2mESC[2m` 을 낸다.
    #[test]
    fn bold_to_dim_emits_the_captured_duplicate_dim() {
        let mut out = String::new();
        write_spans(
            &Line::new(vec![
                Span::new("OpenAI Codex", Style::new().bold()),
                Span::new(" (v0.149.1)", Style::new().dim()),
            ]),
            &mut out,
        );
        assert_eq!(
            out,
            "\u{1b}[1mOpenAI Codex\u{1b}[22m\u{1b}[2m\u{1b}[2m (v0.149.1)"
        );
    }

    /// codex 는 전경·배경을 한 `SetColors` SGR 로 낸다 — 캡처의
    /// `ESC[38;5;5;49mfast` · `ESC[38;5;6;49m/model` · 되돌림 `ESC[39;49m`.
    #[test]
    fn colors_ride_one_setcolors_sgr_with_the_default_background() {
        let mut out = String::new();
        write_spans(
            &Line::new(vec![
                Span::new("x", Style::new().fg(Color::CYAN)),
                Span::new("y", Style::new().fg(Color::Indexed(6))),
                Span::new("z", Style::new().fg(Color::Rgb(246, 226, 183))),
                Span::raw("w"),
            ]),
            &mut out,
        );
        assert_eq!(
            out,
            "\u{1b}[36;49mx\u{1b}[38;5;6;49my\u{1b}[38;2;246;226;183;49mz\u{1b}[39;49mw"
        );
    }

    #[test]
    fn bright_named_colours_use_the_ninety_series_sgr() {
        let mut out = String::new();
        write_spans(
            &Line::new(vec![Span::new("blue", Style::new().fg(Color::LIGHT_BLUE))]),
            &mut out,
        );
        assert_eq!(out, "\u{1b}[94;49mblue");
    }

    /// 캡처(`codex-tui-v0.149.1-boot-trust.bin`, 히스토리 4행) 그대로:
    /// `ESC[38;5;5;49mfast ESC[2m ESC[39;49m` — 속성이 색보다 먼저다.
    #[test]
    fn the_boot_card_model_row_is_the_captured_one() {
        let mut out = String::new();
        write_spans(
            &Line::new(vec![
                Span::new("fast", Style::new().fg(Color::Indexed(5))),
                Span::dim("   "),
                Span::new("/model", Style::new().fg(Color::Indexed(6))),
                Span::dim(" to change"),
            ]),
            &mut out,
        );
        assert_eq!(
            out,
            "\u{1b}[38;5;5;49mfast\u{1b}[2m\u{1b}[39;49m   \u{1b}[22m\u{1b}[38;5;6;49m/model\u{1b}[2m\u{1b}[39;49m to change"
        );
    }

    #[test]
    fn truncation_keeps_display_width_and_marks_the_cut() {
        let line = Line::from_text("abcdefgh").truncated(4);
        assert_eq!(line.plain(), "abc…");
        let wide = Line::from_text("한글한글").truncated(5);
        assert_eq!(wide.plain(), "한글…");
    }

    /// 나란히 선 두 링크: 앞 링크를 닫고서야 다음 링크를 연다. 같은 주소가 이어지면
    /// 열린 채로 가고, 줄이 끝나기 전에는 늘 닫는다.
    #[test]
    fn a_link_closes_before_the_next_one_opens_and_before_the_row_ends() {
        let line = &crate::tui::markdown::render(
            "[a](https://a.example/)[b](https://b.example/)[**c**](https://b.example/) d",
        )[0];
        let mut out = String::new();
        write_spans(line, &mut out);
        let open = |address: &str| format!("\u{1b}]8;;{address}\u{1b}\\");
        let close = "\u{1b}]8;;\u{1b}\\";
        assert_eq!(
            out,
            format!(
                "\u{1b}[4m\u{1b}[36;49m{}a{close}{}b\u{1b}[1mc{close}\u{1b}[22m\u{1b}[24m\u{1b}[39;49m d",
                open("https://a.example/"),
                open("https://b.example/"),
            )
        );
    }
}

#[cfg(test)]
mod background_tests {
    use super::{write_spans_for_palette, Color, Line, Span, Style, StyleWriter};

    /// Adding a background must not move a single byte of what the screen
    /// already draws: every span without one keeps the `;49m` tail the
    /// captures were pinned against.
    #[test]
    fn a_span_without_a_background_writes_the_bytes_it_always_did() {
        let mut out = String::new();
        StyleWriter::set_colors(Some(Color::Rgb(246, 226, 183)), None, &mut out);
        assert_eq!(out, "\u{1b}[38;2;246;226;183;49m");

        let mut out = String::new();
        StyleWriter::set_colors(None, None, &mut out);
        assert_eq!(out, "\u{1b}[39;49m");
    }

    /// A background rides the same SGR as the foreground — one sequence, the
    /// base shifted by ten (30→40, 38→48).
    #[test]
    fn a_background_rides_the_same_sgr_with_the_base_shifted_by_ten() {
        let mut out = String::new();
        StyleWriter::set_colors(Some(Color::GREEN), Some(Color::Rgb(33, 58, 43)), &mut out);
        assert_eq!(out, "\u{1b}[32;48;2;33;58;43m");

        let mut out = String::new();
        StyleWriter::set_colors(None, Some(Color::Base(1)), &mut out);
        assert_eq!(out, "\u{1b}[39;41m");

        let mut out = String::new();
        StyleWriter::set_colors(None, Some(Color::Indexed(22)), &mut out);
        assert_eq!(out, "\u{1b}[39;48;5;22m");
    }

    /// The diff writes runs of same-foreground spans that differ only in
    /// background; a transition that only watched `fg` would drop the tint.
    #[test]
    fn a_background_change_alone_still_emits_a_transition() {
        let mut writer = StyleWriter::new();
        let mut out = String::new();
        writer.transition(Style::new().fg(Color::GREEN), &mut out);
        out.clear();
        writer.transition(
            Style::new().fg(Color::GREEN).bg(Color::Rgb(33, 58, 43)),
            &mut out,
        );
        assert_eq!(out, "\u{1b}[32;48;2;33;58;43m");
    }

    #[test]
    fn a_line_background_is_merged_into_each_span() {
        let line = Line::new(vec![Span::new("x", Style::new().fg(Color::GREEN))])
            .styled(Style::new().bg(Color::Rgb(48, 48, 48)));
        let mut out = String::new();
        write_spans_for_palette(&line, None, &mut out);
        assert_eq!(out, "\u{1b}[32;48;2;48;48;48mx");
    }
}
