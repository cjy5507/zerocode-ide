use std::path::{Path, PathBuf};

use core_types::paths::{user_home, without_verbatim_prefix};
use serde_json::{json, Value};

use super::super::{PermissionMode, PermissionPolicy, RuleSignals};
use crate::config::RuntimePermissionRuleConfig;

/// Whether a file is found by any case of its letters.
const CASELESS: bool = cfg!(any(target_os = "macos", windows));

/// The ordered `rules` for tools that read a path from `folder`.
fn under(rules: &[&str], folder: &Path) -> PermissionPolicy {
    let rules = RuntimePermissionRuleConfig::default().with_rules(rules.iter().map(|rule| (*rule).to_string()).collect());
    PermissionPolicy::in_folder(PermissionMode::DangerFullAccess, Some(folder)).with_permission_rules(&rules)
}

/// The same for one rule in the list of its action.
fn listed(rule: &str, folder: &Path) -> PermissionPolicy {
    let (rule, action) = rule.rsplit_once('=').expect("rule=action");
    let list = |name: &str| if name == action { vec![rule.to_string()] } else { Vec::new() };
    let rules = RuntimePermissionRuleConfig::new(list("allow"), list("deny"), list("ask"));
    PermissionPolicy::in_folder(PermissionMode::DangerFullAccess, Some(folder)).with_permission_rules(&rules)
}

/// What a policy's rules say of a call, in a word.
fn said(policy: &PermissionPolicy, tool: &str, input: &Value) -> &'static str {
    match policy.rule_signals(tool, &input.to_string()) {
        RuleSignals { deny: Some(_), .. } => "deny",
        RuleSignals { ask: Some(_), .. } => "ask",
        RuleSignals { allow: true, .. } => "allow",
        RuleSignals { .. } => "nothing",
    }
}

fn of_edit(policy: &PermissionPolicy, path: &str) -> &'static str {
    said(policy, "Edit", &json!({ "file_path": path }))
}

/// A folder to work in, and what keeps it on the disk.
fn project() -> (tempfile::TempDir, PathBuf) {
    let kept = tempfile::tempdir().expect("a temporary folder");
    let folder = kept.path().canonicalize().expect("its real path").join("proj");
    std::fs::create_dir(&folder).expect("the project");
    (kept, folder)
}

/// The forms a rule may have: a refusal is read as widely as it may have been
/// meant, an allow as it stands.
#[test]
fn the_forms_of_a_rule_about_files() {
    // `~` is the home folder, which other tests move.
    let _still = crate::test_env_lock();
    let (_kept, folder) = project();
    let home = user_home().map(|home| home.join("notes/a.md").to_string_lossy().into_owned());
    // Rule, path, whether it is refused, whether it is allowed.
    let rows = [
        // A name alone: in every folder below for a refusal, in this one for an allow.
        (".env", ".env", true, true),
        (".env", "src/.env", true, false),
        (".env", "../.env", false, false),
        (".env", ".env.local", false, false),
        ("./.env", ".env", true, true),
        ("./.env", "src/.env", false, false),
        // A folder is all it holds for a refusal. An allow has to say so.
        ("secrets", "secrets/a/b", true, false),
        ("secrets/", "src/secrets/a", true, false),
        ("secrets/**", "secrets/a/b", true, true),
        ("secrets/**", "src/secrets/a", true, false),
        ("src/secrets", "src/secrets/a", true, false),
        ("src/secrets", "other/src/secrets/a", false, false),
        (".", "src/a.rs", true, false),
        ("./**", "src/a.rs", true, true),
        ("./**", "../a.rs", false, false),
        // `/src` is the folder's own for Claude Code, and the disk's as it stands.
        ("/src/**", "src/a.rs", true, false),
        ("/src/**", "/src/a.rs", true, true),
        ("/src/**", "deep/src/a.rs", false, false),
        // Above the folder, and not back into it.
        ("../**", "../a.rs", true, true),
        ("../**", "../other/a.rs", true, true),
        ("../**", "a.rs", false, false),
        ("../**", "../../a.rs", false, false),
        ("../other/*", "../other/a.rs", true, true),
        // A wildcard first: everywhere for a refusal, in the folder for an allow.
        ("*.md", "docs/a.md", true, true),
        ("*.md", "../a.md", true, false),
        ("*.md", "/etc/a.md", true, false),
        ("**/.env", ".env", true, true),
        ("**/.env", "/etc/.env", true, false),
        ("**", "../a.rs", true, false),
        // The rest of the grammar.
        ("src/*", "src/deep/a.rs", true, true),
        ("src/[ab].rs", "src/b.rs", true, true),
        ("src/a:*", "src/ab.rs", true, true),
        ("src/a:*", "src/b.rs", false, false),
        ("src/../.env", ".env", true, true),
        (":*", "/etc/a.rs", true, true),
        ("*", "/etc/a.rs", true, true),
        // A folder that is not there has the case it is written in.
        (".ENV", ".env", CASELESS, false),
        ("SRC/**", "src/a.rs", CASELESS, false),
        ("~/notes/**", home.as_deref().unwrap_or("nowhere"), home.is_some(), home.is_some()),
        ("~/notes/**", "~/notes/a.md", false, false),
    ];
    for (rule, path, refused, allowed) in rows {
        for (action, holds) in [("deny", refused), ("ask", refused), ("allow", allowed)] {
            let rule = format!("Edit({rule})={action}");
            let expected = if holds { action } else { "nothing" };
            assert_eq!(of_edit(&under(&[&rule], &folder), path), expected, "{rule} on {path}");
            assert_eq!(of_edit(&listed(&rule, &folder), path), expected, "{rule}, listed, on {path}");
        }
    }
    if cfg!(unix) {
        // `//src` is the disk's for Claude Code as well.
        let disks = under(&["Edit(//src/**)=deny"], &folder);
        assert_eq!((of_edit(&disks, "/src/a.rs"), of_edit(&disks, "src/a.rs")), ("deny", "nothing"));
    }
}

/// The names of the folders above the project say nothing about the files in it.
#[cfg(unix)]
#[test]
fn the_way_to_the_folder_meets_no_rule() {
    let folder = Path::new("/work/.trees/secret");
    for (rule, path, expected) in [
        ("**/.*/**", "a.rs", "nothing"),
        ("**/.*/**", ".git/config", "deny"),
        ("**/.*/**", "/other/.git/config", "deny"),
        ("*secret*", "a.rs", "nothing"),
        ("*secret*", "src/secret.rs", "deny"),
        ("**/secret/**", "a.rs", "nothing"),
        ("secret/**", "a.rs", "nothing"),
        ("/work/**", "a.rs", "deny"),
        ("**/*.rs", "a.rs", "deny"),
    ] {
        assert_eq!(of_edit(&under(&[&format!("Edit({rule})=deny")], folder), path), expected, "{rule} on {path}");
    }
}

/// A search reads the place it looks in: where its path and its file pattern
/// start, never what it looks for.
#[test]
fn a_search_is_met_by_the_place_it_looks_in() {
    let (_kept, folder) = project();
    let whole = folder.join("secrets").to_string_lossy().into_owned();
    let policy = under(&["Read(secrets/**)=deny"], &folder);
    for (tool, input, expected) in [
        ("Grep", json!({ "pattern": "x", "path": "secrets" }), "deny"),
        ("Grep", json!({ "pattern": "x", "path": "./src/../secrets/" }), "deny"),
        ("Grep", json!({ "pattern": "x", "path": whole }), "deny"),
        ("Grep", json!({ "pattern": "x", "path": "src/secrets/deep" }), "deny"),
        ("Grep", json!({ "pattern": "x", "glob": "secrets/*.txt" }), "deny"),
        ("Glob", json!({ "pattern": "secrets/**" }), "deny"),
        ("Glob", json!({ "pattern": "{src,secrets}/*" }), "deny"),
        ("Glob", json!({ "pattern": "**/*" }), "nothing"),
        ("Grep", json!({ "pattern": "secrets/" }), "nothing"),
        ("Grep", json!({ "pattern": "secrets", "path": "src" }), "nothing"),
    ] {
        assert_eq!(said(&policy, tool, &input), expected, "{tool} {input}");
    }
}

/// A search passes over each file it would be refused to look in by itself. A file the
/// person wants to be asked about is passed over as well, until they were asked.
#[test]
fn a_search_leaves_out_what_may_not_be_read() {
    let (_kept, folder) = project();
    let (whole, one) = (json!({ "pattern": "TOKEN" }), json!({ "pattern": "TOKEN", "path": ".env" }));
    for (rules, search, left_out) in [
        (&["Read(.env)=deny"][..], &whole, true),
        (&["Read(.env)=ask"], &whole, true),
        (&["Read(.env)=ask"], &one, false),
        (&["Read(.env)=deny", "Grep=allow"], &whole, false),
        (&["Edit(.env)=deny"], &whole, false),
        (&[], &whole, false),
    ] {
        let policy = under(rules, &folder);
        let is_left_out = policy.left_out_of("Grep", &search.to_string());
        assert_eq!(is_left_out(&folder.join("sub/.env")), left_out, "{rules:?} {search}");
        assert!(!is_left_out(&folder.join("a.rs")), "{rules:?} {search}");
    }
}

/// A file the person refuses to have read is changed by no tool. A bare `Read`
/// takes the reading tools away and says nothing about a change.
#[test]
fn a_file_refused_for_reading_is_not_changed_either() {
    let (_kept, folder) = project();
    let patch = |operation: &str| ("apply_patch", json!({ "input": format!("*** Begin Patch\n{operation}\n*** End Patch") }));
    let changes = [
        ("Edit", json!({ "file_path": "src/../.env", "old_string": "a", "new_string": "b" })),
        ("Write", json!({ "file_path": ".env", "content": "a" })),
        ("MultiEdit", json!({ "file_path": ".env", "edits": [] })),
        ("NotebookEdit", json!({ "notebook_path": ".env", "new_source": "a" })),
        patch("*** Add File: .env\n+a"),
        patch("*** Update File: .env\n@@\n-a\n+b"),
        patch("*** Delete File: .env"),
        patch("*** Update File: a.rs\n*** Move to: .env\n@@\n-a\n+b"),
    ];
    for (tool, input) in &changes {
        for (rules, expected) in [
            (&["Read(.env)=deny"][..], "deny"),
            (&["Read(.env)=ask"], "ask"),
            (&["Read(.env)=allow"], "nothing"),
            (&["Read=deny"], "nothing"),
            (&["Read(other)=deny"], "nothing"),
            // The last word about the file, by the nearest name for what is done.
            (&["Read(.env)=deny", "Read(.env)=allow"], "nothing"),
            (&["Read(.env)=deny", "Edit(.env)=ask"], "ask"),
            (&["Edit(.env)=ask", "Read(.env)=deny"], "deny"),
        ] {
            assert_eq!(said(&under(rules, &folder), tool, input), expected, "{rules:?} on {tool} {input}");
        }
    }
    let read = json!({ "file_path": ".env" });
    assert_eq!(said(&under(&["Edit(.env)=deny"], &folder), "Read", &read), "nothing", "what may not be changed may be read");
}

/// "Always allow" for a file holds however a later call spells it, and for no
/// other. It is saved as the call had it.
#[test]
fn an_always_allow_of_a_file_holds_by_every_way_to_it() {
    let (_kept, folder) = project();
    let mut policy = PermissionPolicy::in_folder(PermissionMode::DangerFullAccess, Some(&folder));
    policy.grant_always("Edit", &json!({ "file_path": "src/../a.rs" }).to_string());
    assert_eq!(policy.take_newly_granted(), ["Edit(src/../a.rs)"]);
    let whole = folder.join("a.rs").to_string_lossy().into_owned();
    for (path, expected) in [("a.rs", "allow"), (whole.as_str(), "allow"), ("b.rs", "nothing"), ("src/a.rs", "nothing")] {
        assert_eq!(of_edit(&policy, path), expected, "{path}");
    }
}

/// Where the tools are given no folder they read from the one the process stands
/// in, and so do the rules.
#[test]
fn without_a_folder_a_path_is_read_from_where_the_process_stands() {
    let _still = crate::test_env_lock();
    let here = std::env::current_dir().expect("a folder").join("a.rs").to_string_lossy().into_owned();
    let rules = RuntimePermissionRuleConfig::default().with_rules(vec!["Edit(./a.rs)=deny".to_string()]);
    let policy = PermissionPolicy::new(PermissionMode::DangerFullAccess).with_permission_rules(&rules);
    assert_eq!((of_edit(&policy, "a.rs"), of_edit(&policy, &here)), ("deny", "deny"));
}

/// A folder the person added is worked in like the first, so what is refused in
/// the one is refused in the other. What is allowed is not.
#[test]
fn a_refusal_holds_in_an_added_folder() {
    let (kept, folder) = project();
    let added = kept.path().canonicalize().expect("its real path").join("added");
    let file = |path: &str| added.join(path).to_string_lossy().into_owned();
    let rules = [("Edit(.env)", ".env"), ("Edit(.env)", "deep/.env"), ("Edit(src/**)", "src/a.rs"), ("Edit(./a.rs)", "a.rs")];
    let _still = crate::test_env_lock();
    for (roots, expected) in [(vec![added.clone()], "deny"), (Vec::new(), "nothing")] {
        crate::file_ops::set_additional_workspace_roots(roots);
        let found = rules.map(|(rule, path)| {
            let on = |action: &str| of_edit(&under(&[&format!("{rule}={action}")], &folder), &file(path));
            (on("deny"), on("allow"))
        });
        crate::file_ops::set_additional_workspace_roots(Vec::new());
        assert_eq!(found, [(expected, "nothing"); 4]);
    }
}

/// An agent may work in a worktree of the project. To the rules of its session a file
/// in there is the project's own, and the names of the folders the worktree lies in say
/// nothing about it. The session may stand below the top of the project.
#[test]
fn the_rules_of_a_session_take_a_worktree_for_the_project() {
    let (kept, project) = project();
    let folder = project.join("app");
    let copy = kept.path().canonicalize().expect("its real path").join(".trees/secret/copy");
    let record = project.join(".git/worktrees/copy");
    for path in [&folder, &copy, &record] {
        std::fs::create_dir_all(path).expect("a folder");
    }
    std::fs::write(record.join("commondir"), "../..\n").expect("the way to the repository");
    std::fs::write(copy.join(".git"), format!("gitdir: {}\n", record.display())).expect("the way to the record");
    let whole = |folder: &Path, path: &str| folder.join(path).to_string_lossy().into_owned();
    let rules = |rule: &str, action: &str| RuntimePermissionRuleConfig::default().with_rules(vec![format!("Edit({rule})={action}")]);
    let agent_in = |own: &Path, folder: &Path, rules| {
        PermissionPolicy::in_folder(PermissionMode::DangerFullAccess, Some(own)).with_rules_above(&[(folder.to_path_buf(), rules)])
    };
    let in_copy = |rule: &str, action: &str| agent_in(&copy, &folder, rules(rule, action));
    // A person writes no `\\?\`, and a rule reads it as an escape.
    let absolute = whole(&without_verbatim_prefix(&folder), "secrets/**");
    for (rule, path, held) in [
        (".env", "app/src/.env", true),
        ("./secrets/**", "app/secrets/a", true),
        ("./secrets/**", "app/src/a.rs", false),
        ("./secrets/**", "secrets/a", false),
        (&absolute, "app/secrets/a", true),
        (&absolute, "app/src/a.rs", false),
        ("*.md", "app/docs/a.md", true),
        ("**/.*/**", "app/.git/config", true),
        ("**/.*/**", "app/src/a.rs", false),
        ("*secret*", "app/src/a.rs", false),
        ("../docs/**", "docs/a", true),
        ("../docs/**", "app/docs/a", false),
    ] {
        for call in [path.to_string(), whole(&copy, path), whole(&project, path)] {
            for (action, said) in [("deny", if held { "deny" } else { "nothing" }), ("ask", if held { "ask" } else { "nothing" }), ("allow", "nothing")] {
                assert_eq!(of_edit(&in_copy(rule, action), &call), said, "{rule}={action} on {call}");
            }
        }
    }
    // An agent in the session's own folder is refused what the session is: to both the
    // worktree is a folder beside the project.
    for (rule, said) in [("./secrets/**", "nothing"), ("*secret*", "deny"), ("**/.*/**", "deny")] {
        let session = PermissionPolicy::in_folder(PermissionMode::DangerFullAccess, Some(&folder)).with_permission_rules(&rules(rule, "deny"));
        for policy in [session, agent_in(&folder, &folder, rules(rule, "deny"))] {
            assert_eq!(of_edit(&policy, &whole(&copy, "app/secrets/a")), said, "{rule}");
        }
    }
    // An agent of the one in the worktree works in the project again.
    let back = agent_in(&project, &copy, rules("./secrets/**", "deny"));
    assert_eq!(of_edit(&back, "secrets/a"), "deny");
    assert_eq!(of_edit(&back, "src/a.rs"), "nothing");
    // A file elsewhere is what it is, in another repository too.
    let other = kept.path().canonicalize().expect("its real path").join("other");
    std::fs::create_dir_all(other.join(".git")).expect("another repository");
    for (rule, path, said) in [("./secrets/**", "app/secrets/a", "nothing"), ("../../other/**", "secrets/a", "deny"), ("*.md", "a.md", "deny")] {
        let call = whole(&other, path);
        assert_eq!(of_edit(&in_copy(rule, "deny"), &call), said, "{rule} on {call}");
    }
    #[cfg(unix)]
    {
        let (secrets, door) = (folder.join("secrets"), kept.path().canonicalize().expect("its real path").join("door"));
        std::fs::create_dir(&secrets).expect("a folder of the project");
        for (link, to) in [(copy.join("out"), &secrets), (door.clone(), &copy), (folder.join("way"), &secrets)] {
            std::os::unix::fs::symlink(to, link).expect("link");
        }
        let door = whole(&door, "app/src/a.rs");
        for (rule, call, said) in [
            ("./secrets/**", "out/a", "deny"),
            ("../out/**", "out/a", "deny"),
            ("./src/**", "out/a", "nothing"),
            // A link of the project, which the worktree does not have.
            ("./way/**", "app/secrets/a", "deny"),
            ("./src/**", &door, "deny"),
            ("*door*", &door, "nothing"),
        ] {
            assert_eq!(of_edit(&in_copy(rule, "deny"), call), said, "{rule} on {call}");
        }
    }
}

/// A project and a folder outside it, with links from one to the other. Unix
/// only: elsewhere a link wants rights a test has no claim to.
#[cfg(unix)]
struct Ground {
    base: PathBuf,
    _kept: tempfile::TempDir,
}

#[cfg(unix)]
impl Ground {
    fn laid() -> Self {
        let kept = tempfile::tempdir().expect("a temporary folder");
        let base = kept.path().canonicalize().expect("its real path");
        for file in ["proj/.env", "proj/src/a.rs", "proj/src/deep/.env", "outside/.env", "outside/src/a.rs"] {
            let file = base.join(file);
            std::fs::create_dir_all(file.parent().expect("a folder")).expect("make it");
            std::fs::write(file, "x").expect("write");
        }
        for (link, to) in [
            ("door", "proj"),
            ("proj/linked", "../outside"),
            ("proj/alias", ".env"),
            ("proj/src/out", "../../outside"),
            ("outside/back", "../proj/src"),
        ] {
            std::os::unix::fs::symlink(to, base.join(link)).expect("link");
        }
        Self { base, _kept: kept }
    }

    fn proj(&self) -> PathBuf {
        self.base.join("proj")
    }

    /// Ways to write the path of every file, and of two that are not there yet.
    fn spellings(&self) -> Vec<String> {
        let base = self.base.to_str().expect("text");
        let ways = [
            "./", "src/../", "src/deep/../../", "alias/../", "none/../", "linked/", "src/out/", "../outside/", "../door/", "linked/back/../",
            "{base}/proj/", "{base}/door/", "{base}/proj/src/./../", "{base}/outside/", "{base}/door/linked/", "{base}/outside/back/../",
        ];
        let files = [".env", "src/a.rs", "src//deep/.env", "alias", "back/a.rs", "src/new.rs", "new/b.rs"];
        ways.iter().flat_map(|way| files.iter().map(move |file| format!("{}{file}", way.replace("{base}", base)))).collect()
    }
}

/// Where a path leads, step by step as a system walks it, only that a step to
/// what is not there can be taken back; and the way as written. It is written on
/// its own: what the rules find is measured against it.
#[cfg(unix)]
fn leads_to(folder: &Path, path: &str) -> (PathBuf, PathBuf) {
    use std::path::Component;

    let (mut real, mut written) = (PathBuf::from("/"), PathBuf::from("/"));
    for step in folder.join(path).components() {
        match step {
            Component::ParentDir => {
                real.pop();
                written.pop();
            }
            Component::Normal(name) => {
                real.push(name);
                real = real.canonicalize().unwrap_or(real);
                written.push(name);
            }
            _ => {}
        }
    }
    (real, written)
}

/// A rule that spells a file one way is met by every way to spell it, and by no
/// other file. An allow goes by where the file really is.
#[test]
#[cfg(unix)]
fn a_rule_about_a_file_knows_it_by_every_way_to_it() {
    let ground = Ground::laid();
    let proj = ground.proj();
    let spelled: Vec<_> = ground.spellings().into_iter().map(|path| (leads_to(&proj, &path), path)).collect();
    for ((real_rule, written_rule), rule) in &spelled {
        let refusal = under(&[&format!("Edit({rule})=deny")], &proj);
        let allow = under(&[&format!("Edit({rule})=allow")], &proj);
        for ((real, written), call) in &spelled {
            let one = [real, written].iter().any(|place| *place == real_rule || *place == written_rule);
            assert_eq!(of_edit(&refusal, call), if one { "deny" } else { "nothing" }, "{rule} refused, on {call}");
            assert_eq!(of_edit(&allow, call), if real == real_rule { "allow" } else { "nothing" }, "{rule} allowed, on {call}");
        }
    }
}

/// "Always allow" for a link holds for the file behind it.
#[test]
#[cfg(unix)]
fn an_always_allow_of_a_link_holds_for_its_file() {
    let ground = Ground::laid();
    let mut policy = PermissionPolicy::in_folder(PermissionMode::DangerFullAccess, Some(&ground.proj()));
    policy.grant_always("Edit", &json!({ "file_path": "alias" }).to_string());
    for (path, expected) in [("alias", "allow"), (".env", "allow"), ("src/a.rs", "nothing")] {
        assert_eq!(of_edit(&policy, path), expected, "{path}");
    }
}

/// A rule about all that a folder holds is met by every way into it, and a
/// refusal by every way through it as well.
#[test]
#[cfg(unix)]
fn a_rule_about_a_folder_knows_every_way_into_it() {
    let ground = Ground::laid();
    let proj = ground.proj();
    let base = ground.base.to_str().expect("text");
    let spelled: Vec<_> = ground.spellings().into_iter().map(|path| (leads_to(&proj, &path), path)).collect();
    for folder in ["./src", "./linked", "linked/src", "../outside", "../door/src", "{base}/proj/src", "{base}/outside", "{base}/door", "./src/out", ".", "{base}"] {
        let folder = folder.replace("{base}", base);
        let (real_folder, written_folder) = leads_to(&proj, &folder);
        let refusal = under(&[&format!("Edit({folder}/**)=deny")], &proj);
        let allow = under(&[&format!("Edit({folder}/**)=allow")], &proj);
        for ((real, written), call) in &spelled {
            let through = [real, written].iter().any(|place| place.starts_with(&real_folder) || place.starts_with(&written_folder));
            assert_eq!(of_edit(&refusal, call), if through { "deny" } else { "nothing" }, "{folder} refused, on {call}");
            let lies_in = real.starts_with(&real_folder);
            assert_eq!(of_edit(&allow, call), if lies_in { "allow" } else { "nothing" }, "{folder} allowed, on {call}");
        }
    }
}
