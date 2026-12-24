/* Runs only inside the phone's separate, visible web view. The model gets
 * numbered controls, never a script channel, DOM selectors or field values.
 * References expire when the document or the selected node changes. */
(command => {
  "use strict";
  const result = data => JSON.stringify(data);
  const stale = () => result({ state: "changed" });
  // An iPhone escapes more of an address than the page itself does.
  const escaped = url => encodeURI(url).replace(/%25/g, "%");
  if (!document.body || document.visibilityState !== "visible" || escaped(location.href) !== escaped(command.page)) return stale();
  // Cut to length, never through the middle of an emoji.
  const clean = (value, length = 96) =>
    String(value || "").replace(/\s+/gu, " ").trim().slice(0, length).replace(/[\uD800-\uDBFF]$/, "");
  const hidden = "[hidden],[inert],[aria-hidden=true],iframe,script,style,noscript";
  const fields = "input,textarea,select,[contenteditable],[role=textbox]";
  function visible(el) {
    if (!el || el.closest(hidden)) return false;
    if (el.checkVisibility && !el.checkVisibility({ opacityProperty: true, visibilityProperty: true })) return false;
    const style = getComputedStyle(el);
    if (style.visibility !== "visible" || style.opacity === "0") return false;
    const r = el.getBoundingClientRect();
    if (!r.width || !r.height || r.bottom <= 0 || r.top >= innerHeight || r.left >= innerWidth || r.right <= 0) return false;
    return el.contains(document.elementFromPoint((Math.max(0,r.left) + Math.min(innerWidth,r.right))/2,
      (Math.max(0,r.top) + Math.min(innerHeight,r.bottom))/2));
  }
  const sensitive = /password|one-time-code|credit.card|cc-|cvv|cvc|passcode|\botp\b|captcha|비밀번호|인증번호|인증 코드|카드번호/i;
  const label = el => clean(el.getAttribute("aria-label") || el.labels?.[0]?.innerText ||
    el.getAttribute("placeholder") || el.getAttribute("title") ||
    (el.matches("input[type=submit],input[type=button]") && el.value) ||
    (!el.matches(fields) && el.innerText) || el.querySelector("img[alt]")?.alt);
  const blocked = el => getComputedStyle(el).webkitTextSecurity === "disc" || el.matches("input[type=password],input[type=email],input[type=tel],input[type=file]") ||
    sensitive.test([el.getAttribute("autocomplete"), el.id, el.getAttribute("name"), label(el)].join(" "));
  for (const el of document.querySelectorAll(fields)) {
    if (visible(el) && blocked(el)) return result({ state: "private" });
  }
  const controls = [];
  for (const el of document.querySelectorAll("a[href],button,summary,input,textarea,select,[role=button],[role=tab],[role=option],[role=radio]")) {
    if (controls.length === 48) break;
    if (!visible(el) || el.matches(":disabled,[aria-disabled=true],[readonly]") || blocked(el)) continue;
    if (el.matches("select")) {
      if (el.multiple) continue;
      for (const option of el.options) {
        if (controls.length === 48) break;
        if (option.selected || option.matches(":disabled,[hidden]")) continue;
        const name = clean(option.label, 52);
        if (name) controls.push({ el, option, target: option.value,
          title: [clean(label(el), 40), name].filter(Boolean).join(" · "), kind: "option" });
      }
      continue;
    }
    // A link to another site names it, so the person sees where a tap leads.
    const away = el.protocol === "https:" && el.host !== location.host ? ` · ${el.host}` : "";
    const name = clean(label(el), 96 - away.length);
    if (!name || away.length > 80) continue;
    const title = name + away;
    if (el.matches("input[type=radio],[role=radio],[role=option]")) {
      if (!el.matches(":checked,[aria-checked=true],[aria-selected=true]")) {
        controls.push({ el, title, kind: "option", target: el.value });
      }
      continue;
    }
    // A link that runs the page's own code is a button. One that opens an app,
    // a call or a file is left to the person.
    if (el.matches("a[href]") && (!["https:", "javascript:"].includes(el.protocol) || el.hasAttribute("download"))) continue;
    const field = el.matches("textarea") || el.matches("input") && ["text","search","date","time","number"].includes(el.type);
    if (el.matches("input") && !field && !["button","submit"].includes(el.type)) continue;
    const kind = field ? (el.type === "search" && !el.value ? "search" : "field") : away ? "link"
      : el.matches("summary,[role=tab][aria-controls]") && !el.closest("form,a") ? "expand" : "button";
    const target = el.href || (el.hasAttribute("formaction") ? el.formAction : el.form?.action);
    controls.push({ el, title, kind, target });
  }
  const prior = document[command.key];
  prior?.highlight?.cancel();
  if (command.action === "read") {
    const walk = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
    const lines = [];
    let size = 0;
    for (let i = 0, node; i < 12000 && size < 3000 && (node = walk.nextNode()); i++) {
      const el = node.parentElement;
      const text = clean(node.data, 280);
      if (!text || el?.closest(fields) || !visible(el)) continue;
      const range = document.createRange();
      range.selectNodeContents(node);
      const rects = range.getClientRects();
      if (!rects.length || !Array.from(rects).every(r => r.width > 0 && r.height > 0 &&
          r.top >= 0 && r.bottom <= innerHeight && r.left >= 0 && r.right <= innerWidth &&
          el.contains(document.elementFromPoint((r.left+r.right)/2, (r.top+r.bottom)/2)))) continue;
      if (sensitive.test(text) || getComputedStyle(el).webkitTextSecurity === "disc") return result({ state: "private" });
      if (text !== lines.at(-1)) {
        lines.push(text);
        size += text.length;
      }
    }
    document[command.key] = { page: location.href, controls };
    return result({ state: "ready", lines, controls: controls.map(({title,kind}) => ({ title, kind })) });
  }
  if (command.action !== "preview") delete document[command.key];
  if (!prior || prior.page !== location.href) return stale();
  if (command.action === "scroll") {
    // Mobile pages often scroll an inner list under a fixed header. A
    // blocked scroll must not trigger another round of identical requests.
    const root = document.scrollingElement;
    for (let el = document.elementFromPoint(innerWidth / 2, innerHeight / 2); el; el = el.parentElement) {
      if (el !== root && !["auto", "scroll"].includes(getComputedStyle(el).overflowY)) continue;
      const before = el.scrollTop;
      el.scrollBy({ top: el.clientHeight * (command.direction === "down" ? .72 : -.72), behavior: "instant" });
      if (el.scrollTop !== before) return result({ state: "acted" });
    }
    return stale();
  }
  const item = controls[command.ref];
  const old = prior.controls[command.ref];
  if (!item || !old || item.el !== old.el || item.option !== old.option || item.target !== old.target ||
      item.kind !== old.kind || item.title !== old.title ||
      item.kind !== command.kind || item.title !== command.title) return stale();
  const el = item.el;
  if (command.action === "preview") {
    const focus = { outline: "3px solid #2684ff", outlineOffset: "2px" };
    // Keep a reversible outline without running an animation while the
    // person considers the action or an accessibility service reads it.
    prior.highlight = el.animate?.([focus, focus], { duration: 0, fill: "forwards" });
    return result({ state: "preview" });
  }
  const field = item.kind === "field" || item.kind === "search";
  if (command.action === "tap" && item.option) {
    el.selectedIndex = item.option.index;
    el.dispatchEvent(new Event("input", { bubbles: true }));
    el.dispatchEvent(new Event("change", { bubbles: true }));
  } else if (command.action === "tap" && !field) {
    el.click();
  } else if (command.action === "fill" && field && typeof command.text === "string") {
    const proto = el.matches("textarea") ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
    Object.getOwnPropertyDescriptor(proto, "value").set.call(el, command.text);
    if (el.value !== command.text) return stale();
    el.dispatchEvent(new Event("input", { bubbles: true }));
    el.dispatchEvent(new Event("change", { bubbles: true }));
  } else return stale();
  return result({ state: "acted" });
})
