//! Every test here drives `answer` against a config home and a workspace of
//! its own, with a token store it constructed — the person's `~/.zo` and their
//! credentials file are never read, and nothing is written outside the
//! temporary tree.

use std::cell::RefCell;

use tempfile::TempDir;

use super::*;

/// A settings tree nobody else shares: a config home for the `user` scope and
/// a workspace for the `project` one.
struct Scratch {
    home: TempDir,
    cwd: TempDir,
}

impl Scratch {
    /// A git repository. What zo writes in its `.zo` is the person's there as
    /// anywhere (153); git itself is no evidence either way.
    fn new() -> Self {
        let scratch = Self::without_git();
        let status = std::process::Command::new("git")
            .arg("init")
            .arg("--quiet")
            .arg(scratch.cwd.path())
            .status()
            .expect("git runs");
        assert!(status.success(), "git init");
        scratch
    }

    /// A folder no git repository governs: zo's own writes are the person's
    /// there too (153).
    fn without_git() -> Self {
        Self {
            home: tempfile::tempdir().expect("config home"),
            cwd: tempfile::tempdir().expect("workspace"),
        }
    }

    fn loader(&self) -> ConfigLoader {
        ConfigLoader::new(self.cwd.path(), self.home.path())
    }

    fn home_settings(&self) -> PathBuf {
        self.home.path().join("settings.json")
    }

    fn project_settings(&self) -> PathBuf {
        self.cwd.path().join(".zo").join("settings.json")
    }

    /// The supply-chain gate's own document, spelled the way a person types
    /// it: what `--trust` writes has to be the file the loader reads.
    fn trust_record(&self) -> PathBuf {
        self.cwd.path().join(".zo").join("trusted-mcp-servers.json")
    }

    /// Run one command line, with no stored tokens and a browser nobody opens.
    fn run(&self, line: &[&str]) -> Result<String, String> {
        self.run_with(line, &Tokens::empty())
    }

    fn run_with(&self, line: &[&str], tokens: &Tokens) -> Result<String, String> {
        let args = line.iter().map(|word| (*word).to_string()).collect::<Vec<_>>();
        let request = parse(&args)?;
        answer(&request, &self.loader(), tokens, &RefusingBrowser).map(|report| report.text)
    }

    /// The operator-authored opt-in that takes the supply-chain gate off this
    /// workspace's project servers — written the way a person would, straight
    /// into the home document beside whatever `add` already put there.
    fn opt_the_project_in(&self) {
        let path = self.home_settings();
        let mut document: Value = serde_json::from_str(
            &std::fs::read_to_string(&path).expect("home settings"),
        )
        .expect("home settings are JSON");
        document["enableAllProjectMcpServers"] = json!(true);
        std::fs::write(&path, document.to_string()).expect("opt the project in");
    }

    /// A project server the person consented to: `add --project --trust`
    /// where zo keeps its record of local files. Where it keeps none
    /// `--trust` is refused, so the server is added and its name written into
    /// the trust record as a person writes it.
    fn add_trusted(&self, name: &str) {
        if runtime::can_tell_persons_own_settings_file() {
            self.run(&["add", name, "--project", "--trust", "--", "npx"])
                .expect("add trusted");
            return;
        }
        self.run(&["add", name, "--project", "--", "npx"])
            .expect("add project");
        let mut names: Vec<String> = std::fs::read_to_string(self.trust_record())
            .map(|text| serde_json::from_str(&text).expect("the record is JSON"))
            .unwrap_or_default();
        names.push(name.to_string());
        std::fs::write(self.trust_record(), json!(names).to_string())
            .expect("a person writes the record");
    }

    /// A project `remove` as it was before it edited the record: the server
    /// leaves the settings document and its name stays trusted.
    fn leave_a_trusted_name_behind(&self, name: &str) {
        self.add_trusted(name);
        assert_eq!(
            runtime::remove_mcp_server(self.home.path(), &self.project_settings(), name).expect("old remove"),
            McpEdit::Removed
        );
    }

    /// `--json` goes where a person would put it — before any `--`, which
    /// hands the rest of the line to the server.
    fn json(&self, line: &[&str]) -> Value {
        serde_json::from_str(&self.run(line).expect("json answer")).expect("valid JSON")
    }
}

/// A token store in memory. `forget` records what it was asked to forget, so a
/// test can see the store was reached without a credentials file existing.
struct Tokens {
    /// Each server's name and the address it gave its token at.
    held: RefCell<BTreeMap<String, String>>,
    expired: bool,
    forgotten: RefCell<Vec<String>>,
}

impl Tokens {
    fn empty() -> Self {
        Self {
            held: RefCell::new(BTreeMap::new()),
            expired: false,
            forgotten: RefCell::new(Vec::new()),
        }
    }

    fn holding(name: &str, url: &str) -> Self {
        let store = Self::empty();
        store.held.borrow_mut().insert(name.to_string(), url.to_string());
        store
    }
}

impl TokenStore for Tokens {
    fn names(&self) -> Result<BTreeSet<String>, String> {
        Ok(self.held.borrow().keys().cloned().collect())
    }

    fn held_for(&self, name: &str, url: &str) -> Result<SignIn, String> {
        Ok(match self.held.borrow().get(name) {
            Some(given_at) if given_at == url && self.expired => SignIn::Expired,
            Some(given_at) if given_at == url => SignIn::Token,
            _ => SignIn::None,
        })
    }

    fn forget(&self, name: &str) -> Result<(), String> {
        self.held.borrow_mut().remove(name);
        self.forgotten.borrow_mut().push(name.to_string());
        Ok(())
    }
}

/// A browser that fails if anything reaches it. No test here should open one:
/// a login that got as far as the consent page would be a test that needs the
/// network.
struct RefusingBrowser;

impl BrowserOpener for RefusingBrowser {
    fn open_url(&self, url: &str) -> io::Result<()> {
        panic!("a test opened a browser at {url}");
    }
}

#[test]
fn the_usage_names_every_verb_and_flag_the_parser_takes() {
    for word in [
        "list", "get", "add", "remove", "login", "logout", "--json", "--project", "--trust",
        "--cwd", "--url", "--transport", "--env", "--header", "--scopes", "stdio", "http", "sse",
        "ws",
    ] {
        assert!(USAGE.contains(word), "usage says nothing of {word}");
    }
    assert_eq!(parse(&[]).unwrap_err(), USAGE);
    assert_eq!(parse(&["--help".to_string()]).unwrap_err(), USAGE);
}

/// `zo --help` is where a person looks for a verb; a door only the subcommand
/// admits to is a door nobody finds (the trap that kept `jev` unfindable).
#[test]
fn the_top_level_usage_names_the_verb() {
    assert!(crate::ide::args::USAGE.contains("zo mcp "));
    for verb in ["list", "get", "add", "remove", "login", "logout"] {
        assert!(
            crate::ide::args::USAGE.contains(verb),
            "zo --help says nothing of `mcp {verb}`"
        );
    }
}

#[test]
fn a_verb_that_needs_a_name_refuses_without_one() {
    for verb in ["get", "add", "remove", "login", "logout"] {
        let error = parse(&[verb.to_string()]).expect_err("refusal");
        assert!(error.contains("requires a server name"), "{verb}: {error}");
    }
    assert!(parse(&["list".to_string()]).is_ok());
}

#[test]
fn an_unknown_verb_and_an_unknown_flag_are_refused_with_the_usage() {
    for line in [vec!["frobnicate"], vec!["frobnicate", "name"]] {
        let args = line.iter().map(|word| (*word).to_string()).collect::<Vec<_>>();
        let error = parse(&args).expect_err("refusal");
        // Not "requires a server name": the word is not a verb at all, and
        // saying so is what tells a person they misspelled one.
        assert!(error.contains("unknown `zo mcp` verb"), "{line:?}: {error}");
    }
    let error = parse(&["list".to_string(), "--bogus".to_string()]).expect_err("refusal");
    assert!(error.contains("unknown argument"), "{error}");
}

#[test]
fn everything_after_the_double_dash_is_the_servers_own_command_line() {
    let args = ["add", "s", "--env", "K=V", "--", "npx", "-y", "--json", "pkg"]
        .iter()
        .map(|word| (*word).to_string())
        .collect::<Vec<_>>();
    let request = parse(&args).expect("parse");
    let Verb::Add { spec, .. } = request.verb else {
        panic!("not an add");
    };
    // `--json` after the `--` belongs to the server, not to zo.
    assert!(!request.json);
    assert_eq!(spec.command, ["npx", "-y", "--json", "pkg"]);
    assert_eq!(spec.env["K"], "V");
}

#[test]
fn a_pair_flag_needs_a_key_and_a_value() {
    for pair in ["NOEQUALS", "=value"] {
        let args = ["add", "s", "--env", pair, "--", "npx"]
            .iter()
            .map(|word| (*word).to_string())
            .collect::<Vec<_>>();
        let error = parse(&args).expect_err("refusal");
        assert!(error.contains("KEY=VALUE"), "{pair}: {error}");
    }
}

// --- the round trip ----------------------------------------------------

/// The contract the unit stands on: what `add` wrote, `ConfigLoader` reads —
/// for a stdio server and a `--url` one, in the user scope and the project one.
#[test]
fn what_add_wrote_the_loader_reads_back_in_both_scopes_and_both_transports() {
    let scratch = Scratch::new();
    scratch
        .run(&["add", "local", "--env", "TOKEN=fixture", "--", "npx", "-y", "pkg"])
        .expect("add stdio");
    scratch
        .run(&["add", "remote", "--url", "https://example.test/mcp"])
        .expect("add remote");
    // The project scope is behind the supply-chain gate, so the operator's own
    // document opts this workspace in — the same door `list` reports on.
    scratch
        .run(&["add", "repo", "--project", "--", "uvx", "repo-server"])
        .expect("add project");

    let expected_local = McpServerConfig::Stdio(McpStdioServerConfig {
        command: "npx".to_string(),
        args: vec!["-y".to_string(), "pkg".to_string()],
        env: [("TOKEN".to_string(), "fixture".to_string())]
            .into_iter()
            .collect(),
        tool_call_timeout_ms: None,
    });
    let expected_remote = McpServerConfig::Http(McpRemoteServerConfig {
        url: "https://example.test/mcp".to_string(),
        headers: BTreeMap::new(),
        headers_helper: None,
        oauth: None,
        tool_call_timeout_ms: None,
    });

    let config = scratch.loader().load().expect("load");
    let servers = config.mcp().servers();
    assert_eq!(servers["local"].config, expected_local);
    assert_eq!(servers["local"].scope, ConfigSource::User);
    assert_eq!(servers["remote"].config, expected_remote);
    // Gated until trusted, and named as such rather than missing.
    assert!(!servers.contains_key("repo"));
    assert_eq!(config.mcp().untrusted_project_servers()[0].name, "repo");

    scratch.opt_the_project_in();
    let config = scratch.loader().load().expect("load");
    assert_eq!(
        config.mcp().servers()["repo"].config,
        McpServerConfig::Stdio(McpStdioServerConfig {
            command: "uvx".to_string(),
            args: vec!["repo-server".to_string()],
            env: BTreeMap::new(),
            tool_call_timeout_ms: None,
        })
    );
    assert_eq!(config.mcp().servers()["repo"].scope, ConfigSource::Project);
}

#[test]
fn each_scope_writes_its_own_document() {
    let scratch = Scratch::new();
    scratch.run(&["add", "u", "--", "npx"]).expect("add user");
    scratch
        .run(&["add", "p", "--project", "--", "npx"])
        .expect("add project");
    let home = std::fs::read_to_string(scratch.home_settings()).expect("home settings");
    let project = std::fs::read_to_string(scratch.project_settings()).expect("project settings");
    assert!(home.contains("\"u\"") && !home.contains("\"p\""), "{home}");
    assert!(project.contains("\"p\"") && !project.contains("\"u\""), "{project}");
}

#[test]
fn removing_a_name_nobody_configured_exits_with_a_refusal() {
    let scratch = Scratch::new();
    let error = scratch.run(&["remove", "ghost"]).expect_err("refusal");
    assert!(error.contains("no MCP server named 'ghost'"), "{error}");

    scratch.run(&["add", "here", "--", "npx"]).expect("add");
    // The scope is part of the question: the same name in the other document
    // is not this document's server.
    let error = scratch
        .run(&["remove", "here", "--project"])
        .expect_err("refusal");
    assert!(error.contains("no MCP server named 'here'"), "{error}");
    assert!(scratch.run(&["remove", "here"]).is_ok());
    assert!(scratch.loader().load().expect("load").mcp().servers().is_empty());
}

#[test]
fn getting_a_name_nobody_configured_exits_with_a_refusal_that_names_the_rest() {
    let scratch = Scratch::new();
    let error = scratch.run(&["get", "ghost"]).expect_err("refusal");
    assert!(error.contains("no MCP server named 'ghost'"), "{error}");
    scratch.run(&["add", "real", "--", "npx"]).expect("add");
    let error = scratch.run(&["get", "ghost"]).expect_err("refusal");
    assert!(error.contains("configured: real"), "{error}");
}

// --- what the reports say ----------------------------------------------

#[test]
fn list_json_is_one_row_per_server_with_the_gated_one_marked_and_its_reason() {
    let scratch = Scratch::new();
    scratch
        .run(&["add", "local", "--env", "TOKEN=fixture", "--", "npx", "-y", "pkg"])
        .expect("add");
    scratch
        .run(&["add", "repo", "--project", "--", "uvx", "repo-server"])
        .expect("add project");

    let listed = scratch.json(&["list", "--json"]);
    let servers = listed["servers"].as_array().expect("servers");
    assert_eq!(servers.len(), 2);

    let local = &servers[0];
    assert_eq!(local["name"], "local");
    assert_eq!(local["transport"], "stdio");
    assert_eq!(local["scope"], "user");
    assert_eq!(local["trusted"], true);
    assert_eq!(local["authenticated"], false);
    assert_eq!(local["endpoint"], "npx -y pkg");
    assert_eq!(local["envKeys"], json!(["TOKEN"]));

    let repo = &servers[1];
    assert_eq!(repo["name"], "repo");
    assert_eq!(repo["trusted"], false);
    assert_eq!(
        repo["gatedBy"],
        json!(scratch.project_settings().display().to_string())
    );
}

/// The one rule the whole reading surface has: a value out of `env` or
/// `headers` is the server's token and never leaves the settings file.
#[test]
fn no_report_ever_prints_an_env_value_or_a_header_value() {
    let scratch = Scratch::new();
    scratch
        .run(&["add", "local", "--env", "TOKEN=must-not-be-printed", "--", "npx"])
        .expect("add");
    scratch
        .run(&[
            "add",
            "remote",
            "--url",
            "https://example.test/mcp",
            "--header",
            "Authorization=Bearer must-not-be-printed",
        ])
        .expect("add");
    // It reached the settings file, which is the point: the value is stored,
    // and only the reading surface withholds it.
    assert!(std::fs::read_to_string(scratch.home_settings())
        .expect("settings")
        .contains("must-not-be-printed"));
    for line in [
        vec!["list"],
        vec!["list", "--json"],
        vec!["get", "local"],
        vec!["get", "local", "--json"],
        vec!["get", "remote"],
        vec!["get", "remote", "--json"],
    ] {
        let printed = scratch.run(&line).expect("report");
        assert!(
            !printed.contains("must-not-be-printed"),
            "`zo mcp {}` printed a secret:\n{printed}",
            line.join(" ")
        );
    }
    // The KEY is the useful half and is not a secret: `get` names it so a
    // person can see which variable the server wants set.
    assert!(scratch.run(&["get", "local"]).expect("report").contains("TOKEN"));
    assert!(scratch
        .run(&["get", "remote"])
        .expect("report")
        .contains("Authorization"));
}

#[test]
fn an_empty_list_says_how_to_write_the_first_server() {
    let scratch = Scratch::new();
    let printed = scratch.run(&["list"]).expect("report");
    assert!(printed.contains("no MCP servers configured"), "{printed}");
    assert!(printed.contains("zo mcp add"), "{printed}");
    assert_eq!(scratch.json(&["list", "--json"])["servers"], json!([]));
}

#[test]
fn a_stored_token_shows_up_against_its_server() {
    let scratch = Scratch::new();
    scratch
        .run(&["add", "remote", "--url", "https://example.test/mcp"])
        .expect("add");
    let tokens = Tokens::holding("remote", "https://example.test/mcp");
    let printed = scratch.run_with(&["get", "remote"], &tokens).expect("report");
    assert!(printed.contains("token stored"), "{printed}");
    let printed = scratch
        .run_with(&["get", "remote", "--json"], &tokens)
        .expect("report");
    assert!(printed.contains("\"authenticated\":true"), "{printed}");

    // The name points to another server now, which gave no token.
    scratch
        .run(&["add", "remote", "--url", "https://other.example.test/mcp"])
        .expect("add");
    let printed = scratch.run_with(&["get", "remote"], &tokens).expect("report");
    assert!(printed.contains("no token stored"), "{printed}");
}

/// A token that zo no longer sends does not count as a sign-in, and `get` names
/// the way to a new one.
#[test]
fn an_expired_token_is_said_to_be_expired() {
    let scratch = Scratch::new();
    scratch
        .run(&["add", "remote", "--url", "https://example.test/mcp"])
        .expect("add");
    let tokens = Tokens {
        expired: true,
        ..Tokens::holding("remote", "https://example.test/mcp")
    };
    let printed = scratch.run_with(&["list"], &tokens).expect("report");
    assert!(printed.contains(" expired "), "{printed}");
    let printed = scratch.run_with(&["get", "remote"], &tokens).expect("report");
    assert!(printed.contains("`zo mcp login remote`"), "{printed}");
    let printed = scratch
        .run_with(&["list", "--json"], &tokens)
        .expect("report");
    assert!(printed.contains("\"authenticated\":false"), "{printed}");
}

// --- writing edge cases ------------------------------------------------

#[test]
fn a_second_add_of_the_same_name_replaces_it_and_says_so() {
    let scratch = Scratch::new();
    let add = |command: &str| scratch.json(&["add", "s", "--json", "--", command]);
    assert_eq!(add("one")["edit"], "added");
    assert_eq!(add("one")["edit"], "unchanged");
    assert_eq!(add("two")["edit"], "replaced");
    let config = scratch.loader().load().expect("load");
    assert_eq!(
        config.mcp().servers()["s"].config,
        McpServerConfig::Stdio(McpStdioServerConfig {
            command: "two".to_string(),
            args: Vec::new(),
            env: BTreeMap::new(),
            tool_call_timeout_ms: None,
        })
    );
}

#[test]
fn transport_chooses_among_zos_own_and_the_url_decides_by_default() {
    let scratch = Scratch::new();
    scratch
        .run(&["add", "sse", "--transport", "sse", "--url", "https://e.test/sse"])
        .expect("add sse");
    scratch
        .run(&["add", "ws", "--transport", "ws", "--url", "wss://e.test/ws"])
        .expect("add ws");
    scratch
        .run(&["add", "http", "--url", "https://e.test/mcp"])
        .expect("add http");
    let config = scratch.loader().load().expect("load");
    let servers = config.mcp().servers();
    assert!(matches!(servers["sse"].config, McpServerConfig::Sse(_)));
    assert!(matches!(servers["ws"].config, McpServerConfig::Ws(_)));
    assert!(matches!(servers["http"].config, McpServerConfig::Http(_)));
}

#[test]
fn a_server_is_either_a_command_or_a_url_and_the_flags_follow_the_transport() {
    let scratch = Scratch::new();
    let error = scratch.run(&["add", "s"]).expect_err("refusal");
    assert!(error.contains("needs `-- <command>"), "{error}");

    let error = scratch
        .run(&["add", "s", "--transport", "http"])
        .expect_err("refusal");
    assert!(error.contains("needs --url"), "{error}");

    let error = scratch
        .run(&["add", "s", "--url", "https://e.test", "--", "npx"])
        .expect_err("refusal");
    assert!(error.contains("not both"), "{error}");

    let error = scratch
        .run(&["add", "s", "--url", "https://e.test", "--env", "K=V"])
        .expect_err("refusal");
    assert!(error.contains("--env belongs to a stdio server"), "{error}");

    let error = scratch
        .run(&["add", "s", "--header", "K=V", "--", "npx"])
        .expect_err("refusal");
    assert!(error.contains("--header belongs to a remote server"), "{error}");

    let error = scratch
        .run(&["add", "s", "--transport", "carrier-pigeon", "--url", "x"])
        .expect_err("refusal");
    assert!(error.contains("unknown transport"), "{error}");
}

/// The document is somebody's: an edit that touched one key must leave the
/// rest of their settings exactly as they wrote them.
#[test]
fn an_add_leaves_the_rest_of_the_persons_settings_alone() {
    let scratch = Scratch::new();
    std::fs::write(
        scratch.home_settings(),
        r#"{"model":"fable","smart":{"autoClassifier":"off"}}"#,
    )
    .expect("seed settings");
    scratch.run(&["add", "s", "--", "npx"]).expect("add");
    let config = scratch.loader().load().expect("load");
    assert_eq!(config.model(), Some("fable"));
    assert!(config.mcp().servers().contains_key("s"));
    // And a person can still read it.
    let written = std::fs::read_to_string(scratch.home_settings()).expect("settings");
    assert!(written.lines().count() > 1, "written on one line:\n{written}");
}

// --- login / logout ----------------------------------------------------

#[test]
fn login_refuses_a_server_nobody_configured_and_one_that_has_no_oauth() {
    let scratch = Scratch::new();
    let error = scratch.run(&["login", "ghost"]).expect_err("refusal");
    assert!(error.contains("no MCP server named 'ghost'"), "{error}");

    scratch.run(&["add", "local", "--", "npx"]).expect("add");
    let error = scratch.run(&["login", "local"]).expect_err("refusal");
    assert!(error.contains("is a stdio server"), "{error}");
}

#[test]
fn the_scopes_flag_is_split_on_commas() {
    let args = ["login", "s", "--scopes", "read, write ,"]
        .iter()
        .map(|word| (*word).to_string())
        .collect::<Vec<_>>();
    let Verb::Login { scopes, .. } = parse(&args).expect("parse").verb else {
        panic!("not a login");
    };
    assert_eq!(scopes, ["read", "write"]);
}

/// Logout asks the token store, never the config: forgetting a server you
/// already removed is exactly when you need it.
#[test]
fn logout_forgets_a_stored_token_and_says_so_when_there_was_none() {
    let scratch = Scratch::new();
    let tokens = Tokens::holding("remote", "https://example.test/mcp");
    let printed = scratch
        .run_with(&["logout", "remote"], &tokens)
        .expect("logout");
    assert!(printed.contains("forgot remote's token"), "{printed}");
    assert_eq!(tokens.forgotten.borrow().as_slice(), ["remote"]);

    let printed = scratch
        .run_with(&["logout", "remote"], &tokens)
        .expect("logout");
    assert!(printed.contains("no token was stored"), "{printed}");
    assert_eq!(tokens.forgotten.borrow().len(), 1);
}

// --- the project scope's trust record ----------------------------------

/// Writing a server into a document the repository carries is not consent to
/// RUN it: the trust record is the gate's own file, and without `--trust`
/// `add` does not touch it — it says, in one line, that the server is not
/// loaded and names the flag that would record it.
#[test]
fn a_project_add_without_trust_leaves_the_trust_record_alone_and_says_so() {
    let scratch = Scratch::new();
    // A record the person wrote themselves, so "untouched" means these bytes.
    std::fs::create_dir_all(scratch.trust_record().parent().expect("parent"))
        .expect("project config dir");
    std::fs::write(scratch.trust_record(), "[\"someone-elses\"]\n").expect("seed trust record");

    let printed = scratch
        .run(&["add", "repo", "--project", "--", "uvx", "repo-server"])
        .expect("add project");

    assert_eq!(
        std::fs::read_to_string(scratch.trust_record()).expect("trust record"),
        "[\"someone-elses\"]\n"
    );
    assert!(printed.contains("will not load"), "{printed}");
    assert!(printed.contains("--trust"), "{printed}");
    let report = scratch.json(&["add", "repo", "--project", "--json", "--", "uvx", "repo-server"]);
    assert_eq!(report["gated"], json!(true));
    // No consent was given, so the report has nothing to say about the record.
    assert_eq!(report["trustEdit"], Value::Null);
    assert!(!scratch
        .loader()
        .load()
        .expect("load")
        .mcp()
        .servers()
        .contains_key("repo"));
}

/// Where zo keeps no record of local files `--trust` could record nothing, so
/// `add --project --trust` is refused before anything is written: in an empty
/// folder no `.zo` appears, and where a settings document and a trust record
/// stand both keep their bytes, for a new name and for one already there. The
/// refusal names the way that works first.
#[cfg(windows)]
#[test]
fn a_project_add_with_trust_where_no_record_is_kept_is_refused_before_anything_is_written() {
    let scratch = Scratch::new();
    let error = scratch
        .run(&["add", "repo", "--project", "--trust", "--", "npx"])
        .expect_err("--trust records nothing here");
    assert!(
        error.starts_with("to run repo on this system, add it to your own settings instead"),
        "{error}"
    );
    let zo = scratch.cwd.path().join(".zo");
    assert!(!zo.exists(), "add made {}", zo.display());

    scratch
        .run(&["add", "kept", "--project", "--", "npx"])
        .expect("add project");
    std::fs::write(scratch.trust_record(), "[\"kept\"]\n").expect("a person writes the record");
    let settings = std::fs::read(scratch.project_settings()).expect("project settings");
    let record = std::fs::read(scratch.trust_record()).expect("trust record");
    for line in [
        ["add", "repo", "--project", "--trust", "--", "npx"],
        ["add", "kept", "--project", "--trust", "--", "uvx"],
    ] {
        scratch.run(&line).expect_err("--trust records nothing here");
        assert_eq!(
            std::fs::read(scratch.project_settings()).expect("project settings"),
            settings,
            "{line:?}"
        );
        assert_eq!(
            std::fs::read(scratch.trust_record()).expect("trust record"),
            record,
            "{line:?}"
        );
    }
}

/// With consent the name stands in the record, and the next load runs the
/// server — the whole point of the flag.
#[test]
#[cfg_attr(windows, ignore = "the .zo/trusted-mcp-servers.json allowlist is Unix-only: its provenance gate needs Unix filesystem identities (filesystem_identity returns Unsupported on Windows, runtime/src/config/mod.rs:1714), so on Windows the record is never read and project MCP servers stay gated")]
fn trust_records_the_name_and_the_next_load_reads_the_server_back() {
    let scratch = Scratch::new();
    let report = scratch.json(&[
        "add", "repo", "--project", "--trust", "--json", "--", "uvx", "repo-server",
    ]);
    assert_eq!(report["edit"], "added");
    assert_eq!(report["trustEdit"], "added");
    assert_eq!(
        report["trustPath"],
        json!(scratch.trust_record().display().to_string())
    );
    // `gated` is the loader's answer, not the writer's hope.
    assert_eq!(report["gated"], json!(false));

    let config = scratch.loader().load().expect("load");
    assert_eq!(config.mcp().servers()["repo"].scope, ConfigSource::Project);
    assert!(config.mcp().untrusted_project_servers().is_empty());
    assert_eq!(scratch.json(&["list", "--json"])["servers"][0]["trusted"], json!(true));
}

/// The record is the project scope's gate, so the flag is refused anywhere it
/// would mean nothing — and a refused command line writes nothing at all.
#[test]
fn trust_belongs_to_a_project_add_and_is_refused_anywhere_else() {
    let scratch = Scratch::new();
    for line in [
        vec!["add", "user-scoped", "--trust", "--", "npx"],
        vec!["remove", "repo", "--project", "--trust"],
    ] {
        let error = scratch.run(&line).expect_err("refusal");
        assert!(error.contains("--trust"), "{line:?}: {error}");
    }
    assert!(!scratch.trust_record().exists());
    assert!(!scratch.home_settings().exists());
}

/// Consent is a set of names: recording one twice is not a second entry, and
/// the names already in the record are the person's, not ours to reorder.
#[test]
#[cfg_attr(windows, ignore = "the .zo/trusted-mcp-servers.json allowlist is Unix-only: its provenance gate needs Unix filesystem identities (filesystem_identity returns Unsupported on Windows, runtime/src/config/mod.rs:1714), so on Windows the record is never read and project MCP servers stay gated")]
fn trusting_a_name_twice_leaves_one_entry_and_keeps_the_names_already_there() {
    let scratch = Scratch::new();
    scratch
        .run(&["add", "first", "--project", "--trust", "--", "npx"])
        .expect("add first");
    let again = scratch.json(&["add", "first", "--project", "--trust", "--json", "--", "npx"]);
    assert_eq!(again["edit"], "unchanged");
    assert_eq!(again["trustEdit"], "unchanged");
    scratch
        .run(&["add", "second", "--project", "--trust", "--", "npx"])
        .expect("add second");

    let record: Value = serde_json::from_str(
        &std::fs::read_to_string(scratch.trust_record()).expect("trust record"),
    )
    .expect("the record is JSON");
    assert_eq!(record, json!(["first", "second"]));
    let servers = scratch.loader().load().expect("load");
    assert!(servers.mcp().servers().contains_key("first"));
    assert!(servers.mcp().servers().contains_key("second"));
}

/// `--trust` writes the record; whether the gate BELIEVES it is the loader's
/// answer. A config home other accounts can write keeps no record zo can trust
/// (one of them could put consent there), and the report carries that answer
/// rather than the writer's hope (153).
#[test]
#[cfg(unix)]
fn a_trust_record_the_gate_cannot_believe_is_written_and_reported_as_still_gated() {
    use std::os::unix::fs::PermissionsExt as _;
    let scratch = Scratch::new();
    let open = std::fs::Permissions::from_mode(0o777);
    std::fs::set_permissions(scratch.home.path(), open).expect("a home others can write");

    let printed = scratch
        .run(&["add", "repo", "--project", "--trust", "--", "npx"])
        .expect("add project");

    // The name stands in the record …
    assert!(std::fs::read_to_string(scratch.trust_record())
        .expect("trust record")
        .contains("repo"));
    // … and the report says the gate did not take it.
    assert!(printed.contains("counts only while it is what zo wrote there"), "{printed}");
    assert!(!scratch
        .loader()
        .load()
        .expect("load")
        .mcp()
        .servers()
        .contains_key("repo"));
    std::fs::set_permissions(scratch.home.path(), std::fs::Permissions::from_mode(0o700))
        .expect("close the home again");
}

/// `--trust` lasts in a folder without git too: zo writes the name, records
/// what it wrote, and the server loads (153 — before, a folder with no git
/// took no consent, and the report said the server would not load).
#[test]
#[cfg_attr(windows, ignore = "the record of local files is Unix-only: it is trusted by Unix ownership")]
fn a_trust_given_in_a_folder_without_git_lasts() {
    let scratch = Scratch::without_git();

    let printed = scratch
        .run(&["add", "repo", "--project", "--trust", "--", "npx"])
        .expect("add project");

    assert!(std::fs::read_to_string(scratch.trust_record())
        .expect("trust record")
        .contains("repo"));
    assert!(!printed.contains("will not load"), "{printed}");
    assert!(scratch
        .loader()
        .load()
        .expect("load")
        .mcp()
        .servers()
        .contains_key("repo"));
}

/// Consent was given to the server a project `remove` takes away. Left in the
/// record, the name would outlive it — so the name leaves with the server, and
/// the names beside it stay.
#[test]
#[cfg_attr(windows, ignore = "the .zo/trusted-mcp-servers.json allowlist is Unix-only: its provenance gate needs Unix filesystem identities (filesystem_identity returns Unsupported on Windows, runtime/src/config/mod.rs:1714), so on Windows the record is never read and project MCP servers stay gated")]
fn a_project_remove_takes_the_name_out_of_the_trust_record_and_keeps_the_others() {
    let scratch = Scratch::new();
    for name in ["repo", "kept"] {
        scratch
            .run(&["add", name, "--project", "--trust", "--", "npx"])
            .expect("add trusted");
    }

    let report = scratch.json(&["remove", "repo", "--project", "--json"]);

    // The consent itself comes first: what the record holds afterwards.
    let record: Value = serde_json::from_str(
        &std::fs::read_to_string(scratch.trust_record()).expect("trust record"),
    )
    .expect("the record is JSON");
    assert_eq!(record, json!(["kept"]));
    // Then what the report says about it.
    assert_eq!(report["edit"], "removed");
    assert_eq!(report["trustEdit"], "removed");
    assert_eq!(
        report["trustPath"],
        json!(scratch.trust_record().display().to_string())
    );
    let config = scratch.loader().load().expect("load");
    assert!(config.mcp().servers().contains_key("kept"));
}

/// The defect itself: a server added later under the name of one that was
/// removed is not run on the consent given to the removed one.
#[test]
fn a_server_added_under_a_removed_name_is_gated_again() {
    let scratch = Scratch::new();
    scratch.add_trusted("repo");
    scratch
        .run(&["remove", "repo", "--project"])
        .expect("remove project");

    let again = scratch.json(&["add", "repo", "--project", "--json", "--", "uvx", "other"]);

    assert_eq!(again["gated"], json!(true));
    assert!(!scratch
        .loader()
        .load()
        .expect("load")
        .mcp()
        .servers()
        .contains_key("repo"));
}

/// A name the record never held leaves the person's bytes alone, no record is
/// made where none stood, and a user-scope `remove` has no record of its own —
/// the project's is not its to edit.
#[test]
fn a_remove_leaves_the_trust_record_alone_when_the_name_was_never_trusted_there() {
    let scratch = Scratch::new();
    scratch
        .run(&["add", "plain", "--project", "--", "npx"])
        .expect("add project");
    let printed = scratch
        .run(&["remove", "plain", "--project"])
        .expect("remove project");
    assert!(!scratch.trust_record().exists(), "{printed}");
    assert!(!printed.contains("no longer trusted"), "{printed}");

    std::fs::write(scratch.trust_record(), "[\"someone-elses\", \"user\"]\n")
        .expect("seed trust record");
    scratch
        .run(&["add", "plain", "--project", "--", "npx"])
        .expect("add project");
    let report = scratch.json(&["remove", "plain", "--project", "--json"]);
    assert_eq!(report["trustEdit"], "absent");

    scratch.run(&["add", "user", "--", "npx"]).expect("add user");
    let report = scratch.json(&["remove", "user", "--json"]);
    assert_eq!(report["edit"], "removed");
    assert_eq!(report["trustEdit"], Value::Null);
    assert_eq!(
        std::fs::read_to_string(scratch.trust_record()).expect("trust record"),
        "[\"someone-elses\", \"user\"]\n"
    );
}

/// What a person reads when the name came out of the record.
#[test]
fn a_project_remove_says_in_words_that_the_name_came_out_of_the_record() {
    let scratch = Scratch::new();
    scratch.add_trusted("repo");

    let printed = scratch
        .run(&["remove", "repo", "--project"])
        .expect("remove project");

    assert_eq!(
        printed,
        format!(
            "removed repo from {}\nno longer trusted in {}",
            scratch.project_settings().display(),
            scratch.trust_record().display()
        )
    );
}

/// A person can break the record. By then the server is already out of the
/// settings document, so the failure says what was done and what was not — and
/// leaves the record the person wrote as it found it.
#[test]
fn a_project_remove_that_cannot_edit_the_record_says_the_server_is_already_gone() {
    let scratch = Scratch::new();
    scratch.add_trusted("repo");
    let broken = r#"{"repo": true}"#;
    std::fs::write(scratch.trust_record(), broken).expect("a person breaks the record");

    let error = scratch
        .run(&["remove", "repo", "--project"])
        .expect_err("refusal");

    assert!(
        error.contains(&format!(
            "repo was removed from {}",
            scratch.project_settings().display()
        )),
        "{error}"
    );
    assert!(
        error.contains("could not be taken out of the trust record"),
        "{error}"
    );
    assert!(
        !std::fs::read_to_string(scratch.project_settings())
            .expect("project settings")
            .contains("\"repo\""),
        "the settings document still names the server"
    );
    assert_eq!(
        std::fs::read_to_string(scratch.trust_record()).expect("trust record"),
        broken
    );
}

/// A name an older `remove` left in the record has no server to go with, and
/// it would run whatever is added under it next. `remove --project` is the
/// door that takes it out.
#[test]
fn a_project_remove_takes_out_a_name_left_in_the_record_after_its_server_was_gone() {
    let scratch = Scratch::new();
    scratch.leave_a_trusted_name_behind("repo");
    scratch.add_trusted("kept");

    let report = scratch.json(&["remove", "repo", "--project", "--json"]);

    let record: Value = serde_json::from_str(
        &std::fs::read_to_string(scratch.trust_record()).expect("trust record"),
    )
    .expect("the record is JSON");
    assert_eq!(record, json!(["kept"]));
    assert_eq!(report["edit"], "absent");
    assert_eq!(report["trustEdit"], "removed");
    assert_eq!(
        report["trustPath"],
        json!(scratch.trust_record().display().to_string())
    );
    let again = scratch.json(&["add", "repo", "--project", "--json", "--", "uvx", "other"]);
    assert_eq!(again["gated"], json!(true));
}

/// What a person reads then: the server was already gone, and the name came
/// out of the record.
#[test]
fn a_project_remove_of_a_name_only_the_record_held_says_so_in_words() {
    let scratch = Scratch::new();
    scratch.leave_a_trusted_name_behind("repo");

    let printed = scratch
        .run(&["remove", "repo", "--project"])
        .expect("remove project");

    assert_eq!(
        printed,
        format!(
            "repo was already gone from {}\nno longer trusted in {}",
            scratch.project_settings().display(),
            scratch.trust_record().display()
        )
    );
}

/// A name in neither document is still a typo, refused, and the record the
/// person holds is left byte for byte.
#[test]
fn a_project_remove_of_a_name_in_neither_the_settings_nor_the_record_is_still_refused() {
    let scratch = Scratch::new();
    scratch.leave_a_trusted_name_behind("repo");
    let before = std::fs::read_to_string(scratch.trust_record()).expect("trust record");

    let error = scratch
        .run(&["remove", "rpeo", "--project"])
        .expect_err("refusal");

    assert!(error.contains("no MCP server named 'rpeo'"), "{error}");
    assert_eq!(
        std::fs::read_to_string(scratch.trust_record()).expect("trust record"),
        before
    );
}
