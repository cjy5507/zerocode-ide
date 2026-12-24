/* Paired work view. PC data only ever becomes text. The same pairing,
 * drafts, answer cards, delivery receipts and stop button serve both clients. */
self.phoneWork = function phoneWork(context) {
  "use strict";

  const { root, t, ago, clock, drafts, orders, keyOf, questionCard, sendOrder, orderFault, instructBytes,
    cuTargets, request, device, isOffline } = context;
  /* Every streaming pace, in one place. A visible pane keeps one read in
   * flight: often while its agent writes, less after a read that failed.
   * What a read brings is written out a few characters a frame, faster the
   * further the view falls behind. */
  const PACE = Object.freeze({
    pcPollMs: 250,
    retryMs: 1200,
    // The phone's own assistant holds each read until there is news, this
    // long at most.
    directPollMs: 16,
    directWaitMs: 2000,
    // Time per scene in the phone home's opt-in conversation replay.
    replayMs: 3200,
    minCharsPerFrame: 3,
    backlogDivisor: 10,
  });
  // This overview holds short previews. Opening one reads the full session.
  const RECENT_PER_PANE = 24;
  const PREVIEW_CHARS = 192;
  const FOLLOW_GAP = 32;
  // A log counts as read to its end this close to its bottom.
  const PIN_GAP = 48;
  const MINUTE = 60_000;
  const SVG = "http://www.w3.org/2000/svg";
  const paths = {
    house: "m3 10 9-7 9 7v9q0 2-2 2h-4v-8H9v8H5q-2 0-2-2Z",
    more: "M5 12h.15M12 12h.15M19 12h.15",
    play: "M6 4 20 12 6 20Z",
    pause: "M6 4h3v16H6ZM15 4h3v16h-3Z",
    work: "m12 3 10 5-10 5L2 8zM2 12l10 5 10-5M2 16l10 5 10-5",
    people: "M13 8a4 4 0 1 1-8 0 4 4 0 0 1 8 0ZM2 20a7 6 0 0 1 14 0M16 4.5a3.8 3.8 0 0 1 0 7.3M18 14.5q4 1.5 4 5.5",
    assistant: "M10 4q1.5 7.5 9 9-7.5 1.5-9 9-1.5-7.5-9-9 7.5-1.5 9-9ZM19 2v6M16 5h6",
    voice: "M2 10v4m4-8v12m4-16v20m4-15v10m4-12v14m4-9v4",
    mic: "M9 5a3 3 0 0 1 6 0v7a3 3 0 0 1-6 0ZM5 11v1a7 7 0 0 0 14 0v-1M12 19v3",
    call: "M6 3H4Q2 3 2 5c0 8 9 17 17 17q2 0 2-2v-3q0-1-1-2l-4-1-3 2-5-5 2-3-1-4q-1-1-3-1Z",
    calendar: "M5 5h14q2 0 2 2v12q0 2-2 2H5q-2 0-2-2V7q0-2 2-2ZM7 2v6m10-6v6M3 11h18M7 15h3",
    photo: "M4 3h16q1 0 1 1v16q0 1-1 1H4q-1 0-1-1V4q0-1 1-1ZM3 18l6-6 4 4 3-3 5 5M16 8a1 1 0 1 1-2 0 1 1 0 1 1 2 0",
    camera: "M3 7h4l2-3h6l2 3h4v13H3ZM16 13a4 4 0 1 1-8 0 4 4 0 1 1 8 0",
    pin: "M12 22S4 15 4 10a8 8 0 1 1 16 0c0 5-8 12-8 12ZM15 10a3 3 0 1 1-6 0 3 3 0 1 1 6 0",
    search: "M18 10.5A7.5 7.5 0 1 1 3 10.5a7.5 7.5 0 0 1 15 0Zm-2 5.5 5 5",
    settings: "M3 7h6m4 0h8M3 17h10m4 0h4M13 7a2 2 0 1 1-4 0 2 2 0 1 1 4 0ZM17 17a2 2 0 1 1-4 0 2 2 0 1 1 4 0Z",
    next: "m9 5 7 7-7 7", back: "m15 5-7 7 7 7", down: "m5 9 7 7 7-7",
    up: "M12 20V4m-7 7 7-7 7 7", close: "m6 6 12 12M18 6 6 18",
    stop: "M5 5h14v14H5z", ok: "m4 12 5 5L20 6",
    folder: "M2 6q0-2 2-2h5l2 2h9q2 0 2 2v10q0 2-2 2H4q-2 0-2-2ZM2 10h20",
    plus: "M5 12h14M12 5v14",
    expand: "M4 10V4h6M14 4h6v6M20 14v6h-6M10 20H4v-6",
    copy: "M9 8h10v13H9zM15 8V3H4v13h5",
    edit: "m14 5 5 5M4 20l5-1L21 7q1-1 0-2l-2-2q-1-1-2 0L5 15ZM12 20h9",
    terminal: "M4 4h16q2 0 2 2v12q0 2-2 2H4q-2 0-2-2V6q0-2 2-2Zm3 5 3 3-3 3m6 0h4",
    clock: "M22 12a10 10 0 1 1-20 0 10 10 0 1 1 20 0ZM12 6v6l4 2",
    // A chat bubble with a plus: a new conversation, not the composer's actions.
    newChat: "M4 4h16q1 0 1 1v11q0 1-1 1H9l-5 4V5q0-1 1-1ZM12 7.5v6M9 10.5h6",
    history: "M3 12a9 9 0 1 0 3-6.7M3 4v4h4M12 7v5l3 2",
    trash: "M4 7h16M9 7V4h6v3M6 7l1 13q0 1 1 1h8q1 0 1-1l1-13M10 11v6M14 11v6",
    hub: "M4 4h6v6H4zM14 4h6v6h-6zM4 14h6v6H4zM17 14v6M14 17h6",
    notes: "M7 3h12q1 0 1 1v16q0 1-1 1H7zM4 7h3M4 12h3M4 17h3M11 8h5M11 12h5",
  };
  // A drag on a sheet follows the finger 1:1 and lets go past a quarter of
  // the sheet or a flick (emilkowalski/vaul); its curve and times are CSS's.
  const SHEET = Object.freeze({ dismissShare: 0.25, flickPxPerMs: 0.4, slopPx: 8 });
  // Intentional horizontal swipes between adjacent rendered top-level tabs:
  // edge-guarded for native back gestures, direction-locked, passive-only.
  const SWIPE = Object.freeze({
    edgePx: 28,
    slopPx: 12,
    minPx: 64,
    minShare: 0.18,
    maxMinPx: 96,
    lockRatio: 1.5,
    maxVerticalPx: 64,
    maxScrollDriftPx: 4,
    longPressMs: 350,
    maxDurationMs: 700,
    ghostMs: 400,
    ghostRadiusPx: 32,
  });
  const SWIPE_BLOCKED = [
    "button", "a", "input", "textarea", "select", "option", "label", "summary",
    "[role='button']", "[role='link']", "[role='switch']", "[role='checkbox']",
    "[role='radio']", "[role='slider']", "[role='tab']", "[role='menuitem']",
    "[role='textbox']", "[contenteditable]:not([contenteditable='false'])",
    "dialog", "[role='dialog']", "[role='alertdialog']", "[aria-modal='true']",
    ".work-sheet", ".work-toast", ".work-nav", ".work-editor", ".work-compose",
  ].join(", ");
  // The keyboard counts as up below 85% of the full height, and down again
  // only within 60px of it, so a bar that jitters never flaps the fold.
  const KEYBOARD_BACK_PX = 60;

  function icon(name) {
    const svg = document.createElementNS(SVG, "svg");
    svg.setAttribute("viewBox", "0 0 24 24");
    svg.setAttribute("aria-hidden", "true");
    const path = document.createElementNS(SVG, "path");
    path.setAttribute("d", paths[name]);
    svg.append(path);
    return svg;
  }

  function node(tag, cls, ...children) {
    const element = document.createElement(tag);
    if (cls) element.className = cls;
    element.append(...children);
    return element;
  }

  // Puts `wanted` into `parent` in order. A node already in its place is not
  // touched, so its text selection and disclosure stay as the person left them.
  function place(parent, wanted) {
    wanted.forEach((one, i) => {
      const here = parent.children[i];
      if (here !== one) parent.insertBefore(one, here ?? null);
    });
    while (parent.children.length > wanted.length) parent.lastElementChild.remove();
  }

  // The node drawn for `key` last time while its `sig` holds, else a new one.
  function keyed(was, next, key, sig, build) {
    const drawn = was.get(key);
    const one = drawn?.sig === sig ? drawn.node : build();
    next.set(key, { node: one, sig });
    return one;
  }

  /* Markdown becomes DOM, never parsed HTML: the blocks of a message, and the
   * marks inside a line. Text still streaming first closes what it left open,
   * as vercel/streamdown's remend does, so half a fence or a lone backtick
   * never shows as raw marks. A block drawn before stays the same node. */
  const FENCE = /^ {0,3}(`{3,}|~{3,})\s*([^\s`]*)/;
  // A masked PC attachment has no safe destination to open on the phone.
  const LOCAL_ATTACHMENT = /^!?\[([^\[\]\n]{1,160}?)(?:\]\(?\s*|\s+)\[redacted\]\)?$/i;
  const BULLET = /^\s*[-*+•]\s+/;
  const NUMBER = /^\s*\d+[.)]\s+/;
  const QUOTE = /^ {0,3}> ?/;
  const HEADING = /^ {0,3}#{1,6}\s+(.*?)(?:\s+#+)?\s*$/;
  const RULE = /^ {0,3}([-*_])(?:\s*\1){2,}\s*$/;
  // Code, bold, italic, then the opening of a link that leaves the page only for
  // http(s): `addressEnd` finds where its address closes, as a regex cannot pair
  // nested parentheses. No lookbehind: the app's WebView reaches back to iOS 15.
  const INLINE = /(`+)([^`]|[^`][\s\S]*?[^`])\1(?!`)|\*\*(?=\S)((?:(?!\*\*)[\s\S])*?\S)\*\*|(^|[^\w*])\*(?=[^\s*])([^*\n]*?[^\s*])\*(?![\w*])|\[([^\]\n]+)\]\((?=https?:\/\/)/g;
  // Between those marks, prose names an https address bare or in angle brackets.
  const BARE = /<https:\/\/|https:\/\//gi;
  const kindOf = (line) => BULLET.test(line) ? "ul" : NUMBER.test(line) ? "ol" : QUOTE.test(line) ? "quote" : "p";
  const closes = (line, mark) => {
    const hit = /^ {0,3}(`{3,}|~{3,})\s*$/.exec(line);
    return !!hit && hit[1][0] === mark[0] && hit[1].length >= mark.length;
  };

  // Use the same markdown-it block tokens as the desktop. Keep the phone's
  // inline reader for cells so that links and code obey its normal guards.
  const divider = /^[ \t|:-]+$/;
  function tableAt(lines, start, open) {
    const head = lines[start];
    if (!head?.includes("|")) return null;
    const rule = lines[start + 1];
    // As in Codex's streaming controller, hold back an undecided header.
    if (open && /^\s*\|/.test(head) && (rule == null ||
      (start + 2 === lines.length && (!rule || divider.test(rule))))) return { pending: true };
    if (!rule?.includes("|") || !divider.test(rule) || !rule.includes("-")) return null;
    let end = start + 2;
    while (end < lines.length && lines[end].includes("|") && !FENCE.test(lines[end])) end++;
    const tableText = lines.slice(start, end).join("\n");
    const tokens = self.MDIT.parseBlocks(tableText);
    if (tokens[0]?.type !== "table_open" || tokens[0].map[1] !== end - start) return null;
    const rows = [];
    const align = [];
    for (const token of tokens) {
      if (token.type === "tr_open") rows.push([]);
      if (token.type === "inline") rows[rows.length - 1].push(token.content);
      if (token.type === "th_open") {
        const side = token.attrGet("style")?.split(":")[1];
        align.push(side === "center" || side === "right" ? side : "left");
      }
    }
    return { kind: "table", rows, align, src: tableText, end };
  }

  function blocks(text, open) {
    const lines = text.split("\n");
    const starts = [];
    let pos = 0;
    for (const line of lines) {
      starts.push(pos);
      pos += line.length + 1;
    }
    const out = [];
    for (let i = 0; i < lines.length;) {
      const line = lines[i];
      const fence = FENCE.exec(line);
      if (fence) {
        let end = i + 1;
        while (end < lines.length && !closes(lines[end], fence[1])) end++;
        const block = { kind: "code", lang: fence[2], closed: end < lines.length, text: lines.slice(i + 1, end).join("\n"),
          src: lines.slice(i, end + 1).join("\n"), at: starts[i] };
        if (block.closed && /^(?:text|plaintext|ascii)?$/i.test(block.lang)) {
          block.bars = self.AnswerCharts.parseTextBars(block.text);
          if (block.bars && out.at(-1)?.image) {
            const caption = out.pop();
            block.bars.title = caption.text;
            block.src = caption.src + "\n" + block.src;
            block.at = caption.at;
          }
        }
        out.push(block);
        i = end + 1;
        continue;
      }
      if (!line.trim()) {
        i++;
        continue;
      }
      const table = tableAt(lines, i, open);
      if (table?.pending) break;
      if (table) {
        out.push({ ...table, at: starts[i] });
        i = table.end;
        continue;
      }
      const local = LOCAL_ATTACHMENT.exec(line.trim());
      if (local) {
        out.push({ kind: "local", image: line.trimStart().startsWith("!"), text: local[1], src: line, at: starts[i++] });
        continue;
      }
      const heading = HEADING.exec(line);
      if (RULE.test(line) || heading) {
        out.push(heading ? { kind: "h", text: heading[1], src: line, at: starts[i] } : { kind: "hr", src: line, at: starts[i] });
        i++;
        continue;
      }
      // A list goes on through its items' wrapped lines; a quote and a
      // paragraph go on through lines of their own kind.
      const kind = kindOf(line);
      let end = i + 1;
      for (; end < lines.length; end++) {
        const next = lines[end];
        if (!next.trim() || FENCE.test(next) || HEADING.test(next) || RULE.test(next) || LOCAL_ATTACHMENT.test(next.trim())) break;
        if (tableAt(lines, end, open)) break;
        const nextKind = kindOf(next);
        if (nextKind !== kind && !(nextKind === "p" && (kind === "ul" || kind === "ol"))) break;
      }
      const part = lines.slice(i, end);
      const joined = part.join("\n");
      if (kind === "ul" || kind === "ol") {
        const marker = kind === "ul" ? BULLET : NUMBER;
        const items = [];
        for (const one of part) {
          if (marker.test(one)) items.push(one.replace(marker, ""));
          else items[items.length - 1] += "\n" + one.trim();
        }
        out.push({ kind, items, start: kind === "ol" ? parseInt(line, 10) : 1, src: joined, at: starts[i] });
      } else {
        out.push({ kind, text: kind === "quote" ? part.map((one) => one.replace(QUOTE, "")).join("\n") : joined, src: joined,
          at: starts[i] });
      }
      i = end;
    }
    return out;
  }

  // What a stream has written so far, its open marks closed.
  function remend(text) {
    let open = null;
    // Where the text after the last closed fence starts: no mark in a code
    // block before it is the tail's to close.
    let afterFence = 0;
    let at = 0;
    for (const line of text.split("\n")) {
      at += line.length + 1;
      const fence = FENCE.exec(line);
      if (!fence) continue;
      if (!open) open = fence[1];
      else if (closes(line, open)) {
        open = null;
        afterFence = Math.min(at, text.length);
      }
    }
    // blocks() already handles an open fence. A synthetic closing line
    // would cause a partial diagram to be laid out on every frame.
    if (open) return text;
    const cut = text.lastIndexOf("\n\n");
    const start = Math.max(cut < 0 ? 0 : cut + 2, afterFence);
    let tail = text.slice(start);
    let ticks = null;
    let from = 0;
    for (const run of tail.matchAll(/`+/g)) {
      if (!ticks) [ticks, from] = [run[0], run.index];
      else if (run[0] === ticks) ticks = null;
    }
    // An opened span with words in it closes; one with none yet waits unseen.
    if (ticks) tail = tail.slice(from + ticks.length).trim() ? tail + ticks : tail.slice(0, from);
    if ((tail.replace(/(`+)[\s\S]*?\1/g, "").match(/\*\*/g)?.length ?? 0) % 2) {
      const last = tail.lastIndexOf("**");
      tail = tail.slice(last + 2).trim() ? tail + "**" : tail.slice(0, last);
    }
    // A link still arriving shows its words alone, until its address closes.
    return text.slice(0, start) + tail.replace(/\[([^\]\n]*)\](?:\(([^\s]*))?$/,
      (whole, words, address) => address != null && addressEnd(address, 0) >= 0 ? whole : words);
  }

  const UNSAFE_URL = /[\s\u0000-\u001f\u007f-\u009f\u2028\u2029\u202a-\u202e\u2066-\u2069\\]/u;
  const MAX_URL = 2048;
  function safeHttpsUrl(raw) {
    if (typeof raw !== "string" || !raw || raw.length > MAX_URL || UNSAFE_URL.test(raw) || !/^https:\/\//i.test(raw)) {
      return null;
    }
    const rest = raw.slice(8);
    const end = rest.search(/[/?#]/);
    const authority = end < 0 ? rest : rest.slice(0, end);
    if (!authority || authority.includes("@")) return null;
    let parsed;
    try {
      parsed = new URL(raw);
    } catch {
      return null;
    }
    if (parsed.protocol !== "https:" || parsed.username || parsed.password || !parsed.hostname) return null;
    return parsed.href;
  }

  function showLinkStatus(anchor, key) {
    const wrap = anchor.closest(".work-log-wrap");
    const host = wrap?.parentElement;
    if (!host) return;
    let status = host.querySelector(":scope > .work-link-status");
    if (!key) {
      if (status) {
        status.textContent = "";
        status.hidden = true;
        delete status.dataset.error;
      }
      return;
    }
    if (!status) {
      status = node("p", "work-sub work-link-status");
      status.setAttribute("role", "status");
      wrap.after(status);
    }
    status.textContent = t(key);
    status.dataset.error = "true";
    status.hidden = false;
  }

  async function openLink(raw, event, report) {
    if (!device || !event?.isTrusted) return { ok: false, status: 0, key: "" };
    const url = safeHttpsUrl(raw);
    if (!url) {
      report?.("link.unsupported");
      return { ok: false, status: 400, key: "link.unsupported" };
    }
    report?.("");
    const { status } = await device("openLink", { url });
    if (status === 200 || status === 204 || status === 409) {
      report?.("");
      return { ok: status === 200, status, key: "" };
    }
    const key = status === 400 ? "link.unsupported" : "link.failed";
    report?.(key);
    return { ok: false, status, key };
  }

  const SPACE = /\s/;
  const CLOSERS = { ")": "(", "]": "[", "}": "{" };
  // Full-width and CJK punctuation and symbols: they end an address in CJK prose.
  // The full-width letters and digits beside them in those blocks are its words.
  const LETTER = /[\p{L}\p{N}]/u;
  const wide = (mark) => {
    const code = mark.charCodeAt(0);
    return (code >= 0x3000 && code <= 0x303f || code >= 0xff00 && code <= 0xffef) && !LETTER.test(mark);
  };

  // Past the `)` that closes the address starting at `from`, or -1. An address
  // holds no space and its parentheses pair off, as in CommonMark.
  function addressEnd(text, from) {
    const stop = Math.min(text.length, from + MAX_URL + 1);
    let depth = 0;
    for (let i = from; i < stop; i++) {
      const mark = text[i];
      if (mark === "(") depth++;
      else if (mark === ")") {
        if (!depth) return i + 1;
        depth--;
      } else if (SPACE.test(mark)) return -1;
    }
    return -1;
  }

  // The `>` that closes the angle address starting at `from`, or -1.
  function angleEnd(text, from) {
    const stop = Math.min(text.length, from + MAX_URL + 1);
    for (let i = from; i < stop; i++) {
      const mark = text[i];
      if (mark === ">") return i;
      if (mark === "<" || SPACE.test(mark)) return -1;
    }
    return -1;
  }

  // A literal HTML tag opens with `<` or `</` and a tag name. It shows as it was
  // written: no mark or address inside it becomes anything else.
  const TAG = /<\/?[A-Za-z][A-Za-z0-9-]*(?=[\s/>]|$)/y;

  // The first tag at or after `from` as `{ start, end }`, or null. A `>` in a
  // quoted attribute value does not close it, and one that never closes runs to
  // the end of `text`.
  function nextTag(text, from) {
    for (let start = text.indexOf("<", from); start >= 0; start = text.indexOf("<", start + 1)) {
      TAG.lastIndex = start;
      if (!TAG.test(text)) continue;
      let quote = "";
      let value = false;
      for (let i = TAG.lastIndex; i < text.length; i++) {
        const mark = text[i];
        if (quote) {
          if (mark === quote) quote = "";
        } else if (mark === ">") return { start, end: i + 1 };
        else if (value && (mark === '"' || mark === "'")) quote = mark;
        if (!quote && !SPACE.test(mark)) value = mark === "=";
      }
      return { start, end: text.length };
    }
    return null;
  }

  // A bare address stops at a space, a quote, an angle bracket, a backtick, a
  // typographic quote or an ellipsis, and at CJK punctuation. A mark that
  // `safeHttpsUrl` refuses does not stop it: it keeps the whole address from
  // becoming a link.
  function endsBare(mark) {
    const code = mark.charCodeAt(0);
    return SPACE.test(mark) || mark === '"' || mark === "<" || mark === ">" || mark === "`" ||
      code >= 0x2018 && code <= 0x201f || code === 0x2026 || wide(mark);
  }

  // Where the bare address at `from` ends, and where its link does: the sentence's
  // punctuation and any closing mark with nothing to close stay outside the link,
  // while parentheses that pair off inside it stay in. Null when it runs too long.
  function bareEnd(text, from) {
    // Each kind of bracket opened less closed so far.
    const net = { "(": 0, "[": 0, "{": 0 };
    let end = from;
    for (; end < text.length && !endsBare(text[end]); end++) {
      if (end - from === MAX_URL) return null;
      const mark = text[end];
      if (mark in net) net[mark]++;
      else if (mark in CLOSERS) net[CLOSERS[mark]]--;
    }
    let stop = end;
    for (; stop > from; stop--) {
      const mark = text[stop - 1];
      if (mark in CLOSERS) {
        if (net[CLOSERS[mark]] >= 0) break;
        net[CLOSERS[mark]]++;
      } else if (!".,;:!?'".includes(mark)) break;
    }
    return { end, stop };
  }

  // A bare address opens a word: at the start, after a space, an opening mark or
  // CJK punctuation. After `=` or a quote it is an attribute's value, and after a
  // letter or a path it is part of something else.
  function opensWord(text, at) {
    if (!at) return true;
    const before = text[at - 1];
    return SPACE.test(before) || "([{*_~|:;,!?".includes(before) || wide(before);
  }

  // The address of a Markdown link that never closed, `[words](https://…` less its
  // `)`, is not for a bare link to pick up: it stays words, as it was written.
  const unclosed = (text, at) => text[at - 1] === "(" && text[at - 2] === "]";

  const LABEL = /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/;
  const TOP_LABEL = /^(?:[a-z]{2,63}|xn--[a-z0-9-]{1,58}[a-z0-9])$/;
  // The top labels of local networks, the ones the app's answer_link.dart refuses.
  const LOCAL = new Set(["localhost", "local", "localdomain", "internal", "arpa", "lan", "home", "corp", "intranet",
    "private", "invalid", "onion"]);

  // An address prose names is a link only to a public DNS name, judged without
  // the network: two labels or more, a top label of letters and no local one.
  // An IP address, a single label or userinfo stays words.
  function publicAddress(raw) {
    const url = safeHttpsUrl(raw);
    if (!url) return false;
    const host = new URL(url).hostname;
    const labels = host.split(".");
    const top = labels[labels.length - 1];
    return host.length <= 253 && labels.length > 1 && labels.every((one) => LABEL.test(one)) && TOP_LABEL.test(top) &&
      !LOCAL.has(top);
  }

  // A link whose click opens the address natively inside the app and as a plain
  // new-tab link in a browser.
  function linkTo(words, href) {
    const link = node("a", "", words);
    link.setAttribute("href", href);
    const address = safeHttpsUrl(href);
    if (address && publicAddress(address) && /\.pdf$/i.test(new URL(address).pathname)) {
      const file = new URL(address);
      const title = words === href ? file.pathname.split("/").pop() : words;
      link.className = "work-pdf";
      link.replaceChildren(node("b", "", "PDF"), node("span", "", node("strong", "", title),
        node("small", "", file.hostname)), icon("next"));
    }
    link.target = "_blank";
    link.rel = "noopener noreferrer";
    if (device) {
      link.addEventListener("click", (event) => {
        event.preventDefault();
        event.stopPropagation();
        void openLink(link.getAttribute("href"), event, (key) => {
          if (link.isConnected) showLinkStatus(link, key);
        });
      });
      link.addEventListener("auxclick", (event) => event.preventDefault());
    }
    return link;
  }

  // `text` with its https addresses made links, `<https://…>` and bare ones alike,
  // each checked as a tap checks it and naming a public host; one that fails stays
  // words, so no credentials, control marks, backslashes or local hosts ride in a
  // link, nor any address inside an HTML tag. A bare address that runs to the
  // end of `text` may go on past it, when the text may still grow or when `next`,
  // the mark that follows, could belong to it: then it stays words too.
  function addresses(text, open, next) {
    const out = [];
    let at = 0;
    let seen = 0;
    let tag = nextTag(text, 0);
    for (const hit of text.matchAll(BARE)) {
      while (tag && tag.end <= hit.index) tag = nextTag(text, tag.end);
      if (hit.index < seen || unclosed(text, hit.index) || tag && tag.start < hit.index) continue;
      const angled = text[hit.index] === "<";
      const from = hit.index + (angled ? 1 : 0);
      let stop;
      if (angled) {
        stop = angleEnd(text, from);
        if (stop < 0) continue;
        seen = stop + 1;
      } else {
        if (!opensWord(text, from)) continue;
        const run = bareEnd(text, from);
        if (!run) continue;
        seen = run.end;
        if (run.end === text.length && (open || next === "*" || next === "[")) continue;
        stop = run.stop;
      }
      const address = text.slice(from, stop);
      if (!publicAddress(address)) continue;
      if (hit.index > at) out.push(text.slice(at, hit.index));
      out.push(linkTo(address, address));
      at = angled ? seen : stop;
    }
    if (at < text.length) out.push(text.slice(at));
    return out;
  }

  // The marks inside a line. `open` says the text may still grow: only what ends
  // it can be half written, and an emphasis that ends it may be closed for it by
  // `remend`.
  function inline(text, open = false) {
    const out = [];
    const scan = new RegExp(INLINE);
    let at = 0;
    // The first HTML tag not closed before the mark in hand.
    let tag = nextTag(text, 0);
    const plain = (to) => {
      if (to > at) out.push(...addresses(text.slice(at, to), open && to === text.length, text[to]));
    };
    for (let hit; (hit = scan.exec(text));) {
      const [whole, ticks, code, bold, lead, em, label] = hit;
      const start = hit.index + (lead?.length ?? 0);
      while (tag && tag.end <= start) tag = nextTag(text, tag.end);
      // A mark written inside a tag is the tag's words.
      if (tag && tag.start < start) {
        scan.lastIndex = tag.end;
        continue;
      }
      const end = hit.index + whole.length;
      const close = label == null ? end : addressEnd(text, end);
      // Nor is it a mark when a tag opened inside it closes past its end, as the
      // tag holds its closing marks; a code span holds its tags as code.
      let inner = ticks || close < 0 ? null : tag;
      while (inner && inner.end <= close) inner = nextTag(text, inner.end);
      if (close < 0 || inner && inner.start < close) {
        scan.lastIndex = hit.index + 1;
        continue;
      }
      const last = open && end === text.length;
      let made;
      if (ticks) {
        const shown = code.replace(/^ (.+) $/s, "$1");
        const pill = node("code", "work-inline-code", shown);
        pill.addEventListener("click", () => copy(shown, () => {
          pill.dataset.copied = "true";
          setTimeout(() => delete pill.dataset.copied, 1200);
        }));
        made = pill;
      } else if (bold != null) made = node("strong", "", ...inline(bold, last));
      else if (em != null) made = node("em", "", ...inline(em, last));
      else made = linkTo(label, text.slice(end, close - 1));
      plain(start);
      out.push(made);
      at = scan.lastIndex = close;
      if (tag && tag.start < close) tag = nextTag(text, close);
    }
    plain(text.length);
    return out;
  }

  // Copies where the page may write the clipboard; elsewhere a tap does nothing.
  function copy(text, done) {
    navigator.clipboard?.writeText(text).then(done, () => {});
  }

  // Keep the scrolling element, header, and all finished rows in place
  // when another cell arrives. A table owns its own horizontal scroll.
  const tableRows = new WeakMap();
  function drawTable(block, open, old) {
    let wrap = old;
    let previous = tableRows.get(wrap);
    if (!previous) {
      wrap = node("div", "work-md-table", node("table", "", node("thead"), node("tbody")));
      wrap.tabIndex = 0;
      previous = [];
    }
    const table = wrap.firstChild;
    const body = table.tBodies[0];
    table.classList.toggle("work-md-wide", block.align.length > 3);
    const next = [];
    block.rows.forEach((cells, index) => {
      const live = open && index === block.rows.length - 1;
      const seal = JSON.stringify([cells, block.align, live]);
      next.push(seal);
      if (previous[index] === seal) return;
      const tr = table.rows[index] || (index ? body : table.tHead).insertRow();
      tr.replaceChildren(...cells.map((text, column) => {
        const cell = node(index ? "td" : "th", "", ...inline(text, live && column === cells.length - 1));
        cell.dataset.align = block.align[column];
        if (!index) cell.scope = "col";
        return cell;
      }));
    });
    while (table.rows.length > next.length) table.deleteRow(-1);
    tableRows.set(wrap, next);
    return wrap;
  }

  function drawBlock(block, open = false) {
    if (block.kind === "code") {
      const head = node("div", "work-code-head", node("span", "", block.lang));
      if (navigator.clipboard) {
        const press = button("work-copy", t("work.copy"), () => copy(block.text, () => {
          press.textContent = t("work.copied");
          setTimeout(() => { press.textContent = t("work.copy"); }, 1500);
        }));
        head.append(press);
      }
      const raw = node("div", "work-code-block", head, node("pre", "", node("code", "", block.text)));
      return self.phoneFigures(block, open, raw, { node, button, t, device }) || raw;
    }
    if (block.kind === "hr") return node("hr", "work-md-rule");
    if (block.kind === "h") return node("h3", "work-md-h", ...inline(block.text, open));
    if (block.kind === "quote") return node("blockquote", "work-md-quote", node("p", "", ...inline(block.text, open)));
    if (block.kind === "local") return node("p", "work-sub", block.text, " · ", t("figure.pcOnly"));
    if (block.kind === "p") return node("p", "", ...inline(block.text, open));
    const list = node(block.kind, "work-md-list", ...block.items.map((item, i) =>
      node("li", "", ...inline(item, open && i === block.items.length - 1))));
    if (block.start > 1) list.start = block.start;
    return list;
  }

  /* Draws `text` into `box`, keeping every block whose source held. While
   * it streams, the blocks before its last two stand as drawn and only the
   * tail after them is read again, however long the reply grows; a block
   * still being written keeps its node, so its arrival plays once, and a
   * block new to the stream arrives softly. A later block's growth never
   * moves where an earlier complete line put a boundary. `open` says the text
   * may still grow past `words`: its last block can end in an address half
   * written, so that block is drawn again once it no longer does. */
  const proseDrawn = new WeakMap();
  function prose(box, words, streaming = false, open = streaming) {
    const text = String(words ?? "");
    let drawn = proseDrawn.get(box);
    if (!drawn) proseDrawn.set(box, drawn = { srcs: [], head: "", kept: 0 });
    const from = streaming && drawn.head && text.startsWith(drawn.head) ? drawn.head.length : 0;
    const kept = from ? drawn.kept : 0;
    const tail = from ? text.slice(from) : text;
    const parts = blocks(streaming && open ? remend(tail) : tail, open);
    const was = drawn.srcs;
    const live = (i) => open && !parts[i].closed && i === parts.length - 1;
    const seals = parts.map((part, i) => live(i) ? `${part.src}\u0000` : part.src);
    parts.forEach((part, i) => {
      const at = kept + i;
      const old = box.children[at];
      if (old && was[at] === seals[i]) return;
      const fresh = part.kind === "table" ? drawTable(part, live(i), old) : drawBlock(part, live(i));
      if (old === fresh) return;
      if (streaming && old && at < was.length && old.tagName === fresh.tagName && old.tagName !== "FIGURE" &&
          old.classList.contains("work-md-table") === fresh.classList.contains("work-md-table")) {
        old.replaceChildren(...fresh.childNodes);
        if (old.tagName === "OL") old.start = fresh.start;
        return;
      }
      if (streaming) fresh.classList.add("work-arrive");
      if (old) old.replaceWith(fresh);
      else box.append(fresh);
    });
    while (box.children.length > kept + parts.length) box.lastElementChild.remove();
    was.length = kept + parts.length;
    seals.forEach((seal, i) => { was[kept + i] = seal; });
    if (!streaming) drawn.head = "";
    else if (!from) [drawn.head, drawn.kept] = ["", 0];
    if (streaming && parts.length > 2) {
      drawn.head = text.slice(0, from + parts[parts.length - 2].at);
      drawn.kept = kept + parts.length - 2;
    }
    return box;
  }

  /* A reply streams in a few characters a frame, as Dot writes, not in the
   * lumps each read brings: gently while it keeps up, faster the further it
   * falls behind. What a box held when it first streamed shows at once, and
   * a stream that settles, or a reader who asked for less motion, shows
   * whole. Only the view eases: whatever reads a reply aloud reads the text
   * as it came. A reader at the log's end stays there through every frame. */
  const still = matchMedia("(prefers-reduced-motion: reduce)");
  const reveals = new WeakMap();
  function smooth(box, words, working, follow) {
    const text = String(words ?? "");
    let one = reveals.get(box);
    if (!one) reveals.set(box, one = { text, shown: text.length, frame: 0 });
    let same = 0;
    while (same < one.shown && same < text.length && one.text[same] === text[same]) same++;
    one.shown = !working || still.matches ? text.length : same;
    one.text = text;
    one.follow = follow;
    one.working = !!working;
    box.classList.toggle("work-streaming", !!working);
    prose(box, text.slice(0, one.shown), true, one.working || one.shown < text.length);
    if (one.shown < text.length && !one.frame) one.frame = requestAnimationFrame(() => reveal(box));
    return box;
  }

  function reveal(box) {
    const one = reveals.get(box);
    one.frame = 0;
    if (!box.isConnected || one.shown >= one.text.length) return;
    const pinned = one.follow?.pinned();
    const behind = one.text.length - one.shown;
    let end = one.shown + Math.min(behind, Math.max(PACE.minCharsPerFrame, Math.ceil(behind / PACE.backlogDivisor)));
    // Never between the two halves of one character, such as an emoji.
    const code = one.text.charCodeAt(end - 1);
    if (code >= 0xD800 && code <= 0xDBFF) end++;
    one.shown = end;
    prose(box, one.text.slice(0, end), true, one.working || end < one.text.length);
    if (pinned) one.follow.settle(pinned);
    if (end < one.text.length) one.frame = requestAnimationFrame(() => reveal(box));
  }

  // A log follows its newest line while the person reads at its bottom.
  // Scrolled up, it stays put and offers a way down, counting what arrived.
  // A read draws once, so it follows once per read, right after the draw.
  // By itself it never goes past `opening`, the box a long answer is read
  // from: there it stays, until the person goes on.
  const atBottom = (log) => log.scrollHeight - log.clientHeight - log.scrollTop < PIN_GAP;
  function follower(log, opening) {
    let unread = 0;
    // The box the log stopped at, and how far down that was.
    let stop = null;
    let stayed = 0;
    // How far to scroll for `box` to stand first, clear of the fade there.
    const topOf = (box) => box?.offsetHeight ? log.scrollTop + box.getBoundingClientRect().top -
      log.getBoundingClientRect().top - parseFloat(getComputedStyle(log).paddingTop) : Infinity;
    // Where the reader is: "start" at the opening the log stopped at, "end" at
    // the last line, false anywhere else.
    const stands = () => stop && Math.abs(log.scrollTop - stayed) < 2 ? "start" : atBottom(log) && "end";
    // "start" for one who follows and is yet to pass an opening, "end" for one
    // who went on past it to the end.
    const pinned = () => {
      const at = log.clientHeight === height ? stands() : held;
      return at === "end" && log.scrollTop <= topOf(opening?.()) ? "start" : at;
    };
    const end = () => {
      log.scrollTop = log.scrollHeight;
      seen();
    };
    const down = button("work-new", t("work.new"), end, "down", true);
    down.hidden = true;
    const paint = (bottom) => {
      // A greeting the keyboard leaves no room for is nothing to go down to.
      down.hidden = bottom || !log.querySelector(".work-message, details");
      const words = unread ? t("work.unread", { n: unread }) : "";
      if ((down.dataset.count ?? "") === words) return;
      down.dataset.count = words;
      down.replaceChildren(icon("down"), words);
      down.setAttribute("aria-label", words || t("work.new"));
    };
    let held = "end";
    let height = 0;
    const seen = () => {
      held = stands();
      const bottom = atBottom(log);
      if (bottom) unread = 0;
      paint(bottom);
    };
    // A scroll that arrives with a new size is the browser clamping to it, not
    // the person: the resize below decides.
    log.addEventListener("scroll", () => { if (log.clientHeight === height) seen(); }, { passive: true });
    // The keyboard or a folded bar shrinks the log, and a phone turned on its
    // side breaks its lines anew: a reader at its end or at an opening stays there.
    new ResizeObserver(() => {
      height = log.clientHeight;
      const top = held === "start" ? topOf(stop) : Infinity;
      if (held === "end") log.scrollTop = log.scrollHeight;
      else if (top < Infinity) {
        log.scrollTop = top;
        stayed = log.scrollTop;
      }
      paint(atBottom(log));
    }).observe(log);
    return {
      down,
      end,
      topOf,
      pinned,
      position: () => pinned() === "start" ? null : { top: log.scrollTop, unread },
      restore(saved) {
        log.scrollTop = saved.top;
        unread = saved.unread;
        seen();
      },
      settle(follows, arrived = 0) {
        const box = follows && opening?.(stop);
        stop = null;
        if (follows) {
          const top = topOf(box);
          const stays = top < log.scrollHeight - log.clientHeight && (follows !== "end" || log.scrollTop <= top);
          log.scrollTop = stays ? top : log.scrollHeight;
          if (stays) {
            stop = box;
            stayed = log.scrollTop;
          }
          unread = 0;
        } else unread += arrived;
        seen();
      },
    };
  }

  // A worker's briefing is no title: the task it carries, or what it was
  // asked, is. These are the openings the PC's orchestration writes.
  const BRIEFING = /^(?:This Zo pane reports turn\/start|You are a worker (?:in this window|borrowed by another)|You have \d+ orchestration message)/i;
  function cleanTitle(raw) {
    const title = String(raw ?? "").trim();
    if (!BRIEFING.test(title)) return title;
    const task = /carrying task (.+?)(?:\s*\(t-\d+\)|\. When your work|$)/s.exec(title)?.[1]
      ?? /Now do this:\s*(.+)/s.exec(title)?.[1];
    return task?.trim() ?? "";
  }

  // Resolve only marks built into this page. A PC-supplied name is never a URL.
  // A mark is decoded the first time a pane names it, not every mark at start.
  const marks = new Map([...document.querySelectorAll('meta[name^="mark-"]')].map((tag) => [tag.name.slice(5), tag.content]));
  function markOf(id) {
    const found = marks.get(id);
    if (typeof found !== "string") return found;
    const svg = atob(found.split(",")[1]);
    const data = { url: found, name: /<title>([^<>]+)<\/title>/.exec(svg)?.[1], tint: svg.includes("currentColor") };
    marks.set(id, data);
    return data;
  }
  const agentName = (pane) => markOf(pane.agent?.toLowerCase())?.name || pane.agent;
  function agentMark(agent, fallback = "") {
    const name = String(agent || fallback || "?").replace(/^(?:direct|ide):/, "");
    const mark = node("span", "work-symbol");
    mark.setAttribute("aria-hidden", "true");
    const lookup = (id) => {
      const key = id.toLowerCase();
      return markOf(key) || markOf(key.split(/[- /:]/)[0]);
    };
    const data = lookup(name) || lookup(fallback);
    if (data) {
      const img = node("img", data.tint ? "work-tint" : "");
      img.alt = "";
      img.src = data.url;
      mark.append(img);
    } else {
      const svg = document.createElementNS(SVG, "svg");
      svg.setAttribute("viewBox", "0 0 24 24");
      const text = document.createElementNS(SVG, "text");
      text.setAttribute("x", "12");
      text.setAttribute("y", "18");
      text.setAttribute("text-anchor", "middle");
      text.textContent = [...name].slice(0, 2).join("").toUpperCase();
      svg.append(text);
      mark.append(svg);
    }
    return mark;
  }

  /* One tap, one request. On a control that sends, runs or removes, a second
   * tap on the same spot within a double tap's time, with nothing typed
   * between, is the same finger again: whatever the first tap put there (the
   * next row, a stop where send stood) is left alone. Other taps, and clicks
   * from a keyboard or assistive tech (detail 0), are never held back. */
  const BOUNCE = Object.freeze({ ms: 300, px: 12 });
  let taps = [null, null];
  addEventListener("click", (event) => {
    taps = [taps[1], event.detail ? { at: event.timeStamp, x: event.clientX, y: event.clientY } : null];
  }, true);
  for (const kind of ["input", "keydown"]) addEventListener(kind, () => { taps = [null, null]; }, true);
  function once(run) {
    return (event) => {
      const [before, now] = taps;
      const again = before && now && now.at - before.at < BOUNCE.ms && Math.hypot(now.x - before.x, now.y - before.y) <= BOUNCE.px;
      if (!again) run(event);
    };
  }

  function button(cls, label, run, glyph, iconOnly = false) {
    const item = node("button", cls);
    item.type = "button";
    if (glyph) item.append(icon(glyph));
    if (iconOnly) {
      item.setAttribute("aria-label", label);
      item.title = label;
    } else item.append(label);
    item.addEventListener("click", run);
    return item;
  }

  // A light tap the person feels, in the app only; it never waits.
  function haptic(kind = "selection") {
    if (device) void device("haptic", { kind });
  }

  function sheet(label, ...children) {
    const close = button("work-icon", t("work.close"), () => leave(dialog), "close", true);
    const handle = node("div", "work-sheet-handle");
    handle.setAttribute("aria-hidden", "true");
    const dialog = node("dialog", "work-sheet", handle,
      node("header", "work-line", node("h2", "", label), close), ...children);
    dialog.setAttribute("aria-label", label);
    dialog.addEventListener("cancel", (event) => {
      event.preventDefault();
      leave(dialog);
    });
    // close() itself gives the focus back, at once. Given back again here, a
    // moment later, it was taken from the message a choice had just written in.
    dismiss();
    // A list drawn anew under the sheet has another button in the same place.
    const from = document.activeElement?.dataset.setting;
    dialog.addEventListener("close", () => {
      dialog.remove();
      if (from && document.activeElement === document.body) {
        document.querySelector(`[data-setting="${from}"]`)?.focus({ preventScroll: true });
      }
    });
    document.body.append(dialog);
    dialog.showModal();
    draggable(dialog);
    haptic();
  }

  /* The person closes a sheet (its ×, Escape or a drag): it slides away on
   * the sheet's curve, then goes. A sheet replaced by code still goes at
   * once through dismiss(); with reduced motion nothing slides. */
  function leave(dialog) {
    if (!dialog.isConnected || dialog.classList.contains("work-leaving")) return;
    haptic();
    dialog.classList.add("work-leaving");
    void Promise.all(dialog.getAnimations().map((one) => one.finished)).catch(() => {}).then(() => {
      if (!dialog.isConnected) return;
      dialog.close();
      dialog.remove();
    });
  }

  /* Drag to dismiss: only down, only with the sheet's own list at its top,
   * never from a field or a range being typed in. The sheet follows the
   * finger on the GPU (translate3d), then either settles back or slides out
   * and closes; a reduced-motion setting keeps the gesture, without the slide. */
  function draggable(dialog) {
    let from = null;
    let edited = false;
    let outsidePress = false;
    const outside = event => {
      if (event.target !== dialog) return false;
      const rect = dialog.getBoundingClientRect();
      return event.clientY < rect.top || event.clientY > rect.bottom ||
        event.clientX < rect.left || event.clientX > rect.right;
    };
    // Only a complete tap on the backdrop dismisses an unedited picker.
    // A drag out of a field, or the release of the opening tap, cannot.
    dialog.addEventListener("input", () => { edited = true; }, { once: true });
    dialog.addEventListener("click", event => {
      if (outsidePress && !edited && outside(event)) leave(dialog);
      outsidePress = false;
    });
    const typing = (target) => target.closest?.("input, textarea, select, [contenteditable]");
    const move = (y) => { dialog.style.transform = y > 0 ? `translate3d(0, ${y}px, 0)` : ""; };
    dialog.addEventListener("pointerdown", (event) => {
      outsidePress = event.button === 0 && event.isPrimary && outside(event);
      if (outsidePress || event.button !== 0 || dialog.scrollTop > 0 || typing(event.target)) return;
      from = { x: event.clientX, y: event.clientY, at: event.timeStamp, id: event.pointerId, dragging: false };
    });
    dialog.addEventListener("pointermove", (event) => {
      if (!from || event.pointerId !== from.id) return;
      const dy = event.clientY - from.y;
      if (!from.dragging) {
        // Sideways or upward first, or a list that scrolled meanwhile: not ours.
        if (dialog.scrollTop > 0 || dy < -SHEET.slopPx || Math.abs(event.clientX - from.x) > SHEET.slopPx && Math.abs(event.clientX - from.x) > dy) {
          from = null;
          return;
        }
        if (dy < SHEET.slopPx) return;
        from.dragging = true;
        dialog.classList.add("work-dragging");
        dialog.setPointerCapture?.(event.pointerId);
      }
      move(dy);
    });
    const end = (event) => {
      if (event.type === "pointercancel") outsidePress = false;
      if (!from || event.pointerId !== from.id) return;
      const { dragging, y, at } = from;
      from = null;
      if (!dragging) return;
      dialog.classList.remove("work-dragging");
      const dy = Math.max(0, event.clientY - y);
      const speed = dy / Math.max(1, event.timeStamp - at);
      if (event.type === "pointerup" && (dy > dialog.offsetHeight * SHEET.dismissShare || speed > SHEET.flickPxPerMs)) {
        // A click that ends a drag lands nowhere; the next one does.
        const swallow = (click) => { click.stopPropagation(); click.preventDefault(); };
        addEventListener("click", swallow, { capture: true, once: true });
        setTimeout(() => removeEventListener("click", swallow, true), 0);
        leave(dialog);
      } else move(0);
    };
    dialog.addEventListener("pointerup", end);
    dialog.addEventListener("pointercancel", end);
  }

  function dismiss() {
    const dialog = document.querySelector("dialog.work-sheet[open]");
    dialog?.close();
    // The close event comes later. Drop any number or draft immediately,
    // including when replacing this sheet or withdrawing access.
    dialog?.remove();
  }

  function entry(placeholder, send, rows) {
    const box = node(rows ? "textarea" : "input", "work-entry");
    if (rows) box.rows = rows;
    else box.type = "text";
    box.placeholder = placeholder;
    box.setAttribute("aria-label", placeholder);
    box.autocomplete = "off";
    box.addEventListener("keydown", (event) => {
      // keyCode 229: an IME still composing on WebKits that do not say so.
      if (event.key === "Enter" && !(rows && event.shiftKey) && !event.isComposing && event.keyCode !== 229 && !event.repeat) {
        event.preventDefault();
        send();
      }
    });
    return box;
  }

  // What keeps words from going, against the receiver's own limit when it
  // names one (the phone's assistant does), else the PC's.
  function issue(text, limit = instructBytes, opts) {
    const fault = orderFault(text, limit, opts);
    return fault ? t(`instruct.${fault}`, { n: new TextEncoder().encode(text).length, limit }) : "";
  }

  let board = null;
  let mode = "list";
  let lastPlace = null;
  let filter = "active";
  let source = "";
  let query = "";
  let scrollTop = 0;
  let settingsScroll = 0;
  let settingsNote = "";
  let selected = null;
  let opening = null;
  let flow;
  let stamp = "";
  let timer;
  let reading = false;
  let generation = 0;
  const activity = new Map();
  // Only the current PC page owns disclosure state. A search temporarily
  // opens matches without changing what the person left open in the list.
  const openProjects = new Set();
  const foldedMatches = new Set();
  const projectKey = (pane) => JSON.stringify([sourceOf(pane), pane.name]);
  function clearProjects() {
    openProjects.clear();
    foldedMatches.clear();
  }
  const group = (pane) => t(`group.${pane.group}`);
  const titled = (pane) => cleanTitle(pane.review?.title);
  const label = (pane) => titled(pane) || (pane.task ? [pane.agent, pane.task].join(" · ") : agentName(pane));
  const details = (pane, ...extra) => [
    ...extra, titled(pane) && agentName(pane), flow?.model || pane.review?.model,
    flow && titled(pane) && pane.task, !pane.task && !titled(pane) && pane.id,
  ].filter((part, index, all) => part && all.indexOf(part) === index).join(" · ");
  const updateTime = (pane) => pane.review?.at || pane.sinceMs;
  const identity = (pane) => pane.review?.seat || JSON.stringify([pane.id, pane.task, pane.agent, pane.name]);
  const panes = () => Array.isArray(board?.panes) ? board.panes : [];
  const sourceOf = (p) => p.review?.source || t("work.ide");
  const visiblePanes = () => panes().filter((p) => !source || sourceOf(p) === source);
  const current = () => panes().find((p) => identity(p) === selected);
  const canRead = () => context.supportsWork(board) && board.canReview === true;
  const accessHint = (key) => {
    if (!context.supportsWork(board)) return t("work.updatePcWork");
    return t(typeof board.mobileAccess === "boolean" && key !== "work.statusOnly" ? "work.pcGrant" : key);
  };
  const empty = (s) => node("p", "work-empty", s);

  function clearTimer() {
    clearTimeout(timer);
    timer = null;
    reading = false;
    generation++;
  }

  // One stop button and one grant. Give the bar its button back before
  // removing a conversation, including on disconnect or revocation.
  const stopControl = document.getElementById("phone-cu");
  const stopBar = stopControl.parentElement;
  function leaveDetail() {
    if (flow) stopBar.append(stopControl);
    flow = null;
  }

  function reset() {
    cancelSwipe(true);
    clearTimer();
    dismiss();
    assistant.reset();
    board = null;
    mode = "list";
    selected = null;
    leaveDetail();
    opening = null;
    filter = "active";
    source = "";
    stamp = query = "";
    scrollTop = 0;
    settingsScroll = 0;
    settingsNote = "";
    activity.clear();
    clearProjects();
    root.replaceChildren();
    document.body.classList.remove("work-mode");
    document.getElementById("phone-machine").disabled = true;
    document.getElementById("phone-machine").onclick = null;
  }

  // What a PC out of reach allows is not known now, or not yet at all.
  const away = () => board.pcOffline === true && t(board.now ? "list.offline" : "list.away");

  function permissions() {
    if (away()) return sheet(t("work.permissions"), node("p", "work-sub", away()));
    const permission = (what, allowed) => node("div", "work-line work-permission",
      node("span", "", t(what)), node("strong", allowed ? "work-ready" : "", t(allowed ? "work.on" : "work.off")));
    const directApp = !!(device && board.assistant?.direct);
    sheet(t("work.permissions"),
      node("p", "work-sub", document.getElementById("phone-machine").textContent),
      ...(typeof board.mobileAccess === "boolean" && (board.mobileAccess || !board.canAnswer)
        ? [permission("work.mobileAccess", board.mobileAccess)]
        : [permission("work.history", canRead()), permission("instruct.open", board.canInstruct),
          permission("task.new", board.canStart), permission("work.answer", board.canAnswer),
          ...(directApp ? [] : [permission("work.assistant", board.assistant && !board.assistant.direct)])]),
      ...(device && board.assistant && !board.assistant.direct ? [permission("call.delegate", board.assistant.voice)] : []),
      ...board.mobileAccess ? [] : [node("p", "work-sub", accessHint("work.pcGrant"))], node("p", "work-sub", t("cu.help")),
      node("p", "work-sub", t("list.updated", { time: clock(board.now) })));
  }

  function nav() {
    const tabs = node("nav", "work-nav");
    const items = board?.standalone
      ? (device ? [["assistant", "work.assistant", "assistant"], ["settings", "settings.tab", "settings"]] : [])
      : [
          ["list", "work.title", "work"],
          ["assistant", "work.assistant", "assistant"],
          ...(device ? [["settings", "settings.tab", "settings"]] : []),
        ];
    tabs.dataset.tabs = String(items.length);
    for (const [id, text, glyph] of items) {
      const tab = button("", node("span", "", id === "assistant" ? assistant.displayName() : t(text)), once(() => {
        if (mode !== id) go(id);
        else if (id === "assistant") assistant.backToChat();
      }), glyph);
      tab.dataset.tab = id;
      tabs.append(tab);
    }
    tabs.style.setProperty("--tabs", items.length);
    return tabs;
  }

  // Keep the tab bar mounted. A swipe never creates or starts a second
  // assistant just to draw a preview.
  function mount(screen) {
    if (board.standalone && !device) return root.replaceChildren(screen);
    const existing = root.querySelector(":scope > .work-nav");
    const bar = existing ?? nav();
    if (existing) root.querySelector(":scope > section").replaceWith(screen);
    else root.replaceChildren(screen, bar);
    for (const [i, tab] of [...bar.children].entries()) {
      if (tab.dataset.tab === mode) {
        bar.style.setProperty("--active", i);
        tab.setAttribute("aria-current", "page");
      } else tab.removeAttribute("aria-current");
    }
  }

  function callShortcut() {
    const current = root.querySelector(".work-return");
    if (mode === "assistant" || !assistant.inCall()) current?.remove();
    else if (!current) root.prepend(button("work-return", t("call.active"), () => go("assistant"), "call"));
  }

  function go(next, pane, anchor) {
    if (!board) return;
    if (next === "settings" && !device) return;
    if (board.standalone && next !== "assistant" && next !== "settings") return;
    cancelSwipe();
    clearTimer();
    opening = null;
    dismiss();
    if (mode === "list") scrollTop = root.querySelector(".work-items")?.scrollTop ?? scrollTop;
    if (mode === "settings") {
      settingsScroll = root.querySelector(".work-settings-body")?.scrollTop ?? settingsScroll;
      settingsNote = "";
    }
    if (mode === "assistant" && next !== mode) assistant.hide();
    mode = next;
    // Beside a PC the app hears which tab is in view: its own bar leaves the
    // conversation the room, and it opens where its person was last.
    const at = next === "detail" ? "list" : next;
    if (device && !board.standalone && at !== lastPlace) {
      if (lastPlace) void device("place", { tab: at });
      lastPlace = at;
    }
    document.body.dataset.view = next;
    selected = pane ? identity(pane) : null;
    leaveDetail();
    stamp = "";
    if (next === "detail") {
      showDetail(pane, anchor);
    } else if (next === "assistant") {
      assistant.open(mount);
    } else if (next === "settings") {
      showSettings();
    } else {
      showList();
    }
    callShortcut();
    keyboard();
  }

  // The app's drawer shows one of the places, or starts a task on the PC.
  self.zeroideShow = (tab) => {
    if (!board) return;
    if (tab === "settings" && !device) return;
    if (board.standalone && tab !== "assistant" && tab !== "settings") return;
    if (tab === "new") {
      if (mode !== "list") go("list");
      newTask();
    } else if (mode !== tab && (tab === "assistant" || tab === "list" || tab === "settings")) go(tab);
  };
  self.zeroideResume = () => { assistant.onResume?.(); };
  // The person pressed a notification, and the app has opened what it was set
  // in: [next] is the assistant as a list brings it. Before the first list
  // there is nothing to do, for that one brings it too.
  self.zeroideAlert = (next) => {
    if (!board) return;
    assistant.sync({ ...board, assistant: next });
    if (mode !== "assistant") go("assistant");
    else dismiss();
  };

  // The keyboard is up while the composer's field has focus, or any field has
  // focus and the screen has shrunk: the page folds what it can spare. The
  // app's frame may shrink the page with the keyboard, so the composer does
  // not wait for a shrink, and a button of the composer holds the fold its
  // field opened. Left while the screen is still short, the page unfolds only
  // once it grows back; left by a tap, once the tap has landed: either way a
  // tap that closes the keyboard lands where it was aimed.
  const typing = (target) => target instanceof HTMLTextAreaElement ||
    (target instanceof HTMLInputElement && !["checkbox", "radio", "button"].includes(target.type));
  let width = 0;
  let full = 0;
  let pressed = false;
  let shrunk = false;
  // Android's Back puts the keyboard away and leaves the field its focus.
  let dismissed = false;
  const keyboard = (event) => {
    const height = self.visualViewport?.height ?? innerHeight;
    const was = shrunk && innerWidth === width;
    if (innerWidth !== width || height > full) [width, full] = [innerWidth, height];
    shrunk = shrunk ? height < full - KEYBOARD_BACK_PX : height < full * 0.85;
    dismissed = event?.type !== "focusin" && !shrunk && (was || dismissed);
    const leaving = event?.type === "focusout";
    const field = leaving ? event.relatedTarget : document.activeElement;
    const folded = document.body.classList.contains("kb-open");
    const composer = !dismissed && !!field?.closest?.(".work-editor") && (typing(field) || folded && !!event?.type.startsWith("focus"));
    const open = composer || typing(field) && shrunk;
    if (folded && !open && (leaving && shrunk || pressed)) return;
    document.body.classList.toggle("kb-open", open);
  };
  self.visualViewport?.addEventListener("resize", keyboard);
  addEventListener("resize", keyboard);
  document.addEventListener("focusin", keyboard);
  document.addEventListener("focusout", keyboard);
  // A click is aimed by then, whatever its handler does; a pan cancels, and a
  // press that never clicks (a long press, a tap on plain text) lets go soon after.
  let letGo = 0;
  const release = () => {
    clearTimeout(letGo);
    pressed = false;
    keyboard();
  };
  addEventListener("pointerdown", () => {
    clearTimeout(letGo);
    pressed = true;
  }, true);
  addEventListener("pointerup", () => { letGo = setTimeout(release, 500); }, true);
  for (const end of ["click", "pointercancel"]) addEventListener(end, release, true);
  keyboard();

  /* Guarded horizontal touch swipe between adjacent rendered top-level tabs.
   * Listeners stay passive so vertical scrolling and native edge back gestures
   * never block; committed swipes reuse go() and swallow any post-touchend
   * compatibility click near the gesture endpoints. */
  let swipe = null;
  let ghost = null;
  let ghostTimer = 0;

  function clearGhost() {
    clearTimeout(ghostTimer);
    ghostTimer = 0;
    ghost = null;
  }

  function cancelSwipe(dropGhost = false) {
    if (swipe?.axis) {
      swipe.screen.style.removeProperty("transform");
      swipe.bar.style.removeProperty("--drag");
      root.classList.remove("work-panning");
    }
    swipe = null;
    if (dropGhost) clearGhost();
  }

  function armGhost(startX, startY, endX, endY, at) {
    clearGhost();
    ghost = { startX, startY, endX, endY, at };
    ghostTimer = setTimeout(clearGhost, SWIPE.ghostMs);
  }

  const activeInput = (target) => typing(target) || target instanceof HTMLSelectElement || !!target?.isContentEditable;
  const hasOpenDialog = () => !!document.querySelector(
    "dialog[open], [role='dialog']:not([hidden]), [role='alertdialog']:not([hidden]), [aria-modal='true']:not([hidden])"
  );
  const hasSelection = () => {
    const sel = self.getSelection?.();
    return !!sel && !sel.isCollapsed && sel.toString().length > 0;
  };

  function renderedTabs() {
    if (!board || !document.body.classList.contains("work-mode")) return [];
    if (mode !== "list" && mode !== "assistant" && mode !== "settings") return [];
    const bar = root.querySelector(":scope > .work-nav");
    if (!bar || getComputedStyle(bar).display === "none") return [];
    const list = [...bar.querySelectorAll(":scope > button[data-tab]")].map((tab) => tab.dataset.tab);
    return list.length >= 2 && list.includes(mode) ? list : [];
  }

  function horizontalScroller(target) {
    for (let el = target; el && el !== root; el = el.parentElement) {
      const overflowX = getComputedStyle(el).overflowX;
      if ((overflowX === "auto" || overflowX === "scroll" || overflowX === "overlay") && el.scrollWidth > el.clientWidth + 1) {
        return true;
      }
    }
    return false;
  }

  function scrollAncestors(target) {
    const list = [];
    for (let el = target; el && el !== document.documentElement; el = el.parentElement) {
      if (el.scrollHeight > el.clientHeight + 1) list.push([el, el.scrollTop]);
    }
    return list;
  }

  const scrolledVertically = (ancestors) => ancestors.some(([el, top]) => Math.abs(el.scrollTop - top) > SWIPE.maxScrollDriftPx);
  const swipeBlockedByState = () => document.body.classList.contains("kb-open") || hasOpenDialog() ||
    activeInput(document.activeElement) || hasSelection();

  addEventListener("touchstart", (event) => {
    cancelSwipe(true);
    if (event.touches.length !== 1 || event.changedTouches.length !== 1) return;
    const tabs = renderedTabs();
    if (!tabs.length || swipeBlockedByState()) return;
    if ((self.visualViewport?.scale ?? 1) > 1.05) return;
    const target = event.target instanceof Element ? event.target : event.target?.parentElement;
    if (!target || !root.contains(target) || target.isContentEditable ||
        target.closest(SWIPE_BLOCKED) || horizontalScroller(target)) return;
    const touch = event.changedTouches[0];
    const vw = self.visualViewport?.width ?? innerWidth;
    if (touch.clientX < SWIPE.edgePx || touch.clientX > vw - SWIPE.edgePx) return;
    swipe = {
      id: touch.identifier,
      startX: touch.clientX,
      startY: touch.clientY,
      startAt: performance.now(),
      startMode: mode,
      tabs,
      screen: root.querySelector(":scope > section"),
      bar: root.querySelector(":scope > .work-nav"),
      width: vw,
      axis: null,
      scrollers: scrollAncestors(target),
    };
  }, { passive: true });

  addEventListener("touchmove", (event) => {
    if (!swipe) return;
    if (event.touches.length !== 1 || mode !== swipe.startMode || swipeBlockedByState() ||
        scrolledVertically(swipe.scrollers)) {
      cancelSwipe();
      return;
    }
    const touch = [...event.touches].find((one) => one.identifier === swipe.id);
    if (!touch) {
      cancelSwipe();
      return;
    }
    const dx = touch.clientX - swipe.startX;
    const dy = touch.clientY - swipe.startY;
    const absX = Math.abs(dx);
    const absY = Math.abs(dy);
    const elapsed = performance.now() - swipe.startAt;
    if (elapsed > SWIPE.maxDurationMs || absY > SWIPE.maxVerticalPx) {
      cancelSwipe();
      return;
    }
    if (!swipe.axis) {
      if (elapsed >= SWIPE.longPressMs) {
        cancelSwipe();
        return;
      }
      if (Math.max(absX, absY) < SWIPE.slopPx) return;
      if (absX < absY * SWIPE.lockRatio) return cancelSwipe();
      swipe.axis = "x";
    } else if (absY > SWIPE.slopPx && absX < absY * SWIPE.lockRatio) {
      return cancelSwipe();
    }
    if (still.matches || !swipe.screen) return;
    const adjacent = swipe.tabs[swipe.tabs.indexOf(mode) - Math.sign(dx)];
    const distance = adjacent ? Math.max(-1, Math.min(1, dx / swipe.width)) : 0;
    root.classList.add("work-panning");
    swipe.screen.style.transform = `translate3d(${distance * SWIPE.maxMinPx}px,0,0)`;
    swipe.bar.style.setProperty("--drag", -distance);
  }, { passive: true });

  addEventListener("touchend", (event) => {
    if (!swipe) return;
    const currentSwipe = swipe;
    cancelSwipe();
    if (event.touches.length !== 0 || mode !== currentSwipe.startMode || swipeBlockedByState() ||
        scrolledVertically(currentSwipe.scrollers)) return;
    const touch = [...event.changedTouches].find((one) => one.identifier === currentSwipe.id);
    if (!touch) return;
    const dx = touch.clientX - currentSwipe.startX;
    const dy = touch.clientY - currentSwipe.startY;
    const absX = Math.abs(dx);
    const absY = Math.abs(dy);
    const elapsed = performance.now() - currentSwipe.startAt;
    if (currentSwipe.axis !== "x" && elapsed >= SWIPE.longPressMs) return;
    if (elapsed > SWIPE.maxDurationMs || absY > SWIPE.maxVerticalPx) return;
    const vw = self.visualViewport?.width ?? innerWidth;
    const minDistance = Math.max(SWIPE.minPx, Math.min(SWIPE.maxMinPx, Math.round(vw * SWIPE.minShare)));
    if (absX < minDistance || absX < absY * SWIPE.lockRatio) return;
    const tabs = renderedTabs();
    const index = tabs.indexOf(mode);
    if (index < 0) return;
    const nextTab = tabs[index + (dx < 0 ? 1 : -1)];
    if (!nextTab || nextTab === mode) return;
    go(nextTab);
    if (mode === nextTab) {
      armGhost(currentSwipe.startX, currentSwipe.startY, touch.clientX, touch.clientY, performance.now());
    }
  }, { passive: true });

  addEventListener("touchcancel", () => { cancelSwipe(); }, { passive: true });
  addEventListener("contextmenu", () => { cancelSwipe(); }, { passive: true });
  document.addEventListener("selectionchange", () => { if (swipe && hasSelection()) cancelSwipe(); });
  for (const kind of ["pointerdown", "keydown"]) addEventListener(kind, clearGhost, true);
  addEventListener("click", (event) => {
    if (!ghost) return;
    const pending = ghost;
    clearGhost();
    if (event.detail === 0 || performance.now() - pending.at > SWIPE.ghostMs) return;
    const nearEnd = Math.hypot(event.clientX - pending.endX, event.clientY - pending.endY) <= SWIPE.ghostRadiusPx;
    const nearStart = Math.hypot(event.clientX - pending.startX, event.clientY - pending.startY) <= SWIPE.ghostRadiusPx;
    if (nearEnd || nearStart) {
      taps = [null, null];
      event.preventDefault();
      event.stopPropagation();
    }
  }, true);

  function update(answer, wanted) {
    if (board && context.supportsWork(board) !== context.supportsWork(answer)) reset();
    const first = !board;
    const lost = board && ((board.canReview && !answer.canReview) ||
      (board.canInstruct && !answer.canInstruct) || (board.canStart && !answer.canStart) ||
      (board.canAnswer && !answer.canAnswer));
    board = answer;
    const openRequests = document.querySelector("dialog[open] .work-request-list");
    if (openRequests && (isOffline() || openRequests.dataset.version !== requestVersion())) dismiss();
    if (source && !panes().some((p) => sourceOf(p) === source)) source = "";
    assistant.sync(answer);
    callShortcut();
    if (first) {
      document.body.classList.add("work-mode");
      const machine = document.getElementById("phone-machine");
      machine.disabled = false;
      if (!machine.textContent) machine.textContent = t("work.permissions");
      machine.onclick = permissions;
      const start = device && answer.standalone === true && answer.startInSettings === true
        ? "settings"
        : answer.standalone || device && answer.startInAssistant === true ? "assistant" : "list";
      go(start);
    }
    if (lost) {
      activity.clear();
      clearProjects();
      query = "";
      if (!canRead()) filter = "active";
      if (mode !== "assistant" && mode !== "settings") go("list");
    }
    if (opening && !wanted) wanted = { pane: opening };
    if (wanted) {
      const matches = panes().filter((p) => wanted.task ? p.task === wanted.task : p.id === wanted.pane);
      const found = matches.find((p) => p.id === wanted.pane) ?? matches[0];
      if (found) return go("detail", found);
    }
    if (mode === "list") {
      paintList();
      // A streamed answer need not change the state or time of its pane.
      if (filter === "timeline" && !query.trim()) void readActivity();
    }
    if (mode === "settings") {
      paintSettings();
    }
    if (mode === "detail") {
      const pane = current();
      if (!pane) {
        go("list");
        root.querySelector(".work-items")?.prepend(empty(t("work.changed")));
        return;
      }
      // Only an explicit press can arm this conversation's next turn. An
      // intervening question, changed grant, offline list or exit disarms it.
      const queued = flow.queued;
      if (queued && !canWait(pane, queued)) {
        flow.queued = null;
        if (sameDraft(pane, queued) && ["idle", "done"].includes(pane.group) && keyOf(pane)) {
          void sendOrder(pane.id, queued.seat);
          return;
        }
      }
      updateDetail(pane);
    }
  }

  function showList() {
    const heading = node("div", "work-line work-list-head", node("h2", "work-heading", t("work.title")));
    const search = entry(t("work.search"), () => search.blur());
    search.type = "search";
    search.value = query;
    search.hidden = !query;
    search.addEventListener("input", () => {
      query = search.value;
      foldedMatches.clear();
      paintList();
    });
    heading.append(button("work-icon", t("work.search"), () => {
      search.hidden = !search.hidden;
      if (search.hidden) {
        query = search.value = "";
        paintList();
      } else search.focus();
    }, "search", true));
    const filters = node("div", "work-tabs");
    const list = node("div", "work-items");
    list.tabIndex = 0;
    list.setAttribute("aria-label", t("work.title"));
    const create = button("work-primary", t("task.new"), newTask, "plus");
    heading.append(node("div", "work-actions", create));
    const pending = node("div", "work-pending");
    pending.setAttribute("aria-live", "polite");
    const content = node("section", "work-list", heading, search, filters, pending, list);
    mount(content);
    paintList();
    list.scrollTop = scrollTop;
  }

  async function openNativeSettings(panel = "accounts") {
    if (!device) return;
    const start = generation;
    settingsNote = "";
    paintSettingsNote();
    const { status } = await device(panel);
    if (start === generation && mode === "settings" && status !== 200) {
      settingsNote = panel === "accounts" ? "assistant.accountsFailed" : "memory.openFailed";
      paintSettingsNote();
    }
  }

  function assistantAccessInfo() {
    const info = board?.assistant;
    const providers = Array.isArray(info?.providers) ? info.providers : [];
    const directProviders = providers.filter((p) => String(p.id).startsWith("direct:"));
    const hasIdeProviders = providers.some((p) => String(p.id).startsWith("ide:"));
    const hasAgent = assistant.canAccess();
    if (info?.pairedIde === true && !info?.direct) {
      const sub = directProviders.length
        ? t("settings.assistantAccessPickPhone")
        : t("settings.assistantAccessSignIn");
      return { state: t("settings.pcMode"), tone: "neutral", sub };
    }
    if (info?.direct) {
      const on = hasAgent ? assistant.isAutomated() : info.automation === true;
      const sub = hasAgent ? t("settings.assistantAccessSub")
        : directProviders.length ? t("settings.assistantAccessPick") : t("settings.assistantAccessSignIn");
      return { state: t(on ? "work.on" : "work.off"), tone: on ? "ready" : "neutral", sub };
    }
    if (hasAgent) {
      const on = assistant.isAutomated();
      return { state: t(on ? "work.on" : "work.off"), tone: on ? "ready" : "neutral", sub: t("settings.assistantAccessSub") };
    }
    if (hasIdeProviders) {
      if (directProviders.length) {
        return { state: t("settings.notSelected"), tone: "neutral", sub: t("settings.assistantAccessPickPhone") };
      }
      return { state: t("work.off"), tone: "neutral", sub: t("settings.assistantAccessSignIn") };
    }
    if (providers.length) {
      return { state: t("settings.notSelected"), tone: "neutral", sub: t("settings.assistantAccessPick") };
    }
    return { state: t("work.off"), tone: "neutral", sub: t("settings.assistantAccessSignIn") };
  }

  function openAssistantAccess() {
    if (assistant.canAccess()) {
      assistant.openAccess();
      document.querySelector("dialog.work-sheet[open]")?.addEventListener("close", () => {
        if (mode === "settings") paintSettings();
      }, { once: true });
      return;
    }
    const info = board?.assistant;
    const providers = Array.isArray(info?.providers) ? info.providers : [];
    const directProviders = providers.filter((p) => String(p.id).startsWith("direct:"));
    const hasIdeProviders = providers.some((p) => String(p.id).startsWith("ide:"));
    if (info?.pairedIde === true && !info?.direct) {
      const summary = assistantAccessInfo();
      const osPermPanel = device ? assistant.osPermissionsPanel?.() : null;
      sheet(t("device.settings"),
        node("p", "work-sub", t("settings.phoneState", { state: summary.state })),
        node("p", "work-sub", t("settings.pcModeNote")),
        node("p", "work-sub", summary.sub),
        ...(directProviders.length ? [button("work-primary", t("settings.selectPhoneAccount"), () => {
          dismiss();
          go("assistant");
        }, "assistant")] : []),
        button(directProviders.length ? "work-choice" : "work-primary", t("assistant.accounts"), () => {
          dismiss();
          void openNativeSettings();
        }, "plus"),
        ...(osPermPanel ? [osPermPanel] : []));
      return;
    }
    if (providers.length && (!hasIdeProviders || directProviders.length)) {
      go("assistant");
      return;
    }
    const summary = assistantAccessInfo();
    const osPermPanel = device ? assistant.osPermissionsPanel?.() : null;
    sheet(t("device.settings"),
      node("p", "work-sub", t("settings.phoneState", { state: summary.state })),
      node("p", "work-sub", summary.sub),
      button("work-primary", t("assistant.accounts"), () => {
        dismiss();
        void openNativeSettings();
      }, "plus"),
      ...(osPermPanel ? [osPermPanel] : []));
  }

  function pcConnectionInfo() {
    const rawMachine = document.getElementById("phone-machine")?.textContent?.trim() || "";
    const pcName = rawMachine && rawMachine !== t("work.permissions") ? rawMachine : "";
    if (board.standalone) {
      return {
        key: "connect-pc",
        label: t("settings.connectPc"),
        state: t("settings.notConnected"),
        tone: "neutral",
        sub: t("settings.connectPcSub"),
        run: () => { void device("home"); },
      };
    }
    if (board.pcOffline === true || isOffline()) {
      return {
        key: "pc-permissions",
        label: t("work.permissions"),
        state: t("settings.offline"),
        tone: "halt",
        sub: [pcName, t("settings.pcOfflineSub")].filter(Boolean).join(" · "),
        run: permissions,
      };
    }
    if (!context.supportsWork(board)) {
      return {
        key: "pc-permissions",
        label: t("work.permissions"),
        state: t("settings.updateNeeded"),
        tone: "warn",
        sub: [pcName, t("work.updatePcWork")].filter(Boolean).join(" · "),
        run: permissions,
      };
    }
    const grant = typeof board.mobileAccess === "boolean"
      ? `${t("work.mobileAccess")}: ${t(board.mobileAccess ? "work.on" : "work.off")}`
      : (canRead() || board.canInstruct || board.canStart || board.canAnswer ? t("work.on") : t("work.statusOnly"));
    return {
      key: "pc-permissions",
      label: t("work.permissions"),
      state: t("settings.connected"),
      tone: "ready",
      sub: [pcName, grant].filter(Boolean).join(" · "),
      run: permissions,
    };
  }

  function settingRow({ key, glyph, label, state, tone, sub, run }) {
    const top = node("span", "work-setting-top", node("span", "work-setting-label", label));
    if (state) {
      const badge = node("span", "work-setting-state", state);
      if (tone) badge.dataset.tone = tone;
      top.append(badge);
    }
    const body = node("span", "work-body", top, ...(sub ? [node("span", "work-sub", sub)] : []));
    const row = button("work-setting", body, run, glyph);
    row.dataset.setting = key;
    row.append(icon("next"));
    return row;
  }

  function settingSection(titleKey, ...rows) {
    return node("section", "work-settings-section",
      node("h3", "work-group", t(titleKey)),
      node("div", "work-settings-group", ...rows));
  }

  function paintSettingsNote() {
    const note = root.querySelector(".work-settings-note");
    if (!note) return;
    note.textContent = settingsNote ? t(settingsNote) : "";
    note.hidden = !settingsNote;
  }

  function showSettings() {
    const header = node("header", "work-line work-settings-head", node("h2", "work-heading", t("settings.tab")));
    const body = node("div", "work-settings-body");
    body.tabIndex = 0;
    body.setAttribute("aria-label", t("settings.tab"));
    const note = node("p", "work-sub work-settings-note");
    note.setAttribute("role", "status");
    note.hidden = true;
    const screen = node("section", "work-settings", header, body, note);
    mount(screen);
    paintSettings();
    body.scrollTop = settingsScroll;
  }

  function paintSettings() {
    const body = root.querySelector(".work-settings-body");
    if (!body || !board) return;
    const directProviders = (board.assistant?.providers ?? []).filter((p) => String(p.id).startsWith("direct:"));
    const accessInfo = assistantAccessInfo();
    const pcInfo = pcConnectionInfo();
    const mark = JSON.stringify([
      !!board.standalone,
      directProviders.map((p) => [p.id, p.name]),
      accessInfo,
      { key: pcInfo.key, label: pcInfo.label, state: pcInfo.state, tone: pcInfo.tone, sub: pcInfo.sub },
    ]);
    paintSettingsNote();
    if (stamp === mark) return;
    stamp = mark;
    const focused = document.activeElement?.closest?.(".work-setting")?.dataset?.setting;
    const y = body.scrollTop;
    const accountsRow = settingRow({
      key: "accounts",
      glyph: "assistant",
      label: t("settings.accounts"),
      state: t(directProviders.length ? "settings.connected" : "settings.notSignedIn"),
      tone: directProviders.length ? "ready" : "neutral",
      sub: directProviders.length ? directProviders.map((p) => p.name).join(" · ") : t("settings.accountsNone"),
      run: () => void openNativeSettings(),
    });
    const personality = settingRow({
      key: "personalization",
      glyph: "assistant",
      label: t("memory.title"),
      sub: t("memory.sub"),
      run: () => void openNativeSettings("personalization"),
    });
    const accessRow = settingRow({
      key: "assistant-access",
      glyph: "settings",
      label: t("device.settings"),
      state: accessInfo.state,
      tone: accessInfo.tone,
      sub: accessInfo.sub,
      run: openAssistantAccess,
    });
    const hubRow = settingRow({
      key: "connections-hub",
      glyph: "hub",
      label: t("hub.title"),
      sub: t("hub.sub"),
      run: () => assistant.openConnectionsHub?.("mcp"),
    });
    const pcRow = settingRow({
      key: pcInfo.key,
      glyph: "work",
      label: pcInfo.label,
      state: pcInfo.state,
      tone: pcInfo.tone,
      sub: pcInfo.sub,
      run: pcInfo.run,
    });
    body.replaceChildren(
      settingSection("settings.sectionAi", accountsRow),
      settingSection("settings.sectionAssistant", personality, accessRow, hubRow),
      settingSection("settings.sectionPc", pcRow),
    );
    body.scrollTop = y;
    if (focused) body.querySelector(`.work-setting[data-setting="${focused}"]`)?.focus({ preventScroll: true });
  }

  function newTask() {
    if (!board.canStart) {
      return sheet(t("task.new"), node("p", "work-sub",
        away() || (board.canStart == null ? t("task.update") : accessHint("task.grant"))));
    }
    self.phoneTask({ ...context, node, icon, agentMark, button, entry, issue, sheet, dismiss,
      opened(pane) {
        filter = "active";
        source = query = "";
        go("list");
        opening = pane;
        const note = button("work-info", t("task.started"), () => { opening = null; note.remove(); }, "close");
        root.querySelector(".work-items").before(note);
        void context.refresh();
      },
    });
  }

  function stateMark(pane) {
    const status = node("span", "work-state", group(pane));
    status.dataset.state = pane.group;
    return status;
  }

  function workRow(pane) {
    const open = button("work-card", "", () => go("detail", pane));
    const time = node("time", "", ago(updateTime(pane), board.now));
    const heading = node("span", "work-line", node("strong", "", label(pane)), time);
    const body = node("span", "work-body", heading);
    const recent = pane.waiting ? t(`wait.${pane.waiting}`) : pane.review?.latest;
    if (recent) body.append(node("span", "work-summary", recent));
    const info = details(pane, pane.review?.source);
    body.append(node("span", "work-meta", stateMark(pane), info));
    open.append(agentMark(pane.agent), body);
    return open;
  }

  function projectRow(key, rows, searching) {
    const panel = node("div", "work-project-rows");
    const attention = rows.filter((row) => row.group === "attention").length;
    const control = button("work-folder", "", () => {
      const state = searching ? foldedMatches : openProjects;
      if (state.has(key)) state.delete(key);
      else state.add(key);
      draw();
    });
    control.replaceChildren(icon("next"), icon("folder"), node("strong", "", rows[0].name),
      node("span", "work-count", String(rows.length)));
    if (attention) {
      const waiting = stateMark({ group: "attention" });
      waiting.append(" ", String(attention));
      control.append(waiting);
    } else if (rows.some((row) => row.group === "working")) {
      control.append(stateMark({ group: "working" }));
    }
    control.dataset.project = key;
    function draw() {
      const open = searching ? !foldedMatches.has(key) : openProjects.has(key);
      control.setAttribute("aria-expanded", String(open));
      panel.hidden = !open;
      panel.replaceChildren(...(open ? rows.map(workRow) : []));
    }
    draw();
    return node("section", "work-project", node("h3", "", control), panel);
  }

  function paneList(rows, searching) {
    const projects = new Map();
    for (const pane of rows) {
      const key = projectKey(pane);
      if (!projects.has(key)) projects.set(key, []);
      projects.get(key).push(pane);
    }
    return [...projects].map(([key, group]) => projectRow(key, group, searching));
  }

  // Waiting requests stay reachable even in a closed project or a filtered list.
  const waitingPanes = () => panes().filter((p) => drafts.has(p.id));
  const botCards = () => board?.mobileAccess && board.canAnswer && Array.isArray(board.pendingApprovals)
    ? board.pendingApprovals : [];
  const requestVersion = () => JSON.stringify([
    waitingPanes().map((p) => [identity(p), drafts.get(p.id).questionId]), botCards(),
  ]);

  function showRequests() {
    if (!board || isOffline()) return;
    const work = waitingPanes();
    const approvals = botCards();
    if (work.length === 1 && !approvals.length) return go("detail", work[0]);
    if (!work.length && !approvals.length) return;
    const list = node("div", "work-request-list");
    list.dataset.version = requestVersion();
    for (const pane of work) {
      const summary = [agentName(pane), pane.name, t(pane.waiting === "permission" ? "wait.permission" : "wait.question")];
      const open = button("work-choice", "", () => {
        if (list.isConnected && !isOffline() && requestVersion() === list.dataset.version) go("detail", pane);
      });
      open.append(node("span", "work-body", node("strong", "", summary.filter(Boolean).join(" · ")),
        node("span", "work-summary", label(pane))), icon("next"));
      list.append(open);
    }
    for (const approval of approvals) {
      const action = node("div", "work-line work-ask-actions");
      const note = node("p", "work-sub");
      note.setAttribute("role", "status");
      let busy = false;
      async function resolve(decision) {
        if (busy || !list.isConnected || isOffline() || list.dataset.version !== requestVersion()) return;
        busy = true;
        action.inert = true;
        note.textContent = t("answer.sending");
        const { status, value } = await request("/api/bots/approvals/resolve", { approvalId: approval.id, decision });
        if (!list.isConnected) return;
        if (status === 200) dismiss();
        else {
          note.textContent = value?.error === "real-device-in-use" ? t("answer.busy")
            : status === 409 || status === 404 ? t("answer.changed") : t("answer.retry");
          busy = action.inert = false;
        }
        void context.refresh();
      }
      action.append(button("work-choice", t("answer.deny"), once(() => resolve("reject_once"))),
        button("work-primary", t("answer.once"), once(() => resolve("allow_once"))));
      list.append(node("article", "work-message work-ask", node("div", "work-sub", t("answer.bot")),
        node("strong", "", approval.tool), node("p", "", approval.summary), action, note));
    }
    sheet(t("answer.pending"), list);
  }

  function paintList() {
    const rows = visiblePanes();
    const existing = new Set(panes().map(projectKey));
    for (const expanded of [openProjects, foldedMatches]) {
      for (const key of expanded) if (!existing.has(key)) expanded.delete(key);
    }
    const live = new Set(rows.map(identity));
    for (const key of activity.keys()) if (!live.has(key)) activity.delete(key);
    const sources = [...new Set(panes().map(sourceOf))];
    const mark = JSON.stringify([filter, query, rows, sources, requestVersion(), board.canReview, board.canInstruct,
      Math.floor(board.now / MINUTE), isOffline()], (key, value) => key === "instructKey" ? !!value : value);
    if (stamp === mark) return;
    stamp = mark;
    const scroll = root.querySelector(".work-items");
    const controls = root.querySelector(".work-tabs");
    const pending = root.querySelector(".work-pending");
    const total = waitingPanes().length + botCards().length;
    pending.hidden = !total;
    if (total) {
      const open = button("work-request-open", t("answer.pending") + " · " + total, showRequests);
      open.append(icon("next"));
      open.disabled = isOffline();
      open.dataset.setting = "requests";
      pending.replaceChildren(open);
    } else pending.replaceChildren();
    const count = rows.filter((p) => p.group === "done").length;
    const filters = [["active", t("work.active"), rows.length - count], ["done", t("group.done"), count]];
    if (canRead()) filters.push(["timeline", t("work.timeline")]);
    const buttons = filters.map(([id, text, size]) => {
      const tab = button("", text, () => {
        if (filter === id) return;
        filter = id;
        scroll.scrollTop = 0;
        clearTimer();
        paintList();
      });
      if (size != null) tab.append(node("span", "", String(size)));
      tab.setAttribute("aria-pressed", String(id === filter));
      return tab;
    });
    if (sources.length > 1) {
      const select = node("select", "work-source");
      select.setAttribute("aria-label", t("work.source"));
      select.append(new Option(t("work.source"), ""), ...sources.map((name) => new Option(name, name)));
      select.value = source;
      select.addEventListener("change", () => {
        source = select.value;
        clearTimer();
        scroll.scrollTop = 0;
        paintList();
      });
      buttons.push(select);
    }
    controls.replaceChildren(...buttons);
    root.querySelector(".work-actions .work-primary").disabled = isOffline();
    const q = query.trim().toLocaleLowerCase();
    const sorted = [...rows].sort((a, b) => Number(b.group === "attention") - Number(a.group === "attention")
      || updateTime(b) - updateTime(a));
    if (filter === "timeline" && !q) {
      paintTimeline();
      void readActivity();
      return;
    }
    const visible = sorted.filter((p) => q
      ? [label(p), p.agent, p.id, p.name, p.task, p.review?.model, p.review?.latest].join(" ").toLocaleLowerCase().includes(q)
      : (filter === "done") === (p.group === "done"));
    const focus = document.activeElement?.dataset.project;
    // Nothing known of a PC out of reach is neither no work nor no access.
    const unknown = board.pcOffline === true && !panes().length;
    const content = visible.length ? paneList(visible, !!q)
      : [empty(t(unknown ? "list.away" : q ? "work.noMatch" : "list.empty"))];
    if (!canRead() && !unknown) content.unshift(button("work-info", accessHint("work.statusOnly"), permissions, "settings"));
    scroll.replaceChildren(...content);
    if (focus) [...scroll.querySelectorAll(".work-folder")].find((row) =>
      row.dataset.project === focus)?.focus({ preventScroll: true });
  }

  function paintTimeline() {
    const items = [];
    for (const pane of visiblePanes()) {
      const recent = activity.get(identity(pane));
      const events = recent && [...recent.rows, ...recent.live];
      if (events?.length) {
        for (const event of events) items.push({ pane, event });
      } else {
        items.push({ pane, event: { text: pane.review?.latest || label(pane), at: updateTime(pane) } });
      }
    }
    items.sort((a, b) => (b.event.at || 0) - (a.event.at || 0));
    const list = root.querySelector(".work-items");
    const height = list.scrollHeight;
    const y = list.scrollTop;
    list.replaceChildren(...items.map(({ pane, event }) => {
      const line = button("work-activity", "", () => go("detail", pane, event));
      line.append(agentMark(pane.agent), node("time", "", event.at ? clock(event.at) : "—"),
        node("span", "work-body", node("span", "work-sub", [sourceOf(pane), agentName(pane), label(pane)].join(" · ")),
          node("span", "work-summary", event.tool || event.text || group(pane))), icon("next"));
      return line;
    }));
    if (!items.length) list.append(empty(t("list.empty")));
    if (y > FOLLOW_GAP) list.scrollTop = y + list.scrollHeight - height;
  }

  // A visible timeline follows active sessions from their own cursors.
  // At most ACTIVITY_READS wait at once, a read an earlier pass left
  // unanswered included: the app's bridge refuses every request past eight
  // in flight, a stop included, so most of it stays free.
  const ACTIVITY_READS = 3;
  let activityOpen = 0;
  function preview({ at, role, text = "", tool }) {
    return { at, role, text: [...text].slice(0, PREVIEW_CHARS).join(""), tool };
  }

  async function readActivity() {
    if (reading || isOffline() || document.hidden || !canRead()) return;
    const start = generation;
    reading = true;
    let changed = false;
    let stopped = false;
    const queue = visiblePanes();
    const reader = async () => {
      for (let pane; !stopped && activityOpen < ACTIVITY_READS && (pane = queue.shift());) {
        const key = identity(pane);
        const previous = activity.get(key);
        if (!pane.review || (previous && pane.group !== "working" && previous.group === pane.group &&
            previous.at === updateTime(pane) && !previous.more)) continue;
        activityOpen++;
        const page = await historyPage(pane, previous ? { after: previous.next } : {}).finally(() => activityOpen--);
        if (generation !== start || query.trim() || !panes().some((p) => identity(p) === key)) {
          stopped = true;
          return;
        }
        if (!page) continue;
        const rows = previous && page.next >= previous.next ? previous.rows : [];
        const live = page.live.slice(-RECENT_PER_PANE).map(preview);
        const next = {
          group: pane.group, at: updateTime(pane), next: page.next, more: page.more, live,
          rows: [...rows, ...page.events.slice(-RECENT_PER_PANE).map(preview)].slice(-RECENT_PER_PANE),
        };
        activity.set(key, next);
        changed ||= !previous || page.events.length || previous.next !== page.next ||
          JSON.stringify(previous.live) !== JSON.stringify(live);
      }
    };
    await Promise.all(Array.from({ length: ACTIVITY_READS }, reader));
    if (generation === start) {
      reading = false;
      if (changed && !query.trim()) paintTimeline();
    }
  }

  async function historyPage(pane, cursor = {}) {
    const { status, value } = await request("/api/panes/history", { pane: pane.id, seat: pane.review.seat, ...cursor });
    if (status === 403 || (status === 409 && value?.error === "pane-changed")) {
      if (board && panes().some((p) => identity(p) === identity(pane))) {
        activity.delete(identity(pane));
        clearTimer();
        context.invalidate(pane, status === 403);
      }
      return null;
    }
    if (status !== 200 || value?.seat !== pane.review.seat) return null;
    return value.page;
  }

  function showDetail(pane, anchor) {
    const back = button("work-back", t("work.title"), () => go("list"), "back", true);
    const tabs = node("div", "work-tabs");
    const paneTabs = ["all", "changes", "tools"];
    for (const tab of paneTabs) {
      const choice = button("", t(`work.${tab}`), () => {
        if (flow.tab === tab) return;
        flow.positions[flow.tab] = flow.log.scrollTop;
        flow.tab = tab;
        drawLog();
        flow.log.scrollTop = flow.positions[tab] ?? (tab === "all" ? flow.log.scrollHeight : 0);
        // No scroll event follows a tab that does not scroll: the way down
        // is put right here.
        flow.follow.settle(flow.follow.pinned());
      });
      choice.dataset.tab = tab;
      tabs.append(choice);
    }
    const log = node("div", "work-log");
    log.tabIndex = 0;
    log.setAttribute("aria-label", t("work.history"));
    // Keep the prompt out of the folded header. The agent opens the task
    // title, metadata and related conversations on demand.
    const heading = button("work-title", "", () => {
      const open = heading.getAttribute("aria-expanded") !== "true";
      heading.setAttribute("aria-expanded", String(open));
      screen.dataset.expanded = String(open);
    });
    heading.setAttribute("aria-expanded", "false");
    const caption = node("span", "work-name");
    const title = node("span", "work-task-title");
    heading.replaceChildren(caption, title, icon("down"));
    flow = {
      log, follow: follower(log), tabs, tab: "all", positions: {}, anchor, rows: [], live: [], controls: node("div", "work-controls"),
      heading, caption, title, meta: node("div", "work-meta"), nodes: new Map(),
      start: 0, base: 0, next: null, more: false, folded: false, skipped: false, waiting: !!pane.review, opened: {}, drawn: "",
      failed: false, composer: null, links: node("div", "work-links"),
    };
    tabs.hidden = !pane.review;
    const screen = node("section", "work-detail",
      node("header", "work-line work-head", back,
        node("div", "work-headline", node("h2", "work-subheading", heading), flow.meta), stopControl,
        button("work-icon", t("work.permissions"), permissions, "settings", true)),
      flow.links, tabs, node("div", "work-log-wrap", log, flow.follow.down), flow.controls);
    screen.dataset.expanded = "false";
    root.replaceChildren(screen);
    updateDetail(pane);
    drawLog();
    back.focus({ preventScroll: true });
  }

  const hasReply = rows => rows.some(row => row.role === "assistant" && row.text);

  function updateDetail(pane) {
    const detail = flow;
    const links = panes().filter((p) => p.id === pane.review?.parent || p.review?.parent === pane.id);
    const draft = drafts.get(pane.id);
    const order = orders.get(pane.id);
    const notice = board.mobileAccess === false && !board.canAnswer && !pane.review?.readOnly ? "work.pcGrant"
      : !pane.waiting ? "work.readOnly" : !board.canAnswer ? "answer.readOnly"
      : context.answered.has(pane.id) ? "answer.sent" : "work.onPc";
    const writing = pane.group === "working" && hasReply(detail.live);
    const mark = JSON.stringify([pane.group, writing, pane.waiting, draft?.questionId, notice, draft?.error,
      draft?.submitting, label(pane), detail.model || pane.review?.model, links.map((p) => [p.id, label(p)]), order?.seat, board.canInstruct]);
    if (stamp !== mark) {
      stamp = mark;
      detail.caption.textContent = agentName(pane);
      detail.title.textContent = label(pane);
      detail.heading.setAttribute("aria-label", [t("work.title"), label(pane)].join(" · "));
      const status = stateMark(pane);
      if (writing) status.textContent = t("assistant.writing");
      detail.meta.replaceChildren(agentMark(pane.agent), status, node("span", "", details(pane, sourceOf(pane), pane.name)));
      if (detail.group && detail.group !== pane.group) drawLog();
      detail.group = pane.group;
      detail.links.replaceChildren(...links.map((p) =>
        button("work-link", t(p.id === pane.review?.parent ? "work.parent" : "work.child") + " · " + label(p),
          () => go("detail", p), "next")));
      if (draft) {
        const existing = detail.controls.querySelector(".phone-answer");
        if (existing?.dataset.questionId !== draft.questionId) detail.controls.scrollTop = 0;
        detail.controls.replaceChildren(questionCard(pane));
        detail.composer = null;
      } else if (!order || pane.waiting) {
        const note = node("p", "work-sub", t(notice));
        note.setAttribute("role", "status");
        detail.controls.replaceChildren(note);
        detail.composer = null;
      } else if (!detail.composer || detail.order !== order) {
        detail.order = order;
        detail.composer = composer(pane, order);
      }
    }
    if (detail.composer) detail.composer(pane);
    detail.controls.inert = isOffline();
    if (!reading && !timer && !isOffline() && pane.review) void readLog();
  }

  function draftHelp(reason) {
    if (!reason) return t("work.draftHelp");
    const key = `work.blocked.${reason}`;
    const words = t(key);
    return words === key ? t("work.draftHelp") : words;
  }

  function sameDraft(pane, draft) {
    return draft === orders.get(pane.id) && pane.instructSeat === draft.seat && pane.review?.seat &&
      draft.target === "follow" && !draft.sending && !draft.retry && !draft.note &&
      !issue(draft.text.trim()) && !pane.waiting && !pane.review.readOnly && !document.hidden && !isOffline();
  }

  function canWait(pane, draft) {
    const blocked = pane.review?.instructBlocked;
    return pane.group === "working" && !keyOf(pane) && (!blocked || blocked === "pane-busy") &&
      sameDraft(pane, draft);
  }

  function composer(pane, draft) {
    const destination = node("select", "work-target");
    destination.setAttribute("aria-label", t("instruct.target"));
    const box = entry(t("work.continue"), deliver);
    box.enterKeyHint = "send";
    const send = button("work-send", t("instruct.send"), deliver, "up", true);
    const help = node("span", "work-sub");
    const note = node("p", "work-sub");
    note.setAttribute("role", "status");
    note.setAttribute("aria-live", "polite");
    const canRefresh = typeof context.refresh === "function";
    let checking = false;
    let wasPending = false;
    let becameReady = false;
    const check = button("work-link", t("work.draftCheck"), recheck);
    check.hidden = true;
    const later = button("work-suggestion", t("work.queue"), () => {
      const active = current();
      if (!active || !later.isConnected || !draft.text.trim() || !canWait(active, draft)) return;
      flow.queued = flow.queued === draft ? null : draft;
      paint(active);
    });
    const actions = node("div", "work-line", check, later);
    const editor = node("div", "work-editor", box, send);
    const suggestions = node("div", "work-suggestions");
    for (const key of ["work.test", "work.summarize"]) {
      suggestions.append(button("work-suggestion", t(key), () => {
        box.value = t(key);
        sync();
        box.focus();
      }));
    }
    flow.controls.replaceChildren(node("div", "work-compose",
      node("div", "work-line work-target-row", destination, help), editor, note, actions, suggestions));

    function deliver() {
      if (draft.sending || send.disabled || isOffline()) return;
      void sendOrder(pane.id, draft.seat);
    }

    async function recheck() {
      if (checking || !canRefresh || isOffline() || draft.sending) return;
      checking = true;
      paint(current());
      try {
        await context.refresh();
      } finally {
        checking = false;
        const active = current();
        paint(active);
        if (becameReady && active && draft === orders.get(active.id) &&
            (document.activeElement === check || document.activeElement === document.body)) {
          box.focus({ preventScroll: true });
        }
      }
    }

    function sync() {
      flow.queued = null;
      draft.text = box.value;
      draft.target = destination.value;
      draft.note = "";
      becameReady = false;
      paint(current());
    }

    function paint(active) {
      if (!active || draft !== orders.get(active.id)) return;
      const ready = !!keyOf(active);
      const pending = !ready && !!active.review;
      const devices = cuTargets(board);
      const mark = JSON.stringify([active.review?.seat, active.review?.steer, devices]);
      if (destination.dataset.options !== mark) {
        destination.dataset.options = mark;
        const opts = active.review ? [new Option(`${agentName(active)} · ${t("work.thread")}`, "follow")] : [];
        if (!active.review?.steer) {
          opts.push(new Option(t("instruct.pc"), "pc"));
          for (const target of devices) opts.push(new Option(target.label, target.id));
        }
        destination.replaceChildren(new Option(t("instruct.pick"), ""), ...opts);
        // A readable session answers its own conversation unless the person
        // chose a place still offered. A device that left asks again.
        if (active.review && draft.note !== "gone" && !opts.some((one) => one.value === draft.target)) draft.target = "follow";
      }
      destination.value = draft.target;
      destination.disabled = draft.sending;
      if (box.value !== draft.text) box.value = draft.text;
      box.readOnly = draft.sending;
      const error = issue(draft.text.trim());
      if (pending) {
        wasPending = true;
        becameReady = false;
      } else if (ready && wasPending) {
        wasPending = false;
        becameReady = true;
      }
      if (draft.sending || draft.note || error) becameReady = false;
      suggestions.hidden = !!draft.text || draft.target !== "follow" || !!draft.note;
      const state = active.review?.steer ? "work.steer" : "work.ready";
      const queued = flow.queued === draft;
      later.hidden = !canWait(active, draft);
      later.disabled = !draft.text.trim();
      later.textContent = t(queued ? "work.unqueue" : "work.queue");
      help.textContent = t(ready ? state : queued ? "work.queued" : !later.hidden ? "group.working" : "work.draft");
      send.disabled = draft.sending || !draft.target || !draft.text.trim() || !!error || !ready || isOffline();
      check.hidden = !pending || !canRefresh;
      actions.hidden = check.hidden && later.hidden;
      check.disabled = checking || draft.sending || isOffline();
      check.setAttribute("aria-busy", String(checking));
      const message = error || (draft.note ? t(`instruct.${draft.note}`, { time: clock(draft.at) })
        : queued ? t("work.queueHint")
        : pending ? draftHelp(active.review.instructBlocked || (active.group === "working" ? "pane-busy" : ""))
        : becameReady ? t("work.draftReady")
        : ready && draft.target && draft.target !== "follow" ? t("instruct.targetHelp") : "");
      if (note.textContent !== message) note.textContent = message;
      note.hidden = !message;
      note.dataset.error = String(!!error || !!draft.note && draft.note !== "accepted");
    }
    box.addEventListener("input", sync);
    destination.addEventListener("change", sync);
    return paint;
  }

  // Both chats keep the person's text literal. Only replies go through prose().
  function userMessage(text) {
    const message = node("article", "work-message", node("p", "", text));
    message.setAttribute("aria-label", t("work.me"));
    return message;
  }

  // A single, persistent bubble for both chats. Screen readers hear the
  // phase once, never the individual beats or each history refresh.
  function waitingBubble() {
    const bubble = node("span", "work-progress", node("i"), node("i"), node("i"));
    bubble.setAttribute("role", "status");
    bubble.setAttribute("aria-label", t("assistant.preparing"));
    return bubble;
  }

  function replyHead(name) {
    return node("div", "work-sub", node("span", "work-bot-name", name));
  }

  function record(row, live = false) {
    const time = row.at ? clock(row.at) : "";
    if (row.role === "user") {
      const message = userMessage(String(row.text ?? ""));
      message.dataset.role = row.role;
      if (time) message.prepend(node("div", "work-sub", [t("work.me"), time].join(" · ")));
      return message;
    }
    if (!row.role.startsWith("tool")) {
      const title = replyHead(agentName(current()));
      title.append(node("time", "", time));
      const body = node("div", "work-prose");
      const message = node("article", "work-message", title, body);
      message.dataset.role = row.role;
      if (!live) prose(body, row.text);
      return message;
    }
    const head = node("summary", "", icon("terminal"),
      node("span", "", toolName(row)), time, icon("down"));
    const block = node("details", "work-tool", head);
    if (row.failed) head.classList.add("work-failure");
    if (row.text) block.append(node("pre", "", row.text));
    if (row.edits?.length) block.append(...row.edits.map(change));
    return block;
  }

  const toolName = (row) => row.tool || t(row.role === "tool" ? "work.tools" : "work.result");

  function change(edit) {
    const card = node("details", "work-file", node("summary", "", icon("edit"), node("span", "", edit.file), icon("down")));
    card.open = true;
    const body = node("div", "work-diff-lines");
    for (const line of edit.lines) {
      const prefix = line.kind === "del" ? "−" : line.kind === "add" ? "+" : " ";
      const row = node("div", "work-diff", node("span", "", String(line.new ?? line.old ?? "")),
        node("code", "", prefix + " " + line.text));
      row.dataset.kind = line.kind;
      body.append(row);
    }
    card.append(body);
    if (edit.omitted) card.append(node("p", "work-sub", t("work.omitted", { n: edit.omitted })));
    return card;
  }

  function drawLog() {
    const { log, tab, anchor } = flow;
    // A redraw leaves each disclosure of a tab as the person left it. A row
    // keeps its key when earlier rows arrive in front of it.
    if (flow.drawn) {
      flow.opened[flow.drawn] = new Map([...log.querySelectorAll("details[data-key]")].map((one) => [one.dataset.key, one.open]));
    }
    // Only rows of the same tab and session are drawn again in place; a row
    // drawn before stays the same node, a reply still arriving is patched.
    const was = flow.drawn === tab ? flow.nodes : new Map();
    flow.drawn = tab;
    const kept = flow.opened[tab] ?? new Map();
    const next = new Map();
    const keep = (one, key) => {
      one.dataset.key = key;
      if (kept.has(key)) one.open = kept.get(key);
      return one;
    };
    const items = [];
    const extra = (key, sig, build) => items.push(keyed(was, next, key, sig, build));
    if (flow.folded) extra("older", "", () => button("work-link", t("work.older"), () => readLog(true), "clock"));
    if (flow.skipped) extra("skipped", "", () => node("p", "work-sub", t("work.skipped")));
    const settled = flow.rows.length;
    const rows = [];
    let target;
    for (const [i, row] of [...flow.rows, ...flow.live].entries()) {
      const live = i >= settled;
      // A reply keeps its place as it moves from the live tail into history.
      const key = live && row.role !== "assistant" ? `live:${i - settled}` : String(flow.base + i);
      if (tab === "changes") {
        if (row.edits) {
          items.push(...row.edits.map((edit, j) => keyed(was, next, `${key}:${j}`, live ? JSON.stringify(edit) : "",
            () => keep(change(edit), `${key}:${j}`))));
        }
        continue;
      }
      const tool = row.role.startsWith("tool");
      if (tab === "tools" && !tool) continue;
      let item;
      if (row.role === "assistant" && (live || was.get(key)?.sig === "stream")) {
        item = keyed(was, next, key, "stream", () => record(row, true));
        if (!live) {
          next.get(key).sig = "";
          item.querySelector("time").textContent = row.at ? clock(row.at) : "";
        }
        smooth(item.lastElementChild, row.text, live && current()?.group === "working", flow.follow);
      } else {
        item = keyed(was, next, key, live ? JSON.stringify(row) : "", () => {
          const one = record(row);
          if (one.tagName === "DETAILS") {
            one.open = tab === "tools";
            keep(one, key);
            [...one.querySelectorAll("details")].forEach((card, j) => keep(card, `${key}:${j}`));
          }
          return one;
        });
      }
      if (anchor && anchor.role === row.role && anchor.at === row.at && anchor.tool === row.tool &&
          anchor.text === preview(row).text) {
        target = item;
        item.classList.add("work-match");
        if (item.tagName === "DETAILS") item.open = true;
      }
      rows.push({ row, key, item, tool });
    }
    // Two or more tools in a row fold into one line that opens to each of
    // them; one with a failure opens by itself.
    for (let i = 0; i < rows.length;) {
      let end = i;
      while (tab === "all" && end < rows.length && rows[end].tool) end++;
      if (end - i < 2) {
        items.push(rows[i++].item);
        continue;
      }
      const run = rows.slice(i, end);
      const key = `g:${run[0].key}`;
      const failed = run.some((one) => one.row.failed);
      const group = keyed(was, next, key, "", () => {
        const one = keep(node("details", "work-tool-group", node("summary")), key);
        if (!kept.has(key)) one.open = failed;
        one.dataset.failed = String(failed);
        return one;
      });
      if (failed && group.dataset.failed !== "true") group.open = true;
      group.dataset.failed = String(failed);
      if (run.some((one) => one.item === target)) group.open = true;
      const head = group.firstElementChild;
      const count = t("work.toolGroup", { n: run.length });
      const names = [...new Set(run.map((one) => toolName(one.row)))].join(", ");
      const words = [count, names].join(" · ");
      if (head.getAttribute("aria-label") !== words) {
        head.setAttribute("aria-label", words);
        head.replaceChildren(icon("terminal"), node("span", "", count), icon("down"));
      }
      head.classList.toggle("work-failure", failed);
      place(group, [head, ...run.map((one) => one.item)]);
      items.push(group);
      i = end;
    }
    const pane = current();
    const preparing = tab === "all" && !flow.waiting && !flow.failed && !flow.more && !isOffline() &&
      pane?.group === "working" && !pane.waiting && !hasReply(flow.live) && flow.rows.at(-1)?.role !== "assistant";
    if (!preparing && !flow.rows.length && !flow.live.length && !flow.waiting && !flow.failed && tab === "all") {
      const last = current()?.review?.latest;
      if (last) extra("preview", last, () => node("p", "work-preview", last));
      const words = canRead() ? t("work.noLog") : accessHint("work.statusOnly");
      extra("empty", words, () => empty(words));
    } else if (flow.waiting || flow.failed || (!preparing && !items.length)) {
      const words = t(flow.waiting ? "work.loading" : flow.failed ? "work.readError" : "work.empty");
      extra("empty", words, () => empty(words));
    }
    if (preparing) extra("preparing", "", waitingBubble);
    if (flow.more) extra("later", "", () => button("work-link", t("work.later"), () => readLog()));
    flow.nodes = next;
    place(log, items);
    for (const choice of flow.tabs.children) choice.setAttribute("aria-pressed", String(choice.dataset.tab === tab));
    if (target) {
      flow.anchor = null;
      // The match lands below the log's faded top edge, not under it.
      log.scrollTop += target.getBoundingClientRect().top - log.getBoundingClientRect().top -
        parseFloat(getComputedStyle(log).paddingTop);
      return true;
    }
    return false;
  }

  async function readLog(older = false) {
    const pane = current();
    if (reading || !flow || !pane?.review || document.hidden || isOffline()) return;
    clearTimeout(timer);
    timer = null;
    const start = generation;
    reading = true;
    const cursor = older ? { before: flow.start } : flow.next == null ? {} : { after: flow.next };
    const page = await historyPage(pane, cursor);
    if (start !== generation) return;
    const modelChanged = page?.model && !older && page.model !== flow.model;
    if (modelChanged) flow.model = page.model;
    const replyChanged = page && !older && hasReply(flow.live) !== hasReply(page.live);
    const replace = !older && page && page.next < flow.next;
    const changed = flow.waiting || flow.failed !== !page || replace ||
      page && (page.events.length || older || flow.more !== page.more ||
        JSON.stringify(page.live) !== JSON.stringify(flow.live));
    flow.failed = !page;
    if (changed) {
      const { log } = flow;
      const top = log.scrollTop;
      const height = log.scrollHeight;
      const follow = flow.follow.pinned() || flow.waiting;
      flow.waiting = false;
      if (page) {
        if (older || replace || flow.next == null) {
          flow.start = page.start;
          flow.folded = page.folded && page.start > 0;
        }
        if (older) {
          flow.rows.unshift(...page.events);
          flow.base -= page.events.length;
        }
        else {
          if (replace) {
            // A session that started over shares no rows, and so no disclosures.
            flow.rows = [];
            flow.base = 0;
            flow.opened = {};
            flow.drawn = "";
          }
          flow.rows.push(...page.events);
          flow.live = page.live;
          flow.more = page.more;
        }
        flow.skipped ||= page.skipped;
      }
      if (!drawLog()) {
        if (older) log.scrollTop = top + log.scrollHeight - height;
        else if (!follow) log.scrollTop = top;
        flow.follow.settle(follow && !older, older ? 0 : page?.events.length ?? 0);
      }
    }
    if (modelChanged || replyChanged) updateDetail(current());
    reading = false;
    if (page && !older) flow.next = page.next;
    const wait = page?.more && !older ? 0 : !page ? PACE.retryMs : pane.group === "working" ? PACE.pcPollMs : context.pollMs;
    timer = setTimeout(() => { timer = null; void readLog(); }, wait);
  }

  const assistant = self.phoneAssistant({
    renameTab: (name) => {
      const label = root.querySelector('.work-nav [data-tab="assistant"] span');
      if (label && label.textContent !== name) label.textContent = name;
    },
    ...context, node, icon, agentMark, button, entry, issue, sheet, dismiss, empty, permissions, accessHint, pace: PACE,
    place, prose, smooth, userMessage, replyHead, waitingBubble, follower, haptic, once, openLink, publicAddress,
    seeWork: () => go("list"),
  });
  document.addEventListener("visibilitychange", () => {
    if (document.hidden) {
      cancelSwipe(true);
      if (flow?.queued) {
        flow.queued = null;
        flow.composer?.(current());
      }
      clearTimer();
      assistant.pause();
    } else {
      assistant.onResume?.();
      if (mode === "detail") void readLog();
      else if (mode === "assistant") assistant.resume();
      else if (filter === "timeline" && !query) void readActivity();
    }
  });

  return { update, reset, active: () => !!board, hasUnsentInput: assistant.hasUnsentInput };
};
