use std::path::{Path, PathBuf};

pub const MEMORY_STORE: &str = "memory";
pub const MEMORY_LOCAL_STORE: &str = "memory.local";
pub const MEMORY_INDEX_FILE: &str = "MEMORY.md";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryReadRoot {
    pub dir: PathBuf,
    pub display_prefix: String,
}

#[must_use]
pub fn memory_write_dir(cwd: &Path, local: bool) -> PathBuf {
    global_project_memory_dir(cwd, memory_store_name(local))
}

#[must_use]
pub fn global_project_memory_dir(cwd: &Path, store: &str) -> PathBuf {
    project_memory_dir_under(&crate::default_config_home(), &memory_project_root(cwd), store)
}

/// The memory store directory of the project at `root` under a specific global
/// config root. Writes always target the primary config root via
/// [`global_project_memory_dir`]; this exists so reads can enumerate every
/// canonical one.
fn project_memory_dir_under(config_home: &Path, root: &Path, store: &str) -> PathBuf {
    config_home
        .join("projects")
        .join(crate::config::project_slug(root))
        .join(store)
}

/// Stable logical project root for global memory, by its resolved path: a
/// folder opened through a link is the same project. In a git repository it is
/// the checkout's root, so sessions launched from nested directories share the
/// same durable memories, and a linked worktree's is the checkout it was cut
/// from: a worktree opens on what the project knows, and what is learned in it
/// outlives it. Outside git, the provided cwd remains the project boundary.
#[must_use]
pub fn memory_project_root(cwd: &Path) -> PathBuf {
    let cwd = resolved(cwd);
    resolved(&zerocode_core::git_dir::owning_checkout_of(&cwd).unwrap_or_else(|| checkout_root(&cwd)))
}

/// `path` with its links followed; as it is spelled where they cannot be.
fn resolved(path: &Path) -> PathBuf {
    path.canonicalize().map_or_else(
        |_| path.to_path_buf(),
        |real| core_types::paths::without_verbatim_prefix(&real).into_owned(),
    )
}

/// The nearest checkout at or above `cwd`; `cwd` itself outside git.
fn checkout_root(cwd: &Path) -> PathBuf {
    cwd.ancestors()
        .find(|dir| dir.join(".git").exists())
        .map_or_else(|| cwd.to_path_buf(), Path::to_path_buf)
}

#[must_use]
pub const fn memory_store_name(local: bool) -> &'static str {
    if local {
        MEMORY_LOCAL_STORE
    } else {
        MEMORY_STORE
    }
}

/// Read roots for merged global memory, spanning every canonical global config
/// root (`core_types::paths::zo_global_config_roots()`).
///
/// Ordering encodes conflict precedence for the last-wins merge in
/// [`crate::memory::recall`]: lower-priority roots are emitted first and the
/// primary (highest-priority) root last, so on a slug collision the primary
/// root wins while every unique lower-root entry is still merged in. Within a
/// single root, `memory` precedes `memory.local` so the machine-local overlay
/// keeps overriding the durable store. The stores of the path `cwd` is spelled
/// by, a linked worktree's or a link's, and of that path resolved, where an
/// earlier zo kept what was learned there, come before the shared ones.
#[must_use]
pub fn global_memory_read_roots(cwd: &Path) -> Vec<MemoryReadRoot> {
    // The shared place first, and each once by the name its store has:
    // `/app/.` and `/app` are one path and two names.
    let mut named = std::collections::HashSet::new();
    let mut projects = vec![memory_project_root(cwd), checkout_root(&resolved(cwd)), checkout_root(cwd)];
    projects.retain(|project| named.insert(crate::config::project_slug(project)));
    // `zo_global_config_roots()` is highest-priority first; reverse so the
    // primary root's entries are inserted last (and therefore win).
    let mut config_homes = crate::zo_global_config_roots();
    config_homes.reverse();
    let mut roots = Vec::new();
    for project in projects.iter().rev() {
        for config_home in &config_homes {
            for store in [MEMORY_STORE, MEMORY_LOCAL_STORE] {
                let dir = project_memory_dir_under(config_home, project, store);
                roots.push(MemoryReadRoot {
                    display_prefix: dir.display().to_string(),
                    dir,
                });
            }
        }
    }
    roots
}

#[must_use]
pub fn memory_index_candidates(cwd: &Path) -> Vec<PathBuf> {
    global_memory_read_roots(cwd)
        .into_iter()
        .map(|root| root.dir.join(MEMORY_INDEX_FILE))
        .collect()
}
