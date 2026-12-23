//! One request to the session provider's fast-tier model, outside any turn.
//!
//! The fold of an over-cap tool result (`tool_digest`) asks a small model
//! something while the session does something else. It dials the model the
//! way a sub-agent is dialled and holds the request to a wall clock, and it
//! may not be load-bearing: every failure here is a `String` the caller
//! turns into "do without".
//!
//! It hands over what the session holds — a tool's whole output — so there
//! is one way in, and it names a model only where the provider the session
//! runs on has a fast tier of its own. A session on a person's own endpoint
//! has the model that endpoint's `providers` row names (`fast_model`). One
//! whose row names none, on a local model, or on a name the catalog does not
//! know has none, and is asked nothing: its "fast model" would be a built-in
//! provider's, on that provider's account.
//!
//! Until v1.1.148 a second caller came this way: a pass that asked what the
//! person's words in a session teach (`dreamLessons`). It was taken out.

use std::time::Duration;

use crate::model_home::ModelHome;

/// The fast-tier model of the provider a session runs on.
pub struct FastModel {
    model: String,
    client: api::ProviderClient,
}

impl FastModel {
    /// The fast-tier model of the provider a session on `parent_model` runs
    /// on, by name alone — no client is built and no credential is read — or
    /// `None` where that provider has no fast tier that is its own.
    #[must_use]
    pub fn fast_tier_named_for(parent_model: Option<&str>) -> Option<String> {
        // The cheap-model choice is a family alias (`haiku`); the wire wants
        // the release id, the same way the sub-agent client resolves it.
        fast_tier_model(parent_model).map(|model| api::resolve_model_alias(&model))
    }

    /// The client for `model`, a name [`Self::fast_tier_named_for`] gave for
    /// a session on `session_model` — on the login that session's own client
    /// is pinned to, where it is pinned to one
    /// (`build_provider_client_for_the_sessions_fast_model`).
    ///
    /// # Errors
    /// When no client can be built for it: no credential, an unknown model.
    pub(crate) fn dialling(model: String, session_model: Option<&str>) -> Result<Self, String> {
        let client = match session_model {
            Some(session) => {
                crate::misc_tools::build_provider_client_for_the_sessions_fast_model(&model, session)?
            }
            None => crate::misc_tools::build_provider_client_for_agent(&model)?,
        };
        Ok(Self { model, client })
    }

    /// [`Self::fast_tier_named_for`] for a session on `parent_model` whose
    /// home the caller holds: the context a tool runs in knows where the
    /// client it runs on was built to send.
    pub(crate) fn fast_tier_named_where(
        parent_model: &str,
        home: &ModelHome,
    ) -> Option<String> {
        fast_tier_model_where(parent_model, home)
            .map(|model| api::resolve_model_alias(&model))
    }

    /// The model a reply is attributed to.
    #[must_use]
    pub fn model(&self) -> &str {
        &self.model
    }

    /// The text of the reply to `system` + `user`, bounded by `max_tokens` and
    /// by `within` on the wall clock.
    ///
    /// # Errors
    /// When the request fails, or outlasts `within`.
    pub fn reply(
        &self,
        system: &[String],
        user: &str,
        max_tokens: u32,
        within: Duration,
    ) -> Result<String, String> {
        let request = api::MessageRequest {
            // The id the endpoint knows the model by: a provider of the
            // person's is named `<provider>/<id>` here, and is asked for `<id>`.
            model: api::wire_model_id(&self.model),
            max_tokens: max_tokens.min(api::max_tokens_for_model(&self.model)),
            messages: vec![api::InputMessage::user_text(user)],
            // The identity-first split the sub-agent path uses: the Claude Max
            // OAuth route rejects any other first system block.
            system: Some(runtime::split_system_with_identity(&system.join("\n\n"))),
            tools: None,
            tool_choice: None,
            stream: false,
            thinking: None,
            output_config: None,
            effort: api::uses_adaptive_thinking(&self.model)
                .then_some(api::EffortLevel::Low),
            effort_band_ceiling: None,
        };
        let response = api::sync_bridge::run_blocking(async {
            tokio::time::timeout(within, self.client.send_message(&request)).await
        })
        .map_err(|_| format!("timed out after {}s", within.as_secs()))?
        .map_err(|error| error.to_string())?;
        Ok(response
            .content
            .into_iter()
            .filter_map(|block| match block {
                api::OutputContentBlock::Text { text } => Some(text),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"))
    }
}

/// The model a session is on, as its caller names it; a bare harness that
/// names none stands on the catalog's Anthropic head.
fn session_model(parent_model: Option<&str>) -> &str {
    parent_model
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .unwrap_or(api::ANTHROPIC_LATEST_MODEL_ALIAS)
}

/// The Fast-tier model of the provider `parent_model` runs on, or `None`
/// where that provider has no Fast tier that is its own.
///
/// The provider is where the session's requests go ([`crate::model_home`]),
/// read in the order the session's client is built. The catalog comes first:
/// a row the person wrote, or a `<catalog key>/<id>` selection, is on the
/// provider it names whatever the id reads as. Until v1.1.147 the id was
/// read, so a session spelled `openai/gemini-…` folded on Google's
/// fast model, and one on a row written under Google had no fast model.
///
/// A model a person's own provider serves (`<provider>/<model>`, or an id it
/// declares — which may be spelled like a built-in family's, `gpt-…` or
/// `claude-…`) has the fast model that provider's row names for it
/// (`fast_model`), and `None` where the row names none: the provider speaks
/// the wire a built-in provider speaks, and a pick off the catalog would be
/// that built-in provider's model, dialled on that provider's account — not
/// where the session's words went. `None` for a name nothing knows, which is
/// built for whichever login the machine holds.
///
/// "Where the session's requests go" is what its client was built by, not
/// what the catalog file says when this is asked
/// ([`crate::model_home::of_the_session`]): read from the file each time, a
/// row written while the session ran moved its folds to the provider the row
/// named, and left its own requests where they were.
pub(crate) fn fast_tier_model(parent_model: Option<&str>) -> Option<String> {
    let parent = session_model(parent_model);
    fast_tier_model_where(parent, &crate::model_home::of_the_session(parent))
}

/// [`fast_tier_model`] for a session whose home the caller holds itself: a
/// helper's context, told where the helper's own client was built to send.
pub(crate) fn fast_tier_model_where(parent: &str, home: &ModelHome) -> Option<String> {
    match home {
        ModelHome::BuiltIn(provider) => catalog_fast_tier_model(parent, *provider),
        ModelHome::Own(_) => own_fast_model(parent, home),
        ModelHome::Unknown => None,
    }
}

/// The fast model the person named for the provider of theirs that serves
/// `parent` (`fast_model` in its `providers` row), by that provider's own
/// name for it ([`api::own_fast_model_ref`]: `<provider>/<id>`) — where that
/// name sends where `parent`'s requests go (`home`), read as a client for it
/// is built ([`crate::model_home::of_the_session`]).
///
/// The two part where the session is held to a provider that is no longer
/// the one serving its model: the row was replaced by another while the
/// session ran, and the session's own client still sends to the first. The
/// row's fast model is then the other provider's, and nobody is asked.
fn own_fast_model(parent: &str, home: &ModelHome) -> Option<String> {
    api::own_fast_model_ref(parent).filter(|named| crate::model_home::of_the_session(named) == *home)
}

/// `provider`'s fast tier as the catalog ranks it: the newest Fast-tier model
/// (the highest `release_rank`), by the router's own `RouteRole::Fast` pick.
/// No id is written here, so a new generation is picked up on the day the
/// catalog lists it. The provider is handed in rather than read off the
/// connected logins, so the answer depends on the two arguments alone.
///
/// `None` where the catalog lists no Fast-tier model for the provider.
fn catalog_fast_tier_model(parent_model: &str, provider: api::ProviderKind) -> Option<String> {
    let inventory = runtime::model_inventory_from_authorized_providers(parent_model, &[provider], &[]);
    let request = runtime::RouteRequest::new(runtime::RouteRole::Fast, parent_model);
    let decision = runtime::route_model(&request, &inventory);
    // A pick off the catalog is the ranking's winner, the exploration slot's
    // rotation over the same tier, or a learned admission; the main model as
    // the fallback is no fast tier.
    matches!(
        decision.source,
        runtime::RouteDecisionSource::AutoSelector
            | runtime::RouteDecisionSource::Exploration
            | runtime::RouteDecisionSource::LearnedAdmission
    )
    .then_some(decision.resolved_model)
}

#[cfg(test)]
mod fast_tier_tests {
    use crate::model_home::ModelHome;

    #[test]
    fn the_fast_tier_follows_the_sessions_provider_and_no_written_id() {
        let fast = |parent: &str| super::fast_tier_model(Some(parent));
        // Anthropic active model → the catalog's Anthropic Fast-tier model,
        // by the same inventory rule every provider gets (no `haiku` literal).
        let anthropic_fast = Some(api::resolve_model_alias("haiku"));
        assert_eq!(anthropic_fast.as_deref(), Some("claude-haiku-4-5-20251001"), "fixture: the catalog's fast row");
        assert_eq!(fast("opus"), anthropic_fast);
        assert_eq!(fast("claude-sonnet-4-6"), anthropic_fast);
        // `opus-4.6` has no catalog row and no family prefix, so nothing here
        // can say whose model it is, whatever login the machine holds.
        assert_eq!(fast("opus-4.6"), None);
        assert_eq!(fast("haiku"), anthropic_fast);
        // OpenAI/GPT active model → the catalog's current highest-release-rank
        // Fast-tier model — inventory-derived, never a Claude id. Phase 8:
        // `gpt-5.6-luna` (rank 56) is now OpenAI's own declared Fast-and-
        // affordable model (Codex model cache, priority 3) and outranks it,
        // beating both `gpt-5.5-fast` (rank 55; no longer Fast-tier — `-fast`
        // is a priority SERVICE tier of the same-quality gpt-5.5, now declared
        // balanced like its parent) and the GPT-5.3-era `gpt-5.3-codex-spark`
        // (rank 53).
        assert_eq!(fast("gpt-5.5").as_deref(), Some("gpt-5.6-luna"));
        assert_eq!(fast("gpt-5.5-2026-04-23").as_deref(), Some("gpt-5.6-luna"));
        // A GPT-5.6 parent triages onto the SAME current fast model — not the
        // stale 5.3-era literal — proving the pick tracks the provider's
        // catalog rather than a per-family hardcode.
        assert_eq!(fast("gpt-5.6-sol").as_deref(), Some("gpt-5.6-luna"));
        assert_eq!(fast("gpt-5.6-terra").as_deref(), Some("gpt-5.6-luna"));
        assert_eq!(fast("gpt-5.6-luna").as_deref(), Some("gpt-5.6-luna"));
        // A provider with no Fast tier of its own has none.
        // xAI's catalog has no Fast-tier entry; and where no adapter gate or
        // xAI-side credential makes grok a known name, it is one the catalog
        // does not know — the same answer either way.
        assert_eq!(fast("grok-3"), None);
        // No active model (non-live harness) → the Anthropic head's fast tier.
        assert_eq!(super::fast_tier_model(None), anthropic_fast);
        assert_eq!(fast("  "), anthropic_fast);
    }

    /// A name the catalog does not know has no fast tier that is its own,
    /// whatever login the machine holds: the pick would be made for the
    /// provider that login belongs to, and dialled on its account. The same
    /// for a model spelled as a person's own provider serves it.
    #[test]
    fn fast_tier_model_is_none_for_a_name_the_catalog_does_not_know() {
        for unknown in ["zq-model-nobody-lists", "zq-relay/some-model"] {
            assert_eq!(super::fast_tier_model(Some(unknown)), None, "{unknown:?}");
        }
    }

    /// A session on a person's own provider is never handed a built-in
    /// provider's fast model, however its model is spelled. The ids are
    /// chosen to read as OpenAI's and Anthropic's own when nobody declares
    /// them — which is what the first half shows, and what made a session on
    /// a person's endpoint send its tool output to OpenAI (measured on
    /// v1.1.144: 1,500 of 1,500 rows of a `bash` result).
    #[test]
    fn a_model_a_persons_own_provider_serves_keeps_to_that_provider() {
        let env = crate::tests::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fast = |parent: &str| super::fast_tier_model(Some(parent));
        let openai_fast = fast("gpt-5.5");
        let anthropic_fast = fast("opus");
        assert!(openai_fast.is_some() && anthropic_fast.is_some());

        // Undeclared, the names are built-in families' by their spelling.
        {
            let _none = crate::tests::OwnProviders::declared(&env, "[]");
            assert_eq!(fast("gpt-oss-120b"), openai_fast);
            assert_eq!(fast("claude-zq-gateway"), anthropic_fast);
        }

        let _own = crate::tests::OwnProviders::declared(
            &env,
            r#"[{"name":"zqown","base_url":"https://own.invalid/v1","models":["gpt-oss-120b","claude-zq-gateway","zq-own-model"],"requires_auth":false}]"#,
        );
        for served in [
            "gpt-oss-120b",
            "claude-zq-gateway",
            "zq-own-model",
            "zqown/zq-own-model",
            "zqown/gpt-oss-120b",
        ] {
            assert_eq!(fast(served), None, "{served}");
        }
        // A built-in model keeps its provider's fast tier beside it.
        assert_eq!(fast("gpt-5.5"), openai_fast);
        assert_eq!(fast("opus"), anthropic_fast);
    }

    /// The fast tier is the session's provider's, and the catalog says which
    /// provider that is before the name does: a row the person wrote under
    /// Google is on Google though nothing in its name says so, and a
    /// `<catalog key>/<id>` selection is on the key's provider though its id
    /// reads as another's. Read by the id, such a session's over-cap tool
    /// output went to the id's provider — not the account the session is on.
    #[test]
    fn the_fast_tier_is_of_the_provider_the_catalog_puts_the_session_on() {
        use runtime::model_catalog::CatalogProvider;

        let env = crate::tests::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _ollama = crate::tests::Var::unset(&env, "OLLAMA_BASE_URL");
        let _home = crate::tests::ConfigHome::empty(&env)
            .catalog_row(CatalogProvider::Google, "zq-row-on-google")
            .catalog_row(CatalogProvider::Anthropic, "zq-row-on-anthropic")
            .catalog_row(CatalogProvider::Google, "zq-both-list");
        let _own = crate::tests::OwnProviders::declared(
            &env,
            r#"[{"name":"zqown","base_url":"https://own.invalid/v1","models":["zq-both-list","zq-own-model"],"requires_auth":false}]"#,
        );
        let fast = |parent: &str| super::fast_tier_model(Some(parent));
        let google = fast("gemini-zq-9").expect("Google ships a fast tier");
        let openai = fast("gpt-zq-9").expect("OpenAI ships a fast tier");
        let anthropic = fast("claude-zq-9").expect("Anthropic ships a fast tier");
        assert_ne!(google, openai);

        assert_eq!(fast("zq-row-on-google"), Some(google.clone()));
        assert_eq!(fast("zq-row-on-anthropic"), Some(anthropic));
        // A row a provider of the person's lists too is still the catalog's.
        assert_eq!(fast("zq-both-list"), Some(google.clone()));
        assert_eq!(fast("openai/gemini-zq-9"), Some(openai.clone()));
        assert_eq!(fast("google/gpt-zq-9"), Some(google.clone()));
        // An id the person's provider declares, under Google's key, is
        // Google's session; bare, it is the provider's and has no fast tier.
        assert_eq!(fast("google/zq-own-model"), Some(google));
        assert_eq!(fast("zq-own-model"), None);
        // A word before the slash that names nobody: the id is read.
        assert_eq!(fast("zqnobody/gpt-zq-9"), Some(openai));
        assert_eq!(fast("zqnobody/zq-some-model"), None);
    }

    /// A session on a provider of the person's own is asked on the fast model
    /// that provider's row names (`fast_model`), by the provider's own name
    /// for it, and on nothing where the row names none. However the id is
    /// spelled — like a built-in family's, like a row the person also wrote
    /// into the catalog under another provider — and whatever the provider
    /// is named, the name sends to that provider; a model the row does not
    /// list is nobody's. And a session held to a provider whose row another
    /// took the place of is not asked on the other's.
    #[test]
    fn a_persons_own_provider_is_asked_on_the_fast_model_its_row_names() {
        use crate::tests::{ConfigHome, OwnProviders, RunningSession, Var};
        use runtime::model_catalog::CatalogProvider;

        let env = crate::tests::env_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let _ollama = Var::unset(&env, "OLLAMA_BASE_URL");
        let _home = ConfigHome::empty(&env).catalog_row(CatalogProvider::Google, "zq-fast-also-a-row");
        let shipped = api::builtin_provider_catalog()
            .iter()
            .find(|entry| entry.provider == api::ProviderKind::Anthropic)
            .expect("an Anthropic row ships")
            .canonical_model_id;
        let provider = |name: &str, fast: &str, models: &str| {
            format!(r#"{{"name":"{name}","base_url":"https://{name}.invalid/v1","requires_auth":false,{fast}"models":[{models}]}}"#)
        };
        let rows = [
            provider("zqplain", r#""fast_model":"ZQ-Small","#, r#""zq-plain-big","zq-small""#),
            provider("zqnone", "", r#""zq-none-big","zq-none-small""#),
            provider("zqalias", r#""fast_model":"haiku","#, r#""zq-alias-big","haiku""#),
            provider("zqshipped", &format!(r#""fast_model":"{shipped}","#), &format!(r#""zq-shipped-big","{shipped}""#)),
            provider("openai", r#""fast_model":"zq-keyed-small","#, r#""zq-keyed-big","zq-keyed-small""#),
            provider("zqstray", r#""fast_model":"zq-not-listed","#, r#""zq-stray-big""#),
            provider("zqrow", r#""fast_model":"zq-fast-also-a-row","#, r#""zq-row-big","zq-fast-also-a-row""#),
        ];
        let own_rows = OwnProviders::declared(&env, &format!("[{}]", rows.join(",")));
        let fast = |session: &str| super::fast_tier_model(Some(session));
        let own = |name: &str| ModelHome::Own(name.to_string());
        let home = |model: &str| crate::model_home::of_the_session(model);

        // Named, in the casing the row lists it; however the session is spelled.
        for session in ["zq-plain-big", "zqplain/zq-plain-big", "zq-small"] {
            assert_eq!(fast(session).as_deref(), Some("zqplain/zq-small"), "{session}");
        }
        // Not named, or not one of the row's models: asked nothing, as before.
        assert_eq!(fast("zq-none-big"), None);
        assert_eq!(fast("zq-stray-big"), None);
        // Whatever the id is spelled like and whatever the provider is named,
        // the name sends where the session's requests go.
        for (session, provider, id) in [
            ("zq-alias-big", "zqalias", "haiku"),
            ("zq-shipped-big", "zqshipped", shipped),
            ("zq-keyed-big", "openai", "zq-keyed-small"),
            ("zq-row-big", "zqrow", "zq-fast-also-a-row"),
        ] {
            let named = format!("{provider}/{id}");
            assert_eq!(fast(session), Some(named.clone()), "{session}");
            assert_eq!(home(&named), own(provider), "{named}");
            assert_eq!(home(session), own(provider), "{session}");
        }
        // The bare id the catalog holds under Google is Google's; it is never the name.
        assert_eq!(home("zq-fast-also-a-row"), ModelHome::BuiltIn(api::ProviderKind::Google));

        // A session held to a provider whose row another took the place of
        // while it ran: its client still sends to the first, and the fast
        // model the new row names is the new provider's.
        let _session = RunningSession::built_now(&env, "zq-plain-big");
        drop(own_rows);
        let _replaced = OwnProviders::declared(
            &env,
            &format!("[{}]", provider("zqother", r#""fast_model":"zq-small","#, r#""zq-plain-big","zq-small""#)),
        );
        assert_eq!(api::own_fast_model_ref("zq-plain-big").as_deref(), Some("zqother/zq-small"));
        assert_eq!(home("zq-plain-big"), own("zqplain"), "the session is where its client was built");
        assert_eq!(fast("zq-plain-big"), None);
    }

    #[test]
    fn a_provider_whose_catalog_lists_no_fast_tier_has_none() {
        // xAI's only catalog entry (grok-3) has no Fast tier.
        assert_eq!(super::catalog_fast_tier_model("grok-3", api::ProviderKind::Xai), None);
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use serde_json::{json, Value};

    use super::FastModel;
    use crate::tool_digest::{digest_with, DigestHealth, Digester};

    fn fake_json_server(response_body: String) -> (String, Arc<Mutex<Vec<Value>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake server");
        let base_url = format!("http://{}", listener.local_addr().expect("local addr"));
        let captured = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&captured);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let seen = Arc::clone(&seen);
                let answer = response_body.clone();
                std::thread::spawn(move || serve_one(stream, &seen, &answer));
            }
        });
        (base_url, captured)
    }

    fn serve_one(mut conn: std::net::TcpStream, seen: &Mutex<Vec<Value>>, answer: &str) {
        let mut buf = Vec::new();
        let mut chunk = [0_u8; 4096];
        let head_end = loop {
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
            let Ok(n) = conn.read(&mut chunk) else {
                return;
            };
            if n == 0 {
                return;
            }
            buf.extend_from_slice(&chunk[..n]);
        };
        let head = String::from_utf8_lossy(&buf[..head_end]).to_ascii_lowercase();
        let len = head
            .lines()
            .find_map(|line| line.strip_prefix("content-length:"))
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(0);
        while buf.len() < head_end + len {
            let Ok(n) = conn.read(&mut chunk) else {
                return;
            };
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
        }
        if let Ok(parsed) = serde_json::from_slice::<Value>(&buf[head_end..head_end + len]) {
            seen.lock().expect("lock captured").push(parsed);
        }
        let _ = write!(
            conn,
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}",
            answer.len()
        );
    }

    fn anthropic_fast_model(model: &str, base_url: &str) -> FastModel {
        let client = api::ProviderClient::Anthropic(
            api::AnthropicClient::from_auth(api::AuthSource::ApiKey("synthetic-key".to_string()))
                .with_base_url(base_url),
        );
        FastModel {
            model: model.to_string(),
            client,
        }
    }

    fn openai_fast_model(model: &str, base_url: &str) -> FastModel {
        let client = api::ProviderClient::OpenAi(
            api::OpenAiCompatClient::new("synthetic-key", api::OpenAiCompatConfig::openai())
                .with_base_url(base_url),
        );
        FastModel {
            model: model.to_string(),
            client,
        }
    }

    struct FastDigester(FastModel);
    impl Digester for FastDigester {
        fn model(&self) -> &str {
            self.0.model()
        }
        fn reply(&self, system: &[String], user: &str, max_tokens: u32) -> Result<String, String> {
            self.0.reply(system, user, max_tokens, Duration::from_secs(5))
        }
    }

    #[test]
    fn thinking_only_reply_falls_back_and_counts_as_digest_failure() {
        let thinking_only = json!({
            "id": "msg_thinking_only",
            "type": "message",
            "role": "assistant",
            "model": "claude-sonnet-5-5",
            "content": [{"type": "thinking", "thinking": "budget spent", "signature": "sig"}],
            "stop_reason": "max_tokens",
            "usage": {"input_tokens": 100, "output_tokens": 4096}
        })
        .to_string();
        let (base_url, _) = fake_json_server(thinking_only);
        let digester = FastDigester(anthropic_fast_model("claude-sonnet-5-5", &base_url));
        let health = DigestHealth::new();
        let log = "line 1\ntest fail ... FAILED\nline 3\n";

        for _ in 0..3 {
            assert_eq!(digest_with(&digester, &health, "bash", &json!({}), log, 16_384), None);
        }
        assert!(health.given_up(), "three thinking-only empty replies must trip give-up");
    }

    #[test]
    fn adaptive_anthropic_fast_model_sends_low_effort_without_disabling_thinking() {
        let ok_reply = json!({
            "id": "msg_ok",
            "type": "message",
            "role": "assistant",
            "model": "claude-sonnet-5-5",
            "content": [{"type": "text", "text": "test fail ... FAILED"}],
            "stop_reason": "end_turn",
            "usage": {"input_tokens": 10, "output_tokens": 5}
        })
        .to_string();
        let (base_url, captured) = fake_json_server(ok_reply);
        let fast = anthropic_fast_model("claude-sonnet-5-5", &base_url);
        let reply = fast
            .reply(&["system".to_string()], "user", 4_096, Duration::from_secs(5))
            .expect("reply");
        assert_eq!(reply, "test fail ... FAILED");

        let bodies = captured.lock().expect("captured");
        let body = bodies.first().expect("one wire request");
        assert_eq!(body["output_config"]["effort"], "low", "body: {body}");
        assert_eq!(body["thinking"]["type"], "adaptive", "body: {body}");
        assert_ne!(body["thinking"]["type"], "disabled");
    }

    #[test]
    fn legacy_anthropic_and_non_anthropic_fast_models_send_no_effort() {
        let anthropic_ok = json!({
            "id": "msg_legacy",
            "type": "message",
            "role": "assistant",
            "model": "claude-haiku-4-5-20251001",
            "content": [{"type": "text", "text": "ok"}],
            "stop_reason": "end_turn",
            "usage": {"input_tokens": 10, "output_tokens": 2}
        })
        .to_string();
        let (anth_url, anth_captured) = fake_json_server(anthropic_ok);
        for legacy in ["claude-haiku-4-5", "claude-haiku-4-5-20251001", "claude-opus-4-5"] {
            let fast = anthropic_fast_model(legacy, &anth_url);
            assert_eq!(
                fast.reply(&["sys".to_string()], "u", 4_096, Duration::from_secs(5)).expect("ok"),
                "ok"
            );
        }
        for body in anth_captured.lock().expect("anth").iter() {
            assert!(body.get("output_config").is_none(), "legacy body must not send effort: {body}");
            assert!(body.get("thinking").is_none(), "legacy body must not send thinking: {body}");
        }

        let openai_ok = json!({
            "id": "chatcmpl_1",
            "object": "chat.completion",
            "model": "gpt-5.4-mini",
            "choices": [{"index": 0, "message": {"role": "assistant", "content": "ok"}, "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 10, "completion_tokens": 2, "total_tokens": 12}
        })
        .to_string();
        let (oai_url, oai_captured) = fake_json_server(openai_ok);
        let oai = openai_fast_model("gpt-5.4-mini", &oai_url);
        assert_eq!(
            oai.reply(&["sys".to_string()], "u", 4_096, Duration::from_secs(5)).expect("oai ok"),
            "ok"
        );
        let oai_body = &oai_captured.lock().expect("oai")[0];
        assert!(oai_body.get("reasoning_effort").is_none(), "openai body: {oai_body}");
        assert!(oai_body.get("reasoning").is_none(), "openai body: {oai_body}");
        assert!(!api::uses_adaptive_thinking("gpt-5.4-mini"));
        assert!(!api::uses_adaptive_thinking("gemini-3.6-flash"));
    }
}
