//! The simple commands of a shell line, each with the programs it runs, the way
//! a permission rule is held against them: a refusal of `rm` meets `cd x && rm
//! y`, `sudo rm y` and `sh -c 'rm y'`, and an allow of `git status` lets no
//! more of a line run than its `git status`.

use super::runs::{Walker, walk};
use super::script::{Command, Word};
use super::{MAX_ANALYZED_COMMAND_LEN, simple_refusal};

/// How many letters of runs are kept of one line. Chosen, not measured: a long
/// script handed to a shell comes to about its own length, and only thousands
/// of wrappers around one another, each run with all that follows it, come to
/// more.
const MOST_LETTERS: usize = 1 << 22;

/// A program a command runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Run {
    /// Its command word as written, then the letters of its arguments.
    pub words: Vec<String>,
    /// As typed. Empty when it is no part of the command's own text.
    pub typed: String,
}

/// One simple command of a line, as a permission rule reads it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandRead {
    /// As typed, from its first assignment or word to its last word.
    pub typed: String,
    /// Whether a pattern may allow it. Not one that sends output into a file or
    /// hands a shell a script, and none of a line the shells may read apart.
    pub plain: bool,
    /// Proven to only read, and to change nothing for the commands after it as
    /// `cd` does.
    pub reads: bool,
    /// Every program it is seen to run, each behind the one that starts it.
    pub runs: Vec<Run>,
    /// What else may run, that an allow of the command covers: the script file a
    /// shell is given, the program `npx` starts, and what the command is when
    /// the parameters it gives a default to are not set.
    pub also: Vec<Vec<String>>,
    /// It together with the commands that feed it: `curl x | sh`.
    pub seen_as: Vec<String>,
    /// The files its redirections read.
    pub from: Vec<String>,
    /// The files its redirections write.
    pub into: Vec<String>,
    /// It may run more than `runs` says: a script nested too deep to read, more
    /// wrappers than are kept, or a name that braces make (`sudo {rm,} x`).
    pub more: bool,
}

/// Every simple command `line` runs, those in its substitutions included.
#[must_use]
pub fn commands_read(line: &str) -> Vec<CommandRead> {
    let mut commands = Commands {
        read: Vec::new(),
        sure: line.len() <= MAX_ANALYZED_COMMAND_LEN,
        letters: 0,
        text: Vec::new(),
        end: 0,
        told: Vec::new(),
        pieces: false,
    };
    walk(line, &mut commands);
    let Commands { mut read, sure, .. } = commands;
    for command in &mut read {
        command.plain &= sure;
        command.reads &= sure;
    }
    read
}

struct Commands {
    read: Vec<CommandRead>,
    sure: bool,
    letters: usize,
    /// The command whose programs the walk is telling, as typed, and where its
    /// last word ends in the text it stands in.
    text: Vec<char>,
    end: usize,
    /// The words of the runs told of it.
    told: Vec<*const Word>,
    /// The pieces of a text the shells may read apart are being read.
    pieces: bool,
}

impl Commands {
    /// The command whose programs the walk is telling.
    fn last(&mut self) -> &mut CommandRead {
        if self.read.is_empty() {
            self.read.push(CommandRead::default());
        }
        self.read.last_mut().expect("one was just put there")
    }

    /// Whether there is room for `letters` more.
    fn room(&mut self, letters: usize) -> bool {
        self.letters += letters;
        let room = self.letters <= MOST_LETTERS;
        self.last().more |= !room;
        room
    }

    fn runs(&mut self, words: &[Word]) {
        if self.letters > MOST_LETTERS || self.told.contains(&words.as_ptr()) {
            return;
        }
        self.told.push(words.as_ptr());
        if self.room(words.iter().map(|word| word.text.len() + 1).sum()) {
            let run = Run {
                words: words.iter().map(Word::letters).collect(),
                typed: self.typed(words).unwrap_or_default(),
            };
            self.last().runs.push(run);
        }
    }

    /// The text of `words`, some of the words of the command.
    fn typed(&self, words: &[Word]) -> Option<String> {
        let at = |place: usize| self.text.len().checked_sub(self.end.checked_sub(place)?);
        let (from, to) = (at(words.first()?.at.start)?, at(words.last()?.at.end)?);
        Some(self.text.get(from..to)?.iter().collect())
    }

    /// What `script` runs may run as well.
    fn also(&mut self, script: &str) {
        for command in commands_read(script) {
            let last = self.last();
            last.also
                .extend(command.runs.into_iter().map(|run| run.words));
            last.also.extend(command.also);
            last.from.extend(command.from);
            last.into.extend(command.into);
        }
    }

    fn not_plain(&mut self) {
        let command = self.last();
        command.plain = false;
        command.reads = false;
    }
}

impl Walker for Commands {
    const READS_FILLED_IN: bool = true;

    fn worth_reading(&self, _text: &str) -> bool {
        true
    }

    fn unread(&mut self, _text: &str) {
        self.not_plain();
        self.last().more = true;
    }

    fn overflowed(&mut self) {
        self.sure = false;
        self.last().more = true;
    }

    fn unsure(&mut self) {
        self.sure = false;
    }

    fn pieces(&mut self, next: bool) {
        self.pieces = next;
    }

    fn command(&mut self, command: &Command, upstream: &[Command], handed: bool) {
        self.text = command.typed.chars().collect();
        self.end = command.words.last().map_or(0, |word| word.at.end);
        self.told.clear();
        // What a shell is handed belongs to the command that hands it.
        if !handed {
            self.read.push(CommandRead {
                typed: command.typed.clone(),
                plain: command.into.is_empty(),
                reads: command.into.is_empty() && only_reads(command),
                ..CommandRead::default()
            });
        }
        let last = self.last();
        last.from.extend_from_slice(&command.from);
        last.into.extend_from_slice(&command.into);
        let typed = command.typed.as_str();
        let fed = |from: usize| {
            let feeding = upstream[from..].iter().map(|one| one.typed.as_str());
            feeding.chain([typed]).collect::<Vec<_>>().join(" | ")
        };
        for seen in (0..upstream.len()).map(fed) {
            if self.room(seen.len()) {
                self.last().seen_as.push(seen);
            }
        }
        if command.words.iter().any(|word| !word.defaults.is_empty()) {
            let quoted = |word: &Word| format!("'{}'", word.by_default().replace('\'', "'\\''"));
            let words: Vec<String> = command.words.iter().map(quoted).collect();
            self.also(&words.join(" "));
        }
    }

    fn file(&mut self, words: &[Word]) {
        let run = words.iter().map(Word::letters).collect();
        self.last().also.push(run);
    }

    fn starts(&mut self, words: &[Word], script: bool) {
        self.runs(words);
        if script {
            self.not_plain();
        }
    }

    fn program(
        &mut self,
        program: &str,
        words: &[Word],
        _command: &Command,
        _upstream: &[Command],
        _fed: bool,
    ) {
        self.runs(words);
        let args = &words[1..];
        let writes = |arg: &Word| {
            let made = arg.splits && arg.text.contains('{');
            made && arg.text.contains([',', '.'])
                || arg.text == "-delete"
                || arg.text == "-fls"
                || arg.text.starts_with("-fprint")
        };
        if program == "find" && args.iter().any(writes) {
            self.not_plain();
        }
        // Braces make a name of their own. In a piece of a text they are more
        // likely the `{"a":1,"b":2}` of a here-document.
        let made = program.contains('{') && (program.contains(',') || program.contains(".."));
        self.last().more |= made && !self.pieces;
        for started in started_by_name(program, args) {
            self.file(started);
        }
        // Run when the shell ends, by another name, or by git: scripts like that
        // of an `eval`.
        let args: Vec<&str> = args.iter().map(|arg| arg.text.as_str()).collect();
        let scripts: Vec<String> = match program {
            "trap" => {
                let script = args.iter().find(|text| !text.starts_with('-'));
                script.map(|text| (*text).to_string()).into_iter().collect()
            }
            "alias" => args
                .iter()
                .filter_map(|text| Some(text.split_once('=')?.1.to_string()))
                .collect(),
            "git" => scripts_of_git(&args),
            _ => return,
        };
        for script in scripts {
            self.not_plain();
            for command in commands_read(&script) {
                let last = self.last();
                last.more |= command.more;
                last.runs.extend(command.runs);
                last.also.extend(command.also);
                last.from.extend(command.from);
                last.into.extend(command.into);
            }
        }
    }
}

/// The command lines that a program starts whose work it is to start one, as an
/// allow of it means: `npx eslint .`. Behind an option it may be the option's
/// value or not.
fn started_by_name<'w>(program: &str, args: &'w [Word]) -> Vec<&'w [Word]> {
    let verb = args.first().map_or("", |word| word.text.as_str());
    let args = match (program, verb) {
        ("npx" | "bunx" | "uvx" | "xcrun", _) => args,
        ("uv" | "poetry" | "pipenv", "run")
        | ("npm" | "pnpm" | "yarn" | "bundle", "exec")
        | ("pnpm" | "yarn", "dlx") => &args[1..],
        _ => return Vec::new(),
    };
    let mut started = Vec::new();
    let mut may_be_a_value = true;
    for (at, word) in args.iter().enumerate() {
        if word.text.starts_with('-') {
            may_be_a_value = word.text != "--";
        } else {
            started.push(&args[at..]);
            if at == 0 || !may_be_a_value {
                break;
            }
            may_be_a_value = false;
        }
    }
    started
}

/// The scripts git runs because its arguments say so.
fn scripts_of_git(args: &[&str]) -> Vec<String> {
    let rebases = args.contains(&"rebase");
    let mut scripts = Vec::new();
    let mut before = "";
    for (at, word) in args.iter().enumerate() {
        let rest = args[at + 1..].iter().copied();
        let script = match (before, *word) {
            ("bisect", "run") => Some(rest.collect::<Vec<_>>().join(" ")),
            (_, "foreach") if args[..at].contains(&"submodule") => {
                Some(rest.collect::<Vec<_>>().join(" "))
            }
            ("-x" | "--exec", script) if rebases => Some(script.to_string()),
            ("-c", alias) if alias.starts_with("alias.") => {
                alias.split_once("=!").map(|(_, script)| script.to_string())
            }
            (_, word) if rebases => word.strip_prefix("--exec=").map(str::to_string),
            _ => None,
        };
        scripts.extend(script);
        before = word;
    }
    scripts
}

/// Whether `command` only reads, by the rule a read-only session lets a line
/// run by, or as one of the shell's own that changes nothing for the commands
/// after it, as `cd` does. What a substitution in its words runs is told as a
/// command of its own.
fn only_reads(command: &Command) -> bool {
    let words = command.words.as_slice();
    let program = words.first().map_or("", |word| word.text.as_str());
    let holds = |texts: &[&str]| words.iter().any(|word| texts.contains(&word.text.as_str()));
    let own = match program {
        // The word that closes an `if` or a loop, and what only shows or ends.
        "fi" | "done" | "esac" | "echo" | ":" | "exit" | "return" => true,
        // A subscript is evaluated, with the substitutions in it.
        "[" | "test" => !holds(&["-v"]) && operands_stay(command),
        "[[" => !holds(&["-v", "-eq", "-ne", "-lt", "-le", "-gt", "-ge"]),
        "set" => words[1..].iter().all(|word| {
            let letters = word.text.strip_prefix(['-', '+']);
            !word.expands()
                && (word.text == "pipefail"
                    || letters.is_some_and(|all| all.chars().all(|one| "euxo".contains(one))))
        }),
        // A shell looks for programs by `PATH`, and names of its own like it are
        // in capitals.
        "for" => {
            words.get(1).is_some_and(own_name) && words.get(2).is_some_and(|word| word.text == "in")
        }
        "read" => words[1..]
            .iter()
            .all(|word| word.text == "-r" || own_name(word)),
        _ => false,
    };
    let known = |name: &String| {
        name.chars().count() == 1 || name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    };
    let settled = |word: &Word| !word.arithmetic && !word.unread && word.params.iter().all(known);
    let nothing_else = command.nested.is_empty() && !command.assigned && !command.filled;
    // `${X:=x}` sets it, and `PATH` is one; `${X@P}` runs what it holds.
    let shows = command.typed.split("${").skip(1).all(|inside| {
        let after = inside.trim_start_matches(|c: char| c.is_ascii_alphanumeric() || c == '_');
        after
            .strip_prefix(':')
            .unwrap_or(after)
            .starts_with(['}', '-', '+', '#', '%', '/'])
    });
    own && nothing_else && shows && words.iter().all(settled)
        || program != "cd" && simple_refusal(command, false).is_none()
}

/// Whether `word` is a name a script gives a variable of its own.
fn own_name(word: &Word) -> bool {
    let small = |letter: char| letter.is_ascii_lowercase() || letter == '_';
    word.literal()
        .is_some_and(|name| !name.is_empty() && name.chars().all(small))
}

/// Whether nothing filled in can turn an operand of a `[` into an operator: with
/// a `-v` in `$a`, `[ "$a" "$b" ]` evaluates what `$b` holds.
fn operands_stay(command: &Command) -> bool {
    let typed: Vec<char> = command.typed.chars().collect();
    let words = command.words.as_slice();
    let start = words.last().map_or(0, |word| word.at.end) - typed.len();
    let quoted = |word: &Word| {
        let text = &typed[word.at.start - start..word.at.end - start];
        let quotes = text.iter().filter(|letter| **letter == '"').count();
        quotes == 2 && text.first() == Some(&'"') && text.last() == Some(&'"')
    };
    words.iter().all(|word| !word.expands() || quoted(word))
        && words
            .windows(2)
            .all(|pair| !pair[0].expands() || pair[1].text.starts_with([']', '=', '!', '-']))
}

#[cfg(test)]
mod tests;
