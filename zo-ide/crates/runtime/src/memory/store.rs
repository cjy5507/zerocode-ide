//! Filesystem-backed persistent memory store and crash-safe write journal for
//! manual `MemoryWrite` entries.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[cfg(unix)]
use crate::secure_fs::RetainedDir;

pub(crate) const MEMORY_STORE_LOCK_FILE: &str = ".memory-store.lock";
const MEMORY_WRITE_JOURNAL_FILE: &str = ".memory-write-journal.json";
const MEMORY_STORE_LOCK_RETRY_COUNT: usize = 40;
const MEMORY_STORE_LOCK_RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(10);
static MEMORY_STORE_PROCESS_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Whether `slug` is safe as a `<slug>.md` file stem under a memory store.
#[must_use]
pub fn is_safe_memory_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug != "MEMORY"
        && slug
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

/// Errors from persistent memory store operations.
#[derive(Debug, thiserror::Error)]
pub enum MemoryStoreError {
    #[error("memory store IO error: {0}")]
    Io(#[from] std::io::Error),
    /// A machine-local write named a slug the durable global store already
    /// holds. The overlay is read after the durable store and wins
    /// (`memory::paths::global_memory_read_roots`), so the entry would hide the
    /// global one on this machine; the write is refused rather than shadowing
    /// durable knowledge.
    #[error("local memory `{slug}` cannot modify the read-only global entry with the same slug")]
    ScopeConflict { slug: String },
}

fn io_error(message: impl Into<String>) -> MemoryStoreError {
    MemoryStoreError::Io(std::io::Error::other(message.into()))
}

/// Whether a memory write created a new entry, updated one, or found everything
/// already in place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteOutcome {
    Created,
    Updated,
    /// The entry and its index pointer already hold these bytes — nothing was
    /// written (avoiding redundant mtime churn on repeated saves).
    Unchanged,
}

impl WriteOutcome {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Updated => "updated",
            Self::Unchanged => "unchanged",
        }
    }
}

/// A fully-resolved memory write request persisted verbatim by [`write_hand_written_memory_entry`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryWriteRequest {
    pub slug: String,
    pub summary: String,
    pub body: String,
}

/// Read-only view of a filesystem memory store (`MEMORY.md` slug index).
#[derive(Debug, Clone)]
pub struct FsMemoryStore {
    memory_dir: PathBuf,
}

impl FsMemoryStore {
    /// Store rooted at the global per-project memory directory for `cwd`.
    #[must_use]
    pub fn at_cwd(cwd: &Path) -> Self {
        Self {
            memory_dir: crate::memory::paths::memory_write_dir(cwd, false),
        }
    }

    /// Store rooted at the local project overlay (`memory.local/`) for `cwd`.
    #[must_use]
    pub fn local_at_cwd(cwd: &Path) -> Self {
        Self {
            memory_dir: crate::memory::paths::memory_write_dir(cwd, true),
        }
    }

    /// Slugs indexed in this store (plus its read-only global sibling when local).
    #[must_use]
    pub fn existing_slugs(&self) -> Vec<String> {
        let mut slugs = optional_memory_file(
            &self.memory_dir,
            Path::new(crate::memory::paths::MEMORY_INDEX_FILE),
        )
        .ok()
        .flatten()
        .map_or_else(Vec::new, |contents| {
            contents.lines().filter_map(parse_index_slug).collect()
        });
        if let Some(global_dir) = self.read_only_global_dir() {
            if let Ok(Some(contents)) = optional_memory_file(
                &global_dir,
                Path::new(crate::memory::paths::MEMORY_INDEX_FILE),
            ) {
                slugs.extend(contents.lines().filter_map(parse_index_slug));
            }
        }
        slugs.sort();
        slugs.dedup();
        slugs
    }

    /// The durable sibling of a local overlay, if this store is local.
    fn read_only_global_dir(&self) -> Option<PathBuf> {
        (self.memory_dir.file_name()? == crate::memory::paths::MEMORY_LOCAL_STORE).then(|| {
            self.memory_dir
                .parent()
                .map(|parent| parent.join(crate::memory::paths::MEMORY_STORE))
        })?
    }
}

/// Shared lock for writers of one memory store directory.
pub struct MemoryStoreLock {
    _process: std::sync::MutexGuard<'static, ()>,
    _file: crate::secure_fs::ExclusiveFileLock,
    #[cfg(unix)]
    dir: RetainedDir,
}

fn acquire_memory_store_lock(memory_dir: &Path) -> Result<MemoryStoreLock, MemoryStoreError> {
    acquire_memory_store_lock_with_retry(
        memory_dir,
        MEMORY_STORE_LOCK_RETRY_COUNT,
        MEMORY_STORE_LOCK_RETRY_DELAY,
        || {},
        |_| {},
    )
}

fn acquire_memory_store_lock_with_retry<P, F>(
    memory_dir: &Path,
    retry_count: usize,
    retry_delay: std::time::Duration,
    mut on_process_contention: P,
    mut on_file_contention: F,
) -> Result<MemoryStoreLock, MemoryStoreError>
where
    P: FnMut(),
    F: FnMut(usize),
{
    let process = match MEMORY_STORE_PROCESS_LOCK.try_lock() {
        Ok(process) => process,
        Err(std::sync::TryLockError::Poisoned(error)) => error.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => {
            on_process_contention();
            MEMORY_STORE_PROCESS_LOCK
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        }
    };
    let parent = memory_dir
        .parent()
        .ok_or_else(|| io_error("memory store has no parent directory"))?;
    fs::create_dir_all(parent)?;
    let name = memory_dir
        .file_name()
        .ok_or_else(|| io_error("memory store has no directory name"))?;
    crate::secure_fs::ensure_private_dir(parent, Path::new(name))?;
    crate::secure_fs::sync_parent_directory(parent, Path::new(name))?;
    #[cfg(unix)]
    let dir = RetainedDir::open(memory_dir)?;

    for attempt in 0..=retry_count {
        #[cfg(unix)]
        let acquired = dir.try_lock_owner_only(Path::new(MEMORY_STORE_LOCK_FILE))?;
        #[cfg(not(unix))]
        let acquired = crate::secure_fs::try_lock_owner_only(
            memory_dir,
            Path::new(MEMORY_STORE_LOCK_FILE),
        )?;
        if let Some(file) = acquired {
            return Ok(MemoryStoreLock {
                _process: process,
                _file: file,
                #[cfg(unix)]
                dir,
            });
        }
        on_file_contention(attempt);
        if attempt < retry_count {
            std::thread::sleep(retry_delay);
        }
    }
    Err(MemoryStoreError::Io(std::io::Error::new(
        std::io::ErrorKind::WouldBlock,
        format!(
            "memory store lock acquisition timed out after {} attempts",
            retry_count.saturating_add(1)
        ),
    )))
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum MemoryWriteJournalState {
    Prepared,
    Committed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct MemoryWriteJournal {
    state: MemoryWriteJournalState,
    slug: String,
    entry_before: Option<String>,
    index_before: Option<String>,
}

fn optional_memory_file(
    memory_dir: &Path,
    relative: &Path,
) -> Result<Option<String>, MemoryStoreError> {
    match crate::secure_fs::read_to_string_no_symlink(memory_dir, relative) {
        Ok(contents) => Ok(Some(contents)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(MemoryStoreError::Io(error)),
    }
}

#[cfg(any(not(unix), test))]
fn remove_optional_memory_file(
    memory_dir: &Path,
    relative: &Path,
) -> Result<(), MemoryStoreError> {
    match crate::secure_fs::remove_file_no_symlink(memory_dir, relative) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(MemoryStoreError::Io(error)),
    }
}

#[cfg(unix)]
fn optional_memory_file_retained(
    memory: &RetainedDir,
    relative: &Path,
) -> Result<Option<String>, MemoryStoreError> {
    match memory.open_regular_file(relative) {
        Ok(mut file) => file.read_to_string().map(Some).map_err(MemoryStoreError::Io),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(MemoryStoreError::Io(error)),
    }
}

#[cfg(unix)]
fn remove_optional_memory_file_retained(
    memory: &RetainedDir,
    relative: &Path,
) -> Result<(), MemoryStoreError> {
    match memory.remove_regular_file(relative) {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(MemoryStoreError::Io(error)),
    }
}

#[cfg(unix)]
fn restore_memory_file_retained(
    memory: &RetainedDir,
    relative: &Path,
    before: Option<&str>,
) -> Result<(), MemoryStoreError> {
    match before {
        Some(contents) => crate::secure_fs::write_atomic_owner_only_retained(
            memory,
            relative,
            contents.as_bytes(),
        )
        .map_err(MemoryStoreError::Io),
        None => remove_optional_memory_file_retained(memory, relative),
    }
}

#[cfg(any(not(unix), test))]
fn restore_memory_file(
    memory_dir: &Path,
    relative: &Path,
    before: Option<&str>,
) -> Result<(), MemoryStoreError> {
    match before {
        Some(contents) => crate::secure_fs::write_atomic_owner_only(
            memory_dir,
            relative,
            contents.as_bytes(),
        )
        .map_err(MemoryStoreError::Io),
        None => remove_optional_memory_file(memory_dir, relative),
    }
}

fn journal_path() -> &'static Path {
    Path::new(MEMORY_WRITE_JOURNAL_FILE)
}

#[cfg(any(not(unix), test))]
fn write_memory_journal(
    memory_dir: &Path,
    journal: &MemoryWriteJournal,
) -> Result<(), MemoryStoreError> {
    let contents = serde_json::to_vec(journal)
        .map_err(|error| MemoryStoreError::Io(std::io::Error::other(error)))?;
    crate::secure_fs::write_atomic_owner_only(memory_dir, journal_path(), &contents)
        .and_then(|()| crate::secure_fs::sync_parent_directory(memory_dir, journal_path()))
        .map_err(MemoryStoreError::Io)
}

#[cfg(any(not(unix), test))]
fn remove_memory_journal(memory_dir: &Path) -> Result<(), MemoryStoreError> {
    crate::secure_fs::remove_file_no_symlink(memory_dir, journal_path())
        .and_then(|()| crate::secure_fs::sync_parent_directory(memory_dir, journal_path()))
        .map_err(MemoryStoreError::Io)
}

#[cfg(any(not(unix), test))]
fn recover_memory_write_journal(memory_dir: &Path) -> Result<(), MemoryStoreError> {
    let Some(contents) = optional_memory_file(memory_dir, journal_path())? else {
        return Ok(());
    };
    let journal: MemoryWriteJournal = serde_json::from_str(&contents)
        .map_err(|error| io_error(format!("memory write journal is invalid: {error}")))?;
    if !is_safe_memory_slug(&journal.slug) {
        return Err(io_error("memory write journal has an unsafe slug"));
    }
    if journal.state == MemoryWriteJournalState::Prepared {
        let entry = PathBuf::from(format!("{}.md", journal.slug));
        restore_memory_file(memory_dir, &entry, journal.entry_before.as_deref())?;
        restore_memory_file(
            memory_dir,
            Path::new(crate::memory::paths::MEMORY_INDEX_FILE),
            journal.index_before.as_deref(),
        )?;
    }
    remove_memory_journal(memory_dir)
}

#[cfg(unix)]
fn write_memory_journal_retained(
    memory: &RetainedDir,
    journal: &MemoryWriteJournal,
) -> Result<(), MemoryStoreError> {
    let contents = serde_json::to_vec(journal)
        .map_err(|error| MemoryStoreError::Io(std::io::Error::other(error)))?;
    crate::secure_fs::write_atomic_owner_only_retained(memory, journal_path(), &contents)
        .map_err(MemoryStoreError::Io)
}

#[cfg(unix)]
fn remove_memory_journal_retained(memory: &RetainedDir) -> Result<(), MemoryStoreError> {
    remove_optional_memory_file_retained(memory, journal_path())
}

#[cfg(unix)]
fn recover_memory_write_journal_retained(memory: &RetainedDir) -> Result<(), MemoryStoreError> {
    let Some(contents) = optional_memory_file_retained(memory, journal_path())? else {
        return Ok(());
    };
    let journal: MemoryWriteJournal = serde_json::from_str(&contents)
        .map_err(|error| io_error(format!("memory write journal is invalid: {error}")))?;
    if !is_safe_memory_slug(&journal.slug) {
        return Err(io_error("memory write journal has an unsafe slug"));
    }
    if journal.state == MemoryWriteJournalState::Prepared {
        let entry = PathBuf::from(format!("{}.md", journal.slug));
        restore_memory_file_retained(memory, &entry, journal.entry_before.as_deref())?;
        restore_memory_file_retained(
            memory,
            Path::new(crate::memory::paths::MEMORY_INDEX_FILE),
            journal.index_before.as_deref(),
        )?;
    }
    remove_memory_journal_retained(memory)
}

fn default_memory_index_lines() -> Vec<String> {
    vec![
        "# Zo — Persistent Memory Index".to_string(),
        String::new(),
        "One pointer line per entry. Read an entry's file only when its summary is relevant to the task at hand.".to_string(),
        String::new(),
    ]
}

fn memory_index_lines(contents: Option<&str>) -> Vec<String> {
    contents.map_or_else(default_memory_index_lines, |contents| {
        contents.lines().map(ToOwned::to_owned).collect()
    })
}

fn memory_index_pointer(slug: &str, summary: &str) -> String {
    format!("- [{slug}]({slug}.md) — {summary}")
}

fn next_memory_index(contents: Option<&str>, slug: &str, summary: &str) -> (String, WriteOutcome) {
    let pointer = memory_index_pointer(slug, summary);
    let mut lines = memory_index_lines(contents);
    let needle = format!("]({slug}.md)");
    let outcome = if let Some(line) = lines.iter_mut().find(|line| line.contains(&needle)) {
        *line = pointer;
        WriteOutcome::Updated
    } else {
        lines.push(pointer);
        WriteOutcome::Created
    };
    (format!("{}\n", lines.join("\n")), outcome)
}

fn memory_write_is_noop(
    entry_before: Option<&str>,
    index_before: Option<&str>,
    slug: &str,
    summary: &str,
    body_on_disk: &str,
) -> bool {
    let entry_settled = entry_before.is_some_and(|before| {
        crate::memory::classification::bodies_equal_ignoring_written_at(before, body_on_disk)
    });
    if !entry_settled {
        return false;
    }
    let pointer = memory_index_pointer(slug, summary);
    memory_index_lines(index_before)
        .iter()
        .any(|line| line == &pointer)
}

#[cfg(not(unix))]
fn write_index_from_contents(
    memory_dir: &Path,
    contents: Option<&str>,
    slug: &str,
    summary: &str,
) -> Result<WriteOutcome, MemoryStoreError> {
    let (next, outcome) = next_memory_index(contents, slug, summary);
    if contents == Some(next.as_str()) {
        return Ok(outcome);
    }
    crate::secure_fs::write_atomic_owner_only(
        memory_dir,
        Path::new(crate::memory::paths::MEMORY_INDEX_FILE),
        next.as_bytes(),
    )
    .map_err(MemoryStoreError::Io)?;
    Ok(outcome)
}

#[cfg(unix)]
fn write_index_from_contents_retained(
    memory: &RetainedDir,
    contents: Option<&str>,
    slug: &str,
    summary: &str,
) -> Result<WriteOutcome, MemoryStoreError> {
    let (next, outcome) = next_memory_index(contents, slug, summary);
    if contents == Some(next.as_str()) {
        return Ok(outcome);
    }
    crate::secure_fs::write_atomic_owner_only_retained(
        memory,
        Path::new(crate::memory::paths::MEMORY_INDEX_FILE),
        next.as_bytes(),
    )
    .map_err(MemoryStoreError::Io)?;
    Ok(outcome)
}

fn write_hand_written_transaction(
    memory_dir: &Path,
    entry: &MemoryWriteRequest,
) -> Result<WriteOutcome, MemoryStoreError> {
    if !is_safe_memory_slug(&entry.slug) {
        return Err(io_error("memory entry has an unsafe slug"));
    }
    let lock = acquire_memory_store_lock(memory_dir)?;
    #[cfg(unix)]
    {
        write_hand_written_transaction_unix(lock, entry)
    }
    #[cfg(not(unix))]
    {
        write_hand_written_transaction_fallback(lock, memory_dir, entry)
    }
}

#[cfg(unix)]
fn write_hand_written_transaction_unix(
    lock: MemoryStoreLock,
    entry: &MemoryWriteRequest,
) -> Result<WriteOutcome, MemoryStoreError> {
    recover_memory_write_journal_retained(&lock.dir)?;

    let entry_relative = PathBuf::from(format!("{}.md", entry.slug));
    let entry_before = match optional_memory_file_retained(&lock.dir, &entry_relative) {
        Ok(entry_before) => entry_before,
        Err(MemoryStoreError::Io(error)) if error.raw_os_error() == Some(nix::libc::ELOOP) => {
            // A manual write may safely replace a leaf symlink atomically.
            // It is not a restorable regular-file preimage and is never followed.
            None
        }
        Err(error) => return Err(error),
    };
    let index_before = optional_memory_file_retained(
        &lock.dir,
        Path::new(crate::memory::paths::MEMORY_INDEX_FILE),
    )?;
    let body_on_disk = format!("{}\n", entry.body);

    if memory_write_is_noop(
        entry_before.as_deref(),
        index_before.as_deref(),
        &entry.slug,
        &entry.summary,
        &body_on_disk,
    ) {
        return Ok(WriteOutcome::Unchanged);
    }

    let mut journal = MemoryWriteJournal {
        state: MemoryWriteJournalState::Prepared,
        slug: entry.slug.clone(),
        entry_before: entry_before.clone(),
        index_before: index_before.clone(),
    };
    write_memory_journal_retained(&lock.dir, &journal)?;

    let write_result: Result<WriteOutcome, MemoryStoreError> = (|| {
        crate::secure_fs::write_atomic_owner_only_retained(
            &lock.dir,
            &entry_relative,
            body_on_disk.as_bytes(),
        )
        .map_err(MemoryStoreError::Io)?;
        write_index_from_contents_retained(
            &lock.dir,
            index_before.as_deref(),
            &entry.slug,
            &entry.summary,
        )
    })();

    let outcome = match write_result {
        Ok(outcome) => outcome,
        Err(error) => match recover_memory_write_journal_retained(&lock.dir) {
            Ok(()) => return Err(error),
            Err(recovery) => {
                return Err(io_error(format!(
                    "memory write failed: {error}; recovery also failed: {recovery}"
                )));
            }
        },
    };
    journal.state = MemoryWriteJournalState::Committed;
    write_memory_journal_retained(&lock.dir, &journal)?;
    remove_memory_journal_retained(&lock.dir)?;
    drop(lock);
    Ok(if entry_before.is_some() {
        WriteOutcome::Updated
    } else {
        outcome
    })
}

#[cfg(not(unix))]
fn write_hand_written_transaction_fallback(
    lock: MemoryStoreLock,
    memory_dir: &Path,
    entry: &MemoryWriteRequest,
) -> Result<WriteOutcome, MemoryStoreError> {
    recover_memory_write_journal(memory_dir)?;
    let entry_relative = PathBuf::from(format!("{}.md", entry.slug));
    let entry_before = optional_memory_file(memory_dir, &entry_relative)?;
    let index_before = optional_memory_file(
        memory_dir,
        Path::new(crate::memory::paths::MEMORY_INDEX_FILE),
    )?;
    let body_on_disk = format!("{}\n", entry.body);

    if memory_write_is_noop(
        entry_before.as_deref(),
        index_before.as_deref(),
        &entry.slug,
        &entry.summary,
        &body_on_disk,
    ) {
        return Ok(WriteOutcome::Unchanged);
    }

    let mut journal = MemoryWriteJournal {
        state: MemoryWriteJournalState::Prepared,
        slug: entry.slug.clone(),
        entry_before: entry_before.clone(),
        index_before: index_before.clone(),
    };
    write_memory_journal(memory_dir, &journal)?;

    let write_result = (|| {
        crate::secure_fs::write_atomic_owner_only(
            memory_dir,
            &entry_relative,
            body_on_disk.as_bytes(),
        )?;
        write_index_from_contents(
            memory_dir,
            index_before.as_deref(),
            &entry.slug,
            &entry.summary,
        )
    })();

    let outcome = match write_result {
        Ok(outcome) => outcome,
        Err(error) => match recover_memory_write_journal(memory_dir) {
            Ok(()) => return Err(error),
            Err(recovery) => {
                return Err(io_error(format!(
                    "memory write failed: {error}; recovery also failed: {recovery}"
                )));
            }
        },
    };
    journal.state = MemoryWriteJournalState::Committed;
    write_memory_journal(memory_dir, &journal)?;
    remove_memory_journal(memory_dir)?;
    drop(lock);
    Ok(if entry_before.is_some() {
        WriteOutcome::Updated
    } else {
        outcome
    })
}

/// Persist a hand-written memory entry through the store lock and crash-recovery
/// journal.
pub fn write_hand_written_memory_entry(
    cwd: &Path,
    local: bool,
    entry: &MemoryWriteRequest,
) -> Result<WriteOutcome, MemoryStoreError> {
    if local && global_memory_has_slug(cwd, &entry.slug) {
        return Err(MemoryStoreError::ScopeConflict {
            slug: entry.slug.clone(),
        });
    }
    let mut entry = entry.clone();
    entry.body = crate::memory::with_memory_scope_metadata(
        &entry.body,
        crate::memory::MemoryScope::from_local(local),
    );
    write_hand_written_transaction(&crate::memory::paths::memory_write_dir(cwd, local), &entry)
}

fn global_memory_has_slug(cwd: &Path, slug: &str) -> bool {
    optional_memory_file(
        &crate::memory::paths::memory_write_dir(cwd, false),
        Path::new(crate::memory::paths::MEMORY_INDEX_FILE),
    )
    .ok()
    .flatten()
    .is_some_and(|contents| {
        contents
            .lines()
            .filter_map(parse_index_slug)
            .any(|known| known == slug)
    })
}

/// Extract the slug from a `- [slug](slug.md) — summary` index pointer line.
fn parse_index_slug(line: &str) -> Option<String> {
    let rest = line.trim().strip_prefix("- [")?;
    let (slug, rest) = rest.split_once("](")?;
    rest.strip_prefix(slug)?.strip_prefix(".md)")?;
    is_safe_memory_slug(slug).then(|| slug.to_string())
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::fs;
    use std::path::Path;

    use super::{
        recover_memory_write_journal, write_hand_written_memory_entry, write_hand_written_transaction,
        write_memory_journal, FsMemoryStore, MemoryWriteJournal, MemoryWriteJournalState,
        MemoryWriteRequest, WriteOutcome, MEMORY_WRITE_JOURNAL_FILE,
    };

    struct ConfigHome(Option<OsString>);
    impl Drop for ConfigHome {
        fn drop(&mut self) {
            match self.0.take() {
                Some(home) => std::env::set_var("ZO_CONFIG_HOME", home),
                None => std::env::remove_var("ZO_CONFIG_HOME"),
            }
        }
    }

    fn with_config_home<T>(home: &Path, action: impl FnOnce() -> T) -> T {
        let _lock = crate::test_env_lock();
        let _guard = ConfigHome(std::env::var_os("ZO_CONFIG_HOME"));
        std::env::set_var("ZO_CONFIG_HOME", home);
        action()
    }

    #[test]
    fn prepared_memory_journal_recovers_entry_and_index_before_next_writer() {
        let tmp = tempfile::tempdir().unwrap();
        let memory_dir = tmp.path().join("memory");
        fs::create_dir(&memory_dir).unwrap();
        fs::write(memory_dir.join("note.md"), "before\n").unwrap();
        fs::write(memory_dir.join("MEMORY.md"), "before index\n").unwrap();
        let journal = MemoryWriteJournal {
            state: MemoryWriteJournalState::Prepared,
            slug: "note".to_string(),
            entry_before: Some("before\n".to_string()),
            index_before: Some("before index\n".to_string()),
        };
        write_memory_journal(&memory_dir, &journal).unwrap();
        fs::write(memory_dir.join("note.md"), "partial\n").unwrap();
        fs::write(memory_dir.join("MEMORY.md"), "partial index\n").unwrap();

        recover_memory_write_journal(&memory_dir).unwrap();

        assert_eq!(fs::read_to_string(memory_dir.join("note.md")).unwrap(), "before\n");
        assert_eq!(
            fs::read_to_string(memory_dir.join("MEMORY.md")).unwrap(),
            "before index\n"
        );
        assert!(!memory_dir.join(MEMORY_WRITE_JOURNAL_FILE).exists());
    }

    #[test]
    fn committed_memory_journal_keeps_entry_and_index_before_cleanup() {
        let tmp = tempfile::tempdir().unwrap();
        let memory_dir = tmp.path().join("memory");
        fs::create_dir(&memory_dir).unwrap();
        fs::write(memory_dir.join("note.md"), "committed\n").unwrap();
        fs::write(memory_dir.join("MEMORY.md"), "committed index\n").unwrap();
        let journal = MemoryWriteJournal {
            state: MemoryWriteJournalState::Committed,
            slug: "note".to_string(),
            entry_before: Some("before\n".to_string()),
            index_before: Some("before index\n".to_string()),
        };
        write_memory_journal(&memory_dir, &journal).unwrap();

        recover_memory_write_journal(&memory_dir).unwrap();

        assert_eq!(
            fs::read_to_string(memory_dir.join("note.md")).unwrap(),
            "committed\n"
        );
        assert_eq!(
            fs::read_to_string(memory_dir.join("MEMORY.md")).unwrap(),
            "committed index\n"
        );
        assert!(!memory_dir.join(MEMORY_WRITE_JOURNAL_FILE).exists());
    }

    #[test]
    fn local_memory_cannot_override_a_read_only_global_slug() {
        let config_home = tempfile::tempdir().unwrap();
        with_config_home(config_home.path(), || {
            let workspace = tempfile::tempdir().unwrap();
            let request = MemoryWriteRequest {
                slug: "durable-constraint".to_string(),
                summary: "global constraint".to_string(),
                body: "keep the global rule\n\n---\n- memory_metadata: v=1;source=hand_written;kind=constraint;protected=true;resolved_task_log=false;written_at=1".to_string(),
            };
            write_hand_written_memory_entry(workspace.path(), false, &request)
                .expect("explicit global write");
            let error = write_hand_written_memory_entry(workspace.path(), true, &request)
                .expect_err("local write must not shadow global knowledge");
            assert!(error.to_string().contains("read-only global"), "{error}");
            assert!(
                !crate::memory::paths::memory_write_dir(workspace.path(), true)
                    .join("durable-constraint.md")
                    .exists()
            );
            assert_eq!(
                FsMemoryStore::local_at_cwd(workspace.path()).existing_slugs(),
                vec!["durable-constraint".to_string()]
            );
        });
    }

    #[test]
    fn re_saving_an_identical_hand_written_entry_writes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let memory_dir = tmp.path().join("memory");
        fs::create_dir_all(&memory_dir).unwrap();
        let request = |written_at: u64| MemoryWriteRequest {
            slug: "user-lesson".to_string(),
            summary: "a lesson the model keeps re-recording".to_string(),
            body: format!(
                "the lesson body\n\n---\n{}",
                crate::memory::MemoryClassification::hand_written(
                    crate::memory::MemoryKind::Gotcha,
                    Some(written_at),
                    None,
                )
                .metadata_line()
            ),
        };

        let first = write_hand_written_transaction(&memory_dir, &request(1_000)).unwrap();
        assert_eq!(first, WriteOutcome::Created);
        let entry_path = memory_dir.join("user-lesson.md");
        let index_path = memory_dir.join("MEMORY.md");
        let entry_before = fs::read_to_string(&entry_path).unwrap();
        let entry_mtime = fs::metadata(&entry_path).unwrap().modified().unwrap();
        let index_mtime = fs::metadata(&index_path).unwrap().modified().unwrap();

        std::thread::sleep(std::time::Duration::from_millis(30));
        let second = write_hand_written_transaction(&memory_dir, &request(2_000)).unwrap();
        assert_eq!(second, WriteOutcome::Unchanged);
        assert_eq!(fs::read_to_string(&entry_path).unwrap(), entry_before);
        assert_eq!(fs::metadata(&entry_path).unwrap().modified().unwrap(), entry_mtime);
        assert_eq!(fs::metadata(&index_path).unwrap().modified().unwrap(), index_mtime);

        let third = write_hand_written_transaction(
            &memory_dir,
            &MemoryWriteRequest {
                slug: "user-lesson".to_string(),
                summary: "a lesson the model keeps re-recording".to_string(),
                body: "a genuinely different lesson body".to_string(),
            },
        )
        .unwrap();
        assert_eq!(third, WriteOutcome::Updated);
    }
}
