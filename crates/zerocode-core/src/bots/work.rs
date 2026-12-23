//! What a bot's turn did beside answering.
//!
//! A bot allowed to act on its own asks nobody first, and its answer is its own
//! account of what it did. This is the other account: the calls its CLI
//! reported, counted by kind and named, kept with the reply.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::hook::Tool;
use crate::transcript::TranscriptTurn;

/// How many calls of one kind a reply names; the rest are only counted. The
/// busiest real turn read for this ran 8 commands.
const MAX_SHOWN: usize = 20;

/// The calls of one kind: how many, and what the first of them were about.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotWorkList {
    pub count: usize,
    pub shown: Vec<String>,
}

impl BotWorkList {
    fn add(&mut self, what: &str) {
        self.count += 1;
        if self.shown.len() < MAX_SHOWN {
            self.shown.push(crate::private_data::mask_credentials(what));
        }
    }

    fn is_empty(&self) -> bool {
        self.count == 0
    }
}

/// Every call of a turn, each under one heading. A call that came back as an
/// error — it broke, or the person refused it — is under `failed` and nowhere
/// else.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BotTurnWork {
    /// Files changed, each once however often it was edited.
    #[serde(skip_serializing_if = "BotWorkList::is_empty")]
    pub files: BotWorkList,
    #[serde(skip_serializing_if = "BotWorkList::is_empty")]
    pub commands: BotWorkList,
    /// Tools that are none of the others, by name alone: a message a tool sent
    /// is not repeated here.
    #[serde(skip_serializing_if = "BotWorkList::is_empty")]
    pub tools: BotWorkList,
    /// Reads and searches, of files and of the web.
    #[serde(skip_serializing_if = "BotWorkList::is_empty")]
    pub looked: BotWorkList,
    #[serde(skip_serializing_if = "BotWorkList::is_empty")]
    pub failed: BotWorkList,
}

impl BotTurnWork {
    /// Reads a turn's work off its transcript; `None` for a turn that called
    /// nothing. What a helper it started did is that helper's own record.
    #[must_use]
    pub fn of(turns: &[TranscriptTurn]) -> Option<Self> {
        let work = Self::read(turns, None);
        (work != Self::default()).then_some(work)
    }

    /// The same for a turn the person stopped, as [`Self::stopped`] keeps it.
    /// Stopping a turn makes the command it was running come back as an error,
    /// and that command ran all the same: only the calls in `unallowed`, which
    /// the person was asked about and did not allow, did not.
    #[must_use]
    pub fn of_stopped(turns: &[TranscriptTurn], unallowed: &HashSet<String>) -> Option<Self> {
        Self::read(turns, Some(unallowed)).stopped()
    }

    /// What a turn the person stopped leaves in the room: the files it had
    /// changed and the commands it had run, or `None` when it had done neither.
    #[must_use]
    pub fn stopped(self) -> Option<Self> {
        let kept = Self {
            files: self.files,
            commands: self.commands,
            ..Self::default()
        };
        (kept != Self::default()).then_some(kept)
    }

    fn read(turns: &[TranscriptTurn], stopped: Option<&HashSet<String>>) -> Self {
        let failed: HashSet<&str> = turns
            .iter()
            .filter_map(|turn| turn.tool.as_ref())
            .filter(|tool| tool.is_error && !tool.call_id.is_empty())
            .map(|tool| tool.call_id.as_str())
            .collect();
        let mut work = Self::default();
        let mut files = HashSet::new();
        for turn in turns.iter().filter(|turn| turn.role == "tool") {
            let Some(tool) = &turn.tool else { continue };
            // A call's line is its name and what it was about.
            let about = turn
                .text
                .split_once(" · ")
                .map_or(tool.name.as_str(), |(_, about)| about);
            let kind = Tool::named(&tool.name);
            let what = match kind {
                Some(Tool::Bash) => bare_command(about),
                Some(Tool::Task | Tool::Other(_)) | None => &tool.name,
                Some(_) => about,
            };
            let not_done = match stopped {
                Some(unallowed) if unallowed.contains(&tool.call_id) => true,
                Some(_) if matches!(kind, Some(Tool::Bash)) => false,
                _ => failed.contains(tool.call_id.as_str()),
            };
            if not_done {
                work.failed.add(what);
                continue;
            }
            if !tool.edits.is_empty() {
                for edit in &tool.edits {
                    if files.insert(edit.path.as_str()) {
                        work.files.add(&edit.path);
                    }
                }
                continue;
            }
            match kind {
                Some(Tool::Edit | Tool::Write) => {
                    if files.insert(what) {
                        work.files.add(what);
                    }
                }
                Some(Tool::Bash) => work.commands.add(what),
                Some(Tool::Read | Tool::Grep | Tool::Web | Tool::WebSearch) => {
                    work.looked.add(what);
                }
                Some(Tool::Task | Tool::Other(_)) | None => work.tools.add(what),
            }
        }
        work
    }
}

/// Codex reports a command inside the shell that ran it (`/bin/zsh -lc '…'`);
/// what was done is the command.
fn bare_command(said: &str) -> &str {
    let Some((shell, command)) = said.split_once(" -lc ") else {
        return said;
    };
    if shell.contains(' ') {
        return said;
    }
    let command = command.strip_prefix(['\'', '"']).unwrap_or(command);
    command.strip_suffix(['\'', '"']).unwrap_or(command)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::{TranscriptEdit, TranscriptTool};

    /// A call as every wire tells one: its name, what it was about, its id.
    fn call(id: &str, name: &str, about: &str) -> TranscriptTurn {
        turn("tool", id, name, &format!("{name} · {about}"), false)
    }

    fn turn(role: &str, id: &str, name: &str, text: &str, is_error: bool) -> TranscriptTurn {
        TranscriptTurn {
            role: role.to_string(),
            text: text.to_string(),
            at_ms: None,
            tool: Some(TranscriptTool {
                call_id: id.to_string(),
                name: name.to_string(),
                kind: crate::transcript::tool_kind(name, None),
                input: String::new(),
                is_error,
                edits: Vec::new(),
                file: None,
                facts: None,
            }),
            images: Vec::new(),
            api_error: None,
        }
    }

    fn edit(id: &str, paths: &[&str]) -> TranscriptTurn {
        let mut turn = call(id, "Edit", &paths.join(", "));
        turn.tool.as_mut().expect("a call").edits = paths
            .iter()
            .map(|path| TranscriptEdit::at(path, Vec::new()))
            .collect();
        turn
    }

    fn list(count: usize, shown: &[&str]) -> BotWorkList {
        BotWorkList {
            count,
            shown: shown.iter().map(ToString::to_string).collect(),
        }
    }

    #[test]
    fn a_turns_calls_are_each_told_once_under_what_they_did() {
        let turns = [
            call("1", "Read", "src/a.rs:1-20"),
            call("2", "WebSearch", "how others keep a record"),
            edit("3", &["src/a.rs", "src/b.rs"]),
            // The same file again is the same changed file.
            edit("4", &["src/a.rs"]),
            call("5", "Bash", "cargo test"),
            // Codex names the shell that ran the command.
            call("6", "shell", r#"/bin/zsh -lc 'echo "hi" && ls'"#),
            // A tool's own words can be a message to somebody: its name is enough.
            call("7", "mcp__acme__send_message", "the whole message"),
            call("8", "Agent", "look into it"),
            // Refused, or broken: it was not done.
            call("9", "Bash", "rm -rf build"),
            turn("tool_result", "9", "", "Denied", true),
            edit("10", &["src/c.rs"]),
            turn("tool_result", "10", "", "not found", true),
        ];
        let work = BotTurnWork::of(&turns).expect("the turn did something");
        assert_eq!(
            work,
            BotTurnWork {
                files: list(2, &["src/a.rs", "src/b.rs"]),
                commands: list(2, &["cargo test", r#"echo "hi" && ls"#]),
                tools: list(2, &["mcp__acme__send_message", "Agent"]),
                looked: list(2, &["src/a.rs:1-20", "how others keep a record"]),
                failed: list(2, &["rm -rf build", "src/c.rs"]),
            }
        );
    }

    /// A Stop makes the command it cut off come back as an error, so in a
    /// stopped turn an error is no sign that a command did not run; that the
    /// person did not allow it is. What the turn read or used is not kept.
    #[test]
    fn a_stopped_turn_keeps_the_files_it_changed_and_the_commands_it_ran() {
        let unallowed = HashSet::from(["3".to_string(), "4".to_string()]);
        let asked = [
            call("3", "Bash", "rm -rf build"),
            turn("tool_result", "3", "", "Denied", true),
            edit("4", &["src/b.rs"]),
        ];
        let looked = [
            call("5", "Read", "src/a.rs"),
            call("6", "mcp__acme__search", "a name"),
            edit("7", &["src/c.rs"]),
            turn("tool_result", "7", "", "not found", true),
        ];
        let did = [
            edit("1", &["src/a.rs"]),
            call("2", "Bash", "cargo test"),
            turn("tool_result", "2", "", "interrupted", true),
        ];
        assert_eq!(
            BotTurnWork::of_stopped(&[&did[..], &asked, &looked].concat(), &unallowed),
            Some(BotTurnWork {
                files: list(1, &["src/a.rs"]),
                commands: list(1, &["cargo test"]),
                ..BotTurnWork::default()
            })
        );
        assert_eq!(
            BotTurnWork::of_stopped(&[&asked[..], &looked].concat(), &unallowed),
            None
        );
    }

    #[test]
    fn a_turn_that_only_answered_keeps_no_record() {
        let mut answer = turn("assistant", "", "", "I ran all the tests.", false);
        answer.tool = None;
        assert_eq!(BotTurnWork::of(&[answer]), None);
        assert_eq!(BotTurnWork::of(&[]), None);
    }

    #[test]
    fn a_long_list_is_counted_whole_and_named_in_part_without_its_secrets() {
        let turns: Vec<_> = (0..MAX_SHOWN + 5)
            .map(|n| {
                call(
                    &n.to_string(),
                    "Bash",
                    &format!("deploy --token hunter{n} --to /Users/dev/acme"),
                )
            })
            .collect();
        let work = BotTurnWork::of(&turns).expect("the turn did something");
        assert_eq!(work.commands.count, MAX_SHOWN + 5);
        assert_eq!(work.commands.shown.len(), MAX_SHOWN);
        assert!(
            work.commands
                .shown
                .iter()
                .all(|line| !line.contains("hunter") && line.ends_with("--to /Users/dev/acme")),
            "{:?}",
            work.commands.shown
        );
        // Only what was done is written down, and it reads back as it was.
        let json = serde_json::to_value(&work).expect("written");
        assert_eq!(json.as_object().map(serde_json::Map::len), Some(1));
        assert_eq!(
            serde_json::from_value::<BotTurnWork>(json).expect("read back"),
            work
        );
    }
}
