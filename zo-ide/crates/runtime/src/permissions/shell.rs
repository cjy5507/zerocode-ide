//! What a permission rule says of a shell line. A refusal or a question holds
//! for a program however the line comes to run it: behind `cd x &&`, `sudo` or a
//! path, in a substitution or in a script handed to `sh -c`. An allow lets no
//! more of a line run than the commands it names.

use std::rc::Rc;

use glob::Pattern;
use serde_json::Value;
use zerocode_core::shell_rule::commands::{commands_read, CommandRead};

use super::{contains_glob_meta, is_literal_rule_content, tool_key, About, Act, ActName, Folders, PermissionRuleMatcher, POWERSHELL_TOOL};
use crate::kill_guard::powershell;
use core_types::tool_names::CoreTool;

mod files;

/// How many letters the spellings of one program may come to. Chosen, not
/// measured: past it a program stands behind thousands of options.
const MOST_LETTERS: usize = 1 << 20;

/// What a rule that names a command says beside its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Named {
    /// The rule with the name of its program as [`folded`] has it, for a refusal
    /// or a question.
    folded: PermissionRuleMatcher,
    /// How many programs its words name before its first wildcard, one at
    /// least: an allow of `sudo *` lets `sudo` run and not what it starts.
    programs: usize,
}

/// One program a shell line runs, and the command it stands in.
pub(super) struct Ran {
    /// The whole line.
    line: Rc<str>,
    /// Its command as typed.
    typed: Rc<str>,
    /// Every way to say what it runs.
    spelled: Vec<String>,
    /// Whether a pattern may allow the command.
    plain: bool,
    /// How many programs the command runs.
    programs: usize,
    /// The command may run more than was read.
    more: bool,
}

/// Whether `tool` is a tool, by its key, that runs a shell line.
pub(super) fn is_shell(tool: &str) -> bool {
    tool == CoreTool::Bash.handler() || tool == POWERSHELL_TOOL
}

/// The programs the line of a shell call runs, each once for every file it names
/// when the rules, seen from `folders`, speak of files. None when it holds no
/// line.
pub(super) fn programs_run<'a>(tool_name: &str, arguments: &Value, folders: Option<Folders<'_>>) -> Vec<Act<'a>> {
    let line = arguments.get("command").and_then(Value::as_str).unwrap_or_default().trim();
    let tool = tool_key(tool_name);
    let commands = if tool == POWERSHELL_TOOL { of_powershell(line) } else { commands_read(line) };
    let line: Rc<str> = line.into();
    let mut files = folders.map(|folders| files::Files::of(&line, folders));
    let mut acts = Vec::new();
    for CommandRead { typed, plain, reads, mut runs, from, into, more } in commands {
        let typed: Rc<str> = typed.into();
        let programs = runs.len();
        if runs.is_empty() {
            runs.push(Vec::new());
        }
        let mut redirected = files.as_ref().map(|files| files.redirected(&from, &into)).unwrap_or_default();
        for run in runs {
            let spelled = spellings(&run);
            let more = more || spelled.is_none();
            let ran = Rc::new(Ran { line: line.clone(), typed: typed.clone(), spelled: spelled.unwrap_or_default(), plain, programs, more });
            let act = |shown: String, file: Vec<ActName<'a>>| {
                let program = ActName { tool: tool.clone(), about: About::default(), grants: true, by_path: false, ran: Some(ran.clone()) };
                Act { shown, names: std::iter::once(program).chain(file).collect(), reads }
            };
            acts.push(act(tool_name.to_string(), Vec::new()));
            redirected.extend(files.as_mut().map(|files| files.named_by(&run)).unwrap_or_default());
            acts.extend(redirected.drain(..).map(|(path, file)| act(format!("{tool_name} on {path}"), file)));
        }
    }
    acts
}

/// A `PowerShell` line, one command: a pattern may allow it only when nothing in
/// it can start a second one.
fn of_powershell(line: &str) -> Vec<CommandRead> {
    if line.is_empty() {
        return Vec::new();
    }
    let plain = !line.contains(|c: char| ";&|<>`$(){}\r\n".contains(c));
    let runs = powershell::programs(line);
    // `> file`, `2>> file`, `>file`.
    let written = |run: &Vec<String>| {
        let target = |at: usize| {
            let file = run[at].trim_start_matches(|c: char| c.is_ascii_digit() || c == '*').strip_prefix('>')?.trim_start_matches('>');
            if file.is_empty() { run.get(at + 1).cloned() } else { Some(file.to_string()) }
        };
        (0..run.len()).filter_map(target).collect::<Vec<_>>()
    };
    let into = runs.iter().flat_map(written).collect();
    vec![CommandRead { typed: line.to_string(), plain, runs, into, ..CommandRead::default() }]
}

/// The name of the program that `word`, the first of a run, starts.
fn program(word: &str) -> String {
    folded(word.rsplit(['/', '\\']).next().unwrap_or(word))
}

/// `word` with its letters folded as a disk that knows no case folds them, and
/// without the ending Windows adds to a program.
fn folded(word: &str) -> String {
    let name = word.to_uppercase().to_lowercase();
    let ending = [".exe", ".cmd", ".bat", ".com"].into_iter().find_map(|ending| name.strip_suffix(ending));
    ending.map_or(name.clone(), str::to_string)
}

/// What `run` runs, in every way a rule may say it: the program as written and
/// by its name, and with the options before its first argument left out, one
/// after the other, each with the word that may be its value. `git -C . push x`
/// is `git push x` as well. `None` when they are too many to tell.
fn spellings(run: &[String]) -> Option<Vec<String>> {
    let Some((word, args)) = run.split_first() else {
        return Some(Vec::new());
    };
    let option = |at: usize| args.get(at).map(|arg| arg.starts_with(['-', '+']));
    let mut starts = vec![0];
    let mut at = 0;
    while option(at) == Some(true) {
        at += 1;
        starts.push(at);
        if option(at) == Some(false) {
            at += 1;
            starts.push(at);
        }
    }
    let letters: usize = run.iter().map(|word| word.len() + 1).sum();
    if letters * starts.len() > MOST_LETTERS {
        return None;
    }
    let name = program(word);
    let names = std::iter::once(word.as_str()).chain((name != *word).then_some(name.as_str()));
    let said = |name: &str, from: usize| [&[name.to_string()], &args[from..]].concat().join(" ");
    Some(names.flat_map(|name| starts.iter().map(move |from| said(name, *from))).collect())
}

impl Named {
    /// What `matcher` names, unless it is every command.
    pub(super) fn by(matcher: &PermissionRuleMatcher) -> Option<Self> {
        let (PermissionRuleMatcher::Exact(text) | PermissionRuleMatcher::Prefix(text)) = matcher else {
            let PermissionRuleMatcher::Glob(pattern) = matcher else { return None };
            return Some(Self::reading(pattern.as_str(), false));
        };
        Some(Self::reading(text, matches!(matcher, PermissionRuleMatcher::Prefix(_))))
    }

    fn reading(text: &str, prefix: bool) -> Self {
        let (program, rest) = text.split_at(text.find(char::is_whitespace).unwrap_or(text.len()));
        let said = folded(program) + rest;
        let fixed = if prefix { text } else { &text[..text.find(['*', '?', '[']).unwrap_or(text.len())] };
        let programs = commands_read(fixed).iter().map(|command| command.runs.len()).max().unwrap_or_default().max(1);
        let said = if prefix { said } else { one_star(said) };
        let folded = match Pattern::new(&said) {
            _ if prefix => PermissionRuleMatcher::Prefix(said),
            Ok(pattern) if contains_glob_meta(&said) => PermissionRuleMatcher::Glob(pattern),
            _ => PermissionRuleMatcher::Exact(said),
        };
        Self { folded, programs }
    }

    /// Whether a refusal or a question that reads as `matcher` holds for `ran`:
    /// it may mean the line, the command or the program it runs.
    pub(super) fn hold_back(&self, matcher: &PermissionRuleMatcher, ran: &Ran) -> bool {
        let mut texts = [&*ran.line, &*ran.typed].into_iter().chain(ran.spelled.iter().map(String::as_str));
        ran.more || texts.any(|text| meets(matcher, text) || meets(&self.folded, text))
    }

    /// Whether an allow that reads as `matcher` lets `ran` run. A text allows the
    /// whole line it is, letter for letter, as it was approved; a pattern one
    /// command that runs no more programs than it names.
    pub(super) fn let_through(&self, matcher: &PermissionRuleMatcher, ran: &Ran) -> bool {
        let one_command = ran.plain && !ran.more && ran.programs <= self.programs;
        match matcher {
            PermissionRuleMatcher::Exact(text) => *text == *ran.line,
            PermissionRuleMatcher::Glob(pattern) if is_literal_rule_content(pattern.as_str()) => pattern.matches(&ran.line),
            PermissionRuleMatcher::Prefix(start) => {
                let ends = start.ends_with(char::is_whitespace);
                let after = ran.typed.strip_prefix(start.as_str());
                one_command && after.is_some_and(|after| ends || after.is_empty() || after.starts_with(char::is_whitespace))
            }
            matcher => one_command && meets(matcher, &ran.typed),
        }
    }
}

/// `pattern` with one star for each row of them: to a shell and to a rule about a
/// command `**` is a wildcard like `*`, and to a glob of paths another one.
fn one_star(mut pattern: String) -> String {
    while pattern.contains("**") {
        pattern = pattern.replace("**", "*");
    }
    pattern
}

/// Whether `text` is what `matcher` says. `git push *` is `git push` too.
fn meets(matcher: &PermissionRuleMatcher, text: &str) -> bool {
    match matcher {
        PermissionRuleMatcher::Exact(expected) => text == expected,
        PermissionRuleMatcher::Prefix(prefix) => text.starts_with(prefix.as_str()),
        PermissionRuleMatcher::Glob(pattern) => {
            pattern.matches(text) || pattern.as_str().ends_with(" *") && pattern.matches(&format!("{text} "))
        }
        PermissionRuleMatcher::Any | PermissionRuleMatcher::Host(_) | PermissionRuleMatcher::Files(_) => false,
    }
}

#[cfg(test)]
mod tests;
