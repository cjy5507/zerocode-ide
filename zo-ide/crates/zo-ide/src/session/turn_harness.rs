//! 호스트 측 턴 스캐폴딩 — 턴 시작 배선과 라이브 API 클라이언트 구성.
//!
//! 포팅: zo-cli `session/turn_harness.rs`. 자동화 실험군에 걸린 부분(`auto_fanout`
//! 라우트 힌트, `turn_controller` 디자인 리마인더/verify intent, `automation`
//! plan/permission 게이트)은 계획대로 제외했다. 남은 것은 런타임 크레이트가
//! 이미 갖고 있는 것을 턴 단위로 배선하는 얇은 층이다.

use std::sync::Arc;

use super::runtime_bridge::LiveAsyncApiClient;
use super::BuiltRuntime;
use crate::cli_args::AllowedToolSet;

pub(crate) struct TurnHarness;

impl TurnHarness {
    /// 턴 시작 배선: 이번 턴의 난이도를 읽고, 사람이 말에서 이름 부른 모델을
    /// 공유 툴 컨텍스트에 둔다 — `Agent` spawn 을 그 모델로 못 박는 디스패치의 입력.
    pub(crate) fn setup_model_led_turn(
        runtime: &mut BuiltRuntime,
        input: &str,
    ) -> runtime::RouteTaskComplexity {
        // The attempt the turn ABOUT to start will carry: the question asked
        // here belongs to that turn, not to the one that just ended.
        let attempt = runtime
            .try_runtime()
            .map(runtime::ConversationRuntime::next_attempt)
            .unwrap_or_default();
        let complexity = tools::assess_turn(input, &attempt);
        let policy = tools::TurnAgentPolicy {
            user_named_model: tools::user_named_model(input),
        };
        if let Some(inner) = runtime.try_runtime_mut() {
            inner
                .tool_executor_mut()
                .tool_registry_mut()
                .context()
                .set_turn_agent_policy(Some(policy));
        }
        complexity
    }

    pub(crate) fn build_live_client(
        runtime: &BuiltRuntime,
        allowed_tools: Option<AllowedToolSet>,
        thinking: Option<api::ThinkingConfig>,
        named_effort: Option<api::EffortLevel>,
        effort_band_ceiling: Option<api::EffortLevel>,
        active_effort: Option<tokio::sync::watch::Sender<Option<api::EffortLevel>>>,
    ) -> Arc<LiveAsyncApiClient> {
        let api_client = runtime.api_client();
        let mut client = LiveAsyncApiClient::new(
            api_client.client(),
            api_client.model().to_string(),
            api_client.auth_route(),
            api_client.enable_tools(),
            allowed_tools,
            api_client.tool_registry(),
            thinking,
            named_effort,
            effort_band_ceiling,
        )
        .with_cost_session(&runtime.session().session_id);
        if let Some(tx) = active_effort {
            client = client.with_active_effort_tx(tx);
        }
        Arc::new(client)
    }
}
