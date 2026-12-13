//! t-3191 (U-B): versioned and automatic updates — the feed the window asks,
//! the key it verifies with, and the roads the window may take
//! (docs/design/versioned-auto-update.md §2.2–2.5, §3).

use crate::ui_source::{block_after, shipped_backend, strip_rust_comments, window_source};

fn tauri_conf() -> serde_json::Value {
    serde_json::from_str(include_str!("../../tauri.conf.json")).expect("tauri.conf.json is JSON")
}

/// The updater's public key is base64 over a minisign public-key file:
/// `untrusted comment: …` and then one 56-character key line beginning
/// `RW`. Anything else in the field is a typo the plugin would only notice
/// at the first download.
fn is_minisign_pubkey(field: &str) -> bool {
    use base64::Engine;
    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(field) else {
        return false;
    };
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return false;
    };
    let mut lines = text.lines();
    let comment = lines.next().unwrap_or_default();
    let key = lines.next().unwrap_or_default().trim();
    comment.starts_with("untrusted comment:")
        && key.len() == 56
        && key.starts_with("RW")
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/' || b == b'=')
}

/// §2.2: the feed is one signed static JSON at a GitHub release asset, the
/// endpoint is rendered from `update_runtime::FEED` (the unit test beside the
/// table pins the rendered string equals the configured one), and the public
/// key is either a minisign key or the table's `UNSET` word — never empty,
/// never a placeholder that looks like a key.
#[test]
fn the_updater_config_is_the_feed_table_and_a_real_or_unset_key() {
    let conf = tauri_conf();
    let updater = &conf["plugins"]["updater"];
    let endpoints = updater["endpoints"]
        .as_array()
        .expect("plugins.updater.endpoints is a list");
    assert_eq!(
        endpoints.len(),
        1,
        "one endpoint: the stable channel; beta is chosen at check time from the same table"
    );
    let stable = endpoints[0].as_str().expect("endpoint is a string");
    assert!(
        stable.starts_with("https://github.com/")
            && stable.ends_with("/releases/latest/download/latest.json"),
        "the stable endpoint is GitHub's latest-release asset road: {stable}"
    );
    let pubkey = updater["pubkey"]
        .as_str()
        .expect("plugins.updater.pubkey is a string");
    assert!(
        pubkey == "UNSET" || is_minisign_pubkey(pubkey),
        "pubkey is a minisign public key or the word UNSET, not {pubkey:?}"
    );

    // The table itself: owner/repo spelled once, and the word the config uses
    // while the key is not yet generated is the runtime's own constant.
    let runtime = strip_rust_comments(
        include_str!("../../src/update_runtime.rs")
            .split_once("#[cfg(test)]")
            .map_or(
                include_str!("../../src/update_runtime.rs"),
                |(before, _)| before,
            ),
    );
    assert!(
        runtime.contains("pub(crate) const FEED: Feed = Feed {"),
        "the feed table is one constant"
    );
    assert!(runtime.contains("pub(crate) const PUBKEY_UNSET: &str = \"UNSET\";"));
    assert!(
        runtime.contains("pub(crate) fn feed_endpoint("),
        "the endpoint is rendered from the table, not spelled"
    );
    let rendered_owner_repo = format!("https://github.com/{}/{}/", "cjy5507", "zerocode");
    assert!(
        stable.starts_with(&rendered_owner_repo),
        "the decided repository (design §4.1) is the configured one: {stable}"
    );
}

/// §3: both plugins are registered in the shipped backend, and neither is
/// granted to the webview — the window has no `plugin:updater|…` or
/// `plugin:process|…` road, so the one restart road stays `relaunch_window`.
#[test]
fn the_plugins_are_registered_in_the_backend_and_granted_to_no_webview() {
    let main = strip_rust_comments(include_str!("../../src/main.rs"));
    assert!(
        main.contains(".plugin(tauri_plugin_updater::Builder::new().build())"),
        "the updater plugin is registered"
    );
    assert!(
        main.contains(".plugin(tauri_plugin_process::init())"),
        "the process plugin is registered"
    );
    let capabilities = include_str!("../../capabilities/default.json");
    assert!(
        !capabilities.contains("updater:") && !capabilities.contains("process:"),
        "no webview may call the updater or process plugins directly:\n{capabilities}"
    );
    let window = window_source();
    assert!(
        !window.contains("plugin:updater") && !window.contains("plugin:process"),
        "the window reaches the updater only through the five commands"
    );
    let _ = (shipped_backend(), block_after);
}

/// §2.3, §3: the five commands are registered; the swap of a prepared bundle
/// happens in `relaunch_window` — the one restart road — right before the
/// restart and nowhere else; the plugin's own `install` (which deletes the
/// running app's directory on macOS) is called only on Windows, on that same
/// road, where it runs the NSIS installer (t-113717); and the judgement the
/// commands act on is `update_runtime`'s pure functions, not a second one at
/// the edge.
#[test]
fn the_five_commands_are_registered_and_the_swap_is_the_restart_roads_alone() {
    let main = strip_rust_comments(include_str!("../../src/main.rs"));
    for command in [
        "update_check",
        "update_download",
        "update_install",
        "update_history",
        "patch_update_prefs",
    ] {
        assert!(
            main.contains(&format!("            {command},\n")),
            "{command} is registered in generate_handler!"
        );
    }
    let backend = shipped_backend();
    let road = block_after(backend, "pub(crate) fn relaunch_window(");
    let swap = road
        .find("update_store::swap_in(")
        .expect("relaunch_window swaps the staged bundle");
    let restart = road.find("app.restart()").expect("and restarts");
    assert!(
        swap < restart,
        "the swap comes right before the restart:\n{road}"
    );
    // Windows has no bundle to swap (t-113717): its staged installer is
    // handed to the plugin on the same road, after the swap site and before
    // the restart, compiled for Windows alone.
    let handed = road
        .find("cmd::update::run_staged_installer(")
        .expect("relaunch_window hands Windows' staged installer over");
    assert!(
        swap < handed && handed < restart && road[swap..handed].contains("#[cfg(windows)]"),
        "Windows' installer is handed over between the swap and the restart, on Windows alone:\n{road}"
    );
    assert_eq!(
        backend.matches("update_store::swap_in(").count(),
        1,
        "one swap site in the shipped backend: relaunch_window"
    );

    let commands = strip_rust_comments(
        include_str!("../../src/cmd/update.rs")
            .split_once("#[cfg(test)]")
            .map_or(include_str!("../../src/cmd/update.rs"), |(before, _)| {
                before
            }),
    );
    // The plugin's own `install` deletes the running bundle on macOS, so there
    // it is never the road; on Windows it is how an NSIS update runs
    // (t-113717) — in one place, the restart road's `run_staged_installer`,
    // compiled for Windows alone.
    assert!(
        !commands.contains("download_and_install("),
        "the download is the window's road and the install the restart's"
    );
    assert_eq!(
        commands.matches(".install(").count(),
        1,
        "the plugin's install is called in one place"
    );
    assert!(
        block_after(&commands, "pub(crate) fn run_staged_installer(")
            .contains("update.install(bytes)"),
        "that place is Windows' restart road"
    );
    assert!(
        include_str!("../../src/cmd/update.rs")
            .contains("#[cfg(windows)]\npub(crate) fn run_staged_installer("),
        "and it is compiled for Windows alone: macOS never reaches the plugin's install"
    );
    for judgement in [
        "feed::dev_build(",
        "feed::check_is_due(",
        "feed::judge_found(",
        "feed::asset_is_ours(",
        "feed::failure_word(",
        "feed::cache_is_fresh(",
        "feed::read_releases(",
    ] {
        assert!(
            commands.contains(judgement),
            "the commands act on the runtime's judgement `{judgement}`"
        );
    }
    assert!(
        commands.contains("feed::feed_endpoint(channel)"),
        "the channel's endpoint comes from the table at check time"
    );
    assert!(
        commands.contains("== feed::PUBKEY_UNSET"),
        "a download without a key is refused by the table's word"
    );
    // The store is the one file that writes under the update directory and
    // beside the bundle; the runtime stays read-only (t-3005's contract).
    let store = strip_rust_comments(
        include_str!("../../src/update_store.rs")
            .split_once("#[cfg(test)]")
            .map_or(include_str!("../../src/update_store.rs"), |(before, _)| {
                before
            }),
    );
    assert!(
        store.contains("fn stage_beside(") && store.contains("fn swap_in("),
        "staging and swapping live in update_store"
    );
    assert!(
        !store.contains("remove_dir_all(bundle)") && !store.contains("remove_dir_all(&bundle)"),
        "the running bundle is renamed aside, never deleted"
    );
    let _ = window_source();
}

/// §2.5: the 「업데이트」 pane is one module (`shell-update.js`) in the four
/// registries, its markup carries every control of the design, its words are
/// `t()` in four catalogs (Korean at the call site), the clock rides the
/// status bar's period plus one boot timer read from `update_spec`, and its
/// restart goes through `relaunch_window` — the one road.
#[test]
fn the_update_pane_is_one_module_with_the_designs_controls_and_words() {
    use crate::ui_source::markup_between;
    let window = window_source();
    for needle in [
        "function paintUpdatePane(",
        "function askUpdateCheck(",
        "function runUpdateDownload(",
        "function refreshUpdateHistory(",
        "function paintUpdateHistory(",
        "function applyUpdateSettingsSnapshot(",
        "function updateReadyVersion(",
        "invoke(\"update_check\"",
        "invoke(\"update_download\"",
        "invoke(\"update_install\"",
        "invoke(\"update_history\"",
        "\"patch_update_prefs\"",
        "listen(\"update:progress\"",
    ] {
        assert!(
            window.contains(needle),
            "the update module lacks `{needle}`"
        );
    }
    let poll = block_after(window, "const updateAmbient = idlePoller({");
    assert!(
        poll.contains("every: USAGE_AMBIENT_MS"),
        "the update clock rides the status bar's period, no timer of its own:\n{poll}"
    );
    let boot = block_after(window, "function armUpdateBootCheck(");
    assert!(
        boot.contains("updateSpec.check_after_boot_secs"),
        "the one boot timer reads the table through update_spec:\n{boot}"
    );
    assert!(
        !window.contains("6 * 60 * 60") && !window.contains("21600"),
        "the six-hour number is Rust's, never the window's"
    );
    let restart = block_after(window, "function restartToInstall(");
    assert!(
        restart.contains("askBeforeRestart(\"update-install\")"),
        "the pane's restart is the one road, asked about first (t-6428):\n{restart}"
    );

    let markup = include_str!("../../../../ui/index.html");
    assert_eq!(
        markup.matches("data-pane=\"update\"").count(),
        2,
        "one rail item and one section"
    );
    let section = markup_between(
        markup,
        "<section class=\"settings-pane\" data-pane=\"update\"",
        "</section>",
    );
    for id in [
        "update-running",
        "update-status",
        "update-last-checked",
        "update-check-now",
        "update-progress",
        "update-download",
        "update-restart",
        "update-skip",
        "update-policy",
        "update-channel",
        "update-history",
        "update-history-empty",
        "update-history-refresh",
        "update-zo-note",
    ] {
        assert!(
            section.contains(&format!("id=\"{id}\"")),
            "the pane lacks #{id}"
        );
    }
    assert_eq!(
        section
            .matches("type=\"radio\" name=\"update-policy\"")
            .count(),
        3,
        "three policy radios"
    );
    assert!(section.contains("role=\"radiogroup\""));
    assert!(!section.contains(" title="), "no native title attributes");

    let i18n = super::support::I18N_CATALOGS;
    for key in [
        "settings.update.pane",
        "settings.update.about",
        "settings.update.checkNow",
        "settings.update.download",
        "settings.update.restartInstall",
        "settings.update.skip",
        "settings.update.policy",
        "settings.update.policyAsk",
        "settings.update.policyAuto",
        "settings.update.policyOff",
        "settings.update.channel",
        "settings.update.channelStable",
        "settings.update.channelBeta",
        "settings.update.history",
        "settings.update.historyEmpty",
        "settings.update.status.available",
        "settings.update.status.downloading",
        "settings.update.status.ready",
        "settings.update.status.failed",
        "settings.update.fail.noAssetForPlatform",
        "settings.update.fail.nothingPublished",
        "settings.update.readyVersion",
        "update.available",
        "update.readyVersion",
    ] {
        assert_eq!(
            i18n.matches(&format!("\"{key}\"")).count(),
            4,
            "{key} must be in en/ja/zh/es"
        );
    }

    // Three registries, one file (the build stamp reads the dist copier's
    // list; here: the file is in all three at all).
    assert!(include_str!("../../../../scripts/build-ui-dist.mjs").contains("\"shell-update.js\","));
    assert!(include_str!("../../src/ui_source.rs").contains("\"shell-update.js\","));
    assert!(include_str!("support.rs").contains("\"shell-update.js\","));
    assert!(markup.contains("<script defer src=\"./shell-update.js\"></script>"));
}

// Global declaration/scope rules are checked with the loaded script list by
// scripts/window-scope.mjs, including the function/var uniqueness policy.

/// §2.4: zo rides along. The release overlay — and only it — names `bin/zo`
/// as a resource (tauri-build copies resources at compile time and refuses a
/// missing path, so a dev build must not ask for one); the overlay keeps
/// every resource the base names; `npm run tauri:release` stages the binary
/// before `tauri build`; the staged path is gitignored; the boot reads the
/// same `bin/zo` under the resource directory, on the existing boot thread,
/// and reports to the update state.
#[test]
fn zo_rides_in_the_release_bundle_and_the_boot_installs_it_beside_the_old_inode() {
    let base: serde_json::Value = tauri_conf();
    let overlay: serde_json::Value =
        serde_json::from_str(include_str!("../../tauri.release.conf.json")).expect("overlay JSON");
    let base_resources = base["bundle"]["resources"]
        .as_array()
        .expect("base resources");
    let overlay_resources = overlay["bundle"]["resources"]
        .as_object()
        .expect("overlay resource map preserves platform resource mappings");
    for resource in base_resources {
        let path = resource.as_str().expect("base resource path");
        assert_eq!(
            overlay_resources
                .get(path)
                .and_then(serde_json::Value::as_str),
            Some(path),
            "the release overlay must preserve the base resource destination: {path}"
        );
    }
    assert_eq!(
        overlay_resources.get("bin/zo"),
        Some(&serde_json::json!("bin/zo"))
    );
    assert!(
        !base_resources.contains(&serde_json::json!("bin/zo")),
        "a dev build carries no zo and must not ask tauri-build for one"
    );

    let package = include_str!("../../../../package.json");
    let release = package
        .lines()
        .find(|line| line.contains("\"tauri:release\""))
        .expect("the tauri:release script");
    let stage = release.find("scripts/stage-zo.mjs").expect("zo is staged");
    let build = release.find("tauri build").expect("then built");
    assert!(stage < build, "stage before build: {release}");
    assert!(
        include_str!("../../../../.gitignore").contains("crates/zerocode-shell/bin/"),
        "the staged binary is never committed"
    );

    let companion = strip_rust_comments(
        include_str!("../../src/zo_companion.rs")
            .split_once("#[cfg(test)]")
            .map_or(include_str!("../../src/zo_companion.rs"), |(before, _)| {
                before
            }),
    );
    assert!(companion.contains("const BUNDLED_ZO: &[&str] = &[\"bin\", \"zo\"];"));
    // Installed path and platform suffix are exercised by zo_companion's
    // filesystem tests; they must not be tied to a constant's text here.
    assert!(companion.contains("const ZO_NEW: &str = \".zo.new\";"));
    assert!(
        companion.contains("std::fs::rename(&staged, target)"),
        "the swap is one rename; the old inode lives on under a running zo"
    );
    assert!(
        !companion.contains("fs::write(") && !companion.contains("remove_file("),
        "the companion never writes over or deletes the installed zo"
    );
    let main = strip_rust_comments(include_str!("../../src/main.rs"));
    assert!(
        main.contains("zo_companion::run_at_boot(zo_resources.as_deref(), &home, &app_version)"),
        "the boot runs the companion once"
    );
    assert!(
        main.contains(".note_zo(report)"),
        "and the report reaches the update state for the pane"
    );
    assert_eq!(
        main.matches("zo_companion::run_at_boot(").count(),
        1,
        "once, on the boot thread that already exists"
    );
    let _ = shipped_backend();
}

/// t-6428: leaving the window waits on the beat that already exists, and
/// goes by the roads that already exist. The beat walks a 「끝나면」 armed or
/// a question standing — reading a census only while a wait is armed — and
/// a road that goes restarts through `relaunch_window`, the one restart
/// road, or closes the main window; the four commands the window's question
/// needs are registered.
#[test]
fn the_way_out_waits_on_the_beat_and_goes_by_the_one_restart_road() {
    let backend = shipped_backend();
    let beat = block_after(backend, "fn beat_standing_orders(");
    assert!(
        beat.contains("crate::cmd::appearance::beat_leaving(&beating);"),
        "the way out is not walked on the beat:\n{beat}"
    );
    let watching = block_after(backend, "pub(crate) fn beat_leaving(");
    assert!(
        watching.contains("if !exit_runtime::watching() {")
            && watching.contains("exit_runtime::beat_reading(")
            && watching.contains("take_census(&reading).busy()"),
        "the beat reads a census when nothing waits:\n{watching}"
    );
    let leave = block_after(
        backend,
        "fn leave(app: &AppHandle, asking: exit_runtime::Asking)",
    );
    assert!(
        leave.contains("relaunch_window(app.clone()") && leave.contains("window.close()"),
        "a road that asked goes some other way:\n{leave}"
    );
    let main = strip_rust_comments(include_str!("../../src/main.rs"));
    for command in [
        "busy_census",
        "cmd::appearance::leave_shown",
        "leave_when_idle",
        "leave_now",
        "leave_cancel",
    ] {
        assert!(
            main.contains(&format!("            {command},\n")),
            "{command} is registered in generate_handler!"
        );
    }
}

/// t-6428: the main window's close — the road the window was left by nine
/// times in nine over the 37 hours measured before this — asks the same
/// census before it goes. The tray's hide still comes first; a close the
/// person chose, or one the road went for them, passes; where there is no
/// separate Quit, the window can retry a wait. Work in progress holds
/// the close and the window asks through the one question function. The
/// press is judged in `exit_runtime::close_pressed`, whose own tests hold
/// its order (t-49062); the window hands it the one census, the one
/// question and the close 「지금」 takes.
#[test]
fn closing_the_window_asks_the_one_census_first() {
    let main = strip_rust_comments(include_str!("../../src/main.rs"));
    let tray = main
        .find(".hide_main_on_close(handle)")
        .expect("the tray's close");
    let asks = main
        .find("cmd::appearance::close_asks_first(handle)")
        .expect("the close asks first");
    assert!(
        tray < asks,
        "the tray hides a close before it is asked about"
    );
    let backend = shipped_backend();
    let asking = block_after(backend, "pub(crate) fn close_asks_first(");
    assert!(
        asking.contains("exit_runtime::close_pressed(MainWindowClose(app.clone()))"),
        "the close is judged somewhere else:\n{asking}"
    );
    let doors = block_after(backend, "impl exit_runtime::Closing for MainWindowClose {");
    for needle in [
        "take_census(&self.0).busy()",
        "\"exit:ask\"",
        "\"exit:overdue\"",
        "LeaveCensus::of(exit_runtime::Asking::Close, busy)",
        "leave(&handle, exit_runtime::Asking::Close)",
    ] {
        assert!(
            doors.contains(needle),
            "the close's doors lost `{needle}`:\n{doors}"
        );
    }
    assert!(block_after(doors, "fn window_is_only_exit(").contains("cfg!(target_os = \"linux\")"));
    let fallback = block_after(doors, "fn fallback(");
    let scheduled = block_after(fallback, ".run_on_main_thread(move ||");
    let question = block_after(scheduled, "if exit_runtime::confirm_native(close_id, ||");
    assert!(question.contains("crate::macos_close::confirm(locale)"));
    assert!(question.contains("crate::native_close::confirm(&app, locale)"));
    assert!(scheduled.contains("leave(&app, exit_runtime::Asking::Close)"));
    assert!(fallback.contains("\"exit:withdraw-close\""));
    let window = window_source();
    let heard = block_after(window, "listen(\"exit:ask\"");
    assert!(
        block_after(backend, "pub(crate) fn beat_leaving(").contains("exit_runtime::ask_overdue(")
    );
    assert!(block_after(window, "function watchClosePrompt(").contains("invoke(\"leave_shown\""));
    assert!(
        heard.contains("askLeaving(census"),
        "the window's close is asked some other way:\n{heard}"
    );
}

#[test]
fn windows_close_asks_about_the_localized_quit_action() {
    let native = strip_rust_comments(include_str!("../../src/native_close.rs"));
    let ask = block_after(&native, "#[cfg(windows)]\nfn ask(");
    assert!(ask.contains("let (title, _, quit) = labels(locale);"));
    let question = block_after(ask, "let question = match locale {");
    for arm in [
        r#""es" => format!("¿{quit}?"),"#,
        r#""ja" => format!("{quit}しますか？"),"#,
        r#""zh" => format!("{quit}吗？"),"#,
        r#""en" => format!("{quit}?"),"#,
        r#"_ => format!("{quit}하시겠습니까?"),"#,
    ] {
        assert!(question.contains(arm), "Windows close lost `{arm}`");
    }
    assert!(ask.contains(r#"let message = HSTRING::from(format!("{title}\n\n{question}"));"#));
    let call = block_after(ask, "MessageBoxW(");
    assert_eq!(call.split(',').nth(1).map(str::trim), Some("&message"));
}

#[test]
fn native_close_defaults_to_cancel_and_accepts_only_the_quit_button() {
    let native = strip_rust_comments(include_str!("../../src/native_close.rs"));
    for needle in [
        "window.hwnd()",
        "MessageBoxW(",
        "MB_OKCANCEL | MB_DEFBUTTON2",
        "response == IDOK",
        "window.gtk_window()",
        "MessageDialog::new(",
        "let stay = dialog.add_button(cancel, ResponseType::Cancel)",
        "dialog.add_button(quit, ResponseType::Accept)",
        "dialog.set_default_response(ResponseType::Cancel)",
        "stay.grab_focus()",
        "dialog.destroy()",
        "response == ResponseType::Accept",
    ] {
        assert!(native.contains(needle), "native close lost `{needle}`");
    }
}
