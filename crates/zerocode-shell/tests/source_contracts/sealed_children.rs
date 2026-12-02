//! t-136780 · t-141880: 오래 사는 자식은 문(`proc::SealedCommand`)으로 뜬다.
//!
//! macOS 의 std 는 파이프를 `pipe()` 로 만든 뒤에야 close-on-exec 를 건다. 그
//! 사이에 std 로 뜬 자식은 그 파이프의 끝을 쥐고, 그 파이프를 읽는 쪽은 그
//! 자식이 사는 내내 끝(EOF)을 받지 못한다. 몇 분 · 몇 시간 사는 자식은 그래서
//! 문으로 뜬다. 아래 목록은 문으로 옮긴 자리들이다 — 창의 모든 띄우기가 아니다.

use super::quiet_children::shell_sources;
use super::support::{block_after, strip_rust_comments};

/// 문으로 띄우는 자리: 파일, 자식을 띄우는 함수, 그 함수가 문을 부르는 철자.
const SEALED_SITES: &[(&str, &str, &str)] = &[
    (
        "wire_runtime.rs",
        "pub(crate) fn start(",
        "SealedCommand::from(",
    ),
    ("emulator/wda.rs", "fn phone(", "runner::sealed_runner("),
    (
        "emulator/wda/runner.rs",
        "fn sealed_runner(",
        "SealedCommand::from(",
    ),
    ("emulator/ios_hid.rs", "fn start(", "SealedCommand::from("),
    ("awake.rs", "fn hold(", "SealedCommand::from("),
    ("scrcpy.rs", "pub fn start(", "SealedCommand::from("),
    (
        "codex_queue.rs",
        "fn start_sidecar(",
        "SealedCommand::from(",
    ),
    (
        "emulator/android.rs",
        "fn boot_android_device(",
        "SealedCommand::from(",
    ),
    (
        "vendor_cli.rs",
        "fn spawn_streaming(",
        "SealedCommand::from(",
    ),
    (
        "cmd/build_buttons.rs",
        "fn start_until(",
        "SealedCommand::from(",
    ),
    ("land_check.rs", "fn spawn(", "SealedCommand::from("),
    ("emulator/process.rs", "fn run(", "SealedCommand::from("),
    (
        "cli_login.rs",
        "fn run_login_within(",
        "SealedCommand::from(",
    ),
];

/// Each site's function, its comments taken out, with what names it.
///
/// Comments only: `code_only` reads `'"'` as a string's start and swallows
/// the code after it, which hid `wire_runtime.rs`'s `start` from this walk.
fn site_bodies() -> Vec<(String, String, &'static str)> {
    let sources = shell_sources();
    SEALED_SITES
        .iter()
        .map(|(file, opens, door)| {
            let code = sources
                .iter()
                .find(|(name, _)| name == file)
                .map(|(_, source)| strip_rust_comments(source))
                .unwrap_or_else(|| panic!("{file} is gone; a sealed site moved"));
            assert_eq!(
                code.matches(opens).count(),
                1,
                "`{opens}` is not one function in {file}; name the sealed site so it is"
            );
            (
                format!("{file} `{opens}`"),
                block_after(&code, opens).to_owned(),
                *door,
            )
        })
        .collect()
}

#[test]
fn every_long_lived_child_starts_through_the_sealed_door() {
    let gone: Vec<String> = site_bodies()
        .into_iter()
        .filter(|(_, body, door)| !body.contains(door))
        .map(|(site, _, door)| format!("{site}: no `{door}`"))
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
    for (site, body, _) in site_bodies() {
        for spelling in ON_THE_COMMAND {
            if body.contains(spelling) {
                wrong.push(format!(
                    "{site}: `{spelling}` on the Command; the door reads neither on macOS"
                ));
            }
        }
        if CLEARED_BUILDERS
            .iter()
            .any(|builder| body.contains(builder))
            && !body.contains(".env_cleared()")
        {
            wrong.push(format!(
                "{site}: a cleared environment the door is not told of (`.env_cleared()`)"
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
