//! 코드 담장의 문법 강조 — codex `tui/src/render/highlight.rs` 이식.
//!
//! codex 는 [syntect] 를 [`two_face`] 의 문법·테마 번들(약 250개 문법, 32개
//! 테마)로 감싸 쓴다(`codex-rs/tui/Cargo.toml`: `syntect = "5"` +
//! `two-face = "0.5"`). 우리도 같은 잠금값을 문다 — two-face 0.5.1 · syntect
//! 5.3.0, codex `Cargo.lock` 그대로.
//!
//! # 테마는 하나로 못 박는다
//!
//! codex 는 터미널 배경을 `OSC 10/11` 로 물어 밝으면 `catppuccin-latte`,
//! 어둡거나 **대답이 없으면** `catppuccin-mocha` 를 고른다
//! (`adaptive_default_theme_selection`). 캡처를 뜨는 PTY 는 그 질의에 답하지
//! 않으므로 실측은 언제나 mocha 쪽이고, [`super::palette`] 의 상수들도 그
//! 테마에서 뽑은 값이다(`TABLE_HEADER` = `rgb(249,226,175)`). 그래서 여기서도
//! mocha 를 고정한다 — 결정적이라 골든 바이트가 성립한다.
//!
//! # 스타일 변환 규칙(원본 주석 그대로)
//!
//! - 전경색만 옮긴다. 배경은 "avoid overwriting terminal bg" 로 버린다.
//! - bold 만 옮긴다. italic 은 "many terminals render it poorly or not at
//!   all", underline 은 "themes like Dracula use underline on type scopes …
//!   which produces distracting underlines" 로 버린다.
//! - 알파 채널은 bat/syntect 의 ANSI 팔레트 약속이다: `a=0` 이면 `r` 이 팔레트
//!   번호, `a=1` 이면 "터미널 기본색"(전경 속성을 아예 안 낸다).
//!
//! # 폴백
//!
//! 언어를 못 알아보거나 입력이 안전 한계를 넘으면 **평문 줄**로 떨어진다.
//! 담장에 언어가 아예 없으면 여기까지 오지도 않는다 — codex
//! `markdown_render.rs::start_codeblock` 이 `code_block_lang` 을 `None` 으로
//! 두고, `text()` 가 버퍼 대신 일반 경로로 흘려보낸다([`super::markdown`]).

use std::str::FromStr;
use std::sync::OnceLock;

use two_face::re_exports::syntect;

use syntect::easy::HighlightLines;
use syntect::highlighting::{
    Color as SyntectColor, FontStyle, HighlightState, Highlighter, ScopeSelectors, Style as SyntectStyle,
    StyleModifier, Theme, ThemeItem,
};
use syntect::parsing::{ParseState, Scope, SyntaxReference, SyntaxSet};
use syntect::util::LinesWithEndings;

use super::ansi::{Color, Line, Span, Style};
use super::ground::Ground;

/// Syntect work counter used by streaming regression tests.
#[cfg(test)]
pub mod probe {
    use std::cell::Cell;

    thread_local! {
        static CALLS: Cell<usize> = const { Cell::new(0) };
        static BYTES: Cell<usize> = const { Cell::new(0) };
    }

    pub fn reset() {
        CALLS.with(|cell| cell.set(0));
        BYTES.with(|cell| cell.set(0));
    }

    pub(super) fn highlighted(bytes: usize) {
        CALLS.with(|cell| cell.set(cell.get() + 1));
        BYTES.with(|cell| cell.set(cell.get() + bytes));
    }

    #[must_use]
    pub fn read() -> (usize, usize) {
        (CALLS.with(Cell::get), BYTES.with(Cell::get))
    }
}

// -- 프로세스 전역 --------------------------------------------------------

static SYNTAX_SET: OnceLock<SyntaxSet> = OnceLock::new();
static EXTRA_THEMES: OnceLock<two_face::theme::EmbeddedLazyThemeSet> = OnceLock::new();

/// syntect/bat 은 ANSI 팔레트 의미를 알파에 싣는다: `a=0` 이면 RGB 자리에
/// 팔레트 번호가, `a=1` 이면 "터미널 기본색"이 온다. 그 밖(불투명 `0xFF` 와
/// 몇몇 번들 테마가 쓰는 중간값)은 평범한 RGB 다.
const ANSI_ALPHA_INDEX: u8 = 0x00;
const ANSI_ALPHA_DEFAULT: u8 = 0x01;

fn syntax_set() -> &'static SyntaxSet {
    SYNTAX_SET.get_or_init(two_face::syntax::extra_newlines)
}

fn use_named_syntax_theme(color_level: super::palette::ColorLevel) -> bool {
    !super::theme::is_terminal() && color_level != super::palette::ColorLevel::Ansi16
}

fn production_color_level(palette: Option<super::palette::TerminalPalette>) -> super::palette::ColorLevel {
    palette.map_or_else(
        super::palette::color_level_from_env,
        super::palette::TerminalPalette::color_level,
    )
}

#[cfg(test)]
fn test_seam_color_level(palette: Option<super::palette::TerminalPalette>) -> super::palette::ColorLevel {
    palette.map_or(
        super::palette::ColorLevel::TrueColor,
        super::palette::TerminalPalette::color_level,
    )
}

/// Catppuccin Mocha, or Latte on a terminal whose ground is light — measured,
/// or only said ([`Ground::Lightness`]) — or the active named theme's syntax
/// theme at 256-colour or truecolour depth. The
/// scope colours the footer borrows ([`foreground_style_for_scopes_with_level`])
/// are asked of it; code, of [`code_theme_for`].
fn theme_for(ground: Ground, color_level: super::palette::ColorLevel) -> &'static Theme {
    let light = ground.is_light();
    let embedded = if use_named_syntax_theme(color_level) {
        super::theme::with_active(super::theme::Theme::syntax_theme)
    } else if light {
        two_face::theme::EmbeddedThemeName::CatppuccinLatte
    } else {
        two_face::theme::EmbeddedThemeName::CatppuccinMocha
    };
    EXTRA_THEMES.get_or_init(two_face::theme::extra).get(embedded)
}

/// The syntax theme code is drawn in. A named theme that shows draws it in
/// its own ([`theme_for`]). Everything else — `terminal`, and a named theme a
/// 16-colour terminal cannot draw — draws it in ANSI, whose inks are the
/// terminal's own sixteen colour slots: the code follows the terminal's theme
/// as the rest of the screen does, so changing the window's theme changes
/// zo's code too (the person, 2026-11-18: 「창 테마를 기준으로」).
fn code_theme_for(ground: Ground, color_level: super::palette::ColorLevel) -> &'static Theme {
    if !use_named_syntax_theme(color_level) {
        return ansi_theme();
    }
    let theme = theme_for(ground, color_level);
    if std::ptr::eq(theme, ansi_theme()) {
        named_ansi_syntax_theme()
    } else {
        theme
    }
}

/// The `ansi` theme: code in the terminal's own sixteen slots.
fn ansi_theme() -> &'static Theme {
    EXTRA_THEMES
        .get_or_init(two_face::theme::extra)
        .get(two_face::theme::EmbeddedThemeName::Ansi)
}

/// A named theme without its own syntax bundle colours more scopes than the
/// terminal's conservative ANSI theme. The slots still follow the named palette.
fn named_ansi_syntax_theme() -> &'static Theme {
    static NAMED_ANSI: OnceLock<Theme> = OnceLock::new();
    NAMED_ANSI.get_or_init(|| {
        let mut theme = ansi_theme().clone();
        // Syntect uses the first of two equally specific selectors.
        theme.scopes.splice(..0, [
            ansi_scope_rule("keyword, storage.type, storage.modifier", 5),
            ansi_scope_rule("entity.name.function, variable.function, support.function", 4),
            ansi_scope_rule("string, string.quoted", 2),
            ansi_scope_rule("constant.numeric, constant.language, constant.character", 3),
            ansi_scope_rule(
                "entity.name.type, support.type, entity.name.struct, entity.name.enum, entity.name.trait",
                6,
            ),
            ansi_scope_rule("variable.parameter, entity.name.tag, support.macro", 1),
        ]);
        theme
    })
}

// -- 안전 한계(원본 `Guardrail constants`) --------------------------------

/// 512 KB 를 넘는 입력은 강조하지 않는다.
const MAX_HIGHLIGHT_BYTES: usize = 512 * 1024;
/// 10,000 줄을 넘는 입력은 강조하지 않는다.
const MAX_HIGHLIGHT_LINES: usize = 10_000;
/// 한 줄이 4 KiB 를 넘으면 강조하지 않는다.
pub(crate) const MAX_HIGHLIGHT_LINE_BYTES: usize = 4 * 1024;

// -- 색 변환 --------------------------------------------------------------

/// 낮은 ANSI 팔레트 번호(0~7)는 이름 있는 색으로, 8~255 는 `Indexed` 로.
///
/// 원본 주석: "Named variants are preferred over `Indexed(0)`…`Indexed(7)`
/// because many terminals apply bold/bright treatment differently for named
/// vs indexed colors." 우리 [`Color::Base`] 가 그 이름 있는 자리다(30~37).
fn ansi_palette_color(index: u8) -> Color {
    match index {
        0..=7 => Color::Base(index),
        n => Color::Indexed(n),
    }
}

/// syntect 색을 우리 색으로. "터미널 기본 전경" 이면 `None` — 전경 속성을
/// 아예 내지 않는다.
fn convert_syntect_color(color: SyntectColor) -> Option<Color> {
    match color.a {
        ANSI_ALPHA_INDEX => Some(ansi_palette_color(color.r)),
        ANSI_ALPHA_DEFAULT => None,
        _ => Some(Color::Rgb(color.r, color.g, color.b)),
    }
}

/// syntect 스타일 → 우리 스타일. 전경색과 bold 만 살아남는다.
fn convert_style(syn_style: SyntectStyle, ground: Ground) -> Style {
    let mut style = Style::new();
    if let Some(fg) = convert_syntect_color(syn_style.foreground) {
        let fg = super::palette::ensure_marks_fg_contrast_on(
            ground,
            fg,
            super::palette::code_background_rgb,
        );
        style = style.fg(fg);
    }
    if syn_style.font_style.contains(FontStyle::BOLD) {
        style = style.bold();
    }
    style
}

/// Query the active syntax theme for the first foreground supplied by these
/// `TextMate` scopes. Footer accents share this resolver with syntax
/// highlighting instead of freezing one theme's RGB values at call sites.
///
/// The footer asks on every paint, and a `Highlighter` is built from the whole
/// theme, so each scope list's answer is kept for the theme revision it was
/// asked under (t-48216); a miss drops the answers an earlier revision left.
pub(crate) fn foreground_style_for_scopes_with_level(
    scope_names: &[&str],
    palette: Option<super::palette::TerminalPalette>,
    color_level: super::palette::ColorLevel,
) -> Option<Style> {
    let light = palette.is_some_and(super::palette::TerminalPalette::has_light_background);
    let named = use_named_syntax_theme(color_level);
    let revision = super::theme::revision();
    SCOPE_STYLES.with(|answers| {
        let known = answers
            .borrow()
            .iter()
            .find(|(cached_rev, cached_light, cached_named, scopes, _)| {
                *cached_rev == revision
                    && *cached_light == light
                    && *cached_named == named
                    && scopes.iter().map(String::as_str).eq(scope_names.iter().copied())
            })
            .map(|(_, _, _, _, style)| *style);
        if let Some(style) = known {
            return style;
        }
        #[cfg(test)]
        HIGHLIGHTERS_BUILT.with(|built| built.set(built.get() + 1));
        let highlighter = Highlighter::new(theme_for(Ground::from(palette), color_level));
        let style = scope_names.iter().find_map(|scope_name| {
            let scope = Scope::new(scope_name).ok()?;
            let foreground = highlighter.style_mod_for_stack(&[scope]).foreground?;
            convert_syntect_color(foreground).map(|color| Style::new().fg(color))
        });
        let scopes = scope_names.iter().map(|scope| (*scope).to_string()).collect();
        let mut answers = answers.borrow_mut();
        answers.retain(|(cached_rev, ..)| *cached_rev == revision);
        answers.push((revision, light, named, scopes, style));
        style
    })
}

/// Cached `(theme_revision, light_background, use_named_theme, scope_names, style)` entry for [`SCOPE_STYLES`].
type ScopeStyleCacheEntry = (u64, bool, bool, Vec<String>, Option<Style>);

thread_local! {
    static SCOPE_STYLES: std::cell::RefCell<Vec<ScopeStyleCacheEntry>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// How many scope answers this thread's cache holds.
#[cfg(test)]
pub(crate) fn cached_scope_answers() -> usize {
    SCOPE_STYLES.with(|answers| answers.borrow().len())
}

#[cfg(test)]
thread_local! {
    /// How many highlighters [`foreground_style_for_scopes_with_level`] built on this thread.
    static HIGHLIGHTERS_BUILT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

// -- 문법 찾기 ------------------------------------------------------------

/// 언어 이름표로 syntect 문법을 찾는다 — 원본 `find_syntax` 그대로.
///
/// two-face 의 확장 문법 집합이 대부분의 이름·확장자를 그대로 푼다. 못 푸는
/// 별칭만 손으로 기운다.
fn find_syntax(lang: &str) -> Option<&'static SyntaxReference> {
    let ss = syntax_set();

    let normalized = lang.to_ascii_lowercase();
    let patched = match normalized.as_str() {
        "csharp" | "c-sharp" => "c#",
        // CUDA 소스(.cu)·헤더(.cuh)와 C++20 모듈 확장자들은 C++ 강조로.
        "cu" | "cuh" | "cppm" | "cxxm" | "ixx" => "cpp",
        "golang" => "go",
        "python3" => "python",
        "shell" => "bash",
        _ => lang,
    };

    // 토큰으로(확장자 대소문자 무시).
    if let Some(syntax) = ss.find_syntax_by_token(patched) {
        return Some(syntax);
    }
    // 문법 이름 그대로(`Rust`·`Python`).
    if let Some(syntax) = ss.find_syntax_by_name(patched) {
        return Some(syntax);
    }
    // 대소문자 무시 이름 (`rust` → `Rust`).
    let lower = patched.to_ascii_lowercase();
    if let Some(syntax) = ss
        .syntaxes()
        .iter()
        .find(|syntax| syntax.name.to_ascii_lowercase() == lower)
    {
        return Some(syntax);
    }
    // 마지막으로 원문을 확장자로.
    ss.find_syntax_by_extension(lang)
}

// -- 강조 -----------------------------------------------------------------

/// 강조된 한 줄을 스팬으로 — 원본 `highlighted_line_spans`.
///
/// 줄바꿈은 스팬이 아니라 줄이 나타내므로 꼬리에서 뗀다. 다 떼고 남는 게
/// 없으면 빈 스팬 하나를 둔다.
fn highlighted_line_spans(
    ranges: Vec<(SyntectStyle, &str)>,
    ground: Ground,
) -> Vec<Span> {
    let mut spans = Vec::new();
    for (style, text) in ranges {
        let text = text.trim_end_matches(['\n', '\r']);
        if !text.is_empty() {
            spans.push(Span::new(text.to_string(), convert_style(style, ground)));
        }
    }
    if spans.is_empty() {
        spans.push(Span::raw(String::new()));
    }
    spans
}

/// 줄별 스팬. 언어를 못 알아보거나 한계를 넘으면 `None` — 원본
/// `highlight_to_line_spans_with_theme`.
fn highlight_to_line_spans(
    code: &str,
    lang: &str,
    ground: Ground,
    color_level: super::palette::ColorLevel,
) -> Option<Vec<Vec<Span>>> {
    highlight_in_theme(code, lang, code_theme_for(ground, color_level), ground)
}

fn highlight_in_theme(
    code: &str,
    lang: &str,
    theme: &Theme,
    ground: Ground,
) -> Option<Vec<Vec<Span>>> {
    // 빈 입력은 강조할 것이 없다. 평문 경로가 빈 줄 하나를 옳게 만든다.
    if code.is_empty() {
        return None;
    }

    // 줄 수는 개행 바이트가 아니라 **실제 줄**을 센다 — 끝이 개행이 아닐 때의
    // off-by-one 을 피한다.
    if code.len() > MAX_HIGHLIGHT_BYTES
        || code.lines().count() > MAX_HIGHLIGHT_LINES
        || code
            .lines()
            .any(|line| line.len() > MAX_HIGHLIGHT_LINE_BYTES)
    {
        return None;
    }

    let syntax = find_syntax(lang)?;
    let mut highlighter = HighlightLines::new(syntax, theme);
    let mut lines: Vec<Vec<Span>> = Vec::new();

    for line in LinesWithEndings::from(code) {
        #[cfg(test)]
        probe::highlighted(line.len());
        let ranges = highlighter.highlight_line(line, syntax_set()).ok()?;
        lines.push(highlighted_line_spans(ranges, ground));
    }

    Some(lines)
}

/// A command as a tool row shows it: bash in the code's colours. Where code
/// is drawn in the terminal's sixteen slots — the `terminal` theme, and every
/// named theme whose code falls back to the `ansi` theme — each command's
/// name, the scope `variable.function`, which that theme leaves in the body's
/// ink, takes [`super::palette::COMMAND_SLOT`], so a row says what ran at a
/// glance (안 2 「길잡이」). `None` as [`highlight_block_to_lines`], and under
/// `NO_COLOR`, which draws no colour to parse for.
///
/// The rows a command stands on are drawn again every frame while their call
/// is open, and the command does not change, so what was parsed is kept for
/// the [`COMMANDS_SHOWN`] commands drawn last ([`COLOURED_COMMANDS`]).
pub(crate) fn highlight_command_to_lines(command: &str) -> Option<Vec<Line>> {
    if crate::render::colour_off() {
        return None;
    }
    let ground = super::ground::current();
    let key = (super::theme::revision(), ground);
    let kept = COLOURED_COMMANDS.with(|kept| {
        let mut kept = kept.borrow_mut();
        let at = kept.iter().position(|(on, text, _)| *on == key && text == command)?;
        // The command drawn last goes to the back: the front is dropped first.
        let entry = kept.remove(at);
        let lines = entry.2.clone();
        kept.push(entry);
        Some(lines)
    });
    if kept.is_some() {
        return kept;
    }
    let theme = code_theme_for(ground, production_color_level(ground.palette()));
    let theme = if std::ptr::eq(theme, ansi_theme()) || std::ptr::eq(theme, named_ansi_syntax_theme()) {
        command_theme()
    } else {
        theme
    };
    let lines: Option<Vec<Line>> = highlight_in_theme(command, "bash", theme, ground)
        .map(|lines| lines.into_iter().map(|spans| Line::new(merged(spans))).collect());
    // A command not coloured (past the limits) is not kept: it is not parsed
    // again either, and its text may be long.
    if let Some(lines) = &lines {
        COLOURED_COMMANDS.with(|kept| {
            let mut kept = kept.borrow_mut();
            kept.retain(|(on, ..)| *on == key);
            if kept.len() >= COMMANDS_SHOWN {
                kept.remove(0);
            }
            kept.push((key, command.to_string(), lines.clone()));
        });
    }
    lines
}

/// How many commands this thread keeps parsed.
#[cfg(test)]
pub(crate) fn kept_commands() -> usize {
    COLOURED_COMMANDS.with(|kept| kept.borrow().len())
}

/// The most commands one screen shows: the `turns` view's rows of work and
/// the runs its fold names, or the calls of the full view's one open cell.
const COMMANDS_SHOWN: usize = super::tools::MAX_GROUPED_CALLS;

/// What a command was parsed into, for the theme revision and the ground it
/// was parsed under.
type ColouredCommand = ((u64, Ground), String, Vec<Line>);

thread_local! {
    /// The commands drawn last and what they were parsed into, the one drawn
    /// longest ago first.
    static COLOURED_COMMANDS: std::cell::RefCell<Vec<ColouredCommand>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// `spans` with each run of one style made one span — what a kept command
/// costs to copy onto its row.
fn merged(spans: Vec<Span>) -> Vec<Span> {
    let mut out: Vec<Span> = Vec::with_capacity(spans.len());
    for span in spans {
        match out.last_mut() {
            Some(last) if last.style == span.style && last.link == span.link => last.text.push_str(&span.text),
            _ => out.push(span),
        }
    }
    out
}

/// The `ansi` theme with a command's name in [`super::palette::COMMAND_SLOT`].
fn command_theme() -> &'static Theme {
    static COMMAND_THEME: OnceLock<Theme> = OnceLock::new();
    COMMAND_THEME.get_or_init(|| {
        let mut theme = ansi_theme().clone();
        theme.scopes.push(ansi_scope_rule("variable.function", super::palette::COMMAND_SLOT));
        theme
    })
}

fn ansi_scope_rule(scopes: &str, slot: u8) -> ThemeItem {
    ThemeItem {
        scope: ScopeSelectors::from_str(scopes).expect("a scope selector"),
        style: StyleModifier {
            foreground: Some(SyntectColor { r: slot, g: 0, b: 0, a: ANSI_ALPHA_INDEX }),
            background: None,
            font_style: None,
        },
    }
}

/// Whether a complete diff is too large to syntax-highlight without making a
/// redraw visibly expensive.  Diff rendering calls this once for the whole
/// patch, before it starts a parser for each visually separate hunk.
#[must_use]
pub(crate) fn exceeds_highlight_limits(total_bytes: usize, total_lines: usize) -> bool {
    total_bytes > MAX_HIGHLIGHT_BYTES || total_lines > MAX_HIGHLIGHT_LINES
}

/// Highlight a complete logical block, preserving syntect parser state between
/// its lines.  Diff hunks use this instead of [`highlight_code_to_lines`]'s
/// public fallback so an unavailable language can stay distinguishable from a
/// successfully highlighted line.
pub(crate) fn highlight_block_to_lines(code: &str, lang: &str) -> Option<Vec<Line>> {
    let ground = super::ground::current();
    highlight_to_line_spans(code, lang, ground, production_color_level(ground.palette()))
        .map(|lines| lines.into_iter().map(Line::new).collect())
}

/// Append-only syntax highlighting for complete lines in an open code fence.
#[derive(Debug)]
pub(crate) struct StreamingCodeHighlighter {
    state: Option<HighlightedCode>,
}

#[derive(Debug)]
struct HighlightedCode {
    bytes: usize,
    lines: usize,
    theme_revision: u64,
    syntax: (HighlightState, ParseState),
}

impl StreamingCodeHighlighter {
    /// Rebuild Syntect's parser state after the canonical renderer emitted
    /// `code`. Unknown languages and oversized input permanently use plain
    /// text until the fence closes.
    pub(crate) fn new(code: &str, lang: &str) -> Option<Self> {
        let lines = code.lines().count();
        let syntax = find_syntax(lang).filter(|_| {
            !exceeds_highlight_limits(code.len(), lines)
                && !code
                    .lines()
                    .any(|line| line.len() > MAX_HIGHLIGHT_LINE_BYTES)
        });
        let Some(syntax) = syntax else {
            return Some(Self { state: None });
        };
        let theme_revision = super::theme::revision();
        let ground = super::ground::current();
        let theme = code_theme_for(ground, production_color_level(ground.palette()));
        let mut highlighter = HighlightLines::new(syntax, theme);
        for line in LinesWithEndings::from(code) {
            #[cfg(test)]
            probe::highlighted(line.len());
            highlighter.highlight_line(line, syntax_set()).ok()?;
        }
        Some(Self {
            state: Some(HighlightedCode {
                bytes: code.len(),
                lines,
                theme_revision,
                syntax: highlighter.state(),
            }),
        })
    }

    /// Consume the retained state and highlight only newly committed lines.
    pub(crate) fn append(mut self, appended: &str) -> Option<(Self, Vec<Line>)> {
        if !appended.ends_with('\n') {
            return None;
        }
        let Some(mut state) = self.state.take() else {
            let lines = appended.lines().map(Line::from_text).collect();
            return Some((self, lines));
        };
        let bytes = state.bytes.checked_add(appended.len())?;
        let lines = state.lines.checked_add(appended.lines().count())?;
        if exceeds_highlight_limits(bytes, lines)
            || appended
                .lines()
                .any(|line| line.len() > MAX_HIGHLIGHT_LINE_BYTES)
        {
            return None;
        }
        if state.theme_revision != super::theme::revision() {
            return None;
        }
        let (highlight_state, parse_state) = state.syntax;
        let ground = super::ground::current();
        let theme = code_theme_for(ground, production_color_level(ground.palette()));
        let mut highlighter = HighlightLines::from_state(theme, highlight_state, parse_state);
        let mut rendered = Vec::with_capacity(lines - state.lines);
        for line in LinesWithEndings::from(appended) {
            #[cfg(test)]
            probe::highlighted(line.len());
            let ranges = highlighter.highlight_line(line, syntax_set()).ok()?;
            rendered.push(Line::new(highlighted_line_spans(ranges, ground)));
        }
        state.bytes = bytes;
        state.lines = lines;
        state.syntax = highlighter.state();
        self.state = Some(state);
        Some((self, rendered))
    }
}

/// 코드를 강조해 줄로 돌려준다. 언어를 모르거나 한계를 넘으면 **평문** 줄이다
/// — 부르는 쪽은 언제나 결과를 그대로 그리면 된다.
#[must_use]
pub fn highlight_code_to_lines(code: &str, lang: &str) -> Vec<Line> {
    let ground = super::ground::current();
    highlight_code_lines_on(code, lang, ground, production_color_level(ground.palette()))
}

#[cfg(test)]
#[must_use]
pub(crate) fn highlight_code_to_lines_for_palette(
    code: &str,
    lang: &str,
    palette: Option<super::palette::TerminalPalette>,
) -> Vec<Line> {
    highlight_code_lines_on(code, lang, Ground::from(palette), test_seam_color_level(palette))
}

/// The lines of `code` on `ground` at `color_level`: the syntax theme follows
/// the ground's lightness, measured or only said, and RGB syntax colours
/// keep their contrast on either.
pub(crate) fn highlight_code_lines_on(
    code: &str,
    lang: &str,
    ground: Ground,
    color_level: super::palette::ColorLevel,
) -> Vec<Line> {
    if let Some(lines) = highlight_to_line_spans(code, lang, ground, color_level) {
        lines.into_iter().map(Line::new).collect()
    } else {
        // 폴백: 원문 한 줄에 우리 줄 하나. `split('\n')` 이 아니라 `lines()` 다
        // — pulldown-cmark 가 주는 담장 본문은 개행으로 끝나므로 `split` 이면
        // 유령 빈 줄이 하나 더 붙는다.
        let mut result: Vec<Line> = code.lines().map(Line::from_text).collect();
        if result.is_empty() {
            result.push(Line::from_text(String::new()));
        }
        result
    }
}

/// [`highlight_code_lines_on`] with a palette handed in alone — measured, or
/// nothing known.
#[cfg(test)]
pub(crate) fn highlight_code_to_lines_with_level(
    code: &str,
    lang: &str,
    palette: Option<super::palette::TerminalPalette>,
    color_level: super::palette::ColorLevel,
) -> Vec<Line> {
    highlight_code_lines_on(code, lang, Ground::from(palette), color_level)
}

#[cfg(test)]
mod tests {
    use super::{foreground_style_for_scopes_with_level, highlight_code_to_lines, production_color_level, Color};

    fn plain(lines: &[super::Line]) -> Vec<String> {
        lines.iter().map(super::Line::plain).collect()
    }

    /// 아는 언어는 색이 붙는다 — 그리고 원문은 한 글자도 잃지 않는다.
    #[test]
    fn a_known_language_gains_colour_without_losing_text() {
        let lines = highlight_code_to_lines("fn main() {}\n", "rust");
        assert_eq!(plain(&lines), vec!["fn main() {}"]);
        assert!(
            lines[0].spans.iter().any(|span| span.style.fg.is_some()),
            "rust should have coloured spans: {:?}",
            lines[0].spans
        );
    }

    #[test]
    fn named_ansi_gives_syntax_categories_separate_slots() {
        let theme = super::named_ansi_syntax_theme();
        let highlighter = super::Highlighter::new(theme);
        for (scope, slot) in [
            ("keyword.control", 5),
            ("storage.modifier", 5),
            ("entity.name.function", 4),
            ("variable.function", 4),
            ("string.quoted", 2),
            ("constant.numeric", 3),
            ("constant.language", 3),
            ("entity.name.struct", 6),
            ("support.type", 6),
            ("variable.parameter", 1),
            ("entity.name.tag", 1),
            ("support.macro", 1),
        ] {
            let scope_path = [super::Scope::new(scope).expect("valid scope")];
            let ink = highlighter.style_for_stack(&scope_path).foreground;
            assert_eq!(super::convert_syntect_color(ink), Some(Color::Base(slot)), "{scope}");
        }
    }

    #[test]
    fn rgb_syntax_keeps_its_contrast_when_only_the_ground_lightness_is_known() {
        use crate::tui::{ground, palette, style, theme};
        if !style::in_fresh_run_with_and_without(
            "tui::highlight::tests::rgb_syntax_keeps_its_contrast_when_only_the_ground_lightness_is_known",
            &[("COLORTERM", "truecolor")], &[],
        ) {
            return;
        }
        let _ = theme::set(theme::find_builtin("dracula").expect("Dracula"));
        let highlighted = |ground| super::highlight_code_lines_on(
            "fn main() { let msg = \"ok\"; let answer = 42; }", "rust", ground, palette::ColorLevel::TrueColor,
        );
        let raw = highlighted(ground::Ground::Unknown);
        let bg = ground::stand_in(true);
        let floor = palette::MIN_SECONDARY_CONTRAST;
        let rgbs = |rows: Vec<super::Line>| -> Vec<(u8, u8, u8)> {
            rows.into_iter().flat_map(|row| row.spans).filter_map(|span| match span.style.fg {
                Some(Color::Rgb(r, g, b)) => Some((r, g, b)),
                _ => None,
            }).collect()
        };
        assert!(rgbs(raw).into_iter().any(|ink| palette::contrast_ratio(ink, bg) < floor));
        let fitted = rgbs(highlighted(ground::Ground::Lightness { light: true }));
        assert!(!fitted.is_empty());
        for ink in fitted {
            assert!(palette::contrast_ratio(ink, bg) >= floor, "{ink:?} on {bg:?}");
        }
    }

    /// mocha 는 RGB 테마다 — 팔레트 번호가 아니라 트루컬러가 나가야 한다.
    #[test]
    fn the_terminal_syntax_theme_draws_in_ansi_slots() {
        let lines = highlight_code_to_lines("fn main() {}\n", "rust");
        assert!(lines[0].spans.iter().any(|span| span.style.fg.is_some()));
        assert!(
            lines[0]
                .spans
                .iter()
                .filter_map(|span| span.style.fg)
                .all(|color| matches!(color, Color::Base(0..=7) | Color::Indexed(0..=15))),
            "the terminal theme uses terminal slots: {:?}",
            lines[0].spans
        );
    }

    #[test]
    fn the_active_theme_exposes_table_model_and_path_foregrounds() {
        assert_eq!(
            foreground_style_for_scopes_with_level(
                &["entity.name.type", "support.type", "variable"],
                None,
                production_color_level(None)
            )
            .and_then(|style| style.fg),
            Some(Color::Rgb(249, 226, 175))
        );
        assert_eq!(
            foreground_style_for_scopes_with_level(
                &["string", "markup.underline.link"],
                None,
                production_color_level(None)
            )
            .and_then(|style| style.fg),
            Some(Color::Rgb(166, 227, 161))
        );
    }

    /// 모르는 언어는 평문으로 떨어진다 — 색 없는 스팬 하나씩.
    #[test]
    fn an_unknown_language_falls_back_to_plain_lines() {
        let lines = highlight_code_to_lines("one\ntwo\n", "totally-not-a-language");
        assert_eq!(plain(&lines), vec!["one", "two"]);
        for line in &lines {
            assert!(line.spans.iter().all(|span| span.style == super::Style::new()));
        }
    }

    /// 폴백은 `lines()` 를 쓴다 — 꼬리 개행이 유령 빈 줄을 만들지 않는다.
    #[test]
    fn the_fallback_drops_the_phantom_trailing_line() {
        assert_eq!(plain(&highlight_code_to_lines("only\n", "nope")).len(), 1);
    }

    /// 빈 입력은 빈 줄 하나다.
    #[test]
    fn empty_code_is_one_empty_line() {
        assert_eq!(plain(&highlight_code_to_lines("", "rust")), vec![""]);
    }

    /// 별칭 표 — 원본이 손으로 기운 것들.
    #[test]
    fn patched_aliases_resolve() {
        for (alias, canonical, source) in [
            ("golang", "go", "package main"),
            ("python3", "python", "def name():"),
            ("shell", "bash", "if true; then echo ok; fi"),
            ("csharp", "c#", "class Example {}"),
            ("c-sharp", "c#", "class Example {}"),
            ("cu", "cpp", "int value = 0;"),
            ("ixx", "cpp", "int value = 0;"),
        ] {
            let expected = highlight_code_to_lines(source, canonical);
            assert!(expected[0].spans.iter().any(|span| span.style.fg.is_some()), "{canonical}");
            assert_eq!(highlight_code_to_lines(source, alias), expected, "{alias}");
        }
    }

    /// 한계를 넘는 줄은 강조를 건너뛴다 — 4 KiB 초과 한 줄.
    #[test]
    fn an_overlong_line_skips_highlighting() {
        let long = "a".repeat(super::MAX_HIGHLIGHT_LINE_BYTES + 1);
        let code = format!("{long}\n");
        let lines = highlight_code_to_lines(&code, "rust");
        assert_eq!(lines.len(), 1);
        assert!(lines[0].spans.iter().all(|span| span.style.fg.is_none()));
    }

    /// 강조된 줄에서도 개행은 스팬에 남지 않는다.
    #[test]
    fn newlines_never_reach_the_spans() {
        let lines = highlight_code_to_lines("let a = 1;\nlet b = 2;\n", "rust");
        assert_eq!(lines.len(), 2);
        for line in &lines {
            for span in &line.spans {
                assert!(!span.text.contains('\n') && !span.text.contains('\r'));
            }
        }
    }

    /// 빈 줄은 빈 스팬 하나를 지킨다(`highlighted_line_spans` 의 마지막 분기).
    #[test]
    fn a_blank_source_line_keeps_one_empty_span() {
        let lines = highlight_code_to_lines("let a = 1;\n\nlet b = 2;\n", "rust");
        assert_eq!(plain(&lines), vec!["let a = 1;", "", "let b = 2;"]);
        assert_eq!(lines[1].spans.len(), 1);
        assert!(lines[1].spans[0].text.is_empty());
    }
}

/// The footer asks for its accent colours on every paint (t-48216): the theme
/// answers a scope list once.
#[cfg(test)]
mod scope_style_tests {
    use super::{foreground_style_for_scopes_with_level, production_color_level, HIGHLIGHTERS_BUILT};

    #[test]
    fn a_scope_list_asks_the_theme_once() {
        let scopes = ["markup.heading.scope-style-test", "keyword"];
        let before = HIGHLIGHTERS_BUILT.with(std::cell::Cell::get);
        let level = production_color_level(None);
        let first = foreground_style_for_scopes_with_level(&scopes, None, level);
        for _ in 0..8 {
            assert_eq!(foreground_style_for_scopes_with_level(&scopes, None, level), first);
        }
        let built = HIGHLIGHTERS_BUILT.with(std::cell::Cell::get) - before;
        assert!(built <= 1, "{built} highlighters were built for one scope list");
    }


}
