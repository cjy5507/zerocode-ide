//! What a permission rule says of files. A rule and a call are compared by the
//! files they name, not by how they spell them: `.env`, `./.env`, `src/../.env`,
//! the whole path of it and a link to it are one file.

use std::borrow::Cow;
use std::path::{is_separator, Path, PathBuf};

use core_types::paths::{normalize_path_components, resolve_for_boundary_check, user_home};
use glob::{MatchOptions, Pattern};
use zerocode_core::git_dir;

use super::{About, Folders, PermissionRuleMatcher};
use crate::file_ops::additional_workspace_roots;

/// The files the rule of a file tool names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Files {
    /// Where they really lie. An allow holds for no other file.
    allowed: Pattern,
    /// Every way to them, for a refusal or a question.
    refused: Vec<Pattern>,
}

impl Files {
    /// The files a rule names whose text reads as `matcher`, a path of it read
    /// from `folder`, as the file tools read a path. `None` for a rule about every
    /// file.
    ///
    /// An allow names the files it says and no more. A refusal reads its rule as
    /// widely as the rule may have been meant.
    pub(super) fn named_by(matcher: &PermissionRuleMatcher, folder: &Path) -> Option<Self> {
        let last_name = |path: &str| path.rfind(is_separator).map_or(0, |at| at + 1);
        // The rule as a pattern, how much of it is a plain path, and what follows.
        let (rule, plain, wild) = match matcher {
            PermissionRuleMatcher::Exact(path) => (Pattern::escape(path), path.as_str(), String::new()),
            PermissionRuleMatcher::Prefix(start) => {
                let (plain, name) = start.split_at(last_name(start));
                (String::new(), plain, format!("{}*", Pattern::escape(name)))
            }
            PermissionRuleMatcher::Glob(pattern) => {
                let rule = pattern.as_str();
                let (plain, wild) = rule.split_at(last_name(&rule[..rule.find(['*', '?', '['])?]));
                (rule.to_string(), plain, wild.to_string())
            }
            PermissionRuleMatcher::Any | PermissionRuleMatcher::Host(_) | PermissionRuleMatcher::Files(_) => return None,
        };
        let below = |place: &str| {
            let place = Pattern::escape(place);
            let slash = if wild.is_empty() || place.ends_with(is_separator) { "" } else { "/" };
            format!("{place}{slash}{wild}")
        };
        let from = from_home(plain);
        let (written, real) = places(&from, folder);
        let named = below(&if from.has_root() { whole(&written) } else { seen_from(folder, &written) });
        // Through a link, or in the spelling the disk has for it.
        let elsewhere = (real != written).then(|| below(&whole(&real)));
        let allowed = Pattern::new(elsewhere.as_ref().unwrap_or(&named)).ok()?;

        let mut ways: Vec<String> = std::iter::once(named).chain(elsewhere).collect();
        // A name alone, or with all it holds, is met in every folder below, as in a
        // `.gitignore`.
        let name = rule.strip_suffix("/**").unwrap_or(&rule).trim_end_matches(is_separator);
        if !name.is_empty() && !name.contains(is_separator) {
            ways.push(format!("./**/{rule}"));
        }
        // `/src/**` is the folder's own `src` in a rule written for Claude Code.
        if let Some(own) = rule.strip_prefix('/').filter(|own| !own.starts_with('/')) {
            ways.push(format!("./{own}"));
        }
        // What names a folder names all that it holds.
        let and_below = |way: &str| {
            let way = way.trim_end_matches(is_separator);
            [way.to_string(), format!("{way}/**")]
        };
        let mut refused: Vec<Pattern> = ways.iter().flat_map(|way| and_below(way)).filter_map(|way| Pattern::new(&way).ok()).collect();
        if rule.starts_with('*') {
            // A rule that begins with a wildcard refuses outside the folder too, and in
            // it by the whole path, unless the way to the folder alone would meet it.
            let all_in_it = format!("{}/", whole(folder));
            for rule in and_below(&rule) {
                let pattern = |start: &str| Pattern::new(&format!("{start}{rule}")).ok();
                let meets = |start: &str, place: &str| pattern(start).is_some_and(|pattern| holds_for(&pattern, place));
                refused.extend(pattern("//"));
                refused.extend(pattern("/").filter(|_| meets("/", &all_in_it) == meets("./", "./")));
            }
        }
        Some(Self { allowed, refused })
    }

    /// Whether an allow of these files holds for the one at `text`.
    pub(super) fn let_through(&self, text: &str) -> bool {
        self.allowed.matches(text)
    }

    /// Whether a refusal of these files, or a question about them, holds for the
    /// one at `text`.
    pub(super) fn hold_back(&self, text: &str) -> bool {
        self.refused.iter().any(|pattern| holds_for(pattern, text))
    }
}

/// Whether a refusal by `pattern` holds for the file at `text`: in any case of the
/// letters where a file is found by any.
fn holds_for(pattern: &Pattern, text: &str) -> bool {
    let case_sensitive = !cfg!(any(target_os = "macos", windows));
    pattern.matches_with(text, MatchOptions { case_sensitive, ..MatchOptions::new() })
}

/// The file or folder a call names by `path`: where it really lies, which an allow
/// has to name, and the way the call takes to it. Each is the whole path, the path
/// as seen from the rules' folder, and outside it the whole path behind one more
/// slash, which only a rule that begins with a wildcard meets.
///
/// To the rules above an agent that works in a folder of its own, a file in another
/// checkout of their project is the project's.
pub(super) fn touched(path: &Path, folders: Folders<'_>) -> About<'static> {
    let Folders { calls, rules } = folders;
    let known_as = |place: PathBuf| if calls == rules { place } else { in_the_checkout_of(rules, &place).unwrap_or(place) };
    let (written, real) = places(path, calls);
    let (written, real) = (known_as(written), known_as(real));
    let texts = |place: &Path| -> Vec<Cow<'static, str>> {
        let (whole, seen) = (whole(place), seen_from(rules, place));
        let outside = seen.starts_with("../").then(|| format!("/{whole}"));
        [Some(whole), Some(seen), outside].into_iter().flatten().map(Cow::Owned).collect()
    };
    // A folder the person added is worked in as well.
    let added = additional_workspace_roots();
    let from_added = added.iter().filter(|root| real.starts_with(root)).map(|root| Cow::Owned(seen_from(root, &real)));
    About { named: texts(&real), also: texts(&written).into_iter().chain(from_added).collect() }
}

/// The file of the checkout that holds `folder` which the one at `place` is, when
/// both lie in checkouts of one repository.
fn in_the_checkout_of(folder: &Path, place: &Path) -> Option<PathBuf> {
    let (copy, project) = (git_dir::checkout_holding(place)?, git_dir::checkout_holding(folder)?);
    let one_repository = git_dir::shared_of(&copy)? == git_dir::shared_of(&project)?;
    let inner = place.strip_prefix(&copy).ok().filter(|_| one_repository)?;
    Some(project.components().chain(inner.components()).collect())
}

/// Where `path`, read from `folder`, lies: as it is written, and really.
fn places(path: &Path, folder: &Path) -> (PathBuf, PathBuf) {
    let path = folder.join(path);
    (normalize_path_components(&path), resolve_for_boundary_check(&path))
}

pub(super) fn whole(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// `path` as seen from `folder`: `./src/a.rs`, `.././other/a.rs`. The `./` ends the
/// way up, so that no wildcard takes a step of it.
fn seen_from(folder: &Path, path: &Path) -> String {
    let shared = path.components().zip(folder.components()).take_while(|(ours, theirs)| ours == theirs).count();
    let up = "../".repeat(folder.components().count() - shared);
    format!("{up}./{}", whole(&path.components().skip(shared).collect::<PathBuf>()))
}

/// `path` with a `~` it begins with read as the person's home.
pub(super) fn from_home(path: &str) -> PathBuf {
    let path = Path::new(path);
    match (path.strip_prefix("~"), user_home()) {
        (Ok(rest), Some(home)) => home.join(rest),
        _ => path.to_path_buf(),
    }
}

#[cfg(test)]
mod tests;
