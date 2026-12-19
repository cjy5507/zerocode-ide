//! 화면 관리 — codex 의 인라인 뷰포트 문법으로, Claude Code 의 자리에.
//!
//! alt-screen 도, 히스토리 재그리기도 없다. 화면 하단 몇 줄만 살아 있는
//! 뷰포트(머리: 상태·컴포저·푸터)로 소유하고, 완성된 줄은 **스크롤 영역 +
//! 역인덱스(ESC M)** 문법으로 그 위에 쓴다. codex `tui/src/insert_history.rs`
//! 의 Standard 경로를 옮긴 것이고, `docs/captures/codex-tui-v0.149.1-*.bin` 이
//! 그 바이트를 증언한다:
//!
//! ```text
//! ESC[?2026h
//! ESC[13;40r ESC[13;1H ESC M ESC M ESC[r     ← 뷰포트를 아래로 민다
//! ESC[1;14r ESC[12;1H                        ← 위쪽만 스크롤 영역으로 묶고
//! \r\n ESC[39;49m ESC[K <줄> ESC[39m ESC[49m ESC[0m   ← 줄마다
//! ESC[r                                      ← 영역 복구
//! ```
//!
//! 자리는 codex 와 다르다(사용자 결정 2026-09-06). codex 의 머리는 커서 행에서
//! 열려 트랜스크립트를 따라 내려오지만, 여기 머리는 **언제나 바닥**(`rows -
//! height`)에 있고 트랜스크립트가 화면 **위에서부터** 채운다 — Claude Code
//! 처럼. 둘 사이의 빈 행이 띠(`gap`)다: 히스토리는 띠를 위에서부터 채우고,
//! 자라는 머리는 띠를 아래에서부터 먹고, 띠가 다 없어져야 머리 위 영역이
//! 스크롤한다. 위쪽 영역의 상단 마진이 1행이라 그때 밀려난 줄은 터미널이
//! 스크롤백에 저장한다 — 히스토리가 남는 이유고, 짧은 트랜스크립트는 첫 행을
//! 잃지 않는 이유다.

use std::collections::VecDeque;
use std::io::Write;

use super::ansi::{write_plain, Hyperlink, Line, StyleWriter, RESET};
use super::rowdiff::{self, RowCells, Run};
use super::wrap::wrap_line;

/// 프레임 동기화 시작/끝 — 캡처는 프레임마다 이 짝을 낸다.
const SYNC_BEGIN: &str = "\u{1b}[?2026h";
const SYNC_END: &str = "\u{1b}[?2026l";
/// 커서 숨김/보임과 DECSCUSR 기본 모양 — 캡처의 프레임 꼬리 그대로.
const CURSOR_HIDE: &str = "\u{1b}[?25l";
const CURSOR_SHOW: &str = "\u{1b}[0 q\u{1b}[?25h";
/// The caret shown again after a frame hid it on its way — its shape is the
/// one the terminal already has.
const CURSOR_SHOW_AGAIN: &str = "\u{1b}[?25h";
/// An open frame's first bytes while the terminal shows the caret: the sync
/// opening, then the room kept for hiding it ([`Painter::end`]).
const FRAME_OPEN: usize = SYNC_BEGIN.len() + CURSOR_HIDE.len();
/// 역인덱스 — 스크롤 영역 맨 위에서 내용을 한 줄 아래로 민다.
const REVERSE_INDEX: &str = "\u{1b}M";
/// 스크롤 영역 해제.
const SCROLL_REGION_RESET: &str = "\u{1b}[r";

/// 빈 줄을 그리는 페이로드 — 스크롤이 새로 드러낸 행이 이 모양이다.
const BLANK_PAYLOAD: &str = "\u{1b}[0m\u{1b}[K\u{1b}[0m";

/// 바뀐 행이 이만큼은 돼야 행이 통째로 밀린 것인지 찾아본다.
const MIN_SHIFT_ROWS: usize = 3;
/// 행이 한 프레임에 이보다 많이 밀리면 밀린 것으로 보지 않는다 — 화살표 키 한 번,
/// 마우스 휠 몇 칸이다. 페이지 넘김은 겹치는 행이 없다.
const MAX_SHIFT: usize = 8;
/// 영역 스크롤을 내는 바이트(영역 지정, 커서 이동, 줄바꿈들, 영역 해제)의 어림 —
/// 이만큼 아끼지 못하면 밀지 않는다.
const SHIFT_MIN_GAIN: usize = 40;

/// 뷰포트가 살아 있으려면 화면에 최소한 이만큼은 있어야 한다 — 위쪽에 삽입
/// 영역이 한 줄도 없으면 히스토리를 밀어 넣을 자리가 없다.
pub const MIN_ROWS: u16 = 4;

/// 화면 한 행에 대해 painter 가 아는 것.
#[derive(Debug, Clone)]
struct Row {
    /// 마지막으로 방출한 행 페이로드. NUL 하나면 "아직 안 그림"이다 — 빈 문자열이면
    /// **빈 줄을 그렸다**와 구별되지 않는다. 실제 페이로드는 언제나 `ESC[0m ESC[K` 로
    /// 시작하므로 NUL 하나면 족하다.
    payload: String,
    /// 그 행이 화면에서 만드는 칸들. `None` 이면 칸으로 나눌 수 없거나 모른다 —
    /// 다음에 바뀌면 통째로 쓴다.
    cells: Option<RowCells>,
}

impl Row {
    fn unknown() -> Self {
        Self { payload: String::from('\u{0}'), cells: None }
    }

    /// 스크롤이 드러낸 행 — 터미널이 기본 배경의 빈칸으로 채운다.
    fn blank(cols: usize) -> Self {
        Self { payload: String::from(BLANK_PAYLOAD), cells: Some(RowCells::blank(cols)) }
    }
}

/// 터미널이 커서의 모양과 보임을 어떻게 갖고 있다고 아는가.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Caret {
    /// 모른다 — 처음이거나 화면을 통째로 지운 뒤. 다음 프레임이 내보낸다.
    Unknown,
    /// 기본 모양으로 보인다(`ESC[0 q ESC[?25h`).
    Shown,
    Hidden,
}

/// 뷰포트 행 `lo..=hi` 를 터미널이 `by` 행 밀어 주면 새 프레임이 쓸 행이 줄어든다.
#[derive(Debug, Clone, Copy)]
struct Shift {
    /// 뷰포트 안의 첫 행과 끝 행(끝 포함) — 영역이다.
    lo: usize,
    hi: usize,
    by: usize,
    /// 참이면 내용이 위로 올라간다(줄 삭제), 아니면 아래로(역인덱스).
    up: bool,
}

/// 인라인 뷰포트 painter.
#[derive(Debug)]
#[allow(clippy::struct_excessive_bools)] // What the painter knows of the terminal and its frame, a flag a fact.
pub struct Painter<W: Write> {
    out: W,
    cols: u16,
    rows: u16,
    /// 뷰포트 첫 행(0 기준). 언제나 1 이상이다 — 0 이면 위에 삽입할 자리가 없다.
    top: u16,
    height: u16,
    color: bool,
    /// 마지막으로 실제 방출한 행 페이로드, **화면 절대 행**으로 색인한다
    /// (길이는 `rows`). 안 바뀐 행은 다시 그리지 않는다 — shimmer 프레임이
    /// 초당 30번 도는데 매번 전면 재그리기를 하면 느린 링크에서 눈에 보인다.
    ///
    /// 뷰포트 인덱스가 아니라 절대 행인 것이 핵심이다. 뷰포트 **안에** 줄이
    /// 하나 끼면(상태 행, 도구 셀) 그 아래는 인덱스가 전부 한 칸씩 밀리는데,
    /// 화면에서는 **같은 절대 행에 그대로 있다** — 머리가 바닥에 붙어 있어
    /// 위로 자라기 때문이다. 인덱스로 색인하면 그 전부가 캐시 미스가 된다.
    /// 실측(스크립트 턴 하나, `ZO_PROBE_PAINT`): draw 104 중 43(41%)이 컴포저
    /// 입력 줄 `│› ` 였다 — 아무도 타이핑하지 않는 턴에서.
    ///
    /// 그래서 행을 옮기는 연산은 캐시를 **밀어야** 한다: [`Self::scroll_band`]
    /// 의 영역 스크롤은 머리 위만 위로, [`Self::insert_history`] 의 머리 밀기는
    /// 아래로, [`Self::scroll_screen`] 은 화면 전체를 위로.
    rendered: Vec<Row>,
    /// 뷰포트 행들의 페이로드를 조립하는 자리. 프레임마다·행마다 새로 만들지 않고
    /// 이 버퍼들을 비워 다시 쓴다.
    payloads: Vec<String>,
    /// 바뀐 행의 새 칸들을 만드는 자리 — 캐시 칸과 맞바꿔 할당을 재사용한다.
    cells_scratch: RowCells,
    /// 행 하나에서 다시 써야 할 구간들, 그리고 그것을 시험 삼아 써 보는 자리.
    runs_scratch: Vec<Run>,
    trial: String,
    /// 이 프레임에서 터미널이 켜 둔 스타일. 프레임의 바이트는 모두 리셋으로 끝나므로
    /// 프레임은 기본 스타일로 시작하고, 바뀐 칸만 쓰면 그 스타일이 프레임 끝까지
    /// 이어진다 — [`Self::end`] 가 필요할 때만 끈다.
    sgr: StyleWriter,
    /// 터미널의 커서가 있다고 아는 자리 `(열, 행)`. 모르면 `None`. [`Self::paint`] 가
    /// 채우고, [`Self::painted_len`] 이 맞을 때만 믿는다.
    at: Option<(u16, u16)>,
    /// [`Self::paint`] 가 이 프레임의 마지막 쓰기였다면 그때 프레임의 길이. 그 뒤
    /// 다른 무엇이 바이트를 더했거나 프레임이 끝났으면 `at` 는 낡았다.
    painted_len: Option<usize>,
    caret: Caret,
    frame: String,
    /// Whether this frame's bytes take the cursor anywhere but along the text
    /// they write — a cursor position, a scroll region — known as they are
    /// written ([`Self::move_to`]): [`Self::end`] hides a shown caret for such
    /// a frame without reading its bytes again.
    moved: bool,
    /// Whether the frame keeps room after its opening for hiding the caret:
    /// it opened while the terminal showed the caret.
    room: bool,
    /// 마지막으로 놓은 커서. 프레임이 아무것도 바꾸지 않았고 커서도 그대로면
    /// 한 바이트도 내보내지 않는다 — 32ms 틱이 유휴에서도 도는데, 매번 동기화
    /// 짝과 CUP 을 흘리면 원격 패인에서 그것만으로 초당 1KB 를 먹는다.
    last_cursor: Option<(u16, u16)>,
    failed: bool,
    /// The popup covering the head, if one is up — see [`Self::set_popup_height`].
    popup: Option<Popup>,
    /// The newest history lines this painter printed — as they were handed
    /// in, before wrapping — newest last, at most [`RING_LINES`] of them.
    /// Wrapped at the screen's width they are the transcript's rows on
    /// screen: the last `known_above` of those rows stand in that order
    /// directly above the band (or the head, when the band is gone). That is
    /// what lets a popup draw over those rows and put them back afterwards,
    /// and a resize rebuild them at the new width.
    history_tail: VecDeque<Line>,
    /// The line the ring's newest entry came from, held so the rows of one
    /// line arriving in SEPARATE `insert_history` calls — one row per 8 ms
    /// commit tick, since the 120 fps ticker — still fold into one ring entry.
    /// Held as the `Arc` itself, not its address: a dropped line's address can
    /// be reused by the next one, and an address match would then skip a new
    /// line. Before this a two-row paragraph committed across two ticks stood
    /// twice in the ring, and a resize rebuilt it twice on screen (the
    /// pane-resize reflow e2e, red 2 of 3 runs after 490d5bdd).
    last_ring_origin: Option<std::sync::Arc<Line>>,
    /// How many of the newest ring line's rows are on screen. A line that
    /// arrives row by row is one ring line from its first row, so until its
    /// last row is said the ring knows more rows than the screen has.
    /// `usize::MAX` once the whole line stands there.
    newest_rows: usize,
    /// Rows the ring can vouch for, directly above the band: screen rows
    /// `top - gap - known_above .. top - gap` are the ring's last rows, in
    /// order.
    known_above: u16,
    /// The band: blank rows directly above the head, `top - gap .. top`.
    ///
    /// The head sits on the floor and the transcript fills the screen from
    /// the top, so the rows between the transcript's last row and the head
    /// are blank until history fills them from the top — one row after the
    /// last — a growing head takes them from the bottom, or a shrinking head
    /// gives its own rows back to them. Nothing scrolls while the band has a
    /// row to give; only when it is gone does history scroll the region above
    /// the head, and that is when the transcript's first rows reach
    /// scrollback (a short transcript never does). A blank band scrolled up
    /// instead would stand in the transcript, and in scrollback — the
    /// 2026-09-03 "또 공백" band under a cell that had filled the pane.
    ///
    /// The band never reaches row zero (`top - gap >= 1`): the row above it
    /// is where the walk that writes into it starts (`ESC[12;1H` then
    /// `\r\n` per line, the captured grammar).
    gap: u16,
    /// Whether the transcript has reached the head since the screen was
    /// built: history closed the band, or a growing head scrolled the
    /// region above it. Before that the band is a short transcript's margin
    /// and the head keeps the floor whatever it does — the product owner's
    /// rule (2026-09-06 morning). After it, the rows a shrinking head gives
    /// up are a HOLE, not a margin: left above the head they stood as a break
    /// under the last reply, taller the more commands the finished group had
    /// folded away ("ran 8 commands 가 숫자에 따라 간격이 더 떨어짐",
    /// 2026-09-06). So the head keeps its top instead and the hole goes under
    /// its footer, where the history that follows closes it — pushing the
    /// head down only as far as it needs. Claude Code's spinner row does the
    /// same. A head that covered the screen is the exception (see
    /// [`Self::set_height`]), and it hands the band back as a margin.
    reached: bool,
    /// Rows under the footer that a shrinking head gave up since it last
    /// stood on the floor — never more than the room under it. This is the
    /// room [`Self::settle_on_the_floor`] closes between turns; the room a
    /// popup's scroll left is not (a settle there would open the very void the
    /// model-picker e2e guards), and history pushing the head down or a head
    /// growing in place spends it first.
    slack: u16,
    /// The head in two parts, when the last sizing asked for that — see
    /// [`Self::set_lifted_height`]. `None` is the one block every other
    /// caller sizes.
    lift: Option<Lift>,
    /// The theme's revision ([`super::theme::revision`]) the cached rows
    /// were written under. A row is compared by its spans, and a span holds
    /// a role or a colour slot, which is the same in every theme: when the
    /// theme changes (`/theme`) the cache is dropped, so the next frame
    /// writes every row of the head again in the new colours.
    theme_revision: u64,
}

/// A block of history on the screen: its ring entries `first..end`, the rows
/// it and what follows it take, the screen row it starts on and the most rows
/// it may take where it stands ([`Painter::locate`]).
#[derive(Debug, Clone, Copy)]
struct Block {
    first: usize,
    end: usize,
    was: usize,
    after: usize,
    start: usize,
    room: usize,
}

/// A head whose first rows stand directly under the transcript while the rest
/// stands on the floor — [`Painter::set_lifted_height`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Lift {
    /// How many of the rows handed to [`Painter::paint`] are the part under
    /// the transcript.
    upper: u16,
    /// The blank rows the head holds between its two parts: the band, kept
    /// inside the head for as long as it is lifted.
    apart: u16,
}

/// Lines the ring keeps — several screens, so a resize can refill the rows
/// above the head from it. A line is a few spans; this is kilobytes.
pub(super) const RING_LINES: usize = 400;

/// Rows a popup may scroll the screen for beyond what the ring can put back —
/// the void it may leave under the head when it closes. Three is the inline
/// chrome the e2e harness allows between a cell and the composer.
const POPUP_SCROLL_ALLOWANCE: u16 = 3;
/// The least a popup is offered whatever the ring knows: the ten rows the
/// captured `/model` surface had (seven chrome rows and a three-row window).
const POPUP_FLOOR_ROWS: u16 = 10;

/// A surface that takes the bottom of the screen for a while — a picker, a
/// dialog, a question — drawn OVER the rows above the head instead of
/// scrolling them away, so closing it puts the screen back as it was.
#[derive(Debug, Clone, Copy)]
struct Popup {
    /// Where the head was, and how tall, before the popup went up.
    base_top: u16,
    base_height: u16,
    /// The two parts that head stood in. A popup is one block, so the lift
    /// waits here and comes back with the head.
    lift: Option<Lift>,
}

impl<W: Write> Painter<W> {
    /// 화면 크기와 지금 커서 행(0 기준)을 알고 연다.
    ///
    /// The head opens on the floor — with no height yet, the last row — and
    /// the rows from the cursor down to it are the band: the shell left the
    /// cursor on a fresh line, and everything under it is blank. The rows
    /// above the cursor are the shell's, and stay. Before this the head
    /// opened AT the cursor and followed the transcript down, codex's way; a
    /// short transcript left the composer mid-pane with blank rows under it
    /// (the 2026-09-06 screenshot: "pinned to the bottom, like Claude Code").
    pub fn new(out: W, cols: u16, rows: u16, cursor_row: u16, color: bool) -> Self {
        let rows = rows.max(MIN_ROWS);
        let top = rows - 1;
        let first = cursor_row.max(1).min(top);
        Self {
            out,
            cols: cols.max(1),
            rows,
            top,
            height: 0,
            color,
            // 화면 한 장 크기로 열어 둔다. 캐시가 절대 행 색인이므로 길이는
            // 뷰포트가 아니라 **화면**을 따른다 — 예전에는 `set_height` 의
            // resize 가 키워 줬는데, 이제 거기서 자리를 늘리지 않는다.
            rendered: vec![Row::unknown(); rows as usize],
            payloads: Vec::new(),
            cells_scratch: RowCells::default(),
            runs_scratch: Vec::new(),
            trial: String::new(),
            sgr: StyleWriter::new(),
            at: None,
            painted_len: None,
            caret: Caret::Unknown,
            frame: String::new(),
            moved: false,
            room: false,
            last_cursor: None,
            failed: false,
            popup: None,
            history_tail: VecDeque::new(),
            last_ring_origin: None,
            newest_rows: usize::MAX,
            known_above: 0,
            gap: top - first,
            reached: top == first,
            slack: 0,
            lift: None,
            theme_revision: super::theme::revision(),
        }
    }

    /// 출력 쓰기가 한 번이라도 실패했는지 — 패인이 닫혔다는 뜻이다.
    pub const fn failed(&self) -> bool {
        self.failed
    }

    pub const fn cols(&self) -> u16 {
        self.cols
    }

    pub const fn rows(&self) -> u16 {
        self.rows
    }

    /// 뷰포트가 쓸 수 있는 최대 높이 — 위쪽 삽입 자리 한 줄은 늘 남긴다.
    pub const fn max_height(&self) -> u16 {
        self.rows.saturating_sub(1)
    }

    // ------------------------------------------------------------------
    // 프레임
    // ------------------------------------------------------------------

    /// 프레임을 (아직 안 열렸으면) 연다.
    ///
    /// 여는 일은 방출하는 쪽이 스스로 한다. 호출자가 `begin` 을 잊고 히스토리를
    /// 넣으면 그 바이트가 다음 `begin` 의 `clear` 에 통째로 사라지기 때문이다 —
    /// 실제로 그렇게 유저 셀 하나가 조용히 증발했었다.
    ///
    /// While the terminal shows the caret the frame keeps room after its
    /// opening for hiding it, so [`Self::end`] neither reads the bytes again
    /// nor pushes them along to put the hiding in front of them.
    fn open(&mut self) {
        if self.frame.is_empty() {
            self.frame.push_str(SYNC_BEGIN);
            self.room = self.caret == Caret::Shown;
            if self.room {
                self.frame.push_str(CURSOR_HIDE);
            }
            self.moved = false;
        }
    }

    /// [`cup`] into the frame: it is one that moves the cursor ([`Self::moved`]).
    fn move_to(&mut self, col: u16, row: u16) {
        self.moved = true;
        cup(&mut self.frame, col, row);
    }

    /// [`set_scroll_region`] into the frame, which then moves the cursor.
    fn scroll_region(&mut self, top: u16, bottom: u16) {
        self.moved = true;
        set_scroll_region(&mut self.frame, top, bottom);
    }

    /// 프레임을 닫고 흘려보낸다. `cursor` 가 `None` 이면 커서를 숨긴다
    /// (다이얼로그가 떠 있을 때 — 캡처의 신뢰 다이얼로그 프레임이 그렇다).
    pub fn end(&mut self, cursor: Option<(u16, u16)>) {
        let painted_len = self.painted_len.take();
        if self.frame.len() <= self.opening() && cursor == self.last_cursor {
            self.frame.clear();
            return;
        }
        self.open();
        self.last_cursor = cursor;
        // 터미널이 이미 아는 것은 다시 보내지 않는다. 스타일은 켜 둔 것이 있을 때만
        // 끄고, 커서의 모양·보임은 지난 프레임이 놓은 그대로면 두며, 커서 자리는
        // 마지막에 쓴 글자가 이미 거기서 끝났으면 다시 찾아가지 않는다.
        let placed = painted_len.filter(|len| *len == self.frame.len()).and(self.at);
        // A caret the terminal is showing is hidden for a frame that takes the
        // cursor to other rows, and shown again once it is back. A terminal that
        // holds no frame (no DEC 2026: Terminal.app) paints whenever it likes,
        // and showed the caret on every row a frame wrote — while an answer
        // streamed, in every frame (t-135806). A keystroke written at the caret
        // takes it nowhere and hides nothing. The frame knows which it is as it
        // is built, and the hiding has its room at the frame's front.
        let hidden_on_the_way = self.caret == Caret::Shown && cursor.is_some() && self.moved;
        if !self.sgr.is_plain() {
            self.frame.push_str(RESET);
            self.sgr.reset();
        }
        match cursor {
            Some((col, row)) if hidden_on_the_way => {
                if placed != Some((col, row)) {
                    cup(&mut self.frame, col, row);
                }
                self.frame.push_str(CURSOR_SHOW_AGAIN);
            }
            Some((col, row)) => {
                if self.caret != Caret::Shown {
                    self.frame.push_str(CURSOR_SHOW);
                    self.caret = Caret::Shown;
                }
                if placed != Some((col, row)) {
                    cup(&mut self.frame, col, row);
                }
            }
            None => {
                if self.caret != Caret::Hidden {
                    self.frame.push_str(CURSOR_HIDE);
                    self.caret = Caret::Hidden;
                }
            }
        }
        self.at = cursor;
        self.frame.push_str(SYNC_END);
        // A frame that hides nothing gives the room back: the opening moves
        // into it, in place. Reuse `self.frame`'s capacity across frames.
        let from = if self.room && !hidden_on_the_way {
            self.frame.replace_range(CURSOR_HIDE.len()..FRAME_OPEN, SYNC_BEGIN);
            CURSOR_HIDE.len()
        } else {
            0
        };
        if from < self.frame.len()
            && !self.failed
            && (self.out.write_all(&self.frame.as_bytes()[from..]).is_err()
                || self.out.flush().is_err())
        {
            self.failed = true;
        }
        self.frame.clear();
    }

    /// How many bytes an open frame holds before anything is written in it.
    const fn opening(&self) -> usize {
        if self.room {
            FRAME_OPEN
        } else {
            SYNC_BEGIN.len()
        }
    }

    /// 아직 흘려보내지 않은 프레임 바이트를 꺼낸다.
    ///
    /// 테스트 이음매다 — 캡처 대조는 터미널에 실제로 쓰지 않고 **한 프레임의
    /// 바이트**를 봐야 하는데, `end` 는 그걸 쓰고 버린다.
    pub fn take_frame(&mut self) -> String {
        // The bytes are not going to the terminal: what the pen and the caret were
        // is what they were before them, and this painter no longer knows it.
        self.sgr.reset();
        self.painted_len = None;
        let mut frame = std::mem::take(&mut self.frame);
        if !frame.is_empty() {
            #[cfg(test)]
            assert_eq!(
                self.moved,
                moves_cursor(&frame[self.opening()..]),
                "the frame's word on moving the cursor is not its bytes': {frame:?}"
            );
            // The room kept for hiding the caret is no byte of the frame.
            if self.room {
                frame.drain(SYNC_BEGIN.len()..FRAME_OPEN);
            }
        }
        frame
    }

    /// Bytes that are not a cell — a terminal notification (`super::bell`) —
    /// ride the next frame through the one write door, so they never
    /// interleave with a half-written row.
    pub fn emit_raw(&mut self, bytes: &str) {
        if bytes.is_empty() {
            return;
        }
        self.open();
        self.frame.push_str(bytes);
    }

    fn write(&mut self, payload: &str) {
        if payload.is_empty() || self.failed {
            return;
        }
        if self.out.write_all(payload.as_bytes()).is_err() || self.out.flush().is_err() {
            self.failed = true;
        }
    }

    // ------------------------------------------------------------------
    // 기하
    // ------------------------------------------------------------------

    /// The screen changed size.
    ///
    /// The head goes to the new floor, taller or shorter — even from a row
    /// above the OLD floor: Zed can report a new grid while DSR and the live
    /// streaming head still describe the old absolute rows. Preserving those
    /// rows leaves the composer and footer mid-screen with every new row blank
    /// underneath (reproduced at 40→60 rows with a live spinner, 2026-09-05).
    ///
    /// The transcript above is rebuilt from the ring at the new width, from
    /// the row it started on when it fits above the head — a short transcript
    /// stays at the top of a pane that grew — and bottom-aligned when it does
    /// not: the last rows are the ones a person was reading. The band is what
    /// is left between the two. Re-anchoring the head alone left rows wrapped
    /// for the old width ("반응형 창에 맞게 출력되게", 2026-09-03).
    pub fn resize(&mut self, cols: u16, rows: u16) {
        self.open();
        // A popup up at this moment is closed on paper only — its rows are
        // repainted by the invalidation below.
        let head_top = self.popup.map_or(self.top, |popup| popup.base_top);
        let old_rows = self.rows;
        let old_cols = self.cols;
        let old_top = self.top;
        // Where the transcript starts: the first row the ring vouches for,
        // or the band's first row when it vouches for none.
        let anchor = head_top
            .saturating_sub(self.gap)
            .saturating_sub(self.known_above);
        self.cols = cols.max(1);
        self.rows = rows.max(MIN_ROWS);
        // A head in two parts is one block again for the rebuild: the rows it
        // held blank are the band's, and the frame that follows lifts it from
        // wherever the transcript ends on the new screen. A signal that
        // changed no size leaves it as it stands.
        if self.rows != old_rows || self.cols != old_cols {
            if let Some(lift) = self.lift.take() {
                self.height = self.height.saturating_sub(lift.apart);
            }
        }
        let height = self.height.min(self.max_height());
        // With no height yet the floor is the last row, as at `new`.
        self.top = self.rows.saturating_sub(height.max(1)).max(1);
        self.height = height;
        if self.rows == old_rows && self.cols == old_cols && self.top == old_top {
            // The size did not change after all: the head repaints, in case
            // the signal meant the terminal redrew.
            self.move_to(0, self.top);
            self.frame.push_str("\u{1b}[J");
            self.invalidate();
            return;
        }
        // A duplicate signal repaints the same popup above its original base.
        // Only a geometry rebuild replaces the base and its history gap.
        self.popup = None;
        // codex rebuilds the rows above the viewport from the transcript after
        // a resize; the ring is this painter's transcript. The screen is
        // cleared whole first — a terminal that grew either kept its rows at
        // the top (this window's grid) or pulled scrollback down to the bottom
        // (Zed's), and the rebuild owes nothing to either.
        self.move_to(0, 0);
        self.frame.push_str("\u{1b}[J");
        self.invalidate();
        let tail = self.tail_rows(usize::from(self.top));
        let count = u16::try_from(tail.len()).unwrap_or(u16::MAX).min(self.top);
        let from = if anchor.saturating_add(count) <= self.top {
            anchor
        } else {
            self.top - count
        };
        for (offset, payload) in (0..count).zip(&tail) {
            self.move_to(0, from + offset);
            self.frame.push_str(payload);
        }
        self.known_above = count;
        self.newest_rows = usize::MAX;
        self.gap = self.top - (from + count).max(1);
        self.reached = self.gap == 0;
        self.slack = 0;
    }

    /// 뷰포트 높이를 `height` 로 맞춘다.
    ///
    /// The head stays on the floor whichever way it goes. Growing, it takes
    /// rows from the band above it first — they are blank, so nothing moves
    /// and nothing is written — and scrolls the region above it only for
    /// what the band cannot give: the transcript's first rows leave for
    /// scrollback, and the head's own rows stay where they are. Shrinking
    /// under a short transcript, it gives the rows at its top back to the
    /// band: they are cleared, nothing scrolls, and the rows under them —
    /// composer, footer — keep their absolute rows, so a status row coming
    /// and going costs one row's paint and moves the transcript not at all.
    ///
    /// Shrinking once the transcript has REACHED it (`reached`), the head
    /// keeps its top and gives the rows up under its footer instead: given
    /// back above, they stood as a hole between the transcript and the head
    /// — eight blank rows after a group of eight commands folded to one
    /// ("ran 8 commands 가 숫자에 따라 간격이 더 떨어짐", 2026-09-06) — and
    /// the transcript cannot come back down to close it. Under the footer
    /// they are the room the next history pushes the head down into, only
    /// as far as it needs ([`Self::insert_history`]).
    ///
    /// A head that covered the screen — a picker, a cell as tall as the pane
    /// — shrinks back to the floor whatever `reached` says, and hands the
    /// band back as a margin: what stood above it went to scrollback when it
    /// grew, so there is no transcript on screen to stay attached to, and
    /// anchored at its top it stayed on row one with the rest of the screen
    /// blank under it ("resume하고 화면이 깨지는 버그", 2026-09-02).
    ///
    /// A head short of the floor — after such a shrink, or a popup that
    /// scrolled the screen for rows the ring could not put back — keeps its
    /// row and grows down toward the floor; the history that follows pushes
    /// it the rest of the way it needs.
    pub fn set_height(&mut self, height: u16) {
        if self.popup.is_some() {
            self.close_popup();
        }
        self.size(height.min(self.max_height()).max(1), None);
    }

    /// Space from the last committed row to the floor, including the head.
    pub(super) const fn room_below_history(&self) -> u16 {
        self.rows - (self.top - self.gap)
    }

    /// Size the head for `height` rows of which the first `upper` are said
    /// right under the transcript — a running step, the working row — while
    /// the rest stands on the floor: the composer and what is under it.
    ///
    /// The head stays one block: it covers every row from the transcript's
    /// last down to the floor and holds the rows between its two parts blank
    /// (`Lift::apart`). The band is inside it for that long. History takes
    /// those rows back as it needs them ([`Self::insert_history`]), so the
    /// part under the transcript moves down a row for each row said, the way
    /// a row being written does, and the part on the floor never moves — not
    /// for a cell that folds either, whose rows join the blank ones instead
    /// of leaving the footer above the floor. Sized back as one block
    /// ([`Self::set_height`]), it gives the rows above its floor part to the
    /// band again.
    ///
    /// Before this the whole head stood on the floor, and a conversation
    /// shorter than the pane showed its work at the bottom with every row
    /// under the person's words empty ("위에 부분이 비어있고 밑에만
    /// 나오자나", 2026-11-11).
    ///
    /// With no `upper` rows this is [`Self::set_height`]; with rows that
    /// already fill the room under the transcript the two parts touch, and
    /// growth scrolls the region above the head as it always did.
    pub fn set_lifted_height(&mut self, upper: u16, height: u16) {
        if upper == 0 {
            self.set_height(height);
            return;
        }
        if self.popup.is_some() {
            self.close_popup();
        }
        let height = height.min(self.max_height()).max(1);
        // Everything under the transcript: the band, the head, and the rows
        // a shrink or a popup left under its footer.
        let apart = self.room_below_history().saturating_sub(height);
        self.size(height + apart, Some(Lift { upper: upper.min(height), apart }));
        // It stands on the floor now, whatever was under it before.
        self.slack = 0;
    }

    /// [`Self::set_height`] and [`Self::set_lifted_height`], once the popup
    /// is down and the height is one the screen can hold: `height` counts the
    /// blank rows of `lift`.
    fn size(&mut self, height: u16, lift: Option<Lift>) {
        let was_lifted = self.lift.is_some();
        self.lift = lift;
        if height == self.height {
            return;
        }
        probe_paint(usize::from(height), false, "HEIGHT-CHANGE");
        self.open();
        let old_height = self.height;
        let on_the_floor = self.top + old_height == self.rows;
        if height < old_height {
            let covered = old_height >= self.max_height();
            if on_the_floor && (!self.reached || covered || was_lifted) {
                // The band is a margin again: the rows the head gives up are
                // blank under a transcript that either never reached it or
                // left the screen while it covered it — or they are the rows
                // a lifted head stood in above its floor part, which stays
                // where it is.
                if !was_lifted || covered {
                    self.reached = false;
                }
                let given_up = old_height - height;
                let new_top = self.top + given_up;
                for row in self.top..new_top {
                    // A lifted head gives up mostly rows it held blank, and
                    // the cache says which: those cost nothing.
                    if was_lifted
                        && self.rendered.get(usize::from(row)).is_some_and(|shown| shown.payload == BLANK_PAYLOAD)
                    {
                        continue;
                    }
                    self.move_to(0, row);
                    self.frame.push_str("\u{1b}[K");
                }
                for row in self
                    .rendered
                    .iter_mut()
                    .take(usize::from(new_top))
                    .skip(usize::from(self.top))
                {
                    *row = Self::unknown_row();
                }
                self.gap += given_up;
                self.top = new_top;
            } else {
                self.move_to(0, self.top + height);
                self.frame.push_str("\u{1b}[J");
                self.forget_from(self.top + height);
                self.slack = self
                    .slack
                    .saturating_add(old_height - height)
                    .min(self.rows - (self.top + height));
            }
            self.height = height;
            return;
        }
        let deficit = (self.top + height).saturating_sub(self.rows);
        if deficit > 0 {
            let eaten = self.gap.min(deficit);
            let scrolled = deficit - eaten;
            self.gap -= eaten;
            if scrolled > 0 {
                self.scroll_band(scrolled);
                // The transcript is at the head now, and its first rows are
                // in scrollback: whatever the head gives up from here is a
                // hole, not a margin.
                self.reached = true;
            }
            // `height <= rows - 1`, so the head's new top is at least row one.
            let old_top = self.top;
            self.top -= deficit;
            self.known_above = self.known_above.min(self.top - self.gap);
            // The rows taken are blank on screen — the band's, and the ones
            // the scroll brought up. A head that holds some of them blank
            // knows it, so painting them writes nothing; one block writes
            // every row it takes, as it always did.
            if lift.is_some_and(|lift| lift.apart > 0) {
                let cols = usize::from(self.cols);
                for row in self
                    .rendered
                    .iter_mut()
                    .take(usize::from(old_top))
                    .skip(usize::from(self.top))
                {
                    *row = Row::blank(cols);
                }
            }
        } else {
            // Short of the floor with room under it: the rows the head takes
            // are cleared and forgotten, and it grows down in place.
            self.move_to(0, self.top + old_height);
            self.frame.push_str("\u{1b}[J");
            self.forget_from(self.top + old_height);
            self.slack = self.slack.saturating_sub(height - old_height);
        }
        self.height = height;
    }

    /// How tall a popup may be before it starts costing rows: the head and
    /// whatever is under it, the band and the transcript rows above it the
    /// ring can put back, and the allowance — never less than the old
    /// ten-row surface, never more than the screen. The view sizes a
    /// picker's window from this.
    #[must_use]
    pub fn popup_budget(&self) -> u16 {
        let (base_top, base_height) = self
            .popup
            .map_or((self.top, self.height), |popup| (popup.base_top, popup.base_height));
        let below = self.rows.saturating_sub(base_top.saturating_add(base_height));
        base_height
            .saturating_add(below)
            .saturating_add(self.gap)
            .saturating_add(self.known_above)
            .saturating_add(POPUP_SCROLL_ALLOWANCE)
            .max(POPUP_FLOOR_ROWS)
            .min(self.max_height())
    }

    /// Size the head for a popup — a picker, a dialog, a question — that takes
    /// the bottom of the screen for a while.
    ///
    /// The popup is drawn OVER the rows above the head instead of scrolling
    /// them into scrollback for its room, and [`Self::set_height`] puts those
    /// rows back when it closes — the band blank, the transcript from the
    /// ring of history this painter printed — so the screen is exactly what
    /// it was. That is why a popup can be as tall as the screen at no lasting
    /// cost: the old three-row `/model` window existed because every row a
    /// popup scrolled away stayed blank after it closed ("자꾸 빈공백이
    /// 발생해", 2026-09-02).
    ///
    /// Only rows the ring remembers can be covered. A row it does not know —
    /// the shell's rows above a fresh session, the screen was resized and
    /// history has not scrolled through since — may hold something the
    /// person can see, and covering it would erase what nothing could
    /// redraw; that popup takes the old road instead, and scrolls for its
    /// room.
    pub fn set_popup_height(&mut self, height: u16) {
        let height = height.min(self.max_height()).max(1);
        let new_top = self.rows.saturating_sub(height).max(1);
        let mut base = self.popup.unwrap_or(Popup {
            base_top: self.top,
            base_height: self.height,
            lift: self.lift,
        });
        // A popup is one block: the rows it is handed are painted as they
        // come, and the head's two parts come back when it closes.
        self.lift = None;
        self.open();
        // Rows above the head the ring cannot put back are scrolled away for
        // the room instead — the same road every growth took before, and the
        // void it leaves when the popup closes is exactly that many rows.
        let excess = base
            .base_top
            .saturating_sub(new_top)
            .saturating_sub(self.gap)
            .saturating_sub(self.known_above);
        if excess > 0 {
            probe_paint(usize::from(excess), false, "POPUP-SCROLL");
            self.scroll_screen(excess);
            base.base_top = base.base_top.saturating_sub(excess).max(1);
            self.top = self.top.saturating_sub(excess).max(1);
            self.known_above = self
                .known_above
                .min(base.base_top.saturating_sub(self.gap));
        }
        self.popup = Some(base);
        if (self.top, self.height) == (new_top, height) {
            return;
        }
        probe_paint(usize::from(height), false, "POPUP-HEIGHT");
        // Rows a shorter popup uncovers are given back at once …
        if new_top > self.top {
            self.restore_rows(self.top, new_top.min(base.base_top), base.base_top);
        }
        // … and rows of the base viewport it no longer draws over are cleared,
        // so nothing of the old composer shows between the two.
        for row in base.base_top.max(self.top)..new_top {
            self.move_to(0, row);
            self.frame.push_str("\u{1b}[K");
        }
        // Rows newly covered are only forgotten by the cache: the popup
        // repaints them, and what they held is in the ring.
        let forget_to = self.top.max(new_top);
        for row in self
            .rendered
            .iter_mut()
            .take(usize::from(forget_to))
            .skip(usize::from(new_top))
        {
            *row = Self::unknown_row();
        }
        for row in self
            .rendered
            .iter_mut()
            .take(usize::from(new_top.max(base.base_top)))
            .skip(usize::from(base.base_top.max(self.top)))
        {
            *row = Self::unknown_row();
        }
        self.top = new_top;
        self.height = height;
    }

    /// Put the screen back the way it was before the popup: the rows it
    /// covered are reprinted — the band blank, the transcript from the ring —
    /// the head returns to where it was, and whatever the popup drew below
    /// the head's old extent is cleared.
    fn close_popup(&mut self) {
        let Some(base) = self.popup.take() else {
            return;
        };
        self.open();
        let covered_to = base.base_top.min(self.rows);
        if self.top < covered_to {
            self.restore_rows(self.top, covered_to, base.base_top);
        }
        self.top = base.base_top;
        self.height = base.base_height;
        self.lift = base.lift;
        // The base viewport was drawn over: every row of it repaints next
        // frame, and what the popup left under it goes.
        for row in self.rendered.iter_mut().skip(usize::from(self.top)) {
            *row = Self::unknown_row();
        }
        let below = self.top + self.height;
        if below < self.rows {
            self.move_to(0, below);
            self.frame.push_str("\u{1b}[J");
        }
    }

    /// Reprint rows `from..to` — screen rows above `base_top`, the head's
    /// row — as they were: the band's rows blank, the rows above it from the
    /// ring; a row the ring does not reach is left blank.
    fn restore_rows(&mut self, from: u16, to: u16, base_top: u16) {
        let transcript_bottom = base_top.saturating_sub(self.gap);
        let tail = self.tail_rows(usize::from(self.known_above));
        for row in from..to {
            let payload = (row < transcript_bottom)
                .then(|| {
                    let back = usize::from(transcript_bottom - row);
                    (back <= usize::from(self.known_above))
                        .then(|| tail.len().checked_sub(back).and_then(|index| tail.get(index)))
                        .flatten()
                })
                .flatten();
            self.move_to(0, row);
            match payload {
                Some(payload) => self.frame.push_str(payload),
                None => self.frame.push_str("\u{1b}[0m\u{1b}[K"),
            }
            if let Some(slot) = self.rendered.get_mut(usize::from(row)) {
                *slot = Self::unknown_row();
            }
        }
    }

    pub(super) fn invalidate(&mut self) {
        self.rendered.clear();
        self.rendered
            .resize(self.rows as usize, Self::unknown_row());
    }

    /// "아직 안 그림" 표식 — [`Row::unknown`].
    fn unknown_row() -> Row {
        Row::unknown()
    }

    /// 캐시를 화면 절대 좌표로 `delta` 행만큼 민다(양수면 아래로). 밀려 들어온
    /// 자리는 "안 그림"이 된다 — 화면에서도 새로 드러난 자리다.
    fn shift_cache(&mut self, delta: i32) {
        if delta == 0 || self.rendered.is_empty() {
            return;
        }
        let len = self.rendered.len();
        let step = delta.unsigned_abs() as usize;
        if step >= len {
            self.invalidate();
            return;
        }
        if delta > 0 {
            self.rendered.rotate_right(step);
            for row in &mut self.rendered[..step] {
                *row = Self::unknown_row();
            }
        } else {
            self.rendered.rotate_left(step);
            for row in &mut self.rendered[len - step..] {
                *row = Self::unknown_row();
            }
        }
    }

    /// Push the head `rows` down toward the floor: the region from its first
    /// row to the screen's last scrolls DOWN — the captured grammar
    /// (`ESC[13;40r ESC[13;1H ESC M …`) — and the rows that open above it
    /// join the band. The cache follows, being absolute rows.
    fn push_head_down(&mut self, rows: u16) {
        if rows == 0 {
            return;
        }
        self.scroll_region(self.top + 1, self.rows);
        self.move_to(0, self.top);
        for _ in 0..rows {
            self.frame.push_str(REVERSE_INDEX);
        }
        self.frame.push_str(SCROLL_REGION_RESET);
        self.top += rows;
        self.gap += rows;
        self.slack = self.slack.saturating_sub(rows);
        self.shift_cache(i32::from(rows));
    }

    /// Between turns the head goes back onto the floor.
    ///
    /// Mid-turn a shrinking head keeps its top (`reached`) so no hole opens
    /// above it; the rows it gave up wait under its footer. Once nobody is
    /// working, those rows become the band above the head instead — a blank
    /// row or two over the composer, the spacing an idle screen has anyway —
    /// so the composer rests on the last row whenever the turn is over: the
    /// rule of 2026-09-06 morning, and what the fresh-session e2es pin.
    ///
    /// Only the rows a shrink gave up (`slack`) are closed this way. Room a
    /// popup's scroll left under the head is NOT: the transcript's last rows
    /// stand directly above that head, and pushing it down would open a blank
    /// band between them — the vertical void the model-picker e2e guards.
    /// That room is closed by the history that follows, as before. A popup
    /// on the screen keeps its base; it settles when it closes.
    pub fn settle_on_the_floor(&mut self) {
        if self.popup.is_some() || self.height == 0 || self.slack == 0 {
            return;
        }
        let room = self.rows.saturating_sub(self.top + self.height);
        let rows = room.min(self.slack);
        if rows == 0 {
            return;
        }
        self.open();
        self.push_head_down(rows);
    }

    /// Scroll the region above the head — screen rows `0..top` — up by
    /// `rows`, for a head growing past the floor once the band is gone. The
    /// region's top margin is the first screen row, so what leaves it is what
    /// the terminal keeps in scrollback: the transcript's first rows. The
    /// rows directly above the head come up blank for the head to take, and
    /// the head's own rows do not move — composer and footer keep their
    /// absolute rows, and the cache keeps them. The head is at least two
    /// rows down when it can still grow, so the region is never one row.
    fn scroll_band(&mut self, rows: u16) {
        self.scroll_region(1, self.top);
        self.move_to(0, self.top - 1);
        for _ in 0..rows {
            self.frame.push('\n');
        }
        self.frame.push_str(SCROLL_REGION_RESET);
        let end = usize::from(self.top).min(self.rendered.len());
        let by = usize::from(rows).min(end);
        if by == 0 {
            return;
        }
        self.rendered[..end].rotate_left(by);
        for row in &mut self.rendered[end - by..end] {
            *row = Self::unknown_row();
        }
    }

    /// Scroll the whole screen up by `rows` — for a popup taking rows the
    /// ring cannot put back. Everything on screen moves up together: the
    /// cache follows, and the band above the head keeps its size.
    fn scroll_screen(&mut self, rows: u16) {
        self.move_to(0, self.rows.saturating_sub(1));
        for _ in 0..rows {
            self.frame.push('\n');
        }
        self.shift_cache(-i32::from(rows));
    }

    /// `from` 행부터 화면 끝까지를 "안 그림" 으로 표시한다 — `ESC[J` 로 실제로
    /// 지운 구간과 짝을 이룬다.
    fn forget_from(&mut self, from: u16) {
        let from = from as usize;
        if from >= self.rendered.len() {
            return;
        }
        for row in &mut self.rendered[from..] {
            *row = Self::unknown_row();
        }
    }

    // ------------------------------------------------------------------
    // 히스토리 삽입
    // ------------------------------------------------------------------

    /// An unchanged tool summary or answer can enter history where it stands.
    /// Clearing it on shrink and then writing it back flashes a blank row on
    /// terminals that ignore synchronized output. Only the exact live prefix
    /// qualifies: anything that needs wrapping or scrolling goes through insertion.
    pub(super) fn commit_visible(&mut self, lines: &[Line]) -> bool {
        let Some(lift) = &mut self.lift else { return false };
        let Ok(count) = u16::try_from(lines.len()) else { return false };
        if count == 0 || count > lift.upper || count >= self.height || self.gap != 0
            || self.popup.is_some() || self.theme_revision != super::theme::revision()
        {
            return false;
        }
        let top = usize::from(self.top);
        let mut writer = StyleWriter::new();
        for (i, line) in lines.iter().enumerate() {
            let width = line.measure.map_or(self.cols, |measure| self.cols.min(measure));
            if line.width() > usize::from(width) { return false; }
            self.trial.clear();
            Self::viewport_payload(self.color, line, &mut writer, &mut self.trial);
            if self.rendered[top + i].payload != self.trial { return false; }
        }
        lift.upper -= count;
        self.top += count;
        self.height -= count;
        self.known_above += count;
        self.remember_history(lines);
        true
    }

    /// 완성된 줄들을 뷰포트 **위**에 넣는다 — 띠를 위에서부터 채우고, 띠가
    /// 다 차야 스크롤백으로 민다.
    pub fn insert_history(&mut self, lines: &[Line]) {
        let wrapped = self.wrap_for_screen(lines);
        if self.insert_rows(&wrapped) {
            self.remember_history(lines);
        }
    }

    /// The rows `wrapped` above the head, as [`Self::insert_history`] puts
    /// them: the ring is the caller's to keep. Whether they went in.
    fn insert_rows(&mut self, wrapped: &[Line]) -> bool {
        self.open();
        let Ok(count) = u16::try_from(wrapped.len()) else {
            return false;
        };
        if count == 0 || self.height == 0 {
            return false;
        }
        // History goes under a popup, never into it: the popup comes down
        // first and the next frame draws it again over the new rows.
        if self.popup.is_some() {
            self.close_popup();
        }
        // A head in two parts holds the band's rows blank between them, and
        // these lines take back the ones they need: the head's first row
        // comes down by as many, so the lines are written where its upper
        // part stood and that part is painted again under them — the part on
        // the floor does not move. Lines past the blank rows scroll the
        // region above a head whose two parts now touch.
        if let Some(lift) = self.lift.as_mut() {
            let back = count.min(lift.apart);
            lift.apart -= back;
            self.top += back;
            self.height -= back;
            self.gap += back;
        }
        // History arriving while a full-screen viewport is up — a picker just
        // closed and the resumed transcript is being replayed before the next
        // frame has sized the composer — has nowhere to go: the region above
        // the head is one row, and every line but the last would be lost
        // ("resume 내용이 안보이네", 2026-09-02). Fold the viewport to one row on
        // the floor first (the shrink above gives the rows to the band); the
        // next frame grows it back from the bottom, taking them back.
        if self.height >= self.max_height() {
            self.set_height(1);
        }
        // A head short of the floor — a popup scrolled the screen for rows
        // the ring could not put back — is pushed down onto it first: the
        // region from its first row to the screen's last scrolls DOWN, the
        // captured grammar (`ESC[13;40r ESC[13;1H ESC M …`), and the rows
        // that open above it join the band.
        let bottom = self.top + self.height;
        if bottom < self.rows {
            // Under a transcript that reached the head, the room under the
            // footer is the rows a shrink gave up: the head goes down only as
            // far as these lines need, so no row reopens above it as a hole.
            let room = self.rows - bottom;
            let fresh = if self.reached { room.min(count) } else { room };
            self.push_head_down(fresh);
        }
        let mut rest = wrapped.iter();
        // 1. The band is filled from its first row: the cursor starts on the
        //    row above it and walks down — `ESC[1;14r ESC[12;1H`, then `\r\n`
        //    before each line, the captured grammar — and nothing scrolls.
        //    The band never reaches row zero, so there is always a row to
        //    start on above it.
        let mut writer = super::ansi::StyleWriter::new();
        let walk = count.min(self.gap);
        if walk > 0 {
            let band_top = self.top - self.gap;
            self.scroll_region(1, self.top);
            self.move_to(0, band_top - 1);
            for line in rest.by_ref().take(usize::from(walk)) {
                self.frame.push_str("\r\n");
                self.history_line(line, &mut writer);
            }
            self.gap -= walk;
            self.known_above = self.known_above.saturating_add(walk);
        }
        // 2. What is left scrolls the region above the head — the band is
        //    gone, so the rows directly above the head are the transcript's
        //    last. 상단 마진이 1행이라 여기서 밀려난 줄은 터미널이 스크롤백에
        //    저장한다 — 히스토리가 남는 이유고, 밀려나는 것은 언제나
        //    트랜스크립트의 첫 행이지 빈 띠가 아니다.
        if !rest.as_slice().is_empty() {
            self.scroll_region(1, self.top);
            self.move_to(0, self.top - 1);
            for line in rest {
                self.frame.push_str("\r\n");
                self.history_line(line, &mut writer);
            }
            self.known_above = self.known_above.saturating_add(count - walk);
        }
        // The rows a lifted head still holds blank are the band's: the
        // transcript has not reached the part on the floor while one is left.
        if self.gap == 0 && self.lift.is_none_or(|lift| lift.apart == 0) {
            self.reached = true;
        }
        self.frame.push_str(SCROLL_REGION_RESET);
        // 머리 위는 히스토리가 썼거나 위쪽 스크롤 영역이 통째로 밀어 올렸다 —
        // 뷰포트가 그리는 자리는 아니지만 캐시가 화면 전체를 담으므로 낡은
        // 값을 남기지 않는다.
        for row in self.rendered.iter_mut().take(self.top as usize) {
            *row = Self::unknown_row();
        }
        // The rows the ring can vouch for, directly above the band: at most
        // every row from the top of the screen down to it.
        self.known_above = self.known_above.min(self.top - self.gap);
        true
    }

    fn remember_history(&mut self, lines: &[Line]) {
        // The ring keeps the LINE a row came from, once, not the rows cut
        // from it for this width — that is what lets a resize rebuild the
        // rows above the head at the new width instead of reprinting rows
        // wrapped for the old one ("반응형 창에 맞게 출력되게", 2026-09-03).
        for line in lines {
            let rows = self.screen_rows(line);
            let kept = if let Some(origin) = &line.origin {
                if self
                    .last_ring_origin
                    .as_ref()
                    .is_some_and(|last| std::sync::Arc::ptr_eq(last, origin))
                {
                    self.newest_rows = self.newest_rows.saturating_add(rows);
                    continue;
                }
                self.last_ring_origin = Some(std::sync::Arc::clone(origin));
                self.newest_rows = rows;
                Line::clone(origin)
            } else {
                self.last_ring_origin = None;
                self.newest_rows = usize::MAX;
                line.clone()
            };
            if self.history_tail.len() >= RING_LINES {
                self.history_tail.pop_front();
            }
            self.history_tail.push_back(kept);
        }
    }

    /// How many screen rows `line` takes at this width.
    fn screen_rows(&self, line: &Line) -> usize {
        let screen = usize::from(self.cols);
        let width = line.measure.map_or(screen, |measure| screen.min(usize::from(measure)));
        if line.width() <= width { 1 } else { self.wrap_for_screen(std::slice::from_ref(line)).len() }
    }

    /// How many rows the ring's entry `at` stands in on the screen: those of
    /// its line at this width — and of the newest entry, which a line still
    /// arriving row by row holds before all of it is said, only those said.
    fn entry_rows(&self, at: usize) -> usize {
        let Some(line) = self.history_tail.get(at) else { return 0 };
        let rows = if line.turn_end.is_some() { 1 } else { self.screen_rows(line) };
        if at + 1 == self.history_tail.len() { rows.min(self.newest_rows) } else { rows }
    }

    /// Say `lines` again where a block of history stands: the `old` ring
    /// entries from the one whose row carries `header`'s link. The rows under
    /// the block move down when it grows and up when it shrinks; the rows
    /// above it, and the head, do not move — nothing is cleared, and what
    /// reached scrollback stays there as it was. A block that grows by more
    /// rows than the band holds takes them from the top of the screen, as
    /// history does.
    ///
    /// Only rows the ring vouches for are rewritten: the block and what
    /// follows it must stand on the screen, the block's first row too, and
    /// stay there when it grows. Whether it was done — a block that is
    /// partly in scrollback, a popup over the rows, or a block too tall for
    /// the rows above it say no, and nothing was written.
    pub(super) fn replace_history(&mut self, header: &Hyperlink, old: usize, lines: &[Line]) -> bool {
        if lines.is_empty() || lines.iter().any(|line| line.origin.is_some() || line.turn_end.is_some()) {
            return false;
        }
        let Some(block) = self.locate(header, old) else { return false };
        let Block { first, end, was, after, start, room } = block;
        let rows = self.wrap_for_screen(lines);
        let now = rows.len();
        if now > room {
            return false;
        }
        self.open();
        let touches_the_ring_end = end == self.history_tail.len();
        if now > was {
            let grown = now - was;
            // The rows the block gains are said at the transcript's end — the
            // history's own way in, scrolling and all — and moved up to the
            // block's end under the rows that follow it.
            self.insert_rows(&vec![Line::empty(); grown]);
            let transcript_end = usize::from(self.top - self.gap);
            let start = transcript_end - was - after - grown;
            if after > 0 {
                let block_end = start + was;
                #[allow(clippy::cast_possible_truncation)] // Screen rows are u16.
                {
                    self.scroll_region(block_end as u16 + 1, transcript_end as u16);
                    self.move_to(0, block_end as u16);
                }
                for _ in 0..grown {
                    self.frame.push_str(REVERSE_INDEX);
                }
                self.frame.push_str(SCROLL_REGION_RESET);
            }
            self.write_rows(start, &rows);
        } else {
            self.write_rows(start, &rows);
            let gone = was - now;
            if gone > 0 {
                let transcript_end = usize::from(self.top - self.gap);
                let from = start + now;
                #[allow(clippy::cast_possible_truncation)] // Screen rows are u16.
                {
                    self.scroll_region(from as u16 + 1, transcript_end as u16);
                    self.move_to(0, from as u16);
                }
                delete_lines(&mut self.frame, gone);
                self.frame.push_str(SCROLL_REGION_RESET);
                // The rows the deletion opened are the band's now: what
                // reached scrollback cannot be brought back down to close
                // them, so history that follows fills them first.
                #[allow(clippy::cast_possible_truncation)] // The block is on the screen.
                {
                    self.gap += gone as u16;
                    self.known_above = self.known_above.saturating_sub(gone as u16);
                }
                self.reached = false;
            }
        }
        // The ring says what the screen now shows.
        let rest = self.history_tail.split_off(end);
        self.history_tail.truncate(first);
        self.history_tail.extend(lines.iter().cloned());
        self.history_tail.extend(rest);
        while self.history_tail.len() > RING_LINES {
            self.history_tail.pop_front();
        }
        if touches_the_ring_end {
            self.last_ring_origin = None;
            self.newest_rows = usize::MAX;
        }
        for row in self.rendered.iter_mut().take(usize::from(self.top)) {
            *row = Self::unknown_row();
        }
        self.known_above = self.known_above.min(self.top - self.gap);
        true
    }

    /// Where the block of `old` ring entries from the one carrying `header`
    /// stands, when the screen can be written there ([`Self::replace_history`]).
    fn locate(&self, header: &Hyperlink, old: usize) -> Option<Block> {
        if self.popup.is_some() || self.height == 0 || old == 0 {
            return None;
        }
        let first = self
            .history_tail
            .iter()
            .rposition(|line| line.spans.iter().any(|span| span.link.as_ref() == Some(header)))?;
        let end = first + old;
        if end > self.history_tail.len() {
            return None;
        }
        let was: usize = (first..end).map(|at| self.entry_rows(at)).sum();
        let after: usize = (end..self.history_tail.len()).map(|at| self.entry_rows(at)).sum();
        if was + after > usize::from(self.known_above) {
            return None;
        }
        // The block's first row, and how many rows it may take with that row
        // kept on the screen: what the band and a head in two parts hold
        // blank, and the rows above it, which a block that grows past the
        // band scrolls away.
        let start = usize::from(self.top - self.gap) - was - after;
        let free = usize::from(self.gap) + self.lift.map_or(0, |lift| usize::from(lift.apart));
        Some(Block { first, end, was, after, start, room: was + start + free })
    }

    /// The most rows the block under `header` — `old` entries of history —
    /// can take where it stands, or `None` when it cannot be written there:
    /// a block partly in scrollback, or a popup over it.
    pub(super) fn block_room(&self, header: &Hyperlink, old: usize) -> Option<usize> {
        self.locate(header, old).map(|block| block.room)
    }

    /// `rows` written from screen row `from`, each where it stands.
    fn write_rows(&mut self, from: usize, rows: &[Line]) {
        for (at, row) in rows.iter().enumerate() {
            #[allow(clippy::cast_possible_truncation)] // Screen rows are u16.
            self.move_to(0, (from + at) as u16);
            let shown = self.render_row(row);
            self.frame.push_str(&shown);
        }
    }

    /// 히스토리 한 행 — 중간 `String` 할당 없이 프레임 버퍼에 직접 쓴다.
    fn history_line(&mut self, line: &Line, writer: &mut super::ansi::StyleWriter) {
        let color = self.color;
        Self::render_row_into(color, line, writer, &mut self.frame);
    }

    fn render_row_into(
        color: bool,
        line: &Line,
        writer: &mut super::ansi::StyleWriter,
        out: &mut String,
    ) {
        if color && is_plain(line) {
            out.push_str("\u{1b}[K");
            write_plain(line, out);
        } else if color {
            super::ansi::write_line_lead_into(line, writer, out);
            out.push_str("\u{1b}[K");
            super::ansi::write_spans_with(line, writer, out);
            out.push_str("\u{1b}[39m\u{1b}[49m\u{1b}[0m");
        } else {
            out.push_str("\u{1b}[K");
            write_plain(line, out);
        }
    }

    /// One wrapped history row's visual bytes — what the row's commit printed
    /// between its lead and trail, and what a reprint of it prints again.
    fn render_row(&self, line: &Line) -> String {
        let mut shown = String::new();
        let mut writer = super::ansi::StyleWriter::new();
        Self::render_row_into(self.color, line, &mut writer, &mut shown);
        shown
    }

    /// The last `rows` rows above the head as the ring prints them at the
    /// current width — oldest first, fewer when the ring does not reach.
    fn tail_rows(&self, rows: usize) -> Vec<String> {
        let mut newest_first: Vec<String> = Vec::new();
        for line in self.history_tail.iter().rev() {
            if newest_first.len() >= rows {
                break;
            }
            if let Some(end) = &line.turn_end {
                newest_first.push(self.render_row(&end.render(usize::from(self.cols))));
                continue;
            }
            for row in self.wrap_for_screen(std::slice::from_ref(line)).iter().rev() {
                newest_first.push(self.render_row(row));
            }
        }
        newest_first.truncate(rows);
        newest_first.reverse();
        newest_first
    }

    fn wrap_for_screen(&self, lines: &[Line]) -> Vec<Line> {
        let screen = self.cols as usize;
        lines
            .iter()
            .flat_map(|line| {
                // Prose keeps the reading width it was wrapped to, however
                // wide the screen became.
                let width = line.measure.map_or(screen, |measure| screen.min(usize::from(measure)));
                // A row laid out to fill a wider screen gives up its filler,
                // not a row (12-03: a rule and a turn's end folded in two).
                let fitted;
                let line = if line.fill && line.width() > width {
                    fitted = fit_to(line, width);
                    &fitted
                } else {
                    line
                };
                if line.width() <= width {
                    vec![line.clone()]
                } else {
                    // A line's continuation rows start with its own hanging
                    // indent — the same wrap the cell gave it.
                    let hanging = line
                        .continuation
                        .clone()
                        .unwrap_or_else(|| super::ansi::Span::raw(""));
                    wrap_line(line, width, &hanging)
                }
            })
            .collect()
    }

    // ------------------------------------------------------------------
    // 뷰포트
    // ------------------------------------------------------------------

    fn viewport_payload(color: bool, line: &Line, writer: &mut StyleWriter, payload: &mut String) {
        payload.push_str("\u{1b}[0m\u{1b}[K");
        if color {
            super::ansi::write_spans_with(line, writer, payload);
        } else {
            write_plain(line, payload);
        }
        payload.push_str(RESET);
    }

    /// 뷰포트를 그린다. `rows` 길이는 [`Painter::set_height`] 로 맞춰 둔 높이여야
    /// 한다 — 넘치면 잘리고 모자라면 빈 줄로 채운다.
    ///
    /// 바뀐 행만 쓴다. 행이 그대로 위나 아래로 밀렸으면(목록·페이저를 한 줄 넘길 때)
    /// 터미널이 그 행들을 영역 안에서 밀게 하고 새로 드러난 행만 쓴다. 바뀐 행은
    /// 직전에 쓴 행과 칸 단위로 견주어 다른 구간만 쓴다(`rowdiff`) — 칸으로 나눌 수
    /// 없거나 직전 모습을 모르는 행, 그리고 그 편이 더 짧은 행만 통째로 쓴다.
    pub fn paint(&mut self, rows: &[Line]) {
        let theme_revision = super::theme::revision();
        if theme_revision != self.theme_revision {
            self.theme_revision = theme_revision;
            self.invalidate();
        }
        // 이 프레임에 아무도 쓰지 않았다면 커서는 지난 프레임이 놓은 자리에 있다.
        self.at = if self.frame.is_empty() { self.last_cursor } else { None };
        self.open();
        // 프레임이 내는 바이트는 모두 리셋으로 끝나므로 스타일은 기본으로 시작한다.
        self.sgr.reset();
        let height = usize::from(self.height);
        let blank = Line::empty();
        let lift = self.lift;
        let mut payloads = std::mem::take(&mut self.payloads);
        payloads.resize_with(height, String::new);
        let mut writer = StyleWriter::new();
        for (index, payload) in payloads.iter_mut().enumerate() {
            payload.clear();
            let Some(line) = lifted_row(rows, lift, index) else {
                payload.push_str(BLANK_PAYLOAD);
                continue;
            };
            Self::viewport_payload(self.color, line, &mut writer, payload);
        }
        // 이 호출에서 `ESC[0m` 이 나갔는가 — 처음 칸을 쓰는 바이트 앞에 한 번 둔다.
        // 밖에서 누가 스타일을 켜 둔 채 두었더라도 고쳐 주는 보험이다.
        let mut reset_sent = false;
        if let Some(shift) = self.find_shift(&payloads) {
            self.scroll_rows(shift, &mut reset_sent);
        }
        for (index, payload) in payloads.iter().enumerate() {
            // 캐시는 화면 절대 행으로 본다 — 뷰포트 안에서 인덱스가 밀렸을
            // 뿐인 행은 화면의 같은 자리에 이미 옳게 그려져 있다.
            let row = usize::from(self.top) + index;
            let skipped = self.rendered.get(row).is_some_and(|old| old.payload == *payload);
            probe_paint(index, skipped, payload);
            if skipped {
                continue;
            }
            let line = lifted_row(rows, lift, index).unwrap_or(&blank);
            #[allow(clippy::cast_possible_truncation)] // height 는 u16 이다.
            let screen_row = self.top + index as u16;
            self.write_row(row, screen_row, line, payload, &mut reset_sent);
        }
        self.payloads = payloads;
        self.painted_len = Some(self.frame.len());
    }

    /// 화면 행 `row`(캐시 색인) 에서 바뀐 것을 쓴다. 옛 모습을 칸으로 알고 새 행도 칸으로
    /// 나뉘면 다른 구간만 쓰고, 그 편이 통째로 쓰는 것보다 짧을 때만 그렇게 한다.
    fn write_row(
        &mut self,
        row: usize,
        screen_row: u16,
        line: &Line,
        payload: &str,
        reset_sent: &mut bool,
    ) {
        let cols = usize::from(self.cols);
        let Self { frame, moved, sgr, at, rendered, cells_scratch, runs_scratch, trial, color, .. } = self;
        let mut cells = std::mem::take(cells_scratch);
        let modeled = cells.fill(line, cols, *color);
        let old = rendered
            .get(row)
            .and_then(|slot| slot.cells.as_ref())
            .filter(|old| modeled && old.can_diff(&cells));
        let partial = old.is_some_and(|old| {
            trial.clear();
            let mut pen = sgr.clone();
            let mut place = *at;
            if !*reset_sent {
                trial.push_str(RESET);
                pen.reset();
            }
            let moves = rowdiff::write_diff(trial, &mut pen, &mut place, screen_row, old, &cells, runs_scratch);
            if trial.len() >= payload.len() + cup_len(0, screen_row) {
                return false;
            }
            // Different SGR bytes can describe identical visible cells.
            // In that case update the cache without sending even a reset.
            if !runs_scratch.is_empty() {
                frame.push_str(trial);
                *moved |= moves;
                *sgr = pen;
                *at = place;
                *reset_sent = true;
            }
            true
        });
        if !partial {
            *moved = true;
            cup(frame, 0, screen_row);
            frame.push_str(payload);
            // 페이로드는 리셋으로 시작해 리셋으로 끝난다.
            sgr.reset();
            *at = None;
            *reset_sent = true;
        }
        if let Some(slot) = rendered.get_mut(row) {
            slot.payload.clear();
            slot.payload.push_str(payload);
            if modeled {
                match slot.cells.as_mut() {
                    Some(existing) => std::mem::swap(existing, &mut cells),
                    None => slot.cells = Some(std::mem::take(&mut cells)),
                }
            } else {
                slot.cells = None;
            }
        }
        *cells_scratch = cells;
    }

    /// 새 프레임의 행들이 옛 행들을 위나 아래로 몇 행 민 것이면, 그 행들을 터미널이
    /// 밀게 하는 편이 다시 쓰는 것보다 얼마나 짧은지 셈해 가장 남는 밀기를 고른다.
    /// 찾는 것은 페이로드가 글자 하나까지 같은 행의 이어짐이다.
    fn find_shift(&self, payloads: &[String]) -> Option<Shift> {
        let height = payloads.len();
        let top = usize::from(self.top);
        let old = |index: usize| self.rendered.get(top + index).map(|slot| slot.payload.as_str());
        let stale = |index: usize| old(index) != Some(payloads[index].as_str());
        if (0..height).filter(|index| stale(*index)).count() < MIN_SHIFT_ROWS {
            return None;
        }
        let mut best: Option<(usize, Shift)> = None;
        for by in 1..=MAX_SHIFT.min(height.saturating_sub(1)) {
            for up in [true, false] {
                // 새 행 `index` 가 옛 행 `source(index)` 와 같다.
                let source = |index: usize| {
                    if up { index.checked_add(by).filter(|found| *found < height) } else { index.checked_sub(by) }
                };
                let follows = |index: usize| {
                    source(index).is_some_and(|found| {
                        old(found).is_some_and(|text| text != "\u{0}" && text == payloads[index])
                    })
                };
                let mut index = 0;
                while index < height {
                    if !follows(index) {
                        index += 1;
                        continue;
                    }
                    let first = index;
                    while index < height && follows(index) {
                        index += 1;
                    }
                    let last = index - 1;
                    // 영역과 드러나는 행들, 그리고 남는 바이트.
                    let (lo, hi, exposed) = if up {
                        (first, last + by, last + 1..=last + by)
                    } else {
                        (first - by, last, first - by..=first - 1)
                    };
                    let mut gain: isize = (first..=last)
                        .filter(|kept| stale(*kept))
                        .map(|kept| isize::try_from(payloads[kept].len()).unwrap_or(0))
                        .sum();
                    for shown in exposed {
                        let after = if payloads[shown] == BLANK_PAYLOAD { 0 } else { payloads[shown].len() };
                        let before = if stale(shown) { payloads[shown].len() } else { 0 };
                        gain -= isize::try_from(after).unwrap_or(0) - isize::try_from(before).unwrap_or(0);
                    }
                    gain -= isize::try_from(SHIFT_MIN_GAIN / 2 + by).unwrap_or(0);
                    if let Ok(gain) = usize::try_from(gain) {
                        if gain >= SHIFT_MIN_GAIN && best.is_none_or(|(most, _)| gain > most) {
                            best = Some((gain, Shift { lo, hi, by, up }));
                        }
                    }
                }
            }
        }
        best.map(|(_, shift)| shift)
    }

    /// 뷰포트 행 `shift.lo..=shift.hi` 를 터미널이 밀게 한다 — 영역을 그 행들로 묶고,
    /// 위로 올릴 때는 위 끝 행에서 줄 삭제(`ESC[nM`)를, 아래로 내릴 때는 위 끝 행에서
    /// 역인덱스를 낸다. 둘 다 어느 터미널에서도 밀려난 행을 스크롤백에 남기지 않는다 —
    /// 영역 끝의 줄바꿈은 tmux 가 남긴다(아래). 캐시도 같이 밀고, 드러난 행은 빈 줄로
    /// 안다.
    fn scroll_rows(&mut self, shift: Shift, reset_sent: &mut bool) {
        // 드러나는 행은 지금 켜 둔 배경으로 칠해진다 — 기본 스타일에서 민다.
        if !*reset_sent {
            self.frame.push_str(RESET);
            *reset_sent = true;
        }
        #[allow(clippy::cast_possible_truncation)] // 뷰포트 행 수는 u16 이다.
        let (lo, hi) = (self.top + shift.lo as u16, self.top + shift.hi as u16);
        self.scroll_region(lo + 1, hi + 1);
        if shift.up {
            // Lines are deleted on the region's first row and the rows under
            // them move up. A line feed on the region's last row shows the
            // same screen, but tmux keeps the rows a line feed pushes out of
            // any region — not only one that starts on the first row — so a
            // head's rows stood above the session's first row for whoever
            // scrolled back (zo 1.1.142 in tmux, 2026-11-11). A deleted line
            // is kept by no terminal.
            self.move_to(0, lo);
            delete_lines(&mut self.frame, shift.by);
        } else {
            self.move_to(0, lo);
            for _ in 0..shift.by {
                self.frame.push_str(REVERSE_INDEX);
            }
        }
        self.frame.push_str(SCROLL_REGION_RESET);
        let cols = usize::from(self.cols);
        let first = usize::from(self.top) + shift.lo;
        if let Some(slots) = self.rendered.get_mut(first..=usize::from(self.top) + shift.hi) {
            let count = slots.len();
            if shift.up {
                slots.rotate_left(shift.by);
                for slot in &mut slots[count - shift.by..] {
                    *slot = Row::blank(cols);
                }
            } else {
                slots.rotate_right(shift.by);
                for slot in &mut slots[..shift.by] {
                    *slot = Row::blank(cols);
                }
            }
        }
        // 영역 지정은 커서를 처음 자리로 돌려 놓는다.
        self.at = None;
    }

    /// 뷰포트 안 `(col, row)` 상대 좌표를 화면 절대 좌표로. `row` 는 [`Self::paint`] 에
    /// 넘긴 줄들의 색인이다 — 둘로 나뉜 머리에서는 바닥 쪽 줄이 그 사이의 빈 행만큼 아래에
    /// 있다.
    pub const fn absolute(&self, col: u16, row: u16) -> (u16, u16) {
        let apart = match self.lift {
            Some(lift) if row >= lift.upper => lift.apart,
            _ => 0,
        };
        (col, self.top + row + apart)
    }

    /// `/clear` — visible screen and scrollback are one terminal operation.
    ///
    /// The sequence and order match Codex's inline terminal backend. Queued
    /// paint bytes and every cached row are discarded first, so no pre-clear
    /// transcript can be flushed or restored after the purge.
    pub fn clear_terminal(&mut self) {
        self.frame.clear();
        self.open();
        self.moved = true;
        self.frame
            .push_str("\u{1b}[r\u{1b}[0m\u{1b}[H\u{1b}[2J\u{1b}[3J\u{1b}[H");
        // The head stays on the floor; the whole screen above it is the band
        // — a lifted head's blank rows with it, until the next frame sizes it.
        if let Some(lift) = self.lift.take() {
            self.height = self.height.saturating_sub(lift.apart);
        }
        self.top = self.rows.saturating_sub(self.height.max(1)).max(1);
        self.gap = self.top - 1;
        self.reached = false;
        self.slack = 0;
        self.rendered.fill(Self::unknown_row());
        self.last_cursor = None;
        self.sgr.reset();
        self.caret = Caret::Unknown;
        self.at = None;
        self.painted_len = None;
        self.popup = None;
        self.history_tail.clear();
        self.last_ring_origin = None;
        self.known_above = 0;
    }

    /// 종료 정리 — 스크롤 영역을 풀고 띠와 뷰포트를 지운 뒤 커서를
    /// 트랜스크립트 바로 아래에 둔다: 셸의 프롬프트가 마지막 행 다음에 온다.
    pub fn leave(&mut self) {
        let mut payload = String::new();
        payload.push_str(SCROLL_REGION_RESET);
        let from = self.popup.map_or(self.top - self.gap, |popup| {
            self.top.min(popup.base_top.saturating_sub(self.gap))
        });
        cup(&mut payload, 0, from);
        payload.push_str("\u{1b}[J");
        payload.push_str(RESET);
        payload.push_str("\u{1b}[?25h");
        self.write(&payload);
    }
}

/// The line the head's row `index` shows: the rows handed to
/// [`Painter::paint`] in order, with the blank rows of a lifted head between
/// its two parts. `None` is a blank row.
fn lifted_row(rows: &[Line], lift: Option<Lift>, index: usize) -> Option<&Line> {
    let Some(lift) = lift else {
        return rows.get(index);
    };
    let (upper, apart) = (usize::from(lift.upper), usize::from(lift.apart));
    if index < upper {
        rows.get(index)
    } else {
        index.checked_sub(apart).filter(|&below| below >= upper).and_then(|below| rows.get(below))
    }
}

/// Per-row paint decisions, appended to the file `ZO_PROBE_PAINT` names.
///
/// Off unless that variable is set, and the lookup happens ONCE — this sits
/// inside the per-row loop of every frame, so an `env::var` here would be a
/// real cost paid by every session to serve a measurement nobody asked for.
///
/// What it answers: whether a repaint is the cache failing or the row genuinely
/// changing. Measured 2026-08-29 on a scripted turn: 147 draws against 1,335
/// skips — the cache is fine, and the draws cluster on indices whose CONTENT
/// changes identity between frames (the composer sits at index 3 for a while,
/// then the shimmer does). Rows are shifting position, not churning.
fn probe_paint(index: usize, skipped: bool, payload: &str) {
    use std::io::Write as _;
    use std::sync::OnceLock;
    static PATH: OnceLock<Option<std::path::PathBuf>> = OnceLock::new();
    let Some(path) = PATH
        .get_or_init(|| {
            std::env::var_os("ZO_PROBE_PAINT")
                .filter(|value| !value.is_empty())
                .map(std::path::PathBuf::from)
        })
        .as_ref()
    else {
        return;
    };
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let head: String = payload.chars().take(400).collect();
        let _ = writeln!(
            file,
            "{} idx={index} {:?}",
            if skipped { "skip" } else { "draw" },
            head.replace('\u{1b}', "^")
        );
    }
}

/// `ESC[{row+1};{col+1}H` — 0 기준 좌표를 1 기준 CUP 로.
pub(super) fn cup(out: &mut String, col: u16, row: u16) {
    out.push_str("\u{1b}[");
    super::ansi::push_usize(out, usize::from(row) + 1);
    out.push(';');
    super::ansi::push_usize(out, usize::from(col) + 1);
    out.push('H');
}

/// A row laid out to fill a wider screen ([`Line::fill`]), fitted to `width`
/// on one row. Its filler — its widest span of one character repeated, a
/// space or a rule's `─`, two columns or more — gives up the columns the row
/// is over by, down to one; if that is not enough, the longer side of the
/// filler gives up the rest (a long target before a result, the actions
/// after a turn's verdict), or its end when the row keeps its lead
/// ([`Line::keeps_lead`]), and what is still over is cut at the edge. A
/// row with no filler is cut at the edge, as its producer cuts it.
fn fit_to(line: &Line, width: usize) -> Line {
    let filler = line
        .spans
        .iter()
        .enumerate()
        .filter_map(|(index, span)| {
            // A disclosure's unlinked indent is part of its lead, not filler.
            if line.keeps_lead && index == 0 { return None; }
            let glyph = span.text.chars().next()?;
            let repeated = matches!(glyph, ' ' | '─') && span.text.chars().all(|ch| ch == glyph);
            (repeated && span.width() >= 2).then_some((index, glyph, span.width()))
        })
        .max_by_key(|&(_, _, columns)| columns);
    let Some((index, glyph, columns)) = filler else {
        return line.clone().truncated(width);
    };
    let mut fitted = line.clone();
    let keep = columns.saturating_sub(line.width().saturating_sub(width)).max(1);
    fitted.spans[index].text = glyph.to_string().repeat(keep);
    let over = fitted.width().saturating_sub(width);
    if over > 0 {
        let after = Line::new(fitted.spans.split_off(index + 1));
        let filler = fitted.spans.split_off(index);
        let before = Line::new(std::mem::take(&mut fitted.spans));
        let (before, after) = if before.width() >= after.width() && !line.keeps_lead {
            let keep = before.width().saturating_sub(over);
            (before.truncated(keep), after)
        } else {
            let keep = after.width().saturating_sub(over);
            (before, after.truncated(keep))
        };
        fitted.spans = before.spans.into_iter().chain(filler).chain(after.spans).collect();
    }
    fitted.truncated(width)
}

/// Whether `bytes` take the terminal's cursor anywhere other than along the
/// text they write: a cursor position, a scroll region, a line feed, a
/// carriage return, a reverse index — the ways a frame reaches other rows.
/// The tests' reading of a frame, held against what the painter knew as it
/// wrote it ([`Painter::take_frame`]).
#[cfg(test)]
fn moves_cursor(bytes: &str) -> bool {
    bytes.contains(['\n', '\r'])
        || bytes.contains(REVERSE_INDEX)
        || bytes.split("\u{1b}[").skip(1).any(|sequence| {
            sequence
                .trim_start_matches(|ch: char| ch.is_ascii_digit() || ch == ';')
                .starts_with(['H', 'r', 'A', 'B', 'C', 'D', 'G', 'd'])
        })
}

/// [`cup`] 이 내는 바이트 수.
fn cup_len(col: u16, row: u16) -> usize {
    let digits = |value: u16| value.checked_ilog10().map_or(1, |log| log as usize + 1);
    // ESC [ <row> ; <col> H
    4 + digits(row + 1) + digits(col + 1)
}

/// `ESC[{top};{bottom}r` — codex `SetScrollRegion(Range)` 과 같은 표기다
/// (Range 의 start/end 를 그대로 쓴다).
fn set_scroll_region(out: &mut String, top: u16, bottom: u16) {
    out.push_str("\u{1b}[");
    super::ansi::push_usize(out, usize::from(top));
    out.push(';');
    super::ansi::push_usize(out, usize::from(bottom));
    out.push('r');
}

/// `ESC[{count}M` — delete `count` lines at the cursor's row: the rows under
/// them, to the scroll region's last, move up.
fn delete_lines(out: &mut String, count: usize) {
    out.push_str("\u{1b}[");
    super::ansi::push_usize(out, count);
    out.push('M');
}

/// Whether `frame` deletes lines ([`delete_lines`]) — how rows are moved up.
#[cfg(test)]
fn deletes_lines(frame: &str) -> bool {
    frame
        .split("\u{1b}[")
        .skip(1)
        .any(|rest| rest.trim_start_matches(|ch: char| ch.is_ascii_digit()).starts_with('M'))
}

#[cfg(test)]
#[path = "painter_cell_tests.rs"]
mod cell_tests;

#[cfg(test)]
mod tests {
    use super::{Painter, BLANK_PAYLOAD, SYNC_BEGIN};
    use crate::tui::ansi::{Line, Span, Style};

    fn painter(rows: u16, cursor_row: u16) -> Painter<Vec<u8>> {
        Painter::new(Vec::new(), 40, rows, cursor_row, true)
    }

    /// 유휴 프레임 하나가 얼마나 드는가.
    ///
    /// ```sh
    /// cargo test -p zo-ide --lib idle_frame_cost -- --ignored --nocapture
    /// ```
    ///
    /// 32ms 틱은 아무것도 안 바뀌어도 돈다. 그 프레임은 **한 바이트도** 안
    /// 내보내는데(캐시가 전부 스킵), 그 답을 얻기까지 뷰포트 행마다 페이로드를
    /// 새로 만들어 비교하고 버린다. 초당 31프레임 × 뷰포트 높이만큼이다.
    #[ignore = "measurement, not a contract"]
    #[test]
    fn idle_frame_cost() {
        use super::super::ansi::{Line, Span};
        const FRAMES: usize = 20_000;
        let mut painter = painter(40, 20);
        painter.set_height(16);
        let rows: Vec<Line> = (0..16)
            .map(|i| {
                Line::new(vec![
                    Span::raw("  "),
                    Span::dim(format!("row {i} of a settled viewport")),
                ])
            })
            .collect();
        // 첫 프레임이 캐시를 채운다 — 재는 것은 그 뒤의 유휴다.
        painter.paint(&rows);
        let _ = drain(&mut painter);

        let started = std::time::Instant::now();
        for _ in 0..FRAMES {
            painter.paint(&rows);
        }
        let elapsed = started.elapsed();
        let per_frame = elapsed.as_nanos() / FRAMES as u128;
        eprintln!(
            "[idle] {FRAMES} frames · {elapsed:?} · {per_frame} ns/frame · \
             {} ns/row",
            per_frame / 16
        );
    }

    fn drain(painter: &mut Painter<Vec<u8>>) -> String {
        painter.end(None);
        // `end` 가 이미 흘려보냈다 — 버퍼를 통째로 꺼내 본다.
        String::from_utf8(std::mem::take(&mut painter.out)).expect("utf-8")
    }

    /// A colourless painter (`NO_COLOR`) writes a row's words and nothing of
    /// its style: the work's coloured rows (안 2 「길잡이」 — a bold verb, a
    /// file's name and a command in their colours, a fold's counts) cost the
    /// same bytes as the same words with no style at all.
    #[test]
    fn a_colourless_painter_writes_the_works_words_alone() {
        use crate::tui::tools::{Explored, Outcome, ToolCall, ToolGroup, ToolKind};
        use crate::tui::turns::{completed_row, Step, StepKind};
        let done = |output: &str| Outcome {
            ok: true,
            declined: false,
            not_run: false,
            output: output.to_string(),
            stderr: String::new(),
            change: None,
            exit_code: None,
        };
        let mut group = ToolGroup::new(ToolCall::new(
            "r".to_string(),
            ToolKind::Explore(vec![Explored::Read { name: "src/app.py".to_string() }]),
        ));
        assert!(group.complete("r", done("a\nb\n")));
        group.push(ToolCall::new(
            "c".to_string(),
            ToolKind::Command { command: "sleep 3; python3 test_dates.py".to_string(), background: false },
        ));
        let mut rows = group.turns_live_rows(80, std::time::Duration::ZERO, false);
        let step = |kind, verb: &str, target: &str, change| Step {
            kind,
            verb: verb.to_string(),
            target: crate::tui::ansi::Span::raw(target),
            change,
            exit_code: None,
            ok: true,
            retried: false,
            declined: false,
            outcome: None,
            failure: None,
            error: None,
            result: None,
            took: None,
        };
        for step in [step(StepKind::Edit, "Edit", "dates.py", Some((3, 2))), step(StepKind::Run, "Run", "cargo test", None)] {
            rows.push(completed_row(&step, crate::tui::style::glyphs().result_rest, 80));
        }
        assert!(rows.iter().any(|row| row.spans.iter().any(|span| span.style != Style::new())), "the rows wear styles");
        let words: Vec<Line> = rows.iter().map(|row| Line::from_text(row.plain())).collect();
        let colourless = |rows: &[Line]| {
            let mut painter = Painter::new(Vec::new(), 80, 20, 2, false);
            painter.set_height(u16::try_from(rows.len()).expect("a few rows"));
            painter.paint(rows);
            drain(&mut painter)
        };
        let written = colourless(&rows);
        assert_eq!(written, colourless(&words));
        assert!(!written.contains("\u{1b}]8;"), "no link either");
    }

    #[test]
    fn clear_terminal_purges_scrollback_and_forgets_the_old_screen() {
        let mut painter = painter(40, 12);
        painter.set_height(7);
        painter.paint(&[Line::from_text("old viewport")]);
        let _ = painter.take_frame();
        painter.insert_history(&[Line::from_text("old history")]);
        let _ = painter.take_frame();
        assert!(!painter.history_tail.is_empty());
        assert!(painter.known_above > 0);

        painter.clear_terminal();

        assert_eq!(
            painter.frame,
            format!("{SYNC_BEGIN}\u{1b}[r\u{1b}[0m\u{1b}[H\u{1b}[2J\u{1b}[3J\u{1b}[H")
        );
        assert_eq!((painter.top, painter.gap), (33, 32), "the head is on the floor, the screen above it is the band");
        assert!(painter.popup.is_none());
        assert!(painter.history_tail.is_empty());
        assert_eq!(painter.known_above, 0);
        assert!(painter.rendered.iter().all(|row| row.payload == "\u{0}" && row.cells.is_none()));
    }

    /// A height change that does not move the viewport's head keeps the rows
    /// that survive it.
    ///
    /// A head short of the floor — a popup scrolled the screen for rows the
    /// ring could not put back — grows down in place, and every surviving
    /// row is at the SAME absolute coordinate, already drawn correctly.
    /// Erasing the whole viewport and dropping the cache — which is what this
    /// did — repaints rows the terminal is already showing. Measured on a
    /// scripted turn: the height oscillated 5→7→9→12→9→16→9→7, and blanket
    /// invalidation charged 74 row draws for it out of 147 in the whole turn.
    #[test]
    fn growing_in_place_keeps_the_rows_that_survive() {
        let mut painter = Painter::new(Vec::new(), 120, 40, 22, true);
        painter.set_height(4);
        let _ = drain(&mut painter);
        painter.set_popup_height(39);
        let _ = drain(&mut painter);
        painter.set_height(4);
        let _ = drain(&mut painter);
        assert_eq!(painter.top, 15, "precondition: the popup left the head short of the floor");
        let four: Vec<Line> = (0..4).map(|i| Line::from_text(format!("row {i}"))).collect();
        painter.paint(&four);
        let _ = painter.take_frame();
        let top_before = painter.top;

        painter.set_height(6);
        assert_eq!(painter.top, top_before, "precondition: the head did not move");
        let _ = painter.take_frame();

        let six: Vec<Line> = (0..6).map(|i| Line::from_text(format!("row {i}"))).collect();
        painter.paint(&six);
        let frame = painter.take_frame();
        let drawn = frame.matches("\u{1b}[K").count();
        assert_eq!(
            drawn, 2,
            "only the two NEW rows may draw; the four that survived are already \
             on screen at the same coordinates: {frame:?}"
        );
    }

    /// Growing on the FLOOR keeps the cache too — the band gone, the region
    /// above the head scrolls for the rows, and the head's own rows do not
    /// move: composer and footer stay on their absolute rows.
    ///
    /// This is the common case, not an edge one: the viewport lives on the
    /// floor, so nearly every growth takes this path. Treating it as
    /// "everything moved" is what invalidated the cache on almost every height
    /// change.
    #[test]
    fn growing_at_the_bottom_keeps_the_rows_the_scroll_carried() {
        let mut painter = Painter::new(Vec::new(), 120, 12, 8, true);
        painter.set_height(3);
        painter.insert_history(&[Line::from_text("r1")]);
        assert_eq!((painter.top, painter.gap), (9, 0), "precondition: the band is gone");
        let three = lines(["composer 0", "composer 1", "footer"]);
        painter.paint(&three);
        let _ = painter.take_frame();
        let top_before = painter.top;

        painter.set_height(6);
        assert!(painter.top < top_before, "precondition: the head grew up the screen");
        let frame = painter.take_frame();
        assert!(
            frame.contains("\u{1b}[1;9r\u{1b}[9;1H\n\n\n\u{1b}[r"),
            "the region above the head scrolled by three: {frame:?}"
        );

        let six = lines(["cell 0", "cell 1", "cell 2", "composer 0", "composer 1", "footer"]);
        painter.paint(&six);
        let frame = painter.take_frame();
        assert_eq!(
            frame.matches("\u{1b}[K").count(),
            3,
            "only the three NEW rows may draw: {frame:?}"
        );
    }

    /// The head can ALWAYS reach the floor, at every allowed height.
    ///
    /// `set_height` keeps the cache only while the head moved up by exactly
    /// the rows the band gave and the region above it scrolled. `top` has a
    /// floor of 1, so in principle the screen could scroll further than the
    /// head can follow — and then nothing is where the cache says. This walks
    /// every height `max_height()` permits, from every starting cursor row,
    /// and shows that case never arises: the cap is what makes it
    /// unreachable.
    ///
    /// It is a property, not a formality. If `max_height` ever loosens, the
    /// defensive invalidation in `set_height` becomes live again — and this
    /// test is what says so instead of a garbled screen.
    #[test]
    fn every_allowed_height_lets_the_head_follow_the_scroll() {
        for rows in [8u16, 12, 24, 40] {
            for start_top in 1..rows {
                let mut painter = Painter::new(Vec::new(), 80, rows, start_top, false);
                let cap = painter.max_height();
                for height in 1..=cap {
                    let before = painter.top;
                    let previous = painter.height;
                    painter.set_height(height);
                    let scrolled = if before + height.max(previous) > rows {
                        before + height - rows
                    } else {
                        0
                    };
                    if height != previous {
                        assert_eq!(
                            before.saturating_sub(painter.top),
                            before.saturating_sub(before.saturating_sub(scrolled).max(1)),
                            "rows={rows} top={before} height={height}: the head and the \
                             scroll disagree, so the cache would be stale"
                        );
                        assert!(painter.top >= 1, "the head must stay on screen");
                        assert!(
                            painter.top + painter.height <= rows,
                            "the viewport must fit: top={} height={}",
                            painter.top,
                            painter.height
                        );
                    }
                    let _ = painter.take_frame();
                }
            }
        }
    }

    /// After a history insertion, an unchanged viewport must repaint nothing.
    ///
    /// This is the property the whole per-row cache exists for. An insertion
    /// moves the viewport down and rewrites the region ABOVE it; the rows
    /// inside the viewport did not change, so the next paint should be silent.
    #[test]
    fn probe_insert_then_repaint_is_silent() {
        let mut painter = Painter::new(Vec::new(), 120, 40, 12, true);
        painter.set_height(6);
        let rows: Vec<Line> = (0..6)
            .map(|i| Line::from_text(format!("row {i}")))
            .collect();
        painter.paint(&rows);
        let first = painter.take_frame();
        assert!(first.contains("\u{1b}[K"), "first paint draws");

        painter.insert_history(&[Line::from_text("committed")]);
        let _ = painter.take_frame();

        painter.paint(&rows);
        let second = painter.take_frame();
        let els = second.matches("\u{1b}[K").count();
        eprintln!("PROBE after-insert repaint ELs = {els}");
        assert_eq!(els, 0, "unchanged viewport repainted: {second:?}");
    }

    /// 캡처(`codex-tui-v0.149.1-turn.bin`, 2.83s 프레임)의 삽입 문법 —
    /// `ESC[1;14r ESC[12;1H \r\n …`: 위쪽만 스크롤 영역으로 묶고, 첫 줄이 갈
    /// 행 바로 위에서 시작해 줄마다 `\r\n` 으로 내려간다. codex 는 그 앞에
    /// 머리를 두 줄 밀지만(`ESC[13;40r ESC[13;1H ESC M ESC M ESC[r`), 여기
    /// 머리는 이미 바닥에 있어 밀 것이 없다 — 밀기 문법은
    /// [`a_head_short_of_the_floor_is_pushed_down_onto_it_by_history`] 가 핀한다.
    #[test]
    fn history_insertion_matches_the_captured_sequence() {
        let mut painter = painter(40, 12);
        painter.set_height(7);
        painter.rendered.clear();
        painter.frame.clear();
        painter.insert_history(&[Line::empty(), Line::from_text("warn")]);
        let frame = painter.frame.clone();
        assert!(
            frame.starts_with("\u{1b}[?2026h\u{1b}[1;33r\u{1b}[12;1H"),
            "frame was {frame:?}"
        );
        assert!(!frame.contains("\u{1b}M"), "a head on the floor is not pushed: {frame:?}");
        assert!(frame.contains("\r\n\u{1b}[K"));
        assert!(frame.contains("\r\n\u{1b}[Kwarn"));
        assert!(frame.ends_with("\u{1b}[r"));
    }

    #[test]
    fn a_viewport_at_the_screen_bottom_only_scrolls_the_region_above_it() {
        let mut painter = painter(24, 23);
        painter.set_height(5);
        // set_height 가 바닥에 붙였다 — top = 24 - 5 = 19.
        painter.frame.clear();
        painter.insert_history(&[Line::from_text("a")]);
        let frame = painter.frame.clone();
        assert!(!frame.contains("\u{1b}M"), "no reverse index expected: {frame:?}");
        assert!(
            frame.starts_with("\u{1b}[?2026h\u{1b}[1;19r\u{1b}[19;1H"),
            "frame was {frame:?}"
        );
    }

    #[test]
    fn committing_a_visible_preview_writes_nothing_and_survives_resize() {
        let mut painter = painter(24, 1);
        painter.set_height(3);
        painter.insert_history(&lines(["▸ Ran 2 commands"]));
        painter.set_lifted_height(2, 5);
        painter.paint(&lines(["", "Answer", "composer", "footer", "keys"]));
        painter.end(None);
        painter.out.clear();

        assert!(!painter.commit_visible(&lines(["", "Changed"])));
        assert!(painter.commit_visible(&lines(["", "Answer"])));
        painter.set_lifted_height(0, 3);
        painter.paint(&lines(COMPOSER));
        painter.end(None);
        assert!(painter.out.is_empty(), "an unchanged commit emitted a frame");

        painter.resize(32, 24);
        let rebuilt = painter.take_frame();
        assert_eq!(rebuilt.matches("Ran 2 commands").count(), 1);
        assert_eq!(rebuilt.matches("Answer").count(), 1);
        assert!(!rebuilt.contains("Changed"));
    }

    #[test]
    fn unchanged_viewport_rows_are_not_repainted() {
        let mut painter = painter(24, 10);
        painter.set_height(2);
        painter.paint(&[Line::from_text("a"), Line::from_text("b")]);
        let first = painter.frame.clone();
        assert!(first.contains('a') && first.contains('b'));
        painter.frame.clear();
        painter.paint(&[Line::from_text("a"), Line::from_text("c")]);
        let second = painter.frame.clone();
        assert!(!second.contains('a'));
        assert!(second.contains('c'));
        let _ = drain(&mut painter);
    }

    /// Nothing changed, nothing written: a frame of the rows and the cursor
    /// the terminal already shows sends not one byte — not the sync pair, not
    /// the cursor. A spinner frame is a change; a tick that moved nothing is
    /// not.
    #[test]
    fn a_frame_that_changes_nothing_writes_nothing() {
        let written = |painter: &mut Painter<Vec<u8>>| std::mem::take(&mut painter.out);
        let mut painter = painter(24, 10);
        painter.set_height(2);
        let rows = [Line::from_text("a"), Line::from_text("b")];
        painter.paint(&rows);
        painter.end(Some((2, 1)));
        assert!(!written(&mut painter).is_empty());
        for _ in 0..3 {
            painter.paint(&rows);
            painter.end(Some((2, 1)));
            assert!(written(&mut painter).is_empty(), "an unchanged frame was written");
        }
    }

    #[test]
    fn a_frame_is_wrapped_in_the_synchronised_update_pair() {
        let mut painter = painter(24, 10);
        painter.set_height(1);
        painter.paint(&[Line::new(vec![Span::new("x", Style::new().bold())])]);
        painter.end(Some((2, 3)));
        let out = String::from_utf8(std::mem::take(&mut painter.out)).expect("utf-8");
        assert!(out.starts_with("\u{1b}[?2026h"));
        assert!(out.ends_with("\u{1b}[0m\u{1b}[0 q\u{1b}[?25h\u{1b}[4;3H\u{1b}[?2026l"));
    }

    #[test]
    fn height_never_eats_the_last_insertion_row() {
        let mut painter = painter(6, 0);
        painter.set_height(99);
        assert_eq!(painter.height, 5);
        assert!(painter.top >= 1);
    }

    /// A full-screen viewport (a picker) shrinking back goes to the FLOOR:
    /// the rows it vacated above are cleared, the head lands at the bottom,
    /// and the history that follows has the whole screen above it again.
    #[test]
    fn a_full_screen_viewport_shrinks_back_to_the_floor() {
        let mut painter = painter(30, 5);
        painter.set_height(99);
        assert_eq!((painter.top, painter.height), (1, 29), "the picker took the screen");
        let _ = drain(&mut painter);
        painter.frame.clear();
        painter.set_height(5);
        assert_eq!(painter.top, 25, "the head is back on the floor");
        assert_eq!(painter.height, 5);
        let frame = painter.frame.clone();
        assert_eq!(
            frame.matches("\u{1b}[K").count(),
            24,
            "every vacated row above is cleared once: {frame:?}"
        );
        assert!(!frame.contains("\u{1b}[J"), "nothing below the head to clear: {frame:?}");
        painter.frame.clear();
        assert_eq!((painter.gap, painter.top - painter.gap), (24, 1), "the vacated rows are the band, from row one");
        painter.insert_history(&[Line::from_text("a")]);
        assert!(
            painter.frame.starts_with("\u{1b}[?2026h\u{1b}[1;25r\u{1b}[1;1H\r\n"),
            "history fills the band's first row, scrolling nothing: {:?}",
            painter.frame
        );
        assert_eq!(painter.gap, 23, "one row of the band is filled");
        let _ = drain(&mut painter);
    }

    /// A popup over rows the ring knows scrolls nothing away: it draws over
    /// them, and closing it prints those rows back from the ring with the
    /// head where it was and nothing of the popup left under it.
    #[test]
    fn a_popup_covers_the_history_it_knows_and_puts_it_back() {
        let mut painter = painter(30, 25);
        painter.set_height(5);
        let lines: Vec<Line> = (1..=10).map(|n| Line::from_text(format!("h{n}"))).collect();
        painter.insert_history(&lines);
        assert_eq!((painter.top, painter.known_above), (25, 10));
        let _ = drain(&mut painter);
        painter.frame.clear();
        painter.set_popup_height(15);
        assert_eq!((painter.top, painter.height), (15, 15), "the popup hugs the floor");
        assert!(!painter.frame.contains('\n'), "nothing was scrolled for its room: {:?}", painter.frame);
        painter.paint(&(0..15).map(|n| Line::from_text(format!("p{n}"))).collect::<Vec<_>>());
        let _ = drain(&mut painter);
        painter.frame.clear();
        painter.set_height(5);
        assert_eq!((painter.top, painter.height), (25, 5), "the head is back where it was");
        let frame = painter.frame.clone();
        for n in 1..=10 {
            assert!(frame.contains(&format!("h{n}")), "h{n} was not put back: {frame:?}");
        }
        assert!(!frame.contains("\u{1b}[J"), "nothing below the head to clear: {frame:?}");
        let _ = drain(&mut painter);
    }

    /// A popup taller than the band the ring can vouch for scrolls the
    /// screen for exactly the rows it cannot put back — a row the ring does
    /// not know may hold something the person can still see — and closing
    /// it leaves the head that many rows short of the floor, no more.
    #[test]
    fn a_popup_scrolls_only_for_the_rows_the_ring_cannot_put_back() {
        let mut painter = painter(30, 25);
        painter.set_height(5);
        let lines: Vec<Line> = (1..=4).map(|n| Line::from_text(format!("h{n}"))).collect();
        painter.insert_history(&lines);
        assert_eq!(painter.known_above, 4);
        let _ = drain(&mut painter);
        painter.frame.clear();
        painter.set_popup_height(15);
        assert_eq!((painter.top, painter.height), (15, 15));
        assert_eq!(painter.frame.matches('\n').count(), 6, "scrolled for the six unknown rows only: {:?}", painter.frame);
        assert!(painter.popup.is_some());
        let _ = drain(&mut painter);
        painter.frame.clear();
        painter.set_height(5);
        assert_eq!((painter.top, painter.height), (19, 5), "six rows short of the floor, the four known ones put back");
        for n in 1..=4 {
            assert!(painter.frame.contains(&format!("h{n}")), "h{n} was not put back: {:?}", painter.frame);
        }
    }

    #[test]
    fn duplicate_resize_with_a_popup_open_keeps_a_row_above_the_history_band() {
        let mut painter = painter(40, 1);
        painter.set_height(5);
        painter.set_popup_height(39);
        painter.resize(40, 41);
        painter.set_popup_height(40);
        // A size poll and SIGWINCH can report the same new size with the
        // popup still drawn. Submitting the selected file then closes it.
        painter.resize(40, 41);
        painter.set_popup_height(40);
        painter.set_height(5);
        let _ = drain(&mut painter);
        painter.insert_history(&[Line::from_text("selected file")]);
        let frame = drain(&mut painter);
        assert!(frame.contains("selected file"), "{frame:?}");
        assert!(painter.top > painter.gap, "history needs a row above the band");
        assert_eq!(painter.top + painter.height, 41);
    }

    /// The budget grows with what the ring can put back, never under the
    /// old ten-row surface and never past the screen.
    #[test]
    fn the_popup_budget_follows_the_ring() {
        let mut painter = painter(30, 25);
        painter.set_height(5);
        assert_eq!(painter.popup_budget(), 10, "nothing known: the old surface");
        let lines: Vec<Line> = (1..=12).map(|n| Line::from_text(format!("h{n}"))).collect();
        painter.insert_history(&lines);
        assert_eq!(painter.popup_budget(), 5 + 12 + 3);
        let more: Vec<Line> = (1..=30).map(|n| Line::from_text(format!("m{n}"))).collect();
        painter.insert_history(&more);
        assert_eq!(painter.popup_budget(), 29, "capped at the screen");
        let _ = drain(&mut painter);
    }

    /// The order the app relies on for a finished cell: shrink first, then
    /// insert its lines. The cell had scrolled the transcript up to the head
    /// when it grew, so the shrink keeps the head's top — the rows it gives
    /// up are cleared UNDER it, never a hole above — and the cell's own lines
    /// push the head back down onto the floor by exactly the rows they need.
    /// Nothing above the head scrolls, and no blank row is left anywhere.
    #[test]
    fn history_after_a_shrink_pushes_the_head_back_down_by_what_it_needs() {
        let mut painter = painter(30, 25);
        painter.set_height(20);
        assert_eq!(painter.top, 10, "the cell grew the head up the screen — and scrolled the transcript to it");
        let _ = drain(&mut painter);
        painter.set_height(5);
        let frame = painter.frame.clone();
        assert_eq!((painter.top, painter.gap), (10, 0), "the shrink keeps the head's top: the room is under it");
        assert!(frame.contains("\u{1b}[16;1H\u{1b}[J"), "the rows under the shorter head are cleared: {frame:?}");
        let _ = drain(&mut painter);
        let lines: Vec<Line> = (1..=15).map(|n| Line::from_text(format!("c{n}"))).collect();
        painter.insert_history(&lines);
        let frame = painter.frame.clone();
        assert_eq!(frame.matches("\u{1b}M").count(), 15, "the head comes down by the fifteen rows they need: {frame:?}");
        assert!(
            !frame.replace("\r\n", "").contains('\n'),
            "the region above the head did not scroll: {frame:?}"
        );
        assert_eq!((painter.top, painter.gap), (25, 0), "the cell's own lines stand between the transcript and the head on the floor");
        let _ = drain(&mut painter);
    }


    /// History inserted while the viewport still covers the screen — the
    /// picker closed and the transcript replays before the next frame —
    /// folds the viewport to the floor first, so every line lands and the
    /// next frame's growth carries them up instead of losing them.
    #[test]
    fn history_under_a_full_screen_viewport_folds_it_to_the_floor_first() {
        let mut painter = painter(30, 5);
        painter.set_height(99);
        let _ = drain(&mut painter);
        painter.frame.clear();
        painter.insert_history(&[Line::from_text("one"), Line::from_text("two"), Line::from_text("three")]);
        assert_eq!((painter.top, painter.height), (29, 1), "folded to one row on the floor");
        let frame = painter.frame.clone();
        assert!(
            frame.contains("\u{1b}[1;29r\u{1b}[1;1H\r\n"),
            "the lines fill the band's first three rows: {frame:?}"
        );
        for word in ["one", "two", "three"] {
            assert!(frame.contains(word), "{word} was lost: {frame:?}");
        }
        painter.frame.clear();
        painter.set_height(6);
        assert_eq!(painter.top, 24, "the composer grew back from the floor");
        let _ = drain(&mut painter);
    }

    /// A head on the floor of a screen that grows follows the floor down and
    /// takes the transcript above it along — the rows between the old head
    /// and the new one are the transcript, not a gap. (codex
    /// `update_inline_viewport_for_resize_reflow`: bottom-aligned viewports
    /// follow the floor; the rows above are rebuilt.)
    #[test]
    fn a_head_on_the_floor_follows_it_down_with_its_transcript() {
        let mut painter = painter(18, 1);
        painter.set_height(5);
        let lines: Vec<Line> = (1..=30).map(|n| Line::from_text(format!("h{n}"))).collect();
        painter.insert_history(&lines);
        assert_eq!((painter.top, painter.gap, painter.known_above), (13, 0, 13), "precondition: the transcript filled the band");
        let _ = drain(&mut painter);

        painter.resize(40, 46);
        assert_eq!(painter.top, 41, "the head followed the floor down");
        let frame = painter.take_frame();
        assert!(
            frame.contains("\u{1b}[1;1H\u{1b}[J\u{1b}[1;1H"),
            "the screen is cleared whole before the rebuild:\n{frame:?}"
        );
        // The ring held all thirty lines and the transcript had reached the
        // first screen row, so it stands from row 1 again — h1 on row 1, h30
        // on row 30 — with the band under it and the head on the floor.
        assert_eq!((painter.known_above, painter.gap), (30, 11));
        assert!(frame.contains("\u{1b}[1;1H\u{1b}[Kh1\u{1b}["), "{frame:?}");
        assert!(frame.contains("\u{1b}[30;1H\u{1b}[Kh30"), "{frame:?}");
        assert!(!frame.contains("\u{1b}M"), "nothing is scrolled — the rows are rebuilt");
    }

    /// A width change re-wraps the transcript at the new width — codex's
    /// resize reflow — instead of leaving rows wrapped for the old one.
    #[test]
    fn a_narrower_screen_rewraps_the_transcript_above_the_head() {
        let mut painter = Painter::new(Vec::new(), 40, 30, 1, true);
        painter.set_height(5);
        painter.insert_history(&[Line::from_text("a".repeat(60))]);
        let _ = drain(&mut painter);
        assert_eq!(painter.known_above, 2, "sixty columns wrapped to two rows at forty");

        painter.resize(20, 30);
        let frame = painter.take_frame();
        assert_eq!(painter.known_above, 3, "and to three rows at twenty");
        assert!(frame.contains(&"a".repeat(20)), "{frame:?}");
        assert!(!frame.contains(&"a".repeat(21)), "a row wider than the screen:\n{frame:?}");
    }

    /// A row laid out to fill a wider screen that its padding cannot bring
    /// down to the new width cuts its longer side — the target before a
    /// result, the actions after a verdict — and keeps the shorter whole; a
    /// row with no padding is cut at the edge. None takes a second row (12-03).
    #[test]
    fn a_fill_row_the_padding_cannot_fit_is_cut_not_folded() {
        use crate::tui::ansi::{Line, Span};
        let mut row = Line::new(vec![Span::raw("Run(a very long command line)"), Span::raw("   "), Span::raw("3 lines")]);
        row.fill = true;
        let fitted = super::fit_to(&row, 20);
        assert_eq!(fitted.plain(), "Run(a very … 3 lines");
        assert_eq!(fitted.width(), 20);
        // The actions after a verdict are the longer side: they give up the
        // columns, and the verdict stays whole.
        let mut end = Line::new(vec![Span::raw("✓ Done in 5s"), Span::raw("      "), Span::raw("ctrl+o to expand · /find")]);
        end.fill = true;
        assert_eq!(super::fit_to(&end, 30).plain(), "✓ Done in 5s ctrl+o to expand…");
        // Too narrow even for the shorter side: cut at the edge.
        assert_eq!(super::fit_to(&end, 8).plain(), "✓ Done …");
        let mut done = Line::new(vec![Span::raw("Done in 5s · verified by a long check")]);
        done.fill = true;
        assert_eq!(super::fit_to(&done, 20).plain(), "Done in 5s · verifi…");
        // A folded row keeps its two unlinked columns even after a resize.
        let mut folded = Line::new(vec![Span::dim("  "), Span::dim("▸ Ran 2 commands")]);
        folded.fill = true;
        folded.keeps_lead = true;
        assert_eq!(super::fit_to(&folded, 10).plain(), "  ▸ Ran 2…");
    }

    /// The head is on the floor from its first frame, so the DSR/size
    /// ordering Zed can deliver — a grid reported while the cursor row still
    /// describes the old one — cannot strand the footer above newly added
    /// rows: a grow rebuilds the screen with the head on the new floor.
    #[test]
    fn a_head_above_the_floor_follows_it_when_the_screen_grows() {
        let mut painter = painter(30, 5);
        painter.set_height(5);
        assert_eq!((painter.top, painter.gap), (25, 20), "opened on the floor, the band from the cursor row");
        let _ = drain(&mut painter);
        painter.resize(40, 46);
        assert_eq!((painter.top, painter.gap), (41, 36), "the live head must reach the new floor");
        let frame = painter.take_frame();
        assert!(
            frame.starts_with("\u{1b}[?2026h\u{1b}[1;1H\u{1b}[J"),
            "the screen is rebuilt independently of its grow behavior:\n{frame:?}"
        );
        assert!(!frame.contains("\u{1b}M"), "nothing scrolled:\n{frame:?}");
        let _ = drain(&mut painter);
    }

    /// A head that no longer fits a shrunken screen moves up onto its floor.
    #[test]
    fn a_head_that_no_longer_fits_moves_up_onto_the_floor() {
        let mut painter = painter(46, 40);
        painter.set_height(5);
        assert_eq!(painter.top, 41);
        let _ = drain(&mut painter);
        painter.resize(40, 30);
        assert_eq!(painter.top, 25);
        let _ = drain(&mut painter);
    }

    /// A small terminal for the tests that care where rows END UP rather
    /// than which bytes moved them: the painter's grammar — CUP, EL, ED,
    /// DECSTBM, line feed, reverse index — replayed onto a grid with a
    /// scrollback. A row that leaves a region whose top margin is the first
    /// screen row goes to scrollback; a row leaving any other region is
    /// dropped. That is xterm's rule and this window's grid's.
    struct Screen {
        cols: usize,
        rows: Vec<Vec<char>>,
        scrollback: Vec<String>,
        row: usize,
        col: usize,
        top_margin: usize,
        bottom_margin: usize,
        /// tmux's rule: a row a line feed pushes out of any scroll region is
        /// kept as history, not only a row leaving a region that starts on
        /// the first screen row.
        any_region_feeds_history: bool,
    }

    impl Screen {
        fn new(cols: u16, rows: u16) -> Self {
            let (cols, rows) = (usize::from(cols), usize::from(rows));
            Self {
                cols,
                rows: vec![vec![' '; cols]; rows],
                scrollback: Vec::new(),
                row: 0,
                col: 0,
                top_margin: 0,
                bottom_margin: rows - 1,
                any_region_feeds_history: false,
            }
        }

        /// A screen that keeps history as tmux does.
        fn like_tmux(cols: u16, rows: u16) -> Self {
            Self { any_region_feeds_history: true, ..Self::new(cols, rows) }
        }

        fn feed(&mut self, bytes: &str) {
            let mut chars = bytes.chars();
            while let Some(ch) = chars.next() {
                match ch {
                    '\u{1b}' => self.escape(&mut chars),
                    '\r' => self.col = 0,
                    '\n' => self.line_feed(),
                    ch if ch.is_control() => {}
                    ch => {
                        if self.col < self.cols {
                            self.rows[self.row][self.col] = ch;
                            self.col += 1;
                        }
                    }
                }
            }
        }

        fn escape(&mut self, chars: &mut std::str::Chars<'_>) {
            match chars.next() {
                Some('[') => {
                    let mut params = String::new();
                    let mut final_byte = None;
                    for ch in chars.by_ref() {
                        if ('\u{40}'..='\u{7e}').contains(&ch) {
                            final_byte = Some(ch);
                            break;
                        }
                        params.push(ch);
                    }
                    self.csi(&params, final_byte);
                }
                Some(']') => {
                    let mut previous = '\0';
                    for ch in chars.by_ref() {
                        if ch == '\u{7}' || (previous == '\u{1b}' && ch == '\\') {
                            break;
                        }
                        previous = ch;
                    }
                }
                Some('M') => self.reverse_index(),
                _ => {}
            }
        }

        fn csi(&mut self, params: &str, final_byte: Option<char>) {
            // Private modes and DECSCUSR move nothing.
            if params.starts_with('?') || params.contains(' ') {
                return;
            }
            let values: Vec<usize> = params
                .split(';')
                .map(|value| value.parse().unwrap_or(0))
                .collect();
            let arg = |index: usize, default: usize| {
                values.get(index).copied().filter(|value| *value > 0).unwrap_or(default)
            };
            let last = self.rows.len() - 1;
            match final_byte {
                Some('H') => {
                    self.row = (arg(0, 1) - 1).min(last);
                    self.col = (arg(1, 1) - 1).min(self.cols - 1);
                }
                Some('K') => match values.first().copied().unwrap_or(0) {
                    0 => self.rows[self.row][self.col..].fill(' '),
                    1 => self.rows[self.row][..=self.col.min(self.cols - 1)].fill(' '),
                    2 => self.rows[self.row].fill(' '),
                    _ => {}
                },
                Some('J') => match values.first().copied().unwrap_or(0) {
                    0 => {
                        self.rows[self.row][self.col..].fill(' ');
                        for row in &mut self.rows[self.row + 1..] {
                            row.fill(' ');
                        }
                    }
                    2 => {
                        for row in &mut self.rows {
                            row.fill(' ');
                        }
                    }
                    3 => self.scrollback.clear(),
                    _ => {}
                },
                Some('r') => {
                    if params.is_empty() {
                        self.top_margin = 0;
                        self.bottom_margin = last;
                    } else {
                        let top = (arg(0, 1) - 1).min(last);
                        let bottom = (arg(1, last + 1) - 1).min(last);
                        if top < bottom {
                            self.top_margin = top;
                            self.bottom_margin = bottom;
                        }
                    }
                    self.row = 0;
                    self.col = 0;
                }
                // Delete lines: the rows under the cursor's move up inside
                // the scroll region, and no terminal keeps the ones deleted.
                Some('M') => {
                    if (self.top_margin..=self.bottom_margin).contains(&self.row) {
                        for _ in 0..arg(0, 1).min(self.bottom_margin - self.row + 1) {
                            self.rows.remove(self.row);
                            self.rows.insert(self.bottom_margin, vec![' '; self.cols]);
                        }
                    }
                }
                _ => {}
            }
        }

        fn line_feed(&mut self) {
            if self.row == self.bottom_margin {
                let gone = self.rows.remove(self.top_margin);
                if self.top_margin == 0 || self.any_region_feeds_history {
                    self.scrollback.push(Self::text(&gone));
                }
                self.rows.insert(self.bottom_margin, vec![' '; self.cols]);
            } else if self.row < self.rows.len() - 1 {
                self.row += 1;
            }
        }

        fn reverse_index(&mut self) {
            if self.row == self.top_margin {
                self.rows.remove(self.bottom_margin);
                self.rows.insert(self.top_margin, vec![' '; self.cols]);
            } else if self.row > 0 {
                self.row -= 1;
            }
        }

        fn text(row: &[char]) -> String {
            row.iter().collect::<String>().trim_end().to_owned()
        }

        /// Every row a person can scroll to, oldest first: the scrollback,
        /// then the screen.
        fn transcript(&self) -> Vec<String> {
            self.scrollback
                .iter()
                .cloned()
                .chain(self.rows.iter().map(|row| Self::text(row)))
                .collect()
        }
    }

    fn lines(texts: impl IntoIterator<Item = impl Into<String>>) -> Vec<Line> {
        texts.into_iter().map(Line::from_text).collect()
    }

    /// The rows from `from` to the last row of the head, joined for a message.
    fn shown(transcript: &[String]) -> String {
        transcript.join("\n")
    }

    /// Whether a frame moved rows: a line feed outside a history line's
    /// `\r\n`, or a reverse index.
    fn scrolled(frame: &str) -> bool {
        frame.contains("\u{1b}M") || frame.replace("\r\n", "").contains('\n') || super::deletes_lines(frame)
    }

    /// A tool cell tall enough to fill the screen — an edit's diff in a split
    /// pane — hands its lines to history when it finishes, and the head shrinks
    /// back in the same frame (`app::Ui::paint`: size, flush history, size).
    /// The lines must land right under the transcript. The shrink puts the
    /// head on the floor and clears the rows it gave up; scrolling the whole
    /// region above the head for the lines carried that blank band up between
    /// the transcript and the cell — and into scrollback, where it stayed
    /// ("edited 나올때 그러네", 2026-09-03, a 47-line edit in a split pane).
    #[test]
    fn a_cell_that_filled_the_screen_leaves_no_gap_when_its_lines_become_history() {
        let mut painter = painter(24, 1);
        let mut screen = Screen::new(40, 24);
        let head = lines(["head 0", "head 1", "head 2"]);
        painter.set_height(3);
        painter.paint(&head);
        screen.feed(&drain(&mut painter));
        painter.insert_history(&lines(["» fix the bug", "Working on it."]));
        painter.set_height(3);
        painter.paint(&head);
        screen.feed(&drain(&mut painter));

        // The edit's cell streams in and grows the head to the ceiling.
        let cell: Vec<Line> = lines(
            std::iter::once("Edited src/lib.rs (+47 -40)".to_owned())
                .chain((1..=20).map(|n| format!("+ line {n}"))),
        );
        let ceiling = painter.max_height();
        painter.set_height(ceiling);
        let live: Vec<Line> = cell.iter().chain(&head).cloned().collect();
        painter.paint(&live);
        screen.feed(&drain(&mut painter));
        assert_eq!((painter.top, painter.height), (1, ceiling), "precondition: the cell took the screen");

        // It finishes: the head is sized first, the cell's lines follow.
        painter.set_height(3);
        painter.insert_history(&cell);
        painter.set_height(3);
        painter.paint(&head);
        screen.feed(&drain(&mut painter));

        let transcript = screen.transcript();
        let reply = transcript
            .iter()
            .position(|row| row == "Working on it.")
            .expect("the reply is still there");
        let edited = transcript
            .iter()
            .position(|row| row.starts_with("Edited"))
            .expect("the cell landed");
        assert_eq!(
            edited,
            reply + 1,
            "blank rows sit between the reply and the cell:\n{}",
            shown(&transcript)
        );
        let last = transcript
            .iter()
            .rposition(|row| row == "+ line 20")
            .expect("the cell's last line landed");
        assert_eq!(transcript[last + 1], "head 0", "the head is right under the cell:\n{}", shown(&transcript));
        assert!(
            transcript[reply..].iter().all(|row| !row.is_empty()),
            "no blank row from the reply down to the head:\n{}",
            shown(&transcript)
        );
        assert_eq!(painter.top, 21, "the head is on the floor");
    }

    /// A band the transcript did not fill — a short session resumed under a
    /// folded head — is filled by the lines that follow, one row after the
    /// last, and nothing scrolls until it is full; then the region above the
    /// head scrolls and what leaves is the transcript's first row, never a
    /// blank one.
    #[test]
    fn later_lines_fill_the_band_under_the_transcript_before_anything_scrolls() {
        let mut painter = painter(12, 1);
        let mut screen = Screen::new(40, 12);
        painter.set_height(11);
        painter.paint(&lines((0..11).map(|n| format!("surface {n}"))));
        screen.feed(&drain(&mut painter));
        painter.insert_history(&lines(["r1", "r2", "r3"]));
        painter.paint(&lines(["head"]));
        screen.feed(&drain(&mut painter));
        assert_eq!((painter.top, painter.height), (11, 1), "folded to the floor");
        assert_eq!((painter.gap, painter.known_above), (7, 3), "r1..r3 on rows 1..3, the band under them");
        assert_eq!(&screen.transcript()[1..4], &["r1", "r2", "r3"]);

        painter.insert_history(&lines(["r4", "r5"]));
        let frame = painter.frame.clone();
        assert!(
            frame.contains("\u{1b}[1;11r\u{1b}[4;1H\r\n"),
            "the lines start on the row after r3: {frame:?}"
        );
        screen.feed(&drain(&mut painter));
        assert!(
            screen.scrollback.is_empty(),
            "no row was scrolled into scrollback: {:?}",
            screen.scrollback
        );
        let visible = screen.transcript();
        assert_eq!(&visible[1..6], &["r1", "r2", "r3", "r4", "r5"]);
        assert!(visible[6..11].iter().all(String::is_empty), "the band shrank by two: {visible:?}");
        assert_eq!(visible[11], "head");
        assert_eq!((painter.gap, painter.known_above), (5, 5));

        // More than the band holds: the band goes first, the rest scrolls the
        // region above the head as ever, and what leaves the screen is the
        // transcript — into scrollback.
        painter.insert_history(&lines((6..=12).map(|n| format!("r{n}"))));
        screen.feed(&drain(&mut painter));
        assert_eq!(painter.gap, 0, "the band is gone");
        assert_eq!(painter.known_above, 11);
        let transcript = screen.transcript();
        let first = transcript.iter().position(|row| row == "r1").expect("r1 is in scrollback");
        let expected: Vec<String> = (1..=12).map(|n| format!("r{n}")).chain(["head".to_owned()]).collect();
        assert_eq!(&transcript[first..], expected.as_slice(), "{}", shown(&transcript));
    }


    /// The rows of one line reach the ring in separate calls — one row per
    /// commit tick — and still fold into one entry, so a wider screen stands
    /// the paragraph once. Before, the fold only spanned one call: two rows
    /// committed across two ticks made two ring entries, and the rebuild
    /// printed the paragraph twice (the pane-resize reflow e2e after 490d5bdd).
    #[test]
    fn rows_of_one_line_arriving_across_calls_fold_into_one_ring_entry() {
        use super::super::cells::{prefixed, Prefix};
        let mut painter = Painter::new(Vec::new(), 40, 20, 1, true);
        painter.set_height(3);
        let _ = drain(&mut painter);
        let text = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu";
        let rows = prefixed(&[Line::from_text(text)], 40, &Prefix::bullet(), true);
        assert_eq!(rows.len(), 2, "precondition: two rows at forty columns");
        painter.insert_history(&rows[..1]);
        painter.insert_history(&rows[1..]);
        let _ = drain(&mut painter);
        assert_eq!(painter.history_tail.len(), 1, "one line, however its rows arrived");
        assert_eq!(painter.known_above, 2);

        painter.resize(100, 20);
        let frame = painter.take_frame();
        assert_eq!(frame.matches(text).count(), 1, "the paragraph stands once: {frame:?}");

        // A different line follows and is its own entry; a line without an
        // origin resets the fold.
        let next = prefixed(&[Line::from_text("next paragraph")], 40, &Prefix::bullet(), true);
        painter.insert_history(&next);
        painter.insert_history(&lines(["plain"]));
        assert_eq!(painter.history_tail.len(), 3);
    }

    /// A screen that grows rebuilds the rows above the head from the LINES
    /// the ring keeps, wrapped for the new width — a paragraph cut into two
    /// rows for a narrow pane is one row again in a wide one ("반응형 창에
    /// 맞게 출력되게", 2026-09-03). Before, the ring held the rows themselves
    /// and a wider pane showed the same two short rows.
    #[test]
    fn a_wider_screen_rewraps_the_transcript_from_the_lines_it_came_from() {
        use super::super::cells::{prefixed, Prefix};
        let mut painter = Painter::new(Vec::new(), 40, 20, 1, true);
        painter.set_height(3);
        let _ = drain(&mut painter);
        let text = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu";
        let rows = prefixed(&[Line::from_text(text)], 40, &Prefix::bullet(), true);
        assert_eq!(rows.len(), 2, "precondition: two rows at forty columns");
        painter.insert_history(&rows);
        let _ = drain(&mut painter);
        assert_eq!(painter.history_tail.len(), 1, "the ring keeps the line, not its rows");
        assert_eq!(painter.known_above, 2, "two rows stand above the head");

        painter.resize(100, 20);
        let frame = painter.take_frame();
        assert_eq!(
            frame.matches(text).count(),
            1,
            "the paragraph is one row again at a hundred columns: {frame:?}"
        );
        assert_eq!(painter.known_above, 1, "one row of transcript above the head");
    }

    // ------------------------------------------------------------------
    // The head sits on the floor; history fills the band above it from
    // the top (user decision 2026-09-06: "like Claude Code, not codex").
    // ------------------------------------------------------------------

    /// A fresh screen: the head opens on the floor, the band above it is
    /// blank, and nothing scrolls to put it there.
    #[test]
    fn a_head_opens_on_the_floor_of_an_empty_screen() {
        let mut painter = painter(60, 0);
        painter.set_height(5);
        assert_eq!(painter.top, 55, "the head is on the floor: rows - height");
        let frame = painter.take_frame();
        assert!(!frame.contains('\n'), "nothing scrolled for it: {frame:?}");
        assert!(!frame.contains("\u{1b}M"), "nothing was pushed: {frame:?}");
        assert_eq!(painter.gap, 54, "rows 1..55 are the band the transcript will fill");
        assert_eq!(painter.top - painter.gap, 1, "the band starts on row one");
    }

    /// Three committed rows occupy rows 1..3 — the top of the band — with no
    /// blank row among them, and the head is still on the floor with the rest
    /// of the band blank between them.
    #[test]
    fn committed_rows_fill_the_band_from_the_top_and_the_head_stays_on_the_floor() {
        let mut painter = painter(60, 0);
        let mut screen = Screen::new(40, 60);
        painter.set_height(5);
        let head = lines(["head 0", "head 1", "head 2", "head 3", "footer"]);
        painter.paint(&head);
        screen.feed(&drain(&mut painter));
        painter.insert_history(&lines(["r1", "r2", "r3"]));
        let frame = painter.frame.clone();
        assert!(!frame.contains("\u{1b}M"), "the head was not pushed: {frame:?}");
        assert!(
            frame.starts_with("\u{1b}[?2026h\u{1b}[1;55r\u{1b}[1;1H\r\n"),
            "the lines are written from the row above the band: {frame:?}"
        );
        painter.paint(&head);
        screen.feed(&drain(&mut painter));

        assert!(screen.scrollback.is_empty(), "nothing reached scrollback: {:?}", screen.scrollback);
        let visible = screen.transcript();
        assert_eq!(&visible[1..4], &["r1", "r2", "r3"], "{}", shown(&visible));
        assert!(visible[4..55].iter().all(String::is_empty), "the rest of the band is blank: {}", shown(&visible));
        assert_eq!(&visible[55..60], &["head 0", "head 1", "head 2", "head 3", "footer"], "{}", shown(&visible));
        assert_eq!((painter.top, painter.gap, painter.known_above), (55, 51, 3));
    }

    /// The band is filled before anything scrolls: the region above the head
    /// scrolls — and the first rows reach scrollback — only once the band is
    /// gone.
    #[test]
    fn the_region_scrolls_only_once_the_band_is_full() {
        let mut painter = painter(12, 0);
        let mut screen = Screen::new(40, 12);
        painter.set_height(3);
        assert_eq!((painter.top, painter.gap), (9, 8), "eight band rows: 1..8");
        painter.paint(&lines(["head 0", "head 1", "footer"]));
        screen.feed(&drain(&mut painter));

        painter.insert_history(&lines((1..=8).map(|n| format!("r{n}"))));
        let frame = painter.frame.clone();
        assert!(!scrolled(&frame), "eight rows fill the band without a scroll: {frame:?}");
        screen.feed(&drain(&mut painter));
        assert!(screen.scrollback.is_empty(), "{:?}", screen.scrollback);
        assert_eq!(&screen.transcript()[1..9], &(1..=8).map(|n| format!("r{n}")).collect::<Vec<_>>()[..]);
        assert_eq!((painter.gap, painter.known_above), (0, 8));

        painter.insert_history(&lines(["r9", "r10"]));
        let frame = painter.frame.clone();
        assert!(
            frame.starts_with("\u{1b}[?2026h\u{1b}[1;9r\u{1b}[9;1H\r\n"),
            "the region above the head scrolls now: {frame:?}"
        );
        screen.feed(&drain(&mut painter));
        assert_eq!(screen.scrollback, vec!["", "r1"], "the anchor row and r1 left the top");
        let transcript = screen.transcript();
        assert_eq!(&transcript[2..11], &(2..=10).map(|n| format!("r{n}")).collect::<Vec<_>>()[..], "{}", shown(&transcript));
        assert_eq!(&transcript[11..14], &["head 0", "head 1", "footer"], "the head did not move: {}", shown(&transcript));
        assert_eq!((painter.top, painter.gap, painter.known_above), (9, 0, 9));
    }

    /// A head growing past the floor takes rows from the band first — no
    /// scroll, no bytes moving rows — and scrolls the region above it only
    /// for what the band cannot give; what leaves the screen then is the
    /// transcript, never a blank row.
    #[test]
    fn a_head_growing_past_the_floor_eats_the_band_before_it_scrolls() {
        let mut painter = painter(12, 0);
        let mut screen = Screen::new(40, 12);
        painter.set_height(1);
        painter.paint(&lines(["footer"]));
        screen.feed(&drain(&mut painter));
        painter.insert_history(&lines(["r1", "r2"]));
        painter.paint(&lines(["footer"]));
        screen.feed(&drain(&mut painter));
        assert_eq!((painter.top, painter.gap), (11, 8), "rows 3..10 are the band");

        painter.set_height(4);
        let frame = painter.frame.clone();
        assert!(!frame.contains('\n') && !frame.contains("\u{1b}M"), "the band gave three rows for free: {frame:?}");
        painter.paint(&lines(["cell 0", "cell 1", "cell 2", "footer"]));
        screen.feed(&drain(&mut painter));
        assert_eq!((painter.top, painter.gap, painter.known_above), (8, 5, 2));
        assert!(screen.scrollback.is_empty());
        let visible = screen.transcript();
        assert_eq!(&visible[1..3], &["r1", "r2"], "{}", shown(&visible));
        assert!(visible[3..8].iter().all(String::is_empty), "five band rows are left: {}", shown(&visible));
        assert_eq!(&visible[8..12], &["cell 0", "cell 1", "cell 2", "footer"], "{}", shown(&visible));

        // More than the band holds: the band goes first, the rest scrolls the
        // region above the head — the head's own rows stay where they are.
        painter.set_height(11);
        let frame = painter.frame.clone();
        assert!(
            frame.contains("\u{1b}[1;8r\u{1b}[8;1H\n\n\u{1b}[r"),
            "the two rows the band could not give scroll the region above the head: {frame:?}"
        );
        let cell: Vec<Line> = lines((0..10).map(|n| format!("cell {n}")).chain(["footer".to_owned()]));
        painter.paint(&cell);
        screen.feed(&drain(&mut painter));
        assert_eq!((painter.top, painter.gap, painter.known_above), (1, 0, 1));
        assert_eq!(screen.scrollback, vec!["", "r1"], "the transcript left, not a blank band: {:?}", screen.scrollback);
        let visible = screen.transcript();
        assert_eq!(visible[2], "r2", "{}", shown(&visible));
        assert_eq!(visible[3], "cell 0", "{}", shown(&visible));
        assert_eq!(visible[13], "footer", "{}", shown(&visible));
    }

    /// A head on the floor that shrinks stays on the floor: the rows it gives
    /// up at its top join the band, and nothing scrolls.
    #[test]
    fn an_ordinary_shrink_keeps_the_head_on_the_floor() {
        let mut painter = painter(30, 20);
        painter.set_height(6);
        assert_eq!((painter.top, painter.gap), (24, 4));
        let _ = drain(&mut painter);
        painter.set_height(5);
        assert_eq!((painter.top, painter.gap), (25, 5), "one row down, one more band row");
        let frame = painter.frame.clone();
        assert!(!frame.contains('\n') && !frame.contains("\u{1b}M"), "nothing scrolled: {frame:?}");
        assert_eq!(frame.matches("\u{1b}[K").count(), 1, "the row given up is cleared once: {frame:?}");
        assert!(!frame.contains("\u{1b}[J"), "nothing below the head to clear: {frame:?}");
        let _ = drain(&mut painter);
    }

    /// A status row coming and going costs one row's paint: the rows under it
    /// — composer, footer — keep their absolute rows on the floor, so the
    /// cache keeps them.
    #[test]
    fn a_status_row_toggling_repaints_only_itself() {
        let mut painter = Painter::new(Vec::new(), 120, 40, 12, true);
        painter.set_height(3);
        let idle = lines(["composer 0", "composer 1", "footer"]);
        painter.paint(&idle);
        let _ = drain(&mut painter);

        painter.set_height(4);
        let busy = lines(["status", "composer 0", "composer 1", "footer"]);
        painter.paint(&busy);
        let frame = painter.take_frame();
        assert_eq!(painter.top, 36);
        assert_eq!(frame.matches("\u{1b}[K").count(), 1, "only the status row draws: {frame:?}");
        assert!(frame.contains("\u{1b}[37;1H\u{1b}[0m\u{1b}[Kstatus"), "on the row above the composer: {frame:?}");

        painter.set_height(3);
        painter.paint(&idle);
        let frame = painter.take_frame();
        assert_eq!(painter.top, 37);
        assert_eq!(frame.matches("\u{1b}[K").count(), 1, "only the vacated row is cleared: {frame:?}");
        assert!(!frame.contains("composer"), "the rows that stayed did not repaint: {frame:?}");
    }

    /// A popup covers the band and the history above it alike, and closing
    /// it puts both back: the history where it was, the band blank, the head
    /// on the floor.
    #[test]
    fn a_popup_covers_the_band_and_puts_the_screen_back() {
        let mut painter = painter(30, 0);
        let mut screen = Screen::new(40, 30);
        painter.set_height(5);
        let head = lines(["head 0", "head 1", "head 2", "head 3", "footer"]);
        painter.paint(&head);
        screen.feed(&drain(&mut painter));
        painter.insert_history(&lines((1..=10).map(|n| format!("h{n}"))));
        painter.paint(&head);
        screen.feed(&drain(&mut painter));
        assert_eq!((painter.top, painter.gap, painter.known_above), (25, 14, 10));
        assert_eq!(painter.popup_budget(), 29, "the band counts toward the budget: 5 + 14 + 10 + 3, capped");

        painter.set_popup_height(29);
        assert_eq!((painter.top, painter.height), (1, 29));
        assert!(!painter.frame.contains('\n'), "nothing scrolled for its room: {:?}", painter.frame);
        painter.paint(&lines((0..29).map(|n| format!("p{n}"))));
        screen.feed(&drain(&mut painter));
        assert_eq!(screen.transcript()[1], "p0");

        painter.set_height(5);
        painter.paint(&head);
        screen.feed(&drain(&mut painter));
        assert_eq!((painter.top, painter.gap, painter.known_above), (25, 14, 10));
        let visible = screen.transcript();
        assert_eq!(&visible[1..11], &(1..=10).map(|n| format!("h{n}")).collect::<Vec<_>>()[..], "{}", shown(&visible));
        assert!(visible[11..25].iter().all(String::is_empty), "the band is blank again: {}", shown(&visible));
        assert_eq!(&visible[25..30], &["head 0", "head 1", "head 2", "head 3", "footer"], "{}", shown(&visible));
        assert!(screen.scrollback.is_empty());
    }

    /// A resize keeps the transcript at the top and the head on the new
    /// floor — growing and shrinking alike — with the band between them.
    #[test]
    fn a_resize_keeps_the_transcript_at_the_top_and_the_head_on_the_floor() {
        let mut painter = painter(24, 0);
        painter.set_height(5);
        painter.insert_history(&lines(["h1", "h2", "h3"]));
        let _ = drain(&mut painter);
        assert_eq!((painter.top, painter.gap, painter.known_above), (19, 15, 3));

        painter.resize(40, 46);
        let frame = painter.take_frame();
        assert_eq!((painter.top, painter.gap, painter.known_above), (41, 37, 3));
        assert!(frame.starts_with("\u{1b}[?2026h\u{1b}[1;1H\u{1b}[J"), "{frame:?}");
        assert!(frame.contains("\u{1b}[2;1H\u{1b}[Kh1\u{1b}["), "h1 is back on row one: {frame:?}");
        assert!(frame.contains("\u{1b}[4;1H\u{1b}[Kh3"), "h3 on row three: {frame:?}");
        assert!(!frame.contains("\u{1b}M"), "nothing scrolled: {frame:?}");

        painter.resize(40, 12);
        let frame = painter.take_frame();
        assert_eq!((painter.top, painter.gap, painter.known_above), (7, 3, 3));
        assert!(frame.contains("\u{1b}[2;1H\u{1b}[Kh1\u{1b}["), "{frame:?}");
    }

    /// A transcript taller than the new band is bottom-aligned above the head
    /// by a resize — the last rows are the ones a person was reading.
    #[test]
    fn a_resize_bottom_aligns_a_transcript_taller_than_the_band() {
        let mut painter = painter(12, 0);
        painter.set_height(3);
        painter.insert_history(&lines((1..=20).map(|n| format!("h{n}"))));
        let _ = drain(&mut painter);
        assert_eq!((painter.top, painter.gap, painter.known_above), (9, 0, 9));

        painter.resize(40, 10);
        let frame = painter.take_frame();
        assert_eq!((painter.top, painter.gap, painter.known_above), (7, 0, 7));
        assert!(frame.contains("\u{1b}[1;1H\u{1b}[Kh14\u{1b}["), "{frame:?}");
        assert!(frame.contains("\u{1b}[7;1H\u{1b}[Kh20"), "{frame:?}");
    }

    /// History arriving under a head short of the floor — a popup scrolled
    /// for rows the ring could not put back — pushes the head down onto the
    /// floor first (the captured reverse-index grammar), then fills the band
    /// from the top.
    #[test]
    fn a_head_short_of_the_floor_is_pushed_down_onto_it_by_history() {
        let mut painter = painter(40, 22);
        painter.set_height(7);
        assert_eq!((painter.top, painter.gap), (33, 11));
        let _ = drain(&mut painter);
        painter.set_popup_height(39);
        assert_eq!(painter.frame.matches('\n').count(), 21, "scrolled for the rows the ring cannot put back");
        let _ = drain(&mut painter);
        painter.set_height(7);
        let _ = drain(&mut painter);
        assert_eq!((painter.top, painter.gap, painter.known_above), (12, 11, 0), "21 rows short of the floor");

        painter.insert_history(&[Line::empty(), Line::from_text("warn")]);
        let frame = painter.frame.clone();
        let push = format!("\u{1b}[?2026h\u{1b}[13;40r\u{1b}[13;1H{}\u{1b}[r", "\u{1b}M".repeat(21));
        assert!(frame.starts_with(&push), "the head is pushed to the floor: {frame:?}");
        assert!(
            frame[push.len()..].starts_with("\u{1b}[1;33r\u{1b}[1;1H\r\n"),
            "then the band is filled from its first row: {frame:?}"
        );
        assert_eq!((painter.top, painter.gap, painter.known_above), (33, 30, 2));
    }

    /// A finished command group folds to one row while the model is still
    /// working, and nothing follows it yet. The head shrinks by the rows the
    /// group gave up — and the transcript had reached the head long before,
    /// so those rows are a hole, not a margin: given back above the head they
    /// stood as a break under the last reply, taller the more commands the
    /// group had held ("ran 8 commands 가 숫자에 따라 간격이 더 떨어짐",
    /// 2026-09-06). The head keeps its top instead, the vacated rows go under
    /// its footer, and the history that follows pushes it back down only as
    /// far as it needs.
    #[test]
    fn a_head_the_transcript_reached_keeps_its_top_when_it_shrinks() {
        let mut painter = painter(30, 5);
        painter.set_height(4);
        assert_eq!((painter.top, painter.gap), (26, 21));
        let lines: Vec<Line> = (1..=21).map(|n| Line::from_text(format!("t{n}"))).collect();
        painter.insert_history(&lines);
        assert_eq!((painter.top, painter.gap), (26, 0), "precondition: the transcript reached the head");
        let _ = drain(&mut painter);
        // Eight commands run: the live group grows the head by eight rows.
        painter.set_height(12);
        assert_eq!((painter.top, painter.gap), (18, 0), "the band was gone, so the region above scrolled");
        let _ = drain(&mut painter);
        // They finish and fold to one row; the model is still working.
        painter.set_height(5);
        let frame = painter.frame.clone();
        assert_eq!(
            (painter.top, painter.height, painter.gap),
            (18, 5, 0),
            "the head keeps its top and no hole opens above it: {frame:?}"
        );
        assert!(
            frame.contains("\u{1b}[24;1H\u{1b}[J"),
            "the vacated rows are cleared under the footer: {frame:?}"
        );
        assert!(!frame.contains("\u{1b}[K"), "no row above the head is cleared: {frame:?}");
        assert!(!frame.contains('\n') && !frame.contains("\u{1b}M"), "nothing scrolled: {frame:?}");
        let _ = drain(&mut painter);
        // The model's next two rows push the head down two rows, no further.
        painter.insert_history(&[Line::from_text("a"), Line::from_text("b")]);
        let frame = painter.frame.clone();
        assert!(
            frame.starts_with("\u{1b}[?2026h\u{1b}[19;30r\u{1b}[19;1H\u{1b}M\u{1b}M\u{1b}[r"),
            "pushed down two rows only: {frame:?}"
        );
        assert_eq!((painter.top, painter.gap), (20, 0), "the two rows sit between the transcript and the head");
        let _ = drain(&mut painter);
        // A status row toggling now costs the rows under it, not a hole: it
        // grows down into the room and gives it back.
        painter.set_height(6);
        assert_eq!((painter.top, painter.height), (20, 6), "grew down in place");
        let _ = drain(&mut painter);
        painter.set_height(5);
        assert_eq!((painter.top, painter.height, painter.gap), (20, 5, 0), "shrank in place");
        let _ = drain(&mut painter);
        // The turn is over: the head settles back onto the floor and the room
        // under it becomes the band above — the idle screen's spacing.
        assert_eq!(painter.slack, 5, "the rows the shrinks gave up, less what history took back");
        painter.settle_on_the_floor();
        let frame = painter.frame.clone();
        assert_eq!((painter.top, painter.height, painter.gap), (25, 5, 5), "on the floor, five band rows above");
        assert_eq!(frame.matches("\u{1b}M").count(), 5, "pushed down by the five rows: {frame:?}");
        assert_eq!(painter.slack, 0);
        let _ = drain(&mut painter);
        painter.settle_on_the_floor();
        assert!(painter.frame.is_empty(), "a head on the floor settles for free");
    }

    /// Room under the head that a POPUP's scroll left — not a shrink — is not
    /// the settle's to close: the transcript's last rows stand right above the
    /// head, and pushing it down would open a blank band between them (the
    /// void the model-picker e2e guards). History closes that room, as before.
    #[test]
    fn a_head_left_short_by_a_popup_does_not_settle_into_a_void() {
        let mut painter = painter(40, 22);
        painter.set_height(7);
        let _ = drain(&mut painter);
        painter.set_popup_height(39);
        let _ = drain(&mut painter);
        painter.set_height(7);
        let _ = drain(&mut painter);
        assert_eq!((painter.top, painter.slack), (12, 0), "precondition: 21 rows short, none of them a shrink's");
        painter.settle_on_the_floor();
        assert!(painter.frame.is_empty(), "nothing to settle: {:?}", painter.frame);
        assert_eq!(painter.top, 12, "the head keeps its row for the history to push");
    }

    /// A screen the shell had already filled — the cursor on the last row
    /// when zo opened — has no margin to give: the first shrink after a
    /// growth keeps the head's top as well.
    #[test]
    fn a_head_opened_on_a_full_screen_has_no_margin_to_shrink_into() {
        let mut painter = Painter::new(Vec::new(), 40, 24, 23, false);
        painter.set_height(3);
        assert_eq!((painter.top, painter.gap), (21, 0));
        let _ = drain(&mut painter);
        painter.set_height(7);
        assert_eq!(painter.top, 17);
        let _ = drain(&mut painter);
        painter.set_height(3);
        assert_eq!((painter.top, painter.gap), (17, 0), "the head keeps its top");
        let _ = drain(&mut painter);
    }

    /// `/clear` leaves the head on the floor with the whole screen above it
    /// as the band.
    #[test]
    fn clear_terminal_leaves_the_head_on_the_floor() {
        let mut painter = painter(40, 12);
        painter.set_height(7);
        painter.insert_history(&lines(["old"]));
        let _ = drain(&mut painter);
        painter.clear_terminal();
        assert_eq!((painter.top, painter.gap, painter.known_above), (33, 32, 0));
    }

    /// Leaving clears the band and the head and parks the cursor right under
    /// the transcript, so the shell's prompt follows the last row printed.
    #[test]
    fn leave_parks_the_cursor_under_the_transcript() {
        let mut painter = painter(24, 0);
        painter.set_height(5);
        painter.insert_history(&lines(["h1", "h2", "h3"]));
        let _ = drain(&mut painter);
        painter.leave();
        let out = String::from_utf8(std::mem::take(&mut painter.out)).expect("utf-8");
        assert!(out.ends_with("\u{1b}[r\u{1b}[5;1H\u{1b}[J\u{1b}[0m\u{1b}[?25h"), "{out:?}");
    }

    // ------------------------------------------------------------------
    // A head in two parts: the work under the transcript, the composer on
    // the floor (2026-11-11: "위에 부분이 비어있고 밑에만 나오자나").
    // ------------------------------------------------------------------

    const COMPOSER: [&str; 3] = ["composer", "footer", "keys"];
    const WORK: [&str; 5] = ["run cargo test", "working", "composer", "footer", "keys"];

    /// A 24-row screen with one row said on it and a turn under way: two
    /// rows of work lifted over the composer's three.
    fn lifted() -> (Painter<Vec<u8>>, Screen) {
        let mut painter = painter(24, 0);
        let mut screen = Screen::new(40, 24);
        painter.set_height(3);
        painter.paint(&lines(COMPOSER));
        screen.feed(&drain(&mut painter));
        painter.insert_history(&lines(["you: fix the parser"]));
        screen.feed(&drain(&mut painter));
        painter.set_lifted_height(2, 5);
        let frame = painter.frame.clone();
        assert!(!scrolled(&frame), "lifting moved no row: {frame:?}");
        assert!(
            painter.rendered[2..21].iter().all(|row| row.payload == BLANK_PAYLOAD),
            "the band's rows are known to be blank, so painting them writes nothing"
        );
        painter.paint(&lines(WORK));
        let frame = painter.frame.clone();
        assert!(!frame.contains("composer"), "the composer was where it is: {frame:?}");
        screen.feed(&drain(&mut painter));
        (painter, screen)
    }

    /// The work stands on the rows right under the transcript's last, the
    /// composer on the screen's last rows, and every row between is blank —
    /// with nothing scrolled, nothing in scrollback, and the cursor's row
    /// counted past the blank rows.
    #[test]
    fn a_lifted_head_says_its_work_under_the_transcript_and_keeps_the_composer_on_the_floor() {
        let (painter, screen) = lifted();
        assert!(screen.scrollback.is_empty(), "{:?}", screen.scrollback);
        let visible = screen.transcript();
        assert_eq!(&visible[1..4], &["you: fix the parser", "run cargo test", "working"], "{}", shown(&visible));
        assert!(visible[4..21].iter().all(String::is_empty), "the rows between are blank: {}", shown(&visible));
        assert_eq!(&visible[21..24], &COMPOSER, "{}", shown(&visible));
        assert_eq!((painter.top, painter.height, painter.gap), (2, 22, 0), "the head holds the band");
        assert!(!painter.reached, "the transcript has not reached the part on the floor");
        assert_eq!(painter.absolute(0, 1), (0, 3), "a row of the work");
        assert_eq!(painter.absolute(3, 2), (3, 21), "the composer's row, past the blank ones");
    }

    /// Rows said under a lifted head go where its work stood, and the work is
    /// painted again right under them: the composer is not written, the head
    /// is not pushed, and nothing scrolls while a blank row is left.
    #[test]
    fn history_under_a_lifted_head_moves_its_work_down_and_leaves_the_composer() {
        let (mut painter, mut screen) = lifted();
        painter.insert_history(&lines(["r1", "r2"]));
        let frame = painter.frame.clone();
        assert!(
            frame.starts_with("\u{1b}[?2026h\u{1b}[1;4r\u{1b}[2;1H\r\n"),
            "the rows are written from the row above the work: {frame:?}"
        );
        assert!(!scrolled(&frame), "the blank rows took them: {frame:?}");
        painter.set_lifted_height(2, 5);
        painter.paint(&lines(WORK));
        let frame = painter.frame.clone();
        assert!(!frame.contains("composer"), "the composer did not move: {frame:?}");
        screen.feed(&drain(&mut painter));

        assert!(screen.scrollback.is_empty(), "{:?}", screen.scrollback);
        let visible = screen.transcript();
        assert_eq!(
            &visible[1..6],
            &["you: fix the parser", "r1", "r2", "run cargo test", "working"],
            "{}",
            shown(&visible)
        );
        assert!(visible[6..21].iter().all(String::is_empty), "{}", shown(&visible));
        assert_eq!(&visible[21..24], &COMPOSER, "{}", shown(&visible));
        assert_eq!((painter.top, painter.height, painter.gap, painter.known_above), (4, 20, 0, 3));
        assert!(!painter.reached, "fifteen blank rows are left");
    }

    /// Past the blank rows the two parts touch, and history scrolls the
    /// region above the head as it does for one block: what leaves the screen
    /// is the transcript's first row, and the transcript has reached the head.
    #[test]
    fn history_past_a_lifted_heads_blank_rows_scrolls_the_transcript() {
        let (mut painter, mut screen) = lifted();
        painter.insert_history(&lines((1..=18).map(|n| format!("s{n}"))));
        painter.set_lifted_height(2, 5);
        painter.paint(&lines(WORK));
        screen.feed(&drain(&mut painter));

        assert_eq!(screen.scrollback, vec![""], "seventeen rows fit; the eighteenth pushed the anchor row out");
        let visible = screen.transcript();
        assert_eq!(visible[1], "you: fix the parser", "{}", shown(&visible));
        assert_eq!(&visible[2..20], &(1..=18).map(|n| format!("s{n}")).collect::<Vec<_>>()[..], "{}", shown(&visible));
        assert_eq!(&visible[20..25], &WORK, "the two parts touch: {}", shown(&visible));
        assert_eq!((painter.top, painter.height, painter.gap), (19, 5, 0));
        assert!(painter.reached);
    }

    /// The turn over, the head is one block again: it gives the rows above
    /// its composer back to the band, clearing only the two that said
    /// something, and the composer is not written.
    #[test]
    fn a_lifted_head_sized_as_one_block_gives_its_rows_back_to_the_band() {
        let (mut painter, mut screen) = lifted();
        painter.set_height(3);
        let frame = painter.frame.clone();
        assert_eq!(frame.matches("\u{1b}[K").count(), 2, "the rows of work, and no blank one: {frame:?}");
        assert!(!scrolled(&frame), "{frame:?}");
        painter.paint(&lines(COMPOSER));
        let frame = painter.frame.clone();
        assert!(!frame.contains("composer"), "the composer stayed on the floor: {frame:?}");
        screen.feed(&drain(&mut painter));

        let visible = screen.transcript();
        assert_eq!(visible[1], "you: fix the parser", "{}", shown(&visible));
        assert!(visible[2..21].iter().all(String::is_empty), "the band is blank again: {}", shown(&visible));
        assert_eq!(&visible[21..24], &COMPOSER, "{}", shown(&visible));
        assert_eq!((painter.top, painter.height, painter.gap), (21, 3, 19));
        assert_eq!(painter.absolute(3, 0), (3, 21), "one block: no rows to count past");
    }

    /// Under a transcript that reached the head, work that folds leaves its
    /// rows blank inside the head: the composer keeps the floor, where one
    /// block kept its top and floated the footer above rows it gave up. The
    /// rows said next move the work down and still not the composer, and the
    /// turn's end leaves the composer where it stood all along.
    #[test]
    fn work_that_folds_under_a_reached_transcript_leaves_the_composer_on_the_floor() {
        let mut painter = painter(30, 5);
        let mut screen = Screen::new(40, 30);
        let composer = ["composer", "footer", "keys", "hints"];
        painter.set_height(4);
        painter.paint(&lines(composer));
        painter.insert_history(&lines((1..=21).map(|n| format!("t{n}"))));
        assert_eq!((painter.top, painter.gap), (26, 0), "precondition: the transcript reached the head");
        painter.paint(&lines(composer));
        screen.feed(&drain(&mut painter));
        // Eight commands run under a blank row: nine rows of work.
        let running: Vec<String> = (0..9).map(|n| format!("cmd {n}")).chain(composer.map(String::from)).collect();
        painter.set_lifted_height(9, 13);
        assert_eq!((painter.top, painter.height, painter.gap), (17, 13, 0), "no blank row to take: the region scrolled");
        painter.paint(&lines(running));
        screen.feed(&drain(&mut painter));
        // They fold to two rows; the model is still working.
        let folded: Vec<String> = ["folded", "working"].into_iter().chain(composer).map(String::from).collect();
        painter.set_lifted_height(2, 6);
        assert_eq!(painter.frame, "", "the head is as tall as it was: sizing wrote nothing");
        assert_eq!((painter.top, painter.height, painter.gap, painter.slack), (17, 13, 0, 0));
        painter.paint(&lines(folded.clone()));
        let frame = painter.frame.clone();
        assert!(!frame.contains("composer"), "the composer did not move: {frame:?}");
        screen.feed(&drain(&mut painter));
        let visible = screen.transcript();
        let first = screen.scrollback.len();
        assert_eq!(&visible[first + 17..first + 19], &["folded", "working"], "{}", shown(&visible));
        assert!(visible[first + 19..first + 26].iter().all(String::is_empty), "{}", shown(&visible));
        assert_eq!(&visible[first + 26..first + 30], &composer, "{}", shown(&visible));
        // The model's next three rows.
        painter.insert_history(&lines(["a", "b", "c"]));
        let frame = painter.frame.clone();
        assert!(!frame.contains("\u{1b}M"), "the head was not pushed: {frame:?}");
        painter.set_lifted_height(2, 6);
        painter.paint(&lines(folded));
        let frame = painter.frame.clone();
        assert!(!frame.contains("composer"), "{frame:?}");
        screen.feed(&drain(&mut painter));
        assert_eq!((painter.top, painter.height, painter.gap), (20, 10, 0));
        // The turn is over.
        painter.set_height(4);
        assert_eq!((painter.top, painter.height, painter.gap, painter.slack), (26, 4, 6, 0));
        painter.settle_on_the_floor();
        painter.paint(&lines(composer));
        let frame = painter.frame.clone();
        assert!(!frame.contains("composer") && !frame.contains("\u{1b}M"), "it was on the floor already: {frame:?}");
        screen.feed(&drain(&mut painter));
        let visible = screen.transcript();
        let first = screen.scrollback.len();
        assert_eq!(&visible[first + 17..first + 20], &["a", "b", "c"], "{}", shown(&visible));
        assert!(visible[first + 20..first + 26].iter().all(String::is_empty), "{}", shown(&visible));
        assert_eq!(&visible[first + 26..first + 30], &composer, "{}", shown(&visible));
    }

    /// Work that folds in a lifted head leaves its status row four or more
    /// rows higher, and the terminal moves it there by deleting lines: a
    /// terminal that keeps what a line feed pushes out of any scroll region —
    /// tmux — keeps none of the work as history.
    #[test]
    fn work_that_folds_in_a_lifted_head_leaves_no_row_in_a_terminal_that_keeps_region_rows() {
        const STATUS: &str = "working · 13s · esc to interrupt";
        let mut painter = painter(40, 0);
        let mut screen = Screen::like_tmux(40, 40);
        painter.set_height(3);
        painter.paint(&lines(COMPOSER));
        screen.feed(&drain(&mut painter));
        painter.insert_history(&lines(["you: run them"]));
        screen.feed(&drain(&mut painter));
        // Nine rows of work and the status row under the words, then the
        // composer's three.
        let working: Vec<String> = (0..9)
            .map(|n| format!("ran step {n} and said what it printed"))
            .chain([STATUS.to_owned()])
            .chain(COMPOSER.map(String::from))
            .collect();
        painter.set_lifted_height(10, 13);
        painter.paint(&lines(working));
        screen.feed(&drain(&mut painter));

        // The work folds: four rows are said where it stood, and what is left
        // of the head's upper part is a gap and the status row.
        painter.insert_history(&lines(["worked · 9 steps", "  ran step 6", "  ran step 7", "  ran step 8"]));
        let folded: Vec<String> = ["", STATUS].into_iter().chain(COMPOSER).map(String::from).collect();
        painter.set_lifted_height(2, 5);
        painter.paint(&lines(folded));
        let frame = painter.frame.clone();
        assert!(super::deletes_lines(&frame), "the status row was moved, not written again: {frame:?}");
        assert!(!frame.replace("\r\n", "").contains('\n'), "and by no line feed: {frame:?}");
        screen.feed(&drain(&mut painter));

        assert!(screen.scrollback.is_empty(), "none of the work is history: {:?}", screen.scrollback);
        let visible = screen.transcript();
        assert_eq!(
            &visible[1..8],
            &["you: run them", "worked · 9 steps", "  ran step 6", "  ran step 7", "  ran step 8", "", STATUS],
            "{}",
            shown(&visible)
        );
        assert!(visible[8..37].iter().all(String::is_empty), "no row of the work is left: {}", shown(&visible));
        assert_eq!(&visible[37..40], &COMPOSER, "{}", shown(&visible));
    }

    /// A popup is one block over a lifted head: its rows are painted as they
    /// come, and when it closes the head stands in its two parts again.
    #[test]
    fn a_popup_over_a_lifted_head_gives_the_two_parts_back() {
        let (mut painter, mut screen) = lifted();
        let popup: Vec<String> = (0..8).map(|n| format!("pick {n}")).collect();
        painter.set_popup_height(8);
        painter.paint(&lines(popup.clone()));
        assert_eq!(painter.absolute(2, 1), (2, 17), "a popup's rows are counted as they come");
        screen.feed(&drain(&mut painter));
        let visible = screen.transcript();
        assert_eq!(visible[1], "you: fix the parser", "{}", shown(&visible));
        assert!(visible[2..16].iter().all(String::is_empty), "{}", shown(&visible));
        assert_eq!(&visible[16..24], &popup[..], "{}", shown(&visible));

        painter.set_lifted_height(2, 5);
        painter.paint(&lines(WORK));
        screen.feed(&drain(&mut painter));
        let visible = screen.transcript();
        assert_eq!(&visible[1..4], &["you: fix the parser", "run cargo test", "working"], "{}", shown(&visible));
        assert!(visible[4..21].iter().all(String::is_empty), "{}", shown(&visible));
        assert_eq!(&visible[21..24], &COMPOSER, "{}", shown(&visible));
        assert_eq!((painter.top, painter.height, painter.gap), (2, 22, 0));
    }

    /// A resize rebuilds the screen around one block; the frame that follows
    /// lifts it from where the transcript ends on the new screen. A signal
    /// that changed no size leaves the two parts where they stand.
    #[test]
    fn a_resized_screen_lifts_the_head_again_from_the_transcripts_end() {
        let (mut painter, _) = lifted();
        painter.resize(40, 30);
        assert_eq!((painter.top, painter.height, painter.gap), (25, 5, 23), "one block on the new floor");
        painter.set_lifted_height(2, 5);
        painter.paint(&lines(WORK));
        // The resize cleared the screen and printed it again: a fresh screen
        // of the new size shows what the person sees.
        let mut screen = Screen::new(40, 30);
        screen.feed(&drain(&mut painter));
        let visible = screen.transcript();
        assert_eq!(&visible[1..4], &["you: fix the parser", "run cargo test", "working"], "{}", shown(&visible));
        assert!(visible[4..27].iter().all(String::is_empty), "{}", shown(&visible));
        assert_eq!(&visible[27..30], &COMPOSER, "{}", shown(&visible));
        assert_eq!((painter.top, painter.height, painter.gap), (2, 28, 0));

        painter.resize(40, 30);
        assert_eq!((painter.top, painter.height, painter.gap), (2, 28, 0), "nothing changed size");
        painter.paint(&lines(WORK));
        screen.feed(&drain(&mut painter));
        let visible = screen.transcript();
        assert_eq!(&visible[1..4], &["you: fix the parser", "run cargo test", "working"], "{}", shown(&visible));
        assert_eq!(&visible[27..30], &COMPOSER, "{}", shown(&visible));
    }

    /// With no row to hold blank — the transcript fills the screen — a lifted
    /// head is the one block it was: the same bytes, row for row.
    #[test]
    fn a_lifted_head_with_no_room_under_the_transcript_paints_as_one_block() {
        let frames = |lift: bool| {
            let mut painter = painter(12, 0);
            painter.set_height(3);
            painter.paint(&lines(COMPOSER));
            painter.insert_history(&lines((1..=8).map(|n| format!("r{n}"))));
            let _ = drain(&mut painter);
            let size = |painter: &mut Painter<Vec<u8>>, upper: u16, height: u16| {
                if lift {
                    painter.set_lifted_height(upper, height);
                } else {
                    painter.set_height(height);
                }
            };
            size(&mut painter, 2, 5);
            painter.paint(&lines(WORK));
            let grown = drain(&mut painter);
            painter.insert_history(&lines(["said"]));
            size(&mut painter, 2, 5);
            painter.paint(&lines(WORK));
            (grown, drain(&mut painter), (painter.top, painter.height, painter.gap, painter.reached))
        };
        assert_eq!(frames(true), frames(false));
    }

    /// What lifting costs: one turn painted as one block on the floor and as
    /// two parts, on the pane a person works in (201×71) — bytes written,
    /// time a frame, and the row buffers the painter keeps.
    ///
    /// ```sh
    /// cargo test -p zo-ide --lib lifted_turn_cost -- --ignored --nocapture
    /// ```
    ///
    /// The turn: six steps held for a fold while the working row changes
    /// every frame, the fold said, an answer of twenty rows committed a row
    /// at a time under its tail, and the turn's end — sized the way
    /// `app::Ui::place` sizes it (size, history, size, paint).
    #[ignore = "measurement, not a contract"]
    #[test]
    fn lifted_turn_cost() {
        use std::time::Instant;
        const FLOOR: [&str; 6] = ["", "", "╭─────╮", "│› Ask zo to do anything", "╰─────╯", "  ⏵⏵ Full Access"];
        let turn = |lift: bool| {
            let mut painter = Painter::new(Vec::new(), 201, 71, 0, true);
            let size = |painter: &mut Painter<Vec<u8>>, upper: usize, height: usize| {
                let (upper, height) = (u16::try_from(upper).expect("rows"), u16::try_from(height).expect("rows"));
                if lift {
                    painter.set_lifted_height(upper, height);
                } else {
                    painter.set_height(height);
                }
            };
            painter.set_height(6);
            painter.paint(&lines(FLOOR));
            painter.insert_history(&lines((0..12).map(|n| format!("an earlier row {n}"))));
            let _ = drain(&mut painter);
            let (mut bytes, mut count, mut buffers) = (0, 0_u32, 0);
            let began = Instant::now();
            let mut step = |painter: &mut Painter<Vec<u8>>, work: Vec<String>, said: &[Line]| {
                let upper = work.len();
                let rows = lines(work.into_iter().chain(FLOOR.map(String::from)));
                size(painter, upper, rows.len());
                if !said.is_empty() {
                    painter.insert_history(said);
                }
                size(painter, upper, rows.len());
                painter.paint(&rows);
                bytes += drain(painter).len();
                count += 1;
                // The row buffers at their largest: a string a row of the head.
                let held: usize = painter.payloads.iter().map(|row| row.capacity() + std::mem::size_of::<String>()).sum();
                buffers = buffers.max(held);
            };
            for tick in 0..180_usize {
                let done = tick / 30;
                let mut work: Vec<String> = (done.saturating_sub(3)..done).map(|n| format!("    Read src/file{n}.rs")).collect();
                work.push(format!("⏺ Read(src/file{done}.rs)"));
                work.extend([String::new(), format!("✻ Working ({tick}s · {done} steps · esc to interrupt)")]);
                step(&mut painter, work, &[]);
            }
            let fold = lines(["", "⏺ Worked for 6s · 6 steps", "  ⎿ Read 6 files"]);
            step(&mut painter, vec![String::new(), "⏺ The".to_string()], &fold);
            for row in 0..20 {
                for typed in 1..=3 {
                    let tail = vec![String::new(), format!("  answer row {row} ").repeat(typed)];
                    let said = if typed == 3 { lines([format!("  answer row {row} ").repeat(3)]) } else { Vec::new() };
                    step(&mut painter, tail, &said);
                }
            }
            painter.set_height(6);
            painter.settle_on_the_floor();
            painter.paint(&lines(FLOOR));
            bytes += drain(&mut painter).len();
            (bytes, began.elapsed().as_nanos() / u128::from(count), count, buffers)
        };
        // The first runs warm the allocator; the least of the rest is the cost.
        let least = |lift: bool| (0..20).map(|_| turn(lift)).min_by_key(|run| run.1).expect("a run");
        for (name, lift) in [("one block", false), ("two parts", true)] {
            let (bytes, per_frame, count, buffers) = least(lift);
            eprintln!("{name}: {bytes} bytes over {count} frames, {per_frame} ns/frame, {buffers} bytes of row buffers at most");
        }
    }

    /// `/clear` under a lifted head leaves one block on the floor of an empty
    /// screen, as it leaves any head.
    #[test]
    fn clear_terminal_under_a_lifted_head_leaves_one_block_on_the_floor() {
        let (mut painter, _) = lifted();
        painter.clear_terminal();
        assert_eq!((painter.top, painter.height, painter.gap), (19, 5, 18));
        assert_eq!(painter.absolute(0, 4), (0, 23), "one block: no rows to count past");
    }

    // ------------------------------------------------------------------
    // A block of history said again where it stands (`replace_history`)
    // ------------------------------------------------------------------

    const GROUP: &str = "steps-0123456789abcdef";
    const HEAD: [&str; 2] = ["head 0", "head 1"];

    fn group_link() -> super::Hyperlink {
        super::Hyperlink::run_row(GROUP).expect("a run id")
    }

    /// A group of commands as history holds it: the row that opens it, which
    /// carries the group's link, and the rows under it.
    fn block(header: &str, under: &[&str]) -> Vec<Line> {
        std::iter::once(Line::new(vec![Span::raw(header).linked(Some(group_link()))]))
            .chain(under.iter().map(|row| Line::from_text(*row)))
            .collect()
    }

    /// A painter and its screen with `said` in history under a two-row head.
    fn said_under_a_head(rows: u16, said: &[Line], tmux: bool) -> (Painter<Vec<u8>>, Screen) {
        let mut painter = painter(rows, 0);
        let mut screen = if tmux { Screen::like_tmux(40, rows) } else { Screen::new(40, rows) };
        painter.set_height(2);
        painter.paint(&lines(HEAD));
        screen.feed(&drain(&mut painter));
        painter.insert_history(said);
        painter.paint(&lines(HEAD));
        screen.feed(&drain(&mut painter));
        (painter, screen)
    }

    /// Every row a person can scroll to but the head's, blank rows left out:
    /// what the conversation says, in order, once each.
    fn conversation(screen: &Screen) -> Vec<String> {
        let all = screen.transcript();
        all[..all.len() - HEAD.len()].iter().filter(|row| !row.is_empty()).cloned().collect()
    }

    fn replaced(painter: &mut Painter<Vec<u8>>, screen: &mut Screen, old: usize, now: &[Line]) -> bool {
        let done = painter.replace_history(&group_link(), old, now);
        painter.paint(&lines(HEAD));
        screen.feed(&drain(painter));
        done
    }

    #[test]
    fn a_block_grows_where_it_stands_and_the_rows_under_it_move_down() {
        let mut said = lines(["you: run them"]);
        said.extend(block("▸ Ran 3 commands", &[]));
        said.extend(lines(["after 0", "after 1"]));
        let (mut painter, mut screen) = said_under_a_head(16, &said, false);
        assert_eq!(conversation(&screen), ["you: run them", "▸ Ran 3 commands", "after 0", "after 1"]);

        let opened = block("▾ Ran 3 commands", &["  ▸ Ran a", "  ▸ Ran b", "  ▸ Ran c"]);
        assert!(replaced(&mut painter, &mut screen, 1, &opened), "the rows are on the screen");
        assert_eq!(
            conversation(&screen),
            ["you: run them", "▾ Ran 3 commands", "  ▸ Ran a", "  ▸ Ran b", "  ▸ Ran c", "after 0", "after 1"],
            "{}",
            shown(&screen.transcript())
        );
        assert!(screen.scrollback.is_empty(), "the band had the room: {:?}", screen.scrollback);
        assert_eq!(painter.top + painter.height, 16, "the head did not leave the floor");
        assert_eq!(painter.known_above, 7, "the ring knows the rows the screen shows");
    }

    #[test]
    fn a_block_that_grows_on_a_full_screen_scrolls_the_top_away_and_loses_no_row() {
        let mut said = lines((0..14).map(|n| format!("old {n}")));
        said.extend(block("▸ Ran 4 commands", &[]));
        said.extend(lines(["after 0", "after 1"]));
        let (mut painter, mut screen) = said_under_a_head(10, &said, false);
        let sent = screen.scrollback.clone();
        assert_eq!(conversation(&screen).len(), 17, "{}", shown(&screen.transcript()));
        assert!(!sent.is_empty(), "precondition: the transcript is longer than the screen");

        let opened = block("▾ Ran 4 commands", &["  ▸ Ran a", "  ▸ Ran b", "  ▸ Ran c", "  ▸ Ran d"]);
        assert!(replaced(&mut painter, &mut screen, 1, &opened));
        let mut expected: Vec<String> = (0..14).map(|n| format!("old {n}")).collect();
        expected.extend(["▾ Ran 4 commands", "  ▸ Ran a", "  ▸ Ran b", "  ▸ Ran c", "  ▸ Ran d", "after 0", "after 1"].map(String::from));
        assert_eq!(conversation(&screen), expected, "{}", shown(&screen.transcript()));
        assert_eq!(&screen.scrollback[..sent.len()], &sent[..], "what reached scrollback stays as it was");
        assert_eq!(painter.top + painter.height, 10);
    }

    /// A block that shrinks leaves a blank band above the head, not a copy of
    /// its rows in scrollback — in a terminal that keeps the rows a line feed
    /// pushes out of any region as well.
    #[test]
    fn a_block_that_shrinks_opens_a_band_and_sends_nothing_to_scrollback() {
        for tmux in [false, true] {
            let mut said = lines((0..12).map(|n| format!("old {n}")));
            said.extend(block("▾ Ran 3 commands", &["  ▸ Ran a", "  ▸ Ran b", "  ▸ Ran c"]));
            said.extend(lines(["after 0", "after 1"]));
            let (mut painter, mut screen) = said_under_a_head(10, &said, tmux);
            let sent = screen.scrollback.clone();
            let known = painter.known_above;

            assert!(replaced(&mut painter, &mut screen, 4, &block("▸ Ran 3 commands", &[])), "tmux: {tmux}");
            let mut expected: Vec<String> = (0..12).map(|n| format!("old {n}")).collect();
            expected.extend(["▸ Ran 3 commands", "after 0", "after 1"].map(String::from));
            assert_eq!(conversation(&screen), expected, "tmux: {tmux}\n{}", shown(&screen.transcript()));
            assert_eq!(screen.scrollback, sent, "nothing more reached scrollback (tmux: {tmux})");
            assert_eq!((painter.gap, painter.known_above), (3, known - 3), "tmux: {tmux}");
            assert!(!painter.reached, "the transcript no longer touches the head");

            // What is said next fills the band before anything scrolls.
            painter.insert_history(&lines(["next 0", "next 1", "next 2"]));
            painter.paint(&lines(HEAD));
            screen.feed(&drain(&mut painter));
            assert_eq!(screen.scrollback, sent, "the band took them (tmux: {tmux})");
            assert_eq!(painter.gap, 0);
        }
    }

    #[test]
    fn a_block_in_scrollback_or_too_tall_for_the_screen_is_left_as_it_is() {
        let mut said = block("▸ Ran 3 commands", &[]);
        said.extend(lines((0..14).map(|n| format!("later {n}"))));
        let (mut painter, screen) = said_under_a_head(10, &said, false);
        let (before, grid) = (screen.transcript(), painter.history_tail.len());
        let opened = block("▾ Ran 3 commands", &["  ▸ Ran a", "  ▸ Ran b", "  ▸ Ran c"]);
        assert!(!painter.replace_history(&group_link(), 1, &opened), "its row went to scrollback");
        assert!(painter.frame.is_empty(), "and nothing was written: {:?}", painter.frame);
        assert_eq!(screen.transcript(), before);
        assert_eq!(painter.history_tail.len(), grid, "the ring is as it was");

        // A block on the screen that would push its own first row away.
        let mut said = lines((0..6).map(|n| format!("old {n}")));
        said.extend(block("▸ Ran 9 commands", &[]));
        let (mut painter, mut screen) = said_under_a_head(10, &said, false);
        let before = screen.transcript();
        let tall: Vec<&str> = vec!["  ▸ Ran x"; 12];
        assert!(!painter.replace_history(&group_link(), 1, &block("▾ Ran 9 commands", &tall)));
        assert!(painter.frame.is_empty());
        assert_eq!(screen.transcript(), before);

        assert_eq!(
            painter.block_room(&group_link(), 1),
            Some(8),
            "the seven rows from the screen's top to the block's end and the band's blank one"
        );
        let unknown = super::Hyperlink::run_row("steps-feedfeedfeedfeed").expect("a run id");
        assert!(!painter.replace_history(&unknown, 1, &opened), "no row carries that link");
        // And a popup over the rows means the screen is not theirs to write.
        painter.set_popup_height(4);
        painter.paint(&lines(["a", "b", "c", "d"]));
        screen.feed(&drain(&mut painter));
        assert!(!painter.replace_history(&group_link(), 1, &block("▾ Ran 9 commands", &["  ▸ Ran x"])));
        assert!(painter.frame.is_empty());
    }

    /// An answer's paragraph says its rows one at a time, and the ring holds
    /// the paragraph from its first row: the rows under a block are the ones
    /// said so far, not all the paragraph will be.
    #[test]
    fn a_block_above_a_paragraph_still_being_said_moves_only_the_rows_said() {
        let origin = std::sync::Arc::new(Line::from_text("word ".repeat(24).trim_end()));
        let paragraph: Vec<Line> = super::wrap_line(&origin, 40, &Span::raw(""))
            .into_iter()
            .map(|mut row| {
                row.origin = Some(std::sync::Arc::clone(&origin));
                row
            })
            .collect();
        assert_eq!(paragraph.len(), 3, "precondition: the paragraph is three rows at 40 columns");
        let mut said = lines(["you: run them"]);
        said.extend(block("▸ Ran 3 commands", &[]));
        said.extend(paragraph[..2].iter().cloned());
        let (mut painter, mut screen) = said_under_a_head(12, &said, false);

        let opened = block("▾ Ran 3 commands", &["  ▸ Ran a", "  ▸ Ran b"]);
        assert!(replaced(&mut painter, &mut screen, 1, &opened));
        painter.insert_history(&paragraph[2..]);
        painter.paint(&lines(HEAD));
        screen.feed(&drain(&mut painter));
        let mut expected = lines(["you: run them", "▾ Ran 3 commands", "  ▸ Ran a", "  ▸ Ran b"]).iter().map(Line::plain).collect::<Vec<_>>();
        expected.extend(paragraph.iter().map(Line::plain));
        assert_eq!(conversation(&screen), expected, "{}", shown(&screen.transcript()));

        // And closing it again, with the whole paragraph on the screen.
        assert!(replaced(&mut painter, &mut screen, 3, &block("▸ Ran 3 commands", &[])));
        let mut expected = lines(["you: run them", "▸ Ran 3 commands"]).iter().map(Line::plain).collect::<Vec<_>>();
        expected.extend(paragraph.iter().map(Line::plain));
        assert_eq!(conversation(&screen), expected, "{}", shown(&screen.transcript()));
    }

    /// The ring says what the screen shows after the block changed: a resize
    /// rebuilds the same rows from it, and a popup puts them back.
    #[test]
    fn the_ring_follows_a_changed_block_through_a_resize_and_a_popup() {
        let mut said = lines(["you: run them"]);
        said.extend(block("▸ Ran 3 commands", &[]));
        said.extend(lines(["after 0"]));
        let (mut painter, mut screen) = said_under_a_head(14, &said, false);
        let opened = block("▾ Ran 3 commands", &["  ▸ Ran a", "  ▸ Ran b", "  ▸ Ran c"]);
        assert!(replaced(&mut painter, &mut screen, 1, &opened));
        let rows = conversation(&screen);

        painter.set_popup_height(5);
        painter.paint(&lines(["p0", "p1", "p2", "p3", "p4"]));
        screen.feed(&drain(&mut painter));
        painter.set_height(2);
        painter.paint(&lines(HEAD));
        screen.feed(&drain(&mut painter));
        assert_eq!(conversation(&screen), rows, "{}", shown(&screen.transcript()));

        // The resize clears the screen and rebuilds the rows from the ring,
        // so a fresh screen of the new size shows what it wrote.
        painter.resize(30, 12);
        painter.paint(&lines(HEAD));
        let mut rebuilt = Screen::new(30, 12);
        rebuilt.feed(&drain(&mut painter));
        let visible = conversation(&rebuilt);
        assert_eq!(visible, rows, "rebuilt from the changed block: {}", shown(&rebuilt.transcript()));
        assert!(!visible.iter().any(|row| row == "▸ Ran 3 commands"), "the old row is gone: {visible:?}");
    }

    /// Under a head in two parts the rows a block gains come out of the blank
    /// rows between them, the work moves down, and the composer stays on the
    /// floor.
    #[test]
    fn a_block_grows_above_a_lifted_head_without_moving_the_composer() {
        let (mut painter, mut screen) = lifted();
        painter.insert_history(&block("▸ Ran 3 commands", &[]));
        painter.paint(&lines(WORK));
        screen.feed(&drain(&mut painter));
        let floor = painter.rows;
        let opened = block("▾ Ran 3 commands", &["  ▸ Ran a", "  ▸ Ran b", "  ▸ Ran c"]);
        assert!(painter.replace_history(&group_link(), 1, &opened));
        painter.paint(&lines(WORK));
        screen.feed(&drain(&mut painter));
        let visible = screen.transcript();
        let at = visible.iter().position(|row| row == "▾ Ran 3 commands").expect("the block opened");
        assert_eq!(&visible[at..at + 6], &["▾ Ran 3 commands", "  ▸ Ran a", "  ▸ Ran b", "  ▸ Ran c", "run cargo test", "working"], "{}", shown(&visible));
        assert_eq!(&visible[usize::from(floor) - 3..], &COMPOSER, "{}", shown(&visible));
        assert!(screen.scrollback.is_empty());
    }
}

/// No colour, no attribute of its own: the row is its text.
fn is_plain(line: &Line) -> bool {
    line.style == super::ansi::Style::default()
        && line.spans.iter().all(|span| span.style == super::ansi::Style::default())
        && line.spans.iter().all(|span| span.link.is_none())
}

/// What a streamed answer costs on the wire (t-48216): a history row is its
/// text plus a few bytes, not its text plus a colour reset on each side.
#[cfg(test)]
mod wire_cost_tests {
    use super::Painter;
    use crate::tui::ansi::Line;

    /// `\r\n` and the `ESC[K` that clears the row.
    const PER_PLAIN_ROW: usize = 5;
    /// Setting and resetting the scroll region and placing the cursor once.
    const PER_INSERT: usize = 48;

    #[test]
    fn a_plain_history_row_costs_its_text_and_a_few_bytes() {
        let mut painter = Painter::new(Vec::new(), 120, 40, 22, true);
        painter.set_height(4);
        let _ = painter.take_frame();
        let rows: Vec<Line> = (0..64)
            .map(|n| Line::from_text(format!("plain row {n:03} of a long streamed answer")))
            .collect();
        let text: usize = rows.iter().map(|row| row.plain().len()).sum();
        painter.insert_history(&rows);
        let frame = painter.take_frame();
        let budget = text + rows.len() * PER_PLAIN_ROW + PER_INSERT;
        assert!(
            frame.len() <= budget,
            "{} bytes for {} rows of {text} bytes of text; budget {budget}",
            frame.len(),
            rows.len()
        );
    }
}

/// A theme chosen while the screen is up (`/theme`): a row whose spans are
/// the same roles as before is other bytes afterwards.
#[cfg(test)]
mod theme_tests {
    use super::Painter;
    use crate::preferences::Preferences;
    use crate::tui::ansi::{Line, Span, Style};
    use crate::tui::{palette, style, theme};

    /// The row comparison reads a span's role, and a role is the same role in
    /// every theme: without the theme's revision in the comparison the footer
    /// kept the colours it was first drawn in until its words changed.
    #[test]
    fn a_theme_change_rewrites_rows_that_hold_the_same_roles() {
        let module = module_path!().split_once("::").map_or(module_path!(), |(_crate, path)| path);
        let test = format!("{module}::a_theme_change_rewrites_rows_that_hold_the_same_roles");
        if !style::in_fresh_run_with(&test, &[("COLORTERM", "truecolor")]) {
            return;
        }
        style::init(&Preferences::default());
        let rows = [
            Line::new(vec![Span::raw("  "), Span::new("model", Style::new().fg(palette::FOOTER_MODEL))]),
            Line::new(vec![Span::raw("  "), Span::new("/command", Style::new().fg(palette::COMMAND_TOKEN))]),
        ];
        let purple = "\u{1b}[38;2;189;147;249;49m";
        let cyan = "\u{1b}[38;2;139;233;253;49m";
        let mut painter = Painter::new(Vec::new(), 40, 12, 1, true);
        painter.set_height(2);
        painter.paint(&rows);
        let first = painter.take_frame();
        assert!(first.contains("model") && !first.contains(purple), "{first:?}");

        assert!(theme::set(theme::find("dracula").expect("the dracula theme")));
        painter.paint(&rows);
        let second = painter.take_frame();
        assert!(second.contains(&format!("{purple}model")), "the model row kept its old colour: {second:?}");
        assert!(second.contains(&format!("{cyan}/command")), "the command row kept its old colour: {second:?}");

        // The same theme again is the same screen: nothing is written twice.
        painter.paint(&rows);
        let third = painter.take_frame();
        assert!(!third.contains("model") && !third.contains("/command"), "{third:?}");

        assert!(theme::set(theme::Theme::terminal()));
        painter.paint(&rows);
        let back = painter.take_frame();
        assert!(back.contains("model") && !back.contains(purple), "{back:?}");
    }
}
