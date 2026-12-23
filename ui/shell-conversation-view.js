/* ---- the conversation view: how a row folds (t-6323) -----------------------
 *
 * The Claude Code extension keeps every long thing in its panel to a few
 * lines and lets a press unfold it (2.1.280 webview, docs/design/agent-
 * conversation-claude-code-grammar-20260915.md §10): a tool body's row stops
 * at 60px behind a fade (`toolBodyRowContent`), a diff at 200px
 * (`Math.min(200, contentHeight + 20)`, "Click to expand"), and what the
 * person said at 60px with "Show more" / "Show less" (`EV0`, `maxHeight:
 * 60`). The heights are tokens (`--chat-tool-clip-h`, `--chat-diff-clip-h`,
 * `--chat-user-clip-h`), so the page and the gate read one number each.
 *
 * One grammar for the three: the thing that is cut wears `is-clipped`, and
 * its door stands right after it — 「더 보기」 while it is cut, 「접기」 while
 * it is open (`is-open`). Focus view folds a TURN behind one summary; these
 * fold a ROW, and the two never touch the same node. */

/* When a tool's words are long — the extension's own test (`cN`): more than
 * three lines, or more than 250 characters. The only rule here that is words
 * rather than pixels; a body that is long by it is cut at the clip and wears
 * its door, a shorter one stands whole. */
const CHAT_CLIP = Object.freeze({ lines: 3, chars: 250 });

function chatClips(text) {
  if (text.length > CHAT_CLIP.chars) return true;
  let lines = 1;
  for (let at = text.indexOf("\n"); at >= 0; at = text.indexOf("\n", at + 1)) {
    lines += 1;
    if (lines > CHAT_CLIP.lines) return true;
  }
  return false;
}

/* The door after a clipped thing. `build` runs once, before the first open:
 * a diff's rows past the clip are built then, not before. */
function expandDoorNode(target, build = null) {
  const door = document.createElement("button");
  door.type = "button";
  door.className = "helper-expand";
  // Enter and Space, while it has focus, are its own — on a pane's page the
  // window's key sink (`rearmKeySink`) took them for the terminal, and the
  // door a Tab had reached could not be pressed.
  door.dataset.keyboardOwner = "true";
  paintExpandDoor(door, false);
  door.addEventListener("click", () => {
    const open = !target.classList.contains("is-open");
    if (open && build) {
      build();
      build = null;
    }
    target.classList.toggle("is-open", open);
    paintExpandDoor(door, open);
  });
  return door;
}

function paintExpandDoor(door, open) {
  writeTextContent(door, open ? t("worker.showLess", "접기") : t("worker.showMore", "더 보기"));
  writeAttribute(door, "aria-expanded", open ? "true" : "false");
}

/* Cut `node` with its door after it, or stand it whole — guarded, so a poll
 * that brings nothing writes nothing. */
function clipWith(node, clipped, build = null) {
  writeClass(node, "is-clipped", clipped);
  const door = node.nextElementSibling?.classList.contains("helper-expand") ? node.nextElementSibling : null;
  if (clipped && !door) node.after(expandDoorNode(node, build));
  else if (!clipped && door) door.remove();
}

/* ---- the tool body ---------------------------------------------------------
 *
 * The extension's `toolBody`: one bordered box, a row per side — IN what the
 * call took, OUT what came back — each with its label in the mono column and
 * its own copy over its corner. It stands in the step's body (`paintStepBody`)
 * once the step is opened; a side with nothing stands hidden. Built once,
 * when the row first has something to put in it. */
function toolBodyNode() {
  const body = document.createElement("div");
  body.className = "helper-tool-body";
  for (const kind of ["input", "output"]) {
    const well = document.createElement("div");
    well.className = "helper-tool-well";
    well.hidden = true;
    const words = document.createElement("pre");
    words.className = `helper-fold-body helper-tool-${kind}`;
    const text = document.createElement("span");
    text.className = "helper-tool-text";
    words.appendChild(text);
    const copy = document.createElement("button");
    copy.type = "button";
    copy.className = "helper-code-copy";
    copy.appendChild(iconNode("copy"));
    labelButton(copy, kind === "input" ? t("worker.copyCode", "코드 복사") : t("worker.copyOutput", "출력 복사"));
    // The whole of it, also while only its two ends stand (`dressToolOut`).
    copyOnPress(copy, () => words.__said ?? words.textContent);
    const cut = document.createElement("p");
    cut.className = "helper-tool-cut";
    cut.hidden = true;
    well.append(words, copy, cut);
    body.appendChild(well);
  }
  return body;
}

/* How much of a call's input or its result the backend hands the page
 * (`TOOL_DETAIL_CHARS`, zerocode-core); a longer one ends in `…`. */
const TOOL_DETAIL_CHARS = 16 * 1024;

/* The body's two sides from the words they carry (`""` hides a side), in
 * `row`'s own body — a step's, when it is opened. */
function dressToolBody(row, input, output, code = () => null) {
  let body = row.querySelector(":scope > .helper-tool-body");
  if (!input && !output) return;
  if (!body) {
    body = toolBodyNode();
    row.appendChild(body);
  }
  for (const [well, text] of [[body.children[0], input], [body.children[1], output]]) {
    writeHidden(well, text === "");
    // The page holds no more than this, and neither does the copy: said, where a lone `…` was the only sign.
    const cut = text.length > TOOL_DETAIL_CHARS && text.endsWith("…");
    const note = well.querySelector(":scope > .helper-tool-cut");
    writeHidden(note, !cut);
    if (cut) writeTextContent(note, t("worker.toolCut", "앞 {{n}}자까지만 표시 · 복사도 여기까지", { n: TOOL_DETAIL_CHARS.toLocaleString(locale) }));
    const words = well.firstElementChild;
    const content = words.querySelector(".helper-tool-text");
    if (words.classList.contains("helper-tool-output")) {
      dressToolOut(words, content, text, code);
    } else {
      writeTextContent(content, text);
      clipWith(words, text !== "" && chatClips(text));
    }
  }
}

/* ---- a long output's two ends (2026-11-10) ------------------------------------
 *
 * What a command printed was cut at its first 60px — and what it came to is
 * most often on its last lines (window artifact p-1c1bbf75726ff227, 「긴 명령
 * 출력」): 214 tests ran, and the line that says so was behind 「더 보기」. An
 * output of twelve lines or more stands as its first lines and its last, with
 * one line between them that says how many it holds back and opens them;
 * opened, 「접기」 under it folds it again. A shorter output, and one long only
 * by its width, keeps the clip's grammar. The copy takes the whole either way
 * (`__said`). */
const CHAT_OUT_ENDS = 3;

/* The two ends of an output, or null when it stands whole or is cut by the
 * clip: an output takes this shape once it holds back at least as many lines
 * as it shows — twelve lines and up. A shorter one keeps the clip, which is
 * the smaller of the two for it (three lines and the door). */
function outEnds(text) {
  const lines = text.replace(/\n+$/, "").split("\n");
  const hidden = lines.length - 2 * CHAT_OUT_ENDS;
  if (hidden < 2 * CHAT_OUT_ENDS) return null;
  return { head: lines.slice(0, CHAT_OUT_ENDS).join("\n"), tail: lines.slice(-CHAT_OUT_ENDS).join("\n"), hidden };
}

/* `code` says what the output is as code (`outCodeOf`), asked once its words changed. */
function dressToolOut(words, content, text, code) {
  if (words.__said === text) return;
  words.__said = text;
  words.__code = code();
  const ends = text === "" ? null : outEnds(text);
  if (ends === null) {
    writeClass(words, "is-ends", false);
    words.__ends = undefined;
    content.replaceChildren(...stepOutParts(text, true));
    colourOut(words, content);
    clipWith(words, text !== "" && chatClips(text));
    return;
  }
  // Its ends stand: the clip and the clip's door are not this output's.
  clipWith(words, false);
  writeClass(words, "is-ends", true);
  words.__ends = ends;
  paintOutEnds(words, content, ends);
}

/* The whole of an output whose ends stand, opened without a press — find
 * walks into a line it held back, and the keyboard stays in the find's box. */
function openToolOut(words) {
  if (!words.classList.contains("is-ends") || words.classList.contains("is-open")) return;
  words.classList.add("is-open");
  paintOutEnds(words, words.querySelector(".helper-tool-text"), words.__ends);
}

/* The output as its reader left it: whole with 「접기」 under it, or its two
 * ends around the line that opens the rest. The keyboard goes with the press
 * to the control that undoes it. */
function paintOutEnds(words, content, ends, pressed = false) {
  const door = words.nextElementSibling?.classList.contains("helper-expand") ? words.nextElementSibling : null;
  if (words.classList.contains("is-open")) {
    content.replaceChildren(...stepOutParts(words.__said, true));
    colourOut(words, content);
    if (door) return;
    const fold = document.createElement("button");
    fold.type = "button";
    fold.className = "helper-expand";
    // Enter and Space, while it has focus, are its own (`rearmKeySink`).
    fold.dataset.keyboardOwner = "true";
    paintExpandDoor(fold, true);
    fold.addEventListener("click", () => {
      words.classList.remove("is-open");
      paintOutEnds(words, content, ends, true);
    });
    words.after(fold);
    if (pressed) fold.focus({ preventScroll: true });
    return;
  }
  door?.remove();
  const gap = document.createElement("button");
  gap.type = "button";
  gap.className = "helper-tool-gap";
  // Enter and Space, while it has focus, are its own (`rearmKeySink`).
  gap.dataset.keyboardOwner = "true";
  gap.setAttribute("aria-expanded", "false");
  gap.textContent = `… ${t("worker.moreLines", "{{n}}줄 더", { n: ends.hidden })}`;
  // Where the words after it stand in the whole output (`drawCodeSpans`).
  gap.__resumes = words.__said.replace(/\n+$/, "").length - ends.tail.length;
  gap.addEventListener("click", () => {
    words.classList.add("is-open");
    paintOutEnds(words, content, ends, true);
  });
  content.replaceChildren(...stepOutParts(ends.head, true), gap, ...stepOutParts(ends.tail, true));
  colourOut(words, content);
  if (pressed) gap.focus({ preventScroll: true });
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

/* What a step's output is as code, or null: the `files` whose lines it holds,
 * and whether each of those lines is read `alone`, as a search's are. */
function outCodeOf(turn, words, output) {
  const tool = turn.tool;
  if (!output || turn.outputError === true || tool?.is_error === true) return null;
  if (tool?.kind === "read") return { files: [tool.file?.path ?? ""], alone: false };
  if (tool?.kind === "grep") return { files: [], alone: true };
  if (tool?.kind !== "bash") return null;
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

/* Put an output in the fences' line, as it stands now: its two ends, or the
 * whole. Drawn again with the same words it keeps what they came to. */
function colourOut(words, content) {
  if (!words.__code || !codeColourable()) return;
  if (!window.CM6) {
    codeColour.pendingOuts ??= new Set();
    codeColour.pendingOuts.add(words);
    void ensureVendorCm6().then(drainPendingCodeColour, () => {});
    return;
  }
  followCodeSelection();
  const text = words.__said;
  if (content.__codeJob?.text !== text) {
    content.__codeJob = null;
    content.__codeColour = undefined;
    const { files, alone } = words.__code;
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

/* ---- the diff --------------------------------------------------------------
 *
 * How many of a diff's rows its clip shows: the clip's height over one row's
 * (the diff's type size times its leading), and one more under the fade —
 * read from the tokens the first time a diff is drawn. The rest of a long
 * diff is built when its door first opens it: a page of sixty edits keeps
 * the rows a person can see, not the thousands behind the clips. */
let diffClipRowsHeld = 0;

function diffClipRows() {
  if (diffClipRowsHeld > 0) return diffClipRowsHeld;
  const root = getComputedStyle(document.documentElement);
  const clip = parseFloat(root.getPropertyValue("--chat-diff-clip-h"));
  const row = parseFloat(root.getPropertyValue("--text-xs")) * parseFloat(root.getPropertyValue("--chat-diff-leading"));
  // Tokens that cannot be read cut nothing: every row stands.
  diffClipRowsHeld = clip > 0 && row > 0 ? Math.ceil(clip / row) + 1 : Number.POSITIVE_INFINITY;
  return diffClipRowsHeld;
}

/* One file's rows, cut at the clip. `words` are the review surface's word
 * marks for the whole edit (`diffWordSpans`), indexed by row. */
function diffRowsNode(edit, words) {
  const rows = document.createElement("div");
  rows.className = "helper-tool-diff-rows";
  // In a split even a short edit may scroll horizontally. Let the arrows
  // reach the diff without handing them to the terminal behind it.
  rows.tabIndex = 0;
  rows.dataset.keyboardOwner = "true";
  rows.setAttribute("role", "group");
  rows.setAttribute("aria-label", edit.path || t("worker.resultCard", "이 턴이 바꾼 것"));
  const shown = Math.min(edit.lines.length, diffClipRows());
  const build = (from, to) => {
    for (let at = from; at < to; at += 1) rows.appendChild(diffLineNode(edit.lines[at], words.get(at)));
    watchDiffRows(rows, edit.path, from);
    if (to === edit.lines.length && edit.truncated > 0) {
      const more = document.createElement("div");
      more.className = "diff-line diff-line--meta";
      more.textContent = t("worker.moreLines", "{{n}}줄 더", { n: edit.truncated });
      rows.appendChild(more);
    }
  };
  build(0, shown);
  return { rows, rest: shown < edit.lines.length ? () => build(shown, edit.lines.length) : null };
}

/* ---- the diff's code in colour (t-83721) -----------------------------------
 *
 * The person, of a diff that was only red and green: 「컬러풀하게」. A diff whose
 * file the editor knows (read off the tool's own path, as the document viewer
 * reads a file's name) wears the colours of a fence's code — the one engine,
 * `colourCodeIn`'s: the parser, the walk naming each token's role, the spans —
 * line by line (its spans are `diff-code-…`: the fences' `chat-code-…` rules are keyed on
 * `pre.md-block` and name nothing else), so a line is parsed alone and a string or comment that runs
 * over a line's end is not followed. The line's wash and its word mark
 * (`.diff-word`) stay; the spans stand inside both.
 *
 * Only what a person can see is coloured: a row is watched until it shows (the
 * clip's rows at once, the rest of a long diff when its door opens it and its
 * well scrolls to them), then waits its turn in the fences' own line, a slice
 * at a time. A diff under a row still being streamed is left plain, and a file
 * the editor has no language for stands as it did. The review
 * surface's diff (`shell-scm.js`) is not drawn by this code, but it takes the same styles (see the
 * tokens `--diff-word-strength` and `--diff-comment-ink`).
 *
 * The roles a diff leaves in the line's ink are the fence's two plain ones and
 * `inserted` / `deleted`: a diff of a diff is already coloured by its kinds. */
const DIFF_PLAIN_ROLES = Object.freeze(new Set(["inserted", "deleted"]));
let diffRowsSeen = null;

/* A file's own name, lower-cased, whichever slash its path uses. */
function diffFileName(path) {
  return String(path ?? "").toLowerCase().split(/[\\/]/).pop();
}

/* The language a diff's file is in — `{ name, language }`, the editor's name for it and its one
 * language object, once per name (a file's name is not the language's: `one.sh` and `two.sh` share
 * it) — or null. */
function diffLanguageOf(path) {
  if (!window.CM6) return null;
  const file = diffFileName(path);
  const name = file === "" ? "" : window.CM6.languageNameFor(file);
  if (name === "") return null;
  const key = `file:${name}`;
  if (!codeColour.languages.has(key)) {
    const found = window.CM6.languageFor(file);
    codeColour.languages.set(key, found === null ? null : { name, language: found.language ?? found });
  }
  return codeColour.languages.get(key);
}

/* Watch the rows of `rows` from `from` on, for the moment each shows. */
function watchDiffRows(rows, path, from) {
  if (!codeColourable()) return;
  rows.__diffPath = path;
  watchDiffRowsShow([...rows.children].slice(from).filter((row) => row.querySelector(":scope > .diff-text") !== null));
}

/* Each of `rows` is put in line the moment it shows, once. */
function watchDiffRowsShow(rows) {
  diffRowsSeen ??= new IntersectionObserver((entries) => {
    const shown = [];
    for (const entry of entries) {
      if (!entry.isIntersecting) continue;
      diffRowsSeen.unobserve(entry.target);
      shown.push(entry.target);
    }
    queueDiffRows(shown);
  });
  for (const row of rows) diffRowsSeen.observe(row);
}

/* Put the rows that show in the fences' line, the first row drawn first. */
function queueDiffRows(rows) {
  if (rows.length === 0) return;
  if (!window.CM6) {
    if (vendorCm6Failed) return;
    codeColour.pendingDiffRows ??= new Set();
    for (const row of rows) codeColour.pendingDiffRows.add(row);
    void ensureVendorCm6().then(drainPendingCodeColour, () => {});
    return;
  }
  followCodeSelection();
  for (const row of rows.reverse()) {
    const text = row.querySelector(":scope > .diff-text");
    if (!text || text.__codeColour !== undefined || !row.isConnected || row.closest(".is-streaming")) continue;
    const path = row.parentElement?.__diffPath;
    const found = diffLanguageOf(path);
    const code = text.textContent;
    if (found === null || code === "" || code.length > CODE_COLOUR.largestChars) continue;
    text.__codeColour = CODE_WAITING;
    const key = `${found.name}\n${code}`;
    codeColour.queue.push({ ...codeJob(text, null, key), language: found.language, code, paint: paintDiffSpans });
  }
  askCodeSlice();
}

/* A row's code, coloured: its text and the word mark's, rebuilt from the roles `job` found. The same
 * words, in the same order — a copy of the line takes the code alone. True when drawn; false when the
 * slice is spent or the person's selection reaches the line (it then waits for the selection to move). */
function paintDiffSpans(job, clock) {
  const text = job.pre;
  const code = job.code;
  if (text.textContent !== code) return true;
  if (clock.selected?.intersectsNode(text)) {
    codeColour.held.push(job);
    return false;
  }
  if (!codeTimeLeft(clock, "spans")) return false;
  const began = performance.now();
  const spans = job.spans;
  const pieces = (from, to) => {
    const nodes = [];
    let at = from;
    for (let one = 0; one < spans.length && at < to; one += 3) {
      const end = Math.min(spans[one + 1], to);
      if (end <= at || DIFF_PLAIN_ROLES.has(spans[one + 2])) continue;
      const start = Math.max(spans[one], at);
      if (start >= to) break;
      if (start > at) nodes.push(code.slice(at, start));
      const span = document.createElement("span");
      span.className = `diff-code-${spans[one + 2]}`;
      span.textContent = code.slice(start, end);
      nodes.push(span);
      at = end;
    }
    if (at < to) nodes.push(code.slice(at, to));
    return nodes;
  };
  const word = text.querySelector(":scope > .diff-word");
  if (spans.length > 0 && word) {
    const from = word.previousSibling?.nodeType === Node.TEXT_NODE ? word.previousSibling.data.length : 0;
    const to = from + word.textContent.length;
    word.replaceChildren(...pieces(from, to));
    text.replaceChildren(...pieces(0, from), word, ...pieces(to, code.length));
  } else if (spans.length > 0) {
    text.replaceChildren(...pieces(0, code.length));
  }
  text.__codeColour = CODE_WORN;
  codeTook(clock, "spans", began);
  return true;
}

/* ---- what the person said ---------------------------------------------------
 *
 * The extension measures a message (`scrollHeight > maxHeight`) and cuts one
 * taller than the clip. Measured here too, in one pass after the rows of a
 * paint stand: every read first, then every write — a paint that brought ten
 * long messages lays the list out once for them, not ten times — and in the
 * frame they first stand in, before it is drawn (`syncHelperTurns`): a read in
 * the task that built them laid the page out once more than its frame does
 * (t-55369). How tall a message stands depends on the pane's width, so none is
 * judged by its length alone. */
function clipPersonRows(rows) {
  const tall = [];
  // Cut in a narrower pane, whole in this one (`watchChatDock`).
  const whole = [];
  let clip = null;
  for (const row of rows) {
    const said = row.querySelector(":scope > .helper-said");
    if (!said) continue;
    const style = getComputedStyle(said);
    clip ??= parseFloat(style.getPropertyValue("--chat-user-clip-h"));
    const words = said.scrollHeight - parseFloat(style.paddingTop) - parseFloat(style.paddingBottom);
    if (words > clip + 1) tall.push(said);
    else if (said.classList.contains("is-clipped")) whole.push(said);
  }
  for (const said of whole) if (!said.classList.contains("is-open")) clipWith(said, false);
  if (tall.length === 0) return;
  // Words cut above a reader who left the foot pull the page up under them —
  // sixty lines become three: the row they read stays where it stood (rows a
  // long conversation's open stands above its reader, turns read from above).
  const list = pageTurnsOf(tall[0]);
  const reading = list && chatAway(list) ? chatReading(list) : null;
  for (const said of tall) clipWith(said, true);
  if (reading?.row.isConnected) {
    list.scrollTop += reading.row.getBoundingClientRect().top - list.getBoundingClientRect().top - reading.offset;
  }
}

/* ---- a tool's file is a door (t-6323 A2) -----------------------------------
 *
 * The extension's tool header links the file a call read or wrote
 * (`fileToolHeader`, 2.1.280): a read opens where it began and says which
 * lines it read, an edit where its new text stands, a write at its top. The
 * call's file is the backend's reading (`tool.file`, `transcript::file_in` —
 * only reads, edits and writes name one); where a read began is the CLI's own
 * count (`read_offset_base` on its catalog row), and a CLI whose count was
 * not measured opens at the top rather than at a guessed line. The door is
 * the document viewer's (`openPath`), measured from the session's checkout
 * as a link in the answer is (`helperBase`). */
function toolFilePlace(file, agent) {
  const base = installedAgents().find((row) => row.id === agent)?.read_offset_base;
  if (typeof file.offset !== "number" || typeof base !== "number") return {};
  const line = file.offset + 1 - base;
  return { line, end: typeof file.limit === "number" ? line + file.limit - 1 : undefined };
}

/* The file the call read or wrote, a door to the file tab, once — at the top
 * of the step's body, where a person who opened the row can press it: the
 * line is one summary, and a summary holds no controls. A read's lines stand
 * after it in the extension's words: 「(11–60행)」 / 「(11행부터)」. */
function dressToolFile(row, turn, run) {
  const file = turn.tool?.file;
  const body = row.querySelector(":scope > .helper-step-body");
  if (!file?.path || !body || row.__fileDoor) return;
  row.__fileDoor = true;
  const line = document.createElement("p");
  line.className = "helper-tool-call helper-step-file";
  const arg = document.createElement("span");
  arg.className = "helper-tool-arg is-door";
  arg.textContent = file.path;
  const place = toolFilePlace(file, run.agent);
  actsAsButton(arg, (event) => {
    event.stopPropagation();
    openPath(resolveDocPath(helperBase(run), file.path), {
      preview: true,
      line: place.line,
      search: place.line === undefined ? file.search : undefined,
    });
  });
  line.appendChild(arg);
  if (place.line !== undefined) {
    const where = document.createElement("span");
    where.className = "helper-tool-where";
    where.textContent = place.end !== undefined
      ? t("worker.readLines", "({{from}}–{{to}}행)", { from: place.line, to: place.end })
      : t("worker.readFrom", "({{from}}행부터)", { from: place.line });
    line.appendChild(where);
  }
  body.prepend(line);
}

/* ---- the list keeps to its foot until the person leaves it (t-6323 A5) -----
 *
 * The extension's list (2.1.280 `VG0`, `lF1`): within 50px of its foot (`TF`)
 * and not scrolled away, it follows the words as they come. Leaving is an
 * intent, not a distance — an upward wheel, touch or key (ArrowUp, PageUp,
 * Home, Shift+Space), or a move up the page did not cause — and a move back
 * into the last 50px comes back. A wheel or touch a box inside the list can
 * still scroll is that box's. Sending comes back as well and glides home
 * (`scrollToBottomOnSend`); while the glide is young (`g25`) new words keep it
 * gliding. The numbers and the keys are held to the panel's snapshot by
 * `the_conversation_wears_the_extensions_own_measures`.
 *
 * Where this page parts from the panel, because the person asked (t-6824): a
 * list opens at its foot the first time it has a box, and keeps to it when the
 * box changes size; a conversation looked at again stands on the row its
 * reader left it on; a reader who is not following gets a button back to the
 * foot (`chatFootDoorNode`). */
const CHAT_FOLLOW = Object.freeze({ slack: 50, intent: 300, glide: 2000 });
const CHAT_FOLLOW_KEYS = Object.freeze({ up: new Set(["ArrowUp", "PageUp", "Home"]), down: new Set(["ArrowDown", "PageDown", "End"]) });
const CHAT_FOLLOW_CONTROL = "button, [role=\"button\"], input, textarea, [contenteditable]:not([contenteditable=\"false\"])";
// Where this page parts from the panel's rule: its step rows are `details`, not
// buttons, and a step's line (a `summary`) answers a Space by opening the row —
// that is no wish to go towards the foot, nor to leave it.
const CHAT_FOLLOW_SPACE = `${CHAT_FOLLOW_CONTROL}, summary`;

/* Whether the page is asked for less motion. */
function motionReduced() {
  return window.matchMedia?.("(prefers-reduced-motion: reduce)").matches === true;
}

/* How far the list stands above its foot — the foot of its words: the room a
 * pinned question keeps under them (`standChatPinRoom`) is not a place to go. */
function chatFootGap(list) {
  return list.scrollHeight - list.scrollTop - list.clientHeight - (list.__follow?.room ?? 0);
}

/* The list's following, brought up to where the list stands now: a move its
 * `scroll` event has not told yet — a place set a moment ago in this same
 * task — is read here as that event would read it, so no answer lags the
 * list. */
function chatFollowState(list) {
  // Asked once, as the list's following is first read — whichever way a new
  // answer starts here, the wish is this list's and no later one's.
  const first = list.__follow === undefined && takeFirstAsk(list.__run);
  list.__follow ??= {
    away: false, top: list.scrollTop, height: list.scrollHeight, intent: null, at: 0, touch: null, gliding: null, placed: false,
    // A new answer starts under its question (`pinChatQuestion`): the row the list is pinned under, whether
    // the next words the person sends are to be one — or the words the conversation was opened with, sent
    // from the start page (`takeFirstAsk`) — the room kept under the words, and whether the person has moved
    // the list since.
    pin: null, pinNext: first && chatFollowMode === "question", room: 0, pinMoved: false,
    // The page's own glide to a pinned question (`standChatPinRoom`): where it goes, and when it began.
    pinGlide: null,
  };
  noteChatScroll(list, list.__follow);
  return list.__follow;
}

/* One move of the list, read as the extension reads its `scroll`: up is
 * leaving — unless the list only shrank under a reader who never asked to go
 * up, or it stands at its very foot — and down into the last 50px is coming
 * back, unless the person was on the way up or the move only kept pace with
 * rows that grew above. A list with no box (its page off screen) reads a top
 * of 0 that is no move of anyone's, and is not read. */
function noteChatScroll(list, state) {
  const top = list.scrollTop;
  if (top === state.top || list.clientHeight === 0) return;
  const height = list.scrollHeight;
  const intent = Date.now() - state.at < CHAT_FOLLOW.intent ? state.intent : null;
  // While the page glides the list up to a pinned question (`glideChatPin`)
  // its steps write `top` themselves, and a move none of them made — the
  // browser keeping the list inside a page that changed under it — is the
  // page's too. The reader's own hand ends the glide where it is.
  if (state.pinGlide) {
    if (intent === null) {
      state.top = top;
      state.height = height;
      return;
    }
    state.pinGlide = null;
  }
  // A move the page did not make (`standChatPinRoom` writes `top` itself): the
  // pinned place is the person's now, and no paint puts it back. Not so a list
  // that went up and stands at its very foot — nobody scrolls up to a foot:
  // the page shrank under it (its live line went, a row closed) and the
  // browser pulled it along, which the pin answers by standing again
  // (`standChatPinRoom`, from the list's `scroll`).
  if (!(top < state.top && height - top - list.clientHeight <= 1)) state.pinMoved = true;
  const gap = height - top - list.clientHeight - state.room;
  const grew = height - state.height;
  const kept = intent === null && grew > 0 && Math.abs(top - state.top - grew) <= 1;
  const up = top < state.top;
  state.top = top;
  state.height = height;
  state.intent = null;
  if (gap < CHAT_FOLLOW.slack) state.gliding = null;
  if (up) {
    if (grew < 0 && gap > 1 && intent !== "up") return;
    state.away = gap > 1 || intent === "up";
  } else if (gap < CHAT_FOLLOW.slack && intent !== "up" && !kept) {
    state.away = false;
  }
}

/* Whether the person has left the list's foot. */
function chatAway(list) {
  return chatFollowState(list).away;
}

/* Whether new words should carry the list to its foot — asked before they
 * are drawn, as the extension asks: never once the person has left, yes
 * within the last 50px, and yes while a send's glide is under way. A new turn
 * is no reason to take the scroll from a reader above (09-18: following on
 * every new turn dragged them to the foot at each poll). */
function chatFollows(list) {
  if (!list) return false;
  // A list not yet placed is placed at its first box (`standChatPlace`, from
  // its watch): until then it follows unless its reader's place says not, and
  // nothing is read off it — a read in the task that built the page laid it
  // out once more before its first frame (t-55369).
  if (list.__follow?.placed === false) return !list.__follow.away;
  const state = chatFollowState(list);
  // Pinned under a question, the list stays where the question put it — until
  // its reader has gone down to the words' foot, asked here too: a paint can
  // come before the `scroll` that tells of the move.
  if (state.pin && state.pinMoved) {
    standChatPinRoom(list);
    releaseChatPinAtFoot(list, state);
  }
  if (state.pin) return false;
  return !state.away && (chatFootGap(list) < CHAT_FOLLOW.slack || state.gliding !== null);
}

/* To the foot — gliding while a send's glide is young and motion is welcome,
 * at once otherwise. */
function carryToFoot(list) {
  // A list not yet placed goes to its foot when it is placed.
  if (list.__follow?.placed === false) return;
  const state = chatFollowState(list);
  // Pinned under a question the list is the question's: the page takes it to
  // no foot — a late frame, a diagram that landed — until the person does
  // (`returnToFoot`, which lets the pin go first).
  if (state.pin) return;
  const young = state.gliding !== null && Date.now() - state.gliding < CHAT_FOLLOW.glide;
  if (!young) state.gliding = null;
  if (young && !motionReduced()) list.scrollTo({ top: list.scrollHeight, behavior: "smooth" });
  else list.scrollTop = list.scrollHeight;
}

/* A send brings the person back: the list follows again and goes home,
 * gliding when it stood more than the slack away. */
function returnToFoot(list) {
  if (!list) return;
  const state = chatFollowState(list);
  state.away = false;
  // The foot is the words' foot: a pinned question's room goes first.
  dropChatPin(list);
  if (chatFootGap(list) >= CHAT_FOLLOW.slack) state.gliding = Date.now();
  carryToFoot(list);
  paintFootDoor(list);
}

/* ---- a new answer starts under its question (2026-11-10) -------------------
 *
 * The person's pick (window artifact p-1c1bbf75726ff227, decision 4): the words
 * they send go to the top of the list and the answer grows under them; the
 * list follows the words only once the person is at their foot. A list that
 * chased every new line to its foot made a long answer be read backwards —
 * NN/g's guideline for chat (2026-04): 「keep the scroll position at the top of
 * the new message; people read from the beginning」 — and the complaints with
 * the most 👍 on Claude Code's tracker are a scroll that moves by itself
 * (#3648, #826). The terminal's way — always at the foot — is one pick away in
 * the head's 「보기」 (`chatFollowMode`), kept in this window's storage where
 * 「결과만」 is kept.
 *
 * Pinned, the list keeps room under its words so the question can stand at
 * its top while the answer is still short (`--chat-pin-room`, written on the
 * list): the room is what the turn lacks of one screen, measured again by each
 * paint that moved the rows — never by a streamed frame — and gone when the
 * turn fills the screen. The foot's button and the follow read the words' own
 * foot (`chatFootGap`), not the room's. */
const CHAT_FOLLOW_MODE_KEY = "zerocode.chat.follow";
const CHAT_PIN_LEAD = 12;

/* The page's glide up to the words just sent, a frame at a time: the window's
 * own clock and curve (`--chat-pin-glide`, `--ease-standard`), read through
 * the engine's animation timing so the curve is the token's, not a copy of
 * it. Drawn here rather than by the engine's `scrollTo({behavior: "smooth"})`:
 * WebKit's glide went on after the page wrote another place, and a pin let go
 * mid-glide was dragged on to where the glide had been going. A glide ends
 * when its clock does, when the pin is let go, or at the reader's own hand
 * (`noteChatScroll`). */
function glideChatPin(list, state, to) {
  const root = getComputedStyle(document.documentElement);
  const duration = Number.parseFloat(root.getPropertyValue("--chat-pin-glide")) || 0;
  const easing = root.getPropertyValue("--ease-standard").trim() || "ease";
  // The list's own animation with no keyframes: a clock and a curve, changing nothing it draws.
  const clock = list.animate([], { duration, easing, fill: "forwards" });
  const glide = { from: list.scrollTop, to, clock, frame: 0, began: performance.now() };
  state.pinGlide = glide;
  const step = () => {
    if (state.pinGlide !== glide || !list.isConnected) {
      clock.cancel();
      return;
    }
    // A clock not started yet stands at the glide's start; one that never
    // runs (a page whose frames stopped) is not waited on past twice its time.
    const over = performance.now() - glide.began > 2 * duration + CHAT_FOLLOW.intent;
    const progress = over ? 1 : clock.effect.getComputedTiming().progress ?? (clock.playState === "finished" ? 1 : 0);
    list.scrollTop = glide.from + (glide.to - glide.from) * progress;
    state.top = list.scrollTop;
    state.height = list.scrollHeight;
    if (progress >= 1 || clock.playState === "finished") {
      state.pinGlide = null;
      clock.cancel();
      return;
    }
    glide.frame = requestAnimationFrame(step);
  };
  glide.frame = requestAnimationFrame(step);
}
let chatFollowMode = "question";
try {
  if (localStorage.getItem(CHAT_FOLLOW_MODE_KEY) === "foot") chatFollowMode = "foot";
} catch {}

function setChatFollowMode(mode) {
  chatFollowMode = mode === "foot" ? "foot" : "question";
  try {
    localStorage.setItem(CHAT_FOLLOW_MODE_KEY, chatFollowMode);
  } catch {}
  if (chatFollowMode === "question") return;
  // The terminal's way again: every list lets its pin go and stands as it stood.
  for (const list of document.querySelectorAll(".helper-turns")) dropChatPin(list);
}

/* The conversations the start page opened with the person's first words (a
 * pane's, by its terminal; a wire's run carries `pinFirst` itself): their
 * lists are born wishing to pin those words (`chatFollowState`), as a list
 * pins the words sent from its own composer. */
const chatFirstAsks = new Set();

function noteFirstAsk(term) {
  chatFirstAsks.add(term);
}

function takeFirstAsk(run) {
  if (!run) return false;
  if (run.pinFirst === true) {
    run.pinFirst = false;
    return true;
  }
  // A pane's own conversation, not a helper's page that shares its terminal.
  return !run.wire && run.helper?.id === PANE_LOG_ID && chatFirstAsks.delete(run.term);
}

/* A send: the list goes to its foot, where the words will stand — and, in the
 * question's way, the next words of the person that stand are pinned to its
 * top (`pinChatQuestion`, from the paint that stands them). */
function carryAfterSend(list) {
  if (!list) return;
  returnToFoot(list);
  if (chatFollowMode === "question") chatFollowState(list).pinNext = true;
}

/* The pin let go: the list follows its words' foot again, with no room under them. */
function dropChatPin(list) {
  const state = list?.__follow;
  if (!state) return;
  const glide = state.pinGlide;
  state.pin = null;
  state.pinGlide = null;
  if (glide) {
    cancelAnimationFrame(glide.frame);
    glide.clock.cancel();
  }
  state.pinNext = false;
  if (state.room !== 0) {
    state.room = 0;
    list.__space.style.removeProperty("--chat-pin-room");
  }
  // A glide the page began is let go where it stands: the list goes back to
  // its words' foot, where its reader stood before it — nobody moved it — and
  // follows from there.
  if (glide) {
    list.scrollTop = list.scrollHeight;
    state.top = list.scrollTop;
    state.height = list.scrollHeight;
  }
}

/* The room a pinned question needs under the words to stand at the list's top,
 * and — while the person has not moved the list — the list stood there again:
 * a turn that folds (its steps into one line) shortens the page under it. One
 * layout, asked by a paint that moved rows. */
function standChatPinRoom(list, { glide = false } = {}) {
  const state = list.__follow;
  const row = state?.pin;
  if (!row) return;
  if (!row.isConnected || row.parentElement !== list) {
    dropChatPin(list);
    return;
  }
  // A page behind another tab has no box to measure: its own watch asks again
  // when it has one (`keepToFoot`).
  if (list.clientHeight === 0) return;
  const at = row.getBoundingClientRect().top - list.getBoundingClientRect().top + list.scrollTop - CHAT_PIN_LEAD;
  // The page as tall as its words alone, without the room it keeps now.
  const words = list.scrollHeight - state.room;
  const room = Math.max(0, Math.ceil(at + list.clientHeight - words));
  if (room !== state.room) {
    state.room = room;
    if (room === 0) list.__space.style.removeProperty("--chat-pin-room");
    else list.__space.style.setProperty("--chat-pin-room", `${room}px`);
  }
  // The height the next move is read against (`noteChatScroll`), without
  // another layout: the words and the room just written.
  state.height = words + room;
  if (!state.pinMoved && Math.abs(list.scrollTop - at) > 1) {
    const to = Math.max(0, at);
    if (state.pinGlide) {
      // A glide under way goes on to where the words stand now.
      state.pinGlide.to = to;
    } else if (glide && !motionReduced()) {
      // The words just sent glide up to the top, as the person's approved
      // picture drew them (window artifact p-1c1bbf75726ff227): the eye
      // follows them there rather than losing them in a jump.
      glideChatPin(list, state, to);
    } else {
      list.scrollTop = to;
      state.top = list.scrollTop;
    }
  }
}

/* A reader who moved a pinned list down to the foot of its words, with no room
 * left under them, follows the words again as before the pin. Asked where the
 * room was just measured (`standChatPinRoom`): room the answer outgrew between
 * two paints is no reason to stay pinned. */
function releaseChatPinAtFoot(list, state) {
  if (!state.pin || !state.pinMoved || state.room !== 0 || state.away) return;
  if (chatFootGap(list) < CHAT_FOLLOW.slack) state.pin = null;
}

/* The foot's button, asked for once a frame by what grew the words under a
 * pinned list — a paint, a streamed frame: no `scroll` tells of words that
 * passed the list's foot while it stood still, and the frame's own layout
 * answers without one more in the task that wrote them. */
function askFootDoor(list) {
  if (list.__doorAsked) return;
  list.__doorAsked = requestAnimationFrame(() => {
    list.__doorAsked = 0;
    if (list.isConnected) paintFootDoor(list);
  });
}

/* A pin is its question's while that question is the person's newest. Words
 * that came by another road — typed on the pane's own line, a coordinator's
 * letter — are not this reader's question: the list lets the pin go before
 * they stand and follows its foot as it did before, or stays where its reader
 * is. Asked by a paint before it reads whether the list follows. */
function releaseOutrunChatPin(list, run) {
  const pin = list.__follow?.pin;
  if (!pin) return;
  const newest = run.helper.turns.findLast((turn) => turn.role === "user");
  if (newest && newest.seq > (pin.__turn?.seq ?? Infinity)) dropChatPin(list);
}

/* The person's words that just stood go to the list's top, and the answer has
 * the screen under them — gliding there when the list already stood where the
 * person saw it (`glide`, a paint after a send). Not under a reader who left
 * for the rows above. */
function pinChatQuestion(list, row, { glide = false } = {}) {
  const state = chatFollowState(list);
  // A list with no box yet keeps the wish: its first place stands the words (`standChatPlace`).
  if (state.placed === false || list.clientHeight === 0) return false;
  state.pinNext = false;
  if (state.away) return false;
  state.pin = row;
  state.pinMoved = false;
  state.gliding = null;
  standChatPinRoom(list, { glide });
  paintFootDoor(list);
  return state.pin === row;
}

/* Whether the list is not following its words — the reader left, or it
 * stands beyond the slack with no glide on the way (home, or up to a pinned
 * question): what the foot's button is shown for. */
function chatOffFoot(list) {
  const state = chatFollowState(list);
  const gap = chatFootGap(list);
  if (gap <= 2 && !state.pin) return false;
  return state.away || (state.gliding === null && state.pinGlide === null && gap >= CHAT_FOLLOW.slack);
}

/* The foot's button worn as the list stands: one class, and no write when
 * it already says so. A page that let its newest turns go to hold the ones
 * read from above (`cut`, t-82901) wears it wherever the list stands, named
 * for where it goes — back to the newest turns (`backToNewest`). */
function paintFootDoor(list) {
  const door = list.__door;
  if (!door) return;
  const cut = list.__run?.helper?.cut === true;
  door.classList.toggle("is-shown", cut || chatOffFoot(list));
  if (door.__cut === cut) return;
  door.__cut = cut;
  labelButton(door, cut ? t("worker.toNewest", "최근 기록으로") : t("worker.toFoot", "맨 아래로"));
}

/* The way back to the foot (t-6824): a round button centred on the reading
 * column just over the composer (t-81525 C6), shown while the list is not
 * following its words, that glides home and follows again. A mark alone, so
 * it says its name twice — tooltip and name (`labelButton`). */
function chatFootDoorNode(list) {
  const door = document.createElement("button");
  door.type = "button";
  door.className = "chat-foot-door";
  labelButton(door, t("worker.toFoot", "맨 아래로"));
  // Enter and Space, while it has focus, are its own — the window's key
  // sink (`rearmKeySink`) would otherwise take them for the terminal.
  door.dataset.keyboardOwner = "true";
  door.append(iconNode("arrow-down"));
  door.addEventListener("click", () => {
    // A page that let its newest turns go reads them again first.
    backToNewest(list.__run);
    returnToFoot(list);
    // Pressed from the keyboard, the button hides under the focus: the keys
    // go on to the list it brought home. A pointer's press leaves the focus
    // where it was (the composer, as often as not).
    if (document.activeElement === door) list.focus({ preventScroll: true });
  });
  list.__door = door;
  door.__cut = false;
  paintFootDoor(list);
  return door;
}

/* The way up (t-82901): a pill centred on the reading column at the head of
 * the list — its first child, above every row, so it covers none and is met
 * where the rows run out — standing only while something stands above the
 * first turn the page holds: 「이전 기록 더 보기」. A press reads it up and
 * stands it under the pill, over the rows, the row being read kept where it
 * stood (`readEarlierTurns`); a push up at the list's top asks the same
 * (`keepToFoot`). A page that holds its conversation's first turn has none.
 * Its words are its name; the tooltip says the push it answers too. */
function chatEarlierDoorNode(list) {
  const door = document.createElement("button");
  door.type = "button";
  door.className = "chat-earlier-door";
  // Enter and Space, while it has focus, are its own (`rearmKeySink`).
  door.dataset.keyboardOwner = "true";
  const words = document.createElement("span");
  words.className = "chat-earlier-words";
  door.append(iconNode("arrow-up"), words);
  door.addEventListener("click", () => void readEarlierTurns(list.__run));
  return door;
}

/* The way up's words: what it does, or — after a read that brought nothing
 * to see — what that read did, and that a press reads on (t-84136). */
function earlierSaidWords(said) {
  if (said === "failed") return t("worker.earlierFailed", "이전 기록을 읽지 못했습니다 — 다시 읽기");
  if (said === "skipped") return t("worker.earlierSkipped", "너무 긴 기록 한 줄을 건너뛰었습니다 — 이어서 보기");
  if (said === "empty") return t("worker.earlierEmpty", "그 구간엔 보여 줄 턴이 없었습니다 — 이어서 보기");
  return t("worker.earlierMore", "이전 기록 더 보기");
}

/* The way up worn as the page stands: stood at the list's head while
 * something stands above (`from` past the file's first line) and gone once
 * nothing does, saying so while its read is out — written only when it
 * moves. The keyboard it held goes to the list it stood in. */
function paintEarlierDoor(list) {
  const held = list.__run?.helper;
  let door = list.__earlier ?? null;
  if (!(held?.from > 0)) {
    if (!door) return;
    const focused = door.contains(document.activeElement);
    door.remove();
    list.__earlier = null;
    if (focused) list.focus({ preventScroll: true });
    return;
  }
  if (!door) {
    door = chatEarlierDoorNode(list);
    list.prepend(door);
    list.__earlier = door;
  }
  const reading = held.reaching === true;
  writeAttribute(door, "aria-busy", reading ? "true" : "false");
  const said = reading ? null : held.earlierSaid ?? null;
  writeTextContent(door.querySelector(".chat-earlier-words"), reading
    ? t("worker.earlierReading", "이전 기록을 읽는 중…")
    : earlierSaidWords(said));
  // What a read did is a sentence a narrow pill may cut: its tip says it whole.
  writeAttribute(door, "data-tip", said
    ? earlierSaidWords(said)
    : t("worker.earlierMoreTip", "누르거나 맨 위에서 더 올리면 그 앞의 턴을 이어서 읽습니다"));
}

/* Where the list stands the first time it has a box: on the row its reader
 * was reading when the page last left the host (`keepChatPlace`), as far
 * under the list's top as it stood — or, never left or that row gone, at
 * its foot, or at its top when a finished helper's report stands there
 * (`syncHelperReport`). A list with no box yet is placed by its watch
 * (`keepToFoot`) when it gets one. */
function standChatPlace(list) {
  if (list.clientHeight === 0) return;
  const state = chatFollowState(list);
  state.placed = true;
  const place = list.__run?.chatPlace ?? null;
  const row = place === null ? null : list.querySelector(`:scope > [data-turn="${place.turn}"]`);
  if (row) {
    state.away = true;
    list.scrollTop += row.getBoundingClientRect().top - list.getBoundingClientRect().top - place.offset;
  } else if (list.__report) {
    list.scrollTop = 0;
    state.away = chatFootGap(list) >= CHAT_FOLLOW.slack;
  } else {
    state.away = false;
    list.scrollTop = list.scrollHeight;
    // The words this conversation was opened with stood before the list had a
    // box to pin them in (`pinChatQuestion` kept the wish): they stand at its
    // top now, the answer under them.
    const asked = state.pinNext ? [...list.querySelectorAll(":scope > .helper-turn.is-user")].at(-1) : null;
    if (asked) pinChatQuestion(list, asked);
  }
  paintFootDoor(list);
}

/* The row a reader who left the foot is reading — the first under the list's
 * top, a person's long words too now that they no longer stick there
 * (t-81786 r1 P3-6) — and how far under the top it stands; null while the list
 * follows its foot. */
function chatReading(list) {
  if (!chatAway(list)) return null;
  const top = list.getBoundingClientRect().top;
  for (const row of list.querySelectorAll(":scope > [data-turn]")) {
    const box = row.getBoundingClientRect();
    if (box.bottom > top) return { row, offset: box.top - top };
  }
  return null;
}

/* The reader's place, kept on the run as its page leaves the host: nothing
 * while the list follows its foot, else the row read (`chatReading`). A list
 * with no box keeps the place it had. */
function keepChatPlace(list) {
  const run = list?.__run;
  if (!run || list.clientHeight === 0) return;
  const reading = chatReading(list);
  run.chatPlace = reading ? { turn: reading.row.dataset.turn, offset: reading.offset } : null;
}

/* The reader's place in `list` as a place among `run`'s own turns — for a page
 * that continues the same conversation from other turns (a pane's transcript
 * view handed to its wire, t-54304): the row read, found among `run`'s turns
 * by what it is (its call's id, or its voice, words and time), and how far
 * under the top it stood. Null when the list follows its foot or the turn is
 * not there. */
function chatPlaceAcross(list, run) {
  if (!list || list.clientHeight === 0) return null;
  const reading = chatReading(list);
  const read = reading?.row.__turn;
  if (!read) return null;
  const same = run.helper.turns.find((turn) => turn.role === read.role && (turn.tool?.call_id || read.tool?.call_id
    ? turn.tool?.call_id === read.tool?.call_id
    : turn.text === read.text && turn.at === read.at));
  return same ? { turn: String(same.seq), offset: reading.offset } : null;
}

/* ---- a conversation looked away from is kept aside (t-54304, t-55369) -------
 *
 * A leaf draws one conversation at a time, and coming back to one built every
 * row of it again (79 ms for 400 turns, 360 ms at a 4x CPU). So the one left
 * LAST stays in the document: its own host keeps the leaf's cell, out of the
 * flow under the page in front (`.worker-view.is-behind`, shell.css), drawn
 * nothing, under no pointer, hidden from assistive technology, passed over by
 * the focus (`passFocusBehind`). Coming back takes that host as the leaf's
 * view again: nothing is styled or laid out, and the list stands where its
 * reader left it (7 ms). Out of the document it would lose its computed style
 * (37 ms); `content-visibility: hidden` lets the layout go on WebKit, and
 * `inert` or `visibility: hidden` style every element again.
 *
 * A page standing rendered weighs 11 MB for 400 turns, 2.9 MB out of the
 * document, so the keeping has tiers, and these are its only numbers:
 *  - `pages`: a leaf keeps this many conversations aside, the oldest goes.
 *  - `behind`: of the pages behind a leaf's front (`standStageSurface`) or a
 *    pane's screen (`placePaneChat`), this many stand rendered: the ones left
 *    last. A page set aside waits out of the document, the reader's place on
 *    its run (`keepChatPlace`); a view or a pane's conversation hides.
 *  - `leaves`: so many leaves and panes keep pages behind — those that set one
 *    behind last (`sweepBehind`): at most `leaves × behind` in the window.
 *  - `ttlMs`: a page kept longer goes, and a closed tab's goes at once
 *    (`releaseWorkerPage`).
 * When memory must be given back, `sweepParkedPages(host, now, { tight: true })`
 * takes every page behind out of the document. A kept page's watchers stay
 * with it: out of the document they find its list disconnected and wait
 * (`judgeShelf`, `imageWatch`, the rail's frame), and code blocks go back in
 * line for their colours when it returns (`colourCodeAgainIn`). What lives
 * only while a page is looked at goes as with the page: a helper's stop and
 * the answer still out for it (`leaveHelperPageStop`). */
const CHAT_PARK = Object.freeze({ pages: 2, behind: 1, leaves: 2, ttlMs: 600_000 });

/* The host the leaf draws `coming`'s page on: the page standing on `host` is
 * set aside, and `coming`'s own, kept when it left, comes back on its own host
 * — `host` itself when nothing changes hands. A host that is not a leaf's view
 * (a pane's own conversation, `paneChats`) holds one page and is its own. The
 * leaf's kept pages ride its view (`__parked`), and so does the window's
 * `#worker-view`. */
function frontChatHost(host, coming) {
  const group = groups.get(coming.pane);
  if (!group || group.workerView !== host) return host;
  const page = host.__helperPage;
  if (page?.id === coming.id) return host;
  const leaving = page && tabs.some((one) => one.id === page.id) ? page : null;
  const kept = host.__parked?.get(coming.id) ?? null;
  if (!leaving && !kept) return host;
  const parked = (host.__parked ??= new Map());
  if (kept) {
    parked.delete(coming.id);
    clearTimeout(kept.timer);
  }
  const front = kept?.host ?? freshWorkerHost();
  if (leaving) {
    keepChatPlace(leaving.turns);
    leaveHelperPageStop(host);
    const aside = {
      page: leaving,
      host,
      pane: coming.pane,
      at: Date.now(),
      behind: true,
      timer: setTimeout(() => sweepParkedPages(groups.get(coming.pane)?.workerView), CHAT_PARK.ttlMs),
    };
    parked.set(leaving.id, aside);
    standBehind(host, true, { unit: `leaf:${coming.pane}`, demote: () => takeOutOfDocument(aside) });
  } else {
    // What stood here is not kept — a run's page, a closed conversation's, or
    // nothing: its host goes with it.
    if (page) forgetChatList(page.turns);
    host.__dockWatch?.disconnect();
    dropWorkerScreen(coming.pane);
    leaveWorkerHost(host);
  }
  // A new host takes the place of the page it covers, so the leaf's front
  // comes first in it.
  if (!front.isConnected) {
    if (leaving) host.before(front);
    else group.el.appendChild(front);
  }
  standBehind(front, false);
  front.__parked = parked;
  host.__parked = null;
  if (host.id) {
    front.id = host.id;
    host.removeAttribute("id");
  }
  front.hidden = false;
  group.workerView = front;
  // A page that waited out of the document lost its offset and its fences'
  // places in the colouring's line with it: it stands again on the row its
  // reader left (the place `keepChatPlace` wrote), its dock is watched again
  // and its fences go back in line. A page from behind the front kept all of it.
  if (kept && !kept.behind) {
    const list = kept.page.turns;
    if (list.__follow) list.__follow.placed = false;
    standChatPlace(list);
    if (kept.page.dock) front.__dockWatch = watchChatDock(front, kept.page.dock);
    colourCodeAgainIn(front);
  }
  sweepParkedPages(front);
  return front;
}

/* A leaf's new view: the window's worker surface, built bare (`buildWorkerView`
 * names it `#worker-view`, which only the leaf's view in front answers to). */
function freshWorkerHost() {
  const host = DOC_VIEWS.worker.build();
  host.removeAttribute("id");
  host.hidden = false;
  DOC_VIEWS.worker.wire(host);
  applyLocale(host);
  return host;
}

/* A host that stops being a bare leaf view — set behind the front, or gone —
 * while it is the one every other leaf's view is cloned from (`docTemplates`):
 * a bare one takes that place, or a new leaf would open on a copy of a page
 * standing hidden. */
function retireWorkerTemplate(host) {
  if (docTemplates.get("worker") === host) docTemplates.set("worker", DOC_VIEWS.worker.build());
}

/* A host the leaf will not show again leaves the document. */
function leaveWorkerHost(host) {
  retireWorkerTemplate(host);
  host.remove();
}

/* Every page standing behind the front in the window, by its host — a
 * conversation set aside in its leaf, a leaf's view while the leaf shows
 * another tab (`standStageSurface`), a pane's conversation while the pane
 * shows its screen (`placePaneChat`): where it stands (`unit`, its leaf or its
 * pane — each one of the window's `CHAT_PARK.leaves`), since when, and how it
 * leaves when the window keeps no more of them (`demote`: out of the document
 * for a page set aside, hidden for a view or a pane's conversation, as they
 * were before t-55369). */
const chatBehind = new Map();

/* A page set behind the front, or brought back: one class (shell.css draws it
 * nothing and lets no pointer reach it), the one attribute that hides it from
 * assistive technology, and its line in the window's book. The focus it held
 * goes with it. */
function standBehind(host, behind, { unit = null, demote = null } = {}) {
  if (behind && host.contains(document.activeElement)) document.activeElement.blur();
  if (behind) retireWorkerTemplate(host);
  host.classList.toggle("is-behind", behind);
  if (behind) {
    host.setAttribute("aria-hidden", "true");
    chatBehind.set(host, { unit, at: Date.now(), demote });
  } else {
    host.removeAttribute("aria-hidden");
    chatBehind.delete(host);
  }
}

/* The pages behind the front the window keeps standing: in each leaf or pane
 * the last `CHAT_PARK.behind`, and of the leaves and panes the
 * `CHAT_PARK.leaves` that set one behind last — none when the window must give
 * memory back (`tight`). The others go as `demote` says. */
function sweepBehind({ tight = false } = {}) {
  const units = new Map();
  for (const [host, one] of chatBehind) {
    if (!host.isConnected) {
      chatBehind.delete(host);
      continue;
    }
    units.set(one.unit, [...(units.get(one.unit) ?? []), one]);
  }
  const standing = [];
  for (const held of units.values()) {
    held.sort((a, b) => b.at - a.at);
    for (const one of held.slice(CHAT_PARK.behind)) one.demote();
    standing.push(held.slice(0, CHAT_PARK.behind));
  }
  standing.sort((a, b) => b[0].at - a[0].at);
  for (const held of standing.slice(tight ? 0 : CHAT_PARK.leaves)) for (const one of held) one.demote();
}

/* What the stage does with a surface: shows it, or hides the one no leaf
 * shows — except a leaf's view holding a conversation, which stands behind
 * what its leaf shows instead (t-55369): a conversation tab left for a
 * terminal tab comes back as from another conversation, nothing styled or
 * laid out again. A view off the stage's leaves, or past what the window
 * keeps (`sweepBehind`), hides. */
function standStageSurface(host, shown) {
  if (shown) {
    if (host.classList.contains("is-behind")) standBehind(host, false);
    host.hidden = false;
    return;
  }
  if (host.hidden || host.classList.contains("is-behind")) return;
  const leaf = host.__helperPage && host.isConnected
    ? [...groups.entries()].find(([, group]) => group.workerView === host)?.[0]
    : undefined;
  if (leaf === undefined) {
    host.hidden = true;
    return;
  }
  standBehind(host, true, {
    unit: `leaf:${leaf}`,
    demote: () => {
      standBehind(host, false);
      host.hidden = true;
    },
  });
  sweepBehind();
}

/* A page behind the front leaves the document: its host goes with every node
 * of the page in it, to wait as the first cut kept pages — its dock no longer
 * watched until it comes back. */
function takeOutOfDocument(kept) {
  if (!kept.behind) return;
  kept.behind = false;
  chatBehind.delete(kept.host);
  kept.host.__dockWatch?.disconnect();
  kept.host.__dockWatch = null;
  kept.host.remove();
}

/* Let a kept page go: its host, its watchers and its timer. */
function dropParkedPage(host, id) {
  const kept = host?.__parked?.get(id);
  if (!kept) return;
  host.__parked.delete(id);
  clearTimeout(kept.timer);
  forgetChatList(kept.page.turns);
  takeOutOfDocument(kept);
}

/* The kept pages whose time ran out, whose tab is gone, or whose tab now
 * stands in another leaf, and past the leaf's last `CHAT_PARK.pages`; then
 * every page behind the front in the window as `sweepBehind` keeps them.
 * `tight`, when the window must give memory back, keeps none standing behind:
 * a page set aside goes out of the document, a view or a pane's conversation
 * hides. */
function sweepParkedPages(host, now = Date.now(), { tight = false } = {}) {
  const parked = host?.__parked;
  if (parked) {
    for (const [id, kept] of parked) {
      const tab = tabs.find((one) => one.id === id);
      if (!tab || tab.pane !== kept.pane || now - kept.at >= CHAT_PARK.ttlMs) dropParkedPage(host, id);
    }
    const last = [...parked.values()].sort((a, b) => b.at - a.at);
    for (const kept of last.slice(CHAT_PARK.pages)) dropParkedPage(host, kept.page.id);
  }
  sweepBehind({ tight });
}

/* The keyboard's focus never stays on a page behind the front: a Tab that
 * reaches it goes on to the next control past it (a Shift+Tab, to the one
 * before it), and a `focus()` asked there from nowhere is let go. Ready
 * controls are the dialogs' own (`MODAL_TAB_STOP`, `modalFocusReady`), which
 * pass over every page behind — each is hidden from assistive technology. */
function passFocusBehind(event) {
  const target = event.target instanceof Element ? event.target : null;
  const behind = target?.closest(".worker-view.is-behind") ?? null;
  if (!behind) return;
  const from = event.relatedTarget instanceof Element && !behind.contains(event.relatedTarget) ? event.relatedTarget : null;
  if (from === null) {
    target.blur();
    return;
  }
  const forward = (from.compareDocumentPosition(behind) & Node.DOCUMENT_POSITION_FOLLOWING) !== 0;
  const side = forward ? Node.DOCUMENT_POSITION_FOLLOWING : Node.DOCUMENT_POSITION_PRECEDING;
  const stops = [...document.querySelectorAll(MODAL_TAB_STOP)].filter((node) =>
    node.tabIndex >= 0 && !node.contains(behind) && (behind.compareDocumentPosition(node) & side) !== 0 && !behind.contains(node));
  const next = (forward ? stops : stops.reverse()).find(modalFocusReady) ?? null;
  if (next) next.focus();
  else target.blur();
}

/* A conversation's surface takes that guard when it is built — a leaf's view
 * through the views' own wiring (`DOC_VIEWS`), a pane's conversation where it
 * is made (`placePaneChat`): on the surface, since the document's `focusin` is
 * the tooltip's one delegated listener. */
function wireWorkerView(host) {
  host.addEventListener("focusin", passFocusBehind);
}

/* The conversation list of the page `node` stands on, or null. */
function pageTurnsOf(node) {
  for (let at = node; at; at = at.parentElement) if (at.__helperPage) return at.__helperPage.turns;
  return null;
}

/* Whether a box between `target` and the list can still scroll that way —
 * then the wheel or the touch is that box's, not the list's. */
function innerScrolls(list, target, up) {
  for (let box = target instanceof Element ? target : null; box && box !== list; box = box.parentElement) {
    if (box.scrollHeight <= box.clientHeight + 1) continue;
    const overflow = getComputedStyle(box).overflowY;
    if (overflow !== "auto" && overflow !== "scroll") continue;
    if (up ? box.scrollTop > 0 : box.scrollTop + box.clientHeight < box.scrollHeight - 1) return true;
  }
  return false;
}

/* The person's hand on the list: a wheel, a touch or a key says which way
 * they mean to go, and the scroll says where the list went. The listeners
 * live on the list and go with it. */
function keepToFoot(list) {
  const state = chatFollowState(list);
  const leave = () => {
    // A push up at the top reads what stands above (t-82901): once a read,
    // whatever the push's repeat — never on a scroll alone.
    if (list.scrollTop < CHAT_FOLLOW.slack) void readEarlierTurns(list.__run);
    if (list.scrollTop <= 0) return;
    state.away = true;
    state.intent = "up";
    state.at = Date.now();
  };
  const toward = () => {
    state.intent = "down";
    state.at = Date.now();
    if (chatFootGap(list) < CHAT_FOLLOW.slack) {
      state.away = false;
      // A push down at the foot of a page that let its newest turns go goes
      // back to them, as its foot's button does.
      if (backToNewest(list.__run)) returnToFoot(list);
    }
  };
  const go = (up, target) => {
    if (innerScrolls(list, target, up)) return;
    if (up) leave();
    else toward();
  };
  list.addEventListener("wheel", (event) => {
    if (event.ctrlKey || event.shiftKey || Math.abs(event.deltaY) <= Math.abs(event.deltaX)) return;
    go(event.deltaY < 0, event.target);
  }, { passive: true });
  list.addEventListener("touchstart", (event) => {
    state.touch = event.touches[0]?.clientY ?? null;
  }, { passive: true });
  list.addEventListener("touchmove", (event) => {
    const y = event.touches[0]?.clientY;
    if (y === undefined || state.touch === null || y === state.touch) return;
    const up = y > state.touch;
    state.touch = y;
    go(up, event.target);
  }, { passive: true });
  list.addEventListener("keydown", (event) => {
    if (event.defaultPrevented) return;
    if (event.key === " ") {
      if (event.target instanceof Element && event.target.closest(CHAT_FOLLOW_SPACE)) return;
      if (event.shiftKey) leave();
      else toward();
    } else if (CHAT_FOLLOW_KEYS.up.has(event.key)) leave();
    else if (CHAT_FOLLOW_KEYS.down.has(event.key)) toward();
  });
  // A row's body is built the first time it opens. `toggle` does not bubble,
  // so one capturing listener on the list stands for the one each row of a page
  // of hundreds would carry; a row names the painter it wants (`__paint`).
  list.addEventListener("toggle", (event) => {
    const row = event.target;
    if (row.open && row.__paint && list.__run) row.__paint(row, list.__run);
  }, true);
  // The doors in shell steps' first lines (t-22100), every one of them by these
  // two: a press, or Enter or Space on one the keyboard reached, opens its file
  // — and is no press on the row whose line it stands in.
  const outDoor = (event) => (event.target instanceof Element ? event.target.closest(".helper-out-path") : null);
  list.addEventListener("click", (event) => {
    const door = outDoor(event);
    if (!door) return;
    event.preventDefault();
    openStepOutDoor(list, door);
  });
  list.addEventListener("keydown", (event) => {
    if (event.key !== "Enter" && event.key !== " ") return;
    const door = outDoor(event);
    if (!door) return;
    event.preventDefault();
    openStepOutDoor(list, door);
  });
  list.addEventListener("scroll", () => {
    noteChatScroll(list, state);
    // Pinned, the room under the words is measured where the list stands now:
    // a page that shrank under the pin has its question back at its top before
    // the frame is drawn, room the answer outgrew between two paints is not
    // left to scroll into, and a reader who came down to the words' foot
    // follows them again.
    if (state.pin) {
      standChatPinRoom(list);
      releaseChatPinAtFoot(list, state);
    }
    paintFootDoor(list);
  }, { passive: true });
  // A diagram that lands after its row was drawn (t-58437) changes the row's
  // height in the frame it lands in, before that frame is painted, and its
  // block says by how much (`grew`, from what the block's own observer read):
  // a list that follows its foot keeps to it, and one its reader left moves by
  // what a diagram above the view grew, so what they read stays put — the
  // shelf's rule (`dressWaiting`).
  list.addEventListener("mmd-landed", (event) => {
    if (!state.away) carryToFoot(list);
    else if (event.target.getBoundingClientRect().bottom - event.grew <= list.getBoundingClientRect().top) list.scrollTop += event.grew;
  });
  // The list's own box: the first one places it (`standChatPlace`), and a
  // list that follows its foot keeps to it when the box changes size — a
  // shorter window, a notice standing over it. Its border box: the room kept
  // under the words for the dock is padding the dock's own watch writes and
  // answers for (`chatDockNode`), and a content box would be asked again in
  // the same frame — WebKit's "ResizeObserver loop" error.
  if (typeof ResizeObserver === "function") {
    list.__footWatch = new ResizeObserver(() => {
      if (list.clientHeight === 0) return;
      if (!state.placed) standChatPlace(list);
      else if (state.pin) standChatPinRoom(list);
      else if (!state.away) carryToFoot(list);
      paintFootDoor(list);
      // The rail beside it changed its height with it (t-22100).
      askTurnRail(list);
    });
    list.__footWatch.observe(list, { box: "border-box" });
  }
}

/* ---- a helper at work (t-6323 A6) ------------------------------------------
 *
 * The extension's live helper rows (2.1.280 `E85`, fed by the session's
 * `task_started` / `task_progress` frames): one row per local agent while it
 * runs — its description, and after a colon its own summary or its latest
 * step (`DU0`); then its tokens and tools once it has spent any (`FU0`) and
 * its time (`MU0`) — `12.3k tokens · 5 tools · 1m 3s`, redrawn each second.
 * Past four rows the first three stand and one more sums the rest (`sD1`,
 * `jU0`). The extension stands them under the fold that holds the Agent call
 * (its Focus view); this list stands them at its foot, over the status line,
 * which is where that fold is while the turn is out, and in either view — a
 * list that leaves a helper's own rows out, as this one does, would show
 * nothing while it works. A wire's rows are its session's frames
 * (`wire_log.tasks`); a pane's are its helper rows (`paneSubagents`), which
 * know a name and a tool count and no clock. The number of rows is the
 * panel's own, held to its snapshot. */
const CHAT_AGENT_ROWS = 3;

/* The helpers at work on `run`'s page, as one shape: `{ key, description,
 * said, tokens, tools, startedMs }` — `said` the summary or latest step,
 * `startedMs` null where nothing says when it began. */
function helperTasksOf(run) {
  if (run.wire) {
    return (run.wireLog?.tasks ?? []).map((task) => ({
      key: task.task,
      description: task.description,
      said: task.summary ?? task.step ?? null,
      tokens: task.tokens ?? 0,
      tools: task.tools ?? 0,
      startedMs: task.started_ms ?? null,
    }));
  }
  if (run.helper?.id !== PANE_LOG_ID) return [];
  return (paneSubagents.get(run.term) ?? [])
    .filter((row) => row.state === "running")
    .map((row) => ({ key: row.id, description: row.name, said: null, tokens: 0, tools: row.tool_calls ?? 0, startedMs: null }));
}

/* `DU0`: the description, or the description and what it last said. */
function helperTaskLabel(task) {
  return task.said === null || task.said === task.description ? task.description : `${task.description}: ${task.said}`;
}

/* `FU0`: the tokens and tools spent, once there are tokens. A row with no
 * clock (a pane's helper, which has no tokens to wait for) says its tools
 * alone. */
function helperSpent(tokens, tools, clocked) {
  const uses = toolUsesWords(tools);
  if (tokens > 0) return [t("worker.agentTokens", "{{count}} 토큰", { count: formatTokens(tokens) }), uses];
  return clocked ? [] : [uses];
}

/* `MU0`: what it spent, then its time. */
function helperTaskMeta(task, now) {
  const clocked = task.startedMs !== null;
  return [...helperSpent(task.tokens, task.tools, clocked), clocked ? elapsedWords(now - task.startedMs) : ""]
    .filter(Boolean).join(" · ");
}

/* `jU0`: the rows past the first three, summed — their tokens and tools once
 * there are tokens, and their time together. */
function helperOverflowMeta(tasks, now) {
  const tokens = tasks.reduce((sum, task) => sum + task.tokens, 0);
  const tools = tasks.reduce((sum, task) => sum + task.tools, 0);
  const clocked = tasks.filter((task) => task.startedMs !== null);
  const time = clocked.length > 0
    ? t("worker.agentsCombined", "합계 {{time}}", { time: elapsedWords(clocked.reduce((sum, task) => sum + now - task.startedMs, 0)) })
    : "";
  return [...helperSpent(tokens, tools, clocked.length > 0), time].filter(Boolean).join(" · ");
}

/* One row: the live dot, the label, the meta — written only where the words
 * changed, so a poll that brings nothing new touches nothing. */
function paintHelperTaskRow(row, label, meta) {
  if (row.childElementCount === 0) {
    row.className = "helper-agent";
    const dot = document.createElement("span");
    dot.className = "helper-agent-dot";
    dot.setAttribute("aria-hidden", "true");
    const said = document.createElement("span");
    said.className = "helper-agent-label";
    const measure = document.createElement("span");
    measure.className = "helper-agent-meta";
    row.append(dot, said, measure);
  }
  writeTextContent(row.children[1], label);
  writeTextContent(row.children[2], meta);
}

/* The rows at the list's foot, kept in step with the helpers at work. The
 * block stands only while one does. */
function syncHelperTasks(list, run, now = Date.now()) {
  const tasks = helperTasksOf(run);
  let block = list.querySelector(":scope > .helper-agents");
  if (tasks.length === 0) {
    block?.remove();
    return;
  }
  if (!block) {
    block = document.createElement("div");
    block.className = "helper-agents";
    list.insertBefore(block, list.querySelector(":scope > .helper-status"));
  }
  const shown = tasks.length <= CHAT_AGENT_ROWS + 1 ? tasks : tasks.slice(0, CHAT_AGENT_ROWS);
  const rest = tasks.slice(shown.length);
  const rows = shown.map((task) => [task.key, helperTaskLabel(task), helperTaskMeta(task, now)]);
  if (rest.length > 0) {
    rows.push(["+", t("worker.agentsMore", "+{{count}}개 더", { count: rest.length, s: rest.length === 1 ? "" : "s" }),
      helperOverflowMeta(rest, now)]);
  }
  const keep = new Set(rows.map(([key]) => key));
  for (const row of [...block.children]) if (!keep.has(row.dataset.task)) row.remove();
  rows.forEach(([key, label, meta], at) => {
    let row = block.children[at];
    if (row?.dataset.task !== key) {
      row = [...block.children].find((one) => one.dataset.task === key) ?? document.createElement("div");
      row.dataset.task = key;
      block.insertBefore(row, block.children[at] ?? null);
    }
    paintHelperTaskRow(row, label, meta);
  });
}

/* ---- the todo list (t-6323 A7) ---------------------------------------------
 *
 * The extension draws a todo tool's call as its list (2.1.280 `qD1` / `PG0`):
 * the head says 「Update Todos」 and nothing beside it, and under it each
 * item's content beside a box — ticked when done, `✽` while under way, empty
 * while it waits — a done item faded and struck through. Only the content:
 * no count, no numbering, never the `activeForm`, and no result line (the
 * list says what the result would). Every call is its own row with the whole
 * list as that call left it; nothing is updated in place — the session's
 * newest list (`todos`) is kept by the extension but drawn nowhere else; on
 * the folded page it is the state line over the composer that says it
 * (`paintChatStack`). Which tool is the todo tool is the catalog's fact (`todo_tool`):
 * a CLI that names none keeps its generic row, and so does a call whose
 * input is not a list, as the extension's falls back to its generic body. */
function todosOf(turn, agent) {
  const name = agentVoice(agent).todo_tool;
  if (!name || turn.tool?.name !== name) return null;
  let input;
  try {
    input = JSON.parse(turn.tool.input);
  } catch {
    return null;
  }
  return Array.isArray(input?.todos) ? input.todos.filter((todo) => typeof todo?.content === "string") : null;
}

/* The list itself — a disabled checkbox per item, so the state is read out as
 * the box's own (checked, mixed, unchecked) rather than as a glyph. */
function todoListNode(todos) {
  const list = document.createElement("ul");
  list.className = "helper-todos";
  for (const todo of todos) {
    const item = document.createElement("li");
    item.className = todo.status === "completed" ? "helper-todo is-completed" : "helper-todo";
    const box = document.createElement("input");
    box.type = "checkbox";
    box.className = "helper-todo-box";
    box.disabled = true;
    box.checked = todo.status === "completed";
    box.indeterminate = todo.status === "in_progress";
    const content = document.createElement("div");
    content.className = "helper-todo-content";
    content.textContent = todo.content;
    item.append(box, content);
    list.appendChild(item);
  }
  return list;
}

/* A todo call's row knows its list, once — its input never changes after the
 * call stood; the list stands in the step's body when the row opens
 * (`dressStepBody`), an emptied list is a head alone. True when the row is a
 * todo row, so the generic body stays away. */
function dressTodoRow(row, turn, run) {
  if (row.__todos !== undefined) return row.__todos !== null;
  row.__todos = todosOf(turn, run.agent);
  if (row.__todos === null) return false;
  row.classList.add("is-todo");
  return true;
}

/* ---- images (t-6323 A8) ------------------------------------------------------
 *
 * The extension draws an image a message carries as a pill (2.1.280 `LN` →
 * `pp`): a 12px thumbnail, its name (`image.<kind>`) and, once it has loaded,
 * its size (`W×H`) — the person's above their words, a tool's with what it
 * handed back — and a press (or Enter/Space) opens it whole over the page
 * (`previewOverlay`): a dimmed ground, the image within 90% of the window, a
 * close button that takes the focus, Esc or a press on the ground to leave,
 * the focus back where it was. The extension loads every image with its
 * message; this page asks for a picture only when its pill is in view — the
 * payload stays where the reader set it aside (`pane_image` for a pane's
 * transcript or its helper's, `wire_image` for what a wire session keeps),
 * because a long session carries dozens and each is half a megabyte. The
 * watcher is the list's own (`root: list`), so a pill up the transcript or on
 * a page behind another tab is never fetched, and the watcher and every pill
 * it holds go with the list. */

/* Where `image` is fetched from: the wire session's own keeping, or the
 * transcript the page reads — the pane's, or its helper's. */
function imagePlaceOf(run, image) {
  const id = run.helper?.id;
  if (id === WIRE_LOG_ID) return ["wire_image", { id: run.wire, at: image.at }];
  return ["pane_image", { term: run.term, helper: id === PANE_LOG_ID ? null : id, at: image.at }];
}

/* The pill's name, as the extension names an image block: `image.` and the
 * kind its media type says (`image.png`, `image.jpeg`), `image.image` when it
 * says none. */
function imageName(image) {
  return `image.${image.media_type.split("/")[1] || "image"}`;
}

/* A row of pills for `images`, each empty until it is in view. */
function imagePillsNode(run, images) {
  const pills = document.createElement("div");
  pills.className = "helper-images";
  for (const image of images) {
    const pill = document.createElement("button");
    pill.type = "button";
    pill.className = "helper-image";
    const thumb = document.createElement("img");
    thumb.className = "helper-image-thumb";
    thumb.alt = "";
    const name = document.createElement("span");
    name.className = "helper-image-name";
    name.textContent = imageName(image);
    const size = document.createElement("span");
    size.className = "helper-image-size";
    pill.append(thumb, name, size);
    labelButton(pill, t("worker.imageOpen", "{{name}} 크게 보기", { name: name.textContent }));
    pill.addEventListener("click", (event) => {
      event.stopPropagation();
      void openImagePreview(pill);
    });
    pill.__image = image;
    pill.__run = run;
    pills.appendChild(pill);
  }
  return pills;
}

/* The pills in `node` that the list does not watch yet start being watched —
 * once the row stands in the list, since a row is built before it is put in
 * its place. */
function watchImagePills(list, node) {
  for (const pill of node.querySelectorAll(".helper-image")) {
    if (pill.__watched) continue;
    pill.__watched = true;
    imageWatch(list).observe(pill);
  }
}

/* The picture as a data URL, asked for once per pill. */
function imageSourceOf(pill) {
  pill.__source ??= (async () => {
    const [command, args] = imagePlaceOf(pill.__run, pill.__image);
    const payload = await invoke(command, args);
    if (typeof payload !== "string" || payload === "") throw new Error(t("worker.imageGone", "이 그림을 읽을 수 없습니다"));
    return `data:${pill.__image.media_type};base64,${payload}`;
  })();
  return pill.__source;
}

/* A pill that came into view takes its thumbnail, and its size once the
 * picture has loaded; one whose payload cannot be read keeps its name. */
async function fillImagePill(pill) {
  let source;
  try {
    source = await imageSourceOf(pill);
  } catch {
    pill.classList.add("is-missing");
    return;
  }
  const thumb = pill.querySelector(".helper-image-thumb");
  thumb.addEventListener("load", () => {
    writeTextContent(pill.querySelector(".helper-image-size"), `${thumb.naturalWidth}×${thumb.naturalHeight}`);
  }, { once: true });
  thumb.src = source;
}

/* The list's watcher: a pill is filled the first time it is in the list's
 * view, and then forgotten. */
function imageWatch(list) {
  list.__imageWatch ??= new IntersectionObserver((entries, watch) => {
    for (const entry of entries) {
      if (!entry.isIntersecting) continue;
      watch.unobserve(entry.target);
      void fillImagePill(entry.target);
    }
  }, { root: list });
  return list.__imageWatch;
}

/* The picture whole, over the page. Esc is caught before anything else hears
 * it — it closes the picture and never interrupts the turn (A3's Esc). */
async function openImagePreview(pill) {
  let source;
  try {
    source = await imageSourceOf(pill);
  } catch (error) {
    showError(error);
    return;
  }
  const back = document.activeElement;
  const ground = document.createElement("div");
  ground.className = "chat-image-preview";
  const frame = document.createElement("div");
  frame.className = "chat-image-preview-frame";
  frame.setAttribute("role", "dialog");
  frame.setAttribute("aria-modal", "true");
  frame.setAttribute("aria-label", imageName(pill.__image));
  const picture = document.createElement("img");
  picture.className = "chat-image-preview-image";
  picture.alt = imageName(pill.__image);
  picture.src = source;
  const close = document.createElement("button");
  close.type = "button";
  close.className = "chat-image-preview-close";
  close.appendChild(iconNode("x"));
  labelButton(close, t("worker.imagePreviewClose", "미리보기 닫기 (Esc)"));
  frame.append(picture, close);
  ground.appendChild(frame);
  const leave = () => {
    document.removeEventListener("keydown", onKey, true);
    ground.remove();
    if (back?.isConnected) back.focus({ preventScroll: true });
  };
  const onKey = (event) => {
    if (event.key !== "Escape") return;
    event.preventDefault();
    event.stopImmediatePropagation();
    leave();
  };
  ground.addEventListener("click", (event) => {
    if (event.target === ground) leave();
  });
  close.addEventListener("click", leave);
  document.addEventListener("keydown", onKey, true);
  document.body.appendChild(ground);
  close.focus();
}

/* ---- copying (t-6323 A9) ------------------------------------------------------
 *
 * The extension's copy button (2.1.280 `gN`): a press writes the text, and the
 * icon turns to a check for 2 s — the name stays. It stands under each answer
 * (`Copy response`, the action row the page already carries —
 * `helperActionsNode`) and over a tool's IN and OUT. A code block's copy is a
 * word on the bar over the block (t-22100, the approved conversation): 「복사」,
 * the document viewer's own (`dressMarkdownFences`), there without hovering,
 * which says 「복사됨」 for the same 2 s. The page's one clipboard door is
 * `clipboardText`; the 2 s is the panel's own, held to its snapshot. */
const CHAT_COPIED_MS = 2000;

/* A press on `button` writes what `text()` says then, and says so for a
 * moment: an icon's button with the check, a word's (`words`: what it says,
 * and what it says once it copied) with its other word. */
function copyOnPress(button, text, words = null) {
  button.addEventListener("click", (event) => {
    event.stopPropagation();
    void copyAndSay(button, text(), words);
  });
}

/* Write `text` and have `button` say so for the panel's while: the one road
 * every copy on this page takes — a press on the button itself (`copyOnPress`)
 * or a pick in the menu it opened (a table's, `openTableCopyMenu`). */
async function copyAndSay(button, text, words = null) {
  try {
    await clipboardText.write(text);
  } catch (error) {
    showError(error);
    return;
  }
  clearTimeout(button.__copied);
  if (words) writeTextContent(button, words.copied);
  else button.replaceChildren(iconNode("check"));
  button.classList.add("is-copied");
  button.__copied = setTimeout(() => {
    if (words) writeTextContent(button, words.copy);
    else button.replaceChildren(iconNode("copy"));
    button.classList.remove("is-copied");
  }, CHAT_COPIED_MS);
}

/* What a fence's first line says of its code: the language, and the file when
 * the line names one — 「rust title="src/a.rs"」, 「rust:src/a.rs」, a cited range
 * 「12:15:src/a.rs」, or the path alone, whose extension is then the language. A
 * word with no slash and no extension is a language (「c++」, 「objective-c」). */
const FENCE_FILE_ATTR = /(?:^|\s)(?:title|filename|file|path)=(?:"([^"]+)"|'([^']+)'|(\S+))/;
const FENCE_FILE_NAME = /^[\w@%+~-][\w.@%+~-]*\.[A-Za-z][A-Za-z0-9]{0,7}$/;

function fenceLooksLikeFile(word) {
  return /[\\/]/.test(word) || FENCE_FILE_NAME.test(word);
}

function fenceExtension(file) {
  const name = file.split(/[\\/]/).at(-1) ?? "";
  const dot = name.lastIndexOf(".");
  return dot > 0 ? name.slice(dot + 1).toLowerCase() : "";
}

function fenceInfoOf(info) {
  const said = String(info ?? "").trim();
  if (said === "") return { language: "", file: "" };
  const word = said.split(/[\s,{]/, 1)[0];
  const named = FENCE_FILE_ATTR.exec(said);
  if (named) return { language: word.includes("=") ? "" : word, file: named[1] ?? named[2] ?? named[3] };
  // A drive's colon is the path's own (「C:\\src\\a.rs」).
  const drive = /^[A-Za-z]:[\\/]/.test(word);
  const colon = drive ? -1 : word.lastIndexOf(":");
  if (colon > 0 && fenceLooksLikeFile(word.slice(colon + 1))) {
    const head = word.slice(0, colon);
    const file = word.slice(colon + 1);
    return { language: /^\d+(?::\d+)?$/.test(head) ? fenceExtension(file) : head, file };
  }
  if (fenceLooksLikeFile(word)) return { language: fenceExtension(word), file: word };
  return { language: word, file: "" };
}

/* How many lines a block of code shows before the rest waits behind 「전체
 * 보기 (N줄)」 (2026-11-10, window artifact p-1c1bbf75726ff227: a block past a
 * screen's worth buried the prose around it; Streamdown's default folds at the
 * same 400px, `--chat-code-clip`). */
const CHAT_CODE_CLIP_LINES = 24;

/* Every code block the prose drew stands on a flat panel (t-22100): a bar over
 * the code with what the fence says of it — the file it names, when it names
 * one, then its language (`fenceInfoOf`; 「코드」 when it says neither) — and
 * its copy, then the code. The bar stays at the list's top while a long block
 * passes under it (shell.css). The colours inside the code are the fence's own
 * (`colourCodeIn`, t-22095), read by the language alone — so the fence keeps
 * that, and the file beside it (`data-file`).
 *
 * A block past `CHAT_CODE_CLIP_LINES` stands folded with a door under it that
 * says how many lines it holds — unless `clip` is false (an answer still being
 * written is read as it comes), or its row keeps it open (`row.__codeOpen`: a
 * door the person pressed, an answer they watched being written). 「줄바꿈」
 * joins the bar the first time a hand reaches the block (`watchCodeBlocks`). */
function dressCodeCopies(host, { clip = true } = {}) {
  const blocks = mdProse !== null ? mdProse.fences : host.querySelectorAll("pre.md-block");
  if (blocks.length === 0) return;
  const kept = clip ? host.closest?.(".helper-turn")?.__codeOpen ?? null : null;
  const words = { copy: t("mdview.copy", "복사"), copied: t("worker.copied", "복사됨") };
  const copyLabel = t("worker.copyCode", "코드 복사");
  blocks.forEach((block, at) => {
    if (block.parentElement?.classList.contains("helper-code")) return;
    const info = fenceInfoOf(block.dataset.language);
    if (info.language) block.dataset.language = info.language;
    else delete block.dataset.language;
    const frame = document.createElement("div");
    frame.className = "helper-code";
    const bar = document.createElement("div");
    bar.className = "helper-code-bar";
    if (info.file) {
      block.dataset.file = info.file;
      const file = document.createElement("span");
      file.className = "helper-code-file";
      file.textContent = info.file;
      bar.appendChild(file);
    }
    const language = document.createElement("span");
    language.className = "helper-code-lang";
    // A file's name says what the code is; with none, the fence's language or the window's 「코드」.
    language.textContent = info.file ? info.language : fenceLanguageWords(block);
    const copy = document.createElement("button");
    copy.type = "button";
    copy.className = "helper-code-copy";
    copy.textContent = words.copy;
    // Named for what it copies; the word it shows is part of that name.
    copy.setAttribute("aria-label", copyLabel);
    copyOnPress(copy, () => block.textContent, words);
    bar.append(language, copy);
    block.replaceWith(frame);
    frame.append(bar, block);
    if (!clip) return;
    const lines = stepLineCount(block.textContent);
    if (lines <= CHAT_CODE_CLIP_LINES) return;
    frame.classList.add("is-long");
    frame.__at = at;
    frame.__lines = lines;
    const door = document.createElement("button");
    door.type = "button";
    door.className = "helper-code-more";
    door.dataset.keyboardOwner = "true";
    door.addEventListener("click", () => openCodeBlock(frame, door.getAttribute("aria-expanded") !== "true"));
    frame.appendChild(door);
    dressCodeDoor(frame, kept === "all" || kept?.has(at) === true);
  });
}

/* A long block's door as the block stands: 「전체 보기 (N줄)」 folded, 「접기」 open. */
function dressCodeDoor(frame, open) {
  const door = frame.lastElementChild;
  writeClass(frame, "is-open", open);
  writeAttribute(door, "aria-expanded", open ? "true" : "false");
  writeTextContent(door, open ? t("worker.showLess", "접기") : t("worker.codeAll", "전체 보기 ({{n}}줄)", { n: frame.__lines }));
}

/* A long block opened or folded by its door. Its row remembers which of its
 * blocks stand open, so a row that takes its body back (the shelf) draws them
 * as the person left them; folded from below its head, the block's head comes
 * back into view rather than leave the reader in the answer's later words. */
function openCodeBlock(frame, open) {
  dressCodeDoor(frame, open);
  const row = frame.closest(".helper-turn");
  if (row) {
    if (row.__codeOpen === "all" || row.__codeOpen === undefined) {
      const all = row.__codeOpen === "all";
      row.__codeOpen = new Set(all ? [...row.querySelectorAll(".helper-code.is-long")].map((one) => one.__at) : []);
    }
    if (open) row.__codeOpen.add(frame.__at);
    else row.__codeOpen.delete(frame.__at);
  }
  const list = open ? null : pageTurnsOf(frame);
  if (!list) return;
  const above = frame.getBoundingClientRect().top - list.getBoundingClientRect().top;
  if (above < 0) list.scrollTop += above;
}

/* Every long block of `row` stands open and stays so: the answer a reader
 * watched being written does not fold its code shut under them when its turn
 * takes the streaming row's place (`removeStreamingRow`). A page that opens the
 * same turn later folds it as any other. */
function keepCodeOpenIn(row) {
  row.__codeOpen = "all";
  for (const frame of row.querySelectorAll(".helper-code.is-long:not(.is-open)")) dressCodeDoor(frame, true);
}

/* ---- 「줄바꿈」: a block's long lines, wrapped (2026-11-10) ---------------------
 *
 * One reading for every block on this window's pages (`data-chat-code-wrap` on
 * the root, read by shell.css), kept where 「결과만」 is kept: a person who
 * wants code wrapped wants it in the next block too, and a block that takes
 * its body back from the shelf wears it without being told. The control is a
 * word on the block's bar, built the first time the pointer or the keyboard
 * reaches the block — a page of thirty blocks nobody touched pays for none.
 * The block the person pressed stays where it stood while the others above it
 * change their height. */
const CHAT_CODE_WRAP_KEY = "zerocode.chat.codeWrap";
let chatCodeWrap = false;
try {
  chatCodeWrap = localStorage.getItem(CHAT_CODE_WRAP_KEY) === "on";
} catch {}

function applyChatCodeWrap() {
  if (chatCodeWrap) document.documentElement.dataset.chatCodeWrap = "on";
  else delete document.documentElement.dataset.chatCodeWrap;
}

applyChatCodeWrap();

function setChatCodeWrap(on, from = null) {
  chatCodeWrap = on;
  try {
    localStorage.setItem(CHAT_CODE_WRAP_KEY, on ? "on" : "off");
  } catch {}
  const list = from ? pageTurnsOf(from) : null;
  const stood = list ? from.getBoundingClientRect().top : 0;
  applyChatCodeWrap();
  for (const button of document.querySelectorAll(".helper-code-wrap")) writeAttribute(button, "aria-pressed", on ? "true" : "false");
  if (list) list.scrollTop += from.getBoundingClientRect().top - stood;
}

function ensureCodeWrapToggle(frame) {
  const bar = frame.firstElementChild;
  const copy = bar?.querySelector(":scope > .helper-code-copy");
  if (!copy || bar.querySelector(":scope > .helper-code-wrap")) return;
  const wrap = document.createElement("button");
  wrap.type = "button";
  wrap.className = "helper-code-wrap";
  // Enter and Space, while it has focus, are its own (`rearmKeySink`).
  wrap.dataset.keyboardOwner = "true";
  wrap.textContent = t("worker.codeWrap", "줄바꿈");
  wrap.setAttribute("aria-pressed", chatCodeWrap ? "true" : "false");
  wrap.addEventListener("click", (event) => {
    event.stopPropagation();
    setChatCodeWrap(!chatCodeWrap, frame);
  });
  bar.insertBefore(wrap, copy);
}

/* One pair of listeners a list, for every block it will ever hold. */
function watchCodeBlocks(list) {
  const reach = (event) => {
    const frame = event.target.closest?.(".helper-code");
    if (frame) ensureCodeWrapToggle(frame);
  };
  list.addEventListener("pointerover", reach);
  list.addEventListener("focusin", reach);
}

/* Keep the existing Markdown/CSV copy beside the table so it stays
 * available when a wide table scrolls. The optional preview sorts rows
 * without adding any controls to a cell's text. */
function dressTables(host) {
  const tables = mdProse !== null ? mdProse.tables : host.querySelectorAll("table.md-table");
  for (const table of tables) {
    if (table.rows.length === 0 || table.parentElement?.classList.contains("helper-table")) continue;
    const frame = document.createElement("div");
    frame.className = "helper-table";
    const copy = document.createElement("button");
    copy.type = "button";
    copy.className = "helper-table-copy";
    // Enter and Space, while it has focus, are its own (`rearmKeySink`).
    copy.dataset.keyboardOwner = "true";
    copy.setAttribute("aria-haspopup", "menu");
    copy.setAttribute("aria-expanded", "false");
    copy.appendChild(iconNode("copy"));
    labelButton(copy, t("worker.tableCopy", "표 복사"));
    copy.addEventListener("click", (event) => {
      event.stopPropagation();
      if (copy.getAttribute("aria-expanded") === "true") closeComposerMenu(copy);
      else openTableCopyMenu(copy, table);
    });
    table.replaceWith(frame);
    frame.append(table, copy);
  }
}

function openTableCopyMenu(chip, table) {
  takeComposerMenuTurn();
  const menu = composerMenuNode();
  composerMenuSection(menu, t("worker.tableCopy", "표 복사"));
  const ways = [
    [t("worker.tableCopyMarkdown", "마크다운으로 복사"), tableAsMarkdown],
    [t("worker.tableCopyCsv", "CSV로 복사"), tableAsCsv],
  ];
  for (const [words, write] of ways) {
    composerMenuItem(menu, words, "", () => {
      chip.focus();
      void copyAndSay(chip, write(table));
    });
  }
  standOpenComposerMenu(chip, menu);
}

/* A cell's words as the markdown that draws them: code, bold, struck and
 * slanted words keep their marks and an address its link. */
function cellMarkdown(node) {
  let said = "";
  for (const child of node.childNodes) {
    if (child.nodeType === Node.TEXT_NODE) {
      said += child.textContent;
      continue;
    }
    if (child.nodeType !== Node.ELEMENT_NODE) continue;
    const inner = cellMarkdown(child);
    if (child.tagName === "CODE") said += `\x60${child.textContent}\x60`;
    else if (child.tagName === "STRONG") said += `**${inner}**`;
    else if (child.tagName === "EM") said += `*${inner}*`;
    else if (child.tagName === "S") said += `~~${inner}~~`;
    else if (child.tagName === "A" && /^https?:/.test(child.getAttribute("href") ?? "")) said += `[${inner}](${child.getAttribute("href")})`;
    else said += inner;
  }
  return said;
}

/* The words a cell shows, for a sheet. */
function cellText(cell) {
  return cell.textContent.replace(/\s+/g, " ").trim();
}

/* The table as GFM writes one: the head, the rule that carries each column's
 * alignment, the rows. A pipe inside a cell is escaped, a line break a space. */
function tableAsMarkdown(table) {
  const rows = [...table.rows].map((row) => [...row.cells].map((cell) => cellMarkdown(cell).replace(/\s+/g, " ").trim().replace(/\|/g, "\\|")));
  const rule = [...table.rows[0].cells].map((cell) => {
    const align = cell.style.textAlign;
    return align === "center" ? ":---:" : align === "right" ? "---:" : align === "left" ? ":---" : "---";
  });
  const line = (cells) => `| ${cells.join(" | ")} |`;
  return [line(rows[0]), line(rule), ...rows.slice(1).map(line)].join("\n");
}

/* The table as comma-separated values (RFC 4180): a field with a comma, a
 * quote or a line break stands in quotes, its own quotes doubled. */
function tableAsCsv(table, spreadsheet = false) {
  // A downloaded sheet may interpret a cell as a formula. Plain signed
  // numbers are data. Keep the original CSV clipboard contract unchanged.
  const value = (cell) => {
    const text = cellText(cell);
    return spreadsheet && /^[=+@-]/.test(text) && !/^[+-]?(?:\d+(?:\.\d*)?|\.\d+)%?$/.test(text) ? "'" + text : text;
  };
  const field = (text) => (/[",\n\r]/.test(text) ? `"${text.replace(/"/g, '""')}"` : text);
  return [...table.rows].map((row) => [...row.cells].map((cell) => field(value(cell))).join(",")).join("\n");
}

/* ---- the code in a fence wears colours (t-22095) ---------------------------
 *
 * A fence's code is coloured by the editor's own parsers (`CM6.languageFor`)
 * and its own ramp: a token of a role stands in a `span.chat-code-<role>`
 * (shell.css). A fence in a language the table does not know stays plain.
 *
 * Spans, not the CSS Custom Highlight API: an engine that holds a highlight
 * checks its ranges on every key (Chromium) or every frame of a stream
 * (WebKit), while spans cost a frame nothing — and only the rows near the view
 * hold a body at all (the shelf).
 *
 * The parse and the walk run in slices that never hold the main thread past
 * `CODE_COLOUR.sliceMs`, when the page is idle or right after a frame. What a
 * fence came to is remembered, so one drawn again with the same code wears its
 * spans at once. The fence still being written stands plain until it closes. A
 * fence the person's selection reaches keeps its nodes until the selection
 * moves: a node taken from under a selection takes the selection with it. */

/* - `sliceMs`: the most a slice holds the main thread. A unit of work is not
 *   begun when the last one of its kind would not fit in what is left, a kind
 *   not timed yet only begins a slice, and the line is drawn one clock tick
 *   early (WebKit's counts whole milliseconds), and earlier again by what the
 *   last slices ran past theirs (`overKept`).
 * - A unit is the parser's steps for `stepMs` (a legacy mode's step is a whole
 *   chunk of lines, and runs alone), `unitChars` characters of the walk,
 *   `unitSpans` spans put in place, or the highlighter made the first time.
 * - `overKept`: how much of a slice's overrun the next one still allows for —
 *   one collection is forgotten in a few slices, a slow machine keeps its due.
 * - `waitMs`: a slice asked for while the page stays busy runs at the latest
 *   this long after.
 * - `keptChars`: the code whose roles are remembered, least recently drawn let
 *   go first — a stream's fences and the rows near the view.
 * - `largestChars`: a fence longer than this stands plain. */
const CODE_COLOUR = Object.freeze({
  sliceMs: 4,
  stepMs: 0.25,
  overKept: 0.5,
  unitChars: 512,
  unitSpans: 64,
  waitMs: 500,
  keptChars: 128 * 1024,
  largestChars: 32 * 1024,
});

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

/* The role a colour of the editor's ramp paints. */
const CODE_ROLE_OF_COLOUR = /^var\(--syntax-([a-z]+)\)$/;

/* The roles a fence leaves in the code's own ink, as the approved mockup
 * draws them: names (the ramp's variable is the ink, near enough) and
 * punctuation — two thirds of a fence's tokens. */
const CODE_PLAIN_ROLES = Object.freeze(new Set(["variable", "punctuation"]));

/* A fence waiting its turn — or being coloured; and one that wears its
 * colours. */
const CODE_WAITING = "waiting";
const CODE_WORN = "worn";

const codeColour = {
  // Fences in line (as the colouring each needs), the newest drawn last: it
  // is coloured first — the foot of a page that opens, the block a stream
  // just settled.
  queue: [],
  // The fence being coloured, and how far it has got.
  job: null,
  asked: false,
  // Fences the person's selection reached: they wait for it to move. And
  // whether a selection may stand: set by each change of the page's
  // selection, cleared once one is asked for and found empty.
  held: [],
  heard: false,
  maybeSelected: false,
  // What a fence's code came to: its spans by language and code, least
  // recently drawn first.
  kept: new Map(),
  keptChars: 0,
  languages: new Map(),
  highlighter: null,
  // Whether this page can colour, asked once.
  able: null,
  // One tick of the page's clock, read once.
  tick: null,
  // How long the last unit of each kind took, and what the last slices ran
  // past their line.
  took: new Map(),
  over: 0,
};

/* The clock's tick: how far `performance.now()` moves when it moves — five
 * microseconds in one engine, a whole millisecond in another. Read once, by
 * waiting for the clock to move (at most one tick); a clock that does not
 * move within the slice's own line is taken to tick by the whole line, and
 * each slice then runs one unit. */
function codeClockTick() {
  if (codeColour.tick === null) {
    const from = performance.now();
    const giveUp = Date.now() + CODE_COLOUR.sliceMs;
    let next = from;
    while (next === from && Date.now() <= giveUp) next = performance.now();
    codeColour.tick = next === from ? CODE_COLOUR.sliceMs : Math.min(next - from, CODE_COLOUR.sliceMs);
  }
  return codeColour.tick;
}

/* A slice's clock: its line, how many units it has run, and the person's
 * selection as the slice began. The selection is asked for once, and only
 * while one may stand: it cannot move while the slice runs, and the engine
 * brings the page's layout up to date to answer — asked between units, it
 * laid the 400-turn page out again after every one (a slice ran 4.6 ms; 1.6
 * without, job 1790962549-w-22096-diag-slices2). A fence drawn in the very
 * paint that colours it cannot hold a selection yet, so that clock asks
 * nothing. */
function codeSliceClock(asking = true) {
  const until = performance.now() + CODE_COLOUR.sliceMs - codeClockTick() - codeColour.over;
  return { until, units: 0, selected: asking ? codeSelection() : null };
}

/* The person's selection on the page as a range, or null. */
function codeSelection() {
  if (!codeColour.maybeSelected) return null;
  const selection = document.getSelection();
  if (selection === null || selection.rangeCount === 0 || selection.isCollapsed) {
    codeColour.maybeSelected = false;
    return null;
  }
  return selection.getRangeAt(0);
}

/* A slice has ended: what it ran past its line is allowed for by the next. */
function codeSliceEnded(clock) {
  codeColour.over = Math.max(0, performance.now() - clock.until, codeColour.over * CODE_COLOUR.overKept);
}

/* Whether this page can colour: the editor's table and its walk over a tree. */
function codeColourable() {
  if (window.CM6) {
    codeColour.able ??= typeof window.CM6.highlightTree === "function" && typeof window.CM6.languageFor === "function";
    return codeColour.able;
  }
  return !vendorCm6Failed;
}

function drainPendingCodeColour() {
  if (!window.CM6) return;
  const hosts = codeColour.pendingHosts ? [...codeColour.pendingHosts] : [];
  codeColour.pendingHosts?.clear();
  for (const host of hosts) {
    if (host.isConnected) colourCodeIn(host);
  }
  const rows = codeColour.pendingDiffRows ? [...codeColour.pendingDiffRows] : [];
  codeColour.pendingDiffRows?.clear();
  if (rows.length > 0) queueDiffRows(rows.filter((row) => row.isConnected));
  const outs = codeColour.pendingOuts ? [...codeColour.pendingOuts] : [];
  codeColour.pendingOuts?.clear();
  for (const words of outs) colourOut(words, words.querySelector(".helper-tool-text"));
}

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

/* Every fence `host` holds, coloured: at once when its code's roles are
 * remembered — within one slice's time, the rest wait in line — and in line
 * for a slice when they are not. Called once the prose stands; a colouring
 * that throws leaves its fence as far as it got and never the prose
 * unpainted — the throw is the page's to see, a moment later. */
function colourCodeIn(host, blocks = null) {
  if (!codeColourable()) return;
  if (!window.CM6) {
    if (blocks !== null ? blocks.length === 0 : host.querySelector("pre.md-block") === null) return;
    codeColour.pendingHosts ??= new Set();
    codeColour.pendingHosts.add(host);
    void ensureVendorCm6().then(drainPendingCodeColour, () => {});
    return;
  }
  followCodeSelection();
  const clock = codeSliceClock(false);
  for (const pre of blocks ?? host.querySelectorAll("pre.md-block")) {
    if (pre.__codeColour !== undefined) continue;
    const words = codeWordsOf(pre);
    const language = words === null ? null : codeLanguageOf(pre.dataset.language);
    if (language === null || words.data.length > CODE_COLOUR.largestChars) continue;
    pre.__codeColour = CODE_WAITING;
    wearCode({ ...codeJob(pre, words, `${pre.dataset.language}\n${words.data}`), language, code: words.data }, clock);
  }
  codeSliceEnded(clock);
  askCodeSlice();
}

/* Draw `job` at once when its roles are remembered, as far as the clock
 * allows; what is left waits in line. */
function wearCode(job, clock) {
  if (job.spans !== null) {
    try {
      if (drawCodeSpans(job, clock)) return;
    } catch (error) {
      queueMicrotask(() => {
        throw error;
      });
      return;
    }
  }
  if (!codeColour.held.includes(job)) codeColour.queue.push(job);
}

/* The fences of a page come back from aside (`unparkChatPage`, t-54304): the
 * colouring let go of those whose turn came while the page was out of the
 * document (`stepCodeJob`) — still waiting, out of line, perhaps half drawn.
 * They stand plain again, their words whole, and go back in line. */
function colourCodeAgainIn(host) {
  const inLine = new Set([codeColour.job, ...codeColour.queue, ...codeColour.held].filter(Boolean).map((job) => job.pre));
  let again = false;
  for (const pre of host.querySelectorAll("pre.md-block")) {
    if (pre.__codeColour !== CODE_WAITING || inLine.has(pre)) continue;
    if (codeWordsOf(pre) === null) pre.textContent = pre.textContent;
    pre.__codeColour = undefined;
    again = true;
  }
  // A diff's line let go of the same way stands plain, its words whole: it is watched again and put in
  // line the moment it shows.
  const letGo = [];
  for (const text of host.querySelectorAll(".diff-text")) {
    if (text.__codeColour !== CODE_WAITING || inLine.has(text)) continue;
    text.__codeColour = undefined;
    letGo.push(text.parentElement);
  }
  if (letGo.length > 0 && codeColourable()) watchDiffRowsShow(letGo);
  if (again) colourCodeIn(host);
  // An output's job goes on where it stopped: its words were not drawn again.
  for (const content of host.querySelectorAll(".helper-tool-text")) {
    if (content.__codeColour === CODE_WAITING && !inLine.has(content)) codeColour.queue.push(content.__codeJob);
  }
  askCodeSlice();
}

/* Ask for a slice, once, while anything waits. */
function askCodeSlice() {
  if (codeColour.asked || (codeColour.queue.length === 0 && codeColour.job === null)) return;
  codeColour.asked = true;
  if (typeof window.requestIdleCallback === "function") {
    window.requestIdleCallback(colourCodeSlice, { timeout: CODE_COLOUR.waitMs });
  } else {
    requestAnimationFrame(() => setTimeout(colourCodeSlice, 0));
  }
}

/* One slice: the fence being coloured goes on where it stopped, then the
 * next in line, until the slice's time is spent. A fence whose colouring
 * throws is let go as far as it got, and the throw is the page's to see. */
function colourCodeSlice() {
  codeColour.asked = false;
  const clock = codeSliceClock();
  for (;;) {
    codeColour.job ??= nextCodeJob();
    const job = codeColour.job;
    if (job === null) break;
    let done;
    try {
      done = stepCodeJob(job, clock);
    } catch (error) {
      codeColour.job = null;
      askCodeSlice();
      throw error;
    }
    if (!done && !codeColour.held.includes(job)) break;
    codeColour.job = null;
  }
  codeSliceEnded(clock);
  askCodeSlice();
}

/* Whether one more unit of `kind` fits in the slice: the first of a slice
 * always does, so every slice moves the colouring on; after it, a kind the
 * page has timed fits when its last unit would end before the line. */
function codeTimeLeft(clock, kind) {
  if (clock.units === 0) return true;
  const took = codeColour.took.get(kind);
  return took !== undefined && performance.now() + took <= clock.until;
}

/* A unit of `kind` begun at `from` has ended: its time is the kind's
 * measure. */
function codeTook(clock, kind, from) {
  codeColour.took.set(kind, performance.now() - from);
  clock.units += 1;
}

/* The next fence in line still standing on the page. */
function nextCodeJob() {
  while (codeColour.queue.length > 0) {
    const job = codeColour.queue.pop();
    if (codeJobStands(job) && job.pre.__codeColour === CODE_WAITING) return job;
  }
  return null;
}

/* Whether what `job` colours is still on the page — and, of an output whose
 * words changed since, still these words: they have a newer job. */
function codeJobStands(job) {
  return job.pre.isConnected && (job.pre.__codeJob ?? job) === job;
}

/* What colouring `pre` takes: its words as they stand, and the roles its code
 * came to before (`key` names both) — or `null`, and the parse of its `code`
 * in its `language` that finds them begins in a slice. */
function codeJob(pre, words, key, spans = keptCodeSpans(key)) {
  return { pre, words, key, spans, parse: null, tree: null, found: [], walked: 0, laid: 0, at: 0 };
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

/* A fence's words as the prose draws them — one text node — or null: a
 * fence holding anything else is left as it stands. */
function codeWordsOf(pre) {
  const node = pre.firstChild;
  return node !== null && node === pre.lastChild && node.nodeType === Node.TEXT_NODE ? node : null;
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

/* Put `job`'s spans in place of the words they hold, a unit at a time from
 * the top: a unit puts its spans, the words between them and the words still
 * plain after it — a text node of their own — in place of the words it read.
 * True when the fence wears them all (or no longer holds the words the job
 * read); false when the slice is spent, or the person's selection reaches
 * the fence — it then waits for the selection to move.
 *
 * Nodes are put in place of the words, never cut where they stand: WebKit —
 * the installed window's engine — moves the scroll of the list around a text
 * node whose own words change in place. The list went up 108 px at a fence's
 * `splitText`, 18 px when a node's words were shortened, and not at all when
 * the same words stood in new nodes (2026-11-10, WebKit 26, the 400-turn
 * page); a reader at the foot was taken for one who had scrolled up, and the
 * list no longer followed. Chromium moves nothing either way. */
function drawCodeSpans(job, clock) {
  const { spans, pre } = job;
  while (job.words !== null && job.laid < spans.length) {
    const words = job.words;
    if (words.parentNode !== pre) return true;
    // An output's doors, and the line between its two ends, stay as they are.
    if (words.nodeType !== Node.TEXT_NODE) {
      job.at = words.__resumes ?? job.at + words.textContent.length;
      job.words = words.nextSibling;
      continue;
    }
    const until = job.at + words.data.length;
    if (spans[job.laid + 1] <= job.at) {
      job.laid += 3;
      continue;
    }
    if (spans[job.laid] >= until) {
      job.at = until;
      job.words = words.nextSibling;
      continue;
    }
    if (clock.selected?.intersectsNode(pre)) {
      codeColour.held.push(job);
      return false;
    }
    if (!codeTimeLeft(clock, "spans")) return false;
    const began = performance.now();
    const text = words.data;
    const drawn = document.createDocumentFragment();
    let at = job.at;
    for (let put = 0; put < CODE_COLOUR.unitSpans && job.laid < spans.length && spans[job.laid] < until; put += 1) {
      const from = Math.max(spans[job.laid], at);
      const to = Math.min(spans[job.laid + 1], until);
      if (from > at) drawn.append(text.slice(at - job.at, from - job.at));
      const span = document.createElement("span");
      span.className = `${job.mark ?? "chat-code-"}${spans[job.laid + 2]}`;
      span.textContent = text.slice(from - job.at, to - job.at);
      drawn.append(span);
      at = to;
      // A span that runs on past these words goes on in the next.
      if (spans[job.laid + 1] > until) break;
      job.laid += 3;
    }
    const rest = at < until ? document.createTextNode(text.slice(at - job.at)) : null;
    job.words = rest ?? words.nextSibling;
    job.at = at;
    if (rest !== null) drawn.append(rest);
    words.replaceWith(drawn);
    codeTook(clock, "spans", began);
  }
  pre.__codeColour = CODE_WORN;
  markFoundAgain(pre);
  return true;
}

/* The page's selection, followed from the first fence the page colours: a
 * change of it means a selection may stand (a text box's own caret is not
 * the page's), and the fences that waited for it go back in line. */
function followCodeSelection() {
  if (codeColour.heard) return;
  codeColour.heard = true;
  codeColour.maybeSelected = true;
  document.addEventListener("selectionchange", (event) => {
    if (event.target !== document) return;
    codeColour.maybeSelected = true;
    if (codeColour.held.length === 0) return;
    codeColour.queue.push(...codeColour.held.splice(0));
    askCodeSlice();
  });
}

/* The roles `key`'s code came to, or null — and drawn again, it is the
 * most recently drawn. */
function keptCodeSpans(key) {
  const kept = codeColour.kept.get(key);
  if (kept === undefined) return null;
  codeColour.kept.delete(key);
  codeColour.kept.set(key, kept);
  return kept.spans;
}

function keepCodeSpans(key, spans, chars) {
  const held = codeColour.kept.get(key);
  if (held !== undefined) {
    codeColour.kept.delete(key);
    codeColour.keptChars -= held.chars;
  }
  codeColour.kept.set(key, { spans, chars });
  codeColour.keptChars += chars;
  for (const [oldest, kept] of codeColour.kept) {
    if (codeColour.keptChars <= CODE_COLOUR.keptChars) break;
    codeColour.kept.delete(oldest);
    codeColour.keptChars -= kept.chars;
  }
}

/* ---- a row far from view keeps its height, not its body (t-6323 B1) ---------
 *
 * A 400-turn page (`HELPER_TURN_CAP`) stood 8,127 elements nobody was looking
 * at. So an answer more than `CHAT_SHELF.screens` screens from the list's view
 * gives up its prose and keeps its height; within reach again, it is dressed
 * from its turn. Nothing is lost: a body is only the turn's drawing. A step has
 * nothing to give up: its body is built by the press that opens it (t-15682).
 *
 * A batch of rows builds whole only its last `CHAT_SHELF.warm`, which cover
 * the view at the foot and its reach; the rest are born the way a shelved row
 * stands, so a page never builds 400 bodies to give 380 up a frame later.
 *
 * What never gives up its body: a row still out (it changes), one whose door
 * the person opened, one holding the selection or the keyboard's focus, and
 * one the Focus view folded away (it stands at no height, and is judged when
 * it stands again). One watcher per list (`root: list`) goes with the list; a
 * list that is not laid out answers nothing, and its rows are asked again when
 * it is. */
const CHAT_SHELF = Object.freeze({ screens: 2, warm: 30, frameMs: 8, gapMs: 100 });

/* A row dressed is a layout: the list is a column of some 400 flex items, and
 * the height read that keeps the view's place makes the page lay all of them
 * out — about 6 ms at a 4x CPU for one row, the same for three (t-20445; the
 * prose itself is 1.7 ms a row). Dressed one row a callback, a scroll paid it
 * 33 times a second, and the frames it landed in missed 16.7 ms.
 *  - `gapMs`: rows that came within reach wait for one another and are dressed
 *    together, at most this often. A row is two screens from the view when it
 *    comes within reach — over 100 ms of a fast wheel — so it is dressed
 *    before it is seen; one already in the view is never made to wait.
 *  - `frameMs`: what one such batch spends before the rest wait a frame more
 *    (a page's first answer 92 rows at once passed the frame). */
function shelfWatch(list) {
  list.__shelf ??= new IntersectionObserver((entries) => judgeShelf(list, entries), {
    root: list,
    rootMargin: `${CHAT_SHELF.screens * 100}% 0px`,
  });
  return list.__shelf;
}

/* A row born far from view: no body, and no height of its own to keep yet —
 * it stands at what its call line or its actions take until the watcher
 * builds it within reach. */
function shelveBorn(row) {
  row.__shelved = { height: null };
  row.classList.add("is-shelved");
}

/* A row the watcher should judge: an answer with a turn behind it, or a shell
 * step that shows its first lines (`dressStepOut`, t-22100). Any other step is
 * one line until it is opened and has no body to give up. */
function shelvable(row) {
  if (row.__turn === undefined || row.classList.contains("is-streaming")) return false;
  return row.classList.contains("is-assistant") || row.__outText !== undefined;
}

function watchShelf(list, row) {
  if (shelvable(row)) shelfWatch(list).observe(row);
}

function forgetShelf(list, row) {
  list.__shelf?.unobserve(row);
  list.__shelfWaiting?.delete(row);
}

/* Whether words in `node` are chosen — a write into it would collapse them. */
function wordsChosenIn(node) {
  const selection = document.getSelection();
  return Boolean(selection && selection.rangeCount > 0 && !selection.isCollapsed && selection.containsNode(node, true));
}

/* Whether `row` may give up its body now — an opened step neither: the
 * height it would keep is its body's, which the person may close. */
function mayShelve(row) {
  if (row.classList.contains("is-live") || row.open || row.querySelector(".is-open") || row.contains(document.activeElement)) return false;
  return !wordsChosenIn(row);
}

/* One answer of the watcher: rows that left reach give up their bodies at the
 * height they stood; rows that came back are dressed again, and a row that
 * came back above the view with another height than it stood at — a row born
 * without its body, or one kept while the pane was resized — moves the list
 * by the difference, so what the person reads stays put. All the reads come
 * after all the writes: one layout. */
function judgeShelf(list, entries) {
  const run = list.__run;
  if (!run || !list.isConnected) return;
  const back = [];
  for (const entry of entries) {
    const row = entry.target;
    if (!row.isConnected) continue;
    if (!entry.rootBounds || entry.rootBounds.height === 0 || entry.boundingClientRect.height === 0) {
      // Not laid out (the page, or the row, stands at no height): asked again
      // when it stands (`askShelfAgain`).
      list.__shelf.unobserve(row);
      (list.__shelfLater ??= new Set()).add(row);
      continue;
    }
    if (entry.isIntersecting) {
      // The watcher's bounds are the view grown by its margin on each side;
      // the view itself starts a margin below their top.
      const view = entry.rootBounds.top + CHAT_SHELF.screens * (entry.rootBounds.height / (1 + 2 * CHAT_SHELF.screens));
      // What it stands at now — its kept height, or a born row's own.
      if (row.__shelved) back.push({ row, kept: entry.boundingClientRect.height, above: entry.boundingClientRect.bottom <= view });
    } else if (!row.__shelved && mayShelve(row)) {
      shelveRow(list, row, entry.boundingClientRect.height);
    } else {
      // Left reach while still waiting for its body: nothing to dress now.
      list.__shelfWaiting?.delete(row);
    }
  }
  if (back.length === 0) return;
  const waiting = (list.__shelfWaiting ??= new Map());
  for (const one of back) waiting.set(one.row, one);
  dressWaiting(list);
}

/* Dress the rows that came back, the ones in the view first and as many of the
 * rest as `CHAT_SHELF.frameMs` allows (at least one), then ask again next
 * frame for what is left. A row's `above` is read again here: the list may have
 * moved since the watcher answered. */
function dressWaiting(list) {
  const waiting = list.__shelfWaiting;
  const run = list.__run;
  if (!waiting || waiting.size === 0 || !run || !list.isConnected) return;
  const frame = list.getBoundingClientRect();
  const rows = [];
  for (const [row, one] of waiting) {
    if (!row.isConnected || !row.__shelved) {
      waiting.delete(row);
      continue;
    }
    const box = row.getBoundingClientRect();
    one.above = box.bottom <= frame.top;
    one.inView = box.bottom > frame.top && box.top < frame.bottom;
    one.away = one.inView ? 0 : Math.min(Math.abs(box.bottom - frame.top), Math.abs(box.top - frame.bottom));
    rows.push(one);
  }
  rows.sort((a, b) => a.away - b.away);
  const started = performance.now();
  if (rows.length > 0 && rows[0].away > 0 && started - (list.__shelfDressedAt ?? 0) < CHAT_SHELF.gapMs) {
    askShelfFrame(list);
    return;
  }
  list.__shelfDressedAt = started;
  const dressed = [];
  for (const one of rows) {
    if (!one.inView && dressed.length > 0 && performance.now() - started >= CHAT_SHELF.frameMs) break;
    unshelveRow(one.row, run);
    waiting.delete(one.row);
    dressed.push(one);
  }
  // Heights as the layout holds them, fractions and all, the kept one's way: a
  // whole-pixel `offsetHeight` less a fractional kept height moved the reader
  // by the rounding of every row dressed above them (1.5 px for three shell
  // steps' first lines at their 1.6 leading, t-22100).
  let moved = 0;
  for (const one of dressed) if (one.above) moved += one.row.getBoundingClientRect().height - one.kept;
  if (moved !== 0) list.scrollTop += moved;
  if (waiting.size > 0) askShelfFrame(list);
}

function askShelfFrame(list) {
  if (list.__shelfFrame) return;
  list.__shelfFrame = requestAnimationFrame(() => {
    list.__shelfFrame = 0;
    dressWaiting(list);
  });
}

/* A row gives up its body and keeps its height — as its least height: the
 * list is a column flex box, and an item's plain height is only where it
 * starts before the box shrinks it to its content. */
function shelveRow(list, row, height) {
  row.__shelved = { height };
  row.style.minHeight = `${height}px`;
  row.classList.add("is-shelved");
  // A shell step's body is its first lines (t-22100).
  row.firstElementChild?.querySelector(":scope > .helper-step-out")?.remove();
  const said = row.querySelector(":scope > .helper-said");
  if (!said) return;
  // Its fences' colours go with the body (t-22095).
  said.replaceChildren();
}

/* A row takes its body back from its turn — an answer its prose, a shell step
 * its first lines. */
function unshelveRow(row, run) {
  row.__shelved = null;
  row.style.minHeight = "";
  row.classList.remove("is-shelved");
  if (row.classList.contains("is-tool")) dressStepOut(row, row.__outText ?? "");
  else paintAnswerProse(row.querySelector(":scope > .helper-said"), row.__turn, run);
}

/* Rows that were not laid out when the watcher looked, asked again once they
 * stand — the page came back from behind another tab, or the Focus view let
 * the row out of its fold. Cheap when there are none. */
function askShelfAgain(list) {
  const later = list.__shelfLater;
  if (!later || later.size === 0 || list.clientHeight === 0) return;
  for (const row of later) {
    if (!row.isConnected) {
      later.delete(row);
      continue;
    }
    if (row.hidden) continue;
    later.delete(row);
    list.__shelf.observe(row);
  }
}

/* ---- steps (t-15682) -------------------------------------------------------
 *
 * What an agent did stands as steps, one closed line each: a dot for how it
 * stands, the kind in words and what it touched, what came of it, how long it
 * took (t-22100: the approved conversation's flat rows, a state dot where the
 * kind's icon stood — the kind's words already say what it was). The raw
 * input and output are one press away — a step
 * is a `<details>`, so its line is a summary the keyboard reaches by itself
 * (Tab; Enter and Space press it) and the engine announces closed or open —
 * and the body is built the first time the row opens, so a page of hundreds of
 * steps holds a line each and not a body each. Steps of one kind in a row
 * (nothing said between them) fold into one row that opens to its members; a
 * step that failed is never folded, and one still out waits for its answer
 * before it may join. The folded page (t-81525 B1) holds a turn's steps in
 * one pill instead and builds them when it opens (`joinTurnBeside`). */

/* A kind's words and the family the head counts it in (t-22100), keyed by the
 * words the core reduces a tool's name to (`hook::Tool::as_str`): a turn
 * carries its call's as `tool.kind`, and the page keeps no list of vendor
 * names to read the name by — one table, the core's. A tool the core has no
 * word for travels as its own name. */
const STEP_LOOKS = new Map(Object.entries({
  read: { family: "file", word: () => t("worker.stepRead", "파일 읽기") },
  edit: { family: "file", word: () => t("worker.stepEdit", "파일 수정") },
  write: { family: "file", word: () => t("worker.stepWrite", "파일 쓰기") },
  bash: { family: "shell", word: () => t("worker.stepShell", "명령") },
  grep: { family: "search", word: () => t("worker.stepSearch", "검색") },
  web: { family: "web", word: () => t("worker.stepWeb", "웹 읽기") },
  websearch: { family: "web", word: () => t("worker.stepWebSearch", "웹 검색") },
  task: { family: "helper", word: () => t("worker.stepTask", "헬퍼 호출") },
}));

/* The one row that is not a call the core has a word for: a todo list (the
 * catalog's own `todo_tool`). */
const STEP_OWN_LOOKS = new Map(Object.entries({
  todo: { family: "todo", word: () => t("worker.todoHead", "할 일 갱신") },
  // A result that arrived with no call the page holds — a command left
  // running in the background answering later (t-81525 C4).
  result: { family: "other", word: () => t("worker.stepResultOnly", "배경 실행") },
}));

/* The families the head's tally counts by (t-22100, the approved mockup's
 * 「웹 2 · 셸 1 · 파일 6」): a page read and a search are the web, a read, an
 * edit and a write are files — a step's own row still says which. A tool the
 * core has no word for is counted with the others. */
const STEP_FAMILY_WORDS = Object.freeze({
  web: () => t("worker.familyWeb", "웹"),
  shell: () => t("worker.familyShell", "명령"),
  file: () => t("worker.familyFile", "파일"),
  search: () => t("worker.familySearch", "검색"),
  helper: () => t("worker.familyHelper", "헬퍼"),
  todo: () => t("worker.familyTodo", "할 일"),
  other: () => t("worker.familyOther", "기타"),
});

/* The kind a step is drawn by: the catalog's todo tool; else the word the core
 * reduced the call's tool to. A kind the page has no look for — a tool the core
 * has no word for, or a call written before turns carried a kind — is a kind of
 * its own, worded as the tool's own name (`tool:<name>`). */
function stepKindOf(turn, run) {
  if (turn.role === "tool_result" && !turn.tool?.name) return "result";
  const todo = agentVoice(run.agent).todo_tool;
  if (todo && turn.tool?.name === todo) return "todo";
  const kind = turn.tool?.kind;
  return STEP_LOOKS.has(kind) ? kind : `tool:${toolWords(turn).name}`;
}

function stepLook(kind) {
  return STEP_LOOKS.get(kind) ?? STEP_OWN_LOOKS.get(kind) ?? { family: "other", word: () => kind.slice(5) };
}

/* A target as the line says it: an address without its scheme, a long path
 * by its last three names — the file's name is the part a person reads. The
 * whole of it stands in the opened row. */
const STEP_TARGET_FIT = 48;

function stepTargetWords(arg) {
  const bare = arg.replace(/^https?:\/\/(www\.)?/, "");
  if (bare.length <= STEP_TARGET_FIT || /\s/.test(bare) || !bare.includes("/")) return bare;
  const parts = bare.split("/");
  return parts.length > 4 ? `…/${parts.slice(-3).join("/")}` : bare;
}

/* A shell step is titled by what its command does: its own first words, fitted the way a target is. A
 * command that opens by changing folder — `cd <dir> && …`, `cd <dir> ; …`, one after another — says
 * where it ran, not what it did, so the title drops it and closes with the folder's last name after
 * 「 · 」 (the mockup's 「셸 grep SCREEN_WIDTH… · src」). The opened row keeps the whole command. A
 * `cd` that is not the command's opening is part of what it does, and stays in.
 *
 * A command that opens by setting a name — `ORC="…/zerocode-orc"; "$ORC" check`, `export X=1 &&
 * make`, or `RUST_LOG=debug cargo test` as one command's environment — says how it is set up, not
 * what it does, and the title drops that too (2026-11-06: on the person's page every row read
 * `ORC="/Users/…/Application Support/dev…` and never what it ran). Where the rest runs the name it
 * set as its program, the title names the program by its file's name: `zerocode-orc check`. */
const SHELL_CD_LEAD = /^\s*cd\s+(?:"([^"]*)"|'([^']*)'|((?:\\.|[^\s;&|"'\\])+))\s*(?:&&|;)\s*/;
const SHELL_SET_LEAD = /^\s*(?:export\s+)?([A-Za-z_]\w*)=(?:"([^"]*)"|'([^']*)'|((?:\\.|[^\s;&|"'\\])*))(?:\s*(?:&&|;)\s*|\s+)/;
const SHELL_NAME_RUN = /^"?\$\{?([A-Za-z_]\w*)\}?"?(?=\s|$)/;

function shellTargetWords(command) {
  let rest = command;
  let folder = "";
  const names = new Map();
  for (;;) {
    const cd = SHELL_CD_LEAD.exec(rest);
    const set = cd === null ? SHELL_SET_LEAD.exec(rest) : null;
    if (cd !== null) folder = cd[1] ?? cd[2] ?? cd[3];
    else if (set !== null) names.set(set[1], set[2] ?? set[3] ?? set[4]);
    else break;
    rest = rest.slice((cd ?? set)[0].length);
  }
  // Nothing after the change of folder or the setting: that is what the step did.
  if (rest.trim() === "") return command;
  const run = SHELL_NAME_RUN.exec(rest);
  const program = run === null ? "" : names.get(run[1]) ?? "";
  if (/[\\/]/.test(program)) rest = `${basename(program.replace(/[\\/]+$/, ""))}${rest.slice(run[0].length)}`;
  const fitted = rest.length > STEP_TARGET_FIT ? `${rest.slice(0, STEP_TARGET_FIT - 1).trimEnd()}…` : rest;
  const where = basename(folder.replace(/[\\/]+$/, ""));
  return where === "" ? fitted : `${fitted} · ${where}`;
}

/* A step's title by its kind: a shell step's is its command's own words (`arg` is the transcript's
 * line, cut at a length nobody wants for a command — `whole` is the command), every other kind's is
 * its target as the line says it. */
function stepTitleWords(kind, arg, whole = arg) {
  return kind === "bash" ? shellTargetWords(whole) : stepTargetWords(arg);
}

/* What names a result that came with no call: the id the CLI gave the work
 * it left in the background, or else its first words. */
const STEP_RESULT_ID_RE = /\bID:?\s*([A-Za-z0-9_-]{4,})/;

function resultOnlyTarget(text) {
  return STEP_RESULT_ID_RE.exec(text)?.[1] ?? stepTargetWords(stepFirstLine(text));
}

function stepFirstLine(text) {
  const line = text.split("\n").find((one) => one.trim() !== "")?.trim() ?? "";
  return line.length > 120 ? `${line.slice(0, 119)}…` : line;
}

/* Why a step failed, in the first line it printed — past a bare 「Exit code N」
 * when more follows: that line says that it failed, the next one why. A
 * failed step's row says it, and so does the fold that holds the step
 * (`paintPillWhy`). */
function stepWhyLine(output) {
  const rest = output.replace(/^\s*exit code \d+[ \t]*\n/i, "");
  return stepFirstLine(rest.trim() === "" ? output : rest);
}

function stepLineCount(text) {
  if (text === "") return 0;
  let end = text.length;
  while (end > 0 && text.charCodeAt(end - 1) === 10) end -= 1;
  let lines = 1;
  for (let at = text.indexOf("\n"); at !== -1 && at < end; at = text.indexOf("\n", at + 1)) lines += 1;
  return lines;
}

/* An edit's size as the diff says it: rows added, rows taken out. */
function stepEditTally(turn) {
  let added = 0;
  let removed = 0;
  for (const edit of turn.tool?.edits ?? []) {
    for (const line of edit.lines) {
      if (line.kind === "add") added += 1;
      else if (line.kind === "del") removed += 1;
    }
  }
  return added + removed > 0 ? `+${added} −${removed}` : "";
}

/* A line a search printed, `path:line:` or `path:line-` (grep -n, rg -n, and
 * their context lines): the path one token with a folder or an extension in
 * it, the line a number. What a shell step found, and the doors in its lines
 * (`dressStepOut`), are read by this one rule. */
const STEP_HIT_RE = /^([^\s:]*[./][^\s:]*):(\d+)(?=[:-])/;

/* How many lines a shell step found: every line it printed is a search's hit,
 * or it found nothing it can be said to have found (0) — a build's errors
 * name files too, among lines that do not. */
function stepFoundLines(output) {
  const lines = output.split("\n").filter((line) => line.trim() !== "");
  return lines.length > 0 && lines.every((line) => STEP_HIT_RE.test(line)) ? lines.length : 0;
}

/* How many results a web search brought back (t-22100): the distinct
 * addresses in what it answered. Every road's search hands its results back as
 * links — Claude Code's `Links: [{title, url}, …]`, a list of sources — and an
 * answer with none says no count: its size in bytes was no answer to "what
 * did it find" (「결과 5 B」). */
const STEP_URL_RE = /https?:\/\/[^\s"'<>()[\]{}]+/g;

function stepSearchCount(output) {
  // An address that ends a sentence keeps its stop outside it (the answer's own links' rule).
  return new Set((output.match(STEP_URL_RE) ?? []).map((url) => url.replace(HELPER_LINK_TAIL_RE, ""))).size;
}

/* What a page read said of itself (t-22100): the HTTP status and the size the
 * fetch got, as the CLI recorded them beside its answer (`tool.facts`, read by
 * the backend off the line's `toolUseResult`) — never the length of the words
 * the model wrote about the page. `null` when the CLI recorded neither. */
function stepFetchFacts(turn) {
  const facts = turn.role === "tool_result" ? turn.tool?.facts : turn.outputFacts;
  const status = Number.isInteger(facts?.status) && facts.status > 0 ? facts.status : null;
  const bytes = Number.isFinite(facts?.bytes) && facts.bytes >= 0 ? facts.bytes : null;
  return status === null && bytes === null ? null : { status, bytes };
}

/* What came of a step, in a few words, by its kind: a failure says how in the
 * first line it printed, a read how long the file was, a search how many
 * lines it found, a command how many it printed — or found, when what it
 * printed are a search's hits — a page read its status and size, a web search
 * how many results it found. */
function stepResultWords(kind, turn, output, failed, row) {
  if (failed) {
    return t("worker.stepFailed", "실패: {{why}}", { why: stepWhyLine(output) || t("worker.noOutput", "출력 없음") });
  }
  const pictured = (turn.role === "tool_result" ? turn.images : turn.outputImages)?.length ?? 0;
  if (pictured > 0 && output.trim() === "") return t("worker.stepImages", "이미지 {{n}}장", { n: pictured });
  switch (kind) {
    case "read":
      return output === "" ? "" : t("worker.stepLines", "{{n}}줄", { n: stepLineCount(output) });
    case "grep": {
      const found = output.trim() === "" ? 0 : stepLineCount(output.trim());
      return found > 0 ? t("worker.stepFound", "{{n}}줄 찾음", { n: found }) : t("worker.stepNoMatch", "찾은 것 없음");
    }
    case "bash": {
      const found = stepFoundLines(output);
      return found > 0
        ? t("worker.stepFound", "{{n}}줄 찾음", { n: found })
        : t("worker.stepPrinted", "{{n}}줄 출력", { n: stepLineCount(output) });
    }
    case "web": {
      const facts = stepFetchFacts(turn);
      return facts === null ? "" : [facts.status, facts.bytes === null ? null : bytesLabel(facts.bytes)].filter((one) => one !== null).join(" · ");
    }
    case "websearch": {
      const found = stepSearchCount(output);
      return found > 0 ? t("worker.stepResults", "결과 {{n}}개", { n: found, s: found === 1 ? "" : "s" }) : "";
    }
    case "edit":
    case "write":
      return stepEditTally(turn);
    case "task":
      return "";
    case "todo": {
      const todos = row.__todos ?? [];
      return todos.length > 0
        ? t("worker.stepTodoDone", "{{done}}/{{total}} 완료", {
          done: todos.filter((todo) => todo.status === "completed").length,
          total: todos.length,
        })
        : "";
    }
    default:
      return stepFirstLine(output);
  }
}

/* How long a call took by the file's own stamps, from `from`'s start to `to`'s answer. A line the file
 * did not stamp was read at the moment the window read it — lines read in one batch share one time — so
 * a length is said only when both its ends carry a time from the file, and only when it comes to
 * something: nothing is better than 「0.0초」, which says a time nobody knows (t-18702). A length under
 * 50 ms is a 0.0 to the eye, and is nothing here too. */
const STEP_TOOK_MIN_MS = 50;

function stepTook(from, to) {
  if (from.fromClock !== false || to.outputFromClock !== false) return "";
  const took = to.outputAt - from.at;
  if (!(took >= STEP_TOOK_MIN_MS)) return "";
  if (took >= 10_000) return elapsedWords(took);
  return t("worker.elapsedShort", "{{s}}초", { s: (took / 1000).toFixed(1) });
}

/* One step's line: a dot for how it stands, what it was and touched, what
 * came of it, how long it took — the summary of the row (t-22100). The dot is
 * one empty `span` the row's state colours (`shell.css`): quiet before its
 * answer, the done ink once it came back, the failure's ink when it failed,
 * the agent's accent beating while it is out. A summary holds no controls, so
 * the file's door and the copies stand in the body — the doors a shell step's
 * first lines carry are the one exception (`dressStepOut`). Its Tab, Enter and
 * Space, while it has focus, are its own — the window's key sink
 * (`rearmKeySink`) would otherwise take them for the terminal. */
function stepLineNode() {
  const line = document.createElement("summary");
  line.className = "helper-step-line";
  line.dataset.keyboardOwner = "true";
  const dot = document.createElement("span");
  dot.className = "helper-step-dot";
  dot.setAttribute("aria-hidden", "true");
  const what = document.createElement("span");
  what.className = "helper-step-what";
  const kind = document.createElement("span");
  kind.className = "helper-step-kind";
  const target = document.createElement("span");
  target.className = "helper-step-target";
  what.append(kind, " ", target);
  const res = document.createElement("span");
  res.className = "helper-step-res";
  const meta = document.createElement("span");
  meta.className = "helper-step-meta";
  line.append(dot, what, res, meta);
  return line;
}

/* A page read's result as the approved mockup draws it, 「200 · 256 KB」: the
 * status in the ink of how it went — the done ink for a success, the
 * failure's for anything else — and the size beside it. Written only when the
 * facts move. */
function dressFetchResult(node, facts) {
  const said = `${facts.status}|${facts.bytes ?? ""}|${locale}`;
  if (node.__fetch === said) return;
  node.__fetch = said;
  const status = document.createElement("span");
  status.className = `helper-step-status ${facts.status >= 200 && facts.status < 300 ? "is-ok" : "is-bad"}`;
  status.textContent = String(facts.status);
  node.replaceChildren(status, ...(facts.bytes === null ? [] : [` · ${bytesLabel(facts.bytes)}`]));
}

/* A step's line from its turn — at birth, and again while it is out. Every
 * write is guarded, so a quiet poll costs no mutation. */
function dressStepLine(row, turn, words, state) {
  const line = row.firstElementChild;
  writeTextContent(line.querySelector(".helper-step-kind"), state.todo ? t("worker.todoHead", "할 일 갱신") : stepLook(row.__kind).word());
  const orphan = row.__kind === "result";
  writeTextContent(line.querySelector(".helper-step-target"), state.todo ? ""
    : orphan ? resultOnlyTarget(turn.text) : stepTitleWords(row.__kind, words.arg, words.whole));
  let res = "";
  if (state.out) res = state.out;
  else if (orphan && !state.failed) res = t("worker.stepResultArrived", "결과만 도착");
  else if (state.output !== undefined) res = stepResultWords(row.__kind, turn, state.output, state.failed, row);
  const resNode = line.querySelector(".helper-step-res");
  const facts = row.__kind === "web" && state.output !== undefined && !state.failed ? stepFetchFacts(turn) : null;
  if (facts?.status !== null && facts?.status !== undefined) {
    dressFetchResult(resNode, facts);
  } else {
    resNode.__fetch = undefined;
    writeTextContent(resNode, res);
  }
  writeTextContent(line.querySelector(".helper-step-meta"), stepTook(turn, turn));
  // A shell step's first lines stand under its line (t-22100); a failed one's
  // too — they are what it said when it failed.
  // Tool output stays inside its details; the live transcript stays compact.
  row.querySelector(":scope > .helper-step-out")?.remove();
}

/* ---- a shell step's first lines (t-22100) ------------------------------------
 *
 * The approved conversation shows what a shell step printed under its line,
 * the way a person glances at a terminal: as many lines as make a tool's
 * words long (`CHAT_CLIP.lines`), the rest behind the row's chevron, in its
 * body. They stand inside the summary — a closed `details` shows nothing else
 * — as one block of preformatted words, so a page of steps pays one node a
 * shell step and one more for each `path:line` in its lines, which is a door
 * to the file at that line (`openStepOutDoor`; one listener on the list for
 * all of them, `keepToFoot`). A row born far from view takes its lines when
 * it comes within reach, as an answer takes its prose (`shelvable`, B1). */
function stepOutLines(output) {
  return output.replace(/\n+$/, "").split("\n").slice(0, CHAT_CLIP.lines).join("\n");
}

/* The lines as words and doors: a line that opens with `path:line` stands as
 * its door, then the rest of the line after two spaces (the mockup's
 * 「Carousel.tsx:16  const …」). */
function stepOutParts(text, preserve = false) {
  const parts = [];
  let plain = "";
  let links = 0;
  text.split("\n").forEach((line, at) => {
    if (at > 0) plain += "\n";
    const hit = STEP_HIT_RE.exec(line);
    if (!hit || links >= 128) {
      plain += line;
      return;
    }
    if (plain !== "") parts.push(plain);
    plain = "";
    links += 1;
    const door = document.createElement("span");
    door.className = "helper-out-path";
    door.tabIndex = 0;
    door.setAttribute("role", "link");
    door.dataset.path = hit[1];
    door.dataset.line = hit[2];
    door.textContent = `${hit[1]}:${hit[2]}`;
    parts.push(door);
    plain += preserve ? line.slice(hit[0].length) : `  ${line.slice(hit[0].length + 1)}`;
  });
  if (plain !== "") parts.push(plain);
  return parts;
}

/* Keep a shell step's lines as its output says — a row away on the shelf
 * only remembers them. */
function dressStepOut(row, output) {
  if (row.__outText === undefined && row.__cold) shelveBorn(row);
  row.__cold = false;
  row.__outText = output;
  if (row.__shelved) return;
  const line = row.firstElementChild;
  const shown = stepOutLines(output);
  let out = line.querySelector(":scope > .helper-step-out");
  if (shown.trim() === "") {
    out?.remove();
    writeClass(row, "has-out", false);
    return;
  }
  writeClass(row, "has-out", true);
  if (out?.__said === shown) return;
  if (!out) {
    out = document.createElement("span");
    out.className = "helper-step-out";
    line.appendChild(out);
  }
  out.__said = shown;
  out.replaceChildren(...stepOutParts(shown));
}

/* A door in a shell step's lines, pressed: the file at that line, measured
 * from the session's checkout as every door on this page is (`helperBase`). */
function openStepOutDoor(list, door) {
  const run = list.__run;
  if (!run) return;
  openPath(resolveDocPath(helperBase(run), door.dataset.path), { preview: true, line: Number(door.dataset.line) });
}

/* A step's body, built the first time its row opens and followed from then
 * on — a result that joins a row already open comes into it (`dressToolTurn`).
 * The file the call touched is a door at its top; then what it handed back as
 * pictures, its edit's diff, and the two sides of its call, IN and OUT, each
 * with its copy. A todo call's body is its list. */
function paintStepBody(row, run) {
  row.__opened = true;
  dressStepBody(row, row.__turn, run);
}

function dressStepBody(row, turn, run) {
  let body = row.querySelector(":scope > .helper-step-body");
  if (!body) {
    body = document.createElement("div");
    body.className = "helper-step-body";
    row.appendChild(body);
  }
  const words = toolWords(turn);
  const output = turn.role === "tool_result" ? turn.text : turn.output;
  dressToolFile(row, turn, run);
  const images = turn.role === "tool_result" ? turn.images : turn.outputImages;
  if (images?.length > 0 && !body.querySelector(":scope > .helper-images")) {
    const pills = imagePillsNode(run, images);
    body.appendChild(pills);
    const list = pageTurnsOf(row);
    if (list) watchImagePills(list, pills);
  }
  if (row.__todos) {
    if (row.__todos.length > 0 && !body.querySelector(":scope > .helper-todos")) body.appendChild(todoListNode(row.__todos));
    return;
  }
  const edits = turn.tool?.edits ?? [];
  if (edits.length > 0 && !body.querySelector(":scope > .helper-tool-diff")) body.appendChild(toolDiffNode(edits, words.arg));
  // What the diff and the file's door already say is not said again in IN.
  const input = edits.length > 0 || turn.tool?.file?.path ? "" : words.input;
  dressToolBody(body, input, output ?? "", () => outCodeOf(turn, words, output));
}

/* A step's row — a closed details with its line; its body waits for the
 * first press. */
function stepRowNode(run, turn, spoken, cold = false) {
  const row = document.createElement("details");
  row.className = "helper-turn is-tool";
  row.dataset.turn = String(turn.seq);
  row.__turn = turn;
  row.__kind = stepKindOf(turn, run);
  row.appendChild(stepLineNode());
  row.__paint = paintStepBody;
  // A shell step born far from view keeps no lines of its own until it is in
  // reach (B1, `dressStepOut`).
  row.__cold = cold;
  dressToolTurn(row, turn, run, spoken);
  return row;
}

/* ---- steps of one kind in a row ---------------------------------------------
 *
 * A row of steps stands for its members: "file read ×6", the first one's
 * target and that five more stand behind it, opening to the members as one
 * closed line each. Its `data-turn` is its last member's — the list's keys
 * (`syncHelperTurns`) are the newest turn drawn. Only settled steps that did
 * not fail fold; a row a person opened is never folded away from under them. */
function runRowNode(run, turns) {
  const row = document.createElement("details");
  row.className = "helper-turn is-tool is-run is-done";
  row.__kind = stepKindOf(turns[0], run);
  row.__members = [...turns];
  row.__turn = turns.at(-1);
  row.dataset.turn = String(row.__turn.seq);
  row.appendChild(stepLineNode());
  row.__paint = paintRunBody;
  dressRunLine(row);
  return row;
}

/* The row says what was done and the first one done — 「명령 6개 실행 ls -la」
 * — and how many more stand behind it in the quiet result slot, not as more
 * words of the first one's (t-81525 C7). */
function dressRunLine(row) {
  const line = row.firstElementChild;
  const turns = row.__members;
  writeTextContent(line.querySelector(".helper-step-kind"), row.__kind === "bash"
    ? t("worker.stepShellRun", "명령 {{n}}개 실행", { n: turns.length })
    : t("worker.stepRun", "{{kind}} {{n}}개", { kind: stepLook(row.__kind).word(), n: turns.length }));
  const first = toolWords(turns[0]);
  writeTextContent(line.querySelector(".helper-step-target"), stepTitleWords(row.__kind, first.arg, first.whole));
  writeTextContent(line.querySelector(".helper-step-res"), t("worker.stepMore", "외 {{n}}개", { n: turns.length - 1 }));
  writeTextContent(line.querySelector(".helper-step-meta"), stepTook(turns[0], turns.at(-1)));
}

/* The members, built the first time the row opens and as they join after. */
function paintRunBody(row, run) {
  let body = row.querySelector(":scope > .helper-run-body");
  if (!body) {
    body = document.createElement("div");
    body.className = "helper-run-body";
    row.appendChild(body);
  }
  for (let at = body.children.length; at < row.__members.length; at += 1) {
    body.appendChild(stepRowNode(run, row.__members[at], -1));
  }
}

/* A settled step of `kind`: it came back, it did not fail, it is not a todo. */
function stepSettled(row, kind) {
  return row.classList.contains("is-tool") && row.classList.contains("is-done") && row.__kind === kind && kind !== "todo";
}

/* What a step may fold into: a settled step of its kind that is closed, or a
 * row of such steps, open or not. What may fold away: a closed settled step. */
function stepReceives(row, kind) {
  return stepSettled(row, kind) && (row.classList.contains("is-run") || !row.open);
}

function stepFolds(row, kind) {
  return stepSettled(row, kind) && !row.open;
}

/* Whether the tool turn about to be drawn folds into `before`, the row above
 * it: it came back whole and it is of the same kind. */
function stepJoins(before, turn, kind) {
  return before !== null && turn.role === "tool" && turn.output !== undefined && turn.outputError !== true &&
    stepReceives(before, kind);
}

/* A step leaving the list for the row that folds it: the shelf forgets it
 * first — a shell step's lines are watched (t-22100), and a row the watcher
 * still holds is a row the page keeps alive. */
function dropStep(row) {
  if (row.parentElement) forgetShelf(row.parentElement, row);
  row.remove();
}

/* `turn` joins `before` — a step, which becomes a row of two, or a row of
 * steps already. Returns the row that stands. */
function absorbStep(run, before, turn) {
  let row = before;
  if (!before.classList.contains("is-run")) {
    row = runRowNode(run, [before.__turn]);
    if (before.parentElement) forgetShelf(before.parentElement, before);
    before.replaceWith(row);
  }
  row.__members.push(turn);
  row.__turn = turn;
  row.dataset.turn = String(turn.seq);
  row.querySelector(":scope > .helper-run-body")?.appendChild(stepRowNode(run, turn, -1));
  dressRunLine(row);
  return row;
}

/* A step that was out has come back whole: it folds into the row before it,
 * and takes in the rows after it that came back before it did — calls run
 * side by side and answer in any order. */
function foldSettledStep(row, run) {
  const kind = row.__kind;
  if (!stepFolds(row, kind)) return;
  let at = row;
  const before = row.previousElementSibling;
  if (before && stepReceives(before, kind)) {
    at = absorbStep(run, before, row.__turn);
    dropStep(row);
  }
  for (let next = at.nextElementSibling; next && stepFolds(next, kind); next = at.nextElementSibling) {
    for (const turn of next.__members ?? [next.__turn]) at = absorbStep(run, at, turn);
    dropStep(next);
  }
}

/* The keyboard, put back on what stands for `row` now that the row was
 * rebuilt: its line. */
function landFocus(row) {
  row.firstElementChild?.focus({ preventScroll: true });
}

/* ---- a thought is one line (t-15682) -----------------------------------------
 *
 * The line is what the thought was about — the terminal's own rule for what
 * a thought is doing (`live_heading`, t-5872, held to its test cases by
 * `testConversationSteps`): a `**heading**` that opens a line wins; without one,
 * the newest complete sentence (a run ended by a newline, by a stop followed by
 * white space — so `src/app.rs` and `v1.2` end nothing, nor does the `1.` of a
 * list — or by a full-width stop). A thought still going says nothing until a
 * sentence has closed (`null`: the row keeps the word it has, and a half-written
 * sentence never flashes on it); one that is over (`finished`) counts its
 * unfinished tail, so it always has a line. The terminal cuts at 48 columns; the
 * page's line is cut only at THOUGHT_LINE_MAX characters. */
const THOUGHT_LINE_MAX = 160;

function thoughtLeadingBold(text) {
  const open = text.indexOf("**");
  if (open < 0) return null;
  if (text.slice(text.lastIndexOf("\n", open - 1) + 1, open).trim() !== "") return null;
  const close = text.indexOf("**", open + 2);
  if (close < 0) return null;
  const inner = text.slice(open + 2, close).trim();
  return inner === "" ? null : inner;
}

/* The markdown a line opens with — a list marker, a heading hash, emphasis
 * stars, code ticks — is noise in a title. */
function thoughtClean(segment) {
  let rest = segment.trim();
  for (;;) {
    let next = rest.replace(/^[#>\-*•\s]+/, "");
    const numbered = /^\d+[.)]\s+/.exec(next);
    if (numbered) next = next.slice(numbered[0].length);
    if (next === rest) break;
    rest = next;
  }
  return rest.replaceAll("**", "").replaceAll("`", "").trim();
}

function thoughtFit(line) {
  return line.length > THOUGHT_LINE_MAX ? `${line.slice(0, THOUGHT_LINE_MAX - 1)}…` : line;
}

function thoughtHeading(text, finished = false) {
  const bold = thoughtLeadingBold(text);
  if (bold !== null) return thoughtFit(thoughtClean(bold));
  let last = null;
  let start = 0;
  for (let at = 0; at < text.length; at += 1) {
    const mark = text[at];
    let ends = mark === "\n" || mark === "。" || mark === "！" || mark === "？";
    if (mark === "." || mark === "!" || mark === "?") {
      const run = text.slice(start, at).trimStart();
      ends = (at + 1 === text.length || /\s/.test(text[at + 1])) && run !== "" && !/^\d+$/.test(run);
    }
    if (!ends) continue;
    const segment = text.slice(start, at).trim();
    if (segment !== "") last = segment;
    start = at + 1;
  }
  if (last !== null) {
    const line = thoughtClean(last);
    if (line !== "") return thoughtFit(line);
  }
  const open = thoughtClean(text.slice(start));
  return finished || open.length > THOUGHT_LINE_MAX ? thoughtFit(open) : null;
}

/* A thought's line (t-22100): how long it thought, then what it was about —
 * the lead first, then the heading (「🧠 2초 목록 화면부터 ›」). The lead is
 * the line's word for what came of the thought, so it wears the class a
 * step's result wears (`helper-step-res`) and is read there.
 *
 * The lead is a mark, not a word (the person, 2026-11-05: 「생각이라는
 * 글씨보다 아이콘 두뇌」): the brain the effort chip already wears, then the
 * seconds once they are known. The words — 「생각 2초」, 「생각 중…」 — stay
 * inside the lead as its only text, out of sight, for a reader that speaks
 * the line; the seconds an eye reads are drawn beside the mark and hidden
 * from that reader, which hears them in the words already
 * (`writeThoughtLead`). */
function thoughtLineNode() {
  const line = document.createElement("summary");
  line.className = "helper-step-line";
  line.dataset.keyboardOwner = "true";
  const label = document.createElement("span");
  label.className = "helper-step-res helper-thought-lead";
  const words = document.createElement("span");
  words.className = "helper-thought-words";
  const time = document.createElement("span");
  time.className = "helper-thought-time";
  time.setAttribute("aria-hidden", "true");
  label.append(iconNode("brain"), words, time);
  const what = document.createElement("span");
  what.className = "helper-step-what";
  const target = document.createElement("span");
  target.className = "helper-step-target";
  what.appendChild(target);
  line.append(label, what);
  return line;
}

/* A thought's row — closed, one line, the body painted the first time it
 * opens: a long run thinks often, and a page that rendered every thought up
 * front would pay for words nobody unfolded. */
function thoughtRowNode(className, run) {
  const row = document.createElement("details");
  row.className = className;
  row.appendChild(thoughtLineNode());
  const body = document.createElement("div");
  body.className = "helper-thought-body";
  row.appendChild(body);
  row.__paint = paintThoughtBody;
  return row;
}

function paintThoughtBody(row, run) {
  const body = row.querySelector(":scope > .helper-thought-body");
  if (row.classList.contains("is-streaming")) writeTextContent(body, row.__text ?? "");
  else if (!body.hasChildNodes()) paintHelperProse(body, row.__turn.text, helperBase(run));
}

/* The open body of a thought that is going, written once a frame with its
 * newest words — thirty deltas a second arrive, as into an answer
 * (`paintLiveAnswer`) — and not by a frame that finds words in it chosen: a
 * write would collapse them. The next delta after they are let go brings the
 * newest words in. */
function paintLiveThought(row) {
  if (row.__bodyFrame !== undefined) return;
  row.__bodyFrame = requestAnimationFrame(() => {
    row.__bodyFrame = undefined;
    if (!row.isConnected || !row.open) return;
    const body = row.querySelector(":scope > .helper-thought-body");
    if (!wordsChosenIn(body)) writeTextContent(body, row.__text ?? "");
  });
}

/* A piece of live text with nothing in it is no row: a voice that opens and
 * closes a block without a word (a thought it keeps to itself) said nothing
 * to show. */
function liveWords(piece) {
  return typeof piece.text === "string" && piece.text.trim() !== "";
}

/* The row that already stands for a piece of live text: the same voice, and
 * the words it shows — or the beginning of the piece's newer ones, for live
 * text only ever grows. A piece the transcript has carried leaves the live
 * list while its neighbours stay, so the row left over is the one that stood
 * for it, wherever it stands — not the last. */
function streamingRowOf(rows, claimed, piece) {
  const free = rows.filter((row) => !claimed.has(row) && row.dataset.role === piece.role);
  return free.find((row) => row.__text === piece.text) ??
    free.find((row) => piece.text.startsWith(row.__text ?? "")) ?? null;
}

/* The line of a thought that streams: what it has said so far while it goes
 * (`thoughtHeading` keeps the row's word until a sentence has closed), and
 * once it is over the newest sentence it ended on, under the bare word — 「생각
 * 중…」 is for a thought that goes. The row is the same node either way, so a
 * body being read and the keyboard stay where they are until its turn takes
 * its place. */
function dressStreamingThought(row, piece) {
  const over = piece.done === true;
  const heading = thoughtHeading(piece.text, over);
  if (heading !== null) writeTextContent(row.querySelector(".helper-step-target"), heading);
  writeClass(row, "is-done", over);
  writeThoughtLead(row, over ? thoughtLabel(piece) : t("worker.thinking", "생각 중…"), over ? piece : null);
  if (row.open) paintLiveThought(row);
}

/* The words a streaming thought was saying are this turn: the row that will
 * stand for the turn — on a folded page the pill it went into — is noted on
 * the streaming row it replaces, with the turn's number, so that what a
 * reader had of the streaming row can pass to it when that row goes. A turn
 * names the first thought not yet taken whose words it begins with, wherever
 * that row stands among the streaming ones. */
function noteThoughtSettled(list, turn, row) {
  const words = turn.text.trim();
  for (const streaming of list.querySelectorAll(":scope > .is-streaming.is-thinking")) {
    const said = (streaming.__text ?? "").trim();
    if (streaming.__settled === undefined && said !== "" && words.startsWith(said)) {
      streaming.__settled = { row, seq: turn.seq };
      return;
    }
  }
}

/* A streaming row goes. A thought that was being read — its line open, or the
 * keyboard on it — hands both to the row of the turn that stands in its place,
 * so it does not close under the reader; a thought nobody opened is just gone.
 * In a pill the turn has a row only while the pill is open (t-81525 B2): a
 * thought open in front of the reader opens the pill to it, and one that only
 * held the keyboard, in a closed pill, hands it to the pill's head
 * (t-81786 P3-5). */
function removeStreamingRow(stale, run) {
  // An answer that was read as it came: the turn standing in its place — the
  // nearest answer above, when it opens with the same words — keeps its long
  // code open (`keepCodeOpenIn`).
  if (!stale.classList.contains("is-thinking")) {
    const said = (stale.__text ?? "").trim().slice(0, 200);
    for (let row = stale.previousElementSibling; row && said !== ""; row = row.previousElementSibling) {
      if (!row.classList.contains("is-assistant") || row.classList.contains("is-streaming")) continue;
      if (cleanseAssistantText(row.__turn?.text ?? "").trim().startsWith(cleanseAssistantText(said).trim())) keepCodeOpenIn(row);
      break;
    }
  }
  const held = stale.firstElementChild === document.activeElement;
  let row = stale.__settled?.row;
  if (row?.isConnected && row.classList.contains("helper-group")) {
    const pill = row;
    if (stale.open && !pill.__open) openActivityPill(pill, true);
    row = pill.querySelector(`:scope > .helper-group-body > [data-turn="${stale.__settled.seq}"]`);
    if (!row && held) landFocus(pill);
  }
  if (row?.isConnected) {
    if (stale.open && !row.open) {
      row.open = true;
      paintThoughtBody(row, run);
    }
    if (held) landFocus(row);
  }
  stale.remove();
}

/* ---- the foot line says what is going on (t-15682) ---------------------------
 *
 * While the turn is out the line at the foot names what the agent is doing
 * now, in the words the rows above wear: the step that is out, else the newest
 * thought that is going. A thought that is over (`is-done`) is history, and the
 * first of several streaming ones is not the one going. Nothing to name, and it
 * keeps the CLI's own verb. */
function nowWordsOf(list) {
  if (!list) return "";
  const out = [...list.querySelectorAll(":scope > .is-tool.is-live")].at(-1);
  if (out) {
    const line = out.firstElementChild;
    return `${line.querySelector(".helper-step-kind").textContent} ${line.querySelector(".helper-step-target").textContent}`.trim();
  }
  const going = [...list.querySelectorAll(":scope > .is-streaming.is-thinking:not(.is-done)")].at(-1);
  const thinking = going?.querySelector(".helper-step-target")?.textContent ?? "";
  if (thinking !== "") return thinking;
  // The answer is being written (t-22100): the phase the provider's own stream
  // says it is in, in the window's words — an answer the stream said is over
  // and that waits for the transcript is not being written.
  const writing = [...list.querySelectorAll(":scope > .is-streaming.is-assistant")].some((row) => row.__over !== true);
  return writing ? t("worker.nowWriting", "답을 쓰는 중") : "";
}

/* ---- the foot line, when no row is out to name (t-18702) ----------------------------
 *
 * The line names the step or thought that is going, or the answer being written (`nowWordsOf`). With
 * none, it says what the page's card last said it was doing: a helper's page reads its own card — the
 * activity zo's `subagents` frame names for each helper, filed under `sub:<term>:<id>` — and a pane's
 * conversation reads what its own channel's `session_status` says (`paneNow`). A wire page names its
 * own live rows. With nothing known it says the window's own word that the agent is working — for every
 * agent (t-22100): a CLI's turning verbs (Claude Code's 「Pondering…」) and a static English word (zo's
 * 「Working…」) are filler the window would be reading aloud, not what the agent is doing. */
function helperCardOf(run) {
  return `sub:${run.term}:${run.helper.id}`;
}

function nowActivityOf(run) {
  if (run.wire) return null;
  if (isHelperPage(run)) return newestActivity(helperCardOf(run)) ?? null;
  return run.helper?.id === PANE_LOG_ID ? paneNow.get(run.term) ?? null : null;
}

/* The kind an activity's verb is drawn by: the catalog's todo tool; else the word the core reduced the
 * tool to, which is the key of the step rows' kinds; else a kind of its own, worded as the tool's own name. */
function activityKindOf(verb, run) {
  const todo = agentVoice(run.agent).todo_tool;
  if (todo && verb === todo) return "todo";
  return STEP_LOOKS.has(verb) ? verb : `tool:${verb}`;
}

/* The verbs a status card carries that name no tool of the core's, with the page's own words for them
 * (an empty word: a fact the page has none for, so the line falls back). They are zo's protocol, spelled
 * once, here: `session_status.activity.verb` says waiting, reconnecting, reasoning silently, quiet and
 * compacting (`tui/strings.rs` ACTIVITY_*, `StatusActivity::verb` in `tui/view.rs`), and a zo helper's
 * card says a bare working before its first call (`session/subagent_progress.rs`). A source contract
 * holds this table to those spellings, so a word zo changes breaks that test instead of the line quietly
 * naming nothing. */
const ZO_STATUS_WORDS = {
  waiting: () => t("worker.nowWaiting", "답을 기다리는 중"),
  reconnecting: () => t("worker.nowReconnecting", "다시 연결하는 중"),
  "reasoning silently": () => t("worker.nowThinking", "생각하는 중"),
  compacting: () => t("worker.nowCompacting", "대화를 줄이는 중"),
  quiet: () => "",
  working: () => "",
};

/* What one activity says, in the words the step rows wear — the same kind words and the same titles —
 * and, for the facts an agent's status carries that are no tool, in the page's own (`ZO_STATUS_WORDS`).
 * An activity that is over names nothing. */
function nowActivityWords(activity, run) {
  if (!activity || activity.phase !== "started" || typeof activity.verb !== "string") return "";
  if (Object.hasOwn(ZO_STATUS_WORDS, activity.verb)) return ZO_STATUS_WORDS[activity.verb]();
  const kind = activityKindOf(activity.verb, run);
  const target = kind === "todo" || typeof activity.target !== "string" ? "" : activity.target;
  return `${stepLook(kind).word()} ${stepTitleWords(kind, target)}`.trim();
}

function nowSaidOf(list, run) {
  return nowWordsOf(list) || nowActivityWords(nowActivityOf(run), run) || t("worker.busy", "작업 중…");
}

/* ---- a finished helper opens on its report (t-15682) --------------------------
 *
 * A helper that finished has one thing to say — the answer it ended on — and
 * its page opens on that: the report stands at the top of the list, whole,
 * and what the helper did folds under one door, its steps and thoughts and
 * what it said on the way out of sight until the door is pressed. The list
 * says so with `is-reported` (and `is-unfolded` while the door is open), so
 * no row is written to fold it. A page whose reader has gone up the list is
 * left as it stands. */
function helperReportOf(run) {
  const id = run.helper?.id;
  if (run.status !== "done" || id === WIRE_LOG_ID || id === PANE_LOG_ID) return null;
  // The report is the last thing the helper SAID. What it did after saying it — a
  // hand-in call, a closing thought — leaves it standing, so long as every call
  // came back and no person cut the helper short: a call with no answer, or the
  // person's stop, means it was cut off in the middle of its work, and what it
  // said before was not its last word. A last answer with nothing in it is no
  // report, and an earlier answer is never looked back for in its place.
  const turns = run.helper.turns;
  let closing = false;
  for (let at = turns.length - 1; at >= 0; at -= 1) {
    const turn = turns[at];
    if (turn.role === "assistant") {
      if (cleanseAssistantText(turn.text) === "") return null;
      return closing && run.helper.stopRecord === "stopped_by_person" ? null : turn;
    }
    if (turn.role === "user" || (turn.role === "tool" && turn.output === undefined)) return null;
    closing = true;
  }
  return null;
}

function helperStepCount(run) {
  return run.helper.turns.filter((turn) => turn.role === "tool" || turn.role === "tool_result").length;
}

/* What a helper did, counted for the strip under its brief (t-18702): every step once, the kinds in the
 * order each first came (a Map keeps it), how many failed. A row's kind is the one its line is drawn by
 * (`stepKindOf`), so the strip and the rows say the same words. */
function helperTally(run) {
  const kinds = new Map();
  let total = 0;
  let failed = 0;
  for (const turn of run.helper.turns) {
    if (turn.role !== "tool") continue;
    total += 1;
    const kind = stepKindOf(turn, run);
    kinds.set(kind, (kinds.get(kind) ?? 0) + 1);
    if (turn.outputError === true) failed += 1;
  }
  // The page holds the helper's last turns only (`HELPER_TURN_CAP`): once the
  // first it holds is not the conversation's first, the strip counts the
  // recent steps, and the head's whole count (the roster's) is a bigger number.
  const partial = run.helper.turns.length > 0 && openingTurnOf(run.helper) === null;
  return { total, failed, kinds, partial };
}

function paintReportDoor(list, card) {
  // What the report folds is what the rail stands for (t-22100).
  askTurnRail(list);
  const door = card.__door;
  const n = helperStepCount(card.__run);
  const open = list.classList.contains("is-unfolded");
  writeHidden(door, n === 0);
  writeAttribute(door, "aria-expanded", open ? "true" : "false");
  writeTextContent(door, open
    ? t("worker.reportClose", "한 일 {{n}}개 접기", { n })
    : t("worker.reportOpen", "한 일 {{n}}개 펼치기", { n }));
}

function reportNode(list, run, turn) {
  const card = document.createElement("section");
  card.className = "helper-report";
  card.setAttribute("aria-label", t("worker.report", "보고"));
  const label = document.createElement("p");
  label.className = "helper-report-label";
  label.textContent = t("worker.report", "보고");
  const said = document.createElement("div");
  said.className = "helper-said helper-report-said";
  paintAnswerProse(said, turn, run);
  const door = document.createElement("button");
  door.type = "button";
  door.className = "helper-report-door";
  door.dataset.keyboardOwner = "true";
  door.addEventListener("click", () => {
    writeClass(list, "is-unfolded", !list.classList.contains("is-unfolded"));
    paintReportDoor(list, card);
  });
  card.append(label, said, helperActionsNode(turn), door);
  card.__door = door;
  card.__run = run;
  card.__turn = turn;
  return card;
}

function dropHelperReport(list, card) {
  card.remove();
  card.__said?.classList.remove("is-said-above");
  list.__report = null;
  writeClass(list, "is-reported", false);
  writeClass(list, "is-unfolded", false);
}

/* Keeps the list's report as the run has it. Returns true when the report has
 * just been put up — the list then starts at its top, where the report is. */
function syncHelperReport(list, run) {
  const turn = helperReportOf(run);
  const held = list.__report ?? null;
  if (turn === null) {
    if (held) dropHelperReport(list, held);
    return false;
  }
  if (held?.__turn === turn) {
    paintReportDoor(list, held);
    return false;
  }
  if (!held && !chatFollows(list)) return false;
  if (held) dropHelperReport(list, held);
  const card = reportNode(list, run, turn);
  const anchor = [...list.children].find((child) => child.dataset.turn !== undefined && !child.classList.contains("is-user")) ?? null;
  list.insertBefore(card, anchor);
  list.__report = card;
  card.__said = list.querySelector(`:scope > .helper-turn.is-assistant[data-turn="${turn.seq}"]`);
  card.__said?.classList.add("is-said-above");
  writeClass(list, "is-reported", true);
  paintReportDoor(list, card);
  // The report is read from its top: the list goes there and stops following
  // its foot — unless it all fits, when there is no foot to be away from.
  list.scrollTop = 0;
  chatFollowState(list).away = chatFootGap(list) >= CHAT_FOLLOW.slack;
  paintFootDoor(list);
  return true;
}

/* ---- the turn rail (t-22100) --------------------------------------------------
 *
 * The approved conversation stands a rail of its rows at the list's left: a
 * tick for each row the list shows — the person's longer, a step that failed
 * in the failure's ink, and one on the accent, as long as the person's: the row
 * the rail stands at (`railAt`) — so a long conversation is a length a person
 * can see and go along. A press anywhere on
 * the rail goes to the row of the tick nearest it; the rail's handle takes the
 * keyboard (Up and Down a row, Page Up and Down a rail's worth, Home and End
 * the ends) and is announced as a slider over the rows. A long conversation
 * keeps in the page only the ticks the rail has room for — the stretch of them
 * around the rows in view — so 400 rows stand some seventy ticks, not 400.
 *
 * It is asked again when the rows change (`syncHelperTurns`), when the list
 * scrolls (at its own pace, `CHAT_RAIL_SCROLL_MS`) and when its box changes;
 * it writes only what changed, and never for a word that streams — a streaming row is no row of
 * the list's, and words move no row while the reader is up the list. Every
 * paint that wrote is counted (`__paints`), so that promise is a number a test
 * reads. The rows in view are found by halving the list, not by a watcher on
 * every row: an observer of 400 rows is asked about all of them on every
 * frame a stream changes the page. */
function turnRailNode(list) {
  const rail = document.createElement("div");
  rail.className = "chat-rail";
  // The ticks are a way to a turn, and the pointer is told so (t-81525 C10).
  rail.dataset.tip = t("worker.railTip", "차례로 가기");
  const handle = document.createElement("div");
  handle.className = "chat-rail-handle";
  handle.setAttribute("role", "slider");
  handle.setAttribute("aria-orientation", "vertical");
  handle.setAttribute("aria-label", t("worker.railLabel", "대화의 행"));
  handle.setAttribute("aria-valuemin", "1");
  handle.tabIndex = 0;
  // Its keys are its own — the window's key sink (`rearmKeySink`) would
  // otherwise take them for the terminal.
  handle.dataset.keyboardOwner = "true";
  rail.appendChild(handle);
  rail.__list = list;
  rail.__paints = 0;
  list.__rail = rail;
  rail.addEventListener("click", (event) => {
    const tick = event.target instanceof Element ? event.target.closest(".chat-rail-tick") : null;
    const row = (tick ?? nearestRailTick(rail, event.clientY))?.__row;
    if (row?.isConnected) railJump(list, row, { focus: true });
  });
  handle.addEventListener("keydown", (event) => {
    const rows = railRows(list);
    if (rows.length === 0) return;
    const at = railAt(list, rows);
    // Enter goes into the row the handle stands on; the arrows keep the
    // handle, so a second press still moves it.
    if (event.key === "Enter") {
      event.preventDefault();
      railJump(list, rows[railAt(list, rows)], { focus: true });
      return;
    }
    const page = Math.max(1, railRoom(rail) - 1);
    const to = {
      ArrowUp: at - 1, ArrowDown: at + 1, PageUp: at - page, PageDown: at + page, Home: 0, End: rows.length - 1,
    }[event.key];
    if (to === undefined) return;
    event.preventDefault();
    const index = Math.min(rows.length - 1, Math.max(0, to));
    list.__railAt = rows[index];
    railJump(list, rows[index]);
  });
  // The list's own scroll asks the rail at its own pace (`askTurnRailScrolled`);
  // a press that left the handle on a row keeps that row its value until the
  // person moves the list.
  list.addEventListener("scroll", () => askTurnRailScrolled(list), { passive: true });
  for (const kind of ["wheel", "touchmove"]) list.addEventListener(kind, () => { list.__railAt = null; }, { passive: true });
  return rail;
}

/* The rows the rail stands for: the list's own rows that are shown — not a row
 * the Focus view folded away, and, while a finished helper's report stands
 * folded over what it did, only the person's (`is-reported`, shell.css). */
function railRows(list) {
  const folded = list.classList.contains("is-reported") && !list.classList.contains("is-unfolded");
  return [...list.querySelectorAll(":scope > [data-turn]")].filter((row) =>
    !row.hidden && !row.classList.contains("is-said-above") && (!folded || row.classList.contains("is-user")));
}

/* How many ticks the rail has room for: its height over a tick and the gap
 * after it, read off the rail's own tokens once per box. */
function railRoom(rail) {
  const height = rail.clientHeight;
  if (rail.__room?.height === height) return rail.__room.ticks;
  const style = getComputedStyle(rail);
  const gap = parseFloat(style.rowGap) || 0;
  const tick = parseFloat(style.getPropertyValue("--chat-turn-tick-h")) || 0;
  const inner = height - parseFloat(style.paddingTop) - parseFloat(style.paddingBottom);
  const ticks = tick + gap > 0 ? Math.max(0, Math.floor((inner + gap) / (tick + gap))) : 0;
  rail.__room = { height, ticks };
  return ticks;
}

/* The rows in view, as a stretch of `rows`: the first whose box reaches below
 * the list's top and the last whose box starts above its foot, found by
 * halving. `null` while the list has no box. */
function railInView(list, rows) {
  const view = list.getBoundingClientRect();
  if (view.height === 0 || rows.length === 0) return null;
  const firstBelow = (top) => {
    let low = 0;
    let high = rows.length - 1;
    while (low < high) {
      const mid = (low + high) >> 1;
      if (rows[mid].getBoundingClientRect().bottom > top) high = mid;
      else low = mid + 1;
    }
    return low;
  };
  const start = firstBelow(view.top);
  const end = firstBelow(view.bottom);
  return { start, end: end > start && rows[end].getBoundingClientRect().top >= view.bottom ? end - 1 : end };
}

/* The row the handle stands on — the one tick the rail wears on the accent:
 * the row a press or a key went to, while it is still in view; else, with the
 * list at its foot, the newest row (the turn the person follows), and up the
 * list, the first row in view (where they read). */
function railAt(list, rows, seen = railInView(list, rows)) {
  const held = list.__railAt ? rows.indexOf(list.__railAt) : -1;
  if (held >= 0 && seen && held >= seen.start && held <= seen.end) return held;
  if (!seen) return rows.length - 1;
  return chatFootGap(list) < CHAT_FOLLOW.slack ? seen.end : seen.start;
}

/* Ask the rail for a paint on the next frame — one a frame however often it is
 * asked. */
function askTurnRail(list) {
  const rail = list?.__rail;
  if (!rail || rail.__frame) return;
  rail.__frame = requestAnimationFrame(() => {
    rail.__frame = 0;
    if (rail.isConnected) paintTurnRail(rail);
  });
}

/* How often the rail follows a list that scrolls: a paint every scroll frame
 * — the rows gathered, the view halved, some seventy ticks worn again — put
 * 0.075 more of the 400-turn page's scroll frames over 20 ms at a 4x CPU
 * (t-22100, measured with the rail held still); ten a second still moves the
 * accent along with the reader. */
const CHAT_RAIL_SCROLL_MS = 100;

/* The list scrolled: the rail is asked once its pace allows, and so once more
 * after the last scroll, whatever the scroll's own rate. */
function askTurnRailScrolled(list) {
  const rail = list?.__rail;
  if (!rail || rail.__scrolled) return;
  rail.__scrolled = setTimeout(() => {
    rail.__scrolled = 0;
    askTurnRail(list);
  }, CHAT_RAIL_SCROLL_MS);
}

/* The rail as the list stands: the stretch of ticks it has room for, around
 * the rows in view, each tick worn as its row is. Writes only what changed. */
function paintTurnRail(rail) {
  const list = rail.__list;
  const rows = railRows(list);
  const page = list.closest(".is-chat-page");
  rail.__short = rows.length <= 3;
  // Short conversations need the column only when they scroll. A hidden
  // tab has no measurable viewport and keeps its last layout until it returns.
  if (page && !page.classList.contains("is-helper-page") && list.clientHeight > 0) {
    const fits = rail.__short && list.scrollHeight <= list.clientHeight && !rail.contains(document.activeElement);
    writeClass(page, "is-short-chat", fits);
    if (fits) return;
  }
  const room = railRoom(rail);
  const view = railInView(list, rows);
  const seen = view ?? { start: 0, end: -1 };
  const at = rows.length > 0 ? railAt(list, rows, view) : -1;
  const count = Math.min(rows.length, room);
  const middle = Math.floor((count - (seen.end - seen.start + 1)) / 2);
  const from = Math.max(0, Math.min(rows.length - count, seen.start - Math.max(0, middle)));
  let wrote = false;
  const handle = rail.firstElementChild;
  const ticks = rail.getElementsByClassName("chat-rail-tick");
  while (ticks.length > count) {
    ticks[ticks.length - 1].remove();
    wrote = true;
  }
  while (ticks.length < count) {
    const tick = document.createElement("i");
    tick.className = "chat-rail-tick";
    rail.appendChild(tick);
    wrote = true;
  }
  for (let place = 0; place < count; place += 1) {
    const tick = ticks[place];
    const index = from + place;
    const row = rows[index];
    tick.__row = row;
    const wear = `chat-rail-tick${row.classList.contains("is-user") ? " is-user" : ""}${row.classList.contains("is-failed") ? " is-failed" : ""}${index === at ? " is-current" : ""}`;
    if (tick.className !== wear) {
      tick.className = wear;
      wrote = true;
    }
  }
  const value = String(at + 1);
  if (handle.getAttribute("aria-valuemax") !== String(rows.length) || handle.getAttribute("aria-valuenow") !== value) {
    writeAttribute(handle, "aria-valuemax", String(rows.length));
    writeAttribute(handle, "aria-valuenow", value);
    writeAttribute(handle, "aria-valuetext", at < 0 ? "" : t("worker.railAt", "{{n}} / {{total}} · {{what}}", {
      n: at + 1, total: rows.length, what: railRowWords(rows[at]),
    }));
    wrote = true;
  }
  if (wrote) rail.__paints += 1;
}

/* What a row is, in a few words, for the handle's value: the person's words,
 * what a step or a thought was (not a shell step's lines), an answer's first
 * words, a window note's line without its 「원문」 door (t-81525 r2). */
function railRowWords(row) {
  const words = row.querySelector(":scope > .helper-step-line > .helper-step-what") ?? row.querySelector(":scope > .helper-said") ??
    row.querySelector(":scope > .helper-group-cap > .helper-group-words") ??
    row.querySelector(":scope > .helper-window-note-line > .helper-window-note-words")?.firstChild;
  return stepFirstLine(words?.textContent ?? row.getAttribute("aria-label") ?? "");
}

/* The tick nearest a height on the rail, for a press between ticks. */
function nearestRailTick(rail, y) {
  let best = null;
  let gap = Number.POSITIVE_INFINITY;
  for (const tick of rail.getElementsByClassName("chat-rail-tick")) {
    const box = tick.getBoundingClientRect();
    const away = Math.abs(box.top + box.height / 2 - y);
    if (away < gap) {
      gap = away;
      best = tick;
    }
  }
  return best;
}

/* Go to `row`: it stands at the list's top (or `lead` under it), and the list
 * stops following its foot unless the row is the last one. With `focus`, an answer takes the
 * focus too, and with it the list's copy (`watchAnswerActions`). */
function railJump(list, row, { focus = false, lead = 0 } = {}) {
  const view = list.getBoundingClientRect();
  const state = chatFollowState(list);
  state.intent = "up";
  state.at = Date.now();
  // `lead`: the room left above the row — a find's hit stands a third down
  // the view, clear of the bar over its top (`showChatFindHit`).
  list.scrollTop += row.getBoundingClientRect().top - view.top - lead;
  state.away = chatFootGap(list) >= CHAT_FOLLOW.slack;
  paintFootDoor(list);
  askTurnRail(list);
  if (focus && row.tabIndex === -1) row.focus({ preventScroll: true });
}

/* ---- the conversation's state, over the composer (t-22100) --------------------
 *
 * The approved conversation keeps what a person would otherwise ask about
 * over the composer, in one flat stack joined to it: the agent's todo list
 * (「할 일 2/3」 and its items) and the helpers at work in the background
 * (`helperTasksOf`) — facts the window already holds. With nothing to say the
 * stack is not there, so the composer is one card. A message waiting for the
 * turn to end is the composer's own queue, right under, and is said there
 * alone (2026-12-22).
 *
 * Its button opens it to the items, one row each with its state, and the
 * choice is the conversation's (`run.stackOpen`): another tab and back, or
 * another conversation beside it, keeps each its own. It paints when the
 * page paints, when the composer's state moves and when the checkout's status
 * lands — never for a streamed word — and only when what it says changed;
 * every paint that wrote is counted (`__paints`). */
function chatStackNode(run) {
  const stack = document.createElement("section");
  stack.className = "chat-stack";
  stack.hidden = true;
  stack.setAttribute("aria-label", t("worker.stackLabel", "이 대화의 상태"));
  stack.__run = run;
  stack.__paints = 0;
  return stack;
}

/* The newest todo list the conversation's turns hold — the newest call of the
 * catalog's todo tool that did not fail — or none. */
function latestTodos(run) {
  for (let at = run.helper.turns.length - 1; at >= 0; at -= 1) {
    const turn = run.helper.turns[at];
    if (turn.role !== "tool" || turn.outputError === true) continue;
    const todos = todosOf(turn, run.agent);
    if (todos !== null) return todos;
  }
  return [];
}

/* The checkout the conversation works in: its branch from the window's
 * worktree list, and how many files changed when that checkout is the one the
 * window last asked git about (`scmStatusOf`) — `null` for a count the window
 * does not hold. No branch the window knows, no git line. */
function chatGitFacts(run) {
  const path = run.wire ? run.cwd : tabOfTerm(run.term)?.worktree ?? null;
  const worktree = worktreeAt(path);
  if (!worktree?.branch) return null;
  const changes = path === scmStatusOf ? (scmCapState?.total ?? scmEntries.length) : null;
  return { branch: worktree.branch, changes };
}

function chatStackFacts(run) {
  return {
    todos: latestTodos(run),
    helpers: helperTasksOf(run).map((task) => ({ key: task.key, label: helperTaskLabel(task) })),
    open: run.stackOpen === true,
  };
}

/* One item of the open stack: its box (the todo list's own checkbox, read out
 * as checked, mixed or empty) and its words. */
function chatStackItemNode(words, todo = null) {
  const item = document.createElement("li");
  item.className = todo ? `chat-stack-item${todo.status === "completed" ? " is-done" : ""}` : "chat-stack-item is-work";
  if (todo) {
    const box = document.createElement("input");
    box.type = "checkbox";
    box.className = "chat-stack-box";
    box.disabled = true;
    box.checked = todo.status === "completed";
    box.indeterminate = todo.status === "in_progress";
    item.appendChild(box);
  } else {
    const dot = document.createElement("span");
    dot.className = "chat-stack-work-dot";
    dot.setAttribute("aria-hidden", "true");
    item.appendChild(dot);
  }
  const said = document.createElement("span");
  said.className = "chat-stack-item-words";
  said.textContent = words;
  item.appendChild(said);
  return item;
}

function chatStackSpan(className, words) {
  const span = document.createElement("span");
  span.className = className;
  span.textContent = words;
  return span;
}

/* The stack as the facts stand — rebuilt only when they moved (it is a few
 * rows), the keyboard kept on its button across a rebuild. */
function paintChatStack(stack, run) {
  const facts = chatStackFacts(run);
  const said = JSON.stringify([facts, locale]);
  if (stack.__said === said) return;
  stack.__said = said;
  stack.__paints += 1;
  const { todos, helpers, open } = facts;
  const shown = todos.length > 0 || helpers.length > 0;
  writeHidden(stack, !shown);
  const kept = stack.contains(document.activeElement);
  if (!shown) {
    stack.replaceChildren();
    return;
  }
  const rows = [];
  if (todos.length > 0) {
    const done = todos.filter((todo) => todo.status === "completed").length;
    const row = document.createElement("div");
    row.className = "chat-stack-row is-todos";
    const box = document.createElement("span");
    box.className = `chat-stack-mark${done === todos.length ? " is-done" : done > 0 ? " is-going" : ""}`;
    box.setAttribute("aria-hidden", "true");
    row.append(
      box,
      chatStackSpan("chat-stack-todo-count", t("worker.stackTodos", "할 일 {{done}}/{{total}}", { done, total: todos.length })),
      chatStackSpan("chat-stack-todo-words", todos.map((todo) => todo.content).join(" · ")),
    );
    rows.push(row);
  }
  // A count of nothing is not said (t-81525 C2).
  if (helpers.length > 0) {
    const row = document.createElement("div");
    row.className = "chat-stack-row";
    row.appendChild(chatStackSpan("chat-stack-work", t("worker.stackWork", "배경 작업 {{n}}", { n: helpers.length })));
    rows.push(row);
  }
  const items = document.createElement("ul");
  items.className = "chat-stack-items";
  items.id = stack.__itemsId ??= `chat-stack-items-${++chatStackSeq}`;
  items.hidden = !open;
  for (const todo of todos) items.appendChild(chatStackItemNode(todo.content, todo));
  for (const helper of helpers) items.appendChild(chatStackItemNode(helper.label));
  const toggle = document.createElement("button");
  toggle.type = "button";
  toggle.className = "chat-stack-toggle";
  toggle.dataset.keyboardOwner = "true";
  toggle.setAttribute("aria-controls", items.id);
  toggle.setAttribute("aria-expanded", open ? "true" : "false");
  toggle.setAttribute("aria-label", open ? t("worker.stackClose", "상태 접기") : t("worker.stackOpen", "상태 펼치기"));
  // One chevron, turned by the rule for its state (shell.css): up while the
  // items wait above, down once they stand.
  toggle.appendChild(iconNode("chevron"));
  toggle.addEventListener("click", () => {
    run.stackOpen = run.stackOpen !== true;
    paintChatStack(stack, run);
  });
  rows[0].appendChild(toggle);
  stack.replaceChildren(items, ...rows);
  if (kept) stack.querySelector(".chat-stack-toggle")?.focus({ preventScroll: true });
}

let chatStackSeq = 0;

/* ---- finding in a conversation (draft C8, t-82196) ---------------------------
 *
 * ⌘F with a conversation in front searches the conversation, not the
 * terminal behind it. The bar is the file finder's by class (`.file-find`, as
 * the terminal's is: `.term-find` floats it over the top corner), built the
 * first time a page asks for it. The hits are counted in the turns the page
 * holds — what the person said, the answers, each step's line — so a step
 * folded in its pill and an answer shelved far from view count too, and
 * stepping onto one opens its pill or dresses its row. The words are painted
 * by the CSS Highlight API, which leaves the rows as they are, and only the
 * rows that hold a hit are walked. A conversation is read from its foot, as a
 * terminal is: the bar opens on the newest hit. */
const CHAT_FIND_HIGHLIGHT = "chat-find-match";
const CHAT_FIND_ACTIVE_HIGHLIGHT = "chat-find-active-match";
const CHAT_FIND_SOURCE_DELAY_MS = 150;

/* The conversation's page in front of the window — a conversation's tab, or a
 * pane turned to its conversation — when it stands drawn. */
function chatFindPage() {
  const tab = currentTab();
  const term = tab?.kind === "term" ? activePaneOf(tab) : null;
  const host = tab?.kind === "worker" ? groups.get(tab.pane)?.workerView
    : term !== null && paneChatOn(term) ? paneChats.get(term)?.host : null;
  return host && !host.hidden ? host.__helperPage ?? null : null;
}

/* What a turn says on the page, as the find reads it: the person's words and
 * an answer as written, less the markdown that draws them — a link's address,
 * a chip's backticks, bold, a heading's marks — and a step as its line says it
 * (`pillStepWords`). A thought says its words only when it is opened, and is
 * left out. */
const CHAT_FIND_MARKUP = /!?\[([^\]\n]*)\]\([^)\n]*\)|`+|\*\*|^#{1,6}[ \t]+/gm;

function chatFindParts(turn, run) {
  if (turn.role === "user" || turn.role === "assistant") return [{ part: "said", text: turn.text.replace(CHAT_FIND_MARKUP, "$1") }];
  if (turn.role !== "tool" && turn.role !== "tool_result") return [];
  const words = toolWords(turn);
  return [
    { part: "summary", text: pillStepWords(turn, run) },
    { part: "input", text: words.input ?? "" },
    { part: "output", text: turn.role === "tool_result" ? turn.text : turn.output ?? "" },
  ];
}

function chatFindHits(run, query) {
  const needle = query.toLowerCase();
  const hits = [];
  if (needle === "") return hits;
  for (const turn of run.helper.turns) {
    for (const { part, text } of chatFindParts(turn, run)) {
      const words = text.toLowerCase();
      for (let at = words.indexOf(needle), nth = 0; at !== -1 && hits.length < FIND_MAX; at = words.indexOf(needle, at + needle.length), nth += 1) {
        hits.push({ turn, part, nth });
      }
    }
  }
  return hits;
}

function chatFindWordsNode(row, part = "said") {
  if (part === "input" || part === "output") return row?.querySelector(`.helper-tool-${part}`) ?? null;
  return row?.querySelector(":scope > .helper-said") ?? row?.querySelector(":scope > .helper-step-line > .helper-step-what") ?? null;
}

/* Unfold only the hit's row and body. Finding a log never interrupts the
 * agent and never changes the composer draft. */
function chatFindSpot(list, run, turn, part = "said") {
  // A hit can be in a turn a long conversation's open has not drawn yet.
  completeChatOpen(list);
  let row = null;
  for (const one of list.querySelectorAll(":scope > [data-turn]")) {
    if (Number(one.dataset.turn) >= turn.seq) { row = one; break; }
  }
  if (!row || !rowTurnsOf(row).includes(turn)) return null;
  if (row.classList.contains("helper-group")) {
    if (!row.__open) openActivityPill(row, true);
    row = row.querySelector(`:scope > .helper-group-body > [data-turn="${turn.seq}"]`);
  } else if (row.classList.contains("is-run")) {
    if (!row.open) { paintRunBody(row, run); row.open = true; }
    row = row.querySelector(`:scope > .helper-run-body > [data-turn="${turn.seq}"]`);
  } else if (row.__shelved) {
    unshelveRow(row, run);
  }
  if (row && (part === "input" || part === "output")) {
    paintStepBody(row, run);
    row.open = true;
    // Edits normally omit their raw input beside a diff. A search for that
    // input explicitly asks to read it, so expose it in the same body.
    if (part === "input") dressToolBody(row.querySelector(":scope > .helper-step-body"), toolWords(turn).input ?? "", turn.output ?? "");
  }
  const words = chatFindWordsNode(row, part);
  if (words?.classList.contains("is-clipped") && !words.classList.contains("is-open")) words.nextElementSibling?.click();
  // An output whose two ends stand holds the hit's line back: the whole of it stands for the find.
  if (words) openToolOut(words);
  return words;
}

/* The hits in a drawn row's words, as Ranges. Read across the row's text
 * nodes as one text — a step's line is its kind, a space and its target, three
 * nodes, and 「명령 cargo」 runs over all of them; the preview's own walk
 * (`docMatchRanges`) matches inside one node. */
function chatFindRanges(root, query) {
  const needle = query.toLowerCase();
  if (needle === "") return [];
  const nodes = [];
  let text = "";
  const walk = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  for (let node = walk.nextNode(); node !== null; node = walk.nextNode()) {
    nodes.push({ node, from: text.length });
    text += node.data;
  }
  const said = text.toLowerCase();
  const ranges = [];
  let first = 0;
  for (let at = said.indexOf(needle); at !== -1; at = said.indexOf(needle, at + needle.length)) {
    while (first + 1 < nodes.length && nodes[first + 1].from <= at) first += 1;
    let last = first;
    while (last + 1 < nodes.length && nodes[last + 1].from < at + needle.length) last += 1;
    const range = document.createRange();
    range.setStart(nodes[first].node, at - nodes[first].from);
    range.setEnd(nodes[last].node, at + needle.length - nodes[last].from);
    ranges.push(range);
  }
  return ranges;
}

/* Paint the hits the page has drawn — the turns that hold one, each walked
 * once — and the one the walk stands on, which is returned. */
function paintChatFind(list, query, hits, at) {
  list.__found = { query, hits, at };
  const api = mdviewHighlightApi();
  const rows = new Map();
  for (const row of list.querySelectorAll(".helper-turn[data-turn]:not(.is-run)")) rows.set(Number(row.dataset.turn), row);
  const all = [];
  let active = null;
  const walked = new Map();
  for (const hit of hits) {
    const parts = walked.get(hit.turn) ?? new Set();
    if (parts.has(hit.part)) continue;
    parts.add(hit.part);
    walked.set(hit.turn, parts);
    const row = rows.get(hit.turn.seq);
    if (!row || row.__shelved) continue;
    const words = chatFindWordsNode(row, hit.part);
    const ranges = words ? chatFindRanges(words, query) : [];
    all.push(...ranges);
    if (at && hit.turn === at.turn && hit.part === at.part && ranges.length > 0) active = ranges[Math.min(at.nth, ranges.length - 1)];
  }
  if (api) {
    if (all.length === 0) api.registry.delete(CHAT_FIND_HIGHLIGHT);
    else api.registry.set(CHAT_FIND_HIGHLIGHT, api.make(all));
    if (active === null) api.registry.delete(CHAT_FIND_ACTIVE_HIGHLIGHT);
    else api.registry.set(CHAT_FIND_ACTIVE_HIGHLIGHT, api.make([active]));
  }
  return active;
}

/* A find's marks stand on the words' own nodes. An output the find opened
 * takes its colours a moment later, in new nodes: it is marked again. */
function markFoundAgain(pre) {
  const list = pre.closest(".helper-turns");
  const found = list?.__found;
  if (!found?.query || !pre.textContent.toLowerCase().includes(found.query.toLowerCase())) return;
  paintChatFind(list, found.query, found.hits, found.at);
}

/* The hit the walk stands on, brought into view when it is not in it. The
 * rows the jump brings into view that stood shelved far from it are dressed
 * at once, and the jump made again over them: the shelf would dress them a
 * frame later, and a row dressed above the hit's line in the view pushes it
 * out of the view (B1). */
function showChatFindHit(list, range) {
  const at = range.getBoundingClientRect();
  const view = list.getBoundingClientRect();
  if (at.top >= view.top && at.bottom <= view.bottom) return;
  const words = range.startContainer.parentElement;
  railJump(list, words, { lead: view.height / 3 });
  let dressed = false;
  for (const row of list.children) {
    if (!row.__shelved) continue;
    const box = row.getBoundingClientRect();
    if (box.bottom > view.top && box.top < view.bottom) {
      unshelveRow(row, list.__run);
      dressed = true;
    }
  }
  if (dressed) railJump(list, words, { lead: view.height / 3 });
}

/* Search again and step: 0 is a new query, which stands on the newest hit;
 * ±1 walks the list and wraps. The hit the walk stood on is found again in
 * the new list by its turn, so a turn that arrived meanwhile keeps the place. */
function runChatFind(page, step) {
  const find = page.find;
  const list = page.turns;
  const run = list.__run ?? page.run;
  const query = find.field.value;
  if (step === 0 && find.query !== query) {
    find.query = query;
    find.archive = null;
    find.generation += 1;
    clearTimeout(find.scanTimer);
    find.scanTimer = setTimeout(() => void searchConversationArchive(page, query), CHAT_FIND_SOURCE_DELAY_MS);
  }
  if (find.archive?.query === query && find.archive.hits.length > 0) {
    const archive = find.archive;
    archive.at = step === 0 ? archive.hits.length - 1
      : (archive.at + step + archive.hits.length) % archive.hits.length;
    void showArchiveMatch(page, archive);
    return;
  }
  const hits = chatFindHits(run, query);
  let at = find.at ? hits.findIndex((hit) => hit.turn === find.at.turn && hit.part === find.at.part && hit.nth === find.at.nth) : -1;
  if (hits.length === 0) at = -1;
  else if (step === 0 || at < 0) at = hits.length - 1;
  else at = (at + step + hits.length) % hits.length;
  find.at = at >= 0 ? hits[at] : null;
  writeTextContent(find.count, query === "" ? "" : hits.length === 0 ? t("file.findNone", "일치 없음") : t("file.findHits", "{{at}}/{{count}}", {
    at: at + 1,
    count: hits.length >= FIND_MAX ? `${FIND_MAX}+` : hits.length,
  }));
  // The row of the hit is built before the paint, so the paint walks it.
  const words = find.at ? chatFindSpot(list, run, find.at.turn, find.at.part) : null;
  placeChatFindMarker(page, words, find.at && (find.at.part === "input" || find.at.part === "output") ? "tool" : null);
  const active = paintChatFind(list, query, hits, find.at);
  if (active) showChatFindHit(list, active);
}

/* The bar, built once for a page: the field, 「N/M」, ↑ ↓ and the close. Its
 * keys are its own — an Escape here closes the bar, not the agent's turn
 * (`interruptOnEscape`), and nothing reaches the window's key sink. */
function chatFindBarNode(page) {
  const bar = document.createElement("div");
  bar.className = "file-find term-find chat-find";
  bar.setAttribute("role", "search");
  bar.dataset.keyboardOwner = "true";
  bar.hidden = true;
  const field = document.createElement("input");
  field.type = "search";
  field.className = "file-find-field";
  field.spellcheck = false;
  const count = document.createElement("span");
  count.className = "file-find-count";
  const scope = document.createElement("span");
  scope.className = "chat-find-scope";
  scope.textContent = t("worker.findLoaded", "불러온 기록 · 도구 원문");
  scope.setAttribute("role", "status");
  const step = (words, glyph, by) => {
    const button = document.createElement("button");
    button.type = "button";
    button.className = "file-find-step";
    button.textContent = glyph;
    labelButton(button, words);
    button.addEventListener("click", () => runChatFind(page, by));
    return button;
  };
  const shut = document.createElement("button");
  shut.type = "button";
  shut.className = "file-find-close";
  shut.textContent = "×";
  labelButton(shut, t("file.findClose", "찾기 닫기"));
  shut.addEventListener("click", () => closeChatFind(page));
  const words = t("worker.find", "대화에서 찾기");
  field.placeholder = words;
  field.setAttribute("aria-label", words);
  bar.append(field, count, step(t("file.findPrev", "이전 일치"), "↑", -1), step(t("file.findNext", "다음 일치"), "↓", 1), shut, scope);
  field.addEventListener("input", () => runChatFind(page, 0));
  bar.addEventListener("keydown", (event) => {
    event.stopPropagation();
    if (event.key === "Escape") {
      event.preventDefault();
      closeChatFind(page);
    } else if (event.key === "Enter" && event.target === field && !event.isComposing) {
      event.preventDefault();
      runChatFind(page, event.shiftKey ? -1 : 1);
    }
  });
  return { bar, field, count, scope, at: null, generation: 0, query: null, archive: null };
}

/* ⌘F on a conversation. Words chosen on one line of it are what is looked for,
 * as the file finder takes them. */
function openChatFind(page) {
  const find = (page.find ??= chatFindBarNode(page));
  const body = page.turns.parentElement;
  if (find.bar.parentElement !== body) body.appendChild(find.bar);
  const chosen = document.getSelection();
  const picked = chosen && page.turns.contains(chosen.anchorNode) ? String(chosen) : "";
  if (picked !== "" && !picked.includes("\n")) find.field.value = picked;
  find.bar.hidden = false;
  // 「결과만」 hides the work; while the bar is open what it finds must show (2026-11-08).
  writeClass(page.turns, "is-finding", true);
  find.field.focus();
  find.field.select();
  runChatFind(page, 0);
}

/* The bar goes and its paint with it; the words stay for the next ⌘F, and the
 * keyboard goes back to the composer — or the list, on a page with none. */
function closeChatFind(page) {
  const find = page.find;
  if (!find) return;
  find.bar.hidden = true;
  writeClass(page.turns, "is-finding", false);
  find.generation += 1;
  clearTimeout(find.scanTimer);
  find.query = null;
  find.archive = null;
  find.at = null;
  placeChatFindMarker(page, null, null);
  page.turns.__found = null;
  const api = mdviewHighlightApi();
  api?.registry.delete(CHAT_FIND_HIGHLIGHT);
  api?.registry.delete(CHAT_FIND_ACTIVE_HIGHLIGHT);
  const box = page.turns.closest(".worker-view")?.querySelector(".worker-composer-box");
  (box ?? page.turns).focus({ preventScroll: true });
}

/* One line at the hit when find has jumped somewhere the reader did not scroll to: a tool's raw output, or
 * history outside the loaded turns. It stands before the hit's words (outside them, so the find never
 * matches it) and goes with the next jump or when the bar closes. */
function placeChatFindMarker(page, words, kind) {
  page.find?.marker?.remove();
  if (page.find) page.find.marker = null;
  if (!words || !kind || !page.find) return;
  const marker = document.createElement("div");
  marker.className = "chat-find-marker";
  marker.setAttribute("role", "status");
  marker.textContent = kind === "archive"
    ? t("worker.findJumpArchive", "이전 기록의 검색 결과로 이동 · 같은 세션")
    : t("worker.findJumpTool", "도구 원문의 검색 결과로 이동 · 같은 세션");
  // It stands outside what the page re-dresses by position: a tool body's wells are read by index
  // (`dressToolBody`), so the line goes before the whole body; words in a step's summary would put it in
  // the summary's own line, so it goes before the step.
  const anchor = words.closest(".helper-tool-body") ?? words.closest("summary")?.parentElement ?? words;
  anchor.before(marker);
  page.find.marker = marker;
}

function searchPage(run, before, archive = false) {
  const held = run.helper;
  if (held.id === PANE_LOG_ID) return invoke("pane_log", { term: run.term, before, whole: true, ...(archive && { archive: true }) });
  if (held.id === WIRE_LOG_ID) return invoke("wire_history", { id: run.wire, before });
  return invoke("subagent_log", { term: run.term, id: held.id, before, whole: true });
}

function archiveHitKey(hit) {
  return `${hit.turn.line}:${hit.turn.role}:${hit.turn.tool?.call_id ?? ""}:${hit.part}:${hit.nth}`;
}

/* Scan bounded source pages, keeping only match locations. The transcript
 * and DOM retain their normal budgets; selecting a match reloads its page.
 * A new query, closing Find or changing sessions invalidates the in-flight read. */
async function searchConversationArchive(page, query) {
  const find = page.find;
  const generation = ++find.generation;
  const run = page.turns.__run ?? page.run;
  const held = run.helper;
  const epoch = held.epoch;
  const valid = () => find.generation === generation && !find.bar.hidden && run.helper === held && held.epoch === epoch;
  let before = held.id === WIRE_LOG_ID ? held.historyEnd : held.next;
  writeTextContent(find.scope, t("worker.findLoaded", "불러온 기록 · 도구 원문"));
  // A wire keeps new turns in its process and old turns in another file.
  // Its file alone is not the full conversation; retain its complete loaded
  // search instead of replacing live hits with an incomplete archive result.
  if (held.id === WIRE_LOG_ID || !query.trim() || !(before > 0) || !held.turns.some((turn) => Number.isFinite(turn.line))) return;
  writeTextContent(find.scope, t("worker.findScanning", "전체 기록 검색 중…"));
  const hits = [];
  const keys = new Set();
  let skipped = false;
  let capped = false;
  try {
    const sources = held.id === PANE_LOG_ID && run.agent === "zo" ? [false, true] : [false];
    for (const archive of sources) {
      if (hits.length >= FIND_MAX) { capped = true; break; }
      let first = archive;
      before = archive ? null : held.next;
      while ((first || before > 0) && hits.length < FIND_MAX && valid()) {
        const log = await searchPage(run, before, archive);
        if (!valid()) return;
        if (!log.found && archive) { before = 0; break; }
        const end = first ? log.next : before;
        first = false;
        if (!log.found || !Number.isFinite(log.start) || (log.start >= end && end !== 0)) throw new Error(t("worker.findReadFailed", "이전 기록을 읽지 못했습니다. 다시 검색해 주세요."));
        const batch = { turns: [], seq: 0 };
        holdHelperTurns(batch, log.turns ?? []);
        for (const hit of chatFindHits({ ...run, helper: batch }, query)) {
          if (!Number.isFinite(hit.turn.line)) continue;
          const key = `${archive ? "vault" : "session"}:${archiveHitKey(hit)}`;
          if (keys.has(key)) continue;
          keys.add(key);
          hits.push({ key, before: end, archive, line: hit.turn.line });
          if (hits.length >= FIND_MAX) break;
        }
        skipped ||= log.skipped === true;
        before = log.start;
      }
      capped ||= before > 0;
    }
    if (!valid()) return;
    hits.sort((a, b) => Number(b.archive) - Number(a.archive) || a.line - b.line);
    find.archive = { query, hits, at: hits.length - 1, generation, skipped, capped, held, epoch };
    writeTextContent(find.scope, skipped ? t("worker.findSkipped", "전체 기록 · 일부 긴 기록 제외") : t("worker.findWhole", "전체 기록 · 도구 원문"));
    if (hits.length) await showArchiveMatch(page, find.archive);
    else writeTextContent(find.count, t("file.findNone", "일치 없음"));
  } catch (error) {
    if (valid()) writeTextContent(find.scope, String(error));
  }
}

async function showArchiveMatch(page, archive) {
  const find = page.find;
  const at = archive.at;
  const hit = archive.hits[at];
  if (!hit) return;
  const run = page.turns.__run ?? page.run;
  try {
    const log = await searchPage(run, hit.before, hit.archive);
    if (find.archive !== archive || archive.at !== at || find.bar.hidden || run.helper !== archive.held || run.helper.epoch !== archive.epoch) return;
    const held = run.helper;
    const batch = { turns: [], seq: held.seq };
    holdHelperTurns(batch, log.turns ?? []);
    const matched = chatFindHits({ ...run, helper: batch }, archive.query).find((one) => `${hit.archive ? "vault" : "session"}:${archiveHitKey(one)}` === hit.key);
    if (!matched) throw new Error(t("worker.findChanged", "대화가 바뀌었습니다. 다시 검색해 주세요."));
    // Keep the live cursor; polling resumes at its own end, never at the
    // historical page now being inspected. The existing Latest control returns.
    held.turns = batch.turns;
    held.seq = batch.seq;
    held.low = batch.turns[0]?.seq ?? held.seq;
    held.from = hit.archive ? 0 : log.start;
    held.cut = true;
    held.above = true;
    held.gone?.clear();
    syncHelperTurns(page.turns, run);
    find.at = matched;
    placeChatFindMarker(page, chatFindSpot(page.turns, run, matched.turn, matched.part), "archive");
    const range = paintChatFind(page.turns, archive.query, [matched], matched);
    if (range) showChatFindHit(page.turns, range);
    writeTextContent(find.count, t("file.findHits", "{{at}}/{{count}}", {
      at: at + 1, count: `${archive.hits.length}${archive.capped ? "+" : ""}`,
    }));
    repaintRunDoors(run);
  } catch (error) {
    if (find.archive === archive) writeTextContent(find.scope, String(error));
  }
}

/* The answer's changes belong to the user turn that produced it. A preamble
 * has no edits yet; an earlier answer must never pick up a later turn's work. */
function answerTurns(list, answer) {
  const turns = list.__run?.helper?.turns ?? [];
  const end = turns.indexOf(answer);
  if (end < 0) return [];
  let start = end;
  while (start > 0 && turns[start].role !== "user") start -= 1;
  return turns.slice(start, end + 1);
}

function answerChanges(list, answer) {
  return answerTurns(list, answer)
    .filter((turn) => turn.outputError !== true && turn.tool?.is_error !== true)
    .flatMap((turn) => turn.tool?.edits ?? []);
}

/* How many files the edits touch — one file edited twice is one change to review. */
function changedFileCount(changes) {
  return new Set(changes.map((edit) => edit.path)).size;
}

/* A shell command that runs tests: the runners people type, and a `just` recipe named for them. */
const TEST_COMMAND = /(?:^|[\s;&|(])(?:cargo\s+(?:\+\S+\s+)?(?:test|nextest)\b|(?:npm|pnpm|yarn|bun)\s+(?:run\s+)?test\b|node\s+(?:\S+\s+)*--test\b|(?:python3?\s+-m\s+)?pytest(?=\s|$)|go\s+test\b|(?:npx\s+|pnpm\s+exec\s+|yarn\s+)?(?:jest|vitest)(?=\s|$)|just\s+(?:-\S+\s+)*[\w:-]*test[\w:-]*)/;

/* The passed and failed counts a test runner's own summary carries, or null. Never a count the output
 * does not say: cargo's 「test result」 lines (summed over its binaries), node --test's 「ℹ pass/fail」,
 * jest's and vitest's 「Tests」 line, pytest's closing 「N passed, M failed in Xs」. */
function testRunCounts(output) {
  const text = String(output ?? "");
  const cargo = [...text.matchAll(/^test result: (?:\w+\.\s*)?(\d+) passed; (\d+) failed/gm)];
  if (cargo.length > 0) return cargo.reduce((sum, one) => ({ passed: sum.passed + Number(one[1]), failed: sum.failed + Number(one[2]) }), { passed: 0, failed: 0 });
  const pass = [...text.matchAll(/^[ℹ#] pass (\d+)\s*$/gm)].at(-1);
  const fail = [...text.matchAll(/^[ℹ#] fail (\d+)\s*$/gm)].at(-1);
  if (pass || fail) return { passed: Number(pass?.[1] ?? 0), failed: Number(fail?.[1] ?? 0) };
  const tally = (line) => ({
    passed: Number(line.match(/(\d+) passed/)?.[1] ?? 0),
    failed: Number(line.match(/(\d+) failed/)?.[1] ?? 0),
  });
  const jest = [...text.matchAll(/^\s*Tests:?\s+(.*\d+ (?:passed|failed).*)$/gm)].at(-1);
  if (jest) return tally(jest[1]);
  const pytest = [...text.matchAll(/^[=\s]*(.*\b\d+ (?:passed|failed)\b.*\bin [\d.]+s\b.*)$/gm)].at(-1);
  if (pytest) return tally(pytest[1]);
  return null;
}

/* ---- 「변경 N」 on a pane's sidebar row (t-95969 G2) ----
 * Read only from the conversation the window already holds for the pane (`paneChats`): no read, poll or
 * timer of its own. The answer opened in review is remembered per pane by its place in the transcript, so
 * the same turns read again do not raise the mark again. */
const reviewedAnswers = paneLifecycle.map("reviewedAnswers");
const paneReviewSaid = paneLifecycle.map("paneReviewSaid");

function answerReviewKey(answer) {
  const at = Number.isFinite(answer.line) ? `l${answer.line}`
    : Number.isSafeInteger(answer.messageIndex) ? `m${answer.messageIndex}` : `s${answer.seq}`;
  return `${answer.sourceSession ?? ""}|${at}`;
}

/* The answer of the last turn that ended: while a turn runs or asks, the one before its prompt. */
function lastFinishedAnswer(run) {
  const turns = run.helper?.turns ?? [];
  let end = turns.length;
  if (composerWorking(run) || turnOpen(run)) {
    end = turns.findLastIndex((turn) => turn.role === "user");
    if (end < 0) return null;
  }
  for (let at = end - 1; at >= 0; at -= 1) if (turns[at].role === "assistant") return turns[at];
  return null;
}

/* How many files the pane's last finished answer changed that nobody opened in review; 0 for a pane whose
 * conversation the window does not hold. */
function paneReviewWaiting(term) {
  const run = paneChats.get(term)?.run;
  if (!run || run.helper?.id !== PANE_LOG_ID) return 0;
  const answer = lastFinishedAnswer(run);
  if (!answer || reviewedAnswers.get(term) === answerReviewKey(answer)) return 0;
  return changedFileCount(answerChanges({ __run: run }, answer));
}

/* The review of the pane's last finished answer was opened — its mark is spent. */
function markAnswerReviewed(run, answer) {
  if (run?.helper?.id !== PANE_LOG_ID || run.term === undefined || run.term === null) return;
  if (answer !== lastFinishedAnswer(run)) return;
  reviewedAnswers.set(run.term, answerReviewKey(answer));
  noticePaneReview(run.term);
}

/* The held turns moved or a review opened: the sidebar repaints only when the pane's mark did. */
function noticePaneReview(term) {
  const waiting = paneReviewWaiting(term);
  if ((paneReviewSaid.get(term) ?? 0) === waiting) return;
  if (waiting === 0) paneReviewSaid.delete(term);
  else paneReviewSaid.set(term, waiting);
  scheduleAgentPaint(["cards"]);
}

/* The turn's test line, from its own steps the list already holds: the last finished shell step that ran
 * tests. A count only when the output says one; without, the step's own outcome and its command. */
function answerTestLine(list, answer) {
  // A shell step by the core's own word for its tool (`stepKindOf`), not by a list of vendor names.
  const step = answerTurns(list, answer).findLast((turn) => turn.role === "tool" && turn.output !== undefined
    && stepLook(stepKindOf(turn, list.__run)).family === "shell"
    && TEST_COMMAND.test(toolWords(turn).input ?? ""));
  if (!step) return null;
  const command = String(toolWords(step).input ?? "").split("\n", 1)[0].trim();
  const failed = step.outputError === true || step.tool?.is_error === true;
  const counts = testRunCounts(step.output);
  // Counted, the words say how many and `command` what ran them; uncounted, the words carry the command themselves.
  if (counts && counts.failed > 0) {
    return { ok: false, command, words: t("worker.reviewTestsFailed", "✗ 테스트 {{n}}개 중 {{m}}개 실패", { n: counts.passed + counts.failed, m: counts.failed }) };
  }
  if (counts && counts.passed > 0 && !failed) return { ok: true, command, words: t("worker.reviewTestsPassed", "✓ 테스트 {{n}}개 통과", { n: counts.passed }) };
  return failed
    ? { ok: false, words: t("worker.reviewTestsBroke", "✗ 테스트 실패 · {{command}}", { command }) }
    : { ok: true, words: t("worker.reviewTestsOk", "✓ 테스트 성공 · {{command}}", { command }) };
}

/* Review belongs to the answer that produced the edits. Show the latest result inline and
 * older results on request. */

/* An answer's changes by file — an edit made twice is one file, its lines
 * counted together. */
function answerChangedFiles(list, answer) {
  const files = new Map();
  for (const edit of answerChanges(list, answer)) {
    let file = files.get(edit.path);
    if (!file) files.set(edit.path, file = { path: edit.path, edits: [], added: 0, removed: 0 });
    file.edits.push(edit);
    for (const line of edit.lines ?? []) {
      if (line.kind === "add") file.added += 1;
      else if (line.kind === "del") file.removed += 1;
    }
  }
  const rows = [...files.values()];
  return {
    files: rows,
    added: rows.reduce((sum, file) => sum + file.added, 0),
    removed: rows.reduce((sum, file) => sum + file.removed, 0),
  };
}

/* What a card says: the files, and the turn's test line. */
function answerResultFacts(list, answer) {
  return { ...answerChangedFiles(list, answer), tests: answerTestLine(list, answer) };
}

/* Whether an answer's changes still wait for the person: the pane's last
 * finished answer, not yet opened (`paneReviewWaiting`'s own test). */
function resultWaitsReview(run, answer) {
  if (run?.helper?.id !== PANE_LOG_ID || run.term === undefined || run.term === null) return false;
  return answer === lastFinishedAnswer(run) && reviewedAnswers.get(run.term) !== answerReviewKey(answer);
}

/* What a card says, as one word: a card stands again only when this moved. */
function answerResultSaid(facts) {
  return `${locale}|${facts.files.map((file) => `${file.path}:${file.added}:${file.removed}:${file.edits.length}`).join(",")}|${facts.tests?.words ?? ""}|${facts.tests?.command ?? ""}`;
}

/* 「+3 −2」: the lines a change added and took, each in its own ink and each
 * with its sign — the sign says which, the ink repeats it. */
function resultTallyNodes(added, removed) {
  const plus = document.createElement("span");
  plus.className = "chat-result-added";
  plus.textContent = `+${added}`;
  const minus = document.createElement("span");
  minus.className = "chat-result-removed";
  minus.textContent = `−${removed}`;
  return [plus, minus];
}

/* The file lines a card stands by itself; past one more than this, the rest
 * wait behind a line that says how many (never 「1개 더」: that line would
 * take the room of the one it hides). */
const CHAT_RESULT_FILES = 8;

/* A file's share of added lines as five blocks (`.chat-result-bar`): the
 * blocks that are added lines' — at least one for a file that added any, at
 * most four for one that also took some. For the eye only; the counts beside
 * it are what a screen reader hears. */
function resultBarNode(added, removed) {
  const bar = document.createElement("span");
  bar.className = "chat-result-bar";
  bar.setAttribute("aria-hidden", "true");
  const total = added + removed;
  // A change that counts no line (a file moved, an empty one made) draws no share.
  bar.hidden = total === 0;
  let blocks = total === 0 ? 0 : Math.round((added / total) * 5);
  if (added > 0) blocks = Math.max(1, blocks);
  if (removed > 0) blocks = Math.min(4, blocks);
  bar.style.setProperty("--chat-result-share", `${blocks * 20}%`);
  return bar;
}

/* Render the same change set inline or beside the transcript. The side panel provides its own
 * heading. */
function answerResultNode(list, row, { head: headed = true, facts = answerResultFacts(list, row.__turn) } = {}) {
  const answer = row.__turn;
  if (facts.files.length === 0 && !facts.tests) return null;
  const card = document.createElement("section");
  card.className = "chat-result";
  card.__answer = answer;
  card.__said = answerResultSaid(facts);
  card.setAttribute("aria-label", t("worker.resultCard", "이 턴이 바꾼 것"));
  // The one blue is spent on what waits for the person (the sidebar's 「변경 N」, t-95969 G2).
  if (resultWaitsReview(list.__run, answer)) card.dataset.review = "waiting";
  // A path under the conversation's checkout is said from there, as the recovery dialog says it.
  const base = helperBase(list.__run);
  const shown = (path) => (base && path.startsWith(`${base}/`) ? path.slice(base.length + 1) : path);
  if (facts.files.length > 0 && headed) {
    const head = document.createElement("div");
    head.className = "chat-result-head";
    if (facts.files.length === 1) {
      card.classList.add("is-single");
    } else {
      const title = document.createElement("strong");
      title.className = "chat-result-title";
      title.textContent = t("worker.resultFiles", "변경된 파일 {{n}}개", { n: facts.files.length });
      head.append(iconNode("diff"), title, ...resultTallyNodes(facts.added, facts.removed));
    }
    const all = document.createElement("button");
    all.type = "button";
    all.className = "chat-result-all";
    all.dataset.keyboardOwner = "true";
    all.setAttribute("aria-expanded", "false");
    all.textContent = t("worker.resultReview", "검토");
    head.appendChild(all);
    const undo = conversationReviewUndoButton(list, answer);
    if (undo) {
      head.insertBefore(undo, all);
      const arm = () => {
        card.removeEventListener("pointerenter", arm);
        card.removeEventListener("focusin", arm);
        undo.__ask();
      };
      card.addEventListener("pointerenter", arm);
      card.addEventListener("focusin", arm);
    }
    card.appendChild(head);
  }
  if (facts.files.length > 0) {
    const lineOf = (file) => {
      const item = document.createElement("div");
      item.className = "chat-result-item";
      item.__file = file;
      const line = document.createElement("button");
      line.type = "button";
      line.className = "chat-result-file";
      line.dataset.keyboardOwner = "true";
      line.setAttribute("aria-expanded", "false");
      line.setAttribute("aria-label", t("worker.resultFile", "{{path}} 변경 보기 · +{{added}} −{{removed}}", {
        path: shown(file.path), added: file.added, removed: file.removed,
      }));
      const path = document.createElement("span");
      path.className = "chat-result-path";
      path.textContent = shown(file.path);
      // The chevron that says the line opens is the line's own (`::after`), as a step's is.
      if (headed && facts.files.length === 1) line.append(iconNode("diff"), path);
      else line.append(path, resultBarNode(file.added, file.removed));
      line.append(...resultTallyNodes(file.added, file.removed));
      item.appendChild(line);
      return item;
    };
    // A turn that touched forty files is not a card of forty lines: the first
    // few stand, and the rest wait behind one line that says how many.
    const standing = facts.files.length > CHAT_RESULT_FILES + 1 ? CHAT_RESULT_FILES : facts.files.length;
    for (const file of facts.files.slice(0, standing)) card.appendChild(lineOf(file));
    if (standing < facts.files.length) {
      const more = document.createElement("button");
      more.type = "button";
      more.className = "chat-result-more";
      more.dataset.keyboardOwner = "true";
      more.textContent = t("worker.resultMore", "파일 {{n}}개 더 보기", { n: facts.files.length - standing });
      // The rest of the lines, in the line's place — asked by its press, and by
      // whatever opens every file (`openResultFiles`).
      card.__rest = () => {
        card.__rest = null;
        const rest = document.createDocumentFragment();
        for (const file of facts.files.slice(standing)) rest.appendChild(lineOf(file));
        more.replaceWith(rest);
      };
      card.appendChild(more);
    }
  }
  if (facts.tests) {
    const tests = document.createElement("p");
    tests.className = "chat-result-tests";
    tests.dataset.state = facts.tests.ok ? "passed" : "failed";
    tests.textContent = facts.tests.words;
    if (facts.tests.command) {
      const command = document.createElement("code");
      command.className = "chat-result-command";
      command.textContent = facts.tests.command;
      tests.appendChild(command);
    }
    card.appendChild(tests);
  }
  return card;
}

/* The presses a card takes — a file's line, 「검토」, 「파일 N개 더 보기」 —
 * heard once a list (`helperTurnsNode`): a card stands under every turn that
 * ends, and each of its lines carried a listener of its own. */
function watchResultPresses(list) {
  list.addEventListener("click", (event) => {
    const hit = event.target instanceof Element ? event.target.closest(".chat-result-file, .chat-result-all, .chat-result-more") : null;
    const card = hit?.closest(".chat-result");
    if (!card || !list.contains(card)) return;
    const follow = chatFollows(list);
    if (hit.classList.contains("chat-result-more")) {
      const stood = card.querySelectorAll(":scope > .chat-result-item").length;
      card.__rest?.();
      card.__kept = true;
      // The keyboard goes on from the first line that just stood.
      const first = card.querySelectorAll(":scope > .chat-result-item")[stood];
      first?.firstElementChild.focus({ preventScroll: true });
      if (first) showOpenedResult(list, first, follow);
      return;
    }
    const open = hit.getAttribute("aria-expanded") !== "true";
    if (hit.classList.contains("chat-result-all")) {
      // Beside the conversation on a page with the room for it; in the card otherwise.
      if (reviewResultBeside(list, card, open)) return;
      openResultFiles(list, card, open);
      if (open) showOpenedResult(list, card, follow);
    } else {
      openResultFile(list, card, hit.parentElement, open);
      if (open) showOpenedResult(list, card.classList.contains("is-single") ? card : hit.parentElement, follow);
    }
  });
}

/* A file's rows, built by the press that opens them and let go by the one that
 * closes them. Opened, the answer's changes were looked at: the sidebar's
 * 「변경 N」 for it is spent (t-95969 G2), and the card is the person's to keep. */
function openResultFile(list, card, item, open) {
  const line = item.firstElementChild;
  writeAttribute(line, "aria-expanded", open ? "true" : "false");
  const body = item.querySelector(":scope > .chat-result-diff");
  if (!open) {
    body?.remove();
  } else if (!body) {
    const rows = document.createElement("div");
    rows.className = "chat-result-diff";
    // One block an edit, under the file's own line: the line already names the file.
    for (const edit of item.__file.edits) rows.appendChild(toolDiffNode([edit], edit.path));
    item.appendChild(rows);
    card.__kept = true;
    markAnswerReviewed(list.__run, card.__answer);
    delete card.dataset.review;
  }
  paintResultAll(card);
}

/* What a card's 「검토」 says: 「옆에서 보는 중」 while its changes stand beside
 * the conversation (`standChatBeside`), 「접기」 once every file is open in the
 * card, 「검토」 otherwise. A card whose turn changed no file has none. */
function paintResultAll(card) {
  const all = card.querySelector(".chat-result-all");
  if (!all) return;
  if (card.dataset.beside === "true") {
    writeAttribute(all, "aria-expanded", "true");
    writeTextContent(all, t("worker.resultBeside", "옆에서 보는 중"));
    return;
  }
  const every = [...card.querySelectorAll(":scope > .chat-result-item > .chat-result-file")]
    .every((one) => one.getAttribute("aria-expanded") === "true");
  writeAttribute(all, "aria-expanded", every ? "true" : "false");
  writeTextContent(all, every ? t("worker.showLess", "접기") : t("worker.resultReview", "검토"));
}

function openResultFiles(list, card, open) {
  // Every file: the lines that waited behind 「파일 N개 더 보기」 stand first.
  if (open) card.__rest?.();
  for (const item of card.querySelectorAll(":scope > .chat-result-item")) openResultFile(list, card, item, open);
}

/* Rows that just opened inside `node` — a file's item, or the card for all of
 * them — are read from its top down: a list that followed its foot goes on
 * following when they fit under the list's top, and otherwise the list goes
 * down only as far as they need, never so far that the top of what opened
 * leaves it. Without this they opened under the floating composer, which
 * stands over the list's last rows. `follow` is what the list did before the
 * press. */
function showOpenedResult(list, node, follow) {
  const box = list.getBoundingClientRect();
  const rows = node.getBoundingClientRect();
  // Where the words can be read down to: over the dock's room — and not over
  // the room a pinned question keeps, which is empty list.
  const foot = box.bottom - (list.__space?.offsetHeight ?? 0) + (list.__follow?.room ?? 0);
  const beyond = list.scrollHeight - list.scrollTop - list.clientHeight;
  const lead = parseFloat(getComputedStyle(node.closest(".chat-result") ?? node).marginTop) || 0;
  const room = rows.top - box.top - lead;
  if (follow && beyond <= room) {
    carryToFoot(list);
    return;
  }
  const under = rows.bottom - foot;
  if (under > 0) list.scrollTop += Math.min(under, Math.max(0, room));
}

/* The card under `row`'s answer: stood when its turn changed a file or ran a
 * test, stood again when what it says moved (a result that joined its call
 * late), gone when it says nothing. Returns the card or null. */
function standAnswerResult(list, row) {
  let card = row.querySelector(":scope > .chat-result");
  const facts = answerResultFacts(list, row.__turn);
  const said = facts.files.length === 0 && !facts.tests ? null : answerResultSaid(facts);
  if (card && card.__said !== said) {
    card.remove();
    card = null;
  }
  if (!card && said !== null) {
    card = answerResultNode(list, row, { facts });
    // Before the action row, which stands at the answer's foot.
    row.insertBefore(card, row.querySelector(":scope > .helper-actions"));
  }
  return card;
}

/* The row of an answer the list draws, or null — an answer a settled turn
 * folded into its line has none. */
function answerRowOf(list, answer) {
  for (let row = list.lastElementChild; row; row = row.previousElementSibling) {
    if (row.__turn === answer && row.classList.contains("is-assistant")) return row;
  }
  return null;
}

/* The newest answer of a turn that ended wears its card; the ones that wore it
 * before give it up unless the person keeps one (a file opened, or asked for
 * by its own 「변경 N」) — and only once nothing the reader looks at would move
 * (`settled`): at the foot, or pinned under a question, where the page itself
 * holds the place. Until then the cards wait (`__resultStale`). Asked by every
 * paint; a paint that moved nothing writes nothing. */
function standNewestResult(list, run, settled) {
  const answer = lastFinishedAnswer(run);
  const row = answer ? answerRowOf(list, answer) : null;
  if ((list.__result ?? null) !== row) list.__resultStale = true;
  list.__result = row;
  if (list.__resultStale && settled) {
    list.__resultStale = false;
    for (const card of list.querySelectorAll(":scope > .helper-turn > .chat-result")) {
      if (!card.__kept && card.parentElement !== row) card.remove();
    }
  }
  const card = row?.classList.contains("is-turn-answer") ? standAnswerResult(list, row) : null;
  // The header follows the actual card, including a late outcome on an existing
  // tool call. It neither recomputes the diff nor caches another answer.
  if (list.__review) writeHidden(list.__review, !card?.querySelector(".chat-result-file"));
  syncChatBeside(list);
}

/* An answer's card brought before the reader with every file open — the head's
 * 「변경 N」, the right column's 「변경 보기」, an older answer's own 「변경 N」. */
function showAnswerResult(list, answer) {
  const row = answerRowOf(list, answer);
  const card = row ? standAnswerResult(list, row) : null;
  if (!card) return null;
  card.__kept = true;
  const beside = chatBesideFits(chatPageOf(list)) ? standChatBeside(list, row.__turn) : null;
  if (!beside) openResultFiles(list, card, true);
  // The list is the one thing that scrolls here (`scrollHelperToBottom`): the
  // card's head comes a step under its top, by the list's own scroll.
  const step = parseFloat(getComputedStyle(card).marginTop) || 0;
  list.scrollTop += card.getBoundingClientRect().top - list.getBoundingClientRect().top - step;
  (beside ?? card).querySelector(".chat-result-file")?.focus({ preventScroll: true });
  return card;
}

/* ---- an answer's changes beside the conversation (2026-11-12) --------------
 *
 * The person passed it on 2026-11-12 (window artifact p-5e000c2b7e067271,
 * decision 1): on a page with the room for it, 「검토」 stands the turn's
 * changes beside the conversation — the answer stays where it is read and the
 * rows that changed are read next to it — and a page without the room opens
 * them in the card as before. A file's own line still opens in the card: the
 * quick look.
 *
 * The panel is the page's last child, over the room the page's right padding
 * leaves (`.has-beside`): the page is its own query container, so its column,
 * its type and its composer step to the narrower width as a split pane's do.
 * It holds a card of its own for the same answer, every file open and without
 * the head — the way back (`conversationReviewUndoButton`) stays on the card
 * in the conversation, once. One panel a page: another answer's 「변경 N」
 * turns it to that answer. Built by the press that opens it and gone with the
 * one that closes it, so a page that never opens one carries nothing for it.
 * `page.__beside` is what stands: the list, the answer, its card in the
 * conversation, the panel, and what the card said when the panel was filled. */

/* Panels are told apart for `aria-controls`. */
let chatBesideSeq = 0;

/* The page a conversation list stands on. */
function chatPageOf(list) {
  return list?.closest(".worker-view") ?? null;
}

/* A length token of `node` in px, or null when it is not one. */
function tokenPx(node, name) {
  const value = parseFloat(getComputedStyle(node).getPropertyValue(name));
  return Number.isFinite(value) ? value : null;
}

/* Whether the page keeps a column to read once the panel has its width —
 * asked of the page's whole width (its padding too), so a panel that stands
 * does not answer for itself. */
function chatBesideFits(page) {
  if (!page) return false;
  const panel = tokenPx(page, "--chat-beside-w");
  const column = tokenPx(page, "--chat-beside-page-min");
  return panel !== null && column !== null && page.clientWidth - panel >= column;
}

/* 「검토」 on `card`, when the page has the room: the press that opens stands
 * the panel, and the press on the card whose changes stand there takes it
 * down. False when the card is the place — a page without the room. */
function reviewResultBeside(list, card, open) {
  const page = chatPageOf(list);
  if (card.dataset.beside === "true") {
    dropChatBeside(page, { focus: true });
    return true;
  }
  if (!open || !chatBesideFits(page)) return false;
  return standChatBeside(list, card.__answer) !== null;
}

/* The panel's skeleton: a head that says what the card's head says, the
 * close, and the room its card scrolls in. Its keys are its own, as the find
 * bar's are — an Escape here closes the panel, not the agent's turn
 * (`interruptOnEscape`). It takes the keyboard from a press anywhere inside
 * it: WebKit gives a pressed button no focus, so the press would leave the
 * keyboard outside the panel and its Escape with nothing to close. */
function chatBesideNode(page) {
  const node = document.createElement("aside");
  node.className = "chat-beside";
  chatBesideSeq += 1;
  node.id = `chat-beside-${chatBesideSeq}`;
  node.tabIndex = -1;
  node.dataset.keyboardOwner = "true";
  node.setAttribute("aria-label", t("worker.resultCard", "이 턴이 바꾼 것"));
  const head = document.createElement("header");
  head.className = "chat-beside-head";
  const title = document.createElement("strong");
  title.className = "chat-result-title";
  const close = document.createElement("button");
  close.type = "button";
  close.className = "chat-answer-action chat-beside-close";
  close.dataset.keyboardOwner = "true";
  close.textContent = t("worker.reviewClose", "닫기");
  close.addEventListener("click", () => dropChatBeside(page, { focus: true }));
  head.append(iconNode("diff"), title, ...resultTallyNodes(0, 0), close);
  const body = document.createElement("div");
  body.className = "chat-beside-body";
  node.append(head, body);
  node.addEventListener("keydown", (event) => {
    if (event.key !== "Escape" || event.defaultPrevented) return;
    event.preventDefault();
    event.stopPropagation();
    dropChatBeside(page, { focus: true });
  });
  // A file's line folds and opens its own rows here too.
  node.addEventListener("click", (event) => {
    const hit = event.target instanceof Element ? event.target.closest(".chat-result-file, .chat-result-more") : null;
    const held = page.__beside;
    const card = hit?.closest(".chat-result");
    if (!held || !card || !node.contains(card)) return;
    if (hit.classList.contains("chat-result-more")) {
      card.__rest?.();
      openResultFiles(held.list, card, true);
      return;
    }
    openResultFile(held.list, card, hit.parentElement, hit.getAttribute("aria-expanded") !== "true");
  });
  return node;
}

/* The panel's head as tall as the conversation's, so their rules meet in one
 * line: the conversation's head is as tall as what it holds. */
function levelChatBesideHead(page, node) {
  const head = page.querySelector(":scope > .worker-head");
  if (head) node.style.setProperty("--chat-beside-head-h", `${head.offsetHeight}px`);
}

/* A card whose changes stand in `node`: its 「검토」 says so and names the
 * panel, and its own rows stay shut — the rows stand in one place. The person
 * keeps it, as they keep a card they opened a file of. */
function holdBesideCard(list, card, node) {
  card.__kept = true;
  openResultFiles(list, card, false);
  card.dataset.beside = "true";
  writeAttribute(card.querySelector(".chat-result-all"), "aria-controls", node.id);
  paintResultAll(card);
}

/* A card whose changes stand beside the conversation no longer — the panel
 * went, or turned to another answer: it names no panel and says 「검토」 again. */
function freeBesideCard(card) {
  delete card.dataset.beside;
  card.querySelector(".chat-result-all")?.removeAttribute("aria-controls");
  paintResultAll(card);
}

/* `answer`'s changes beside the conversation: its card in the conversation
 * says so and keeps its rows shut, the panel takes a card of its own with
 * every file open. Returns the panel, or null when the answer has no card. */
function standChatBeside(list, answer) {
  const page = chatPageOf(list);
  const row = answerRowOf(list, answer);
  const card = row ? standAnswerResult(list, row) : null;
  if (!page || !card || !card.querySelector(".chat-result-all")) return null;
  let held = page.__beside;
  if (held && (held.list !== list || !held.node.isConnected)) {
    dropChatBeside(page);
    held = null;
  }
  if (!held) {
    const node = chatBesideNode(page);
    held = page.__beside = { list, node, answer: null, card: null, said: null, watch: null };
    page.appendChild(node);
    page.classList.add("has-beside");
    // A page that lost the room (a split, a narrower window) reads the rows in the card again.
    // Asked of the page's border box — its own padding for the panel is not a
    // change of size — and only of a page that is laid out.
    held.watch = new ResizeObserver(() => {
      if (page.__beside !== held || page.clientWidth === 0) return;
      if (chatBesideFits(page)) levelChatBesideHead(page, node);
      else dropChatBeside(page, { inline: true });
    });
    held.watch.observe(page, { box: "border-box" });
    levelChatBesideHead(page, node);
  } else if (held.card && held.card !== card) {
    // The one panel turns to this answer: the card it showed is a card again.
    freeBesideCard(held.card);
  }
  held.answer = answer;
  held.card = card;
  list.__besideOn = true;
  holdBesideCard(list, card, held.node);
  // Its changes were looked at: the sidebar's 「변경 N」 for it is spent, as a file opened in the card spends it.
  markAnswerReviewed(list.__run, answer);
  delete card.dataset.review;
  fillChatBeside(held, row);
  return held.node;
}

/* The panel's card and head, from the answer as it stands now. */
function fillChatBeside(held, row) {
  const facts = answerResultFacts(held.list, held.answer);
  const head = held.node.firstElementChild;
  writeTextContent(head.querySelector(".chat-result-title"), t("worker.resultFiles", "변경된 파일 {{n}}개", { n: facts.files.length }));
  writeTextContent(head.querySelector(".chat-result-added"), `+${facts.added}`);
  writeTextContent(head.querySelector(".chat-result-removed"), `−${facts.removed}`);
  const body = held.node.lastElementChild;
  const card = answerResultNode(held.list, row, { head: false });
  if (!card) {
    body.replaceChildren();
    held.said = null;
    return;
  }
  body.replaceChildren(card);
  openResultFiles(held.list, card, true);
  held.said = held.card.__said;
}

/* The panel taken down. `inline` opens the same rows in the conversation's
 * card — a page that lost the room; `focus` gives the keyboard back to the
 * card's 「검토」. */
function dropChatBeside(page, { inline = false, focus = false } = {}) {
  const held = page?.__beside;
  if (!held) return;
  page.__beside = null;
  held.list.__besideOn = false;
  held.watch?.disconnect();
  held.node.remove();
  page.classList.remove("has-beside");
  const card = held.card;
  if (!card) return;
  freeBesideCard(card);
  if (!card.isConnected) return;
  if (inline) openResultFiles(held.list, card, true);
  if (focus) card.querySelector(".chat-result-all")?.focus({ preventScroll: true });
}

/* The panel kept true to the conversation, asked by every paint of the list:
 * gone with a page drawn anew or an answer that lost its card, filled again
 * when the card was stood anew or says something else (a result that joined
 * its call late). A paint that moved nothing writes nothing. */
function syncChatBeside(list) {
  // A list no panel was opened from asks nothing of its page.
  if (!list.__besideOn) return;
  const page = chatPageOf(list);
  const held = page?.__beside;
  if (!held || held.list !== list || !held.node.isConnected) {
    list.__besideOn = false;
    if (held?.list === list) dropChatBeside(page);
    return;
  }
  const row = answerRowOf(list, held.answer);
  const card = row?.querySelector(":scope > .chat-result") ?? null;
  if (!card || !card.querySelector(".chat-result-all")) {
    dropChatBeside(page);
    return;
  }
  if (card === held.card && card.__said === held.said) return;
  held.card = card;
  holdBesideCard(list, card, held.node);
  fillChatBeside(held, row);
}

/* 「변경 N +a −d」 on an answer's action row (`chat-answer-changes`): the answers
 * that wear no card of their own say what they changed here, and a press stands
 * their card. */
function conversationReviewButton(actions) {
  const button = document.createElement("button");
  button.type = "button";
  button.className = "chat-answer-action chat-answer-changes";
  button.dataset.keyboardOwner = "true";
  button.hidden = true;
  button.addEventListener("click", () => {
    const list = pageTurnsOf(actions.__row);
    if (!list) return;
    showAnswerResult(list, actions.__row.__turn);
    updateConversationActions(actions, list, actions.__row);
  });
  return button;
}

/* What 「변경 N」 is made of — its mark, its words, its two counts — built the
 * first time an answer gives it something to say: the newest answer wears a
 * card, so on most pages the row's chip is never shown. */
function dressChangesChip(button) {
  if (button.firstChild) return;
  const words = document.createElement("span");
  words.className = "chat-answer-changes-words";
  button.append(iconNode("diff"), words, ...resultTallyNodes(0, 0));
}

function updateConversationActions(actions, list, row) {
  const final = row.classList.contains("is-turn-answer");
  writeClass(actions, "is-intermediate", !final);
  const button = actions.querySelector(".chat-answer-changes");
  // An answer whose card stands already shows its changes and line counts.
  const facts = final && !row.querySelector(":scope > .chat-result") ? answerChangedFiles(list, row.__turn) : null;
  writeHidden(button, !facts?.files.length);
  if (facts?.files.length) {
    dressChangesChip(button);
    writeTextContent(button.querySelector(".chat-answer-changes-words"), t("worker.changeCount", "변경 {{n}}", { n: facts.files.length }));
    writeTextContent(button.querySelector(".chat-result-added"), `+${facts.added}`);
    writeTextContent(button.querySelector(".chat-result-removed"), `−${facts.removed}`);
    const name = t("worker.reviewTurnChanges", "이 턴의 변경 검토 · 파일 {{n}}개", { n: facts.files.length });
    writeAttribute(button, "aria-label", name);
    writeAttribute(button, "data-tip", name);
  }
  const owner = final ? conversationControlOwner(list, row.__turn) : null;
  for (const control of actions.querySelectorAll("[data-conversation-control]")) {
    writeHidden(control, owner === null);
    // A pane with no way back never draws the two marks (`conversationControlButton`).
    if (owner !== null && !control.firstChild) control.appendChild(iconNode(control.__mark));
    const busy = owner && conversationControlBusy(owner);
    if (control.disabled !== Boolean(busy)) control.disabled = Boolean(busy);
    // An icon's button says its name twice (`labelButton`) — and while it
    // waits, why, after the name: the reason alone named no button.
    const name = busy
      ? `${control.__name} — ${t("worker.recoveryBusy", "진행 중인 작업과 대기 메시지를 마친 뒤 사용할 수 있습니다.")}`
      : control.__name;
    writeAttribute(control, "data-tip", name);
    writeAttribute(control, "aria-label", name);
  }
}

/* A control waits while the turn runs or another control is out: the owner would refuse it anyway. */
function conversationControlBusy(owner) {
  return hookStates.get(owner.run.term) !== "done" || owner.run.conversationActionPending === true;
}

function conversationControlOwner(list, answer) {
  const run = list.__run;
  if (!run || run.agent !== "zo" || run.wire || run.term === undefined || isHelperPage(run) || paneLedger.has(run.term) || coordinatorSeats.some((seat) => seat.term === run.term)) return null;
  const turns = run.helper.turns;
  let at = turns.indexOf(answer);
  while (at >= 0 && turns[at].role !== "user") at -= 1;
  const prompt = turns[at];
  const session = paneSessions.get(run.term)?.session?.id;
  if (!Number.isSafeInteger(prompt?.messageIndex) || !session || prompt.sourceSession !== session) return null;
  return { run, prompt, session };
}

function conversationControlButton(actions, intent) {
  const button = document.createElement("button");
  button.type = "button";
  button.className = "chat-answer-icon";
  button.dataset.conversationControl = intent;
  button.dataset.keyboardOwner = "true";
  button.hidden = true;
  // A mark alone, so it says its name twice — tooltip and name (`labelButton`,
  // worn by `updateConversationActions`, which says why while it waits).
  button.__name = intent === "restore" ? t("worker.recoveryTurn", "복원 범위 선택") : t("worker.forkTurn", "분기");
  // The mark itself is drawn when the button is first shown (`updateConversationActions`):
  // most panes have no way back, and their row keeps two hidden buttons with nothing in them.
  button.__mark = intent === "restore" ? "undo-2" : "git-fork";
  button.dataset.name = button.__name;
  labelButton(button, button.__name);
  button.addEventListener("click", async () => {
    const list = pageTurnsOf(actions.__row);
    const owner = list && conversationControlOwner(list, actions.__row.__turn);
    if (!owner || owner.run.conversationActionPending) return;
    owner.run.conversationActionPending = true;
    updateConversationActions(actions, list, actions.__row);
    try {
      openConversationRecovery(owner, await conversationControlPreview(owner), intent);
    } catch (error) {
      showError(conversationControlError(error));
    } finally {
      owner.run.conversationActionPending = false;
      if (actions.__row?.isConnected) updateConversationActions(actions, list, actions.__row);
    }
  });
  return button;
}

/* The live owner's preview of a turn — what each scope can restore and the revision a restore is bound to. */
async function conversationControlPreview(owner) {
  const preview = await invoke("pane_conversation_action", { term: owner.run.term, session: owner.session,
    action: { kind: "preview", message_index: owner.prompt.messageIndex } });
  if (paneSessions.get(owner.run.term)?.session?.id !== owner.session) throw new Error("conversation-session-changed");
  if (!preview || typeof preview !== "object") throw new Error("recovery-unavailable");
  return preview;
}

/* Why the files scope cannot be chosen, in the dialog's own words — or null when it can. */
function conversationFilesProblem(preview) {
  if (preview?.files_available === true) return null;
  return conversationControlError(preview?.file_problem ?? "recovery-unavailable");
}

function conversationControlError(error) {
  const text = String(error);
  if (text.includes("conversation-busy") || text.includes("conversation-controls-busy")) return t("worker.recoveryBusy", "진행 중인 작업과 대기 메시지를 마친 뒤 사용할 수 있습니다.");
  if (text.includes("stale") || text.includes("session-changed")) return t("worker.recoveryChanged", "대화가 바뀌었습니다. 대상을 다시 확인해 주세요.");
  if (text.includes("checkpoint-unmapped")) return t("worker.recoveryUnmapped", "이 대화와 파일 체크포인트의 연결을 확인할 수 없습니다.");
  if (text.includes("read-only")) return t("worker.recoveryReadOnly", "읽기 전용 세션에서는 파일을 복원할 수 없습니다.");
  if (text.includes("conflicted")) return t("worker.recoveryConflict", "다른 변경이 있는 파일이 있어 복원하지 않았습니다. 변경 내용을 확인해 주세요.");
  if (text.includes("not-retained") || text.includes("recovery-unavailable")) return t("worker.recoveryNotRetained", "이 메시지는 현재 복원 가능한 대화 범위 밖에 있습니다.");
  if (text.includes("controls-unavailable") || text.includes("not on the pane")) return t("worker.recoveryUnavailable", "이 zo 프로세스는 대화 복구를 지원하지 않습니다. 업데이트한 zo로 대화를 다시 열어 주세요.");
  return text;
}

/* The approved three choices operate on the live owner's preview and revision.
 * Closing a dialog cannot submit a control; only its explicit final button can. */
function openConversationRecovery(owner, preview, intent, scope = null) {
  const back = document.activeElement;
  const ground = document.createElement("div");
  ground.className = "chat-recovery-ground";
  ground.dataset.keyboardOwner = "true";
  const dialog = document.createElement("section");
  dialog.className = "chat-recovery";
  dialog.setAttribute("role", "dialog");
  dialog.setAttribute("aria-modal", "true");
  const title = document.createElement("h2");
  title.textContent = intent === "fork" ? t("worker.forkTitle", "이 대화에서 다른 접근 시작") : t("worker.recoveryTitle", "이 턴 이전으로 돌아가기");
  dialog.setAttribute("aria-label", title.textContent);
  const prompt = document.createElement("p");
  prompt.className = "chat-recovery-prompt";
  prompt.textContent = preview.prompt;
  dialog.append(title, prompt);
  const choices = document.createElement("fieldset");
  choices.className = "chat-recovery-options";
  const legend = document.createElement("legend");
  legend.textContent = t("worker.recoveryScope", "복원 대상");
  choices.appendChild(legend);
  const options = [
    ["both", t("worker.recoveryBoth", "대화와 파일 함께"), t("worker.recoveryBothDetail", "이 턴부터의 대화와 추적된 파일 변경을 복원합니다."), preview.conversation_available && preview.files_available],
    ["conversation", t("worker.recoveryConversation", "대화만"), t("worker.recoveryConversationDetail", "현재 파일을 유지하고 대화에서 다시 시작합니다."), preview.conversation_available],
    ["files", t("worker.recoveryFiles", "파일만"), t("worker.recoveryFilesDetail", "대화를 유지하고 추적된 파일 변경을 복원합니다."), preview.files_available],
  ];
  let selected = options.find((option) => option[0] === scope && option[3])?.[0] ?? options.find((option) => option[3])?.[0] ?? null;
  for (const [value, words, detail, enabled] of options) {
    const label = document.createElement("label");
    label.className = "chat-recovery-option";
    const radio = document.createElement("input");
    radio.type = "radio";
    radio.name = "conversation-recovery-scope";
    radio.value = value;
    radio.checked = value === selected;
    radio.disabled = !enabled;
    radio.addEventListener("change", () => { if (radio.checked) selected = value; });
    const text = document.createElement("span");
    const name = document.createElement("strong");
    name.textContent = words;
    const description = document.createElement("small");
    description.textContent = detail;
    text.append(name, description);
    label.append(radio, text);
    choices.appendChild(label);
  }
  if (intent === "restore") dialog.appendChild(choices);
  const files = document.createElement("p");
  files.className = "chat-recovery-files";
  const conflicts = [...(preview.files?.conflicted ?? []), ...(preview.files?.skipped ?? []).map((entry) => entry.path)];
  const paths = [...new Set([...(preview.files?.paths ?? []), ...conflicts])];
  files.hidden = intent === "restore" && !preview.files && Boolean(preview.file_problem);
  files.textContent = intent === "fork"
    ? t("worker.forkDetail", "이 턴까지의 대화를 별도 세션으로 이어갑니다. 현재 작업 파일을 사용합니다.")
    : t("worker.recoveryTracked", "추적된 파일 {{n}}개", { n: paths.length });
  if (intent === "restore" && paths.length) {
    files.appendChild(document.createElement("br"));
    files.append(paths.map((path) => String(path).replace(`${helperBase(owner.run)}/`, "")).join("\n"));
  }
  dialog.appendChild(files);
  const note = document.createElement("p");
  note.className = "chat-recovery-note";
  note.setAttribute("role", "status");
  if (intent === "restore" && preview.file_problem) note.textContent = conversationControlError(preview.file_problem);
  else if (intent === "restore" && preview.files?.incomplete_range) note.textContent = t("worker.recoveryUntracked", "셸 명령 등으로 바뀐, 추적되지 않은 파일은 복원에 포함되지 않습니다.");
  if (conflicts.length) note.append(`\n${conflicts.join("\n")}`);
  dialog.appendChild(note);
  const footer = document.createElement("div");
  footer.className = "chat-recovery-footer";
  const close = document.createElement("button");
  close.type = "button";
  close.className = "chat-answer-action";
  close.textContent = t("worker.reviewClose", "닫기");
  const submit = document.createElement("button");
  submit.type = "button";
  submit.className = "chat-answer-action chat-answer-review";
  submit.textContent = intent === "fork" ? t("worker.forkStart", "분기해서 계속하기") : t("worker.recoveryApply", "선택한 상태로 복원");
  submit.disabled = intent === "restore" && selected === null;
  let pending = false;
  const leave = () => {
    if (pending) return;
    document.removeEventListener("keydown", onKey, true);
    ground.remove();
    if (back?.isConnected) back.focus({ preventScroll: true });
  };
  const onKey = (event) => {
    if (event.key === "Escape") { event.preventDefault(); event.stopImmediatePropagation(); leave(); }
    if (event.key === "Tab") {
      // A radio group has one Tab stop: its checked option. Arrow keys move
      // within the group; counting unchecked options lets Shift+Tab escape.
      const controls = [...dialog.querySelectorAll("button:not(:disabled), input:not(:disabled)")]
        .filter((node) => node.type !== "radio" || node.checked);
      const first = controls[0], last = controls.at(-1);
      if (event.shiftKey && document.activeElement === first) { event.preventDefault(); last?.focus(); }
      else if (!event.shiftKey && document.activeElement === last) { event.preventDefault(); first?.focus(); }
    }
  };
  close.addEventListener("click", leave);
  ground.addEventListener("click", (event) => { if (event.target === ground) leave(); });
  submit.addEventListener("click", async () => {
    if (pending) return;
    pending = true;
    submit.disabled = true;
    close.disabled = true;
    choices.disabled = true;
    note.textContent = t("worker.recoveryApplying", "선택한 상태를 적용하는 중…");
    try {
      const result = await invoke("pane_conversation_action", { term: owner.run.term, session: owner.session,
        action: { kind: intent, message_index: preview.message_index, revision: preview.revision,
          ...(intent === "restore" && { scope: selected }) } });
      if (!["restored", "forked"].includes(result.kind)) {
        note.textContent = result.kind === "fork_saved"
          ? t("worker.forkSaved", "분기 대화는 저장했지만 열지 못했습니다. 대화 목록에서 다시 열어 주세요.")
          : result.kind === "restored_note_failed"
            ? t("worker.recoveryNoteFailed", "선택한 상태는 복원했지만 복구 기록을 저장하지 못했습니다. 세션 상태를 확인해 주세요.")
            : t("worker.recoveryIncomplete", "복원이 완료되지 않았습니다. 대화는 지우지 않았습니다. 파일 상태를 확인해 주세요.");
        const changed = [...(result.files?.restored ?? []), ...(result.files?.deleted ?? [])];
        if (changed.length) note.append(`\n${changed.join("\n")}`);
        return;
      }
      const page = listOfRun(owner.run)?.closest(".worker-view")?.__helperPage;
      if (page?.find && !page.find.bar.hidden) closeChatFind(page);
      if (intent === "restore") {
        forgetHeldTurns(owner.run.helper);
        owner.run.helper.next = null;
        owner.run.helper.filling = true;
        if (selected !== "files" && !owner.run.draft?.trim()) putComposerDraft(owner.run, result.prompt ?? "");
        await pollHelperPages();
      }
      pending = false;
      leave();
    } catch (error) {
      note.textContent = conversationControlError(error);
    } finally {
      pending = false;
      close.disabled = false;
      // A failed or uncertain write is inspected through a fresh preview;
      // this button never submits the same restore again.
      submit.disabled = true;
    }
  });
  footer.append(close, submit);
  dialog.appendChild(footer);
  ground.appendChild(dialog);
  document.body.appendChild(ground);
  document.addEventListener("keydown", onKey, true);
  (dialog.querySelector("input:checked") ?? close).focus();
}

/* 「이 변경 되돌리기」 — the one recovery dialog for this answer, 「파일만」 preselected. It asks the live owner
 * once, as a hand first reaches its card (`__ask`), whether the files scope can be chosen: without it the
 * button stands disabled and its tooltip is the dialog's own reason. A pane with no recovery path has no
 * button. */
function conversationReviewUndoButton(list, answer) {
  const owner = conversationControlOwner(list, answer);
  if (!owner) return null;
  const button = document.createElement("button");
  button.type = "button";
  button.className = "chat-answer-action chat-review-undo";
  button.dataset.keyboardOwner = "true";
  const words = t("worker.reviewUndo", "파일만 복원");
  button.textContent = words;
  const stand = (problem) => {
    button.disabled = problem !== null;
    labelButton(button, problem ?? words);
  };
  const ask = async () => {
    if (conversationControlBusy(owner)) {
      stand(t("worker.recoveryBusy", "진행 중인 작업과 대기 메시지를 마친 뒤 사용할 수 있습니다."));
      return null;
    }
    owner.run.conversationActionPending = true;
    try {
      const preview = await conversationControlPreview(owner);
      stand(conversationFilesProblem(preview));
      return preview;
    } catch (error) {
      stand(conversationControlError(error));
      return null;
    } finally {
      owner.run.conversationActionPending = false;
      // The answer's own way back and fork waited while this asked: they are
      // told it is over, not left waiting until the next paint.
      const actions = list.__actions;
      if (actions?.__row?.isConnected) updateConversationActions(actions, list, actions.__row);
    }
  };
  stand(null);
  // Asked once, by the card it stands in, when a hand first reaches the card
  // (`answerResultNode`): until the owner answers it waits, as it did while the
  // review panel opened.
  button.__ask = () => {
    button.disabled = true;
    void ask();
  };
  button.addEventListener("click", async () => {
    if (button.disabled) return;
    button.disabled = true;
    const preview = await ask();
    if (preview && preview.files_available === true) openConversationRecovery(owner, preview, "restore", "files");
  });
  return button;
}

/* ---- the conversation's own panel, in the right column (2026-11-08) ----------
 *
 * T3 Code keeps a card beside its conversation that says where the work
 * stands — the branch, the changes, the helpers it runs (the person's pick,
 * window artifact p-86fbaa96b6d0fc7b, D6). The right column takes one activity
 * at a time (`setActivityItem`); this is its first, 「대화」: the conversation
 * in front, told in four short cards — who answers and how full its context
 * is; what its last answered turn changed, how its tests went, and the doors
 * to the review and to source control; the checkout it works in; the helpers
 * it runs. Only facts the window already holds — a fact it does not hold is
 * not drawn — painted while its tab is up, and only when what it says moved. */
function chatActivityFacts(run) {
  const spec = agentSpecOf(run);
  const reading = spec ? composerRoad(run, spec).usage() : null;
  const list = { __run: run };
  // The turns that changed files, by their last answer, numbered as the person's
  // words count them (T3 Code's 「Turn 2」 picker); the panel shows the one the
  // person picked (`run.panelTurn`), else the newest.
  const turns = run.helper.turns;
  const changed = [];
  let said = 0;
  let last = null;
  const close = () => {
    if (last && answerChanges(list, last).length > 0) changed.push({ seq: last.seq, n: said });
    last = null;
  };
  for (const turn of turns) {
    if (turn.role === "user") {
      close();
      said += 1;
    } else if (turn.role === "assistant") last = turn;
  }
  close();
  const picked = changed.find((one) => one.seq === run.panelTurn) ?? changed.at(-1) ?? null;
  const answer = picked ? turns.find((turn) => turn.seq === picked.seq) : turns.findLast((turn) => turn.role === "assistant") ?? null;
  const files = new Map();
  for (const edit of answer ? answerChanges(list, answer) : []) {
    const file = files.get(edit.path) ?? { path: edit.path, added: 0, removed: 0 };
    for (const line of edit.lines ?? []) {
      if (line.kind === "add") file.added += 1;
      if (line.kind === "del") file.removed += 1;
    }
    files.set(edit.path, file);
  }
  const tests = answer ? answerTestLine(list, answer) : null;
  return {
    agent: agentName(run.agent),
    model: runModelWords(run) ?? "",
    turns: run.helper.turns.filter((turn) => turn.role === "user").length,
    wire: Boolean(run.wire),
    context: reading?.tokens > 0 ? { tokens: reading.tokens, window: reading.window > 0 ? reading.window : 0 } : null,
    files: [...files.values()],
    tests: tests ? { ok: tests.ok, words: tests.words } : null,
    changed,
    picked: picked?.seq ?? null,
    git: chatGitFacts(run),
    pane: run.wire || run.term === undefined || run.term === null ? null : run.term,
    helpers: helperTasksOf(run).map((task) => helperTaskLabel(task)),
  };
}

function chatPanelNode(tag, className, words = "") {
  const node = document.createElement(tag);
  node.className = className;
  if (words) node.textContent = words;
  return node;
}

/* One card: its title, its rows, and the doors under them. */
function chatPanelCard(title, rows, doors = []) {
  const card = chatPanelNode("section", "chat-panel-card");
  card.append(chatPanelNode("h3", "chat-panel-title", title), ...rows);
  if (doors.length > 0) {
    const bar = chatPanelNode("div", "chat-panel-doors");
    bar.append(...doors);
    card.appendChild(bar);
  }
  return card;
}

/* A row: what it is on the left, its value — quiet, tabular — on the right. */
function chatPanelRow(words, value = "", className = "") {
  const row = chatPanelNode("div", `chat-panel-row${className ? ` ${className}` : ""}`);
  row.appendChild(chatPanelNode("span", "chat-panel-words", words));
  if (value) row.appendChild(chatPanelNode("span", "chat-panel-value", value));
  return row;
}

function chatPanelDoor(words, go) {
  const door = chatPanelNode("button", "chat-panel-door", words);
  door.type = "button";
  door.addEventListener("click", go);
  return door;
}

function chatPanelCards(facts, page) {
  const run = page.run;
  const cards = [];
  // Who answers, how many turns, how full its context is.
  const said = [chatPanelRow(facts.agent, facts.model)];
  said.push(chatPanelRow(
    t("chatPanel.turns", "차례 {{n}}", { n: facts.turns }),
    facts.wire ? t("chatPanel.wire", "GUI 세션") : t("chatPanel.pane", "판 · 전사 보기"),
  ));
  if (facts.context) {
    const { tokens, window } = facts.context;
    said.push(chatPanelRow(t("chatPanel.context", "문맥"), window > 0 ? `${tokenShort(tokens)} / ${tokenShort(window)}` : tokenShort(tokens)));
    if (window > 0) {
      const meter = chatPanelNode("div", "chat-panel-meter");
      meter.setAttribute("aria-hidden", "true");
      const fill = chatPanelNode("span", "chat-panel-meter-fill");
      fill.style.width = `${Math.round(Math.min(1, tokens / window) * 100)}%`;
      meter.appendChild(fill);
      said.push(meter);
    }
  }
  cards.push(chatPanelCard(t("chatPanel.conversation", "이 대화"), said));
  // What a turn changed — the newest that did, or the one picked — and how its tests went.
  const changed = [];
  if (facts.changed.length > 1) {
    const pick = chatPanelNode("select", "chat-panel-pick");
    pick.setAttribute("aria-label", t("chatPanel.turnPick", "변경을 볼 차례"));
    for (const one of facts.changed) {
      const option = chatPanelNode("option", "", t("chatPanel.turnAt", "차례 {{n}}", { n: one.n }));
      option.value = String(one.seq);
      option.selected = one.seq === facts.picked;
      pick.appendChild(option);
    }
    pick.addEventListener("change", () => {
      run.panelTurn = Number(pick.value);
      paintChatActivity();
    });
    changed.push(pick);
  }
  for (const file of facts.files) {
    const row = chatPanelRow(file.path, `+${file.added} −${file.removed}`, "is-file");
    row.firstElementChild.dataset.tip = file.path;
    changed.push(row);
  }
  if (facts.tests) changed.push(chatPanelRow(facts.tests.words, "", facts.tests.ok ? "is-passed" : "is-failed"));
  if (facts.files.length === 0) changed.push(chatPanelRow(t("chatPanel.noChanges", "마지막 차례에 바뀐 파일 없음"), "", "is-quiet"));
  const doors = [];
  if (facts.files.length > 0) {
    doors.push(chatPanelDoor(t("chatPanel.review", "변경 보기"), () => {
      const answer = run.helper.turns.find((turn) => turn.seq === facts.picked);
      if (answer && page.turns?.isConnected) showAnswerResult(page.turns, answer);
    }));
  }
  doors.push(chatPanelDoor(t("chatPanel.sourceControl", "소스 컨트롤"), () => setActivityItem("scm")));
  cards.push(chatPanelCard(t("chatPanel.changes", "변경"), changed, doors));
  // The checkout it works in.
  if (facts.git || facts.pane !== null) {
    const rows = [];
    if (facts.git) {
      rows.push(chatPanelRow(facts.git.branch, facts.git.changes === null ? "" : t("worker.stackChanges", "변경 {{n}}", { n: facts.git.changes }), "is-branch"));
    }
    const terminal = facts.pane === null ? [] : [chatPanelDoor(t("chatPanel.terminal", "터미널로 보기"), () => void setPaneChat(facts.pane, false))];
    cards.push(chatPanelCard(t("chatPanel.worktree", "작업 트리"), rows, terminal));
  }
  // The helpers it runs.
  const helpers = facts.helpers.map((label) => chatPanelRow(label, "", "is-helper"));
  if (helpers.length === 0) helpers.push(chatPanelRow(t("chatPanel.noHelpers", "도는 하위 작업 없음"), "", "is-quiet"));
  cards.push(chatPanelCard(t("chatPanel.helpers", "하위 작업"), helpers));
  return cards;
}

/* The panel as the conversation in front stands — or, with none in front, the
 * one sentence that says what it is for. Asked by every conversation paint, by
 * the tab's arrival and by a change of the tab in front; quiet when nothing moved. */
function paintChatActivity() {
  const host = document.getElementById("activity-chat");
  if (!host || host.hidden) return;
  const page = chatFindPage();
  const facts = page?.run ? chatActivityFacts(page.run) : null;
  const said = JSON.stringify([page?.id ?? null, facts, locale]);
  if (host.__said === said && host.__page === page) return;
  host.__said = said;
  host.__page = page;
  if (!facts) {
    host.replaceChildren(chatPanelNode("p", "chat-panel-empty", t("chatPanel.empty", "대화가 앞에 있으면 그 대화가 바꾼 파일·시험·작업 트리·하위 작업을 여기서 봅니다.")));
    return;
  }
  host.replaceChildren(...chatPanelCards(facts, page));
}

/* ---- quoting an answer into the composer (2026-11-08, F5) ---------------------
 *
 * T3 Code's 「Cite in composer」: words chosen inside one answer raise one small
 * button over the choice, 「인용해 묻기」; a press puts them at the head of that
 * page's composer as a quote (`> ` lines and an empty line under it), the caret
 * after it, and sends nothing — the person writes the question. The button
 * goes with the choice, and a press on it keeps the choice (`pointerdown` does
 * not take it). One button for the window, built the first time it stands. */
let chatCiteButton = null;
let chatCiteFrame = 0;

function chatCiteNode() {
  const button = document.createElement("button");
  button.type = "button";
  button.className = "chat-cite";
  button.hidden = true;
  // Enter and Space, while it has focus, are its own (`rearmKeySink`).
  button.dataset.keyboardOwner = "true";
  const words = document.createElement("span");
  words.textContent = t("worker.cite", "인용해 묻기");
  button.append(iconNode("quote"), words);
  button.addEventListener("pointerdown", (event) => event.preventDefault());
  button.addEventListener("click", () => citeIntoComposer(button.__cite));
  document.body.appendChild(button);
  return button;
}

/* The choice, when it lies inside one answer of a page that has a composer. */
function chatCiteChoice() {
  const chosen = document.getSelection();
  if (!chosen || chosen.isCollapsed || chosen.rangeCount === 0) return null;
  const text = String(chosen).trim();
  if (text === "") return null;
  const range = chosen.getRangeAt(0);
  const at = range.commonAncestorContainer;
  const said = (at.nodeType === Node.ELEMENT_NODE ? at : at.parentElement)?.closest(".helper-turn.is-assistant .helper-said");
  const box = said?.closest(".worker-view")?.querySelector(".worker-composer-box");
  if (!said || !box) return null;
  return { text, box, rect: range.getBoundingClientRect() };
}

function standChatCite() {
  chatCiteFrame = 0;
  const choice = chatCiteChoice();
  if (!choice) {
    if (chatCiteButton) chatCiteButton.hidden = true;
    return;
  }
  const button = (chatCiteButton ??= chatCiteNode());
  button.__cite = choice;
  button.hidden = false;
  button.style.left = `${Math.round(choice.rect.right)}px`;
  button.style.top = `${Math.round(choice.rect.top)}px`;
}

function askChatCite() {
  if (!chatCiteFrame) chatCiteFrame = requestAnimationFrame(standChatCite);
}

document.addEventListener("selectionchange", askChatCite);
// A list that scrolls under a standing button carries the button with the words.
document.addEventListener("scroll", () => {
  if (chatCiteButton && !chatCiteButton.hidden) askChatCite();
}, true);

/* The quote goes in at the head of what the person was writing; the composer's
 * own input road keeps the draft and the send's face (`input`). */
function citeIntoComposer(choice) {
  if (!choice?.box?.isConnected) return;
  const box = choice.box;
  const head = `${choice.text.split("\n").map((line) => `> ${line}`).join("\n")}\n\n`;
  box.value = `${head}${box.value}`;
  box.dispatchEvent(new Event("input", { bubbles: true }));
  box.focus({ preventScroll: true });
  box.setSelectionRange(head.length, head.length);
  document.getSelection()?.removeAllRanges();
  if (chatCiteButton) chatCiteButton.hidden = true;
}
