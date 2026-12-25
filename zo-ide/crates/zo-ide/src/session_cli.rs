//! Session operations without a provider runtime. Writes use the transcript's writer lease.

use std::path::{Path, PathBuf};
use core_types::Session;
use serde_json::json;

pub const USAGE: &str = "zo session list [--query <text>] [--offset <rows>] [--limit <rows>] [--json] [--cwd <dir>]\nzo session fork <id|name|path> [--name <name>] [--cwd <dir>]\nzo session rename <id|name|path> <name> [--cwd <dir>]\nzo session export <id|name|path> <new-file.jsonl> [--cwd <dir>]";

pub fn run(args: &[String], cwd: &Path) -> Result<String, String> {
    if matches!(args, [flag] if flag == "--help" || flag == "-h") { return Ok(USAGE.into()); }
    let mut words = Vec::new();
    let mut cwd = cwd.to_path_buf();
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--cwd" {
            cwd = PathBuf::from(args.get(i + 1).ok_or("--cwd requires a directory")?);
            i += 2;
        } else {
            words.push(args[i].clone());
            i += 1;
        }
    }
    let cwd = cwd.canonicalize().map_err(|e| e.to_string())?;
    std::env::set_current_dir(&cwd).map_err(|e| e.to_string())?;
    let Some((verb, rest)) = words.split_first() else { return Err(USAGE.into()); };
    match (verb.as_str(), rest) {
        ("list", rest) => list(rest),
        ("fork", [reference]) => fork_reference(reference, None, &cwd).map(|path| path.display().to_string()),
        ("fork", [reference, flag, name]) if flag == "--name" => {
            fork_reference(reference, Some(name), &cwd).map(|path| path.display().to_string())
        }
        ("rename", [reference, name]) => {
            validate_name(name)?;
            let handle = crate::session_registry::resolve_session_reference(reference).map_err(|e| e.to_string())?;
            let mut session = Session::load_from_path(&handle.path).map_err(|e| e.to_string())?;
            session.name = Some(name.trim().into());
            session.save_to_path(&handle.path).map_err(|e| e.to_string())?;
            Ok(format!("Renamed {} to {}", session.session_id, name.trim()))
        }
        ("export", [reference, destination]) => {
            let handle = crate::session_registry::resolve_session_reference(reference).map_err(|e| e.to_string())?;
            let session = Session::load_from_path(&handle.path).map_err(|e| e.to_string())?;
            export(&session, Path::new(destination))?;
            Ok(destination.clone())
        }
        _ => Err(USAGE.into()),
    }
}

fn list(args: &[String]) -> Result<String, String> {
    let mut query = String::new();
    let mut offset = 0;
    let mut limit = 100;
    let mut as_json = false;
    let mut i = 0;
    while i < args.len() {
        let value = || args.get(i + 1).ok_or_else(|| format!("{} requires a value", args[i]));
        match args[i].as_str() {
            "--json" => { as_json = true; i += 1; }
            "--query" => { query.clone_from(value()?); i += 2; }
            "--offset" => { offset = value()?.parse().map_err(|_| "invalid --offset")?; i += 2; }
            "--limit" => { limit = value()?.parse().map_err(|_| "invalid --limit")?; i += 2; }
            _ => return Err(USAGE.into()),
        }
    }
    let rows = crate::resume::search_sessions(&query, offset, limit).map_err(|e| e.to_string())?;
    if as_json {
        Ok(serde_json::Value::Array(rows.iter().map(|row| json!({
            "id":row.id, "name":row.name, "path":row.path, "cwd":row.cwd,
            "first_prompt":row.first_prompt, "modified_epoch_millis":row.modified_epoch_millis
        })).collect()).to_string())
    } else {
        Ok(rows.iter().map(|row| format!("{}\t{}\t{}", row.id, row.name.as_deref().unwrap_or(""), row.first_prompt.as_deref().unwrap_or(""))).collect::<Vec<_>>().join("\n"))
    }
}

pub(crate) fn validate_name(name: &str) -> Result<(), String> {
    if runtime::session_control::is_session_reference_alias(name.trim()) { return Err("session name is reserved for a session reference alias".into()); }
    if name.trim().is_empty() { return Err("session name cannot be empty".into()); }
    Ok(())
}

pub(crate) fn fork_reference(reference: &str, name: Option<&str>, cwd: &Path) -> Result<PathBuf, String> {
    let handle = crate::session_registry::resolve_session_reference(reference).map_err(|e| e.to_string())?;
    let source = Session::load_from_path(&handle.path).map_err(|e| e.to_string())?;
    fork_session(&source, &handle.path, name, cwd)
}

pub(crate) fn fork_session(source: &Session, source_path: &Path, name: Option<&str>, cwd: &Path) -> Result<PathBuf, String> {
    if let Some(name) = name { validate_name(name)?; }
    let mut child = source.fork(name.map(str::to_string));
    if let Some(name) = name { child.name = Some(name.trim().into()); }
    let handle = crate::session_registry::create_managed_session_handle_at(&child.session_id, cwd).map_err(|e| e.to_string())?;
    let child = child.with_persistence_path(handle.path.clone());
    child.save_to_path(&handle.path).map_err(|e| e.to_string())?;
    // The stored prompt goes on with the tool list it was built for
    // (`<stem>.tools`), so the fork is given the tools that prompt teaches.
    // The list goes first: a fork that stops between the two holds no prompt
    // beside a list it was not built for, and builds its prompt afresh.
    for extension in [runtime::session_control::SESSION_TOOLS_EXTENSION, "system-prompt.json"] {
        let from = source_path.with_extension(extension);
        if from.is_file() {
            let data = std::fs::read(from).map_err(|e| e.to_string())?;
            crate::write_atomic(&handle.path.with_extension(extension), &data).map_err(|e| e.to_string())?;
        }
    }
    // Its cached messages are keyed on how that conversation spells its effort,
    // so the fork spells it the same way and reads them. An open conversation
    // keeps that under the name of its file.
    let cache_of = |path: &Path| Some(api::PromptCachePaths::for_session(path.file_stem()?.to_str()?));
    if let (Some(from), Some(to)) = (cache_of(source_path), cache_of(&handle.path)) {
        if from.session_state_path.is_file() {
            std::fs::create_dir_all(&to.session_dir).map_err(|e| e.to_string())?;
            std::fs::copy(&from.session_state_path, &to.session_state_path).map_err(|e| e.to_string())?;
        }
    }
    // A fork goes on with the conversation it came from, so it opens on that
    // conversation's own model and effort, not on the default for new ones.
    if let Some(selection) = crate::resume::load_session_selection(source_path) {
        crate::resume::write_session_selection(&handle.path, &selection).map_err(|e| e.to_string())?;
    }
    crate::resume::write_session_cwd_if_missing(&handle.path, cwd).map_err(|e| e.to_string())?;
    Ok(handle.path)
}

pub(crate) fn export(session: &Session, destination: &Path) -> Result<(), String> {
    // Never overwrite another session or a symlink and bypass its writer lease.
    use std::io::Write;
    let bytes = session.render_jsonl_snapshot().map_err(|e| e.to_string())?;
    let parent = destination.parent().filter(|path| !path.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    let mut file = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    file.write_all(bytes.as_bytes()).and_then(|()| file.as_file().sync_all()).map_err(|e| e.to_string())?;
    file.persist_noclobber(destination).map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::effort::Effort;
    use crate::resume::{load_session_selection, write_session_selection, SessionSelection};

    #[test]
    fn a_fork_opens_on_the_model_and_effort_of_the_conversation_it_came_from() {
        let _lock = crate::test_env_lock();
        let home = crate::support::IsolatedHome::new();
        let cwd = home.zo_home.join("workspace");
        std::fs::create_dir_all(&cwd).expect("workspace");
        let sessions = home.zo_home.join("projects").join("acme-parent").join("sessions");
        std::fs::create_dir_all(&sessions).expect("parent sessions");
        let source_path = sessions.join("parent.jsonl");
        let source = core_types::Session::new();
        source.save_to_path(&source_path).expect("parent transcript");
        let selection = SessionSelection::of(Some("acme-forked-model-1"), Some(Effort::Xhigh));
        write_session_selection(&source_path, &selection).expect("parent selection");

        let child = super::fork_session(&source, &source_path, None, &cwd).expect("fork");
        assert_eq!(load_session_selection(&child).as_ref(), Some(&selection));
    }

    /// A fork's first request is its source's next one: the stored prompt with
    /// the tool list it was built for, and the effort the cached messages are
    /// keyed on.
    #[test]
    fn a_fork_keeps_what_the_cached_conversation_is_read_with() {
        let _lock = crate::test_env_lock();
        let home = crate::support::IsolatedHome::new();
        let cwd = home.zo_home.join("workspace");
        std::fs::create_dir_all(&cwd).expect("workspace");
        let sessions = home.zo_home.join("projects").join("acme-parent").join("sessions");
        std::fs::create_dir_all(&sessions).expect("parent sessions");
        let source_path = sessions.join("parent.jsonl");
        let source = core_types::Session::new();
        source.save_to_path(&source_path).expect("parent transcript");
        let stored = [("system-prompt.json", r##"["# Zo"]"##), (runtime::session_control::SESSION_TOOLS_EXTENSION, r#"{"tools":["bash","read_file"]}"#)];
        for (extension, body) in stored {
            std::fs::write(source_path.with_extension(extension), body).expect("parent record");
        }
        let state = |id: &str| api::PromptCachePaths::for_session(id).session_state_path;
        let cached = state("parent");
        std::fs::create_dir_all(cached.parent().expect("a folder")).expect("the cache's folder");
        std::fs::write(&cached, r#"{"efforts":"as sent"}"#).expect("parent state");

        let child = super::fork_session(&source, &source_path, None, &cwd).expect("fork");
        for (extension, body) in stored {
            assert_eq!(std::fs::read_to_string(child.with_extension(extension)).ok().as_deref(), Some(body), "{extension}");
        }
        let forked = child.file_stem().and_then(|id| id.to_str()).expect("the fork's id");
        assert_eq!(std::fs::read_to_string(state(forked)).ok().as_deref(), Some(r#"{"efforts":"as sent"}"#));
    }
}
