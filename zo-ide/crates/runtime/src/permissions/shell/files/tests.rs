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
    let rules = RuntimePermissionRuleConfig::default().with_rules(rules.iter().map(|rule| (*rule).to_string()).collect());
    let policy = PermissionPolicy::in_folder(PermissionMode::DangerFullAccess, Some(folder)).with_permission_rules(&rules);
    match policy.rule_signals("Bash", &json!({ "command": line }).to_string()) {
        RuleSignals { deny: Some(_), .. } => "deny",
        RuleSignals { ask: Some(_), .. } => "ask",
        RuleSignals { allow: true, .. } => "allow",
        RuleSignals { .. } => "nothing",
    }
}

fn check(rule: &str, rows: &[(&str, &str)]) {
    let (_kept, folder) = project();
    let wrong: Vec<String> = rows
        .iter()
        .map(|(line, expected)| (line, expected, said(&[rule], line, &folder)))
        .filter(|(_, expected, found)| *expected != found)
        .map(|(line, expected, found)| format!("{rule} · {line:?}: {found}, not {expected}"))
        .collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_file_refused_for_reading_is_not_shown_by_a_command() {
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
            // What is not read may not be changed either.
            ("rm .env", "deny"),
            ("echo x >> .env", "deny"),
            // The words name no file, or another one.
            ("echo .env >> .gitignore", "nothing"),
            ("grep .env a.txt", "nothing"),
            ("jq .env a.txt", "nothing"),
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
            // Reading is not refused.
            ("cat conf/.env", "nothing"),
            ("sed s/a/b/ conf/.env", "nothing"),
            ("grep -i x conf/.env", "nothing"),
            ("cp conf/.env b", "nothing"),
            ("echo x > a.txt", "nothing"),
        ],
    );
    check("Edit(conf/a.txt)=deny", &[("cp a.txt conf", "deny"), ("mv x/a.txt conf/", "deny"), ("cp b.txt conf", "nothing")]);
    check("Write(a.txt)=deny", &[("echo x > a.txt", "deny"), ("cat a.txt", "nothing")]);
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
    let reason = policy.deny_reason("Bash", &json!({ "command": "cat a.txt .env" }).to_string()).expect("refused");
    assert!(reason.contains("Bash on .env has been denied by rule 'Read(.env)'"), "{reason}");
}
