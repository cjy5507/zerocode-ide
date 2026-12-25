//! Resume selection uses conversations, not a quota of recently touched files.

use std::fs::{self, File, FileTimes};
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::process::Command;

struct Fixture {
    root: TempDir,
    cwd: PathBuf,
    sessions: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let cwd = root.path().join("workspace");
        let sessions = root.path().join("store/sessions");
        for path in [&cwd, &sessions, &root.path().join("config"), &root.path().join("state")] {
            fs::create_dir_all(path).unwrap();
        }
        fs::write(root.path().join("config/settings.json"), json!({
            "mcpServers": {}
        }).to_string()).unwrap();
        Self { root, cwd, sessions }
    }

    fn session(&self, id: &str, prompts: Vec<Vec<Value>>, age: u64) -> PathBuf {
        let path = self.sessions.join(format!("{id}.jsonl"));
        let mut lines = vec![json!({"type":"session_meta", "version":1,
            "session_id":id, "created_at_ms":1, "updated_at_ms":1}).to_string()];
        for (index, blocks) in prompts.into_iter().enumerate() {
            lines.push(json!({"type":"message", "turn_index":index,
                "message":{"role":"user", "blocks":blocks}}).to_string());
        }
        fs::write(&path, lines.join("\n") + "\n").unwrap();
        File::options().write(true).open(&path).unwrap().set_times(
            FileTimes::new().set_modified(SystemTime::now() - Duration::from_secs(age))
        ).unwrap();
        path
    }

    /// The settings' `providers`: the providers of the person's own.
    fn declare_providers(&self, providers: Value) {
        let path = self.root.path().join("config/settings.json");
        let mut settings: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        settings["providers"] = providers;
        fs::write(path, settings.to_string()).unwrap();
    }

    fn selection_path(&self, id: &str) -> PathBuf {
        self.root.path().join("store/session-prefs").join(format!("{id}.json"))
    }

    /// What the conversation's preferences file records it runs on.
    fn selection(&self, id: &str) -> Value {
        serde_json::from_str(&fs::read_to_string(self.selection_path(id)).unwrap()).unwrap()
    }

    /// The record of a conversation that ran on `acme-model` at `acme-own`.
    fn ran_at_the_own_provider(&self, id: &str) {
        fs::create_dir_all(self.root.path().join("store/session-prefs")).unwrap();
        fs::write(self.selection_path(id), json!({"model":"acme-model", "provider":"acme-own"}).to_string()).unwrap();
    }

    async fn run(&self, args: &[&str]) -> String {
        let output = self.output(args).await;
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap()
    }

    /// `zo` in a fresh process: nothing of this one's environment reaches it
    /// but the path, so no provider is exported to it.
    async fn output(&self, args: &[&str]) -> std::process::Output {
        self.output_under(None, args).await
    }

    /// [`Self::output`] under an operator's `ZO_CUSTOM_PROVIDERS`, when one
    /// is given.
    async fn output_under(&self, exported: Option<&Value>, args: &[&str]) -> std::process::Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_zo"));
        command.env_clear();
        for key in ["PATH", "SystemRoot", "WINDIR", "COMSPEC", "PATHEXT"] {
            if let Some(value) = std::env::var_os(key) { command.env(key, value); }
        }
        command.args(args).current_dir(&self.cwd).stdin(Stdio::null())
            .env("ZO_CONFIG_HOME", self.root.path().join("config"))
            .env("ZO_SESSION_ROOT", self.root.path().join("store"))
            .env("ZO_STATE_DIR", self.root.path().join("state"))
            .env("ZO_DISABLE_MODEL_DISCOVERY", "1")
            .env("ZO_DISABLE_KEYCHAIN", "1")
            .env("ZO_DISABLE_EXTERNAL_CREDENTIALS", "1")
            .env("ANTHROPIC_BASE_URL", "http://127.0.0.1:9")
            .env("ANTHROPIC_API_KEY", "test-dummy-key")
            .kill_on_drop(true);
        if let Some(exported) = exported { command.env("ZO_CUSTOM_PROVIDERS", exported.to_string()); }
        tokio::time::timeout(Duration::from_secs(30), command.output())
            .await.expect("resume diagnostic did not finish").unwrap()
    }
}

fn text(value: &str) -> Value { json!({"type":"text", "text":value}) }

fn image() -> Value {
    json!({"type":"image", "source":{"type":"base64", "media_type":"image/png", "data":"iVBORw0KGgo="}})
}

/// A provider of the person's own that serves `acme-model`.
fn provider(name: &str) -> Value { provider_serving(name, "acme-model") }

/// A provider of the person's own that serves `model` alone.
fn provider_serving(name: &str, model: &str) -> Value {
    json!({"name":name, "base_url":"http://127.0.0.1:9/v1", "requires_auth":false, "models":[model]})
}

#[tokio::test]
async fn continue_and_latest_skip_a_new_empty_session() {
    let fixture = Fixture::new();
    fixture.session("conversation-with-work", vec![vec![text("Continue the implementation")]], 100);
    fixture.session("empty-window", vec![], 1);
    for selector in [vec!["--continue"], vec!["--resume", "latest"]] {
        let mut args = selector;
        args.extend(["--status", "--model", "claude-sonnet-4-6", "--permission-mode", "read-only"]);
        let output = fixture.run(&args).await;
        assert!(output.contains("session conversation-with-work"), "{output}");
    }
}

#[tokio::test]
async fn empty_and_unreadable_heads_do_not_use_up_the_resume_page() {
    let fixture = Fixture::new();
    fixture.session("conversation-behind-empty-heads", vec![vec![text("Keep this task")]], 100);
    for index in 0..25 {
        fixture.session(&format!("empty-{index}"), vec![], index + 1);
    }
    fs::write(fixture.sessions.join("unreadable.jsonl"), "not a transcript\n").unwrap();
    let output = fixture.run(&["--resume"]).await;
    assert!(output.contains("conversation-behind-empty-heads"), "{output}");
}

#[tokio::test]
async fn an_image_prompt_is_resumable_without_a_text_caption() {
    let fixture = Fixture::new();
    fixture.session("image-conversation", vec![vec![image()], vec![text("Explain the image")]], 1);
    let output = fixture.run(&["--resume"]).await;
    assert!(output.contains("image-conversation"), "{output}");
}

#[tokio::test]
async fn whitespace_before_a_real_prompt_does_not_hide_the_conversation() {
    let fixture = Fixture::new();
    fixture.session("conversation-after-whitespace", vec![vec![text(" \n\t")], vec![text("Actual task")]], 1);
    let output = fixture.run(&["--resume"]).await;
    assert!(output.contains("conversation-after-whitespace"), "{output}");
}

#[tokio::test]
async fn an_explicit_empty_session_id_remains_openable() {
    let fixture = Fixture::new();
    fixture.session("explicit-empty", vec![], 1);
    let output = fixture.run(&["--resume", "explicit-empty", "--status", "--model", "claude-sonnet-4-6", "--permission-mode", "read-only"]).await;
    assert!(output.contains("session explicit-empty"), "{output}");
}

/// A conversation that ran at a provider of the person's own reopens in a
/// fresh process. The window's restart exports no `ZO_CUSTOM_PROVIDERS`, so
/// the settings' `providers` are all that say where its model is served.
#[tokio::test]
async fn a_conversation_at_the_persons_own_provider_reopens_in_a_fresh_process() {
    let fixture = Fixture::new();
    fixture.declare_providers(json!([provider("acme-own")]));
    fixture.session("own-provider-conversation", vec![vec![text("Continue at my provider")]], 1);
    fixture.ran_at_the_own_provider("own-provider-conversation");
    let output = fixture.run(&["--resume", "own-provider-conversation", "--status", "--permission-mode", "read-only"]).await;
    assert!(output.starts_with("acme-model "), "{output}");
    assert!(output.contains("session own-provider-conversation"), "{output}");
}

/// It is still held there. Once the settings stop sending its model to that
/// provider — its row gone, or another of the person's providers listing the
/// model first — the conversation that reopened a moment ago is refused, and
/// its record is left naming the provider it ran at.
#[tokio::test]
async fn a_conversation_is_not_reopened_once_its_provider_no_longer_serves_its_model() {
    let fixture = Fixture::new();
    fixture.session("held-to-its-provider", vec![vec![text("Continue at my provider")]], 1);
    fixture.ran_at_the_own_provider("held-to-its-provider");
    let reopen = ["--resume", "held-to-its-provider", "--status", "--permission-mode", "read-only"];
    for since in [json!([]), json!([provider("acme-other"), provider("acme-own")])] {
        fixture.declare_providers(json!([provider("acme-own")]));
        fixture.run(&reopen).await;
        fixture.declare_providers(since);
        let refused = fixture.output(&reopen).await;
        assert!(!refused.status.success(), "reopened elsewhere: {}", String::from_utf8_lossy(&refused.stdout));
        let said = String::from_utf8_lossy(&refused.stderr);
        assert!(said.contains("which no longer serves it"), "{said}");
        assert_eq!(fixture.selection("held-to-its-provider")["provider"], "acme-own");
    }
}

/// A provider's name is one name however it is cased, as the settings and
/// the catalog read it. Recased in the settings, it is still the provider
/// the conversation ran at.
#[tokio::test]
async fn a_conversation_reopens_at_its_provider_once_the_settings_recase_the_name() {
    let fixture = Fixture::new();
    fixture.declare_providers(json!([provider("Acme-Own")]));
    fixture.session("recased-provider", vec![vec![text("Continue at my provider")]], 1);
    fixture.ran_at_the_own_provider("recased-provider");
    let output = fixture.run(&["--resume", "recased-provider", "--status", "--permission-mode", "read-only"]).await;
    assert!(output.starts_with("acme-model "), "{output}");
    assert!(output.contains("session recased-provider"), "{output}");
}

/// An operator's `ZO_CUSTOM_PROVIDERS` is laid over the settings' `providers`
/// at the open, not put in their place: a conversation at a provider only the
/// settings declare reopens under an export that declares another.
#[tokio::test]
async fn a_conversation_at_a_settings_provider_reopens_under_an_operators_export_of_another() {
    let fixture = Fixture::new();
    fixture.declare_providers(json!([provider("acme-own")]));
    fixture.session("under-an-export", vec![vec![text("Continue at my provider")]], 1);
    fixture.ran_at_the_own_provider("under-an-export");
    let exported = json!([provider_serving("pinned-own", "pinned-model")]);
    let opened = fixture.output_under(Some(&exported), &["--resume", "under-an-export", "--status", "--permission-mode", "read-only"]).await;
    assert!(opened.status.success(), "{}", String::from_utf8_lossy(&opened.stderr));
    let output = String::from_utf8_lossy(&opened.stdout);
    assert!(output.starts_with("acme-model "), "{output}");
    assert!(output.contains("session under-an-export"), "{output}");
}

/// The export still decides every name it declares, and its providers come
/// first. Where it redeclares the conversation's provider without the model,
/// or gives the model to a provider of its own, the settings do not send the
/// conversation back there: the reopen is refused.
#[tokio::test]
async fn an_operators_export_that_takes_the_model_from_the_settings_provider_refuses_the_reopen() {
    let fixture = Fixture::new();
    fixture.declare_providers(json!([provider("acme-own")]));
    fixture.session("export-decides", vec![vec![text("Continue at my provider")]], 1);
    fixture.ran_at_the_own_provider("export-decides");
    for exported in [
        json!([provider_serving("acme-own", "pinned-model")]),
        json!([provider_serving("pinned-own", "acme-model")]),
    ] {
        let refused = fixture.output_under(Some(&exported), &["--resume", "export-decides", "--status", "--permission-mode", "read-only"]).await;
        assert!(!refused.status.success(), "reopened under {exported}: {}", String::from_utf8_lossy(&refused.stdout));
        let said = String::from_utf8_lossy(&refused.stderr);
        assert!(said.contains("which no longer serves it"), "{exported}: {said}");
        assert_eq!(fixture.selection("export-decides")["provider"], "acme-own");
    }
}

/// A new conversation opened on such a model in a fresh process records the
/// provider it runs at: the record a later reopen is held to.
#[tokio::test]
async fn a_new_conversation_records_the_persons_own_provider_it_opens_at() {
    let fixture = Fixture::new();
    fixture.declare_providers(json!([provider("acme-own")]));
    let output = fixture.run(&["--model", "acme-model", "--status", "--permission-mode", "read-only"]).await;
    let id = output.split(" · ").find_map(|part| part.strip_prefix("session ")).expect("a session id in the status line");
    let record = fixture.selection(id);
    assert_eq!(record["model"], "acme-model", "{record}");
    assert_eq!(record["provider"], "acme-own", "{record}");
}

/// A `--settings` file gives a new conversation its model and effort. The
/// saved default is the next one's, a reopened conversation keeps the model it
/// ran on, and the folder's own settings name a model for nobody.
#[tokio::test]
async fn a_settings_file_gives_a_new_conversation_its_model_and_effort() {
    let fixture = Fixture::new();
    fixture.declare_providers(json!([
        provider("acme-own"), provider_serving("acme-saved", "saved-model"), provider_serving("acme-run", "run-model"),
    ]));
    let home = fixture.root.path().join("config/settings.json");
    let mut saved: Value = serde_json::from_str(&fs::read_to_string(&home).unwrap()).unwrap();
    saved["model"] = json!("saved-model");
    saved["reasoningEffort"] = json!("low");
    fs::write(&home, saved.to_string()).unwrap();
    fs::create_dir(fixture.cwd.join(".zo")).unwrap();
    fs::write(fixture.cwd.join(".zo/settings.json"), json!({"model":"folder-model", "reasoningEffort":"max"}).to_string()).unwrap();
    let file = fixture.root.path().join("run.json");
    fs::write(&file, json!({"model":"run-model", "reasoningEffort":"high"}).to_string()).unwrap();
    let file = file.to_str().unwrap();

    let run = fixture.run(&["--settings", file, "--status", "--permission-mode", "read-only"]).await;
    assert!(run.starts_with("run-model · read-only · effort high · "), "{run}");
    let next = fixture.run(&["--status", "--permission-mode", "read-only"]).await;
    assert!(next.starts_with("saved-model · read-only · effort low · "), "{next}");

    fixture.session("on-its-own-model", vec![vec![text("Continue at my provider")]], 1);
    fixture.ran_at_the_own_provider("on-its-own-model");
    let reopened = fixture.run(&["--resume", "on-its-own-model", "--settings", file, "--status", "--permission-mode", "read-only"]).await;
    assert!(reopened.starts_with("acme-model "), "{reopened}");
}

/// Settings that cannot be read stop the reopen as what they are. Read as no
/// providers at all, they refused the conversation as if its provider's row
/// were gone, and told the person to put back a row that is still there.
#[tokio::test]
async fn unreadable_settings_stop_a_reopen_as_a_config_load_failure() {
    let fixture = Fixture::new();
    fixture.session("behind-broken-settings", vec![vec![text("Continue at my provider")]], 1);
    fixture.ran_at_the_own_provider("behind-broken-settings");
    fs::write(fixture.root.path().join("config/settings.json"), r#"{"providers": ["#).unwrap();
    let refused = fixture.output(&["--resume", "behind-broken-settings", "--status", "--permission-mode", "read-only"]).await;
    assert!(!refused.status.success(), "reopened: {}", String::from_utf8_lossy(&refused.stdout));
    let said = String::from_utf8_lossy(&refused.stderr);
    assert!(said.contains("startup stage config-load"), "{said}");
    assert!(!said.contains("which no longer serves it"), "{said}");
    assert_eq!(fixture.selection("behind-broken-settings")["provider"], "acme-own");
    assert!(said.contains("settings.json: ") && !said.contains("Parse("), "{said}");

    // A file that is there and cannot be read is named the same way.
    let settings = fixture.root.path().join("config/settings.json");
    fs::write(&settings, [0xff, 0xfe]).unwrap();
    let refused = fixture.output(&["--status", "--permission-mode", "read-only"]).await;
    assert!(!refused.status.success(), "opened: {}", String::from_utf8_lossy(&refused.stdout));
    let said = String::from_utf8_lossy(&refused.stderr);
    assert!(said.contains("settings.json: ") && !said.contains("Io("), "{said}");
}

/// One open reads the settings' `providers` once: a `providers` that is not
/// a list is reported once, not once for the record and again for the client.
#[tokio::test]
async fn providers_that_cannot_be_read_are_reported_once_an_open() {
    let fixture = Fixture::new();
    fixture.declare_providers(json!({"not": "an array"}));
    let opened = fixture.output(&["--model", "claude-sonnet-4-6", "--status", "--permission-mode", "read-only"]).await;
    let said = String::from_utf8_lossy(&opened.stderr);
    assert_eq!(said.matches("failed to refresh custom provider catalog from settings").count(), 1, "{said}");
}

/// Under an operator's `ZO_CUSTOM_PROVIDERS` the settings are read at the
/// open as well, so a `providers` that is not a list is reported there too,
/// once. The export's own provider still serves its model.
#[tokio::test]
async fn providers_that_cannot_be_read_are_reported_once_under_an_operators_export_which_still_serves_its_model() {
    let fixture = Fixture::new();
    fixture.declare_providers(json!({"not": "an array"}));
    let exported = json!([provider_serving("pinned-own", "pinned-model")]);
    let opened = fixture.output_under(Some(&exported), &["--model", "pinned-model", "--status", "--permission-mode", "read-only"]).await;
    let said = String::from_utf8_lossy(&opened.stderr);
    assert!(opened.status.success(), "{said}");
    assert_eq!(said.matches("failed to refresh custom provider catalog from settings").count(), 1, "{said}");
    let output = String::from_utf8_lossy(&opened.stdout);
    assert!(output.starts_with("pinned-model "), "{output}");
    let id = output.split(" · ").find_map(|part| part.strip_prefix("session ")).expect("a session id in the status line");
    assert_eq!(fixture.selection(id)["provider"], "pinned-own");
}

/// An export that is not a list is reported as the export, by the reader of
/// the variable. The settings are not what failed, and nothing is said of
/// them.
#[tokio::test]
async fn an_operators_export_that_is_not_a_list_is_reported_as_the_export_not_as_the_settings() {
    let fixture = Fixture::new();
    fixture.declare_providers(json!([provider("acme-own")]));
    let exported = json!({"not": "an array"});
    let opened = fixture.output_under(Some(&exported), &["--model", "claude-sonnet-4-6", "--status", "--permission-mode", "read-only"]).await;
    let said = String::from_utf8_lossy(&opened.stderr);
    assert!(opened.status.success(), "{said}");
    assert!(said.contains("ZO_CUSTOM_PROVIDERS is not a valid provider JSON array"), "{said}");
    assert!(!said.contains("failed to refresh custom provider catalog from settings"), "{said}");
}
