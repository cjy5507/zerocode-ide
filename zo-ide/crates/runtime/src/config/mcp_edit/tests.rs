//! The writer is only correct if the loader reads back what it wrote. Every
//! test here ends at [`ConfigLoader`] or at [`parse_mcp_server_config`] — never
//! at the bytes, which are an implementation detail of the renderer.

use std::collections::BTreeMap;

use tempfile::TempDir;

use super::*;
use crate::config::ConfigLoader;

fn stdio(command: &str, args: &[&str], env: &[(&str, &str)]) -> McpServerConfig {
    McpServerConfig::Stdio(McpStdioServerConfig {
        command: command.to_string(),
        args: args.iter().map(|arg| (*arg).to_string()).collect(),
        env: env
            .iter()
            .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
            .collect(),
        tool_call_timeout_ms: None,
    })
}

fn http(url: &str) -> McpServerConfig {
    McpServerConfig::Http(McpRemoteServerConfig {
        url: url.to_string(),
        headers: BTreeMap::new(),
        headers_helper: None,
        oauth: None,
        tool_call_timeout_ms: None,
    })
}

/// A settings document written by the writer and read by the loader, in a
/// config home of its own — no environment, no developer's real `~/.zo`.
///
/// The guard is the one `config::tests` measured into existence: `load`
/// reads the process-wide `--settings` cell, and a test that loads while
/// another is setting it sees a document nobody wrote.
fn load_at(home: &TempDir, cwd: &TempDir) -> crate::RuntimeConfig {
    let _stable = crate::config::tests::overrides_stable();
    ConfigLoader::new(cwd.path(), home.path())
        .load()
        .expect("load")
}

#[test]
fn every_transport_survives_a_write_and_a_parse() {
    let dir = tempfile::tempdir().expect("temporary settings dir");
    let path = dir.path().join("settings.json");
    let cases = [
        ("stdio", stdio("npx", &["-y", "server"], &[("TOKEN", "t")])),
        ("http", http("https://example.test/mcp")),
        (
            "sse",
            McpServerConfig::Sse(McpRemoteServerConfig {
                url: "https://example.test/sse".to_string(),
                headers: [("X-Key".to_string(), "v".to_string())].into_iter().collect(),
                headers_helper: Some("helper.sh".to_string()),
                oauth: Some(McpOAuthConfig {
                    client_id: Some("client".to_string()),
                    callback_port: Some(9_999),
                    auth_server_metadata_url: Some("https://auth.test/.well-known".to_string()),
                    xaa: Some(true),
                }),
                tool_call_timeout_ms: Some(90_000),
            }),
        ),
        (
            "ws",
            McpServerConfig::Ws(McpWebSocketServerConfig {
                url: "wss://example.test/ws".to_string(),
                headers: BTreeMap::new(),
                headers_helper: None,
                tool_call_timeout_ms: Some(90_000),
            }),
        ),
        (
            "sdk",
            McpServerConfig::Sdk(McpSdkServerConfig {
                name: "in-process".to_string(),
            }),
        ),
        (
            "proxy",
            McpServerConfig::ManagedProxy(McpManagedProxyServerConfig {
                url: "https://proxy.test".to_string(),
                id: "abc".to_string(),
            }),
        ),
        (
            "timeout",
            McpServerConfig::Stdio(McpStdioServerConfig {
                command: "uvx".to_string(),
                args: Vec::new(),
                env: BTreeMap::new(),
                tool_call_timeout_ms: Some(30_000),
            }),
        ),
    ];
    for (name, config) in &cases {
        assert_eq!(
            write_mcp_server(&home_for(&path), &path, name, config).expect("write"),
            McpEdit::Added,
            "{name} was not added"
        );
    }
    // `commit` already verified each one against the parser; read the whole
    // document once more so the LAST write is proved not to have disturbed the
    // first.
    let contents = std::fs::read_to_string(&path).expect("settings");
    let root = parse_json_object_contents(&path, &contents).expect("parse");
    let servers = root
        .get(mcp_keys::SERVERS)
        .and_then(JsonValue::as_object)
        .expect("mcpServers");
    assert_eq!(servers.len(), cases.len());
    for (name, config) in &cases {
        let parsed = parse_mcp_server_config(
            name,
            servers.get(*name).expect("server"),
            &mcp_server_context(&path, name),
        )
        .expect("parse server");
        assert_eq!(parsed, *config, "{name} came back different");
    }
}

#[test]
fn a_stdio_server_is_written_without_a_transport_tag_and_a_remote_one_with_it() {
    let dir = tempfile::tempdir().expect("temporary settings dir");
    let path = dir.path().join("settings.json");
    write_mcp_server(&home_for(&path), &path, "local", &stdio("npx", &[], &[])).expect("write stdio");
    write_mcp_server(
        &home_for(&path), &path,
        "remote",
        &McpServerConfig::Sse(McpRemoteServerConfig {
            url: "https://example.test/sse".to_string(),
            headers: BTreeMap::new(),
            headers_helper: None,
            oauth: None,
            tool_call_timeout_ms: None,
        }),
    )
    .expect("write sse");
    let contents = std::fs::read_to_string(&path).expect("settings");
    let root = parse_json_object_contents(&path, &contents).expect("parse");
    let servers = root
        .get(mcp_keys::SERVERS)
        .and_then(JsonValue::as_object)
        .expect("mcpServers");
    // The parser infers stdio from the absent `url`, so the tag would be noise.
    assert!(!servers["local"]
        .as_object()
        .expect("object")
        .contains_key(mcp_keys::TYPE));
    // It infers `http` from a `url`, so `sse` has to say so.
    assert_eq!(
        servers["remote"].as_object().expect("object")[mcp_keys::TYPE].as_str(),
        Some(mcp_keys::SSE)
    );
}

#[test]
fn an_edit_keeps_every_other_key_in_the_document() {
    let dir = tempfile::tempdir().expect("temporary settings dir");
    let path = dir.path().join("settings.json");
    std::fs::write(
        &path,
        r#"{"model":"fable","smart":{"autoClassifier":"off"},"mcpServers":{"kept":{"command":"kept"}}}"#,
    )
    .expect("seed settings");
    write_mcp_server(&home_for(&path), &path, "added", &http("https://example.test/mcp")).expect("write");
    let contents = std::fs::read_to_string(&path).expect("settings");
    let root = parse_json_object_contents(&path, &contents).expect("parse");
    assert_eq!(root["model"].as_str(), Some("fable"));
    assert_eq!(
        root["smart"].as_object().expect("smart")["autoClassifier"].as_str(),
        Some("off")
    );
    let servers = root[mcp_keys::SERVERS].as_object().expect("mcpServers");
    assert_eq!(servers.len(), 2);
    assert!(servers.contains_key("kept"));
}

#[test]
fn writing_the_same_definition_twice_reports_no_change_and_a_different_one_replaces() {
    let dir = tempfile::tempdir().expect("temporary settings dir");
    let path = dir.path().join("settings.json");
    let first = stdio("npx", &["one"], &[]);
    assert_eq!(
        write_mcp_server(&home_for(&path), &path, "server", &first).expect("write"),
        McpEdit::Added
    );
    assert_eq!(
        write_mcp_server(&home_for(&path), &path, "server", &first).expect("write"),
        McpEdit::Unchanged
    );
    assert_eq!(
        write_mcp_server(&home_for(&path), &path, "server", &stdio("npx", &["two"], &[])).expect("write"),
        McpEdit::Replaced
    );
}

#[test]
fn removing_a_name_nobody_wrote_is_absent_and_the_last_removal_takes_the_section() {
    let dir = tempfile::tempdir().expect("temporary settings dir");
    let path = dir.path().join("settings.json");
    assert_eq!(
        remove_mcp_server(&home_for(&path), &path, "ghost").expect("remove"),
        McpEdit::Absent
    );
    write_mcp_server(&home_for(&path), &path, "only", &stdio("npx", &[], &[])).expect("write");
    assert_eq!(
        remove_mcp_server(&home_for(&path), &path, "ghost").expect("remove"),
        McpEdit::Absent
    );
    assert_eq!(
        remove_mcp_server(&home_for(&path), &path, "only").expect("remove"),
        McpEdit::Removed
    );
    let contents = std::fs::read_to_string(&path).expect("settings");
    let root = parse_json_object_contents(&path, &contents).expect("parse");
    assert!(!root.contains_key(mcp_keys::SERVERS));
}

/// The round trip the whole unit stands on, at the scope a person picks: what
/// the writer put in `settings.json` is what `ConfigLoader` hands a session.
#[test]
fn what_the_writer_wrote_is_what_the_loader_loads_in_the_user_scope() {
    let home = tempfile::tempdir().expect("config home");
    let cwd = tempfile::tempdir().expect("workspace");
    let path = home.path().join("settings.json");
    let expected = stdio("npx", &["-y", "@modelcontextprotocol/server-everything"], &[
        ("EXAMPLE_TOKEN", "fixture-value"),
    ]);
    write_mcp_server(home.path(), &path, "everything", &expected).expect("write");
    write_mcp_server(home.path(), &path, "remote", &http("https://example.test/mcp")).expect("write");

    let config = load_at(&home, &cwd);
    let servers = config.mcp().servers();
    assert_eq!(servers["everything"].config, expected);
    assert_eq!(servers["everything"].scope, crate::ConfigSource::User);
    assert_eq!(servers["remote"].config, http("https://example.test/mcp"));

    remove_mcp_server(home.path(), &path, "everything").expect("remove");
    let config = load_at(&home, &cwd);
    assert!(!config.mcp().servers().contains_key("everything"));
    assert!(config.mcp().servers().contains_key("remote"));
}

/// A project-scoped server is behind the supply-chain gate, and stays there
/// until an operator-authored document opts the project in. Both sides of that
/// gate are the writer's business: the name it wrote has to be findable either
/// way, or `zo mcp add --project` writes into a hole.
#[test]
fn a_project_scoped_server_is_gated_until_the_operator_opts_the_project_in() {
    let home = tempfile::tempdir().expect("config home");
    let cwd = tempfile::tempdir().expect("workspace");
    let path = cwd.path().join(".zo").join("settings.json");
    let expected = http("https://example.test/mcp");
    write_mcp_server(home.path(), &path, "repo-server", &expected).expect("write");

    let config = load_at(&home, &cwd);
    assert!(!config.mcp().servers().contains_key("repo-server"));
    let untrusted = config.mcp().untrusted_project_servers();
    assert_eq!(untrusted.len(), 1);
    assert_eq!(untrusted[0].name, "repo-server");
    assert_eq!(untrusted[0].path, path);

    std::fs::write(
        home.path().join("settings.json"),
        r#"{"enableAllProjectMcpServers":true}"#,
    )
    .expect("opt in");
    let config = load_at(&home, &cwd);
    assert_eq!(config.mcp().servers()["repo-server"].config, expected);
    assert_eq!(
        config.mcp().servers()["repo-server"].scope,
        crate::ConfigSource::Project
    );
}

#[test]
fn a_document_that_is_not_an_object_is_refused_before_anything_is_written() {
    let dir = tempfile::tempdir().expect("temporary settings dir");
    let path = dir.path().join("settings.json");
    std::fs::write(&path, "[]").expect("seed settings");
    let error = write_mcp_server(&home_for(&path), &path, "server", &stdio("npx", &[], &[])).expect_err("refusal");
    assert!(
        error.to_string().contains("must be a JSON object"),
        "{error}"
    );
    assert_eq!(std::fs::read_to_string(&path).expect("settings"), "[]");
}

#[test]
fn an_mcp_servers_section_that_is_not_an_object_is_refused() {
    let dir = tempfile::tempdir().expect("temporary settings dir");
    let path = dir.path().join("settings.json");
    std::fs::write(&path, r#"{"mcpServers":[]}"#).expect("seed settings");
    let error = write_mcp_server(&home_for(&path), &path, "server", &stdio("npx", &[], &[])).expect_err("refusal");
    assert!(error.to_string().contains(mcp_keys::SERVERS), "{error}");
}

/// The file may hold an `env` block, so it is the owner's alone.
#[cfg(unix)]
#[test]
fn the_written_document_is_owner_only() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = tempfile::tempdir().expect("temporary settings dir");
    let path = dir.path().join("nested").join("settings.json");
    write_mcp_server(&home_for(&path), &path, "server", &stdio("npx", &[], &[("TOKEN", "t")])).expect("write");
    let mode = std::fs::metadata(&path).expect("metadata").permissions().mode();
    assert_eq!(mode & 0o777, 0o600, "mode was {:o}", mode & 0o777);
}

// --- the project's trust record ----------------------------------------

/// The other half of `zo mcp add --project --trust`: a name in the record is
/// consent for exactly that server. Its sibling in the same document stays
/// gated, and the writer lands on the file the loader reads rather than
/// joining a `.zo` of its own.
#[test]
#[cfg_attr(windows, ignore = "the .zo/trusted-mcp-servers.json allowlist is Unix-only: its provenance gate needs Unix filesystem identities (filesystem_identity returns Unsupported on Windows, runtime/src/config/mod.rs:1714), so on Windows the record is never read and project MCP servers stay gated")]
fn a_trusted_name_un_gates_exactly_that_project_server() {
    let home = tempfile::tempdir().expect("config home");
    let cwd = tempfile::tempdir().expect("workspace");
    let settings = cwd.path().join(".zo").join("settings.json");
    let expected = http("https://example.test/mcp");
    write_mcp_server(home.path(), &settings, "consented", &expected).expect("write");
    write_mcp_server(home.path(), &settings, "sibling", &stdio("npx", &[], &[])).expect("write");

    let record = ConfigLoader::new(cwd.path(), home.path()).trusted_mcp_servers_path();
    assert_eq!(
        trust_mcp_server(home.path(), &record, "consented").expect("trust"),
        McpEdit::Added
    );

    let config = load_at(&home, &cwd);
    assert_eq!(config.mcp().servers()["consented"].config, expected);
    assert!(!config.mcp().servers().contains_key("sibling"));
    let untrusted = config.mcp().untrusted_project_servers();
    assert_eq!(untrusted.len(), 1);
    assert_eq!(untrusted[0].name, "sibling");
}

/// Consent is a set of names. The record is created where nothing stood, the
/// names a person put there — once they record the file as theirs — stay in
/// the order they wrote them, and recording one twice is not a second entry.
/// Only where zo keeps its record of local files: elsewhere `trust` is
/// refused (`trusting_where_no_record_is_kept_is_refused_and_writes_nothing`).
#[cfg(unix)]
#[test]
fn trusting_a_name_twice_is_unchanged_and_the_names_already_there_survive() {
    let dir = tempfile::tempdir().expect("temporary project dir");
    let record = dir
        .path()
        .join(".zo")
        .join(mcp_keys::TRUSTED_SERVERS_FILE);
    assert_eq!(
        trust_mcp_server(&home_for(&record), &record, "first").expect("trust"),
        McpEdit::Added,
        "the record is written even where no .zo directory stood"
    );
    let by_hand = "[\"first\",\"handwritten\"]";
    std::fs::write(&record, by_hand).expect("a person edits the record");
    // Edited by hand, the record is not what zo wrote: zo does not write into
    // it until the person records it as theirs (153).
    let refused = trust_mcp_server(&home_for(&record), &record, "second")
        .expect_err("a record edited by hand is not zo's to add to");
    assert!(refused.to_string().contains("zo settings trust-local"), "{refused}");
    let real = record.canonicalize().expect("canonical");
    crate::config::local_record::remember(&home_for(&record), &real, by_hand.as_bytes())
        .expect("the person records it");
    assert_eq!(
        trust_mcp_server(&home_for(&record), &record, "second").expect("trust"),
        McpEdit::Added
    );
    assert_eq!(
        trust_mcp_server(&home_for(&record), &record, "second").expect("trust"),
        McpEdit::Unchanged
    );
    let names = parse_trusted_mcp_server_names(
        &record,
        &std::fs::read_to_string(&record).expect("trust record"),
    )
    .expect("parse");
    assert_eq!(names, ["first", "handwritten", "second"]);
}

/// Where zo keeps no record of local files, the loader reads a folder's trust
/// record as the repository's, so a name written there would run nothing:
/// `trust` is refused before anything is written — no `.zo` is made, a record
/// a person wrote stays as they wrote it, nothing is recorded — and the
/// refusal names the way that works there first.
#[cfg(windows)]
#[test]
fn trusting_where_no_record_is_kept_is_refused_and_writes_nothing() {
    let dir = tempfile::tempdir().expect("temporary project dir");
    let zo = dir.path().join(".zo");
    let record = zo.join(mcp_keys::TRUSTED_SERVERS_FILE);
    let refused = trust_mcp_server(&home_for(&record), &record, "first")
        .expect_err("no record is kept here");
    assert!(
        refused
            .to_string()
            .starts_with("to run first on this system, add it to your own settings instead"),
        "{refused}"
    );
    assert!(!zo.exists(), "trusting created {}", zo.display());

    std::fs::create_dir_all(&zo).expect("project config dir");
    let by_hand = "[\"first\"]";
    std::fs::write(&record, by_hand).expect("a person writes the record");
    for name in ["first", "second"] {
        trust_mcp_server(&home_for(&record), &record, name)
            .expect_err("refused whatever the record holds");
    }
    assert_eq!(
        std::fs::read_to_string(&record).expect("trust record"),
        by_hand
    );
    assert!(
        !home_for(&record)
            .join(crate::config::local_record::RECORD_FILE)
            .exists(),
        "nothing is recorded"
    );
}

#[test]
fn a_trust_record_that_is_not_an_array_of_names_is_refused_before_anything_is_written() {
    let dir = tempfile::tempdir().expect("temporary project dir");
    let record = dir.path().join(mcp_keys::TRUSTED_SERVERS_FILE);
    for (seeded, complaint) in [
        (r#"{"mcpServers":{}}"#, "JSON array"),
        ("[1]", "must be strings"),
    ] {
        std::fs::write(&record, seeded).expect("seed record");
        let error = trust_mcp_server(&home_for(&record), &record, "name").expect_err("refusal");
        assert!(error.to_string().contains(complaint), "{error}");
        assert_eq!(
            std::fs::read_to_string(&record).expect("trust record"),
            seeded
        );
    }
}

/// A name another local account could append is a server this one would run.
#[cfg(unix)]
#[test]
fn the_trust_record_is_owner_only() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = tempfile::tempdir().expect("temporary project dir");
    let record = dir
        .path()
        .join(".zo")
        .join(mcp_keys::TRUSTED_SERVERS_FILE);
    trust_mcp_server(&home_for(&record), &record, "consented").expect("trust");
    let mode = std::fs::metadata(&record)
        .expect("metadata")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600, "mode was {:o}", mode & 0o777);
}

/// Consent was given to one server. When that server goes, its name goes with
/// it — and only its name: the others stay in the person's order, and the
/// record stays owner-only.
#[test]
fn untrusting_takes_out_exactly_that_name_and_keeps_the_rest_owner_only() {
    let dir = tempfile::tempdir().expect("temporary project dir");
    let record = dir
        .path()
        .join(".zo")
        .join(mcp_keys::TRUSTED_SERVERS_FILE);
    consented_to(&record, &["first", "gone", "last"]);

    assert_eq!(
        untrust_mcp_server(&home_for(&record), &record, "gone").expect("untrust"),
        McpEdit::Removed
    );

    let names = parse_trusted_mcp_server_names(
        &record,
        &std::fs::read_to_string(&record).expect("trust record"),
    )
    .expect("parse");
    assert_eq!(names, ["first", "last"]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&record)
            .expect("metadata")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "mode was {:o}", mode & 0o777);
    }
}

/// Where zo keeps no record of local files a project remove takes its name
/// out without asking the record ([`untrust_unrecorded`]). Two removals from
/// one record take turns: the second waits on the first's lock and takes its
/// name out of what the first left, so neither writes the other's name back.
/// A record that a writer without the lock edits, or that goes, while a
/// removal is between its read and its write is left as it stands — not
/// written over, not made again.
#[test]
fn removals_where_no_record_is_kept_take_turns_and_write_over_nothing() {
    let dir = tempfile::tempdir().expect("temporary project dir");
    let record = dir
        .path()
        .join(".zo")
        .join(mcp_keys::TRUSTED_SERVERS_FILE);
    let record = record.as_path();
    std::fs::create_dir_all(record.parent().expect("the record's .zo")).expect("project config dir");
    std::fs::write(record, r#"["first","second","kept"]"#).expect("seed record");
    let names_now = || {
        parse_trusted_mcp_server_names(
            record,
            &std::fs::read_to_string(record).expect("trust record"),
        )
        .expect("parse")
    };

    // The first removal is between its read and its write when the second
    // starts; the pause only holds it there long enough for the second to
    // arrive.
    let (inside, first_is_inside) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        let first = scope.spawn(move || {
            untrust_unrecorded(record, "first", &mut || {
                inside.send(()).expect("the test waits for this");
                std::thread::sleep(std::time::Duration::from_millis(200));
            })
        });
        first_is_inside.recv().expect("the first removal read the record");
        assert_eq!(
            untrust_unrecorded(record, "second", &mut || {}).expect("second removal"),
            McpEdit::Removed
        );
        assert_eq!(
            first.join().expect("first thread").expect("first removal"),
            McpEdit::Removed
        );
    });
    assert_eq!(names_now(), ["kept"], "a removal wrote the other's name back");

    let edited = r#"["kept","added by hand"]"#;
    std::fs::write(record, r#"["kept"]"#).expect("seed record");
    let error = untrust_unrecorded(record, "kept", &mut || {
        std::fs::write(record, edited).expect("a person edits the record");
    })
    .expect_err("an edit made meanwhile");
    assert!(error.to_string().contains("try again"), "{error}");
    assert_eq!(
        std::fs::read_to_string(record).expect("trust record"),
        edited
    );

    let error = untrust_unrecorded(record, "kept", &mut || {
        std::fs::remove_file(record).expect("the record goes");
    })
    .expect_err("a record gone meanwhile");
    assert!(error.to_string().contains("try again"), "{error}");
    assert!(!record.exists(), "the record was made again");
    assert!(
        !record.with_extension("json.lock").exists(),
        "the lock was left behind"
    );
}

/// A name that was never trusted leaves the person's bytes as they wrote them,
/// and where there is no record there is nothing to take a name out of — so no
/// record, and no `.zo`, appears.
#[test]
fn untrusting_a_name_never_trusted_writes_nothing_and_creates_no_record() {
    let dir = tempfile::tempdir().expect("temporary project dir");
    let zo = dir.path().join(".zo");
    let record = zo.join(mcp_keys::TRUSTED_SERVERS_FILE);
    assert_eq!(
        untrust_mcp_server(&home_for(&record), &record, "ghost").expect("untrust"),
        McpEdit::Absent
    );
    assert!(!zo.exists(), "untrusting created {}", zo.display());

    std::fs::create_dir_all(&zo).expect("project config dir");
    let handwritten = "[ \"kept\" ]\n";
    std::fs::write(&record, handwritten).expect("a person writes the record");
    assert_eq!(
        untrust_mcp_server(&home_for(&record), &record, "ghost").expect("untrust"),
        McpEdit::Absent
    );
    assert_eq!(
        std::fs::read_to_string(&record).expect("trust record"),
        handwritten
    );
}

/// The same grammar as `trust`: a record that is not an array of names is
/// refused, not rewritten.
#[test]
fn untrusting_from_a_record_that_is_not_an_array_of_names_is_refused_before_anything_is_written() {
    let dir = tempfile::tempdir().expect("temporary project dir");
    let record = dir.path().join(mcp_keys::TRUSTED_SERVERS_FILE);
    let seeded = r#"{"name":"name"}"#;
    std::fs::write(&record, seeded).expect("seed record");
    let error = untrust_mcp_server(&home_for(&record), &record, "name").expect_err("refusal");
    assert!(error.to_string().contains("JSON array"), "{error}");
    assert_eq!(
        std::fs::read_to_string(&record).expect("trust record"),
        seeded
    );
}

/// A record a person edited by hand may name a server twice. Consent goes with
/// every copy, or the name would still run what is added under it next.
#[test]
fn untrusting_a_name_takes_out_every_copy_of_it() {
    let dir = tempfile::tempdir().expect("temporary project dir");
    let record = dir.path().join(mcp_keys::TRUSTED_SERVERS_FILE);
    std::fs::write(&record, r#"["twice","kept","twice"]"#).expect("a person writes the record");

    assert_eq!(
        untrust_mcp_server(&home_for(&record), &record, "twice").expect("untrust"),
        McpEdit::Removed
    );

    let names = parse_trusted_mcp_server_names(
        &record,
        &std::fs::read_to_string(&record).expect("trust record"),
    )
    .expect("parse");
    assert_eq!(names, ["kept"]);
}

/// The point of taking the name out: a server added later under it is gated
/// again. The loader says so, not the writer — and after the last name has
/// gone the loader still reads the record it left behind.
#[test]
#[cfg_attr(windows, ignore = "the .zo/trusted-mcp-servers.json allowlist is Unix-only: its provenance gate needs Unix filesystem identities (filesystem_identity returns Unsupported on Windows, runtime/src/config/mod.rs:1714), so on Windows the record is never read and project MCP servers stay gated")]
fn an_untrusted_name_gates_the_next_server_added_under_it() {
    let home = tempfile::tempdir().expect("config home");
    let cwd = tempfile::tempdir().expect("workspace");
    let settings = cwd.path().join(".zo").join("settings.json");
    let record = ConfigLoader::new(cwd.path(), home.path()).trusted_mcp_servers_path();
    write_mcp_server(home.path(), &settings, "consented", &stdio("npx", &[], &[])).expect("write");
    trust_mcp_server(home.path(), &record, "consented").expect("trust");
    assert!(load_at(&home, &cwd)
        .mcp()
        .servers()
        .contains_key("consented"));

    remove_mcp_server(home.path(), &settings, "consented").expect("remove");
    assert_eq!(
        untrust_mcp_server(home.path(), &record, "consented").expect("untrust"),
        McpEdit::Removed
    );

    // The same name, a different command: what a later `add` could bring.
    write_mcp_server(home.path(), &settings, "consented", &stdio("uvx", &["other"], &[])).expect("write");
    let config = load_at(&home, &cwd);
    assert!(!config.mcp().servers().contains_key("consented"));
    let untrusted = config.mcp().untrusted_project_servers();
    assert_eq!(untrusted.len(), 1);
    assert_eq!(untrusted[0].name, "consented");
}

/// The trust record at `record` holding `names`, as a person who consented to
/// each one leaves it: through `trust` where zo keeps its record of local
/// files; where it keeps none `trust` is refused, so the names are written as
/// a person writes them.
fn consented_to(record: &std::path::Path, names: &[&str]) {
    if crate::config::can_tell_persons_own_settings_file() {
        for name in names {
            trust_mcp_server(&home_for(record), record, name).expect("trust");
        }
        return;
    }
    std::fs::create_dir_all(record.parent().expect("the record's .zo"))
        .expect("project config dir");
    std::fs::write(record, serde_json::to_string(names).expect("names"))
        .expect("a person writes the record");
}

/// The config home a test's record is kept in: beside the `.zo` folder it
/// writes in, inside the test's own folder — never the person's.
fn home_for(path: &std::path::Path) -> std::path::PathBuf {
    path.parent()
        .and_then(std::path::Path::parent)
        .map_or_else(|| path.to_path_buf(), |folder| folder.join("home"))
}
