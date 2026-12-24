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
    /// Every program it is seen to run, its wrappers first: the command word as
    /// written, then the letters of its arguments.
    pub runs: Vec<Vec<String>>,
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
}

impl Commands {
    /// The command whose programs the walk is telling.
    fn last(&mut self) -> &mut CommandRead {
        if self.read.is_empty() {
            self.read.push(CommandRead::default());
        }
        self.read.last_mut().expect("one was just put there")
    }

    fn runs(&mut self, words: &[Word]) {
        self.letters += words.iter().map(|word| word.text.len() + 1).sum::<usize>();
        if self.letters > MOST_LETTERS {
            self.last().more = true;
            return;
        }
        let run = words.iter().map(Word::letters).collect();
        self.last().runs.push(run);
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

    fn command(&mut self, command: &Command, handed: bool) {
        // What a shell is handed belongs to the command that hands it.
        if !handed {
            // The word that closes an `if` or a loop runs nothing.
            let closes = matches!(command.typed.as_str(), "fi" | "done" | "esac");
            self.read.push(CommandRead {
                typed: command.typed.clone(),
                plain: command.into.is_empty(),
                reads: command.into.is_empty() && (closes || only_reads(command)),
                ..CommandRead::default()
            });
        }
        let last = self.last();
        last.from.extend_from_slice(&command.from);
        last.into.extend_from_slice(&command.into);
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
            arg.text == "-delete" || arg.text == "-fls" || arg.text.starts_with("-fprint")
        };
        if program == "find" && args.iter().any(writes) {
            self.not_plain();
        }
        self.last().more |=
            program.contains('{') && (program.contains(',') || program.contains(".."));
        // Run when the shell ends, or by another name: scripts like that of an
        // `eval`.
        let mut args = args.iter().map(|arg| arg.text.as_str());
        let scripts: Vec<&str> = match program {
            "trap" => args
                .find(|text| !text.starts_with('-'))
                .into_iter()
                .collect(),
            "alias" => args
                .filter_map(|text| Some(text.split_once('=')?.1))
                .collect(),
            _ => return,
        };
        for script in scripts {
            self.not_plain();
            let last = self.last();
            for command in commands_read(script) {
                last.more |= command.more;
                last.runs.extend(command.runs);
                last.from.extend(command.from);
                last.into.extend(command.into);
            }
        }
    }
}

/// Whether `command` is proven to only read, by the rule a read-only session
/// lets a line run by. An `echo` of letters and `$?` is read as one, whatever
/// it begins with (`echo "---"`, `echo "exit=$?"`); a `cd` is not.
fn only_reads(command: &Command) -> bool {
    let words = command.words.as_slice();
    let program = words.first().map_or("", |word| word.text.as_str());
    let letters = |word: &Word| {
        let filled_in = !word.subs.is_empty() || word.arithmetic || word.unread || word.splits;
        !filled_in && word.params.iter().all(|name| name == "?")
    };
    let nothing_else = command.nested.is_empty() && !command.assigned && !command.filled;
    program == "echo" && nothing_else && words.iter().all(letters)
        || program != "cd" && simple_refusal(command, false).is_none()
}

#[cfg(test)]
mod tests;
