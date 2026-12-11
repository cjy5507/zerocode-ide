//! Multi-repo workspace discovery and aggregated SCM status command.

use std::path::Path;
use std::time::Duration;

use tauri::State;
use zerocode_core::host::{Host, Within};
use zerocode_core::multi_repo::{
    DEFAULT_MAX_DEPTH, MAX_ALLOWED_DEPTH, MultiRepoEntry, MultiRepoStatusReport, RepoScanPolicy,
    discover_nested_repos, parse_porcelain_v2_status,
};
use zerocode_shell_state::AppState;

use crate::ShellStateExt;

const MULTI_REPO_GIT_TIMEOUT: Duration = Duration::from_secs(3);
const MULTI_REPO_MAX_BYTES: usize = 2 * 1024 * 1024;

/// Discover repositories inside `root` and read their porcelain v2 status
/// through bounded lock-free Git invocations.
pub(crate) fn collect_multi_repo_status(
    root: &Path,
    max_depth: Option<usize>,
) -> MultiRepoStatusReport {
    let policy = RepoScanPolicy {
        max_depth: max_depth
            .unwrap_or(DEFAULT_MAX_DEPTH)
            .min(MAX_ALLOWED_DEPTH),
        ..RepoScanPolicy::default()
    };
    let discovery = discover_nested_repos(root, &policy);
    let mut dirty_repos = 0usize;
    let mut entries = Vec::with_capacity(discovery.repos.len());

    for repo in discovery.repos {
        let repo_path = if repo.is_root || repo.rel_path.is_empty() {
            root.to_path_buf()
        } else {
            repo.rel_path
                .split('/')
                .fold(root.to_path_buf(), |path, segment| path.join(segment))
        };
        let host = Host::for_workspace(&repo_path);
        let (status, error) = match host.vcs().try_within_max(
            &repo_path,
            &["status", "--porcelain=v2", "--branch"],
            MULTI_REPO_GIT_TIMEOUT,
            Some(MULTI_REPO_MAX_BYTES),
        ) {
            Within::Said(stdout) => {
                let parsed = parse_porcelain_v2_status(&stdout);
                if !parsed.clean {
                    dirty_repos += 1;
                }
                (Some(parsed), None)
            }
            Within::Refused(stderr) => {
                let trimmed = stderr.trim();
                let message = if trimmed.is_empty() {
                    "git status failed".to_string()
                } else {
                    trimmed.to_string()
                };
                (None, Some(message))
            }
            Within::Silent => (
                None,
                Some("git status timed out or exceeded output limit".to_string()),
            ),
        };

        entries.push(MultiRepoEntry {
            rel_path: repo.rel_path,
            name: repo.name,
            is_root: repo.is_root,
            is_worktree: repo.is_worktree,
            status,
            error,
        });
    }

    MultiRepoStatusReport {
        repos: entries,
        limit_hit: discovery.limit_hit,
        visited_dirs: discovery.visited_dirs,
        dirty_repos,
    }
}

/// Discover nested Git repositories and worktrees in the active workspace and
/// return aggregated branch and working-tree counts for each repository.
#[tauri::command]
pub(crate) async fn scm_multi_repo_status(
    state: State<'_, AppState>,
    max_depth: Option<usize>,
) -> Result<MultiRepoStatusReport, String> {
    let root = state.active_root();
    tauri::async_runtime::spawn_blocking(move || collect_multi_repo_status(&root, max_depth))
        .await
        .map_err(|join| join.to_string())
}
