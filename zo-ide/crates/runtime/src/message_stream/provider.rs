//! What reading a provider's stream ends in: a [`StreamError`] or a
//! [`TurnSummary`].

use api::ProviderErrorClass;
use tokio::sync::mpsc;

/// Why reading a provider's stream stopped.
#[derive(Debug, thiserror::Error)]
pub enum StreamError {
    /// The render-block channel was closed before the parser
    /// finished emitting. Typically means the TUI dropped.
    #[error("render block channel closed")]
    ChannelClosed,

    /// The upstream provider returned a transport-level failure.
    #[error("transport error: {0}")]
    Transport(String),

    /// The upstream provider returned a transport-level failure with
    /// structured provider semantics preserved from `api::ApiError`.
    #[error("transport error: {message}")]
    ClassifiedTransport {
        message: String,
        provider_error_class: ProviderErrorClass,
    },
}

impl StreamError {
    #[must_use]
    pub fn classified_transport(
        message: impl Into<String>,
        provider_error_class: ProviderErrorClass,
    ) -> Self {
        Self::ClassifiedTransport {
            message: message.into(),
            provider_error_class,
        }
    }

    #[must_use]
    pub fn provider_error_class(&self) -> Option<ProviderErrorClass> {
        match self {
            Self::ClassifiedTransport {
                provider_error_class,
                ..
            } => Some(*provider_error_class),
            Self::ChannelClosed | Self::Transport(_) => None,
        }
    }

    #[must_use]
    pub fn transport_message(&self) -> Option<&str> {
        match self {
            Self::Transport(message) | Self::ClassifiedTransport { message, .. } => Some(message),
            Self::ChannelClosed => None,
        }
    }
}

impl<T> From<mpsc::error::SendError<T>> for StreamError {
    fn from(_: mpsc::error::SendError<T>) -> Self {
        Self::ChannelClosed
    }
}

/// Neutral per-turn summary emitted when a stream completes.
#[derive(Debug, Clone, Default)]
pub struct TurnSummary {
    /// Provider-declared stop reason (e.g. `"end_turn"`, `"tool_use"`).
    pub stop_reason: Option<String>,
    /// The category a `refusal` stop's details named (t-6747).
    pub refusal_category: Option<String>,
    /// Tokens consumed on input.
    pub input_tokens: u32,
    /// Tokens consumed on output.
    pub output_tokens: u32,
}
