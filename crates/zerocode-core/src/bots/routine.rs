//! Safety-bounded recurring Bot routine scheduler:
//! - 15-minute minimum cadence (`MIN_INTERVAL_MS`)
//! - 20 active routines cap (`MAX_ACTIVE_ROUTINES`)
//! - 10-failure fatigue auto-pause (`FATIGUE_FAILURE_LIMIT`), human-only resume
//! - Single-fire missed-window skip on wake (prevents sleep-wake storms)

use serde::{Deserialize, Serialize};

use super::{BotsError, TurnFailure, TurnHand};

/// Minimum allowed cadence for recurring routines (15 minutes).
pub const MIN_INTERVAL_MS: i64 = 15 * 60 * 1_000;
/// Maximum simultaneously enabled routines.
pub const MAX_ACTIVE_ROUTINES: usize = 20;
/// Maximum total routines retained in the scheduler (enabled + disabled).
pub const MAX_ROUTINES_TOTAL: usize = 128;
/// Consecutive run failures after which a routine is auto-paused for fatigue.
pub const FATIGUE_FAILURE_LIMIT: u8 = 10;

/// User-configured routine specification.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutineSpec {
    pub id: String,
    pub bot_id: String,
    pub channel_id: String,
    pub prompt: String,
    pub interval_ms: i64,
    pub enabled: bool,
}

impl RoutineSpec {
    /// Checks new and persisted schedules before the sweep uses their cadence.
    ///
    /// # Errors
    /// Returns [`BotsError`] for a blank ID or an interval below [`MIN_INTERVAL_MS`].
    pub fn validate(&self) -> Result<(), BotsError> {
        if self.id.trim().is_empty() {
            return Err(BotsError::InvalidRoutineId(self.id.clone()));
        }
        if self.interval_ms < MIN_INTERVAL_MS {
            return Err(BotsError::RoutineIntervalTooShort {
                actual_ms: self.interval_ms,
                min_ms: MIN_INTERVAL_MS,
            });
        }
        Ok(())
    }
}

/// Live scheduler state tracked per registered routine.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutineRecord {
    pub spec: RoutineSpec,
    pub next_run_ms: i64,
    #[serde(default)]
    pub last_run_ms: Option<i64>,
    #[serde(default)]
    pub consecutive_failures: u8,
    #[serde(default)]
    pub paused_for_fatigue: bool,
    /// Why the last run failed — its fixed reason, never the words it
    /// failed with; gone once a run succeeds.
    #[serde(default)]
    pub last_failure: Option<TurnFailure>,
}

/// Action emitted by [`RoutineScheduler::sweep`] when a due routine should execute once.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutineTickAction {
    pub routine_id: String,
    pub bot_id: String,
    pub channel_id: String,
    pub skipped_missed_windows: u64,
    pub next_run_ms: i64,
}

/// In-memory routine registry & deterministic tick scheduler.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutineScheduler {
    routines: Vec<RoutineRecord>,
}

impl RoutineScheduler {
    /// Returns a slice of all registered routine records.
    #[must_use]
    pub fn list(&self) -> &[RoutineRecord] {
        &self.routines
    }

    /// Number of currently enabled (even if paused for fatigue) routines counting toward
    /// [`MAX_ACTIVE_ROUTINES`].
    #[must_use]
    pub fn active_count(&self) -> usize {
        self.routines.iter().filter(|r| r.spec.enabled).count()
    }

    /// Registers a new routine with cadence, uniqueness, and active/total cap validation.
    ///
    /// # Errors
    /// Returns [`BotsError`] if validation fails or capacities are exceeded.
    pub fn register(&mut self, spec: RoutineSpec, now_ms: i64) -> Result<(), BotsError> {
        spec.validate()?;
        if self.routines.len() >= MAX_ROUTINES_TOTAL {
            return Err(BotsError::TotalRoutineCapExceeded {
                max: MAX_ROUTINES_TOTAL,
            });
        }
        if spec.enabled && self.active_count() >= MAX_ACTIVE_ROUTINES {
            return Err(BotsError::ActiveRoutineCapExceeded {
                max: MAX_ACTIVE_ROUTINES,
            });
        }
        if self.routines.iter().any(|r| r.spec.id == spec.id) {
            return Err(BotsError::DuplicateRoutineId(spec.id));
        }

        let next_run_ms = now_ms.saturating_add(spec.interval_ms);
        self.routines.push(RoutineRecord {
            spec,
            next_run_ms,
            last_run_ms: None,
            consecutive_failures: 0,
            paused_for_fatigue: false,
            last_failure: None,
        });
        Ok(())
    }

    /// Evaluates due routines at `now_ms`, collapsing any missed sleep windows into a
    /// single fire and advancing `next_run_ms` strictly past `now_ms`.
    pub fn sweep(&mut self, now_ms: i64) -> Vec<RoutineTickAction> {
        self.sweep_skipping(now_ms, |_| false)
    }

    /// [`Self::sweep`], except that a due routine whose bot `skip` names is moved
    /// to its next window with no action and no `last_run_ms`: nothing ran. The
    /// window uses it for its first look after a start, so a routine that came
    /// due while it was closed is not run on the strength of that wait.
    pub fn sweep_skipping(
        &mut self,
        now_ms: i64,
        skip: impl Fn(&str) -> bool,
    ) -> Vec<RoutineTickAction> {
        let mut actions = Vec::new();
        for record in &mut self.routines {
            if !record.spec.enabled
                || record.paused_for_fatigue
                || record.next_run_ms == i64::MAX
                || now_ms < record.next_run_ms
            {
                continue;
            }
            let elapsed = now_ms.saturating_sub(record.next_run_ms);
            let missed = u64::try_from(elapsed / record.spec.interval_ms).unwrap_or(0);
            let step = i64::try_from(missed.saturating_add(1)).unwrap_or(i64::MAX);
            let advance = record.spec.interval_ms.saturating_mul(step);
            let next_run_ms = record.next_run_ms.saturating_add(advance);
            let guaranteed_future = if next_run_ms <= now_ms {
                now_ms.saturating_add(record.spec.interval_ms)
            } else {
                next_run_ms
            };

            if skip(&record.spec.bot_id) {
                record.next_run_ms = guaranteed_future;
                continue;
            }
            record.last_run_ms = Some(now_ms);
            record.next_run_ms = guaranteed_future;
            actions.push(RoutineTickAction {
                routine_id: record.spec.id.clone(),
                bot_id: record.spec.bot_id.clone(),
                channel_id: record.spec.channel_id.clone(),
                skipped_missed_windows: missed,
                next_run_ms: guaranteed_future,
            });
        }
        actions
    }

    /// Records completion outcome for `id`: `Ok(())` when the run went through,
    /// `Err(failure)` when it failed. Returns `Ok(true)` if the routine was newly
    /// paused for fatigue upon reaching [`FATIGUE_FAILURE_LIMIT`].
    ///
    /// # Errors
    /// Returns [`BotsError::RoutineNotFound`] when `id` does not exist.
    pub fn record_outcome(
        &mut self,
        id: &str,
        outcome: Result<(), TurnFailure>,
    ) -> Result<bool, BotsError> {
        let Some(record) = self.routines.iter_mut().find(|r| r.spec.id == id) else {
            return Err(BotsError::RoutineNotFound(id.to_string()));
        };
        let Err(failure) = outcome else {
            record.consecutive_failures = 0;
            record.last_failure = None;
            return Ok(false);
        };
        record.last_failure = Some(failure);
        record.consecutive_failures = record.consecutive_failures.saturating_add(1);
        if !record.paused_for_fatigue && record.consecutive_failures >= FATIGUE_FAILURE_LIMIT {
            record.paused_for_fatigue = true;
            return Ok(true);
        }
        Ok(false)
    }

    /// Unpauses a fatigue-paused routine. Requires direct human confirmation (`TurnHand::Person`).
    ///
    /// # Errors
    /// Returns [`BotsError::HumanHandRequired`] for non-person hands, or [`BotsError::RoutineNotFound`].
    pub fn resume_from_fatigue(
        &mut self,
        id: &str,
        hand: TurnHand,
        now_ms: i64,
    ) -> Result<(), BotsError> {
        if hand != TurnHand::Person {
            return Err(BotsError::HumanHandRequired);
        }
        let Some(record) = self.routines.iter_mut().find(|r| r.spec.id == id) else {
            return Err(BotsError::RoutineNotFound(id.to_string()));
        };
        record.paused_for_fatigue = false;
        record.consecutive_failures = 0;
        record.next_run_ms = now_ms.saturating_add(record.spec.interval_ms);
        Ok(())
    }

    /// Removes routine `id` from the scheduler.
    ///
    /// # Errors
    /// Returns [`BotsError::RoutineNotFound`] if `id` does not exist.
    pub fn remove(&mut self, id: &str) -> Result<(), BotsError> {
        let Some(pos) = self.routines.iter().position(|r| r.spec.id == id) else {
            return Err(BotsError::RoutineNotFound(id.to_string()));
        };
        self.routines.remove(pos);
        Ok(())
    }

    /// Enables or disables routine `id`, enforcing [`MAX_ACTIVE_ROUTINES`] when enabling.
    ///
    /// # Errors
    /// Returns [`BotsError::RoutineNotFound`] or [`BotsError::ActiveRoutineCapExceeded`].
    pub fn set_enabled(&mut self, id: &str, enabled: bool, now_ms: i64) -> Result<(), BotsError> {
        let Some(pos) = self.routines.iter().position(|r| r.spec.id == id) else {
            return Err(BotsError::RoutineNotFound(id.to_string()));
        };
        if enabled && !self.routines[pos].spec.enabled && self.active_count() >= MAX_ACTIVE_ROUTINES
        {
            return Err(BotsError::ActiveRoutineCapExceeded {
                max: MAX_ACTIVE_ROUTINES,
            });
        }
        let record = &mut self.routines[pos];
        if enabled && !record.spec.enabled {
            record.next_run_ms = now_ms.saturating_add(record.spec.interval_ms);
        }
        record.spec.enabled = enabled;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_routine(id: &str, enabled: bool, interval_ms: i64) -> RoutineSpec {
        RoutineSpec {
            id: id.to_string(),
            bot_id: "bot-01".to_string(),
            channel_id: "ch-main".to_string(),
            prompt: "Summarize failing CI checks.".to_string(),
            interval_ms,
            enabled,
        }
    }

    #[test]
    fn enforces_interval_floor_and_active_vs_disabled_caps() {
        let mut sched = RoutineScheduler::default();
        assert_eq!(
            sched.register(sample_routine("r-fast", true, 14 * 60 * 1_000), 1_000),
            Err(BotsError::RoutineIntervalTooShort {
                actual_ms: 14 * 60 * 1_000,
                min_ms: MIN_INTERVAL_MS,
            })
        );

        for idx in 0..MAX_ACTIVE_ROUTINES {
            sched
                .register(
                    sample_routine(&format!("r-{idx:02}"), true, MIN_INTERVAL_MS),
                    1_000,
                )
                .expect("within active cap");
        }
        assert_eq!(
            sched.register(
                sample_routine("r-active-over", true, MIN_INTERVAL_MS),
                1_000
            ),
            Err(BotsError::ActiveRoutineCapExceeded {
                max: MAX_ACTIVE_ROUTINES,
            })
        );

        // Disabled routine does not consume active quota.
        sched
            .register(sample_routine("r-disabled", false, MIN_INTERVAL_MS), 1_000)
            .expect("disabled routine permitted");
    }

    /// The first look after a start must not run a bot on the strength of a
    /// window that came due while the app was closed: it moves on, unrun and
    /// unstamped, and runs as any routine from its next window.
    #[test]
    fn a_skipped_bot_moves_to_its_next_window_without_running_or_stamping_a_run() {
        let mut sched = RoutineScheduler::default();
        for (id, bot_id) in [("r-endpoint", "bot-endpoint"), ("r-account", "bot-account")] {
            let mut spec = sample_routine(id, true, MIN_INTERVAL_MS);
            spec.bot_id = bot_id.to_string();
            sched.register(spec, 0).expect("register ok");
        }

        // The window was closed for 3 hours and 5 minutes.
        let wake_ms = (185 * 60) * 1_000;
        let fired = sched.sweep_skipping(wake_ms, |bot_id| bot_id == "bot-endpoint");
        let fired_ids: Vec<_> = fired.iter().map(|a| a.routine_id.as_str()).collect();
        assert_eq!(fired_ids, ["r-account"]);

        let skipped = sched
            .list()
            .iter()
            .find(|record| record.spec.id == "r-endpoint")
            .expect("the skipped routine stays registered");
        assert_eq!(skipped.last_run_ms, None, "nothing ran");
        assert!(skipped.next_run_ms > wake_ms, "it waits for a later window");
        let next_window = skipped.next_run_ms;

        // Still due only at its next window, and then it runs.
        assert!(sched.sweep(wake_ms + 1_000).is_empty());
        let fired = sched.sweep(next_window);
        assert_eq!(fired.len(), 2);
        assert!(fired.iter().any(|a| a.routine_id == "r-endpoint"));
    }

    #[test]
    fn sweep_skips_missed_windows_after_sleep_and_fires_once() {
        let mut sched = RoutineScheduler::default();
        sched
            .register(sample_routine("r-hourly", true, MIN_INTERVAL_MS), 0)
            .expect("register ok");

        // Wake up 3 hours and 5 minutes later (12 missed intervals + current due window).
        let wake_ms = (185 * 60) * 1_000;
        let fired = sched.sweep(wake_ms);
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].routine_id, "r-hourly");
        assert!(fired[0].skipped_missed_windows >= 11);
        assert!(fired[0].next_run_ms > wake_ms);

        // Immediate second sweep fires nothing.
        assert!(sched.sweep(wake_ms + 1_000).is_empty());
    }

    #[test]
    fn fatigue_pauses_at_limit_and_requires_person_to_resume() {
        let mut sched = RoutineScheduler::default();
        sched
            .register(sample_routine("r-flaky", true, MIN_INTERVAL_MS), 0)
            .expect("register ok");

        for _ in 0..5 {
            assert!(
                !sched
                    .record_outcome("r-flaky", Err(TurnFailure::Run))
                    .expect("record fail")
            );
        }
        // Success resets streak.
        assert!(!sched.record_outcome("r-flaky", Ok(())).expect("record ok"));

        for attempt in 1..=FATIGUE_FAILURE_LIMIT {
            let newly_paused = sched
                .record_outcome("r-flaky", Err(TurnFailure::Run))
                .expect("record fail");
            assert_eq!(newly_paused, attempt == FATIGUE_FAILURE_LIMIT);
        }

        // Sweep skips fatigue-paused routine.
        assert!(sched.sweep(MIN_INTERVAL_MS * 2).is_empty());

        // Bot cannot unpause itself.
        assert_eq!(
            sched.resume_from_fatigue("r-flaky", TurnHand::Bot, MIN_INTERVAL_MS * 2),
            Err(BotsError::HumanHandRequired)
        );
        // Person unpauses cleanly.
        sched
            .resume_from_fatigue("r-flaky", TurnHand::Person, MIN_INTERVAL_MS * 2)
            .expect("person resume");
        assert!(sched.sweep(MIN_INTERVAL_MS * 3).len() == 1);
    }

    #[test]
    fn sweep_does_not_refire_infinitely_at_i64_max() {
        let mut sched = RoutineScheduler::default();
        sched
            .register(
                sample_routine("r-epoch-edge", true, MIN_INTERVAL_MS),
                i64::MAX - MIN_INTERVAL_MS,
            )
            .expect("register near edge");
        assert_eq!(sched.list()[0].next_run_ms, i64::MAX);
        // Reaching i64::MAX never causes infinite repeat firing.
        assert!(sched.sweep(i64::MAX).is_empty());
    }

    #[test]
    fn toggle_and_remove_enforce_active_cap_and_missing_id() {
        let mut sched = RoutineScheduler::default();
        for idx in 0..MAX_ACTIVE_ROUTINES {
            sched
                .register(
                    sample_routine(&format!("r-{idx:02}"), true, MIN_INTERVAL_MS),
                    1_000,
                )
                .expect("active");
        }
        sched
            .register(sample_routine("r-extra", false, MIN_INTERVAL_MS), 1_000)
            .expect("disabled extra");

        // Re-enabling while at MAX_ACTIVE_ROUTINES fails.
        assert_eq!(
            sched.set_enabled("r-extra", true, 2_000),
            Err(BotsError::ActiveRoutineCapExceeded {
                max: MAX_ACTIVE_ROUTINES
            })
        );

        // Disabling one frees a slot for r-extra.
        sched.set_enabled("r-00", false, 2_000).expect("disable");
        assert!(
            sched
                .sweep(2_000 + MIN_INTERVAL_MS * 2)
                .iter()
                .all(|a| a.routine_id != "r-00")
        );
        sched
            .set_enabled("r-extra", true, 2_500)
            .expect("enable extra");

        // Remove works and returns RoutineNotFound when missing.
        sched.remove("r-extra").expect("remove extra");
        assert_eq!(
            sched.remove("r-extra"),
            Err(BotsError::RoutineNotFound("r-extra".to_string()))
        );
    }

    /// A routine runs with nobody watching, so its record keeps why its last run
    /// failed — a bot refused for its account says so — as its fixed reason,
    /// never the words it failed with, until a run goes through (review
    /// 1.1.200, round 2, item 5; round 3, item 5).
    #[test]
    fn a_failed_run_keeps_why_until_a_run_succeeds() {
        let mut sched = RoutineScheduler::default();
        sched
            .register(sample_routine("r-bound", true, MIN_INTERVAL_MS), 0)
            .expect("register ok");

        sched
            .record_outcome("r-bound", Err(TurnFailure::Account))
            .expect("record fail");
        let record = &sched.list()[0];
        assert_eq!(record.consecutive_failures, 1);
        assert_eq!(
            record.last_failure,
            Some(TurnFailure::Account),
            "a failed run kept no reason"
        );

        sched.record_outcome("r-bound", Ok(())).expect("record ok");
        assert_eq!(
            sched.list()[0].last_failure,
            None,
            "a run that went through still shows the last failure"
        );
    }
}
