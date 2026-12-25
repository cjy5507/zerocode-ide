//! The files a shell line names to a program that shows or changes them, for the
//! rules about files: `Read(.env)=deny` holds for `cat .env` and `< .env`,
//! `Edit(src/**)=deny` for `sed -i … src/a.rs` and `> src/a.rs`. An allow of
//! files lets no command run.
//!
//! It keeps a model from taking the next best way to a file it was refused, and
//! is no wall around the file: a script, a program not listed here and a search
//! through a folder above the file are not seen.

use std::path::{Component, Path, PathBuf};

use core_types::paths::without_verbatim_prefix;
use core_types::tool_names::CoreTool;
use glob::{MatchOptions, Pattern};
use zerocode_core::shell_rule::{handed, Handed};

use super::super::files::{from_home, whole};
use super::super::{contains_glob_meta, names_of, place, About, ActName, Folders};
use super::{one_star, program};
use crate::file_ops::expand_glob_braces;

/// A file as the line names it, and the names a rule may know its act by.
type Named<'a> = (String, Vec<ActName<'a>>);

/// Where the files of a line lie.
pub(super) struct Files<'f> {
    folders: Folders<'f>,
    /// The folders the next command may run in: the one the last `cd` leads to,
    /// and where a subshell may have kept that `cd` to itself, those without it.
    at: Vec<PathBuf>,
    subshells: bool,
}

/// The options of `program` that take a value, as getopt writes them, where the
/// read-only list does not know them.
fn options_of(program: &str) -> &'static str {
    match program {
        "sed" | "gsed" => "e:f:i::",
        "awk" | "gawk" => "F:v:f:",
        "perl" => "e:E:i::I:M::m::F::",
        "yq" => "o:p:I:",
        "sort" => "o:",
        "cp" | "mv" | "ln" => "t:S:",
        "install" => "m:o:g:t:S:",
        "touch" => "t:d:r:",
        "truncate" => "s:r:",
        "xxd" => "l:s:c:g:",
        "od" => "N:j:A:t:",
        "hexdump" => "n:s:e:f:",
        _ => "",
    }
}

impl<'f> Files<'f> {
    pub(super) fn of(line: &str, folders: Folders<'f>) -> Self {
        Self { folders, at: vec![folders.calls.to_path_buf()], subshells: line.contains('(') }
    }

    /// The files the redirections of a command read `from` and write `into`.
    pub(super) fn redirected<'a>(&self, from: &[String], into: &[String]) -> Vec<Named<'a>> {
        let read = self.each(CoreTool::Read, from.iter().map(String::as_str), true);
        read.into_iter().chain(self.each(CoreTool::Write, into.iter().map(String::as_str), true)).collect()
    }

    /// The files that `run` names to the program it starts.
    pub(super) fn named_by<'a>(&mut self, run: &[String]) -> Vec<Named<'a>> {
        let Some((word, args)) = run.split_first() else {
            return Vec::new();
        };
        let program = program(word);
        let handed = handed(&program, args, options_of(&program));
        let has = |names: &[&str]| handed.iter().any(|one| matches!(one, Handed::Option(name, _) if names.contains(name)));
        let values = |names: &[&str]| {
            let value = |one: &Handed<'_>| if let Handed::Option(name, value) = one { value.filter(|_| names.contains(name)).map(str::to_string) } else { None };
            handed.iter().filter_map(value).collect::<Vec<_>>()
        };
        let mut words: Vec<&str> = handed.iter().filter_map(|one| if let Handed::Word(word) = one { Some(*word) } else { None }).collect();
        // Without it a program only says that a folder is one.
        let deep = has(&["r", "R", "recursive", "dereference-recursive"]) || matches!(program.as_str(), "rg" | "cp" | "mv" | "ln");
        let mut read = values(&["file", "from-file", "to-file", "slurpfile", "rawfile"]);
        let mut written = Vec::new();
        match program.as_str() {
            "cd" | "pushd" | "set-location" => self.go(words.first().copied()),
            "cat" | "tac" | "nl" | "head" | "tail" | "less" | "more" | "bat" | "wc" | "strings" | "od" | "xxd" | "hexdump" | "base64" | "cut" | "paste"
            | "sort" | "uniq" | "diff" | "cmp" | "source" | "." | "type" | "gc" | "get-content" => {
                read.extend(words.into_iter().map(str::to_string));
                written = if program == "sort" { values(&["o", "output"]) } else { written };
            }
            // The first word is what to look for, or to do with each line.
            "grep" | "egrep" | "fgrep" | "rg" | "sed" | "gsed" | "awk" | "gawk" | "jq" | "yq" | "perl" | "select-string" => {
                read.extend(values(&["f"]));
                let said = has(&["files"]) || !values(&["e", "E", "f", "regexp", "expression", "file", "from-file"]).is_empty();
                let in_place = matches!(program.as_str(), "sed" | "gsed" | "yq" | "perl") && has(&["i", "in-place", "inplace"]);
                // `sed -i '' …`: no ending for the copy it keeps.
                let ending = usize::from(in_place && words.len() > 2 && words[0].is_empty());
                let first = if said { 0 } else { ending + 1 };
                let files = words.into_iter().skip(first).map(str::to_string);
                if program == "perl" && !said {
                    return Vec::new();
                }
                if in_place { written.extend(files) } else { read.extend(files) }
            }
            "cp" | "mv" | "install" | "ln" | "copy" | "copy-item" | "move" | "move-item" => {
                let folder = values(&["t", "target-directory"]).pop();
                let Some(to) = folder.clone().or_else(|| words.pop().map(str::to_string)) else {
                    return Vec::new();
                };
                let is_folder = || self.at.iter().any(|at| at.join(from_home(&to)).is_dir());
                if folder.is_some() || to.ends_with('/') || words.len() > 1 || is_folder() {
                    // Into a folder a file goes by its own name.
                    written.extend(words.iter().filter_map(|from| Some(whole(&Path::new(&to).join(Path::new(from).file_name()?)))));
                } else {
                    written.push(to);
                }
                let copies = matches!(program.as_str(), "cp" | "install" | "copy" | "copy-item");
                if copies { &mut read } else { &mut written }.extend(words.into_iter().map(str::to_string));
            }
            "rm" | "tee" | "touch" | "truncate" | "unlink" | "shred" | "del" | "remove-item" => written.extend(words.into_iter().map(str::to_string)),
            // The other words are what to write.
            "set-content" | "add-content" | "clear-content" | "out-file" => {
                let named = |pair: &&[String]| ["-path", "-filepath", "-literalpath"].contains(&pair[0].to_lowercase().as_str());
                let named = args.windows(2).find(named).map(|pair| pair[1].clone());
                written.extend(named.or_else(|| words.first().map(|word| (*word).to_string())));
            }
            _ => return Vec::new(),
        }
        let read = self.each(CoreTool::Read, read.iter().map(String::as_str), deep);
        read.into_iter().chain(self.each(CoreTool::Write, written.iter().map(String::as_str), deep)).collect()
    }

    /// Follow a `cd` to `to`. One back, or to a folder only the running shell
    /// knows, is read as one to where the line began.
    fn go(&mut self, to: Option<&str>) {
        let calls = self.folders.calls.to_path_buf();
        let last = self.at.pop().unwrap_or_else(|| calls.clone());
        let to = from_home(to.unwrap_or("~"));
        self.at = match to.to_str() {
            Some("" | "-") => vec![calls],
            _ if self.subshells => vec![calls.clone(), calls.join(&to), last.join(&to)],
            _ => vec![last.join(&to)],
        };
        self.at.dedup();
    }

    /// The files `words` name, each judged by itself, as what `tool` is called
    /// with. A folder that a wildcard meets is one of them for a `deep` program.
    fn each<'a, 'w>(&self, tool: CoreTool, words: impl Iterator<Item = &'w str>, deep: bool) -> Vec<Named<'a>> {
        let known_as = |name: ActName<'a>| ActName { grants: false, by_path: true, ..name };
        let no_file = |word: &str| matches!(word, "" | "-" | "/dev/null" | "/dev/stdin" | "/dev/stdout" | "/dev/stderr" | "/dev/tty");
        let mut each = Vec::new();
        for word in words.filter(|word| !no_file(word)) {
            for path in self.at.iter().flat_map(|folder| stands_for(word, folder, deep)) {
                let about = About { named: place(&path, self.folders).collect(), ..About::default() };
                let shown = if contains_glob_meta(word) {
                    let folder = without_verbatim_prefix(self.folders.calls);
                    whole(without_verbatim_prefix(&path).strip_prefix(folder).unwrap_or(&path))
                } else {
                    word.to_string()
                };
                each.push((shown, names_of(tool.handler(), about.clone(), &about).into_iter().map(known_as).collect()));
            }
        }
        each
    }
}

/// The path that `word` is when it is read from `folder`, or those the shell
/// puts in its place.
fn stands_for(word: &str, folder: &Path, deep: bool) -> Vec<PathBuf> {
    let options = MatchOptions { case_sensitive: false, require_literal_separator: true, require_literal_leading_dot: false };
    let hidden = |name: &Component<'_>| name.as_os_str().as_encoded_bytes().starts_with(b".");
    let mut paths = Vec::new();
    for word in expand_glob_braces(word).unwrap_or_else(|_| vec![word.to_string()]) {
        let path = from_home(&word);
        let mut found = Vec::new();
        if contains_glob_meta(&word) {
            let pattern = Path::new(&Pattern::escape(&whole(&without_verbatim_prefix(folder)))).join(one_star(whole(&path)));
            // No wildcard stands for the dot a name begins with.
            let meant = |found: &PathBuf| found.components().zip(pattern.components()).all(|(name, said)| !hidden(&name) || hidden(&said));
            found.extend(glob::glob_with(&whole(&pattern), options).into_iter().flatten().flatten().filter(meant));
        }
        // One that meets nothing is handed on as it is.
        if found.is_empty() {
            paths.push(folder.join(path));
        }
        paths.extend(found.into_iter().filter(|path| deep || !path.is_dir()));
    }
    paths
}

#[cfg(test)]
mod tests;
