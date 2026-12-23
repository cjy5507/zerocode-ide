//! Which door a model change came through.

/// Which door a model change came through: the roads that change the model on
/// the wire without passing the router. The runtime names one for each switch
/// it makes, and the routing seat's label reads it to say whether the turn's
/// route stood.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SwitchTrigger {
    /// The person named a model (`/model`). Their choice stands.
    Person,
    /// The main model's quota wall: the turn moved to the cross-provider
    /// fallback client.
    Quota,
    /// A safety-classifier refusal: the turn moved to the refusal fallback.
    Refusal,
    /// A provider overload shed this tier: the turn moved one rung down.
    Starvation,
    /// The model's every answer came back malformed: the turn moved to the
    /// cross-provider fallback client, for that turn.
    NoAnswer,
    /// The step effort governor moved the turn a rung on the same provider
    /// — heavier after two strong stuck steps at the effort cap, lighter
    /// after a run of routine steps on the floor
    /// (`conversation/step_effort.rs`, t-5633).
    Step,
}

impl SwitchTrigger {
    /// Every trigger, the one place the set is enumerated.
    pub const ALL: [SwitchTrigger; 6] = [
        Self::Person,
        Self::Quota,
        Self::Refusal,
        Self::Starvation,
        Self::NoAnswer,
        Self::Step,
    ];

    /// Canonical label, as the routing seat's label row spells it.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Person => "person",
            Self::Quota => "quota",
            Self::Refusal => "refusal",
            Self::Starvation => "starvation",
            Self::NoAnswer => "no-answer",
            Self::Step => "step",
        }
    }

    /// Whether the model it left could not have served: a wall, a refusal,
    /// a shed tier or an answer that never came.
    #[must_use]
    pub fn forced(self) -> bool {
        matches!(self, Self::Quota | Self::Refusal | Self::Starvation | Self::NoAnswer)
    }
}

#[cfg(test)]
mod tests {
    use super::SwitchTrigger;

    /// The doors have one vocabulary: every trigger has a label of its own,
    /// and the four the model could not have served through are the forced
    /// ones.
    #[test]
    fn switch_triggers_have_their_own_labels_and_four_are_forced() {
        let labels: std::collections::BTreeSet<&str> =
            SwitchTrigger::ALL.into_iter().map(SwitchTrigger::as_str).collect();
        assert_eq!(labels.len(), SwitchTrigger::ALL.len());
        let forced: Vec<SwitchTrigger> = SwitchTrigger::ALL.into_iter().filter(|t| t.forced()).collect();
        assert_eq!(
            forced,
            vec![
                SwitchTrigger::Quota,
                SwitchTrigger::Refusal,
                SwitchTrigger::Starvation,
                SwitchTrigger::NoAnswer
            ]
        );
        assert!(!SwitchTrigger::Person.forced());
    }
}
