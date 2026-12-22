//! The phone sees structured conversation records, never a PTY or a file
//! named by its caller. Only the opaque tag of a work identity leaves the PC.
use std::sync::Arc;

use serde::Serialize;
use serde_json::{Value, json};
use tauri::{AppHandle, Manager as _};
use zerocode_core::transcript::{self, TranscriptTurn};
use zerocode_shell_state::AppState;

use super::instruction::{Seat, Unready};
use super::pending::{Pending, Reply};
use super::server::AnswerOutcome;
use super::server::{InstructOutcome, PaneView};
use super::{agent_rows, heard_of, raw_of, seat_now, view};
use crate::ShellStateExt as _;
use crate::cmd::terminal::{self, LogRead};
use crate::wire_runtime::{WireSession, WireState};

mod orca;

/// A few live text blocks can sit beside a historical page. Leave headroom
/// under the app's 1 MiB response limit even for JSON escape expansion.
pub(super) const PAGE_BYTES: usize = 384 * 1024;
const TITLE_CHARS: usize = 96;
const PREVIEW_CHARS: usize = TITLE_CHARS * 2;
pub(super) const MESSAGE_CHARS: usize = 12_000;
const TOOL_INPUT_CHARS: usize = 4096;
const TOOL_NAME_CHARS: usize = 80;
const FILE_NAME_CHARS: usize = 120;
const DIFF_ROWS: usize = 160;
const DIFF_COLUMNS: usize = 320;
const FILES_PER_EDIT: usize = 12;

pub(super) struct Work {
    pub pane: PaneView,
    pub identity: String,
    pub info: Info,
    pub send: Option<Seat>,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Info {
    pub seat: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(super) read_only: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) instruct_blocked: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) request: Option<Pending>,
    title: String,
    latest: String,
    at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    parent: Option<String>,
    steer: bool,
}

pub(super) fn clean(text: &str, cap: usize) -> String {
    let masked =
        zerocode_core::private_data::mask(&zerocode_core::credential::mask_values(text)).text;
    let mut chars = masked
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'));
    let mut result: String = chars.by_ref().take(cap).collect();
    if chars.next().is_some() {
        result.push('…');
    }
    result
}

fn title(text: Option<&str>) -> String {
    text.map(|s| s.strip_prefix(super::workspace::PROMPT_PREFIX).unwrap_or(s))
        .and_then(transcript::prompt_line)
        .map(|s| clean(&s, TITLE_CHARS))
        .unwrap_or_default()
}

pub(super) fn list(app: &AppHandle) -> Vec<Work> {
    let state = app.state::<AppState>();
    let mut rows: Vec<_> = agent_rows(app)
        .into_iter()
        .filter_map(|row| {
            let a = &row.agent;
            let term = a.term;
            let task = row.task.as_deref();
            let raw = raw_of(a, row.worktree.as_deref(), task);
            let (identity, has_session) = pane_identity(&state, &row);
            let steer = steer_seat(&state, &row, &identity);
            let steering = steer.is_some();
            let available =
                steer.map_or_else(|| seat_now(&state, a, task, heard_of(&state, term)), Ok);
            let instruct_blocked = available.as_ref().err().map(|reason| reason.word());
            let send = available.ok().filter(|s| s.identity == identity);
            let mut pane = match view::project(&raw) {
                Some(pane) => pane,
                None if has_session || send.is_some() => view::resting(&raw),
                None => return None,
            };
            let request = zo_request(&state, &row, &pane).map(|(_, prompt)| prompt.request);
            if let Some(current) = &request {
                pane.waiting = Some(current.waiting());
            }
            let info = Info {
                request,
                model: row.model.as_deref().map(|id| clean(id, TITLE_CHARS)),
                title: title(a.you.as_deref()),
                latest: if a.approval.is_some() || a.ask.is_some() || a.ask_prompt.is_some() {
                    String::new()
                } else {
                    clean(a.said.as_deref().unwrap_or_default(), PREVIEW_CHARS)
                },
                at: a.at,
                parent: a.parent.map(|p| format!("term-{p}")),
                steer: steering,
                instruct_blocked,
                ..Info::default()
            };
            Some(Work {
                pane,
                identity,
                info,
                send,
            })
        })
        .collect();
    for wire in state.shell_runtime().wires.held() {
        if let Some(work) = wire_work(&wire) {
            rows.push(work);
        }
    }
    rows.extend(orca::shared());
    rows
}

/// An instruction for a running turn must never fall through to the idle
/// prompt door. The IDE's steering door also rechecks the ledger and input.
fn steer_seat(state: &AppState, row: &super::AgentRow, identity: &str) -> Option<Seat> {
    let a = &row.agent;
    let (word, since) = heard_of(state, a.term)?;
    if word != zerocode_core::hook::HookState::Working
        || row.task.is_some()
        || a.approval.is_some()
        || a.ask.is_some()
        || a.ask_prompt.is_some()
        || !a.ledger.is_empty()
        || state.shell_panes().contains(&a.term)
        || terminal::launch_of(state, a.term).is_none()
        || super::line_taken(state, a.term)
        || crate::human_input::line_of(a.term).0
    {
        return None;
    }
    zerocode_core::agent::agent_voice(a.agent).steer_road?;
    Some(Seat {
        now: json!([identity, "steer", since]).to_string(),
        identity: identity.to_owned(),
    })
}

fn pane_identity(state: &AppState, row: &super::AgentRow) -> (String, bool) {
    let term = row.agent.term;
    let launch = terminal::launch_of(state, term);
    let session = state.pane_sessions().get(&term).map(|s| s.id.clone());
    let identity = super::instruction::identity(
        term,
        row.agent.agent,
        launch,
        session.as_deref(),
        row.task.as_deref(),
    );
    (identity.to_string(), session.is_some())
}

pub(super) fn current_steer(state: &AppState, row: &super::AgentRow) -> Option<Seat> {
    let (identity, _) = pane_identity(state, row);
    steer_seat(state, row, &identity)
}

fn wire_identity(wire: &WireSession, state: &WireState) -> String {
    json!(["wire", wire.id, wire.agent, state.thread, state.account]).to_string()
}

// A phone allowed to start a chat can see its status while the separate
// review grant is off. Do not project titles, text, keys or internal wires.
pub(super) fn chat_panes(state: &AppState) -> Vec<PaneView> {
    state
        .shell_runtime()
        .wires
        .held()
        .into_iter()
        .filter_map(|wire| {
            let held = wire.state.lock().ok()?;
            wire_view(&wire, &held)
        })
        .collect()
}

fn wire_view(wire: &WireSession, state: &WireState) -> Option<PaneView> {
    let (rows, _) = state.work_turns()?;
    let waiting = !state.asks.is_empty() || state.status == "asking";
    let group = match state.status {
        _ if waiting => "attention",
        "working" | "starting" => "working",
        "idle" if rows.is_empty() => "idle",
        _ => "done",
    };
    Some(PaneView {
        id: format!("wire-{}", wire.id),
        agent: wire.agent.clone(),
        name: view::place_of(state.cwd.as_deref().unwrap_or_default()),
        task: None,
        group,
        waiting: waiting.then(|| match state.asks.first().map(|ask| ask.kind) {
            Some("question") => "question",
            _ => "permission",
        }),
        since_ms: rows
            .iter()
            .rev()
            .find_map(|r| r.turn.at_ms)
            .unwrap_or_default(),
        question: None,
    })
}

fn wire_work(wire: &WireSession) -> Option<Work> {
    let state = wire.state.lock().ok()?;
    let pane = wire_view(wire, &state)?;
    let (rows, next) = state.work_turns()?;
    let identity = wire_identity(wire, &state);
    let waiting = pane.waiting.is_some();
    let steer = !waiting && state.status == "working" && wire.protocol.steers();
    let send = (!waiting && (steer || state.status == "idle")).then(|| Seat {
        now: json!([identity, state.status, state.turn, next]).to_string(),
        identity: identity.clone(),
    });
    let last = |role: &str| {
        rows.iter()
            .rev()
            .find(|r| r.turn.role == role)
            .map(|r| &r.turn)
    };
    let info = Info {
        request: state.asks.first().and_then(Pending::wire),
        model: state.model.as_deref().map(|id| clean(id, TITLE_CHARS)),
        title: title(last("user").map(|t| t.text.as_str())),
        latest: clean(last("assistant").map_or("", |t| &t.text), PREVIEW_CHARS),
        at: pane.since_ms,
        steer,
        instruct_blocked: send.is_none().then_some(if waiting {
            Unready::Waiting.word()
        } else if matches!(state.status, "working" | "starting") {
            Unready::Busy.word()
        } else {
            Unready::Ended.word()
        }),
        ..Info::default()
    };
    Some(Work {
        pane,
        identity,
        info,
        send,
    })
}

fn wire_of(app: &AppHandle, pane: &str) -> Option<Arc<WireSession>> {
    let id = pane.strip_prefix("wire-")?.parse().ok()?;
    if pane != format!("wire-{id}") {
        return None;
    }
    app.state::<AppState>().shell_runtime().wires.get(id).ok()
}

fn zo_request(
    state: &AppState,
    row: &super::AgentRow,
    pane: &PaneView,
) -> Option<(String, super::pending::ZoPrompt)> {
    let agent = &row.agent;
    if agent.agent != "zo"
        || pane.group != "attention"
        || agent.approval.is_some()
        || pane.question.is_some()
        || state.shell_panes().contains(&agent.term)
        || terminal::launch_of(state, agent.term).is_none()
    {
        return None;
    }
    crate::zo_integration_runtime::phone_prompt(state, agent.term)
}

pub(super) fn answer_request(
    app: &AppHandle,
    pane: &str,
    selections: &[zerocode_core::ask::AskSelection],
    valid: &dyn Fn(&str) -> bool,
) -> AnswerOutcome {
    use AnswerOutcome::{Answered, InvalidAnswer, QuestionChanged};
    if let Some(wire) = wire_of(app, pane) {
        let snapshot = || {
            let state = wire.state.lock().ok()?;
            state.work_turns()?;
            let ask = state.asks.first()?;
            Some((
                wire_identity(&wire, &state),
                ask.id.clone(),
                ask.phone_id,
                Pending::wire(ask)?,
            ))
        };
        let Some((identity, id, instance, request)) = snapshot() else {
            return QuestionChanged;
        };
        let stamp = request.binding(&identity);
        if !valid(&stamp) {
            return QuestionChanged;
        }
        let (decision, answers) = match request.answer(selections) {
            Some(Reply::Decision(choice)) => (Some(choice), vec![]),
            Some(Reply::Answers(words)) => (None, words),
            None => return InvalidAnswer,
        };
        let sent = wire.answer_if(&id, decision.as_deref(), &answers, None, |s, ask| {
            valid(&stamp)
                && s.work_turns().is_some()
                && ask.phone_id == instance
                && s.asks
                    .first()
                    .is_some_and(|first| first.phone_id == instance)
                && wire_identity(&wire, s) == identity
        });
        return if sent.is_ok() {
            Answered
        } else {
            QuestionChanged
        };
    }
    let state = app.state::<AppState>();
    let Ok(row) = super::agent_row_of(app, pane) else {
        return QuestionChanged;
    };
    let raw = raw_of(&row.agent, row.worktree.as_deref(), row.task.as_deref());
    let Some(view) = view::project(&raw) else {
        return QuestionChanged;
    };
    let Some((session, prompt)) = zo_request(&state, &row, &view) else {
        return QuestionChanged;
    };
    let term = row.agent.term;
    let owner = crate::ZoChannelOwner::Term(term);
    let Ok(channel) = crate::shell_runtime::zo_channel(&state, &session) else {
        return QuestionChanged;
    };
    if state.channel_owners().get(&session) != Some(&owner)
        || !crate::zo_integration_runtime::is_current(&state, owner, prompt.epoch)
        || !valid(&prompt.request.binding(&pane_identity(&state, &row).0))
    {
        return QuestionChanged;
    }
    let id = prompt.id;
    let result = match prompt.request.answer(selections) {
        Some(Reply::Decision(choice)) => crate::shell_runtime::answer_prompt(channel, id, choice),
        Some(Reply::Answers(mut replies)) if replies.len() == 1 => {
            let answers = replies.remove(0);
            crate::shell_runtime::with_client(channel.addr, channel.token, async move |client| {
                client
                    .respond_to_question(id, &answers)
                    .await
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            })
        }
        _ => return InvalidAnswer,
    };
    if result.is_ok() {
        Answered
    } else {
        QuestionChanged
    }
}

/// Detail polls validate just the requested session. In particular they
/// never rebuild and redact every other project's previews twice a second.
pub(super) fn identity_of(app: &AppHandle, pane: &str) -> Option<String> {
    if orca::owns(pane) {
        return orca::shared()
            .into_iter()
            .find(|row| row.pane.id == pane)
            .map(|row| row.identity);
    }
    if let Some(wire) = wire_of(app, pane) {
        let state = wire.state.lock().ok()?;
        state.work_turns()?;
        return Some(wire_identity(&wire, &state));
    }
    let row = super::agent_row_of(app, pane).ok()?;
    Some(pane_identity(&app.state::<AppState>(), &row).0)
}

pub(super) fn wire_seat(app: &AppHandle, pane: &str) -> Result<String, Unready> {
    let wire = wire_of(app, pane).ok_or(Unready::NotFound)?;
    wire_work(&wire)
        .ok_or(Unready::NotAgent)?
        .send
        .map(|s| s.now)
        .ok_or(Unready::Busy)
}

pub(super) fn send_wire(app: &AppHandle, pane: &str, seat: &str, text: &str) -> InstructOutcome {
    let Some(wire) = wire_of(app, pane) else {
        return InstructOutcome::NotFound;
    };
    let Some(work) = wire_work(&wire) else {
        return InstructOutcome::Changed;
    };
    if work.send.is_none_or(|s| s.now != seat) {
        return InstructOutcome::Changed;
    }
    let sent = if work.info.steer {
        wire.steer(text)
    } else {
        wire.send(text)
    };
    match sent {
        Ok(()) => InstructOutcome::Accepted,
        Err(_) => InstructOutcome::Unknown,
    }
}

#[derive(Default, Serialize)]
pub(super) struct Page {
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    start: u64,
    next: u64,
    folded: bool,
    more: bool,
    skipped: bool,
    found: bool,
    events: Vec<Value>,
    live: Vec<Value>,
}

fn edits(tool: &transcript::TranscriptTool) -> Vec<Value> {
    let mut left = DIFF_ROWS;
    tool.edits.iter().take(FILES_PER_EDIT).map(|edit| {
        let lines: Vec<_> = edit.lines.iter().take(left).map(|line| {
            json!({"kind": line.kind, "old": line.old, "new": line.new, "text": clean(&line.text, DIFF_COLUMNS)})
        }).collect();
        left -= lines.len();
        json!({"file": clean(&view::place_of(&edit.path), FILE_NAME_CHARS),
            "omitted": edit.truncated + edit.lines.len() - lines.len(), "lines": lines})
    }).collect()
}

fn event(turn: &TranscriptTurn) -> Option<Value> {
    let mut row = json!({"role": turn.role, "at": turn.at_ms});
    let text = match turn.role.as_str() {
        "user" => clean(&transcript::prompt_words(&turn.text)?, MESSAGE_CHARS),
        "assistant" => clean(&turn.text, MESSAGE_CHARS),
        "tool" | "tool_result" => {
            let tool = turn.tool.as_ref()?;
            if matches!(tool.kind.as_str(), "ask" | "permission")
                || matches!(
                    tool.name.as_str(),
                    "AskUserQuestion" | "request_user_input" | "ExitPlanMode"
                )
            {
                return None;
            }
            row["tool"] = json!(clean(&tool.name, TOOL_NAME_CHARS));
            row["failed"] = json!(tool.is_error);
            if turn.role == "tool" {
                if !tool.edits.is_empty() {
                    row["edits"] = json!(edits(tool));
                }
                clean(&tool.input, TOOL_INPUT_CHARS)
            } else {
                clean(&turn.text, MESSAGE_CHARS)
            }
        }
        // This excludes reasoning, system frames and future unknown roles.
        _ => return None,
    };
    if text.trim().is_empty() && turn.tool.is_none() {
        return None;
    }
    row["text"] = json!(text);
    Some(row)
}

impl Page {
    /// An offset names a whole record. When splitting a page, never move
    /// past a partly consumed line, even if it contains several turns.
    fn collect<'a>(
        &mut self,
        source: impl DoubleEndedIterator<Item = (u64, &'a TranscriptTurn)>,
        read: LogRead,
    ) {
        let forward = matches!(read, LogRead::After(_));
        let mut used = 0;
        let mut last_line = None;
        let mut it = source;
        while let Some((offset, turn)) = if forward { it.next() } else { it.next_back() } {
            let Some(row) = event(turn) else {
                continue;
            };
            let bytes = row.to_string().len();
            if used + bytes > PAGE_BYTES {
                if last_line == Some(offset) || last_line.is_none() {
                    self.skipped = true;
                    continue;
                }
                if forward {
                    self.more = true;
                    self.next = offset;
                } else {
                    self.folded = true;
                    self.start = last_line.unwrap_or_default();
                }
                break;
            }
            used += bytes;
            last_line = Some(offset);
            self.events.push(row);
        }
        if !forward {
            self.events.reverse();
        }
    }

    fn live<'a>(&mut self, turns: impl Iterator<Item = &'a TranscriptTurn>) {
        let mut bytes = 0;
        for value in turns.filter_map(event) {
            bytes += value.to_string().len();
            if bytes > PAGE_BYTES {
                self.skipped = true;
                break;
            }
            self.live.push(value);
        }
    }
}

pub(super) fn history(app: &AppHandle, pane: &str, identity: &str, read: LogRead) -> Option<Page> {
    if orca::owns(pane) {
        return orca::history(identity, read);
    }
    if let Some(wire) = wire_of(app, pane) {
        let state = wire.state.lock().ok()?;
        let (rows, next) = state.work_turns()?;
        if wire_identity(&wire, &state) != identity {
            return None;
        }
        let (after, before) = match read {
            LogRead::After(n) if n <= next => (n, next),
            LogRead::Before(n) if n <= next => (0, n),
            _ => (0, next),
        };
        let start = rows.first().map_or(next, |r| r.seq);
        let mut page = Page {
            start,
            next: before,
            skipped: after < start,
            found: true,
            ..Page::default()
        };
        page.collect(
            rows.iter()
                .filter(|r| r.seq >= after && r.seq < before)
                .map(|r| (r.seq, &r.turn)),
            read,
        );
        for text in state.live.iter().filter(|l| l.role == "assistant").take(4) {
            page.live
                .push(json!({"role":"assistant","text":clean(&text.text,MESSAGE_CHARS)}));
        }
        return Some(page);
    }

    let term = pane.strip_prefix("term-")?.parse().ok()?;
    let state = app.state::<AppState>();
    let session = state.pane_sessions().get(&term).map(|s| s.id.clone());
    let Ok(path) = crate::pane_transcript::pane_transcript(&state, term) else {
        let live = terminal::live_rows(&state.pane_live_turns(), term, session.as_deref());
        let mut page = Page {
            found: !live.is_empty(),
            ..Page::default()
        };
        page.live(live.iter());
        return Some(page);
    };
    // Use the same readers as pane_log, without its terminal-screen fallback.
    let log = if crate::pane_transcript::written_whole(&state, term, &path) {
        terminal::whole_document_log(
            || state.pane_live_turns(),
            term,
            session.as_deref(),
            &path,
            read,
            true,
        )
    } else {
        terminal::transcript_log_source(&path, read, true, false)
    }
    .ok()?;
    Some(from_log(log, read))
}

fn from_log(log: crate::shell_runtime::SubagentLog, read: LogRead) -> Page {
    let mut page = Page {
        model: log.model.as_deref().map(|id| clean(id, TITLE_CHARS)),
        start: log.start,
        next: log.next,
        folded: log.folded,
        more: log.more,
        skipped: log.skipped,
        found: log.found,
        ..Page::default()
    };
    page.collect(log.turns.iter().map(|r| (r.line, &r.turn)), read);
    page.live(log.live_turns.iter());
    page
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(role: &str, text: &str) -> TranscriptTurn {
        TranscriptTurn {
            role: role.into(),
            text: text.into(),
            at_ms: Some(42),
            tool: None,
            images: Vec::new(),
            api_error: None,
        }
    }

    #[test]
    fn only_visible_messages_and_scrubbed_tool_details_leave_the_pc() {
        assert!(event(&words("thinking", "hidden")).is_none());
        assert!(event(&words("system", "hidden")).is_none());
        assert!(event(&words("unknown", "hidden")).is_none());
        let text = event(&words(
            "assistant",
            "Ok\nAuthorization: Bearer example-secret",
        ))
        .unwrap();
        assert!(text["text"].as_str().unwrap().contains("Ok"));
        assert!(!text.to_string().contains("example-secret"));
        let mut turn = words("tool", "");
        turn.tool = Some(transcript::TranscriptTool {
            name: "Edit".into(),
            kind: "edit".into(),
            input: "TOKEN=example-value".into(),
            call_id: "do-not-ship".into(),
            is_error: false,
            facts: None,
            file: None,
            edits: vec![transcript::TranscriptEdit::at(
                "project/src/lib.rs",
                vec![zerocode_core::compact_diff::DiffLine::marker(
                    "add",
                    "let x = 1;",
                )],
            )],
        });
        let tool = event(&turn).unwrap();
        assert_eq!(tool["edits"][0]["file"], "lib.rs");
        assert_eq!(tool["edits"][0]["lines"][0]["text"], "let x = 1;");
        assert!(!tool.to_string().contains("do-not-ship"));
        assert!(!tool.to_string().contains("example-value"));
        turn.tool.as_mut().unwrap().name = "AskUserQuestion".into();
        assert!(event(&turn).is_none());
    }

    #[test]
    fn a_phone_follows_the_desktop_reader_across_an_edit_and_a_partial_line() {
        use std::io::Write as _;
        let file = tempfile::NamedTempFile::new().unwrap();
        let read = |read| {
            from_log(
                terminal::transcript_log_source(file.path(), read, true, false).unwrap(),
                read,
            )
        };
        let mut out = file.as_file().try_clone().unwrap();
        writeln!(
            out,
            "{}",
            json!({"type":"user","message":{"role":"user","content":"Review a change"}})
        )
        .unwrap();
        let first = read(LogRead::Tail);
        assert_eq!(first.events.len(), 1);
        assert_eq!(first.events[0]["text"], "Review a change");
        let change = json!({"type":"assistant","message":{"role":"assistant","content":[
            {"type":"thinking","thinking":"not shared"},
            {"type":"tool_use","id":"e1","name":"Edit",
                "input":{"file_path":"/repo/a.rs","old_string":"old","new_string":"new"}}
        ]}})
        .to_string();
        let (head, tail) = change.split_at(change.len() / 2);
        out.write_all(head.as_bytes()).unwrap();
        let partial = read(LogRead::After(first.next));
        assert!(partial.events.is_empty());
        assert_eq!(partial.next, first.next);
        writeln!(out, "{tail}").unwrap();
        let edit = read(LogRead::After(partial.next));
        assert_eq!(edit.events.len(), 1);
        assert_eq!(edit.events[0]["edits"][0]["file"], "a.rs");
        assert!(!edit.events[0].to_string().contains("not shared"));
        assert!(read(LogRead::After(edit.next)).events.is_empty());
        assert_eq!(read(LogRead::Before(first.next)).events, first.events);
    }

    #[test]
    fn a_large_page_can_be_read_both_ways_without_skipping_a_record() {
        let body = "words ".repeat(MESSAGE_CHARS / 6);
        let turns: Vec<_> = (0..48)
            .map(|i| words("assistant", &format!("{i} {body}")))
            .collect();
        let mut page = Page::default();
        let it = || turns.iter().enumerate().map(|(n, t)| (n as u64, t));
        page.collect(it(), LogRead::Tail);
        assert!(page.folded);
        assert_eq!(page.start as usize + page.events.len(), turns.len());
        let mut forward = Page::default();
        forward.collect(it(), LogRead::After(0));
        assert!(forward.more);
        assert_eq!(forward.next as usize, forward.events.len());
        assert!(serde_json::to_vec(&forward).unwrap().len() < 1024 * 1024);
    }
}
