//! Exercise the installed frontend, with a fake native CLI and no real login.
//! A retired credential must not be used, even when it still looks fresh.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Output};

use serde_json::{json, Value};
use zerocode_core::AgentKind;

struct Host {
    root: tempfile::TempDir,
    settings: PathBuf,
}

impl Host {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let settings = dir.join(".zo");
        fs::create_dir(&settings).unwrap();
        fs::create_dir(dir.join("workspace")).unwrap();
        let binary = dir.join(AgentKind::Antigravity.command());
        fs::write(&binary, r#"#!/usr/bin/env python3
import json, os, sys
from pathlib import Path
home = Path(os.environ["HOME"])
args = sys.argv[1:]
if args == ["--version"]:
    print("1.6.1")
elif args == ["models"]:
    if os.getenv("SCENARIO") == "switch-during-list":
        path = next((home / ".zerocode/state").glob("*.json"))
        meta = json.loads(path.read_text())
        meta["selected_account_id"] = meta["accounts"][0]["id"] = "other"
        path.write_text(json.dumps(meta))
    print("gemini-orbit-high\tGemini Orbit (High)")
    print("gemini-orbit-low\tGemini Orbit (Low)")
elif "--input-format" in args:
    assert not os.getenv("GEMINI_API_KEY") and not os.getenv("GOOGLE_ACCESS_TOKEN")
    event = json.loads(sys.stdin.readline())
    profile = (home / "slot").read_text()
    conversation = "conversation-" + profile
    with (home / "requests").open("a") as out:
        print(json.dumps(dict(args=args, event=event, profile=profile)), file=out)
    scenario = os.getenv("SCENARIO")
    if scenario == "denied":
        print(json.dumps(dict(event="result",result=dict(status="ERROR",error="TOS_VIOLATION https://accounts.example.test/?code=private-fixture"))))
        sys.exit(1)
    if scenario == "missing":
        sys.exit(0)
    answer = "native reply " + profile
    print(json.dumps(dict(event="init",conversation_id=conversation)))
    print(json.dumps(dict(event="step_update",step_update=dict(step_type="agent_response",text_delta=answer))))
    print(json.dumps(dict(event="result",result=dict(status="SUCCESS",response=answer,conversation_id=conversation,usage=dict(input_tokens=18,output_tokens=4)))))
else:
    sys.exit(7)
"#).unwrap();
        fs::set_permissions(binary, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(settings.join("credentials.json"),json!({
            "google_code_assist_oauth":{"accessToken":"offline-old","refreshToken":"offline-expired","expiresAt":4_102_444_800_u64,"scopes":[]}
        }).to_string()).unwrap();
        fs::write(settings.join("settings.json"),json!({"modelCatalog":{"models":[
            {"id":"gemini-orbit","displayName":"Gemini Orbit","provider":"google","authRoute":"oauth"}
        ]}}).to_string()).unwrap();
        let host = Self { root, settings };
        host.switch("first");
        host
    }

    fn switch(&self, id: &str) {
        let root = self.root.path();
        let config = root.join(".zerocode/state");
        fs::create_dir_all(&config).unwrap();
        fs::write(root.join("slot"), id).unwrap();
        fs::write(
            config.join(zerocode_core::antigravity_account::ACCOUNT_STORE_FILE),
            json!({
                "selected_account_id": id, "accounts":[{"id":id,"created_at":1,"updated_at":1}]
            })
            .to_string(),
        )
        .unwrap();
    }

    fn zo(&self) -> Command {
        let dir = self.root.path();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_zo"));
        cmd.env_clear()
            .current_dir(dir.join("workspace"))
            .env("HOME", dir)
            .env("ZO_HOME", &self.settings)
            .env("ZO_CONFIG_HOME", &self.settings)
            .env("ZO_DISABLE_KEYCHAIN", "1")
            .env("CODE_ASSIST_ENDPOINT", "http://127.0.0.1:1")
            .env("PATH", format!("{}:/usr/bin:/bin", dir.display()))
            .env("ZO_EXPERIMENTAL_PROVIDER_ADAPTERS", "1")
            .env("TERM", "dumb");
        cmd
    }

    fn turn(&self) -> Command {
        let mut cmd = self.zo();
        cmd.args([
            "--max-turns",
            "1",
            "--no-spawn",
            "--model",
            "gemini-orbit",
            "--effort",
            "high",
            "--permission-mode",
            "read-only",
            "-p",
        ]);
        cmd
    }

    fn requests(&self) -> Vec<Value> {
        fs::read_to_string(self.root.path().join("requests"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}

fn display(out: &Output) -> String {
    format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[test]
fn google_uses_the_native_slot_and_delivers_the_whole_turn_once() {
    let host = Host::new();
    let prompt = "hello\nsecond line";
    let out = host.turn().arg(prompt).output().unwrap();
    assert!(out.status.success(), "{}", display(&out));
    assert_eq!(display(&out).matches("native reply first").count(), 1);
    let seen = host.requests();
    assert_eq!(seen.len(), 1);
    let args = seen[0]["args"].as_array().unwrap();
    assert!(args.contains(&json!("gemini-orbit-high")));
    assert!(args.contains(&json!("--sandbox")));
    assert!(args.contains(&json!("--no-server")));
    let settings = args.iter().position(|arg| arg == "--settings").unwrap();
    let policy: Value = serde_json::from_str(args[settings + 1].as_str().unwrap()).unwrap();
    let deny = policy["permissions"]["deny"].as_array().unwrap();
    assert!(deny.contains(&json!("write_file(*)")));
    assert!(deny.contains(&json!("command(*)")));
    assert!(!args.contains(&json!("--dangerously-skip-permissions")));
    assert_eq!(seen[0]["event"]["message"]["content"], prompt);
    assert!(!seen[0].to_string().contains("offline-old"));
    assert!(!args.contains(&json!(prompt)));
}

#[test]
fn service_restriction_is_terminal_and_never_tries_another_account() {
    let host = Host::new();
    let out = host
        .turn()
        .env("SCENARIO", "denied")
        .arg("ping")
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(display(&out).contains("TOS_VIOLATION"), "{}", display(&out));
    assert!(!display(&out).contains("private-fixture"));
    assert_eq!(host.requests().len(), 1);
}

#[test]
fn process_success_without_a_result_is_not_an_answer() {
    let host = Host::new();
    let out = host
        .turn()
        .env("SCENARIO", "missing")
        .arg("ping")
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert_eq!(host.requests().len(), 1);
}

#[test]
fn continuing_a_conversation_never_sends_the_previous_accounts_handle_or_history() {
    let host = Host::new();
    for (index, account) in ["first", "first", "second", "first"]
        .into_iter()
        .enumerate()
    {
        host.switch(account);
        let mut turn = host.turn();
        if index > 0 {
            turn.arg("--continue");
        }
        let out = turn
            .env("GEMINI_API_KEY", "key-fixture")
            .arg(format!("turn-{index}"))
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", display(&out));
        assert!(display(&out).contains(&format!("native reply {account}")));
    }
    let requests = host.requests();
    assert_eq!(requests.len(), 4);
    for (index, request) in requests.iter().enumerate() {
        let args = request["args"].as_array().unwrap();
        assert_eq!(args.contains(&json!("conversation-first")), index == 1);
        assert!(!args.contains(&json!("conversation-second")));
        assert_eq!(
            request["event"]["message"]["content"],
            format!("turn-{index}")
        );
    }
}

#[test]
fn a_slot_change_during_discovery_blocks_the_original_prompt() {
    let host = Host::new();
    // A prior list fills the shared model catalog. The launch must still
    // validate the actual slot used for the requested turn.
    let list = host
        .zo()
        .args(["models", "--refresh", "--json"])
        .output()
        .unwrap();
    assert!(list.status.success(), "{}", display(&list));
    assert!(display(&list).contains("gemini-orbit"));
    let out = host
        .turn()
        .env("SCENARIO", "switch-during-list")
        .arg("first account only")
        .output()
        .unwrap();
    assert!(!out.status.success(), "{}", display(&out));
    assert!(host.requests().is_empty());
}

#[test]
fn an_explicit_tool_allowlist_never_leaks_to_a_different_harness() {
    let host = Host::new();
    let out = host
        .turn()
        .args(["--allowed-tools", "Read", "ping"])
        .output()
        .unwrap();
    assert!(!out.status.success(), "{}", display(&out));
    assert!(display(&out).contains("--allowed-tools"));
    assert!(host.requests().is_empty());
}
