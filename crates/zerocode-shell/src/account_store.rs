//! What the saved logins of every provider have in common on disk: the files
//! that list them and say which one is in use, one folder a login, and a name
//! for the next one. What a row holds is each provider's own (`accounts.rs`,
//! `codex_accounts.rs`, `antigravity_accounts.rs`).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use serde::{Serialize, de::DeserializeOwned};

/// What `file` holds; one that is not there holds nothing yet.
pub(crate) fn read<T: DeserializeOwned + Default>(file: &Path) -> T {
    std::fs::read_to_string(file)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// Make `file` hold `held`, whole or not at all: a list cut short reads as no
/// saved login, and the next one added would be all that is left of it.
pub(crate) fn write(file: &Path, held: &impl Serialize) -> Result<(), String> {
    let text = serde_json::to_string_pretty(held).map_err(|error| error.to_string())?;
    write_private(file, &text)
}

/// Refuses a login that is a row already. It names nobody: a refusal is said in
/// a notice, and a login's address stands only in its own row.
pub(crate) const ALREADY_ADDED: &str = "이미 추가된 계정입니다";

/// The folder beside a login's own where signing in again lands, until it is
/// known whose login came.
pub(crate) const PENDING_LOGIN_DIR: &str = "pending-login";

/// Take a file away, one that is not there being as good: `what` (with its
/// particle) names it in the refusal when the disk will not let it go.
pub(crate) fn remove_if_present(file: &Path, what: &str) -> Result<(), String> {
    match std::fs::remove_file(file) {
        Err(why) if why.kind() != std::io::ErrorKind::NotFound => {
            Err(format!("{what} 지우지 못했습니다: {why}"))
        }
        _ => Ok(()),
    }
}

/// Write a file only its owner can read, and the folders on the way to it.
///
/// Through `durable_file`, which already carries the platform difference this
/// would otherwise have to invent: `0600` is a unix answer and Windows has its
/// own.
pub(crate) fn write_private(file: &Path, text: &str) -> Result<(), String> {
    crate::durable_file::replace_bytes(file, text.as_bytes())
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// The folder of the login called `id` under `root`. Guarded even though the
/// ids are ours: the id reaches a filesystem path, and a value that only
/// happens to be safe today is not a check.
pub(crate) fn folder(root: &Path, id: &str) -> Option<PathBuf> {
    let safe = !id.is_empty()
        && id.len() <= 64
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    safe.then(|| root.join(id))
}

/// An id from the clock plus a counter, so two adds in one millisecond cannot
/// collide, after the provider's own letter. No randomness: this crate has none,
/// and a monotonic suffix is enough for a list a person edits by hand.
pub(crate) fn new_id(letter: char, now: i64) -> String {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let seq = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("{letter}{now}-{seq}")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whoever holds the list open while it is written keeps the list they
    /// opened: a new one takes its name, and the old one is never cut short.
    #[cfg(unix)]
    #[test]
    fn a_list_is_replaced_whole_and_is_its_owners_alone() {
        use std::io::Read as _;
        use std::os::unix::fs::PermissionsExt as _;

        let root = tempfile::tempdir().expect("no temp dir");
        let file = root.path().join("config").join("list.json");
        write(&file, &["one"]).expect("first list");
        let mut held = std::fs::File::open(&file).expect("open the first list");
        write(&file, &["one", "two"]).expect("second list");

        let mut before = String::new();
        held.read_to_string(&mut before)
            .expect("read the first list");
        assert_eq!(
            serde_json::from_str::<Vec<String>>(&before).ok(),
            Some(vec!["one".to_string()])
        );
        assert_eq!(read::<Vec<String>>(&file), ["one", "two"]);
        let mode = std::fs::metadata(&file).expect("the list").permissions();
        assert_eq!(mode.mode() & 0o777, 0o600);
    }
}
