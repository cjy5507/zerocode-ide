//! The programs a shell command runs, reached the way the shell will run
//! them (t-80602): through `&&`, `;` and `|`, leading assignments, wrappers
//! (`sudo`, `nice`, `env`, `xargs`, …), a path's last part, the string of an
//! `sh -c` or an `eval`, a shell fed a here-document or an `echo` pipe, and
//! every command substitution. The kill guard reads its calls through this
//! walk ([`super::kill::kill_calls`]) and zo's desk guard the programs it
//! names ([`programs_run`], t-104888); neither splits a command line its own
//! way.

use std::collections::HashSet;

use super::SHELL_COMMANDS;
use super::parse::{WRAPPER_COMMANDS, split_command_segments};
use super::script::{self, Command, Script, Word};

/// How many times an `sh -c` or `eval` string is read inside another before
/// the rest is called unreadable. Chosen, not measured: the incident nested
/// none, a hand-written script rarely goes past two (`ssh … "bash -c '…'"`),
/// and each level is read again in full, so the bound keeps a hostile string
/// from costing the hook its 800 ms.
const MAX_STRING_DEPTH: usize = 8;

/// Wrappers that run the command after them and are not in
/// [`WRAPPER_COMMANDS`], which the intent classifier reads.
const RUNS_THE_NEXT_COMMAND: &[&str] = &[
    "sudo",
    "command",
    "exec",
    "builtin",
    "watch",
    "flock",
    "caffeinate",
    "busybox",
    "arch",
    "script",
    "sandbox-exec",
];

/// bash's long options that hold a `c`, an `o` or an `s`: it takes them with
/// one dash as well, where they are no cluster of short ones.
const BASH_LONG_OPTIONS: &[&str] = &[
    "rcfile",
    "init-file",
    "norc",
    "noprofile",
    "noediting",
    "login",
    "posix",
    "restricted",
    "verbose",
    "version",
    "protected",
    "dump-strings",
    "dump-po-strings",
];

/// What a walk does at each step: which text it reads, and what it makes of
/// each program the shell will run.
pub(super) trait Walker {
    /// Whether a string the shell is handed as a script whose letters are
    /// filled in at run time is read anyway, its letters only. When not, it
    /// is [`Walker::unread`].
    const READS_FILLED_IN: bool;

    /// Whether `text` — the whole command, or a string handed to a shell —
    /// is worth reading at all; one that is not is passed over unread.
    fn worth_reading(&self, text: &str) -> bool;

    /// A string handed to a shell that the walk does not read: filled in at
    /// run time (unless [`Walker::READS_FILLED_IN`]), or nested past
    /// `MAX_STRING_DEPTH`.
    fn unread(&mut self, text: &str);

    /// Substitutions nested too deep for the reader were left unread.
    fn overflowed(&mut self);

    /// A program the shell will run: `program` is its name
    /// ([`program_name`]), `words` start at its command word, `command` is
    /// the simple command it sits in, `upstream` the commands before it in
    /// its pipeline, and `fed` says an `xargs` feeds it their output.
    fn program(
        &mut self,
        program: &str,
        words: &[Word],
        command: &Command,
        upstream: &[Command],
        fed: bool,
    );

    /// The programs of `command` come next, fed by the commands `upstream`.
    /// `handed`: it stands in a script a shell is handed, or in a piece of a
    /// text the shells may read apart.
    fn command(&mut self, _command: &Command, _upstream: &[Command], _handed: bool) {}

    /// `words` start what the walk goes on to: the program behind a wrapper or
    /// a `find -exec`, a script file, or a `script` the shell is handed.
    fn starts(&mut self, _words: &[Word], _script: bool) {}

    /// `words` are the file a shell is told to run, and its arguments.
    fn file(&mut self, _words: &[Word]) {}

    /// The shells may read a text apart ([`Script::unsure`]).
    fn unsure(&mut self) {}

    /// The pieces of such a text are read next, or have been read.
    fn pieces(&mut self, _next: bool) {}
}

/// Walk `command` with `walker`, when it is worth reading.
pub(super) fn walk(command: &str, walker: &mut impl Walker) {
    if walker.worth_reading(command) {
        let mut walk = Walk {
            walker,
            printed: Vec::new(),
            seen: HashSet::new(),
            hungry: false,
            pieces: false,
        };
        walk.text(command, 0);
        walk.feed();
    }
}

/// What a command prints or is handed as its input, for a shell that reads it.
struct Printed {
    text: String,
    depth: usize,
    /// A shell is known to run it.
    runs: bool,
}

/// One walk of a command, and the texts in it a shell may be reading.
struct Walk<'w, W> {
    walker: &'w mut W,
    printed: Vec<Printed>,
    /// The texts already read that a shell reads from its input.
    seen: HashSet<String>,
    /// A shell reads a script from where the walk does not follow it: out of
    /// a group, through a second pipe, from a file descriptor. It may be any
    /// text the line prints.
    hungry: bool,
    /// The pieces of an unsure text are being read.
    pieces: bool,
}

impl<W: Walker> Walk<'_, W> {
    /// Read `text` as a script. One the shells may read apart is cut at its
    /// operators too, and each piece read by itself: what a quote or a
    /// here-document holds here is a command there.
    fn text(&mut self, text: &str, depth: usize) {
        let script = script::read(text);
        self.script(&script, depth);
        if script.unsure {
            self.walker.unsure();
        }
        if script.unsure && !self.pieces {
            self.pieces = true;
            self.walker.pieces(true);
            for piece in split_command_segments(text) {
                if self.walker.worth_reading(piece) {
                    self.script(&script::read(piece), depth + 1);
                }
            }
            self.pieces = false;
            self.walker.pieces(false);
        }
    }

    fn script(&mut self, script: &Script, depth: usize) {
        if script.overflowed {
            self.walker.overflowed();
        }
        for pipeline in &script.pipelines {
            for (at, command) in pipeline.iter().enumerate() {
                let inside = self.printed.len();
                for nested in command.scripts() {
                    self.script(nested, depth);
                }
                self.walker.command(command, &pipeline[..at], depth > 0);
                self.step(&command.words, command, &pipeline[..at], depth, inside);
            }
        }
    }

    /// The program `words` of `command` start: through wrappers, an `xargs`
    /// that feeds it the output of `upstream`, a shell's `-c` string or input,
    /// an `eval`, a `find -exec`. What its substitutions print stands in
    /// `printed` from `inside` on.
    fn step(
        &mut self,
        mut words: &[Word],
        command: &Command,
        upstream: &[Command],
        depth: usize,
        inside: usize,
    ) {
        let mut fed = false;
        let mut wrapped = false;
        while let Some((first, args)) = words.split_first() {
            if first.text.is_empty() && first.expands() || first.text == "{" {
                // Filled in at run time, and maybe nothing (`$SUDO kill 1`),
                // or the group of a `time -p { kill 1; }`.
                words = args;
                continue;
            }
            let program = match program_name(&first.text) {
                // As Homebrew names the programs of GNU.
                name if name.strip_prefix('g').is_some_and(is_gnu_wrapper) => name[1..].to_string(),
                name => name,
            };
            // The reader takes a `time` off as a keyword, and leaves its options.
            let option = first.text.starts_with('-') && first.text != "-";
            let rest = if option {
                after_wrapper("time", words)
            } else {
                after_wrapper(&program, args)
            };
            let mut script = shell_script(&program, args);
            if let Some(rest) = rest {
                let options = &args[..args.len().saturating_sub(rest.len())];
                if program == "env"
                    && let Some(text) = split_string(options, rest)
                {
                    self.walker.starts(words, true);
                    self.run_text(&text, false, depth);
                    break;
                }
                fed |= program == "xargs";
                self.hungry |= program == "xargs" && options.iter().any(replaces);
                if !rest.is_empty() || !(fed || matches!(program.as_str(), "sudo" | "doas")) {
                    self.walker.starts(words, false);
                    words = rest;
                    wrapped = true;
                    continue;
                }
                // `sudo -s` starts a shell, and `xargs env` what it reads.
                script = Some(ShellScript::Input);
            }
            if script.is_some() || program == "eval" {
                self.walker
                    .starts(words, !matches!(script, Some(ShellScript::File(_))));
            }
            let text = match script {
                Some(ShellScript::Text(word)) => Some((word.text.clone(), word.expands())),
                Some(ShellScript::Input) => return self.input(command, upstream, fed, depth),
                Some(ShellScript::FilledIn) => {
                    if !command.here.is_empty() || !upstream.is_empty() {
                        self.input(command, upstream, fed, depth);
                    }
                    Some((String::new(), true))
                }
                Some(ShellScript::File(words)) => {
                    self.walker.file(words);
                    break;
                }
                None if program == "eval" => Some((
                    letters(args, " ").trim_start_matches("-- ").to_string(),
                    args.iter().any(Word::expands),
                )),
                None => None,
            };
            if let Some((text, expands)) = text {
                self.run_text(&text, expands, depth);
                // `eval "$(echo 'kill 1')"`, `sh <(echo 'kill 1')`.
                for printed in &mut self.printed[inside..] {
                    printed.runs |= expands;
                }
                break;
            }
            if wrapped && first.text.contains(char::is_whitespace) {
                // `flock f -c 'kill 1'`, `watch 'kill 1'`.
                self.walker.starts(words, true);
                self.run_text(&letters(words, " "), false, depth);
            }
            let started = started_by(&program, args);
            if !started.is_empty() {
                self.walker.starts(words, false);
            }
            for words in started {
                self.hungry |= fed && words.is_empty();
                if depth < MAX_STRING_DEPTH {
                    self.step(words, command, upstream, depth + 1, inside);
                } else {
                    self.walker.unread(&letters(words, " "));
                }
            }
            if program == "echo" || program == "printf" {
                self.print(letters(args, " "), depth);
                // `printf` prints each argument, and a line's end at a `\n`.
                self.print(letters(args, "\n").replace("\\n", "\n"), depth);
            }
            self.walker.program(&program, words, command, upstream, fed);
            break;
        }
        self.print_input(command, depth);
    }

    /// A program hands its input on, to a pipe or to what it starts.
    fn print_input(&mut self, command: &Command, depth: usize) {
        for text in &command.here {
            self.print(text.clone(), depth);
        }
    }

    /// A shell that runs what it reads: its here-document, or what the pipe
    /// brings it. Only a here-document says for sure that nothing else does.
    fn input(&mut self, command: &Command, upstream: &[Command], fed: bool, depth: usize) {
        if !command.here.is_empty() && !fed {
            for text in &command.here {
                self.run_text(text, false, depth);
            }
            return;
        }
        self.hungry = true;
        self.print_input(command, depth);
        if !fed && let Some((text, expands)) = printed_by(upstream) {
            self.run_text(&text, expands, depth);
            self.seen.insert(text);
        }
    }

    fn print(&mut self, text: String, depth: usize) {
        self.printed.push(Printed {
            text,
            depth,
            runs: false,
        });
    }

    /// Read what the line prints as the script of the shells that run it,
    /// each text once; they may print more.
    fn feed(&mut self) {
        loop {
            let hungry = self.hungry;
            let (run, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.printed)
                .into_iter()
                .partition(|printed| hungry || printed.runs);
            self.printed = kept;
            if run.is_empty() {
                return;
            }
            for Printed { text, depth, .. } in run {
                if self.seen.insert(text.clone()) {
                    self.run_text(&text, false, depth);
                }
            }
        }
    }

    /// A string the shell is handed as a script: read in its turn, or — when
    /// part of it is filled in at run time, or it is nested too deep — left
    /// to the walker as unread.
    fn run_text(&mut self, text: &str, expands: bool, depth: usize) {
        if !self.walker.worth_reading(text) {
            return;
        }
        if (expands && !W::READS_FILLED_IN) || depth >= MAX_STRING_DEPTH {
            self.walker.unread(text);
            return;
        }
        self.text(text, depth + 1);
    }
}

/// The letters of `words`, `between` them. What the shell fills in at run
/// time is left as `$_`, so a reader of them still meets something unknown.
fn letters(words: &[Word], between: &str) -> String {
    words
        .iter()
        .map(|word| match word.literal() {
            Some(text) => text.to_string(),
            None => format!("{}$_", word.text),
        })
        .collect::<Vec<_>>()
        .join(between)
}

/// The command lines `find` and `fd` start for what they find: the words
/// after an `-exec`, up to its `;` or `+`.
fn started_by<'w>(program: &str, args: &'w [Word]) -> Vec<&'w [Word]> {
    let starts: fn(&str) -> bool = match program {
        "find" => |word| matches!(word, "-exec" | "-execdir" | "-ok" | "-okdir"),
        "fd" | "fdfind" => |word| {
            matches!(word, "--exec" | "--exec-batch")
                || word.starts_with('-') && !word.starts_with("--") && word.ends_with(['x', 'X'])
        },
        _ => return Vec::new(),
    };
    let mut lines = Vec::new();
    let mut rest = args;
    while let Some(at) = rest.iter().position(|word| starts(&word.text)) {
        let words = &rest[at + 1..];
        let ends = |word: &Word| matches!(word.text.as_str(), ";" | "+");
        let end = words.iter().position(ends).unwrap_or(words.len());
        lines.push(&words[..end]);
        rest = &words[end..];
    }
    lines
}

/// Whether an option of `xargs` names letters it replaces by what it reads:
/// a program's name may be made of them.
fn replaces(option: &Word) -> bool {
    match option.text.strip_prefix("--") {
        Some(long) => long.starts_with('r'),
        None => option.text.starts_with('-') && option.text.contains(['I', 'i', 'J']),
    }
}

/// `env -S 'A=1 rm x'`: `env` splits the string into words of its own and
/// reads on. The line it is then, when one of its `options` is a `-S`.
fn split_string(options: &[Word], rest: &[Word]) -> Option<String> {
    let (at, first) = options.iter().enumerate().find_map(|(at, word)| {
        let text = word.text.as_str();
        let first = match text.strip_prefix("--") {
            Some(long) if long.starts_with('s') => long.split_once('=').map_or("", |it| it.1),
            None if text.starts_with('-') => text.split_once('S')?.1,
            _ => return None,
        };
        Some((at, first))
    })?;
    let after = letters(&options[at + 1..], " ");
    Some(format!("env {first} {after} {}", letters(rest, " ")))
}

/// One program a shell command runs ([`programs_run`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramRun {
    /// Its name: the command word's last path part, ASCII case folded.
    pub program: String,
    /// Its arguments' letters, the quoting taken off and every expansion
    /// left out.
    pub args: Vec<String>,
    /// What it reads on its input from here-documents and here-strings.
    pub input: Vec<String>,
}

/// Every program `command` runs, reached the way the kill guard reaches its
/// calls. `worth_reading` is asked first of the whole command and of every
/// string handed to a shell: text it says no to is not read, so a caller
/// that looks for a few names keeps every other command off the reader. A
/// string filled in at run time is read for its letters.
#[must_use]
pub fn programs_run(command: &str, worth_reading: impl Fn(&str) -> bool) -> Vec<ProgramRun> {
    struct Programs<F> {
        worth_reading: F,
        found: Vec<ProgramRun>,
    }
    impl<F: Fn(&str) -> bool> Walker for Programs<F> {
        const READS_FILLED_IN: bool = true;
        fn worth_reading(&self, text: &str) -> bool {
            (self.worth_reading)(text)
        }
        fn unread(&mut self, _text: &str) {}
        fn overflowed(&mut self) {}
        fn program(
            &mut self,
            program: &str,
            words: &[Word],
            command: &Command,
            _upstream: &[Command],
            _fed: bool,
        ) {
            self.found.push(ProgramRun {
                program: program.to_string(),
                args: words[1..].iter().map(|word| word.text.clone()).collect(),
                input: command.here.clone(),
            });
        }
    }
    let mut programs = Programs {
        worth_reading,
        found: Vec::new(),
    };
    walk(command, &mut programs);
    programs.found
}

/// The letters `echo` or `printf` hands a pipe, or the here-document a `cat`
/// without a file hands it (`cat <<'EOF' | bash`), when that is all upstream.
fn printed_by(upstream: &[Command]) -> Option<(String, bool)> {
    let [source] = upstream else { return None };
    let (program, args) = source.words.split_first()?;
    let program = program_name(program.literal()?);
    let args: Vec<&Word> = args
        .iter()
        .skip_while(|word| word.literal().is_some_and(|text| text.starts_with('-')))
        .collect();
    if program == "cat" {
        // A file operand is what `cat` prints instead; `-` is its input.
        return (args.is_empty() && !source.here.is_empty()).then(|| (source.here.concat(), false));
    }
    if program != "echo" && program != "printf" {
        return None;
    }
    let text = args
        .iter()
        .map(|word| word.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    Some((text, args.iter().any(|word| word.expands())))
}

/// The program a command word runs: its last path part, its case folded the
/// way a case-insensitive disk folds it — it finds `PKILL` too, and `sudo`
/// written with a long `ſ`.
pub(super) fn program_name(word: &str) -> String {
    let name = word.rsplit('/').next().unwrap_or(word);
    name.to_uppercase().to_lowercase()
}

/// The words after a wrapper's own options and arguments, when `program`
/// is a wrapper; `Some(&[])` for a wrapper that only looks a command up.
pub(super) fn after_wrapper<'w>(program: &str, args: &'w [Word]) -> Option<&'w [Word]> {
    if !WRAPPER_COMMANDS.contains(&program) && !RUNS_THE_NEXT_COMMAND.contains(&program) {
        return None;
    }
    let first = args.first().and_then(Word::literal);
    if program == "command" && matches!(first, Some("-v" | "-V")) {
        return Some(&[]);
    }
    let (short, long) = value_options(program);
    // `sudo`, `env` and a `time -p` set a `NAME=value` before the program.
    let sets = matches!(program, "sudo" | "env" | "time");
    let (mut options, mut filled) = (true, false);
    let mut at = 0;
    while let Some(word) = args.get(at) {
        let text = word.text.as_str();
        if text.is_empty() && word.expands() {
            // Nothing, or more options: `sudo $FLAGS -u root rm`.
            filled = true;
        } else if options && text == "--" {
            options = false;
        } else if options
            && text.starts_with('-')
            && (text != "-" || word.expands() || program == "env")
        {
            // What the shell fills in stands glued to the option:
            // `xargs -P$(nproc) rm`.
            at += usize::from(!word.expands() && takes_the_next(text, short, long));
        } else if !(sets && text.contains('=')) {
            break;
        }
        at += 1;
    }
    // The first operand is always the time (`.5`, `${T}s`), the lock or the
    // file written, unless that was filled in.
    if matches!(program, "timeout" | "flock" | "script") {
        let next = args.get(at).map_or("", |word| word.text.as_str());
        at += usize::from(!filled || next.starts_with(|c: char| c.is_ascii_digit() || c == '.'));
    }
    Some(args.get(at..).unwrap_or_default())
}

/// Whether `name` is a wrapper that comes with GNU's tools.
fn is_gnu_wrapper(name: &str) -> bool {
    matches!(
        name,
        "timeout" | "nice" | "nohup" | "stdbuf" | "env" | "xargs" | "time"
    )
}

/// The options of a wrapper that take a value: the short ones' letters, and
/// the long ones by name.
fn value_options(wrapper: &str) -> (&'static str, &'static [&'static str]) {
    match wrapper {
        "sudo" => (
            "ughpCUrtDRT",
            &[
                "user",
                "group",
                "host",
                "prompt",
                "close-from",
                "other-user",
                "role",
                "type",
                "chdir",
                "chroot",
                "command-timeout",
            ],
        ),
        "doas" => ("uC", &[]),
        "xargs" => (
            "IJLnPRSsEda",
            &[
                "max-args",
                "max-procs",
                "max-chars",
                "arg-file",
                "delimiter",
                "process-slot-var",
            ],
        ),
        "nice" => ("n", &["adjustment"]),
        "ionice" => ("cnpPu", &["class", "classdata", "pid"]),
        "timeout" => ("sk", &["signal", "kill-after"]),
        "watch" => ("nq", &["interval", "equexit"]),
        "flock" => ("wE", &["timeout", "wait", "conflict-exit-code"]),
        "caffeinate" => ("tw", &[]),
        "arch" => ("he", &[]),
        "script" => ("tF", &[]),
        "sandbox-exec" => ("fnpD", &[]),
        "stdbuf" => ("ioe", &["input", "output", "error"]),
        "env" => ("uCP", &["unset", "chdir"]),
        "time" => ("fo", &["format", "output"]),
        "exec" => ("a", &[]),
        _ => ("", &[]),
    }
}

/// Whether `option` takes the word after it: a cluster of short options that
/// ends in one with a value (`-nu root`), or a long one written without `=`,
/// which may be cut short (`--sig KILL`).
fn takes_the_next(option: &str, short: &str, long: &[&str]) -> bool {
    match option.strip_prefix("--") {
        Some(name) => long.iter().any(|known| known.starts_with(name)),
        None => option[1..]
            .find(|letter| short.contains(letter))
            .is_some_and(|at| at + 2 == option.len()),
    }
}

/// Where a shell finds the script it runs.
enum ShellScript<'w> {
    /// The string of `sh -c '…'`.
    Text(&'w Word),
    /// What it reads: no script file is named.
    Input,
    /// `bash "$X"`: a file named at run time, or its input when that is
    /// nothing.
    FilledIn,
    /// A file, and its arguments.
    File(&'w [Word]),
}

/// Where `program`, handed `args`, finds the script it runs, when it is a
/// shell; `.` and `source` read one as a shell does.
fn shell_script<'w>(program: &str, args: &'w [Word]) -> Option<ShellScript<'w>> {
    if !SHELL_COMMANDS.contains(&program) && program != "." && program != "source" {
        return None;
    }
    let (mut string, mut input, mut options, mut filled) = (false, false, true, false);
    let mut at = 0;
    while let Some(word) = args.get(at) {
        at += 1;
        let text = word.text.as_str();
        if options && text.starts_with(['-', '+']) {
            let long = text.trim_start_matches('-');
            if long.is_empty() && !word.expands() {
                options = false;
            } else if text.starts_with("--") || BASH_LONG_OPTIONS.contains(&long) {
                at += usize::from(matches!(long, "rcfile" | "init-file"));
            } else {
                string |= text.contains('c');
                input |= text.contains('s');
                // Each `o` of a cluster takes a word: `-euo pipefail`.
                at += text.matches(['o', 'O']).count();
            }
            continue;
        }
        if string {
            return Some(ShellScript::Text(word));
        }
        if text.is_empty() && word.expands() {
            // Nothing, or more options: `bash $FLAGS -c '…'`.
            filled = true;
            continue;
        }
        // `/dev/stdin`, `/dev/fd/3`, `/proc/self/fd/0`.
        if input || text.starts_with("/dev/") || text.starts_with("/proc/") {
            return Some(ShellScript::Input);
        }
        return Some(if filled {
            ShellScript::FilledIn
        } else {
            ShellScript::File(&args[at - 1..])
        });
    }
    Some(if filled {
        ShellScript::FilledIn
    } else {
        ShellScript::Input
    })
}

#[cfg(test)]
mod tests;
