//! Tool specs, alias routing, gateway metadata, and registry surface.
//!
//! Split out of the old flat `tests.rs` (4,133 lines) by domain;
//! shared fixtures live in the parent module.

use super::*;
use runtime::session::{ContentBlock, ConversationMessage, MessageRole};


/// The deferral trade is reversible in one word.
///
/// `MultiEdit` is deferred because neither measured CLI offers it any more and
/// it ran in 8.3% of zo's sessions (t-96186), and `ExitPlanModeV2` because it
/// is used in 2% of sessions (t-2903 gave its seat to `Agent`). That is a trade (a `ToolSearch` before first use instead of
/// tokens on every request), and a trade someone may want the other side of.
///
/// `ZO_WIRE_TOOLS` is that other side. It is read once per process because the
/// advertised set must not change between two requests of one conversation —
/// a set that moves re-bills the whole cached prefix behind it.
#[test]
fn zo_wire_tools_puts_a_deferred_schema_back_on_the_wire() {
    let _guard = super::env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    // The forced set is a `OnceLock`, so this test states the property against
    // the parser rather than re-reading the environment: whatever a process
    // starts with is what it keeps.
    let advertised: Vec<String> = GlobalToolRegistry::builtin()
        .definitions(None)
        .into_iter()
        .map(|definition| definition.name)
        .collect();
    let forced = std::env::var(super::super::registry::WIRE_TOOLS_ENV).unwrap_or_default();
    for name in ["ExitPlanModeV2", "MultiEdit"] {
        let on_wire = advertised.iter().any(|shown| shown == name);
        assert_eq!(
            on_wire,
            forced.contains(name),
            "`{name}` must be on the wire exactly when {} names it (currently {forced:?})",
            super::super::registry::WIRE_TOOLS_ENV
        );
    }
}

/// A deferred tool is hidden from the wire but still runs when called by name.
///
/// That sentence is the whole basis of deferral — it is why hiding a schema is
/// a token saving and not a feature removal — and nothing tested it. Production
/// evidence agreed (`REPL` is deferred and was called 449 times across the
/// local session transcripts), but "it seems to work" is not a contract.
///
/// If this stopped holding, every deferred family would become a tool the model
/// is told exists, cannot see, and cannot call, and the manifest naming them
/// would be the only sign anything was wrong.
#[test]
fn a_deferred_tool_is_hidden_from_the_wire_but_still_resolves_by_name() {
    let registry = crate::tests::builtin_registry_outside_cwd_windows();
    let advertised: Vec<String> = registry
        .definitions(None)
        .into_iter()
        .map(|definition| definition.name)
        .collect();

    for deferred in ["SpawnMultiAgent", "REPL"] {
        assert!(
            !advertised.iter().any(|shown| shown == deferred),
            "`{deferred}` is deferred yet advertised: {advertised:?}"
        );
        // Empty input: the call must get far enough to REJECT the arguments.
        // `NotFound` would mean the name never resolved — that is the failure
        // this test exists to catch, and from outside it reads identically.
        let error = registry
            .execute(deferred, &json!({}))
            .expect_err("empty input is not a valid call");
        assert!(
            !matches!(error, super::ToolError::NotFound(_)),
            "`{deferred}` is deferred and also unreachable — deferral removed \
             the tool instead of hiding its schema: {error:?}"
        );
    }
}

/// `ToolSearch` must hand the model enough information to call a newly deferred
/// tool through the one gateway that stays advertised. Exercise the full path
/// with a real transcript so this is stronger than name-resolution alone.
#[test]
fn a_searched_session_recall_runs_through_capability_invoke() {
    let base = temp_path("deferred-session-recall");
    let session_dir = base.join(".zo").join("sessions");
    fs::create_dir_all(&session_dir).expect("create session directory");

    let mut session = Session::new();
    session.session_id = "session-r49".to_string();
    session.messages = Arc::new(vec![ConversationMessage {
        role: MessageRole::Assistant,
        blocks: vec![ContentBlock::Text {
            text: "R49_RECALL_MARKER survived deferral".to_string(),
        }],
        usage: None,
        thought_signature: None,
        reasoning_replay: None,
        model: None,
        updated_at_ms: None,
        decline: None,
        origin: None,
    }]);
    session
        .save_to_path(session_dir.join("session-r49.jsonl"))
        .expect("persist recall fixture");

    let registry = crate::tests::builtin_registry_outside_cwd_windows()
        .with_context(crate::tests::tool_context_outside_cwd_windows().with_cwd(base.clone()));
    let wire: BTreeSet<String> = registry
        .definitions(None)
        .into_iter()
        .map(|definition| definition.name)
        .collect();
    assert!(!wire.contains("session_recall"));

    let searched = registry
        .execute("ToolSearch", &json!({"query": "select:session_recall"}))
        .expect("search deferred recall");
    let searched: serde_json::Value = serde_json::from_str(&searched).expect("search JSON");
    assert_eq!(searched["matches"][0], "session_recall");
    assert_eq!(searched["schemas"][0]["name"], "session_recall");

    let recalled = registry
        .execute(
            "CapabilityInvoke",
            &json!({
                "name": "session_recall",
                "input": {
                    "session_ref": "session-r49",
                    "query": "R49_RECALL_MARKER"
                }
            }),
        )
        .expect("invoke deferred recall through advertised gateway");
    assert!(recalled.contains("R49_RECALL_MARKER"), "{recalled}");
    assert!(
        !registry
            .definitions(None)
            .iter()
            .any(|definition| definition.name == "session_recall"),
        "searching and invoking must not mutate the cache-stable wire list"
    );

    fs::remove_dir_all(base).expect("remove recall fixture");
}

/// A write-tier tool is denied BEFORE dispatch under read-only, and the
/// gateway records the denial under the right family.
///
/// This used to be asserted through the `Cargo` typed action, which has since
/// been removed — the model reaches cargo and git through `bash`, so the typed
/// pair was a second spelling of a capability it already had. The property was
/// never about `Cargo`, though: it is that permission is enforced at the
/// gateway and the refusal is auditable, so it moves to a tool that stayed.

#[test]
fn a_write_tier_tool_is_denied_before_dispatch_and_the_denial_is_audited() {
    let write_file = mvp_tool_specs()
        .iter()
        .find(|spec| spec.name == "write_file")
        .expect("write_file registered");
    assert_eq!(write_file.required_permission, PermissionMode::WorkspaceWrite);

    let policy = permission_policy_for_mode(PermissionMode::ReadOnly);
    let registry = crate::tests::builtin_registry_outside_cwd_windows().with_enforcer(PermissionEnforcer::new(policy));
    let error = registry
        .execute("write_file", &json!({ "path": "x.txt", "content": "y" }))
        .expect_err("a write is denied under read-only");
    assert!(error.to_string().contains("permission denied"), "{error}");

    let invocations = registry.context().tool_invocations();
    assert_eq!(invocations.len(), 1);
    assert_eq!(invocations[0].request.family, ToolFamily::File);
    assert!(matches!(
        invocations[0].policy_decision,
        ToolPolicyDecision::Denied { .. }
    ));
}

#[test]
fn exposes_mvp_tools() {
    let names = mvp_tool_specs()
        .iter()
        .map(|spec| spec.name)
        .collect::<Vec<_>>();
    assert!(names.contains(&"bash"));
    assert!(names.contains(&"read_file"));
    assert!(names.contains(&"MultiEdit"));
    assert!(names.contains(&"WebFetch"));
    assert!(names.contains(&"WebSearch"));
    assert!(names.contains(&"TodoWrite"));
    assert!(names.contains(&"Skill"));
    assert!(names.contains(&"SkillDistill"));
    assert!(names.contains(&"SkillReview"));
    assert!(names.contains(&"Agent"));
    assert!(names.contains(&"ToolSearch"));
    assert!(names.contains(&"NotebookEdit"));
    assert!(names.contains(&"Sleep"));
    assert!(names.contains(&"SendUserMessage"));
    assert!(names.contains(&"Brief"));
    assert!(names.contains(&"SyntheticOutput"));
    assert!(names.contains(&"SpawnMultiAgent"));
    assert!(names.contains(&"Council"));
    // Unimplemented orchestration tools are intentionally not exposed to the
    // model: exposing them would advertise behavior the build cannot honor.
    assert!(!names.contains(&"ForkSubagent"));
    assert!(!names.contains(&"LoadAgentsDir"));
    assert!(!names.contains(&"VerificationAgent"));
    assert!(names.contains(&"EnterWorktree"));
    assert!(names.contains(&"ExitWorktree"));
    assert!(names.contains(&"ExitPlanModeV2"));
    assert!(names.contains(&"Workflow"));
    assert!(names.contains(&"WorkflowValidate"));
    assert!(names.contains(&"WorkflowLibrary"));
    assert!(names.contains(&"WorkflowRuns"));
    assert!(names.contains(&"WorkflowSkillProject"));
    assert!(names.contains(&"Config"));
    assert!(names.contains(&"EnterPlanMode"));
    assert!(names.contains(&"ExitPlanMode"));
    assert!(names.contains(&"StructuredOutput"));
    assert!(names.contains(&"CronRunDue"));
    assert!(names.contains(&"REPL"));
    assert!(names.contains(&"PowerShell"));
    assert!(names.contains(&"WorkerCreate"));
    assert!(names.contains(&"WorkerObserve"));
    assert!(names.contains(&"WorkerAwaitReady"));
    assert!(names.contains(&"WorkerSendPrompt"));
    assert!(names.contains(&"Monitor"));
    assert!(names.contains(&"SendMessage"));
    assert!(names.contains(&"ListAgents"));
    assert!(names.contains(&"PushNotification"));
    assert!(names.contains(&"ScheduleWakeup"));
    assert!(!names.contains(&"ListMcpResources"));
    assert!(!names.contains(&"ReadMcpResource"));
    assert!(!names.contains(&"McpAuth"));
    assert!(!names.contains(&"MCP"));
}

#[test]
fn multi_edit_is_registered_inline_with_the_expected_schema() {
    let spec = mvp_tool_specs()
        .iter()
        .find(|spec| spec.name == "MultiEdit")
        .expect("MultiEdit tool registered");
    assert_eq!(spec.required_permission, PermissionMode::WorkspaceWrite);
    assert_eq!(
        spec.input_schema,
        json!({
            "type": "object",
            "properties": {
                "path": { "type": "string" },
                "edits": {
                    "type": "array",
                    "minItems": 1,
                    "items": {
                        "type": "object",
                        "properties": {
                            "old_string": { "type": "string" },
                            "new_string": { "type": "string" },
                            "replace_all": { "type": "boolean" }
                        },
                        "required": ["old_string", "new_string"],
                        "additionalProperties": false
                    }
                }
            },
            "required": ["path", "edits"],
            "additionalProperties": false
        })
    );

    // Deferred since t-96186 (neither measured CLI offers it), and still found.
    let registry = crate::tests::builtin_registry_outside_cwd_windows();
    let advertised = registry
        .definitions(None)
        .into_iter()
        .map(|definition| definition.name)
        .collect::<BTreeSet<_>>();
    assert!(!advertised.contains("MultiEdit"));
    let found = registry.search("select:MultiEdit", 1, None, None);
    assert!(found.schemas.iter().any(|schema| schema.name == "MultiEdit"));
}

#[test]
fn legacy_mcp_tools_are_not_model_facing_builtin_tools() {
    let registry = crate::tests::builtin_registry_outside_cwd_windows();
    let legacy_names = ["ListMcpResources", "ReadMcpResource", "McpAuth", "MCP"];
    let advertised = registry
        .definitions(None)
        .into_iter()
        .map(|definition| definition.name)
        .collect::<BTreeSet<_>>();

    for name in legacy_names {
        assert!(
            !advertised.contains(name),
            "legacy MCP tool `{name}` must not be advertised; live MCP uses runtime tools"
        );
        assert!(
            registry.execute(name, &json!({})).is_err(),
            "legacy MCP tool `{name}` must not execute through the model-facing registry"
        );
        assert!(
            registry
                .normalize_allowed_tools(&[name.to_string()])
                .is_err(),
            "legacy MCP tool `{name}` must not be allow-listable without a runtime MCP wrapper"
        );
    }
}

#[test]
fn rejects_unknown_tool_names() {
    let error = run_tool("nope", &json!({})).expect_err("tool should be rejected");
    assert!(error.to_string().contains("unsupported tool"));
}

// ------------------------------------------------------------------
// Lane A — tool name canonicalization
// ------------------------------------------------------------------

#[test]
fn canonical_tool_name_maps_pascal_and_short_aliases_to_handlers() {
    use crate::canonical_tool_name;

    // File tools: PascalCase, short, and snake_case all collapse to the
    // single handler name used by `file_tools::dispatch`.
    assert_eq!(canonical_tool_name("Read"), "read_file");
    assert_eq!(canonical_tool_name("read"), "read_file");
    assert_eq!(canonical_tool_name("read_file"), "read_file");
    assert_eq!(canonical_tool_name("Write"), "write_file");
    assert_eq!(canonical_tool_name("write"), "write_file");
    assert_eq!(canonical_tool_name("write_file"), "write_file");
    assert_eq!(canonical_tool_name("Edit"), "edit_file");
    assert_eq!(canonical_tool_name("edit"), "edit_file");
    assert_eq!(canonical_tool_name("MultiEdit"), "MultiEdit");
    assert_eq!(canonical_tool_name("multi_edit"), "MultiEdit");
    assert_eq!(canonical_tool_name("Glob"), "glob_search");
    assert_eq!(canonical_tool_name("glob"), "glob_search");
    assert_eq!(canonical_tool_name("Grep"), "grep_search");
    assert_eq!(canonical_tool_name("grep"), "grep_search");

    // Bash is canonical as "bash"; PascalCase should round-trip.
    assert_eq!(canonical_tool_name("bash"), "bash");
    assert_eq!(canonical_tool_name("Bash"), "bash");

    // Already-PascalCase handlers stay put.
    assert_eq!(canonical_tool_name("TodoWrite"), "TodoWrite");
    assert_eq!(canonical_tool_name("WebFetch"), "WebFetch");
    assert_eq!(canonical_tool_name("NotebookEdit"), "NotebookEdit");

    // Snake_case mirror aliases resolve to their PascalCase handlers.
    assert_eq!(canonical_tool_name("todo_write"), "TodoWrite");
    assert_eq!(canonical_tool_name("web_fetch"), "WebFetch");
    assert_eq!(canonical_tool_name("notebook_edit"), "NotebookEdit");
}

#[test]
fn tool_registry_dispatch_accepts_read_aliases_for_same_handler() {
    use std::fs;

    let tmp = std::env::temp_dir().join(format!("lane-a-read-alias-{}.txt", std::process::id()));
    fs::write(&tmp, "hello world\n").expect("seed temp file");
    let path = tmp.to_string_lossy().to_string();

    let registry = crate::tests::builtin_registry_outside_cwd_windows();
    let input = json!({ "path": path });

    let via_pascal = registry
        .execute("Read", &input)
        .expect("PascalCase Read must dispatch");
    let via_short = registry
        .execute("read", &input)
        .expect("short-form `read` must dispatch");
    let via_snake = registry
        .execute("read_file", &input)
        .expect("snake_case read_file must dispatch");

    assert_eq!(
        via_pascal, via_snake,
        "Read and read_file should produce identical output"
    );
    assert_eq!(
        via_short, via_snake,
        "`read` and read_file should produce identical output"
    );
    assert!(via_snake.contains("hello world"));

    let _ = fs::remove_file(&tmp);
}

#[test]
fn tool_registry_dispatch_accepts_write_and_bash_aliases() {
    use std::fs;

    // This case runs a real `bash` command, which resolves `env::current_dir()`;
    // serialize it against the cwd-mutating tests (which all hold `env_lock`) so
    // a concurrent `set_current_dir` cannot invalidate the cwd mid-spawn.
    let _guard = env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let tmp = std::env::temp_dir().join(format!("lane-a-write-alias-{}.txt", std::process::id()));
    let path = tmp.to_string_lossy().to_string();

    let registry = GlobalToolRegistry::builtin();

    // PascalCase Write should hit the same handler as write_file.
    let _ = registry
        .execute(
            "Write",
            &json!({ "path": path.clone(), "content": "from-pascal\n" }),
        )
        .expect("PascalCase Write must dispatch");
    assert_eq!(
        fs::read_to_string(&tmp).expect("file written"),
        "from-pascal\n"
    );

    let _ = registry
        .execute(
            "write_file",
            &json!({ "path": path.clone(), "content": "from-snake\n" }),
        )
        .expect("snake_case write_file must dispatch");
    assert_eq!(
        fs::read_to_string(&tmp).expect("file rewritten"),
        "from-snake\n"
    );

    let _ = fs::remove_file(&tmp);

    // Bash vs bash: both must land on the single bash handler.
    let cwd = sandbox_disabled_cwd("bash-alias-cwd");
    let mut ctx = ToolContext::new();
    ctx.cwd = Some(cwd.clone());
    let registry = GlobalToolRegistry::builtin().with_context(ctx);
    let bash_input = json!({ "command": "echo lane-a-bash" });
    let via_pascal = registry
        .execute("Bash", &bash_input)
        .expect("PascalCase Bash must dispatch");
    let via_snake = registry
        .execute("bash", &bash_input)
        .expect("snake_case bash must dispatch");
    assert!(via_pascal.contains("lane-a-bash"));
    assert!(via_snake.contains("lane-a-bash"));
    let _ = fs::remove_dir_all(cwd);
}

#[test]
fn resolve_allowed_tools_accepts_pascal_case_alias_inputs() {
    let registry = crate::tests::builtin_registry_outside_cwd_windows();
    let allowed = registry
        .normalize_allowed_tools(&[
            "Read".to_string(),
            "Write".to_string(),
            "Bash".to_string(),
            "Grep".to_string(),
        ])
        .expect("PascalCase aliases must be allow-listable")
        .expect("allow-list should be populated");
    assert!(allowed.contains("read_file"));
    assert!(allowed.contains("write_file"));
    assert!(allowed.contains("bash"));
    assert!(allowed.contains("grep_search"));
}

#[test]
fn global_tool_registry_denies_blocked_tool_before_dispatch() {
    // given
    let policy = permission_policy_for_mode(PermissionMode::ReadOnly);
    let registry = crate::tests::builtin_registry_outside_cwd_windows().with_enforcer(PermissionEnforcer::new(policy));

    // when
    let error = registry
        .execute(
            "write_file",
            &json!({
                "path": "blocked.txt",
                "content": "blocked"
            }),
        )
        .expect_err("write tool should be denied before dispatch");

    // then
    assert!(error
        .to_string()
        .contains("requires workspace-write permission"));
}

#[test]
fn tool_gateway_records_builtin_success_metadata() {
    let tmp = temp_path("gateway-read-success.txt");
    fs::write(&tmp, "gateway ok\n").expect("seed temp file");
    let ctx = crate::tests::tool_context_outside_cwd_windows();

    let output = execute_tool(&ctx, "Read", &json!({ "path": tmp.display().to_string() }))
        .expect("read_file should succeed");

    assert!(output.contains("gateway ok"));
    let invocations = ctx.tool_invocations();
    assert_eq!(invocations.len(), 1);
    let invocation = &invocations[0];
    assert_eq!(invocation.request.requested_name, "Read");
    assert_eq!(invocation.request.tool_name, "read_file");
    assert_eq!(invocation.request.family, ToolFamily::File);
    assert!(matches!(
        invocation.policy_decision,
        ToolPolicyDecision::NotConfigured
    ));
    match &invocation.result {
        ToolInvocationResult::Succeeded { metadata } => {
            assert!(metadata.output_chars >= output.chars().count());
            assert_eq!(metadata.returned_chars, output.chars().count());
            assert!(!metadata.truncated);
        }
        other @ ToolInvocationResult::Failed { .. } => {
            panic!("expected successful invocation, got {other:?}")
        }
    }

    let _ = fs::remove_file(tmp);
}

#[test]
fn tool_gateway_records_permission_denials() {
    let policy = permission_policy_for_mode(PermissionMode::ReadOnly);
    let registry = crate::tests::builtin_registry_outside_cwd_windows().with_enforcer(PermissionEnforcer::new(policy));

    let error = registry
        .execute(
            "write_file",
            &json!({
                "path": "blocked.txt",
                "content": "blocked"
            }),
        )
        .expect_err("write tool should be denied");

    assert!(error.to_string().contains("permission denied"));
    let invocations = registry.context().tool_invocations();
    assert_eq!(invocations.len(), 1);
    let invocation = &invocations[0];
    assert_eq!(invocation.request.tool_name, "write_file");
    assert_eq!(invocation.request.family, ToolFamily::File);
    match &invocation.policy_decision {
        ToolPolicyDecision::Denied {
            check,
            active_mode,
            required_mode,
            reason,
        } => {
            assert_eq!(*check, ToolPolicyCheck::ToolPermission);
            assert_eq!(active_mode, "read-only");
            assert_eq!(required_mode, "workspace-write");
            assert!(reason.contains("requires workspace-write permission"));
        }
        other => panic!("expected denied policy decision, got {other:?}"),
    }
    assert!(matches!(
        &invocation.result,
        ToolInvocationResult::Failed { .. }
    ));
}

#[test]
fn tool_gateway_records_tool_toggle_denials() {
    let registry = crate::tests::builtin_registry_outside_cwd_windows()
        .with_disabled_tools(BTreeSet::from(["WebSearch".to_string()]));

    let error = registry
        .execute("WebSearch", &json!({ "query": "zo" }))
        .expect_err("disabled tool should be denied");

    assert!(error.to_string().contains("tool disabled"));
    let invocations = registry.context().tool_invocations();
    assert_eq!(invocations.len(), 1);
    let invocation = &invocations[0];
    assert_eq!(invocation.request.tool_name, "WebSearch");
    assert_eq!(invocation.request.family, ToolFamily::Web);
    assert!(matches!(
        invocation.policy_decision,
        ToolPolicyDecision::Denied {
            check: ToolPolicyCheck::ToolToggle,
            ..
        }
    ));
}

#[test]
fn tool_gateway_records_bash_web_and_workflow_families() {
    let _guard = env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let cwd = sandbox_disabled_cwd("gateway-families-cwd");
    let bash_ctx = ToolContext::new().with_cwd(cwd.clone());
    execute_tool(
        &bash_ctx,
        "bash",
        &json!({ "command": "printf gateway-bash" }),
    )
    .expect("bash should succeed");
    let bash_invocations = bash_ctx.tool_invocations();
    assert_eq!(bash_invocations.len(), 1);
    assert_eq!(bash_invocations[0].request.family, ToolFamily::Bash);
    assert!(matches!(
        bash_invocations[0].result,
        ToolInvocationResult::Succeeded { .. }
    ));
    let _ = fs::remove_dir_all(cwd);

    let web_ctx = ToolContext::new();
    let web_error = execute_tool(
        &web_ctx,
        "WebFetch",
        &json!({ "url": "not a url", "prompt": "summarize" }),
    )
    .expect_err("invalid URL should fail before network IO");
    assert!(web_error.to_string().contains("invalid input"));
    let web_invocations = web_ctx.tool_invocations();
    assert_eq!(web_invocations.len(), 1);
    assert_eq!(web_invocations[0].request.family, ToolFamily::Web);
    assert!(matches!(
        web_invocations[0].result,
        ToolInvocationResult::Failed { .. }
    ));

    let workflow_ctx = ToolContext::new();
    let workflow_error = execute_tool(
        &workflow_ctx,
        "Workflow",
        &json!({ "name": "gateway", "phases": [] }),
    )
    .expect_err("invalid workflow should fail validation");
    assert!(workflow_error.to_string().contains("at least one phase"));
    let workflow_invocations = workflow_ctx.tool_invocations();
    assert_eq!(workflow_invocations.len(), 1);
    assert_eq!(workflow_invocations[0].request.family, ToolFamily::Workflow);
    assert!(matches!(
        workflow_invocations[0].result,
        ToolInvocationResult::Failed { .. }
    ));
}

#[test]
fn permission_mode_from_plugin_rejects_invalid_inputs() {
    let unknown_permission =
        permission_mode_from_plugin("admin").expect_err("unknown plugin permission should fail");
    assert!(unknown_permission
        .to_string()
        .contains("unsupported plugin permission: admin"));

    let empty_permission =
        permission_mode_from_plugin("").expect_err("empty plugin permission should fail");
    assert!(empty_permission
        .to_string()
        .contains("unsupported plugin permission: "));
}

#[test]
fn runtime_tools_extend_registry_definitions_permissions_and_search() {
    let registry = crate::tests::builtin_registry_outside_cwd_windows()
        .with_runtime_tools(vec![crate::RuntimeToolDefinition {
            name: "mcp__demo__echo".to_string(),
            description: Some("Echo text from the demo MCP server".to_string()),
            input_schema: json!({
                "type": "object",
                "properties": { "text": { "type": "string" } },
                "additionalProperties": false
            }),
            required_permission: runtime::PermissionMode::ReadOnly,
        }])
        .expect("runtime tools should register");

    let allowed = registry
        .normalize_allowed_tools(&["mcp__demo__echo".to_string()])
        .expect("runtime tool should be allow-listable")
        .expect("allow-list should be populated");
    assert!(allowed.contains("mcp__demo__echo"));

    let definitions = registry.definitions(Some(&allowed));
    assert_eq!(definitions.len(), 1);
    assert_eq!(definitions[0].name, "mcp__demo__echo");

    let permissions = registry
        .permission_specs(Some(&allowed))
        .expect("runtime tool permissions should resolve");
    assert_eq!(
        permissions,
        vec![(
            "mcp__demo__echo".to_string(),
            runtime::PermissionMode::ReadOnly
        )]
    );

    let search = registry.search(
        "demo echo",
        5,
        Some(vec!["pending-server".to_string()]),
        Some(runtime::McpDegradedReport::new(
            vec!["demo".to_string()],
            vec![runtime::McpFailedServer {
                server_name: "pending-server".to_string(),
                phase: runtime::McpLifecyclePhase::ToolDiscovery,
                error: runtime::McpErrorSurface::new(
                    runtime::McpLifecyclePhase::ToolDiscovery,
                    Some("pending-server".to_string()),
                    "tool discovery failed",
                    BTreeMap::new(),
                    true,
                ),
            }],
            vec!["mcp__demo__echo".to_string()],
            vec!["mcp__demo__echo".to_string()],
        )),
    );
    let output = serde_json::to_value(search).expect("search output should serialize");
    assert_eq!(output["matches"][0], "mcp__demo__echo");
    assert_eq!(output["pending_mcp_servers"][0], "pending-server");
    assert_eq!(
        output["mcp_degraded"]["failed_servers"][0]["phase"],
        "tool_discovery"
    );
}

#[test]
fn normalize_allowed_tools_accepts_aliases_and_mixed_separators() {
    let registry = crate::tests::builtin_registry_outside_cwd_windows();

    let allowed = registry
        .normalize_allowed_tools(&["read, write   grep".to_string()])
        .expect("aliases should normalize")
        .expect("allow-list should be populated");

    assert_eq!(
        allowed,
        BTreeSet::from([
            "grep_search".to_string(),
            "read_file".to_string(),
            "write_file".to_string(),
        ])
    );
}

/// A core tool set is the list the `--allowed-tools` flag names for the same
/// edit shape, so a profile and the flag open one session; a full one leaves
/// the offer to the registry. `headless_core` is that core list for a run
/// nobody attends and the registry's offer for any other, and it is the only
/// value that asks which the run is.
#[test]
fn a_core_tool_set_is_the_list_the_allowed_tools_flag_names() {
    // Built before the lock is taken: the helper takes `env_lock` itself, and
    // std's mutex does not re-enter.
    let registry = crate::tests::builtin_registry_outside_cwd_windows();
    let flag = |list: &str| registry.normalize_allowed_tools(&[list.to_string()]).expect("the flag's names");
    let asked = std::cell::Cell::new(0_u32);
    let ask = |answer: bool| {
        let asked = &asked;
        move || {
            asked.set(asked.get() + 1);
            answer
        }
    };
    let (patcher, editor, plain, unattended, attended) = {
        let _guard = crate::tests::env_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let previous = std::env::var_os(api::MODEL_CONTEXT_WINDOWS_ENV);
        std::env::set_var(
            api::MODEL_CONTEXT_WINDOWS_ENV,
            r#"{"models":[
                {"ids":["acme-patcher-1"],"harness":{"edit_tool":"apply_patch","tool_set":"core"}},
                {"ids":["acme-editor-1"],"harness":{"tool_set":"core"}},
                {"ids":["acme-plain-1"],"harness":{"edit_tool":"apply_patch"}},
                {"ids":["acme-headless-1"],"harness":{"edit_tool":"apply_patch","tool_set":"headless_core"}}]}"#,
        );
        let sets = (
            crate::harness_tool_set("acme-patcher-1", ask(false)),
            crate::harness_tool_set("acme-editor-1", ask(false)),
            crate::harness_tool_set("acme-plain-1", ask(true)),
            crate::harness_tool_set("acme-headless-1", ask(true)),
            crate::harness_tool_set("acme-headless-1", ask(false)),
        );
        match previous {
            Some(value) => std::env::set_var(api::MODEL_CONTEXT_WINDOWS_ENV, value),
            None => std::env::remove_var(api::MODEL_CONTEXT_WINDOWS_ENV),
        }
        sets
    };
    assert_eq!(patcher, flag("bash,read_file,write_file,apply_patch"));
    assert_eq!(editor, flag("bash,read_file,write_file,edit_file"));
    assert_eq!(plain, None, "a full tool set leaves the offer to the registry");
    assert_eq!(unattended, flag("bash,read_file,write_file,apply_patch"), "headless_core holds a run nobody attends to the core list");
    assert_eq!(attended, None, "and leaves any other session to the registry");
    assert_eq!(asked.get(), 2, "only headless_core asks whether the run is one nobody attends");
}

/// A session reaches a tool it advertises and a deferred one behind its
/// `CapabilityInvoke`; under a list, exactly what the list names; a denied
/// tool, never. A background task is reached through the task tools only
/// while the session reaches both.
#[test]
fn a_session_reaches_what_it_advertises_and_the_deferred_tools_behind_its_door() {
    use runtime::task_registry::TaskReach;

    let open = crate::ToolOffer::default();
    assert!(open.reaches("Agent") && open.reaches("AskUserQuestion"), "advertised");
    assert!(open.reaches("MemoryWrite") && open.reaches("TaskOutput"), "deferred, behind CapabilityInvoke");
    assert_eq!(open.task_reach(), TaskReach::TaskTools);

    let door: BTreeSet<String> = ["CapabilityInvoke".to_string()].into();
    let shut = crate::ToolOffer::new(None, Some(&door));
    assert!(shut.reaches("Agent"), "an advertised tool needs no door");
    assert!(!shut.reaches("MemoryWrite") && !shut.reaches("TaskOutput"), "no door, no deferred tool");
    assert_eq!(shut.task_reach(), TaskReach::Completion);

    let core: BTreeSet<String> = ["bash", "read_file", "write_file", "apply_patch"].map(String::from).into();
    let listed = crate::ToolOffer::new(Some(&core), None);
    assert!(listed.reaches("bash") && listed.reaches("apply_patch"));
    for name in ["Agent", "AskUserQuestion", "Skill", "MemoryWrite", "CapabilityInvoke", "ToolSearch", "TaskOutput"] {
        assert!(!listed.reaches(name), "a list reaches only what it names: {name}");
    }
    assert_eq!(listed.task_reach(), TaskReach::Completion);

    assert!(open.reaches_delegation());
    let blocked: BTreeSet<String> = ["Agent", "CapabilityInvoke"].map(String::from).into();
    assert!(!crate::ToolOffer::new(None, Some(&blocked)).reaches_delegation());
    let explicit: BTreeSet<String> = ["Workflow".to_string()].into();
    assert!(crate::ToolOffer::new(Some(&explicit), Some(&blocked)).reaches_delegation());
    let legacy: BTreeSet<String> = ["Task".to_string()].into();
    assert!(!crate::ToolOffer::new(Some(&legacy), None).reaches_delegation());

    let no_spawn = core_types::tool_names::SPAWN_FAMILY_TOOLS.iter().map(|&name| name.to_string()).collect();
    let denied = crate::ToolOffer::new(None, Some(&no_spawn));
    assert!(!denied.reaches("Agent") && !denied.reaches("Workflow"), "denied, never reached");
    assert!(denied.reaches("AskUserQuestion") && denied.reaches("MemoryWrite"), "the rest as before");
}

#[test]
fn normalize_shell_command_collapses_whitespace_before_lowercasing() {
    assert_eq!(
        normalize_shell_command("  cargo   test   --workspace \n --all-targets "),
        "cargo test --workspace --all-targets"
    );
}

#[test]
fn builtin_registry_hides_lsp_from_public_surface_without_registered_servers() {
    let registry = crate::tests::builtin_registry_outside_cwd_windows();

    let definitions = registry.definitions(None);
    assert!(!definitions
        .iter()
        .any(|definition| definition.name == "LSP"));

    let search = registry.search("lsp", 5, None, None);
    assert!(!search.matches.iter().any(|entry| entry == "LSP"));
}

#[test]
fn builtin_registry_exposes_lsp_when_server_is_registered() {
    let context = crate::tests::tool_context_outside_cwd_windows();
    context.lsp.register(
        "rust",
        runtime::lsp_client::LspServerStatus::Connected,
        None,
        vec!["hover".into()],
    );
    let registry = crate::tests::builtin_registry_outside_cwd_windows().with_context(context);

    let definitions = registry.definitions(None);
    assert!(definitions
        .iter()
        .any(|definition| definition.name == "LSP"));

    let search = registry.search("lsp", 5, None, None);
    assert!(search.matches.iter().any(|entry| entry == "LSP"));
}

#[test]
fn pending_tools_preserve_multiple_streaming_tool_calls_by_index() {
    let mut events = Vec::new();
    let mut pending_tools = BTreeMap::new();

    push_output_block(
        OutputContentBlock::ToolUse {
            id: "tool-1".to_string(),
            name: "read_file".to_string(),
            input: json!({}),
        },
        1,
        &mut events,
        &mut pending_tools,
        true,
    );
    push_output_block(
        OutputContentBlock::ToolUse {
            id: "tool-2".to_string(),
            name: "grep_search".to_string(),
            input: json!({}),
        },
        2,
        &mut events,
        &mut pending_tools,
        true,
    );

    pending_tools
        .get_mut(&1)
        .expect("first tool pending")
        .2
        .push_str("{\"path\":\"src/main.rs\"}");
    pending_tools
        .get_mut(&2)
        .expect("second tool pending")
        .2
        .push_str("{\"pattern\":\"TODO\"}");

    assert_eq!(
        pending_tools.remove(&1),
        Some((
            "tool-1".to_string(),
            "read_file".to_string(),
            "{\"path\":\"src/main.rs\"}".to_string(),
        ))
    );
    assert_eq!(
        pending_tools.remove(&2),
        Some((
            "tool-2".to_string(),
            "grep_search".to_string(),
            "{\"pattern\":\"TODO\"}".to_string(),
        ))
    );
}

#[test]
fn tool_search_supports_keyword_and_select_queries() {
    let keyword = run_tool(
        "ToolSearch",
        &json!({"query": "web current", "max_results": 3}),
    )
    .expect("ToolSearch should succeed");
    let keyword_output: serde_json::Value = serde_json::from_str(&keyword).expect("valid json");
    let matches = keyword_output["matches"].as_array().expect("matches");
    assert!(matches.iter().any(|value| value == "WebSearch"));

    let selected = run_tool("ToolSearch", &json!({"query": "select:Agent,Skill"}))
        .expect("ToolSearch should succeed");
    let selected_output: serde_json::Value = serde_json::from_str(&selected).expect("valid json");
    assert_eq!(selected_output["matches"][0], "Agent");
    assert_eq!(selected_output["matches"][1], "Skill");

    let aliased = run_tool("ToolSearch", &json!({"query": "AgentTool"}))
        .expect("ToolSearch should support tool aliases");
    let aliased_output: serde_json::Value = serde_json::from_str(&aliased).expect("valid json");
    assert_eq!(aliased_output["matches"][0], "Agent");
    assert_eq!(aliased_output["normalized_query"], "agent");

    let selected_with_alias = run_tool("ToolSearch", &json!({"query": "select:AgentTool,Skill"}))
        .expect("ToolSearch alias select should succeed");
    let selected_with_alias_output: serde_json::Value =
        serde_json::from_str(&selected_with_alias).expect("valid json");
    assert_eq!(selected_with_alias_output["matches"][0], "Agent");
    assert_eq!(selected_with_alias_output["matches"][1], "Skill");
}

#[test]
fn tool_search_respects_disabled_tools_from_context() {
    let ctx = crate::tests::tool_context_outside_cwd_windows();
    ctx.set_disabled_tools(BTreeSet::from(["WebSearch".to_string()]));

    let result = execute_tool(
        &ctx,
        "ToolSearch",
        &json!({"query": "select:WebSearch,read_file", "max_results": 5}),
    )
    .expect("ToolSearch should succeed");
    let output: serde_json::Value = serde_json::from_str(&result).expect("valid json");
    let matches = output["matches"].as_array().expect("matches");
    assert!(!matches.iter().any(|value| value == "WebSearch"));
    assert!(matches.iter().any(|value| value == core_types::tool_names::CoreTool::Read.wire()));
}

#[test]
fn task_creation_tools_are_not_exposed_and_specs_are_honest() {
    let specs = mvp_tool_specs();

    // Creation tools must not be advertised to the model: no runner drives
    // a created task past `Created`, so exposing them invites hang-over.
    let names: Vec<_> = specs.iter().map(|spec| spec.name).collect();
    assert!(!names.contains(&"TaskCreate"));
    assert!(!names.contains(&"RunTaskPacket"));

    // Read/manage tools stay exposed.
    assert!(names.contains(&"TaskGet"));
    assert!(names.contains(&"TaskList"));

    // Even though they are hidden, the spec descriptions must no longer
    // claim subprocess execution that the build cannot honor.
    let task_specs = crate::task_tools::tool_specs_for_test();
    for spec in &task_specs {
        if matches!(spec.name, "TaskCreate" | "RunTaskPacket") {
            assert!(
                !spec.description.to_lowercase().contains("subprocess"),
                "{} still claims subprocess execution",
                spec.name
            );
            assert!(
                spec.description.contains("not yet wired"),
                "{} should disclose that execution is not wired",
                spec.name
            );
        }
    }
}

/// `PushNotification` is deferred like `ListAgents` (the wire is full and the
/// name says what it does), but a blind call by name still runs — and with no
/// surface behind the registry the receipt says so rather than failing.
#[test]
fn push_notification_is_deferred_and_still_answers_by_name() {
    let registry = crate::tests::builtin_registry_outside_cwd_windows();
    let advertised: std::collections::BTreeSet<String> = registry
        .definitions(None)
        .into_iter()
        .map(|definition| definition.name)
        .collect();
    assert!(!advertised.contains("PushNotification"), "the wire is full; it stays deferred");
    let found = registry.search("select:PushNotification", 3, None, None);
    assert!(found.schemas.iter().any(|schema| schema.name == "PushNotification"));
    let receipt = registry
        .execute(
            "PushNotification",
            &serde_json::json!({"message": "ready for review", "status": "proactive"}),
        )
        .expect("a deferred tool still runs by name");
    assert!(receipt.contains("skipped: nowhere"), "{receipt}");
}

/// The wire seat this tool would take, measured the way the harness budget
/// measures every schema (`PromptInput`: the serialized definition,
/// `chars/4 + 1`). The design table (`docs/design/zo-push-notification.md` §3) allows
/// a schema of at most 60 tokens to sit on the wire; anything larger is
/// deferred like `ListAgents`. The number is printed so a re-measure is one
/// `--nocapture` away, and pinned from above so the description cannot
/// quietly grow into a second `Agent`.
#[test]
fn push_notification_schema_is_measured_and_deferred() {
    const WIRE_SEAT_TOKENS: u64 = 60;
    const CEILING_TOKENS: u64 = 200;
    let definition = crate::tests::builtin_registry_outside_cwd_windows()
        .definitions(Some(&std::iter::once("PushNotification".to_string()).collect()))
        .into_iter()
        .find(|definition| definition.name == "PushNotification")
        .expect("the definition resolves when named");
    let json = serde_json::to_string(&serde_json::json!({
        "name": definition.name,
        "description": definition.description,
        "input_schema": definition.input_schema,
    }))
    .expect("serializable");
    let chars = json.chars().count();
    let est_tokens = (chars / 4 + 1) as u64;
    eprintln!("PushNotification schema: {chars} chars ≈ {est_tokens} tokens (chars/4 + 1)");
    let manifest = crate::deferred_tool_manifest_section(crate::ToolReach::everywhere());
    let manifest_line = ", PushNotification";
    assert!(manifest.contains(manifest_line), "the manifest names the deferred tool");
    eprintln!(
        "deferred manifest: {} chars with the name, {} without ({} chars ≈ {} tokens for the line)",
        manifest.chars().count(),
        manifest.chars().count() - manifest_line.chars().count(),
        manifest_line.chars().count(),
        manifest_line.chars().count() / 4 + 1,
    );
    assert!(
        est_tokens > WIRE_SEAT_TOKENS,
        "the schema now fits a {WIRE_SEAT_TOKENS}-token wire seat ({est_tokens}); \
         the deferral in `DEFERRED_TOOL_NAMES_EXTRA` deserves a second look"
    );
    assert!(
        est_tokens <= CEILING_TOKENS,
        "the schema grew to {est_tokens} tokens — past the {CEILING_TOKENS} a deferred \
         lookup should cost"
    );
}

/// The agent tool seat's door (t-6040) sits behind `ToolSearch` like
/// `PushNotification`: off the wire, named in the manifest with its hook,
/// still run by name — and, with no switch set, it runs to a verdict that
/// says `off` without touching the network.
#[test]
fn jev_is_deferred_still_answers_by_name_and_is_off_until_a_person_says_so() {
    // A config home with no `smart.agentTool`: the seat reads `off`, so the
    // call below sends nothing whatever this machine's own settings say.
    let home = tempfile::tempdir().expect("a config home");
    let _env = super::EnvGuard::set(core_types::paths::ZO_CONFIG_HOME_ENV, &home.path().to_string_lossy())
        .set_also("ZO_HOME", home.path())
        .set_also("HOME", home.path());
    let registry = GlobalToolRegistry::builtin();
    let advertised: std::collections::BTreeSet<String> =
        registry.definitions(None).into_iter().map(|definition| definition.name).collect();
    assert!(!advertised.contains("Jev"), "the wire is full; it stays deferred");
    let manifest = crate::deferred_tool_manifest_section(crate::ToolReach::everywhere());
    assert!(manifest.contains("Jev (typed judge)"), "{manifest}");
    let found = registry.search("select:Jev", 3, None, None);
    assert!(found.schemas.iter().any(|schema| schema.name == "Jev"));

    let refused = registry
        .execute("Jev", &serde_json::json!({"shape": "choose", "question": "which?", "options": ["only"]}))
        .expect_err("one option is not a choice");
    assert!(matches!(refused, super::ToolError::InvalidInput(ref why) if why == "choose needs at least two options"), "{refused:?}");

    let receipt = registry
        .execute("Jev", &serde_json::json!({"shape": "ask", "question": "Is the sky blue?", "context": "It is noon."}))
        .expect("a deferred tool still runs by name");
    let receipt: serde_json::Value = serde_json::from_str(&receipt).expect("a JSON verdict");
    assert_eq!(receipt["outcome"], "off");
    assert_eq!(receipt["routeUse"], "off");
    assert_eq!(receipt.get("answer"), None);
    assert_eq!(receipt["requests"], 0);
}

/// The wire seat `Jev` would take, measured the way the harness budget
/// measures every schema, and pinned from above — the number is printed so a
/// re-measure is one `--nocapture` away.
#[test]
fn jev_schema_is_measured_and_deferred() {
    const WIRE_SEAT_TOKENS: u64 = 60;
    const CEILING_TOKENS: u64 = 260;
    let definition = crate::tests::builtin_registry_outside_cwd_windows()
        .definitions(Some(&std::iter::once("Jev".to_string()).collect()))
        .into_iter()
        .find(|definition| definition.name == "Jev")
        .expect("the definition resolves when named");
    let json = serde_json::to_string(&serde_json::json!({
        "name": definition.name,
        "description": definition.description,
        "input_schema": definition.input_schema,
    }))
    .expect("serializable");
    let chars = json.chars().count();
    let est_tokens = (chars / 4 + 1) as u64;
    eprintln!("Jev schema: {chars} chars ≈ {est_tokens} tokens (chars/4 + 1)");
    assert!(
        est_tokens > WIRE_SEAT_TOKENS,
        "the schema now fits a {WIRE_SEAT_TOKENS}-token wire seat ({est_tokens}); the deferral deserves a second look"
    );
    assert!(est_tokens <= CEILING_TOKENS, "the schema grew to {est_tokens} tokens — past the {CEILING_TOKENS} a deferred lookup should cost");
}

/// A `ToolSearch` answer that names `Computer` while the window's work browser
/// is installed opens with one line saying where web pages go (t-74223): the
/// incident session searched "browser playwright computer", read a 19,822-
/// character answer with the work browser in one sentence of it, and drove a
/// separate browser for 45 minutes. The line lives in the tool result, so
/// nothing is added to the system prompt or a schema.
#[test]
fn tool_search_leads_a_computer_answer_with_the_work_browser_when_its_shim_is_installed() {
    let found = GlobalToolRegistry::builtin()
        .with_tool_reach(crate::ToolReach::everywhere())
        .search_with_work_browser("select:Computer", 3, None, None, || true);
    assert_eq!(found.matches, ["Computer"]);
    let text = serde_json::to_string_pretty(&found).expect("serializable");
    let first = text.lines().nth(1).expect("a first field");
    for words in ["work browser", "signed-in", "recipe_list", "recipe_run", "zerocode-browser open", "fill", "batch", "walk"] {
        assert!(first.contains(words), "the first line names {words:?}: {first}");
    }
}

/// Without the installed shim the answer is today's, byte for byte.
#[test]
fn tool_search_answer_is_unchanged_without_the_work_browser() {
    let found = GlobalToolRegistry::builtin()
        .with_tool_reach(crate::ToolReach::everywhere())
        .search_with_work_browser("select:Computer", 3, None, None, || false);
    assert_eq!(found.matches, ["Computer"]);
    assert_eq!(serde_json::to_string_pretty(&found).expect("serializable"), todays_tool_search_answer(&found));
}

/// With the shim installed, an answer that does not name `Computer` carries
/// no line.
#[test]
fn tool_search_answer_without_computer_carries_no_work_browser_line() {
    let found = GlobalToolRegistry::builtin().search_with_work_browser("select:Jev", 3, None, None, || true);
    assert_eq!(found.matches, ["Jev"]);
    assert_eq!(serde_json::to_string_pretty(&found).expect("serializable"), todays_tool_search_answer(&found));
}

/// A process with no `zerocode-computer` on its `PATH` — a terminal outside a
/// ZeroCode pane, a container, a CI runner — cannot run `Computer`, so it is
/// not offered there: not in the deferred-tool line, not found by `ToolSearch`,
/// not a "did you mean". It still resolves by name (a call meets the tool's
/// own "not on PATH" refusal, and history that holds its calls stays valid),
/// and `Artifact`, which publishes into zo's home without its shim, stays
/// offered. A benchmark run on 2026-11-13 found `Computer` through
/// `ToolSearch` and was refused five times in a row.
#[test]
fn computer_is_offered_only_where_its_road_is() {
    let nowhere = crate::ToolReach::from_search_path(std::ffi::OsStr::new(""), false);
    let everywhere = crate::ToolReach::everywhere();
    assert_ne!(nowhere, everywhere);

    let without = crate::deferred_tool_manifest_section(nowhere);
    let with = crate::deferred_tool_manifest_section(everywhere);
    assert!(with.contains("Computer (Web, desktop apps, OCR.)"), "{with}");
    assert!(!without.contains("Computer"), "{without}");
    assert!(without.contains("Artifact (") && with.contains("Artifact ("), "{without}");
    assert_eq!(
        with.chars().count() - without.chars().count(),
        ", Computer (Web, desktop apps, OCR.)".chars().count(),
        "the two lines differ by that one entry"
    );

    let offered_by = |reach| GlobalToolRegistry::builtin().with_tool_reach(reach);
    assert!(offered_by(nowhere).search("select:Computer", 3, None, None).matches.is_empty());
    for query in ["OCR", "desktop apps", "screenshot click"] {
        let found = offered_by(nowhere).search(query, 10, None, None);
        assert!(!found.matches.iter().any(|name| name == "Computer"), "{query}: {:?}", found.matches);
    }
    assert_eq!(
        offered_by(everywhere).search_with_work_browser("select:Computer", 3, None, None, || false).matches,
        ["Computer"]
    );
    assert_eq!(offered_by(nowhere).search("select:Artifact", 3, None, None).matches, ["Artifact"]);

    assert!(offered_by(nowhere).resolvable_tool_names().contains("Computer"), "a call by name still resolves");

    let typo = |reach| {
        offered_by(reach)
            .execute("Compter", &serde_json::json!({}))
            .expect_err("no such tool")
            .to_string()
    };
    assert!(!typo(nowhere).contains("Computer"), "{}", typo(nowhere));
    assert!(typo(everywhere).contains("did you mean `Computer`"), "{}", typo(everywhere));
}

/// A tool the session's rules refuse every call of is not offered: not in the
/// deferred line, not by `ToolSearch`, not as a "did you mean" — while a call
/// by name still resolves (it meets the session's refusal, as it always did),
/// and a deny with a subject (`WebFetch(…)`) leaves its tool offered. A
/// benchmark run on 2026-11-14 found `WebSearch` through `ToolSearch` and was
/// refused five times by its own deny rule.
#[test]
fn a_tool_denied_outright_is_not_offered() {
    let rules = runtime::RuntimePermissionRuleConfig::new(
        Vec::new(),
        vec!["WebSearch".to_string(), "WebFetch(https://docs.rs/*)".to_string()],
        Vec::new(),
    );
    let policy = runtime::PermissionPolicy::new(runtime::PermissionMode::DangerFullAccess).with_permission_rules(&rules);
    let reach = crate::ToolReach::everywhere();

    let open = crate::deferred_tool_manifest_section_for(reach, None);
    let denied = crate::deferred_tool_manifest_section_for(reach, Some(&policy));
    assert_eq!(open, crate::deferred_tool_manifest_section(reach), "no rules, the line as before");
    assert!(open.contains("WebSearch"), "{open}");
    assert!(!denied.contains("WebSearch"), "{denied}");
    assert!(denied.contains("WebFetch"), "a deny with a subject leaves the tool offered: {denied}");

    let registry = || GlobalToolRegistry::builtin().with_tool_reach(reach);
    let withheld = || registry().with_denied_outright(policy.clone());
    assert_eq!(registry().search("select:WebSearch", 3, None, None).matches, ["WebSearch"]);
    assert!(withheld().search("select:WebSearch", 3, None, None).matches.is_empty());
    for query in ["web search", "search the web", "WebSearch"] {
        let found = withheld().search(query, 10, None, None);
        assert!(!found.matches.iter().any(|name| name == "WebSearch"), "{query}: {:?}", found.matches);
    }
    assert_eq!(withheld().search("select:WebFetch", 3, None, None).matches, ["WebFetch"]);
    assert!(withheld().resolvable_tool_names().contains("WebSearch"), "a call by name still resolves");

    let typo = |registry: GlobalToolRegistry| {
        registry
            .execute("WebSerch", &serde_json::json!({}))
            .expect_err("no such tool")
            .to_string()
    };
    assert!(typo(registry()).contains("did you mean `WebSearch`"), "{}", typo(registry()));
    assert!(!typo(withheld()).contains("WebSearch"), "{}", typo(withheld()));
}

/// The reach is read through the `Computer` tool's own lookup: a search path
/// that holds the shim reaches it, the same path without it does not.
#[cfg(unix)]
#[test]
fn the_reach_is_the_computer_tools_own_lookup() {
    use std::os::unix::fs::PermissionsExt as _;

    let shims = tempfile::tempdir().expect("a folder");
    let path = std::env::join_paths([shims.path()]).expect("a search path");
    let nowhere = crate::ToolReach::from_search_path(std::ffi::OsStr::new(""), false);
    assert_eq!(crate::ToolReach::from_search_path(&path, false), nowhere);
    let shim = shims.path().join(crate::COMPUTER_SHIM);
    std::fs::write(&shim, "#!/bin/sh\nexit 0\n").expect("a shim");
    std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).expect("runnable");
    assert_eq!(crate::ToolReach::from_search_path(&path, false), crate::ToolReach::everywhere());
}

/// The answer as it read before t-74223: these fields, in this order.
fn todays_tool_search_answer(found: &crate::ToolSearchOutput) -> String {
    #[derive(serde::Serialize)]
    struct Today {
        matches: Vec<String>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        schemas: Vec<api::ToolDefinition>,
        query: String,
        normalized_query: String,
        total_deferred_tools: usize,
        pending_mcp_servers: Option<Vec<String>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        mcp_degraded: Option<runtime::McpDegradedReport>,
    }
    serde_json::to_string_pretty(&Today {
        matches: found.matches.clone(),
        schemas: found.schemas.clone(),
        query: found.query.clone(),
        normalized_query: found.normalized_query.clone(),
        total_deferred_tools: found.total_deferred_tools,
        pending_mcp_servers: found.pending_mcp_servers.clone(),
        mcp_degraded: found.mcp_degraded.clone(),
    })
    .expect("serializable")
}
