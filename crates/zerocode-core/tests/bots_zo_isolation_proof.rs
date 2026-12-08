//! Portable filesystem, settings, and argv checks for the bot launcher.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::process::Command;

use serde_json::{Value, json};
use zerocode_core::bots::zo_isolation::{
    BotZoEndpoint, build_isolated_zo_launch, prepare_isolated_bot_zo_env,
};

fn endpoint() -> BotZoEndpoint<'static> {
    BotZoEndpoint {
        name: "BotFixture",
        base_url: "  https://example.invalid/v1  ",
        model_id: "fixture/model",
        api_key: None,
    }
}

fn read_json(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

#[test]
fn bots_home_has_only_private_runtime_paths_and_no_saved_credentials() {
    let root = tempfile::tempdir().unwrap();
    let bot = prepare_isolated_bot_zo_env(&root.path().join("bot"), endpoint()).unwrap();
    let env: BTreeMap<_, _> = bot.environment().collect();
    let home = bot.home();
    let zo = home.join(".zo");
    assert_eq!(env["HOME"], home.as_os_str());
    assert_eq!(env["ZO_HOME"], zo.as_os_str());
    assert_eq!(env["ZO_CONFIG_HOME"], zo.as_os_str());
    assert_eq!(env["XDG_CONFIG_HOME"], home.join(".config").as_os_str());
    for (variable, dir) in [
        ("PATH", "bin"),
        ("TMPDIR", "tmp"),
        ("TEMP", "tmp"),
        ("TMP", "tmp"),
    ] {
        assert_eq!(env[variable], home.join(dir).as_os_str(), "{variable}");
    }
    if cfg!(windows) {
        assert_eq!(env["USERPROFILE"], home.as_os_str());
        assert_eq!(env["APPDATA"], home.join(".config").as_os_str());
        assert_eq!(env["LOCALAPPDATA"], home.join(".config").as_os_str());
    }
    for key in [
        "ZO_DISABLE_KEYCHAIN",
        "ZO_DISABLE_EXTERNAL_CREDENTIALS",
        "ZO_DISABLE_MODEL_DISCOVERY",
    ] {
        assert_eq!(env[key], "1");
    }
    assert_eq!(env.len(), if cfg!(windows) { 14 } else { 11 });
    assert_eq!(fs::read(zo.join("credentials.json")).unwrap(), b"{}");
    assert_eq!(bot.cwd(), home.join("work"));
    assert!(bot.cwd().read_dir().unwrap().next().is_none());
}

#[test]
fn bots_settings_pin_one_provider_and_disable_auxiliary_work() {
    let root = tempfile::tempdir().unwrap();
    let bot = prepare_isolated_bot_zo_env(&root.path().join("bot"), endpoint()).unwrap();
    let settings = read_json(&bot.home().join(".zo/settings.json"));
    assert_eq!(
        settings,
        json!({
            "providers": [{
                "name": "BotFixture",
                "base_url": "https://example.invalid/v1",
                "models": ["fixture/model"],
                "requires_auth": false,
                "auth_env": null,
                "connection": { "id": "isolated-bot", "generation": 1 },
            }],
            "model": "BotFixture/fixture/model",
            "helperModel": null,
            "advisorModel": null,
            "modelRouter": { "enabled": false },
            "smart": {
                "autoClassifier": "off",
                "orchestration": "model",
                "classifierFallback": "off",
                "quotaFallback": false,
                "quotaWaitBandMinutes": 0,
            },
            "mcpServers": {},
            "disableAllHooks": true,
            "autoMemoryEnabled": false,
            "telemetry": { "enabled": false },
            "autoUpdate": false,
            "modelUpdatePolicy": "pinned",
        })
    );
}

#[test]
fn bots_store_only_the_explicit_endpoint_key() {
    let root = tempfile::tempdir().unwrap();
    let bot = prepare_isolated_bot_zo_env(
        &root.path().join("bot"),
        BotZoEndpoint {
            api_key: Some("fixture-value"),
            ..endpoint()
        },
    )
    .unwrap();
    let settings = read_json(&bot.home().join(".zo/settings.json"));
    let provider = &settings["providers"][0];
    let auth = provider["auth_env"].as_str().unwrap();
    assert_eq!(provider["requires_auth"], true);
    assert_eq!(
        read_json(&bot.home().join(".zo/credentials.json")),
        json!({ "openai_compat_api_keys": { auth: "fixture-value" } })
    );
    assert_eq!(
        bot.environment().find(|(key, _)| *key == auth).unwrap().1,
        OsStr::new("fixture-value")
    );
    assert!(!settings.to_string().contains("fixture-value"));
}

#[test]
fn bots_argv_uses_only_the_prepared_paths_and_stdin_prompt() {
    let root = tempfile::tempdir().unwrap();
    let bot = prepare_isolated_bot_zo_env(&root.path().join("bot home"), endpoint()).unwrap();
    let binary = bot.home().join("bin").join("zo");
    let cmd = build_isolated_zo_launch(&binary, &bot, |program, env| {
        let mut cmd = Command::new(program);
        cmd.env_clear().envs(env.iter().copied());
        cmd
    })
    .unwrap();
    assert_eq!(
        cmd.get_envs().collect::<BTreeMap<_, _>>(),
        bot.environment()
            .map(|(key, value)| (OsStr::new(key), Some(value)))
            .collect()
    );
    let settings = bot.home().join(".zo/settings.json");
    let expected = [
        OsStr::new("--plain"),
        OsStr::new("--json"),
        OsStr::new("--no-spawn"),
        OsStr::new("--settings"),
        settings.as_os_str(),
        OsStr::new("--cwd"),
        bot.cwd().as_os_str(),
        OsStr::new("--model"),
        OsStr::new("BotFixture/fixture/model"),
        OsStr::new("--permission-mode"),
        OsStr::new("read-only"),
        OsStr::new("--allowed-tools"),
        OsStr::new("mcp__bot_isolation__disabled"),
        OsStr::new("--prompt-file"),
        OsStr::new("-"),
    ];
    assert_eq!(cmd.get_program(), binary.as_os_str());
    assert_eq!(cmd.get_current_dir(), Some(bot.cwd()));
    assert!(cmd.get_args().eq(expected));
    assert_eq!(
        build_isolated_zo_launch(Path::new("zo"), &bot, |_, _| unreachable!(
            "relative executable"
        ))
        .unwrap_err()
        .kind(),
        ErrorKind::InvalidInput
    );
}

#[test]
fn bots_reject_invalid_endpoints_before_creating_any_files() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("bot");
    for url in [
        "",
        "file:///v1",
        "javascript:alert(1)",
        "ftp://example.invalid/v1",
        "http://",
        "http:/v1",
        "http:///v1",
        "http://:80/v1",
        "http://?x=v1",
        "http://user:pass@example.invalid",
        "http://@example.invalid",
        "http://example.invalid/v1?key=fake",
        "http://example.invalid/v1#fragment",
        "http://example.invalid\\v1",
        "http://exam\tple.invalid/v1",
    ] {
        let e = prepare_isolated_bot_zo_env(
            &home,
            BotZoEndpoint {
                base_url: url,
                ..endpoint()
            },
        )
        .err()
        .expect(url);
        assert_eq!(e.kind(), ErrorKind::InvalidInput, "{url}");
        assert!(!home.exists(), "{url}");
    }
    for candidate in [
        BotZoEndpoint {
            model_id: " \n ",
            ..endpoint()
        },
        BotZoEndpoint {
            model_id: "http://example.invalid",
            ..endpoint()
        },
        BotZoEndpoint {
            name: "--model",
            ..endpoint()
        },
        BotZoEndpoint {
            api_key: Some("\n"),
            ..endpoint()
        },
        BotZoEndpoint {
            api_key: Some("fixture\nvalue"),
            ..endpoint()
        },
    ] {
        let e = prepare_isolated_bot_zo_env(&home, candidate)
            .err()
            .expect("invalid provider input");
        assert_eq!(e.kind(), ErrorKind::InvalidInput);
        assert!(!home.exists());
    }
}

#[test]
fn bots_never_reuse_an_existing_home() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("person");
    let zo = home.join(".zo");
    fs::create_dir_all(&zo).unwrap();
    let credentials = zo.join("credentials.json");
    fs::write(&credentials, r#"{"oauth":{"accessToken":"fixture-token"}}"#).unwrap();
    let e = prepare_isolated_bot_zo_env(&home, endpoint())
        .err()
        .expect("existing home");
    assert_eq!(e.kind(), ErrorKind::AlreadyExists);
    assert_eq!(
        read_json(&credentials),
        json!({"oauth":{"accessToken":"fixture-token"}})
    );
    assert!(!zo.join("settings.json").exists());
}

#[cfg(unix)]
#[test]
fn bots_create_owner_only_files_and_do_not_follow_an_existing_home_symlink() {
    use std::os::unix::fs::{PermissionsExt as _, symlink};

    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("bot");
    let bot = prepare_isolated_bot_zo_env(&home, endpoint()).unwrap();
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(bot.home()), 0o700);
    assert_eq!(mode(&bot.home().join(".zo")), 0o700);
    assert_eq!(mode(&bot.home().join(".zo/settings.json")), 0o600);
    assert_eq!(mode(&bot.home().join(".zo/credentials.json")), 0o600);
    let link = root.path().join("link");
    symlink(&home, &link).unwrap();
    let e = prepare_isolated_bot_zo_env(&link, endpoint())
        .err()
        .expect("symlinked home");
    assert_eq!(e.kind(), ErrorKind::AlreadyExists);
    assert_eq!(fs::read(home.join(".zo/credentials.json")).unwrap(), b"{}");
}
