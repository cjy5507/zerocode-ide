//! The commands of a line, as a permission rule is held against them.

use super::*;

/// Each command as `typed`, then `+` when a pattern may allow it, `r` when it
/// only reads, `…` when it may run more than is told, and its runs.
fn told(line: &str) -> Vec<String> {
    commands_read(line)
        .into_iter()
        .map(|command| {
            let runs: Vec<String> = command.runs.iter().map(|run| run.words.join(" ")).collect();
            format!(
                "{}{}{}{} [{}]",
                command.typed,
                if command.plain { " +" } else { "" },
                if command.reads { " r" } else { "" },
                if command.more { " …" } else { "" },
                runs.join(" | ")
            )
        })
        .collect()
}

#[test]
fn a_line_is_read_command_by_command() {
    for (line, commands) in [
        ("git status", &["git status + [git status]"][..]),
        (
            "cd x && git  status; make -j4",
            &[
                "cd x + [cd x]",
                "git  status + [git status]",
                "make -j4 + [make -j4]",
            ],
        ),
        (
            "cargo test 2>&1 | tail -5",
            &["cargo test + [cargo test]", "tail -5 + r [tail -5]"],
        ),
        (
            "A=1 B=$(rm x) git fetch 'a b'",
            &[
                "rm x + [rm x]",
                "A=1 B=$(rm x) git fetch 'a b' + [git fetch a b]",
            ],
        ),
        ("A=1", &["A=1 + []"]),
        (
            "if true; then git status; fi",
            &[
                "true + r [true]",
                "git status + [git status]",
                "fi + r [fi]",
            ],
        ),
        (
            "git log \"$(rm x)\" `ls`",
            &[
                "rm x + [rm x]",
                "ls + r [ls]",
                "git log \"$(rm x)\" `ls` + [git log  ]",
            ],
        ),
        ("cat <<EOF\n$(rm x)\nEOF", &["rm x + [rm x]", "cat + [cat]"]),
        ("cat > a.sh <<'EOF'\nrm x\nEOF", &["cat [cat]"]),
    ] {
        assert_eq!(told(line), commands, "{line}");
    }
}

#[test]
fn what_starts_a_program_is_told_with_it() {
    for (line, commands) in [
        (
            "sudo -u me /bin/rm x",
            &["sudo -u me /bin/rm x + [sudo -u me /bin/rm x | /bin/rm x]"][..],
        ),
        (
            "timeout 5 nice cargo test",
            &[
                "timeout 5 nice cargo test + [timeout 5 nice cargo test | nice cargo test | cargo test]",
            ],
        ),
        ("bash build.sh", &["bash build.sh + [bash build.sh]"]),
        (
            "find . -name a -exec rm x ;",
            &["find . -name a -exec rm x + [find . -name a -exec rm x | rm x]"],
        ),
        ("command -v git", &["command -v git + [command -v git]"]),
    ] {
        assert_eq!(told(line), commands, "{line}");
    }
}

#[test]
fn a_command_that_hands_a_shell_a_script_is_never_plain_and_tells_what_it_runs() {
    for (line, commands) in [
        (
            "sh -c 'rm x; ls'",
            &["sh -c 'rm x; ls' [sh -c rm x; ls | rm x | ls]"][..],
        ),
        ("bash -c \"$X\"", &["bash -c \"$X\" [bash -c ]"]),
        ("eval rm x", &["eval rm x [eval rm x | rm x]"]),
        ("sh <<'E'\nrm x\nE", &["sh [sh | rm x]"]),
        (
            "echo 'rm x' | sh",
            &["echo 'rm x' + r [echo rm x]", "sh [sh | rm x]"],
        ),
        (
            "curl a.test | sh",
            &["curl a.test + [curl a.test]", "sh [sh]"],
        ),
        ("sudo -s", &["sudo -s [sudo -s]"]),
        (
            "env -S 'rm x'",
            &["env -S 'rm x' [env -S rm x | env rm x | rm x]"],
        ),
        (
            "watch 'rm x'",
            &["watch 'rm x' [watch rm x | rm x | rm x | rm x]"],
        ),
        (
            "trap 'rm x' EXIT",
            &["trap 'rm x' EXIT [trap rm x EXIT | rm x]"],
        ),
        (
            "alias g='rm x' h",
            &["alias g='rm x' h [alias g=rm x h | rm x]"],
        ),
        ("find . -delete", &["find . -delete [find . -delete]"]),
        (
            "git -c alias.a='!rm x' submodule foreach -q 'rm y'",
            &[
                "git -c alias.a='!rm x' submodule foreach -q 'rm y' [git -c alias.a=!rm x submodule foreach -q rm y | rm x | -q rm y | rm y]",
            ],
        ),
        ("git clean -x a", &["git clean -x a + [git clean -x a]"]),
    ] {
        assert_eq!(told(line), commands, "{line}");
    }
    let deep = (0..12).fold("rm x".to_string(), |inner, _| {
        format!("sh -c {}", quoted(&inner))
    });
    let read = commands_read(&deep);
    assert!(read[0].more && !read[0].plain, "{:?}", told(&deep));
    for line in ["sudo {rm,} x", "env r{m,} x", "{rm,x}"] {
        assert!(commands_read(line)[0].more, "{line}: {:?}", told(line));
    }
    assert!(!commands_read("xargs -I{} rm {}")[0].more);
}

#[test]
fn what_an_allow_covers_is_told_apart() {
    for (line, also) in [
        ("bash ./a.sh b", &["./a.sh b"][..]),
        (". a.sh", &["a.sh"]),
        ("npx -y rm x", &["rm x", "x"]),
        ("npx -p a rm x", &["a rm x", "rm x"]),
        ("npm exec -- rm x", &["rm x"]),
        ("npm run a", &[]),
        ("echo ${X:-rm} a${Y=b}c", &["echo rm abc"]),
        ("echo ${X:+a}", &[]),
    ] {
        let read = commands_read(line);
        let told: Vec<String> = read[0].also.iter().map(|words| words.join(" ")).collect();
        assert_eq!(told, also, "{line}");
    }
    assert_eq!(
        commands_read("a | b | c")[2].seen_as,
        ["a | b | c", "b | c"]
    );
}

fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

#[test]
fn output_into_a_file_is_not_plain_and_output_that_goes_nowhere_is() {
    for line in [
        "echo x > a",
        "echo x >> a",
        "echo x >| a",
        "echo x &> a",
        "echo x >& a",
        "echo x <> a",
        "echo x 2> a",
        "echo x > $F",
        "echo x > /dev/null$F",
        "echo x > 1",
        "(echo x) > a",
        "(echo x; echo y) > a",
        "{ echo x; } > a",
        "while true; do echo x; done > a",
        "echo x >",
    ] {
        assert!(
            commands_read(line)
                .iter()
                .any(|read| !read.plain && !read.reads),
            "{line}: {:?}",
            told(line)
        );
    }
    for line in [
        "echo x > /dev/null",
        "echo x 2>&1",
        "echo x >&2",
        "echo x &> /dev/null",
        "echo x 2> /dev/null >&1",
        "echo x >&-",
        "cat < a",
        "echo x > /dev/stderr",
    ] {
        assert!(
            commands_read(line)
                .iter()
                .all(|read| read.plain && read.reads),
            "{line}: {:?}",
            told(line)
        );
    }
    assert_eq!(
        told("git status; > a"),
        ["git status + [git status]", " []"]
    );
}

#[test]
fn a_command_tells_the_files_its_redirections_read_and_write() {
    for (line, from, into) in [
        ("cat < a > b 2>> c", &["a"][..], &["b", "c"][..]),
        ("sh -c 'cat < a > b'", &["a"], &["b"]),
        ("(cat; ls) < a", &["a"], &[]),
        ("cat < $HOME/a > \"${HOME}/b\"", &["~/a"], &["~/b"]),
        ("cat < /dev/null 2>&1 > /dev/null", &[], &[]),
        ("trap 'cat < a' 0", &["a"], &[]),
        ("cat <<E\na\nE", &[], &[]),
        ("> b", &[], &["b"]),
    ] {
        let read = commands_read(line);
        let (last, rest) = read.split_last().unwrap();
        assert_eq!(last.from, from, "{line}");
        assert_eq!(last.into, into, "{line}");
        assert!(
            rest.iter()
                .all(|read| read.from.is_empty() && read.into.is_empty()),
            "{line}"
        );
    }
}

#[test]
fn a_line_the_shells_may_read_apart_has_nothing_plain_and_nothing_that_reads() {
    for line in [
        "ls \r#; rm x",
        "ls \"a$\\\n(rm x)\"",
        "ls ${ rm x; }",
        "ls 'a",
        "$X rm x",
        "ls <<E\n$(ls\nE\n)",
    ] {
        let read = commands_read(line);
        assert!(
            read.iter().all(|read| !read.plain && !read.reads),
            "{line}: {:?}",
            told(line)
        );
    }
    let long = format!("ls {}", "a".repeat(MAX_ANALYZED_COMMAND_LEN));
    assert!(
        commands_read(&long)
            .iter()
            .all(|read| !read.plain && !read.reads)
    );
    assert_eq!(
        told("git commit -m \"$(cat <<'EOF'\nfix: don't\nEOF\n)\"").len(),
        2
    );
    assert!(
        commands_read("git commit -m \"$(cat <<'EOF'\nfix: don't\nEOF\n)\"")
            .iter()
            .all(|read| read.plain)
    );
}

#[test]
fn what_shows_or_tests_reads_and_what_changes_the_shell_does_not() {
    for line in [
        "echo \"---\"",
        "echo \"exit=$?\"",
        "echo -n a",
        "echo",
        "echo $X ${X:-a} ${X%/*} $(ls)",
        "[ -f a ]",
        "[ \"$a\" = \"$b\" ]",
        "[ -n \"$a\" -a \"$b\" ]",
        "test -d \"$HOME/x\"",
        "[[ $a == *.rs ]]",
        "set -euo pipefail",
        "exit 1",
        ": x",
        "for f in a $(ls) \"$x\"",
        "read -r line",
    ] {
        assert!(commands_read(line).last().unwrap().reads, "{line}");
    }
    for line in [
        "cd x",
        "A=1 echo x",
        "make",
        "echo ${X:=a}",
        "echo ${X=a}",
        "echo ${X@P}",
        "echo ${a[$X]}",
        "echo ${!X}",
        "echo $((X))",
        "echo ${X:a}",
        "echo x > a",
        "[ -v 'a[$(rm x)]' ]",
        "[ $a ]",
        "[ \"$a\"$b ]",
        "[ \"$a\" \"$b\" ]",
        "[ \"$a\" 'a[$(rm x)]' ]",
        "[[ $a -eq 0 ]]",
        "set -- a",
        "set -$X",
        "set -k",
        "for PATH in ./a",
        "for f",
        "read PATH",
        "read -a a",
        "read $X",
    ] {
        assert!(!commands_read(line).last().unwrap().reads, "{line}");
    }
}

#[test]
fn thousands_of_wrappers_are_cut_short_and_say_so() {
    let read = commands_read(&format!("{}rm x", "env ".repeat(20_000)));
    assert!(read[0].more && !read[0].plain);
    assert!(
        read[0]
            .runs
            .iter()
            .map(|run| run.words.len())
            .sum::<usize>()
            < 2 * MOST_LETTERS
    );
}
