//! The browser door's form pair, window half (t-37883): the page scripts
//! `fields` reads a page's forms with and `fill` writes a bundle with, and
//! the road that runs them — the tables, the bundle's grammar and the words
//! are the core's (`zerocode_core::browser_form`).
//!
//! Every script is synchronous, like every other page script of the door:
//! an engine that does not await a promise (WebKit, WebView2) gets the same
//! answer as one that does, and the clock between the passes of a fill is
//! the window's, never a timer left in the person's signed-in page. Nothing
//! reads where an element sits or waits for a frame, so a tab nobody is looking at
//! reads and fills as a shown one does (a box that clips all it holds is told by its size).

use super::*;
use zerocode_core::agent_browser::BROWSER_EVAL_FORM_OBJECT;
use zerocode_core::browser_form::{
    BROWSER_FILL_OFF, BROWSER_FILL_ON, BROWSER_FILL_PENDING_MS, BROWSER_FORM_ACTION_CAP,
    BROWSER_FORM_ACTIONS, BROWSER_FORM_CAPTION_DEPTH, BROWSER_FORM_CONTROLS,
    BROWSER_FORM_DAY_WORDS, BROWSER_FORM_DAYS, BROWSER_FORM_FIELD_CAP, BROWSER_FORM_FRAME_DEPTH,
    BROWSER_FORM_FRAME_SEPARATOR, BROWSER_FORM_FRESH_CAP, BROWSER_FORM_LIST_ITEMS,
    BROWSER_FORM_LISTS, BROWSER_FORM_LIVE, BROWSER_FORM_MONTH_DAYS, BROWSER_FORM_MONTH_PAGES,
    BROWSER_FORM_NOT_FIELDS, BROWSER_FORM_OPTION_CAP, BROWSER_FORM_OPTIONS,
    BROWSER_FORM_OUTSIDE_CAP, BROWSER_FORM_PIECE_CAP, BROWSER_FORM_PRESSABLES,
    BROWSER_FORM_SCAN_CAP, BROWSER_FORM_SCOPES, FillEntry, FillLedger, FillPass, FillReport,
    FormAction, FormRead, PressAfter, PressRead, ReadAside, aside_lines, field_lines,
};

/// What a read of a page's forms is made of, page side — read only, like the
/// marks helpers it stands on (`BROWSER_MARK_HELPERS`: a field's name, the
/// heading of its region, a structural selector): which elements are
/// fields, the words a field is known by when nothing names it, a handle
/// that finds it again (inside same-origin frames too), what it holds and
/// what it offers. Shared by `fields` and by `fill`'s read-back, so a fill
/// checks a field by the very read the agent was shown.
pub(crate) const BROWSER_FORM_HELPERS: &str = r##"
const zcFormTag = (el) => String((el && el.tagName) || "").toLowerCase();
const zcFormRole = (el) => String((el && el.getAttribute && el.getAttribute("role")) || "").trim().toLowerCase();
const zcFold = (text) => String(text == null ? "" : text).replace(/\s+/g, " ").trim().toLowerCase();
// Whether the page draws an element at all — by its own styles, never by
// where it sits: a field below the fold, or in a tab nobody looks at, is
// still one the form sends.
const zcDrawn = (el) => {
  if (!el || !el.isConnected || el.hidden) return false;
  if (typeof el.checkVisibility === "function") {
    return el.checkVisibility({ visibilityProperty: true, checkVisibilityCSS: true });
  }
  const view = el.ownerDocument.defaultView || window;
  return view.getComputedStyle(el).visibility !== "hidden" && el.getClientRects().length > 0;
};
// A choice a page draws through its label (an input it hides behind a
// styled label) is a choice a person makes, so it counts as drawn.
const zcShown = (el) => zcDrawn(el) || [...(el.labels || [])].some(zcDrawn);
const zcOff = (el) => (el.matches && el.matches(":disabled")) || !!el.closest('[aria-disabled="true"]');
const zcOnly = (el, selector) => {
  try {
    const all = el.ownerDocument.querySelectorAll(selector);
    return all.length === 1 && all[0] === el;
  } catch (_) {
    return false;
  }
};
// The handle a field is found again by: its id, else its name, when either
// names it alone in its document; else its structural path.
const zcHandleOf = (el) => {
  if (el.id && zcOnly(el, "#" + CSS.escape(el.id))) return "#" + CSS.escape(el.id);
  const name = el.getAttribute("name");
  if (name) {
    const by = zcFormTag(el) + '[name="' + CSS.escape(name) + '"]';
    if (zcOnly(el, by)) return by;
  }
  return zcMarkSelector(el);
};
const zcRadios = (radio) => radio.name
  ? [...radio.ownerDocument.querySelectorAll('input[type="radio"]')]
    .filter((other) => other.name === radio.name && other.form === radio.form)
  : [radio];
const zcGroupHandle = (first) => {
  if (!first.name) return zcHandleOf(first);
  const by = 'input[type="radio"][name="' + CSS.escape(first.name) + '"]';
  const all = [...first.ownerDocument.querySelectorAll(by)];
  if (all.every((radio) => radio.form === first.form)) return by;
  return (first.form ? zcHandleOf(first.form) + " " : "") + by;
};
// Whether the words of a text node are drawn: the box that holds them is, no box from there up to `scope`
// is made see-through or clipped to nothing, and their font is not of no size. Text a page keeps from the eye
// (an error line it shows later, a note it folds away) is no one's name and says nothing of a field.
const zcTextDrawn = (node, scope) => {
  const holder = node.parentElement;
  if (!holder || !zcDrawn(holder)) return false;
  const view = holder.ownerDocument.defaultView || window;
  if (parseFloat(view.getComputedStyle(holder).fontSize) === 0) return false;
  for (let box = holder; box; box = box === scope ? null : box.parentElement) {
    const style = view.getComputedStyle(box);
    if (Number(style.opacity) === 0) return false;
    if (style.display === "contents" || style.display === "inline") continue;
    if (style.overflowX !== "visible" || style.overflowY !== "visible") {
      const rects = [...box.getClientRects()];
      if (!rects.length || rects.every((rect) => rect.width === 0 || rect.height === 0)) return false;
    }
  }
  return true;
};
// The words just before an element, in its own box and the few around it,
// after any field that comes between and outside another field's label —
// the caption a page writes beside a field without tying it to the field.
// Only words the page draws: the nearest of them, never text it keeps hidden.
const zcWordsBeforeAt = (el, request) => {
  const doc = el.ownerDocument;
  const controls = request.controls.join(",");
  const skip = "select, textarea, button, option, script, style, template, [role=option], [role=listbox]";
  let scope = el.parentElement;
  for (let level = 0; scope && level < request.captionDepth; level += 1, scope = scope.parentElement) {
    const walker = doc.createTreeWalker(scope, NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT);
    let seen = [];
    for (let node = walker.nextNode(); node && node !== el; node = walker.nextNode()) {
      if (node.nodeType === 1) {
        if (node.matches(controls) && !node.contains(el)) seen = [];
        continue;
      }
      const holder = node.parentElement;
      if (holder && holder.closest(skip)) continue;
      const label = holder && holder.closest("label");
      if (label && label.control && label.control !== el) continue;
      if (/[\p{L}\p{N}]/u.test(node.nodeValue)) seen.push(node);
    }
    for (let at = seen.length - 1; at >= 0; at -= 1) {
      if (seen[at].nodeValue.trim() && zcTextDrawn(seen[at], scope)) return { text: seen[at].nodeValue, node: seen[at] };
    }
  }
  return { text: "", node: null };
};
const zcWordsBefore = (el, request) => zcWordsBeforeAt(el, request).text;
// The words a field has to itself under a header's cell or a term's
// definition: those before it in the outermost box inside the cell that
// holds no other field. A field straight in the cell has none.
const zcOwnWords = (el, holder, request) => {
  const controls = request.controls.join(",");
  let depth = 0;
  for (let up = el.parentElement, level = 1; up && up !== holder; up = up.parentElement, level += 1) {
    if ([...up.querySelectorAll(controls)].some((other) => other !== el && zcFieldKind(other, request))) break;
    depth = level;
  }
  return depth ? zcWordsBefore(el, { ...request, captionDepth: depth }) : "";
};
// The slot each cell of a run of table rows covers, by HTML's own table model:
// a cell takes the first free column of its row and holds as many columns and
// rows as its spans say (a span of 0 rows runs to the end of the run).
const zcGrid = (rows) => {
  const grid = rows.map(() => []);
  rows.forEach((row, at) => {
    let column = 0;
    for (const cell of row.cells) {
      while (grid[at][column]) column += 1;
      const across = Math.max(cell.colSpan || 1, 1);
      const down = cell.rowSpan === 0 ? rows.length - at : Math.max(cell.rowSpan || 1, 1);
      for (let row2 = at; row2 < Math.min(at + down, rows.length); row2 += 1) {
        for (let column2 = column; column2 < column + across; column2 += 1) grid[row2][column2] = cell;
      }
      column += across;
    }
  });
  return grid;
};
// The header over a table cell's column — HTML's own table meaning: the head
// cell, in the lowest row of the table's `thead` (else of the rows at its top
// that are nothing but headers), that covers the column the cell stands in —
// the columns counted by the table's grid, so a cell that spans rows or columns
// takes its place and leaves the rest. A head cell that spans every column of a
// table of several is that table's title, not a column's head.
const zcColumnHead = (cell) => {
  const row = cell.parentElement;
  const table = cell.closest("table");
  if (!row || !table || !row.cells || !row.parentElement) return "";
  let heads = table.tHead && table.tHead.rows.length ? [...table.tHead.rows] : [];
  if (!heads.length) {
    for (const top of table.rows) {
      if (top === row || ![...top.cells].every((one) => one.tagName === "TH")) break;
      heads.push(top);
    }
  }
  if (!heads.length || heads.includes(row)) return "";
  const slots = zcGrid([...row.parentElement.rows]);
  const column = slots[row.sectionRowIndex].indexOf(cell);
  if (column < 0) return "";
  const covered = zcGrid(heads);
  const named = covered[covered.length - 1][column];
  const width = Math.max(...covered.map((line) => line.length));
  if (!named || (width > 1 && (named.colSpan || 1) >= width)) return "";
  return zcLabelWords(named);
};
// A field's caption when nothing names it: the words it has to itself in a
// box of its own, else its table row's header, else the header over its
// column, the term its definition follows (shared by the fields with no words
// of their own), the words just before it.
const zcCaption = (el, request) => {
  const holder = el.closest("td, [role=cell], [role=gridcell], dd");
  const own = holder ? zcOwnWords(el, holder, request) : "";
  if (own.trim()) return own;
  const cell = el.closest("td, [role=cell], [role=gridcell]");
  const head = cell && cell.parentElement && cell.parentElement.querySelector("th, [role=rowheader]");
  if (head && zcLabelWords(head).trim()) return zcLabelWords(head);
  const column = cell && cell.tagName === "TD" ? zcColumnHead(cell) : "";
  if (column.trim()) return column;
  const definition = el.closest("dd");
  const term = definition && definition.previousElementSibling;
  if (term && zcFormTag(term) === "dt" && zcLabelWords(term).trim()) return zcLabelWords(term);
  return zcWordsBefore(el, request);
};
// What a field the page marks invalid is read as when nothing the page wrote says why.
const zcInvalidWord = "aria-invalid";
const zcErrorOf = (el) => {
  if (el.getAttribute("aria-invalid") === "true") {
    const doc = el.ownerDocument;
    const ids = (String(el.getAttribute("aria-errormessage") || "") + " "
      + String(el.getAttribute("aria-describedby") || "")).split(/\s+/).filter(Boolean);
    const said = ids.map((id) => doc.getElementById(id)).filter(Boolean)
      .map((node) => node.textContent).join(" ");
    return said.trim() || el.validationMessage || zcInvalidWord;
  }
  if (el.validity && !el.validity.valid && !el.validity.valueMissing) return el.validationMessage || "";
  return "";
};
const zcChoiceWords = (choice, cap) => zcWords(zcNameOf(choice) || choice.innerText || choice.textContent
  || choice.getAttribute("value") || "", cap);
// The choices a dropdown the page draws itself shows now: the options of
// the list it controls, else every drawn option of its document.
const zcDrawnOptions = (el, request) => {
  const doc = el.ownerDocument;
  const typed = zcFormTag(el) === "input" ? el : el.querySelector("input");
  const ids = [el, typed].filter(Boolean)
    .map((node) => String(node.getAttribute("aria-controls") || node.getAttribute("aria-owns") || ""))
    .join(" ").split(/\s+/).filter(Boolean);
  const lists = ids.map((id) => doc.getElementById(id)).filter(Boolean);
  // A button that opens a list with no ARIA tie to it opens the one beside it.
  const beside = !lists.length && zcListButton(el) ? zcListBeside(el, request) : null;
  if (beside) lists.push(beside);
  const found = [];
  for (const scope of lists.length ? lists : [doc]) {
    for (const option of scope.querySelectorAll(request.options.join(","))) {
      if (!zcDrawn(option) || option.getAttribute("aria-disabled") === "true") continue;
      found.push({ el: option, words: zcChoiceWords(option, request.wordCap),
        value: String(option.getAttribute("data-value") || ""),
        selected: option.getAttribute("aria-selected") === "true" });
    }
  }
  return found;
};
// The list a focusable box keeps beside it — a dropdown drawn with no ARIA:
// a sibling list in the box's own parent.
const zcListBeside = (el, request) => el.parentElement
  ? [...el.parentElement.children].find((child) => child !== el && child.matches(request.lists.join(","))) || null
  : null;
// A button the page says opens a list (`aria-haspopup="listbox"`) that is no input and no
// combobox of its own: a select drawn by hand, read as a field. A button that opens a menu is no such thing.
const zcListButton = (el) => String(el.getAttribute("aria-haspopup") || "").trim().toLowerCase() === "listbox"
  && zcFormTag(el) !== "input" && zcFormRole(el) !== "combobox";
// The items of the list such a button opens, drawn now or not: the list it controls, else the one beside
// it; with neither, the options the page draws.
const zcPopupChoices = (el, request) => {
  const doc = el.ownerDocument;
  const owned = String(el.getAttribute("aria-controls") || el.getAttribute("aria-owns") || "")
    .split(/\s+/).filter(Boolean).map((id) => doc.getElementById(id)).filter(Boolean);
  const list = owned[0] || zcListBeside(el, request);
  if (!list) return zcDrawnOptions(el, request);
  const byRole = [...list.querySelectorAll(request.options.join(","))];
  const items = byRole.length ? byRole : [...list.children].filter((item) => item.matches(request.listItems.join(",")));
  return items.filter((item) => item.getAttribute("aria-disabled") !== "true")
    .map((item) => ({ el: item, words: zcChoiceWords(item, request.wordCap),
      value: String(item.getAttribute("data-value") || ""), selected: item.getAttribute("aria-selected") === "true" }));
};
// What names such a button: the elements that label it other than itself or a part of it (the element
// that holds the value it shows), its ARIA name, its labels — never the value it shows, which is its own
// words.
const zcPopupName = (el) => {
  const doc = el.ownerDocument;
  const by = String(el.getAttribute("aria-labelledby") || "").split(/\s+/).filter(Boolean)
    .map((id) => doc.getElementById(id)).filter((node) => node && node !== el && !el.contains(node))
    .map((node) => node.textContent).join(" ");
  if (by.trim()) return by;
  const aria = el.getAttribute("aria-label");
  if (aria && aria.trim()) return aria;
  for (const label of el.labels || []) {
    const words = zcLabelWords(label);
    if (words.trim()) return words;
  }
  return "";
};
// ---- a text field with a list the page makes after the text ----
// A text field the page keeps a list of suggestions beside — a box with the role of a list, in the box the field stands in, with no button of its own that opens a list there — takes the
// item chosen from that list, not the text typed. What the fill picked from it is remembered on the field, out of the page's sight.
const zcPickedKey = Symbol.for("zerocode.picked");
const zcSuggestions = (el) => {
  if (zcFormTag(el) !== "input" || zcFormRole(el) === "combobox" || !["text", "search"].includes(String(el.type || "text").toLowerCase())) return null;
  const box = el.parentElement;
  if (!box) return null;
  const kids = [...box.children].filter((child) => child !== el);
  const list = kids.find((child) => child.matches("[role=listbox]"));
  return list && !kids.some((child) => zcListButton(child)) ? list : null;
};
// The items such a list shows now, each with its words and the lines of its own: the words of each element it is made of.
const zcSuggestionItems = (list, request) => [...list.querySelectorAll(request.options.join(","))]
  .filter((option) => zcDrawn(option) && option.getAttribute("aria-disabled") !== "true")
  .map((option) => ({ el: option, words: zcChoiceWords(option, request.wordCap), value: String(option.getAttribute("data-value") || ""),
    selected: option.getAttribute("aria-selected") === "true",
    parts: [...option.children].map((child) => zcWords(child.innerText || child.textContent || "", request.wordCap)).filter(Boolean) }));
// The kind of field an element is, or null for one that is no field: HTML's
// input type, a select, a textarea, an editable region, ARIA's widgets. A
// radio input stands for its group; an input inside a combobox, for the
// combobox.
const zcFieldKind = (el, request) => {
  const tag = zcFormTag(el), role = zcFormRole(el);
  if (tag === "input") {
    const type = String(el.type || "text").toLowerCase();
    if (request.notFields.includes(type)) return null;
    if (role === "combobox") return "combobox";
    if (el.parentElement && el.parentElement.closest("[role=combobox]")) return null;
    return type;
  }
  if (tag === "select") return el.multiple ? "select-multiple" : "select";
  if (tag === "textarea") return "textarea";
  if (role === "checkbox" || role === "switch") return "checkbox";
  if (role === "radiogroup") return el.querySelector('input[type="radio"]') ? null : "radio";
  if (role === "combobox" || zcListButton(el)) return "combobox";
  if (el.isContentEditable) return "text";
  if (el.hasAttribute("tabindex") && zcListBeside(el, request)) return "dropdown";
  if (el.matches("[role=group], fieldset") && zcStepperOf(el, request)) return "stepper";
  return zcChipsOf(el, request).length ? "chips" : null;
};
// ---- a row of toggles, read as one field ----
// A button that says whether it is pressed (`aria-pressed` true or false) and stands in a box with another is
// one of a row of chips: the row is one field — named by its title, its options the buttons' words, its value
// the buttons pressed. A button that opens a list is a field of its own kind, and one that is half pressed
// (`mixed`) says a state this read has no word for: neither is a chip.
const zcIsChip = (el, request) => ["true", "false"].includes(String(el.getAttribute("aria-pressed")).trim().toLowerCase())
  && el.matches(request.actions.join(",")) && !zcListButton(el) && zcFormRole(el) !== "combobox" && zcDrawn(el);
// Whether a box holds a field of HTML's or ARIA's own kinds: not a button, not a bare focusable box.
const zcHoldsField = (box, request) => {
  const kinds = request.controls.filter((selector) => selector !== "[tabindex]").join(",");
  return [...box.querySelectorAll(kinds)].some((control) => zcDrawn(control)
    && !(zcFormTag(control) === "input" && request.notFields.includes(String(control.type || "").toLowerCase())));
};
// The rows of chips a document draws, each with its chips in the page's order. Chips that stand side by
// side in one box are one row. A chip in a box of its own (a list's item) joins the row of the box around it,
// or the other such chips that box holds, within the caption's reach — chips already in a row of their own
// are not counted again, so a lone toggle far from any row is no row's. A chip that stands in a box with a
// field of its own (a "show" beside a password) is that field's, and in no row.
const zcChipRowsOf = (doc, request) => {
  const all = [...doc.querySelectorAll("[aria-pressed]")].filter((one) => zcIsChip(one, request));
  const rows = new Map();
  const taken = new Set();
  const take = (box, chips) => {
    rows.set(box, (rows.get(box) || []).concat(chips));
    for (const chip of chips) taken.add(chip);
  };
  const kinds = request.controls.filter((selector) => selector !== "[tabindex]").join(",");
  const isField = (el) => zcHoldsField(el, request) || (el.matches(kinds) && zcDrawn(el)
    && !(zcFormTag(el) === "input" && request.notFields.includes(String(el.type || "").toLowerCase())));
  const beside = new Map();
  for (const chip of all) beside.set(chip.parentElement, (beside.get(chip.parentElement) || []).concat(chip));
  for (const [box, chips] of beside) {
    if (!box || chips.length < 2) continue;
    // Chips with a field between them are not side by side: each stands beside a field of its own.
    const kids = [...box.children];
    const spots = chips.map((chip) => kids.indexOf(chip));
    if (kids.slice(Math.min(...spots), Math.max(...spots) + 1).some((kid) => !chips.includes(kid) && isField(kid))) continue;
    take(box, chips);
  }
  for (const chip of all) {
    if (taken.has(chip)) continue;
    let box = chip.parentElement;
    for (let level = 0; box && level < request.captionDepth; level += 1, box = box.parentElement) {
      if (rows.has(box)) { take(box, [chip]); break; }
      const loose = all.filter((other) => !taken.has(other) && box.contains(other));
      if (loose.length > 1 && !zcHoldsField(box, request)) { take(box, loose); break; }
      if (zcHoldsField(box, request) || box.matches("body, form, [role=form], dialog, [role=dialog], main")) break;
    }
  }
  for (const [box, chips] of rows) rows.set(box, all.filter((chip) => chips.includes(chip)));
  return rows;
};
// The chips of a row, in the page's order.
const zcChipsOf = (row, request) => {
  if (!row.querySelector("[aria-pressed]")) return [];
  return zcChipRowsOf(row.ownerDocument, request).get(row) || [];
};
// Every row of chips a document draws.
const zcChipRows = (doc, request) => [...zcChipRowsOf(doc, request).keys()];
// The chips of a row, and its choices: each one that can be pressed now, with its words and whether it is pressed.
const zcChipChoices = (row, request) => {
  const chips = zcChipsOf(row, request);
  const choices = chips.filter((chip) => !zcOff(chip)).map((chip) => ({ el: chip,
    words: zcChoiceWords(chip, request.wordCap),
    value: String(chip.getAttribute("data-value") || chip.getAttribute("value") || ""),
    selected: chip.getAttribute("aria-pressed") === "true" }));
  return { chips, choices };
};
// What a row of chips is called: the name ARIA gives the row, else the labelled group around it (the
// nearest, within the caption's reach), else what a group of radios is called — the legend of its
// fieldset, the heading above it, the words before it. Nothing when the page gives none.
const zcChipsTitle = (row, request) => {
  const own = zcNameOf(row);
  if (own.trim()) return { name: own, note: "" };
  let up = row.parentElement;
  for (let level = 0; up && level < request.captionDepth; level += 1, up = up.parentElement) {
    if (zcFormTag(up) === "fieldset") break;
    if (up.matches("[role=group], [role=toolbar]") && zcNameOf(up).trim()) return { name: zcNameOf(up), note: "" };
  }
  return zcGroupTitle(row, row, request);
};
// ---- a count drawn between two buttons, read as one field ----
// A group (ARIA's `group`, or a fieldset) that holds two buttons with a whole number drawn between them — and no field of its own — is a count and its two buttons: one field, named by
// the group's name, holding the number it shows. Its buttons are its own, not buttons of the form. Which of them raises it is not told by their words: a fill finds out by what a press does.
// A pair of buttons around words that are no whole number (a page counter) is no count.
const zcStepperOf = (box, request) => {
  if (!box.matches("[role=group], fieldset") || !zcDrawn(box) || zcHoldsField(box, request)) return null;
  const buttons = [...box.querySelectorAll(request.actions.join(","))].filter((one) => zcDrawn(one));
  if (buttons.length !== 2 || buttons.some((one) => zcIsChip(one, request) || zcListButton(one) || zcFormRole(one) === "combobox")) return null;
  return /^\d+$/.test(zcWordsBetween(buttons[0], buttons[1])) ? { first: buttons[0], second: buttons[1] } : null;
};
// Every count a document draws, in the page's order.
const zcSteppers = (doc, request) => [...doc.querySelectorAll("[role=group], fieldset")].filter((box) => zcStepperOf(box, request));
// Whether a field is named only by its own short words: an ARIA label with no label of the page beside it.
const zcOnlyAria = (el) => {
  const aria = el.getAttribute("aria-label");
  if (!(aria && aria.trim())) return false;
  const doc = el.ownerDocument;
  const by = String(el.getAttribute("aria-labelledby") || "").split(/\s+/).filter(Boolean)
    .map((id) => doc.getElementById(id)).filter(Boolean).map((node) => node.textContent).join(" ");
  if (by.trim()) return false;
  return ![...(el.labels || [])].some((label) => zcLabelWords(label).trim());
};
// The name a group of fields goes by: a fieldset's legend, ARIA's name for a group.
const zcGroupName = (box) => {
  const legend = zcFormTag(box) === "fieldset" ? [...box.children].find((child) => zcFormTag(child) === "legend") : null;
  return String(zcNameOf(box) || (legend && legend.textContent) || "").replace(/\s+/g, " ").trim();
};
// Whether the page declares a button a submit: the type it names, not the one a button has when it names none.
const zcIsSubmit = (el) => ["button", "input"].includes(zcFormTag(el))
  && String(el.getAttribute("type") || "").trim().toLowerCase() === "submit";
// The note under a heading: the text blocks that follow it — up to two — until the first thing that
// is no mere text (a control, a button, a label, another heading, the group itself) or a box the page
// does not draw.
const zcNoteUnder = (heading, first, request) => {
  const stops = request.controls.concat(request.field.headings, ["button", "label"]).join(",");
  const words = [];
  for (let next = heading.nextElementSibling; next && words.length < 2; next = next.nextElementSibling) {
    if (next.contains(first) || !zcDrawn(next) || next.matches(stops) || next.querySelector(stops)) break;
    const said = zcWords(next.innerText || next.textContent || "", request.wordCap);
    if (said) words.push(said);
  }
  return words.join(" ");
};
// The smallest box that holds both an element and a node.
const zcCommonBox = (node, other) => {
  let up = node.nodeType === 1 ? node : node.parentElement;
  while (up && !up.contains(other)) up = up.parentElement;
  return up;
};
// The heading just above a group: the nearest one before it in the region around it, with no
// field between them.
const zcHeadingBefore = (first, request) => {
  const around = first.closest(request.field.regions.join(","));
  const root = around || first.ownerDocument.body;
  const headings = request.field.headings.join(",");
  const controls = request.controls.join(",");
  const walker = first.ownerDocument.createTreeWalker(root, NodeFilter.SHOW_ELEMENT);
  let found = null;
  for (let node = walker.nextNode(); node && node !== first; node = walker.nextNode()) {
    if (node.matches(headings) && !node.contains(first) && zcDrawn(node)) found = node;
    else if (node.matches(controls) && !node.contains(first) && zcFieldKind(node, request)) found = null;
  }
  return found;
};
// A group of radios is named by its title — the name ARIA gives it, the legend of its fieldset,
// else the heading just above it when the words before the group stand under that heading — and
// the sentence between the title and the group is a note about it, not its name. A caption in a
// box of its own, that the heading does not share, stays the name.
const zcGroupTitle = (first, group, request) => {
  const fieldset = first.closest("fieldset");
  const legend = fieldset && fieldset.querySelector("legend");
  const holder = group || first.closest("[role=radiogroup]");
  const explicit = (holder && zcNameOf(holder)) || (legend && legend.textContent) || "";
  const heading = zcHeadingBefore(first, request);
  const between = heading ? zcNoteUnder(heading, first, request) : "";
  if (explicit.trim()) {
    return { name: explicit, note: between.trim() && zcFold(between) !== zcFold(explicit) ? between : "" };
  }
  let asked = zcCaption(first, request);
  // A radio the page wraps in its own label stands one box deeper than a field written straight into its row: that label is the
  // radio's, not a box around the group, so it does not use up a box of the words' reach. Only a group the words name nothing for
  // within their reach is read again, one box further: a name found within the reach is never read again.
  if (!asked.trim() && first.parentElement && first.parentElement.matches("label")) {
    asked = zcCaption(first, { ...request, captionDepth: request.captionDepth + 1 });
  }
  const near = heading ? zcWordsBeforeAt(first, request) : { text: "", node: null };
  const box = near.node && zcFold(near.text) === zcFold(asked) ? zcCommonBox(near.node, first) : null;
  if (box && box.contains(heading) && zcLabelWords(heading).trim()) {
    return { name: zcLabelWords(heading), note: heading.contains(near.node) ? "" : between };
  }
  return { name: asked, note: "" };
};
// One field, read: the element it is pressed and written through, its
// choices (each with its element), what it holds, and its words.
const zcRead = (el, request) => {
  const kind = zcFieldKind(el, request);
  if (!kind) return null;
  const cap = request.wordCap;
  const record = { el, kind, choices: [], value: "", error: zcErrorOf(el),
    required: el.required === true || el.getAttribute("aria-required") === "true",
    disabled: zcOff(el), readOnly: el.readOnly === true || el.getAttribute("aria-readonly") === "true",
    masked: zcSecretField(el),
    maxLength: typeof el.maxLength === "number" && el.maxLength >= 0 ? el.maxLength : null,
    placeholder: String(el.getAttribute("placeholder") || el.getAttribute("aria-placeholder") || "") };
  if (kind === "radio") {
    const group = zcFormTag(el) === "input" ? null : el;
    const radios = group ? [...group.querySelectorAll("[role=radio]")] : zcRadios(el);
    const first = radios[0] || el;
    record.el = group || first;
    record.choices = radios.map((radio) => ({ el: radio, words: zcChoiceWords(radio, cap),
      value: String(radio.getAttribute("value") || ""),
      selected: zcFormTag(radio) === "input" ? radio.checked : radio.getAttribute("aria-checked") === "true" }));
    const picked = record.choices.find((choice) => choice.selected);
    record.value = picked ? picked.words : "";
    record.required = record.required || radios.some((radio) => radio.required);
    record.disabled = radios.length > 0 && radios.every(zcOff);
    record.handle = group ? zcHandleOf(group) : zcGroupHandle(first);
    const titled = zcGroupTitle(first, group, request);
    record.caption = titled.name;
    record.label = record.caption;
    if (titled.note.trim()) record.note = titled.note;
    const holder = group || first.closest("[role=radiogroup]");
    record.short = Boolean(holder) && Boolean(titled.name.trim()) && zcOnlyAria(holder);
    return record;
  }
  if (kind === "chips") {
    const read = zcChipChoices(el, request);
    record.members = read.chips;
    record.choices = read.choices;
    record.value = read.choices.filter((choice) => choice.selected).map((choice) => choice.words);
    record.disabled = record.disabled || (read.chips.length > 0 && !read.choices.length);
    record.handle = zcHandleOf(el);
    const titled = zcChipsTitle(el, request);
    record.caption = titled.name;
    record.label = titled.name;
    if (titled.note.trim()) record.note = titled.note;
    return record;
  }
  record.handle = zcHandleOf(el);
  if (kind === "stepper") {
    const parts = zcStepperOf(el, request);
    record.members = [parts.first, parts.second];
    record.count = Number(zcWordsBetween(parts.first, parts.second));
    record.value = String(record.count);
    record.disabled = zcOff(parts.first) && zcOff(parts.second);
    const titled = zcChipsTitle(el, request);
    record.caption = titled.name;
    record.label = titled.name;
    if (titled.note.trim()) record.note = titled.note;
    return record;
  }
  if (kind === "checkbox") {
    record.value = zcFormTag(el) === "input" ? el.checked : el.getAttribute("aria-checked") === "true";
  } else if (kind.startsWith("select")) {
    record.choices = [...el.options].filter((option) => !option.disabled && option.value !== "")
      .map((option) => ({ el: option, words: zcWords(option.label || option.text, cap),
        value: option.value, selected: option.selected }));
    record.value = record.choices.filter((choice) => choice.selected).map((choice) => choice.words).join(", ");
  } else if (kind === "dropdown") {
    const list = zcListBeside(el, request);
    record.choices = [...list.children].filter((item) => item.matches(request.listItems.join(",")))
      .map((item) => ({ el: item, words: zcChoiceWords(item, cap), value: String(item.getAttribute("data-value") || ""),
        selected: false }));
    record.value = zcWords(el.innerText || el.textContent || "", request.valueCap);
  } else if (kind === "combobox") {
    const typed = zcFormTag(el) === "input" ? el : el.querySelector("input");
    record.choices = zcListButton(el) ? zcPopupChoices(el, request) : zcDrawnOptions(el, request);
    record.value = (typed && typed.value)
      || zcWords((typed === el ? el.parentElement : el).innerText || "", request.valueCap);
    // Whether its list is open, when the page says so.
    if (el.hasAttribute("aria-expanded")) record.open = el.getAttribute("aria-expanded") === "true";
  } else if (!record.masked) {
    record.value = ["input", "textarea"].includes(zcFormTag(el)) ? String(el.value) : String(el.innerText || "");
  }
  record.suggests = zcSuggestions(el);
  record.caption = zcCaption(el, request);
  // A checkbox the page draws itself is named by its own words (ARIA's
  // name from content), before any caption around it.
  const content = kind === "checkbox" && zcFormTag(el) !== "input" ? zcWords(el.innerText || "", cap) : "";
  // A button that opens a list shows its value in its own words, so what stands beside it names
  // it; its own words are the last it is named by.
  const opens = zcListButton(el);
  const named = opens ? zcPopupName(el) : zcNameOf(el);
  record.label = named || content || record.caption || record.placeholder
    || String(el.getAttribute("name") || "") || (opens ? zcWords(el.innerText || el.textContent || "", cap) : "");
  // Named only by its own short words — an ARIA label with no label of the page beside it, or a placeholder.
  record.short = named ? zcOnlyAria(el) : !content && !record.caption && Boolean(record.placeholder.trim());
  return record;
};
// The words between two fields side by side, and after the last of them in
// their box — where a value's parts carry their units (시 · 분, 년 · 월 · 일).
const zcWordsBetween = (from, to) => {
  const range = from.ownerDocument.createRange();
  range.setStartAfter(from);
  if (to) range.setEndBefore(to); else range.setEndAfter(from.parentElement.lastChild);
  return zcFold(range.toString());
};
// Whether a field continues the run before it as one more part: no caption
// of its own, the head's caption, or — for parts of one kind whose last is
// followed by words too — only the unit between it and the part before.
const zcContinues = (head, prev, next) => {
  const caption = zcFold(next.caption);
  if (!caption || caption === zcFold(head.caption)) return true;
  return next.kind === head.kind && caption === zcWordsBetween(prev.el, next.el)
    && zcWordsBetween(next.el, null) !== "";
};
// The short symbol the page draws between two parts of one value that stand side by side in one box — an @, a
// dash, a colon, a slash. Only text the page draws counts, and only a symbol: a word between parts is a unit,
// which is the parts' caption's to say. "" when none stands there.
const zcJointBetween = (from, to, request) => {
  const skip = request.controls.concat(["button", "select", "textarea", "option", "script", "style", "template"]).join(",");
  const box = from.parentElement;
  let said = "";
  for (let at = from.nextSibling; at && at !== to; at = at.nextSibling) {
    if (at.nodeType === 3) {
      if (zcTextDrawn(at, box)) said += at.nodeValue;
    } else if (at.nodeType === 1 && !at.matches(skip) && !at.querySelector(skip)) {
      const walker = at.ownerDocument.createTreeWalker(at, NodeFilter.SHOW_TEXT);
      for (let node = walker.nextNode(); node; node = walker.nextNode()) if (zcTextDrawn(node, box)) said += node.nodeValue;
    }
  }
  const symbol = said.replace(/\s+/g, " ").trim();
  return symbol && symbol.length <= 3 && !/[\p{L}\p{N}]/u.test(symbol) ? symbol : "";
};
// Each part but the last says the symbol that stands between it and the next, when one does.
const zcJoints = (parts, request) => {
  for (let at = 0; at + 1 < parts.length; at += 1) {
    if (parts[at].joint) continue;
    const symbol = zcJointBetween(parts[at].el, parts[at + 1].el, request);
    if (symbol) parts[at].joint = symbol;
  }
};
// Fields side by side in one box with one caption — a phone number in three
// boxes, a date in three selects, an hour and a minute — are that caption's
// parts, numbered. A field the page keeps from being typed in, standing at the
// head of the row (its value comes from a window), has no field that takes text
// for a part: each is named by its own words. A part the page makes read-only
// after a choice (the box for an address's own host, once a list filled it in)
// is still a part of the value it belongs to.
const zcNumberRuns = (records, request) => {
  let at = 0;
  while (at < records.length) {
    const head = records[at];
    let end = at + 1;
    while (end < records.length && head.kind !== "chips" && head.kind !== "stepper" && records[end].el.parentElement === head.el.parentElement
      && records[end].kind !== "radio" && records[end].kind !== "chips" && records[end].kind !== "stepper" && !(head.readOnly && !records[end].readOnly)
      && zcContinues(head, records[end - 1], records[end]) && !zcNameOf(records[end].el)) end += 1;
    if (end - at > 1 && zcFold(head.label)) {
      // The caption read before the first part is renamed, for every part.
      const caption = head.label.trim();
      const run = records.slice(at, end);
      for (let part = at; part < end; part += 1) {
        records[part].label = caption + " (" + (part - at + 1) + "/" + (end - at) + ")";
        records[part].groups = (records[part].groups || []).concat([run]);
      }
      zcJoints(run, request);
    }
    at = end;
  }
};
// The documents a read walks: the page, and every frame inside it whose
// page this one may read (same origin), each with the handle path that
// reaches it; a frame of another origin is named by its host, unread.
const zcDocs = (request) => {
  const open = [{ doc: document, prefix: "", depth: 0 }];
  const sealed = [];
  for (let at = 0; at < open.length; at += 1) {
    const { doc, prefix, depth } = open[at];
    if (depth >= request.frameDepth) continue;
    for (const frame of doc.querySelectorAll("iframe, frame")) {
      if (!zcDrawn(frame)) continue;
      let inner = null;
      try { inner = frame.contentDocument; } catch (_) {}
      if (inner && inner.body) {
        open.push({ doc: inner, prefix: prefix + zcHandleOf(frame) + request.frameSeparator, depth: depth + 1 });
      } else {
        let host = "";
        try { host = new URL(frame.getAttribute("src") || "", location.href).host; } catch (_) {}
        sealed.push(host || zcHandleOf(frame));
      }
    }
  }
  return { open, sealed };
};
// The words the page gives about a field that is off or cannot be written,
// besides its label: what its aria-describedby names, else its title, else the
// words nearest the field in the nearest box around it that holds no other
// field — the first after it, else the last before it. Words that are no hint
// are never taken: those the page does not draw, a symbol, the field's own
// words and labels, a control's text, and a box that scrolls (a terms text).
const zcHintOf = (record, request) => {
  const el = record.el;
  const doc = el.ownerDocument;
  const view = doc.defaultView || window;
  const named = String(el.getAttribute("aria-describedby") || "").split(/\s+/).filter(Boolean)
    .map((id) => doc.getElementById(id)).filter(Boolean).map(zcLabelWords).join(" ");
  if (named.trim()) return named;
  const title = String(el.getAttribute("title") || "");
  if (title.trim() && zcFold(title) !== zcFold(record.label)) return title;
  const own = [...(el.labels || [])];
  for (const id of String(el.getAttribute("aria-labelledby") || "").split(/\s+/).filter(Boolean)) {
    const node = doc.getElementById(id);
    if (node) own.push(node);
  }
  const label = zcFold(record.label);
  const skip = "select, textarea, button, option, script, style, template, [role=option], [role=listbox]";
  const controls = request.controls.join(",");
  const scrolls = (node) => node.scrollHeight > node.clientHeight + 1
    && /^(auto|scroll)$/.test(view.getComputedStyle(node).overflowY);
  let box = el.parentElement;
  for (let level = 0; box && level < request.captionDepth; level += 1, box = box.parentElement) {
    if (box.matches("form, body, main")) break;
    if ([...box.querySelectorAll(controls)].some((other) => other !== el && !el.contains(other)
      && zcFieldKind(other, request))) break;
    // A box that is the field's own label, or inside it, holds the field's words.
    if (own.some((one) => one.contains(box))) continue;
    const walker = doc.createTreeWalker(box, NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT, {
      acceptNode: (node) => node.nodeType === 1 && (node === el || own.includes(node) || node.matches(skip)
        || !zcDrawn(node) || scrolls(node)) ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_ACCEPT });
    let before = "", after = "";
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      if (node.nodeType !== 3 || !/[\p{L}\p{N}]/u.test(node.nodeValue) || label.includes(zcFold(node.nodeValue))) continue;
      if (el.compareDocumentPosition(node) & Node.DOCUMENT_POSITION_FOLLOWING) {
        if (!after) after = node.nodeValue;
      } else {
        before = node.nodeValue;
      }
    }
    const said = (after || before).replace(/\s+/g, " ").trim();
    if (said) return said;
  }
  return "";
};
const zcFieldOut = (record, request, fresh = null) => {
  const cap = request.wordCap;
  const out = { handle: record.handle, kind: record.kind, label: zcWords(record.label, cap),
    section: zcWords(zcNear(record.el, request.field), cap),
    value: record.masked ? "" : typeof record.value === "boolean" ? record.value
      : Array.isArray(record.value) ? record.value.map((word) => zcCut(String(word), request.valueCap))
        : zcCut(String(record.value), request.valueCap),
    options: record.choices.slice(0, request.optionCap).map((choice) => choice.words),
    moreOptions: Math.max(0, record.choices.length - request.optionCap),
    required: record.required, disabled: record.disabled, readOnly: record.readOnly,
    masked: record.masked, placeholder: zcWords(record.placeholder, cap), error: zcWords(record.error, cap) };
  if (record.maxLength !== null) out.maxLength = record.maxLength;
  if (typeof record.open === "boolean") out.open = record.open;
  if (record.ordinal) out.ordinal = true;
  if (record.joint) out.joint = zcWords(record.joint, cap);
  if (record.opens) out.opens = record.opens;
  if (record.disabled || record.readOnly) {
    const hint = zcWords(zcHintOf(record, request), cap);
    if (hint) out.hint = hint;
  }
  if (!out.hint && record.note) out.hint = zcWords(record.note, cap);
  if (fresh) {
    const texts = fresh.byHandle.get(record.handle) || [];
    if (texts.length) out.fresh = texts;
    // Marked invalid, and nothing the page wrote ties words to it, stands new beside it or stood beside it all along.
    if (out.error === zcInvalidWord && fresh.quiet.has(record.handle)) out.silent = true;
  }
  return out;
};
// A field whose value the door never reads (a password) is not empty: it is unread.
const zcEmpty = (out) => !out.masked && (out.value === "" || out.value === false
  || (Array.isArray(out.value) && out.value.length === 0));
// A net under every rule: what a person can press or focus inside the boxes
// the fields stand in that no field, choice or button stands for — an
// element that takes focus or a click of its own, one of ARIA's pressable
// roles, a box that shows a pointer its parent does not — said once,
// outermost, with its words and the caption beside it. A link, a label and
// HTML's own controls are named elsewhere or are no step of a form.
const zcUnknowns = (records, pressed, scopes, docs, request) => {
  const known = [...pressed];
  for (const record of records) {
    known.push(record.el, ...record.choices.map((choice) => choice.el).filter(Boolean));
  }
  const said = [];
  const unknowns = [];
  const pointer = (el) => {
    const view = el.ownerDocument.defaultView || window;
    return view.getComputedStyle(el).cursor === "pointer";
  };
  // A page whose every control is drawn by hand has no field to find a box
  // by: its whole body is looked through.
  const roots = scopes.size ? [...scopes] : docs.open.map(({ doc }) => doc.body).filter(Boolean);
  for (const { doc, prefix } of docs.open) {
    for (const scope of roots) {
      if (scope.ownerDocument !== doc) continue;
      let scanned = 0;
      for (const el of scope.querySelectorAll("*")) {
        if (unknowns.length >= request.actionCap || (scanned += 1) > request.scanCap) break;
        if (said.some((one) => one.contains(el))) continue;
        const own = el.matches(request.pressables.join(","))
          || (pointer(el) && !(el.parentElement && pointer(el.parentElement)));
        if (!own || el.matches("input, select, textarea, button, option, label, a[href]")) continue;
        if (el.closest("label, a[href]") || !zcDrawn(el)) continue;
        if (known.some((one) => one === el || one.contains(el) || el.contains(one))) continue;
        const label = zcWords(el.getAttribute("aria-label") || el.innerText || el.textContent || "",
          request.wordCap);
        const caption = zcWords(zcCaption(el, request), request.wordCap);
        if (!label && !caption) continue;
        said.push(el);
        unknowns.push({ handle: prefix + zcHandleOf(el), label, caption });
      }
    }
  }
  return unknowns;
};
// The boxes the page lets scroll that have more to read below what is shown:
// drawn, with text, holding no field or button, `overflow` auto or scroll, a
// scroll height past the box, and not yet read to its end — outermost, with
// its first words. Attributes, styles and sizes only, so it is the same for
// any widget; a box read to its end is said no more.
const zcScrollBoxes = (records, scopes, docs, request) => {
  const roots = scopes.size ? [...scopes] : docs.open.map(({ doc }) => doc.body).filter(Boolean);
  const holds = request.controls.concat(request.actions).join(",");
  // The choices the read recorded: a list that holds them is a field's, not text.
  const offered = records.flatMap((record) => record.choices.map((choice) => choice.el).filter(Boolean));
  const said = [];
  const boxes = [];
  for (const { doc, prefix } of docs.open) {
    const view = doc.defaultView || window;
    for (const scope of roots) {
      if (scope.ownerDocument !== doc) continue;
      let scanned = 0;
      for (const el of scope.querySelectorAll("*")) {
        if (boxes.length >= request.actionCap || (scanned += 1) > request.scanCap) break;
        if (el.scrollHeight <= el.clientHeight + 1 || said.some((one) => one.contains(el))) continue;
        if (!/^(auto|scroll)$/.test(view.getComputedStyle(el).overflowY)) continue;
        if (el.scrollTop + el.clientHeight >= el.scrollHeight - 1) continue;
        if (!zcDrawn(el) || el.matches("textarea, select") || el.querySelector(holds)) continue;
        if (offered.some((choice) => el.contains(choice))) continue;
        const label = zcWords(el.innerText || el.textContent || "", request.wordCap);
        if (!label) continue;
        said.push(el);
        boxes.push({ handle: prefix + zcHandleOf(el), label });
      }
    }
  }
  return boxes;
};
// The words an item shows besides its fields, in the order a title is looked for: a heading, a row
// header, a legend, a strong first; then the pieces that say something (two words or more, or six
// letters) in the order the page has them; then the short ones — a thumbnail's label. Each is a piece
// of text that is mostly letters (a price, a count or a total has them only as units), outside every
// control and every box the page does not draw, and never the words of the fields' own names.
const zcItemPieces = (item, fields) => {
  const skip = "select, textarea, button, option, script, style, template, [role=option], [role=listbox]";
  const own = new Set();
  const names = new Set(fields.map((record) => zcFold(record.label)));
  for (const record of fields) {
    own.add(record.el);
    for (const label of record.el.labels || []) own.add(label);
    const wrapping = record.el.closest("label");
    if (wrapping) own.add(wrapping);
  }
  const heading = "h1, h2, h3, h4, h5, h6, [role=heading], th, legend, summary, figcaption, dt, strong, b";
  const letters = (text) => (text.match(/\p{L}/gu) || []).length;
  const named = [], full = [], brief = [];
  const walker = item.ownerDocument.createTreeWalker(item, NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT, {
    acceptNode: (node) => node.nodeType === 1 && (own.has(node) || node.matches(skip) || !zcDrawn(node))
      ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_ACCEPT });
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    if (node.nodeType !== 3 || !/\p{L}/u.test(node.nodeValue)) continue;
    const words = zcWords(node.nodeValue, 60);
    if (!words || names.has(zcFold(words)) || letters(words) * 2 <= words.replace(/\s/g, "").length) continue;
    const head = node.parentElement && node.parentElement.closest(heading);
    if (head && item.contains(head)) named.push(words);
    else if (words.includes(" ") || letters(words) >= 6) full.push(words);
    else brief.push(words);
  }
  return named.concat(full, brief);
};
// The title of the item each of several fields stands in — the child of the box that holds
// them all that holds it — by the first piece of words that differs from one item to the next;
// null when two fields share an item or no piece tells the items apart.
const zcItemTitles = (list) => {
  let root = list[0].el.parentElement;
  while (root && !list.every((record) => root.contains(record.el))) root = root.parentElement;
  if (!root) return null;
  const items = list.map((record) => {
    let item = record.el;
    while (item && item.parentElement !== root) item = item.parentElement;
    return item;
  });
  if (items.some((item) => !item) || new Set(items).size !== items.length) return null;
  const pieces = items.map((item) => zcItemPieces(item, list));
  const rounds = Math.min(Math.max(...pieces.map((one) => one.length)), 6);
  for (let rank = 0; rank < rounds; rank += 1) {
    const at = pieces.map((one) => one[rank] || "");
    if (at.every(Boolean) && new Set(at.map(zcFold)).size === at.length) return at;
  }
  return null;
};
// Fields of one read that go by the same words are told apart by the title of the item each stands in
// (`<title>: <words>`), else by their number, which says it is only an order. A name is what a script
// reads a field by, so the heading each stands under does not tell them apart in its stead.
const zcTellApart = (records) => {
  const groups = new Map();
  for (const record of records) {
    const key = zcFold(record.label);
    if (!key) continue;
    if (!groups.has(key)) groups.set(key, []);
    groups.get(key).push(record);
  }
  for (const list of groups.values()) {
    if (list.length < 2) continue;
    const titles = zcItemTitles(list);
    list.forEach((record, at) => {
      if (titles) {
        record.label = titles[at] + ": " + String(record.label).trim();
      } else {
        record.label = String(record.label).trim() + " #" + (at + 1);
        record.ordinal = true;
      }
    });
  }
};
// The pieces of text a box shows now: each drawn text with a letter or a digit in it, outside every
// control and every box the page does not draw — its words as the page wrote them, and a key that
// tells it from another by its words alone: its numbers are set aside, so a counter that counts or a
// countdown that runs is the same text.
const zcPieces = (root, request, cap = request.pieceCap) => {
  const skip = "select, textarea, button, option, script, style, template, [role=option], [role=listbox]";
  const found = [];
  const walker = root.ownerDocument.createTreeWalker(root, NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT, {
    acceptNode: (node) => node.nodeType === 1 && (node.matches(skip) || !zcDrawn(node))
      ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_ACCEPT });
  for (let node = walker.nextNode(); node && found.length < cap; node = walker.nextNode()) {
    if (node.nodeType !== 3 || !/[\p{L}\p{N}]/u.test(node.nodeValue)) continue;
    const text = String(node.nodeValue).replace(/\s+/g, " ").trim();
    found.push({ node, text, key: zcDigest(zcFold(text).replace(/\p{N}+/gu, "#")) });
  }
  return found;
};
// The outermost box around a field that holds no other field, within the caption's reach — where a
// page writes what it has to say about the field. The form's own box counts when no other field
// stands in it.
const zcFieldBox = (record, request) => {
  const controls = request.controls.join(",");
  const mine = new Set([record.el, ...record.choices.map((choice) => choice.el).filter(Boolean)]);
  let best = null;
  let box = record.el.parentElement;
  for (let level = 0; box && level < request.captionDepth; level += 1, box = box.parentElement) {
    const crowded = [...box.querySelectorAll(controls)].some((other) => !mine.has(other)
      && !record.el.contains(other) && !other.contains(record.el) && zcFieldKind(other, request));
    if (crowded) break;
    best = box;
    if (box.matches("form, [role=form], dialog, [role=dialog], main, body")) break;
  }
  return best;
};
// The regions the page announces its changes in, drawn now, in every document the read walks.
const zcLiveRegions = (request) => {
  const regions = [];
  for (const { doc } of zcDocs(request).open) {
    for (const region of doc.querySelectorAll(request.live.join(","))) if (zcDrawn(region)) regions.push(region);
  }
  return regions;
};
// The pieces of text the form shows that stand beside no single field: in every box the read looks at,
// each drawn piece outside every field's own box, control and choice and outside every live region — the
// reason a page writes under a value made of several fields (which share one box, so none has a box of
// its own) or under a group of buttons that are no fields.
const zcOutsidePieces = (scopes, records, request) => {
  const apart = new Set(zcLiveRegions(request));
  for (const record of records) {
    const box = zcFieldBox(record, request);
    if (box) apart.add(box);
    apart.add(record.el);
    for (const choice of record.choices) if (choice.el) apart.add(choice.el);
  }
  const found = [];
  for (const scope of scopes) {
    for (const piece of zcPieces(scope, request, request.outsideCap)) {
      let held = false;
      for (let up = piece.node.parentElement; up && !held; up = up.parentElement) held = apart.has(up);
      if (!held) found.push(piece);
    }
  }
  return found;
};
// What the page shows about each field now, to tell later what a write or a press brought: per field
// (by handle) the keys of the pieces of text in the box around it, the keys of every live region's text,
// and the keys of the text that stands beside no single field.
const zcTextBefore = (read, request) => {
  const groups = {};
  for (const record of read.records) {
    const box = zcFieldBox(record, request);
    if (box) groups[record.handle] = zcPieces(box, request).map((piece) => piece.key);
  }
  const live = zcLiveRegions(request).flatMap((region) => zcPieces(region, request).map((piece) => piece.key));
  const outside = zcOutsidePieces(read.scopes, read.records, request).map((piece) => piece.key);
  return { groups, live, outside };
};
// Whether a piece of text is the field's own words: inside the control itself, or the field's name,
// value, placeholder, note or one of its choices said again — whole words in the same order, so the
// value a page echoes beside the field it was written to is the field's, not the page's.
const zcFieldsOwnPiece = (record, piece) => {
  if (record.el.contains(piece.node)) return true;
  const said = " " + zcFold(piece.text) + " ";
  return [record.label, record.placeholder, record.note, typeof record.value === "boolean" ? ""
    : Array.isArray(record.value) ? record.value.join(" ") : record.value,
  ...record.choices.map((choice) => choice.words)].some((words) => words && (" " + zcFold(words) + " ").includes(said));
};
// What a write or a press brought, against what the page showed before it (`before`, `zcTextBefore`'s
// answer): per field, the words that stand new in the box around it — never the field's own words, a
// number that only counts, or the words the page tied to the field as its error, which the field says
// itself — and, beside no field, the words new in a live region, and the words new in the form that stand
// beside no single field (`outside`). `quiet` are the fields whose box holds no words but their own: what
// a page that marks one invalid says nothing of.
const zcFresh = (records, before, request, scopes) => {
  const byHandle = new Map();
  const quiet = new Set();
  const taken = new Set();
  const words = (piece) => /\p{L}/u.test(piece.text);
  for (const record of records) {
    const known = before.groups && before.groups[record.handle];
    const box = known ? zcFieldBox(record, request) : null;
    if (!box) continue;
    const said = zcFold(record.error);
    const texts = [];
    let stands = false;
    for (const piece of zcPieces(box, request)) {
      if (taken.has(piece.node) || !words(piece) || zcFieldsOwnPiece(record, piece)) continue;
      if (known.includes(piece.key)) { stands = true; continue; }
      taken.add(piece.node);
      if (said && said.includes(zcFold(piece.text))) continue;
      texts.push(zcWords(piece.text, request.wordCap));
    }
    if (texts.length) byHandle.set(record.handle, texts.slice(0, request.freshCap));
    else if (!stands) quiet.add(record.handle);
  }
  const alerts = [];
  const seen = new Set(before.live || []);
  for (const region of zcLiveRegions(request)) {
    for (const piece of zcPieces(region, request)) {
      if (seen.has(piece.key) || taken.has(piece.node) || !words(piece)) continue;
      taken.add(piece.node);
      alerts.push(zcWords(piece.text, request.wordCap));
    }
  }
  const outside = [];
  const stood = new Set(before.outside || []);
  if (before.outside) {
    for (const piece of zcOutsidePieces(scopes, records, request)) {
      if (stood.has(piece.key) || taken.has(piece.node) || !words(piece)) continue;
      taken.add(piece.node);
      outside.push(zcWords(piece.text, request.wordCap));
    }
  }
  return { byHandle, quiet, alerts: alerts.slice(0, request.freshCap), outside: outside.slice(0, request.freshCap) };
};
// A value split across several fields — an hour beside a minute, the boxes of a code — is told by what
// the group the parts stand in is called. The parts stand side by side: two or more fields that are direct
// children of one box, which holds no other field, each named only by its own short words (an ARIA label
// with no label of the page beside it, or a placeholder). Each takes the caption in front of its words
// (`<caption> — <words>`) unless they already hold it. The caption is the name of the group around the
// parts — a fieldset's legend, ARIA's name for a group — when the group holds nothing but these parts, else
// the words before the first of them. A star the page put on the caption stays with the parts.
const zcPartCaptions = (records, request) => {
  const edge = /^[\s*＊]+|[\s*＊]+$/g;
  const done = new Set();
  for (const record of records) {
    if (!record.short || record.kind === "chips" || done.has(record)) continue;
    const box = record.el.parentElement;
    if (!box || box.matches("body, form, [role=form], dialog, [role=dialog], main")) continue;
    const held = records.filter((other) => box.contains(other.el));
    if (held.length < 2 || held.some((other) => !other.short || other.kind === "chips" || other.el.parentElement !== box)) continue;
    for (const part of held) {
      done.add(part);
      part.groups = (part.groups || []).concat([held]);
    }
    zcJoints(held, request);
    let name = "";
    for (let up = box, level = 0; up && level <= request.captionDepth; up = up.parentElement, level += 1) {
      if (up.matches("body, form, [role=form], dialog, [role=dialog], main")) break;
      if (!up.matches("fieldset, [role=group]")) continue;
      const called = zcGroupName(up);
      if (!called) continue;
      if (records.every((other) => !up.contains(other.el) || held.includes(other))) name = called;
      break;
    }
    if (!name) name = zcCaption(held[0].el, request);
    const said = String(name).replace(/\s+/g, " ").trim();
    const lead = said.replace(edge, "").trim();
    if (!lead) continue;
    const star = /[*＊]/.test(said.replace(lead, ""));
    for (const part of held) {
      const own = String(part.label).trim();
      if (!own || zcFold(own).includes(zcFold(lead))) continue;
      part.label = lead + " — " + own + (star && !/[*＊]\s*$/.test(own) ? " *" : "");
    }
  }
};
// ---- what the read says is secret, whole ----
// A password field is secret by the platform's own facts (the one helper `zcSecretField`). The read adds what stands beside it: a one-time code — by the platform's mark
// (autocomplete one-time-code) or, on a page that marks nothing, by its shape (a numeric box of four to eight characters) together with the words the page itself gives it; a row of
// four or more single-character numeric boxes is one code; a payment card's number and security code — by the platform's marks (autocomplete cc-number, cc-csc, cc-exp, cc-exp-month, cc-exp-year)
// or, on a page that marks nothing, by the short words the page gives the field itself (card number, CVC, CVV, security code — in two languages); and the parts of one value are all secret when
// one of them is. A secret field's value is never read.
const zcOneTimeWords = /one[\s-]?time|\botp\b|verification|security\s*code|\bsms\b|인증/i;
const zcCardMarks = zcSecretAutocomplete.filter((mark) => mark.startsWith("cc-"));
const zcCardWords = /\bcard[\s_-]*(?:number|no\b)|\bcv[cv]2?\b|security[\s_-]*code|카드[\s_-]*번호|보안[\s_-]*코드/i;
// A payment card's expiry date is secret as its number is (t-41720, 2026-10-06): by the platform's marks above, or by its own words — expiry, expiration,
// valid thru, MM/YY, 유효기간, 만료 — when it stands in the form that holds the card's number or security code; a coupon's or a passport's expiry stands in
// no such form. A select (the month, the year) is such a field too: its options are the page's words and stay readable, its choice is not.
const zcExpiryWords = /\bexp(?:iry|iration|ires|ire)?\b|valid\s*(?:thru|through|until|till|to)\b|\bmm\s*\/\s*yy(?:yy)?\b|유효\s*기간|만료/i;
const zcCardScope = (el) => el.closest("form, [role=form], dialog, [role=dialog]") || el.ownerDocument.body;
const zcTextual = (record) => ["text", "tel", "number", "password", "email", "search", "url", "textarea"].includes(record.kind);
const zcSecretParts = (records) => {
  const hide = (record) => {
    record.masked = true;
    record.value = "";
  };
  const wordsOf = (record) => [record.label, record.placeholder, record.caption, record.el.getAttribute("aria-label"), record.el.getAttribute("name"), record.el.id].join(" ");
  // The words of a card's field are the field's own: its label, placeholder, aria-label, name and id — a caption above a whole section is no word of one field.
  const ownWords = (record) => [record.label, record.placeholder, record.el.getAttribute("aria-label"), record.el.getAttribute("name"), record.el.id].join(" ");
  const numeric = (record) => record.el.inputMode === "numeric" || record.kind === "tel";
  for (const record of records) {
    if (record.masked || !zcTextual(record) || zcFormTag(record.el) !== "input") continue;
    const marks = String(record.el.getAttribute("autocomplete") || "").toLowerCase().split(/\s+/);
    const marked = marks.includes("one-time-code") || marks.some((mark) => zcCardMarks.includes(mark));
    const shaped = numeric(record) && record.maxLength !== null && record.maxLength >= 4 && record.maxLength <= 8 && zcOneTimeWords.test(wordsOf(record));
    const carded = zcCardWords.test(ownWords(record));
    if (marked || shaped || carded) hide(record);
  }
  // The forms that hold a card's number or security code, by the marks and words above — and in them, the card's expiry: an input or a select whose own words say so.
  const cardForms = new Set(records.filter((record) => record.masked && zcFormTag(record.el) === "input"
    && (String(record.el.getAttribute("autocomplete") || "").toLowerCase().split(/\s+/).some((mark) => mark === "cc-number" || mark === "cc-csc") || zcCardWords.test(ownWords(record))))
    .map((record) => zcCardScope(record.el)));
  for (const record of records) {
    if (record.masked || !(zcTextual(record) || record.kind.startsWith("select")) || !["input", "select"].includes(zcFormTag(record.el))) continue;
    if (zcExpiryWords.test(ownWords(record)) && cardForms.has(zcCardScope(record.el))) hide(record);
  }
  const groups = [...new Set(records.flatMap((record) => record.groups || []))];
  for (const group of groups) {
    if (group.length >= 4 && group.every((one) => zcTextual(one) && one.maxLength === 1 && numeric(one))) group.forEach(hide);
  }
  for (let again = true; again;) {
    again = false;
    for (const group of groups) {
      if (!group.some((one) => one.masked)) continue;
      for (const one of group) {
        if (!one.masked && zcTextual(one) && zcFormTag(one.el) === "input") {
          hide(one);
          again = true;
        }
      }
    }
  }
};
// The elements the read says are secret, once for a script run: a fill writes and reads back by handle, and a handle's own record knows only the element's own facts.
let zcSecretEls = null;
const zcSecretSet = (request, read = null) => {
  if (read) zcSecretEls = new Set(read.records.filter((record) => record.masked).map((record) => record.el));
  if (!zcSecretEls) zcSecretEls = new Set(zcFormFields(request).records.filter((record) => record.masked).map((record) => record.el));
  return zcSecretEls;
};
// Whether two elements stand next to each other in one box: no drawn element between them.
const zcNeighbours = (a, b) => {
  const [first, last] = a.compareDocumentPosition(b) & Node.DOCUMENT_POSITION_FOLLOWING ? [a, b] : [b, a];
  for (let at = first.nextElementSibling; at && at !== last; at = at.nextElementSibling) {
    if (!at.matches("script, style, template") && zcDrawn(at)) return false;
  }
  return true;
};
// The field a button stands beside, by its place: the one field in the nearest box around the button that
// holds a field at all, when the button and the field are next to each other in it — or the button is inside the
// field's own element. A box with two fields, a form, a dialog, or a button set apart from its field by other
// elements says none.
const zcFieldBeside = (button, records, request) => {
  let side = button;
  let box = button.parentElement;
  for (let level = 0; box && level < request.captionDepth; level += 1) {
    if (box.matches("body, form, [role=form], dialog, [role=dialog], main")) return null;
    const held = [];
    for (const record of records) {
      if (!box.contains(record.el)) continue;
      held.push(record);
      if (held.length > 1) return null;
    }
    if (held.length === 1) {
      const [record] = held;
      if (record.el.contains(button)) return record;
      let there = record.el;
      while (there.parentElement && there.parentElement !== box) there = there.parentElement;
      return there.parentElement === box && zcNeighbours(side, there) ? record : null;
    }
    side = box;
    box = box.parentElement;
  }
  return null;
};
// ---- a date, picked on the page's own calendar ----
// The months' names the platform knows for the page's language and English,
// longest first — no table of names of our own.
const zcMonthNames = () => {
  const names = [];
  for (const lang of [document.documentElement.lang, navigator.language, "en"].filter(Boolean)) {
    for (const month of ["long", "short"]) {
      try {
        const said = new Intl.DateTimeFormat(lang, { month, timeZone: "UTC" });
        for (let at = 0; at < 12; at += 1) names.push([zcFold(said.format(new Date(Date.UTC(2000, at, 1)))), at + 1]);
      } catch (_) {}
    }
  }
  return names.filter(([name]) => name && !/^\d+$/.test(name)).sort((a, b) => b[0].length - a[0].length);
};
// The month a calendar's heading shows: a four-digit year, and beside it the
// month's number or its name.
const zcMonthIn = (text) => {
  const words = zcFold(text);
  const year = (words.match(/\d{4}/) || [])[0];
  if (!year) return null;
  const rest = " " + words.replace(year, " ") + " ";
  const number = rest.match(/\D(\d{1,2})\D/);
  if (number && Number(number[1]) >= 1 && Number(number[1]) <= 12) return [Number(year), Number(number[1])];
  const named = zcMonthNames().find(([name]) => rest.includes(name));
  return named ? [Number(year), named[1]] : null;
};
// The day a cell of a month stands for: its own words are a day's number, or — a cell that says something else beside it (what is left to book) —
// the number alone in one of its parts. The cheap words first: a cell is judged by its text, and only a table cell, a grid cell or a cell that
// carries a date is read as it is drawn.
const zcDayNumber = (cell) => {
  const own = String(cell.textContent || "").trim();
  if (/^\d{1,2}$/.test(own)) return Number(own);
  if (own.length > 40) return null;
  for (const part of cell.children) {
    const said = String(part.textContent || "").trim();
    if (/^\d{1,2}$/.test(said)) return Number(said);
  }
  if (cell.matches("td, [role=gridcell], [data-date]")) {
    const drawn = zcFold(cell.innerText || "");
    if (/^\d{1,2}$/.test(drawn)) return Number(drawn);
  }
  return null;
};
// The drawn cells whose own words are a day's number, innermost first.
const zcDayCells = (doc) => [...doc.querySelectorAll(request.days.join(","))]
  .filter((cell) => zcDayNumber(cell) !== null && zcDrawn(cell) && !cell.querySelector(request.days.join(",")));
// The calendars a page shows: the closest box around a month of day cells,
// each with the month its heading shows — the box's own name, else the
// first words above its days that read as a year and a month.
const zcCalendars = (doc) => {
  const cells = zcDayCells(doc);
  const grids = [];
  for (const cell of cells) {
    if (grids.some((grid) => grid.box.contains(cell))) continue;
    let box = cell.parentElement;
    while (box && box !== doc.body && cells.filter((other) => box.contains(other)).length < request.monthDays) {
      box = box.parentElement;
    }
    if (!box || box === doc.body) continue;
    grids.push({ box, cells: cells.filter((other) => box.contains(other)) });
  }
  for (const grid of grids) {
    grid.month = zcMonthIn(grid.box.getAttribute("aria-label") || "");
    grid.root = grid.box;
    let near = grid.box;
    for (let level = 0; !grid.month && near && level < request.captionDepth; level += 1) {
      const walker = doc.createTreeWalker(near, NodeFilter.SHOW_TEXT);
      for (let node = walker.nextNode(); node && !grid.month; node = walker.nextNode()) {
        if (grid.cells.some((cell) => cell.contains(node))) continue;
        const holder = node.parentElement;
        const around = holder && String(holder.textContent || "").length <= request.wordCap ? holder.textContent : "";
        const said = zcMonthIn(node.nodeValue) || zcMonthIn(around);
        if (said) {
          grid.month = said;
          grid.heading = holder;
          grid.root = near;
        }
      }
      near = near.parentElement;
    }
    // A calendar with no heading to read keeps its controls beside its days.
    if (!grid.month && grid.box.parentElement) grid.root = grid.box.parentElement;
  }
  return grids;
};
// The dialog a button opens when it says it opens one (`aria-haspopup="dialog"`): the one it controls, else the only dialog in the nearest box around it that holds one —
// shut or open. Null when the page ties none to it.
const zcDialogOf = (el, request) => {
  if (String(el.getAttribute("aria-haspopup") || "").trim().toLowerCase() !== "dialog") return null;
  const doc = el.ownerDocument;
  for (const id of String(el.getAttribute("aria-controls") || "").split(/\s+/).filter(Boolean)) {
    const owned = doc.getElementById(id);
    if (owned) return owned;
  }
  for (let box = el.parentElement, level = 0; box && level < request.captionDepth; level += 1, box = box.parentElement) {
    if (box.matches("body, form, [role=form], main")) return null;
    const dialogs = [...box.querySelectorAll("[role=dialog], dialog")].filter((one) => !one.contains(el));
    if (dialogs.length === 1) return dialogs[0];
    if (dialogs.length > 1) return null;
  }
  return null;
};
// A button that opens a dialog, as a fill's target: a date is given to it, and the dialog is opened and its calendar paged to press the day.
const zcDialogRecord = (el, request) => zcDialogOf(el, request) ? { el, kind: "dialog", dialog: true, choices: [], value: "", error: "", required: false,
  disabled: zcOff(el), readOnly: false, masked: false, maxLength: null, placeholder: "", note: "", handle: zcHandleOf(el),
  label: zcWords(zcMarkName(el), request.wordCap), caption: "" } : null;
// A field the page keeps from being typed in is filled from a window a button opens (a pick from a list the page searches): the one button that stands beside it,
// else the one beside the read-only field next to it in the page's order — read-only fields that follow one another are one value picked together. Two next
// to it that are opened by different buttons name none.
const zcOpeners = (records, actions) => {
  const own = new Map();
  for (const record of records) {
    if (!record.readOnly) continue;
    const found = actions.filter((action) => action.beside === record.handle && !action.disabled);
    if (found.length === 1) own.set(record, found[0]);
  }
  records.forEach((record, at) => {
    if (!record.readOnly) return;
    let opener = own.get(record) || null;
    if (!opener) {
      const near = [records[at - 1], records[at + 1]].filter((one) => one && one.readOnly && own.has(one));
      const openers = new Set(near.map((one) => own.get(one)));
      if (openers.size === 1) opener = [...openers][0];
    }
    if (opener) record.opens = { handle: opener.handle, label: opener.label };
  });
};
// Every field the page draws, in its order, frames after the page, and the
// buttons that stand with them. With `before` — what the page showed before a write or a press —
// each field also says what stands new beside it, and the read says the notices the page's live
// regions made.
const zcFormFields = (request, before = null) => {
  const docs = zcDocs(request);
  const records = [];
  const seen = new Set();
  let more = 0;
  for (const { doc, prefix } of docs.open) {
    const found = [...doc.querySelectorAll(request.controls.join(","))];
    // A row of chips and a count between two buttons are fields no control selector names: they stand where they do in the page.
    const rows = zcChipRows(doc, request).filter((row) => !found.includes(row)).concat(zcSteppers(doc, request).filter((box) => !found.includes(box)));
    if (rows.length) {
      found.push(...rows);
      found.sort((a, b) => (a === b ? 0 : a.compareDocumentPosition(b) & Node.DOCUMENT_POSITION_FOLLOWING ? -1 : 1));
    }
    for (const el of found) {
      if (!zcShown(el)) continue;
      const record = zcRead(el, request);
      if (!record) continue;
      record.handle = prefix + record.handle;
      if (seen.has(record.handle)) continue;
      seen.add(record.handle);
      if (records.length >= request.fieldCap) {
        more += 1;
        continue;
      }
      records.push(record);
    }
  }
  zcNumberRuns(records, request);
  zcPartCaptions(records, request);
  zcTellApart(records);
  zcSecretParts(records);
  const scopes = new Set(records.map((record) => record.el.closest(request.scopes.join(","))
    || record.el.ownerDocument.body));
  // A step with no field of its own — a review, a confirmation, a modal that asks yes or no — still
  // has its buttons: the drawn forms, dialogs and main regions that hold no field and stand in no
  // box a field stands in are read for them too, and a page with none of these is read whole.
  for (const { doc } of docs.open) {
    for (const box of doc.querySelectorAll(request.scopes.join(","))) {
      if (!zcDrawn(box) || [...scopes].some((scope) => scope === box || scope.contains(box) || box.contains(scope))) continue;
      scopes.add(box);
    }
  }
  if (!scopes.size) for (const { doc } of docs.open) if (doc.body) scopes.add(doc.body);
  // A frame's page is small and is read whole: the buttons of an embedded page — a search's results drawn beside its form — are all of its step.
  for (const { doc } of docs.open.slice(1)) if (doc.body) scopes.add(doc.body);
  const actions = [];
  const named = new Set();
  const pressed = [];
  // The buttons of a row of chips are that field's options, not buttons — and so are the options of a group of
  // radios the page draws with buttons.
  const chipped = new Set(records.flatMap((record) => record.members || []));
  // The days of a calendar the page draws are one thing, not a button each: sixty of them would push the buttons around them (an arrow, the one that applies a range) out of a read.
  const calendarDays = new Set(docs.open.flatMap(({ doc }) => zcCalendars(doc).flatMap((grid) => grid.cells)));
  const owned = new Set(records.flatMap((record) => (record.kind === "radio" ? record.choices.map((choice) => choice.el) : [])));
  for (const { doc, prefix } of docs.open) {
    for (const el of doc.querySelectorAll(request.actions.join(","))) {
      if (actions.length >= request.actionCap) break;
      if (!zcDrawn(el) || zcFormRole(el) === "combobox" || zcListButton(el) || chipped.has(el) || owned.has(el) || calendarDays.has(el)) continue;
      if (![...scopes].some((scope) => scope.contains(el))) continue;
      const label = zcWords(zcMarkName(el), request.wordCap);
      const handle = prefix + zcHandleOf(el);
      if (!label || named.has(handle)) continue;
      named.add(handle);
      pressed.push(el);
      const action = { handle, label, disabled: zcOff(el) };
      if (zcIsSubmit(el)) action.submit = true;
      const beside = zcFieldBeside(el, records, request);
      if (beside) action.beside = beside.handle;
      const dialog = zcDialogOf(el, request);
      if (dialog) action.dialog = zcWords(zcNameOf(dialog) || "", request.wordCap);
      actions.push(action);
    }
  }
  zcOpeners(records, actions);
  const unknowns = zcUnknowns(records, pressed, scopes, docs, request);
  const scrollBoxes = zcScrollBoxes(records, scopes, docs, request);
  // The form's fingerprint: every field's handle, kind and words, in order —
  // never a value, which a fill is there to change.
  const print = zcDigest(records.map((record) => [record.handle, record.kind, zcFold(record.label)]
    .join("\u001f")).join("\u001e"));
  const fresh = before ? zcFresh(records, before, request, [...scopes]) : null;
  return { records, scopes: [...scopes], fields: records.map((record) => zcFieldOut(record, request, fresh)), actions,
    more, sealed: docs.sealed, print, unknowns, scrollBoxes, alerts: fresh ? fresh.alerts : [],
    outside: fresh ? fresh.outside : [] };
};
"##;

/// The `fields` read: every field and its buttons, in one synchronous pass
/// that writes nothing.
pub(crate) const BROWSER_FIELDS_BODY: &str = r#"
const read = zcFormFields(request);
return zcEncode({ ok: true, value: { fields: read.fields, actions: read.actions, more: read.more,
  sealedFrames: read.sealed, fingerprint: read.print, unknowns: read.unknowns, scrollBoxes: read.scrollBoxes } }, request.answerCap);
"#;

/// What a read of the whole page leaves out of its text: every field, as
/// `fields` reads them, and the buttons and links that show no words, each by
/// the name a press by words takes (`zcNamed`, whose helpers it stands on).
pub(crate) const BROWSER_ASIDE_BODY: &str = r#"
const read = zcFormFields(request);
const wordless = new Map();
for (const el of zcRoots().flatMap((root) => [...root.querySelectorAll(request.markable.join(","))])) {
  if (/^(textbox|combobox|searchbox|checkbox|radio)$/.test(zcMarkRole(el)) || zcKey(el.innerText)) continue;
  if (el.matches("textarea, select, input:not([type=button], [type=submit], [type=reset], [type=image], [type=checkbox], [type=radio])")) continue;
  const name = zcWords(zcMarkName(el), request.labelCap);
  if (zcKey(name) && zcInReach(el)) wordless.set(name, (wordless.get(name) || 0) + 1);
}
// A picture that is no control and carries words: a formula, a chart, an answer
// drawn as an image. It is told with the last words drawn before it, for a page
// that writes "Result:" over a picture has the answer in the picture.
const before = (el) => {
  const root = el.getRootNode(), walk = document.createTreeWalker(root.body || root, NodeFilter.SHOW_TEXT);
  walk.currentNode = el;
  for (let step = 0, node; step < 40 && (node = walk.previousNode()); step += 1) {
    if (node.nodeValue.trim() && node.parentElement && zcVisible(node.parentElement)) return zcWords(node.nodeValue, request.labelCap);
  }
  return "";
};
const pictures = [];
for (const el of zcRoots().flatMap((root) => [...root.querySelectorAll("img[alt], [role=img][aria-label]")])) {
  if (pictures.length === request.pictureCount) break;
  const words = zcWords(el.getAttribute("alt") || el.getAttribute("aria-label") || "", request.pictureCap);
  if (zcKey(words) && zcVisible(el) && !el.closest(request.markable.join(","))) pictures.push({ after: before(el), words });
}
return zcEncode({ ok: true, value: { fields: read.fields, more: read.more, fingerprint: read.print, actions: read.actions, pictures,
  wordless: [...wordless].map(([name, times]) => ({ name, times })) } }, request.answerCap);
"#;

/// What `fill` writes with, page side — standing on the form helpers: each
/// entry of a bundle written in its order — words through the platform's
/// own value setter and the input and change events a page's code listens
/// to, a choice and a checkbox by a press on the choice itself, a dropdown
/// the page draws by opening it and pressing the option whose words are the
/// value, a date the page keeps from being typed by pressing the day of its
/// picker that carries the date's numbers — then every written field read
/// back by the read the agent was shown, and what the form still wants
/// (`zcFill`). A secret is never written (`type --value-stdin` is its road)
/// and a file is the person's turn.
pub(crate) const BROWSER_FILL_HELPERS: &str = r#"
const zcGroups = (text) => (String(text).match(/\d+/g) || []).map(Number);
const zcPad = (number, width) => String(number).padStart(width, "0");
const zcYear = (number) => /^\d{4}$/.test(String(number));
// A date or a time as HTML's own inputs take it, from however it was written.
const zcAsKind = (kind, asked) => {
  const groups = zcGroups(asked);
  if (kind === "date" && groups.length === 3 && zcYear(groups[0])) {
    return zcPad(groups[0], 4) + "-" + zcPad(groups[1], 2) + "-" + zcPad(groups[2], 2);
  }
  if (kind === "month" && groups.length === 2 && zcYear(groups[0])) {
    return zcPad(groups[0], 4) + "-" + zcPad(groups[1], 2);
  }
  if (kind === "time" && (groups.length === 2 || groups.length === 3)) {
    return groups.map((number) => zcPad(number, 2)).join(":");
  }
  return String(asked);
};
// Whether a field holds what was asked: the same words, or — for a value a
// page dresses as it is typed (a phone number's dashes, a date's dots) —
// the same digits, or the same numbers.
const zcDressed = (text) => /^[\d\s()+\-./:]*$/.test(text);
const zcSame = (asked, now) => {
  if (typeof asked === "boolean" || typeof now === "boolean") return asked === now;
  const a = zcFold(asked), b = zcFold(now);
  if (a === b) return true;
  if (!a || !zcDressed(a) || !zcDressed(b)) return false;
  const digits = (text) => text.replace(/\D/g, "");
  if (digits(a) && digits(a) === digits(b)) return true;
  const groups = zcGroups(a);
  return groups.length > 0 && groups.join(",") === zcGroups(b).join(",");
};
// The choice whose words (or value) are the asked value: the exact one,
// else the only one that is the same in numbers, holds the words, or is
// held by them.
const zcPick = (choices, asked) => {
  const want = zcFold(asked);
  if (!want) return null;
  const exact = choices.find((c) => zcFold(c.words) === want || (c.value && zcFold(c.value) === want));
  if (exact) return exact;
  const one = (list) => (list.length === 1 ? list[0] : null);
  // An item made of lines (a main line and a note) whose one line is the asked words: the items that only hold them are not it.
  const line = one(choices.filter((c) => (c.parts || []).some((part) => zcFold(part) === want)));
  if (line) return line;
  // A number asked of choices that dress their numbers in words ("4" of
  // "4일", "04" of "4 Dec") is the one choice holding just those numbers.
  const numbers = zcDressed(want) ? zcGroups(want).join(",") : "";
  return one(choices.filter((c) => zcSame(asked, c.words) || (c.value && zcSame(asked, c.value))))
    || (numbers && one(choices.filter((c) => zcGroups(c.words).join(",") === numbers)))
    || one(choices.filter((c) => zcFold(c.words).includes(want)))
    || one(choices.filter((c) => zcFold(c.words) && want.includes(zcFold(c.words))));
};
const zcFlag = (asked) => {
  if (typeof asked === "boolean") return asked;
  const word = zcFold(asked);
  if (request.on.includes(word)) return true;
  if (request.off.includes(word)) return false;
  return null;
};
const zcEvent = (el, type, init) => {
  const view = el.ownerDocument.defaultView || window;
  const Made = type === "input" && typeof view.InputEvent === "function" ? view.InputEvent : view.Event;
  el.dispatchEvent(new Made(type, Object.assign({ bubbles: true, composed: true }, init || {})));
};
// A press as a person's pointer makes one — down, up, click — for the
// widgets that open on the down and the ones that act on the click.
const zcPress = (el) => {
  const view = el.ownerDocument.defaultView || window;
  const at = { bubbles: true, cancelable: true, composed: true, view, button: 0 };
  const Pointer = typeof view.PointerEvent === "function" ? view.PointerEvent : view.MouseEvent;
  el.dispatchEvent(new Pointer("pointerdown", at));
  el.dispatchEvent(new view.MouseEvent("mousedown", at));
  el.dispatchEvent(new Pointer("pointerup", at));
  el.dispatchEvent(new view.MouseEvent("mouseup", at));
  el.click();
};
// The platform's own value setter — past a page's code that wraps `value`
// on the element (a controlled input), in the element's own realm.
const zcValueSetter = (el) => {
  for (let proto = Object.getPrototypeOf(el); proto; proto = Object.getPrototypeOf(proto)) {
    const held = Object.getOwnPropertyDescriptor(proto, "value");
    if (held && held.set) return held.set;
  }
  return null;
};
const zcWriteText = (el, text, leave) => {
  el.focus({ preventScroll: true });
  if (["input", "textarea"].includes(zcFormTag(el))) {
    const setter = zcValueSetter(el);
    if (setter) setter.call(el, text); else el.value = text;
  } else {
    el.textContent = text;
  }
  zcEvent(el, "input", { data: text, inputType: "insertReplacementText" });
  zcEvent(el, "change");
  if (leave) el.blur();
};
// ---- a date, written the way the field takes it ----
// The asked date as [year, month, day], when it is one (year first).
const zcDateOf = (asked) => {
  const groups = zcGroups(asked);
  return groups.length === 3 && zcYear(groups[0]) ? groups : null;
};
// The form a field shows its dates in, from its own placeholder or title:
// a year, a month and a day token (YYYY / YY, MM / M, DD / D, either case)
// with whatever stands between them — "YYYY.MM.DD", "mm/dd/yyyy". What leads up
// to it ("예) ") is not its, nor are the brackets round a part that may be left
// out ("YYYY[-MM[-DD]]", arxiv.org).
const zcDateTokens = /y{2,4}|m{1,2}|d{1,2}/gi;
const zcDateFormat = (el) => {
  for (const hint of [el.getAttribute("placeholder"), el.getAttribute("aria-placeholder"), el.getAttribute("title")]) {
    const shown = String(hint || "");
    const tokens = shown.match(zcDateTokens) || [];
    const kinds = new Set(tokens.map((token) => token[0].toLowerCase()));
    if (tokens.length === 3 && kinds.size === 3) return shown.slice(shown.search(zcDateTokens)).replace(/[[\](){}]/g, "");
  }
  return null;
};
const zcInFormat = (format, [year, month, day]) => format.replace(zcDateTokens, (token) => {
  const kind = token[0].toLowerCase();
  if (kind === "y") return token.length === 2 ? zcPad(year % 100, 2) : zcPad(year, 4);
  const number = kind === "m" ? month : day;
  return token.length === 2 ? zcPad(number, 2) : String(number);
});
// The day of a calendar showing that month: its run of days runs from its
// first "1" to the day before the next — the days of the months around it
// it also draws are outside the run — and an off day is no choice.
const zcDayIn = (grid, day) => {
  const numbers = grid.cells.map(zcDayNumber);
  const first = numbers.indexOf(1);
  if (first < 0) return null;
  let end = numbers.indexOf(1, first + 1);
  if (end < 0) end = numbers.length;
  const at = numbers.slice(first, end).indexOf(day);
  if (at < 0) return null;
  const cell = grid.cells[first + at];
  return zcOff(cell) || cell.disabled ? null : cell;
};
// What a control says it is beyond the words it draws: its ARIA name or
// title, an input button's value, and the names of the picture it is drawn
// with — an image's alt, an svg's title, a part's ARIA name.
const zcSaysItIs = (el) => {
  const parts = [...el.querySelectorAll("img[alt], svg title, [aria-label]")]
    .map((part) => part.getAttribute("alt") || part.getAttribute("aria-label") || part.textContent);
  return zcFold([zcNameOf(el), zcFormTag(el) === "input" ? el.value : "", ...parts].join(" "));
};
// A press the window leaves to a person — a payment, a transfer, a deletion,
// a send or a submit (`request.holds`, the one table of them) — is never made
// on a guess. A pager is learnt by pressing it, so a control that says it is
// one of those is no pager candidate.
const zcHeld = (el) => {
  const says = zcFolded(zcSaysItIs(el));
  return request.holds.some((word) => says.includes(word));
};
// A control that says in its own markup it submits its form — `type="submit"`
// on a button or an input, an input of type image — is no pager, whatever it is
// named: pressed on a guess it would send the form. A button with no type at
// all is still a candidate (calendar libraries draw their pagers so).
const zcSubmits = (el) => {
  const type = String(el.getAttribute("type") || "").toLowerCase();
  return type === "submit" || (zcFormTag(el) === "input" && type === "image");
};
// The controls that page a calendar: the drawn buttons around its heading
// that are no day, say no words (an arrow, an icon), submit nothing and name
// no press that cannot be taken back — and which way each pages is learnt by
// pressing it and reading the heading again.
const zcPagers = (grid) => {
  const around = (box) => [...box.querySelectorAll(request.actions.join(","))]
    .filter((button) => zcDrawn(button) && !zcOff(button) && !grid.cells.includes(button)
      && !grid.cells.some((cell) => button.contains(cell) || cell.contains(button))
      && !/[\p{L}\p{N}]/u.test(String(button.innerText || button.textContent || ""))
      && !zcSubmits(button) && !zcHeld(button));
  // A calendar of months side by side keeps its arrows in the box around the months, not in each: the boxes around the heading's box are
  // searched a box at a time, up to a dialog, a form or the page, until some control pages it.
  let box = grid.root, found = around(box);
  for (let level = 0; !found.length && box.parentElement && level < request.captionDepth; level += 1) {
    if (box.matches("body, form, [role=form], main") || box.matches("[role=dialog], dialog")) break;
    box = box.parentElement;
    found = around(box);
  }
  return found;
};
const zcMonthNumber = ([year, month]) => year * 12 + month;
// The calendars nearest a field — those sharing the deepest box with it —
// and how deep that box is: a calendar another field left open is not this
// field's.
const zcDepth = (node) => {
  let depth = 0;
  for (; node; node = node.parentElement) depth += 1;
  return depth;
};
const zcNearest = (grids, el) => {
  const around = new Set();
  for (let node = el; node; node = node.parentElement) around.add(node);
  const depths = grids.map((grid) => {
    let shared = grid.box;
    while (shared && !around.has(shared)) shared = shared.parentElement;
    return zcDepth(shared);
  });
  const best = Math.max(0, ...depths);
  return { grids: grids.filter((_, at) => depths[at] === best), depth: best };
};
// Page a calendar to the asked month and press its day; "" when pressed,
// else what the page shows of the calendar for the agent to finish by hand.
// A field the page keeps from being typed in that takes a date: the day of
// the picker it opens whose own words (its name, title, data) carry the
// asked date's numbers in a date's order.
const zcHasDate = (words, want) => {
  const groups = zcGroups(words);
  const [year, month, day] = want;
  const orders = [[year, month, day], [month, day, year], [day, month, year]];
  return orders.some((order) => groups.some((_, at) =>
    order.every((number, step) => groups[at + step] === number)));
};
const zcDays = (el, want) => {
  const found = [];
  for (const day of el.ownerDocument.querySelectorAll(request.days.join(","))) {
    if (day === el || day.contains(el) || !zcDrawn(day) || zcOff(day)) continue;
    const words = request.dayWords.map((name) => String(day.getAttribute(name) || "")).join(" ");
    if (zcHasDate(words, want)) found.push(day);
  }
  return found.filter((day) => !found.some((other) => other !== day && day.contains(other)));
};
// What a calendar shows the agent when the fill could not pick its day: the
// heading's words and month, the controls that may page it, the box of its
// days — enough to finish it in a few presses.
const zcWidget = (grids) => {
  const grid = grids.find((each) => each.month) || grids[0];
  if (!grid) return null;
  return { heading: zcWords(grid.heading ? grid.heading.textContent : "", request.wordCap),
    month: grid.month ? grid.month[0] + "-" + zcPad(grid.month[1], 2) : "",
    pagers: zcPagers(grid).map(zcHandleOf), days: zcHandleOf(grid.box) };
};
// Pick a date on the page's own calendar: a day that says its whole date
// (its name, title, data) first; else the calendar showing a month, paged
// with its own controls — each learnt by pressing it and reading the
// heading again — to the asked month, and the day of that month pressed.
// Null when a day was pressed, else what the calendar shows — `false` when the page shows none.
const zcPickDate = (record, date) => {
  const el = record.el;
  const doc = el.ownerDocument;
  const near = () => zcNearest(zcCalendars(doc), el);
  // The field's own calendar shares at least the field's own box with it;
  // anything further is opened by pressing the field.
  let found = near();
  // A button that opens a dialog is pressed only while no calendar is drawn: pressed again it may shut the dialog.
  const shut = record.dialog ? !found.grids.length : (!found.grids.length || found.depth < zcDepth(el.parentElement));
  if (shut && !zcDays(el, date).length) {
    zcPress(el);
    found = near();
  }
  let grids = found.grids;
  const whole = zcDays(el, date);
  if (whole.length === 1) {
    zcPress(whole[0]);
    return null;
  }
  const target = zcMonthNumber(date);
  // A calendar draws itself anew on each page, so a pager is known by its
  // handle, not by the element pressed.
  const tried = new Set();
  let toward = null;
  for (let press = 0; press <= request.monthPages; press += 1) {
    const shown = grids.find((grid) => grid.month && zcMonthNumber(grid.month) === target);
    if (shown) {
      const cell = zcDayIn(shown, date[2]);
      if (!cell) return zcWidget(grids) || false;
      zcPress(cell);
      return null;
    }
    const known = grids.find((grid) => grid.month);
    if (!known) return zcWidget(grids) || false;
    const now = zcMonthNumber(known.month);
    const pagers = zcPagers(known);
    const pager = (toward && pagers.find((each) => zcHandleOf(each) === toward))
      || pagers.find((each) => !tried.has(zcHandleOf(each)));
    if (!pager) return zcWidget(grids) || false;
    const handle = zcHandleOf(pager);
    tried.add(handle);
    zcPress(pager);
    grids = near().grids;
    if (!grids.length) {
      // That control closed the calendar: open it again, that one tried.
      zcPress(el);
      grids = near().grids;
      continue;
    }
    const after = grids.find((grid) => grid.month);
    if (!after) return zcWidget(grids) || false;
    const step = zcMonthNumber(after.month) - now;
    toward = step !== 0 && Math.sign(step) === Math.sign(target - now) ? handle : null;
  }
  return zcWidget(grids) || false;
};
// Whether what a field shows is the asked date: its numbers in a date's
// order, or the year, the day and the month's name.
const zcShowsDate = (shown, date) => {
  if (zcHasDate(String(shown), date)) return true;
  const groups = zcGroups(shown);
  const words = zcFold(shown);
  return groups.includes(date[0]) && groups.includes(date[2])
    && zcMonthNames().some(([name, month]) => month === date[1] && words.includes(name));
};
// A date a field shows without its year that says the asked month and day: it may be the asked date, or that
// day of another year — the shown words do not tell.
const zcYearless = (shown, date) => {
  const groups = zcGroups(shown);
  const [, month, day] = date;
  if (groups.length === 2) return (groups[0] === month && groups[1] === day) || (groups[0] === day && groups[1] === month);
  if (groups.length === 1 && groups[0] === day) {
    const words = zcFold(shown);
    return zcMonthNames().some(([name, number]) => number === month && words.includes(name));
  }
  return false;
};
// Whether the page's own state says the asked item is the chosen one: true when the item asked is marked chosen
// (`aria-selected`); undefined otherwise. A mark on another item is no proof the value is another — a page may keep the
// marks of a list where it last drew it (a list drawn each time it opens) — so only the mark on the item asked is taken.
const zcChosen = (record, asked) => {
  const pick = zcPick(record.choices, asked);
  return pick && pick.selected ? true : undefined;
};
// What a box that shows its choice (a button that opens a list, a dropdown the page draws) shows is the page's
// rendering of the choice, not the value: nothing shown is not the asked value, the words of another item shown whole
// say another is chosen; any other words may be the asked item drawn shorter — and a list drawn only while it is open
// leaves no item to compare them with — so the door cannot see which (null).
const zcRendered = (record, pick, now) => {
  if (!now) return false;
  return pick && record.choices.some((choice) => choice !== pick && zcFold(choice.words) === now) ? false : null;
};
// Whether a field holds what was asked: true; false; or null — what it shows differs from the words asked
// and the page's own state does not say whether it is the same value.
const zcHolds = (record, asked) => {
  if (record.kind === "checkbox") return zcFlag(asked) === record.value;
  if (record.kind === "dialog") return null;
  if (record.kind === "stepper") return zcGroups(String(asked))[0] === record.count;
  if (record.kind === "chips") {
    const wanted = zcChipsWanted(record, asked);
    return wanted.missing === undefined && wanted.picks.length === record.choices.filter((choice) => choice.selected).length
      && wanted.picks.every((choice) => choice.selected);
  }
  if (record.suggests) return record.el[zcPickedKey] === zcFold(asked) && zcFold(record.value) !== "";
  const date = record.kind !== "select" && zcDateOf(asked);
  if (date && record.value !== "") {
    if (zcShowsDate(record.value, date)) return true;
    if (zcYearless(record.value, date)) return null;
  }
  if (record.kind === "dropdown") {
    const pick = zcPick(record.choices, asked);
    const now = zcFold(record.value);
    if (!!pick && (now === zcFold(pick.words) || now.startsWith(zcFold(pick.words)))) return true;
    return zcRendered(record, pick, now);
  }
  if (record.kind === "combobox") {
    const open = record.el.getAttribute("aria-expanded") === "true";
    const now = zcFold(record.value);
    if (!open && !!now && (zcSame(asked, record.value) || now.startsWith(zcFold(asked)))) return true;
    if (open) return false;
    if (zcChosen(record, asked) === true) return true;
    return zcListButton(record.el) ? zcRendered(record, zcPick(record.choices, asked), now) : false;
  }
  if (record.choices.length && record.kind !== "combobox") {
    const pick = zcPick(record.choices, asked);
    return pick ? pick.selected : zcSame(asked, record.value);
  }
  return zcSame(zcAsKind(record.kind, asked), record.value);
};
// The options of a row of chips an asked value names: a list of words, or one text — an option's own
// words whole, else its pieces apart at commas, semicolons, bars and line breaks. `missing` is the first
// piece no option answers to; no words at all asks for none pressed.
const zcChipsWanted = (record, asked) => {
  let words = Array.isArray(asked) ? asked.map(String) : [String(asked)];
  if (!Array.isArray(asked) && !record.choices.some((choice) => zcFold(choice.words) === zcFold(asked))) {
    words = String(asked).split(/[,;|\n]+/);
  }
  const picks = [];
  for (const word of words.map((one) => one.trim()).filter(Boolean)) {
    const pick = zcPick(record.choices, word);
    if (!pick) return { missing: word, picks };
    if (!picks.includes(pick)) picks.push(pick);
  }
  return { picks };
};
// Write a row of chips by pressing only the buttons whose state differs from the one asked, each press
// decided by what the row shows after the one before it — a page that lets go of the others when one is
// pressed (one choice of several) has done its part by then — the options asked first, then those to let go.
const zcWriteChips = (record, picks) => {
  const keys = record.choices.map((choice) => zcFold(choice.words));
  const wanted = new Set(picks.map((pick) => keys[record.choices.indexOf(pick)]));
  const current = () => {
    const el = record.el.isConnected ? record.el : (record.full ? (zcTarget(record.full).record || {}).el : null);
    return el ? zcChipChoices(el, request).choices : [];
  };
  for (const adding of [true, false]) {
    for (const key of keys) {
      const choice = current().find((one) => zcFold(one.words) === key);
      if (choice && wanted.has(key) === adding && choice.selected !== adding) zcPress(choice.el);
    }
  }
};
// Write a count drawn between two buttons: press the button that moves it toward the number asked, each press decided by the number the count shows after the one before it. The
// page's order — the button that lowers first, the button that raises second — is taken until a press says otherwise; a button that is off at its end of the count, with no press yet to say
// which is which, leaves the other one to be tried. The presses stop when the count shows the number asked, when a press moved nothing (a page that shows it later is the next pass's) or after forty.
const zcWriteStepper = (record, target) => {
  const parts = () => {
    const el = record.el.isConnected ? record.el : (record.full ? (zcTarget(record.full).record || {}).el : null);
    return el ? zcStepperOf(el, request) : null;
  };
  const shown = (pair) => (pair ? Number(zcWordsBetween(pair.first, pair.second)) : NaN);
  let pair = parts();
  let raise = "second", known = false;
  for (let presses = 0; pair && presses < 40; presses += 1) {
    const now = shown(pair);
    if (!Number.isInteger(now) || now === target) return;
    const lower = raise === "second" ? "first" : "second";
    let side = target > now ? raise : lower;
    if (zcOff(pair[side])) {
      const other = side === raise ? lower : raise;
      if (known || zcOff(pair[other])) return;
      side = other;
    }
    zcPress(pair[side]);
    pair = parts();
    const after = shown(pair);
    if (!Number.isInteger(after) || after === now) return;
    known = true;
    if ((after > now) !== (side === raise)) raise = raise === "second" ? "first" : "second";
  }
};
// Write one value; "" when written, else why not.
const zcWrite = (record, asked) => {
  const el = record.el;
  if (record.kind === "stepper") {
    const target = zcGroups(String(asked))[0];
    if (target === undefined) return "no_option";
    zcWriteStepper(record, target);
    return "";
  }
  if (record.kind === "dialog") {
    const when = zcDateOf(asked);
    if (!when) return "no_option";
    const shown = zcPickDate(record, when);
    if (shown === null) return "";
    if (shown) record.widget = shown;
    return "no_option";
  }
  if (record.kind === "checkbox") {
    if (zcFlag(asked) === null) {
      record.offered = request.on.slice(0, 1).concat(request.off.slice(0, 1));
      return "no_option";
    }
    // Turning on a switch that says it pays, moves money or deletes does so: a press's to ask about, not a fill's.
    const { held, asks } = request.guards || {};
    if (zcFlag(asked) && (zcFormRole(el) === "switch" || zcSwitch(el)) && zcHeldPress([el], held, asks)) return "guarded";
    zcPress(el);
    return "";
  }
  if (record.kind === "chips") {
    const wanted = zcChipsWanted(record, asked);
    if (wanted.missing !== undefined) {
      record.offered = record.choices.map((choice) => choice.words);
      return "no_option";
    }
    zcWriteChips(record, wanted.picks);
    return "";
  }
  if (record.kind === "dropdown") {
    const pick = zcPick(record.choices, asked);
    if (!pick) {
      record.offered = record.choices.map((choice) => choice.words);
      return "no_option";
    }
    if (!zcDrawn(pick.el)) zcPress(el);
    zcPress(pick.el);
    return "";
  }
  if (record.kind === "combobox") {
    const typed = zcFormTag(el) === "input" ? el : el.querySelector("input");
    let options = zcDrawnOptions(el, request);
    if (!options.length) {
      if (typed && zcFold(typed.value) !== zcFold(asked)) zcWriteText(typed, String(asked), false);
      else zcPress(el);
      options = zcDrawnOptions(el, request);
    }
    const pick = zcPick(options, asked);
    if (!pick) {
      record.offered = options.map((choice) => choice.words);
      return "no_option";
    }
    zcPress(pick.el);
    return "";
  }
  if (record.choices.length || record.kind === "radio" || record.kind.startsWith("select")) {
    const pick = zcPick(record.choices, asked);
    if (!pick) {
      record.offered = record.choices.map((choice) => choice.words);
      return "no_option";
    }
    if (record.kind.startsWith("select")) {
      pick.el.selected = true;
      zcEvent(el, "input");
      zcEvent(el, "change");
    } else {
      zcPress(pick.el);
    }
    return "";
  }
  if (record.suggests) {
    if (record.maxLength !== null && String(asked).length > record.maxLength) return "too_long";
    if (zcFold(el.value) !== zcFold(asked)) {
      el[zcPickedKey] = "";
      zcWriteText(el, String(asked), false);
    }
    const items = zcSuggestionItems(record.suggests, request);
    const pick = zcPick(items, asked);
    if (!pick) {
      record.offered = items.map((choice) => choice.words);
      return "no_option";
    }
    zcPress(pick.el);
    el[zcPickedKey] = zcFold(asked);
    return "";
  }
  const date = zcDateOf(asked);
  if (record.readOnly) {
    if (!date) return "read_only";
    const shown = zcPickDate(record, date);
    if (shown === null) return "";
    if (shown) record.widget = shown;
    return "no_option";
  }
  const format = date && zcDateFormat(el);
  const text = format ? zcInFormat(format, date) : zcAsKind(record.kind, asked);
  if (record.maxLength !== null && text.length > record.maxLength) return "too_long";
  zcWriteText(el, text, true);
  return "";
};
// The field a handle names: through its frames, the first one the page draws.
const zcTarget = (handle) => {
  const parts = handle.split(request.frameSeparator);
  let doc = document;
  for (const part of parts.slice(0, -1)) {
    let frame = null;
    try { frame = doc.querySelector(part); } catch (_) { return { code: "invalid_handle" }; }
    let inner = null;
    try { inner = frame && frame.contentDocument; } catch (_) {}
    if (!inner) return { code: "not_found" };
    doc = inner;
  }
  let found;
  try { found = [...doc.querySelectorAll(parts[parts.length - 1])]; } catch (_) { return { code: "invalid_handle" }; }
  const el = found.find(zcShown);
  if (!el) return { code: "not_found" };
  const record = zcRead(el, request) || zcDialogRecord(el, request);
  if (!record) return { code: "not_a_field" };
  if (!record.masked && zcSecretSet(request).has(el)) {
    record.masked = true;
    record.value = "";
  }
  return { record };
};
// One pass over a bundle, in two halves the window runs apart so the page can
// settle between them: the write, then the read-back.
//
// The write: each entry written in its order — with `expect`, the fingerprint
// of the form its agent read, a form that is no longer that one is said
// (`stale`) before anything is written. It answers what each entry held (the
// refusals, the words about the field, what was written), whether anything
// was written, and the document and the page's own clock at the last write:
// what a settle counts stillness from. A page that updates after its input
// handler has returned (a microtask, a debounced check) has not yet shown what
// the write did when this half ends. `watch`, when given, is the settle's: it
// stands before the first write, so the pass's own changes are the first it sees.
const zcFillWrite = (entries, expect, watch, expectEpoch) => {
  const read = zcFormFields(request);
  zcSecretSet(request, read);
  if (expect && read.print !== expect) return { stale: true, fingerprint: read.print, wrote: false, held: [] };
  const nowEpoch = zcEpoch();
  if (expectEpoch && nowEpoch !== expectEpoch) {
    const held = entries.map((entry) => ({
      handle: entry.handle,
      out: { handle: entry.handle, status: "replaced", kind: "", label: "", now: "", error: "", options: [] },
      status: "replaced",
      wrote: false,
    }));
    return { stale: false, fingerprint: "", wrote: false, epoch: expectEpoch, at: performance.now(), held, before: null };
  }
  const before = zcTextBefore(read, request);
  if (watch) zcSettleWatch(watch);
  // A field whose list the page makes after the text is written after the others of the bundle: a field written after it would take the focus, and a page shuts the list when it goes.
  const lateSet = new Set(entries.filter((entry) => { const target = zcTarget(entry.handle); return Boolean(target.record && target.record.suggests); }));
  const writeOne = (entry) => {
    const out = { handle: entry.handle, status: "unread", kind: "", label: "", now: "", error: "", options: [] };
    // The value goes back to the window only with an entry the read-back will
    // check it against — never with a secret or any entry that was refused.
    const base = { handle: entry.handle, out };
    const target = zcTarget(entry.handle);
    if (target.code) return { ...base, status: target.code, wrote: false };
    const record = target.record;
    out.kind = record.kind;
    out.label = zcWords(record.label, request.wordCap);
    record.full = entry.handle;
    if (record.masked) return { ...base, status: "secret", wrote: false };
    if (record.kind === "file") return { ...base, status: "file", wrote: false };
    if (record.disabled) {
      const hint = zcWords(zcHintOf(record, request), request.wordCap);
      if (hint) out.hint = hint;
      return { ...base, status: "disabled", wrote: false };
    }
    if (zcHolds(record, entry.value) === true) return { ...base, value: entry.value, status: null, wrote: false };
    const refused = zcWrite(record, entry.value);
    if (refused) {
      out.options = (record.offered || []).slice(0, request.optionCap);
      if (record.widget) out.widget = record.widget;
      return { ...base, status: refused, wrote: false };
    }
    return { ...base, value: entry.value, status: null, wrote: true };
  };
  const heldOf = new Map();
  for (const entry of [...entries].sort((a, b) => Number(lateSet.has(a)) - Number(lateSet.has(b)))) heldOf.set(entry, writeOne(entry));
  const held = entries.map((entry) => heldOf.get(entry));
  return { stale: false, fingerprint: "", wrote: held.some((one) => one.wrote), epoch: zcEpoch(),
    at: performance.now(), held, before };
};
// The read-back, once the page has settled: each written field read again
// where its handle finds it now (a page may have drawn it anew), then what the
// form still wants and the buttons it has. A page that is no longer the
// document the write was made in answers each written field `replaced` — what
// it held is gone — and the form of the document that stands now.
const zcFillRead = (input, epoch) => {
  // What the write held: the entries alone, or — with what stood before the write — both.
  const held = Array.isArray(input) ? input : input.held;
  const before = Array.isArray(input) ? null : input.before || null;
  const replaced = zcEpoch() !== epoch;
  const after = zcFormFields(request, replaced ? null : before);
  zcSecretSet(request, after);
  const results = held.map((one) => {
    const out = one.out;
    if (one.status) {
      out.status = one.status;
      return out;
    }
    if (replaced) {
      out.status = "replaced";
      return out;
    }
    const target = zcTarget(one.handle);
    if (target.code) {
      out.status = one.wrote && target.code === "not_found" ? "gone" : target.code;
      return out;
    }
    const now = target.record;
    out.now = now.masked ? "" : typeof now.value === "boolean" ? now.value
      : Array.isArray(now.value) ? now.value.map((word) => zcCut(String(word), request.valueCap))
        : zcCut(String(now.value), request.valueCap);
    out.error = zcWords(now.error, request.wordCap);
    const holds = zcHolds(now, one.value);
    out.status = holds === true ? (one.wrote ? "set" : "same") : holds === null ? "unseen" : "mismatch";
    return out;
  });
  // A field is said by the name the whole read gave it (two of one name are told apart there), with
  // what stands new beside it and whether the page said nothing of why it marks it invalid.
  const said = new Map(after.fields.map((field) => [field.handle, field]));
  for (const result of results) {
    const field = said.get(result.handle);
    if (!field) continue;
    result.label = field.label;
    if (field.opens && result.status === "read_only") result.opens = field.opens;
    if (field.fresh) result.fresh = field.fresh;
    if (field.silent) result.silent = true;
  }
  const left = after.fields.filter((field) => (field.required && zcEmpty(field)) || field.error);
  return { results, left, stale: false, fingerprint: after.print, actions: after.actions, alerts: after.alerts,
    outside: after.outside };
};
// One whole pass in one synchronous run, as an eval's `zerocode.fill` has it:
// a field the page loads or turns on later is the next call's.
const zcFill = (entries, expect) => {
  const written = zcFillWrite(entries, expect, null);
  return written.stale
    ? { results: [], left: [], stale: true, fingerprint: written.fingerprint }
    : zcFillRead({ held: written.held, before: written.before }, written.epoch);
};
"#;

/// One half of a pass of a `fill` (`request.phase`): the write of the bundle
/// the window hands it (`zcFillWrite`), or — after the page has settled — the
/// read-back of what the write held (`zcFillRead`).
pub(crate) const BROWSER_FILL_BODY: &str = r#"
const value = request.phase === "read"
  ? zcFillRead(request.held, request.epoch)
  : zcFillWrite(request.entries, request.expect || null, request.watch, request.expectEpoch || null);
return zcEncode({ ok: true, value }, request.answerCap);
"#;

/// What the page says before a press by selector in a form its agent read: the settle's watch stands, and
/// the document, with what the form's fields' boxes and the live regions show — what the read after the
/// press says is new against.
pub(crate) const BROWSER_PRESS_BEFORE_BODY: &str = r#"
zcSettleWatch(request.watch);
return zcEncode({ ok: true, value: { epoch: zcEpoch(), before: zcTextBefore(zcFormFields(request), request) } }, request.answerCap);
"#;

/// What the page says once a press has been made and the page has settled: the form's fingerprint and
/// buttons, the fields with something to say — an error, a value still wanted, text new beside them —
/// the notices its live regions made and the text new in the form beside no single field.
pub(crate) const BROWSER_PRESS_AFTER_BODY: &str = r#"
const read = zcFormFields(request, request.before);
const noted = read.fields.filter((field) => field.fresh || field.error || (field.required && zcEmpty(field)));
return zcEncode({ ok: true, value: { fingerprint: read.print, actions: read.actions, noted, alerts: read.alerts,
  outside: read.outside } }, request.answerCap);
"#;

/// The form pair inside an `eval` (t-37883): an expression that names
/// [`BROWSER_EVAL_FORM_OBJECT`] (the `const` below is that name) gets
/// `fields()` — the read `fields` answers — and `fill(bundle, read)` — one
/// pass of `fill` over `{handle: value}` or a list of `{handle, value}`,
/// held to the form `read` (a `fields()` answer or its fingerprint) as the
/// door's fill is held to its last read — so one script can read a step,
/// fill it by the words it read, check what is left and press a step's
/// button, in one round trip. Synchronous like every eval: a field that
/// loads later is the next call's.
pub(crate) const BROWSER_EVAL_FORM: &str = r#"
const zerocode = Object.freeze({
  fields: () => {
    const read = zcFormFields(request);
    return { fields: read.fields, actions: read.actions, more: read.more, sealedFrames: read.sealed,
      fingerprint: read.print, unknowns: read.unknowns, scrollBoxes: read.scrollBoxes };
  },
  fill: (bundle, read) => zcFill(Array.isArray(bundle) ? bundle
    : Object.entries(bundle || {}).map(([handle, value]) => ({ handle, value })),
    typeof read === "string" ? read : (read && read.fingerprint) || null),
});
"#;

/// What a form script is handed: the core's tables and caps, the words of
/// the presses that cannot be taken back (`holds`: the window's one table of
/// them, which a script holds a control back by), and the marks helpers' keys
/// and regions it reads a field's words and section by.
pub(crate) fn form_request() -> serde_json::Value {
    use zerocode_core::agent_browser::{BROWSER_FIELD_HEADINGS, BROWSER_FIELD_REGIONS};
    serde_json::json!({
        "controls": BROWSER_FORM_CONTROLS,
        "notFields": BROWSER_FORM_NOT_FIELDS,
        "actions": BROWSER_FORM_ACTIONS,
        "scopes": BROWSER_FORM_SCOPES,
        "options": BROWSER_FORM_OPTIONS,
        "days": BROWSER_FORM_DAYS,
        "dayWords": BROWSER_FORM_DAY_WORDS,
        "frameSeparator": BROWSER_FORM_FRAME_SEPARATOR,
        "frameDepth": BROWSER_FORM_FRAME_DEPTH,
        "captionDepth": BROWSER_FORM_CAPTION_DEPTH,
        "lists": BROWSER_FORM_LISTS,
        "pressables": BROWSER_FORM_PRESSABLES,
        "holds": zerocode_core::guarded::HELD_ROWS.concat(),
        "scanCap": BROWSER_FORM_SCAN_CAP,
        "live": BROWSER_FORM_LIVE,
        "freshCap": BROWSER_FORM_FRESH_CAP,
        "pieceCap": BROWSER_FORM_PIECE_CAP,
        "outsideCap": BROWSER_FORM_OUTSIDE_CAP,
        "watch": settle_watch(),
        "listItems": BROWSER_FORM_LIST_ITEMS,
        "monthDays": BROWSER_FORM_MONTH_DAYS,
        "monthPages": BROWSER_FORM_MONTH_PAGES,
        "on": BROWSER_FILL_ON,
        "off": BROWSER_FILL_OFF,
        "field": { "regions": BROWSER_FIELD_REGIONS, "headings": BROWSER_FIELD_HEADINGS },
        "fieldCap": BROWSER_FORM_FIELD_CAP,
        "actionCap": BROWSER_FORM_ACTION_CAP,
        "optionCap": BROWSER_FORM_OPTION_CAP,
        "wordCap": zerocode_core::screen_action::OBSERVED_CHAR_CAP,
        "valueCap": zerocode_core::type_value::asked().value_char_cap,
        "answerCap": BROWSER_CALLBACK_CAP,
    })
}

/// A form script: the observe and marks helpers it stands on (a digest, a
/// field's name, its region's heading), the form helpers, a body.
pub(crate) fn form_script(request: &serde_json::Value, body: &str) -> String {
    automation_script(
        request,
        &format!(
            "{BROWSER_OBSERVE_HELPERS}\n{BROWSER_MARK_HELPERS}\n{BROWSER_FORM_HELPERS}\n{body}"
        ),
    )
}

/// The form a pane's agent last read (`fields`) or was told of by its last
/// fill, by fingerprint — what the next `fill` holds the page to before it
/// writes. Kept per pane label, as the marks table is.
fn form_prints() -> &'static std::sync::Mutex<std::collections::HashMap<String, String>> {
    static PRINTS: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, String>>,
    > = std::sync::OnceLock::new();
    PRINTS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// Remember the form a pane's agent now knows; an empty fingerprint (a page
/// that answered none) forgets it.
pub(crate) fn remember_form(label: &str, fingerprint: &str) {
    let mut held = form_prints()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if fingerprint.is_empty() {
        held.remove(label);
    } else {
        held.insert(label.to_string(), fingerprint.to_string());
    }
}

/// The form a pane's agent last knew, if it read one.
pub(crate) fn known_form(label: &str) -> Option<String> {
    form_prints()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(label)
        .cloned()
}

/// The buttons of the form a pane's agent last knew — what a fill's answer
/// says went away. Kept per pane label beside the fingerprint.
fn form_buttons() -> &'static std::sync::Mutex<std::collections::HashMap<String, Vec<FormAction>>> {
    static BUTTONS: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, Vec<FormAction>>>,
    > = std::sync::OnceLock::new();
    BUTTONS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn masked_fields() -> &'static std::sync::Mutex<std::collections::HashMap<String, Vec<String>>> {
    static MASKED: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, Vec<String>>>,
    > = std::sync::OnceLock::new();
    MASKED.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

pub(crate) fn known_masked(label: &str) -> Vec<String> {
    masked_fields()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(label)
        .cloned()
        .unwrap_or_default()
}

pub(crate) fn remember_masked(label: &str, handle: &str) {
    let mut fields = masked_fields()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let fields = fields.entry(label.into()).or_default();
    if !fields.iter().any(|known| known == handle) {
        fields.push(handle.into());
    }
}

pub(crate) fn forget_form(label: &str) {
    masked_fields()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(label);
    form_prints()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(label);
    form_buttons()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(label);
}

/// Remember the buttons of the form a pane's agent now knows.
pub(crate) fn remember_buttons(label: &str, buttons: &[FormAction]) {
    form_buttons()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(label.to_string(), buttons.to_vec());
}

/// The buttons the form a pane's agent last knew had.
pub(crate) fn known_buttons(label: &str) -> Vec<FormAction> {
    form_buttons()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(label)
        .cloned()
        .unwrap_or_default()
}

/// What the write half of a fill pass says: whether the form was the one read
/// (`stale`), whether anything was written, the document and the page's own
/// clock when the last value was written — what the settle counts stillness
/// from — and the outcomes the read half finishes.
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct FillWritten {
    pub(crate) stale: bool,
    pub(crate) fingerprint: String,
    pub(crate) wrote: bool,
    pub(crate) epoch: String,
    pub(crate) at: Option<f64>,
    pub(crate) held: serde_json::Value,
    /// What the form's fields' boxes and the page's live regions showed before
    /// the first write — the read half says what is new against it. Null when the
    /// write half took none.
    pub(crate) before: serde_json::Value,
}

/// One pass of a fill once its read-back is in: the pass's results and the
/// document epoch the write ran in.
#[derive(Debug, Clone, Default)]
pub(crate) struct SettledFillPass {
    pub(crate) pass: FillPass,
    pub(crate) epoch: String,
}

/// One pass of a fill: the write, then — when something was written — the
/// page's settle (the one a press by number waits with, in the document the
/// write was made in, counting from the page's clock at the last write), then
/// the read-back of what the write held. A page that did not stand still in
/// the settle's time, or went to another document, is said to be still
/// changing (`moving`); a pass that wrote nothing waited for nothing and says
/// nothing of it. A form that was not the one read is answered at once.
pub(crate) async fn settled_pass<W, WF, S, SF, R, RF>(
    write: W,
    settle: S,
    read: R,
) -> Result<SettledFillPass, String>
where
    W: FnOnce() -> WF,
    WF: std::future::Future<Output = Result<FillWritten, String>>,
    S: FnOnce(String, Option<f64>) -> SF,
    SF: std::future::Future<Output = SettleReport>,
    R: FnOnce(serde_json::Value, String) -> RF,
    RF: std::future::Future<Output = Result<FillPass, String>>,
{
    let written = write().await?;
    if written.stale {
        return Ok(SettledFillPass {
            pass: FillPass {
                stale: true,
                fingerprint: written.fingerprint,
                ..FillPass::default()
            },
            epoch: written.epoch,
        });
    }
    let settled = if written.wrote {
        Some(settle(written.epoch.clone(), written.at).await)
    } else {
        None
    };
    // The read half is handed what the write held and, when the write took it, what the
    // form's boxes showed before it.
    let handed = if written.before.is_null() {
        written.held
    } else {
        serde_json::json!({ "held": written.held, "before": written.before })
    };
    let mut pass = read(handed, written.epoch.clone()).await?;
    pass.moving = settled.map(|settled| settled.state != Settle::Ready);
    Ok(SettledFillPass {
        pass,
        epoch: written.epoch,
    })
}

/// What the page says before a press by selector in a form the agent read: the
/// document the press is made in, and what the form's fields' boxes and the
/// page's live regions show — what the read after the press says what is new against.
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct PressBefore {
    pub(crate) epoch: String,
    pub(crate) before: serde_json::Value,
}

/// A press by selector in a form the agent read, as the window made it: the
/// press's own report, how the page settled after it, and what the page said
/// once it had.
pub(crate) struct PressedAfter {
    pub(crate) report: BrowserInputReport,
    pub(crate) settle: SettleReport,
    pub(crate) read: PressRead,
}

/// One press in a known form on the window's clock: the page's text and watch
/// before it, the press, the settle the one road gives it, then the read of the
/// form with what stood before. A press the page refuses ends there, unsettled
/// and unread — with the press's own refusal, `Unsent` when the page refused
/// it before its first event (t-66200).
pub(crate) async fn pressed_after<B, BF, P, PF, S, SF, R, RF, E>(
    before: B,
    press: P,
    settle: S,
    read: R,
) -> Result<PressedAfter, E>
where
    B: FnOnce() -> BF,
    BF: std::future::Future<Output = Result<PressBefore, E>>,
    P: FnOnce() -> PF,
    PF: std::future::Future<Output = Result<BrowserInputReport, E>>,
    S: FnOnce(String, Option<f64>) -> SF,
    SF: std::future::Future<Output = SettleReport>,
    R: FnOnce(serde_json::Value) -> RF,
    RF: std::future::Future<Output = Result<PressRead, E>>,
{
    let stood = before().await?;
    let report = press().await?;
    let settle = settle(stood.epoch, report.pressed_at).await;
    let read = read(stood.before).await?;
    Ok(PressedAfter {
        report,
        settle,
        read,
    })
}

/// A press by selector on a pane whose agent has read a form: the page's text
/// before it, the press, the settle after a press ([`settle_after_press`], the
/// one road — nothing new waits for a page here), the form read again with what
/// the press brought — set against the form the agent read, as a fill's answer
/// is. What it leaves is the form the agent knows next, unless the form moved
/// on: then the agent reads it again, and a fill held to the old one says so.
pub(crate) async fn press_in_form(
    pane: &BrowserPane,
    label: &str,
    selector: &str,
    known: String,
) -> Result<BrowserInputReport, BrowserRefusal> {
    let unreadable =
        |_| BrowserRefusal::Sent("브라우저 판의 누름 뒤 양식 읽기를 읽을 수 없습니다".to_string());
    let buttons = known_buttons(label);
    let done = pressed_after(
        || async move {
            let script = form_script(&form_request(), BROWSER_PRESS_BEFORE_BODY);
            // Nothing is pressed yet, so a page that does not answer was sent nothing.
            let stood = page_json(pane, script, BROWSER_CALLBACK_DEADLINE)
                .await
                .and_then(page_value)
                .map_err(BrowserRefusal::Unsent)?;
            serde_json::from_value::<PressBefore>(stood).map_err(unreadable)
        },
        || press(pane, selector, None),
        |epoch, at| async move { settle_after_press(pane, &epoch, at).await },
        |before| async move {
            let mut request = form_request();
            request["before"] = before;
            let script = form_script(&request, BROWSER_PRESS_AFTER_BODY);
            let reply = page_json(pane, script, BROWSER_CALLBACK_DEADLINE).await?;
            serde_json::from_value::<PressRead>(page_value(reply)?).map_err(unreadable)
        },
    )
    .await?;
    let PressedAfter {
        mut report,
        settle,
        read,
    } = done;
    let moving = settle.state != Settle::Ready;
    let after = PressAfter::against(read, Some(known.as_str()), &buttons, moving);
    if after.changed == Some(false) {
        remember_form(label, &after.read.fingerprint);
        remember_buttons(label, &after.read.actions);
    }
    report.settle = Some(settle);
    report.after = Some(after);
    Ok(report)
}

/// A fill script: the form helpers, the writer, and a body that calls it.
pub(crate) fn fill_script(request: &serde_json::Value, body: &str) -> String {
    form_script(request, &format!("{BROWSER_FILL_HELPERS}\n{body}"))
}

/// An `eval`'s script when its expression names the form pair's object
/// ([`BROWSER_EVAL_FORM_OBJECT`]): the fill script's helpers and the object
/// before the expression; any other expression's script is left as it was,
/// so an eval that never reads a form carries none of it.
pub(crate) fn eval_script(expression: &str, body: &str) -> String {
    if expression.contains(&format!("{BROWSER_EVAL_FORM_OBJECT}.")) {
        fill_script(&form_request(), &format!("{BROWSER_EVAL_FORM}\n{body}"))
    } else {
        automation_script(&serde_json::json!({}), body)
    }
}

/// Read every field a pane's page draws, and the buttons beside them.
pub(crate) async fn automate_fields(
    app: &AppHandle,
    state: &AppState,
    label: &str,
) -> Result<FormRead, String> {
    let pane = browser_pane_of(app, state, label)?;
    let script = form_script(&form_request(), BROWSER_FIELDS_BODY);
    let reply = page_json(&pane, script, BROWSER_CALLBACK_DEADLINE).await?;
    let read: FormRead = serde_json::from_value(page_value(reply)?)
        .map_err(|_| "브라우저 판의 양식 읽기를 읽을 수 없습니다".to_string())?;
    masked_fields()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(
            label.into(),
            read.fields
                .iter()
                .filter(|field| field.masked)
                .map(|field| field.handle.clone())
                .collect(),
        );
    remember_form(label, &read.fingerprint);
    remember_buttons(label, &read.actions);
    Ok(read)
}

/// How long a read of the whole page waits for what its text leaves out.
const BROWSER_ASIDE_WAIT: Duration = Duration::from_secs(1);
/// The longest words of one picture a read takes, and the most pictures.
const BROWSER_PICTURE_CHARS: usize = 200;
const BROWSER_PICTURES: usize = 40;

/// The form a read of the whole page told of is the one its agent knows now,
/// where it knew one: the `fill` that takes these handles is held to this page
/// and not to the page before. Where it asked for none it knows none, and a
/// press by selector stays the plain one.
pub(crate) fn told_of_form(label: &str, told: &ReadAside) {
    if known_form(label).is_some() {
        remember_form(label, &told.fingerprint);
        remember_buttons(label, &told.actions);
    }
}

/// What a read of the whole page begins with ([`field_lines`]) and ends with
/// ([`aside_lines`]); a page that does not answer in time adds nothing.
pub(crate) async fn read_aside(
    app: &AppHandle,
    state: &AppState,
    label: &str,
    text: &str,
) -> (String, String) {
    let asked = async {
        let pane = browser_pane_of(app, state, label)?;
        let mut request = form_request();
        request["markable"] = serde_json::json!(BROWSER_MARKABLE);
        request["labelCap"] = NAMED_LABEL_CHARS.into();
        request["pictureCap"] = BROWSER_PICTURE_CHARS.into();
        request["pictureCount"] = BROWSER_PICTURES.into();
        let body = format!("{BROWSER_NAMED_HELPERS}\n{BROWSER_ASIDE_BODY}");
        let reply = page_json(&pane, form_script(&request, &body), BROWSER_ASIDE_WAIT).await?;
        serde_json::from_value::<ReadAside>(page_value(reply)?).map_err(|why| why.to_string())
    };
    let Ok(aside) = asked.await else {
        return Default::default();
    };
    for field in aside.fields.iter().filter(|field| field.masked) {
        remember_masked(label, &field.handle);
    }
    told_of_form(label, &aside);
    (field_lines(&aside), aside_lines(&aside, text))
}

/// Fill a bundle into a pane's page, in passes ([`fill_passes`]), held to
/// the form the pane's agent last knew; what the fill leaves is the form it
/// knows next, and the report says whether that is the form it read and what
/// the buttons are now.
pub(crate) async fn automate_fill(
    app: &AppHandle,
    state: &AppState,
    label: &str,
    entries: Vec<FillEntry>,
) -> Result<FillReport, BrowserRefusal> {
    send_after_checks(
        Ok(()),
        || browser_pane_of(app, state, label),
        |(), pane| async move {
            let known = known_form(label);
            let buttons = known_buttons(label);
            let report = fill_passes(
                entries,
                known.clone(),
                Duration::from_millis(BROWSER_FILL_PENDING_MS),
                BROWSER_WAIT_POLL,
                |asked, expect, expect_epoch| {
                    let pane = pane.clone();
                    async move { fill_pass_on(&pane, asked, expect, expect_epoch).await }
                },
            )
            .await?;
            // A form other than the one read: the page said so before it wrote
            // anything, so the fill was sent nothing (t-66200).
            if report.stale {
                let words = zerocode_core::browser_form::fill_lines(&report);
                return Err(BrowserRefusal::Unsent(words.trim_end().to_string()));
            }
            let report = report.against(known.as_deref(), &buttons);
            for result in &report.results {
                if result.status == zerocode_core::browser_form::FillStatus::Secret {
                    remember_masked(label, &result.handle);
                }
            }
            remember_form(label, &report.fingerprint);
            remember_buttons(label, &report.actions);
            Ok::<_, BrowserRefusal>(report)
        },
    )
    .await
}

/// One pass of a fill on a pane's page: the write; the settle after a press
/// ([`settle_after_press`], the one road — nothing new waits for a page here)
/// when it wrote; the read-back ([`settled_pass`]).
async fn fill_pass_on(
    pane: &BrowserPane,
    asked: Vec<FillEntry>,
    expect: Option<String>,
    expect_epoch: Option<String>,
) -> Result<SettledFillPass, String> {
    let unreadable = |_| "브라우저 판의 채움 답을 읽을 수 없습니다".to_string();
    settled_pass(
        || async move {
            let mut request = form_request();
            request["entries"] = serde_json::to_value(&asked).unwrap_or_default();
            request["expect"] = expect.into();
            request["expectEpoch"] = expect_epoch.into();
            request["phase"] = "write".into();
            let mut guards = serde_json::json!({});
            crate::computer_use::confirm::hold_press(&mut guards);
            request["guards"] = guards;
            let script = fill_script(&request, BROWSER_FILL_BODY);
            let reply = page_json(pane, script, BROWSER_CALLBACK_DEADLINE).await?;
            serde_json::from_value::<FillWritten>(page_value(reply)?).map_err(unreadable)
        },
        |epoch, at| async move { settle_after_press(pane, &epoch, at).await },
        |held, epoch| async move {
            let mut request = form_request();
            request["held"] = held;
            request["epoch"] = epoch.into();
            request["phase"] = "read".into();
            let script = fill_script(&request, BROWSER_FILL_BODY);
            let reply = page_json(pane, script, BROWSER_CALLBACK_DEADLINE).await?;
            serde_json::from_value::<FillPass>(page_value(reply)?).map_err(unreadable)
        },
    )
    .await
}

/// A fill's passes on the window's clock: the whole bundle first, held to
/// the form its agent read (`expect`, the first pass only — later passes
/// meet fields the fill's own values brought), then — every `poll`, until
/// `pending` has passed since the start — only the fields another pass may
/// still find (the ledger's word), so a field an earlier value brings (a
/// time list a date loads, a box a choice turns on, a dropdown that opens on
/// a press) is written once it is there. Later passes also carry the first
/// pass's document epoch so a document switch after pass 1 stops without
/// writing to the new document, and the budget check before each next write
/// never starts a pass at or after `until`. A pass that fails ends the fill
/// with its refusal; a stale form ends it with nothing written.
pub(crate) async fn fill_passes<P, F>(
    entries: Vec<FillEntry>,
    mut expect: Option<String>,
    pending: Duration,
    poll: Duration,
    mut pass: P,
) -> Result<FillReport, String>
where
    P: FnMut(Vec<FillEntry>, Option<String>, Option<String>) -> F,
    F: std::future::Future<Output = Result<SettledFillPass, String>>,
{
    let until = tokio::time::Instant::now() + pending;
    let mut ledger = FillLedger::new(entries);
    let mut first_epoch: Option<String> = None;
    loop {
        let asked = ledger.next();
        if asked.is_empty() {
            break;
        }
        let answered = pass(asked.clone(), expect.take(), first_epoch.clone()).await?;
        if first_epoch.is_none() && !answered.epoch.is_empty() {
            first_epoch = Some(answered.epoch);
        }
        ledger.record(&asked, answered.pass);
        if ledger.next().is_empty() {
            break;
        }
        let remaining = until.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        tokio::time::sleep(poll.min(remaining)).await;
        if tokio::time::Instant::now() >= until {
            break;
        }
    }
    Ok(ledger.report())
}
