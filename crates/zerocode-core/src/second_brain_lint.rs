//! The vault's lint table — Karpathy's list, computed once and read twice.
//!
//! One producer: [`VaultLint`] is built by [`assess`] from the same
//! [`VaultGraph`] the window's knowledge graph draws, and the window's vault
//! health card and the `zerocode vault-lint` recipe both read THIS table.
//! Neither counts anything of its own — a count the card shows and a count the
//! recipe exits on come out of one function, so they cannot disagree.
//!
//! The deterministic findings, each a list of ids the graph already carries:
//!
//! - **index gaps** — pages `wiki/index.md` does not link to;
//! - **ghost links** — link targets no page answers to, and who points at them;
//! - **orphans** — pages no other page links to *and* the index does not list
//!   (`wiki/log.md` is a journal, not a place a reader navigates from, so a
//!   link from it rescues nothing);
//! - **missing frontmatter** — pages without `source:` or `ingested_at:`;
//! - **undeclared relations** — a page whose prose links a page that no
//!   relation key on that page names (the vault protocol says a relation the
//!   prose states should also be a key, so the graph sees it);
//! - **unlogged raw** — `raw/` items no page's `source:` names and no page
//!   (the log above all) mentions by path;
//! - **unsourced edges** — lines whose provenance no road of the scanner can
//!   vouch for (t-5966; the rule is [`crate::second_brain_graph::vouched`]). Zero on
//!   any scanned vault by construction — the row is the promise the wire
//!   makes to the lens, the path answer and the exported picture, checked
//!   rather than assumed.
//!
//! Two more rows are facts rather than faults and never fail the recipe:
//! declared **contradictions** and **superseded** pages. And one row is a
//! seat kept for t-2931's dedupe lens — [`VaultLint::merge_candidates`] — which
//! this module leaves as "not computed" rather than as a zero it never measured.
//!
//! Every list is sorted, so the same vault lints the same twice.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::second_brain::{
    RAW_DIR, RAW_README_FILE, WIKI_INDEX_FILE, WIKI_LOG_FILE, WIKI_OVERVIEW_FILE,
};
use crate::second_brain_graph::{
    EdgeKind, EdgeProvenance, MAX_GRAPH_ENTRIES, MAX_PAGE_LINKS, NodeKind, VaultGraph, vouched,
};

/// A link target nothing on disk answers to, and the pages that wrote it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GhostLink {
    /// The target as written — the graph's `ghost:<target>` without the prefix.
    pub target: String,
    /// Page ids pointing at it, sorted.
    pub from: Vec<String>,
}

/// A page whose frontmatter is missing one of the two keys the protocol needs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissingFrontmatter {
    pub page: String,
    /// The keys that are missing, in the order the protocol names them:
    /// `source`, then `ingested_at`.
    pub missing: Vec<String>,
}

/// A page whose prose links pages that no relation key on it names.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndeclaredRelation {
    pub page: String,
    /// The linked page ids with no declared relation, sorted.
    pub targets: Vec<String>,
}

/// A line whose provenance no road of the scanner could have written
/// (t-5966): the edge by page ids, what it claims to be and which road it
/// claims wrote it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnsourcedEdge {
    pub from: String,
    pub to: String,
    pub kind: Option<EdgeKind>,
    pub provenance: Option<EdgeProvenance>,
}

/// Two pages that look like one — t-2931's dedupe lens fills this seat.
///
/// Kept here so the recipe and the health card have the row the day the
/// producer exists, without a second definition of the pair.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeCandidate {
    pub left: String,
    pub right: String,
    /// Why the pair was proposed, in the producer's own words.
    pub reason: String,
    /// A Jev suggestion for review, if the source pages have not changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposal: Option<String>,
}

/// The counts a card paints and a recipe prints — one per row, in row order.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LintCounts {
    pub index_gaps: u32,
    pub ghost_links: u32,
    pub orphans: u32,
    pub missing_frontmatter: u32,
    pub undeclared_relations: u32,
    pub unlogged_raw: u32,
    /// Lines whose provenance no road vouches for (t-5966).
    #[serde(default)]
    pub unsourced_edges: u32,
    pub contradictions: u32,
    pub superseded: u32,
    /// Pages whose `type:` names none of the six kinds (t-43992 unit 2).
    #[serde(default)]
    pub untyped: u32,
    /// `None` until the dedupe lens (t-2931) computes it — a row that says
    /// "not measured", never a zero nobody counted.
    pub merge_candidates: Option<u32>,
}

/// The table. Lists carry page ids exactly as the graph's nodes spell them,
/// so a reader can turn a row into a lens without a lookup of its own.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultLint {
    pub index_gaps: Vec<String>,
    pub ghost_links: Vec<GhostLink>,
    pub orphans: Vec<String>,
    pub missing_frontmatter: Vec<MissingFrontmatter>,
    pub undeclared_relations: Vec<UndeclaredRelation>,
    /// Vault-relative `raw/…` paths, sorted.
    pub unlogged_raw: Vec<String>,
    /// Lines with a provenance no road vouches for, in edge order (t-5966).
    #[serde(default)]
    pub unsourced_edges: Vec<UnsourcedEdge>,
    /// Declared `contradicts` relations — a count, because the pair is already
    /// an edge the graph draws and the search word finds.
    pub contradictions: u32,
    /// Pages a `supersedes` relation points at, sorted; two pages superseding
    /// one target is one superseded page.
    pub superseded: Vec<String>,
    /// Pages whose `type:` names none of the six kinds, sorted (t-43992 unit
    /// 2) — a reading, not a finding: the key is newer than most vaults.
    #[serde(default)]
    pub untyped: Vec<String>,
    /// t-2931's seat. `None` means nobody computed it.
    pub merge_candidates: Option<Vec<MergeCandidate>>,
    pub counts: LintCounts,
    /// The rows a recipe fails on — the seven deterministic findings, summed.
    /// Contradictions and superseded pages are facts the protocol asked for,
    /// not faults, and a merge candidate is a proposal.
    pub findings: u32,
}

impl VaultLint {
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.findings == 0
    }

    /// The table with its merge seat filled and the counts settled again —
    /// the scan calls this once the graph exists to compute the pairs from.
    #[must_use]
    pub fn with_merge_candidates(mut self, candidates: Vec<MergeCandidate>) -> Self {
        self.merge_candidates = Some(candidates);
        self.settle()
    }

    fn settle(mut self) -> Self {
        let count = |held: usize| u32::try_from(held).unwrap_or(u32::MAX);
        self.counts = LintCounts {
            index_gaps: count(self.index_gaps.len()),
            ghost_links: count(self.ghost_links.len()),
            orphans: count(self.orphans.len()),
            missing_frontmatter: count(self.missing_frontmatter.len()),
            undeclared_relations: count(self.undeclared_relations.len()),
            unlogged_raw: count(self.unlogged_raw.len()),
            unsourced_edges: count(self.unsourced_edges.len()),
            contradictions: self.contradictions,
            superseded: count(self.superseded.len()),
            untyped: count(self.untyped.len()),
            merge_candidates: self.merge_candidates.as_ref().map(|held| count(held.len())),
        };
        self.findings = [
            self.counts.index_gaps,
            self.counts.ghost_links,
            self.counts.orphans,
            self.counts.missing_frontmatter,
            self.counts.undeclared_relations,
            self.counts.unlogged_raw,
            self.counts.unsourced_edges,
        ]
        .into_iter()
        .fold(0u32, u32::saturating_add);
        self
    }
}

/// What the scanner knows about one page beyond the node it became: the
/// frontmatter keys the protocol requires and the `raw/…` paths its body
/// names. Kept off the wire — a card does not need them, the lint does.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PageProvenance {
    pub has_source: bool,
    pub has_ingested_at: bool,
    /// Vault-relative `raw/…` paths the body mentions, as written.
    pub raw_mentions: Vec<String>,
}

/// The table for `graph`, read out of the picture plus the provenance the
/// scanner kept beside it and one bounded listing of `root/raw`.
///
/// `provenance` is keyed by page id; a page the map does not know is treated
/// as having neither key — the scanner could not read it, and a page whose
/// header cannot be read has no header a protocol can trust.
#[must_use]
pub fn assess(
    root: &Path,
    graph: &VaultGraph,
    provenance: &HashMap<String, PageProvenance>,
) -> VaultLint {
    let nodes = &graph.nodes;
    let index_at = nodes.iter().position(|node| node.id == WIKI_INDEX_FILE);
    let log_at = nodes.iter().position(|node| node.id == WIKI_LOG_FILE);
    let overview_at = nodes.iter().position(|node| node.id == WIKI_OVERVIEW_FILE);
    let ledger = |at: usize| Some(at) == index_at || Some(at) == log_at;
    // The ledgers and the vault's map: pages the window set up for finding
    // your way, not knowledge a row holds to the protocol. The map's own
    // links still count as a page linking a page.
    let scaffold = |at: usize| ledger(at) || Some(at) == overview_at;
    let is_page = |at: usize| {
        nodes
            .get(at)
            .is_some_and(|node| node.kind == NodeKind::Page)
    };

    // Who the index lists, who links whom in prose, and which pairs a key
    // declares — three passes over the one edge list.
    let mut indexed: HashSet<u32> = HashSet::new();
    let mut inbound_from_pages: HashSet<u32> = HashSet::new();
    let mut mentioned: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
    let mut declared: HashSet<(u32, u32)> = HashSet::new();
    let mut ghosts: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut contradictions = 0u32;
    let mut superseded: BTreeSet<String> = BTreeSet::new();
    let mut unsourced_edges: Vec<UnsourcedEdge> = Vec::new();
    for edge in &graph.edges {
        let (from, to) = (edge.from as usize, edge.to as usize);
        let Some(target) = nodes.get(to) else {
            continue;
        };
        // The one rule (`second_brain_graph::vouched`), asked of every line
        // before any row sorts it by kind.
        if !vouched(edge, target.kind) {
            unsourced_edges.push(UnsourcedEdge {
                from: nodes
                    .get(from)
                    .map(|node| node.id.clone())
                    .unwrap_or_default(),
                to: target.id.clone(),
                kind: Some(edge.kind),
                provenance: Some(edge.provenance),
            });
        }
        match target.kind {
            NodeKind::Ghost => {
                let written = target.id.strip_prefix("ghost:").unwrap_or(&target.id);
                ghosts
                    .entry(written.to_string())
                    .or_default()
                    .insert(nodes[from].id.clone());
                continue;
            }
            NodeKind::Source | NodeKind::CodeFile | NodeKind::CodeSymbol => continue,
            NodeKind::Page => {}
        }
        if Some(from) == index_at {
            indexed.insert(edge.to);
        }
        if !ledger(from) && is_page(from) {
            inbound_from_pages.insert(edge.to);
        }
        match edge.kind {
            EdgeKind::Mentions => {
                mentioned.entry(edge.from).or_default().insert(edge.to);
            }
            typed => {
                declared.insert((edge.from, edge.to));
                if typed == EdgeKind::Contradicts {
                    contradictions = contradictions.saturating_add(1);
                }
                if typed == EdgeKind::Supersedes {
                    superseded.insert(target.id.clone());
                }
            }
        }
    }

    let mut index_gaps = Vec::new();
    let mut orphans = Vec::new();
    let mut missing_frontmatter = Vec::new();
    let mut undeclared_relations = Vec::new();
    let mut named_sources: HashSet<String> = HashSet::new();
    let mut untyped = Vec::new();
    for (at, node) in nodes.iter().enumerate() {
        if node.kind != NodeKind::Page || ledger(at) {
            continue;
        }
        if node.page_type.is_none() {
            untyped.push(node.id.clone());
        }
        if scaffold(at) {
            continue;
        }
        let seat = u32::try_from(at).unwrap_or(u32::MAX);
        let listed = indexed.contains(&seat);
        if !listed {
            index_gaps.push(node.id.clone());
            if !inbound_from_pages.contains(&seat) {
                orphans.push(node.id.clone());
            }
        }
        let known = provenance.get(&node.id);
        let mut missing = Vec::new();
        if !known.is_some_and(|held| held.has_source) {
            missing.push("source".to_string());
        }
        if !known.is_some_and(|held| held.has_ingested_at) {
            missing.push("ingested_at".to_string());
        }
        if !missing.is_empty() {
            missing_frontmatter.push(MissingFrontmatter {
                page: node.id.clone(),
                missing,
            });
        }
        if let Some(targets) = mentioned.get(&seat) {
            // A link to the index or the log is navigation, not a relation a
            // key could name.
            let undeclared: Vec<String> = targets
                .iter()
                .filter(|to| !scaffold(**to as usize) && !declared.contains(&(seat, **to)))
                .map(|to| nodes[*to as usize].id.clone())
                .collect();
            if !undeclared.is_empty() {
                undeclared_relations.push(UndeclaredRelation {
                    page: node.id.clone(),
                    targets: undeclared,
                });
            }
        }
        if let Some(source) = node.source.as_deref() {
            named_sources.extend(raw_mentions(source, MAX_PAGE_LINKS));
        }
    }
    for held in provenance.values() {
        for mention in &held.raw_mentions {
            named_sources.insert(normalize_raw_path(mention));
        }
    }
    untyped.sort();
    let unlogged_raw: Vec<String> = walk_raw(root)
        .into_iter()
        .filter(|item| !named_sources.contains(item))
        .collect();

    VaultLint {
        index_gaps,
        ghost_links: ghosts
            .into_iter()
            .map(|(target, from)| GhostLink {
                target,
                from: from.into_iter().collect(),
            })
            .collect(),
        orphans,
        missing_frontmatter,
        undeclared_relations,
        unlogged_raw,
        unsourced_edges,
        contradictions,
        superseded: superseded.into_iter().collect(),
        untyped,
        merge_candidates: None,
        counts: LintCounts::default(),
        findings: 0,
    }
    .settle()
}

/// `raw/x.md`, however a page spelled it: `./raw/x.md`, `raw/x.md`, or with a
/// trailing sentence mark the body's punctuation left on it.
fn normalize_raw_path(written: &str) -> String {
    written
        .trim()
        .trim_start_matches("./")
        .trim_end_matches(['.', ',', ';', ':', ')', ']'])
        .to_string()
}

/// Every `raw/…` path a body or a `source:` value mentions, bounded by
/// `limit` and normalised, so the two compare. A mention is the path as prose
/// writes it: after a space, a bracket, a quote, a backtick or a list
/// separator (`,` `;` — a block list reads back as `a,b`), up to the next
/// space, closing mark or separator.
#[must_use]
pub fn raw_mentions(body: &str, limit: usize) -> Vec<String> {
    let needle = format!("{RAW_DIR}/");
    let mut held: Vec<String> = Vec::new();
    let mut rest = body;
    while let Some(at) = rest.find(&needle) {
        // `./raw/x.md` is the same path with a dot in front of it.
        let start = if rest[..at].ends_with("./") {
            at - 2
        } else {
            at
        };
        let before = rest[..start].chars().next_back();
        let tail = &rest[at..];
        let end = tail
            .find(|held: char| {
                held.is_whitespace()
                    || matches!(
                        held,
                        ')' | ']' | '`' | '"' | '\'' | '<' | '>' | '|' | ',' | ';'
                    )
            })
            .unwrap_or(tail.len());
        let opens = before.is_none_or(|held| {
            held.is_whitespace()
                || matches!(held, '(' | '[' | '`' | '"' | '\'' | '→' | '←' | ',' | ';')
        });
        if opens {
            let path = normalize_raw_path(&tail[..end]);
            if path.len() > needle.len() && !held.contains(&path) {
                held.push(path);
                if held.len() >= limit {
                    break;
                }
            }
        }
        rest = &tail[end.max(needle.len())..];
    }
    held
}

/// Directory names never entered under `raw/` — the same private folders the
/// wiki walk skips.
const SKIPPED_DIRS: [&str; 3] = [".obsidian", ".trash", ".git"];

/// Every file under `root/raw`, vault-relative with `/` separators, sorted,
/// without the README the setup wrote. Bounded by [`MAX_GRAPH_ENTRIES`] like
/// the wiki walk; past the bound the listing is a part of the inbox.
fn walk_raw(root: &Path) -> Vec<String> {
    let raw = root.join(RAW_DIR);
    let mut found = Vec::new();
    let mut pending = VecDeque::from([raw.clone()]);
    let mut visited = 0;
    'walk: while let Some(directory) = pending.pop_front() {
        let Ok(entries) = fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            visited += 1;
            if visited > MAX_GRAPH_ENTRIES {
                break 'walk;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if kind.is_dir() {
                if !SKIPPED_DIRS.contains(&name) {
                    pending.push_back(entry.path());
                }
                continue;
            }
            if !kind.is_file() {
                continue;
            }
            let path = entry.path();
            let Ok(below) = path.strip_prefix(&raw) else {
                continue;
            };
            let mut id = String::from(RAW_DIR);
            for part in below.components() {
                id.push('/');
                let Some(part) = part.as_os_str().to_str() else {
                    continue;
                };
                id.push_str(part);
            }
            if id == RAW_README_FILE {
                continue;
            }
            found.push(id);
        }
    }
    found.sort();
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::second_brain::WIKI_DIR;
    use crate::second_brain_graph::{GraphCache, MAX_PAGE_BYTES};

    /// A vault set up the way the window sets one up, plus the pages and raw
    /// items named. Paths are vault-relative.
    fn vault(files: &[(&str, &str)]) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        crate::second_brain::setup(root.path()).unwrap();
        for (relative, body) in files {
            let path = root.path().join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, body).unwrap();
        }
        root
    }

    fn lint_of(root: &Path) -> VaultLint {
        GraphCache::new().scan(root, false).lint
    }

    const FULL: &str = "---\nsource: raw/a.md\ningested_at: 2026-09-07T00:00:00+09:00\n---\n";

    #[test]
    fn a_set_up_vault_with_nothing_in_it_is_clean() {
        let root = vault(&[]);
        let lint = lint_of(root.path());
        assert!(lint.is_clean(), "{lint:?}");
        // The scan seats the merge candidates even in an empty vault: zero of
        // them, never "nobody computed it".
        assert_eq!(
            lint.counts,
            LintCounts {
                merge_candidates: Some(0),
                ..LintCounts::default()
            }
        );
        assert_eq!(lint.merge_candidates, Some(Vec::new()));
    }

    #[test]
    fn a_page_the_index_does_not_list_is_a_gap_and_an_unlinked_one_is_an_orphan() {
        let root = vault(&[
            ("wiki/index.md", "# Wiki\n\n- [[listed]]\n- [[hub]]\n"),
            ("wiki/listed.md", &format!("{FULL}listed\n")),
            (
                "wiki/hub.md",
                &format!("{FULL}reaches [[reached]] in prose\n"),
            ),
            ("wiki/reached.md", &format!("{FULL}reached\n")),
            ("wiki/alone.md", &format!("{FULL}alone\n")),
            // A journal line is not a reader's path to a page.
            ("wiki/log.md", "- 2026-09-07 00:00 — raw/a.md → [[alone]]\n"),
        ]);
        let lint = lint_of(root.path());
        assert_eq!(lint.index_gaps, ["wiki/alone.md", "wiki/reached.md"]);
        // `reached` has a page pointing at it; `alone` has only the log.
        assert_eq!(lint.orphans, ["wiki/alone.md"]);
        assert_eq!(lint.counts.index_gaps, 2);
        assert_eq!(lint.counts.orphans, 1);
    }

    #[test]
    fn a_ghost_names_every_page_that_wrote_it() {
        let root = vault(&[
            ("wiki/index.md", "- [[one]]\n- [[two]]\n"),
            ("wiki/one.md", &format!("{FULL}[[never]]\n")),
            (
                "wiki/two.md",
                &format!("{FULL}[[never|again]] and [[also-never]]\n"),
            ),
        ]);
        let lint = lint_of(root.path());
        assert_eq!(
            lint.ghost_links,
            [
                GhostLink {
                    target: "also-never".to_string(),
                    from: vec!["wiki/two.md".to_string()],
                },
                GhostLink {
                    target: "never".to_string(),
                    from: vec!["wiki/one.md".to_string(), "wiki/two.md".to_string()],
                },
            ]
        );
        assert_eq!(lint.counts.ghost_links, 2);
    }

    #[test]
    fn a_missing_key_names_itself_and_the_scaffolding_pages_are_never_asked_for_one() {
        let root = vault(&[
            ("wiki/index.md", "- [[bare]]\n- [[half]]\n- [[full]]\n"),
            ("wiki/bare.md", "no frontmatter\n"),
            ("wiki/half.md", "---\nsource: raw/a.md\n---\nhalf\n"),
            ("wiki/full.md", &format!("{FULL}full\n")),
        ]);
        let lint = lint_of(root.path());
        assert_eq!(
            lint.missing_frontmatter,
            [
                MissingFrontmatter {
                    page: "wiki/bare.md".to_string(),
                    missing: vec!["source".to_string(), "ingested_at".to_string()],
                },
                MissingFrontmatter {
                    page: "wiki/half.md".to_string(),
                    missing: vec!["ingested_at".to_string()],
                },
            ]
        );
    }

    #[test]
    fn a_prose_link_with_no_key_naming_it_is_undeclared_and_a_declared_one_is_not() {
        let root = vault(&[
            ("wiki/index.md", "- [[a]]\n- [[b]]\n- [[c]]\n"),
            (
                "wiki/a.md",
                "---\nsource: raw/a.md\ningested_at: 2026-09-07\nrelated: [[b]]\n---\n\
                 says [[b]] (declared) and [[c]] (not) and [[ghost]]; back to [[index]]\n",
            ),
            ("wiki/b.md", &format!("{FULL}b\n")),
            ("wiki/c.md", &format!("{FULL}c\n")),
        ]);
        let lint = lint_of(root.path());
        assert_eq!(
            lint.undeclared_relations,
            [UndeclaredRelation {
                page: "wiki/a.md".to_string(),
                targets: vec!["wiki/c.md".to_string()],
            }]
        );
        // The index links every page in prose and declares nothing; it is a
        // catalog, not a claim — and a page's link back to it is navigation.
        assert!(
            !lint
                .undeclared_relations
                .iter()
                .any(|held| held.page == WIKI_INDEX_FILE)
        );
        assert!(
            !lint
                .undeclared_relations
                .iter()
                .any(|held| held.targets.iter().any(|to| to == WIKI_INDEX_FILE))
        );
    }

    #[test]
    fn a_raw_item_is_logged_by_a_source_key_or_by_any_page_naming_its_path() {
        let root = vault(&[
            ("raw/by-source.md", "s\n"),
            ("raw/by-log.md", "l\n"),
            ("raw/by-prose.md", "p\n"),
            ("raw/nested/never.md", "n\n"),
            ("wiki/index.md", "- [[page]]\n"),
            (
                "wiki/page.md",
                "---\nsource: raw/by-source.md\ningested_at: 2026-09-07\n---\n\
                 the notes came from `raw/by-prose.md`.\n",
            ),
            (
                "wiki/log.md",
                "- 2026-09-07 00:00 — raw/by-log.md → [[page]]\n",
            ),
        ]);
        let lint = lint_of(root.path());
        assert_eq!(lint.unlogged_raw, ["raw/nested/never.md"]);
        assert_eq!(lint.counts.unlogged_raw, 1);
    }

    /// A page citing several raw files names every one of them, however its
    /// `source:` separates them: `; ` written inline, or a block list this
    /// reader flattens to `a,b` (t-46020).
    #[test]
    fn a_source_naming_several_raw_files_names_every_one_of_them() {
        let root = vault(&[
            ("raw/a.md", "a\n"),
            ("raw/b.md", "b\n"),
            ("raw/c.md", "c\n"),
            ("raw/d.md", "d\n"),
            ("wiki/index.md", "- [[inline]]\n- [[block]]\n"),
            (
                "wiki/inline.md",
                "---\nsource: \"raw/a.md; raw/b.md\"\ningested_at: 2026-09-07\n---\ninline\n",
            ),
            (
                "wiki/block.md",
                "---\nsource:\n  - raw/c.md\n  - raw/d.md\ningested_at: 2026-09-07\n---\nblock\n",
            ),
        ]);
        let lint = lint_of(root.path());
        assert!(lint.unlogged_raw.is_empty(), "{:?}", lint.unlogged_raw);
    }

    /// The index names every page and the log every ingest, so both outgrow
    /// the page bound while still true: a page listed, or a raw file logged,
    /// past [`MAX_PAGE_BYTES`] is still listed and logged (t-46020).
    #[test]
    fn the_index_and_the_log_are_read_past_the_page_bound() {
        let filler = format!("{}\n", "x".repeat(99)).repeat(MAX_PAGE_BYTES / 100 + 1);
        let root = vault(&[
            ("raw/late.md", "late\n"),
            (
                "wiki/index.md",
                &format!("- [[early]]\n{filler}- [[late]]\n"),
            ),
            ("wiki/early.md", &format!("{FULL}early\n")),
            ("wiki/late.md", &format!("{FULL}late\n")),
            (
                "wiki/log.md",
                &format!("{filler}- 2026-10-12 09:00 — raw/late.md → [[late]]\n"),
            ),
        ]);
        let graph = GraphCache::new().scan(root.path(), false);
        assert_eq!(
            graph.truncated, 0,
            "neither ledger is cut at the page bound"
        );
        assert!(
            graph.lint.index_gaps.is_empty(),
            "{:?}",
            graph.lint.index_gaps
        );
        assert!(
            graph.lint.unlogged_raw.is_empty(),
            "{:?}",
            graph.lint.unlogged_raw
        );
    }

    /// A relation value may carry a tail after its link — a heading
    /// (`"[[page]]#절"`) or a note — and it still names the page, not a ghost
    /// spelled with brackets (t-46020).
    #[test]
    fn a_relation_value_with_a_tail_after_its_link_still_names_the_page() {
        let root = vault(&[
            ("wiki/index.md", "- [[a]]\n- [[b]]\n"),
            (
                "wiki/a.md",
                "---\nsource: raw/a.md\ningested_at: 2026-09-07\n\
                 contradicts: \"[[b]]#숨은 탭에서는 칠함이 오지 않는다\"\n\
                 related:\n  - \"[[b]]#둘째-절-제목\"\n---\na answers [[b]]\n",
            ),
            ("wiki/b.md", &format!("{FULL}b\n")),
        ]);
        let lint = lint_of(root.path());
        assert!(lint.ghost_links.is_empty(), "{:?}", lint.ghost_links);
        assert_eq!(lint.contradictions, 1);
        assert!(
            lint.undeclared_relations.is_empty(),
            "{:?}",
            lint.undeclared_relations
        );
    }

    /// A quoted relation value is one scalar, so the commas inside its quotes
    /// are its own: the tail of `"[[b]]의 'x, y, 1,234개' 결정"` is not cut
    /// into ghosts at each comma. Only a quote that opens an item quotes it —
    /// an apostrophe in an unquoted item still leaves its commas as separators
    /// (t-46020).
    #[test]
    fn a_quoted_relation_value_keeps_the_commas_inside_its_quotes() {
        let root = vault(&[
            ("wiki/index.md", "- [[a]]\n- [[b]]\n- [[c]]\n"),
            (
                "wiki/a.md",
                "---\nsource: raw/a.md\ningested_at: 2026-09-07\n\
                 contradicts: \"[[b]]의 'ORM 하나, 표 1,234개' 결정\"\n\
                 related:\n  - \"[[c]]의 「첫 판은 몇 초 만에 끝」(판 1, 회차 2)\"\n\
                 depends_on: [[c]] isn't the whole story, [[b]]\n---\na answers [[b]] and [[c]]\n",
            ),
            ("wiki/b.md", &format!("{FULL}b\n")),
            ("wiki/c.md", &format!("{FULL}c\n")),
        ]);
        let lint = lint_of(root.path());
        assert!(lint.ghost_links.is_empty(), "{:?}", lint.ghost_links);
        assert_eq!(lint.contradictions, 1);
        assert!(
            lint.undeclared_relations.is_empty(),
            "{:?}",
            lint.undeclared_relations
        );
    }

    #[test]
    fn contradictions_and_superseded_pages_are_rows_that_never_fail_the_recipe() {
        let root = vault(&[
            ("wiki/index.md", "- [[new]]\n- [[old]]\n- [[other]]\n"),
            (
                "wiki/new.md",
                "---\nsource: raw/a.md\ningested_at: 2026-09-07\nsupersedes: [[old]]\ncontradicts: [[other]]\n---\n",
            ),
            (
                "wiki/other.md",
                "---\nsource: raw/a.md\ningested_at: 2026-09-07\nsupersedes: [[old]]\n---\n",
            ),
            ("wiki/old.md", &format!("{FULL}old\n")),
        ]);
        let lint = lint_of(root.path());
        assert_eq!(lint.contradictions, 1);
        // Two pages supersede one target: one superseded page.
        assert_eq!(lint.superseded, ["wiki/old.md"]);
        assert_eq!(lint.counts.superseded, 1);
        assert!(lint.is_clean(), "{lint:?}");
    }

    #[test]
    fn raw_mentions_read_paths_out_of_prose_and_leave_punctuation_behind() {
        assert_eq!(
            raw_mentions(
                "from raw/a.md, then (raw/b.md) and `raw/c.md`; see ./raw/d.md.\n\
                 not-a-mention:foo/raw/e.md — 2026-09-07 — raw/f.md → [[page]]",
                10
            ),
            ["raw/a.md", "raw/b.md", "raw/c.md", "raw/d.md", "raw/f.md"]
        );
        assert_eq!(
            raw_mentions("raw/ alone is not a path", 10),
            Vec::<String>::new()
        );
        assert_eq!(raw_mentions("raw/a.md raw/b.md raw/c.md", 2).len(), 2);
    }

    #[test]
    fn the_orphan_count_on_the_graph_is_the_table_s_orphan_count() {
        let root = vault(&[
            ("wiki/index.md", "- [[listed]]\n"),
            ("wiki/listed.md", &format!("{FULL}[[other]]\n")),
            ("wiki/other.md", &format!("{FULL}other\n")),
            ("wiki/alone.md", &format!("{FULL}alone\n")),
        ]);
        let graph = GraphCache::new().scan(root.path(), false);
        assert_eq!(graph.orphans, graph.lint.orphans.len());
        assert_eq!(graph.lint.orphans, ["wiki/alone.md"]);
    }

    /// The fixture the recipe and the window's test both read: one of each
    /// finding, and the expected table beside it. The Rust side pins the
    /// table; the browser side feeds the same file to the health card.
    #[test]
    fn the_fixture_vault_lints_to_exactly_its_expected_table() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/vault-lint");
        let text = fs::read_to_string(fixture.join("expected.json")).expect("expected.json");
        let expected: VaultLint =
            serde_json::from_str(&text).expect("expected.json parses as the lint table");
        let lint = lint_of(&fixture.join("vault"));
        assert_eq!(
            serde_json::to_value(&lint).unwrap(),
            serde_json::to_value(&expected).unwrap(),
            "the fixture vault and fixtures/vault-lint/expected.json disagree"
        );
        assert_eq!(lint.findings, 7);
        assert_eq!(lint.counts.contradictions, 1);
        assert_eq!(lint.counts.superseded, 1);
        // The merge seat is filled by the scan (`second_brain_live`), and a
        // candidate is a proposal: the findings do not move with it.
        assert!(
            lint.counts.merge_candidates.is_some(),
            "the scan seats the merge candidates"
        );
    }

    /// t-5966: a line whose provenance no road vouches for is a finding, by
    /// the ids the graph spells, and moves the recipe's exit.
    #[test]
    fn an_edge_no_road_vouches_for_is_counted_and_fails_the_recipe() {
        use crate::second_brain_graph::{EdgeProvenance, GraphEdge, GraphNode};
        let page = |id: &str| GraphNode {
            page_type: None,
            id: id.to_string(),
            title: id.to_string(),
            tags: Vec::new(),
            kind: NodeKind::Page,
            modified_ms: 0,
            out_links: 0,
            in_links: 0,
            source: None,
            project: None,
            excerpt: String::new(),
            folder: String::new(),
        };
        let line = |from, to, kind, provenance| GraphEdge {
            from,
            to,
            kind,
            provenance,
        };
        let graph = VaultGraph {
            pages: 3,
            nodes: vec![page(WIKI_INDEX_FILE), page("wiki/a.md"), page("wiki/b.md")],
            edges: vec![
                line(0, 1, EdgeKind::Mentions, EdgeProvenance::Inferred),
                line(0, 2, EdgeKind::Mentions, EdgeProvenance::Inferred),
                // Prose cannot write a key: nobody vouches for this.
                line(1, 2, EdgeKind::Related, EdgeProvenance::Inferred),
                // The scanner measures nothing: nor for this.
                line(2, 1, EdgeKind::Mentions, EdgeProvenance::Measured),
                line(1, 2, EdgeKind::Mentions, EdgeProvenance::Inferred),
            ],
            ..VaultGraph::default()
        };
        let root = tempfile::tempdir().unwrap();
        let lint = assess(root.path(), &graph, &HashMap::new());
        assert_eq!(
            lint.unsourced_edges,
            [
                UnsourcedEdge {
                    from: "wiki/a.md".into(),
                    to: "wiki/b.md".into(),
                    kind: Some(EdgeKind::Related),
                    provenance: Some(EdgeProvenance::Inferred),
                },
                UnsourcedEdge {
                    from: "wiki/b.md".into(),
                    to: "wiki/a.md".into(),
                    kind: Some(EdgeKind::Mentions),
                    provenance: Some(EdgeProvenance::Measured),
                },
            ]
        );
        assert_eq!(lint.counts.unsourced_edges, 2);
        // Both pages miss `source`/`ingested_at` (2) and the index lists both,
        // so the only other rows are frontmatter ones; the two lines above
        // are the rest of the findings.
        assert_eq!(
            lint.findings,
            lint.counts.missing_frontmatter + lint.counts.undeclared_relations + 2
        );
        assert!(!lint.is_clean());
    }

    #[test]
    fn the_wiki_dir_constant_is_the_one_the_ids_carry() {
        // A regression guard for the id spelling every list depends on.
        assert!(WIKI_INDEX_FILE.starts_with(WIKI_DIR));
    }

    /// t-43992 unit 2: pages that name no known kind are listed and counted —
    /// the index and the log are ledgers, not pages to type — and the
    /// row is a reading, not a finding: a vault of untyped pages still passes.
    #[test]
    fn pages_without_a_known_type_are_counted_but_do_not_fail_the_lint() {
        const TYPED: &str =
            "---\ntype: entity\nsource: raw/a.md\ningested_at: 2026-09-07T00:00:00+09:00\n---\n";
        const ODD: &str =
            "---\ntype: gotcha\nsource: raw/a.md\ningested_at: 2026-09-07T00:00:00+09:00\n---\n";
        let root = vault(&[
            ("wiki/typed.md", TYPED),
            ("wiki/untyped.md", FULL),
            ("wiki/odd.md", ODD),
            (
                "wiki/index.md",
                "# Wiki\n\n- [[typed]]\n- [[untyped]]\n- [[odd]]\n",
            ),
            ("raw/a.md", "a source\n"),
        ]);
        let lint = lint_of(root.path());
        assert_eq!(lint.untyped, ["wiki/odd.md", "wiki/untyped.md"]);
        assert_eq!(lint.counts.untyped, 2);
        assert!(lint.is_clean(), "{lint:?}");
    }
}
