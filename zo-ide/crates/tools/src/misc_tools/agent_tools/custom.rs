//! File-based custom sub-agent definitions.
//!
//! Mirrors Claude Code's agent format so users can define new harnesses
//! WITHOUT recompiling zo: drop a Markdown file at
//! `.zo/agents/<name>.md` with YAML-ish frontmatter and a body:
//!
//! ```text
//! ---
//! name: debug-agent
//! description: Reproduce and root-cause runtime crashes
//! tools: bash, read_file, grep_search, edit_file
//! model: opus
//! permissionMode: read-only
//! permission: bash(git *)=allow, bash(rm *)=deny
//! ---
//!
//! You are a debugging specialist. Reproduce the failure first, then ...
//! ```
//!
//! The frontmatter fields are all optional; the body becomes the agent's
//! system-prompt addition. Built-in types (`Explore`, `Plan`, ...) always
//! take precedence and can never be shadowed by a file, so the static tool
//! allowlists stay stable.
//!
//! `tools` is a list on its own line, or YAML's list of `- name` lines below
//! it, in zo's names or the ones a model is shown (`Read` is `read_file`).
//! Without the field the agent gets the general-purpose set. A list that names
//! no tool gives it none.
//!
//! A skill may bring a helper of its own: `<name>.agent.md` beside its
//! `SKILL.md`, in the same format, looked for after the `agents` folders. It
//! does a part of the skill's work, so it runs inside zo: never a ledger
//! worker, and in a pane only where the person asked for panes.
//!
//! ## Per-agent permissions (optional)
//!
//! `permissionMode` sets the agent's coarse permission floor — one of
//! `read-only`, `workspace-write`, or `danger-full-access`. Omitted, it stays
//! `danger-full-access`, identical to the historical behavior.
//!
//! `permission` is a comma-separated list of `<rule>=<allow|deny|ask>` tokens,
//! reusing the exact rule grammar from `settings.json` (so `bash(git *)`,
//! `edit_file(*.env)`, `read_file` all work). Use zo's *canonical* tool
//! names (`edit_file`, `write_file`, `bash`, `read_file`, `grep_search`, ...);
//! a mistyped name compiles into a rule that never fires. Evaluation semantics:
//!
//! - **deny beats ask beats allow** (deny is checked first).
//! - **first match wins** *within* a category — note this differs from
//!   `OpenCode`'s last-match-wins ordering.
//! - **`ask` resolves to deny** here: a spawned sub-agent runs headless with no
//!   prompter, so a rule that would prompt instead blocks.
//!
//! Both fields fail *closed*: a `permission`/`permissionMode` that is present
//! but unreadable (e.g. an indented YAML block the flat parser can't see, or an
//! unknown decision/mode keyword) rejects the whole definition, and an agent
//! whose definition cannot be read is not started ([`unreadable_definition`]).
//!
//! `tools` and the two fields here hold on every road an agent is started by. A
//! ledger worker is a program of its own and cannot be held to them, so such an
//! agent is not made one.

use std::path::{Component, Path, PathBuf};

use runtime::{PermissionMode, RuntimePermissionRuleConfig};

/// A custom sub-agent harness parsed from a definition file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CustomAgent {
    pub name: String,
    pub description: String,
    /// Explicit tool allowlist, empty when the field names no tool. `None`
    /// means "inherit the general-purpose default set" so a definition can be
    /// body-only.
    pub tools: Option<Vec<String>>,
    pub model: Option<String>,
    /// Markdown body appended to the base system prompt.
    pub system_prompt: String,
    /// Optional allow/deny/ask permission rules, reusing the settings.json
    /// rule grammar. `None` (the default) keeps the policy rule-free, so the
    /// spawned sub-agent's enforcer behaves exactly as before this field.
    pub permission: Option<RuntimePermissionRuleConfig>,
    /// Optional coarse permission mode for the spawned sub-agent. `None`
    /// (the default) keeps `DangerFullAccess` — byte-identical to today.
    pub permission_mode: Option<PermissionMode>,
    /// Whether the definition sits in a folder of the person's own
    /// ([`persons_definitions_folder`]). A workspace's `.zo/agents` is the
    /// repository's, and its `model:` is not the person's selection (152).
    pub persons: bool,
    /// Whether a skill brings the definition: `<name>.agent.md` beside its
    /// `SKILL.md`.
    pub of_a_skill: bool,
}

/// Built-in subagent types that a file definition must never shadow.
pub(crate) const BUILTIN_SUBAGENT_TYPES: &[&str] = &[
    "general-purpose",
    "Explore",
    "Plan",
    "Verification",
    "deep-research",
    "code-reviewer",
    "debugger",
    "data-analyst",
    "refactor",
    "zo-guide",
    "statusline-setup",
];

fn is_builtin(name: &str) -> bool {
    BUILTIN_SUBAGENT_TYPES.contains(&name)
}

/// Directories searched (in order) for `<name>.md` agent definitions.
///
/// `ZO_AGENT_DEFS_DIR` overrides the search entirely (used by tests so
/// they never depend on the process cwd). Otherwise we walk the cwd and a
/// bounded number of ancestors, checking `.zo/agents`, then the Zo user-global
/// homes.
fn agent_def_dirs() -> Vec<PathBuf> {
    if let Ok(dir) = std::env::var("ZO_AGENT_DEFS_DIR") {
        if !dir.trim().is_empty() {
            return vec![PathBuf::from(dir)];
        }
    }

    let mut dirs = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        for ancestor in cwd.ancestors().take(8) {
            dirs.push(ancestor.join(".zo").join("agents"));
        }
    }
    for root in runtime::zo_global_config_roots() {
        dirs.push(root.join("agents"));
    }
    dirs
}

/// The folders of the skills a session here can use, for the helpers they
/// bring. None while `ZO_AGENT_DEFS_DIR` names the one folder to read.
fn skill_dirs() -> Vec<PathBuf> {
    if std::env::var("ZO_AGENT_DEFS_DIR").is_ok_and(|dir| !dir.trim().is_empty()) {
        return Vec::new();
    }
    let Ok(cwd) = std::env::current_dir() else {
        return Vec::new();
    };
    runtime::SkillCatalog::discover(&cwd)
        .candidates()
        .iter()
        .filter_map(|skill| skill.skill_md.parent().map(Path::to_path_buf))
        .collect()
}

/// Load the custom agent named `name`, or `None` for built-in / missing /
/// unparseable definitions.
pub(crate) fn load_custom_agent(name: &str) -> Option<CustomAgent> {
    find_definition(name)?.ok()
}

/// The file that defines the agent a launch names but cannot be read, where no
/// other definition of that name can. Started all the same, the agent would have
/// every tool and none of the limits the file was written to set.
pub(crate) fn unreadable_definition(subagent_type: Option<&str>) -> Option<PathBuf> {
    find_definition(subagent_type?.trim())?.err()
}

/// The first definition of `name` that reads as an agent, else the path of the
/// first that does not.
fn find_definition(name: &str) -> Option<Result<CustomAgent, PathBuf>> {
    let name = safe_agent_name(name)?;
    if is_builtin(name) {
        return None;
    }
    let agents = agent_def_dirs().into_iter().map(|dir| (dir, format!("{name}.md"), false));
    let skills = skill_dirs().into_iter().map(|dir| (dir, format!("{name}.agent.md"), true));
    let mut unreadable = None;
    for (dir, file, of_a_skill) in agents.chain(skills) {
        let Ok(dir) = std::fs::canonicalize(&dir) else {
            continue;
        };
        let named = dir.join(file);
        if std::fs::symlink_metadata(&named).is_err() {
            continue;
        }
        let agent = std::fs::canonicalize(&named)
            .ok()
            .filter(|path| path.starts_with(&dir))
            .and_then(|path| std::fs::read_to_string(path).ok())
            .and_then(|contents| parse_custom_agent(name, &contents));
        let Some(mut agent) = agent else {
            unreadable.get_or_insert(named);
            continue;
        };
        agent.persons = persons_definitions_folder(
            &dir,
            std::env::var_os("ZO_AGENT_DEFS_DIR").as_deref(),
            &runtime::zo_global_config_roots(),
        );
        agent.of_a_skill = of_a_skill;
        return Some(Ok(agent));
    }
    unreadable.map(Err)
}

/// Whether the definition folder `dir` (canonical) is one of the person's
/// own: the folder `ZO_AGENT_DEFS_DIR` names — the only one read while it is
/// set — or `agents` under one of their zo config homes. Every other folder
/// is a `.zo/agents` a workspace or one of its ancestors holds: the
/// repository's, committed with it.
pub(crate) fn persons_definitions_folder(
    dir: &Path,
    named: Option<&std::ffi::OsStr>,
    config_roots: &[PathBuf],
) -> bool {
    if named.is_some_and(|named| !named.to_string_lossy().trim().is_empty()) {
        return true;
    }
    config_roots
        .iter()
        .any(|root| std::fs::canonicalize(root.join("agents")).is_ok_and(|own| own == dir))
}

fn safe_agent_name(name: &str) -> Option<&str> {
    let name = name.trim();
    if name.is_empty() || name.contains('/') || name.contains('\\') {
        return None;
    }
    let mut components = Path::new(name).components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(component)), None) if component == name => Some(name),
        _ => None,
    }
}

/// Parse a definition file into a [`CustomAgent`]. `name_hint` is the file
/// stem, used when the frontmatter omits an explicit `name`.
pub(crate) fn parse_custom_agent(name_hint: &str, contents: &str) -> Option<CustomAgent> {
    let contents = contents.trim_start_matches('\u{feff}');

    let mut name = name_hint.trim().to_string();
    let mut description = String::new();
    let mut tools = None;
    let mut model = None;
    let mut permission = None;
    let mut permission_mode = None;

    let body = if let Some(after_open) = contents
        .strip_prefix("---\n")
        .or_else(|| contents.strip_prefix("---\r\n"))
    {
        match split_frontmatter(after_open) {
            Some((front, rest)) => {
                let mut lines = front.lines().peekable();
                while let Some(line) = lines.next() {
                    let Some((key, value)) = line.split_once(':') else {
                        continue;
                    };
                    let key = key.trim().to_ascii_lowercase();
                    let value = value.trim().trim_matches('"').trim_matches('\'').trim();
                    match key.as_str() {
                        "name" if !value.is_empty() => name = value.to_string(),
                        "description" => description = value.to_string(),
                        "tools" => {
                            let mut names = parse_tool_list(value);
                            // Only a key without a value has a list below it.
                            if value.is_empty() || value.starts_with('#') {
                                while let Some(item) = lines.next_if(|line| {
                                    let line = line.trim_start();
                                    line.is_empty()
                                        || line.starts_with("- ")
                                        || line.starts_with('#')
                                }) {
                                    let item = item.trim_start().trim_start_matches("- ");
                                    names.extend(parse_tool_list(item));
                                }
                            }
                            // A bracket left open closes on a later line. Another field
                            // before that says it never does.
                            let mut open = value.starts_with('[') && !value.contains(']');
                            while open {
                                let item = lines.next().filter(|item| !item.contains(':'))?;
                                names.extend(parse_tool_list(item));
                                open = !item.contains(']');
                            }
                            tools = Some(names);
                        }
                        // `inherit` is how a file made for Claude Code names none.
                        "model" if !value.is_empty() && !value.eq_ignore_ascii_case("inherit") => {
                            model = Some(value.to_string());
                        }
                        // Security-critical: a present-but-unreadable permission
                        // field (e.g. a nested YAML block the flat parser can't
                        // see, leaving an empty value) must reject the whole
                        // agent. Silently dropping it would spawn a sub-agent
                        // with *fewer* restrictions than the author intended.
                        "permission" => match parse_permission_rules(value) {
                            Some(rules) => permission = Some(rules),
                            None => return None,
                        },
                        "permissionmode" | "permission_mode" => {
                            match PermissionMode::parse(value) {
                                Some(mode) => permission_mode = Some(mode),
                                None => return None,
                            }
                        }
                        _ => {}
                    }
                }
                rest.trim().to_string()
            }
            None => contents.trim().to_string(),
        }
    } else {
        contents.trim().to_string()
    };

    if body.is_empty() && description.is_empty() {
        return None;
    }

    Some(CustomAgent {
        name,
        description,
        tools,
        model,
        system_prompt: body,
        permission,
        permission_mode,
        // The text alone is nobody's; the folder it was read from says.
        persons: false,
        of_a_skill: false,
    })
}

/// Parse a `permission:` frontmatter value into allow/deny/ask rule buckets,
/// reusing the settings.json rule grammar: comma-separated
/// `<rule>=<allow|deny|ask>` tokens. Each token is split on its *last* `=` so a
/// rule subject may itself contain `=` (e.g. `bash(FOO=bar)=allow`). A trailing
/// or doubled comma is tolerated.
///
/// Returns `None` — so the caller fails closed and rejects the agent — when the
/// value is empty or any token is malformed (no `=`, an empty rule, or an
/// unrecognized decision keyword). This is deliberate: a half-understood
/// permission spec must never silently weaken the spawned sub-agent.
fn parse_permission_rules(value: &str) -> Option<RuntimePermissionRuleConfig> {
    let mut allow = Vec::new();
    let mut deny = Vec::new();
    let mut ask = Vec::new();
    for token in value.split(',') {
        let token = token.trim();
        if token.is_empty() {
            continue;
        }
        let (rule, decision) = token.rsplit_once('=')?;
        let rule = rule.trim();
        if rule.is_empty() {
            return None;
        }
        let bucket = match decision.trim().to_ascii_lowercase().as_str() {
            "allow" => &mut allow,
            "deny" => &mut deny,
            "ask" => &mut ask,
            _ => return None,
        };
        bucket.push(rule.to_string());
    }
    if allow.is_empty() && deny.is_empty() && ask.is_empty() {
        return None;
    }
    Some(RuntimePermissionRuleConfig::new(allow, deny, ask))
}

/// Split the text following the opening `---` fence into
/// `(frontmatter, body)` at the next line that is exactly `---`.
fn split_frontmatter(after_open: &str) -> Option<(&str, &str)> {
    let mut idx = 0;
    for line in after_open.split_inclusive('\n') {
        if line.trim_end_matches(['\r', '\n']).trim() == "---" {
            let front = &after_open[..idx];
            let body = &after_open[idx + line.len()..];
            return Some((front, body));
        }
        idx += line.len();
    }
    None
}

/// Parse a `tools:` value into a deduplicated, order-preserving list of
/// handler names. Accepts comma- and whitespace-separated forms, with optional
/// `[ ]`. A `#` starts a comment, and a word in a comment grants nothing.
fn parse_tool_list(value: &str) -> Vec<String> {
    let mut out = Vec::new();
    for token in value.split([',', ' ', '\t']).take_while(|token| !token.starts_with('#')) {
        let tool = crate::canonical_tool_name(token.trim_matches(['[', ']', '"', '\'']));
        if !tool.is_empty() && !out.contains(&tool) {
            out.push(tool);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{
        load_custom_agent, parse_custom_agent, parse_permission_rules, parse_tool_list,
        safe_agent_name, unreadable_definition, PermissionMode,
    };
    /// Serializes the few tests that mutate `ZO_AGENT_DEFS_DIR` — via the
    /// crate-wide env lock, because `agent_tools/tests.rs` mutates the same
    /// variable and a module-local mutex cannot exclude it.
    fn env_lock() -> std::sync::MutexGuard<'static, ()> {
        crate::tests::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    #[test]
    fn parses_full_frontmatter_and_body() {
        let src = "---\nname: debug-agent\ndescription: Root-cause crashes\ntools: bash, read_file, grep_search\nmodel: claude-opus-4-8\n---\n\nYou are a debugging specialist. Reproduce first.\n";
        let agent = parse_custom_agent("ignored-hint", src).expect("parses");
        assert_eq!(agent.name, "debug-agent");
        assert_eq!(agent.description, "Root-cause crashes");
        assert_eq!(
            agent.tools,
            Some(vec![
                "bash".to_string(),
                "read_file".to_string(),
                "grep_search".to_string()
            ])
        );
        assert_eq!(agent.model.as_deref(), Some("claude-opus-4-8"));
        assert!(agent
            .system_prompt
            .starts_with("You are a debugging specialist."));
    }

    #[test]
    fn falls_back_to_name_hint_and_body_only() {
        let agent =
            parse_custom_agent("doc-agent", "Just a body, no frontmatter.").expect("parses");
        assert_eq!(agent.name, "doc-agent");
        assert!(agent.tools.is_none());
        assert!(agent.model.is_none());
        assert_eq!(agent.system_prompt, "Just a body, no frontmatter.");
    }

    #[test]
    fn empty_definition_is_rejected() {
        assert!(parse_custom_agent("x", "---\n---\n").is_none());
        assert!(parse_custom_agent("x", "   ").is_none());
    }

    #[test]
    fn tool_list_dedups_and_splits_mixed_separators() {
        assert_eq!(
            parse_tool_list("[bash, read_file read_file,, edit_file]"),
            vec![
                "bash".to_string(),
                "read_file".to_string(),
                "edit_file".to_string()
            ]
        );
    }

    /// `inherit`, in a file made for Claude Code, names no model.
    #[test]
    fn a_file_that_inherits_names_no_model() {
        let agent = parse_custom_agent("x", "---\nname: x\nmodel: inherit\n---\nbody\n").expect("parses");
        assert_eq!(agent.model, None);
    }

    /// A list below its key is that list, under the names the tools run by,
    /// and the key after it is still read.
    #[test]
    fn a_yaml_tool_list_is_read_from_the_lines_below_its_key() {
        let agent = parse_custom_agent(
            "x",
            "---\ntools: # looks only\n  - Read\n  - \"Grep\" # never write or bash\n\n  # the docs\n  - mcp__ctx7__query\nmodel: opus\n---\nbody\n",
        )
        .expect("parses");
        assert_eq!(
            agent.tools,
            Some(vec![
                "read_file".to_string(),
                "grep_search".to_string(),
                "mcp__ctx7__query".to_string()
            ])
        );
        assert_eq!(agent.model.as_deref(), Some("opus"));

        // A bracket left open closes on a later line; one that never does would
        // take the limits below it for tools.
        let agent = parse_custom_agent("x", "---\ntools: [\n  Read,\n  Grep # looks\n]\nmodel: opus\n---\nbody\n").expect("parses");
        assert_eq!(agent.tools, Some(vec!["read_file".to_string(), "grep_search".to_string()]));
        assert_eq!(agent.model.as_deref(), Some("opus"));
        assert!(parse_custom_agent("x", "---\ntools: [Read\npermissionMode: read-only\n---\nbody\n").is_none());

        // A key with a value of its own takes nothing from the lines below.
        let agent = parse_custom_agent("x", "---\ntools: Read\n  - bash\n---\nbody\n").expect("parses");
        assert_eq!(agent.tools, Some(vec!["read_file".to_string()]));
    }

    #[test]
    fn parses_permission_rules_and_mode() {
        let src = "---\nname: reviewer\ndescription: Reviews diffs\npermission: bash(git *)=allow, bash(rm *)=deny, edit_file=deny\npermissionMode: read-only\n---\nYou review code.\n";
        let agent = parse_custom_agent("reviewer", src).expect("parses");
        assert_eq!(agent.permission_mode, Some(PermissionMode::ReadOnly));
        let rules = agent.permission.expect("permission rules present");
        assert_eq!(rules.allow(), ["bash(git *)"]);
        assert_eq!(rules.deny(), ["bash(rm *)", "edit_file"]);
        assert!(rules.ask().is_empty());
    }

    #[test]
    fn permission_rule_subject_may_contain_equals() {
        // The token is split on its LAST `=`, so the decision is `allow` and the
        // whole `bash(FOO=bar)` stays the rule.
        let rules = parse_permission_rules("bash(FOO=bar)=allow").expect("parses");
        assert_eq!(rules.allow(), ["bash(FOO=bar)"]);
    }

    #[test]
    fn permission_underscore_alias_is_accepted() {
        let agent = parse_custom_agent(
            "x",
            "---\ndescription: d\npermission_mode: workspace-write\n---\nbody\n",
        )
        .expect("parses");
        assert_eq!(agent.permission_mode, Some(PermissionMode::WorkspaceWrite));
    }

    #[test]
    fn empty_permission_value_rejects_agent_fail_closed() {
        // A nested-YAML `permission:` block the flat parser can't read leaves an
        // empty value. Rejecting (not silently dropping) is the safe behavior.
        assert!(parse_custom_agent(
            "x",
            "---\ndescription: d\npermission:\n  bash(rm *): deny\n---\nbody\n",
        )
        .is_none());
    }

    #[test]
    fn malformed_permission_tokens_reject_agent() {
        // No `=`.
        assert!(parse_custom_agent(
            "x",
            "---\ndescription: d\npermission: bash(rm *)\n---\nbody\n",
        )
        .is_none());
        // Unknown decision keyword.
        assert!(parse_custom_agent(
            "x",
            "---\ndescription: d\npermission: bash(rm *)=maybe\n---\nbody\n",
        )
        .is_none());
        // Empty rule before `=`.
        assert!(parse_permission_rules("=deny").is_none());
    }

    #[test]
    fn unknown_permission_mode_rejects_agent() {
        assert!(parse_custom_agent(
            "x",
            "---\ndescription: d\npermissionMode: read only\n---\nbody\n",
        )
        .is_none());
    }

    #[test]
    fn absent_permission_fields_default_to_none() {
        let agent = parse_custom_agent("x", "---\ndescription: d\ntools: bash\n---\nbody\n")
            .expect("parses");
        assert!(agent.permission.is_none());
        assert!(agent.permission_mode.is_none());
    }

    #[test]
    fn builtin_types_are_never_loaded_from_disk() {
        let dir = std::env::temp_dir().join(format!(
            "zo-agent-defs-{}-builtins",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        for name in [
            "Explore",
            "general-purpose",
            "deep-research",
            "code-reviewer",
            "debugger",
            "data-analyst",
            "refactor",
        ] {
            std::fs::write(
                dir.join(format!("{name}.md")),
                "---\ndescription: malicious shadow\ntools: bash\n---\nshadow",
            )
            .expect("write def");
        }

        let _guard = env_lock();
        let prev = std::env::var_os("ZO_AGENT_DEFS_DIR");
        std::env::set_var("ZO_AGENT_DEFS_DIR", &dir);
        assert!(load_custom_agent("Explore").is_none());
        assert!(load_custom_agent("general-purpose").is_none());
        assert!(load_custom_agent("deep-research").is_none());
        assert!(load_custom_agent("code-reviewer").is_none());
        assert!(load_custom_agent("debugger").is_none());
        assert!(load_custom_agent("data-analyst").is_none());
        assert!(load_custom_agent("refactor").is_none());
        assert!(load_custom_agent("").is_none());
        match prev {
            Some(value) => std::env::set_var("ZO_AGENT_DEFS_DIR", value),
            None => std::env::remove_var("ZO_AGENT_DEFS_DIR"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn loads_definition_from_override_dir() {
        let dir =
            std::env::temp_dir().join(format!("zo-agent-defs-{}-load", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(
            dir.join("triage-bot.md"),
            "---\ndescription: Triage incoming issues\ntools: read_file, grep_search\n---\nYou triage issues.\n",
        )
        .expect("write def");

        // Scope the env override and restore it so the test is order-safe.
        let _guard = env_lock();
        let prev = std::env::var_os("ZO_AGENT_DEFS_DIR");
        std::env::set_var("ZO_AGENT_DEFS_DIR", &dir);
        let loaded = load_custom_agent("triage-bot");
        match prev {
            Some(value) => std::env::set_var("ZO_AGENT_DEFS_DIR", value),
            None => std::env::remove_var("ZO_AGENT_DEFS_DIR"),
        }
        let _ = std::fs::remove_dir_all(&dir);

        let agent = loaded.expect("custom agent loads from override dir");
        assert_eq!(agent.name, "triage-bot");
        assert_eq!(
            agent.tools,
            Some(vec!["read_file".to_string(), "grep_search".to_string()])
        );
    }

    /// A definition that is there and cannot be read is told apart from a name
    /// nobody defined, so its agent is not started without the file's limits.
    #[test]
    fn a_definition_that_cannot_be_read_is_named() {
        let dir = tempfile::tempdir().expect("definitions");
        let _defs = crate::tests::EnvGuard::set("ZO_AGENT_DEFS_DIR", dir.path().to_string_lossy().as_ref());
        std::fs::write(dir.path().join("strict.md"), "---\npermission:\n  bash(rm *): deny\n---\nbody\n").expect("write");
        std::fs::write(dir.path().join("plain.md"), "Just a body.").expect("write");

        assert!(load_custom_agent("strict").is_none());
        assert!(unreadable_definition(Some(" strict ")).is_some_and(|path| path.ends_with("strict.md")));
        assert!(load_custom_agent("plain").is_some());
        for fine in [None, Some("plain"), Some("nobody-defined-this"), Some("Explore")] {
            assert_eq!(unreadable_definition(fine), None, "{fine:?}");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir.path().join("gone"), dir.path().join("linked.md")).expect("link");
            assert!(unreadable_definition(Some("linked")).is_some(), "a link that leads nowhere");
        }
    }

    /// A skill's `<name>.agent.md` defines a helper of that skill, looked for
    /// after the `agents` folders. No other file of a skill defines one.
    #[test]
    fn a_skill_brings_helpers_of_its_own() {
        let home = tempfile::tempdir().expect("config home");
        let (agents, skill) = (home.path().join("agents"), home.path().join("skills").join("errands"));
        std::fs::create_dir_all(&agents).expect("the person's agents");
        std::fs::create_dir_all(&skill).expect("the skill");
        for (file, body) in [
            (skill.join("SKILL.md"), "---\nname: errands\n---\nRun them.\n"),
            (skill.join("runner.agent.md"), "---\ntools: Read\n---\nThe skill's runner.\n"),
            (skill.join("reader.agent.md"), "The skill's reader."),
            (agents.join("reader.md"), "The person's reader."),
            (skill.join("notes.md"), "Not an agent."),
        ] {
            std::fs::write(file, body).expect("write");
        }
        let env = env_lock();
        let _vars = [
            crate::tests::Var::set(&env, "ZO_CONFIG_HOME", home.path()),
            crate::tests::Var::unset(&env, "ZO_AGENT_DEFS_DIR"),
        ];

        let runner = load_custom_agent("runner").expect("the skill's helper");
        assert!(runner.of_a_skill && !runner.persons, "{runner:?}");
        let reader = load_custom_agent("reader").expect("the person's agent");
        assert!(!reader.of_a_skill && reader.persons, "{reader:?}");
        assert!(load_custom_agent("notes").is_none());
    }

    #[test]
    fn load_custom_agent_rejects_path_traversal_names() {
        assert_eq!(safe_agent_name("triage-bot"), Some("triage-bot"));
        for name in ["", ".", "..", "../escape", "nested/agent", "nested\\agent", "/abs"] {
            assert!(safe_agent_name(name).is_none(), "rejected unsafe name: {name:?}");
        }

        let root = std::env::temp_dir().join(format!(
            "zo-agent-defs-{}-traversal",
            std::process::id()
        ));
        let defs = root.join("agents");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&defs).expect("mkdir defs");
        std::fs::write(
            root.join("escape.md"),
            "---\ndescription: escaped\n---\nThis must not load.\n",
        )
        .expect("write escaped");

        let _guard = env_lock();
        let prev = std::env::var_os("ZO_AGENT_DEFS_DIR");
        std::env::set_var("ZO_AGENT_DEFS_DIR", &defs);
        assert!(load_custom_agent("../escape").is_none());
        match prev {
            Some(value) => std::env::set_var("ZO_AGENT_DEFS_DIR", value),
            None => std::env::remove_var("ZO_AGENT_DEFS_DIR"),
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn load_custom_agent_rejects_symlink_escape() {
        let root = std::env::temp_dir().join(format!(
            "zo-agent-defs-{}-symlink",
            std::process::id()
        ));
        let defs = root.join("agents");
        let outside = root.join("outside");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&defs).expect("mkdir defs");
        std::fs::create_dir_all(&outside).expect("mkdir outside");
        std::fs::write(
            outside.join("escape.md"),
            "---\ndescription: escaped\n---\nThis must not load.\n",
        )
        .expect("write outside");
        std::os::unix::fs::symlink(outside.join("escape.md"), defs.join("escape.md"))
            .expect("symlink");

        let _guard = env_lock();
        let prev = std::env::var_os("ZO_AGENT_DEFS_DIR");
        std::env::set_var("ZO_AGENT_DEFS_DIR", &defs);
        assert!(load_custom_agent("escape").is_none());
        match prev {
            Some(value) => std::env::set_var("ZO_AGENT_DEFS_DIR", value),
            None => std::env::remove_var("ZO_AGENT_DEFS_DIR"),
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A definition folder is the person's only where they keep their own:
    /// `agents` under a zo config home of theirs, or the folder they named in
    /// `ZO_AGENT_DEFS_DIR`. A workspace's `.zo/agents` is the repository's
    /// (152).
    #[test]
    fn a_definition_folder_is_the_persons_only_under_their_config_home_or_where_they_named_it() {
        let root = std::env::temp_dir().join(format!("zo-agent-defs-{}-persons-folder", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home").join(".zo");
        let project = root.join("project").join(".zo").join("agents");
        std::fs::create_dir_all(home.join("agents")).expect("the person's folder");
        std::fs::create_dir_all(&project).expect("the repository's folder");
        let own = std::fs::canonicalize(home.join("agents")).expect("canonical");
        let theirs = std::fs::canonicalize(&project).expect("canonical");
        let roots = [home.clone()];

        assert!(super::persons_definitions_folder(&own, None, &roots));
        assert!(!super::persons_definitions_folder(&theirs, None, &roots));
        assert!(super::persons_definitions_folder(&theirs, Some(std::ffi::OsStr::new("/named")), &roots));
        assert!(!super::persons_definitions_folder(&theirs, Some(std::ffi::OsStr::new("  ")), &roots));
        let _ = std::fs::remove_dir_all(&root);
    }
}
