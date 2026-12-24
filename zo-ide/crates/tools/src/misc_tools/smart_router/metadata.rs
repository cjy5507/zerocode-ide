use std::collections::BTreeSet;

use runtime::{RouteContextNeed, RouteRole, RouteTaskComplexity, RouteTaskRisk, RouteToolNeed, RouteVerificationNeed};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct TaskRouteMetadata {
    pub risk: RouteTaskRisk,
    pub complexity: RouteTaskComplexity,
    pub context_need: RouteContextNeed,
    pub tool_need: RouteToolNeed,
    pub verification_need: RouteVerificationNeed,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct TaskMetadataInput<'a> {
    pub subagent_type: Option<&'a str>,
    pub description: &'a str,
    pub prompt: &'a str,
}

impl<'a> TaskMetadataInput<'a> {
    pub(super) fn new(subagent_type: Option<&'a str>, description: &'a str, prompt: &'a str) -> Self {
        Self { subagent_type, description, prompt }
    }
}

pub(super) fn classify_task_metadata(input: &TaskMetadataInput<'_>, role: RouteRole) -> TaskRouteMetadata {
    let haystack = metadata_haystack(input);
    TaskRouteMetadata {
        risk: risk_from_haystack(&haystack),
        complexity: complexity_from_haystack(&haystack, role),
        context_need: context_need_from_haystack(&haystack),
        tool_need: tool_need_from_haystack(&haystack),
        verification_need: verification_need_from_role(role, &haystack),
    }
}

// The haystack keyword tables below carry Korean parity terms next to their
// English originals (matching `infer_route_role` and
// `verification_need_from_role`). Complexity is the load-bearing one: the
// Default role difficulty-routes on it, so a Korean "whole repo" task that
// falls through to `Small` would be sent to a Fast-tier model.
fn risk_from_haystack(haystack: &str) -> RouteTaskRisk {
    if contains_any(haystack, &["critical", "data loss", "unsafe external", "데이터 손실", "치명적"]) {
        RouteTaskRisk::Critical
    } else if contains_any(
        haystack,
        &[
            "credential", "secret", "token", "permission", "sandbox", "auth", "delete", "destructive",
            "자격증명", "시크릿", "비밀키", "권한", "삭제", "파괴적",
        ],
    ) {
        RouteTaskRisk::High
    } else if contains_any(haystack, &["provider", "workflow", "merge", "apply patch", "security", "보안", "병합", "머지"]) {
        RouteTaskRisk::Medium
    } else {
        RouteTaskRisk::Low
    }
}

/// A keyword-less brief this long (chars, so CJK counts fairly) is itself a
/// difficulty signal: nobody writes a multi-paragraph spec for a trivial
/// lookup. Without it, a hard-but-atypically-phrased task floors at `Small`
/// and the Default role difficulty-routes it to a Fast-tier model.
const LONG_BRIEF_COMPLEXITY_CHARS: usize = 800;

/// Implementation markers that, coexisting with a typo mention, mean the
/// task is real work with a typo on the side — the Medium branch's table
/// minus the bare fix-verbs ("fix"/"수정"/"고쳐"), which legitimately
/// describe the typo fix itself.
const TYPO_COEXISTING_WORK_MARKERS: &[&str] = &[
    "implement", "refactor", "edit", "patch", "debug", "workflow", "provider", "contract",
    "구현", "변경", "패치", "마이그레이션", "리팩터링", "리팩토링", "디버깅", "디버그",
];

/// Source-like extensions used only as structural scope evidence. Context
/// files such as `SPEC.md` and settings are intentionally absent: reading a
/// spec does not turn a one-file implementation into a multi-file task.
const IMPLEMENTATION_FILE_EXTENSIONS: &[&str] = &[
    "c", "cc", "cpp", "cs", "css", "go", "h", "hpp", "html", "java", "js", "jsx",
    "kt", "kts", "php", "proto", "py", "rb", "rs", "scala", "sh", "sql", "svelte",
    "swift", "ts", "tsx", "vue",
];

fn implementation_target_from_token(token: &str) -> Option<String> {
    let candidate = token.trim_matches(|ch: char| {
        matches!(
            ch,
            '`' | '\'' | '"' | '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>' | ',' | ';'
        )
    });
    let (stem, suffix) = candidate.rsplit_once('.')?;
    if stem.is_empty() || stem.contains("://") {
        return None;
    }
    // Korean particles can directly follow an ASCII extension
    // (`service.py를`). Keep only the extension prefix in that case.
    let extension = suffix
        .chars()
        .take_while(char::is_ascii_alphanumeric)
        .collect::<String>();
    IMPLEMENTATION_FILE_EXTENSIONS
        .iter()
        .any(|known| extension.eq_ignore_ascii_case(known))
        .then(|| format!("{stem}.{}", extension.to_ascii_lowercase()))
}

pub(super) fn implementation_target_count(haystack: &str) -> usize {
    haystack
        .split_whitespace()
        .filter_map(implementation_target_from_token)
        .collect::<BTreeSet<_>>()
        .len()
}

fn has_dependent_multi_target_scope(haystack: &str) -> bool {
    let target_count = implementation_target_count(haystack);
    let names_multiple_targets = target_count >= 2
        || contains_any(
            haystack,
            &["multi file", "multiple files", "여러 파일", "멀티파일", "멀티 파일"],
        );
    let dependent = contains_any(
        haystack,
        &[
            "dependent", "depends on", "interdependent", "tightly coupled", "cross-boundary",
            "서로 의존", "의존 관계", "연동", "결합",
        ],
    );

    // Four explicitly named source targets are already a broad implementation
    // surface. For two or three, require a dependency cue so a mechanical
    // scoped edit does not unlock the premium coding tier.
    target_count >= 4 || (names_multiple_targets && dependent)
}

/// The implementation-verb table that promotes a task to `Medium`.
fn haystack_has_complexity_verb(haystack: &str) -> bool {
    contains_any(
        haystack,
        &[
            "implement", "fix", "edit", "patch", "debug", "refactor", "workflow", "provider", "contract",
            "구현", "수정", "고쳐", "변경", "패치", "마이그레이션", "리팩터링", "리팩토링", "디버깅", "디버그",
        ],
    )
}

/// Words that say a task is several pieces of work side by side, matched as
/// lowercase substrings. A `+` joins two words that must both stand in the
/// text, in any order: 「분할해줘」 alone means "split this file", and only
/// beside 동시/갈래 does it name lanes. English "split" stands alone.
const LANE_WORDS: &[&str] = &[
    // en
    "parallel", "fanout", "fan-out", "split", "separate lanes", "worktrees",
    // ko
    "병렬", "팬아웃", "분할+동시", "분할+갈래",
    // ja
    "並列", "並行", "ファンアウト", "分割+同時",
    // zh
    "并行", "拆分+同时", "分割+同时",
    // es: the stem covers paralelo/paralela/paralelamente.
    "paralel",
];

fn names_lanes(haystack: &str) -> bool {
    LANE_WORDS.iter().any(|words| words.split('+').all(|word| haystack.contains(word)))
}

pub(super) fn contains_any(text: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| text.contains(needle))
}

/// The exact haystack [`classify_task_metadata`] classifies.
fn metadata_haystack(input: &TaskMetadataInput<'_>) -> String {
    format!(
        "{} {} {}",
        input.subagent_type.unwrap_or_default().to_ascii_lowercase(),
        input.description.to_ascii_lowercase(),
        input.prompt.to_ascii_lowercase(),
    )
}

fn complexity_from_haystack(
    haystack: &str,
    fallback_role: RouteRole,
) -> RouteTaskComplexity {
    if haystack.trim().is_empty() {
        RouteTaskComplexity::Unknown
    } else if contains_any(
        haystack,
        &[
            "whole repo", "multi subsystem",
            "레포 전체", "저장소 전체", "코드베이스 전체", "전체 코드베이스", "대규모", "모든 모듈", "여러 서브시스템",
            // A goal-pivot turn: the goal controller stamps this marker on a
            // forced re-approach after a stall — a problem that already
            // exhausted the current model's approach deserves the strong tier.
            "[zo:goal-pivot]",
        ],
    ) || (matches!(fallback_role, RouteRole::Coding | RouteRole::Debugging)
        && has_dependent_multi_target_scope(haystack))
        || (!matches!(fallback_role, RouteRole::Coding | RouteRole::Debugging)
        && (names_lanes(haystack)
            || contains_any(haystack, &["integration", "통합"])))
    {
        RouteTaskComplexity::Large
    } else if (super::infer::contains_ascii_word(haystack, "typo")
        || contains_any(haystack, &["오타"]))
        && !contains_any(haystack, TYPO_COEXISTING_WORK_MARKERS)
    {
        // Checked BEFORE the implementation verbs: "fix the typo" is
        // quintessentially trivial even though it says "fix" — the verb
        // branch used to win and over-provision a Medium-tier model (caught
        // by the complexity evaluation corpus). Guarded the other way too:
        // a typo mention COEXISTING with real work ("refactor the auth
        // module and fix a typo") must not demote that work to Trivial, so
        // any implementation marker beyond the bare fix-verbs falls through
        // to the Medium branch below. Word-boundary for "typo" so
        // "Typography" cannot demote a real refactor; the Korean marker is a
        // substring on purpose (no-space compounds like "오타수정").
        RouteTaskComplexity::Trivial
    } else if haystack_has_complexity_verb(haystack) {
        RouteTaskComplexity::Medium
    } else if super::infer::haystack_has_failing_test_evidence(haystack) {
        // A failing named test run is implementation work whatever verb (or
        // none) the person used — checked before the docs/label class so a
        // "docstring" or "the docs warn against" inside such a task cannot
        // demote it (r50 tasks 13/15 read Trivial that way).
        RouteTaskComplexity::Medium
    } else if contains_any(haystack, &["label", "copy", "라벨"])
        || super::infer::contains_ascii_word(haystack, "docs")
    {
        RouteTaskComplexity::Trivial
    } else if haystack.chars().count() >= LONG_BRIEF_COMPLEXITY_CHARS {
        RouteTaskComplexity::Medium
    } else {
        RouteTaskComplexity::Small
    }
}

fn context_need_from_haystack(haystack: &str) -> RouteContextNeed {
    if haystack.trim().is_empty() {
        RouteContextNeed::Unknown
    } else if contains_any(
        haystack,
        &["whole repo", "multi subsystem", "레포 전체", "저장소 전체", "코드베이스 전체", "전체 코드베이스", "모든 모듈", "여러 서브시스템"],
    ) {
        RouteContextNeed::WholeRepo
    } else if implementation_target_count(haystack) >= 2
        || contains_any(haystack, &["multi file", "integration", "contract", "여러 파일", "멀티파일", "멀티 파일", "통합"])
    {
        RouteContextNeed::MultiFile
    } else if contains_any(haystack, &["file", "code", "implement", "fix", "edit", "patch", "debug", "구현", "수정", "고쳐", "변경", "패치", "파일", "코드"]) {
        RouteContextNeed::LocalFiles
    } else {
        RouteContextNeed::None
    }
}

fn tool_need_from_haystack(haystack: &str) -> RouteToolNeed {
    if haystack.trim().is_empty() {
        RouteToolNeed::Unknown
    } else if contains_any(haystack, &["network", "web", "url", "http", "네트워크", "웹"]) {
        RouteToolNeed::Network
    } else if contains_any(haystack, &["run tests", "test suite", "shell", "command", "테스트 실행", "테스트 돌려", "셸", "쉘", "명령어"]) {
        RouteToolNeed::Shell
    } else if contains_any(haystack, &["fix", "implement", "edit", "patch", "modify", "구현", "수정", "고쳐", "변경", "패치"]) {
        RouteToolNeed::Write
    } else if contains_any(haystack, &["review", "verify", "read", "inspect", "리뷰", "검토", "검증", "조사"]) {
        RouteToolNeed::ReadOnly
    } else {
        RouteToolNeed::None
    }
}

fn verification_need_from_role(fallback_role: RouteRole, haystack: &str) -> RouteVerificationNeed {
    if haystack.trim().is_empty() {
        RouteVerificationNeed::Unknown
    } else if contains_any(haystack, &["full verification", "test suite", "integration check"]) {
        RouteVerificationNeed::Full
    } else if matches!(fallback_role, RouteRole::Verifier | RouteRole::Reviewer)
        || contains_any(haystack, &["verify", "review", "run tests", "검증", "테스트", "검사", "리뷰", "검토"])
    {
        RouteVerificationNeed::Focused
    } else {
        RouteVerificationNeed::None
    }
}
