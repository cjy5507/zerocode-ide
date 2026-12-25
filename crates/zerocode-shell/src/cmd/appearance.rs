//! Appearance commands.

use crate::*;

/// The terminal's settings, as the window should draw them.
#[tauri::command(async)]
pub(crate) fn terminal_prefs(state: State<'_, AppState>) -> TerminalPrefs {
    load_settings_for_boot(state.settings())
        .document
        .terminal_prefs
}

/// Report only the native facts the Windows-only settings cannot know.
///
/// Keeping executable discovery here means the renderer never guesses from a
/// PATH string and never exposes a general-purpose process probe.
#[tauri::command(async)]
pub(crate) fn terminal_windows_status() -> WindowsTerminalStatus {
    WindowsTerminalStatus {
        supported: cfg!(windows),
        pwsh_available: cfg!(windows) && program_exists(POWERSHELL_7),
        git_bash_available: cfg!(windows) && installed_windows_git_bash().is_some(),
    }
}

/// Parse Warp YAML away from the renderer and away from Tauri's event loop.
///
/// `None` is a native-picker cancel, not an empty scan. Individual malformed
/// files are reported in the typed preview so one bad theme cannot hide the
/// valid themes next to it.
#[tauri::command]
pub(crate) async fn preview_warp_terminal_themes(
    app: AppHandle,
    source: WarpThemeImportSource,
) -> Result<Option<WarpThemePreview>, String> {
    enum PreviewTask {
        Auto,
        Files(Vec<PathBuf>),
        Folder(PathBuf),
    }

    let task = match source {
        WarpThemeImportSource::Auto => PreviewTask::Auto,
        WarpThemeImportSource::Files => {
            let picked = pick_paths(
                &app,
                zerocode_core::pick::PickRequest::new(zerocode_core::pick::PickKind::Files)
                    .filtered("Warp YAML theme", &["yaml", "yml"]),
            )
            .await?;
            if picked.is_empty() {
                return Ok(None);
            }
            PreviewTask::Files(picked)
        }
        WarpThemeImportSource::Folder => {
            let mut picked = pick_paths(
                &app,
                zerocode_core::pick::PickRequest::new(zerocode_core::pick::PickKind::Folder),
            )
            .await?;
            let Some(path) = picked.pop() else {
                return Ok(None);
            };
            PreviewTask::Folder(path)
        }
    };

    let preview = tauri::async_runtime::spawn_blocking(move || match task {
        PreviewTask::Auto => terminal_theme_import::preview_auto(),
        PreviewTask::Files(paths) => terminal_theme_import::preview_files(paths),
        PreviewTask::Folder(path) => terminal_theme_import::preview_folder(&path),
    });
    tokio::time::timeout(THEME_PREVIEW_BUDGET, preview)
        .await
        .map_err(|_| "테마 미리보기 제한 시간 5초를 넘었습니다")?
        .map(Some)
        .map_err(|error| format!("테마 미리보기를 만들지 못했습니다: {error}"))
}

/// Discover and parse Ghostty's native config without blocking Tauri's event
/// loop. The returned patch contains only values that differ from the latest
/// canonical settings snapshot, so the dialog never advertises a no-op.
#[tauri::command]
pub(crate) async fn preview_ghostty_import(
    state: State<'_, AppState>,
) -> Result<ghostty_import::GhosttyImportPreview, String> {
    let current = load_settings_resilient(state.settings()).document;
    let preview = tauri::async_runtime::spawn_blocking(ghostty_import::preview_auto);
    let preview = tokio::time::timeout(THEME_PREVIEW_BUDGET, preview)
        .await
        .map_err(|_| "Ghostty 설정 미리보기 제한 시간 5초를 넘었습니다")?
        .map_err(|error| format!("Ghostty 설정 미리보기를 만들지 못했습니다: {error}"))?;
    Ok(preview.against(&current))
}

/// Apply every compatible Ghostty field as one settings revision.
///
/// Terminal appearance, window material, and middle-click behavior must never
/// become three independently durable partial imports. The repository lock,
/// normalization, settings event, and returned canonical snapshot therefore
/// share this single command.
#[tauri::command(async)]
pub(crate) fn apply_ghostty_import(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    patch: ghostty_import::GhosttyImportPatch,
) -> Result<SettingsSnapshot, String> {
    commit_setting(
        &app,
        &webview,
        &state,
        &[
            setting_key::TERMINAL_PREFS,
            setting_key::WINDOW_MATERIAL,
            setting_key::EDITING_PREFS,
        ],
        move |settings| {
            patch.apply(settings);
            Ok(())
        },
    )
}

/// The renderer says what it paints terminals with, and every shell is told.
///
/// The grid answers `OSC 10/11/12 ; ?` only with colours it was handed, and
/// the renderer alone knows the resolved palette (theme, light or dark
/// variant, the person's overrides), so it reports whenever that changes.
/// Open shells are dressed here; shells opened later are dressed by
/// `hold_terminal`. A program's own `OSC 11 ; rgb:…` override is dropped with
/// the theme it was layered on (`Grid::set_colors`).
#[tauri::command(async)]
pub(crate) fn report_terminal_colors(
    app: AppHandle,
    state: State<'_, AppState>,
    report: TerminalColorsReport,
) -> Result<(), String> {
    let colors = Arc::new(report.to_colors()?);
    state.terminal_palette().tell(state.terminals(), colors);
    // The same palette is what Claude Code's own colours are made of, when
    // the person asked for that.
    sync_claude_theme(&app);
    Ok(())
}

/// Bring this window's Claude Code home in step with the terminal palette, or
/// let go of it — whichever the person's setting says
/// ([`crate::claude_theme_sync`]). Asked for where either can have changed: a
/// palette report, a terminal preference saved. A setting that is on before
/// the renderer has reported any colours waits for its first report, which
/// every boot sends.
///
/// The pass runs on a thread of its own, one at a time, and reads the setting
/// and the palette when its turn comes. A takeover starts the CLI to ask its
/// version, which is not a wait to put in front of a saved setting; and a
/// report and the switch arrive on different threads, where the older of two
/// palettes must not be the one left in the file. A request made while a pass
/// is still waiting its turn is that pass — a colour dragged across a picker
/// reports sixty palettes a second.
///
/// Never an error to the caller: a theme that could not be written is a
/// line in the window's log, and the next palette report tries again.
fn sync_claude_theme(app: &AppHandle) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static WAITING: AtomicBool = AtomicBool::new(false);
    static TURN: Mutex<()> = Mutex::new(());
    // Off, and nothing to put back: no pass, and no thread to find that out —
    // which is every palette report of a window that never turned this on.
    {
        let state = app.state::<AppState>();
        let on = remembered_settings(state.settings())
            .document
            .terminal_prefs
            .match_claude_theme;
        if !on && !crate::claude_theme_sync::holds_record(state.config_root()) {
            return;
        }
    }
    if WAITING.swap(true, Ordering::AcqRel) {
        return;
    }
    let app = app.clone();
    let started = std::thread::Builder::new()
        .name("claude-theme".into())
        .spawn(move || {
            let _turn = TURN
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            // Cleared before anything is read: a request from here on may be
            // for a state this pass does not see, and gets a pass of its own.
            WAITING.store(false, Ordering::Release);
            let state = app.state::<AppState>();
            // What a pass wrote is a line in the window's log — the theme
            // key of somebody's settings does not change with nothing said.
            let said = match claude_theme_pass(&state) {
                Ok(pass) if pass.wrote_settings => "the theme named in settings.json was changed",
                Ok(pass) if pass.wrote_theme => "themes/zerocode.json was written",
                Ok(_) => return,
                Err(error) => {
                    note_window_event(state.local_data_root(), &format!("claude theme: {error}"));
                    return;
                }
            };
            note_window_event(state.local_data_root(), &format!("claude theme: {said}"));
        });
    if started.is_err() {
        WAITING.store(false, Ordering::Release);
    }
}

/// One pass of [`sync_claude_theme`], over what is true now.
fn claude_theme_pass(state: &AppState) -> Result<crate::claude_theme_sync::Pass, String> {
    use crate::claude_theme_sync::{Pass, Target, palette_of, sync};
    use zerocode_core::claude_theme as theme;
    let on = remembered_settings(state.settings())
        .document
        .terminal_prefs
        .match_claude_theme;
    let target_root = state.config_root();
    match (on, state.terminal_palette().current()) {
        (true, None) => Ok(Pass::default()),
        (true, Some(colors)) => {
            let made = theme::theme_from_terminal(&palette_of(&colors));
            sync(
                target_root,
                Target::Match {
                    theme: &made,
                    loads_custom_themes: &claude_loads_custom_themes,
                },
            )
        }
        (false, colors) => {
            let terminal_base = colors.map_or("dark", |held| {
                let background = held.background;
                theme::base_of([background.0, background.1, background.2])
            });
            sync(target_root, Target::Release { terminal_base })
        }
    }
}

/// How long the installed Claude Code may take to say its version.
const CLAUDE_VERSION_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Whether the Claude Code this window launches loads a custom theme — its
/// own `--version`, asked once at the takeover and at no other time. A CLI
/// that is not installed, or does not answer, is not handed a setting an
/// older one chokes on.
fn claude_loads_custom_themes() -> bool {
    claude_program()
        .and_then(|program| {
            crate::slash_catalog::captured_lines(
                Path::new(&program),
                &["--version"],
                CLAUDE_VERSION_WAIT,
            )
        })
        .is_some_and(|lines| {
            lines
                .iter()
                .any(|line| zerocode_core::claude_theme::loads_custom_themes(line))
        })
}

/// Store exactly one terminal control against the latest canonical record.
#[tauri::command(async)]
pub(crate) fn patch_terminal_prefs(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    patch: TerminalPrefsPatch,
) -> Result<SettingsSnapshot, String> {
    let changes_scrollback = matches!(&patch, TerminalPrefsPatch::Scrollback(_));
    // The one patch that turns the Claude Code theme on or off. A theme or a
    // colour changed is followed by the renderer's own palette report.
    let changes_claude_theme = matches!(&patch, TerminalPrefsPatch::MatchClaudeTheme(_));
    let snapshot = commit_setting(
        &app,
        &webview,
        &state,
        &[setting_key::TERMINAL_PREFS],
        move |settings| {
            patch.apply(&mut settings.terminal_prefs);
            Ok(())
        },
    )?;
    if changes_scrollback {
        let scrollback = snapshot.document.terminal_prefs.scrollback;
        for pty in state.terminals().handles() {
            lock_pty(&pty)
                .terminal_mut()
                .grid_mut()
                .set_scrollback_cap(scrollback);
        }
    }
    if changes_claude_theme {
        sync_claude_theme(&app);
    }
    Ok(snapshot)
}

/// Choose where a new workspace's setup terminal is placed. The command is a
/// typed enum, so invalid renderer strings are rejected by deserialization
/// instead of becoming a silent default.
#[tauri::command(async)]
pub(crate) fn set_setup_script_launch_mode(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    mode: SetupScriptLaunchMode,
) -> Result<SettingsSnapshot, String> {
    commit_setting(
        &app,
        &webview,
        &state,
        &[setting_key::SETUP_SCRIPT_LAUNCH_MODE],
        move |settings| {
            settings.setup_script_launch_mode = mode;
            Ok(())
        },
    )
}

/// Whether the machine is held awake while agents run — Orca's three-way
/// choice, applied to the live power hold the moment it is written.
#[tauri::command(async)]
pub(crate) fn set_computer_awake_mode(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    mode: awake::ComputerAwakeMode,
) -> Result<SettingsSnapshot, String> {
    let snapshot = commit_setting(
        &app,
        &webview,
        &state,
        &[setting_key::COMPUTER_AWAKE_MODE],
        move |settings| {
            settings.computer_awake_mode = mode;
            Ok(())
        },
    )?;
    // After the write, so a refused commit changes nothing on the machine.
    state.awake().set_mode(mode);
    let (mode, active) = state.awake().status();
    let _ = app.emit_to(
        MAIN_WINDOW_LABEL,
        "computer-awake:changed",
        AwakeStatus { mode, active },
    );
    Ok(snapshot)
}

/// Choose which side receives a shortcut that both the app and the focused
/// terminal can interpret. Terminal-scoped actions remain available in both
/// modes; the renderer owns that live routing distinction.
/// The caffeinate segment's live reading. Poll-shaped on purpose: the two
/// hot gates below PUSH `computer-awake:changed`, and everything slower
/// (the keeper's staleness tick, a pane forgotten by the reaper) is caught
/// by the segment re-asking on the events it already hears.
///
/// Asked off the main thread (t-6388): the reading waits for the keeper to
/// fold in the last request, which can mean a `caffeinate` spawned or
/// reaped first, and the window asks on `system:resumed` — a wake, when
/// hooks are nudging the keeper and macOS may not be running it at all. On
/// 2026-09-23 17:13:44, inside a lid-closed DarkWake, a hang report found
/// the main thread standing in this command for 15,055 ms.
#[tauri::command(async)]
pub(crate) fn computer_awake_status(state: State<'_, AppState>) -> AwakeStatus {
    let _crumb = crate::crumbs::Command::enter("computer_awake_status");
    let (mode, active) = state.awake().status();
    AwakeStatus { mode, active }
}

#[tauri::command(async)]
pub(crate) fn set_terminal_shortcut_policy(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    policy: TerminalShortcutPolicy,
) -> Result<SettingsSnapshot, String> {
    commit_setting(
        &app,
        &webview,
        &state,
        &[setting_key::TERMINAL_SHORTCUT_POLICY],
        move |settings| {
            settings.terminal_shortcut_policy = policy;
            Ok(())
        },
    )
}

/// What a new terminal runs, as the words it means.
///
/// The line form is for the settings field, where a person edits it. Anything
/// that needs the *program* asks for this instead: splitting the line again
/// in the window turned `"/opt/my tools/zo"` into `my`, which is the wrong
/// word on a button that claims to name what it will start.
#[tauri::command(async)]
pub(crate) fn terminal_command_argv(state: State<'_, AppState>) -> Vec<String> {
    split_command(
        &load_settings_for_boot(state.settings())
            .document
            .terminal_command,
    )
}

/// Something went wrong in the window, said where a person can read it.
///
/// A webview that throws during boot goes quiet: the window is up, the panels
/// are drawn, and nothing says why the stage never filled. This session lost
/// hours to exactly that. The window reports here instead, and the message
/// lands in the same stderr as everything else the process says.
/// How much memory this app is holding, in bytes: itself and everything it
/// started, the figure the opened manager totals. The closed segment said this
/// process alone — 1.4 GB beside the manager's 9.2 (2026-12-24).
///
/// Orca's status bar reports this and it is a real number rather than a
/// decoration: an IDE holding eight ptys and eight agents is a process worth
/// glancing at. Resident size is what a person means by "how much is it
/// using", and it is what Activity Monitor shows.
///
/// `0` where we cannot answer, which the window renders as nothing at all
/// rather than as a wrong number. Windows answers for this process alone: its
/// process table costs a PowerShell, and this is asked on a beat.
#[tauri::command(async)]
pub(crate) fn process_memory() -> u64 {
    if cfg!(windows) {
        return resident_bytes();
    }
    resource_usage::tree_memory(std::process::id()).unwrap_or_else(resident_bytes)
}

/// CPU and resident-memory usage for this application and every native child
/// it owns, including Android emulators recovered after an application crash.
///
/// Renderer `seats` may group a known session under a workspace, but can never
/// introduce a process: roots come exclusively from the native terminal pool
/// and lane registry, while emulator roots come from the native durable owner
/// and are checked against this exact process-table sample's start identities.
/// Remote transports remain in the result with unavailable metrics rather than
/// borrowing a meaningless local pid.
#[tauri::command]
pub(crate) async fn resource_snapshot(
    state: State<'_, AppState>,
    seats: Vec<resource_usage::ResourceSeat>,
) -> Result<resource_usage::ResourceSnapshot, String> {
    let seats = resource_usage::seat_map(seats)?;
    let mut roots = Vec::new();
    {
        let entries = state.terminals().entries();
        roots.extend(entries.iter().map(|(term, held)| {
            let session = format!("term:{term}");
            resource_usage::ResourceRoot {
                worktree: seats.get(&session).cloned().flatten(),
                session,
                pid: lock_pty(held).pid(),
            }
        }));
    }
    {
        let registry = state.registry();
        roots.extend(registry.lanes().map(|lane| {
            let session = format!("lane:{}", lane.id);
            resource_usage::ResourceRoot {
                worktree: seats
                    .get(&session)
                    .cloned()
                    .flatten()
                    .or_else(|| lane.worktree_id.clone()),
                session,
                pid: registry.pid(lane.id),
            }
        }));
    }
    let local_data_root = state.local_data_root().to_path_buf();
    let (sample, native_roots) = tauri::async_runtime::spawn_blocking(move || {
        let sample = resource_usage::enumerate_processes()?;
        let native_roots = emulator::managed_resource_processes(&local_data_root, &sample);
        Ok::<_, String>((sample, native_roots))
    })
    .await
    .map_err(|error| error.to_string())??;
    Ok(state
        .resource_usage()
        .snapshot_with_native(sample, roots, std::process::id(), native_roots))
}

/// Every listening TCP socket on this machine.
///
/// The whole machine, not this window's children — measured, and it is the
/// surprising part. Orca runs a system-wide scan and then ATTRIBUTES what it
/// finds: a socket whose process sits in a checkout is that workspace's, and
/// everything else is `external` in its own section
/// (`scanDarwinLsofPorts`/`enrichPort`, out/main/index.js:148419, :148618).
/// There is no bookkeeping of processes the app started, which is what makes
/// the feature worth having — the dev server you started in a real terminal
/// an hour ago still shows up.
#[tauri::command(async)]
pub(crate) fn listening_ports(state: State<'_, AppState>) -> PortScan {
    let here = state.active();
    let platform = std::env::consts::OS.to_string();
    let Some(raw) = scan_listeners() else {
        return PortScan {
            ports: Vec::new(),
            // Said the way Orca says it: which platform, and what about it.
            unavailable: Some(listeners_unread(&platform)),
            platform,
        };
    };

    let found = parse_lsof_listeners(&raw);
    let cwds = process_cwds(&found.iter().map(|row| row.pid).collect::<Vec<_>>());

    // The checkouts this window knows about, longest path first so a worktree
    // nested inside another is the one that claims a process standing in it.
    let mut roots: Vec<(String, String)> = here
        .orchestrator
        .and_then(|orchestrator| orchestrator.list().ok())
        .map(|worktrees| {
            worktrees
                .into_iter()
                .map(|worktree| {
                    let path = worktree.path.to_string_lossy().to_string();
                    let name = worktree
                        .path
                        .file_name()
                        .map(|name| name.to_string_lossy().to_string())
                        .unwrap_or_else(|| path.clone());
                    (path, name)
                })
                .collect()
        })
        .unwrap_or_default();
    roots.sort_by_key(|(path, _)| std::cmp::Reverse(path.len()));

    let mut ports: Vec<ListeningPort> = found
        .into_iter()
        .map(|row| {
            let owner = cwds
                .get(&row.pid)
                .and_then(|cwd| served_workspace(&row.process, cwd, &roots));
            ListeningPort {
                port: row.port,
                connect_host: connect_host(&row.bind_host),
                bind_host: row.bind_host,
                pid: row.pid,
                process: row.process,
                owner: owner.map(|(_, name)| name.clone()),
                owner_path: owner.map(|(path, _)| path.clone()),
            }
        })
        .collect();

    // A workspace's own ports first — they are why this was opened — and by
    // number within each group so the list does not reshuffle between scans.
    ports.sort_by(|left, right| {
        left.owner
            .is_none()
            .cmp(&right.owner.is_none())
            .then(left.port.cmp(&right.port))
            .then(left.pid.cmp(&right.pid))
    });
    ports.truncate(PORT_LIMIT);

    PortScan {
        ports,
        unavailable: None,
        platform,
    }
}

/// 워크스페이스 소유로 확인된 리스너만 멈춘다(Orca `killWorkspacePortForTarget`).
///
/// 렌더러가 준 pid는 요청 순간의 사실 — 지금의 사실로 재검증한다: 그 pid가
/// **여전히 그 포트를 리슨하고**, 그 cwd가 **여전히 이 창이 아는 체크아웃
/// 안**일 때만 SIGTERM. 스캔과 kill 사이에 pid가 재사용됐다면 첫 검증이
/// 걸러낸다. 강제(-9)는 없다 — 서버가 제 뒷정리를 할 기회는 서버의 것이다.
#[tauri::command(async)]
pub(crate) fn stop_workspace_port(
    webview: tauri::Webview,
    state: State<'_, AppState>,
    pid: u32,
    port: u16,
) -> Result<(), String> {
    from_the_main_webview(&webview)?;
    let raw = scan_listeners().ok_or_else(|| listeners_unread(std::env::consts::OS))?;
    let rows = parse_lsof_listeners(&raw);
    let row = rows
        .iter()
        .find(|row| row.pid == pid && row.port == port)
        .ok_or("그 프로세스는 더 이상 그 포트를 듣지 않습니다")?;
    let cwds = process_cwds(&[pid]);
    let cwd = cwds
        .get(&pid)
        .ok_or("그 프로세스의 자리를 읽을 수 없습니다")?;
    let here = state.active();
    let mut roots: Vec<(String, String)> = here
        .orchestrator
        .and_then(|orchestrator| orchestrator.list().ok())
        .map(|worktrees| {
            worktrees
                .into_iter()
                .map(|worktree| {
                    let path = worktree.path.to_string_lossy().to_string();
                    let name = worktree
                        .path
                        .file_name()
                        .map(|name| name.to_string_lossy().to_string())
                        .unwrap_or_else(|| path.clone());
                    (path, name)
                })
                .collect()
        })
        .unwrap_or_default();
    roots.sort_by_key(|(path, _)| std::cmp::Reverse(path.len()));
    if served_workspace(&row.process, cwd, &roots).is_none() {
        return Err("이 프로젝트의 프로세스가 아닙니다".to_string());
    }
    #[cfg(unix)]
    {
        if unsafe { libc::kill(pid as i32, libc::SIGTERM) } != 0 {
            return Err("프로세스를 멈출 수 없습니다".to_string());
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let out = crate::proc::quiet_command("taskkill")
            .args(["/PID", &pid.to_string()])
            .output()
            .map_err(|error| error.to_string())?;
        if !out.status.success() {
            return Err("프로세스를 멈출 수 없습니다".to_string());
        }
        Ok(())
    }
}

#[tauri::command(async)]
pub(crate) fn log_window_error(state: State<'_, AppState>, message: String) {
    eprintln!("window: {message}");
    note_window_event(state.local_data_root(), &format!("window: {message}"));
}

/// Remember the language. A code we do not ship is refused rather than
/// stored: the window would read it back at boot and resolve it to nothing.
#[tauri::command(async)]
pub(crate) fn set_locale(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    code: String,
) -> Result<SettingsSnapshot, String> {
    validate_locale(&code)?;
    commit_setting(
        &app,
        &webview,
        &state,
        &[setting_key::LOCALE],
        move |settings| {
            settings.locale = code;
            Ok(())
        },
    )
}

/// Remember the treatment. A name the tokens do not bind is refused for the
/// same reason a language we do not ship is: the window would read it back at
/// boot and resolve it to nothing.
#[tauri::command(async)]
pub(crate) fn set_theme(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    code: String,
) -> Result<SettingsSnapshot, String> {
    validate_theme(&code)?;
    commit_setting(
        &app,
        &webview,
        &state,
        &[setting_key::THEME],
        move |settings| {
            settings.theme = code;
            Ok(())
        },
    )
}

pub(crate) fn validate_ide_theme_selection(
    themes_dir: &Path,
    theme_id: Option<&str>,
) -> Result<Option<String>, String> {
    let Some(raw) = theme_id else {
        return Ok(None);
    };
    zerocode_core::ide_theme::validate_theme_id(raw)
        .map_err(|error| format!("invalid IDE theme id `{raw}`: {error}"))?;
    let report = zerocode_core::ide_theme::load_themes(themes_dir);
    if report.themes.iter().any(|theme| theme.id == raw) {
        Ok(Some(raw.to_string()))
    } else {
        Err(format!("unknown IDE theme `{raw}`"))
    }
}

/// List built-in and user declarative IDE themes together with non-fatal load
/// warnings from `<config_root>/themes`.
#[tauri::command(async)]
pub(crate) fn list_ide_themes(
    state: State<'_, AppState>,
) -> zerocode_core::ide_theme::ThemeLoadReport {
    zerocode_core::ide_theme::load_themes(&state.config_root().join("themes"))
}

/// Select a declarative custom IDE theme by ID, or pass `None` to fall back
/// to the built-in `system`/`dark`/`light` `theme` setting.
#[tauri::command(async)]
pub(crate) fn set_ide_theme(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    theme_id: Option<String>,
) -> Result<SettingsSnapshot, String> {
    let selected =
        validate_ide_theme_selection(&state.config_root().join("themes"), theme_id.as_deref())?;
    commit_setting(
        &app,
        &webview,
        &state,
        &[setting_key::CUSTOM_THEME],
        move |settings| {
            settings.custom_theme = selected;
            Ok(())
        },
    )
}

/// Apply Orca's logarithmic UI zoom to this renderer only. Persistence is a
/// separate field patch below, so every app-owned webview can consume the
/// canonical snapshot through the same live path without a global window
/// registry or broad renderer webview permission.
#[tauri::command]
pub(crate) fn apply_ui_zoom(webview: tauri::Webview, zoom_level: f64) -> Result<(), String> {
    let _crumb = crate::crumbs::Command::enter("apply_ui_zoom");
    webview
        .set_zoom(zoom_level_to_scale(zoom_level))
        .map_err(|_| "UI 확대/축소를 적용하지 못했습니다".to_string())
}

/// Persist the UI zoom level. The renderer owns the optimistic/native apply;
/// a failed write is reconciled by the canonical snapshot returned through
/// `commitSetting`, just like the other Appearance controls.
#[tauri::command(async)]
pub(crate) fn set_ui_zoom(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    zoom_level: f64,
) -> Result<SettingsSnapshot, String> {
    let canonical = normalize_zoom_level(zoom_level);
    commit_setting(
        &app,
        &webview,
        &state,
        &[setting_key::UI_ZOOM_LEVEL],
        move |settings| {
            settings.ui_zoom_level = canonical;
            Ok(())
        },
    )
}

/// Remember the face used by the application chrome. Empty input resets to
/// Orca's Geist default; installed-font discovery remains a UI convenience,
/// so a family typed by hand follows the same field patch.
#[tauri::command(async)]
pub(crate) fn set_app_font_family(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    family: String,
) -> Result<SettingsSnapshot, String> {
    let family = normalized_app_font_family(&family);
    commit_setting(
        &app,
        &webview,
        &state,
        &[setting_key::APP_FONT_FAMILY],
        move |settings| {
            settings.app_font_family = family;
            Ok(())
        },
    )
}

/// Remember how big the conversation reads (2026-11-06): `screen` lets a wide
/// page raise the words with its column, `terminal` keeps them the terminal's
/// size, and a size in pixels pins them. What the window could not draw reads
/// as `screen` (`normalized_chat_font_size`).
#[tauri::command(async)]
pub(crate) fn set_chat_font_size(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    size: String,
) -> Result<SettingsSnapshot, String> {
    let size = normalized_chat_font_size(&size);
    commit_setting(
        &app,
        &webview,
        &state,
        &[setting_key::CHAT_FONT_SIZE],
        move |settings| {
            settings.chat_font_size = size;
            Ok(())
        },
    )
}

/// Let an answer's tables and code blocks take a wide page's room (2026-11-06):
/// the prose keeps its reading column either way; `false`, the default, keeps
/// every block on the column.
#[tauri::command(async)]
pub(crate) fn set_chat_wide_blocks(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    wide: bool,
) -> Result<SettingsSnapshot, String> {
    commit_setting(
        &app,
        &webview,
        &state,
        &[setting_key::CHAT_WIDE_BLOCKS],
        move |settings| {
            settings.chat_wide_blocks = wide;
            Ok(())
        },
    )
}

/// Open the sidebar with the conversation list, its destinations folded to one
/// line of marks (2026-11-08, the T3 Code chat view, stage 2); `false` keeps
/// the sidebar it was. On by default.
#[tauri::command(async)]
pub(crate) fn set_chat_list_sidebar(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    shown: bool,
) -> Result<SettingsSnapshot, String> {
    commit_setting(
        &app,
        &webview,
        &state,
        &[setting_key::CHAT_LIST_SIDEBAR],
        move |settings| {
            settings.chat_list_sidebar = shown;
            Ok(())
        },
    )
}

/// Show or hide the product name in the titlebar. The setting remains
/// reachable from Appearance after the name itself is hidden.
#[tauri::command(async)]
pub(crate) fn set_show_titlebar_app_name(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    visible: bool,
) -> Result<SettingsSnapshot, String> {
    commit_setting(
        &app,
        &webview,
        &state,
        &[setting_key::SHOW_TITLEBAR_APP_NAME],
        move |settings| {
            settings.show_titlebar_app_name = visible;
            Ok(())
        },
    )
}

#[tauri::command(async)]
pub(crate) fn set_show_menu_bar_icon(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    visible: bool,
) -> Result<SettingsSnapshot, String> {
    state.native_tray().apply_menu_bar_preference(
        &app,
        visible,
        || {
            commit_setting(
                &app,
                &webview,
                &state,
                &[setting_key::SHOW_MENU_BAR_ICON],
                move |settings| {
                    settings.show_menu_bar_icon = visible;
                    Ok(())
                },
            )
        },
        || {
            load_settings_for_boot(state.settings())
                .document
                .show_menu_bar_icon
        },
    )
}

/// Keep the process alive on Windows when the main close button is pressed.
/// The native controller updates first so the next close sees the new choice;
/// a rejected settings patch restores the latest canonical value.
#[tauri::command(async)]
pub(crate) fn set_minimize_to_tray_on_close(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    enabled: bool,
) -> Result<SettingsSnapshot, String> {
    state.native_tray().apply_minimize_preference(
        enabled,
        || {
            commit_setting(
                &app,
                &webview,
                &state,
                &[setting_key::MINIMIZE_TO_TRAY_ON_CLOSE],
                move |settings| {
                    settings.minimize_to_tray_on_close = enabled;
                    Ok(())
                },
            )
        },
        || {
            load_settings_for_boot(state.settings())
                .document
                .minimize_to_tray_on_close
        },
    )
}

/// Make closing a Mac's main window quit the app instead of hiding it. Like the
/// Windows close policy, the next close sees the new choice before it is saved.
#[tauri::command(async)]
pub(crate) fn set_quit_on_close(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    enabled: bool,
) -> Result<SettingsSnapshot, String> {
    state.native_tray().apply_quit_preference(
        enabled,
        || {
            commit_setting(
                &app,
                &webview,
                &state,
                &[setting_key::QUIT_ON_CLOSE],
                move |settings| {
                    settings.quit_on_close = enabled;
                    Ok(())
                },
            )
        },
        || {
            load_settings_for_boot(state.settings())
                .document
                .quit_on_close
        },
    )
}

/// Choose Orca's detailed or compact workspace-card layout. The stored bool
/// mirrors Orca's `compactWorktreeCards`; `false` is the detailed default.
#[tauri::command(async)]
pub(crate) fn set_compact_worktree_cards(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    compact: bool,
) -> Result<SettingsSnapshot, String> {
    commit_setting(
        &app,
        &webview,
        &state,
        &[setting_key::COMPACT_WORKTREE_CARDS],
        move |settings| {
            settings.compact_worktree_cards = compact;
            Ok(())
        },
    )
}

/// 카드의 에이전트(워커) 행을 요약할 것인가, 전부 세울 것인가 — 표시 메뉴의
/// 「에이전트 활동 레이아웃」이 부르는 문. 모르는 낱말은 접지 않고 거절한다:
/// 조용히 기본으로 접으면 사람이 고른 것과 창이 그리는 것이 어긋난 채
/// 재시작 뒤에야 드러난다(`SidebarView::parsed`와 같은 규칙).
#[tauri::command(async)]
pub(crate) fn set_agent_activity_display(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    mode: String,
) -> Result<SettingsSnapshot, String> {
    let mode = match mode.as_str() {
        "compact" => AgentActivityDisplay::Compact,
        "full" => AgentActivityDisplay::Full,
        other => return Err(format!("unknown agent activity display: {other}")),
    };
    commit_setting(
        &app,
        &webview,
        &state,
        &[setting_key::AGENT_ACTIVITY_DISPLAY],
        move |settings| {
            settings.agent_activity_display = mode;
            Ok(())
        },
    )
}

/// Include or omit paths matched by `.gitignore` in the file explorer.
/// Detailed ignored-state decoration remains renderer-owned; this patch owns
/// only Orca's persisted visibility choice.
#[tauri::command(async)]
pub(crate) fn set_show_git_ignored_files(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    visible: bool,
) -> Result<SettingsSnapshot, String> {
    commit_setting(
        &app,
        &webview,
        &state,
        &[setting_key::SHOW_GIT_IGNORED_FILES],
        move |settings| {
            settings.show_git_ignored_files = visible;
            Ok(())
        },
    )
}

/// Reorder the live source-control sections without making conflicts part of
/// the preference: unresolved work stays pinned first in every preset.
#[tauri::command(async)]
pub(crate) fn set_source_control_group_order(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    order: SourceControlGroupOrder,
) -> Result<SettingsSnapshot, String> {
    commit_setting(
        &app,
        &webview,
        &state,
        &[setting_key::SOURCE_CONTROL_GROUP_ORDER],
        move |settings| {
            settings.source_control_group_order = order;
            Ok(())
        },
    )
}

/// Choose the implicit base used only by committed-change comparisons.
/// Worktree/repository pins, pull-request targets, and rebase targets remain
/// separate contracts; the resolver below applies this value only after both
/// compare-base pins are absent.
#[tauri::command(async)]
pub(crate) fn set_source_control_compare_base(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    mode: SourceControlCompareBase,
) -> Result<SettingsSnapshot, String> {
    commit_setting(
        &app,
        &webview,
        &state,
        &[setting_key::SOURCE_CONTROL_COMPARE_BASE],
        move |settings| {
            settings.source_control_compare_base = mode;
            Ok(())
        },
    )
}

/// Keep the ordinary local branch which matches a remote workspace base from
/// falling behind. The create path still proves fast-forwardability and a
/// clean checked-out worktree immediately before it moves the ref; this bool
/// grants no destructive fallback.
#[tauri::command(async)]
pub(crate) fn set_refresh_local_base_ref_on_worktree_create(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    enabled: bool,
) -> Result<SettingsSnapshot, String> {
    commit_setting(
        &app,
        &webview,
        &state,
        &[setting_key::REFRESH_LOCAL_BASE_REF_ON_WORKTREE_CREATE],
        move |settings| {
            settings.refresh_local_base_ref_on_worktree_create = enabled;
            Ok(())
        },
    )
}

/// Apply one field of Orca's left-sidebar surface treatment. A tagged patch
/// keeps mode, tint colour, and tint strength independently mergeable across
/// windows while giving the three values one validation owner.
#[tauri::command(async)]
pub(crate) fn patch_left_sidebar_appearance(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    patch: LeftSidebarAppearancePatch,
) -> Result<SettingsSnapshot, String> {
    let changed = patch.setting_key();
    commit_setting(&app, &webview, &state, &[changed], move |settings| {
        patch.apply(settings);
        Ok(())
    })
}

/// Show or hide one status-bar field that this build can actually render.
///
/// This is an item patch rather than a replacement list, so two windows
/// toggling different indicators cannot overwrite one another with stale
/// sibling state.
#[tauri::command(async)]
pub(crate) fn set_status_bar_item(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    item: String,
    enabled: bool,
) -> Result<SettingsSnapshot, String> {
    if !STATUS_BAR_ITEMS.contains(&item.as_str()) {
        return Err(format!("unknown status-bar item: {item}"));
    }
    commit_setting(
        &app,
        &webview,
        &state,
        &[
            setting_key::STATUS_BAR_ITEMS,
            setting_key::STATUS_BAR_ITEMS_OFF,
        ],
        move |settings| {
            switch_status_bar_item(
                &mut settings.status_bar_items,
                &mut settings.status_bar_items_off,
                &item,
                enabled,
            );
            Ok(())
        },
    )
}

/// How see-through the terminal screen is. Orca's `terminalBackgroundOpacity`.
///
/// Clamped rather than refused, for the reason [`WindowMaterial::clamped`]
/// gives: a slider's value is not the sort of thing worth failing on.
#[tauri::command(async)]
pub(crate) fn set_terminal_opacity(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    value: f64,
) -> Result<SettingsSnapshot, String> {
    commit_setting(
        &app,
        &webview,
        &state,
        &[setting_key::WINDOW_MATERIAL],
        move |settings| {
            settings.window_material.terminal_opacity = value;
            Ok(())
        },
    )
}

/// Whether the window is blurred glass. Orca's `windowBackgroundBlur`.
///
/// Stored only. The material is asked for once, while the window is being
/// built, so this takes effect on the next launch — which is exactly what
/// Orca's own switch says ("Requires restart") and why it ships a relaunch
/// button beside it.
#[tauri::command(async)]
pub(crate) fn set_window_blur(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    on: bool,
) -> Result<SettingsSnapshot, String> {
    commit_setting(
        &app,
        &webview,
        &state,
        &[setting_key::WINDOW_MATERIAL],
        move |settings| {
            settings.window_material.blur = on;
            Ok(())
        },
    )
}

/// Who leaving this window would cut, as the window reads it (t-6428): its
/// own pty table names the process at the root of each terminal, and the
/// host's process table what runs under it.
///
/// It asks the ledger's actor and runs the host's `ps`, so a caller on the
/// main thread stands until both answer — the close reads it on a thread of
/// its own (t-49062, [`exit_runtime::close_pressed`]).
pub(crate) fn take_census(app: &AppHandle) -> crate::orchestration::restart_census::RestartCensus {
    let state = app.state::<AppState>();
    let root_of = |term: u32| {
        state
            .terminals()
            .handle(term)
            .and_then(|held| lock_pty(&held).pid())
    };
    // Every pane holding a conversation the window knows, each by the key its
    // tab is filed under (t-11537 C): the census keeps the workers' and the
    // coordinators' own, and the rest are a person's tabs.
    let conversations = || {
        let agents = state.agent_terms().clone();
        let sessions = state.pane_sessions().clone();
        agents
            .into_iter()
            .filter_map(|(term, agent)| {
                sessions
                    .get(&term)
                    .map(|session| crate::orchestration::restart_census::KeyedPane {
                        key: crate::orchestration::restart_census::tab_key(agent, session),
                        term,
                    })
            })
            .collect()
    };
    crate::orchestration::restart_census::take(
        &root_of,
        &resource_usage::enumerate_processes,
        &conversations,
    )
}

/// Close and reopen this process, so a material asked for at startup can be
/// asked for again. Orca's `window.api.app.relaunch()` behind the same banner.
///
/// The one restart road, and therefore the one place a prepared update is
/// swapped in (t-3191, design §2.3): the staged bundle beside the running
/// one takes its name by rename, right here and never earlier, so no running
/// binary is ever overwritten (deploy-overwrite-kills-running-binary). A
/// swap that fails leaves the running bundle as it was and restarts it.
///
/// `door` is the button the window restarted from (t-6428), said back in
/// the goodbye's line; a word no door wears is a restart all the same.
///
/// Not a command of the window's (t-67936): every restart reaches this road
/// through [`leave`], on the person's press or after a wait's notice stood on
/// the screen — a restart the window could invoke here directly would be one
/// nobody saw coming. Before it goes it says its door's line (whose hand, the
/// choice, how long the notice stood) and leaves the note the next window
/// says it came back by.
pub(crate) fn relaunch_window(app: AppHandle, door: Option<String>) {
    let _crumb = crate::crumbs::Command::enter("relaunch_window");
    let road = crate::exit_runtime::begin(crate::exit_runtime::ExitRoad::Restart(
        door.as_deref()
            .and_then(crate::exit_runtime::RestartDoor::named),
    ));
    let root = app.state::<AppState>().local_data_root().to_path_buf();
    if let Some(line) = crate::exit_runtime::door_line(road) {
        crate::note_window_event(&root, &line);
    }
    let note = crate::exit_runtime::restart_note_of(
        road,
        &update_runtime::build_stamp(),
        crate::now_epoch_ms(),
    );
    if let Err(error) = crate::exit_runtime::leave_restart_note(&root, &note) {
        crate::note_window_event(&root, &format!("exit: restart note not left: {error}"));
    }
    // The ledger's goodbye first (t-3058): every seated worker sleeps with
    // its dispatch open, so the panes this restart takes settle nothing. Then
    // the screens and statuses the next window restores from (t-7812 D) —
    // the restart below is followed by no exit event that would.
    crate::exit_runtime::relaunch(road, &crate::ExitSteps(&app));
    // No exit event follows a restart, so the phone link's tailnet mapping
    // comes down here or stands over a loopback port nobody holds.
    crate::phone_link::shutdown();
    if let Some(staged) = app
        .try_state::<cmd::update::UpdateState>()
        .and_then(|held| held.staged())
        && let Some(bundle) = std::env::current_exe()
            .ok()
            .and_then(|exe| update_runtime::app_bundle_of(&exe))
    {
        let _ = update_store::swap_in(&bundle, &staged);
    }
    let _ = crash::clean_exit(app.state::<AppState>().local_data_root());
    // The phone app's phones come back as they were only after a restart
    // that got this far: after the swap, and before Windows' installer or
    // the restart ends this process.
    crate::phone_link::clean_exit();
    // Windows hands a staged update to its installer here, which ends this
    // process and starts the new version itself (t-113717); it comes back
    // only when nothing was staged or the installer could not start.
    #[cfg(windows)]
    if let Some(held) = app.try_state::<cmd::update::UpdateState>() {
        cmd::update::run_staged_installer(&held, &root);
    }
    app.restart();
}

/// The census as a road's question says it (t-6428): the road and its door,
/// who leaving would cut, and how long 「끝나면」 waits on this road — the
/// table's numbers, never the window's.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LeaveCensus {
    road: &'static str,
    door: Option<&'static str>,
    busy: crate::orchestration::restart_census::Busy,
    /// The most 「끝나면」 waits on this road, in whole minutes.
    wait_min: i64,
    /// A reply only applies to the close that raised this question.
    close_id: Option<u64>,
    /// A restart that timed out replaces only its own wait line.
    #[serde(skip_serializing_if = "Option::is_none")]
    request_id: Option<u64>,
}

impl LeaveCensus {
    /// `busy` as `asking`'s question says it.
    fn of(asking: exit_runtime::Asking, busy: crate::orchestration::restart_census::Busy) -> Self {
        let patience = asking.patience();
        Self {
            road: asking.word(),
            door: match asking {
                exit_runtime::Asking::Restart(door) => door.map(exit_runtime::RestartDoor::word),
                exit_runtime::Asking::Close => None,
            },
            busy,
            wait_min: patience.gap_wait_ms / exit_runtime::MINUTE_MS,
            close_id: None,
            request_id: None,
        }
    }
}

fn leave_census(app: &AppHandle, asking: exit_runtime::Asking) -> LeaveCensus {
    LeaveCensus::of(asking, take_census(app).busy())
}

fn asking_of(road: &str, door: Option<&str>) -> Result<exit_runtime::Asking, String> {
    exit_runtime::Asking::named(road, door)
        .ok_or_else(|| format!("창을 나가는 길 중에 「{road}」는 없습니다"))
}

/// Who leaving by this road would cut, asked by a restart button before
/// it goes (t-6428).
#[tauri::command(async)]
pub(crate) fn busy_census(
    app: AppHandle,
    road: String,
    door: Option<String>,
) -> Result<LeaveCensus, String> {
    let _crumb = crate::crumbs::Command::enter("busy_census");
    Ok(leave_census(&app, asking_of(&road, door.as_deref())?))
}

/// Whether closing the main window asks first (t-6428): a press of its
/// close, as [`exit_runtime::close_pressed`] judges it, through this
/// window's doors.
pub(crate) fn close_asks_first(app: &AppHandle) -> bool {
    exit_runtime::close_pressed(MainWindowClose(app.clone()))
}

#[cfg(target_os = "macos")]
pub(crate) fn quit_asks_first(app: &AppHandle) -> bool {
    exit_runtime::quit_pressed(
        MainWindowClose(app.clone()),
        exit_runtime::ExitRoad::Terminate,
    )
}

#[cfg(any(target_os = "macos", windows))]
pub(crate) fn tray_quit_asks_first(app: &AppHandle) {
    exit_runtime::quit_pressed(MainWindowClose(app.clone()), exit_runtime::ExitRoad::Tray);
}

/// The main window's doors for a press of its close: the one census, the
/// question it asks through, and the close itself — the road 「지금」 takes.
/// Each is opened on the close's census thread, never in the close event.
struct MainWindowClose(AppHandle);

impl exit_runtime::Closing for MainWindowClose {
    fn window_is_only_exit(&self) -> bool {
        cfg!(target_os = "linux")
    }

    fn census(&self) -> crate::orchestration::restart_census::Busy {
        take_census(&self.0).busy()
    }

    fn withdraw_notice(&self, request_id: u64) {
        let _ = self
            .0
            .emit_to(crate::MAIN_WINDOW_LABEL, "exit:withdraw-notice", request_id);
    }

    fn ask(
        &self,
        busy: crate::orchestration::restart_census::Busy,
        close_id: u64,
        overdue: bool,
    ) -> bool {
        let mut census = LeaveCensus::of(exit_runtime::Asking::Close, busy);
        census.close_id = Some(close_id);
        let event = if overdue { "exit:overdue" } else { "exit:ask" };
        bring_main_window_forward(&self.0)
            && self
                .0
                .emit_to(crate::MAIN_WINDOW_LABEL, event, census)
                .is_ok()
    }

    fn fallback(&self, close_id: u64) -> bool {
        let app = self.0.clone();
        let scheduled = self
            .0
            .run_on_main_thread(move || {
                if exit_runtime::confirm_native(close_id, || {
                    let Some(state) = app.try_state::<AppState>() else {
                        return false;
                    };
                    let settings = remembered_settings(state.settings());
                    let locale = match settings.document.locale.as_str() {
                        "system" => &settings.system_locale,
                        language => language,
                    };
                    #[cfg(target_os = "macos")]
                    {
                        crate::macos_close::confirm(locale)
                    }
                    #[cfg(not(target_os = "macos"))]
                    {
                        crate::native_close::confirm(&app, locale)
                    }
                }) {
                    leave(&app, exit_runtime::Asking::Close);
                }
            })
            .is_ok();
        let _ = self
            .0
            .emit_to(crate::MAIN_WINDOW_LABEL, "exit:withdraw-close", close_id);
        scheduled
    }

    fn close(&self) {
        let handle = self.0.clone();
        if self
            .0
            .run_on_main_thread(move || leave(&handle, exit_runtime::Asking::Close))
            .is_err()
        {
            exit_runtime::close_failed();
        }
    }
}

#[tauri::command]
pub(crate) fn leave_shown(webview: tauri::Webview, close_id: u64) -> bool {
    let _crumb = crate::crumbs::Command::enter("leave_shown");
    crate::from_the_main_webview(&webview).is_ok() && exit_runtime::close_shown(close_id)
}

/// 「끝나면」: wait on this road for the first gap (t-6428), answering the
/// line the wait stands as from its first second — the census as it is.
/// `by` is the window's word for the hand that armed it (t-67936).
#[tauri::command(async)]
pub(crate) fn leave_when_idle(
    app: AppHandle,
    road: String,
    door: Option<String>,
    by: Option<String>,
    close_id: Option<u64>,
) -> Result<exit_runtime::WaitLine, String> {
    let _crumb = crate::crumbs::Command::enter("leave_when_idle");
    let asking = asking_of(&road, door.as_deref())?;
    let (request_id, busy) =
        exit_runtime::arm(asking, crate::now_epoch_ms(), by.as_deref(), close_id)?;
    Ok(exit_runtime::WaitLine::of(
        request_id,
        asking,
        busy.unwrap_or_else(|| take_census(&app).busy()),
        0,
    ))
}

/// 「지금」: this road goes at once, and the goodbye says it was chosen — or,
/// with `unasked`, that a door went without asking because nothing it would
/// cut was running. With `wait_id` it was pressed on a wait's line, and the
/// wait says which road that is.
#[tauri::command]
pub(crate) fn leave_now(
    app: AppHandle,
    road: String,
    door: Option<String>,
    by: Option<String>,
    unasked: Option<bool>,
    close_id: Option<u64>,
    wait_id: Option<u64>,
) -> Result<(), String> {
    let _crumb = crate::crumbs::Command::enter("leave_now");
    if let Some(wait_id) = wait_id {
        let asking = exit_runtime::leave_waiting(wait_id, by.as_deref())?;
        leave(&app, asking);
        return Ok(());
    }
    let asking = asking_of(&road, door.as_deref())?;
    let choice = if unasked == Some(true) && asking != exit_runtime::Asking::Close {
        exit_runtime::Choice::Unasked
    } else {
        exit_runtime::Choice::Now
    };
    exit_runtime::leave_now(asking, choice, by.as_deref(), close_id)?;
    leave(&app, asking);
    Ok(())
}

/// 「취소」 applies only to the question, wait or notice that sent it.
#[tauri::command]
pub(crate) fn leave_cancel(close_id: Option<u64>, wait_id: Option<u64>, notice_id: Option<u64>) {
    let _crumb = crate::crumbs::Command::enter("leave_cancel");
    exit_runtime::cancel(close_id, wait_id, notice_id);
}

/// The person's hands moved `ago_ms` ago, as the window saw them, while a
/// notice stood (t-67936): the notice holds its road until they have rested.
#[tauri::command]
pub(crate) fn leave_hold(ago_ms: i64) {
    let _crumb = crate::crumbs::Command::enter("leave_hold");
    exit_runtime::hands_moved(crate::now_epoch_ms().saturating_sub(ago_ms.max(0)));
}

/// What a restart left for the window it started (t-67936), beside the
/// build this window runs: taken once, by the main window, so the person
/// reads once which build it came back as and which door it went by. `None`
/// when this start was not a restart.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RestartBack {
    door: Option<String>,
    from_version: String,
    from_commit: String,
    version: String,
    commit: String,
}

#[tauri::command]
pub(crate) fn boot_after_restart(webview: tauri::Webview, app: AppHandle) -> Option<RestartBack> {
    let _crumb = crate::crumbs::Command::enter("boot_after_restart");
    crate::from_the_main_webview(&webview).ok()?;
    let root = app.state::<AppState>().local_data_root().to_path_buf();
    let note = exit_runtime::take_restart_note(&root, crate::now_epoch_ms())?;
    let stamp = update_runtime::build_stamp();
    crate::note_window_event(
        &root,
        &format!(
            "boot after exit door restart:{} · by {} · {} {} → {} {}",
            note.door.as_deref().unwrap_or("unnamed"),
            note.by.as_deref().unwrap_or("unsaid"),
            note.from_version,
            note.from_commit,
            stamp.version,
            stamp.commit,
        ),
    );
    Some(RestartBack {
        door: note.door,
        from_version: note.from_version,
        from_commit: note.from_commit,
        version: stamp.version,
        commit: stamp.commit,
    })
}

/// Only an armed wait reads the census. When the wait expires, ask again
/// with that same reading. A wait's census that does not answer within
/// [`exit_runtime::LEDGER_PATIENCE`] is unknown, and unknown counts as busy:
/// the wait stands, said once in the window's log (t-49062). A restart whose
/// wait found its gap shows its notice first and says its line each whole
/// second; the road goes when the notice ends (t-67936).
pub(crate) fn beat_leaving(app: &AppHandle) {
    if !exit_runtime::watching() {
        return;
    }
    let reading = app.clone();
    match exit_runtime::beat_reading(crate::now_epoch_ms(), move || take_census(&reading).busy()) {
        exit_runtime::ExitBeat::Nothing => {}
        exit_runtime::ExitBeat::Tell(line) => {
            let _ = app.emit_to(crate::MAIN_WINDOW_LABEL, "exit:waiting", line);
        }
        exit_runtime::ExitBeat::Notice(line) => {
            let _ = app.emit_to(crate::MAIN_WINDOW_LABEL, "exit:notice", line);
        }
        exit_runtime::ExitBeat::AskAgain(exit_runtime::Asking::Close, busy, id) => {
            exit_runtime::ask_overdue(MainWindowClose(app.clone()), busy, id);
        }
        exit_runtime::ExitBeat::AskAgain(asking, busy, id) => {
            let mut census = LeaveCensus::of(asking, busy);
            census.request_id = Some(id);
            let _ = app.emit_to(crate::MAIN_WINDOW_LABEL, "exit:overdue", census);
        }
        exit_runtime::ExitBeat::Leave(asking) => {
            let handle = app.clone();
            if app
                .run_on_main_thread(move || leave(&handle, asking))
                .is_err()
                && asking == exit_runtime::Asking::Close
            {
                exit_runtime::close_failed();
            }
        }
        exit_runtime::ExitBeat::Unread(asking) => crate::note_window_event(
            app.state::<AppState>().local_data_root(),
            &format!(
                "exit: the census did not answer within {} ms — the wait to {} stands, \
                 unknown counting as busy",
                exit_runtime::LEDGER_PATIENCE.as_millis(),
                asking.word()
            ),
        ),
    }
}

/// Go by a road that asked: a restart through the one restart road, a
/// close by closing the main window — which, chosen, closes.
fn leave(app: &AppHandle, asking: exit_runtime::Asking) {
    match asking {
        exit_runtime::Asking::Restart(door) => {
            relaunch_window(app.clone(), door.map(|door| door.word().to_string()));
        }
        exit_runtime::Asking::Close => {
            if let Some(road) = exit_runtime::approved_quit() {
                // ExitRequested logs this origin and runs the shared goodbye.
                exit_runtime::begin(road);
                app.exit(0);
            } else if app
                .get_webview_window(crate::MAIN_WINDOW_LABEL)
                .is_none_or(|window| window.close().is_err())
            {
                exit_runtime::close_failed();
            }
        }
    }
}
