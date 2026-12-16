//! Optional, read-only Orca companion (mobile/orca). The local worker
//! advertises provider session IDs, not files, terminals or remote hosts.
use std::path::Path;
use std::sync::LazyLock;

use serde::Deserialize;
use zerocode_core::provider_session::is_usable_session_id;

use super::{Info, LogRead, Page, PaneView, Work, clean, from_log, terminal, title, view};

const SOURCE: &str = "Orca";
const PREFIX: &str = "orca-";
const CONTRACT: &str = include_str!("../../../../../mobile/orca/contract.json");
static CONFIG: LazyLock<Option<Contract>> = LazyLock::new(|| serde_json::from_str(CONTRACT).ok());

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Contract {
    directory: String,
    file: String,
    heartbeat_ms: i64,
    max_bytes: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    at: i64,
    rows: Vec<Row>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Row {
    agent: String,
    session_id: String,
    title: String,
    workspace: String,
    state: String,
    state_started_at: i64,
}

fn read(home: &Path, now: i64) -> Option<Vec<Row>> {
    let policy = CONFIG.as_ref()?;
    let root = home.canonicalize().ok()?.join(&policy.directory);
    let file = root.join(&policy.file);
    if !file.is_file() || file.canonicalize().ok()? != file {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let owner = home.metadata().ok()?.uid();
        for path in [&root, &file] {
            let meta = path.metadata().ok()?;
            if meta.uid() != owner || meta.mode() & 0o077 != 0 {
                return None;
            }
        }
    }
    let text = zerocode_core::artifact_publish::read_bounded(&file, policy.max_bytes).ok()?;
    let snapshot: Snapshot = serde_json::from_str(&text).ok()?;
    // A stopped or crashed worker is gone after two missed heartbeats.
    if !(0..=policy.heartbeat_ms * 2).contains(&now.saturating_sub(snapshot.at)) {
        return None;
    }
    Some(snapshot.rows)
}

fn project(row: Row) -> Option<Work> {
    if !is_usable_session_id(&row.session_id) || row.session_id.contains(['/', '\\']) {
        return None;
    }
    // Even an agent with no local transcript reader has a status and title.
    // The store registry still decides whether it has a readable history.
    let agent = row.agent.trim();
    if agent.is_empty()
        || agent.len() > super::TOOL_NAME_CHARS
        || !agent
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    {
        return None;
    }
    let group = match row.state.as_str() {
        "working" => "working",
        "waiting" | "blocked" => "attention",
        "done" => "done",
        _ => return None,
    };
    let identity = serde_json::json!([SOURCE, agent, row.session_id]).to_string();
    let pane = PaneView {
        id: format!(
            "{PREFIX}{}",
            &super::super::book::token_hash(&identity)[..16]
        ),
        agent: agent.into(),
        name: clean(&view::place_of(&row.workspace), super::TITLE_CHARS),
        task: None,
        group,
        waiting: (group == "attention").then_some("question"),
        since_ms: row.state_started_at,
        question: None,
    };
    Some(Work {
        pane,
        identity,
        info: Info {
            title: title(Some(&row.title)),
            at: row.state_started_at,
            source: Some(SOURCE),
            read_only: true,
            ..Info::default()
        },
        send: None,
    })
}

pub(super) fn shared() -> Vec<Work> {
    dirs::home_dir()
        .and_then(|home| read(&home, crate::usage_runtime::epoch_ms_now()))
        .unwrap_or_default()
        .into_iter()
        .filter_map(project)
        .collect()
}

pub(super) fn owns(id: &str) -> bool {
    id.starts_with(PREFIX)
}

pub(super) fn history(identity: &str, read: LogRead) -> Option<Page> {
    let [source, agent, session]: [&str; 3] = serde_json::from_str(identity).ok()?;
    if source != SOURCE {
        return None;
    }
    let Some((file, format)) = crate::pane_transcript::local_session_file(agent, session) else {
        return Some(Page::default());
    };
    let log = if format.written_whole() {
        terminal::document_log(file, read, true)
    } else {
        terminal::transcript_log_source(&file, read, true, false)
    }
    .ok()?;
    Some(from_log(log, read))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shared_orca_session_has_no_input_key_path_or_public_session_id() {
        let row = |id: &str| Row {
            agent: "codex".into(),
            session_id: id.into(),
            state: "working".into(),
            workspace: "/project/frontend".into(),
            title: "Review".into(),
            state_started_at: 900,
        };
        let work = project(row("sample-session")).unwrap();
        assert!(work.send.is_none() && work.info.read_only);
        assert!(owns(&work.pane.id));
        assert!(!work.pane.id.contains("sample-session"));
        assert_eq!(work.pane.name, "frontend");
        assert!(project(row("../elsewhere")).is_none());
        let mut unsupported = row("unsupported-session");
        unsupported.agent = "another-local-agent".into();
        assert_eq!(
            project(unsupported).unwrap().pane.agent,
            "another-local-agent"
        );
    }

    #[test]
    fn a_missing_or_stale_export_shares_nothing() {
        let home = tempfile::tempdir().unwrap();
        let policy = CONFIG.as_ref().unwrap();
        assert!(read(home.path(), 0).is_none());
        let dir = home.path().join(&policy.directory);
        std::fs::create_dir(&dir).unwrap();
        let file = dir.join(&policy.file);
        std::fs::write(&file, r#"{"at":100,"rows":[]}"#).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for path in [&dir, &file] {
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
            }
        }
        assert!(read(home.path(), 100).is_some());
        assert!(read(home.path(), 100 + policy.heartbeat_ms * 2 + 1).is_none());
    }
}
