//! Optional OpenClaw voice-call gateway on this PC. The phone can never
//! choose a host, credential, tool name, call id or arbitrary gateway args.
//! See openclaw/extensions/voice-call/{README.md,src/command-service.ts}.
use std::net::Ipv4Addr;
use std::time::Duration;

use serde_json::{Value, json};
use zeroize::Zeroizing;

use super::instruction::text_refusal;

const CONFIG: &str = "ZEROCODE_PHONE_VOICE_CONFIG";
const TOKEN: &str = "ZEROCODE_PHONE_VOICE_GATEWAY_TOKEN";
/// An existing private WebChat session for this integration only. Letting
/// OpenClaw choose "main" could deliver a call report to an unrelated chat.
const SESSION: &str = "ZEROCODE_PHONE_VOICE_SESSION";
/// Less than the app's response deadline. A timeout never retries a call.
const DEADLINE: Duration = Duration::from_secs(10);
/// Gateway wraps history (up to 80 KiB) as both details and text.
const RECEIPT_BYTES: usize = 192 * 1024;
/// The mobile flow authorizes one short inquiry, not an open-ended conversation.
const INQUIRY_SECONDS: u64 = 120;
const E164_DIGITS: usize = 15;
pub(super) const UNAVAILABLE: &str = "voice-unavailable";
pub(super) const UNCERTAIN: &str = "voice-unknown";

/// Read only the explicit opt-in configuration. No guessed port, provider
/// fallback or API credentials read from a user's default installation.
pub(super) fn provider() -> Option<String> {
    gateway().map(|gateway| gateway.provider)
}

struct Gateway {
    port: u16,
    provider: String,
    token: Zeroizing<String>,
    session: String,
}

fn profile(value: &Value) -> Option<(u16, String)> {
    let plugin = value.pointer("/plugins/entries/voice-call")?;
    let cfg = &plugin["config"];
    let realtime = &cfg["realtime"];
    let port = u16::try_from(value.pointer("/gateway/port")?.as_u64()?).ok()?;
    let provider = realtime["provider"].as_str()?.trim();
    if port == 0
        || provider.is_empty()
        || !provider
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
        || plugin["enabled"] != true
        || realtime["enabled"] != true
        || cfg["enabled"] != true
        || cfg["streaming"]["enabled"] == true
        || cfg["sessionScope"] != "per-call"
        || !matches!(
            cfg["inboundPolicy"].as_str(),
            Some("allowlist" | "pairing" | "open")
        )
        || !matches!(cfg["provider"].as_str(), Some("twilio" | "telnyx"))
    {
        return None;
    }
    Some((port, provider.to_owned()))
}

fn gateway() -> Option<Gateway> {
    let path = std::path::PathBuf::from(std::env::var_os(CONFIG)?);
    if !path.is_absolute() {
        return None;
    }
    let token = Zeroizing::new(std::env::var(TOKEN).ok()?);
    let session = std::env::var(SESSION).ok()?.trim().to_owned();
    if !private_session(&session) {
        return None;
    }
    let raw = Zeroizing::new(
        zerocode_core::artifact_publish::read_bounded(&path, super::review::PAGE_BYTES as u64)
            .ok()?,
    );
    let (port, provider) = profile(&serde_json::from_str(&raw).ok()?)?;
    (!token.trim().is_empty()).then_some(Gateway {
        port,
        provider,
        token,
        session,
    })
}

fn private_session(key: &str) -> bool {
    !key.is_empty()
        && !key.chars().any(char::is_whitespace)
        && !key.split(':').any(|part| part.is_empty())
        && !matches!(
            key.rsplit(':')
                .next()
                .map(str::to_ascii_lowercase)
                .as_deref(),
            Some("main" | "global")
        )
}

/// Selected number only. Local dial strings, service codes and extensions
/// must stay with the person's phone app.
pub(super) fn international(to: &str) -> bool {
    to.strip_prefix('+').is_some_and(|digits| {
        (2..=E164_DIGITS).contains(&digits.len())
            && !digits.starts_with('0')
            && digits.bytes().all(|c| c.is_ascii_digit())
    })
}

pub(crate) enum Action<'a> {
    Dial {
        number: &'a str,
        task: &'a str,
        language: &'a str,
        provider: &'a str,
    },
    Status(&'a str),
    End(&'a str),
}

impl Action<'_> {
    fn args(&self) -> Option<Value> {
        Some(match self {
            Self::Dial {
                number,
                task,
                language,
                ..
            } => {
                if !international(number)
                    || text_refusal(task).is_some()
                    || language.len() != 2
                    || !language.bytes().all(|c| c.is_ascii_lowercase())
                {
                    return None;
                }
                // The service speaks this opening verbatim. It must identify
                // itself even when somebody edits the task on the phone.
                let intro = match *language {
                    "ko" => {
                        "안녕하세요. 사용자를 대신해 문의드리는 AI 비서입니다. 통화 내용은 글로 정리해 사용자에게 전달합니다. 계속해도 될까요?"
                    }
                    "ja" => {
                        "こんにちは。利用者に代わってお電話しているAIアシスタントです。会話を文字にして利用者に伝えます。続けてもよろしいですか？"
                    }
                    "zh" => {
                        "您好，我是代表用户来咨询的人工智能助理。我会将通话内容整理成文字发给用户。可以继续吗？"
                    }
                    "es" => {
                        "Hola, soy un asistente de inteligencia artificial. Compartiré un resumen escrito de la llamada con mi usuario. ¿Puedo continuar?"
                    }
                    _ => {
                        "Hello, I am an AI assistant. I will share a written account of this call with my user. May I continue?"
                    }
                };
                json!({
                    "action": "initiate_call", "to": number, "mode": "conversation",
                    "message": intro,
                    "brief": {
                        "language": language, "task": task.trim(), "maxDurationSeconds": INQUIRY_SECONDS,
                        "identity": {"introduction": intro, "disclose": "volunteer"},
                        "approvals": "Wait for consent before asking the question. End the call if declined. Ask for information only. Never make a booking, agree to charges, pay, or disclose personal details."
                    }
                })
            }
            Self::Status(id) => json!({"action":"get_status","callId":id}),
            Self::End(id) => json!({"action":"end_call","callId":id}),
        })
    }
}

pub(super) fn invoke(action: Action<'_>) -> Option<Value> {
    let gateway = gateway()?;
    tauri::async_runtime::block_on(gateway.execute(action))
}

impl Gateway {
    async fn execute(&self, action: Action<'_>) -> Option<Value> {
        if let Action::Dial {
            provider: expected, ..
        } = &action
            && self.provider != *expected
        {
            return None;
        }
        let args = action.args()?;
        let mut receipt = self.tool("voice_call", args).await?;
        if let Action::Status(id) = action
            && receipt["found"] == true
            && receipt["call"]["callId"] == id
        {
            // OpenClaw sends reports and final utterances to the requesting
            // session. No unrelated message, tool, or call is returned.
            let history = self
                .tool(
                    "sessions_history",
                    json!({
                        "sessionKey": self.session, "includeTools": false
                    }),
                )
                .await;
            if let Some(history) = history {
                receipt["notes"] = notes(&history, id);
            }
        }
        Some(receipt)
    }

    async fn tool(&self, tool: &str, args: Value) -> Option<Value> {
        let local = Ipv4Addr::LOCALHOST;
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(DEADLINE)
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .build()
            .ok()?;
        let mut response = client
            .post(format!("http://{local}:{}/tools/invoke", self.port))
            .bearer_auth(self.token.as_str())
            .json(&json!({"sessionKey":self.session, "tool":tool,"args":args}))
            .send()
            .await
            .ok()?
            .error_for_status()
            .ok()?;
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            if body.len() + chunk.len() > RECEIPT_BYTES {
                return None;
            }
            body.extend_from_slice(&chunk);
        }
        let mut reply: Value = serde_json::from_slice(&body).ok()?;
        if reply["ok"] != true || reply["result"]["isError"] == true {
            return None;
        }
        Some(reply.get_mut("result")?.get_mut("details")?.take())
    }
}

// The prefix and author are both required. They are the delivery format
// in OpenClaw's voice-call/src/call-delivery-runtime.ts.
fn notes(history: &Value, id: &str) -> Value {
    let mut updates = Vec::new();
    let mut report = None;
    let live = format!("Voice call {id}, live transcript:\n");
    let final_note = format!("Voice call {id}\n");
    for msg in history["messages"].as_array().into_iter().flatten() {
        if msg["role"] != "assistant"
            || msg["model"] != "voice-call"
            || msg["provider"] != "openclaw"
        {
            continue;
        }
        for block in msg["content"].as_array().into_iter().flatten() {
            let Some(text) = block["text"].as_str().filter(|_| block["type"] == "text") else {
                continue;
            };
            if let Some(line) = text.strip_prefix(&live) {
                updates.push(super::review::clean(line, super::review::MESSAGE_CHARS));
            } else if let Some(summary) = text.strip_prefix(&final_note) {
                report = Some(super::review::clean(summary, super::review::MESSAGE_CHARS));
            }
        }
    }
    json!({"live":updates,"report":report})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_the_named_call_and_its_private_report_leave_the_gateway() {
        use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let service = Gateway {
            port: listener.local_addr().unwrap().port(),
            token: Zeroizing::new(String::from("fixture")),
            provider: "realtime".into(),
            session: "webchat-test".into(),
        };
        let server = tokio::spawn(async move {
            for (tool, answer) in [
                (
                    "voice_call",
                    json!({"callId":"local-call","initiated":true}),
                ),
                (
                    "voice_call",
                    json!({"found":true,"call":{"callId":"local-call","state":"active"}}),
                ),
                (
                    "sessions_history",
                    json!({"messages":[
                        {"role":"assistant","model":"voice-call","provider":"openclaw",
                            "content":[{"type":"text","text":"Voice call local-call, live transcript:\nCallee: available"}]},
                        {"role":"assistant","content":"another conversation"}
                    ]}),
                ),
                ("voice_call", json!({"success":true})),
            ] {
                let (socket, _) = listener.accept().await.unwrap();
                let mut stream = BufReader::new(socket);
                let mut header = String::new();
                while !header.ends_with("\r\n\r\n") {
                    assert_ne!(stream.read_line(&mut header).await.unwrap(), 0);
                }
                assert!(header.starts_with("POST /tools/invoke HTTP/1.1"));
                let size = header
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length: "))
                    .unwrap()
                    .parse::<usize>()
                    .unwrap();
                let mut data = vec![0; size];
                stream.read_exact(&mut data).await.unwrap();
                let body: Value = serde_json::from_slice(&data).unwrap();
                assert_eq!(body["sessionKey"], "webchat-test");
                assert_eq!(body["tool"], tool);
                let payload = json!({"ok":true,"result":{"details":answer}}).to_string();
                stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",payload.len()).as_bytes()).await.unwrap();
            }
        });
        let sent = service
            .execute(Action::Dial {
                provider: "realtime",
                number: "+12025550101",
                language: "en",
                task: "Check availability",
            })
            .await
            .unwrap();
        let id = sent["callId"].as_str().unwrap();
        let status = service.execute(Action::Status(id)).await.unwrap();
        assert_eq!(status["notes"]["live"][0], "Callee: available");
        assert!(!status.to_string().contains("another conversation"));
        assert_eq!(
            service.execute(Action::End(id)).await.unwrap()["success"],
            true
        );
        server.await.unwrap();
    }

    #[test]
    fn reports_are_scoped_to_one_outbound_call_and_an_authentic_voice_message() {
        let msg = |model: &str, text: &str| json!({"role":"assistant","provider":"openclaw","model":model,"content":[{"type":"text","text":text}]});
        let history = json!({"messages":[
            msg("another", "Voice call abc\nnot a report"),
            msg("voice-call", "Voice call abcd\nother call"),
            msg("voice-call", "Voice call abc, live transcript:\nCallee: yes"),
            msg("voice-call", "Voice call abc\nAvailable")
        ]});
        let data = notes(&history, "abc");
        assert_eq!(data["live"], json!(["Callee: yes"]));
        assert_eq!(data["report"], "Available");
    }

    #[test]
    fn a_voice_profile_needs_an_explicit_realtime_provider_and_carrier() {
        let mut config = json!({
            "gateway":{"port":12345},
            "plugins":{"entries":{"voice-call":{"enabled":true,"config":{
                "enabled":true,"provider":"twilio","sessionScope":"per-call","inboundPolicy":"allowlist",
                "realtime":{"enabled":true,"provider":"configured"}
            }}}}
        });
        assert_eq!(profile(&config), Some((12345, "configured".into())));
        let cfg = &mut config["plugins"]["entries"]["voice-call"]["config"];
        cfg["sessionScope"] = json!("main");
        assert!(profile(&config).is_none());
        config["plugins"]["entries"]["voice-call"]["config"]["sessionScope"] = json!("per-call");
        config["plugins"]["entries"]["voice-call"]["config"]["realtime"]["enabled"] = json!(false);
        assert!(profile(&config).is_none());
        for key in [
            "",
            "main",
            "global",
            "agent:helper:MAIN",
            "agent:helper:",
            "bad name",
        ] {
            assert!(!private_session(key));
        }
        assert!(private_session("agent:helper:mobile-calls"));
    }

    #[test]
    fn a_gateway_inquiry_has_an_explicit_number_an_ai_introduction_and_no_extra_actions() {
        for number in [
            "",
            "1234",
            "+01",
            "+123#4",
            "+123,4",
            "+123;5",
            "+1234567890123456",
        ] {
            assert!(!international(number));
        }
        let args = Action::Dial {
            number: "+12025550101",
            task: "Check availability",
            language: "ko",
            provider: "test",
        }
        .args()
        .unwrap();
        assert_eq!(args["action"], "initiate_call");
        assert_eq!(args["to"], "+12025550101");
        assert!(args["message"].as_str().unwrap().contains("AI"));
        assert!(args["brief"]["maxDurationSeconds"].as_u64().is_some());
        assert!(args.get("dtmfSequence").is_none());
    }
}
