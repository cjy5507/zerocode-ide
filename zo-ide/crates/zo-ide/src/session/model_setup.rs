//! The foreground selection and the optional default for a delegated call.

use crate::effort::Effort;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SelectionScope {
    Session,
    #[default]
    NewSessions,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ModelSetup {
    /// Selecting only a helper must not pin a previously automatic lead.
    pub chose_lead: bool,
    pub chose_helper: bool,
    pub model: String,
    pub effort: Effort,
    pub helper: Option<tools::HelperModel>,
    pub scope: SelectionScope,
}

impl ModelSetup {
    pub(crate) fn summary(&self) -> String {
        let scope = match self.scope {
            SelectionScope::Session => "this chat only",
            SelectionScope::NewSessions => "this chat and new chats",
        };
        let helper = self.helper.as_ref().map_or_else(
            || "automatic".to_owned(),
            |choice| {
                format!(
                    "{} {}",
                    choice.model,
                    choice.effort.as_deref().unwrap_or("auto")
                )
            },
        );
        let lead = format!("Lead {} {}", self.model, self.effort.canonical());
        match (self.chose_lead, self.chose_helper) {
            (true, true) => format!("{lead} · Sidekick {helper} · {scope}"),
            (true, false) => format!("{lead} · {scope}"),
            (false, true) => format!("Sidekick {helper} · {scope}"),
            (false, false) => format!("Save scope · {scope}"),
        }
    }
}
