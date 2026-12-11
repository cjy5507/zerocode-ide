//! Incremental `git blame` parser and wire types for editor blame annotations.
//!
//! `git blame --incremental -- <file>` emits commit metadata only the first
//! time a commit OID appears in the stream; later hunks for the same OID omit
//! the metadata lines. [`parse_incremental`] interns each commit once in a
//! compact table (`commits`) and maps 1-based lines to 0-based commit indices
//! (`line_commits`), avoiding per-line string duplication on large files.

use std::collections::HashMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

/// Hard ceiling on parsed line count to prevent unbounded allocation on
/// corrupted or pathological output.
pub const MAX_BLAME_LINES: usize = 200_000;

/// Sentinel value in [`CommitIndex`] meaning a line has no assigned commit.
pub const UNASSIGNED_COMMIT: u32 = u32::MAX;

/// Compact 4-byte per-line index into [`GitBlameData::commits`], using
/// [`UNASSIGNED_COMMIT`] for unassigned lines while serializing identically to
/// `Option<u32>` (`number | null`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(transparent)]
pub struct CommitIndex(pub u32);

impl CommitIndex {
    pub const UNASSIGNED: Self = Self(UNASSIGNED_COMMIT);

    #[must_use]
    pub const fn from_option(index: Option<u32>) -> Self {
        match index {
            Some(value) if value < UNASSIGNED_COMMIT => Self(value),
            _ => Self::UNASSIGNED,
        }
    }

    #[must_use]
    pub const fn as_option(self) -> Option<u32> {
        if self.0 == UNASSIGNED_COMMIT {
            None
        } else {
            Some(self.0)
        }
    }
}

impl From<Option<u32>> for CommitIndex {
    fn from(index: Option<u32>) -> Self {
        Self::from_option(index)
    }
}

impl From<CommitIndex> for Option<u32> {
    fn from(index: CommitIndex) -> Self {
        index.as_option()
    }
}

impl Serialize for CommitIndex {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.as_option() {
            Some(index) => serializer.serialize_u32(index),
            None => serializer.serialize_none(),
        }
    }
}

impl<'de> Deserialize<'de> for CommitIndex {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self::from_option(Option::<u32>::deserialize(deserializer)?))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlameCommit {
    pub oid: String,
    pub author: String,
    pub author_mail: String,
    pub author_time: i64,
    pub author_tz: String,
    pub summary: String,
    pub boundary: bool,
    pub uncommitted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitBlameData {
    pub head_oid: String,
    pub commits: Vec<BlameCommit>,
    pub line_commits: Vec<CommitIndex>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitBlameResult {
    Ready { data: Arc<GitBlameData> },
    Unchanged,
    Unavailable,
}

impl Serialize for GitBlameResult {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        #[serde(tag = "kind", rename_all = "camelCase")]
        enum Wire<'a> {
            Ready {
                #[serde(flatten)]
                data: &'a GitBlameData,
            },
            Unchanged,
            Unavailable,
        }
        let wire = match self {
            Self::Ready { data } => Wire::Ready { data },
            Self::Unchanged => Wire::Unchanged,
            Self::Unavailable => Wire::Unavailable,
        };
        wire.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for GitBlameResult {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(tag = "kind", rename_all = "camelCase")]
        enum Wire {
            Ready {
                #[serde(flatten)]
                data: GitBlameData,
            },
            Unchanged,
            Unavailable,
        }
        Ok(match Wire::deserialize(deserializer)? {
            Wire::Ready { data } => Self::Ready {
                data: Arc::new(data),
            },
            Wire::Unchanged => Self::Unchanged,
            Wire::Unavailable => Self::Unavailable,
        })
    }
}

fn parse_hunk_header(line: &str) -> Option<(&str, usize, usize)> {
    let mut parts = line.split_ascii_whitespace();
    let oid = parts.next()?;
    if !(oid.len() == 40 || oid.len() == 64) || !oid.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let _orig_line: usize = parts.next()?.parse().ok()?;
    let final_line: usize = parts.next()?.parse().ok()?;
    let num_lines: usize = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((oid, final_line, num_lines))
}

fn strip_angle_brackets(mail: &str) -> &str {
    mail.strip_prefix('<')
        .and_then(|rest| rest.strip_suffix('>'))
        .unwrap_or(mail)
}

fn is_uncommitted_oid(oid: &str) -> bool {
    oid.bytes().all(|b| b == b'0')
}

/// Parses `git blame --incremental` stdout into a deduplicated commit table
/// and per-line index vector.
#[must_use]
pub fn parse_incremental(stdout: &str, head_oid: String) -> GitBlameData {
    let mut commits: Vec<BlameCommit> = Vec::new();
    let mut oid_to_idx: HashMap<String, usize> = HashMap::new();
    let mut line_commits: Vec<CommitIndex> = Vec::new();
    let mut current_commit_idx: Option<usize> = None;

    for line in stdout.lines() {
        if let Some((oid, final_line, num_lines)) = parse_hunk_header(line) {
            let idx = if let Some(&existing) = oid_to_idx.get(oid) {
                existing
            } else {
                let next_idx = commits.len();
                commits.push(BlameCommit {
                    oid: oid.to_string(),
                    author: String::new(),
                    author_mail: String::new(),
                    author_time: 0,
                    author_tz: String::new(),
                    summary: String::new(),
                    boundary: false,
                    uncommitted: is_uncommitted_oid(oid),
                });
                oid_to_idx.insert(oid.to_string(), next_idx);
                next_idx
            };
            current_commit_idx = Some(idx);

            if final_line > 0
                && num_lines > 0
                && let Ok(commit_u32) = u32::try_from(idx)
                && commit_u32 < UNASSIGNED_COMMIT
            {
                let start = final_line - 1;
                let end = start.saturating_add(num_lines).min(MAX_BLAME_LINES);
                if start < MAX_BLAME_LINES && end > start {
                    if line_commits.len() < end {
                        line_commits.resize(end, CommitIndex::UNASSIGNED);
                    }
                    for slot in &mut line_commits[start..end] {
                        *slot = CommitIndex(commit_u32);
                    }
                }
            }
            continue;
        }

        let Some(idx) = current_commit_idx else {
            continue;
        };
        let commit = &mut commits[idx];
        if let Some(author) = line.strip_prefix("author ") {
            commit.author = author.to_string();
        } else if let Some(mail) = line.strip_prefix("author-mail ") {
            commit.author_mail = strip_angle_brackets(mail).to_string();
        } else if let Some(time) = line.strip_prefix("author-time ") {
            if let Ok(parsed) = time.trim().parse::<i64>() {
                commit.author_time = parsed;
            }
        } else if let Some(tz) = line.strip_prefix("author-tz ") {
            commit.author_tz = tz.to_string();
        } else if let Some(summary) = line.strip_prefix("summary ") {
            commit.summary = summary.to_string();
        } else if line == "boundary" || line.starts_with("boundary ") {
            commit.boundary = true;
        } else if line.starts_with("filename ") {
            current_commit_idx = None;
        }
    }

    GitBlameData {
        head_oid,
        commits,
        line_commits,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OID_A: &str = "1111111111111111111111111111111111111111";
    const OID_B: &str = "2222222222222222222222222222222222222222";
    const OID_ZERO: &str = "0000000000000000000000000000000000000000";

    #[test]
    fn parses_multi_hunk_and_reuses_repeated_commit_metadata() {
        // Hunks emitted out of file order, with OID_A repeated without metadata.
        let output = format!(
            "\
{OID_B} 4 4 2
author Mira
author-mail <mira@example.com>
author-time 1700000200
author-tz +0900
committer Mira
committer-mail <mira@example.com>
committer-time 1700000200
committer-tz +0900
summary Add second block
filename src/lib.rs
{OID_A} 1 1 3
author Hana
author-mail <hana@example.com>
author-time 1700000100
author-tz +0000
committer Hana
committer-mail <hana@example.com>
committer-time 1700000100
committer-tz +0000
summary Initial commit
filename src/lib.rs
{OID_A} 6 6 1
previous {OID_B} src/lib.rs
filename src/lib.rs
"
        );

        let parsed = parse_incremental(&output, OID_B.to_string());
        assert_eq!(parsed.head_oid, OID_B);
        assert_eq!(parsed.commits.len(), 2);
        assert_eq!(
            parsed.commits[0],
            BlameCommit {
                oid: OID_B.to_string(),
                author: "Mira".to_string(),
                author_mail: "mira@example.com".to_string(),
                author_time: 1700000200,
                author_tz: "+0900".to_string(),
                summary: "Add second block".to_string(),
                boundary: false,
                uncommitted: false,
            }
        );
        assert_eq!(
            parsed.commits[1],
            BlameCommit {
                oid: OID_A.to_string(),
                author: "Hana".to_string(),
                author_mail: "hana@example.com".to_string(),
                author_time: 1700000100,
                author_tz: "+0000".to_string(),
                summary: "Initial commit".to_string(),
                boundary: false,
                uncommitted: false,
            }
        );
        assert_eq!(
            parsed.line_commits,
            vec![
                CommitIndex(1),
                CommitIndex(1),
                CommitIndex(1),
                CommitIndex(0),
                CommitIndex(0),
                CommitIndex(1),
            ]
        );
    }

    #[test]
    fn marks_uncommitted_and_boundary_commits() {
        let output = format!(
            "\
{OID_ZERO} 1 1 1
author Not Committed Yet
author-mail <not.committed.yet>
author-time 1700000300
author-tz +0000
summary Version of src/main.rs from working tree
filename src/main.rs
{OID_A} 2 2 2
author Root
author-mail root@example.com
author-time 1600000000
author-tz -0500
summary Root boundary commit
boundary
filename src/main.rs
"
        );

        let parsed = parse_incremental(&output, OID_A.to_string());
        assert_eq!(parsed.commits.len(), 2);
        assert!(parsed.commits[0].uncommitted);
        assert!(!parsed.commits[0].boundary);
        assert_eq!(parsed.commits[0].author_mail, "not.committed.yet");

        assert!(!parsed.commits[1].uncommitted);
        assert!(parsed.commits[1].boundary);
        assert_eq!(parsed.commits[1].author_mail, "root@example.com");
        assert_eq!(
            parsed.line_commits,
            vec![CommitIndex(0), CommitIndex(1), CommitIndex(1)]
        );
    }

    #[test]
    fn preserves_utf8_author_and_summary() {
        let output = format!(
            "\
{OID_A} 1 1 1
author 김하늘
author-mail <hana@example.com>
author-time 1700000500
author-tz +0900
summary 한글 요약과 이모지 ✨
filename README.md
"
        );
        let parsed = parse_incremental(&output, OID_A.to_string());
        assert_eq!(parsed.commits[0].author, "김하늘");
        assert_eq!(parsed.commits[0].summary, "한글 요약과 이모지 ✨");
    }

    #[test]
    fn empty_output_returns_empty_tables() {
        let parsed = parse_incremental("", OID_A.to_string());
        assert_eq!(
            parsed,
            GitBlameData {
                head_oid: OID_A.to_string(),
                commits: Vec::new(),
                line_commits: Vec::new(),
            }
        );
    }

    #[test]
    fn caps_line_allocation_on_corrupted_large_line_numbers() {
        let too_far = MAX_BLAME_LINES + 500;
        let output = format!(
            "\
{OID_A} 1 {too_far} 10
author Hana
author-mail <hana@example.com>
author-time 1700000000
author-tz +0000
summary Out of bounds
filename big.txt
"
        );
        let parsed = parse_incremental(&output, OID_A.to_string());
        assert_eq!(parsed.commits.len(), 1);
        assert!(parsed.line_commits.is_empty());

        let straddling = MAX_BLAME_LINES - 1;
        let output2 = format!(
            "\
{OID_A} 1 {straddling} 100
author Hana
author-mail <hana@example.com>
author-time 1700000000
author-tz +0000
summary Straddle cap
filename big.txt
"
        );
        let parsed2 = parse_incremental(&output2, OID_A.to_string());
        assert_eq!(parsed2.line_commits.len(), MAX_BLAME_LINES);
        assert_eq!(parsed2.line_commits[MAX_BLAME_LINES - 2], CommitIndex(0));
        assert_eq!(parsed2.line_commits[MAX_BLAME_LINES - 1], CommitIndex(0));
        assert_eq!(parsed2.line_commits[0], CommitIndex::UNASSIGNED);
    }

    #[test]
    fn commit_index_uses_four_bytes_and_roundtrips_json_wire_shape() {
        assert_eq!(std::mem::size_of::<CommitIndex>(), 4);
        let ready = GitBlameResult::Ready {
            data: Arc::new(GitBlameData {
                head_oid: OID_A.to_string(),
                commits: vec![BlameCommit {
                    oid: OID_A.to_string(),
                    author: "Hana".to_string(),
                    author_mail: "hana@example.com".to_string(),
                    author_time: 1700000000,
                    author_tz: "+0000".to_string(),
                    summary: "Init".to_string(),
                    boundary: false,
                    uncommitted: false,
                }],
                line_commits: vec![CommitIndex::UNASSIGNED, CommitIndex(0)],
            }),
        };
        let value = serde_json::to_value(&ready).expect("serialize ready");
        assert_eq!(value["kind"], "ready");
        assert_eq!(value["headOid"], OID_A);
        assert_eq!(value["commits"][0]["authorMail"], "hana@example.com");
        assert_eq!(value["lineCommits"][0], serde_json::Value::Null);
        assert_eq!(value["lineCommits"][1], 0);

        let decoded: GitBlameResult = serde_json::from_value(value).expect("deserialize ready");
        assert_eq!(decoded, ready);

        let unchanged = serde_json::to_value(&GitBlameResult::Unchanged).expect("unchanged");
        assert_eq!(unchanged["kind"], "unchanged");

        let unavailable = serde_json::to_value(&GitBlameResult::Unavailable).expect("unavailable");
        assert_eq!(unavailable["kind"], "unavailable");
    }
}
