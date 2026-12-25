use std::path::{Path, PathBuf};

use serde_json::json;

use super::super::super::{PermissionMode, PermissionPolicy, RuleSignals};
use crate::config::RuntimePermissionRuleConfig;

/// A folder with a few files in it, and what keeps it on the disk.
fn project() -> (tempfile::TempDir, PathBuf) {
    let kept = tempfile::tempdir().expect("a temporary folder");
    let folder = kept.path().canonicalize().expect("its real path").join("proj");
    std::fs::create_dir_all(folder.join("conf/secrets")).expect("the folders");
    for file in [".env", "a.txt", "conf/.env", "conf/secrets/key"] {
        std::fs::write(folder.join(file), "x").expect("a file");
    }
    (kept, folder)
}

/// What ordered `rules` say of `line` in `folder`.
fn said(rules: &[&str], line: &str, folder: &Path) -> &'static str {
    said_by("Bash", rules, line, folder)
}

fn said_by(tool: &str, rules: &[&str], line: &str, folder: &Path) -> &'static str {
    let rules = RuntimePermissionRuleConfig::default().with_rules(rules.iter().map(|rule| (*rule).to_string()).collect());
    let policy = PermissionPolicy::in_folder(PermissionMode::DangerFullAccess, Some(folder)).with_permission_rules(&rules);
    match policy.rule_signals(tool, &json!({ "command": line }).to_string()) {
        RuleSignals { deny: Some(_), .. } => "deny",
        RuleSignals { ask: Some(_), .. } => "ask",
        RuleSignals { allow: true, .. } => "allow",
        RuleSignals { .. } => "nothing",
    }
}

fn check(rule: &str, rows: &[(&str, &str)]) {
    check_all(&[rule], rows);
}

fn check_all(rules: &[&str], rows: &[(&str, &str)]) {
    let (_kept, folder) = project();
    let wrong: Vec<String> = rows
        .iter()
        .map(|(line, expected)| (line, expected, said(rules, line, &folder)))
        .filter(|(_, expected, found)| *expected != found)
        .map(|(line, expected, found)| format!("{rules:?} · {line:?}: {found}, not {expected}"))
        .collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_file_refused_for_reading_is_not_shown_by_a_command() {
    // Rows about `~`: no other test may move the home folder meanwhile.
    let _still = crate::test_env_lock();
    check(
        "Read(.env)=deny",
        &[
            ("cat .env", "deny"),
            ("head -n 5 ./.env", "deny"),
            ("cd conf && cat .env", "deny"),
            ("sudo cat conf/../.env", "deny"),
            ("sh -c 'cat .env'", "deny"),
            ("echo $(cat .env)", "deny"),
            ("cat < .env", "deny"),
            ("while read -r l; do echo \"$l\"; done < .env", "deny"),
            ("sh -c 'cat < .env'", "deny"),
            ("cat a.txt .env", "deny"),
            ("cat .e*", "deny"),
            ("cat */.e**", "deny"),
            ("cat {a.txt,.env}", "deny"),
            ("grep KEY .env", "deny"),
            ("grep -e KEY .env", "deny"),
            ("grep -eKEY .env", "deny"),
            ("sed -n 1,5p .env", "deny"),
            ("diff --from-file=.env a.txt", "deny"),
            ("cp .env b.txt", "deny"),
            ("ln -s .env b.txt", "deny"),
            ("wc -l .env", "deny"),
            ("perl -pe '' .env", "deny"),
            ("jq --slurpfile a .env . a.txt", "deny"),
            // The pattern is empty, or filled in when the line runs.
            ("grep '' .env", "deny"),
            ("grep \"$PAT\" .env", "deny"),
            ("sed '' .env", "deny"),
            // So is the folder, or it is the one the line runs in.
            ("cat \"$PWD/.env\"", "deny"),
            ("cat $(pwd)/.env", "deny"),
            ("echo \"$(<.env)\"", "deny"),
            ("x=$(< .env); echo \"$x\"", "deny"),
            // What is not read may not be changed either.
            ("rm .env", "deny"),
            ("echo x >> .env", "deny"),
            // The words name no file, or another one.
            ("echo .env >> .gitignore", "nothing"),
            ("grep .env a.txt", "nothing"),
            ("jq .env a.txt", "nothing"),
            ("jq -e .env a.txt", "nothing"),
            ("grep -rn foo . --exclude=.env", "nothing"),
            ("grep -A 3 .env a.txt", "nothing"),
            ("rg -g .env foo", "nothing"),
            ("rg --files-with-matches .env conf/secrets", "nothing"),
            ("rg --files .env", "deny"),
            ("rg -e '.*' a.txt", "nothing"),
            ("perl .env", "nothing"),
            ("perl tool.pl .env", "nothing"),
            ("grep foo --exclude-di .env a.txt", "nothing"),
            ("grep -- -e .env", "deny"),
            ("grep -eme .env", "deny"),
            ("grep -f .env a.txt", "deny"),
            ("git add .env", "nothing"),
            ("cat * */*", "nothing"),
            ("cat a.txt", "nothing"),
            ("cat .env.local", "nothing"),
        ],
    );
    check("Read(conf/secrets/**)=deny", &[("grep -r x conf/secrets", "deny"), ("(cd conf; ls); cat conf/secrets/key", "deny"), ("cd conf && cat secrets/key", "deny"), ("cd conf; cat secrets", "deny"), ("grep secrets a.txt", "nothing")]);
    check("Read(~/.ssh/**)=ask", &[("cat ~/.ssh/id", "ask"), ("cat $HOME/.ssh/id", "ask"), ("cat \"${HOME}/.ssh/id\"", "ask"), ("wc < $HOME/.ssh/id", "ask"), ("cat .ssh/id", "nothing")]);
}

#[test]
fn a_file_refused_for_changing_is_not_changed_by_a_command() {
    check(
        "Edit(conf/**)=deny",
        &[
            ("echo x > conf/a", "deny"),
            ("echo x >> conf/a", "deny"),
            ("make &> conf/log", "deny"),
            ("(echo x; echo y) > conf/a", "deny"),
            ("echo x | tee conf/a", "deny"),
            ("sed -i '' s/a/b/ conf/.env", "deny"),
            ("sed -i.bak -e s/a/b/ conf/.env", "deny"),
            ("cp a.txt conf", "deny"),
            ("cp a.txt conf/b.txt", "deny"),
            ("mv conf/.env b", "deny"),
            ("rm -r conf", "deny"),
            ("touch conf/a", "deny"),
            ("sed -Ei s/a/b/ conf/.env", "deny"),
            ("sed -i '' -e s/a/b/ conf/.env", "deny"),
            ("sed -i \"$S\" conf/.env", "deny"),
            ("gsed -i s/a/b/ conf/.env", "deny"),
            ("perl -pi -e s/a/b/ conf/.env", "deny"),
            ("perl -i.bak -pe s/a/b/ conf/.env", "deny"),
            ("yq -i '.a = 1' conf/.env", "deny"),
            ("sort -o conf/a a.txt", "deny"),
            ("cp -t conf a.txt", "deny"),
            ("echo x > \"$PWD/conf/a\"", "deny"),
            ("rm *", "nothing"),
            ("rm -rf *", "deny"),
            // Reading is not refused.
            ("cat conf/.env", "nothing"),
            ("sed s/a/b/ conf/.env", "nothing"),
            ("grep -i x conf/.env", "nothing"),
            ("cp conf/.env b", "nothing"),
            ("echo x > a.txt", "nothing"),
        ],
    );
    check("Edit(conf/a.txt)=deny", &[("cp a.txt conf", "deny"), ("mv x/a.txt conf/", "deny"), ("cp b.txt conf", "nothing")]);
    check("Write(a.txt)=deny", &[("echo x > a.txt", "deny"), ("cat a.txt", "nothing"), ("cp a.txt a.txt.bak", "nothing"), ("cp conf/.env a.txt", "deny")]);
    check("Edit(new/a.txt)=deny", &[("cp -t new a.txt", "deny"), ("cp a.txt new/", "deny"), ("cp b.txt a.txt new", "deny"), ("cp a.txt new", "nothing")]);
    check("Edit(//etc/**)=deny", &[("rm /etc/x", "deny"), ("rm /etc/$F", "deny"), ("rm -rf \"$TMPDIR/etc/x\"", "nothing")]);
}

/// A word that stands for several files is as many files, and each is refused or
/// allowed by the last rule that speaks of it.
#[test]
fn each_file_a_wildcard_meets_is_judged_by_itself() {
    let but_one = ["Bash=allow", "Read(**/.env)=deny", "Read(**/a.txt)=allow"];
    check_all(&but_one, &[("cat {.env,a.txt}", "deny"), ("cat .env* a*", "deny"), ("cat a*", "allow"), ("cat a.tx?", "allow")]);
    check_all(&["Bash=allow", "Read(**/a*)=deny", "Read(**/a.txt)=allow"], &[("cat a.tx?", "allow"), ("cat a.tx?x", "deny")]);
    let one_folder = ["Bash=allow", "Edit(**)=deny", "Edit(conf/**)=allow"];
    check_all(
        &one_folder,
        &[
            ("rm conf/*", "allow"),
            ("rm conf/.env a.txt", "deny"),
            ("cd conf && rm .env", "allow"),
            ("cd /tmp && rm conf/.env", "deny"),
            ("sed -i -e s/a/b/ conf/.env", "allow"),
            ("sed -i '' s/a/b/ conf/.env", "allow"),
            ("truncate -s 0 conf/.env", "allow"),
            ("cp a.txt conf", "allow"),
            ("make 2>&1 | tee /dev/null", "allow"),
            ("make > \"$LOG\"", "allow"),
        ],
    );
    check_all(&["Bash=allow", "Read(**)=deny", "Read(conf/**)=allow"], &[("head -n 5 conf/.env", "allow"), ("cut -d , -f 1 conf/.env", "allow"), ("sort -k 2 conf/.env", "allow")]);
}

/// A folder is read by a program that goes into it, not by one that says it is a
/// folder.
#[test]
fn a_folder_a_wildcard_meets_is_read_by_a_program_that_enters_it() {
    check(
        "Read(conf/**)=deny",
        &[("grep x *", "nothing"), ("cat *", "nothing"), ("grep -r x *", "deny"), ("rg x *", "deny"), ("cat conf/*/*", "deny"), ("grep x conf", "deny")],
    );
}

#[test]
fn a_cd_leads_to_the_folder_the_next_command_runs_in() {
    // Rows about `~`: no other test may move the home folder meanwhile.
    let _still = crate::test_env_lock();
    check(
        "Read(conf/secrets/**)=deny",
        &[
            ("cd /tmp && cat conf/secrets/key", "nothing"),
            ("cd conf; cd secrets; cat key", "deny"),
            ("cd conf && cd - && cat conf/secrets/key", "deny"),
            ("cd /tmp; cd \"$D\"; cat conf/secrets/key", "deny"),
            ("cd \"$(git rev-parse --show-toplevel)\" && cat conf/secrets/key", "deny"),
            ("(cd /tmp; ls); cat conf/secrets/key", "deny"),
            ("(cd /tmp; ls); (cd conf; cat secrets/key)", "deny"),
        ],
    );
    check("Read(~/.npmrc)=deny", &[("cd && cat .npmrc", "deny"), ("cd - && cat .npmrc", "nothing")]);
}

#[test]
fn a_powershell_line_names_files_too() {
    let (_kept, folder) = project();
    for (rule, line, expected) in [
        ("Read(.env)=deny", "Get-Content .env", "deny"),
        ("Read(.env)=deny", "Select-String KEY .env", "deny"),
        ("Read(.env)=deny", "Copy-Item .env x", "deny"),
        ("Read(.env)=deny", "Add-Content a.txt .env", "nothing"),
        ("Edit(a.txt)=deny", "echo x > a.txt", "deny"),
        ("Edit(a.txt)=deny", "echo x 2>>a.txt", "deny"),
        ("Edit(a.txt)=deny", "echo x | Out-File a.txt", "deny"),
        ("Edit(a.txt)=deny", "Set-Content -Value x -Path a.txt", "deny"),
        ("Edit(a.txt)=deny", "Move-Item b.txt a.txt", "deny"),
        ("Edit(a.txt)=deny", "del a.txt", "deny"),
        ("Edit(a.txt)=deny", "Get-Content a.txt", "nothing"),
    ] {
        assert_eq!(said_by("PowerShell", &[rule], line, &folder), expected, "{rule} · {line}");
    }
}

#[test]
fn a_rule_about_files_says_nothing_else_of_a_command() {
    let (_kept, folder) = project();
    for (rules, line, expected) in [
        // It allows none, and one about a whole tool is about the tool.
        (&["Read(**)=allow"][..], "cat a.txt", "nothing"),
        (&["Edit=deny", "Edit(b.txt)=deny"], "rm a.txt", "nothing"),
        (&["Read=deny", "Read(b.txt)=deny"], "cat a.txt", "nothing"),
        // The last rule that knows the command or the file decides.
        (&["Read(.env)=deny", "Bash(cat *)=allow"], "cat .env", "allow"),
        (&["Bash(cat *)=allow", "Read(.env)=deny"], "cat .env", "deny"),
        (&["Bash(cat *)=allow", "Read(.env)=deny"], "cat a.txt", "allow"),
        // Each file is judged by itself.
        (&["Bash=allow", "Read(.env)=deny", "Read(a.txt)=allow"], "cat a.txt .env", "deny"),
    ] {
        assert_eq!(said(rules, line, &folder), expected, "{rules:?} · {line}");
    }
}

/// The refusal names the file, so that the model knows what was refused.
#[test]
fn a_refusal_names_the_file() {
    let (_kept, folder) = project();
    let rules = RuntimePermissionRuleConfig::new(Vec::new(), vec!["Read(.env)".to_string()], Vec::new());
    let policy = PermissionPolicy::in_folder(PermissionMode::DangerFullAccess, Some(&folder)).with_permission_rules(&rules);
    for line in ["cat a.txt .env", "cat a* .e*"] {
        let reason = policy.deny_reason("Bash", &json!({ "command": line }).to_string()).expect("refused");
        assert!(reason.contains("Bash on .env has been denied by rule 'Read(.env)'"), "{line}: {reason}");
    }
}
