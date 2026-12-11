//! Pure policy for switching live agent accounts without restarting the IDE.

use serde::{Deserialize, Serialize};

use crate::AgentKind;

/// Provider whose authentication can change while panes or wire sessions run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LiveProvider {
    Anthropic,
    OpenAi,
    Google,
}

impl LiveProvider {
    /// Catalog agent kind for CLI targets backed directly by this provider.
    #[must_use]
    pub const fn cli_agent(self) -> Option<AgentKind> {
        match self {
            Self::Anthropic => Some(AgentKind::Claude),
            Self::OpenAi => Some(AgentKind::Codex),
            Self::Google => None,
        }
    }
}

/// Kind of live surface evaluated for a provider account switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LiveTargetKind {
    InteractiveCliPane { agent: AgentKind },
    WireSession { agent: AgentKind },
}

/// Observed runtime safety flags for a live CLI pane or wire session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LivePaneSafety {
    pub at_rest: bool,
    pub output_quiet: bool,
    pub input_line_empty: bool,
    pub has_session_id: bool,
    pub background_work: bool,
}

/// Action to take for one live target when an account switch occurs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LiveSwitchDecision {
    ResumeInPlaceNow,
    QueueUntilTurnEnd,
    AlreadyOnTarget,
    Skip { reason: &'static str },
}

/// Decide how a live target should respond to a provider account switch.
#[must_use]
pub fn decide_live_switch(
    target: &LiveTargetKind,
    current_account: Option<&str>,
    desired_account: Option<&str>,
    safety: LivePaneSafety,
) -> LiveSwitchDecision {
    if current_account == desired_account {
        return LiveSwitchDecision::AlreadyOnTarget;
    }
    match target {
        LiveTargetKind::InteractiveCliPane { .. } | LiveTargetKind::WireSession { .. } => {
            if !safety.has_session_id {
                return LiveSwitchDecision::Skip {
                    reason: "no-session-id",
                };
            }
            if safety.at_rest
                && safety.output_quiet
                && safety.input_line_empty
                && !safety.background_work
            {
                LiveSwitchDecision::ResumeInPlaceNow
            } else {
                LiveSwitchDecision::QueueUntilTurnEnd
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn safe() -> LivePaneSafety {
        LivePaneSafety {
            at_rest: true,
            output_quiet: true,
            input_line_empty: true,
            has_session_id: true,
            background_work: false,
        }
    }

    #[test]
    fn already_on_target_covers_managed_and_system_default() {
        let cli = LiveTargetKind::InteractiveCliPane {
            agent: AgentKind::Claude,
        };
        assert_eq!(
            decide_live_switch(&cli, Some("acct-1"), Some("acct-1"), safe()),
            LiveSwitchDecision::AlreadyOnTarget
        );
        assert_eq!(
            decide_live_switch(&cli, None, None, safe()),
            LiveSwitchDecision::AlreadyOnTarget
        );
    }

    #[test]
    fn missing_session_id_skips_instead_of_losing_conversation() {
        let mut safety = safe();
        safety.has_session_id = false;
        for target in [
            LiveTargetKind::InteractiveCliPane {
                agent: AgentKind::Claude,
            },
            LiveTargetKind::InteractiveCliPane {
                agent: AgentKind::Codex,
            },
            LiveTargetKind::WireSession {
                agent: AgentKind::Claude,
            },
        ] {
            assert_eq!(
                decide_live_switch(&target, Some("a"), Some("b"), safety),
                LiveSwitchDecision::Skip {
                    reason: "no-session-id"
                }
            );
        }
    }

    #[test]
    fn safe_target_resumes_in_place_including_switch_to_system_default() {
        for target in [
            LiveTargetKind::InteractiveCliPane {
                agent: AgentKind::Claude,
            },
            LiveTargetKind::InteractiveCliPane {
                agent: AgentKind::Codex,
            },
            LiveTargetKind::WireSession {
                agent: AgentKind::Claude,
            },
        ] {
            assert_eq!(
                decide_live_switch(&target, Some("acct-a"), Some("acct-b"), safe()),
                LiveSwitchDecision::ResumeInPlaceNow
            );
            assert_eq!(
                decide_live_switch(&target, Some("acct-a"), None, safe()),
                LiveSwitchDecision::ResumeInPlaceNow
            );
            assert_eq!(
                decide_live_switch(&target, None, Some("acct-b"), safe()),
                LiveSwitchDecision::ResumeInPlaceNow
            );
        }
    }

    #[test]
    fn unsafe_targets_defer_until_turn_end() {
        let target = LiveTargetKind::InteractiveCliPane {
            agent: AgentKind::Codex,
        };

        let mut mid_turn = safe();
        mid_turn.at_rest = false;
        assert_eq!(
            decide_live_switch(&target, Some("a"), Some("b"), mid_turn),
            LiveSwitchDecision::QueueUntilTurnEnd
        );

        let mut noisy = safe();
        noisy.output_quiet = false;
        assert_eq!(
            decide_live_switch(&target, Some("a"), Some("b"), noisy),
            LiveSwitchDecision::QueueUntilTurnEnd
        );

        let mut dirty_input = safe();
        dirty_input.input_line_empty = false;
        assert_eq!(
            decide_live_switch(&target, Some("a"), Some("b"), dirty_input),
            LiveSwitchDecision::QueueUntilTurnEnd
        );

        let mut background = safe();
        background.background_work = true;
        assert_eq!(
            decide_live_switch(&target, Some("a"), Some("b"), background),
            LiveSwitchDecision::QueueUntilTurnEnd
        );
    }

    #[test]
    fn provider_cli_agent_maps_known_providers() {
        assert_eq!(LiveProvider::Anthropic.cli_agent(), Some(AgentKind::Claude));
        assert_eq!(LiveProvider::OpenAi.cli_agent(), Some(AgentKind::Codex));
        assert_eq!(LiveProvider::Google.cli_agent(), None);
    }
}
