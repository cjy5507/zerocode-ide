//! Source-level architecture and security contracts for ZeroCode Bots.

use super::quiet_children::code_only;
use super::support::block_after;

const BOTS_CMD: &str = include_str!("../../src/cmd/bots.rs");
const BOTS_RUNTIME: &str = include_str!("../../src/bots_runtime.rs");
const BOTS_CAP: &str = include_str!("../../capabilities/bots.json");
const RELAY_CORE: &str = include_str!("../../../zerocode-core/src/bots/relay.rs");
const BOTS_I18N: &str = include_str!("../../../../ui/bots/bots-i18n.js");
const SHELL_I18N_CATALOGS: &str = super::support::I18N_CATALOGS;

#[test]
fn person_only_bots_commands_carry_hand_and_check_person() {
    let code = code_only(BOTS_CMD);
    for command in [
        "pub(crate) fn bots_delete(",
        "pub(crate) fn bots_send_message(",
        "pub(crate) fn bots_resolve_approval(",
        "pub(crate) fn bots_take_control(",
        "pub(crate) fn bots_routine_resume(",
        "pub(crate) fn bots_routine_delete(",
    ] {
        let body = block_after(&code, command);
        assert!(
            body.contains("hand: Hand<'_>,"),
            "`{command}` must take `hand: Hand<'_>`"
        );
        assert!(
            body.contains("turn_hand_of(hand)"),
            "`{command}` must convert `hand` via `turn_hand_of(hand)`"
        );
    }
}

#[test]
fn all_bots_tauri_commands_use_snake_case_ipc_args() {
    let mut attrs = 0_usize;
    for line in BOTS_CMD.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("#[tauri::command") {
            attrs += 1;
            assert!(
                trimmed.contains(r#"rename_all = "snake_case""#),
                "every #[tauri::command] in cmd/bots.rs must use rename_all = \"snake_case\": found `{trimmed}`"
            );
        }
    }
    assert!(attrs >= 15, "expected all bots commands to be checked");
}

#[test]
fn bots_capability_scopes_to_bots_webview_not_windows() {
    assert!(
        BOTS_CAP.contains(r#""webviews": ["bots"]"#),
        "capabilities/bots.json must grant strictly to the `bots` webview"
    );
    assert!(
        !BOTS_CAP.contains("\"windows\""),
        "capabilities/bots.json must never use a window-wide grant"
    );
}

#[test]
fn bots_window_is_warm_and_disables_devtools() {
    let opening = block_after(BOTS_CMD, "pub(crate) fn open_bots_window(");
    assert!(
        opening.contains(".devtools(false)")
            && opening.contains("api.prevent_close()")
            && opening.contains("hide_target.hide()"),
        "open_bots_window must disable devtools and hide instead of destroying on CloseRequested"
    );
    assert!(
        BOTS_RUNTIME.contains("boot_conversation_budget()")
            && BOTS_RUNTIME.contains("antigravity_slot_lock"),
        "bots_runtime must enforce low_memory budget and Antigravity slot serialization"
    );
}

#[test]
fn peer_reply_limit_constant_matches_ui_wording_in_five_languages() {
    let max_replies: u8 = RELAY_CORE
        .split_once("pub const MAX_PEER_REPLIES: u8 = ")
        .and_then(|(_, rest)| rest.split_once(';'))
        .and_then(|(val, _)| val.trim().parse().ok())
        .expect("MAX_PEER_REPLIES missing from zerocode-core/src/bots/relay.rs");
    assert_eq!(max_replies, 2);

    for (lang, needle) in [
        ("ko", "2회"),
        ("en", "2 peer"),
        ("ja", "2回"),
        ("zh", "2 次"),
        ("es", "2 respuestas"),
    ] {
        assert!(
            BOTS_I18N.contains(needle),
            "ui/bots/bots-i18n.js (`{lang}`) missing MAX_PEER_REPLIES wording `{needle}`"
        );
    }
    assert!(
        SHELL_I18N_CATALOGS.contains("\"bots.navLabel\":"),
        "shell i18n catalogs missing bots.navLabel"
    );
}
