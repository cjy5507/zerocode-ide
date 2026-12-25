//! The foreground selection and the optional default for a delegated call.

use crate::effort::Effort;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SelectionScope {
    Session,
    #[default]
    NewSessions,
}

/// What of the lead was picked, the lesser first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum LeadChoice {
    /// Nothing: selecting only a helper must not pin an automatic lead.
    Kept,
    /// Its effort alone: the model is neither pinned nor saved.
    Effort,
    Model,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ModelSetup {
    pub chose_lead: LeadChoice,
    pub chose_helper: bool,
    pub model: String,
    pub effort: Effort,
    pub helper: Option<tools::HelperModel>,
    pub scope: SelectionScope,
    /// The third role (v2 PR 5): the advisor model an `Advisor` call asks
    /// (`advisorModel`), `None` for advice off.
    pub chose_advisor: bool,
    pub advisor: Option<tools::HelperModel>,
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
        let lead = match self.chose_lead {
            LeadChoice::Kept => None,
            LeadChoice::Effort => Some(format!("Effort {}", self.effort.canonical())),
            LeadChoice::Model => Some(format!("Lead {} {}", self.model, self.effort.canonical())),
        };
        let advisor = self.advisor.as_ref().map_or_else(
            || "off".to_owned(),
            |choice| format!("{} {}", choice.model, choice.effort.as_deref().unwrap_or("auto")),
        );
        let chosen: Vec<String> = [
            lead,
            self.chose_helper.then(|| format!("Sidekick {helper}")),
            self.chose_advisor.then(|| format!("Advisor {advisor}")),
        ]
        .into_iter()
        .flatten()
        .collect();
        if chosen.is_empty() {
            format!("Save scope · {scope}")
        } else {
            format!("{} · {scope}", chosen.join(" · "))
        }
    }
}
