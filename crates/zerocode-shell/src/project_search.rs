use std::path::Path;

use ignore::{DirEntry, WalkBuilder};
use regex::{Regex, RegexBuilder};
use serde::Serialize;
use zerocode_core::file_find::{self, FindAsk};

use crate::explorer_policy::ExplorerPolicy;
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use serde::Deserialize;
use std::time::{Duration, Instant};

/// Optional content filters. An omitted object retains the literal search.
#[derive(Clone, Default, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub(crate) struct SearchOptions {
    pub(crate) case_sensitive: bool,
    pub(crate) whole_word: bool,
    pub(crate) regex: bool,
    pub(crate) include: String,
    pub(crate) exclude: String,
}

const PRUNED_DIRECTORIES: [&str; 4] = [".git", "target", "node_modules", ".re-scratch"];

/// One line of a content search, ready for the file panel.
#[derive(Serialize, Debug, PartialEq, Eq)]
pub(crate) struct TextHit {
    pub(crate) path: String,
    pub(crate) line: u32,
    pub(crate) text: String,
}

/// What a content search answers. `cut` says it stopped at the cap or at its
/// time limit, so lines it did not reach may stand too.
#[derive(Serialize, Debug, Default, PartialEq, Eq)]
pub(crate) struct TextHits {
    pub(crate) hits: Vec<TextHit>,
    pub(crate) cut: bool,
}

/// Find project-relative paths whose file name contains `query`.
pub(crate) fn search_names(
    root: &Path,
    query: &str,
    policy: &ExplorerPolicy,
) -> Result<Vec<String>, String> {
    let Some(matcher) = literal_matcher(query)? else {
        return Ok(Vec::new());
    };
    let mut hits = Vec::new();
    for entry in project_files(root, None) {
        if hits.len() >= policy.hit_cap {
            break;
        }
        if !matcher.is_match(&entry.file_name().to_string_lossy()) {
            continue;
        }
        if let Some(relative) = relative_path(root, entry.path()) {
            hits.push(relative);
        }
    }
    hits.sort_unstable();
    Ok(hits)
}

/// Find project-relative lines containing `query` without allocating a
/// lowercased copy of every line.
pub(crate) fn search(
    root: &Path,
    query: &str,
    options: Option<&SearchOptions>,
    policy: &ExplorerPolicy,
) -> Result<TextHits, String> {
    let deadline =
        options.map(|_| Instant::now() + Duration::from_millis(policy.search_timeout_ms));
    let defaults = SearchOptions::default();
    let selected = options.unwrap_or(&defaults);
    let include = path_filter(root, &selected.include)?;
    let exclude = path_filter(root, &selected.exclude)?;
    let pattern = if selected.regex {
        query.to_owned()
    } else {
        regex::escape(query)
    };
    let pattern = if selected.whole_word {
        format!(r"\b(?:{pattern})\b")
    } else {
        pattern
    };
    let matcher = if options.is_none() {
        let Some(matcher) = literal_matcher(query)? else {
            return Ok(TextHits::default());
        };
        matcher
    } else {
        RegexBuilder::new(&pattern)
            .case_insensitive(!selected.case_sensitive)
            .size_limit(policy.regex_size_limit)
            .build()
            .map_err(|_| "file.searchInvalidRegex".to_string())?
    };
    if query.is_empty() {
        return Ok(TextHits::default());
    }
    // Legacy calls must retain their exact answer, including on a slow disk.
    // Opting into filtering also opts into the configured deadline.

    let mut hits = Vec::new();
    for entry in project_files(root, deadline) {
        if hits.len() >= policy.hit_cap || check_deadline(deadline).is_err() {
            break;
        }
        if include
            .as_ref()
            .is_some_and(|filter| !filter.matched(entry.path(), false).is_ignore())
            || exclude
                .as_ref()
                .is_some_and(|filter| filter.matched(entry.path(), false).is_ignore())
        {
            continue;
        }
        if entry
            .metadata()
            .map(|metadata| metadata.len())
            .unwrap_or(u64::MAX)
            > policy.max_file_bytes
        {
            continue;
        }
        let Ok(contents) = std::fs::read_to_string(entry.path()) else {
            continue;
        };
        let Some(relative) = relative_path(root, entry.path()) else {
            continue;
        };
        let room = policy.hit_cap - hits.len();
        let in_time = append_line_hits(
            &mut hits, &relative, &contents, &matcher, room, policy, deadline,
        );
        if in_time.is_err() {
            break;
        }
    }
    hits.sort_by(|left, right| left.path.cmp(&right.path).then(left.line.cmp(&right.line)));
    answered(hits, check_deadline(deadline), policy.hit_cap)
}

/// The lines a search ended with. One that ran out of time with some found
/// answers those; only with none is running out of time all it can say.
fn answered(
    hits: Vec<TextHit>,
    in_time: Result<(), String>,
    cap: usize,
) -> Result<TextHits, String> {
    let cut = in_time.is_err() || hits.len() >= cap;
    if hits.is_empty() {
        in_time?;
    }
    Ok(TextHits { hits, cut })
}

/// Project-relative files that name any of `terms` — in their text or their
/// path, case aside — each once, the ones that name more of them first, then
/// in the order the walk met them, at most `cap` (t-14869). A file is read
/// until it has named every term, never counted by its lines: one file that
/// names a term on every line does not crowd out the rest. Under the
/// search's own deadline, past which it answers what it found.
fn files_naming(root: &Path, terms: &[String], cap: usize, policy: &ExplorerPolicy) -> Vec<String> {
    let alternatives: Vec<String> = terms
        .iter()
        .filter(|term| !term.is_empty())
        .map(|term| regex::escape(term))
        .collect();
    if alternatives.is_empty() {
        return Vec::new();
    }
    let Ok(matcher) = RegexBuilder::new(&alternatives.join("|"))
        .case_insensitive(true)
        .size_limit(policy.regex_size_limit)
        .build()
    else {
        return Vec::new();
    };
    let deadline = Instant::now() + Duration::from_millis(policy.search_timeout_ms);
    let mut found: Vec<(usize, String)> = Vec::new();
    for entry in project_files(root, Some(deadline)) {
        if check_deadline(Some(deadline)).is_err() {
            break;
        }
        if entry
            .metadata()
            .map(|metadata| metadata.len())
            .unwrap_or(u64::MAX)
            > policy.max_file_bytes
        {
            continue;
        }
        let Some(relative) = relative_path(root, entry.path()) else {
            continue;
        };
        let Ok(contents) = std::fs::read_to_string(entry.path()) else {
            continue;
        };
        if contents.contains('\0') {
            continue;
        }
        let mut named: Vec<String> = Vec::new();
        for text in [relative.as_str(), contents.as_str()] {
            for hit in matcher.find_iter(text) {
                let word = hit.as_str().to_lowercase();
                if !named.contains(&word) {
                    named.push(word);
                }
                if named.len() == alternatives.len() {
                    break;
                }
            }
        }
        if !named.is_empty() {
            found.push((named.len(), relative));
        }
    }
    // A stable sort keeps the walk's order among files that name as many.
    found.sort_by_key(|(named, _)| std::cmp::Reverse(*named));
    found.into_iter().take(cap).map(|(_, path)| path).collect()
}

/// The window's answer to `zerocode-find`, installed on the bridge
/// (t-14869): the files that name the most of the agent's words, looked for
/// in the checkout its shell stands in — or in that folder, where no
/// checkout holds it.
pub(crate) struct ProjectFind;

impl zerocode_hookd::FileFind for ProjectFind {
    fn find(&self, ask: FindAsk) -> Result<String, String> {
        let folder = Path::new(&ask.cwd.ok_or(file_find::USAGE)?)
            .canonicalize()
            .map_err(|error| error.to_string())?;
        let root = zerocode_core::git_dir::checkout_holding(&folder).unwrap_or(folder);
        let files = files_naming(
            &root,
            &file_find::search_terms(&ask.request),
            file_find::LISTED_FILES,
            &ExplorerPolicy::default(),
        );
        Ok(file_find::listing(&root, &files))
    }
}

fn check_deadline(deadline: Option<Instant>) -> Result<(), String> {
    if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
        Err("file.searchTimeout".into())
    } else {
        Ok(())
    }
}

// ignore already owns globset. Its builder compiles the same glob syntax;
// using it keeps the walker and filters on one dependency and path grammar.
fn path_filter(root: &Path, pattern: &str) -> Result<Option<Gitignore>, String> {
    let pattern = pattern.trim();
    if pattern.is_empty() {
        return Ok(None);
    }
    let mut builder = GitignoreBuilder::new(root);
    builder.allow_unclosed_class(false);
    builder
        .add_line(None, pattern)
        .map_err(|_| "file.searchInvalidGlob".to_string())?;
    builder
        .build()
        .map(Some)
        .map_err(|_| "file.searchInvalidGlob".to_string())
}

fn literal_matcher(query: &str) -> Result<Option<Regex>, String> {
    if query.is_empty() {
        return Ok(None);
    }
    RegexBuilder::new(&regex::escape(query))
        .case_insensitive(true)
        .build()
        .map(Some)
        .map_err(|error| format!("invalid search query: {error}"))
}

fn project_files(root: &Path, deadline: Option<Instant>) -> impl Iterator<Item = DirEntry> {
    let mut builder = WalkBuilder::new(root);
    builder
        .hidden(false)
        .follow_links(false)
        .parents(true)
        .ignore(true)
        .git_ignore(true)
        .git_global(false)
        .git_exclude(true)
        .require_git(false)
        .filter_entry(move |entry| {
            deadline.is_none_or(|until| Instant::now() < until) && searchable_entry(entry)
        });
    builder.build().filter_map(Result::ok).filter(|entry| {
        entry
            .file_type()
            .is_some_and(|file_type| file_type.is_file())
    })
}

fn searchable_entry(entry: &DirEntry) -> bool {
    entry.depth() == 0
        || !entry
            .file_type()
            .is_some_and(|file_type| file_type.is_dir())
        || !PRUNED_DIRECTORIES.contains(&entry.file_name().to_string_lossy().as_ref())
}

/// A hit's path as the page, `zerocode-find` and the serialized pin all read
/// it: project-relative with `/` between folders on every platform, where
/// Windows' own spelling would put a backslash.
const HIT_SEPARATOR: char = '/';

fn relative_path(root: &Path, path: &Path) -> Option<String> {
    path.strip_prefix(root).ok().map(|relative| {
        relative
            .components()
            .map(|part| part.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join(&HIT_SEPARATOR.to_string())
    })
}

fn append_line_hits(
    hits: &mut Vec<TextHit>,
    path: &str,
    contents: &str,
    matcher: &Regex,
    room: usize,
    policy: &ExplorerPolicy,
    deadline: Option<Instant>,
) -> Result<(), String> {
    if room == 0 || contents.contains('\0') {
        return Ok(());
    }
    let limit = hits.len().saturating_add(room).min(policy.hit_cap);
    for (index, line) in contents.lines().enumerate() {
        check_deadline(deadline)?;
        if hits.len() >= limit {
            break;
        }
        if !matcher.is_match(line) {
            continue;
        }
        hits.push(TextHit {
            path: path.to_string(),
            line: u32::try_from(index).unwrap_or(u32::MAX).saturating_add(1),
            text: line
                .trim_start()
                .chars()
                .take(policy.max_hit_line_chars)
                .collect(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn find_text_with_options(
        root: &Path,
        query: &str,
        options: Option<&SearchOptions>,
    ) -> Result<Vec<TextHit>, String> {
        search(root, query, options, &ExplorerPolicy::default()).map(|found| found.hits)
    }
    fn find_files(root: &Path, query: &str) -> Result<Vec<String>, String> {
        search_names(root, query, &ExplorerPolicy::default())
    }
    fn find_text(root: &Path, query: &str) -> Result<Vec<TextHit>, String> {
        search(root, query, None, &ExplorerPolicy::default()).map(|found| found.hits)
    }

    #[test]
    fn search_options_include_exclude_case_and_words_are_composed() {
        let temp = tempfile::tempdir().expect("project");
        write(temp.path(), "src/keep.rs", "Needle\nneedle\nNeedles\n");
        write(temp.path(), "src/generated.rs", "Needle");
        write(temp.path(), "tests/test.rs", "Needle");
        let options = SearchOptions {
            include: "src/**".into(),
            exclude: "**/generated.*".into(),
            case_sensitive: true,
            whole_word: true,
            ..Default::default()
        };
        let hits = find_text_with_options(temp.path(), "Needle", Some(&options)).unwrap();
        assert_eq!(
            hits,
            [TextHit {
                path: "src/keep.rs".into(),
                line: 1,
                text: "Needle".into()
            }]
        );
    }

    #[test]
    fn search_options_invalid_regex_and_glob_are_errors() {
        let temp = tempfile::tempdir().unwrap();
        let options = SearchOptions {
            regex: true,
            ..Default::default()
        };
        assert!(find_text_with_options(temp.path(), "[", Some(&options)).is_err());
        let options = SearchOptions {
            include: "[".into(),
            ..Default::default()
        };
        assert!(find_text_with_options(temp.path(), "a", Some(&options)).is_err());
    }

    #[test]
    fn search_options_omitted_and_default_keep_the_serialized_pin() {
        let temp = tempfile::tempdir().unwrap();
        write(temp.path(), "src/lib.rs", "first\n  ÉTÉ a+b\nlast");
        let pin = r#"[{"path":"src/lib.rs","line":2,"text":"ÉTÉ a+b"}]"#;
        for options in [None, Some(&SearchOptions::default())] {
            assert_eq!(
                serde_json::to_string(
                    &find_text_with_options(temp.path(), "a+b", options).unwrap()
                )
                .unwrap(),
                pin
            );
        }
    }

    fn write(root: &Path, relative: &str, contents: impl AsRef<[u8]>) {
        let path = root.join(relative);
        std::fs::create_dir_all(path.parent().expect("test file parent")).expect("create parent");
        std::fs::write(path, contents).expect("write test file");
    }

    #[test]
    fn search_options_unicode_regex_and_budget_are_bounded() {
        let temp = tempfile::tempdir().unwrap();
        write(temp.path(), "words.rs", "ÉTÉ\na+b\nété\nétéx\n");
        let options = SearchOptions {
            whole_word: true,
            regex: true,
            ..Default::default()
        };
        let hits = find_text_with_options(temp.path(), "été|a\\+b", Some(&options)).unwrap();
        assert_eq!(
            hits.iter().map(|hit| hit.line).collect::<Vec<_>>(),
            [1, 2, 3]
        );
        let policy = ExplorerPolicy {
            hit_cap: 1,
            max_hit_line_chars: 2,
            ..Default::default()
        };
        let TextHits { hits, cut } = search(temp.path(), "été", Some(&options), &policy).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].text, "ÉT");
        assert!(cut);
        assert_eq!(
            check_deadline(Some(Instant::now())).unwrap_err(),
            "file.searchTimeout"
        );
    }

    /// A common word in a large checkout ran out of time and answered an
    /// empty list, whatever it had found.
    #[test]
    fn a_search_that_runs_out_of_time_answers_what_it_found() {
        let found = || {
            vec![TextHit {
                path: "a.rs".into(),
                line: 1,
                text: "needle".into(),
            }]
        };
        let late = || check_deadline(Some(Instant::now()));
        assert_eq!(
            answered(Vec::new(), late(), 10).unwrap_err(),
            "file.searchTimeout"
        );
        for (in_time, cap, cut) in [(late(), 10, true), (Ok(()), 1, true), (Ok(()), 10, false)] {
            let answer = answered(found(), in_time, cap).expect("its lines");
            assert_eq!((answer.hits, answer.cut), (found(), cut), "{cap}");
        }
    }

    #[test]
    #[ignore = "diagnostic timing table; run explicitly with --ignored --nocapture"]
    fn explorer_search_timing_table() {
        let temp = tempfile::tempdir().unwrap();
        for index in 0..600 {
            write(
                temp.path(),
                &format!(
                    "{}/file{index}.rs",
                    if index % 2 == 0 { "src" } else { "tests" }
                ),
                "some source line\n".repeat(40) + "needle42\n",
            );
        }
        let options = SearchOptions {
            regex: true,
            include: "src/**".into(),
            ..Default::default()
        };
        for (label, options) in [("omitted", None), ("regex + include", Some(&options))] {
            for sample in 0..5 {
                let started = Instant::now();
                let hits = find_text_with_options(temp.path(), "needle42", options).unwrap();
                eprintln!(
                    "SEARCH_TIMING,{label},{sample},{:.3},{}",
                    started.elapsed().as_secs_f64() * 1000.0,
                    hits.len()
                );
            }
        }
    }

    #[test]
    fn name_search_is_literal_case_insensitive_and_pruned_once() {
        let temp = tempfile::tempdir().expect("temp project");
        write(temp.path(), "src/Main.rs", "main");
        write(temp.path(), ".hidden/tool.RS", "hidden");
        write(temp.path(), "target/generated.rs", "noise");
        write(temp.path(), "ignored/generated.rs", "noise");
        write(temp.path(), ".gitignore", "ignored/\n");

        assert_eq!(
            find_files(temp.path(), ".rs").expect("name search"),
            [".hidden/tool.RS", "src/Main.rs"]
        );
        assert_eq!(
            find_files(temp.path(), "Main.rs").expect("literal name search"),
            ["src/Main.rs"]
        );
    }

    #[test]
    fn text_search_reports_unicode_literal_matches_and_human_line_numbers() {
        let temp = tempfile::tempdir().expect("temp project");
        write(temp.path(), "src/lib.rs", "first\n  ÉTÉ a+b\nlast");

        let folded = find_text(temp.path(), "été").expect("unicode search");
        assert_eq!(folded.len(), 1);
        assert_eq!((folded[0].line, folded[0].text.as_str()), (2, "ÉTÉ a+b"));
        assert_eq!(
            find_text(temp.path(), "a+b").expect("literal search").len(),
            1
        );
    }

    /// The search ranks a file by how many of the words it names — in its
    /// text or its path — and never by its lines: one file that names a word
    /// on every line does not crowd out the one that names two.
    #[test]
    fn files_are_ranked_by_how_many_of_the_words_they_name() {
        let temp = tempfile::tempdir().expect("temp project");
        let everywhere = "pub fn parser() {}\n".repeat(50);
        for (path, text) in [
            ("src/crash_on_empty.rs", "pub fn parser() {}\n"),
            ("src/engine.rs", everywhere.as_str()),
            ("src/tabs.rs", "pub fn tabs() {}\n"),
        ] {
            write(temp.path(), path, text);
        }
        let terms = file_find::search_terms("fix the parser crash on an empty line");
        assert_eq!(
            files_naming(temp.path(), &terms, 30, &ExplorerPolicy::default()),
            ["src/crash_on_empty.rs", "src/engine.rs"]
        );
    }

    /// `zerocode-find` looks through the whole checkout its shell stands in,
    /// lists what it found with each file's first line, and says what it
    /// needs when no folder came with the words.
    #[test]
    fn a_find_searches_the_checkout_its_shell_stands_in() {
        use zerocode_hookd::FileFind as _;
        let temp = tempfile::tempdir().expect("temp project");
        std::fs::create_dir_all(temp.path().join(".git")).expect("a checkout");
        std::fs::create_dir_all(temp.path().join("tools/deep")).expect("a folder inside it");
        write(
            temp.path(),
            "src/parser.rs",
            "//! Reads one line.\npub fn parser() {}\n",
        );
        let ask = |cwd: Option<String>| FindAsk {
            request: "fix the parser crash".to_string(),
            cwd,
        };
        let inside = temp.path().join("tools/deep");
        let said = ProjectFind
            .find(ask(Some(inside.to_string_lossy().into_owned())))
            .expect("a listing");
        assert!(
            said.contains("src/parser.rs") && said.contains("Reads one line."),
            "{said}"
        );
        assert_eq!(ProjectFind.find(ask(None)), Err(file_find::USAGE.into()));
    }

    /// The viewer opens a file up to 4 MiB (`MAX_VIEW_BYTES`), so a search
    /// that read less said "not found" of a file standing open beside it.
    #[test]
    fn a_file_the_window_opens_is_a_file_it_searches() {
        let temp = tempfile::tempdir().expect("temp project");
        write(
            temp.path(),
            "ui/shell.js",
            "// a line of a long file\n".repeat(80_000) + "needle",
        );
        let hits = find_text(temp.path(), "needle").expect("search");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].line, 80_001);
    }

    /// A long file names a word on hundreds of lines: with room for two
    /// hundred, one such file pushed every other off the list, unsaid.
    #[test]
    fn a_long_file_leaves_room_for_the_others() {
        let temp = tempfile::tempdir().expect("temp project");
        for name in ["one.js", "two.js"] {
            write(temp.path(), name, "needle\n".repeat(300));
        }
        let hits = find_text(temp.path(), "needle").expect("search");
        assert_eq!(hits.len(), 600);
    }

    #[test]
    fn binary_and_oversized_lines_stay_bounded() {
        let temp = tempfile::tempdir().expect("temp project");
        write(temp.path(), "binary.bin", b"needle\0needle");
        write(
            temp.path(),
            "bundle.js",
            format!("  needle{}", "x".repeat(5_000)),
        );

        let hits = find_text(temp.path(), "needle").expect("bounded search");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path, "bundle.js");
        assert_eq!(
            hits[0].text.chars().count(),
            ExplorerPolicy::default().max_hit_line_chars
        );
        assert!(hits[0].text.starts_with("needle"));
    }

    #[test]
    fn line_collection_stops_at_its_remaining_room() {
        let matcher = literal_matcher("e")
            .expect("matcher")
            .expect("non-empty matcher");
        let mut hits = Vec::new();
        append_line_hits(
            &mut hits,
            "a",
            &"e\n".repeat(1_000),
            &matcher,
            3,
            &ExplorerPolicy::default(),
            None,
        )
        .unwrap();

        assert_eq!(hits.len(), 3);
    }
}
