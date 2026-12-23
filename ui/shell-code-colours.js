/* What reads a conversation's code, loaded with the editor's table the first
 * time a page has code to colour (`ensureCodeColours`), so a window that opens
 * pays for neither: the language a fence names, the roles, a slice's parse and
 * walk, an output as code, and what a name is by the words around it. The line
 * the fences wait in, its clock and the spans they wear are in
 * shell-conversation-view.js. */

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
 * draws them: punctuation, and a name the words around it do not settle
 * (`codeNameRole`; the ramp's variable is the ink, near enough). */
const CODE_PLAIN_ROLES = Object.freeze(new Set(["variable", "punctuation"]));

/* The editor's ramp as roles: one class a colour, named by the colour's
 * token, but for punctuation, which stays plain. Only colours — a weight or a slant
 * the editor gives a role is not carried: the approved mockup colours a
 * fence's code and nothing more. */
function codeColourHighlighter() {
  if (codeColour.highlighter !== null) return codeColour.highlighter;
  const roles = [];
  for (const spec of editorHighlightStyle().specs) {
    const role = CODE_ROLE_OF_COLOUR.exec(spec.color ?? "")?.[1];
    if (role !== undefined && role !== "punctuation") roles.push({ tag: spec.tag, class: role });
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
    while (job.walked < text.length) {
      if (!codeTimeLeft(clock, "walk")) return false;
      const from = performance.now();
      const to = codeUnitEnd(text, job.walked);
      const tokens = [];
      window.CM6.highlightTree(job.tree, codeColour.highlighter, (at, end, classes) => {
        tokens.push({ from: at, to: end, role: codeRoleOf(classes) });
      }, job.walked, to);
      keepCodeTokens(job, tokens, job.walked, to);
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

/* ---- names in their roles (2026-12-23) ---------------------------------------
 *
 * The editor's grammars tell a keyword from a string and give most names one
 * role, `variable`: the functions and types of C#, Kotlin, Swift or C stood in
 * plain ink (the person: 「지금 한색으로만 나와서」, 「전 언어」). A fence, a diff
 * and an output read the words around such a name — what a keyword declares,
 * what is called, where only a type stands. A name they do not settle stays
 * plain: a wrong colour reads worse than none. */
const codeWordSet = (words) => new Set(words.split(" "));

/* What the keyword right before a name, or before its path, says it is. */
const CODE_LED_FUNCTION = codeWordSet("def fn fun func function proc procedure sub subroutine rpc call defun defmacro");
const CODE_LED_TYPE = codeWordSet("new class struct enum union interface trait protocol extension actor record object namespace module type message service entity structure extends implements inherits");

/* The languages that keep a capital for a type's name, and those of them that
 * name a type by one letter too. */
const CODE_CAPITAL_TYPES = codeWordSet("javascript typescript vue html python java groovy c julia protobuf coffeescript haxe rust kotlin scala swift");
const CODE_LETTER_TYPES = codeWordSet("kotlin scala swift");
const CODE_CAPITAL_RE = /^\p{Lu}[\p{L}\p{N}]*\p{Ll}[\p{L}\p{N}]*$/u;
const CODE_CAPITALISED_RE = /^\p{Lu}[\p{L}\p{N}]*$/u;

/* What comes after a name: a call's parenthesis; the function a name is given;
 * the member of a name a function is declared on (`fun String.shout()`). */
const CODE_CALL_RE = /!?(?:<[\w\s,.<>?[\]|{}:;"']{1,200}>)?\(/y;
const CODE_GIVEN_FUNCTION_RE = /\s*(?::(?!:)[^=(){},\n]{0,120})?(?::?=|:(?!:)|<-)\s*(?:async\s*)?(?:func(?:tion)?\b|->|\([^()]{0,300}\)\s*(?::[^=(){},\n]{0,120})?[-=]>|[\w$]+\s*=>)/y;
const CODE_OWNER_RE = /\??(?:<[^()\n]{1,200}>)?\??[.:][\p{L}_][\p{L}\p{N}_]*\s*[(;:]/yu;

/* The arguments of a call that takes no parentheses. */
const CODE_ARGUMENT_RE = /[ \t]+(?:["'@\p{Lu}\p{N}]|:\p{L}|->|do\b)/yu;
const CODE_NAME_ARGUMENT_RE = /[ \t]+(?!(?:and|as|by|extends|for|if|in|instanceof|is|isnt|not|of|or|rescue|then|unless|until|when|while)\b)[$\p{L}_]/yu;
const CODE_BLOCK_RE = /[ \t]*\{/y;

/* What a language's own writing adds, by its grammar's name (`ml` for the
 * three that have none). `types` and `calls` are pairs — what stands before
 * the name on its line, what comes after it, null for anything; `types` are
 * asked of a capitalised name. After `typed` any name is a type, after `not` a
 * parenthesis is no call, after `listed` (over lines) a name is a list's item.
 * `named` are names that say their role themselves, `keywords` those a call's
 * place may hold. `gaps` are the names the grammar gives no role, `known` is
 * the role of those it lists. */
const CODE_NAMES = (() => {
  const command = {
    known: "constant",
    gaps: /[\p{L}_.~/][\p{L}\p{N}_@%+.~/-]*/gu,
    listed: /=\([^()]*$/,
    keywords: /^(?:break|case|continue|declare|local|readonly|return|typeset)$/,
  };
  const name = /[\p{L}_][\p{L}\p{N}_]*/gu;
  const decorated = { calls: [[/@$/, null]] };
  const bare = [[null, CODE_ARGUMENT_RE], [/^\s*$/, CODE_NAME_ARGUMENT_RE]];
  return {
    csharp: {
      typed: /^\s*(?:global\s+)?(?:using|namespace)\s+(?:static\s+|\w+\s*=\s*)?(?:\w+\.)*$/,
      types: [
        [null, /<[\w\s,.<>?[\]]{1,200}>(?!\()/y],
        [/<(?:[\w\s,.<>?[\]]*,\s*)?$/, /\??(?:\[\])*\s*[,>]/y],
        [null, /\??(?:\[,*\])*\??[ \t]+(?!(?:and|as|ascending|by|descending|equals|in|into|is|not|on|or|orderby|select|switch|when|where|with)\b)[\p{L}_@]/yu],
        [/\b(?:class|interface|struct|record|where)\s[^\n{(]*[:,]\s*$|\b(?:as|case|is|is\s+not)\s+$|\btypeof\($|^\s*\[(?:\w+:\s*)?$/, null],
        [/[(,]\s*\[$/, /(?:\([^()\n]*\))?\]\s*[\p{L}[]/yu],
        [/(?:[=(,?:]|\breturn)\s*\($/, /\??\)[\p{L}_@("]/yu],
      ],
    },
    objectivec: {
      types: [
        [/(?:^|[^:])$/, /(?:<[\w\s,*<>]{1,200}>)?[ \t]*\*|[ \t]+[\p{L}_]/yu],
        [/(?:^|[^\w\])])\[$|^\s*@(?:class|implementation|interface|protocol)\s[^(]*$/, null],
        [/(?:^|[-+=(,:&|!?]|\breturn)\s*\($/, /\)/y],
      ],
      calls: [
        [/^\s*[-+]\s*\([^)]*\)\s*$/, null],
        [/(?:^\s*[-+].*[)\s]|\[.*[\w\])"]\s)$/, /:(?!:)/y],
        [/\[.*[\w\])"]\s$/, /\]/y],
      ],
    },
    java: { types: [[/@$/, null]] },
    python: { ...decorated, named: [/^(?:bool|bytes|complex|dict|float|frozenset|int|list|object|set|str|tuple)$/, "type"] },
    javascript: decorated,
    typescript: decorated,
    php: { gaps: name, types: [[/\\$/, null], [null, /::|\\|[ \t]+(?:&|\.{3})?\$/y]] },
    sql: { gaps: name, not: /\b(?:exists|index|into|key|on|references|table|unique|view|with)\s+$/i },
    shell: {
      ...command,
      calls: [
        [/(?:^|[;&|(`]|(?:^|[\s;])(?:do|elif|else|exec|if|sudo|then|time|until|while|!)\s)\s*(?:\w+=\S*\s+)*$/, /(?=[\s;&]|$)/y],
        [/(?:\$\(|`)\s*$/, /(?=[)`])/y],
      ],
    },
    // A shell's words with its prompts: what it printed is no command.
    session: { ...command, not: /^(?![$%] )/, calls: [[/^[$%] (?:.*[;&|(`]\s*)?(?:\w+=\S*\s+)*$/, /(?=[\s;&]|$)/y]] },
    powershell: { known: "constant", typed: /(?:^|[^\w$\])])\[(?:\w+\.)*$/, named: [/^\p{Lu}\w*-\w/u, "function"] },
    ruby: { calls: [[/[^.]\.$/, null], ...bare] },
    crystal: { calls: [[/[^.]\.$/, null], ...bare] },
    coffeescript: { calls: [...bare, [null, CODE_NAME_ARGUMENT_RE]] },
    groovy: { calls: [[/^\s*$/, CODE_ARGUMENT_RE], [/^\s*$/, CODE_NAME_ARGUMENT_RE], [null, CODE_BLOCK_RE]] },
    kotlin: { calls: [[null, CODE_BLOCK_RE]] },
    scala: { calls: [[null, CODE_BLOCK_RE]] },
    lua: { known: "constant", calls: [[null, /[ \t]*["'{]/y]] },
    haskell: { calls: [[/^$/, null]] },
    elm: { calls: [[/^$/, null]] },
    scheme: { calls: [[/\(define\*?\s+\($/, null]] },
    ml: {
      typed: /(?:[^:]:\s+|'|^\s*(?:module|namespace|open)\s+(?:\w+\.)*)$/,
      types: [[null, /\.\p{L}/yu]],
      calls: [[/\b(?:let|rec|and|inline|internal|private|fun)\s+$/, /[ \t]+[\p{L}_(~?'][^=\n>]*=|\s*=\s*fun(?:ction)?\b/yu]],
    },
    pascal: { typed: /:\s*$/ },
    vhdl: { typed: /:\s*(?:(?:in|out|inout|buffer)\s+)?$/i, not: /^/ },
    verilog: { not: /\.$/ },
    cobol: { not: /^/ },
    fortran: { not: /^/ },
  };
})();

/* Keep what a unit of the walk found, from `from` to `to`: each token's role,
 * and of a name the one the words around it give it. */
function keepCodeTokens(job, tokens, from, to) {
  const text = job.code;
  const grammar = job.language.name || (job.language.streamParser?.languageData?.commentTokens?.block?.open === "(*" ? "ml" : "");
  const language = grammar === "shell" && /^[$%] \S/m.test(text) ? "session" : grammar;
  const { gaps, known } = CODE_NAMES[language] ?? {};
  let last = null;
  let seen = from;
  const name = (at, end, role) => {
    const between = last === null ? "" : text.slice(last.to, at);
    let led = "";
    if (between === ".") led = last.led ?? "";
    else if (last?.role === "keyword" && /^[ \t]+$/.test(between)) led = text.slice(last.from, last.to).toLowerCase();
    const found = codeNameRole(language, text, at, end, led) ?? role;
    if (!CODE_PLAIN_ROLES.has(found)) keepFound(job, at, end, found);
    last = { from: at, to: end, role: found, led };
  };
  const untold = (end) => {
    if (gaps === undefined) return;
    for (const hit of text.slice(seen, end).matchAll(gaps)) name(seen + hit.index, seen + hit.index + hit[0].length, "variable");
  };
  for (const token of tokens) {
    untold(token.from);
    seen = token.to;
    if (token.role === "variable" || token.role === known) {
      // Where a grammar reads `a.b`, or a prompt and its command, as one word,
      // the name is its last part.
      const part = language === "r" ? 0 : text.slice(token.from, token.to).search(/[^.\s]*$/);
      name(token.from + part, token.to, token.role);
      continue;
    }
    keepFound(job, token.from, token.to, token.role);
    last = token;
  }
  untold(to);
}

/* The role of the name from `from` to `to`, or null when the words around it do
 * not say. `led` is the keyword right before it, or before the path it ends. */
function codeNameRole(language, text, from, to, led) {
  const name = text.slice(from, to);
  const by = CODE_NAMES[language] ?? {};
  const after = (re) => {
    re.lastIndex = to;
    return re.test(text);
  };
  if (name === "self" || name === "this" || (name[0] === "$" && !/^(?:javascript|typescript|vue|html|wast)$/.test(language))) return null;
  // What `def` holds in Groovy, and `fun` in the ML family, need be no function.
  if (CODE_LED_FUNCTION.has(led) && language !== "groovy" && language !== "ml") return after(CODE_OWNER_RE) ? "type" : "function";
  const capitalised = CODE_CAPITALISED_RE.test(name);
  if ((CODE_LED_TYPE.has(led) || (led === "as" && language === "vb")) && (capitalised || text[to] !== ".")) return "type";
  // Its line up to it, with the lines that run on into that one.
  const least = Math.max(0, from - 160);
  let start = text.lastIndexOf("\n", from - 1) + 1;
  while (start > least + 1 && text[start - 2] === "\\") start = text.lastIndexOf("\n", start - 2) + 1;
  const line = text.slice(Math.max(start, least), from);
  const stands = (pairs) => pairs?.some(([before, next]) => (before === null || before.test(line)) && (next === null || after(next)));
  const lettered = CODE_LETTER_TYPES.has(language);
  const capital = CODE_CAPITAL_RE.test(name) || (lettered && /^\p{Lu}\p{N}?$/u.test(name));
  if (by.typed?.test(line) || (capitalised && stands(by.types))) return "type";
  if (lettered && capital && /[^:]:\s*$/.test(line)) return "type";
  if (led !== "var" && led !== "dim" && !by.not?.test(line) && after(CODE_CALL_RE)) return "function";
  if (!/^(?:c|cpp|objectivec|ml)$/.test(language) && after(CODE_GIVEN_FUNCTION_RE)) return "function";
  if (!capital && stands(by.calls)) {
    if (by.listed?.test(text.slice(Math.max(0, from - 400), from))) return null;
    return by.keywords?.test(name) ? "keyword" : "function";
  }
  if (by.named?.[0].test(name) && !line.endsWith(".")) return by.named[1];
  // After a dot it may be a member — but for the path of an import.
  return capital && CODE_CAPITAL_TYPES.has(language) && (!/[^.]\.$/.test(line) || /^\s*import\s/.test(line)) ? "type" : null;
}
