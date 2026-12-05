//! Public adapters for the existing plugin manager and hook configuration.
use std::path::{Path, PathBuf};
use serde_json::json;

pub fn manager(cwd: &Path) -> Result<plugins::PluginManager, String> {
    let loader = runtime::ConfigLoader::default_for(cwd);
    let config = loader.load().map_err(|e| e.to_string())?;
    Ok(crate::support::build_plugin_manager(cwd, &loader, &config))
}

fn options(args: &[String], cwd: &Path) -> Result<(Vec<String>, PathBuf, bool), String> {
    let mut words = Vec::new();
    let mut cwd = cwd.to_path_buf();
    let mut as_json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => { as_json = true; i += 1; }
            "--cwd" => { cwd = PathBuf::from(args.get(i + 1).ok_or("--cwd requires a directory")?); i += 2; }
            _ => { words.push(args[i].clone()); i += 1; }
        }
    }
    Ok((words, cwd, as_json))
}

pub fn plugins(args: &[String], cwd: &Path) -> Result<String, String> {
    let usage = "zo plugin list|get|install|validate|enable|disable|uninstall|update [<id|source>] [--cwd <dir>] [--json]";
    if matches!(args, [flag] if flag == "--help" || flag == "-h") { return Ok(usage.into()); }
    let (words, cwd, as_json) = options(args, cwd)?;
    let mut manager = manager(&cwd)?;
    let Some((verb, rest)) = words.split_first() else { return Err(usage.into()); };
    let result = match (verb.as_str(), rest) {
        ("list", []) => {
            let report = manager.plugin_registry_report().map_err(|e| e.to_string())?;
            // A corrupt plugin is an actionable failure, not an empty successful list.
            if report.has_failures() { return Err(report.failures().iter().map(ToString::to_string).collect::<Vec<_>>().join("\n")); }
            serde_json::Value::Array(report.summaries().iter().map(|plugin| json!({
                "id":plugin.metadata.id,"name":plugin.metadata.name,"version":plugin.metadata.version,
                "enabled":plugin.enabled,"kind":plugin.metadata.kind.to_string(),"root":plugin.metadata.root,
                "source":plugin.metadata.source
            })).collect())
        }
        ("get", [id]) => {
            let registry = manager.plugin_registry().map_err(|e| e.to_string())?;
            let plugin = registry.get(id).ok_or_else(|| format!("plugin '{id}' was not found"))?;
            json!({"id":plugin.metadata().id,"enabled":plugin.is_enabled(),"root":plugin.metadata().root,"commands":plugin.commands(),"hooks":plugin.hooks()})
        }
        ("validate", [source]) => { let manifest = manager.validate_plugin_source(source).map_err(|e| e.to_string())?; json!({"valid":true,"name":manifest.name,"version":manifest.version}) }
        ("install", [source]) => { let result = manager.install(source).map_err(|e| e.to_string())?; json!({"installed":result.plugin_id,"version":result.version,"path":result.install_path}) }
        ("enable", [id]) => { manager.enable(id).map_err(|e| e.to_string())?; json!({"enabled":id}) }
        ("disable", [id]) => { manager.disable(id).map_err(|e| e.to_string())?; json!({"disabled":id}) }
        ("uninstall", [id]) => { manager.uninstall(id).map_err(|e| e.to_string())?; json!({"uninstalled":id}) }
        ("update", [id]) => { let result = manager.update(id).map_err(|e| e.to_string())?; json!({"updated":result.plugin_id,"version":result.new_version}) }
        _ => return Err(usage.into()),
    };
    if as_json { Ok(result.to_string()) } else { serde_json::to_string_pretty(&result).map_err(|e| e.to_string()) }
}

struct HookCliOptions {
    words: Vec<String>,
    cwd: PathBuf,
    as_json: bool,
    tool: Option<String>,
    input: Option<String>,
}

fn hook_cli_options(args: &[String], cwd: &Path) -> Result<HookCliOptions, String> {
    let mut words = Vec::new();
    let mut cwd = cwd.to_path_buf();
    let mut as_json = false;
    let mut tool = None;
    let mut input = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => {
                as_json = true;
                i += 1;
            }
            "--cwd" => {
                cwd = PathBuf::from(args.get(i + 1).ok_or("--cwd requires a directory")?);
                i += 2;
            }
            "--tool" => {
                tool = Some(args.get(i + 1).ok_or("--tool requires a tool name")?.clone());
                i += 2;
            }
            "--input" => {
                input = Some(args.get(i + 1).ok_or("--input requires a JSON value")?.clone());
                i += 2;
            }
            _ => {
                words.push(args[i].clone());
                i += 1;
            }
        }
    }
    Ok(HookCliOptions {
        words,
        cwd,
        as_json,
        tool,
        input,
    })
}

fn parse_hook_event_name(raw: &str) -> Result<runtime::HookEvent, String> {
    use runtime::HookEvent;
    match raw.trim().to_ascii_lowercase().as_str() {
        "pretooluse" | "pre_tool_use" => Ok(HookEvent::PreToolUse),
        "posttooluse" | "post_tool_use" => Ok(HookEvent::PostToolUse),
        "posttoolusefailure" | "post_tool_use_failure" => Ok(HookEvent::PostToolUseFailure),
        "sessionstart" | "session_start" => Ok(HookEvent::SessionStart),
        "sessionend" | "session_end" => Ok(HookEvent::SessionEnd),
        "userpromptsubmit" | "user_prompt_submit" => Ok(HookEvent::UserPromptSubmit),
        "precompact" | "pre_compact" => Ok(HookEvent::PreCompact),
        "postcompact" | "post_compact" => Ok(HookEvent::PostCompact),
        "subagentstart" | "subagent_start" => Ok(HookEvent::SubagentStart),
        "subagentstop" | "subagent_stop" => Ok(HookEvent::SubagentStop),
        "turnstart" | "turn_start" => Ok(HookEvent::TurnStart),
        "turnend" | "turn_end" | "stop" => Ok(HookEvent::TurnEnd),
        "permissionrequest" | "permission_request" => Ok(HookEvent::PermissionRequest),
        "permissiondenied" | "permission_denied" => Ok(HookEvent::PermissionDenied),
        "cwdchanged" | "cwd_changed" => Ok(HookEvent::CwdChanged),
        "taskcreated" | "task_created" => Ok(HookEvent::TaskCreated),
        "taskcompleted" | "task_completed" => Ok(HookEvent::TaskCompleted),
        "filechanged" | "file_changed" => Ok(HookEvent::FileChanged),
        "notification" => Ok(HookEvent::Notification),
        other => Err(format!("unknown hook event '{other}'")),
    }
}

pub fn hooks(args: &[String], cwd: &Path) -> Result<String, String> {
    let usage = "zo hooks list|show|test <event> [--tool <match target>] [--input <json>] [--cwd <dir>] [--json]\n\
        test executes the configured commands. Their side effects are real. Hook output is displayed. \
        Fields containing configured environment values or known credential environment values are redacted. \
        Other hook output may contain private data.";
    if matches!(args, [flag] | [_, flag] if flag == "--help" || flag == "-h") {
        return Ok(usage.into());
    }
    let opts = hook_cli_options(args, cwd)?;
    let loader = runtime::ConfigLoader::default_for(&opts.cwd);
    hooks_with_loader(&opts, &loader, usage)
}

fn hooks_with_loader(
    opts: &HookCliOptions,
    loader: &runtime::ConfigLoader,
    usage: &str,
) -> Result<String, String> {
    let config = loader.load().map_err(|e| e.to_string())?;
    let registry = crate::support::build_plugin_manager(&opts.cwd, loader, &config)
        .plugin_registry()
        .map_err(|e| e.to_string())?;
    let plugin_hooks = crate::session::runtime_builder::runtime_hook_config_from_plugin_hooks(
        registry.aggregated_hooks().map_err(|e| e.to_string())?,
    );
    let merged = config.hooks().merged(&plugin_hooks);

    match opts.words.as_slice() {
        [word] if word == "list" || word == "show" => {
            hooks_list_output(&config, &merged, opts.as_json)
        }
        [verb, raw_event] if verb == "test" => {
            hooks_test_output(opts, &config, &merged, raw_event)
        }
        _ => Err(usage.into()),
    }
}

fn hooks_list_output(
    config: &runtime::RuntimeConfig,
    merged: &runtime::RuntimeHookConfig,
    as_json: bool,
) -> Result<String, String> {
    let events = [
        ("PreToolUse", merged.pre_tool_use()),
        ("PostToolUse", merged.post_tool_use()),
        ("PostToolUseFailure", merged.post_tool_use_failure()),
        ("SessionStart", merged.session_start()),
        ("SessionEnd", merged.session_end()),
        ("UserPromptSubmit", merged.user_prompt_submit()),
        ("PreCompact", merged.pre_compact()),
        ("PostCompact", merged.post_compact()),
        ("SubagentStart", merged.subagent_start()),
        ("SubagentStop", merged.subagent_stop()),
        ("TurnStart", merged.turn_start()),
        ("TurnEnd", merged.turn_end()),
        ("PermissionRequest", merged.permission_request()),
        ("PermissionDenied", merged.permission_denied()),
        ("CwdChanged", merged.cwd_changed()),
        ("TaskCreated", merged.task_created()),
        ("TaskCompleted", merged.task_completed()),
        ("FileChanged", merged.file_changed()),
        ("Notification", merged.notification()),
    ];
    let rows: Vec<_> = events
        .into_iter()
        .flat_map(|(event, rules)| {
            rules.iter().map(move |rule| {
                let mut row = json!({
                    "event": event,
                    "command": rule.command(),
                    "rule": rule.to_string(),
                    "enabled": rule.is_enabled(),
                    "async": rule.is_async(),
                    "once": rule.is_once(),
                });
                if let Some(secs) = rule.timeout_seconds() {
                    row["timeout_seconds"] = json!(secs);
                }
                if let Some(msg) = rule.status_message() {
                    row["status_message"] = json!(msg);
                }
                row
            })
        })
        .collect();
    let warnings = config.hook_warnings();
    let mut value = json!({
        "hooks": rows,
        "timeout_seconds": merged.timeout_seconds(),
        "disabled_all": merged.is_disabled_all(),
    });
    if !warnings.is_empty() {
        value["warnings"] = json!(warnings);
    }
    if as_json {
        Ok(value.to_string())
    } else {
        serde_json::to_string_pretty(&value).map_err(|e| e.to_string())
    }
}

fn hooks_test_output(
    opts: &HookCliOptions,
    config: &runtime::RuntimeConfig,
    merged: &runtime::RuntimeHookConfig,
    raw_event: &str,
) -> Result<String, String> {
    use runtime::HookEvent;
    let event = parse_hook_event_name(raw_event)?;
    let feature_config = config.feature_config().clone().with_hooks(merged.clone());
    let runner = runtime::HookRunner::from_feature_config(&feature_config).with_cwd(&opts.cwd);
    let input_text = opts.input.as_deref().unwrap_or("{}");
    let started = std::time::Instant::now();
    let (matched_rules, result) = match event {
        HookEvent::PreToolUse => {
            let tool = opts.tool.as_deref().unwrap_or("Bash");
            let matched = merged.matching_rules(event, Some(tool)).len();
            (matched, runner.run_pre_tool_use(tool, input_text))
        }
        HookEvent::PostToolUse => {
            let tool = opts.tool.as_deref().unwrap_or("Bash");
            let matched = merged.matching_rules(event, Some(tool)).len();
            (
                matched,
                runner.run_post_tool_use_with_context(tool, input_text, "", false, None, None),
            )
        }
        HookEvent::PostToolUseFailure => {
            let tool = opts.tool.as_deref().unwrap_or("Bash");
            let matched = merged.matching_rules(event, Some(tool)).len();
            (
                matched,
                runner.run_post_tool_use_failure(tool, input_text, ""),
            )
        }
        _ => {
            let mut context: serde_json::Value = serde_json::from_str(input_text)
                .map_err(|error| format!("--input must be valid JSON: {error}"))?;
            let fields = context.as_object_mut().ok_or("--input must be an event object")?;
            let target = if let Some(field) = event.lifecycle_match_field() {
                if let Some(target) = &opts.tool {
                    let value = fields.entry(field).or_insert_with(|| json!(target));
                    if value.as_str() != Some(target) {
                        return Err(format!("--tool conflicts with --input field {field}"));
                    }
                }
                let target = fields.get(field).map(|v| v.as_str().ok_or_else(|| format!("{field} must be a string"))).transpose()?;
                if target.is_none() && merged.rules_for_event(event).iter().any(|r| r.is_enabled() && !matches!(r.matcher(), runtime::HookMatcher::Any)) {
                    return Err(format!("supply --tool or --input with {field} to select a hook"));
                }
                target
            } else {
                if opts.tool.is_some() {
                    return Err(format!("{} does not match on --tool", event.as_str()));
                }
                None
            };
            let matched = merged.matching_rules(event, target).len();
            (matched, runner.run_lifecycle_event(event, &context))
        }
    };
    let elapsed_ms = started.elapsed().as_millis();
    let decision = if result.is_denied() {
        "deny"
    } else if result.is_failed() {
        "failed"
    } else if result.is_cancelled() {
        "cancelled"
    } else {
        "allow"
    };
    let mut value = json!({
        "event": event.as_str(),
        "disabled_all": merged.is_disabled_all(),
        "matched_rules": matched_rules,
        "decision": decision,
        "elapsed_ms": elapsed_ms,
        "messages": result.messages(),
        "additional_context": result.additional_context_messages(),
        "denial_reason": result.denial_reason(),
        "permission_override": result.permission_override().map(|p| format!("{p:?}").to_ascii_lowercase()),
        "updated_input": result.updated_input(),
        "updated_output": result.updated_output(),
        "followup": result.followup(),
    });
    let mut secrets: Vec<String> = merged.env().values().chain(feature_config.env().values()).cloned().collect();
    secrets.extend(std::env::vars_os().filter_map(|(key, value)| {
        let key = key.to_string_lossy().to_ascii_uppercase();
        ["TOKEN", "SECRET", "PASSWORD", "CREDENTIAL", "API_KEY", "PRIVATE_KEY", "COOKIE"]
            .iter().any(|marker| key.contains(marker)).then(|| value.to_string_lossy().into_owned())
    }));
    secrets.retain(|secret| !secret.is_empty());
    // updated_input and updated_output can themselves contain serialized JSON.
    let escaped: Vec<_> = secrets.iter().map(|secret| {
        let quoted = json!(secret).to_string();
        quoted[1..quoted.len()-1].to_owned()
    }).collect();
    secrets.extend(escaped);
    for field in ["messages", "additional_context", "denial_reason", "updated_input", "updated_output", "followup"] {
        redact_hook_value(&mut value[field], &secrets);
    }
    if opts.as_json {
        Ok(value.to_string())
    } else {
        serde_json::to_string_pretty(&value).map_err(|e| e.to_string())
    }
}

fn redact_hook_value(value: &mut serde_json::Value, secrets: &[String]) {
    match value {
        serde_json::Value::String(text) if secrets.iter().any(|secret| text.contains(secret)) => {
            *text = "[REDACTED]".into();
        }
        serde_json::Value::Array(items) => {
            for item in items { redact_hook_value(item, secrets); }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hooks_test_runs_pre_tool_use_and_reports_deny() {
        let dir = crate::support::temp_dir("hooks-cli-test");
        let home = dir.join("home").join(".zo");
        std::fs::create_dir_all(&home).expect("mkdir home .zo");
        std::fs::write(dir.join("reply.json"), r#"{"decision":"block","reason":"no bash"}"#).expect("fixture");
        let command = if cfg!(windows) { "type reply.json" } else { "cat reply.json" };
        std::fs::write(home.join("settings.json"), json!({"hooks":{"PreToolUse":[{
            "matcher":"Bash","hooks":[{"type":"command","command":command,"timeout":5,"statusMessage":"checking"}]
        }]}}).to_string()).expect("write settings");
        let args = vec![
            "test".into(),
            "PreToolUse".into(),
            "--tool".into(),
            "Bash".into(),
            "--input".into(),
            r#"{"command":"ls"}"#.into(),
            "--json".into(),
        ];
        let opts = hook_cli_options(&args, &dir).expect("opts");
        let loader = runtime::ConfigLoader::new(&dir, &home);
        let out = hooks_with_loader(&opts, &loader, "usage").expect("hooks test");
        let val: serde_json::Value = serde_json::from_str(&out).expect("json");
        assert_eq!(val["event"], "PreToolUse");
        assert_eq!(val["decision"], "deny");
        assert_eq!(val["denial_reason"], "no bash");
        assert_eq!(val["matched_rules"], 1);
    }
}

#[cfg(test)]
mod hook_review {
    use super::*;

    fn test_in(settings: serde_json::Value, args: &[&str]) -> Result<String, String> {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir(&home).unwrap();
        std::fs::write(home.join("settings.json"), settings.to_string()).unwrap();
        let args: Vec<_> = args.iter().map(|s| (*s).to_owned()).collect();
        let opts = hook_cli_options(&args, dir.path())?;
        hooks_with_loader(
            &opts,
            &runtime::ConfigLoader::new(dir.path(), home),
            "usage",
        )
    }

    #[test]
    fn help_explains_execution_and_output() {
        let _lock = crate::test_env_lock();
        let help = hooks(&["--help".into()], Path::new("."))
            .unwrap()
            .to_ascii_lowercase();
        assert!(
            help.contains("execute") && help.contains("output") && help.contains("side effects"),
            "{help}"
        );
    }

    #[test]
    fn lifecycle_counts_only_the_hooks_it_runs() {
        let settings = json!({"hooks":{"Notification":[
            {"matcher":"one","hooks":["echo first"]},{"matcher":"two","hooks":["echo second"]}
        ]}});
        for flags in [
            vec!["--tool", "one"],
            vec!["--input", r#"{"notification_type":"one"}"#],
        ] {
            let mut args = vec!["test", "Notification", "--json"];
            args.extend(flags);
            let value: serde_json::Value =
                serde_json::from_str(&test_in(settings.clone(), &args).unwrap()).unwrap();
            assert_eq!(value["matched_rules"], 1);
            assert_eq!(value["messages"], json!(["first"]));
        }
    }

    #[test]
    fn masks_returned_values_and_failure_messages_in_both_formats() {
        let sample = "fixture-environment-value";
        let fail = if cfg!(windows) {
            "echo %HOOK_FIXTURE% 1>&2 & exit /b 1"
        } else {
            "echo \"$HOOK_FIXTURE\" >&2; exit 1"
        };
        let success = if cfg!(windows) {
            "echo %HOOK_FIXTURE%"
        } else {
            "echo \"$HOOK_FIXTURE\""
        };
        for command in [success, fail] {
            let settings = json!({"env":{"HOOK_FIXTURE":sample},"hooks":{"PreToolUse":[command]}});
            for mut args in [
                vec!["test", "PreToolUse"],
                vec!["test", "PreToolUse", "--json"],
            ] {
                args.extend(["--tool", "Read"]);
                let out = test_in(settings.clone(), &args).unwrap();
                assert!(!out.contains(sample));
                assert!(out.contains("[REDACTED]"), "{out}");
            }
        }
    }
}
