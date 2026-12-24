//! `›` 컴포저 — 여러 줄 편집기. 줄은 `'\n'` 사이의 글이고(화면에서 접힌 행이 아니다)
//! Home/End·Ctrl+U/K·↑/↓ 는 커서가 선 줄을 본다.
//!
//! UTF-8 안전이 요점이다. 커서는 **바이트 오프셋**이지만 이동은 언제나 문자
//! 경계로만 한다. 한글은 한 음절이 한 `char` 이고 표시 폭이 둘이므로, 화면
//! 좌표 계산은 `unicode-width` 로 따로 잰다 — IME 조합이 끝나 확정된 글자만
//! 여기 들어온다(터미널이 조합 중 바이트를 부분으로 흘려도 crossterm 이
//! 완성된 `KeyCode::Char` 로만 준다).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::ansi::{char_width, str_width, Color, Line, Span, Style};
use super::clipboard_paste::normalize_pasted_path;
use super::footer_hints::{INDENT, SEPARATOR};
use super::keymap::{KEY_ENTER, KEY_ESC, KEY_SEARCH};
use super::{palette, strings};
use crate::effort::Effort;

/// High-effort tiers that give the composer a distinct static prompt caret.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

    #[must_use]
    pub fn caret_span(self) -> Span {
        let color = match self {
            Self::Max => Color::Rgb(255, 178, 66),
            Self::Ultra => Color::Rgb(186, 130, 255),
            Self::Smart => Color::Rgb(80, 210, 190),
        };
        Span::new(self.prompt_glyph(), Style::new().fg(color).bold())
    }

    #[must_use]
    const fn prompt_glyph(self) -> &'static str {
        match self {
            Self::Max => CARET,
            Self::Ultra => zerocode_core::zo_composer::ULTRA_CARET,
            Self::Smart => zerocode_core::zo_composer::SMART_CARET,
        }
    }
}

#[must_use]
pub const fn idle_border_style() -> Style {
    Style::new().fg(Color::Rgb(128, 128, 128))
}

/// 컴포저 caret **글자 하나**. 캡처의 `›` 그대로.
///
/// 뒤의 빈칸은 여기 없다 — codex 는 그 둘을 다른 스팬으로 낸다. 마커는
/// `buf.set_span(textarea_rect.x - LIVE_PREFIX_COLS, …, &prompt, …)` 로
/// 두 칸 왼쪽에 **한 글자만** 찍히고(`bottom_pane/chat_composer.rs`,
/// `prompt` 는 `"›".bold()` 또는 tier 의 `prompt_glyph()` — `"›"`/`"»"`),
/// 남는 한 칸은 아무 스타일도 없는 텍스트 영역의 여백이다
/// (`ui_consts.rs::LIVE_PREFIX_COLS = 2`).
///
/// 캡처가 그 경계를 그대로 증언한다 —
/// `codex-tui-v0.150.1-status.bin`·`…-inventory.bin` 의 컴포저 행:
///
/// ```text
/// ESC[1m › ESC[22m " " ESC[2m Ask Codex to do anything
/// ```
///
/// tier 색이 붙은 갈래도 같다(`codex-tui-v0.149.1-turn.bin`):
///
/// ```text
/// ESC[1m ESC[38;2;255;178;66;49m › ESC[22m ESC[39;49m " " ESC[2m Ask Codex to do anything
/// ```
///
/// 굵기와 색은 `›` 에서 **끝난다**. 빈칸까지 한 스팬으로 묶으면 그 칸이 색을
/// 물려받아 SGR 이 한 칸 길어진다 — 눈에는 같아 보여도 바이트가 다르고,
/// 그것이 `docs/codex-tui-mechanics.md` 의 잔여 ① 이었다.
pub use zerocode_core::zo_composer::CARET;
/// 마커와 본문 사이의 빈칸 — 스타일 없는 스팬 하나. [`CARET`] 참고.
pub const CARET_GAP: &str = " ";
/// caret 이 먹는 **칸** 수. `›` 는 UTF-8 3바이트지만 한 칸이고, 뒤 빈칸까지
/// 두 칸이다 — 바이트로 재면 본문 자리가 두 칸 좁아진다.
pub const CARET_WIDTH: usize = 2;

/// 컴포저가 제출할 텍스트와 이미지 첨부. 이미지는 PNG 임시 파일로 보관하다가
/// 세션 입력 경계에서 base64 이미지 블록으로 바뀐다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Submission {
    pub text: String,
    pub image_paths: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LocalImage {
    placeholder: String,
    path: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StashAction {
    Stashed,
    Restored,
    Empty,
}

const HISTORY_FILE_NAME: &str = "history.jsonl";

/// 기록 파일에서 걸어갈 수 있는 끝부분의 크기. 파일은 모든 세션이 보낸 글을 담고 줄지
/// 않는데(열 달 쓴 기계에서 26 MB, 2만 행), 패인마다 첫 화면 전에 읽는다.
const HISTORY_TAIL_BYTES: usize = 2 * 1024 * 1024;

/// Codex-compatible global history row. Keeping the same three fields makes
/// `~/.zo/history.jsonl` inspectable with the same tools as Codex's file.
#[derive(Debug, serde::Deserialize, serde::Serialize)]
struct HistoryEntry {
    session_id: String,
    ts: u64,
    text: String,
}

#[derive(Debug)]
struct HistoryFile {
    path: PathBuf,
    session_id: String,
}

/// 기록에서 사람이 걸어갈 수 있는 한 행.
#[derive(Debug)]
enum HistoryRow {
    /// 전역 기록 파일의 한 행 — 자리만 들고, 본문은 그 행으로 걸어갈 때 읽는다.
    Stored { offset: u64, len: usize },
    /// 이 세션이 쥐는 본문 — 재개한 대화의 사람 턴과 여기서 제출한 것.
    Held(String),
}

/// The search in earlier prompts, open over the draft (Codex
/// `history_search.rs`). The draft itself is not touched until a prompt is
/// kept, so closing the search leaves it with its cursor and pictures.
#[derive(Debug)]
struct PromptSearch {
    query: String,
    /// Newest first, each text once: its lower case, and the text.
    prompts: Vec<(String, String)>,
    found: Option<usize>,
}

impl PromptSearch {
    fn found(&self) -> Option<&str> {
        self.found.map(|at| self.prompts[at].1.as_str())
    }

    fn first_match(&self, mut places: impl Iterator<Item = usize>) -> Option<usize> {
        let words = self.query.to_lowercase();
        if words.is_empty() {
            return None;
        }
        places.find(|&at| self.prompts[at].0.contains(&words))
    }

    fn retype(&mut self, change: impl FnOnce(&mut String)) {
        change(&mut self.query);
        self.found = self.first_match(0..self.prompts.len());
    }

    /// At the oldest match, that one stays.
    fn older(&mut self) {
        if let Some(found) = self.found {
            self.found = self.first_match(found + 1..self.prompts.len()).or(self.found);
        }
    }

    fn newer(&mut self) {
        if let Some(found) = self.found {
            self.found = self.first_match((0..found).rev()).or(self.found);
        }
    }
}

/// How long the composer will wait for a pasted path to prove it is an image.
///
/// Generous for a local decode (measured in microseconds even for a 2 GiB
/// file) and short enough that a path which cannot answer never becomes a
/// freeze the keyboard cannot escape.
const IMAGE_PROBE_BUDGET: std::time::Duration = std::time::Duration::from_millis(100);

/// Whether `path` decodes as an image, giving up after `budget`.
///
/// The probe runs on its own thread because both halves of it — the metadata
/// call and the open — can block indefinitely on a path the user did not
/// choose carefully. On timeout the thread is left behind rather than waited
/// on: it is a single thread parked in the kernel that ends when the mount or
/// reader does, and leaking one is strictly better than freezing the UI.
fn decodes_as_image_within(path: &std::path::Path, budget: std::time::Duration) -> bool {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let probe = path.to_path_buf();
    if std::thread::Builder::new()
        .name("zo-image-probe".to_string())
        .spawn(move || {
            // A FIFO, socket, or device node is never an image, and asking the
            // decoder to open one is what hangs. Reject by file type first.
            let regular = std::fs::metadata(&probe).is_ok_and(|meta| meta.is_file());
            let _ = tx.send(regular && image::image_dimensions(&probe).is_ok());
        })
        .is_err()
    {
        return false;
    }
    rx.recv_timeout(budget).unwrap_or(false)
}

/// 편집 상태 + 제출 히스토리.
#[derive(Debug, Default)]
pub struct Composer {
    text: String,
    /// 커서의 바이트 오프셋. 언제나 문자 경계에 있다.
    cursor: usize,
    history: Vec<HistoryRow>,
    /// `None` for secondary/test composers; the interactive app binds this to
    /// the one global `~/.zo/history.jsonl` store.
    history_file: Option<HistoryFile>,
    /// 히스토리를 훑는 중이면 그 인덱스와, 훑기 전 편집 중이던 원문.
    browsing: Option<usize>,
    draft: String,
    /// 훑기 전 원고에 붙어 있던 이미지 — 원고로 돌아오면 [`Self::draft`] 와 함께 되돌린다.
    draft_images: Vec<LocalImage>,
    images: Vec<LocalImage>,
    stash: Option<(String, Vec<LocalImage>)>,
    stash_cursor: usize,
    search: Option<PromptSearch>,
    /// 초안이 화면에 다 들어가지 못할 때 상자 위로 밀려난 초안 행의 수. 캐럿이 보이는
    /// 행들 안에서 움직이는 동안은 그대로 두고, 밖으로 나갈 때만 옮긴다 — codex 의
    /// `TextAreaState::scroll` 과 같다. 그리는 길이 `&self` 라 안에서 고쳐야 하고, 어느
    /// 스레드가 읽어도 되도록 원자값으로 둔다.
    scroll: AtomicUsize,
}

impl Composer {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Interactive composer bound to the canonical per-user Zo history.
    #[must_use]
    pub(crate) fn for_session(session_id: &str, seed: Vec<String>) -> Self {
        Self::with_history_file(
            runtime::default_config_home().join(HISTORY_FILE_NAME),
            session_id,
            seed,
        )
    }

    fn with_history_file(
        path: PathBuf,
        session_id: impl Into<String>,
        seed: Vec<String>,
    ) -> Self {
        let session_id = session_id.into();
        let mut composer = Self {
            history: index_history(&path),
            history_file: Some(HistoryFile { path, session_id }),
            ..Self::default()
        };
        for entry in seed {
            composer.push_history(entry.trim());
        }
        composer
    }

    /// Rebind `/resume` to its session id and authoritative transcript seed.
    /// Reloading also includes prompts appended by another Zo process since
    /// this composer started.
    pub(crate) fn bind_session(&mut self, session_id: &str, seed: Vec<String>) {
        let path = self.history_file.as_ref().map_or_else(
            || runtime::default_config_home().join(HISTORY_FILE_NAME),
            |history| history.path.clone(),
        );
        *self = Self::with_history_file(path, session_id, seed);
    }

    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// An image is attached to the draft.
    #[must_use]
    pub fn has_images(&self) -> bool {
        !self.images.is_empty()
    }

    #[must_use]
    pub const fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn insert_char(&mut self, ch: char) {
        self.text.insert(self.cursor, ch);
        self.cursor += ch.len_utf8();
        self.browsing = None;
    }

    pub fn insert_str(&mut self, text: &str) {
        self.text.insert_str(self.cursor, text);
        self.cursor += text.len();
        self.browsing = None;
    }

    /// Replace `range` with `text`, cursor and attachments kept sane — the
    /// `@` popup's completion road (codex `TextArea::replace_range`).
    ///
    /// The cursor stays where it points: before the range it does not move,
    /// inside or at the range's end it lands after the replacement, past the
    /// range it shifts by the length difference. An image placeholder that
    /// the range cuts through loses its attachment, as a deletion would.
    pub fn replace_range(&mut self, range: std::ops::Range<usize>, text: &str) {
        let range = range.start.min(self.text.len())..range.end.min(self.text.len());
        let range = self.boundary_before(range.start)..self.boundary_before(range.end);
        if self.cursor >= range.end {
            self.cursor = self.cursor - range.end + range.start + text.len();
        } else if self.cursor > range.start {
            self.cursor = range.start + text.len();
        }
        self.text.replace_range(range, text);
        self.remove_missing_images();
        self.browsing = None;
    }

    /// Put the cursor at byte `at`, pulled back to a character boundary.
    pub fn set_cursor(&mut self, at: usize) {
        self.cursor = self.boundary_before(at);
    }

    /// The `@token` the cursor is on — codex
    /// `completion_target::current_prefixed_token_range(textarea, '@', allow_empty)`.
    ///
    /// A token is one whitespace-delimited word that starts with `@`. The
    /// cursor is on it anywhere from its `@` to just past its last character,
    /// and — codex's "token affinity" — one horizontal separator past it too,
    /// which is where a completion leaves the cursor. A cursor that stands
    /// right before a word belongs to that word, not the one before. The
    /// range covers the `@`; the string does not. A second `@` inside the word
    /// stays part of it (`@scope/pkg@latest`, `@icon@2x.png`), a word with `@`
    /// in its middle is no token (`foo@bar`), and a bare `@` is the empty
    /// query only while nothing follows it — `test @ world` is prose.
    #[must_use]
    pub fn at_token(&self) -> Option<(std::ops::Range<usize>, String)> {
        let cursor = self.cursor.min(self.text.len());
        let before = self.text[..cursor].chars().next_back();
        let at = self.text[cursor..].chars().next();
        let start = if before.is_some_and(|ch| !ch.is_whitespace()) {
            self.word_start(cursor)
        } else if at.is_some_and(|ch| !ch.is_whitespace()) {
            cursor
        } else {
            // On or past one separator: the word it follows, if any.
            let separator = before.filter(|ch| ch.is_whitespace() && !is_line_break(*ch))?;
            let word_end = cursor - separator.len_utf8();
            if self.text[..word_end]
                .chars()
                .next_back()
                .is_none_or(char::is_whitespace)
            {
                return None;
            }
            self.word_start(word_end)
        };
        let end = self.text[start..]
            .char_indices()
            .find(|(_, ch)| ch.is_whitespace())
            .map_or(self.text.len(), |(at, _)| start + at);
        let token = self.text[start..end].strip_prefix('@')?;
        if token.is_empty() && self.text[end..].chars().any(|ch| !ch.is_whitespace()) {
            return None;
        }
        Some((start..end, token.to_string()))
    }

    /// The byte where the word that `inside` is in (or just past) begins.
    fn word_start(&self, inside: usize) -> usize {
        self.text[..inside]
            .char_indices()
            .rev()
            .find(|(_, ch)| ch.is_whitespace())
            .map_or(0, |(at, ch)| at + ch.len_utf8())
    }

    /// `at`, or the start of the character it points into.
    fn boundary_before(&self, at: usize) -> usize {
        let mut at = at.min(self.text.len());
        while !self.text.is_char_boundary(at) {
            at -= 1;
        }
        at
    }

    /// Text the person pasted, made safe for a composer that writes its
    /// bytes straight to the terminal — see `normalize_pasted_text`.
    pub fn insert_pasted(&mut self, text: &str) {
        self.insert_str(&normalize_pasted_text(text));
    }

    /// 앞 글자 지우기. 문자 경계로만 물러난다.
    pub fn backspace(&mut self) {
        let Some(previous) = self.previous_boundary(self.cursor) else {
            return;
        };
        if self.remove_image_intersecting(previous..self.cursor) {
            return;
        }
        self.text.replace_range(previous..self.cursor, "");
        self.cursor = previous;
        self.browsing = None;
    }

    /// 커서 위 글자 지우기.
    pub fn delete(&mut self) {
        let Some(next) = self.next_boundary(self.cursor) else {
            return;
        };
        if self.remove_image_intersecting(self.cursor..next) {
            return;
        }
        self.text.replace_range(self.cursor..next, "");
        self.browsing = None;
    }

    pub fn left(&mut self) {
        if let Some(previous) = self.previous_boundary(self.cursor) {
            self.cursor = previous;
        }
    }

    pub fn right(&mut self) {
        if let Some(next) = self.next_boundary(self.cursor) {
            self.cursor = next;
        }
    }

    pub fn home(&mut self) {
        self.cursor = self.line_start();
    }

    pub fn end(&mut self) {
        self.cursor = self.line_end();
    }

    /// 낱말 하나 왼쪽으로 — 공백을 먼저 건너뛰고 그다음 비공백을 지난다.
    pub fn word_left(&mut self) {
        while let Some(previous) = self.previous_boundary(self.cursor) {
            if self.text[previous..self.cursor].starts_with(' ') {
                self.cursor = previous;
            } else {
                break;
            }
        }
        while let Some(previous) = self.previous_boundary(self.cursor) {
            if self.text[previous..self.cursor].starts_with(' ') {
                break;
            }
            self.cursor = previous;
        }
    }

    pub fn word_right(&mut self) {
        while let Some(next) = self.next_boundary(self.cursor) {
            if self.text[self.cursor..next].starts_with(' ') {
                self.cursor = next;
            } else {
                break;
            }
        }
        while let Some(next) = self.next_boundary(self.cursor) {
            if self.text[self.cursor..next].starts_with(' ') {
                break;
            }
            self.cursor = next;
        }
    }

    /// 커서 앞의 낱말 하나 지우기 (Ctrl-W).
    pub fn kill_word_left(&mut self) {
        let end = self.cursor;
        self.word_left();
        self.text.replace_range(self.cursor..end, "");
        self.remove_missing_images();
        self.browsing = None;
    }

    /// 커서 줄에서 커서 앞을 지운다 (Ctrl-U). 줄 맨 앞이면 앞의 `'\n'` 하나를 지워,
    /// 거듭 누르면 윗줄로 이어 간다.
    pub fn kill_to_start(&mut self) {
        let line = self.line_start();
        let start = if line == self.cursor { line.saturating_sub(1) } else { line };
        self.text.replace_range(start..self.cursor, "");
        self.cursor = start;
        self.remove_missing_images();
        self.browsing = None;
    }

    /// 커서 줄에서 커서 뒤를 지운다 (Ctrl-K). 줄 끝이면 뒤의 `'\n'` 하나를 지워,
    /// 거듭 누르면 아랫줄로 이어 간다.
    pub fn kill_to_end(&mut self) {
        let line = self.line_end();
        let end = if line == self.cursor { (line + 1).min(self.text.len()) } else { line };
        self.text.replace_range(self.cursor..end, "");
        self.remove_missing_images();
        self.browsing = None;
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
        self.browsing = None;
        self.images.clear();
    }

    pub fn stash_or_restore(&mut self) -> StashAction {
        if self.is_empty() && !self.has_images() {
            let Some((text, images)) = self.stash.take() else {
                return StashAction::Empty;
            };
            self.text = text;
            self.images = images;
            self.cursor = self.stash_cursor;
            self.browsing = None;
            return StashAction::Restored;
        }

        self.stash = Some((std::mem::take(&mut self.text), std::mem::take(&mut self.images)));
        self.stash_cursor = std::mem::take(&mut self.cursor);
        self.browsing = None;
        self.scroll.store(0, Ordering::Relaxed);
        StashAction::Stashed
    }

    /// Replace the current draft with a previously queued submission.
    ///
    /// The text already contains Codex-style image placeholders, so restoring
    /// must rebuild the attachment records without inserting the labels a
    /// second time.
    pub fn restore_submission(&mut self, submission: Submission) {
        self.text = submission.text;
        self.cursor = self.text.len();
        self.browsing = None;
        self.images = submission
            .image_paths
            .into_iter()
            .enumerate()
            .map(|(index, path)| LocalImage {
                placeholder: image_placeholder(index + 1),
                path,
            })
            .collect();
    }

    /// Insert a Codex-style local image placeholder and hold its PNG for submission.
    pub fn attach_image(&mut self, path: PathBuf) {
        let placeholder = image_placeholder(self.images.len() + 1);
        self.insert_str(&placeholder);
        self.images.push(LocalImage { placeholder, path });
    }

    /// Attach a pasted path only when the image decoder recognizes its file.
    ///
    /// Returns `false` for ordinary paths, missing files, and multi-token
    /// pastes so the event handler can insert the original text unchanged.
    ///
    /// The decode probe is **bounded**. It runs on the event loop, and opening
    /// an arbitrary pasted path can block forever — a FIFO, a stalled NFS/SMB
    /// mount, a device node. Measured: a paste of a FIFO path froze the whole
    /// TUI with no way back from the keyboard, and killing it from outside left
    /// the user's shell in raw mode because the teardown never ran. A real
    /// image answers far inside the budget (a 2 GiB file returned with no
    /// delay — the decoder reads the header, not the body), so anything that
    /// does not answer in time is text as far as the composer is concerned.
    pub fn handle_paste_image_path(&mut self, pasted: &str) -> bool {
        let Some(path) = normalize_pasted_path(pasted) else {
            return false;
        };
        if !decodes_as_image_within(&path, IMAGE_PROBE_BUDGET) {
            return false;
        }
        self.attach_image(path);
        true
    }

    /// The draft out — its text and attachments — leaving the composer
    /// empty and the history as it was: text set aside, not sent.
    pub fn take_draft(&mut self) -> Submission {
        let text = std::mem::take(&mut self.text);
        let images = std::mem::take(&mut self.images);
        self.cursor = 0;
        self.browsing = None;
        Submission {
            text,
            image_paths: images.into_iter().map(|image| image.path).collect(),
        }
    }

    /// 제출 — 본문과 이미지 첨부를 꺼내고 텍스트는 히스토리에 남긴다.
    pub fn submit(&mut self) -> Submission {
        let submission = self.take_draft();
        let trimmed = submission.text.trim();
        if !trimmed.is_empty() {
            self.push_history(trimmed);
            if let Some(history) = &self.history_file {
                if let Err(error) = append_history(history, trimmed) {
                    eprintln!(
                        "zo: could not append composer history {}: {error}",
                        history.path.display()
                    );
                }
            }
        }
        submission
    }

    /// 이전 제출로. 히스토리 끝이면 아무것도 하지 않는다.
    pub fn history_prev(&mut self) {
        if self.history.is_empty() {
            return;
        }
        let index = match self.browsing {
            None => {
                self.draft = self.text.clone();
                self.draft_images = std::mem::take(&mut self.images);
                self.history.len() - 1
            }
            Some(0) => return,
            Some(index) => index - 1,
        };
        self.browsing = Some(index);
        self.text = self.history_text(index);
        self.cursor = self.text.len();
        self.images.clear();
    }

    /// 다음 제출로. 끝까지 오면 훑기 전 원고로 돌아간다.
    pub fn history_next(&mut self) {
        let Some(index) = self.browsing else {
            return;
        };
        if index + 1 >= self.history.len() {
            self.browsing = None;
            self.text = std::mem::take(&mut self.draft);
            self.cursor = self.text.len();
            self.images = std::mem::take(&mut self.draft_images);
            return;
        }
        self.browsing = Some(index + 1);
        self.text = self.history_text(index + 1);
        self.cursor = self.text.len();
        self.images.clear();
    }

    /// Opens the search in earlier prompts: this conversation's own, then the
    /// rows of the history file that ↑ walks, read here once.
    pub fn open_search(&mut self) {
        let mut earlier = Vec::new();
        if let Some(file) = &self.history_file {
            each_stored_row(&file.path, |_, text| earlier.push(text));
        }
        earlier.extend(self.history.iter().filter_map(|row| match row {
            HistoryRow::Held(text) => Some(text.clone()),
            HistoryRow::Stored { .. } => None,
        }));
        let mut seen = HashSet::new();
        let prompts = earlier
            .into_iter()
            .rev()
            .filter(|text| seen.insert(text.clone()))
            .map(|text| (text.to_lowercase(), text))
            .collect();
        self.search = Some(PromptSearch { query: String::new(), prompts, found: None });
    }

    #[must_use]
    pub const fn is_searching(&self) -> bool {
        self.search.is_some()
    }

    pub fn close_search(&mut self) {
        self.search = None;
    }

    /// One key for the open search, which reads every key; `false` when no
    /// search is open. Enter keeps the prompt it found as the draft and sends
    /// nothing.
    pub fn search_key(&mut self, key: &KeyEvent) -> bool {
        let Some(search) = self.search.as_mut() else {
            return false;
        };
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        match (key.code, control && !alt) {
            (KeyCode::Esc, _) | (KeyCode::Char('c' | 'C'), true) => self.close_search(),
            (KeyCode::Enter, _) => self.keep_found(),
            (KeyCode::Up, _) | (KeyCode::Char('r' | 'R'), true) => search.older(),
            (KeyCode::Down, _) | (KeyCode::Char('s' | 'S'), true) => search.newer(),
            (KeyCode::Backspace, _) | (KeyCode::Char('h' | 'H'), true) => search.retype(|query| {
                query.pop();
            }),
            (KeyCode::Char('u' | 'U'), true) => search.retype(String::clear),
            // AltGr arrives on Windows as Control with Alt, so that one types.
            (KeyCode::Char(ch), false) if control == alt => search.retype(|query| query.push(ch)),
            _ => {}
        }
        true
    }

    /// Pasted text joins the query; `false` when no search is open.
    pub fn search_paste(&mut self, text: &str) -> bool {
        let Some(search) = self.search.as_mut() else {
            return false;
        };
        search.retype(|query| query.push_str(&normalize_pasted_text(text)));
        true
    }

    fn keep_found(&mut self) {
        let found = self.search.as_ref().and_then(PromptSearch::found).map(str::to_string);
        if let Some(prompt) = found {
            self.close_search();
            self.clear();
            self.insert_str(&prompt);
        }
    }

    /// What the search's row says under the box, in place of the key hints.
    #[must_use]
    pub fn search_line(&self, width: usize) -> Option<Line> {
        let search = self.search.as_ref()?;
        let mut spans = vec![Span::raw(INDENT), Span::dim(strings::SEARCH_LABEL)];
        if !search.query.is_empty() {
            spans.extend([Span::raw(search.query.replace('\n', " ")), Span::dim(SEPARATOR)]);
            if search.found.is_some() {
                spans.extend([
                    Span::bold(KEY_ENTER),
                    Span::dim(strings::SEARCH_KEEP),
                    Span::dim(SEPARATOR),
                    Span::bold(KEY_SEARCH),
                    Span::dim(strings::SEARCH_OLDER),
                ]);
            } else {
                spans.push(Span::dim(format!("no match in the last {} prompts", search.prompts.len())));
            }
            spans.push(Span::dim(SEPARATOR));
        }
        spans.extend([Span::bold(KEY_ESC), Span::dim(strings::SEARCH_CANCEL)]);
        Some(Line::new(spans).truncated(width))
    }

    /// The text in the box and the cursor in it: the prompt the search found,
    /// else the draft.
    fn shown(&self) -> (&str, usize) {
        self.search
            .as_ref()
            .and_then(PromptSearch::found)
            .map_or((self.text.as_str(), self.cursor), |prompt| (prompt, prompt.len()))
    }

    /// ↑ — 윗줄의 같은 화면 열로. 윗줄이 없거나, 불러온 제출의 맨 앞이나 끝에 커서가
    /// 있으면 이전 제출로 간다(codex `should_handle_navigation`).
    pub fn up(&mut self) {
        let start = self.line_start();
        if start == 0 || self.on_recalled_edge() {
            self.history_prev();
            return;
        }
        let above = self.text[..start - 1].rfind('\n').map_or(0, |at| at + 1);
        self.cursor = self.at_column(above, start - 1, self.column());
    }

    /// ↓ — 아랫줄의 같은 화면 열로. 아랫줄이 없으면 [`Self::history_next`].
    pub fn down(&mut self) {
        let end = self.line_end();
        if end == self.text.len() || self.on_recalled_edge() {
            self.history_next();
            return;
        }
        let below = end + 1;
        let below_end = self.text[below..].find('\n').map_or(self.text.len(), |at| below + at);
        self.cursor = self.at_column(below, below_end, self.column());
    }

    /// 불러온 제출이 그대로이고 커서가 그 맨 앞이나 끝에 있다.
    fn on_recalled_edge(&self) -> bool {
        self.browsing.is_some() && (self.cursor == 0 || self.cursor == self.text.len())
    }

    /// 커서 줄의 시작 — 앞선 `'\n'` 바로 뒤.
    fn line_start(&self) -> usize {
        self.text[..self.cursor].rfind('\n').map_or(0, |at| at + 1)
    }

    /// 커서 줄의 끝 — 그 줄의 `'\n'` 자리, 없으면 글의 끝.
    fn line_end(&self) -> usize {
        self.text[self.cursor..].find('\n').map_or(self.text.len(), |at| self.cursor + at)
    }

    /// 커서가 제 줄에서 선 화면 열.
    fn column(&self) -> usize {
        str_width(&self.text[self.line_start()..self.cursor])
    }

    /// `start..end` 줄에서 화면 열이 `column` 을 넘지 않는 마지막 문자 경계.
    fn at_column(&self, start: usize, end: usize, column: usize) -> usize {
        let mut width = 0;
        for (at, ch) in self.text[start..end].char_indices() {
            width += char_width(ch);
            if width > column {
                return start + at;
            }
        }
        end
    }

    /// 기록 끝에 한 행을 더한다 — 빈 줄과 바로 앞 행과 같은 줄은 더하지 않는다.
    fn push_history(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let last = self.history.len().checked_sub(1).map(|index| self.history_text(index));
        if last.as_deref() != Some(text) {
            self.history.push(HistoryRow::Held(text.to_string()));
        }
    }

    /// `index` 행의 본문. 파일에 있는 행은 지금 읽는다 — 기록 파일은 뒤에 붙기만
    /// 하므로 행의 자리는 움직이지 않는다. 누가 파일을 통째로 갈아 놓아 그 자리가 더는
    /// 행으로 읽히지 않으면 빈 행으로 걷는다.
    fn history_text(&self, index: usize) -> String {
        match &self.history[index] {
            HistoryRow::Held(text) => text.clone(),
            HistoryRow::Stored { offset, len } => self
                .history_file
                .as_ref()
                .and_then(|file| {
                    core_types::paths::read_private_file_range(&file.path, *offset, *len).ok()
                })
                .and_then(|bytes| parse_history_row(&bytes))
                .map(|entry| entry.text)
                .unwrap_or_default(),
        }
    }

    #[cfg(test)]
    fn resident_history_bytes(&self) -> usize {
        self.history
            .iter()
            .map(|row| match row {
                HistoryRow::Held(text) => text.len(),
                HistoryRow::Stored { .. } => 0,
            })
            .sum()
    }

    fn previous_boundary(&self, from: usize) -> Option<usize> {
        if from == 0 {
            return None;
        }
        self.text[..from].char_indices().next_back().map(|(at, _)| at)
    }

    fn next_boundary(&self, from: usize) -> Option<usize> {
        self.text[from..]
            .chars()
            .next()
            .map(|ch| from + ch.len_utf8())
    }

    /// Placeholders are atomic like Codex text elements: deleting any byte in
    /// one removes that attachment, then the remaining labels close the gap.
    fn remove_image_intersecting(&mut self, deleted: std::ops::Range<usize>) -> bool {
        let Some((index, start, end)) = self.images.iter().enumerate().find_map(|(index, image)| {
            self.text
                .find(&image.placeholder)
                .map(|start| (index, start, start + image.placeholder.len()))
                .filter(|(_, start, end)| deleted.start < *end && deleted.end > *start)
        }) else {
            return false;
        };
        self.text.replace_range(start..end, "");
        self.cursor = start;
        self.images.remove(index);
        self.renumber_images();
        self.browsing = None;
        true
    }

    fn renumber_images(&mut self) {
        for (index, image) in self.images.iter_mut().enumerate() {
            let replacement = image_placeholder(index + 1);
            if image.placeholder == replacement {
                continue;
            }
            let Some(start) = self.text.find(&image.placeholder) else {
                continue;
            };
            let end = start + image.placeholder.len();
            let old_len = image.placeholder.len();
            self.text.replace_range(start..end, &replacement);
            if self.cursor >= end {
                self.cursor = if replacement.len() >= old_len {
                    self.cursor + replacement.len() - old_len
                } else {
                    self.cursor - (old_len - replacement.len())
                };
            } else if self.cursor > start {
                self.cursor = start + replacement.len();
            }
            image.placeholder = replacement;
        }
    }

    fn remove_missing_images(&mut self) {
        self.images
            .retain(|image| self.text.contains(&image.placeholder));
        self.renumber_images();
    }

    /// 화면에 그릴 줄들과, 커서의 뷰포트 상대 좌표 `(col, row)`.
    ///
    /// Codex 0.150.1에는 컴포저 테두리가 없지만 사용자가 경계를 명시적으로
    /// 요청했으므로 이 블록에만 둥근 상자를 그리는 의도된 이탈이다. 상자 두
    /// 칸을 먼저 떼고, 그 안에서 다시 caret 두 칸을 떼므로 기존 본문·이미지
    /// placeholder 폭 계약은 그대로다. 피커·히스토리 셀에는 이 선이 없다.
    ///
    /// 높이에는 한도가 없다 — 한도가 있어야 하는 화면은 [`Self::render_with_effort`] 다.
    #[must_use]
    pub fn render(&self, width: usize, placeholder: &str) -> (Vec<Line>, (u16, u16)) {
        self.render_with_effort(width, placeholder, None, usize::MAX)
    }

    /// [`Self::render`] 를 겉모습(effort tier)과 **높이 한도**를 주어 그린다.
    ///
    /// `max_rows` 는 상자가 위아래 선까지 합쳐 쓸 수 있는 가장 큰 높이다. 초안이 그보다 많은
    /// 행이면 선은 그대로 두고 그 안에서 초안이 스크롤된다: 캐럿이 있는 행은 늘 보이는 행들
    /// 안에 있고, 캐럿이 그 안에서 움직이는 동안은 글이 제자리에 있다. 화면이 아래를 자르는
    /// 대신 작성창이 스스로 자르는 것이다 — 자르는 쪽이 painter 였을 때 긴 초안의 끝은 그려지지
    /// 않은 행에 있었고, 사람은 자기가 치는 글을 볼 수 없었다(t-17194). 한도가 아무리 작아도
    /// 상자는 위아래 선과 캐럿 행 하나, 세 줄 아래로 줄지 않는다.
    #[must_use]
    pub fn render_with_effort(
        &self,
        width: usize,
        placeholder: &str,
        tier: Option<EffortTier>,
        max_rows: usize,
    ) -> (Vec<Line>, (u16, u16)) {
        self.render_with_effort_for_palette(
            width,
            placeholder,
            tier,
            max_rows,
            palette::terminal_palette(),
        )
    }

    fn render_with_effort_for_palette(
        &self,
        width: usize,
        placeholder: &str,
        tier: Option<EffortTier>,
        max_rows: usize,
        terminal_palette: Option<palette::TerminalPalette>,
    ) -> (Vec<Line>, (u16, u16)) {
        let caret = tier.map_or_else(
            || Span::new(CARET, Style::new().bold()),
            EffortTier::caret_span,
        );
        let composer_style = composer_style_for_palette(terminal_palette);
        // 여섯 칸보다 좁으면 양쪽 선, 두 칸 caret, 폭 2짜리 글자를 함께 세울
        // 수 없다. 이때만 테두리를 접고 줄과 커서를 주어진 폭 안으로 제한한다.
        if width < 6 {
            // 선이 없으니 상자의 행이 곧 초안의 행이다.
            let (lines, (col, row)) = self.render_content(width, placeholder, caret, max_rows);
            let lines = lines
                .into_iter()
                .map(|line| line.truncated(width).styled(composer_style))
                .collect();
            let col = col.min(u16::try_from(width.saturating_sub(1)).unwrap_or(u16::MAX));
            return (lines, (col, row));
        }

        let inner_width = width - 2;
        // 위아래 선이 두 줄을 먹는다. 그래도 캐럿이 있는 행 하나는 늘 남긴다.
        let visible = max_rows.saturating_sub(2);
        let (content, (col, row)) = self.render_content(inner_width, placeholder, caret, visible);
        let border_style = idle_border_style();
        let mut lines = Vec::with_capacity(content.len() + 2);
        lines.push(Line::new(vec![Span::new(
            format!("╭{}╮", "─".repeat(inner_width)),
            border_style,
        )]));
        for mut line in content {
            let padding = inner_width.saturating_sub(line.width());
            line.spans
                .insert(0, Span::new("│", border_style));
            if padding > 0 {
                line.spans.push(Span::raw(" ".repeat(padding)));
            }
            line.spans.push(Span::new("│", border_style));
            lines.push(line);
        }
        lines.push(Line::new(vec![Span::new(
            format!("╰{}╯", "─".repeat(inner_width)),
            border_style,
        )]));
        for line in &mut lines {
            line.style = composer_style;
        }
        (lines, (col.saturating_add(1), row.saturating_add(1)))
    }

    /// 초안의 보이는 행들(마커를 단 채)과 캐럿의 자리 `(col, row)`. `row` 는 그 보이는 행들 안의
    /// 번호다. `visible` 은 한 번에 보일 행의 수 — 초안이 그만큼이 안 되면 초안 전부를 그린다.
    fn render_content(
        &self,
        width: usize,
        placeholder: &str,
        caret: Span,
        visible: usize,
    ) -> (Vec<Line>, (u16, u16)) {
        let content = width.saturating_sub(CARET_WIDTH).max(1);
        let (text, cursor) = self.shown();
        if text.is_empty() {
            self.scroll.store(0, Ordering::Relaxed);
            let line = Line::new(vec![
                caret,
                Span::raw(CARET_GAP),
                Span::new(placeholder.to_string(), Style::new().sgr_dim()),
            ])
            .truncated(width);
            return (vec![line], (2, 0));
        }

        // 커서 좌표는 본문을 실제로 훑으며 잰다 — 접는 규칙과 어긋나지 않도록
        // 같은 순회 안에서 판단한다.
        let mut rows: Vec<Vec<Span>> = vec![Vec::new()];
        let mut used = 0usize;
        let mut cursor_at = position(0, 0);
        let mut offset = 0usize;
        for ch in text.chars() {
            if offset == cursor {
                cursor_at = position(rows.len() - 1, used);
            }
            if ch == '\n' {
                rows.push(Vec::new());
                used = 0;
                offset += ch.len_utf8();
                continue;
            }
            let cell = char_width(ch);
            if used + cell > content {
                rows.push(Vec::new());
                used = 0;
            }
            match rows.last_mut().and_then(|row| row.last_mut()) {
                Some(last) if last.style == Style::new() => last.text.push(ch),
                _ => {
                    if let Some(row) = rows.last_mut() {
                        row.push(Span::raw(ch.to_string()));
                    }
                }
            }
            used += cell;
            offset += ch.len_utf8();
        }
        if offset == cursor {
            cursor_at = position(rows.len() - 1, used);
        }
        let (cursor_col, cursor_row) = cursor_at;

        let visible = visible.max(1);
        let first = self.window_start(rows.len(), cursor_row, visible);
        let lines = rows
            .into_iter()
            .enumerate()
            .skip(first)
            .take(visible)
            .map(|(index, spans)| {
                let mut line = Line::new(spans);
                if index == first {
                    // 마커와 빈칸은 다른 스팬이다 — 스타일이 `›` 에서 끝난다. 마커는 보이는
                    // 첫 행에 선다(codex 도 글 영역의 첫 행에 찍는다): 초안이 스크롤돼 있어도
                    // 여기가 입력창임을 알린다.
                    line = line.prefixed(Span::raw(CARET_GAP)).prefixed(caret.clone());
                } else {
                    line = line.prefixed(Span::raw("  "));
                }
                line
            })
            .collect();
        let col = u16::try_from(cursor_col).unwrap_or(u16::MAX);
        let row = u16::try_from(cursor_row.saturating_sub(first)).unwrap_or(u16::MAX);
        (lines, (col, row))
    }

    /// 초안 `total` 행 가운데 보이는 `visible` 행이 시작할 행. 기억해 둔 스크롤을 캐럿 행이
    /// 보이는 데 필요한 만큼만 옮기고, 그 결과를 다음 그리기를 위해 기억한다.
    fn window_start(&self, total: usize, caret_row: usize, visible: usize) -> usize {
        let first = scrolled_to(self.scroll.load(Ordering::Relaxed), total, caret_row, visible);
        self.scroll.store(first, Ordering::Relaxed);
        first
    }
}

/// 스크롤이 `scroll` 인 초안(`total` 행)에서, 캐럿 행 `caret` 이 `visible` 행 창 안에 드는 가장 작은
/// 움직임 뒤의 첫 행. 창 안이면 그대로 두고, 위로 나갔으면 캐럿이 첫 행이 되게, 아래로 나갔으면
/// 마지막 행이 되게 옮긴다. 초안이 창에 다 들어가면 0 이다. 캐럿이 창 안에서 움직이는 동안 글이
/// 미끄러지지 않는 것이 요점이다 — 캐럿을 늘 창의 아래에 붙이면 위로 걸을 때마다 화면이 통째로 밀린다.
fn scrolled_to(scroll: usize, total: usize, caret: usize, visible: usize) -> usize {
    if total <= visible {
        return 0;
    }
    let first = scroll.min(total - visible);
    if caret < first {
        caret
    } else if caret >= first + visible {
        caret + 1 - visible
    } else {
        first
    }
}

/// Whitespace that ends a line — a separator a completion never rests on
/// (codex `advance_past_completion_separator`'s list).
#[must_use]
pub const fn is_line_break(ch: char) -> bool {
    matches!(
        ch,
        '\n' | '\r' | '\u{000B}' | '\u{000C}' | '\u{0085}' | '\u{2028}' | '\u{2029}'
    )
}

fn index_history(path: &Path) -> Vec<HistoryRow> {
    let mut rows = Vec::new();
    each_stored_row(path, |row, _| rows.push(row));
    rows
}

/// The rows in the last [`HISTORY_TAIL_BYTES`] of the file, oldest first, each
/// with its text. The row that edge cuts is the rest of a JSON line, which
/// parses as no entry.
fn each_stored_row(path: &Path, mut take: impl FnMut(HistoryRow, String)) {
    let size = std::fs::metadata(path).map_or(0, |metadata| metadata.len());
    let len = usize::try_from(size).unwrap_or(usize::MAX).min(HISTORY_TAIL_BYTES);
    let mut offset = size - len as u64;
    let Ok(contents) = core_types::paths::read_private_file_range(path, offset, len) else {
        return;
    };
    for line in contents.split_inclusive(|byte| *byte == b'\n') {
        let row = line.strip_suffix(b"\n").unwrap_or(line);
        if let Some(entry) = parse_history_row(row).filter(|entry| !entry.text.trim().is_empty()) {
            take(HistoryRow::Stored { offset, len: row.len() }, entry.text);
        }
        offset += line.len() as u64;
    }
}

fn parse_history_row(row: &[u8]) -> Option<HistoryEntry> {
    serde_json::from_str::<HistoryEntry>(&String::from_utf8_lossy(row)).ok()
}

fn append_history(history: &HistoryFile, text: &str) -> std::io::Result<()> {
    if let Some(parent) = history
        .path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        if parent.is_absolute() {
            runtime::secure_fs::ensure_private_dir_absolute(parent, 1)?;
        } else {
            std::fs::create_dir_all(parent)?;
            core_types::paths::restrict_permissions_owner_only(parent)?;
        }
    }
    let record = HistoryEntry {
        session_id: history.session_id.clone(),
        ts: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_secs()),
        text: text.to_string(),
    };
    let mut line = serde_json::to_vec(&record).map_err(std::io::Error::other)?;
    line.push(b'\n');
    core_types::paths::append_private_file(&history.path, &line)
}

fn composer_style_for_palette(terminal_palette: Option<palette::TerminalPalette>) -> Style {
    // The same band the person's words stand on once they are said.
    terminal_palette.map_or_else(Style::new, |terminal_palette| {
        Style::new().bg(palette::band_background(terminal_palette))
    })
}

fn image_placeholder(number: usize) -> String {
    format!("[Image #{number}]")
}

/// How many columns a pasted tab becomes. The composer has no tab stops —
/// it counts cells — so a raw tab would let the terminal choose a column the
/// composer never saw.
pub(crate) const PASTE_TAB_SPACES: usize = 4;

/// Pasted text, as the composer can hold it. The composer writes its text to
/// the terminal byte for byte and measures every char with `unicode-width`,
/// which counts control characters as nothing; a raw tab, carriage return or
/// escape therefore moves the terminal's cursor without moving the
/// composer's, and the caret parts from the glyphs. Line ends become `\n`
/// (CRLF and a lone CR alike), a tab becomes [`PASTE_TAB_SPACES`] spaces, and
/// every other C0 control and DEL is dropped — an SGR escape pasted from a
/// terminal must not restyle the composer.
pub(crate) fn normalize_pasted_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push('\n');
            }
            '\n' => out.push('\n'),
            '\t' => out.extend(std::iter::repeat_n(' ', PASTE_TAB_SPACES)),
            '\u{1b}' => skip_escape_sequence(&mut chars),
            control if control.is_control() => {}
            other => out.push(other),
        }
    }
    out
}

/// Step over the sequence an ESC opens, so `ESC[31m` leaves no `[31m`
/// behind: a CSI runs to its final byte (`@`..`~`), an OSC to BEL or ST, and
/// any other escape takes exactly one following char.
fn skip_escape_sequence(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    match chars.next() {
        Some('[') => {
            for ch in chars.by_ref() {
                if ('@'..='~').contains(&ch) {
                    break;
                }
            }
        }
        Some(']') => {
            while let Some(ch) = chars.next() {
                if ch == '\u{7}' {
                    break;
                }
                if ch == '\u{1b}' && chars.peek() == Some(&'\\') {
                    chars.next();
                    break;
                }
            }
        }
        _ => {}
    }
}

/// 본문 안 `(행, 열)` 을 caret 두 칸을 더한 `(열, 행)` 으로. 화면 좌표로 줄이는 것은 창을 정한
/// 뒤의 일이다 — 행이 `u16` 을 넘는 초안에서도 캐럿 행을 잃지 않는다.
fn position(row: usize, column: usize) -> (usize, usize) {
    (column + CARET_WIDTH, row)
}

#[cfg(test)]
#[path = "composer_window_tests.rs"]
mod window_tests;

#[cfg(test)]
mod tests {
    #[test]
    fn a_stashed_draft_keeps_its_text_cursor_and_attachments() {
        use super::{Composer, StashAction};
        let mut composer = Composer::new();
        assert_eq!(composer.stash_or_restore(), StashAction::Empty);
        let path = std::path::PathBuf::from("sample/diagram.png");
        composer.insert_str("초안 with an image ");
        composer.attach_image(path.clone());
        composer.set_cursor("초안".len());
        let text = composer.text().to_string();
        let cursor = composer.cursor();

        assert_eq!(composer.stash_or_restore(), StashAction::Stashed);
        assert!(composer.is_empty() && !composer.has_images() && composer.stash.is_some());
        assert_eq!(composer.cursor(), 0);
        composer.insert_str("temporary words");
        composer.clear();
        assert_eq!(composer.stash_or_restore(), StashAction::Restored);
        assert_eq!(composer.text(), text);
        assert_eq!(composer.cursor(), cursor);
        assert_eq!(composer.submit().image_paths, [path]);
        assert!(composer.stash.is_none());
    }

    /// codex `test_current_at_token_*` — the whitespace word under the cursor,
    /// when it starts with `@`; the range covers the sigil, the token does not.
    #[test]
    fn the_at_token_is_the_word_under_the_cursor_that_starts_with_the_sigil() {
        let cases: &[(&str, usize, Option<&str>)] = &[
            ("@hello", 3, Some("hello")),
            ("@file.txt", 4, Some("file.txt")),
            ("hello @world test", 8, Some("world")),
            ("@İstanbul", 3, Some("İstanbul")),
            ("@诶", 2, Some("诶")),
            ("hello", 2, None),
            ("@", 1, Some("")),
            ("@ hello", 2, None),
            ("test @ world", 6, None),
            ("@test", 0, Some("test")),
            ("@test", 5, Some("test")),
            ("@file1 @file2", 0, Some("file1")),
            ("@file1 @file2", 8, Some("file2")),
            ("", 0, None),
            ("aaa@aaa", 4, None),
            ("aaa @aaa", 5, Some("aaa")),
            ("test　@İstanbul", 8, Some("İstanbul")),
            ("@ЙЦУ　@诶", 10, Some("诶")),
            ("test\t@file", 6, Some("file")),
            ("npx -y @kaeawc/auto-mobile@latest", 12, Some("kaeawc/auto-mobile@latest")),
            ("@icons/icon@2x.png", 8, Some("icons/icon@2x.png")),
            ("foo@bar", 3, None),
            // Token affinity: one separator past the token still means it.
            ("@wiki/alpha.md ", 15, Some("wiki/alpha.md")),
            ("@ma  @scope", 4, Some("ma")),
            ("@ma  @scope", 5, Some("scope")),
            ("look at src/x.rs  please", 17, None),
            ("@\n", 2, None),
        ];
        for (input, cursor, expected) in cases {
            let mut composer = Composer::new();
            composer.insert_str(input);
            composer.set_cursor(*cursor);
            let token = composer.at_token().map(|(_, token)| token);
            assert_eq!(token.as_deref(), *expected, "input {input:?} cursor {cursor}");
        }
        let mut composer = Composer::new();
        composer.insert_str("hello @world test");
        composer.set_cursor(8);
        let (range, _) = composer.at_token().expect("token");
        assert_eq!(&composer.text()[range], "@world");
    }

    #[test]
    fn replace_range_moves_the_cursor_with_the_text_and_never_splits_a_character() {
        let mut composer = Composer::new();
        composer.insert_str("a @co b");
        composer.set_cursor("a @co b".len());
        composer.replace_range(2..5, "src/composer.rs");
        assert_eq!(composer.text(), "a src/composer.rs b");
        assert_eq!(composer.cursor(), composer.text().len());
        composer.set_cursor(0);
        composer.replace_range(2..17, "x");
        assert_eq!(composer.text(), "a x b");
        assert_eq!(composer.cursor(), 0, "a cursor before the range stays");
        let mut composer = Composer::new();
        composer.insert_str("한글");
        composer.set_cursor(1);
        assert_eq!(composer.cursor(), 0, "pulled back to the boundary");
        composer.replace_range(1..4, "x");
        assert_eq!(composer.text(), "x글", "the range is pulled to boundaries too");
    }

    use std::path::{Path, PathBuf};

    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    use super::{
        append_history, Composer, EffortTier, HistoryFile, HISTORY_FILE_NAME, HISTORY_TAIL_BYTES, PASTE_TAB_SPACES,
    };
    use crate::tui::ansi::{write_spans_for_palette, Color, Line};
    use crate::tui::palette::{ColorLevel, TerminalPalette};

    fn write_png(path: &Path) {
        image::RgbaImage::from_pixel(1, 1, image::Rgba([0, 0, 0, 255]))
            .save_with_format(path, image::ImageFormat::Png)
            .expect("write test PNG");
    }

    fn insert_pasted_text_or_image(composer: &mut Composer, pasted: &str) {
        if !composer.handle_paste_image_path(pasted) {
            composer.insert_pasted(pasted);
        }
    }

    #[test]
    fn typing_and_backspace_stay_on_character_boundaries() {
        let mut composer = Composer::new();
        for ch in "한글".chars() {
            composer.insert_char(ch);
        }
        assert_eq!(composer.text(), "한글");
        assert_eq!(composer.cursor(), 6);
        composer.backspace();
        assert_eq!(composer.text(), "한");
        assert_eq!(composer.cursor(), 3);
    }

    #[test]
    fn pasted_text_arrives_as_plain_spaces_and_newlines() {
        // A table row copied out of a mail: a tab, a CRLF, a lone CR and an
        // SGR escape. Written raw, the terminal jumps to its own tab stop and
        // back to column 0 while the composer counts those bytes as nothing —
        // the caret and the glyphs part ways (live report 2026-09-09, 「복붙하고
        // 인풋창에 포커스 위치가 이상해」).
        let mut composer = Composer::new();
        composer.insert_pasted("이 문제\t| 승인\r\n다음\r줄\u{1b}[31m끝\u{1b}]0;title\u{7}\u{7f}");
        let tab = " ".repeat(PASTE_TAB_SPACES);
        assert_eq!(composer.text(), format!("이 문제{tab}| 승인\n다음\n줄끝"));
        assert_eq!(composer.cursor(), composer.text().len());
        assert!(!composer.text().chars().any(|ch| ch.is_control() && ch != '\n'));
    }

    #[test]
    fn arrows_move_by_character_not_byte() {
        let mut composer = Composer::new();
        composer.insert_str("한a글");
        composer.home();
        composer.right();
        assert_eq!(composer.cursor(), 3);
        composer.right();
        assert_eq!(composer.cursor(), 4);
        composer.left();
        assert_eq!(composer.cursor(), 3);
    }

    /// The text before the cursor, to say where it stands.
    fn before_cursor(composer: &Composer) -> &str {
        &composer.text()[..composer.cursor()]
    }

    #[test]
    fn the_arrows_keep_the_screen_column_across_lines_of_different_widths() {
        let mut composer = Composer::new();
        composer.insert_str("한글한\nab\nabcdefgh");
        composer.up();
        assert_eq!(before_cursor(&composer), "한글한\nab", "a short line is left at its end");
        composer.up();
        assert_eq!(before_cursor(&composer), "한", "two columns are one syllable");
        composer.down();
        assert_eq!(before_cursor(&composer), "한글한\nab");
        composer.down();
        assert_eq!(before_cursor(&composer), "한글한\nab\nab");
        composer.home();
        assert_eq!(before_cursor(&composer), "한글한\nab\n");
        composer.end();
        assert_eq!(composer.cursor(), composer.text().len());

        // A column inside a wide character stays before it.
        composer.set_cursor("한글한\na".len());
        composer.up();
        assert_eq!(composer.cursor(), 0);
    }

    #[test]
    fn the_first_line_goes_on_to_the_history_and_comes_back_to_the_draft() {
        let mut composer = Composer::new();
        composer.insert_str("sent before");
        let _ = composer.submit();
        composer.insert_str("one\ntwo");
        composer.up();
        assert_eq!(before_cursor(&composer), "one");
        composer.up();
        assert_eq!(composer.text(), "sent before");
        composer.down();
        assert_eq!(composer.text(), "one\ntwo");
        assert_eq!(composer.cursor(), composer.text().len());
    }

    #[test]
    fn a_recalled_entry_is_walked_past_until_the_cursor_moves_into_it() {
        let mut composer = Composer::new();
        for sent in ["older", "first\nsecond"] {
            composer.insert_str(sent);
            let _ = composer.submit();
        }
        composer.up();
        assert_eq!(composer.text(), "first\nsecond");
        composer.up();
        assert_eq!(composer.text(), "older");
        composer.down();
        assert_eq!(composer.text(), "first\nsecond");
        composer.left();
        composer.up();
        assert_eq!(before_cursor(&composer), "first");
        assert_eq!(composer.text(), "first\nsecond");
    }

    #[test]
    fn the_kill_keys_stop_at_the_line_and_then_take_its_newline() {
        let mut composer = Composer::new();
        composer.insert_str("alpha\nbeta\ngamma");
        composer.set_cursor("alpha\nbe".len());
        composer.kill_to_end();
        assert_eq!(composer.text(), "alpha\nbe\ngamma");
        composer.kill_to_end();
        assert_eq!(composer.text(), "alpha\nbegamma");
        composer.kill_to_start();
        assert_eq!(composer.text(), "alpha\ngamma");
        composer.kill_to_start();
        assert_eq!(composer.text(), "alphagamma");
        assert_eq!(composer.cursor(), "alpha".len());
    }

    #[test]
    fn a_kill_that_cuts_an_image_placeholder_drops_its_attachment() {
        let mut composer = Composer::new();
        composer.insert_str("see\n");
        composer.attach_image(PathBuf::from("sample/diagram.png"));
        composer.set_cursor("see\n[Im".len());
        composer.kill_to_start();
        assert_eq!(composer.text(), "see\nage #1]");
        assert!(!composer.has_images());
    }

    #[test]
    fn word_motions_and_kills() {
        let mut composer = Composer::new();
        composer.insert_str("alpha beta gamma");
        composer.kill_word_left();
        assert_eq!(composer.text(), "alpha beta ");
        composer.kill_to_start();
        assert_eq!(composer.text(), "");
    }

    #[test]
    fn the_placeholder_shows_only_when_empty() {
        let composer = Composer::new();
        let (lines, cursor) = composer.render(40, "Ask zo to do anything");
        assert_eq!(lines[0].plain(), format!("╭{}╮", "─".repeat(38)));
        assert_eq!(
            lines[1].plain(),
            format!("│› Ask zo to do anything{}│", " ".repeat(15))
        );
        let caret = &lines[1].spans[1];
        assert!(caret.style.bold);
        assert_eq!(caret.style.fg, None, "an untiered caret inherits the terminal foreground");
        assert_eq!(lines[2].plain(), format!("╰{}╯", "─".repeat(38)));
        assert_eq!(cursor, (3, 1));
    }

    #[test]
    fn a_measured_dark_background_tints_the_whole_composer_but_not_its_border_colour() {
        let composer = Composer::new();
        let palette = TerminalPalette::new(
            (240, 240, 240),
            (20, 20, 20),
            ColorLevel::TrueColor,
        );
        let (lines, _) = composer.render_with_effort_for_palette(
            40,
            "Ask zo to do anything",
            None,
            usize::MAX,
            Some(palette),
        );

        assert!(lines
            .iter()
            .all(|line| line.style.bg == Some(Color::Rgb(34, 34, 34))));
        assert_eq!(lines[0].spans[0].style.fg, Some(Color::Rgb(128, 128, 128)));
        let mut rendered = String::new();
        write_spans_for_palette(&lines[0], Some(palette), &mut rendered);
        assert!(
            rendered.starts_with("\u{1b}[38;2;128;128;128;48;2;34;34;34m"),
            "border foreground and composer background must coexist: {rendered:?}"
        );
    }

    #[test]
    fn max_ultra_and_smart_keep_their_tier_specific_prompt_glyphs() {
        let composer = Composer::new();
        for (tier, glyph, colour) in [
            (EffortTier::Max, "›", Color::Rgb(255, 178, 66)),
            (EffortTier::Ultra, "»", Color::Rgb(186, 130, 255)),
            (EffortTier::Smart, "◆", Color::Rgb(80, 210, 190)),
        ] {
            let (lines, _) = composer.render_with_effort_for_palette(
                40,
                "",
                Some(tier),
                usize::MAX,
                None,
            );
            let caret = &lines[1].spans[1];
            assert_eq!(caret.text, glyph);
            assert_eq!(caret.style.fg, Some(colour));
            assert!(caret.style.bold);
        }
    }

    #[test]
    fn wide_glyphs_advance_the_cursor_by_two_columns() {
        let mut composer = Composer::new();
        composer.insert_str("한글");
        let (lines, cursor) = composer.render(40, "");
        assert_eq!(lines[1].plain(), format!("│› 한글{}│", " ".repeat(32)));
        assert_eq!(cursor, (7, 1));
    }

    #[test]
    fn long_input_wraps_under_the_caret() {
        let mut composer = Composer::new();
        composer.insert_str("abcdefghij");
        let (lines, cursor) = composer.render(8, "");
        let plain: Vec<String> = lines.iter().map(Line::plain).collect();
        assert_eq!(
            plain,
            vec![
                "╭──────╮",
                "│› abcd│",
                "│  efgh│",
                "│  ij  │",
                "╰──────╯",
            ]
        );
        assert_eq!(cursor, (5, 3));
    }

    #[test]
    fn pasted_newlines_become_extra_rows() {
        let mut composer = Composer::new();
        composer.insert_str("one\ntwo");
        let (lines, _) = composer.render(40, "");
        let plain: Vec<String> = lines.iter().map(Line::plain).collect();
        assert_eq!(plain.len(), 4);
        assert_eq!(plain[1], format!("│› one{}│", " ".repeat(33)));
        assert_eq!(plain[2], format!("│  two{}│", " ".repeat(33)));
    }

    #[test]
    fn very_narrow_widths_never_overflow_or_panic() {
        let mut composer = Composer::new();
        composer.insert_str("한글abc");
        for width in 0..=6 {
            let (lines, _) = composer.render(width, "");
            assert!(lines.iter().all(|line| line.width() <= width));
        }
    }

    #[test]
    fn history_walks_back_and_returns_to_the_draft() {
        let mut composer = Composer::new();
        composer.insert_str("first");
        assert_eq!(composer.submit().text, "first");
        composer.insert_str("draft");
        composer.history_prev();
        assert_eq!(composer.text(), "first");
        composer.history_next();
        assert_eq!(composer.text(), "draft");
    }

    /// ↑ into the history and ↓ back hands the draft its images again: the
    /// round trip used to leave `[Image #1]` as bare text with nothing attached.
    #[test]
    fn history_round_trip_keeps_the_drafts_images() {
        let mut composer = Composer::new();
        composer.insert_str("first");
        assert_eq!(composer.submit().text, "first");
        composer.attach_image("/tmp/one.png".into());
        composer.insert_str(" look at this");

        composer.history_prev();
        assert_eq!(composer.text(), "first");
        assert!(!composer.has_images(), "a row from the history carries no image");
        composer.history_next();
        assert_eq!(composer.text(), "[Image #1] look at this");

        let submission = composer.submit();
        assert_eq!(submission.text, "[Image #1] look at this");
        assert_eq!(submission.image_paths, vec![PathBuf::from("/tmp/one.png")]);
    }

    /// A row picked from the history is sent as it was, with no image — the
    /// draft's images wait for the draft and do not ride on the row.
    #[test]
    fn a_history_row_sent_while_browsing_carries_no_image() {
        let mut composer = Composer::new();
        composer.insert_str("first");
        assert_eq!(composer.submit().text, "first");
        composer.attach_image("/tmp/one.png".into());

        composer.history_prev();
        let submission = composer.submit();
        assert_eq!(submission.text, "first");
        assert!(submission.image_paths.is_empty());

        composer.insert_str("next");
        composer.history_prev();
        composer.history_next();
        assert_eq!(composer.text(), "next");
        assert!(!composer.has_images(), "an image left behind earlier does not come back on a later draft");
    }

    #[test]
    fn persistent_history_round_trips_codex_jsonl() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("history.jsonl");
        let mut composer = Composer::with_history_file(
            path.clone(),
            "session-a",
            vec!["resumed question".to_string()],
        );

        composer.insert_str("new question");
        assert_eq!(composer.submit().text, "new question");
        composer.insert_str("new question");
        assert_eq!(composer.submit().text, "new question");

        let raw = std::fs::read_to_string(&path).expect("history file");
        let records = raw
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("history JSONL"))
            .collect::<Vec<_>>();
        assert_eq!(records.len(), 2, "Codex records each submitted prompt");
        assert_eq!(records[0]["session_id"], "session-a");
        assert!(records[0]["ts"].as_u64().is_some());
        assert_eq!(records[0]["text"], "new question");
        assert_eq!(records[0].as_object().expect("record object").len(), 3);
        assert_eq!(records[1]["text"], "new question");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                std::fs::metadata(&path)
                    .expect("history metadata")
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }

        let mut restored = Composer::with_history_file(
            path,
            "session-b",
            vec!["resumed question".to_string()],
        );
        restored.history_prev();
        assert_eq!(restored.text(), "resumed question");
        restored.history_prev();
        assert_eq!(restored.text(), "new question");
        restored.history_prev();
        assert_eq!(restored.text(), "new question");
    }

    /// 전역 기록은 사람이 zo 를 쓸수록 자라는데, 패인마다 그것을 통째로 들고 있을 수는
    /// 없다. 행의 본문은 사람이 그 행으로 걸어갈 때 읽고, 걷는 길은 전과 같아야 한다.
    #[test]
    fn stored_history_rows_stay_on_disk_until_browsed() {
        const STORED_ROWS: usize = 120;
        const ROW_TEXT_BYTES: usize = 400;
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join(HISTORY_FILE_NAME);
        let writer = HistoryFile {
            path: path.clone(),
            session_id: "session-a".to_string(),
        };
        let rows = (0..STORED_ROWS)
            .map(|row| format!("stored question {row} {}", "x".repeat(ROW_TEXT_BYTES)))
            .collect::<Vec<_>>();
        for row in &rows {
            append_history(&writer, row).expect("append history row");
        }
        append_history(&writer, "   ").expect("append blank row");

        let seed = "resumed question".to_string();
        let mut composer = Composer::with_history_file(path, "session-b", vec![seed.clone()]);
        assert_eq!(
            composer.resident_history_bytes(),
            seed.len(),
            "only this session's own prompts are held; stored rows are read when browsed"
        );

        composer.insert_str("draft");
        composer.history_prev();
        assert_eq!(composer.text(), seed);
        for row in rows.iter().rev() {
            composer.history_prev();
            assert_eq!(composer.text(), row);
        }
        composer.history_prev();
        assert_eq!(composer.text(), rows[0], "the oldest row is where browsing stops");
        for row in rows.iter().skip(1) {
            composer.history_next();
            assert_eq!(composer.text(), row);
        }
        composer.history_next();
        assert_eq!(composer.text(), seed);
        composer.history_next();
        assert_eq!(composer.text(), "draft");

        composer.insert_str(" sent");
        assert_eq!(composer.submit().text, "draft sent");
        composer.history_prev();
        assert_eq!(composer.text(), "draft sent");
    }

    /// 긴 기록은 끝에서부터 걷고, 읽은 자리가 자른 행은 행이 아니다.
    #[test]
    fn a_long_history_is_walked_from_its_end() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join(HISTORY_FILE_NAME);
        let writer = HistoryFile {
            path: path.clone(),
            session_id: "session-a".to_string(),
        };
        let prompt = |row: usize| format!("{row} {}", "x".repeat(HISTORY_TAIL_BYTES / 4));
        for row in 0..6 {
            append_history(&writer, &prompt(row)).expect("append history row");
        }

        let mut composer = Composer::with_history_file(path, "session-b", Vec::new());
        for row in [5, 4, 3, 3] {
            composer.history_prev();
            assert!(composer.text() == prompt(row), "row {row}");
        }
    }

    fn search_press(composer: &mut Composer, code: KeyCode, modifiers: KeyModifiers) {
        assert!(composer.search_key(&KeyEvent::new(code, modifiers)), "an open search reads every key");
    }

    /// The box as it is drawn, less its border and marker.
    fn box_text(composer: &Composer) -> String {
        composer.render(60, "placeholder").0[1].plain().trim_matches(['│', ' ', '›']).to_string()
    }

    /// Ctrl+R finds what earlier sessions sent, newest first and each text
    /// once; Enter keeps the find as a draft that nothing has sent. The file
    /// is read when the search opens and not again.
    #[test]
    fn a_search_walks_the_earlier_prompts_and_keeps_one_as_the_draft() {
        const NONE: KeyModifiers = KeyModifiers::NONE;
        const CTRL: KeyModifiers = KeyModifiers::CONTROL;
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join(HISTORY_FILE_NAME);
        let writer = HistoryFile { path: path.clone(), session_id: "session-a".to_string() };
        for row in ["Fix the parser", "write a note", "fix 한글 width", "Fix the parser", "read it"] {
            append_history(&writer, row).expect("append history row");
        }
        let mut composer = Composer::with_history_file(path.clone(), "session-b", vec!["resumed FIX".to_string()]);
        assert!(!composer.search_key(&KeyEvent::new(KeyCode::Char('f'), NONE)), "no search is open");
        composer.insert_str("draft");
        composer.open_search();
        std::fs::remove_file(&path).expect("remove the history file");
        assert_eq!(box_text(&composer), "draft", "no words yet");

        for ch in "fix".chars() {
            search_press(&mut composer, KeyCode::Char(ch), NONE);
        }
        assert_eq!(box_text(&composer), "resumed FIX");
        for expected in ["Fix the parser", "fix 한글 width", "fix 한글 width"] {
            search_press(&mut composer, KeyCode::Char('r'), CTRL);
            assert_eq!(box_text(&composer), expected);
        }
        search_press(&mut composer, KeyCode::Down, NONE);
        assert_eq!(box_text(&composer), "Fix the parser");
        assert_eq!(
            composer.search_line(100).expect("search row").plain(),
            "  search past prompts: fix · enter keep · ctrl+r older · esc cancel"
        );
        assert_eq!(composer.text(), "draft", "the draft waits under the search");

        search_press(&mut composer, KeyCode::Enter, NONE);
        assert!(!composer.is_searching());
        assert_eq!((composer.text(), composer.cursor()), ("Fix the parser", "Fix the parser".len()));
        assert!(!path.exists(), "nothing was sent");
    }

    /// Esc gives the draft back as it was, and a search that finds nothing
    /// says how far it looked.
    #[test]
    fn a_closed_search_leaves_the_draft_its_cursor_and_its_pictures() {
        let mut composer = Composer::new();
        for sent in ["first", "second", "first"] {
            composer.insert_str(sent);
            composer.submit();
        }
        composer.insert_str("look at ");
        composer.attach_image(PathBuf::from("sample/diagram.png"));
        composer.set_cursor("look".len());
        let draft = composer.text().to_string();
        for close in [
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
        ] {
            composer.open_search();
            assert!(composer.search_paste("SEC\r\nxx"));
            assert_eq!(
                composer.search_line(100).expect("search row").plain(),
                "  search past prompts: SEC xx · no match in the last 2 prompts · esc cancel"
            );
            assert_eq!(box_text(&composer), draft);
            search_press(&mut composer, KeyCode::Enter, KeyModifiers::NONE);
            assert!(composer.is_searching(), "there is nothing to keep");
            for _ in 0.."\nxx".len() {
                search_press(&mut composer, KeyCode::Backspace, KeyModifiers::NONE);
            }
            assert_eq!(box_text(&composer), "second");
            search_press(&mut composer, KeyCode::Char('u'), KeyModifiers::CONTROL);
            assert_eq!(box_text(&composer), draft);
            assert!(composer.search_key(&close));
            assert_eq!((composer.text(), composer.cursor()), (draft.as_str(), "look".len()));
            assert!(composer.has_images() && !composer.is_searching());
        }
    }

    #[test]
    fn image_placeholders_are_contiguous_and_delete_as_one_element() {
        let mut composer = Composer::new();
        composer.attach_image("/tmp/one.png".into());
        composer.attach_image("/tmp/two.png".into());
        assert_eq!(composer.text(), "[Image #1][Image #2]");

        composer.home();
        composer.delete();
        assert_eq!(composer.text(), "[Image #1]");
        let submission = composer.submit();
        assert_eq!(submission.text, "[Image #1]");
        assert_eq!(submission.image_paths, vec![PathBuf::from("/tmp/two.png")]);
    }

    #[test]
    fn pasted_image_path_attaches_a_codex_style_placeholder() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("image.png");
        write_png(&path);

        let mut composer = Composer::new();
        insert_pasted_text_or_image(&mut composer, path.to_str().expect("UTF-8 path"));

        assert_eq!(composer.text(), "[Image #1]");
        assert_eq!(composer.submit().image_paths, vec![path]);
    }

    #[test]
    fn quoted_pasted_image_path_attaches_a_codex_style_placeholder() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("quoted image.png");
        write_png(&path);
        let pasted = format!("\"{}\"", path.display());

        let mut composer = Composer::new();
        insert_pasted_text_or_image(&mut composer, &pasted);

        assert_eq!(composer.text(), "[Image #1]");
        assert_eq!(composer.submit().image_paths, vec![path]);
    }

    #[test]
    fn file_url_pasted_image_path_attaches_a_codex_style_placeholder() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("url image.png");
        write_png(&path);
        let pasted = url::Url::from_file_path(&path)
            .expect("file URL")
            .to_string();

        let mut composer = Composer::new();
        insert_pasted_text_or_image(&mut composer, &pasted);

        assert_eq!(composer.text(), "[Image #1]");
        assert_eq!(composer.submit().image_paths, vec![path]);
    }

    #[test]
    fn non_image_path_stays_normal_text() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("not-an-image.png");
        std::fs::write(&path, "not image data").expect("write text file");
        let pasted = path.to_str().expect("UTF-8 path");

        let mut composer = Composer::new();
        insert_pasted_text_or_image(&mut composer, pasted);

        assert_eq!(composer.text(), pasted);
        assert!(composer.submit().image_paths.is_empty());
    }

    #[test]
    fn multiple_pasted_paths_stay_normal_text() {
        let pasted = "/tmp/one.png /tmp/two.png";
        let mut composer = Composer::new();

        insert_pasted_text_or_image(&mut composer, pasted);

        assert_eq!(composer.text(), pasted);
        assert!(composer.submit().image_paths.is_empty());
    }

    #[test]
    fn missing_pasted_image_path_stays_normal_text() {
        let pasted = "/tmp/zerocode-no-such-image.png";
        let mut composer = Composer::new();

        insert_pasted_text_or_image(&mut composer, pasted);

        assert_eq!(composer.text(), pasted);
        assert!(composer.submit().image_paths.is_empty());
    }
}

#[cfg(test)]
mod probe_tests {
    use super::{decodes_as_image_within, IMAGE_PROBE_BUDGET};
    use std::time::{Duration, Instant};

    /// A path that never answers must cost the budget and no more. Pasting a
    /// FIFO froze the whole TUI with no way back from the keyboard, and killing
    /// it from outside left the shell in raw mode.
    #[test]
    fn a_path_that_never_answers_gives_up_on_time() {
        let dir = std::env::temp_dir().join(format!("zo-probe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let fifo = dir.join("blocks.png");

        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .map(|status| status.success())
            .unwrap_or(false);
        if !made {
            // No mkfifo here; the regular-file guard below still covers the
            // shape of the bug.
            std::fs::remove_dir_all(&dir).ok();
            return;
        }

        let started = Instant::now();
        assert!(!decodes_as_image_within(&fifo, IMAGE_PROBE_BUDGET));
        let waited = started.elapsed();
        assert!(
            waited < IMAGE_PROBE_BUDGET + Duration::from_millis(400),
            "the probe waited {waited:?}, past its {IMAGE_PROBE_BUDGET:?} budget"
        );

        std::fs::remove_file(&fifo).ok();
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Nothing that is not a regular file is an image, and asking the decoder
    /// to open one is exactly what hangs.
    #[test]
    fn only_regular_files_reach_the_decoder() {
        let dir = std::env::temp_dir().join(format!("zo-probe-dir-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        assert!(!decodes_as_image_within(&dir, IMAGE_PROBE_BUDGET));
        assert!(!decodes_as_image_within(
            &dir.join("absent.png"),
            IMAGE_PROBE_BUDGET
        ));
        std::fs::remove_dir_all(&dir).ok();
    }
}
