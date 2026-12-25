//! A shell command read the way the shell will run it (t-80602): its simple
//! commands, the pipelines that join them, and — inside every word — the
//! command substitutions the shell runs before the command itself. A backtick
//! example inside a double-quoted argument is a command, and so is a `$( )`
//! in an unquoted here-document; a single-quoted span, a quoted
//! here-document and a `$'…'` string are only letters.
//!
//! Not a full shell grammar: `case` patterns, arithmetic and brace expansion
//! are read as plain letters. What a reader needs from it is which words sit
//! in command position and which text the shell will run as a command; both
//! are read conservatively — a grouping it cannot place still ends a command
//! rather than gluing two together.
//!
//! The shells it reads for are bash (3.2 on a Mac, 4 and 5 elsewhere) and
//! dash, and they do not read every text alike. Where one of them may find
//! another word, another end of a quote, a substitution or a here-document,
//! or another program than this reader does, the script says so
//! ([`Script::unsure`]) instead of guessing for all of them.

/// How deep substitutions may nest before the rest is no longer read; a
/// command that deep is read as unreadable ([`Script::overflowed`]). Chosen,
/// not measured: a hand-written command rarely nests past three, and the
/// bound keeps the reader's recursion off the stack's edge for a hostile one.
const MAX_DEPTH: usize = 32;

/// Words that open or close a compound command in command position; the
/// command proper starts after them (`then pkill …`, `! kill …`).
const RESERVED_LEADERS: &[&str] = &[
    "if", "then", "else", "elif", "do", "while", "until", "!", "{", "}", "time",
];

/// A whole command line: its pipelines in order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Script {
    pub(crate) pipelines: Vec<Pipeline>,
    /// Substitutions nested past [`MAX_DEPTH`] were left unread.
    pub(crate) overflowed: bool,
    /// A line continuation stood outside quotes somewhere in it — a
    /// backslash and the newline after it, which the shell takes out before
    /// it splits the text into words and operators (t-132606): `<\⏎<EOF` is
    /// the here-document `<<EOF` there, and `<<\⏎-EOF` is `<<-EOF`, where
    /// this reader meets the operator's letters one at a time.
    pub(crate) continued: bool,
    /// A shell may read it otherwise than it is read here: run what stands
    /// here as letters, or run another program than the one named here.
    pub(crate) unsure: bool,
}

/// Commands joined by `|`: each one's output is the next one's input.
pub(crate) type Pipeline = Vec<Command>;

/// One simple command: its words with the leading assignments and compound
/// keywords taken off, and the scripts the shell runs on its behalf — process
/// substitutions, here-document substitutions, substitutions in a redirection
/// target or an assignment.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Command {
    pub(crate) words: Vec<Word>,
    pub(crate) nested: Vec<Script>,
    /// What it reads on its input from here-documents and here-strings,
    /// its letters only — a shell handed it runs it (`bash <<'EOF'`).
    pub(crate) here: Vec<String>,
    /// `NAME=value` words stood before it: they reach the program's
    /// environment (`GIT_EXTERNAL_DIFF=… git diff`), and alone they set the
    /// shell's own (`PATH=…`).
    pub(crate) assigned: bool,
    /// A redirection target, here-string or unquoted here-document body of
    /// it holds what the shell fills in when it runs (`< $F`, `<<< $((x))`,
    /// a `$X` in the body) — the words above never show it.
    pub(crate) filled: bool,
    /// Its text as typed, from its first assignment or word to its last word.
    pub(crate) typed: String,
    /// The files a redirection has it read.
    pub(crate) from: Vec<String>,
    /// The files a redirection sends output of it into.
    pub(crate) into: Vec<String>,
}

/// One word as the shell hands it to a command.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Word {
    /// Its letters with the quoting taken off and every expansion left out.
    pub(crate) text: String,
    /// The parameters it expands (`!` for `$!`, `PID` for `$PID`/`${PID}`).
    pub(crate) params: Vec<String>,
    /// The command substitutions it holds, each read as a script.
    pub(crate) subs: Vec<Script>,
    /// It holds an arithmetic expansion.
    pub(crate) arithmetic: bool,
    /// It starts with an unquoted `*`, `?`, `[` or `{`: the shell may turn
    /// it into other words, and one of them may start with `-` — a file
    /// named `-delete` makes `find *` delete.
    pub(crate) glob: bool,
    /// It holds an unquoted `*`, `?`, `[` or `{` anywhere: the shell may turn
    /// it into several words, or none (t-132606) — `-{x,-pre=./x}` is `-x
    /// --pre=./x`, and `-*` is every file whose name starts with `-`.
    pub(crate) splits: bool,
    /// It holds letters the shell decodes when it runs in a way not read
    /// here: a `$'…'` escape past `\n`, `\t` and the quotes (`$'\x2d'` runs
    /// as `-`), or a `$"…"` the locale may translate.
    pub(crate) unread: bool,
    /// What it holds in the place of a parameter that is not set, and where in
    /// `text` that stands: `rm` for `${X:-rm}`.
    pub(crate) defaults: Vec<(usize, String)>,
    /// It begins with a `$` or a backtick, in double quotes or not.
    pub(crate) filled_first: bool,
    /// Where it stands, in characters of the text its reader read — the
    /// command itself for a word of the command's own.
    pub(crate) at: std::ops::Range<usize>,
}

impl Word {
    /// Whether the shell fills any of it in when it runs.
    pub(crate) fn expands(&self) -> bool {
        !self.params.is_empty() || !self.subs.is_empty() || self.arithmetic || self.unread
    }

    /// Its letters, when nothing of it is filled in at run time.
    pub(crate) fn literal(&self) -> Option<&str> {
        (!self.expands()).then_some(self.text.as_str())
    }

    /// Its letters, `~/x` for a `$HOME/x` and `./x` for a `$DIR/x`: a path in a
    /// folder only the running shell knows is not one from the root.
    pub(crate) fn letters(&self) -> String {
        let folder = if !(self.text.starts_with('/') && self.filled_first && self.expands()) {
            ""
        } else if self.params.first().is_some_and(|name| name == "HOME") {
            "~"
        } else {
            "."
        };
        format!("{folder}{}", self.text)
    }
}

impl Word {
    /// Its letters when none of its parameters is set.
    pub(crate) fn by_default(&self) -> String {
        let mut text = self.letters();
        let more = text.len() - self.text.len();
        for (at, value) in self.defaults.iter().rev() {
            text.insert_str(at + more, value);
        }
        text
    }
}

impl Command {
    /// Every script the shell runs for this command: what it nests and the
    /// substitutions in its words.
    pub(crate) fn scripts(&self) -> impl Iterator<Item = &Script> {
        self.nested
            .iter()
            .chain(self.words.iter().flat_map(|word| word.subs.iter()))
    }
}

/// Read `command` as the shell would split it.
pub(crate) fn read(command: &str) -> Script {
    let chars: Vec<char> = command.chars().collect();
    let mut reader = Reader {
        chars: &chars,
        at: 0,
        depth: 0,
        overflowed: false,
        continued: false,
        unsure: false,
        read_on: false,
        old_end_lost: [false; 2],
        lines_end: 0,
    };
    let mut script = reader.script(Until::End);
    script.overflowed |= reader.overflowed;
    script.continued |= reader.continued;
    script.unsure |= reader.unsure;
    script
}

/// Where a script being read ends.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Until {
    End,
    /// The `)` that closes a `$(` or a `<(`.
    CloseParen,
    /// The `}` that closes a `${ `.
    CloseBrace,
}

/// Where an expansion stands: which quotes are letters there.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    Bare,
    /// Inside `"…"`.
    Quoted,
    /// In a here-document's body or a quoted `${…}`: a `"` is a letter.
    Body,
}

/// A here-document waiting for the end of its line.
struct Pending {
    delimiter: String,
    /// Quoted (`<<'EOF'`): its body is letters only.
    quoted: bool,
    /// `<<-`: leading tabs are taken off each line.
    strip_tabs: bool,
    /// Where its `<<` stands.
    opened: usize,
    /// Which pipeline of the script, and which command of it, it belongs to.
    pipeline: usize,
    command: usize,
}

struct Reader<'a> {
    chars: &'a [char],
    at: usize,
    depth: usize,
    overflowed: bool,
    /// A line continuation outside quotes was passed ([`Script::continued`]).
    continued: bool,
    /// A shell may read the text otherwise ([`Script::unsure`]).
    unsure: bool,
    /// Text behind another end of a quote or a substitution was read as well
    /// ([`Self::behind`]).
    read_on: bool,
    /// bash 3.2 finds no end for a substitution before this point, without
    /// and with its reading of comments ([`Self::old_end`]).
    old_end_lost: [bool; 2],
    /// Where the last substitution of more than one line ended.
    lines_end: usize,
}

impl Reader<'_> {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn peek_at(&self, ahead: usize) -> Option<char> {
        self.chars.get(self.at + ahead).copied()
    }

    /// Read `text` with a reader of its own, `depth` levels deep, and keep
    /// what it says of its reading.
    fn apart<T>(
        &mut self,
        text: &[char],
        depth: usize,
        read: impl FnOnce(&mut Reader<'_>) -> T,
    ) -> T {
        let mut inner = Reader {
            chars: text,
            at: 0,
            depth,
            overflowed: false,
            continued: false,
            unsure: false,
            read_on: self.read_on,
            old_end_lost: [false; 2],
            lines_end: 0,
        };
        let found = read(&mut inner);
        self.overflowed |= inner.overflowed;
        self.continued |= inner.continued;
        self.unsure |= inner.unsure;
        self.read_on |= inner.read_on;
        found
    }

    /// The script of a backtick's body, one level deeper.
    fn nested_script(&mut self, text: &str) -> Script {
        if self.depth >= MAX_DEPTH {
            self.overflowed = true;
            return Script::default();
        }
        let chars: Vec<char> = text.chars().collect();
        self.apart(&chars, self.depth + 1, |inner| inner.script(Until::End))
    }

    fn script(&mut self, until: Until) -> Script {
        let mut script = Script::default();
        let mut pipeline: Pipeline = Vec::new();
        let mut command = Command::default();
        let mut pending: Vec<Pending> = Vec::new();
        // Subshell parentheses opened inside this script, so their `)` is not
        // taken for the one that closes a `$(`: for each, the `case`s open
        // where it stands.
        let mut groups: Vec<usize> = Vec::new();
        // `case`s without their `esac` yet: a `)` ends a pattern of theirs.
        let mut cases = 0usize;
        // A `|` stood last: a newline after it does not end the pipeline.
        let mut piped = false;

        loop {
            self.skip_blanks();
            let Some(c) = self.peek() else {
                self.unsure |= until != Until::End;
                break;
            };
            let after_pipe = std::mem::take(&mut piped);
            match c {
                '}' if until == Until::CloseBrace && command.words.is_empty() => {
                    self.at += 1;
                    break;
                }
                ')' => {
                    self.at += 1;
                    if cases > groups.last().copied().unwrap_or(0) {
                        // A pattern (`*)`), not a program's name.
                        command.words.iter_mut().for_each(|w| w.splits = false);
                    }
                    self.end_command(&mut pipeline, &mut command, &mut cases);
                    let opened = groups.last().copied();
                    if cases > opened.unwrap_or(0) {
                        continue;
                    }
                    if opened.is_none() && until == Until::CloseParen {
                        break;
                    }
                    groups.pop();
                }
                '(' => {
                    self.at += 1;
                    self.unsure |= !self.opens_a_group(&command);
                    self.end_command(&mut pipeline, &mut command, &mut cases);
                    groups.push(cases);
                }
                '#' if self.after_carriage_return() => {
                    // A letter of the word the carriage return ends.
                    let rest = self.word();
                    command.nested.extend(rest.subs);
                }
                '#' => {
                    self.skip_comment();
                    piped = after_pipe;
                }
                '\n' => {
                    self.at += 1;
                    self.end_command(&mut pipeline, &mut command, &mut cases);
                    self.read_heredocs(&mut pending, &mut script, &mut pipeline, until);
                    piped = after_pipe;
                    if !piped {
                        end_pipeline(&mut script, &mut pipeline);
                    }
                }
                ';' => {
                    self.at += 1;
                    self.end_command(&mut pipeline, &mut command, &mut cases);
                    end_pipeline(&mut script, &mut pipeline);
                }
                '&' => {
                    self.at += 1;
                    if self.peek() == Some('>') {
                        self.redirect_both(&mut command);
                        continue;
                    }
                    if self.peek() == Some('&') {
                        self.at += 1;
                    }
                    self.end_command(&mut pipeline, &mut command, &mut cases);
                    end_pipeline(&mut script, &mut pipeline);
                }
                '|' => {
                    self.at += 1;
                    let or = self.peek() == Some('|');
                    if or || self.peek() == Some('&') {
                        self.at += 1;
                    }
                    self.end_command(&mut pipeline, &mut command, &mut cases);
                    if or {
                        end_pipeline(&mut script, &mut pipeline);
                    }
                    piped = !or;
                }
                '<' | '>' => {
                    let place = (script.pipelines.len(), pipeline.len());
                    self.redirection(&mut command, &mut pending, place);
                }
                _ => {
                    let word = self.word();
                    if self.fd_before_redirection(&word) {
                        continue;
                    }
                    command.words.push(word);
                }
            }
        }
        // A here-document whose line never ended has no body to read; one
        // whose substitution closed first finds its body after it.
        self.unsure |= until != Until::End && !pending.is_empty();
        self.end_command(&mut pipeline, &mut command, &mut cases);
        end_pipeline(&mut script, &mut pipeline);
        script
    }

    /// Whether the `(` just passed opens a subshell or a function's `()` in
    /// every shell. A `((` is an arithmetic command in bash, where a `<<`
    /// shifts, and after other words it belongs to an array or to a pattern
    /// of `[[ … ]]`, where a `#` is a letter.
    fn opens_a_group(&self, command: &Command) -> bool {
        self.peek() != Some('(')
            && (command.words.iter().all(|word| self.is_keyword(word))
                || self.peek() == Some(')')
                    && matches!(command.words.as_slice(), [name] if !is_assignment(name)))
    }

    /// Whether the last character passed is a carriage return: a letter to
    /// every shell, so a `#` after it opens no comment.
    fn after_carriage_return(&self) -> bool {
        self.at > 0 && self.chars[self.at - 1] == '\r'
    }

    /// Past blanks and line continuations. A carriage return is taken for a
    /// blank, where the shells keep it as a letter of the word it touches.
    fn skip_blanks(&mut self) {
        while let Some(c) = self.peek() {
            if c == ' ' || c == '\t' || c == '\r' {
                self.at += 1;
                self.unsure |= c == '\r';
            } else if c == '\\' && self.peek_at(1) == Some('\n') {
                self.line_continues();
            } else {
                break;
            }
        }
    }

    /// Past a backslash and a newline outside quotes. The shell takes both
    /// out first, so letters that touch it on both sides may be one operator
    /// there (`<\⏎<`) and two here.
    fn line_continues(&mut self) {
        let touched = self.at > 0 && !self.chars[self.at - 1].is_whitespace();
        self.at += 2;
        self.continued = true;
        self.unsure |= touched && self.peek().is_some_and(|c| !c.is_whitespace());
    }

    fn skip_comment(&mut self) {
        while let Some(c) = self.peek() {
            if c == '\n' {
                break;
            }
            self.at += 1;
        }
    }

    /// `2>` and `3<`: digits glued to a redirection name a descriptor, never
    /// an argument. dash knows one digit only: `10<f ls` runs a program `10`
    /// there.
    fn fd_before_redirection(&mut self, word: &Word) -> bool {
        let written = &self.chars[word.at.clone()];
        let fd = matches!(self.peek(), Some('<' | '>'))
            && !written.is_empty()
            && written.iter().all(char::is_ascii_digit);
        self.unsure |= fd && written.len() > 1;
        fd
    }

    /// `<`, `>`, `>>`, `>&`, `<&`, `<>`, `>|`, `<<<`, `<<`, `<<-`, and the
    /// process substitutions `<(` / `>(`.
    fn redirection(
        &mut self,
        command: &mut Command,
        pending: &mut Vec<Pending>,
        (pipeline, at): (usize, usize),
    ) {
        let opened = self.at;
        let first = self.peek().unwrap_or('>');
        self.at += 1;
        if self.peek() == Some('(') {
            // A process substitution runs its script beside the command.
            self.at += 1;
            let script = self.sub_script(Place::Bare);
            // It is part of a word, and so is a `#` glued to it: no comment.
            let mut word = self.word();
            if word.text.is_empty() && command.words.is_empty() {
                command.nested.push(script);
            } else {
                word.at.start = opened;
                word.subs.push(script);
                command.words.push(word);
            }
            return;
        }
        if first == '<' && self.peek() == Some('<') {
            self.at += 1;
            if self.peek() == Some('<') {
                // A here-string: one word, read like any other.
                self.at += 1;
                if let Some((text, _)) = self.redirect_target(command) {
                    command.here.push(text);
                }
                return;
            }
            let strip_tabs = self.peek() == Some('-');
            if strip_tabs {
                self.at += 1;
            }
            self.skip_blanks();
            // The end word is only unquoted by the shell, never expanded: its
            // letters as written, quotes and line continuations taken off. A
            // `$` or a backtick in it the shell keeps as letters or decodes
            // (`<<"$X"` ends at a line `$X`, `<<$'E\x4fF'` at `EOF`), one
            // of two lines ends it in dash alone, and one that begins with
            // the tab a `<<-` takes off in bash alone, so where it ends is
            // not read here (t-132606).
            let word = self.word();
            let written: String = self.chars[word.at.clone()].iter().collect();
            self.unsure |= written.contains(['$', '`'])
                || word.text.contains('\n')
                || (strip_tabs && word.text.starts_with('\t'));
            pending.push(Pending {
                delimiter: word.text,
                quoted: written.replace("\\\n", "").contains(['\'', '"', '\\']),
                strip_tabs,
                opened,
                pipeline,
                command: at,
            });
            return;
        }
        let copies = self.peek() == Some('&');
        // `<>` makes the file it reads.
        let writes = first == '>' || self.peek() == Some('>');
        if copies || matches!(self.peek(), Some('>' | '|')) {
            self.at += 1;
        }
        if copies {
            self.skip_blanks();
            if self.peek() == Some('-') {
                // It closes the descriptor and ends there: `<&-rm x` runs
                // `rm` in bash. dash refuses the word and goes on behind it.
                self.at += 1;
                self.unsure |= self.peek().is_some_and(|c| !is_word_end(c));
                return;
            }
        }
        let (file, sure) = self.redirect_target(command).unwrap_or_default();
        let descriptor = copies && sure && file.bytes().all(|byte| byte.is_ascii_digit());
        if !(descriptor || (sure && is_no_file(&file))) {
            let files = if writes {
                &mut command.into
            } else {
                &mut command.from
            };
            files.push(file);
        }
    }

    /// `&>file`: a redirection of both streams, its `&` passed. dash ends the
    /// command at the `&`, so a word after the file is a program there.
    fn redirect_both(&mut self, command: &mut Command) {
        self.at += 1;
        if self.peek() == Some('>') {
            self.at += 1;
        }
        let (file, sure) = self.redirect_target(command).unwrap_or_default();
        if !(sure && is_no_file(&file)) {
            command.into.push(file);
        }
        self.skip_blanks();
        self.unsure |= self
            .peek()
            .is_some_and(|c| !matches!(c, '\n' | ';' | '&' | '|' | ')' | '#'));
    }

    /// The word after a redirection: a file, not an argument — but what it
    /// substitutes still runs, and bash opens a connection where another
    /// shell looks for a file `/dev/tcp/…`. Its letters come back, and whether
    /// they are all of it.
    fn redirect_target(&mut self, command: &mut Command) -> Option<(String, bool)> {
        self.skip_blanks();
        if self.peek().is_none_or(is_word_end) {
            return None;
        }
        let target = self.word();
        self.unsure |= ["/dev/tcp/", "/dev/udp/"]
            .iter()
            .any(|net| target.text.starts_with(net));
        let (text, sure) = (target.letters(), !target.expands());
        command.filled |= !sure;
        command.nested.extend(target.subs);
        Some((text, sure))
    }

    /// Read the bodies of the here-documents opened on the line just ended.
    fn read_heredocs(
        &mut self,
        pending: &mut Vec<Pending>,
        script: &mut Script,
        pipeline: &mut Pipeline,
        until: Until,
    ) {
        for doc in pending.drain(..) {
            // With a newline inside a substitution on its line, a shell may
            // look for the body there.
            self.unsure |= doc.opened < self.lines_end;
            let mut body = String::new();
            let mut ended = false;
            // The shell joins a line of an unquoted body that ends in a
            // backslash to the next before it compares it with the end word:
            // `E\` and `OF` end at `EOF`, and `x \` and `EOF` do not.
            let mut joined: Option<String> = None;
            while self.peek().is_some() {
                let start = self.at;
                while self.peek().is_some_and(|c| c != '\n') {
                    self.at += 1;
                }
                let line: String = self.chars[start..self.at].iter().collect();
                if self.peek().is_some() {
                    self.at += 1;
                }
                // The shell keeps a carriage return as a letter (t-132606):
                // written with CR LF line ends, `<<EOF` ends at the line
                // `EOF␍` there and runs on here.
                self.unsure |= line.contains('\r');
                let compared = if doc.strip_tabs {
                    line.trim_start_matches('\t')
                } else {
                    line.as_str()
                };
                let apart = joined.is_some();
                let whole = joined.take().unwrap_or_default() + compared;
                self.unsure |= apart && (compared == doc.delimiter || whole == doc.delimiter);
                if compared == doc.delimiter {
                    ended = true;
                    break;
                }
                if let Some(start) = whole.strip_suffix('\\').filter(|_| !doc.quoted) {
                    // Only the start of an end word can still become one.
                    let can = doc.delimiter.starts_with(start);
                    joined = Some(if can { start } else { "\n" }.to_string());
                }
                body.push_str(&line);
                body.push('\n');
            }
            // bash ends it at a line `EOF)` too, when the `)` closes the
            // substitution it stands in.
            self.unsure |= !ended && until != Until::End;
            // An unquoted body expands like a double-quoted word, and what
            // it substitutes runs whichever command it was written for.
            let expanded = if doc.quoted {
                Word::default()
            } else {
                let expanded = self.expanded_text(&body);
                body = unescaped(&body);
                expanded
            };
            let commands = script
                .pipelines
                .get_mut(doc.pipeline)
                .unwrap_or(&mut *pipeline);
            if doc.command >= commands.len() {
                commands.push(Command::default());
            }
            let at = doc.command.min(commands.len() - 1);
            commands[at].filled |= expanded.expands();
            commands[at].nested.extend(expanded.subs);
            commands[at].here.push(body);
        }
    }

    /// Text the shell expands but does not split into words (an unquoted
    /// here-document's body), read as one double-quoted word.
    fn expanded_text(&mut self, text: &str) -> Word {
        let chars: Vec<char> = text.chars().collect();
        self.apart(&chars, self.depth, |inner| {
            let mut word = Word::default();
            while inner.peek().is_some() {
                inner.double_quoted_char(&mut word, Place::Body);
            }
            word
        })
    }

    /// One word, up to an unquoted blank or operator.
    fn word(&mut self) -> Word {
        let mut word = Word::default();
        let start = self.at;
        while let Some(c) = self.peek() {
            if is_word_end(c) {
                break;
            }
            match c {
                '\\' if self.peek_at(1) == Some('\n') => self.line_continues(),
                '\\' => {
                    self.at += 1;
                    match self.peek() {
                        Some(escaped) => {
                            word.text.push(escaped);
                            self.at += 1;
                        }
                        // dash keeps it as a letter, bash takes it off.
                        None => self.unsure = true,
                    }
                }
                '\'' => {
                    self.at += 1;
                    self.single_quoted(&mut word);
                }
                '"' => {
                    self.at += 1;
                    self.double_quoted(&mut word);
                }
                '`' => {
                    self.at += 1;
                    self.backtick(&mut word, Place::Bare);
                }
                '$' => self.dollar(&mut word, Place::Bare),
                _ => {
                    let pattern = matches!(c, '*' | '?' | '[' | '{');
                    word.glob |= word.text.is_empty() && pattern;
                    word.splits |= pattern;
                    word.text.push(c);
                    self.at += 1;
                }
            }
        }
        let first = usize::from(self.chars[start..].first() == Some(&'"'));
        word.filled_first = matches!(self.chars.get(start + first), Some('$' | '`'));
        word.at = start..self.at;
        word
    }

    /// The inside of `'…'`, its closing quote consumed.
    fn single_quoted(&mut self, word: &mut Word) {
        while let Some(c) = self.peek() {
            self.at += 1;
            if c == '\'' {
                return;
            }
            word.text.push(c);
        }
        self.unsure = true;
    }

    /// The inside of `"…"`, its closing quote consumed.
    fn double_quoted(&mut self, word: &mut Word) {
        while let Some(c) = self.peek() {
            if c == '"' {
                self.at += 1;
                return;
            }
            self.double_quoted_char(word, Place::Quoted);
        }
        self.unsure = true;
    }

    /// One unit of double-quoted text: a letter, an escape, an expansion.
    fn double_quoted_char(&mut self, word: &mut Word, place: Place) {
        let Some(c) = self.peek() else { return };
        match c {
            '\\' => {
                self.at += 1;
                match self.peek() {
                    Some('\n') => self.at += 1,
                    Some(escaped @ ('$' | '`' | '"' | '\\')) => {
                        word.text.push(escaped);
                        self.at += 1;
                    }
                    _ => word.text.push('\\'),
                }
            }
            '`' => {
                self.at += 1;
                self.backtick(word, place);
            }
            '$' => self.dollar(word, place),
            _ => {
                word.text.push(c);
                self.at += 1;
            }
        }
    }

    /// A backtick substitution, its opening backtick consumed: its body is
    /// read with the backslash escapes the shell takes off first, then run.
    /// A `\"` loses its backslash inside `"…"`; in a here-document's body
    /// only dash takes it off.
    fn backtick(&mut self, word: &mut Word, place: Place) {
        let mut body = String::new();
        loop {
            let Some(c) = self.peek() else {
                self.unsure = true;
                break;
            };
            self.at += 1;
            match c {
                '`' => break,
                '\\' => match self.peek() {
                    Some('"') if place != Place::Bare => {
                        self.unsure = true;
                        if place == Place::Body {
                            body.push('\\');
                        }
                        body.push('"');
                        self.at += 1;
                    }
                    Some(escaped @ ('`' | '\\' | '$')) => {
                        body.push(escaped);
                        self.at += 1;
                    }
                    _ => body.push('\\'),
                },
                _ => body.push(c),
            }
        }
        let script = self.nested_script(&body);
        word.subs.push(script);
    }

    /// A `$` expansion; inside quotes a `$'` is letters.
    fn dollar(&mut self, word: &mut Word, place: Place) {
        self.at += 1;
        // The shell takes a line continuation out before it looks at what
        // follows the `$`.
        let mut joined = false;
        while self.peek() == Some('\\') && self.peek_at(1) == Some('\n') {
            self.at += 2;
            joined = true;
        }
        self.continued |= joined && place == Place::Bare;
        match self.peek() {
            Some('(') if self.peek_at(1) == Some('(') => {
                self.at += 1;
                word.arithmetic = true;
                if self.closes_arithmetic() {
                    self.at += 1;
                    self.expansion(word, place, ')');
                } else {
                    // bash runs `$((ls) )` as a substitution, dash refuses it.
                    self.unsure = true;
                    let script = self.sub_script(place);
                    word.subs.push(script);
                }
            }
            Some('(') => {
                self.at += 1;
                let script = self.sub_script(place);
                word.subs.push(script);
            }
            Some('{')
                if self
                    .peek_at(1)
                    .is_some_and(|c| c.is_whitespace() || c == '|') =>
            {
                // bash 5.3 runs what a `${ ls; }` holds, the others refuse it.
                self.at += 2;
                self.unsure = true;
                let script = self.deeper(Until::CloseBrace);
                word.subs.push(script);
            }
            Some('{') => {
                self.at += 1;
                // Its letters, and apart the expansions a default value can
                // hold (`${X:-$(pkill …)}`), which still run.
                let mut inside = Word::default();
                let name = self.expansion(&mut inside, place, '}');
                word.subs.append(&mut inside.subs);
                word.params.append(&mut inside.params);
                word.arithmetic |= inside.arithmetic;
                let parameter = parameter_name(&name);
                let after = name.strip_prefix(parameter.as_str()).unwrap_or_default();
                let value = after.strip_prefix(':').unwrap_or(after);
                if let Some(value) = value.strip_prefix(['-', '=']) {
                    word.defaults.push((word.text.len(), value.to_string()));
                }
                word.params.push(parameter);
            }
            Some('\'') if place == Place::Bare => {
                self.at += 1;
                self.ansi_c(word);
            }
            Some('"') if place == Place::Bare => {
                // A locale string: the shell may run its translation.
                self.at += 1;
                self.double_quoted(word);
                word.unread = true;
                self.unsure = true;
            }
            Some(c) if c.is_ascii_alphabetic() || c == '_' => {
                let mut name = String::new();
                while let Some(c) = self.peek() {
                    if c.is_ascii_alphanumeric() || c == '_' {
                        name.push(c);
                        self.at += 1;
                    } else {
                        break;
                    }
                }
                word.params.push(name);
            }
            Some(c) if c.is_ascii_digit() || "!$?#@*-".contains(c) => {
                self.at += 1;
                word.params.push(c.to_string());
            }
            // bash's old arithmetic, letters to dash.
            Some('[') => {
                word.text.push('$');
                self.unsure = true;
            }
            _ => {
                word.text.push('$');
                return;
            }
        }
        self.unsure |= joined;
    }

    /// The inside of a `${…}` or a `$((…))`, `close` its last letter, which
    /// is passed: its own letters come back, and the expansions it holds go
    /// to `word`. Quotes hide a `}` from a bare `${…}`; the shells do not
    /// agree on what they hide elsewhere, nor on a `<(` there.
    fn expansion(&mut self, word: &mut Word, place: Place, close: char) -> String {
        let mut letters = String::new();
        if self.depth >= MAX_DEPTH {
            self.overflowed = true;
            return letters;
        }
        self.depth += 1;
        let place = if place == Place::Bare {
            place
        } else {
            Place::Body
        };
        let quotes = place == Place::Bare && close == '}';
        let mut open = if close == ')' { 2usize } else { 1 };
        while open > 0 {
            let Some(c) = self.peek() else {
                self.unsure = true;
                break;
            };
            match c {
                '$' => self.dollar(word, place),
                '`' => {
                    self.at += 1;
                    self.backtick(word, place);
                }
                '\'' if quotes => {
                    self.at += 1;
                    self.single_quoted(&mut Word::default());
                }
                '"' if quotes => {
                    self.at += 1;
                    self.double_quoted(word);
                }
                '\\' if quotes => self.at = self.chars.len().min(self.at + 2),
                _ => {
                    self.at += 1;
                    open += usize::from(c == '(' && close == ')');
                    open -= usize::from(c == close);
                    if open == 0 {
                        break;
                    }
                    self.unsure |= matches!(c, '\'' | '"' | '\\')
                        || (matches!(c, '<' | '>') && self.peek() == Some('('));
                    letters.push(c);
                    // Escaped, it opens nothing.
                    if c == '\\' && matches!(self.peek(), Some('`' | '$' | '"' | '\\')) {
                        self.at += 1;
                    }
                }
            }
        }
        self.depth -= 1;
        letters
    }

    /// `$'…'`: letters, with the escapes it takes. `\n`, `\t`, a backslash
    /// and the quotes are decoded; any other escape — an octal or hex
    /// number, `\u`, `\c`, `\e` — is left as written and marks the word
    /// [`Word::unread`].
    ///
    /// dash keeps the `$` as a letter. That moves a word when it is an
    /// option here and none there (`$'-e'`), or when nothing stands after an
    /// option here (`-e$''` takes the next word) and a `$` does there.
    fn ansi_c(&mut self, word: &mut Word) {
        let before = word.text.len();
        while let Some(c) = self.peek() {
            self.at += 1;
            match c {
                '\'' => {
                    self.unsure |=
                        word.text.len() == before || before == 0 && word.text.starts_with('-');
                    return;
                }
                '\\' => {
                    let Some(escaped) = self.peek() else { break };
                    self.at += 1;
                    match escaped {
                        'n' => word.text.push('\n'),
                        't' => word.text.push('\t'),
                        '\\' | '\'' | '"' => {
                            word.text.push(escaped);
                            if escaped == '\'' {
                                // dash knows no `$'…'`: its quote ends here.
                                let behind = self.behind(self.at, Place::Bare, !self.read_on);
                                word.subs.extend(behind);
                            }
                        }
                        other => {
                            word.text.push('\\');
                            word.text.push(other);
                            word.unread = true;
                            self.unsure = true;
                        }
                    }
                }
                _ => word.text.push(c),
            }
        }
        self.unsure = true;
    }

    /// The script of a `$(` or `<(`, its `)` consumed. Where bash 3.2 ends
    /// it elsewhere, what stands behind that end is read as well, the first
    /// time: the shell runs it as commands.
    fn sub_script(&mut self, place: Place) -> Script {
        let first = !self.read_on;
        let mut ends = [None; 2];
        for (reading, end) in ends.iter_mut().enumerate() {
            if !self.old_end_lost[reading] {
                *end = self.old_end(reading == 1);
                self.old_end_lost[reading] = end.is_none();
            }
        }
        let mut script = self.deeper(Until::CloseParen);
        if let Some(end) = ends.into_iter().flatten().find(|end| *end != self.at) {
            let behind = self.behind(end, place, first);
            script
                .pipelines
                .extend(behind.into_iter().flat_map(|script| script.pipelines));
        }
        script
    }

    /// What a shell runs that ends the quote or the substitution here at
    /// `end`: the text behind it. That makes the reading unsure. Only the
    /// `first` such end is read on from, so no text costs more than twice.
    fn behind(&mut self, end: usize, place: Place, first: bool) -> Option<Script> {
        self.unsure = true;
        self.read_on = true;
        if !first || self.depth >= MAX_DEPTH {
            return None;
        }
        let chars = self.chars;
        Some(self.apart(&chars[end..], self.depth + 1, |inner| {
            let mut rest = Command::default();
            if place == Place::Quoted {
                let mut word = Word::default();
                inner.double_quoted(&mut word);
                rest.nested = word.subs;
            }
            let mut behind = inner.script(Until::End);
            behind.pipelines.push(vec![rest]);
            behind
        }))
    }

    /// A script that stands in this text and ends at `until`.
    fn deeper(&mut self, until: Until) -> Script {
        if self.depth >= MAX_DEPTH {
            self.overflowed = true;
            if until == Until::CloseParen {
                self.skip_balanced();
            }
            return Script::default();
        }
        let from = self.at;
        self.depth += 1;
        let script = self.script(until);
        self.depth -= 1;
        if self.chars[from..self.at].contains(&'\n') {
            self.lines_end = self.at;
        }
        script
    }

    /// Just past the `)` where bash 3.2 ends the substitution whose `(` was
    /// passed. It counts quotes, backslashes and brackets alone: the body of
    /// a here-document and the patterns of a `case` are letters like others.
    /// It looks twice, and knows a comment only the second time
    /// (`comments`). `None` when it finds no end: it runs nothing from here
    /// on then (`$(cat <<'EOF'` with one apostrophe in its body).
    fn old_end(&self, comments: bool) -> Option<usize> {
        // What closes each bracket and quote still open; `$` for a `$'…'`.
        let mut open = vec![')'];
        let mut at = self.at;
        let mut dollar = false;
        while let Some(&c) = self.chars.get(at) {
            let within = *open.last()?;
            let bracket = matches!(within, ')' | '}' | ']');
            let first = at == self.at || self.chars[at - 1].is_whitespace();
            at += 1;
            let after_dollar = std::mem::replace(&mut dollar, c == '$');
            if c == within || (c == '\'' && within == '$') {
                open.pop();
                if open.is_empty() {
                    return Some(at);
                }
                continue;
            }
            match c {
                '\\' if within != '\'' => at += 1,
                '#' if comments && bracket && first => {
                    while self.chars.get(at).is_some_and(|c| *c != '\n') {
                        at += 1;
                    }
                }
                '\'' if bracket => open.push(if after_dollar { '$' } else { '\'' }),
                '"' if bracket => open.push('"'),
                '`' if bracket || within == '"' => open.push('`'),
                '(' if within == ')' => open.push(')'),
                '(' | '{' | '[' if after_dollar && (bracket || within == '"') => {
                    open.push(match c {
                        '(' => ')',
                        '{' => '}',
                        _ => ']',
                    });
                }
                _ => {}
            }
        }
        None
    }

    /// Past a `)` that balances the `(` already consumed, unread.
    fn skip_balanced(&mut self) {
        let mut depth = 1usize;
        while let Some(c) = self.peek() {
            self.at += 1;
            match c {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        return;
                    }
                }
                _ => {}
            }
        }
    }

    /// Whether the two `)` that close the `$((` whose first `(` was passed
    /// touch.
    fn closes_arithmetic(&self) -> bool {
        let mut depth = 0usize;
        for (at, c) in self.chars.iter().enumerate().skip(self.at) {
            match c {
                '(' => depth += 1,
                ')' if depth == 1 => return self.chars.get(at + 1) == Some(&')'),
                ')' => depth -= 1,
                _ => {}
            }
        }
        false
    }

    /// Whether `word` is a keyword that leads a command (`then`, `!`): a
    /// quoted one is the name of a program.
    fn is_keyword(&self, word: &Word) -> bool {
        RESERVED_LEADERS.contains(&word.text.as_str()) && self.is_bare(word)
    }

    /// Whether `word` was written as its letters, with nothing quoted or
    /// filled in.
    fn is_bare(&self, word: &Word) -> bool {
        self.chars[word.at.clone()]
            .iter()
            .copied()
            .eq(word.text.chars())
    }

    /// Take off what stands before the `do` of a `for x do`, before the `{`
    /// of a `function f {` or a `coproc f {`, and the word `coproc` before a
    /// command. The last two are bash's own keywords, and names of programs
    /// to dash. Whether there was one.
    fn open_body(&mut self, words: &mut Vec<Word>) -> bool {
        let bare = |at: usize| words.get(at).filter(|word| self.is_bare(word));
        let keyword = bare(0).map_or("", |word| word.text.as_str());
        if keyword == "for" && bare(2).is_some_and(|word| word.text == "do") {
            words.drain(..2);
            return true;
        }
        if keyword != "function" && keyword != "coproc" {
            return false;
        }
        let brace = (1..=2).find(|at| bare(*at).is_some_and(|word| word.text == "{"));
        let body = match brace {
            Some(brace) if bare(brace - 1).is_some() => brace,
            _ => usize::from(keyword == "coproc"),
        };
        words.drain(..body);
        self.unsure = true;
        body > 0
    }

    /// Close the command being read into the pipeline, its leading assignments
    /// and compound keywords taken off. Their substitutions still run, so they
    /// stay with the command as scripts it nests; that there were assignments
    /// stays too, even when nothing else does — and so does what its
    /// redirections fill in (`< $F` alone, t-132606). `cases` counts the
    /// `case`s still open.
    fn end_command(&mut self, pipeline: &mut Pipeline, command: &mut Command, cases: &mut usize) {
        let mut taken = std::mem::take(command);
        let mut typed: Option<std::ops::Range<usize>> = None;
        loop {
            let lead = taken
                .words
                .iter()
                .take_while(|word| {
                    is_assignment(word)
                        || word
                            .literal()
                            .is_some_and(|text| RESERVED_LEADERS.contains(&text))
                })
                .count();
            for word in taken.words.drain(..lead) {
                // Quoted, or behind an assignment, a keyword names a program.
                // A `$(` among the letters of a value may still run: in an
                // arithmetic, or as the `PS4` or `BASH_ENV` of a shell.
                self.unsure |= if is_assignment(&word) {
                    word.text.contains("$(") || word.text.contains('`')
                } else {
                    taken.assigned || !self.is_keyword(&word)
                };
                if is_assignment(&word) {
                    taken.assigned = true;
                    typed = Some(typed.map_or(word.at.start, |typed| typed.start)..word.at.end);
                }
                taken.nested.extend(word.subs);
            }
            if !self.open_body(&mut taken.words) {
                break;
            }
        }
        if let Some(first) = taken.words.first() {
            match first.text.as_str() {
                "case" if self.is_bare(first) => *cases += 1,
                "esac" if self.is_bare(first) => *cases = cases.saturating_sub(1),
                // `$X` may hold any name, `{rm,x}` runs `rm`, and
                // `a[1 2]=3 rm` is one word less.
                name => {
                    self.unsure |= first.expands() || first.splits && !matches!(name, "[" | "[[");
                }
            }
        }
        if let (Some(first), Some(last)) = (taken.words.first(), taken.words.last()) {
            typed = Some(typed.map_or(first.at.start, |typed| typed.start)..last.at.end);
        }
        taken.typed = typed.map_or_else(String::new, |typed| self.chars[typed].iter().collect());
        if !taken.words.is_empty()
            || !taken.nested.is_empty()
            || !taken.here.is_empty()
            || taken.assigned
            || taken.filled
        {
            pipeline.push(taken);
        } else if let Some(group) = pipeline.last_mut() {
            // `> file` behind a group is the group's.
            group.from.append(&mut taken.from);
            group.into.append(&mut taken.into);
        } else if !(taken.into.is_empty() && taken.from.is_empty()) {
            // Alone `> file` empties it, and `$(< file)` is what it holds.
            pipeline.push(taken);
        }
    }
}

/// The parameter a `${…}` names: `!` for `${!}`, `PID` for `${PID:-1}`, and
/// the whole inside for anything else (`${!ref}` is an indirection, never
/// the last background job).
fn parameter_name(inside: &str) -> String {
    let identifier: String = inside
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    if identifier.is_empty() {
        inside.to_string()
    } else {
        identifier
    }
}

/// Whether output sent to `target` ends up in no file.
fn is_no_file(target: &str) -> bool {
    matches!(target, "/dev/null" | "/dev/stdout" | "/dev/stderr")
}

/// Whether `c`, unquoted, ends a word.
fn is_word_end(c: char) -> bool {
    matches!(
        c,
        ' ' | '\t' | '\r' | '\n' | ';' | '&' | '|' | '<' | '>' | '(' | ')'
    )
}

/// The body of an unquoted here-document as the shell hands it on, but for
/// what it fills in: the backslash before a `$`, a backtick, a backslash or a
/// line's end is taken off.
fn unescaped(body: &str) -> String {
    let mut text = String::with_capacity(body.len());
    let mut chars = body.chars().peekable();
    while let Some(c) = chars.next() {
        match chars.peek() {
            Some('\n') if c == '\\' => {
                chars.next();
            }
            Some(&escaped @ ('$' | '`' | '\\')) if c == '\\' => {
                text.push(escaped);
                chars.next();
            }
            _ => text.push(c),
        }
    }
    text
}

fn end_pipeline(script: &mut Script, pipeline: &mut Pipeline) {
    if !pipeline.is_empty() {
        script.pipelines.push(std::mem::take(pipeline));
    }
}

/// `NAME=value`, `NAME+=value` or `NAME[…]=value` before a command: an
/// assignment, not the command.
fn is_assignment(word: &Word) -> bool {
    word.text.split_once('=').is_some_and(|(name, _)| {
        let name = name.strip_suffix('+').unwrap_or(name);
        let name = match name.split_once('[') {
            Some((array, _)) if name.ends_with(']') => array,
            _ => name,
        };
        !name.is_empty()
            && !name.starts_with(|c: char| c.is_ascii_digit())
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}
