//! A read-only terminal screen in a Rust (GPUI) window, fed by the shell over
//! a line protocol (`crates/zerocode-shell/src/native_screen.rs`). Stage 2,
//! handover B (reports/native-terminal-171/STAGE2-DESIGN.md §5): the screen
//! drawn from the shell's frames, only the rows a frame changed painted
//! again, in the colours the page paints.

pub mod channel;
pub mod fonts;
pub mod legibility;
pub mod model;
pub mod paint;
pub mod policy;
pub mod protocol;
pub mod session;
pub mod theme;
pub mod view;
