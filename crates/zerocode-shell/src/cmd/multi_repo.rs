//! Multi-repo workspace discovery and aggregated SCM status command.

use std::path::Path;
use std::time::Duration;

use tauri::State;
use zerocode_core::host::{Host, Within};
use zerocode_core::multi_repo::{
    DEFAULT_MAX_DEPTH, MultiRepoEntry, MultiRepoStatusReport, RepoScanPolicy,
    discover_nested_repos, parse_porcelain_v2_status,
};
use zerocode_shell_state::AppState;

use crate::ShellStateExt;

const MULTI_REPO_GIT_TIMEOUT: Duration = Duration::from_secs(3);
const MULTI_REPO_MAX_BYTES: usize = 2 * 1024 * 1024;

/// Discover repositories inside `root` and read porcelain v2 status for trusted
/// repositories through bounded lock-free Git invocations.
pub(crate) fn collect_multi_repo_status(
    root: &Path,
    max_depth: Option<usize>,
) -> MultiRepoStatusReport {
    if crate::project_runtime::is_whole_filesystem(root) {
        return MultiRepoStatusReport::default();
    }

    let policy = RepoScanPolicy {
        max_depth: max_depth.unwrap_or(DEFAULT_MAX_DEPTH),
        ..RepoScanPolicy::default()
    }
    .normalized();
    let discovery = discover_nested_repos(root, &policy);
    let mut dirty_repos = 0usize;
    let mut entries = Vec::with_capacity(discovery.repos.len());

    for repo in discovery.repos {
        if !repo.trusted_for_auto_status {
            entries.push(MultiRepoEntry {
                rel_path: repo.rel_path,
                name: repo.name,
                is_root: repo.is_root,
                is_worktree: repo.is_worktree,
                status: None,
                error: None,
                status_skipped_untrusted: true,
            });
            continue;
        }

        let host = Host::for_workspace(&repo.path);
        let outcome = if let Some(ref git_dir) = repo.trusted_git_dir {
            match (
                dunce::simplified(git_dir).to_str(),
                dunce::simplified(&repo.path).to_str(),
            ) {
                (Some(git_dir_str), Some(repo_path_str)) => host.vcs().try_within_max(
                    &repo.path,
                    &[
                        "--git-dir",
                        git_dir_str,
                        "--work-tree",
                        repo_path_str,
                        "-c",
                        "core.fsmonitor=false",
                        "status",
                        "--porcelain=v2",
                        "--branch",
                        "--ignore-submodules=all",
                    ],
                    MULTI_REPO_GIT_TIMEOUT,
                    Some(MULTI_REPO_MAX_BYTES),
                ),
                _ => Within::Refused("non-UTF-8 path cannot be passed to git status".to_string()),
            }
        } else if repo.is_root {
            host.vcs().try_within_max(
                &repo.path,
                &[
                    "-c",
                    "core.fsmonitor=false",
                    "status",
                    "--porcelain=v2",
                    "--branch",
                    "--ignore-submodules=all",
                ],
                MULTI_REPO_GIT_TIMEOUT,
                Some(MULTI_REPO_MAX_BYTES),
            )
        } else {
            Within::Refused("trusted worktree missing verified gitdir".to_string())
        };

        let (status, error) = match outcome {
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
            status_skipped_untrusted: false,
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
