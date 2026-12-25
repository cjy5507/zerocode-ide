//! The read-only list (t-132606): the programs, verbs and options a command
//! may use and still be proven read-only. Anything not listed — a program, a
//! verb, an option — is not proven, however harmless it looks: a list of what
//! writes is never complete (`python x.py`, `make`, `curl -T`, `git config`,
//! `find -fprint`), a list of what only reads can be checked.
//!
//! No git verb is on it (the person's call, 2026-11-28): whatever the verb,
//! the configuration git reads — the system's, the person's, the
//! repository's — and the attributes a repository carries name programs git
//! runs on its own (an fsmonitor hook, a `clean` filter on every file `git
//! status` compares, a signature program behind `log.showSignature`), and
//! `git status` rewrites the index. A git command is asked like any other.
//!
//! The inspection shell (zo's `bash_validation::inspection`) has a table of
//! its own, shaped like this one, and reads git's options by the lists kept
//! here ([`git_read_options`], [`GIT_CONSTRAINED`]).

/// How the words after a listed program (and its verb) are read.
#[derive(Clone, Copy)]
enum Reading {
    /// Getopt options, read in order: short ones may be clustered (`-la`), a
    /// value-taking one takes the rest of its cluster as its value (`-d,`,
    /// `-n5`) or, ending it, the next word whatever it holds (`-e -x`), a bare
    /// count (`-20`) is a number, and a `--` that is no option's value ends
    /// the options — `rg -e -- --pre=x` still reads `--pre=x` as an option.
    Flags,
    /// Every option a whole word of its own: `find`'s `-name`, `-maxdepth`.
    /// A number with a sign (`-mtime -1`, `-size -10k`) is a value.
    Words,
    /// A rule of its own over the words after the program and verb.
    Rule(Rule),
}

#[derive(Clone, Copy)]
enum Rule {
    /// `sed -n '<N>p'`: [`sed_prints_lines`].
    SedPrint,
    /// `uniq` on its input: [`uniq_reads_its_input`].
    UniqInput,
    /// `zerocode-orc check` that only reads: [`ledger_check_reads`].
    LedgerCheck,
    /// `zerocode-orc run-current`: no word but `--run`.
    LedgerRun,
}

impl Rule {
    fn holds(self, args: &[&str]) -> bool {
        match self {
            Self::SedPrint => sed_prints_lines(args),
            Self::UniqInput => uniq_reads_its_input(args),
            Self::LedgerCheck => ledger_check_reads(args),
            Self::LedgerRun => ledger_flags(args, &[]).is_some(),
        }
    }

    /// Whether the rule reads a word as an option's value ([`LEDGER_VALUES`]):
    /// there a word the shell may turn into several, or none, moves every
    /// word after it out of the place the rule read it in.
    fn takes_values(self) -> bool {
        matches!(self, Self::LedgerCheck | Self::LedgerRun)
    }
}

/// One word of a simple command as the shell hands it over — none of it
/// filled in at run time — with what the shell may still make of it.
#[derive(Clone, Copy)]
pub(super) struct Arg<'a> {
    pub(super) text: &'a str,
    /// It starts with an unquoted `*`, `?`, `[` or `{`: one of the words the
    /// shell turns it into may start with `-`.
    pub(super) glob: bool,
    /// It holds an unquoted `*`, `?`, `[` or `{` anywhere: the shell may turn
    /// it into several words, or none.
    pub(super) splits: bool,
}

struct Query {
    program: &'static str,
    subcommand: Option<&'static str>,
    /// Every option it may carry: `--long` (read by its name before `=`),
    /// `-x` (a short one), or `-name` (a whole word, [`Reading::Words`]). A
    /// long one that takes a value ends in `=` — written `--long value`, it
    /// takes the next word — and in `==` when it takes two (`jq --arg NAME
    /// VALUE`).
    options: &'static [&'static str],
    /// The short options that take a value: the rest of their cluster, or the
    /// next word when nothing of the cluster is left.
    values: &'static str,
    reading: Reading,
    /// Some option it is not listed with writes a file or runs a program, so
    /// a word the shell may still turn into an option — one that starts with
    /// an unquoted `*`, `?`, `[` or `{` — is refused.
    armed: bool,
}

const fn flags(
    program: &'static str,
    options: &'static [&'static str],
    values: &'static str,
) -> Query {
    Query {
        program,
        subcommand: None,
        options,
        values,
        reading: Reading::Flags,
        armed: false,
    }
}

const fn rule(program: &'static str, subcommand: Option<&'static str>, rule: Rule) -> Query {
    Query {
        program,
        subcommand,
        options: &[],
        values: "",
        reading: Reading::Rule(rule),
        armed: true,
    }
}

impl Query {
    const fn armed(self) -> Self {
        Self {
            armed: true,
            ..self
        }
    }

    const fn verb(self, subcommand: &'static str) -> Self {
        Self {
            subcommand: Some(subcommand),
            ..self
        }
    }
}

const LS: &[&str] = &[
    "-a",
    "-A",
    "-b",
    "-B",
    "-c",
    "-C",
    "-d",
    "-e",
    "-f",
    "-F",
    "-g",
    "-G",
    "-h",
    "-H",
    "-i",
    "-k",
    "-l",
    "-L",
    "-m",
    "-n",
    "-o",
    "-O",
    "-p",
    "-q",
    "-r",
    "-R",
    "-s",
    "-S",
    "-t",
    "-T",
    "-u",
    "-U",
    "-v",
    "-w",
    "-x",
    "-X",
    "-1",
    "-@",
    "--all",
    "--almost-all",
    "--author",
    "--block-size=",
    "--classify",
    "--color",
    "--directory",
    "--dereference",
    "--file-type",
    "--format=",
    "--full-time",
    "--group-directories-first",
    "--hide=",
    "--human-readable",
    "--ignore=",
    "--ignore-backups",
    "--indicator-style=",
    "--inode",
    "--literal",
    "--no-group",
    "--numeric-uid-gid",
    "--quote-name",
    "--quoting-style=",
    "--recursive",
    "--reverse",
    "--si",
    "--size",
    "--sort=",
    "--time=",
    "--time-style=",
    "--width=",
];
const CAT: &[&str] = &[
    "-A",
    "-b",
    "-e",
    "-E",
    "-n",
    "-s",
    "-t",
    "-T",
    "-u",
    "-v",
    "--number",
    "--number-nonblank",
    "--show-all",
    "--show-ends",
    "--show-nonprinting",
    "--show-tabs",
    "--squeeze-blank",
];
const HEAD: &[&str] = &[
    "-c",
    "-n",
    "-q",
    "-v",
    "-z",
    "--bytes=",
    "--lines=",
    "--quiet",
    "--silent",
    "--verbose",
    "--zero-terminated",
];
const TAIL: &[&str] = &[
    "-b",
    "-c",
    "-f",
    "-F",
    "-n",
    "-q",
    "-r",
    "-s",
    "-v",
    "-z",
    "--bytes=",
    "--follow",
    "--lines=",
    "--pid=",
    "--quiet",
    "--retry",
    "--silent",
    "--sleep-interval=",
    "--verbose",
    "--zero-terminated",
];
const WC: &[&str] = &[
    "-c",
    "-l",
    "-L",
    "-m",
    "-w",
    "--bytes",
    "--chars",
    "--lines",
    "--max-line-length",
    "--words",
    "--total",
];
const STAT: &[&str] = &[
    "-c",
    "-f",
    "-F",
    "-l",
    "-L",
    "-n",
    "-q",
    "-r",
    "-s",
    "-t",
    "-x",
    "--dereference",
    "--file-system",
    "--format=",
    "--printf=",
    "--terse",
];
const GREP: &[&str] = &[
    "-a",
    "-A",
    "-b",
    "-B",
    "-c",
    "-C",
    "-d",
    "-D",
    "-e",
    "-E",
    "-f",
    "-F",
    "-G",
    "-h",
    "-H",
    "-i",
    "-I",
    "-l",
    "-L",
    "-m",
    "-n",
    "-o",
    "-P",
    "-q",
    "-r",
    "-R",
    "-s",
    "-T",
    "-U",
    "-v",
    "-w",
    "-x",
    "-z",
    "--after-context=",
    "--basic-regexp",
    "--before-context=",
    "--binary",
    "--binary-files=",
    "--byte-offset",
    "--color",
    "--colour",
    "--context=",
    "--count",
    "--dereference-recursive",
    "--devices=",
    "--directories=",
    "--exclude=",
    "--exclude-dir=",
    "--exclude-from=",
    "--extended-regexp",
    "--file=",
    "--files-with-matches",
    "--files-without-match",
    "--fixed-strings",
    "--ignore-case",
    "--include=",
    "--initial-tab",
    "--invert-match",
    "--label=",
    "--line-buffered",
    "--line-number",
    "--line-regexp",
    "--max-count=",
    "--no-filename",
    "--no-ignore-case",
    "--no-messages",
    "--null-data",
    "--only-matching",
    "--perl-regexp",
    "--quiet",
    "--recursive",
    "--regexp=",
    "--silent",
    "--text",
    "--with-filename",
    "--word-regexp",
];
// Left out: `--pre` and `--pre-glob` run a program on every file, `-z` and
// `--search-zip` run decompressors, `--hostname-bin` runs one.
const RG: &[&str] = &[
    "-a",
    "-A",
    "-B",
    "-c",
    "-C",
    "-e",
    "-E",
    "-f",
    "-F",
    "-g",
    "-h",
    "-H",
    "-i",
    "-I",
    "-j",
    "-l",
    "-L",
    "-m",
    "-M",
    "-n",
    "-N",
    "-o",
    "-p",
    "-P",
    "-q",
    "-r",
    "-s",
    "-S",
    "-t",
    "-T",
    "-u",
    "-U",
    "-v",
    "-w",
    "-x",
    "-0",
    "-.",
    "--after-context=",
    "--before-context=",
    "--byte-offset",
    "--case-sensitive",
    "--color=",
    "--colors=",
    "--column",
    "--context=",
    "--count",
    "--count-matches",
    "--crlf",
    "--encoding=",
    "--file=",
    "--files",
    "--files-with-matches",
    "--files-without-match",
    "--fixed-strings",
    "--follow",
    "--glob=",
    "--heading",
    "--hidden",
    "--iglob=",
    "--ignore-case",
    "--ignore-file=",
    "--invert-match",
    "--json",
    "--line-number",
    "--line-regexp",
    "--max-columns=",
    "--max-count=",
    "--max-depth=",
    "--max-filesize=",
    "--multiline",
    "--multiline-dotall",
    "--no-config",
    "--no-filename",
    "--no-heading",
    "--no-ignore",
    "--no-ignore-vcs",
    "--no-line-number",
    "--no-messages",
    "--null",
    "--null-data",
    "--only-matching",
    "--passthru",
    "--pcre2",
    "--pretty",
    "--quiet",
    "--regexp=",
    "--replace=",
    "--smart-case",
    "--sort=",
    "--sortr=",
    "--stats",
    "--text",
    "--threads=",
    "--trim",
    "--type=",
    "--type-list",
    "--type-not=",
    "--unrestricted",
    "--vimgrep",
    "--with-filename",
    "--word-regexp",
];
// Left out: `-exec`, `-execdir`, `-ok`, `-okdir` run a program, `-delete`
// deletes, `-fls` and `-fprint*` write a file (the core's
// `FIND_MUTATING_PRIMARIES`).
const FIND: &[&str] = &[
    "-name",
    "-iname",
    "-path",
    "-ipath",
    "-wholename",
    "-iwholename",
    "-regex",
    "-iregex",
    "-regextype",
    "-lname",
    "-ilname",
    "-type",
    "-xtype",
    "-size",
    "-empty",
    "-newer",
    "-anewer",
    "-cnewer",
    "-mtime",
    "-mmin",
    "-atime",
    "-amin",
    "-ctime",
    "-cmin",
    "-perm",
    "-user",
    "-group",
    "-uid",
    "-gid",
    "-nouser",
    "-nogroup",
    "-links",
    "-inum",
    "-samefile",
    "-maxdepth",
    "-mindepth",
    "-depth",
    "-prune",
    "-print",
    "-print0",
    "-printf",
    "-ls",
    "-not",
    "-and",
    "-or",
    "-a",
    "-o",
    "-follow",
    "-xdev",
    "-mount",
    "-noleaf",
    "-readable",
    "-writable",
    "-executable",
    "-true",
    "-false",
    "-quit",
    "-L",
    "-H",
    "-P",
    "-E",
    "-X",
    "-s",
    "-x",
    "-d",
];
const CUT: &[&str] = &[
    "-b",
    "-c",
    "-d",
    "-f",
    "-n",
    "-s",
    "-z",
    "--bytes=",
    "--characters=",
    "--complement",
    "--delimiter=",
    "--fields=",
    "--only-delimited",
    "--output-delimiter=",
    "--zero-terminated",
];
const TR: &[&str] = &[
    "-c",
    "-C",
    "-d",
    "-s",
    "-u",
    "--complement",
    "--delete",
    "--squeeze-repeats",
    "--truncate-set1",
];
// Left out: `-o`/`--output` writes the result, `--compress-program` runs one,
// `-T` writes its temporary files where it is told.
const SORT: &[&str] = &[
    "-b",
    "-c",
    "-C",
    "-d",
    "-f",
    "-g",
    "-h",
    "-i",
    "-k",
    "-m",
    "-M",
    "-n",
    "-r",
    "-R",
    "-s",
    "-S",
    "-t",
    "-u",
    "-V",
    "-z",
    "--check",
    "--dictionary-order",
    "--field-separator=",
    "--general-numeric-sort",
    "--human-numeric-sort",
    "--ignore-case",
    "--ignore-leading-blanks",
    "--ignore-nonprinting",
    "--key=",
    "--merge",
    "--month-sort",
    "--numeric-sort",
    "--parallel=",
    "--random-sort",
    "--reverse",
    "--stable",
    "--unique",
    "--version-sort",
    "--zero-terminated",
];
const UNIQ: &[&str] = &[
    "-c",
    "-d",
    "-D",
    "-f",
    "-i",
    "-s",
    "-u",
    "-w",
    "-z",
    "--all-repeated",
    "--check-chars=",
    "--count",
    "--group",
    "--ignore-case",
    "--repeated",
    "--skip-chars=",
    "--skip-fields=",
    "--unique",
    "--zero-terminated",
];
const DIFF: &[&str] = &[
    "-a",
    "-b",
    "-B",
    "-c",
    "-C",
    "-d",
    "-e",
    "-E",
    "-i",
    "-I",
    "-N",
    "-p",
    "-q",
    "-r",
    "-s",
    "-t",
    "-T",
    "-u",
    "-U",
    "-w",
    "-W",
    "-x",
    "-X",
    "-y",
    "-Z",
    "--brief",
    "--color",
    "--context",
    "--exclude=",
    "--exclude-from=",
    "--expand-tabs",
    "--from-file=",
    "--ignore-all-space",
    "--ignore-blank-lines",
    "--ignore-case",
    "--ignore-matching-lines=",
    "--ignore-space-change",
    "--ignore-tab-expansion",
    "--ignore-trailing-space",
    "--label=",
    "--minimal",
    "--new-file",
    "--no-dereference",
    "--normal",
    "--recursive",
    "--report-identical-files",
    "--show-c-function",
    "--side-by-side",
    "--strip-trailing-cr",
    "--suppress-common-lines",
    "--text",
    "--to-file=",
    "--unidirectional-new-file",
    "--unified",
    "--width=",
];
const CMP: &[&str] = &[
    "-b",
    "-i",
    "-l",
    "-n",
    "-s",
    "--bytes=",
    "--ignore-initial=",
    "--print-bytes",
    "--quiet",
    "--silent",
    "--verbose",
];
const DU: &[&str] = &[
    "-a",
    "-A",
    "-c",
    "-d",
    "-g",
    "-h",
    "-H",
    "-k",
    "-L",
    "-m",
    "-P",
    "-s",
    "-x",
    "--all",
    "--apparent-size",
    "--block-size=",
    "--bytes",
    "--count-links",
    "--dereference",
    "--exclude=",
    "--human-readable",
    "--max-depth=",
    "--one-file-system",
    "--si",
    "--summarize",
    "--threshold=",
    "--total",
];
const DF: &[&str] = &[
    "-a",
    "-g",
    "-h",
    "-H",
    "-i",
    "-k",
    "-l",
    "-m",
    "-P",
    "-T",
    "--all",
    "--block-size=",
    "--exclude-type=",
    "--human-readable",
    "--inodes",
    "--local",
    "--output",
    "--portability",
    "--print-type",
    "--si",
    "--total",
    "--type=",
];
// Left out: `-o` writes the listing to a file, `-H`/`-R` write HTML pages.
const TREE: &[&str] = &[
    "-a",
    "-C",
    "-d",
    "-D",
    "-f",
    "-F",
    "-g",
    "-h",
    "-i",
    "-I",
    "-J",
    "-l",
    "-L",
    "-n",
    "-p",
    "-P",
    "-r",
    "-s",
    "-t",
    "-u",
    "-v",
    "-x",
    "-X",
    "--charset=",
    "--dirsfirst",
    "--du",
    "--filelimit=",
    "--filesfirst",
    "--gitignore",
    "--matchdirs",
    "--noreport",
    "--prune",
    "--si",
    "--sort=",
];
// Left out: `-C` compiles a magic file, `-z`/`-Z` may run decompressors.
const FILE: &[&str] = &[
    "-b",
    "-h",
    "-i",
    "-I",
    "-k",
    "-L",
    "--brief",
    "--dereference",
    "--keep-going",
    "--mime",
    "--mime-encoding",
    "--mime-type",
    "--no-dereference",
];
const JQ: &[&str] = &[
    "-a",
    "-c",
    "-C",
    "-e",
    "-f",
    "-j",
    "-M",
    "-n",
    "-r",
    "-R",
    "-s",
    "-S",
    "--arg==",
    "--args",
    "--argjson==",
    "--ascii-output",
    "--color-output",
    "--compact-output",
    "--exit-status",
    "--from-file=",
    "--indent=",
    "--join-output",
    "--jsonargs",
    "--monochrome-output",
    "--null-input",
    "--raw-input",
    "--raw-output",
    "--raw-output0",
    "--rawfile==",
    "--seq",
    "--slurp",
    "--slurpfile==",
    "--sort-keys",
    "--stream",
    "--tab",
];
const BASENAME: &[&str] = &["-a", "-s", "-z", "--multiple", "--suffix=", "--zero"];
const REALPATH: &[&str] = &[
    "-e",
    "-L",
    "-m",
    "-P",
    "-q",
    "-s",
    "-z",
    "--canonicalize-existing",
    "--canonicalize-missing",
    "--logical",
    "--no-symlinks",
    "--physical",
    "--quiet",
    "--relative-base=",
    "--relative-to=",
    "--strip",
    "--zero",
];
const READLINK: &[&str] = &[
    "-e",
    "-f",
    "-m",
    "-n",
    "-q",
    "-s",
    "-v",
    "-z",
    "--canonicalize",
    "--canonicalize-existing",
    "--canonicalize-missing",
    "--no-newline",
    "--quiet",
    "--silent",
    "--verbose",
    "--zero",
];
const UNAME: &[&str] = &[
    "-a",
    "-i",
    "-m",
    "-n",
    "-o",
    "-p",
    "-r",
    "-s",
    "-v",
    "--all",
    "--hardware-platform",
    "--kernel-name",
    "--kernel-release",
    "--kernel-version",
    "--machine",
    "--nodename",
    "--operating-system",
    "--processor",
];
const SEQ: &[&str] = &[
    "-f",
    "-s",
    "-t",
    "-w",
    "--equal-width",
    "--format=",
    "--separator=",
];
const PASTE: &[&str] = &[
    "-d",
    "-s",
    "-z",
    "--delimiters=",
    "--serial",
    "--zero-terminated",
];
/// The options of zo's ledger reports (probe B1): a read-only worker reports
/// only through `zerocode-orc send`, `ask`, `reply` and `check`. They write
/// the ledger — a letter, a delivery, a receipt — never a file, so they are
/// not proven read-only ([`QUERIES`] holds only the reads); [`REPORTS`] lets
/// a read-only session run them by name (`read_only_or_report`).
const ORC: &[&str] = &[
    "--ack",
    "--all",
    "--body",
    "--body-file",
    "--dispatch",
    "--format",
    "--payload",
    "--peek",
    "--resume",
    "--retry-request",
    "--run",
    "--task",
    "--timeout-ms",
    "--to",
    "--to-message",
    "--type",
    "--types",
    "--wait",
];

const QUERIES: &[Query] = &[
    flags("ls", LS, ""),
    flags("cat", CAT, ""),
    flags("head", HEAD, "cn"),
    flags("tail", TAIL, "bcns"),
    flags("wc", WC, ""),
    flags("stat", STAT, "cft"),
    flags("grep", GREP, "ABCdDefm"),
    flags("egrep", GREP, "ABCdDefm"),
    flags("fgrep", GREP, "ABCdDefm"),
    flags("rg", RG, "ABCeEfgjmMrtT").armed(),
    Query {
        reading: Reading::Words,
        ..flags("find", FIND, "").armed()
    },
    rule("sed", None, Rule::SedPrint),
    flags("echo", &["-n", "-e", "-E"], ""),
    flags("printf", &[], ""),
    flags("pwd", &["-L", "-P"], ""),
    flags("cd", &["-L", "-P"], ""),
    flags("which", &["-a", "-s"], ""),
    flags("true", &[], ""),
    flags("false", &[], ""),
    flags("basename", BASENAME, "s"),
    flags("dirname", &["-z", "--zero"], ""),
    flags("realpath", REALPATH, ""),
    flags("readlink", READLINK, ""),
    flags("cut", CUT, "bcdf"),
    flags("tr", TR, ""),
    flags("sort", SORT, "kStT").armed(),
    Query {
        reading: Reading::Rule(Rule::UniqInput),
        ..flags("uniq", UNIQ, "fsw")
    },
    flags("paste", PASTE, "d"),
    flags("seq", SEQ, "fst"),
    flags("diff", DIFF, "CUWxXI"),
    flags("cmp", CMP, "in"),
    flags("du", DU, "dB"),
    flags("df", DF, "t"),
    flags("tree", TREE, "ILP").armed(),
    flags("file", FILE, "").armed(),
    flags("jq", JQ, "f"),
    flags("uname", UNAME, ""),
    flags("whoami", &[], ""),
    rule("zerocode-orc", Some("check"), Rule::LedgerCheck),
    rule("zerocode-orc", Some("run-current"), Rule::LedgerRun),
];

/// The ledger reports a read-only session may run beside what [`QUERIES`]
/// proves ([`ORC`]).
const REPORTS: &[Query] = &[
    flags("zerocode-orc", ORC, "").verb("send"),
    flags("zerocode-orc", ORC, "").verb("ask"),
    flags("zerocode-orc", ORC, "").verb("check"),
    flags("zerocode-orc", ORC, "").verb("reply"),
];

/// The options of the ledger's own word reading (`orchestration::split_words`)
/// that take a value: the next word, unless written `--name=value`.
const LEDGER_VALUES: &[&str] = &["--run", "--types"];

/// How the inspection shell (zo's `bash_validation::inspection`) runs git:
/// no lazy fetch and no terminal prompt, no pager, no optional lock (`git
/// status` would rewrite the index under one), no fsmonitor hook and no
/// hooks — programs the repository's own configuration names.
pub const GIT_CONSTRAINED: &[&str] = &[
    "env",
    "GIT_NO_LAZY_FETCH=1",
    "GIT_TERMINAL_PROMPT=0",
    "git",
    "--no-pager",
    "--no-optional-locks",
    "-c",
    "core.fsmonitor=false",
    "-c",
    "core.hooksPath=/dev/null",
];
/// The verbs that show a diff, which take [`GIT_DIFF_HELPERS_OFF`] after them.
pub const GIT_DIFF_VERBS: &[&str] = &["log", "diff", "show"];
/// No external diff program and no textconv program — both named by the
/// repository's configuration and attributes.
pub const GIT_DIFF_HELPERS_OFF: &[&str] = &["--no-ext-diff", "--no-textconv"];

const BRANCH_OPTIONS: &[&str] = &[
    "--list",
    "-l",
    "-a",
    "--all",
    "-r",
    "--remotes",
    "-v",
    "-vv",
    "--verbose",
    "--show-current",
    "--no-color",
    "--contains",
    "--no-contains",
    "--merged",
    "--no-merged",
    "--format",
    "--sort",
];
// Positive option spellings are deliberate: Git accepts abbreviations such
// as --out for --output, so a blacklist of write flags would not be a guard.
const GIT_READ_OPTIONS: &[&str] = &[
    "--short",
    "--branch",
    "--porcelain",
    "--ignored",
    "--untracked-files",
    "--oneline",
    "--format",
    "--pretty",
    "--max-count",
    "--since",
    "--until",
    "--after",
    "--before",
    "--author",
    "--committer",
    "--grep",
    "--all",
    "--branches",
    "--tags",
    "--remotes",
    "--graph",
    "--decorate",
    "--date",
    "--no-walk",
    "--reverse",
    "--first-parent",
    "--merges",
    "--no-merges",
    "--name-only",
    "--name-status",
    "--stat",
    "--numstat",
    "--shortstat",
    "--summary",
    "--raw",
    "--patch",
    "--no-patch",
    "--no-color",
    "--color",
    "--check",
    "--exit-code",
    "--quiet",
    "--cached",
    "--staged",
    "--no-index",
    "--diff-filter",
    "--unified",
    "--ignore-all-space",
    "--ignore-space-change",
];
const GIT_READ_SHORT_OPTIONS: &[&str] = &[
    "-s", "-b", "-sb", "-bs", "-z", "-p", "-u", "-n", "-w", "-M", "-C", "-R", "-r", "-m", "-c",
];

/// Whether every option of a `git status`, `log`, `diff` or `show` is one
/// that only reads; the words after `--` are paths.
pub fn git_read_options<S: AsRef<str>>(args: &[S]) -> bool {
    let mut paths = false;
    args.iter().map(AsRef::as_ref).all(|arg| {
        if arg == "--" {
            paths = true;
        }
        if paths || !arg.starts_with('-') {
            return true;
        }
        GIT_READ_OPTIONS.contains(&arg.split('=').next().unwrap_or_default())
            || GIT_READ_SHORT_OPTIONS.contains(&arg)
            || arg.strip_prefix('-').is_some_and(|count| {
                !count.is_empty() && count.chars().all(|ch| ch.is_ascii_digit())
            })
            || ["-n", "-U"].iter().any(|prefix| {
                arg.strip_prefix(prefix).is_some_and(|count| {
                    !count.is_empty() && count.chars().all(|ch| ch.is_ascii_digit())
                })
            })
    })
}

/// Whether a `git branch` only lists: every word one of its listing options
/// (a bare name would make a branch).
pub fn branch_query<S: AsRef<str>>(args: &[S]) -> bool {
    args.iter()
        .all(|arg| BRANCH_OPTIONS.contains(&arg.as_ref().split('=').next().unwrap_or_default()))
}

/// Whether a `git remote` only reads: bare, `-v`, or `get-url <name>`.
pub fn remote_query<S: AsRef<str>>(args: &[S]) -> bool {
    let args: Vec<&str> = args.iter().map(AsRef::as_ref).collect();
    match args.as_slice() {
        [] => true,
        [flag] if matches!(*flag, "-v" | "--verbose") => true,
        ["get-url", rest @ ..] => {
            rest.iter().filter(|arg| !arg.starts_with('-')).count() == 1
                && rest
                    .iter()
                    .all(|arg| !arg.starts_with('-') || matches!(*arg, "--all" | "--push"))
        }
        _ => false,
    }
}

/// `sed -n '<N>p'` or `sed -n '<N>,<M>p'` over files: it prints lines and
/// nothing else (openai/codex's one `sed` form). Any other script may write
/// (`w`, `-i`) or run (`e`) something.
fn sed_prints_lines(args: &[&str]) -> bool {
    let address =
        |part: &str| part == "$" || (!part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()));
    match args {
        ["-n", script, files @ ..] => {
            script
                .strip_suffix('p')
                .is_some_and(|range| match range.split_once(',') {
                    Some((from, to)) => address(from) && address(to),
                    None => address(range),
                })
                && files.iter().all(|file| !file.starts_with('-'))
        }
        _ => false,
    }
}

/// `uniq` with listed options reading its input: a second file name would be
/// the file it writes.
fn uniq_reads_its_input(args: &[&str]) -> bool {
    args.iter()
        .all(|arg| arg.starts_with('-') && arg.len() > 1 && listed_flag(arg, UNIQ, "fsw").is_some())
}

/// `zerocode-orc check` that only reads: `--peek` or `--all` given as a flag
/// — not as `--types`' value — beside `--types`, `--format` and `--run`. A
/// plain `check` opens new deliveries, `--ack` closes one, `--wait` holds a
/// waiting place and `--retry-request` stores a receipt.
fn ledger_check_reads(args: &[&str]) -> bool {
    ledger_flags(args, &["--peek", "--all", "--format"])
        .is_some_and(|given| given.iter().any(|flag| matches!(*flag, "--peek" | "--all")))
}

/// The ledger's reading of a verb's words: each one of `flags`, standing
/// alone, or one of [`LEDGER_VALUES`] with its value. The flags given come
/// back; `None` when any other word stands there.
fn ledger_flags<'a>(args: &[&'a str], flags: &[&str]) -> Option<Vec<&'a str>> {
    let mut given = Vec::new();
    let mut words = args.iter();
    while let Some(&word) = words.next() {
        if flags.contains(&word) {
            given.push(word);
            continue;
        }
        let name = word.split_once('=').map_or(word, |(name, _)| name);
        if !LEDGER_VALUES.contains(&name) {
            return None;
        }
        if name == word {
            words.next()?;
        }
    }
    Some(given)
}

/// Why a simple command — its words as the shell hands them over, none of
/// them filled in at run time, each with what the shell may still make of it
/// ([`Arg`]) — is not proven read-only, or `None` when the list holds its
/// program, verb and every option. With `reports`, a ledger report
/// ([`REPORTS`]) is let through as well.
pub(super) fn refusal(words: &[Arg<'_>], reports: bool) -> Option<String> {
    let Some((named, rest)) = words.split_first() else {
        return Some("A line that runs no program is not on the read-only list, so it is not allowed in read-only mode".to_string());
    };
    let program = named.text;
    let texts: Vec<&str> = rest.iter().map(|arg| arg.text).collect();
    let args = texts.as_slice();
    let tables: &[&[Query]] = if reports {
        &[QUERIES, REPORTS]
    } else {
        &[QUERIES]
    };
    let rows: Vec<&Query> = tables
        .iter()
        .flat_map(|table| table.iter())
        .filter(|query| query.program == program)
        .collect();
    if rows.is_empty() {
        return Some(format!(
            "Command '{program}' is not on the read-only list, so it is not allowed in read-only mode"
        ));
    }
    let verb = args.first().copied().unwrap_or_default();
    let mut first = None;
    for query in rows {
        let after = match query.subcommand {
            None => args,
            Some(subcommand) if subcommand == verb => &args[1..],
            Some(_) => continue,
        };
        match query_refusal(
            program,
            query,
            words,
            &words[words.len() - after.len()..],
            after,
        ) {
            None => return None,
            Some(reason) => {
                if first.is_none() {
                    first = Some(reason);
                }
            }
        }
    }
    Some(first.unwrap_or_else(|| {
        format!("'{program} {verb}' is not on the read-only list, so it is not allowed in read-only mode")
    }))
}

/// Why the words after a listed program and verb (`after`, its texts
/// `args`) are not in the form `query` lists.
fn query_refusal(
    program: &str,
    query: &Query,
    words: &[Arg<'_>],
    after: &[Arg<'_>],
    args: &[&str],
) -> Option<String> {
    match query.reading {
        Reading::Flags => flags_refusal(program, query, after),
        Reading::Words => query
            .armed
            .then(|| after.iter().find(|arg| arg.glob))
            .flatten()
            .map(|arg| glob_refusal(program, arg.text))
            .or_else(|| {
                args.iter()
                    .find(|arg| arg.starts_with('-') && !query.options.contains(arg) && !signed_number(arg))
                    .map(|arg| format!("'{program} {arg}' is not on the read-only list, so it is not allowed in read-only mode"))
            }),
        Reading::Rule(rule) => query
            .armed
            .then(|| {
                after
                    .iter()
                    .take_while(|arg| arg.text != "--")
                    .find(|arg| if rule.takes_values() { arg.splits } else { arg.glob })
            })
            .flatten()
            .map(|arg| glob_refusal(program, arg.text))
            .or_else(|| {
                (!rule.holds(args)).then(|| {
                    format!("'{}' is not in a form on the read-only list, so it is not allowed in read-only mode", words_of(words))
                })
            }),
    }
}

/// A getopt reading of the words after a program and verb, in order: every
/// option listed, a value-taking one taking its value first — whatever it
/// holds, so the `--` of `rg -e --` ends nothing — and the first `--` that
/// is no value ending the options. Where an option the list leaves out may
/// write or run ([`Query::armed`]), a word the shell may still turn into
/// other words is refused anywhere before that end: it may become an
/// option, or push a value into an option's place — and in a value's place
/// any word the shell may turn into several, or none (t-132606): `rg -e
/// -{x,-pre=./x}` hands rg `-e -x --pre=./x`.
fn flags_refusal(program: &str, query: &Query, after: &[Arg<'_>]) -> Option<String> {
    let mut values = 0usize;
    for arg in after {
        let word = arg.text;
        if query.armed && arg.glob {
            return Some(glob_refusal(program, word));
        }
        if values > 0 {
            if query.armed && arg.splits {
                return Some(format!(
                    "'{word}' stands where an option of '{program}' takes one word, and the shell may turn it into several or none, so it is not allowed in read-only mode"
                ));
            }
            values -= 1;
            continue;
        }
        if word == "--" {
            return None;
        }
        if word.starts_with('-') && word != "-" {
            let Some(taken) = listed_flag(word, query.options, query.values) else {
                return Some(format!(
                    "Option '{word}' of '{program}' is not on the read-only list, so it is not allowed in read-only mode"
                ));
            };
            values = taken;
        }
    }
    None
}

fn glob_refusal(program: &str, word: &str) -> String {
    format!(
        "'{word}' is a pattern the shell may turn into an option of '{program}', so it is not allowed in read-only mode"
    )
}

/// One thing a command line hands a program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Handed<'a> {
    /// An option by its letter or its long name, and the value it takes: the
    /// last one when it takes two.
    Option(&'a str, Option<&'a str>),
    /// Any other word.
    Word(&'a str),
}

/// `args` the way `program` reads them, as far as the list knows its options.
/// `more` names further options with a value as getopt does: `e:` takes one,
/// `i::` only one joined to it.
#[must_use]
pub fn handed<'a>(program: &str, args: &'a [String], more: &str) -> Vec<Handed<'a>> {
    let (options, values) = QUERIES
        .iter()
        .find(|query| query.program == program)
        .map_or((&[][..], ""), |query| (query.options, query.values));
    let mut words = args.iter().map(String::as_str);
    let mut handed = Vec::new();
    while let Some(word) = words.next() {
        if word == "--" {
            handed.extend(words.by_ref().map(Handed::Word));
        } else if let Some(long) = word.strip_prefix("--") {
            let (name, joined) = long
                .split_once('=')
                .map_or((long, None), |(name, value)| (name, Some(value)));
            // A name may be cut short.
            let takes = options
                .iter()
                .find_map(|option| option.strip_prefix("--")?.strip_prefix(name))
                .map_or(0, |rest| rest.matches('=').count());
            let next = words
                .by_ref()
                .take(takes.saturating_sub(usize::from(joined.is_some())))
                .last();
            handed.push(Handed::Option(name, next.or(joined)));
        } else if word.len() > 1 && word.starts_with('-') {
            for (at, letter) in word.char_indices().skip(1) {
                let (option, rest) = word[at..].split_at(letter.len_utf8());
                let said = more.split_once(letter).map_or("", |(_, said)| said);
                if !said.starts_with(':') && !values.contains(letter) {
                    handed.push(Handed::Option(option, None));
                    continue;
                }
                let value = match rest {
                    "" if said.starts_with("::") => None,
                    "" => words.next(),
                    joined => Some(joined),
                };
                handed.push(Handed::Option(option, value));
                break;
            }
        } else {
            handed.push(Handed::Word(word));
        }
    }
    handed
}

/// Whether one getopt word is listed, and how many of the words after it it
/// takes as its values; `None` when it is not listed. A `--long` is read by
/// its name (a listed name ending in `=` takes the next word unless written
/// `--long=value`, `==` the next two), a count (`-20`) takes none, and in a
/// cluster of listed short options a value-taking one takes the rest of the
/// cluster (`-n5`, `-d,`) or, ending it, the next word (`-e PATTERN`).
fn listed_flag(arg: &str, options: &[&str], values: &str) -> Option<usize> {
    if let Some(long) = arg.strip_prefix("--") {
        let (name, inline) = long
            .split_once('=')
            .map_or((long, false), |(name, _)| (name, true));
        let listed = options.iter().find(|option| {
            option
                .strip_prefix("--")
                .is_some_and(|option| option.trim_end_matches('=') == name)
        })?;
        let takes = listed.len() - listed.trim_end_matches('=').len();
        return Some(takes.saturating_sub(usize::from(inline)));
    }
    let letters = &arg[1..];
    if !letters.is_empty() && letters.bytes().all(|b| b.is_ascii_digit()) {
        return Some(0);
    }
    for (at, letter) in letters.char_indices() {
        let listed = options.iter().any(|option| {
            option
                .strip_prefix('-')
                .is_some_and(|short| short.chars().eq([letter]))
        });
        if !listed {
            return None;
        }
        if values.contains(letter) {
            return Some(usize::from(at + letter.len_utf8() == letters.len()));
        }
    }
    Some(0)
}

/// `-1`, `-10k`, `-644`: a value with a sign (find's `-mtime -1`), never a primary.
fn signed_number(arg: &str) -> bool {
    let digits = arg[1..].trim_end_matches(|c: char| c.is_ascii_alphabetic());
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

fn words_of(words: &[Arg<'_>]) -> String {
    words
        .iter()
        .map(|arg| arg.text)
        .collect::<Vec<_>>()
        .join(" ")
}
