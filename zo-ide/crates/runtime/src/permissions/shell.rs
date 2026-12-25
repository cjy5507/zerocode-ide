//! What a permission rule says of a shell line. A refusal or a question holds
//! for a program however the line comes to run it: behind `cd x &&`, `sudo` or a
//! path, in a substitution or in a script handed to `sh -c`. An allow lets no
//! more of a line run than the commands it names.

use std::rc::Rc;

use glob::Pattern;
use serde_json::Value;
use zerocode_core::shell_rule::commands::{commands_read, CommandRead, Run};

use super::{contains_glob_meta, is_literal_rule_content, tool_key, About, Act, ActName, Folders, PermissionRuleMatcher, POWERSHELL_TOOL};
use crate::kill_guard::powershell;
use core_types::tool_names::CoreTool;

mod files;

/// How many letters the spellings of the programs of a line may come to. Chosen,
/// not measured: past it one stands behind thousands of options.
const MOST_LETTERS: usize = 1 << 20;

/// What a rule that names a command says beside its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Named {
    /// The rule with the name of its program as [`folded`] has it, for a refusal
    /// or a question.
    folded: PermissionRuleMatcher,
    /// It may mean more than one command with its words: it holds an operator,
    /// or begins with a wildcard.
    wide: bool,
    /// How many programs its words name before its first wildcard: an allow of
    /// `sudo *` lets `sudo` run and not what it starts. One that begins with a
    /// wildcard names none, and lets a program run that starts no other.
    programs: usize,
}

/// One program a shell line runs, and the command it stands in.
pub(super) struct Ran {
    /// The whole line.
    line: Rc<str>,
    /// Its command as typed.
    typed: Rc<str>,
    /// What else a rule that may mean more than one command is held against.
    seen_as: Rc<[String]>,
    /// Every way to say what it runs.
    spelled: Vec<String>,
    /// Whether a pattern may allow the command.
    plain: bool,
    /// What a pattern has to say to allow the programs of the command: all of it
    /// for the first, and for each behind that its own part, empty when the
    /// command changes what that part does.
    parts: Rc<[String]>,
    /// Which of them it is.
    at: usize,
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
    let mut room = MOST_LETTERS;
    for CommandRead { typed, plain, reads, mut runs, also, seen_as, from, into, more } in commands {
        let parts: Rc<[String]> = parts(&typed, &runs).into();
        let (typed, seen_as): (Rc<str>, Rc<[String]>) = (typed.into(), seen_as.into());
        if runs.is_empty() {
            runs.push(Run::default());
        }
        let mut redirected = files.as_ref().map(|files| files.redirected(&from, &into)).unwrap_or_default();
        let mut add = |ran: Ran, words: &[String], reads: bool, grants: bool| {
            let ran = Rc::new(ran);
            let act = |shown: String, file: Vec<ActName<'a>>| {
                let program = ActName { tool: tool.clone(), about: About::default(), grants, by_path: !grants, ran: Some(ran.clone()) };
                Act { shown, names: std::iter::once(program).chain(file).collect(), reads }
            };
            acts.push(act(tool_name.to_string(), Vec::new()));
            redirected.extend(files.as_mut().map(|files| files.named_by(words)).unwrap_or_default());
            acts.extend(redirected.drain(..).map(|(path, file)| act(format!("{tool_name} on {path}"), file)));
        };
        for (at, Run { words, .. }) in runs.iter().enumerate() {
            let spelled = spellings(words, &mut room);
            let more = more || spelled.is_none();
            let (line, typed, seen_as, parts) = (line.clone(), typed.clone(), seen_as.clone(), parts.clone());
            add(Ran { line, typed, seen_as, spelled: spelled.unwrap_or_default(), plain, parts, at, more }, words, reads, true);
        }
        // An allow of the command covers these: they only have to be refused by
        // no rule that names them.
        for words in &also {
            let spelled = spellings(words, &mut room);
            let text: Rc<str> = words.join(" ").into();
            let (more, spelled) = (spelled.is_none(), spelled.unwrap_or_default());
            add(Ran { line: text.clone(), typed: text, seen_as: Rc::default(), spelled, plain: false, parts: Rc::default(), at: 0, more }, words, true, false);
        }
    }
    acts
}

/// What a pattern has to say to allow each of `runs`, the programs of a command
/// that is `typed`. One behind a wrapper goes by its own part as well: allows of
/// `timeout *` and of `cargo test *` let `timeout 30 cargo test` run. It has none
/// where what stands before it sets a variable for it, or adds words to it.
fn parts(typed: &str, runs: &[Run]) -> Vec<String> {
    let before = runs.first().zip(runs.last()).map(|(first, last)| &first.words[..first.words.len().saturating_sub(last.words.len())]);
    let changed = runs.first().is_some_and(|first| first.typed != typed)
        || before.unwrap_or_default().iter().any(|word| word.contains('=') && !word.starts_with('-'))
        || runs.iter().any(|run| run.words.first().is_some_and(|word| ["xargs", "fd", "fdfind"].contains(&program(word).as_str())));
    let own = runs.iter().skip(1).map(|run| if changed { String::new() } else { run.typed.clone() });
    std::iter::once(typed.to_string()).chain(own).collect()
}

/// A `PowerShell` line, one command: a pattern may allow it only when nothing in
/// it can start a second one.
fn of_powershell(line: &str) -> Vec<CommandRead> {
    if line.is_empty() {
        return Vec::new();
    }
    let plain = !line.contains(|c: char| ";&|<>`$(){}\r\n".contains(c));
    let (runs, all) = powershell::programs(line);
    // `> file`, `2>> file`, `>file`.
    let written = |run: &[String]| {
        let target = |at: usize| {
            let file = run[at].trim_start_matches(|c: char| c.is_ascii_digit() || c == '*').strip_prefix('>')?.trim_start_matches('>');
            if file.is_empty() { run.get(at + 1).cloned() } else { Some(file.to_string()) }
        };
        (0..run.len()).filter_map(target).collect::<Vec<_>>()
    };
    let into = runs.iter().flat_map(|run| written(run)).collect();
    let runs = runs.into_iter().map(|words| Run { words, typed: String::new() }).collect();
    vec![CommandRead { typed: line.to_string(), plain, runs, into, more: !all, ..CommandRead::default() }]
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
/// by its name, and without the options before its first argument and behind it,
/// one after the other, each with the word that may be its value. `git -C . push
/// --force x` is `git push x` as well. `None` when they come to more letters than
/// there is `room` for.
fn spellings(run: &[String], room: &mut usize) -> Option<Vec<String>> {
    let Some((word, args)) = run.split_first() else {
        return Some(Vec::new());
    };
    // One filled in at run time may be an option, or nothing.
    let option = |at: usize| args.get(at).map(|arg| arg.is_empty() || arg.starts_with(['-', '+']));
    let without_options = |mut at: usize| {
        let mut starts = vec![at];
        while option(at) == Some(true) {
            at += 1;
            starts.push(at);
            if option(at) == Some(false) {
                at += 1;
                starts.push(at);
            }
        }
        starts
    };
    let name = program(word);
    let names: Vec<&str> = std::iter::once(word.as_str()).chain((name != *word).then_some(name.as_str())).collect();
    let mut spelled = Vec::new();
    for from in without_options(0) {
        // All of the rest, or its first word and what stands behind the options
        // after that.
        let behind = if option(from) == Some(false) { without_options(from + 1) } else { Vec::new() };
        let shorter = behind.into_iter().skip(1).map(|behind| [&args[from..=from], &args[behind..]].concat());
        for rest in std::iter::once(args[from..].to_vec()).chain(shorter) {
            let rest: String = rest.iter().flat_map(|arg| [" ", arg.as_str()]).collect();
            for name in &names {
                *room = room.checked_sub(name.len() + rest.len())?;
                spelled.push(format!("{name}{rest}"));
            }
        }
    }
    Some(spelled)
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
        let programs = commands_read(fixed).iter().map(|command| command.runs.len()).max().unwrap_or_default().max(usize::from(!fixed.is_empty()));
        let said = if prefix { said } else { one_star(said) };
        let folded = match Pattern::new(&said) {
            _ if prefix => PermissionRuleMatcher::Prefix(said),
            Ok(pattern) if contains_glob_meta(&said) => PermissionRuleMatcher::Glob(pattern),
            _ => PermissionRuleMatcher::Exact(said),
        };
        let wide = text.starts_with(['*', '?', '[']) || text.contains(['|', '&', ';', '<', '>', '(', '`', '\n']);
        Self { folded, wide, programs }
    }

    /// Whether a refusal or a question that reads as `matcher` holds for `ran`:
    /// it may mean the command or the program it runs, and one with an operator
    /// the line or a part of it.
    pub(super) fn hold_back(&self, matcher: &PermissionRuleMatcher, ran: &Ran) -> bool {
        let wide = self.wide || matches!(matcher, PermissionRuleMatcher::Exact(_));
        let more = wide.then(|| std::iter::once(&*ran.line).chain(ran.seen_as.iter().map(String::as_str)));
        let mut texts = std::iter::once(&*ran.typed).chain(ran.spelled.iter().map(String::as_str)).chain(more.into_iter().flatten());
        ran.more || texts.any(|text| meets(matcher, text) || meets(&self.folded, text))
    }

    /// Whether an allow that reads as `matcher` lets `ran` run. A text allows the
    /// whole line it is, letter for letter, as it was approved; a pattern as many
    /// programs as it names, from the one on whose part it is the text of.
    pub(super) fn let_through(&self, matcher: &PermissionRuleMatcher, ran: &Ran) -> bool {
        let part = |says: &dyn Fn(&str) -> bool| {
            let named = if ran.parts.len() == 1 { 1 } else { self.programs.min(ran.at + 1) };
            let mut parts = ran.parts.iter().take(ran.at + 1).rev().take(named);
            ran.plain && !ran.more && parts.any(|part| !part.is_empty() && says(part))
        };
        match matcher {
            PermissionRuleMatcher::Exact(text) => *text == *ran.line,
            PermissionRuleMatcher::Glob(pattern) if is_literal_rule_content(pattern.as_str()) => pattern.matches(&ran.line),
            PermissionRuleMatcher::Prefix(start) => part(&|part| {
                let after = part.strip_prefix(start.as_str());
                after.is_some_and(|after| start.ends_with(char::is_whitespace) || after.is_empty() || after.starts_with(char::is_whitespace))
            }),
            matcher => part(&|part| meets(matcher, part)),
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
