//! The marks model picker. Catalog discovery runs at open, and filtering
//! changes the rows. Cursor and effort changes only update the selected detail.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::ansi::{Line, Span, Style};
use super::models::{self, IndexedChoice, Pick};
use super::view::{Picker, PickerRow};
use crate::effort::Effort;
use crate::session::model_setup::{ModelSetup, SelectionScope};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Lead,
    Helper,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Row {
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
                rows: Vec::new(),
                selected: 0,
                footer: String::new(),
                preview: Vec::new(),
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
        };
        menu.resize(width);
        menu.filter();
        menu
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
        }
    }

    fn filter(&mut self) {
        let query = self.query.trim().to_lowercase();
        self.visible.clear();
        self.view.rows.clear();
        if self.role == Role::Helper
            && (query.is_empty() || "automatic".contains(&query))
        {
            self.visible.push(Row::Automatic);
            self.view.rows.push(PickerRow {
                label: "Automatic delegation".into(),
                description: "router picks eligible helper".into(),
                dim: false,
            });
        }
        let active = match self.role {
            Role::Lead => Some(self.initial.model.as_str()),
            Role::Helper => self.initial.helper.as_ref().map(|h| h.model.as_str()),
        };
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
            let description = self.row_description(index, entry);
            self.view.rows.push(PickerRow {
                label,
                description,
                dim: item.unlisted_since.is_some() || item.pick != Pick::Takes,
            });
        }
        self.view.selected = self
            .visible
            .iter()
            .position(|row| match row {
                Row::Automatic => self.role_model().is_none(),
                Row::Model(i) => self
                    .role_model()
                    .is_some_and(|id| self.models[*i].choice.id.eq_ignore_ascii_case(id)),
            })
            .unwrap_or(0);
        self.refresh();
    }

    fn row_description(&self, index: usize, entry: &IndexedChoice) -> String {
        let item = &entry.choice;
        let mut parts = Vec::new();
        if !entry.inline_meta.is_empty() {
            parts.push(entry.inline_meta.clone());
        }
        if item.unlisted_since.is_some() {
            parts.push("unlisted".to_string());
        } else if matches!(item.pick, Pick::Refused) {
            parts.push("unavailable".to_string());
        } else if matches!(item.pick, Pick::LandsOn(_)) {
            parts.push("renamed".to_string());
        } else if let Some(pct) = entry.provider_kind.and_then(|kind| {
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

    fn selected_effective_id(&self) -> Option<&str> {
        let Row::Model(i) = self.selected()? else {
            return None;
        };
        let item = &self.models[i].choice;
        Some(match &item.pick {
            Pick::LandsOn(actual) => actual.as_str(),
            _ => item.id.as_str(),
        })
    }

    fn take_row(&mut self) -> Result<(), String> {
        match self.selected() {
            None => return Err("No matching models".into()),
            Some(Row::Automatic) => self.draft.helper = None,
            Some(Row::Model(i)) => {
                let item = &self.models[i].choice;
                let model = match &item.pick {
                    Pick::Takes => &item.id,
                    Pick::LandsOn(actual) => actual,
                    Pick::Refused => return Err(format!("{} · {}", item.id, item.description)),
                };
                match self.role {
                    Role::Lead => {
                        self.draft.model.clone_from(model);
                    }
                    Role::Helper => {
                        if let Some(helper) = self.draft.helper.as_mut() {
                            helper.model.clone_from(model);
                        } else {
                            self.draft.helper = Some(tools::HelperModel {
                                model: model.clone(),
                                effort: None,
                            });
                        }
                    }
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
        } else if let Some(helper) = self.draft.helper.as_mut() {
            // A helper with no requested effort inherits the existing routing rule.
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
        let role = if self.role == Role::Lead {
            "Lead"
        } else {
            "Sidekick"
        };
        self.view.title = format!("{role}  ·  Save: {scope}");
        let effort = if self.role == Role::Lead {
            self.draft.effort.canonical()
        } else {
            self.draft
                .helper
                .as_ref()
                .and_then(|h| helper_level(h.effort.as_deref()))
                .map_or("auto", api::EffortLevel::label)
        };
        let filter = if self.query.is_empty() {
            "type to search"
        } else {
            self.query.as_str()
        };
        self.view.note = format!("/ {filter}   ·   ‹ {effort} ›");
        self.view.preview.clear();
        if self.width < 80 && self.details {
            self.view
                .preview
                .push(Line::from_text("↑↓ model  ←→ effort  Ctrl+S save scope"));
        }
        let Some(row) = self.selected() else {
            self.view.note = format!("/ {}   ·   No matches", self.query);
            return;
        };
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
        let effective_id = match &item.pick {
            Pick::LandsOn(id) => id.as_str(),
            _ => item.id.as_str(),
        };
        let detail = if let Some(since) = item.unlisted_since {
            super::strings::unlisted_since(&models::local_clock(since))
        } else {
            item.description.clone()
        };
        if item.pick != Pick::Takes || item.unlisted_since.is_some() {
            // The reason remains visible even where the optional preview gives way.
            self.view.note = format!("{} · {detail}", item.id);
        }
        self.view.preview.push(Line::new(vec![
            Span::bold(entry.provider),
            Span::dim(format!(" · {detail}")),
        ]));
        let requested = match self.role {
            Role::Lead => self.draft.effort.level(),
            Role::Helper => self
                .draft
                .helper
                .as_ref()
                .and_then(|helper| helper_level(helper.effort.as_deref())),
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
        } else if let Some(helper) = self.draft.helper.as_ref() {
            self.view.preview.push(Line::from_text(format!(
                "Lead {} {}  ·  Sidekick {} {}",
                self.draft.model,
                self.draft.effort.canonical(),
                helper.model,
                helper_level(helper.effort.as_deref()).map_or("auto", api::EffortLevel::label)
            )));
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
                if !self.helpers_available {
                    return Action::Note("Delegation is disabled for this session.".into());
                }
                if !self.query.is_empty() {
                    if let Err(reason) = self.take_row() {
                        return Action::Note(reason);
                    }
                }
                self.role = if self.role == Role::Lead {
                    Role::Helper
                } else {
                    Role::Lead
                };
                self.query.clear();
                self.filter();
            }
            KeyCode::Char('?') => {
                self.details = !self.details;
                self.refresh();
            }
            KeyCode::Up | KeyCode::Down | KeyCode::Home | KeyCode::End => {
                match key.code {
                    KeyCode::Up => self.view.up(),
                    KeyCode::Down => self.view.down(),
                    KeyCode::Home => self.view.selected = 0,
                    _ => self.view.selected = self.visible.len().saturating_sub(1),
                }
                let _ = self.take_row();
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
                let explicit = promoting || !self.query.is_empty();
                self.draft.chose_lead = self.draft.model != self.initial.model
                    || self.draft.effort != self.initial.effort
                    || (explicit && self.role == Role::Lead);
                self.draft.chose_helper = self.draft.helper != self.initial.helper
                    || (explicit && self.role == Role::Helper);
                Action::Apply(self.draft.clone())
            }
            Err(reason) => Action::Note(reason),
        }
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
    use crate::session::model_setup::{ModelSetup, SelectionScope};
    use crate::tui::models::{IndexedChoice, ModelChoice, Pick};
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn entry(id: &str, provider: &'static str, pick: Pick) -> IndexedChoice {
        IndexedChoice {
            search: format!("{id} {provider}").to_lowercase(),
            provider,
            provider_kind: None,
            inline_meta: format!("{provider} · 128k · frontier"),
            choice: ModelChoice {
                id: id.into(),
                description: "catalog fact".into(),
                pick,
                unlisted_since: None,
            },
        }
    }

    fn menu(helpers: bool) -> ModelMenu {
        let initial = ModelSetup {
            chose_lead: false,
            chose_helper: false,
            model: "sample-a".into(),
            effort: Effort::High,
            helper: None,
            scope: SelectionScope::NewSessions,
        };
        ModelMenu::new(
            vec![
                entry("sample-a", "first", Pick::Takes),
                entry("sample-42", "second", Pick::Takes),
                entry("unavailable", "third", Pick::Refused),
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
        assert!(!setup.chose_lead);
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
        let Action::Apply(setup) = press(&mut m, KeyCode::Enter) else { panic!("expected helper") };
        assert!(!setup.chose_lead);
        assert!(setup.chose_helper);
    }

    #[test]
    fn effort_stepping_respects_accepted_efforts_for_the_selected_model() {
        let _lock = crate::support::test_env_lock();
        let initial = ModelSetup {
            chose_lead: false,
            chose_helper: false,
            model: "claude-opus-5".into(),
            effort: Effort::High,
            helper: None,
            scope: SelectionScope::NewSessions,
        };
        let mut m = ModelMenu::new(
            vec![
                entry("claude-opus-5", "anthropic", Pick::Takes),
                entry("gemini-3.1-pro", "google", Pick::Takes),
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
        assert!(!m.draft.chose_lead);
        m.paste(&"한".repeat(100));
        assert_eq!(m.query.len(), 254);
        assert!(m.view.rows.is_empty());
    }

    #[test]
    fn unavailable_empty_and_cancelled_selections_never_apply() {
        let mut m = menu(false);
        assert!(matches!(press(&mut m, KeyCode::Tab), Action::Note(_)));
        type_query(&mut m, "third");
        assert!(matches!(press(&mut m, KeyCode::Enter), Action::Note(_)));
        type_query(&mut m, "-missing");
        assert!(m.view.rows.is_empty());
        assert!(matches!(press(&mut m, KeyCode::Enter), Action::Note(_)));
        assert!(matches!(press(&mut m, KeyCode::Esc), Action::Close));
    }
}
