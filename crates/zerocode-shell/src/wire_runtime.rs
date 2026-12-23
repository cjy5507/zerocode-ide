//! Wire sessions — a CLI driven without its screen.
//!
//! Codex's `app-server` and Gemini CLI's `--acp` speak JSON-RPC over stdio,
//! Claude Code's `--input-format stream-json --output-format stream-json`
//! speaks its own event lines: the person's words go down as a request, the
//! agent's turns come back as notifications, and every question the agent
//! has is a REQUEST this side answers — so the conversation view is the whole
//! surface and nothing ever has to fall back to a screen
//! (docs/design/agent-wire-sessions-20260915.md).
//!
//! One session per child process. A reader thread turns each stdout line into
//! a message and hands it to the protocol's adapter, a pure function over
//! [`WireState`] (tested here without a child), which appends the turns the
//! window already knows how to draw (`TranscriptTurn`, unit 2), keeps the
//! words still being said as the live text ([`WireLive`] — what streams on
//! the page the way Claude Code's own panel streams), and files the open
//! questions ([`WireAsk`]). The window polls `wire_log` the way it polls a
//! pane's transcript — and at once when the session says something changed
//! (`wire:update`) — sends with `wire_send`, and answers with `wire_answer`.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, AtomicU32, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use serde::Serialize;
use zerocode_core::transcript::{TranscriptEdit, TranscriptTool, TranscriptTurn};
use zerocode_core::{AgentKind, ProviderSession};

use crate::proc::{Io, SealedChild, SealedCommand, SealedStdin};

pub(crate) type WireId = u32;

/// How long the handshake may take: Codex answers `initialize` in under a
/// second; Gemini CLI's bundle boots for several, and a first `session/new`
/// may go out to authenticate.
const HANDSHAKE_WAIT: Duration = Duration::from_secs(90);
/// A request the child never answers is a dead child, not a slow one.
const REPLY_WAIT: Duration = Duration::from_secs(30);
/// Turns held per session — the same ceiling the page keeps
/// (`HELPER_TURN_CAP`); older turns are dropped and the log says so.
const TURN_CAP: usize = 400;
/// How often at most the live text is announced to the page — a repaint
/// ceiling of about thirty a second. A settled change (a turn, a question, a
/// status) is announced at once, and the close that follows the last delta is
/// one, so no delta is ever held back for longer than the gap.
const LIVE_NOTIFY_GAP: Duration = Duration::from_millis(33);
/// How long a CLI gets to answer `--help` / `--version` at a wire's start.
const PROBE_WAIT: Duration = Duration::from_secs(10);

type ClaudeProbeEntry = (Vec<String>, Option<String>);
type ClaudeProbeCacheKey = (PathBuf, Option<SystemTime>);
type ClaudeProbeCache = HashMap<ClaudeProbeCacheKey, ClaudeProbeEntry>;

fn claude_cli_probe(binary: &Path) -> ClaudeProbeEntry {
    static CACHE: OnceLock<Mutex<ClaudeProbeCache>> = OnceLock::new();
    let mtime = std::fs::metadata(binary).and_then(|m| m.modified()).ok();
    let key = (binary.to_path_buf(), mtime);
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(hit) = cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&key)
        .cloned()
    {
        return hit;
    }
    let help =
        crate::slash_catalog::captured_lines(binary, &["--help"], PROBE_WAIT).unwrap_or_default();
    let modes = help_choices(&help, "--permission-mode");
    let announced = crate::slash_catalog::captured_lines(binary, &["--version"], PROBE_WAIT)
        .and_then(|lines| lines.into_iter().find(|line| !line.trim().is_empty()))
        .and_then(|line| line.split_whitespace().next().map(str::to_string));
    let entry = (modes, announced);
    cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(key, entry.clone());
    entry
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Protocol {
    /// Codex `app-server` (its own JSON-RPC protocol).
    AppServer,
    /// The Agent Client Protocol (Gemini CLI `--acp`).
    Acp,
    /// Claude Code `-p --input-format stream-json --output-format
    /// stream-json`: one JSON line per event — the partial messages its own
    /// panel streams from (`--include-partial-messages`), the transcript's
    /// `assistant`/`user` lines when a message closes, and every permission
    /// question as a `control_request` answered on stdin
    /// (`--permission-prompt-tool stdio`; 2.1.272 read 2026-09-16).
    ClaudeStream,
    /// Antigravity CLI `--input-format stream-json --output-format stream-json`:
    /// bidirectional NDJSON stream where stdin takes `{"type":"user","content":"..."}`
    /// and stdout emits `init`, `step_update`, and `result` frames.
    AgyStream,
}

/// The protocols by the name the catalog's wire road gives them
/// (`zerocode_core::agent::WireRoad::protocol`).
const PROTOCOL_NAMES: [(&str, Protocol); 4] = [
    ("app-server", Protocol::AppServer),
    ("acp", Protocol::Acp),
    ("claude-stream", Protocol::ClaudeStream),
    (AGY_STREAM_WIRE_ROAD.protocol, Protocol::AgyStream),
];

pub(crate) use zerocode_core::agy_wire::AGY_STREAM_WIRE_ROAD;

impl Protocol {
    pub(crate) fn named(protocol: &str) -> Option<Self> {
        PROTOCOL_NAMES
            .iter()
            .find(|(name, _)| *name == protocol)
            .map(|(_, protocol)| *protocol)
    }

    fn name(self) -> &'static str {
        PROTOCOL_NAMES
            .iter()
            .find(|(_, protocol)| *protocol == self)
            .map_or("", |(name, _)| name)
    }

    /// Whether the protocol has a way to put words into the turn that RUNS
    /// without stopping it (t-86909, the queue's 끼워 넣기) — read off each
    /// one, not assumed:
    ///
    /// - Codex `app-server`: `turn/steer` (0.166.0, `generate-json-schema`:
    ///   `TurnSteerParams` with a required `expectedTurnId`, which fails the
    ///   request instead of opening a turn when none runs).
    /// - Claude Code stream-json: a `user` line written while a turn runs is
    ///   queued by the CLI (`command_lifecycle` "queued") and absorbed into the
    ///   turn at its next step (2.1.316 binary: "mid-turn absorption").
    /// - ACP: a prompt, a cancel — no request that adds to a running prompt.
    pub(crate) fn steers(self) -> bool {
        matches!(self, Self::AppServer | Self::ClaudeStream)
    }

    /// JSON-RPC 2.0 on the wire (Codex, ACP); Claude Code and Antigravity
    /// stream-json lines are their own NDJSON event shapes.
    fn json_rpc(self) -> bool {
        !matches!(self, Self::ClaudeStream | Self::AgyStream)
    }
}

/// One turn with the number the page keys its row by.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct SeqTurn {
    pub(crate) seq: u64,
    #[serde(flatten)]
    pub(crate) turn: TranscriptTurn,
}

/// One choice the wire offers on a question — the agent's own words when it
/// gave them (ACP `options[].name`), the decision's kind otherwise, which the
/// window puts its own word to.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub(crate) struct WireOption {
    pub(crate) id: String,
    /// `allow_once` · `allow_always` · `reject_once` · `reject_always`.
    pub(crate) kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) label: Option<String>,
}

/// One question of a `request_user_input`, in the ask card's shape.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub(crate) struct WireQuestion {
    pub(crate) id: String,
    pub(crate) header: String,
    pub(crate) question: String,
    pub(crate) options: Vec<WireQuestionOption>,
    pub(crate) other: bool,
    #[serde(skip)]
    pub(crate) secret: bool,
    #[serde(skip)]
    pub(crate) multi_select: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub(crate) struct WireQuestionOption {
    pub(crate) label: String,
    pub(crate) description: String,
}

/// A question the agent asked over the wire, waiting on the person.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub(crate) struct WireAsk {
    /// Distinguish two identical prompts, even after a provider reuses a request id.
    #[serde(skip)]
    pub(crate) phone_id: uuid::Uuid,
    /// The JSON-RPC id of the agent's request — the answer wears it.
    pub(crate) id: serde_json::Value,
    /// The tool call it asks about, by the id the call's own line carries.
    #[serde(skip)]
    pub(crate) call_id: Option<String>,
    /// `approval` (pick one option) or `question` (answer each question).
    pub(crate) kind: &'static str,
    pub(crate) method: String,
    pub(crate) tool: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) summary: Option<String>,
    /// The plan this permission asks approval for, when the tool asking is
    /// the agent's plan tool (`ask::plan_in`) — the card draws it as the
    /// extension's plan review rather than as a summary line.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) plan: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) edits: Vec<TranscriptEdit>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) options: Vec<WireOption>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) questions: Vec<WireQuestion>,
    /// What a granted answer carries back (Codex `item/permissions`: the
    /// requested profile), kept so the reply can repeat it.
    #[serde(skip)]
    pub(crate) grant: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub(crate) struct WireModel {
    pub(crate) id: String,
    pub(crate) display_name: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub(crate) struct WireMode {
    pub(crate) id: String,
    pub(crate) name: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub(crate) struct WireCommand {
    pub(crate) name: String,
    pub(crate) about: String,
}

/// A tool item the agent is still running: what it is, its output so far.
#[derive(Debug, Clone, Default)]
struct OpenItem {
    kind: String,
    output: String,
    /// The edits a file change described when it started, for the approval
    /// that asks about it and the result that closes it.
    edits: Vec<TranscriptEdit>,
    paths: Vec<String>,
}

/// Everything the page reads about a session, and what the adapter needs
/// between messages.
#[derive(Debug, Default)]
pub(crate) struct WireState {
    turns: Vec<SeqTurn>,
    next_seq: u64,
    /// `starting` · `working` · `asking` · `idle` · `failed` · `ended`.
    pub(crate) status: &'static str,
    /// The CLI's output closed: the session stays in the status its CLI
    /// left it in — `ended`, or `failed` for a turn that failed as it left
    /// — and moves no more ([`WireState::becomes`], review 1.1.200, round 6).
    cli_gone: bool,
    /// Claude: the newest words where the answer goes — an assistant line
    /// that says something, not one that only calls a tool — were the CLI's
    /// own error ([`claude_api_error`]). The turn that ends on them failed
    /// ([`WireState::turn_ended`]), whatever its `result` says and whether
    /// one comes (review 1.1.200, rounds 4 and 5, item 1).
    answered_with_error: bool,
    pub(crate) asks: Vec<WireAsk>,
    /// The tool THIS agent asks plan approval with, taken from the catalog
    /// when the session started (`AgentVoice::plan_tool`). Kept beside the
    /// state because the adapter reads messages and knows no agent; the
    /// catalog is still the one place the fact is written.
    pub(crate) plan_tool: Option<&'static str>,
    pub(crate) model: Option<String>,
    pub(crate) effort: Option<String>,
    pub(crate) models: Vec<WireModel>,
    pub(crate) mode: Option<String>,
    pub(crate) modes: Vec<WireMode>,
    pub(crate) commands: Vec<WireCommand>,
    pub(crate) version: Option<String>,
    /// The thread (Codex) or session (ACP) the wire opened.
    pub(crate) thread: Option<String>,
    /// The turn out right now (Codex names them; interrupt needs the id).
    pub(crate) turn: Option<String>,
    /// The id of the `session/prompt` request whose answer ends the turn (ACP).
    prompt_request: Option<serde_json::Value>,
    open: HashMap<String, OpenItem>,
    /// What the agent is saying right now, delta by delta, before the
    /// message closes into a turn — the words the page streams. Thought and
    /// answer stand apart, in the order they came.
    pub(crate) live: Vec<WireLive>,
    /// ACP: the ways the agent can be authenticated, from `initialize`.
    pub(crate) auth_methods: Vec<String>,
    /// ACP: whether the agent advertised `promptCapabilities.image` during `initialize`.
    pub(crate) acp_supports_images: bool,
    /// How full the session's context is, when the CLI says — the composer's
    /// meter. `None` for a wire that never reports one (ACP says nothing
    /// about tokens), and the meter then does not stand.
    pub(crate) usage: Option<WireUsage>,
    /// Token breakdown reported by the most recent completed turn on this wire.
    pub(crate) last_turn_usage: Option<WireTurnUsage>,
    /// The helpers the session runs, while they run — the rows at the foot
    /// of its page (t-6323 A6).
    pub(crate) tasks: Vec<WireTask>,
    /// How many times the helpers moved: the page's mark for them.
    task_moves: u64,
    /// The images the session's tools handed back, newest last, each under
    /// its own key — held here because the stream is the only place they
    /// were ever written, and bounded ([`WIRE_IMAGE_CAP`]) because a page
    /// shows the last few and a long session sends many (t-6323 A8).
    images: std::collections::VecDeque<(u64, String)>,
    image_seq: u64,
    /// The transcript of the pane whose conversation this session continues
    /// (`wire_start`'s `from_pane`): the page opens with that pane's turns,
    /// and the pictures they name stand in that file (t-6323 A8).
    history: Option<std::path::PathBuf>,
    /// The folder the session works in: the base of every relative path its
    /// tool calls name, said on each activity it files (t-31715) because a wire
    /// session has no pane to resolve one against.
    pub(crate) cwd: Option<String>,
    /// What the session's tool calls said since the session last told its
    /// window (`take_activities`).
    activity: Vec<zerocode_core::hook::Activity>,
    /// The pane that took this conversation up while the wire held it (152):
    /// the wire ended for it (`WireRuntime::supersede`), and its page says
    /// where the conversation goes on.
    pub(crate) continued_in: Option<crate::TermId>,
    /// Which account id this wire session was started with (`None` = system default).
    pub(crate) account: Option<String>,
    /// Whether this wire belongs to an interactive chat tab eligible for live account switches
    /// (false for ephemeral bot-window wires).
    pub(crate) follow_account_switch: bool,
    /// True while `reload_claude_session` is swapping the underlying CLI process.
    pub(crate) switching: bool,
    /// Target account queued while a turn is active, applied when the wire settles.
    pub(crate) pending_account_switch: Option<Option<String>>,
}

/// The most activities a session holds untold. The session tells its window
/// after every line it takes, so this only bounds a state nobody drains.
const WIRE_ACTIVITY_CAP: usize = 256;

/// Where a picture the page asks a session for stands: kept by the session
/// (`wire:<n>`, what its tools handed back), or in the transcript of the pane
/// it continues (`"<offset>:<len>"`, what that pane's history named).
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum WireImage {
    Held(String),
    InFile(std::path::PathBuf),
}

/// How many images a session keeps for its page to fetch.
const WIRE_IMAGE_CAP: usize = 24;

/// A helper Claude Code runs for the session — a local agent, from its
/// `task_started` frame to its end — in the words its frames give it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct WireTask {
    pub(crate) task: String,
    /// The Agent call that spawned it (`tool_use_id`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) call: Option<String>,
    pub(crate) description: String,
    /// Its own account of how far it got, once it gives one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) summary: Option<String>,
    /// Its latest step: the progress frame's own words, or the tool it
    /// last used.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) step: Option<String>,
    pub(crate) tokens: u64,
    pub(crate) tools: u64,
    /// When the window heard it start, in ms since the epoch — its row's
    /// clock.
    pub(crate) started_ms: u64,
    /// Whether it runs in the background: a roll call that stops listing a
    /// background helper ends it. Provenance, kept off the wire.
    #[serde(skip)]
    backgrounded: Option<bool>,
}

/// What a session says about the context it carries: the tokens the last
/// request stood on, and the window they stand in.
///
/// `window` is `0` where the CLI names no window — the chip then says the
/// count and draws no ring, because a ring over a made-up denominator cannot
/// tell "nearly full" from "just started". The same two numbers come off a
/// transcript (`zerocode_core::transcript::TranscriptUsage`) and off zo's
/// channel, so one chip reads all three roads without asking which it is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub(crate) struct WireUsage {
    pub(crate) tokens: u64,
    pub(crate) window: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct WireTurnUsage {
    pub(crate) input_tokens: Option<u64>,
    pub(crate) output_tokens: Option<u64>,
    pub(crate) cached_tokens: Option<u64>,
}

/// One voice the agent is streaming in — `thinking` or `assistant` — and its
/// words so far.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub(crate) struct WireLive {
    pub(crate) role: &'static str,
    pub(crate) text: String,
    /// Whether the voice finished these words: a wire closes its live text
    /// into a turn itself (`false` here, always), while a pane's channel says
    /// `done` on the last delta and its transcript carries the turn later —
    /// the page keeps a done piece standing until that turn arrives.
    pub(crate) done: bool,
}

/// What the page draws, as one comparable value: the settled part (turns,
/// status, questions, the head's words) and the live text's length.
#[derive(Debug, Clone, PartialEq, Eq)]
struct WireMark {
    turns: u64,
    status: &'static str,
    asks: usize,
    model: Option<String>,
    mode: Option<String>,
    commands: usize,
    /// The context reading the page's meter draws: a settled fact, so a new
    /// one is news even in a turn that said nothing else.
    usage: Option<WireUsage>,
    /// The helpers' moves: a helper that started, stepped or ended is news.
    tasks: u64,
    live: usize,
}

impl WireMark {
    /// Whether everything but the live text is the same.
    fn settled_as(&self, other: &Self) -> bool {
        self.turns == other.turns
            && self.status == other.status
            && self.asks == other.asks
            && self.model == other.model
            && self.mode == other.mode
            && self.commands == other.commands
            && self.usage == other.usage
            && self.tasks == other.tasks
    }
}

/// What the adapter wants sent back down the wire after a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Outgoing {
    Reply {
        id: serde_json::Value,
        result: serde_json::Value,
    },
    Refuse {
        id: serde_json::Value,
        message: String,
    },
}

impl WireState {
    /// Only conversations opened by the window's chat UI opt in to account
    /// switches. A warm bot, helper or private assistant is never a work tab.
    pub(crate) fn work_turns(&self) -> Option<(&[SeqTurn], u64)> {
        (self.follow_account_switch && !self.switching && self.continued_in.is_none())
            .then_some((&self.turns, self.next_seq))
    }

    /// Move the session to `status` — never out of `ended` (152), and never
    /// once its CLI's output closed ([`WireState::cli_gone`]): the `failed`
    /// a CLI left its session in is as final as `ended` (review 1.1.200,
    /// round 6). A wire whose CLI is gone stays where it ended, whatever
    /// comes after: the handshake's `idle` (the session is in the map, and so
    /// can be ended, before its handshake is done), a line the reader still
    /// held, a send.
    fn becomes(&mut self, status: &'static str) {
        if self.status != "ended" && !self.cli_gone {
            self.status = status;
        }
    }

    /// A turn ended — its `result` came (`failed` when it said so), or the
    /// CLI's output closed first — and the session moves to `then`, unless
    /// the turn failed: by its own word, or because its answer is the CLI's
    /// own error, whichever way it ended (review 1.1.200, rounds 4 and 5,
    /// item 1). The one place a turn is told failed by what it answered.
    fn turn_ended(&mut self, failed: bool, then: &'static str) {
        let answered_with_error = std::mem::take(&mut self.answered_with_error);
        self.becomes(if failed || answered_with_error {
            "failed"
        } else {
            then
        });
    }

    fn push(&mut self, turn: TranscriptTurn) {
        self.note_activity(&turn);
        let seq = self.next_seq;
        self.next_seq += 1;
        self.turns.push(SeqTurn { seq, turn });
        if self.turns.len() > TURN_CAP {
            let drop = self.turns.len() - TURN_CAP;
            self.turns.drain(..drop);
        }
    }

    fn say(&mut self, role: &str, text: impl Into<String>) {
        let text: String = text.into();
        if text.trim().is_empty() {
            return;
        }
        self.push(TranscriptTurn {
            role: role.to_string(),
            text,
            at_ms: None,
            tool: None,
            images: Vec::new(),
            api_error: None,
        });
    }

    fn call(
        &mut self,
        call_id: &str,
        name: &str,
        target: &str,
        input: String,
        edits: Vec<TranscriptEdit>,
    ) {
        let text = if target.is_empty() {
            name.to_string()
        } else {
            format!("{name} · {}", zerocode_core::transcript::clamp(target))
        };
        // The file the call names, read off its input the way a transcript's
        // call is (`file_in`): Codex's and ACP's calls say it in fields too —
        // and the kind the page draws it by, from the same one table.
        let said = serde_json::Value::String(input.clone());
        let file = zerocode_core::transcript::file_in(name, Some(&said));
        let kind = zerocode_core::transcript::tool_kind(name, Some(&said));
        self.push(TranscriptTurn {
            role: "tool".to_string(),
            text,
            at_ms: None,
            tool: Some(TranscriptTool {
                call_id: call_id.to_string(),
                name: name.to_string(),
                kind,
                input,
                is_error: false,
                edits,
                file,
                facts: None,
            }),
            images: Vec::new(),
            api_error: None,
        });
    }

    fn result(
        &mut self,
        call_id: &str,
        name: &str,
        text: String,
        is_error: bool,
        edits: Vec<TranscriptEdit>,
    ) {
        self.push(TranscriptTurn {
            role: "tool_result".to_string(),
            text,
            at_ms: None,
            tool: Some(TranscriptTool {
                call_id: call_id.to_string(),
                name: name.to_string(),
                kind: zerocode_core::transcript::tool_kind(name, None),
                input: String::new(),
                is_error,
                edits,
                file: None,
                facts: None,
            }),
            images: Vec::new(),
            api_error: None,
        });
    }

    /// The images `turn` carries, taken out of `line` (where the reader set
    /// them aside) into the session's own keeping, each re-keyed `wire:<n>`.
    fn hold_images(&mut self, line: &str, turn: &mut TranscriptTurn) {
        for image in &mut turn.images {
            let Some((offset, len)) = image.at.split_once(':').and_then(|(offset, len)| {
                Some((offset.parse::<usize>().ok()?, len.parse::<usize>().ok()?))
            }) else {
                continue;
            };
            let Some(payload) = line.get(offset..offset + len) else {
                continue;
            };
            self.image_seq += 1;
            self.images.push_back((self.image_seq, payload.to_string()));
            if self.images.len() > WIRE_IMAGE_CAP {
                self.images.pop_front();
            }
            image.at = format!("wire:{}", self.image_seq);
        }
    }

    /// Where the picture at `at` stands, or why there is none: a `wire:<n>`
    /// key the session no longer keeps (pushed out by newer ones), or a file
    /// place when the session continues no pane.
    fn image(&self, at: &str) -> Result<WireImage, String> {
        let Some(key) = at.strip_prefix("wire:") else {
            return self
                .history
                .clone()
                .map(WireImage::InFile)
                .ok_or_else(|| format!("이미지 자리가 아닙니다: {at}"));
        };
        let key: u64 = key
            .parse()
            .map_err(|_| format!("이미지 자리가 아닙니다: {at}"))?;
        self.images
            .iter()
            .find(|(held, _)| *held == key)
            .map(|(_, payload)| WireImage::Held(payload.clone()))
            .ok_or_else(|| "이 이미지는 더 이상 없습니다".to_string())
    }

    /// A delta of what the agent is saying, onto the live text: the same
    /// voice grows, another voice starts a new piece after it.
    fn stream(&mut self, role: &'static str, delta: &str) {
        if delta.is_empty() {
            return;
        }
        match self.live.last_mut() {
            Some(last) if last.role == role => last.text.push_str(delta),
            _ => self.live.push(WireLive {
                role,
                text: delta.to_string(),
                done: false,
            }),
        }
    }

    /// The live text of one voice, taken out — what a closing item said when
    /// the close itself carries no text (Codex).
    fn take_live(&mut self, role: &str) -> String {
        let mut taken = String::new();
        self.live.retain(|piece| {
            if piece.role == role {
                taken.push_str(&piece.text);
                false
            } else {
                true
            }
        });
        taken
    }

    /// Everything live, closed into turns in the order it was said (ACP
    /// streams with no item boundary; the boundary is the next event).
    fn flush_live(&mut self) {
        for piece in std::mem::take(&mut self.live) {
            self.say(piece.role, piece.text);
        }
    }

    fn mark(&self) -> WireMark {
        WireMark {
            turns: self.next_seq,
            status: self.status,
            asks: self.asks.len(),
            model: self.model.clone(),
            mode: self.mode.clone(),
            commands: self.commands.len(),
            usage: self.usage,
            tasks: self.task_moves,
            live: self.live.len()
                + self
                    .live
                    .iter()
                    .map(|piece| piece.text.len())
                    .sum::<usize>(),
        }
    }

    /// What the session's tool calls said since this was last asked
    /// (t-31715): each call's start and each result's end, as the activity a
    /// hook agent would have said — the road the file tree hears wire sessions
    /// on. Drained, so that each is told once.
    pub(crate) fn take_activities(&mut self) -> Vec<zerocode_core::hook::Activity> {
        std::mem::take(&mut self.activity)
    }

    /// A tool turn is also something the file tree hears (t-31715). Every
    /// protocol's calls and results become turns through `push` — the
    /// adapters' own (`call`, `result`) and Claude Code's, which the transcript
    /// reader makes — so this is the one place they are told from, whatever
    /// the protocol, and it says them as the one function that says a hook
    /// agent's (`zerocode_core::hook::activity_of_turn`).
    fn note_activity(&mut self, turn: &TranscriptTurn) {
        let Some(tool) = turn.tool.as_ref() else {
            return;
        };
        let Some(mut activity) = zerocode_core::hook::activity_of_turn(&turn.role, tool) else {
            return;
        };
        activity.cwd.clone_from(&self.cwd);
        self.activity.push(activity);
        if self.activity.len() > WIRE_ACTIVITY_CAP {
            let over = self.activity.len() - WIRE_ACTIVITY_CAP;
            self.activity.drain(..over);
        }
    }

    /// The turns from `after` on, for the page.
    pub(crate) fn log_from(&self, after: u64) -> (Vec<TranscriptTurn>, u64, bool) {
        let first = self.turns.first().map_or(self.next_seq, |turn| turn.seq);
        let skipped = after < first;
        let turns: Vec<TranscriptTurn> = self
            .turns
            .iter()
            .filter(|turn| turn.seq >= after)
            .map(|turn| turn.turn.clone())
            .collect();
        (turns, self.next_seq, skipped)
    }
}

fn text_of(value: Option<&serde_json::Value>) -> String {
    value
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn call_id_in(value: Option<&serde_json::Value>) -> Option<String> {
    value
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or_default()
}

/// The prose in an ACP content block or a Codex user input.
fn block_text(block: &serde_json::Value) -> String {
    match block.get("type").and_then(serde_json::Value::as_str) {
        Some("text") => text_of(block.get("text")),
        Some("content") => block_text(block.get("content").unwrap_or(&serde_json::Value::Null)),
        _ => String::new(),
    }
}

// ---------------------------------------------------------------- Codex

/// The decisions Codex's approval requests take, in the extension's order —
/// yes, yes for the session, no — and the kinds the window words them by.
const CODEX_DECISIONS: [(&str, &str); 3] = [
    ("accept", "allow_once"),
    ("acceptForSession", "allow_always"),
    ("decline", "reject_once"),
];

fn codex_options() -> Vec<WireOption> {
    CODEX_DECISIONS
        .iter()
        .map(|(id, kind)| WireOption {
            id: (*id).to_string(),
            kind: (*kind).to_string(),
            label: None,
        })
        .collect()
}

/// A Codex thread item as the page's turns: what it is called, its target,
/// its detail and the edits it carries.
fn codex_item_words(
    item: &serde_json::Value,
) -> Option<(String, String, String, Vec<TranscriptEdit>)> {
    let kind = item.get("type").and_then(serde_json::Value::as_str)?;
    Some(match kind {
        "commandExecution" => {
            let command = text_of(item.get("command"));
            (
                "shell".to_string(),
                first_line(&command).to_string(),
                command,
                Vec::new(),
            )
        }
        "fileChange" => {
            let changes = item.get("changes").and_then(serde_json::Value::as_array);
            let mut edits = Vec::new();
            let mut paths = Vec::new();
            for change in changes.into_iter().flatten() {
                let path = text_of(change.get("path"));
                let diff = text_of(change.get("diff"));
                let lines = crate::scm_runtime::parse_unified_diff(&diff);
                edits.push(TranscriptEdit::at(&path, lines));
                paths.push(path);
            }
            (
                "apply_patch".to_string(),
                paths.join(", "),
                paths.join("\n"),
                edits,
            )
        }
        "mcpToolCall" => {
            let name = format!(
                "{}.{}",
                text_of(item.get("server")),
                text_of(item.get("tool"))
            );
            let arguments = item
                .get("arguments")
                .map(|value| serde_json::to_string_pretty(value).unwrap_or_default())
                .unwrap_or_default();
            (
                name,
                first_line(&arguments).to_string(),
                arguments,
                Vec::new(),
            )
        }
        "dynamicToolCall" => {
            let name = text_of(item.get("tool"));
            let arguments = item
                .get("arguments")
                .map(|value| serde_json::to_string_pretty(value).unwrap_or_default())
                .unwrap_or_default();
            (
                name,
                first_line(&arguments).to_string(),
                arguments,
                Vec::new(),
            )
        }
        _ => return None,
    })
}

fn codex_item_failed(item: &serde_json::Value) -> bool {
    let status = item
        .get("status")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    status == "failed"
        || status == "declined"
        || item
            .get("exitCode")
            .and_then(serde_json::Value::as_i64)
            .is_some_and(|code| code != 0)
}

fn codex_item_output(item: &serde_json::Value, open: Option<&OpenItem>) -> String {
    let said = text_of(item.get("aggregatedOutput"));
    if !said.is_empty() {
        return said;
    }
    if let Some(result) = item.get("result").filter(|value| !value.is_null()) {
        return match result {
            serde_json::Value::String(text) => text.clone(),
            other => serde_json::to_string_pretty(other).unwrap_or_default(),
        };
    }
    if let Some(error) = item.get("error").filter(|value| !value.is_null()) {
        return text_of(error.get("message"));
    }
    if item.get("type").and_then(serde_json::Value::as_str) == Some("fileChange") {
        let status = text_of(item.get("status"));
        return format!("{} · {status}", open.map_or(0, |open| open.paths.len()));
    }
    open.map(|open| open.output.clone()).unwrap_or_default()
}

fn codex_take(state: &mut WireState, message: &serde_json::Value) -> Vec<Outgoing> {
    let method = message.get("method").and_then(serde_json::Value::as_str);
    let params = message.get("params").unwrap_or(&serde_json::Value::Null);
    let mut out = Vec::new();
    if let (Some(method), Some(id)) = (method, message.get("id")) {
        // The agent asks; the person answers, or this side does when it can.
        match method {
            "item/commandExecution/requestApproval" => {
                let command = text_of(params.get("command"));
                let reason = text_of(params.get("reason"));
                state.asks.push(WireAsk {
                    phone_id: uuid::Uuid::new_v4(),
                    id: id.clone(),
                    call_id: call_id_in(params.get("itemId")),
                    kind: "approval",
                    method: method.to_string(),
                    tool: "shell".to_string(),
                    summary: Some(if command.is_empty() { reason } else { command }),
                    // Only Claude Code names a plan tool today; the other
                    // adapters ask ordinary approvals.
                    plan: None,
                    edits: Vec::new(),
                    options: codex_options(),
                    questions: Vec::new(),
                    grant: None,
                });
                state.becomes("asking");
            }
            "item/fileChange/requestApproval" => {
                let item = text_of(params.get("itemId"));
                let open = state.open.get(&item);
                state.asks.push(WireAsk {
                    phone_id: uuid::Uuid::new_v4(),
                    id: id.clone(),
                    call_id: call_id_in(params.get("itemId")),
                    kind: "approval",
                    method: method.to_string(),
                    plan: None,
                    tool: "apply_patch".to_string(),
                    summary: Some(open.map_or_else(
                        || text_of(params.get("reason")),
                        |open| open.paths.join(", "),
                    )),
                    edits: open.map(|open| open.edits.clone()).unwrap_or_default(),
                    options: codex_options(),
                    questions: Vec::new(),
                    grant: None,
                });
                state.becomes("asking");
            }
            "item/permissions/requestApproval" => {
                let reason = text_of(params.get("reason"));
                let permissions = params.get("permissions").cloned();
                state.asks.push(WireAsk {
                    phone_id: uuid::Uuid::new_v4(),
                    id: id.clone(),
                    call_id: call_id_in(params.get("itemId")),
                    kind: "approval",
                    method: method.to_string(),
                    plan: None,
                    tool: "permissions".to_string(),
                    summary: Some(if reason.is_empty() {
                        permissions
                            .as_ref()
                            .map(|value| serde_json::to_string(value).unwrap_or_default())
                            .unwrap_or_default()
                    } else {
                        reason
                    }),
                    edits: Vec::new(),
                    options: vec![
                        WireOption {
                            id: "turn".into(),
                            kind: "allow_once".into(),
                            label: None,
                        },
                        WireOption {
                            id: "session".into(),
                            kind: "allow_always".into(),
                            label: None,
                        },
                        WireOption {
                            id: "decline".into(),
                            kind: "reject_once".into(),
                            label: None,
                        },
                    ],
                    questions: Vec::new(),
                    grant: permissions,
                });
                state.becomes("asking");
            }
            "item/tool/requestUserInput" => {
                let questions = params
                    .get("questions")
                    .and_then(serde_json::Value::as_array)
                    .into_iter()
                    .flatten()
                    .map(|question| WireQuestion {
                        id: text_of(question.get("id")),
                        header: text_of(question.get("header")),
                        question: text_of(question.get("question")),
                        options: question
                            .get("options")
                            .and_then(serde_json::Value::as_array)
                            .into_iter()
                            .flatten()
                            .map(|option| WireQuestionOption {
                                label: text_of(option.get("label")),
                                description: text_of(option.get("description")),
                            })
                            .collect(),
                        secret: question.get("isSecret").is_some_and(|value| value != false),
                        multi_select: false,
                        other: question
                            .get("isOther")
                            .and_then(serde_json::Value::as_bool)
                            .unwrap_or(false),
                    })
                    .collect();
                state.asks.push(WireAsk {
                    phone_id: uuid::Uuid::new_v4(),
                    id: id.clone(),
                    call_id: call_id_in(params.get("itemId")),
                    kind: "question",
                    method: method.to_string(),
                    tool: "request_user_input".to_string(),
                    summary: None,
                    plan: None,
                    edits: Vec::new(),
                    options: Vec::new(),
                    questions,
                    grant: None,
                });
                state.becomes("asking");
            }
            "mcpServer/elicitation/request" => out.push(Outgoing::Reply {
                id: id.clone(),
                result: serde_json::json!({ "action": "decline" }),
            }),
            other => out.push(Outgoing::Refuse {
                id: id.clone(),
                message: format!("{other} is not answered by this window"),
            }),
        }
        return out;
    }
    let Some(method) = method else {
        return out;
    };
    match method {
        "thread/started" => {
            let thread = params.get("thread").unwrap_or(&serde_json::Value::Null);
            state.thread = thread
                .get("id")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string);
            if let Some(model) = thread.get("model").and_then(serde_json::Value::as_str) {
                state.model = Some(model.to_string());
            }
            if let Some(version) = thread.get("cliVersion").and_then(serde_json::Value::as_str) {
                state.version = Some(version.to_string());
            }
        }
        "turn/started" => {
            state.turn = params
                .get("turn")
                .and_then(|turn| turn.get("id"))
                .and_then(serde_json::Value::as_str)
                .map(str::to_string);
            state.becomes("working");
        }
        "turn/completed" => {
            let turn = params.get("turn").unwrap_or(&serde_json::Value::Null);
            let failed = turn.get("status").and_then(serde_json::Value::as_str) == Some("failed");
            if let Some(message) = turn
                .get("error")
                .and_then(|error| error.get("message"))
                .and_then(serde_json::Value::as_str)
            {
                state.say("system", message);
            }
            state.turn = None;
            state.live.clear();
            state.becomes(if failed { "failed" } else { "idle" });
        }
        "thread/tokenUsage/updated" => {
            // Codex's app-server announces the thread's token usage on its
            // own notification (`ThreadTokenUsageUpdatedNotification` →
            // `ThreadTokenUsage`, read off `codex app-server
            // generate-json-schema` for 0.155.1 on 2026-09-21). `last` is the
            // request that just finished — what the next one will carry, so
            // the context; `total` is the thread's whole spend, which is not
            // a context and would read as a meter that only ever fills.
            // `modelContextWindow` is null where the model's window is not
            // known, and 0 then says so.
            let told = params.get("tokenUsage").unwrap_or(&serde_json::Value::Null);
            let last = told.get("last").unwrap_or(&serde_json::Value::Null);
            let input_tokens = last.get("inputTokens").and_then(serde_json::Value::as_u64);
            let cached_tokens = last
                .get("cachedInputTokens")
                .and_then(serde_json::Value::as_u64);
            let output_tokens = last.get("outputTokens").and_then(serde_json::Value::as_u64);
            if input_tokens.is_some() || output_tokens.is_some() || cached_tokens.is_some() {
                state.last_turn_usage = Some(WireTurnUsage {
                    input_tokens,
                    output_tokens,
                    cached_tokens,
                });
            }
            let tokens = last
                .get("totalTokens")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            if tokens > 0 {
                state.usage = Some(WireUsage {
                    tokens,
                    window: told
                        .get("modelContextWindow")
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(0),
                });
            }
        }
        "thread/status/changed" => {
            let status = params.get("status").unwrap_or(&serde_json::Value::Null);
            let flags = status
                .get("activeFlags")
                .and_then(serde_json::Value::as_array);
            let next = match status.get("type").and_then(serde_json::Value::as_str) {
                Some("active") if flags.is_some_and(|flags| !flags.is_empty()) => "asking",
                Some("active") => "working",
                Some("systemError") => "failed",
                Some("idle") if state.turn.is_none() => "idle",
                _ => state.status,
            };
            state.becomes(next);
        }
        "error" => {
            let error = params.get("error").unwrap_or(&serde_json::Value::Null);
            state.say("system", text_of(error.get("message")));
            if params.get("willRetry").and_then(serde_json::Value::as_bool) != Some(true) {
                state.becomes("failed");
            }
        }
        "item/started" => {
            let item = params.get("item").unwrap_or(&serde_json::Value::Null);
            let id = text_of(item.get("id"));
            let kind = text_of(item.get("type"));
            let mut open = OpenItem {
                kind: kind.clone(),
                ..OpenItem::default()
            };
            if let Some((name, target, input, edits)) = codex_item_words(item) {
                if kind == "fileChange" {
                    open.paths = input.lines().map(str::to_string).collect();
                    open.edits.clone_from(&edits);
                }
                state.call(&id, &name, &target, input, edits);
            }
            state.open.insert(id, open);
        }
        "item/agentMessage/delta" => {
            state.stream("assistant", &text_of(params.get("delta")));
        }
        "item/reasoning/textDelta" | "item/reasoning/summaryTextDelta" => {
            state.stream("thinking", &text_of(params.get("delta")));
        }
        "item/commandExecution/outputDelta" => {
            let id = text_of(params.get("itemId"));
            let delta = text_of(params.get("delta"));
            state.open.entry(id).or_default().output.push_str(&delta);
        }
        "item/completed" => {
            let item = params.get("item").unwrap_or(&serde_json::Value::Null);
            let id = text_of(item.get("id"));
            let open = state.open.remove(&id);
            match item.get("type").and_then(serde_json::Value::as_str) {
                Some("agentMessage") | Some("plan") => {
                    let streamed = state.take_live("assistant");
                    let text = text_of(item.get("text"));
                    let text = if text.is_empty() { streamed } else { text };
                    state.say("assistant", text);
                }
                Some("reasoning") => {
                    let summary: Vec<String> = item
                        .get("summary")
                        .and_then(serde_json::Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(serde_json::Value::as_str)
                        .map(str::to_string)
                        .collect();
                    let streamed = state.take_live("thinking");
                    let text = if summary.is_empty() {
                        streamed
                    } else {
                        summary.join("\n\n")
                    };
                    state.say("thinking", text);
                }
                // A search says what it sought only when it ends.
                Some("webSearch") => {
                    let query = text_of(item.get("query"));
                    let found: Vec<String> = item
                        .get("results")
                        .and_then(serde_json::Value::as_array)
                        .into_iter()
                        .flatten()
                        .map(|result| text_of(result.get("url")))
                        .filter(|url| !url.is_empty())
                        .collect();
                    state.call(&id, "web_search", &query, query.clone(), Vec::new());
                    state.result(&id, "web_search", found.join("\n"), false, Vec::new());
                }
                Some("commandExecution")
                | Some("fileChange")
                | Some("mcpToolCall")
                | Some("dynamicToolCall") => {
                    let name = codex_item_words(item)
                        .map(|(name, ..)| name)
                        .unwrap_or_default();
                    let output = codex_item_output(item, open.as_ref());
                    let edits = open.map(|open| open.edits).unwrap_or_default();
                    state.result(&id, &name, output, codex_item_failed(item), edits);
                }
                _ => {}
            }
        }
        _ => {}
    }
    out
}

/// The reply to one of Codex's questions, from what the person chose.
fn codex_answer(ask: &WireAsk, option: Option<&str>, answers: &[Vec<String>]) -> serde_json::Value {
    match ask.method.as_str() {
        "item/tool/requestUserInput" => {
            let mut map = serde_json::Map::new();
            for (question, given) in ask.questions.iter().zip(answers.iter()) {
                map.insert(question.id.clone(), serde_json::json!({ "answers": given }));
            }
            serde_json::json!({ "answers": map })
        }
        "item/permissions/requestApproval" => match option {
            Some("turn") | Some("session") => serde_json::json!({
                "permissions": ask.grant.clone().unwrap_or_else(|| serde_json::json!({})),
                "scope": option.unwrap_or("turn"),
            }),
            _ => serde_json::json!({ "permissions": {}, "scope": "turn" }),
        },
        _ => serde_json::json!({ "decision": option.unwrap_or("decline") }),
    }
}

// ---------------------------------------------------------------- ACP

fn acp_edits(content: Option<&serde_json::Value>) -> Vec<TranscriptEdit> {
    content
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter(|block| block.get("type").and_then(serde_json::Value::as_str) == Some("diff"))
        .filter_map(|block| {
            let path = text_of(block.get("path"));
            let old = block
                .get("oldText")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            TranscriptEdit::replaced(&path, old, &text_of(block.get("newText")))
        })
        .collect()
}

fn acp_content_text(content: Option<&serde_json::Value>) -> String {
    content
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .map(block_text)
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// A tool call's name and target from what ACP gives: the kind the agent
/// filed it under (`execute`, `read`, `edit`…) and its own title.
fn acp_call_words(call: &serde_json::Value) -> (String, String) {
    let raw_name = call
        .get("rawInput")
        .and_then(|input| input.get("name"))
        .and_then(serde_json::Value::as_str);
    let name = raw_name
        .map(str::to_string)
        .unwrap_or_else(|| text_of(call.get("kind")));
    let name = if name.is_empty() {
        "tool".to_string()
    } else {
        name
    };
    (name, text_of(call.get("title")))
}

fn acp_take(state: &mut WireState, message: &serde_json::Value) -> Vec<Outgoing> {
    let method = message.get("method").and_then(serde_json::Value::as_str);
    let params = message.get("params").unwrap_or(&serde_json::Value::Null);
    let mut out = Vec::new();
    if let (Some(method), Some(id)) = (method, message.get("id")) {
        match method {
            "session/request_permission" => {
                let call = params.get("toolCall").unwrap_or(&serde_json::Value::Null);
                let (tool, title) = acp_call_words(call);
                state.flush_live();
                state.asks.push(WireAsk {
                    phone_id: uuid::Uuid::new_v4(),
                    id: id.clone(),
                    call_id: call_id_in(call.get("toolCallId")),
                    kind: "approval",
                    method: method.to_string(),
                    tool,
                    summary: (!title.is_empty()).then_some(title),
                    plan: None,
                    edits: acp_edits(call.get("content")),
                    options: params
                        .get("options")
                        .and_then(serde_json::Value::as_array)
                        .into_iter()
                        .flatten()
                        .map(|option| WireOption {
                            id: text_of(option.get("optionId")),
                            kind: text_of(option.get("kind")),
                            label: Some(text_of(option.get("name")))
                                .filter(|name| !name.is_empty()),
                        })
                        .collect(),
                    questions: Vec::new(),
                    grant: None,
                });
                state.becomes("asking");
            }
            other => out.push(Outgoing::Refuse {
                id: id.clone(),
                message: format!("{other} is not offered by this client"),
            }),
        }
        return out;
    }
    if method == Some("session/update") {
        let update = params.get("update").unwrap_or(&serde_json::Value::Null);
        match update
            .get("sessionUpdate")
            .and_then(serde_json::Value::as_str)
        {
            Some("agent_message_chunk") => {
                state.stream(
                    "assistant",
                    &block_text(update.get("content").unwrap_or(&serde_json::Value::Null)),
                );
            }
            Some("agent_thought_chunk") => {
                state.stream(
                    "thinking",
                    &block_text(update.get("content").unwrap_or(&serde_json::Value::Null)),
                );
            }
            Some("tool_call") => {
                state.flush_live();
                let id = text_of(update.get("toolCallId"));
                let (name, title) = acp_call_words(update);
                let input = update
                    .get("rawInput")
                    .map(|value| serde_json::to_string_pretty(value).unwrap_or_default())
                    .unwrap_or_default();
                let edits = acp_edits(update.get("content"));
                state.open.insert(
                    id.clone(),
                    OpenItem {
                        kind: name.clone(),
                        ..OpenItem::default()
                    },
                );
                state.call(&id, &name, &title, input, edits);
                if matches!(
                    update.get("status").and_then(serde_json::Value::as_str),
                    Some("completed") | Some("failed")
                ) {
                    let failed =
                        update.get("status").and_then(serde_json::Value::as_str) == Some("failed");
                    let text = acp_content_text(update.get("content"));
                    state.open.remove(&id);
                    state.result(&id, &name, text, failed, Vec::new());
                }
            }
            Some("tool_call_update") => {
                let id = text_of(update.get("toolCallId"));
                let status = update.get("status").and_then(serde_json::Value::as_str);
                if matches!(status, Some("completed") | Some("failed")) {
                    let name = state
                        .open
                        .remove(&id)
                        .map(|open| open.kind)
                        .unwrap_or_default();
                    let mut text = acp_content_text(update.get("content"));
                    if text.is_empty()
                        && let Some(raw) = update.get("rawOutput")
                    {
                        text = match raw {
                            serde_json::Value::String(text) => text.clone(),
                            other => serde_json::to_string_pretty(other).unwrap_or_default(),
                        };
                    }
                    state.result(
                        &id,
                        &name,
                        text,
                        status == Some("failed"),
                        acp_edits(update.get("content")),
                    );
                }
            }
            Some("available_commands_update") => {
                state.commands = update
                    .get("availableCommands")
                    .and_then(serde_json::Value::as_array)
                    .into_iter()
                    .flatten()
                    .map(|command| WireCommand {
                        name: format!("/{}", text_of(command.get("name")).trim_start_matches('/')),
                        about: text_of(command.get("description")),
                    })
                    .collect();
            }
            Some("current_mode_update") => {
                state.mode = update
                    .get("currentModeId")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string);
            }
            _ => {}
        }
    }
    out
}

/// ACP's models and modes as `session/new` handed them back.
fn acp_session_opened(state: &mut WireState, result: &serde_json::Value) {
    state.thread = result
        .get("sessionId")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    if let Some(models) = result.get("models") {
        state.model = models
            .get("currentModelId")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string);
        state.models = models
            .get("availableModels")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .map(|model| WireModel {
                id: text_of(model.get("modelId")),
                display_name: text_of(model.get("name")),
            })
            .collect();
    }
    if let Some(modes) = result.get("modes") {
        state.mode = modes
            .get("currentModeId")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string);
        state.modes = modes
            .get("availableModes")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .map(|mode| WireMode {
                id: text_of(mode.get("id")),
                name: text_of(mode.get("name")),
            })
            .collect();
    }
}

/// The reply to an ACP permission request.
fn acp_answer(option: Option<&str>) -> serde_json::Value {
    match option {
        Some(option) => {
            serde_json::json!({ "outcome": { "outcome": "selected", "optionId": option } })
        }
        None => serde_json::json!({ "outcome": { "outcome": "cancelled" } }),
    }
}

// ---------------------------------------------------------------- Claude Code

/// The decisions a Claude Code permission question takes — allow this call,
/// allow it and every call like it for the session (the rules the CLI itself
/// proposed in `permission_suggestions`), deny — and the kinds the window
/// words them by.
const CLAUDE_DECISIONS: [(&str, &str); 3] = [
    ("allow", "allow_once"),
    ("allow_always", "allow_always"),
    ("deny", "reject_once"),
];

fn claude_options(with_suggestions: bool) -> Vec<WireOption> {
    CLAUDE_DECISIONS
        .iter()
        .filter(|(id, _)| with_suggestions || *id != "allow_always")
        .map(|(id, kind)| WireOption {
            id: (*id).to_string(),
            kind: (*kind).to_string(),
            label: None,
        })
        .collect()
}

/// A Claude Code `can_use_tool` request as the card's question: an approval
/// described by the one reader the pane view's cards use
/// (`ask::approval_in_payload` — its summary and its diff), or the questions
/// of an `AskUserQuestion` (`ask::questions_shape`), which the CLI also asks
/// through permission.
fn claude_ask(
    id: serde_json::Value,
    request: &serde_json::Value,
    plan_tool: Option<&str>,
) -> WireAsk {
    let tool = text_of(request.get("tool_name"));
    let input = request
        .get("input")
        .cloned()
        .unwrap_or(serde_json::Value::Null);
    let suggestions = request
        .get("permission_suggestions")
        .cloned()
        .filter(|value| value.as_array().is_some_and(|rows| !rows.is_empty()));
    let grant = Some(serde_json::json!({ "input": input, "suggestions": suggestions }));
    let call_id = call_id_in(request.get("tool_use_id"));
    if let Some(prompt) = zerocode_core::ask::questions_shape(&input) {
        return WireAsk {
            phone_id: uuid::Uuid::new_v4(),
            id,
            call_id,
            kind: "question",
            method: "can_use_tool".to_string(),
            tool,
            summary: None,
            plan: None,
            edits: Vec::new(),
            options: Vec::new(),
            questions: prompt
                .questions
                .into_iter()
                .map(|question| WireQuestion {
                    id: question.question.clone(),
                    secret: false,
                    multi_select: question.multi_select,
                    header: question.header.unwrap_or_default(),
                    question: question.question,
                    options: question
                        .options
                        .into_iter()
                        .map(|option| WireQuestionOption {
                            label: option.label,
                            description: option.description.unwrap_or_default(),
                        })
                        .collect(),
                    other: true,
                })
                .collect(),
            grant,
        };
    }
    let described = zerocode_core::ask::approval_in_payload(
        &serde_json::json!({ "tool_name": tool, "tool_input": input }).to_string(),
    );
    let tool = described
        .as_ref()
        .map_or(tool, |prompt| prompt.tool.clone());
    WireAsk {
        phone_id: uuid::Uuid::new_v4(),
        id,
        call_id,
        // The plan the CLI asks approval for, when this IS its plan tool:
        // the catalog's fact, applied by the caller as it is on the hook
        // road (`ask::plan_in`).
        plan: zerocode_core::ask::plan_in(Some(&input), &tool, plan_tool),
        kind: "approval",
        method: "can_use_tool".to_string(),
        tool,
        summary: described
            .as_ref()
            .and_then(|prompt| prompt.summary.clone())
            .or_else(|| {
                Some(text_of(request.get("description"))).filter(|words| !words.is_empty())
            }),
        edits: described.map(|prompt| prompt.edits).unwrap_or_default(),
        options: claude_options(suggestions.is_some()),
        questions: Vec::new(),
        grant,
    }
}

/// Claude Code's stream-json line, taken into the state: the lines its
/// transcript is made of (`assistant`, `user`) become turns through the one
/// transcript reader the pane view uses; `stream_event` deltas are the live
/// text; `control_request can_use_tool` is the question its permission
/// dialog would have asked; `result` ends the turn.
fn claude_take(state: &mut WireState, message: &serde_json::Value) -> Vec<Outgoing> {
    let mut out = Vec::new();
    // A subagent's stream (Task) is not this conversation: the page shows
    // the call that started it as running until its result, as the CLI does.
    if message
        .get("parent_tool_use_id")
        .is_some_and(|parent| !parent.is_null())
    {
        return out;
    }
    let kind = message.get("type").and_then(serde_json::Value::as_str);
    match kind {
        Some("system") => match message.get("subtype").and_then(serde_json::Value::as_str) {
            Some("init") => {
                state.thread = message
                    .get("session_id")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string);
                if let Some(model) = message.get("model").and_then(serde_json::Value::as_str) {
                    state.model = Some(model.to_string());
                }
                if let Some(mode) = message
                    .get("permissionMode")
                    .and_then(serde_json::Value::as_str)
                {
                    state.mode = Some(mode.to_string());
                }
                if let Some(version) = message
                    .get("claude_code_version")
                    .and_then(serde_json::Value::as_str)
                {
                    state.version = Some(version.to_string());
                }
                if let Some(effort) = message.get("effort").and_then(serde_json::Value::as_str) {
                    let trimmed = effort.trim();
                    if !trimmed.is_empty() {
                        state.effort = Some(trimmed.to_string());
                    }
                }
                state.commands = message
                    .get("slash_commands")
                    .and_then(serde_json::Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(serde_json::Value::as_str)
                    .map(|name| WireCommand {
                        name: format!("/{}", name.trim_start_matches('/')),
                        about: String::new(),
                    })
                    .collect();
            }
            Some("status") => {
                if let Some(mode) = message
                    .get("permissionMode")
                    .and_then(serde_json::Value::as_str)
                {
                    state.mode = Some(mode.to_string());
                }
            }
            Some(subtype)
                if subtype.starts_with("task_") || subtype == "background_tasks_changed" =>
            {
                claude_task(state, subtype, message);
            }
            _ => {}
        },
        Some("stream_event") => {
            let event = message.get("event").unwrap_or(&serde_json::Value::Null);
            match event.get("type").and_then(serde_json::Value::as_str) {
                Some("message_start") => {
                    if let Some(model) = event
                        .get("message")
                        .and_then(|message| message.get("model"))
                        .and_then(serde_json::Value::as_str)
                    {
                        state.model = Some(model.to_string());
                    }
                    state.becomes("working");
                }
                Some("content_block_delta") => {
                    let delta = event.get("delta").unwrap_or(&serde_json::Value::Null);
                    match delta.get("type").and_then(serde_json::Value::as_str) {
                        Some("text_delta") => {
                            state.stream("assistant", &text_of(delta.get("text")));
                        }
                        Some("thinking_delta") => {
                            state.stream("thinking", &text_of(delta.get("thinking")));
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        Some("assistant") | Some("user") => {
            // A transcript line; the transcript reader makes its turns
            // (thought, answer, tool call, tool result). The person's own
            // words were said when they were sent. Its payloads step aside
            // first, as a file's do, and the wire keeps the images (A8).
            let line = message.to_string();
            let read = zerocode_core::transcript::elide_payloads(line.as_bytes(), 0);
            let mut answered = false;
            for mut turn in zerocode_core::transcript::turns_in(&String::from_utf8_lossy(&read)) {
                if turn.role != "user" {
                    answered |= turn.role == "assistant";
                    state.hold_images(&line, &mut turn);
                    state.push(turn);
                }
            }
            if kind == Some("assistant") {
                if let Some(effort) = zerocode_core::transcript::session_effort_in(&line) {
                    state.effort = Some(effort);
                }
                // Only words where the answer goes say what the turn
                // answered: a line that only calls a tool, or only thinks,
                // leaves the words before it the newest (review 1.1.200,
                // round 5, item 1).
                if answered {
                    state.answered_with_error = claude_api_error(message);
                }
                state.live.clear();
            }
        }
        Some("control_request") => {
            let id = message
                .get("request_id")
                .cloned()
                .unwrap_or(serde_json::Value::Null);
            let request = message.get("request").unwrap_or(&serde_json::Value::Null);
            match request.get("subtype").and_then(serde_json::Value::as_str) {
                Some("can_use_tool") => {
                    state.flush_live();
                    state.asks.push(claude_ask(id, request, state.plan_tool));
                    state.becomes("asking");
                }
                Some(other) => out.push(Outgoing::Refuse {
                    id,
                    message: format!("{other} is not answered by this window"),
                }),
                None => {}
            }
        }
        Some("result") => {
            state.live.clear();
            if let Some(usage) = message.get("usage") {
                let input_tokens = usage
                    .get("input_tokens")
                    .and_then(serde_json::Value::as_u64);
                let output_tokens = usage
                    .get("output_tokens")
                    .and_then(serde_json::Value::as_u64);
                let cached_tokens = usage
                    .get("cache_read_input_tokens")
                    .and_then(serde_json::Value::as_u64);
                if input_tokens.is_some() || output_tokens.is_some() || cached_tokens.is_some() {
                    state.last_turn_usage = Some(WireTurnUsage {
                        input_tokens,
                        output_tokens,
                        cached_tokens,
                    });
                }
            }
            if let Some(usage) = claude_result_usage(state, message) {
                state.usage = Some(usage);
            }
            let failed = message.get("is_error").and_then(serde_json::Value::as_bool) == Some(true);
            if failed {
                let words = message
                    .get("result")
                    .and_then(serde_json::Value::as_str)
                    .filter(|words| !words.is_empty())
                    .map_or_else(|| text_of(message.get("subtype")), str::to_string);
                state.say("system", words);
            }
            state.turn_ended(failed, "idle");
        }
        _ => {}
    }
    out
}

/// Whether a Claude line is the CLI's own error where the answer goes — an
/// expired login, a refused request. The stream marks it
/// `is_api_error_message`, the transcript `isApiErrorMessage`.
fn claude_api_error(message: &serde_json::Value) -> bool {
    ["is_api_error_message", "isApiErrorMessage"]
        .iter()
        .any(|key| message.get(key).and_then(serde_json::Value::as_bool) == Some(true))
}

/// Claude Code's helper frames (2.1.280, read off a live `-p` stream on
/// 2026-09-23): `task_started` names the Agent call that spawned a local
/// agent (`tool_use_id`), `task_progress` its tokens, tools and latest step,
/// `task_updated` an end in its patch, `task_notification` the end itself,
/// and `background_tasks_changed` the helpers still running in the
/// background. Kept as the extension keeps them (2.1.280 `handleTask*`):
/// local agents only; the latest step is the progress frame's own words
/// where they differ from the description, else the tool it last used, and
/// a frame with a summary moves the summary instead.
fn claude_task(state: &mut WireState, subtype: &str, message: &serde_json::Value) {
    let id = text_of(message.get("task_id"));
    if id.is_empty() && subtype != "background_tasks_changed" {
        return;
    }
    let words = |key: &str| Some(text_of(message.get(key))).filter(|said| !said.is_empty());
    match subtype {
        "task_started" => {
            if message.get("task_type").and_then(serde_json::Value::as_str) != Some("local_agent") {
                return;
            }
            state.tasks.retain(|task| task.task != id);
            state.tasks.push(WireTask {
                task: id,
                call: words("tool_use_id"),
                description: text_of(message.get("description")),
                summary: None,
                step: None,
                tokens: 0,
                tools: 0,
                started_ms: epoch_ms(),
                backgrounded: message
                    .get("is_backgrounded")
                    .and_then(serde_json::Value::as_bool),
            });
        }
        "task_progress" => {
            let Some(task) = state.tasks.iter_mut().find(|task| task.task == id) else {
                return;
            };
            let usage = message.get("usage");
            let count = |key: &str| {
                usage
                    .and_then(|usage| usage.get(key))
                    .and_then(serde_json::Value::as_u64)
            };
            task.tokens = count("total_tokens").unwrap_or(task.tokens);
            task.tools = count("tool_uses").unwrap_or(task.tools);
            match words("summary") {
                Some(summary) => task.summary = Some(summary),
                None => {
                    let step = words("description")
                        .filter(|said| *said != task.description)
                        .or_else(|| words("last_tool_name"));
                    if step.is_some() {
                        task.step = step;
                    }
                }
            }
        }
        "task_updated" => {
            let patch = message.get("patch");
            let status = patch
                .and_then(|patch| patch.get("status"))
                .and_then(serde_json::Value::as_str);
            let background = patch
                .and_then(|patch| patch.get("is_backgrounded"))
                .and_then(serde_json::Value::as_bool);
            if matches!(status, Some("completed" | "failed" | "killed")) {
                state.tasks.retain(|task| task.task != id);
            } else if let (Some(background), Some(task)) = (
                background,
                state.tasks.iter_mut().find(|task| task.task == id),
            ) {
                task.backgrounded = Some(background);
            } else {
                return;
            }
        }
        "task_notification" => state.tasks.retain(|task| task.task != id),
        "background_tasks_changed" => {
            let listed: Vec<&str> = message
                .get("tasks")
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|task| task.get("task_id").and_then(serde_json::Value::as_str))
                .collect();
            state.tasks.retain(|task| {
                task.backgrounded != Some(true) || listed.contains(&task.task.as_str())
            });
        }
        _ => return,
    }
    state.task_moves += 1;
}

/// Now, in ms since the epoch — a helper's clock starts when its frame
/// arrives, as the extension's does (`startTime: Date.now()`).
fn epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
        })
}

/// The context a Claude Code `result` line reports.
///
/// Measured 2026-09-21 against `claude -p --input-format stream-json
/// --output-format stream-json --verbose` (2.1.x on this machine): the result
/// frame carries `usage` and `modelUsage` at its TOP level, not inside a
/// `message`. The context is the last request's whole prompt —
/// `input_tokens` plus both cache counts, the three the token measurement
/// note adds (`zo-ide/docs/analysis/cc-token-measure-r16.md`); the output is
/// not context yet. The window is that model's own
/// (`modelUsage[<model>].contextWindow`, measured 1000000 for
/// `claude-fable-5-1`), and a result with no row for it — a local command
/// that never reached a model, where `modelUsage` came back `{}` — keeps the
/// window at 0 rather than inventing a denominator.
///
/// The extension subtracts `maxOutputTokens` and a constant of its own from
/// the window before drawing its pie. Neither number is ours to reuse: one
/// is the extension's arithmetic and the other is its literal, so this
/// reports the two numbers the CLI gave and lets the chip say what they are.
fn claude_result_usage(state: &WireState, message: &serde_json::Value) -> Option<WireUsage> {
    let usage = message.get("usage")?;
    let count = |name: &str| {
        usage
            .get(name)
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0)
    };
    let tokens = count("input_tokens")
        + count("cache_creation_input_tokens")
        + count("cache_read_input_tokens");
    if tokens == 0 {
        return None;
    }
    let window = state
        .model
        .as_deref()
        .and_then(|model| message.get("modelUsage")?.get(model))
        .and_then(|row| row.get("contextWindow"))
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    Some(WireUsage { tokens, window })
}

/// The reply to a Claude Code permission question: an allow repeats the input
/// as the CLI proposed it, an allow for the session adds the CLI's own rule
/// suggestions, a question's answers ride the input, and a denial is a
/// sentence the model reads.
///
/// `message` is the person's own words on that refusal — the plan card's
/// feedback field (the extension's "Send feedback", 2.1.275). Given none, the
/// window's own sentence stands, which is what every other refusal sends.
fn claude_answer(
    ask: &WireAsk,
    option: Option<&str>,
    answers: &[Vec<String>],
    message: Option<&str>,
) -> serde_json::Value {
    let grant = ask.grant.clone().unwrap_or(serde_json::Value::Null);
    let mut input = grant
        .get("input")
        .cloned()
        .unwrap_or(serde_json::Value::Null);
    if ask.kind == "question" {
        let mut given = serde_json::Map::new();
        for (question, answer) in ask.questions.iter().zip(answers.iter()) {
            given.insert(
                question.question.clone(),
                serde_json::Value::String(answer.join(", ")),
            );
        }
        if given.is_empty() {
            return serde_json::json!({
                "behavior": "deny",
                "message": "The person dismissed the question in the ZeroCode window.",
            });
        }
        if let Some(object) = input.as_object_mut() {
            object.insert("answers".into(), serde_json::Value::Object(given));
        }
        return serde_json::json!({ "behavior": "allow", "updatedInput": input });
    }
    match option {
        Some("allow") => serde_json::json!({ "behavior": "allow", "updatedInput": input }),
        Some("allow_always") => serde_json::json!({
            "behavior": "allow",
            "updatedInput": input,
            "updatedPermissions": grant
                .get("suggestions")
                .cloned()
                .unwrap_or_else(|| serde_json::Value::Array(Vec::new())),
        }),
        _ => serde_json::json!({
            "behavior": "deny",
            "message": message
                .filter(|words| !words.trim().is_empty())
                .unwrap_or("The person declined this tool call in the ZeroCode window."),
        }),
    }
}

/// The values a CLI's `--help` lists for `flag` — clap's `(choices: "a",
/// "b")`, wrapped over lines as the terminal width had it.
fn help_choices(lines: &[String], flag: &str) -> Vec<String> {
    let Some(start) = lines.iter().position(|line| line.contains(flag)) else {
        return Vec::new();
    };
    let text = lines[start..]
        .iter()
        .take(8)
        .map(|line| line.trim())
        .collect::<Vec<_>>()
        .join(" ");
    let Some(from) = text.find("(choices:") else {
        return Vec::new();
    };
    let listed = &text[from + "(choices:".len()..];
    listed
        .split(')')
        .next()
        .unwrap_or_default()
        .split(',')
        .map(|word| word.trim().trim_matches('"').to_string())
        .filter(|word| !word.is_empty())
        .collect()
}

pub(crate) use zerocode_core::agy_wire::{
    agy_event_body, agy_step_is_tool, agy_step_text_delta, agy_step_tool_name,
    agy_user_message_payload,
};

/// Antigravity CLI `--output-format stream-json` NDJSON event adapter.
fn agy_take(state: &mut WireState, message: &serde_json::Value) -> Vec<Outgoing> {
    let event = message
        .get("event")
        .or_else(|| message.get("type"))
        .and_then(serde_json::Value::as_str);
    match event {
        Some("init") => {
            let body = agy_event_body(message, "init");
            if let Some(session_id) = message
                .get("session_id")
                .or_else(|| message.get("conversation_id"))
                .or_else(|| body.get("session_id"))
                .or_else(|| body.get("conversation_id"))
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                state.thread = Some(session_id.to_string());
            }
            if let Some(model) = body
                .get("model")
                .or_else(|| message.get("model"))
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                state.model = Some(model.to_string());
            }
            // The CLI can announce itself while waiting for the first user
            // message. Leave a ready connection idle and an in-flight one busy.
        }
        Some("step_update") => {
            state.becomes("working");
            let body = agy_event_body(message, "step_update");
            let step_type = body
                .get("step_type")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            let tool_name = agy_step_tool_name(body);
            if agy_step_is_tool(step_type, tool_name) {
                // agy tells a step by its number, again as it moves: `ACTIVE`,
                // then `DONE` or `ERROR`.
                let call_id = body
                    .get("step_id")
                    .or_else(|| body.get("tool_use_id"))
                    .or_else(|| body.get("call_id"))
                    .and_then(serde_json::Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .or_else(|| Some(format!("agy-step-{}", body.get("step_index")?.as_u64()?)))
                    .unwrap_or_else(|| "agy-step".to_string());
                let name = if !tool_name.is_empty() {
                    tool_name
                } else {
                    step_type
                };
                let params = body
                    .pointer("/tool_info/parameters")
                    .or_else(|| body.get("parameters"));
                let target = zerocode_core::transcript::target_in(name, params).unwrap_or_default();
                let input = params
                    .map(|p| serde_json::to_string(p).unwrap_or_default())
                    .unwrap_or_default();
                if !state.open.contains_key(&call_id) {
                    state.open.insert(call_id.clone(), OpenItem::default());
                    state.call(&call_id, name, &target, input, Vec::new());
                }
                if body.get("state").and_then(serde_json::Value::as_str) == Some("ERROR") {
                    state.result(&call_id, name, String::new(), true, Vec::new());
                }
            }
            if let Some(delta) = agy_step_text_delta(body) {
                state.stream("assistant", delta);
            } else if let Some(resp) = body
                .get("response")
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.trim().is_empty())
            {
                match state.live.last_mut() {
                    Some(last) if last.role == "assistant" => {
                        last.text = resp.to_string();
                    }
                    _ => state.stream("assistant", resp),
                }
            }
        }
        Some("result") => {
            let body = agy_event_body(message, "result");
            let result = zerocode_core::agy_wire::TurnResult::read(body);
            let (input_tokens, output_tokens, cached_tokens) = (
                result.input_tokens,
                result.output_tokens,
                result.cached_tokens,
            );
            if input_tokens.is_some() || output_tokens.is_some() || cached_tokens.is_some() {
                state.last_turn_usage = Some(WireTurnUsage {
                    input_tokens,
                    output_tokens,
                    cached_tokens,
                });
                let context_tokens = input_tokens
                    .unwrap_or(0)
                    .saturating_add(cached_tokens.unwrap_or(0));
                if context_tokens > 0 {
                    state.usage = Some(WireUsage {
                        tokens: context_tokens,
                        window: 0,
                    });
                }
            }
            let failed = result.failed();
            if failed {
                let error = result
                    .error
                    .or(result.response)
                    .or(result.finished_reason)
                    .or(result.status)
                    .unwrap_or("agy turn failed");
                state.say("system", error.trim());
            } else {
                let streamed = state.take_live("assistant");
                state.say("assistant", result.response.unwrap_or(&streamed).trim());
            }
            state.live.clear();
            state.open.clear();
            state.turn_ended(failed, "idle");
        }
        _ => {}
    }
    Vec::new()
}

/// One message from the wire, taken into the state. Pure: what to send back
/// comes out as [`Outgoing`].
pub(crate) fn take(
    protocol: Protocol,
    state: &mut WireState,
    message: &serde_json::Value,
) -> Vec<Outgoing> {
    match protocol {
        Protocol::AppServer => codex_take(state, message),
        Protocol::Acp => acp_take(state, message),
        Protocol::ClaudeStream => claude_take(state, message),
        Protocol::AgyStream => agy_take(state, message),
    }
}

/// A request of ours on the wire: JSON-RPC's, or Claude Code's
/// `control_request` whose `subtype` is the method and whose fields are the
/// params; the id travels as a string there, ours are numbers spelled out.
fn request_line(
    protocol: Protocol,
    id: i64,
    method: &str,
    params: serde_json::Value,
) -> serde_json::Value {
    if protocol.json_rpc() {
        return serde_json::json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
    }
    let mut request = match params {
        serde_json::Value::Object(map) => map,
        _ => serde_json::Map::new(),
    };
    request.insert(
        "subtype".into(),
        serde_json::Value::String(method.to_string()),
    );
    serde_json::json!({ "type": "control_request", "request_id": id.to_string(), "request": request })
}

/// The answer to one of the agent's requests, in its protocol's shape.
fn reply_line(
    protocol: Protocol,
    id: &serde_json::Value,
    result: serde_json::Value,
) -> serde_json::Value {
    if protocol.json_rpc() {
        return serde_json::json!({ "jsonrpc": "2.0", "id": id, "result": result });
    }
    serde_json::json!({ "type": "control_response", "response": { "subtype": "success", "request_id": id, "response": result } })
}

fn refuse_line(protocol: Protocol, id: &serde_json::Value, message: &str) -> serde_json::Value {
    if protocol.json_rpc() {
        return serde_json::json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": message } });
    }
    serde_json::json!({ "type": "control_response", "response": { "subtype": "error", "request_id": id, "error": message } })
}

/// A line that answers a request of ours: its id, and the answer in
/// JSON-RPC's shape (`result`, or `error.message`) whichever protocol
/// carried it.
fn response_of(
    protocol: Protocol,
    message: &serde_json::Value,
) -> Option<(i64, serde_json::Value)> {
    if protocol.json_rpc() {
        if message.get("method").is_some() {
            return None;
        }
        return message
            .get("id")
            .and_then(serde_json::Value::as_i64)
            .map(|id| (id, message.clone()));
    }
    if message.get("type").and_then(serde_json::Value::as_str) != Some("control_response") {
        return None;
    }
    let response = message.get("response")?;
    let id = response.get("request_id")?.as_str()?.parse::<i64>().ok()?;
    let answer = if response.get("subtype").and_then(serde_json::Value::as_str) == Some("error") {
        serde_json::json!({ "error": { "message": text_of(response.get("error")) } })
    } else {
        serde_json::json!({ "result": response.get("response").cloned().unwrap_or(serde_json::Value::Null) })
    };
    Some((id, answer))
}

/// The turn ending on an ACP prompt's response, or a Codex request's error.
fn take_response(protocol: Protocol, state: &mut WireState, message: &serde_json::Value) {
    if protocol == Protocol::Acp
        && let Some(prompt) = state.prompt_request.as_ref()
        && message.get("id") == Some(prompt)
    {
        state.prompt_request = None;
        state.flush_live();
        state.open.clear();
        let next = match message.get("error") {
            Some(error) if !error.is_null() => {
                let words = text_of(error.get("message"));
                state.say("system", words);
                "failed"
            }
            _ => "idle",
        };
        state.becomes(next);
    }
}

// ---------------------------------------------------------------- session

/// What a session tells its window: that its state moved in a way the page
/// draws, so the page polls at once instead of on its next tick (`changed`),
/// and what its tool calls said, for the window's file tree (`acted`, t-31715).
pub(crate) struct WireNews {
    pub(crate) changed: Box<dyn Fn(WireId) + Send + Sync>,
    pub(crate) acted: Box<dyn Fn(WireId, Vec<zerocode_core::hook::Activity>) + Send + Sync>,
}

pub(crate) struct WireSession {
    pub(crate) id: WireId,
    pub(crate) agent: String,
    pub(crate) protocol: Protocol,
    /// The session id the wire was started to continue (`--resume`): the
    /// conversation it holds until its CLI names one (`system/init` — the
    /// same id, measured on Claude Code 2.1.325, 152).
    resumed: Option<String>,
    /// The pane whose conversation this wire took over, when it did: that
    /// pane reporting the conversation is the hand-over itself, not a second
    /// process on it (152).
    from_pane: Option<crate::TermId>,
    child: Mutex<SealedChild>,
    stdin: Mutex<SealedStdin>,
    next_request: AtomicI64,
    pub(crate) state: Mutex<WireState>,
    replies: Mutex<HashMap<i64, mpsc::SyncSender<serde_json::Value>>>,
    news: WireNews,
    /// When the live text was last announced (`LIVE_NOTIFY_GAP`).
    last_live_notice: Mutex<Instant>,
}

impl WireSession {
    /// Whether the wire's child is still running — asked of the process
    /// itself, not of what the wire last said (t-84850 r2).
    pub(crate) fn running(&self) -> bool {
        self.child
            .lock()
            .is_ok_and(|mut child| matches!(child.try_wait(), Ok(None)))
    }

    /// A settled change: the page hears now.
    fn settled(&self) {
        if let Ok(mut at) = self.last_live_notice.lock() {
            *at = Instant::now();
        }
        (self.news.changed)(self.id);
    }

    /// Tell the page what a line changed: a settled change at once, a live
    /// one no more often than the gap.
    fn announce(&self, before: Option<WireMark>) {
        let Some(before) = before else {
            return;
        };
        let Some(now) = self.state.lock().ok().map(|state| state.mark()) else {
            return;
        };
        if !now.settled_as(&before) {
            self.settled();
            return;
        }
        if now.live == before.live {
            return;
        }
        let due = self.last_live_notice.lock().ok().is_some_and(|mut at| {
            if at.elapsed() >= LIVE_NOTIFY_GAP {
                *at = Instant::now();
                true
            } else {
                false
            }
        });
        if due {
            (self.news.changed)(self.id);
        }
    }

    /// The tool calls the line just taken said, to the window's file tree
    /// (t-31715) — after the page's own news, in the order they were said.
    fn tell_tools(&self) {
        let told = self
            .state
            .lock()
            .map(|mut state| state.take_activities())
            .unwrap_or_default();
        if !told.is_empty() {
            (self.news.acted)(self.id, told);
        }
    }

    fn write(&self, message: &serde_json::Value) -> Result<(), String> {
        let mut line = serde_json::to_string(message).map_err(|error| error.to_string())?;
        line.push('\n');
        let mut stdin = self
            .stdin
            .lock()
            .map_err(|_| "wire stdin lock".to_string())?;
        stdin
            .write_all(line.as_bytes())
            .map_err(|error| error.to_string())?;
        stdin.flush().map_err(|error| error.to_string())
    }

    fn notify(&self, method: &str, params: serde_json::Value) -> Result<(), String> {
        self.write(&serde_json::json!({ "jsonrpc": "2.0", "method": method, "params": params }))
    }

    /// Send a request and hand back its id; the answer arrives on the reader
    /// thread and is either waited for ([`Self::request`]) or taken by the
    /// adapter (`take_response`).
    fn send_request(
        &self,
        method: &str,
        params: serde_json::Value,
        wait: Option<mpsc::SyncSender<serde_json::Value>>,
    ) -> Result<i64, String> {
        let id = self.next_request.fetch_add(1, Ordering::SeqCst);
        if let Some(sender) = wait {
            self.replies
                .lock()
                .map_err(|_| "wire replies lock".to_string())?
                .insert(id, sender);
        }
        self.write(&request_line(self.protocol, id, method, params))?;
        Ok(id)
    }

    fn request(
        &self,
        method: &str,
        params: serde_json::Value,
        wait: Duration,
    ) -> Result<serde_json::Value, String> {
        self.ask(method, params, wait).map_err(Asked::into_message)
    }

    /// [`Self::request`] with the way it failed kept (t-86909 r2): a request
    /// that never left, one the agent refused, and one it never answered are
    /// three different things to the caller that must say whether a message went in.
    fn ask(
        &self,
        method: &str,
        params: serde_json::Value,
        wait: Duration,
    ) -> Result<serde_json::Value, Asked> {
        let (sender, receiver) = mpsc::sync_channel(1);
        let id = self
            .send_request(method, params, Some(sender))
            .map_err(Asked::NotSent)?;
        let answer = receiver.recv_timeout(wait).map_err(|_| {
            let _ = self.replies.lock().map(|mut replies| replies.remove(&id));
            Asked::NoAnswer(format!("{method}: no answer in {} s", wait.as_secs()))
        })?;
        if let Some(error) = answer.get("error").filter(|error| !error.is_null()) {
            return Err(Asked::Refused(format!(
                "{method}: {}",
                text_of(error.get("message"))
            )));
        }
        Ok(answer
            .get("result")
            .cloned()
            .unwrap_or(serde_json::Value::Null))
    }

    fn reply(&self, id: &serde_json::Value, result: serde_json::Value) -> Result<(), String> {
        self.write(&reply_line(self.protocol, id, result))
    }

    fn refuse(&self, id: &serde_json::Value, message: &str) -> Result<(), String> {
        self.write(&refuse_line(self.protocol, id, message))
    }

    fn take_line(self: &Arc<Self>, line: &str) {
        let Ok(message) = serde_json::from_str::<serde_json::Value>(line) else {
            return;
        };
        let before = self.state.lock().ok().map(|state| state.mark());
        if let Some((id, answer)) = response_of(self.protocol, &message) {
            let waiting = self
                .replies
                .lock()
                .ok()
                .and_then(|mut replies| replies.remove(&id));
            if let Some(sender) = waiting {
                let _ = sender.try_send(answer);
            } else if let Ok(mut state) = self.state.lock() {
                take_response(self.protocol, &mut state, &message);
            }
        } else {
            let outgoing = match self.state.lock() {
                Ok(mut state) => take(self.protocol, &mut state, &message),
                Err(_) => Vec::new(),
            };
            for item in outgoing {
                let _ = match item {
                    Outgoing::Reply { id, result } => self.reply(&id, result),
                    Outgoing::Refuse { id, message } => self.refuse(&id, &message),
                };
            }
        }
        self.announce(before);
        self.tell_tools();
    }

    fn ensure_not_switching(state: &WireState) -> Result<(), String> {
        if state.switching {
            return Err("wire session is switching accounts; try again in a moment".to_string());
        }
        Ok(())
    }

    /// An attachment name alone is not an image. Group requests must distinguish the two.
    pub(crate) fn accepts_image_content(&self) -> bool {
        match self.protocol {
            Protocol::AppServer | Protocol::ClaudeStream => true,
            Protocol::Acp => self.state.lock().is_ok_and(|s| s.acp_supports_images),
            Protocol::AgyStream => false,
        }
    }

    pub(crate) fn send_with_images(
        &self,
        text: &str,
        image_paths: &[std::path::PathBuf],
    ) -> Result<(), String> {
        let (thread, protocol, acp_supports_images) = {
            let state = self
                .state
                .lock()
                .map_err(|_| "wire state lock".to_string())?;
            Self::ensure_not_switching(&state)?;
            (
                state.thread.clone(),
                self.protocol,
                state.acp_supports_images,
            )
        };
        let encoded = if image_paths.is_empty() {
            Vec::new()
        } else {
            let need_base64 = matches!(protocol, Protocol::ClaudeStream)
                || (matches!(protocol, Protocol::Acp) && acp_supports_images);
            load_wire_images(image_paths, need_base64)?
        };
        // Claude Code has no thread to name until its first turn; JSON-RPC
        // protocols address the thread the handshake opened.
        let thread = if protocol.json_rpc() {
            thread.ok_or("the wire has no thread yet")?
        } else {
            thread.unwrap_or_default()
        };
        match protocol {
            Protocol::AppServer => {
                let mut input = vec![serde_json::json!({ "type": "text", "text": text })];
                for image in &encoded {
                    input.push(serde_json::json!({ "type": "localImage", "path": image.path }));
                }
                let mut params = serde_json::json!({ "threadId": thread, "input": input });
                if let Ok(state) = self.state.lock() {
                    if let Some(model) = state.model.clone() {
                        params["model"] = serde_json::Value::String(model);
                    }
                    if let Some(effort) = state.effort.clone() {
                        params["effort"] = serde_json::Value::String(effort);
                    }
                }
                let mut state = self
                    .state
                    .lock()
                    .map_err(|_| "wire state lock".to_string())?;
                Self::ensure_not_switching(&state)?;
                state.last_turn_usage = None;
                state.say("user", text);
                state.becomes("working");
                drop(state);
                self.settled();
                let turn = self
                    .ask("turn/start", params, REPLY_WAIT)
                    .map_err(start_word)?;
                if let Ok(mut state) = self.state.lock() {
                    state.turn = turn
                        .get("turn")
                        .and_then(|turn| turn.get("id"))
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string);
                }
                Ok(())
            }
            Protocol::Acp => {
                let prompt = if encoded.is_empty() {
                    serde_json::json!([{ "type": "text", "text": text }])
                } else {
                    build_acp_prompt_blocks(text, &encoded, acp_supports_images)
                };
                let mut state = self
                    .state
                    .lock()
                    .map_err(|_| "wire state lock".to_string())?;
                Self::ensure_not_switching(&state)?;
                state.last_turn_usage = None;
                state.say("user", text);
                state.becomes("working");
                drop(state);
                self.settled();
                let id = self.send_request(
                    "session/prompt",
                    serde_json::json!({ "sessionId": thread, "prompt": prompt }),
                    None,
                )?;
                if let Ok(mut state) = self.state.lock() {
                    state.prompt_request = Some(serde_json::Value::from(id));
                }
                Ok(())
            }
            Protocol::ClaudeStream => {
                let content = if encoded.is_empty() {
                    serde_json::Value::String(text.to_string())
                } else {
                    build_claude_content_blocks(text, &encoded)
                };
                let mut state = self
                    .state
                    .lock()
                    .map_err(|_| "wire state lock".to_string())?;
                Self::ensure_not_switching(&state)?;
                state.last_turn_usage = None;
                state.say("user", text);
                state.becomes("working");
                state.live.clear();
                drop(state);
                self.settled();
                self.write(&serde_json::json!({
                    "type": "user",
                    "message": { "role": "user", "content": content }
                }))
            }
            Protocol::AgyStream => {
                let content = if encoded.is_empty() {
                    text.to_string()
                } else {
                    append_image_note(text, &encoded, "Attached images")
                };
                let mut state = self
                    .state
                    .lock()
                    .map_err(|_| "wire state lock".to_string())?;
                state.last_turn_usage = None;
                state.say("user", text);
                state.becomes("working");
                state.live.clear();
                drop(state);
                self.settled();
                self.write(&agy_user_message_payload(&content))
            }
        }
    }

    pub(crate) fn send(&self, text: &str) -> Result<(), String> {
        self.send_with_images(text, &[])
    }

    /// Put words into the turn that RUNS, without stopping it (t-86909, the
    /// conversation queue's 끼워 넣기) — the protocol's own request
    /// ([`Protocol::steers`]), and only while a turn runs: with none, the words
    /// are refused ([`zerocode_core::agent::turn_refusal::IDLE`]) and stay the page's
    /// queued message rather than opening a turn the person did not start.
    ///
    /// A failure comes back as the page's word ([`steer_word`]); an answer that
    /// never came is [`zerocode_core::agent::turn_refusal::UNKNOWN`]: the page
    /// keeps the message and sends it no second time on its own.
    pub(crate) fn steer(&self, text: &str) -> Result<(), String> {
        use zerocode_core::agent::turn_refusal::{EMPTY, IDLE, UNSUPPORTED};
        if !self.protocol.steers() {
            return Err(UNSUPPORTED.to_string());
        }
        if text.trim().is_empty() {
            return Err(EMPTY.to_string());
        }
        let (thread, turn, running) = {
            let state = self
                .state
                .lock()
                .map_err(|_| "wire state lock".to_string())?;
            Self::ensure_not_switching(&state)?;
            (
                state.thread.clone(),
                state.turn.clone(),
                state.status == "working",
            )
        };
        match self.protocol {
            Protocol::AppServer => {
                let (Some(thread), Some(turn)) = (thread, turn) else {
                    return Err(IDLE.to_string());
                };
                // `expectedTurnId`: the request fails when the turn it was
                // aimed at is not the one running, instead of opening a new one.
                self.ask("turn/steer", steer_params(&thread, &turn, text), REPLY_WAIT)
                    .map_err(steer_word)?;
            }
            Protocol::ClaudeStream => {
                if !running {
                    return Err(IDLE.to_string());
                }
                // The CLI queues a line that arrives mid-turn and absorbs it at
                // the turn's next step — the same line a turn starts with, and
                // the assistant's words in flight (`live`) go on.
                //
                // The status read above and this write are two moments: a turn
                // that ends between them takes the line as the start of a new
                // one. The words are not lost — they are a message the CLI
                // answers — but the state reads idle until its `message_start`,
                // and the page's "read at the next step" was then not true
                // (t-86909 r2, P3-4: left, as it costs no words).
                self.write(&serde_json::json!({ "type": "user", "message": { "role": "user", "content": text } }))?;
            }
            Protocol::Acp | Protocol::AgyStream => return Err(UNSUPPORTED.to_string()),
        }
        if let Ok(mut state) = self.state.lock() {
            state.say("user", text);
        }
        self.settled();
        Ok(())
    }

    pub(crate) fn last_turn_metrics(&self) -> (Option<WireTurnUsage>, Option<String>) {
        self.state
            .lock()
            .map(|state| (state.last_turn_usage, state.model.clone()))
            .unwrap_or((None, None))
    }

    fn cancel_pending_asks(&self) {
        let pending = {
            let Ok(mut state) = self.state.lock() else {
                return;
            };
            if state.asks.is_empty() {
                return;
            }
            if state.status == "asking" {
                state.becomes("working");
            }
            std::mem::take(&mut state.asks)
        };
        for ask in pending {
            let result = match self.protocol {
                Protocol::AppServer => codex_answer(&ask, None, &[]),
                Protocol::Acp => acp_answer(None),
                Protocol::ClaudeStream => claude_answer(&ask, None, &[], Some("Cancelled")),
                Protocol::AgyStream => continue,
            };
            let _ = self.reply(&ask.id, result);
        }
        self.settled();
    }

    /// Answer one open question. `message` is the words a refusal carries
    /// where the protocol has a place for them — Claude Code's denial IS a
    /// sentence the model reads, so the plan card's feedback travels there.
    /// Codex and ACP answer with an option alone and drop it.
    pub(crate) fn answer(
        &self,
        ask_id: &serde_json::Value,
        option: Option<&str>,
        answers: &[Vec<String>],
        message: Option<&str>,
    ) -> Result<(), String> {
        self.answer_if(ask_id, option, answers, message, |_, _| true)
    }

    /// A delayed remote choice may only consume the exact request it saw.
    pub(crate) fn answer_if(
        &self,
        ask_id: &serde_json::Value,
        option: Option<&str>,
        answers: &[Vec<String>],
        message: Option<&str>,
        current: impl FnOnce(&WireState, &WireAsk) -> bool,
    ) -> Result<(), String> {
        let ask = {
            let mut state = self
                .state
                .lock()
                .map_err(|_| "wire state lock".to_string())?;
            Self::ensure_not_switching(&state)?;
            let at = state
                .asks
                .iter()
                .position(|ask| &ask.id == ask_id)
                .ok_or("that question is no longer open")?;
            if !current(&state, &state.asks[at]) {
                return Err("that question changed".into());
            }
            let ask = state.asks.remove(at);
            if state.asks.is_empty() && state.status == "asking" {
                state.becomes("working");
            }
            ask
        };
        let result = match self.protocol {
            Protocol::AppServer => codex_answer(&ask, option, answers),
            Protocol::Acp => acp_answer(option),
            Protocol::ClaudeStream => claude_answer(&ask, option, answers, message),
            Protocol::AgyStream => return Ok(()),
        };
        let written = self.reply(&ask.id, result);
        self.settled();
        written
    }

    pub(crate) fn interrupt(&self) -> Result<(), String> {
        self.interrupt_within(REPLY_WAIT)
    }

    pub(crate) fn interrupt_within(&self, wait: Duration) -> Result<(), String> {
        if self.protocol == Protocol::Acp {
            self.cancel_pending_asks();
        }
        let (thread, turn) = {
            let state = self
                .state
                .lock()
                .map_err(|_| "wire state lock".to_string())?;
            (state.thread.clone(), state.turn.clone())
        };
        match self.protocol {
            Protocol::AppServer => {
                let (Some(thread), Some(turn)) = (thread, turn) else {
                    return Ok(());
                };
                self.request(
                    "turn/interrupt",
                    serde_json::json!({ "threadId": thread, "turnId": turn }),
                    wait,
                )
                .map(|_| ())
            }
            Protocol::Acp => {
                let Some(thread) = thread else {
                    return Ok(());
                };
                self.notify("session/cancel", serde_json::json!({ "sessionId": thread }))
            }
            Protocol::ClaudeStream => self
                .request("interrupt", serde_json::json!({}), wait)
                .map(|_| ()),
            Protocol::AgyStream => {
                self.kill();
                if let Ok(mut state) = self.state.lock() {
                    state.status = "ended";
                    state.tasks.clear();
                }
                self.settled();
                Ok(())
            }
        }
    }

    pub(crate) fn set_model(&self, model: &str) -> Result<(), String> {
        {
            let state = self
                .state
                .lock()
                .map_err(|_| "wire state lock".to_string())?;
            Self::ensure_not_switching(&state)?;
        }
        match self.protocol {
            Protocol::AppServer => {
                // The model rides the next `turn/start`; the thread keeps it.
                if let Ok(mut state) = self.state.lock() {
                    state.model = Some(model.to_string());
                }
                Ok(())
            }
            Protocol::Acp => {
                let thread = self
                    .state
                    .lock()
                    .ok()
                    .and_then(|state| state.thread.clone())
                    .ok_or("no session")?;
                self.request(
                    "session/set_model",
                    serde_json::json!({ "sessionId": thread, "modelId": model }),
                    REPLY_WAIT,
                )?;
                if let Ok(mut state) = self.state.lock() {
                    state.model = Some(model.to_string());
                }
                self.settled();
                Ok(())
            }
            Protocol::ClaudeStream => {
                self.request(
                    "set_model",
                    serde_json::json!({ "model": model }),
                    REPLY_WAIT,
                )?;
                if let Ok(mut state) = self.state.lock() {
                    state.model = Some(model.to_string());
                }
                self.settled();
                Ok(())
            }
            Protocol::AgyStream => Err("agy-stream sets model at launch".to_string()),
        }
    }

    pub(crate) fn set_mode(&self, mode: &str) -> Result<(), String> {
        {
            let state = self
                .state
                .lock()
                .map_err(|_| "wire state lock".to_string())?;
            Self::ensure_not_switching(&state)?;
        }
        self.apply_mode(mode)
    }

    fn apply_mode(&self, mode: &str) -> Result<(), String> {
        match self.protocol {
            Protocol::AppServer => {
                if let Ok(mut state) = self.state.lock() {
                    state.mode = Some(mode.to_string());
                }
                Ok(())
            }
            Protocol::Acp => {
                let thread = self
                    .state
                    .lock()
                    .ok()
                    .and_then(|state| state.thread.clone())
                    .ok_or("no session")?;
                self.request(
                    "session/set_mode",
                    serde_json::json!({ "sessionId": thread, "modeId": mode }),
                    REPLY_WAIT,
                )?;
                if let Ok(mut state) = self.state.lock() {
                    state.mode = Some(mode.to_string());
                }
                self.settled();
                Ok(())
            }
            Protocol::ClaudeStream => {
                self.request(
                    "set_permission_mode",
                    serde_json::json!({ "mode": mode }),
                    REPLY_WAIT,
                )?;
                if let Ok(mut state) = self.state.lock() {
                    state.mode = Some(mode.to_string());
                }
                self.settled();
                Ok(())
            }
            Protocol::AgyStream => Err("agy-stream does not switch modes mid-session".to_string()),
        }
    }

    /// The wire's models: Codex's, asked once and kept; ACP's came with the
    /// session. Claude Code names none on its wire — the page lists the
    /// catalog's for the agent instead.
    pub(crate) fn models(&self) -> Result<Vec<WireModel>, String> {
        let held = self
            .state
            .lock()
            .ok()
            .map(|state| state.models.clone())
            .unwrap_or_default();
        if !held.is_empty() || self.protocol != Protocol::AppServer {
            return Ok(held);
        }
        let listed = self.request("model/list", serde_json::json!({}), REPLY_WAIT)?;
        let models: Vec<WireModel> = listed
            .get("data")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter(|model| model.get("hidden").and_then(serde_json::Value::as_bool) != Some(true))
            .map(|model| WireModel {
                id: text_of(model.get("id")),
                display_name: text_of(model.get("displayName")),
            })
            .collect();
        if let Ok(mut state) = self.state.lock() {
            state.models.clone_from(&models);
        }
        Ok(models)
    }

    fn kill(&self) {
        if let Ok(mut child) = self.child.lock() {
            end_wire_child(&mut child);
        }
    }

    /// The conversation this wire holds, keyed the way panes report theirs:
    /// the session its CLI named, or the one it was started to continue.
    fn conversation(&self) -> Option<zerocode_core::ConversationKey> {
        let named = self.state.lock().ok()?.thread.clone();
        let id = named.or_else(|| self.resumed.clone())?;
        let record = crate::conversation_wake::vault_record(&self.agent, &id)?;
        zerocode_core::conversation_key(&self.agent, &record)
    }

    /// End this wire for the pane that took its conversation up
    /// (`WireRuntime::supersede`), and say so: the wire is ended once its CLI
    /// is gone, as a page's close says it (`WireRuntime::stop`) — not only
    /// when its reader sees the output close, which may have come before the
    /// handshake said `idle` over it.
    fn end_for_a_pane(&self) {
        self.kill();
        if let Ok(mut state) = self.state.lock() {
            state.status = "ended";
            state.tasks.clear();
        }
        self.settled();
    }

    /// Whether a pane took this wire's conversation up (`continued_in`).
    fn superseded(&self) -> bool {
        !self
            .state
            .lock()
            .is_ok_and(|state| state.continued_in.is_none())
    }

    /// The CLI's pid while it still runs — the head of its tree — or `None`
    /// once it has gone, or while somebody else holds it: a wire being ended
    /// right now (`supersede`'s thread) is not waited for on the way out
    /// (`WireRuntime::hang_up_all`).
    fn running_pid(&self) -> Option<u32> {
        let mut child = self.child.try_lock().ok()?;
        matches!(child.try_wait(), Ok(None)).then_some(child.id())
    }

    /// A CLI that left by itself is collected as its output closes (152): left
    /// to a stop that may never come, it stood `<defunct>` under the window.
    /// Its output can close a moment before it is gone, so it is looked at for
    /// a little while, the lock let go between looks.
    fn collect_if_left(&self) {
        let deadline = Instant::now() + WIRE_END_GRACE;
        loop {
            let runs = match self.child.lock() {
                Ok(mut child) => matches!(child.try_wait(), Ok(None)),
                Err(_) => false,
            };
            if !runs || Instant::now() >= deadline {
                return;
            }
            std::thread::sleep(WIRE_END_POLL);
        }
    }
}

/// How long a wire's CLI is given to leave after a TERM before what is left
/// of its group is killed (152). Claude Code 2.1.325 was gone 1.3–1.4 s after
/// a TERM — mid-answer, and while it waited on an approval — with its record's
/// last line whole and its MCP servers ended with it.
const WIRE_END_GRACE: Duration = Duration::from_secs(3);

/// How often the end looks whether the CLI has gone.
const WIRE_END_POLL: Duration = Duration::from_millis(25);

/// End a wire's CLI and every process it started, then collect it (152). The
/// CLI leads a process group of its own (`lead_own_tree` where it starts), so
/// the group hears a TERM — the CLI writes its record's last line and ends its
/// MCP servers — and a KILL for whatever of it is still there after
/// [`WIRE_END_GRACE`]. Only while the CLI itself still runs: once it is
/// collected its id may be another process's, and its children have their own
/// way out (each one measured ends as the CLI's pipe closes). On Windows
/// `taskkill /T` ends the tree.
fn end_wire_child(child: &mut SealedChild) {
    #[cfg(unix)]
    if matches!(child.try_wait(), Ok(None)) {
        use crate::codex_queue::{process_group_exists, signal_process_group};
        let group = child.id();
        let _ = signal_process_group(group, libc::SIGTERM);
        let deadline = Instant::now() + WIRE_END_GRACE;
        while process_group_exists(group) && Instant::now() < deadline {
            let _ = child.try_wait();
            std::thread::sleep(WIRE_END_POLL);
        }
        if process_group_exists(group) {
            let _ = signal_process_group(group, libc::SIGKILL);
        }
    }
    #[cfg(windows)]
    zerocode_core::process_tree::end_tree(child);
    let _ = child.kill();
    let _ = child.wait();
}

impl Drop for WireSession {
    fn drop(&mut self) {
        self.kill();
    }
}

/// What the page reads: the pane log's shape, with the wire's own state.
#[derive(Serialize)]
pub(crate) struct WireLog {
    pub(crate) found: bool,
    pub(crate) skipped: bool,
    pub(crate) next: u64,
    pub(crate) turns: Vec<TranscriptTurn>,
    pub(crate) status: &'static str,
    pub(crate) asks: Vec<WireAsk>,
    /// The words still being said, for the page's streaming row.
    pub(crate) live: Vec<WireLive>,
    pub(crate) agent: String,
    pub(crate) protocol: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) model: Option<String>,
    pub(crate) models: Vec<WireModel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) mode: Option<String>,
    pub(crate) modes: Vec<WireMode>,
    pub(crate) commands: Vec<WireCommand>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) version: Option<String>,
    /// How full the context is, when the session said (the composer's meter).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) usage: Option<WireUsage>,
    /// The helpers at work (t-6323 A6).
    pub(crate) tasks: Vec<WireTask>,
    /// Whether words can be put into a running turn on this wire
    /// ([`Protocol::steers`]) — what the conversation's queue rows steer by.
    pub(crate) steer: bool,
    /// The Claude session this wire opened (`system/init`), so a fresh
    /// conversation can be continued in a pane — its 「터미널로 열기」
    /// (2026-11-08, the T3 Code chat view, stage 3). Claude only: the pane's
    /// resume road knows that store alone, and another protocol's thread is not
    /// a session a pane can take.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) session: Option<String>,
    /// The pane that took this conversation up, which the wire ended for
    /// (152) — the page's 「터미널 N에서 이어집니다」 and its way there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) continued_in: Option<crate::TermId>,
}

pub(crate) struct WireSwitchTarget {
    pub(crate) id: WireId,
    pub(crate) agent: String,
    pub(crate) account: Option<String>,
    pub(crate) pending_account_switch: Option<Option<String>>,
    pub(crate) session_id: Option<String>,
    pub(crate) status: &'static str,
    pub(crate) has_asks: bool,
    pub(crate) has_tasks: bool,
    pub(crate) model: Option<String>,
    pub(crate) effort: Option<String>,
}

#[derive(Default)]
pub(crate) struct WireRuntime {
    sessions: Mutex<HashMap<WireId, Arc<WireSession>>>,
    next: AtomicU32,
    pending_switches: AtomicUsize,
}

impl WireRuntime {
    pub(crate) fn set_account(&self, id: WireId, account: Option<String>) {
        if let Ok(session) = self.get(id)
            && let Ok(mut state) = session.state.lock()
        {
            state.account = account;
            state.follow_account_switch = true;
            if state.pending_account_switch.take().is_some() {
                self.pending_switches.fetch_sub(1, Ordering::Relaxed);
            }
        }
    }

    pub(crate) fn live_sessions_for_agent(&self, agent: AgentKind) -> Vec<WireSwitchTarget> {
        let slug = agent.slug();
        self.held()
            .into_iter()
            .filter(|session| session.agent == slug && session.running() && !session.superseded())
            .filter_map(|session| {
                let state = session.state.lock().ok()?;
                if !state.follow_account_switch || state.cli_gone || state.switching {
                    return None;
                }
                Some(WireSwitchTarget {
                    id: session.id,
                    agent: session.agent.clone(),
                    account: state.account.clone(),
                    pending_account_switch: state.pending_account_switch.clone(),
                    session_id: state.thread.clone().or_else(|| session.resumed.clone()),
                    status: state.status,
                    has_asks: !state.asks.is_empty(),
                    has_tasks: !state.tasks.is_empty(),
                    model: state.model.clone(),
                    effort: state.effort.clone(),
                })
            })
            .collect()
    }

    pub(crate) fn set_pending_account_switch(&self, id: WireId, target: Option<Option<String>>) {
        if let Ok(session) = self.get(id)
            && let Ok(mut state) = session.state.lock()
        {
            let had = state.pending_account_switch.is_some();
            let has = target.is_some();
            state.pending_account_switch = target;
            match (had, has) {
                (false, true) => {
                    self.pending_switches.fetch_add(1, Ordering::Release);
                }
                (true, false) => {
                    self.pending_switches.fetch_sub(1, Ordering::Relaxed);
                }
                _ => {}
            }
        }
    }

    pub(crate) fn pending_account_switch_for(&self, id: WireId) -> Option<WireSwitchTarget> {
        if self.pending_switches.load(Ordering::Acquire) == 0 {
            return None;
        }
        let session = self.get(id).ok()?;
        let target = {
            let state = session.state.lock().ok()?;
            state.pending_account_switch.as_ref()?;
            if !state.follow_account_switch
                || state.continued_in.is_some()
                || state.cli_gone
                || state.switching
            {
                return None;
            }
            WireSwitchTarget {
                id: session.id,
                agent: session.agent.clone(),
                account: state.account.clone(),
                pending_account_switch: state.pending_account_switch.clone(),
                session_id: state.thread.clone().or_else(|| session.resumed.clone()),
                status: state.status,
                has_asks: !state.asks.is_empty(),
                has_tasks: !state.tasks.is_empty(),
                model: state.model.clone(),
                effort: state.effort.clone(),
            }
        };
        if !session.running() {
            return None;
        }
        Some(target)
    }

    pub(crate) fn reload_claude_session(
        &self,
        id: WireId,
        binary: &Path,
        tuning: &[String],
        env: &[(String, String)],
        resolved_account: Option<&str>,
        news: WireNews,
    ) -> Result<(), String> {
        let existing = self.get(id)?;
        if existing.protocol != Protocol::ClaudeStream {
            return Ok(());
        }
        let claude_slug = AgentKind::Claude.slug();
        let road = zerocode_core::agent::wire_road(claude_slug)
            .ok_or_else(|| format!("{claude_slug} has no wire"))?;
        let (
            session_id,
            cwd_str,
            from_pane,
            turns,
            next_seq,
            history,
            model,
            effort,
            mode,
            modes,
            commands,
            version,
            follow_account_switch,
        ) = {
            let mut state = existing
                .state
                .lock()
                .map_err(|_| "wire state lock".to_string())?;
            if state.continued_in.is_some() || state.cli_gone || state.status == "ended" {
                return Ok(());
            }
            if state.switching {
                return Err("wire session is already switching accounts".to_string());
            }
            if state.status != "idle" || !state.asks.is_empty() || !state.tasks.is_empty() {
                return Err("wire session is not idle for live account switch".to_string());
            }
            let Some(session_id) = state.thread.clone().or_else(|| existing.resumed.clone()) else {
                return Err("claude wire has no session id to resume".to_string());
            };
            let Some(cwd_str) = state.cwd.clone() else {
                return Err("claude wire has no working directory".to_string());
            };
            state.switching = true;
            if state.pending_account_switch.take().is_some() {
                self.pending_switches.fetch_sub(1, Ordering::Relaxed);
            }
            (
                session_id,
                cwd_str,
                existing.from_pane,
                state.turns.clone(),
                state.next_seq,
                state.history.clone(),
                state.model.clone(),
                state.effort.clone(),
                state.mode.clone(),
                state.modes.clone(),
                state.commands.clone(),
                state.version.clone(),
                state.follow_account_switch,
            )
        };
        if !existing.running() {
            if let Ok(mut state) = existing.state.lock() {
                state.switching = false;
            }
            return Ok(());
        }
        // Terminate the old CLI before spawning its resumed replacement so two
        // processes never write to the same conversation transcript concurrently.
        existing.kill();

        let cwd = Path::new(&cwd_str);
        let initial_state = WireState {
            turns,
            next_seq,
            status: "starting",
            plan_tool: zerocode_core::agent::agent_voice(claude_slug).plan_tool,
            model,
            effort,
            mode: mode.clone(),
            modes,
            commands,
            version,
            thread: Some(session_id.clone()),
            history,
            cwd: Some(cwd_str.clone()),
            account: resolved_account.map(str::to_string),
            follow_account_switch,
            switching: true,
            pending_account_switch: None,
            ..WireState::default()
        };
        let session = match self.spawn_and_handshake_wire(
            id,
            claude_slug,
            Protocol::ClaudeStream,
            &road,
            binary,
            cwd,
            env!("CARGO_PKG_VERSION"),
            Some(&session_id),
            from_pane,
            tuning,
            env,
            initial_state,
            news,
        ) {
            Ok(session) => session,
            Err(error) => {
                let _ = self.stop(id);
                return Err(error);
            }
        };
        if let Some(saved_mode) = mode.as_deref()
            && let Err(error) = session.apply_mode(saved_mode)
        {
            let _ = self.stop(id);
            return Err(error);
        }
        if let Ok(mut state) = session.state.lock() {
            state.switching = false;
        }
        session.settled();
        Ok(())
    }

    pub(crate) fn get(&self, id: WireId) -> Result<Arc<WireSession>, String> {
        self.sessions
            .lock()
            .map_err(|_| "wire sessions lock".to_string())?
            .get(&id)
            .cloned()
            .ok_or_else(|| format!("wire {id} is not open"))
    }

    pub(crate) fn stop(&self, id: WireId) -> Result<(), String> {
        let held = self
            .sessions
            .lock()
            .map_err(|_| "wire sessions lock".to_string())?
            .remove(&id);
        if let Some(session) = held {
            session.cancel_pending_asks();
            session.kill();
            if let Ok(mut state) = session.state.lock() {
                state.asks.clear();
                state.status = "ended";
                state.switching = false;
                state.tasks.clear();
                if state.pending_account_switch.take().is_some() {
                    self.pending_switches.fetch_sub(1, Ordering::Relaxed);
                }
            }
        }
        Ok(())
    }

    /// Every session the window holds, let go of the map's lock: what is asked
    /// of each one takes its own locks, and a stop holds its child's for up
    /// to [`WIRE_END_GRACE`].
    pub(crate) fn held(&self) -> Vec<Arc<WireSession>> {
        self.sessions
            .lock()
            .map(|sessions| sessions.values().cloned().collect())
            .unwrap_or_default()
    }

    /// The live wire holding `agent`'s conversation `session`, if one does
    /// (152): one conversation, one process, wires included (t-68069 kept it
    /// for panes alone). Not a wire a pane already took the conversation up
    /// from, nor the one `except` handed its own conversation to — that pane
    /// reporting it is the hand-over itself. The lowest, when several do.
    pub(crate) fn holding(
        &self,
        agent: &str,
        session: &ProviderSession,
        except: Option<crate::TermId>,
    ) -> Option<WireId> {
        let wanted = zerocode_core::conversation_key(agent, session)?;
        self.held()
            .into_iter()
            .filter(|wire| except.is_none() || wire.from_pane != except)
            .filter(|wire| wire.conversation().as_ref() == Some(&wanted))
            .filter(|wire| !wire.superseded() && wire.running())
            .map(|wire| wire.id)
            .min()
    }

    /// A pane reported `agent`'s conversation `session` while a wire of this
    /// window holds it (152): two processes on one transcript, and each line
    /// either writes forks the record. The pane's CLI already runs — opened in
    /// a shell, by a picker inside it, or by a door that did not ask — and
    /// cannot be refused; the wire is this window's own child. So the wire
    /// ends, even mid-turn (the pane has read the record already: everything
    /// the wire writes after is the fork), on a thread of its own rather than
    /// on the hook's road, and its page says where the conversation goes on.
    /// The wire `term` handed its conversation to is not one of them.
    pub(crate) fn supersede(
        &self,
        agent: &str,
        session: &ProviderSession,
        term: crate::TermId,
    ) -> Option<WireId> {
        let id = self.holding(agent, session, Some(term))?;
        let wire = self.get(id).ok()?;
        {
            let mut state = wire.state.lock().ok()?;
            if state.continued_in.is_some() {
                return None;
            }
            state.continued_in = Some(term);
        }
        let ending = Arc::clone(&wire);
        let spawned = std::thread::Builder::new()
            .name(format!("wire-{id}-end"))
            .spawn(move || ending.end_for_a_pane());
        if spawned.is_err() {
            wire.end_for_a_pane();
        }
        Some(id)
    }

    /// The window is going (152): every wire's CLI hears a TERM to its group,
    /// and nobody waits. Its input closes with the window in any case —
    /// Claude Code measured gone 1.5–3.6 s after that, mid-answer and while it
    /// waited on an approval — but the TERM says it at once, to every wire
    /// protocol alike.
    ///
    /// On Windows each tree's `taskkill` is started and nobody waits for it
    /// either. Called where every way out passes — the quit's and the
    /// restart's (`ExitSteps::hang_up_panes`).
    pub(crate) fn hang_up_all(&self) {
        let running: Vec<u32> = self
            .held()
            .iter()
            .filter_map(|wire| wire.running_pid())
            .collect();
        #[cfg(unix)]
        for pid in running {
            let _ = crate::codex_queue::signal_process_group(pid, libc::SIGTERM);
        }
        #[cfg(windows)]
        zerocode_core::process_tree::start_ending_trees(&running);
        #[cfg(not(any(unix, windows)))]
        let _ = running;
    }

    /// Start `agent` on its wire in `cwd`, walk the handshake, and hold the
    /// session. `binary` is the agent's executable as this machine found it;
    /// `resume` continues the conversation with that session id where the
    /// road has a flag for it; `from_pane` is the pane handing that
    /// conversation over, if one is; `env` is the launch's own environment (which
    /// account it runs as — an empty value removes the variable); `news` is
    /// told the session's id each time the page should look, and what its tool
    /// calls said.
    #[allow(clippy::too_many_arguments)] // Each is one independent fact of one launch.
    pub(crate) fn start(
        &self,
        agent: &str,
        binary: &Path,
        cwd: &Path,
        version: &str,
        resume: Option<&str>,
        from_pane: Option<crate::TermId>,
        tuning: &[String],
        env: &[(String, String)],
        news: WireNews,
    ) -> Result<Arc<WireSession>, String> {
        let road =
            zerocode_core::agent::wire_road(agent).ok_or_else(|| format!("{agent} has no wire"))?;
        self.start_with_road(
            agent, &road, binary, cwd, version, resume, from_pane, tuning, env, news,
        )
    }

    #[allow(clippy::too_many_arguments)] // Each is one independent fact of one launch.
    pub(crate) fn start_with_road(
        &self,
        agent: &str,
        road: &zerocode_core::agent::WireRoad,
        binary: &Path,
        cwd: &Path,
        version: &str,
        resume: Option<&str>,
        from_pane: Option<crate::TermId>,
        tuning: &[String],
        env: &[(String, String)],
        news: WireNews,
    ) -> Result<Arc<WireSession>, String> {
        let protocol = Protocol::named(road.protocol)
            .ok_or_else(|| format!("unknown wire {}", road.protocol))?;
        let id = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        let initial_state = WireState {
            status: "starting",
            // The one place an agent fact enters the adapter: the
            // catalog's, read here where the agent is still named.
            plan_tool: zerocode_core::agent::agent_voice(agent).plan_tool,
            cwd: Some(cwd.to_string_lossy().into_owned()),
            ..WireState::default()
        };
        self.spawn_and_handshake_wire(
            id,
            agent,
            protocol,
            road,
            binary,
            cwd,
            version,
            resume,
            from_pane,
            tuning,
            env,
            initial_state,
            news,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_and_handshake_wire(
        &self,
        id: WireId,
        agent: &str,
        protocol: Protocol,
        road: &zerocode_core::agent::WireRoad,
        binary: &Path,
        cwd: &Path,
        version: &str,
        resume: Option<&str>,
        from_pane: Option<crate::TermId>,
        tuning: &[String],
        env: &[(String, String)],
        initial_state: WireState,
        news: WireNews,
    ) -> Result<Arc<WireSession>, String> {
        let mut command =
            crate::proc::quiet_command_on_path(binary, crate::shell_path::launch_path());
        command
            .args(wire_argv(agent, road, resume)?)
            .args(tuning)
            .current_dir(cwd);
        // A wire child is not a pane: the hook environment that names panes
        // must not name it, or its own hooks would report as somebody's pane.
        for (key, _) in std::env::vars_os() {
            let key = key.to_string_lossy();
            if key.starts_with("ZEROCODE") || key.starts_with("CLAUDE") {
                command.env_remove(&*key);
            }
        }
        for (key, value) in env {
            if value.is_empty() {
                command.env_remove(key);
            } else {
                command.env(key, value);
            }
        }
        if protocol == Protocol::AgyStream {
            zerocode_core::agy_wire::use_native_login(&mut command);
        }
        // Through the sealed door (t-136780): a wire lives for hours, and a
        // pipe end it took from a spawn beside it would hold that pipe open
        // as long.
        let mut sealed = SealedCommand::from(command);
        sealed.stdin(Io::Piped).stdout(Io::Piped).stderr(Io::Null);
        // The head of a tree of its own (152): its MCP servers and whatever
        // else it starts end with it (`end_wire_child`), and a signal to its
        // group never reaches the window, whose group it stood in before.
        sealed.lead_own_tree();
        let mut child = sealed
            .spawn()
            .map_err(|error| format!("{}: {error}", binary.display()))?;
        let stdin = child.stdin.take().ok_or("no stdin on the wire")?;
        let stdout = child.stdout.take().ok_or("no stdout on the wire")?;
        let session = Arc::new(WireSession {
            id,
            agent: agent.to_string(),
            protocol,
            resumed: resume.map(str::to_string),
            from_pane,
            child: Mutex::new(child),
            stdin: Mutex::new(stdin),
            next_request: AtomicI64::new(1),
            state: Mutex::new(initial_state),
            replies: Mutex::new(HashMap::new()),
            news,
            last_live_notice: Mutex::new(Instant::now()),
        });
        let reader = Arc::clone(&session);
        std::thread::Builder::new()
            .name(format!("wire-{id}"))
            .spawn(move || {
                let mut lines = BufReader::new(stdout).lines();
                while let Some(Ok(line)) = lines.next() {
                    reader.take_line(&line);
                }
                if let Ok(mut state) = reader.state.lock() {
                    state.flush_live();
                    // The helpers ran inside the process that just left.
                    state.tasks.clear();
                    // A session that failed stays failed as its CLI leaves,
                    // and so does a turn whose output closed on the CLI's own
                    // error (review 1.1.200, round 5, item 1).
                    let failed = state.status == "failed";
                    state.turn_ended(failed, "ended");
                    // Where it ended, it stays: a send to the CLI that left
                    // stands it up no more (review 1.1.200, round 6).
                    state.cli_gone = true;
                }
                // A request nobody will answer fails now, not at its timeout.
                if let Ok(mut replies) = reader.replies.lock() {
                    for (_, sender) in replies.drain() {
                        let _ = sender.try_send(
                            serde_json::json!({ "error": { "message": "the wire closed" } }),
                        );
                    }
                }
                reader.collect_if_left();
                reader.settled();
            })
            .map_err(|error| error.to_string())?;
        self.sessions
            .lock()
            .map_err(|_| "wire sessions lock".to_string())?
            .insert(id, Arc::clone(&session));
        if let Err(error) = handshake(&session, binary, cwd, version) {
            let _ = self.stop(id);
            return Err(error);
        }
        Ok(session)
    }
}

/// The arguments a wire child starts with: the road's own, then the resume
/// flag and the session when a conversation is continued. A session id is
/// re-validated on the way in — it came off a hook payload and through the
/// webview, and this is the line where it becomes argv — and a road with no
/// resume flag refuses rather than guessing one.
fn wire_argv(
    agent: &str,
    road: &zerocode_core::agent::WireRoad,
    resume: Option<&str>,
) -> Result<Vec<String>, String> {
    let mut argv: Vec<String> = road.args.iter().map(|arg| (*arg).to_string()).collect();
    if let Some(session) = resume {
        let flag = road
            .resume
            .ok_or_else(|| format!("{agent} cannot continue a conversation on its wire"))?;
        if !zerocode_core::provider_session::is_usable_session_id(session) {
            return Err("that is not a session id".to_string());
        }
        argv.push(flag.to_string());
        argv.push(session.to_string());
    }
    Ok(argv)
}

/// The handshake each protocol asks for, blocking until the wire has a
/// thread to talk to.
fn handshake(
    session: &Arc<WireSession>,
    binary: &Path,
    cwd: &Path,
    version: &str,
) -> Result<(), String> {
    let cwd = cwd.to_string_lossy().into_owned();
    match session.protocol {
        Protocol::AgyStream => {
            let mut state = session
                .state
                .lock()
                .map_err(|_| "wire state lock".to_string())?;
            state.becomes("idle");
            Ok(())
        }
        Protocol::ClaudeStream => {
            // Claude Code announces itself (`system/init`: version, model,
            // mode, the session's commands) with its first turn, not before:
            // the wire is open the moment the child is. The modes it takes
            // are read off its own `--help`, its version off `--version`,
            // cached per `(binary, mtime)` so cold bot turns skip 2 blocking spawns.
            let (modes, announced) = claude_cli_probe(binary);
            let mut state = session
                .state
                .lock()
                .map_err(|_| "wire state lock".to_string())?;
            state.modes = modes
                .into_iter()
                .map(|id| WireMode {
                    name: id.clone(),
                    id,
                })
                .collect();
            state.version = announced;
            state.becomes("idle");
            Ok(())
        }
        Protocol::AppServer => {
            session.request(
                "initialize",
                serde_json::json!({ "clientInfo": { "name": "zerocode", "title": "ZeroCode", "version": version } }),
                HANDSHAKE_WAIT,
            )?;
            session.notify("initialized", serde_json::json!({}))?;
            let started = session.request(
                "thread/start",
                serde_json::json!({ "cwd": cwd, "approvalPolicy": "on-request", "sandbox": "workspace-write" }),
                HANDSHAKE_WAIT,
            )?;
            let mut state = session
                .state
                .lock()
                .map_err(|_| "wire state lock".to_string())?;
            let thread = started.get("thread").unwrap_or(&serde_json::Value::Null);
            state.thread = thread
                .get("id")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string);
            state.model = started
                .get("model")
                .or_else(|| thread.get("model"))
                .and_then(serde_json::Value::as_str)
                .map(str::to_string);
            state.version = thread
                .get("cliVersion")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string);
            state.mode = started
                .get("approvalPolicy")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string);
            state.becomes("idle");
            Ok(())
        }
        Protocol::Acp => {
            let opened = session.request(
                "initialize",
                serde_json::json!({
                    "protocolVersion": 1,
                    "clientCapabilities": { "fs": { "readTextFile": false, "writeTextFile": false }, "terminal": false },
                    "clientInfo": { "name": "zerocode", "version": version },
                }),
                HANDSHAKE_WAIT,
            )?;
            let methods: Vec<String> = opened
                .get("authMethods")
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|method| method.get("id").and_then(serde_json::Value::as_str))
                .map(str::to_string)
                .collect();
            if let Ok(mut state) = session.state.lock() {
                state.version = opened
                    .get("agentInfo")
                    .and_then(|info| info.get("version"))
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string);
                state.auth_methods.clone_from(&methods);
                state.acp_supports_images = opened
                    .pointer("/agentCapabilities/promptCapabilities/image")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
            }
            let new_session = serde_json::json!({ "cwd": cwd, "mcpServers": [] });
            let result = match session.request("session/new", new_session.clone(), HANDSHAKE_WAIT) {
                Ok(result) => result,
                Err(error) if !methods.is_empty() => {
                    // An unauthenticated agent refuses the session; its first
                    // method is the one the CLI itself would use.
                    session
                        .request(
                            "authenticate",
                            serde_json::json!({ "methodId": methods[0] }),
                            HANDSHAKE_WAIT,
                        )
                        .map_err(|auth| format!("{error}; {auth}"))?;
                    session.request("session/new", new_session, HANDSHAKE_WAIT)?
                }
                Err(error) => return Err(error),
            };
            let mut state = session
                .state
                .lock()
                .map_err(|_| "wire state lock".to_string())?;
            acp_session_opened(&mut state, &result);
            state.becomes("idle");
            Ok(())
        }
    }
}

/// The page's read of one session from `after` on.
pub(crate) fn log_of(session: &WireSession, after: u64) -> Result<WireLog, String> {
    let state = session
        .state
        .lock()
        .map_err(|_| "wire state lock".to_string())?;
    let (turns, next, skipped) = state.log_from(after);
    Ok(WireLog {
        found: true,
        skipped,
        next,
        turns,
        status: state.status,
        asks: state.asks.clone(),
        live: state.live.clone(),
        agent: session.agent.clone(),
        protocol: session.protocol.name(),
        model: state.model.clone(),
        models: state.models.clone(),
        mode: state.mode.clone(),
        modes: state.modes.clone(),
        commands: state.commands.clone(),
        version: state.version.clone(),
        usage: state.usage,
        tasks: state.tasks.clone(),
        steer: session.protocol.steers(),
        session: (session.protocol.name() == "claude-stream")
            .then(|| state.thread.clone())
            .flatten(),
        continued_in: state.continued_in,
    })
}

/// How a request to the agent came back when it did not come back with a
/// result (t-86909 r2). The three differ in the one thing a queue row needs to
/// know: whether the request may have taken effect.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Asked {
    /// The agent never answered inside the wait: the request may have taken
    /// effect, and nobody can say.
    NoAnswer(String),
    /// The agent answered with an error: the request did not take effect.
    Refused(String),
    /// The request could not be written: it never left.
    NotSent(String),
}

impl Asked {
    /// The words of the failure, whichever it was.
    fn into_message(self) -> String {
        match self {
            Self::NoAnswer(said) | Self::Refused(said) | Self::NotSent(said) => said,
        }
    }
}

/// The phrases Codex refuses a `turn/steer` with when the turn it was aimed at
/// will not take the words: "no active turn to steer", "expected active turn id
/// … but found …", "cannot steer a review turn", "cannot steer a compact turn"
/// (read off the installed binary's strings, t-86909 r1 review).
const STEER_NOT_TAKEN: [&str; 3] = ["active turn", "steerable", "cannot steer"];

/// A failed steer as the page says it: the word for a turn the agent will not
/// take the words into, the word for an answer that never came, and anything
/// else — a line that could not be written, an error the window does not know —
/// in its own words, which the page shows as they came (t-86909 r2).
fn steer_word(asked: Asked) -> String {
    use zerocode_core::agent::turn_refusal::{DENIED, UNKNOWN};
    match asked {
        Asked::NoAnswer(_) => UNKNOWN.to_string(),
        Asked::Refused(said) if STEER_NOT_TAKEN.iter().any(|phrase| said.contains(phrase)) => {
            DENIED.to_string()
        }
        Asked::Refused(said) | Asked::NotSent(said) => said,
    }
}

/// A failed `turn/start` as the page says it (t-86909 r3, P2-2): an answer that never came
/// within the wait is the word for "the words may have started a turn" — the page keeps the
/// message first in its queue, marked, and sends it no second time on its own. Before, `send`
/// returned the request's English text, the page put the message back as an ordinary row, and
/// the turn it may have started was followed by the same words again at its end (the
/// transcript, written before the request, already held them once). A request that never left
/// and one the agent refused took nothing: they keep their own words.
fn start_word(asked: Asked) -> String {
    use zerocode_core::agent::turn_refusal::UNKNOWN;
    match asked {
        Asked::NoAnswer(_) => UNKNOWN.to_string(),
        other => other.into_message(),
    }
}

/// The params of Codex's `turn/steer` (t-86909): the thread, the turn the
/// words are aimed at — `expectedTurnId` is REQUIRED and makes the request
/// fail rather than open a turn when it is not the one running — and the
/// words as one text input.
fn steer_params(thread: &str, turn: &str, text: &str) -> serde_json::Value {
    serde_json::json!({
        "threadId": thread,
        "expectedTurnId": turn,
        "input": [{ "type": "text", "text": text }],
    })
}

/// Where one picture the page asks for stands ([`WireImage`]).
pub(crate) fn image_of(session: &WireSession, at: &str) -> Result<WireImage, String> {
    session
        .state
        .lock()
        .map_err(|_| "wire state lock".to_string())?
        .image(at)
}

/// The session continues this pane's conversation: its history's pictures
/// stand in the pane's transcript (`WireState::history`).
pub(crate) fn remember_history(session: &WireSession, path: std::path::PathBuf) {
    if let Ok(mut state) = session.state.lock() {
        state.history = Some(path);
    }
}

/// The transcript of the pane this session continues, if it continues one:
/// where the turns above its page's first stand (t-82901).
pub(crate) fn history_of(session: &WireSession) -> Option<std::path::PathBuf> {
    session.state.lock().ok()?.history.clone()
}

/// Record requested startup model/effort on a newly stood wire without
/// overwriting a model or effort already reported by the protocol handshake.
pub(crate) fn remember_tuning(session: &WireSession, model: Option<&str>, effort: Option<&str>) {
    if let Ok(mut state) = session.state.lock() {
        if state.model.is_none() {
            state.model = model
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string);
        }
        if let Some(level) = effort.map(str::trim).filter(|value| !value.is_empty()) {
            state.effort = Some(level.to_string());
        }
    }
}

/// Read `(version, model, protocol)` from a wire session in a single lock.
pub(crate) fn started_details(
    session: &WireSession,
) -> Result<(Option<String>, Option<String>, &'static str), String> {
    let state = session
        .state
        .lock()
        .map_err(|_| "wire state lock".to_string())?;
    Ok((
        state.version.clone(),
        state.model.clone(),
        session.protocol.name(),
    ))
}

/// The window log's line for a pane handing its conversation to a wire —
/// the receipt (how long the screen took to leave) or the refusal (why it
/// kept it), beside the resume line's vocabulary (`term N …`).
pub(crate) fn hand_over_line(
    term: crate::TermId,
    agent: &str,
    session: Option<&str>,
    wire: WireId,
    outcome: &Result<std::time::Duration, String>,
) -> String {
    let session: String = session
        .unwrap_or_default()
        .chars()
        .take(SESSION_LOG_PREFIX_CHARS)
        .collect();
    match outcome {
        Ok(left_in) => format!(
            "term {term} handed {agent} {session} to wire {wire}: the screen left in {}ms",
            left_in.as_millis()
        ),
        Err(reason) => format!(
            "term {term} kept {agent} {session} on its screen, wire {wire} stopped: {reason}"
        ),
    }
}

/// The window log's line for a pane whose wire never stood — the refusal
/// came before any hand-over (a worker's pane, a CLI without an exit command,
/// a binary not on the PATH, an account door, a handshake that failed). The
/// same vocabulary as [`hand_over_line`]'s refusal, so the log reads as one
/// story: what the pane kept, and why.
pub(crate) fn refusal_line(
    term: crate::TermId,
    agent: &str,
    session: Option<&str>,
    reason: &str,
) -> String {
    let session: String = session
        .unwrap_or_default()
        .chars()
        .take(SESSION_LOG_PREFIX_CHARS)
        .collect();
    format!("term {term} kept {agent} {session} on its screen, no wire started: {reason}")
}

/// The window log's line for a wire a pane took its conversation up from
/// (152): two processes on one transcript, and the wire ended for the pane.
pub(crate) fn superseded_line(
    term: crate::TermId,
    agent: &str,
    session: &str,
    wire: WireId,
) -> String {
    let session: String = session.chars().take(SESSION_LOG_PREFIX_CHARS).collect();
    format!(
        "term {term} reported {agent} {session}, which wire {wire} held: two processes on one \
         transcript, wire {wire} ended"
    )
}

/// How much of a session id the log line carries — enough to tell sessions
/// apart, not the whole uuid on every line.
const SESSION_LOG_PREFIX_CHARS: usize = 8;

struct EncodedWireImage {
    path: String,
    name: String,
    mime: &'static str,
    b64: String,
}

fn load_wire_images(
    image_paths: &[std::path::PathBuf],
    need_base64: bool,
) -> Result<Vec<EncodedWireImage>, String> {
    use base64::Engine as _;

    let mut out = Vec::with_capacity(image_paths.len());
    for path in image_paths {
        let bytes = crate::bots_attachments::read_bounded_file(
            path,
            crate::bots_attachments::MAX_IMAGE_PREVIEW_BYTES,
        )?;
        let fmt = crate::bots_attachments::sniff_image_format(&bytes)
            .ok_or_else(|| "unsupported_image_format".to_string())?;
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("image")
            .to_string();
        let b64 = if need_base64 {
            base64::engine::general_purpose::STANDARD.encode(&bytes)
        } else {
            String::new()
        };
        out.push(EncodedWireImage {
            path: path.to_string_lossy().into_owned(),
            name,
            mime: fmt.mime(),
            b64,
        });
    }
    Ok(out)
}

fn append_image_note(text: &str, images: &[EncodedWireImage], label: &str) -> String {
    if images.is_empty() {
        return text.to_string();
    }
    let names: Vec<&str> = images.iter().map(|img| img.name.as_str()).collect();
    format!("{text}\n\n[{label}: {}]", names.join(", "))
}

fn build_claude_content_blocks(text: &str, images: &[EncodedWireImage]) -> serde_json::Value {
    let mut blocks = vec![serde_json::json!({ "type": "text", "text": text })];
    for image in images {
        blocks.push(serde_json::json!({
            "type": "image",
            "source": {
                "type": "base64",
                "media_type": image.mime,
                "data": image.b64,
            }
        }));
    }
    serde_json::Value::Array(blocks)
}

fn build_acp_prompt_blocks(
    text: &str,
    images: &[EncodedWireImage],
    acp_supports_images: bool,
) -> serde_json::Value {
    if !acp_supports_images {
        let fallback = append_image_note(text, images, "Attached images (text-only ACP agent)");
        return serde_json::json!([{ "type": "text", "text": fallback }]);
    }
    let mut blocks = vec![serde_json::json!({ "type": "text", "text": text })];
    for image in images {
        blocks.push(serde_json::json!({
            "type": "image",
            "data": image.b64,
            "mimeType": image.mime,
        }));
    }
    serde_json::Value::Array(blocks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use zerocode_core::hook::Phase;

    fn rows(state: &WireState) -> Vec<(String, String)> {
        state
            .turns
            .iter()
            .map(|turn| (turn.turn.role.clone(), turn.turn.text.clone()))
            .collect()
    }

    /// What the tree's reader needs of one activity, in the order it was said:
    /// the verb's word, the phase, the call's id and the files it writes.
    fn said(state: &mut WireState) -> Vec<(String, Phase, Option<String>, Vec<String>)> {
        state
            .take_activities()
            .into_iter()
            .map(|activity| {
                (
                    activity.verb.as_str().to_string(),
                    activity.phase,
                    activity.call,
                    activity.writes,
                )
            })
            .collect()
    }

    fn rows_of(
        said: Vec<(&str, Phase, &str, Vec<&str>)>,
    ) -> Vec<(String, Phase, Option<String>, Vec<String>)> {
        said.into_iter()
            .map(|(verb, phase, call, writes)| {
                (
                    verb.to_string(),
                    phase,
                    Some(call.to_string()),
                    writes.into_iter().map(str::to_string).collect(),
                )
            })
            .collect()
    }

    /// Codex's wire says a tool item's start and its end with the item's id,
    /// and a patch's files on both (t-31715). A command that failed is a
    /// failure; the turn's own words are not activity.
    #[test]
    fn a_codex_wires_tool_items_say_their_start_and_end_with_the_items_id() {
        let mut state = WireState {
            cwd: Some("/w".to_string()),
            ..WireState::default()
        };
        let changes = serde_json::json!([{"path":"src/a.rs","kind":{"type":"update"},"diff":"@@ -1,2 +1,2 @@\n hello\n-old\n+new\n"}]);
        for message in [
            serde_json::json!({"method":"item/started","params":{"item":{"type":"fileChange","id":"f1","status":"inProgress","changes":changes}}}),
            serde_json::json!({"method":"item/started","params":{"item":{"type":"commandExecution","id":"c1","command":"cat probe.txt","status":"inProgress"}}}),
            serde_json::json!({"method":"item/completed","params":{"item":{"type":"fileChange","id":"f1","status":"completed","changes":changes}}}),
            serde_json::json!({"method":"item/completed","params":{"item":{"type":"commandExecution","id":"c1","command":"cat probe.txt","status":"failed","exitCode":2,"aggregatedOutput":"no such file"}}}),
            serde_json::json!({"method":"item/agentMessage/delta","params":{"itemId":"m1","delta":"done"}}),
        ] {
            take(Protocol::AppServer, &mut state, &message);
        }
        assert_eq!(
            said(&mut state),
            rows_of(vec![
                ("edit", Phase::Started, "f1", vec!["src/a.rs"]),
                ("bash", Phase::Started, "c1", vec![]),
                ("edit", Phase::Finished, "f1", vec!["src/a.rs"]),
                ("bash", Phase::Failed, "c1", vec![]),
            ])
        );
        assert!(said(&mut state).is_empty(), "each is told once");
    }

    /// The session's folder rides every activity it files: a wire has no pane
    /// to resolve a relative path against.
    #[test]
    fn a_wire_sessions_activity_carries_the_sessions_folder() {
        let mut state = WireState {
            cwd: Some("/w".to_string()),
            ..WireState::default()
        };
        take(
            Protocol::AppServer,
            &mut state,
            &serde_json::json!({"method":"item/started","params":{"item":{"type":"commandExecution","id":"c1","command":"ls","status":"inProgress"}}}),
        );
        let told = state.take_activities();
        assert_eq!(told.len(), 1);
        assert_eq!(told[0].cwd.as_deref(), Some("/w"));
    }

    /// ACP's calls say start and end the same way — a call that arrives
    /// already completed says both at once — and a failed update is a failure.
    #[test]
    fn an_acp_wires_tool_calls_say_their_start_and_end_with_the_calls_id() {
        let mut state = WireState::default();
        let update = |update: serde_json::Value| serde_json::json!({"method":"session/update","params":{"sessionId":"s","update":update}});
        for message in [
            update(
                serde_json::json!({"sessionUpdate":"tool_call","toolCallId":"k2","title":"Edit probe.txt","kind":"edit","status":"completed","content":[{"type":"diff","path":"probe.txt","oldText":"hello","newText":"bye"}]}),
            ),
            update(
                serde_json::json!({"sessionUpdate":"tool_call","toolCallId":"k3","title":"Edit other.txt","kind":"edit","status":"pending","rawInput":{"file_path":"other.txt"}}),
            ),
            update(
                serde_json::json!({"sessionUpdate":"tool_call_update","toolCallId":"k3","status":"failed","content":[]}),
            ),
            update(
                serde_json::json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"done"}}),
            ),
        ] {
            take(Protocol::Acp, &mut state, &message);
        }
        assert_eq!(
            said(&mut state),
            rows_of(vec![
                ("edit", Phase::Started, "k2", vec!["probe.txt"]),
                ("edit", Phase::Finished, "k2", vec![]),
                ("edit", Phase::Started, "k3", vec![]),
                ("edit", Phase::Failed, "k3", vec![]),
            ])
        );
    }

    /// Claude Code's stream closes a message into turns through the transcript
    /// reader, not through the adapter's own call and result: its tool_use is a
    /// start and the tool_result that answers it an end, both with the call's id.
    #[test]
    fn a_claude_wires_tool_use_and_its_result_say_a_start_and_an_end() {
        let mut state = WireState::default();
        for message in [
            serde_json::json!({"type":"assistant","message":{"model":"claude-fable-5-1","id":"m1","type":"message","role":"assistant","content":[{"type":"text","text":"editing"},{"type":"tool_use","id":"toolu_7","name":"Edit","input":{"file_path":"/w/src/a.rs","old_string":"x","new_string":"y"}}]},"parent_tool_use_id":null,"session_id":"s1"}),
            serde_json::json!({"type":"user","message":{"role":"user","content":[{"tool_use_id":"toolu_7","type":"tool_result","content":"edited","is_error":false}]},"parent_tool_use_id":null,"session_id":"s1"}),
        ] {
            take(Protocol::ClaudeStream, &mut state, &message);
        }
        let told = said(&mut state);
        assert_eq!(told.len(), 2, "{told:?}");
        assert_eq!(
            told[0],
            (
                "edit".to_string(),
                Phase::Started,
                Some("toolu_7".to_string()),
                vec!["/w/src/a.rs".to_string()]
            )
        );
        assert_eq!(
            (&told[1].1, &told[1].2),
            (&Phase::Finished, &Some("toolu_7".to_string()))
        );
        // The conversation's own words are not activity.
        take(
            Protocol::ClaudeStream,
            &mut state,
            &serde_json::json!({"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"done"}]},"parent_tool_use_id":null,"session_id":"s1"}),
        );
        assert!(said(&mut state).is_empty());
    }

    /// What a bot did is read off its wire, whichever CLI is on it: each call
    /// once, under what it did, and a broken one as broken. Codex says what a
    /// search sought only as it ends, and agy tells a step by its number alone.
    #[test]
    fn every_wire_tells_the_calls_a_bots_record_is_made_of() {
        use zerocode_core::bots::{BotTurnWork, BotWorkList};

        let list = |shown: &[&str]| BotWorkList {
            count: shown.len(),
            shown: shown.iter().map(ToString::to_string).collect(),
        };
        let agy = |index: u64, state: &str, path: &str| {
            serde_json::json!({"event":"step_update","step_update":{
                "step_index":index,"state":state,"step_type":"tool","tool_name":"read_file",
                "tool_info":{"name":"read_file","parameters":{"Path":path}}}})
        };
        for (protocol, messages, did) in [
            (
                Protocol::ClaudeStream,
                vec![
                    serde_json::json!({"type":"assistant","message":{"id":"m1","type":"message","role":"assistant","content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"cargo test"}},{"type":"tool_use","id":"t2","name":"Bash","input":{"command":"rm -rf build"}}]},"parent_tool_use_id":null,"session_id":"s1"}),
                    serde_json::json!({"type":"user","message":{"role":"user","content":[{"tool_use_id":"t1","type":"tool_result","content":"ok","is_error":false},{"tool_use_id":"t2","type":"tool_result","content":"refused","is_error":true}]},"parent_tool_use_id":null,"session_id":"s1"}),
                ],
                BotTurnWork {
                    commands: list(&["cargo test"]),
                    failed: list(&["rm -rf build"]),
                    ..BotTurnWork::default()
                },
            ),
            (
                Protocol::AppServer,
                vec![
                    serde_json::json!({"method":"item/started","params":{"item":{"type":"commandExecution","id":"c1","command":"/bin/zsh -lc 'cargo test'","status":"inProgress"}}}),
                    serde_json::json!({"method":"item/completed","params":{"item":{"type":"commandExecution","id":"c1","command":"/bin/zsh -lc 'cargo test'","status":"completed","exitCode":0}}}),
                    serde_json::json!({"method":"item/started","params":{"item":{"type":"webSearch","id":"w1","query":"","action":null,"results":null}}}),
                    serde_json::json!({"method":"item/completed","params":{"item":{"type":"webSearch","id":"w1","query":"rust 2024","action":{"type":"search","query":"rust 2024","queries":null},"results":[{"type":"text_result","title":"Rust","url":"https://example.com/rust"},{"type":"time","title":"now"}]}}}),
                ],
                BotTurnWork {
                    commands: list(&["cargo test"]),
                    looked: list(&["rust 2024"]),
                    ..BotTurnWork::default()
                },
            ),
            (
                Protocol::AgyStream,
                vec![
                    agy(1, "ACTIVE", "src/a.rs"),
                    agy(1, "DONE", "src/a.rs"),
                    agy(2, "ACTIVE", "src/b.rs"),
                    agy(2, "ERROR", "src/b.rs"),
                ],
                BotTurnWork {
                    looked: list(&["src/a.rs"]),
                    failed: list(&["src/b.rs"]),
                    ..BotTurnWork::default()
                },
            ),
        ] {
            let mut state = WireState::default();
            for message in &messages {
                take(protocol, &mut state, message);
            }
            let turns: Vec<TranscriptTurn> =
                state.turns.iter().map(|one| one.turn.clone()).collect();
            assert_eq!(BotTurnWork::of(&turns), Some(did), "{protocol:?}");
            // The page counts what a search found by the addresses it brought.
            if let Some(found) = turns.iter().find(|turn| {
                turn.role == "tool_result"
                    && turn
                        .tool
                        .as_ref()
                        .is_some_and(|tool| tool.name == "web_search")
            }) {
                assert_eq!(found.text, "https://example.com/rust");
            }
        }
    }

    /// Every CLI that asks before a command names the call it asks about by
    /// the id the call's own line has: a stopped turn tells by it a command
    /// that ran from one that was still waiting to be allowed.
    #[test]
    fn every_ask_names_the_call_it_is_about() {
        for (protocol, messages) in [
            (
                Protocol::ClaudeStream,
                [
                    serde_json::json!({"type":"assistant","message":{"id":"m1","type":"message","role":"assistant","content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"rm -rf build"}}]},"parent_tool_use_id":null,"session_id":"s1"}),
                    serde_json::json!({"type":"control_request","request_id":"r1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"rm -rf build"},"tool_use_id":"t1"}}),
                ],
            ),
            (
                Protocol::AppServer,
                [
                    serde_json::json!({"method":"item/started","params":{"item":{"type":"commandExecution","id":"c1","command":"rm -rf build","status":"inProgress"}}}),
                    serde_json::json!({"id":3,"method":"item/commandExecution/requestApproval","params":{"itemId":"c1","command":"rm -rf build","cwd":"/r","reason":null}}),
                ],
            ),
            (
                Protocol::Acp,
                [
                    serde_json::json!({"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"tool_call","toolCallId":"k1","title":"rm -rf build","kind":"execute","status":"pending","rawInput":{"command":"rm -rf build"}}}}),
                    serde_json::json!({"id":"q1","method":"session/request_permission","params":{"sessionId":"s","toolCall":{"toolCallId":"k1","title":"rm -rf build","kind":"execute"},"options":[]}}),
                ],
            ),
        ] {
            let mut state = WireState::default();
            for message in &messages {
                take(protocol, &mut state, message);
            }
            let call = state.turns.iter().find_map(|one| one.turn.tool.as_ref());
            let call = call.map(|call| call.call_id.clone());
            assert!(call.is_some(), "{protocol:?}: the call has no line");
            assert_eq!(state.asks[0].call_id, call, "{protocol:?}");
        }
    }

    #[test]
    fn codex_items_become_the_pages_turns_and_the_turn_ends_idle() {
        let mut state = WireState::default();
        take(
            Protocol::AppServer,
            &mut state,
            &serde_json::json!({"method":"thread/started","params":{"thread":{"id":"t1","model":"gpt-5.6-sol","cliVersion":"0.154.0"}}}),
        );
        take(
            Protocol::AppServer,
            &mut state,
            &serde_json::json!({"method":"turn/started","params":{"threadId":"t1","turn":{"id":"u1"}}}),
        );
        assert_eq!(state.status, "working");
        take(
            Protocol::AppServer,
            &mut state,
            &serde_json::json!({"method":"item/started","params":{"item":{"type":"reasoning","id":"r1","summary":[],"content":[]}}}),
        );
        take(
            Protocol::AppServer,
            &mut state,
            &serde_json::json!({"method":"item/reasoning/textDelta","params":{"itemId":"r1","delta":"Look at "}}),
        );
        take(
            Protocol::AppServer,
            &mut state,
            &serde_json::json!({"method":"item/reasoning/textDelta","params":{"itemId":"r1","delta":"the file."}}),
        );
        take(
            Protocol::AppServer,
            &mut state,
            &serde_json::json!({"method":"item/completed","params":{"item":{"type":"reasoning","id":"r1","summary":["**Reading** the file"],"content":[]}}}),
        );
        take(
            Protocol::AppServer,
            &mut state,
            &serde_json::json!({"method":"item/started","params":{"item":{"type":"commandExecution","id":"c1","command":"cat probe.txt","status":"inProgress"}}}),
        );
        take(
            Protocol::AppServer,
            &mut state,
            &serde_json::json!({"method":"item/commandExecution/outputDelta","params":{"itemId":"c1","delta":"hello\n"}}),
        );
        take(
            Protocol::AppServer,
            &mut state,
            &serde_json::json!({"method":"item/completed","params":{"item":{"type":"commandExecution","id":"c1","command":"cat probe.txt","status":"completed","exitCode":0,"aggregatedOutput":"hello\n"}}}),
        );
        take(
            Protocol::AppServer,
            &mut state,
            &serde_json::json!({"method":"item/started","params":{"item":{"type":"agentMessage","id":"m1","text":""}}}),
        );
        take(
            Protocol::AppServer,
            &mut state,
            &serde_json::json!({"method":"item/agentMessage/delta","params":{"itemId":"m1","delta":"do"}}),
        );
        take(
            Protocol::AppServer,
            &mut state,
            &serde_json::json!({"method":"item/agentMessage/delta","params":{"itemId":"m1","delta":"ne"}}),
        );
        take(
            Protocol::AppServer,
            &mut state,
            &serde_json::json!({"method":"item/completed","params":{"item":{"type":"agentMessage","id":"m1","text":"done"}}}),
        );
        take(
            Protocol::AppServer,
            &mut state,
            &serde_json::json!({"method":"turn/completed","params":{"threadId":"t1","turn":{"id":"u1","status":"completed","error":null}}}),
        );
        assert_eq!(
            rows(&state),
            vec![
                ("thinking".to_string(), "**Reading** the file".to_string()),
                ("tool".to_string(), "shell · cat probe.txt".to_string()),
                ("tool_result".to_string(), "hello\n".to_string()),
                ("assistant".to_string(), "done".to_string()),
            ]
        );
        let call = state.turns[1].turn.tool.as_ref().expect("a call");
        assert_eq!(
            (
                call.call_id.as_str(),
                call.name.as_str(),
                call.input.as_str()
            ),
            ("c1", "shell", "cat probe.txt")
        );
        let result = state.turns[2].turn.tool.as_ref().expect("a result");
        assert_eq!((result.call_id.as_str(), result.is_error), ("c1", false));
        assert_eq!(state.status, "idle");
        assert_eq!(state.model.as_deref(), Some("gpt-5.6-sol"));
        assert_eq!(state.version.as_deref(), Some("0.154.0"));
        assert!(state.open.is_empty());
    }

    #[test]
    fn a_codex_file_change_carries_its_diff_and_the_approval_asks_about_it() {
        let mut state = WireState::default();
        let diff = "@@ -1,2 +1,2 @@\n hello\n-old\n+new\n";
        take(
            Protocol::AppServer,
            &mut state,
            &serde_json::json!({"method":"item/started","params":{"item":{"type":"fileChange","id":"f1","status":"inProgress","changes":[{"path":"src/a.rs","kind":{"type":"update"},"diff":diff}]}}}),
        );
        let call = state.turns[0].turn.tool.as_ref().expect("a call");
        assert_eq!(call.name, "apply_patch");
        assert_eq!(call.edits.len(), 1);
        assert_eq!(call.edits[0].path, "src/a.rs");
        assert_eq!(
            call.edits[0]
                .lines
                .iter()
                .map(|line| line.kind.as_ref())
                .collect::<Vec<_>>(),
            vec!["hunk", "ctx", "del", "add"]
        );
        let out = take(
            Protocol::AppServer,
            &mut state,
            &serde_json::json!({"id":7,"method":"item/fileChange/requestApproval","params":{"itemId":"f1","threadId":"t","turnId":"u","reason":null}}),
        );
        assert!(out.is_empty(), "a question waits on the person");
        assert_eq!(state.status, "asking");
        let ask = &state.asks[0];
        assert_eq!(
            (ask.kind, ask.tool.as_str(), ask.summary.as_deref()),
            ("approval", "apply_patch", Some("src/a.rs"))
        );
        assert_eq!(ask.edits.len(), 1);
        assert_eq!(
            ask.options
                .iter()
                .map(|option| option.id.as_str())
                .collect::<Vec<_>>(),
            vec!["accept", "acceptForSession", "decline"]
        );
        assert_eq!(
            codex_answer(ask, Some("acceptForSession"), &[]),
            serde_json::json!({"decision": "acceptForSession"})
        );
        take(
            Protocol::AppServer,
            &mut state,
            &serde_json::json!({"method":"item/completed","params":{"item":{"type":"fileChange","id":"f1","status":"completed","changes":[{"path":"src/a.rs","kind":{"type":"update"},"diff":diff}]}}}),
        );
        let result = state.turns[1].turn.tool.as_ref().expect("a result");
        assert!(!result.is_error);
        assert_eq!(state.turns[1].turn.text, "1 · completed");
    }

    #[test]
    fn a_codex_command_approval_and_a_user_input_question_are_asks_with_replies() {
        let mut state = WireState::default();
        take(
            Protocol::AppServer,
            &mut state,
            &serde_json::json!({"id":3,"method":"item/commandExecution/requestApproval","params":{"itemId":"c","command":"rm -rf build","cwd":"/r","reason":"cleans"}}),
        );
        assert_eq!(state.asks[0].summary.as_deref(), Some("rm -rf build"));
        assert_eq!(
            codex_answer(&state.asks[0], Some("decline"), &[]),
            serde_json::json!({"decision": "decline"})
        );
        take(
            Protocol::AppServer,
            &mut state,
            &serde_json::json!({"id":4,"method":"item/tool/requestUserInput","params":{"itemId":"q","isBlocking":true,"questions":[{"id":"colour","header":"Colour","question":"Which?","options":[{"label":"red","description":"warm"}],"isOther":true}]}}),
        );
        let ask = &state.asks[1];
        assert_eq!(ask.kind, "question");
        assert_eq!(ask.questions[0].options[0].label, "red");
        assert!(ask.questions[0].other);
        assert_eq!(
            codex_answer(ask, None, &[vec!["red".to_string()]]),
            serde_json::json!({"answers": {"colour": {"answers": ["red"]}}})
        );
        // Permissions carry the requested profile back with the scope chosen.
        take(
            Protocol::AppServer,
            &mut state,
            &serde_json::json!({"id":5,"method":"item/permissions/requestApproval","params":{"itemId":"p","permissions":{"network":{"enabled":true}},"reason":"fetch docs"}}),
        );
        let ask = &state.asks[2];
        assert_eq!(ask.summary.as_deref(), Some("fetch docs"));
        assert_eq!(
            codex_answer(ask, Some("session"), &[]),
            serde_json::json!({"permissions": {"network": {"enabled": true}}, "scope": "session"})
        );
        assert_eq!(
            codex_answer(ask, Some("decline"), &[]),
            serde_json::json!({"permissions": {}, "scope": "turn"})
        );
        // Requests this side answers itself, and ones it refuses by name.
        let out = take(
            Protocol::AppServer,
            &mut state,
            &serde_json::json!({"id":6,"method":"mcpServer/elicitation/request","params":{"message":"x","mode":"form"}}),
        );
        assert_eq!(
            out,
            vec![Outgoing::Reply {
                id: serde_json::json!(6),
                result: serde_json::json!({"action": "decline"})
            }]
        );
        let out = take(
            Protocol::AppServer,
            &mut state,
            &serde_json::json!({"id":8,"method":"attestation/generate","params":{}}),
        );
        assert!(matches!(&out[0], Outgoing::Refuse { id, .. } if id == &serde_json::json!(8)));
    }

    #[test]
    fn a_codex_error_and_a_failed_turn_are_said_and_fail_the_session() {
        let mut state = WireState::default();
        take(
            Protocol::AppServer,
            &mut state,
            &serde_json::json!({"method":"turn/started","params":{"threadId":"t","turn":{"id":"u"}}}),
        );
        take(
            Protocol::AppServer,
            &mut state,
            &serde_json::json!({"method":"thread/status/changed","params":{"threadId":"t","status":{"type":"active","activeFlags":["waitingOnApproval"]}}}),
        );
        assert_eq!(state.status, "asking");
        take(
            Protocol::AppServer,
            &mut state,
            &serde_json::json!({"method":"error","params":{"error":{"message":"You've hit your usage limit.","codexErrorInfo":"usageLimitExceeded"},"willRetry":false,"threadId":"t","turnId":"u"}}),
        );
        assert_eq!(
            rows(&state),
            vec![(
                "system".to_string(),
                "You've hit your usage limit.".to_string()
            )]
        );
        assert_eq!(state.status, "failed");
        take(
            Protocol::AppServer,
            &mut state,
            &serde_json::json!({"method":"turn/completed","params":{"threadId":"t","turn":{"id":"u","status":"failed","error":{"message":"You've hit your usage limit."}}}}),
        );
        assert_eq!(state.status, "failed");
        assert!(state.turn.is_none());
    }

    #[test]
    fn acp_chunks_gather_into_turns_around_tool_calls_and_the_prompt_reply_ends_the_turn() {
        let mut state = WireState {
            prompt_request: Some(serde_json::json!(9)),
            status: "working",
            ..WireState::default()
        };
        let update = |update: serde_json::Value| serde_json::json!({"method":"session/update","params":{"sessionId":"s","update":update}});
        take(
            Protocol::Acp,
            &mut state,
            &update(
                serde_json::json!({"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"I should read it."}}),
            ),
        );
        take(
            Protocol::Acp,
            &mut state,
            &update(
                serde_json::json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Reading "}}),
            ),
        );
        take(
            Protocol::Acp,
            &mut state,
            &update(
                serde_json::json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"now."}}),
            ),
        );
        take(
            Protocol::Acp,
            &mut state,
            &update(
                serde_json::json!({"sessionUpdate":"tool_call","toolCallId":"k1","title":"ReadFile probe.txt","kind":"read","status":"pending","rawInput":{"file_path":"probe.txt"}}),
            ),
        );
        take(
            Protocol::Acp,
            &mut state,
            &update(
                serde_json::json!({"sessionUpdate":"tool_call_update","toolCallId":"k1","status":"completed","content":[{"type":"content","content":{"type":"text","text":"hello"}}]}),
            ),
        );
        take(
            Protocol::Acp,
            &mut state,
            &update(
                serde_json::json!({"sessionUpdate":"tool_call","toolCallId":"k2","title":"Edit probe.txt","kind":"edit","status":"completed","content":[{"type":"diff","path":"probe.txt","oldText":"hello","newText":"bye"}]}),
            ),
        );
        take(
            Protocol::Acp,
            &mut state,
            &update(
                serde_json::json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"done"}}),
            ),
        );
        take(
            Protocol::Acp,
            &mut state,
            &update(
                serde_json::json!({"sessionUpdate":"available_commands_update","availableCommands":[{"name":"help","description":"Show help"}]}),
            ),
        );
        take(
            Protocol::Acp,
            &mut state,
            &update(
                serde_json::json!({"sessionUpdate":"current_mode_update","currentModeId":"auto_edit"}),
            ),
        );
        take_response(
            Protocol::Acp,
            &mut state,
            &serde_json::json!({"id":9,"result":{"stopReason":"end_turn"}}),
        );
        assert_eq!(
            rows(&state),
            vec![
                ("thinking".to_string(), "I should read it.".to_string()),
                ("assistant".to_string(), "Reading now.".to_string()),
                ("tool".to_string(), "read · ReadFile probe.txt".to_string()),
                ("tool_result".to_string(), "hello".to_string()),
                ("tool".to_string(), "edit · Edit probe.txt".to_string()),
                ("tool_result".to_string(), String::new()),
                ("assistant".to_string(), "done".to_string()),
            ]
        );
        let edit = state.turns[4].turn.tool.as_ref().expect("a call");
        assert_eq!(edit.edits[0].path, "probe.txt");
        assert_eq!(
            edit.edits[0]
                .lines
                .iter()
                .map(|line| line.kind.as_ref())
                .collect::<Vec<_>>(),
            vec!["del", "add"]
        );
        assert_eq!(
            state.commands,
            vec![WireCommand {
                name: "/help".into(),
                about: "Show help".into()
            }]
        );
        assert_eq!(state.mode.as_deref(), Some("auto_edit"));
        assert_eq!(state.status, "idle");
        assert!(state.prompt_request.is_none());
    }

    /// The context meter's two numbers come off the CLI, and only off it.
    ///
    /// The Claude shapes here are the frames measured on 2026-09-21 (a
    /// `result` line carrying `usage` and `modelUsage` at its top level);
    /// Codex's is its app-server schema for 0.155.1. A frame that names no
    /// window keeps 0 — the chip then says the count instead of drawing a
    /// ring over a denominator nobody gave.
    #[test]
    fn a_session_reports_the_context_it_carries_and_never_invents_the_window() {
        let mut state = WireState::default();
        take(
            Protocol::ClaudeStream,
            &mut state,
            &serde_json::json!({"type":"system","subtype":"init","model":"claude-fable-5-1"}),
        );
        take(
            Protocol::ClaudeStream,
            &mut state,
            &serde_json::json!({"type":"result","subtype":"success","is_error":false,
                "usage":{"input_tokens":2,"cache_creation_input_tokens":17628,"cache_read_input_tokens":9000,"output_tokens":4},
                "modelUsage":{"claude-fable-5-1":{"contextWindow":1_000_000,"maxOutputTokens":64000}}}),
        );
        assert_eq!(
            state.usage,
            Some(WireUsage {
                tokens: 26630,
                window: 1_000_000
            }),
            "the last request's whole prompt, in the model's own window"
        );
        // A local command reaches no model: its `modelUsage` is `{}` and the
        // window stays unknown rather than borrowing the last one.
        let mut local = WireState {
            model: Some("claude-fable-5-1".into()),
            ..WireState::default()
        };
        take(
            Protocol::ClaudeStream,
            &mut local,
            &serde_json::json!({"type":"result","subtype":"success","is_error":false,
                "usage":{"input_tokens":1200,"cache_creation_input_tokens":0,"cache_read_input_tokens":0},
                "modelUsage":{}}),
        );
        assert_eq!(
            local.usage,
            Some(WireUsage {
                tokens: 1200,
                window: 0
            })
        );
        // A result that spent nothing says nothing.
        let mut quiet = WireState::default();
        take(
            Protocol::ClaudeStream,
            &mut quiet,
            &serde_json::json!({"type":"result","subtype":"success","is_error":false,
                "usage":{"input_tokens":0,"cache_creation_input_tokens":0,"cache_read_input_tokens":0},
                "modelUsage":{}}),
        );
        assert!(quiet.usage.is_none());
        // Codex says it on its own notification: `last` is the context, and
        // `total` — the thread's whole spend — is not.
        let mut codex = WireState::default();
        take(
            Protocol::AppServer,
            &mut codex,
            &serde_json::json!({"method":"thread/tokenUsage/updated","params":{"threadId":"t1","turnId":"u1",
                "tokenUsage":{"last":{"inputTokens":34000,"cachedInputTokens":30000,"outputTokens":512,"reasoningOutputTokens":0,"totalTokens":34512},
                    "total":{"inputTokens":900000,"cachedInputTokens":0,"outputTokens":9000,"reasoningOutputTokens":0,"totalTokens":909000},
                    "modelContextWindow":272_000}}}),
        );
        assert_eq!(
            codex.usage,
            Some(WireUsage {
                tokens: 34512,
                window: 272_000
            })
        );
        // A new reading is settled news: the page hears it even when the turn
        // said nothing else.
        let before = codex.mark();
        take(
            Protocol::AppServer,
            &mut codex,
            &serde_json::json!({"method":"thread/tokenUsage/updated","params":{"threadId":"t1","turnId":"u2",
                "tokenUsage":{"last":{"inputTokens":40000,"cachedInputTokens":0,"outputTokens":0,"reasoningOutputTokens":0,"totalTokens":40000},
                    "total":{"inputTokens":0,"cachedInputTokens":0,"outputTokens":0,"reasoningOutputTokens":0,"totalTokens":0},
                    "modelContextWindow":null}}}),
        );
        assert!(!codex.mark().settled_as(&before));
        assert_eq!(
            codex.usage,
            Some(WireUsage {
                tokens: 40000,
                window: 0
            }),
            "a null window is unknown, not the one said a turn ago"
        );
    }

    #[test]
    fn an_acp_permission_request_offers_the_agents_own_options_and_the_answer_names_one() {
        let mut state = WireState::default();
        let out = take(
            Protocol::Acp,
            &mut state,
            &serde_json::json!({"id":"req-1","method":"session/request_permission","params":{"sessionId":"s","toolCall":{"toolCallId":"k3","title":"Shell: rm -rf build","kind":"execute","rawInput":{"command":"rm -rf build"}},"options":[{"optionId":"proceed_once","name":"Allow once","kind":"allow_once"},{"optionId":"proceed_always","name":"Always allow","kind":"allow_always"},{"optionId":"cancel","name":"No","kind":"reject_once"}]}}),
        );
        assert!(out.is_empty());
        let ask = &state.asks[0];
        assert_eq!(
            (ask.kind, ask.tool.as_str(), ask.summary.as_deref()),
            ("approval", "execute", Some("Shell: rm -rf build"))
        );
        assert_eq!(
            ask.options[1],
            WireOption {
                id: "proceed_always".into(),
                kind: "allow_always".into(),
                label: Some("Always allow".into())
            }
        );
        assert_eq!(
            acp_answer(Some("proceed_once")),
            serde_json::json!({"outcome": {"outcome": "selected", "optionId": "proceed_once"}})
        );
        assert_eq!(
            acp_answer(None),
            serde_json::json!({"outcome": {"outcome": "cancelled"}})
        );
        let out = take(
            Protocol::Acp,
            &mut state,
            &serde_json::json!({"id":"req-2","method":"fs/read_text_file","params":{"path":"/x"}}),
        );
        assert!(matches!(&out[0], Outgoing::Refuse { .. }));
    }

    #[test]
    fn an_acp_session_hands_over_its_models_and_modes() {
        let mut state = WireState::default();
        acp_session_opened(
            &mut state,
            &serde_json::json!({"sessionId":"s1","models":{"currentModelId":"gemini-3.8-flash","availableModels":[{"modelId":"gemini-3.8-flash","name":"Gemini 3.8 Flash"},{"modelId":"gemini-3.8-pro","name":"Gemini 3.8 Pro"}]},"modes":{"currentModeId":"default","availableModes":[{"id":"default","name":"Default"},{"id":"auto_edit","name":"Auto edit"},{"id":"yolo","name":"YOLO"}]}}),
        );
        assert_eq!(state.thread.as_deref(), Some("s1"));
        assert_eq!(state.model.as_deref(), Some("gemini-3.8-flash"));
        assert_eq!(state.models.len(), 2);
        assert_eq!(state.models[1].display_name, "Gemini 3.8 Pro");
        assert_eq!(
            state
                .modes
                .iter()
                .map(|mode| mode.id.as_str())
                .collect::<Vec<_>>(),
            vec!["default", "auto_edit", "yolo"]
        );
    }

    #[test]
    fn the_log_reads_on_from_a_seq_and_says_when_the_front_was_dropped() {
        let mut state = WireState::default();
        for n in 0..(TURN_CAP + 5) {
            state.say("assistant", format!("turn {n}"));
        }
        assert_eq!(state.turns.len(), TURN_CAP);
        let (turns, next, skipped) = state.log_from(0);
        assert!(skipped, "the front was dropped");
        assert_eq!(turns.len(), TURN_CAP);
        assert_eq!(next, (TURN_CAP + 5) as u64);
        let (later, next_again, skipped) = state.log_from(next - 2);
        assert!(!skipped);
        assert_eq!(later.len(), 2);
        assert_eq!(next_again, next);
        let (none, _, _) = state.log_from(next);
        assert!(none.is_empty());
    }

    fn claude(state: &mut WireState, message: serde_json::Value) -> Vec<Outgoing> {
        take(Protocol::ClaudeStream, state, &message)
    }

    /// A tool's screenshot comes down the stream once: the session keeps it
    /// under its own key (`wire:<n>`) for the page to fetch, the turn carries
    /// only that key, and the oldest go past the cap (t-6323 A8).
    #[test]
    fn a_tools_image_is_kept_by_the_session_under_its_own_key() {
        let mut state = WireState::default();
        let shot = |n: usize| serde_json::json!({"type":"user","message":{"role":"user","content":[{"tool_use_id":format!("t{n}"),"type":"tool_result","content":[{"type":"image","source":{"type":"base64","media_type":"image/png","data":format!("{n}").repeat(300)}}]}]},"session_id":"s1"});
        claude(&mut state, shot(1));
        let turn = &state.turns.last().expect("a turn").turn;
        assert_eq!(turn.role, "tool_result");
        assert_eq!(turn.images[0].at, "wire:1");
        assert!(
            serde_json::to_string(turn).unwrap().len() < 400,
            "the payload stays off the turn"
        );
        assert_eq!(
            state
                .images
                .back()
                .map(|(key, payload)| (*key, payload.len())),
            Some((1, 300))
        );
        for n in 2..=WIRE_IMAGE_CAP + 1 {
            claude(&mut state, shot(n % 10));
        }
        assert_eq!(state.images.len(), WIRE_IMAGE_CAP);
        assert!(
            state.images.iter().all(|(key, _)| *key != 1),
            "the oldest went past the cap"
        );
        // A key the session kept hands its payload back; one pushed out, or
        // a file place in a session that continues no pane, hands nothing.
        let newest = format!("wire:{}", state.image_seq);
        assert!(matches!(state.image(&newest), Ok(WireImage::Held(_))));
        assert!(state.image("wire:1").is_err());
        assert!(state.image("120:44").is_err());
        // A session that continues a pane finds its history's pictures in
        // that pane's transcript.
        state.history = Some(std::path::PathBuf::from("/tmp/pane.jsonl"));
        assert_eq!(
            state.image("120:44"),
            Ok(WireImage::InFile(std::path::PathBuf::from(
                "/tmp/pane.jsonl"
            )))
        );
    }

    /// Claude Code's helper frames, in the shapes a live `-p` stream sent
    /// them (2.1.280, 2026-09-23): a local agent is kept from its
    /// `task_started` — under the Agent call that spawned it — through its
    /// `task_progress` (tokens, tools, and its latest step: the frame's own
    /// words where they differ from the description, else the tool it last
    /// used; a summary once it gives one) to its end, which `task_updated`
    /// or `task_notification` says. A background shell is no helper, and a
    /// roll call that no longer lists a background helper ends it.
    #[test]
    fn claude_keeps_a_helper_from_its_start_to_its_end_under_the_call_that_spawned_it() {
        let mut state = WireState::default();
        let started = |task: &str, call: &str, background: bool| serde_json::json!({"type":"system","subtype":"task_started","task_id":task,"tool_use_id":call,"description":"count md files","subagent_type":"general-purpose","is_backgrounded":background,"task_type":"local_agent","session_id":"s1"});
        claude(&mut state, started("a1", "toolu_1", true));
        claude(
            &mut state,
            serde_json::json!({"type":"system","subtype":"task_started","task_id":"b1","tool_use_id":"toolu_2","description":"npm test","task_type":"local_bash","session_id":"s1"}),
        );
        assert_eq!(state.tasks.len(), 1, "a background shell is no helper");
        let task = &state.tasks[0];
        assert_eq!(
            (task.task.as_str(), task.call.as_deref()),
            ("a1", Some("toolu_1"))
        );
        assert_eq!(task.description, "count md files");
        assert!(task.started_ms > 0);
        let started_ms = task.started_ms;
        let moved = state.mark();
        claude(
            &mut state,
            serde_json::json!({"type":"system","subtype":"task_progress","task_id":"a1","tool_use_id":"toolu_1","description":"Running Count .md files","usage":{"total_tokens":12842,"tool_uses":1,"duration_ms":5522},"last_tool_name":"Bash","summary":null,"session_id":"s1"}),
        );
        let task = &state.tasks[0];
        assert_eq!((task.tokens, task.tools), (12842, 1));
        assert_eq!(task.step.as_deref(), Some("Running Count .md files"));
        assert_eq!(task.started_ms, started_ms, "progress keeps the clock");
        assert!(
            !state.mark().settled_as(&moved),
            "a helper's progress is news"
        );
        claude(
            &mut state,
            serde_json::json!({"type":"system","subtype":"task_progress","task_id":"a1","description":"count md files","usage":{"total_tokens":13000,"tool_uses":2,"duration_ms":6000},"last_tool_name":"Glob","session_id":"s1"}),
        );
        assert_eq!(state.tasks[0].step.as_deref(), Some("Glob"));
        claude(
            &mut state,
            serde_json::json!({"type":"system","subtype":"task_progress","task_id":"a1","description":"count md files","usage":{"total_tokens":13100,"tool_uses":2,"duration_ms":6100},"last_tool_name":"Glob","summary":"Counting the files","session_id":"s1"}),
        );
        assert_eq!(
            state.tasks[0].summary.as_deref(),
            Some("Counting the files")
        );
        let log = serde_json::to_value(&state.tasks).unwrap();
        assert_eq!(log[0]["call"], "toolu_1");
        assert!(
            log[0].get("backgrounded").is_none(),
            "provenance stays off the wire"
        );
        claude(
            &mut state,
            serde_json::json!({"type":"system","subtype":"task_updated","task_id":"a1","patch":{"status":"completed","end_time":1},"session_id":"s1"}),
        );
        assert!(state.tasks.is_empty(), "an end in the patch ends it");
        claude(&mut state, started("a2", "toolu_3", false));
        claude(
            &mut state,
            serde_json::json!({"type":"system","subtype":"task_notification","task_id":"a2","tool_use_id":"toolu_3","status":"completed","summary":"**2**","session_id":"s1"}),
        );
        assert!(state.tasks.is_empty(), "the notification ends it");
        claude(&mut state, started("a3", "toolu_4", true));
        claude(&mut state, started("a4", "toolu_5", false));
        claude(
            &mut state,
            serde_json::json!({"type":"system","subtype":"background_tasks_changed","tasks":[],"session_id":"s1"}),
        );
        let left: Vec<&str> = state.tasks.iter().map(|task| task.task.as_str()).collect();
        assert_eq!(
            left,
            ["a4"],
            "an unlisted background helper ends; a foreground one stays"
        );
    }

    /// Claude Code's lines (2.1.272, read off this machine 2026-09-16): the
    /// announcement fills the head, the deltas stream as live text, the
    /// closing `assistant`/`user` lines become the transcript's turns and
    /// clear the live text, a subagent's lines are not this conversation,
    /// and `result` ends the turn.
    #[test]
    fn claude_lines_stream_live_text_and_close_into_turns_through_the_transcript_reader() {
        let mut state = WireState::default();
        claude(
            &mut state,
            serde_json::json!({"type":"system","subtype":"init","cwd":"/w","session_id":"s1","tools":["Bash"],"model":"claude-fable-5-1","permissionMode":"default","slash_commands":["help","commit"],"claude_code_version":"2.1.272","uuid":"u0"}),
        );
        assert_eq!(state.thread.as_deref(), Some("s1"));
        assert_eq!(state.model.as_deref(), Some("claude-fable-5-1"));
        assert_eq!(state.mode.as_deref(), Some("default"));
        assert_eq!(state.version.as_deref(), Some("2.1.272"));
        assert_eq!(
            state
                .commands
                .iter()
                .map(|c| c.name.as_str())
                .collect::<Vec<_>>(),
            vec!["/help", "/commit"]
        );
        claude(
            &mut state,
            serde_json::json!({"type":"stream_event","event":{"type":"message_start","message":{"model":"claude-fable-5-1","id":"m1","type":"message","role":"assistant","content":[]}},"session_id":"s1","parent_tool_use_id":null,"uuid":"u1"}),
        );
        assert_eq!(state.status, "working");
        claude(
            &mut state,
            serde_json::json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"Look."}},"session_id":"s1","parent_tool_use_id":null}),
        );
        claude(
            &mut state,
            serde_json::json!({"type":"stream_event","event":{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"do"}},"session_id":"s1","parent_tool_use_id":null}),
        );
        claude(
            &mut state,
            serde_json::json!({"type":"stream_event","event":{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"ne"}},"session_id":"s1","parent_tool_use_id":null}),
        );
        claude(
            &mut state,
            serde_json::json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"co"}},"session_id":"s1","parent_tool_use_id":null}),
        );
        assert_eq!(
            state.live,
            vec![
                WireLive {
                    role: "thinking",
                    text: "Look.".into(),
                    done: false,
                },
                WireLive {
                    role: "assistant",
                    text: "done".into(),
                    done: false,
                },
            ]
        );
        assert!(rows(&state).is_empty(), "nothing closed yet");
        // A subagent's line (Task) is not this conversation.
        claude(
            &mut state,
            serde_json::json!({"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"inner"}]},"parent_tool_use_id":"toolu_9","session_id":"s1"}),
        );
        assert!(rows(&state).is_empty());
        claude(
            &mut state,
            serde_json::json!({"type":"assistant","message":{"model":"claude-fable-5-1","id":"m1","type":"message","role":"assistant","content":[{"type":"thinking","thinking":"Look.","signature":"x"},{"type":"text","text":"done"},{"type":"tool_use","id":"toolu_1","name":"Bash","input":{"command":"printf hello > probe.txt","description":"Write hello"}}]},"parent_tool_use_id":null,"session_id":"s1","uuid":"u2","timestamp":"2026-09-15T19:46:01.586Z"}),
        );
        assert!(state.live.is_empty(), "the close clears the live text");
        assert_eq!(
            rows(&state),
            vec![
                ("thinking".to_string(), "Look.".to_string()),
                ("assistant".to_string(), "done".to_string()),
                (
                    "tool".to_string(),
                    "Bash · printf hello > probe.txt".to_string()
                ),
            ]
        );
        let call = state.turns[2].turn.tool.as_ref().expect("a call");
        assert_eq!(
            (call.call_id.as_str(), call.name.as_str()),
            ("toolu_1", "Bash")
        );
        assert_eq!(state.turns[2].turn.at_ms, Some(1_789_501_561_586));
        claude(
            &mut state,
            serde_json::json!({"type":"user","message":{"role":"user","content":[{"tool_use_id":"toolu_1","type":"tool_result","content":"(Bash completed with no output)","is_error":false}]},"parent_tool_use_id":null,"session_id":"s1","uuid":"u3","timestamp":"2026-09-15T19:46:01.758Z","tool_use_result":{"stdout":"","stderr":"","interrupted":false}}),
        );
        let result = state.turns[3].turn.tool.as_ref().expect("a result");
        assert_eq!(state.turns[3].turn.role, "tool_result");
        assert_eq!(result.call_id, "toolu_1");
        assert!(!result.is_error);
        claude(
            &mut state,
            serde_json::json!({"duration_api_ms":15542,"stop_reason":"end_turn","session_id":"s1","total_cost_usd":0.76,"type":"result","subtype":"success","is_error":false,"duration_ms":16000,"num_turns":2,"result":"done"}),
        );
        assert_eq!(state.status, "idle");
        assert_eq!(
            rows(&state).len(),
            4,
            "the result's text is the answer already said"
        );
        claude(
            &mut state,
            serde_json::json!({"type":"system","subtype":"status","status":null,"permissionMode":"acceptEdits","session_id":"s1"}),
        );
        assert_eq!(state.mode.as_deref(), Some("acceptEdits"));
        claude(
            &mut state,
            serde_json::json!({"type":"result","subtype":"error_during_execution","is_error":true,"result":"Rate limited","session_id":"s1"}),
        );
        assert_eq!(state.status, "failed");
        assert_eq!(
            rows(&state).last().cloned(),
            Some(("system".to_string(), "Rate limited".to_string()))
        );
    }

    /// `control_request can_use_tool` is the card's question, worded by the
    /// pane view's own reader; the answers are `control_response`s in the
    /// CLI's shape — an allow repeats the input, an allow for the session
    /// carries the CLI's own rule suggestions, a denial is a sentence.
    #[test]
    fn a_claude_permission_question_is_the_cards_ask_and_its_answers_are_control_responses() {
        let mut state = WireState::default();
        state.stream("assistant", "Running it.");
        let suggestions = serde_json::json!([{"type":"addRules","rules":[{"toolName":"Bash","ruleContent":"printf hello *"}],"behavior":"allow","destination":"localSettings"}]);
        let input =
            serde_json::json!({"command":"printf hello > probe.txt","description":"Write hello"});
        let out = claude(
            &mut state,
            serde_json::json!({"type":"control_request","request_id":"cd58","request":{"subtype":"can_use_tool","tool_name":"Bash","display_name":"Bash","input":input,"description":"Write hello","permission_suggestions":suggestions,"blocked_path":"/w/probe.txt","tool_use_id":"toolu_1"}}),
        );
        assert!(out.is_empty());
        assert_eq!(state.status, "asking");
        assert_eq!(
            rows(&state),
            vec![("assistant".to_string(), "Running it.".to_string())],
            "the live words close before the question stands"
        );
        let ask = state.asks[0].clone();
        assert_eq!(
            (ask.kind, ask.tool.as_str(), ask.summary.as_deref()),
            ("approval", "Bash", Some("printf hello > probe.txt"))
        );
        assert_eq!(
            ask.options
                .iter()
                .map(|option| (option.id.as_str(), option.kind.as_str()))
                .collect::<Vec<_>>(),
            vec![
                ("allow", "allow_once"),
                ("allow_always", "allow_always"),
                ("deny", "reject_once")
            ]
        );
        assert_eq!(
            claude_answer(&ask, Some("allow"), &[], None),
            serde_json::json!({"behavior":"allow","updatedInput":input})
        );
        assert_eq!(
            claude_answer(&ask, Some("allow_always"), &[], None),
            serde_json::json!({"behavior":"allow","updatedInput":input,"updatedPermissions":suggestions})
        );
        assert_eq!(
            claude_answer(&ask, Some("deny"), &[], None)["behavior"],
            "deny"
        );
        assert_eq!(claude_answer(&ask, None, &[], None)["behavior"], "deny");
        assert_eq!(
            reply_line(
                Protocol::ClaudeStream,
                &ask.id,
                serde_json::json!({"behavior":"allow"})
            ),
            serde_json::json!({"type":"control_response","response":{"subtype":"success","request_id":"cd58","response":{"behavior":"allow"}}})
        );
        // An edit's question carries its diff; no suggestions, no "always".
        let mut state = WireState::default();
        claude(
            &mut state,
            serde_json::json!({"type":"control_request","request_id":"e1","request":{"subtype":"can_use_tool","tool_name":"Edit","input":{"file_path":"/w/a.rs","old_string":"fn a() {}","new_string":"fn b() {}"},"permission_suggestions":[]}}),
        );
        let ask = &state.asks[0];
        assert_eq!(ask.tool, "Edit");
        assert_eq!(ask.edits.len(), 1);
        assert_eq!(ask.edits[0].path, "/w/a.rs");
        assert_eq!(ask.options.len(), 2);
        // A control request this window has no answer for is refused in the
        // CLI's error shape.
        let out = claude(
            &mut state,
            serde_json::json!({"type":"control_request","request_id":"h1","request":{"subtype":"hook_callback","callback_id":"c"}}),
        );
        assert_eq!(out.len(), 1);
        let Outgoing::Refuse { id, message } = &out[0] else {
            panic!("a refusal");
        };
        assert_eq!(id, &serde_json::json!("h1"));
        assert!(message.contains("hook_callback"));
        assert_eq!(
            refuse_line(Protocol::ClaudeStream, id, message),
            serde_json::json!({"type":"control_response","response":{"subtype":"error","request_id":"h1","error":message}})
        );
    }

    /// The plan permission (`ExitPlanMode`, the extension's "Claude's Plan"):
    /// the plan rides the ask so the card can preview it, and the refusal
    /// carries the person's own words — which is what Claude Code shows the
    /// model as its reason. The plan is the CATALOG's fact: a session whose
    /// agent names no plan tool reads the same request as an ordinary
    /// approval.
    #[test]
    fn a_plan_permission_carries_its_plan_and_the_refusal_carries_the_words() {
        let plan = "## Plan\n1. read\n2. write";
        let request = serde_json::json!({
            "type": "control_request",
            "request_id": "p1",
            "request": {
                "subtype": "can_use_tool",
                "tool_name": "ExitPlanMode",
                "input": { "plan": plan },
            },
        });
        let mut state = WireState {
            plan_tool: zerocode_core::agent::agent_voice("claude").plan_tool,
            ..WireState::default()
        };
        assert_eq!(state.plan_tool, Some("ExitPlanMode"));
        claude(&mut state, request.clone());
        let ask = state.asks[0].clone();
        assert_eq!((ask.kind, ask.tool.as_str()), ("approval", "ExitPlanMode"));
        assert_eq!(ask.plan.as_deref(), Some(plan));
        // The refusal is the plan's feedback road: given words, they travel;
        // given none, the window's own sentence still stands.
        assert_eq!(
            claude_answer(&ask, Some("deny"), &[], Some("drop step 2")),
            serde_json::json!({ "behavior": "deny", "message": "drop step 2" })
        );
        assert_eq!(
            claude_answer(&ask, Some("deny"), &[], Some("   "))["message"],
            "The person declined this tool call in the ZeroCode window.",
            "blank feedback is no feedback"
        );
        assert_eq!(
            claude_answer(&ask, Some("allow"), &[], Some("ignored"))["behavior"],
            "allow",
            "the words ride a refusal, not an approval"
        );
        // An agent the catalog gives no plan tool asks an ordinary approval.
        let mut silent = WireState::default();
        claude(&mut silent, request);
        assert_eq!(silent.asks[0].plan, None);
    }

    /// `AskUserQuestion` comes through permission too: its questions stand as
    /// the question card, and the answers ride the tool's input keyed by the
    /// question's own text with the option's label, as the CLI's dialog
    /// answers it (`updatedInput.answers`).
    #[test]
    fn a_claude_ask_user_question_is_a_question_ask_answered_on_the_input() {
        let mut state = WireState::default();
        let input = serde_json::json!({"questions":[{"question":"Which one?","header":"Pick","options":[{"label":"A","description":"a"},{"label":"B","description":"b"}],"multiSelect":false}]});
        claude(
            &mut state,
            serde_json::json!({"type":"control_request","request_id":"q1","request":{"subtype":"can_use_tool","tool_name":"AskUserQuestion","input":input}}),
        );
        let ask = state.asks[0].clone();
        assert_eq!(
            (ask.kind, ask.tool.as_str()),
            ("question", "AskUserQuestion")
        );
        assert_eq!(ask.questions.len(), 1);
        assert_eq!(
            (
                ask.questions[0].id.as_str(),
                ask.questions[0].header.as_str(),
                ask.questions[0].options.len(),
                ask.questions[0].other
            ),
            ("Which one?", "Pick", 2, true)
        );
        let mut answered = input.clone();
        answered["answers"] = serde_json::json!({"Which one?":"A"});
        assert_eq!(
            claude_answer(&ask, None, &[vec!["A".to_string()]], None),
            serde_json::json!({"behavior":"allow","updatedInput":answered})
        );
        assert_eq!(claude_answer(&ask, None, &[], None)["behavior"], "deny");
    }

    /// Which wires put words into a running turn (t-86909): the two whose
    /// protocol has a way — Codex's `turn/steer` and Claude Code's mid-turn
    /// user line — and not ACP, which only prompts and cancels. The Codex
    /// request names the turn it is aimed at (`expectedTurnId`, required by
    /// the schema `codex app-server generate-json-schema` prints), so a steer
    /// for a turn that ended fails instead of opening a new one.
    #[test]
    fn a_wire_steers_only_where_its_protocol_has_a_way() {
        assert!(Protocol::AppServer.steers());
        assert!(Protocol::ClaudeStream.steers());
        assert!(!Protocol::Acp.steers());
        assert_eq!(
            request_line(
                Protocol::AppServer,
                9,
                "turn/steer",
                steer_params("th-1", "tu-4", "추가 지시")
            ),
            serde_json::json!({"jsonrpc":"2.0","id":9,"method":"turn/steer","params":{
                "threadId":"th-1","expectedTurnId":"tu-4","input":[{"type":"text","text":"추가 지시"}]}})
        );
    }

    /// What a wire's failed steer becomes for the page (t-86909 r2). Codex refuses a steer in
    /// four ways and all four are the one word the page has a sentence for — the English text of
    /// "cannot steer a review turn" and "cannot steer a compact turn" reached the person as it
    /// was; an answer that never came is the word for "the words may have gone in" (the page keeps
    /// the row and sends it no second time); anything else keeps its own words.
    #[test]
    fn a_wires_failed_steer_is_the_pages_word() {
        use zerocode_core::agent::turn_refusal::{DENIED, UNKNOWN};
        for said in [
            "turn/steer: no active turn to steer",
            "turn/steer: expected active turn id `tu-4` but found `tu-5`",
            "turn/steer: cannot steer a review turn",
            "turn/steer: cannot steer a compact turn",
        ] {
            assert_eq!(
                steer_word(Asked::Refused(said.to_string())),
                DENIED,
                "{said}"
            );
        }
        assert_eq!(
            steer_word(Asked::NoAnswer("turn/steer: no answer in 30 s".to_string())),
            UNKNOWN
        );
        assert_eq!(
            steer_word(Asked::NotSent("broken pipe".to_string())),
            "broken pipe"
        );
        assert_eq!(
            steer_word(Asked::Refused("turn/steer: out of credit".to_string())),
            "turn/steer: out of credit"
        );
    }

    /// What a wire's failed `turn/start` becomes for the page (t-86909 r3, P2-2). The words of a
    /// queued message went out for a turn that never answered within the wait: they may have
    /// started it. That is the word the page keeps the row under, marked, and sends no second
    /// time — `steer` had it since r2, `send` put the message back to be sent again. A request
    /// that never left, or one the agent refused, took nothing and keeps its own words.
    #[test]
    fn a_wires_turn_start_that_gets_no_answer_is_the_unknown_word() {
        use zerocode_core::agent::turn_refusal::UNKNOWN;
        assert_eq!(
            start_word(Asked::NoAnswer("turn/start: no answer in 30 s".to_string())),
            UNKNOWN
        );
        assert_eq!(
            start_word(Asked::NotSent("broken pipe".to_string())),
            "broken pipe"
        );
        assert_eq!(
            start_word(Asked::Refused("turn/start: out of credit".to_string())),
            "turn/start: out of credit"
        );
    }

    /// Our own requests and their answers wear each protocol's shape: JSON-RPC
    /// for Codex and ACP, `control_request`/`control_response` with the id as
    /// a string for Claude Code — and the answer comes back in one shape.
    #[test]
    fn our_requests_and_their_answers_wear_each_protocols_shape() {
        assert_eq!(
            request_line(
                Protocol::ClaudeStream,
                3,
                "set_permission_mode",
                serde_json::json!({"mode":"acceptEdits"})
            ),
            serde_json::json!({"type":"control_request","request_id":"3","request":{"subtype":"set_permission_mode","mode":"acceptEdits"}})
        );
        assert_eq!(
            request_line(
                Protocol::AppServer,
                3,
                "turn/start",
                serde_json::json!({"a":1})
            ),
            serde_json::json!({"jsonrpc":"2.0","id":3,"method":"turn/start","params":{"a":1}})
        );
        assert_eq!(
            response_of(
                Protocol::ClaudeStream,
                &serde_json::json!({"type":"control_response","response":{"subtype":"success","request_id":"3","response":{"mode":"acceptEdits"}}})
            ),
            Some((3, serde_json::json!({"result":{"mode":"acceptEdits"}})))
        );
        assert_eq!(
            response_of(
                Protocol::ClaudeStream,
                &serde_json::json!({"type":"control_response","response":{"subtype":"error","request_id":"4","error":"nope"}})
            ),
            Some((4, serde_json::json!({"error":{"message":"nope"}})))
        );
        assert_eq!(
            response_of(
                Protocol::ClaudeStream,
                &serde_json::json!({"type":"assistant","message":{}})
            ),
            None
        );
        let answer = serde_json::json!({"id":9,"result":{"stopReason":"end_turn"}});
        assert_eq!(
            response_of(Protocol::Acp, &answer),
            Some((9, answer.clone()))
        );
        assert_eq!(
            response_of(
                Protocol::Acp,
                &serde_json::json!({"id":9,"method":"session/request_permission"})
            ),
            None
        );
        for (name, protocol) in PROTOCOL_NAMES {
            assert_eq!(Protocol::named(name), Some(protocol));
            assert_eq!(protocol.name(), name);
        }
        assert!(!Protocol::ClaudeStream.json_rpc() && Protocol::Acp.json_rpc());
    }

    /// Codex's deltas are the live text until their item closes; a close
    /// with no text of its own takes the streamed words; the turn's end
    /// clears whatever was left.
    #[test]
    fn codex_deltas_are_live_until_their_item_closes() {
        let mut state = WireState::default();
        let codex = |state: &mut WireState, message: serde_json::Value| {
            take(Protocol::AppServer, state, &message)
        };
        codex(
            &mut state,
            serde_json::json!({"method":"item/started","params":{"item":{"type":"agentMessage","id":"m1","text":""}}}),
        );
        codex(
            &mut state,
            serde_json::json!({"method":"item/agentMessage/delta","params":{"itemId":"m1","delta":"Hel"}}),
        );
        codex(
            &mut state,
            serde_json::json!({"method":"item/agentMessage/delta","params":{"itemId":"m1","delta":"lo"}}),
        );
        codex(
            &mut state,
            serde_json::json!({"method":"item/reasoning/textDelta","params":{"itemId":"r1","delta":"hm"}}),
        );
        assert_eq!(
            state.live,
            vec![
                WireLive {
                    role: "assistant",
                    text: "Hello".into(),
                    done: false,
                },
                WireLive {
                    role: "thinking",
                    text: "hm".into(),
                    done: false,
                }
            ]
        );
        codex(
            &mut state,
            serde_json::json!({"method":"item/completed","params":{"item":{"type":"reasoning","id":"r1","summary":[],"content":[]}}}),
        );
        assert_eq!(
            rows(&state),
            vec![("thinking".to_string(), "hm".to_string())]
        );
        assert_eq!(state.live.len(), 1);
        codex(
            &mut state,
            serde_json::json!({"method":"item/completed","params":{"item":{"type":"agentMessage","id":"m1","text":""}}}),
        );
        assert_eq!(
            rows(&state)[1],
            ("assistant".to_string(), "Hello".to_string())
        );
        assert!(state.live.is_empty());
        codex(
            &mut state,
            serde_json::json!({"method":"item/agentMessage/delta","params":{"itemId":"m2","delta":"left over"}}),
        );
        codex(
            &mut state,
            serde_json::json!({"method":"turn/completed","params":{"turn":{"id":"u1","status":"completed"}}}),
        );
        assert!(state.live.is_empty());
        assert_eq!(state.status, "idle");
    }

    /// The mark the reader compares: turns, status, questions and the head's
    /// words settle it; deltas only move its live part.
    #[test]
    fn a_mark_settles_on_turns_status_and_questions_and_moves_live_on_deltas() {
        let mut state = WireState::default();
        let quiet = state.mark();
        state.stream("assistant", "x");
        let streaming = state.mark();
        assert!(quiet.settled_as(&streaming));
        assert_ne!(quiet.live, streaming.live);
        state.stream("assistant", "y");
        assert_ne!(streaming.live, state.mark().live);
        state.flush_live();
        let closed = state.mark();
        assert!(!streaming.settled_as(&closed));
        state.status = "asking";
        assert!(!closed.settled_as(&state.mark()));
        let asking = state.mark();
        state.mode = Some("acceptEdits".into());
        assert!(!asking.settled_as(&state.mark()));
    }

    /// A continued conversation rides the road's own resume flag with a
    /// validated id; a road without one refuses, as does a bad id.
    #[test]
    fn a_wire_continues_a_conversation_by_its_roads_own_flag() {
        let claude = zerocode_core::agent::wire_road("claude").expect("claude wire");
        let fresh = wire_argv("claude", &claude, None).expect("fresh");
        assert_eq!(
            fresh,
            claude
                .args
                .iter()
                .map(|a| (*a).to_string())
                .collect::<Vec<_>>()
        );
        let continued = wire_argv(
            "claude",
            &claude,
            Some("8504a820-e857-4b23-86b0-eddb49cafcd2"),
        )
        .expect("resume");
        assert_eq!(
            &continued[continued.len() - 2..],
            &[
                "--resume".to_string(),
                "8504a820-e857-4b23-86b0-eddb49cafcd2".to_string()
            ]
        );
        assert!(wire_argv("claude", &claude, Some("--continue")).is_err());
        let codex = zerocode_core::agent::wire_road("codex").expect("codex wire");
        assert!(wire_argv("codex", &codex, Some("thread-1")).is_err());
        assert_eq!(
            wire_argv("codex", &codex, None).expect("fresh"),
            vec!["app-server".to_string()]
        );
    }

    /// The modes Claude Code takes are read off its own `--help`, where clap
    /// wraps the choice list over lines.
    #[test]
    fn help_choices_reads_a_wrapped_clap_choice_list() {
        let lines: Vec<String> = [
            "  --permission-mode <mode>          Permission mode to use for the session",
            "                                    (choices: \"acceptEdits\", \"auto\",",
            "                                    \"bypassPermissions\", \"manual\",",
            "                                    \"dontAsk\", \"plan\")",
            "  --permission-prompts <target>     Who answers permission prompts with",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        assert_eq!(
            help_choices(&lines, "--permission-mode"),
            vec![
                "acceptEdits",
                "auto",
                "bypassPermissions",
                "manual",
                "dontAsk",
                "plan"
            ]
        );
        assert!(help_choices(&lines, "--permission-prompts").is_empty());
        assert!(help_choices(&lines, "--model").is_empty());
    }

    /// The hand-over's log line is a receipt with the leaving's duration or a
    /// refusal with its reason, in the resume line's vocabulary.
    #[test]
    fn a_hand_over_logs_its_receipt_or_its_refusal() {
        let took = Ok(std::time::Duration::from_millis(340));
        assert_eq!(
            hand_over_line(2, "claude", Some("b7695d1e-1846-43f6"), 7, &took),
            "term 2 handed claude b7695d1e to wire 7: the screen left in 340ms"
        );
        let kept = Err("the pane's CLI kept its screen 8s after `/exit`".to_string());
        assert_eq!(
            hand_over_line(2, "claude", None, 7, &kept),
            "term 2 kept claude  on its screen, wire 7 stopped: the pane's CLI kept its screen 8s after `/exit`"
        );
    }

    /// A wire refused before it stood leaves the same kind of line: until
    /// 2026-09-21 these refusals reached only a toast, and a window log with
    /// twenty-two Claude panes and no hand-over line could not say why the
    /// conversation never streamed.
    #[test]
    fn a_wire_refused_before_it_stands_logs_the_refusal_too() {
        assert_eq!(
            refusal_line(
                4,
                "claude",
                Some("b7695d1e-1846-43f6"),
                "a worker's pane stays a pane"
            ),
            "term 4 kept claude b7695d1e on its screen, no wire started: a worker's pane stays a pane"
        );
    }

    /// A stand-in for a wire's CLI (152): it answers the handshake's `--help`
    /// and `--version` probes as Claude Code does, then runs `body` with the
    /// folder it was written to as `$HERE`.
    #[cfg(unix)]
    pub(crate) fn fake_wire_cli(body: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        use std::os::unix::fs::PermissionsExt as _;
        let here = tempfile::tempdir().expect("a folder for the stand-in CLI");
        let cli = here.path().join("claude");
        std::fs::write(
            &cli,
            format!(
                "#!/bin/sh\ncase \"$1\" in\n  --help) echo '  --permission-mode <mode>  (choices: \"default\", \"plan\")'; exit 0;;\n  --version) echo '9.9.9 (Claude Code)'; exit 0;;\nesac\nHERE='{}'\n{body}\n",
                here.path().display()
            ),
        )
        .expect("the stand-in CLI");
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755))
            .expect("the stand-in CLI runs");
        (here, cli)
    }

    #[cfg(unix)]
    pub(crate) fn quiet_news() -> WireNews {
        WireNews {
            changed: Box::new(|_| {}),
            acted: Box::new(|_, _| {}),
        }
    }

    /// What `ps` says of `pid` now: its state letters (`Z` for a zombie), or
    /// `None` once no process has that id.
    #[cfg(unix)]
    fn process_state(pid: u32) -> Option<String> {
        let out = crate::proc::quiet_command("ps")
            .args(["-o", "stat=", "-p", &pid.to_string()])
            .output()
            .expect("ps runs");
        let state = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (!state.is_empty()).then_some(state)
    }

    #[cfg(unix)]
    fn runs(pid: u32) -> bool {
        process_state(pid).is_some_and(|state| !state.starts_with('Z'))
    }

    /// A stopped wire ends every process its CLI started, not the CLI alone
    /// (152). Claude Code starts an MCP server for each one configured; one
    /// that does not end when its parent's pipe closes outlived
    /// `Child::kill` of the CLI — and the CLI stood in the window's own
    /// process group, where no group signal could reach it without reaching
    /// the window. The stand-in leaves a grandchild whose input is not the
    /// CLI's pipe, so only the wire's own group ending takes it.
    #[cfg(unix)]
    #[test]
    fn a_stopped_wire_ends_every_process_its_cli_started() {
        let (here, cli) = fake_wire_cli(
            "sleep 600 </dev/null >/dev/null 2>&1 &\necho $! > \"$HERE/grandchild\"\nexec cat >/dev/null",
        );
        let wires = WireRuntime::default();
        let session = wires
            .start(
                "claude",
                &cli,
                here.path(),
                "test",
                None,
                None,
                &[],
                &[],
                quiet_news(),
            )
            .expect("the wire stands");
        let written = here.path().join("grandchild");
        let deadline = Instant::now() + Duration::from_secs(10);
        while !std::fs::read_to_string(&written).is_ok_and(|pid| !pid.trim().is_empty())
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(20));
        }
        let grandchild: u32 = std::fs::read_to_string(&written)
            .expect("the grandchild's pid")
            .trim()
            .parse()
            .expect("a pid");
        wires.stop(session.id).expect("the wire stops");
        let deadline = Instant::now() + Duration::from_secs(5);
        while runs(grandchild) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let survived = runs(grandchild);
        if survived {
            let _ = crate::proc::quiet_command("kill")
                .args(["-9", &grandchild.to_string()])
                .status();
        }
        assert!(
            !survived,
            "the wire was stopped and a process its CLI started still runs"
        );
    }

    /// A wire whose CLI left by itself is collected as its output closes, not
    /// kept as a zombie until somebody stops it (152: pid 83478 stood
    /// `<defunct>` under the window after its CLI had gone, its tab or no tab).
    #[cfg(unix)]
    #[test]
    fn a_wire_whose_cli_left_is_collected_not_kept_a_zombie() {
        let (here, cli) = fake_wire_cli("sleep 1\nexit 0");
        let wires = WireRuntime::default();
        let session = wires
            .start(
                "claude",
                &cli,
                here.path(),
                "test",
                None,
                None,
                &[],
                &[],
                quiet_news(),
            )
            .expect("the wire stands");
        let pid = session
            .child
            .lock()
            .map(|child| child.id())
            .expect("its child");
        let deadline = Instant::now() + Duration::from_secs(10);
        while !session
            .state
            .lock()
            .is_ok_and(|state| state.status == "ended")
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(20));
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while process_state(pid).is_some_and(|state| state.starts_with('Z'))
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(20));
        }
        let left = process_state(pid);
        wires.stop(session.id).expect("the wire stops");
        assert!(
            !left.as_deref().is_some_and(|state| state.starts_with('Z')),
            "the wire's CLI left and stays a zombie under the window: {left:?}"
        );
    }

    /// A Claude CLI that answers a prompt with its own error where the answer
    /// goes, and leaves before any `result` — its output closes on the error
    /// — gave no answer. Its turn, read the way a bot's turn reads it, fails
    /// with those words, which only the person's own press hears (review
    /// 1.1.200, round 5, item 1). The stand-in is a CLI whose login expired.
    ///
    /// The person's tab then sends again, to a conversation whose CLI has
    /// left: the conversation stays where it ended, as an ended wire does,
    /// and does not read as working again (review 1.1.200, round 6).
    #[cfg(unix)]
    #[test]
    fn a_claude_error_the_output_closed_on_is_no_answer() {
        use crate::quota_wall::tests::CLAUDE_LOGIN_RECORD;

        let (here, cli) = fake_wire_cli(&format!(
            "read -r prompt\ncat <<'RECORD'\n{CLAUDE_LOGIN_RECORD}\nRECORD"
        ));
        let wires = WireRuntime::default();
        let session = wires
            .start(
                "claude",
                &cli,
                here.path(),
                "test",
                None,
                None,
                &[],
                &[],
                quiet_news(),
            )
            .expect("the wire stands");
        session
            .send("Is the build green?")
            .expect("the prompt goes");
        let deadline = Instant::now() + Duration::from_secs(10);
        while !session
            .state
            .lock()
            .is_ok_and(|state| matches!(state.status, "ended" | "failed"))
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(20));
        }
        let log = log_of(&session, 0).expect("the wire's log");
        // Its words go to a CLI that left, as an ended wire's do: what is
        // checked is the state the send leaves, not what it returns.
        let _ = session.send("Are you still there?");
        let again = log_of(&session, 0).expect("the wire's log after a second send");
        wires.stop(session.id).expect("the wire stops");
        assert!(
            matches!(log.status, "ended" | "failed"),
            "the stand-in left and its wire never ended: {}",
            log.status
        );
        let words = crate::cmd::bots::wire_turn_answer("bot-c", log.status, &log.turns)
            .expect_err("the CLI's own error, its output closed on, was kept as the bot's answer");
        assert!(
            words.contains("Login expired · Please run /login"),
            "the person's own press no longer hears what the turn failed with: {words}"
        );
        assert_eq!(
            again.status, log.status,
            "a send to a conversation whose CLI had left stood it up again"
        );
    }

    /// One conversation, one process, wires included (152): a wire holding a
    /// conversation is found by it — not from the pane that handed it over —
    /// and a pane that reports it ends the wire once, whose page then says
    /// where the conversation goes on and which no longer holds it.
    #[cfg(unix)]
    #[test]
    fn a_pane_reporting_a_wires_conversation_ends_the_wire_and_its_page_says_where() {
        const HELD: &str = "419c2fa8-45fc-4b81-9f71-92d4d7702477";
        let (here, cli) = fake_wire_cli("exec cat >/dev/null");
        let wires = WireRuntime::default();
        let wire = wires
            .start(
                "claude",
                &cli,
                here.path(),
                "test",
                Some(HELD),
                Some(7),
                &[],
                &[],
                quiet_news(),
            )
            .expect("the wire stands");
        let record =
            crate::conversation_wake::vault_record("claude", HELD).expect("a Claude record");
        let elsewhere = crate::conversation_wake::vault_record(
            "claude",
            "0c4c8a28-8161-4569-bfb3-6cca18ae0bbc",
        )
        .expect("a Claude record");
        assert_eq!(wires.holding("claude", &record, None), Some(wire.id));
        assert_eq!(
            wires.holding("claude", &record, Some(7)),
            None,
            "the pane that handed the conversation over is not a second process on it"
        );
        assert_eq!(wires.holding("claude", &elsewhere, None), None);
        assert_eq!(wires.supersede("claude", &record, 7), None);
        assert_eq!(wires.supersede("claude", &record, 21), Some(wire.id));
        assert_eq!(
            wires.supersede("claude", &record, 22),
            None,
            "a wire ends for the first pane that took its conversation up, once"
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        while !wire.state.lock().is_ok_and(|state| state.status == "ended")
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(20));
        }
        let log = log_of(&wire, 0).expect("its log");
        assert_eq!((log.status, log.continued_in), ("ended", Some(21)));
        assert_eq!(wires.holding("claude", &record, None), None);
        wires.stop(wire.id).expect("its page closes");
    }

    /// The window going tells every wire to end, and waits for none (152).
    #[cfg(unix)]
    #[test]
    fn the_window_going_tells_every_wire_to_end() {
        let (here, cli) = fake_wire_cli("exec cat >/dev/null");
        let wires = WireRuntime::default();
        let stand = || {
            wires
                .start(
                    "claude",
                    &cli,
                    here.path(),
                    "test",
                    None,
                    None,
                    &[],
                    &[],
                    quiet_news(),
                )
                .expect("the wire stands")
        };
        let (first, second) = (stand(), stand());
        wires.hang_up_all();
        let deadline = Instant::now() + Duration::from_secs(5);
        while (first.running() || second.running()) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            !first.running() && !second.running(),
            "a wire still runs after the window said goodbye"
        );
    }

    #[test]
    fn a_wire_a_pane_took_up_logs_two_processes_and_its_end() {
        assert_eq!(
            superseded_line(21, "claude", "419c2fa8-45fc-4b81-9f71-92d4d7702477", 1),
            "term 21 reported claude 419c2fa8, which wire 1 held: two processes on one transcript, \
             wire 1 ended"
        );
    }

    /// A wire whose CLI is gone stays ended (152): a line its reader still
    /// held when it was ended, and the handshake's `idle` — the session is in
    /// the map, so it can be ended, before its handshake is done — stand it up
    /// again no more. The gate's run of the supersede test read `idle` under
    /// 「터미널 N에서 이어집니다」 (11-15 00:34).
    #[test]
    fn an_ended_wire_stays_ended_whatever_comes_after() {
        let mut state = WireState {
            status: "ended",
            ..WireState::default()
        };
        for line in [
            serde_json::json!({"type":"stream_event","event":{"type":"message_start","message":{"id":"m1","model":"m"}},"session_id":"s1","parent_tool_use_id":null}),
            serde_json::json!({"type":"result","subtype":"success","is_error":false,"session_id":"s1"}),
        ] {
            take(Protocol::ClaudeStream, &mut state, &line);
        }
        state.becomes("idle");
        assert_eq!(state.status, "ended");
        let mut live = WireState {
            status: "working",
            ..WireState::default()
        };
        take(
            Protocol::ClaudeStream,
            &mut live,
            &serde_json::json!({"type":"result","subtype":"success","is_error":false,"session_id":"s1"}),
        );
        assert_eq!(live.status, "idle", "a live wire still moves");
    }

    #[test]
    fn agy_stream_parses_init_step_update_and_result_into_idle_with_usage() {
        let mut state = WireState {
            status: "idle",
            ..WireState::default()
        };
        assert_eq!(Protocol::named("agy-stream"), Some(Protocol::AgyStream));
        assert!(!Protocol::AgyStream.json_rpc());
        assert!(!Protocol::AgyStream.steers());

        take(
            Protocol::AgyStream,
            &mut state,
            &serde_json::json!({
                "event": "init",
                "session_id": "agy-sess-1",
                "model": "gemini-3-pro"
            }),
        );
        assert_eq!(
            state.status, "idle",
            "an early init must not block the first send"
        );
        state.becomes("working");
        take(
            Protocol::AgyStream,
            &mut state,
            &serde_json::json!({"event":"init"}),
        );
        assert_eq!(
            state.status, "working",
            "a late init does not finish the pending send"
        );
        assert_eq!(state.thread.as_deref(), Some("agy-sess-1"));
        assert_eq!(state.model.as_deref(), Some("gemini-3-pro"));

        // Also verify real agy 1.5.x nested envelopes (`init.*`, `step_update.text_delta`,
        // `result.status = SUCCESS | ERROR`) without mistaking user_input/agent_response for tools.
        let mut nested_state = WireState {
            status: "idle",
            ..WireState::default()
        };
        take(
            Protocol::AgyStream,
            &mut nested_state,
            &serde_json::json!({
                "event": "init",
                "conversation_id": "conv-nested-1",
                "init": { "model": "gemini-4-neon" }
            }),
        );
        assert_eq!(nested_state.status, "idle");
        assert_eq!(nested_state.thread.as_deref(), Some("conv-nested-1"));
        assert_eq!(nested_state.model.as_deref(), Some("gemini-4-neon"));
        take(
            Protocol::AgyStream,
            &mut nested_state,
            &serde_json::json!({
                "event": "step_update",
                "step_update": { "step_index": 0, "state": "DONE", "step_type": "user_input" }
            }),
        );
        assert_eq!(nested_state.status, "working");
        assert!(
            nested_state.turns.is_empty(),
            "user_input is not a tool call"
        );
        take(
            Protocol::AgyStream,
            &mut nested_state,
            &serde_json::json!({
                "event": "step_update",
                "step_update": { "step_index": 1, "state": "ACTIVE", "step_type": "agent_response", "text_delta": "Hi " }
            }),
        );
        take(
            Protocol::AgyStream,
            &mut nested_state,
            &serde_json::json!({
                "event": "step_update",
                "step_update": { "step_index": 1, "state": "ACTIVE", "step_type": "agent_response", "text_delta": "there" }
            }),
        );
        assert_eq!(
            nested_state.live.last().map(|l| l.text.as_str()),
            Some("Hi there")
        );
        take(
            Protocol::AgyStream,
            &mut nested_state,
            &serde_json::json!({
                "event": "result",
                "result": {
                    "conversation_id": "conv-nested-1",
                    "status": "SUCCESS",
                    "response": "Hi there\n",
                    "usage": { "input_tokens": 1000, "output_tokens": 20, "cache_read_tokens": 200 }
                }
            }),
        );
        assert_eq!(nested_state.status, "idle");
        assert_eq!(
            nested_state.turns.last().map(|t| t.turn.text.as_str()),
            Some("Hi there")
        );
        assert_eq!(
            nested_state
                .last_turn_usage
                .as_ref()
                .and_then(|u| u.output_tokens),
            Some(20)
        );

        take(
            Protocol::AgyStream,
            &mut state,
            &serde_json::json!({
                "event": "step_update",
                "step_id": "s-1",
                "step_type": "tool",
                "tool_name": "read_file",
                "tool_info": { "parameters": { "file_path": "/Users/dev/acme/src/lib.rs" } }
            }),
        );
        assert_eq!(state.turns.len(), 1);
        assert_eq!(
            state.turns[0].turn.tool.as_ref().expect("tool turn").name,
            "read_file"
        );

        take(
            Protocol::AgyStream,
            &mut state,
            &serde_json::json!({
                "event": "step_update",
                "step_type": "text",
                "delta": "Hello "
            }),
        );
        take(
            Protocol::AgyStream,
            &mut state,
            &serde_json::json!({
                "event": "step_update",
                "step_type": "text",
                "delta": "world"
            }),
        );
        assert_eq!(state.live.len(), 1);
        assert_eq!(state.live[0].text, "Hello world");

        take(
            Protocol::AgyStream,
            &mut state,
            &serde_json::json!({
                "event": "result",
                "status": "success",
                "response": "Hello world",
                "usage": {
                    "input_tokens": 1200,
                    "output_tokens": 45,
                    "cache_read_tokens": 800
                }
            }),
        );
        assert_eq!(state.status, "idle");
        assert!(state.live.is_empty());
        assert_eq!(state.turns.len(), 2);
        assert_eq!(state.turns[1].turn.role, "assistant");
        assert_eq!(state.turns[1].turn.text, "Hello world");
        assert_eq!(
            state.last_turn_usage,
            Some(WireTurnUsage {
                input_tokens: Some(1200),
                output_tokens: Some(45),
                cached_tokens: Some(800),
            })
        );
    }

    #[test]
    fn acp_permission_request_cancels_cleanly_on_interrupt_style_drain() {
        let mut state = WireState {
            status: "working",
            thread: Some("acp-1".to_string()),
            ..WireState::default()
        };
        take(
            Protocol::Acp,
            &mut state,
            &serde_json::json!({
                "jsonrpc": "2.0",
                "id": 99,
                "method": "session/request_permission",
                "params": {
                    "sessionId": "acp-1",
                    "toolCall": { "title": "Run shell" },
                    "options": [{ "optionId": "allow", "kind": "allow_once", "name": "Allow once" }]
                }
            }),
        );
        assert_eq!(state.status, "asking");
        assert_eq!(state.asks.len(), 1);
        assert_eq!(
            acp_answer(None),
            serde_json::json!({ "outcome": { "outcome": "cancelled" } })
        );
    }

    #[test]
    fn multimodal_payload_builders_respect_claude_and_acp_image_capabilities() {
        let img = EncodedWireImage {
            path: "/tmp/shot.png".to_string(),
            name: "shot.png".to_string(),
            mime: "image/png",
            b64: "AAAA".to_string(),
        };
        let claude = build_claude_content_blocks("describe", std::slice::from_ref(&img));
        assert_eq!(claude[1]["type"], "image");
        assert_eq!(claude[1]["source"]["media_type"], "image/png");

        let acp_yes = build_acp_prompt_blocks("describe", std::slice::from_ref(&img), true);
        assert_eq!(acp_yes[1]["type"], "image");
        assert_eq!(acp_yes[1]["mimeType"], "image/png");

        let acp_no = build_acp_prompt_blocks("describe", std::slice::from_ref(&img), false);
        assert_eq!(acp_no.as_array().unwrap().len(), 1);
        assert!(acp_no[0]["text"].as_str().unwrap().contains("shot.png"));
    }

    #[test]
    fn agy_user_message_payload_uses_stream_json_event_envelope() {
        let payload = agy_user_message_payload("hello warm agy");
        assert_eq!(payload["event"], "user");
        assert_eq!(payload["message"]["role"], "user");
        assert_eq!(payload["message"]["content"], "hello warm agy");
    }
}

// A module, declared after the tests module: the source contracts read this
// file's shipped half up to the tests module's fence, and clippy accepts only
// modules after it.
#[cfg(all(test, unix))]
pub(crate) mod test_support {
    pub(crate) use super::tests::{fake_wire_cli, quiet_news};
}
