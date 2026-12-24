//! `zerocode-find` (t-14869): a search the agent in a window pane calls
//! itself — a shell command on the pane's PATH beside the other doors
//! (`zerocode-browser`, `zerocode-artifact`), asked through the same bridge
//! with the same token. It hands the window what the agent is about to
//! change or debug, and prints the files that name the most of its words,
//! each with its first comment line.
//!
//! Which files name them is the window's own search. Which words it looks
//! for, and what the command says of a file, are here: a fact the agent may
//! use or ignore, in fixed words.

use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

/// The command on a pane's PATH.
pub const SHIM: &str = "zerocode-find";

/// The bridge's road for it.
pub const ROUTE: &str = "/find";

/// What `--help` prints.
pub const USAGE: &str = "zerocode-find <what you are about to change or debug>\nLists the files of this project most likely involved, each with its first comment line: suggestions to verify, from the window's search.";

/// How long the shim waits for the window: the search's own deadline, with
/// room for a loaded machine — past it the command says it could not reach
/// the window.
pub const FIND_SHIM_TIMEOUT_SECS: u64 = 5;

/// The flag the shim adds with the folder the agent's shell stands in.
pub const CWD_FLAG: &str = "--cwd";

/// The most files one listing names.
pub const LISTED_FILES: usize = 3;

/// The words under the list: what it is, never what to do.
pub const LISTING_NOTE: &str = "(suggestions from the window's search; verify or ignore)";

/// The line said when no file names the words.
pub const NOTHING_FOUND: &str = "No file in this project names these words.";

/// The most characters of a file's first comment line a listing repeats: a
/// file written as one line would otherwise be printed whole.
const ABOUT_CHARS: usize = 200;

/// How many leading lines of a file are read for its first comment line — a
/// head, never the body.
const ABOUT_SCAN_LINES: usize = 40;

/// The shortest word of a request a search looks for.
const TERM_CHARS: usize = 3;

/// The most words of a request a search looks for.
const TERM_CAP: usize = 8;

/// Words of a request that say what to do, not where: no search looks for
/// them.
const TASK_VERBS: &[&str] = &[
    "implement",
    "implementation",
    "fix",
    "debug",
    "refactor",
    "modify",
    "edit",
    "change",
    "고쳐",
    "고치",
    "수정",
    "구현",
    "디버깅",
    "리팩터링",
];

/// Words of a request too common to search a tree by.
const STOP_WORDS: &[&str] = &[
    "about",
    "after",
    "and",
    "are",
    "before",
    "bug",
    "but",
    "can",
    "code",
    "codebase",
    "could",
    "error",
    "file",
    "files",
    "for",
    "from",
    "have",
    "how",
    "into",
    "issue",
    "its",
    "not",
    "path",
    "paths",
    "please",
    "project",
    "repository",
    "should",
    "source",
    "src",
    "task",
    "that",
    "the",
    "then",
    "there",
    "they",
    "this",
    "want",
    "what",
    "when",
    "where",
    "which",
    "with",
    "would",
    "you",
    "your",
];

/// One `zerocode-find` as the window reads it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FindAsk {
    /// What the agent is about to change or debug, in its words.
    pub request: String,
    /// The folder its shell stood in.
    pub cwd: Option<String>,
}

/// Read one `zerocode-find` off its argv: the words, and the folder the shim
/// added.
///
/// # Errors
/// The usage, when no word was given.
pub fn ask_from_argv(argv: &[String]) -> Result<FindAsk, &'static str> {
    let (words, cwd) = match argv {
        [words @ .., flag, folder] if flag == CWD_FLAG => (words, Some(folder.clone())),
        words => (words, None),
    };
    let request = words.join(" ").trim().to_string();
    if request.is_empty() {
        return Err(USAGE);
    }
    Ok(FindAsk { request, cwd })
}

/// The words of a request a search looks for: of the task's own words
/// (`crate::transcript::task_words`), each word of at least three characters
/// that says where and not what to do, once — the ones that look like code
/// first (`looks_like_code`), each kind in the order it came — at most eight
/// of them.
#[must_use]
pub fn search_terms(request: &str) -> Vec<String> {
    let words = crate::transcript::task_words(request);
    let (mut coded, mut plain) = (Vec::new(), Vec::new());
    for word in words.split(|character: char| !(character.is_alphanumeric() || character == '_')) {
        let normalized = word.to_lowercase();
        if normalized.chars().count() < TERM_CHARS
            || says_what_to_do(&normalized)
            || STOP_WORDS.contains(&normalized.as_str())
            || coded.iter().chain(&plain).any(|known| known == &normalized)
        {
            continue;
        }
        if looks_like_code(word) {
            coded.push(normalized);
        } else {
            plain.push(normalized);
        }
    }
    coded.into_iter().chain(plain).take(TERM_CAP).collect()
}

/// Whether a word is one of [`TASK_VERBS`] — a Korean one with its ending on.
fn says_what_to_do(word: &str) -> bool {
    TASK_VERBS.iter().any(|verb| {
        if verb.is_ascii() {
            word.split(|character: char| !(character.is_ascii_alphanumeric() || character == '_'))
                .any(|part| part == *verb)
        } else {
            word.contains(verb)
        }
    })
}

/// Whether a word looks like a name in code: it joins words with `_`, or has
/// a capital past its first letter.
fn looks_like_code(word: &str) -> bool {
    word.contains('_') || word.chars().skip(1).any(char::is_uppercase)
}

/// What the command prints for `files` of `root`, in their order: one line
/// per file — its path, and its first comment line where it has one — and
/// the note that says what the list is. [`NOTHING_FOUND`] for none.
#[must_use]
pub fn listing(root: &Path, files: &[String]) -> String {
    if files.is_empty() {
        return format!("{NOTHING_FOUND}\n");
    }
    let mut said = String::new();
    for file in files {
        said.extend(file.chars().filter(|c| !c.is_control()));
        let about = first_comment_line(&root.join(file));
        if !about.is_empty() {
            said.push_str("  ");
            said.extend(about.chars().filter(|c| !c.is_control()).take(ABOUT_CHARS));
        }
        said.push('\n');
    }
    said.push_str(LISTING_NOTE);
    said.push('\n');
    said
}

/// The first comment line among a file's leading [`ABOUT_SCAN_LINES`], or
/// nothing once code starts. A `#!` line, which names a script's interpreter
/// or sets a Rust file's attributes, says nothing of the file.
fn first_comment_line(path: &Path) -> String {
    let Ok(file) = File::open(path) else {
        return String::new();
    };
    BufReader::new(file)
        .lines()
        .take(ABOUT_SCAN_LINES)
        .map_while(Result::ok)
        .map(|line| line.trim().to_string())
        .find(|line| !line.is_empty() && !line.starts_with("#!"))
        .filter(|line| {
            ["//", "#", "/*", "*", "<!--"]
                .iter()
                .any(|prefix| line.starts_with(prefix))
        })
        .unwrap_or_default()
}

/// The command's script: the window's bridge door, carrying the folder the
/// shell stands in (`computer_use::PowerShellBridgeShim`).
#[must_use]
pub fn shim_script(port_var: &str, hook_token_var: &str) -> String {
    door(port_var, hook_token_var).render_posix()
}

/// The same door for a shell that cannot read a shebang.
#[must_use]
pub fn shim_script_powershell(port_var: &str, hook_token_var: &str) -> String {
    door(port_var, hook_token_var).render()
}

fn door<'a>(
    port_var: &'a str,
    hook_token_var: &'a str,
) -> crate::computer_use::PowerShellBridgeShim<'a> {
    crate::computer_use::PowerShellBridgeShim {
        command: SHIM,
        manual: USAGE,
        prefix: "",
        route: ROUTE,
        port_var,
        capability_var: hook_token_var,
        capability_header: "x-zerocode-find-token",
        capability_missing: "this shell is not inside a ZeroCode window",
        hook_token_var,
        deadline_seconds: FIND_SHIM_TIMEOUT_SECS,
        stdin_flags: false,
        pane_header: None,
        cwd_verbs: &[],
        cwd_flag: Some(CWD_FLAG),
        pane_flag: None,
    }
}

#[cfg(test)]
mod tests;
