//! The one door every Jev request passes before a byte of it leaves the
//! machine (docs/design/jev-settings-20260917.md §3).
//!
//! In order, each refusal named by its own token ([`Refused`]):
//!
//! 1. a key to send with — `no_key`;
//! 2. Jev switched on (`smart.jev.enabled`) — `off`;
//! 3. the person's consent for the workspace the words come from
//!    (`smart.jev.workspaces`) — `not_consented`;
//! 4. room in the day's budget (`smart.jev.dailyRequests`) — `budget`.
//!
//! A request that passes all four is cleared. Every text its use's row points
//! at ([`super::Sent`]) loses each line that may carry a credential — the whole
//! line, because a mask cannot see a value under a name that says nothing
//! ([`crate::credential::may_carry_a_credential`], the one table every road
//! that must not carry a credential onward reads) — and is then cut to its
//! cap. What comes out is the request body's bytes, and the programs that ask
//! send those and nothing else.
//!
//! Consent is read from the person's own settings file and nowhere else. A
//! repository arrives with its own `.zo/settings.json`; if that file could
//! name the workspace it sits in, a clone would consent for the person. What
//! a consented root carries with it is its own linked worktrees
//! ([`JevSettings::consents`]), which that same clone cannot become.
//!
//! [`may_send`] is pure. [`pass`] reads the day's count and counts the request
//! the door lets through ([`super::count`]); reading the settings and writing a
//! refusal's row belong to the program that asks.
//!
//! A memo stands between the door and the wire ([`pass_remembering`],
//! [`super::memo`]): once the four questions are answered, the cleared bytes
//! are looked up, and a hit under a seat that may answer from it is a request
//! that passed and does not leave — no byte sent, no place taken in the day.
//! The memo is asked after consent and the switch, never before: a memo hit
//! is still the person's words being judged, and a workspace they withdrew
//! consent from is answered by nothing, remembered or not.
//!
//! A judgment asked twice meets the fourth question twice. The second request
//! ([`super::hedge`]) carries the bytes the door already cleared, so consent,
//! the switch and the key have been answered for it; what has not is the day's
//! budget, and [`count_a_hedge`] asks that one before the second request may
//! leave.

use std::path::Path;
use std::time::Instant;

use serde_json::{Map, Value};

use super::{CUT_MARK, Cap, JevMode, JevUse, SMART_SETTINGS_KEY, count, memo};
use crate::credential::{MASK, may_carry_a_credential};

/// The object under `smart` the door's own settings live in.
pub const JEV_SETTINGS_KEY: &str = "jev";
/// `smart.jev.enabled`: `false` stops every use at once.
pub const ENABLED_SETTING: &str = "enabled";
/// `smart.jev.workspaces`: the workspace roots a person consented to send
/// words from. A folder under a root is consented; a folder beside it is not.
pub const WORKSPACES_SETTING: &str = "workspaces";
/// The one word `smart.jev.workspaces` may hold that is not a folder: every
/// folder (2026-09-23, docs/design/jev-settings-20260917.md §3 3항 개정) —
/// what the settings pane's one switch writes when a person turns Jev on.
/// Read by [`JevSettings::consents`] and nowhere else, so zo and the window
/// hear it the same way.
pub const EVERY_WORKSPACE: &str = "*";
/// `smart.jev.dailyRequests`: the most requests one local day may send. Unset,
/// every request is counted and none is refused for the count — a default is
/// chosen from measured days, never written before there are any.
pub const DAILY_REQUESTS_SETTING: &str = "dailyRequests";
/// `smart.jev.customHourlyRequests`: the most requests every person's
/// decision sends together in one local hour (t-62170), read by
/// [`custom_hourly_requests`]. The day's budget still holds over it.
pub const CUSTOM_HOURLY_REQUESTS_SETTING: &str = "customHourlyRequests";

/// The key a ledger row keeps how many requests it sent under: `0` when the
/// door refused it or a memo answered.
pub const REQUESTS_KEY: &str = "requests";
/// The key a ledger row keeps how many lines the door withheld under. Every
/// row written since the door carries it, so a row without it predates the
/// door.
pub const REDACTED_LINES_KEY: &str = "redactedLines";

/// The key a request body names its model under, and the key the answer
/// names the version that answered under — the vendor's word for both
/// (docs.typesafe.ai/api: `model` in the request and in the response).
pub const WIRE_MODEL_KEY: &str = "model";

/// What a ledger row's `outcome` says when an answer arrived and passed the
/// use's own checks. Every Jev ledger spells it this way, and one word is what
/// lets a reader of somebody else's ledger — the hedge rule's sample of past
/// latencies ([`super::hedge`]) — know an answer from a wall.
pub const ANSWERED_OUTCOME: &str = "answered";

/// What a withheld line reads as in what is sent.
pub const WITHHELD_LINE: &str = MASK;

/// Whether a ledger row was written before the door existed: a JSON object
/// without [`REDACTED_LINES_KEY`]. A line that is not a JSON object says
/// nothing either way, and reads as not.
#[must_use]
pub fn predates_the_door(row: &str) -> bool {
    serde_json::from_str::<Value>(row)
        .ok()
        .and_then(|row| {
            row.as_object()
                .map(|fields| !fields.contains_key(REDACTED_LINES_KEY))
        })
        .unwrap_or(false)
}

/// Whether a person turned Jev on with the switch: `smart.jev.enabled` is
/// written, and is `true` (2026-09-23, docs/design/jev-settings-20260917.md
/// §6.1).
///
/// Not [`JevSettings::enabled`], which is the door's second question and
/// lets a request through while the key is absent — the door predates the
/// switch, and a machine whose seats were set one by one never wrote it.
/// This is the other half of the same key: whether a seat nobody wrote a
/// word for asks at all ([`JevUse::mode_in`]). Absent, it does not — so a
/// machine that has never met Jev sends nothing and writes no refusal rows,
/// and an agent there is offered no Jev tool.
#[must_use]
pub fn switched_on(root: &Value) -> bool {
    root.get(SMART_SETTINGS_KEY)
        .and_then(|smart| smart.get(JEV_SETTINGS_KEY))
        .and_then(|jev| jev.get(ENABLED_SETTING))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// Why a switch was not written: the value under this key of `smart` is not
/// an object, and a writer that replaced it would lose what the person put
/// there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotAnObject(pub &'static str);

/// Turn Jev on in a settings document's `smart` object — the one switch a
/// person sees (§6.1): the switch `true`, consent for every folder
/// ([`EVERY_WORKSPACE`], the list the person kept replaced by it), and every
/// use's own word removed, so each stands at its row's recommendation
/// ([`JevUse::mode_in`]). The day's limit, the model pin and everything else
/// under `smart` stay as they stood. Saved built-in edits and deletions keep
/// their choices, including a legacy off word for clients without the editor.
/// A second press changes nothing.
///
/// Here rather than in the window that writes it, because this is what the
/// switch MEANS, and the readers of what it wrote — [`switched_on`],
/// [`JevSettings::consents`], [`JevUse::mode_in`] — live beside it.
///
/// # Errors
/// A `smart.jev` that is not an object; nothing is changed.
pub fn switch_on(smart: &mut Map<String, Value>) -> Result<(), NotAnObject> {
    let jev = jev_object(smart)?;
    jev.insert(ENABLED_SETTING.to_string(), Value::Bool(true));
    jev.insert(
        WORKSPACES_SETTING.to_string(),
        Value::Array(vec![Value::from(EVERY_WORKSPACE)]),
    );
    let definitions = super::builtin::read(&serde_json::json!({(SMART_SETTINGS_KEY): &*smart}));
    for row in &super::JEV_USES {
        if let Some(mode) = definitions
            .get(row.id)
            .and_then(|saved| saved.legacy_mode(row))
        {
            smart.insert(
                row.setting.to_string(),
                Value::String(mode.key().to_string()),
            );
        } else {
            smart.remove(row.setting);
        }
    }
    Ok(())
}

/// Turn Jev off in a settings document's `smart` object: the switch `false`
/// and nothing else, so the next press on finds the day's limit, the pin
/// and any word a person wrote by hand where they left them. The door then
/// refuses every request with `off` ([`may_send`]), and a seat nobody wrote a
/// word for asks nothing.
///
/// # Errors
/// A `smart.jev` that is not an object; nothing is changed.
pub fn switch_off(smart: &mut Map<String, Value>) -> Result<(), NotAnObject> {
    jev_object(smart)?.insert(ENABLED_SETTING.to_string(), Value::Bool(false));
    Ok(())
}

/// `smart.jev` as an object, made when it is missing and refused when it
/// holds something else.
fn jev_object(smart: &mut Map<String, Value>) -> Result<&mut Map<String, Value>, NotAnObject> {
    smart
        .entry(JEV_SETTINGS_KEY)
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or(NotAnObject(JEV_SETTINGS_KEY))
}

/// The door's settings, as the person's own settings file holds them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JevSettings {
    /// Personal built-in decisions, shared by the window and zo request doors.
    pub decisions: super::builtin::Decisions,
    pub enabled: bool,
    pub workspaces: Vec<String>,
    /// `None` when unset: counted, never refused for the count.
    pub daily_requests: Option<u64>,
    /// The model every request this door clears names
    /// ([`super::MODEL_SETTING`], t-6187): the vendor's alias unless the
    /// person pinned a version.
    pub model: String,
}

impl JevSettings {
    /// The door's settings in a settings document (`smart.jev`, resolved
    /// provider from `smart.judgmentProvider`, and the legacy pin `smart.jevModel`
    /// when `kind == "jev"`). Absent, Jev is on, nothing is consented, nothing
    /// is capped and the alias is asked. A value of the wrong shape never widens
    /// what is sent: a switch that is not `true` or `false` is off, a workspace
    /// that is not a non-empty string is skipped, a budget that is not a whole
    /// number sends nothing, and a pin that is not one word is no pin.
    #[must_use]
    pub fn from_root(root: &Value) -> Self {
        let decisions = super::builtin::read(root);
        let model = match judgment_provider::Provider::from_root(root) {
            Ok(provider) => provider.identity(),
            Err(_) => String::new(),
        };
        let Some(jev) = root
            .get(SMART_SETTINGS_KEY)
            .and_then(|smart| smart.get(JEV_SETTINGS_KEY))
        else {
            return Self {
                decisions,
                enabled: true,
                workspaces: Vec::new(),
                daily_requests: None,
                model,
            };
        };
        let Some(jev) = jev.as_object() else {
            return Self {
                decisions,
                enabled: false,
                workspaces: Vec::new(),
                daily_requests: None,
                model,
            };
        };
        let enabled = jev.get(ENABLED_SETTING).is_none_or(|on| on == true);
        let workspaces = jev
            .get(WORKSPACES_SETTING)
            .and_then(Value::as_array)
            .map(|roots| {
                roots
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|root| !root.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let daily_requests = match jev.get(DAILY_REQUESTS_SETTING) {
            None | Some(Value::Null) => None,
            Some(cap) => Some(cap.as_u64().unwrap_or(0)),
        };
        Self {
            decisions,
            enabled,
            workspaces,
            daily_requests,
            model,
        }
    }

    /// Whether the person consented to the words of `workspace`: a consented
    /// root, a folder under one, or a linked git worktree of a checkout that
    /// is one.
    ///
    /// The worktree arm is what makes a run of workers answerable. A worker
    /// works in a checkout cut from the person's own — `git worktree add` —
    /// and named a folder the person never typed, so on the rule's first
    /// spelling 86% of one run's step-effort rows were `not_consented`
    /// (t-4781): a whole run of judgments refused for a repository the person
    /// HAD consented to. It does not reopen what this module's head refuses:
    /// consent is still read from the person's own settings file, and a clone
    /// cannot make itself a worktree of a consented checkout — only that
    /// checkout can cut one.
    ///
    /// A linked checkout must be registered by its owning repository: the
    /// untrusted checkout's own pointer alone cannot grant consent. A root
    /// that is directly consented needs no Git ownership lookup.
    #[must_use]
    pub fn consents(&self, workspace: &str) -> bool {
        let resolved;
        let workspace = if Path::new(workspace).is_absolute() {
            resolved = resolved_path(Path::new(workspace));
            resolved.as_str()
        } else {
            workspace
        };
        self.names(workspace) || self.owns_a_consented_checkout(Path::new(workspace))
    }

    /// The checkout that owns `workspace`'s repository is one of the consented
    /// roots — the arm that answers for a linked worktree.
    ///
    /// A workspace that is not an absolute path is one nobody could name, and
    /// consents to nothing, exactly as a workspace of `None` does: asking git
    /// about a relative path would ask about the ASKING PROGRAM's directory,
    /// and a crate test's cwd is not the words' workspace.
    fn owns_a_consented_checkout(&self, workspace: &Path) -> bool {
        workspace.is_absolute()
            && crate::git_dir::owning_checkout_of(workspace)
                .is_some_and(|checkout| self.names(&resolved_path(&checkout)))
    }

    /// One of the consented roots IS `workspace` or holds it, compared segment
    /// by segment (`/a/bc` is not under `/a/b`) — or the person consented to
    /// every folder, and `workspace` is one a program could name: absolute,
    /// as the relative one consents to nothing on any other road either.
    fn names(&self, workspace: &str) -> bool {
        if Path::new(workspace)
            .components()
            .any(|part| part == std::path::Component::ParentDir)
        {
            return false;
        }
        (self.everywhere() && Path::new(workspace).is_absolute())
            || self
                .folders()
                .any(|root| crate::vault::inside_or_equal(root, workspace))
    }

    /// Whether the person consented to every folder ([`EVERY_WORKSPACE`]) —
    /// the switch's own consent (§6.1).
    #[must_use]
    pub fn everywhere(&self) -> bool {
        self.workspaces.iter().any(|root| root == EVERY_WORKSPACE)
    }

    /// The folders the person consented to by name — every root but the
    /// every-folder word, which is not one.
    pub fn folders(&self) -> impl Iterator<Item = &str> + '_ {
        self.workspaces
            .iter()
            .map(String::as_str)
            .filter(|root| *root != EVERY_WORKSPACE)
    }

    /// These settings with each root spelled as the filesystem spells it, the
    /// way the asking program spells its working directory (`/tmp` is
    /// `/private/tmp` on macOS). A root that does not resolve is kept as
    /// written.
    #[must_use]
    pub fn resolved(mut self) -> Self {
        // The every-folder word is not a path: resolved, it would name
        // whatever the asking program's own directory holds under that name.
        for root in self
            .workspaces
            .iter_mut()
            .filter(|root| *root != EVERY_WORKSPACE)
        {
            *root = resolved_path(Path::new(root.as_str()));
        }
        self
    }
}

/// `path` as the filesystem spells it, or as given when it does not resolve.
#[must_use]
pub fn resolved_path(path: &Path) -> String {
    std::fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

/// Why the door sent nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// No key to send with.
    NoKey,
    /// `smart.jev.enabled` is `false`.
    Off,
    /// The words come from a workspace the person has not consented to.
    NotConsented,
    /// The day's budget is spent.
    Budget,
    /// A person's decision has sent the most it sends in an hour, or every
    /// decision together has ([`pass_within_the_hour`], t-62170): an hour
    /// is full.
    HourlyBudget,
    /// The door could not count the request in its hours: their lock stayed
    /// busy past the door's wait, or an hour file could not be read, counted
    /// or returned ([`pass_within_the_hour`]). Nothing was sent, and the
    /// hours may have room, so it is no [`Self::HourlyBudget`]: a ledger, a
    /// count and a pane tell the two apart (t-107869).
    Uncounted,
    /// The model pin or a saved question no longer matches the prepared batch.
    SettingsChanged,
    /// The seat rests, so asking now would hold the judgment server for
    /// nothing: its server asked for a wait that has not passed, its smallest
    /// request is longer than its provider reads, or it applies nothing and
    /// its own recent requests went unanswered. zo's door asks this one
    /// (t-58193); a row of it sent nothing.
    Resting,
}

impl Refused {
    /// Every refusal, in the order the door asks.
    pub const ALL: [Self; 8] = [
        Self::NoKey,
        Self::Off,
        Self::NotConsented,
        Self::Budget,
        Self::HourlyBudget,
        Self::Uncounted,
        Self::SettingsChanged,
        Self::Resting,
    ];

    /// The token a ledger row, a counter and a pane name this refusal by.
    #[must_use]
    pub const fn token(self) -> &'static str {
        match self {
            Self::NoKey => "no_key",
            Self::Off => JevMode::Off.key(),
            Self::NotConsented => "not_consented",
            Self::Budget => "budget",
            Self::HourlyBudget => "hourly_budget",
            Self::Uncounted => "uncounted",
            Self::SettingsChanged => "settings_changed",
            Self::Resting => "resting",
        }
    }

    /// The refusal a ledger token names, if it names one.
    #[must_use]
    pub fn from_token(token: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|refused| refused.token() == token)
    }

    /// Whether the door would give this refusal again to the same request
    /// until something outside the asking program changes — and, when it
    /// would, the clock span past which it may answer otherwise (t-106308).
    /// A program that asks far more often than the door lets through (a
    /// pane's agent runs thousands of commands a week) writes such a refusal
    /// once per span, not once per ask. A settings file read again may lift
    /// any of them sooner; the span is only the latest. `None` for a refusal
    /// a moment's race or a server's own wait decides, which the next ask may
    /// not meet.
    #[must_use]
    pub const fn repeats(self) -> Option<Span> {
        match self {
            // A key put in, consent given or the switch turned on shows in
            // the settings file; with no new reading, an hour bounds it.
            Self::NoKey | Self::Off | Self::NotConsented | Self::HourlyBudget => Some(Span::Hour),
            Self::Budget => Some(Span::Day),
            Self::Uncounted | Self::SettingsChanged | Self::Resting => None,
        }
    }

    /// Whether this refusal is the asking folder's own: the door refuses the
    /// words of that folder and may let another folder's through in the same
    /// span. A program that quiets a refusal that repeats ([`Self::repeats`])
    /// quiets it for that folder alone; every other one holds for the
    /// machine — the key, the switch, the day and the hours are the
    /// machine's.
    #[must_use]
    pub const fn of_the_folder(self) -> bool {
        match self {
            Self::NotConsented => true,
            Self::NoKey
            | Self::Off
            | Self::Budget
            | Self::HourlyBudget
            | Self::Uncounted
            | Self::SettingsChanged
            | Self::Resting => false,
        }
    }
}

/// The local clock span a refused request is refused for at the longest
/// ([`Refused::repeats`]): the hour or the day the door counts it in
/// ([`count::hour_of`], [`count::day_of`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Span {
    Hour,
    Day,
}

/// What the door is told about one request.
#[derive(Debug, Clone, Copy)]
pub struct Asking<'a> {
    /// A key is configured to send with.
    pub key: bool,
    pub settings: &'a JevSettings,
    /// The workspace the words come from, spelled as the filesystem spells it;
    /// `None` when the asking program cannot say, which consents to nothing.
    pub workspace: Option<&'a str>,
    /// Requests already counted today, across every use and program.
    pub sent_today: u64,
}

/// A request the door let through: the body's bytes, and how many lines of
/// what is sent were withheld.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cleared {
    decision_rubric: Option<u32>,
    bytes: Vec<u8>,
    withheld_lines: usize,
    review: Option<super::learning::store::Target>,
}

impl Cleared {
    /// The edited decision rubric that actually produced these bytes.
    #[must_use]
    pub const fn decision_rubric(&self) -> Option<u32> {
        self.decision_rubric
    }

    /// Attach local evidence retention only after the host read the existing
    /// label-draft preference. This metadata is never sent to the provider.
    #[must_use]
    pub fn with_review(mut self, home: &Path, seat: &JevUse, workspace: &str) -> Self {
        self.review = Some(super::learning::store::Target::new(home, seat, workspace));
        self
    }

    /// Attach a real local session/task identity without changing wire bytes.
    #[must_use]
    pub fn with_review_origin(mut self, namespace: &str, origin: &str) -> Self {
        if let Some(target) = &mut self.review {
            target.bind_origin(namespace, origin);
        }
        self
    }

    /// Prepare a bounded copy only for a request opted into local review.
    #[must_use]
    pub fn prepare_review(&self) -> Option<super::learning::store::Pending> {
        super::learning::store::Pending::prepare(self.review.as_ref()?, &self.review_bytes())
    }

    /// The body a local review keeps: these bytes with each attachment's
    /// media replaced by what it was — its kind, MIME type and resolution,
    /// and its decoded length or its address — so no kept case holds a
    /// screenshot's base64. A body without attachments is kept as sent.
    #[must_use]
    pub fn review_bytes(&self) -> std::borrow::Cow<'_, [u8]> {
        let Ok(mut body) = serde_json::from_slice::<Value>(&self.bytes) else {
            return std::borrow::Cow::Borrowed(&self.bytes);
        };
        match body.get_mut("attachments") {
            None => return std::borrow::Cow::Borrowed(&self.bytes),
            Some(Value::Array(media)) => {
                for item in media {
                    *item = media_summary(item);
                }
            }
            Some(other) => *other = Value::Null,
        }
        std::borrow::Cow::Owned(body.to_string().into_bytes())
    }

    /// The request body, exactly as it may be sent.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    #[must_use]
    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }

    /// Lines withheld from what is sent because they may carry a credential.
    #[must_use]
    pub const fn withheld_lines(&self) -> usize {
        self.withheld_lines
    }
}

/// What a review keeps of one attachment: everything but its bytes, whose
/// length is read off the base64 that carried them.
fn media_summary(item: &Value) -> Value {
    let mut kept = Map::new();
    for key in ["type", "mime_type", "resolution", "uri"] {
        if let Some(value) = item.get(key) {
            kept.insert(key.to_string(), value.clone());
        }
    }
    if let Some(data) = item.get("data").and_then(Value::as_str) {
        kept.insert(
            "byte_len".to_string(),
            Value::from(data.trim_end_matches('=').len() * 3 / 4),
        );
    }
    Value::Object(kept)
}

/// Whether one more request fits in the day, `sent` already counted.
#[must_use]
pub fn within_budget(settings: &JevSettings, sent: u64) -> bool {
    settings.daily_requests.is_none_or(|most| sent < most)
}

/// The most requests every person's decision sends together in one local
/// hour, as the person's settings hold it ([`CUSTOM_HOURLY_REQUESTS_SETTING`]):
/// [`super::custom::ALL_HOURLY_DEFAULT`] unset, and none for a value that is
/// not a whole number — a bound of the wrong shape never widens what is
/// sent, as a day's budget of the wrong shape sends nothing.
#[must_use]
pub fn custom_hourly_requests(root: &Value) -> u64 {
    match root
        .get(SMART_SETTINGS_KEY)
        .and_then(|smart| smart.get(JEV_SETTINGS_KEY))
        .and_then(|jev| jev.get(CUSTOM_HOURLY_REQUESTS_SETTING))
    {
        None | Some(Value::Null) => super::custom::ALL_HOURLY_DEFAULT,
        Some(most) => most.as_u64().unwrap_or(0),
    }
}

/// Ask the door about one request of `row`'s, its body built as the use
/// builds it. Cleared, the body's pointed-at texts have lost every line that
/// may carry a credential and are cut to their caps, and the body names the
/// model the person pinned ([`JevSettings::model`]), over whatever the
/// program wrote there.
///
/// # Errors
/// The first of the door's four questions the request fails.
pub fn may_send(row: &JevUse, asking: &Asking<'_>, mut body: Value) -> Result<Cleared, Refused> {
    admit(asking, true)?;
    let decision = asking.settings.decisions.get(row.id);
    if decision
        .and_then(|saved| saved.mode(row))
        .is_some_and(|mode| !mode.asks())
    {
        return Err(Refused::Off);
    }
    let mut withheld_lines = 0;
    for sent in row.sends {
        let path: Vec<&str> = sent.at.split('/').skip(1).collect();
        visit(&mut body, &path, &mut |value| {
            withheld_lines += clear(value, sent.cap);
        });
    }
    if let Some(decision) = decision {
        withheld_lines +=
            super::builtin::apply(decision, &mut body).map_err(|_| Refused::SettingsChanged)?;
    }
    name_the_model(&mut body, asking.settings);
    Ok(Cleared {
        decision_rubric: decision.and_then(|saved| saved.rubric(row.rubric_version)),
        bytes: body.to_string().into_bytes(),
        withheld_lines,
        review: None,
    })
}

/// Ask the door about a key check: a sentence no person wrote, sent when a
/// person asks whether a key works. No workspace's words go, so consent is not
/// asked; a key, the switch and the budget are. It asks the model the
/// person pinned, like every other request: a key check is the question of
/// whether THIS model answers with this key.
///
/// # Errors
/// No key, Jev off, or the day's budget spent.
pub fn may_check_key(asking: &Asking<'_>, body: &Value) -> Result<Cleared, Refused> {
    admit(asking, false)?;
    let mut body = body.clone();
    name_the_model(&mut body, asking.settings);
    Ok(Cleared {
        decision_rubric: None,
        bytes: body.to_string().into_bytes(),
        withheld_lines: 0,
        review: None,
    })
}

/// Write the model the person pinned into a request body (t-6187), over
/// whatever the asking program wrote there.
///
/// Here, at the door, because this is the one place every request of both
/// programs passes: a seat that built its body with the alias still asks the
/// pinned version, and none can forget to. Unpinned, the model is the alias
/// every program already writes, so the body leaves as it came, to the byte.
fn name_the_model(body: &mut Value, settings: &JevSettings) {
    if let Some(fields) = body.as_object_mut() {
        fields.insert(
            WIRE_MODEL_KEY.to_string(),
            Value::from(settings.model.as_str()),
        );
    }
}

/// Ask the door and count what it lets through: the day's count is read from
/// `requests` ([`count::requests_path`]) before asking, and the request is
/// counted only once cleared. A request that finds the day's last place taken
/// by one counted at the same moment is refused after all. A count that
/// cannot be written refuses only when a budget is set — then the door could
/// not keep it; unset, the request goes uncounted.
///
/// # Errors
/// As [`may_send`] or [`may_check_key`], and [`Refused::Budget`] for a
/// request that lost the day's last place.
pub fn pass(
    ask: impl FnOnce(&Asking<'_>) -> Result<Cleared, Refused>,
    key: bool,
    settings: &JevSettings,
    workspace: Option<&str>,
    requests: &Path,
) -> Result<Cleared, Refused> {
    pass_remembering(ask, key, settings, workspace, requests, None).map(|passed| passed.cleared)
}

/// The memo a request may be answered from, when the asking seat keeps one.
#[derive(Debug, Clone, Copy)]
pub struct Memo<'a> {
    /// The memo file ([`memo::MEMO_FILE`] under the Jev folder).
    pub path: &'a Path,
    /// The seat whose question this is — half of the memo's key.
    pub seat: &'a JevUse,
    /// Whether a hit may answer in the wire's place. Under `shadow`, and
    /// under an `auto` nobody has raised, the memo is looked up and the
    /// request still goes, so the two answers can be compared.
    pub applying: bool,
}

/// What the memo said about one cleared request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Memoed {
    /// The key the request was looked up under ([`memo::key_of`]).
    pub key: String,
    /// The answer the memo held, if it held one.
    pub recalled: Option<memo::Recalled>,
    /// How long the lookup took.
    pub lookup_ms: u64,
    /// Whether the memo answers this request: a hit under a seat that may
    /// apply it. Then the request was not counted and must not be sent.
    pub answered: bool,
}

/// A request the door let through, with what the memo knew of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Passed {
    pub cleared: Cleared,
    /// `None` when no memo was asked — a seat whose cache is off, or a use
    /// that keeps none.
    pub memo: Option<Memoed>,
}

/// [`pass`], with the memo between the door and the count: the four questions
/// first, then the lookup of the cleared bytes, then the day's place — taken
/// only for a request that will leave. A hit under `applying` leaves nothing
/// and takes nothing; a hit under a seat that only compares is counted like
/// any request, because the request still goes.
///
/// # Errors
/// As [`pass`]. A memo hit never widens what the door lets through: every
/// refusal is asked before the memo is.
pub fn pass_remembering(
    ask: impl FnOnce(&Asking<'_>) -> Result<Cleared, Refused>,
    key: bool,
    settings: &JevSettings,
    workspace: Option<&str>,
    requests: &Path,
    memo: Option<Memo<'_>>,
) -> Result<Passed, Refused> {
    let asking = Asking {
        key,
        settings,
        workspace,
        sent_today: count::sent(requests),
    };
    let cleared = ask(&asking)?;
    let memo = memo.map(|memo| {
        let looking = Instant::now();
        let key = memo::key_of(memo.seat, cleared.bytes());
        let recalled = memo::recall(memo.path, &key);
        Memoed {
            answered: memo.applying && recalled.is_some(),
            key,
            recalled,
            lookup_ms: u64::try_from(looking.elapsed().as_millis()).unwrap_or(u64::MAX),
        }
    });
    if memo.as_ref().is_some_and(|memo| memo.answered) {
        return Ok(Passed { cleared, memo });
    }
    take_a_place(settings, requests).map(|()| Passed { cleared, memo })
}

/// Take the day's place for a second request of a judgment already cleared —
/// the hedge [`super::hedge::plan`] names, whose whole cost is that one extra
/// request.
///
/// A hedge is not a second judgment: the door has already asked its four
/// questions of these same bytes, and the only one that can answer
/// differently for the second copy is the budget, because the second copy is
/// the person's money spent twice. So this asks that one question, with the
/// same primitive [`pass`] counts with, and a hedge it refuses must not be
/// sent. Count first, send second: a hedge counted after it left is a budget
/// that learns of the spending too late to stop it.
///
/// # Errors
/// [`Refused::Budget`] when the day has no place left for it.
pub fn count_a_hedge(settings: &JevSettings, requests: &Path) -> Result<(), Refused> {
    take_a_place(settings, requests)
}

/// A person's decision's two hours (t-62170): the file its own requests are
/// counted in this hour, with the most it sends in one, and the file every
/// decision's requests are counted in together, with the most they send.
#[derive(Debug, Clone, Copy)]
pub struct Hour<'a> {
    /// The decision's hour file: [`count::hour_path`] under its id.
    pub decision: &'a Path,
    /// The decision's own bound ([`super::custom::Definition::max_per_hour`]).
    pub decision_most: u64,
    /// The hour file every decision shares: [`count::hour_path`] under
    /// [`super::custom::EVERY_DECISION`].
    pub every: &'a Path,
    /// The bound every decision shares ([`custom_hourly_requests`]).
    pub every_most: u64,
}

/// [`pass`] for a person's decision (t-62170), whose requests count in two
/// hours besides the day ([`Hour`]). The door's questions come first, the
/// day's budget among them. One exclusive file lock beside the hour files
/// covers every hour writer while both hours are checked, counted, and the
/// day is taken last. A refused reservation returns the hour counts to
/// their prior values before releasing the lock. If a return fails, the
/// count stays high: later requests may be refused, and this request is never
/// sent. The day keeps `take_a_place`'s rule: losing its last place to a
/// concurrent request spends that daily place even though the request is refused.
///
/// # Errors
/// As [`pass`]; [`Refused::HourlyBudget`] when either hour is full; and
/// [`Refused::Uncounted`] when the lock stays busy past its bounded wait or
/// an hour cannot be read, counted or returned: an hour's bound is always
/// set, so a count the door cannot keep is one it may not send past — and
/// not one it may call full.
pub fn pass_within_the_hour(
    ask: impl FnOnce(&Asking<'_>) -> Result<Cleared, Refused>,
    key: bool,
    settings: &JevSettings,
    workspace: Option<&str>,
    requests: &Path,
    hour: Hour<'_>,
) -> Result<Cleared, Refused> {
    let asking = Asking {
        key,
        settings,
        workspace,
        sent_today: count::sent(requests),
    };
    let cleared = ask(&asking)?;
    let _lock = count::lock_hours(hour.every).map_err(|_| Refused::Uncounted)?;
    let before = (
        count::sent_in_the_hour(hour.decision).map_err(|_| Refused::Uncounted)?,
        count::sent_in_the_hour(hour.every).map_err(|_| Refused::Uncounted)?,
    );
    if hour.full_at(before) {
        return Err(Refused::HourlyBudget);
    }
    if let Err(refused) = take_an_hours_place(hour.decision, hour.decision_most)
        .and_then(|()| take_an_hours_place(hour.every, hour.every_most))
        .and_then(|()| take_a_place(settings, requests))
    {
        return_hours(hour, before)?;
        return Err(refused);
    }
    Ok(cleared)
}

impl Hour<'_> {
    /// Whether either hour is full at the counts `(decision, every)` — the
    /// one comparison the door refuses on.
    const fn full_at(self, (decision, every): (u64, u64)) -> bool {
        decision >= self.decision_most || every >= self.every_most
    }

    /// Whether either hour is full now, read without the lock after the door
    /// let it go (t-106308): a [`Refused::HourlyBudget`] repeats until the
    /// hour ends only while this holds, and a count that does not read reads
    /// as not full. A busy lock is [`Refused::Uncounted`], never full.
    #[must_use]
    pub fn is_full(self) -> bool {
        match (
            count::sent_in_the_hour(self.decision),
            count::sent_in_the_hour(self.every),
        ) {
            (Ok(decision), Ok(every)) => self.full_at((decision, every)),
            _ => false,
        }
    }
}

fn return_hours(hour: Hour<'_>, before: (u64, u64)) -> Result<(), Refused> {
    let decision = count::return_hour_to(hour.decision, before.0);
    let every = count::return_hour_to(hour.every, before.1);
    decision.and(every).map_err(|_| Refused::Uncounted)
}

/// Count one request in an hour file and answer whether the hour had room
/// for it, as [`take_a_place`] does the day's: a place past `most` is a full
/// hour, a file that does not take the count an uncounted one.
fn take_an_hours_place(hour: &Path, most: u64) -> Result<(), Refused> {
    match count::count_one_in_the_hour(hour) {
        Ok(place) if place <= most => Ok(()),
        Ok(_) => Err(Refused::HourlyBudget),
        Err(_) => Err(Refused::Uncounted),
    }
}

/// Count one request in the day and answer whether the day had room for it.
///
/// The count is written before the answer is known, so a request that lost
/// the day's last place to one counted at the same moment is refused with its
/// byte already spent: the count may say one more request than went out, and
/// never one fewer, which is the direction a budget may err in.
fn take_a_place(settings: &JevSettings, requests: &Path) -> Result<(), Refused> {
    match count::count_one(requests) {
        Ok(place) if within_budget(settings, place.saturating_sub(1)) => Ok(()),
        Ok(_) => Err(Refused::Budget),
        Err(_) if settings.daily_requests.is_some() => Err(Refused::Budget),
        Err(_) => Ok(()),
    }
}

fn admit(asking: &Asking<'_>, for_a_workspace: bool) -> Result<(), Refused> {
    if !asking.key {
        return Err(Refused::NoKey);
    }
    if !asking.settings.enabled {
        return Err(Refused::Off);
    }
    if for_a_workspace
        && !asking
            .workspace
            .is_some_and(|workspace| asking.settings.consents(workspace))
    {
        return Err(Refused::NotConsented);
    }
    if !within_budget(asking.settings, asking.sent_today) {
        return Err(Refused::Budget);
    }
    Ok(())
}

/// Every value `path` reaches under `value`; `*` fans out over an array's
/// elements or an object's values.
fn visit(value: &mut Value, path: &[&str], found: &mut dyn FnMut(&mut Value)) {
    let Some((step, rest)) = path.split_first() else {
        found(value);
        return;
    };
    match (value, *step) {
        (Value::Array(items), "*") => {
            for item in items {
                visit(item, rest, found);
            }
        }
        (Value::Object(fields), "*") => {
            for item in fields.values_mut() {
                visit(item, rest, found);
            }
        }
        (Value::Object(fields), key) => {
            if let Some(item) = fields.get_mut(key) {
                visit(item, rest, found);
            }
        }
        (Value::Array(items), index) => {
            if let Some(item) = index.parse::<usize>().ok().and_then(|at| items.get_mut(at)) {
                visit(item, rest, found);
            }
        }
        _ => {}
    }
}

/// One pointed-at value cleared under `cap`: a text as [`clear_text`] leaves
/// it, a list cut to its first items. Answers the lines withheld from what is
/// kept.
fn clear(value: &mut Value, cap: Cap) -> usize {
    match value {
        Value::String(text) => {
            let (kept, withheld) = clear_text(text, cap);
            *text = kept;
            withheld
        }
        Value::Array(items) => {
            if let Cap::Items(most) = cap {
                items.truncate(most);
            }
            0
        }
        _ => 0,
    }
}

/// `text` as it may be sent under `cap` — each line that may carry a
/// credential replaced by [`WITHHELD_LINE`], then cut — and how many withheld
/// lines are in what is kept. Reading stops once what is kept has passed the
/// cap, since nothing after that point is sent; the result is the same as
/// clearing the whole text and cutting it.
#[must_use]
pub fn clear_text(text: &str, cap: Cap) -> (String, usize) {
    let mut kept = String::new();
    let mut withheld_at = Vec::new();
    let mut chars = 0;
    for (index, line) in text.split('\n').enumerate() {
        if index > 0 {
            kept.push('\n');
            chars += 1;
        }
        let past = match cap {
            Cap::Chars(most) => chars > most,
            Cap::Bytes(most) => kept.len() > most,
            Cap::Items(_) | Cap::Uncut => false,
        };
        if past {
            break;
        }
        if may_carry_a_credential(line) {
            withheld_at.push(kept.len());
            kept.push_str(WITHHELD_LINE);
            chars += WITHHELD_LINE.chars().count();
        } else {
            kept.push_str(line);
            chars += line.chars().count();
        }
    }
    let end = cut_in_place(&mut kept, cap);
    let withheld = withheld_at.into_iter().filter(|at| *at < end).count();
    (kept, withheld)
}

/// `text` cut to `cap` and nothing else: characters on a character boundary;
/// bytes on a character boundary with [`CUT_MARK`] after the cut. Cutting a
/// text this already cut leaves it as it was.
#[must_use]
pub fn cut(text: &str, cap: Cap) -> String {
    let mut text = text.to_string();
    cut_in_place(&mut text, cap);
    text
}

/// The newest `lines`, oldest first, joined by newlines, that fit `cap` bytes
/// once the door has cleared them — a text read from its END (a screen's
/// bottom, a transcript's last turns, a check's last lines). A line is counted
/// at the larger of itself and the mark that may stand in for it, so the door
/// — which cuts a text's end to its cap — never has to cut the newest words
/// this kept.
#[must_use]
pub fn newest_within<S: AsRef<str>>(lines: &[S], cap: usize) -> String {
    lines[newest_from(lines, cap)..]
        .iter()
        .map(AsRef::as_ref)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Where the newest `lines` that fit `cap` bytes once the door has cleared
/// them begin — the first line [`newest_within`] keeps, for a caller that
/// sends the lines as a list of their own rather than as one text (the stall
/// question's screen and record, t-9469). Counted as [`newest_within`] counts
/// them: each line at the larger of itself and the mark that may stand in for
/// it, and one byte between two.
#[must_use]
pub fn newest_from<S: AsRef<str>>(lines: &[S], cap: usize) -> usize {
    let mut used = 0;
    let mut start = lines.len();
    for (at, line) in lines.iter().enumerate().rev() {
        let cleared = line.as_ref().len().max(WITHHELD_LINE.len());
        let joined = cleared + usize::from(start < lines.len());
        if used + joined > cap {
            break;
        }
        used += joined;
        start = at;
    }
    start
}

/// Cut in place; answer where the kept words end, before any mark.
fn cut_in_place(text: &mut String, cap: Cap) -> usize {
    match cap {
        Cap::Chars(most) => {
            if let Some((end, _)) = text.char_indices().nth(most) {
                text.truncate(end);
            }
        }
        Cap::Bytes(most) if text.len() > most => {
            let mut end = most;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text.truncate(end);
            text.push_str(CUT_MARK);
            return end;
        }
        Cap::Bytes(_) | Cap::Items(_) | Cap::Uncut => {}
    }
    text.len()
}

#[cfg(test)]
mod tests;
