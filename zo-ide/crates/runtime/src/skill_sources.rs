//! Skill catalog: the single place that decides *which* skill roots zo trusts
//! and in what precedence, then enumerates the skill directories they contain.
//!
//! Zo's own skills live under project/global `.zo/skills`. Inside the
//! `ZeroCode` window one more root joins, after zo's own: the common store
//! (`~/.agents/skills`) every agent in the window shares, switched on by the
//! window's terminals through [`ZO_COMMON_SKILLS_ENV`]. It is off everywhere
//! else: a prompt that grows with whatever another product happens to have
//! installed is not one anybody can reason about.
//!
//! A skill may keep a text for zo alone, `SKILL.zo.md` beside its `SKILL.md`:
//! where one stands, zo reads it in the other's place, front matter and all.
//!
//! This module never downloads, synthesizes, or persists a skill, and never
//! makes a model call. It only *reads* metadata for the prompt index / skill
//! search and hands the `Skill` tool a path to load a body on demand.
//!
//! Trust rules:
//! - **Precedence** (highest first): project Zo → global Zo → the common store.
//!   A name collision resolves to the highest-precedence source.
//! - **Containment.** With `ZO_DISABLE_ANCESTOR_DISCOVERY=1` a `SKILL.md` must
//!   canonicalize to a path inside the project's own root, so a link out of it
//!   is rejected. Without it every root is the person's own folder, and a skill
//!   linked into one from elsewhere is theirs to link.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use zerocode_core::library::{store_skills_dir, ZO_COMMON_SKILLS_ENV};

/// Where a discovered skill came from, in precedence order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillSource {
    /// A `.zo/skills` root inside the project (or a walk-up ancestor).
    ProjectZo,
    /// A Zo global skill home (`ZO_CONFIG_HOME`/`ZO_HOME`/`~/.zo`).
    GlobalZo,
    /// The common store the `ZeroCode` window keeps for every agent
    /// (`~/.agents/skills`), read while the window says so.
    Common,
}

impl SkillSource {
    /// Precedence rank, lowest wins.
    #[must_use]
    fn precedence(&self) -> u8 {
        match self {
            Self::ProjectZo => 0,
            Self::GlobalZo => 1,
            Self::Common => 2,
        }
    }

    /// Stable label surfaced as the `Skill` tool's `origin` output field.
    #[must_use]
    pub fn origin_label(&self) -> &'static str {
        match self {
            Self::ProjectZo => "project-zo",
            Self::GlobalZo => "global-zo",
            Self::Common => "common",
        }
    }
}

/// One discovered skill directory: its directory slug (the name used to invoke
/// it), the resolved `SKILL.md` path, and the source it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillCandidate {
    /// Directory slug (`<root>/<dir_name>/SKILL.md`) — the invocation name.
    pub dir_name: String,
    /// Path to the body: the skill's `SKILL.zo.md`, or its `SKILL.md` where it
    /// keeps none for zo. Canonicalized when ancestor discovery is off.
    pub skill_md: PathBuf,
    /// The trusted source this candidate was discovered under.
    pub source: SkillSource,
}

/// The ordered, trust-checked set of skill candidates for a working directory.
///
/// Candidates are stored highest-precedence first and in a deterministic order
/// within each source, so [`Self::resolve`] returns the winning skill for a
/// name collision and callers can build a stable index.
#[derive(Debug, Clone, Default)]
pub struct SkillCatalog {
    candidates: Vec<SkillCandidate>,
}

impl SkillCatalog {
    /// Discover every trusted skill candidate for `cwd`, in precedence order.
    #[must_use]
    pub fn discover(cwd: &Path) -> Self {
        let mut candidates = Vec::new();
        for (source, root) in scan_roots(cwd) {
            push_candidates_in_root(&source, &root, &mut candidates);
        }

        let mut seen = BTreeSet::new();
        candidates.retain(|candidate| seen.insert(candidate.dir_name.to_ascii_lowercase()));
        Self { candidates }
    }

    /// All candidates, highest precedence first (proposed drafts included, so
    /// the loader can still surface the "must be approved" error).
    #[must_use]
    pub fn candidates(&self) -> &[SkillCandidate] {
        &self.candidates
    }

    /// The winning candidate for `requested` (case-insensitive on the directory
    /// slug), or `None`. Because candidates are precedence-ordered this is the
    /// highest-precedence match — a Zo skill wins over a common one.
    #[must_use]
    pub fn resolve(&self, requested: &str) -> Option<&SkillCandidate> {
        let requested = requested.trim();
        self.candidates
            .iter()
            .find(|candidate| candidate.dir_name.eq_ignore_ascii_case(requested))
    }
}

/// Whether the window switched the common store on for this terminal. Only an
/// affirmative word does.
fn common_skills_enabled(raw: Option<&str>) -> bool {
    matches!(
        raw.map(str::trim).map(str::to_ascii_lowercase).as_deref(),
        Some("1" | "true" | "yes" | "on")
    )
}

/// The trusted `(source, skills-dir)` pairs for `cwd`, in precedence order.
fn scan_roots(cwd: &Path) -> Vec<(SkillSource, PathBuf)> {
    if crate::prompt::ancestor_discovery_disabled() {
        return crate::prompt::skill_search_roots(cwd).into_iter()
            .map(|root| (SkillSource::ProjectZo, root))
            .collect();
    }
    // Env is read here, at the edge, so the composition below stays a pure
    // function the tests can ask directly.
    let common = common_skills_enabled(std::env::var(ZO_COMMON_SKILLS_ENV).ok().as_deref())
        .then(core_types::paths::user_home)
        .flatten()
        .map(|home| store_skills_dir(&home));
    scan_roots_with_common(cwd, common)
}

fn scan_roots_with_common(cwd: &Path, common: Option<PathBuf>) -> Vec<(SkillSource, PathBuf)> {
    let mut roots = zo_scan_roots(cwd);
    roots.extend(common.map(|root| (SkillSource::Common, root)));
    roots.sort_by_key(|(source, _)| source.precedence());
    roots
}

/// Tag each Zo skills root (from the shared walk) as project- or global-scoped.
fn zo_scan_roots(cwd: &Path) -> Vec<(SkillSource, PathBuf)> {
    let global: Vec<PathBuf> = crate::config::zo_global_config_roots()
        .into_iter()
        .map(|root| root.join("skills"))
        .collect();
    crate::prompt::skill_search_roots(cwd)
        .into_iter()
        .map(|root| {
            let source = if global.iter().any(|global_root| global_root == &root) {
                SkillSource::GlobalZo
            } else {
                SkillSource::ProjectZo
            };
            (source, root)
        })
        .collect()
}

/// Enumerate skill directories under one trusted root, appending candidates in
/// sorted (deterministic) order. With ancestor discovery off the candidate
/// `SKILL.md` must also canonicalize to a path contained by the canonical root,
/// rejecting symlink escapes.
fn push_candidates_in_root(
    source: &SkillSource,
    root: &Path,
    out: &mut Vec<SkillCandidate>,
) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    let mut dirs: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    dirs.sort();

    let containment_base = if crate::prompt::ancestor_discovery_disabled() {
        match std::fs::canonicalize(root) {
            Ok(base) => Some(base),
            // A root we cannot canonicalize cannot be containment-checked, so we
            // trust nothing under it rather than risk an escape.
            Err(_) => return,
        }
    } else {
        None
    };

    for dir in dirs {
        let texts = ["SKILL.zo.md", "SKILL.md"].map(|text| dir.join(text));
        let Some(skill_md) = texts.into_iter().find(|text| text.is_file()) else {
            continue;
        };
        let Some(dir_name) = dir.file_name().and_then(|name| name.to_str()) else {
            continue;
        };

        let resolved = match &containment_base {
            Some(base) => match std::fs::canonicalize(&skill_md) {
                Ok(canonical) if canonical.starts_with(base) => canonical,
                _ => continue,
            },
            None => skill_md,
        };

        out.push(SkillCandidate {
            dir_name: dir_name.to_string(),
            skill_md: resolved,
            source: source.clone(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

    fn temp_root(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "zo-{label}-{}-{}",
            std::process::id(),
            NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed)
        ))
    }

    /// The window's common store joins only when the window asks, and after
    /// every zo root, so a zo skill still wins a name it shares with a common
    /// one. Unasked, zo reads its own roots and nothing else.
    #[test]
    fn the_common_store_joins_after_zos_own_only_when_asked() {
        let zos_own = |roots: &[(SkillSource, PathBuf)]| {
            roots
                .iter()
                .all(|(source, _)| matches!(source, SkillSource::ProjectZo | SkillSource::GlobalZo))
        };
        let cwd = temp_root("skills-common-order");
        assert!(
            zos_own(&super::scan_roots_with_common(&cwd, None)),
            "a folder that is not zo's own joined without being asked"
        );
        let common = temp_root("skills-common-root");
        let roots = super::scan_roots_with_common(&cwd, Some(common.clone()));
        let (last, before) = roots.split_last().expect("the common store joined");
        assert_eq!(last, &(SkillSource::Common, common));
        assert!(zos_own(before));
        assert_eq!(SkillSource::Common.origin_label(), "common");
    }

    /// A skill in the common store is found — a folder the person linked in
    /// from elsewhere too, as in zo's own roots — and a zo skill of the same
    /// name stays the one that answers.
    #[test]
    fn a_common_skill_is_found_and_a_zo_skill_keeps_its_name() {
        let zo = temp_root("skills-common-zo");
        let common = temp_root("skills-common-store");
        let elsewhere = temp_root("skills-common-elsewhere");
        for (root, name) in [(&zo, "shared"), (&common, "shared"), (&common, "only-common")] {
            std::fs::create_dir_all(root.join(name)).expect("skill dir");
            std::fs::write(root.join(name).join("SKILL.md"), format!("---\nname: {name}\n---\n"))
                .expect("skill");
        }
        std::fs::create_dir_all(elsewhere.join("linked")).expect("linked dir");
        std::fs::write(elsewhere.join("linked").join("SKILL.md"), "---\nname: linked\n---\n")
            .expect("linked skill");
        #[cfg(unix)]
        std::os::unix::fs::symlink(elsewhere.join("linked"), common.join("linked")).expect("link");

        let mut candidates = Vec::new();
        super::push_candidates_in_root(&SkillSource::GlobalZo, &zo, &mut candidates);
        super::push_candidates_in_root(&SkillSource::Common, &common, &mut candidates);
        let mut seen = std::collections::BTreeSet::new();
        candidates.retain(|candidate| seen.insert(candidate.dir_name.to_ascii_lowercase()));
        let catalog = SkillCatalog { candidates };
        assert_eq!(catalog.resolve("shared").map(|c| c.source.clone()), Some(SkillSource::GlobalZo));
        assert_eq!(catalog.resolve("only-common").map(|c| c.source.clone()), Some(SkillSource::Common));
        #[cfg(unix)]
        assert_eq!(catalog.resolve("linked").map(|c| c.source.clone()), Some(SkillSource::Common));
        for root in [zo, common, elsewhere] {
            std::fs::remove_dir_all(root).expect("cleanup temp root");
        }
    }

    /// The text a skill keeps for zo stands in its `SKILL.md`'s place.
    #[test]
    fn a_skills_text_for_zo_is_read_in_its_skill_mds_place() {
        let root = temp_root("skills-for-zo");
        for file in ["both/SKILL.md", "both/SKILL.zo.md", "plain/SKILL.md"] {
            let file = root.join(file);
            std::fs::create_dir_all(file.parent().expect("a skill's folder")).expect("skill dir");
            std::fs::write(file, "---\nname: a\n---\n").expect("skill");
        }
        let mut candidates = Vec::new();
        super::push_candidates_in_root(&SkillSource::GlobalZo, &root, &mut candidates);
        let read: Vec<PathBuf> = candidates.into_iter().map(|skill| skill.skill_md).collect();
        assert_eq!(read, [root.join("both/SKILL.zo.md"), root.join("plain/SKILL.md")]);
        std::fs::remove_dir_all(root).expect("cleanup temp root");
    }

    /// The switch reads as a switch: only an affirmative word turns it on, and
    /// anything else — unset, empty, `0`, garbage — leaves the default.
    #[test]
    fn the_common_switch_needs_an_affirmative_word() {
        for on in ["1", "true", "yes", "on", "ON", " True "] {
            assert!(
                super::common_skills_enabled(Some(on)),
                "{on:?} should enable"
            );
        }
        for off in ["0", "false", "no", "off", "", "  ", "maybe"] {
            assert!(
                !super::common_skills_enabled(Some(off)),
                "{off:?} must not enable"
            );
        }
        assert!(!super::common_skills_enabled(None), "unset is the default");
    }

    #[test]
    fn precedence_orders_project_then_global_then_common() {
        assert!(SkillSource::ProjectZo.precedence() < SkillSource::GlobalZo.precedence());
        assert!(SkillSource::GlobalZo.precedence() < SkillSource::Common.precedence());
    }

    #[test]
    fn resolve_returns_highest_precedence_on_name_collision() {
        let catalog = SkillCatalog {
            candidates: vec![
                SkillCandidate {
                    dir_name: "shared".to_string(),
                    skill_md: PathBuf::from("/zo/shared/SKILL.md"),
                    source: SkillSource::ProjectZo,
                },
                SkillCandidate {
                    dir_name: "shared".to_string(),
                    skill_md: PathBuf::from("/common/shared/SKILL.md"),
                    source: SkillSource::Common,
                },
            ],
        };
        let winner = catalog.resolve("SHARED").expect("case-insensitive match");
        assert_eq!(winner.source, SkillSource::ProjectZo);
    }
}
