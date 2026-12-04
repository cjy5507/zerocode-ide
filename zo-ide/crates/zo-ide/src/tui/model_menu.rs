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
    /// The model an `Advisor` call asks (v2 PR 5).
    Advisor,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InputMode {
    Shortcuts,
    Search,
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
    visible: Vec<Row>,
    query: String,
    draft: ModelSetup,
    initial: ModelSetup,
    role: Role,
    helpers_available: bool,
    width: usize,
    input_mode: InputMode,
    details: bool,
    korean: bool,
}

impl ModelMenu {
    pub(super) fn new(
        mut models: Vec<IndexedChoice>,
        initial: ModelSetup,
        recent: &[String],
        helpers_available: bool,
        width: usize,
    ) -> Self {
        let korean = ["LC_ALL", "LC_MESSAGES", "LANG"]
            .iter()
            .find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()))
            .is_some_and(|v| {
                v.split(['_', '-', '.'])
                    .next()
                    .is_some_and(|lang| lang.eq_ignore_ascii_case("ko"))
            });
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
            visible: Vec::new(),
            query: String::new(),
            draft: initial.clone(),
            initial,
            role: Role::Lead,
            helpers_available,
            width,
            input_mode: InputMode::Shortcuts,
            details: false,
            korean,
        };
        menu.resize(width);
        menu.filter();
        menu
    }

    fn tr(&self, english: &'static str, korean: &'static str) -> &'static str {
        if self.korean {
            korean
        } else {
            english
        }
    }

    pub(super) fn resize(&mut self, width: usize) {
        self.width = width;
        self.view.footer = if width < 60 {
            self.tr("Enter apply  Esc cancel  Tab role  ? keys", "Enter 적용  Esc 취소  Tab 역할  ? 키")
        } else if width < 80 {
            self.tr("Enter apply  Esc cancel  Tab role  ←→ effort  ^S scope  ?", "Enter 적용  Esc 취소  Tab 역할  ←→ 강도  ^S 범위  ?")
        } else {
            self.tr(
                "↑↓ model  ←→ effort  Tab role  Ctrl+S scope  ? info  Enter apply  Esc cancel",
                "↑↓ 모델  ←→ 강도  Tab 역할  Ctrl+S 범위  ? 정보  Enter 적용  Esc 취소",
            )
        }.into();
        if self.details { self.refresh(); }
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
        let query = self.query.trim().to_lowercase();
        self.visible.clear();
        self.view.rows.clear();
        if self.role == Role::Advisor && (query.is_empty() || "off".contains(&query) || "끔".contains(&query)) {
            self.visible.push(Row::Off);
            self.view.rows.push(PickerRow { label: self.tr("Off", "끔").into(), ..PickerRow::default() });
        }
        if self.role != Role::Lead
            && (query.is_empty() || "automatic".contains(&query) || "자동".contains(&query))
        {
            self.visible.push(Row::Automatic);
            let label = if self.role == Role::Helper {
                self.tr("Automatic delegation", "자동 위임")
            } else {
                self.tr("Automatic", "자동")
            };
            self.view.rows.push(PickerRow { label: label.into(), ..PickerRow::default() });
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
        let mut last_group = None;
        for (index, entry) in self.models.iter().enumerate() {
            let item = &entry.choice;
            if !entry.search.contains(&query) {
                continue;
            }
            self.visible.push(Row::Model(index));
            let mut label = item.id.clone();
            if active.is_some_and(|m| m.eq_ignore_ascii_case(&item.id)) {
                label.push_str(self.tr(" (current)", " (현재)"));
            }
            let group = if index < self.recent_count { self.tr("Recent", "최근") } else { entry.provider };
            if last_group != Some(group) {
                label.push_str("  ·  ");
                label.push_str(group);
                last_group = Some(group);
            }
            if self.role == Role::Advisor && lead_provider.is_some_and(|lead| lead != entry.provider) {
                label.push_str(self.tr(
                    "  ·  another provider — the conversation goes there too",
                    "  ·  다른 공급자 · 대화가 그쪽으로도 갑니다",
                ));
            }
            self.view.rows.push(PickerRow {
                label,
                description: String::new(),
                dim: item.unlisted_since.is_some() || item.pick != Pick::Takes,
            });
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
            .unwrap_or(0);
        self.refresh();
    }

    fn selected(&self) -> Option<Row> {
        self.visible.get(self.view.selected).copied()
    }

    fn take_row(&mut self) -> Result<(), String> {
        match self.selected() {
            None => {
                return Err(self
                    .tr("No matching models", "일치하는 모델이 없습니다")
                    .into())
            }
            Some(Row::Off) => self.draft.advisor = None,
            Some(Row::Automatic) if self.role == Role::Advisor => {
                choose(&mut self.draft.advisor, core_types::tool_names::ADVISOR_AUTO);
            }
            Some(Row::Automatic) => self.draft.helper = None,
            Some(Row::Model(i)) => {
                let item = &self.models[i].choice;
                let model = match &item.pick {
                    Pick::Takes => item.id.clone(),
                    Pick::LandsOn(actual) => actual.clone(),
                    Pick::Refused => return Err(format!("{} · {}", item.id, item.description)),
                };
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
        if self.role == Role::Lead {
            let levels = Effort::ALL;
            let i = levels
                .iter()
                .position(|e| *e == self.draft.effort)
                .unwrap_or(0);
            self.draft.effort = levels[adjacent(i, levels.len(), forward)];
        } else if let Some(helper) = self.role_choice().and_then(Option::as_mut) {
            // A helper or advisor with no requested effort inherits the
            // existing routing rule.
            let levels = api::EffortLevel::LADDER;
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
            self.tr("this chat only", "이번 대화만")
        } else {
            self.tr("this chat + new chats", "현재·새 대화 기본값")
        };
        let role = match self.role {
            Role::Lead => self.tr("Lead", "주 모델 (Lead)"),
            Role::Helper => self.tr("Sidekick", "보조 모델 (Sidekick)"),
            Role::Advisor => self.tr("Advisor", "조언 모델 (Advisor)"),
        };
        self.view.title = format!("{role}  ·  {} {scope}", self.tr("Save:", "저장"));
        let effort = match self.role {
            Role::Lead => self.draft.effort.canonical(),
            Role::Helper => self.draft.helper.as_ref().and_then(|h| helper_level(h.effort.as_deref())).map_or("auto", api::EffortLevel::label),
            Role::Advisor => self.draft.advisor.as_ref().and_then(|a| helper_level(a.effort.as_deref())).map_or("auto", api::EffortLevel::label),
        };
        let filter = if self.query.is_empty() && self.input_mode == InputMode::Search {
            self.tr("search…", "검색…")
        } else if self.query.is_empty() {
            self.tr("type to search", "이름·공급자 검색")
        } else {
            self.query.as_str()
        };
        self.view.note = format!("/ {filter}   ·   ‹ {effort} ›");
        self.view.preview.clear();
        if self.width < 80 && self.details {
            self.view.preview.push(Line::from_text(self.tr(
                "↑↓ model  ←→ effort  Ctrl+S save scope", "↑↓ 모델  ←→ 강도  Ctrl+S 저장 범위"
            )));
        }
        let Some(row) = self.selected() else {
            self.view.note = format!(
                "/ {}   ·   {}",
                self.query,
                self.tr("No matches", "일치 없음")
            );
            return;
        };
        if row == Row::Off {
            self.view.preview.push(Line::from_text(self.tr(
                "No advice: no request carries the Advisor tool.",
                "조언 끔: 어떤 요청에도 Advisor 도구가 실리지 않습니다.",
            )));
            return;
        }
        if row == Row::Automatic && self.role == Role::Advisor {
            self.view.preview.push(Line::from_text(self.tr(
                "When advice is asked: the top model connected at the asking model's own provider.",
                "조언을 부를 때, 부른 모델의 공급자에서 접속한 최상위 모델을 씁니다.",
            )));
            return;
        }
        if row == Row::Automatic {
            self.view.preview.push(Line::from_text(self.tr(
                "The existing router selects an eligible helper when work is delegated.",
                "위임할 일이 생기면 기존 라우터가 가능한 모델을 고릅니다.",
            )));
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
            Role::Advisor => self.draft.advisor.as_ref().and_then(|advisor| helper_level(advisor.effort.as_deref())),
        };
        if self.role == Role::Lead && self.draft.effort == Effort::Smart {
            self.view.preview.push(Line::from_text(Effort::Smart.description()));
        } else if let Some(level) = requested {
            let applied = api::effective_effort_for_model(level, effective_id);
            if applied != level {
                self.view.preview.push(Line::from_text(format!(
                    "{} {} → {}",
                    self.tr("Requested effort", "요청 강도"), level.label(), applied.label()
                )));
            }
        }
        if self.details {
            let profile = api::harness_profile_for_model(effective_id);
            self.view.preview.push(Line::from_text(format!(
                "{} {} ({}) · {} {} ({})",
                self.tr("Profile · prompt", "모델 프로파일 · 지시"),
                profile.prompt_set.key(),
                profile.prompt_set_source.key(),
                self.tr("Tools", "도구"),
                profile.tool_set.key(),
                profile.tool_set_source.key()
            )));
            self.view.preview.push(Line::from_text(format!(
                "{} {} ({}) · {} {} ({})",
                self.tr("Edit", "편집"),
                profile.edit_tool.key(),
                profile.edit_tool_source.key(),
                self.tr("Finish", "종료"),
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
        self.input_mode = InputMode::Search;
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
                if !self.query.is_empty() {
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
                self.input_mode = InputMode::Shortcuts;
                self.filter();
                if passed_over {
                    return Action::Note(
                        self.tr(
                            "Delegation is disabled for this session.",
                            "이 세션은 위임 도구가 비활성화되어 있습니다.",
                        )
                        .into(),
                    );
                }
            }
            KeyCode::Char('?') => {
                self.details = !self.details;
                self.refresh();
            }
            KeyCode::Char('/') if self.query.is_empty() => {
                self.input_mode = InputMode::Search;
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
                if c.is_ascii_digit() && self.query.is_empty() && key.modifiers.is_empty()
                    && self.input_mode == InputMode::Shortcuts =>
            {
                if self
                    .view
                    .select_number(c.to_digit(10).unwrap_or_default() as usize)
                {
                    return self.confirm();
                }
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
                    || self.draft.effort != self.initial.effort || (explicit && self.role == Role::Lead);
                self.draft.chose_helper = self.draft.helper != self.initial.helper
                    || (explicit && self.role == Role::Helper);
                self.draft.chose_advisor = self.draft.advisor != self.initial.advisor
                    || (explicit && self.role == Role::Advisor);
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

    fn menu(helpers: bool) -> ModelMenu {
        let model = |id: &str, provider, pick| IndexedChoice {
            search: format!("{id} {provider}").to_lowercase(),
            provider,
            choice: ModelChoice {
                id: id.into(),
                description: "catalog fact".into(),
                pick,
                unlisted_since: None,
            },
        };
        let initial = ModelSetup {
            chose_lead: false,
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
                model("sample-a", "first", Pick::Takes),
                model("sample-42", "second", Pick::Takes),
                model("unavailable", "third", Pick::Refused),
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
    fn recent_and_provider_groups_keep_their_digit_shortcuts_after_search() {
        let mut menu = menu(true);
        assert!(menu.view.rows[0].label.contains(menu.tr("Recent", "최근")));
        assert!(menu.view.rows[1].label.contains("second"));
        type_query(&mut menu, "sample-42");
        assert!(menu.view.rows[0].label.contains("second"));
        let mut menu = self::menu(true);
        let Action::Apply(choice) = press(&mut menu, KeyCode::Char('2')) else { panic!("digit selects the model") };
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
        let _ = press(&mut m, KeyCode::Tab);
        let Action::Apply(setup) = press(&mut m, KeyCode::Enter) else { panic!("expected helper") };
        assert!(!setup.chose_lead);
        assert!(setup.chose_helper);
    }

    /// The third role (v2 PR 5): off first and by default, then automatic,
    /// then the models — one at another provider than the lead's says the
    /// conversation goes there; choosing it leaves the lead and helper be.
    #[test]
    fn the_advisor_role_picks_off_automatic_or_a_model_and_touches_nothing_else() {
        let mut m = menu(true);
        let _ = press(&mut m, KeyCode::Tab);
        let _ = press(&mut m, KeyCode::Tab);
        assert!(m.view.title.starts_with(m.tr("Advisor", "조언 모델 (Advisor)")), "{}", m.view.title);
        assert_eq!(m.view.rows[0].label, m.tr("Off", "끔"));
        assert_eq!(m.view.selected, 0, "off is the default");
        let other = m.tr("another provider", "다른 공급자");
        let row = |m: &ModelMenu, id: &str| m.view.rows.iter().find(|row| row.label.starts_with(id)).expect(id).label.clone();
        assert!(row(&m, "sample-42").contains(other), "{}", row(&m, "sample-42"));
        assert!(!row(&m, "sample-a").contains(other), "the lead's own provider says nothing");
        let _ = press(&mut m, KeyCode::Down);
        let Action::Apply(setup) = press(&mut m, KeyCode::Enter) else { panic!("expected advisor") };
        assert_eq!(setup.advisor.as_ref().map(|advisor| advisor.model.as_str()), Some("auto"));
        assert!(setup.chose_advisor && !setup.chose_lead && !setup.chose_helper);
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
    fn a_slash_starts_literal_search_even_when_the_first_character_is_a_number() {
        let mut m = menu(true);
        let _ = press(&mut m, KeyCode::Char('/'));
        assert!(matches!(press(&mut m, KeyCode::Char('4')), Action::Stay));
        assert_eq!(m.query, "4");
        assert_eq!(m.view.rows.len(), 1);
        let Action::Apply(setup) = press(&mut m, KeyCode::Enter) else { panic!("filtered model") };
        assert_eq!(setup.model, "sample-42");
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
    fn unavailable_empty_and_cancelled_selections_never_apply() {
        let mut m = menu(false);
        assert!(matches!(press(&mut m, KeyCode::Tab), Action::Note(_)));
        type_query(&mut m, "third");
        assert!(matches!(press(&mut m, KeyCode::Enter), Action::Note(_)));
        type_query(&mut m, "-missing");
        assert!(m.view.rows.is_empty());
        assert!(matches!(press(&mut m, KeyCode::Enter), Action::Note(_)));
        assert!(matches!(press(&mut m, KeyCode::Esc), Action::Close));
        // The advisor's role refuses what the lead's refuses.
        let mut m = menu(true);
        let _ = press(&mut m, KeyCode::BackTab);
        type_query(&mut m, "third");
        assert!(matches!(press(&mut m, KeyCode::Enter), Action::Note(_)));
    }
}
