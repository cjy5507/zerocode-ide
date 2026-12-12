//! Multi-repository workspace discovery and porcelain v2 status parsing.
//!
//! Workspaces often hold more than one Git checkout — a monorepo root with
//! nested independent repositories, linked worktrees, or a plain parent folder
//! containing several projects. This module provides bounded, iterative
//! discovery and a zero-regex single-pass parser for `git status --porcelain=v2 --branch`.

use std::collections::VecDeque;
use std::path::{Component, Path, PathBuf};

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

const MAX_GITFILE_BYTES: usize = 4096;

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
    /// Maximum directory depth below the workspace root to descend (clamped to [`MAX_ALLOWED_DEPTH`]).
    pub max_depth: usize,
    /// Maximum number of repositories collected in one scan (clamped to [`MAX_ALLOWED_REPOS`]).
    pub max_repos: usize,
    /// Maximum number of directories visited before stopping traversal.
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

impl RepoScanPolicy {
    /// Return a copy of this policy clamped to the hard discovery ceilings.
    #[must_use]
    pub fn normalized(self) -> Self {
        Self {
            max_depth: self.max_depth.min(MAX_ALLOWED_DEPTH),
            max_repos: self.max_repos.min(MAX_ALLOWED_REPOS),
            max_visited_dirs: self.max_visited_dirs,
        }
    }
}

/// Reason a repository scan stopped before traversing the whole workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ScanLimitKind {
    /// Traversal stopped after reaching `max_repos`.
    MaxRepos,
    /// Traversal stopped after visiting `max_visited_dirs` directories.
    MaxVisitedDirs,
}

/// A Git repository or worktree discovered inside a workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredRepo {
    /// Slash-separated path relative to the scanned root (`""` for the root itself).
    pub rel_path: String,
    /// Exact filesystem path to the repository directory (omitted from JSON wire format).
    #[serde(skip)]
    pub path: PathBuf,
    /// Display name derived from the repository folder name.
    pub name: String,
    /// Whether this repository sits at the scanned workspace root.
    pub is_root: bool,
    /// Whether the repository uses a `.git` file pointer rather than a `.git` directory.
    pub is_worktree: bool,
    /// Whether automatic `git status` is allowed without extra user confirmation.
    ///
    /// `true` only for the workspace root or a linked worktree `.git` file whose
    /// `gitdir: ` target resolves to a direct child of the root repository's
    /// `.git/worktrees` directory whose `gitdir` back-pointer resolves to that
    /// entry's `.git` file. Independent nested repositories, submodules, and
    /// repositories under a non-git container root always set this to `false`.
    #[serde(default)]
    pub trusted_for_auto_status: bool,
    /// Verified canonical gitdir for trusted linked worktrees (`None` for root and untrusted entries).
    #[serde(skip)]
    pub trusted_git_dir: Option<PathBuf>,
}

/// Result of scanning a workspace directory for Git repositories.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoDiscoveryReport {
    /// Discovered repositories sorted deterministically by `rel_path` with the root first.
    pub repos: Vec<DiscoveredRepo>,
    /// Optional traversal limit hit before exploring the full workspace.
    pub limit_hit: Option<ScanLimitKind>,
    /// Total number of directories inspected during discovery.
    pub visited_dirs: usize,
}

/// Parsed branch and working-tree counts from `git status --porcelain=v2 --branch`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoStatusCounts {
    /// Active branch name, or `None` when `HEAD` is detached or unborn.
    pub branch: Option<String>,
    /// Whether `HEAD` is detached.
    pub detached: bool,
    /// Configured upstream tracking branch name, if any.
    pub upstream: Option<String>,
    /// Commits ahead of the configured upstream branch.
    pub ahead: u32,
    /// Commits behind the configured upstream branch.
    pub behind: u32,
    /// Number of tracked entries with staged index changes.
    pub staged: u32,
    /// Number of tracked entries with unstaged working-tree changes.
    pub unstaged: u32,
    /// Number of untracked entries reported by `git status --porcelain=v2`
    /// (collapsed untracked directories count as a single entry).
    pub untracked: u32,
    /// Number of unmerged/conflicted entries.
    pub conflicted: u32,
    /// Whether `staged`, `unstaged`, `untracked`, and `conflicted` are all zero.
    pub clean: bool,
}

/// Aggregated status entry for a single repository in a workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MultiRepoEntry {
    /// Slash-separated path relative to the workspace root (`""` for the root itself).
    pub rel_path: String,
    /// Display name derived from the repository folder name.
    pub name: String,
    /// Whether this repository sits at the scanned workspace root.
    pub is_root: bool,
    /// Whether the repository uses a `.git` file pointer rather than a `.git` directory.
    pub is_worktree: bool,
    /// Parsed `git status` counts when a trusted repository probe succeeded.
    pub status: Option<RepoStatusCounts>,
    /// Error message when a trusted repository probe failed, timed out, or exceeded output limits.
    pub error: Option<String>,
    /// Whether automatic `git status` was deferred because the repository is outside the root trust boundary.
    #[serde(default)]
    pub status_skipped_untrusted: bool,
}

/// Aggregated source-control status across all discovered repositories in a workspace.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MultiRepoStatusReport {
    /// Aggregated status entries for all discovered repositories.
    pub repos: Vec<MultiRepoEntry>,
    /// Optional traversal limit hit before exploring the full workspace.
    pub limit_hit: Option<ScanLimitKind>,
    /// Total number of directories inspected during discovery.
    pub visited_dirs: usize,
    /// Number of probed repositories whose parsed status has `clean == false`.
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

    let policy = policy.normalized();
    let max_depth = policy.max_depth;
    let max_repos = policy.max_repos;
    let max_visited_dirs = policy.max_visited_dirs;
    let root_git_dir = resolve_root_git_dir(root);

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
            let (trusted_for_auto_status, trusted_git_dir) = if is_root {
                (true, None)
            } else if is_worktree {
                match is_trusted_git_pointer(&dir, root_git_dir.as_deref()) {
                    Some(git_dir) => (true, Some(git_dir)),
                    None => (false, None),
                }
            } else {
                (false, None)
            };
            repos.push(DiscoveredRepo {
                rel_path,
                path: dir.clone(),
                name: dir_display_name(&dir),
                is_root,
                is_worktree,
                trusted_for_auto_status,
                trusted_git_dir,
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

    repos.sort_by(|left, right| {
        left.rel_path
            .cmp(&right.rel_path)
            .then_with(|| left.path.cmp(&right.path))
    });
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

fn resolve_root_git_dir(root: &Path) -> Option<PathBuf> {
    let marker = root.join(".git");
    let meta = std::fs::symlink_metadata(&marker).ok()?;
    if meta.file_type().is_symlink() {
        return None;
    }
    if meta.is_dir() {
        std::fs::canonicalize(&marker).ok()
    } else if meta.is_file() {
        read_gitdir_target(&marker)
    } else {
        None
    }
}

fn is_trusted_git_pointer(entry_dir: &Path, root_git_dir: Option<&Path>) -> Option<PathBuf> {
    let root_git_dir = root_git_dir?;
    let worktrees_path = root_git_dir.join("worktrees");
    let wt_meta = std::fs::symlink_metadata(&worktrees_path).ok()?;
    if wt_meta.file_type().is_symlink() || !wt_meta.is_dir() {
        return None;
    }
    let worktrees_dir = std::fs::canonicalize(&worktrees_path).ok()?;

    let dot_git = entry_dir.join(".git");
    let target = read_gitdir_target(&dot_git)?;
    if target.parent() != Some(worktrees_dir.as_path()) {
        return None;
    }

    let back_pointer_raw = read_bounded_git_line(&target.join("gitdir"))?;
    let back_pointer = resolve_canonical_git_path(&target, &back_pointer_raw)?;
    let expected_dot_git = std::fs::canonicalize(&dot_git).ok()?;
    (back_pointer == expected_dot_git).then_some(target)
}

fn read_gitdir_target(dot_git: &Path) -> Option<PathBuf> {
    let text = read_bounded_git_line(dot_git)?;
    let raw_target = text.strip_prefix("gitdir: ")?;
    let base_dir = dot_git.parent()?;
    resolve_canonical_git_path(base_dir, raw_target)
}

fn read_bounded_git_line(path: &Path) -> Option<String> {
    use std::io::Read;

    let link_meta = std::fs::symlink_metadata(path).ok()?;
    if link_meta.file_type().is_symlink() {
        return None;
    }
    let file = crate::orchestration::text_file::open_plain(path).ok()?;
    let file_meta = file.metadata().ok()?;
    if !file_meta.file_type().is_file() || file_meta.len() > MAX_GITFILE_BYTES as u64 {
        return None;
    }
    let mut bytes = Vec::new();
    file.take((MAX_GITFILE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > MAX_GITFILE_BYTES {
        return None;
    }
    while matches!(bytes.last(), Some(b'\n' | b'\r')) {
        bytes.pop();
    }
    let text = String::from_utf8(bytes).ok()?;
    if text.contains(['\n', '\r', '\0']) {
        return None;
    }
    Some(text)
}

fn resolve_canonical_git_path(base_dir: &Path, raw_target: &str) -> Option<PathBuf> {
    if raw_target.is_empty() {
        return None;
    }
    let target = Path::new(raw_target);
    let joined = if target.is_absolute() {
        target.to_path_buf()
    } else {
        base_dir.join(target)
    };
    std::fs::canonicalize(joined).ok()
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
        std::fs::create_dir_all(root.path().join(".git/worktrees/web")).expect("root git dir");
        std::fs::create_dir_all(root.path().join("services/api/.git")).expect("api git dir");
        std::fs::create_dir_all(root.path().join("apps/web")).expect("web dir");
        std::fs::write(
            root.path().join(".git/worktrees/web/gitdir"),
            format!("{}\n", root.path().join("apps/web/.git").display()),
        )
        .expect("worktree back-pointer");
        std::fs::write(
            root.path().join("apps/web/.git"),
            "gitdir: ../../.git/worktrees/web\n",
        )
        .expect("worktree git pointer");

        let expected_web_git_dir = std::fs::canonicalize(root.path().join(".git/worktrees/web"))
            .expect("canonical gitdir");
        let report = discover_nested_repos(root.path(), &RepoScanPolicy::default());
        assert_eq!(report.limit_hit, None);
        assert_eq!(report.repos.len(), 3);
        assert_eq!(
            report.repos[0],
            DiscoveredRepo {
                rel_path: String::new(),
                path: root.path().to_path_buf(),
                name: dir_display_name(root.path()),
                is_root: true,
                is_worktree: false,
                trusted_for_auto_status: true,
                trusted_git_dir: None,
            }
        );
        assert_eq!(
            report.repos[1],
            DiscoveredRepo {
                rel_path: "apps/web".to_string(),
                path: root.path().join("apps/web"),
                name: "web".to_string(),
                is_root: false,
                is_worktree: true,
                trusted_for_auto_status: true,
                trusted_git_dir: Some(expected_web_git_dir),
            }
        );
        assert_eq!(
            report.repos[2],
            DiscoveredRepo {
                rel_path: "services/api".to_string(),
                path: root.path().join("services/api"),
                name: "api".to_string(),
                is_root: false,
                is_worktree: false,
                trusted_for_auto_status: false,
                trusted_git_dir: None,
            }
        );

        let wire = serde_json::to_value(&report.repos[1]).expect("serialize DiscoveredRepo");
        assert!(wire.get("path").is_none());
        assert!(wire.get("trustedGitDir").is_none());
        assert_eq!(wire["trustedForAutoStatus"], true);
    }

    #[test]
    fn trusts_only_root_and_git_pointers_strictly_inside_root_git_dir() {
        let workspace = tempfile::tempdir().expect("temp workspace");
        let root = workspace.path().join("root");
        let outside = workspace.path().join("evil-gitdir");
        std::fs::create_dir_all(&outside).expect("outside gitdir");
        std::fs::create_dir_all(root.join(".git/worktrees/wt-a")).expect("worktree gitdir");
        std::fs::create_dir_all(root.join(".git/modules/sub-a")).expect("submodule gitdir");

        std::fs::create_dir_all(root.join("worktrees/wt-a")).expect("wt dir");
        std::fs::write(
            root.join(".git/worktrees/wt-a/gitdir"),
            format!("{}\n", root.join("worktrees/wt-a/.git").display()),
        )
        .expect("wt back-pointer");
        std::fs::write(
            root.join("worktrees/wt-a/.git"),
            "gitdir: ../../.git/worktrees/wt-a\n",
        )
        .expect("wt pointer");

        std::fs::create_dir_all(root.join("deps/sub-a")).expect("sub dir");
        std::fs::write(
            root.join("deps/sub-a/.git"),
            "gitdir: ../../.git/modules/sub-a\n",
        )
        .expect("sub pointer");

        std::fs::create_dir_all(root.join("nested/independent/.git"))
            .expect("independent nested git dir");

        std::fs::create_dir_all(root.join("crafted/rel-escape")).expect("rel escape dir");
        std::fs::write(
            root.join("crafted/rel-escape/.git"),
            "gitdir: ../../../evil-gitdir\n",
        )
        .expect("rel escape pointer");

        std::fs::create_dir_all(root.join("crafted/abs-escape")).expect("abs escape dir");
        std::fs::write(
            root.join("crafted/abs-escape/.git"),
            format!("gitdir: {}\n", outside.display()),
        )
        .expect("abs escape pointer");

        std::fs::create_dir_all(root.join("crafted/self-root")).expect("self root dir");
        std::fs::write(root.join("crafted/self-root/.git"), "gitdir: ../../.git\n")
            .expect("self root pointer");

        let report = discover_nested_repos(&root, &RepoScanPolicy::default());
        let trust_by_rel: std::collections::BTreeMap<&str, bool> = report
            .repos
            .iter()
            .map(|repo| (repo.rel_path.as_str(), repo.trusted_for_auto_status))
            .collect();

        assert_eq!(trust_by_rel.get(""), Some(&true));
        assert_eq!(trust_by_rel.get("worktrees/wt-a"), Some(&true));
        assert_eq!(trust_by_rel.get("deps/sub-a"), Some(&false));
        assert_eq!(trust_by_rel.get("nested/independent"), Some(&false));
        assert_eq!(trust_by_rel.get("crafted/rel-escape"), Some(&false));
        assert_eq!(trust_by_rel.get("crafted/abs-escape"), Some(&false));
        assert_eq!(trust_by_rel.get("crafted/self-root"), Some(&false));
    }

    #[test]
    fn rejects_m2_a_gitdir_whitespace_multiline_and_non_worktree_payloads() {
        let workspace = tempfile::tempdir().expect("temp workspace");
        let root = workspace.path().join("root");
        std::fs::create_dir_all(root.join(".git/objects")).expect("root objects");
        std::fs::create_dir_all(root.join(".git/worktrees/wtx")).expect("root worktree");

        let payloads = [
            ("evil-space", "gitdir: p \n"),
            ("evil-double-space", "gitdir:  p\n"),
            ("evil-tab", "gitdir: p\t\n"),
            ("evil-multiline", "gitdir: p\nX\n"),
            ("evil-objects", "gitdir: ../.git/objects\n"),
            #[cfg(unix)]
            ("evil-wt-space", "gitdir: ../.git/worktrees/wtx \n"),
            ("evil-wt-double-space", "gitdir:  ../.git/worktrees/wtx\n"),
            ("evil-wt-tab", "gitdir: ../.git/worktrees/wtx\t\n"),
            ("evil-wt-multiline", "gitdir: ../.git/worktrees/wtx\nX\n"),
        ];

        for (dir_name, content) in &payloads {
            let entry = root.join(dir_name);
            std::fs::create_dir_all(entry.join("p")).expect("decoy p dir");
            std::fs::write(entry.join(".git"), content).expect("write crafted .git");
        }
        #[cfg(unix)]
        std::fs::write(
            root.join(".git/worktrees/wtx/gitdir"),
            format!("{}\n", root.join("evil-wt-space/.git").display()),
        )
        .expect("back-pointer");

        let report = discover_nested_repos(&root, &RepoScanPolicy::default());
        for (dir_name, _) in &payloads {
            let entry = report
                .repos
                .iter()
                .find(|repo| repo.rel_path == *dir_name)
                .unwrap_or_else(|| panic!("{dir_name} discovered"));
            assert!(
                !entry.trusted_for_auto_status,
                "{dir_name} must not be trusted"
            );
            assert_eq!(entry.trusted_git_dir, None);
        }
    }

    #[cfg(unix)]
    #[test]
    fn rejects_m2_a_symlinked_decoy_payloads() {
        use std::os::unix::fs::symlink;

        let workspace = tempfile::tempdir().expect("temp workspace");
        let root = workspace.path().join("root");
        std::fs::create_dir_all(root.join(".git/objects")).expect("root objects");
        std::fs::create_dir_all(root.join(".git/worktrees/wtx")).expect("root worktree");

        let cases = [
            ("evil-space", "gitdir: p \n"),
            ("evil-lead", "gitdir:  p\n"),
            ("evil-tab", "gitdir: p\t\n"),
            ("evil-newline", "gitdir: p\nX\n"),
            ("evil-objects", "gitdir: ../.git/objects\n"),
        ];
        for (dir_name, content) in cases {
            let entry = root.join(dir_name);
            std::fs::create_dir_all(&entry).expect("entry dir");
            symlink("../.git/worktrees/wtx", entry.join("p")).expect("symlink decoy p");
            std::fs::write(entry.join(".git"), content).expect("write crafted .git");
        }
        std::fs::write(
            root.join(".git/worktrees/wtx/gitdir"),
            format!("{}\n", root.join("evil-space/.git").display()),
        )
        .expect("back-pointer");

        let report = discover_nested_repos(&root, &RepoScanPolicy::default());
        for (dir_name, _) in cases {
            let entry = report
                .repos
                .iter()
                .find(|repo| repo.rel_path == dir_name)
                .unwrap_or_else(|| panic!("{dir_name} discovered"));
            assert!(
                !entry.trusted_for_auto_status,
                "{dir_name} must not be trusted"
            );
            assert_eq!(entry.trusted_git_dir, None);
        }
    }

    #[test]
    fn rejects_m2_b_forged_worktree_pointer_without_matching_back_pointer() {
        let workspace = tempfile::tempdir().expect("temp workspace");
        let root = workspace.path().join("root");
        let wt_git_dir = root.join(".git/worktrees/wtx");
        std::fs::create_dir_all(&wt_git_dir).expect("worktree gitdir");

        std::fs::create_dir_all(root.join("real-wt")).expect("real-wt dir");
        std::fs::write(
            wt_git_dir.join("gitdir"),
            format!("{}\n", root.join("real-wt/.git").display()),
        )
        .expect("real-wt back-pointer");
        std::fs::write(root.join("real-wt/.git"), "gitdir: ../.git/worktrees/wtx\n")
            .expect("real-wt pointer");

        std::fs::create_dir_all(root.join("evil-b")).expect("evil-b dir");
        std::fs::write(root.join("evil-b/.git"), "gitdir: ../.git/worktrees/wtx\n")
            .expect("evil-b forged pointer");

        let report = discover_nested_repos(&root, &RepoScanPolicy::default());
        let real_wt = report
            .repos
            .iter()
            .find(|repo| repo.rel_path == "real-wt")
            .expect("real-wt discovered");
        assert!(real_wt.trusted_for_auto_status);
        assert_eq!(
            real_wt.trusted_git_dir,
            Some(std::fs::canonicalize(&wt_git_dir).expect("canonical wt_git_dir"))
        );

        let evil_b = report
            .repos
            .iter()
            .find(|repo| repo.rel_path == "evil-b")
            .expect("evil-b discovered");
        assert!(!evil_b.trusted_for_auto_status);
        assert_eq!(evil_b.trusted_git_dir, None);
    }

    #[test]
    fn non_git_container_root_never_trusts_child_repos() {
        let container = tempfile::tempdir().expect("temp container");
        std::fs::create_dir_all(container.path().join("repo-a/.git/worktrees/wt"))
            .expect("repo-a git dir");
        std::fs::create_dir_all(container.path().join("wt-b")).expect("wt-b dir");
        std::fs::write(
            container.path().join("wt-b/.git"),
            "gitdir: ../repo-a/.git/worktrees/wt\n",
        )
        .expect("wt-b pointer");

        let report = discover_nested_repos(container.path(), &RepoScanPolicy::default());
        assert_eq!(report.repos.len(), 2);
        assert!(
            report
                .repos
                .iter()
                .all(|repo| !repo.trusted_for_auto_status)
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlink_inside_root_gitdir_pointing_outside_is_untrusted() {
        use std::os::unix::fs::symlink;

        let workspace = tempfile::tempdir().expect("temp workspace");
        let root = workspace.path().join("root");
        let outside = workspace.path().join("outside-gitdir");
        std::fs::create_dir_all(&outside).expect("outside");
        std::fs::create_dir_all(root.join(".git/worktrees")).expect("root worktrees");
        symlink(&outside, root.join(".git/worktrees/escaped")).expect("escape symlink");

        std::fs::create_dir_all(root.join("wt-sym")).expect("wt-sym");
        std::fs::write(
            root.join("wt-sym/.git"),
            "gitdir: ../.git/worktrees/escaped\n",
        )
        .expect("wt-sym pointer");

        let report = discover_nested_repos(&root, &RepoScanPolicy::default());
        let wt_sym = report
            .repos
            .iter()
            .find(|repo| repo.rel_path == "wt-sym")
            .expect("wt-sym discovered");
        assert!(!wt_sym.trusted_for_auto_status);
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
                status_skipped_untrusted: false,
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
        assert_eq!(value["repos"][0]["statusSkippedUntrusted"], false);
    }
}
