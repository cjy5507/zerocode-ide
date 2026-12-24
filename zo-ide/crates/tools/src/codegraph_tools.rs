//! The project's code index (the `codegraph` crate) as zo reads it: a read's
//! neighbours, the place the index lives, and the sweep of old ones. No tool
//! of the model is here.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, TryLockError};

use codegraph::{CodeGraph, DEFAULT_CACHE_FILE_NAME};
use runtime::file_neighbours::MAX_NEIGHBOURS;

use crate::ToolError;

const CODEGRAPH_CACHE_DIR_NAME: &str = "codegraph";

/// What the index adds to a file read's neighbour list: the files defining
/// names the read file uses, and the test files using names it defines,
/// absolute and most referenced first.
#[derive(Debug, Default)]
pub(crate) struct IndexNeighbours {
    pub(crate) uses: Vec<PathBuf>,
    pub(crate) tested_by: Vec<PathBuf>,
}

/// The index's neighbours for `file`, when the session already holds an
/// index of this workspace or one was already built on disk. A read never
/// builds an index, never walks the workspace, and never waits: if
/// another read holds the slot, this one goes without.
pub(crate) fn neighbours_for_read(
    slot: &Mutex<Option<CodeGraph>>,
    cwd: Option<&Path>,
    workspace_root: Option<&Path>,
    file: &Path,
) -> Option<IndexNeighbours> {
    let root = index_root(cwd, workspace_root).ok()?;
    let relative = file.strip_prefix(&root).ok()?;
    let mut slot = match slot.try_lock() {
        Ok(slot) => slot,
        Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
        Err(TryLockError::WouldBlock) => return None,
    };
    match slot.as_ref() {
        Some(graph) if graph.workspace_root() != root => return None,
        Some(_) => {}
        None => *slot = CodeGraph::open_existing(&root, codegraph_cache_path(&root)).ok()?,
    }
    let links = slot
        .as_mut()?
        .file_links(relative, MAX_NEIGHBOURS)
        .ok()??;
    Some(IndexNeighbours {
        uses: links.uses.iter().map(|linked| root.join(&linked.file)).collect(),
        tested_by: links
            .used_by
            .iter()
            .filter(|linked| linked.test)
            .map(|linked| root.join(&linked.file))
            .collect(),
    })
}

/// Where a workspace's index lives: the project's zo state, never the tree.
/// A read's neighbours and `zo vault code` open this one file.
#[must_use]
pub fn codegraph_cache_path(root: &Path) -> PathBuf {
    runtime::zo_project_state_dir(root)
        .join(CODEGRAPH_CACHE_DIR_NAME)
        .join(DEFAULT_CACHE_FILE_NAME)
}

/// The retention sweep's pass over the code graph caches of every project
/// under `projects_root` (`<home>/projects/<slug>/state/codegraph`): each
/// cache an earlier version wrote ([`codegraph::LEGACY_CACHE_FILE_NAMES`],
/// which nothing reads) that nobody wrote since `cutoff`. The current index
/// ([`DEFAULT_CACHE_FILE_NAME`]) and its WAL files stay whatever their age,
/// and so do the folders: none is removed by its path. A project, state or
/// cache folder that is a link (a Windows junction reads as one) is passed
/// over, and each file goes through a walk from `projects_root` that follows
/// no link ([`runtime::secure_fs::remove_file_no_symlink`]). Answers the
/// files removed and their bytes.
#[must_use]
pub fn prune_old_codegraph_caches_under(projects_root: &Path, cutoff: std::time::SystemTime) -> (usize, u64) {
    let mut removed = (0, 0);
    let Ok(projects) = fs::read_dir(projects_root) else {
        return removed;
    };
    for project in projects.flatten() {
        let state_dir = runtime::project_state_dir_in(projects_root, project.file_name());
        let caches = state_dir.join(CODEGRAPH_CACHE_DIR_NAME);
        if ![project.path().as_path(), state_dir.as_path(), caches.as_path()].into_iter().all(is_real_dir) {
            continue;
        }
        for name in codegraph::LEGACY_CACHE_FILE_NAMES {
            let file = caches.join(name);
            let Ok(metadata) = fs::symlink_metadata(&file) else {
                continue;
            };
            let stale = metadata.is_file() && metadata.modified().is_ok_and(|modified| modified < cutoff);
            let gone = stale
                && file.strip_prefix(projects_root).is_ok_and(|relative| {
                    runtime::secure_fs::remove_file_no_symlink(projects_root, relative).is_ok()
                });
            if gone {
                removed.0 += 1;
                removed.1 += metadata.len();
            }
        }
    }
    removed
}

/// Whether `path` is a folder itself — not a link to one, nor a Windows
/// junction (both read as links here).
fn is_real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_dir())
}

/// The workspace an index covers: the session's working directory, else its
/// workspace root, else the process's, canonicalized.
fn index_root(cwd: Option<&Path>, workspace_root: Option<&Path>) -> Result<PathBuf, ToolError> {
    let root = cwd
        .or(workspace_root)
        .map(Path::to_path_buf)
        .map_or_else(std::env::current_dir, Ok)?;
    fs::canonicalize(&root).map_err(|error| {
        ToolError::Execution(format!(
            "cannot resolve codegraph workspace {}: {error}",
            root.display()
        ))
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::PoisonError;

    use serde_json::{json, Value};

    use super::*;

    const DAY: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

    /// A one-byte file at `path`, last written at `modified`.
    fn put(path: &Path, modified: std::time::SystemTime) {
        fs::create_dir_all(path.parent().expect("parent")).expect("folder");
        fs::write(path, b"x").expect("write");
        fs::OpenOptions::new()
            .write(true)
            .open(path)
            .and_then(|file| file.set_modified(modified))
            .expect("age the file");
    }

    /// The retention sweep's pass (t-161833, test g): an old v1 cache goes; a
    /// fresh one, one written exactly at the cutoff, and an old JSON of another
    /// name stay; the current index and its WAL files stay old or fresh; a
    /// folder the pass empties stays. A temporary projects root, never the
    /// person's zo home.
    #[test]
    fn g_only_old_legacy_code_graphs_go() {
        /// What zo wrote before the current index: the one name the pass may
        /// take, spelled here rather than read from the constant it holds.
        const V1: &str = "index-v1.json";
        assert_eq!(codegraph::LEGACY_CACHE_FILE_NAMES, [V1], "the old name, as earlier versions wrote it");
        let root = tempfile::tempdir().expect("temporary projects root");
        let caches = |slug: &str| runtime::project_state_dir_in(root.path(), slug).join(CODEGRAPH_CACHE_DIR_NAME);
        let legacy = |slug: &str| caches(slug).join(V1);
        let other_json = caches("old").join("index-v3.json");
        let index = |slug: &str| {
            let current = caches(slug).join(DEFAULT_CACHE_FILE_NAME);
            ["", "-wal", "-shm"].map(|suffix| {
                let mut name = current.clone().into_os_string();
                name.push(suffix);
                PathBuf::from(name)
            })
        };
        // Whole seconds, so a file's time reads back as exactly the cutoff.
        let now = std::time::UNIX_EPOCH
            + std::time::Duration::from_secs(
                std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).expect("clock").as_secs(),
            );
        let cutoff = now - 30 * DAY;
        put(&legacy("old"), now - 40 * DAY);
        put(&legacy("only-old"), now - 40 * DAY);
        put(&legacy("fresh"), now);
        put(&legacy("at-cutoff"), cutoff);
        put(&other_json, now - 40 * DAY);
        for file in index("old") {
            put(&file, now - 400 * DAY);
        }
        for file in index("fresh") {
            put(&file, now);
        }

        let removed = prune_old_codegraph_caches_under(root.path(), cutoff);

        assert_eq!(removed, (2, 2), "the two old v1 caches, a byte each");
        assert!(!legacy("old").exists() && !legacy("only-old").exists());
        assert!(legacy("fresh").exists());
        assert!(legacy("at-cutoff").exists(), "a cache written at the cutoff is not past it");
        assert!(other_json.exists(), "an old JSON of another name stays");
        for file in index("old").iter().chain(&index("fresh")) {
            assert!(file.exists(), "{} stays whatever its age", file.display());
        }
        assert!(
            fs::read_dir(caches("only-old")).is_ok_and(|mut left| left.next().is_none()),
            "the emptied folder stays"
        );
    }

    /// A project whose state folder is a link: what it leads to is not the zo
    /// home's, so its old cache stays.
    #[cfg(unix)]
    #[test]
    fn retention_passes_over_a_linked_state_folder() {
        let root = tempfile::tempdir().expect("temporary projects root");
        let outside = tempfile::tempdir().expect("a folder outside the root");
        let elsewhere = outside.path().join(CODEGRAPH_CACHE_DIR_NAME).join(codegraph::LEGACY_CACHE_FILE_NAMES[0]);
        put(&elsewhere, std::time::SystemTime::now() - 40 * DAY);
        let state = runtime::project_state_dir_in(root.path(), "linked");
        fs::create_dir_all(state.parent().expect("project")).expect("project");
        std::os::unix::fs::symlink(outside.path(), &state).expect("link the state folder");

        let removed = prune_old_codegraph_caches_under(root.path(), std::time::SystemTime::now() - 30 * DAY);

        assert_eq!(removed, (0, 0));
        assert!(elsewhere.exists());
    }

    /// A whole-file read lists what the index links the file to — the file
    /// defining a name it imports, the test importing a name it defines —
    /// beyond what its own text resolves (the test sits outside every naming
    /// convention); a window further in lists nothing.
    #[test]
    fn a_whole_file_read_lists_what_the_index_links_it_to() {
        let workspace = tempfile::tempdir().expect("temp workspace");
        for (path, source) in [
            (
                "src/graph.rs",
                "use crate::util::shared_util;\npub fn scan_graph() { shared_util(); }\n",
            ),
            ("src/util.rs", "pub fn shared_util() {}\n"),
            (
                "tests/graph_suite.rs",
                "use acme::graph::scan_graph;\nfn covers() { scan_graph(); }\n",
            ),
        ] {
            let path = workspace.path().join(path);
            fs::create_dir_all(path.parent().expect("parent")).expect("fixture dir");
            fs::write(path, source).expect("fixture source");
        }
        let graph = CodeGraph::load_or_build(
            workspace.path(),
            workspace.path().join("cache").join(DEFAULT_CACHE_FILE_NAME),
        )
        .expect("fixture graph");
        let root = graph.workspace_root().to_path_buf();
        let ctx = crate::tests::tool_context_outside_cwd_windows().with_cwd(workspace.path());
        *ctx.codegraph
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(graph);

        let read = |input: Value| -> Value {
            let output = crate::file_tools::dispatch(&ctx, None, "read_file", &input)
                .expect("handled read")
                .expect("successful read");
            serde_json::from_str(&output).expect("JSON read")
        };
        let whole = read(json!({ "path": "src/graph.rs" }));
        let neighbours = whole["file"]["neighbours"]
            .as_array()
            .expect("neighbours")
            .iter()
            .map(|neighbour| {
                (
                    neighbour["relation"].as_str().expect("relation").to_owned(),
                    neighbour["path"].as_str().expect("path").to_owned(),
                )
            })
            .collect::<Vec<_>>();
        let at = |relative: &str| root.join(relative).to_string_lossy().into_owned();
        assert!(neighbours.contains(&("imports".to_owned(), at("src/util.rs"))));
        assert!(neighbours.contains(&("tests".to_owned(), at("tests/graph_suite.rs"))));

        // A window further in is a drill-in; a read from line 1 is a read
        // from the top, as one from 0 or with no offset is.
        let window = read(json!({ "path": "src/graph.rs", "offset": 2 }));
        assert!(window["file"]["neighbours"].is_null());
        let from_line_one = read(json!({ "path": "src/graph.rs", "offset": 1 }));
        assert!(from_line_one["file"]["neighbours"].is_array());
    }
}
