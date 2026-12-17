//! A phone chooses a short-lived desktop-issued root and individual names.
//! Each filesystem operation is relative to a directory handle. No absolute
//! path, program, argument list or environment comes from the phone.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use cap_fs_ext::DirExt as _;
use cap_std::fs::Dir;
use serde::Deserialize;
use serde_json::{Value, json};
use tauri::{AppHandle, Emitter as _, Manager as _};
use zerocode_core::agent;
use zerocode_shell_state::AppState;

use super::instruction::{self, KeyVerdict, Keys};
use super::server::Window;
use crate::ShellStateExt as _;
use crate::cmd::{terminal, wire};

// Keep a directory response within one history page even with JSON escapes.
// The request body limit applies independently to the whole breadcrumb.
const NAME_BYTES: usize = 255; // Portable UTF-8 file name limit.
const PAGE: usize = super::review::PAGE_BYTES / (NAME_BYTES * 6 + 3);
const MAX_DEPTH: usize = 64; // Bound one request to 64 no-follow opens.
const UNAVAILABLE: &str = "folder-unavailable";
const START_FAILED: &str = "start-unavailable";
pub(super) const PROMPT_PREFIX: &str = "[ZeroCode phone] Work in the selected project. Existing permissions and PC confirmations apply. Request: ";

pub(super) fn open_projects(state: &AppState) -> Vec<PathBuf> {
    let active = state.active_project_context();
    let mut open = Vec::new();
    let known = crate::shell_runtime::stored_projects(state.config_root());
    // Recents alone are not consent. Match only the start directories of
    // live IDE panes, never a path printed into a terminal or sent by Orca.
    open.extend(
        crate::conversation_wake::PANE_LAUNCHES
            .agent_launches()
            .into_iter()
            .map(|launch| launch.folder),
    );
    for wire in state.shell_runtime().wires.held() {
        if let Ok(held) = wire.state.lock()
            && held.work_turns().is_some()
            && let Some(path) = &held.cwd
        {
            open.push(PathBuf::from(path));
        }
    }
    let home = dirs::home_dir().and_then(|p| p.canonicalize().ok());
    open.into_iter()
        .filter(|path| {
            known
                .iter()
                .any(|root| Path::new(root) == dunce::simplified(path))
        })
        .filter_map(|path| canonical_folder(&path))
        .chain(
            [active.checkout, active.repo_root]
                .iter()
                .filter_map(|path| canonical_folder(path)),
        )
        .filter(|path| home.as_ref() != Some(path))
        .collect()
}

fn has_wire(id: &str) -> bool {
    agent::wire_road(id)
        .or_else(|| agent::acp_bot_wire_road(id))
        .is_some()
}

pub(super) fn models_for(state: &AppState, id: &str) -> Vec<crate::slash_catalog::ModelRow> {
    let wire = has_wire(id);
    if wire {
        for session in state.shell_runtime().wires.held() {
            if session.agent == id
                && let Ok(held) = session.state.lock()
                && held.work_turns().is_some()
                && !held.models.is_empty()
            {
                return held
                    .models
                    .iter()
                    .map(|row| crate::slash_catalog::ModelRow {
                        id: row.id.clone(),
                        display_name: row.display_name.clone(),
                        provider: id.into(),
                        family: None,
                    })
                    .collect();
            }
        }
    }
    let mut models = crate::cmd::console::agent_models(id.to_owned()).unwrap_or_default();
    models.retain(|row| {
        !row.id.is_empty()
            && (wire || zerocode_core::orchestration::model_words(id, &row.id).is_ok())
    });
    models
}

impl Task {
    pub(super) fn start(
        self,
        app: &AppHandle,
        current: &dyn Fn() -> bool,
    ) -> Result<String, &'static str> {
        let state = app.state::<AppState>();
        let cwd = dunce::simplified(&self.cwd);
        let folder = cwd.to_str().ok_or(UNAVAILABLE)?;
        let id = self.agent.as_str();
        let prompt = format!("{PROMPT_PREFIX}{}", self.text.trim());
        let (pane, mut event) = if has_wire(id) {
            self.start_wire(app, folder, &prompt, current)?
        } else {
            let (rows, cols) = zerocode_core::computer_use::DEFAULT_TERMINAL_GRID;
            let term = terminal::launch_agent_tab(
                app.clone(),
                state.clone(),
                id.to_owned(),
                prompt,
                rows,
                cols,
                None,
                None,
                None,
                None,
                None,
                None,
                self.model,
                None,
                terminal::LaunchRoot::Phone(cwd.to_owned()),
            )
            .map_err(|_| START_FAILED)?;
            state.pane_cwds().insert(term, folder.to_owned());
            (format!("term-{term}"), json!({"term": term}))
        };
        crate::shell_runtime::note_project(state.settings(), state.config_root(), cwd);
        event["agent"] = json!(id);
        event["worktree"] = json!(folder);
        app.emit_to(crate::MAIN_WINDOW_LABEL, "phone-link:task-opened", event)
            .map_err(|_| "delivery-unknown")?;
        Ok(pane)
    }

    fn start_wire(
        &self,
        app: &AppHandle,
        folder: &str,
        prompt: &str,
        current: &dyn Fn() -> bool,
    ) -> Result<(String, Value), &'static str> {
        let state = app.state::<AppState>();
        let wires = &state.shell_runtime().wires;
        let id = self.agent.as_str();
        let flags = wire::wire_tuning(id, self.model.as_deref(), None).is_ok();
        let wire_id = if agent::wire_road(id).is_some() {
            wire::wire_start(
                app.clone(),
                state.clone(),
                id.to_owned(),
                folder.into(),
                None,
                None,
                None,
                self.model.clone().filter(|_| flags),
                None,
            )
            .map_err(|_| START_FAILED)?
            .id
        } else {
            let session = super::assistant::session(
                wires,
                state.config_root(),
                id,
                Path::new(folder),
                &[],
                wire::wire_news(app),
            )
            .map_err(|_| START_FAILED)?;
            wires.set_account(session.id, None);
            session.id
        };
        let deliver = || {
            let session = wires.get(wire_id).map_err(|_| START_FAILED)?;
            if !flags && let Some(model) = &self.model {
                session.set_model(model).map_err(|_| "model-unavailable")?;
            }
            let (version, model, protocol) =
                crate::wire_runtime::started_details(&session).map_err(|_| START_FAILED)?;
            // Authentication and model selection may take time. Never
            // send the prompt after a revoke or folder change.
            if !current() {
                return Err("root-changed");
            }
            session.send(prompt).map_err(|_| "delivery-unknown")?;
            Ok(
                json!({"started": {"id": wire_id, "model": model, "protocol": protocol, "version": version}}),
            )
        };
        let event = deliver().inspect_err(|_| {
            let _ = wires.stop(wire_id);
        })?;
        Ok((format!("wire-{wire_id}"), event))
    }
}

#[derive(Deserialize)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub(super) enum Request {
    Catalog,
    Models {
        agent: String,
    },
    Browse {
        folder: Folder,
        after: Option<String>,
    },
    Create {
        folder: Folder,
        name: String,
        request_id: String,
    },
    Start {
        folder: Folder,
        agent: String,
        model: Option<String>,
        text: String,
        request_id: String,
    },
}

impl Request {
    pub(super) fn write_id(&self) -> Option<&str> {
        match self {
            Self::Create { request_id, .. } | Self::Start { request_id, .. } => Some(request_id),
            _ => None,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Folder {
    root: String,
    path: Vec<String>,
}

pub(crate) struct Task {
    pub(super) cwd: PathBuf,
    pub(super) agent: String,
    pub(super) model: Option<String>,
    pub(super) text: String,
}

pub(super) fn canonical_folder(path: &Path) -> Option<PathBuf> {
    let path = path.canonicalize().ok()?;
    (path.is_dir()
        && path.to_str().is_some()
        && !crate::project_runtime::is_whole_filesystem(&path))
    .then_some(path)
}

fn leaf(name: &str) -> bool {
    crate::file_tree_ops::valid_leaf_name(name)
        && name.len() <= NAME_BYTES
        && !name.starts_with('.')
        && !name.ends_with('.')
        && name.trim() == name
        && !name.contains([':', '<', '>', '"', '|', '?', '*'])
        && !name.chars().any(instruction::hidden)
}

impl Folder {
    fn open(&self, root: &Path) -> Result<(Dir, PathBuf), &'static str> {
        if self.path.len() > MAX_DEPTH || !self.path.iter().all(|name| leaf(name)) {
            return Err("folder-name");
        }
        let mut dir =
            Dir::open_ambient_dir(root, cap_std::ambient_authority()).map_err(|_| UNAVAILABLE)?;
        let mut path = root.to_owned();
        for name in &self.path {
            dir = dir.open_dir_nofollow(name).map_err(|_| UNAVAILABLE)?;
            path.push(name);
        }
        let resolved = canonical_folder(&path)
            .filter(|p| p.starts_with(root))
            .ok_or(UNAVAILABLE)?;
        Ok((dir, resolved))
    }
}

fn children(dir: &Dir, after: Option<&str>) -> Result<Value, &'static str> {
    // Page by the last name, not by an offset into a changing directory.
    let mut names = BTreeSet::new();
    let mut more = false;
    for entry in dir.entries().map_err(|_| UNAVAILABLE)?.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if !leaf(&name)
            || after.is_some_and(|last| name.as_str() <= last)
            || !entry
                .file_type()
                .is_ok_and(|kind| kind.is_dir() && !kind.is_symlink())
        {
            continue;
        }
        names.insert(name);
        if names.len() > PAGE {
            more = true;
            names.pop_last();
        }
    }
    Ok(json!({"names": names, "more": more}))
}

pub(super) struct Scope<'a> {
    pub keys: &'a Keys,
    pub device: &'a str,
    pub grant: &'a str,
    pub parents: &'a [PathBuf],
    pub window: &'a dyn Window,
}

impl Scope<'_> {
    fn roots(&self) -> BTreeSet<PathBuf> {
        self.window
            .project_roots()
            .into_iter()
            .chain(self.parents.iter().cloned())
            .filter(|path| canonical_folder(path).as_ref() == Some(path))
            .collect()
    }

    fn root(&self, folder: &Folder) -> Result<PathBuf, &'static str> {
        let now = self.window.now_ms();
        self.roots()
            .into_iter()
            .find(|path| {
                path.to_str().is_some_and(|seat| {
                    self.keys
                        .check(&folder.root, self.device, self.grant, seat, now)
                        == KeyVerdict::Valid
                })
            })
            .ok_or("root-changed")
    }

    fn models(&self, agent: &str) -> Result<Vec<crate::slash_catalog::ModelRow>, &'static str> {
        if !self.window.task_agents().iter().any(|p| p.id == agent) {
            return Err("agent-unavailable");
        }
        Ok(self.window.task_models(agent))
    }

    pub(super) fn apply(
        &self,
        request: Request,
        current: &dyn Fn() -> bool,
    ) -> Result<Value, &'static str> {
        match request {
            Request::Catalog => {
                let now = self.window.now_ms();
                let roots: Vec<_> = self
                    .roots()
                    .iter()
                    .filter_map(|path| {
                        let id = self
                            .keys
                            .mint(self.device, self.grant, path.to_str()?, now)?;
                        let name = path.file_name()?.to_str()?;
                        Some(json!({"id": id, "name": name, "parent": self.parents.contains(path)}))
                    })
                    .collect();
                Ok(json!({"roots": roots, "agents": self.window.task_agents()}))
            }
            Request::Models { agent } => Ok(json!({"models": self.models(&agent)?})),
            Request::Browse { folder, after } => {
                let root = self.root(&folder)?;
                let (dir, _) = folder.open(&root)?;
                let page = children(&dir, after.as_deref())?;
                if self.root(&folder)? != root {
                    return Err("root-changed");
                }
                Ok(page)
            }
            Request::Create { folder, name, .. } => {
                if !leaf(&name) || folder.path.len() >= MAX_DEPTH {
                    return Err("folder-name");
                }
                let root = self.root(&folder)?;
                let (dir, _) = folder.open(&root)?;
                if self.root(&folder)? != root || !current() || self.window.real_device_in_use() {
                    return Err("root-changed");
                }
                dir.create_dir(&name).map_err(|error| match error.kind() {
                    std::io::ErrorKind::AlreadyExists => "folder-exists",
                    _ => "folder-create",
                })?;
                Ok(json!({"created": name}))
            }
            Request::Start {
                folder,
                agent,
                model,
                text,
                ..
            } => {
                if let Some(reason) = instruction::text_refusal(&text) {
                    return Err(reason);
                }
                let root = self.root(&folder)?;
                if let Some(id) = &model {
                    if !self.models(&agent)?.iter().any(|row| row.id == *id) {
                        return Err("model-unavailable");
                    }
                } else if !self.window.task_agents().iter().any(|p| p.id == agent) {
                    return Err("agent-unavailable");
                }
                let (_dir, cwd) = folder.open(&root)?;
                let allowed = || {
                    current()
                        && !self.window.real_device_in_use()
                        && self.root(&folder).as_ref() == Ok(&root)
                        && folder.open(&root).is_ok_and(|(_, path)| path == cwd)
                };
                if !allowed() {
                    return Err("root-changed");
                }
                let pane = self.window.start_task(
                    Task {
                        cwd: cwd.clone(),
                        agent,
                        model,
                        text,
                    },
                    &allowed,
                )?;
                Ok(json!({"pane": pane}))
            }
        }
    }
}
