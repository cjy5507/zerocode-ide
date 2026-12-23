use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use runtime::AsyncApiClient;

use super::BuiltRuntime;
use crate::cli_args::AllowedToolSet;

struct SmartTurnRouting {
    quota_fallback_model: Option<String>,
    refusal_fallback_model: Option<String>,
    classifier_fallback: runtime::ClassifierFallback,
    quota_wait_band: Duration,
    escalation_model_override: Option<String>,
}

impl SmartTurnRouting {
    fn for_turn(routing: tools::SmartTurnRouting) -> Self {
        Self {
            quota_fallback_model: routing.quota_fallback_model,
            refusal_fallback_model: routing.refusal_fallback_model,
            classifier_fallback: routing.classifier_fallback,
            quota_wait_band: routing.quota_wait_band,
            // PlainSession has no confidence-cascade state. Refresh this
            // set-or-clear slot so a reused runtime cannot carry an override
            // installed by another host path.
            escalation_model_override: None,
        }
    }
}

struct SmartTurnWiring {
    quota_fallback_client: Option<(Arc<dyn AsyncApiClient>, String)>,
    refusal_fallback_client: Option<(Arc<dyn AsyncApiClient>, String)>,
    classifier_fallback: runtime::ClassifierFallback,
    quota_wait_band: Duration,
    escalation_model_override: Option<String>,
}

impl SmartTurnWiring {
    fn resolve(
        routing: SmartTurnRouting,
        mut client_for: impl FnMut(&str) -> Option<Arc<dyn AsyncApiClient>>,
    ) -> Self {
        let quota_fallback_client = routing
            .quota_fallback_model
            .and_then(|model| client_for(&model).map(|client| (client, model)));
        let refusal_fallback_client = routing
            .refusal_fallback_model
            .and_then(|model| client_for(&model).map(|client| (client, model)));
        Self {
            quota_fallback_client,
            refusal_fallback_client,
            classifier_fallback: routing.classifier_fallback,
            quota_wait_band: routing.quota_wait_band,
            escalation_model_override: routing.escalation_model_override,
        }
    }

    fn install<C, T>(self, target: &mut runtime::ConversationRuntime<C, T>)
    where
        C: runtime::ApiClient,
        T: runtime::ToolExecutor,
    {
        target.set_quota_fallback_client(self.quota_fallback_client);
        target.set_refusal_fallback_client(self.refusal_fallback_client);
        target.set_classifier_fallback(self.classifier_fallback);
        target.set_quota_wait_band(self.quota_wait_band);
        target.set_escalation_model_override(self.escalation_model_override);
    }
}

/// What the turn's Smart installation hands back: who orchestrates the
/// turn's sub-agents, and what became of its route.
pub(crate) struct SmartTurnInstalled {
    pub(crate) orchestration: tools::HostOrchestration,
    /// What the switch observer saw of the route this turn: the first
    /// switch that unseated it, if any — read at the turn's end for the
    /// routing seat's label (t-5806, `tools::note_route_followed`).
    pub(crate) route_watch: Arc<RouteWatch>,
}

/// The routing seat's witness for one turn: whether a model switch unseated
/// the route the judgment took part in before the turn ended.
///
/// Fed by the switch observer, which sees every switch the runtime makes,
/// and read once when the turn ends. The first unseating switch is kept —
/// a turn whose quota wall moved it and whose person then moved it again
/// disagreed with its route at the wall — and the step governor's rung
/// leaves it untouched (`tools::route_unseated_by`).
#[derive(Default)]
pub(crate) struct RouteWatch(std::sync::Mutex<Option<runtime::SwitchTrigger>>);

impl RouteWatch {
    fn note(&self, trigger: runtime::SwitchTrigger) {
        if !tools::route_unseated_by(trigger) {
            return;
        }
        let mut held = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        held.get_or_insert(trigger);
    }

    /// The switch that unseated the route, taken so a second reading of the
    /// same turn finds nothing.
    pub(crate) fn taken(&self) -> Option<runtime::SwitchTrigger> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take()
    }
}

/// What one turn brings to its Smart install: its size, the effort it
/// starts on (floor, band ceiling) and where its route facts go (t-5872).
#[derive(Clone, Copy)]
pub(crate) struct SmartTurnInput<'a> {
    pub(crate) complexity: runtime::RouteTaskComplexity,
    pub(crate) turn_effort: (Option<api::EffortLevel>, Option<api::EffortLevel>),
    pub(crate) route_fact: &'a super::route_fact::RouteFactSender,
}

/// Install this turn's Smart routes and answer who orchestrates its
/// sub-agents (`smart.orchestration`), read from the same merged settings
/// snapshot so the two can never disagree.
pub(crate) fn install_smart_turn(
    runtime: &mut BuiltRuntime,
    cwd: &Path,
    session_id: &str,
    allowed_tools: Option<&AllowedToolSet>,
    turn: SmartTurnInput<'_>,
) -> SmartTurnInstalled {
    let SmartTurnInput {
        complexity,
        turn_effort,
        route_fact,
    } = turn;
    let (routing, inventory) =
        tools::smart_turn_routing_and_inventory_for(cwd, runtime.api_client().model());
    // The conversation cache for this turn's requests — process-wide
    // declarations like attendance, read from the same settings roots. The
    // markers' lifetime is planned for the model this turn runs on (or the
    // one the settings name); sub-agent clients keep the short markers
    // regardless.
    api::declare_cache_settings(tools::cache_settings_for(cwd));
    runtime::declare_conversation_anchor_ttl(
        api::conversation_cache_plan(runtime.api_client().model()).ttl,
    );
    let orchestration = routing.orchestration;
    // The step effort governor for this turn: the person's `smart.zoStepEffort`
    // word, the turn's effort as its base, the connected inventory's rungs
    // beside the main model. Resolved before the runtime is borrowed below,
    // like the routes.
    let step_effort = step_effort_config(
        cwd,
        &inventory,
        runtime.api_client().model(),
        complexity,
        turn_effort,
        route_fact.clone(),
    );
    let wiring = SmartTurnWiring::resolve(SmartTurnRouting::for_turn(routing), |model| {
        super::runtime_builder::build_smart_live_client(
            runtime,
            session_id,
            allowed_tools.cloned(),
            model,
        )
    });
    let route_watch = Arc::new(RouteWatch::default());
    if let Some(inner) = runtime.try_runtime_mut() {
        wiring.install(inner);
        // Set-or-cleared with the rest of the turn's routes: a runtime a
        // previous turn governed is not governed by a word since erased.
        inner.set_step_effort(step_effort);
        // Every switch this turn makes — the quota and refusal fallbacks,
        // the overload demotion — tells the routing seat's witness whether
        // the route stood (t-5806). Set-or-cleared with the rest of the
        // turn's routes: the observer is this turn's, and holds this turn's
        // witness.
        let watch = Arc::clone(&route_watch);
        inner.set_switch_observer(Some(Arc::new(move |switch: &runtime::ModelSwitch| {
            watch.note(switch.trigger);
        }) as runtime::SwitchObserver));
    }
    SmartTurnInstalled {
        orchestration,
        route_watch,
    }
}

/// The step effort governor for this turn
/// (docs/design/zo-step-effort-governor-20260921.md §5), or none: when the
/// person wrote `off`, when the merged settings cannot be read, or when the
/// turn carries no effort to govern (`--effort off`).
///
/// No word at all installs the table alone — it decides, its rows are filed,
/// nothing is applied and the seat is never asked. A written word is the
/// seat's mode: `shadow` asks and records, `on` applies, `auto` applies once
/// the seat's own ledger raised it (`tools::step_effort_raised`).
fn step_effort_config(
    cwd: &Path,
    inventory: &runtime::ModelInventory,
    main_model: &str,
    band: runtime::RouteTaskComplexity,
    turn_effort: (Option<api::EffortLevel>, Option<api::EffortLevel>),
    route_fact: super::route_fact::RouteFactSender,
) -> Option<runtime::StepEffortConfig> {
    let word = tools::step_effort_word(cwd)?;
    if !word.governs() {
        return None;
    }
    let (floor, ceiling) = turn_effort;
    let floor = floor?;
    let held = held_on(api::detect_provider_kind(main_model));
    let asks = asks_on(word, held);
    let raised = asks && tools::step_effort_raised(cwd);
    let seat: Option<Arc<dyn runtime::StepEffortSeat>> =
        asks.then(|| tools::StepSeat::open(cwd) as Arc<dyn runtime::StepEffortSeat>);
    // Rows land in the project's shadow ledger, and only for a runtime a host
    // armed for durable traces — the guard the timing ledger keeps, so a
    // crate test's turns never write into a person's home.
    let ledger_cwd = cwd.to_path_buf();
    let observer: runtime::StepEffortObserver = Arc::new(move |event: &runtime::StepEvent| {
        if runtime::durable_traces_armed() {
            let _ = tools::record_step_event(&ledger_cwd, event);
        }
        // The same decision, to the status row: only a step that moved the
        // wire says anything there (t-5872).
        if let runtime::StepEvent::Step(row) = event {
            if let Some(fact) = super::route_fact::RouteFact::step(row) {
                let _ = route_fact.send(Some(fact));
            }
        }
    });
    let (heavier_model, cross_top_model) = rung_neighbours(inventory, main_model);
    Some(runtime::StepEffortConfig {
        applies: held.is_none() && word.applies_with(raised),
        floor,
        ceiling,
        band,
        heavier_model,
        lighter_model: api::starvation_demotion_model(main_model).map(|model| api::resolve_model_alias(&model)),
        cross_top_model,
        seat,
        observer: Some(observer),
        held,
    })
}

/// Why an applying word is held back on Anthropic's wire — the ledger's
/// word for it.
pub(crate) const HELD_ANTHROPIC_CACHE_PREFIX: &str = "anthropic_cache_prefix";

/// What the governor may not apply on a provider's wire, whatever the word
/// says (docs/design/zo-step-effort-governor-20260921.md §6): a wire whose
/// prompt cache keys the conversation on the request's effort — the
/// provider catalog's fact (`api::ProviderKind::effort_keys_the_cache`,
/// Anthropic's), where one rung of thinking saved re-wrote the whole cached
/// conversation twice. On that wire the governor records and never moves a
/// request.
fn held_on(provider: api::ProviderKind) -> Option<&'static str> {
    provider.effort_keys_the_cache().then_some(HELD_ANTHROPIC_CACHE_PREFIX)
}

/// Whether the governor asks its seat: a word that asks, on a wire it may
/// move (t-6342). On a held wire the seat's answer could only ever be
/// recorded: on 2026-09-23 this machine's ledger held 1,645 of its 1,665
/// steps, and all 239 of the seat's questions (160 requests) were about a
/// held step (docs/design/jev-engineering-review-20260923.md §7). So the
/// table decides alone, files its held row, and nothing is asked.
fn asks_on(word: tools::StepEffortWord, held: Option<&'static str>) -> bool {
    word.asks() && held.is_none()
}

/// The rungs the governor may move the turn to, read off the connected
/// inventory's own bands (`model_router::tiering`): the same provider's model
/// in the band above the main model, and another provider's top model. The
/// rung below is the catalog's own `demotes_to` (`api::starvation_demotion_model`),
/// the one the overload escape already walks.
fn rung_neighbours(inventory: &runtime::ModelInventory, main_model: &str) -> (Option<String>, Option<String>) {
    let main_id = api::resolve_model_alias(main_model);
    let Some(main) = inventory
        .find(&main_id)
        .or_else(|| inventory.find(main_model))
    else {
        return (None, None);
    };
    let usable = |model: &&runtime::ModelDescriptor| {
        model.band() != runtime::ModelBand::Superseded && model.id() != main.id()
    };
    let heavier = inventory
        .models()
        .iter()
        .filter(usable)
        .filter(|model| model.provider() == main.provider() && model.band() < main.band())
        .max_by_key(|model| model.band())
        .map(|model| model.id().to_string());
    let cross_top = inventory
        .models()
        .iter()
        .filter(usable)
        .find(|model| model.provider() != main.provider() && model.band() == runtime::ModelBand::Top)
        .map(|model| model.id().to_string());
    (heavier, cross_top)
}

/// The plan shape the host's prelude decision amounts to: a fan-out is a
/// host pre-analysis of that width, anything else leaves the model alone.
/// The shape a turn's verdicts carry.
pub(crate) fn plan_shape_of(decision: tools::HostPrelude) -> runtime::PlanShape {
    match decision {
        tools::HostPrelude::Fanout { width } => runtime::PlanShape::HostPrelude {
            width: u32::try_from(width).unwrap_or(u32::MAX),
        },
        tools::HostPrelude::ModelLed => runtime::PlanShape::Solo,
    }
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::pin::Pin;

    use runtime::message_stream::{BlockId, RenderBlock};
    use runtime::{ApiRequest, AssistantEvent, RuntimeError};
    use tokio::sync::mpsc;

    use super::*;

    struct StubAsyncClient;

    impl AsyncApiClient for StubAsyncClient {
        fn stream_async<'a>(
            &'a self,
            _request: ApiRequest,
            _render_tx: mpsc::Sender<RenderBlock>,
            _text_block_id: BlockId,
        ) -> Pin<
            Box<
                dyn Future<Output = Result<Vec<AssistantEvent>, RuntimeError>> + Send + 'a,
            >,
        > {
            Box::pin(async { Err(RuntimeError::new("stub client must not stream")) })
        }
    }

    struct StubSyncClient;

    impl runtime::ApiClient for StubSyncClient {
        fn stream(
            &mut self,
            _request: ApiRequest,
        ) -> Result<Vec<AssistantEvent>, RuntimeError> {
            Err(RuntimeError::new("stub client must not stream"))
        }
    }

    /// An applying word is held on Anthropic's wire and nowhere else.
    #[test]
    fn the_governor_is_held_on_anthropics_wire_and_applies_elsewhere() {
        assert_eq!(held_on(api::ProviderKind::Anthropic), Some(HELD_ANTHROPIC_CACHE_PREFIX));
        assert_eq!(held_on(api::ProviderKind::OpenAi), None);
        assert_eq!(held_on(api::detect_provider_kind("claude-opus-5")), Some(HELD_ANTHROPIC_CACHE_PREFIX));
        assert_eq!(held_on(api::detect_provider_kind("gpt-5.6-sol")), None);
    }

    /// A wire the governor may not move asks its seat nothing (t-6342):
    /// every one of the seat's 239 questions on this machine was about a step
    /// held on Anthropic's wire, recorded and never applied. The table still
    /// decides and files its held row; a word that asks asks only where the
    /// answer can be carried.
    #[test]
    fn a_held_wire_asks_the_seat_nothing() {
        use zerocode_core::jev::JevMode;
        let anthropic = held_on(api::detect_provider_kind("claude-opus-5"));
        let openai = held_on(api::detect_provider_kind("gpt-5.6-sol"));
        for mode in [JevMode::Shadow, JevMode::On, JevMode::Auto] {
            let word = tools::StepEffortWord::Set(mode);
            assert!(!asks_on(word, anthropic), "{mode:?} on Anthropic");
            assert!(asks_on(word, openai), "{mode:?} on OpenAI");
        }
        for word in [tools::StepEffortWord::Absent, tools::StepEffortWord::Set(JevMode::Off)] {
            assert!(!asks_on(word, openai), "{word:?}");
        }
    }

    /// The rungs beside the main model come from the inventory's own bands:
    /// the same provider's band above it, and another provider's top model.
    #[test]
    fn rung_neighbours_read_the_inventorys_bands_and_never_name_a_model() {
        use runtime::model_router::{EffortCeiling, ModelSource, TiersProvenance};
        use runtime::{ModelCapability, ModelDescriptor, ModelInventory, ModelTier};
        let deep = [ModelTier::Deep, ModelTier::Strong];
        let strong = [ModelTier::Balanced, ModelTier::Strong];
        let coding = [ModelCapability::Default, ModelCapability::ToolUse, ModelCapability::Coding];
        let model = |id: &str, provider: &str, family: &str, tiers: &[ModelTier], ceiling, rank| {
            ModelDescriptor::new(id, provider, family)
                .source(ModelSource::EnabledBuiltinProvider)
                .capabilities(coding)
                .tiers(tiers.iter().copied())
                .tiers_provenance(TiersProvenance::ProviderDeclared)
                .effort_ceiling(ceiling)
                .release_rank(rank)
        };
        let inventory = ModelInventory::new(
            "claude-opus-5",
            vec![
                model("claude-fable-5-1", "anthropic", "fable", &deep, EffortCeiling::Max, 60),
                model("claude-opus-5", "anthropic", "opus", &strong, EffortCeiling::Max, 50),
                model("claude-sonnet-5", "anthropic", "sonnet", &strong, EffortCeiling::Max, 45),
                model("gpt-6-astra", "openai", "astra", &deep, EffortCeiling::Ultra, 60),
                model("gpt-5.6-sol", "openai", "sol", &strong, EffortCeiling::Ultra, 56),
            ],
        );
        // From the second band, the band above is the provider's top.
        let (heavier, cross_top) = rung_neighbours(&inventory, "claude-opus-5");
        assert_eq!(heavier.as_deref(), Some("claude-fable-5-1"));
        assert_eq!(cross_top.as_deref(), Some("gpt-6-astra"));
        // From the top there is nothing above on this provider.
        let (heavier, cross_top) = rung_neighbours(&inventory, "claude-fable-5-1");
        assert_eq!(heavier, None);
        assert_eq!(cross_top.as_deref(), Some("gpt-6-astra"));
        // A model the inventory does not hold has no neighbours.
        assert_eq!(rung_neighbours(&inventory, "nobody"), (None, None));
    }

    fn routing() -> SmartTurnRouting {
        SmartTurnRouting::for_turn(tools::SmartTurnRouting {
            quota_fallback_model: Some("openai-latest".to_string()),
            refusal_fallback_model: Some("google-latest".to_string()),
            classifier_fallback: runtime::ClassifierFallback::Auto,
            quota_wait_band: Duration::from_secs(7 * 60),
            orchestration: tools::HostOrchestration::Auto,
        })
    }

    fn install(
        routing: SmartTurnRouting,
    ) -> runtime::ConversationRuntime<StubSyncClient, runtime::StaticToolExecutor> {
        let wiring =
            SmartTurnWiring::resolve(routing, |_| Some(Arc::new(StubAsyncClient)));
        let mut runtime = runtime::ConversationRuntime::new(
            runtime::Session::new(),
            StubSyncClient,
            runtime::StaticToolExecutor::new(),
            runtime::PermissionPolicy::new(runtime::PermissionMode::DangerFullAccess),
            vec!["system".to_string()],
        );
        wiring.install(&mut runtime);
        runtime
    }

    #[test]
    fn quota_fallback_setting_injects_client() {
        let runtime = install(routing());

        assert_eq!(runtime.quota_fallback_model(), Some("openai-latest"));
    }

    #[test]
    fn refusal_fallback_setting_injects_client() {
        let runtime = install(routing());

        assert_eq!(runtime.refusal_fallback_client_model(), Some("google-latest"));
    }

    #[test]
    fn quota_wait_band_setting_injects_duration() {
        let runtime = install(routing());

        assert_eq!(runtime.quota_wait_band(), Duration::from_secs(7 * 60));
    }

    #[test]
    fn escalation_setting_injects_model_override() {
        let mut routing = routing();
        routing.escalation_model_override = Some("claude-fable-5".to_string());
        let runtime = install(routing);

        assert_eq!(
            runtime.escalation_model_override(),
            Some("claude-fable-5")
        );
    }
}
