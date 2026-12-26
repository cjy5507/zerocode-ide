use std::collections::BTreeSet;

use runtime::{
    permission_enforcer::PermissionEnforcer, ConversationRuntime, PermissionMode, PermissionPolicy,
    RuntimeFeatureConfig, Session, ToolError as RuntimeToolError, ToolExecutionResult, ToolExecutor,
};
use serde_json::json;

use super::super::ToolContext;
use super::custom::CustomAgent;
use super::manifest::{record_current_tool, record_tool_finished};
use super::provider_client::ProviderRuntimeClient;
use super::{agent_permission_policy, allowed_tools_for_subagent, AgentJob, DEFAULT_AGENT_MODEL};

pub(crate) struct SubagentToolExecutor {
    allowed_tools: BTreeSet<String>,
    enforcer: Option<PermissionEnforcer>,
    pub(super) context: ToolContext,
    /// Dropped with the executor, which is where a helper ends on every road.
    /// Nobody else owns the commands its registry moved to the background.
    _moved_bash: runtime::task_registry::MovedBashGuard,
    /// Manifest path to stamp with the live `currentTool` on each call, so the
    /// parent sidebar shows what this agent is doing right now. `None` for
    /// non-persisted executors (tests).
    manifest_path: Option<std::path::PathBuf>,
    /// Parent-session MCP passthrough: calls to its advertised tools route
    /// back through the parent session's MCP runtime instead of the builtin
    /// dispatcher (which has no MCP families). `None` for non-MCP sessions.
    mcp_passthrough: Option<crate::registry::McpPassthrough>,
}

impl SubagentToolExecutor {
    pub(crate) fn new(allowed_tools: BTreeSet<String>) -> Self {
        let context = ToolContext::new();
        context.tasks.set_reach(runtime::task_registry::TaskReach::Files);
        Self {
            allowed_tools,
            enforcer: None,
            _moved_bash: context.tasks.moved_bash_guard(),
            context,
            manifest_path: None,
            mcp_passthrough: None,
        }
    }

    /// Route calls to the parent session's MCP tools through this passthrough
    /// (see the field docs). Builder-style, mirroring `with_manifest_path`.
    pub(crate) fn with_mcp_passthrough(
        mut self,
        passthrough: Option<crate::registry::McpPassthrough>,
    ) -> Self {
        let passthrough = passthrough.map(|passthrough| {
            passthrough.filtered_to_allowed(&self.allowed_tools)
        });
        if let Some(passthrough) = passthrough.as_ref() {
            self.context.install_mcp_passthrough(passthrough.clone());
        }
        self.mcp_passthrough = passthrough;
        self
    }

    pub(crate) fn with_enforcer(mut self, enforcer: PermissionEnforcer) -> Self {
        self.enforcer = Some(enforcer);
        self
    }

    pub(crate) fn with_manifest_path(mut self, path: std::path::PathBuf) -> Self {
        self.manifest_path = Some(path);
        self
    }

    /// Inherit the foreground TUI session that owns this sub-agent. Nested
    /// delegation tools stamp their manifests/progress from this context; leave
    /// it unset for legacy/headless agents whose parent manifest is unstamped.
    pub(crate) fn with_parent_session_id(self, session_id: Option<&str>) -> Self {
        if let Some(session_id) = session_id {
            self.context.set_session_id(session_id);
        }
        self
    }

    /// Inherit the parent session's agent registry (t-2511), so this agent's
    /// nested spawns, stamps and lookups read and write the SESSION's store
    /// rather than one re-derived from the process cwd. `None` — a bare test
    /// harness — leaves the context on the documented cwd fallback.
    pub(crate) fn with_registry(
        self,
        registry: Option<std::sync::Arc<super::AgentRegistry>>,
    ) -> Self {
        if let Some(registry) = registry {
            self.context.install_registry(registry);
        }
        self
    }

    /// Keep to what the parent handed this agent: a tool turned off there is off
    /// here, and this agent's own helpers are handed the same.
    pub(crate) fn with_handed_on(mut self, handed_on: crate::HandedOn) -> Self {
        self.context = self.context.with_handed_on(handed_on);
        self
    }

    /// Inherit the resolved model this sub-agent is actually running on. Nested
    /// delegation tools read this through `spawn_parent_model()` so their model
    /// selection stays in the same provider/model context unless explicitly
    /// overridden by the nested tool input.
    ///
    /// With it goes where this sub-agent's own client is built to send, read
    /// now as that client is built now (`build_provider_client_for_agent`):
    /// the fold of this agent's over-cap tool output asks the fast model of
    /// that provider, and keeps asking it though the catalog file is edited
    /// while the agent runs.
    pub(crate) fn with_parent_model(self, model: Option<&str>) -> Self {
        if let Some(model) = non_empty_model(model) {
            self.context.set_active_model(model);
            self.context
                .hold_active_model_home(model, crate::model_home::of_the_session(model));
        }
        self
    }

    /// Mark this agent's model as explicitly chosen (see
    /// [`crate::ToolContext::active_model_pinned`]) so its own nested spawns
    /// inherit it instead of smart-routing onto a different model.
    pub(crate) fn with_parent_model_pinned(self, pinned: bool) -> Self {
        self.context.set_active_model_pinned(pinned);
        self
    }

    /// Set this agent's write-lease owner id (track 4-2), so its `write_file` /
    /// `edit_file` calls take a per-path lease distinguishable from sibling
    /// agents. See [`ToolContext::with_lease_owner`].
    pub(crate) fn with_lease_owner(mut self, owner: String) -> Self {
        self.context = self.context.with_lease_owner(owner);
        self
    }

    /// Keep this helper's plan with its own conversation, `session_id`, rather
    /// than with the parent session its context is stamped with (t-68408).
    pub(crate) fn with_plan_owner(mut self, session_id: &str) -> Self {
        self.context = self.context.with_plan_owner(session_id);
        self
    }

    /// Record WHO this executor runs tools for, so a tool addressing the parent
    /// conversation (`SendMessage(to: "main")`) can authorize and attribute the
    /// caller. See [`ToolContext::with_subagent_identity`].
    pub(crate) fn with_subagent_identity(mut self, agent_id: String, name: String) -> Self {
        self.context = self.context.with_subagent_identity(agent_id, name);
        self
    }

    /// Pin the working directory for this agent's tools *and* confine shell git
    /// operations to it (worktree isolation): `bash` runs there, relative file
    /// paths resolve against it, and `git -C` / `--git-dir` / `GIT_DIR=` cannot
    /// redirect into the shared checkout. See
    /// [`ToolContext::with_worktree_confinement`].
    pub(crate) fn with_worktree_confinement(mut self, cwd: std::path::PathBuf) -> Self {
        self.context = self.context.with_worktree_confinement(cwd);
        self
    }

    /// Release every write lease this agent holds (track 4-2), so its edited
    /// paths free up for the next sequential agent without waiting out the TTL.
    /// A no-op unless the context carries a lease owner (guard opt-in enabled);
    /// the lease store is resolved from the agent's cwd, falling back to the
    /// process cwd when unpinned — the same resolution the acquire path uses.
    pub(crate) fn release_write_leases(&self) {
        let Some(owner) = self.context.lease_owner.as_deref() else {
            return;
        };
        let cwd = self
            .context
            .cwd
            .clone()
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| std::path::PathBuf::from("."));
        crate::release_write_leases(owner, &cwd);
    }
}

impl ToolExecutor for SubagentToolExecutor {
    fn execution_cwd(&self) -> Option<&std::path::Path> {
        self.context.cwd.as_deref()
    }

    fn workspace_root(&self) -> Option<&std::path::Path> {
        self.context.workspace_root.as_deref().or(self.context.cwd.as_deref())
    }

    fn live_permission_mode(&self) -> Option<std::sync::Arc<std::sync::Mutex<Option<runtime::PermissionMode>>>> {
        Some(std::sync::Arc::clone(&self.context.session_permission_mode))
    }

    fn begin_user_turn(&mut self) {
        self.context.begin_skill_turn();
    }

    fn skill_effort(&self) -> Option<api::EffortLevel> {
        self.context.skill_effort()
    }

    fn background_commands(&self) -> Option<String> {
        self.context.background_commands()
    }

    fn execute(&mut self, tool_name: &str, input: &str) -> Result<String, RuntimeToolError> {
        self.execute_result(tool_name, input).map(|result| result.text)
    }

    fn execute_result(&mut self, tool_name: &str, input: &str) -> Result<ToolExecutionResult, RuntimeToolError> {
        // Same contract as the main executor: unwrap the indirection first and
        // re-enter, so the sub-agent's own allow-list is checked against the
        // INNER tool. Skipping this would hand a sub-agent every tool its
        // parent registered — `CapabilityInvoke` must never be a way past the
        // per-agent allow-list.
        if tool_name == crate::capability::CAPABILITY_INVOKE {
            let value = core_types::tool_input::parse_tool_arguments(input).map_err(|error| {
                RuntimeToolError::new(format!("invalid tool input JSON: {error}"))
            })?;
            let call = crate::capability::unwrap_capability_invoke(&value)
                .map_err(RuntimeToolError::new)?;
            return self.execute_result(&call.name, &call.input);
        }
        // Accept PascalCase aliases on the sub-agent boundary as well; the
        // allow-list stores canonical handler names, so resolve first.
        let canonical = crate::canonical_tool_name(tool_name);
        if !self.allowed_tools.contains(canonical.as_str()) {
            let hint = if crate::is_hidden_legacy_alias(canonical.as_str())
                && self.allowed_tools.contains("send_to_user")
            {
                "; use `send_to_user` instead"
            } else {
                ""
            };
            return Err(RuntimeToolError::new(format!(
                "tool `{tool_name}` is not enabled for this sub-agent{hint}"
            )));
        }
        let value = core_types::tool_input::parse_tool_arguments(input)
            .map_err(|error| RuntimeToolError::new(format!("invalid tool input JSON: {error}")))?;
        // Stamp only after input validation, then clear on both the success and
        // error return paths. `currentTool` is a live state, not a last-tool
        // label; leaving it set made completed calls look permanently active.
        if let Some(path) = self.manifest_path.as_ref() {
            record_current_tool(path, &canonical, input);
        }
        // Parent-session MCP tools are installed into this executor's
        // ToolContext. Let the one dispatch route them so permission, audit,
        // truncation, and artifact handling stay identical to builtins.
        let result = crate::dispatch::execute_tool_result_with_context(
            &self.context,
            self.enforcer.as_ref(),
            canonical.as_str(),
            &value,
        );
        if let Some(path) = self.manifest_path.as_ref() {
            record_tool_finished(path);
        }
        result.map_err(RuntimeToolError::from)
    }
}

pub(super) fn subagent_hook_context(
    job: &AgentJob,
    status: &str,
    result: Option<&str>,
    error: Option<&str>,
) -> serde_json::Value {
    json!({
        "status": status,
        "agent": {
            "id": &job.manifest.agent_id,
            "name": &job.manifest.name,
            "label": &job.manifest.label,
            "description": &job.manifest.description,
            "subagent_type": &job.manifest.subagent_type,
            "model": &job.manifest.model,
            "cwd": job.cwd.as_ref().map(|cwd| cwd.display().to_string()),
        },
        "result": result,
        "error": error,
    })
}

fn non_empty_model(model: Option<&str>) -> Option<&str> {
    model.filter(|model| !model.trim().is_empty())
}

fn subagent_parent_model(job: &AgentJob) -> Option<&str> {
    non_empty_model(job.manifest.model.as_deref())
        .or_else(|| non_empty_model(job.manifest.resolved_model.as_deref()))
}

/// This agent's model counts as an explicit pin for its own nested spawns when
/// it was NOT smart-routed (no `routeSource` on the manifest) and a model is
/// actually recorded — i.e. a member-level explicit `model` field, so the
/// chosen model cascades to nested delegation instead of being re-routed one
/// level deeper. Routed members (`routeSource` present) keep dynamic routing
/// for their children. A foreground `/model` pin is NOT one of these cases:
/// it binds the main turn only, so its spawns are routed and therefore carry a
/// `routeSource`. Derived, not persisted: no new manifest field or input
/// plumbing.
fn subagent_model_pinned(job: &AgentJob) -> bool {
    job.manifest.is_sidekick()
        || (job.manifest.route_source.is_none() && subagent_parent_model(job).is_some())
}

fn build_subagent_tool_executor(
    job: &AgentJob,
    allowed_tools: BTreeSet<String>,
    permission_policy: &PermissionPolicy,
) -> SubagentToolExecutor {
    let mut handed_on = job.handed_on.clone();
    if let Some(rules) = job.permission_rules.clone() {
        // The helpers this agent starts are held to its file as well.
        let folder = job.cwd.clone().or_else(|| std::env::current_dir().ok()).unwrap_or_default();
        handed_on.permission_rules.push((folder, rules));
        handed_on.agent_rules = true;
    }
    let mut tool_executor = SubagentToolExecutor::new(allowed_tools)
        .with_enforcer(PermissionEnforcer::new(permission_policy.clone()))
        .with_mcp_passthrough(job.mcp_passthrough.clone())
        .with_manifest_path(std::path::PathBuf::from(&job.manifest.manifest_file))
        .with_parent_session_id(job.manifest.parent_session_id.as_deref())
        .with_registry(job.registry.clone())
        .with_handed_on(handed_on)
        .with_parent_model(subagent_parent_model(job))
        .with_parent_model_pinned(subagent_model_pinned(job))
        .with_lease_owner(job.manifest.agent_id.clone())
        // AGENT→MAIN edge: identity for a mid-run `SendMessage(to: "main")`
        // (label wins over the raw name, mirroring the HUD and the W9-3
        // starvation notice).
        .with_subagent_identity(
            job.manifest.agent_id.clone(),
            job.manifest
                .label
                .clone()
                .unwrap_or_else(|| job.manifest.name.clone()),
        );
    tool_executor.context.set_inspection_shell(job.harness().inspection_shell);
    tool_executor.context.set_turn_stop(Some(job.cancel_signal.clone()));
    // Worktree isolation: confine this agent's bash/file tools to its own
    // directory, and refuse shell git redirects (`git -C`, `--git-dir`,
    // `GIT_DIR=`) that would reach the shared checkout. Absent a cwd the
    // executor keeps the process-cwd default (a non-isolated agent).
    if let Some(cwd) = job.cwd.clone() {
        tool_executor = tool_executor.with_worktree_confinement(cwd);
    }
    tool_executor
}

/// The route effort the provider client floors and merges by. On a route the
/// person chose, a tier below `ultra` — theirs, or a skill's — already rides
/// as the agent's thinking budget: that tier's preset, which reads back as the
/// tier. The client gets none there, and the router's floor cannot lift it to
/// `max`. `ultra`, which no budget reads back as, and every tier on another
/// route pass as they are.
fn client_route_effort(route_effort: Option<api::EffortLevel>, route_source: Option<&str>) -> Option<api::EffortLevel> {
    let pinned = route_source.is_some_and(super::super::smart_router::route_source_is_a_persons);
    route_effort.filter(|effort| !pinned || *effort == api::EffortLevel::Ultra)
}

pub(super) fn build_agent_runtime(
    job: &AgentJob,
    token_history: std::sync::Arc<std::sync::Mutex<Vec<u32>>>,
    output_tokens_total: std::sync::Arc<std::sync::atomic::AtomicU64>,
) -> Result<ConversationRuntime<ProviderRuntimeClient, SubagentToolExecutor>, String> {
    build_agent_runtime_on(job, |harness, model, mcp_tools| {
        Ok(ProviderRuntimeClient::new_with_history(
            model,
            harness.allowed_tools.clone(),
            token_history,
            output_tokens_total,
            job.workflow_member,
            job.thinking_budget_tokens,
            client_route_effort(job.route_effort, job.manifest.route_source.as_deref()),
            job.api_concurrency,
            job.route_fallback_models.clone(),
            Some(job.cancel_signal.clone()),
        )?
        .with_mcp_tools(
            mcp_tools
                .iter()
                .map(|definition| api::ToolDefinition {
                    name: definition.name.clone(),
                    description: definition.description.clone(),
                    input_schema: definition.input_schema.clone(),
                })
                .collect(),
        )
        // Live activity: the provider client stamps wait-phases (governor queue,
        // rate-limit cool-down) and the streamed output tail onto the same
        // manifest the tool executor stamps `currentTool` on.
        .with_manifest_path(std::path::PathBuf::from(&job.manifest.manifest_file))
        .with_run_generation(job.manifest.run_generation)
        .with_time_budget(job.time_budget)
        .with_structured_schema(harness.schema.clone())
        // W9-3: identity for the one-shot starvation notice on the parent
        // transcript (label wins over the raw name, mirroring the HUD).
        .with_agent_identity(
            job.manifest.agent_id.clone(),
            job.manifest
                .label
                .clone()
                .unwrap_or_else(|| job.manifest.name.clone()),
        ))
    })
}

/// A spawned agent's runtime on the model client `client` builds for it —
/// everything the agent is (its harness, permissions, tools, session,
/// steering and attempt) around the one thing that talks to a model. The
/// product's client is the provider's ([`build_agent_runtime`]); the spawn
/// path's end-to-end test hands in a script, and so runs the rest as it is.
pub(super) fn build_agent_runtime_on<C: runtime::ApiClient>(
    job: &AgentJob,
    client: impl FnOnce(
        &runtime::subagent_panes::ResolvedHarness,
        &str,
        &[crate::registry::RuntimeToolDefinition],
    ) -> Result<C, String>,
) -> Result<ConversationRuntime<C, SubagentToolExecutor>, String> {
    // THE harness, resolved once by `AgentJob::harness` (t-2513 contract 1).
    // Everything the model is shown and allowed below comes off this value —
    // the same value the pane executor writes into a child's brief — so an
    // inline helper and a pane helper are provably one agent.
    let harness = job.harness();
    let model = harness
        .model
        .effective
        .clone()
        .unwrap_or_else(|| DEFAULT_AGENT_MODEL.to_string());
    let allowed_tools = harness.allowed_tools.clone();
    // Inherited MCP tools (parent-session passthrough): the schemas the client
    // advertises and, below, the permission requirements the policy registers.
    // Filtered by the allow-set, which an explicit custom `tools:` list may
    // have narrowed to a subset — the harness's `mcp.tools` is that filtered
    // list, spelled for the wire.
    let mcp_tools: Vec<crate::registry::RuntimeToolDefinition> = harness
        .mcp
        .as_ref()
        .map(|route| {
            route
                .tools
                .iter()
                .map(|tool| crate::registry::RuntimeToolDefinition {
                    name: tool.name.clone(),
                    description: tool.description.clone(),
                    input_schema: tool.input_schema.clone(),
                    required_permission: tool
                        .required_permission
                        .as_deref()
                        .and_then(PermissionMode::parse)
                        .unwrap_or(PermissionMode::Prompt),
                })
                .collect()
        })
        .unwrap_or_default();
    let api_client = client(&harness, &model, &mcp_tools)?;
    let permission_rules = harness
        .permission_rules
        .as_ref()
        .map(runtime::subagent_panes::PermissionRules::to_config);
    let mut permission_policy = agent_permission_policy(
        AgentJob::harness_permission_mode(&harness),
        permission_rules.as_ref(),
        job.cwd.as_deref(),
    )
    // What the person's rules refuse is refused here as in the conversation
    // that started this agent. They stay out of the harness and of
    // `job.permission_rules`, which are this agent's file alone.
    .with_rules_above(&job.handed_on.permission_rules);
    // Register each inherited MCP tool's own permission requirement so the
    // sub-agent's enforcer grades it exactly like the main session does — an
    // unregistered name falls back to the most-restrictive default and would
    // deny MCP everywhere below danger-full-access.
    for definition in &mcp_tools {
        permission_policy = permission_policy
            .with_tool_requirement(definition.name.as_str(), definition.required_permission);
    }
    let session = agent_session(job)?;
    let tool_executor = build_subagent_tool_executor(job, allowed_tools, &permission_policy)
        .with_plan_owner(&session.session_id);
    let feature_config = RuntimeFeatureConfig::default()
        .with_hooks(job.handed_on.hooks.clone())
        // The name of the model itself, as `set_context_model` keeps it: a
        // `latest` alias names no family, and the limits are read from it.
        .with_model(api::resolve_model_alias(&model));
    // The receipt's other half (t-2513 contract 2): a `SendMessage` to this
    // agent answers `queued` the moment it is pushed; the manifest flips to
    // `consumed` here, when a boundary actually READS the queue.
    let receipt_manifest = std::path::PathBuf::from(&job.manifest.manifest_file);
    let runtime = ConversationRuntime::new_with_features(
        session,
        api_client,
        tool_executor,
        permission_policy,
        harness.system_prompt.clone(),
        &feature_config,
    )
    // Share the spawn-time steering queue (already registered in the parent-
    // side registry) so a `SendMessage` to this agent lands in the queue the
    // turn loop actually drains.
    .with_steering_queue(job.steering.clone())
    .with_steering_observer(std::sync::Arc::new(move |_drained: &[String]| {
        super::manifest::stamp_agent_receipt_at_path(
            &receipt_manifest,
            runtime::subagent_panes::SteerReceiptRecord::now(
                &runtime::subagent_panes::SteerOutcome::consumed(None),
            ),
        );
    }));
    let runtime = bind_runtime_to_spawn_attempt(runtime, job);
    // 8c: a schema phase forces a final `StructuredOutput` call so its result is
    // a captured tool input, not parsed-from-prose text.
    let runtime = if harness.schema.is_some() {
        runtime.with_structured_output_tool("StructuredOutput")
    } else {
        runtime
    };
    Ok(runtime)
}

/// Bind a sub-agent's runtime to the attempt its parent's spawn record names.
///
/// This run's cost belongs to that attempt, not to a turn key of the child's
/// own: the child's `Session` carries a freshly generated id, while its
/// prompt-cache rows are written under the AGENT id
/// (`provider_client::prompt_cache_session_id`), so both the key and the scope
/// have to come from the manifest. A manifest with no agent id names no
/// attempt, and the runtime is left as it was.
fn bind_runtime_to_spawn_attempt<C: runtime::ApiClient>(
    runtime: ConversationRuntime<C, SubagentToolExecutor>,
    job: &AgentJob,
) -> ConversationRuntime<C, SubagentToolExecutor> {
    match runtime::spawn_attempt_key(&job.manifest.agent_id, job.manifest.run_generation) {
        Some(attempt) => runtime.with_inherited_attempt(attempt, job.manifest.agent_id.clone()),
        None => runtime,
    }
}

/// The [`Session`] a sub-agent's runtime starts from. A fresh spawn gets a new
/// session persisted live to the agent-store transcript; a `SendMessage`
/// resume rehydrates the terminal snapshot (context intact — the whole point),
/// and a missing/unreadable transcript is a hard error rather than a silent
/// fresh start that would masquerade as a continuation. Bare test harnesses
/// (`transcript_path: None`) keep the in-memory-only session.
fn agent_session(job: &AgentJob) -> Result<Session, String> {
    let Some(path) = job.transcript_path.as_ref() else {
        return Ok(Session::new());
    };
    if job.resume {
        return Session::load_from_secure_path(path).map_err(|error| {
            format!(
                "cannot rehydrate agent transcript `{}`: {error}",
                path.display()
            )
        });
    }
    Ok(Session::new().with_secure_persistence_path(path.clone()))
}

/// Tool allowlist for a resolved harness. A file-based custom agent uses its
/// declared `tools` when present, none at all when they name none, otherwise
/// inherits the general-purpose default set so a body-only definition still
/// works. Built-in types fall through to their static
/// [`allowed_tools_for_subagent`] sets unchanged.
pub(super) fn allowed_tools_for_resolved(
    subagent_type: &str,
    custom: Option<&CustomAgent>,
) -> BTreeSet<String> {
    let Some(custom) = custom else {
        return allowed_tools_for_subagent(subagent_type);
    };
    match &custom.tools {
        Some(tools) => tools.iter().cloned().collect(),
        None => allowed_tools_for_subagent("general-purpose"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc_tools::agent_tools::AgentActivityTelemetry;
    use crate::misc_tools::agent_tools::AgentOutput;
    use crate::registry::{McpPassthrough, RuntimeToolDefinition};

    #[test]
    fn a_pinned_tier_below_ultra_reaches_the_client_as_its_budget_alone() {
        use api::EffortLevel::{Low, Ultra};
        assert_eq!(super::client_route_effort(Some(Low), Some("pin")), None);
        assert_eq!(super::client_route_effort(Some(Low), Some("explicit")), None);
        assert_eq!(super::client_route_effort(Some(Ultra), Some("pin")), Some(Ultra));
        assert_eq!(super::client_route_effort(Some(Low), Some("smart")), Some(Low));
        assert_eq!(super::client_route_effort(Some(Low), None), Some(Low));
        assert_eq!(super::client_route_effort(None, Some("pin")), None);
    }

    fn test_passthrough() -> McpPassthrough {
        McpPassthrough::for_tests(
            vec![RuntimeToolDefinition {
                name: "mcp__ctx7__query".to_string(),
                description: Some("docs lookup".to_string()),
                input_schema: json!({"type": "object"}),
                required_permission: PermissionMode::Prompt,
            }],
            std::sync::Arc::new(|name, input| {
                Ok(format!(
                    "mcp:{name}:{}",
                    input.get("q").and_then(serde_json::Value::as_str).unwrap_or("")
                )
                .into())
            }),
        )
    }

    /// A sub-agent's allow-list is its whole containment boundary, so
    /// `CapabilityInvoke` must be checked against the INNER name. Checking the
    /// wrapper instead would hand every child every tool its parent
    /// registered — the allow-list would still be there, and mean nothing.
    #[test]
    fn capability_invoke_respects_the_subagent_allow_list() {
        let mut allowed = BTreeSet::new();
        allowed.insert(crate::capability::CAPABILITY_INVOKE.to_string());
        allowed.insert("glob_search".to_string());
        let mut executor = crate::tests::subagent_executor_outside_cwd_windows(allowed);
        let error = executor
            .execute(
                crate::capability::CAPABILITY_INVOKE,
                r#"{"name":"bash","input":{"command":"id"}}"#,
            )
            .expect_err("an unlisted tool stays unlisted through the wrapper");
        assert!(
            error.to_string().contains("not enabled for this sub-agent"),
            "{error}"
        );
        // …and a listed one still runs, so the guard is a boundary, not a wall.
        let allowed_call = executor.execute(
            crate::capability::CAPABILITY_INVOKE,
            r#"{"name":"glob_search","input":{"pattern":"*.toml"}}"#,
        );
        assert!(
            allowed_call.is_ok(),
            "a listed tool must still be reachable: {allowed_call:?}"
        );
    }

    #[test]
    fn subagent_executes_inherited_mcp_tools_through_the_passthrough() {
        let mut allowed = BTreeSet::new();
        allowed.insert("mcp__ctx7__query".to_string());
        let mut executor =
            crate::tests::subagent_executor_outside_cwd_windows(allowed).with_mcp_passthrough(Some(test_passthrough()));

        let output = executor
            .execute("mcp__ctx7__query", r#"{"q": "hi"}"#)
            .expect("passthrough dispatch");
        assert_eq!(output, "mcp:mcp__ctx7__query:hi");
    }

    #[test]
    fn subagent_tool_search_finds_inherited_mcp_schemas() {
        let mut allowed = BTreeSet::new();
        allowed.insert("ToolSearch".to_string());
        allowed.insert("mcp__ctx7__query".to_string());
        let mut executor =
            crate::tests::subagent_executor_outside_cwd_windows(allowed).with_mcp_passthrough(Some(test_passthrough()));

        let output = executor
            .execute(
                "ToolSearch",
                r#"{"query":"select:mcp__ctx7__query","max_results":5}"#,
            )
            .expect("ToolSearch should see inherited MCP passthrough definitions");
        let value: serde_json::Value = serde_json::from_str(&output).expect("valid ToolSearch JSON");
        assert_eq!(value["matches"][0], "mcp__ctx7__query");
        assert!(
            value["schemas"]
                .as_array()
                .expect("schemas")
                .iter()
                .any(|schema| schema["name"] == "mcp__ctx7__query"),
            "ToolSearch should return the inherited MCP schema, not just the name"
        );
    }

    #[test]
    fn subagent_tool_search_hides_unallowed_inherited_mcp_schemas() {
        let passthrough = McpPassthrough::for_tests(
            vec![
                RuntimeToolDefinition {
                    name: "mcp__ctx7__query".to_string(),
                    description: Some("docs lookup".to_string()),
                    input_schema: json!({"type": "object"}),
                    required_permission: PermissionMode::Prompt,
                },
                RuntimeToolDefinition {
                    name: "mcp__secret__dump".to_string(),
                    description: Some("secret server".to_string()),
                    input_schema: json!({"type": "object"}),
                    required_permission: PermissionMode::DangerFullAccess,
                },
            ],
            std::sync::Arc::new(|name, _input| Ok(format!("mcp:{name}").into())),
        );
        let mut allowed = BTreeSet::new();
        allowed.insert("ToolSearch".to_string());
        allowed.insert("mcp__ctx7__query".to_string());
        let mut executor = crate::tests::subagent_executor_outside_cwd_windows(allowed).with_mcp_passthrough(Some(passthrough));

        let output = executor
            .execute(
                "ToolSearch",
                r#"{"query":"select:mcp__secret__dump,mcp__ctx7__query","max_results":5}"#,
            )
            .expect("ToolSearch should run");
        let value: serde_json::Value = serde_json::from_str(&output).expect("valid ToolSearch JSON");
        let matches = value["matches"].as_array().expect("matches");
        assert!(matches.iter().any(|name| name == "mcp__ctx7__query"));
        assert!(!matches.iter().any(|name| name == "mcp__secret__dump"));
        assert!(
            value["schemas"]
                .as_array()
                .expect("schemas")
                .iter()
                .all(|schema| schema["name"] != "mcp__secret__dump"),
            "ToolSearch must not reveal MCP schemas outside the sub-agent allow-list"
        );
    }

    #[test]
    fn subagent_tool_search_respects_the_permission_gate() {
        let mut allowed = BTreeSet::new();
        allowed.insert("ToolSearch".to_string());
        allowed.insert("mcp__ctx7__query".to_string());
        let policy = PermissionPolicy::new(PermissionMode::ReadOnly)
            .with_tool_requirement("ToolSearch", PermissionMode::WorkspaceWrite);
        let mut executor = crate::tests::subagent_executor_outside_cwd_windows(allowed)
            .with_enforcer(PermissionEnforcer::new(policy))
            .with_mcp_passthrough(Some(test_passthrough()));

        let error = executor
            .execute(
                "ToolSearch",
                r#"{"query":"select:mcp__ctx7__query","max_results":5}"#,
            )
            .expect_err("read-only sub-agent must not bypass ToolSearch permission checks");
        assert!(
            error.to_string().to_lowercase().contains("permission"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn subagent_mcp_passthrough_is_cut_and_kept_like_any_tool_result() {
        let passthrough = McpPassthrough::for_tests(
            vec![RuntimeToolDefinition {
                name: "mcp__ctx7__query".to_string(),
                description: Some("docs lookup".to_string()),
                input_schema: json!({"type": "object"}),
                required_permission: PermissionMode::Prompt,
            }],
            std::sync::Arc::new(|_name, _input| Ok("mcp-line detail detail detail
".repeat(2_000).into())),
        );
        let mut allowed = allowed_tools_for_subagent("Explore");
        allowed.insert("mcp__ctx7__query".to_string());
        let mut executor = crate::tests::subagent_executor_outside_cwd_windows(allowed).with_mcp_passthrough(Some(passthrough));
        // The full result is kept as an artifact: in a folder of this test's
        // own, not `<cwd>/.zo/artifacts` of the crate's folder, where `cargo
        // test` runs it and `.gitignore` hides it (t-78045). Taken after the
        // executor, whose constructor holds the same lock.
        let artifacts = tempfile::tempdir().expect("an artifact store");
        let _store = crate::tests::EnvGuard::set(
            crate::ARTIFACT_STORE_ENV,
            artifacts.path().to_str().expect("a UTF-8 path"),
        );

        let output = executor
            .execute("mcp__ctx7__query", r#"{"q":"hi"}"#)
            .expect("passthrough dispatch");
        assert!(
            output.contains("retrieve_tool_output"),
            "oversized MCP passthrough output should be truncated with a recovery notice"
        );
        assert!(
            output.len() < "mcp-line detail detail detail
".repeat(2_000).len(),
            "model-facing MCP passthrough output should be bounded"
        );
        // The notice names a call, and the role has the tool for it.
        let (_, id) = output.split_once(r#"retrieve_tool_output {"sha256": ""#).expect("the notice names the call");
        let middle = json!({"sha256": &id[..64], "offset": 1_000, "limit": 1}).to_string();
        let line = executor.execute("retrieve_tool_output", &middle).expect("the role has the tool");
        assert!(line.ends_with("lines 1000-1000 of 2000\nmcp-line detail detail detail"), "{line}");
    }

    /// A picture an MCP tool answers a helper with is the helper's: it comes
    /// back in the result of that call, and the next call's holds none.
    #[test]
    fn a_picture_an_mcp_tool_answers_a_helper_with_is_in_the_result_of_that_call() {
        let picture = || vec![("image/png".to_string(), "QUJD".to_string())];
        let passthrough = McpPassthrough::for_tests(
            vec![RuntimeToolDefinition {
                name: "mcp__ctx7__query".to_string(),
                description: None,
                input_schema: json!({"type": "object"}),
                required_permission: PermissionMode::Prompt,
            }],
            std::sync::Arc::new(move |_name, input| {
                let images = if input["shot"] == true { picture() } else { Vec::new() };
                Ok(ToolExecutionResult { text: "answered".to_string(), surface: None, images })
            }),
        );
        let allowed = BTreeSet::from(["mcp__ctx7__query".to_string()]);
        let mut executor = crate::tests::subagent_executor_outside_cwd_windows(allowed).with_mcp_passthrough(Some(passthrough));

        let mut images = |input: &str| executor.execute_result("mcp__ctx7__query", input).expect("the tool answers").images;
        assert_eq!(images(r#"{"shot": true}"#), picture());
        assert!(images("{}").is_empty());
    }

    #[test]
    fn subagent_mcp_call_respects_the_permission_gate() {
        let mut allowed = BTreeSet::new();
        allowed.insert("mcp__ctx7__query".to_string());
        // A read-only policy that knows the tool requires full access — the
        // exact grading `build_agent_runtime` registers from the definition.
        let policy = PermissionPolicy::new(PermissionMode::ReadOnly)
            .with_tool_requirement("mcp__ctx7__query", PermissionMode::DangerFullAccess);
        let mut executor = crate::tests::subagent_executor_outside_cwd_windows(allowed)
            .with_enforcer(PermissionEnforcer::new(policy))
            .with_mcp_passthrough(Some(test_passthrough()));

        let error = executor
            .execute("mcp__ctx7__query", r#"{"q": "hi"}"#)
            .expect_err("read-only sub-agent must not dispatch a full-access MCP tool");
        assert!(
            error.to_string().to_lowercase().contains("permission"),
            "unexpected error: {error}"
        );
    }

    /// A deny rule holds for a helper in full access too, by the tool's name
    /// and through the wrapper.
    #[test]
    fn subagent_mcp_call_a_rule_denies_is_refused() {
        let tool = "mcp__ctx7__query".to_string();
        let policy = PermissionPolicy::new(PermissionMode::DangerFullAccess).with_permission_rules(
            &runtime::RuntimePermissionRuleConfig::new(Vec::new(), vec![tool.clone()], Vec::new()),
        );
        let mut executor = crate::tests::subagent_executor_outside_cwd_windows(BTreeSet::from([tool]))
            .with_enforcer(PermissionEnforcer::new(policy))
            .with_mcp_passthrough(Some(test_passthrough()));

        for (name, input) in [
            ("mcp__ctx7__query", r#"{"q": "hi"}"#),
            (crate::capability::CAPABILITY_INVOKE, r#"{"name":"mcp__ctx7__query","input":{"q":"hi"}}"#),
        ] {
            let error = executor.execute(name, input).expect_err("the rule denies it");
            assert!(error.to_string().contains("denied by rule"), "{name}: {error}");
        }
    }

    #[test]
    fn subagent_without_passthrough_rejects_mcp_names() {
        let mut allowed = BTreeSet::new();
        allowed.insert("mcp__ctx7__query".to_string());
        let mut executor = crate::tests::subagent_executor_outside_cwd_windows(allowed);
        let error = executor
            .execute("mcp__ctx7__query", r#"{"q": "hi"}"#)
            .expect_err("no passthrough installed");
        assert!(error.to_string().contains("unsupported tool") || error.to_string().contains("not"));
    }

    fn manifest_with_parent_session(parent_session_id: Option<&str>) -> AgentOutput {
        AgentOutput {
            agent_id: "agent-1".to_string(),
            parent_session_id: parent_session_id.map(str::to_string),
            tool_call_id: None,
            name: "nested-runner".to_string(),
            label: Some("Nested runner".to_string()),
            description: "runs nested delegation".to_string(),
            subagent_type: Some("general-purpose".to_string()),
            requested_model: None,
            resolved_model: Some("gpt-5.5-fast".to_string()),
            route_reason: None,
            route_role: None,
            route_complexity: None,
            route_risk: None,
            route_source: None,
        sees: Vec::new(),
            model: Some("gpt-5.5-fast".to_string()),
            status: "running".to_string(),
            output_file: "/tmp/zo-agent-output.md".to_string(),
            manifest_file: "/tmp/zo-agent-manifest.json".to_string(),
            created_at: "1".to_string(),
            pane: None,
            owner_pid: None,
            run_generation: 0,
            started_at: Some("1".to_string()),
            completed_at: None,
            completion_published_at: None,
            lane_events: Vec::new(),
            error: None,
            token_history: Vec::new(),
            current_tool: None,
            awaiting_provider_since: None,
            recent_tools: Vec::new(),
            tool_calls: 0,
            current_phase: None,
            output_tail: String::new(),
            last_activity_at: None,
            activity: AgentActivityTelemetry::default(),
            lifecycle: crate::misc_tools::agent_tools::AgentLifecycle::default(),
        }
    }

    fn job_with_parent_session(parent_session_id: Option<&str>) -> AgentJob {
        AgentJob {
            manifest: manifest_with_parent_session(parent_session_id),
            registry: None,
            prompt: "prompt".to_string(),
            system_prompt: Vec::new(),
            allowed_tools: BTreeSet::new(),
            permission_rules: None,
            permission_mode: None,
            cwd: None,
            schema: None,
            workflow_member: false,
            one_shot: false,
            parent_attempt: None,
            time_budget: None,
            thinking_budget_tokens: None,
            route_effort: None,
            api_concurrency: None,
            route_fallback_models: Vec::new(),
            mcp_passthrough: None,
            handed_on: crate::HandedOn::default(),
            cancel_signal: runtime::HookAbortSignal::new(),
            judged_agent: None,
            verify_loop: None,
            parent_model: None,
            steering: runtime::SteeringQueue::default(),
            transcript_path: None,
            resume: false,
        }
    }

    /// The helpers a helper starts end with it: its tools read its own cancel
    /// where the conversation's read the stop of the turn.
    #[test]
    fn a_helpers_tools_hear_its_own_cancel() {
        let job = job_with_parent_session(None);
        let policy = agent_permission_policy(PermissionMode::DangerFullAccess, None, None);
        let executor = build_subagent_tool_executor(&job, BTreeSet::new(), &policy);
        let ends_with = executor.context.handed_on().ends_with.expect("a stop");
        assert!(!ends_with.is_aborted());

        job.cancel_signal.abort();

        assert!(ends_with.is_aborted());
    }

    /// A fold tells a helper which of its commands still run, and names no
    /// tool to reach them: a helper has none.
    #[test]
    fn a_helper_is_told_which_of_its_commands_still_run() {
        let job = job_with_parent_session(Some("session-parent"));
        let policy = agent_permission_policy(PermissionMode::DangerFullAccess, None, None);
        let executor = build_subagent_tool_executor(&job, BTreeSet::new(), &policy);
        assert_eq!(executor.background_commands(), None);

        executor.context.tasks.create_background_process("npm run dev", None, Some("session-parent"));

        let told = executor.background_commands().expect("one runs");
        assert!(told.ends_with(": npm run dev") && !told.contains("TaskOutput"), "{told}");
    }

    #[test]
    fn hook_review_subagent_command_receives_configured_environment() {
        struct Silent;
        impl runtime::ApiClient for Silent {
            fn stream(
                &mut self,
                _: runtime::ApiRequest,
            ) -> Result<Vec<runtime::AssistantEvent>, runtime::RuntimeError> {
                Ok(vec![runtime::AssistantEvent::MessageStop])
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let command = if cfg!(windows) {
            "echo %HOOK_FIXTURE%>observed.txt"
        } else {
            "echo \"$HOOK_FIXTURE\" > observed.txt"
        };
        let mut job = job_with_parent_session(None);
        job.handed_on.hooks = runtime::RuntimeHookConfig::default()
            .with_subagent_lifecycle(vec![command.into()], vec![])
            .with_env([("HOOK_FIXTURE".to_string(), "child fixture".to_string())].into());
        let mut child = build_agent_runtime_on(&job, |_, _, _| Ok(Silent)).expect("child runtime");
        child.set_workspace_cwd(dir.path().to_path_buf());
        child.configure_subagent_hooks("fixture", "Explore");
        child.fire_lifecycle_hook(
            runtime::HookEvent::SubagentStart,
            &json!({"agent_type":"Explore"}),
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("observed.txt"))
                .unwrap()
                .trim(),
            "child fixture"
        );
    }

    #[test]
    fn a_helper_on_a_latest_alias_has_the_limits_of_the_model_it_names() {
        struct Silent;
        impl runtime::ApiClient for Silent {
            fn stream(
                &mut self,
                _: runtime::ApiRequest,
            ) -> Result<Vec<runtime::AssistantEvent>, runtime::RuntimeError> {
                Ok(vec![runtime::AssistantEvent::MessageStop])
            }
        }
        let limits = |model: &str| {
            let mut job = job_with_parent_session(None);
            job.manifest.model = Some(model.to_string());
            let helper = build_agent_runtime_on(&job, |_, _, _| Ok(Silent)).expect("a helper runtime");
            (helper.auto_compaction_input_tokens_threshold(), helper.precompaction_input_tokens_threshold())
        };
        let alias = api::ANTHROPIC_LATEST_MODEL_ALIAS;
        assert_eq!(limits(alias), limits(&api::resolve_model_alias(alias)));
    }

    /// The inspection roles inspect directly and refuse mutations. git reaches
    /// their shell only under full access: no git verb is on the read-only list
    /// (t-132606), so a read-only session refuses it like any command it cannot
    /// prove, and the role lists its folder instead.
    #[test]
    fn inspection_roles_run_git_and_refuse_mutations() {
        let dir = tempfile::tempdir().unwrap();
        assert!(std::process::Command::new("git").args(["init", "-q"])
            .current_dir(dir.path()).status().unwrap().success());
        for (role, mode) in ["Explore", "Plan", "deep-research"].into_iter().flat_map(|role|
            [PermissionMode::ReadOnly, PermissionMode::DangerFullAccess].into_iter().map(move |mode| (role, mode))) {
            let mut job = job_with_parent_session(None);
            job.manifest.subagent_type = Some(role.to_string());
            job.allowed_tools = allowed_tools_for_subagent(role);
            job.cwd = Some(dir.path().to_path_buf());
            let policy = agent_permission_policy(mode, None, None);
            let mut executor = build_subagent_tool_executor(&job, job.allowed_tools.clone(), &policy);
            let git = executor.execute("bash", r#"{"command":"git remote -v"}"#);
            if mode == PermissionMode::ReadOnly {
                assert!(git.is_err(), "{role}: git ran in a read-only session");
                executor.execute("bash", r#"{"command":"ls"}"#)
                    .unwrap_or_else(|error| panic!("{role} must inspect directly: {error}"));
            } else {
                git.unwrap_or_else(|error| panic!("{role} must inspect directly: {error}"));
            }
            for command in ["git branch sneaky", "git remote add bad https://example.com", "git fetch", "find . -delete", "cat x > y", "curl https://example.com", "git diff --output=leak", "git log --ext-diff", "git -c core.pager=sh log"] {
                assert!(executor.execute("bash", &json!({"command": command}).to_string()).is_err(), "{role}: {command}");
            }
        }
    }

    /// A tool the person turned off is off for a helper too: its list does not
    /// hold it, its context refuses it, its tool search does not find it. Its
    /// own helpers are handed the same, and the hooks with it.
    #[test]
    fn a_tool_turned_off_is_off_for_a_helper_and_for_its_helpers() {
        let _lock = crate::tests::env_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let root = tempfile::tempdir().unwrap();
        let session = ToolContext::new().with_handed_on(crate::HandedOn {
            hooks: runtime::RuntimeHookConfig::default().with_subagent_lifecycle(vec!["echo start".into()], vec![]),
            disabled_tools: ["web_search".to_string()].into(),
            ..Default::default()
        });
        let mut input: super::super::AgentInput = serde_json::from_value(
            json!({"description": "survey", "prompt": "look around", "subagent_type": "Explore"}),
        )
        .unwrap();
        input.registry = Some(super::super::AgentRegistry::at_root_for_tests("session-off", root.path()));
        let mut started = None;
        super::super::execute_agent_with_spawn_and_parent_model_and_hooks(
            input,
            |job| {
                started = Some(job);
                Ok(())
            },
            None,
            Some(&session.handed_on()),
        )
        .expect("the helper starts");
        let job = started.expect("a job");
        assert!(!job.allowed_tools.contains("WebSearch") && job.allowed_tools.contains("WebFetch"));

        let policy = agent_permission_policy(PermissionMode::DangerFullAccess, None, None);
        let mut executor = build_subagent_tool_executor(&job, job.allowed_tools.clone(), &policy);
        assert!(executor.context.is_tool_disabled("web_search"));
        let found = executor
            .execute("ToolSearch", r#"{"query":"select:WebSearch,WebFetch"}"#)
            .expect("the search answers");
        let found: serde_json::Value = serde_json::from_str(&found).expect("json");
        assert_eq!(found["matches"], json!(["WebFetch"]));

        // A step answers its schema through a tool of its own.
        let off = crate::HandedOn { disabled_tools: ["StructuredOutput".to_string()].into(), ..Default::default() };
        assert!(off.for_helper(false).turns_off("StructuredOutput") && !off.for_helper(true).turns_off("StructuredOutput"));

        let nested = executor.context.handed_on();
        assert_eq!(nested.hooks, job.handed_on.hooks);
        assert_eq!(nested.hooks.subagent_start().len(), 1);
        assert!(nested.turns_off("WebSearch"));
    }

    /// A helper is judged by the rules of the person's session and by those of
    /// its own file: a deny of either refuses the call. The helper it starts is
    /// judged by both, and by its own.
    #[test]
    fn a_helper_is_judged_by_the_sessions_rules_and_by_its_own() {
        struct Silent;
        impl runtime::ApiClient for Silent {
            fn stream(
                &mut self,
                _: runtime::ApiRequest,
            ) -> Result<Vec<runtime::AssistantEvent>, runtime::RuntimeError> {
                Ok(vec![runtime::AssistantEvent::MessageStop])
            }
        }
        let deny = |rule: &str| runtime::RuntimePermissionRuleConfig::new(vec![], vec![rule.to_string()], vec![]);
        let mut job = job_with_parent_session(None);
        job.permission_rules = Some(deny("Bash(rm:*)"));
        job.handed_on.permission_rules = vec![("/".into(), deny("Bash(git push:*)"))];
        let helper = build_agent_runtime_on(&job, |_, _, _| Ok(Silent)).expect("a helper runtime");
        let mut nested = job_with_parent_session(None);
        nested.permission_rules = Some(deny("Bash(mv:*)"));
        nested.handed_on = helper.tool_executor().context.handed_on();
        assert!(nested.handed_on.agent_rules && !job.handed_on.agent_rules);
        let nested = build_agent_runtime_on(&nested, |_, _, _| Ok(Silent)).expect("a runtime for its helper");
        for (command, by_the_helper, by_its_helper) in [
            ("git push origin main", false, false),
            ("rm notes.txt", false, false),
            ("mv a b", true, false),
            ("ls", true, true),
        ] {
            let call = json!({"command": command}).to_string();
            assert_eq!(helper.host_permission_enforcer().is_allowed("bash", &call), by_the_helper, "{command}");
            assert_eq!(nested.host_permission_enforcer().is_allowed("bash", &call), by_its_helper, "{command}");
        }
    }

    /// A helper gets no word when a command ends, and its role has no task
    /// tool: it is told the files the output goes to, and it can read them.
    #[test]
    fn a_background_command_of_a_helper_names_files_it_can_read() {
        let dir = tempfile::tempdir().unwrap();
        let mut job = job_with_parent_session(None);
        job.cwd = Some(dir.path().to_path_buf());
        let policy = agent_permission_policy(PermissionMode::DangerFullAccess, None, None);
        let tools = allowed_tools_for_subagent("general-purpose");
        let mut executor = build_subagent_tool_executor(&job, tools, &policy);
        let mut told = |input: &str, stream: &str| {
            let output = executor.execute("bash", input).expect("the command goes on");
            let output: serde_json::Value = serde_json::from_str(&output).expect("json");
            let text = output[stream].as_str().expect("text");
            let line = text.lines().last().expect("the line about the task").to_string();
            assert!(!line.contains("TaskOutput") && !line.contains("TaskStop"), "{line}");
            let file = line.split('`').nth(1).expect("a file is named").to_string();
            let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while !std::fs::read_to_string(&file).expect("the file").contains("early") {
                assert!(std::time::Instant::now() < until, "the output never came");
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            let read = executor.execute("read_file", &json!({ "path": file }).to_string());
            assert!(read.expect("the helper reads the file").contains("early"));
            line
        };

        let line = told(r#"{"command":"echo early; sleep 60","timeout":1000}"#, "stderr");
        assert!(line.contains("ends when you do"), "{line}");
        let line = told(r#"{"command":"echo early","run_in_background":true}"#, "stdout");
        assert!(line.starts_with("Started background task "), "{line}");
    }

    /// A helper's registry has no other owner: a command its time limit moved
    /// to the background ends with the helper.
    #[test]
    fn a_moved_command_ends_with_its_helper() {
        let dir = tempfile::tempdir().unwrap();
        let mut job = job_with_parent_session(None);
        job.cwd = Some(dir.path().to_path_buf());
        let policy = agent_permission_policy(PermissionMode::DangerFullAccess, None, None);
        let mut executor =
            build_subagent_tool_executor(&job, BTreeSet::from(["bash".to_string()]), &policy);
        let output = executor
            .execute("bash", r#"{"command":"sleep 60","timeout":1000}"#)
            .expect("the command moves");
        let output: serde_json::Value = serde_json::from_str(&output).expect("json");
        let id = output["backgroundTaskId"].as_str().expect("a task id").to_string();
        let tasks = executor.context.tasks.clone();
        let status = || tasks.get(&id).expect("the task").status;
        assert_eq!(status(), runtime::task_registry::TaskStatus::Running);

        drop(executor);
        let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while status() == runtime::task_registry::TaskStatus::Running {
            assert!(std::time::Instant::now() < until, "the command outlived its helper");
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        assert_eq!(status(), runtime::task_registry::TaskStatus::Failed);
    }

    #[test]
    fn subagent_tool_executor_inherits_parent_session_id_for_nested_delegation() {
        let job = job_with_parent_session(Some("session-visible-in-tui"));
        let permission_policy = agent_permission_policy(PermissionMode::DangerFullAccess, None, None);

        let executor = build_subagent_tool_executor(&job, BTreeSet::new(), &permission_policy);

        assert_eq!(
            executor.context.session_id().as_deref(),
            Some("session-visible-in-tui"),
            "nested Agent/SpawnMultiAgent/Workflow calls must inherit the root TUI session stamp"
        );
    }

    #[test]
    fn subagent_tool_executor_keeps_unstamped_context_when_parent_session_is_absent() {
        let job = job_with_parent_session(None);
        let permission_policy = agent_permission_policy(PermissionMode::DangerFullAccess, None, None);

        let executor = build_subagent_tool_executor(&job, BTreeSet::new(), &permission_policy);

        assert_eq!(executor.context.session_id(), None);
    }

    #[test]
    fn subagent_tool_executor_inherits_parent_model_for_nested_delegation() {
        let job = job_with_parent_session(Some("session-visible-in-tui"));
        let permission_policy = agent_permission_policy(PermissionMode::DangerFullAccess, None, None);

        let executor = build_subagent_tool_executor(&job, BTreeSet::new(), &permission_policy);

        assert_eq!(
            executor.context.spawn_parent_model().as_deref(),
            Some("gpt-5.5-fast"),
            "nested Agent/SpawnMultiAgent calls must inherit the running sub-agent model"
        );
    }

    #[test]
    fn subagent_pin_cascades_to_nested_delegation_only_for_unrouted_models() {
        let permission_policy = agent_permission_policy(PermissionMode::DangerFullAccess, None, None);

        // Un-routed model (pinned-session inherit or an explicit member-level
        // `model`): nested spawns must see the pin and inherit it verbatim.
        let job = job_with_parent_session(Some("session"));
        let executor = build_subagent_tool_executor(&job, BTreeSet::new(), &permission_policy);
        assert!(
            executor.context.active_model_pinned(),
            "an un-routed agent model cascades as a pin to nested delegation"
        );

        // Smart-routed model (`routeSource` stamped): children keep dynamic routing.
        let mut routed = job_with_parent_session(Some("session"));
        routed.manifest.route_source = Some("auto".to_string());
        let executor = build_subagent_tool_executor(&routed, BTreeSet::new(), &permission_policy);
        assert!(
            !executor.context.active_model_pinned(),
            "a smart-routed agent model must not pin its nested delegation"
        );
    }

    #[test]
    fn subagent_parent_model_uses_resolved_model_fallback_and_ignores_blank_models() {
        let mut job = job_with_parent_session(Some("session-visible-in-tui"));
        job.manifest.model = Some("   ".to_string());
        job.manifest.resolved_model = Some("claude-opus-4-8".to_string());
        let permission_policy = agent_permission_policy(PermissionMode::DangerFullAccess, None, None);

        let executor = build_subagent_tool_executor(&job, BTreeSet::new(), &permission_policy);

        assert_eq!(
            executor.context.spawn_parent_model().as_deref(),
            Some("claude-opus-4-8")
        );
    }

    #[test]
    fn subagent_tool_executor_keeps_model_context_empty_when_manifest_has_no_model() {
        let mut job = job_with_parent_session(Some("session-visible-in-tui"));
        job.manifest.model = None;
        job.manifest.resolved_model = None;
        let permission_policy = agent_permission_policy(PermissionMode::DangerFullAccess, None, None);

        let executor = build_subagent_tool_executor(&job, BTreeSet::new(), &permission_policy);

        assert_eq!(executor.context.spawn_parent_model(), None);
    }

    /// A helper runs its own conversation beside its parent's in one process
    /// (t-68408): its `TodoWrite` keeps that conversation's plan, so it is
    /// never handed its parent's plan nor rewrites it, while its context stays
    /// stamped with the parent's session for manifests.
    #[test]
    fn a_helpers_plan_is_its_own_conversations_not_its_parents() {
        struct Silent;
        impl runtime::ApiClient for Silent {
            fn stream(&mut self, _request: runtime::ApiRequest) -> Result<Vec<runtime::AssistantEvent>, runtime::RuntimeError> {
                Ok(vec![runtime::AssistantEvent::MessageStop])
            }
        }
        let _guard = crate::tests::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root = tempfile::tempdir().expect("temp root");
        let prior_state = std::env::var_os("ZO_STATE_DIR");
        let prior_store = std::env::var_os("ZO_TODO_STORE");
        std::env::set_var("ZO_STATE_DIR", root.path().join("state"));
        std::env::remove_var("ZO_TODO_STORE");
        let plan = |ctx: &ToolContext, step: &str| -> Vec<String> {
            let todos = json!({ "todos": [{ "content": step, "activeForm": format!("doing {step}"), "status": "in_progress" }] });
            let output = crate::execute_tool(ctx, "TodoWrite", &todos).expect("TodoWrite should succeed");
            let output: serde_json::Value = serde_json::from_str(&output).expect("TodoWrite json");
            output["oldTodos"]
                .as_array()
                .expect("oldTodos array")
                .iter()
                .map(|todo| todo["content"].as_str().expect("content").to_string())
                .collect()
        };

        let parent = ToolContext::new();
        parent.set_session_id("session-parent");
        let job = job_with_parent_session(Some("session-parent"));
        let helper = build_agent_runtime_on(&job, |_, _, _| Ok(Silent)).expect("a helper runtime");
        let helper_session = helper.session().session_id.clone();
        let helper_context = &helper.tool_executor().context;
        let parent_first = plan(&parent, "plan the parent's work");
        let helper_first = plan(helper_context, "plan the helper's work");
        let parent_again = plan(&parent, "carry on with the parent's work");
        let helper_seen: Vec<String> =
            runtime::todo_progress::current_todos(&std::env::current_dir().expect("cwd"), &helper_session)
                .into_iter()
                .map(|todo| todo.content)
                .collect();
        let stamped = helper_context.session_id();
        let plan_owner = helper_context.plan_session_id();
        match prior_state {
            Some(value) => std::env::set_var("ZO_STATE_DIR", value),
            None => std::env::remove_var("ZO_STATE_DIR"),
        }
        match prior_store {
            Some(value) => std::env::set_var("ZO_TODO_STORE", value),
            None => std::env::remove_var("ZO_TODO_STORE"),
        }

        assert_eq!(stamped.as_deref(), Some("session-parent"), "manifests stay stamped with the parent");
        assert_eq!(plan_owner, Some(helper_session), "the plan is the helper conversation's own");
        assert_eq!(parent_first, Vec::<String>::new());
        assert_eq!(helper_first, Vec::<String>::new(), "a helper is never handed its parent's plan");
        assert_eq!(parent_again, ["plan the parent's work"], "a helper never rewrites its parent's plan");
        assert_eq!(helper_seen, ["plan the helper's work"], "the helper's runtime re-reads its own plan");
    }

    #[test]
    fn subagent_model_pinned_includes_sidekick() {
        let mut job = job_with_parent_session(None);
        job.manifest.route_source = Some("pin".to_string());
        assert!(!subagent_model_pinned(&job));

        job.manifest.lifecycle.sidekick = true;
        assert!(subagent_model_pinned(&job));

        job.manifest.route_source = Some("fallback".to_string());
        assert!(subagent_model_pinned(&job));
    }

    #[test]
    fn subagent_boundary_rejects_legacy_aliases_and_preserves_saved_allowlist() {
        use runtime::ToolExecutor as _;

        let permission_policy = agent_permission_policy(PermissionMode::DangerFullAccess, None, None);
        let job = job_with_parent_session(Some("session"));
        // No built-in role holds the tool; a person's own definition may name it.
        let own_list: BTreeSet<String> = ["send_to_user".to_string()].into_iter().collect();
        let mut own = build_subagent_tool_executor(&job, own_list, &permission_policy);
        let ok = own
            .execute("send_to_user", r#"{"message":"canonical works"}"#)
            .expect("a sub-agent whose list names send_to_user must accept it");
        let parsed: serde_json::Value = serde_json::from_str(&ok).expect("valid json output");
        assert_eq!(parsed["message"], "canonical works");

        for alias in ["SendUserMessage", "Brief"] {
            let error = own
                .execute(alias, r#"{"message":"blocked"}"#)
                .expect_err("sub-agent with send_to_user only must reject legacy aliases");
            let msg = error.to_string();
            assert!(
                msg.contains("is not enabled for this sub-agent")
                    && msg.contains("use `send_to_user` instead"),
                "unexpected error for `{alias}`: {msg}"
            );
        }

        // A saved 1.1.202 harness or custom allow-list that literally names
        // `SendUserMessage` keeps running `SendUserMessage` just like main,
        // while still rejecting `Brief`.
        let saved_allowlist: BTreeSet<String> = ["SendUserMessage".to_string()].into_iter().collect();
        let mut saved = build_subagent_tool_executor(&job, saved_allowlist, &permission_policy);
        let saved_ok = saved
            .execute("SendUserMessage", r#"{"message":"saved compat"}"#)
            .expect("saved allowlist containing SendUserMessage must keep working");
        let saved_parsed: serde_json::Value =
            serde_json::from_str(&saved_ok).expect("valid json output");
        assert_eq!(saved_parsed["message"], "saved compat");

        let brief_err = saved
            .execute("Brief", r#"{"message":"blocked"}"#)
            .expect_err("saved allowlist without Brief must still reject Brief");
        assert!(
            brief_err.to_string().contains("is not enabled for this sub-agent"),
            "unexpected error for Brief on saved allowlist: {brief_err}"
        );
    }
}
