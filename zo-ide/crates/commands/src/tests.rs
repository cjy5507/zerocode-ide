use super::{
    DurationSpec, GoalCommand, GoalOptions, LoopCommand, SlashCommand, WorkspaceRewindAction,
};
use std::time::Duration;

fn parse_error_message(input: &str) -> String {
    SlashCommand::parse(input)
        .expect_err("slash command should be rejected")
        .to_string()
}

#[test]
fn parses_supported_slash_commands() {
    assert_eq!(
        SlashCommand::parse("/goal ship the parser refactor"),
        Ok(Some(SlashCommand::Goal {
            command: GoalCommand::Start {
                goal: "ship the parser refactor".to_string(),
                options: GoalOptions::default(),
            }
        }))
    );
    assert_eq!(
        SlashCommand::parse("/goal"),
        Ok(Some(SlashCommand::Goal {
            command: GoalCommand::Status
        }))
    );
    assert_eq!(
        SlashCommand::parse(
            "/goal \"fix clippy\" --check cargo:clippy --check cargo:test --max-turns 4"
        ),
        Ok(Some(SlashCommand::Goal {
            command: GoalCommand::Start {
                goal: "fix clippy".to_string(),
                options: GoalOptions {
                    checks: vec!["cargo:clippy".to_string(), "cargo:test".to_string()],
                    max_turns: Some(4),
                    token_budget: None,
                    allow_writes: false,
                    no_plan: false,
                    until: None,
                    every: None,
                },
            }
        }))
    );
    assert_eq!(
        SlashCommand::parse("/loop 3 \"check CI status\""),
        Ok(Some(SlashCommand::Loop {
            command: LoopCommand::StartFixedCount {
                count: 3,
                prompt: "check CI status".to_string(),
            }
        }))
    );
    assert_eq!(
        SlashCommand::parse("/loop every 5m \"poll tests\""),
        Ok(Some(SlashCommand::Loop {
            command: LoopCommand::StartInterval {
                every: DurationSpec {
                    duration: Duration::from_secs(300),
                },
                prompt: "poll tests".to_string(),
            }
        }))
    );
    assert_eq!(
        SlashCommand::parse("/loop watch 'crates/**/*.rs' \"rerun checks\""),
        Ok(Some(SlashCommand::Loop {
            command: LoopCommand::StartWatch {
                glob: "crates/**/*.rs".to_string(),
                prompt: "rerun checks".to_string(),
            }
        }))
    );
}

#[test]
fn goal_rejects_unknown_typed_check_at_parse_time() {
    // A `cargo:`/`git:` prefix with a typo must fail fast, not silently become a
    // free-text model rubric (which would strip objective validation from the goal).
    assert!(
        SlashCommand::parse("/goal fix it --check cargo:tests").is_err(),
        "cargo:tests typo must be rejected"
    );
    assert!(
        SlashCommand::parse("/goal fix it --check git:status").is_err(),
        "unknown git: check must be rejected"
    );
    // Known typed checks and free-text rubric labels still parse.
    assert!(SlashCommand::parse("/goal fix it --check cargo:test").is_ok());
    assert!(SlashCommand::parse("/goal fix it --check grep:TODO").is_ok());
    assert!(
        SlashCommand::parse("/goal fix it --check looks-correct").is_ok(),
        "free-text rubric label must still be allowed"
    );
}

/// Every word a person reads after a mistyped `/loop` or `/goal`: the usage
/// line and the command's help block under it.
#[test]
fn a_mistyped_goal_or_loop_answers_word_for_word() {
    assert_eq!(
        parse_error_message("/loop every"),
        concat!(
            "Usage: /loop [list|status [id]|ci|pr|audit [modifiers]|<count> <prompt>|<prompt>|every <duration> <prompt>|watch <glob> <prompt>|until <command> <prompt>|run [id]|pause [id]|resume [id]|stop [id|--all]|clear] (a loop runs read-only unless its prompt starts with --allow-writes or the session has Full Access; presets ci/pr/audit only propose)\n",
            "  Usage            /loop [list|status [id]|ci|pr|audit [modifiers]|<count> <prompt>|<prompt>|every <duration> <prompt>|watch <glob> <prompt>|until <command> <prompt>|run [id]|pause [id]|resume [id]|stop [id|--all]|clear] (a loop runs read-only unless its prompt starts with --allow-writes or the session has Full Access; presets ci/pr/audit only propose)\n",
            "\n",
            "/loop\n",
            "  Summary          Create or manage session-local recurring prompt loops; read-only unless the prompt starts with --allow-writes or the session has Full Access\n",
            "  Usage            /loop [list|status|<count> <prompt>|<prompt>|every <duration> <prompt>|watch <glob> <prompt>|until <command> <prompt>|run|pause|resume|stop]\n",
            "  Category         Session & visibility\n",
            "  Availability    Live session only\n",
            "  Side effect      Reads or updates session state\n",
            "  Risk             Medium: requires live runtime/session state",
        )
    );
    assert_eq!(
        parse_error_message("/goal start"),
        concat!(
            "Usage: /goal [status|verify|pause|resume|clear|history|edit <goal>|<goal> [--check <validator>|--until <command>] [--every <duration>] [--no-plan] [--max-turns <n>] [--token-budget <n>] [--allow-writes]] (a goal runs read-only without --allow-writes unless the session has Full Access)\n",
            "  Usage            /goal [status|verify|pause|resume|clear|history|edit <goal>|<goal> [--check <validator>|--until <command>] [--every <duration>] [--no-plan] [--max-turns <n>] [--token-budget <n>] [--allow-writes]] (a goal runs read-only without --allow-writes unless the session has Full Access)\n",
            "\n",
            "/goal\n",
            "  Summary          Run a bounded goal loop with typed validation and repair; read-only without --allow-writes unless the session has Full Access\n",
            "  Usage            /goal [status|verify|pause|resume|clear|history|<goal> (--check <validator>|--until <command>) [--every <duration>] [--no-plan] [--max-turns <n>] [--token-budget <n>] [--allow-writes]]\n",
            "  Category         Session & visibility\n",
            "  Availability    Live session only\n",
            "  Side effect      Reads or updates session state\n",
            "  Risk             Medium: requires live runtime/session state",
        )
    );
}

#[test]
fn loop_and_goal_prompts_preserve_free_text() {
    // Apostrophes must not be shell-parsed into an "unclosed quote" usage error
    // (the original defect): a loop prompt is taken verbatim.
    assert_eq!(
        SlashCommand::parse("/loop 3 don't stop until tests pass"),
        Ok(Some(SlashCommand::Loop {
            command: LoopCommand::StartFixedCount {
                count: 3,
                prompt: "don't stop until tests pass".to_string(),
            }
        }))
    );
    // Unquoted multi-word prompts work without any quoting.
    assert_eq!(
        SlashCommand::parse("/loop 5 fix the failing test"),
        Ok(Some(SlashCommand::Loop {
            command: LoopCommand::StartFixedCount {
                count: 5,
                prompt: "fix the failing test".to_string(),
            }
        }))
    );
    // Internal spacing and embedded double quotes are preserved verbatim.
    assert_eq!(
        SlashCommand::parse(r#"/loop 2 say "hi"  now"#),
        Ok(Some(SlashCommand::Loop {
            command: LoopCommand::StartFixedCount {
                count: 2,
                prompt: r#"say "hi"  now"#.to_string(),
            }
        }))
    );
    // A single wrapping pair of quotes is stripped for ergonomics.
    assert_eq!(
        SlashCommand::parse("/loop 3 \"check CI status\""),
        Ok(Some(SlashCommand::Loop {
            command: LoopCommand::StartFixedCount {
                count: 3,
                prompt: "check CI status".to_string(),
            }
        }))
    );
    // every/watch keep their structured first token; the prompt stays free text.
    assert_eq!(
        SlashCommand::parse("/loop every 10m don't quit early"),
        Ok(Some(SlashCommand::Loop {
            command: LoopCommand::StartInterval {
                every: DurationSpec {
                    duration: Duration::from_secs(600),
                },
                prompt: "don't quit early".to_string(),
            }
        }))
    );
    assert_eq!(
        SlashCommand::parse("/loop watch src/*.rs don't break it"),
        Ok(Some(SlashCommand::Loop {
            command: LoopCommand::StartWatch {
                glob: "src/*.rs".to_string(),
                prompt: "don't break it".to_string(),
            }
        }))
    );
    // A quoted glob with inner spaces is still honored.
    assert_eq!(
        SlashCommand::parse("/loop watch 'crates/**/*.rs' \"rerun checks\""),
        Ok(Some(SlashCommand::Loop {
            command: LoopCommand::StartWatch {
                glob: "crates/**/*.rs".to_string(),
                prompt: "rerun checks".to_string(),
            }
        }))
    );
    // A goal prompt with an apostrophe must parse (goal shared the same defect).
    assert_eq!(
        SlashCommand::parse("/goal fix the bug it's clearly broken"),
        Ok(Some(SlashCommand::Goal {
            command: GoalCommand::Start {
                goal: "fix the bug it's clearly broken".to_string(),
                options: GoalOptions::default(),
            }
        }))
    );
    // A bare prompt starts dynamic scheduling after its immediate first turn.
    assert_eq!(
        SlashCommand::parse("/loop just keep going"),
        Ok(Some(SlashCommand::Loop {
            command: LoopCommand::StartDynamic {
                prompt: "just keep going".to_string(),
            }
        }))
    );
    // A bare prompt wrapped in one quote pair is unquoted and stays dynamic.
    assert_eq!(
        SlashCommand::parse("/loop \"do the thing\""),
        Ok(Some(SlashCommand::Loop {
            command: LoopCommand::StartDynamic {
                prompt: "do the thing".to_string(),
            }
        }))
    );
}

#[test]
fn parses_workspace_rewind_commands() {
    let parse = |input| {
        SlashCommand::parse(input)
            .expect("parse should succeed")
            .expect("command expected")
    };
    assert_eq!(
        parse("/rewind"),
        SlashCommand::Rewind {
            action: WorkspaceRewindAction::List
        }
    );
    assert_eq!(
        parse("/rewind 12"),
        SlashCommand::Rewind {
            action: WorkspaceRewindAction::Restore {
                turn_index: 12,
                force: false,
            }
        }
    );
    assert_eq!(
        parse("/rewind 12 force"),
        SlashCommand::Rewind {
            action: WorkspaceRewindAction::Restore {
                turn_index: 12,
                force: true,
            }
        }
    );
    for invalid in [
        "/rewind 0",
        "/rewind nope",
        "/rewind 12 forced",
        "/rewind 12 force extra",
    ] {
        let error = SlashCommand::parse(invalid).expect_err("invalid rewind must fail");
        assert_eq!(error.to_string(), "Usage: /rewind [<turn> [force]]");
    }
}

/// The `/loop ci|pr|audit` recipe presets expand to a recurring interval loop
/// with a curated prompt. Each preset carries its default interval, and user
/// modifiers are prepended so the host's leading-flag parser still consumes them.
#[test]
fn loop_recipe_presets_expand_to_recurring_loops() {
    // ci → every 5m, template mentions CI + the digest channel + overnight protocol.
    let ci = SlashCommand::parse("/loop ci")
        .expect("parse should succeed")
        .expect("slash command expected");
    let SlashCommand::Loop {
        command: LoopCommand::StartInterval { every, prompt },
    } = ci
    else {
        panic!("/loop ci must expand to a recurring interval loop");
    };
    assert_eq!(every.duration, Duration::from_secs(300), "ci runs every 5m");
    assert!(prompt.contains("gh run list"), "ci template drives the CI check");
    assert!(
        prompt.contains("channel: \"digest\""),
        "ci records into the digest channel"
    );
    assert!(
        prompt.contains("send_to_user"),
        "the overnight protocol footer is appended"
    );
    assert!(
        prompt.contains("These loops only propose: do not edit files"),
        "presets ask for proposals in every mode, Full Access included"
    );

    // Intervals per preset.
    for (alias, secs) in [("ci", 300), ("pr", 600), ("audit", 1800)] {
        let parsed = SlashCommand::parse(&format!("/loop {alias}"))
            .expect("parse should succeed")
            .expect("slash command expected");
        let SlashCommand::Loop {
            command: LoopCommand::StartInterval { every, .. },
        } = parsed
        else {
            panic!("/loop {alias} must expand to an interval loop");
        };
        assert_eq!(
            every.duration,
            Duration::from_secs(secs),
            "{alias} default interval"
        );
    }
}

/// A preset merges user modifiers (e.g. `--max-runs 10`) BEFORE the template so
/// the host's `split_loop_budget_flags` (leading-flags only) still consumes them.
#[test]
fn loop_preset_merges_user_modifiers_before_the_template() {
    let parsed = SlashCommand::parse("/loop audit --max-runs 10")
        .expect("parse should succeed")
        .expect("slash command expected");
    let SlashCommand::Loop {
        command: LoopCommand::StartInterval { prompt, .. },
    } = parsed
    else {
        panic!("/loop audit must expand to an interval loop");
    };
    assert!(
        prompt.starts_with("--max-runs 10 "),
        "modifiers are prepended so the leading-flag parser consumes them: {prompt}"
    );
    assert!(prompt.contains("Audit the workspace"), "the template follows the modifiers");
}

/// Every `/goal` flag lands in its own option and stays out of the goal's text.
/// `--until` is not here: a goal takes it or `--check`, never both.
#[test]
fn every_goal_flag_is_parsed_into_its_option() {
    assert_eq!(
        SlashCommand::parse(
            "/goal fix the parser --check \"cargo:test\" --max-turns 7 --token-budget 50000 \
             --allow-writes --no-plan --every 30s"
        ),
        Ok(Some(SlashCommand::Goal {
            command: GoalCommand::Start {
                goal: "fix the parser".to_string(),
                options: GoalOptions {
                    checks: vec!["cargo:test".to_string()],
                    max_turns: Some(7),
                    token_budget: Some(50_000),
                    allow_writes: true,
                    no_plan: true,
                    until: None,
                    every: Some(DurationSpec {
                        duration: Duration::from_secs(30),
                    }),
                },
            }
        }))
    );
}

/// `/goal <text> --allow-writes` sets the opt-in flag; an omitted flag defaults
/// to read-only (`false`).
#[test]
fn goal_allow_writes_opt_in_is_parsed() {
    let opted = SlashCommand::parse("/goal make tests pass --check cargo:test --allow-writes")
        .expect("parse should succeed")
        .expect("slash command expected");
    let SlashCommand::Goal {
        command: GoalCommand::Start { goal, options },
    } = opted
    else {
        panic!("expected a goal start command");
    };
    assert_eq!(goal, "make tests pass");
    assert!(options.allow_writes, "--allow-writes sets the opt-in");
    assert_eq!(options.checks, vec!["cargo:test".to_string()]);

    let default = SlashCommand::parse("/goal make tests pass --check cargo:test")
        .expect("parse should succeed")
        .expect("slash command expected");
    let SlashCommand::Goal {
        command: GoalCommand::Start { options, .. },
    } = default
    else {
        panic!("expected a goal start command");
    };
    assert!(
        !options.allow_writes,
        "an omitted --allow-writes defaults to read-only"
    );
}

#[test]
fn any_other_input_is_no_command() {
    for input in ["/status", "fix the failing test"] {
        assert_eq!(SlashCommand::parse(input), Ok(None), "{input:?}");
    }
}
