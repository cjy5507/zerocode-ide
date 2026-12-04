//! The Antigravity gauge reads quota through the installed `agy` CLI (opt-in),
//! and never calls Google's private Code Assist quota HTTP API.
//!
//! Previously ZeroCode called `daily-cloudcode-pa.googleapis.com/v1internal`
//! (`loadCodeAssist` / `retrieveUserQuota`) using `zo`'s Google credentials.
//! It now delegates to the `agy` CLI itself (`agy usage --json` or
//! `agy -p /usage --output-format json`) only when `antigravity_usage_enabled`
//! is opted in, with multi-profile credential swapping owned by
//! `antigravity_accounts.rs`.

use std::path::{Path, PathBuf};

/// Every `.rs` file under the crate's `src/`, tests included — a test that
/// still spoke to the API would be a fixture waiting to be promoted.
fn every_shell_source() -> Vec<(PathBuf, String)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut pending = vec![root];
    let mut found = Vec::new();
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(&directory).expect("a shell source directory") {
            let path = entry.expect("a shell source entry").path();
            if path.is_dir() {
                pending.push(path);
            } else if path.extension().and_then(|extension| extension.to_str()) == Some("rs") {
                let text = std::fs::read_to_string(&path)
                    .unwrap_or_else(|why| panic!("{}: {why}", path.display()));
                found.push((path, text));
            }
        }
    }
    found.sort();
    found
}

/// The four spellings the gauge speaks the API by — the host, the API
/// version segment and its two methods. Written in full here so this test is
/// the one place under the crate they may appear.
const QUOTA_API_WORDS: [&str; 4] = [
    "v1internal",
    "daily-cloudcode-pa.googleapis.com",
    "loadCodeAssist",
    "retrieveUserQuota",
];

/// The file names of the sources that contain `spelling`.
fn files_containing(sources: &[(PathBuf, String)], spelling: &str) -> Vec<String> {
    sources
        .iter()
        .filter(|(_, text)| text.contains(spelling))
        .filter_map(|(path, _)| {
            path.file_name()
                .and_then(|name| name.to_str())
                .map(str::to_string)
        })
        .collect()
}

/// No source under the crate names Google's private Code Assist quota API anymore.
#[test]
fn only_the_gauge_names_googles_code_assist_quota_api() {
    let sources = every_shell_source();
    assert!(
        sources.len() > 50,
        "the crate's source walk found {} files — this gate would then pass by reading nothing",
        sources.len()
    );
    let mut hits = Vec::new();
    for (path, text) in &sources {
        for (number, line) in text.lines().enumerate() {
            for word in QUOTA_API_WORDS {
                if line.contains(word) {
                    hits.push(format!("{}:{}: {word}", path.display(), number + 1));
                }
            }
        }
    }
    assert!(
        hits.is_empty(),
        "a source still names Google's private quota API ({} lines):\n{}",
        hits.len(),
        hits.join("\n")
    );
}

/// The gauge reads quota via the `agy` CLI only through the opt-in gate in
/// `usage_runtime.rs`, never via `usage_http` or `google_login`.
#[test]
fn the_gauge_makes_exactly_two_reads_on_the_one_bearer_road() {
    let sources = every_shell_source();
    let gauge = sources
        .iter()
        .find(|(path, _)| path.ends_with("usage_antigravity.rs"))
        .map(|(_, text)| text.as_str())
        .expect("the gauge module");
    assert!(
        gauge.contains("--version") && gauge.contains("\"usage\"") && gauge.contains("\"/usage\""),
        "the gauge no longer reads through the agy CLI subcommands"
    );
    assert!(
        !gauge.contains("google_login::") && !gauge.contains("usage_http::"),
        "the gauge still references google_login or usage_http"
    );
    assert_eq!(
        files_containing(&sources, "usage_antigravity::scan("),
        ["usage_runtime.rs"],
        "the gauge's scan is reached from somewhere other than usage_runtime.rs"
    );
}

/// The gauge is on the bar and in the settings again: the backend registers its
/// command, the window draws its segment and lists its row, and the markup
/// carries both.
#[test]
fn the_antigravity_gauge_has_its_command_segment_and_setting() {
    let backend = super::support::shipped_backend();
    assert!(
        backend.contains("\n            antigravity_usage,\n"),
        "the backend does not register the `antigravity_usage` command"
    );

    let window = super::support::window_source();
    for spelled in [
        "command: \"antigravity_usage\",",
        "{ id: \"antigravity\" },",
    ] {
        assert!(
            window.contains(spelled),
            "the window lost the Antigravity gauge: {spelled}"
        );
    }

    let markup = include_str!("../../../../ui/index.html");
    for spelled in [
        "id=\"sb-antigravity\"",
        "data-status-bar-item=\"antigravity\"",
        "settings.statusBar.antigravity",
    ] {
        assert!(
            markup.contains(spelled),
            "the markup lost the Antigravity gauge: {spelled}"
        );
    }
}

/// The text from `opening` up to the first `closing` after it.
fn between<'a>(text: &'a str, opening: &str, closing: &str) -> &'a str {
    let start = text
        .find(opening)
        .unwrap_or_else(|| panic!("no `{opening}` in the source"));
    let rest = &text[start..];
    let end = rest
        .find(closing)
        .unwrap_or_else(|| panic!("`{opening}` never reaches `{closing}`"));
    &rest[..end]
}

/// The orchestration beat asks no Antigravity quota: the quota table the
/// coordinator reads, the table the window asks through, and the cache the
/// beat reads all leave the gauge out, so an agy worker at a quota wall reads
/// "unknown", as it does on main.
#[test]
fn the_orchestration_beat_and_its_ask_table_name_no_antigravity_gauge() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let core = std::fs::read_to_string(root.join("../zerocode-core/src/orchestration.rs"))
        .expect("the core orchestration source");
    // The coordinator's quota is the agent row's own value (t-124593 moved
    // the table onto the rows): Antigravity's names no gauge, whatever model
    // it runs.
    let agy = zerocode_core::agent::agent_spec("antigravity").expect("the Antigravity row");
    assert_eq!(
        agy.harness.quota,
        zerocode_core::capabilities::QuotaGauge::None,
        "the coordinator's quota reads the Antigravity gauge"
    );
    assert_eq!(
        zerocode_core::orchestration::quota_gauge_for("antigravity", Some("gemini-example-model")),
        None
    );
    assert!(
        !core.contains("const QUOTA_GAUGE"),
        "a second table of gauges by agent stands beside the rows"
    );

    let usage = std::fs::read_to_string(root.join("src/cmd/usage.rs")).expect("the usage commands");
    let asks = between(&usage, "pub(crate) const USAGE_ASKS", "];");
    assert!(
        !asks.contains("antigravity"),
        "the beat's ask table asks the Antigravity gauge:\n{asks}"
    );

    let orchestration = std::fs::read_to_string(root.join("src/orchestration.rs"))
        .expect("the shell orchestration source");
    let cache = between(&orchestration, "fn cached_usage(", "_ => return None");
    assert!(
        !cache.contains("antigravity"),
        "the beat reads the Antigravity cache:\n{cache}"
    );
}
