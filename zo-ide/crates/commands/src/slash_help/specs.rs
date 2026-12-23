//! Authoritative catalogue of slash commands.
//!
//! Two static datasets:
//!
//! - [`SLASH_COMMAND_SPECS`] — every command the CLI describes, in canonical
//!   display order.
//! - [`LOW_VALUE_DEFERRED_SLASH_COMMANDS`] — commands intentionally hidden
//!   from the default help/suggest surface (low signal, kept for
//!   compatibility).
//!
//! Keeping these tables in one module makes it cheap to audit catalog
//! drift against the registered handlers in `slash_registry`.

use super::SlashCommandSpec;
use core_types::CommandCategory;

pub(super) const SLASH_COMMAND_SPECS: &[SlashCommandSpec] = &[
    SlashCommandSpec {
        name: "help",
        aliases: &[],
        summary: "Show available slash commands",
        argument_hint: None,
        resume_supported: true,
        category: CommandCategory::Session,
    },
    SlashCommandSpec {
        name: "status",
        aliases: &["stats", "summary"],
        summary: "Show current session status",
        argument_hint: None,
        resume_supported: true,
        category: CommandCategory::Session,
    },
    SlashCommandSpec {
        name: "compact",
        aliases: &[],
        summary: "Compact local session history",
        argument_hint: None,
        resume_supported: true,
        category: CommandCategory::Workspace,
    },
    SlashCommandSpec {
        name: "model",
        aliases: &[],
        summary: "Show or switch the active model",
        argument_hint: Some("[model]"),
        resume_supported: false,
        category: CommandCategory::Session,
    },
    SlashCommandSpec {
        name: "permissions",
        aliases: &["sandbox"],
        summary: "Show or switch the active permission mode",
        argument_hint: Some("[read-only|workspace-write|danger-full-access]"),
        resume_supported: false,
        category: CommandCategory::Session,
    },
    SlashCommandSpec {
        name: "clear",
        aliases: &[],
        summary: "Start a fresh local session",
        argument_hint: Some("[--confirm]"),
        resume_supported: true,
        category: CommandCategory::Workspace,
    },
    SlashCommandSpec {
        name: "resume",
        aliases: &[],
        summary: "Load a saved session into the REPL",
        argument_hint: Some("<session-path>"),
        resume_supported: false,
        category: CommandCategory::Session,
    },
    SlashCommandSpec {
        name: "diff",
        aliases: &[],
        summary: "Show git diff for current workspace changes",
        argument_hint: None,
        resume_supported: true,
        category: CommandCategory::Workspace,
    },
    SlashCommandSpec {
        name: "goal",
        aliases: &[],
        summary: "Run a bounded goal loop with typed validation and repair; read-only without --allow-writes unless the session has Full Access",
        argument_hint: Some(
            "[status|verify|pause|resume|clear|history|<goal> (--check <validator>|--until <command>) [--every <duration>] [--no-plan] [--max-turns <n>] [--token-budget <n>] [--allow-writes]]",
        ),
        resume_supported: false,
        category: CommandCategory::Session,
    },
    SlashCommandSpec {
        name: "loop",
        aliases: &[],
        summary: "Create or manage session-local recurring prompt loops; read-only unless the prompt starts with --allow-writes or the session has Full Access",
        argument_hint: Some(
            "[list|status|<count> <prompt>|<prompt>|every <duration> <prompt>|watch <glob> <prompt>|until <command> <prompt>|run|pause|resume|stop]",
        ),
        resume_supported: false,
        category: CommandCategory::Session,
    },
    SlashCommandSpec {
        name: "export",
        aliases: &[],
        summary: "Export the current conversation to a file",
        argument_hint: Some("[file]"),
        resume_supported: true,
        category: CommandCategory::Workspace,
    },
    SlashCommandSpec {
        name: "plan",
        aliases: &[],
        summary: "Toggle or inspect planning mode",
        argument_hint: Some("[on|off]"),
        resume_supported: true,
        category: CommandCategory::Analysis,
    },
    SlashCommandSpec {
        name: "theme",
        aliases: &[],
        summary: "Choose zo's color theme",
        argument_hint: Some("[theme-name]"),
        resume_supported: true,
        category: CommandCategory::Appearance,
    },
    SlashCommandSpec {
        name: "rename",
        aliases: &[],
        summary: "Rename the current session",
        argument_hint: Some("<name>"),
        resume_supported: false,
        category: CommandCategory::Control,
    },
    SlashCommandSpec {
        name: "copy",
        aliases: &[],
        summary: "Copy conversation or output to clipboard",
        argument_hint: Some("[last|all]"),
        resume_supported: true,
        category: CommandCategory::Control,
    },
    SlashCommandSpec {
        name: "context",
        aliases: &[],
        summary: "Show the live context-window breakdown",
        argument_hint: None,
        resume_supported: true,
        category: CommandCategory::Discovery,
    },
    SlashCommandSpec {
        name: "fast",
        aliases: &[],
        summary: "Toggle fast/concise response mode",
        argument_hint: None,
        resume_supported: true,
        category: CommandCategory::Appearance,
    },
    SlashCommandSpec {
        name: "new",
        aliases: &[],
        summary: "Start a new conversation (clear context)",
        argument_hint: None,
        resume_supported: false,
        category: CommandCategory::Session,
    },
    SlashCommandSpec {
        name: "exit",
        aliases: &[],
        summary: "Exit the REPL session",
        argument_hint: None,
        resume_supported: false,
        category: CommandCategory::Control,
    },
    SlashCommandSpec {
        name: "rewind",
        aliases: &[],
        summary: "List or restore workspace checkpoints",
        argument_hint: Some("[<turn> [force]]"),
        resume_supported: false,
        category: CommandCategory::Workspace,
    },
];

pub(super) const LOW_VALUE_DEFERRED_SLASH_COMMANDS: &[&str] = &["rename", "copy"];
