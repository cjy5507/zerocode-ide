//! Durable Bot identity (`ROLE.md`), bounded working memory (`MEMORY.md`),
//! and prompt-cache-preserving 2-layer turn context compiler.

use std::collections::HashSet;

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

    /// Exact rendered byte length without allocating an intermediate `String`.
    #[must_use]
    pub fn rendered_len(&self) -> usize {
        let headers =
            SECTION_FACTS.len() + SECTION_DECISIONS.len() + SECTION_OPEN_THREADS.len() + 5; // three trailing '\n' + two blank line separators
        let items: usize = self
            .confirmed_facts
            .iter()
            .chain(&self.active_decisions)
            .chain(&self.open_threads)
            .map(|item| item.len() + 3) // "- " + item + "\n"
            .sum();
        headers + items
    }

    /// Evicts oldest items (`open_threads` -> `active_decisions` -> `confirmed_facts`)
    /// in O(N) time until `self.rendered_len() <= max_bytes`, returning the count removed.
    /// If a sole remaining entry exceeds `max_bytes` while section headers fit, it is
    /// truncated safely at a valid UTF-8 character boundary instead of being dropped.
    pub fn compact_to_budget(&mut self, max_bytes: usize) -> usize {
        let mut total = self.rendered_len();
        if total <= max_bytes {
            return 0;
        }

        let headers_len =
            SECTION_FACTS.len() + SECTION_DECISIONS.len() + SECTION_OPEN_THREADS.len() + 5;
        let total_items =
            self.open_threads.len() + self.active_decisions.len() + self.confirmed_facts.len();

        let mut evicted = 0_usize;
        let mut keep_evicting = |vec: &mut Vec<String>| {
            let mut drop_n = 0_usize;
            while drop_n < vec.len() && total > max_bytes {
                let remaining_total = total_items.saturating_sub(evicted);
                // Preserve a sole surviving item for UTF-8 truncation when headers themselves fit.
                if remaining_total <= 1 && headers_len + 3 < max_bytes {
                    break;
                }
                total = total.saturating_sub(vec[drop_n].len() + 3);
                drop_n += 1;
                evicted += 1;
            }
            if drop_n > 0 {
                vec.drain(..drop_n);
            }
        };

        keep_evicting(&mut self.open_threads);
        keep_evicting(&mut self.active_decisions);
        keep_evicting(&mut self.confirmed_facts);

        if total > max_bytes && headers_len + 3 < max_bytes {
            let allow_item_bytes = max_bytes.saturating_sub(headers_len + 3);
            for vec in [
                &mut self.open_threads,
                &mut self.active_decisions,
                &mut self.confirmed_facts,
            ] {
                if let Some(only) = vec.first_mut() {
                    let trimmed = truncate_utf8(only, allow_item_bytes).to_string();
                    *only = trimmed;
                    break;
                }
            }
        }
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

    /// Appends `items` into the matching memory section, deduplicating case-insensitively
    /// (after trimming) against existing entries and within `items`, compacts to `max_bytes`,
    /// and returns the count of newly inserted items (`0` if all were already present).
    pub fn append_proposal_dedup(
        &mut self,
        heading: &str,
        items: &[String],
        max_bytes: usize,
    ) -> usize {
        let heading_trimmed = heading.trim();
        let heading_lower = heading_trimmed.to_ascii_lowercase();
        let target = if heading_trimmed == SECTION_OPEN_THREADS
            || heading_lower.contains("next")
            || heading_lower.contains("thread")
        {
            &mut self.open_threads
        } else if heading_trimmed == SECTION_FACTS || heading_lower.contains("fact") {
            &mut self.confirmed_facts
        } else {
            &mut self.active_decisions
        };

        let mut seen: HashSet<String> = target
            .iter()
            .map(|existing| existing.trim().to_ascii_lowercase())
            .collect();
        let mut added = 0_usize;
        for item in items {
            let trimmed = item.trim();
            if trimmed.is_empty() {
                continue;
            }
            let key = trimmed.to_ascii_lowercase();
            if seen.insert(key) {
                target.push(trimmed.to_string());
                added += 1;
            }
        }
        self.compact_to_budget(max_bytes);
        added
    }
}

/// Candidate working-memory update extracted from a discussion conclusion or delegation result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryProposal {
    pub heading: String,
    pub items: Vec<String>,
}

const MAX_PROPOSAL_ITEMS: usize = 6;
const MAX_PROPOSAL_ITEM_CHARS: usize = 240;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProposalSection {
    Conclusion,
    Next,
    Other,
}

fn strip_list_prefix(line: &str) -> &str {
    let trimmed = line.trim();
    if let Some(rest) = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
        .or_else(|| trimmed.strip_prefix("• "))
    {
        return rest.trim();
    }
    let digits = trimmed.chars().take_while(char::is_ascii_digit).count();
    if digits > 0
        && let Some(after_digits) = trimmed.get(digits..)
        && let Some(after_punct) = after_digits
            .strip_prefix(". ")
            .or_else(|| after_digits.strip_prefix(") "))
    {
        return after_punct.trim();
    }
    trimmed
}

fn is_placeholder_item(item: &str) -> bool {
    let normalized = item
        .trim()
        .trim_end_matches('.')
        .trim()
        .to_ascii_lowercase();
    matches!(
        normalized.as_str(),
        "" | "-" | "—" | "--" | "none" | "없음" | "n/a"
    )
}

fn cap_proposal_item(item: &str) -> String {
    let trimmed = item.trim();
    if trimmed.chars().count() <= MAX_PROPOSAL_ITEM_CHARS {
        return trimmed.to_string();
    }
    let mut out: String = trimmed.chars().take(MAX_PROPOSAL_ITEM_CHARS - 1).collect();
    out = out.trim_end().to_string();
    out.push('…');
    out
}

fn parse_proposal_header(line: &str) -> Option<(ProposalSection, &str)> {
    let stripped = line.trim_start_matches(|c: char| {
        matches!(c, '#' | '*' | '_' | '-' | '>' | '`') || c.is_whitespace()
    });
    let (raw_label, raw_rest) = stripped.split_once([':', '：'])?;
    let label = raw_label.trim_matches(|c: char| matches!(c, '*' | '_' | '`') || c.is_whitespace());
    if label.is_empty() {
        return None;
    }
    let rest = raw_rest.trim_start_matches(|c: char| matches!(c, '*' | '_') || c.is_whitespace());
    let section =
        if label.eq_ignore_ascii_case("conclusion") || label.eq_ignore_ascii_case("result") {
            ProposalSection::Conclusion
        } else if label.eq_ignore_ascii_case("next") {
            ProposalSection::Next
        } else if label
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b == b'_' || b == b' ')
        {
            ProposalSection::Other
        } else {
            return None;
        };
    Some((section, rest.trim()))
}

/// Deterministically parses labelled `CONCLUSION:` / `RESULT:` and `NEXT:` sections
/// from a reply, stripping placeholder items and capping to 6 concise entries.
#[must_use]
pub fn extract_memory_proposal(text: &str) -> Option<MemoryProposal> {
    let mut items: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut current: Option<ProposalSection> = None;
    let mut push_item = |raw: &str| {
        if items.len() >= MAX_PROPOSAL_ITEMS {
            return;
        }
        let cleaned = strip_list_prefix(raw);
        if is_placeholder_item(cleaned) {
            return;
        }
        let capped = cap_proposal_item(cleaned);
        let key = capped.to_ascii_lowercase();
        if seen.insert(key) {
            items.push(capped);
        }
    };

    let mut conclusion_buf = String::new();
    let flush_conclusion = |buf: &mut String, push: &mut dyn FnMut(&str)| {
        let trimmed = buf.trim();
        if !trimmed.is_empty() {
            push(trimmed);
        }
        buf.clear();
    };

    for line in text.lines() {
        let trimmed = line.trim();
        if let Some((section, rest)) = parse_proposal_header(trimmed) {
            if current == Some(ProposalSection::Conclusion) {
                flush_conclusion(&mut conclusion_buf, &mut push_item);
            }
            current = match section {
                ProposalSection::Other => None,
                ProposalSection::Conclusion => {
                    if !rest.is_empty() {
                        conclusion_buf.push_str(rest);
                    }
                    Some(ProposalSection::Conclusion)
                }
                ProposalSection::Next => {
                    if !rest.is_empty() {
                        push_item(rest);
                    }
                    Some(ProposalSection::Next)
                }
            };
            continue;
        }

        if trimmed.is_empty() {
            if current == Some(ProposalSection::Conclusion) {
                flush_conclusion(&mut conclusion_buf, &mut push_item);
                current = None;
            }
            continue;
        }

        match current {
            Some(ProposalSection::Conclusion) => {
                let is_bullet = strip_list_prefix(trimmed) != trimmed;
                if is_bullet {
                    flush_conclusion(&mut conclusion_buf, &mut push_item);
                    push_item(trimmed);
                } else {
                    if !conclusion_buf.is_empty() {
                        conclusion_buf.push(' ');
                    }
                    conclusion_buf.push_str(trimmed);
                }
            }
            Some(ProposalSection::Next) => {
                push_item(trimmed);
            }
            Some(ProposalSection::Other) | None => {}
        }
    }

    if current == Some(ProposalSection::Conclusion) {
        flush_conclusion(&mut conclusion_buf, &mut push_item);
    }

    (!items.is_empty()).then(|| MemoryProposal {
        heading: SECTION_DECISIONS.to_string(),
        items,
    })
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

/// Compiles the prompt for a bot session that has already seen the cursor's context.
#[must_use]
pub fn compile_turn_context(
    role: &RoleDocument,
    memory: &MemoryDocument,
    cursor: &mut TurnContextCursor,
    force_reanchor: bool,
) -> CompiledTurnContext {
    compile_turn_context_for_session(role, memory, cursor, force_reanchor, false)
}

/// Compiles the 2-layer Bot turn prompt context:
/// 1. `static_role_prefix` is emitted identically on every turn so upstream prompt
///    caches remain warm.
/// 2. `dynamic_memory_delta` is `None` on warm turns when neither `ROLE.md` nor
///    `MEMORY.md` changed and `force_reanchor` is `false`. A fresh session
///    always receives the full memory, even when a prior session saw it.
/// 3. When `force_reanchor` is `true` (e.g., after upstream compaction), `MEMORY.md`
///    is re-injected cleanly and `cursor.compaction_epoch` advances.
#[must_use]
pub fn compile_turn_context_for_session(
    role: &RoleDocument,
    memory: &MemoryDocument,
    cursor: &mut TurnContextCursor,
    force_reanchor: bool,
    fresh_session: bool,
) -> CompiledTurnContext {
    let role_hash = role.content_hash();
    let rendered_memory = memory.render();
    let memory_hash = fnv1a_bytes(rendered_memory.as_bytes());

    let role_changed = cursor.last_role_hash != Some(role_hash);
    let memory_changed = cursor.last_memory_hash != Some(memory_hash);
    let needs_memory = force_reanchor || fresh_session || role_changed || memory_changed;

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
    fn fresh_bot_sessions_receive_full_memory_without_changing_the_role_prefix() {
        let role = RoleDocument::parse("# Reviewer\r\nRead the patch.  \n").unwrap();
        let memory_md = "## Confirmed Facts\n- The suite runs offline.\n\n\
                         ## Active Decisions\n- Keep the tests small.\n\n\
                         ## Open Threads\n- Review the patch.\n";
        let memory = MemoryDocument::parse(memory_md);
        let mut cursor = TurnContextCursor::default();

        let first = compile_turn_context_for_session(&role, &memory, &mut cursor, false, true);
        let second = compile_turn_context_for_session(&role, &memory, &mut cursor, false, true);

        assert_eq!(first.dynamic_memory_delta.as_deref(), Some(memory_md));
        assert_eq!(
            second.static_role_prefix.as_bytes(),
            role.as_str().as_bytes()
        );
        assert_eq!(
            second.static_role_prefix.as_bytes(),
            first.static_role_prefix.as_bytes()
        );
        assert_eq!(second.dynamic_memory_delta.as_deref(), Some(memory_md));
        assert!(!second.reanchored);

        let resumed = compile_turn_context_for_session(&role, &memory, &mut cursor, false, false);
        assert_eq!(resumed.dynamic_memory_delta, None);
    }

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
        assert_eq!(single.rendered_len(), single.render().len());
        assert!(single.render().len() <= 1_024);
        assert_eq!(single.open_threads.len(), 1);

        // Sole oversized existing fact directly calling compact_to_budget must truncate rather than drop.
        let mut sole = MemoryDocument::default();
        sole.confirmed_facts.push("가".repeat(500));
        sole.compact_to_budget(256);
        assert_eq!(sole.confirmed_facts.len(), 1);
        assert_eq!(sole.rendered_len(), sole.render().len());
        assert!(sole.render().len() <= 256);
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

    #[test]
    fn extract_memory_proposal_parses_english_and_korean_sections_and_filters_placeholders() {
        let english = "\
CONCLUSION: Use a 2-wave discussion loop with bounded rebuttals.
DISSENT: Reviewer preferred 3 waves.
NEXT:
- Implement Slice 1 in zerocode-core
* Wire Slice 2 in zerocode-shell
1. Add unit tests
2) none
- 없음
- N/A
- —
";
        let proposal = extract_memory_proposal(english).expect("proposal extracted");
        assert_eq!(proposal.heading, SECTION_DECISIONS);
        assert_eq!(
            proposal.items,
            vec![
                "Use a 2-wave discussion loop with bounded rebuttals.",
                "Implement Slice 1 in zerocode-core",
                "Wire Slice 2 in zerocode-shell",
                "Add unit tests",
            ]
        );

        let korean = "\
**result:** `/Users/dev/acme` 저장소 구조를 유지한다.
**next:**
- 1차 병렬 응답 구현
- 없음
";
        let ko_proposal = extract_memory_proposal(korean).expect("korean proposal extracted");
        assert_eq!(
            ko_proposal.items,
            vec![
                "`/Users/dev/acme` 저장소 구조를 유지한다.",
                "1차 병렬 응답 구현",
            ]
        );

        let placeholders_only = "CONCLUSION: none\nNEXT:\n- 없음\n- -\n- n/a\n";
        assert_eq!(extract_memory_proposal(placeholders_only), None);

        let oversized_item = format!(
            "CONCLUSION: {}\nNEXT:\n- 1\n- 2\n- 3\n- 4\n- 5\n- 6\n",
            "x".repeat(300)
        );
        let capped = extract_memory_proposal(&oversized_item).expect("capped proposal");
        assert_eq!(capped.items.len(), 6);
        assert!(capped.items[0].chars().count() <= 240);
    }

    #[test]
    fn append_proposal_dedup_is_idempotent_routes_sections_and_compacts_to_budget() {
        let mut doc = MemoryDocument::default();
        let decisions = vec![
            "  Keep snake_case on wire  ".to_string(),
            "keep snake_case on wire".to_string(),
            "Cap rebuttals at two".to_string(),
        ];
        assert_eq!(
            doc.append_proposal_dedup(SECTION_DECISIONS, &decisions, MAX_MEMORY_BYTES),
            2
        );
        assert_eq!(
            doc.active_decisions,
            vec!["Keep snake_case on wire", "Cap rebuttals at two"]
        );
        // Second call with same items (different case/whitespace) adds 0.
        assert_eq!(
            doc.append_proposal_dedup(SECTION_DECISIONS, &decisions, MAX_MEMORY_BYTES),
            0
        );

        assert_eq!(
            doc.append_proposal_dedup("Next Steps", &["Run clippy".to_string()], MAX_MEMORY_BYTES),
            1
        );
        assert_eq!(doc.open_threads, vec!["Run clippy"]);

        assert_eq!(
            doc.append_proposal_dedup(
                SECTION_FACTS,
                &["CI uses cargo clippy".to_string()],
                MAX_MEMORY_BYTES
            ),
            1
        );
        assert_eq!(doc.confirmed_facts, vec!["CI uses cargo clippy"]);

        let many: Vec<String> = (0..40)
            .map(|i| format!("Decision {i}: {}", "a".repeat(80)))
            .collect();
        doc.append_proposal_dedup(SECTION_DECISIONS, &many, 512);
        assert!(doc.render().len() <= 512);
    }
}
