//! One rest for a whole judgment provider (t-200652).
//!
//! A provider that answers `429` with the time its quota is back has said it
//! to everything that asks it, not to the seat that happened to ask. The
//! window and zo keep that time in one file in the provider's evidence
//! folder: read before a seat sends, written when an answer names a wait, so
//! no seat of either program asks again until it has passed.
//!
//! A seat a person is waiting on, one of [`WALK_USES`], is not held. It sends
//! through the rest, and what the provider answers renews the rest or ends it,
//! so a provider that has recovered is found by the one seat that cannot wait.

use std::fs;
use std::io;
use std::path::Path;

use super::{JevUse, WALK_USES};
use crate::atomic_file::write_atomically;

/// The file's name, in the folder the provider's ledgers and the day's count
/// live in.
pub const FILE: &str = "rest-until";

/// The most one wait holds the seats, in milliseconds. A header that names
/// more is kept as this, and a file that names a moment further off than this
/// was not written by [`ask_to_wait`].
pub const LONGEST_MS: i64 = 24 * 60 * 60 * 1000;

/// The moment `file` holds, in Unix milliseconds, while it is still ahead.
fn standing(file: &Path, now_ms: i64) -> Option<i64> {
    let until = fs::read_to_string(file).ok()?.trim().parse::<i64>().ok()?;
    (until > now_ms && until <= now_ms.saturating_add(LONGEST_MS)).then_some(until)
}

/// Until when `seat` may not ask, in Unix milliseconds: `None` when no rest
/// stands, when the one in `file` has passed or does not read, and for a seat
/// of the walk.
#[must_use]
pub fn held_until(file: &Path, seat: &JevUse, now_ms: i64) -> Option<i64> {
    if WALK_USES.iter().any(|walk| walk.id == seat.id) {
        return None;
    }
    standing(file, now_ms)
}

/// Note that the provider asked for `wait_ms` of quiet from `now_ms`. A rest
/// already standing that reaches further is left as it is.
///
/// # Errors
/// The folder could not be created or the file replaced; the seats then ask as
/// they did before.
pub fn ask_to_wait(file: &Path, now_ms: i64, wait_ms: u64) -> io::Result<()> {
    let wait = i64::try_from(wait_ms).map_or(LONGEST_MS, |wait| wait.min(LONGEST_MS));
    let until = now_ms.saturating_add(wait);
    if standing(file, now_ms).is_some_and(|held| held >= until) {
        return Ok(());
    }
    if let Some(folder) = file.parent() {
        fs::create_dir_all(folder)?;
    }
    write_atomically(file, until.to_string().as_bytes())
}

/// End the rest: the provider answered. A file that is not there is ended
/// already.
///
/// # Errors
/// The file exists and could not be removed.
pub fn clear(file: &Path) -> io::Result<()> {
    match fs::remove_file(file) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// What one finished request says of the provider: an answer ends the rest, a
/// refusal that named a wait (`wait_ms`) holds the seats for it, and any other
/// failure says nothing.
///
/// # Errors
/// As [`clear`] and [`ask_to_wait`].
pub fn note(file: &Path, now_ms: i64, answered: bool, wait_ms: Option<u64>) -> io::Result<()> {
    match (answered, wait_ms) {
        (true, _) => clear(file),
        (false, Some(wait_ms)) => ask_to_wait(file, now_ms, wait_ms),
        (false, None) => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jev::{BROWSER, COMMAND_GUARD, DESKTOP, STALL};

    const NOW: i64 = 1_800_000_000_000;
    const MINUTE: u64 = 60_000;

    fn rest_in(dir: &tempfile::TempDir) -> std::path::PathBuf {
        dir.path().join("providers").join("acme").join(FILE)
    }

    /// A provider's wait holds every seat but the walk's until it has passed,
    /// and not a moment after.
    #[test]
    fn a_wait_the_provider_named_holds_every_seat_but_the_walks_until_it_has_passed() {
        let dir = tempfile::tempdir().expect("a folder");
        let file = rest_in(&dir);
        assert_eq!(
            held_until(&file, &COMMAND_GUARD, NOW),
            None,
            "nothing is written yet"
        );

        ask_to_wait(&file, NOW, 2 * MINUTE).expect("a rest is written");
        let until = NOW + 2 * 60_000;
        assert_eq!(held_until(&file, &COMMAND_GUARD, NOW), Some(until));
        assert_eq!(held_until(&file, &STALL, NOW + 60_000), Some(until));
        assert_eq!(
            held_until(&file, &COMMAND_GUARD, until),
            None,
            "it ends at its moment"
        );
        for walk in WALK_USES {
            assert_eq!(
                held_until(&file, walk, NOW),
                None,
                "{} is waited on",
                walk.id
            );
        }
        assert!(WALK_USES.iter().any(|walk| walk.id == BROWSER.id));
        assert!(WALK_USES.iter().any(|walk| walk.id == DESKTOP.id));
    }

    /// Two answers that name waits leave the one that reaches further, in
    /// whichever order they came back.
    #[test]
    fn a_wait_that_reaches_further_stands_over_one_that_ends_sooner() {
        let dir = tempfile::tempdir().expect("a folder");
        let file = rest_in(&dir);
        ask_to_wait(&file, NOW, 10 * MINUTE).expect("the long wait");
        ask_to_wait(&file, NOW + 1, MINUTE).expect("the short wait");
        assert_eq!(held_until(&file, &STALL, NOW), Some(NOW + 600_000));
        ask_to_wait(&file, NOW + 2, 20 * MINUTE).expect("a longer wait");
        assert_eq!(held_until(&file, &STALL, NOW), Some(NOW + 2 + 1_200_000));
    }

    /// No answer holds the seats for more than a day, whatever it names.
    #[test]
    fn a_wait_is_kept_to_a_day() {
        let dir = tempfile::tempdir().expect("a folder");
        let file = rest_in(&dir);
        ask_to_wait(&file, NOW, 40 * 24 * 60 * MINUTE).expect("a very long wait");
        assert_eq!(held_until(&file, &STALL, NOW), Some(NOW + LONGEST_MS));
        ask_to_wait(&file, NOW, u64::MAX).expect("a wait too large to count");
        assert_eq!(held_until(&file, &STALL, NOW), Some(NOW + LONGEST_MS));
    }

    /// A file that is missing, empty, not a number, a moment already past, or
    /// further off than a day holds nothing.
    #[test]
    fn a_file_that_is_missing_garbled_past_or_further_off_than_a_day_holds_nothing() {
        let dir = tempfile::tempdir().expect("a folder");
        let file = rest_in(&dir);
        assert_eq!(held_until(&file, &STALL, NOW), None, "missing");
        std::fs::create_dir_all(file.parent().expect("its folder")).expect("the folder");
        let ahead = (NOW + 60_000).to_string();
        let beyond = (NOW + LONGEST_MS + 1).to_string();
        for (text, held) in [
            ("", None),
            ("soon", None),
            ("-5", None),
            ("1.5e12", None),
            ("{\"until\": 1}", None),
            ("1700000000000", None),
            (beyond.as_str(), None),
            (ahead.as_str(), Some(NOW + 60_000)),
            (format!(" {ahead}\n").as_str(), Some(NOW + 60_000)),
        ] {
            std::fs::write(&file, text).expect("the file");
            assert_eq!(held_until(&file, &STALL, NOW), held, "{text:?}");
        }
    }

    /// A file that cannot hold a wait is replaced by the next one that names one.
    #[test]
    fn a_wait_replaces_a_file_that_held_nothing() {
        let dir = tempfile::tempdir().expect("a folder");
        let file = rest_in(&dir);
        std::fs::create_dir_all(file.parent().expect("its folder")).expect("the folder");
        std::fs::write(&file, "soon").expect("a garbled file");
        ask_to_wait(&file, NOW, MINUTE).expect("a wait");
        assert_eq!(held_until(&file, &STALL, NOW), Some(NOW + 60_000));
    }

    /// An answer ends the rest, a missing file is ended already, and
    /// [`note`] reads a finished request the same way: a wait holds, an answer
    /// ends, any other failure leaves it as it was.
    #[test]
    fn an_answer_ends_the_rest_and_a_failure_that_named_no_wait_changes_nothing() {
        let dir = tempfile::tempdir().expect("a folder");
        let file = rest_in(&dir);
        clear(&file).expect("a file that is not there is ended already");

        note(&file, NOW, false, Some(MINUTE)).expect("a wait");
        assert_eq!(held_until(&file, &STALL, NOW), Some(NOW + 60_000));
        note(&file, NOW, false, None).expect("a failure that named no wait");
        assert_eq!(
            held_until(&file, &STALL, NOW),
            Some(NOW + 60_000),
            "left as it was"
        );
        note(&file, NOW, true, Some(MINUTE)).expect("an answer");
        assert_eq!(
            held_until(&file, &STALL, NOW),
            None,
            "an answer ends the rest"
        );
        assert!(!file.exists());
    }
}
