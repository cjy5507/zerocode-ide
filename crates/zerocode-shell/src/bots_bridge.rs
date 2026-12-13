//! Native IDE task handoff builder and read-only Obsidian vault search
//! bridge for ZeroCode Bots.

use std::path::Path;

use serde::Serialize;
use tauri::{AppHandle, Emitter as _, Manager as _, State};
use zerocode_core::bots::model::validate_bot_id;
use zerocode_core::bots::{BotsError, TurnHand};
use zerocode_core::private_data::mask;
use zerocode_core::second_brain::WIKI_DIR;
use zerocode_core::second_brain_search::{Request, search};

use crate::bots_store::load_channels_meta_strict;
use crate::cmd::bots::turn_hand_of;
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
    channel_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_seq: Option<u64>,
    title: String,
    spec: String,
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

    if let Some(main_win) = app.get_webview_window(crate::MAIN_WINDOW_LABEL) {
        let _ = main_win.unminimize();
        let _ = main_win.show();
        let _ = main_win.set_focus();
    }
    app.emit_to(
        crate::MAIN_WINDOW_LABEL,
        BOTS_HANDOFF_TASK_EVENT,
        BotIdeHandoffEvent {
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
