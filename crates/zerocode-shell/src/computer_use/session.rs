//! What every platform's provider session promises the window.

use serde_json::Value;

use super::ComputerUseError;

/// A refusal, sorted by what the window should do with the session.
#[derive(Debug)]
pub(super) enum SessionFailure {
    /// The road to the provider broke — a closed socket, a dead thread, a
    /// reply that no longer lines up with its request. The session is
    /// discarded; the next call starts a new one.
    Transport(ComputerUseError),
    /// The provider answered and said no. The session, and the snapshot
    /// cache inside it, are kept.
    Provider(ComputerUseError),
}

impl SessionFailure {
    #[cfg(test)]
    pub(super) fn into_error(self) -> ComputerUseError {
        match self {
            Self::Transport(error) | Self::Provider(error) => error,
        }
    }
}

/// One provider session: started lazily by the first request, ended when the
/// window drops it. Requests run at once where the platform can: a slow app must
/// hold up only the requests that name it, so `request` takes a shared reference.
pub(super) trait ProviderSession: Sized + Send + Sync {
    fn start() -> Result<Self, ComputerUseError>;
    fn request(&self, method: &str, params: Value) -> Result<Value, SessionFailure>;
    fn supports_background(&self) -> bool {
        false
    }
    fn supports_guarded_key_delivery(&self) -> bool {
        false
    }
    /// The helper process, when the platform runs one the window can signal.
    fn helper_pid(&self) -> Option<i32> {
        None
    }
    /// The permission states this running helper observed at startup handshake,
    /// when reported by the platform helper.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    fn granted_at_start(
        &self,
    ) -> Option<
        &[(
            zerocode_core::computer_use::ComputerPermissionId,
            zerocode_core::computer_use::ComputerPermissionStatus,
        )],
    > {
        None
    }
    /// Send the helper away now, where the platform runs one: asked by the
    /// window when it discards this session, while requests may still hold it.
    fn dismiss(&self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_keeps_its_words_whichever_way_it_is_sorted() {
        let error = ComputerUseError::new("accessibility_error", "closed");
        assert_eq!(SessionFailure::Transport(error.clone()).into_error(), error);
        assert_eq!(SessionFailure::Provider(error.clone()).into_error(), error);
    }
}
