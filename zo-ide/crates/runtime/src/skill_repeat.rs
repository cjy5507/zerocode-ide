//! A skill loaded again while its text still stands in the conversation.
//!
//! # What this is for
//!
//! `Skill` hands back a skill's whole `SKILL.md` on every call, and nothing
//! looked at what the conversation already held. A model that takes the skill
//! list's rule — "before your first tool call or answer in each turn … call
//! `Skill` with that name first" — as a step of every response paid for the
//! same text again and again. On one machine, 2026-12-18 to 12-21, 2,734 of
//! 3,151 loads were a pane loading a skill it had already loaded that day:
//! about 31 million characters. In the transcripts kept from those days all
//! but 5 of 373 such loads were one model family's, and half were made while
//! the first load's text was still in the conversation, word for word.
//!
//! # What this module decides
//!
//! [`fold_repeated_skill`] is handed the conversation and the result of a
//! call. When the result is one skill's text and the same text of the same
//! skill file still stands in an earlier result, the result becomes one line:
//! the skill, that its text stands above, and the call that hands it back.
//! The file is told by its path, which the line leaves out — the earlier
//! result names it.
//! Anything else is left as it is, to the byte — the first load of a skill, a
//! skill whose file changed in between, another range of its lines, and a
//! load whose earlier copy the tier-1 trim has cleared or a compaction has
//! summarised away. That last one is the only time a second copy tells the
//! model anything, and then it gets the text whole.
//!
//! # Why the stored result, and not a wire view
//!
//! The line is what the session stores. The transcript on disk is then what
//! the model read, the prompt cache never sees the result change shape, and
//! the trim counts no text that was never sent. The line itself stays under
//! the trim's floor (`MICROCOMPACT_MIN_OUTPUT_BYTES`) for a name of up to 40
//! characters, so the trim neither clears it nor gives it one of the recent
//! results it keeps. The price is that the line outlives the copy it points
//! at once that copy is cleared — so it is worded for that moment too: it
//! says what to do when the text is no longer above, and the call it names
//! is answered whole by then.
//!
//! # How the earlier copy is told
//!
//! By its two members as the envelope's own writer spells them: `"path"` and
//! `"prompt"`, each with its JSON string. Every skill result is written by
//! `serde_json`'s pretty printer (`Skill`, and `skill_load` and `skill_search`
//! behind `CapabilityInvoke`, cut to the cap or not), so the same text of the
//! same file is the same bytes wherever it stands, and no earlier result has
//! to be parsed to be turned away. A result the trim cleared holds neither.

use crate::context_compression::SKILL_KEYS;
use crate::{ContentBlock, ConversationMessage};

/// `output` — the model-facing result of a call, hooks' lines and all — as
/// `messages` leaves it: one line when it is a skill's text that already
/// stands in an earlier result, itself otherwise.
#[must_use]
pub fn fold_repeated_skill(messages: &[ConversationMessage], output: String) -> String {
    folded(messages, &output).unwrap_or(output)
}

fn folded(messages: &[ConversationMessage], output: &str) -> Option<String> {
    // Told by its shape before anything is parsed, as the wire tells it.
    if !(output.starts_with('{') && output.contains("\"prompt\"")) {
        return None;
    }
    // `Skill`'s answer is one skill at the top level. The first value is read
    // off the front, so what a hook or a recovery notice appended after the
    // envelope is still there to keep.
    let mut values = serde_json::Deserializer::from_str(output)
        .into_iter::<serde_json::Map<String, serde_json::Value>>();
    let skill = values.next()?.ok()?;
    let rest = &output[values.byte_offset()..];
    // The line is built from named fields: an envelope with a key this crate
    // has not heard of is left as it is (as `context_compression` leaves it).
    if !skill.keys().all(|key| SKILL_KEYS.contains(&key.as_str())) {
        return None;
    }
    let name = skill.get("skill")?.as_str()?;
    let path = skill.get("path")?.as_str()?;
    let text = skill.get("prompt")?.as_str()?;
    let (path_member, text_member) = (member("path", path)?, member("prompt", text)?);
    let stands = messages.iter().flat_map(|message| &message.blocks).any(|block| {
        matches!(block, ContentBlock::ToolResult { output: earlier, is_error: false, .. }
            if earlier.starts_with('{') && earlier.contains(&path_member) && earlier.contains(&text_member))
    });
    let line = format!(
        "[skill] {name} · already loaded: its text stands unchanged in an earlier result above \
         and is not repeated here. Keep following it. If it is no longer above, `Skill` with the \
         same name hands it back whole."
    );
    // Never worse: a skill shorter than the line that would stand for it is
    // simply sent again.
    (stands && line.len() + rest.len() < output.len()).then(|| format!("{line}{rest}"))
}

/// `"key": "value"` as `serde_json`'s pretty printer writes one member of an
/// object, at any depth.
fn member(key: &str, value: &str) -> Option<String> {
    Some(format!("\"{key}\": {}", serde_json::to_string(value).ok()?))
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use super::fold_repeated_skill;
    use crate::compact::MICROCOMPACT_PLACEHOLDER;
    use crate::context_compression::{wire_tool_output, WireRewrite};
    use crate::{ContentBlock, ConversationMessage};

    const PATH: &str = "/Users/dev/.zo/skills/release-notes/SKILL.md";

    /// A procedure of `steps` lines, a quote and a tab in it so the JSON
    /// writer has something to escape.
    fn text(steps: usize) -> String {
        (1..=steps).fold(String::from("---\nname: release-notes\n---\n# Release notes\n"), |mut text, n| {
            let _ = writeln!(text, "Step {n}:\tsay \"what changed\" for a person, then check it.");
            text
        })
    }

    /// A `Skill` result as the tool writes it: its envelope, pretty-printed.
    fn loaded(skill: &str, args: Option<&str>, text: &str) -> String {
        serde_json::to_string_pretty(&serde_json::json!({
            "skill": skill, "path": PATH, "args": args,
            "description": "How release notes are written.", "origin": "global-zo", "prompt": text,
        }))
        .expect("json")
    }

    fn result(id: &str, output: &str) -> ConversationMessage {
        ConversationMessage::tool_result(id, "Skill", output, false)
    }

    /// The first load of a skill is its text, to the byte; the next one,
    /// while that text stands, is one line that names the skill and the call
    /// that hands the text back — whatever the second call said in `args`.
    #[test]
    fn a_skill_loaded_again_while_its_text_stands_is_one_line() {
        let body = text(40);
        let first = loaded("release-notes", Some("the 1.2 notes"), &body);
        assert_eq!(fold_repeated_skill(&[], first.clone()), first, "the first load is left as it is");

        let history = [result("load-1", &first)];
        let again = loaded("release-notes", Some("only the fixes this time"), &body);
        let line = fold_repeated_skill(&history, again.clone());
        assert!(line.starts_with("[skill] release-notes · already loaded: "), "{line}");
        assert!(line.ends_with("`Skill` with the same name hands it back whole."), "{line}");
        assert_eq!(line.lines().count(), 1, "{line}");
        assert!(!line.contains("Step 1:"), "the text is not repeated: {line}");
        assert!(line.len() * 5 < again.len(), "{} of {} chars", line.len(), again.len());
        // The line is plain text: the wire sends it as it is stored.
        assert_eq!(wire_tool_output(&line, "Skill", false, WireRewrite::Full), line);
    }

    /// Once the earlier copy is gone — the trim cleared it — the same call is
    /// answered whole again: the line pointed at text the model no longer has.
    #[test]
    fn a_skill_whose_earlier_text_was_cleared_is_handed_back_whole() {
        let body = text(40);
        let again = loaded("release-notes", None, &body);
        let cleared = [result("load-1", MICROCOMPACT_PLACEHOLDER)];
        assert_eq!(fold_repeated_skill(&cleared, again.clone()), again);
        // A load that failed is no copy either.
        let failed = [ConversationMessage::tool_result("load-1", "Skill", loaded("release-notes", None, &body), true)];
        assert_eq!(fold_repeated_skill(&failed, again.clone()), again);
    }

    /// Only the same text of the same file is a repeat: a skill whose file
    /// changed in between, the same text under another path, and another
    /// range of the same skill's lines are each sent as they are. The same
    /// range again is one line, under the name that asked it.
    #[test]
    fn only_the_same_text_of_the_same_file_is_a_repeat() {
        let body = text(40);
        let history = [result("load-1", &loaded("release-notes", None, &body))];

        let edited = loaded("release-notes", None, &body.replace("Step 7:", "Step 7 (new):"));
        assert_eq!(fold_repeated_skill(&history, edited.clone()), edited, "the file changed");

        let elsewhere = loaded("release-notes", None, &body).replace(PATH, "/Users/dev/work/.zo/skills/release-notes/SKILL.md");
        assert_eq!(fold_repeated_skill(&history, elsewhere.clone()), elsewhere, "another file");

        let lines: String = body.lines().skip(10).take(25).map(|line| format!("{line}\n")).collect();
        let range = loaded("release-notes#L11-L35", None, &lines);
        assert_eq!(fold_repeated_skill(&history, range.clone()), range, "a range is not the whole");
        let history = [result("load-1", &loaded("release-notes", None, &body)), result("load-2", &range)];
        let line = fold_repeated_skill(&history, range.clone());
        assert!(line.starts_with("[skill] release-notes#L11-L35 · already loaded: "), "{line}");
    }

    /// The text also stands when a list brought it: `skill_load` and
    /// `skill_search` answer with the same member inside `skills`.
    #[test]
    fn a_skill_a_list_already_brought_is_one_line() {
        let body = text(40);
        let list = serde_json::to_string_pretty(&serde_json::json!({
            "skills": [{
                "skill": "release-notes", "path": PATH, "description": "How release notes are written.",
                "origin": "global-zo", "prompt": body,
            }],
            "unknown": [],
        }))
        .expect("json");
        let history = [ConversationMessage::tool_result("load-1", "CapabilityInvoke", list, false)];
        let line = fold_repeated_skill(&history, loaded("release-notes", None, &body));
        assert!(line.starts_with("[skill] release-notes · already loaded: "), "{line}");
    }

    /// What was appended after the envelope — a hook's lines — stays after
    /// the line, and an earlier result that carries such lines is still a
    /// copy of the text.
    #[test]
    fn a_hooks_lines_after_the_envelope_are_kept() {
        let body = text(40);
        let said = "\n\nHook feedback:\nloaded once more";
        let history = [result("load-1", &format!("{}{said}", loaded("release-notes", None, &body)))];
        let line = fold_repeated_skill(&history, format!("{}{said}", loaded("release-notes", None, &body)));
        assert!(line.starts_with("[skill] release-notes · already loaded: "), "{line}");
        assert!(line.ends_with(said), "{line}");
    }

    /// The line is under the trim's floor for a name of 40 characters — the
    /// longest installed name with a range of its lines asked is shorter — so
    /// the trim neither clears it nor counts it among the results it keeps.
    #[test]
    fn the_line_is_under_the_trims_floor() {
        let name = format!("{}#L476-L1070", "n".repeat(28));
        assert_eq!(name.len(), 40);
        let body = text(40);
        let history = [result("load-1", &loaded(&name, None, &body))];
        let line = fold_repeated_skill(&history, loaded(&name, None, &body));
        assert!(line.starts_with("[skill] nnnn"), "{line}");
        assert!(line.len() < crate::MICROCOMPACT_MIN_OUTPUT_BYTES, "{} bytes: {line}", line.len());
    }

    /// What is not one skill's envelope is not read as one: a result that is
    /// not JSON, an envelope with a key this crate has not heard of, and a
    /// skill so short that the line would be longer than its text.
    #[test]
    fn what_is_not_a_repeated_skill_is_left_as_it_is() {
        let body = text(40);
        let history = [result("load-1", &loaded("release-notes", None, &body))];
        for plain in ["contents", "{\"stdout\": \"ok\"}", ""] {
            assert_eq!(fold_repeated_skill(&history, plain.to_string()), plain);
        }
        let unheard = loaded("release-notes", None, &body).replacen('{', "{\n  \"pinned\": true,", 1);
        assert!(serde_json::from_str::<serde_json::Value>(&unheard).is_ok(), "{unheard}");
        assert_eq!(fold_repeated_skill(&history, unheard.clone()), unheard);

        let short = loaded("tiny", None, "Say hello.\n");
        let history = [result("load-1", &short)];
        assert_eq!(fold_repeated_skill(&history, short.clone()), short);
    }

    /// The fixture is the shape the tests above stand on: a stored result is
    /// one `ToolResult` block whose output is the envelope.
    #[test]
    fn the_fixture_is_a_stored_skill_result() {
        let message = result("load-1", &loaded("release-notes", None, &text(3)));
        assert!(matches!(
            message.blocks.as_slice(),
            [ContentBlock::ToolResult { tool_name, output, is_error: false, .. }]
                if tool_name == "Skill" && output.contains("\"prompt\": \"---\\nname: release-notes")
        ));
    }
}
