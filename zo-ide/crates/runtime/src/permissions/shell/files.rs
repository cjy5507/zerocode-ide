//! The files a shell line names to a program that shows or changes them, for the
//! rules about files: `Read(.env)=deny` holds for `cat .env` and `< .env`,
//! `Edit(src/**)=deny` for `sed -i … src/a.rs` and `> src/a.rs`. An allow of
//! files lets no command run.
//!
//! It keeps a model from taking the next best way to a file it was refused, and
//! is no wall around the file: a script, a program not listed here and a search
//! through a folder above the file are not seen.

use std::path::{Component, Path, PathBuf};

use core_types::tool_names::CoreTool;
use glob::{MatchOptions, Pattern};

use super::super::files::{from_home, whole};
use super::super::{contains_glob_meta, names_of, place, About, ActName, Folders};
use super::{one_star, program};
use crate::file_ops::expand_glob_braces;

/// A file as the line names it, and the names a rule may know its act by.
type Named<'a> = (String, Vec<ActName<'a>>);

/// Where the files of a line lie.
pub(super) struct Files<'f> {
    folders: Folders<'f>,
    /// The folder the last `cd` of the line leads to.
    moved_to: PathBuf,
}

impl<'f> From<Folders<'f>> for Files<'f> {
    fn from(folders: Folders<'f>) -> Self {
        Self { folders, moved_to: folders.calls.to_path_buf() }
    }
}

impl Files<'_> {
    /// The files the redirections of a command read `from` and write `into`.
    pub(super) fn redirected<'a>(&self, from: &[String], into: &[String]) -> Vec<Named<'a>> {
        let read = from.iter().map(|word| self.named(CoreTool::Read, word));
        read.chain(into.iter().map(|word| self.named(CoreTool::Write, word))).collect()
    }

    /// The files that `run` names to the program it starts.
    pub(super) fn named_by<'a>(&mut self, run: &[String]) -> Vec<Named<'a>> {
        let Some((word, args)) = run.split_first() else {
            return Vec::new();
        };
        let is_option = |arg: &&String| arg.starts_with('-');
        // `--file=x` names a file too.
        let words = args.iter().filter_map(|arg| if is_option(&arg) { Some(arg.split_once('=')?.1) } else { Some(arg.as_str()) });
        let mut words: Vec<&str> = words.filter(|word| !word.is_empty()).collect();
        let option = |names: &[&str]| args.iter().filter(is_option).any(|arg| names.iter().any(|name| arg.starts_with(name)));
        let program = program(word);
        match program.as_str() {
            "cd" => {
                self.moved_to.push(from_home(words.first().unwrap_or(&"~")));
                Vec::new()
            }
            "cat" | "tac" | "nl" | "head" | "tail" | "less" | "more" | "bat" | "strings" | "od" | "xxd" | "hexdump" | "base64" | "cut" | "paste"
            | "sort" | "uniq" | "diff" | "cmp" | "source" | "." | "type" | "gc" | "get-content" => self.each(CoreTool::Read, &words),
            // The first word is what to look for, or to do with each line.
            "grep" | "egrep" | "fgrep" | "rg" | "sed" | "awk" | "gawk" | "jq" | "yq" => {
                if !words.is_empty() && !option(&["-e", "-f", "--regexp", "--expression", "--file", "--from-file"]) {
                    words.remove(0);
                }
                let in_place = program == "sed" && option(&["-i", "--in-place"]);
                self.each(if in_place { CoreTool::Write } else { CoreTool::Read }, &words)
            }
            "cp" | "mv" | "install" | "ln" => {
                let Some((to, from)) = words.split_last() else {
                    return Vec::new();
                };
                // Into a folder a file goes by its own name.
                let inside = from.iter().filter_map(|from| Some(whole(&Path::new(to).join(Path::new(from).file_name()?)))).collect::<Vec<_>>();
                let into: Vec<&str> = std::iter::once(*to).chain(inside.iter().map(String::as_str)).collect();
                let taken = if program == "cp" || program == "install" { CoreTool::Read } else { CoreTool::Write };
                self.each(taken, from).into_iter().chain(self.each(CoreTool::Write, &into)).collect()
            }
            "rm" | "tee" | "touch" | "truncate" | "unlink" | "shred" | "remove-item" | "set-content" | "add-content" => self.each(CoreTool::Write, &words),
            _ => Vec::new(),
        }
    }

    fn each<'a>(&self, tool: CoreTool, words: &[&str]) -> Vec<Named<'a>> {
        words.iter().map(|word| self.named(tool, word)).collect()
    }

    /// The file `word` names, or each it stands for, as what `tool` is called with.
    fn named<'a>(&self, tool: CoreTool, word: &str) -> Named<'a> {
        let folders = [self.folders.calls, &self.moved_to];
        let from = if folders[0] == folders[1] { &folders[..1] } else { &folders[..] };
        let paths = from.iter().flat_map(|folder| stands_for(word, folder));
        let about = About { named: paths.flat_map(|path| place(&path, self.folders)).collect(), ..About::default() };
        let known_as = |name: ActName<'a>| ActName { grants: false, by_path: true, ..name };
        (word.to_string(), names_of(tool.handler(), about.clone(), &about).into_iter().map(known_as).collect())
    }
}

/// The path that `word` is when it is read from `folder`, and those the shell
/// puts in its place.
fn stands_for(word: &str, folder: &Path) -> Vec<PathBuf> {
    let options = MatchOptions { case_sensitive: false, require_literal_separator: true, require_literal_leading_dot: false };
    let hidden = |name: &Component<'_>| name.as_os_str().as_encoded_bytes().starts_with(b".");
    let mut paths = Vec::new();
    for word in expand_glob_braces(word).unwrap_or_else(|_| vec![word.to_string()]) {
        let path = from_home(&word);
        if contains_glob_meta(&word) {
            let pattern = Path::new(&Pattern::escape(&whole(folder))).join(one_star(whole(&path)));
            // No wildcard stands for the dot a name begins with.
            let meant = |found: &PathBuf| found.components().zip(pattern.components()).all(|(name, said)| !hidden(&name) || hidden(&said));
            paths.extend(glob::glob_with(&whole(&pattern), options).into_iter().flatten().flatten().filter(meant));
        }
        paths.push(folder.join(path));
    }
    paths
}

#[cfg(test)]
mod tests;
