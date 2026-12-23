//! One private conversation per phone grant. Use the IDE's agent catalog,
//! account selection and structured chat adapters. No project, existing
//! thread, desktop chat buffer or permission replies enter this session.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use zerocode_core::{agent, orchestration};

use super::instruction;
use super::pending::{Pending, Reply, approval_option_id};
use super::review::{MESSAGE_CHARS, clean};
use super::server::Window;
use super::voice;
use crate::bots_attachments as images;
use crate::cmd::wire;
use crate::wire_runtime::{WireNews, WireRuntime, WireSession};
use zerocode_core::ask::AskSelection;

#[derive(Serialize)]
pub(crate) struct Provider {
    pub id: &'static str,
    pub name: &'static str,
}

pub(super) fn available() -> Vec<Provider> {
    providers(|id| agent::wire_road(id).is_some())
}

pub(super) fn providers(include: impl Fn(&str) -> bool) -> Vec<Provider> {
    let mut providers: Vec<_> = crate::scm_runtime::detected_agents(false)
        .into_iter()
        .filter(|row| row.installed && include(row.id))
        .map(|row| Provider {
            id: row.id,
            name: row.name,
        })
        .collect();
    for id in agent::acp_bot_ids() {
        if !providers.iter().any(|p| p.id == id) && wire::acp_binary(id).is_ok() {
            providers.push(Provider {
                id,
                name: agent::agent_spec(id).map_or(id, |s| s.name),
            });
        }
    }
    providers
}

/// Extra space only for a single, user-selected JPEG. The text limit stands.
pub(super) const MAX_PHOTO_BASE64: usize = 512 * 1024;

/// A message's longest text as it travels at worst: JSON writes a quote or a
/// backslash twice and wraps the text in two quotes (`protocol.dart`
/// `maxAssistantTextWire`).
pub(super) const MAX_TEXT_WIRE: usize = 2 * instruction::MAX_TEXT_BYTES + 2;

pub(crate) struct Photo {
    _dir: tempfile::TempDir,
    path: PathBuf,
}

impl Photo {
    fn from_phone(encoded: &str) -> Result<Self, &'static str> {
        use base64::Engine as _;
        const BAD: &str = "photo-invalid";
        if encoded.len() > MAX_PHOTO_BASE64 {
            return Err(BAD);
        }
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .map_err(|_| BAD)?;
        if images::sniff_image_format(&bytes) != Some(images::ImageFormat::Jpeg)
            || images::image_dimensions(&bytes)
                .is_none_or(|(w, h)| w.max(h) > images::MAX_IMAGE_EDGE_PX)
        {
            return Err(BAD);
        }
        // Use the existing validator and private file writer. No phone
        // filename, account storage or project folder participates.
        let dir = tempfile::tempdir().map_err(|_| BAD)?;
        let staged =
            images::stage_image_bytes(dir.path(), "phone", &bytes, "photo.jpg").map_err(|_| BAD)?;
        Ok(Self {
            _dir: dir,
            path: staged.path.into(),
        })
    }
}

pub(crate) trait Conversation: Send {
    fn send(&mut self, text: &str, photo: Option<Photo>) -> Result<(), &'static str>;
    fn read(&mut self, after: u64) -> Option<Value>;
    /// A turn is under way or waits on a question.
    fn busy(&self) -> bool;
    /// Stop the turn under way; the conversation stays.
    fn cancel(&mut self) -> Result<(), &'static str>;
    /// Move the conversation to another model; it stays.
    fn set_model(&mut self, model: &str) -> Result<(), &'static str>;
    /// Decide on an open tool permission request; the conversation stays.
    fn decide(
        &mut self,
        _action_id: &str,
        _confirm: bool,
        _always: bool,
    ) -> Result<(), &'static str> {
        Err("action-changed")
    }
    fn answer_question(
        &mut self,
        _action_id: &str,
        _selections: &[AskSelection],
    ) -> Result<(), &'static str> {
        Err("action-changed")
    }
}

fn pending_action(asks: &[crate::wire_runtime::WireAsk]) -> Option<Value> {
    let ask = asks.first()?;
    let mut request = Pending::wire(ask)?;
    let action_id = ask.phone_id.to_string();
    if request.kind == "question" {
        request.card.question_id = action_id.clone();
        return Some(json!({"actionId":action_id, "kind":"question", "request":request}));
    }
    let question = request.card.questions.first()?;
    let mut card = json!({
        "actionId": action_id, "tool":question.header, "label":question.header,
        "target":question.question, "ask":"tool.confirmTitle", "icon":"ok",
    });
    if approval_option_id(&ask.options, true, true).is_some() {
        card["allowAlways"] = json!(true);
    }
    Some(card)
}

struct Chat {
    // A separate runtime keeps the session out of work listings, global
    // account switches and the webview's ordinary wire command surface.
    runtime: WireRuntime,
    session: std::sync::Arc<WireSession>,
    _workspace: tempfile::TempDir,
    photo: Option<Photo>,
}

impl Drop for Chat {
    fn drop(&mut self) {
        let _ = self.runtime.stop(self.session.id);
    }
}

pub(super) fn session(
    runtime: &WireRuntime,
    root: &Path,
    id: &str,
    cwd: &Path,
    tuning: &[String],
    news: WireNews,
) -> Result<std::sync::Arc<WireSession>, String> {
    let (road, binary) = if let Some(road) = agent::wire_road(id) {
        (road, wire::wire_binary(id)?)
    } else {
        let road = agent::acp_bot_wire_road(id).ok_or("assistant-unavailable")?;
        (road, wire::acp_binary(id)?)
    };
    let env = crate::usage_runtime::account_env_for(root, id)?;
    runtime.start_with_road(
        id,
        &road,
        &binary,
        cwd,
        env!("CARGO_PKG_VERSION"),
        None,
        None,
        tuning,
        &env,
        news,
    )
}

/// Start at the model and effort the phone picked, by the IDE's own new-chat
/// rule (`wire_start`): a wire that takes them as flags starts at them, any
/// other moves its model once it stands.
pub(super) fn start(
    root: &Path,
    id: &str,
    model: Option<&str>,
    effort: Option<&str>,
) -> Result<Box<dyn Conversation>, String> {
    let flags = wire::wire_tuning(id, model, effort);
    if flags.is_err() && effort.is_some() {
        return Err("effort-unavailable".into());
    }
    let workspace = tempfile::tempdir().map_err(|e| e.to_string())?;
    let runtime = WireRuntime::default();
    let session = session(
        &runtime,
        root,
        id,
        workspace.path(),
        flags.as_deref().unwrap_or_default(),
        WireNews {
            changed: Box::new(|_| {}),
            acted: Box::new(|_, _| {}),
        },
    )?;
    // Built first, so a refused model still stops the wire.
    let chat = Chat {
        runtime,
        session,
        _workspace: workspace,
        photo: None,
    };
    match (flags.is_ok(), model) {
        (true, _) => crate::wire_runtime::remember_tuning(&chat.session, model, effort),
        (false, Some(model)) => chat.session.set_model(model)?,
        (false, None) => {}
    }
    Ok(Box::new(chat))
}

impl Conversation for Chat {
    fn send(&mut self, text: &str, photo: Option<Photo>) -> Result<(), &'static str> {
        {
            let state = self
                .session
                .state
                .lock()
                .map_err(|_| "assistant-unavailable")?;
            if state.status != "idle" || !state.asks.is_empty() {
                return Err("assistant-busy");
            }
        }
        if photo.is_some() && !self.session.accepts_image_content() {
            return Err("photo-unsupported");
        }
        self.photo = photo;
        let paths = self
            .photo
            .as_ref()
            .map_or(&[][..], |p| std::slice::from_ref(&p.path));
        self.session
            .send_with_images(text, paths)
            .map_err(|_| "delivery-unknown")
    }

    fn read(&mut self, after: u64) -> Option<Value> {
        let state = self.session.state.lock().ok()?;
        if matches!(state.status, "idle" | "failed" | "ended") {
            self.photo = None;
        }
        let (rows, next, skipped) = state.log_from(after);
        // Even a long conversation stays inside the phone's response budget.
        let mut left = super::review::PAGE_BYTES;
        let mut messages = Vec::new();
        let mut cut = skipped;
        for row in rows
            .iter()
            .rev()
            .filter(|row| matches!(row.role.as_str(), "user" | "assistant"))
        {
            let message =
                json!({"role":row.role, "text":clean(&row.text, MESSAGE_CHARS), "at":row.at_ms});
            let Some(rest) = left.checked_sub(message.to_string().len()) else {
                cut = true;
                break;
            };
            left = rest;
            messages.push(message);
        }
        messages.reverse();
        let live = state
            .live
            .iter()
            .find(|t| t.role == "assistant")
            .map(|t| clean(&t.text, MESSAGE_CHARS));
        let status = if state.asks.is_empty() {
            state.status
        } else {
            "asking"
        };
        let mut page = json!({
            "status": status,
            "events": messages,
            "live": live,
            "next": next,
            "skipped": cut,
        });
        if let Some(pending) = pending_action(&state.asks) {
            page["pendingAction"] = pending;
        }
        Some(page)
    }

    fn busy(&self) -> bool {
        self.session.state.lock().map_or(true, |state| {
            state.status != "idle" || !state.asks.is_empty()
        })
    }

    fn cancel(&mut self) -> Result<(), &'static str> {
        self.session
            .interrupt()
            .map_err(|_| "assistant-unavailable")
    }

    fn set_model(&mut self, model: &str) -> Result<(), &'static str> {
        self.session
            .set_model(model)
            .map_err(|_| "model-unavailable")
    }

    fn decide(&mut self, action_id: &str, confirm: bool, always: bool) -> Result<(), &'static str> {
        let (ask, _) = self.open_ask(action_id, "approval")?;
        let option = approval_option_id(&ask.options, confirm, always).ok_or("action-changed")?;
        self.respond(&ask, Some(option), &[])
    }

    fn answer_question(
        &mut self,
        action_id: &str,
        selections: &[AskSelection],
    ) -> Result<(), &'static str> {
        let (ask, request) = self.open_ask(action_id, "question")?;
        let Some(Reply::Answers(answers)) = request.answer(selections) else {
            return Err("action-changed");
        };
        self.respond(&ask, None, &answers)
    }
}

impl Chat {
    fn open_ask(
        &self,
        action_id: &str,
        kind: &str,
    ) -> Result<(crate::wire_runtime::WireAsk, Pending), &'static str> {
        let state = self.session.state.lock().map_err(|_| "action-changed")?;
        let ask = state
            .asks
            .first()
            .filter(|ask| ask.kind == kind && ask.phone_id.to_string() == action_id)
            .ok_or("action-changed")?;
        Ok((ask.clone(), Pending::wire(ask).ok_or("action-changed")?))
    }

    fn respond(
        &self,
        ask: &crate::wire_runtime::WireAsk,
        option: Option<&str>,
        answers: &[Vec<String>],
    ) -> Result<(), &'static str> {
        self.session
            .answer_if(&ask.id, option, answers, None, |state, current| {
                state.asks.first() == Some(ask) && current == ask
            })
            .map_err(|_| "action-changed")
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "camelCase", deny_unknown_fields)]
pub(super) enum Request {
    Read {
        key: String,
        #[serde(default)]
        after: u64,
    },
    Select {
        key: String,
        agent: Option<String>,
    },
    Send {
        key: String,
        text: String,
        photo: Option<String>,
        #[serde(alias = "assistantName")]
        persona: Option<String>,
    },
    Options {
        key: String,
    },
    SetOptions {
        key: String,
        model: Option<String>,
        effort: Option<String>,
        #[serde(alias = "assistantName")]
        persona: Option<String>,
    },
    Reset {
        key: String,
    },
    Cancel {
        key: String,
    },
    AnswerQuestion {
        key: String,
        #[serde(rename = "actionId")]
        action_id: String,
        selections: Vec<AskSelection>,
    },
    ConfirmTool {
        key: String,
        #[serde(rename = "actionId")]
        action_id: String,
        #[serde(default)]
        mode: Option<String>,
    },
    CancelTool {
        key: String,
        #[serde(rename = "actionId")]
        action_id: String,
    },
    /// The page names its assistant itself where no phone app answers it.
    Rename {
        key: String,
        name: String,
    },
    Call {
        key: String,
        number: String,
        task: String,
        language: String,
    },
    CallStatus {
        key: String,
    },
    HangUp {
        key: String,
    },
}

impl Request {
    #[allow(dead_code)]
    pub(super) fn parse(body: &[u8]) -> Option<Self> {
        serde_json::from_slice::<Self>(body)
            .ok()
            .filter(|ask| !ask.asks_nothing())
    }

    /// Only a message carries its text and one bounded JPEG beside the usual
    /// small request, each counted as it travels (`protocol.dart` `bodyFits`);
    /// no other field borrows either allowance.
    pub(super) fn body_fits(&self, size: usize, app: bool) -> bool {
        let Self::Send { text, photo, .. } = self else {
            return size <= super::server::MAX_BODY;
        };
        let photo = match photo {
            Some(encoded) if app && encoded.len() <= MAX_PHOTO_BASE64 => encoded.len(),
            Some(_) => return false,
            None => 0,
        };
        let text = serde_json::to_string(text).map_or(usize::MAX, |wire| wire.len());
        text <= MAX_TEXT_WIRE && size.saturating_sub(photo + text) <= super::server::MAX_BODY
    }

    /// A `setOptions` that names nothing to set is malformed, as the phone's
    /// own assistant answers it.
    pub(super) fn asks_nothing(&self) -> bool {
        match self {
            Self::SetOptions {
                model: None,
                effort: None,
                persona: None,
                ..
            } => true,
            Self::ConfirmTool {
                action_id, mode, ..
            } => {
                action_id.trim().is_empty()
                    || mode
                        .as_deref()
                        .is_some_and(|m| m != "once" && m != "always")
            }
            Self::CancelTool { action_id, .. } => action_id.trim().is_empty(),
            Self::AnswerQuestion {
                action_id,
                selections,
                ..
            } => action_id.trim().is_empty() || selections.is_empty(),
            _ => false,
        }
    }

    fn key(&self) -> &str {
        match self {
            Self::Read { key, .. }
            | Self::Select { key, .. }
            | Self::Send { key, .. }
            | Self::Call { key, .. }
            | Self::CallStatus { key }
            | Self::HangUp { key }
            | Self::Options { key }
            | Self::SetOptions { key, .. }
            | Self::Reset { key }
            | Self::Cancel { key }
            | Self::AnswerQuestion { key, .. }
            | Self::ConfirmTool { key, .. }
            | Self::CancelTool { key, .. }
            | Self::Rename { key, .. } => key,
        }
    }
}

struct Call {
    id: String,
    provider: String,
    active: bool,
}

/// The model and effort a provider's next conversation starts at; `None`
/// leaves the CLI's own.
#[derive(Clone, Default, PartialEq)]
struct Tuning {
    model: Option<String>,
    effort: Option<String>,
}

/// What a phone sends for "the CLI's own model or effort".
const AUTO: &str = "auto";
/// The longest name a person gives their assistant, in characters.
const PERSONA_CHARS: usize = 32;
/// What could pose as a prompt's own markup in a name.
const PROMPT_MARKS: [&str; 4] = ["</", "<|", "|>", "```"];

/// The efforts a new conversation of `agent` can start at: the launch
/// table's ladder, where the agent's wire takes an effort at its start.
fn efforts(agent: &str) -> Vec<&'static str> {
    orchestration::ladder_efforts(agent)
        .into_iter()
        .filter(|effort| wire::wire_tuning(agent, None, Some(effort)).is_ok())
        .collect()
}

/// One short printable line, or `None` when it is blank.
fn persona(said: &str) -> Result<Option<String>, &'static str> {
    let said = said.trim();
    if said.is_empty() {
        return Ok(None);
    }
    if said.chars().count() > PERSONA_CHARS
        || instruction::text_refusal(said).is_some()
        || PROMPT_MARKS.iter().any(|mark| said.contains(mark))
    {
        return Err("persona-invalid");
    }
    Ok(Some(said.to_owned()))
}

/// The model a phone shows as in use: the one picked, else the catalog's
/// default where it is offered, else the first offered; `None` with none.
/// Only shown: a conversation without a pick starts at the CLI's own.
fn shown_model(picked: Option<&str>, default: Option<&str>, models: &[String]) -> Option<String> {
    picked
        .or_else(|| default.filter(|id| models.iter().any(|m| m == id)))
        .or_else(|| models.first().map(String::as_str))
        .map(str::to_owned)
}

struct Selection {
    scope: String,
    key: String,
    agent: Option<String>,
    chat: Option<Box<dyn Conversation>>,
    call_provider: Option<String>,
    call: Option<Call>,
    /// Per provider, for as long as the grant stands.
    tunings: HashMap<String, Tuning>,
    persona: Option<String>,
    /// The selected agent's model ids, read once per selection.
    models: Option<Vec<String>>,
}

impl Selection {
    fn in_call(&self) -> bool {
        self.call.as_ref().is_some_and(|call| call.active)
    }

    /// A new conversation: the next send starts it, and no cursor or key of
    /// the old one reaches it.
    fn restart(&mut self) {
        self.chat = None;
        self.scope = uuid::Uuid::new_v4().to_string();
        self.key = uuid::Uuid::new_v4().to_string();
    }

    fn tuning(&self) -> Tuning {
        self.agent
            .as_ref()
            .and_then(|agent| self.tunings.get(agent))
            .cloned()
            .unwrap_or_default()
    }

    fn models(&mut self, window: &dyn Window) -> &[String] {
        let agent = self.agent.as_deref().unwrap_or_default();
        self.models.get_or_insert_with(|| {
            window
                .task_models(agent)
                .into_iter()
                .map(|row| row.id)
                .collect()
        })
    }

    /// The selected provider's model and effort and what it may switch to;
    /// empty with no provider selected. A name goes out only once one is
    /// given here: a phone that keeps its own must not see it blanked.
    fn options(&mut self, window: &dyn Window) -> Map<String, Value> {
        let Some(agent) = self.agent.clone() else {
            return Map::new();
        };
        let tuning = self.tuning();
        let mut options = Map::new();
        let models = self.models(window);
        if let Some(model) = shown_model(
            tuning.model.as_deref(),
            orchestration::default_model(&agent),
            models,
        ) {
            options.insert("model".into(), json!(model));
        }
        options.insert("models".into(), json!(models));
        options.insert("efforts".into(), json!(efforts(&agent)));
        options.insert(
            "effort".into(),
            json!(tuning.effort.as_deref().unwrap_or(AUTO)),
        );
        if let Some(name) = &self.persona {
            options.insert("name".into(), json!(name));
            options.insert("nameMax".into(), json!(PERSONA_CHARS));
        }
        options
    }
}

impl Default for Selection {
    fn default() -> Self {
        let scope = uuid::Uuid::new_v4().to_string();
        Self {
            key: scope.clone(),
            scope,
            agent: None,
            chat: None,
            call_provider: None,
            call: None,
            tunings: HashMap::new(),
            persona: None,
            models: None,
        }
    }
}

/// The book's transient grant owns this slot. Copies made for saving the
/// book are references to the same slot, never copies of the conversation.
#[derive(Default)]
pub(super) struct Slot {
    providers: OnceLock<Vec<Provider>>,
    selected: Mutex<Selection>,
}

// Forgetting a phone or revoking its assistant also withdraws permission
// for an active call. Never wait for the gateway under the pairing lock.
impl Drop for Slot {
    fn drop(&mut self) {
        let selected = self
            .selected
            .get_mut()
            .unwrap_or_else(|err| err.into_inner());
        if let Some(call) = selected.call.take().filter(|c| c.active) {
            let _ = std::thread::Builder::new()
                .name("phone-hang-up".into())
                .spawn(move || {
                    let _ = voice::invoke(voice::Action::End(&call.id));
                });
        }
    }
}

impl PartialEq for Slot {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}
impl Eq for Slot {}
impl std::fmt::Debug for Slot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("private assistant")
    }
}

impl Slot {
    /// A configured gateway gives this device a single attempt, even if
    /// the assistant is chosen later. A selection cannot mint another.
    pub fn mobile(call_provider: Option<String>) -> Self {
        Self {
            selected: Mutex::new(Selection {
                call_provider,
                ..Selection::default()
            }),
            providers: OnceLock::new(),
        }
    }

    pub fn call_permission(&self) -> Option<bool> {
        let selected = self.selected.try_lock().ok()?;
        selected.agent.as_ref()?;
        if selected.in_call() {
            return None;
        }
        if selected.call_provider.is_none() {
            voice::provider()?;
        }
        Some(selected.call_provider.is_some())
    }

    pub fn renew_call(&self) -> bool {
        let Some(provider) = voice::provider() else {
            return false;
        };
        self.set_call_provider(Some(provider))
    }

    pub fn set_call_provider(&self, provider: Option<String>) -> bool {
        let Ok(mut selected) = self.selected.try_lock() else {
            return false;
        };
        if selected.agent.is_none() || selected.in_call() || selected.call_provider.is_some() {
            return false;
        }
        selected.call_provider = provider;
        // Revocation and regrant each invalidate a pending confirmation.
        selected.key = uuid::Uuid::new_v4().to_string();
        true
    }

    pub fn describe(&self, window: &dyn Window) -> Value {
        let providers = self.providers.get_or_init(|| window.assistants());
        // A CLI handshake in progress must not stall the work list or stop.
        let mut value =
            json!({"providers": providers, "maxTextBytes": instruction::MAX_TEXT_BYTES});
        if let Ok(mut selection) = self.selected.try_lock() {
            value["scope"] = json!(selection.scope);
            value["key"] = json!(selection.key);
            value["agent"] = json!(selection.agent);
            value["voice"] = json!(selection.call_provider);
            value["inCall"] = json!(selection.in_call());
            value["hasCall"] = json!(selection.call.is_some());
            for (field, option) in selection.options(window) {
                value[field.as_str()] = option;
            }
        }
        value
    }

    pub fn apply(
        &self,
        window: &dyn Window,
        request: Request,
        current: impl Fn() -> bool,
    ) -> Result<Value, &'static str> {
        let mut selected = self.selected.try_lock().map_err(|_| "assistant-busy")?;
        if request.key() != selected.key {
            return Err("assistant-changed");
        }
        let renaming = matches!(request, Request::Rename { .. });
        if !matches!(
            request,
            Request::Read { .. }
                | Request::CallStatus { .. }
                | Request::HangUp { .. }
                | Request::Options { .. }
                | Request::Cancel { .. }
        ) && window.real_device_in_use()
        {
            return Err("real-device-in-use");
        }
        if !current() {
            return Err("assistant-changed");
        }
        let page = match request {
            Request::Select { agent, .. } => {
                if selected.in_call() {
                    return Err("call-active");
                }
                if let Some(id) = &agent
                    && !self
                        .providers
                        .get_or_init(|| window.assistants())
                        .iter()
                        .any(|p| p.id == id)
                {
                    return Err("assistant-unavailable");
                }
                *selected = Selection {
                    agent,
                    call_provider: selected.call_provider.take(),
                    tunings: std::mem::take(&mut selected.tunings),
                    persona: selected.persona.take(),
                    ..Selection::default()
                };
                Value::Null
            }
            Request::Options { .. } => {
                selected.agent.as_ref().ok_or("assistant-unavailable")?;
                // Asked for, so read again: a list can change between asks.
                selected.models = None;
                Value::Null
            }
            Request::SetOptions {
                model,
                effort,
                persona: named,
                ..
            } => {
                if selected.in_call() {
                    return Err("call-active");
                }
                let agent = selected.agent.clone().ok_or("assistant-unavailable")?;
                let named = named.as_deref().map(persona).transpose()?;
                let mut tuning = selected.tuning();
                if let Some(model) = model {
                    tuning.model = if selected.models(window).contains(&model) {
                        Some(model)
                    } else if model == AUTO {
                        None
                    } else {
                        return Err("model-unavailable");
                    };
                }
                if let Some(effort) = effort {
                    tuning.effort = if efforts(&agent).contains(&effort.as_str()) {
                        Some(effort)
                    } else if effort == AUTO {
                        None
                    } else {
                        return Err("effort-unavailable");
                    };
                }
                // A live conversation moves to a new model and keeps its
                // scope and key; an effort, and the CLI's own model back,
                // wait for the next conversation, since a wire takes them
                // only at its start.
                if tuning.model != selected.tuning().model
                    && let Some(model) = &tuning.model
                    && let Some(chat) = &mut selected.chat
                {
                    if chat.busy() {
                        return Err("assistant-busy");
                    }
                    chat.set_model(model)?;
                }
                selected.tunings.insert(agent, tuning);
                if let Some(named) = named {
                    selected.persona = named;
                }
                Value::Null
            }
            Request::Reset { .. } => {
                if selected.in_call() {
                    return Err("call-active");
                }
                selected.restart();
                Value::Null
            }
            Request::Cancel { .. } => {
                // An idle wire has nothing to stop, and stopping one can
                // wait on the CLI while the selection is held.
                if let Some(chat) = &mut selected.chat
                    && chat.busy()
                {
                    chat.cancel()?;
                }
                Value::Null
            }
            Request::AnswerQuestion {
                action_id,
                selections,
                ..
            } => {
                selected
                    .chat
                    .as_mut()
                    .ok_or("action-changed")?
                    .answer_question(&action_id, &selections)?;
                Value::Null
            }
            Request::ConfirmTool {
                action_id, mode, ..
            } => {
                let always = mode.as_deref() == Some("always");
                selected
                    .chat
                    .as_mut()
                    .ok_or("action-changed")?
                    .decide(&action_id, true, always)?;
                Value::Null
            }
            Request::CancelTool { action_id, .. } => {
                selected
                    .chat
                    .as_mut()
                    .ok_or("action-changed")?
                    .decide(&action_id, false, false)?;
                Value::Null
            }
            Request::Rename { name, .. } => {
                selected.persona = persona(&name)?;
                Value::Null
            }
            Request::Read { after, .. } => match &mut selected.chat {
                Some(chat) => chat.read(after).ok_or("assistant-unavailable")?,
                None => Value::Null,
            },
            Request::Call {
                number,
                task,
                language,
                ..
            } => {
                if selected.agent.is_none()
                    || selected.in_call()
                    || !current()
                    || !voice::international(&number)
                    || instruction::text_refusal(&task).is_some()
                {
                    return Err(voice::UNAVAILABLE);
                }
                // One explicit PC grant is spent even if the gateway's reply
                // is lost. The caller cannot repeat the operation after a timeout.
                let provider = selected.call_provider.take().ok_or(voice::UNAVAILABLE)?;
                selected.call = None;
                selected.key = uuid::Uuid::new_v4().to_string();
                let receipt = window
                    .voice(voice::Action::Dial {
                        number: &number,
                        task: &task,
                        language: &language,
                        provider: &provider,
                    })
                    .ok_or(voice::UNCERTAIN)?;
                let call_id = receipt["callId"]
                    .as_str()
                    .filter(|id| !id.is_empty() && receipt["initiated"] == true)
                    .ok_or(voice::UNCERTAIN)?;
                if !current() {
                    let _ = window.voice(voice::Action::End(call_id));
                    return Err("assistant-changed");
                }
                let page = json!({"inCall":true,"state":"initiated","provider":provider});
                selected.call = Some(Call {
                    id: call_id.to_owned(),
                    provider,
                    active: true,
                });
                page
            }
            Request::CallStatus { .. } => {
                // The person must be able to hang up during a slow transcript
                // read. Do not hold the session lock across that network trip.
                let id = selected.call.as_ref().ok_or(voice::UNAVAILABLE)?.id.clone();
                drop(selected);
                let receipt = window
                    .voice(voice::Action::Status(&id))
                    .ok_or(voice::UNCERTAIN)?;
                selected = self.selected.try_lock().map_err(|_| "assistant-busy")?;
                let active = selected
                    .call
                    .as_mut()
                    .filter(|call| call.id == id)
                    .ok_or("assistant-changed")?;
                let call = &receipt["call"];
                if receipt["found"] != true || call["callId"] != id {
                    return Err(voice::UNCERTAIN);
                }
                let state = call["state"].as_str().ok_or(voice::UNCERTAIN)?;
                if call["endedAt"].is_number() || call["endReason"].is_string() {
                    active.active = false;
                }
                json!({"inCall":active.active,"provider":active.provider,"state":clean(state,32),"notes":receipt["notes"]})
            }
            Request::HangUp { .. } => {
                let call = selected
                    .call
                    .as_mut()
                    .filter(|call| call.active)
                    .ok_or(voice::UNAVAILABLE)?;
                let receipt = window
                    .voice(voice::Action::End(&call.id))
                    .ok_or(voice::UNCERTAIN)?;
                if receipt["success"] != true {
                    return Err(voice::UNCERTAIN);
                }
                call.active = false;
                json!({"inCall":false,"state":"ended","provider":call.provider})
            }
            Request::Send {
                text,
                photo,
                persona: named,
                ..
            } => {
                if selected.in_call() {
                    return Err("call-active");
                }
                if let Some(reason) = instruction::text_refusal(&text) {
                    return Err(reason);
                }
                let named = named.as_deref().map(persona).transpose()?;
                let photo = photo.as_deref().map(Photo::from_phone).transpose()?;
                if selected.chat.is_none() {
                    let id = selected.agent.as_deref().ok_or("assistant-unavailable")?;
                    let tuning = selected.tuning();
                    let chat = window
                        .start_assistant(id, tuning.model.as_deref(), tuning.effort.as_deref())
                        .ok_or("assistant-unavailable")?;
                    selected.chat = Some(chat);
                }
                if !current() || window.real_device_in_use() {
                    return Err("assistant-changed");
                }
                // Consume the key before the write. A lost reply can only be
                // resolved by reading; replaying this message is impossible.
                selected.key = uuid::Uuid::new_v4().to_string();
                selected
                    .chat
                    .as_mut()
                    .ok_or("assistant-unavailable")?
                    .send(text.trim(), photo)?;
                if let Some(named) = named {
                    selected.persona = named;
                }
                Value::Null
            }
        };
        if !current() {
            return Err("assistant-changed");
        }
        let mut reply = json!({"key":selected.key, "scope":selected.scope, "agent":selected.agent,
            "maxTextBytes":instruction::MAX_TEXT_BYTES, "page":page});
        for (field, option) in selected.options(window) {
            reply[field.as_str()] = option;
        }
        // A rename is answered with the name it left, blank when cleared.
        if renaming {
            reply["name"] = json!(selected.persona.as_deref().unwrap_or_default());
            reply["nameMax"] = json!(PERSONA_CHARS);
        }
        Ok(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;

    #[cfg(unix)]
    #[test]
    fn a_private_question_and_permission_round_trip_over_the_cli_pipe() {
        use crate::wire_runtime::test_support::{fake_wire_cli, quiet_news};
        use std::time::{Duration, Instant};

        // Only a fixture reads the replies. Deliberately reuse the provider id.
        let (folder, cli) = fake_wire_cli(
            r#"
read -r prompt
echo '{"type":"control_request","request_id":"repeat","request":{"subtype":"can_use_tool","tool_name":"AskUserQuestion","input":{"questions":[{"question":"Colours?","multiSelect":true,"options":[{"label":"Red"},{"label":"Blue"}]}]}}}'
read -r answer
printf '%s\n' "$answer" > "$HERE/answer"
echo '{"type":"control_request","request_id":"repeat","request":{"subtype":"can_use_tool","tool_name":"Read","input":{"file_path":"README.md"}}}'
read -r decision
printf '%s\n' "$decision" > "$HERE/decision"
echo '{"type":"result","subtype":"success","result":"done"}'
"#,
        );
        let runtime = WireRuntime::default();
        let session = runtime
            .start(
                "claude",
                &cli,
                folder.path(),
                "test",
                None,
                None,
                &[],
                &[],
                quiet_news(),
            )
            .unwrap();
        let mut chat = Chat {
            runtime,
            session,
            _workspace: folder,
            photo: None,
        };
        chat.send("Test", None).unwrap();
        let wait_for = |chat: &mut Chat, done: bool| {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let page = chat.read(0).unwrap();
                if done
                    && chat._workspace.path().join("decision").is_file()
                    && page["status"] != "working"
                {
                    return Value::Null;
                }
                if !done && page["pendingAction"].is_object() {
                    return page["pendingAction"].clone();
                }
                assert!(
                    Instant::now() < deadline,
                    "missing CLI fixture response {page}"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        let q = wait_for(&mut chat, false);
        assert_eq!(q["request"]["questions"][0]["multiSelect"], true);
        let first = q["actionId"].as_str().unwrap();
        assert_eq!(chat.decide(first, true, false), Err("action-changed"));
        chat.answer_question(
            first,
            &[AskSelection {
                indices: vec![0, 1],
                other: String::new(),
            }],
        )
        .unwrap();
        let permission = wait_for(&mut chat, false);
        let second = permission["actionId"].as_str().unwrap();
        assert_ne!(first, second);
        assert_eq!(chat.decide(first, true, false), Err("action-changed"));
        assert_eq!(chat.decide(second, true, true), Err("action-changed"));
        chat.decide(second, false, false).unwrap();
        wait_for(&mut chat, true);
        let read = |name| {
            serde_json::from_slice::<Value>(
                &std::fs::read(chat._workspace.path().join(name)).unwrap(),
            )
            .unwrap()
        };
        assert_eq!(
            read("answer")["response"]["response"]["updatedInput"]["answers"]["Colours?"],
            "Red, Blue"
        );
        assert_eq!(read("decision")["response"]["response"]["behavior"], "deny");
    }

    #[test]
    fn a_photo_is_one_bounded_jpeg_in_a_temporary_folder() {
        assert!(Photo::from_phone("/files/image.jpg").is_err());
        assert!(Photo::from_phone(&"A".repeat(MAX_PHOTO_BASE64 + 1)).is_err());
        let mut bytes = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut bytes)
            .encode_image(&image::RgbImage::new(2, 1))
            .unwrap();
        let data = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let photo = Photo::from_phone(&data).unwrap();
        let path = photo.path.clone();
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        drop(photo);
        assert!(!path.exists());
        let length = super::super::server::MAX_BODY + data.len() + r#""Read""#.len();
        let send = Request::Send {
            key: "selected".into(),
            text: "Read".into(),
            photo: Some(data),
            persona: None,
        };
        assert!(send.body_fits(length, true));
        assert!(!send.body_fits(length + 1, true));
        assert!(!send.body_fits(length, false));
        assert!(
            !Request::Read {
                key: "selected".into(),
                after: 0
            }
            .body_fits(length, true)
        );
    }

    #[test]
    fn only_a_messages_own_text_takes_the_text_allowance() {
        let max = super::super::server::MAX_BODY;
        let send = |key: &str, text: &str| Request::Send {
            key: key.into(),
            text: text.into(),
            photo: None,
            persona: None,
        };
        let quoted = "\"\\".repeat(instruction::MAX_TEXT_BYTES / 2);
        assert_eq!(quoted.len(), instruction::MAX_TEXT_BYTES);
        assert!(send("k", &quoted).body_fits(max + MAX_TEXT_WIRE, false));
        assert!(!send("k", &quoted).body_fits(max + MAX_TEXT_WIRE + 1, false));
        // A short text lends its allowance to no other field.
        assert!(!send("k", "hi").body_fits(max + MAX_TEXT_WIRE, false));
        let rename = Request::Rename {
            key: "k".into(),
            name: "n".into(),
        };
        assert!(rename.body_fits(max, false));
        assert!(!rename.body_fits(max + 1, false));
    }

    #[test]
    fn a_name_is_one_short_line_without_prompt_markup() {
        assert_eq!(persona("  "), Ok(None));
        assert_eq!(persona(" 자비스 "), Ok(Some("자비스".into())));
        let long = "a".repeat(PERSONA_CHARS + 1);
        for said in ["</system>", "<|im_start|>", "a|>b", "```", long.as_str()] {
            assert_eq!(persona(said), Err("persona-invalid"), "{said}");
        }
    }

    #[test]
    fn the_model_shown_is_never_blank_while_some_are_offered() {
        let models = ["first".to_string(), "default".to_string()];
        assert_eq!(
            shown_model(Some("picked"), Some("default"), &models).as_deref(),
            Some("picked")
        );
        assert_eq!(
            shown_model(None, Some("default"), &models).as_deref(),
            Some("default")
        );
        assert_eq!(
            shown_model(None, Some("unlisted"), &models).as_deref(),
            Some("first")
        );
        assert_eq!(shown_model(None, Some("default"), &[]), None);
    }

    #[test]
    fn request_parse_validates_confirm_and_cancel_tool_action_id() {
        let confirm = Request::parse(br#"{"action":"confirmTool","key":"k1","actionId":"42"}"#)
            .expect("valid confirmTool");
        assert!(matches!(
            confirm,
            Request::ConfirmTool { ref key, ref action_id, ref mode }
                if key == "k1" && action_id == "42" && mode.is_none()
        ));
        assert_eq!(confirm.key(), "k1");

        let confirm_once =
            Request::parse(br#"{"action":"confirmTool","key":"k1","actionId":"42","mode":"once"}"#)
                .expect("valid confirmTool with mode=once");
        assert!(matches!(
            confirm_once,
            Request::ConfirmTool { ref mode, .. } if mode.as_deref() == Some("once")
        ));

        let confirm_always = Request::parse(
            br#"{"action":"confirmTool","key":"k1","actionId":"42","mode":"always"}"#,
        )
        .expect("valid confirmTool with mode=always");
        assert!(matches!(
            confirm_always,
            Request::ConfirmTool { ref mode, .. } if mode.as_deref() == Some("always")
        ));

        let cancel = Request::parse(br#"{"action":"cancelTool","key":"k2","actionId":"\"req\""}"#)
            .expect("valid cancelTool");
        assert!(matches!(
            cancel,
            Request::CancelTool { ref key, ref action_id } if key == "k2" && action_id == "\"req\""
        ));
        assert_eq!(cancel.key(), "k2");

        for bad in [
            br#"{"action":"confirmTool","key":"k1"}"#.as_slice(),
            br#"{"action":"confirmTool","key":"k1","actionId":""}"#.as_slice(),
            br#"{"action":"confirmTool","key":"k1","actionId":"   "}"#.as_slice(),
            br#"{"action":"confirmTool","key":"k1","actionId":"42","mode":"bogus"}"#.as_slice(),
            br#"{"action":"cancelTool","key":"k1"}"#.as_slice(),
            br#"{"action":"cancelTool","key":"k1","actionId":""}"#.as_slice(),
            br#"{"action":"cancelTool","key":"k1","actionId":"   "}"#.as_slice(),
            br#"{"action":"cancelTool","key":"k1","actionId":"42","mode":"always"}"#.as_slice(),
        ] {
            assert!(
                Request::parse(bad).is_none(),
                "expected rejection for {}",
                String::from_utf8_lossy(bad)
            );
        }
    }

    #[test]
    fn a_single_confirmation_cannot_become_a_persistent_grant() {
        let opt = |kind: &str| crate::wire_runtime::WireOption {
            id: kind.into(),
            kind: kind.into(),
            label: None,
        };
        let both = [opt("allow_always"), opt("allow_once"), opt("reject_once")];
        assert_eq!(approval_option_id(&both, true, false), Some("allow_once"));
        assert_eq!(approval_option_id(&both, true, true), Some("allow_always"));
        assert_eq!(approval_option_id(&both, false, false), Some("reject_once"));
        assert_eq!(approval_option_id(&both[..1], true, false), None);
        assert_eq!(
            approval_option_id(&[opt("reject_always")], false, false),
            None
        );
        assert_eq!(approval_option_id(&[], true, true), None);
    }

    #[test]
    fn pending_action_only_projects_safe_requests_and_uses_an_instance_id() {
        use crate::wire_runtime::{WireAsk, WireOption};
        let opt = |id: &str, kind: &str| WireOption {
            id: id.into(),
            kind: kind.into(),
            label: None,
        };
        let ask = |id: Value,
                   kind: &'static str,
                   tool: &str,
                   summary: Option<&str>,
                   options: Vec<WireOption>| WireAsk {
            phone_id: uuid::Uuid::new_v4(),
            id,
            call_id: None,
            kind,
            method: "can_use_tool".into(),
            tool: tool.into(),
            summary: summary.map(str::to_owned),
            plan: None,
            edits: Vec::new(),
            options,
            questions: Vec::new(),
            grant: None,
        };

        assert_eq!(pending_action(&[]), None);
        assert_eq!(
            pending_action(&[ask(
                json!(1),
                "question",
                "AskUserQuestion",
                None,
                Vec::new()
            )]),
            None
        );

        let mut prompt = ask(
            json!(7),
            "approval",
            "Bash",
            Some("pwd"),
            vec![
                opt("yes", "allow_once"),
                opt("no", "reject_once"),
                opt("session", "allow_always"),
            ],
        );
        let card = pending_action(std::slice::from_ref(&prompt)).unwrap();
        assert_eq!(card["actionId"], prompt.phone_id.to_string());
        assert_eq!(card["target"], "pwd");
        assert_eq!(card["allowAlways"], true);
        prompt.options.pop();
        assert!(
            pending_action(&[prompt])
                .unwrap()
                .get("allowAlways")
                .is_none()
        );

        let mut q = ask(json!(7), "question", "AskUserQuestion", None, vec![]);
        q.questions.push(crate::wire_runtime::WireQuestion {
            id: "choice".into(),
            header: "Which".into(),
            question: "Colour?".into(),
            options: vec![],
            other: true,
            multi_select: false,
            secret: false,
        });
        let question = pending_action(std::slice::from_ref(&q)).unwrap();
        assert_ne!(question["actionId"], card["actionId"]);
        assert_eq!(question["request"]["questions"][0]["question"], "Colour?");
        assert_eq!(question["request"]["allowOther"], json!([true]));
        q.questions[0].secret = true;
        assert!(pending_action(&[q]).is_none());
        assert!(
            pending_action(&[ask(json!("req-1"), "approval", "Write", None, vec![])]).is_none()
        );
    }

    #[test]
    fn slot_apply_routes_confirm_and_cancel_tool_and_validates_state() {
        use std::sync::Arc;

        struct TestWindow;
        impl Window for TestWindow {
            fn now_ms(&self) -> i64 {
                0
            }
            fn status(&self) -> super::super::server::StatusView {
                super::super::server::StatusView {
                    version: "0".into(),
                    name: "test".into(),
                }
            }
            fn panes(&self) -> Vec<super::super::server::PaneView> {
                Vec::new()
            }
            fn assistants(&self) -> Vec<Provider> {
                vec![Provider {
                    id: "claude",
                    name: "Claude",
                }]
            }
            fn start_assistant(
                &self,
                _agent: &str,
                _model: Option<&str>,
                _effort: Option<&str>,
            ) -> Option<Box<dyn Conversation>> {
                None
            }
        }

        struct FakeChat {
            expected_id: String,
            decisions: Arc<Mutex<Vec<(String, bool, bool)>>>,
        }
        impl Conversation for FakeChat {
            fn send(&mut self, _text: &str, _photo: Option<Photo>) -> Result<(), &'static str> {
                Ok(())
            }
            fn read(&mut self, _after: u64) -> Option<Value> {
                Some(json!({"status": "idle", "events": []}))
            }
            fn busy(&self) -> bool {
                false
            }
            fn cancel(&mut self) -> Result<(), &'static str> {
                Ok(())
            }
            fn set_model(&mut self, _model: &str) -> Result<(), &'static str> {
                Ok(())
            }
            fn decide(
                &mut self,
                action_id: &str,
                confirm: bool,
                always: bool,
            ) -> Result<(), &'static str> {
                if action_id != self.expected_id {
                    return Err("action-changed");
                }
                self.decisions
                    .lock()
                    .unwrap()
                    .push((action_id.to_owned(), confirm, always));
                Ok(())
            }
        }

        let win = TestWindow;
        let slot = Slot::default();
        let key = slot.describe(&win)["key"].as_str().unwrap().to_owned();

        assert_eq!(
            slot.apply(
                &win,
                Request::ConfirmTool {
                    key: "wrong-key".into(),
                    action_id: "1".into(),
                    mode: None,
                },
                || true
            ),
            Err("assistant-changed")
        );

        assert_eq!(
            slot.apply(
                &win,
                Request::ConfirmTool {
                    key: key.clone(),
                    action_id: "1".into(),
                    mode: None,
                },
                || true
            ),
            Err("action-changed")
        );

        let decisions = Arc::new(Mutex::new(Vec::new()));
        {
            let mut selected = slot.selected.lock().unwrap();
            selected.agent = Some("claude".into());
            selected.chat = Some(Box::new(FakeChat {
                expected_id: "1".into(),
                decisions: Arc::clone(&decisions),
            }));
        }

        assert_eq!(
            slot.apply(
                &win,
                Request::ConfirmTool {
                    key: key.clone(),
                    action_id: "mismatch".into(),
                    mode: None,
                },
                || true
            ),
            Err("action-changed")
        );

        let ok_confirm = slot
            .apply(
                &win,
                Request::ConfirmTool {
                    key: key.clone(),
                    action_id: "1".into(),
                    mode: None,
                },
                || true,
            )
            .expect("confirm succeeds");
        assert_eq!(ok_confirm["key"], key);
        assert_eq!(ok_confirm["page"], Value::Null);

        let ok_confirm_once = slot
            .apply(
                &win,
                Request::ConfirmTool {
                    key: key.clone(),
                    action_id: "1".into(),
                    mode: Some("once".into()),
                },
                || true,
            )
            .expect("confirm with mode=once succeeds");
        assert_eq!(ok_confirm_once["key"], key);
        assert_eq!(ok_confirm_once["page"], Value::Null);

        let ok_confirm_always = slot
            .apply(
                &win,
                Request::ConfirmTool {
                    key: key.clone(),
                    action_id: "1".into(),
                    mode: Some("always".into()),
                },
                || true,
            )
            .expect("confirm with mode=always succeeds");
        assert_eq!(ok_confirm_always["key"], key);
        assert_eq!(ok_confirm_always["page"], Value::Null);

        let ok_cancel = slot
            .apply(
                &win,
                Request::CancelTool {
                    key: key.clone(),
                    action_id: "1".into(),
                },
                || true,
            )
            .expect("cancel succeeds");
        assert_eq!(ok_cancel["key"], key);
        assert_eq!(ok_cancel["page"], Value::Null);

        assert_eq!(
            *decisions.lock().unwrap(),
            vec![
                ("1".to_owned(), true, false),
                ("1".to_owned(), true, false),
                ("1".to_owned(), true, true),
                ("1".to_owned(), false, false),
            ]
        );
    }
}
