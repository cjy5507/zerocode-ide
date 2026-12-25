//! The rules on the words people's commands hold (t-10916): the window reads
//! every shell command an agent pane runs with them, so a command no test
//! spelled is one they meet.

use super::*;

/// A value after `KEY=` is read where it stands in the command: whitespace
/// before it is skipped in the command itself, not only in a trimmed copy —
/// so the command after it is the first one, and a word of letters wider
/// than a byte after the space is never cut in two (a transcript on this
/// machine held `…= (규제 준수 현황 cards, …)`, and the rules panicked on it).
#[test]
fn an_assignments_value_is_read_where_it_stands_in_the_command() {
    assert_eq!(extract_first_command("KEY=value ls"), "ls");
    assert_eq!(extract_first_command("KEY=\"a b\" ls -la"), "ls");
    assert_eq!(extract_first_command("KEY= value ls"), "ls");
    assert_eq!(extract_first_command("KEY= \"a b\" ls"), "ls");
    let wide = "SUMMARY= (규제 준수 현황 cards, 망분리 · 개인정보, KPI bands). cat notes.md";
    assert_eq!(extract_first_command(wide), "준수");
    // Read through whole by the reader the window's pane guard asks — its
    // verdict is the table's (a name it does not list is not a write).
    let _ = proven_read_only(wide);
}

/// A run is a check and names no project gate; a gate names itself however
/// the command around it is written, and a command that checks nothing —
/// the `sleep 1` the dreamer once filed as this project's gate — names none.
#[test]
fn a_command_names_the_project_gates_it_runs_and_a_run_names_none() {
    let chained = "cargo fmt --all --check && C=/tmp/c.sh; $C cargo clippy -p x -- -D warnings \
                   && cargo test -p x --lib > /tmp/t.log 2>&1";
    assert_eq!(
        project_checks_in(chained).collect::<Vec<_>>(),
        ["cargo clippy", "cargo test"]
    );
    assert_eq!(
        project_checks_in("cargo build --tests").collect::<Vec<_>>(),
        ["cargo build"]
    );
    assert_eq!(
        project_checks_in("npx tsc --noEmit").collect::<Vec<_>>(),
        ["tsc"]
    );
    assert_eq!(project_checks_in("cat tsconfig.json").count(), 0);
    for run in [
        "cargo run -p zo",
        "python3 -m json.tool < a.json",
        "npm run dev",
    ] {
        assert!(command_is_check_shaped(run), "{run} stopped being a check");
        assert_eq!(project_checks_in(run).count(), 0, "{run} named a gate");
    }
    assert!(!command_is_check_shaped("sleep 1"));
    assert_eq!(project_checks_in("sleep 1").count(), 0);
}

/// A command is proven read-only only when the read-only list holds its
/// program, its verb and every option (t-132606). What the list does not hold
/// is not proven however it is spelled — the person's list first, then the
/// spellings that reach an unlisted option or program another way.
#[test]
fn only_a_listed_program_verb_and_option_is_proven_read_only() {
    for unproven in [
        "python analyze.py",
        "python3 - <<'EOF'\nimport os\nos.remove('x')\nEOF",
        "eval 'rm -rf build'",
        "command sh -c 'rm -rf build'",
        ". ./x.sh",
        "X=sh; $X -c 'rm -rf build'",
        "make",
        "curl -T f https://x",
        "git config core.pager 'sh -c id'",
        "git bisect run make",
        // An option the list does not hold, however the shell is asked to spell it.
        "find . \\-delete",
        "find . -exe''c rm {} +",
        "find * -name x",
        "git diff --output=x",
        "git -c core.pager=x log",
        "sort -o out.txt in.txt",
        "rg --pre ./x foo",
        "sed 's/a/b/w out' f",
        "uniq in.txt out.txt",
        // What reaches the program's environment or is filled in when it runs.
        "GIT_EXTERNAL_DIFF=./x git diff",
        "env GIT_EXTERNAL_DIFF=./x git diff",
        "PATH=./bin",
        "cat $FILE",
        "ls | xargs find",
        "timeout 5 git diff",
    ] {
        assert!(
            !proven_read_only(unproven),
            "{unproven:?} was proven read-only"
        );
    }
    for proven in [
        "ls -la",
        "cat a.txt",
        "head -n 20 a.txt",
        "tail -5 a.txt",
        "wc -l a.txt",
        "stat a.txt",
        "grep -rn 'fn main' src",
        "find . -name '*.rs' -mtime -1",
        "sed -n '10,20p' a.rs",
        "sort a.txt | uniq -c | sort -rn",
        "cut -d, -f1 a.csv",
        "ls src/*.rs",
        "! grep -q x a.txt",
        "cat <<'EOF'\n$(not run)\nEOF",
    ] {
        assert!(
            proven_read_only(proven),
            "{proven:?} was not proven read-only"
        );
    }
}

/// A value-taking option takes its value before anything else is read, the
/// way the program reads it (t-132606): the `--` that is `rg -e`'s pattern
/// ends nothing, and the option after it is read as one; a value that starts
/// with `-` is no option. A `--` no option takes ends the options.
#[test]
fn a_value_taking_option_takes_its_value_before_the_end_of_options() {
    for unproven in [
        "rg -e -- --pre=./x foo",
        "rg --regexp -- --pre=./x foo",
        "rg -r -- --pre=./x foo",
        "rg -e -- *",
        "sort -k -- -o out.txt in.txt",
        "tree -L -- -o out.txt",
    ] {
        assert!(
            !proven_read_only(unproven),
            "{unproven:?} was proven read-only"
        );
    }
    for proven in [
        "grep -e --not-an-option a.txt",
        "rg -e -foo src",
        "rg -- --pre=x src",
        "rg -n -e foo -- -a-file-named-like-an-option",
        "jq --arg name -x . a.json",
    ] {
        assert!(
            proven_read_only(proven),
            "{proven:?} was not proven read-only"
        );
    }
}

/// In the place where an option of a program with an unlisted option that
/// writes or runs (`rg`, `sort`, `tree`) takes its one value, a word the
/// shell may turn into several words — or none — is not proven (t-132606):
/// `rg -e -{x,-pre=./x}` hands rg `-e -x --pre=./x`, `-*` is every file
/// whose name starts with `-`, and a pattern that matches nothing may leave
/// the next word to be the value. Where the words cannot move a value — a
/// path after the options, a quoted pattern — the shell's patterns stay as
/// people write them.
#[test]
fn a_word_the_shell_may_split_is_not_proven_where_an_option_takes_one_value() {
    for unproven in [
        "rg -e -{x,-pre=./x} foo",
        "rg -e -\"\"{x,-pre=./x} foo",
        "rg -e -* foo",
        "rg --regexp -{x,-pre=./x} foo",
        "rg -e x*.none -e --pre=./x foo",
        "sort -k -{1,o/tmp/out} in.txt",
        "tree -L -{1,o/tmp/out}",
        "zerocode-orc check --peek --types -{x,-ack} --run r-1",
    ] {
        assert!(
            !proven_read_only(unproven),
            "{unproven:?} was proven read-only"
        );
    }
    for proven in [
        "rg -n 'fn main' src/*.rs",
        "rg -g '*.rs' foo",
        "rg -e 'a{1,2}' src",
        "ls src/*.rs",
        "cat src/*.toml",
        "head -n 5 src/*.rs",
        "grep -n foo src/*.rs",
        "sed -n '1,5p' src/*.rs",
    ] {
        assert!(
            proven_read_only(proven),
            "{proven:?} was not proven read-only"
        );
    }
}

/// A here-document ends where the shell ends it, or the command is not
/// proven (t-132606): the shell takes its end word's letters as written,
/// quotes off and never expanded — `<<"$X"` ends at a line `$X`, and
/// `<<$'E\x4fF'` at `EOF` — so what runs after that end would be read here
/// as its body. An end word with a `$` or a backtick is not read.
#[test]
fn a_here_document_whose_end_word_holds_a_dollar_or_a_backtick_is_not_proven() {
    for unproven in [
        "cat <<\"$X\"\nhi\n$X\ntouch x\n",
        "cat <<\"${X}\"\nhi\n${X}\ntouch x\n",
        "cat <<\"$(x)\"\nhi\n$(x)\ntouch x\n",
        "cat <<\"`x`\"\nhi\n`x`\ntouch x\n",
        "cat <<$'E\\x4fF'\nhi\nEOF\ntouch x\n$'E\\x4fF'\n",
    ] {
        assert!(
            !proven_read_only(unproven),
            "{unproven:?} was proven read-only"
        );
    }
    for proven in [
        "cat <<'EOF'\n$X\nEOF",
        "cat <<EOF\nplain\nEOF",
        "cat <<E\"O\"F\nhi\nEOF",
    ] {
        assert!(
            proven_read_only(proven),
            "{proven:?} was not proven read-only"
        );
    }
}

/// The shell joins an unquoted here-document's line that ends in a
/// backslash to the next before it compares it with the end word (t-132606):
/// `E\` and `OF` end at `EOF`, and the next line runs. Such a body is not
/// proven; a quoted body joins nothing.
#[test]
fn an_unquoted_here_document_line_ending_in_a_backslash_is_not_proven() {
    assert!(
        !proven_read_only("cat <<EOF\nE\\\nOF\ntouch x\nEOF\n"),
        "a body line ending in a backslash was proven read-only"
    );
    assert!(!proven_read_only("cat <<EOF\nx \\\nEOF\necho '$(touch x)'"));
    assert!(proven_read_only("cat <<EOF\nx \\\ny\nEOF\n"));
    assert!(proven_read_only("cat <<'EOF'\nE\\\nOF\nEOF"));
}

/// The shell takes a line continuation — a backslash and a newline outside
/// quotes — out of a here-document's end word before it reads the word
/// (t-132606): `E\⏎OF` and `EOF\⏎` are the unquoted word `EOF`, so the body
/// expands and what it substitutes runs, where this reader took the
/// backslash for quoting. Such an end word is not proven, nor is one with
/// the continuation before it (`<<\⏎EOF`): a line continuation outside
/// quotes is not proven wherever it stands. One inside quotes leaves the
/// word as it reads.
#[test]
fn a_here_document_whose_end_word_continues_a_line_is_not_proven() {
    for unproven in [
        "cat <<E\\\nOF\n$(touch x)\nEOF\n",
        "cat <<EOF\\\n\n$(touch x)\nEOF\n",
        "cat <<-E\\\nOF\n$(touch x)\nEOF\n",
        "cat <<\\\nEOF\nplain\nEOF\n",
    ] {
        assert!(
            !proven_read_only(unproven),
            "{unproven:?} was proven read-only"
        );
    }
    assert!(
        proven_read_only("cat <<\"E\\\nOF\"\n$(touch x)\nEOF\n"),
        "a continuation inside the end word's quotes was not proven read-only"
    );
}

/// The shell takes a line continuation — a backslash and the newline after
/// it, outside quotes — out of the text before it splits the text into
/// words and operators (t-132606), so an operator this reader meets one
/// letter at a time is whole there: `<<\⏎-EOF` is `<<-EOF`, which ends at
/// a tab-led `EOF`; `<<\⏎<hi` is the here-string `<<<hi`; and `<\⏎<EOF` is
/// the here-document `<<EOF`. This reader read an end word `-EOF`, an empty
/// end word, and two `<`, and took the `touch x` that runs after them for a
/// body or a quoted word. A command with a line continuation outside quotes
/// is not proven, wherever it stands. One inside quotes leaves the command
/// as it reads: the shell takes it out of double quotes too, and keeps it
/// as letters inside single quotes and in a quoted here-document's body.
#[test]
fn a_line_continuation_outside_quotes_is_not_proven_wherever_it_stands() {
    let proven: Vec<&str> = [
        "cat <<\\\n-EOF\n\tEOF\ntouch x\n-EOF\n",
        "cat <<\\\n<hi\ntouch x\n\n",
        "cat <\\\n<EOF\necho '\nEOF\ntouch x\n",
        "ls \\\n-la",
        "ls -la \\\n src",
        "ls |\\\n head -n 1",
    ]
    .into_iter()
    .filter(|command| proven_read_only(command))
    .collect();
    assert!(
        proven.is_empty(),
        "a line continuation outside quotes was proven read-only in {proven:?}"
    );
    assert!(
        matches!(
            read_only("ls \\\n-la"),
            ValidationResult::Block { reason } if reason.contains("line continuation")
        ),
        "the refusal names the line continuation"
    );
    for proven in [
        "rg -n \"a\\\nb\" src",
        "rg -n 'a\\\nb' src",
        "cat <<'EOF'\na\\\nEOF\n",
    ] {
        assert!(
            proven_read_only(proven),
            "{proven:?} was not proven read-only"
        );
    }
}

/// The shell keeps a carriage return as a letter (t-132606): a
/// here-document written with CR LF line ends has `EOF␍` for its end word
/// and ends at the line `EOF␍`, where this reader took the CR for a blank,
/// read `EOF`, and read the commands after that line as the body. A
/// here-document with a carriage return on its line or in its body is not
/// proven; the same here-document with LF line ends is.
#[test]
fn a_here_document_with_a_carriage_return_is_not_proven() {
    for unproven in [
        "cat <<EOF\r\nhi\r\nEOF\r\ntouch x\r\n",
        "cat <<'EOF'\r\nhi\r\nEOF\r\ntouch x\r\n",
        "cat <<EOF\nhi\r\nEOF\n",
    ] {
        assert!(
            !proven_read_only(unproven),
            "{unproven:?} was proven read-only"
        );
    }
    for proven in ["cat <<EOF\nhi\nEOF\n", "cat <<'EOF'\nhi\nEOF\n"] {
        assert!(
            proven_read_only(proven),
            "{proven:?} was not proven read-only"
        );
    }
}

/// A redirection the shell fills in stays with its command when the command
/// names no program (t-132606): `< $FILE` alone is not proven.
#[test]
fn a_redirection_alone_keeps_what_the_shell_fills_in() {
    assert!(
        !proven_read_only("< $FILE"),
        "a redirection alone was proven read-only"
    );
}

/// What the shell decodes or fills in when it runs is not proven, wherever it
/// stands (t-132606): a `$'…'` escape that turns into `-`, a `$"…"` the locale
/// may translate, an expansion in a redirection target, a here-string or an
/// unquoted here-document — `$(( $(…) ))` runs what it holds.
#[test]
fn a_word_the_shell_decodes_or_fills_in_when_it_runs_is_not_proven() {
    for unproven in [
        "rg $'\\x2d-pre=./x' foo",
        "cat $'\\055n' a.txt",
        "cat $\"a.txt\"",
        "cat <<< $((1 + 1))",
        "cat < $FILE",
        "cat <<< \"$X\"",
        "cat <<EOF\n$X\nEOF",
        "cat <<EOF\n$(( $(touch x) ))\nEOF",
    ] {
        assert!(
            !proven_read_only(unproven),
            "{unproven:?} was proven read-only"
        );
    }
    for proven in [
        "cut -d $'\\t' -f1 a.tsv",
        "printf $'a\\nb'",
        "cat <<< 'plain'",
        "cat < a.txt",
        "cat <<'EOF'\n$X\nEOF",
    ] {
        assert!(
            proven_read_only(proven),
            "{proven:?} was not proven read-only"
        );
    }
}

/// The ledger reports a read-only worker sends (probe B1): they write the
/// ledger — a letter, a delivery, a receipt — so none is proven read-only.
const LEDGER_REPORTS: [&str; 6] = [
    r#"zerocode-orc send --to run:run-1315 --type worker_done --body '{"ok":true}' --retry-request done-1"#,
    "zerocode-orc ask --body 'which crate owns the ledger?' --timeout-ms 600000",
    "zerocode-orc check --wait --timeout-ms 600000",
    "zerocode-orc reply --to-message m-1 --body 'yes'",
    "zerocode-orc check",
    "zerocode-orc check --ack d-1",
];

/// Only a ledger read is proven read-only (t-132606): `run-current`, and a
/// `check` that peeks or reads the history with no receipt and nothing
/// acknowledged — a `--peek` that is `--types`' value is no peek.
#[test]
fn only_a_ledger_read_is_proven_read_only() {
    for written in LEDGER_REPORTS.into_iter().chain([
        "zerocode-orc check --peek --retry-request r-1",
        "zerocode-orc check --types --peek",
        "zerocode-orc run-current --retry-request r-1",
    ]) {
        assert!(
            !proven_read_only(written),
            "{written:?} was proven read-only"
        );
    }
    for read in [
        "zerocode-orc run-current",
        "zerocode-orc check --peek",
        "zerocode-orc check --all --types question",
        "zerocode-orc check --peek --format --run run-1",
    ] {
        assert!(proven_read_only(read), "{read:?} was not proven read-only");
    }
}

/// A report is not proven, yet the rule a read-only session runs by lets it
/// run by name — a read-only worker still reports (probe B1); another ledger
/// verb it does not.
#[test]
fn a_ledger_report_runs_by_name_in_a_read_only_session() {
    for report in LEDGER_REPORTS {
        assert_eq!(
            read_only_or_report(report),
            ValidationResult::Allow,
            "{report:?} cannot be sent from a read-only session"
        );
    }
    assert_ne!(
        read_only_or_report("zerocode-orc worker-start --agent zo"),
        ValidationResult::Allow
    );
}

/// No git verb is proven read-only, however the command reaches git
/// (t-132606, the person's call of 2026-11-28): the configuration and the
/// attributes git reads name programs any verb may run, so a git command is
/// asked like any other — spelled plainly, behind another program, by a
/// path, an alias or a function, with its environment, in a group, a
/// pipeline or a substitution.
#[test]
fn git_is_proven_read_only_by_no_spelling() {
    for git in [
        "git status",
        "git status --short",
        "git log --oneline -20",
        "git diff HEAD~1 -- src",
        "git show HEAD:README.md",
        "git branch --show-current",
        "git remote -v",
        "git rev-parse --show-toplevel",
        "git ls-files",
        "git -C src status",
        "git --no-pager log",
        "git",
        "env git status",
        "command git status",
        "exec git status",
        "nohup git status",
        "xargs git status",
        "find . -exec git status ;",
        "/usr/bin/git status",
        "./git status",
        "\\git status",
        "\"git\" status",
        "g''it status",
        "$'git' status",
        "alias g=git; g status",
        "g() { git status; }; g",
        "time git status",
        "! git status",
        "{ git status; }",
        "(git status)",
        "ls && git status",
        "cat a.txt | git status",
        "cat <(git status)",
        "GIT_DIR=x git status",
        "zerocode-orc check --peek; git log",
    ] {
        assert!(!proven_read_only(git), "{git:?} was proven read-only");
        assert_ne!(
            read_only_or_report(git),
            ValidationResult::Allow,
            "{git:?} runs in a read-only session"
        );
    }
}

/// A text one of the shells reads otherwise than this reader is not proven:
/// each of these runs `touch` in bash 3.2 or dash, where this reader took it
/// for a comment, a quoted word or a here-document's body, or runs a program
/// this reader named otherwise.
#[test]
fn a_text_a_shell_may_read_another_way_is_not_proven() {
    let proven: Vec<&str> = [
        // A carriage return is a letter, so the `#` after it opens no comment.
        "true \r#; touch x",
        "ls\r",
        // The shell joins the lines, and `$(` is whole.
        "echo \"a$\\\n(touch x)\"",
        "echo \"a$\\\n\\\n(touch x)\"",
        "cat <<< \"a$\\\n(touch x)\"",
        "cat <<EOF\na$\\\n(touch x)\nEOF",
        // dash ends the quote of a `$'…'` at its `\\'`.
        "echo $'a\\'; touch x; echo '",
        // dash keeps the `$` as a letter, so the option takes no next word.
        "rg -e$'' --pre=touch a",
        "rg $'-e' --pre=touch a",
        "sort -k$'' -o x a",
        // An arithmetic command in bash, a subshell with a here-document in dash.
        "((ls << 2))\ntouch x\n",
        // A descriptor has one digit in dash; an escaped one is a word.
        "10<f ls",
        "\\2<f ls",
        // The `-` ends the redirection, and what is glued to it is a word.
        "<&-touch ls",
        "0<& -touch ls",
        // A quoted keyword is a program's name.
        "\"time\" ls",
        "'!' ls",
        // dash keeps a backslash at the end of the text.
        "ls\\",
        // bash opens a connection, dash a file of that name.
        "cat < /dev/tcp/192.0.2.1/80",
        "cat </dev/u\"dp\"/192.0.2.1/53",
        // dash ends a here-document at an end word of two lines.
        "cat <<\"E\nF\"\nE\nF\ntouch x",
        // bash ends it at the tab a `<<-` takes off, dash does not.
        "cat <<-\"\tE\"\n\tE\ntouch x",
        // Refused before for another reason; the reading stays refused.
        "echo ${X:-'}'}; touch x; echo 'x'",
        "cat <(true)#; touch x",
        "true &>f touch x",
        "a=(1)#; touch x",
    ]
    .into_iter()
    .filter(|command| proven_read_only(command))
    .collect();
    assert!(proven.is_empty(), "{proven:?} were proven read-only");
    for proven in [
        "ls # it's a comment",
        "(ls)#; not run",
        "rg \"a$\" src",
        "rg \"a$ b\" src",
        "rg 'a\r#' src",
        "cut -d$'\\t' -f 2 a",
        "rg -e $'a\\tb' src",
        "2</dev/null ls",
        "ls <&-",
        "! grep -q x a.txt",
        "time ls",
        "cat <<E |\nb\nE\nhead -n 1",
        "cat <<EOF\ncosts \\$5\nEOF",
        "cat <<EOF\nno end",
    ] {
        assert!(
            proven_read_only(proven),
            "{proven:?} was not proven read-only"
        );
    }
}

/// Unsure is for what the shells read apart, not for what is merely long: a
/// line people and models write every day is read surely, so a rule about it
/// can hold.
#[test]
fn an_everyday_line_is_read_surely() {
    for sure in [
        // bash 3.2 finds no end for the `$(` here and runs nothing.
        "git commit -m \"$(cat <<'EOF'\nfix(core): don't\n\n(a) # b\nEOF\n)\"",
        "git commit -m \"$(cat <<'EOF'\nfix(core): plain (words)\nEOF\n)\" && git push",
        "cd x && cargo test 2>&1 | tail -20",
        "cargo test &>/dev/null",
        "echo \"${X:-a b}\" ${Y:-\"c d\"} ${Z:-{}}",
        "case \"$1\" in a|b) ls;; *) rm x;; esac",
        "for f in *.rs; do wc -l \"$f\"; done",
        "f() { ls; }; f",
        "[ -f a ] && [[ $x == b* ]] || { ls; }",
        "cargo build \\\n  --release",
        "python3 - <<'EOF'\nprint('it''s')\nEOF",
        "echo $((1 + $(wc -l < a) * 2))",
        "diff <(sort a) <(sort b)",
    ] {
        assert!(!script::read(sure).unsure, "{sure:?} was read as unsure");
    }
}
