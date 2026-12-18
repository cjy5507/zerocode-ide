//! An answer's text let out over the time its model leaves between pieces.
//!
//! A model that sends its answer a few hundred characters at a time (Gemini
//! sends a piece every half second or so) had each piece drawn whole on the
//! frame it came, then nothing until the next: the answer jumped a paragraph
//! at a time over a still screen (t-165470). Text held here comes out a few
//! words a frame, spread over the gap the model has been leaving between its
//! pieces, so the next piece comes as the last one's words run out. A model
//! that streams small pieces close together (Claude, GPT) never leaves a gap
//! that long, and its pieces are drawn as they come, as before.
//!
//! The unit is the AI SDK's `smoothStream` word (`/\S+\s+/`); as in codex's
//! catch-up the wait has a ceiling ([`LONGEST_WAIT`]), and once the answer has
//! ended what is held is out within [`END_WAIT`].

use std::time::{Duration, Instant};

use unicode_width::UnicodeWidthChar;

/// Pieces that come closer together than this are drawn as they come: the
/// stream moves every few frames on its own.
const STEADY_GAP: Duration = Duration::from_millis(100);
/// The longest gap taken for the model's: all the text held is out within it
/// of the newest piece's coming — a later piece moves the time the words of
/// the earlier ones are due. A pause longer than this — a call that ran, the
/// wait for the first token — is not the model's gap.
const LONGEST_WAIT: Duration = Duration::from_secs(1);
/// Once the answer has ended, what is still held is out within this.
pub(super) const END_WAIT: Duration = Duration::from_millis(250);

/// Now, for letting an answer's words out and for how long a thinking block
/// took: the real clock, or the instant a test set ([`set_test_now`]) — so a
/// test of the pacing or of a block's time goes by the instants it hands
/// over, not by how much real time a machine lets pass between two calls
/// (t-166830, t-167039).
pub(super) fn now() -> Instant {
    #[cfg(test)]
    if let Some(now) = TEST_NOW.with(std::cell::Cell::get) {
        return now;
    }
    Instant::now()
}

#[cfg(test)]
thread_local! {
    /// The instant [`now`] answers in this test's thread, once it set one.
    static TEST_NOW: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
}

/// Sets the instant [`now`] answers in this test's thread.
#[cfg(test)]
pub(super) fn set_test_now(now: Instant) {
    TEST_NOW.with(|cell| cell.set(Some(now)));
}

/// The answer text that came and is not drawn yet.
#[derive(Debug)]
pub struct Reveal {
    held: String,
    /// The first byte not yet drawn. A frame borrows its words without
    /// copying the rest of a large response into a fresh string.
    shown: usize,
    /// When the last piece came.
    last_piece: Option<Instant>,
    /// The gap the model has been leaving between its pieces.
    gap: Option<Duration>,
    /// When the held text is all out.
    due: Instant,
    /// When text last came out, or the held text began.
    last_out: Instant,
    /// [`LONGEST_WAIT`], or nothing for a screen that draws every piece whole.
    longest: Duration,
}

impl Reveal {
    #[must_use]
    pub fn new(now: Instant) -> Self {
        Self { held: String::new(), shown: 0, last_piece: None, gap: None, due: now, last_out: now, longest: LONGEST_WAIT }
    }

    /// One that draws every piece as it comes — the screen the tests drive,
    /// where a slow machine must not turn a quick piece into a held one.
    #[cfg(test)]
    #[must_use]
    pub fn whole(now: Instant) -> Self {
        Self { longest: Duration::ZERO, ..Self::new(now) }
    }

    /// One whose model has been leaving `gap` between pieces, the last of
    /// them `gap` before `now`.
    #[cfg(test)]
    #[must_use]
    pub fn after_gap(gap: Duration, now: Instant) -> Self {
        let last = now.checked_sub(gap).unwrap_or(now);
        Self { last_piece: Some(last), gap: Some(gap), ..Self::new(last) }
    }

    /// A piece came. It is due over the gap the model has been leaving, and
    /// a piece that comes with the one before it (the same read) shares its
    /// time.
    pub fn push(&mut self, text: &str, now: Instant) {
        if text.is_empty() {
            return;
        }
        if let Some(last) = self.last_piece.replace(now) {
            let gap = now.saturating_duration_since(last);
            if gap <= self.longest {
                self.gap = Some(gap);
            }
        }
        if !self.holds() {
            self.held.clear();
            self.shown = 0;
            self.due = now;
            self.last_out = now;
        } else if self.shown > self.held.len() / 2 {
            self.held.drain(..self.shown);
            self.shown = 0;
        }
        self.held.push_str(text);
        let spread = self.gap.filter(|gap| *gap >= STEADY_GAP).unwrap_or_default();
        self.due = self.due.max(now + spread);
    }

    /// What is due by `now`, in whole words: the held text's share of the
    /// time since text last came out, at least one word.
    pub fn take(&mut self, now: Instant) -> &str {
        let held = &self.held[self.shown..];
        if held.is_empty() {
            return "";
        }
        let end = if now >= self.due {
            held.len()
        } else {
            let gone = now.saturating_duration_since(self.last_out).as_nanos();
            if gone == 0 {
                return "";
            }
            let left = self.due.saturating_duration_since(self.last_out).as_nanos();
            let share = (held.len() as u128 * gone).div_ceil(left);
            word_end(held, usize::try_from(share).unwrap_or(usize::MAX))
        };
        self.last_out = now;
        self.shown += end;
        &held[..end]
    }

    /// The answer has ended: what is held is out within [`END_WAIT`].
    pub fn hurry(&mut self, now: Instant) {
        self.due = self.due.min(now + END_WAIT);
    }

    /// All that is held, now — the text closes, or something is said after it.
    pub fn flush(&mut self) -> String {
        let mut rest = std::mem::take(&mut self.held);
        rest.drain(..std::mem::take(&mut self.shown));
        rest
    }

    #[must_use]
    pub fn holds(&self) -> bool {
        self.shown < self.held.len()
    }
}

/// The end of the word that byte `at` falls in: after the space that closes
/// it, or after a wide character, a word of its own — or the text's end.
fn word_end(text: &str, at: usize) -> usize {
    text.char_indices()
        .map(|(index, ch)| (index + ch.len_utf8(), ch))
        .find(|&(end, ch)| end >= at && (ch.is_whitespace() || ch.width() == Some(2)))
        .map_or(text.len(), |(end, _)| end)
}

#[cfg(test)]
mod tests {
    use super::{word_end, Reveal, END_WAIT, LONGEST_WAIT};
    use std::time::{Duration, Instant};

    const FRAME: Duration = Duration::from_millis(32);

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// A Gemini-like stream: fifty words every 600 ms, a frame every 32 ms.
    /// The first piece is drawn whole (no gap is known yet); after it no
    /// frame draws more than a few words, and no word waits past the frame
    /// after the next piece comes.
    #[test]
    fn big_pieces_come_out_a_few_words_a_frame_and_run_out_by_the_next() {
        use std::fmt::Write as _;
        let start = Instant::now();
        let mut reveal = Reveal::new(start);
        let piece = |n: u32| {
            (0..50).fold(String::new(), |mut piece, word| {
                let _ = write!(piece, "p{n}w{word:02} ");
                piece
            })
        };
        let mut came = std::collections::HashMap::new();
        let (mut most, mut longest, mut frames_with_words) = (0, Duration::ZERO, 0);
        for tick in 0..=(6 * 600 / 8) {
            let now = start + ms(8) * tick;
            if tick % 75 == 0 && tick / 75 < 6 {
                let n = tick / 75;
                came.insert(n, now);
                reveal.push(&piece(n), now);
            }
            if tick % 4 == 0 || tick % 75 == 0 {
                let out = reveal.take(now);
                let words: Vec<&str> = out.split_whitespace().collect();
                if words.first().is_some_and(|word| !word.starts_with("p0")) {
                    most = most.max(words.len());
                    frames_with_words += 1;
                }
                for word in words {
                    let n: u32 = word[1..word.find('w').unwrap()].parse().unwrap();
                    longest = longest.max(now - came[&n]);
                }
            }
        }
        assert!(most <= 5, "at most {most} words a frame");
        assert!(frames_with_words >= 5 * 15, "five pieces over {frames_with_words} frames");
        assert!(longest <= ms(600) + FRAME, "a word waited {longest:?}");
    }

    #[test]
    fn new_text_during_a_partial_draw_and_a_flush_preserve_every_word() {
        let start = Instant::now();
        let mut reveal = Reveal::after_gap(ms(600), start);
        let first = "한글 테스트 one two three four five";
        reveal.push(first, start);
        let mut drawn = reveal.take(start + ms(440)).to_owned();
        assert!(reveal.holds());
        reveal.push(" six", start + ms(480));
        drawn.push_str(reveal.take(start + ms(520)));
        drawn.push_str(&reveal.flush());
        assert_eq!(drawn, format!("{first} six"));
        assert!(!reveal.holds());
        assert!(reveal.flush().is_empty());
    }

    /// A Claude-like stream: two words every 24 ms, each drawn as it comes.
    #[test]
    fn small_pieces_close_together_are_drawn_as_they_come() {
        let start = Instant::now();
        let mut reveal = Reveal::new(start);
        for n in 0..40u32 {
            let came = start + ms(24) * n;
            reveal.push(&format!("a{n} b{n} "), came);
            assert_eq!(reveal.take(came), format!("a{n} b{n} "));
            assert!(!reveal.holds());
        }
    }

    /// A call that ran for seconds is not the model's gap: the piece after
    /// it is spread over the gap the pieces before it left.
    #[test]
    fn a_pause_does_not_count_as_the_gap() {
        let start = Instant::now();
        let mut reveal = Reveal::after_gap(ms(400), start);
        let came = start + ms(5_000);
        reveal.push("one two three four five six seven eight ", came);
        let half = reveal.take(came + ms(200)).split_whitespace().count();
        assert!((3..=6).contains(&half) && reveal.holds(), "{half} words by half the gap");
        assert!(!reveal.take(came + ms(400)).is_empty());
        assert!(!reveal.holds(), "all out by the gap");
    }

    /// Two pieces of one read: the second shares the first one's time.
    #[test]
    fn a_piece_in_the_same_read_shares_the_time_of_the_one_before() {
        let start = Instant::now();
        let mut reveal = Reveal::after_gap(ms(600), start);
        reveal.push("a b c d ", start);
        reveal.push("e f g h ", start + ms(1));
        assert!(reveal.take(start + ms(300)).split_whitespace().count() <= 5);
        assert!(!reveal.take(start + ms(600)).is_empty());
        assert!(!reveal.holds(), "all out on the first piece's time");
    }

    /// No word waits longer than the ceiling, however long the gap.
    #[test]
    fn no_word_waits_longer_than_the_ceiling() {
        let start = Instant::now();
        let mut reveal = Reveal::after_gap(LONGEST_WAIT, start);
        reveal.push("x y z ", start);
        assert!(reveal.holds());
        reveal.take(start + LONGEST_WAIT);
        assert!(!reveal.holds());
    }

    /// The answer ended: what is held is out within the end's wait.
    #[test]
    fn the_end_brings_the_held_words_within_its_wait() {
        let start = Instant::now();
        let mut reveal = Reveal::after_gap(ms(900), start);
        reveal.push("one two three four ", start);
        reveal.hurry(start);
        reveal.take(start + END_WAIT);
        assert!(!reveal.holds());
    }

    #[test]
    fn the_whole_reveal_never_holds() {
        let start = Instant::now();
        let mut reveal = Reveal::whole(start);
        reveal.push("one ", start + ms(1));
        reveal.push("two three ", start + ms(700));
        assert_eq!(reveal.take(start + ms(700)), "one two three ");
    }

    #[test]
    fn words_end_after_their_space_and_a_wide_character_is_a_word() {
        assert_eq!(word_end("alpha beta", 1), "alpha ".len());
        assert_eq!(word_end("alpha beta", 6), "alpha ".len());
        assert_eq!(word_end("alpha beta", 7), "alpha beta".len());
        assert_eq!(word_end("안녕하세요", 1), "안".len());
        assert_eq!(word_end("안녕하세요", 4), "안녕".len());
        assert_eq!(word_end("line\nnext", 2), "line\n".len());
    }
}
