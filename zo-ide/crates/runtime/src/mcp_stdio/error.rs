//! Error surface for the MCP stdio server manager.
//!
//! [`McpServerManagerError`] is the single thiserror-free enum returned
//! by every fallible operation in this module. It carries enough context
//! (server name, RPC method, optional source) to produce a
//! human-readable [`Display`] message.

use std::io;

use super::types::JsonRpcError;

#[derive(Debug)]
pub enum McpServerManagerError {
    Io(io::Error),
    Transport {
        server_name: String,
        method: &'static str,
        source: io::Error,
    },
    JsonRpc {
        server_name: String,
        method: &'static str,
        error: Box<JsonRpcError>,
    },
    InvalidResponse {
        server_name: String,
        method: &'static str,
        details: String,
    },
    Timeout {
        server_name: String,
        method: &'static str,
        timeout_ms: u64,
    },
    /// A `tools/call` that failed after its request may have reached the
    /// server (`cause` is the timeout or transport failure). A tool call need
    /// not be idempotent, so the manager does not send it again;
    /// `server_reset` says whether it reset the server so the next call
    /// starts it fresh, or left a live one running; `reset_error` is why a
    /// reset that was tried failed.
    ToolCallNotResent {
        cause: Box<McpServerManagerError>,
        server_reset: bool,
        reset_error: Option<Box<McpServerManagerError>>,
    },
    DuplicateToolRoute {
        qualified_name: String,
        existing_server: String,
        existing_raw_name: String,
        new_server: String,
        new_raw_name: String,
    },
    UnknownTool {
        qualified_name: String,
    },
    /// The server offers this tool, but not as the session listed it: its
    /// description, input shape or annotations changed since the listing the
    /// session opened on. The call was not sent — its arguments were written
    /// for the tool as remembered, and it passed the permission that tool
    /// asked for. The session holds the tool as it is now, so the same call
    /// made again is checked against that.
    ToolChanged {
        qualified_name: String,
    },
    UnknownServer {
        server_name: String,
    },
}

impl std::fmt::Display for McpServerManagerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(f, "{error}"),
            Self::Transport {
                server_name,
                method,
                source,
            } => write!(
                f,
                "MCP server `{server_name}` transport failed during {method}: {source}"
            ),
            Self::JsonRpc {
                server_name,
                method,
                error,
            } => write!(
                f,
                "MCP server `{server_name}` returned JSON-RPC error for {method}: {} ({})",
                error.message, error.code
            ),
            Self::InvalidResponse {
                server_name,
                method,
                details,
            } => write!(
                f,
                "MCP server `{server_name}` returned invalid response for {method}: {details}"
            ),
            Self::Timeout {
                server_name,
                method,
                timeout_ms,
            } => write!(
                f,
                "MCP server `{server_name}` timed out after {timeout_ms} ms while handling {method}"
            ),
            Self::ToolCallNotResent {
                cause,
                server_reset,
                reset_error,
            } => {
                write!(
                    f,
                    "{cause}; the call was not sent again because the tool may already have run; "
                )?;
                match (server_reset, reset_error) {
                    (_, Some(reset_error)) => {
                        write!(f, "resetting the server failed: {reset_error}")
                    }
                    (true, None) => {
                        write!(f, "the server was reset and starts again on the next call")
                    }
                    (false, None) => write!(f, "the server was left running"),
                }
            }
            Self::DuplicateToolRoute {
                qualified_name,
                existing_server,
                existing_raw_name,
                new_server,
                new_raw_name,
            } => write!(
                f,
                "duplicate MCP tool route `{qualified_name}` advertised by `{existing_server}`/`{existing_raw_name}` and `{new_server}`/`{new_raw_name}`"
            ),
            Self::UnknownTool { qualified_name } => {
                write!(f, "unknown MCP tool `{qualified_name}`")
            }
            Self::ToolChanged { qualified_name } => write!(
                f,
                "MCP tool `{qualified_name}` changed on its server since this session listed it, so the call was not sent; the tool is listed as it is now — call it again"
            ),
            Self::UnknownServer { server_name } => write!(f, "unknown MCP server `{server_name}`"),
        }
    }
}

impl std::error::Error for McpServerManagerError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Transport { source, .. } => Some(source),
            Self::ToolCallNotResent { cause, .. } => Some(cause.as_ref()),
            Self::JsonRpc { .. }
            | Self::InvalidResponse { .. }
            | Self::Timeout { .. }
            | Self::DuplicateToolRoute { .. }
            | Self::UnknownTool { .. }
            | Self::ToolChanged { .. }
            | Self::UnknownServer { .. } => None,
        }
    }
}

impl From<io::Error> for McpServerManagerError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}
