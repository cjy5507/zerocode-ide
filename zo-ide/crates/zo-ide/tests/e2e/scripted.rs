//! Tiny test-local Anthropic SSE scripts for responses the shared mock does
//! not need to own (headings, tables, and the exact Bash+Read pair).

use std::collections::BTreeSet;
use std::io;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use core_types::tool_names::tool_key;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{oneshot, watch, Mutex, Notify};
use tokio::task::JoinHandle;

#[derive(Debug, Clone)]
enum Script {
    #[allow(dead_code)] // Used by the separate quality_baseline binary.
    Baseline { task: String, root: String, patch: String },
    Text(String),
    /// A failed first request — its failure written `hold` after it came, so
    /// a test can act in the turn before it fails (t-167039) — then `text`.
    #[allow(dead_code)]
    ErrorThenText { hold: Duration, text: String },
    BashRead { final_text: String },
    /// One `Agent` spawn, then a final answer. Drives the delegation cell and
    /// the mid-turn steering path.
    Spawn { final_text: String },
    /// [`Self::Spawn`] whose child takes two requests: a read answered at
    /// once, so its first request row lands, then its last answer held for
    /// `late`. The child's request row is on disk that long before the run
    /// ends and writes its outcome row — the order a loaded machine shows
    /// (t-87369).
    #[allow(dead_code)] // e2e_hermetic only; the module is shared by every e2e binary.
    SpawnChildAnswersLate { final_text: String, late: Duration },
    #[allow(dead_code)]
    LedgerSpawn { tool: String, input: String, final_text: String },
    /// Anthropic thinking on EVERY request — one `thinking_delta` per
    /// sentence, each event written `gap` apart and its write instant kept
    /// ([`ScriptedAnthropicService::event_marks`]) — then `final_text`. The
    /// status word, the thinking cell and the delta-to-screen latency
    /// (t-5872).
    #[allow(dead_code)] // e2e_hermetic only; the module is shared by every e2e binary.
    Thinking { sentences: Vec<String>, gap: Duration, final_text: String },
    /// One slow `bash`, then a final answer — a turn that is genuinely BUSY
    /// long enough for a human to type into it.
    SlowTool { final_text: String },
    /// One `bash` call running exactly `command`, then a final answer.
    Bash { command: String, final_text: String },
    /// One `bash` call running exactly `command` with `run_in_background`,
    /// then a final answer — for every later request too, because the task's
    /// completion re-enters as a follow-up turn of its own (t-3177).
    #[allow(dead_code)] // e2e_hermetic only; the module is shared by every e2e binary.
    /// The task's completion request waits `followup_hold` before its answer,
    /// so a test can act during the follow-up turn it opened (t-166830).
    BackgroundBash { command: String, final_text: String, followup_hold: Duration },
    /// `count` requests answered with one `bash` call each running `command`
    /// with `{n}` replaced by the request index (the runtime skips an exact
    /// repeat of a call, so each one has to differ), then a final answer — a
    /// turn long enough for the context ladder to fire. Every request after
    /// the first is held for `hold` before it is answered, so whatever the
    /// runtime says between requests stands on the status row for at least
    /// that long (t-3177). A compaction's summary request, which a scene that
    /// crosses the full tier sends, is answered with a summary and takes one
    /// of the `count` places (t-81314).
    #[allow(dead_code)] // e2e_hermetic only; the module is shared by every e2e binary.
    ManyBash {
        count: usize,
        command: String,
        hold: Duration,
        final_text: String,
    },
    /// A plain first answer, THEN one `bash` call running exactly `command`
    /// on the next request, then a final answer — a turn that finishes clean
    /// and a second turn that parks on an approval, so a test can subscribe
    /// to a pane's channel between the two.
    #[allow(dead_code)] // e2e_hermetic only; the module is shared by every e2e binary.
    TextThenBash {
        first_text: String,
        command: String,
        final_text: String,
    },
    /// One call to the named MCP tool with `{"q": "tokio"}`, then a final
    /// answer — a pane child reaching its parent's MCP runtime (t-2513).
    #[allow(dead_code)] // e2e_hermetic only; the module is shared by every e2e binary.
    McpTool { name: String, final_text: String },
    /// A `bash` that sleeps far longer than any test wants to wait, then a
    /// final answer. The point is not the tool's output — it is that the turn
    /// stays parked between "the `tool_use` was persisted" and "a result
    /// exists", which is the window a window restart kills zo in.
    ParkedTool { seconds: u32, final_text: String },
    /// A `bash` that ends only when the test lets it go: it writes its pid to
    /// `<hold>/pid`, touches `<hold>/started`, and waits until
    /// `<hold>/release` exists; then a final answer. A test that never
    /// releases it knows the turn it parks cannot end on its own.
    #[allow(dead_code)] // e2e_hermetic only; the module is shared by every e2e binary.
    HeldTool { hold: PathBuf, final_text: String },
    /// One assistant answer streamed in pieces with a gap between them, so a
    /// test can kill zo while the text is still arriving.
    DribbledText { text: String, pieces: usize, gap: Duration },
    /// Every request answered with `text` at once — except a compaction's
    /// summary request, whose `<summary>` is written in `pieces` writes `gap`
    /// apart: a `/compact` that takes as long as the summary of a large
    /// conversation does (t-10956).
    #[allow(dead_code)] // e2e_hermetic only; the module is shared by every e2e binary.
    SlowSummary { text: String, pieces: usize, gap: Duration },
    /// A provider whose window is `limit` tokens, counted the rough way — a
    /// body's length over four: a request past it is refused the way
    /// Anthropic refuses one (`400 prompt is too long: N tokens > limit
    /// maximum`); under it, a compaction's summary request gets a summary
    /// and any other request `text` (t-10956).
    #[allow(dead_code)] // e2e_hermetic only; the module is shared by every e2e binary.
    Window { limit: usize, text: String },
    /// A committed context-trim notice followed by a slow tool on the next
    /// turn. This reproduces the screen shape from the Zed report: the notice
    /// is directly above a live spinner when the terminal grows.
    ContextTrimThenSlowTool,
    /// A real Workflow fan-out whose two children each run one slow Bash.
    /// `late` holds BETA's first request that long before the script takes
    /// it up — the spread two child spawns land with on a loaded machine
    /// (t-82615); zero takes it up as it arrives. `first_requests` holds the
    /// helpers whose first request has come: no first answer leaves before
    /// both have, so the two first tools start together whatever the spread.
    WorkflowTwoHelpers {
        final_text: String,
        late: Duration,
        first_requests: Arc<watch::Sender<BTreeSet<&'static str>>>,
    },
    /// The parent reads `fixture.txt`, then delegates the same question
    /// twice with `background: false`: to a `fork` — which inherits the read
    /// and must answer without a tool — and to a plain agent, which has to
    /// read again. A child is told from the parent by the question standing
    /// in a USER text block; the parent only ever carries it inside a
    /// `tool_use` input (t-2875).
    #[allow(dead_code)] // e2e_hermetic only; the module is shared by every e2e binary.
    ForkInheritsParentReading { final_text: String },
    /// `calls[i]` on request `i`, then `final_text` on every later request:
    /// a turn that calls the scheduling tools one after another, and the
    /// turn the session's scheduler opens later, which gets a plain answer.
    #[allow(dead_code)] // e2e_hermetic only; the module is shared by every e2e binary.
    ToolCalls {
        calls: Vec<(String, String)>,
        final_text: String,
        strict_sequence: bool,
        first_reply: Option<Arc<Notify>>,
    },
    /// Every one of `calls` in ONE assistant message, then `final_text`.
    #[allow(dead_code)] // cli_automation only; the module is shared by every e2e binary.
    CallsAtOnce { calls: Vec<(String, String)>, final_text: String },
    /// `files` written with `write_file` and, after them, one `bash` running
    /// `command` — all announced in ONE assistant message, the batch shape
    /// whose `bash` announce used to close the running writes as failed —
    /// then `final_text`, held back for `hold` and, when there is a `door`,
    /// until the test opens it — so the finished edit cell stands live on
    /// screen for as long as the test is reading it (t-3063, t-87901).
    #[allow(dead_code)] // e2e_hermetic only; the module is shared by every e2e binary.
    WritesThenBash {
        files: Vec<(String, String)>,
        command: Option<String>,
        hold: Duration,
        door: Option<Arc<Notify>>,
        final_text: String,
    },
}

impl Script {
    fn response(&self, request_index: usize, request: &str) -> String {
        match self {
            Self::Baseline { task, root, patch } => baseline_response(task, root, patch, request),
            Self::Text(text) => text_sse("msg_text_script", text),
            Self::ErrorThenText { .. } if request_index == 0 => provider_error_sse(),
            Self::ErrorThenText { text, .. } => text_sse("msg_recovered_script", text),
            Self::BashRead { .. } if request_index == 0 => bash_read_sse(),
            Self::BashRead { final_text } => text_sse("msg_bash_read_final", final_text),
            Self::Bash { command, .. } if request_index == 0 => bash_sse(command),
            Self::Bash { final_text, .. } => text_sse("msg_bash_final", final_text),
            Self::BackgroundBash { command, .. } if request_index == 0 => {
                background_bash_sse(command)
            }
            Self::BackgroundBash { final_text, .. } => {
                text_sse("msg_background_bash_final", final_text)
            }
            // A compaction's summary request is told from a turn, as `SlowSummary`
            // and `Window` tell it: answered with a summary it can fold the
            // conversation on, not with another `bash` call (t-81314).
            Self::ManyBash { .. } if is_compaction_summary(request) => text_sse(
                "msg_many_bash_summary",
                "<summary>\n1. Primary Request and Intent: keep the board work going.\n</summary>",
            ),
            Self::ManyBash { count, command, .. } if request_index < *count => {
                let command = command.replace("{n}", &request_index.to_string());
                bash_sse_counted(&format!("toolu_many_bash_{request_index}"), &command, provider_count(request))
            }
            Self::ManyBash { final_text, .. } => {
                text_sse_counted("msg_many_bash_final", final_text, provider_count(request))
            }
            Self::TextThenBash { first_text, .. } if request_index == 0 => {
                text_sse("msg_text_then_bash_first", first_text)
            }
            Self::TextThenBash { command, .. } if request_index == 1 => bash_sse(command),
            Self::TextThenBash { final_text, .. } => text_sse("msg_text_then_bash_final", final_text),
            Self::McpTool { name, .. } if request_index == 0 => {
                let input = json!({"q": "tokio"}).to_string();
                tool_message_sse("msg_mcp_tool", |body| {
                    append_tool_use(body, 0, "toolu_mcp_e2e", name, &input);
                })
            }
            Self::McpTool { final_text, .. } => text_sse("msg_mcp_final", final_text),
            Self::LedgerSpawn { tool, input, .. } if request_index == 0 => {
                tool_message_sse("msg_ledger_spawn", |body| append_tool_use(body, 0, "toolu_ledger_spawn", tool, input))
            }
            Self::LedgerSpawn { final_text, .. } => text_sse("msg_ledger_final", final_text),
            Self::Spawn { .. } | Self::SpawnChildAnswersLate { .. } if request_index == 0 => spawn_sse(),
            Self::Spawn { final_text } => text_sse("msg_spawn_final", final_text),
            Self::SpawnChildAnswersLate { final_text, .. } => {
                spawn_child_answers_late_response(request, final_text)
            }
            Self::Thinking { sentences, final_text, .. } => {
                thinking_sse(&format!("msg_thinking_{request_index}"), sentences, final_text)
            }
            Self::SlowTool { .. } if request_index == 0 => slow_tool_sse(),
            Self::SlowTool { final_text } => text_sse("msg_slow_final", final_text),
            Self::ParkedTool { seconds, .. } if request_index == 0 => parked_tool_sse(*seconds),
            Self::ParkedTool { final_text, .. } => text_sse("msg_parked_final", final_text),
            Self::HeldTool { hold, .. } if request_index == 0 => held_tool_sse(hold),
            Self::HeldTool { final_text, .. } => text_sse("msg_held_final", final_text),
            Self::DribbledText { text, pieces, .. } if request_index == 0 => {
                dribbled_text_sse("msg_dribbled", text, *pieces)
            }
            Self::DribbledText { text, .. } => text_sse("msg_dribbled_again", text),
            Self::SlowSummary { .. } if is_compaction_summary(request) => text_sse(
                "msg_slow_summary",
                "<summary>\n1. Primary Request and Intent: keep the board work going.\n</summary>",
            ),
            Self::SlowSummary { text, .. } => text_sse("msg_slow_summary_turn", text),
            Self::Window { .. } if is_compaction_summary(request) => text_sse(
                "msg_window_summary",
                "<summary>\n1. Primary Request and Intent: keep the board work going.\n</summary>",
            ),
            Self::Window { text, .. } => text_sse("msg_window_turn", text),
            Self::ContextTrimThenSlowTool if request_index == 0 => text_sse(
                "msg_context_trim",
                "Context trim · cleared 3 old tool result(s) (~12k tokens freed)\n",
            ),
            Self::ContextTrimThenSlowTool if request_index == 1 => slow_tool_sse(),
            Self::ContextTrimThenSlowTool => {
                text_sse("msg_context_trim_slow_final", "### Done\n\n- settled\n")
            }
            Self::WorkflowTwoHelpers { final_text, .. } => {
                workflow_two_helpers_response(request_index, request, final_text)
            }
            Self::ForkInheritsParentReading { final_text } => {
                fork_inherits_response(request, final_text)
            }
            Self::ToolCalls { calls, .. } if request_index < calls.len() => {
                let (name, input) = &calls[request_index];
                let id = format!("toolu_scheduled_{request_index}");
                tool_message_sse(&format!("msg_tool_calls_{request_index}"), |body| {
                    append_tool_use(body, 0, &id, name, input);
                })
            }
            Self::ToolCalls { final_text, .. } => text_sse("msg_tool_calls_final", final_text),
            Self::CallsAtOnce { calls, .. } if request_index == 0 => calls_at_once_sse(calls),
            Self::CallsAtOnce { final_text, .. } => text_sse("msg_calls_at_once_final", final_text),
            Self::WritesThenBash { files, command, .. } if request_index == 0 => {
                writes_then_bash_sse(files, command.as_deref())
            }
            Self::WritesThenBash { final_text, .. } => text_sse("msg_writes_then_bash_final", final_text),
        }
    }

    /// How long the server sits on request `request_index` before answering
    /// it — the window a test needs the previous turn's last cell to stay
    /// live on screen, or a helper's request that reaches it late.
    fn delay_before(&self, request_index: usize, request: &str) -> Duration {
        match self {
            Self::ErrorThenText { hold, .. } if request_index == 0 => *hold,
            Self::WritesThenBash { hold, .. } if request_index == 1 => *hold,
            Self::ManyBash { hold, .. } if request_index >= 1 => *hold,
            Self::BackgroundBash { followup_hold, .. } if request.contains(BACKGROUND_PROCESS_NOTICE) => *followup_hold,
            Self::WorkflowTwoHelpers { late, .. }
                if workflow_helper_first_request(request) == Some(LATE_WORKFLOW_HELPER) =>
            {
                *late
            }
            Self::SpawnChildAnswersLate { late, .. } if is_spawn_childs_last_request(request) => *late,
            _ => Duration::ZERO,
        }
    }

    /// The door the server waits at before answering request `request_index`,
    /// for a script whose answer waits for the test and not for a clock.
    fn door_before(&self, request_index: usize) -> Option<Arc<Notify>> {
        match self {
            Self::ToolCalls { first_reply, .. } if request_index == 0 => first_reply.clone(),
            Self::WritesThenBash { door, .. } if request_index == 1 => door.clone(),
            _ => None,
        }
    }

    /// The helper whose first request `request` is, and the set its arrival
    /// joins, for a script that answers no helper before every helper has
    /// asked — `None` to answer `request` as soon as it is ready.
    fn rendezvous(
        &self,
        request: &str,
    ) -> Option<(&'static str, Arc<watch::Sender<BTreeSet<&'static str>>>)> {
        match self {
            Self::WorkflowTwoHelpers { first_requests, .. } => {
                workflow_helper_first_request(request)
                    .map(|helper| (helper, Arc::clone(first_requests)))
            }
            _ => None,
        }
    }

    /// How the body is handed to the client: one write, or `pieces` writes with
    /// `gap` between them.
    ///
    /// Only the first request of a dribbling script is slowed — the resumed
    /// turn wants to *finish*, and making the test wait out the gap twice buys
    /// nothing.
    fn pacing(&self, request_index: usize, request: &str) -> (usize, Duration) {
        match self {
            Self::DribbledText { pieces, gap, .. } if request_index == 0 => (*pieces, *gap),
            Self::SlowSummary { pieces, gap, .. } if is_compaction_summary(request) => {
                (*pieces, *gap)
            }
            _ => (1, Duration::ZERO),
        }
    }

    /// The whole HTTP answer for a request this script refuses — a body past
    /// a [`Script::Window`]'s limit, or a [`Script::ToolCalls`] request whose
    /// `tool_use`/`tool_result` history breaks Anthropic pairing — or `None`
    /// to answer it.
    fn refusal(&self, request_index: usize, request: &str) -> Option<String> {
        match self {
            Self::Window { limit, .. } if request.len() / 4 > *limit => Some(bad_request_refusal(
                &format!(
                    "prompt is too long: {} tokens > {limit} maximum",
                    request.len() / 4
                ),
            )),
            Self::ToolCalls { calls, strict_sequence, .. } => {
                let body: Value = match serde_json::from_str(request) {
                    Ok(body) => body,
                    Err(error) => {
                        return Some(bad_request_refusal(&format!(
                            "invalid JSON request body: {error}"
                        )));
                    }
                };
                let paired_ids = match validate_tool_call_pairs(&body) {
                    Ok(ids) => ids,
                    Err(error) => return Some(bad_request_refusal(&error)),
                };
                if *strict_sequence {
                    let expected: Vec<String> = (0..request_index.min(calls.len()))
                        .map(|call_index| format!("toolu_scheduled_{call_index}"))
                        .collect();
                    let unique: BTreeSet<&str> = paired_ids.iter().map(String::as_str).collect();
                    if unique.len() != paired_ids.len() {
                        return Some(bad_request_refusal(&format!(
                            "duplicate tool_use ids in request {request_index}: {paired_ids:?}"
                        )));
                    }
                    if paired_ids != expected {
                        return Some(bad_request_refusal(&format!(
                            "request {request_index} paired tool ids {paired_ids:?} did not match expected {expected:?}"
                        )));
                    }
                }
                None
            }
            _ => None,
        }
    }

    /// The gap between SSE EVENTS when the body is written one event at a
    /// time (every request of a thinking script), so a test can time each
    /// delta against the screen.
    fn event_gap(&self) -> Option<Duration> {
        match self {
            Self::Thinking { gap, .. } => Some(*gap),
            _ => None,
        }
    }
}

/// When one SSE event of one request left the server.
#[derive(Debug, Clone, Copy)]
#[allow(dead_code)] // e2e_hermetic only; the module is shared by every e2e binary.
pub struct EventMark {
    pub request_index: usize,
    pub event_index: usize,
    pub at: std::time::Instant,
}

/// What only a question about words that wait for a running call says
/// (`TYPED_BESIDE`, `runtime/src/conversation/side_question.rs`).
const WORDS_BESIDE_A_CALL: &str = "The user has typed the words at the end";

/// The questions about words that wait for a running call. Whether one comes
/// hangs on how long the machine lets them wait, so no script counts it.
#[derive(Default)]
struct Beside {
    asked: Vec<String>,
    /// None leaves a question open until the client hangs up.
    answer: Option<String>,
}

/// A deterministic loopback server with a fixed response script.
pub struct ScriptedAnthropicService {
    base_url: String,
    requests: Arc<Mutex<Vec<String>>>,
    beside: Arc<Mutex<Beside>>,
    #[allow(dead_code)] // Baseline counters, shared service in several test binaries.
    usage: Arc<Mutex<[u64; 3]>>,
    /// The write instant of every event a per-event script sent.
    marks: Arc<std::sync::Mutex<Vec<EventMark>>>,
    shutdown: Option<oneshot::Sender<()>>,
    join_handle: JoinHandle<()>,
}

impl ScriptedAnthropicService {
    /// Fixed tool sequences for the quality baseline; never contact a provider.
    #[allow(dead_code)] // quality_baseline only
    pub async fn baseline(task: &str, root: &str, patch: &str) -> io::Result<Self> {
        Self::spawn(Script::Baseline { task: task.into(), root: root.into(), patch: patch.into() }).await
    }

    /// Respond with one text message containing exactly `text`.
    pub async fn text(text: impl Into<String>) -> io::Result<Self> {
        Self::spawn(Script::Text(text.into())).await
    }

    /// A failed turn followed by a valid response on the next request.
    #[allow(dead_code)] // cli_automation; this fixture is shared by e2e binaries.
    pub async fn error_then_text(text: impl Into<String>) -> io::Result<Self> {
        Self::held_error_then_text(Duration::ZERO, text).await
    }

    /// [`Self::error_then_text`] whose failure is written `hold` after the
    /// first request came.
    #[allow(dead_code)] // e2e_hermetic only; the module is shared by every e2e binary.
    pub async fn held_error_then_text(hold: Duration, text: impl Into<String>) -> io::Result<Self> {
        Self::spawn(Script::ErrorThenText { hold, text: text.into() }).await
    }

    /// Respond first with Bash and Read tool calls, then with `final_text`.
    pub async fn bash_read(final_text: impl Into<String>) -> io::Result<Self> {
        Self::spawn(Script::BashRead {
            final_text: final_text.into(),
        })
        .await
    }

    /// Respond first with one `bash` call running exactly `command`, then with
    /// `final_text`.
    pub async fn bash(
        command: impl Into<String>,
        final_text: impl Into<String>,
    ) -> io::Result<Self> {
        Self::spawn(Script::Bash {
            command: command.into(),
            final_text: final_text.into(),
        })
        .await
    }

    /// Respond first with one `bash` call running exactly `command` in the
    /// background, then with `final_text` for every request after it.
    #[allow(dead_code)] // e2e_hermetic only
    pub async fn background_bash(
        command: impl Into<String>,
        final_text: impl Into<String>,
    ) -> io::Result<Self> {
        Self::background_bash_with_followup_held(command, Duration::ZERO, final_text).await
    }

    /// [`Self::background_bash`] whose follow-up turn — the one the task's
    /// completion opens — waits `hold` for its answer.
    #[allow(dead_code)] // e2e_hermetic only
    pub async fn background_bash_with_followup_held(
        command: impl Into<String>,
        hold: Duration,
        final_text: impl Into<String>,
    ) -> io::Result<Self> {
        Self::spawn(Script::BackgroundBash {
            command: command.into(),
            final_text: final_text.into(),
            followup_hold: hold,
        })
        .await
    }

    /// Respond to the first `count` requests with one `bash` call each
    /// running `command` (`{n}` is the request index), holding every request
    /// after the first for `hold`, then with `final_text`.
    #[allow(dead_code)] // e2e_hermetic only
    pub async fn many_bash(
        count: usize,
        command: impl Into<String>,
        hold: Duration,
        final_text: impl Into<String>,
    ) -> io::Result<Self> {
        Self::spawn(Script::ManyBash {
            count,
            command: command.into(),
            hold,
            final_text: final_text.into(),
        })
        .await
    }

    /// Respond with `first_text`, then with one `bash` call running exactly
    /// `command`, then with `final_text`.
    #[allow(dead_code)] // e2e_hermetic only
    pub async fn text_then_bash(
        first_text: impl Into<String>,
        command: impl Into<String>,
        final_text: impl Into<String>,
    ) -> io::Result<Self> {
        Self::spawn(Script::TextThenBash {
            first_text: first_text.into(),
            command: command.into(),
            final_text: final_text.into(),
        })
        .await
    }

    /// Respond first with one call to the MCP tool `name`, then with
    /// `final_text`.
    #[allow(dead_code)] // e2e_hermetic only
    pub async fn mcp_tool(name: impl Into<String>, final_text: impl Into<String>) -> io::Result<Self> {
        Self::spawn(Script::McpTool {
            name: name.into(),
            final_text: final_text.into(),
        })
        .await
    }

    /// Think aloud in `sentences` on every request, one event per sentence
    /// `gap` apart, then answer `final_text`.
    #[allow(dead_code)] // e2e_hermetic only
    pub async fn thinking(
        sentences: &[&str],
        gap: Duration,
        final_text: impl Into<String>,
    ) -> io::Result<Self> {
        Self::spawn(Script::Thinking {
            sentences: sentences.iter().map(|sentence| (*sentence).to_string()).collect(),
            gap,
            final_text: final_text.into(),
        })
        .await
    }

    /// Every event mark a per-event script recorded so far.
    #[allow(dead_code)] // e2e_hermetic only
    pub fn event_marks(&self) -> Vec<EventMark> {
        self.marks.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    /// Respond first with one `Agent` spawn, then with `final_text`.
    #[allow(dead_code)]
    pub async fn ledger_spawn(tool: &str, input: Value) -> io::Result<Self> {
        Self::spawn(Script::LedgerSpawn { tool: tool.into(), input: input.to_string(), final_text: "ledger delegation complete".into() }).await
    }

    pub async fn spawn_agent(final_text: impl Into<String>) -> io::Result<Self> {
        Self::spawn(Script::Spawn {
            final_text: final_text.into(),
        })
        .await
    }

    /// [`Self::spawn_agent`] whose child's last answer is held `late`: see
    /// [`Script::SpawnChildAnswersLate`].
    #[allow(dead_code)] // e2e_hermetic only; the module is shared by every e2e binary.
    pub async fn spawn_agent_child_answers_late(
        final_text: impl Into<String>,
        late: Duration,
    ) -> io::Result<Self> {
        Self::spawn(Script::SpawnChildAnswersLate {
            final_text: final_text.into(),
            late,
        })
        .await
    }

    /// Respond first with a `bash` call that takes seconds, then `final_text`.
    pub async fn slow_tool(final_text: impl Into<String>) -> io::Result<Self> {
        Self::spawn(Script::SlowTool {
            final_text: final_text.into(),
        })
        .await
    }

    /// Respond first with a `bash` call that parks for `seconds`, then
    /// `final_text` on every later request.
    pub async fn parked_tool(seconds: u32, final_text: impl Into<String>) -> io::Result<Self> {
        Self::spawn(Script::ParkedTool {
            seconds,
            final_text: final_text.into(),
        })
        .await
    }

    /// Respond first with a `bash` call that runs until `<hold>/release`
    /// exists, then `final_text` on every later request.
    #[allow(dead_code)] // e2e_hermetic only; the module is shared by every e2e binary.
    pub async fn held_tool(hold: &Path, final_text: impl Into<String>) -> io::Result<Self> {
        Self::spawn(Script::HeldTool {
            hold: hold.to_path_buf(),
            final_text: final_text.into(),
        })
        .await
    }

    /// Stream one answer in `pieces` writes separated by `gap`, so a test can
    /// kill the client while the assistant text is still on the wire.
    pub async fn dribbled_text(
        text: impl Into<String>,
        pieces: usize,
        gap: Duration,
    ) -> io::Result<Self> {
        Self::spawn(Script::DribbledText {
            text: text.into(),
            pieces,
            gap,
        })
        .await
    }

    /// Answer every turn with `text`, and a compaction's summary slowly — in
    /// `pieces` writes `gap` apart (t-10956).
    #[allow(dead_code)] // e2e_hermetic only; the module is shared by every e2e binary.
    pub async fn slow_summary(
        text: impl Into<String>,
        pieces: usize,
        gap: Duration,
    ) -> io::Result<Self> {
        Self::spawn(Script::SlowSummary {
            text: text.into(),
            pieces,
            gap,
        })
        .await
    }

    /// A provider with a `limit`-token window: see [`Script::Window`].
    #[allow(dead_code)] // e2e_hermetic only; the module is shared by every e2e binary.
    pub async fn window(limit: usize, text: impl Into<String>) -> io::Result<Self> {
        Self::spawn(Script::Window {
            limit,
            text: text.into(),
        })
        .await
    }

    /// Commit a context-trim line, then keep the next turn live in a tool.
    pub async fn context_trim_then_slow_tool() -> io::Result<Self> {
        Self::spawn(Script::ContextTrimThenSlowTool).await
    }

    /// Run a Workflow whose two child prompts are routed by marker.
    pub async fn workflow_two_helpers(final_text: impl Into<String>) -> io::Result<Self> {
        Self::workflow_two_helpers_one_late(final_text, Duration::ZERO).await
    }

    /// [`Self::workflow_two_helpers`] with BETA's first request held `late`
    /// before the script takes it up (t-82615).
    #[allow(dead_code)] // e2e_hermetic only; the module is shared by every e2e binary.
    pub async fn workflow_two_helpers_one_late(
        final_text: impl Into<String>,
        late: Duration,
    ) -> io::Result<Self> {
        Self::spawn(Script::WorkflowTwoHelpers {
            final_text: final_text.into(),
            late,
            first_requests: Arc::new(watch::channel(BTreeSet::new()).0),
        })
        .await
    }

    /// The fork scenario (t-2875): see [`Script::ForkInheritsParentReading`].
    #[allow(dead_code)] // e2e_hermetic only; the module is shared by every e2e binary.
    pub async fn fork_inherits_parent_reading(final_text: impl Into<String>) -> io::Result<Self> {
        Self::spawn(Script::ForkInheritsParentReading {
            final_text: final_text.into(),
        })
        .await
    }

    /// One tool call per request in order, then `final_text` for every
    /// request after them — the scheduling scenarios (t-2901).
    #[allow(dead_code)] // e2e_hermetic only; the module is shared by every e2e binary.
    pub async fn tool_calls(
        calls: &[(&str, Value)],
        final_text: impl Into<String>,
    ) -> io::Result<Self> {
        Self::spawn_tool_calls(calls, final_text, false, None).await
    }

    /// Every one of `calls` in one message (their ids `toolu_at_once_<index>`),
    /// then `final_text`.
    #[allow(dead_code)] // cli_automation only; the module is shared by every e2e binary.
    pub async fn calls_at_once(calls: &[(&str, Value)], final_text: impl Into<String>) -> io::Result<Self> {
        let calls = calls.iter().map(|(name, input)| ((*name).to_string(), input.to_string())).collect();
        Self::spawn(Script::CallsAtOnce { calls, final_text: final_text.into() }).await
    }

    /// Like [`Self::tool_calls`], and also refuses any request whose paired
    /// `tool_use`/`tool_result` history does not match the exact prior
    /// scheduled calls in order with unique ids.
    #[allow(dead_code)] // e2e_hermetic only; the module is shared by every e2e binary.
    pub async fn tool_calls_strict(
        calls: &[(&str, Value)],
        final_text: impl Into<String>,
    ) -> io::Result<Self> {
        Self::spawn_tool_calls(calls, final_text, true, None).await
    }

    #[allow(dead_code)] // e2e_hermetic only; the module is shared by every e2e binary.
    pub async fn spawn_tool_calls(
        calls: &[(&str, Value)],
        final_text: impl Into<String>,
        strict_sequence: bool,
        first_reply: Option<Arc<Notify>>,
    ) -> io::Result<Self> {
        Self::spawn(Script::ToolCalls {
            calls: calls
                .iter()
                .map(|(name, input)| ((*name).to_string(), input.to_string()))
                .collect(),
            final_text: final_text.into(),
            strict_sequence,
            first_reply,
        })
        .await
    }

    /// Respond first with one message that writes `files` and then runs
    /// `command` (when given), then — after `hold` — with `final_text`.
    #[allow(dead_code)] // e2e_hermetic only
    pub async fn writes_then_bash(
        files: Vec<(String, String)>,
        command: Option<&str>,
        hold: Duration,
        final_text: impl Into<String>,
    ) -> io::Result<Self> {
        Self::spawn(Script::WritesThenBash {
            files,
            command: command.map(str::to_string),
            hold,
            door: None,
            final_text: final_text.into(),
        })
        .await
    }

    /// Respond first with one message that writes `files`, then with
    /// `final_text` once the test has called `door.notify_one()`.
    #[allow(dead_code)] // e2e_hermetic only
    pub async fn writes_then_answer_behind_door(
        files: Vec<(String, String)>,
        door: Arc<Notify>,
        final_text: impl Into<String>,
    ) -> io::Result<Self> {
        Self::spawn(Script::WritesThenBash {
            files,
            command: None,
            hold: Duration::ZERO,
            door: Some(door),
            final_text: final_text.into(),
        })
        .await
    }

    /// The URL consumed by `ANTHROPIC_BASE_URL`.
    #[must_use]
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Cumulative SSE usage emitted by the loopback service.
    #[allow(dead_code)] // quality_baseline only
    pub async fn usage(&self) -> [u64; 3] { *self.usage.lock().await }

    /// Bodies of POST requests in arrival order. A second turn must contain
    /// the tool results before the final scripted answer is accepted.
    pub async fn request_bodies(&self) -> Vec<String> {
        self.requests.lock().await.clone()
    }

    /// Answer the questions about words that wait for a running call.
    #[allow(dead_code)] // e2e_hermetic only; the module is shared by every e2e binary.
    pub async fn answer_beside(&self, answer: &str) {
        self.beside.lock().await.answer = Some(answer.to_string());
    }

    /// The bodies of those questions. [`Self::request_bodies`] has none of them.
    #[allow(dead_code)] // e2e_hermetic only; the module is shared by every e2e binary.
    pub async fn asked_beside(&self) -> Vec<String> {
        self.beside.lock().await.asked.clone()
    }

    /// What the server counted as the input of each POST it took, in arrival
    /// order: the figure a script that grows its context reports as
    /// `input_tokens` ([`provider_count`]). A scene that waits for a gate to
    /// fire on a count reads it to say how near the count came (t-81314).
    #[allow(dead_code)] // e2e_hermetic only; the module is shared by every e2e binary.
    pub async fn counted_input_tokens(&self) -> Vec<u64> {
        self.requests
            .lock()
            .await
            .iter()
            .map(|body| u64::from(provider_count(body)))
            .collect()
    }

    async fn spawn(script: Script) -> io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let requests = Arc::new(Mutex::new(Vec::new()));
        let usage = Arc::new(Mutex::new([0; 3]));
        let marks = Arc::new(std::sync::Mutex::new(Vec::new()));
        let response_usage = Arc::clone(&usage);
        let response_marks = Arc::clone(&marks);
        let (shutdown_tx, mut shutdown_rx) = oneshot::channel();
        let request_state = Arc::clone(&requests);
        let beside = Arc::new(Mutex::new(Beside::default()));
        let beside_state = Arc::clone(&beside);
        let join_handle = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut shutdown_rx => break,
                    accepted = listener.accept() => {
                        let Ok((socket, _)) = accepted else { break; };
                        let request_state = Arc::clone(&request_state);
                        let beside_state = Arc::clone(&beside_state);
                        let script = script.clone();
                        let response_usage = Arc::clone(&response_usage);
                        let response_marks = Arc::clone(&response_marks);
                        tokio::spawn(async move {
                            let _ = handle_connection(socket, request_state, beside_state, response_usage, response_marks, &script).await;
                        });
                    }
                }
            }
        });

        Ok(Self {
            base_url: format!("http://{address}"),
            requests,
            beside,
            usage,
            marks,
            shutdown: Some(shutdown_tx),
            join_handle,
        })
    }
}

impl Drop for ScriptedAnthropicService {
    fn drop(&mut self) {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        self.join_handle.abort();
    }
}

async fn handle_connection(
    mut socket: TcpStream,
    requests: Arc<Mutex<Vec<String>>>,
    beside: Arc<Mutex<Beside>>,
    usage: Arc<Mutex<[u64; 3]>>,
    marks: Arc<std::sync::Mutex<Vec<EventMark>>>,
    script: &Script,
) -> io::Result<()> {
    let (method, body) = read_http_request(&mut socket).await?;
    if body.contains(WORDS_BESIDE_A_CALL) {
        let answer = {
            let mut beside = beside.lock().await;
            beside.asked.push(body);
            beside.answer.clone()
        };
        let Some(answer) = answer else {
            return socket.read(&mut [0]).await.map(drop);
        };
        let answered = http_response("text/event-stream", &text_sse("msg_beside_a_call", &answer));
        socket.write_all(answered.as_bytes()).await?;
        return socket.flush().await;
    }
    if method.eq_ignore_ascii_case("POST") {
        let (request_index, response, (pieces, gap), refusal, hold, door, rendezvous) = {
            let mut captured = requests.lock().await;
            let request_index = captured.len();
            let response = script.response(request_index, &body);
            let pacing = script.pacing(request_index, &body);
            let refusal = script.refusal(request_index, &body);
            let hold = script.delay_before(request_index, &body);
            let door = script.door_before(request_index);
            let rendezvous = script.rendezvous(&body);
            captured.push(body);
            (request_index, response, pacing, refusal, hold, door, rendezvous)
        };
        if let Some(refusal) = refusal {
            socket.write_all(refusal.as_bytes()).await?;
            socket.flush().await?;
            return Ok(());
        }
        let mut emitted = [0_u64; 3];
        for line in response.lines().filter_map(|line| line.strip_prefix("data: ")) {
            if let Ok(event) = serde_json::from_str::<Value>(line) {
                let u = if event["type"] == "message_start" { &event["message"]["usage"] } else { &event["usage"] };
                for (index, key) in ["input_tokens", "output_tokens", "cache_read_input_tokens"].iter().enumerate() {
                    emitted[index] = emitted[index].max(u[key].as_u64().unwrap_or(0));
                }
            }
        }
        { let mut total = usage.lock().await; for (i, count) in emitted.iter().enumerate() { total[i] += count; } }
        if !hold.is_zero() {
            tokio::time::sleep(hold).await;
        }
        if let Some(door) = door {
            door.notified().await;
        }
        // After the lock: every connection runs on its own task, so a held
        // answer never keeps the other helper's request from arriving.
        if let Some((helper, first_requests)) = rendezvous {
            meet_every_helper(helper, &first_requests).await;
        }
        let framed = http_response("text/event-stream", &response);
        if let Some(event_gap) = script.event_gap() {
            // One write per SSE event, its instant kept: the head first, then
            // each `event:`/`data:` pair with the gap between them.
            let head_end = framed.find("\r\n\r\n").map_or(framed.len(), |at| at + 4);
            socket.write_all(&framed.as_bytes()[..head_end]).await?;
            socket.flush().await?;
            for (event_index, event) in framed[head_end..].split_inclusive("\n\n").enumerate() {
                if event_index > 0 {
                    tokio::time::sleep(event_gap).await;
                }
                marks
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(EventMark { request_index, event_index, at: std::time::Instant::now() });
                socket.write_all(event.as_bytes()).await?;
                socket.flush().await?;
            }
            return Ok(());
        }
        for (index, piece) in split_evenly(&framed, pieces).into_iter().enumerate() {
            if index > 0 {
                tokio::time::sleep(gap).await;
            }
            socket.write_all(piece.as_bytes()).await?;
            socket.flush().await?;
        }
    } else {
        // Some clients optimistically probe the endpoint with HEAD. It must
        // never consume a scripted POST response.
        socket
            .write_all(http_response("text/plain", "").as_bytes())
            .await?;
    }
    Ok(())
}

async fn read_http_request(socket: &mut TcpStream) -> io::Result<(String, String)> {
    let mut buffer = Vec::new();
    let header_end = loop {
        let mut chunk = [0_u8; 1024];
        let read = socket.read(&mut chunk).await?;
        if read == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "request closed before headers",
            ));
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(position) = find_header_end(&buffer) {
            break position;
        }
    };

    let header_text = String::from_utf8(buffer[..header_end].to_vec())
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
    let mut lines = header_text.split("\r\n");
    let request_line = lines
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing request line"))?;
    let method = request_line
        .split_whitespace()
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing method"))?
        .to_string();
    let mut content_length = 0_usize;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                content_length = value.trim().parse().map_err(|error| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("invalid content-length: {error}"),
                    )
                })?;
            }
        }
    }

    let mut body = buffer[header_end + 4..].to_vec();
    while body.len() < content_length {
        let mut chunk = vec![0_u8; content_length - body.len()];
        let read = socket.read(&mut chunk).await?;
        if read == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "request closed before body",
            ));
        }
        body.extend_from_slice(&chunk[..read]);
    }
    body.truncate(content_length);
    let body = String::from_utf8(body)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
    Ok((method, body))
}

/// Split a response into `pieces` writes on char boundaries.
///
/// The split is deliberately byte-arithmetic rather than SSE-aware: a client
/// that only parses whole events when they happen to arrive whole is a client
/// that will break on a real network, and this harness exists to catch that.
/// The marker the compaction system prompt opens with. Matching the real
/// constant's first sentence (rather than a shape guess) is what keeps a
/// summary request from being mistaken for an ordinary turn — which would end
/// a measurement with "compaction never fired" and no way to tell that apart
/// from a threshold that was set too high.
pub const COMPACTION_MARKER: &str = "You are summarizing a coding conversation";

/// The words a background command's completion opens its follow-up request
/// with (`runtime::background_log::notification_header`); the tools' own
/// descriptions speak of task notifications, never of this one.
const BACKGROUND_PROCESS_NOTICE: &str = "[task notification \u{2014} background process ";

/// Whether a request body is a compaction's summary round-trip — it carries
/// the compaction prompt, whose opening words are the same in every shape.
pub fn is_compaction_summary(request: &str) -> bool {
    request.contains(COMPACTION_MARKER)
}

fn split_evenly(body: &str, pieces: usize) -> Vec<&str> {
    if pieces <= 1 {
        return vec![body];
    }
    let mut out = Vec::with_capacity(pieces);
    let mut rest = body;
    for remaining in (1..=pieces).rev() {
        if rest.is_empty() {
            break;
        }
        let mut take = rest.len() / remaining;
        while take < rest.len() && !rest.is_char_boundary(take) {
            take += 1;
        }
        let (head, tail) = rest.split_at(take.min(rest.len()));
        out.push(head);
        rest = tail;
    }
    if !rest.is_empty() {
        out.push(rest);
    }
    out
}

fn find_header_end(bytes: &[u8]) -> Option<usize> {
    bytes.windows(4).position(|window| window == b"\r\n\r\n")
}

fn http_response(content_type: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 200 OK\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn provider_error_sse() -> String {
    let mut body = String::new();
    append_sse(&mut body, "error", &json!({"type":"error", "error":{"type":"invalid_request_error", "message":"scripted first-turn failure"}}));
    body
}

fn text_sse(message_id: &str, text: &str) -> String {
    text_sse_counted(message_id, text, 12)
}

/// [`text_sse`] reporting `input_tokens` of input on the answered request.
fn text_sse_counted(message_id: &str, text: &str, input_tokens: u32) -> String {
    let mut body = String::new();
    append_sse(
        &mut body,
        "message_start",
        &json!({
            "type": "message_start",
            "message": {
                "id": message_id,
                "type": "message",
                "role": "assistant",
                "content": [],
                "model": "claude-sonnet-4-6",
                "stop_reason": null,
                "stop_sequence": null,
                "usage": usage_json(input_tokens, 0)
            }
        }),
    );
    append_sse(
        &mut body,
        "content_block_start",
        &json!({
            "type": "content_block_start",
            "index": 0,
            "content_block": {"type": "text", "text": ""}
        }),
    );
    append_sse(
        &mut body,
        "content_block_delta",
        &json!({
            "type": "content_block_delta",
            "index": 0,
            "delta": {"type": "text_delta", "text": text}
        }),
    );
    append_sse(
        &mut body,
        "content_block_stop",
        &json!({"type": "content_block_stop", "index": 0}),
    );
    append_sse(
        &mut body,
        "message_delta",
        &json!({
            "type": "message_delta",
            "delta": {"stop_reason": "end_turn", "stop_sequence": null},
            "usage": usage_json(input_tokens, 8)
        }),
    );
    append_sse(&mut body, "message_stop", &json!({"type": "message_stop"}));
    body
}

/// Anthropic thinking: one `thinking` block whose deltas are `sentences`, a
/// signature, then the answer as a text block.
fn thinking_sse(message_id: &str, sentences: &[String], final_text: &str) -> String {
    let mut body = String::new();
    append_sse(
        &mut body,
        "message_start",
        &json!({
            "type": "message_start",
            "message": {
                "id": message_id,
                "type": "message",
                "role": "assistant",
                "content": [],
                "model": "claude-sonnet-4-6",
                "stop_reason": null,
                "stop_sequence": null,
                "usage": usage_json(12, 0)
            }
        }),
    );
    append_sse(
        &mut body,
        "content_block_start",
        &json!({
            "type": "content_block_start",
            "index": 0,
            "content_block": {"type": "thinking", "thinking": ""}
        }),
    );
    for sentence in sentences {
        append_sse(
            &mut body,
            "content_block_delta",
            &json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": {"type": "thinking_delta", "thinking": sentence}
            }),
        );
    }
    append_sse(
        &mut body,
        "content_block_delta",
        &json!({
            "type": "content_block_delta",
            "index": 0,
            "delta": {"type": "signature_delta", "signature": "e2e-signature"}
        }),
    );
    append_sse(
        &mut body,
        "content_block_stop",
        &json!({"type": "content_block_stop", "index": 0}),
    );
    append_sse(
        &mut body,
        "content_block_start",
        &json!({
            "type": "content_block_start",
            "index": 1,
            "content_block": {"type": "text", "text": ""}
        }),
    );
    append_sse(
        &mut body,
        "content_block_delta",
        &json!({
            "type": "content_block_delta",
            "index": 1,
            "delta": {"type": "text_delta", "text": final_text}
        }),
    );
    append_sse(
        &mut body,
        "content_block_stop",
        &json!({"type": "content_block_stop", "index": 1}),
    );
    append_sse(
        &mut body,
        "message_delta",
        &json!({
            "type": "message_delta",
            "delta": {"stop_reason": "end_turn", "stop_sequence": null},
            "usage": usage_json(12, 8)
        }),
    );
    append_sse(&mut body, "message_stop", &json!({"type": "message_stop"}));
    body
}

/// The same answer as [`text_sse`], but cut into `pieces` `text_delta` events
/// so a reader that dies partway through has seen a genuine prefix — one delta
/// carrying the whole answer would make the death all-or-nothing and the
/// variant under test would not exist.
fn dribbled_text_sse(message_id: &str, text: &str, pieces: usize) -> String {
    let mut body = String::new();
    append_sse(
        &mut body,
        "message_start",
        &json!({
            "type": "message_start",
            "message": {
                "id": message_id,
                "type": "message",
                "role": "assistant",
                "content": [],
                "model": "claude-sonnet-4-6",
                "stop_reason": null,
                "stop_sequence": null,
                "usage": usage_json(12, 0)
            }
        }),
    );
    append_sse(
        &mut body,
        "content_block_start",
        &json!({
            "type": "content_block_start",
            "index": 0,
            "content_block": {"type": "text", "text": ""}
        }),
    );
    for fragment in split_evenly(text, pieces.max(1)) {
        append_sse(
            &mut body,
            "content_block_delta",
            &json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": {"type": "text_delta", "text": fragment}
            }),
        );
    }
    append_sse(
        &mut body,
        "content_block_stop",
        &json!({"type": "content_block_stop", "index": 0}),
    );
    append_sse(
        &mut body,
        "message_delta",
        &json!({
            "type": "message_delta",
            "delta": {"stop_reason": "end_turn", "stop_sequence": null},
            "usage": usage_json(12, 8)
        }),
    );
    append_sse(&mut body, "message_stop", &json!({"type": "message_stop"}));
    body
}

/// One assistant message that stops on `tool_use`: the `message_start`, the
/// tool calls `tools` appends, the `message_delta` that ends the turn on tools,
/// and `message_stop` — the envelope every tool script shares.
fn tool_message_sse(message_id: &str, tools: impl FnOnce(&mut String)) -> String {
    tool_message_sse_counted(message_id, 12, tools)
}

/// [`tool_message_sse`] reporting `input_tokens` of input on the answered
/// request.
fn tool_message_sse_counted(message_id: &str, input_tokens: u32, tools: impl FnOnce(&mut String)) -> String {
    let mut body = String::new();
    append_sse(
        &mut body,
        "message_start",
        &json!({
            "type": "message_start",
            "message": {
                "id": message_id,
                "type": "message",
                "role": "assistant",
                "content": [],
                "model": "claude-sonnet-4-6",
                "stop_reason": null,
                "stop_sequence": null,
                "usage": usage_json(input_tokens, 0)
            }
        }),
    );
    tools(&mut body);
    append_sse(
        &mut body,
        "message_delta",
        &json!({
            "type": "message_delta",
            "delta": {"stop_reason": "tool_use", "stop_sequence": null},
            "usage": usage_json(input_tokens, 4)
        }),
    );
    append_sse(&mut body, "message_stop", &json!({"type": "message_stop"}));
    body
}

/// One `bash` call running exactly `command` — the test's own, so `json!`
/// does the escaping.
fn bash_sse(command: &str) -> String {
    let input = json!({"command": command, "timeout": 10_000}).to_string();
    tool_message_sse("msg_bash_command_tools", |body| {
        append_tool_use(body, 0, "toolu_bash_command_e2e", "bash", &input);
    })
}

fn background_bash_sse(command: &str) -> String {
    let input = json!({"command": command, "run_in_background": true}).to_string();
    tool_message_sse("msg_background_bash_tools", |body| {
        append_tool_use(body, 0, "toolu_background_bash_e2e", "bash", &input);
    })
}

fn bash_read_sse() -> String {
    tool_message_sse("msg_bash_read_tools", |body| {
        append_tool_use(
            body,
            0,
            "toolu_bash_e2e",
            "bash",
            r#"{"command":"printf 'bash deterministic'","timeout":1000}"#,
        );
        append_tool_use(
            body,
            1,
            "toolu_read_e2e",
            "read_file",
            r#"{"path":"fixture.txt"}"#,
        );
    })
}

/// One delegation, with the fields the cell is supposed to read: a
/// `description` that says what the child is for and a `subagent_type` that
/// says which harness. Everything else in the input is noise the cell used to
/// print instead.
fn spawn_sse() -> String {
    let input = json!({
        "allow_cross_provider": true,
        "description": "survey the fixture tree",
        "subagent_type": "general-purpose",
        "prompt": SPAWN_CHILD_PROMPT,
    })
    .to_string();
    tool_message_sse("msg_spawn_tools", |body| {
        append_tool_use(body, 0, "toolu_spawn_e2e", "Agent", &input);
    })
}

/// What [`spawn_sse`] asks of the child. It stands in a USER text block only
/// of the child's requests; the parent carries it inside a `tool_use` input.
const SPAWN_CHILD_PROMPT: &str = "look around and report";

/// The read a [`Script::SpawnChildAnswersLate`] child makes first.
const SPAWN_CHILD_READ_ID: &str = "toolu_spawn_child_read";

/// One assistant message announcing `files` with `write_file` and, after them,
/// `command` with `bash`: see [`Script::WritesThenBash`].
fn writes_then_bash_sse(files: &[(String, String)], command: Option<&str>) -> String {
    tool_message_sse("msg_writes_then_bash", |body| {
        for (index, (path, content)) in files.iter().enumerate() {
            let input = json!({"path": path, "content": content}).to_string();
            append_tool_use(body, index, &format!("toolu_write_{index}"), "write_file", &input);
        }
        if let Some(command) = command {
            let input = json!({"command": command, "timeout": 10_000}).to_string();
            append_tool_use(body, files.len(), "toolu_bash_after_writes", "bash", &input);
        }
    })
}

/// One assistant message with every one of `calls`: see
/// [`Script::CallsAtOnce`].
fn calls_at_once_sse(calls: &[(String, String)]) -> String {
    tool_message_sse("msg_calls_at_once", |body| {
        for (index, (name, input)) in calls.iter().enumerate() {
            append_tool_use(body, index, &format!("toolu_at_once_{index}"), name, input);
        }
    })
}

/// The parent's requests get `final_text`, and the child a read and then its
/// last answer.
fn spawn_child_answers_late_response(request: &str, final_text: &str) -> String {
    if is_spawn_childs_last_request(request) {
        return text_sse("msg_spawn_child_final", "### Survey\n\n- reported\n");
    }
    if is_spawn_child_request(request) {
        return read_fixture_sse("msg_spawn_child_reads", SPAWN_CHILD_READ_ID);
    }
    text_sse("msg_spawn_final", final_text)
}

fn is_spawn_child_request(request: &str) -> bool {
    serde_json::from_str::<Value>(request)
        .is_ok_and(|body| user_text_contains(&body, SPAWN_CHILD_PROMPT))
}

/// The child's request that already carries its read: the one whose answer
/// ends the run.
fn is_spawn_childs_last_request(request: &str) -> bool {
    is_spawn_child_request(request)
        && serde_json::from_str::<Value>(request)
            .is_ok_and(|body| has_tool_result_id(&body, SPAWN_CHILD_READ_ID))
}

/// The helpers a [`Script::WorkflowTwoHelpers`] fans out to: the marker each
/// one's prompt carries and the id its tool and message are named by.
const WORKFLOW_HELPERS: [(&str, &str); 2] = [
    ("WORKFLOW_HELPER_ALPHA", "alpha"),
    ("WORKFLOW_HELPER_BETA", "beta"),
];

/// The helper whose first request a late [`Script::WorkflowTwoHelpers`]
/// holds back.
const LATE_WORKFLOW_HELPER: &str = WORKFLOW_HELPERS[1].1;

/// Half the test's 20 s waits: a helper that never asks still ends the test on its own assertion.
pub const HELPER_RENDEZVOUS_DEADLINE: Duration = Duration::from_secs(10);

/// Count `helper`'s first request in, then wait until every helper's has
/// come or [`HELPER_RENDEZVOUS_DEADLINE`] has passed.
async fn meet_every_helper(
    helper: &'static str,
    first_requests: &watch::Sender<BTreeSet<&'static str>>,
) {
    let mut arrivals = first_requests.subscribe();
    first_requests.send_modify(|arrived| {
        arrived.insert(helper);
    });
    let everyone = arrivals.wait_for(|arrived| arrived.len() == WORKFLOW_HELPERS.len());
    let _ = tokio::time::timeout(HELPER_RENDEZVOUS_DEADLINE, everyone).await;
}

/// The helper whose FIRST request `request` is — its prompt and no `bash` of
/// its own yet — or `None` for the parent's requests and a helper's later ones.
fn workflow_helper_first_request(request: &str) -> Option<&'static str> {
    if request_contains_tool(request, "Workflow") || request_contains_tool(request, "bash") {
        return None;
    }
    WORKFLOW_HELPERS
        .iter()
        .find(|(marker, _)| request.contains(marker))
        .map(|(_, id)| *id)
}

fn workflow_two_helpers_response(request_index: usize, request: &str, final_text: &str) -> String {
    if request_contains_tool(request, "Workflow") {
        return text_sse("msg_workflow_parent_final", final_text);
    }
    for (marker, id) in WORKFLOW_HELPERS {
        if request.contains(marker) {
            return if request_contains_tool(request, "bash") {
                text_sse(
                    &format!("msg_workflow_{id}_final"),
                    &format!("{marker} finished\n"),
                )
            } else {
                bash_sse_for(
                    &format!("toolu_workflow_{id}"),
                    &format!("sleep 3 && printf '{id} done'"),
                )
            };
        }
    }
    if request_index == 0 {
        return workflow_two_helpers_sse();
    }
    text_sse("msg_workflow_fallback", final_text)
}

fn workflow_two_helpers_sse() -> String {
    let input = json!({
        "name": "two helper e2e",
        "phases": [{
            "id": "inspect",
            "fanout": ["ALPHA", "BETA"],
            "prompt": "WORKFLOW_HELPER_{item}",
            "model": "claude-sonnet-4-6"
        }]
    })
    .to_string();
    tool_message_sse("msg_workflow_tools", |body| {
        append_tool_use(body, 0, "toolu_workflow_e2e", "Workflow", &input);
    })
}

fn bash_sse_for(id: &str, command: &str) -> String {
    bash_sse_counted(id, command, 12)
}

/// [`bash_sse_for`] reporting `input_tokens` of input on the answered request.
fn bash_sse_counted(id: &str, command: &str, input_tokens: u32) -> String {
    let input = json!({"command": command, "timeout": 10_000}).to_string();
    tool_message_sse_counted(&format!("msg_{id}"), input_tokens, |body| {
        append_tool_use(body, 0, id, "bash", &input);
    })
}

/// Whether `request`'s history holds a call to `tool`, under any name the tool
/// answers to: the script calls `read_file`, and zo shows the model its own
/// call again as `Read` (`core_types::tool_names`, t-96186).
fn request_contains_tool(request: &str, tool: &str) -> bool {
    fn contains(value: &Value, tool: &str) -> bool {
        match value {
            Value::Object(object) => {
                (object.get("type").and_then(Value::as_str) == Some("tool_use")
                    && object
                        .get("name")
                        .and_then(Value::as_str)
                        .is_some_and(|name| tool_key(name) == tool))
                    || object.values().any(|value| contains(value, tool))
            }
            Value::Array(values) => values.iter().any(|value| contains(value, tool)),
            _ => false,
        }
    }

    let tool = tool_key(tool);
    serde_json::from_str::<Value>(request)
        .ok()
        .is_some_and(|value| contains(&value, &tool))
}

/// A tool call that keeps the turn busy for seconds, so a test can type into a
/// running turn the way a person does.
fn slow_tool_sse() -> String {
    tool_message_sse("msg_slow_tools", |body| {
        append_tool_use(
            body,
            0,
            "toolu_slow_e2e",
            "bash",
            r#"{"command":"sleep 3 && printf 'slow done'","timeout":20000}"#,
        );
    })
}

/// A tool call nobody is meant to see finish. `sleep <seconds>` parks the turn
/// between the persisted `tool_use` and any result, which is the exact state a
/// killed zo leaves in the transcript.
fn parked_tool_sse(seconds: u32) -> String {
    tool_message_sse("msg_parked_tools", |body| {
        append_tool_use(
            body,
            0,
            "toolu_parked_e2e",
            "bash",
            &format!(
                r#"{{"command":"sleep {seconds} && printf 'parked done'","timeout":{}}}"#,
                u64::from(seconds) * 1_000 + 10_000
            ),
        );
    })
}

/// A tool call that ends only once the test lets it go. Its own timeout is
/// far past any test's bound, so nothing but the test or a cancelled turn
/// ends it.
fn held_tool_sse(hold: &Path) -> String {
    let hold = hold.display();
    let command = format!(
        "echo $$ > '{hold}/pid' && touch '{hold}/started' && \
         while [ ! -e '{hold}/release' ]; do sleep 0.1; done && printf 'held done'"
    );
    let input = json!({"command": command, "timeout": 120_000}).to_string();
    tool_message_sse("msg_held_tools", |body| {
        append_tool_use(body, 0, "toolu_held_e2e", "bash", &input);
    })
}

fn append_tool_use(buffer: &mut String, index: usize, id: &str, name: &str, input: &str) {
    append_sse(
        buffer,
        "content_block_start",
        &json!({
            "type": "content_block_start",
            "index": index,
            "content_block": {"type": "tool_use", "id": id, "name": name, "input": {}}
        }),
    );
    append_sse(
        buffer,
        "content_block_delta",
        &json!({
            "type": "content_block_delta",
            "index": index,
            "delta": {"type": "input_json_delta", "partial_json": input}
        }),
    );
    append_sse(
        buffer,
        "content_block_stop",
        &json!({"type": "content_block_stop", "index": index}),
    );
}

fn append_sse(buffer: &mut String, event: &str, payload: &Value) {
    use std::fmt::Write as _;
    writeln!(buffer, "event: {event}").expect("event write should succeed");
    writeln!(buffer, "data: {payload}").expect("payload write should succeed");
    buffer.push('\n');
}

/// What a provider counts for `request`: the whole body it was sent — the
/// system prompt, the tool definitions and every message — at four bytes a
/// token, the unit zo's own estimate counts in. A script whose turn grows its
/// context reports this, so the count grows with the conversation as a real
/// provider's does; a flat count says the request did not grow.
fn provider_count(request: &str) -> u32 {
    u32::try_from(request.len() / 4).unwrap_or(u32::MAX)
}

fn usage_json(input_tokens: u32, output_tokens: u32) -> Value {
    json!({
        "input_tokens": input_tokens,
        "cache_creation_input_tokens": 0,
        "cache_read_input_tokens": 0,
        "output_tokens": output_tokens
    })
}

fn baseline_response(task: &str, root: &str, patch: &str, request: &str) -> String {
    let quote = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    let call = |id: &str, name: &str, input: Value| {
        tool_message_sse(id, |body| append_tool_use(body, 0, id, name, &input.to_string()))
    };
    if task == "Q2" {
        if request_contains_tool(request, "Agent") {
            if request.contains("BASELINE_CHILD_BETA") {
                let parsed: Value = serde_json::from_str(request).unwrap();
                let mut receipts = Vec::new();
                for message in parsed["messages"].as_array().into_iter().flatten() {
                    for block in message["content"].as_array().into_iter().flatten() {
                        if block["type"] == "tool_result" {
                            if let Some(text) = block["content"][0]["text"].as_str() {
                                if let Ok(value) = serde_json::from_str::<Value>(text) {
                                    if value["status"] == "completed" {
                                        if let Some(id) = value["agentId"].as_str() { receipts.push(id.to_owned()); }
                                    }
                                }
                            }
                        }
                    }
                }
                return text_sse("baseline_done", &format!("BASELINE_DONE: {}", receipts.join(", ")));
            }
            return call("BASELINE_CHILD_BETA", "Agent", json!({"description":"BASELINE_CHILD_BETA","subagent_type":"general-purpose","prompt":"BASELINE_CHILD_BETA: fix your assigned file","model":"claude-sonnet-4-6","background":false}));
        }
        for (marker, path, source) in [
            ("BASELINE_CHILD_ALPHA", "js/alpha.mjs", "export const double = (n) => n * 2;\n"),
            ("BASELINE_CHILD_BETA", "js/beta.mjs", "export const isEven = (n) => n % 2 === 0;\n"),
        ] {
            if request.contains(marker) {
                if !request_contains_tool(request, "read_file") {
                    return call(&format!("{marker}_READ"), "read_file", json!({"path":format!("{root}/repo/{path}")}));
                }
                return if request_contains_tool(request, "write_file") {
                    text_sse(marker, &format!("{marker} completed {path}"))
                } else {
                    call(&format!("{marker}_WRITE"), "write_file", json!({"path":format!("{root}/repo/{path}"),"content":source}))
                };
            }
        }
        return call("BASELINE_CHILD_ALPHA", "Agent", json!({"description":"BASELINE_CHILD_ALPHA","subagent_type":"general-purpose","prompt":"BASELINE_CHILD_ALPHA: fix your assigned file","model":"claude-sonnet-4-6","background":false}));
    }
    if task == "Q4" && !request_contains_tool(request, "EnterWorktree") {
        return call("baseline_enter", "EnterWorktree", json!({"path":format!("{root}/worktree"),"branch":"baseline-fix"}));
    }
    if !request.contains("baseline_fix") {
        let mut command = format!("git apply {}", quote(patch));
        if task == "Q4" { command.push_str(" && git add src/lib.rs && git -c commit.gpgsign=false commit -m 'Fix inclusive range'"); }
        if task == "Q6" {
            let helper = std::path::Path::new(patch).parent().unwrap().parent().unwrap().join("window-tools.mjs");
            let _ = write!(command, " && node {} handoff {}", quote(&helper.to_string_lossy()), quote(root));
        }
        return call("baseline_fix", "bash", json!({"command":command,"timeout":30000}));
    }
    text_sse("baseline_done", "BASELINE_DONE")
}

/* ---- the fork scenario (t-2875) ---- */

/// The question both children are asked. It sits in a USER text block only
/// in a child's transcript — the parent carries it inside a `tool_use` input.
#[allow(dead_code)] // e2e_hermetic only; the module is shared by every e2e binary.
pub const FORK_QUESTION: &str =
    "FORK_QUESTION: what is the marker line in fixture.txt? Answer with the marker only.";
/// The line the parent's `read_file` brings into its context.
#[allow(dead_code)]
pub const FORK_FIXTURE_MARKER: &str = "FIXTURE_MARKER_FOR_FORK";
/// The parent's own `read_file` call.
#[allow(dead_code)]
pub const PARENT_READ_ID: &str = "toolu_parent_read_e2e";
/// The parent's `Agent{subagent_type: "fork"}` call.
#[allow(dead_code)]
pub const FORK_SPAWN_ID: &str = "toolu_fork_spawn_e2e";
/// The parent's plain `Agent{subagent_type: "general-purpose"}` call.
#[allow(dead_code)]
pub const PLAIN_SPAWN_ID: &str = "toolu_plain_spawn_e2e";
/// A child's `read_file` — the road a child takes when its context does not
/// already hold the marker.
#[allow(dead_code)]
pub const CHILD_READ_ID: &str = "toolu_child_read_e2e";
/// The answer of a child whose context already held the marker (no tool).
#[allow(dead_code)]
pub const FORK_ANSWER_FROM_CONTEXT: &str = "FORK_ANSWER_FROM_CONTEXT";
/// The answer of a child that had to read the file first.
#[allow(dead_code)]
pub const FORK_ANSWER_AFTER_READ: &str = "FORK_ANSWER_AFTER_READ";
/// The `model` the fork call names — and a fork must ignore (CC contract:
/// a fork runs on the parent's model). Same family as the parent, so the
/// scenario proves "ignored", not "refused".
#[allow(dead_code)]
pub const FORK_IGNORED_MODEL: &str = "claude-haiku-4-5";

fn fork_inherits_response(request: &str, final_text: &str) -> String {
    let Ok(body) = serde_json::from_str::<Value>(request) else {
        return text_sse("msg_fork_bad_request", "UNEXPECTED: the request body is not JSON\n");
    };
    if user_text_contains(&body, FORK_QUESTION) {
        // A child's turn. One that already read answers; one whose context
        // holds the marker answers without a tool; the rest read first.
        if has_tool_result_id(&body, CHILD_READ_ID) {
            return text_sse("msg_child_after_read", &format!("{FORK_ANSWER_AFTER_READ}\n"));
        }
        if body_text_contains(&body, FORK_FIXTURE_MARKER) {
            return text_sse("msg_fork_from_context", &format!("{FORK_ANSWER_FROM_CONTEXT}\n"));
        }
        return read_fixture_sse("msg_child_reads", CHILD_READ_ID);
    }
    // The parent: read, fork, delegate plainly, close.
    if !has_tool_result_id(&body, PARENT_READ_ID) {
        return read_fixture_sse("msg_parent_reads", PARENT_READ_ID);
    }
    if !has_tool_result_id(&body, FORK_SPAWN_ID) {
        return agent_spawn_sse("msg_parent_forks", FORK_SPAWN_ID, "fork", Some(FORK_IGNORED_MODEL));
    }
    if !has_tool_result_id(&body, PLAIN_SPAWN_ID) {
        return agent_spawn_sse("msg_parent_delegates", PLAIN_SPAWN_ID, "general-purpose", None);
    }
    text_sse("msg_fork_scenario_final", final_text)
}

/// One `read_file` of the workspace fixture under `tool_use_id`.
fn read_fixture_sse(message_id: &str, tool_use_id: &str) -> String {
    tool_message_sse(message_id, |body| {
        append_tool_use(body, 0, tool_use_id, "read_file", r#"{"path":"fixture.txt"}"#);
    })
}

/// One blocking `Agent` call asking [`FORK_QUESTION`] of `subagent_type`,
/// naming `model` when the scenario wants an override on the wire.
fn agent_spawn_sse(
    message_id: &str,
    tool_use_id: &str,
    subagent_type: &str,
    model: Option<&str>,
) -> String {
    let mut input = json!({
        "description": "answer the fixture question",
        "subagent_type": subagent_type,
        "prompt": FORK_QUESTION,
        "background": false,
    });
    if let Some(model) = model {
        input["model"] = json!(model);
    }
    let input = input.to_string();
    tool_message_sse(message_id, |body| {
        append_tool_use(body, 0, tool_use_id, "Agent", &input);
    })
}

/// The `messages` of an Anthropic request body.
fn messages_of(body: &Value) -> &[Value] {
    body["messages"].as_array().map_or(&[], Vec::as_slice)
}

/// Whether any USER message carries `needle` in a plain text block (or a
/// bare string content). A `tool_use` input or a `tool_result` body does not
/// count — that is what tells a child's transcript from its parent's.
#[allow(dead_code)] // e2e_hermetic only; the module is shared by every e2e binary.
pub fn user_text_contains(body: &Value, needle: &str) -> bool {
    messages_of(body)
        .iter()
        .filter(|message| message["role"] == "user")
        .any(|message| match &message["content"] {
            Value::String(text) => text.contains(needle),
            Value::Array(blocks) => blocks.iter().any(|block| {
                block["type"] == "text" && block["text"].as_str().is_some_and(|text| text.contains(needle))
            }),
            _ => false,
        })
}

/// Whether the transcript already carries a `tool_result` for `tool_use_id`.
#[allow(dead_code)] // e2e_hermetic only; the module is shared by every e2e binary.
pub fn has_tool_result_id(body: &Value, tool_use_id: &str) -> bool {
    messages_of(body).iter().any(|message| {
        message["content"].as_array().is_some_and(|blocks| {
            blocks
                .iter()
                .any(|block| block["type"] == "tool_result" && block["tool_use_id"] == tool_use_id)
        })
    })
}

/// Whether `needle` appears in any text the model was shown in `messages`:
/// text blocks, and `tool_result` bodies (a string or text blocks).
#[allow(dead_code)] // e2e_hermetic only; the module is shared by every e2e binary.
pub fn body_text_contains(body: &Value, needle: &str) -> bool {
    fn text_of(value: &Value) -> Vec<&str> {
        match value {
            Value::String(text) => vec![text.as_str()],
            Value::Array(blocks) => blocks.iter().flat_map(text_of).collect(),
            Value::Object(object) => {
                let mut found: Vec<&str> = object.get("text").and_then(Value::as_str).into_iter().collect();
                if let Some(content) = object.get("content") {
                    found.extend(text_of(content));
                }
                found
            }
            _ => Vec::new(),
        }
    }
    messages_of(body)
        .iter()
        .flat_map(|message| text_of(&message["content"]))
        .any(|text| text.contains(needle))
}

pub fn bad_request_refusal(message: &str) -> String {
    let body = json!({
        "type": "error",
        "error": {
            "type": "invalid_request_error",
            "message": message,
        },
    })
    .to_string();
    format!(
        "HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )
}

/// Validate Anthropic wire `tool_use`/`tool_result` pairing across `messages`:
/// every `assistant` message with `tool_use` blocks must be immediately
/// followed by a `user` message whose leading `tool_result` blocks match those
/// `tool_use` ids in exact count and order, with no missing, duplicate, or
/// stray `tool_result` blocks. Returns every paired id in message order.
#[allow(dead_code)] // e2e_hermetic only; the module is shared by every e2e binary.
pub fn validate_tool_call_pairs(body: &Value) -> Result<Vec<String>, String> {
    let Some(messages) = body["messages"].as_array() else {
        return Err("request body is missing messages array".to_string());
    };
    let mut paired_ids = Vec::new();
    let mut index = 0;
    while index < messages.len() {
        let message = &messages[index];
        let role = message["role"].as_str().unwrap_or("");
        let blocks: &[Value] = message["content"].as_array().map_or(&[], Vec::as_slice);
        if role == "assistant" {
            let mut use_ids = Vec::new();
            let mut seen_in_message = BTreeSet::new();
            for block in blocks {
                match block["type"].as_str() {
                    Some("tool_result") => {
                        return Err(format!("assistant message {index} contains a tool_result block"));
                    }
                    Some("tool_use") => {
                        let id = block["id"]
                            .as_str()
                            .filter(|id| !id.is_empty())
                            .ok_or_else(|| format!("assistant message {index} has a tool_use without id"))?;
                        if !seen_in_message.insert(id) {
                            return Err(format!("assistant message {index} duplicates tool_use id {id:?}"));
                        }
                        use_ids.push(id.to_string());
                    }
                    _ => {}
                }
            }
            if !use_ids.is_empty() {
                validate_following_tool_results(messages, index, &use_ids)?;
                paired_ids.extend(use_ids);
                index += 2;
                continue;
            }
        } else {
            for block in blocks {
                match block["type"].as_str() {
                    Some("tool_use") => {
                        return Err(format!(
                            "non-assistant message {index} ({role:?}) contains a tool_use block"
                        ));
                    }
                    Some("tool_result") => {
                        return Err(format!(
                            "message {index} ({role:?}) contains a stray tool_result without a preceding tool_use"
                        ));
                    }
                    _ => {}
                }
            }
        }
        index += 1;
    }
    Ok(paired_ids)
}

fn validate_following_tool_results(
    messages: &[Value],
    assistant_index: usize,
    use_ids: &[String],
) -> Result<(), String> {
    let Some(next) = messages.get(assistant_index + 1) else {
        return Err(format!(
            "tool_use ids were found without tool_result blocks immediately after: {use_ids:?}"
        ));
    };
    if next["role"].as_str() != Some("user") {
        return Err(format!(
            "tool_use message {assistant_index} is not followed by a user message (found {:?})",
            next["role"]
        ));
    }
    let next_index = assistant_index + 1;
    let next_blocks: &[Value] = next["content"].as_array().map_or(&[], Vec::as_slice);
    let mut result_ids = Vec::new();
    let mut seen_results = BTreeSet::new();
    let mut saw_non_result = false;
    for block in next_blocks {
        match block["type"].as_str() {
            Some("tool_use") => {
                return Err(format!("user message {next_index} contains a tool_use block"));
            }
            Some("tool_result") => {
                if saw_non_result {
                    return Err(format!(
                        "user message {next_index} has a tool_result block after non-tool_result content"
                    ));
                }
                let id = block["tool_use_id"]
                    .as_str()
                    .filter(|id| !id.is_empty())
                    .ok_or_else(|| {
                        format!("user message {next_index} has a tool_result without tool_use_id")
                    })?;
                if !seen_results.insert(id) {
                    return Err(format!(
                        "user message {next_index} duplicates tool_result id {id:?}"
                    ));
                }
                result_ids.push(id.to_string());
            }
            _ => {
                saw_non_result = true;
            }
        }
    }
    if result_ids.as_slice() != use_ids {
        return Err(format!(
            "tool_result ids {result_ids:?} after message {assistant_index} do not match tool_use ids {use_ids:?}"
        ));
    }
    Ok(())
}
