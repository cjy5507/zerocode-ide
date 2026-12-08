//! Portable filesystem, settings, and argv checks for the bot launcher.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::process::Command;

use serde_json::{Value, json};
use zerocode_core::bots::zo_isolation::{
    BotZoEndpoint, build_isolated_zo_launch, build_replacement_env_for_platform,
    prepare_isolated_bot_zo_env,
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
        assert!(!env["SystemRoot"].is_empty());
        assert_eq!(env["USERPROFILE"], home.as_os_str());
        assert_eq!(env["APPDATA"], home.join(".config").as_os_str());
        assert_eq!(env["LOCALAPPDATA"], home.join(".config").as_os_str());
    }
    for key in [
        "ZO_DISABLE_KEYCHAIN",
        "ZO_DISABLE_EXTERNAL_CREDENTIALS",
        "ZO_DISABLE_MODEL_DISCOVERY",
        "ZO_DISABLE_ANCESTOR_DISCOVERY",
        "ZO_DISABLE_NETWORK_WAIT",
    ] {
        assert_eq!(env[key], "1");
    }
    assert_eq!(env["NO_PROXY"], "*");
    assert_eq!(env.len(), if cfg!(windows) { 18 } else { 14 });
    assert_eq!(fs::read(zo.join("credentials.json")).unwrap(), b"{}");
    assert_eq!(bot.cwd(), home.join("work"));
    assert!(bot.cwd().read_dir().unwrap().next().is_none());
}

#[test]
fn bots_windows_environment_keeps_only_system_root_from_the_host() {
    let home = Path::new("fixture-bot-home");
    for (system_root, windir, expected) in [
        (Some(r"D:\Windows"), Some(r"E:\Windows"), r"D:\Windows"),
        (Some(""), Some(r"E:\Windows"), r"E:\Windows"),
        (None, None, r"C:\Windows"),
    ] {
        let env = build_replacement_env_for_platform(home, None, true, |key| {
            match key {
                "SystemRoot" => system_root,
                "WINDIR" => windir,
                _ => panic!("unexpected host lookup: {key}"),
            }
            .map(Into::into)
        });
        assert_eq!(env["SystemRoot"], expected);
        assert_eq!(env["USERPROFILE"], home.as_os_str());
        assert_eq!(env["APPDATA"], home.join(".config").as_os_str());
        assert_eq!(env["LOCALAPPDATA"], home.join(".config").as_os_str());
        for hostile in [
            "USERNAME",
            "WINDIR",
            "ANTHROPIC_API_KEY",
            "OPENAI_API_KEY",
            "HTTPS_PROXY",
            "OTEL_EXPORTER_OTLP_ENDPOINT",
            "ZO_CUSTOM_PROVIDERS",
            "ZEROCODE_SECOND_BRAIN",
        ] {
            assert!(!env.contains_key(hostile), "unexpected env key: {hostile}");
        }
    }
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
            "smart": {
                "enabled": false,
                "verifyCrossProvider": false,
                "allowCrossProviderDiversity": false,
                "feedbackInformedAuto": false,
                "plan": { "shadow": false },
                "autoClassifier": "off",
                "orchestration": "model",
                "classifierFallback": "off",
                "quotaFallback": false,
                "quotaWaitBandMinutes": 0,
            },
            "mcpServers": {},
            "disableAllHooks": true,
            "autoMemoryEnabled": false,
            "modelUpdatePolicy": "pinned",
        })
    );
}

#[test]
fn bots_pass_the_endpoint_key_only_in_the_bound_environment_variable() {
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
        fs::read(bot.home().join(".zo/credentials.json")).unwrap(),
        b"{}"
    );
    assert_eq!(
        bot.environment()
            .filter(|(_, value)| *value == OsStr::new("fixture-value"))
            .map(|(key, _)| key)
            .collect::<Vec<_>>(),
        [auth]
    );
    assert!(!settings.to_string().contains("fixture-value"));
    assert!(!bot.argv().contains(&OsStr::new("fixture-value")));
}

#[test]
fn bots_argv_uses_only_the_prepared_paths_and_stdin_prompt() {
    let root = tempfile::tempdir().unwrap();
    let bot = prepare_isolated_bot_zo_env(&root.path().join("bot home"), endpoint()).unwrap();
    let binary = bot.home().join("bin").join("zo");
    let cmd = build_isolated_zo_launch(&binary, &bot, |program, env| {
        let mut cmd = Command::new(program);
        cmd.envs(env.iter().copied())
            .env("ZO_ENABLE_TELEMETRY", "1");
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
fn bots_reject_keyed_http_outside_localhost_and_local_ip_ranges() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("bot");
    for base_url in [
        "http://model-box/v1",
        "http://gpu.lan/v1",
        "http://host.local/v1",
        "http://svc.internal/v1",
        "http://host.home.arpa/v1",
        "http://foo.localhost/v1",
        "http://localhost../v1",
        "http://%6cocalhost/v1",
        "http://100.64.0.1/v1",
        "http://203.0.113.5/v1",
        "http://0.0.0.0/v1",
        "http://[::]/v1",
        "http://[2001:db8::1]/v1",
        "http://[::ffff:6440:1]/v1",
        "http://[::ffff:cb00:7105]/v1",
    ] {
        let error = prepare_isolated_bot_zo_env(
            &home,
            BotZoEndpoint {
                base_url,
                api_key: Some("fixture-value"),
                ..endpoint()
            },
        )
        .err()
        .expect(base_url);
        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{base_url}");
        assert!(!home.exists(), "{base_url}");
    }
}

#[test]
fn bots_accept_https_and_local_http_keys_and_keyless_public_http() {
    let root = tempfile::tempdir().unwrap();
    for (index, (base_url, api_key)) in [
        ("https://api.example.invalid/v1", Some("fixture-value")),
        ("http://localhost:11434/v1", Some("fixture-value")),
        ("http://localhost.:11434/v1", Some("fixture-value")),
        ("http://127.0.0.1:11434/v1", Some("fixture-value")),
        ("http://10.0.0.5:8080/v1", Some("fixture-value")),
        ("http://172.16.0.1/v1", Some("fixture-value")),
        ("http://192.168.1.10/v1", Some("fixture-value")),
        ("http://169.254.0.1/v1", Some("fixture-value")),
        ("http://[::1]:11434/v1", Some("fixture-value")),
        ("http://[fd00::1]:8080/v1", Some("fixture-value")),
        ("http://[fe80::1]/v1", Some("fixture-value")),
        ("http://[::ffff:7f00:1]/v1", Some("fixture-value")),
        ("http://203.0.113.5/v1", None),
    ]
    .into_iter()
    .enumerate()
    {
        let bot = prepare_isolated_bot_zo_env(
            &root.path().join(format!("bot-{index}")),
            BotZoEndpoint {
                base_url,
                api_key,
                ..endpoint()
            },
        )
        .unwrap_or_else(|error| panic!("{base_url}: {error}"));
        let settings = read_json(&bot.home().join(".zo/settings.json"));
        assert_eq!(settings["providers"][0]["base_url"], base_url);
        assert_eq!(settings["providers"][0]["requires_auth"], api_key.is_some());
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
