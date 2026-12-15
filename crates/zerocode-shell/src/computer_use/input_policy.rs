use std::cell::Cell;
use std::marker::PhantomData;
use std::rc::Rc;

pub(crate) use zerocode_core::computer_use_protocol::execution::InputPolicy;

thread_local! {
    static ACTIVE: Cell<Option<RequestPolicy>> = const { Cell::new(None) };
}

#[derive(Clone, Copy)]
pub(crate) struct RequestPolicy {
    policy: InputPolicy,
    generation: Option<u64>,
}

impl RequestPolicy {
    /// A queued action belongs to the grant and stop generation at receipt.
    /// Nested policy reads can only narrow it, also on background workers.
    pub(crate) fn action(policy: InputPolicy, generation: u64) -> Self {
        Self {
            policy,
            generation: Some(generation),
        }
    }

    pub(crate) fn revoked(self) -> bool {
        self.generation
            .is_some_and(|generation| generation != super::guard::stop_generation())
    }
}

pub(crate) struct Scope {
    previous: Option<RequestPolicy>,
    thread_bound: PhantomData<Rc<()>>,
}

impl Drop for Scope {
    fn drop(&mut self) {
        ACTIVE.with(|active| active.set(self.previous));
    }
}

#[must_use]
pub(crate) fn current() -> InputPolicy {
    let captured = capture();
    if captured.revoked() {
        InputPolicy::Background
    } else {
        captured.policy
    }
}

#[must_use]
pub(crate) fn capture() -> RequestPolicy {
    ACTIVE.with(|active| {
        active.get().unwrap_or(RequestPolicy {
            policy: InputPolicy::Background,
            generation: None,
        })
    })
}

pub(crate) fn revoked() -> super::ComputerUseError {
    super::ComputerUseError::new(
        zerocode_core::computer_use_protocol::error_code::STOPPED,
        "the original request was stopped or its input permission changed. Start a new request under the current policy",
    )
}

pub(crate) fn ensure_current() -> Result<(), super::ComputerUseError> {
    if capture().revoked() {
        Err(revoked())
    } else {
        Ok(())
    }
}

#[cfg(test)]
#[must_use]
pub(crate) fn enter(requested: InputPolicy) -> Scope {
    enter_with(|| requested)
}

#[must_use]
pub(crate) fn enter_with(read: impl FnOnce() -> InputPolicy) -> Scope {
    let generation = super::guard::stop_generation();
    let policy = read();
    enter_captured(RequestPolicy {
        policy,
        generation: (policy == InputPolicy::SharedDesktop).then_some(generation),
    })
}

#[must_use]
pub(crate) fn enter_captured(mut requested: RequestPolicy) -> Scope {
    let previous = ACTIVE.with(|active| {
        let previous = active.get();
        if let Some(parent) = previous {
            requested.policy = requested.policy.within(parent.policy);
            requested.generation = match (requested.generation, parent.generation) {
                (Some(child), Some(parent)) => Some(child.min(parent)),
                (child, parent) => child.or(parent),
            };
        }
        active.set(Some(requested));
        previous
    });
    Scope {
        previous,
        thread_bound: PhantomData,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stop_then_resume_revokes_queued_background_and_shared_actions() {
        let _hand = one_hand();
        super::super::guard::lift();
        for policy in [InputPolicy::Background, InputPolicy::SharedDesktop] {
            let (generation, reason) = super::super::guard::arrival();
            assert!(reason.is_none());
            let queued = RequestPolicy::action(policy, generation);
            super::super::guard::stop_with("test stop", || true);
            super::super::guard::lift();
            let _old = enter_captured(queued);
            let _new = enter(InputPolicy::SharedDesktop);
            assert!(ensure_current().is_err());
        }
    }

    #[test]
    fn a_nested_request_cannot_relax_a_background_run() {
        let _hand = crate::tests::computer_desktop_wait::ONE_HAND
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(current(), InputPolicy::Background);
        let _outer = enter(InputPolicy::Background);
        let _inner = enter(InputPolicy::SharedDesktop);
        assert_eq!(current(), InputPolicy::Background);
    }

    #[test]
    fn shared_access_is_scoped_and_restored_after_unwinding() {
        let _hand = crate::tests::computer_desktop_wait::ONE_HAND
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _outer = enter(InputPolicy::SharedDesktop);
        assert_eq!(current(), InputPolicy::SharedDesktop);
        let outcome = std::panic::catch_unwind(|| {
            let _inner = enter(InputPolicy::Background);
            assert_eq!(current(), InputPolicy::Background);
            panic!("fixture unwind");
        });
        assert!(outcome.is_err());
        assert_eq!(current(), InputPolicy::SharedDesktop);
    }

    #[test]
    fn shared_access_is_not_inherited_by_another_thread() {
        let _hand = crate::tests::computer_desktop_wait::ONE_HAND
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _scope = enter(InputPolicy::SharedDesktop);
        assert_eq!(
            std::thread::spawn(current).join().unwrap(),
            InputPolicy::Background
        );
    }

    fn one_hand() -> std::sync::MutexGuard<'static, ()> {
        crate::tests::computer_desktop_wait::ONE_HAND
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The revocation tests below. Each lifts the stop it finds first: an
    /// agent's stop over a person's stop another test left moves nothing, and
    /// the revocation would never move the count (t-62872).
    fn a_revoked_shared_request_stays_revoked() {
        super::super::guard::lift();
        let _scope = enter(InputPolicy::SharedDesktop);
        let captured = capture();
        super::super::guard::stop("fixture policy change");
        super::super::guard::lift();
        assert_eq!(
            current(),
            InputPolicy::Background,
            "the revoked request reads background"
        );
        assert!(ensure_current().is_err(), "the revoked request is refused");
        {
            let _nested = enter(InputPolicy::SharedDesktop);
            assert!(ensure_current().is_err(), "and so is a request inside it");
        }
        assert!(
            std::thread::spawn(move || {
                let _captured = enter_captured(captured);
                ensure_current().is_err()
            })
            .join()
            .unwrap(),
            "and so is the request carried to another thread"
        );
    }

    fn a_racing_policy_read_grants_nothing() {
        super::super::guard::lift();
        let _scope = enter_with(|| {
            super::super::guard::stop("fixture policy change");
            super::super::guard::lift();
            InputPolicy::SharedDesktop
        });
        assert!(
            ensure_current().is_err(),
            "a read that raced the revocation is refused"
        );
    }

    fn a_new_request_reads_the_new_grant() {
        super::super::guard::lift();
        {
            let _old = enter(InputPolicy::SharedDesktop);
            super::super::guard::stop("fixture policy change");
            super::super::guard::lift();
            assert!(ensure_current().is_err(), "the older request is revoked");
        }
        let _new = enter(InputPolicy::SharedDesktop);
        assert!(
            ensure_current().is_ok(),
            "the new request reads the new grant"
        );
    }

    #[test]
    fn a_resume_cannot_revive_a_revoked_shared_request_or_its_children() {
        let _hand = one_hand();
        a_revoked_shared_request_stays_revoked();
    }

    #[test]
    fn a_policy_read_racing_a_revocation_does_not_grant_a_new_shared_request() {
        let _hand = one_hand();
        a_racing_policy_read_grants_nothing();
    }

    #[test]
    fn a_new_request_reads_the_new_grant_after_an_older_one_was_revoked() {
        let _hand = one_hand();
        a_new_request_reads_the_new_grant();
    }

    /// The person's stop another test left standing (t-62872): an agent's
    /// stop over it moves nothing, so each revocation test above lifts what
    /// it finds before its own stop — else its revocation would never move
    /// the count, and it would fail for another test's sake.
    #[test]
    fn the_revocation_tests_hold_over_a_persons_stop_another_test_left_standing() {
        let _hand = one_hand();
        for revocation in [
            a_revoked_shared_request_stays_revoked as fn(),
            a_racing_policy_read_grants_nothing,
            a_new_request_reads_the_new_grant,
        ] {
            super::super::guard::stop(zerocode_core::computer_use::STOP_REASON_WINDOW);
            revocation();
        }
        super::super::guard::lift();
    }
}
