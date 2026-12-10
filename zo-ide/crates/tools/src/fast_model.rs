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
        crate::fanout::fast_tier_model(parent_model).map(|model| api::resolve_model_alias(&model))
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
        home: &crate::model_home::ModelHome,
    ) -> Option<String> {
        crate::fanout::fast_tier_model_where(parent_model, home)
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
