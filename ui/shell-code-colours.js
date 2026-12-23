/* What reads a conversation's code, loaded with the editor's table the first
 * time a page has code to colour (`ensureCodeColours`), so a window that opens
 * pays for neither: the language a fence names, the roles, a slice's parse and
 * walk, and an output as code. The line the fences wait in, its clock and the
 * spans they wear are in shell-conversation-view.js. */

/* The words agents write after a fence that are not the extension of a file
 * the editor's table knows (it is read by file name): the extension they
 * mean, or after a slash the whole name of the file. A whole-name language
 * (`dockerfile`) is found by its name. */
const CODE_FENCE_EXTENSIONS = Object.freeze({
  javascript: "js",
  typescript: "ts",
  python: "py",
  rust: "rs",
  golang: "go",
  shell: "sh",
  console: "sh",
  shellsession: "sh",
  ruby: "rb",
  kotlin: "kt",
  csharp: "cs", "c#": "cs",
  "c++": "cpp",
  fsharp: "fs", "f#": "fs", ocaml: "ml", haskell: "hs", erlang: "erl", clojure: "clj", scheme: "scm", commonlisp: "lisp",
  "objective-c": "m", objectivec: "m", objc: "m",
  powershell: "ps1", pwsh: "ps1", perl: "pl", julia: "jl", crystal: "cr", coffeescript: "coffee", haxe: "hx",
  postgresql: "sql", postgres: "sql", mysql: "sql", sqlite: "sql", tsql: "sql", sparql: "rq", turtle: "ttl",
  protobuf: "proto", latex: "tex", gherkin: "feature", nginx: "/nginx.conf", docker: "/dockerfile", nsis: "nsi",
  pascal: "pas", fortran: "f90", cobol: "cob", verilog: "v", forth: "fth",
});

/* The language a fence's first word names, or null — once a word: a legacy
 * mode is a new language each time the table makes it. */
function codeLanguageOf(info) {
  if (!window.CM6) return null;
  const word = String(info ?? "").trim().split(/[\s,{]/, 1)[0].toLowerCase();
  if (word === "") return null;
  if (!codeColour.languages.has(word)) {
    const found = window.CM6.languageFor(word) ?? window.CM6.languageFor(`code.${CODE_FENCE_EXTENSIONS[word] ?? word}`);
    codeColour.languages.set(word, found === null ? null : found.language ?? found);
  }
  return codeColour.languages.get(word);
}

/* The role a colour of the editor's ramp paints. */
const CODE_ROLE_OF_COLOUR = /^var\(--syntax-([a-z]+)\)$/;

/* The roles a fence leaves in the code's own ink, as the approved mockup
 * draws them: names (the ramp's variable is the ink, near enough) and
 * punctuation — two thirds of a fence's tokens. */
const CODE_PLAIN_ROLES = Object.freeze(new Set(["variable", "punctuation"]));

/* The editor's ramp as roles: one class a colour, named by the colour's
 * token, but for the roles left plain. Only colours — a weight or a slant
 * the editor gives a role is not carried: the approved mockup colours a
 * fence's code and nothing more. */
function codeColourHighlighter() {
  if (codeColour.highlighter !== null) return codeColour.highlighter;
  const roles = [];
  for (const spec of editorHighlightStyle().specs) {
    const role = CODE_ROLE_OF_COLOUR.exec(spec.color ?? "")?.[1];
    if (role !== undefined && !CODE_PLAIN_ROLES.has(role)) roles.push({ tag: spec.tag, class: role });
  }
  codeColour.highlighter = window.CM6.HighlightStyle.define(roles);
  return codeColour.highlighter;
}

/* Take `job` on as far as the slice allows: the parse, the walk over its tree
 * naming each token's role, then the spans. True when the fence is done —
 * coloured, or gone from the page. */
function stepCodeJob(job, clock) {
  if (!codeJobStands(job)) return true;
  if (job.spans === null && job.parse === null && job.tree === null) {
    if (!codeTimeLeft(clock, "parse")) return false;
    const from = performance.now();
    job.parse = codeParserOf(job).startParse(job.code);
    codeTook(clock, "parse", from);
  }
  while (job.parse !== null) {
    if (!codeTimeLeft(clock, "parse")) return false;
    const from = performance.now();
    let tree = job.parse.advance();
    while (tree === null && performance.now() - from < CODE_COLOUR.stepMs) tree = job.parse.advance();
    codeTook(clock, "parse", from);
    if (tree !== null) {
      job.tree = tree;
      job.parse = null;
    }
  }
  if (job.tree !== null) {
    if (codeColour.highlighter === null) {
      if (!codeTimeLeft(clock, "highlighter")) return false;
      const from = performance.now();
      codeColourHighlighter();
      codeTook(clock, "highlighter", from);
    }
    const text = job.code;
    const found = (from, end, classes) => keepFound(job, from, end, codeRoleOf(classes));
    while (job.walked < text.length) {
      if (!codeTimeLeft(clock, "walk")) return false;
      const from = performance.now();
      const to = codeUnitEnd(text, job.walked);
      window.CM6.highlightTree(job.tree, codeColour.highlighter, found, job.walked, to);
      job.walked = to;
      codeTook(clock, "walk", from);
    }
    job.tree = null;
    if (nextStretch(job)) return stepCodeJob(job, clock);
    job.spans = job.found;
    keepCodeSpans(job.key, job.spans, job.key.length);
  }
  return job.paint ? job.paint(job, clock) : drawCodeSpans(job, clock);
}

/* The parser `job`'s code is read by. PHP's reads a page up to its `<?php`: a
 * piece that has no tag at all — a fence, a diff's line, part of a file — is
 * the code itself. */
function codeParserOf({ language, code }) {
  if (language.name !== "php" || /<\?|^\s*<[\w!/]/m.test(code)) return language.parser;
  codeColour.phpPiece ??= language.configure({ top: "Program" });
  return codeColour.phpPiece.parser;
}

/* Where a unit of the walk stops: at the end of the line it reaches, and
 * never past twice its length — a minified line is one long line. */
function codeUnitEnd(text, from) {
  const reach = from + CODE_COLOUR.unitChars;
  if (reach >= text.length) return text.length;
  const line = text.indexOf("\n", reach);
  return Math.min(line < 0 ? text.length : line + 1, reach + CODE_COLOUR.unitChars);
}

/* A span's role: the innermost of the classes the walk gives it. */
function codeRoleOf(classes) {
  return classes.slice(classes.lastIndexOf(" ") + 1);
}

/* ---- an output's code in colour (2026-12-23) ---------------------------------
 *
 * A file an agent read stood in one ink while the same code in its answer wore
 * its colours (the person: 「한색으로만 나와서」). An output that is a file's lines
 * wears them too, by the fences' own engine: a read's in its path's language, a
 * shell step's in the one its command reads (`shellCodeOf`), a search's
 * `path:12:` lines each in its own file's, a diff's as a diff. Any other
 * output — what a program printed, files of several languages, a step that
 * failed — keeps its one ink: a wrong colour reads worse than none. */
const OUT_HUNK_RE = /^@@ -\d+(?:,\d+)? \+\d+(?:,\d+)? @@/m;

/* What the output of a read, a search or a shell is as code, or null: the `files` whose lines it holds,
 * and whether each of those lines is read `alone`, as a search's are. */
function outCodeOf(turn, words, output) {
  const tool = turn.tool;
  if (turn.outputError === true || tool.is_error === true) return null;
  if (tool.kind === "read") return { files: [tool.file?.path ?? ""], alone: false };
  if (tool.kind === "grep") return { files: [], alone: true };
  return shellCodeOf(words.input) ?? (OUT_HUNK_RE.test(output) ? { files: ["a.diff"], alone: false } : null);
}

/* The programs that print the lines of the files they are given, those that
 * print the ones that match, and those that may stand beside them. */
const SHELL_READS = new Set(["cat", "sed", "head", "tail", "nl", "bat", "less", "tac", "awk"]);
const SHELL_SEARCHES = new Set(["grep", "egrep", "fgrep", "rg", "ag"]);
const SHELL_BESIDE = new Set(["cd", "echo", "printf", "true", "wc", "ls", "sort", "uniq", "cut", "find"]);
const SHELL_WORD_RE = /(?:"(?:\\[\s\S]|[^"\\])*"|'[^']*'|\\[\s\S]|[^\s"'\\;&|()<>])+|[;&|()<>\n]+/g;

/* A shell command that runs these programs and no other prints its files'
 * lines — `sed -n 1,80p a.rs`, `nl -ba a.ts | head`, `grep -n total a.cs`,
 * `git show HEAD:a.go`: what it prints as code, or null. */
function shellCodeOf(command) {
  if (command.includes("<<")) return null;
  const files = [];
  let program = null;
  let given = 0;
  let redirected = false;
  let alone = false;
  for (const [piece] of command.matchAll(SHELL_WORD_RE)) {
    if (/^[;&|()<>\n]/.test(piece)) {
      redirected = /[<>]/.test(piece);
      if (!redirected) program = null;
      continue;
    }
    if (redirected) {
      redirected = false;
      continue;
    }
    const word = piece.replace(/["'\\]/g, "");
    if (program === null) {
      if (/^[A-Za-z_]\w*=/.test(word)) continue;
      program = basename(word);
      given = 0;
      if (SHELL_SEARCHES.has(program)) alone = true;
      else if (!SHELL_READS.has(program) && !SHELL_BESIDE.has(program) && program !== "git") return null;
      continue;
    }
    if (/^-|^\d+$/.test(word)) continue;
    given += 1;
    if (program === "git") {
      if (given === 1 ? word !== "show" : !word.includes(":")) return null;
      if (given > 1) files.push(word.slice(word.indexOf(":") + 1));
    } else if (SHELL_READS.has(program) || (SHELL_SEARCHES.has(program) && given > 1)) {
      files.push(word);
    }
  }
  return files.length > 0 || alone ? { files, alone } : null;
}

/* The numbers a read or a search puts before a file's lines. */
const OUT_NUMBER_RE = /^ *\d+(?:\t|→)/;
const OUT_HIT_NUMBER_RE = /^\d+[:-]/;

/* The code of an output as its stretches, each parsed by itself: its language,
 * its words, and the places of `text` they stand in (`[from, to, …]`, a pair a
 * line) — without what a tool put before a line. A file's lines are one
 * stretch. A search's are one each: what a line opens, the next line it found
 * does not close. */
function outStretches(text, name, alone) {
  const stretches = [];
  const numbered = !alone && OUT_NUMBER_RE.test(text);
  let from = 0;
  for (const line of text.split("\n")) {
    const to = Math.min(from + line.length + 1, text.length);
    const hit = alone ? STEP_HIT_RE.exec(line) : null;
    const number = (alone ? OUT_HIT_NUMBER_RE : OUT_NUMBER_RE).exec(line);
    const language = diffLanguageOf(hit?.[1] ?? name)?.language;
    // No line of the file: zo's word that it ran a shell read as its own tool,
    // and a note under a numbered file.
    const said = (from === 0 && line.startsWith("[zo] `")) || (numbered && !number);
    const at = from + (hit ? hit[0].length + 1 : number?.[0].length ?? 0);
    from += line.length + 1;
    if (!language || said || at >= to) continue;
    if (alone || stretches.length === 0) stretches.push({ language, code: "", places: [] });
    const stretch = stretches.at(-1);
    stretch.code += text.slice(at, to);
    stretch.places.push(at, to);
  }
  return stretches;
}

/* An output's job takes up its next stretch (`outStretches`): false when it
 * has none left. */
function nextStretch(job) {
  const stretch = job.stretches?.shift();
  if (!stretch) return false;
  Object.assign(job, stretch, { walked: 0, place: 0, placed: 0 });
  return true;
}

/* A role the walk found over the code from `from` to `to`, kept at the places
 * its words stand in: a stretch's lines are apart in their output. The walk
 * goes forward, and so do `place` — the line it has reached — and `placed`,
 * where that line begins in the code. */
function keepFound(job, from, to, role) {
  const { places } = job;
  if (!places) {
    job.found.push(from, to, role);
    return;
  }
  for (;;) {
    const shift = places[job.place] - job.placed;
    const end = places[job.place + 1] - shift;
    if (from < end) job.found.push(Math.max(from, job.placed) + shift, Math.min(to, end) + shift, role);
    if (to <= end) return;
    job.place += 2;
    job.placed = end;
  }
}

/* Put an output in the fences' line, as it stands now: its two ends, or the
 * whole. Drawn again with the same words it keeps what they came to. */
function wearOutCode(words, content) {
  followCodeSelection();
  const text = words.__said;
  if (content.__codeJob?.text !== text) {
    content.__codeJob = null;
    content.__codeColour = undefined;
    const code = words.__code();
    if (code === null) return;
    const { files, alone } = code;
    const named = new Map(files.map((file) => [window.CM6.languageNameFor(diffFileName(file)), file]));
    named.delete("");
    // Lines of several languages: which line is whose, nothing says.
    if (named.size > 1 || (named.size === 0 && !alone) || text.length > CODE_COLOUR.largestChars) return;
    const [[language, name] = ["", null]] = named;
    const key = `out:${language}:${alone}\n${text}`;
    const spans = keptCodeSpans(key);
    const job = { ...codeJob(content, null, key, spans), text, mark: "out-code-", stretches: spans === null ? outStretches(text, name, alone) : [] };
    if (spans === null && !nextStretch(job)) return;
    content.__codeJob = job;
  }
  const job = content.__codeJob;
  job.words = content.firstChild;
  job.laid = 0;
  job.at = 0;
  // Still in line for its roles: it is drawn as it stands then.
  if (content.__codeColour === CODE_WAITING && job.spans === null) return;
  content.__codeColour = CODE_WAITING;
  const clock = codeSliceClock(false);
  wearCode(job, clock);
  codeSliceEnded(clock);
  askCodeSlice();
}
