//! `retrieve_tool_output` — recover the full original of a truncated tool
//! output from the Phase-4 artifact store.
//!
//! When a tool result exceeds its truncation limit, the dispatch pipeline
//! preserves the untruncated content content-addressed under
//! `.zo/artifacts/<sha256>` and appends a notice naming that hash. This
//! tool is the read side of that contract (the CCR "retrieve" half): the
//! model passes the hash back — optionally with an `offset`/`limit` line
//! window, counted as `read_file` counts it — and gets the original text.

use std::fmt::Write as _;

use serde::Deserialize;

use super::ToolError;
use crate::artifacts::read_artifact;

#[derive(Debug, Deserialize)]
pub(crate) struct RetrieveToolOutputInput {
    /// Content address from the truncation notice (64 lowercase hex chars).
    pub sha256: String,
    /// How many lines the window skips. The model's JSON names its first line,
    /// as a read's does ([`crate::file_tools::skipped_lines`]).
    #[serde(default, deserialize_with = "crate::file_tools::skipped_lines")]
    pub offset: Option<usize>,
    /// Maximum number of lines to return.
    pub limit: Option<usize>,
}

pub(crate) fn run_retrieve_tool_output(
    input: &RetrieveToolOutputInput,
) -> Result<String, ToolError> {
    retrieve_with_reader(input, read_artifact)
}

/// Core logic with the artifact reader injected, so tests can supply an
/// in-memory store instead of mutating the process-global env/cwd.
fn retrieve_with_reader(
    input: &RetrieveToolOutputInput,
    read: impl Fn(&str) -> Option<String>,
) -> Result<String, ToolError> {
    let sha = input.sha256.trim();
    // The hash becomes a file name inside the store — accept only an exact
    // SHA-256 hex string so a crafted "hash" can never traverse out of the
    // artifact directory.
    if sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ToolError::InvalidInput(
            "sha256 must be the 64-char hex id from the truncation notice".to_owned(),
        ));
    }
    let sha = sha.to_ascii_lowercase();
    let Some(content) = read(&sha) else {
        return Err(ToolError::Execution(format!(
            "no stored artifact for sha256={sha} — it may belong to another \
             workspace or predate the artifact store"
        )));
    };

    let lines: Vec<&str> = content.lines().collect();
    let total = lines.len();
    let start = input.offset.unwrap_or(0);
    // A window past the last line was counted on other lines than these — a
    // JSON text is often one long line — so the whole of it answers.
    let window = if start < total {
        start..input.limit.map_or(total, |limit| start.saturating_add(limit).min(total))
    } else {
        0..total
    };

    let mut out = String::with_capacity(content.len().min(64 * 1024) + 128);
    let _ = writeln!(
        out,
        "[artifact {}…] lines {}-{} of {total}",
        &sha[..12],
        window.start + 1,
        window.end
    );
    out.push_str(&lines[window].join("\n"));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_hex_hashes() {
        for bad in ["", "abc", "../escape", &"z".repeat(64), &"a".repeat(63)] {
            let result = run_retrieve_tool_output(&RetrieveToolOutputInput {
                sha256: (*bad).to_string(),
                offset: None,
                limit: None,
            });
            assert!(result.is_err(), "{bad:?} must be rejected");
        }
    }

    /// In-memory single-artifact store: full disk round-trips live in
    /// `crate::artifacts::tests`; here we exercise validation + windowing.
    fn reader_for(sha: &str, content: &str) -> impl Fn(&str) -> Option<String> {
        let sha = sha.to_string();
        let content = content.to_string();
        move |requested: &str| (requested == sha).then(|| content.clone())
    }

    #[test]
    fn retrieves_full_content_with_header() {
        let sha = "a".repeat(64);
        let content = (0..200)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let full = retrieve_with_reader(
            &RetrieveToolOutputInput {
                sha256: sha.clone(),
                offset: None,
                limit: None,
            },
            reader_for(&sha, &content),
        )
        .expect("retrieve");
        assert!(full.starts_with(&format!("[artifact {}…] lines 1-200 of 200", &sha[..12])));
        assert!(full.contains("line 0"));
        assert!(full.ends_with("line 199"));
    }

    #[test]
    fn windows_with_read_file_offset_semantics() {
        let sha = "b".repeat(64);
        let content = (0..200)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let window = retrieve_with_reader(
            &RetrieveToolOutputInput {
                sha256: sha.clone(),
                offset: Some(50),
                limit: Some(2),
            },
            reader_for(&sha, &content),
        )
        .expect("retrieve window");
        // 50 lines skipped, exactly `limit` shown.
        assert!(window.contains("lines 51-52 of 200"));
        assert!(window.contains("line 50"));
        assert!(window.contains("line 51"));
        assert!(!window.contains("line 52"), "window must stop at the limit");
    }

    /// The model names a line here as it does to `Read`: by its number, from 1.
    /// It was read as a count of lines to skip, so the first line asked for
    /// was the one line that did not come.
    #[test]
    fn the_line_the_model_names_is_the_first_it_gets() {
        let sha = "f".repeat(64);
        let ask = |window: serde_json::Value| {
            let mut input = serde_json::json!({ "sha256": sha });
            input.as_object_mut().unwrap().extend(window.as_object().unwrap().clone());
            let input = serde_json::from_value(input).expect("a call");
            retrieve_with_reader(&input, reader_for(&sha, "[one]\ntwo\nthree")).expect("retrieve")
        };
        for first in [0, 1] {
            let answer = ask(serde_json::json!({ "offset": first, "limit": 1 }));
            assert!(answer.ends_with("lines 1-1 of 3\n[one]"), "{answer}");
        }
        let answer = ask(serde_json::json!({ "offset": 2 }));
        assert!(answer.ends_with("lines 2-3 of 3\ntwo\nthree"), "{answer}");
    }

    /// Few long lines hold no window the model can count, a JSON text least of
    /// all: the whole of it comes back.
    #[test]
    fn a_window_past_the_end_gives_the_whole_text() {
        let sha = "c".repeat(64);
        for (content, total) in [("only\ntwo", 2), (r#"{"lines":["a","b","c"]}"#, 1)] {
            let result = retrieve_with_reader(
                &RetrieveToolOutputInput {
                    sha256: sha.clone(),
                    offset: Some(10_000),
                    limit: Some(5),
                },
                reader_for(&sha, content),
            )
            .expect("the whole text");
            assert!(result.ends_with(&format!("lines 1-{total} of {total}\n{content}")), "{result}");
        }
    }

    #[test]
    fn uppercase_hex_is_accepted_and_normalized() {
        let sha = "d".repeat(64);
        let result = retrieve_with_reader(
            &RetrieveToolOutputInput {
                sha256: sha.to_ascii_uppercase(),
                offset: None,
                limit: None,
            },
            reader_for(&sha, "content"),
        );
        assert!(
            result.is_ok(),
            "uppercase hex must normalize to the stored id"
        );
    }

    #[test]
    fn missing_artifact_is_a_clear_error() {
        let result = retrieve_with_reader(
            &RetrieveToolOutputInput {
                sha256: "a".repeat(64),
                offset: None,
                limit: None,
            },
            |_| None,
        );
        let error = result.expect_err("absent artifact");
        assert!(error.to_string().contains("no stored artifact"));
    }
}
