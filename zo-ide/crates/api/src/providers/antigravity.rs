//! A native agent, never a bearer-backed model client. The IDE switches agy's
//! native login slot. Every command starts afresh and agy reads that slot itself.

use std::path::PathBuf;
use std::process::Command;

use zerocode_core::agy_wire::{self, Failure, AGENT};
use zerocode_core::capabilities::{agent_capabilities, AuthProbeKind};

use crate::managed_account::{self, external_credentials_disabled, ManagedProvider};
use crate::ApiError;

/// The native harness owns both its login and its tool loop. It has no
/// message-completion interface for smart routing, retries or helper models.
#[derive(Debug, Clone)]
pub struct Antigravity {
    executable: PathBuf,
}

impl Antigravity {
    /// A local readiness check only. No process is started during provider
    /// detection, and no token file is opened even for a standalone login.
    #[must_use]
    pub fn configured() -> bool {
        if external_credentials_disabled() {
            return false;
        }
        if managed_account::antigravity_account().is_some()
            || managed_account::label(ManagedProvider::Google).is_some()
        {
            return true;
        }
        let Some(home) = dirs::home_dir() else {
            return false;
        };
        agent_capabilities(AGENT.slug())
            .and_then(|caps| caps.auth_probe)
            .and_then(|probe| probe.probes.iter().find_map(AuthProbeKind::sign_in_log))
            .is_some_and(|log| matches!(log.last_sign_in(&home), Ok(Some(true))))
    }

    pub fn resolve() -> Result<Self, ApiError> {
        if external_credentials_disabled() {
            return Err(ApiError::missing_auth_route_credentials(
                "Google",
                crate::AuthRoute::OAuth.as_str(),
            ));
        }
        let executable = zerocode_core::agy_wire::resolve_binary(
            std::env::var_os("PATH").as_deref(), dirs::home_dir().as_deref(),
        ).ok_or_else(|| ApiError::Auth(format!(
            "Antigravity requires the official {} CLI. Install it and sign in from ZeroCode Settings → Antigravity.",
            AGENT.command()
        )))?;
        Ok(Self { executable })
    }

    /// The command is never a shell string. Neither a saved zo credential
    /// nor an inherited API key can change the selected subscription.
    #[must_use]
    pub fn command(&self) -> Command {
        let mut command = Command::new(&self.executable);
        agy_wire::use_native_login(&mut command);
        command
    }

    #[must_use]
    pub fn model_source() -> String {
        agy_wire::model_source()
    }

    pub fn models(&self) -> Result<Vec<(String, String)>, String> {
        agy_wire::list_models(&self.executable).map_err(Self::failure_message)
    }

    #[must_use]
    pub fn failure(detail: &str) -> String {
        Self::failure_message(Failure::classify(detail))
    }

    #[must_use]
    pub fn failure_message(failure: Failure) -> String {
        match failure {
            Failure::Restricted => "Antigravity access restricted by Google (TOS_VIOLATION). Request a review through Google. No retry or account switch was attempted.".into(),
            Failure::SignIn => format!("Antigravity requires sign-in. {}", crate::sign_in::GEMINI.road),
            Failure::TimedOut => "Antigravity timed out.".into(),
            Failure::Unavailable => format!("Antigravity could not complete the request. Check the selected account and model in {}.", AGENT.command()),
        }
    }

    pub(crate) fn requires_native_turn() -> ApiError {
        ApiError::unsupported_auth_route(
            "Antigravity (use a Gemini API key for model-only requests)",
            "model-only",
        )
    }
}
