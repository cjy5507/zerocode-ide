//! Native IDE task handoff builder and read-only Obsidian vault search
//! bridge for ZeroCode Bots.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter as _, Manager as _, State};
use zerocode_core::bots::model::validate_bot_id;
use zerocode_core::bots::{BotsError, ChannelMessageKind, TurnHand};
use zerocode_core::git_dir::{self, Identity};
use zerocode_core::private_data::mask;
use zerocode_core::second_brain::WIKI_DIR;
use zerocode_core::second_brain_search::{Request, search};
use zerocode_orchestrator::worktree_evidence::{EvidenceTarget, SourceState, WorktreeEvidenceV1};

use crate::bots_store::{find_channel_message_by_seq, load_channels_meta_strict};
use crate::cmd::bots::{append_peer_reply, notify_ide_work, turn_hand_of};
use crate::computer_use::self_surface::Hand;
use crate::{AppState, ShellStateExt};

pub(crate) const BOTS_HANDOFF_TASK_EVENT: &str = "bots:handoff-task";

#[derive(Clone, Debug, Serialize)]
pub(crate) struct BotIdeHandoffOutcome {
    pub(crate) mode: &'static str,
    pub(crate) title: String,
    pub(crate) spec_bytes: usize,
}

#[derive(Clone, Debug, Serialize)]
struct BotIdeHandoffEvent {
    #[serde(skip_serializing_if = "Option::is_none")]
    draft_id: Option<String>,
    channel_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_seq: Option<u64>,
    title: String,
    spec: String,
}

/// The editor receives an opaque handle, not authority to choose a different source room.
/// A refused create retains the offer for its retry. A successful create consumes it once.
#[derive(Default)]
pub(crate) struct DraftOffers(Mutex<VecDeque<(String, DraftSource)>>);

struct DraftSource {
    room: String,
    seq: u64,
}

impl DraftOffers {
    fn offer(&self, room: &str, seq: u64) -> Option<String> {
        let token = crate::hooks::random_token()?;
        let mut pending = self.0.lock().ok()?;
        // Like an approval, an editor may be waiting for the person's decision.
        // Expiration only removes the return link, never the work itself.
        if pending.len() >= crate::bots_runtime::MAX_PENDING_APPROVALS {
            pending.pop_front();
        }
        pending.push_back((
            token.clone(),
            DraftSource {
                room: room.to_owned(),
                seq,
            },
        ));
        Some(token)
    }

    fn consume(&self, token: &str) -> Option<DraftSource> {
        let mut pending = self.0.lock().ok()?;
        let index = pending.iter().position(|(id, _)| id == token)?;
        pending.remove(index).map(|(_, source)| source)
    }
}

/// No path, raw log, or agent transcript is copied into a room.
#[derive(Serialize, Deserialize)]
struct WorkLink {
    room: String,
    workspace_id: String,
    git: Identity,
    created: Option<std::time::SystemTime>,
}

impl WorkLink {
    fn for_checkout(room: &str, path: &Path) -> Option<Self> {
        Some(Self {
            room: room.to_owned(),
            workspace_id: EvidenceTarget::local(path).workspace_id().to_owned(),
            git: git_dir::identity(path)?,
            created: std::fs::metadata(path).ok()?.created().ok(),
        })
    }

    fn matches(&self, path: &Path) -> bool {
        EvidenceTarget::local(path).workspace_id() == self.workspace_id
            && git_dir::identity(path).as_ref() == Some(&self.git)
            && self.created == std::fs::metadata(path).and_then(|m| m.created()).ok()
    }
}

/// Called only with the checkout the orchestrator actually created. A failed link must
/// never turn an already successful checkout into a second creation attempt.
pub(crate) fn link_created_worktree(
    app: &AppHandle,
    state: &AppState,
    token: &str,
    path: &Path,
) -> Result<(), String> {
    let source = state
        .bots()
        .ide_drafts
        .consume(token)
        .ok_or("handoff_expired")?;
    let card = find_channel_message_by_seq(state.config_root(), &source.room, source.seq)?
        .ok_or("handoff_source_missing")?;
    let link = WorkLink::for_checkout(&source.room, path).ok_or("worktree_unavailable")?;
    let message = append_peer_reply(
        state.config_root(),
        &source.room,
        &card.sender_id,
        ChannelMessageKind::IdeWork,
        serde_json::to_string(&link).map_err(|err| err.to_string())?,
        Some(source.seq),
    )?;
    notify_ide_work(app, state, message);
    Ok(())
}

#[derive(Serialize)]
pub(crate) struct WorkStatus {
    branch: Option<String>,
    head: Option<String>,
    changed: Option<usize>,
    active: Option<usize>,
    reports: Option<usize>,
    passed: Option<usize>,
    checked: Option<usize>,
    partial: bool,
    observed_ms: i64,
}

fn observed(state: SourceState) -> bool {
    matches!(state, SourceState::Ok | SourceState::Empty)
}

impl WorkStatus {
    fn read(link: &WorkLink, evidence: &WorktreeEvidenceV1) -> Result<Self, String> {
        if evidence.workspace_id != link.workspace_id
            || evidence.repository_id.as_ref() != Some(&link.git.repository_id)
            || evidence.worktree_id.as_ref() != Some(&link.git.worktree_id)
        {
            return Err("worktree_unavailable".into());
        }
        let summary = &evidence.summary;
        let tests = observed(evidence.verification.state);
        Ok(Self {
            branch: evidence.branch.as_deref().map(|branch| mask(branch).text),
            head: evidence.snapshot.data.as_ref().map(|s| s.head_oid.clone()),
            changed: observed(evidence.snapshot.state).then_some(summary.changed_paths),
            active: observed(evidence.executions.state).then_some(summary.open_executions),
            reports: observed(evidence.reports.state).then_some(summary.coordinator_reports),
            passed: tests.then_some(summary.receipts_current_passing),
            checked: tests.then_some(summary.receipts_current),
            // Current checks and open executions are counted from the returned
            // rows. The source may have omitted some, even on a successful read.
            partial: evidence.verification.coverage.truncated
                || (tests && evidence.verification.error.is_some())
                || evidence.executions.coverage.truncated,
            observed_ms: evidence.observed_at_ms,
        })
    }
}

/// Check the saved room, Git identity and current catalog. A removed or reused
/// directory and a forked copy of the conversation cannot read the original result.
#[tauri::command(async, rename_all = "snake_case")]
pub(crate) fn bots_ide_result(
    state: State<'_, AppState>,
    channel_id: String,
    seq: u64,
) -> Result<WorkStatus, String> {
    let row = find_channel_message_by_seq(state.config_root(), &channel_id, seq)?
        .filter(|m| m.kind == ChannelMessageKind::IdeWork && m.channel_id == channel_id)
        .ok_or("handoff_source_missing")?;
    let link: WorkLink = serde_json::from_str(&row.text).map_err(|_| "worktree_unavailable")?;
    if link.room != channel_id {
        return Err("handoff_source_missing".into());
    }
    // Never hold the catalog lock during filesystem, Git or ledger reads.
    let paths: Vec<PathBuf> = state
        .catalog_owners()
        .values()
        .map(|(_, tree)| tree.path.clone())
        .collect();
    let chosen = paths
        .into_iter()
        .find(|path| link.matches(path))
        .ok_or("worktree_unavailable")?;
    let evidence = crate::worktree_evidence_runtime::for_workspace(
        &chosen,
        crate::project_runtime::now_epoch_ms(),
    );
    WorkStatus::read(&link, &evidence)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct BotVaultHit {
    pub(crate) slug: String,
    pub(crate) title: String,
    pub(crate) snippet: String,
}

pub(crate) fn build_ide_handoff_spec(
    room_name: &str,
    conclusion: &str,
    next_items: &[String],
    vault_notes: &[String],
) -> String {
    let clean_room = room_name.trim();
    let clean_conclusion = conclusion.trim();
    let goal = if clean_conclusion.is_empty() {
        "Continue work from Bots discussion."
    } else {
        clean_conclusion
    };

    let criteria_lines: Vec<String> = next_items
        .iter()
        .map(|item| item.trim())
        .filter(|item| !item.is_empty())
        .map(|item| format!("- [ ] {item}"))
        .collect();
    let acceptance = if criteria_lines.is_empty() {
        "- [ ] Verify implementation and tests pass.".to_string()
    } else {
        criteria_lines.join("\n")
    };

    let vault_lines: Vec<String> = vault_notes
        .iter()
        .map(|note| note.trim())
        .filter(|note| !note.is_empty())
        .map(|note| format!("- [[{note}]]"))
        .collect();
    let vault_section = if vault_lines.is_empty() {
        "- None".to_string()
    } else {
        vault_lines.join("\n")
    };

    let source_room = if clean_room.is_empty() {
        "Bots Room"
    } else {
        clean_room
    };

    let raw = format!(
        "## Goal\n{goal}\n\n## Acceptance Criteria\n{acceptance}\n\n## Referenced Vault Notes\n{vault_section}\n\n## Source Room\n{source_room}\n"
    );
    mask(&raw).text
}

pub(crate) fn search_vault_in(
    vault_root: Option<&Path>,
    query: &str,
    limit: Option<usize>,
) -> Result<Vec<BotVaultHit>, String> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let Some(root) = vault_root else {
        return Ok(Vec::new());
    };
    if !root.join(WIKI_DIR).is_dir() {
        return Ok(Vec::new());
    }
    let bounded_limit = limit.unwrap_or(8).clamp(1, 12);
    let answer = search(
        root,
        &Request {
            words: trimmed,
            limit: bounded_limit,
            layer: Some(WIKI_DIR),
        },
    )
    .map_err(|err| format!("vault_search_failed: {err}"))?;

    Ok(answer
        .hits
        .into_iter()
        .map(|hit| BotVaultHit {
            slug: hit.slug,
            title: mask(&hit.title).text,
            snippet: mask(hit.passage.as_deref().or(hit.line.as_deref()).unwrap_or("")).text,
        })
        .collect())
}

#[tauri::command(async, rename_all = "snake_case")]
#[allow(clippy::too_many_arguments)]
pub(crate) fn bots_handoff_to_ide(
    app: AppHandle,
    state: State<'_, AppState>,
    hand: Hand<'_>,
    channel_id: String,
    source_seq: Option<u64>,
    title: String,
    conclusion: String,
    next_items: Vec<String>,
    vault_notes: Vec<String>,
) -> Result<BotIdeHandoffOutcome, String> {
    if turn_hand_of(hand) != TurnHand::Person {
        return Err(BotsError::HumanHandRequired.to_string());
    }
    validate_bot_id(&channel_id).map_err(|err| err.to_string())?;
    let clean_title = mask(title.trim()).text;
    if clean_title.is_empty() {
        return Err("handoff_title_empty".to_string());
    }
    let room_name = load_channels_meta_strict(state.config_root())
        .ok()
        .and_then(|meta| {
            meta.get(&channel_id)
                .and_then(|entry| entry.display_name.clone())
        })
        .unwrap_or_else(|| channel_id.clone());

    let spec = build_ide_handoff_spec(&room_name, &conclusion, &next_items, &vault_notes);
    let spec_bytes = spec.len();
    let draft_id = source_seq.and_then(|seq| state.bots().ide_drafts.offer(&channel_id, seq));

    if let Some(main_win) = app.get_webview_window(crate::MAIN_WINDOW_LABEL) {
        let _ = main_win.unminimize();
        let _ = main_win.show();
        let _ = main_win.set_focus();
    }
    app.emit_to(
        crate::MAIN_WINDOW_LABEL,
        BOTS_HANDOFF_TASK_EVENT,
        BotIdeHandoffEvent {
            draft_id,
            channel_id,
            source_seq,
            title: clean_title.clone(),
            spec,
        },
    )
    .map_err(|err| format!("handoff_emit_failed: {err}"))?;

    Ok(BotIdeHandoffOutcome {
        mode: "ide_draft",
        title: clean_title,
        spec_bytes,
    })
}

#[tauri::command(async, rename_all = "snake_case")]
pub(crate) fn bots_search_vault(
    query: String,
    limit: Option<usize>,
) -> Result<Vec<BotVaultHit>, String> {
    let configured = crate::hooks::second_brain_vault().map(std::path::PathBuf::from);
    search_vault_in(configured.as_deref(), &query, limit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn draft_handles_are_single_use_and_replacing_a_draft_cannot_redirect_its_source() {
        let offers = DraftOffers::default();
        let first = offers.offer("alpha", 3).unwrap();
        let second = offers.offer("beta", 9).unwrap();
        let source = offers.consume(&second).unwrap();
        assert_eq!((source.room.as_str(), source.seq), ("beta", 9));
        assert!(offers.consume(&second).is_none());
        assert_eq!(offers.consume(&first).unwrap().room, "alpha");
    }

    #[test]
    fn work_links_are_opaque_and_bound_to_one_checkout() {
        let source = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        for root in [&source, &other] {
            fs::create_dir(root.path().join(".git")).unwrap();
        }
        let link = WorkLink::for_checkout("review", source.path()).unwrap();
        assert!(link.matches(source.path()));
        assert!(!link.matches(other.path()));
        assert!(
            !serde_json::to_string(&link)
                .unwrap()
                .contains(&*source.path().to_string_lossy())
        );
    }

    #[test]
    fn room_status_rechecks_git_identity_and_marks_partial_or_missing_results() {
        use crate::tests::{base_refresh_fixture, test_git};
        use zerocode_orchestrator::Orchestrator;
        use zerocode_orchestrator::worktree_evidence::{
            GitSnapshotSource, LedgerSource, WorkflowSource, read,
        };

        let (repo, head, _) = base_refresh_fixture();
        let checkout = repo.path().join("review");
        test_git(repo.path(), &["worktree", "add", "-b", "review", "review"]);
        let path = checkout.canonicalize().unwrap();
        let link = WorkLink::for_checkout("room", &path).unwrap();
        let restored: WorkLink =
            serde_json::from_str(&serde_json::to_string(&link).unwrap()).unwrap();
        assert!(restored.matches(&path));
        fs::write(path.join("tracked.txt"), "locally changed").unwrap();
        let orchestrator = Orchestrator::open(&path).unwrap();
        let mut evidence = read(
            &EvidenceTarget::local(&path),
            &GitSnapshotSource::new(Some(&orchestrator)),
            &LedgerSource::new(None),
            &WorkflowSource::new(None),
            1,
        );
        let missing = WorkStatus::read(&restored, &evidence).unwrap();
        assert_eq!(missing.head.as_deref(), Some(head.as_str()));
        assert_eq!(missing.changed, Some(1));
        assert_eq!(missing.branch.as_deref(), Some("review"));
        assert_eq!((missing.checked, missing.passed), (None, None));
        let main = WorkLink::for_checkout("room", repo.path()).unwrap();
        assert!(WorkStatus::read(&main, &evidence).is_err());
        evidence.verification.state = SourceState::Ok;
        evidence.verification.coverage.truncated = true;
        evidence.summary.receipts_current = 3;
        evidence.summary.receipts_current_passing = 2;
        let partial = WorkStatus::read(&restored, &evidence).unwrap();
        assert!(partial.partial);
        assert_eq!((partial.checked, partial.passed), (Some(3), Some(2)));
    }

    #[test]
    fn build_ide_handoff_spec_renders_deerflow_sections_and_masks_credentials() {
        let spec = build_ide_handoff_spec(
            "Architecture Room",
            "Ship token=sk-ant-api03-secretvalue1234567890 cleanly",
            &[
                "Add unit test".to_string(),
                "Verify bearer sk-1234567890abcdef12345678".to_string(),
            ],
            &["wiki/bots-phase2".to_string()],
        );
        assert!(spec.contains("## Goal\n"));
        assert!(spec.contains("## Acceptance Criteria\n- [ ] Add unit test\n"));
        assert!(spec.contains("## Referenced Vault Notes\n- [[wiki/bots-phase2]]\n"));
        assert!(spec.contains("## Source Room\nArchitecture Room\n"));
        assert!(!spec.contains("sk-ant-api03-secretvalue1234567890"));
        assert!(!spec.contains("sk-1234567890abcdef12345678"));
    }

    #[test]
    fn ide_draft_keeps_repeated_multiline_steps_and_open_work_in_order() {
        let goal =
            "Draft ready\n\nRemaining: Review\n- Design · failed\n- Studio · waiting for approval";
        let steps = [
            "Review\n   Desktop",
            "Review\n   Mobile",
            "Save",
            "Check",
            "Save",
            "Approve",
            "Publish",
        ]
        .map(str::to_owned);
        let spec = build_ide_handoff_spec("Room", goal, &steps, &[]);
        let expected = format!(
            "## Goal\n{goal}\n\n## Acceptance Criteria\n- [ ] {}\n\n",
            steps.join("\n- [ ] ")
        );
        assert!(spec.starts_with(&expected));
    }

    #[test]
    fn search_vault_in_reads_wiki_only_and_never_touches_raw() {
        let dir = tempfile::tempdir().expect("tempdir");
        let wiki = dir.path().join("wiki");
        let raw = dir.path().join("raw");
        fs::create_dir_all(&wiki).expect("mkdir wiki");
        fs::create_dir_all(&raw).expect("mkdir raw");
        fs::write(
            wiki.join("failover.md"),
            "# Failover Architecture\nBackup accounts rotate on RateLimited.\n",
        )
        .expect("write wiki");
        fs::write(
            raw.join("inbox.md"),
            "# Raw Inbox\nSECRET_RAW_ONLY_TOKEN failover\n",
        )
        .expect("write raw");

        let hits = search_vault_in(Some(dir.path()), "failover", Some(8)).expect("search");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].slug, "wiki/failover");
        assert!(!hits.iter().any(|h| h.slug.starts_with("raw/")));
    }
}
