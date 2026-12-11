//! t-136780 · t-141880: 오래 사는 자식은 문(`proc::SealedCommand`)으로 뜬다.
//!
//! macOS 의 std 는 파이프를 `pipe()` 로 만든 뒤에야 close-on-exec 를 건다. 그
//! 사이에 std 로 뜬 자식은 그 파이프의 끝을 쥐고, 그 파이프를 읽는 쪽은 그
//! 자식이 사는 내내 끝(EOF)을 받지 못한다. 몇 분 · 몇 시간 사는 자식은 그래서
//! 문으로 뜬다. 아래 목록은 문으로 옮긴 자리들이다 — 창의 모든 띄우기가 아니다.

use super::support::{block_after, strip_rust_comments};
use std::path::Path;

/// File, declaration (inside its impl for a method), and call that seals the child.
const SEALED_SITES: &[(&str, &[&str], &str)] = &[
    (
        "wire_runtime.rs",
        &["impl WireRuntime {", "    pub(crate) fn start_with_road("],
        "SealedCommand::from(",
    ),
    ("emulator/wda.rs", &["fn phone("], "runner::sealed_runner("),
    (
        "emulator/wda/runner.rs",
        &["pub(super) fn sealed_runner("],
        "SealedCommand::from(",
    ),
    (
        "emulator/ios_hid.rs",
        &["impl InputClient {", "    fn start("],
        "SealedCommand::from(",
    ),
    ("awake.rs", &["fn hold("], "SealedCommand::from("),
    ("scrcpy.rs", &["pub fn start("], "SealedCommand::from("),
    (
        "codex_queue.rs",
        &["fn start_sidecar("],
        "SealedCommand::from(",
    ),
    (
        "emulator/android.rs",
        &["fn boot_android_device("],
        "SealedCommand::from(",
    ),
    (
        "vendor_cli.rs",
        &["pub(crate) fn spawn_streaming("],
        "SealedCommand::from(",
    ),
    (
        "cmd/build_buttons.rs",
        &["fn start_until("],
        "SealedCommand::from(",
    ),
    ("land_check.rs", &["fn spawn("], "SealedCommand::from("),
    ("emulator/process.rs", &["fn run("], "SealedCommand::from("),
    (
        "cli_login.rs",
        &["fn run_login_within("],
        "SealedCommand::from(",
    ),
    ("native_screen.rs", &["fn start("], "SealedCommand::from("),
];

/// Functions that prepare the Command before a sealed site receives it.
const COMMAND_BUILDERS: &[(&str, &[&str])] = &[
    ("cmd/build_buttons.rs", &["fn zo_build("]),
    ("emulator/wda/runner.rs", &["pub(super) fn watched("]),
    ("cli_login.rs", &["pub(crate) fn command("]),
    ("cli_login.rs", &["impl CliLogin {", "    fn command("]),
];

/// Match declarations at their own indentation so a test helper can share a name.
///
/// Comments only: `code_only` reads `'"'` as a string's start and swallows
/// the code after it, which hid `wire_runtime.rs`'s `start` from this walk.
fn function_body(file: &str, declarations: &[&str]) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join(file);
    let source = std::fs::read_to_string(path).unwrap_or_else(|error| panic!("{file}: {error}"));
    let code = strip_rust_comments(&source);
    let mut scope = code.as_str();
    for &opens in declarations {
        let mut matches = scope
            .match_indices(opens)
            .filter(|(at, _)| *at == 0 || scope[..*at].ends_with('\n'));
        let (at, _) = matches
            .next()
            .unwrap_or_else(|| panic!("missing `{opens}` in {file}"));
        assert!(matches.next().is_none(), "ambiguous `{opens}` in {file}");
        scope = block_after(&scope[at..], opens.trim_start());
    }
    scope.to_owned()
}

#[test]
fn every_long_lived_child_starts_through_the_sealed_door() {
    let gone: Vec<String> = SEALED_SITES
        .iter()
        .filter(|&&(file, decl, door)| !function_body(file, decl).contains(door))
        .map(|(file, decl, door)| format!("{file} {}: no `{door}`", decl.join(" ")))
        .collect();
    assert!(
        gone.is_empty(),
        "these long-lived children start without the sealed door again, so on macOS each \
can take the end of a pipe another thread is making and hold it open as long as it \
lives (t-136780):\n  {}",
        gone.join("\n  ")
    );
}

/// 덫 (t-141880): macOS 에서 문은 넘겨받은 `Command` 에 걸린 프로세스 묶음과
/// `env_clear` 를 읽지 못한다. Linux · Windows 의 std 는 읽는다. 그래서 그 둘을
/// `Command` 에 건 채 문에 넘기면 macOS 의 자식만 조용히 창의 묶음에 남거나
/// 창의 환경 전체(토큰 포함)를 받는다. 자리는 그 둘을 문의 손잡이
/// (`lead_own_tree()` · `env_cleared()`)로만 건다.
#[test]
fn a_sealed_site_sets_its_group_and_cleared_environment_on_the_door() {
    /// What sets a group or clears the environment on the `Command` itself.
    const ON_THE_COMMAND: [&str; 4] = [
        ".process_group(",
        "prepare_process_group(",
        "lead_own_tree(&mut",
        ".env_clear(",
    ];
    /// Builders that hand back a `Command` whose environment is cleared:
    /// the door, and the Codex queue's wrapper of it.
    const CLEARED_BUILDERS: [&str; 2] = ["quiet_command_in_env(", "command_under("];
    let mut wrong = Vec::new();
    let sites = SEALED_SITES
        .iter()
        .map(|&(file, decl, _)| (file, decl, true));
    let builders = COMMAND_BUILDERS
        .iter()
        .map(|&(file, decl)| (file, decl, false));
    for (file, decl, seals_command) in sites.chain(builders) {
        let body = function_body(file, decl);
        for spelling in ON_THE_COMMAND {
            if body.contains(spelling) {
                wrong.push(format!(
                    "{file} {}: `{spelling}` on the Command; the door reads neither on macOS",
                    decl.join(" ")
                ));
            }
        }
        if seals_command
            && CLEARED_BUILDERS
                .iter()
                .any(|builder| body.contains(builder))
            && !body.contains(".env_cleared()")
        {
            wrong.push(format!(
                "{file} {}: a cleared environment the door is not told of (`.env_cleared()`)",
                decl.join(" ")
            ));
        }
    }
    assert!(
        wrong.is_empty(),
        "these sealed sites set a group or a cleared environment where the door cannot \
read it on macOS, so the child there starts in the window's group or with the window's \
whole environment while Linux and Windows do as asked:\n  {}",
        wrong.join("\n  ")
    );
}
