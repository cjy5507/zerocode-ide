//! Provider events → [`crate::message_stream::RenderBlock`].
//!
//! Every provider's stream reaches this module as Anthropic wire types
//! (`StreamEvent`, `ContentBlockDelta`, …), and only this module names them.
//! Everything it exposes upwards is provider-neutral.
//!
//! * [`source`] — where the events come from: the live HTTP stream, or a list.
//! * [`parser`] — stateful event → block translator.
//! * [`tools`] — pure, structured tool formatters (R4).

pub mod parser;
pub mod source;
pub mod tools;
