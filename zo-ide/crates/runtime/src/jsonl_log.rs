//! Shared JSONL log-file maintenance (line pruning, conditional rewrites,
//! and newest-first file discovery).

use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};

/// Rewrite `path` to retain only its newest `keep_lines` non-empty lines, or
/// delete it entirely when `keep_lines == 0`. The rewrite goes through a
/// sibling `.jsonl.tmp` file and an atomic rename, and is a no-op when the file
/// already holds `<= keep_lines` lines.
///
/// # Errors
/// Propagates I/O errors from opening, creating, renaming, or cleaning up the
/// log file.
pub(crate) fn prune_jsonl_lines(path: &Path, keep_lines: usize) -> std::io::Result<()> {
    if keep_lines == 0 {
        return remove_path_if_present(path);
    }
    let lines = read_non_empty_lines(open_jsonl_no_symlink(path)?)?;
    let total = lines.len();
    if total <= keep_lines {
        return Ok(());
    }
    let retained = lines.into_iter().skip(total - keep_lines);
    rewrite_path_lines(path, retained)
}

/// Read `path`'s non-empty lines (symlink-safe), hand them to `transform`, and
/// atomically rewrite the file with whatever it returns. Missing files and
/// unchanged line counts are left alone.
pub(crate) fn rewrite_jsonl_lines_if_changed(
    path: &Path,
    transform: impl FnOnce(Vec<String>) -> Vec<String>,
) -> std::io::Result<()> {
    let file = match open_jsonl_no_symlink(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let lines = read_non_empty_lines(file)?;
    let original_len = lines.len();
    let retained = transform(lines);
    if retained.len() == original_len {
        return Ok(());
    }
    rewrite_path_lines(path, retained)
}

fn read_non_empty_lines(file: File) -> std::io::Result<Vec<String>> {
    BufReader::new(file)
        .lines()
        .filter_map(|result| match result {
            Ok(line) if line.trim().is_empty() => None,
            result => Some(result),
        })
        .collect()
}

fn open_jsonl_no_symlink(path: &Path) -> std::io::Result<File> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() || !metadata.file_type().is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "jsonl path is not a real file",
        ));
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        options.custom_flags(nix::libc::O_NOFOLLOW);
    }
    let file = options.open(path)?;
    if !file.metadata()?.file_type().is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "jsonl path is not a real file",
        ));
    }
    Ok(file)
}

fn rewrite_path_lines(
    path: &Path,
    lines: impl IntoIterator<Item = String>,
) -> std::io::Result<()> {
    let tmp = tmp_jsonl_path(path);
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        options.mode(0o600);
    }
    let mut file = options.open(&tmp)?;
    let write_result = (|| {
        for line in lines {
            writeln!(file, "{line}")?;
        }
        file.sync_all()
    })();
    drop(file);
    if let Err(error) = write_result {
        return Err(with_path_cleanup(error, &tmp));
    }
    fs::rename(&tmp, path).map_err(|error| with_path_cleanup(error, &tmp))
}

fn remove_path_if_present(path: &Path) -> std::io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn with_path_cleanup(error: std::io::Error, tmp: &Path) -> std::io::Error {
    match fs::remove_file(tmp) {
        Ok(()) => error,
        Err(cleanup) if cleanup.kind() == std::io::ErrorKind::NotFound => error,
        Err(cleanup) => std::io::Error::other(format!(
            "{error}; JSONL temporary file cleanup also failed: {cleanup}"
        )),
    }
}

fn tmp_jsonl_path(path: &Path) -> PathBuf {
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("log.jsonl");
    path.with_file_name(format!(
        ".{file_name}.{}.{}.tmp",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ))
}

/// All `*.jsonl` files in `dir`, newest first by mtime (with a deterministic
/// descending-path tiebreak). Returns an empty vec when `dir` is unreadable.
pub(crate) fn jsonl_files_newest_first(dir: &Path) -> Vec<PathBuf> {
    let Ok(metadata) = fs::symlink_metadata(dir) else {
        return Vec::new();
    };
    if metadata.file_type().is_symlink() || !metadata.file_type().is_dir() {
        return Vec::new();
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<_> = entries
        .flatten()
        .filter_map(|entry| {
            let file_type = entry.file_type().ok()?;
            if !file_type.is_file() {
                return None;
            }
            let path = entry.path();
            if path.extension().is_none_or(|ext| ext != "jsonl") {
                return None;
            }
            let modified = entry
                .metadata()
                .and_then(|metadata| metadata.modified())
                .unwrap_or(std::time::UNIX_EPOCH);
            Some((modified, path))
        })
        .collect();
    files.sort_by(|(left_time, left_path), (right_time, right_path)| {
        right_time
            .cmp(left_time)
            .then_with(|| right_path.cmp(left_path))
    });
    files.into_iter().map(|(_, path)| path).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_pruning_retains_latest_lines() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("events.jsonl");
        fs::write(&path, "one\n\ntwo\nthree\n").unwrap();

        prune_jsonl_lines(&path, 2).unwrap();

        assert_eq!(fs::read_to_string(path).unwrap(), "two\nthree\n");
    }
}
