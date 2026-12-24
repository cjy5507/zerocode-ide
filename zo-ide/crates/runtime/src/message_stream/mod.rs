//! Provider-agnostic message stream layer.
//!
//! This module is the Phase-3 boundary between `runtime::conversation`
//! (which drives turns) and the future `tui::app` (which renders them).
//! Its only currency across that boundary is [`RenderBlock`] — see
//! `code-rules.md` R1.
//!
//! ## Layout
//!
//! * [`types`] — provider-neutral [`RenderBlock`] + supporting types.
//! * [`provider`] — [`StreamError`] and [`TurnSummary`], what reading a
//!   stream ends in.
//! * [`anthropic`] — the parser of the events every provider's stream is
//!   turned into by the `api` crate. No wire format leaks upward.

pub mod anthropic;
pub mod provider;
pub mod questions;
pub mod types;

pub use provider::{StreamError, TurnSummary};
pub use questions::{AskedQuestion, QuestionMove, QuestionRound, QuestionStep};
pub use types::{
    AgentResultStatus, BashResult, BlockId, BlockIdGen, DiffHunk, DiffLine,
    DiffLineKind, DiffView, NotificationRoad, PermissionChoice, PermissionDecision,
    PermissionPrompt, QuestionOption, RenderBlock, SystemLevel, TodoResultItem, TodoResultStatus, ToolCallId, ToolCallStatus,
    ToolPresentation, ToolPreview, ToolResultBody, UserQuestionPrompt, WireModel,
    WireModelSource,
};
