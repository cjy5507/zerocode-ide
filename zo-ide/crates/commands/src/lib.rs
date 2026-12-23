mod goal_checks;
mod goal_flags;
mod prompt_commands;
mod slash_commands;

pub use goal_checks::GoalCheck;
pub use slash_commands::{
    DurationSpec, GoalCommand, GoalOptions, LoopCommand, SlashCommand, SlashCommandParseError,
    WorkspaceRewindAction,
};
pub use prompt_commands::{
    discover_prompt_commands, find_prompt_command, InlineShellGate, PromptCommandDef,
    PromptCommandScope, RenderedPrompt, WorkspaceTrust,
};

#[cfg(test)]
mod tests;
