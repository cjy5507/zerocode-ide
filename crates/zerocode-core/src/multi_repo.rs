//! Multi-repository workspace discovery and porcelain v2 status parsing.
//!
//! Workspaces often hold more than one Git checkout — a monorepo root with
//! nested independent repositories, linked worktrees, or a plain parent folder
//! containing several projects. This module provides bounded, iterative
//! discovery and a zero-regex single-pass parser for `git status --porcelain=v2 --branch`.

use std::collections::VecDeque;
use std::path::{Component, Path};

use serde::{Deserialize, Serialize};

/// Default maximum directory depth below the workspace root when scanning for repositories.
pub const DEFAULT_MAX_DEPTH: usize = 4;
/// Default maximum number of repositories collected in one scan.
pub const DEFAULT_MAX_REPOS: usize = 32;
/// Default maximum number of directories visited in one scan.
pub const DEFAULT_MAX_VISITED_DIRS: usize = 2_000;
/// Hard ceiling on scan depth.
pub const MAX_ALLOWED_DEPTH: usize = 8;
/// Hard ceiling on discovered repositories.
pub const MAX_ALLOWED_REPOS: usize = 64;

/// Directory names skipped during nested repository discovery.
pub const IGNORED_SCAN_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    "dist",
    "build",
    ".next",
    ".nuxt",
    "vendor",
    ".venv",
    "venv",
    "__pycache__",
    ".turbo",
    ".cache",
    "Pods",
    "DerivedData",
];

/// Bounds for nested repository discovery inside a workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoScanPolicy {
    pub max_depth: usize,
    pub max_repos: usize,
    pub max_visited_dirs: usize,
}

impl Default for RepoScanPolicy {
    fn default() -> Self {
        Self {
            max_depth: DEFAULT_MAX_DEPTH,
            max_repos: DEFAULT_MAX_REPOS,
            max_visited_dirs: DEFAULT_MAX_VISITED_DIRS,
        }
    }
}

/// Reason a repository scan stopped before traversing the whole workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ScanLimitKind {
    MaxRepos,
    MaxVisitedDirs,
}

/// A Git repository or worktree discovered inside a workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredRepo {
    pub rel_path: String,
    pub name: String,
    pub is_root: bool,
    pub is_worktree: bool,
}

/// Result of scanning a workspace directory for Git repositories.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoDiscoveryReport {
    pub repos: Vec<DiscoveredRepo>,
    pub limit_hit: Option<ScanLimitKind>,
    pub visited_dirs: usize,
}

/// Parsed branch and working-tree counts from `git status --porcelain=v2 --branch`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoStatusCounts {
    pub branch: Option<String>,
    pub detached: bool,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub staged: u32,
    pub unstaged: u32,
    pub untracked: u32,
    pub conflicted: u32,
    pub clean: bool,
}

/// Aggregated status entry for a single repository in a workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MultiRepoEntry {
    pub rel_path: String,
    pub name: String,
    pub is_root: bool,
    pub is_worktree: bool,
    pub status: Option<RepoStatusCounts>,
    pub error: Option<String>,
}

/// Aggregated source-control status across all discovered repositories in a workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MultiRepoStatusReport {
    pub repos: Vec<MultiRepoEntry>,
    pub limit_hit: Option<ScanLimitKind>,
    pub visited_dirs: usize,
    pub dirty_repos: usize,
}

/// Discover Git repositories and linked worktrees below `root` using bounded iterative BFS.
///
/// Symlinks are never followed, ignored directories in [`IGNORED_SCAN_DIRS`] are not
/// descended into, and discovered entries are sorted deterministically by `rel_path`
/// with the workspace root (`""`) first.
#[must_use]
pub fn discover_nested_repos(root: &Path, policy: &RepoScanPolicy) -> RepoDiscoveryReport {
    if !std::fs::metadata(root).is_ok_and(|meta| meta.is_dir()) {
        return RepoDiscoveryReport {
            repos: Vec::new(),
            limit_hit: None,
            visited_dirs: 0,
        };
    }

    let max_depth = policy.max_depth.min(MAX_ALLOWED_DEPTH);
    let max_repos = policy.max_repos.min(MAX_ALLOWED_REPOS);
    let max_visited_dirs = policy.max_visited_dirs;

    let mut repos = Vec::new();
    let mut visited_dirs = 0usize;
    let mut limit_hit = None;
    let mut queue = VecDeque::new();
    queue.push_back((root.to_path_buf(), 0usize));

    while let Some((dir, depth)) = queue.pop_front() {
        if visited_dirs >= max_visited_dirs {
            limit_hit = Some(ScanLimitKind::MaxVisitedDirs);
            break;
        }
        visited_dirs += 1;

        if let Some(is_worktree) = detect_git_marker(&dir) {
            if repos.len() >= max_repos {
                limit_hit = Some(ScanLimitKind::MaxRepos);
                break;
            }
            let is_root = depth == 0;
            let rel_path = if is_root {
                String::new()
            } else {
                relative_repo_path(root, &dir)
            };
            repos.push(DiscoveredRepo {
                rel_path,
                name: dir_display_name(&dir),
                is_root,
                is_worktree,
            });
        }

        if depth >= max_depth {
            continue;
        }

        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut children = Vec::new();
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() || !file_type.is_dir() {
                continue;
            }
            let file_name = entry.file_name();
            if let Some(name) = file_name.to_str()
                && IGNORED_SCAN_DIRS.contains(&name)
            {
                continue;
            }
            children.push(entry.path());
        }
        children.sort();
        for child in children {
            queue.push_back((child, depth + 1));
        }
    }

    repos.sort_by(|left, right| left.rel_path.cmp(&right.rel_path));
    RepoDiscoveryReport {
        repos,
        limit_hit,
        visited_dirs,
    }
}

/// Parse `git status --porcelain=v2 --branch` output in a single pass without regexes.
#[must_use]
pub fn parse_porcelain_v2_status(stdout: &str) -> RepoStatusCounts {
    let mut counts = RepoStatusCounts::default();

    for line in stdout.lines() {
        if let Some(head) = line.strip_prefix("# branch.head ") {
            let trimmed = head.trim();
            if trimmed == "(detached)" {
                counts.detached = true;
                counts.branch = None;
            } else if !trimmed.is_empty() {
                counts.detached = false;
                counts.branch = Some(trimmed.to_string());
            }
        } else if let Some(upstream) = line.strip_prefix("# branch.upstream ") {
            let trimmed = upstream.trim();
            if !trimmed.is_empty() {
                counts.upstream = Some(trimmed.to_string());
            }
        } else if let Some(ab) = line.strip_prefix("# branch.ab ") {
            let mut parts = ab.split_whitespace();
            if let (Some(ahead_raw), Some(behind_raw)) = (parts.next(), parts.next()) {
                if let Some(ahead) = ahead_raw
                    .strip_prefix('+')
                    .and_then(|value| value.parse::<u32>().ok())
                {
                    counts.ahead = ahead;
                }
                if let Some(behind) = behind_raw
                    .strip_prefix('-')
                    .and_then(|value| value.parse::<u32>().ok())
                {
                    counts.behind = behind;
                }
            }
        } else if let Some(rest) = line.strip_prefix("1 ").or_else(|| line.strip_prefix("2 ")) {
            let mut chars = rest.chars();
            if let (Some(index_state), Some(worktree_state)) = (chars.next(), chars.next()) {
                if index_state != '.' && !index_state.is_whitespace() {
                    counts.staged = counts.staged.saturating_add(1);
                }
                if worktree_state != '.' && !worktree_state.is_whitespace() {
                    counts.unstaged = counts.unstaged.saturating_add(1);
                }
            }
        } else if line.starts_with("u ") {
            counts.conflicted = counts.conflicted.saturating_add(1);
        } else if line.starts_with("? ") {
            counts.untracked = counts.untracked.saturating_add(1);
        }
    }

    counts.clean = counts.staged == 0
        && counts.unstaged == 0
        && counts.untracked == 0
        && counts.conflicted == 0;
    counts
}

fn detect_git_marker(dir: &Path) -> Option<bool> {
    let marker = dir.join(".git");
    let meta = std::fs::symlink_metadata(&marker).ok()?;
    if meta.file_type().is_symlink() {
        return None;
    }
    if meta.is_dir() {
        Some(false)
    } else if meta.is_file() {
        Some(true)
    } else {
        None
    }
}

fn relative_repo_path(root: &Path, dir: &Path) -> String {
    let Ok(rel) = dir.strip_prefix(root) else {
        return String::new();
    };
    rel.components()
        .filter_map(|component| match component {
            Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn dir_display_name(dir: &Path) -> String {
    dir.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| dir.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovers_root_nested_and_worktree_repos_sorted() {
        let root = tempfile::tempdir().expect("temp workspace");
        std::fs::create_dir(root.path().join(".git")).expect("root git dir");
        std::fs::create_dir_all(root.path().join("services/api/.git")).expect("api git dir");
        std::fs::create_dir_all(root.path().join("apps/web")).expect("web dir");
        std::fs::write(
            root.path().join("apps/web/.git"),
            "gitdir: ../../.git/worktrees/web\n",
        )
        .expect("worktree git pointer");

        let report = discover_nested_repos(root.path(), &RepoScanPolicy::default());
        assert_eq!(report.limit_hit, None);
        assert_eq!(report.repos.len(), 3);
        assert_eq!(
            report.repos[0],
            DiscoveredRepo {
                rel_path: String::new(),
                name: dir_display_name(root.path()),
                is_root: true,
                is_worktree: false,
            }
        );
        assert_eq!(
            report.repos[1],
            DiscoveredRepo {
                rel_path: "apps/web".to_string(),
                name: "web".to_string(),
                is_root: false,
                is_worktree: true,
            }
        );
        assert_eq!(
            report.repos[2],
            DiscoveredRepo {
                rel_path: "services/api".to_string(),
                name: "api".to_string(),
                is_root: false,
                is_worktree: false,
            }
        );
    }

    #[test]
    fn skips_ignored_scan_directories() {
        let root = tempfile::tempdir().expect("temp workspace");
        for ignored in IGNORED_SCAN_DIRS {
            if *ignored == ".git" {
                continue;
            }
            std::fs::create_dir_all(root.path().join(ignored).join("nested/.git"))
                .expect("ignored repo");
        }
        std::fs::create_dir_all(root.path().join("kept/.git")).expect("kept repo");

        let report = discover_nested_repos(root.path(), &RepoScanPolicy::default());
        assert_eq!(report.limit_hit, None);
        assert_eq!(report.repos.len(), 1);
        assert_eq!(report.repos[0].rel_path, "kept");
        assert_eq!(report.visited_dirs, 2);
    }

    #[test]
    fn enforces_max_depth_and_clamps_to_allowed_ceiling() {
        let root = tempfile::tempdir().expect("temp workspace");
        std::fs::create_dir_all(root.path().join("d1/d2/d3/.git")).expect("depth 3 repo");

        let shallow = discover_nested_repos(
            root.path(),
            &RepoScanPolicy {
                max_depth: 2,
                ..RepoScanPolicy::default()
            },
        );
        assert!(shallow.repos.is_empty());

        let deep = discover_nested_repos(
            root.path(),
            &RepoScanPolicy {
                max_depth: 3,
                ..RepoScanPolicy::default()
            },
        );
        assert_eq!(deep.repos.len(), 1);
        assert_eq!(deep.repos[0].rel_path, "d1/d2/d3");

        let too_deep_path = root.path().join("a/b/c/d/e/f/g/h/i/.git");
        std::fs::create_dir_all(&too_deep_path).expect("depth 9 repo");
        let clamped = discover_nested_repos(
            root.path(),
            &RepoScanPolicy {
                max_depth: 99,
                ..RepoScanPolicy::default()
            },
        );
        assert!(
            clamped
                .repos
                .iter()
                .all(|repo| repo.rel_path != "a/b/c/d/e/f/g/h/i")
        );
    }

    #[test]
    fn enforces_max_repos_limit() {
        let root = tempfile::tempdir().expect("temp workspace");
        std::fs::create_dir_all(root.path().join("a/.git")).expect("repo a");
        std::fs::create_dir_all(root.path().join("b/.git")).expect("repo b");

        let exact = discover_nested_repos(
            root.path(),
            &RepoScanPolicy {
                max_repos: 2,
                ..RepoScanPolicy::default()
            },
        );
        assert_eq!(exact.repos.len(), 2);
        assert_eq!(exact.limit_hit, None);

        std::fs::create_dir_all(root.path().join("c/.git")).expect("repo c");
        let capped = discover_nested_repos(
            root.path(),
            &RepoScanPolicy {
                max_repos: 2,
                ..RepoScanPolicy::default()
            },
        );
        assert_eq!(capped.repos.len(), 2);
        assert_eq!(capped.limit_hit, Some(ScanLimitKind::MaxRepos));
    }

    #[test]
    fn enforces_max_visited_dirs_limit() {
        let root = tempfile::tempdir().expect("temp workspace");
        std::fs::create_dir(root.path().join("a")).expect("dir a");
        std::fs::create_dir(root.path().join("b")).expect("dir b");
        std::fs::create_dir(root.path().join("c")).expect("dir c");

        let report = discover_nested_repos(
            root.path(),
            &RepoScanPolicy {
                max_visited_dirs: 2,
                ..RepoScanPolicy::default()
            },
        );
        assert_eq!(report.visited_dirs, 2);
        assert_eq!(report.limit_hit, Some(ScanLimitKind::MaxVisitedDirs));
    }

    #[cfg(unix)]
    #[test]
    fn skips_symlink_directories_and_symlink_git_markers_without_cycling() {
        use std::os::unix::fs::symlink;

        let root = tempfile::tempdir().expect("temp workspace");
        std::fs::create_dir_all(root.path().join("real/.git")).expect("real repo");
        symlink(root.path(), root.path().join("loop-back")).expect("cycle symlink");
        std::fs::create_dir(root.path().join("linked-marker")).expect("linked marker dir");
        symlink(
            root.path().join("real/.git"),
            root.path().join("linked-marker/.git"),
        )
        .expect("git symlink");

        let report = discover_nested_repos(root.path(), &RepoScanPolicy::default());
        assert_eq!(report.limit_hit, None);
        assert_eq!(report.repos.len(), 1);
        assert_eq!(report.repos[0].rel_path, "real");
    }

    #[test]
    fn handles_missing_or_non_directory_root() {
        let temp = tempfile::tempdir().expect("temp dir");
        let missing = temp.path().join("does-not-exist");
        let missing_report = discover_nested_repos(&missing, &RepoScanPolicy::default());
        assert!(missing_report.repos.is_empty());
        assert_eq!(missing_report.limit_hit, None);
        assert_eq!(missing_report.visited_dirs, 0);

        let file_path = temp.path().join("plain-file.txt");
        std::fs::write(&file_path, "hello").expect("write file");
        let file_report = discover_nested_repos(&file_path, &RepoScanPolicy::default());
        assert!(file_report.repos.is_empty());
        assert_eq!(file_report.visited_dirs, 0);
    }

    #[test]
    fn parses_porcelain_v2_branch_and_dirty_counts() {
        let porcelain = "\
# branch.oid 0123456789abcdef0123456789abcdef01234567
# branch.head feat/multi-repo
# branch.upstream origin/feat/multi-repo
# branch.ab +3 -2
1 M. N... 100644 100644 100644 1111 2222 src/staged_only.rs
1 .M N... 100644 100644 100644 1111 1111 src/unstaged_only.rs
1 MM N... 100644 100644 100644 1111 2222 src/both.rs
2 R. N... 100644 100644 100644 1111 2222 R100 src/new.rs\tsrc/old.rs
2 RM N... 100644 100644 100644 1111 2222 R100 src/r2.rs\tsrc/o2.rs
u UU N... 100644 100644 100644 100644 1111 2222 3333 src/conflict.rs
? untracked.txt
! ignored.log
";
        let counts = parse_porcelain_v2_status(porcelain);
        assert_eq!(
            counts,
            RepoStatusCounts {
                branch: Some("feat/multi-repo".to_string()),
                detached: false,
                upstream: Some("origin/feat/multi-repo".to_string()),
                ahead: 3,
                behind: 2,
                staged: 4,
                unstaged: 3,
                untracked: 1,
                conflicted: 1,
                clean: false,
            }
        );
    }

    #[test]
    fn parses_porcelain_v2_detached_and_clean() {
        let porcelain = "\
# branch.oid 0123456789abcdef0123456789abcdef01234567
# branch.head (detached)
";
        let counts = parse_porcelain_v2_status(porcelain);
        assert_eq!(
            counts,
            RepoStatusCounts {
                branch: None,
                detached: true,
                upstream: None,
                ahead: 0,
                behind: 0,
                staged: 0,
                unstaged: 0,
                untracked: 0,
                conflicted: 0,
                clean: true,
            }
        );
    }

    #[test]
    fn serializes_reports_with_camel_case_fields() {
        let report = MultiRepoStatusReport {
            repos: vec![MultiRepoEntry {
                rel_path: "apps/api".to_string(),
                name: "api".to_string(),
                is_root: false,
                is_worktree: true,
                status: Some(RepoStatusCounts {
                    branch: Some("main".to_string()),
                    clean: true,
                    ..RepoStatusCounts::default()
                }),
                error: None,
            }],
            limit_hit: Some(ScanLimitKind::MaxVisitedDirs),
            visited_dirs: 12,
            dirty_repos: 0,
        };
        let value = serde_json::to_value(report).expect("serialize report");
        assert_eq!(value["limitHit"], "maxVisitedDirs");
        assert_eq!(value["visitedDirs"], 12);
        assert_eq!(value["dirtyRepos"], 0);
        assert_eq!(value["repos"][0]["relPath"], "apps/api");
        assert_eq!(value["repos"][0]["isRoot"], false);
        assert_eq!(value["repos"][0]["isWorktree"], true);
    }
}
