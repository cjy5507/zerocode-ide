//! Installing the skills this product ships, from the binary itself.
//!
//! `skill.rs` reads and never writes — those are directories the person and
//! their agents own. This module is the one deliberate exception, and it is
//! narrow on purpose: it writes only the skills carried inside this binary
//! (every directory under `skills/`, as `build.rs` lists them), only into the global roots
//! each detected agent actually reads, and only where no copy stands or the copy
//! holds the text of an earlier release (`skill_releases.tsv`). A copy with any
//! other text, a person's edit or somebody else's skill, is left as it is, and
//! the outcome says `Kept`. A skill's reference files (`BundledSkill::files`)
//! are written beside its `SKILL.md`, by the same rule file by file: a release
//! whose reference file alone changed reaches a copy already installed
//! (t-85243), and a reference file with a text no release had stays, named in
//! the outcome's `detail`. An empty reference file is what a full disk left, and
//! reads as gone. Whether the copy as a whole is ours is still read from
//! `SKILL.md` alone: a hand-edited one keeps every file beside it. Each file is
//! put down whole under another name and then takes its own, so a write that
//! stops part way leaves the text that was there.
//!
//! Why the app carries its own copy: the manual road
//! (`skill::skill_install_command`, `npx skills add <repository>`) fetches
//! from a repository not every person can reach, and it needs Node on PATH.
//! The person asked for the install to happen inside the app ("우리 자체에
//! 설치 될 수 있게", 2026-09-02). The npx road stays as the typed fallback.
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::skill::{
    SKILL_FILE, SkillSource, SourceKind, discovery_sources, orchestration_source_ids,
};

/// A skill shipped inside this binary.
#[derive(Debug, Clone, Copy)]
pub struct BundledSkill {
    pub name: &'static str,
    pub content: &'static str,
    /// The reference files `content` points to, as `(file name, text)`:
    /// they are installed beside `SKILL.md`, under the same directory.
    pub files: &'static [(&'static str, &'static str)],
}

// Every skill this build carries, generated from the source directory.
include!(concat!(env!("OUT_DIR"), "/bundled_skills.rs"));

#[cfg(test)]
impl BundledSkill {
    /// `SKILL.md` and its reference files in one text, as a test reads a guide
    /// whose parts moved into files beside it.
    pub(crate) fn whole_text(&self) -> String {
        let mut text = self.content.to_string();
        for (_, file) in self.files {
            text.push('\n');
            text.push_str(file);
        }
        text
    }
}

/// Every text each bundled skill's files have had on main, one line per text,
/// oldest first: `git log --follow --raw` over `skills/<name>/SKILL.md`, as
/// `<name>\t<git blob id>`, and over each reference file, as
/// `<name>/<file>\t<git blob id>`. A file holding one of these texts is an
/// earlier release of ours and is replaced; any other text is kept.
const RELEASES: &str = include_str!("skill_releases.tsv");

/// Skills an earlier build carried and this one does not, each with the name
/// it goes by now where it was renamed. Their lines stay in the release book,
/// which is how [`retire_bundled_skills`] tells a copy an earlier release
/// wrote from a person's own skill of the same name.
const RETIRED_SKILLS: &[(&str, Option<&str>)] = &[
    ("design", None),
    // Claude Code carries a skill of its own called `computer-use`: a pane
    // that asked for ours was given that one (measured 2026-12-20 to 22).
    ("computer-use", Some("zerocode-computer")),
];

#[must_use]
pub fn bundled_skill(name: &str) -> Option<&'static BundledSkill> {
    BUNDLED_SKILLS
        .iter()
        .find(|skill| skill.name == name.trim())
}

/// What happened at one agent's root.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum InstallState {
    /// The file was written (new, or an older copy of ours replaced).
    Written,
    /// The same bytes were already there.
    Unchanged,
    /// A file that is not ours sits there; it was left untouched.
    Kept,
    /// No root is known for the agent, or the write failed.
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SkillInstallOutcome {
    pub agent: String,
    pub label: String,
    /// The `SKILL.md` the outcome is about; empty when no root is known.
    pub path: PathBuf,
    pub state: InstallState,
    /// Why, when the state needs a reason.
    pub detail: String,
}

/// What one copy of a bundled skill is, read against every text this product
/// has shipped for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum CopyState {
    /// The same bytes this build carries.
    Current,
    /// The text of an earlier release: ours, and replaced by an install.
    Stale,
    /// Any other text: a person's edit, or somebody else's skill of the same
    /// name. Never written over.
    Edited,
    /// No copy there.
    Missing,
}

/// One copy of a bundled skill, in one root an agent reads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SkillCopy {
    pub agent: String,
    pub label: String,
    /// The `SKILL.md` the copy is, or would be.
    pub path: PathBuf,
    pub state: CopyState,
}

/// The declared global root an agent reads. Existing private roots are reused;
/// a shared root is accepted only when the capability table names that location.
/// An unknown agent has no install root and cannot cause a write.
#[must_use]
pub fn install_root<'a>(agent: &str, sources: &'a [SkillSource]) -> Option<&'a SkillSource> {
    if let Some(own) = sources
        .iter()
        .find(|source| source.kind == SourceKind::Home && source.owner.as_deref() == Some(agent))
    {
        return Some(own);
    }
    if let Some(relative) = crate::skill::install_target(agent).and_then(|target| target.extra_home)
        && let Some(shared) = sources
            .iter()
            .find(|source| source.kind == SourceKind::Home && source.path.ends_with(relative))
    {
        return Some(shared);
    }
    orchestration_source_ids(agent).iter().find_map(|id| {
        sources.iter().find(|source| {
            source.id == *id && source.kind == SourceKind::Home && source.owner.is_some()
        })
    })
}

/// The agent's own home root: the directory its skills folder sits in.
///
/// Named here rather than derived at each caller because two different things
/// are written into it now — the bundled skills below, and the second brain's
/// global guide block (`second_brain::guide_targets`) — and a second answer to
/// "where does this agent live" is how those two would land in different
/// directories for the same agent.
#[must_use]
pub fn agent_home(agent: &str, sources: &[SkillSource]) -> Option<PathBuf> {
    install_root(agent, sources)?
        .path
        .parent()
        .map(Path::to_path_buf)
}

/// Every home `agent` reads: its own under the person's home, then each home
/// a window launches it into, from `launched` as `(agent id, home)`.
///
/// A Claude pane in the window runs with `CLAUDE_CONFIG_DIR` at an app-owned
/// home and never reads `~/.claude`; a Codex pane runs with its own
/// `CODEX_HOME`. Written under the person's home alone, the bundled skills and
/// the second brain's guide block never reached those panes (t-55424).
#[must_use]
pub fn agent_homes(
    agent: &str,
    sources: &[SkillSource],
    launched: &[(String, PathBuf)],
) -> Vec<PathBuf> {
    let mut homes: Vec<PathBuf> = agent_home(agent, sources).into_iter().collect();
    for (id, home) in launched {
        if id == agent && !homes.contains(home) {
            homes.push(home.clone());
        }
    }
    homes
}

/// One skills folder an install puts a skill into, and how.
struct Root {
    dir: PathBuf,
    /// The store's skills folder, when the skill stands in `dir` as a link to
    /// the store's copy rather than as a copy of its own.
    link_to: Option<PathBuf>,
}

/// The skills folder of each home [`agent_homes`] names — or, for an agent
/// that reads the common store by itself while the store stands
/// ([`crate::library`]), the store alone. A copy in the agent's own folder
/// beside the store's would be the same skill listed twice, and the window's
/// store keeper moves a folder there into the store anyway.
///
/// An agent that follows a link in its own folder and does not read the store
/// by itself ([`crate::library::agents::LibraryAgent::links_into_store`])
/// keeps its folders, and the skill stands in each as a link to the store's
/// one copy — while the store stands, as the rule above.
fn skill_roots(
    agent: &str,
    sources: &[SkillSource],
    launched: &[(String, PathBuf)],
    store: Option<&Path>,
) -> Vec<Root> {
    if let Some(store) = store.filter(|_| reads_the_store(agent)) {
        return vec![Root {
            dir: store.to_path_buf(),
            link_to: None,
        }];
    }
    let link_to = store
        .filter(|_| links_into_store(agent))
        .map(Path::to_path_buf);
    agent_homes(agent, sources, launched)
        .into_iter()
        .map(|home| Root {
            dir: home.join("skills"),
            link_to: link_to.clone(),
        })
        .collect()
}

/// Whether `agent`'s own folders hold a shipped skill as a link to the
/// store's copy.
fn links_into_store(agent: &str) -> bool {
    crate::library::agents::agent(agent).is_some_and(|known| known.links_into_store())
}

/// Whether `agent` reads the common store whatever launched it. Claude Code
/// reads it only through the window's own home, which is that home's
/// business; zo only in the window's terminals, so its own folder keeps its
/// copy for a terminal outside the window.
fn reads_the_store(agent: &str) -> bool {
    crate::library::agents::agent(agent)
        .is_some_and(|known| known.skills.reads_the_store_everywhere())
}

/// The common store's skills folder when it has been made — asked once, as a
/// call starts: a store an install makes part way through does not move the
/// agents after it.
fn standing_store(sources: &[SkillSource]) -> Option<PathBuf> {
    let store = sources.iter().find(|source| source.id == "home-agents")?;
    store.path.is_dir().then(|| store.path.clone())
}

/// The id `git hash-object` prints for these bytes.
fn git_blob_id(bytes: &[u8]) -> String {
    use sha1::{Digest, Sha1};
    let mut hasher = Sha1::new();
    hasher.update(format!("blob {}\0", bytes.len()));
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Whether `blob` is a text `name` has shipped with.
fn released(name: &str, blob: &str) -> bool {
    RELEASES
        .lines()
        .any(|line| line.split_once('\t') == Some((name, blob)))
}

/// What the bytes of one installed file are, against the text this build
/// carries and the lines `book_name` has in the release book. Only an earlier
/// release is ours to replace: the rule before this one (the frontmatter names
/// the skill and the body says "ZeroCode") also matched a copy somebody had
/// edited, and wrote over it.
fn text_state(book_name: &str, carried: &str, bytes: &[u8]) -> CopyState {
    if bytes == carried.as_bytes() {
        CopyState::Current
    } else if released(book_name, &git_blob_id(bytes)) {
        CopyState::Stale
    } else {
        CopyState::Edited
    }
}

/// Whether the folder `dir` is a copy this build or an earlier release of it
/// shipped under `name`, whole (`folder_is_ours`): the window's own copy,
/// which the common store keeps one of and never asks the person about. A
/// folder whose `SKILL.md` is ours but that holds a file a person added or
/// changed is theirs. The installer and the store's keeper judge by this one
/// rule.
#[must_use]
pub fn ships_this_folder(name: &str, dir: &Path) -> bool {
    bundled_skill(name).is_some_and(|skill| folder_is_ours(skill, dir))
}

fn copy_state(skill: &BundledSkill, bytes: &[u8]) -> CopyState {
    text_state(skill.name, skill.content, bytes)
}

/// Every copy of one bundled skill the detected agents read, and what each
/// copy is. Read only.
///
/// # Errors
/// The name is not a skill this build carries.
pub fn bundled_copies(
    name: &str,
    home: &Path,
    launched: &[(String, PathBuf)],
    detected: &[(String, String)],
) -> Result<Vec<SkillCopy>, String> {
    let skill = bundled_skill(name)
        .ok_or_else(|| format!("{name}: 이 빌드가 담고 있는 스킬이 아닙니다"))?;
    let sources = discovery_sources(home, &[]);
    let store = standing_store(&sources);
    let mut copies: Vec<SkillCopy> = Vec::new();
    for (agent, label) in detected {
        for root in skill_roots(agent, &sources, launched, store.as_deref()) {
            let dir = root.dir.join(skill.name);
            let path = dir.join(SKILL_FILE);
            // Two agents that read one root (claude and openclaude, or the
            // shared `.agents` home) hold one copy there, not two.
            if copies.iter().any(|copy| copy.path == path) {
                continue;
            }
            copies.push(SkillCopy {
                agent: agent.clone(),
                label: label.clone(),
                path,
                state: copy_in(skill, &dir),
            });
        }
    }
    Ok(copies)
}

/// What the copy of `skill` in the folder `dir` is.
fn copy_in(skill: &BundledSkill, dir: &Path) -> CopyState {
    match std::fs::read(dir.join(SKILL_FILE)) {
        Ok(bytes) => match copy_state(skill, &bytes) {
            // Our text with a reference file gone or an earlier
            // release's is an incomplete install, and an install
            // completes it.
            CopyState::Current if !references_to_write(skill, dir).is_empty() => CopyState::Stale,
            state => state,
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => CopyState::Missing,
        // A plain file where the skill's folder should stand, or a
        // copy that cannot be read: not ours to touch either way.
        Err(_) => CopyState::Edited,
    }
}

/// Install one bundled skill for every detected agent, in every root it
/// reads. `detected` is `(agent id, label)` in the picker's order; the
/// outcomes keep that order, one for each root.
///
/// # Errors
/// The name is not a skill this build carries.
pub fn install_bundled_skill(
    name: &str,
    home: &Path,
    launched: &[(String, PathBuf)],
    detected: &[(String, String)],
) -> Result<Vec<SkillInstallOutcome>, String> {
    install_bundled_into(name, home, launched, detected, None)
}

/// [`install_bundled_skill`], into every root it reads — or, with `only`,
/// into just the roots whose `SKILL.md` place `only` names. A root left out
/// is not touched and has no outcome, and neither has an agent with no root.
fn install_bundled_into(
    name: &str,
    home: &Path,
    launched: &[(String, PathBuf)],
    detected: &[(String, String)],
    only: Option<&BTreeSet<PathBuf>>,
) -> Result<Vec<SkillInstallOutcome>, String> {
    let skill = bundled_skill(name)
        .ok_or_else(|| format!("{name}: 이 빌드가 담고 있는 스킬이 아닙니다"))?;
    let sources = discovery_sources(home, &[]);
    let store = standing_store(&sources);
    let mut outcomes = Vec::new();
    // The store's own copy, written once, before the first link to it.
    let mut stored: Option<SkillInstallOutcome> = None;
    for (agent, label) in detected {
        let roots = skill_roots(agent, &sources, launched, store.as_deref());
        if roots.is_empty() && only.is_none() {
            outcomes.push(SkillInstallOutcome {
                agent: agent.clone(),
                label: label.clone(),
                path: PathBuf::new(),
                state: InstallState::Failed,
                detail: "이 에이전트가 읽는 스킬 폴더를 모릅니다".to_string(),
            });
        }
        for root in roots {
            let place = root.dir.join(skill.name).join(SKILL_FILE);
            if only.is_some_and(|only| !only.contains(&place)) {
                continue;
            }
            outcomes.push(match &root.link_to {
                Some(store) => {
                    install_linked(skill, agent, label, &root.dir, store, only, &mut stored)
                }
                None => install_one(skill, agent, label, &root.dir),
            });
        }
    }
    Ok(outcomes)
}

/// Put every skill this build carries where a detected agent reads skills
/// and nothing stands yet — without a press, once for each place: on the
/// first run, for an agent found later, and for a skill a later release
/// adds (t-113689: 「윈도우에서 설치 했는데 동봉스킬도 없고 전부 없던데」) — and
/// bring a copy an earlier release wrote, which nobody touched since, up to
/// this build (`untouched_earlier_release`).
///
/// `seeded` holds every `SKILL.md` place a seed has looked at before, kept
/// by the caller between runs. An empty place in it is not written here
/// again, so a skill the person took out stays out, and every place this
/// seed looks at goes into it — except one whose first write failed, which
/// the next seed tries again. The store's place goes in once the skill
/// stands there, whether or not an agent that reads the store by itself is
/// installed. A copy somebody changed is left for the person, and a text
/// that is not ours is never written over. Until 2026-12-08 an earlier
/// release's copy waited for the person's press of 「고쳐 쓰기」 too
/// (t-55424); that day the coordinator chose that the seed writes it
/// (t-164361). Writes follow [`install_bundled_skill`]'s roads, the store's
/// links included.
///
/// A place is judged by the folder it is (t-164704, the review of
/// t-164361). The common store's copy, which every link of ours shows, is
/// judged as a place of its own, and a link's road writes it only when it
/// is due; a place that reaches the store's folder — a link of ours, the
/// window's Claude home, though nothing stands there — is due only when the
/// store's copy is due too. A skill folder that is a link to anywhere else
/// is somebody's, and the seed never writes through it.
///
/// A renamed skill (`RETIRED_SKILLS`) stays out where the person took it out
/// under its old name. So a seed goes before [`retire_bundled_skills`], which
/// empties the old places itself.
pub fn seed_bundled_skills(
    home: &Path,
    launched: &[(String, PathBuf)],
    detected: &[(String, String)],
    seeded: &mut BTreeSet<PathBuf>,
) -> Vec<SkillInstallOutcome> {
    for (old, new) in RETIRED_SKILLS {
        let Some(new) = new else { continue };
        let taken_out: Vec<PathBuf> = seeded
            .iter()
            .filter(|place| !place.exists())
            .filter_map(|place| place.parent().filter(|dir| dir.ends_with(old)))
            .map(|dir| dir.with_file_name(new).join(SKILL_FILE))
            .collect();
        seeded.extend(taken_out);
    }
    let mut outcomes = Vec::new();
    for skill in BUNDLED_SKILLS {
        let Ok(copies) = bundled_copies(skill.name, home, launched, detected) else {
            continue;
        };
        let due_at = |dir: &Path, state: CopyState, place: &Path| match state {
            CopyState::Missing => !seeded.contains(place),
            CopyState::Stale => untouched_earlier_release(skill, dir),
            CopyState::Current | CopyState::Edited => false,
        };
        let store = standing_store(&discovery_sources(home, &[])).map(|store| {
            let dir = store.join(skill.name);
            let place = dir.join(SKILL_FILE);
            let due = !live_link(&dir) && due_at(&dir, copy_in(skill, &dir), &place);
            (dir, place, due)
        });
        let mut due: BTreeSet<PathBuf> = copies
            .iter()
            .filter(|copy| {
                copy.path.parent().is_some_and(|dir| match &store {
                    Some((in_store, _, store_due)) if is_the_stores(dir, in_store) => {
                        *store_due && due_at(dir, copy.state, &copy.path)
                    }
                    _ => !live_link(dir) && due_at(dir, copy.state, &copy.path),
                })
            })
            .map(|copy| copy.path.clone())
            .collect();
        if let Some((_, place, true)) = &store {
            due.insert(place.clone());
        }
        let mut failed = BTreeSet::new();
        if !due.is_empty() {
            match install_bundled_into(skill.name, home, launched, detected, Some(&due)) {
                Ok(written) => {
                    failed.extend(
                        written
                            .iter()
                            .filter(|outcome| outcome.state == InstallState::Failed)
                            .map(|outcome| outcome.path.clone()),
                    );
                    outcomes.extend(written);
                }
                Err(_) => failed.clone_from(&due),
            }
        }
        seeded.extend(
            copies
                .into_iter()
                .map(|copy| copy.path)
                .filter(|place| !failed.contains(place)),
        );
        seeded.extend(
            store
                .map(|(_, place, _)| place)
                .filter(|place| place.is_file()),
        );
    }
    outcomes
}

/// Take out the copies of the skills this build no longer carries
/// (`RETIRED_SKILLS`), and answer the places taken out. Only a copy an
/// earlier release wrote and nobody touched since goes
/// (`untouched_earlier_release`), and with it the links of ours that show
/// it. A copy a person changed, a skill of theirs under the same name, and a
/// link to anywhere but the common store stay — and so does every link to a
/// store's copy that stays.
///
/// A renamed skill's old copy goes only where the new name is read: a copy
/// stands under it in that skills folder (`stands_in`), or the folder's
/// agents all read the store by themselves and the new copy stands there.
/// The store's old copy and its links go together, once the store and the
/// folder of every such link hold the new name, and no other road to the
/// store's folder takes it out. So one place that cannot be written keeps
/// the store's old copy until the new name stands there. All of it is read
/// from what stands, not from what a seed reported: the window may stop
/// between the two.
///
/// Every home [`agent_homes`] names is looked at, the store standing or not:
/// an agent that reads the common store may still hold a copy from before the
/// store was made.
pub fn retire_bundled_skills(
    home: &Path,
    launched: &[(String, PathBuf)],
    detected: &[(String, String)],
) -> Vec<PathBuf> {
    let sources = discovery_sources(home, &[]);
    let store = sources
        .iter()
        .find(|source| source.id == "home-agents")
        .map(|source| source.path.clone());
    // Each skills folder, and whether every agent that reads it reads the
    // common store by itself too.
    let mut roots: BTreeMap<PathBuf, bool> = BTreeMap::new();
    for (agent, _) in detected {
        for home in agent_homes(agent, &sources, launched) {
            *roots.entry(home.join("skills")).or_insert(true) &= reads_the_store(agent);
        }
    }
    let mut gone = Vec::new();
    for &(name, new) in RETIRED_SKILLS {
        // Nothing is carried for the name, so only a text the release book
        // holds reads as ours.
        let retired = BundledSkill {
            name,
            content: "",
            files: &[],
        };
        let new = new.and_then(bundled_skill);
        let reads_new = |skills: &Path| new.is_none_or(|new| stands_in(new, skills));
        let store_reads_new = store.as_deref().is_some_and(reads_new);
        let mut take_out = |dir: &Path| {
            if !live_link(dir)
                && untouched_earlier_release(&retired, dir)
                && std::fs::remove_dir_all(dir).is_ok()
            {
                gone.push(dir.to_path_buf());
            }
        };
        let in_store = store.as_ref().map(|store| store.join(name));
        if let Some(in_store) = &in_store {
            // The store's copy before the links that show it: a run stopped
            // between the two leaves dead links, which the next one knows by
            // where they point.
            let links: Vec<(&PathBuf, PathBuf)> = roots
                .keys()
                .map(|root| (root, root.join(name)))
                .filter(|(_, dir)| {
                    std::fs::read_link(dir)
                        .is_ok_and(|target| target == *in_store || same_folder(dir, in_store))
                })
                .collect();
            if store_reads_new && links.iter().all(|(root, _)| reads_new(root)) {
                take_out(in_store);
            }
            if std::fs::symlink_metadata(in_store).is_err() {
                for (_, link) in links {
                    let _ = std::fs::remove_file(link);
                }
            }
        }
        for (root, &reads_store) in &roots {
            let dir = root.join(name);
            // A renamed skill's copy in the store was judged above, with its
            // links.
            if new.is_some()
                && in_store
                    .as_ref()
                    .is_some_and(|in_store| same_folder(&dir, in_store))
            {
                continue;
            }
            if reads_new(root) || (reads_store && store_reads_new) {
                take_out(&dir);
            }
        }
    }
    gone
}

/// Whether the skills folder `skills` holds `skill` under its name: a folder
/// there, reached through a link or not, with a copy of any text in it.
fn stands_in(skill: &BundledSkill, skills: &Path) -> bool {
    let dir = skills.join(skill.name);
    dir.is_dir() && copy_in(skill, &dir) != CopyState::Missing
}

/// Whether the copy in `dir` is one an earlier release wrote and nobody
/// touched since: every file in it is a text a release shipped for `skill`
/// ([`folder_is_ours`]), and its `SKILL.md` or a reference file holds an
/// earlier release's. Judged by what stands, so a copy that only lacks a
/// file a person took out is theirs to fill (t-164361).
fn untouched_earlier_release(skill: &BundledSkill, dir: &Path) -> bool {
    let earlier = |name: &str, book: &str, carried: &str| {
        std::fs::read(dir.join(name))
            .is_ok_and(|bytes| text_state(book, carried, &bytes) == CopyState::Stale)
    };
    folder_is_ours(skill, dir)
        && (earlier(SKILL_FILE, skill.name, skill.content)
            || skill
                .files
                .iter()
                .any(|(name, carried)| earlier(name, &format!("{}/{name}", skill.name), carried)))
}

/// Put the store's copy of `skill` where `root` should hold it, as a link.
///
/// The store takes the skill first (once per install, `stored`), by the copy
/// rule: a store whose copy is somebody's text keeps it, and the link shows
/// the agent that text — the one every other agent reads. A seed (`only`)
/// writes the store's copy only when its own place is due
/// ([`seed_bundled_skills`]), so one a person changed stays as it is though
/// this agent's copy is due (t-164704). A store that cannot hold the skill
/// leaves the agent a copy of its own instead. What already stands in
/// `root`:
///
/// - the store's own folder (the window's Claude home is a link to the
///   store, so its skills are the store's): what the store's install did;
/// - nothing, or a link whose target is gone: a link to the store's, or a
///   copy where a link cannot be made;
/// - a link that reaches the store's: what the store's install did;
/// - a folder holding nothing but texts this build or an earlier release
///   shipped for the skill ([`folder_is_ours`]): ours — it gives way to a
///   link in one exchange of names ([`swap_for_link`]), so the name never
///   stands empty; where the names cannot be exchanged it stays a copy,
///   kept the store's text;
/// - a link to somewhere else that stands, or any other folder (a person's
///   edit, a file they added): as a copy is treated — written through or
///   brought up where its files are ours, kept where they are somebody's
///   ([`install_one`]). A person's edit is never replaced by a link;
/// - a plain file: somebody's, kept.
///
/// What a swap cut short left beside the skills folder is settled first
/// ([`settle_left_swap`]).
fn install_linked(
    skill: &BundledSkill,
    agent: &str,
    label: &str,
    root: &Path,
    store: &Path,
    only: Option<&BTreeSet<PathBuf>>,
    stored: &mut Option<SkillInstallOutcome>,
) -> SkillInstallOutcome {
    let in_store = store.join(skill.name);
    let store_did = stored
        .get_or_insert_with(|| {
            let place = in_store.join(SKILL_FILE);
            if only.is_some_and(|only| !only.contains(&place)) {
                SkillInstallOutcome {
                    agent: agent.to_string(),
                    label: label.to_string(),
                    path: place,
                    state: InstallState::Kept,
                    detail: "공통 저장소의 사본을 그대로 두었습니다".to_string(),
                }
            } else {
                install_one(skill, agent, label, store)
            }
        })
        .clone();
    if !in_store.join(SKILL_FILE).is_file() {
        return install_one(skill, agent, label, root);
    }
    let dir = root.join(skill.name);
    let outcome = |state: InstallState, detail: String| SkillInstallOutcome {
        agent: agent.to_string(),
        label: label.to_string(),
        path: dir.join(SKILL_FILE),
        state,
        detail,
    };
    let Some(swap) = swap_folder(root) else {
        return install_one(skill, agent, label, root);
    };
    settle_left_swap(skill, &swap, &dir);
    if same_folder(&dir, &in_store) {
        return outcome(store_did.state, store_did.detail);
    }
    match std::fs::symlink_metadata(&dir) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            match std::fs::create_dir_all(root).and_then(|()| link_into(&in_store, &swap, &dir)) {
                Ok(()) => outcome(
                    InstallState::Written,
                    "공통 저장소의 스킬로 링크했습니다".to_string(),
                ),
                Err(_) => install_one(skill, agent, label, root),
            }
        }
        Err(error) => outcome(InstallState::Failed, error.to_string()),
        Ok(meta) if meta.file_type().is_symlink() && !dir.exists() => {
            match link_into(&in_store, &swap, &dir) {
                Ok(()) => outcome(
                    InstallState::Written,
                    "끊어진 링크를 공통 저장소의 스킬 링크로 바꿨습니다".to_string(),
                ),
                Err(_) => install_one(skill, agent, label, root),
            }
        }
        Ok(meta) if meta.is_dir() && folder_is_ours(skill, &dir) => {
            let said = "사본을 공통 저장소의 스킬 링크로 바꿨습니다";
            match swap_for_link(&in_store, &swap, &dir) {
                Ok(None) => outcome(InstallState::Written, said.to_string()),
                Ok(Some(left)) => outcome(
                    InstallState::Written,
                    format!("{said} · 옛 사본을 지우지 못했습니다: {}", left.display()),
                ),
                // A system or a disk that cannot exchange two names in one
                // step: the copy stays, kept the store's text.
                Err(_) => install_one(skill, agent, label, root),
            }
        }
        Ok(meta) if meta.file_type().is_symlink() || meta.is_dir() => {
            install_one(skill, agent, label, root)
        }
        Ok(_) => outcome(
            InstallState::Kept,
            "스킬 폴더 자리에 다른 파일이 있어 그대로 두었습니다".to_string(),
        ),
    }
}

/// The file Finder leaves in a folder a person opened: nobody's text, and
/// not a reason to keep a copy of ours.
const FINDER_FILE: &str = ".DS_Store";

/// Whether `dir` holds nothing but texts this build or an earlier release
/// shipped for `skill`: its `SKILL.md` current or of an earlier release
/// (`skill_releases.tsv`), and every other file a reference file of the skill
/// in a text of this build or an earlier one — or empty, what a full disk
/// left. A file of any other text or name, a folder or a link inside, or a
/// file that cannot be read, is somebody's, and the folder is not ours to
/// replace. Finder's own file ([`FINDER_FILE`]) is no one's.
fn folder_is_ours(skill: &BundledSkill, dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    let mut holds_the_skill = false;
    for entry in entries {
        let Ok(entry) = entry else {
            return false;
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == FINDER_FILE {
            continue;
        }
        if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            return false;
        }
        let Ok(bytes) = std::fs::read(entry.path()) else {
            return false;
        };
        let ours = if name == SKILL_FILE {
            holds_the_skill = true;
            matches!(
                copy_state(skill, &bytes),
                CopyState::Current | CopyState::Stale
            )
        } else {
            let carried = skill
                .files
                .iter()
                .find(|(file, _)| *file == name)
                .map_or("", |(_, text)| *text);
            bytes.is_empty()
                || matches!(
                    text_state(&format!("{}/{name}", skill.name), carried, &bytes),
                    CopyState::Current | CopyState::Stale
                )
        };
        if !ours {
            return false;
        }
    }
    holds_the_skill
}

/// The folder a link is made in before it takes a skill's name, and where
/// the copy it replaces lands: beside the skills folder, never in it, so no
/// agent that reads a skills folder one level deep (zo, Claude Code) takes
/// what a cut-short swap left for a skill; and on the skills folder's own
/// disk, so a name moves between the two in one step. Emptied and removed
/// after each step; `None` for a skills folder with no folder above it.
const SWAP_FOLDER: &str = ".zerocode-skill-swap";

fn swap_folder(root: &Path) -> Option<PathBuf> {
    root.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(|parent| parent.join(SWAP_FOLDER))
}

/// Put a link to `target` where the folder `dir` stands, in one exchange of
/// the two names: the link is made in `swap`, and the exchange leaves the
/// link at `dir` and the copy in `swap` at once — there is no moment when
/// `dir` names nothing. The copy is then removed; the answer names it when it
/// would not go. Any step that fails before the exchange leaves the copy
/// where it was and nothing in `swap`.
fn swap_for_link(target: &Path, swap: &Path, dir: &Path) -> io::Result<Option<PathBuf>> {
    let staged = staged_in(swap, dir);
    std::fs::create_dir_all(swap)?;
    make_link(target, &staged).inspect_err(|_| {
        let _ = std::fs::remove_dir(swap);
    })?;
    if let Err(error) = exchange(&staged, dir) {
        let _ = std::fs::remove_file(&staged);
        let _ = std::fs::remove_dir(swap);
        return Err(error);
    }
    if std::fs::remove_dir_all(&staged).is_err() {
        return Ok(Some(staged));
    }
    let _ = std::fs::remove_dir(swap);
    Ok(None)
}

/// Make `at` — nothing, or a dead link — a link to `target`: made in `swap`
/// and moved to the name in one step.
fn link_into(target: &Path, swap: &Path, at: &Path) -> io::Result<()> {
    let staged = staged_in(swap, at);
    std::fs::create_dir_all(swap)?;
    let made = make_link(target, &staged).and_then(|()| {
        std::fs::rename(&staged, at).inspect_err(|_| {
            let _ = std::fs::remove_file(&staged);
        })
    });
    let _ = std::fs::remove_dir(swap);
    made
}

fn staged_in(swap: &Path, dir: &Path) -> PathBuf {
    swap.join(dir.file_name().unwrap_or_default())
}

/// What a swap cut short — the process stopped — left for this skill in
/// `swap`: a link never exchanged goes; a copy the exchange put there goes
/// when it is ours ([`folder_is_ours`]), and comes back to its name when that
/// name stands empty. A copy of anybody else's text stays where it is.
fn settle_left_swap(skill: &BundledSkill, swap: &Path, dir: &Path) {
    let staged = staged_in(swap, dir);
    match std::fs::symlink_metadata(&staged) {
        Ok(meta) if meta.file_type().is_symlink() => {
            let _ = std::fs::remove_file(&staged);
        }
        Ok(meta) if meta.is_dir() => {
            if std::fs::symlink_metadata(dir).is_err() {
                let _ = std::fs::rename(&staged, dir);
            } else if folder_is_ours(skill, &staged) {
                let _ = std::fs::remove_dir_all(&staged);
            }
        }
        _ => {}
    }
    let _ = std::fs::remove_dir(swap);
}

/// Whether `a` and `b` are one folder, by where each really is.
fn same_folder(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// Whether a skill's folder `dir` is the store's folder `in_store`: the same
/// folder, or its name in a skills folder that is the store (the window's
/// Claude home), where nothing may stand yet.
fn is_the_stores(dir: &Path, in_store: &Path) -> bool {
    same_folder(dir, in_store)
        || dir
            .parent()
            .zip(in_store.parent())
            .is_some_and(|(skills, store)| same_folder(skills, store))
}

/// Whether `dir` is itself a link that reaches something. On Windows a
/// junction is one too: `std` reads every name-surrogate reparse point, a
/// symbolic link or a junction, as a link (`FileType::is_symlink`, Rust
/// 1.94), and `canonicalize` resolves both.
fn live_link(dir: &Path) -> bool {
    std::fs::symlink_metadata(dir).is_ok_and(|meta| meta.file_type().is_symlink()) && dir.exists()
}

/// Exchange two names in one step: each then names what the other did.
#[cfg(target_os = "macos")]
fn exchange(a: &Path, b: &Path) -> io::Result<()> {
    let (a, b) = (c_path(a)?, c_path(b)?);
    // SAFETY: both are NUL-terminated paths that outlive the call.
    let said = unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_SWAP) };
    if said == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(target_os = "linux")]
fn exchange(a: &Path, b: &Path) -> io::Result<()> {
    let (a, b) = (c_path(a)?, c_path(b)?);
    // SAFETY: both are NUL-terminated paths that outlive the call.
    let said = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            a.as_ptr(),
            libc::AT_FDCWD,
            b.as_ptr(),
            libc::RENAME_EXCHANGE,
        )
    };
    if said == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// No exchange of names here: a copy stays a copy.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn exchange(_a: &Path, _b: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "names are not exchanged on this system",
    ))
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn c_path(path: &Path) -> io::Result<std::ffi::CString> {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))
}

#[cfg(unix)]
fn make_link(target: &Path, at: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, at)
}

/// Windows makes no link here: [`links_into_store`] is false there, and an
/// agent keeps a copy.
#[cfg(not(unix))]
fn make_link(_target: &Path, _at: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "links are not made on this system",
    ))
}

fn install_one(skill: &BundledSkill, agent: &str, label: &str, root: &Path) -> SkillInstallOutcome {
    let outcome = |path: PathBuf, state: InstallState, detail: String| SkillInstallOutcome {
        agent: agent.to_string(),
        label: label.to_string(),
        path,
        state,
        detail,
    };
    let dir = root.join(skill.name);
    let path = dir.join(SKILL_FILE);
    // A plain file where the skill's directory should stand is somebody
    // else's: reading "<file>/SKILL.md" would only say "not a directory".
    if let Standing::Other = standing_of(&dir) {
        return outcome(
            path,
            InstallState::Kept,
            "스킬 폴더 자리에 다른 파일이 있어 그대로 두었습니다".to_string(),
        );
    }
    match std::fs::read(&path) {
        Ok(existing) => match copy_state(skill, &existing) {
            CopyState::Current => complete_references(skill, &dir, path, outcome),
            CopyState::Stale => write_skill(&dir, &path, skill, outcome),
            CopyState::Edited | CopyState::Missing => outcome(
                path,
                InstallState::Kept,
                "다른 파일이 이미 있어 그대로 두었습니다".to_string(),
            ),
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            write_skill(&dir, &path, skill, outcome)
        }
        Err(error) => outcome(path, InstallState::Failed, error.to_string()),
    }
}

/// What one reference file of `skill` is in `dir`. A file that cannot be read
/// is not ours to touch. An empty one holds nothing of anybody's: a write that
/// ran out of disk leaves one, and no install would mend it if it read as a
/// person's edit.
fn reference_state(skill: &BundledSkill, dir: &Path, name: &str, carried: &str) -> CopyState {
    match std::fs::read(dir.join(name)) {
        Ok(bytes) => match text_state(&format!("{}/{name}", skill.name), carried, &bytes) {
            CopyState::Edited if bytes.is_empty() => CopyState::Missing,
            state => state,
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => CopyState::Missing,
        Err(_) => CopyState::Edited,
    }
}

/// The reference files of `skill` an install writes into `dir`: the ones gone
/// and the ones holding an earlier release's text.
fn references_to_write(
    skill: &BundledSkill,
    dir: &Path,
) -> Vec<&'static (&'static str, &'static str)> {
    skill
        .files
        .iter()
        .filter(|(name, carried)| {
            matches!(
                reference_state(skill, dir, name, carried),
                CopyState::Missing | CopyState::Stale
            )
        })
        .collect()
}

/// Where the whole new text of `path` is put before it takes that name.
fn whole_write_scratch(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
    path.with_file_name(format!(".{name}.{}.tmp", std::process::id()))
}

/// The file a write to `path` lands in: through any link standing there, as
/// a plain write goes, and a rename would replace the link instead.
fn through_links(path: &Path) -> PathBuf {
    let mut at = path.to_path_buf();
    // The bound is a loop of links, which `read` has already refused.
    for _ in 0..32 {
        let Ok(next) = std::fs::read_link(&at) else {
            break;
        };
        at = at
            .parent()
            .map_or_else(|| next.clone(), |dir| dir.join(&next));
    }
    at
}

/// Put `text` at `path` whole. The text goes under another name beside it and
/// then takes the name, so a disk with no room leaves the file that was there.
fn write_whole(path: &Path, text: &str) -> io::Result<()> {
    let target = through_links(path);
    let scratch = whole_write_scratch(&target);
    let written = std::fs::write(&scratch, text).and_then(|()| {
        if let Ok(standing) = std::fs::metadata(&target) {
            std::fs::set_permissions(&scratch, standing.permissions())?;
        }
        std::fs::rename(&scratch, &target)
    });
    if written.is_err() {
        // Nothing to do about a scrap that will not go, and the write's own
        // error is the one to report.
        let _ = std::fs::remove_file(&scratch);
    }
    written
}

/// Write the reference files [`references_to_write`] names.
fn write_references(skill: &BundledSkill, dir: &Path) -> io::Result<usize> {
    let to_write = references_to_write(skill, dir);
    for (name, text) in &to_write {
        write_whole(&dir.join(name), text)?;
    }
    Ok(to_write.len())
}

/// What an outcome says of the reference files an install left because their
/// text is somebody's; empty when it left none.
fn kept_references_note(skill: &BundledSkill, dir: &Path) -> String {
    let kept: Vec<&str> = skill
        .files
        .iter()
        .filter(|(name, carried)| reference_state(skill, dir, name, carried) == CopyState::Edited)
        .map(|(name, _)| *name)
        .collect();
    if kept.is_empty() {
        String::new()
    } else {
        format!("손댄 참고 파일을 그대로 두었습니다: {}", kept.join(", "))
    }
}

/// A copy whose `SKILL.md` is the one this build carries: bring its reference
/// files up, and leave the ones that are current or somebody's.
fn complete_references(
    skill: &BundledSkill,
    dir: &Path,
    path: PathBuf,
    outcome: impl Fn(PathBuf, InstallState, String) -> SkillInstallOutcome,
) -> SkillInstallOutcome {
    match write_references(skill, dir) {
        Ok(0) => {
            let kept = kept_references_note(skill, dir);
            outcome(path, InstallState::Unchanged, kept)
        }
        Ok(_) => {
            let kept = kept_references_note(skill, dir);
            outcome(path, InstallState::Written, kept)
        }
        Err(error) => outcome(path, InstallState::Failed, error.to_string()),
    }
}

/// What stands where the skill's directory should be, before we write into
/// it. A link whose target is gone is a dead link — a repository install
/// (`npx skills add` links each agent's folder to one checkout) whose
/// checkout was removed since; `create_dir_all` answers it with "File exists"
/// and nothing ever gets installed there, which is how Qwen Code and Grok
/// stayed at "1 required skill missing" however often the person pressed
/// install (2026-09-26). It is ours to replace. A link that still reaches a
/// directory is followed and written through. A plain file is somebody
/// else's and is kept.
enum Standing {
    /// Nothing, or a directory (reached directly or through a live link).
    Room,
    /// A symbolic link whose target no longer exists.
    DeadLink,
    /// A regular file (or anything else that is not a directory).
    Other,
}

fn standing_of(dir: &Path) -> Standing {
    match std::fs::symlink_metadata(dir) {
        Err(_) => Standing::Room,
        Ok(meta) if meta.file_type().is_symlink() => {
            if dir.is_dir() {
                Standing::Room
            } else {
                Standing::DeadLink
            }
        }
        Ok(meta) if meta.is_dir() => Standing::Room,
        Ok(_) => Standing::Other,
    }
}

fn write_skill(
    dir: &Path,
    path: &Path,
    skill: &BundledSkill,
    outcome: impl Fn(PathBuf, InstallState, String) -> SkillInstallOutcome,
) -> SkillInstallOutcome {
    let mut detail = String::new();
    match standing_of(dir) {
        Standing::Room => {}
        Standing::DeadLink => {
            if let Err(error) = std::fs::remove_file(dir) {
                return outcome(path.to_path_buf(), InstallState::Failed, error.to_string());
            }
            detail = "끊어진 링크를 지우고 설치했습니다".to_string();
        }
        Standing::Other => {
            return outcome(
                path.to_path_buf(),
                InstallState::Kept,
                "스킬 폴더 자리에 다른 파일이 있어 그대로 두었습니다".to_string(),
            );
        }
    }
    // The reference files first and `SKILL.md` last: a write that stops half
    // way leaves the old `SKILL.md`, which an install reads as stale and
    // writes again.
    let written = std::fs::create_dir_all(dir)
        .and_then(|()| write_references(skill, dir))
        .and_then(|_| write_whole(path, skill.content));
    match written {
        Ok(()) => {
            let kept = kept_references_note(skill, dir);
            if !kept.is_empty() {
                if !detail.is_empty() {
                    detail.push_str(" · ");
                }
                detail.push_str(&kept);
            }
            outcome(path.to_path_buf(), InstallState::Written, detail)
        }
        Err(error) => outcome(path.to_path_buf(), InstallState::Failed, error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn detected(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(agent, label)| ((*agent).to_string(), (*label).to_string()))
            .collect()
    }

    /// The skill's directory as one agent's root holds it before an install.
    fn claude_skill_dir(home: &Path) -> PathBuf {
        home.join(".claude").join("skills").join("orchestration")
    }

    /// A text an earlier release shipped (blob 9f3b7dbce): every second-brain
    /// copy on the person's machine held it before setup ran on 2026-10-15.
    const SECOND_BRAIN_9F3B7DBCE: &str =
        include_str!("../tests/fixtures/second-brain-9f3b7dbce.md");

    /// The name of the orchestration skill's verb list, and a text an earlier
    /// release shipped for it (blob 5ddd03741).
    const VERBS: &str = "verbs.md";
    const VERBS_5DDD03741: &str =
        include_str!("../tests/fixtures/orchestration-verbs-5ddd03741.md");

    #[cfg(unix)]
    #[test]
    fn a_dead_link_where_the_skill_should_stand_is_replaced_by_the_skill() {
        let home = tempfile::tempdir().unwrap();
        let dir = claude_skill_dir(home.path());
        std::fs::create_dir_all(dir.parent().unwrap()).unwrap();
        // `npx skills add` linked this agent's folder to a checkout that is gone.
        std::os::unix::fs::symlink("../../.agents/skills/orchestration", &dir).unwrap();
        assert!(!dir.exists() && std::fs::symlink_metadata(&dir).is_ok());
        let outcomes = install_bundled_skill(
            "orchestration",
            home.path(),
            &[],
            &detected(&[("claude", "Claude")]),
        )
        .unwrap();
        assert_eq!(
            outcomes[0].state,
            InstallState::Written,
            "{}",
            outcomes[0].detail
        );
        assert!(outcomes[0].detail.contains("끊어진 링크"));
        assert!(
            dir.is_dir()
                && !std::fs::symlink_metadata(&dir)
                    .unwrap()
                    .file_type()
                    .is_symlink()
        );
        assert_eq!(
            std::fs::read_to_string(&outcomes[0].path).unwrap(),
            bundled_skill("orchestration").unwrap().content
        );
        // The second press finds the same bytes and changes nothing.
        let again = install_bundled_skill(
            "orchestration",
            home.path(),
            &[],
            &detected(&[("claude", "Claude")]),
        )
        .unwrap();
        assert_eq!(again[0].state, InstallState::Unchanged);
    }

    #[cfg(unix)]
    #[test]
    fn a_live_link_to_a_directory_is_written_through_not_replaced() {
        let home = tempfile::tempdir().unwrap();
        let dir = claude_skill_dir(home.path());
        let shared = home
            .path()
            .join(".agents")
            .join("skills")
            .join("orchestration");
        std::fs::create_dir_all(&shared).unwrap();
        std::fs::create_dir_all(dir.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&shared, &dir).unwrap();
        let outcomes = install_bundled_skill(
            "orchestration",
            home.path(),
            &[],
            &detected(&[("claude", "Claude")]),
        )
        .unwrap();
        assert_eq!(
            outcomes[0].state,
            InstallState::Written,
            "{}",
            outcomes[0].detail
        );
        assert!(
            std::fs::symlink_metadata(&dir)
                .unwrap()
                .file_type()
                .is_symlink(),
            "the live link stays"
        );
        assert!(
            shared.join(SKILL_FILE).is_file(),
            "written through the link into the shared root"
        );
    }

    #[test]
    fn a_plain_file_where_the_skill_should_stand_is_kept_and_named() {
        let home = tempfile::tempdir().unwrap();
        let dir = claude_skill_dir(home.path());
        std::fs::create_dir_all(dir.parent().unwrap()).unwrap();
        std::fs::write(&dir, "not a folder").unwrap();
        let outcomes = install_bundled_skill(
            "orchestration",
            home.path(),
            &[],
            &detected(&[("claude", "Claude")]),
        )
        .unwrap();
        assert_eq!(
            outcomes[0].state,
            InstallState::Kept,
            "{}",
            outcomes[0].detail
        );
        assert!(outcomes[0].detail.contains("다른 파일"));
        assert_eq!(std::fs::read_to_string(&dir).unwrap(), "not a folder");
    }

    #[test]
    fn artifact_skills_install_through_the_shared_bundle_for_each_agent() {
        let home = tempfile::tempdir().unwrap();
        for name in ["artifact-design", "dataviz", "artifact-diagramming"] {
            let outcomes = install_bundled_skill(
                name,
                home.path(),
                &[],
                &detected(&[("claude", "Claude"), ("codex", "Codex"), ("zo", "zo")]),
            )
            .unwrap();
            assert_eq!(outcomes.len(), 3);
            for outcome in outcomes {
                assert_eq!(outcome.state, InstallState::Written);
                assert_eq!(
                    std::fs::read_to_string(&outcome.path).unwrap(),
                    bundled_skill(name).unwrap().content
                );
            }
        }
    }

    #[test]
    fn the_bundled_skills_are_the_checkouts_own_files() {
        for skill in BUNDLED_SKILLS {
            assert!(
                skill.content.starts_with("---\nname: "),
                "{} has no frontmatter",
                skill.name
            );
        }
        assert!(bundled_skill("zerocode-computer").is_some());
        assert!(bundled_skill("orchestration").is_some());
        assert!(bundled_skill("second-brain").is_some());
        assert!(
            bundled_skill(crate::agent_emulator::MOBILE_SKILL_NAME).is_some(),
            "this build carries no {} skill",
            crate::agent_emulator::MOBILE_SKILL_NAME
        );
        assert!(bundled_skill("playwright").is_none());
    }

    #[test]
    fn a_bundled_skill_lands_in_each_agents_own_root_and_only_there() {
        let home = tempfile::tempdir().unwrap();
        let outcomes = install_bundled_skill(
            "zerocode-computer",
            home.path(),
            &[],
            &detected(&[
                ("claude", "Claude"),
                ("codex", "Codex"),
                ("zo", "ZO"),
                ("mystery", "Mystery"),
            ]),
        )
        .unwrap();
        let states: Vec<(&str, InstallState)> = outcomes
            .iter()
            .map(|row| (row.agent.as_str(), row.state))
            .collect();
        assert_eq!(
            states,
            vec![
                ("claude", InstallState::Written),
                ("codex", InstallState::Written),
                ("zo", InstallState::Written),
                ("mystery", InstallState::Failed),
            ]
        );
        for (agent, dir) in [("claude", ".claude"), ("codex", ".codex"), ("zo", ".zo")] {
            let expected = home
                .path()
                .join(dir)
                .join("skills")
                .join("zerocode-computer")
                .join(SKILL_FILE);
            let row = outcomes.iter().find(|row| row.agent == agent).unwrap();
            assert_eq!(row.path, expected);
            assert_eq!(
                std::fs::read_to_string(&expected).unwrap(),
                bundled_skill("zerocode-computer").unwrap().content
            );
        }
        // The shared `.agents` convention is not written: that is somebody
        // else's installer's place.
        assert!(!home.path().join(".agents").exists());
        // Nothing for an agent whose root the table does not know.
        assert!(outcomes[3].path.as_os_str().is_empty());

        // Again: the same bytes are already there.
        let again = install_bundled_skill(
            "zerocode-computer",
            home.path(),
            &[],
            &detected(&[("claude", "Claude")]),
        )
        .unwrap();
        assert_eq!(again[0].state, InstallState::Unchanged);
    }

    #[test]
    fn the_second_brain_skill_installs_for_claude_codex_and_zo() {
        let home = tempfile::tempdir().unwrap();
        let outcomes = install_bundled_skill(
            "second-brain",
            home.path(),
            &[],
            &detected(&[("claude", "Claude"), ("codex", "Codex"), ("zo", "ZO")]),
        )
        .unwrap();

        assert!(
            outcomes
                .iter()
                .all(|outcome| outcome.state == InstallState::Written)
        );
        for agent_home in [".claude", ".codex", ".zo"] {
            let installed = home
                .path()
                .join(agent_home)
                .join("skills/second-brain/SKILL.md");
            assert_eq!(
                std::fs::read_to_string(installed).unwrap(),
                bundled_skill("second-brain").unwrap().content
            );
        }
    }

    #[test]
    fn a_file_that_is_not_ours_is_kept_and_an_older_copy_of_ours_is_replaced() {
        let home = tempfile::tempdir().unwrap();
        let theirs = home.path().join(".claude/skills/second-brain");
        std::fs::create_dir_all(&theirs).unwrap();
        std::fs::write(
            theirs.join(SKILL_FILE),
            "---\nname: second-brain\n---\nSomebody's own guide.\n",
        )
        .unwrap();
        let ours_old = home.path().join(".codex/skills/second-brain");
        std::fs::create_dir_all(&ours_old).unwrap();
        std::fs::write(ours_old.join(SKILL_FILE), SECOND_BRAIN_9F3B7DBCE).unwrap();

        let outcomes = install_bundled_skill(
            "second-brain",
            home.path(),
            &[],
            &detected(&[("claude", "Claude"), ("codex", "Codex")]),
        )
        .unwrap();
        assert_eq!(outcomes[0].state, InstallState::Kept);
        assert_eq!(
            std::fs::read_to_string(theirs.join(SKILL_FILE)).unwrap(),
            "---\nname: second-brain\n---\nSomebody's own guide.\n",
            "a foreign file was rewritten"
        );
        assert_eq!(outcomes[1].state, InstallState::Written);
        assert_eq!(
            std::fs::read_to_string(ours_old.join(SKILL_FILE)).unwrap(),
            bundled_skill("second-brain").unwrap().content
        );
    }

    /// A skill's reference files are installed beside its `SKILL.md`, under
    /// the same name, and the text of `SKILL.md` names each one (t-80606).
    #[test]
    fn a_skills_reference_files_install_beside_its_skill_file() {
        let skill = bundled_skill("orchestration").unwrap();
        assert!(
            !skill.files.is_empty(),
            "the orchestration skill has no reference files"
        );
        for (name, text) in skill.files {
            assert!(
                skill.content.contains(&format!("`{name}`")),
                "SKILL.md does not tell when to read {name}"
            );
            assert!(!text.trim().is_empty(), "{name} is empty");
        }
        let home = tempfile::tempdir().unwrap();
        let outcomes = install_bundled_skill(
            "orchestration",
            home.path(),
            &[],
            &detected(&[("claude", "Claude")]),
        )
        .unwrap();
        assert_eq!(outcomes[0].state, InstallState::Written);
        let dir = claude_skill_dir(home.path());
        for (name, text) in skill.files {
            assert_eq!(
                &std::fs::read_to_string(dir.join(name)).unwrap(),
                text,
                "{name} was not installed as carried"
            );
        }
        let again = install_bundled_skill(
            "orchestration",
            home.path(),
            &[],
            &detected(&[("claude", "Claude")]),
        )
        .unwrap();
        assert_eq!(again[0].state, InstallState::Unchanged);
    }

    /// Our `SKILL.md` with a reference file gone is an incomplete install: it
    /// reads stale, an install writes the missing file only, and a reference
    /// file with a text no release had is never rewritten.
    #[test]
    fn a_current_copy_missing_a_reference_file_is_completed_and_the_rest_left() {
        let skill = bundled_skill("orchestration").unwrap();
        let (gone, _) = skill.files[0];
        let (kept, _) = skill.files[1];
        let home = tempfile::tempdir().unwrap();
        let agents = detected(&[("claude", "Claude")]);
        install_bundled_skill("orchestration", home.path(), &[], &agents).unwrap();
        let dir = claude_skill_dir(home.path());
        std::fs::remove_file(dir.join(gone)).unwrap();
        std::fs::write(dir.join(kept), "somebody's own notes\n").unwrap();

        let copies = bundled_copies("orchestration", home.path(), &[], &agents).unwrap();
        assert_eq!(copies[0].state, CopyState::Stale);
        let outcomes = install_bundled_skill("orchestration", home.path(), &[], &agents).unwrap();
        assert_eq!(outcomes[0].state, InstallState::Written);
        assert!(
            dir.join(gone).is_file(),
            "the missing reference was not written"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join(kept)).unwrap(),
            "somebody's own notes\n",
            "a reference file that stood was rewritten"
        );
        let copies = bundled_copies("orchestration", home.path(), &[], &agents).unwrap();
        assert_eq!(copies[0].state, CopyState::Current);
    }

    /// A build whose reference file alone changed reaches a copy already
    /// installed: its `SKILL.md` is this build's, its `verbs.md` the text of an
    /// earlier release, and an install brings that file up and nothing else
    /// (t-85243). Before, a reference file was written only when it was gone,
    /// so the copy kept the old text until the next change to `SKILL.md`.
    #[test]
    fn a_reference_file_of_an_earlier_release_is_replaced_though_its_skill_file_is_current() {
        let skill = bundled_skill("orchestration").unwrap();
        let (_, carried) = skill
            .files
            .iter()
            .find(|(name, _)| *name == VERBS)
            .expect("the orchestration skill carries verbs.md");
        assert_ne!(*carried, VERBS_5DDD03741, "the fixture is an earlier text");
        let home = tempfile::tempdir().unwrap();
        let agents = detected(&[("claude", "Claude")]);
        install_bundled_skill("orchestration", home.path(), &[], &agents).unwrap();
        let dir = claude_skill_dir(home.path());
        std::fs::write(dir.join(VERBS), VERBS_5DDD03741).unwrap();

        let copies = bundled_copies("orchestration", home.path(), &[], &agents).unwrap();
        assert_eq!(
            copies[0].state,
            CopyState::Stale,
            "a copy holding an earlier release's reference file reads as current"
        );
        let outcomes = install_bundled_skill("orchestration", home.path(), &[], &agents).unwrap();
        assert_eq!(outcomes[0].state, InstallState::Written);
        assert_eq!(
            &std::fs::read_to_string(dir.join(VERBS)).unwrap(),
            carried,
            "the installed verbs.md stayed at the earlier release"
        );
        let copies = bundled_copies("orchestration", home.path(), &[], &agents).unwrap();
        assert_eq!(copies[0].state, CopyState::Current);
        let again = install_bundled_skill("orchestration", home.path(), &[], &agents).unwrap();
        assert_eq!(again[0].state, InstallState::Unchanged);
    }

    /// A reference file with a text no release had is somebody's, on both
    /// roads an install takes: beside a current `SKILL.md`, and beside one of
    /// an earlier release, which is replaced while the file stays to the byte.
    /// A file of an earlier release beside it is replaced on that same pass.
    #[test]
    fn a_hand_edited_reference_file_is_kept_on_both_roads() {
        const MINE: &str = "- 내 볼트는 ~/Notes 다.\n";
        let current = bundled_skill("second-brain").unwrap().content;
        // Two reference files: `verbs.md` has lines in the release book under
        // this skill's name, and `mine.md` has none.
        let skill = BundledSkill {
            name: "orchestration",
            content: bundled_skill("orchestration").unwrap().content,
            files: &[
                (VERBS, "this build's verbs\n"),
                ("mine.md", "this build's\n"),
            ],
        };
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join(skill.name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(VERBS), VERBS_5DDD03741).unwrap();
        std::fs::write(dir.join("mine.md"), MINE).unwrap();

        // The road of a current `SKILL.md`.
        std::fs::write(dir.join(SKILL_FILE), skill.content).unwrap();
        let outcome = install_one(&skill, "claude", "Claude", root.path());
        assert_eq!(outcome.state, InstallState::Written, "{}", outcome.detail);
        assert_eq!(
            std::fs::read_to_string(dir.join(VERBS)).unwrap(),
            "this build's verbs\n"
        );
        assert_eq!(std::fs::read_to_string(dir.join("mine.md")).unwrap(), MINE);
        let outcome = install_one(&skill, "claude", "Claude", root.path());
        assert_eq!(
            outcome.state,
            InstallState::Unchanged,
            "a kept file is no reason to write again"
        );

        // The road of a `SKILL.md` of an earlier release.
        let earlier = bundled_skill("second-brain").unwrap();
        let carried_files = BundledSkill {
            name: earlier.name,
            content: current,
            files: &[("mine.md", "this build's\n")],
        };
        let dir = root.path().join(earlier.name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(SKILL_FILE), SECOND_BRAIN_9F3B7DBCE).unwrap();
        std::fs::write(dir.join("mine.md"), MINE).unwrap();
        let outcome = install_one(&carried_files, "claude", "Claude", root.path());
        assert_eq!(outcome.state, InstallState::Written, "{}", outcome.detail);
        assert_eq!(
            std::fs::read_to_string(dir.join(SKILL_FILE)).unwrap(),
            current
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("mine.md")).unwrap(),
            MINE,
            "a new SKILL.md took a person's reference file with it"
        );
    }

    /// A reference file a full disk left empty is no one's text: an install
    /// writes it, and the copy reads as incomplete until then (t-85243 r2).
    #[test]
    fn an_empty_reference_file_is_missing_and_an_install_writes_it() {
        let home = tempfile::tempdir().unwrap();
        let agents = detected(&[("claude", "Claude")]);
        let skill = bundled_skill("orchestration").unwrap();
        install_bundled_skill("orchestration", home.path(), &[], &agents).unwrap();
        let verbs = claude_skill_dir(home.path()).join(VERBS);
        std::fs::write(&verbs, "").unwrap();

        let copies = bundled_copies("orchestration", home.path(), &[], &agents).unwrap();
        assert_eq!(copies[0].state, CopyState::Stale);

        let outcomes = install_bundled_skill("orchestration", home.path(), &[], &agents).unwrap();
        assert_eq!(outcomes[0].state, InstallState::Written);
        let carried = skill
            .files
            .iter()
            .find(|(name, _)| *name == VERBS)
            .unwrap()
            .1;
        assert_eq!(std::fs::read_to_string(&verbs).unwrap(), carried);
    }

    /// A reference file is replaced whole: a write that cannot finish leaves
    /// the text that was there, and no scrap of its own (t-85243 r2).
    #[test]
    fn a_reference_write_that_fails_leaves_the_file_as_it_was() {
        let home = tempfile::tempdir().unwrap();
        let agents = detected(&[("claude", "Claude")]);
        install_bundled_skill("orchestration", home.path(), &[], &agents).unwrap();
        let dir = claude_skill_dir(home.path());
        let verbs = dir.join(VERBS);
        std::fs::write(&verbs, VERBS_5DDD03741).unwrap();
        // A directory where the whole new text would be put first: the same
        // failure as a disk with no room, without filling a disk.
        let blocked = whole_write_scratch(&verbs);
        std::fs::create_dir(&blocked).unwrap();

        let outcomes = install_bundled_skill("orchestration", home.path(), &[], &agents).unwrap();

        assert_eq!(
            outcomes[0].state,
            InstallState::Failed,
            "{}",
            outcomes[0].detail
        );
        assert_eq!(std::fs::read_to_string(&verbs).unwrap(), VERBS_5DDD03741);

        std::fs::remove_dir(&blocked).unwrap();
        let outcomes = install_bundled_skill("orchestration", home.path(), &[], &agents).unwrap();
        assert_eq!(outcomes[0].state, InstallState::Written);
        let names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            !names.iter().any(|name| name.ends_with(".tmp")),
            "{names:?}"
        );
    }

    /// A link stays a link: the text goes to the file it points at, as a plain
    /// write sends it (t-85243 r2).
    #[cfg(unix)]
    #[test]
    fn a_linked_reference_file_is_written_through_its_link() {
        let home = tempfile::tempdir().unwrap();
        let agents = detected(&[("claude", "Claude")]);
        install_bundled_skill("orchestration", home.path(), &[], &agents).unwrap();
        let verbs = claude_skill_dir(home.path()).join(VERBS);
        let elsewhere = home.path().join("verbs-kept-elsewhere.md");
        std::fs::write(&elsewhere, VERBS_5DDD03741).unwrap();
        std::fs::remove_file(&verbs).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &verbs).unwrap();

        let outcomes = install_bundled_skill("orchestration", home.path(), &[], &agents).unwrap();

        assert_eq!(
            outcomes[0].state,
            InstallState::Written,
            "{}",
            outcomes[0].detail
        );
        assert!(
            std::fs::symlink_metadata(&verbs)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        let carried = bundled_skill("orchestration")
            .unwrap()
            .files
            .iter()
            .find(|(name, _)| *name == VERBS)
            .unwrap()
            .1;
        assert_eq!(std::fs::read_to_string(&elsewhere).unwrap(), carried);
    }

    /// A reference file kept because somebody changed it is named in the
    /// outcome, on every road an install takes (t-85243 r2): a new `SKILL.md`
    /// may not agree with what it kept. The others are not named.
    #[test]
    fn a_kept_reference_file_is_named_in_the_outcome() {
        const MINE: &str = "- 내 볼트는 ~/Notes 다.\n";
        let skill = BundledSkill {
            name: "orchestration",
            content: bundled_skill("orchestration").unwrap().content,
            files: &[
                (VERBS, "this build's verbs\n"),
                ("mine.md", "this build's\n"),
            ],
        };
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join(skill.name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(SKILL_FILE), skill.content).unwrap();
        std::fs::write(dir.join("mine.md"), MINE).unwrap();

        // A current `SKILL.md`, with something else to write.
        let outcome = install_one(&skill, "claude", "Claude", root.path());
        assert_eq!(outcome.state, InstallState::Written, "{}", outcome.detail);
        assert!(outcome.detail.contains("mine.md"), "{}", outcome.detail);
        assert!(!outcome.detail.contains(VERBS), "{}", outcome.detail);

        // A current `SKILL.md`, with nothing to write.
        let outcome = install_one(&skill, "claude", "Claude", root.path());
        assert_eq!(outcome.state, InstallState::Unchanged);
        assert!(outcome.detail.contains("mine.md"), "{}", outcome.detail);

        // A `SKILL.md` of an earlier release.
        let earlier = BundledSkill {
            name: "second-brain",
            content: bundled_skill("second-brain").unwrap().content,
            files: &[("mine.md", "this build's\n")],
        };
        let dir = root.path().join(earlier.name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(SKILL_FILE), SECOND_BRAIN_9F3B7DBCE).unwrap();
        std::fs::write(dir.join("mine.md"), MINE).unwrap();
        let outcome = install_one(&earlier, "claude", "Claude", root.path());
        assert_eq!(outcome.state, InstallState::Written, "{}", outcome.detail);
        assert!(outcome.detail.contains("mine.md"), "{}", outcome.detail);

        // Nothing kept, nothing said.
        std::fs::write(
            root.path().join(earlier.name).join("mine.md"),
            "this build's\n",
        )
        .unwrap();
        let outcome = install_one(&earlier, "claude", "Claude", root.path());
        assert_eq!(outcome.state, InstallState::Unchanged);
        assert_eq!(outcome.detail, "");
    }

    /// A hand-edited `SKILL.md` keeps the whole copy: its reference files stay
    /// even when they hold an earlier release's text, because the person may
    /// be reading the two together.
    #[test]
    fn a_hand_edited_skill_file_keeps_its_reference_files_too() {
        let home = tempfile::tempdir().unwrap();
        let agents = detected(&[("claude", "Claude")]);
        install_bundled_skill("orchestration", home.path(), &[], &agents).unwrap();
        let dir = claude_skill_dir(home.path());
        std::fs::write(dir.join(SKILL_FILE), "my own guide\n").unwrap();
        std::fs::write(dir.join(VERBS), VERBS_5DDD03741).unwrap();
        let outcomes = install_bundled_skill("orchestration", home.path(), &[], &agents).unwrap();
        assert_eq!(outcomes[0].state, InstallState::Kept);
        assert_eq!(
            std::fs::read_to_string(dir.join(VERBS)).unwrap(),
            VERBS_5DDD03741
        );
    }

    /// Every bundled skill that carries reference files tells, in its
    /// `SKILL.md`, when to read each one, and the one-folder rule holds: a
    /// reference file is Markdown beside `SKILL.md`, so a skill that gains a
    /// file is installed with it without a list of names in Rust (t-81132).
    #[test]
    fn every_bundled_reference_file_is_named_in_its_skill_file() {
        let with_files: Vec<&str> = BUNDLED_SKILLS
            .iter()
            .filter(|skill| !skill.files.is_empty())
            .map(|skill| skill.name)
            .collect();
        for needed in ["orchestration", "zerocode-computer"] {
            assert!(
                with_files.contains(&needed),
                "{needed} carries no reference files"
            );
        }
        for skill in BUNDLED_SKILLS {
            for (name, text) in skill.files {
                assert!(
                    skill.content.contains(&format!("`{name}`")),
                    "{}: SKILL.md does not tell when to read {name}",
                    skill.name
                );
                assert!(!text.trim().is_empty(), "{}: {name} is empty", skill.name);
            }
        }
    }

    /// A copy is told apart by its git blob id, the id `git hash-object`
    /// prints, so the release book is `git log` output and each of its lines
    /// can be checked against the history it came from. The bytes this build
    /// carries are current; the text of an earlier release is stale; anything
    /// else (a line the person added, or somebody else's skill of the same
    /// name) is hand-edited; no copy at all is missing (t-55424).
    #[test]
    fn a_copy_reads_current_stale_or_hand_edited_by_its_git_blob() {
        assert_eq!(
            git_blob_id(b"hello\n"),
            "ce013625030ba8dba906f756967f9e9ca394464a"
        );
        assert_eq!(
            git_blob_id(SECOND_BRAIN_9F3B7DBCE.as_bytes()),
            "9f3b7dbce63228d46cb1f51864e4231186f213f3"
        );
        let home = tempfile::tempdir().unwrap();
        let current = bundled_skill("second-brain").unwrap().content;
        let edited = format!("{current}\n- 내 볼트는 ~/Notes 다.\n");
        for (root, text) in [
            (".claude/skills", current),
            (".codex/skills", SECOND_BRAIN_9F3B7DBCE),
            (".zo/skills", edited.as_str()),
        ] {
            let dir = home.path().join(root).join("second-brain");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(SKILL_FILE), text).unwrap();
        }
        let copies = bundled_copies(
            "second-brain",
            home.path(),
            &[],
            &detected(&[
                ("claude", "Claude"),
                ("codex", "Codex"),
                ("zo", "ZO"),
                ("antigravity", "Antigravity"),
            ]),
        )
        .unwrap();
        let read: Vec<(&str, CopyState)> = copies
            .iter()
            .map(|copy| (copy.agent.as_str(), copy.state))
            .collect();
        assert_eq!(
            read,
            vec![
                ("claude", CopyState::Current),
                ("codex", CopyState::Stale),
                ("zo", CopyState::Edited),
                ("antigravity", CopyState::Missing),
            ]
        );
        assert_eq!(
            copies[3].path,
            home.path()
                .join(".gemini/config/skills/second-brain")
                .join(SKILL_FILE)
        );
        // Reading writes nothing.
        assert!(!home.path().join(".gemini").exists());
    }

    /// An install writes only where a copy is missing or an earlier release.
    /// A copy whose text no release had was changed by somebody, and it stays
    /// to the byte, although it still names the skill and speaks of ZeroCode,
    /// which was all the old rule asked before it wrote over a file (t-55424).
    #[test]
    fn a_hand_edited_copy_is_never_overwritten() {
        let home = tempfile::tempdir().unwrap();
        let current = bundled_skill("second-brain").unwrap().content;
        let mine = format!("{current}\n- 내 볼트는 ~/Notes 다.\n");
        let edited = home.path().join(".claude/skills/second-brain");
        let stale = home.path().join(".codex/skills/second-brain");
        for (dir, text) in [(&edited, mine.as_str()), (&stale, SECOND_BRAIN_9F3B7DBCE)] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join(SKILL_FILE), text).unwrap();
        }
        let outcomes = install_bundled_skill(
            "second-brain",
            home.path(),
            &[],
            &detected(&[("claude", "Claude"), ("codex", "Codex"), ("zo", "ZO")]),
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(edited.join(SKILL_FILE)).unwrap(),
            mine,
            "a hand-edited copy was written over"
        );
        let states: Vec<(&str, InstallState)> = outcomes
            .iter()
            .map(|outcome| (outcome.agent.as_str(), outcome.state))
            .collect();
        assert_eq!(
            states,
            vec![
                ("claude", InstallState::Kept),
                ("codex", InstallState::Written),
                ("zo", InstallState::Written),
            ]
        );
        assert_eq!(
            std::fs::read_to_string(stale.join(SKILL_FILE)).unwrap(),
            current
        );
    }

    /// A fresh machine: every skill this build carries lands where each
    /// detected agent reads skills, without a press, and only once. A copy
    /// the person then takes out stays out (t-113689: 「윈도우에서 설치
    /// 했는데 동봉스킬도 없고 전부 없던데」).
    #[test]
    fn a_fresh_home_is_given_every_bundled_skill_once_for_each_detected_agent() {
        let home = tempfile::tempdir().unwrap();
        let agents = detected(&[("claude", "Claude"), ("codex", "Codex"), ("zo", "ZO")]);
        let mut seeded = BTreeSet::new();
        let outcomes = seed_bundled_skills(home.path(), &[], &agents, &mut seeded);
        assert_eq!(outcomes.len(), BUNDLED_SKILLS.len() * 3, "{outcomes:?}");
        assert!(
            outcomes
                .iter()
                .all(|outcome| outcome.state == InstallState::Written),
            "{outcomes:?}"
        );
        for skill in BUNDLED_SKILLS {
            for root in [".claude", ".codex", ".zo"] {
                let file = home
                    .path()
                    .join(root)
                    .join("skills")
                    .join(skill.name)
                    .join(SKILL_FILE);
                assert_eq!(
                    std::fs::read_to_string(&file).unwrap(),
                    skill.content,
                    "{}",
                    file.display()
                );
                assert!(seeded.contains(&file), "{} not recorded", file.display());
            }
        }
        // A look after it finds every place seen: nothing is written.
        assert!(seed_bundled_skills(home.path(), &[], &agents, &mut seeded).is_empty());
        // The person takes one out, and it is not put back.
        let taken_out = claude_skill_dir(home.path());
        std::fs::remove_dir_all(&taken_out).unwrap();
        assert!(seed_bundled_skills(home.path(), &[], &agents, &mut seeded).is_empty());
        assert!(!taken_out.exists());
    }

    /// The seed writes where nothing stands and brings a copy of an earlier
    /// release that nobody touched up to this build's text; a copy somebody
    /// edited is kept to the byte. Both places count as seen.
    ///
    /// Until 2026-12-08 an earlier release's copy waited for the person's
    /// press of 「고쳐 쓰기」 (t-55424), so a skill text a release changed
    /// never reached a machine that had it installed. That day the
    /// coordinator chose that the seed writes it (t-164361, m-164437), after
    /// the person's standing word 「항상 최신 릴리즈에 새로 받는 사람들도
    /// 적용되야해」.
    #[test]
    fn a_seed_brings_a_copy_nobody_touched_up_to_date_and_keeps_an_edited_one() {
        let home = tempfile::tempdir().unwrap();
        let current = bundled_skill("second-brain").unwrap().content;
        let mine = format!("{current}\n- 내 볼트는 ~/Notes 다.\n");
        let edited = home.path().join(".claude/skills/second-brain");
        let stale = home.path().join(".codex/skills/second-brain");
        for (dir, text) in [(&edited, mine.as_str()), (&stale, SECOND_BRAIN_9F3B7DBCE)] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join(SKILL_FILE), text).unwrap();
        }
        let agents = detected(&[("claude", "Claude"), ("codex", "Codex"), ("zo", "ZO")]);
        let mut seeded = BTreeSet::new();
        let outcomes = seed_bundled_skills(home.path(), &[], &agents, &mut seeded);
        assert_eq!(
            std::fs::read_to_string(edited.join(SKILL_FILE)).unwrap(),
            mine
        );
        assert_eq!(
            std::fs::read_to_string(stale.join(SKILL_FILE)).unwrap(),
            current
        );
        let second_brain: Vec<(&str, InstallState)> = outcomes
            .iter()
            .filter(|outcome| outcome.path.ends_with("second-brain/SKILL.md"))
            .map(|outcome| (outcome.agent.as_str(), outcome.state))
            .collect();
        assert_eq!(
            second_brain,
            vec![
                ("codex", InstallState::Written),
                ("zo", InstallState::Written)
            ]
        );
        assert!(seeded.contains(&edited.join(SKILL_FILE)));
        assert!(seeded.contains(&stale.join(SKILL_FILE)));
        // A later look finds nothing left to write.
        assert!(seed_bundled_skills(home.path(), &[], &agents, &mut seeded).is_empty());
    }

    /// What a person did to a copy stays (t-164361): a reference file taken
    /// out of a current copy is not put back, and a copy of an earlier
    /// release that holds a file of theirs is not rewritten. The seed brings
    /// a copy up to date only when every file in it is a text a release of
    /// ours shipped; 「고쳐 쓰기」 is still the person's road for the rest.
    #[test]
    fn a_seed_leaves_a_copy_a_person_changed() {
        let home = tempfile::tempdir().unwrap();
        let agents = detected(&[("claude", "Claude"), ("codex", "Codex")]);
        let mut seeded = BTreeSet::new();
        seed_bundled_skills(home.path(), &[], &agents, &mut seeded);
        // Claude's orchestration copy loses its verb list...
        let trimmed = claude_skill_dir(home.path());
        std::fs::remove_file(trimmed.join(VERBS)).unwrap();
        // ...and Codex's second-brain copy is an earlier release's, with the
        // person's own note beside it.
        let noted = home.path().join(".codex/skills/second-brain");
        std::fs::write(noted.join(SKILL_FILE), SECOND_BRAIN_9F3B7DBCE).unwrap();
        std::fs::write(noted.join("my-notes.md"), "- 내 볼트는 ~/Notes 다.\n").unwrap();

        let outcomes = seed_bundled_skills(home.path(), &[], &agents, &mut seeded);
        assert!(outcomes.is_empty(), "{outcomes:?}");
        assert!(!trimmed.join(VERBS).exists());
        assert_eq!(
            std::fs::read_to_string(noted.join(SKILL_FILE)).unwrap(),
            SECOND_BRAIN_9F3B7DBCE
        );
    }

    /// An earlier release's reference file in a copy nobody touched is
    /// brought up to date by the seed too, though the `SKILL.md` beside it
    /// is current (t-164361).
    #[test]
    fn a_seed_brings_an_earlier_reference_file_up_to_date() {
        let home = tempfile::tempdir().unwrap();
        let agents = detected(&[("claude", "Claude")]);
        let mut seeded = BTreeSet::new();
        seed_bundled_skills(home.path(), &[], &agents, &mut seeded);
        let dir = claude_skill_dir(home.path());
        std::fs::write(dir.join(VERBS), VERBS_5DDD03741).unwrap();

        let outcomes = seed_bundled_skills(home.path(), &[], &agents, &mut seeded);
        let carried = bundled_skill("orchestration")
            .unwrap()
            .files
            .iter()
            .find(|(name, _)| *name == VERBS)
            .map(|(_, text)| *text)
            .unwrap();
        assert_eq!(std::fs::read_to_string(dir.join(VERBS)).unwrap(), carried);
        assert_eq!(
            outcomes
                .iter()
                .map(|outcome| (outcome.agent.as_str(), outcome.state))
                .collect::<Vec<_>>(),
            vec![("claude", InstallState::Written)]
        );
    }

    /// The store's copy a person changed stays when a copy that links to the
    /// store is due (t-164704, the review of t-164361): the common store
    /// holds an earlier release's `SKILL.md` with the person's note beside
    /// it. Claude Code's own copy of that release, which nobody touched, is
    /// due, and so is zo, found for the first time; the store's copy, which
    /// Codex reads, is left to the byte.
    #[test]
    fn a_seed_leaves_the_stores_copy_a_person_changed_though_a_linked_copy_is_due() {
        let home = tempfile::tempdir().unwrap();
        let note = "- 내 볼트는 ~/Notes 다.\n";
        let in_store = home.path().join(".agents/skills/second-brain");
        let claude = home.path().join(".claude/skills/second-brain");
        for dir in [&in_store, &claude] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join(SKILL_FILE), SECOND_BRAIN_9F3B7DBCE).unwrap();
        }
        std::fs::write(in_store.join("my-notes.md"), note).unwrap();
        let mut seeded = BTreeSet::new();
        seed_bundled_skills(
            home.path(),
            &[],
            &rows(&["claude", "codex", "zo"]),
            &mut seeded,
        );
        assert_eq!(
            std::fs::read_to_string(in_store.join(SKILL_FILE)).unwrap(),
            SECOND_BRAIN_9F3B7DBCE
        );
        assert_eq!(
            std::fs::read_to_string(in_store.join("my-notes.md")).unwrap(),
            note
        );
    }

    /// Every file under `dir`, with its bytes.
    #[cfg(unix)]
    fn files_under(dir: &Path) -> BTreeSet<(PathBuf, Vec<u8>)> {
        let mut files = BTreeSet::new();
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                files.extend(files_under(&path));
            } else {
                files.insert((path.clone(), std::fs::read(&path).unwrap()));
            }
        }
        files
    }

    /// A skill folder that is a link to a folder outside the store — the
    /// person's dotfiles — is somebody's (t-164704, the review of
    /// t-164361): the seed neither reads what it reaches as an earlier
    /// release of ours nor writes through it, with the store standing or
    /// not. An earlier release's `SKILL.md` there, and a folder holding only
    /// the person's note, stay as they were.
    #[cfg(unix)]
    #[test]
    fn a_seed_never_writes_through_a_link_to_a_folder_outside_the_store() {
        for store_stands in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let dotfiles = tempfile::tempdir().unwrap();
            if store_stands {
                std::fs::create_dir_all(home.path().join(".agents/skills")).unwrap();
            }
            let earlier = dotfiles.path().join("second-brain");
            std::fs::create_dir_all(&earlier).unwrap();
            std::fs::write(earlier.join(SKILL_FILE), SECOND_BRAIN_9F3B7DBCE).unwrap();
            let noted = dotfiles.path().join("orchestration");
            std::fs::create_dir_all(&noted).unwrap();
            std::fs::write(noted.join("notes.md"), "mine").unwrap();
            let skills = home.path().join(".claude/skills");
            std::fs::create_dir_all(&skills).unwrap();
            for target in [&earlier, &noted] {
                std::os::unix::fs::symlink(target, skills.join(target.file_name().unwrap()))
                    .unwrap();
            }
            let before = files_under(dotfiles.path());
            seed_bundled_skills(home.path(), &[], &rows(&["claude"]), &mut BTreeSet::new());
            assert_eq!(
                files_under(dotfiles.path()),
                before,
                "the store stands: {store_stands}"
            );
            for target in [&earlier, &noted] {
                let link = skills.join(target.file_name().unwrap());
                assert_eq!(std::fs::read_link(&link).unwrap(), *target);
            }
        }
    }

    /// A link of ours is followed as before (t-164704): Claude Code's folder
    /// and the window's Claude home, each reaching the store's copy of an
    /// earlier release that nobody touched, bring that copy up to date
    /// though no agent that reads the store by itself is installed — a
    /// person with Claude Code alone.
    #[cfg(unix)]
    #[test]
    fn a_seed_brings_the_stores_copy_up_through_a_link_of_ours() {
        let home = tempfile::tempdir().unwrap();
        let store = home.path().join(".agents/skills");
        let in_store = store.join("second-brain");
        std::fs::create_dir_all(&in_store).unwrap();
        std::fs::write(in_store.join(SKILL_FILE), SECOND_BRAIN_9F3B7DBCE).unwrap();
        let link = home.path().join(".claude/skills/second-brain");
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&in_store, &link).unwrap();
        let window = home.path().join("window-claude");
        std::fs::create_dir_all(&window).unwrap();
        std::os::unix::fs::symlink(&store, window.join("skills")).unwrap();
        let launched = vec![("claude".to_string(), window)];
        seed_bundled_skills(
            home.path(),
            &launched,
            &rows(&["claude"]),
            &mut BTreeSet::new(),
        );
        assert_eq!(
            std::fs::read_to_string(in_store.join(SKILL_FILE)).unwrap(),
            bundled_skill("second-brain").unwrap().content
        );
        assert_eq!(std::fs::read_link(&link).unwrap(), in_store);
    }

    /// The last text `design` shipped with, before it left the bundle.
    const DESIGN_6365A0010: &str = include_str!("../tests/fixtures/design-skill-6365a0010.md");

    fn put_skill(dir: &Path, text: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join(SKILL_FILE), text).unwrap();
    }

    /// A skill that left the bundle is known by the release book alone: with
    /// its lines gone, no copy of it would ever be taken out. And a name is
    /// carried or retired, never both.
    #[test]
    fn a_retired_skill_keeps_its_lines_in_the_release_book() {
        for (name, new) in RETIRED_SKILLS {
            assert!(bundled_skill(name).is_none(), "{name} is still carried");
            assert!(
                new.is_none_or(|new| bundled_skill(new).is_some()),
                "{new:?}"
            );
            assert!(
                RELEASES
                    .lines()
                    .any(|line| line.split_once('\t').is_some_and(|(book, _)| book == *name)),
                "{name} has no line in skill_releases.tsv"
            );
        }
        assert!(released(
            "design",
            &git_blob_id(DESIGN_6365A0010.as_bytes())
        ));
    }

    /// The copies of a skill that left the bundle go from every home an agent
    /// reads and from the common store, and nothing beside them does.
    #[test]
    fn a_retired_skills_untouched_copies_go_and_the_rest_stay() {
        let home = tempfile::tempdir().unwrap();
        let agents = detected(&[
            ("claude", "Claude"),
            ("codex", "Codex"),
            ("zo", "ZO"),
            ("antigravity", "Antigravity"),
        ]);
        seed_bundled_skills(home.path(), &[], &agents, &mut BTreeSet::new());
        let window = home.path().join("window-codex");
        let launched = vec![("codex".to_string(), window.clone())];
        let ours = [
            home.path().join(".claude/skills/design"),
            home.path().join(".codex/skills/design"),
            home.path().join(".zo/skills/design"),
            home.path().join(".gemini/config/skills/design"),
            home.path().join(".agents/skills/design"),
            window.join("skills/design"),
        ];
        for dir in &ours {
            put_skill(dir, DESIGN_6365A0010);
        }
        let mut gone = retire_bundled_skills(home.path(), &launched, &agents);
        gone.sort();
        let mut wanted = ours.to_vec();
        wanted.sort();
        assert_eq!(gone, wanted);
        for dir in &ours {
            assert!(!dir.exists(), "{} still stands", dir.display());
        }
        assert!(claude_skill_dir(home.path()).join(SKILL_FILE).is_file());
        // Nothing is left for a later look.
        assert!(retire_bundled_skills(home.path(), &launched, &agents).is_empty());
    }

    /// The `computer-use` copy v1.1.234 wrote: its `SKILL.md` and one of its
    /// reference files.
    fn put_computer_use(dir: &Path) {
        put_skill(
            dir,
            include_str!("../tests/fixtures/computer-use-skill-88eb24376.md"),
        );
        std::fs::write(
            dir.join("terminals.md"),
            include_str!("../tests/fixtures/computer-use-terminals-9ad2424fe.md"),
        )
        .unwrap();
    }

    /// A renamed skill changes its name wherever its old copy stood — the
    /// store's, the link that shows it, an agent's own folder — and one seed
    /// and one retirement leave each agent with the new name alone.
    #[cfg(unix)]
    #[test]
    fn a_renamed_skill_takes_its_old_copys_place() {
        let home = tempfile::tempdir().unwrap();
        let store = home.path().join(".agents/skills");
        put_computer_use(&store.join("computer-use"));
        let link = home.path().join(".claude/skills/computer-use");
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(store.join("computer-use"), &link).unwrap();
        let zo = home.path().join(".zo/skills/computer-use");
        put_computer_use(&zo);
        let agents = detected(&[("claude", "Claude"), ("codex", "Codex"), ("zo", "ZO")]);
        let old = [store.join("computer-use"), link, zo];
        let mut seeded: BTreeSet<PathBuf> = old.iter().map(|dir| dir.join(SKILL_FILE)).collect();

        seed_bundled_skills(home.path(), &[], &agents, &mut seeded);
        retire_bundled_skills(home.path(), &[], &agents);
        // A second look finds the places as the first left them.
        assert!(seed_bundled_skills(home.path(), &[], &agents, &mut seeded).is_empty());
        for dir in &old {
            assert!(
                std::fs::symlink_metadata(dir).is_err(),
                "{} still stands",
                dir.display()
            );
            assert!(
                dir.with_file_name("zerocode-computer")
                    .join(SKILL_FILE)
                    .is_file(),
                "nothing took the place of {}",
                dir.display()
            );
        }
    }

    /// A skill the person took out stays out under its new name, and a copy
    /// they changed stays beside the new one.
    #[test]
    fn a_renamed_skill_stays_out_where_the_person_took_it_out() {
        let home = tempfile::tempdir().unwrap();
        let agents = detected(&[("claude", "Claude"), ("codex", "Codex")]);
        let taken_out = home.path().join(".claude/skills/computer-use");
        let edited = home.path().join(".codex/skills/computer-use");
        put_skill(&edited, "---\nname: computer-use\n---\nmine\n");
        let mut seeded: BTreeSet<PathBuf> =
            [&taken_out, &edited].map(|dir| dir.join(SKILL_FILE)).into();
        for _ in 0..2 {
            seed_bundled_skills(home.path(), &[], &agents, &mut seeded);
            retire_bundled_skills(home.path(), &[], &agents);
        }
        assert!(!taken_out.with_file_name("zerocode-computer").exists());
        assert!(edited.join(SKILL_FILE).is_file());
        assert!(
            edited
                .with_file_name("zerocode-computer")
                .join(SKILL_FILE)
                .is_file()
        );
    }

    /// What a person made of the name stays: an edited copy, a file of theirs
    /// beside our text, a skill of their own, and an empty `SKILL.md` they
    /// have only begun.
    #[test]
    fn a_retired_name_a_person_uses_is_left_alone() {
        let edited = format!("{DESIGN_6365A0010}\n- 우리 팀 색은 초록이다.\n");
        for text in [
            edited.as_str(),
            "---\nname: design\ndescription: my own\n---\n",
            "",
        ] {
            let home = tempfile::tempdir().unwrap();
            let dir = home.path().join(".claude/skills/design");
            put_skill(&dir, text);
            let agents = detected(&[("claude", "Claude")]);
            assert!(retire_bundled_skills(home.path(), &[], &agents).is_empty());
            assert_eq!(std::fs::read_to_string(dir.join(SKILL_FILE)).unwrap(), text);
        }
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join(".claude/skills/design");
        put_skill(&dir, DESIGN_6365A0010);
        std::fs::write(dir.join("my-notes.md"), "- 우리 팀 색은 초록이다.\n").unwrap();
        let agents = detected(&[("claude", "Claude")]);
        assert!(retire_bundled_skills(home.path(), &[], &agents).is_empty());
        assert!(dir.join("my-notes.md").is_file() && dir.join(SKILL_FILE).is_file());
    }

    /// A link of ours goes with the store's copy it shows, a link a stopped
    /// run left dead goes too, and the window's Claude home — itself a link
    /// to the store — is no second copy.
    #[cfg(unix)]
    #[test]
    fn a_retired_skills_links_go_with_the_stores_copy() {
        use std::os::unix::fs::symlink;
        let home = tempfile::tempdir().unwrap();
        let store = home.path().join(".agents/skills");
        put_skill(&store.join("design"), DESIGN_6365A0010);
        let link = home.path().join(".claude/skills/design");
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        symlink(store.join("design"), &link).unwrap();
        let window = home.path().join("window-claude");
        std::fs::create_dir_all(&window).unwrap();
        symlink(&store, window.join("skills")).unwrap();
        let launched = vec![("claude".to_string(), window.clone())];
        let agents = detected(&[("claude", "Claude")]);

        retire_bundled_skills(home.path(), &launched, &agents);
        assert!(std::fs::symlink_metadata(&link).is_err(), "the link stayed");
        assert!(!store.join("design").exists());
        assert!(
            window.join("skills").is_dir(),
            "the window's home lost its link"
        );

        symlink(store.join("design"), &link).unwrap();
        retire_bundled_skills(home.path(), &launched, &agents);
        assert!(
            std::fs::symlink_metadata(&link).is_err(),
            "a dead link stayed"
        );
    }

    /// A store's copy a person changed stays, and so does the link that shows
    /// it; a link to a folder outside the store is somebody's, whatever text
    /// that folder holds.
    #[cfg(unix)]
    #[test]
    fn a_retired_skills_link_to_a_copy_that_stays_is_left_alone() {
        use std::os::unix::fs::symlink;
        let home = tempfile::tempdir().unwrap();
        let store = home.path().join(".agents/skills");
        put_skill(&store.join("design"), "---\nname: design\n---\nmine\n");
        let theirs = home.path().join("dotfiles/design");
        put_skill(&theirs, DESIGN_6365A0010);
        let to_store = home.path().join(".claude/skills/design");
        let elsewhere = home.path().join(".codex/skills/design");
        for (target, link) in [(&store.join("design"), &to_store), (&theirs, &elsewhere)] {
            std::fs::create_dir_all(link.parent().unwrap()).unwrap();
            symlink(target, link).unwrap();
        }
        let agents = detected(&[("claude", "Claude"), ("codex", "Codex")]);
        assert!(retire_bundled_skills(home.path(), &[], &agents).is_empty());
        for dir in [&to_store, &elsewhere] {
            assert!(dir.join(SKILL_FILE).is_file(), "{}", dir.display());
        }
        assert!(theirs.join(SKILL_FILE).is_file());
    }

    /// Make `dir` a folder nothing can be written in, or open it again. An
    /// empty one under a skill's new name is where that copy's write fails
    /// while the old copy beside it can still be removed.
    #[cfg(unix)]
    fn set_writable(dir: &Path, writable: bool) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(dir).unwrap();
        let mode = if writable { 0o755 } else { 0o555 };
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    /// The old name goes only where the new one is read (t-202444). A place
    /// the new copy could not be written keeps what it has, a copy or a link
    /// to the store's, and the next run writes the new one before the old
    /// one is taken.
    #[cfg(unix)]
    #[test]
    fn a_renamed_skill_keeps_its_old_copy_until_the_new_one_is_written() {
        for store_stands in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let in_store = home.path().join(".agents/skills/computer-use");
            let old = home.path().join(".claude/skills/computer-use");
            std::fs::create_dir_all(old.parent().unwrap()).unwrap();
            if store_stands {
                put_computer_use(&in_store);
                std::os::unix::fs::symlink(&in_store, &old).unwrap();
            } else {
                put_computer_use(&old);
            }
            let new = old.with_file_name("zerocode-computer");
            set_writable(&new, false);
            let agents = detected(&[("claude", "Claude")]);
            let mut seeded: BTreeSet<PathBuf> = [old.join(SKILL_FILE)].into();

            let outcomes = seed_bundled_skills(home.path(), &[], &agents, &mut seeded);
            assert!(
                outcomes.iter().any(
                    |row| row.path == new.join(SKILL_FILE) && row.state == InstallState::Failed
                ),
                "{outcomes:?}"
            );
            let gone = retire_bundled_skills(home.path(), &[], &agents);
            assert!(gone.is_empty(), "store stands: {store_stands}: {gone:?}");
            assert!(old.join(SKILL_FILE).is_file());

            set_writable(&new, true);
            seed_bundled_skills(home.path(), &[], &agents, &mut seeded);
            retire_bundled_skills(home.path(), &[], &agents);
            assert!(new.join(SKILL_FILE).is_file(), "{store_stands}");
            assert!(std::fs::symlink_metadata(&old).is_err(), "{store_stands}");
            assert!(!in_store.exists());
        }
    }

    /// A first write that failed is no look: the next seed tries it again. A
    /// place seen before that the person emptied stays empty.
    #[cfg(unix)]
    #[test]
    fn a_first_write_that_failed_is_tried_again_and_a_place_seen_before_stays_empty() {
        let home = tempfile::tempdir().unwrap();
        let unwritten = claude_skill_dir(home.path());
        let taken_out = unwritten.with_file_name("second-brain");
        set_writable(&unwritten, false);
        let agents = detected(&[("claude", "Claude")]);
        let mut seeded: BTreeSet<PathBuf> = [taken_out.join(SKILL_FILE)].into();
        seed_bundled_skills(home.path(), &[], &agents, &mut seeded);
        assert!(!seeded.contains(&unwritten.join(SKILL_FILE)));
        assert!(seeded.contains(&taken_out.join(SKILL_FILE)));

        set_writable(&unwritten, true);
        seed_bundled_skills(home.path(), &[], &agents, &mut seeded);
        assert!(unwritten.join(SKILL_FILE).is_file());
        assert!(seeded.contains(&unwritten.join(SKILL_FILE)));
        assert!(!taken_out.exists());
    }

    /// The store's old copy and the links that show it go together: kept
    /// while the store or one of those links' folders lacks the new name.
    #[cfg(unix)]
    #[test]
    fn a_renamed_skills_store_copy_and_its_links_go_together_or_not_at_all() {
        let home = tempfile::tempdir().unwrap();
        let store = home.path().join(".agents/skills");
        let old = store.join("computer-use");
        put_computer_use(&old);
        let links = [".claude/skills", ".zo/skills"].map(|root| {
            let link = home.path().join(root).join("computer-use");
            std::fs::create_dir_all(link.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(&old, &link).unwrap();
            link
        });
        let beside = links
            .clone()
            .map(|link| link.with_file_name("zerocode-computer"));
        let agents = detected(&[("claude", "Claude"), ("zo", "ZO")]);
        let carried = bundled_skill("zerocode-computer").unwrap();
        let all_stay = |case: &str| {
            let gone = retire_bundled_skills(home.path(), &[], &agents);
            assert!(gone.is_empty(), "{case}: {gone:?}");
            assert!(old.join(SKILL_FILE).is_file(), "{case}");
            for link in &links {
                assert!(link.join(SKILL_FILE).is_file(), "{case}");
            }
        };
        for dir in &beside {
            copy_of(carried, dir);
        }
        all_stay("the store lacks the new name");
        copy_of(carried, &store.join("zerocode-computer"));
        std::fs::remove_dir_all(&beside[1]).unwrap();
        all_stay("one link's folder lacks the new name");

        copy_of(carried, &beside[1]);
        retire_bundled_skills(home.path(), &[], &agents);
        assert!(!old.exists());
        for link in &links {
            assert!(std::fs::symlink_metadata(link).is_err());
        }
    }

    /// A skills folder that is a link to the store — the window's Claude
    /// home — is the store: an old copy the store keeps is not taken out
    /// through that folder either.
    #[cfg(unix)]
    #[test]
    fn a_renamed_skills_store_copy_that_stays_is_not_taken_through_a_linked_skills_folder() {
        let home = tempfile::tempdir().unwrap();
        let store = home.path().join(".agents/skills");
        let old = store.join("computer-use");
        put_computer_use(&old);
        let window = home.path().join("window-claude");
        std::fs::create_dir_all(&window).unwrap();
        std::os::unix::fs::symlink(&store, window.join("skills")).unwrap();
        let launched = vec![("claude".to_string(), window)];
        let link = home.path().join(".claude/skills/computer-use");
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&old, &link).unwrap();
        copy_of(
            bundled_skill("zerocode-computer").unwrap(),
            &store.join("zerocode-computer"),
        );
        let agents = detected(&[("claude", "Claude")]);
        let gone = retire_bundled_skills(home.path(), &launched, &agents);
        assert!(gone.is_empty(), "{gone:?}");
        assert!(old.join(SKILL_FILE).is_file());
        assert!(link.join(SKILL_FILE).is_file());
    }

    /// An agent that reads the store by itself reads the new name there: an
    /// old copy left in its own folder goes once the store holds the new one.
    /// An agent that reads only its own folder keeps its copy until then.
    #[test]
    fn a_renamed_skills_old_copy_in_a_store_readers_folder_goes_once_the_store_holds_the_new_one() {
        let home = tempfile::tempdir().unwrap();
        let store = home.path().join(".agents/skills");
        std::fs::create_dir_all(&store).unwrap();
        let old = home.path().join(".codex/skills/computer-use");
        put_computer_use(&old);
        let own_folder_only = home.path().join(".zo/skills/computer-use");
        put_computer_use(&own_folder_only);
        let agents = detected(&[("codex", "Codex"), ("zo", "ZO")]);
        assert!(retire_bundled_skills(home.path(), &[], &agents).is_empty());
        assert!(old.join(SKILL_FILE).is_file());

        put_skill(
            &store.join("zerocode-computer"),
            bundled_skill("zerocode-computer").unwrap().content,
        );
        assert_eq!(
            retire_bundled_skills(home.path(), &[], &agents),
            vec![old.clone()]
        );
        assert!(own_folder_only.join(SKILL_FILE).is_file());
    }

    /// A file under the new name is no copy of the skill, and the old one
    /// stays.
    #[test]
    fn a_file_under_a_renamed_skills_new_name_is_no_copy_of_it() {
        let home = tempfile::tempdir().unwrap();
        let old = home.path().join(".claude/skills/computer-use");
        put_computer_use(&old);
        std::fs::write(old.with_file_name("zerocode-computer"), "mine").unwrap();
        let agents = detected(&[("claude", "Claude")]);
        assert!(retire_bundled_skills(home.path(), &[], &agents).is_empty());
        assert!(old.join(SKILL_FILE).is_file());
    }

    /// A skill that left with no new name goes where it stands, asking for no
    /// other (v1.1.236's road, unchanged).
    #[test]
    fn a_retired_skill_with_no_new_name_goes_without_asking_for_one() {
        let home = tempfile::tempdir().unwrap();
        let ours = [
            ".agents/skills/design",
            ".codex/skills/design",
            ".zo/skills/design",
        ]
        .map(|dir| home.path().join(dir));
        for dir in &ours {
            put_skill(dir, DESIGN_6365A0010);
        }
        let agents = detected(&[("codex", "Codex"), ("zo", "ZO")]);
        assert_eq!(
            retire_bundled_skills(home.path(), &[], &agents).len(),
            ours.len()
        );
        assert!(ours.iter().all(|dir| !dir.exists()));
    }

    /// The store's place is looked at though no agent that reads the store by
    /// itself is installed: a skill the person took out of the store stays
    /// out, when another agent that links to it is found and when the
    /// window's Claude home, a link to the store, appears.
    #[cfg(unix)]
    #[test]
    fn a_skill_taken_out_of_the_store_stays_out_with_no_agent_that_reads_it() {
        for window_appears in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let store = home.path().join(".agents/skills");
            std::fs::create_dir_all(&store).unwrap();
            let in_store = store.join("orchestration");
            let mut seeded = BTreeSet::new();
            seed_bundled_skills(home.path(), &[], &rows(&["claude"]), &mut seeded);
            let claude = claude_skill_dir(home.path());
            assert_eq!(std::fs::read_link(&claude).unwrap(), in_store);
            std::fs::remove_dir_all(&in_store).unwrap();

            let mut launched = Vec::new();
            let mut agents = rows(&["claude"]);
            if window_appears {
                let window = home.path().join("window-claude");
                std::fs::create_dir_all(&window).unwrap();
                std::os::unix::fs::symlink(&store, window.join("skills")).unwrap();
                launched.push(("claude".to_string(), window));
            } else {
                agents = rows(&["claude", "zo"]);
            }
            seed_bundled_skills(home.path(), &launched, &agents, &mut seeded);
            assert!(!in_store.exists(), "window appears: {window_appears}");
            if !window_appears {
                // The agent found now is given a copy of its own.
                let zo = home.path().join(".zo/skills/orchestration");
                assert!(zo.join(SKILL_FILE).is_file() && !is_link(&zo));
            }
        }
    }

    /// An agent the window finds later — installed after the first run — is
    /// given the skills at the next seed; the agents seeded before are not
    /// written again.
    #[test]
    fn an_agent_detected_later_is_seeded_at_the_next_look() {
        let home = tempfile::tempdir().unwrap();
        let mut seeded = BTreeSet::new();
        let first = seed_bundled_skills(
            home.path(),
            &[],
            &detected(&[("claude", "Claude")]),
            &mut seeded,
        );
        assert_eq!(first.len(), BUNDLED_SKILLS.len());
        assert!(!home.path().join(".codex").exists());
        let later = seed_bundled_skills(
            home.path(),
            &[],
            &detected(&[("claude", "Claude"), ("codex", "Codex")]),
            &mut seeded,
        );
        assert_eq!(later.len(), BUNDLED_SKILLS.len(), "{later:?}");
        assert!(
            later
                .iter()
                .all(|outcome| outcome.agent == "codex" && outcome.state == InstallState::Written)
        );
    }

    /// The text of every bundled skill, and of every reference file beside it,
    /// is in the release book, so the copy this build writes reads as an
    /// earlier release, and is replaced, once a later build carries other
    /// text. A SKILL.md or a reference file changed without its line fails
    /// here, and the message is the line to add.
    #[test]
    fn every_bundled_skill_text_is_a_recorded_release() {
        let unrecorded: Vec<String> = BUNDLED_SKILLS
            .iter()
            .flat_map(|skill| {
                let own = (skill.name.to_string(), skill.content);
                let references = skill
                    .files
                    .iter()
                    .map(|(name, text)| (format!("{}/{name}", skill.name), *text));
                std::iter::once(own).chain(references)
            })
            .map(|(name, text)| (name, git_blob_id(text.as_bytes())))
            .filter(|(name, blob)| !released(name, blob))
            .map(|(name, blob)| format!("{name}\t{blob}"))
            .collect();
        assert!(
            unrecorded.is_empty(),
            "add these lines to crates/zerocode-core/src/skill_releases.tsv:\n{}",
            unrecorded.join("\n")
        );
        assert!(
            released("second-brain", "9f3b7dbce63228d46cb1f51864e4231186f213f3"),
            "an earlier release is no longer in the book"
        );
        assert!(
            released(
                "orchestration/verbs.md",
                "5ddd03741b16e730e3e2b02988d0e4d283213eb1"
            ),
            "an earlier reference file is no longer in the book"
        );
        assert_eq!(
            git_blob_id(VERBS_5DDD03741.as_bytes()),
            "5ddd03741b16e730e3e2b02988d0e4d283213eb1"
        );
    }

    /// The six agents the person named — Claude Code, Codex, zo, agy (the
    /// catalog's `antigravity`), Kimi and Grok — each get EVERY bundled skill in
    /// the root they read, and each reads it from there (t-32786, t-36920).
    /// Every one has a root: none is left unwired. Kimi has no root of its own
    /// and reads the shared `.agents` home. Two skills are named outright, so a
    /// skill this build lost is a failure here and not a loop that ran over
    /// fewer skills.
    #[test]
    fn every_bundled_skill_installs_for_each_of_the_six_agents_in_the_root_it_reads() {
        for named in ["plain-report", crate::agent_emulator::MOBILE_SKILL_NAME] {
            assert!(
                bundled_skill(named).is_some(),
                "this build carries no {named} skill"
            );
        }
        let six = [
            ("claude", ".claude/skills"),
            ("codex", ".codex/skills"),
            ("zo", ".zo/skills"),
            ("antigravity", ".gemini/config/skills"),
            ("kimi", ".agents/skills"),
            ("grok", ".grok/skills"),
        ];
        let rows: Vec<(String, String)> = six
            .iter()
            .map(|(agent, _)| {
                let spec = crate::agent::agent_spec(agent)
                    .unwrap_or_else(|| panic!("{agent} is not a catalog row"));
                (spec.id.to_string(), spec.name.to_string())
            })
            .collect();
        for skill in BUNDLED_SKILLS {
            let home = tempfile::tempdir().unwrap();
            let outcomes = install_bundled_skill(skill.name, home.path(), &[], &rows).unwrap();
            assert_eq!(outcomes.len(), six.len(), "{}", skill.name);
            let sources = discovery_sources(home.path(), &[]);
            for ((agent, root), outcome) in six.into_iter().zip(&outcomes) {
                assert_eq!(outcome.agent, agent);
                assert_eq!(
                    outcome.state,
                    InstallState::Written,
                    "{} for {agent}: {}",
                    skill.name,
                    outcome.detail
                );
                assert_eq!(
                    outcome.path,
                    home.path().join(root).join(skill.name).join(SKILL_FILE),
                    "{} for {agent}",
                    skill.name
                );
                assert_eq!(
                    std::fs::read_to_string(&outcome.path).unwrap(),
                    skill.content,
                    "{} for {agent}",
                    skill.name
                );
                let own = install_root(agent, &sources)
                    .unwrap_or_else(|| panic!("{agent} has no skills root"));
                // The store's keeper watches the same folder the install
                // writes: the two names of agy's moved together (t-164361),
                // and no test held the keeper's (t-164704).
                if let Some(keeper) = crate::library::agents::agent(agent)
                    .filter(|known| !known.own_skills.is_empty())
                {
                    assert!(
                        keeper
                            .own_skills
                            .iter()
                            .any(|folder| home.path().join(folder) == own.path),
                        "{agent}: the store's keeper watches {:?}",
                        keeper.own_skills
                    );
                }
                let found = crate::skill::scan(own);
                let read = found
                    .iter()
                    .find(|candidate| candidate.name == skill.name)
                    .unwrap_or_else(|| {
                        panic!("{agent}: {} is not found in its own root", skill.name)
                    });
                assert!(
                    crate::skill::agent_reads_skill(agent, read),
                    "{agent} does not read the root {} was installed into",
                    skill.name
                );
            }
        }
    }

    /// The skill's two lists are the table's rows, as the table renders them:
    /// a row added to the lint's table reaches the agents that read the skill,
    /// and the limits the skill names are the lint's own constants.
    #[test]
    fn the_plain_report_skill_lists_exactly_the_rows_of_the_lint_table() {
        use crate::plain_text::{EN_SENTENCE_WORDS_MAX, KO_SENTENCE_CHARS_MAX, Language, rules};
        assert!(
            bundled_skill("plain-report").is_some(),
            "this build carries no plain-report skill"
        );
        let content = bundled_skill("plain-report").map_or("", |skill| skill.content);
        for (code, language) in [("ko", Language::Korean), ("en", Language::English)] {
            let begin = format!("<!-- plain-rules:{code}:begin -->\n");
            let end = format!("<!-- plain-rules:{code}:end -->");
            let block = content
                .split_once(&begin)
                .and_then(|(_, rest)| rest.split_once(&end))
                .map_or("", |(block, _)| block);
            // The first two lines of the block are the header and its rule.
            let listed: Vec<&str> = block.lines().skip(2).collect();
            let rendered: Vec<String> = rules()
                .iter()
                .filter(|rule| rule.language == language)
                .map(|rule| format!("| {} | {} |", rule.shown, rule.plain))
                .collect();
            assert!(!rendered.is_empty(), "the table has no {code} rows");
            assert_eq!(
                listed,
                rendered,
                "the {code} list of the skill drifted from the table; its rows should read:\n{}",
                rendered.join("\n")
            );
        }
        assert!(
            content.contains(&format!("{KO_SENTENCE_CHARS_MAX}자 안에서")),
            "the skill names a Korean limit other than the lint's"
        );
        assert!(
            content.contains(&format!("Use {EN_SENTENCE_WORDS_MAX} words or fewer")),
            "the skill names an English limit other than the lint's"
        );
    }

    /// A real model's first turn looked at the folder instead of loading
    /// these three (t-164361, 2026-12-08: Claude in 4 of 18 first turns).
    /// Every agent and bot picks a skill by its description, so each now
    /// says what asks for it and to load it before anything else — in the
    /// part zo shows its model, the first 240 characters
    /// (`MAX_SKILL_DESCRIPTION_CHARS` in zo's prompt; orchestration's said
    /// when to load it only past there) — inside the Agent Skills limit of
    /// 1,024 characters.
    ///
    /// The two that make a page ask for it only when the page is an HTML
    /// artifact, and say there what they are not for: the review of
    /// t-164361 found 「마크다운 보고서로 만들어 줘」 (plain-report's) and
    /// 「React 앱에 … 대시보드 컴포넌트」 (code) inside the earlier wording
    /// (t-164704).
    #[test]
    fn a_skill_a_first_turn_skipped_says_to_load_it_first() {
        const ZO_SHOWS: usize = 240;
        for (name, asked, first, not_for) in [
            (
                "artifact-design",
                "만들 것이 HTML 아티팩트일 때만",
                "이 스킬부터 불러 읽는다",
                Some("마크다운·글 보고서(plain-report)나 앱·저장소의 코드 작업에는 쓰지 않는다"),
            ),
            (
                "dataviz",
                "HTML 아티팩트에 차트·지표 카드·대시보드를 그릴 때만",
                "이 스킬부터 불러 읽는다",
                Some("앱·저장소 코드의 차트·대시보드 컴포넌트 작업에는 쓰지 않는다"),
            ),
            ("orchestration", "병렬로 돌리기", "load this first", None),
        ] {
            let content = bundled_skill(name).map_or("", |skill| skill.content);
            let description = crate::skill::summarize(content)
                .description
                .unwrap_or_default();
            let shown: String = description.chars().take(ZO_SHOWS).collect();
            assert!(
                shown.contains(asked)
                    && shown.contains(first)
                    && not_for.is_none_or(|not_for| shown.contains(not_for)),
                "{name}: {shown}"
            );
            assert!(description.chars().count() <= 1_024, "{name}");
        }
    }

    /// The errand skill is quick by the effort it asks for: the turn it is
    /// loaded in goes on at low effort in the session that talks with the
    /// person (six errands in 47.5 s; the same six through a helper were not
    /// done after 331, for whoever talks with the person looks again at their
    /// own effort — 2026-12-24). So it names an effort and no fork, and says
    /// when it must stay unloaded: a turn that also writes code keeps the
    /// effort the person chose. What it types are the browser door's verbs.
    #[test]
    fn the_web_errand_skill_lowers_its_own_turn_and_says_when_not_to_load_it() {
        let content = bundled_skill("web-errand").map_or("", |skill| skill.content);
        let front = content.split("\n---\n").next().unwrap_or_default();
        assert!(front.contains("\neffort: low"), "{front}");
        assert!(!front.contains("\ncontext:"), "{front}");
        for says in [
            "the WHOLE of what was asked",
            "asks for code",
            "do not load it",
        ] {
            assert!(front.contains(says), "{says}");
        }
        let typed: Vec<&str> = content
            .split(['\n', '&', ';', '`'])
            .filter_map(|part| {
                let part = part.trim_start();
                part.strip_prefix("B ")
                    .or_else(|| part.strip_prefix("zerocode-browser "))
            })
            .filter_map(|line| line.split_whitespace().next())
            .collect();
        assert!(typed.len() > 8, "{typed:?}");
        // Several errands at once: opened, handed in and waited for.
        let hands = typed.iter().filter(|verb| **verb == "hand").count();
        assert_eq!(hands, 3, "{typed:?}");
        for verb in typed {
            assert!(
                crate::agent_browser::VERBS.contains(&verb)
                    || verb == crate::browser_hand::HAND_VERB,
                "{verb}"
            );
        }
    }

    #[test]
    fn a_name_this_build_does_not_carry_is_refused() {
        let home = tempfile::tempdir().unwrap();
        assert!(
            install_bundled_skill(
                "../etc/passwd",
                home.path(),
                &[],
                &detected(&[("claude", "Claude")])
            )
            .is_err()
        );
        assert!(!home.path().join(".claude").exists());
    }
    /// Once the common store stands, an agent that reads it by itself gets
    /// the shipped skill there, once — not a second copy in its own folder,
    /// which the window's store keeper would only move in again. Claude Code
    /// (whose window home IS the store, and whose own folder holds a link to
    /// the store's copy) and an agent that reads only its own folder keep
    /// theirs.
    #[test]
    fn a_shipped_skill_goes_into_the_store_for_every_agent_that_reads_it() {
        let home = tempfile::tempdir().unwrap();
        let store = home.path().join(".agents/skills");
        std::fs::create_dir_all(&store).unwrap();
        let rows: Vec<(String, String)> = ["claude", "codex", "grok", "kiro", "antigravity"]
            .iter()
            .map(|id| ((*id).to_string(), (*id).to_string()))
            .collect();
        let skill = BUNDLED_SKILLS[0];
        let outcomes = install_bundled_skill(skill.name, home.path(), &[], &rows).unwrap();
        let at = |agent: &str| -> Vec<PathBuf> {
            outcomes
                .iter()
                .filter(|outcome| outcome.agent == agent)
                .map(|outcome| outcome.path.clone())
                .collect()
        };
        let in_store = store.join(skill.name).join(SKILL_FILE);
        assert_eq!(at("codex"), vec![in_store.clone()]);
        assert_eq!(at("grok"), vec![in_store.clone()]);
        assert_eq!(
            at("claude"),
            vec![
                home.path()
                    .join(".claude/skills")
                    .join(skill.name)
                    .join(SKILL_FILE)
            ]
        );
        assert_eq!(
            at("kiro"),
            vec![
                home.path()
                    .join(".kiro/skills")
                    .join(skill.name)
                    .join(SKILL_FILE)
            ]
        );
        assert!(!home.path().join(".codex/skills").join(skill.name).exists());
        let copies = bundled_copies(skill.name, home.path(), &[], &rows).unwrap();
        assert_eq!(
            copies.iter().filter(|copy| copy.path == in_store).count(),
            1,
            "two agents that read the store hold one copy there"
        );
    }

    /// Whether `path` is a link itself.
    #[cfg(unix)]
    fn is_link(path: &Path) -> bool {
        std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink())
    }

    fn rows(ids: &[&str]) -> Vec<(String, String)> {
        ids.iter()
            .map(|id| ((*id).to_string(), (*id).to_string()))
            .collect()
    }

    /// The person (2026-11-13): 「겹치는거없이 동봉은 하나만 설치되고 모든
    /// 모델들이 같이 써야해.. 연결되게」. With the store standing, the skill's
    /// files are written once, into the store; Claude Code's and zo's own
    /// folders get a link to that one folder, and Kiro and Antigravity — not
    /// read to follow a link — a copy of the same text. The store written
    /// with no agent that reads it by itself among those installed: a link
    /// to nothing would be no skill.
    #[cfg(unix)]
    #[test]
    fn a_shipped_skill_is_one_folder_in_the_store_and_a_link_where_an_agent_follows_one() {
        let home = tempfile::tempdir().unwrap();
        let store = home.path().join(".agents/skills");
        std::fs::create_dir_all(&store).unwrap();
        let skill = bundled_skill("orchestration").unwrap();
        let agents = rows(&["claude", "zo", "kiro", "antigravity"]);
        let outcomes = install_bundled_skill(skill.name, home.path(), &[], &agents).unwrap();
        assert_eq!(outcomes.len(), 4, "{outcomes:?}");
        for outcome in &outcomes {
            assert_eq!(outcome.state, InstallState::Written, "{outcome:?}");
        }
        let in_store = store.join(skill.name);
        assert!(in_store.is_dir() && !is_link(&in_store));
        assert_eq!(
            std::fs::read_to_string(in_store.join(SKILL_FILE)).unwrap(),
            skill.content
        );
        for linked in [".claude/skills", ".zo/skills"] {
            let dir = home.path().join(linked).join(skill.name);
            assert!(is_link(&dir), "{linked} holds no link");
            assert_eq!(std::fs::read_link(&dir).unwrap(), in_store);
        }
        for copied in [".kiro/skills", ".gemini/config/skills"] {
            let dir = home.path().join(copied).join(skill.name);
            assert!(dir.is_dir() && !is_link(&dir), "{copied} holds no copy");
            assert_eq!(
                std::fs::read_to_string(dir.join(SKILL_FILE)).unwrap(),
                skill.content
            );
            for (file, text) in skill.files {
                assert_eq!(std::fs::read_to_string(dir.join(file)).unwrap(), *text);
            }
        }
        // One text: what the store's file says is what a linked agent reads.
        std::fs::write(in_store.join(SKILL_FILE), "edited in the store").unwrap();
        assert_eq!(
            std::fs::read_to_string(
                home.path()
                    .join(".zo/skills")
                    .join(skill.name)
                    .join(SKILL_FILE)
            )
            .unwrap(),
            "edited in the store"
        );
        std::fs::write(in_store.join(SKILL_FILE), skill.content).unwrap();
        // The second install changes nothing.
        let again = install_bundled_skill(skill.name, home.path(), &[], &agents).unwrap();
        for outcome in &again {
            assert_eq!(outcome.state, InstallState::Unchanged, "{outcome:?}");
        }
        assert!(is_link(
            &home.path().join(".claude/skills").join(skill.name)
        ));
    }

    /// The window's Claude home: its `skills` folder is a link to the store,
    /// so the skill's folder there IS the store's. The install writes the
    /// store's copy once and never makes the store's folder a link to itself.
    #[cfg(unix)]
    #[test]
    fn a_home_whose_skills_folder_is_the_store_is_written_as_the_store() {
        let home = tempfile::tempdir().unwrap();
        let store = home.path().join(".agents/skills");
        std::fs::create_dir_all(&store).unwrap();
        let window = home.path().join("window-claude");
        std::fs::create_dir_all(&window).unwrap();
        std::os::unix::fs::symlink(&store, window.join("skills")).unwrap();
        let launched = vec![("claude".to_string(), window.clone())];
        let skill = bundled_skill("second-brain").unwrap();
        let outcomes =
            install_bundled_skill(skill.name, home.path(), &launched, &rows(&["claude"])).unwrap();
        assert_eq!(outcomes.len(), 2, "{outcomes:?}");
        let through = window.join("skills").join(skill.name).join(SKILL_FILE);
        let row = outcomes.iter().find(|row| row.path == through).unwrap();
        assert_eq!(row.state, InstallState::Written, "{row:?}");
        let in_store = store.join(skill.name);
        assert!(
            in_store.is_dir() && !is_link(&in_store),
            "the store's folder became a link"
        );
        assert_eq!(
            std::fs::read_to_string(in_store.join(SKILL_FILE)).unwrap(),
            skill.content
        );
        let again =
            install_bundled_skill(skill.name, home.path(), &launched, &rows(&["claude"])).unwrap();
        assert!(
            again.iter().all(|row| row.state == InstallState::Unchanged),
            "{again:?}"
        );
    }

    /// An agent that keeps a copy keeps the store's text: an install that
    /// brings the store's copy up brings its copy up in the same run.
    #[test]
    fn a_copy_kept_beside_the_store_follows_the_store_in_the_same_install() {
        let home = tempfile::tempdir().unwrap();
        let store = home.path().join(".agents/skills");
        for root in [store.clone(), home.path().join(".kiro/skills")] {
            let dir = root.join("second-brain");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(SKILL_FILE), SECOND_BRAIN_9F3B7DBCE).unwrap();
        }
        let outcomes =
            install_bundled_skill("second-brain", home.path(), &[], &rows(&["codex", "kiro"]))
                .unwrap();
        assert!(
            outcomes
                .iter()
                .all(|row| row.state == InstallState::Written),
            "{outcomes:?}"
        );
        let carried = bundled_skill("second-brain").unwrap().content;
        for root in [store, home.path().join(".kiro/skills")] {
            assert_eq!(
                std::fs::read_to_string(root.join("second-brain").join(SKILL_FILE)).unwrap(),
                carried
            );
        }
    }

    /// A link whose target is gone, in a folder that takes a link: replaced by
    /// a link to the store's copy.
    #[cfg(unix)]
    #[test]
    fn a_dead_link_in_a_linked_folder_becomes_a_link_to_the_store() {
        let home = tempfile::tempdir().unwrap();
        let store = home.path().join(".agents/skills");
        std::fs::create_dir_all(&store).unwrap();
        let dir = claude_skill_dir(home.path());
        std::fs::create_dir_all(dir.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(home.path().join("gone/orchestration"), &dir).unwrap();
        let outcomes =
            install_bundled_skill("orchestration", home.path(), &[], &rows(&["claude"])).unwrap();
        assert_eq!(outcomes[0].state, InstallState::Written, "{outcomes:?}");
        assert!(outcomes[0].detail.contains("끊어진 링크"));
        assert_eq!(
            std::fs::read_link(&dir).unwrap(),
            store.join("orchestration")
        );
        assert_eq!(
            std::fs::read_to_string(dir.join(SKILL_FILE)).unwrap(),
            bundled_skill("orchestration").unwrap().content
        );
    }

    /// A copy installed before the store stood: every file the skill ships,
    /// in this build's text, in the folder an agent reads.
    #[cfg(unix)]
    fn copy_of(skill: &BundledSkill, dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join(SKILL_FILE), skill.content).unwrap();
        for (file, text) in skill.files {
            std::fs::write(dir.join(file), text).unwrap();
        }
    }

    /// Install `name` for Claude Code with the store standing, and say what
    /// its folder became.
    #[cfg(unix)]
    fn install_for_claude(home: &Path, name: &str) -> SkillInstallOutcome {
        std::fs::create_dir_all(home.join(".agents/skills")).unwrap();
        let mut outcomes = install_bundled_skill(name, home, &[], &rows(&["claude"])).unwrap();
        assert_eq!(outcomes.len(), 1, "{outcomes:?}");
        outcomes.remove(0)
    }

    /// A copy of ours — this build's text, an earlier release's, a reference
    /// file of an earlier release, Finder's file beside them — gives way to a
    /// link to the store's; nothing of it is left beside the link, and the
    /// install after changes nothing.
    #[cfg(unix)]
    #[test]
    fn a_copy_of_ours_gives_way_to_a_link_to_the_store() {
        let orchestration = bundled_skill("orchestration").unwrap();
        let second_brain = bundled_skill("second-brain").unwrap();
        type Shape = fn(&Path);
        let cases: [(&str, &BundledSkill, Shape); 4] = [
            ("current", orchestration, |_| {}),
            ("stale skill file", second_brain, |dir| {
                std::fs::write(dir.join(SKILL_FILE), SECOND_BRAIN_9F3B7DBCE).unwrap();
            }),
            ("stale reference file", orchestration, |dir| {
                std::fs::write(dir.join(VERBS), VERBS_5DDD03741).unwrap();
            }),
            ("finder's file", orchestration, |dir| {
                std::fs::write(dir.join(FINDER_FILE), [0u8, 1, 2]).unwrap();
            }),
        ];
        for (case, skill, shape) in cases {
            let home = tempfile::tempdir().unwrap();
            let dir = home.path().join(".claude/skills").join(skill.name);
            copy_of(skill, &dir);
            shape(&dir);
            let outcome = install_for_claude(home.path(), skill.name);
            assert_eq!(outcome.state, InstallState::Written, "{case}: {outcome:?}");
            assert!(
                outcome.detail.contains("링크로 바꿨습니다"),
                "{case}: {outcome:?}"
            );
            assert!(is_link(&dir), "{case}: still a copy");
            let in_store = home.path().join(".agents/skills").join(skill.name);
            assert_eq!(std::fs::read_link(&dir).unwrap(), in_store, "{case}");
            assert_eq!(
                std::fs::read_to_string(dir.join(SKILL_FILE)).unwrap(),
                skill.content,
                "{case}"
            );
            let left: Vec<String> = std::fs::read_dir(dir.parent().unwrap())
                .unwrap()
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect();
            assert_eq!(left, vec![skill.name.to_string()], "{case}: left beside it");
            assert!(
                !home.path().join(".claude").join(SWAP_FOLDER).exists(),
                "{case}: the swap folder stayed"
            );
            let again = install_for_claude(home.path(), skill.name);
            assert_eq!(again.state, InstallState::Unchanged, "{case}: {again:?}");
        }
    }

    /// A copy a person touched — one letter of `SKILL.md` changed, or a file
    /// of their own put beside it — is never replaced by a link: the edit
    /// stays as it was, the install says so, and the copy is left a copy.
    #[cfg(unix)]
    #[test]
    fn a_copy_a_person_touched_stays_a_copy() {
        let skill = bundled_skill("orchestration").unwrap();
        let edited = skill.content.replacen("orchestration", "orchestratioN", 1);
        assert_ne!(edited, skill.content);
        type Shape<'a> = Box<dyn Fn(&Path) + 'a>;
        let cases: [(&str, Shape<'_>); 3] = [
            (
                "one letter",
                Box::new(|dir: &Path| std::fs::write(dir.join(SKILL_FILE), &edited).unwrap()),
            ),
            (
                "a file of their own",
                Box::new(|dir: &Path| std::fs::write(dir.join("notes.md"), "mine").unwrap()),
            ),
            (
                "an edited reference file",
                Box::new(|dir: &Path| std::fs::write(dir.join(VERBS), "my verbs").unwrap()),
            ),
        ];
        for (case, shape) in cases {
            let home = tempfile::tempdir().unwrap();
            let dir = home.path().join(".claude/skills").join(skill.name);
            copy_of(skill, &dir);
            shape(&dir);
            let before: Vec<(String, Vec<u8>)> = {
                let mut files: Vec<(String, Vec<u8>)> = std::fs::read_dir(&dir)
                    .unwrap()
                    .flatten()
                    .map(|entry| {
                        (
                            entry.file_name().to_string_lossy().into_owned(),
                            std::fs::read(entry.path()).unwrap(),
                        )
                    })
                    .collect();
                files.sort();
                files
            };
            let outcome = install_for_claude(home.path(), skill.name);
            assert!(!is_link(&dir), "{case}: replaced by a link");
            assert_ne!(outcome.state, InstallState::Failed, "{case}: {outcome:?}");
            let mut after: Vec<(String, Vec<u8>)> = std::fs::read_dir(&dir)
                .unwrap()
                .flatten()
                .map(|entry| {
                    (
                        entry.file_name().to_string_lossy().into_owned(),
                        std::fs::read(entry.path()).unwrap(),
                    )
                })
                .collect();
            after.sort();
            assert_eq!(after, before, "{case}: the person's copy changed");
        }
        // The one-letter edit is named as kept.
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join(".claude/skills").join(skill.name);
        copy_of(skill, &dir);
        std::fs::write(dir.join(SKILL_FILE), &edited).unwrap();
        let outcome = install_for_claude(home.path(), skill.name);
        assert_eq!(outcome.state, InstallState::Kept, "{outcome:?}");
    }

    /// A skills folder whose names cannot be exchanged — here one its owner
    /// may not write — keeps the copy, kept the store's text: the install
    /// takes the copy road, never a half-made link, and leaves nothing beside.
    #[cfg(unix)]
    #[test]
    fn a_skills_folder_that_refuses_the_exchange_keeps_the_copy() {
        use std::os::unix::fs::PermissionsExt;
        let skill = bundled_skill("orchestration").unwrap();
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join(".claude/skills");
        let dir = root.join(skill.name);
        copy_of(skill, &dir);
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o555)).unwrap();
        let outcome = install_for_claude(home.path(), skill.name);
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(outcome.state, InstallState::Unchanged, "{outcome:?}");
        assert!(dir.is_dir() && !is_link(&dir));
        assert_eq!(
            std::fs::read_to_string(dir.join(SKILL_FILE)).unwrap(),
            skill.content
        );
        let names: Vec<String> = std::fs::read_dir(&root)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec![skill.name.to_string()]);
        assert!(!home.path().join(".claude").join(SWAP_FOLDER).exists());
    }

    /// The exchange is one step: each name then holds what the other did —
    /// a folder and a link here, the two a swap trades.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn an_exchange_trades_two_names_at_once() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("folder");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("mark"), "copy").unwrap();
        let target = home.path().join("target");
        std::fs::create_dir(&target).unwrap();
        let link = home.path().join("link");
        make_link(&target, &link).unwrap();
        exchange(&link, &folder).unwrap();
        assert!(is_link(&folder));
        assert_eq!(std::fs::read_link(&folder).unwrap(), target);
        assert!(!is_link(&link));
        assert_eq!(std::fs::read_to_string(link.join("mark")).unwrap(), "copy");
    }

    /// The swap never names the skill twice and never leaves it unnamed: the
    /// one call that moves the copy is the exchange, and no plain rename
    /// takes the skill's name away from the copy first.
    #[test]
    fn a_swap_moves_the_copy_only_by_the_exchange() {
        let source = include_str!("skill_install.rs");
        let at = source.find("fn swap_for_link(").unwrap();
        let body = &source[at..at + source[at..].find("\n}\n").unwrap()];
        assert!(body.contains("exchange(&staged, dir)"), "{body}");
        assert!(!body.contains("rename("), "{body}");
    }

    /// What a swap cut short left beside the skills folder is settled by the
    /// next install, and nothing of it is read as a skill meanwhile: a link
    /// never exchanged goes; a copy of ours the exchange moved goes; a copy
    /// whose name stands empty comes back to it; a copy a person changed
    /// stays where it is.
    #[cfg(unix)]
    #[test]
    fn what_a_cut_short_swap_left_is_settled_by_the_next_install() {
        let skill = bundled_skill("orchestration").unwrap();
        let swap_of = |home: &Path| home.join(".claude").join(SWAP_FOLDER);
        let in_store = |home: &Path| home.join(".agents/skills").join(skill.name);

        // A link made, the process stopped before the exchange.
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join(".claude/skills").join(skill.name);
        copy_of(skill, &dir);
        copy_of(skill, &in_store(home.path()));
        std::fs::create_dir_all(swap_of(home.path())).unwrap();
        make_link(
            &in_store(home.path()),
            &swap_of(home.path()).join(skill.name),
        )
        .unwrap();
        let outcome = install_for_claude(home.path(), skill.name);
        assert_eq!(outcome.state, InstallState::Written, "{outcome:?}");
        assert!(is_link(&dir));
        assert!(!swap_of(home.path()).exists(), "link never exchanged");

        // The exchange made, the process stopped before the copy went.
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join(".claude/skills").join(skill.name);
        copy_of(skill, &in_store(home.path()));
        std::fs::create_dir_all(dir.parent().unwrap()).unwrap();
        make_link(&in_store(home.path()), &dir).unwrap();
        copy_of(skill, &swap_of(home.path()).join(skill.name));
        let outcome = install_for_claude(home.path(), skill.name);
        assert_eq!(outcome.state, InstallState::Unchanged, "{outcome:?}");
        assert!(is_link(&dir));
        assert!(!swap_of(home.path()).exists(), "copy of ours left");

        // The name standing empty: the copy comes back, then gives way.
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join(".claude/skills").join(skill.name);
        copy_of(skill, &in_store(home.path()));
        std::fs::create_dir_all(dir.parent().unwrap()).unwrap();
        copy_of(skill, &swap_of(home.path()).join(skill.name));
        let outcome = install_for_claude(home.path(), skill.name);
        assert_eq!(outcome.state, InstallState::Written, "{outcome:?}");
        assert!(is_link(&dir));
        assert!(!swap_of(home.path()).exists(), "copy not brought back");

        // A copy a person changed, left by the exchange: it stays.
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join(".claude/skills").join(skill.name);
        copy_of(skill, &in_store(home.path()));
        std::fs::create_dir_all(dir.parent().unwrap()).unwrap();
        make_link(&in_store(home.path()), &dir).unwrap();
        let left = swap_of(home.path()).join(skill.name);
        copy_of(skill, &left);
        std::fs::write(left.join("notes.md"), "mine").unwrap();
        install_for_claude(home.path(), skill.name);
        assert_eq!(
            std::fs::read_to_string(left.join("notes.md")).unwrap(),
            "mine"
        );
        let names: Vec<String> = std::fs::read_dir(dir.parent().unwrap())
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names,
            vec![skill.name.to_string()],
            "nothing beside the skill"
        );
    }

    /// The machine this was written for (2026-11-13): every shipped skill as
    /// a copy in Claude Code's, zo's, Kiro's and Antigravity's folders and in
    /// the store. One install of each leaves the store's folder the only one
    /// for Claude Code and zo, and a copy of the same text for the others.
    #[cfg(unix)]
    #[test]
    fn four_folders_of_copies_become_two_of_links_and_two_of_the_same_copies() {
        let home = tempfile::tempdir().unwrap();
        let roots = [
            ".agents/skills",
            ".claude/skills",
            ".zo/skills",
            ".kiro/skills",
            ".gemini/config/skills",
        ];
        for skill in BUNDLED_SKILLS {
            for root in roots {
                copy_of(skill, &home.path().join(root).join(skill.name));
            }
        }
        let agents = rows(&["claude", "zo", "kiro", "antigravity"]);
        for skill in BUNDLED_SKILLS {
            let outcomes = install_bundled_skill(skill.name, home.path(), &[], &agents).unwrap();
            assert!(
                outcomes.iter().all(|row| row.state != InstallState::Failed),
                "{outcomes:?}"
            );
            let in_store = home.path().join(".agents/skills").join(skill.name);
            for linked in [".claude/skills", ".zo/skills"] {
                let dir = home.path().join(linked).join(skill.name);
                assert_eq!(
                    std::fs::read_link(&dir).unwrap(),
                    in_store,
                    "{}",
                    skill.name
                );
            }
            for copied in [".kiro/skills", ".gemini/config/skills"] {
                let dir = home.path().join(copied).join(skill.name);
                assert!(!is_link(&dir));
                assert_eq!(
                    std::fs::read_to_string(dir.join(SKILL_FILE)).unwrap(),
                    skill.content
                );
            }
            let again = install_bundled_skill(skill.name, home.path(), &[], &agents).unwrap();
            assert!(
                again.iter().all(|row| row.state == InstallState::Unchanged),
                "{again:?}"
            );
        }
    }
}
