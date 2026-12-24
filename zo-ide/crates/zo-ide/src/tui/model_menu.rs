//! The marks model picker. Catalog discovery runs at open, and filtering
//! changes the rows. Cursor and effort changes only update the selected detail.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::fmt::Write as _;

use super::ansi::{Line, Span, Style};
use super::models::IndexedChoice;
use super::view::{Picker, PickerNoteEffort, PickerRow};
use crate::effort::Effort;
use crate::session::model_setup::{LeadChoice, ModelSetup, SelectionScope};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Lead,
    Helper,
    /// The model an `Advisor` call asks (v2 PR 5).
    Advisor,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Row {
    /// The advisor's first row, and its default: no advice.
    Off,
    Automatic,
    Model(usize),
}

pub(super) enum Action {
    Stay,
    Close,
    Apply(ModelSetup),
    Note(String),
}

pub(super) struct ModelMenu {
    pub(super) view: Picker,
    pub(super) focus_style: Style,
    models: Vec<IndexedChoice>,
    recent_count: usize,
    provider_quotas: Vec<(api::ProviderKind, Option<u8>)>,
    visible: Vec<Row>,
    query: String,
    draft: ModelSetup,
    initial: ModelSetup,
    role: Role,
    helpers_available: bool,
    width: usize,
    details: bool,
    /// The providers whose list has not answered yet (t-148834): their
    /// shipped rows are not offered, and the title says their list is coming.
    waiting: Vec<&'static str>,
    /// The arrows moved the cursor since the rows were laid out: Tab then
    /// takes the row it is on, as Enter would. Unmoved, Tab takes nothing, so
    /// a role whose model is not listed is not overwritten by row 0.
    browsed: bool,
}

impl ModelMenu {
    pub(super) fn new(
        mut models: Vec<IndexedChoice>,
        initial: ModelSetup,
        recent: &[String],
        helpers_available: bool,
        width: usize,
    ) -> Self {
        // Order only on opening. Current selections and models actually used
        // in this process come first. Each provider keeps its catalog order.
        let rank = |id: &str| {
            std::iter::once(initial.model.as_str())
                .chain(initial.helper.iter().map(|helper| helper.model.as_str()))
                .chain(initial.advisor.iter().map(|advisor| advisor.model.as_str()))
                .chain(recent.iter().rev().map(String::as_str))
                .position(|used| used.eq_ignore_ascii_case(id))
        };
        let recent_count = models.iter().filter(|entry| rank(&entry.choice.id).is_some()).count();
        models.sort_by_cached_key(|entry| match rank(&entry.choice.id) {
            Some(at) => (false, at, ""),
            None => (true, 0, entry.provider),
        });
        let mut provider_quotas: Vec<(api::ProviderKind, Option<u8>)> = Vec::new();
        for entry in &models {
            if let Some(kind) = entry.provider_kind {
                if !provider_quotas.iter().any(|(k, _)| *k == kind) {
                    let pct = crate::usage::for_provider(kind)
                        .tightest()
                        .and_then(|window| window.remaining_percent);
                    provider_quotas.push((kind, pct));
                }
            }
        }
        let mut menu = Self {
            focus_style: super::palette::model_selection_style(),
            view: Picker {
                title: String::new(),
                title_style: Style::new().bold(),
                note: String::new(),
                note_effort: None,
                rows: Vec::new(),
                selected: 0,
                footer: String::new(),
                preview: Vec::new(),
                highlight_selected_row: false,
            },
            models,
            recent_count,
            provider_quotas,
            visible: Vec::new(),
            query: String::new(),
            draft: initial.clone(),
            initial,
            role: Role::Lead,
            helpers_available,
            width,
            details: false,
            waiting: Vec::new(),
            browsed: false,
        };
        menu.resize(width);
        menu.filter();
        menu
    }

    /// Name the providers whose list is still coming, in the title.
    pub(super) fn waiting_for(mut self, providers: Vec<&'static str>) -> Self {
        self.waiting = providers;
        self.refresh();
        self
    }

    pub(super) fn resize(&mut self, width: usize) {
        self.width = width;
        self.view.footer = if width < 60 {
            "Enter apply  Esc cancel  Tab role  ? keys"
        } else if width < 80 {
            "Enter apply  Esc cancel  Tab role  ←→ effort  ^S scope  ?"
        } else {
            "↑↓ model  ←→ effort  Tab role  Ctrl+S scope  ? info  Enter apply  Esc cancel"
        }
        .into();
        if self.details {
            self.refresh();
        }
    }

    fn role_model(&self) -> Option<&str> {
        match self.role {
            Role::Lead => Some(&self.draft.model),
            Role::Helper => self.draft.helper.as_ref().map(|h| h.model.as_str()),
            Role::Advisor => self.draft.advisor.as_ref().map(|a| a.model.as_str()),
        }
    }

    /// The role's own `{model, effort}` choice — the helper's or the advisor's.
    fn role_choice(&mut self) -> Option<&mut Option<tools::HelperModel>> {
        match self.role {
            Role::Lead => None,
            Role::Helper => Some(&mut self.draft.helper),
            Role::Advisor => Some(&mut self.draft.advisor),
        }
    }

    fn filter(&mut self) {
        self.browsed = false;
        let query = self.query.trim().to_lowercase();
        self.visible.clear();
        self.view.rows.clear();
        if self.role == Role::Advisor && (query.is_empty() || "off".contains(&query)) {
            self.visible.push(Row::Off);
            self.view.rows.push(PickerRow { label: "Off".into(), ..PickerRow::default() });
        }
        if self.role != Role::Lead && (query.is_empty() || "automatic".contains(&query)) {
            self.visible.push(Row::Automatic);
            let (label, description) = if self.role == Role::Helper {
                ("Automatic delegation", "router picks eligible helper")
            } else {
                ("Automatic", "")
            };
            self.view.rows.push(PickerRow { label: label.into(), description: description.into(), ..PickerRow::default() });
        }
        let active = match self.role {
            Role::Lead => Some(self.initial.model.as_str()),
            Role::Helper => self.initial.helper.as_ref().map(|h| h.model.as_str()),
            Role::Advisor => self.initial.advisor.as_ref().map(|a| a.model.as_str()),
        };
        // An advisor at another provider than the lead's reads this whole
        // conversation there: the row says so (PLAN 1-3).
        let lead_provider = self
            .models
            .iter()
            .find(|entry| entry.choice.id.eq_ignore_ascii_case(&self.draft.model))
            .map(|entry| entry.provider);
        let lead_rank = (self.role == Role::Advisor)
            .then(|| api::declared_model_class(&self.draft.model).map(model_class_rank))
            .flatten();
        for (index, entry) in self.models.iter().enumerate() {
            let item = &entry.choice;
            if !entry.search.contains(&query) {
                continue;
            }
            self.visible.push(Row::Model(index));
            let mut label = item.id.clone();
            if active.is_some_and(|m| m.eq_ignore_ascii_case(&item.id)) {
                label.push_str(" (current)");
            }
            if self.role == Role::Advisor {
                if lead_provider.is_some_and(|lead| lead != entry.provider) {
                    label.push_str("  ·  another provider — the conversation goes there too");
                }
                if let (Some(lead), Some(candidate)) = (
                    lead_rank,
                    api::declared_model_class(&item.id).map(model_class_rank),
                ) {
                    if candidate < lead {
                        label.push_str("  ·  lower tier than lead");
                    }
                }
            }
            let description = self.row_description(index, entry);
            self.view.rows.push(PickerRow { label, description, ..PickerRow::default() });
        }
        self.view.selected = self
            .visible
            .iter()
            .position(|row| match row {
                Row::Automatic if self.role == Role::Advisor => self
                    .role_model()
                    .is_some_and(|id| id.eq_ignore_ascii_case(core_types::tool_names::ADVISOR_AUTO)),
                Row::Off | Row::Automatic => self.role_model().is_none(),
                Row::Model(i) => self
                    .role_model()
                    .is_some_and(|id| self.models[*i].choice.id.eq_ignore_ascii_case(id)),
            })
            // The role's model has no row: its provider's list has not come,
            // or no longer names it. Until the person types or moves, the
            // cursor stands on no row, so an effort step or Enter keeps that
            // model instead of taking the first row's.
            .unwrap_or(if query.is_empty() { self.visible.len() } else { 0 });
        self.refresh();
    }

    fn row_description(&self, index: usize, entry: &IndexedChoice) -> String {
        let mut parts = Vec::new();
        if !entry.inline_meta.is_empty() {
            parts.push(entry.inline_meta.clone());
        }
        if let Some(pct) = entry.provider_kind.and_then(|kind| {
            self.provider_quotas
                .iter()
                .find_map(|(k, pct)| (*k == kind).then_some(*pct))
                .flatten()
        }) {
            parts.push(format!("{pct}% left"));
        }
        if index < self.recent_count {
            parts.push("Recent".to_string());
        }
        parts.join(" · ")
    }

    fn selected(&self) -> Option<Row> {
        self.visible.get(self.view.selected).copied()
    }

    /// The model an effort step is for: the row's under the cursor, or with
    /// the cursor on none the one the role has.
    fn selected_effective_id(&self) -> Option<&str> {
        match self.selected() {
            Some(Row::Model(i)) => Some(self.models[i].choice.id.as_str()),
            Some(Row::Off | Row::Automatic) => None,
            None => self.role_model(),
        }
    }

    fn take_row(&mut self) -> Result<(), String> {
        match self.selected() {
            None if self.visible.is_empty() => return Err("No matching models".into()),
            None => {}
            Some(Row::Off) => self.draft.advisor = None,
            Some(Row::Automatic) if self.role == Role::Advisor => {
                choose(&mut self.draft.advisor, core_types::tool_names::ADVISOR_AUTO);
            }
            Some(Row::Automatic) => self.draft.helper = None,
            Some(Row::Model(i)) => {
                let model = self.models[i].choice.id.clone();
                match self.role_choice() {
                    None => self.draft.model = model,
                    Some(slot) => choose(slot, &model),
                }
            }
        }
        Ok(())
    }

    fn adjust_effort(&mut self, forward: bool) {
        if self.take_row().is_err() {
            return;
        }
        let effective_id = self.selected_effective_id().map(str::to_owned);
        if self.role == Role::Lead {
            let levels = lead_efforts_for(effective_id.as_deref());
            let target = match (self.draft.effort.level(), effective_id.as_deref()) {
                (Some(level), Some(id)) if !levels.contains(&self.draft.effort) => {
                    let clamped = api::effective_effort_for_model(level, id);
                    Effort::from_token(clamped.label()).unwrap_or(self.draft.effort)
                }
                _ => self.draft.effort,
            };
            self.draft.effort = if !levels.contains(&self.draft.effort) && !forward {
                target
            } else {
                let i = levels.iter().position(|e| *e == target).unwrap_or(0);
                levels[adjacent(i, levels.len(), forward)]
            };
        } else if let Some(helper) = self.role_choice().and_then(Option::as_mut) {
            // A helper or advisor with no requested effort inherits the
            // existing routing rule.
            let levels = helper_efforts_for(effective_id.as_deref());
            let current = helper_level(helper.effort.as_deref())
                .and_then(|level| levels.iter().position(|l| *l == level))
                .map_or(0, |i| i + 1);
            let i = adjacent(current, levels.len() + 1, forward);
            helper.effort = i.checked_sub(1).map(|n| levels[n].label().to_owned());
        }
        self.refresh();
    }

    fn refresh(&mut self) {
        let scope = if self.draft.scope == SelectionScope::Session {
            "this chat only"
        } else {
            "this chat + new chats"
        };
        let role = match self.role {
            Role::Lead => "Lead",
            Role::Helper => "Sidekick",
            Role::Advisor => "Advisor",
        };
        self.view.title = format!("{role}  ·  Save: {scope}");
        if !self.waiting.is_empty() {
            let _ = write!(self.view.title, "  ·  list coming: {}", self.waiting.join(", "));
        }
        let effort = match self.role {
            Role::Lead => self.draft.effort.canonical(),
            Role::Helper => self.draft.helper.as_ref().and_then(|h| helper_level(h.effort.as_deref())).map_or("auto", api::EffortLevel::label),
            Role::Advisor => self.draft.advisor.as_ref().and_then(|a| helper_level(a.effort.as_deref())).map_or("auto", api::EffortLevel::label),
        };
        let filter = if self.query.is_empty() {
            "type to search"
        } else {
            self.query.as_str()
        };
        let prefix = format!("/ {filter}   ·   ‹ ");
        let suffix = " ›".to_owned();
        self.view.note = format!("{prefix}{effort}{suffix}");
        self.view.note_effort = Some(PickerNoteEffort {
            prefix,
            effort: effort.to_owned(),
            suffix,
        });
        self.view.preview.clear();
        if self.width < 80 && self.details {
            self.view
                .preview
                .push(Line::from_text("↑↓ model  ←→ effort  Ctrl+S save scope"));
        }
        let Some(row) = self.selected() else {
            if self.visible.is_empty() {
                self.view.note = format!("/ {}   ·   No matches", self.query);
                self.view.note_effort = None;
            } else if let Some(model) = self.role_model() {
                let words = format!("{model} has no row in today's lists. ←→ changes its effort, ↑↓ picks another model.");
                self.view.preview.push(Line::from_text(words));
            }
            return;
        };
        if row == Row::Off {
            self.view.preview.push(Line::from_text("No advice: no request carries the Advisor tool."));
            return;
        }
        if row == Row::Automatic && self.role == Role::Advisor {
            self.view.preview.push(Line::from_text(
                "When advice is asked: the top model connected at the asking model's own provider (auto effort scales low–high by difficulty).",
            ));
            return;
        }
        if row == Row::Automatic {
            self.view.preview.push(Line::from_text(
                "The existing router selects an eligible helper when work is delegated.",
            ));
            return;
        }
        let Row::Model(index) = row else {
            return;
        };
        self.describe_selected(index);
    }

    fn describe_selected(&mut self, index: usize) {
        let entry = &self.models[index];
        let item = &entry.choice;
        let effective_id = item.id.as_str();
        self.view.preview.push(Line::new(vec![
            Span::bold(entry.provider),
            Span::dim(format!(" · {}", item.description)),
        ]));
        let requested = match self.role {
            Role::Lead => self.draft.effort.level(),
            Role::Helper => self
                .draft
                .helper
                .as_ref()
                .and_then(|helper| helper_level(helper.effort.as_deref())),
            Role::Advisor => self.draft.advisor.as_ref().and_then(|advisor| helper_level(advisor.effort.as_deref())),
        };
        if self.role == Role::Lead && self.draft.effort == Effort::Smart {
            self.view.preview.push(Line::from_text(Effort::Smart.description()));
        } else if let Some(level) = requested {
            let applied = api::effective_effort_for_model(level, effective_id);
            if applied != level {
                self.view.preview.push(Line::from_text(format!(
                    "Requested effort {} → {}",
                    level.label(),
                    applied.label()
                )));
            }
        }
        if self.details {
            let profile = api::harness_profile_for_model(effective_id);
            self.view.preview.push(Line::from_text(format!(
                "Profile · prompt {} ({}) · Tools {} ({})",
                profile.prompt_set.key(),
                profile.prompt_set_source.key(),
                profile.tool_set.key(),
                profile.tool_set_source.key()
            )));
            self.view.preview.push(Line::from_text(format!(
                "Edit {} ({}) · Finish {} ({})",
                profile.edit_tool.key(),
                profile.edit_tool_source.key(),
                profile.finish_rule.key(),
                profile.finish_rule_source.key()
            )));
        } else if self.draft.helper.is_some() || self.draft.advisor.is_some() {
            let mut summary = format!("Lead {} {}", self.draft.model, self.draft.effort.canonical());
            if let Some(helper) = self.draft.helper.as_ref() {
                let _ = write!(
                    summary,
                    "  ·  Sidekick {} {}",
                    helper.model,
                    helper_level(helper.effort.as_deref()).map_or("auto", api::EffortLevel::label)
                );
            }
            if let Some(advisor) = self.draft.advisor.as_ref() {
                let _ = write!(
                    summary,
                    "  ·  Advisor {} {}",
                    advisor.model,
                    helper_level(advisor.effort.as_deref()).map_or("auto", api::EffortLevel::label)
                );
            }
            self.view.preview.push(Line::from_text(summary));
        }
    }

    /// Pasted text is one search edit, including a single numeric character.
    pub(super) fn paste(&mut self, value: &str) {
        for c in value.chars().filter(|c| !c.is_control()) {
            if self.query.len() + c.len_utf8() > 256 {
                break;
            }
            self.query.push(c);
        }
        self.filter();
    }

    pub(super) fn key(&mut self, key: KeyEvent) -> Action {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => return Action::Close,
            KeyCode::Char('c') if control => return Action::Close,
            KeyCode::Char('s') if control => {
                self.draft.scope = match self.draft.scope {
                    SelectionScope::Session => SelectionScope::NewSessions,
                    SelectionScope::NewSessions => SelectionScope::Session,
                };
                self.refresh();
            }
            KeyCode::Tab | KeyCode::BackTab => {
                if !self.query.is_empty() || self.browsed {
                    if let Err(reason) = self.take_row() {
                        return Action::Note(reason);
                    }
                }
                // Tab walks the three roles forward, Shift+Tab back. Where
                // delegation is off it passes over the helper's, saying why,
                // and the advisor's stays in reach (review t-147804, 13).
                let back = key.code == KeyCode::BackTab;
                let next = |role| match (role, back) {
                    (Role::Lead, false) | (Role::Advisor, true) => Role::Helper,
                    (Role::Helper, false) | (Role::Lead, true) => Role::Advisor,
                    (Role::Advisor, false) | (Role::Helper, true) => Role::Lead,
                };
                let passed_over = next(self.role) == Role::Helper && !self.helpers_available;
                self.role = if passed_over { next(Role::Helper) } else { next(self.role) };
                self.query.clear();
                self.filter();
                if passed_over {
                    return Action::Note("Delegation is disabled for this session.".into());
                }
            }
            KeyCode::Char('?') => {
                self.details = !self.details;
                self.refresh();
            }
            KeyCode::Up | KeyCode::Down | KeyCode::Home | KeyCode::End => {
                match key.code {
                    KeyCode::Up => self.view.up(),
                    KeyCode::Down if self.selected().is_some() => self.view.down(),
                    KeyCode::Down | KeyCode::Home => self.view.selected = 0,
                    _ => self.view.selected = self.visible.len().saturating_sub(1),
                }
                self.browsed = true;
                self.refresh();
            }
            KeyCode::Left | KeyCode::Right => self.adjust_effort(key.code == KeyCode::Right),
            KeyCode::Enter => return self.confirm(),
            KeyCode::Backspace if !self.query.is_empty() => {
                self.query.pop();
                self.filter();
            }
            KeyCode::Char(c)
                if (key.modifiers - KeyModifiers::SHIFT).is_empty()
                    && !c.is_control()
                    && self.query.len() + c.len_utf8() <= 256 =>
            {
                self.query.push(c);
                self.filter();
            }
            _ => {}
        }
        Action::Stay
    }

    fn confirm(&mut self) -> Action {
        match self.take_row() {
            Ok(()) => {
                let promoting = self.initial.scope == SelectionScope::Session
                    && self.draft.scope == SelectionScope::NewSessions;
                self.draft.chose_lead = if self.draft.model != self.initial.model
                    // A lead kept for this chat only stays so when another
                    // role is promoted (e2e marks_new_chat_reads_saved_roles_independently).
                    || (promoting && self.role == Role::Lead)
                    || (!self.query.is_empty() && self.role == Role::Lead)
                {
                    LeadChoice::Model
                } else if self.draft.effort != self.initial.effort {
                    LeadChoice::Effort
                } else {
                    LeadChoice::Kept
                };
                self.draft.chose_helper = self.draft.helper != self.initial.helper
                    || (promoting && self.draft.helper.is_some())
                    || (!self.query.is_empty() && self.role == Role::Helper);
                self.draft.chose_advisor = self.draft.advisor != self.initial.advisor
                    || (promoting && self.draft.advisor.is_some())
                    || (!self.query.is_empty() && self.role == Role::Advisor);
                Action::Apply(self.draft.clone())
            }
            Err(reason) => Action::Note(reason),
        }
    }
}

/// Put `model` in a role's choice, keeping the effort it asked for.
fn choose(slot: &mut Option<tools::HelperModel>, model: &str) {
    match slot.as_mut() {
        Some(choice) => model.clone_into(&mut choice.model),
        None => *slot = Some(tools::HelperModel { model: model.to_owned(), effort: None }),
    }
}

const fn model_class_rank(class: api::ModelClass) -> u8 {
    match class {
        api::ModelClass::Frontier => 3,
        api::ModelClass::Balanced => 2,
        api::ModelClass::Fast => 1,
    }
}

fn lead_efforts_for(effective_id: Option<&str>) -> Vec<Effort> {
    let Some(levels) = effective_id
        .and_then(api::accepted_efforts)
        .filter(|levels| !levels.is_empty())
    else {
        return Effort::ALL.to_vec();
    };
    let mut out = Vec::with_capacity(levels.len() + 2);
    out.push(Effort::Off);
    for level in levels {
        if let Some(effort) = Effort::from_token(level.label()) {
            if !out.contains(&effort) {
                out.push(effort);
            }
        }
    }
    if !out.contains(&Effort::Smart) {
        out.push(Effort::Smart);
    }
    out
}

fn helper_efforts_for(effective_id: Option<&str>) -> Vec<api::EffortLevel> {
    effective_id
        .and_then(api::accepted_efforts)
        .filter(|levels| !levels.is_empty())
        .unwrap_or_else(|| api::EffortLevel::LADDER.to_vec())
}

/// The tier a helper's saved effort word asks for, read as the delegated call
/// reads it ([`api::parse_effort_level`], `resolved_helper_effort`): `HIGH`
/// from a reopened record and `minimal` are tiers, and `off` or a word zo does
/// not know pins none, which the menu shows as `auto`.
fn helper_level(effort: Option<&str>) -> Option<api::EffortLevel> {
    effort.and_then(api::parse_effort_level)
}

fn adjacent(i: usize, len: usize, forward: bool) -> usize {
    if forward {
        (i + 1).min(len.saturating_sub(1))
    } else {
        i.saturating_sub(1)
    }
}

#[cfg(test)]
mod tests {
    use super::{Action, ModelMenu};
    use crate::effort::Effort;
    use crate::session::model_setup::{LeadChoice, ModelSetup, SelectionScope};
    use crate::tui::models::{IndexedChoice, ModelChoice};
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn entry(id: &str, provider: &'static str) -> IndexedChoice {
        IndexedChoice {
            search: format!("{id} {provider}").to_lowercase(),
            provider,
            provider_kind: None,
            inline_meta: format!("{provider} · 128k · frontier"),
            choice: ModelChoice { id: id.into(), description: "catalog fact".into() },
        }
    }

    fn menu(helpers: bool) -> ModelMenu {
        let initial = ModelSetup {
            chose_lead: LeadChoice::Kept,
            chose_helper: false,
            model: "sample-a".into(),
            effort: Effort::High,
            helper: None,
            scope: SelectionScope::NewSessions,
            chose_advisor: false,
            advisor: None,
        };
        ModelMenu::new(
            vec![
                entry("sample-a", "first"),
                entry("sample-42", "second"),
            ],
            initial,
            &[],
            helpers,
            80,
        )
    }
    fn press(menu: &mut ModelMenu, code: KeyCode) -> Action {
        menu.key(KeyEvent::new(code, KeyModifiers::NONE))
    }
    fn type_query(menu: &mut ModelMenu, query: &str) {
        for c in query.chars() {
            let _ = press(menu, KeyCode::Char(c));
        }
    }

    #[test]
    fn recent_models_sort_first_and_digits_always_filter() {
        let mut menu = menu(true);
        assert!(menu.view.rows[0].description.contains("Recent"));
        assert!(menu.view.rows[1].description.contains("second"));
        assert!(matches!(press(&mut menu, KeyCode::Char('2')), Action::Stay));
        assert_eq!(menu.query, "2");
        assert_eq!(menu.view.rows.len(), 1);
        assert_eq!(menu.view.rows[0].label, "sample-42");
        let Action::Apply(choice) = press(&mut menu, KeyCode::Enter) else {
            panic!("Enter applies filtered selection")
        };
        assert_eq!(choice.model, "sample-42");
    }

    #[test]
    fn moves_and_effort_changes_keep_the_indexed_rows() {
        let mut m = menu(true);
        let label = m.view.rows[0].label.as_ptr();
        let _ = press(&mut m, KeyCode::Down);
        let _ = press(&mut m, KeyCode::Left);
        assert_eq!(m.view.rows[0].label.as_ptr(), label);
        let Action::Apply(setup) = press(&mut m, KeyCode::Enter) else {
            panic!("expected selection")
        };
        assert_eq!(
            (setup.model.as_str(), setup.effort),
            ("sample-42", Effort::Medium)
        );
    }

    #[test]
    fn filtered_digits_and_scope_apply_to_a_real_pair_without_changing_the_lead() {
        let mut m = menu(true);
        let _ = press(&mut m, KeyCode::Tab);
        type_query(&mut m, "sample-42");
        assert_eq!(m.view.rows.len(), 1);
        let _ = press(&mut m, KeyCode::Right);
        let _ = m.key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
        let Action::Apply(setup) = press(&mut m, KeyCode::Enter) else {
            panic!("expected pair")
        };
        assert_eq!(setup.model, "sample-a");
        assert_eq!(setup.chose_lead, LeadChoice::Kept);
        assert_eq!(setup.scope, SelectionScope::Session);
        let helper = setup.helper.expect("explicit helper");
        assert_eq!(helper.model, "sample-42");
        assert_eq!(helper.effort.as_deref(), Some("low"));
    }

    #[test]
    fn compact_footer_keeps_apply_and_cancel_visible_when_the_window_resizes() {
        let mut m = menu(true);
        m.resize(42);
        assert!(m.view.footer.contains("Enter") && m.view.footer.contains("Esc"));
        let _ = press(&mut m, KeyCode::Char('?'));
        assert!(m.view.preview.iter().any(|line| line.plain().contains("Ctrl+S")));
        m.resize(100);
        assert!(m.view.footer.contains("Ctrl+S"));
    }

    #[test]
    fn a_saved_helper_effort_word_is_read_as_the_delegated_call_reads_it() {
        // (saved word, the tier shown, one step right from it)
        for (saved, shown, right) in [
            ("HIGH", "high", "xhigh"),
            ("minimal", "low", "medium"),
            ("off", "auto", "low"),
            ("someday", "auto", "low"),
        ] {
            let mut m = menu(true);
            m.draft.helper = Some(tools::HelperModel {
                model: "sample-42".into(),
                effort: Some(saved.into()),
            });
            let _ = press(&mut m, KeyCode::Tab);
            assert!(m.view.note.ends_with(&format!("‹ {shown} ›")), "{saved}: {}", m.view.note);
            let _ = press(&mut m, KeyCode::Right);
            let helper = m.draft.helper.as_ref().expect("helper");
            assert_eq!(helper.effort.as_deref(), Some(right), "{saved}");
        }
    }

    #[test]
    fn returning_from_the_helper_tab_does_not_pin_an_automatic_lead() {
        let mut m = menu(true);
        let _ = press(&mut m, KeyCode::Tab);
        type_query(&mut m, "second");
        let _ = press(&mut m, KeyCode::Tab);
        let _ = press(&mut m, KeyCode::Tab);
        let Action::Apply(setup) = press(&mut m, KeyCode::Enter) else { panic!("expected helper") };
        assert_eq!(setup.chose_lead, LeadChoice::Kept);
        assert!(setup.chose_helper);
    }

    /// Moving the effort picks no model: a lead from elsewhere (`--model`,
    /// an automatic one) is not pinned or saved with it.
    #[test]
    fn an_effort_moved_alone_picks_no_model() {
        let mut m = menu(true);
        let _ = press(&mut m, KeyCode::Right);
        let Action::Apply(setup) = press(&mut m, KeyCode::Enter) else { panic!("expected the effort") };
        assert_eq!((setup.model.as_str(), setup.effort, setup.chose_lead), ("sample-a", Effort::Xhigh, LeadChoice::Effort));
        assert_eq!(setup.summary(), "Effort xhigh · this chat and new chats");
    }

    /// No row names the role's model (its provider's list has not come, or
    /// no longer holds it): the cursor stood on the first row, and an effort
    /// step or Enter took that row's model.
    #[test]
    fn a_model_without_a_row_is_kept_until_another_is_picked() {
        let saved = || tools::HelperModel { model: "sample-gone".into(), effort: Some("low".into()) };
        let open = || {
            let initial = ModelSetup { model: "sample-away".into(), helper: Some(saved()), ..menu(true).initial };
            let rows = (0..30).map(|n| entry(&format!("row-{n:02}"), "first")).collect();
            ModelMenu::new(rows, initial, &[], true, 80)
        };
        let marked = |m: &ModelMenu| -> Vec<String> {
            m.view.lines(100, 13).iter().map(super::Line::plain).filter(|line| line.starts_with('›')).collect()
        };

        let mut m = open();
        assert!(marked(&m).is_empty(), "{:?}", marked(&m));
        assert!(m.view.lines(100, 13).iter().any(|line| line.plain().contains("row-00")), "the list shows its top");
        assert!(m.view.preview.iter().any(|line| line.plain().starts_with("sample-away has no row")));
        let _ = press(&mut m, KeyCode::Right);
        let Action::Apply(setup) = press(&mut m, KeyCode::Enter) else { panic!("expected the effort") };
        assert_eq!((setup.model.as_str(), setup.effort, setup.chose_lead), ("sample-away", Effort::Xhigh, LeadChoice::Effort));

        let mut m = open();
        let _ = press(&mut m, KeyCode::Tab);
        let _ = press(&mut m, KeyCode::Right);
        let Action::Apply(setup) = press(&mut m, KeyCode::Enter) else { panic!("expected the helper") };
        let helper = tools::HelperModel { effort: Some("medium".into()), ..saved() };
        assert_eq!((setup.helper, setup.chose_lead), (Some(helper), LeadChoice::Kept));

        let mut m = open();
        let _ = press(&mut m, KeyCode::Down);
        assert_eq!(marked(&m).len(), 1);
        let Action::Apply(setup) = press(&mut m, KeyCode::Enter) else { panic!("expected a model") };
        assert_eq!((setup.model.as_str(), setup.chose_lead), ("row-00", LeadChoice::Model));
    }

    /// The third role (v2 PR 5): off first and by default, then automatic,
    /// then the models — one at another provider than the lead's says the
    /// conversation goes there; choosing it leaves the lead and helper be.
    #[test]
    fn the_advisor_role_picks_off_automatic_or_a_model_and_touches_nothing_else() {
        let mut m = menu(true);
        let _ = press(&mut m, KeyCode::Tab);
        let _ = press(&mut m, KeyCode::Tab);
        assert!(m.view.title.starts_with("Advisor"), "{}", m.view.title);
        assert_eq!(m.view.rows[0].label, "Off");
        assert_eq!(m.view.selected, 0, "off is the default");
        let other = "another provider";
        let row = |m: &ModelMenu, id: &str| m.view.rows.iter().find(|row| row.label.starts_with(id)).expect(id).label.clone();
        assert!(row(&m, "sample-42").contains(other), "{}", row(&m, "sample-42"));
        assert!(!row(&m, "sample-a").contains(other), "the lead's own provider says nothing");
        let _ = press(&mut m, KeyCode::Down);
        let Action::Apply(setup) = press(&mut m, KeyCode::Enter) else { panic!("expected advisor") };
        assert_eq!(setup.advisor.as_ref().map(|advisor| advisor.model.as_str()), Some("auto"));
        assert!(setup.chose_advisor && setup.chose_lead == LeadChoice::Kept && !setup.chose_helper);
        assert!(setup.summary().starts_with("Advisor auto auto"), "{}", setup.summary());

        let mut m = menu(true);
        let _ = press(&mut m, KeyCode::BackTab);
        type_query(&mut m, "sample-42");
        let _ = press(&mut m, KeyCode::Right);
        let Action::Apply(setup) = press(&mut m, KeyCode::Enter) else { panic!("expected advisor") };
        let advisor = setup.advisor.expect("a named advisor");
        assert_eq!((advisor.model.as_str(), advisor.effort.as_deref()), ("sample-42", Some("low")));
        assert_eq!(setup.model, "sample-a", "the lead stays");
    }

    #[test]
    fn effort_stepping_respects_accepted_efforts_for_the_selected_model() {
        let _lock = crate::support::test_env_lock();
        let initial = ModelSetup {
            chose_lead: LeadChoice::Kept,
            chose_helper: false,
            model: "claude-opus-5".into(),
            effort: Effort::High,
            helper: None,
            scope: SelectionScope::NewSessions,
            chose_advisor: false,
            advisor: None,
        };
        let mut m = ModelMenu::new(
            vec![
                entry("claude-opus-5", "anthropic"),
                entry("gemini-3.1-pro", "google"),
            ],
            initial,
            &[],
            true,
            90,
        );
        let _ = press(&mut m, KeyCode::Right);
        assert_eq!(m.draft.effort, Effort::Xhigh, "claude-opus-5 steps High -> Xhigh");
        let _ = press(&mut m, KeyCode::Right);
        assert_eq!(m.draft.effort, Effort::Max, "claude-opus-5 steps Xhigh -> Max");
        let _ = press(&mut m, KeyCode::Right);
        assert_eq!(
            m.draft.effort,
            Effort::Smart,
            "anthropic skips unsupported Ultra and steps Max -> Smart"
        );
        let _ = press(&mut m, KeyCode::Left);
        assert_eq!(m.draft.effort, Effort::Max);

        // Google Gemini accepts Low/Medium/High: moving down onto gemini-3.1-pro
        // snaps Max -> High on Left and skips Xhigh/Max/Ultra.
        let _ = press(&mut m, KeyCode::Down);
        let _ = press(&mut m, KeyCode::Left);
        assert_eq!(m.draft.effort, Effort::High, "google snaps Max -> High on step down");
        let _ = press(&mut m, KeyCode::Right);
        assert_eq!(m.draft.effort, Effort::Smart, "google steps High -> Smart");
    }

    #[test]
    fn inline_metadata_remains_visible_on_short_panes_without_preview() {
        let m = menu(true);
        assert!(m.view.rows[0].description.contains("first · 128k · frontier"));
        let lines: Vec<String> = m
            .view
            .lines(90, 13)
            .into_iter()
            .map(|line| line.plain())
            .collect();
        assert!(
            lines.iter().any(|line| line.contains("first · 128k · frontier")),
            "inline metadata must render even when short pane drops preview: {lines:?}"
        );
    }

    #[test]
    fn paste_filters_once_and_preserves_numeric_and_multibyte_text() {
        let mut m = menu(true);
        m.paste("4\n2");
        assert_eq!(m.query, "42");
        assert_eq!(m.view.rows.len(), 1);
        assert_eq!(m.draft.chose_lead, LeadChoice::Kept);
        m.paste(&"한".repeat(100));
        assert_eq!(m.query.len(), 254);
        assert!(m.view.rows.is_empty());
    }

    /// Where delegation is off, Tab passes over the helper's role — saying
    /// why, as it did — and the advisor's stays in reach, so an advisor set
    /// for every session can be turned off here too (review t-147804, 13).
    #[test]
    fn without_delegation_tab_passes_over_the_helper_to_the_advisor() {
        let mut m = menu(false);
        assert!(matches!(press(&mut m, KeyCode::Tab), Action::Note(_)));
        assert!(m.role == super::Role::Advisor, "Lead → Advisor");
        assert!(matches!(press(&mut m, KeyCode::Tab), Action::Stay));
        assert!(m.role == super::Role::Lead, "Advisor → Lead");
        assert!(matches!(press(&mut m, KeyCode::BackTab), Action::Stay));
        assert!(m.role == super::Role::Advisor, "back: Lead → Advisor");
        assert!(matches!(press(&mut m, KeyCode::BackTab), Action::Note(_)));
        assert!(m.role == super::Role::Lead, "back: Advisor → Lead, past the helper");
    }

    #[test]
    fn browsing_does_not_mutate_draft_and_promote_marks_configured_roles() {
        let mut m = menu(true);
        let _ = press(&mut m, KeyCode::Down);
        assert_eq!(m.draft.model, "sample-a", "cursor browse leaves draft intact");
        assert_eq!(m.draft.helper, None);

        let initial = ModelSetup {
            chose_lead: LeadChoice::Kept,
            chose_helper: false,
            model: "sample-a".into(),
            effort: Effort::High,
            helper: Some(tools::HelperModel { model: "sample-42".into(), effort: None }),
            scope: SelectionScope::Session,
            chose_advisor: false,
            advisor: Some(tools::HelperModel { model: "sample-42".into(), effort: Some("max".into()) }),
        };
        let mut promo = ModelMenu::new(
            vec![entry("sample-a", "first"), entry("sample-42", "second")],
            initial,
            &[],
            true,
            80,
        );
        let _ = promo.key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
        let Action::Apply(applied) = press(&mut promo, KeyCode::Enter) else {
            panic!("expected apply")
        };
        assert_eq!(applied.scope, SelectionScope::NewSessions);
        assert!(applied.chose_lead == LeadChoice::Model && applied.chose_helper && applied.chose_advisor);
    }

    /// Browsing no longer writes the draft, so leaving a role must: a lead
    /// picked with the arrows survives Tab to the sidekick and Enter there.
    #[test]
    fn a_lead_browsed_with_the_arrows_survives_tab_to_another_role() {
        let mut m = menu(true);
        let _ = press(&mut m, KeyCode::Down);
        let _ = press(&mut m, KeyCode::Tab);
        let Action::Apply(applied) = press(&mut m, KeyCode::Enter) else {
            panic!("expected apply")
        };
        assert_eq!(applied.model, "sample-42");
        assert_eq!(applied.chose_lead, LeadChoice::Model);
    }

    #[test]
    fn empty_and_cancelled_selections_never_apply() {
        let mut m = menu(false);
        assert!(matches!(press(&mut m, KeyCode::Tab), Action::Note(_)));
        type_query(&mut m, "no-such-model");
        assert!(m.view.rows.is_empty());
        assert!(matches!(press(&mut m, KeyCode::Enter), Action::Note(_)));
        assert!(matches!(press(&mut m, KeyCode::Esc), Action::Close));
        // The advisor's role refuses what the lead's refuses.
        let mut m = menu(true);
        let _ = press(&mut m, KeyCode::BackTab);
        type_query(&mut m, "no-such-model");
        assert!(matches!(press(&mut m, KeyCode::Enter), Action::Note(_)));
    }

    /// t-148834: a provider whose list is still coming is named in the title,
    /// in every role.
    #[test]
    fn the_title_names_the_lists_still_coming() {
        let m = menu(true).waiting_for(vec!["anthropic"]);
        assert!(m.view.title.ends_with("anthropic"), "{}", m.view.title);
        assert!(!menu(true).view.title.contains("anthropic"));
    }

    #[test]
    fn note_effort_tracks_active_effort_and_clears_on_no_matches() {
        let mut m = menu(true);
        let initial = m.view.note_effort.as_ref().expect("initial note_effort");
        assert_eq!(initial.prefix, "/ type to search   ·   ‹ ");
        assert_eq!(initial.effort, "high");
        assert_eq!(initial.suffix, " ›");

        for expected in ["xhigh", "max", "ultra", "smart"] {
            let _ = press(&mut m, KeyCode::Right);
            assert_eq!(
                m.view.note_effort.as_ref().map(|note| note.effort.as_str()),
                Some(expected)
            );
        }
        let _ = press(&mut m, KeyCode::Left);
        assert_eq!(
            m.view.note_effort.as_ref().map(|note| note.effort.as_str()),
            Some("ultra")
        );

        type_query(&mut m, "no-such-model");
        assert_eq!(m.view.note, "/ no-such-model   ·   No matches");
        assert_eq!(m.view.note_effort, None);
    }
}
