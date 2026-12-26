use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError, TryLockError};

use api::sync_bridge::run_blocking;
use runtime::message_stream::{BlockIdGen, RenderBlock, SystemLevel};
use runtime::{ManagedMcpTool, McpDiscoveryClass, McpServerManager, McpTool, PermissionMode};
use serde_json::json;
use tokio::sync::mpsc::{Sender, WeakSender};
use tools::{GlobalToolRegistry, RuntimeToolDefinition};

/// Classified outcome of a failed per-server discovery: the human-readable
/// message plus whether the failure is a benign "waiting for interactive OAuth"
/// timeout (an interactive-OAuth bridge still waiting on the browser) rather
/// than a terminal failure. Carried from the off-lock `discover` through to the state
/// commit so the variant survives stringification.
#[derive(Debug, Clone)]
pub(crate) struct DiscoveryFailure {
    pub(crate) message: String,
    pub(crate) auth_pending: bool,
}

impl DiscoveryFailure {
    fn failed(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            auth_pending: false,
        }
    }

    /// Classify a manager error against the server's transport: a `Timeout` on an
    /// interactive OAuth bridge (`mcp-remote`) is a recoverable "waiting for the
    /// browser auth callback", so it surfaces as auth-pending; every other error
    /// (transport, spawn, protocol — or a timeout on a non-OAuth server) is a
    /// terminal failure.
    fn classify(
        error: &runtime::McpServerManagerError,
        manager: &McpServerManager,
        server: &str,
    ) -> Self {
        let auth_pending = matches!(error, runtime::McpServerManagerError::Timeout { .. })
            && manager.is_interactive_oauth_bridge(server);
        Self {
            message: error.to_string(),
            auth_pending,
        }
    }
}

pub(crate) struct RuntimeMcpState {
    pub(crate) manager: McpServerManager,
    pub(crate) pending_servers: Vec<String>,
    discovery_errors: BTreeMap<String, DiscoveryFailure>,
    /// The failed servers the person has been told of, each once
    /// ([`Self::say_unavailable`]).
    failures_told: BTreeSet<String>,
    /// Where the turn that runs now shows its blocks. Held weakly: a turn ends
    /// when nobody can send to it any more.
    turn_blocks: Option<WeakSender<RenderBlock>>,
    discovery_in_progress: bool,
    /// The registry this session's MCP tools are advertised in, once
    /// discovery has it. A server that answers differently from the
    /// listing the session opened on is advertised again there
    /// ([`Self::advertise_relisted`]).
    advertised: Option<GlobalToolRegistry>,
}

impl RuntimeMcpState {
    /// 설정 서버가 0인 상태 — MCP 없이 부팅한 세션을 흉내 내는 테스트의 씨앗.
    #[cfg(test)]
    pub(crate) fn empty() -> Self {
        Self {
            manager: McpServerManager::from_servers(&std::collections::BTreeMap::new()),
            pending_servers: Vec::new(),
            discovery_errors: BTreeMap::new(),
            failures_told: BTreeSet::new(),
            turn_blocks: None,
            discovery_in_progress: false,
            advertised: None,
        }
    }


    /// Build a state directly from a manager with every server marked pending —
    /// the seam tests use to exercise scheduling/detach without a full
    /// `RuntimeConfig`. Mirrors [`Self::new`]'s pending seeding.
    #[cfg(test)]
    pub(crate) fn from_manager_for_test(manager: McpServerManager) -> Self {
        let pending_servers = manager.server_names();
        Self {
            manager,
            pending_servers,
            discovery_errors: BTreeMap::new(),
            failures_told: BTreeSet::new(),
            turn_blocks: None,
            discovery_in_progress: false,
            advertised: None,
        }
    }

    pub(crate) fn new(runtime_config: &runtime::RuntimeConfig) -> Option<Self> {
        let mut manager = McpServerManager::from_runtime_config(runtime_config);
        if manager.server_names().is_empty() && manager.unsupported_servers().is_empty() {
            return None;
        }
        // A local server whose tools an earlier session listed is not started
        // to list them again; its first call starts it.
        if opens_on_remembered_listings() {
            manager.remember_tool_listings(runtime::mcp_tool_listings::ToolListings::in_zo_home());
        }

        // Defer tool discovery OFF the startup path. Connecting + listing each
        // MCP server (especially an `npx`-launched stdio server doing a cold
        // start) can take many seconds. Instead every configured server starts
        // `pending`, and the start of a turn lists the pending ones in the
        // background (`discover_pending_mcp_tools_in_background`).
        let pending_servers = manager.server_names();
        Some(Self {
            manager,
            pending_servers,
            discovery_errors: BTreeMap::new(),
            failures_told: BTreeSet::new(),
            turn_blocks: None,
            discovery_in_progress: false,
            advertised: None,
        })
    }

    pub(crate) fn shutdown(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        run_blocking(self.manager.shutdown())?;
        Ok(())
    }

    /// Stop the local servers this session has not used; they start again on
    /// their first call (`McpServerManager::release_unused_servers`). Returns
    /// the names of the servers stopped.
    pub(crate) fn release_unused_servers(&mut self) -> Vec<String> {
        run_blocking(self.manager.release_unused_servers())
    }

    fn pending_servers_for_auto_discovery(&self) -> Option<Vec<String>> {
        let pending = self
            .pending_servers
            .iter()
            .filter(|server| !self.discovery_errors.get(*server).is_some_and(|failure| failure.auth_pending))
            .cloned()
            .collect::<Vec<_>>();
        (!pending.is_empty()).then_some(pending)
    }

    fn begin_discovery(&mut self) -> Option<Vec<String>> {
        if self.discovery_in_progress {
            return None;
        }
        // A server that said its tools changed is listed again, with those
        // that have not been listed yet.
        for server in self.manager.take_changed_servers() {
            if !self.pending_servers.contains(&server) {
                self.pending_servers.push(server);
            }
        }
        let pending = self.pending_servers_for_auto_discovery()?;
        self.discovery_in_progress = true;
        Some(pending)
    }

    fn is_interactive_oauth_bridge(&self, server: &str) -> bool {
        self.manager.is_interactive_oauth_bridge(server)
    }

    fn finish_discovery(&mut self) {
        self.discovery_in_progress = false;
    }

    fn mark_server_ready(&mut self, server: &str) {
        self.pending_servers.retain(|name| name != server);
        self.discovery_errors.remove(server);
        self.failures_told.remove(server);
        self.say_unavailable();
    }

    fn record_discovery_failure(&mut self, server: &str, failure: DiscoveryFailure) {
        self.discovery_errors.insert(server.to_string(), failure);
        self.say_unavailable();
    }

    /// A turn opens: what its servers have to say goes to `registry` and
    /// `blocks`.
    fn open_turn(&mut self, registry: GlobalToolRegistry, blocks: &Sender<RenderBlock>) {
        self.advertise_in(registry);
        self.turn_blocks = Some(blocks.downgrade());
        self.say_unavailable();
    }

    /// Say which configured servers have no tools here, and why: to the model
    /// in what `ToolSearch` answers, and to the person once for each server
    /// that failed. One that fails while no turn runs is told of in the next.
    fn say_unavailable(&mut self) {
        let mut servers = self.known_server_names();
        servers.retain(|server| self.qualified_tool_names_for_server(server).is_empty());
        if let Some(registry) = &self.advertised {
            registry.set_unavailable_mcp_servers(
                servers.iter().filter_map(|server| self.server_unavailable_message(server)).collect(),
            );
        }
        let Some(blocks) = self.turn_blocks.as_ref().and_then(WeakSender::upgrade) else {
            return;
        };
        for server in servers {
            if self.failures_told.contains(&server) {
                continue;
            }
            let Some(text) = self.server_failure_message(&server) else {
                continue;
            };
            let notice = RenderBlock::System {
                id: BlockIdGen::default().next(),
                level: SystemLevel::Warn,
                text,
            };
            if blocks.try_send(notice).is_ok() {
                self.failures_told.insert(server);
            }
        }
    }

    pub(crate) fn server_names(&self) -> Vec<String> {
        self.manager.server_names()
    }

    fn known_server_names(&self) -> Vec<String> {
        let mut names = BTreeSet::new();
        names.extend(self.manager.server_names());
        names.extend(self.pending_servers.iter().cloned());
        names.extend(self.discovery_errors.keys().cloned());
        names.extend(
            self.manager
                .unsupported_servers()
                .iter()
                .map(|server| server.server_name.clone()),
        );
        names.into_iter().collect()
    }

    /// Why a server failed, as one short line; `None` for one that did not.
    fn server_failure_message(&self, server_name: &str) -> Option<String> {
        if let Some(failure) = self.discovery_errors.get(server_name) {
            if failure.auth_pending {
                return Some(format!(
                    "MCP server `{server_name}` waits for its sign-in in the browser; its tools come with the next session"
                ));
            }
            // Most errors open with the server's name as well.
            let named = format!("MCP server `{server_name}` ");
            let reason = failure.message.strip_prefix(&named).unwrap_or(&failure.message);
            return Some(format!("{named}did not start: {}", short_reason(reason)));
        }
        self.manager
            .unsupported_servers()
            .iter()
            .find(|server| server.server_name == server_name)
            .map(|unsupported| {
                format!("MCP server `{server_name}` is unsupported: {}", unsupported.reason)
            })
    }

    fn server_unavailable_message(&self, server_name: &str) -> Option<String> {
        self.server_failure_message(server_name).or_else(|| {
            self.pending_servers.iter().any(|server| server == server_name).then(|| {
                format!(
                    "MCP server `{server_name}` is still discovering; try again after discovery completes"
                )
            })
        })
    }

    /// Refuse a request for a server the manager does not hold now, with the
    /// reason there is: the background pass has it out to list it, it failed,
    /// or zo cannot run it.
    fn refuse_while_out(&self, server_name: &str) -> Result<(), runtime::ToolError> {
        let held = self.manager.server_names().iter().any(|name| name == server_name);
        match self.server_unavailable_message(server_name).filter(|_| !held) {
            Some(message) => Err(bounded_tool_error(message)),
            None => Ok(()),
        }
    }

    /// Dispatch a runtime (MCP-surface) tool by name. The meta-tools —
    /// `ListMcpResourcesTool` / `ReadMcpResourceTool` — are zo surfaces, NOT
    /// server-provided tools, so they get bespoke handling here; every other
    /// name is an actual server tool routed to [`Self::call_tool`]. Shared by
    /// the serial [`crate::CliToolExecutor`] and the concurrent-dispatch path so
    /// both agree — otherwise a meta-tool routed through the concurrent path
    /// reaches `call_tool` and fails as "unknown MCP tool".
    ///
    /// `cancel` ends a call to a server's tool; a helper's call has none, for
    /// a helper goes on when the turn that started it stops.
    pub(crate) fn dispatch_runtime_tool(
        &mut self,
        tool_name: &str,
        value: serde_json::Value,
        cancel: Option<runtime::ToolCancelWatch>,
    ) -> Result<runtime::ToolExecutionResult, runtime::ToolError> {
        use crate::session::{ListMcpResourcesRequest, ReadMcpResourceRequest};
        match tool_name {
            "ListMcpResourcesTool" => {
                let input: ListMcpResourcesRequest =
                    serde_json::from_value(value).map_err(|error| {
                        bounded_tool_error(format!("invalid tool input JSON: {error}"))
                    })?;
                match input.server {
                    Some(server_name) => self.list_resources_for_server(&server_name),
                    None => self.list_resources_for_all_servers(),
                }
                .map(runtime::ToolExecutionResult::from)
            }
            "ReadMcpResourceTool" => {
                let input: ReadMcpResourceRequest =
                    serde_json::from_value(value).map_err(|error| {
                        bounded_tool_error(format!("invalid tool input JSON: {error}"))
                    })?;
                self.read_resource(&input.server, &input.uri).map(runtime::ToolExecutionResult::from)
            }
            _ => self.call_tool(tool_name, Some(value), cancel),
        }
    }

    pub(crate) fn call_tool(
        &mut self,
        qualified_tool_name: &str,
        arguments: Option<serde_json::Value>,
        cancel: Option<runtime::ToolCancelWatch>,
    ) -> Result<runtime::ToolExecutionResult, runtime::ToolError> {
        // Every step the manager takes for a call has a limit of its own, so
        // the call always comes back.
        let outcome = run_blocking(self.manager.call_tool(qualified_tool_name, arguments, cancel));
        // The call may have started a server this session opened on a
        // remembered listing, and found it offering something else.
        self.advertise_relisted();
        let response = outcome.map_err(|error| {
            // The background pass has the server out while it lists it again.
            let out = match &error {
                runtime::McpServerManagerError::UnknownServer { server_name } => {
                    self.server_unavailable_message(server_name)
                }
                _ => None,
            };
            bounded_tool_error(out.unwrap_or_else(|| error.to_string()))
        })?;
        if let Some(error) = response.error {
            return Err(bounded_tool_error(format!(
                "MCP tool `{qualified_tool_name}` returned JSON-RPC error: {} ({})",
                error.message, error.code
            )));
        }

        let mut result = response.result.ok_or_else(|| {
            bounded_tool_error(format!(
                "MCP tool `{qualified_tool_name}` returned no result payload"
            ))
        })?;
        // The model sees a picture (a screenshot, a generated image) as a
        // picture in this call's result. The text keeps a marker in place of
        // its base64, so the payload is not sent twice.
        let images = take_tool_call_images(&mut result);
        render_tool_call_result(qualified_tool_name, &result)
            .map(|text| runtime::ToolExecutionResult { text, surface: None, images })
    }

    /// Show the model what a server offers now, where its own answer differed
    /// from the listing this session opened on: the server's old tools leave
    /// the registry and its new ones enter it, exactly as a discovery that
    /// completes does ([`commit_discovered_unit`]). The manager routes the new
    /// set already. A session whose discovery has not begun has no registry
    /// here, and has advertised no server's tools yet.
    fn advertise_relisted(&mut self) {
        let relisted = self.manager.take_relisted();
        let Some(registry) = self.advertised.as_ref() else {
            return;
        };
        for server in relisted {
            let defs = splice_server_tools(
                registry.runtime_tool_definitions(),
                &server.old_names,
                &server.tools,
            );
            let _ = registry.set_runtime_tools(defs);
        }
    }

    /// The registry this session's MCP tools are advertised in.
    fn advertise_in(&mut self, registry: GlobalToolRegistry) {
        self.advertised = Some(registry);
    }

    pub(crate) fn list_resources_for_server(
        &mut self,
        server_name: &str,
    ) -> Result<String, runtime::ToolError> {
        self.refuse_while_out(server_name)?;
        let result = run_blocking(self.manager.list_resources(server_name))
            .map_err(|error| bounded_tool_error(error.to_string()))?;
        serde_json::to_string_pretty(&json!({
            "server": server_name,
            "resources": result.resources,
        }))
        .map_err(|error| bounded_tool_error(error.to_string()))
    }

    pub(crate) fn list_resources_for_all_servers(&mut self) -> Result<String, runtime::ToolError> {
        let mut resources = Vec::new();
        let mut failures = Vec::new();
        let live_servers = self.manager.server_names();

        for server_name in self.known_server_names() {
            if !live_servers.iter().any(|name| name == &server_name) {
                if let Some(message) = self.server_unavailable_message(&server_name) {
                    failures.push(json!({
                        "server": server_name,
                        "error": message,
                    }));
                    continue;
                }
            }

            match run_blocking(self.manager.list_resources(&server_name)) {
                Ok(result) => resources.push(json!({
                    "server": server_name,
                    "resources": result.resources,
                })),
                Err(error) => failures.push(json!({
                    "server": server_name,
                    "error": error.to_string(),
                })),
            }
        }

        if resources.is_empty() && !failures.is_empty() {
            let message = failures
                .iter()
                .filter_map(|failure| failure.get("error").and_then(serde_json::Value::as_str))
                .collect::<Vec<_>>()
                .join("; ");
            return Err(bounded_tool_error(message));
        }

        serde_json::to_string_pretty(&json!({
            "resources": resources,
            "failures": failures,
        }))
        .map_err(|error| bounded_tool_error(error.to_string()))
    }

    pub(crate) fn read_resource(
        &mut self,
        server_name: &str,
        uri: &str,
    ) -> Result<String, runtime::ToolError> {
        self.refuse_while_out(server_name)?;
        let result = run_blocking(self.manager.read_resource(server_name, uri))
            .map_err(|error| bounded_tool_error(error.to_string()))?;
        serde_json::to_string_pretty(&json!({
            "server": server_name,
            "contents": result.contents,
        }))
        .map_err(|error| bounded_tool_error(error.to_string()))
    }

    /// Qualified names the manager currently routes to `server` (by raw config
    /// name). Snapshotted before a refresh so the splice removes exactly that
    /// server's advertised tools.
    pub(crate) fn qualified_tool_names_for_server(&self, server: &str) -> Vec<String> {
        self.manager.qualified_tool_names_for_server(server)
    }

    /// Order `pending` fastest-`initialize`-first within each concurrency class
    /// (stdio before remote ties broken by timeout), the schedule the concurrent
    /// background discovery follows so a quick local server's tools surface
    /// before a slow OAuth/remote bridge's. Pure read.
    pub(crate) fn discovery_schedule(&self, pending: &[String]) -> Vec<(String, McpDiscoveryClass)> {
        let mut scheduled = pending
            .iter()
            .filter(|name| self.manager.server_names().iter().any(|known| known == *name))
            .map(|name| {
                (
                    name.clone(),
                    self.manager.discovery_class_for(name),
                    self.manager.initialize_timeout_ms_for(name),
                )
            })
            .collect::<Vec<_>>();
        // Stdio (cheaper, tighter cap) first, then remote; within each, fast
        // initialize first. A stable sort keeps config order for exact ties.
        scheduled.sort_by_key(|(_, class, timeout_ms)| {
            (matches!(class, McpDiscoveryClass::Remote), *timeout_ms)
        });
        scheduled
            .into_iter()
            .map(|(name, class, _)| (name, class))
            .collect()
    }

    /// Detach one pending server into a standalone single-server manager for
    /// off-lock concurrent discovery, snapshotting the routes it currently
    /// advertises (for the registry splice on completion). Returns `None` if the
    /// server is unknown or already detached. Brief-lock half of the concurrent
    /// path: the slow handshake then runs with **no** `RuntimeMcpState` lock
    /// held, so on-demand tool dispatch is never blocked behind a cold start.
    pub(crate) fn detach_pending_for_discovery(
        &mut self,
        server: &str,
    ) -> Option<DetachedDiscoveryUnit> {
        let old_names = self.manager.qualified_tool_names_for_server(server);
        let manager = self.manager.detach_for_discovery(server)?;
        Some(DetachedDiscoveryUnit {
            server: server.to_string(),
            manager,
            old_names,
        })
    }

    /// Commit a server whose detached discovery succeeded: re-absorb its live
    /// connection + fresh tools into the routing index, and clear it from the
    /// pending backlog. The
    /// caller splices the registry with `old_names`/`fresh` separately. Brief
    /// lock — the network round-trip already happened off-lock.
    pub(crate) fn absorb_discovered(
        &mut self,
        unit: DetachedDiscoveryUnit,
        fresh: &[ManagedMcpTool],
    ) {
        let DetachedDiscoveryUnit { server, manager, .. } = unit;
        let _ = self.manager.absorb_discovered(&server, manager, fresh);
        self.mark_server_ready(&server);
    }

    /// Commit a server whose detached discovery failed: re-attach the live entry
    /// (so a later turn can retry it) without touching routes, and record the
    /// classified failure — `failed` for a terminal failure, or `auth pending`
    /// for an interactive-OAuth bridge still waiting on the browser callback.
    /// Brief lock.
    ///
    /// A server whose tools the session already has goes on with those. It is
    /// asked again when it next says that they changed, not at every turn.
    pub(crate) fn reattach_failed_discovery(
        &mut self,
        unit: DetachedDiscoveryUnit,
        failure: DiscoveryFailure,
    ) {
        let DetachedDiscoveryUnit { server, manager, old_names } = unit;
        self.manager.reattach_detached(&server, manager);
        if old_names.is_empty() {
            self.record_discovery_failure(&server, failure);
        } else {
            self.mark_server_ready(&server);
        }
    }
}

/// A failure's `reason` on one line, short enough to be read at a glance. Of
/// an address only the host stays: the rest of it can hold a key.
fn short_reason(reason: &str) -> String {
    let words = reason
        .split_whitespace()
        .map(|word| {
            let Some((_, address)) = word.split_once("://") else {
                return word;
            };
            let host = address.split(['/', '?', '#']).next().unwrap_or_default();
            host.rsplit_once('@').map_or(host, |(_, host)| host)
        })
        .collect::<Vec<_>>()
        .join(" ");
    core_types::text::truncate_on_char_boundary(&words, 300, "…")
}

/// One pending MCP server detached from [`RuntimeMcpState`] for off-lock
/// concurrent discovery: its own single-server [`McpServerManager`] plus the
/// qualified tool names it advertised before the refresh (for the registry
/// splice). Re-absorbed via [`RuntimeMcpState::absorb_discovered`] on success or
/// [`RuntimeMcpState::reattach_failed_discovery`] on failure.
pub(crate) struct DetachedDiscoveryUnit {
    pub(crate) server: String,
    manager: McpServerManager,
    pub(crate) old_names: Vec<String>,
}

impl DetachedDiscoveryUnit {
    /// Learn this server's tools on the detached manager: from the listing an
    /// earlier session remembered, when one stands — the server is then not
    /// started — and otherwise by the full discovery (initialize → tools/list,
    /// with the existing reset/OAuth/timeout/pagination logic).
    /// Async and **lock-free** — run concurrently with other units under one
    /// `buffer_unordered`.
    pub(crate) async fn discover(
        &mut self,
    ) -> Result<Vec<ManagedMcpTool>, DiscoveryFailure> {
        let fresh = match self.manager.open_server_tools(&self.server).await {
            Ok(fresh) => fresh,
            Err(error) => {
                return Err(DiscoveryFailure::classify(&error, &self.manager, &self.server));
            }
        };
        Ok(fresh)
    }
}

/// Render a protocol-successful MCP `tools/call` result into the executor's
/// `Result<String, ToolError>`.
///
/// A JSON-RPC success can still carry a *tool-level* failure: per the MCP spec a
/// server signals an execution error with `isError: true` *inside* the result
/// (e.g. "file not found", "command exited non-zero"), not as a JSON-RPC error.
/// Returning that as `Ok` would mark the call successful — the model's tool
/// result would lose its `is_error` flag, `PostToolUse` hooks would fire as
/// success, and the TUI would render it green. So an `isError: true` result is
/// mapped to a [`runtime::ToolError`] carrying the result's text content (or the
/// full payload when it has none), making an MCP tool failure propagate exactly
/// like any builtin tool's. Pure, so the mapping is unit-testable without a live
/// MCP process.
fn render_tool_call_result(
    qualified_tool_name: &str,
    result: &runtime::McpToolCallResult,
) -> Result<String, runtime::ToolError> {
    let rendered = serde_json::to_string_pretty(result)
        .map_err(|error| bounded_tool_error(error.to_string()))?;
    if result.is_error == Some(true) {
        // The common MCP failure shape: a perfectly valid JSON-RPC response
        // whose *result* says `isError`. `detail` is whatever the server wrote
        // there, so it needs the same cap as the JSON-RPC error branch.
        let detail = mcp_tool_result_text(result).unwrap_or(rendered);
        return Err(bounded_tool_error(format!(
            "MCP tool `{qualified_tool_name}` reported an error: {detail}"
        )));
    }
    Ok(bounded_tool_output(rendered, qualified_tool_name))
}

/// The module's only SUCCESS-result constructor, mirroring
/// [`bounded_tool_error`]: caps the text at the global tool-output ceiling and
/// leaves the full result recoverable from the artifact store.
///
/// The error path has capped since it was written; the success path never did,
/// and the same sentence explains why it had to: the main session reaches MCP
/// through this module, not through the dispatch seam that caps builtin tools.
/// A server's success payload is as unbounded as its error message — r24a
/// measured 5,049,795 chars from one `evaluate_script` call — and unlike a
/// `read_file` envelope it gets no wire compression on the way out, so it is
/// carried by every later request of the session at full size.
///
/// Head+tail, the same shape as an over-cap bash result, because an MCP result's
/// tail is where a search's last rows and a script's final value live. Results
/// under the cap are returned unchanged, byte for byte.
fn bounded_tool_output(rendered: String, qualified_tool_name: &str) -> String {
    tools::bound_tool_output_text(rendered, qualified_tool_name, None)
}

/// The module's only tool-error constructor: caps the message and leaves the
/// full text recoverable from the artifact store.
///
/// The main session reaches MCP through this module, not through the tool
/// dispatch seam that caps builtin failures, so every error leaving here has to
/// apply the cap itself. Several shapes are server-controlled and bounded only
/// by the 32 MiB transport limit — a JSON-RPC `error.message`, the more common
/// case of a valid response whose result carries `isError`, a stored discovery
/// failure, and the joined per-server messages of a resource listing — and an
/// error tool result is exempt from historical wire compression, so uncapped
/// any of them would ride every later request at full size.
///
/// Every error return in this module goes through here rather than a selected
/// few, because "which of these strings can a server grow?" is exactly the
/// question that goes stale. Text already under the cap passes through
/// unchanged, so routing the fixed-message cases through it costs nothing.
fn bounded_tool_error(message: impl Into<String>) -> runtime::ToolError {
    runtime::ToolError::new(tools::bound_tool_error_text(message.into(), None))
}

/// What stands in the text of a tool result where a picture's base64 was. The
/// model receives the picture itself in the same result, so the (often large)
/// base64 in the text would only waste tokens.
const STAGED_IMAGE_MARKER: &str = "<image staged as an attached image>";

/// The same for an error the server answered: an error holds words only.
const UNSENT_IMAGE_MARKER: &str = "<image not shown: an error holds words only>";

/// Take the pictures out of an MCP tool result, each as the `(media_type,
/// base64)` pair [`runtime::ToolExecutionResult::images`] holds. Each image block
/// is kept in the result with its base64 replaced by [`staged_image_marker`], so
/// the text view notes that an image was returned without re-sending the payload
/// the model already gets as an attachment. Non-image blocks are untouched.
fn take_tool_call_images(result: &mut runtime::McpToolCallResult) -> Vec<(String, String)> {
    let mut images = Vec::new();
    let is_error = result.is_error == Some(true);
    for block in &mut result.content {
        if block.kind != "image" {
            continue;
        }
        // `data` (base64) is required for a usable image; skip malformed blocks.
        let Some(data) = block
            .data
            .get("data")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
        else {
            continue;
        };
        let media_type = block
            .data
            .get("mimeType")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("image/png")
            .to_string();
        let marker = if is_error { UNSENT_IMAGE_MARKER.to_string() } else { staged_image_marker(&data) };
        block.data.insert("data".to_string(), serde_json::Value::String(marker));
        images.push((media_type, data));
    }
    images
}

/// [`STAGED_IMAGE_MARKER`], with both sizes for a picture that goes out smaller
/// than the server made it: the model reads positions and small print off the
/// one it is shown.
fn staged_image_marker(data: &str) -> String {
    use base64::Engine as _;
    use runtime::image_guard::{guard_wire_image_base64, peek_dimensions, read_dimensions, WireImageOutcome};
    let sizes = match guard_wire_image_base64(data) {
        // The server's own size may stand behind a camera's notes or a colour
        // profile: read from the whole picture, which was just made smaller.
        WireImageOutcome::Rescaled { data_b64, .. } => base64::engine::general_purpose::STANDARD
            .decode(data)
            .ok()
            .and_then(|bytes| read_dimensions(&bytes))
            .zip(peek_dimensions(&data_b64)),
        WireImageOutcome::Keep | WireImageOutcome::Drop { .. } => None,
    };
    let Some(((width, height), (shown_width, shown_height))) = sizes else {
        return STAGED_IMAGE_MARKER.to_string();
    };
    format!(
        "<image staged as an attached image, made smaller from {width}x{height} to {shown_width}x{shown_height}>"
    )
}

/// Concatenate the `text` content blocks of an MCP tool result, so a tool-level
/// error can be surfaced as a plain message rather than the serialized payload.
/// A picture beside the text is named, not shown.
/// `None` when the result carries no text content (e.g. an image-only or
/// structured-only error), letting the caller fall back to the full rendering.
fn mcp_tool_result_text(result: &runtime::McpToolCallResult) -> Option<String> {
    let mut parts = result
        .content
        .iter()
        .filter(|block| block.kind == "text")
        .filter_map(|block| block.data.get("text").and_then(serde_json::Value::as_str))
        .collect::<Vec<_>>();
    if parts.is_empty() {
        return None;
    }
    if result.content.iter().any(|block| block.kind == "image") {
        parts.push(UNSENT_IMAGE_MARKER);
    }
    Some(parts.join("\n"))
}

/// Replace a single server's tools in a runtime tool set.
///
/// `old_names` are the qualified names the manager routed to that server before
/// the refresh (sourced from the routing index, keyed by the *raw* server name).
/// Removing by this exact set — rather than by a normalized `mcp__<server>__`
/// prefix — keeps a co-located server whose config name normalizes to the same
/// prefix from being collaterally stripped.
///
/// Fresh tools stand where the server's old ones stood, so a server that lists
/// the same tools again changes nothing. They are deduped by qualified name, so
/// the advertised set mirrors the manager's `tool_index` (a `BTreeMap` that
/// collapses two tool names which normalize to the same qualified name) and
/// [`GlobalToolRegistry::set_runtime_tools`] is never handed a server-driven
/// duplicate. Pure, so it can be tested without a live MCP process.
fn splice_server_tools(
    mut current: Vec<RuntimeToolDefinition>,
    old_names: &[String],
    fresh: &[ManagedMcpTool],
) -> Vec<RuntimeToolDefinition> {
    let place = current.iter().position(|def| old_names.contains(&def.name)).unwrap_or(current.len());
    let mut after = current.split_off(place);
    after.retain(|def| !old_names.contains(&def.name));
    for tool in fresh {
        if !current.iter().chain(&after).any(|def| def.name == tool.qualified_name) {
            current.push(mcp_runtime_tool_definition(tool));
        }
    }
    current.append(&mut after);
    current
}

pub(crate) type McpStateResult = (
    Option<Arc<Mutex<RuntimeMcpState>>>,
    Vec<RuntimeToolDefinition>,
);

pub(crate) fn build_runtime_mcp_state(runtime_config: &runtime::RuntimeConfig) -> McpStateResult {
    let Some(mcp_state) = RuntimeMcpState::new(runtime_config) else {
        return (None, Vec::new());
    };

    // Discovery is deferred to a background thread (see
    // `discover_pending_mcp_tools_in_background`), so at startup we advertise
    // only the always-available MCP meta-tools (ListMcpResources/ReadMcpResource).
    // Each server's own tools are spliced in as background discovery completes.
    let runtime_tools = if mcp_state.server_names().is_empty() {
        Vec::new()
    } else {
        mcp_wrapper_tool_definitions()
    };

    (Some(Arc::new(Mutex::new(mcp_state))), runtime_tools)
}

/// Clears a discovery pass's in-progress flag even when the pass panics.
///
/// The per-unit handshakes are individually `catch_unwind`-guarded, but a
/// panic anywhere OUTSIDE them (the registry splice, the commit lock path,
/// the `run_blocking` machinery) unwinds past the plain
/// `finish_pending_discovery` call, leaving `discovery_in_progress` stuck
/// `true` — after which every `begin_discovery` returns `None` and MCP
/// discovery is silently wedged for the rest of the session, with every
/// still-pending server shown as "Discovering" forever. Tying the reset to
/// `Drop` makes the flag unwind-safe.
struct DiscoveryPassGuard(Arc<Mutex<RuntimeMcpState>>);

impl Drop for DiscoveryPassGuard {
    fn drop(&mut self) {
        finish_pending_discovery(&self.0);
    }
}

pub(crate) fn discover_pending_mcp_tools_in_background(
    mcp_state: &Arc<Mutex<RuntimeMcpState>>,
    registry: GlobalToolRegistry,
    blocks: &Sender<RenderBlock>,
) {
    // The thread that opens the turn runs this. A call, a helper's too, holds
    // the servers until it ends; the turn does not wait for it, and the next
    // one lists what is pending.
    let pending = match mcp_state.try_lock() {
        Ok(state) => Some(state),
        Err(TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
        Err(TryLockError::WouldBlock) => None,
    }
    .and_then(|mut state| {
        state.open_turn(registry.clone(), blocks);
        state.begin_discovery()
    });
    let Some(pending) = pending else {
        return;
    };
    let thread_mcp_state = Arc::clone(mcp_state);
    let spawned = std::thread::Builder::new()
        .name("mcp-discovery".to_string())
        .spawn(move || {
            {
                let _finish = DiscoveryPassGuard(Arc::clone(&thread_mcp_state));
                discover_pending_mcp_tools(&thread_mcp_state, &registry, &pending);
            }
            say_which_servers_were_not_started(&thread_mcp_state);
            // The wait holds no claim on the session's servers: a session that
            // ends meanwhile takes them down itself, at once.
            let waiting = Arc::downgrade(&thread_mcp_state);
            drop(thread_mcp_state);
            release_unused_servers_after(&waiting, unused_server_grace());
        });
    // If the thread cannot spawn, clear the in-progress guard so a later turn or
    // command can retry discovery. Startup remains unaffected either way.
    if spawned.is_err() {
        finish_pending_discovery(mcp_state);
    }
}

/// Once discovery is done, name the servers it did not start because the
/// listing an earlier session remembered stood in for asking them. Stderr
/// reaches `zo-ide.log` on the TUI path; silent when every server was asked.
fn say_which_servers_were_not_started(mcp_state: &Arc<Mutex<RuntimeMcpState>>) {
    let unstarted = mcp_state
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .manager
        .listed_from_memory();
    if !unstarted.is_empty() {
        eprintln!(
            "[zo] mcp: opened on the tools {} server(s) listed before ({}) — each starts on its first call",
            unstarted.len(),
            unstarted.join(", ")
        );
    }
}

/// How long a discovered server may go unused before it is stopped. Long
/// enough for the turn that started discovery to reach for a server it was
/// opened to use; short against a session that runs for hours.
const UNUSED_SERVER_GRACE: std::time::Duration = std::time::Duration::from_secs(90);

/// The switch that keeps every discovered server running, as before
/// 2026-11-11: any value but empty, `0` or `false`. For a server that does
/// not come back cleanly when it is started a second time.
const KEEP_UNUSED_SERVERS_ENV: &str = "ZO_MCP_KEEP_UNUSED_SERVERS";

/// The switch that starts every server to list its tools as each session
/// opens, as before v1.1.143, instead of opening on the listing an earlier
/// session remembered: any value but empty, `0` or `false`. For a server
/// whose tools change between sessions without its launch changing, where a
/// day-old listing is too old.
const LIST_EVERY_SESSION_ENV: &str = "ZO_MCP_LIST_EVERY_SESSION";

/// Whether the switch `name` is on: set to anything but empty, `0` or `false`.
fn env_switch_is_on(name: &str) -> bool {
    std::env::var(name).is_ok_and(|value| {
        let value = value.trim();
        !(value.is_empty() || value == "0" || value.eq_ignore_ascii_case("false"))
    })
}

/// Whether a session opens on the tool listings earlier sessions remembered
/// under zo's home: unless [`LIST_EVERY_SESSION_ENV`] is on — and never in
/// this crate's unit tests, which would read and write the listings of
/// whoever runs them. A test that means to remember hands its manager a
/// folder of its own.
fn opens_on_remembered_listings() -> bool {
    !cfg!(test) && !env_switch_is_on(LIST_EVERY_SESSION_ENV)
}

/// [`UNUSED_SERVER_GRACE`], or `None` where [`KEEP_UNUSED_SERVERS_ENV`] is set.
fn unused_server_grace() -> Option<std::time::Duration> {
    (!env_switch_is_on(KEEP_UNUSED_SERVERS_ENV)).then_some(UNUSED_SERVER_GRACE)
}

/// Once `grace` has passed, stop the servers nothing has used. A session that
/// is gone by then has nothing left to stop.
fn release_unused_servers_after(
    mcp_state: &std::sync::Weak<Mutex<RuntimeMcpState>>,
    grace: Option<std::time::Duration>,
) {
    let Some(grace) = grace else {
        return;
    };
    std::thread::sleep(grace);
    let Some(mcp_state) = mcp_state.upgrade() else {
        return;
    };
    let released = mcp_state
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .release_unused_servers();
    if !released.is_empty() {
        // Stderr reaches zo.log on the TUI path and the terminal on a
        // headless run; silent when every server was used.
        eprintln!(
            "[zo] mcp: stopped {} unused server(s) ({}) — each starts again on its first call",
            released.len(),
            released.join(", ")
        );
    }
}

fn finish_pending_discovery(mcp_state: &Arc<Mutex<RuntimeMcpState>>) {
    mcp_state
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .finish_discovery();
}

/// Discover every `pending` MCP server **concurrently**, bounded per class
/// (stdio 3 / remote 20), splicing each server's tools into the shared registry
/// the moment it finishes. zo's analogue of Codex's `JoinSet`-per-server
/// startup and Claude Code's batched parallel connect: a slow OAuth/remote
/// bridge (`npx mcp-remote` for Atlassian, a cold `npx` start) no longer blocks
/// fast local stdio servers queued behind it — the single fix for "every MCP
/// server stuck discovering".
///
/// Lock discipline (the load-bearing invariant): the `RuntimeMcpState` lock is
/// held only briefly to detach each unit up front and to absorb each result as
/// it lands; the slow `initialize`/`tools/list` round-trips run entirely
/// off-lock on detached single-server managers. So on-demand MCP tool dispatch
/// (which takes the same blocking lock) is never stalled behind a multi-server
/// discovery budget — strictly better than the old serial loop, which still
/// held the lock for each server's full handshake.
fn detach_scheduled_discovery_units(
    mcp_state: &Arc<Mutex<RuntimeMcpState>>,
    pending: &[String],
) -> (Vec<DetachedDiscoveryUnit>, Vec<DetachedDiscoveryUnit>) {
    // Detach phase (brief lock): take each pending server fast-first by class so
    // a quick stdio server's tools surface before a slow remote bridge's.
    let schedule = {
        let state = mcp_state.lock().unwrap_or_else(PoisonError::into_inner);
        state.discovery_schedule(pending)
    };
    let mut stdio_units = Vec::new();
    let mut remote_units = Vec::new();
    let mut oauth_bridge_scheduled = false;
    for (server, class) in schedule {
        let unit = {
            let mut state = mcp_state.lock().unwrap_or_else(PoisonError::into_inner);
            if state
                .discovery_errors
                .get(&server)
                .is_some_and(|failure| failure.auth_pending)
            {
                // Do not auto-retry an interactive OAuth bridge that is already
                // waiting on browser auth; retrying respawns `mcp-remote` and
                // opens duplicate auth windows. The next session lists it.
                None
            } else if class == McpDiscoveryClass::Stdio
                && state.is_interactive_oauth_bridge(&server)
            {
                if oauth_bridge_scheduled {
                    // Only one browser-opening bridge per automatic pass. Leave
                    // the rest pending for the next turn's pass.
                    None
                } else {
                    oauth_bridge_scheduled = true;
                    state.detach_pending_for_discovery(&server)
                }
            } else {
                state.detach_pending_for_discovery(&server)
            }
        };
        let Some(unit) = unit else { continue };
        match class {
            McpDiscoveryClass::Stdio => stdio_units.push(unit),
            McpDiscoveryClass::Remote => remote_units.push(unit),
        }
    }
    (stdio_units, remote_units)
}

fn discover_pending_mcp_tools(
    mcp_state: &Arc<Mutex<RuntimeMcpState>>,
    registry: &GlobalToolRegistry,
    pending: &[String],
) {
    // The registry these tools are advertised in is also where a server that
    // later answers differently from its remembered listing is advertised
    // again (`RuntimeMcpState::advertise_relisted`).
    mcp_state
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .advertise_in(registry.clone());
    let (stdio_units, remote_units) = detach_scheduled_discovery_units(mcp_state, pending);

    // Concurrent phase (no lock): drive each class's handshakes under one
    // `buffer_unordered`, committing each result as it completes. One
    // `run_blocking` owns the whole batch, so the per-server futures interleave
    // cooperatively (IO-bound) without nesting runtimes.
    run_blocking(async {
        let stdio = run_discovery_class(
            mcp_state,
            registry,
            stdio_units,
            STDIO_DISCOVERY_CONCURRENCY,
        );
        let remote = run_discovery_class(
            mcp_state,
            registry,
            remote_units,
            REMOTE_DISCOVERY_CONCURRENCY,
        );
        join_discovery_class_futures(stdio, remote).await;
    });
}

async fn join_discovery_class_futures<S, R>(stdio: S, remote: R)
where
    S: Future<Output = ()>,
    R: Future<Output = ()>,
{
    futures_util::future::join(stdio, remote).await;
}

/// Per-class concurrency caps, mirroring Claude Code's
/// `MCP_SERVER_CONNECTION_BATCH_SIZE` (stdio, default 3) and
/// `MCP_REMOTE_SERVER_CONNECTION_BATCH_SIZE` (remote, default 20).
const STDIO_DISCOVERY_CONCURRENCY: usize = 3;
const REMOTE_DISCOVERY_CONCURRENCY: usize = 20;

/// Run one concurrency class's detached units with at most `cap` in flight,
/// committing each into shared state + registry as it finishes (so fast servers
/// land first regardless of completion order within the batch).
async fn run_discovery_class(
    mcp_state: &Arc<Mutex<RuntimeMcpState>>,
    registry: &GlobalToolRegistry,
    units: Vec<DetachedDiscoveryUnit>,
    cap: usize,
) {
    use futures_util::stream::{self, StreamExt};

    if units.is_empty() {
        return;
    }
    let mut in_flight = stream::iter(units.into_iter().map(discover_one_unit)).buffer_unordered(cap);
    while let Some(completed) = in_flight.next().await {
        commit_discovered_unit(mcp_state, registry, completed);
    }
}

/// The off-lock result of one server's discovery: the detached unit plus its
/// outcome (fresh tools, or a terminal error message). A panic inside
/// the handshake is caught and mapped to an `Err` so one malformed server can
/// never poison the whole batch — the same isolation the old serial
/// `catch_unwind` provided, now per concurrent task.
type DiscoveredUnit = (
    DetachedDiscoveryUnit,
    Result<Vec<ManagedMcpTool>, DiscoveryFailure>,
);

async fn discover_one_unit(mut unit: DetachedDiscoveryUnit) -> DiscoveredUnit {
    let future = std::panic::AssertUnwindSafe(unit.discover());
    let outcome = match futures_util::FutureExt::catch_unwind(future).await {
        Ok(Ok(found)) => Ok(found),
        Ok(Err(failure)) => Err(failure),
        Err(_panic) => Err(DiscoveryFailure::failed("discovery panicked")),
    };
    (unit, outcome)
}

/// Commit one completed unit under a brief lock: on success, absorb its
/// connection + tools, mark it ready, and splice the registry
/// so the model can call the new tools immediately; on failure, re-attach the
/// live entry and record the terminal `failed` status.
fn commit_discovered_unit(
    mcp_state: &Arc<Mutex<RuntimeMcpState>>,
    registry: &GlobalToolRegistry,
    (unit, outcome): DiscoveredUnit,
) {
    match outcome {
        Ok(fresh) => {
            let defs =
                splice_server_tools(registry.runtime_tool_definitions(), &unit.old_names, &fresh);
            let _ = registry.set_runtime_tools(defs);
            let mut state = mcp_state.lock().unwrap_or_else(PoisonError::into_inner);
            state.absorb_discovered(unit, &fresh);
        }
        Err(error) => {
            let mut state = mcp_state.lock().unwrap_or_else(PoisonError::into_inner);
            state.reattach_failed_discovery(unit, error);
        }
    }
}

fn mcp_runtime_tool_definition(tool: &runtime::ManagedMcpTool) -> RuntimeToolDefinition {
    RuntimeToolDefinition {
        name: tool.qualified_name.clone(),
        description: Some(
            tool.tool
                .description
                .clone()
                .unwrap_or_else(|| format!("Invoke MCP tool `{}`.", tool.qualified_name)),
        ),
        input_schema: tool
            .tool
            .input_schema
            .clone()
            .unwrap_or_else(|| json!({ "type": "object", "additionalProperties": true })),
        required_permission: permission_mode_for_mcp_tool(&tool.tool),
    }
}

fn mcp_wrapper_tool_definitions() -> Vec<RuntimeToolDefinition> {
    vec![
        RuntimeToolDefinition {
            name: "ListMcpResourcesTool".to_string(),
            description: Some(
                "List MCP resources from one configured server or from every connected server."
                    .to_string(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "server": { "type": "string" }
                },
                "additionalProperties": false
            }),
            required_permission: PermissionMode::ReadOnly,
        },
        RuntimeToolDefinition {
            name: "ReadMcpResourceTool".to_string(),
            description: Some("Read a specific MCP resource from a configured server.".to_string()),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "server": { "type": "string" },
                    "uri": { "type": "string" }
                },
                "required": ["server", "uri"],
                "additionalProperties": false
            }),
            required_permission: PermissionMode::ReadOnly,
        },
    ]
}

fn permission_mode_for_mcp_tool(tool: &McpTool) -> PermissionMode {
    let read_only = mcp_annotation_flag(tool, "readOnlyHint");
    let destructive = mcp_annotation_flag(tool, "destructiveHint");
    let open_world = mcp_annotation_flag(tool, "openWorldHint");

    if read_only && !destructive && !open_world {
        PermissionMode::ReadOnly
    } else if destructive || open_world {
        PermissionMode::DangerFullAccess
    } else {
        PermissionMode::WorkspaceWrite
    }
}

fn mcp_annotation_flag(tool: &McpTool, key: &str) -> bool {
    tool.annotations
        .as_ref()
        .and_then(|annotations| annotations.get(key))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::{
        DiscoveryFailure, DiscoveryPassGuard, GlobalToolRegistry, RuntimeMcpState,
        RuntimeToolDefinition, detach_scheduled_discovery_units, discover_pending_mcp_tools,
        discover_pending_mcp_tools_in_background, finish_pending_discovery, join_discovery_class_futures,
        mcp_tool_result_text, mcp_wrapper_tool_definitions, run_blocking,
        permission_mode_for_mcp_tool, release_unused_servers_after,
        render_tool_call_result,
        splice_server_tools,
        take_tool_call_images,
    };
    use runtime::{
        ManagedMcpTool, McpServerManager, McpTool, McpToolCallContent, McpToolCallResult,
        PermissionMode, mcp_tool_name,
    };
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex};

    fn managed_tool(server: &str, raw: &str) -> ManagedMcpTool {
        ManagedMcpTool {
            server_name: server.to_string(),
            qualified_name: mcp_tool_name(server, raw),
            raw_name: raw.to_string(),
            tool: McpTool {
                name: raw.to_string(),
                description: Some("tool".to_string()),
                input_schema: Some(json!({ "type": "object" })),
                annotations: None,
                meta: None,
            },
        }
    }

    fn runtime_def(name: &str) -> RuntimeToolDefinition {
        RuntimeToolDefinition {
            name: name.to_string(),
            description: None,
            input_schema: json!({ "type": "object" }),
            required_permission: PermissionMode::ReadOnly,
        }
    }

    fn stdio_server(command: &str, args: &[&str]) -> runtime::ScopedMcpServerConfig {
        runtime::ScopedMcpServerConfig {
            scope: runtime::ConfigSource::User,
            keychain_grant: None,
            config: runtime::McpServerConfig::Stdio(runtime::McpStdioServerConfig {
                command: command.to_string(),
                args: args.iter().map(ToString::to_string).collect(),
                env: std::collections::BTreeMap::new(),
                tool_call_timeout_ms: None,
            }),
        }
    }

    fn http_server(url: &str) -> runtime::ScopedMcpServerConfig {
        runtime::ScopedMcpServerConfig {
            scope: runtime::ConfigSource::User,
            keychain_grant: None,
            config: runtime::McpServerConfig::Http(runtime::McpRemoteServerConfig {
                url: url.to_string(),
                headers: std::collections::BTreeMap::new(),
                headers_helper: None,
                oauth: None,
                tool_call_timeout_ms: None,
            }),
        }
    }

    #[test]
    fn discovery_schedule_orders_fast_stdio_before_slow_bridge_and_remote_last() {
        // Background discovery must list the servers with a short handshake first
        // AND keep tighter-capped stdio ahead of remote, so a quick local server
        // surfaces before a slow OAuth bridge or a network server.
        let servers = std::collections::BTreeMap::from([
            ("zfast".to_string(), stdio_server("uvx", &["local-mcp"])),
            (
                "atlassian".to_string(),
                stdio_server("npx", &["-y", "mcp-remote", "https://mcp.atlassian.com/v1/sse"]),
            ),
            ("context7".to_string(), http_server("https://mcp.context7.com/mcp")),
        ]);
        let state = RuntimeMcpState::from_manager_for_test(McpServerManager::from_servers(&servers));

        let order = state
            .discovery_schedule(&state.pending_servers)
            .into_iter()
            .map(|(name, _)| name)
            .collect::<Vec<_>>();

        // `zfast` (plain stdio, short initialize) first despite sorting last
        // alphabetically; the `mcp-remote` bridge is still stdio but slower;
        // `context7` (remote) is last regardless of its timeout.
        assert_eq!(
            order,
            vec![
                "zfast".to_string(),
                "atlassian".to_string(),
                "context7".to_string()
            ]
        );
    }

    #[test]
    fn discovery_classes_run_concurrently_not_stdio_then_remote() {
        let events = Arc::new(Mutex::new(Vec::<&'static str>::new()));
        let stdio_events = Arc::clone(&events);
        let remote_events = Arc::clone(&events);

        run_blocking(async move {
            let slow_stdio = async move {
                stdio_events.lock().expect("events lock").push("stdio-start");
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                stdio_events.lock().expect("events lock").push("stdio-end");
            };
            let fast_remote = async move {
                remote_events.lock().expect("events lock").push("remote-start");
            };
            join_discovery_class_futures(slow_stdio, fast_remote).await;
        });

        let events = events.lock().expect("events lock");
        let remote_start = events
            .iter()
            .position(|event| *event == "remote-start")
            .expect("remote should start");
        let stdio_end = events
            .iter()
            .position(|event| *event == "stdio-end")
            .expect("stdio should finish");
        assert!(
            remote_start < stdio_end,
            "remote discovery must not wait for the stdio class to finish: {events:?}"
        );
    }


    #[test]
    fn automatic_discovery_detaches_at_most_one_oauth_bridge_per_pass() {
        let servers = std::collections::BTreeMap::from([
            (
                "atlassian".to_string(),
                stdio_server("npx", &["-y", "mcp-remote", "https://mcp.atlassian.com/v1/mcp"]),
            ),
            (
                "vercel".to_string(),
                stdio_server("npx", &["-y", "mcp-remote", "https://mcp.vercel.com/mcp"]),
            ),
            ("context7".to_string(), http_server("https://mcp.context7.com/mcp")),
        ]);
        let state = Arc::new(Mutex::new(RuntimeMcpState::from_manager_for_test(
            McpServerManager::from_servers(&servers),
        )));
        let pending = state.lock().expect("state").begin_discovery().expect("pending servers");

        let (stdio_units, remote_units) = detach_scheduled_discovery_units(&state, &pending);
        finish_pending_discovery(&state);

        assert_eq!(
            stdio_units
                .iter()
                .filter(|unit| matches!(unit.server.as_str(), "atlassian" | "vercel"))
                .count(),
            1,
            "automatic pass must not spawn multiple browser-auth mcp-remote bridges"
        );
        assert!(
            remote_units.iter().any(|unit| unit.server == "context7"),
            "true HTTP remote discovery should still start without waiting for stdio auth bridges"
        );
    }

    /// The wait after discovery holds no claim on the session: one that ended
    /// meanwhile is simply gone, and with the switch set there is no wait at
    /// all. A session with no servers has none to stop.
    #[test]
    fn releasing_unused_servers_asks_nothing_of_a_session_that_is_gone() {
        let state = Arc::new(Mutex::new(RuntimeMcpState::empty()));
        let waiting = Arc::downgrade(&state);

        release_unused_servers_after(&waiting, None);
        release_unused_servers_after(&waiting, Some(std::time::Duration::ZERO));
        assert!(state.lock().expect("state").release_unused_servers().is_empty());

        drop(state);
        release_unused_servers_after(&waiting, Some(std::time::Duration::ZERO));
        assert!(waiting.upgrade().is_none());
    }

    /// A local MCP server as a Python script, logging each request it is
    /// sent to `alpha.log` under `root`. It offers `echo` until the file
    /// `alpha.tools` is there, and the names in that file from then on — a
    /// server whose tools change while its launch stays the same. Tools
    /// that changed since it listed them it announces ahead of its answer to
    /// a call.
    fn changing_server(root: &std::path::Path) -> runtime::ScopedMcpServerConfig {
        let script = root.join("server.py");
        let lines = [
            "import json, os, sys",
            "log, tools_file = os.environ['MCP_LOG_PATH'], os.environ['MCP_TOOLS_FILE']",
            "offered = lambda: open(tools_file, encoding='utf-8').read().split() if os.path.exists(tools_file) else ['echo']",
            "listed = None",
            "for line in sys.stdin:",
            "    if not line.strip():",
            "        continue",
            "    request = json.loads(line)",
            "    if 'id' not in request:",
            "        continue",
            "    method = request['method']",
            "    with open(log, 'a', encoding='utf-8') as handle:",
            "        handle.write(method + '\\n')",
            "    if method == 'initialize':",
            "        result = {'protocolVersion': request['params']['protocolVersion'], 'capabilities': {'tools': {}}, 'serverInfo': {'name': 'alpha', 'version': '1'}}",
            "    elif method == 'tools/list':",
            "        listed = offered()",
            "        result = {'tools': [{'name': name, 'description': name, 'inputSchema': {'type': 'object', 'properties': {}}} for name in listed]}",
            "    else:",
            "        if offered() != listed:",
            "            sys.stdout.write(json.dumps({'jsonrpc': '2.0', 'method': 'notifications/tools/list_changed'}) + '\\n')",
            "        result = {'content': [{'type': 'text', 'text': 'done'}, {'type': 'image', 'data': 'QUJD', 'mimeType': 'image/png'}], 'isError': False}",
            "    sys.stdout.write(json.dumps({'jsonrpc': '2.0', 'id': request['id'], 'result': result}) + '\\n')",
            "    sys.stdout.flush()",
            "",
        ];
        std::fs::write(&script, lines.join("\n")).expect("write the server script");
        let path = |name: &str| root.join(name).to_string_lossy().into_owned();
        runtime::ScopedMcpServerConfig {
            scope: runtime::ConfigSource::User,
            keychain_grant: None,
            config: runtime::McpServerConfig::Stdio(runtime::McpStdioServerConfig {
                command: "python3".to_string(),
                args: vec![path("server.py")],
                env: std::collections::BTreeMap::from([
                    ("MCP_LOG_PATH".to_string(), path("alpha.log")),
                    ("MCP_TOOLS_FILE".to_string(), path("alpha.tools")),
                ]),
                tool_call_timeout_ms: None,
            }),
        }
    }

    /// A session opens on the listing an earlier one remembered: its
    /// discovery advertises those tools and starts no server. The first call
    /// starts the server, which offers something else by now — the call to
    /// the tool that is gone is refused, and the registry shows what the
    /// server has.
    #[test]
    fn a_session_opens_on_a_remembered_listing_and_advertises_what_its_first_call_finds() {
        let root = std::env::temp_dir().join(format!("zo-mcp-session-listing-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("the test folder");
        let servers =
            std::collections::BTreeMap::from([("alpha".to_string(), changing_server(&root))]);
        let listings = runtime::mcp_tool_listings::ToolListings {
            dir: root.join("listings"),
            stands_for: runtime::mcp_tool_listings::LISTING_STANDS_FOR,
        };
        let asked = || -> Vec<String> {
            std::fs::read_to_string(root.join("alpha.log"))
                .map(|text| text.lines().map(str::to_string).collect())
                .unwrap_or_default()
        };
        let advertised = |registry: &GlobalToolRegistry| -> Vec<String> {
            registry.runtime_tool_definitions().into_iter().map(|def| def.name).collect()
        };

        // An earlier session lists the server; then the server changes.
        let mut earlier = McpServerManager::from_servers(&servers);
        earlier.remember_tool_listings(listings.clone());
        run_blocking(earlier.open_server_tools("alpha")).expect("the earlier session lists");
        run_blocking(earlier.shutdown()).expect("shutdown");
        std::fs::write(root.join("alpha.tools"), "search").expect("the server's new tools");
        assert_eq!(asked(), ["initialize", "tools/list"]);

        // This session's discovery advertises what was remembered.
        let mut manager = McpServerManager::from_servers(&servers);
        manager.remember_tool_listings(listings);
        let state = Arc::new(Mutex::new(RuntimeMcpState::from_manager_for_test(manager)));
        let registry = GlobalToolRegistry::builtin();
        let pending = state.lock().expect("state").begin_discovery().expect("a pending server");
        discover_pending_mcp_tools(&state, &registry, &pending);
        finish_pending_discovery(&state);
        assert_eq!(advertised(&registry), [mcp_tool_name("alpha", "echo")]);
        assert_eq!(asked(), ["initialize", "tools/list"], "no server was started to list");

        // The first call starts the server and finds `echo` gone.
        let refused = state
            .lock()
            .expect("state")
            .call_tool(&mcp_tool_name("alpha", "echo"), Some(json!({})), None)
            .expect_err("the server no longer has the tool");
        assert!(refused.to_string().contains("echo"), "{refused}");
        assert_eq!(advertised(&registry), [mcp_tool_name("alpha", "search")]);
        assert_eq!(
            asked(),
            ["initialize", "tools/list", "initialize", "tools/list"],
            "the server was asked and the call was not sent"
        );

        let done = state
            .lock()
            .expect("state")
            .call_tool(&mcp_tool_name("alpha", "search"), Some(json!({})), None)
            .expect("the tool the server has now");
        assert!(done.text.contains("done") && !done.text.contains("QUJD"), "{}", done.text);
        assert_eq!(done.images, [("image/png".to_string(), "QUJD".to_string())], "its picture is in its own result");
        assert_eq!(asked().len(), 5, "one call, and no more questions");

        state.lock().expect("state").shutdown().expect("shutdown");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A server says in the middle of a session that its tools changed. The
    /// start of the next turn asks it — the server, not the listing remembered
    /// of it — and the turn after that has nothing to ask.
    #[test]
    fn a_server_that_says_its_tools_changed_is_listed_again_as_the_next_turn_starts() {
        let root = std::env::temp_dir().join(format!("zo-mcp-session-changed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("the test folder");
        let mut manager = McpServerManager::from_servers(&std::collections::BTreeMap::from([(
            "alpha".to_string(),
            changing_server(&root),
        )]));
        manager.remember_tool_listings(runtime::mcp_tool_listings::ToolListings {
            dir: root.join("listings"),
            stands_for: runtime::mcp_tool_listings::LISTING_STANDS_FOR,
        });
        let state = Arc::new(Mutex::new(RuntimeMcpState::from_manager_for_test(manager)));
        let registry = GlobalToolRegistry::builtin();
        let start_turn = || {
            let pending = state.lock().expect("state").begin_discovery().unwrap_or_default();
            if !pending.is_empty() {
                discover_pending_mcp_tools(&state, &registry, &pending);
                finish_pending_discovery(&state);
            }
            pending
        };
        let call = |tool: &str| {
            state.lock().expect("state").call_tool(&mcp_tool_name("alpha", tool), Some(json!({})), None)
        };

        assert_eq!(start_turn(), ["alpha"]);
        std::fs::write(root.join("alpha.tools"), "echo search").expect("the server's new tools");
        call("echo").expect("the answer the notice comes with");
        call("search").expect_err("a tool of the next turn");

        assert_eq!(start_turn(), ["alpha"], "the server said so");
        call("search").expect("the tool the server gained");
        let advertised: Vec<String> =
            registry.runtime_tool_definitions().into_iter().map(|def| def.name).collect();
        assert_eq!(advertised, [mcp_tool_name("alpha", "echo"), mcp_tool_name("alpha", "search")]);

        assert!(start_turn().is_empty(), "nothing was said since");
        let asked = std::fs::read_to_string(root.join("alpha.log")).expect("the server's log");
        assert_eq!(
            asked.lines().collect::<Vec<_>>(),
            ["initialize", "tools/list", "tools/call", "tools/list", "tools/call"],
            "the running server was asked once more"
        );

        state.lock().expect("state").shutdown().expect("shutdown");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// What denies an MCP tool — a rule in full access, where nobody is asked,
    /// or a launch flag — denies it by every road a call can take, through both
    /// dispatchers: its server never gets the call.
    #[test]
    fn a_denied_mcp_tool_stays_denied_on_every_road() {
        use runtime::ToolExecutor;

        let root = std::env::temp_dir().join(format!("zo-mcp-session-denied-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("the test folder");
        let state = Arc::new(Mutex::new(RuntimeMcpState::from_manager_for_test(
            McpServerManager::from_servers(&std::collections::BTreeMap::from([(
                "alpha".to_string(),
                changing_server(&root),
            )])),
        )));
        let registry = GlobalToolRegistry::builtin();
        registry.set_runtime_tools(mcp_wrapper_tool_definitions()).expect("zo's own MCP tools");
        let pending = state.lock().expect("state").begin_discovery().expect("a pending server");
        discover_pending_mcp_tools(&state, &registry, &pending);
        finish_pending_discovery(&state);

        let turn_list = Arc::new(Mutex::new(None));
        let live = |off: Option<&crate::DisallowedToolSet>, name: &str, input: &str| {
            crate::runtime_support::dispatch_concurrent_tool(
                &registry, None, off, &turn_list, Some(&state), None, name, input,
            )
        };
        let serial = |off: Option<&crate::DisallowedToolSet>, name: &str, input: &str| {
            crate::CliToolExecutor::new(None, off.cloned(), registry.clone(), Some(Arc::clone(&state)))
                .execute(name, input)
        };
        let server_was_called = || {
            std::fs::read_to_string(root.join("alpha.log"))
                .expect("the server's log")
                .contains("tools/call")
        };

        let denied = mcp_tool_name("alpha", "echo");
        let off = crate::DisallowedToolSet::from([denied.clone()]);
        let policy = runtime::PermissionPolicy::new(PermissionMode::DangerFullAccess).with_permission_rules(
            &runtime::RuntimePermissionRuleConfig::new(Vec::new(), vec![denied.clone()], Vec::new()),
        );
        let named_in_the_input = json!({ "qualifiedName": denied, "arguments": {} });
        for (name, input) in [
            (denied.as_str(), json!({})),
            ("CapabilityInvoke", json!({ "name": denied, "input": {} })),
            ("MCPTool", named_in_the_input.clone()),
            ("CapabilityInvoke", json!({ "name": "MCPTool", "input": named_in_the_input })),
        ] {
            let input = input.to_string();
            // The rules are asked first; a call they allow goes to a dispatcher.
            if policy.authorize(name, &input, None) == runtime::PermissionOutcome::Allow {
                let _ = live(None, name, &input);
                let _ = serial(None, name, &input);
            }
            assert!(!server_was_called(), "past the rule: {name} {input}");
            live(Some(&off), name, &input).expect_err("the flag turned the tool off");
            serial(Some(&off), name, &input).expect_err("the flag turned the tool off");
            assert!(!server_was_called(), "past the flag: {name} {input}");
        }

        live(None, &denied, "{}").expect("the tool runs where nothing denies it");
        assert!(server_was_called());

        state.lock().expect("state").shutdown().expect("shutdown");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Esc ends the MCP call the turn waits for: the servers are free again, the
    /// server is told which call was given up, and the same running server
    /// answers the next call.
    #[test]
    fn a_stopped_turn_ends_its_mcp_call_and_leaves_the_server_running() {
        let root = std::env::temp_dir().join(format!("zo-mcp-session-stopped-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("the test folder");
        let mut server = changing_server(&root);
        let runtime::McpServerConfig::Stdio(config) = &mut server.config else {
            unreachable!("a local server");
        };
        // Answers every request but a call to `hold`, and logs what it is sent
        // with the number of the request it is about.
        let lines = [
            "import json, os, sys",
            "for line in sys.stdin:",
            "    sent = json.loads(line)",
            "    params = sent.get('params') or {}",
            "    with open(os.environ['MCP_LOG_PATH'], 'a', encoding='utf-8') as log:",
            "        log.write(f\"{sent['method']} {sent.get('id', params.get('requestId'))}\\n\")",
            "    if 'id' not in sent or params.get('name') == 'hold':",
            "        continue",
            "    result = {'content': [{'type': 'text', 'text': 'done'}]}",
            "    if sent['method'] == 'initialize':",
            "        result = {'protocolVersion': params['protocolVersion'], 'capabilities': {'tools': {}}, 'serverInfo': {'name': 'alpha', 'version': '1'}}",
            "    if sent['method'] == 'tools/list':",
            "        result = {'tools': [{'name': name, 'inputSchema': {'type': 'object'}} for name in ('hold', 'echo')]}",
            "    print(json.dumps({'jsonrpc': '2.0', 'id': sent['id'], 'result': result}), flush=True)",
            "",
        ];
        std::fs::write(&config.args[0], lines.join("\n")).expect("write the server script");
        let sent = || std::fs::read_to_string(root.join("alpha.log")).unwrap_or_default();

        let state = Arc::new(Mutex::new(RuntimeMcpState::from_manager_for_test(
            McpServerManager::from_servers(&std::collections::BTreeMap::from([(
                "alpha".to_string(),
                server,
            )])),
        )));
        let registry = GlobalToolRegistry::builtin();
        let pending = state.lock().expect("state").begin_discovery().expect("a pending server");
        discover_pending_mcp_tools(&state, &registry, &pending);
        finish_pending_discovery(&state);
        let esc = runtime::ToolCancelSignal::new();
        registry.context().set_tool_cancel_signal(Some(esc.clone()));

        let (ended_tx, ended_rx) = std::sync::mpsc::channel();
        let (turn_registry, turn_state) = (registry.clone(), Arc::clone(&state));
        let call = move |tool: &str| {
            crate::runtime_support::dispatch_concurrent_tool(
                &turn_registry,
                None,
                None,
                &Arc::new(Mutex::new(None)),
                Some(&turn_state),
                None,
                &mcp_tool_name("alpha", tool),
                "{}",
            )
        };
        let next = call.clone();
        std::thread::spawn(move || ended_tx.send(call("hold").is_err()));
        for _ in 0..4000 {
            if sent().contains("tools/call") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        esc.cancel_running_tools();
        let gave_up = ended_rx.recv_timeout(std::time::Duration::from_secs(20)).expect("Esc ends the call");
        assert!(gave_up);

        next("echo").expect("the next call is answered");
        let sent = sent();
        let about = |method: &str| -> Vec<&str> {
            sent.lines().filter_map(|line| line.strip_prefix(method)).collect()
        };
        assert_eq!(about("notifications/cancelled ")[..], about("tools/call ")[..1], "{sent}");
        assert_eq!(about("initialize ").len(), 1, "the server was not started again: {sent}");

        state.lock().expect("state").shutdown().expect("shutdown");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// While the background pass has a server out to list it again, its tools
    /// are still routed: a call to one says to try again, not that there is no
    /// such server.
    #[test]
    fn a_call_to_a_server_that_is_being_listed_again_says_to_try_again() {
        let mut state = RuntimeMcpState::from_manager_for_test(McpServerManager::from_servers(
            &std::collections::BTreeMap::from([("alpha".to_string(), stdio_server("unused", &[]))]),
        ));
        let unit = state.detach_pending_for_discovery("alpha").expect("a pending server");
        state.absorb_discovered(unit, &[managed_tool("alpha", "echo")]);
        state.pending_servers.push("alpha".to_string());
        let _out = state.detach_pending_for_discovery("alpha").expect("the server again");

        let refused = state
            .call_tool(&mcp_tool_name("alpha", "echo"), None, None)
            .expect_err("the server is out");
        assert!(refused.to_string().contains("try again"), "{refused}");
        assert!(state.discovery_errors.is_empty(), "nothing failed");
    }

    /// A server that does not start is told of: to the person as one warning,
    /// not at every turn that tries it again, and to the model in what
    /// `ToolSearch` answers. No turn hears it when none runs; the next one does.
    #[test]
    fn a_server_that_does_not_start_is_told_to_the_person_once_and_to_the_model() {
        use runtime::message_stream::{RenderBlock, SystemLevel};

        let server = |name: &str| (name.to_string(), stdio_server("unused", &[]));
        let mut state = RuntimeMcpState::from_manager_for_test(McpServerManager::from_servers(
            &std::collections::BTreeMap::from([server("alpha"), server("beta")]),
        ));
        let registry = GlobalToolRegistry::builtin();
        let searched = || {
            registry
                .execute("ToolSearch", &json!({ "query": "select:Jev" }))
                .expect("a search answers")
        };
        let fail = |state: &mut RuntimeMcpState, name: &str, reason: &str| {
            let unit = state.detach_pending_for_discovery(name).expect("a pending server");
            state.reattach_failed_discovery(unit, DiscoveryFailure::failed(reason));
        };
        let told = |rx: &mut tokio::sync::mpsc::Receiver<RenderBlock>| {
            let mut told = Vec::new();
            while let Ok(RenderBlock::System { level: SystemLevel::Warn, text, .. }) = rx.try_recv() {
                told.push(text);
            }
            told
        };

        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        state.open_turn(registry.clone(), &tx);
        assert!(told(&mut rx).is_empty(), "nothing failed yet");
        assert!(searched().contains("`alpha` is still discovering"), "{}", searched());

        let reason = "MCP server `alpha` transport failed during initialize:\nno answer from \
            https://dev:secret@mcp.example.com/key?token=secret";
        fail(&mut state, "alpha", reason);
        let line = "MCP server `alpha` did not start: transport failed during initialize: \
            no answer from mcp.example.com";
        assert_eq!(told(&mut rx), [line]);
        assert!(searched().contains(line), "{}", searched());
        assert!(searched().contains("`beta` is still discovering"), "{}", searched());

        // The turn ends; another server fails where no turn hears it.
        drop(tx);
        fail(&mut state, "beta", "too slow");
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        state.open_turn(registry.clone(), &tx);
        fail(&mut state, "alpha", reason);
        assert_eq!(told(&mut rx), ["MCP server `beta` did not start: too slow"]);

        let unit = state.detach_pending_for_discovery("alpha").expect("a pending server");
        state.absorb_discovered(unit, &[managed_tool("alpha", "echo")]);
        assert!(!searched().contains("`alpha`"), "{}", searched());
    }

    /// A call that holds the servers — a helper's, or one of the turn before —
    /// does not hold the turn that opens now. The next turn lists them.
    #[test]
    fn a_turn_opens_while_a_call_holds_the_servers() {
        let state = Arc::new(Mutex::new(RuntimeMcpState::from_manager_for_test(
            McpServerManager::from_servers(&std::collections::BTreeMap::from([(
                "alpha".to_string(),
                stdio_server("unused", &[]),
            )])),
        )));
        let registry = GlobalToolRegistry::builtin();
        let (opened_tx, opened_rx) = std::sync::mpsc::channel();

        let call = state.lock().expect("state");
        let turn_state = Arc::clone(&state);
        let turn = std::thread::spawn(move || {
            let (blocks, _shown) = tokio::sync::mpsc::channel(8);
            discover_pending_mcp_tools_in_background(&turn_state, registry, &blocks);
            opened_tx.send(()).expect("the test waits for the turn");
        });
        let opened = opened_rx.recv_timeout(std::time::Duration::from_secs(2));
        drop(call);
        turn.join().expect("the turn's thread");

        opened.expect("the turn opened while the call ran");
        assert!(state.lock().expect("state").begin_discovery().is_some(), "the next turn lists the server");
    }

    /// A second listing that fails leaves the session the tools of the first,
    /// and the server is not asked at every turn from then on. A server that
    /// never listed any stays to be asked.
    #[test]
    fn a_second_listing_that_fails_keeps_the_tools_of_the_first() {
        let server = |name: &str| (name.to_string(), stdio_server("unused", &[]));
        let mut state = RuntimeMcpState::from_manager_for_test(McpServerManager::from_servers(
            &std::collections::BTreeMap::from([server("alpha"), server("beta")]),
        ));
        let unit = state.detach_pending_for_discovery("alpha").expect("a pending server");
        state.absorb_discovered(unit, &[managed_tool("alpha", "echo")]);
        state.pending_servers.push("alpha".to_string());

        for name in ["alpha", "beta"] {
            let unit = state.detach_pending_for_discovery(name).expect("a pending server");
            state.reattach_failed_discovery(unit, DiscoveryFailure::failed("too slow"));
        }

        assert_eq!(state.qualified_tool_names_for_server("alpha"), [mcp_tool_name("alpha", "echo")]);
        assert_eq!(state.pending_servers, ["beta"]);
        assert_eq!(state.discovery_errors.keys().collect::<Vec<_>>(), ["beta"]);
    }

    #[test]
    fn discovery_pass_guard_clears_in_progress_on_panic() {
        let servers = std::collections::BTreeMap::from([(
            "context7".to_string(),
            http_server("https://mcp.context7.com/mcp"),
        )]);
        let state = Arc::new(Mutex::new(RuntimeMcpState::from_manager_for_test(
            McpServerManager::from_servers(&servers),
        )));
        state.lock().expect("state").begin_discovery().expect("pending servers");

        // A panic OUTSIDE the per-unit catch_unwind (registry splice, commit
        // path, run_blocking machinery) unwinds the pass. The guard must still
        // clear the in-progress flag, or begin_discovery returns None for the
        // rest of the session and MCP discovery is silently wedged.
        let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _finish = DiscoveryPassGuard(Arc::clone(&state));
            panic!("discovery pass blew up outside the per-unit guard");
        }));
        assert!(unwound.is_err(), "the pass must actually have panicked");

        let retried = state.lock().expect("state").begin_discovery();
        assert!(
            retried.is_some(),
            "a later pass must be able to start after a panicked one"
        );
        finish_pending_discovery(&state);
    }


    #[test]
    fn splice_replaces_only_target_server_and_keeps_the_rest() {
        let current = vec![
            runtime_def(&mcp_tool_name("srv", "old")),
            runtime_def(&mcp_tool_name("other", "keep")),
            runtime_def("ListMcpResourcesTool"),
        ];
        let old_names = vec![mcp_tool_name("srv", "old")];
        let fresh = vec![managed_tool("srv", "new1"), managed_tool("srv", "new2")];

        let names = splice_server_tools(current, &old_names, &fresh)
            .into_iter()
            .map(|def| def.name)
            .collect::<Vec<_>>();

        assert!(
            !names.contains(&mcp_tool_name("srv", "old")),
            "the changed server's stale tool is dropped"
        );
        assert!(names.contains(&mcp_tool_name("srv", "new1")));
        assert!(names.contains(&mcp_tool_name("srv", "new2")));
        assert!(
            names.contains(&mcp_tool_name("other", "keep")),
            "another server's tools are preserved"
        );
        assert!(
            names.contains(&"ListMcpResourcesTool".to_string()),
            "zo's own MCP tools are preserved"
        );
    }

    /// A server that lists the same tools again moves none of them: a request
    /// that carries the definitions stays as it was.
    #[test]
    fn splicing_the_same_listing_again_changes_nothing() {
        let same = [managed_tool("srv", "a"), managed_tool("srv", "b")];
        let names = same.iter().map(|tool| tool.qualified_name.clone()).collect::<Vec<_>>();
        let mut current = vec![runtime_def("ListMcpResourcesTool")];
        current.extend(splice_server_tools(Vec::new(), &[], &same));
        current.push(runtime_def(&mcp_tool_name("other", "keep")));

        assert_eq!(splice_server_tools(current.clone(), &names, &same), current);
    }

    #[test]
    fn splice_dedups_fresh_tools_that_normalize_to_the_same_name() {
        // A server advertising `a.b` and `a_b` collapses both to `mcp__srv__a_b`,
        // exactly as the manager's tool_index BTreeMap does. The advertised set
        // must carry ONE entry so set_runtime_tools is never handed a duplicate
        // (which would atomically reject the whole refresh, suppressing even
        // valid new tools).
        let colliding = mcp_tool_name("srv", "a.b");
        assert_eq!(
            colliding,
            mcp_tool_name("srv", "a_b"),
            "precondition: names collide"
        );
        let fresh = vec![managed_tool("srv", "a.b"), managed_tool("srv", "a_b")];

        let count = splice_server_tools(Vec::new(), &[], &fresh)
            .into_iter()
            .filter(|def| def.name == colliding)
            .count();

        assert_eq!(
            count, 1,
            "normalization-colliding fresh tools collapse to one def"
        );
    }

    #[test]
    fn splice_uses_exact_old_names_so_a_co_located_server_survives() {
        // Two server configs whose names normalize to the same prefix
        // (`foo.bar` and `foo_bar` -> `mcp__foo_bar__`) coexist with distinct
        // tools. Refreshing one must NOT strip the other's advertised tool —
        // removal is by the exact routed names of the changed server only.
        let changed_tool = mcp_tool_name("foo.bar", "x"); // mcp__foo_bar__x
        let neighbor_tool = mcp_tool_name("foo_bar", "y"); // mcp__foo_bar__y
        assert_ne!(changed_tool, neighbor_tool, "precondition: distinct tools");
        let current = vec![runtime_def(&changed_tool), runtime_def(&neighbor_tool)];
        let old_names = vec![changed_tool.clone()]; // only the changed server's route
        let fresh = vec![managed_tool("foo.bar", "x2")];

        let names = splice_server_tools(current, &old_names, &fresh)
            .into_iter()
            .map(|def| def.name)
            .collect::<Vec<_>>();

        assert!(
            !names.contains(&changed_tool),
            "changed server's old tool replaced"
        );
        assert!(
            names.contains(&mcp_tool_name("foo.bar", "x2")),
            "changed server's new tool added"
        );
        assert!(
            names.contains(&neighbor_tool),
            "the prefix-colliding co-located server is not collaterally stripped"
        );
    }

    fn tool_with_annotations(annotations: serde_json::Value) -> McpTool {
        McpTool {
            name: "example".to_string(),
            description: None,
            input_schema: None,
            annotations: Some(annotations),
            meta: None,
        }
    }

    #[test]
    fn permission_mode_prefers_read_only_hint_when_safe() {
        let tool = tool_with_annotations(json!({ "readOnlyHint": true }));
        assert_eq!(
            permission_mode_for_mcp_tool(&tool),
            PermissionMode::ReadOnly
        );
    }

    #[test]
    fn permission_mode_escalates_for_destructive_or_open_world_tools() {
        let destructive = tool_with_annotations(json!({ "destructiveHint": true }));
        let open_world = tool_with_annotations(json!({ "openWorldHint": true }));
        assert_eq!(
            permission_mode_for_mcp_tool(&destructive),
            PermissionMode::DangerFullAccess
        );
        assert_eq!(
            permission_mode_for_mcp_tool(&open_world),
            PermissionMode::DangerFullAccess
        );
    }

    #[test]
    fn permission_mode_defaults_to_workspace_write_without_hints() {
        let tool = tool_with_annotations(json!({}));
        assert_eq!(
            permission_mode_for_mcp_tool(&tool),
            PermissionMode::WorkspaceWrite
        );
    }


    #[test]
    fn wrapper_tool_definitions_preserve_expected_surface() {
        let defs = mcp_wrapper_tool_definitions();
        let names = defs.iter().map(|def| def.name.as_str()).collect::<Vec<_>>();
        assert_eq!(names, vec!["ListMcpResourcesTool", "ReadMcpResourceTool"]);
    }


    fn text_content(text: &str) -> McpToolCallContent {
        McpToolCallContent {
            kind: "text".to_string(),
            data: std::collections::BTreeMap::from([("text".to_string(), json!(text))]),
        }
    }

    fn tool_result(content: Vec<McpToolCallContent>, is_error: Option<bool>) -> McpToolCallResult {
        McpToolCallResult {
            content,
            structured_content: None,
            is_error,
            meta: None,
        }
    }

    fn image_content(data: Option<&str>, mime: Option<&str>) -> McpToolCallContent {
        let mut map = std::collections::BTreeMap::new();
        if let Some(data) = data {
            map.insert("data".to_string(), json!(data));
        }
        if let Some(mime) = mime {
            map.insert("mimeType".to_string(), json!(mime));
        }
        McpToolCallContent {
            kind: "image".to_string(),
            data: map,
        }
    }

    #[test]
    fn render_tool_call_result_passes_success_through() {
        let result = tool_result(vec![text_content("hello")], Some(false));
        let rendered =
            render_tool_call_result("mcp__srv__do", &result).expect("successful result is Ok");
        assert!(
            rendered.contains("hello"),
            "a non-error result returns its serialized payload"
        );
    }

    #[test]
    fn render_tool_call_result_maps_tool_level_error_to_err() {
        // Regression: a JSON-RPC *success* carrying `isError: true` is a tool-level
        // failure. It must surface as a ToolError (model `is_error`, hook failure,
        // red TUI), not as a successful call whose JSON merely mentions an error.
        let result = tool_result(vec![text_content("disk is full")], Some(true));
        let error = render_tool_call_result("mcp__srv__write", &result)
            .expect_err("isError: true maps to Err");
        let message = error.to_string();
        assert!(message.contains("reported an error"));
        assert!(
            message.contains("disk is full"),
            "the tool's own text is surfaced as the error detail, got: {message}"
        );
    }

    /// The main session reaches MCP here rather than through the tool dispatch
    /// seam that caps builtin failures, and an error tool result is exempt from
    /// historical wire compression — so an uncapped server error would sit at
    /// full size in every later request until a full compaction.
    #[test]
    fn render_tool_call_result_caps_a_huge_tool_level_error() {
        let _env_lock = crate::test_env_lock();
        let _store = ArtifactStore::in_a_temp_folder();
        let head = "SERVER-ERROR-HEAD";
        let tail = "SERVER-ERROR-TAIL";
        let detail = format!("{head}{}{tail}", "x".repeat(200_000));
        let result = tool_result(vec![text_content(&detail)], Some(true));

        let error = render_tool_call_result("mcp__srv__write", &result)
            .expect_err("isError: true maps to Err");
        let message = error.to_string();
        let length = message.chars().count();

        assert!(
            length < detail.chars().count() / 10,
            "a 200k-char server error must not ride the transcript whole, got {length} chars"
        );
        assert!(
            message.contains(head),
            "the head must survive so the failure stays legible: {message}"
        );
        assert!(
            message.contains(tail),
            "the tail must survive so the cause stays readable"
        );
        assert!(
            message.contains("retrieve_tool_output"),
            "the full server error must stay recoverable"
        );
    }

    /// The r27 pin. A SUCCESS result had no ceiling at all — r24a measured one
    /// at 5,049,795 chars — and unlike a `read_file` envelope it gets no wire
    /// compression, so it rides every later request whole. Head+tail, the same
    /// shape bash gets.
    #[test]
    fn render_tool_call_result_caps_a_huge_success() {
        let _env_lock = crate::test_env_lock();
        let _store = ArtifactStore::in_a_temp_folder();
        let head = "JIRA-ROW-HEAD";
        let tail = "JIRA-ROW-TAIL";
        let payload = format!("{head}{}{tail}", "x".repeat(200_000));
        let result = tool_result(vec![text_content(&payload)], Some(false));

        let rendered = render_tool_call_result("mcp__atlassian__searchJiraIssuesUsingJql", &result)
            .expect("a non-error result is still Ok");
        let length = rendered.chars().count();

        assert!(
            length <= 30_000 + 256,
            "an over-cap MCP success must be bounded, got {length} chars"
        );
        assert!(rendered.contains(head), "the head survives");
        assert!(
            rendered.contains(tail),
            "the tail survives — a search's last rows are not noise"
        );
        assert!(
            rendered.contains("middle elided"),
            "the model must be able to tell it was cut: {}",
            rendered.chars().take(200).collect::<String>()
        );
    }

    /// The other half: 96.6% of this corpus's MCP results are under the cap and
    /// must come back byte-identical — the cap is a ceiling, not a rewrite.
    #[test]
    fn render_tool_call_result_leaves_a_small_success_byte_identical() {
        let result = tool_result(vec![text_content("two rows returned")], Some(false));
        let expected = serde_json::to_string_pretty(&result).expect("serialize");

        let rendered =
            render_tool_call_result("mcp__srv__do", &result).expect("successful result is Ok");

        assert_eq!(rendered, expected);
    }

    #[test]
    fn render_tool_call_result_error_without_text_falls_back_to_payload() {
        // An error result with no text block (structured-only) still propagates as
        // an error, carrying the full serialized payload so nothing is lost.
        let mut result = tool_result(Vec::new(), Some(true));
        result.structured_content = Some(json!({ "code": 42 }));
        let error =
            render_tool_call_result("mcp__srv__op", &result).expect_err("isError maps to Err");
        let message = error.to_string();
        assert!(
            message.contains("42"),
            "with no text content the full payload is surfaced, got: {message}"
        );
    }

    #[test]
    fn mcp_tool_result_text_joins_text_blocks_and_names_a_picture() {
        let image = McpToolCallContent {
            kind: "image".to_string(),
            data: std::collections::BTreeMap::from([("data".to_string(), json!("base64..."))]),
        };
        let result = tool_result(
            vec![text_content("line one"), image, text_content("line two")],
            Some(true),
        );
        assert_eq!(
            mcp_tool_result_text(&result).as_deref(),
            Some("line one\nline two\n<image not shown: an error holds words only>"),
            "text blocks join with newlines; a picture is named after them"
        );
    }

    #[test]
    fn mcp_tool_result_text_is_none_without_text_blocks() {
        let result = tool_result(Vec::new(), Some(true));
        assert_eq!(
            mcp_tool_result_text(&result),
            None,
            "no text content → None so the caller falls back to the full payload"
        );
    }


    #[test]
    fn take_tool_call_images_extracts_and_strips_image_blocks() {
        // Regression: an MCP tool's image content (a screenshot, a generated
        // image) must be surfaced as a real multimodal block, not left as base64
        // buried in the text result where the model cannot see it.
        let mut result = tool_result(
            vec![
                text_content("see screenshot"),
                image_content(Some("BASE64DATA"), Some("image/jpeg")),
            ],
            Some(false),
        );
        let images = take_tool_call_images(&mut result);
        assert_eq!(
            images,
            vec![("image/jpeg".to_string(), "BASE64DATA".to_string())],
            "image content is returned as (media_type, base64) for staging"
        );
        assert_eq!(
            result.content[0].data.get("text").and_then(Value::as_str),
            Some("see screenshot"),
            "text blocks are untouched"
        );
        let staged = result.content[1]
            .data
            .get("data")
            .and_then(Value::as_str)
            .expect("image data field present");
        assert_eq!(
            staged,
            super::STAGED_IMAGE_MARKER,
            "the base64 is replaced with a marker so it is not sent twice"
        );
        assert!(!staged.contains("BASE64DATA"));
    }

    /// The model reads positions off the picture it is shown, so it has to
    /// know that a full-page capture went out at a third of its size.
    #[test]
    fn a_picture_made_smaller_says_both_sizes() {
        use base64::Engine as _;
        let page = |format| {
            let mut bytes = std::io::Cursor::new(Vec::new());
            image::RgbImage::new(120, 6000).write_to(&mut bytes, format).expect("a page");
            bytes.into_inner()
        };
        // A JPEG with 60,000 bytes of notes (a comment segment: its length
        // counts its own two bytes) before the segment that holds its size.
        let mut notes = vec![0xff, 0xfe, 0xea, 0x62];
        notes.resize(60_004, b' ');
        let mut jpeg = page(image::ImageFormat::Jpeg);
        jpeg.splice(2..2, notes);
        for (bytes, kind) in [(page(image::ImageFormat::Png), "image/png"), (jpeg, "image/jpeg")] {
            let data = base64::engine::general_purpose::STANDARD.encode(bytes);
            let mut result = tool_result(vec![image_content(Some(&data), Some(kind))], Some(false));

            let images = take_tool_call_images(&mut result);

            assert_eq!(images, [(kind.to_string(), data)], "the picture is kept as the server made it");
            assert_eq!(
                result.content[0].data["data"],
                "<image staged as an attached image, made smaller from 120x6000 to 40x2000>",
                "{kind}",
            );
        }
    }

    /// The model is not told to look at a picture that an error cannot carry.
    #[test]
    fn an_error_that_is_only_a_picture_does_not_say_it_is_attached() {
        let mut result = tool_result(vec![image_content(Some("BASE64DATA"), Some("image/png"))], Some(true));
        take_tool_call_images(&mut result);
        let said = render_tool_call_result("mcp__srv__shot", &result).expect_err("isError maps to Err").to_string();
        assert!(said.contains(super::UNSENT_IMAGE_MARKER), "{said}");
        assert!(!said.contains("attached") && !said.contains("BASE64DATA"), "{said}");
    }

    #[test]
    fn take_tool_call_images_defaults_media_type_and_skips_dataless() {
        let mut result = tool_result(
            vec![
                image_content(Some("X"), None),         // no mimeType → default png
                image_content(None, Some("image/png")), // no data → unusable, skipped
            ],
            Some(false),
        );
        assert_eq!(
            take_tool_call_images(&mut result),
            vec![("image/png".to_string(), "X".to_string())],
            "missing mimeType defaults to image/png; a block without base64 is skipped"
        );
    }

    #[test]
    fn take_tool_call_images_ignores_results_without_images() {
        let mut result = tool_result(vec![text_content("plain")], Some(false));
        assert!(
            take_tool_call_images(&mut result).is_empty(),
            "a text-only result stages no images"
        );
        assert_eq!(
            result.content[0].data.get("text").and_then(Value::as_str),
            Some("plain"),
            "non-image content is left unchanged"
        );
    }

    /// The artifact store of a test that caps a huge result: a folder of its
    /// own, so the full text it keeps does not land in `.zo/artifacts` of the
    /// crate's folder, where `cargo test` runs it and `.gitignore` hides it
    /// (t-78045). Callers hold [`crate::test_env_lock`] first; the variable and
    /// the folder go when this drops.
    struct ArtifactStore {
        _folder: tempfile::TempDir,
        _env: crate::support::EnvVarGuard,
    }

    impl ArtifactStore {
        fn in_a_temp_folder() -> Self {
            let folder = tempfile::tempdir().expect("an artifact store");
            let env = crate::support::EnvVarGuard::set(tools::ARTIFACT_STORE_ENV, folder.path().to_str());
            Self { _folder: folder, _env: env }
        }
    }
}
