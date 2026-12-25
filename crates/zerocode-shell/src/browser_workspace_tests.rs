#[cfg(test)]
mod original_observation_regressions {
    use super::super::*;

    #[test]
    fn an_agent_read_captures_its_revision_without_a_prior_revision_input() {
        let workspaces = Workspaces::default();
        workspaces
            .register("browser-1", Some("pane-a"), false)
            .unwrap();
        for verb in ["read", "marks", "fields", "screenshot"] {
            let result = workspaces.begin_at("browser-1", Some("pane-a"), verb, None);
            assert!(
                result.is_ok(),
                "{verb} must capture the read's own revision"
            );
            if let Ok(Some(operation)) = result {
                operation.finish(true);
            }
        }
    }

    /// A managed write that names no revision is judged at the one its own
    /// agent's last look issued (t-67064): refused before any look, taken
    /// while the tab stands at that look — its settle naming the revision the
    /// next change goes on at — and refused once the tab moved past it, each
    /// refusal naming the look to send.
    #[test]
    fn a_managed_write_without_a_revision_goes_on_by_its_agents_own_look() {
        let workspaces = Workspaces::default();
        workspaces
            .register("browser-1", Some("pane-a"), false)
            .unwrap();
        let says = |result: Result<Option<Operation>, String>, code: &str| {
            result.err().is_some_and(|error| {
                error.starts_with(code) && error.contains("zerocode-browser marks browser-1")
            })
        };
        for verb in ["click", "type", "fill", "upload", "goto", "scroll", "find"] {
            assert!(
                says(
                    workspaces.begin_at("browser-1", Some("pane-a"), verb, None),
                    "workspace_observation_required: "
                ),
                "{verb} before any look"
            );
        }
        let seen = workspaces
            .begin_at("browser-1", Some("pane-a"), "read", None)
            .unwrap()
            .unwrap()
            .finish_observation()
            .unwrap();
        for verb in ["click", "type", "fill", "upload", "goto", "scroll", "find"] {
            let operation = workspaces
                .begin_at("browser-1", Some("pane-a"), verb, None)
                .unwrap_or_else(|error| panic!("{verb} after the look: {error}"))
                .expect("a work browser");
            assert_eq!(operation.settle(Dispatch::Completed), Some(seen), "{verb}");
        }
        let at = workspaces.snapshot("browser-1").unwrap().unwrap().revision;
        workspaces
            .transition("browser-1", Mode::Paused, at)
            .unwrap()
            .finish()
            .unwrap();
        let mut back = workspaces
            .transition("browser-1", Mode::Agent, at + 2)
            .unwrap();
        back.confirm_fence().unwrap();
        back.finish().unwrap();
        assert!(says(
            workspaces.begin_at("browser-1", Some("pane-a"), "click", None),
            "workspace_changed: "
        ));
    }

    async fn switch(workspaces: &Workspaces, mode: Mode) {
        let revision = workspaces.snapshot("browser-1").unwrap().unwrap().revision;
        let mut transition = workspaces.transition("browser-1", mode, revision).unwrap();
        transition.wait().await.unwrap();
        transition.confirm_fence().unwrap();
        transition.finish().unwrap();
    }

    #[tokio::test]
    async fn a_request_delayed_before_send_cannot_borrow_a_resumed_agents_new_read() {
        let workspaces = Workspaces::default();
        workspaces
            .register("browser-1", Some("pane-a"), false)
            .unwrap();
        let original = workspaces
            .begin_at("browser-1", Some("pane-a"), "marks", None)
            .unwrap()
            .unwrap()
            .finish_observation()
            .unwrap();
        switch(&workspaces, Mode::Human).await;
        switch(&workspaces, Mode::Agent).await;
        let current = workspaces
            .begin_at("browser-1", Some("pane-a"), "marks", None)
            .unwrap()
            .unwrap()
            .finish_observation()
            .unwrap();
        assert_ne!(original, current);
        let delayed = workspaces.begin_at("browser-1", Some("pane-a"), "click", Some(original));
        assert!(matches!(delayed, Err(error) if error.starts_with("workspace_stale:")));
        workspaces
            .begin_at("browser-1", Some("pane-a"), "click", Some(current))
            .unwrap()
            .unwrap()
            .finish(true);
    }

    #[tokio::test]
    async fn a_read_interrupted_by_handoff_cannot_issue_a_completion_stamp() {
        let workspaces = Workspaces::default();
        workspaces
            .register("browser-1", Some("pane-a"), false)
            .unwrap();
        let reading = workspaces
            .begin_at("browser-1", Some("pane-a"), "read", None)
            .unwrap()
            .unwrap();
        let revision = workspaces.snapshot("browser-1").unwrap().unwrap().revision;
        let mut transition = workspaces
            .transition("browser-1", Mode::Human, revision)
            .unwrap();
        assert!(reading.finish_observation().is_err());
        transition.wait().await.unwrap();
        transition.confirm_fence().unwrap();
        transition.finish().unwrap();
        assert!(
            workspaces
                .snapshot("browser-1")
                .unwrap()
                .unwrap()
                .needs_observation
        );
    }

    #[test]
    fn observation_completion_checks_owner_even_when_the_revision_is_unchanged() {
        let workspaces = Workspaces::default();
        workspaces
            .register("browser-1", Some("pane-a"), false)
            .unwrap();
        let reading = workspaces
            .begin_at("browser-1", Some("pane-a"), "read", None)
            .unwrap()
            .unwrap();
        workspaces
            .get("browser-1")
            .unwrap()
            .unwrap()
            .lock()
            .unwrap()
            .owner = Some("pane-b".into());
        assert!(reading.finish_observation().is_err());
    }

    #[test]
    fn an_original_revision_does_not_authorize_another_actor_or_managed_eval() {
        let workspaces = Workspaces::default();
        workspaces
            .register("browser-1", Some("pane-a"), false)
            .unwrap();
        let revision = workspaces
            .begin_at("browser-1", Some("pane-a"), "fields", None)
            .unwrap()
            .unwrap()
            .finish_observation()
            .unwrap();
        let other = workspaces.begin_at("browser-1", Some("pane-b"), "click", Some(revision));
        assert!(matches!(other, Err(error) if error.starts_with("workspace_owner_mismatch:")));
        let eval = workspaces.begin_at("browser-1", Some("pane-a"), "eval", Some(revision));
        assert!(matches!(eval, Err(error) if error.starts_with("workspace_eval_refused:")));
        assert!(
            workspaces
                .begin_at("ordinary", Some("pane-a"), "click", None)
                .unwrap()
                .is_none()
        );
    }
}

/// The agent goes on by its own look (t-67064): a change sent without
/// `--workspace-revision` is judged at the revision its own agent's last look
/// at that tab issued, and a tab the person holds answers at once, by name.
#[cfg(test)]
mod own_look_regressions {
    use super::super::*;
    use crate::computer_use::guard;

    const AGENT: &str = "term-21";
    const TAB: &str = "browser-4";

    /// One command sent without `--workspace-revision` down the door's own
    /// admission road, the page answering every one: what
    /// `answer_browser_command` asks of the work browsers — `open` registers
    /// by the door that reads the person's stop, every other verb is checked,
    /// admitted and settled. The refusal, when the door refused it.
    fn door(workspaces: &Workspaces, verb: &str, label: &str) -> Option<String> {
        if verb == "open" {
            return workspaces.register_agents(label, Some(AGENT)).err();
        }
        if let Err(error) = workspaces.check_actor(Some(AGENT), verb) {
            return Some(error);
        }
        let operation = match workspaces.begin_agents(label, Some(AGENT), verb, None) {
            Ok(operation) => operation,
            Err(error) => return Some(error),
        };
        let actor = match workspaces.begin_actor_target(Some(AGENT), verb, Some(label)) {
            Ok(actor) => actor,
            Err(error) => {
                if let Some(operation) = operation {
                    operation.settle(Dispatch::NotSent);
                }
                return Some(error);
            }
        };
        let looked = match operation {
            Some(operation) if zerocode_core::agent_browser::observes(verb) => {
                operation.finish_observation().err()
            }
            Some(operation) => {
                operation.settle(Dispatch::Completed);
                None
            }
            None => None,
        };
        if let Some(actor) = actor {
            actor.settle(Dispatch::Completed);
        }
        looked
    }

    /// Every command of `verbs` on the one tab, in order, by one agent: the
    /// refusals the door gave.
    fn walk(verbs: &[&str]) -> Vec<String> {
        let _hand = crate::tests::computer_desktop_wait::ONE_HAND
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard::lift();
        let workspaces = Workspaces::default();
        verbs
            .iter()
            .filter_map(|verb| door(&workspaces, verb, TAB))
            .collect()
    }

    fn changes(verbs: &[&str]) -> usize {
        verbs
            .iter()
            .filter(|verb| {
                **verb != "open"
                    && zerocode_core::agent_browser::browser_verb(verb)
                        .is_some_and(|row| row.changes_page)
            })
            .count()
    }

    /// The briefing's sequence, no `--workspace-revision` anywhere: every one
    /// of its eleven changes is taken on the agent's one look.
    #[test]
    fn the_briefings_sequence_without_a_revision_is_taken_whole() {
        const SENT: [&str; 13] = [
            "open", "read", "fill", "click", "scroll", "scroll", "scroll", "click", "scroll",
            "scroll", "goto", "fill", "click",
        ];
        let refused = walk(&SENT);
        assert_eq!(changes(&SENT), 11);
        assert!(
            refused.is_empty(),
            "{} of the sequence's 11 changes were refused: {refused:#?}",
            refused.len()
        );
    }

    /// The coordinator's own scene of 10-21 05:13–05:15 (the session's step
    /// log, steps 1–26 but the two with a mistaken label): the stretch it sent
    /// before it learnt the flag, with the plain `read` it sent after `wait`,
    /// which the step log keeps no line for. Its 16 changes were all refused
    /// for the revision they did not name; every one is taken.
    #[test]
    fn the_flagless_stretch_of_the_coordinators_scene_is_taken_whole() {
        const SENT: [&str; 25] = [
            "open", "wait", "read", "type", "click", "scroll", "scroll", "scroll", "scroll",
            "marks", "fill", "marks", "marks", "scroll", "scroll", "marks", "click", "scroll",
            "scroll", "scroll", "click", "goto", "marks", "scroll", "marks",
        ];
        let refused = walk(&SENT);
        assert_eq!(changes(&SENT), 16);
        assert!(
            refused.is_empty(),
            "{} of the scene's 16 changes were refused: {refused:#?}",
            refused.len()
        );
    }

    /// Without a look first, the changes before the agent's first look are
    /// refused — `wait` shows the agent nothing — each naming the look to
    /// send; from the look on, every change is taken.
    #[test]
    fn only_the_changes_before_the_first_look_are_refused_and_each_names_the_look() {
        const SENT: [&str; 10] = [
            "open", "wait", "type", "click", "scroll", "scroll", "marks", "fill", "scroll", "click",
        ];
        let refused = walk(&SENT);
        assert_eq!(
            refused.len(),
            4,
            "the four changes before the first look, and none after it: {refused:#?}"
        );
        for refusal in &refused {
            assert!(
                refusal.starts_with("workspace_observation_required: ")
                    && refusal.contains(&format!("zerocode-browser marks {TAB}")),
                "{refusal}"
            );
        }
    }

    /// An agent closes a tab that stands as it opened it without a look: a
    /// page that hangs answers none. One the person had, or another agent, is
    /// looked at first.
    #[test]
    fn a_tab_that_stands_as_it_was_opened_is_closed_without_a_look() {
        const OTHER: &str = "term-22";
        for (hands, taken) in [
            (&[][..], true),
            (&[(Mode::Human, AGENT), (Mode::Agent, AGENT)], false),
            (&[(Mode::Agent, OTHER)], false),
        ] {
            let workspaces = Workspaces::default();
            workspaces.register(TAB, Some(AGENT), false).unwrap();
            for &(mode, owner) in hands {
                let at = workspaces.snapshot(TAB).unwrap().unwrap().revision;
                let mut handed = workspaces
                    .transition_owned(TAB, mode, at, Some(owner))
                    .unwrap();
                handed.confirm_fence().unwrap();
                handed.finish().unwrap();
            }
            let owner = hands.last().map_or(AGENT, |&(_, owner)| owner);
            let close = workspaces.begin_at(TAB, Some(owner), "close", None);
            assert_eq!(close.is_ok(), taken, "{hands:?}");
            if let Err(refused) = close {
                assert!(
                    refused.starts_with("workspace_observation_required: "),
                    "{refused}"
                );
            }
        }
    }

    /// So does one whose page stopped answering after its agent had seen it:
    /// the look that timed out asks for another before a press, not before the
    /// tab is closed.
    #[test]
    fn a_tab_whose_page_stops_answering_after_a_look_is_closed_by_its_agent() {
        let workspaces = Workspaces::default();
        workspaces.register(TAB, Some(AGENT), false).unwrap();
        let read = || {
            workspaces
                .begin_at(TAB, Some(AGENT), "read", None)
                .unwrap()
                .unwrap()
        };
        read().finish_observation().unwrap();
        read().settle(Dispatch::Uncertain);
        let refused = |verb| workspaces.begin_at(TAB, Some(AGENT), verb, None).err();
        let press = refused("click");
        assert!(
            press
                .as_ref()
                .is_some_and(|error| error.starts_with("workspace_observation_required: ")),
            "{press:?}"
        );
        assert_eq!(refused("close"), None);
    }

    /// What an agent hears of a page that keeps silent is what the door lets
    /// it do: close the tab as it saw it last, and tell the person of one
    /// that was in other hands since.
    #[test]
    fn a_silent_tab_is_to_be_closed_only_where_its_agent_may_close_it() {
        let workspaces = Workspaces::default();
        workspaces.register(TAB, Some(AGENT), false).unwrap();
        workspaces
            .begin_at(TAB, Some(AGENT), "read", None)
            .unwrap()
            .unwrap()
            .finish_observation()
            .unwrap();
        let told_and_refused = || {
            let told = workspaces.after_failed_look(TAB, Some(AGENT), false);
            let refused = match workspaces.begin_at(TAB, Some(AGENT), "close", None) {
                Ok(close) => {
                    close.unwrap().settle(Dispatch::NotSent);
                    None
                }
                Err(refused) => Some(refused),
            };
            (
                told.unwrap()
                    .contains(&format!("zerocode-browser close {TAB}")),
                refused,
            )
        };
        assert_eq!(told_and_refused(), (true, None));
        for mode in [Mode::Human, Mode::Agent] {
            let at = workspaces.snapshot(TAB).unwrap().unwrap().revision;
            let mut handed = workspaces.transition(TAB, mode, at).unwrap();
            handed.confirm_fence().unwrap();
            handed.finish().unwrap();
        }
        let (told, refused) = told_and_refused();
        assert!(!told, "told to close a tab the door keeps");
        assert!(
            refused
                .as_ref()
                .is_some_and(|error| error.starts_with("workspace_changed: ")),
            "{refused:?}"
        );
    }

    /// A box a page raises is the person's to answer in a tab of their own and
    /// in one they hold by hand or are taking. In every other work browser — paused, brought
    /// back with no agent, or out of reach for the moment — it is put away.
    #[test]
    fn a_page_box_is_the_persons_only_where_they_hold_the_tab() {
        let workspaces = Workspaces::default();
        assert!(workspaces.persons_box(TAB), "no work browser");
        workspaces.register(TAB, Some(AGENT), false).unwrap();
        workspaces.register("browser-back", None, true).unwrap();
        assert!(!workspaces.persons_box(TAB));
        assert!(!workspaces.persons_box("browser-back"));
        for (mode, persons) in [
            (Mode::Human, true),
            (Mode::Paused, false),
            (Mode::Agent, false),
        ] {
            let at = workspaces.snapshot(TAB).unwrap().unwrap().revision;
            let mut handed = workspaces.transition(TAB, mode, at).unwrap();
            assert_eq!(
                workspaces.persons_box(TAB),
                persons,
                "on its way to {mode:?}"
            );
            handed.confirm_fence().unwrap();
            handed.finish().unwrap();
            assert_eq!(workspaces.persons_box(TAB), persons, "{mode:?}");
        }
        // The window's own thread may hold either lock as CEF asks: no wait.
        let tab = workspaces.get(TAB).unwrap().unwrap();
        let state = tab.lock().unwrap();
        assert!(!workspaces.persons_box(TAB));
        drop(state);
        let list = workspaces.lock().unwrap();
        assert!(workspaces.persons_box(TAB), "drawn, as it was before");
        drop(list);
    }

    /// A tab the person holds answers every agent verb at once and by name
    /// (t-67064) — a look as much as a change — and the agent's `open` beside
    /// it names that tab and the person's 「다시 맡기기」.
    #[test]
    fn a_tab_the_person_holds_answers_the_agent_at_once_by_name() {
        let _hand = crate::tests::computer_desktop_wait::ONE_HAND
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard::lift();
        let workspaces = Workspaces::default();
        workspaces.register(TAB, Some(AGENT), false).unwrap();
        let at = workspaces.snapshot(TAB).unwrap().unwrap().revision;
        let mut transition = workspaces.transition(TAB, Mode::Human, at).unwrap();
        transition.confirm_fence().unwrap();
        transition.finish().unwrap();
        let held = format!("workspace_person_controlled: 작업 브라우저 {TAB}: ");
        for verb in [
            "marks",
            "fields",
            "click",
            "read",
            "screenshot",
            "scroll",
            "type",
            "fill",
            "goto",
            "find",
            "close",
        ] {
            let began = Instant::now();
            let said = workspaces.check_actor(Some(AGENT), verb).and_then(|()| {
                workspaces
                    .begin_agents(TAB, Some(AGENT), verb, None)
                    .map(|_| ())
            });
            let took = began.elapsed();
            assert!(took < Duration::from_secs(1), "{verb} took {took:?}");
            assert!(
                said.as_ref().is_err_and(
                    |error| error.starts_with(&held) && error.contains("「다시 맡기기」")
                ),
                "{verb}: {said:?}"
            );
        }
        let opened = workspaces.register_agents("browser-5", Some(AGENT));
        assert!(
            opened
                .as_ref()
                .is_err_and(|error| error.starts_with(&held) && error.contains("「다시 맡기기」")),
            "{:?}",
            opened.map(|snapshot| snapshot.mode)
        );
    }

    /// Another agent's look never lends its revision (t-67064): a tab handed
    /// to another agent keeps none of its last owner's looks, and the new
    /// owner's change without a revision waits for its own look.
    #[test]
    fn a_tab_handed_to_another_agent_keeps_none_of_its_last_owners_looks() {
        const OTHER: &str = "term-22";
        let _hand = crate::tests::computer_desktop_wait::ONE_HAND
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard::lift();
        let workspaces = Workspaces::default();
        workspaces.register(TAB, Some(AGENT), false).unwrap();
        workspaces
            .begin_at(TAB, Some(AGENT), "marks", None)
            .unwrap()
            .unwrap()
            .finish_observation()
            .unwrap();
        let at = workspaces.snapshot(TAB).unwrap().unwrap().revision;
        let mut handed = workspaces
            .transition_owned(TAB, Mode::Agent, at, Some(OTHER))
            .unwrap();
        handed.confirm_fence().unwrap();
        handed.finish().unwrap();
        let theirs = workspaces.begin_at(TAB, Some(OTHER), "click", None).err();
        let standing = workspaces.standing_agents(TAB, Some(OTHER)).unwrap();
        assert!(
            theirs
                .as_ref()
                .is_some_and(|error| error.starts_with("workspace_observation_required: ")),
            "{theirs:?}"
        );
        assert_eq!(standing.map(|standing| standing.seen), Some(None));
    }

    /// A look whose page never answers is answered at once when the person
    /// takes its tab (t-67064): the person's tab by name, well inside a
    /// second, and the handoff then drains; while nobody takes the tab, the
    /// look waits for its page.
    #[tokio::test]
    async fn a_look_whose_page_never_answers_is_answered_at_once_when_the_person_takes_its_tab() {
        let workspaces = Arc::new(Workspaces::default());
        workspaces.register(TAB, Some(AGENT), false).unwrap();
        let look = workspaces
            .begin_at(TAB, Some(AGENT), "marks", None)
            .unwrap()
            .unwrap();
        let waiting = tokio::time::timeout(
            Duration::from_millis(50),
            unless_taken(Some(&look), std::future::pending::<()>()),
        )
        .await;
        assert!(waiting.is_err(), "a look on a tab nobody took waits");
        let taker = {
            let workspaces = workspaces.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(20)).await;
                let at = workspaces.snapshot(TAB).unwrap().unwrap().revision;
                let mut transition = workspaces.transition(TAB, Mode::Human, at).unwrap();
                transition.wait().await.unwrap();
                transition.confirm_fence().unwrap();
                transition.finish().unwrap()
            })
        };
        let began = Instant::now();
        let answered = tokio::time::timeout(
            Duration::from_secs(1),
            unless_taken(Some(&look), std::future::pending::<()>()),
        )
        .await;
        let took = began.elapsed();
        drop(look);
        let handed = tokio::time::timeout(Duration::from_secs(1), taker)
            .await
            .expect("the handoff drains once the look is answered")
            .unwrap();
        assert!(
            matches!(&answered, Ok(Err(error))
                if error.starts_with(&format!("workspace_person_controlled: 작업 브라우저 {TAB}: "))),
            "{answered:?} after {took:?}"
        );
        assert!(took < Duration::from_secs(1), "{took:?}");
        assert_eq!(handed.mode, Mode::Human);
    }

    /// A change in flight is not cut short by its tab's handoff: the handoff
    /// waits for it whole, as it always did (t-62872).
    #[tokio::test]
    async fn a_change_in_flight_is_waited_for_whole() {
        let workspaces = Workspaces::default();
        workspaces.register(TAB, Some(AGENT), false).unwrap();
        workspaces
            .begin_at(TAB, Some(AGENT), "read", None)
            .unwrap()
            .unwrap()
            .finish_observation()
            .unwrap();
        let click = workspaces
            .begin_at(TAB, Some(AGENT), "click", None)
            .unwrap()
            .unwrap();
        let at = workspaces.snapshot(TAB).unwrap().unwrap().revision;
        let _transition = workspaces.transition(TAB, Mode::Human, at).unwrap();
        let pressed = tokio::time::timeout(
            Duration::from_millis(50),
            unless_taken(Some(&click), async { "pressed" }),
        )
        .await;
        assert_eq!(pressed, Ok(Ok("pressed")));
        click.settle(Dispatch::Completed);
    }

    /// `tabs` says who holds each of the agent's work browsers (t-67064): its
    /// mode, the revision the agent's own look issued, and the tab's own —
    /// and leaves off another agent's, and every one while the person's stop
    /// stands (t-62872).
    #[test]
    fn tabs_say_who_holds_each_work_browser_and_the_agents_own_look() {
        use zerocode_core::computer_use::STOP_REASON_HOTKEY;
        let _hand = crate::tests::computer_desktop_wait::ONE_HAND
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard::lift();
        let workspaces = Workspaces::default();
        for label in ["browser-4", "browser-5", "browser-6"] {
            workspaces.register(label, Some(AGENT), false).unwrap();
        }
        workspaces
            .register("browser-7", Some("term-22"), false)
            .unwrap();
        let seen = workspaces
            .begin_at("browser-4", Some(AGENT), "marks", None)
            .unwrap()
            .unwrap()
            .finish_observation()
            .unwrap();
        let hand = |label: &str, mode: Mode| {
            let at = workspaces.snapshot(label).unwrap().unwrap().revision;
            let mut transition = workspaces.transition(label, mode, at).unwrap();
            if mode != Mode::Paused {
                transition.confirm_fence().unwrap();
            }
            transition.finish().unwrap().revision
        };
        let held = hand("browser-5", Mode::Human);
        let paused = hand("browser-6", Mode::Paused);
        let standing = |label: &str| workspaces.standing_agents(label, Some(AGENT));
        assert_eq!(
            standing("browser-4"),
            Ok(Some(Standing {
                mode: "agent",
                seen: Some(seen),
                revision: seen
            }))
        );
        assert_eq!(
            standing("browser-5"),
            Ok(Some(Standing {
                mode: "person",
                seen: None,
                revision: held
            }))
        );
        assert_eq!(
            standing("browser-6"),
            Ok(Some(Standing {
                mode: "paused",
                seen: None,
                revision: paused
            }))
        );
        assert!(standing("browser-7").is_err(), "another agent's tab");
        assert_eq!(standing("ordinary"), Ok(None));
        guard::adopt(STOP_REASON_HOTKEY);
        let stopped = standing("browser-4");
        guard::lift();
        assert!(
            stopped
                .as_ref()
                .is_err_and(|error| error.starts_with("workspace_person_stopped:")),
            "{stopped:?}"
        );
    }

    /// A look its page did not answer says what to do next (t-67064): on a
    /// tab still in the agent's hands, whether the page is busy loading and
    /// the look to send again; on one the person took, who holds it; on
    /// another agent's, nothing.
    #[test]
    fn a_look_its_page_did_not_answer_says_what_to_do_next() {
        let workspaces = Workspaces::default();
        workspaces.register(TAB, Some(AGENT), false).unwrap();
        let loading = workspaces.after_failed_look(TAB, Some(AGENT), true);
        let idle = workspaces.after_failed_look(TAB, Some(AGENT), false);
        let theirs = workspaces.after_failed_look(TAB, Some("term-22"), false);
        let at = workspaces.snapshot(TAB).unwrap().unwrap().revision;
        let mut taken = workspaces.transition(TAB, Mode::Human, at).unwrap();
        taken.confirm_fence().unwrap();
        taken.finish().unwrap();
        let held = workspaces.after_failed_look(TAB, Some(AGENT), false);
        assert!(
            loading.as_deref().is_some_and(|next| next
                .starts_with("workspace_look_unanswered: 페이지가 아직 로딩 중입니다 — ")
                && next.contains("zerocode-browser marks browser-4")),
            "{loading:?}"
        );
        assert!(
            idle.as_deref()
                .is_some_and(|next| next
                    .starts_with("workspace_look_unanswered: 페이지가 답하지 않았습니다 — ")),
            "{idle:?}"
        );
        assert_eq!(theirs, None);
        assert!(
            held.as_deref()
                .is_some_and(|next| next.starts_with("workspace_person_controlled: ")),
            "{held:?}"
        );
    }

    /// The letter a hand-back sends (t-67064): the tab, its mode, its new
    /// revision, 「이어서 하세요」 and the look to send — and its receipt.
    #[test]
    fn a_hand_back_letter_says_the_tab_its_mode_and_revision_and_the_next_look() {
        let (body, receipt) = handed_back(TAB, 9);
        assert_eq!(
            body,
            "작업 브라우저 browser-4: 사람이 다시 맡겼습니다 — mode agent, workspaceRevision 9. 이어서 하세요: zerocode-browser marks browser-4로 다시 보고 이어 가세요"
        );
        assert_eq!(receipt, "browser-handback:browser-4:9");
    }

    /// Every word this module refuses in says what to do next (t-67064): each
    /// refusal is written in the one block, and each ends — after its ` — `
    /// — on the command an agent types or the person it waits for.
    #[test]
    fn every_refusal_says_what_to_do_next() {
        // Spelt in halves: the first whole spelling in the file must be the
        // code's own. The production code runs to this module's declaration
        // — past the `#[cfg(test)]` helpers it holds (t-158182).
        let source = include_str!("browser_workspace.rs");
        let production = &source[source.find(concat!("const ", "WORKSPACE_CAP")).unwrap()
            ..source
                .find("#[cfg(test)]\n#[path = \"browser_workspace_tests.rs\"]")
                .unwrap()];
        let block = &production[production.find("/* ---- refusals (t-67064)").unwrap()
            ..production.find("/* ---- end of refusals ---- */").unwrap()];
        let outside = production.replace(block, "");
        assert_eq!(
            outside.matches("\"workspace_").count(),
            0,
            "a refusal written outside the one block"
        );
        let refusals = [
            unavailable(AGENTS_UNREADABLE),
            snapshot_busy(),
            changed(),
            stale(TAB),
            look_first(TAB),
            moved_since_look(TAB),
            look_unanswered(TAB, true, true),
            look_unanswered(TAB, false, false),
            person_controlled(TAB),
            paused(TAB, Resume::Observe),
            paused(TAB, Resume::Person),
            PERSONS_STOPPED.to_string(),
            busy(TAB),
            actor_required(),
            verb_unknown(),
            owner_mismatch(),
            eval_refused(TAB),
            history_unsupported(),
            limit("작업 브라우저 수"),
            exists(),
            mode_invalid(),
            missing(),
            owner_required(),
        ];
        let code = |text: &str| {
            text.split([':', '['])
                .next()
                .unwrap_or_default()
                .to_string()
        };
        let listed: BTreeSet<String> = refusals
            .iter()
            .map(|refusal| code(refusal.as_str()))
            .collect();
        for (at, _) in block.match_indices("\"workspace_") {
            let written = code(&block[at + 1..]);
            assert!(
                listed.contains(&written),
                "`{written}` is missing from this list"
            );
        }
        for refusal in &refusals {
            let (code, next) = refusal
                .split_once(" — ")
                .unwrap_or_else(|| panic!("no next step: {refusal}"));
            assert!(code.starts_with("workspace_"), "{refusal}");
            assert!(
                next.contains("zerocode-browser ")
                    || next.contains("사람에게 알리세요")
                    || next.contains("다시 요청하세요")
                    || next.contains("다시 보내세요")
                    || next.contains("띠에서"),
                "{refusal}"
            );
        }
        for agents in [
            changed(),
            stale(TAB),
            look_first(TAB),
            moved_since_look(TAB),
            look_unanswered(TAB, true, true),
            look_unanswered(TAB, false, false),
            person_controlled(TAB),
            paused(TAB, Resume::Observe),
            paused(TAB, Resume::Person),
            PERSONS_STOPPED.to_string(),
            actor_required(),
            verb_unknown(),
            owner_mismatch(),
            eval_refused(TAB),
            history_unsupported(),
            limit("작업 브라우저 수"),
            exists(),
        ] {
            assert!(agents.contains("zerocode-browser "), "{agents}");
        }
    }
}

#[cfg(test)]
mod review_regressions {
    use super::super::*;

    fn owned() -> Workspaces {
        let workspaces = Workspaces::default();
        workspaces
            .register("browser-1", Some("term-1"), false)
            .unwrap();
        workspaces
    }

    #[test]
    fn a_failed_mutation_pauses_before_a_late_page_reply() {
        let workspaces = owned();
        workspaces
            .begin("browser-1", Some("term-1"), "read")
            .unwrap()
            .unwrap()
            .finish(true);
        workspaces
            .begin("browser-1", Some("term-1"), "click")
            .unwrap()
            .unwrap()
            .finish(false);
        assert_eq!(
            workspaces.snapshot("browser-1").unwrap().unwrap().mode,
            Mode::Paused
        );
    }

    #[test]
    fn an_unbound_workspace_is_paused_without_a_restore_flag() {
        let workspaces = Workspaces::default();
        assert_eq!(
            workspaces.register("browser-1", None, false).unwrap().mode,
            Mode::Paused
        );
    }

    #[test]
    fn an_unbound_workspace_cannot_be_resumed_by_the_first_agent() {
        let workspaces = Workspaces::default();
        workspaces.register("browser-1", None, false).unwrap();
        assert!(workspaces.transition("browser-1", Mode::Agent, 1).is_err());
    }

    #[test]
    fn arbitrary_eval_cannot_schedule_a_write_in_a_managed_workspace() {
        let workspaces = owned();
        workspaces
            .begin("browser-1", Some("term-1"), "read")
            .unwrap()
            .unwrap()
            .finish(true);
        assert!(
            workspaces
                .begin("browser-1", Some("term-1"), "eval")
                .is_err()
        );
    }

    #[test]
    fn an_unknown_verb_is_refused_before_an_operation_is_created() {
        let workspaces = owned();
        workspaces
            .begin("browser-1", Some("term-1"), "read")
            .unwrap()
            .unwrap()
            .finish(true);
        assert!(
            workspaces
                .begin("browser-1", Some("term-1"), "unknown")
                .is_err()
        );
    }

    #[test]
    fn dropping_a_transition_leaves_actionable_paused_state() {
        let workspaces = owned();
        drop(workspaces.transition("browser-1", Mode::Human, 1).unwrap());
        assert_eq!(
            workspaces.snapshot("browser-1").unwrap().unwrap().mode,
            Mode::Paused
        );
    }

    #[test]
    fn one_paused_tab_blocks_its_owners_other_tab_mutations() {
        let workspaces = owned();
        workspaces
            .register("browser-2", Some("term-1"), false)
            .unwrap();
        workspaces
            .begin("browser-2", Some("term-1"), "read")
            .unwrap()
            .unwrap()
            .finish(true);
        workspaces
            .transition("browser-1", Mode::Paused, 1)
            .unwrap()
            .finish()
            .unwrap();
        assert!(
            workspaces
                .begin("browser-2", Some("term-1"), "click")
                .is_err()
        );
        assert!(
            workspaces
                .begin("browser-person", Some("term-1"), "goto")
                .is_err()
        );
    }

    #[test]
    fn nil_actors_cannot_use_unmanaged_tabs() {
        assert!(
            Workspaces::default()
                .begin("browser-person", None, "read")
                .is_err()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;

    fn opened() -> Workspaces {
        let workspaces = Workspaces::default();
        workspaces
            .register("browser-1", Some("pane-a"), false)
            .unwrap();
        workspaces
    }

    fn observe(workspaces: &Workspaces) {
        workspaces
            .begin("browser-1", Some("pane-a"), "read")
            .unwrap()
            .unwrap()
            .finish(true);
    }

    async fn change(workspaces: &Workspaces, target: Mode) -> Snapshot {
        let revision = workspaces.snapshot("browser-1").unwrap().unwrap().revision;
        let mut transition = workspaces
            .transition("browser-1", target, revision)
            .unwrap();
        transition.wait().await.unwrap();
        if target != Mode::Paused {
            transition.confirm_fence().unwrap();
        }
        transition.finish().unwrap()
    }

    #[test]
    fn a_new_workspace_hides_native_input_and_requires_a_fresh_observation() {
        let workspaces = opened();
        assert!(!workspaces.allows_person("browser-1").unwrap());
        assert!(
            workspaces
                .begin("browser-1", Some("pane-a"), "click")
                .is_err()
        );
        observe(&workspaces);
        workspaces
            .begin("browser-1", Some("pane-a"), "click")
            .unwrap()
            .unwrap()
            .finish(true);
    }

    #[test]
    fn an_unmanaged_person_tab_is_not_silently_registered() {
        let workspaces = opened();
        assert!(
            workspaces
                .begin("browser-2", Some("pane-a"), "read")
                .unwrap()
                .is_none()
        );
        assert!(workspaces.allows_person("browser-2").unwrap());
        assert_eq!(workspaces.snapshots().unwrap().len(), 1);
    }

    #[test]
    fn a_restored_workspace_starts_paused_without_an_old_actor() {
        let workspaces = Workspaces::default();
        let snapshot = workspaces.register("browser-1", None, true).unwrap();
        assert_eq!(snapshot.mode, Mode::Paused);
        assert!(
            workspaces
                .begin("browser-1", Some("pane-a"), "goto")
                .is_err()
        );
        assert!(!workspaces.allows_person("browser-1").unwrap());
    }

    #[tokio::test]
    async fn observing_a_paused_workspace_does_not_claim_its_next_run() {
        let workspaces = Workspaces::default();
        workspaces.register("browser-1", None, true).unwrap();
        assert!(
            workspaces
                .begin("browser-1", Some("pane-b"), "read")
                .is_err()
        );
        assert!(workspaces.transition("browser-1", Mode::Agent, 1).is_err());
        let mut transition = workspaces
            .transition_owned("browser-1", Mode::Agent, 1, Some("pane-a"))
            .unwrap();
        transition.wait().await.unwrap();
        transition.confirm_fence().unwrap();
        transition.finish().unwrap();
        observe(&workspaces);
        workspaces
            .begin("browser-1", Some("pane-a"), "click")
            .unwrap()
            .unwrap()
            .finish(true);
        assert!(
            workspaces
                .begin("browser-1", Some("pane-b"), "read")
                .is_err()
        );
    }

    #[test]
    fn another_actor_cannot_read_or_write_an_owned_workspace() {
        let workspaces = opened();
        for verb in ["read", "marks", "eval", "click", "close"] {
            assert!(workspaces.begin("browser-1", Some("pane-b"), verb).is_err());
            assert!(workspaces.begin("browser-1", None, verb).is_err());
        }
    }

    #[tokio::test]
    async fn takeover_waits_for_the_in_flight_operation_and_blocks_new_input() {
        let workspaces = opened();
        observe(&workspaces);
        let operation = workspaces
            .begin("browser-1", Some("pane-a"), "click")
            .unwrap()
            .unwrap();
        let mut transition = workspaces.transition("browser-1", Mode::Human, 1).unwrap();
        assert_eq!(transition.snapshot().unwrap().mode, Mode::Pausing);
        assert!(!workspaces.allows_person("browser-1").unwrap());
        assert!(
            workspaces
                .begin("browser-1", Some("pane-a"), "eval")
                .is_err()
        );
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(5), transition.wait())
                .await
                .is_err()
        );
        operation.finish(true);
        transition.wait().await.unwrap();
        transition.confirm_fence().unwrap();
        assert_eq!(transition.finish().unwrap().mode, Mode::Human);
        assert!(workspaces.allows_person("browser-1").unwrap());
    }

    #[tokio::test]
    async fn every_page_mutation_including_eval_is_blocked_during_human_control() {
        let workspaces = opened();
        change(&workspaces, Mode::Human).await;
        for verb in [
            "eval", "click", "type", "fill", "goto", "close", "viewport", "scroll", "find",
        ] {
            assert!(
                workspaces.begin("browser-1", Some("pane-a"), verb).is_err(),
                "{verb}"
            );
        }
        assert!(
            workspaces
                .begin("browser-1", Some("pane-a"), "read")
                .is_err()
        );
        assert!(
            workspaces
                .snapshot("browser-1")
                .unwrap()
                .unwrap()
                .needs_observation
        );
    }

    #[tokio::test]
    async fn a_resume_requires_observation_after_the_control_transition() {
        let workspaces = opened();
        observe(&workspaces);
        change(&workspaces, Mode::Human).await;
        assert!(
            workspaces
                .begin("browser-1", Some("pane-a"), "read")
                .is_err()
        );
        change(&workspaces, Mode::Agent).await;
        assert!(
            workspaces
                .begin("browser-1", Some("pane-a"), "fill")
                .is_err()
        );
        observe(&workspaces);
        workspaces
            .begin("browser-1", Some("pane-a"), "fill")
            .unwrap()
            .unwrap()
            .finish(true);
    }

    #[test]
    fn a_stale_control_response_cannot_replace_the_newer_transition() {
        let workspaces = opened();
        let old = workspaces.transition("browser-1", Mode::Human, 1).unwrap();
        assert!(workspaces.transition("browser-1", Mode::Agent, 1).is_err());
        let newer = workspaces.transition("browser-1", Mode::Paused, 2).unwrap();
        assert!(old.finish().is_err());
        assert_eq!(newer.finish().unwrap().mode, Mode::Paused);
    }

    #[tokio::test]
    async fn a_cancelled_input_cannot_satisfy_a_pending_takeover() {
        let workspaces = opened();
        observe(&workspaces);
        let operation = workspaces
            .begin("browser-1", Some("pane-a"), "type")
            .unwrap()
            .unwrap();
        let transition = workspaces.transition("browser-1", Mode::Human, 1).unwrap();
        drop(operation);
        assert!(transition.wait().await.is_err());
        assert!(!workspaces.allows_person("browser-1").unwrap());
    }

    #[tokio::test]
    async fn closing_a_workspace_invalidates_held_operations_and_transitions() {
        let workspaces = opened();
        let transition = workspaces.transition("browser-1", Mode::Human, 1).unwrap();
        workspaces.remove("browser-1").unwrap();
        assert!(transition.wait().await.is_err());
        assert!(workspaces.snapshots().unwrap().is_empty());
    }

    /// The person's one stop pauses a work browser while its agent keeps
    /// sending input from another thread (t-62872): an input is admitted
    /// before the pause began — and the pause waits for it — or refused; none
    /// is admitted once the pause began, and the pause leaves nothing in
    /// flight.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_pause_racing_an_agents_input_admits_none_once_it_began() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        const ROUNDS: usize = 200;
        for _ in 0..ROUNDS {
            let workspaces = Arc::new(opened());
            observe(&workspaces);
            let before = workspaces.snapshot("browser-1").unwrap().unwrap().revision;
            let paused = Arc::new(AtomicBool::new(false));
            let landed = Arc::new(AtomicUsize::new(0));
            let agent = {
                let workspaces = workspaces.clone();
                let paused = paused.clone();
                let landed = landed.clone();
                std::thread::spawn(move || {
                    let mut admitted = Vec::new();
                    while !paused.load(Ordering::Acquire) {
                        let seen = workspaces.snapshot("browser-1").unwrap().unwrap().revision;
                        if let Ok(Some(operation)) =
                            workspaces.begin_at("browser-1", Some("pane-a"), "click", Some(seen))
                        {
                            admitted.push(operation.revision);
                            landed.fetch_add(1, Ordering::AcqRel);
                            operation.finish(true);
                        }
                    }
                    admitted
                })
            };
            // The pause comes while the agent's input is already landing.
            while landed.load(Ordering::Acquire) == 0 {
                std::thread::yield_now();
            }
            let transition = workspaces
                .transition("browser-1", Mode::Paused, before)
                .unwrap();
            transition.wait().await.unwrap();
            let left = transition.finish().unwrap();
            let again = Some(left.revision);
            let after = workspaces.begin_at("browser-1", Some("pane-a"), "click", again);
            paused.store(true, Ordering::Release);
            let admitted = agent.join().unwrap();
            assert!(!admitted.is_empty(), "the agent's input raced the pause");
            assert!(
                admitted.iter().all(|revision| *revision == before),
                "an input was admitted after the pause began at {before}: {admitted:?}"
            );
            assert_eq!(left.mode, Mode::Paused);
            assert_eq!(left.in_flight, 0, "the pause leaves nothing in flight");
            assert!(after.is_err(), "nothing is admitted once paused");
        }
    }

    /// The person's stop at the work browsers' door (t-62872): an agent that
    /// keeps sending input from another thread gets none in once the person's
    /// stop is made, though the window has not paused its browser yet — its
    /// walk is still on the way — and the pause that follows finds nothing in
    /// flight. The inputs admitted between the person's stop and the window's
    /// pause, over every round, are what the stop holds at nought.
    #[test]
    fn no_agent_input_gets_in_between_the_persons_stop_and_the_windows_pause() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use zerocode_core::computer_use::STOP_REASON_WINDOW;
        const ROUNDS: usize = 50;
        const TRIES_AFTER: usize = 64;
        let _hand = crate::tests::computer_desktop_wait::ONE_HAND
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (mut between, mut tried) = (0, 0);
        for _ in 0..ROUNDS {
            crate::computer_use::guard::lift();
            let workspaces = Arc::new(opened());
            observe(&workspaces);
            let stopped = Arc::new(AtomicBool::new(false));
            let done = Arc::new(AtomicBool::new(false));
            let landed = Arc::new(AtomicUsize::new(0));
            let tries_after = Arc::new(AtomicUsize::new(0));
            let agent = {
                let (workspaces, stopped, done) =
                    (workspaces.clone(), stopped.clone(), done.clone());
                let (landed, tries_after) = (landed.clone(), tries_after.clone());
                std::thread::spawn(move || {
                    let mut after = 0;
                    while !done.load(Ordering::Acquire) {
                        let late = stopped.load(Ordering::Acquire);
                        let seen = workspaces.snapshot("browser-1").unwrap().unwrap().revision;
                        if let Ok(Some(operation)) = workspaces.begin_agents(
                            "browser-1",
                            Some("pane-a"),
                            "click",
                            Some(seen),
                        ) {
                            landed.fetch_add(1, Ordering::AcqRel);
                            after += usize::from(late);
                            operation.finish(true);
                        }
                        if late {
                            tries_after.fetch_add(1, Ordering::AcqRel);
                        }
                    }
                    after
                })
            };
            while landed.load(Ordering::Acquire) == 0 {
                std::thread::yield_now();
            }
            crate::computer_use::guard::stop(STOP_REASON_WINDOW);
            stopped.store(true, Ordering::Release);
            // The window's walk is still on the way: the agent keeps trying.
            while tries_after.load(Ordering::Acquire) < TRIES_AFTER {
                std::thread::yield_now();
            }
            let revision = workspaces.snapshot("browser-1").unwrap().unwrap().revision;
            let transition = workspaces
                .transition("browser-1", Mode::Paused, revision)
                .unwrap();
            runtime.block_on(transition.wait()).unwrap();
            let left = transition.finish().unwrap();
            done.store(true, Ordering::Release);
            between += agent.join().unwrap();
            tried += tries_after.load(Ordering::Acquire);
            crate::computer_use::guard::lift();
            assert_eq!(left.mode, Mode::Paused);
            assert_eq!(left.in_flight, 0, "the pause leaves nothing in flight");
        }
        assert!(
            tried >= ROUNDS * TRIES_AFTER,
            "the agent kept trying after every stop: {tried}"
        );
        assert_eq!(
            between, 0,
            "agent inputs admitted after the person's stop and before the window's pause, over {ROUNDS} rounds: {between}"
        );
    }

    /// While the person's stop stands (t-62872) an agent's `open` registers no
    /// work browser, and every verb an agent sends to a work browser — a read
    /// as much as an input — is refused in words that say the person stopped
    /// it. A browser that is no work browser is not the stop's, nor is an
    /// agent's own stop the person's; once the person's stop is lifted, the
    /// door opens again for a browser in the agent's hands.
    #[test]
    fn the_persons_stop_refuses_an_agents_open_and_every_verb_on_a_work_browser() {
        use zerocode_core::computer_use::{STOP_REASON_HOTKEY, STOP_REASON_REQUEST};
        fn person<T>(result: &Result<T, String>) -> bool {
            result
                .as_ref()
                .is_err_and(|error| error.starts_with("workspace_person_stopped:"))
        }
        let _hand = crate::tests::computer_desktop_wait::ONE_HAND
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let admitted = |result: Result<Option<Operation>, String>| {
            result.map(|operation| operation.map(|operation| operation.finish(true)).is_some())
        };
        crate::computer_use::guard::lift();
        let workspaces = opened();
        observe(&workspaces);
        let revision = workspaces.snapshot("browser-1").unwrap().unwrap().revision;
        crate::computer_use::guard::adopt(STOP_REASON_HOTKEY);
        let open = workspaces.register_agents("browser-2", Some("pane-a"));
        let registered = workspaces.snapshot("browser-2").unwrap().is_some();
        let read = workspaces.begin_agents("browser-1", Some("pane-a"), "read", None);
        let read_refused = person(&read);
        let read = admitted(read);
        let click = workspaces.begin_agents("browser-1", Some("pane-a"), "click", Some(revision));
        let click_refused = person(&click);
        let click = admitted(click);
        let ordinary = admitted(workspaces.begin_agents("ordinary", Some("pane-a"), "read", None));
        crate::computer_use::guard::lift();
        crate::computer_use::guard::stop(STOP_REASON_REQUEST);
        let under_agents_stop =
            admitted(workspaces.begin_agents("browser-1", Some("pane-a"), "read", None));
        crate::computer_use::guard::lift();
        let lifted = admitted(workspaces.begin_agents("browser-1", Some("pane-a"), "read", None));
        let open_lifted = workspaces
            .register_agents("browser-3", Some("pane-a"))
            .map(|snapshot| snapshot.mode);
        assert!(
            person(&open) && !registered,
            "an agent's open while the person's stop stands registers no work browser: {:?}",
            open.map(|snapshot| snapshot.mode)
        );
        assert!(
            read_refused && click_refused,
            "a read and an input on a work browser are refused in the person's words: {read:?} {click:?}"
        );
        assert_eq!(
            ordinary,
            Ok(false),
            "a browser that is no work browser is not the stop's"
        );
        assert_eq!(
            under_agents_stop,
            Ok(true),
            "an agent's own stop is not the person's"
        );
        assert_eq!(lifted, Ok(true), "the lifted stop opens the door again");
        assert_eq!(open_lifted, Ok(Mode::Agent), "and an agent may open again");
    }

    #[test]
    fn simultaneous_commands_do_not_overlap_on_one_workspace() {
        let workspaces = opened();
        let operation = workspaces
            .begin("browser-1", Some("pane-a"), "read")
            .unwrap()
            .unwrap();
        assert!(
            workspaces
                .begin("browser-1", Some("pane-a"), "marks")
                .is_err()
        );
        operation.finish(true);
        assert_eq!(
            workspaces.snapshot("browser-1").unwrap().unwrap().in_flight,
            0
        );
    }
}

#[cfg(test)]
mod boundary_tests {
    use super::super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn owned() -> Workspaces {
        let workspaces = Workspaces::default();
        workspaces
            .register("browser-1", Some("term-1"), false)
            .unwrap();
        workspaces
    }

    fn observe(workspaces: &Workspaces) {
        workspaces
            .begin("browser-1", Some("term-1"), "read")
            .unwrap()
            .unwrap()
            .finish(true);
    }

    fn change(workspaces: &Workspaces, mode: Mode) -> Snapshot {
        let revision = workspaces.snapshot("browser-1").unwrap().unwrap().revision;
        let mut transition = workspaces.transition("browser-1", mode, revision).unwrap();
        if mode != Mode::Paused {
            transition.confirm_fence().unwrap();
        }
        transition.finish().unwrap()
    }

    #[test]
    fn human_control_refuses_every_registered_agent_verb_without_changing_visibility() {
        let workspaces = owned();
        change(&workspaces, Mode::Human);
        for row in zerocode_core::agent_browser::BROWSER_VERBS {
            assert!(
                workspaces
                    .begin("browser-1", Some("term-1"), row.word)
                    .is_err(),
                "{}",
                row.word
            );
            assert!(
                workspaces.allows_person("browser-1").unwrap(),
                "{}",
                row.word
            );
            assert_eq!(
                workspaces.snapshot("browser-1").unwrap().unwrap().in_flight,
                0
            );
        }
        assert!(
            !workspaces
                .allows_agent_metadata("browser-1", Some("term-1"))
                .unwrap()
        );
    }

    #[test]
    fn an_uncertain_mutation_requires_a_page_fence_before_human_control() {
        let workspaces = owned();
        observe(&workspaces);
        workspaces
            .begin("browser-1", Some("term-1"), "click")
            .unwrap()
            .unwrap()
            .finish(false);
        let revision = workspaces.snapshot("browser-1").unwrap().unwrap().revision;
        let transition = workspaces
            .transition("browser-1", Mode::Human, revision)
            .unwrap();
        assert!(transition.finish().is_err());
        assert_eq!(
            workspaces.snapshot("browser-1").unwrap().unwrap().mode,
            Mode::Paused
        );
        assert!(!workspaces.allows_person("browser-1").unwrap());
        assert_eq!(change(&workspaces, Mode::Human).mode, Mode::Human);
    }

    #[test]
    fn a_fence_cannot_confirm_while_the_old_script_is_in_flight() {
        let workspaces = owned();
        observe(&workspaces);
        let operation = workspaces
            .begin("browser-1", Some("term-1"), "click")
            .unwrap()
            .unwrap();
        let mut transition = workspaces.transition("browser-1", Mode::Human, 1).unwrap();
        assert!(transition.confirm_fence().is_err());
        operation.finish(true);
        transition.confirm_fence().unwrap();
        assert_eq!(transition.finish().unwrap().mode, Mode::Human);
    }

    #[tokio::test]
    async fn cancellation_of_the_handoff_wait_is_paused_and_can_be_retried() {
        let workspaces = owned();
        let operation = workspaces
            .begin("browser-1", Some("term-1"), "read")
            .unwrap()
            .unwrap();
        let transition = workspaces.transition("browser-1", Mode::Human, 1).unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(1), transition.wait())
                .await
                .is_err()
        );
        drop(transition);
        assert_eq!(
            workspaces.snapshot("browser-1").unwrap().unwrap().mode,
            Mode::Paused
        );
        operation.finish(true);
        assert_eq!(change(&workspaces, Mode::Human).mode, Mode::Human);
    }

    #[test]
    fn pause_blocks_open_and_unmanaged_writes_for_the_same_owner_only() {
        let workspaces = owned();
        change(&workspaces, Mode::Paused);
        for verb in ["open", "goto", "type", "fill", "eval", "viewport", "close"] {
            assert!(
                workspaces.check_actor(Some("term-1"), verb).is_err(),
                "{verb}"
            );
            assert!(
                workspaces.begin_actor(Some("term-1"), verb).is_err(),
                "{verb}"
            );
        }
        assert!(
            workspaces
                .register("browser-2", Some("term-1"), false)
                .is_err()
        );
        assert!(workspaces.check_actor(Some("term-2"), "open").is_ok());
        assert!(
            workspaces
                .begin("browser-person", Some("term-2"), "goto")
                .unwrap()
                .is_none()
        );
        assert_eq!(workspaces.snapshots().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn handoff_drains_a_previously_accepted_unmanaged_write_by_the_owner() {
        let workspaces = owned();
        let activity = workspaces
            .begin_actor(Some("term-1"), "type")
            .unwrap()
            .unwrap();
        let mut transition = workspaces.transition("browser-1", Mode::Human, 1).unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(1), transition.wait())
                .await
                .is_err()
        );
        assert!(transition.confirm_fence().is_err());
        activity.settle(Dispatch::Completed);
        tokio::time::timeout(Duration::from_millis(100), transition.wait())
            .await
            .unwrap()
            .unwrap();
        transition.confirm_fence().unwrap();
        assert_eq!(transition.finish().unwrap().mode, Mode::Human);
    }

    #[test]
    fn changing_the_owner_cleans_the_old_owners_pause_only_when_the_transition_finishes() {
        let workspaces = owned();
        let mut transition = workspaces
            .transition_owned("browser-1", Mode::Human, 1, Some("term-2"))
            .unwrap();
        assert!(workspaces.check_actor(Some("term-1"), "open").is_err());
        transition.confirm_fence().unwrap();
        let snapshot = transition.finish().unwrap();
        assert_eq!(snapshot.owner_term.as_deref(), Some("2"));
        assert!(workspaces.check_actor(Some("term-1"), "open").is_ok());
        assert!(workspaces.check_actor(Some("term-2"), "open").is_err());
    }

    #[test]
    fn goto_after_human_control_requires_a_new_agent_observation() {
        let workspaces = owned();
        observe(&workspaces);
        change(&workspaces, Mode::Human);
        change(&workspaces, Mode::Agent);
        assert!(
            workspaces
                .begin("browser-1", Some("term-1"), "goto")
                .is_err()
        );
        assert!(
            workspaces
                .begin("browser-1", Some("term-1"), "close")
                .is_err()
        );
        observe(&workspaces);
        workspaces
            .begin("browser-1", Some("term-1"), "goto")
            .unwrap()
            .unwrap()
            .finish(true);
    }

    #[test]
    fn a_request_queued_before_handoff_cannot_borrow_a_new_observation() {
        let workspaces = owned();
        let old = workspaces.snapshot("browser-1").unwrap().unwrap().revision;
        change(&workspaces, Mode::Human);
        change(&workspaces, Mode::Agent);
        observe(&workspaces);
        assert!(
            workspaces
                .begin_at("browser-1", Some("term-1"), "click", Some(old))
                .is_err()
        );
        let current = workspaces.snapshot("browser-1").unwrap().unwrap().revision;
        workspaces
            .begin_at("browser-1", Some("term-1"), "click", Some(current))
            .unwrap()
            .unwrap()
            .finish(true);
    }

    #[test]
    fn human_mutations_require_the_current_revision_and_keep_normal_tabs_compatible() {
        let workspaces = owned();
        let human = change(&workspaces, Mode::Human);
        assert!(workspaces.begin_person("browser-1", None).is_err());
        assert!(
            workspaces
                .begin_person("browser-1", Some(human.revision - 1))
                .is_err()
        );
        workspaces
            .begin_person("browser-1", Some(human.revision))
            .unwrap()
            .unwrap()
            .finish(true);
        assert!(
            workspaces
                .begin_person("browser-person", None)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn a_late_human_popup_does_not_enter_a_later_human_session() {
        let workspaces = owned();
        let old = change(&workspaces, Mode::Human);
        change(&workspaces, Mode::Agent);
        let new = change(&workspaces, Mode::Human);
        assert!(
            workspaces
                .begin_person("browser-1", Some(old.revision))
                .is_err()
        );
        workspaces
            .begin_person("browser-1", Some(new.revision))
            .unwrap()
            .unwrap()
            .finish(true);
    }

    #[test]
    fn placement_rechecks_the_revision_at_the_native_operation() {
        let workspaces = owned();
        let old = change(&workspaces, Mode::Human);
        change(&workspaces, Mode::Agent);
        let current = change(&workspaces, Mode::Human);
        workspaces
            .with_placement("browser-1", Some(old.revision), false, |placement| {
                assert_eq!(placement, Placement::Hidden);
                Ok(())
            })
            .unwrap();
        workspaces
            .with_placement("browser-1", Some(current.revision), false, |placement| {
                assert_eq!(placement, Placement::Control);
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn agent_popup_navigation_invalidates_observation_without_an_extra_agent_request() {
        let workspaces = owned();
        observe(&workspaces);
        let navigated = AtomicUsize::new(0);
        assert!(
            workspaces
                .with_agent_popup("browser-1", 1, || {
                    navigated.fetch_add(1, Ordering::Relaxed);
                    Ok(())
                })
                .unwrap()
        );
        assert_eq!(navigated.load(Ordering::Relaxed), 1);
        assert!(
            workspaces
                .snapshot("browser-1")
                .unwrap()
                .unwrap()
                .needs_observation
        );
        assert!(
            workspaces
                .begin("browser-1", Some("term-1"), "click")
                .is_err()
        );
    }

    #[test]
    fn a_tab_says_while_one_its_page_asked_for_is_on_its_way() {
        let workspaces = owned();
        observe(&workspaces);
        let coming = |label: &str| workspaces.popup_pending(label).unwrap();
        assert!(!coming("browser-1") && !coming("browser-none"));
        assert!(workspaces.reserve_popup("browser-1", 1).unwrap());
        assert!(coming("browser-1"));
        assert!(
            workspaces
                .with_agent_popup("browser-1", 1, || Ok(()))
                .unwrap()
        );
        assert!(!coming("browser-1"));
    }

    #[test]
    fn paused_stale_and_closed_popups_never_navigate() {
        let workspaces = owned();
        let navigated = AtomicUsize::new(0);
        let paused = change(&workspaces, Mode::Paused);
        assert!(
            !workspaces
                .with_agent_popup("browser-1", paused.revision, || {
                    navigated.fetch_add(1, Ordering::Relaxed);
                    Ok(())
                })
                .unwrap()
        );
        change(&workspaces, Mode::Agent);
        assert!(
            !workspaces
                .with_agent_popup("browser-1", 1, || {
                    navigated.fetch_add(1, Ordering::Relaxed);
                    Ok(())
                })
                .unwrap()
        );
        workspaces.remove("browser-1").unwrap();
        assert!(
            !workspaces
                .with_agent_popup("browser-1", 1, || {
                    navigated.fetch_add(1, Ordering::Relaxed);
                    Ok(())
                })
                .unwrap()
        );
        assert_eq!(navigated.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn a_failed_native_popup_is_paused() {
        let workspaces = owned();
        assert!(
            workspaces
                .with_agent_popup("browser-1", 1, || Err("native unavailable".to_string()))
                .is_err()
        );
        assert_eq!(
            workspaces.snapshot("browser-1").unwrap().unwrap().mode,
            Mode::Paused
        );
    }

    #[test]
    fn every_browser_verb_uses_the_core_mutation_classification() {
        for row in zerocode_core::agent_browser::BROWSER_VERBS {
            assert!(!row.acts || row.changes_page, "{}", row.word);
        }
        let find = zerocode_core::agent_browser::browser_verb("find").unwrap();
        assert!(find.check && find.changes_page);
        for verb in ["open", "close", "viewport"] {
            assert!(
                zerocode_core::agent_browser::browser_verb(verb)
                    .unwrap()
                    .changes_page
            );
        }
    }

    #[test]
    fn cancellation_notifies_main_with_paused_state_after_releasing_the_operation() {
        let workspaces = owned();
        observe(&workspaces);
        let notices = Arc::new(Mutex::new(Vec::new()));
        let received = notices.clone();
        let operation = workspaces
            .begin("browser-1", Some("term-1"), "type")
            .unwrap()
            .unwrap()
            .notifying(move |snapshot| received.lock().unwrap().push(snapshot));
        drop(operation);
        let notices = notices.lock().unwrap();
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].mode, Mode::Paused);
        assert_eq!(notices[0].in_flight, 0);
    }

    #[test]
    fn observer_snapshots_do_not_satisfy_the_agents_observation_requirement() {
        let workspaces = owned();
        let frame = workspaces.begin_snapshot("browser-1").unwrap();
        assert!(workspaces.begin_snapshot("browser-1").is_err());
        drop(frame);
        assert!(workspaces.begin_snapshot("browser-1").is_err());
        assert!(
            workspaces
                .snapshot("browser-1")
                .unwrap()
                .unwrap()
                .needs_observation
        );
    }

    #[test]
    fn a_capture_lease_stays_exclusive_until_the_native_callback_releases_it() {
        let workspaces = owned();
        let frame = workspaces.begin_snapshot("browser-1").unwrap();
        frame.0.lock().unwrap().started = Some(Instant::now() - FRAME_INTERVAL);
        assert!(workspaces.begin_snapshot("browser-1").is_err());
        drop(frame);
        assert!(workspaces.begin_snapshot("browser-1").is_ok());
    }

    #[test]
    fn registry_and_frame_records_are_bounded_and_removed_on_close() {
        let workspaces = Workspaces::default();
        for index in 0..WORKSPACE_CAP {
            let label = format!("browser-{index}");
            workspaces.register(&label, Some("term-1"), false).unwrap();
            drop(workspaces.begin_snapshot(&label).unwrap());
        }
        assert!(
            workspaces
                .register("browser-overflow", None, false)
                .is_err()
        );
        assert!(workspaces.begin_snapshot("browser-overflow").is_err());
        workspaces.remove("browser-0").unwrap();
        assert!(workspaces.register("browser-overflow", None, false).is_ok());
        assert!(workspaces.begin_snapshot("browser-overflow").is_ok());
    }

    #[test]
    fn snapshots_keep_null_owner_and_report_the_actual_platform_capability() {
        let workspaces = Workspaces::default();
        let snapshot = workspaces.register("browser-1", None, false).unwrap();
        let value = serde_json::to_value(snapshot).unwrap();
        assert_eq!(value["mode"], "paused");
        assert!(value["ownerTerm"].is_null());
        assert_eq!(value["snapshotSupported"], cfg!(target_os = "macos"));
        assert_eq!(value["inFlight"], 0);
        assert_eq!(value["needsObservation"], true);
    }

    #[test]
    fn unavailable_state_never_grants_native_input() {
        let workspaces = Arc::new(owned());
        let broken = workspaces.clone();
        assert!(
            std::thread::spawn(move || {
                let _state = broken.held.lock().unwrap();
                panic!("poison the registry");
            })
            .join()
            .is_err()
        );
        assert!(workspaces.allows_person("browser-1").is_err());
        assert!(
            workspaces
                .begin("browser-1", Some("term-1"), "read")
                .is_err()
        );
        assert!(
            workspaces
                .with_placement("browser-1", Some(1), false, |_| -> Result<(), String> {
                    panic!("unavailable state must not show a pane")
                })
                .is_err()
        );
    }

    #[test]
    fn managed_mutations_require_an_epoch_even_when_the_owner_is_correct() {
        let workspaces = owned();
        observe(&workspaces);
        for entry in zerocode_core::agent_browser::BROWSER_VERBS {
            // A tab that stands as it was opened is closed without a look.
            if !entry.changes_page || entry.word == "close" {
                continue;
            }
            assert!(
                workspaces
                    .begin_at("browser-1", Some("term-1"), entry.word, None)
                    .is_err(),
                "{}",
                entry.word
            );
            assert_eq!(
                workspaces.snapshot("browser-1").unwrap().unwrap().in_flight,
                0,
                "{}",
                entry.word
            );
        }
    }

    #[test]
    fn a_first_observation_acquires_its_revision_only_when_it_completes() {
        let workspaces = owned();
        let initial = workspaces.snapshot("browser-1").unwrap().unwrap();
        let reading = workspaces
            .begin_at("browser-1", Some("term-1"), "read", None)
            .unwrap()
            .unwrap();
        let pending = workspaces.snapshot("browser-1").unwrap().unwrap();
        assert_eq!(pending.in_flight, 1);
        assert!(pending.needs_observation);
        assert_eq!(reading.finish_observation().unwrap(), initial.revision);
        let completed = workspaces.snapshot("browser-1").unwrap().unwrap();
        assert_eq!(completed.in_flight, 0);
        assert!(!completed.needs_observation);
    }

    #[test]
    fn a_stale_read_cannot_borrow_a_resumed_agents_revision() {
        let workspaces = owned();
        let original = workspaces.snapshot("browser-1").unwrap().unwrap().revision;
        change(&workspaces, Mode::Human);
        let current = change(&workspaces, Mode::Agent);
        let delayed = workspaces.begin_at("browser-1", Some("term-1"), "read", Some(original));
        assert!(matches!(delayed, Err(error) if error.starts_with("workspace_stale:")));
        let state = workspaces.snapshot("browser-1").unwrap().unwrap();
        assert_eq!(state.revision, current.revision);
        assert_eq!(state.in_flight, 0);
        assert!(state.needs_observation);
    }

    #[test]
    fn a_removed_workspace_cannot_be_reinterpreted_as_a_normal_visible_tab() {
        let workspaces = owned();
        let human = change(&workspaces, Mode::Human);
        workspaces.remove("browser-1").unwrap();
        workspaces
            .with_placement("browser-1", Some(human.revision), false, |placement| {
                assert_eq!(placement, Placement::Hidden);
                Ok(())
            })
            .unwrap();
        assert!(
            workspaces
                .begin_person("browser-1", Some(human.revision))
                .is_err()
        );
        workspaces
            .with_placement("browser-person", None, false, |placement| {
                assert_eq!(placement, Placement::Control);
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn an_uncertain_unmanaged_write_is_fenced_without_adopting_the_persons_tab() {
        let workspaces = owned();
        let operation = workspaces
            .begin_actor_target(Some("term-1"), "type", Some("browser-person"))
            .unwrap()
            .unwrap();
        operation.settle(Dispatch::Uncertain);
        assert_eq!(workspaces.snapshots().unwrap().len(), 1);
        assert_eq!(
            workspaces.snapshot("browser-1").unwrap().unwrap().mode,
            Mode::Paused
        );
        let revision = workspaces.snapshot("browser-1").unwrap().unwrap().revision;
        let mut transition = workspaces
            .transition("browser-1", Mode::Human, revision)
            .unwrap();
        assert_eq!(
            transition.fence_labels().unwrap(),
            ["browser-1", "browser-person"]
        );
        transition.confirm_fence().unwrap();
        transition.finish().unwrap();
        let revision = workspaces.snapshot("browser-1").unwrap().unwrap().revision;
        let transition = workspaces
            .transition("browser-1", Mode::Agent, revision)
            .unwrap();
        assert_eq!(transition.fence_labels().unwrap(), ["browser-1"]);
    }

    #[test]
    fn at_most_one_managed_popup_is_deferred_and_a_failed_initial_open_releases_it() {
        let workspaces = owned();
        assert!(workspaces.reserve_popup("browser-1", 1).unwrap());
        assert!(!workspaces.reserve_popup("browser-1", 1).unwrap());
        workspaces.release_popup("browser-1").unwrap();
        assert!(workspaces.reserve_popup("browser-1", 1).unwrap());
        change(&workspaces, Mode::Paused);
        assert!(
            !workspaces
                .with_agent_popup("browser-1", 1, || panic!("stale popup must not navigate"))
                .unwrap()
        );
        assert!(!workspaces.reserve_popup("browser-1", 1).unwrap());
    }

    #[test]
    fn a_canceled_human_mutation_also_requires_recovery_before_control_is_granted() {
        let workspaces = owned();
        let human = change(&workspaces, Mode::Human);
        drop(
            workspaces
                .begin_person("browser-1", Some(human.revision))
                .unwrap()
                .unwrap(),
        );
        assert_eq!(
            workspaces.snapshot("browser-1").unwrap().unwrap().mode,
            Mode::Paused
        );
        assert!(
            workspaces
                .begin_person("browser-1", Some(human.revision))
                .is_err()
        );
    }

    #[test]
    fn the_watch_rate_limit_does_not_starve_the_agents_fresh_screenshot() {
        let workspaces = owned();
        let watch = workspaces.begin_snapshot_for("browser-1", true).unwrap();
        assert!(workspaces.begin_snapshot_for("browser-1", false).is_err());
        drop(watch);
        drop(workspaces.begin_snapshot_for("browser-1", false).unwrap());
        assert!(workspaces.begin_snapshot_for("browser-1", true).is_err());
    }

    #[test]
    fn stale_agent_close_preserves_human_control_but_user_close_is_still_allowed() {
        let workspaces = owned();
        let human = change(&workspaces, Mode::Human);
        assert!(workspaces.begin_close("browser-1", Some(1)).is_err());
        assert_eq!(
            workspaces.snapshot("browser-1").unwrap().unwrap().revision,
            human.revision
        );
        assert!(workspaces.allows_person("browser-1").unwrap());
        drop(workspaces.begin_close("browser-1", None).unwrap().unwrap());
        assert_eq!(
            workspaces.snapshot("browser-1").unwrap().unwrap().mode,
            Mode::Paused
        );
    }

    #[test]
    fn native_close_failure_rolls_back_to_paused_without_a_closed_receipt() {
        let workspaces = owned();
        let closing = workspaces
            .begin_close("browser-1", Some(1))
            .unwrap()
            .unwrap();
        assert!(workspaces.check_actor(Some("term-1"), "open").is_err());
        assert!(workspaces.transition("browser-1", Mode::Human, 1).is_err());
        assert!(!workspaces.closed_at("browser-1", 1).unwrap());
        drop(closing);
        assert_eq!(
            workspaces.snapshot("browser-1").unwrap().unwrap().mode,
            Mode::Paused
        );
        assert!(!workspaces.closed_at("browser-1", 1).unwrap());
        assert_eq!(change(&workspaces, Mode::Human).mode, Mode::Human);
    }

    #[test]
    fn an_unpublished_cancelled_open_cannot_publish_a_late_native_view() {
        let workspaces = owned();
        assert!(
            workspaces
                .cancel_unpublished("browser-1", 1, || false)
                .unwrap()
        );
        assert!(
            workspaces
                .publish("browser-1", 1, || panic!(
                    "canceled birth must not become public"
                ))
                .is_err()
        );
        assert!(workspaces.snapshots().unwrap().is_empty());
        assert!(!workspaces.closed_at("browser-1", 1).unwrap());
    }

    #[test]
    fn cancellation_cannot_claim_an_already_published_tab_with_a_new_human_revision() {
        let workspaces = owned();
        workspaces.publish("browser-1", 1, || Ok(())).unwrap();
        change(&workspaces, Mode::Human);
        assert!(
            !workspaces
                .cancel_unpublished("browser-1", 1, || true)
                .unwrap()
        );
        assert!(workspaces.begin_close("browser-1", Some(1)).is_err());
        assert!(workspaces.allows_person("browser-1").unwrap());
    }

    #[test]
    fn closed_acknowledgements_are_exact_bounded_and_cleared_on_a_new_registration() {
        let workspaces = Workspaces::default();
        assert!(!workspaces.closed_at("browser-absent", 1).unwrap());
        for index in 0..=WORKSPACE_CAP {
            workspaces
                .confirm_closed(&format!("browser-{index}"), 1)
                .unwrap();
        }
        assert_eq!(workspaces.closed.lock().unwrap().len(), WORKSPACE_CAP);
        assert!(
            workspaces
                .closed_at(&format!("browser-{WORKSPACE_CAP}"), 1)
                .unwrap()
        );
        assert!(
            !workspaces
                .closed_at(&format!("browser-{WORKSPACE_CAP}"), 2)
                .unwrap()
        );
        let label = format!("browser-{WORKSPACE_CAP}");
        workspaces.register(&label, None, false).unwrap();
        assert!(!workspaces.closed_at(&label, 1).unwrap());
    }

    #[test]
    fn held_actor_identity_does_not_depend_on_provider_or_model_names() {
        for term in [7, 44, 2048] {
            let actor = crate::hooks::pane_key_of(term);
            let workspaces = Workspaces::default();
            let snapshot = workspaces
                .register("browser-1", Some(&actor), false)
                .unwrap();
            assert_eq!(snapshot.owner_term, Some(term.to_string()));
            workspaces
                .begin("browser-1", Some(&actor), "read")
                .unwrap()
                .unwrap()
                .finish(true);
            workspaces
                .begin("browser-1", Some(&actor), "click")
                .unwrap()
                .unwrap()
                .finish(true);
            let mut transition = workspaces.transition("browser-1", Mode::Human, 1).unwrap();
            transition.confirm_fence().unwrap();
            transition.finish().unwrap();
            for row in zerocode_core::agent_browser::BROWSER_VERBS {
                assert!(
                    workspaces
                        .begin("browser-1", Some(&actor), row.word)
                        .is_err(),
                    "{term} {}",
                    row.word
                );
            }
            assert!(workspaces.allows_person("browser-1").unwrap());
        }
    }
}

#[cfg(test)]
mod handoff_followup_regressions {
    use super::super::*;

    const HISTORY: [&str; 3] = ["console", "network", "diagnose"];

    fn owned() -> Workspaces {
        let workspaces = Workspaces::default();
        workspaces
            .register("browser-1", Some("term-1"), false)
            .unwrap();
        workspaces
    }

    fn observe(workspaces: &Workspaces) {
        workspaces
            .begin("browser-1", Some("term-1"), "read")
            .unwrap()
            .unwrap()
            .finish(true);
    }

    fn change(workspaces: &Workspaces, mode: Mode) -> Snapshot {
        let revision = workspaces.snapshot("browser-1").unwrap().unwrap().revision;
        let mut transition = workspaces.transition("browser-1", mode, revision).unwrap();
        if mode != Mode::Paused {
            transition.confirm_fence().unwrap();
        }
        transition.finish().unwrap()
    }

    fn stepped(workspaces: &Workspaces, verb: &str) -> StepControl {
        let operation = workspaces
            .begin("browser-1", Some("term-1"), verb)
            .unwrap()
            .unwrap();
        let control = operation.step_control().unwrap();
        operation.finish(true);
        control
    }

    #[test]
    fn a_step_frame_queued_before_a_person_takes_the_tab_is_skipped_without_a_capture() {
        let workspaces = owned();
        observe(&workspaces);
        let control = stepped(&workspaces, "click");
        change(&workspaces, Mode::Human);
        assert!(
            workspaces
                .admit_evidence("browser-1", Some(&control))
                .unwrap()
                .is_none()
        );
        drop(workspaces.begin_snapshot_for("browser-1", false).unwrap());
        change(&workspaces, Mode::Agent);
        assert!(
            workspaces
                .admit_evidence("browser-1", Some(&control))
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn a_step_frame_admitted_just_before_a_transfer_is_never_kept_and_never_delays_it() {
        let workspaces = owned();
        observe(&workspaces);
        let control = stepped(&workspaces, "click");
        let (frame, check) = workspaces
            .admit_evidence("browser-1", Some(&control))
            .unwrap()
            .unwrap();
        assert!(check.holds());
        let revision = workspaces.snapshot("browser-1").unwrap().unwrap().revision;
        let mut transition = workspaces
            .transition("browser-1", Mode::Human, revision)
            .unwrap();
        assert!(!check.holds());
        tokio::time::timeout(Duration::from_millis(100), transition.wait())
            .await
            .unwrap()
            .unwrap();
        transition.confirm_fence().unwrap();
        assert_eq!(transition.finish().unwrap().mode, Mode::Human);
        assert!(!check.holds());
        drop(frame);
        assert!(
            workspaces
                .admit_evidence("browser-1", Some(&control))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn admitting_and_keeping_a_step_frame_issues_no_observation() {
        let workspaces = owned();
        let control = stepped(&workspaces, "wait");
        let before = workspaces.snapshot("browser-1").unwrap().unwrap();
        let (frame, check) = workspaces
            .admit_evidence("browser-1", Some(&control))
            .unwrap()
            .unwrap();
        assert!(workspaces.begin_snapshot_for("browser-1", true).is_err());
        assert!(check.holds());
        drop(frame);
        let after = workspaces.snapshot("browser-1").unwrap().unwrap();
        assert!(before.needs_observation && after.needs_observation);
        assert_eq!(before.revision, after.revision);
        assert!(matches!(
            workspaces.begin_at("browser-1", Some("term-1"), "click", Some(after.revision)),
            Err(error) if error.starts_with("workspace_observation_required:")
        ));
        let watch = workspaces.begin_snapshot_for("browser-1", true).unwrap();
        assert!(
            workspaces
                .admit_evidence("browser-1", Some(&control))
                .is_err()
        );
        drop(watch);
    }

    #[test]
    fn a_step_frame_needs_its_own_tab_owner_and_managed_state() {
        let workspaces = owned();
        workspaces
            .register("browser-2", Some("term-1"), false)
            .unwrap();
        observe(&workspaces);
        let control = stepped(&workspaces, "click");
        assert!(
            workspaces
                .admit_evidence("browser-2", Some(&control))
                .unwrap()
                .is_none()
        );
        assert!(
            workspaces
                .admit_evidence("browser-1", None)
                .unwrap()
                .is_none()
        );
        assert!(
            workspaces
                .admit_evidence("browser-person", Some(&control))
                .unwrap()
                .is_none()
        );
        drop(
            workspaces
                .admit_evidence("browser-person", None)
                .unwrap()
                .unwrap(),
        );
        workspaces
            .get("browser-1")
            .unwrap()
            .unwrap()
            .lock()
            .unwrap()
            .owner = Some("term-2".into());
        assert!(
            workspaces
                .admit_evidence("browser-1", Some(&control))
                .unwrap()
                .is_none()
        );
        workspaces.remove("browser-1").unwrap();
        assert!(
            workspaces
                .admit_evidence("browser-1", Some(&control))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn a_refusal_before_dispatch_keeps_control_of_the_tab_and_the_owners_other_tabs() {
        let workspaces = owned();
        workspaces
            .register("browser-2", Some("term-1"), false)
            .unwrap();
        observe(&workspaces);
        let before = workspaces.snapshot("browser-1").unwrap().unwrap();
        workspaces
            .begin("browser-1", Some("term-1"), "click")
            .unwrap()
            .unwrap()
            .settle(Dispatch::NotSent);
        for verb in ["goto", "type", "fill"] {
            workspaces
                .begin_actor_target(Some("term-1"), verb, Some("browser-person"))
                .unwrap()
                .unwrap()
                .settle(Dispatch::NotSent);
        }
        workspaces
            .begin_actor_target(Some("term-1"), "open", None)
            .unwrap()
            .unwrap()
            .settle(Dispatch::NotSent);
        let after = workspaces.snapshot("browser-1").unwrap().unwrap();
        assert_eq!(
            (after.mode, after.revision, after.needs_observation),
            (Mode::Agent, before.revision, false)
        );
        assert_eq!(
            workspaces.snapshot("browser-2").unwrap().unwrap().mode,
            Mode::Agent
        );
        workspaces
            .begin("browser-1", Some("term-1"), "click")
            .unwrap()
            .unwrap()
            .settle(Dispatch::Completed);
        let transition = workspaces
            .transition("browser-1", Mode::Human, before.revision)
            .unwrap();
        assert_eq!(transition.fence_labels().unwrap(), ["browser-1"]);
    }

    #[test]
    fn an_uncertain_dispatch_pauses_the_tab_and_every_target_of_its_owner() {
        let workspaces = owned();
        observe(&workspaces);
        workspaces
            .begin("browser-1", Some("term-1"), "fill")
            .unwrap()
            .unwrap()
            .settle(Dispatch::Uncertain);
        let paused = workspaces.snapshot("browser-1").unwrap().unwrap();
        assert!(paused.mode == Mode::Paused && paused.needs_observation);
        let workspaces = owned();
        workspaces
            .register("browser-2", Some("term-1"), false)
            .unwrap();
        workspaces
            .begin_actor_target(Some("term-1"), "eval", Some("browser-person"))
            .unwrap()
            .unwrap()
            .settle(Dispatch::Uncertain);
        for label in ["browser-1", "browser-2"] {
            assert_eq!(
                workspaces.snapshot(label).unwrap().unwrap().mode,
                Mode::Paused,
                "{label}"
            );
        }
        let revision = workspaces.snapshot("browser-1").unwrap().unwrap().revision;
        let transition = workspaces
            .transition("browser-1", Mode::Human, revision)
            .unwrap();
        assert_eq!(
            transition.fence_labels().unwrap(),
            ["browser-1", "browser-person"]
        );
    }

    #[test]
    fn a_persons_own_request_keeps_the_human_view_placed_and_a_second_one_is_busy() {
        let workspaces = owned();
        let human = change(&workspaces, Mode::Human);
        let operation = workspaces
            .begin_person("browser-1", Some(human.revision))
            .unwrap()
            .unwrap();
        workspaces
            .with_placement("browser-1", Some(human.revision), false, |placement| {
                assert_eq!(placement, Placement::Control);
                Ok(())
            })
            .unwrap();
        assert!(matches!(
            workspaces.begin_person("browser-1", Some(human.revision)),
            Err(error) if error.starts_with("workspace_busy:")
        ));
        assert!(
            workspaces
                .begin("browser-1", Some("term-1"), "read")
                .is_err()
        );
        operation.finish(true);
        workspaces
            .with_placement("browser-1", Some(human.revision), false, |placement| {
                assert_eq!(placement, Placement::Control);
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn page_history_is_refused_to_agents_once_a_person_has_controlled_the_tab() {
        let workspaces = owned();
        for verb in HISTORY {
            workspaces
                .begin("browser-1", Some("term-1"), verb)
                .unwrap()
                .unwrap()
                .finish(true);
        }
        change(&workspaces, Mode::Human);
        change(&workspaces, Mode::Agent);
        observe(&workspaces);
        for verb in HISTORY {
            assert!(
                matches!(
                    workspaces.begin("browser-1", Some("term-1"), verb),
                    Err(error) if error.starts_with("workspace_history_unsupported:")
                ),
                "{verb}"
            );
        }
        change(&workspaces, Mode::Paused);
        change(&workspaces, Mode::Agent);
        observe(&workspaces);
        for verb in HISTORY {
            assert!(
                workspaces.begin("browser-1", Some("term-1"), verb).is_err(),
                "{verb}"
            );
        }
        workspaces
            .register("browser-2", Some("term-1"), false)
            .unwrap();
        for verb in HISTORY {
            workspaces
                .begin("browser-2", Some("term-1"), verb)
                .unwrap()
                .unwrap()
                .finish(true);
        }
        for row in zerocode_core::agent_browser::BROWSER_VERBS {
            assert_eq!(
                zerocode_core::agent_browser::reads_history(row.word),
                HISTORY.contains(&row.word),
                "{}",
                row.word
            );
        }
    }
}

#[cfg(test)]
mod capture_start_regressions {
    use super::super::*;
    use std::cell::Cell;

    fn stepped(observed: bool, verb: &str) -> (Workspaces, StepControl) {
        let workspaces = Workspaces::default();
        workspaces
            .register("browser-1", Some("term-1"), false)
            .unwrap();
        if observed {
            workspaces
                .begin("browser-1", Some("term-1"), "read")
                .unwrap()
                .unwrap()
                .finish(true);
        }
        let operation = workspaces
            .begin("browser-1", Some("term-1"), verb)
            .unwrap()
            .unwrap();
        let control = operation.step_control().unwrap();
        operation.finish(true);
        (workspaces, control)
    }

    #[test]
    fn a_capture_queued_before_a_transfer_starts_nothing_once_the_person_holds_the_tab() {
        let (workspaces, control) = stepped(true, "click");
        let (frame, check) = workspaces
            .admit_evidence("browser-1", Some(&control))
            .unwrap()
            .unwrap();
        let revision = workspaces.snapshot("browser-1").unwrap().unwrap().revision;
        let mut transition = workspaces
            .transition("browser-1", Mode::Human, revision)
            .unwrap();
        transition.confirm_fence().unwrap();
        assert_eq!(transition.finish().unwrap().mode, Mode::Human);
        let sends = Cell::new(0);
        let started = check.start(|| {
            sends.set(sends.get() + 1);
            Ok(())
        });
        assert!(started.is_err());
        assert_eq!(
            sends.get(),
            0,
            "a native capture started while the person held the tab"
        );
        assert!(!check.holds());
        drop(frame);
    }

    #[tokio::test]
    async fn a_transfer_waits_for_a_capture_send_in_progress_but_not_for_its_picture() {
        let (workspaces, control) = stepped(true, "click");
        let (frame, check) = workspaces
            .admit_evidence("browser-1", Some(&control))
            .unwrap()
            .unwrap();
        let (entered, entering) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel::<()>();
        let sender = check.clone();
        let native = std::thread::spawn(move || {
            sender.start(|| {
                entered.send(()).unwrap();
                released.recv().unwrap();
                Ok(())
            })
        });
        entering.recv().unwrap();
        let revision = workspaces.snapshot("browser-1").unwrap().unwrap().revision;
        let mut transition = workspaces
            .transition("browser-1", Mode::Human, revision)
            .unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(20), transition.wait())
                .await
                .is_err(),
            "the person was handed the tab while a capture was still being sent"
        );
        release.send(()).unwrap();
        native.join().unwrap().unwrap();
        tokio::time::timeout(Duration::from_millis(100), transition.wait())
            .await
            .unwrap()
            .unwrap();
        transition.confirm_fence().unwrap();
        assert_eq!(transition.finish().unwrap().mode, Mode::Human);
        assert!(
            !check.holds(),
            "a picture that arrives after the transfer is kept"
        );
        drop(frame);
        assert!(
            workspaces
                .admit_evidence("browser-1", Some(&control))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn a_capture_sent_under_agent_control_keeps_its_lease_and_issues_no_observation() {
        let (workspaces, control) = stepped(false, "wait");
        let before = workspaces.snapshot("browser-1").unwrap().unwrap();
        let (frame, check) = workspaces
            .admit_evidence("browser-1", Some(&control))
            .unwrap()
            .unwrap();
        let sends = Cell::new(0);
        check
            .start(|| {
                sends.set(sends.get() + 1);
                Ok(())
            })
            .unwrap();
        assert_eq!(sends.get(), 1);
        assert!(workspaces.begin_snapshot_for("browser-1", false).is_err());
        assert!(check.holds());
        drop(frame);
        let after = workspaces.snapshot("browser-1").unwrap().unwrap();
        assert_eq!(
            (after.revision, after.needs_observation, after.mode),
            (before.revision, true, Mode::Agent)
        );
        assert!(
            EvidenceCheck::default()
                .start(|| Ok::<_, String>(sends.get()))
                .is_ok_and(|seen| seen == 1)
        );
        drop(workspaces.begin_snapshot_for("browser-1", false).unwrap());
    }
}

/// The session's regrant (t-66200): unless the person turned it off on a
/// work browser's bar, its agent's own fresh look lifts the pause the
/// agent's change of unknown outcome left; every pause the person made — or
/// that a navigation, a popup or the person's hand stands behind — stays
/// theirs; and every refusal says, in its token, who lifts it.
#[cfg(test)]
mod session_regrant_tests {
    use super::super::*;
    use crate::computer_use::guard;

    const TAB: &str = "browser-1";
    const OTHER: &str = "browser-2";
    const AGENT: &str = "term-1";

    fn state(workspaces: &Workspaces, label: &str) -> Snapshot {
        workspaces.snapshot(label).unwrap().unwrap()
    }

    /// The agent's look: a read begun at the tab's revision and completed.
    fn look(workspaces: &Workspaces, label: &str) -> Result<u64, String> {
        let at = state(workspaces, label).revision;
        workspaces
            .begin_at(label, Some(AGENT), "read", Some(at))?
            .expect("a work browser")
            .finish_observation()
    }

    /// The agent's change at the revision its look issued, settled as its
    /// dispatch says — the two operations a door request holds.
    fn input(
        workspaces: &Workspaces,
        label: &str,
        verb: &str,
        at: u64,
        dispatch: Dispatch,
    ) -> Result<(), String> {
        let operation = workspaces
            .begin_at(label, Some(AGENT), verb, Some(at))?
            .expect("a work browser");
        let actor = workspaces
            .begin_actor_target(Some(AGENT), verb, Some(label))?
            .expect("a page change");
        operation.settle(dispatch);
        actor.settle(dispatch);
        Ok(())
    }

    /// The person hands the tab back: the bar's 「다시 맡기기」 (`regrant`),
    /// or another road back — the band's resume — without it.
    fn hand_back(workspaces: &Workspaces, label: &str, regrant: bool) -> Snapshot {
        let mut transition = workspaces
            .transition(label, Mode::Agent, state(workspaces, label).revision)
            .unwrap()
            .regranting(regrant);
        transition.confirm_fence().unwrap();
        transition.finish().unwrap()
    }

    /// The person's own pause or hand, by the bar's road.
    fn person(workspaces: &Workspaces, label: &str, mode: Mode) -> Snapshot {
        let mut transition = workspaces
            .transition(label, mode, state(workspaces, label).revision)
            .unwrap();
        if mode != Mode::Paused {
            transition.confirm_fence().unwrap();
        }
        transition.finish().unwrap()
    }

    /// Work browsers in the agent's hands, their session's regrant on as
    /// every tab's is from its birth.
    fn regranted_on(labels: &[&str]) -> Workspaces {
        let workspaces = Workspaces::default();
        for label in labels {
            workspaces.register(label, Some(AGENT), false).unwrap();
        }
        workspaces
    }

    fn regranted() -> Workspaces {
        regranted_on(&[TAB])
    }

    fn says<T>(result: &Result<T, String>, token: &str) -> bool {
        result.as_ref().is_err_and(|error| error.starts_with(token))
    }

    const OBSERVE: &str = "workspace_paused[resume=observe]: ";
    const PERSON: &str = "workspace_paused[resume=person]: ";

    /// With no press of the person's, a click of unknown outcome still
    /// pauses the tab, and the agent's next input is refused saying a look lifts it; the agent's own read lifts it
    /// at a revision after that change, and the next click quoting it is
    /// taken.
    #[test]
    fn under_the_sessions_regrant_the_agents_own_look_lifts_its_uncertain_changes_pause() {
        let _hand = crate::tests::computer_desktop_wait::ONE_HAND
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard::lift();
        let workspaces = regranted();
        let granted = state(&workspaces, TAB);
        assert!(
            granted.regrant,
            "a tab is born with the session's regrant on: {granted:?}"
        );
        let seen = look(&workspaces, TAB).expect("the tab is looked at");
        input(&workspaces, TAB, "click", seen, Dispatch::Uncertain).unwrap();
        let paused = state(&workspaces, TAB);
        assert_eq!(
            (paused.mode, paused.resume),
            (Mode::Paused, Some(Resume::Observe)),
            "a change of unknown outcome still pauses the tab, and a look lifts it"
        );
        let early = input(
            &workspaces,
            TAB,
            "click",
            paused.revision,
            Dispatch::Completed,
        );
        assert!(
            says(&early, OBSERVE),
            "an input before the look is refused, saying a look lifts the pause: {early:?}"
        );
        let lifted = look(&workspaces, TAB);
        assert!(
            lifted.as_ref().is_ok_and(|at| *at > paused.revision),
            "the agent's own look lifts the pause at a revision after the change {}: {lifted:?}",
            paused.revision
        );
        let resumed = state(&workspaces, TAB);
        assert_eq!(
            (resumed.mode, resumed.needs_observation, resumed.resume),
            (Mode::Agent, false, None)
        );
        let next = input(
            &workspaces,
            TAB,
            "click",
            lifted.unwrap(),
            Dispatch::Completed,
        );
        assert!(
            next.is_ok(),
            "the next click at the look's revision is taken: {next:?}"
        );
    }

    /// A press by name looks for itself, so it needs no look of its agent's
    /// on a tab as it opened or as that agent last saw it. On one anything else
    /// moved it is refused as any change is, and the refusal lifts nothing:
    /// above all after a press nobody heard the end of, which the door's own
    /// look would let go out a second time.
    #[tokio::test]
    async fn a_press_by_name_looks_for_itself_only_where_its_agent_left_the_tab() {
        let _hand = crate::tests::computer_desktop_wait::ONE_HAND
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard::lift();
        let workspaces = regranted();
        let admitted = |workspaces: &Workspaces| workspaces.admits_a_name(TAB, Some(AGENT));
        let opened = state(&workspaces, TAB).revision;
        assert_eq!(admitted(&workspaces), Ok(Some(opened)), "as it opened");
        let seen = look(&workspaces, TAB).unwrap();
        input(&workspaces, TAB, "click", seen, Dispatch::Completed).unwrap();
        assert_eq!(
            admitted(&workspaces),
            Ok(Some(seen)),
            "as its agent last saw it"
        );

        input(&workspaces, TAB, "click", seen, Dispatch::Uncertain).unwrap();
        let paused = state(&workspaces, TAB);
        let refused = admitted(&workspaces);
        assert!(says(&refused, OBSERVE), "{refused:?}");
        let stood = state(&workspaces, TAB);
        assert_eq!(
            (stood.mode, stood.revision, stood.needs_observation),
            (Mode::Paused, paused.revision, true),
            "a name let the unheard press go out again"
        );
        let read = look(&workspaces, TAB).unwrap();
        assert_eq!(
            admitted(&workspaces),
            Ok(Some(read)),
            "its agent has looked"
        );

        for (tab, moved) in [
            (workspaces, "workspace_changed: "),
            (regranted(), "workspace_observation_required: "),
        ] {
            person(&tab, TAB, Mode::Human);
            let held = admitted(&tab);
            assert!(says(&held, "workspace_person_controlled: "), "{held:?}");
            hand_back(&tab, TAB, true);
            let unread = admitted(&tab);
            assert!(
                says(&unread, moved),
                "the person's hand on the tab went unread: {unread:?}"
            );
        }

        let other = regranted();
        assert!(says(
            &other.admits_a_name(TAB, Some("term-9")),
            "workspace_owner_mismatch: "
        ));
        assert_eq!(
            other.admits_a_name("browser-person", Some(AGENT)),
            Ok(None),
            "a tab that is no work browser has no look to stand by"
        );
    }

    /// Turned off on its bar, the pause of the agent's change of unknown
    /// outcome is the person's — the agent's look is refused, saying so — a
    /// hand-back by another road leaves it off, and the bar's 「다시 맡기기」
    /// turns it on again.
    #[test]
    fn with_the_regrant_turned_off_an_uncertain_changes_pause_is_the_persons() {
        let workspaces = regranted();
        workspaces.end_regrant(TAB).unwrap();
        let seen = look(&workspaces, TAB).unwrap();
        input(&workspaces, TAB, "click", seen, Dispatch::Uncertain).unwrap();
        let paused = state(&workspaces, TAB);
        let looked = look(&workspaces, TAB);
        let band = hand_back(&workspaces, TAB, false);
        let bar = hand_back(&workspaces, TAB, true);
        assert_eq!(
            (paused.mode, paused.regrant, paused.resume),
            (Mode::Paused, false, Some(Resume::Person)),
        );
        assert!(
            says(&looked, PERSON),
            "the agent's look is refused, saying the person lifts the pause: {looked:?}"
        );
        assert_eq!(
            (band.mode, band.regrant, bar.regrant),
            (Mode::Agent, false, true),
            "only the bar's 「다시 맡기기」 turns the regrant on again"
        );
    }

    /// The person's stop stands over the session's regrant (t-62872): while
    /// it stands the door refuses the agent's look in the person's words; its
    /// walk pauses the tab by the bar's road; and once the stop is lifted,
    /// the agent's look does not lift that pause — the person's press does.
    #[test]
    fn the_persons_stop_is_lifted_by_the_person_alone_under_the_sessions_regrant() {
        use zerocode_core::computer_use::STOP_REASON_HOTKEY;
        let _hand = crate::tests::computer_desktop_wait::ONE_HAND
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard::lift();
        let workspaces = regranted();
        look(&workspaces, TAB).unwrap();
        guard::adopt(STOP_REASON_HOTKEY);
        let at = state(&workspaces, TAB).revision;
        let door = workspaces
            .begin_agents(TAB, Some(AGENT), "read", Some(at))
            .map(|operation| operation.is_some());
        person(&workspaces, TAB, Mode::Paused);
        guard::lift();
        let stopped = state(&workspaces, TAB);
        let looked = look(&workspaces, TAB);
        assert!(
            says(&door, "workspace_person_stopped:"),
            "while the person's stop stands the door refuses the look: {door:?}"
        );
        assert_eq!(
            (stopped.mode, stopped.regrant, stopped.resume),
            (Mode::Paused, true, Some(Resume::Person)),
            "the stop's pause is the person's, the regrant on or not"
        );
        assert!(
            says(&looked, PERSON),
            "the agent's look does not lift the person's stop: {looked:?}"
        );
    }

    /// A manual step of the person's — a login by hand — changes nothing
    /// about the session's regrant: on, it is on when any road hands the tab
    /// back; turned off, it stays off.
    #[test]
    fn taking_the_tab_by_hand_leaves_the_sessions_regrant_as_it_was() {
        for on in [true, false] {
            let workspaces = regranted();
            if !on {
                workspaces.end_regrant(TAB).unwrap();
            }
            person(&workspaces, TAB, Mode::Human);
            let back = hand_back(&workspaces, TAB, false);
            let seen = look(&workspaces, TAB).unwrap();
            input(&workspaces, TAB, "click", seen, Dispatch::Uncertain).unwrap();
            assert_eq!(back.regrant, on);
            assert_eq!(
                state(&workspaces, TAB).resume,
                Some(if on { Resume::Observe } else { Resume::Person })
            );
        }
    }

    /// A popup waiting on the tab keeps its pause the person's.
    #[test]
    fn a_waiting_popup_keeps_the_pause_the_persons_under_the_sessions_regrant() {
        let workspaces = regranted();
        let seen = look(&workspaces, TAB).unwrap();
        assert!(
            workspaces.reserve_popup(TAB, seen).unwrap(),
            "a popup waits"
        );
        input(&workspaces, TAB, "click", seen, Dispatch::Uncertain).unwrap();
        let paused = state(&workspaces, TAB);
        let looked = look(&workspaces, TAB);
        assert_eq!(
            paused.resume,
            Some(Resume::Person),
            "a waiting popup is the person's to settle"
        );
        assert!(says(&looked, PERSON), "{looked:?}");
    }

    /// A navigation of unknown outcome is the person's to lift: their handoff
    /// waits for it to settle, and a look does not.
    #[test]
    fn a_navigation_of_unknown_outcome_is_the_persons_to_lift_under_the_sessions_regrant() {
        let workspaces = regranted();
        let seen = look(&workspaces, TAB).unwrap();
        input(&workspaces, TAB, "goto", seen, Dispatch::Uncertain).unwrap();
        let paused = state(&workspaces, TAB);
        let looked = look(&workspaces, TAB);
        assert_eq!(
            (paused.mode, paused.resume),
            (Mode::Paused, Some(Resume::Person)),
            "an unfinished navigation is the person's to lift"
        );
        assert!(says(&looked, PERSON), "{looked:?}");
    }

    /// The person's own pause is theirs to lift, the regrant on or not.
    #[test]
    fn the_persons_pause_is_theirs_to_lift_under_the_sessions_regrant() {
        let workspaces = regranted();
        let paused = person(&workspaces, TAB, Mode::Paused);
        let looked = look(&workspaces, TAB);
        assert_eq!(
            (paused.regrant, paused.resume),
            (true, Some(Resume::Person))
        );
        assert!(says(&looked, PERSON), "{looked:?}");
    }

    /// A change of unknown outcome pauses its own tab alone: a read in
    /// flight on the agent's other tab completes, and that tab stays in its
    /// hands. The look must come after the change it settles: one quoting a
    /// revision from before it does not lift the pause; the next look does.
    #[test]
    fn an_uncertain_change_pauses_its_own_tab_until_a_look_after_it() {
        let _hand = crate::tests::computer_desktop_wait::ONE_HAND
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard::lift();
        let workspaces = regranted_on(&[TAB, OTHER]);
        let seen = look(&workspaces, TAB).unwrap();
        let reading = workspaces
            .begin_at(OTHER, Some(AGENT), "read", Some(1))
            .unwrap()
            .unwrap();
        input(&workspaces, TAB, "click", seen, Dispatch::Uncertain).unwrap();
        let read = reading.finish_observation();
        let other = state(&workspaces, OTHER);
        let quoted = workspaces
            .begin_at(TAB, Some(AGENT), "read", Some(seen))
            .map(|operation| operation.is_some());
        let paused = state(&workspaces, TAB);
        let lifted = look(&workspaces, TAB);
        assert_eq!(read, Ok(1), "the other tab's read is its own");
        assert_eq!((other.mode, other.revision), (Mode::Agent, 1));
        assert_eq!(
            (paused.mode, paused.resume),
            (Mode::Paused, Some(Resume::Observe))
        );
        assert!(
            says(&quoted, "workspace_stale:"),
            "a look quoting a revision from before the change does not lift it: {quoted:?}"
        );
        assert!(
            lifted.as_ref().is_ok_and(|at| *at > paused.revision),
            "a look after the change lifts it: {lifted:?}"
        );
    }

    /// The bar's off switch ends the session's regrant: the pause standing
    /// now, at the same revision, and every later one wait for the person.
    #[test]
    fn turning_the_regrant_off_returns_its_pauses_to_the_person() {
        let workspaces = regranted();
        let seen = look(&workspaces, TAB).unwrap();
        input(&workspaces, TAB, "click", seen, Dispatch::Uncertain).unwrap();
        let before = state(&workspaces, TAB);
        let ended = workspaces.end_regrant(TAB).unwrap();
        let looked = look(&workspaces, TAB);
        assert_eq!(
            before.resume,
            Some(Resume::Observe),
            "a look lifted it before the switch"
        );
        assert_eq!(
            (ended.regrant, ended.resume, ended.revision),
            (false, Some(Resume::Person), before.revision),
            "the switch turns the regrant off and leaves the standing pause the person's"
        );
        assert!(says(&looked, PERSON), "{looked:?}");
    }

    /// An input waits for every tab its agent owns, and its refusal names the
    /// tab paused and who lifts it: the agent's one look at that tab, or —
    /// once the person's pause stands there — the person.
    #[test]
    fn an_input_waits_for_the_agents_every_tab_and_names_the_one_to_look_at() {
        let _hand = crate::tests::computer_desktop_wait::ONE_HAND
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard::lift();
        let workspaces = regranted_on(&[TAB, OTHER]);
        let seen = look(&workspaces, TAB).unwrap();
        let there = look(&workspaces, OTHER).unwrap();
        input(&workspaces, TAB, "click", seen, Dispatch::Uncertain).unwrap();
        let waiting = input(&workspaces, OTHER, "click", there, Dispatch::Completed);
        look(&workspaces, TAB).expect("the agent's own look lifts the pause its change left");
        let freed = input(&workspaces, OTHER, "click", there, Dispatch::Completed);
        person(&workspaces, TAB, Mode::Paused);
        let persons = input(&workspaces, OTHER, "click", there, Dispatch::Completed);
        assert!(
            says(&waiting, &format!("{OBSERVE}작업 브라우저 {TAB}: ")),
            "the input waits for the tab a look lifts, and names it: {waiting:?}"
        );
        assert!(freed.is_ok(), "one look frees the other tab too: {freed:?}");
        assert!(
            says(&persons, &format!("{PERSON}작업 브라우저 {TAB}: ")),
            "and for the person once their pause stands there: {persons:?}"
        );
    }

    /// The refusal's words: the token, the tab, 「자동으로 재시도하지
    /// 마세요」 kept, and what to do — look again, or stop for the person —
    /// read back by the one parser the door's JSON answer uses.
    #[test]
    fn a_paused_refusal_says_who_lifts_it_and_what_to_do() {
        for (resume, next) in [
            (
                Resume::Observe,
                "새로 본 뒤 이어 가세요. 페이지가 계속 답하지 않으면 사람에게 알리세요",
            ),
            (Resume::Person, "사람이 풀 때까지 멈추세요"),
        ] {
            let said = paused(TAB, resume);
            assert!(
                said.starts_with(&format!(
                    "workspace_paused[resume={}]: 작업 브라우저 {TAB}: ",
                    resume.word()
                )) && said.contains("자동으로 재시도하지 마세요")
                    && said.ends_with(next),
                "{said}"
            );
            assert_eq!(
                paused_resume(&said).map(|(read, _)| read),
                Some(resume),
                "{said}"
            );
            assert_eq!(serde_json::to_value(resume).unwrap(), resume.word());
        }
        assert_eq!(paused_resume(&changed()), None);
    }
}

/// Watching a work browser live (t-66513): the placement that shows an
/// agent's tab under the shield, and the capture leases that wait their turn
/// instead of turning the watch dark.
#[cfg(test)]
mod live_watch_tests {
    use super::super::*;

    const TAB: &str = "browser-1";
    const BOUNDS: [f64; 4] = [10.0, 20.0, 800.0, 600.0];

    fn owned() -> Arc<Workspaces> {
        let workspaces = Workspaces::default();
        workspaces.register(TAB, Some("term-1"), false).unwrap();
        Arc::new(workspaces)
    }

    fn observe(workspaces: &Workspaces) {
        workspaces
            .begin(TAB, Some("term-1"), "read")
            .unwrap()
            .unwrap()
            .finish(true);
    }

    fn revision(workspaces: &Workspaces) -> u64 {
        workspaces.snapshot(TAB).unwrap().unwrap().revision
    }

    fn hand_over(workspaces: &Workspaces, mode: Mode) {
        let mut transition = workspaces
            .transition(TAB, mode, revision(workspaces))
            .unwrap();
        if mode != Mode::Paused {
            transition.confirm_fence().unwrap();
        }
        transition.finish().unwrap();
    }

    /// A fake engine that writes down each native move a placement makes.
    #[derive(Default)]
    struct Stage(Vec<String>);

    impl PaneStage for Stage {
        fn bounds(&mut self, bounds: [f64; 4]) -> Result<(), String> {
            self.0.push(format!("bounds {bounds:?}"));
            Ok(())
        }

        fn shield(&mut self, raised: bool) -> Result<(), String> {
            self.0
                .push(if raised { "shield up" } else { "shield down" }.to_string());
            Ok(())
        }

        fn show(&mut self) -> Result<(), String> {
            self.0.push("show".to_string());
            Ok(())
        }
    }

    /// One placement the way the engines make it: decided at the tab's
    /// revision, staged inside that decision.
    fn place(
        workspaces: &Workspaces,
        revision: u64,
        watching: bool,
    ) -> (Option<Placement>, Vec<String>, bool) {
        let mut stage = Stage::default();
        let mut decided = None;
        let shown = workspaces
            .with_placement(TAB, Some(revision), watching, |placement| {
                decided = Some(placement);
                stage_pane(&mut stage, placement, BOUNDS, true)
            })
            .unwrap();
        (decided, stage.0, shown)
    }

    fn moves(shield: &str, shown: bool) -> Vec<String> {
        let mut moves = vec![format!("bounds {BOUNDS:?}"), shield.to_string()];
        if shown {
            moves.push("show".to_string());
        }
        moves
    }

    /// (가) An agent's tab the person watches is shown for their eyes only:
    /// the shield goes up over the pane's frame before the pane is shown, and
    /// the person's own commands stay refused while the agent holds it.
    #[test]
    fn a_watched_agent_tab_is_shown_under_the_shield_and_the_persons_input_is_refused() {
        let workspaces = owned();
        observe(&workspaces);
        let (placement, staged, shown) = place(&workspaces, revision(&workspaces), true);
        assert_eq!(
            placement,
            Some(Placement::Watch),
            "a watched agent tab is placed for the person's eyes"
        );
        assert_eq!(
            staged,
            moves("shield up", true),
            "the shield goes up over the pane's frame before the pane is shown"
        );
        assert!(shown);
        assert!(
            workspaces
                .begin_person(TAB, Some(revision(&workspaces)))
                .is_err(),
            "the person's own commands stay refused while the agent holds the tab"
        );
        let (placement, staged, shown) = place(&workspaces, revision(&workspaces), false);
        assert_eq!(placement, Some(Placement::Hidden));
        assert_eq!(staged, moves("shield down", false));
        assert!(!shown, "an agent tab nobody watches stays hidden");
        let (placement, _, shown) = place(&workspaces, revision(&workspaces) - 1, true);
        assert_eq!(placement, Some(Placement::Hidden));
        assert!(!shown, "a watch placed by an older revision shows nothing");
    }

    /// (나) The person's 「내가 조작」: the tab placed for their hand has its
    /// shield taken down before the pane is shown again.
    #[test]
    fn taking_the_tab_by_hand_takes_the_shield_down_before_the_pane_is_shown() {
        let workspaces = owned();
        observe(&workspaces);
        let (placement, ..) = place(&workspaces, revision(&workspaces), true);
        assert_eq!(
            placement,
            Some(Placement::Watch),
            "the tab was watched under the shield first"
        );
        hand_over(&workspaces, Mode::Human);
        let (placement, staged, shown) = place(&workspaces, revision(&workspaces), false);
        assert_eq!(placement, Some(Placement::Control));
        assert_eq!(
            staged,
            moves("shield down", true),
            "the shield comes down before the pane in the person's hands is shown"
        );
        assert!(shown);
        hand_over(&workspaces, Mode::Agent);
        let (placement, staged, shown) = place(&workspaces, revision(&workspaces), false);
        assert_eq!(placement, Some(Placement::Hidden));
        assert_eq!(staged, moves("shield down", false));
        assert!(
            !shown,
            "handed back, the tab is hidden until the person watches it"
        );
    }

    /// (마) A watch frame that meets a step's evidence capture in flight waits
    /// for it and is taken next, instead of being refused.
    #[tokio::test]
    async fn a_watch_frame_waits_for_a_steps_evidence_capture_instead_of_being_refused() {
        let workspaces = owned();
        observe(&workspaces);
        let step = workspaces
            .begin(TAB, Some("term-1"), "click")
            .unwrap()
            .unwrap();
        let control = step.step_control();
        let (evidence, _check) = workspaces
            .admit_evidence(TAB, control.as_ref())
            .unwrap()
            .unwrap();
        let watching = {
            let workspaces = workspaces.clone();
            tokio::spawn(async move { workspaces.lease_frame(TAB, true).await.map(drop) })
        };
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            !watching.is_finished(),
            "the watch frame waits while the step's evidence capture is in flight"
        );
        drop(evidence);
        let watched = watching.await.unwrap();
        assert!(
            watched.is_ok(),
            "the watch frame is taken once the evidence capture is released: {watched:?}"
        );
        step.finish(true);
    }

    /// An agent capture goes first: it waits for the watch frame in flight
    /// instead of being refused, and a watch frame asked meanwhile waits
    /// behind it; a second watch frame asked while one waits is busy.
    #[tokio::test]
    async fn an_agent_capture_waits_for_the_watch_frame_and_goes_before_the_next_one() {
        let workspaces = owned();
        let watch = workspaces.begin_snapshot_for(TAB, true).unwrap();
        let agent = {
            let workspaces = workspaces.clone();
            tokio::spawn(async move { workspaces.lease_frame(TAB, false).await })
        };
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            !agent.is_finished(),
            "the agent's capture waits for the watch frame in flight"
        );
        let next_watch = {
            let workspaces = workspaces.clone();
            tokio::spawn(async move { workspaces.lease_frame(TAB, true).await.map(drop) })
        };
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            workspaces.lease_frame(TAB, true).await.is_err(),
            "one watch frame waits at a time"
        );
        drop(watch);
        let agent = agent.await.unwrap();
        assert!(
            agent.is_ok(),
            "the agent's capture is taken once the watch frame is released: {:?}",
            agent.as_ref().err()
        );
        assert!(
            !next_watch.is_finished(),
            "the waiting watch frame goes after the agent's capture"
        );
        drop(agent);
        assert!(next_watch.await.unwrap().is_ok());
    }

    /// The watch loop's own clock runs a little ahead of the shell's now and
    /// then: a watch frame asked before its second is over waits out the rest
    /// of it instead of being refused.
    #[tokio::test]
    async fn a_watch_frame_asked_early_in_its_second_waits_out_the_second() {
        let workspaces = owned();
        drop(workspaces.begin_snapshot_for(TAB, true).unwrap());
        let asked = Instant::now();
        let frame = workspaces.lease_frame(TAB, true).await;
        assert!(
            frame.is_ok(),
            "an early watch frame waits out its second: {:?}",
            frame.as_ref().err()
        );
        assert!(asked.elapsed() >= FRAME_INTERVAL - Duration::from_millis(100));
    }

    /// A step's evidence takes its turn before a watch frame: the turn waits
    /// for the watch frame in flight, and holds the next one off until the
    /// evidence's own lease is taken.
    #[tokio::test]
    async fn a_steps_evidence_takes_its_turn_before_the_next_watch_frame() {
        let workspaces = owned();
        observe(&workspaces);
        let watch = workspaces.begin_snapshot_for(TAB, true).unwrap();
        let turn = {
            let workspaces = workspaces.clone();
            tokio::spawn(async move { workspaces.agent_turn(TAB).await.map(drop) })
        };
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            !turn.is_finished(),
            "the evidence's turn waits for the watch frame in flight"
        );
        drop(watch);
        assert!(turn.await.unwrap().is_ok());
        // The watch frame's second is over: only the turn holds the next off.
        workspaces.frame_slot(TAB).unwrap().lock().unwrap().started = None;
        let turn = workspaces.agent_turn(TAB).await.unwrap();
        assert!(
            workspaces.begin_snapshot_for(TAB, true).is_err(),
            "no watch frame starts while the evidence holds its turn"
        );
        let step = workspaces
            .begin(TAB, Some("term-1"), "click")
            .unwrap()
            .unwrap();
        let control = step.step_control();
        let evidence = workspaces.admit_evidence(TAB, control.as_ref()).unwrap();
        assert!(
            evidence.is_some(),
            "the evidence's own admission takes the lease its turn kept"
        );
        drop(turn);
        drop(evidence);
        assert!(workspaces.begin_snapshot_for(TAB, true).is_ok());
        step.finish(true);
    }
}

/// What an agent is told when a tab is out of its hands for the person to
/// lift (t-200592): which button, by what it does and by its label, and to
/// say so — the words a hand-over by reply alone (12-21 05:33) went without.
#[cfg(test)]
mod button_words_tests {
    use super::super::*;

    const TAB: &str = "browser-1";

    /// What every refusal the person lifts says of the hand-back button: what
    /// it does, the label the window's source language gives it, where the
    /// other languages' names are, and that the agent says so to the person.
    const BUTTON_WORDS: [&str; 4] = [
        "돌려주는 단추",
        "「다시 맡기기」",
        "zerocode-computer 스킬의 표",
        "눌러 달라고 사람에게 말한",
    ];

    #[test]
    fn a_tab_in_the_persons_hands_tells_its_agent_which_button_to_ask_for() {
        let said = person_controlled(TAB);
        assert!(
            said.starts_with(&format!(
                "{WORKSPACE_PERSON_CONTROLLED}: 작업 브라우저 {TAB}: "
            )),
            "{said}"
        );
        for words in BUTTON_WORDS {
            assert!(said.contains(words), "no `{words}` in: {said}");
        }
        assert_eq!(
            person_controlled_words(&said).map(|words| words.starts_with("작업 브라우저")),
            Some(true),
            "{said}"
        );
    }

    #[test]
    fn a_pause_only_the_person_lifts_tells_its_agent_which_button_to_ask_for() {
        let said = paused(TAB, Resume::Person);
        for words in BUTTON_WORDS {
            assert!(said.contains(words), "no `{words}` in: {said}");
        }
        assert!(said.ends_with("사람이 풀 때까지 멈추세요"), "{said}");
    }

    #[test]
    fn a_pause_the_agents_own_look_lifts_names_no_button() {
        let said = paused(TAB, Resume::Observe);
        assert!(!said.contains("단추") && !said.contains('「'), "{said}");
    }
}

/// The log line a tab's cut-off leaves (t-200592): the tab, the verb, why and
/// the exit code — so a pause nobody caused no longer takes a search through
/// transcripts to explain.
#[cfg(test)]
mod pause_note_tests {
    use super::super::*;
    use zerocode_core::agent_browser::BROWSER_VERBS;

    const TAB: &str = "browser-3";
    const AGENT: &str = "term-1";

    type Lines = Arc<Mutex<Vec<String>>>;

    /// A guard over one change of `verb` on `label`, and the lines it leaves.
    fn noted(label: &str, verb: &str) -> (PauseNote, Lines) {
        let lines = Lines::default();
        let sink = Arc::clone(&lines);
        let note = PauseNote::new(label, verb, move |line| {
            sink.lock().unwrap().push(line.to_string());
        });
        (note, lines)
    }

    fn said(lines: &Lines) -> Vec<String> {
        lines.lock().unwrap().clone()
    }

    #[test]
    fn a_change_cut_off_before_its_answer_leaves_a_line_with_no_exit_code() {
        let (note, lines) = noted(TAB, "click");
        drop(note);
        assert_eq!(
            said(&lines),
            ["work browser browser-3 paused: click hung-up exit=none"]
        );
    }

    #[test]
    fn a_change_answered_with_an_outcome_it_could_not_know_leaves_a_line_with_its_exit_code() {
        let (mut note, lines) = noted(TAB, "fill");
        note.answered(Dispatch::Uncertain, 1);
        drop(note);
        assert_eq!(
            said(&lines),
            ["work browser browser-3 paused: fill outcome-unknown exit=1"]
        );
    }

    #[test]
    fn a_change_that_went_through_or_was_never_sent_leaves_no_line() {
        for dispatch in [Dispatch::Completed, Dispatch::NotSent] {
            let (mut note, lines) = noted(TAB, "click");
            note.answered(dispatch, 0);
            drop(note);
            assert!(said(&lines).is_empty(), "{dispatch:?}: {:?}", said(&lines));
        }
    }

    #[test]
    fn a_look_leaves_no_line_even_when_cut_off() {
        for verb in ["read", "marks", "fields", "screenshot", "wait"] {
            let (note, lines) = noted(TAB, verb);
            drop(note);
            assert!(said(&lines).is_empty(), "{verb}: {:?}", said(&lines));
        }
    }

    #[test]
    fn a_line_holds_the_tab_the_verb_the_cause_and_the_exit_code_and_nothing_else() {
        // Whatever an agent or a page might put in a word, only the verb table's
        // own words and the window's own labels reach the line.
        for (verb, answer) in [
            ("click", None),
            ("click", Some((Dispatch::Uncertain, 2))),
            ("fill", None),
        ] {
            let line = pause_line(TAB, verb, answer).expect("a cut-off change");
            let words: Vec<&str> = line.split(' ').collect();
            assert_eq!(&words[..3], ["work", "browser", TAB]);
            assert_eq!(words[3], "paused:");
            assert_eq!(words[4], verb);
            assert!(["hung-up", "outcome-unknown"].contains(&words[5]), "{line}");
            assert!(words[6].starts_with("exit="), "{line}");
            assert_eq!(words.len(), 7, "{line}");
        }
        assert_eq!(pause_line(TAB, "not-a-verb", None), None);
    }

    /// The line is left exactly when the state machine paused the tab: every
    /// verb of the door's table, cut off and settled each way, against what
    /// the tab's mode says afterwards — so the line cannot say a pause the
    /// machine did not make, or keep quiet about one it did.
    #[test]
    fn the_line_is_left_exactly_when_the_state_machine_paused_the_tab() {
        let mut checked = 0;
        for row in BROWSER_VERBS
            .iter()
            .filter(|row| !matches!(row.word, "open" | "list" | "tabs" | "eval"))
        {
            for answer in [
                None,
                Some((Dispatch::Uncertain, 1)),
                Some((Dispatch::Completed, 0)),
                Some((Dispatch::NotSent, 1)),
            ] {
                let workspaces = Workspaces::default();
                workspaces.register(TAB, Some(AGENT), false).unwrap();
                workspaces
                    .begin_at(TAB, Some(AGENT), "read", None)
                    .unwrap()
                    .unwrap()
                    .finish_observation()
                    .unwrap();
                let Ok(Some(operation)) = workspaces.begin_at(TAB, Some(AGENT), row.word, None)
                else {
                    continue;
                };
                let actor = workspaces
                    .begin_actor_target(Some(AGENT), row.word, Some(TAB))
                    .unwrap();
                if let Some((dispatch, _)) = answer {
                    operation.settle(dispatch);
                    if let Some(actor) = actor {
                        actor.settle(dispatch);
                    }
                } else {
                    drop(operation);
                    drop(actor);
                }
                let paused = workspaces.snapshot(TAB).unwrap().unwrap().mode == Mode::Paused;
                assert_eq!(
                    pause_line(TAB, row.word, answer).is_some(),
                    paused,
                    "{} {answer:?}",
                    row.word
                );
                checked += 1;
            }
        }
        assert!(checked >= 32, "only {checked} cases reached the machine");
    }
}

/// A person's turn hands back the tabs it took (t-200592): the handoff card's
/// 「다 했어요」 returns, to the agent that asked, the work browsers the person
/// took by hand while the card stood — the 12-06 and 12-21 hand-overs, where
/// the agent's next call was refused "사람이 조작 중" after the person had said
/// they were done.
#[cfg(test)]
mod persons_turn_tests {
    use super::super::*;

    const ASKER: &str = "term-1";
    const ASKER_TERM: &str = "1";
    const OTHER_AGENT: &str = "term-2";

    /// Two tabs of the asking agent, one of another agent's, one nobody's.
    fn registry() -> Workspaces {
        let workspaces = Workspaces::default();
        for (label, owner) in [
            ("browser-1", Some(ASKER)),
            ("browser-2", Some(ASKER)),
            ("browser-3", Some(OTHER_AGENT)),
            ("browser-4", None),
        ] {
            workspaces.register(label, owner, false).unwrap();
        }
        workspaces
    }

    fn revision(workspaces: &Workspaces, label: &str) -> u64 {
        workspaces.snapshot(label).unwrap().unwrap().revision
    }

    /// The person's 「내가 조작」 on a tab's bar.
    fn take(workspaces: &Workspaces, label: &str) {
        let mut transition = workspaces
            .transition(label, Mode::Human, revision(workspaces, label))
            .unwrap();
        transition.confirm_fence().unwrap();
        transition.finish().unwrap();
    }

    fn back(
        before: &[Snapshot],
        workspaces: &Workspaces,
        owner: Option<&str>,
        decision: Decision,
    ) -> Vec<(String, u64)> {
        handed_back_by_turn(before, &workspaces.snapshots().unwrap(), owner, decision)
    }

    #[test]
    fn a_tab_the_person_took_while_the_card_stood_goes_back_on_done() {
        let workspaces = registry();
        let before = workspaces.snapshots().unwrap();
        take(&workspaces, "browser-1");
        take(&workspaces, "browser-2");
        assert_eq!(
            back(&before, &workspaces, Some(ASKER_TERM), Decision::Allowed),
            [
                ("browser-1".to_string(), revision(&workspaces, "browser-1")),
                ("browser-2".to_string(), revision(&workspaces, "browser-2")),
            ]
        );
    }

    #[test]
    fn a_tab_the_person_already_held_when_the_card_was_raised_stays_theirs() {
        let workspaces = registry();
        take(&workspaces, "browser-1");
        let before = workspaces.snapshots().unwrap();
        take(&workspaces, "browser-2");
        assert_eq!(
            back(&before, &workspaces, Some(ASKER_TERM), Decision::Allowed),
            [("browser-2".to_string(), revision(&workspaces, "browser-2"))],
            "only the tab taken after the card"
        );
    }

    #[test]
    fn a_tab_on_its_way_to_the_person_when_the_card_was_raised_stays_theirs() {
        let workspaces = registry();
        // Their 「내가 조작」 was still waiting on the tab's page as the card went up.
        let mut taking = workspaces
            .transition("browser-1", Mode::Human, revision(&workspaces, "browser-1"))
            .unwrap();
        let before = workspaces.snapshots().unwrap();
        assert_eq!(before[0].mode, Mode::Pausing);
        taking.confirm_fence().unwrap();
        taking.finish().unwrap();
        assert!(back(&before, &workspaces, Some(ASKER_TERM), Decision::Allowed).is_empty());
    }

    #[test]
    fn only_the_asking_agents_tabs_go_back() {
        let workspaces = registry();
        let before = workspaces.snapshots().unwrap();
        for label in ["browser-1", "browser-3", "browser-4"] {
            take(&workspaces, label);
        }
        assert_eq!(
            back(&before, &workspaces, Some(ASKER_TERM), Decision::Allowed),
            [("browser-1".to_string(), revision(&workspaces, "browser-1"))],
            "another agent's tab and a tab nobody owns stay the person's"
        );
    }

    #[test]
    fn a_tab_that_is_no_longer_the_persons_is_left_as_it_is() {
        let workspaces = registry();
        let before = workspaces.snapshots().unwrap();
        take(&workspaces, "browser-1");
        take(&workspaces, "browser-2");
        // The person handed one back on its bar, and paused the other, while the card stood.
        let mut hand_back = workspaces
            .transition("browser-1", Mode::Agent, revision(&workspaces, "browser-1"))
            .unwrap();
        hand_back.confirm_fence().unwrap();
        hand_back.finish().unwrap();
        workspaces
            .transition(
                "browser-2",
                Mode::Paused,
                revision(&workspaces, "browser-2"),
            )
            .unwrap()
            .finish()
            .unwrap();
        assert!(back(&before, &workspaces, Some(ASKER_TERM), Decision::Allowed).is_empty());
    }

    #[test]
    fn a_cancel_a_silence_or_an_asker_that_is_gone_hands_back_nothing() {
        let workspaces = registry();
        let before = workspaces.snapshots().unwrap();
        take(&workspaces, "browser-1");
        for decision in [Decision::Refused, Decision::TimedOut] {
            assert!(
                back(&before, &workspaces, Some(ASKER_TERM), decision).is_empty(),
                "{decision:?}"
            );
        }
        assert!(
            back(&before, &workspaces, None, Decision::Allowed).is_empty(),
            "no asker left to take it"
        );
        assert!(
            back(&before, &workspaces, Some("9"), Decision::Allowed).is_empty(),
            "an agent that owns none of them"
        );
    }

    /// The hand-back runs the bar's own command, which for the state machine
    /// is a transition to the agent with no regrant: the tab is the asker's
    /// again, the session's regrant stays off where the person turned it off
    /// on the bar, and the agent looks again before it changes anything.
    #[test]
    fn handing_a_tab_back_by_the_cards_road_is_the_bars_road_without_the_regrant() {
        let workspaces = registry();
        assert!(!workspaces.end_regrant("browser-1").unwrap().regrant);
        let before = workspaces.snapshots().unwrap();
        take(&workspaces, "browser-1");
        let (label, at) = back(&before, &workspaces, Some(ASKER_TERM), Decision::Allowed)
            .pop()
            .expect("the tab the person took");
        let mut transition = workspaces
            .transition_owned(&label, Mode::Agent, at, Some(ASKER))
            .unwrap()
            .regranting(false);
        transition.confirm_fence().unwrap();
        let snapshot = transition.finish().unwrap();
        assert_eq!(snapshot.mode, Mode::Agent);
        assert_eq!(snapshot.owner_term.as_deref(), Some(ASKER_TERM));
        assert!(
            !snapshot.regrant,
            "the card is not the bar's 「다시 맡기기」"
        );
        let change = workspaces.begin_at(&label, Some(ASKER), "click", None);
        assert!(
            change
                .err()
                .is_some_and(|error| error.starts_with("workspace_observation_required: ")),
            "a change waits for a fresh look"
        );
        assert!(
            workspaces
                .begin_at(&label, Some(ASKER), "read", None)
                .is_ok()
        );
    }
}
