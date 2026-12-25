//! `zo --doctor` — a small, secret-safe environment diagnosis.
//!
//! Doctor is deliberately a read-only command. It reports credential presence
//! and expiry metadata, model alias resolution, settings and MCP loading, and
//! the hook reporter environment without opening a session, refreshing OAuth,
//! spawning an MCP process, or printing a token.

use std::env;
use std::fmt::Write as _;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

/// A single row in the doctor report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub label: String,
    pub status: Status,
    pub value: String,
}

/// Status attached to a diagnostic row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Status {
    Pass,
    Warn,
    Fail,
}

impl Status {
    const fn label(self) -> &'static str {
        match self {
            Self::Pass => "PASS",
            Self::Warn => "WARN",
            Self::Fail => "FAIL",
        }
    }

    const fn color(self) -> &'static str {
        match self {
            Self::Pass => "\x1b[32m",
            Self::Warn => "\x1b[33m",
            Self::Fail => "\x1b[31m",
        }
    }
}

/// The complete diagnosis, in stable display order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorReport {
    pub findings: Vec<Finding>,
}

impl DoctorReport {
    /// Render the pipe-friendly report. Labels are bold, status colors stay in
    /// the ordinary 30-series, and values never contain credential material.
    #[must_use]
    pub fn render(&self) -> String {
        self.findings
            .iter()
            .map(|finding| {
                format!(
                    "\x1b[1m{:<12}\x1b[0m {}{}\x1b[0m {}",
                    finding.label,
                    finding.status.color(),
                    finding.status.label(),
                    finding.value,
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// Run all doctor checks for `cwd`.
#[must_use]
pub fn diagnose(cwd: &Path) -> DoctorReport {
    let (config, config_finding) = inspect_config(cwd);
    let model_finding = inspect_model(config.as_ref());
    let mcp_finding = inspect_mcp(config.as_ref(), config_finding.is_some());
    let second_brain_finding = config.as_ref().and_then(inspect_second_brain);
    let ledger = api::summarize_cache_ledger();
    DoctorReport {
        findings: vec![
            inspect_claude_auth(),
            inspect_codex_auth(),
            model_finding,
            config_finding.unwrap_or_else(|| Finding {
                label: "Settings".to_string(),
                status: Status::Pass,
                value: "no settings files found".to_string(),
            }),
            mcp_finding,
            inspect_hook_env(),
            inspect_prompt_cache(&ledger),
            inspect_cache_anchor(&ledger),
        ]
        .into_iter()
        .chain(second_brain_finding)
        .collect(),
    }
}

/// Where the second-brain vault is and how much of it recall can see.
///
/// Absent — not a row saying "off" — when nobody configured a vault: doctor is
/// a diagnosis of what is set up, and an every-install row for a feature almost
/// nobody has turned on is noise in a report people read top to bottom. A
/// configured path with no `wiki/` is a WARN rather than a FAIL: the session
/// still works, it just learns nothing.
fn inspect_second_brain(config: &runtime::RuntimeConfig) -> Option<Finding> {
    let status = runtime::second_brain::status(config)?;
    Some(Finding {
        label: "Second brain".to_string(),
        status: if status.ready { Status::Pass } else { Status::Warn },
        value: if status.ready {
            format!(
                "{} ({} pages{})",
                status.root,
                status.pages,
                if status.capped {
                    format!(", capped at {}", runtime::second_brain::corpus::MAX_INDEXED_PAGES)
                } else {
                    String::new()
                }
            )
        } else {
            format!("{} (no wiki/ directory — run the vault setup)", status.root)
        },
    })
}

/// The §2.3 headline, read from the ledger instead of from a shell pipeline.
///
/// The gate is a cache-read share of 96.5%; the ledger measured 90.7% before
/// the anchor fix. This row is what turns "we think it improved" into a number
/// anyone can print, and it is deliberately a WARN rather than a FAIL: a
/// machine's ledger accretes across every project and provider it ever ran,
/// so one low session should not make `--doctor` claim the install is broken.
fn inspect_prompt_cache(summary: &api::CacheLedgerSummary) -> Finding {
    let Some(basis_points) = summary.cache_read_basis_points() else {
        return Finding {
            label: "Prompt cache".to_string(),
            status: Status::Pass,
            value: "no tracked requests yet".to_string(),
        };
    };
    let heaviest = summary
        .by_axis
        .first()
        .map_or_else(String::new, |(axis, rows, tokens)| {
            format!(
                " · heaviest {axis} ({rows} breaks, {} tokens)",
                crate::prompt_input::thousands(*tokens)
            )
        });
    Finding {
        label: "Prompt cache".to_string(),
        status: if basis_points >= CACHE_READ_GATE_BASIS_POINTS {
            Status::Pass
        } else {
            Status::Warn
        },
        value: format!(
            "{}.{:02}% of input served from cache over {} sessions (gate {}.{:02}%){heaviest}",
            basis_points / 100,
            basis_points % 100,
            summary.sessions,
            CACHE_READ_GATE_BASIS_POINTS / 100,
            CACHE_READ_GATE_BASIS_POINTS % 100,
        ),
    }
}

/// Whether the breakpoint anchor is landing where a previous request wrote.
///
/// This is the property `mark_breakpoints_with_ttl`'s anchor+rolling shape
/// exists to hold, and until the marker positions were recorded there was no
/// way to observe it from outside a debugger — the 1,190-row defect that cost
/// 149.9M tokens was found by inference and would have had to be re-found the
/// same way to confirm the fix.
fn inspect_cache_anchor(summary: &api::CacheLedgerSummary) -> Finding {
    let Some(basis_points) = summary.anchor_reuse_basis_points() else {
        // "No verdict yet" is two different states and the reader has to be
        // able to tell them apart: a ledger where nothing has been RECORDED is
        // an instrument still waiting for its first row, while a ledger that
        // records markers and finds every break ineligible is an instrument
        // that is running. Printing their sum as "rows predate marker
        // recording" said the first when the truth was the second — measured
        // on the live store, 3 of 1,916 rows carried markers and were reported
        // as predating the field that is right there in them.
        return Finding {
            label: "Cache anchor".to_string(),
            status: Status::Pass,
            value: if summary.anchor_ineligible == 0 {
                format!(
                    "not observed yet ({} rows predate marker recording)",
                    summary.anchor_unknown
                )
            } else {
                format!(
                    "recording, no verdict yet ({} marked break(s), all with another cause; \
                     {} rows predate marker recording)",
                    summary.anchor_ineligible, summary.anchor_unknown
                )
            },
        };
    };
    // A handful of rows is not evidence either way, so say so rather than
    // print a percentage of three. The whole point of this row is to replace an
    // inference with a measurement; a measurement with no sample behind it is
    // just a differently-shaped inference.
    let observed = summary.anchor_reused + summary.anchor_missed;
    Finding {
        label: "Cache anchor".to_string(),
        status: if summary.anchor_missed == 0 || observed < ANCHOR_SAMPLE_FLOOR {
            Status::Pass
        } else {
            Status::Warn
        },
        value: format!(
            "{}.{:02}% of {observed} eligible breaks anchored on a written position \
             ({} reused, {} missed){}",
            basis_points / 100,
            basis_points % 100,
            summary.anchor_reused,
            summary.anchor_missed,
            if observed < ANCHOR_SAMPLE_FLOOR {
                " — too few to judge yet"
            } else {
                ""
            }
        ),
    }
}

/// Eligible breaks needed before the anchor share means anything. Rows whose
/// model, system prompt, or tool block changed are excluded upstream
/// (`CacheBreakLedgerRow::anchor_was_previously_written`), so this population
/// grows slowly — and one `/model` switch reading as "0.00%" is exactly the
/// misreport this floor exists to prevent.
const ANCHOR_SAMPLE_FLOOR: usize = 20;

/// `architecture-r15.md` §2.3: input served from cache, the release gate.
const CACHE_READ_GATE_BASIS_POINTS: u64 = 9_650;


/// Convenience entry point used by `main.rs`.
#[must_use]
pub fn run(cwd: &Path) -> String {
    diagnose(cwd).render()
}

fn inspect_config(cwd: &Path) -> (Option<runtime::RuntimeConfig>, Option<Finding>) {
    let loader = runtime::ConfigLoader::default_for(cwd);
    let discovered = loader
        .discover()
        .into_iter()
        .filter(|entry| entry.path.exists())
        .count();
    match loader.load() {
        Ok(config) => {
            let loaded_count = config.loaded_entries().len();
            (
                Some(config),
                Some(Finding {
                    label: "Settings".to_string(),
                    status: Status::Pass,
                    value: format!("{loaded_count}/{discovered} settings file(s) parsed"),
                }),
            )
        }
        Err(_) => (
            None,
            Some(Finding {
                label: "Settings".to_string(),
                status: Status::Fail,
                value: "settings file could not be parsed".to_string(),
            }),
        ),
    }
}

fn inspect_model(config: Option<&runtime::RuntimeConfig>) -> Finding {
    let raw = config
        .and_then(runtime::RuntimeConfig::model)
        .unwrap_or(crate::DEFAULT_MODEL);
    let resolved = api::resolve_model_alias(raw);
    let value = if raw == resolved {
        resolved
    } else {
        format!("{raw} -> {resolved}")
    };
    Finding {
        label: "Model".to_string(),
        status: Status::Pass,
        value,
    }
}

fn inspect_mcp(config: Option<&runtime::RuntimeConfig>, config_failed: bool) -> Finding {
    let Some(config) = config else {
        return Finding {
            label: "MCP".to_string(),
            status: if config_failed {
                Status::Warn
            } else {
                Status::Pass
            },
            value: if config_failed {
                "not checked because settings parsing failed".to_string()
            } else {
                "no configuration".to_string()
            },
        };
    };
    // Name them. A count answers "did the file parse"; a diagnosis of MCP has
    // to answer "is the server I just added there", which is the question a
    // person runs doctor with after `zo mcp add`.
    let names = config
        .mcp()
        .servers()
        .keys()
        .map(String::as_str)
        .collect::<Vec<_>>();
    let blocked = config
        .mcp()
        .untrusted_project_servers()
        .iter()
        .map(|entry| entry.name.as_str())
        .collect::<Vec<_>>();
    let mut value = format!("{} configured server(s)", names.len());
    if !names.is_empty() {
        let _ = write!(value, ": {}", names.join(", "));
    }
    if !blocked.is_empty() {
        let _ = write!(
            value,
            "; {} awaiting trust: {}",
            blocked.len(),
            blocked.join(", ")
        );
    }
    let blocked = blocked.len();
    Finding {
        label: "MCP".to_string(),
        status: if blocked == 0 {
            Status::Pass
        } else {
            Status::Warn
        },
        value,
    }
}

fn inspect_hook_env() -> Finding {
    inspect_hook_env_with(env_non_empty)
}

fn inspect_hook_env_with(has_var: impl Fn(&str) -> bool) -> Finding {
    let has_pane_key = has_var(crate::ide::reporter::ENV_PANE_KEY);
    if has_pane_key && has_var(crate::ide::reporter::ENV_HOOK_ENDPOINT) {
        return Finding {
            label: "Hook env".to_string(),
            status: Status::Pass,
            value: "reporter ready (endpoint + pane key)".to_string(),
        };
    }
    let required = [
        crate::ide::reporter::ENV_PORT,
        crate::ide::reporter::ENV_TOKEN,
        crate::ide::reporter::ENV_PANE_KEY,
    ];
    let missing = required
        .iter()
        .filter(|name| !has_var(name))
        .copied()
        .collect::<Vec<_>>();
    if missing.is_empty() {
        Finding {
            label: "Hook env".to_string(),
            status: Status::Pass,
            value: "reporter ready (3/3 required variables)".to_string(),
        }
    } else {
        Finding {
            label: "Hook env".to_string(),
            status: Status::Warn,
            value: format!(
                "reporter inactive; set {} + {} or {}",
                crate::ide::reporter::ENV_HOOK_ENDPOINT,
                crate::ide::reporter::ENV_PANE_KEY,
                missing.join(", ")
            ),
        }
    }
}

fn inspect_claude_auth() -> Finding {
    // The login zo would use, where it would read it — the CLI's own rule
    // (t-11045): a window pane's credential folder, else the config folder,
    // else the machine's keychain. Read only; nothing is renewed.
    match api::peek_claude_code_login() {
        Ok((source, blob)) => credential_finding("Claude", source, &blob),
        Err(api::CredentialMiss::Unusable(why)) => Finding {
            label: "Claude".to_string(),
            status: Status::Warn,
            value: why,
        },
        Err(api::CredentialMiss::Absent) if env::var_os("ZO_DISABLE_KEYCHAIN").is_some() => Finding {
            label: "Claude".to_string(),
            status: Status::Warn,
            value: "no Claude Code login in a credentials file; keychain disabled".to_string(),
        },
        Err(api::CredentialMiss::Absent) => Finding {
            label: "Claude".to_string(),
            status: Status::Warn,
            value: "not logged in via the Claude credential folder, CLAUDE_CONFIG_DIR or keychain"
                .to_string(),
        },
    }
}

fn inspect_codex_auth() -> Finding {
    let codex_home_set = env_non_empty(api::oauth_store::codex_auth::CODEX_HOME_ENV);
    let Some((path, source)) = api::oauth_store::codex_auth::auth_json_path_with_source() else {
        return Finding {
            label: "Codex".to_string(),
            status: Status::Warn,
            value: if codex_home_set {
                "CODEX_HOME/auth.json not found".to_string()
            } else {
                "no Codex login: CODEX_HOME is unset and no ZeroCode window is signed in".to_string()
            },
        };
    };
    match api::oauth_store::codex_auth::load_at(&path) {
        Ok(Some(tokens)) => expiry_finding(
            "Codex",
            codex_home_phrase(source),
            tokens.expires_at,
            tokens.refresh_token.is_some(),
        ),
        Ok(None) => Finding {
            label: "Codex".to_string(),
            status: Status::Warn,
            value: "auth.json has no logged-in access token".to_string(),
        },
        Err(_) => Finding {
            label: "Codex".to_string(),
            status: Status::Fail,
            value: "auth.json is unreadable or malformed".to_string(),
        },
    }
}

/// 이 로그인을 어디서 빌렸는지 한 줄로 — 해석 순서의 행 이름 그대로.
const fn codex_home_phrase(source: api::managed_account::CodexHomeSource) -> &'static str {
    match source {
        api::managed_account::CodexHomeSource::Channel => "the account the window switched to",
        api::managed_account::CodexHomeSource::Env => "CODEX_HOME/auth.json",
        api::managed_account::CodexHomeSource::IdeManaged => "the ZeroCode window's own codex home",
    }
}

fn credential_finding(label: &str, source: &str, root: &Value) -> Finding {
    let Some(oauth) = root.get("claudeAiOauth") else {
        return Finding {
            label: label.to_string(),
            status: Status::Warn,
            value: format!("{source} has no Claude OAuth entry"),
        };
    };
    let logged_in = oauth
        .get("accessToken")
        .and_then(Value::as_str)
        .is_some_and(|token| !token.is_empty());
    if !logged_in {
        return Finding {
            label: label.to_string(),
            status: Status::Warn,
            value: format!("{source} is not logged in"),
        };
    }
    let refreshable = oauth
        .get("refreshToken")
        .and_then(Value::as_str)
        .is_some_and(|token| !token.is_empty());
    let expires_at_ms = oauth.get("expiresAt").and_then(Value::as_u64);
    let expires_at = expires_at_ms.map(|value| value / 1_000);
    expiry_finding(label, source, expires_at, refreshable)
}

fn expiry_finding(
    label: &str,
    source: &str,
    expires_at: Option<u64>,
    refreshable: bool,
) -> Finding {
    let Some(expires_at) = expires_at else {
        return Finding {
            label: label.to_string(),
            status: Status::Pass,
            value: format!("logged in via {source}; expiry not recorded"),
        };
    };
    let now = unix_now();
    if expires_at <= now {
        let action = if refreshable {
            "refresh available"
        } else {
            "re-login required"
        };
        return Finding {
            label: label.to_string(),
            status: Status::Warn,
            value: format!("logged in via {source}; expired ({action})"),
        };
    }
    Finding {
        label: label.to_string(),
        status: Status::Pass,
        value: format!(
            "logged in via {source}; expires in {}",
            short_duration(expires_at - now)
        ),
    }
}

fn env_non_empty(name: &str) -> bool {
    env::var_os(name).is_some_and(|value| !value.is_empty())
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

fn short_duration(seconds: u64) -> String {
    match seconds {
        0..=59 => format!("{seconds}s"),
        60..=3_599 => format!("{}m", (seconds + 30) / 60),
        3_600..=86_399 => format!("{}h", (seconds + 1_800) / 3_600),
        _ => format!("{}d", (seconds + 43_200) / 86_400),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        credential_finding, expiry_finding, inspect_config, inspect_second_brain, short_duration, Status,
    };

    /// Redirect every home the config loader consults at once. `ZO_CONFIG_HOME`
    /// alone is not enough: the canonical root chain still appends `$HOME/.zo`
    /// and `$HOME/.forge`, so a test that left `HOME` alone would read the
    /// developer's own settings.
    fn with_temp_home<T>(label: &str, body: impl FnOnce(&std::path::Path) -> T) -> T {
        let _lock = crate::test_env_lock();
        let root = std::env::temp_dir().join(format!(
            "zo-ide-doctor-{label}-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(root.join("zo-global")).expect("zo home");
        std::fs::create_dir_all(root.join("home")).expect("home");
        std::fs::create_dir_all(root.join("workspace")).expect("workspace");
        // Saved and restored around every body, even on a panic.
        let keys = ["HOME", "ZO_CONFIG_HOME", "ZO_HOME", "ZEROCODE_SECOND_BRAIN"];
        let previous: Vec<_> = keys
            .iter()
            .map(|key| (*key, std::env::var_os(key)))
            .collect();
        std::env::set_var("HOME", root.join("home"));
        std::env::set_var("ZO_CONFIG_HOME", root.join("zo-global"));
        std::env::set_var("ZO_HOME", root.join("absent"));
        std::env::remove_var("ZEROCODE_SECOND_BRAIN");
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| body(&root)));
        for (key, value) in previous {
            match value {
                Some(value) => std::env::set_var(key, value),
                None => std::env::remove_var(key),
            }
        }
        let _ = std::fs::remove_dir_all(&root);
        match outcome {
            Ok(value) => value,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    fn config_at(root: &std::path::Path) -> runtime::RuntimeConfig {
        runtime::ConfigLoader::default_for(root.join("workspace"))
            .load()
            .expect("settings should load")
    }

    #[test]
    fn a_broken_settings_file_is_reported_as_the_settings() {
        with_temp_home("broken-settings", |root| {
            std::fs::write(root.join("zo-global/settings.json"), "{unfinished").expect("settings");
            let (_, finding) = inspect_config(&root.join("workspace"));
            let finding = finding.expect("a settings row");
            assert_eq!((finding.label.as_str(), finding.status), ("Settings", Status::Fail));
        });
    }

    #[test]
    fn no_configured_vault_leaves_the_second_brain_row_out_of_the_report() {
        with_temp_home("second-brain-absent", |root| {
            assert!(inspect_second_brain(&config_at(root)).is_none());
        });
    }

    #[test]
    fn the_second_brain_row_counts_pages_and_warns_on_a_vault_that_is_not_set_up() {
        with_temp_home("second-brain-row", |root| {
            let vault = root.join("vault");
            std::fs::create_dir_all(vault.join("wiki")).expect("wiki");
            std::fs::write(vault.join("wiki/one.md"), "one\n").expect("page");
            std::env::set_var("ZEROCODE_SECOND_BRAIN", &vault);
            let finding = inspect_second_brain(&config_at(root)).expect("a configured vault shows");
            assert_eq!(finding.label, "Second brain");
            assert_eq!(finding.status, Status::Pass);
            assert!(finding.value.contains(&vault.display().to_string()));
            assert!(finding.value.contains("1 pages"), "{}", finding.value);

            std::env::set_var("ZEROCODE_SECOND_BRAIN", root.join("never-created"));
            let finding = inspect_second_brain(&config_at(root)).expect("still configured");
            assert_eq!(finding.status, Status::Warn);
            assert!(finding.value.contains("no wiki/ directory"), "{}", finding.value);
        });
    }

    #[test]
    fn expired_credentials_report_refreshability_without_secrets() {
        let finding = credential_finding(
            "Claude",
            "managed file",
            &serde_json::json!({
                "claudeAiOauth": {
                    "accessToken": "do-not-print",
                    "refreshToken": "refresh-token-secret",
                    "expiresAt": 1
                }
            }),
        );
        assert_eq!(finding.status, Status::Warn);
        assert!(finding.value.contains("expired"));
        assert!(finding.value.contains("refresh available"));
        assert!(!finding.value.contains("do-not-print"));
        assert!(!finding.value.contains("refresh-token-secret"));
    }

    #[test]
    fn duration_labels_are_compact() {
        assert_eq!(short_duration(59), "59s");
        assert_eq!(short_duration(90), "2m");
        assert_eq!(short_duration(3_600), "1h");
        assert_eq!(short_duration(86_400), "1d");
    }

    #[test]
    fn unknown_expiry_is_not_called_expired() {
        let finding = expiry_finding("Codex", "auth.json", None, false);
        assert_eq!(finding.status, Status::Pass);
        assert!(finding.value.contains("expiry not recorded"));
    }

    #[test]
    fn hook_env_accepts_endpoint_and_pane_key() {
        let finding = super::inspect_hook_env_with(|name| {
            matches!(
                name,
                crate::ide::reporter::ENV_HOOK_ENDPOINT | crate::ide::reporter::ENV_PANE_KEY
            )
        });
        assert_eq!(finding.status, Status::Pass);
        assert!(finding.value.contains("endpoint + pane key"), "{}", finding.value);

        let missing = super::inspect_hook_env_with(|_| false);
        assert_eq!(missing.status, Status::Warn);
        assert!(missing.value.contains(crate::ide::reporter::ENV_HOOK_ENDPOINT));
    }
}
