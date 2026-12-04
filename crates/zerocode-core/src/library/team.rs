//! The team an agent is given where it reads subagents machine-wide
//! (2026-12-04, the person: 「agy를 어디서 부르든 Neon 팀으로」, t-148144), so
//! the team stands wherever the agent runs, in the window or outside it.
//!
//! Antigravity's: three subagents in `~/.gemini/config/agents/`, the folder
//! its docs name for all projects (antigravity.google/docs/subagents,
//! "Global Customizations"). The frontmatter is what agy 1.5.23's own guide
//! for bringing in subagents asks for: `subagent: true` and
//! `mainAgent: false`, and `tools` always written in its own tool names,
//! because an agent without the line gets only a small read-only set.
//! `model` takes a tier, never a model's name (`inherit`, `flash`, `pro`):
//!
//! - `zerocode-planner` reads and plans, on the conversation's own model;
//! - `zerocode-implementer` carries a step out, on the same model;
//! - `zerocode-verifier` checks the work on the `pro` tier, a model other than
//!   the one that did it, and is given no tool that edits or writes a file.
//!
//! A file goes down once for each place, where nothing stands: a file of the
//! same name the person keeps is never written over, and one they took out
//! stays out. Nothing here touches the disk; `library_runtime` writes.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The subagent files an agent is given, and the folder under the home it
/// reads them from.
#[derive(Debug, Clone, Copy)]
pub struct Team {
    pub folder: &'static str,
    /// `(file name, text)`, written as they stand.
    pub files: &'static [(&'static str, &'static str)],
}

/// Antigravity's team.
pub const ANTIGRAVITY: Team = Team {
    folder: ".gemini/config/agents",
    files: &[
        (
            "zerocode-planner.md",
            include_str!("team/zerocode-planner.md"),
        ),
        (
            "zerocode-implementer.md",
            include_str!("team/zerocode-implementer.md"),
        ),
        (
            "zerocode-verifier.md",
            include_str!("team/zerocode-verifier.md"),
        ),
    ],
};

/// Every place `team` puts a file under `home`.
#[must_use]
pub fn places(team: &Team, home: &Path) -> Vec<PathBuf> {
    team.files
        .iter()
        .map(|(name, _)| home.join(team.folder).join(name))
        .collect()
}

/// The files of `team` to write under `home` now: each one whose place no
/// earlier round looked at (`seeded`) and where nothing `stands`.
#[must_use]
pub fn to_seed(
    team: &Team,
    home: &Path,
    seeded: &BTreeSet<PathBuf>,
    stands: impl Fn(&Path) -> bool,
) -> Vec<(PathBuf, &'static str)> {
    places(team, home)
        .into_iter()
        .zip(team.files.iter().map(|(_, text)| *text))
        .filter(|(place, _)| !seeded.contains(place) && !stands(place))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The frontmatter of a subagent file, one `key: value` a line, with a
    /// list's items joined by commas.
    fn head(text: &str) -> std::collections::BTreeMap<String, String> {
        let body = text.strip_prefix("---\n").expect("frontmatter first");
        let (head, _) = body.split_once("\n---\n").expect("frontmatter closed");
        let mut keys = std::collections::BTreeMap::<String, String>::new();
        let mut last = String::new();
        for line in head.lines() {
            if let Some(item) = line.strip_prefix("  - ") {
                let held = keys.entry(last.clone()).or_default();
                if !held.is_empty() {
                    held.push(',');
                }
                held.push_str(item);
            } else {
                let (key, value) = line.split_once(':').expect("key: value");
                last = key.to_string();
                keys.insert(last.clone(), value.trim().to_string());
            }
        }
        keys
    }

    /// Each file is a subagent agy loads: named for its file, described,
    /// kept a subagent, given only tool names agy has, on a tier it takes.
    #[test]
    fn each_team_file_is_a_subagent_agy_reads() {
        let tools = [
            "read_file",
            "edit_file",
            "write_file",
            "run_command",
            "manage_task",
            "search_web",
        ];
        for (name, text) in ANTIGRAVITY.files {
            let keys = head(text);
            assert_eq!(
                Some(keys["name"].as_str()),
                name.strip_suffix(".md"),
                "{name}"
            );
            assert!(keys["description"].len() > 40, "{name}");
            assert_eq!(keys["subagent"], "true", "{name}");
            assert_eq!(keys["mainAgent"], "false", "{name}");
            assert!(
                ["inherit", "flash", "pro"].contains(&keys["model"].as_str()),
                "{name}"
            );
            assert!(!keys["tools"].is_empty(), "{name}");
            for tool in keys["tools"].split(',') {
                assert!(tools.contains(&tool), "{name}: {tool}");
            }
        }
    }

    /// Planning and doing run on the conversation's model; the check runs
    /// on another tier and can change no file.
    #[test]
    fn the_verifier_checks_on_another_tier_and_edits_nothing() {
        let keys = |file: &str| {
            head(
                ANTIGRAVITY
                    .files
                    .iter()
                    .find(|(name, _)| *name == file)
                    .expect(file)
                    .1,
            )
        };
        let verifier = keys("zerocode-verifier.md");
        assert_eq!(verifier["model"], "pro");
        // Every tool it holds is on the read-only list: a shell command can
        // change a file as well as an edit tool can (t-148144).
        for tool in verifier["tools"].split(',') {
            assert!(
                ["read_file", "search_web", "manage_task"].contains(&tool),
                "the verifier holds {tool}: {verifier:?}"
            );
        }
        let planner = keys("zerocode-planner.md");
        assert_eq!(planner["model"], "inherit");
        assert!(
            !planner["tools"].contains("run_command") && !planner["tools"].contains("edit_file")
        );
        assert_eq!(keys("zerocode-implementer.md")["model"], "inherit");
    }

    /// A place looked at before, or where something stands, gets nothing.
    #[test]
    fn a_place_seeded_or_standing_is_not_written() {
        let home = Path::new("/home/example");
        let all = places(&ANTIGRAVITY, home);
        assert_eq!(
            all[0],
            PathBuf::from("/home/example/.gemini/config/agents/zerocode-planner.md")
        );
        assert_eq!(
            to_seed(&ANTIGRAVITY, home, &BTreeSet::new(), |_| false).len(),
            3
        );
        let seeded = BTreeSet::from([all[0].clone()]);
        let left: Vec<PathBuf> = to_seed(&ANTIGRAVITY, home, &seeded, |place| place == all[1])
            .into_iter()
            .map(|(place, _)| place)
            .collect();
        assert_eq!(left, vec![all[2].clone()]);
    }
}
