//! The programs a command runs, as [`programs_run`] reaches them (t-104888):
//! the same walk the kill guard reads its calls through.

use super::*;

fn names(command: &str) -> Vec<String> {
    programs_run(command, |_| true)
        .into_iter()
        .map(|run| run.program)
        .collect()
}

#[test]
fn a_program_is_reached_through_operators_assignments_wrappers_and_paths() {
    assert_eq!(names("true && cliclick p"), ["true", "cliclick"]);
    assert_eq!(names("FOO=1 cliclick p"), ["cliclick"]);
    assert_eq!(
        names("sudo -u me nice -n 5 env A=1 cliclick p"),
        ["cliclick"]
    );
    assert_eq!(
        names("/opt/homebrew/bin/CliClick -m verbose c:1,1"),
        ["cliclick"]
    );
    assert_eq!(names("ls | xargs -n 1 cliclick"), ["ls", "cliclick"]);
}

#[test]
fn a_shell_string_an_eval_and_a_substitution_are_read_as_commands() {
    assert_eq!(names("bash -c 'cliclick p'"), ["cliclick"]);
    assert_eq!(names("eval cliclick p"), ["cliclick"]);
    assert_eq!(names("echo $(cliclick p)"), ["cliclick", "echo"]);
    assert_eq!(names("bash <<'EOF'\ncliclick p\nEOF"), ["cliclick"]);
    assert_eq!(
        names("echo 'cliclick p' | sh"),
        ["echo", "cliclick"],
        "sh runs what it reads"
    );
}

#[test]
fn a_shell_string_filled_in_at_run_time_is_read_for_its_letters() {
    // The kill guard calls such a string unknown; a reader of names reads it.
    assert_eq!(names("bash -c \"cliclick c:$X,$Y\""), ["cliclick"]);
}

#[test]
fn a_name_only_in_an_argument_is_not_a_program() {
    assert_eq!(names("echo cliclick"), ["echo"]);
    assert_eq!(names("grep -rn xdotool ."), ["grep"]);
    assert_eq!(names("echo 'kill 1; cliclick p'"), ["echo"]);
}

#[test]
fn its_arguments_and_input_are_their_letters() {
    let runs = programs_run(
        "osascript -e 'tell application \"Google Chrome\" to activate' <<<\"x\"",
        |_| true,
    );
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].program, "osascript");
    assert_eq!(
        runs[0].args,
        ["-e", "tell application \"Google Chrome\" to activate"]
    );
    assert_eq!(runs[0].input.len(), 1);
}

#[test]
fn text_the_caller_says_no_to_is_not_read() {
    assert!(programs_run("cliclick p", |_| false).is_empty());
    // The outer command is read; the shell's string is asked again.
    let inner_refused = programs_run("bash -c 'cliclick p'", |text| !text.starts_with("cliclick"));
    assert!(inner_refused.is_empty());
}

/// What a shell runs is found where the reader once took it for a comment, a
/// quoted word, an argument or another command's input.
#[test]
fn a_program_is_found_where_a_shell_runs_it() {
    let missed: Vec<&str> = [
        "true \r#; mk 1",
        "echo \"a$\\\n(mk 1)\"",
        "echo \"a$\\\n\\\n(mk 1)\"",
        "echo $(( $(mk 1) + 1 ))",
        "echo $((mk 1) )",
        "echo ${X:-{}; mk 1; echo }",
        "echo ${ mk 1; }",
        "echo \"${| mk 1; }\"",
        "cat <(true)#; mk 1",
        "FOO+=1 mk 1",
        "a[1]=2 mk 1",
        // Inside `\"…\"` a backtick's `\\\"` is a quote.
        "echo \"`echo \\\"'\\\"; mk 1; echo \\\"'\\\"`\"",
        // A `)` ends a pattern of a `case`, not the substitution.
        "echo $(case a in a) mk 1;; esac)",
        "echo $(case a in (a) (b) mk 1;; esac)",
        "echo $( (case a in a) b;; esac); mk 1)",
        // bash 3.2 ends a substitution by quotes and parentheses alone.
        "echo \"$(cat <<'E'\na)\" ; mk 1; echo \"\nE\n)\"",
        "echo \"$(true # '\n)\" ' )\"; mk 1; echo ' \\'",
        "echo \"$(cat <<'E'\n# (\n)$(mk 1)\nE\n)\"",
        // A here-document goes to the command it was written for.
        "sh <<'E' && echo a\nmk 1\nE",
        "sh <<E\necho \\\\'; mk 1 #'\nE",
        // A newline right after `|` does not end the pipeline.
        "echo 'mk 1' |\nsh",
        "echo 'mk 1' |\n# a comment\n\nsh",
        "cat <<EOF\\\n\n$(mk 1)\nEOF",
        // bash's keywords, and a `for` without its `in`.
        "function f { A=1 mk 1; }; f",
        "if function f { mk 1; }; then f; fi",
        "coproc mk 1",
        "coproc N { mk 1; }",
        "for i do mk 1; done",
        "<<a\r# mk 1",
        // What a text the shells read apart holds back is read by itself.
        "((1<<2))\nmk 1",
        "a[1<<2]=3\nmk 1",
        "[[ a =~ (b|c)# ]]; mk 1",
        "cat <<'E\n'\na\nE\n\nmk 1",
        "echo a &>f mk 1",
    ]
    .into_iter()
    .filter(|command| !names(command).contains(&"mk".to_string()))
    .collect();
    assert!(missed.is_empty(), "no mk was found in {missed:?}");
}

/// The body of a here-document is its own command's input: another shell with
/// an input of its own does not read it, nor does one that runs a file.
#[test]
fn a_here_document_feeds_only_the_command_it_was_written_for() {
    assert_eq!(
        names("cat <<'E' && sh <<'F'\nmk 1\nE\nls\nF"),
        ["cat", "ls"]
    );
    assert_eq!(names("cat <<'E' > a.sh; sh a.sh\nmk 1\nE"), ["cat"]);
    assert_eq!(names("cat <<'E' > \"$F\"; sh \"$F\"\nmk 1\nE"), ["cat"]);
}

/// The program behind a wrapper is found whatever the wrapper takes before
/// it: a cluster, a long option's value, an assignment, a time.
#[test]
fn a_program_is_found_behind_what_its_wrapper_takes() {
    for command in [
        "sudo -nu root mk 1",
        "sudo --user root mk 1",
        "sudo --chdir=/ mk 1",
        "sudo A=1 mk 1",
        "sudo A=1 -u root mk 1",
        "env - mk 1",
        "env a.b=1 mk 1",
        "env -i -- A=1 mk 1",
        "env --unset A mk 1",
        "timeout .5 mk 1",
        "timeout ${T}s mk 1",
        "timeout --sig KILL 5 mk 1",
        "xargs -P$(nproc) mk 1",
        "xargs -0n 1 mk 1",
        "xargs -I{} mk 1",
        "xargs --max-args 1 mk 1",
        "nice --adjustment 5 mk 1",
        "ionice --class 3 mk 1",
        "stdbuf --output L mk 1",
        "time -p mk 1",
        "time -p { mk 1; }",
        "\u{17f}udo mk 1",
        "env -S 'mk 1'",
        "env -u A -iS'B=2 mk 1' x",
        "env --split-string='-i mk' 1",
        "watch -n 5 mk 1",
        "watch 'mk 1; ls'",
        "flock -w 5 a mk 1",
        "flock a -c 'mk 1'",
        "find . -name a -exec mk 1 {} +",
        "find . -execdir sh -c 'mk 1' \\;",
        "fd -H a -x mk 1",
        // What the shell fills in may be nothing, or more options.
        "$NOPE mk 1",
        "\"$@\" mk 1",
        "s$NOPE'udo' mk 1",
        "sudo $NOPE -u root mk 1",
        "env $NOPE A=1 mk 1",
        "timeout $NOPE 5 mk 1",
        "timeout 5 $NOPE mk 1",
    ] {
        assert!(
            names(command).contains(&"mk".to_string()),
            "{command:?} names {:?}",
            names(command)
        );
    }
}

/// A word that looks like an option and is none is a program: the walk ends.
#[test]
fn a_lone_dash_or_a_path_to_a_dashed_name_is_a_program() {
    assert_eq!(names("- mk"), ["-"]);
    assert_eq!(names("a/-b mk"), ["-b"]);
    assert_eq!(names("time - mk"), ["-"]);
}

/// A shell runs its `-c` string whatever options stand before it, and its
/// input when no file is named. A script file it is given is not looked into.
#[test]
fn a_shells_script_is_found_behind_its_options() {
    for command in [
        "bash -o pipefail -c 'mk 1'",
        "bash -euo pipefail -c 'mk 1'",
        "bash -oc pipefail 'mk 1'",
        "bash +O extglob -c 'mk 1'",
        "sh +c 'mk 1'",
        "bash --rcfile a -c 'mk 1'",
        "bash -rcfile a -c 'mk 1'",
        "bash -noprofile -norc -c 'mk 1'",
        "bash -c - 'mk 1'",
        "bash $NOPE -c 'mk 1'",
        "bash -s a <<'E'\nmk 1\nE",
        "bash /dev/stdin <<'E'\nmk 1\nE",
        "echo 'mk 1' | bash -o posix",
        "printf 'a\\nmk 1\\n' | sh",
        "printf '%s\\n' 'mk 1' | sh",
        "eval -- 'mk 1'",
        "sudo -s <<'E'\nmk 1\nE",
        ". /dev/stdin <<'E'\nmk 1\nE",
        "sh /dev/fd/3 3<<'E'\nmk 1\nE",
    ] {
        assert!(
            names(command).contains(&"mk".to_string()),
            "{command:?} names {:?}",
            names(command)
        );
    }
    assert!(names("bash build.sh <<'E'\nmk 1\nE").is_empty());
    assert!(names("bash -norc build.sh").is_empty());
}

/// A shell that reads its script from a pipe, a group or a substitution runs
/// whatever the line prints there.
#[test]
fn a_script_is_found_however_it_reaches_the_shell() {
    let missed: Vec<&str> = [
        "echo 'mk 1' | cat | sh",
        "command echo 'mk 1' | sh",
        "{ echo a; echo 'mk 1'; } | sh",
        "(echo 'mk 1'; echo a) | sh",
        "if true; then echo 'mk 1'; fi | sh",
        "echo 'mk 1' | if true; then sh; fi",
        "echo 'mk 1' | while sh; do break; done",
        "cat <(echo 'mk 1') | sh",
        "printf '%s\\n' a 'mk 1' | sh",
        "timeout 5 cat <<'E' | sh\nmk 1\nE",
        "(sh) <<'E'\nmk 1\nE",
        "{ sh; } <<'E'\nmk 1\nE",
        "if sh; then :; fi <<'E'\nmk 1\nE",
        "eval 'exec sh' <<'E'\nmk 1\nE",
        "sh <(echo 'mk 1')",
        "sh < <(echo 'mk 1') a",
        ". <(echo 'mk 1')",
        "bash -c \"$(echo 'mk 1')\"",
        "bash -c \"$(cat <<'E'\nmk 1\nE\n)\"",
        "eval `echo 'mk 1'`",
        "echo 'mk 1' | sh $NOPE",
        "echo 'mk 1' | xargs sudo",
        "echo 'mk 1' | xargs -I{} sh -c '{}'",
        "sh -c \"echo 'mk 1'\" | sh",
        "echo \"echo 'mk 1' | sh\" | cat | sh",
    ]
    .into_iter()
    .filter(|command| !names(command).contains(&"mk".to_string()))
    .collect();
    assert!(missed.is_empty(), "no mk was found in {missed:?}");
    // Nothing here runs what is printed.
    for command in [
        "echo 'mk 1'; bash build.sh",
        "echo 'mk 1' > \"$F\"; bash \"$F\"",
        "echo 'mk 1' | xargs rm",
        "echo 'mk 1'; eval \"$(ls)\"",
    ] {
        assert!(
            !names(command).contains(&"mk".to_string()),
            "{command:?} names a printed word"
        );
    }
}
