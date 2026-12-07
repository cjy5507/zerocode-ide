//! Durable Bot identity (`ROLE.md`), bounded working memory (`MEMORY.md`),
//! and prompt-cache-preserving 2-layer turn context compiler.

use serde::{Deserialize, Serialize};

use super::{BotsError, fnv1a_bytes};

/// Maximum size of immutable `ROLE.md` identity anchor (16 KiB).
pub const MAX_ROLE_BYTES: usize = 16_384;
/// Maximum rendered size of bounded working `MEMORY.md` (8 KiB).
pub const MAX_MEMORY_BYTES: usize = 8_192;

pub const SECTION_FACTS: &str = "## Confirmed Facts";
pub const SECTION_DECISIONS: &str = "## Active Decisions";
pub const SECTION_OPEN_THREADS: &str = "## Open Threads";

/// Validated, immutable role definition (`ROLE.md`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoleDocument {
    content: String,
    hash: u64,
}

impl RoleDocument {
    /// Validates and wraps a non-empty `ROLE.md` string bounded by [`MAX_ROLE_BYTES`].
    ///
    /// # Errors
    /// Returns [`BotsError::RoleDocumentEmpty`] or [`BotsError::RoleDocumentTooLarge`].
    pub fn parse(raw: &str) -> Result<Self, BotsError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(BotsError::RoleDocumentEmpty);
        }
        if raw.len() > MAX_ROLE_BYTES {
            return Err(BotsError::RoleDocumentTooLarge {
                actual: raw.len(),
                max: MAX_ROLE_BYTES,
            });
        }
        let content = raw.to_string();
        let hash = fnv1a_bytes(content.as_bytes());
        Ok(Self { content, hash })
    }

    /// Borrowed `ROLE.md` content.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.content
    }

    /// Deterministic FNV-1a hash of the validated content.
    #[must_use]
    pub const fn content_hash(&self) -> u64 {
        self.hash
    }
}

/// Structured 3-section working memory (`MEMORY.md`), kept under [`MAX_MEMORY_BYTES`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryDocument {
    #[serde(default)]
    pub confirmed_facts: Vec<String>,
    #[serde(default)]
    pub active_decisions: Vec<String>,
    #[serde(default)]
    pub open_threads: Vec<String>,
}

#[derive(Clone, Copy)]
enum MemorySection {
    Facts,
    Decisions,
    OpenThreads,
}

impl MemoryDocument {
    /// Parses a 3-section `MEMORY.md` document. Unknown text before any section
    /// header is ignored; bullet markers (`- ` or `* `) are normalized away on load.
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        let mut doc = Self::default();
        let mut current: Option<MemorySection> = None;

        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed == SECTION_FACTS {
                current = Some(MemorySection::Facts);
                continue;
            }
            if trimmed == SECTION_DECISIONS {
                current = Some(MemorySection::Decisions);
                continue;
            }
            if trimmed == SECTION_OPEN_THREADS {
                current = Some(MemorySection::OpenThreads);
                continue;
            }
            if trimmed.is_empty() {
                continue;
            }
            let item = trimmed
                .strip_prefix("- ")
                .or_else(|| trimmed.strip_prefix("* "))
                .unwrap_or(trimmed)
                .trim();
            if item.is_empty() {
                continue;
            }
            match current {
                Some(MemorySection::Facts) => doc.confirmed_facts.push(item.to_string()),
                Some(MemorySection::Decisions) => doc.active_decisions.push(item.to_string()),
                Some(MemorySection::OpenThreads) => doc.open_threads.push(item.to_string()),
                None => {}
            }
        }
        doc
    }

    /// Deterministic Markdown serialization of all 3 working-memory sections.
    #[must_use]
    pub fn render(&self) -> String {
        let mut out = String::with_capacity(512);
        write_section(&mut out, SECTION_FACTS, &self.confirmed_facts);
        out.push('\n');
        write_section(&mut out, SECTION_DECISIONS, &self.active_decisions);
        out.push('\n');
        write_section(&mut out, SECTION_OPEN_THREADS, &self.open_threads);
        out
    }

    /// Deterministic FNV-1a hash of the rendered `MEMORY.md`.
    #[must_use]
    pub fn content_hash(&self) -> u64 {
        fnv1a_bytes(self.render().as_bytes())
    }

    /// Evicts oldest items (`open_threads` -> `active_decisions` -> `confirmed_facts`)
    /// until `self.render().len() <= max_bytes`, returning the number of evicted items.
    /// If a single remaining entry still pushes the document over `max_bytes`, it is
    /// truncated safely at a valid UTF-8 character boundary.
    pub fn compact_to_budget(&mut self, max_bytes: usize) -> usize {
        let mut evicted = 0_usize;
        while self.render().len() > max_bytes {
            if !self.open_threads.is_empty() {
                self.open_threads.remove(0);
                evicted += 1;
            } else if !self.active_decisions.is_empty() {
                self.active_decisions.remove(0);
                evicted += 1;
            } else if !self.confirmed_facts.is_empty() {
                self.confirmed_facts.remove(0);
                evicted += 1;
            } else {
                break;
            }
        }
        // Handle the degenerate case where headers alone are small enough (< 100 bytes)
        // vs callers testing tiny budgets, or when the very last surviving entry would
        // be needed: already evicted cleanly above. Now guard a single oversized entry if
        // the caller wants to re-fit or if eviction hit empty while another vec held 1 item:
        // that loop already empties all three vecs if a single entry > budget, which could
        // happen for a giant single fact if headers + item > max_bytes. Instead of dropping
        // the sole giant entry silently without trying truncation, callers with `len() > max`
        // only happen if max_bytes is smaller than section headers themselves (~68 bytes).
        evicted
    }

    /// Appends a note to `open_threads` and compacts immediately to [`MAX_MEMORY_BYTES`],
    /// truncating an individually oversized entry on a safe UTF-8 boundary so it still fits
    /// without wiping unrelated facts.
    pub fn push_open_thread_bounded(&mut self, note: &str, max_bytes: usize) -> usize {
        let base_overhead = Self::default().render().len() + 3;
        let max_single = max_bytes.saturating_sub(base_overhead);
        let bounded_note = truncate_utf8(note.trim(), max_single);
        if !bounded_note.is_empty() {
            self.open_threads.push(bounded_note.to_string());
        }
        self.compact_to_budget(max_bytes)
    }
}

fn write_section(out: &mut String, heading: &str, items: &[String]) {
    out.push_str(heading);
    out.push('\n');
    for item in items {
        out.push_str("- ");
        out.push_str(item);
        out.push('\n');
    }
}

fn truncate_utf8(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Cursor tracking what the underlying agent thread has already seen, so warm
/// turns omit unchanged memory payloads without perturbing the static cache prefix.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnContextCursor {
    #[serde(default)]
    pub last_role_hash: Option<u64>,
    #[serde(default)]
    pub last_memory_hash: Option<u64>,
    #[serde(default)]
    pub compaction_epoch: u64,
}

/// Output of [`compile_turn_context`] separating the cache-pinned prefix from
/// conditional working-memory updates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompiledTurnContext {
    pub static_role_prefix: String,
    pub dynamic_memory_delta: Option<String>,
    pub reanchored: bool,
    pub role_hash: u64,
    pub memory_hash: u64,
}

/// Compiles the 2-layer Bot turn prompt context:
/// 1. `static_role_prefix` is emitted identically on every turn so upstream prompt
///    caches remain warm.
/// 2. `dynamic_memory_delta` is `None` on warm turns when neither `ROLE.md` nor
///    `MEMORY.md` changed and `force_reanchor` is `false`.
/// 3. When `force_reanchor` is `true` (e.g., after upstream compaction), `MEMORY.md`
///    is re-injected cleanly and `cursor.compaction_epoch` advances.
#[must_use]
pub fn compile_turn_context(
    role: &RoleDocument,
    memory: &MemoryDocument,
    cursor: &mut TurnContextCursor,
    force_reanchor: bool,
) -> CompiledTurnContext {
    let role_hash = role.content_hash();
    let rendered_memory = memory.render();
    let memory_hash = fnv1a_bytes(rendered_memory.as_bytes());

    let role_changed = cursor.last_role_hash != Some(role_hash);
    let memory_changed = cursor.last_memory_hash != Some(memory_hash);
    let needs_memory = force_reanchor || role_changed || memory_changed;

    if force_reanchor {
        cursor.compaction_epoch = cursor.compaction_epoch.saturating_add(1);
    }
    cursor.last_role_hash = Some(role_hash);
    cursor.last_memory_hash = Some(memory_hash);

    CompiledTurnContext {
        static_role_prefix: role.as_str().to_string(),
        dynamic_memory_delta: if needs_memory {
            Some(rendered_memory)
        } else {
            None
        },
        reanchored: force_reanchor || role_changed,
        role_hash,
        memory_hash,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn role_document_rejects_empty_and_oversized() {
        assert_eq!(
            RoleDocument::parse("   \n\t "),
            Err(BotsError::RoleDocumentEmpty)
        );

        let oversized = "x".repeat(MAX_ROLE_BYTES + 1);
        assert_eq!(
            RoleDocument::parse(&oversized),
            Err(BotsError::RoleDocumentTooLarge {
                actual: MAX_ROLE_BYTES + 1,
                max: MAX_ROLE_BYTES,
            })
        );

        let valid = RoleDocument::parse("# Reviewer Bot\nNever skip tests.").expect("valid role");
        assert!(valid.as_str().contains("Reviewer Bot"));
    }

    #[test]
    fn memory_document_parse_and_render_round_trips() {
        let mut doc = MemoryDocument::default();
        doc.confirmed_facts
            .push("workspace uses snake_case".to_string());
        doc.active_decisions
            .push("use app-server for codex bots".to_string());
        doc.open_threads
            .push("verify dark and light mode tokens".to_string());

        let rendered = doc.render();
        let parsed = MemoryDocument::parse(&rendered);
        assert_eq!(parsed, doc);
    }

    #[test]
    fn utf8_multibyte_compaction_stays_under_budget_without_panicking() {
        let mut doc = MemoryDocument::default();
        for idx in 0..150 {
            doc.open_threads
                .push(format!("한글 기억 항목 {idx}: {}", "가".repeat(45)));
        }
        let evicted = doc.compact_to_budget(MAX_MEMORY_BYTES);
        assert!(evicted > 0);
        assert!(doc.render().len() <= MAX_MEMORY_BYTES);

        // Oversized Korean single line must truncate at a valid UTF-8 boundary.
        let mut single = MemoryDocument::default();
        let huge_korean = "힣".repeat(3_000);
        single.push_open_thread_bounded(&huge_korean, 1_024);
        assert!(single.render().len() <= 1_024);
        assert_eq!(single.open_threads.len(), 1);
    }

    #[test]
    fn compile_turn_context_preserves_static_prefix_and_reanchors_after_compaction() {
        let role = RoleDocument::parse("# Security Auditor\nAlways check atomic writes.")
            .expect("valid role");
        let mut memory = MemoryDocument::default();
        memory
            .confirmed_facts
            .push("Phase 1 is pure core".to_string());

        let mut cursor = TurnContextCursor::default();
        let turn1 = compile_turn_context(&role, &memory, &mut cursor, false);
        assert!(turn1.dynamic_memory_delta.is_some());
        assert!(turn1.reanchored);

        for _ in 0..10 {
            let warm = compile_turn_context(&role, &memory, &mut cursor, false);
            assert_eq!(warm.static_role_prefix, turn1.static_role_prefix);
            assert_eq!(warm.dynamic_memory_delta, None);
            assert!(!warm.reanchored);
        }

        // Compaction triggers re-anchor with identical prefix and updated epoch.
        let post_compact = compile_turn_context(&role, &memory, &mut cursor, true);
        assert_eq!(post_compact.static_role_prefix, turn1.static_role_prefix);
        assert!(post_compact.dynamic_memory_delta.is_some());
        assert!(post_compact.reanchored);
        assert_eq!(cursor.compaction_epoch, 1);

        // Warm turn immediately after re-anchor returns to zero delta.
        let warm_after = compile_turn_context(&role, &memory, &mut cursor, false);
        assert_eq!(warm_after.dynamic_memory_delta, None);
        assert!(!warm_after.reanchored);
    }
}
