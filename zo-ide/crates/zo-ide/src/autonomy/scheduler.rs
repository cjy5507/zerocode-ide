//! What starts the next unattended turn, and the clock it is read by.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Trigger {
    Immediate,
    Every { seconds: u64 },
    Count { left: u32 },
    Watch { glob: String, last_seen: Option<u64> },
    Until { cmd: String },
    ModelWakeup { at_unix_ms: u64 },
    ProviderReset { at_unix_ms: u64 },
    Backoff { n: usize },
}

#[must_use]
pub fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| {
            u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
        })
}
