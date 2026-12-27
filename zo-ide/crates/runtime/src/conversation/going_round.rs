//! A turn that goes round: its last requests asked the same and were told the
//! same, over and over. One that nobody watches ends there.
//!
//! What is compared is what the model read at the end of each batch. The record
//! cannot say it later: a trim and a compaction rewrite the older results in it.
//!
//! The count is high: a turn ended too early leaves its task undone, a loop ended late
//! costs some requests more. In 13,923 turns of three harnesses (234,159 requests) no
//! row was longer than three, and none whose times are known than about twenty minutes.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use regex::Regex;
use zerocode_core::agent_browser::BROWSER_CLI;
use zerocode_core::agent_emulator::EMULATOR_CLI;
use zerocode_core::agent_shims::ORCHESTRATION_COMMAND;
use zerocode_core::computer_use::COMPUTER_CLI;

use crate::permissions::shell_command;
use crate::session::{ContentBlock, ConversationMessage, MessageRole};

use super::repetition::{asks_anew, SERIAL_READS_NUDGE};
use super::{ApiClient, Attendance, ConversationRuntime, ToldCall, ToolExecutor};

/// So many requests in a row that brought nothing new end the turn.
const SAME_ROUNDS: usize = 20;

/// Why it ended, as its closer and a helper's caller are told.
pub const WENT_ROUND: &str = "the same requests brought the same answers at least 20 times in a row";
const _: () = assert!(SAME_ROUNDS == 20, "WENT_ROUND says the number");

/// Two or three requests that take turns are a row as well.
const LONGEST_CYCLE: usize = 3;

/// A round whose tools took this long may have waited for something.
const MAY_HAVE_WAITED: Duration = Duration::from_secs(1);

/// A row whose last rounds may have waited has to last this long too.
const LONGER_THAN_A_WAIT: Duration = Duration::from_secs(2 * 60 * 60);

/// What is new each time and tells nothing: a shell call's note, the file that holds a run cut in memory, and what
/// these tools of zo's own put into their answers: times, marks, the hash of a cut answer with its times in it.
static NOTE: LazyLock<Regex> = LazyLock::new(|| pattern(r#",?\s*"description":\s*"(?:[^"\\]|\\.)*""#));
const TELL_THE_TIME: [&str; 6] = ["Computer", "Jev", "REPL", "SendMessage", "WebSearch", "glob_search"];
const TIMES: &str = r"duration\w+|\w+Ms|(?:\w+_)?ms|uptimeSecs|sentAt|snapshotId|sha256";
static TIME: LazyLock<Regex> = LazyLock::new(|| pattern(&format!(r#""(?:{TIMES})":\s*"?[^",\s}}]+"?"#)));
static OUTPUT_FILE: LazyLock<Regex> = LazyLock::new(|| pattern(&format!(r"{}[\\/]+[\w.-]+", crate::bash::RAW_SPILLS)));

fn pattern(words: &str) -> Regex { Regex::new(words).expect("a pattern") }

/// One request of a turn and the answers its tools gave.
#[derive(Debug, Clone, Copy)]
pub(super) struct Round {
    /// [`asked_and_told`] of the batch.
    told: u64,
    ended: Instant,
    may_have_waited: bool,
}

/// Whether the last of `rounds` are one row of the same: [`SAME_ROUNDS`] of
/// them, and [`LONGER_THAN_A_WAIT`] from the first to the last where one of
/// those may have waited.
pub(super) fn goes_round(rounds: &[Round]) -> bool {
    (1..=LONGEST_CYCLE).any(|cycle| {
        let back = rounds.iter().rev();
        let same = back.clone().zip(back.skip(cycle)).take_while(|(later, earlier)| later.told == earlier.told).count();
        let row = &rounds[rounds.len() - (same + cycle).min(rounds.len())..];
        let Some(last) = row.len().checked_sub(SAME_ROUNDS * cycle).map(|from| &row[from..]) else {
            return false;
        };
        last.iter().all(|round| !round.may_have_waited)
            || last[last.len() - 1].ended.duration_since(row[0].ended) >= LONGER_THAN_A_WAIT
    })
}

/// The calls of a batch and their answers as the model reads them, as one
/// number. Not the model's own words, which are new each time.
fn asked_and_told(batch: &[ConversationMessage]) -> u64 {
    let (mut told, mut timed) = (DefaultHasher::new(), Vec::new());
    for block in batch.iter().flat_map(|message| &message.blocks) {
        match block {
            ContentBlock::ToolUse { id, name, input } => {
                let ToldCall { name, mut input, .. } = ToldCall::of(name, input);
                timed.extend(TELL_THE_TIME.contains(&&*name).then_some(id));
                if shell_command(&name, &input).is_some() {
                    input = NOTE.replace(&input, "").into_owned().into();
                }
                (name, OUTPUT_FILE.replace_all(&input, "")).hash(&mut told);
            }
            ContentBlock::ToolResult { tool_use_id, tool_name, output, is_error, images } => {
                let mut answer = crate::context_compression::wire_tool_output(output, tool_name, *is_error);
                if timed.contains(&tool_use_id) {
                    answer = TIME.replace_all(&answer, "").into_owned();
                }
                (OUTPUT_FILE.replace_all(&answer, ""), is_error, images).hash(&mut told);
            }
            _ => {}
        }
    }
    told.finish()
}

/// Whether what `block` asks changes by itself: a window, a page, a phone, the
/// mail between agents, advice.
fn looks_at_what_changes(block: &ContentBlock) -> bool {
    let ContentBlock::ToolUse { name, input, .. } = block else { return false };
    let call = ToldCall::of(name, input);
    asks_anew(&call.name, &call.input)
        || shell_command(&call.name, &call.input).is_some_and(|(_, line)| {
            [BROWSER_CLI, EMULATOR_CLI, COMPUTER_CLI, ORCHESTRATION_COMMAND].iter().any(|command| line.contains(command))
        })
}

impl<C, T> ConversationRuntime<C, T>
where
    C: ApiClient,
    T: ToolExecutor,
{
    /// Add the batch that just ended, whose tools began at `tools_began`, to the
    /// `rounds` of its turn. Nothing for a turn somebody watches: they end it.
    pub(super) fn note_round(&self, rounds: &mut Vec<Round>, tools_began: Instant) {
        if self.attendance == Attendance::Attended {
            return;
        }
        let messages = &self.session.messages;
        let answers = |message: &ConversationMessage| message.role == MessageRole::Assistant;
        let batch = &messages[messages.iter().rposition(answers).unwrap_or(0)..];
        // Words said to the model since the batch before begin a new row. zo's advice on
        // single reads is none: a compaction lets it be given again.
        let said = |message: &ConversationMessage| {
            let words = |block: &ContentBlock| matches!(block, ContentBlock::Text { text } if text != SERIAL_READS_NUDGE);
            message.role != MessageRole::System && message.blocks.iter().any(words)
        };
        if messages.rsplit(answers).take(2).flatten().any(said) {
            rounds.clear();
        }
        rounds.push(Round {
            told: asked_and_told(batch),
            ended: Instant::now(),
            may_have_waited: tools_began.elapsed() >= MAY_HAVE_WAITED
                || self.tool_executor.background_commands().is_some()
                || self.tool_executor.helper_at_work()
                || batch.iter().flat_map(|message| &message.blocks).any(looks_at_what_changes),
        });
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::super::step_effort::BASH_TOOL;
    use super::super::{ApiRequest, AssistantEvent, RuntimeError, ToolError};
    use super::*;
    use crate::{PermissionMode, PermissionPolicy, Session};

    /// Rounds told `told`, each ending `seconds` after the one before.
    fn rounds(row: impl IntoIterator<Item = (u64, u64, bool)>) -> Vec<Round> {
        let mut ended = Instant::now();
        row.into_iter()
            .map(|(told, seconds, may_have_waited)| {
                ended += Duration::from_secs(seconds);
                Round { told, ended, may_have_waited }
            })
            .collect()
    }

    #[test]
    fn a_turn_goes_round_when_nothing_new_came_twenty_times() {
        let quick = |told: u64| (told, 4, false);
        let same = |times: usize| rounds((0..times).map(|_| quick(7)));
        assert!(!goes_round(&same(19)));
        assert!(goes_round(&same(20)));
        assert!(goes_round(&same(21)));

        // One that brought something new begins the row again.
        let new_at = |at: usize, times: usize| rounds((0..times).map(|n| quick(if n == at { 1 } else { 7 })));
        assert!(!goes_round(&new_at(10, 30)));
        assert!(goes_round(&new_at(10, 31)));

        // Two or three that take turns, so often each. More are no row.
        let turns = |cycle: u64, times: u64| rounds((0..times).map(|n| quick(n % cycle)));
        for (cycle, last) in [(2, 40), (3, 60)] {
            assert!(!goes_round(&turns(cycle, last - 1)), "{cycle}");
            assert!(goes_round(&turns(cycle, last)), "{cycle}");
        }
        assert!(!goes_round(&turns(4, 400)));
        assert!(!goes_round(&[]));
    }

    #[test]
    fn a_row_that_may_have_waited_has_two_hours() {
        let waits = |times: usize| rounds((0..times).map(|_| (7, 60, true)));
        assert!(!goes_round(&waits(20)));
        assert!(!goes_round(&waits(120)), "119 minutes from the first answer to the last");
        assert!(goes_round(&waits(121)));

        // One wait among the last twenty is enough for that, one before them is not.
        let waited_at = |at: usize| rounds((0..30).map(|n| (7, 4, n == at)));
        assert!(!goes_round(&waited_at(10)));
        assert!(goes_round(&waited_at(9)));
    }

    fn batch(name: &str, input: &str, output: &str) -> Vec<ConversationMessage> {
        vec![
            ConversationMessage::assistant(vec![
                ContentBlock::Text { text: format!("Let me look: {input} {output}") },
                ContentBlock::ToolUse { id: "one".to_string(), name: name.to_string(), input: input.to_string() },
            ]),
            ConversationMessage::tool_result("one", name, output, false),
        ]
    }

    fn told(name: &str, input: &str, output: &str) -> u64 {
        asked_and_told(&batch(name, input, output))
    }

    /// A run that printed `lines` lines and `last`, all of it held in the file `file`.
    fn run(lines: usize, last: &str, file: &str) -> String {
        let run = crate::BashCommandOutput {
            stdout: "a line\n".repeat(lines) + last,
            raw_output_path: Some(file.to_string()),
            ..Default::default()
        };
        serde_json::to_string(&run).expect("a run")
    }

    #[test]
    fn what_is_new_each_time_and_tells_nothing_is_not_compared() {
        for shell in [BASH_TOOL, "PowerShell"] {
            let noted = |note: &str| json!({"command": "ls", "description": note});
            let once = told(shell, r#"{"command":"ls"}"#, "a\nb");
            for note in ["List the files", r#"Look "again""#] {
                assert_eq!(once, told(shell, &noted(note).to_string(), "a\nb"), "{shell} {note}");
            }
            let carried = |note: &str| told("CapabilityInvoke", &json!({"name": shell, "input": noted(note)}).to_string(), "a\nb");
            assert_eq!(carried("List the files"), carried("Look again"), "{shell}");
        }

        // The file that holds a run cut in memory: in its answer, short or long,
        // and in the call that reads it.
        let file = |run: &str| format!("/tmp/{}/{run}.log", crate::bash::RAW_SPILLS);
        for lines in [1, 400] {
            let ran = |which: &str, last: &str| {
                let answer = run(lines, last, &file(which));
                let read = crate::context_compression::wire_tool_output(&answer, BASH_TOOL, false);
                assert!(read.contains(which), "the model is told of the file: {read}");
                told(BASH_TOOL, r#"{"command":"make"}"#, &answer)
            };
            assert_eq!(ran("1-7-0", "done"), ran("2-7-1", "done"), "{lines}");
            assert_ne!(ran("1-7-0", "done"), ran("1-7-0", "failed"), "{lines}");
        }
        let read = |which: &str, from: u32| told("read_file", &json!({"path": file(which), "offset": from}).to_string(), "a");
        assert_eq!(read("1-7-0", 1), read("2-7-1", 1));
        assert_ne!(read("1-7-0", 1), read("1-7-0", 9));

        // How long a search took: one that found little is told as it was stored.
        let search = |took: u128, found: usize| {
            let found = crate::GlobSearchOutput {
                duration_ms: took,
                num_files: found,
                filenames: vec!["src/conversation/going_round.rs".to_string(); found],
                truncated: false,
                note: None,
            };
            told("glob_search", "{}", &serde_json::to_string_pretty(&found).expect("a search"))
        };
        for found in [0, 1, 40] {
            assert_eq!(search(3, found), search(4, found), "{found}");
        }
        assert_ne!(search(3, 0), search(3, 1));
        let cell = |value: &str, took: u64, alive: f64| {
            let answer = json!({"value": value, "durationMs": took, "kernel": {"fresh": false, "uptimeSecs": alive}});
            told("REPL", "{}", &serde_json::to_string_pretty(&answer).expect("a cell"))
        };
        assert_eq!(cell("7", 3, 1.5), cell("7", 41, 60.25));
        assert_ne!(cell("7", 3, 1.5), cell("8", 3, 1.5));
        // A cell that printed too much: what is left names the hash of all of it, its times included.
        let long = |last: &str, took: u32| {
            let whole = json!({"stdout": "a row\n".repeat(8_000) + last, "durationMs": took}).to_string();
            let cut = crate::truncate_tool_output(&whole, "REPL", &crate::TruncationConfig::default());
            assert!(cut.was_truncated);
            let kept = format!(r#"[full output preserved — call retrieve_tool_output {{"sha256": "{took:064}"}}; window it]"#);
            format!("{}\n{kept}", cut.content)
        };
        assert_eq!(told("REPL", "{}", &long("done", 3)), told("REPL", "{}", &long("done", 4)));
        assert_ne!(told("REPL", "{}", &long("done", 3)), told("REPL", "{}", &long("failed", 3)));
        // The words before it are those that stand around a text from outside.
        let web = |took: f64| format!("<<<BEGIN\n{}", json!({"results": [], "durationSeconds": took}));
        assert_eq!(told("WebSearch", "{}", &web(0.25)), told("WebSearch", "{}", &web(1e-7)));
        for (tool, [one, other]) in [
            ("Jev", [r#"{"answer": "yes", "elapsedMs": 212}"#, r#"{"answer": "yes", "elapsedMs": 90}"#]),
            ("SendMessage", [r#"{"delivered": false, "sentAt": "17"}"#, r#"{"delivered": false, "sentAt": "18"}"#]),
            ("Computer", [r#"{"snapshotId": "a-1", "waitedMs": 40}"#, r#"{"snapshotId": "a-2", "waitedMs": 41}"#]),
            ("Computer", [r#"{"steps": [{"n": 1, "ms": 501}]}"#, r#"{"steps": [{"n": 1, "ms": 502}]}"#]),
            ("Computer", [r#"{"look_ms": 80, "at_epoch_ms": 1}"#, r#"{"look_ms": 95, "at_epoch_ms": 2}"#]),
            ("Computer", [r#"{"queue": {"resolveMs": 131}}"#, r#"{"queue": {"resolveMs": 127}}"#]),
        ] {
            assert_eq!(told(tool, "{}", one), told(tool, "{}", other), "{tool}");
            let carried = json!({"name": tool, "input": {}}).to_string();
            assert_eq!(told("CapabilityInvoke", &carried, one), told("CapabilityInvoke", &carried, other), "{tool}");
        }
    }

    #[test]
    fn whatever_else_is_asked_or_told_is_news() {
        let line = r#"{"command":"ls"}"#;
        let once = told(BASH_TOOL, line, "a\nb");
        assert_ne!(once, told(BASH_TOOL, r#"{"command":"ls -a"}"#, "a\nb"));
        assert_ne!(once, told(BASH_TOOL, line, "a\nc"));
        assert_ne!(once, told("PowerShell", line, "a\nb"));

        // Only a shell call has a note. Elsewhere those words are what is asked.
        let issue = |text: &str| told("mcp__tracker__create", &json!({"title": "Fix", "description": text}).to_string(), "made");
        assert_ne!(issue("the first part"), issue("the second part"));

        // How far the work of a tool from outside is, is what it was asked.
        let carried = r#"{"name":"mcp__jobs__state","input":{}}"#;
        for mark in ["elapsedMs", "ms", "sha256"] {
            let job = |at: u32| json!({"state": "running", mark: at}).to_string();
            assert_ne!(told("mcp__jobs__state", "{}", &job(3)), told("mcp__jobs__state", "{}", &job(4)), "{mark}");
            assert_ne!(told("CapabilityInvoke", carried, &job(3)), told("CapabilityInvoke", carried, &job(4)), "{mark}");
        }

        // A time that a command printed is its answer, also where it printed nothing else.
        for (lines, mark) in [(0, "durationMs"), (400, "durationMs"), (0, "ms"), (0, "sha256")] {
            let printed = |at: u32| told(BASH_TOOL, line, &run(lines, &format!(r#"{{"{mark}": {at}}}"#), "/tmp/run.log"));
            assert_ne!(printed(3), printed(4), "{lines} {mark}");
        }
        // A count is no time, whatever its name ends with.
        let found = |items: u32| told("Computer", "{}", &json!({"items": items}).to_string());
        assert_ne!(found(3), found(4));

        let mut failed = batch(BASH_TOOL, line, "a\nb");
        let ContentBlock::ToolResult { is_error, .. } = &mut failed[1].blocks[0] else { panic!("the answer") };
        *is_error = true;
        assert_ne!(once, asked_and_told(&failed));
        let mut drawn = batch(BASH_TOOL, line, "a\nb");
        let ContentBlock::ToolResult { images, .. } = &mut drawn[1].blocks[0] else { panic!("the answer") };
        images.push(("image/png".to_string(), "another screen".to_string()));
        assert_ne!(once, asked_and_told(&drawn));
    }

    struct Silent;

    impl ApiClient for Silent {
        fn stream(&mut self, _request: ApiRequest) -> Result<Vec<AssistantEvent>, RuntimeError> {
            Ok(Vec::new())
        }
    }

    /// What a host's tools left running.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Runs {
        Nothing,
        Command,
        Helper,
    }

    impl ToolExecutor for Runs {
        fn background_commands(&self) -> Option<String> {
            (*self == Self::Command).then(|| "- task-1: npm run dev".to_string())
        }

        fn helper_at_work(&self) -> bool {
            *self == Self::Helper
        }

        fn execute(&mut self, tool_name: &str, _input: &str) -> Result<String, ToolError> {
            Err(ToolError::new(tool_name))
        }
    }

    fn turn(messages: Vec<ConversationMessage>, running: Runs) -> ConversationRuntime<Silent, Runs> {
        let mut session = Session::new();
        session.messages = Arc::new(messages);
        let policy = PermissionPolicy::new(PermissionMode::DangerFullAccess);
        ConversationRuntime::new(session, Silent, running, policy, Vec::new())
    }

    /// The round of one call whose tools took `seconds` beside what is `running`.
    fn noted(name: &str, input: &str, seconds: u64, running: Runs) -> Round {
        let tools_began = Instant::now().checked_sub(Duration::from_secs(seconds)).expect("a clock that old");
        let mut rounds = Vec::new();
        turn(batch(name, input, "same"), running).note_round(&mut rounds, tools_began);
        assert_eq!(rounds.len(), 1);
        rounds[0]
    }

    /// A person, another agent and the window are heard beside the answers of a
    /// batch or before the model's next request. A reminder of zo's own is none.
    #[test]
    fn words_said_to_the_model_begin_the_row_anew() {
        let row_after = |said: &dyn Fn(&mut Vec<ConversationMessage>)| {
            let mut messages = [batch(BASH_TOOL, "{}", "same"), batch(BASH_TOOL, "{}", "same")].concat();
            said(&mut messages);
            let mut row = rounds([(7, 4, false); 19]);
            turn(messages, Runs::Nothing).note_round(&mut row, Instant::now());
            row.len()
        };
        let words = |text: &str| ContentBlock::Text { text: text.to_string() };
        assert_eq!(row_after(&|_| {}), 20);
        for answers in [1, 3] {
            assert_eq!(row_after(&|messages| messages[answers].blocks.push(words("look in src"))), 1, "{answers}");
            assert_eq!(row_after(&|messages| messages[answers].blocks.push(words(SERIAL_READS_NUDGE))), 20, "{answers}");
        }
        assert_eq!(row_after(&|messages| messages.insert(2, ConversationMessage::user_text("look in src"))), 1);
        let mut reminder = ConversationMessage::user_text("the to-do list");
        reminder.role = MessageRole::System;
        assert_eq!(row_after(&|messages| messages.insert(2, reminder.clone())), 20);
    }

    /// The clock, a command or a helper left at work and a look at what others change
    /// each say that a round may have waited. A quick call of any other kind does not.
    #[test]
    fn a_round_that_may_have_waited_says_so() {
        let shell = |line: &str| json!({ "command": line }).to_string();
        for (seconds, running, waited) in
            [(0, Runs::Nothing, false), (2, Runs::Nothing, true), (0, Runs::Command, true), (0, Runs::Helper, true)]
        {
            assert_eq!(noted(BASH_TOOL, &shell("ls"), seconds, running).may_have_waited, waited);
        }

        for line in ["zerocode-browser read 3", "zerocode-emulator list", "zerocode-computer apps", "zerocode-orc check"] {
            for tool in [BASH_TOOL, "PowerShell"] {
                assert!(noted(tool, &shell(line), 0, Runs::Nothing).may_have_waited, "{tool} {line}");
            }
            assert!(!noted("read_file", &shell(line), 0, Runs::Nothing).may_have_waited, "{line}");
        }
        assert!(noted("Computer", r#"{"action":"see"}"#, 0, Runs::Nothing).may_have_waited);
        let carried = r#"{"name":"Computer","input":{"action":"see"}}"#;
        assert!(noted("CapabilityInvoke", carried, 0, Runs::Nothing).may_have_waited);
    }
}
