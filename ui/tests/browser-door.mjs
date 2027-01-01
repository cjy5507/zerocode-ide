/* The browser door's page scripts, run for real in Chromium.
 *
 * `crates/zerocode-shell/src/cmd/browser.rs` ships the helpers every verb's
 * page script begins with (`BROWSER_AUTOMATION_HELPERS`) and the bodies of
 * click and wait. This file reads those sources the way `browser-ring.mjs`
 * reads the menu — the string the Rust hands the pane, not a copy — and proves
 * one rule against a page that keeps hidden twins of its controls: the element
 * a selector names is the FIRST ONE A PERSON COULD SEE. A responsive admin
 * (a company admin, 2026-09-15) puts a `display: none` copy of its search form first in
 * the document; a door that took the document's first match clicked nothing,
 * typed into a field nobody reads, and timed a `wait` out with the control on
 * screen the whole time.
 *
 * The shared find highlighter is also exercised against a changing DOM: a
 * Flow must not reuse an earlier text count after its preceding action.
 *
 *   node ui/tests/browser-door.mjs
 */

import { endRun } from "./end-run.mjs";
import { readFile } from "node:fs/promises";
import { createServer } from "node:http";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { chromium } from "./playwright-chromium.mjs";
import { rustList, rustNumber, rustText } from "./rust-source.mjs";
import { FORM_REQUEST, evalFormScript, fieldsScript, fillPasses, fillReadScript, fillWriteScript } from "./browser-scripts.mjs";
import * as twin from "./browser-scripts.mjs";

const UI = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const DOOR = await readFile(resolve(UI, "../crates/zerocode-shell/src/cmd/browser.rs"), "utf8");
const RUNTIME = await readFile(resolve(UI, "../crates/zerocode-shell/src/browser_runtime.rs"), "utf8");
const FIND_INSTALL = RUNTIME.match(/const BROWSER_FIND_INSTALL: &str = r##"([\s\S]*?)"##;/)[1];
const HELPERS = DOOR.match(/const BROWSER_AUTOMATION_HELPERS: &str = r#"([\s\S]*?)"#;/)[1];
const CLICK_BODY = DOOR.match(/const CLICK_BODY: &str = r#"([\s\S]*?)"#;/)[1];
// The wait's body is written inline in `automate_wait`; it is the raw string
// right after the door's own words about the picker.
const WAIT_BODY = DOOR.match(/could see\. A page whose only visible match stands behind a hidden\n\s*\/\/ twin used to time this wait out with the control on screen\.\n\s*r#"([\s\S]*?)"#,/)[1];
const TYPE_BODY = DOOR.match(/const TYPE_BODY: &str = r#"([\s\S]*?)"#;/)[1];
// The read's body is a `format!` string in `read_pane_with_cap`: its Rust
// names are put in from the same source, and its doubled braces undone.
const READ_FORMAT = DOOR.match(/async fn read_pane_with_cap\([\s\S]*?r#"([\s\S]*?)"#/)[1];
const readBody = (cap) => READ_FORMAT
  .replace(/(?<!\{)\{([A-Za-z_]\w*)\}(?!\})/g, (put, name) => name === "BROWSER_OBSERVE_HELPERS" ? put : String(name === "cap" ? cap : rustNumber(DOOR, name)))
  .replaceAll("{{", "{")
  .replaceAll("}}", "}")
  .replace("{BROWSER_OBSERVE_HELPERS}", () => OBSERVE_HELPERS);
const JEV = await readFile(resolve(UI, "../crates/zerocode-core/src/jev.rs"), "utf8");

/* Exactly `automation_script`'s shape (browser.rs): helpers, the request, the
 * body inside one try. Built here from the same three pieces so the test runs
 * the string the pane runs. */
const script = (request, body) =>
  `(() => {\n${HELPERS}\nconst request = ${JSON.stringify(request)};\ntry {\n${body}\n} catch (_) { return zcFail("evaluation_failed"); }\n})()`;

const SELECT_BODY = `
const selected = zcSelect(request.selector);
return zcEncode({ ok: true, value: {
  code: selected.code || null, hidden: !!selected.hidden,
  id: selected.element ? selected.element.id || null : null } });
`;

const FIXTURE = `<!doctype html><title>door fixture</title>
<style>.gone { display: none } .clear { opacity: 0 }</style>
<form class="twin gone"><input class="who" id="who-hidden"><button class="go" id="go-hidden">Search</button></form>
<form class="twin"><input class="who" id="who-seen"><button class="go" id="go-seen">Search</button></form>
<button class="ghost gone" id="ghost-a">a</button><button class="ghost" hidden id="ghost-b">b</button>
<button class="faint clear" id="faint">c</button>
<button class="pay" id="pay"><span class="pay-words">지금 결제하기</span></button><a class="drop" id="drop" href="#" title="Delete account">x</a>
<p id="log"></p>
<script>
  for (const button of document.querySelectorAll("button")) {
    button.addEventListener("click", (event) => {
      event.preventDefault();
      document.getElementById("log").textContent += event.currentTarget.id + ";";
    });
  }
</script>`;

const results = [];
const pass = (name, detail = "") => results.push({ name, pass: true, detail });
const fail = (name, detail) => results.push({ name, pass: false, detail: String(detail) });
async function test(name, run) {
  try {
    const detail = await run();
    pass(name, detail ?? "");
  } catch (error) {
    fail(name, error?.stack ?? error);
  }
}
function assert(condition, message, detail = undefined) {
  if (!condition) {
    throw new Error(detail === undefined ? message : `${message}: ${JSON.stringify(detail)}`);
  }
}

const browser = await chromium.launch();
const page = await browser.newPage({ viewport: { width: 900, height: 600 } });
await page.setContent(FIXTURE);
const run = async (request, body) => JSON.parse(await page.evaluate(script(request, body)));

await test("page scrolling follows the current viewport and returns to the same position", async () => {
  const scrollPage = await browser.newPage();
  try {
    for (const height of [500, 900]) {
      await scrollPage.setViewportSize({ width: 900, height });
      await scrollPage.setContent('<main style="height: 500vh">Scrollable content</main>');
      await scrollPage.evaluate(() => window.scrollTo(0, 0));
      const down = JSON.parse(await scrollPage.evaluate(twin.scrollScript({ kind: "page", direction: "down" })));
      const expected = Math.floor(height * twin.SCROLL_PAGE_PERCENT / 100);
      assert(down.ok && down.value.y === expected, "page distance did not follow the viewport", { height, expected, down });
      assert(await scrollPage.evaluate(() => window.scrollY) === expected, "the page did not actually scroll");
      const up = JSON.parse(await scrollPage.evaluate(twin.scrollScript({ kind: "page", direction: "up" })));
      assert(up.ok && up.value.y === 0, "page up did not reverse page down", up);
      assert(await scrollPage.evaluate(() => window.scrollY) === 0, "the page did not return to its original position");
    }
  } finally {
    await scrollPage.close();
  }
});

await test("zcSelect answers the first element a person could see, past a hidden twin", async () => {
  const seen = await run({ selector: ".go" }, SELECT_BODY);
  assert(seen.ok && seen.value.id === "go-seen" && !seen.value.hidden, "the visible twin was not chosen", seen);
  const field = await run({ selector: ".who" }, SELECT_BODY);
  assert(field.value.id === "who-seen", "the visible field was not chosen", field);
  return `chose ${seen.value.id}, ${field.value.id}`;
});

await test("when every match is hidden zcSelect answers the first one, marked hidden", async () => {
  const ghost = await run({ selector: ".ghost" }, SELECT_BODY);
  assert(ghost.ok && ghost.value.id === "ghost-a" && ghost.value.hidden && ghost.value.code === null, "the all-hidden case is not marked", ghost);
  const faint = await run({ selector: ".faint" }, SELECT_BODY);
  assert(faint.value.hidden, "an opacity-0 control counts as hidden", faint);
  return JSON.stringify(ghost.value);
});

await test("zcSelect still names a missing selector and an invalid one by code", async () => {
  const missing = await run({ selector: ".nothing" }, SELECT_BODY);
  const invalid = await run({ selector: "<<<" }, SELECT_BODY);
  assert(missing.value.code === "selector_not_found", "missing", missing);
  assert(invalid.value.code === "invalid_selector", "invalid", invalid);
  return `${missing.value.code}, ${invalid.value.code}`;
});

await test("wait is true for a control whose only visible copy stands behind a hidden twin", async () => {
  const go = await run({ selector: ".go" }, WAIT_BODY);
  const ghost = await run({ selector: ".ghost" }, WAIT_BODY);
  const missing = await run({ selector: ".nothing" }, WAIT_BODY);
  const invalid = await run({ selector: "<<<" }, WAIT_BODY);
  assert(go.ok && go.value === true, "the visible twin does not satisfy the wait", go);
  assert(ghost.ok && ghost.value === false, "an all-hidden match satisfies the wait", ghost);
  assert(missing.ok && missing.value === false, "a missing selector satisfies the wait", missing);
  assert(!invalid.ok && invalid.code === "invalid_selector", "an invalid selector is not refused by name", invalid);
  return "go:true ghost:false missing:false invalid:refused";
});

await test("click presses the visible twin and refuses when every match is hidden", async () => {
  const pressed = await run({ selector: ".go" }, CLICK_BODY);
  const log = await page.evaluate(() => document.getElementById("log").textContent);
  assert(pressed.ok, "the click was refused", pressed);
  assert(log === "go-seen;", "the visible twin was not the one pressed", log);
  const ghost = await run({ selector: ".ghost" }, CLICK_BODY);
  assert(!ghost.ok && ghost.code === "element_not_visible", "an all-hidden match is not refused as not visible", ghost);
  return `pressed ${log} refused ${ghost.code}`;
});

await test("a press told the held words leaves a control that says it pays or deletes unpressed", async () => {
  // What a walk's press is told (`confirm::held_on_this_walk`).
  const held = [
    { kind: "payment", words: ["결제", "pay"] },
    { kind: "transfer", words: ["이체", "transfer"] },
    { kind: "delete", words: ["삭제", "delete"] },
  ];
  const before = await page.evaluate(() => document.getElementById("log").textContent);
  // By the words of the button the pressed element stands in, and by a title.
  const pay = await run({ selector: ".pay-words", held }, CLICK_BODY);
  const drop = await run({ selector: ".drop", held }, CLICK_BODY);
  const after = await page.evaluate(() => document.getElementById("log").textContent);
  assert(!pay.ok && pay.code === "held_press" && pay.kind === "payment" && pay.said === "지금 결제하기", "a payment was not held", pay);
  assert(!drop.ok && drop.code === "held_press" && drop.kind === "delete", "a deletion named by its title was not held", drop);
  assert(after === before, "a held control was sent an event", { before, after });
  // A control that says none of them is pressed as ever, and so is the same
  // payment button on a press that is told no words.
  const plain = await run({ selector: ".go", held }, CLICK_BODY);
  const watched = await run({ selector: ".pay" }, CLICK_BODY);
  const log = await page.evaluate(() => document.getElementById("log").textContent);
  assert(plain.ok && watched.ok && log === `${before}go-seen;pay;`, "a plain press, or a watched one, was held", { plain, watched, log });
  return `held ${pay.kind}, ${drop.kind}; pressed ${log.slice(before.length)}`;
});

/* The words a press is held by are looked for as the window looks for them (`guarded::folded`): a phrase split over two
 * lines or by a hyphen is the phrase, a word the table writes with a space on each side counts whole, and one with two
 * counts only as all the control says. */
await test("a_held_press_finds_a_split_phrase_and_wire_is_not_wireless", async () => {
  const told = await browser.newPage();
  try {
    await told.setContent("<button id=two>Place<br>order</button><button id=dash>Top-up</button><button id=wire>Wire</button><button id=less>Wireless headphones</button><button id=order>Order</button><button id=history>Order history</button>");
    const held = [{ kind: "payment", words: ["place order", "top up", "  order  "] }, { kind: "transfer", words: [" wire "] }];
    const said = [];
    for (const selector of ["#two", "#dash", "#wire", "#less", "#order", "#history"]) said.push(JSON.parse(await told.evaluate(script({ selector, held }, CLICK_BODY))).kind ?? "pressed");
    assert(said.join() === "payment,payment,transfer,pressed,payment,pressed", "what each is held by", said);
    return said.join(" ");
  } finally { await told.close(); }
});

/* A Flow asks the same question after its page changes. Reusing detached
 * highlight nodes must not turn yesterday's answer into today's oracle. */
async function findFixture(runCase) {
  const findPage = await browser.newPage();
  try {
    await findPage.setContent('<p id="status">Ready</p><div id="added"></div>');
    await findPage.evaluate(FIND_INSTALL);
    await runCase(findPage);
  } finally { await findPage.close(); }
}

await test("find rechecks replaced page text with the same query in the same task", () => findFixture(async (findPage) => {
  const counts = await findPage.evaluate(() => {
    const find = window.__zerocodeFind;
    const before = find.run("Ready", true, false).count;
    document.getElementById("status").textContent = "Working";
    return [before, find.run("Ready", true, false).count];
  });
  assert(JSON.stringify(counts) === "[1,0]", "a removed match remained present", counts);
}));

await test("find discovers new matches after an empty same-query result", () => findFixture(async (findPage) => {
  const counts = await findPage.evaluate(() => {
    const find = window.__zerocodeFind;
    const before = find.run("Finished", true, false).count;
    document.getElementById("added").appendChild(document.createTextNode("Finished"));
    return [before, find.run("Finished", true, false).count];
  });
  assert(JSON.stringify(counts) === "[0,1]", "an added match stayed absent", counts);
}));

await test("find invalidates edited characters and mutations delivered between calls", () => findFixture(async (findPage) => {
  await findPage.evaluate(() => {
    window.__zerocodeFind.run("Ready", true, false);
    document.querySelector("mark").firstChild.nodeValue = "Working";
  });
  const result = await findPage.evaluate(() => window.__zerocodeFind.run("Ready", true, false));
  assert(result.count === 0 && result.index === 0, "edited characters stayed matched", result);
}));

await test("find still cycles both ways on unchanged text and clears only its own marks", () => findFixture(async (findPage) => {
  const state = await findPage.evaluate(() => {
    const find = window.__zerocodeFind;
    document.getElementById("status").textContent = "Ready Ready";
    const hits = [find.run("Ready", true, false), find.run("Ready", true, false), find.run("Ready", false, false)];
    find.clear();
    return { hits, text: document.getElementById("status").textContent, marks: document.querySelectorAll("[data-zc-find]").length };
  });
  assert(JSON.stringify(state.hits.map((hit) => hit.index)) === "[1,2,1]" && state.hits.every((hit) => hit.count === 2), "unchanged matches no longer cycle", state);
  assert(state.text === "Ready Ready" && state.marks === 0, "clear damaged the page", state);
}));

await test("a button is not typed into", async () => {
  const buttonPage = await browser.newPage();
  await buttonPage.setContent('<button id="accept">Accept</button>');
  const typed = JSON.parse(await buttonPage.evaluate(script({ selector: "#accept", text: "x", road: "keys" }, TYPE_BODY)));
  assert(!typed.ok && typed.code === "element_not_editable", "a button is not typed into", typed);
  await buttonPage.close();
  return typed.code;
});

/* ---- One look, a press's settle, the look's pin (t-6721) ----
 *
 * The marks page script now reads, in the SAME synchronous pass as the
 * numbers, what the page holds beside them: its document, the numbered
 * fields, and the containers, images and rows a goal may be about — under
 * the keys the walk's question reads (`screen_action::snapshot`). A press by
 * number re-proves the document and the field's value at the moment it
 * presses, and then the page settles on its document's own stillness —
 * never on a painted frame, which a hidden tab never paints. Observation
 * moves no focus, no selection and no scroll. Every constant below is read
 * from the Rust the pane runs, never restated. */
const CORE = await readFile(resolve(UI, "../crates/zerocode-core/src/agent_browser.rs"), "utf8");
const MARK_HELPERS = rustText(DOOR, "BROWSER_MARK_HELPERS");
const MARKS_BODY = rustText(DOOR, "BROWSER_MARKS_BODY");
const REMEASURE_BODY = rustText(DOOR, "BROWSER_REMEASURE_BODY");
const OBSERVE_HELPERS = rustText(DOOR, "BROWSER_OBSERVE_HELPERS");
const SETTLE_BODY = rustText(DOOR, "BROWSER_SETTLE_BODY");
const SETTLE_QUIET_MS = rustNumber(CORE, "BROWSER_SETTLE_QUIET_MS");
const SETTLE_MS = rustNumber(CORE, "BROWSER_SETTLE_MS");
const CANDIDATE_CAP = rustNumber(JEV, "SCREEN_CANDIDATE_CAP");
const MARKS_REQUEST = twin.MARKS_REQUEST;
const KEYS = MARKS_REQUEST.keys;
/* The settle's watch is kept under the guest's own slot name
 * (`settle_watch`, cmd/browser.rs), read from the one file both sides read. */
const WATCH = (await readFile(resolve(UI, "browser-guest-key.txt"), "utf8")).trim();
const SETTLE_REQUEST = { watch: WATCH, busy: (rustList(CORE, "BROWSER_SETTLE_BUSY") || []).join(","), parseWait: rustNumber(CORE, "BROWSER_PARSE_WAIT_MS") };
/* The page says a field holds a secret under the door's own word — the
 * encoder hides every key that names a secret — and the door answers it
 * under the question's key (`look_of`, cmd/browser.rs). */
const need = (name, value) => assert(value !== null && value !== undefined && value !== "", `${name} is not in the Rust the pane runs`);
const lookScript = () => { need("BROWSER_MARKS_BODY", MARKS_BODY); need("BROWSER_OBSERVE_HELPERS", OBSERVE_HELPERS);
  return script(MARKS_REQUEST, `${OBSERVE_HELPERS}\n${MARK_HELPERS}\n${MARKS_BODY}`); };
const remeasureScript = (selector, up = 0) => { need("BROWSER_OBSERVE_HELPERS", OBSERVE_HELPERS);
  return script({ selector, up, besideCap: MARKS_REQUEST.besideCap }, `${OBSERVE_HELPERS}\n${MARK_HELPERS}\n${REMEASURE_BODY}`); };
const settleScript = () => { need("BROWSER_SETTLE_BODY", SETTLE_BODY); need("BROWSER_OBSERVE_HELPERS", OBSERVE_HELPERS);
  return script(SETTLE_REQUEST, `${OBSERVE_HELPERS}\n${SETTLE_BODY}`); };
const pressScript = (selector, expect) => script({ selector, expect },
  `${OBSERVE_HELPERS || ""}\n${CLICK_BODY}`);
const evalJson = async (target, source) => JSON.parse(await target.evaluate(source));
/* A tab nobody is looking at, as far as the page can tell: hidden, and no
 * animation frame ever comes — every call is counted. Written into the page
 * itself, first thing, so it holds for the document the content makes. */
const HIDDEN = `<script>
  Object.defineProperty(document, "hidden", { get: () => true });
  Object.defineProperty(document, "visibilityState", { get: () => "hidden" });
  window.__frames = 0;
  window.requestAnimationFrame = () => { window.__frames += 1; return 0; };
</script>`;
const SNAPSHOT_FIXTURE = `<!doctype html><title>snapshot fixture</title>
<style>body{font:13px system-ui;margin:8px} img{display:inline-block;width:120px;height:40px} img.icon{width:16px;height:16px} input,select,textarea,button{font:inherit;margin:2px}</style>
<header><nav aria-label="site"><ul><li><a href="#home" id="home">Home</a></li><li><a href="#deals">Deals</a></li></ul></nav><img id="logo" alt="Shop logo"></header>
<main><h1>Travel search</h1>
<form onsubmit="return false">
<label>Origin <input id="origin" placeholder="From" value="Zurich"></label>
<label>Destination <input id="destination" placeholder="City" value="Lon"></label>
<label for="when">When</label><input id="when" type="date">
<input id="pw" type="password" aria-label="Password" value="hunter2">
<label>Size <select id="size"><option>S</option><option selected>M</option></select></label>
<span id="note-label">Note for the host</span><textarea id="note" aria-labelledby="note-label"></textarea>
<label><input id="agree" type="checkbox" checked> I agree</label>
<button type="button" id="search">Search</button><input type="submit" id="go" value="Go">
</form>
<section><h2>Results</h2><ul id="results" role="list" aria-label="Search results">
<li role="listitem"><img alt="iPhone 16 Pro, black"><span>iPhone 16 Pro 256GB — in stock</span> <button id="add">Add</button></li>
<li role="listitem"><img alt="iPhone 16 case"><span>iPhone 16 silicone case</span></li>
<li role="listitem"><img class="icon" alt=""><span>USB-C to USB-C cable 1 m</span></li>
</ul></section>
<div style="height:2000px"></div><img id="below" alt="Far below"></main>`;

/* A password field is judged once, for typing and for looking alike: the
 * platform's own facts — `type=password`, or the `current-password` a form
 * declares — and nothing else, in the one helper both scripts read. */
await test("a_secret_field_is_judged_once_for_typing_and_looking", async () => {
  assert(/const zcSecretField = /.test(HELPERS), "the rule is not one helper in the door's helpers");
  for (const word of ["\"password\"", "\"current-password\""]) assert(HELPERS.includes(word), `the helper lost ${word}`);
  assert(TYPE_BODY.includes("zcSecretField(element)"), "the typing does not read the one rule");
  const judged = await browser.newPage();
  try {
    await judged.setContent(`<form>
      <input id="password" type="password"><input id="current" autocomplete="current-password">
      <input id="Upper" type="PASSWORD"><input id="text"><input id="email" type="email" autocomplete="username">
      <input id="fresh" type="text" autocomplete="new-password"><textarea id="area"></textarea>
      <div id="editable" contenteditable="true">x</div></form>`);
    const expected = { password: true, current: true, Upper: true, text: false, email: false, fresh: true, area: false, editable: false };
    const typed = {};
    for (const id of Object.keys(expected)) {
      const answer = await evalJson(judged, script({ selector: "#" + id, text: "x", road: "keys" }, TYPE_BODY));
      typed[id] = answer.ok ? answer.value.secureField === true && answer.value.method === "held" : null;
    }
    assert(JSON.stringify(typed) === JSON.stringify(expected), "the typing's judgment changed", typed);
    const look = await evalJson(judged, lookScript());
    const looked = {};
    for (const face of look.value.faces) if (face.field) looked[face.selector.slice(1)] = face.field.masked;
    assert(JSON.stringify(looked) === JSON.stringify(expected), "the look judges another way than the typing", looked);
    return JSON.stringify(typed);
  } finally { await judged.close(); }
});

/* A control that declares no kind — a tree's `<a>` with no address, a filter's
 * label over a hidden box, an icon a framework listens on — is one a person
 * presses all the same, and a walk can press only what has a number. Each is
 * numbered once, in the page's order; what only looks pressable (words inside
 * a control, a box around a link, a page that shows a pointer everywhere) is
 * not. */
const PLAIN_FIXTURE = `<!doctype html><title>plain controls</title>
<style>body{font:16px system-ui;margin:8px} .p{cursor:pointer} .gone{position:absolute;opacity:0;width:0;height:0} .clipped{position:absolute;width:1px;height:1px;margin:0;overflow:hidden;clip:rect(0,0,0,0)} input,button{font:inherit}</style>
<button id="first" class="p"><span class="p">First</span></button>
<ul><li><a id="branch" class="p" data-id="2">Chapter two <b>of six</b></a></li></ul>
<div><input type="checkbox" class="gone" id="site" value="18"><label for="site" id="site-label">Ruins</label></div>
<ul><li style="position:relative"><input type="checkbox" class="clipped" id="sent" value="22"><label for="sent" id="sent-label">Tablets</label></li></ul>
<div><input type="checkbox" id="seen" value="19"><label for="seen" id="seen-label" class="p">Tombs</label></div>
<div><input type="checkbox" class="gone" id="off" value="20" disabled><label for="off" id="off-label" class="p">Closed</label></div>
<fieldset disabled><input type="checkbox" class="gone" id="shut" value="21"><label for="shut" id="shut-label" class="p">Shut</label></fieldset>
<div><i id="glass" title="Find" ng-click="find()">o</i></div>
<div id="card" class="p"><a href="#inside" id="inside">A linked card</a> with words</div>
<div id="buy" class="p">지금 결제하기</div>
<div id="story" class="p">${"A long story in a box that shows a pointer. ".repeat(12)}</div>
<div id="wordless" class="p" style="width:20px;height:20px"></div>
<p id="words">Only words</p>
<button id="last">Last</button>
<div style="height:2000px"></div><div id="below" class="p">Far below</div>`;

await test("a_look_numbers_the_controls_that_declare_no_kind_once_each_in_the_pages_order", async () => {
  const look = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
    await look.setContent(PLAIN_FIXTURE);
    const answer = await evalJson(look, lookScript());
    assert(answer.ok, "the look was refused", answer);
    const said = answer.value.faces.filter((face) => face.hit).map((face) => [face.selector, face.role, face.label].join(" · "));
    const wanted = ["#first · button · First", "#branch · link · Chapter two of six", "#site-label · checkbox · Ruins", "#sent-label · checkbox · Tablets",
      "#seen · checkbox · Tombs", "#glass ·  · o", "#inside · link · A linked card", "#buy ·  · 지금 결제하기", "#last · button · Last"];
    assert(JSON.stringify(said) === JSON.stringify(wanted), "the numbered controls", said);

    // The number presses what the look named: the label's own box, and the
    // re-measure that proves the pin reads the same face.
    for (const face of answer.value.faces.filter((one) => one.hit)) {
      const again = await evalJson(look, remeasureScript(face.selector));
      assert(["tag", "role", "label"].every((key) => again.value[key] === face[key]), "the pin reads another face", [face, again.value]);
    }
    for (const box of ["site", "sent"]) {
      assert((await evalJson(look, pressScript(`#${box}-label`, undefined))).ok, "the label was not pressed", box);
      assert(await look.evaluate((id) => document.getElementById(id).checked, box), "the label's box was not ticked", box);
    }

    // A plain box that pays is held on a walk as a button that pays is.
    const held = await evalJson(look, script({ selector: "#buy", held: [{ kind: "payment", words: ["결제"] }] }, CLICK_BODY));
    assert(held.ok === false && held.code === "held_press" && held.kind === "payment", "a plain payment was pressed", held);

    // A page that shows a pointer everywhere says nothing by it.
    await look.addStyleTag({ content: "body { cursor: pointer }" });
    const everywhere = await evalJson(look, lookScript());
    const extra = everywhere.value.faces.filter((face) => ["#words", "#buy", "#card"].includes(face.selector));
    assert(extra.length === 0, "a pointer over the whole page numbered its words", extra);
  } finally { await look.close(); }
});

/* A shelf draws one button under every thing on it. Its number alone does not
 * say whose it is, so a control that shares its name carries the words of the
 * card around it, and in a list the press by number reads them again: one that
 * slid one place down has another card's button under the same path and place. */
const SHELF = [["Shoes", "$59"], ["Hat", "$19"], ["Socks", "$3"]];
const SHELF_FIXTURE = `<!doctype html><title>shelf</title>
<style>body{font:16px system-ui;margin:8px} .c{display:flex;justify-content:space-between;width:300px} .i{width:20px;height:20px} span{cursor:pointer}</style>
<h1>Today</h1><button id="all">See all</button>
<div>Top story <button>Search</button></div><div><p>Archive <button>Search</button></p></div>
<div id="shelf">${SHELF.map(([name, price]) => `<div class="c"><div><b>${name}</b> <i>${price}</i></div><div><button>Add</button></div></div>`).join("")}</div>
<h4>Orbit <span>[show]</span></h4><h4>Discovery <span>[show]</span></h4>
<ul><li>Letter from Ann <button class="i"></button></li><li>Letter from Bo <button class="i"></button></li></ul>
<div style="height:2000px"></div><div>Far away <button>See more</button></div><div>Farther <button>See more</button></div>`;

await test("controls_of_one_name_say_whose_they_are_and_a_press_by_number_reads_it_again", async () => {
  const look = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
    await look.setContent(SHELF_FIXTURE);
    const read = async () => (await evalJson(look, lookScript())).value.faces.filter((face) => face.hit);
    const faces = await read();
    const said = faces.map((face) => `${face.label} | ${face.near ?? ""}`);
    const wanted = ["See all | ", "Search | Top story", "Search | Archive", "Add | Shoes $59", "Add | Hat $19", "Add | Socks $3", "[show] | Orbit", "[show] | Discovery", " | Letter from Ann", " | Letter from Bo"];
    assert(JSON.stringify(said) === JSON.stringify(wanted), "whose each control is", said);
    const held = faces.filter((face) => face.nearUp).map((face) => face.label);
    assert(JSON.stringify(held) === JSON.stringify(["Add", "Add", "Add", "[show]", "[show]", "", ""]), "only a list can slide one card under another's number", held);
    const hat = faces.find((face) => face.near === "Hat $19"), again = async () => (await evalJson(look, remeasureScript(hat.selector, hat.nearUp))).value;
    const same = await again();
    assert(["tag", "role", "label", "near", "x", "y"].every((key) => same[key] === hat[key]), "the same button read another way", [hat, same]);
    await look.evaluate(() => { const shelf = document.getElementById("shelf"); shelf.prepend(shelf.lastElementChild); });
    const slid = await again();
    assert(["tag", "role", "label", "x", "y"].every((key) => slid[key] === hat[key]) && slid.near === "Shoes $59", "the button under the number is another card's, and it does not say so", [hat, slid]);

    // One of a name on the screen is still one of several on the page.
    await look.evaluate(() => { document.body.style.minHeight = "4000px"; scrollTo(0, [...document.querySelectorAll("button")].find((one) => one.textContent === "See more").getBoundingClientRect().top - 680); });
    const last = (await read()).filter((face) => face.label === "See more");
    assert(last.length === 1 && last[0].near === "Far away", "a button alone on the screen", last);
  } finally { await look.close(); }
});

/* A walk asks after every press whether its words are on the page. It asks for
 * what a person reads, and it leaves the page as it was: a page that keeps its
 * own text nodes (React, Vue) writes into them later, and the next look
 * numbers the screen where the walk stands. */
await test("a count reads the words the page shows and touches nothing", async () => {
  const shown = await browser.newPage({ viewport: { width: 900, height: 600 } });
  try {
    await shown.setContent(`<p>A <a href="#x">hash map</a> stores
      keys&nbsp;and values.</p><p style="display:none">Shipping details</p>
      <p>Ready one</p><div style="height:2000px"></div><p id="live">READY two</p>`);
    const before = await shown.evaluate(() => {
      window.kept = document.getElementById("live").firstChild;
      return document.documentElement.outerHTML;
    });
    const counts = [];
    for (const words of ["a hash map stores keys and values", "Shipping details", "Ready", "Ready", " ", "nowhere"]) {
      counts.push((await evalJson(shown, twin.countScript(words))).value);
    }
    assert(JSON.stringify(counts) === JSON.stringify([1, 0, 2, 2, 0, 0].map((count) => ({ count, index: 0 }))), "the words counted", counts);
    const after = await shown.evaluate(() => ({ html: document.documentElement.outerHTML, y: scrollY }));
    assert(after.html === before && after.y === 0, "the count changed or moved the page", after);
    const written = await shown.evaluate(() => { window.kept.nodeValue = "Finished"; return document.getElementById("live").innerText; });
    assert(written === "Finished", "the page lost the text it keeps", written);
  } finally { await shown.close(); }
});

/* A control that shows only a picture says what the picture says — the words
 * a held press already reads — so a judge that reads names can choose it. */
await test("a_control_that_shows_only_a_picture_is_named_by_it", async () => {
  const look = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
    const dot = 'width="24" height="24" src="data:image/gif;base64,R0lGODlhAQABAAAAACw="';
    await look.setContent(`
      <button id="find"><img alt="Search" ${dot}></button>
      <a id="cart" href="#cart"><i aria-label="Cart" style="display:inline-block;width:24px;height:24px"></i></a>
      <input id="send" type="image" alt="Send" ${dot}>
      <div id="card" style="cursor:pointer;width:80px"><img alt="Blue bowl" ${dot}></div>
      <button id="own" aria-label="Close"><img alt="x" ${dot}></button>
      <button id="words"><img alt="star" ${dot}> Save</button>
      <button id="bare"><img alt="" ${dot}></button>
      <button id="drop"><img alt="삭제" ${dot}></button>`);
    const answer = await evalJson(look, lookScript());
    const said = answer.value.faces.filter((face) => face.hit).map((face) => face.selector + " · " + face.label);
    const wanted = ["#find · Search", "#cart · Cart", "#send · Send", "#card · Blue bowl", "#own · Close", "#words · Save", "#bare · ", "#drop · 삭제"];
    assert(JSON.stringify(said) === JSON.stringify(wanted), "the names", said);
    // What a look can name, a held press reads: a picture's words hold as the control's own do.
    const words = { delete: "삭제", transfer: "send" };
    for (const [selector, kind] of [["#drop", "delete"], ["#send", "transfer"]]) {
      const held = await evalJson(look, script({ selector, held: [{ kind, words: [words[kind]] }] }, CLICK_BODY));
      assert(held.ok === false && held.code === "held_press" && held.kind === kind, "a control named by its picture was pressed", [selector, held]);
    }
  } finally { await look.close(); }
});

await test("one_snapshot_contains_controls_values_and_context_from_one_epoch", async () => {
  const look = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
    await look.setContent(SNAPSHOT_FIXTURE);
    const quiet = await look.evaluate(() => {
      window.__records = 0;
      new MutationObserver((records) => { window.__records += records.length; })
        .observe(document, { subtree: true, childList: true, characterData: true, attributes: true });
      return String(performance.timeOrigin);
    });
    const answer = await evalJson(look, lookScript());
    assert(answer.ok, "the look was refused", answer);
    const { faces, snapshot } = answer.value;
    assert(snapshot && snapshot[KEYS.epoch] === quiet, "the look names its document by its epoch", snapshot);
    const byId = (id) => faces.find((face) => face.selector === "#" + id);
    const field = (id) => byId(id)?.field;
    assert(field("destination")?.[KEYS.kind] === "text" && field("destination")[KEYS.value] === "Lon"
      && field("destination")[KEYS.label] === "Destination" && field("destination")[KEYS.placeholder] === "City"
      && field("destination")[KEYS.near] === "Travel search" && field("destination").masked === false,
      "a text field's words and value", field("destination"));
    assert(field("when")?.[KEYS.kind] === "date" && field("when")[KEYS.label] === "When", "a label by `for`", field("when"));
    assert(field("pw")?.masked === true && field("pw")[KEYS.value] === "" && byId("pw").valueDigest === "secret",
      "a password's value and fingerprint never leave the page", byId("pw"));
    assert(field("size")?.[KEYS.kind] === "select" && field("size")[KEYS.label] === "Size" && field("size")[KEYS.value] === "M",
      "a select's label leaves its options out", field("size"));
    assert(field("note")?.[KEYS.label] === "Note for the host", "a label by aria-labelledby", field("note"));
    assert(field("agree")?.[KEYS.kind] === "checkbox" && field("agree")[KEYS.label] === "I agree", "a checkbox", field("agree"));
    assert(!field("search") && !field("go") && !field("home"), "a button, a submit and a link are no fields", [byId("search"), byId("go")]);
    const containers = snapshot[KEYS.containers], images = snapshot[KEYS.images], rows = snapshot[KEYS.rows];
    assert(containers.length === 1 && containers[0][KEYS.selector] === "#results" && containers[0][KEYS.role] === "list"
      && containers[0][KEYS.label] === "Search results" && containers[0][KEYS.count] === 3,
      "the results list, and not the site's navigation", containers);
    assert(images.map((one) => one[KEYS.alt]).join("|") === "iPhone 16 Pro, black|iPhone 16 case"
      && images.every((one) => one[KEYS.width] >= 32 && one[KEYS.selector]),
      "the item pictures on screen — no logo in the banner, no icon, nothing below the fold", images);
    assert(rows.length === 3 && rows[0][KEYS.text].startsWith("iPhone 16 Pro 256GB") && rows.every((row) => row[KEYS.selector]),
      "the result rows, not the navigation's", rows);
    assert(rows.length <= CANDIDATE_CAP && images.length <= CANDIDATE_CAP && containers.length <= CANDIDATE_CAP, "the table's cap");
    assert(await look.evaluate(() => window.__records) === 0, "the look wrote nothing to the page");

    // Page code the look itself runs (a value getter) changes the document
    // under it: an earlier control's words and an earlier field's value. The
    // answer is one state — the one after — never the half before.
    await look.evaluate(() => {
      const destination = document.getElementById("destination");
      const own = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value");
      let fired = false;
      Object.defineProperty(destination, "value", { configurable: true, set(v) { own.set.call(this, v); },
        get() {
          if (!fired) {
            fired = true;
            document.getElementById("home").textContent = "Start";
            own.set.call(document.getElementById("origin"), "Geneva");
            const row = document.createElement("li");
            row.setAttribute("role", "listitem");
            row.textContent = "New arrival";
            document.getElementById("results").append(row);
          }
          return own.get.call(this);
        } });
    });
    const moved = await evalJson(look, lookScript());
    assert(moved.ok, "a document that moved once is read again, not refused", moved);
    const again = (id) => moved.value.faces.find((face) => face.selector === "#" + id);
    assert(again("home").label === "Start", "the control read before the change is read after it", again("home"));
    assert(again("origin").field[KEYS.value] === "Geneva", "the field read before the change is read after it", again("origin"));
    assert(moved.value.snapshot[KEYS.rows].some((row) => row[KEYS.text] === "New arrival"), "the row the change added is there");

    // A value changed by the read's own page code, with no change to the
    // document a watch could see: the second read of every field's value
    // catches it, and the answer is the state after.
    await look.evaluate(() => {
      const destination = document.getElementById("destination");
      const own = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value");
      let fired = false;
      Object.defineProperty(destination, "value", { configurable: true, set(v) { own.set.call(this, v); },
        get() {
          if (!fired) { fired = true; own.set.call(document.getElementById("origin"), "Bern"); }
          return own.get.call(this);
        } });
    });
    const quietly = await evalJson(look, lookScript());
    const origin = quietly.value.faces.find((face) => face.selector === "#origin");
    assert(quietly.ok && origin.field[KEYS.value] === "Bern", "a value changed under the read is read after it", origin);

    // A document that moves on every read cannot be read in one state: the
    // look says so and hands over nothing of it.
    await look.evaluate(() => {
      const destination = document.getElementById("destination");
      const own = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value");
      Object.defineProperty(destination, "value", { configurable: true, set(v) { own.set.call(this, v); },
        get() { document.getElementById("home").textContent += "!"; return own.get.call(this); } });
    });
    const moving = await evalJson(look, lookScript());
    assert(!moving.ok && moving.code === "document_moving" && moving.value === undefined, "a moving document is refused whole", moving);
    return `${faces.length} faces, ${images.length} images, ${rows.length} rows`;
  } finally { await look.close(); }
});

await test("hidden_surface_short_settle_has_a_wall_deadline", async () => {
  const hidden = await browser.newPage();
  try {
    await hidden.setContent(`${HIDDEN}<button id="go">Go</button><p id="status">Ready</p><script>
      document.getElementById("go").addEventListener("click", () => { document.getElementById("status").textContent = "Went"; });
    </script>`);
    const epoch = await hidden.evaluate(() => String(performance.timeOrigin));
    const pressed = await evalJson(hidden, pressScript("#go", { epoch, value: null, watch: WATCH }));
    assert(pressed.ok && typeof pressed.value.pressedAt === "number", "the press answers the page's clock", pressed);
    await new Promise((done) => setTimeout(done, SETTLE_QUIET_MS + 20));
    const first = await evalJson(hidden, settleScript());
    assert(first.ok && first.value.hidden === true && first.value.watched === true, "a hidden page answers its facts", first);
    assert(first.value.documentEpoch === epoch && first.value.last >= pressed.value.pressedAt,
      "the watch the press set saw the press's own change", { pressed: pressed.value, first: first.value });
    // The watch stood before the press's first event, so the very first
    // poll, a quiet window later, already finds the document still — a watch
    // set by that poll would start its count there.
    assert(first.value.now - Math.max(first.value.last, pressed.value.pressedAt) >= SETTLE_QUIET_MS,
      "the first poll knew how long the document had stood still", first.value);
    const later = await evalJson(hidden, settleScript());
    assert(later.value.now - Math.max(later.value.last, pressed.value.pressedAt) >= SETTLE_QUIET_MS,
      "a hidden document that stood still says so, well inside the wall", later.value);
    assert(await hidden.evaluate(() => window.__frames) === 0, "no animation frame was asked for");

    // A hidden page that never stands still: over the whole wall, never a
    // quiet window — the page says what it is doing and keeps saying it.
    await hidden.evaluate(() => { let n = 0; window.__ticker = setInterval(() => { document.getElementById("status").textContent = "tick " + (n += 1); }, 10); });
    const began = Date.now();
    const stills = [];
    while (Date.now() - began < SETTLE_MS) {
      const facts = (await evalJson(hidden, settleScript())).value;
      stills.push(facts.now - facts.last);
    }
    const moving = stills.filter((still) => still < SETTLE_QUIET_MS).length;
    // A loaded machine may stall the page's timers once; the document
    // still reads as changing at nearly every poll.
    assert(moving >= stills.length * 0.8, "a document changing every 10 ms read as still", stills);
    const quietest = Math.max(...stills);
    await hidden.evaluate(() => clearInterval(window.__ticker));

    // Another document in the pane is another epoch.
    await hidden.goto("data:text/html,<p>elsewhere</p>");
    const replaced = await evalJson(hidden, settleScript());
    assert(replaced.value.documentEpoch !== epoch, "a replaced document names another epoch", replaced.value);
    return `still after ${Math.round(later.value.now - pressed.value.pressedAt)} ms; moving ${moving}/${stills.length} polls (stillest ${Math.round(quietest)} ms)`;
  } finally { await hidden.close(); }
});

/* A link's page can commit long before its controls arrive. The look says the
 * document is still being parsed, so the door reads it again (`read_parsed`)
 * instead of answering a page with nothing on it. */
await test("a_look_says_when_its_document_is_still_being_parsed", async () => {
  let finish;
  const server = createServer((_, answer) => {
    answer.writeHead(200, { "Content-Type": "text/html; charset=utf-8" });
    answer.write(`<!doctype html><title>next</title>${"<!-- -->".repeat(300)}`);
    finish = () => answer.end("<h1>Arrived</h1><button>Continue</button>");
  });
  await new Promise((done) => server.listen(0, "127.0.0.1", done));
  const slow = await browser.newPage();
  try {
    await slow.goto(`http://127.0.0.1:${server.address().port}/`, { waitUntil: "commit" });
    const early = await evalJson(slow, lookScript());
    assert(early.ok && early.value.loading === true && early.value.faces.length === 0,
      "a page still arriving did not say so", early);
    finish();
    await slow.waitForLoadState("domcontentloaded");
    const whole = await evalJson(slow, lookScript());
    assert(whole.ok && whole.value.loading === false && whole.value.faces.length === 1,
      "a parsed page still said it was arriving", whole);
    return `${early.value.faces.length} then ${whole.value.faces.length} controls`;
  } finally {
    await slow.close();
    server.closeAllConnections();
    await new Promise((done) => server.close(done));
  }
});

/* A frame's page arrives on its own: the page around it answers a look at once, with the frame's old page or with
 * none. So the look says a frame is still to show its page, and the door reads it again (`read_parsed`) — for every
 * page the frame is sent to, and never longer than the wait: a link to a file says it leaves too, and stays. */
await test("a_look_says_when_a_frame_on_screen_is_still_to_show_its_page", async () => {
  const held = new Map();
  const pages = { "/one": '<a href="/two">To two</a>', "/two": '<a href="/three">To three</a>', "/three": '<a href="/file">The file</a>' };
  const server = createServer((asked, answer) => {
    const at = new URL(asked.url, "http://inside.test").pathname;
    if (at === "/") {
      answer.setHeader("Content-Type", "text/html; charset=utf-8");
      answer.end('<!doctype html><title>outer</title><iframe id="main" src="/one" style="width:400px;height:200px"></iframe><iframe src="/never" hidden></iframe>'
        + '<iframe src="/never" style="position:absolute;top:3000px"></iframe>');
    } else if (at === "/file") {
      answer.setHeader("Content-Disposition", "attachment; filename=a.txt");
      answer.end("a");
    } else held.set(at, answer);
  });
  const begin = async (at) => {
    while (!held.has(at)) await new Promise((done) => setTimeout(done, 5));
    held.get(at).setHeader("Content-Type", "text/html; charset=utf-8");
    held.get(at).write(`<!doctype html><title>${at}</title>${"<!-- -->".repeat(300)}`);
  };
  await new Promise((done) => server.listen(0, "127.0.0.1", done));
  const outer = await browser.newPage();
  const look = async (request = MARKS_REQUEST) => {
    const { value } = await evalJson(outer, script(request, `${OBSERVE_HELPERS}\n${MARK_HELPERS}\n${MARKS_BODY}`));
    return { arriving: value.arriving, loading: value.loading, faces: value.faces };
  };
  const says = async (arriving, labels, when) => {
    const now = await look();
    assert(now.arriving === arriving && now.loading === false && JSON.stringify(now.faces.map((face) => face.label)) === JSON.stringify(labels), when, now);
    return now.faces[0];
  };
  const until = async (label) => { for (let n = 0; n < 200 && (await look()).faces[0]?.label !== label; n += 1) await new Promise((done) => setTimeout(done, 5)); };
  const press = async (face) => {
    const epoch = await outer.evaluate(() => String(performance.timeOrigin));
    const pressed = await evalJson(outer, pressScript(face.selector, { epoch, value: face.valueDigest, watch: WATCH }));
    assert(pressed.ok, "the frame's link was not pressed", pressed);
  };
  try {
    await outer.goto(`http://127.0.0.1:${server.address().port}/`, { waitUntil: "commit" });
    await outer.waitForSelector("#main", { state: "attached" });
    await outer.waitForFunction(() => document.readyState !== "loading");
    await says(true, [], "a frame whose page has not come yet");
    await begin("/one");
    await says(true, [], "a frame whose page has begun to come");
    held.get("/one").end(pages["/one"]);
    await until("To two");
    // Two slow pages in a row, inside one page that never changes.
    for (const [at, was, next] of [["/two", "To two", "To three"], ["/three", "To three", "The file"]]) {
      const link = await says(false, [was], "a frame that shows its page");
      await press(link);
      await says(true, [was], `the old page of a frame on its way to ${at}`);
      const settle = (await evalJson(outer, settleScript())).value;
      assert(settle.busy === true, "a page whose frame is on its way read as settled", settle);
      const { arriving, loading } = (await evalJson(outer, twin.arriveScript(Date.now()))).value;
      assert(arriving === true && loading === false, "a look after the press was not told of the frame on its way", { arriving, loading });
      await begin(at);
      held.get(at).end(pages[at]);
      await until(next);
    }
    const file = await says(false, ["The file"], "the third page");
    await press(file);
    await says(true, ["The file"], "a link to a file says it leaves");
    await new Promise((done) => setTimeout(done, 60));
    const kept = await look({ ...MARKS_REQUEST, parseWait: 50 });
    assert(kept.arriving === false && kept.faces.length === 1, "a page that stayed was waited for past the wall", kept);
    return "blank, being parsed, leaving twice, staying";
  } finally {
    await outer.close();
    server.closeAllConnections();
    await new Promise((done) => server.close(done));
  }
});

/* A page a script draws is parsed long before it shows anything: 8 of 24 public pages had nothing to press for 0.8 to
 * 7 seconds after it. A look at one says it is still arriving, for the wait a page being parsed gets; a page that has
 * nothing to press, or had its wait, is answered as it stands. */
await test("a_look_says_when_a_page_just_parsed_has_drawn_nothing_to_press_yet", async () => {
  const drawn = await browser.newPage();
  const look = async (wait) => (await evalJson(drawn, script({ ...MARKS_REQUEST, ...(wait ? { parseWait: wait } : {}) }, `${OBSERVE_HELPERS}\n${MARK_HELPERS}\n${MARKS_BODY}`))).value;
  const open = (body) => drawn.goto(`data:text/html,${encodeURIComponent(`<!doctype html><title>drawn</title>${body}`)}`);
  try {
    await open('<div id="root"></div><script>window.draw = () => { root.innerHTML = "<button>Continue</button>"; };</script>');
    const early = await look();
    assert(early.arriving === true && early.loading === false && early.faces.length === 0, "a page that has drawn nothing yet did not say so", early);
    await drawn.evaluate(() => window.draw());
    const whole = await look();
    assert(whole.arriving === false && whole.faces.length === 1, "a page that shows its button still said it was arriving", whole);
    await open("<p>Only words</p>");
    await drawn.waitForTimeout(80);
    const words = await look(50);
    assert(words.arriving === false, "a page with nothing to press was waited for past the wait", words);
    return "nothing yet, drawn, nothing at all";
  } finally { await drawn.close(); }
});

/* A press that leaves its settle for later (t-9712) is answered with a look
 * taken the moment it was made, and the settle is finished by the pane's
 * next look: that first look must read what the press left and must not
 * itself count as a change — it only reads — so the settle it runs ahead of
 * ends exactly when it would have without it. */
await test("a_look_between_a_press_and_its_settle_reads_what_the_press_left_and_moves_no_settle", async () => {
  const hidden = await browser.newPage();
  try {
    await hidden.setContent(`${HIDDEN}<main><button id="next">Next: 2</button><p id="step">Step 1 of 4</p></main><script>
      let at = 1;
      document.getElementById("next").addEventListener("click", () => {
        at += 1;
        document.getElementById("step").textContent = "Step " + at + " of 4";
        document.getElementById("next").textContent = "Next: " + (at + 1);
      });
    </script>`);
    const epoch = await hidden.evaluate(() => String(performance.timeOrigin));
    const pressed = await evalJson(hidden, pressScript("#next", { epoch, value: null, watch: WATCH }));
    assert(pressed.ok, "the press was made", pressed);
    const first = await evalJson(hidden, lookScript());
    const lookedAt = await hidden.evaluate(() => performance.now());
    assert(first.ok, "the look right after the press read the page", first);
    const labels = first.value.faces.map((face) => face.label);
    assert(labels.includes("Next: 3"), "the first look reads what the press left", labels);
    await new Promise((done) => setTimeout(done, SETTLE_QUIET_MS + 20));
    const facts = (await evalJson(hidden, settleScript())).value;
    assert(facts.watched && facts.documentEpoch === epoch, "the press's own watch answers", facts);
    assert(facts.last <= lookedAt, "the look counted as no change", { facts, lookedAt });
    const still = facts.now - Math.max(facts.last, pressed.value.pressedAt);
    assert(still >= SETTLE_QUIET_MS, "the settle stood still since the press, the look inside it", { still, facts });
    return `first look ${Math.round(lookedAt - pressed.value.pressedAt)} ms after the press; still ${Math.round(still)} ms at the poll`;
  } finally { await hidden.close(); }
});

await test("visibility_is_not_confused_with_task_completion", async () => {
  const seen = await browser.newPage();
  try {
    // A painted page, frame after frame, whose document keeps changing on
    // every frame: visible and drawing, and not still.
    await seen.setContent(`<p id="clock">0</p><script>
      let n = 0; const tick = () => { document.getElementById("clock").textContent = String(n += 1); requestAnimationFrame(tick); };
      requestAnimationFrame(tick);
    </script>`);
    const facts = [];
    const began = Date.now();
    while (Date.now() - began < SETTLE_MS) facts.push((await evalJson(seen, settleScript())).value);
    assert(facts.every((one) => one.hidden === false), "the page was visible throughout");
    const moving = facts.filter((one) => one.now - one.last < SETTLE_QUIET_MS).length;
    assert(moving >= facts.length * 0.8, "a painted page still changing read as still", facts.slice(-3));
    assert(await seen.evaluate(() => Number(document.getElementById("clock").textContent)) > 3, "frames were painted all along");
    return `${moving}/${facts.length} polls still changing`;
  } finally { await seen.close(); }
});

await test("value_change_or_occlusion_invalidates_selected_target", async () => {
  const pinned = await browser.newPage();
  try {
    await pinned.setContent(`<style>#cover{position:fixed;left:0;top:0;width:100%;height:100%;background:#fff}</style>
      <input id="city" aria-label="City" value="Lon"><input id="pw" type="password" aria-label="Password" value="a">
      <label><input id="agree" type="checkbox"> ok</label><select id="size"><option>S</option><option>M</option></select>
      <button id="go">Go</button><p id="log"></p><script>
      window.__presses = 0;
      document.getElementById("go").addEventListener("click", () => { window.__presses += 1; });
      document.getElementById("city").addEventListener("click", () => { window.__presses += 1; });
    </script>`);
    const measure = async (selector) => (await evalJson(pinned, remeasureScript(selector))).value;
    const city = await measure("#city");
    assert(city.found && city.documentEpoch && city.valueDigest, "the re-measure names the document and the value", city);
    await pinned.fill("#city", "London");
    assert((await measure("#city")).valueDigest !== city.valueDigest, "a changed value is another digest");
    assert((await measure("#city")).label === "City", "while the words the old pin reads stayed");
    const agree = await measure("#agree");
    await pinned.check("#agree");
    assert((await measure("#agree")).valueDigest !== agree.valueDigest, "a checked box is another digest");
    const size = await measure("#size");
    await pinned.selectOption("#size", "M");
    assert((await measure("#size")).valueDigest !== size.valueDigest, "another option is another digest");
    const pw = await measure("#pw");
    await pinned.fill("#pw", "hunter2");
    assert(pw.valueDigest === "secret" && (await measure("#pw")).valueDigest === "secret", "a secret has no fingerprint");
    assert((await measure("#go")).valueDigest === null, "a button pins no value");

    const now = await measure("#city");
    const press = async (expect, selector = "#city") => evalJson(pinned, pressScript(selector, expect));
    const stale = await press({ epoch: "1.5", value: now.valueDigest, watch: WATCH });
    assert(!stale.ok && stale.code === "document_replaced", "another document refuses the press", stale);
    const typed = await press({ epoch: now.documentEpoch, value: city.valueDigest, watch: WATCH });
    assert(!typed.ok && typed.code === "value_changed", "a changed value refuses the press", typed);
    assert(await pinned.evaluate(() => window.__presses) === 0, "neither refusal pressed anything");
    await pinned.evaluate(() => { const cover = document.createElement("div"); cover.id = "cover"; document.body.append(cover); });
    const covered = await press({ epoch: now.documentEpoch, value: null, watch: WATCH }, "#go");
    assert(!covered.ok && covered.code === "element_obscured", "a covered control is not pressed", covered);
    await pinned.evaluate(() => document.getElementById("cover").remove());
    const held = await press({ epoch: now.documentEpoch, value: now.valueDigest, watch: WATCH });
    assert(held.ok && await pinned.evaluate(() => window.__presses) === 1, "the look that still holds presses once", held);
    return "document, value, checked, option, cover: refused; holding: pressed";
  } finally { await pinned.close(); }
});

/* A press goes where the control can be hit. A badge over its middle, a link whose words wrap round a picture or a
 * sticky bar over its lower half used to refuse a control a person presses beside the cover. */
await test("a_control_covered_at_its_middle_is_pressed_at_a_place_of_it_that_is_on_top", async () => {
  const under = await browser.newPage({ viewport: { width: 600, height: 500 } });
  try {
    await under.setContent(`<style>body{margin:0}
        #half,#whole{position:absolute;left:40px;width:240px;height:60px} #half{top:20px} #whole{top:120px}
        .cover{position:absolute;background:#ccc} #badge{left:120px;top:40px;width:80px;height:24px} #sheet{left:40px;top:120px;width:240px;height:60px}
        #words{position:absolute;left:40px;top:220px;width:200px;font:16px/40px monospace} #over{left:40px;top:260px;width:200px;height:40px}
        iframe{position:absolute;left:320px;top:20px;width:240px;height:120px;border:4px solid #000}</style>
      <button id="half">Save</button><div id="badge" class="cover"></div>
      <button id="whole">Delete</button><div id="sheet" class="cover"></div>
      <div id="words"><a id="line" href="#there">one two three four five six seven eight nine</a></div><div id="over" class="cover"></div>
      <iframe id="main" srcdoc="<style>body{margin:0}</style><button id='in' style='position:absolute;left:10px;top:10px;width:200px;height:60px'>Inside</button><div style='position:absolute;left:70px;top:25px;width:80px;height:30px;background:#ccc'></div>"></iframe>
      <script>window.heard = []; addEventListener("mousedown", (e) => heard.push([e.target.id, e.clientX, e.clientY]), true);</script>`);
    await under.waitForTimeout(100);
    await under.evaluate(() => { const view = document.getElementById("main").contentWindow; view.addEventListener("mousedown", (e) => heard.push([e.target.id, e.clientX, e.clientY]), true); });
    const press = (selector) => evalJson(under, script({ selector }, CLICK_BODY));
    for (const [selector, id] of [["#half", "half"], ["#line", "line"], ["#main >> #in", "in"]]) {
      const answer = await press(selector);
      assert(answer.ok, `${selector} is on top beside what covers its middle, and was refused`, answer);
      const [heard, x, y] = await under.evaluate(() => window.heard.at(-1));
      const hit = await under.evaluate(([at, left, top]) => { const root = at === "in" ? document.getElementById("main").contentDocument : document; return root.elementFromPoint(left, top).id; }, [id, x, y]);
      assert(heard === id && hit === id, `${selector} was pressed at a place something else covers`, { heard, x, y, hit });
    }
    // The rectangle answered is still the whole control's: the mark on the shield is drawn round it.
    const half = await press("#half");
    assert(JSON.stringify(half.value.rect) === "[40,20,240,60]", "the rectangle answered is not the control's", half.value.rect);
    const before = await under.evaluate(() => window.heard.length);
    const whole = await press("#whole");
    assert(whole.code === "element_obscured" && await under.evaluate(() => window.heard.length) === before, "a control covered everywhere was pressed", whole);
    return "beside a badge, on its first line, inside a frame; covered everywhere: refused";
  } finally { await under.close(); }
});

await test("background_observation_does_not_focus_another_pane", async () => {
  const context = await browser.newContext({ viewport: { width: 900, height: 600 } });
  try {
    const person = await context.newPage();
    await person.setContent(`<input id="typing" value="half a sentence"><div style="height:3000px"></div>`);
    const background = await context.newPage();
    await background.setContent(HIDDEN + SNAPSHOT_FIXTURE);
    await person.bringToFront();
    await person.focus("#typing");
    await person.evaluate(() => { document.getElementById("typing").setSelectionRange(2, 6); window.scrollTo(0, 120); });
    const where = (target) => target.evaluate(() => ({ active: document.activeElement?.id || document.activeElement?.tagName,
      start: document.activeElement?.selectionStart ?? null, end: document.activeElement?.selectionEnd ?? null,
      y: Math.round(window.scrollY), selection: String(getSelection()) }));
    const personBefore = await where(person), backgroundBefore = await where(background);
    for (const target of [background, person]) {
      assert((await evalJson(target, lookScript())).ok, "the look ran");
      assert((await evalJson(target, remeasureScript("#typing, #destination"))).ok, "the re-measure ran");
      assert((await evalJson(target, settleScript())).ok, "the settle ran");
    }
    const personAfter = await where(person), backgroundAfter = await where(background);
    assert(JSON.stringify(personAfter) === JSON.stringify(personBefore), "the person's focus, selection and scroll stayed", { personBefore, personAfter });
    assert(JSON.stringify(backgroundAfter) === JSON.stringify(backgroundBefore), "the observed tab's did too", { backgroundBefore, backgroundAfter });
    return JSON.stringify(personAfter);
  } finally { await context.close(); }
});

/* ---- The form pair (t-37883): `fields` reads every field a page draws,
 * `fill` writes a bundle and reads each field back. The scripts and their
 * tables are read from the Rust the pane runs; the pages are the bench's
 * regression scenes (tools/computer-bench/form-scenes), each a shape real
 * sites build — the door is told nothing about them. */
const SCENES = resolve(UI, "../tools/computer-bench/form-scenes");
const scene = async (name) => readFile(resolve(SCENES, name, "scene.html"), "utf8");
const readFields = async (target) => {
  const read = await evalJson(target, fieldsScript());
  assert(read.ok, "the read was refused", read);
  return read.value;
};
const fillBundle = (target, bundle, expect = null) => fillPasses((source) => evalJson(target, source), bundle, expect);
const byHandle = (read) => Object.fromEntries(read.fields.map((field) => [field.handle, field]));
const handleOf = (read, label) => {
  const found = read.fields.filter((field) => field.label === label);
  assert(found.length === 1, `one field reads "${label}"`, read.fields.map((field) => field.label));
  return found[0].handle;
};

await test("a_form_read_names_every_field_by_the_pages_own_words", async () => {
  const booking = await browser.newPage({ viewport: { width: 900, height: 600 } });
  try {
    await booking.setContent(await scene("A"));
    const read = await readFields(booking);
    const labels = read.fields.map((field) => field.label);
    const expected = ["입차일", "입차 시간", "출차일", "출차 시간", "이름", "휴대폰 (1/3)", "휴대폰 (2/3)", "휴대폰 (3/3)",
      "이메일", "차량번호", "항공편", "인원", "주차 구역", "개인정보 수집·이용 동의 (필수)"];
    assert(JSON.stringify(labels) === JSON.stringify(expected), "the page's own words, in its order, below the fold too", labels);
    const fields = Object.fromEntries(read.fields.map((field) => [field.label, field]));
    assert(fields["입차 시간"].disabled && fields["입차 시간"].kind === "select", "a list not loaded yet is off", fields["입차 시간"]);
    assert(fields["출차 시간"].options.length === 38 && fields["출차 시간"].options[0] === "05:00" && fields["출차 시간"].moreOptions === 0,
      "a select's choices by their words", fields["출차 시간"]);
    assert(fields["휴대폰 (1/3)"].maxLength === 3 && fields["휴대폰 (2/3)"].maxLength === 4, "the parts say their length");
    assert(fields["주차 구역"].kind === "radio" && JSON.stringify(fields["주차 구역"].options) === JSON.stringify(["실내", "실외"])
      && fields["주차 구역"].required, "a radio group is one field", fields["주차 구역"]);
    assert(fields["개인정보 수집·이용 동의 (필수)"].value === false, "a checkbox hidden behind its label is read", fields);
    assert(fields["이름"].section === "예약자 정보" && fields["입차일"].section === "이용 일정", "the section is the legend");
    assert(read.fields.every((field) => field.required === !["항공편", "인원"].includes(field.label)), "required as the page marks it");
    const actions = read.actions.map((action) => action.label);
    assert(actions.includes("인증요청") && actions.includes("예약하기"), "the buttons beside the fields", read.actions);
    for (const field of read.fields) {
      const found = await booking.evaluate((handle) => document.querySelectorAll(handle).length, field.handle);
      assert(found >= 1, `the handle ${field.handle} finds its field`);
    }
    assert(!labels.includes("인증번호"), "a field the page has not drawn yet is not read");
    return `${read.fields.length} fields, ${read.actions.length} buttons`;
  } finally { await booking.close(); }
});

await test("a_fill_writes_a_bundle_in_one_call_and_reads_each_back", async () => {
  const booking = await browser.newPage({ viewport: { width: 900, height: 600 } });
  try {
    await booking.setContent(await scene("A"));
    const read = await readFields(booking);
    const at = (label) => handleOf(read, label);
    const bundle = {
      [at("입차일")]: "2026.11.3", [at("입차 시간")]: "07:30", [at("출차일")]: "2026-11-07", [at("출차 시간")]: "21:00",
      [at("이름")]: "김예시", [at("휴대폰 (1/3)")]: "010", [at("휴대폰 (2/3)")]: "5550", [at("휴대폰 (3/3)")]: "0142",
      [at("이메일")]: "kim@example.com", [at("차량번호")]: "12가3456", [at("항공편")]: "SH204", [at("인원")]: 2,
      [at("주차 구역")]: "실내", [at("개인정보 수집·이용 동의 (필수)")]: true,
    };
    const filled = await fillBundle(booking, bundle);
    const statuses = filled.results.map((result) => result.status);
    assert(statuses.every((status) => status === "set"), "every field took", filled.results);
    assert(filled.passes >= 2, "the time list a date loads took a later pass", filled.passes);
    assert(filled.results[0].now === "2026-11-03", "a date as written becomes the input's own form", filled.results[0]);
    assert(filled.left.length === 0, "nothing required is left", filled.left);
    const kept = await booking.evaluate(() => {
      document.querySelector('input[name="flight"]').dispatchEvent(new Event("input", { bubbles: true }));
      const form = document.getElementById("booking");
      return { name: form.elements.name.value, email: form.elements.email.value, time: form.elements["in-time"].value,
        lot: form.querySelector('input[name="lot"]:checked')?.value, agree: document.getElementById("agree").checked };
    });
    assert(JSON.stringify(kept) === JSON.stringify({ name: "김예시", email: "kim@example.com", time: "07:30", lot: "indoor", agree: true }),
      "the framework's own state holds what was written", kept);
    const again = await fillBundle(booking, { [at("이름")]: "김예시", [at("개인정보 수집·이용 동의 (필수)")]: true });
    assert(again.results.every((result) => result.status === "same"), "a value already held is not written again", again.results);
    return `${filled.passes} passes`;
  } finally { await booking.close(); }
});

await test("a_fill_refuses_by_name_what_it_must_not_or_cannot_write", async () => {
  const odd = await browser.newPage();
  try {
    await odd.setContent(`<form><label>비밀번호 <input id="pw" type="password"></label>
      <label>사진 <input id="photo" type="file"></label><label>코드 <input id="short" maxlength="4"></label>
      <label>도시 <select id="city"><option value="">선택</option><option>부산</option><option>대구</option></select></label></form>`);
    const filled = await fillBundle(odd, { "#pw": "hunter2", "#photo": "/x.png", "#short": "12345", "#city": "광주",
      "#nowhere": "x", "<<<": "x" });
    const said = Object.fromEntries(filled.results.map((result) => [result.handle, result.status]));
    assert(JSON.stringify(said) === JSON.stringify({ "#pw": "secret", "#photo": "file", "#short": "too_long", "#city": "no_option",
      "#nowhere": "not_found", "<<<": "invalid_handle" }), "each refusal by its name", said);
    const city = filled.results.find((result) => result.handle === "#city");
    assert(JSON.stringify(city.options) === JSON.stringify(["부산", "대구"]), "a missing choice says the choices there are", city);
    const untouched = await odd.evaluate(() => [document.getElementById("pw").value, document.getElementById("short").value]);
    assert(JSON.stringify(untouched) === JSON.stringify(["", ""]), "nothing refused was written", untouched);
    const read = await readFields(odd);
    assert(read.fields.find((field) => field.handle === "#pw").masked, "a secret is read as masked");
    return JSON.stringify(said);
  } finally { await odd.close(); }
});

await test("drawn_widgets_steps_and_a_frame_are_read_and_filled_by_their_words", async () => {
  const rental = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
    await rental.setContent(await scene("B"));
    const step = async (bundle, next) => {
      const read = await readFields(rental);
      const filled = await fillBundle(rental, Object.fromEntries(Object.entries(bundle).map(([label, value]) => [handleOf(read, label), value])));
      assert(filled.results.every((result) => result.status === "set"), "every field of the step took", filled.results);
      if (next) {
        const button = read.actions.find((action) => action.label === next);
        assert(button, `the step's button ${next} is read`, read.actions);
        await rental.evaluate((handle) => document.querySelector(handle).click(), button.handle);
      }
      return { read, filled };
    };
    const one = await step({ "차종": "준중형 · 아반떼", "운전자 생년월일": "19880214", "연료": "휘발유" }, "다음");
    const model = one.read.fields.find((field) => field.label === "차종");
    assert(model.kind === "combobox", "a button that opens a list is a dropdown", model);
    const two = await step({ "반납일": "2026-11-07", "반납 장소": "기타", "보험 추가": true });
    assert(two.read.fields.find((field) => field.label === "반납일").readOnly, "a date the page keeps from typing is read-only");
    assert(two.filled.results[0].now === "2026.11.07", "the date was picked on the page's own calendar", two.filled.results[0]);
    // The scene shows 상세 장소 400 ms after 기타 is picked: the step waits for the row to show, not for a fixed
    // 450 ms — CI's loaded macOS runner fired that timer late and the read had no such field (run 42000455539).
    await rental.waitForSelector("#place-detail-row:not([hidden])", { timeout: 10_000 });
    await step({ "상세 장소": "북문 주차장" }, "다음");
    const three = await readFields(rental);
    const labels = three.fields.map((field) => field.label);
    for (const label of ["카드 소유자", "카드번호 (1/4)", "카드번호 (4/4)", "유효기간 (1/2)", "유효기간 (2/2)", "이용 약관에 동의합니다"]) {
      assert(labels.includes(label), `step 3 reads ${label}`, labels);
    }
    const framed = three.fields.find((field) => field.label === "카드 소유자");
    assert(framed.handle.includes(FORM_REQUEST.frameSeparator), "a field in a frame is named through its frame", framed);
    const at = (label) => handleOf(three, label);
    const paid = await fillBundle(rental, { [at("카드 소유자")]: "KIM YESI", [at("카드번호 (1/4)")]: "4000", [at("카드번호 (2/4)")]: "0012",
      [at("카드번호 (3/4)")]: "3456", [at("카드번호 (4/4)")]: "7899", [at("유효기간 (1/2)")]: "08", [at("유효기간 (2/2)")]: "28",
      [at("이용 약관에 동의합니다")]: true });
    const pieces = [["카드번호 (1/4)", "4000"], ["카드번호 (2/4)", "0012"], ["카드번호 (3/4)", "3456"], ["카드번호 (4/4)", "7899"]];
    // The card's expiry — two selects the page names by its words beside the number — is secret as the number is (t-41720, 2026-10-06): the fill refuses it, the stdin road picks the option the text names.
    const expiry = [["유효기간 (1/2)", "08"], ["유효기간 (2/2)", "28"]];
    const secretBoxes = [...pieces, ...expiry].map(([label]) => at(label));
    // The boxes of the card number are secret by the words the page gives them (t-41720, letter m-41895), and the expiry's selects by theirs: the fill refuses each by name, and the rest of the frame's fields and the page's took.
    assert(paid.results.filter((result) => secretBoxes.includes(result.handle)).length === 6
      && paid.results.filter((result) => secretBoxes.includes(result.handle)).every((result) => result.status === "secret"), "the four boxes of the card number and the two selects of its expiry are refused by name", paid.results);
    assert(paid.results.filter((result) => !secretBoxes.includes(result.handle)).every((result) => result.status === "set"), "and the frame's other fields and the page's took", paid.results);
    for (const [label, piece] of [...pieces, ...expiry]) {
      const typed = await evalJson(rental, twin.typeScript(at(label), piece, "setter"));
      assert(typed.ok && typed.value.method === "value-setter", `the stdin road writes ${label} in the frame`, typed);
    }
    await rental.evaluate((handle) => document.querySelector(handle).click(), three.actions.find((action) => action.label === "결제하기").handle);
    const result = await rental.evaluate(() => window.__sceneResult);
    const expected = JSON.parse(await readFile(resolve(SCENES, "B", "expected.json"), "utf8"));
    assert(JSON.stringify(result) === JSON.stringify(expected), "the page took the booking", result);
    return "3 steps";
  } finally { await rental.close(); }
});

await test("a_tab_nobody_looks_at_reads_and_fills_and_the_persons_tab_keeps_its_focus", async () => {
  const context = await browser.newContext({ viewport: { width: 900, height: 600 } });
  try {
    const person = await context.newPage();
    await person.setContent(`<input id="typing" value="half a sentence"><div style="height:3000px"></div>`);
    const background = await context.newPage();
    await background.setContent(HIDDEN + await scene("A"));
    await person.bringToFront();
    await person.focus("#typing");
    await person.evaluate(() => { document.getElementById("typing").setSelectionRange(2, 6); window.scrollTo(0, 120); });
    const where = () => person.evaluate(() => ({ active: document.activeElement?.id, start: document.activeElement?.selectionStart,
      end: document.activeElement?.selectionEnd, y: Math.round(window.scrollY) }));
    const before = await where();
    const read = await readFields(background);
    const filled = await fillBundle(background, { [handleOf(read, "이름")]: "김예시", [handleOf(read, "주차 구역")]: "실외",
      [handleOf(read, "인원")]: "3" });
    assert(filled.results.every((result) => result.status === "set"), "the hidden tab filled", filled.results);
    assert(await background.evaluate(() => window.__frames) === 0, "no frame was waited for");
    const after = await where();
    assert(JSON.stringify(after) === JSON.stringify(before), "the person's focus, selection and scroll stayed", { before, after });
    return JSON.stringify(after);
  } finally { await context.close(); }
});

/* One eval, one step (`eval_script`): the expression reads the page's
 * fields, fills them by the words it read and says what is left — the
 * script the skill teaches, run as the door runs it. The times a date loads
 * are the next call's, made when the page says they are in — never after a
 * guessed pause; `lateMs` holds them back past the scene's own 300 ms, as a
 * busy machine or a slow site does. */
const SLOT_LIST_LATE_MS = 700;
const SLOT_LIST_CAP_MS = 5_000;
const oneEvalStep = async (lateMs) => {
  const booking = await browser.newPage({ viewport: { width: 900, height: 600 } });
  try {
    await booking.setContent(await scene("A"));
    if (lateMs) {
      // The door's scripts set no timer, so the page's next one is the times its date starts.
      await booking.evaluate((ms) => {
        const onTime = window.setTimeout;
        window.setTimeout = (run, wait = 0, ...rest) => {
          window.setTimeout = onTime;
          return onTime(run, wait + ms, ...rest);
        };
      }, lateMs);
    }
    const card = JSON.parse(await readFile(resolve(SCENES, "A", "card.json"), "utf8"));
    const step = `(() => {
      const card = ${JSON.stringify(Object.fromEntries(card.facts.map((fact) => [fact.says, fact.value])))};
      const read = zerocode.fields();
      const bundle = {};
      for (const field of read.fields) {
        const words = field.label.replace(/ \\(\\d+\\/\\d+\\)$/, "");
        if (!(words in card)) continue;
        const part = field.label.match(/\\((\\d+)\\/(\\d+)\\)$/);
        bundle[field.handle] = part ? String(card[words]).split(/\\D+/)[Number(part[1]) - 1] : card[words];
      }
      const filled = zerocode.fill(bundle);
      return { statuses: filled.results.map((r) => r.label + ":" + r.status), left: filled.left.map((f) => f.label) };
    })()`;
    const first = await evalJson(booking, evalFormScript(step));
    assert(first.ok, "the one script ran", first);
    const notSet = first.value.statuses.filter((said) => !said.endsWith(":set"));
    assert(JSON.stringify(notSet) === JSON.stringify(["입차 시간:disabled"]), "all but the list a date loads took in one call", first.value);
    const loaded = await booking.waitForFunction(() => !document.getElementById("in-time").disabled, undefined,
      { timeout: SLOT_LIST_CAP_MS }).then(() => true, () => false);
    assert(loaded, `the page said within ${SLOT_LIST_CAP_MS} ms that the date's times were in`);
    const second = await evalJson(booking, evalFormScript(step));
    assert(second.value.statuses.every((said) => said.endsWith(":set") || said.endsWith(":same")), "the next call finishes it", second.value);
    return `${first.value.statuses.length} fields in one call`;
  } finally { await booking.close(); }
};
await test("one_eval_reads_fills_and_checks_a_step_by_the_words_it_read", () => oneEvalStep(0));
await test("one_eval_finishes_a_list_that_loads_late_on_the_next_call", () => oneEvalStep(SLOT_LIST_LATE_MS));

/* A fill is held to the form its agent read (m-40824): a field renamed
 * after the read, and the whole bundle is refused unwritten — on the door's
 * road and inside one eval alike; the form as read takes it. */
await test("a_fill_on_a_form_that_changed_since_its_read_writes_nothing", async () => {
  const booking = await browser.newPage({ viewport: { width: 900, height: 600 } });
  try {
    await booking.setContent(await scene("A"));
    const read = await readFields(booking);
    assert(/^\d+:[0-9a-f]+$/.test(read.fingerprint || ""), "the read carries the form's fingerprint", read.fingerprint);
    const bundle = { [handleOf(read, "이름")]: "김예시", [handleOf(read, "항공편")]: "SH204" };
    await booking.evaluate(() => { document.querySelector('input[name="flight"]').closest("tr").querySelector("th").textContent = "편명"; });
    const stale = await fillBundle(booking, bundle, read.fingerprint);
    assert(stale.stale === true && stale.passes === 1, "a renamed field makes the form stale", stale);
    const held = await booking.evaluate(() => [document.querySelector('input[name="name"]').value,
      document.querySelector('input[name="flight"]').value]);
    assert(JSON.stringify(held) === JSON.stringify(["", ""]), "nothing was written", held);
    const again = await readFields(booking);
    assert(again.fingerprint !== read.fingerprint, "the form read again is another form");
    const fresh = await fillBundle(booking, { [handleOf(again, "이름")]: "김예시", [handleOf(again, "편명")]: "SH204" }, again.fingerprint);
    assert(!fresh.stale && fresh.results.every((result) => result.status === "set"), "the form as read takes the bundle", fresh);
    const script = await evalJson(booking, evalFormScript(`(() => {
      const read = zerocode.fields();
      document.querySelector('input[name="email"]').closest("tr").remove();
      return zerocode.fill({ [read.fields.find((f) => f.label === "차량번호").handle]: "12가3456" }, read);
    })()`));
    assert(script.ok && script.value.stale === true, "one eval's fill is held to the read it made", script);
    assert(await booking.evaluate(() => document.querySelector('input[name="car"]').value) === "", "and wrote nothing");
    return `${read.fingerprint} → ${again.fingerprint}`;
  } finally { await booking.close(); }
});

/* Dates on a page's own widgets (t-37883, third part): a date field the
 * page keeps from typing is filled on its calendar — the heading read as a
 * year and a month (its numbers, or the month's name the platform knows),
 * paged with its own controls, the day of that month pressed, never a day
 * the grid borrows from the months around it — a day that says its whole
 * date is trusted first, a field that takes typing gets its own format,
 * three selects take a date's numbers, and a calendar the fill cannot read
 * is answered `no_option` with what it shows. */
const PICKERS = `<!doctype html><html lang="ko"><meta charset="utf-8"><title>pickers</title>
<style>.pop{background:#fff;border:1px solid #999;padding:4px;display:inline-block}.pop .days{display:grid;grid-template-columns:repeat(7,30px)}</style>
<form>
  <div><label for="a">출발일</label> <input id="a" readonly></div>
  <div><label for="b">Return</label> <input id="b" readonly></div>
  <div><label for="c">체크인</label> <input id="c" readonly></div>
  <div><label for="d">생일</label> <input id="d" placeholder="YYYY.MM.DD"></div>
  <div><label for="f">From</label> <input id="f" placeholder="YYYY[-MM[-DD]]"></div>
  <div><label for="g">마감일</label> <input id="g" placeholder="예) MM/DD/YYYY"></div>
  <div><label for="e">기타일</label> <input id="e" readonly></div>
  <div>방문일 <select id="vy"><option value="">년</option><option>2026</option><option>2027</option></select>
    <select id="vm"><option value="">월</option></select> <select id="vd"><option value="">일</option></select></div>
</form>
<script>
  const pad = (n) => String(n).padStart(2, "0");
  for (let m = 1; m <= 12; m += 1) document.getElementById("vm").add(new Option(m + "월", String(m)));
  for (let d = 1; d <= 31; d += 1) document.getElementById("vd").add(new Option(d + "일", String(d)));
  const svg = '<svg width="10" height="10" viewBox="0 0 10 10"><path d="M2 5h6"/></svg>';
  // One calendar, shaped per field: a heading or none, pagers as symbols or
  // as icons, days that carry their whole date or only their number.
  function calendar(input, shape) {
    input.addEventListener("click", () => {
      if (input.parentElement.querySelector(".pop")) return;
      let [y, m] = shape.start;
      const pop = document.createElement("div");
      pop.className = "pop";
      const draw = () => {
        pop.replaceChildren();
        const top = document.createElement("div");
        const pager = (step) => {
          const button = document.createElement("button");
          button.type = "button";
          if (shape.pagers === "icons") { button.innerHTML = svg; button.setAttribute("aria-label", step < 0 ? "Previous month" : "Next month"); }
          else button.textContent = step < 0 ? "‹" : "›";
          button.addEventListener("click", () => { m += step; if (m < 1) { m = 12; y -= 1; } if (m > 12) { m = 1; y += 1; } draw(); });
          return button;
        };
        const close = document.createElement("button");
        close.type = "button";
        close.textContent = "×";
        close.addEventListener("click", () => pop.remove());
        if (shape.closeFirst) top.append(close);
        if (shape.pagers) top.append(pager(-1));
        if (shape.heading) { const h = document.createElement("strong"); h.textContent = shape.heading(y, m); top.append(h); }
        if (shape.pagers) top.append(pager(1));
        pop.append(top);
        const days = document.createElement("div");
        days.className = "days";
        const first = new Date(Date.UTC(y, m - 1, 1)).getUTCDay();
        const count = new Date(Date.UTC(y, m, 0)).getUTCDate();
        const before = new Date(Date.UTC(y, m - 1, 0)).getUTCDate();
        const cell = (d, own) => {
          const button = document.createElement("button");
          button.type = "button";
          button.textContent = String(d);
          if (shape.whole && own) button.dataset.date = y + "-" + pad(m) + "-" + pad(d);
          if (own && shape.off && shape.off(y, m, d)) button.disabled = true;
          button.addEventListener("click", () => { if (!own) return; input.value = y + "-" + pad(m) + "-" + pad(d); pop.remove(); });
          days.append(button);
        };
        for (let i = first - 1; i >= 0; i -= 1) cell(before - i, false);
        for (let d = 1; d <= count; d += 1) cell(d, true);
        for (let d = 1; (first + count + d - 1) % 7 !== 0; d += 1) cell(d, false);
        pop.append(days);
      };
      draw();
      input.parentElement.append(pop);
    });
  }
  const english = (y, m) => new Intl.DateTimeFormat("en", { month: "long", timeZone: "UTC" }).format(new Date(Date.UTC(y, m - 1, 1))) + " " + y;
  calendar(document.getElementById("a"), { start: [2026, 10], heading: (y, m) => y + "년 " + m + "월", pagers: "symbols", closeFirst: true,
    off: (y, m, d) => d === 31 });
  calendar(document.getElementById("b"), { start: [2026, 11], heading: english, pagers: "icons" });
  calendar(document.getElementById("c"), { start: [2026, 12], whole: true });
  calendar(document.getElementById("e"), { start: [2026, 10], pagers: "symbols" });
</script>`;

await test("a_date_is_filled_on_the_pages_own_calendar_and_in_the_fields_own_format", async () => {
  const pickers = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
    await pickers.setContent(PICKERS);
    const filled = await fillBundle(pickers, { "#a": "2026-12-30", "#b": "2027-01-05", "#c": "2026-12-09", "#d": "2026-11-28",
      "#f": "2026-12-23", "#g": "2026-12-24", "#vy": "2026", "#vm": "11", "#vd": "04" });
    const said = Object.fromEntries(filled.results.map((result) => [result.handle, result.status]));
    assert(Object.values(said).every((status) => status === "set"), "every date took", filled.results);
    const held = await pickers.evaluate(() => ["a", "b", "c", "d", "f", "g", "vy", "vm", "vd"].map((id) => document.getElementById(id).value));
    assert(JSON.stringify(held) === JSON.stringify(["2026-12-30", "2027-01-05", "2026-12-09", "2026.11.28", "2026-12-23", "12/24/2026", "2026", "11", "4"]),
      "each field holds the asked date: paged two months past a closer, a month's name across a year, a day that says its date, the field's own format, without the words before it and the brackets of a part that may be left out, three selects", held);
    return JSON.stringify(said);
  } finally { await pickers.close(); }
});

await test("a_calendar_the_fill_cannot_read_is_answered_with_what_it_shows", async () => {
  const pickers = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
    await pickers.setContent(PICKERS);
    const filled = await fillBundle(pickers, { "#e": "2026-12-09" });
    const [only] = filled.results;
    assert(only.status === "no_option" && only.widget && only.widget.days && only.widget.pagers.length === 2,
      "no heading to read: no_option, with the calendar's days and pagers", only);
    const off = await fillBundle(pickers, { "#a": "2026-10-31" });
    assert(off.results[0].status === "no_option", "an off day is no choice", off.results[0]);
    assert(await pickers.evaluate(() => document.getElementById("a").value) === "", "and nothing was written");
    return JSON.stringify(only.widget);
  } finally { await pickers.close(); }
});

/* A calendar's own box may hold controls that page nothing (t-41387). A pager
 * is learnt by pressing a control with no words and reading the heading
 * again — so a control that SAYS it is something else (by its ARIA name, its
 * title, the picture it is drawn with, its value), and that something cannot
 * be taken back (a deletion, a send, a payment: the window's one table of
 * them, `request.holds`), is never pressed. A control with no name is pressed
 * as before — except one that says in its own markup that it submits its form
 * (`<button type="submit">`, `<input type="submit">`), whatever it is named:
 * pressed on a guess it would send the form. A `<button>` with no type at all
 * is still a candidate (calendar libraries draw their pagers so). */
const HELD_PICKERS = `<!doctype html><html lang="ko"><meta charset="utf-8"><title>held pickers</title>
<form>
  <div><label for="g">반납일</label> <input id="g" readonly></div>
  <div><label for="h">기타일</label> <input id="h" readonly></div>
  <div><label for="s">취소일</label> <input id="s" readonly></div>
  <div><label for="t">변경일</label> <input id="t" readonly></div>
</form>
<script>
  window.pressed = [];
  // The form is never really sent: a submit is counted and stopped.
  window.submitted = 0;
  document.querySelector("form").addEventListener("submit", (event) => { event.preventDefault(); window.submitted += 1; });
  const pad = (n) => String(n).padStart(2, "0");
  const dot = "data:image/gif;base64,R0lGODlhAQABAAAAACw=";
  // Controls that page nothing, each named another way — an ARIA name, a
  // title, an image's alt, an input button's value — and each counting its presses.
  const STRANGERS = '<button type="button" aria-label="삭제">🗑</button>'
    + '<button type="button" title="Submit">⏎</button>'
    + '<button type="button"><img alt="송금" src="' + dot + '"></button>'
    + '<input type="button" value="결제">';
  // Controls that say in their own markup they submit the form, with no name at all.
  const SUBMITTERS = '<button type="submit">▶</button>' + '<input type="submit" value="">';
  function calendar(input, shape) {
    input.addEventListener("click", () => {
      if (input.parentElement.querySelector(".pop")) return;
      let [y, m] = shape.start;
      const pop = document.createElement("div");
      pop.className = "pop";
      const draw = () => {
        pop.replaceChildren();
        const top = document.createElement("div");
        top.insertAdjacentHTML("beforeend", shape.controls || STRANGERS);
        for (const control of top.children) {
          control.addEventListener("click", () => window.pressed.push(
            control.getAttribute("aria-label") || control.title || control.value || (control.querySelector("img") || {}).alt || control.tagName));
        }
        const pager = (step) => {
          const button = document.createElement("button");
          // A pager drawn with no type at all, as calendar libraries do, stops the form's own submit.
          if (shape.typeless) button.addEventListener("click", (event) => event.preventDefault());
          else button.type = "button";
          button.textContent = step < 0 ? "‹" : "›";
          button.addEventListener("click", () => { m += step; if (m < 1) { m = 12; y -= 1; } if (m > 12) { m = 1; y += 1; } draw(); });
          return button;
        };
        if (shape.pagers) top.append(pager(-1));
        const heading = document.createElement("strong");
        heading.textContent = y + "년 " + m + "월";
        top.append(heading);
        if (shape.pagers) top.append(pager(1));
        pop.append(top);
        const days = document.createElement("div");
        days.className = "days";
        const first = new Date(Date.UTC(y, m - 1, 1)).getUTCDay();
        const count = new Date(Date.UTC(y, m, 0)).getUTCDate();
        const before = new Date(Date.UTC(y, m - 1, 0)).getUTCDate();
        const cell = (d, own) => {
          const button = document.createElement("button");
          button.type = "button";
          button.textContent = String(d);
          button.addEventListener("click", () => { if (!own) return; input.value = y + "-" + pad(m) + "-" + pad(d); pop.remove(); });
          days.append(button);
        };
        for (let i = first - 1; i >= 0; i -= 1) cell(before - i, false);
        for (let d = 1; d <= count; d += 1) cell(d, true);
        for (let d = 1; (first + count + d - 1) % 7 !== 0; d += 1) cell(d, false);
        pop.append(days);
      };
      draw();
      input.parentElement.append(pop);
    });
  }
  calendar(document.getElementById("g"), { start: [2026, 10], pagers: true });
  calendar(document.getElementById("h"), { start: [2026, 10], pagers: false });
  calendar(document.getElementById("s"), { start: [2026, 10], pagers: true, controls: SUBMITTERS, typeless: true });
  calendar(document.getElementById("t"), { start: [2026, 10], pagers: false, controls: SUBMITTERS });
</script>`;

await test("a_control_in_a_calendar_that_names_a_press_that_cannot_be_taken_back_is_never_pressed_to_learn_a_pager", async () => {
  const held = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
    await held.setContent(HELD_PICKERS);
    const filled = await fillBundle(held, { "#g": "2026-12-09" });
    const [only] = filled.results;
    assert(only.status === "set", "the two controls with no name still paged the calendar to the day", only);
    assert(await held.evaluate(() => document.getElementById("g").value) === "2026-12-09", "and the day is the asked one");
    const pressed = await held.evaluate(() => window.pressed);
    assert(pressed.length === 0, "no control named for a deletion, a send or a payment was pressed", pressed);
    return "paged by the nameless pair; none of the four named controls was pressed";
  } finally { await held.close(); }
});

await test("a_calendar_whose_only_candidates_name_such_presses_is_answered_with_what_it_shows_and_none_is_pressed", async () => {
  const held = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
    await held.setContent(HELD_PICKERS);
    const filled = await fillBundle(held, { "#h": "2026-12-09" });
    const [only] = filled.results;
    assert(only.status === "no_option" && only.widget && only.widget.month === "2026-10" && only.widget.pagers.length === 0,
      "no pager to page by: no_option, with the calendar's month and days and no pager", only);
    const pressed = await held.evaluate(() => window.pressed);
    assert(pressed.length === 0, "none of them was pressed to find out", pressed);
    assert(await held.evaluate(() => document.getElementById("h").value) === "", "and nothing was written");
    return JSON.stringify(only.widget);
  } finally { await held.close(); }
});

await test("a_control_that_says_it_submits_its_form_is_never_pressed_to_learn_a_pager_but_a_pager_with_no_type_still_is", async () => {
  const held = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
    await held.setContent(HELD_PICKERS);
    const filled = await fillBundle(held, { "#s": "2026-12-09" });
    const [only] = filled.results;
    assert(only.status === "set", "the pagers with no type attribute still paged the calendar to the day", only);
    assert(await held.evaluate(() => document.getElementById("s").value) === "2026-12-09", "and the day is the asked one");
    const sent = await held.evaluate(() => ({ submitted: window.submitted, pressed: window.pressed }));
    assert(sent.submitted === 0 && sent.pressed.length === 0, "no control that says it submits was pressed, and the form was never sent", sent);
    return "paged by the typeless pair; the form was not sent";
  } finally { await held.close(); }
});

await test("a_calendar_whose_only_candidates_say_they_submit_is_answered_with_what_it_shows_and_the_form_is_not_sent", async () => {
  const held = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
    await held.setContent(HELD_PICKERS);
    const filled = await fillBundle(held, { "#t": "2026-12-09" });
    const [only] = filled.results;
    assert(only.status === "no_option" && only.widget && only.widget.month === "2026-10" && only.widget.pagers.length === 0,
      "no pager to page by: no_option, with the calendar's month and days and no pager", only);
    const sent = await held.evaluate(() => ({ submitted: window.submitted, pressed: window.pressed }));
    assert(sent.submitted === 0 && sent.pressed.length === 0, "none of them was pressed to find out, and the form was never sent", sent);
    assert(await held.evaluate(() => document.getElementById("t").value) === "", "and nothing was written");
    return JSON.stringify(only.widget);
  } finally { await held.close(); }
});

/* Parts of one value with the page's unit words between them — an hour
 * and a minute (시 · 분), a year, a month and a day (년 · 월 · 일) — are one
 * caption's parts, not a caption each: the words between two parts are the
 * first part's unit. */
await test("parts_with_unit_words_between_them_are_one_captions_parts", async () => {
  const units = await browser.newPage();
  try {
    await units.setContent(`<!doctype html><html lang="ko"><meta charset="utf-8"><form>
      <div class="row"><div class="cap">출차 시각<em>*</em></div><div class="ctl">
        <select id="h"><option value="">시</option><option>00</option><option>09</option><option>18</option></select><span>시</span>
        <select id="m"><option value="">분</option><option>00</option><option>30</option></select><span>분</span></div></div>
      <div class="row"><div class="cap">생년월일</div><div class="ctl">
        <select id="y"><option value="">년</option><option>1988</option></select> 년
        <select id="mo"><option value="">월</option><option>2</option></select> 월
        <select id="d"><option value="">일</option><option>14</option></select> 일</div></div></form>`);
    const read = await readFields(units);
    const labels = read.fields.map((field) => field.label);
    assert(JSON.stringify(labels) === JSON.stringify(["출차 시각 (1/2)", "출차 시각 (2/2)", "생년월일 (1/3)", "생년월일 (2/3)", "생년월일 (3/3)"]),
      "the unit words between parts make no caption of their own", labels);
    const filled = await fillBundle(units, { [handleOf(read, "출차 시각 (1/2)")]: "18", [handleOf(read, "출차 시각 (2/2)")]: "00" });
    assert(filled.results.every((result) => result.status === "set"), "each part takes its number", filled.results);
    return labels.join(" · ");
  } finally { await units.close(); }
});

/* A field the page keeps from being typed in (its value comes from a window a button opens) and a field that takes text, side by side in one box with no caption of their own — a base
 * address and a detail line — are no parts of one value: the parts of one value are written alike. Each is named by its own words, the one by its ARIA label and the other by
 * its placeholder, and no part number says the second is the first's. */
await test("a_read_only_field_and_a_field_that_takes_text_side_by_side_are_no_parts_of_one_value_and_each_is_named_by_its_own_words", async () => {
  const mixed = await browser.newPage();
  try {
    await mixed.setContent(`<!doctype html><html lang="en"><meta charset="utf-8"><form>
      <div class="row"><span class="cap">Depot<em>*</em></span><div class="ctl">
        <input id="code" readonly aria-label="Depot code" placeholder="Depot code">
        <input id="bay" placeholder="Bay and shelf" maxlength="40"></div></div></form>`);
    const read = await readFields(mixed);
    const labels = read.fields.map((field) => field.label);
    assert(labels.length === 2 && labels.every((label) => !/\(\d+\/\d+\)/.test(label)), "neither is a numbered part", labels);
    assert(labels[0] === "Depot code" && labels[1].endsWith("Bay and shelf"), "each is named by its own words (the box's caption may stand in front of the one a placeholder names)", labels);
    const filled = await fillBundle(mixed, { [read.fields[1].handle]: "B-12" });
    assert(filled.results.length === 1 && filled.results[0].status === "set", "the field that takes text is written by its own name", filled.results);
    return labels.join(" · ");
  } finally { await mixed.close(); }
});

/* A secret the door's read says is secret is secret whole (t-41720, letter m-41895): the parts of one value — the boxes of a number, side by side under one caption — are all secret when one of
 * them is a password field, so a fill never writes one of them and no answer, read or record carries the value of any. The way in is `type` from stdin; its keys road holds before a secret part
 * as it holds before a password field. */
const SECRET_PARTS = `<!doctype html><html lang="en"><meta charset="utf-8"><form>
  <div class="row"><label for="k1">Vault number</label>
    <input id="k1" maxlength="4"> - <input id="k2" maxlength="4"> - <input id="k3" type="password" maxlength="4"> - <input id="k4" type="password" maxlength="4"></div>
  <label for="nick">Nickname</label> <input id="nick">
</form>
<script>
  document.getElementById("k1").value = "1357";
  document.getElementById("k2").value = "2468";
</script>`;

await test("parts_of_one_value_are_all_secret_when_one_of_them_is_a_password_field_so_the_read_the_fill_and_the_type_treat_them_alike", async () => {
  const held = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
    await held.setContent(SECRET_PARTS);
    const read = await readFields(held);
    const parts = read.fields.filter((field) => /^Vault number \(\d\/4\)$/.test(field.label));
    assert(parts.length === 4, "the four boxes are the parts of one value", read.fields.map((field) => field.label));
    assert(parts.every((field) => field.masked === true && field.value === ""), "all four are secret: none says its value", parts);
    assert(!JSON.stringify(read).includes("1357") && !JSON.stringify(read).includes("2468"), "and the read carries neither value", read);
    const nick = read.fields.find((field) => field.label === "Nickname");
    assert(nick && nick.masked === false, "a field outside the parts is no secret", nick);
    const filled = await fillBundle(held, { [parts[0].handle]: "9999", [nick.handle]: "Kim" });
    const byHandle = Object.fromEntries(filled.results.map((result) => [result.handle, result]));
    assert(byHandle[parts[0].handle].status === "secret" && byHandle[nick.handle].status === "set", "the fill refuses a secret part by name and writes the rest", filled.results);
    assert(await held.evaluate(() => document.getElementById("k1").value) === "1357", "and the part kept what it held");
    assert(!JSON.stringify(filled).includes("9999") && !JSON.stringify(filled).includes("1357"), "the answer of the fill carries no value of a part", filled);
    const keys = await evalJson(held, twin.typeScript(parts[1].handle, "5555", "keys"));
    assert(keys.ok && keys.value.method === "held" && keys.value.secureField === true, "the keys road holds its keys before a secret part", keys);
    const typed = await evalJson(held, twin.typeScript(parts[1].handle, "5555", "setter"));
    assert(typed.ok && typed.value.method === "value-setter", "the stdin road writes it", typed);
    assert(!JSON.stringify(typed).includes("5555"), "and says nothing of the value", typed);
    const again = await readFields(held);
    assert(!JSON.stringify(again).includes("5555"), "a read after it carries no value of a part", again);
    return parts.map((field) => field.label).join(" · ");
  } finally { await held.close(); }
});

/* A one-time code is secret as a password is: by the platform's own mark (`autocomplete="one-time-code"`), or — a page that marks nothing — by its shape (a numeric box of four to eight characters) together
 * with the words the page itself gives it (one-time, verification, security code, SMS, OTP); a row of four or more single-character numeric boxes is one code, and the boxes of one code go together. */
const ONE_TIME_CODES = `<!doctype html><html lang="en"><meta charset="utf-8"><form>
  <label for="m1">Login token</label> <input id="m1" autocomplete="one-time-code" inputmode="numeric" maxlength="6">
  <label for="s1">Verification code</label> <input id="s1" inputmode="numeric" maxlength="6">
  <label for="z1">Postal code</label> <input id="z1" inputmode="numeric" maxlength="5">
  <label for="n1">Verification note</label> <input id="n1" maxlength="6">
  <label for="l1">Verification reference</label> <input id="l1" inputmode="numeric" maxlength="12">
  <div role="group" aria-labelledby="markedLbl"><span id="markedLbl">Marked digits</span>
    <input id="a1" inputmode="numeric" maxlength="1" aria-label="Mark 1" autocomplete="one-time-code"><input id="a2" inputmode="numeric" maxlength="1" aria-label="Mark 2"><input id="a3" inputmode="numeric" maxlength="1" aria-label="Mark 3"><input id="a4" inputmode="numeric" maxlength="1" aria-label="Mark 4"></div>
  <div role="group" aria-labelledby="plainLbl"><span id="plainLbl">Plain digits</span>
    <input id="b1" inputmode="numeric" maxlength="1" aria-label="Plain 1"><input id="b2" inputmode="numeric" maxlength="1" aria-label="Plain 2"><input id="b3" inputmode="numeric" maxlength="1" aria-label="Plain 3"><input id="b4" inputmode="numeric" maxlength="1" aria-label="Plain 4"></div>
</form>`;

await test("a_one_time_code_is_secret_by_the_platforms_mark_or_by_its_shape_and_words_and_the_boxes_of_one_code_go_together", async () => {
  const held = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
    await held.setContent(ONE_TIME_CODES);
    await held.evaluate(() => { for (const id of ["m1", "s1", "z1", "n1", "l1", "a1"]) document.getElementById(id).value = "86420"; });
    const read = await readFields(held);
    const secret = Object.fromEntries(read.fields.map((field) => [field.handle.replace(/^#/, ""), field.masked === true]));
    const want = { m1: true, s1: true, z1: false, n1: false, l1: false, a1: true, a2: true, a3: true, a4: true, b1: true, b2: true, b3: true, b4: true };
    assert(JSON.stringify(secret) === JSON.stringify(want), "the mark, the shape with the words, and the boxes of one code are secret — and nothing else", secret);
    assert(!JSON.stringify(read.fields.filter((field) => field.masked)).includes("86420"), "no secret one says its value", read.fields);
    const filled = await fillBundle(held, { "#s1": "11", "#b2": "2" });
    assert(filled.results.every((result) => result.status === "secret"), "a fill writes neither", filled.results);
    assert(await held.evaluate(() => document.getElementById("s1").value) === "86420", "and the code kept what it held");
    const keys = await evalJson(held, twin.typeScript("#m1", "424242", "keys"));
    assert(keys.ok && keys.value.method === "held", "the keys road holds before a code too", keys);
    return Object.keys(secret).filter((id) => secret[id]).join(" ");
  } finally { await held.close(); }
});

/* A payment card's number and security code are secret as a password is (t-41720, letter m-41895): by the platform's own mark (`autocomplete` `cc-number`, `cc-csc`, `cc-exp`, `cc-exp-month`, `cc-exp-year`) or, a page that marks
 * nothing, by the short words the page gives them — card number, CVC, CVV, security code, in two languages. The boxes of one number go together: when one of them is secret by a mark or a word, all of them are. */
const CARD_FIELDS = `<!doctype html><html lang="en"><meta charset="utf-8"><form>
  <div class="row"><label for="p1">Card number</label>
    <input id="p1" maxlength="4"> - <input id="p2" maxlength="4"> - <input id="p3" maxlength="4"> - <input id="p4" maxlength="4"></div>
  <label for="one">Reference</label> <input id="one" autocomplete="cc-number">
  <label for="sc">Reference two</label> <input id="sc" autocomplete="billing cc-csc" maxlength="4">
  <label for="cv">CVV</label> <input id="cv" maxlength="4">
  <label for="sec">Security code</label> <input id="sec" maxlength="4">
  <label for="mon">Month</label> <input id="mon" autocomplete="cc-exp-month" maxlength="2">
  <label for="kr">카드번호</label> <input id="kr" maxlength="19">
  <div role="group" aria-labelledby="payl"><span id="payl">Payment</span>
    <input id="g1" aria-label="First" maxlength="4" autocomplete="cc-number"><input id="g2" aria-label="Second" maxlength="4"><input id="g3" aria-label="Third" maxlength="4"><input id="g4" aria-label="Fourth" maxlength="4"></div>
  <label for="holder">Card holder</label> <input id="holder" autocomplete="cc-name">
  <label for="type">Card type</label> <input id="type">
  <label for="dis">Discard number</label> <input id="dis">
  <label for="note">Note</label> <input id="note">
</form>`;

await test("a_card_number_or_security_code_is_secret_by_the_platforms_mark_or_by_the_words_the_page_gives_it_and_the_boxes_of_one_number_go_together", async () => {
  const held = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
    await held.setContent(CARD_FIELDS);
    await held.evaluate(() => { for (const id of ["p1", "p2", "p3", "p4", "one", "sc", "cv", "sec", "mon", "kr", "g1", "g2", "g3", "g4"]) document.getElementById(id).value = "4242"; });
    const read = await readFields(held);
    const secret = Object.fromEntries(read.fields.map((field) => [field.handle.replace(/^#/, ""), field.masked === true]));
    const want = { p1: true, p2: true, p3: true, p4: true, one: true, sc: true, cv: true, sec: true, mon: true, kr: true, g1: true, g2: true, g3: true, g4: true,
      holder: false, type: false, dis: false, note: false };
    assert(JSON.stringify(secret) === JSON.stringify(want), "the mark, the words and the boxes of one number are secret — and the holder, the type, a word that only holds the letters, and a note are not", secret);
    assert(!JSON.stringify(read.fields.filter((field) => field.masked)).includes("4242"), "no secret one says its value", read.fields);
    const filled = await fillBundle(held, { "#p1": "1111", "#cv": "222", "#g3": "333", "#holder": "Kim" });
    const byHandle = Object.fromEntries(filled.results.map((result) => [result.handle, result]));
    assert(byHandle["#p1"].status === "secret" && byHandle["#cv"].status === "secret" && byHandle["#g3"].status === "secret" && byHandle["#holder"].status === "set", "a fill refuses each by name and writes the holder", filled.results);
    assert(await held.evaluate(() => document.getElementById("p1").value) === "4242", "and the box kept what it held");
    assert(!JSON.stringify(filled).includes("4242") && !JSON.stringify(filled).includes("1111"), "the answer of the fill carries no value of a secret box", filled);
    const keys = await evalJson(held, twin.typeScript("#cv", "999", "keys"));
    assert(keys.ok && keys.value.method === "held" && keys.value.secureField === true, "the keys road holds before a security code", keys);
    const typed = await evalJson(held, twin.typeScript("#g2", "5555", "setter"));
    assert(typed.ok && typed.value.method === "value-setter" && !JSON.stringify(typed).includes("5555"), "the stdin road writes a box of the marked row and says nothing of the value", typed);
    return Object.keys(secret).filter((id) => secret[id]).join(" ");
  } finally { await held.close(); }
});

/* A payment card's expiry date is secret as its number is (t-41720, the supervisor's finding of 2026-10-06: the month and the year of B's and C's cards stood in the bench's
 * records): by the words the page gives the field — expiry, expiration, valid thru, MM/YY, 유효기간, 만료 — when the field stands in the form that holds the card's number or
 * security code, as an input or as a select. A coupon's expiry in a form with no card is a plain field. A secret select keeps its options readable (the page's own words),
 * never its choice; a fill refuses it by name; the stdin road picks its option by the text and says nothing of it; the keys road holds. */
const CARD_EXPIRY = `<!doctype html><html lang="ko"><meta charset="utf-8">
<form id="pay">
  <label for="cardno">카드 번호</label> <input id="cardno" maxlength="19">
  <label for="exm">유효기간 (월)</label> <input id="exm" maxlength="2">
  <label for="exy">유효기간 (년)</label> <input id="exy" maxlength="2">
  <label for="emon">Expiry month</label> <select id="emon"><option value="">MM</option><option>01</option><option>12</option></select>
  <label for="eyr">Expiry year</label> <select id="eyr"><option value="">YY</option><option value="28">2028</option></select>
  <label for="owner">Card holder</label> <input id="owner">
</form>
<form id="coupon">
  <label for="cpn">Coupon</label> <input id="cpn">
  <label for="cpuntil">유효기간</label> <input id="cpuntil">
  <label for="size">Size</label> <select id="size"><option>S</option><option selected>M</option></select>
</form>`;

await test("a_payment_cards_expiry_is_secret_by_its_words_in_the_form_that_holds_the_card_as_an_input_or_a_select_and_a_coupons_expiry_is_not", async () => {
  const held = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
    await held.setContent(CARD_EXPIRY);
    await held.evaluate(() => {
      document.getElementById("cardno").value = "4242424242424242"; document.getElementById("exm").value = "12"; document.getElementById("exy").value = "28";
      document.getElementById("emon").value = "12"; document.getElementById("eyr").value = "28"; document.getElementById("cpuntil").value = "2027-12-31";
    });
    const read = await readFields(held);
    const secret = Object.fromEntries(read.fields.map((field) => [field.handle.replace(/^#/, ""), field.masked === true]));
    const want = { cardno: true, exm: true, exy: true, emon: true, eyr: true, owner: false, cpn: false, cpuntil: false, size: false };
    assert(JSON.stringify(secret) === JSON.stringify(want), "the expiry's inputs and selects in the card's form are secret; the coupon's expiry, the holder and the sizes are not", secret);
    const masked = read.fields.filter((field) => field.masked);
    assert(masked.every((field) => field.value === ""), "no secret one says its value", masked);
    const em = read.fields.find((field) => field.handle === "#emon");
    assert(em && em.kind === "select" && em.options.includes("12") && em.options.includes("01"), "a secret select still says its options — the page's own words", em);
    const filled = await fillBundle(held, { "#exm": "11", "#emon": "01", "#cpn": "SAVE5", "#owner": "Kim" });
    const byHandle = Object.fromEntries(filled.results.map((result) => [result.handle, result]));
    assert(byHandle["#exm"].status === "secret" && byHandle["#emon"].status === "secret" && byHandle["#cpn"].status === "set" && byHandle["#owner"].status === "set",
      "a fill refuses the card's expiry by name and writes the coupon and the holder", byHandle);
    assert(await held.evaluate(() => document.getElementById("emon").value) === "12", "and the select kept its choice");
    assert(!JSON.stringify(filled).includes('"12"') && !JSON.stringify(filled).includes('"28"'), "the answer of the fill carries no choice of a secret select", filled);
    const keys = await evalJson(held, twin.typeScript("#emon", "01", "keys"));
    assert(keys.ok && keys.value.method === "held" && keys.value.secureField === true, "the keys road holds before a secret select", keys);
    const typed = await evalJson(held, twin.typeScript("#eyr", "2028", "setter"));
    assert(typed.ok && typed.value.method === "value-setter" && typed.value.secureField === true && !JSON.stringify(typed).includes("2028"),
      "the stdin road picks the option by its words and says nothing of it", typed);
    assert(await held.evaluate(() => document.getElementById("eyr").value) === "28", "the option is chosen");
    const byValue = await evalJson(held, twin.typeScript("#emon", "01", "setter"));
    assert(byValue.ok && await held.evaluate(() => document.getElementById("emon").value) === "01", "or by its value", byValue);
    const none = await evalJson(held, twin.typeScript("#emon", "13", "setter"));
    assert(!none.ok && none.code === "no_option", "a text that names no option is refused by name", none);
    return Object.keys(secret).filter((id) => secret[id]).join(" ");
  } finally { await held.close(); }
});

/* The parts of one value are written alike, but a part the page makes read-only after a choice is still one of them: the box for an address's own host that a list fills in and then keeps from being typed in
 * is part of the address as it was while it took text. Only a read-only field at the head of the row — a value that comes from a window — is no part of the typed ones (the test before this one). */
await test("a_part_the_page_makes_read_only_after_a_choice_stays_a_numbered_part_of_the_value_it_belongs_to", async () => {
  const relay = await browser.newPage();
  try {
    await relay.setContent(`<!doctype html><html lang="en"><meta charset="utf-8"><form>
      <div class="row"><span>Relay</span> <input id="rn"><span class="sep">@</span><input id="rd" placeholder="Own host">
        <select id="rs"><option value="">Own host</option><option value="a.test">a.test</option></select></div></form>
      <script>
        document.getElementById("rs").addEventListener("change", () => {
          const box = document.getElementById("rd");
          box.value = document.getElementById("rs").value;
          box.readOnly = Boolean(box.value);
        });
      </script>`);
    const names = async () => (await readFields(relay)).fields.map((field) => field.label);
    const first = await names();
    assert(first.length === 3 && first.every((label) => /^Relay \(\d\/3\)$/.test(label)), "the three boxes are the parts of one value while all of them take text", first);
    await relay.selectOption("#rs", "a.test");
    const second = await names();
    assert(JSON.stringify(second) === JSON.stringify(first), "and the same three parts once the page made the host box read-only", second);
    return second.join(" · ");
  } finally { await relay.close(); }
});

/* A count the page draws between two buttons — a number shown by an output or a span, a button before it and a button after it, in a group of their own (ARIA's `group`) — is one field of
 * kind `stepper`: named by the group's name, holding the number it shows; its two buttons are its own and are no buttons of the form. A pair of buttons around words that are no
 * whole number (a page counter), and a pair around a field of its own, are no such field. */
const BERTHS = `<!doctype html><html lang="en"><meta charset="utf-8"><form>
  <div id="berthCap">Berths <small>for grown-ups</small></div>
  <div role="group" aria-labelledby="berthCap" id="berths">
    <button type="button" id="berthLess" aria-label="Remove a berth">&minus;</button><output id="berthN">1</output><button type="button" id="berthMore" aria-label="Add a berth">+</button>
  </div>
  <div id="podCap">Pods</div>
  <div role="group" aria-labelledby="podCap" id="pods">
    <button type="button" id="podMore" aria-label="Add a pod">+</button><span id="podN">0</span><button type="button" id="podLess" aria-label="Remove a pod">&minus;</button>
  </div>
  <nav role="group" aria-label="Leaves" id="leaves"><button type="button" id="leafBack" aria-label="Back a leaf">‹</button><span>2 / 5</span><button type="button" id="leafOn" aria-label="On a leaf">›</button></nav>
  <div role="group" aria-label="Bunks" id="bunks"><button type="button" id="bunkLess" aria-label="Remove a bunk">&minus;</button><input id="bunkN" value="1" aria-label="Bunks"><button type="button" id="bunkMore" aria-label="Add a bunk">+</button></div>
  <button type="button" id="send">Send</button>
</form>
<script>
  const wire = (less, more, out, min, max) => {
    let n = min;
    const draw = () => {
      document.getElementById(out).textContent = String(n);
      document.getElementById(less).disabled = n <= min;
      document.getElementById(more).disabled = n >= max;
    };
    document.getElementById(less).addEventListener("click", () => { n -= 1; draw(); });
    document.getElementById(more).addEventListener("click", () => { n += 1; draw(); });
    draw();
  };
  wire("berthLess", "berthMore", "berthN", 1, 4);
  wire("podLess", "podMore", "podN", 0, 3);
</script>`;

await test("a_count_drawn_between_two_buttons_is_one_field_with_the_number_it_shows_and_its_buttons_are_no_buttons_of_the_form", async () => {
  const held = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
    await held.setContent(BERTHS);
    const read = await readFields(held);
    const counts = read.fields.filter((field) => field.kind === "stepper");
    assert(counts.length === 2, "the two counts are fields of kind stepper", read.fields.map((field) => [field.kind, field.label]));
    assert(counts[0].label.startsWith("Berths") && counts[0].value === "1" && counts[1].label === "Pods" && counts[1].value === "0",
      "each says its name and the number it shows", counts);
    const labels = read.actions.map((action) => action.label);
    assert(["Back a leaf", "On a leaf", "Remove a bunk", "Add a bunk", "Send"].every((one) => labels.includes(one)),
      "the page counter's buttons, the buttons around a field and the form's own button are buttons", labels);
    assert(!labels.some((one) => /berth|pod/i.test(one)), "the buttons of a count are the count's, not the form's", labels);
    assert(read.fields.filter((field) => field.kind !== "stepper").map((field) => field.label).join("|") === "Bunks",
      "a pair of buttons around a field of its own and a page counter make no stepper", read.fields.map((field) => [field.kind, field.label]));
    return counts.map((field) => `${field.label} = ${field.value}`).join(" · ");
  } finally { await held.close(); }
});

await test("a_fill_of_a_count_drawn_between_two_buttons_presses_the_button_that_moves_it_until_the_number_shows_the_asked_one_whichever_way_the_page_draws_them_and_says_where_a_limit_stops_it", async () => {
  const held = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
    await held.setContent(BERTHS);
    const read = await readFields(held);
    const counted = read.fields.find((field) => field.kind === "stepper" && field.label.startsWith("Berths"));
    assert(counted, "the count of berths is a field to fill", read.fields.map((field) => [field.kind, field.label]));
    const berths = counted.handle;
    const pods = handleOf(read, "Pods");
    const shown = (id) => held.evaluate((one) => document.getElementById(one).textContent, id);
    const up = await fillBundle(held, { [berths]: "3" });
    assert(up.results[0].status === "set" && await shown("berthN") === "3", "three berths: pressed up from one", up.results);
    const down = await fillBundle(held, { [berths]: 2 });
    assert(down.results[0].status === "set" && await shown("berthN") === "2", "a number asked as a number, pressed down", down.results);
    const flipped = await fillBundle(held, { [pods]: "2" });
    assert(flipped.results[0].status === "set" && await shown("podN") === "2", "a page that draws the plus before the minus is raised by the button that raises", flipped.results);
    const same = await fillBundle(held, { [pods]: "2" });
    assert(same.results[0].status === "same", "a count that already shows the number is not pressed", same.results);
    const past = await fillBundle(held, { [berths]: "9" });
    assert(past.results[0].status === "mismatch" && await shown("berthN") === "4" && past.results[0].now === "4",
      "past the limit it stops there and says the number it shows", past.results);
    const words = await fillBundle(held, { [berths]: "many" });
    assert(words.results[0].status === "no_option", "words that are no number are no option", words.results);
    return "set · set · set · same · mismatch at 4 · no_option";
  } finally { await held.close(); }
});

/* A dropdown drawn with no ARIA at all — a focusable box with a list beside
 * it, items filled late after another choice — is read as a field with its
 * items for choices, and filled by opening it and pressing the item. */
await test("a_focusable_box_with_a_list_beside_it_is_a_dropdown", async () => {
  const plain = await browser.newPage();
  try {
    await plain.setContent(`<!doctype html><html lang="ko"><meta charset="utf-8"><form>
      <div class="row"><div class="cap">터미널</div><div class="ctl"><select id="t"><option value="">선택</option><option value="A">A동</option><option value="B">B동</option></select></div></div>
      <div class="row"><div class="cap">주차장</div><div class="ctl"><div class="dd">
        <div class="btn" tabindex="0"><span class="val">터미널을 먼저 고르세요</span></div><ul class="list" hidden></ul></div></div></div></form>
      <script>
        const box = document.querySelector(".dd"), button = box.querySelector(".btn"), list = box.querySelector(".list");
        button.addEventListener("click", () => { list.hidden = !list.hidden; });
        list.addEventListener("click", (event) => {
          const item = event.target.closest("li");
          if (!item) return;
          button.querySelector(".val").textContent = item.textContent;
          box.dataset.value = item.dataset.value;
          list.hidden = true;
        });
        document.getElementById("t").addEventListener("change", (event) => setTimeout(() => {
          list.replaceChildren(...(event.target.value === "B" ? ["P3 단기", "P4 장기"] : ["P1 단기", "P2 장기"]).map((words, at) => {
            const item = document.createElement("li"); item.textContent = words; item.dataset.value = "p" + at; return item; }));
          button.querySelector(".val").textContent = "주차장을 고르세요";
        }, 150));
      </script>`);
    const read = await readFields(plain);
    const lot = read.fields.find((field) => field.label === "주차장");
    assert(lot && lot.kind === "dropdown", "a focusable box with a list beside it is a dropdown", read.fields);
    const filled = await fillBundle(plain, { [handleOf(read, "터미널")]: "B동", [lot.handle]: "P4 장기" });
    assert(filled.results.every((result) => result.status === "set"), "the late items are chosen by their words", filled.results);
    const shown = await plain.evaluate(() => [document.querySelector(".val").textContent, document.querySelector(".dd").dataset.value]);
    assert(JSON.stringify(shown) === JSON.stringify(["P4 장기", "p1"]), "the page took the item", shown);
    return `${filled.passes} passes`;
  } finally { await plain.close(); }
});

/* A net under every rule: what a person can press or focus beside the
 * fields that the read names no kind for — a box that shows a pointer, a
 * focusable chip with no list, a text with a click handler — is said as
 * \`unknown\` with its words and caption; what nobody can press (a notice), a
 * label of a field, a link, stays out. */
await test("a_pressable_thing_the_read_cannot_name_is_said_as_unknown", async () => {
  const odd = await browser.newPage();
  try {
    await odd.setContent(`<!doctype html><html lang="ko"><meta charset="utf-8"><form>
      <div class="row"><div class="cap">지역</div><div class="ctl"><div id="region" style="cursor:pointer">지역을 고르세요 <b>▾</b></div></div></div>
      <div class="row"><div class="cap">옵션</div><div class="ctl"><div class="chip" tabindex="0">아침 식사</div></div></div>
      <div class="row"><div class="cap">이름</div><div class="ctl"><input id="name"></div></div>
      <p class="notice">안내: 입력한 내용은 저장됩니다</p>
      <label style="cursor:pointer"><input type="checkbox" id="agree"> 동의</label>
      <a href="#help">도움말</a> <span id="more" onclick="void 0">더보기</span>
    </form>`);
    const read = await readFields(odd);
    const unknown = (read.unknowns || []).map((thing) => thing.label);
    assert(JSON.stringify(unknown) === JSON.stringify(["지역을 고르세요 ▾", "아침 식사", "더보기"]),
      "each pressable thing of no kind is said once, outermost, in the page's order — the notice, the label and the link are not", read.unknowns);
    assert(read.unknowns[0].caption === "지역" && read.unknowns[1].caption === "옵션", "with the caption beside it", read.unknowns);
    for (const thing of read.unknowns) {
      assert(await odd.evaluate((handle) => document.querySelectorAll(handle).length === 1, thing.handle), `the handle ${thing.handle} finds it`);
    }
    assert(read.fields.map((field) => field.label).join(",") === "이름,동의", "the fields are still the fields", read.fields);
    return unknown.join(" · ");
  } finally { await odd.close(); }
});

/* A field under a term (or a header) in a box of its own — no other field
 * in it — with its own words before it there, as a code box drawn under the
 * phone it was sent to, is named by those words; the parts in the term's own
 * cell, and a box with no words of its own, share the term. */
await test("a_field_in_its_own_box_under_a_term_is_named_by_its_own_words", async () => {
  const nested = await browser.newPage();
  try {
    await nested.setContent(`<!doctype html><html lang="ko"><meta charset="utf-8"><form><dl>
      <dt>휴대전화<em>*</em></dt><dd><select id="p1"><option>010</option><option>011</option></select><span>-</span>
        <input id="p2" maxlength="4"><span>-</span><input id="p3" maxlength="4">
        <div class="code"><div class="row"><span>인증번호</span><span class="w"><input id="code" maxlength="6"></span><button type="button">확인</button></div></div></dd>
      <dt>요금</dt><dd><div class="price"><input id="fee"></div></dd></dl>
      <table><tr><th>차량번호</th><td><div class="box"><span>앞자리</span><input id="car"></div></td></tr></table></form>`);
    const read = await readFields(nested);
    const labels = Object.fromEntries(read.fields.map((field) => [field.handle, field.label]));
    assert(labels["#code"] === "인증번호", "the code box is named by its own words, not the phone's term", labels);
    assert(labels["#car"] === "앞자리", "so is a box of its own under a header", labels);
    assert(String(labels["#fee"]).startsWith("요금"), "a box with no words of its own keeps the term", labels);
    assert(["#p1", "#p2", "#p3"].every((handle) => String(labels[handle]).startsWith("휴대전화")),
      "the parts in the term's own cell keep it", labels);
    return JSON.stringify(labels);
  } finally { await nested.close(); }
});

await test("a_frame_of_another_origin_is_named_not_read", async () => {
  const sealed = await browser.newPage();
  try {
    await sealed.setContent(`<form><label>이름 <input id="who"></label>
      <iframe id="card" src="data:text/html,<input id=inside>"></iframe></form>`);
    await sealed.waitForTimeout(100);
    const read = await readFields(sealed);
    assert(read.fields.length === 1 && read.fields[0].handle === "#who", "only the page's own field", read.fields);
    assert(read.sealedFrames.length === 1, "the other origin's frame is named", read.sealedFrames);
    return JSON.stringify(read.sealedFrames);
  } finally { await sealed.close(); }
});

/* A table cell with no header of its row is named by the header over its
 * column (t-41387): HTML's own table meaning, the same for any table whose
 * head says so — a `thead`, or a first row of nothing but headers, a head cell
 * that spans several columns covering each of them. A row's own header still
 * names its cells first, and a cell under no head keeps the words before it. */
await test("a_field_in_a_table_cell_with_no_row_header_is_named_by_the_header_over_its_column", async () => {
  const grid = await browser.newPage();
  try {
    await grid.setContent(`<!doctype html><html lang="en"><meta charset="utf-8"><form>
      <table><thead><tr><th>Seat</th><th colspan="2">Guest</th><th>Meal</th></tr></thead><tbody>
        <tr><td>A1</td><td><input id="first"></td><td><input id="last"></td>
          <td><select id="meal"><option value="">-</option><option>Fish</option><option>Veg</option></select></td></tr>
      </tbody></table>
      <table><tr><th>Name</th><th>Phone</th></tr><tr><td><input id="n"></td><td><input id="p"></td></tr></table>
      <table><thead><tr><td></td><th>Mon</th></tr></thead><tbody><tr><th scope="row">Morning</th><td><input id="mm"></td></tr></tbody></table>
      <table><tr><td>Voucher</td><td><input id="v"></td></tr></table>
    </form>`);
    const labels = Object.fromEntries((await readFields(grid)).fields.map((field) => [field.handle, field.label]));
    assert(labels["#first"] === "Guest #1" && labels["#last"] === "Guest #2" && labels["#meal"] === "Meal",
      "under a thead, a head cell that spans two columns covers both of them — and two fields of one name are told by number", labels);
    assert(labels["#n"] === "Name" && labels["#p"] === "Phone", "a first row of nothing but headers is the head too", labels);
    assert(labels["#mm"] === "Morning", "a row's own header still names its cell first", labels);
    assert(labels["#v"] === "Voucher", "a cell under no head keeps the words before it", labels);
    return JSON.stringify(labels);
  } finally { await grid.close(); }
});

/* The reason a field is off, and what there is to read (t-41387): a field
 * that is disabled or cannot be written says the words the page gives about
 * it — what its aria-describedby names, else its title, else the words of the
 * nearest box around it that holds no other field, minus its own labels —
 * and a field that is on says nothing more. A box the page lets scroll that
 * has more below what is shown is said; one read to its end, one with
 * nothing more to read, one holding a field and one not drawn are not. */
const REASONS = `<!doctype html><html lang="en"><meta charset="utf-8">
<style>.box{height:60px;overflow:auto;border:1px solid #999}</style>
<form>
  <div class="row"><label for="state">State</label> <select id="state" disabled aria-describedby="why-state"><option>-</option></select>
    <p id="why-state">Choose a country first.</p></div>
  <div class="row"><label for="promo">Promo code</label> <input id="promo" disabled title="Available after you create an account"></div>
  <div class="row"><label><input type="checkbox" id="accept" disabled> I have read the licence</label>
    <span class="note">Scroll the licence to its end to switch this on.</span></div>
  <div class="row"><label for="ref">Reference</label> <input id="ref" readonly value="X1">
    <small>Filled in by the shop; you cannot change it.</small></div>
  <div class="row"><label for="nick">Nickname</label> <input id="nick"><small>Shown to other guests.</small></div>
  <div id="licence" class="box"><p>Licence terms 1</p><p>2</p><p>3</p><p>4</p><p>5</p><p>6</p><p>7</p><p>8</p></div>
  <div id="read" class="box"><p>Privacy 1</p><p>2</p><p>3</p><p>4</p><p>5</p><p>6</p><p>7</p><p>8</p></div>
  <div id="short" class="box" style="height:200px"><p>One line.</p></div>
  <div id="editor" class="box"><textarea id="bio" rows="8"></textarea></div>
  <div id="gone" class="box" style="display:none"><p>1</p><p>2</p><p>3</p><p>4</p><p>5</p><p>6</p><p>7</p><p>8</p></div>
</form>
<script>document.getElementById("read").scrollTop = document.getElementById("read").scrollHeight;</script>`;

await test("a_field_that_is_off_or_cannot_be_written_says_the_words_the_page_gives_about_it", async () => {
  const why = await browser.newPage({ viewport: { width: 900, height: 900 } });
  try {
    await why.setContent(REASONS);
    const fields = byHandle(await readFields(why));
    assert(fields["#state"].hint === "Choose a country first.", "the words its aria-describedby names", fields["#state"]);
    assert(fields["#promo"].hint === "Available after you create an account", "else its title, a label having named it", fields["#promo"]);
    assert(fields["#accept"].hint === "Scroll the licence to its end to switch this on.", "else the words in its box beside its own label", fields["#accept"]);
    assert(fields["#ref"].hint === "Filled in by the shop; you cannot change it.", "a field that cannot be written, too", fields["#ref"]);
    assert(!fields["#nick"].hint, "a field that is on says nothing more", fields["#nick"]);
    return fields["#accept"].hint;
  } finally { await why.close(); }
});

await test("a_box_with_more_to_read_below_it_is_said_and_one_read_to_its_end_or_holding_a_field_is_not", async () => {
  const why = await browser.newPage({ viewport: { width: 900, height: 900 } });
  try {
    await why.setContent(REASONS);
    const read = await readFields(why);
    const boxes = (read.scrollBoxes || []).map((box) => `${box.handle} ${box.label.slice(0, 15)}`);
    assert(JSON.stringify(boxes) === JSON.stringify(["#licence Licence terms 1"]),
      "only the box with more below it: not the one read to its end, the short one, the one holding a field, the one not drawn", read.scrollBoxes);
    await why.evaluate(() => { const box = document.getElementById("licence"); box.scrollTop = box.scrollHeight; });
    assert(((await readFields(why)).scrollBoxes || []).length === 0, "and once it is read to its end it is not said again");
    return boxes.join(" · ");
  } finally { await why.close(); }
});

await test("a_fill_of_a_field_that_is_off_says_the_words_the_page_gives_about_it", async () => {
  const why = await browser.newPage({ viewport: { width: 900, height: 900 } });
  try {
    await why.setContent(REASONS);
    const filled = await fillBundle(why, { "#accept": true });
    const [only] = filled.results;
    assert(only.status === "disabled" && only.hint === "Scroll the licence to its end to switch this on.",
      "disabled, and why", only);
    return only.hint;
  } finally { await why.close(); }
});

/* The buttons a fill leaves (t-41387): a step's button that turns on once its
 * field is right, and one the page takes away, are said in the fill's own
 * answer — the agent presses the step's button with no read between — by the
 * page's own states: `disabled`, and not drawn. */
const STEP_BUTTONS = `<!doctype html><html lang="en"><meta charset="utf-8">
<form onsubmit="return false">
  <label for="mail">Contact email</label> <input id="mail" type="email">
  <button type="button" id="go" disabled>Continue</button>
  <button type="button" id="back">Go back</button>
  <button type="button" id="later">Skip this step</button>
</form>
<script>
  const mail = document.getElementById("mail");
  mail.addEventListener("input", () => {
    const ok = mail.validity.valid && mail.value !== "";
    document.getElementById("go").disabled = !ok;
    document.getElementById("later").hidden = ok;
  });
</script>`;
const buttonStates = (actions) => JSON.stringify(Object.fromEntries((Array.isArray(actions) ? actions : [])
  .map((action) => [action.label, action.disabled ? "off" : "on"])));

await test("a_fill_answers_the_state_of_the_buttons_the_form_has_after_it", async () => {
  const step = await browser.newPage({ viewport: { width: 900, height: 600 } });
  try {
    await step.setContent(STEP_BUTTONS);
    const before = await readFields(step);
    assert(buttonStates(before.actions) === JSON.stringify({ "Continue": "off", "Go back": "on", "Skip this step": "on" }),
      "before the fill the step's button is off", before.actions);
    const filled = await fillBundle(step, { "#mail": "kim@example.com" }, before.fingerprint);
    assert(buttonStates(filled.actions) === JSON.stringify({ "Continue": "on", "Go back": "on" }),
      "after it the step's button is on and the one the page took away is not there", filled.actions);
    assert(filled.fingerprint === before.fingerprint, "the form's own fields did not change", filled);
    return buttonStates(filled.actions);
  } finally { await step.close(); }
});

await test("a_fill_inside_an_eval_answers_the_buttons_after_it_too", async () => {
  const step = await browser.newPage({ viewport: { width: 900, height: 600 } });
  try {
    await step.setContent(STEP_BUTTONS);
    const script = `(() => { const read = zerocode.fields();
      const filled = zerocode.fill({ "#mail": "kim@example.com" }, read);
      return filled.actions; })()`;
    const answer = await evalJson(step, evalFormScript(script));
    assert(answer.ok, "the one script ran", answer);
    assert(buttonStates(answer.value) === JSON.stringify({ "Continue": "on", "Go back": "on" }),
      "the eval's fill says the buttons after it", answer.value);
    return buttonStates(answer.value);
  } finally { await step.close(); }
});

/* The page a fill reads is the page after it has settled (t-41387). A page that
 * updates after its input handler has returned — in a microtask (Vue's and
 * Svelte's nextTick, React's batched update), after a check that says it is busy
 * — shows a read made in the same instant as the write the screen as it was. So
 * the fill waits,
 * with the window's own settle (the one a press by number waits with), between
 * its write and its read: the buttons, each field's value and error and what is
 * left are the settled screen's; a page that never stands still is said so. */
const LATE_PAGE = (script) => `<!doctype html><html lang="en"><meta charset="utf-8">
<form onsubmit="return false">
  <label for="mail">Contact email</label> <input id="mail" type="email" aria-describedby="mail-err">
  <p id="mail-err" role="alert"></p>
  <button type="button" id="go" disabled>Continue</button>
  <p id="tick">0</p>
</form>
<script>${script}</script>`;
const AFTER_A_MICROTASK = LATE_PAGE(`
  const mail = document.getElementById("mail"), go = document.getElementById("go");
  mail.addEventListener("input", () => queueMicrotask(() => { go.disabled = !mail.value.includes("@"); }));`);
// An async check, as a page with one writes it: it says it is busy while the check runs
// (`aria-busy`), and shows its verdict 150 ms after the input.
const AFTER_A_BUSY_CHECK = LATE_PAGE(`
  const form = document.querySelector("form"), mail = document.getElementById("mail"), err = document.getElementById("mail-err");
  mail.removeAttribute("type");
  let timer = 0;
  mail.addEventListener("input", () => {
    clearTimeout(timer);
    form.setAttribute("aria-busy", "true");
    timer = setTimeout(() => {
      const bad = !mail.value.includes("@");
      mail.setAttribute("aria-invalid", bad ? "true" : "false");
      err.textContent = bad ? "Enter a valid email" : "";
      form.setAttribute("aria-busy", "false");
    }, 150);
  });`);

await test("a_fill_reads_the_buttons_a_page_turns_on_after_its_handler_has_returned", async () => {
  const late = await browser.newPage({ viewport: { width: 900, height: 600 } });
  try {
    await late.setContent(AFTER_A_MICROTASK);
    const before = await readFields(late);
    const filled = await fillBundle(late, { "#mail": "kim@example.com" }, before.fingerprint);
    assert(buttonStates(filled.actions) === JSON.stringify({ "Continue": "on" }),
      "the button the page turned on after the write is on in the fill's answer", filled.actions);
    assert(filled.moving === false, "and the page stood still when it was read", filled.moving);
    return buttonStates(filled.actions);
  } finally { await late.close(); }
});

await test("a_fill_reads_the_error_a_check_shows_after_the_write_while_the_page_says_it_is_busy", async () => {
  const late = await browser.newPage({ viewport: { width: 900, height: 600 } });
  try {
    await late.setContent(AFTER_A_BUSY_CHECK);
    const before = await readFields(late);
    const filled = await fillBundle(late, { "#mail": "nope" }, before.fingerprint);
    const [only] = filled.results;
    assert(only.status === "set" && only.error === "Enter a valid email",
      "the error the page showed 150 ms after the write, once it was no longer busy, is the field's error", only);
    assert(filled.left.some((field) => field.error === "Enter a valid email"), "and the field is left with it", filled.left);
    return only.error;
  } finally { await late.close(); }
});

await test("a_fill_on_a_page_that_never_stands_still_ends_and_says_it_is_still_changing", async () => {
  const late = await browser.newPage({ viewport: { width: 900, height: 600 } });
  try {
    await late.setContent(LATE_PAGE(""));
    const before = await readFields(late);
    // Change the document in the same browser task as each fill script. A
    // delayed interval could leave a genuinely quiet window before a poll.
    const runOnChangingPage = (source) =>
      evalJson(late, `document.getElementById("tick").textContent += ".";\n${source}`);
    const began = Date.now();
    const filled = await fillPasses(runOnChangingPage, { "#mail": "kim@example.com" }, before.fingerprint);
    const took = Date.now() - began;
    assert(filled.results[0]?.status === "set", "the fill wrote the field", filled.results[0]);
    assert(filled.moving === true, "the fill says the page was still changing", filled.moving);
    assert(took < 4000, "and it ended inside the settle's time, not waited for", took);
    return `${took} ms`;
  } finally { await late.close(); }
});

// A check with no signal: a timer shows its verdict 150 ms after the input and the page says
// nothing while it waits. The settle is the window's own — a page that stood still for the
// quiet window is settled — so the fill does not see this error; the answer must not call
// itself the page's last word (the core's last line says so), and the next read sees it.
const AFTER_A_SILENT_TIMER = LATE_PAGE(`
  const mail = document.getElementById("mail"), err = document.getElementById("mail-err");
  mail.removeAttribute("type");
  let timer = 0;
  mail.addEventListener("input", () => {
    clearTimeout(timer);
    timer = setTimeout(() => {
      const bad = !mail.value.includes("@");
      mail.setAttribute("aria-invalid", bad ? "true" : "false");
      err.textContent = bad ? "Enter a valid email" : "";
    }, 150);
  });`);

await test("a_fill_does_not_see_an_error_a_silent_timer_shows_later_and_the_next_read_does", async () => {
  const late = await browser.newPage({ viewport: { width: 900, height: 600 } });
  try {
    await late.setContent(AFTER_A_SILENT_TIMER);
    const before = await readFields(late);
    const filled = await fillBundle(late, { "#mail": "nope" }, before.fingerprint);
    const [only] = filled.results;
    assert(only.status === "set" && only.error === "" && filled.left.length === 0,
      "the error the page shows after a silent 150 ms is not in the fill's answer — the limit, pinned", only);
    assert(filled.moving === false, "the page stood still for the quiet window, so the fill took it for settled", filled.moving);
    await late.waitForTimeout(300);
    const next = byHandle(await readFields(late));
    assert(next["#mail"].error === "Enter a valid email", "and the next read has it", next["#mail"]);
    return `fill: "${only.error}"; next read: "${next["#mail"].error}"`;
  } finally { await late.close(); }
});

await test("a_fill_read_in_another_document_than_the_write_says_the_page_was_replaced", async () => {
  const late = await browser.newPage({ viewport: { width: 900, height: 600 } });
  try {
    await late.setContent(AFTER_A_MICROTASK);
    const wrote = await evalJson(late, fillWriteScript([{ handle: "#mail", value: "kim@example.com" }], null));
    assert(wrote.ok && Array.isArray(wrote.value.held) && typeof wrote.value.epoch === "string" && wrote.value.wrote === true,
      "the write half answers what it held, the document it wrote in and that it wrote", wrote);
    const read = await evalJson(late, fillReadScript(wrote.value.held, "another-document"));
    assert(read.ok && read.value.results[0].status === "replaced",
      "read in a document that is not the one written in, the field is said replaced", read);
    const same = await evalJson(late, fillReadScript(wrote.value.held, wrote.value.epoch));
    assert(same.ok && same.value.results[0].status === "set", "and read in its own document it is read back", same);
    return read.value.results[0].status;
  } finally { await late.close(); }
});

/* What a review of the nets found wrong on pages shaped like our own scenes (t-41387):
 * a hint is the words nearest the field that are no one else's — not the text of
 * the box around it, a symbol, a hidden calendar or a field's own caption; a
 * column head follows the table's spans; a list a field offers is no box to read
 * to its end. */
const HINT_SHAPES = `<!doctype html><html lang="en"><meta charset="utf-8">
<style>.box{height:60px;overflow:auto;border:1px solid #999}</style>
<form>
  <div class="field">
    <label id="tl">Service terms <span class="req">*</span></label>
    <div id="tbox" class="box" tabindex="0"><p>Article 1. These terms apply to every booking.</p><p>Article 2. The deposit is kept.</p><p>Article 3. Cancel before noon.</p><p>Article 4. Pets are not allowed.</p><p>Article 5. Quiet after ten.</p><p>Article 6. Keys stay with the guest.</p><p>Article 7. Damage is charged.</p><p>Article 8. These terms end on checkout.</p></div>
    <div class="hint">Read the terms to the end to accept them.</div>
    <label class="chk"><input type="checkbox" id="accept" disabled><span>I accept the terms</span></label>
    <div id="err" role="alert" hidden>You must accept the terms.</div>
  </div>
  <div class="field">
    <label for="arrive">Arrival</label>
    <input id="arrive" readonly placeholder="YYYY-MM-DD">
    <span class="req">*</span>
    <div class="cal" hidden>Nov 2026 Mo Tu We Th Fr Sa Su</div>
  </div>
  <div class="field">
    <div id="news" role="checkbox" aria-checked="false" aria-disabled="true" tabindex="-1">Send me news</div>
  </div>
  <div class="field">
    <label for="pickup">Pickup</label> <input id="pickup" disabled> <span class="note">Choose a branch first.</span>
    <span class="note">Opening hours vary.</span>
  </div>
</form>`;
const SPAN_TABLES = `<!doctype html><html lang="en"><meta charset="utf-8">
<table id="two"><thead><tr><th rowspan="2">Name</th><th colspan="2">Contact</th></tr><tr><th>Phone</th><th>Email</th></tr></thead>
  <tbody><tr><td><input id="n1"></td><td><input id="p1"></td><td><input id="e1"></td></tr></tbody></table>
<table id="down"><thead><tr><th>Group</th><th>Item</th></tr></thead>
  <tbody><tr><td rowspan="2"><input id="g1"></td><td><input id="h1"></td></tr><tr><td><input id="h2"></td></tr></tbody></table>
<table id="title"><tr><th colspan="2">Booking</th></tr><tr><td>Guest</td><td><input id="t1"></td></tr></table>`;
const OFFERED_LIST = `<!doctype html><html lang="en"><meta charset="utf-8">
<style>#lst{height:40px;overflow:auto;margin:0;padding:0}</style>
<form>
  <input id="nick" disabled>
  <div id="city" role="combobox" aria-expanded="true" aria-controls="lst" tabindex="0">Choose a city</div>
  <ul id="lst" role="listbox"><li role="option">Seoul</li><li role="option">Busan</li><li role="option">Daegu</li><li role="option">Jeju</li><li role="option">Ulsan</li></ul>
</form>`;

await test("a_hint_is_the_words_nearest_the_field_not_the_box_around_it_a_symbol_a_hidden_calendar_or_its_own_words", async () => {
  const shapes = await browser.newPage({ viewport: { width: 900, height: 900 } });
  try {
    await shapes.setContent(HINT_SHAPES);
    const fields = byHandle(await readFields(shapes));
    assert(fields["#accept"].hint === "Read the terms to the end to accept them.",
      "the sentence beside the checkbox, not the terms box, its heading or a hidden error", fields["#accept"]);
    assert(!fields["#arrive"].hint, "a required mark and a hidden calendar are no hint", fields["#arrive"]);
    assert(!fields["#news"].hint, "a custom checkbox's own words are its name, not a hint", fields["#news"]);
    assert(fields["#pickup"].hint === "Choose a branch first.", "the nearest words after the field, not the second note", fields["#pickup"]);
    return fields["#accept"].hint;
  } finally { await shapes.close(); }
});

await test("a_column_head_follows_the_tables_spans_and_a_title_over_every_column_is_no_column_head", async () => {
  const spans = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
    await spans.setContent(SPAN_TABLES);
    const labels = Object.fromEntries((await readFields(spans)).fields.map((field) => [field.handle, field.label]));
    assert(JSON.stringify([labels["#n1"], labels["#p1"], labels["#e1"]]) === JSON.stringify(["Name", "Phone", "Email"]),
      "a head cell spanning two rows names its own column, the head row under it the next two", labels);
    assert(JSON.stringify([labels["#g1"], labels["#h1"], labels["#h2"]]) === JSON.stringify(["Group", "Item #1", "Item #2"]),
      "a body cell spanning two rows leaves its column to the row below — and the two cells of one name are told by number", labels);
    assert(labels["#t1"] === "Guest", "a head cell over every column is the table's title: the words before the field stand", labels);
    return JSON.stringify(labels);
  } finally { await spans.close(); }
});

await test("a_list_a_field_offers_is_no_box_to_read_to_its_end", async () => {
  const offered = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
    await offered.setContent(OFFERED_LIST);
    const read = await readFields(offered);
    const city = read.fields.find((field) => field.handle === "#city");
    assert(city && city.options.length === 5, "the dropdown's choices are read as the field's options", read.fields);
    assert((read.scrollBoxes || []).length === 0, "and the list that holds them is not named a box with more to read", read.scrollBoxes);
    return "no box";
  } finally { await offered.close(); }
});

/* What a read still leaves out (t-41592), each on a page of the shape the gap was found on and none a scene of the bench. */

/* A step with no field of its own — a review, a confirmation, a modal that asks
 * yes or no — still has its buttons: the drawn forms, dialogs and main regions
 * that hold no field are read for them too, and a page with no such box at all
 * is read whole. The site's menu outside such a box is still not said. */
await test("a_step_with_no_field_of_its_own_still_says_its_buttons", async () => {
  const bare = await browser.newPage({ viewport: { width: 900, height: 600 } });
  try {
    await bare.setContent(`<!doctype html><html lang="en"><meta charset="utf-8"><header><button id="menu">Menu</button></header>
      <main><h1>Review</h1><form id="review"><p>Check what you entered.</p>
        <button type="button" id="back">Back</button><button type="button" id="send" disabled>Send</button></form></main>`);
    const step = await readFields(bare);
    assert(step.fields.length === 0, "a review has no field", step.fields);
    assert(JSON.stringify(step.actions.map((action) => [action.label, action.disabled])) === JSON.stringify([["Back", false], ["Send", true]]),
      "its buttons are said, on and off — and not the site's menu outside it", step.actions);
    await bare.setContent(`<!doctype html><html lang="en"><meta charset="utf-8"><header><button id="menu">Menu</button></header>
      <form id="order"><label>Name <input id="name"></label><button type="button" id="next">Next</button></form>
      <div role="dialog" aria-label="Leave this page?"><p>Your answers are not saved.</p>
        <button type="button" id="stay">Stay</button><button type="button" id="leave">Leave</button></div>`);
    const asked = await readFields(bare);
    assert(JSON.stringify(asked.actions.map((action) => action.label)) === JSON.stringify(["Next", "Stay", "Leave"]),
      "the buttons of a dialog that holds no field are said beside the form's — and still not the menu", asked.actions);
    await bare.setContent(`<!doctype html><html lang="en"><meta charset="utf-8"><h1>All done</h1><p>Thank you.</p>
      <button type="button" id="again">Start again</button>`);
    const done = await readFields(bare);
    assert(JSON.stringify(done.actions.map((action) => action.label)) === JSON.stringify(["Start again"]),
      "a page with no field and no box to read is read whole", done.actions);
    return `${step.actions.length} + ${asked.actions.length} + ${done.actions.length} buttons`;
  } finally { await bare.close(); }
});

/* A button that opens a list (`aria-haspopup="listbox"`) is a field: named by the
 * words beside it, never by the value it shows; holding what it shows; saying
 * whether its list is open; offering the items of the list it controls or the
 * one beside it, drawn or not; and filled by opening it and pressing the item.
 * A button that opens a menu is still a button. */
const LIST_BUTTONS = `<!doctype html><html lang="en"><meta charset="utf-8"><style>[hidden]{display:none}</style>
<form>
  <div class="row"><span class="cap">Branch</span>
    <button type="button" id="branch" aria-haspopup="listbox" aria-expanded="false" aria-controls="branches">Select a branch</button>
    <ul id="branches" role="listbox" hidden><li role="option" data-value="hb">Hanbit</li><li role="option" data-value="sl">Seoul</li></ul></div>
  <div class="row"><label id="dl">Doctor</label>
    <button type="button" id="doctor" aria-haspopup="listbox" aria-expanded="false" aria-controls="docs" aria-labelledby="dl doctor">Dr. Seo</button>
    <ul id="docs" role="listbox" hidden><li role="option">Dr. Seo</li><li role="option">Dr. Min</li></ul></div>
  <div class="row"><span class="cap">Phone prefix</span>
    <button type="button" id="prefix" aria-haspopup="listbox" aria-expanded="false">US +1</button>
    <ul role="listbox" hidden><li role="option">US +1</li><li role="option">KR +82</li></ul></div>
  <button type="button" id="more" aria-haspopup="menu">More</button>
  <button type="button" id="go">Go</button>
</form>
<script>
  for (const button of document.querySelectorAll('[aria-haspopup="listbox"]')) {
    const list = document.getElementById(button.getAttribute("aria-controls")) || button.nextElementSibling;
    button.addEventListener("click", () => {
      const open = button.getAttribute("aria-expanded") !== "true";
      button.setAttribute("aria-expanded", String(open));
      list.hidden = !open;
    });
    list.addEventListener("click", (event) => {
      const option = event.target.closest("[role=option]");
      if (!option) return;
      button.textContent = option.textContent;
      button.dataset.value = option.dataset.value || option.textContent;
      button.setAttribute("aria-expanded", "false");
      list.hidden = true;
    });
  }
</script>`;
await test("a_button_that_opens_a_list_is_a_field_named_by_the_words_beside_it_and_filled_by_its_list", async () => {
  const popup = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
    await popup.setContent(LIST_BUTTONS);
    const read = await readFields(popup);
    const field = (handle) => read.fields.find((one) => one.handle === handle);
    assert(["#branch", "#doctor", "#prefix"].every((handle) => field(handle)?.kind === "combobox"),
      "each button that opens a list is a field", read.fields);
    assert(JSON.stringify(["#branch", "#doctor", "#prefix"].map((handle) => field(handle).label)) === JSON.stringify(["Branch", "Doctor", "Phone prefix"]),
      "named by the words beside it — not by the value it shows, nor by a name that holds itself", read.fields.map((one) => one.label));
    assert(JSON.stringify(["#branch", "#doctor", "#prefix"].map((handle) => field(handle).value)) === JSON.stringify(["Select a branch", "Dr. Seo", "US +1"]),
      "holding what it shows", read.fields.map((one) => one.value));
    assert(["#branch", "#doctor", "#prefix"].every((handle) => field(handle).open === false), "saying its list is shut", read.fields);
    assert(JSON.stringify(field("#branch").options) === JSON.stringify(["Hanbit", "Seoul"])
      && JSON.stringify(field("#doctor").options) === JSON.stringify(["Dr. Seo", "Dr. Min"])
      && JSON.stringify(field("#prefix").options) === JSON.stringify(["US +1", "KR +82"]),
      "offering the items of the list it controls or the one beside it, though neither is drawn", read.fields);
    assert(JSON.stringify(read.actions.map((action) => action.label)) === JSON.stringify(["More", "Go"]),
      "a button that opens a menu is still a button, and a list button is no button beside its field", read.actions);
    assert((read.unknowns || []).length === 0, "and none is said a second time as a thing of no kind", read.unknowns);
    const filled = await fillBundle(popup, { "#branch": "Seoul", "#prefix": "KR +82" });
    assert(filled.results.every((result) => result.status === "set"), "the items are chosen by their words", filled.results);
    const taken = await popup.evaluate(() => ({ branch: document.getElementById("branch").textContent,
      value: document.getElementById("branch").dataset.value, prefix: document.getElementById("prefix").textContent }));
    assert(JSON.stringify(taken) === JSON.stringify({ branch: "Seoul", value: "sl", prefix: "KR +82" }), "the page took the items", taken);
    await popup.click("#doctor");
    const opened = (await readFields(popup)).fields.find((one) => one.handle === "#doctor");
    assert(opened.open === true, "a list that is open says so", opened);
    return `${read.fields.length} fields`;
  } finally { await popup.close(); }
});

/* A group of radios is named by its title — the name ARIA gives it, the legend of
 * its fieldset, else the heading just above it — and the sentence between that
 * title and the group is a note about it (`hint`), not its name. A caption in a
 * box of its own, under a heading that stands over other fields too, is still the
 * group's name. */
await test("a_group_is_named_by_its_title_and_the_sentence_between_title_and_group_is_a_note", async () => {
  const groups = await browser.newPage({ viewport: { width: 900, height: 900 } });
  try {
    await groups.setContent(`<!doctype html><html lang="en"><meta charset="utf-8"><form>
      <section><h2>Choose a pass</h2><p>Early prices until May.</p>
        <div role="radiogroup" aria-label="Choose a pass"><label><input type="radio" name="pass" value="a"> Standard</label>
          <label><input type="radio" name="pass" value="b"> Premium</label></div></section>
      <section><h2>Seating</h2><p>Seats go fast.</p>
        <div><label><input type="radio" name="seat" value="w"> Window</label><label><input type="radio" name="seat" value="a"> Aisle</label></div></section>
      <fieldset><legend>Meal</legend><p>Pick one.</p>
        <label><input type="radio" name="meal" value="v"> Veg</label><label><input type="radio" name="meal" value="m"> Meat</label></fieldset>
      <section><h2>Order</h2><label>Name <input id="who"></label>
        <div class="row"><span>Size</span><div><label><input type="radio" name="size" value="s"> Small</label><label><input type="radio" name="size" value="l"> Large</label></div></div></section>
    </form>`);
    const read = await readFields(groups);
    const group = (first) => read.fields.find((one) => one.kind === "radio" && one.options[0] === first);
    const pass = group("Standard"), seat = group("Window"), meal = group("Veg"), size = group("Small");
    assert(pass.label === "Choose a pass" && pass.hint === "Early prices until May.",
      "a group named by ARIA keeps its name and the sentence under the heading is its note", pass);
    assert(seat.label === "Seating" && seat.hint === "Seats go fast.",
      "a group with no name of its own is named by the heading above it, the sentence between them its note", seat);
    assert(meal.label === "Meal" && meal.hint === "Pick one.", "a legend is the title, the sentence after it a note", meal);
    assert(size.label === "Size" && !size.hint, "a caption in a box of its own is the name, though a heading stands over other fields above it", size);
    return [pass, seat, meal, size].map((one) => one.label).join(" · ");
  } finally { await groups.close(); }
});

/* A field whose value the door never reads — a password — is not "required and
 * empty": the fill's left-over list says nothing of it. */
await test("a_secret_field_is_not_counted_as_required_and_empty_after_a_fill", async () => {
  const secret = await browser.newPage({ viewport: { width: 900, height: 600 } });
  try {
    await secret.setContent(`<!doctype html><html lang="en"><meta charset="utf-8"><form>
      <label>Email <input id="mail" required></label><label>Password <input id="pw" type="password" required></label>
      <label>Nickname <input id="nick" required></label></form>`);
    const read = await readFields(secret);
    assert(read.fields.find((one) => one.handle === "#pw").masked, "the password is masked", read.fields);
    const filled = await fillBundle(secret, { "#mail": "kim@example.com" });
    assert(filled.results[0].status === "set", "the email took", filled.results);
    assert(JSON.stringify(filled.left.map((one) => one.handle)) === JSON.stringify(["#nick"]),
      "what is left is the field the door can see empty — not the one whose value it never reads", filled.left);
    return filled.left.map((one) => one.handle).join(",");
  } finally { await secret.close(); }
});

/* Fields of one read that go by the same words are told apart by the title of the
 * row, list item or card each stands in — `<title>: <words>` — else numbered, and
 * a number says it is only an order. Two fields of one name under
 * different headings are told by those headings too — a name is what a script reads a
 * field by. A fill says the name the read gave. */
await test("fields_of_one_name_are_told_apart_by_the_title_of_the_item_each_stands_in_else_numbered", async () => {
  const same = await browser.newPage({ viewport: { width: 900, height: 1200 } });
  try {
    await same.setContent(`<!doctype html><html lang="en"><meta charset="utf-8">
      <form><table><tr><th scope="row">Tomato 500g</th><td>3,000</td><td><label>Qty <input id="q1"></label></td></tr>
        <tr><th scope="row">Spinach 1 bunch</th><td>2,000</td><td><label>Qty <input id="q2"></label></td></tr></table>
      <ul><li><h3>Green tea</h3><label>Amount <input id="a1"></label></li><li><h3>Black tea</h3><label>Amount <input id="a2"></label></li></ul>
      <div class="card"><strong>Room A</strong><p>Sea view</p><label>Guests <select id="g1"><option>1</option><option>2</option></select></label></div>
      <div class="card"><strong>Room B</strong><p>Garden</p><label>Guests <select id="g2"><option>1</option><option>2</option></select></label></div>
      <div><label>Note <input id="n1"></label></div><div><label>Note <input id="n2"></label></div>
      <section><h2>Guest</h2><label>Surname <input id="s1"></label></section><section><h2>Host</h2><label>Surname <input id="s2"></label></section></form>`);
    const read = await readFields(same);
    const label = (handle) => read.fields.find((one) => one.handle === handle).label;
    assert(label("#q1") === "Tomato 500g: Qty" && label("#q2") === "Spinach 1 bunch: Qty", "rows are told apart by their header", read.fields.map((one) => one.label));
    assert(label("#a1") === "Green tea: Amount" && label("#a2") === "Black tea: Amount", "list items by their heading", read.fields.map((one) => one.label));
    assert(label("#g1") === "Room A: Guests" && label("#g2") === "Room B: Guests", "cards by their first words", read.fields.map((one) => one.label));
    assert(label("#n1") === "Note #1" && label("#n2") === "Note #2", "with nothing to tell them by, by number", read.fields.map((one) => one.label));
    assert(read.fields.find((one) => one.handle === "#n2").ordinal === true && !read.fields.find((one) => one.handle === "#q1").ordinal,
      "and the number says it is only an order", read.fields);
    assert(label("#s1") === "Guest: Surname" && label("#s2") === "Host: Surname",
      "fields of one name under different headings are told by them too — what is read by name is the name", read.fields.map((one) => one.label));
    const filled = await fillBundle(same, { "#q1": "2", "#n2": "later" });
    assert(filled.results[0].label === "Tomato 500g: Qty" && filled.results[1].label === "Note #2", "a fill says the name the read gave", filled.results);
    return `${read.fields.length} fields`;
  } finally { await same.close(); }
});

/* What a write or a press brings (t-41592): the text that stands new in the box around a field
 * — a check's verdict written beside it and tied to it by nothing — is said beside that field as
 * the page wrote it, never as an error; a field the page marks invalid and says nothing of is told
 * so; the notice a live region made is said beside no field; words the page tied to a field are its
 * error and are not said again as new. A press says the same, in a form its agent read. */
const BRINGS = `<!doctype html><html lang="en"><meta charset="utf-8"><form>
  <div class="row"><label for="mail">Email</label> <input id="mail"><span class="hint">We never share it.</span></div>
  <div class="row"><label for="age">Age</label> <input id="age" aria-invalid="false"></div>
  <div class="row"><label for="code">Code</label> <input id="code"></div>
  <div class="row"><label for="tip">Tip</label> <input id="tip" aria-describedby="tip-why"><span id="tip-why"></span></div>
  <div id="toast" role="status"></div>
</form>
<script>
  const mail = document.getElementById("mail");
  mail.addEventListener("change", () => {
    const old = mail.parentElement.querySelector(".err");
    if (old) old.remove();
    if (!mail.value.includes("@")) {
      const err = document.createElement("span"); err.className = "err"; err.textContent = "Enter a valid email";
      mail.parentElement.append(err);
    }
  });
  document.getElementById("age").addEventListener("change", (event) => {
    event.target.setAttribute("aria-invalid", String(Number(event.target.value) < 18));
  });
  document.getElementById("code").addEventListener("change", () => { document.getElementById("toast").textContent = "Code sent again"; });
  document.getElementById("tip").addEventListener("change", (event) => {
    const bad = Number(event.target.value) < 0;
    event.target.setAttribute("aria-invalid", String(bad));
    document.getElementById("tip-why").textContent = bad ? "A tip cannot be negative" : "";
  });
</script>`;
await test("a_fill_says_the_text_that_appeared_beside_a_field_it_wrote_and_a_notice_the_page_made", async () => {
  const brings = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
    await brings.setContent(BRINGS);
    const before = await readFields(brings);
    const filled = await fillBundle(brings, { "#mail": "kim", "#age": "12", "#code": "1", "#tip": "-5" }, before.fingerprint);
    const result = (handle) => filled.results.find((one) => one.handle === handle);
    assert(JSON.stringify(result("#mail").fresh) === JSON.stringify(["Enter a valid email"]),
      "the text that appeared beside the field is said — not the sentence that was always there", result("#mail"));
    assert(result("#age").silent === true && result("#age").error === "aria-invalid" && !result("#age").fresh,
      "a field marked invalid with nothing said about why is told so", result("#age"));
    assert(!result("#code").fresh && !result("#code").silent, "a field with nothing new says nothing", result("#code"));
    assert(JSON.stringify(filled.alerts) === JSON.stringify(["Code sent again"]),
      "the notice a live region made is said, beside no field", filled.alerts);
    assert(result("#tip").error === "A tip cannot be negative" && !result("#tip").fresh && !result("#tip").silent,
      "words the page tied to the field are its error, not said a second time as new text", result("#tip"));
    assert(filled.left.some((one) => one.handle === "#age" && one.silent === true), "and a field that is left carries it too", filled.left);
    const again = await fillBundle(brings, { "#mail": "kim@example.com" });
    assert(!again.results[0].fresh && JSON.stringify(again.alerts) === JSON.stringify([]),
      "a value the page takes brings nothing — and what was said is not new twice", again);
    return JSON.stringify(result("#mail").fresh);
  } finally { await brings.close(); }
});

const PRESSES = `<!doctype html><html lang="en"><meta charset="utf-8"><form>
  <div class="row"><label for="mail">Email</label> <input id="mail"></div>
  <div class="row"><label for="phone">Phone</label> <input id="phone"></div>
  <button type="button" id="next">Next</button>
  <button type="button" id="idle">Nothing</button>
  <div id="step2" hidden><div class="row"><label for="city">City</label> <input id="city"></div></div>
</form>
<script>
  const mail = document.getElementById("mail"), phone = document.getElementById("phone");
  document.getElementById("next").addEventListener("click", () => {
    const old = mail.parentElement.querySelector(".err");
    if (old) old.remove();
    phone.setAttribute("aria-invalid", String(phone.value === ""));
    if (!mail.value.includes("@")) {
      const err = document.createElement("span"); err.className = "err"; err.textContent = "Enter a valid email";
      mail.parentElement.append(err);
      return;
    }
    document.getElementById("step2").hidden = false;
  });
</script>`;
await test("a_press_in_a_known_form_says_what_appeared_beside_its_field_and_a_press_that_moves_on_says_so", async () => {
  assert(typeof twin.pressInForm === "function", "the stand-in presses as the window does in a form that was read");
  const form = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
    await form.setContent(PRESSES);
    const run = (source) => evalJson(form, source);
    const read = await readFields(form);
    const stayed = await twin.pressInForm(run, "#next");
    assert(stayed.read.fingerprint === read.fingerprint, "the form is the one that was read", stayed.read);
    const noted = Object.fromEntries(stayed.read.noted.map((one) => [one.handle, one]));
    assert(JSON.stringify(noted["#mail"]?.fresh) === JSON.stringify(["Enter a valid email"]),
      "what appeared beside the field is the reason the press did not move on", stayed.read.noted);
    assert(noted["#phone"]?.silent === true && noted["#phone"].error === "aria-invalid",
      "a field the page marked invalid and said nothing about is told so", stayed.read.noted);
    assert(stayed.settle.state === "ready" && stayed.moving === false, "the page was waited for", stayed.settle);
    const idle = await twin.pressInForm(run, "#idle");
    assert(idle.read.fingerprint === read.fingerprint && !idle.read.noted.some((one) => one.handle === "#mail")
      && JSON.stringify(idle.read.alerts) === JSON.stringify([]),
      "a press that changes nothing brings nothing new — the sentence said before is not new again", idle.read);
    await fillBundle(form, { "#mail": "kim@example.com" });
    const moved = await twin.pressInForm(run, "#next");
    assert(moved.read.fingerprint !== read.fingerprint, "a press that moves the form on brings a form that is not the one read", moved.read);
    return `${stayed.read.noted.length} noted`;
  } finally { await form.close(); }
});

/* An item is titled by its name — the words a person would call it by — not by a short label that
 * stands before it (a thumbnail's), nor by a price, a count or a total, which have letters in them
 * only as units: fields of one name in rows of a cart are told apart by the name of the product. */
await test("an_item_is_titled_by_its_name_not_by_a_short_label_before_it_or_a_price_or_total_around_it", async () => {
  const cart = await browser.newPage({ viewport: { width: 900, height: 900 } });
  try {
    const row = (name, desc, list, price) => `<li><input type="checkbox" aria-label="${name} select">
      <div class="thumb">${name.split(" ")[0]}</div>
      <div class="info"><p class="n">${name}</p><p class="d">${desc}</p><p class="price"><s>${list} won</s> ${price} won</p></div>
      <div class="step"><button type="button" aria-label="Less">-</button><input aria-label="Qty" value="1"><button type="button" aria-label="More">+</button></div>
      <strong class="total">${price} won</strong></li>`;
    await cart.setContent(`<!doctype html><html lang="en"><meta charset="utf-8"><form><ul>
      ${row("Green tea tin 100g", "Loose leaf · chilled", "7,900", "6,900")}
      ${row("Black tea tin 100g", "Smoked · room", "5,000", "4,200")}
      ${row("Mint 1 bunch", "Fresh · chilled", "0", "2,800")}</ul></form>`);
    const read = await readFields(cart);
    const quantities = read.fields.filter((field) => field.kind === "text").map((field) => field.label);
    assert(JSON.stringify(quantities) === JSON.stringify(["Green tea tin 100g: Qty", "Black tea tin 100g: Qty", "Mint 1 bunch: Qty"]),
      "each row's quantity is told by the product's name — not by its thumbnail's word, its price or its total", quantities);
    return quantities.join(" · ");
  } finally { await cart.close(); }
});

/* A button that opens a list is named by what labels it from outside: a label that names it by
 * `aria-labelledby` together with the element inside it that holds the value it shows is the
 * label's words alone — the value element is part of the button, not of its name. */
await test("a_list_button_is_named_by_the_words_beside_it_not_by_the_value_element_inside_it", async () => {
  const inner = await browser.newPage({ viewport: { width: 900, height: 600 } });
  try {
    await inner.setContent(`<!doctype html><html lang="en"><meta charset="utf-8"><form>
      <span class="glabel" id="t-l">Session track <b>*</b></span>
      <div class="dd"><button type="button" aria-haspopup="listbox" aria-expanded="false" aria-labelledby="t-l t-v" id="track">
        <span id="t-v">Choose a session…</span><span class="caret"></span></button>
        <ul role="listbox" hidden><li role="option">Lab</li><li role="option">Experiments</li></ul></div></form>`);
    const field = (await readFields(inner)).fields.find((one) => one.handle === "#track");
    assert(field && field.label === "Session track *", "the label's words, not the words of the value inside the button", field);
    assert(field.value === "Choose a session…", "and the value is what the button shows", field);
    return field.label;
  } finally { await inner.close(); }
});

/* Fields of one name in groups the page titles — a fieldset with its legend, as a party of two
 * is entered — are told by the title: `<legend>: <name>`, as a person says them. */
await test("fields_of_one_name_in_fieldsets_under_different_legends_are_told_by_the_legend", async () => {
  const party = await browser.newPage({ viewport: { width: 900, height: 900 } });
  try {
    await party.setContent(`<!doctype html><html lang="en"><meta charset="utf-8"><form>
      <fieldset><legend>Attendee 1 <span class="badge">Booking contact</span></legend>
        <label>First name <b>*</b> <input id="f1"></label><label>Last name <b>*</b> <input id="l1"></label></fieldset>
      <fieldset><legend>Attendee 2</legend>
        <label>First name <b>*</b> <input id="f2"></label><label>Last name <b>*</b> <input id="l2"></label></fieldset></form>`);
    const labels = Object.fromEntries((await readFields(party)).fields.map((one) => [one.handle, one.label]));
    assert(labels["#f1"] === "Attendee 1: First name *" && labels["#f2"] === "Attendee 2: First name *"
      && labels["#l1"] === "Attendee 1: Last name *" && labels["#l2"] === "Attendee 2: Last name *",
      "each is told by the legend of the fieldset it stands in", labels);
    return JSON.stringify(labels);
  } finally { await party.close(); }
});

/* A note is the sentence just under the title — the text blocks that follow the heading until the first
 * thing that is no mere text (a control, a button, a label, another heading, the group itself) — not every
 * word the page has between the title and the group. */
await test("a_note_is_the_sentence_just_under_the_title_not_every_word_between_title_and_group", async () => {
  const under = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
    await under.setContent(`<!doctype html><html lang="en"><meta charset="utf-8"><form><section><h2>Schedule</h2>
      <p>Two nights at least.</p>
      <div class="row"><span class="cap">Pick-up</span> <button type="button">Choose a time</button></div>
      <div role="radiogroup" aria-label="Morning or evening"><label><input type="radio" name="ampm" value="a"> Morning</label>
        <label><input type="radio" name="ampm" value="p"> Evening</label></div></section></form>`);
    const group = (await readFields(under)).fields.find((one) => one.kind === "radio");
    assert(group.label === "Morning or evening" && group.hint === "Two nights at least.",
      "the sentence under the title is the note — not the caption of a button that stands between", group);
    return group.hint;
  } finally { await under.close(); }
});

/* What stands new beside a field is words: a counter that counts, a countdown that runs, and the
 * value the page shows of the field itself — in the control or beside it — are the field's own
 * number or value changing, not text the page brought; a sentence the page brought is still said. */
await test("a_counter_a_countdown_or_the_value_shown_beside_a_field_is_no_new_text", async () => {
  const live = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
    await live.setContent(`<!doctype html><html lang="en"><meta charset="utf-8"><form>
      <div class="row"><label for="note">Note</label> <textarea id="note"></textarea><span id="count">0/100</span></div>
      <div class="row"><label for="code">Code</label> <input id="code"><span id="left">Valid for 03:00</span></div>
      <div class="row"><label for="nick">Nickname</label> <input id="nick"><span id="echo"></span></div>
      <div class="row"><label for="mail">Email</label> <input id="mail"></div>
    </form>
    <script>
      const $ = (id) => document.getElementById(id);
      $("note").addEventListener("change", (event) => { $("count").textContent = event.target.value.length + "/100"; });
      $("code").addEventListener("change", () => { $("left").textContent = "Valid for 02:59"; });
      $("nick").addEventListener("change", (event) => { $("echo").textContent = event.target.value; });
      $("mail").addEventListener("change", () => {
        const saved = document.createElement("span"); saved.textContent = "Saved to your profile"; $("mail").parentElement.append(saved);
      });
    </script>`);
    const before = await readFields(live);
    const filled = await fillBundle(live, { "#note": "hello there", "#code": "123456", "#nick": "Kim", "#mail": "kim@example.com" }, before.fingerprint);
    const result = (handle) => filled.results.find((one) => one.handle === handle);
    assert(!result("#note").fresh, "a counter that counts is no new text", result("#note"));
    assert(!result("#code").fresh, "a countdown that runs is no new text — its words are the same, its number is not", result("#code"));
    assert(!result("#nick").fresh, "the value shown beside the field is the field's own", result("#nick"));
    assert(JSON.stringify(result("#mail").fresh) === JSON.stringify(["Saved to your profile"]), "a sentence the page brought is still said", result("#mail"));
    return JSON.stringify(result("#mail").fresh);
  } finally { await live.close(); }
});

await test("the_item_a_dropdown_shows_in_its_own_box_is_no_new_text_beside_it", async () => {
  const shown = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
    await shown.setContent(`<!doctype html><html lang="ko"><meta charset="utf-8"><form>
      <div class="row"><div class="cap">주차장</div><div class="ctl"><div class="dd">
        <div class="btn" tabindex="0"><span class="val">주차장을 고르세요</span></div>
        <ul class="list" hidden><li data-value="p0">P3 단기</li><li data-value="p1">P4 장기</li></ul></div></div></div></form>
      <script>
        const box = document.querySelector(".dd"), button = box.querySelector(".btn"), list = box.querySelector(".list");
        button.addEventListener("click", () => { list.hidden = !list.hidden; });
        list.addEventListener("click", (event) => {
          const item = event.target.closest("li");
          if (!item) return;
          button.querySelector(".val").textContent = item.textContent;
          list.hidden = true;
        });
      </script>`);
    const read = await readFields(shown);
    const lot = read.fields.find((field) => field.label === "주차장");
    assert(lot && lot.kind === "dropdown", "a focusable box with a list beside it is a dropdown", read.fields);
    const filled = await fillBundle(shown, { [lot.handle]: "P4 장기" }, read.fingerprint);
    assert(filled.results[0].status === "set", "the item is chosen by its words", filled.results);
    assert(!filled.results[0].fresh, "the item the box shows now is the field's own value, not text the page brought", filled.results[0]);
    return "own value";
  } finally { await shown.close(); }
});

/* A field marked invalid is told "the page does not say why" only when nothing but its own words
 * stands in its box: a sentence that stood beside it all along may be the reason. */
await test("a_field_marked_invalid_is_told_silent_only_when_nothing_but_its_own_words_stands_beside_it", async () => {
  const marks = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
    await marks.setContent(`<!doctype html><html lang="en"><meta charset="utf-8"><form>
      <div class="row"><label for="a">Alpha</label> <input id="a"></div>
      <div class="row"><label for="b">Beta</label> <input id="b"><span class="msg">Use letters only</span></div>
    </form>
    <script>
      for (const id of ["a", "b"]) document.getElementById(id).addEventListener("change", (event) => event.target.setAttribute("aria-invalid", "true"));
    </script>`);
    const before = await readFields(marks);
    const filled = await fillBundle(marks, { "#a": "1", "#b": "2" }, before.fingerprint);
    const result = (handle) => filled.results.find((one) => one.handle === handle);
    assert(result("#a").silent === true && result("#a").error === "aria-invalid", "nothing but its own words beside it: the page says nothing of why", result("#a"));
    assert(result("#b").error === "aria-invalid" && !result("#b").silent && !result("#b").fresh,
      "a sentence stood beside it all along: it is not told that the page says nothing", result("#b"));
    assert(filled.left.some((one) => one.handle === "#a" && one.silent === true) && !filled.left.some((one) => one.handle === "#b" && one.silent),
      "and the fields that are left carry the same", filled.left);
    return "own words only";
  } finally { await marks.close(); }
});

/* Text that stands new in the form beside no single field is the page's too: the reason a check
 * writes under a value made of several fields (an address and its domain), a sentence under a group of
 * buttons that are no fields. It is said apart from the fields — once, never what a field's own box
 * already says, never a counter, never what the page's live regions said — after a fill and after a press. */
const ASIDE = `<!doctype html><html lang="en"><meta charset="utf-8"><form>
  <dl><div class="row"><dt>Email</dt><dd>
    <input id="e-id" aria-label="Email name"><span class="sep">@</span><input id="e-dom" aria-label="Email domain">
    <select id="e-sel" aria-label="Email provider"><option value="">own</option><option value="example.com">example.com</option></select>
    <div id="mailErr"></div></dd></div></dl>
  <div role="group" aria-label="Diet"><button type="button" aria-pressed="false">Vegan</button><button type="button" aria-pressed="false">Halal</button></div>
  <div id="dietErr"></div>
  <div class="row"><label for="city">City</label> <input id="city"><span id="cityErr"></span></div>
  <div class="row"><label for="plate">Plate</label> <input id="plate"><span id="count">0/10</span></div>
  <button type="button" id="go">Go</button>
  <div id="banner" role="alert"></div>
</form>
<script>
  (() => {
    const $ = (id) => document.getElementById(id);
    $("plate").addEventListener("change", (event) => {
      $("count").textContent = event.target.value.length + "/10";
      $("dietErr").textContent = "Choose a diet";
    });
    $("go").addEventListener("click", () => {
      $("mailErr").textContent = "Check the email address";
      $("dietErr").textContent = "Choose a diet";
      $("cityErr").textContent = "Pick a city";
      $("banner").textContent = "3 items need a fix";
    });
  })();
</script>`;
await test("text_that_appears_beside_no_single_field_is_said_apart_once_and_never_as_a_counter_or_a_fields_own_text", async () => {
  assert(typeof twin.pressInForm === "function", "the stand-in presses as the window does in a form that was read");
  const aside = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
    await aside.setContent(ASIDE);
    const before = await readFields(aside);
    assert(before.outside === undefined, "a plain read says nothing of what is new", Object.keys(before));
    const filled = await fillBundle(aside, { "#plate": "abcdefg" }, before.fingerprint);
    assert(JSON.stringify(filled.outside) === JSON.stringify(["Choose a diet"]),
      "the sentence that appeared under the buttons is said — not the counter that counted", filled.outside);
    const again = await fillBundle(aside, { "#plate": "abcdefgh" });
    assert(JSON.stringify(again.outside) === JSON.stringify([]), "and what was said is not new twice", again.outside);
    await aside.setContent(ASIDE);
    const read = await readFields(aside);
    const run = (source) => evalJson(aside, source);
    const pressed = await twin.pressInForm(run, "#go");
    assert(pressed.read.fingerprint === read.fingerprint, "the form is the one that was read", pressed.read);
    assert(JSON.stringify(pressed.read.outside) === JSON.stringify(["Check the email address", "Choose a diet"]),
      "the reasons under the value made of several fields and under the buttons are said, in the page's order", pressed.read.outside);
    assert(JSON.stringify(pressed.read.alerts) === JSON.stringify(["3 items need a fix"]),
      "what the live region said is the notice — not said a second time as text beside no field", pressed.read.alerts);
    const noted = Object.fromEntries(pressed.read.noted.map((one) => [one.handle, one]));
    assert(JSON.stringify(noted["#city"]?.fresh) === JSON.stringify(["Pick a city"]),
      "text in a field's own box stays with the field", pressed.read.noted);
    const idle = await twin.pressInForm(run, "#go");
    assert(JSON.stringify(idle.read.outside) === JSON.stringify([]), "a press that brings nothing new says none", idle.read.outside);
    return JSON.stringify(pressed.read.outside);
  } finally { await aside.close(); }
});

/* A row of buttons that say whether they are pressed (`aria-pressed`) is one field (t-41656) — chips: its
 * title the name (ARIA's name for the row, its fieldset's legend, the words before it), its options the
 * buttons' words, its value the ones pressed — and is no longer said again as buttons. A toggle that stands in a
 * box with a field of its own (a "show" beside a password) is that field's, and stays a button. */
const CHIPS = `<!doctype html><html lang="en"><meta charset="utf-8"><form>
  <div id="coloursTitle">Pick colours</div>
  <div id="colours" role="group" aria-labelledby="coloursTitle">
    <button type="button" aria-pressed="false">Red</button>
    <button type="button" aria-pressed="true">Green</button>
    <button type="button" aria-pressed="false">Blue</button>
  </div>
  <fieldset><legend>Size</legend>
    <div id="size"><button type="button" aria-pressed="false">Small</button><button type="button" aria-pressed="true">Medium</button><button type="button" aria-pressed="false">Large</button></div>
  </fieldset>
  <div class="row"><label for="pw">Password</label>
    <span class="wrap"><input id="pw" type="password"><button type="button" id="show" aria-pressed="false">Show</button></span></div>
  <button type="button" id="go">Go</button>
</form>
<script>
  (() => {
    window.__presses = [];
    const pressed = (button) => button.getAttribute("aria-pressed") === "true";
    // One row lets several be pressed; the other is one choice of several, which lets go of the rest.
    document.getElementById("colours").addEventListener("click", (event) => {
      const button = event.target.closest("button");
      if (!button) return;
      window.__presses.push(button.textContent);
      button.setAttribute("aria-pressed", String(!pressed(button)));
    });
    document.getElementById("size").addEventListener("click", (event) => {
      const button = event.target.closest("button");
      if (!button) return;
      window.__presses.push(button.textContent);
      for (const other of document.querySelectorAll("#size button")) other.setAttribute("aria-pressed", String(other === button));
    });
  })();
</script>`;
const heldChips = (target, row) => target.evaluate((selector) =>
  [...document.querySelectorAll(selector + " button")].filter((button) => button.getAttribute("aria-pressed") === "true").map((button) => button.textContent), row);
const pressesOf = (target) => target.evaluate(() => window.__presses.slice());

await test("a_row_of_buttons_that_say_they_are_pressed_is_one_field_named_by_its_title_with_the_buttons_as_its_options", async () => {
  const chips = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
    await chips.setContent(CHIPS);
    const read = await readFields(chips);
    const likes = read.fields.find((one) => one.handle === "#colours");
    const diet = read.fields.find((one) => one.handle === "#size");
    assert(likes && likes.kind === "chips", "a row of buttons that say whether they are pressed is one field of kind chips", read.fields);
    assert(likes.label === "Pick colours" && JSON.stringify(likes.options) === JSON.stringify(["Red", "Green", "Blue"])
      && JSON.stringify(likes.value) === JSON.stringify(["Green"]),
    "named by the title ARIA gives the row, its options the buttons' words, its value the buttons pressed", likes);
    assert(diet && diet.kind === "chips" && diet.label === "Size" && JSON.stringify(diet.value) === JSON.stringify(["Medium"]),
      "a row in a fieldset is named by the legend", diet);
    const buttons = read.actions.map((one) => one.label);
    assert(!buttons.some((label) => ["Red", "Green", "Blue", "Small", "Medium", "Large"].includes(label)),
      "the buttons of a row are not said again as buttons", buttons);
    assert(buttons.includes("Show") && buttons.includes("Go") && !read.fields.some((one) => one.kind === "chips" && one.handle !== "#colours" && one.handle !== "#size"),
      "a toggle beside a field of its own stays a button", { buttons, fields: read.fields.map((one) => one.handle) });
    await chips.setContent(`<!doctype html><html lang="en"><meta charset="utf-8"><form>
      <div id="yn"><button type="button" aria-pressed="false">Yes</button><button type="button" aria-pressed="false">No</button></div>
      <ul id="wrapped"><li><button type="button" aria-pressed="false">Alpha</button></li><li><button type="button" aria-pressed="true">Beta</button></li><li><button type="button" aria-pressed="false">Gamma</button></li></ul>
      <div id="tri"><button type="button" aria-pressed="mixed">Some</button><button type="button" aria-pressed="false">Few</button></div>
      <div class="flat"><label for="p1">Pin</label><input id="p1" type="password"><button type="button" aria-pressed="false">Reveal pin</button>
        <label for="p2">Repeat</label><input id="p2" type="password"><button type="button" aria-pressed="false">Reveal repeat</button></div></form>`);
    const bare = await readFields(chips);
    const yn = bare.fields.find((one) => one.handle === "#yn");
    const wrapped = bare.fields.find((one) => one.handle === "#wrapped");
    assert(yn && yn.kind === "chips" && yn.label === "" && JSON.stringify(yn.options) === JSON.stringify(["Yes", "No"]),
      "a row the page gives no title is still one field, with the name empty for the words to say so", bare.fields);
    assert(wrapped && wrapped.kind === "chips" && JSON.stringify(wrapped.options) === JSON.stringify(["Alpha", "Beta", "Gamma"])
      && JSON.stringify(wrapped.value) === JSON.stringify(["Beta"]), "buttons each in a box of their own are one row", bare.fields);
    assert(!bare.fields.some((one) => one.handle === "#tri") && ["Some", "Few"].every((label) => bare.actions.some((one) => one.label === label)),
      "a button half pressed says a state the read has no word for: it stays a button, and so does the one beside it — it is no row of the chips the page has elsewhere", { fields: bare.fields.map((one) => one.handle), actions: bare.actions.map((one) => one.label) });
    assert(bare.fields.filter((one) => one.kind === "chips").map((one) => one.handle).sort().join() === "#wrapped,#yn"
      && ["Reveal pin", "Reveal repeat"].every((label) => bare.actions.some((one) => one.label === label)),
    "toggles with a field between them, each beside its own, are buttons and no row", { fields: bare.fields.map((one) => `${one.kind} ${one.handle}`), actions: bare.actions.map((one) => one.label) });
    return [likes, diet, yn].map((one) => one.label || "(no title)").join(" · ");
  } finally { await chips.close(); }
});

await test("a_row_of_chips_is_written_by_pressing_only_the_buttons_whose_state_differs_as_the_page_behaves", async () => {
  const chips = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
    await chips.setContent(CHIPS);
    const read = await readFields(chips);
    const set = await fillBundle(chips, { "#colours": ["Red", "Blue"] }, read.fingerprint);
    assert(set.results[0]?.status === "set" && JSON.stringify(set.results[0].now) === JSON.stringify(["Red", "Blue"]),
      "a list of the options wanted is written and read back as the list held", set.results);
    assert(JSON.stringify(await heldChips(chips, "#colours")) === JSON.stringify(["Red", "Blue"]), "the page holds what was asked", await heldChips(chips, "#colours"));
    assert(JSON.stringify((await pressesOf(chips)).sort()) === JSON.stringify(["Blue", "Green", "Red"]),
      "each button that differed was pressed once and no other", await pressesOf(chips));
    const same = await fillBundle(chips, { "#colours": ["Red", "Blue"] });
    assert(same.results[0]?.status === "same" && (await pressesOf(chips)).length === 3, "a row that already holds it is pressed no more", same.results);
    const single = await fillBundle(chips, { "#size": ["Small"] });
    const afterDiet = (await pressesOf(chips)).slice(3);
    assert(single.results[0]?.status === "set" && JSON.stringify(await heldChips(chips, "#size")) === JSON.stringify(["Small"]),
      "one choice of several: the page lets go of the other itself", single.results);
    assert(JSON.stringify(afterDiet) === JSON.stringify(["Small"]), "so the button the page had let go of is not pressed again", afterDiet);
    const words = await fillBundle(chips, { "#colours": "Green, Blue" });
    assert(words.results[0]?.status === "set" && JSON.stringify(await heldChips(chips, "#colours")) === JSON.stringify(["Green", "Blue"]),
      "the same options said as one text", words.results);
    const before = (await pressesOf(chips)).length;
    const nothing = await fillBundle(chips, { "#colours": ["Nonexistent"] });
    assert(nothing.results[0]?.status === "no_option" && JSON.stringify(nothing.results[0].options) === JSON.stringify(["Red", "Green", "Blue"])
      && (await pressesOf(chips)).length === before, "an option the row lacks is refused by name with the options, and nothing is pressed", nothing.results);
    return JSON.stringify(await pressesOf(chips));
  } finally { await chips.close(); }
});

/* A value split across several fields is told by the caption of the group the parts stand in (t-41656): a part
 * the page names only by its own short words ("Hour") takes the group's caption in front of it
 * (`<caption> — <words>`), when the group holds more than one such part and the words do not already say it. Fields
 * the page names by a label of its own, a part alone in its box and names that already hold the caption are as they were. */
const PARTS = `<!doctype html><html lang="en"><meta charset="utf-8"><form>
  <div id="rtCap">End time <span>*</span></div>
  <div role="group" aria-labelledby="rtCap">
    <div id="ampm" role="radiogroup" aria-label="AM or PM"><button type="button" role="radio" aria-checked="false">AM</button><button type="button" role="radio" aria-checked="false">PM</button></div>
    <select id="rtHour" aria-label="Hour"><option value="">-</option><option value="9">9</option></select>
    <select id="rtMin" aria-label="Minute"><option value="">-</option><option value="00">00</option></select>
  </div>
  <div id="ptCap">Start time</div>
  <div role="group" aria-labelledby="ptCap">
    <select id="ptHour" aria-label="Hour"><option value="">-</option><option value="9">9</option></select>
    <select id="ptMin" aria-label="Minute"><option value="">-</option><option value="00">00</option></select>
  </div>
  <div class="row"><span>Phone</span> <input id="p1" aria-label="Area"> <input id="p2" aria-label="Number"></div>
  <fieldset><legend>Billing</legend><label>Street <input id="street"></label><label>City <input id="city"></label></fieldset>
  <div class="row"><span>Search</span> <input id="q" aria-label="Query"></div>
  <dl><div class="row"><dt>Email</dt><dd><input id="e-id" aria-label="Email name"><span>@</span><input id="e-dom" aria-label="Email domain"></dd></div></dl>
  <div id="bdCap">Birth day *</div>
  <div role="group" aria-labelledby="bdCap">
    <select id="bY" aria-label="Year"><option value="">-</option><option>2000</option></select>
    <select id="bM" aria-label="Month"><option value="">-</option><option>1</option></select>
    <select id="bD" aria-label="Day"><option value="">-</option><option>1</option></select>
  </div>
  <ul><li><span>Mint 1 bunch</span> <input type="checkbox" id="pick" aria-label="Mint select">
    <div class="step"><button type="button" aria-label="Less">-</button><input id="qty" aria-label="Count" value="1"><button type="button" aria-label="More">+</button></div></li></ul>
</form>`;
await test("a_part_the_page_names_only_by_its_own_short_words_is_told_by_the_caption_of_its_group_or_row", async () => {
  const parts = await browser.newPage({ viewport: { width: 900, height: 900 } });
  try {
    await parts.setContent(PARTS);
    const read = await readFields(parts);
    const label = (handle) => read.fields.find((one) => one.handle === handle)?.label;
    assert(label("#rtHour") === "End time — Hour *" && label("#rtMin") === "End time — Minute *" && label("#ampm") === "End time — AM or PM *",
      "the parts of a group the page names say its caption, and the star the page put on the caption stays with them", read.fields.map((one) => one.label));
    assert(label("#ptHour") === "Start time — Hour" && label("#ptMin") === "Start time — Minute",
      "so two parts of one name are told apart by their groups, not by a number", read.fields.map((one) => one.label));
    assert(label("#p1") === "Phone — Area" && label("#p2") === "Phone — Number",
      "the parts side by side in one box under a caption say it too", read.fields.map((one) => one.label));
    assert(label("#street") === "Street" && label("#city") === "City" && label("#q") === "Query",
      "a field a label names, and a part alone in its box, are as they were", read.fields.map((one) => one.label));
    assert(label("#e-id") === "Email name" && label("#e-dom") === "Email domain",
      "a name that already holds the caption is not given it twice", read.fields.map((one) => one.label));
    assert(label("#bD") === "Birth day — Day *" && label("#bY") === "Birth day — Year *",
      "a name that is a word of the caption (a unit) is still told by it", read.fields.map((one) => one.label));
    assert(label("#pick") === "Mint select" && label("#qty") === "Count",
      "fields of one item that are not side by side — a checkbox and a stepper's box — are no parts of one value", read.fields.map((one) => one.label));
    assert(!read.fields.some((one) => one.ordinal), "no field is told by a number", read.fields.filter((one) => one.ordinal));
    return ["#rtHour", "#ptHour", "#p1"].map(label).join(" · ");
  } finally { await parts.close(); }
});

/* A button the page declares a submit — `type="submit"`, on a button or an input — is marked in the
 * buttons the read, a fill and a press say (t-41656); a button with no such type is not. */
await test("a_button_that_declares_it_submits_the_form_is_marked_and_one_that_does_not_is_not", async () => {
  const submits = await browser.newPage({ viewport: { width: 900, height: 600 } });
  try {
    await submits.setContent(`<!doctype html><html lang="en"><meta charset="utf-8"><form onsubmit="return false">
      <label for="a">A</label> <input id="a">
      <button type="submit" id="s1">Save</button><input type="submit" id="s2" value="Send">
      <button type="button" id="b1">Next</button><button id="b2">Maybe</button><button type="reset" id="r">Reset</button></form>`);
    const read = await readFields(submits);
    const mark = (actions) => Object.fromEntries(actions.map((one) => [one.label, one.submit === true]));
    assert(JSON.stringify(mark(read.actions)) === JSON.stringify({ Save: true, Send: true, Next: false, Maybe: false, Reset: false }),
      "only the buttons that declare a submit are marked", read.actions);
    const filled = await fillBundle(submits, { "#a": "x" }, read.fingerprint);
    assert(JSON.stringify(mark(filled.actions)) === JSON.stringify(mark(read.actions)), "a fill's buttons are marked the same", filled.actions);
    return JSON.stringify(mark(read.actions));
  } finally { await submits.close(); }
});

/* A field's name is taken only from words the page draws (t-41720): text a page keeps from the eye — display, the
 * hidden attribute, visibility, no opacity, a font of no size, a box collapsed to nothing — is no one's name. The
 * words before a field that names nothing else are then the field's own placeholder, or nothing, which the read says. */
const HIDDEN_WORDS = `<!doctype html><html lang="en"><meta charset="utf-8"><style>
  .off { display: none } .ghost { visibility: hidden } .clear { opacity: 0 } .tiny { font-size: 0 }
  .fold { max-height: 0; overflow: hidden } .readers { position: absolute; width: 1px; height: 1px; overflow: hidden; clip: rect(0 0 0 0) }
</style><form>
  <div><label for="l1">Lane</label> <input id="l1"><p class="off">Check the lane</p></div><div><input id="n1" placeholder="Hint one"></div>
  <div><label for="l2">Lane two</label> <input id="l2"><p hidden>Check the second lane</p></div><div><input id="n2" placeholder="Hint two"></div>
  <div><label for="l3">Lane three</label> <input id="l3"><p class="ghost">Check the third lane</p></div><div><input id="n3" placeholder="Hint three"></div>
  <div><label for="l4">Lane four</label> <input id="l4"><p class="clear">Check the fourth lane</p></div><div><input id="n4" placeholder="Hint four"></div>
  <div><label for="l5">Lane five</label> <input id="l5"><p class="tiny">Check the fifth lane</p></div><div><input id="n5" placeholder="Hint five"></div>
  <div><label for="l6">Lane six</label> <input id="l6"><p class="fold">Check the sixth lane</p></div><div><input id="n6" placeholder="Hint six"></div>
  <div><label for="l7">Lane seven</label> <input id="l7"><p class="off">Check the seventh lane</p></div><div><input id="none"></div>
  <div><label for="l8">Lane eight</label> <input id="l8"><p>Say it plainly</p></div><div><input id="n8" placeholder="Hint eight"></div>
  <div><input id="l9"><span class="readers">Reader's note</span><input id="n9"></div>
</form>`;
await test("a_name_is_taken_only_from_words_the_page_draws_so_hidden_text_names_no_field", async () => {
  const hidden = await browser.newPage({ viewport: { width: 900, height: 900 } });
  try {
    await hidden.setContent(HIDDEN_WORDS);
    const read = await readFields(hidden);
    const label = (handle) => read.fields.find((one) => one.handle === handle)?.label;
    const labels = read.fields.map((one) => [one.handle, one.label]);
    for (const [handle, hint] of [["#n1", "Hint one"], ["#n2", "Hint two"], ["#n3", "Hint three"], ["#n4", "Hint four"], ["#n5", "Hint five"], ["#n6", "Hint six"]]) {
      assert(label(handle) === hint, `a field whose words before it are kept from the eye is named by its own placeholder (${handle})`, labels);
    }
    assert(label("#none") === "", "a field with nothing to name it by says it has no name, and borrows no other field's words", labels);
    assert(label("#n8") === "Say it plainly", "words the page draws before a field still name it", labels);
    assert(label("#n9") === "Reader's note", "words drawn for readers only, in a box a pixel wide, are still the page's words", labels);
    return labels.filter(([handle]) => handle.startsWith("#n")).map(([, one]) => one).join(" · ");
  } finally { await hidden.close(); }
});

/* A text read back that differs by its letters from the value given is no different value when the page's own
 * state shows the same one (t-41720): the option a list button's list marks chosen, a date drawn without its
 * year that says the asked month and day. Where the page's state does not say, the door says it cannot see — never
 * a difference it does not know of, never a sameness it cannot show — and where it does say another, it is one. */
const UNSEEN = `<!doctype html><html lang="en"><meta charset="utf-8"><body><form>
  <div><span id="rl">Rating</span> <button type="button" id="rate" class="pick" aria-haspopup="listbox" aria-controls="rate-list" aria-expanded="false" aria-labelledby="rl" data-short="5★">Pick one</button>
    <ul id="rate-list" role="listbox" hidden><li role="option" aria-selected="false" data-short="5★">★★★★★ Five stars</li><li role="option" aria-selected="false" data-short="4★">★★★★ Four stars</li></ul></div>
  <div><span id="tl">Plan</span> <button type="button" id="tier" class="pick" aria-haspopup="listbox" aria-controls="tier-list" aria-expanded="false" aria-labelledby="tl">Pick one</button>
    <ul id="tier-list" role="listbox" hidden><li role="option" data-short="Gold">Gold plan (monthly)</li><li role="option" data-short="Silver">Silver plan (monthly)</li></ul></div>
  <div><span id="sl">Seat</span> <button type="button" id="seat" class="pick keeps" aria-haspopup="listbox" aria-controls="seat-list" aria-expanded="false" aria-labelledby="sl">★★★★ Four stars</button>
    <ul id="seat-list" role="listbox" hidden><li role="option" aria-selected="true">★★★★ Four stars</li><li role="option" aria-selected="false">★★★★★ Five stars</li></ul></div>
  <div><label for="when">Arrival</label> <input id="when" data-draws="short"></div>
  <div><label for="back">Return</label> <input id="back" data-draws="next"></div>
  <div><label for="plain">Memo</label> <input id="plain"></div>
</form><script>
  for (const button of document.querySelectorAll("button.pick")) {
    const list = document.getElementById(button.getAttribute("aria-controls"));
    button.addEventListener("click", () => {
      const open = button.getAttribute("aria-expanded") === "true";
      button.setAttribute("aria-expanded", String(!open));
      list.hidden = open;
    });
    for (const item of list.children) {
      item.addEventListener("click", () => {
        list.hidden = true;
        button.setAttribute("aria-expanded", "false");
        if (button.classList.contains("keeps")) return;
        for (const other of list.children) if (other.hasAttribute("aria-selected")) other.setAttribute("aria-selected", String(other === item));
        button.textContent = item.dataset.short;
      });
    }
  }
  for (const input of document.querySelectorAll("input[data-draws]")) {
    input.addEventListener("change", () => {
      const [, year, month, day] = input.value.match(/^(\\d{4})-(\\d\\d)-(\\d\\d)$/) || [];
      if (!year) return;
      input.value = input.dataset.draws === "short" ? month + "/" + day : month + "/" + String(Number(day) + 1).padStart(2, "0");
    });
  }
</script>`;
await test("a_text_read_back_is_no_different_value_when_the_pages_own_state_shows_the_same_one_and_else_the_door_says_it_cannot_see", async () => {
  const shown = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
    await shown.setContent(UNSEEN);
    const read = await readFields(shown);
    const filled = await fillBundle(shown, {
      "#rate": "Five stars", "#tier": "Gold plan (monthly)", "#seat": "Five stars",
      "#when": "2027-02-17", "#back": "2027-02-17", "#plain": "abc",
    }, read.fingerprint);
    const status = Object.fromEntries(filled.results.map((result) => [result.handle, result.status]));
    const shownNow = Object.fromEntries(filled.results.map((result) => [result.handle, result.now]));
    assert(status["#rate"] === "set", "a list button that shows its choice shortened is no different value when the chosen option is the one asked", { status, shownNow });
    assert(status["#tier"] === "unseen" && shownNow["#tier"] === "Gold",
      "a list that says nothing of which item is chosen: the door passes on what is shown and says it cannot see", { status, shownNow });
    assert(status["#seat"] === "mismatch", "a list that marks another item chosen is a different value", { status, shownNow });
    assert(status["#when"] === "unseen" && shownNow["#when"] === "02/17",
      "a date drawn without its year, with the asked month and day, is neither the same nor another", { status, shownNow });
    assert(status["#back"] === "mismatch" && shownNow["#back"] === "02/18", "a date whose day is another is a different value", { status, shownNow });
    assert(status["#plain"] === "set", "a text that reads back as given is as it was", { status, shownNow });
    return JSON.stringify(status);
  } finally { await shown.close(); }
});

/* A value split across fields says, beside each part with another after it, the short symbol the page draws
 * between them (t-41720) — an @, a dash, a colon, a slash — whether the parts are numbered (no words of their own)
 * or told by their group's caption. Words between them (a unit), a symbol the page does not draw, and fields that are
 * not parts of one value say none. */
const JOINTS = `<!doctype html><html lang="en"><meta charset="utf-8"><style>.off { display: none }</style><form>
  <div class="row"><span>Score</span> <input id="sa"> <span class="sep">/</span> <input id="sb"></div>
  <fieldset><legend>Window</legend><input id="w1" aria-label="From"> ~ <input id="w2" aria-label="To"> <input id="w3" aria-label="Zone"></fieldset>
  <div class="row"><span>Span</span> <input id="u1" aria-label="Hours"> <span class="off">:</span> <input id="u2" aria-label="Minutes"></div>
  <div class="row"><span>Size</span> <input id="d1" aria-label="Width"> by <input id="d2" aria-label="Height"></div>
  <div class="row"><label for="x1">Left</label> <input id="x1"> <span>|</span> <label for="x2">Right</label> <input id="x2"></div>
  <div class="row"><span>Code</span> <input id="c1" size="2">-<input id="c2" size="2">-<input id="c3" size="2"></div>
</form>`;
await test("a_part_of_a_split_value_says_the_short_symbol_the_page_draws_after_it_and_words_or_hidden_marks_are_none", async () => {
  const joints = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
    await joints.setContent(JOINTS);
    const read = await readFields(joints);
    const joint = (handle) => read.fields.find((one) => one.handle === handle)?.joint;
    const labels = read.fields.map((one) => [one.handle, one.label, one.joint]);
    assert(joint("#sa") === "/" && joint("#sb") === undefined, "parts numbered by their caption say the symbol after the first and none after the last", labels);
    assert(joint("#w1") === "~" && joint("#w2") === undefined && joint("#w3") === undefined,
      "parts told by their group's caption say it too, and only where a symbol stands", labels);
    assert(joint("#u1") === undefined && joint("#d1") === undefined, "a symbol the page does not draw, and a word between parts, are no symbol", labels);
    assert(joint("#x1") === undefined && joint("#x2") === undefined, "fields a label of their own names are no parts, whatever stands between them", labels);
    assert(joint("#c1") === "-" && joint("#c2") === "-" && joint("#c3") === undefined, "a symbol between parts with no space around it is as well said", labels);
    return labels.filter(([, , one]) => one).map(([handle, , one]) => `${handle}:${one}`).join(" ");
  } finally { await joints.close(); }
});

/* A field's own choices are no buttons (t-41720): the options of a group of radios the page draws with buttons
 * are said once, as the field's options, and not again in the buttons line. A button that is not a choice stays. */
await test("a_fields_own_choices_are_not_listed_again_as_buttons", async () => {
  const own = await browser.newPage({ viewport: { width: 900, height: 600 } });
  try {
    await own.setContent(`<!doctype html><html lang="en"><meta charset="utf-8"><form>
      <div id="slot" role="radiogroup" aria-label="Slot"><button type="button" role="radio" aria-checked="false">Morning</button><button type="button" role="radio" aria-checked="true">Evening</button></div>
      <fieldset><legend>Seat</legend><label><input type="radio" name="seat" value="a"> Aisle</label><label><input type="radio" name="seat" value="w"> Window</label></fieldset>
      <button type="button" id="next">Next</button></form><script>
        for (const radio of document.querySelectorAll("[role=radio]")) radio.addEventListener("click", () => {
          for (const other of radio.parentElement.children) other.setAttribute("aria-checked", String(other === radio));
        });
      </script>`);
    const read = await readFields(own);
    const slot = read.fields.find((one) => one.handle === "#slot");
    assert(slot?.kind === "radio" && JSON.stringify(slot.options) === JSON.stringify(["Morning", "Evening"]),
      "the group is one field that offers its options", read.fields);
    assert(JSON.stringify(read.actions.map((one) => one.label)) === JSON.stringify(["Next"]),
      "its options are not listed again as buttons, and the button that is none stays", read.actions);
    const filled = await fillBundle(own, { "#slot": "Morning" }, read.fingerprint);
    assert(JSON.stringify(filled.actions.map((one) => one.label)) === JSON.stringify(["Next"]), "a fill's buttons are the same", filled.actions);
    return JSON.stringify(read.actions.map((one) => one.label));
  } finally { await own.close(); }
});

/* A button that stands beside one field is said to be that field's, by its place (t-41720): in the nearest box that
 * holds a field, with no other element between them. A button in a box with two fields, one set apart from its
 * field by other words, and one the form holds directly are no field's. */
const BESIDE = `<!doctype html><html lang="en"><meta charset="utf-8"><form>
  <div class="row"><label for="v">Voucher</label><div class="line"><input id="v"><button type="button" id="apply">Apply</button></div><p>One per order</p></div>
  <div class="row"><input id="a1" aria-label="First"> <input id="a2" aria-label="Second"> <button type="button" id="swap">Swap</button></div>
  <div class="row"><label for="far">Far</label><input id="far"><p>A note about it</p><button type="button" id="apart">Check</button></div>
  <div class="step"><button type="button" id="less" aria-label="Less">-</button><input id="qty" aria-label="Count"><button type="button" id="more" aria-label="More">+</button></div>
  <ul><li><label><input type="checkbox" id="agree"> Terms</label> <button type="button" id="view">View</button></li></ul>
  <button type="button" id="next">Next</button></form>`;
await test("a_button_beside_one_field_is_said_to_be_that_fields_by_its_place_and_no_other_is", async () => {
  const beside = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
    await beside.setContent(BESIDE);
    const read = await readFields(beside);
    const of = (id) => read.actions.find((one) => one.handle === "#" + id)?.beside;
    const sides = read.actions.map((one) => [one.handle, one.beside]);
    assert(of("apply") === "#v", "the button in the box of one field and next to it is that field's", sides);
    assert(of("less") === "#qty" && of("more") === "#qty", "both buttons around one field are its", sides);
    assert(of("view") === "#agree", "a button next to a checkbox is the checkbox's", sides);
    assert(of("swap") === undefined, "a button in a box with two fields is no one's", sides);
    assert(of("apart") === undefined, "a button set apart from its field by other words is no one's", sides);
    assert(of("next") === undefined, "a button the form holds directly is no field's", sides);
    const filled = await fillBundle(beside, { "#v": "X1" }, read.fingerprint);
    assert(filled.actions.find((one) => one.handle === "#apply")?.beside === "#v", "a fill's buttons say it too", filled.actions);
    return sides.filter(([, one]) => one).map(([handle, one]) => `${handle}→${one}`).join(" ");
  } finally { await beside.close(); }
});

/* A list drawn once and never marked again (t-41720): choosing an item closes it and the button shows the item shortened, while the mark that says which
 * item is chosen stays where the page last drew it. That mark is not the page's word about the choice now: another item marked chosen is no proof the
 * value is another, so the door says it cannot see — it does not say "다른 값". */
const STALE = `<!doctype html><html lang="en"><meta charset="utf-8"><form onsubmit="return false">
  <div><span id="pl">Pick plan</span> <button type="button" id="plan" aria-haspopup="listbox" aria-controls="plan-list" aria-expanded="false" aria-labelledby="pl">Starter</button>
    <ul id="plan-list" role="listbox" hidden><li role="option" aria-selected="true" data-short="Starter">Starter plan</li><li role="option" aria-selected="false" data-short="Pro">Pro plan</li></ul></div>
</form><script>
  const button = document.getElementById("plan"), list = document.getElementById("plan-list");
  button.addEventListener("click", () => {
    const open = button.getAttribute("aria-expanded") === "true";
    button.setAttribute("aria-expanded", String(!open));
    list.hidden = open;
  });
  for (const item of list.children) item.addEventListener("click", () => {
    list.hidden = true;
    button.setAttribute("aria-expanded", "false");
    button.textContent = item.dataset.short;
  });
</script>`;
await test("a_list_whose_chosen_mark_is_not_kept_up_to_date_is_no_proof_of_another_value_so_the_door_says_it_cannot_see", async () => {
  const stale = await browser.newPage({ viewport: { width: 900, height: 600 } });
  try {
    await stale.setContent(STALE);
    const read = await readFields(stale);
    const filled = await fillBundle(stale, { "#plan": "Pro plan" }, read.fingerprint);
    const one = filled.results[0];
    assert(one?.status === "unseen" && one.now === "Pro",
      "the item asked is not marked chosen and another still is — the mark is the page's old word, so the door can neither say the value is another nor the same", filled.results);
    return `${one.status} ${JSON.stringify(one.now)}`;
  } finally { await stale.close(); }
});

/* A list drawn only while it is open (t-41720): its items are made when the button opens it and the box that holds them is hidden again once one is chosen, so at the
 * read-back no item is drawn to compare the asked words with, and the button shows the choice shortened. Nothing there tells the same value from another — the door says
 * it cannot see; it does not say "다른 값" for want of an item to look at. */
const OPEN_ONLY = `<!doctype html><html lang="en"><meta charset="utf-8"><form onsubmit="return false">
  <div><span id="gl">Region</span> <button type="button" id="region" aria-haspopup="listbox" aria-expanded="false" aria-labelledby="gl"><span id="gv">Pick</span></button>
    <div id="gpop" hidden><ul id="glist" role="listbox"></ul></div></div>
</form><script>
  const button = document.getElementById("region"), pop = document.getElementById("gpop"), list = document.getElementById("glist"), shown = document.getElementById("gv");
  const items = [["Oslo (NO)", "NO"], ["Lima (PE)", "PE"]];
  button.addEventListener("click", () => {
    if (!pop.hidden) { pop.hidden = true; button.setAttribute("aria-expanded", "false"); return; }
    list.innerHTML = items.map(([name, code]) => '<li role="option" aria-selected="false" data-code="' + code + '">' + name + '</li>').join("");
    pop.hidden = false;
    button.setAttribute("aria-expanded", "true");
  });
  list.addEventListener("click", (event) => {
    const item = event.target.closest("li");
    if (!item) return;
    shown.textContent = item.dataset.code;
    pop.hidden = true;
    button.setAttribute("aria-expanded", "false");
  });
</script>`;
await test("a_list_drawn_only_while_it_is_open_leaves_no_item_to_compare_so_the_door_says_it_cannot_see", async () => {
  const closed = await browser.newPage({ viewport: { width: 900, height: 600 } });
  try {
    await closed.setContent(OPEN_ONLY);
    const read = await readFields(closed);
    const filled = await fillBundle(closed, { "#region": "Lima (PE)" }, read.fingerprint);
    const one = filled.results[0];
    assert(one?.status === "unseen" && one.now === "PE",
      "the list is shut and draws no item, the button shows the choice shortened: the door can neither say the value is another nor the same", filled.results);
    return `${one.status} ${JSON.stringify(one.now)}`;
  } finally { await closed.close(); }
});

/* A group of radios the page names only by plain words that stand in its row (t-41720): each radio is wrapped in its own label, so the label is the radio's, not a box around
 * the group, and does not use up a box of the words' reach — a title in the row, one box beyond the old reach of three, names the group. A group that had a name keeps it,
 * and a group with no words in its own row still has none (the words of another row are never borrowed). */
const WRAPPED = `<!doctype html><html lang="en"><meta charset="utf-8"><form onsubmit="return false"><div class="card"><h3>Page notes</h3>
  <div class="row"><span class="lbl">Shirt colour</span><div class="fld"><div class="radios">
    <label><input type="radio" name="rc" value="a" checked> Red</label><label><input type="radio" name="rc" value="b"> Blue</label></div></div></div>
  <div class="row"><div class="fld"><div class="radios">
    <label><input type="radio" name="zz" value="a"> Alpha</label><label><input type="radio" name="zz" value="b"> Beta</label></div></div></div>
  <div class="far"><span class="lbl">Print finish</span><div class="row"><div class="box"><div class="fld"><div class="radios">
    <label><input type="radio" name="sp" value="a"> Matte</label><label><input type="radio" name="sp" value="b"> Gloss</label></div></div></div></div></div>
</div></form>`;
await test("a_radio_group_whose_radios_are_each_wrapped_in_a_label_takes_the_plain_text_title_that_stands_one_box_beyond_the_old_reach", async () => {
  const wrapped = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
    await wrapped.setContent(WRAPPED);
    const read = await readFields(wrapped);
    const label = (name) => read.fields.find((one) => one.handle.includes(`name="${name}"`))?.label;
    const labels = read.fields.map((one) => [one.handle, one.label]);
    assert(label("rc") === "Shirt colour", "the title in the group's row names a group of radios each wrapped in its own label", labels);
    assert(label("zz") === "", "a group with no words in its own row is still nameless — the words of the row above are not borrowed", labels);
    assert(label("sp") === "", "words two boxes further out stay out of reach", labels);
    return labels.map(([, one]) => JSON.stringify(one)).join(" · ");
  } finally { await wrapped.close(); }
});

const NAMED_ALREADY = `<!doctype html><html lang="en"><meta charset="utf-8"><form onsubmit="return false">
  <fieldset><legend>Seating</legend><label><input type="radio" name="s1" value="a"> Aisle</label><label><input type="radio" name="s1" value="b"> Window</label></fieldset>
  <div id="pl">Plan</div><div role="radiogroup" aria-labelledby="pl"><label><input type="radio" name="p" value="a"> Basic</label><label><input type="radio" name="p" value="b"> Plus</label></div>
  <div class="outer"><span class="lbl">Farther title</span><div class="row"><span class="lbl">Near title</span><div class="radios">
    <label><input type="radio" name="n" value="a"> One</label><label><input type="radio" name="n" value="b"> Two</label></div></div></div>
  <div class="row"><span class="lbl">Buttons title</span><div class="radios" id="bt" role="radiogroup"><button type="button" role="radio" aria-checked="false">Left</button><button type="button" role="radio" aria-checked="true">Right</button></div></div>
  <label for="t1">Voucher</label> <input id="t1">
  <label><input type="checkbox" id="c1"> Terms</label>
</form>`;
await test("a_radio_group_that_already_had_a_name_keeps_it_when_the_reach_of_the_words_grows_by_the_wrapping_label", async () => {
  const kept = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
    await kept.setContent(NAMED_ALREADY);
    const read = await readFields(kept);
    const label = (key) => read.fields.find((one) => one.handle.includes(key))?.label;
    const labels = read.fields.map((one) => [one.handle, one.label]);
    assert(label('name="s1"') === "Seating", "a fieldset's legend still names its group", labels);
    assert(label('name="p"') === "Plan", "a group that ARIA names still goes by that name", labels);
    assert(label('name="n"') === "Near title", "of two titles the nearer names the group, as before", labels);
    assert(read.fields.find((one) => one.handle === "#bt")?.label === "Buttons title", "radios drawn as buttons are named as they were", labels);
    assert(label("#t1") === "Voucher" && label("#c1") === "Terms", "a text field and a checkbox are named as they were", labels);
    return labels.map(([, one]) => one).join(" · ");
  } finally { await kept.close(); }
});

/* A field the page keeps from being typed in and fills from a window a button opens (a pick from a list the page searches) says which button opens it (t-41720): the
 * button beside it, else the one beside the read-only field next to it; and the answer of a fill that cannot write it says the same. A window of the same origin that holds a
 * frame is read once it is open — the frame's field and button are in the read. */
const OPENER = `<!doctype html><html lang="en"><meta charset="utf-8"><form onsubmit="return false">
  <div class="line"><input id="lk" readonly aria-label="Locker"><button type="button" id="pick">Pick a locker</button></div>
  <input id="pt" readonly aria-label="Parcel point">
  <input id="note" aria-label="Note">
  <div id="layer" hidden><iframe id="fr" title="Locker search"></iframe></div>
</form>
<script>
  document.getElementById("pick").addEventListener("click", () => {
    const frame = document.getElementById("fr");
    if (!frame.getAttribute("srcdoc")) frame.setAttribute("srcdoc", '<!doctype html><form><input id="q" aria-label="Search words"><button type="submit">Go</button></form>');
    document.getElementById("layer").hidden = false;
  });
</script>`;
await test("a_read_only_field_says_the_button_that_opens_it_beside_it_or_beside_the_read_only_field_next_to_it", async () => {
  const opener = await browser.newPage({ viewport: { width: 900, height: 600 } });
  try {
    await opener.setContent(OPENER);
    const read = await readFields(opener);
    const opens = (handle) => read.fields.find((one) => one.handle === handle)?.opens;
    assert(opens("#lk")?.handle === "#pick" && opens("#lk")?.label === "Pick a locker", "the button that stands beside a read-only field opens it", read.fields);
    assert(opens("#pt")?.handle === "#pick", "a read-only field with no button of its own is opened by the one beside the read-only field next to it", read.fields);
    assert(opens("#note") === undefined, "a field that can be written has none", read.fields);
    return JSON.stringify([opens("#lk"), opens("#pt")]);
  } finally { await opener.close(); }
});
await test("a_fill_that_the_page_keeps_from_writing_answers_the_button_that_opens_the_field", async () => {
  const opener = await browser.newPage({ viewport: { width: 900, height: 600 } });
  try {
    await opener.setContent(OPENER);
    const read = await readFields(opener);
    const filled = await fillBundle(opener, { "#pt": "North Gate 9" }, read.fingerprint);
    const one = filled.results[0];
    assert(one?.status === "read_only", "the page keeps the field from being written", filled.results);
    assert(one.opens?.handle === "#pick" && one.opens?.label === "Pick a locker", "the answer names the button that opens it", one);
    return `${one.status} ${one.opens?.handle}`;
  } finally { await opener.close(); }
});
await test("a_layer_that_holds_a_frame_of_the_same_origin_is_read_once_it_is_open", async () => {
  const opener = await browser.newPage({ viewport: { width: 900, height: 600 } });
  try {
    await opener.setContent(OPENER);
    const shut = await readFields(opener);
    assert(!shut.fields.some((one) => one.handle.includes(" >> ")), "a layer that is shut shows no field of its frame", shut.fields);
    await opener.click("#pick");
    await opener.waitForTimeout(200);
    const open = await readFields(opener);
    const inside = open.fields.find((one) => one.handle === "#fr >> #q");
    assert(inside && inside.label === "Search words", "the frame's search field is in the read once the layer is open", open.fields);
    const go = open.actions.find((one) => one.handle.startsWith("#fr >> ") && one.label === "Go");
    assert(go && go.submit === true, "and its button, which says it submits", open.actions);
    return `${inside.handle} · ${go.handle}`;
  } finally { await opener.close(); }
});

/* A text field with a list of suggestions the page makes after the text (t-41720): the page builds the list 350 ms after something is typed and shuts it 150 ms after the field loses the focus,
 * and the value it takes is the item chosen from the list, not the text typed. A fill types the text and keeps the field, waits in the passes that follow for the list, and presses the item whose
 * words are the asked ones — the one that is a whole line of an item, not the items that only hold the words — and writes the other fields of its bundle first, so none takes the focus
 * from the field while its list is made. A text field with no such list is written as before. */
const SUGGEST = `<!doctype html><html lang="en"><meta charset="utf-8"><form onsubmit="return false">
  <div class="ac"><input id="spot" aria-label="Pickup spot" autocomplete="off"><div id="spotList" role="listbox" aria-label="Spot suggestions" hidden></div></div>
  <input id="memo" aria-label="Memo">
  <input id="plain" aria-label="Plain note">
</form>
<script>
  const SPOTS = [{ main: "Pier 7", sub: "Harbour road" }, { main: "Pier 70", sub: "North quay" }, { main: "Pier 7-3", sub: "Cold store" }, { main: "Dock 7", sub: "Harbour road" }];
  const spot = document.getElementById("spot"), list = document.getElementById("spotList");
  let timer = 0, token = 0, found = [];
  window.__chosen = null;
  window.__plainBlurred = false;
  const close = () => { token += 1; clearTimeout(timer); list.hidden = true; list.innerHTML = ""; found = []; };
  const norm = (text) => String(text).replace(/\\s+/g, "").toLowerCase();
  spot.addEventListener("input", () => {
    window.__chosen = null;
    clearTimeout(timer);
    const query = norm(spot.value);
    if (query.length < 2) { close(); return; }
    const mine = ++token;
    list.hidden = false;
    list.innerHTML = '<div class="msg">Searching…</div>';
    timer = setTimeout(() => {
      if (mine !== token) return;
      found = SPOTS.filter((one) => norm(one.main + one.sub).includes(query));
      list.innerHTML = found.length ? found.map((one, at) => '<div role="option" data-at="' + at + '"><span>' + one.main + '</span><span>' + one.sub + '</span></div>').join("")
        : '<div class="msg">No results</div>';
    }, 350);
  });
  spot.addEventListener("blur", () => { setTimeout(() => { if (document.activeElement !== spot) close(); }, 150); });
  list.addEventListener("mousedown", (event) => event.preventDefault());
  list.addEventListener("click", (event) => {
    const item = event.target.closest("[role=option]");
    if (!item) return;
    window.__chosen = found[Number(item.dataset.at)];
    spot.value = window.__chosen.main;
    close();
  });
  document.getElementById("plain").addEventListener("blur", () => { window.__plainBlurred = true; });
</script>`;
await test("a_text_field_with_a_list_the_page_makes_after_the_text_takes_the_item_chosen_from_the_list_not_the_text_typed", async () => {
  const suggest = await browser.newPage({ viewport: { width: 900, height: 600 } });
  try {
    await suggest.setContent(SUGGEST);
    const read = await readFields(suggest);
    const filled = await fillBundle(suggest, { "#spot": "Pier 7", "#memo": "Back door" }, read.fingerprint);
    const by = Object.fromEntries(filled.results.map((one) => [one.handle, one]));
    assert(by["#spot"]?.status === "set" && by["#memo"]?.status === "set", "the field and the others of the bundle take what they are asked", filled.results);
    const chosen = await suggest.evaluate(() => window.__chosen);
    assert(chosen && chosen.main === "Pier 7", "the page took the item chosen from its list — the one whose line is the words asked, not Pier 70 or Pier 7-3", chosen);
    assert(await suggest.evaluate(() => document.getElementById("spot").value) === "Pier 7", "and the field shows it");
    return JSON.stringify(chosen);
  } finally { await suggest.close(); }
});
await test("a_text_field_whose_list_shows_no_item_for_the_words_asked_says_no_option_and_keeps_the_text", async () => {
  const suggest = await browser.newPage({ viewport: { width: 900, height: 600 } });
  try {
    await suggest.setContent(SUGGEST);
    const read = await readFields(suggest);
    const filled = await fillBundle(suggest, { "#spot": "Quay 99" }, read.fingerprint);
    const one = filled.results[0];
    assert(one?.status === "no_option", "no item of the list is the words asked", filled.results);
    assert(await suggest.evaluate(() => document.getElementById("spot").value) === "Quay 99", "the text typed stays in the field");
    assert(await suggest.evaluate(() => window.__chosen) === null, "and nothing was chosen");
    return one.status;
  } finally { await suggest.close(); }
});

await test("a_text_field_with_no_list_beside_it_is_written_as_before_and_loses_the_focus", async () => {
  const suggest = await browser.newPage({ viewport: { width: 900, height: 600 } });
  try {
    await suggest.setContent(SUGGEST);
    const read = await readFields(suggest);
    const filled = await fillBundle(suggest, { "#plain": "Nothing" }, read.fingerprint);
    assert(filled.results[0]?.status === "set", "the text is in", filled.results);
    assert(await suggest.evaluate(() => window.__plainBlurred) === true, "and the field lost the focus, as a fill leaves a field", filled.results);
    assert(await suggest.evaluate(() => document.activeElement && document.activeElement.id) !== "plain", "it is not the one that has the focus");
    return "blurred";
  } finally { await suggest.close(); }
});

/* A button that opens a dialog (`aria-haspopup="dialog"`) says the name of the dialog it opens, and a date can be given to it (t-41720): a dialog the page keeps beside its buttons holds a calendar of two
 * months drawn when it opens, with arrows that page it and a button that applies the range. The calendar's days are one thing, not sixty buttons — the buttons a read lists are the page's own and
 * the dialog's (the one that applies the range is among them). A fill given a date for the button opens the dialog, pages to the month and presses the day. */
const STAY = `<!doctype html><html lang="en"><meta charset="utf-8"><form onsubmit="return false">
  <div class="cap">Stay</div>
  <div class="wrap">
    <div class="trig">
      <button type="button" id="from" aria-haspopup="dialog" aria-expanded="false"><span>Start date</span> <span id="fromTxt">Pick a date</span></button>
      <button type="button" id="to" aria-haspopup="dialog" aria-expanded="false"><span>End date</span> <span id="toTxt">Pick a date</span></button>
    </div>
    <div id="pop" role="dialog" aria-label="Stay dates" hidden>
      <div class="head"><button type="button" id="prev" aria-label="Earlier">‹</button><span id="sum"></span><button type="button" id="next" aria-label="Later">›</button></div>
      <div id="months"></div>
      <div class="foot"><button type="button" id="reset">Clear</button> <button type="button" id="apply" disabled>Done</button></div>
    </div>
  </div>
</form>
<script>
  const MONTHS = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
  const $ = (id) => document.getElementById(id);
  const pad = (number) => String(number).padStart(2, "0");
  const first = { y: 2026, m: 10 };
  let view = { ...first }, pend = { start: null, end: null }, applied = null;
  window.__pend = pend;
  const monthHtml = (y, m) => {
    let html = '<div class="month" role="group" aria-label="' + y + ' ' + MONTHS[m - 1] + '"><h4>' + y + ' ' + MONTHS[m - 1] + '</h4><div class="days">';
    for (let d = 1; d <= new Date(y, m, 0).getDate(); d += 1) {
      const date = y + "-" + pad(m) + "-" + pad(d);
      html += '<button type="button" class="day" data-date="' + date + '" aria-label="' + MONTHS[m - 1] + ' ' + d + '"><span class="n">' + d + '</span><span class="r">2 left</span></button>';
    }
    return html + "</div></div>";
  };
  const render = () => {
    const next = view.m === 12 ? { y: view.y + 1, m: 1 } : { y: view.y, m: view.m + 1 };
    $("months").innerHTML = monthHtml(view.y, view.m) + monthHtml(next.y, next.m);
    $("prev").disabled = view.y === first.y && view.m === first.m;
    $("apply").disabled = !(pend.start && pend.end);
    $("sum").textContent = pend.start ? (pend.end ? pend.start + " to " + pend.end : pend.start + " - pick the last day") : "Pick the first day";
    window.__pend = { ...pend };
  };
  const open = () => { if ($("pop").hidden) { pend = { start: applied ? applied.start : null, end: applied ? applied.end : null }; render(); $("pop").hidden = false; } };
  $("from").addEventListener("click", open);
  $("to").addEventListener("click", open);
  $("prev").addEventListener("click", () => { view = view.m === 1 ? { y: view.y - 1, m: 12 } : { y: view.y, m: view.m - 1 }; render(); });
  $("next").addEventListener("click", () => { view = view.m === 12 ? { y: view.y + 1, m: 1 } : { y: view.y, m: view.m + 1 }; render(); });
  $("months").addEventListener("click", (event) => {
    const day = event.target.closest(".day[data-date]");
    if (!day) return;
    const date = day.dataset.date;
    if (!pend.start || pend.end || date <= pend.start) pend = { start: date, end: null }; else pend = { start: pend.start, end: date };
    render();
  });
  $("apply").addEventListener("click", () => {
    applied = { ...pend };
    $("fromTxt").textContent = applied.start;
    $("toTxt").textContent = applied.end;
    $("pop").hidden = true;
  });
</script>`;
await test("a_button_that_opens_a_dialog_says_the_name_of_the_dialog_it_opens", async () => {
  const stay = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
    await stay.setContent(STAY);
    const read = await readFields(stay);
    const dialogOf = (handle) => read.actions.find((one) => one.handle === handle)?.dialog;
    assert(dialogOf("#from") === "Stay dates" && dialogOf("#to") === "Stay dates", "both buttons name the dialog they open", read.actions);
    assert(read.actions.every((one) => one.dialog === undefined || one.handle === "#from" || one.handle === "#to"), "no other button does", read.actions);
    return `${dialogOf("#from")}`;
  } finally { await stay.close(); }
});
await test("a_calendar_the_page_draws_in_a_dialog_is_no_list_of_buttons_and_the_button_that_applies_it_is_in_the_read", async () => {
  const stay = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
    await stay.setContent(STAY);
    await stay.click("#from");
    const read = await readFields(stay);
    assert(!read.actions.some((one) => /^(October|November|December) \d+$/.test(one.label)), "the days of the calendar are not listed as buttons", read.actions.map((one) => one.label));
    assert(read.actions.some((one) => one.handle === "#apply" && one.disabled === true), "the dialog's button that applies the range is, and it is off until a range is picked", read.actions.map((one) => [one.handle, one.disabled]));
    return `${read.actions.length} buttons`;
  } finally { await stay.close(); }
});
await test("a_fill_given_a_date_for_a_button_that_opens_a_dialog_opens_it_pages_the_calendar_and_presses_the_day", async () => {
  const stay = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
    await stay.setContent(STAY);
    const read = await readFields(stay);
    const filled = await fillBundle(stay, { "#from": "2026-11-20", "#to": "2026-12-04" }, read.fingerprint);
    const pend = await stay.evaluate(() => window.__pend);
    assert(pend.start === "2026-11-20" && pend.end === "2026-12-04", "the page has the range picked: the day of the month paged to, for each", { pend, results: filled.results });
    assert(filled.results.every((one) => one.status === "unseen"), "what the dialog shows is not the date until it is applied: the fill says it cannot tell, and does not press again", filled.results);
    const after = await readFields(stay);
    assert(after.actions.find((one) => one.handle === "#apply")?.disabled === false, "and the button that applies the range is on", after.actions.map((one) => [one.handle, one.disabled]));
    return JSON.stringify(pend);
  } finally { await stay.close(); }
});

/* A frame's page is small and is read whole (t-41720): the buttons of a search's results, drawn beside the search form and not in it, are in the read — a window that holds a search shows its results
 * there. A page's own buttons are still those beside its fields. */
const SEARCH_FRAME = `<!doctype html><html lang="en"><meta charset="utf-8"><form onsubmit="return false">
  <div id="layer"><iframe id="fr" title="Locker search" srcdoc='&lt;!doctype html&gt;&lt;form id="f"&gt;&lt;input id="q" aria-label="Search words"&gt;&lt;button type="submit"&gt;Go&lt;/button&gt;&lt;/form&gt;&lt;p&gt;Results follow&lt;/p&gt;&lt;div id="out"&gt;&lt;/div&gt;&lt;script&gt;document.getElementById("f").addEventListener("submit", function (event) { event.preventDefault(); document.getElementById("out").innerHTML = "&lt;button type=button&gt;Locker A&lt;/button&gt;&lt;button type=button&gt;Locker B&lt;/button&gt;"; });&lt;/script&gt;'></iframe></div>
  <button type="button" id="page-button">Page button</button>
</form>`;
await test("a_frame_of_the_same_origin_is_read_whole_so_the_buttons_of_its_results_beside_its_search_form_are_in_the_read", async () => {
  const searching = await browser.newPage({ viewport: { width: 900, height: 600 } });
  try {
    await searching.setContent(SEARCH_FRAME);
    await searching.waitForTimeout(200);
    await searching.evaluate(() => document.getElementById("fr").contentDocument.querySelector("button[type=submit]").click());
    await searching.waitForTimeout(100);
    const read = await readFields(searching);
    const labels = read.actions.map((one) => one.label);
    assert(labels.includes("Locker A") && labels.includes("Locker B"), "the results drawn beside the frame's search form are buttons of the read", read.actions);
    assert(read.actions.filter((one) => one.label === "Locker A")[0].handle.startsWith("#fr >> "), "each with the handle that names the frame and the button inside it", read.actions);
    return labels.join(" · ");
  } finally { await searching.close(); }
});

/* `type` names a field inside a frame by its handle (t-41720): `#frame >> #field`, the part before the separator the frame and the part after it the field inside — a frame of the page's own
 * origin only. A frame of another origin and a sandboxed one are refused by name and nothing is written; a field inside a frame is typed with the frame's own constructors, and the answer
 * and the page's words never carry the value. A handle held to the form its agent read is refused when the form is no longer that one. */
const FRAMED = `<!doctype html><html lang="en"><meta charset="utf-8"><form onsubmit="return false">
  <label>Name <input id="who"></label>
  <iframe id="same" srcdoc='&lt;!doctype html&gt;&lt;input id="pin" type="password" aria-label="PIN"&gt;&lt;input id="plainf" aria-label="Plain note"&gt;&lt;script&gt;window.__inputs = []; document.getElementById("pin").addEventListener("input", function (event) { window.__inputs.push(event instanceof InputEvent); });&lt;/script&gt;'></iframe>
  <iframe id="sealed" sandbox="allow-scripts" srcdoc='&lt;!doctype html&gt;&lt;input id="pin" type="password" aria-label="PIN"&gt;'></iframe>
  <iframe id="other" src="data:text/html,%3Cinput%20id%3Dpin%20type%3Dpassword%3E"></iframe>
</form>`;
const SECRET_WORDS = "Zq-9981-secret";
await test("a_secret_field_inside_a_frame_of_the_same_origin_is_typed_by_its_handle_and_the_value_stays_out_of_the_answer", async () => {
  const framed = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
    await framed.setContent(FRAMED);
    await framed.waitForTimeout(150);
    const typed = await evalJson(framed, twin.typeScript("#same >> #pin", SECRET_WORDS, "setter"));
    assert(typed.ok && typed.value.method === "value-setter" && typed.value.secureField === true, "the value goes in by the setter, into a field the door calls secret", typed);
    const inside = await framed.evaluate(() => document.getElementById("same").contentDocument.getElementById("pin").value);
    assert(inside === SECRET_WORDS, "and the frame's field holds it");
    const events = await framed.evaluate(() => document.getElementById("same").contentWindow.__inputs);
    assert(events.length === 1 && events[0] === true, "with one input event made by the frame's own constructor", events);
    assert(!JSON.stringify(typed).includes(SECRET_WORDS), "the answer does not carry the value", typed);
    return "typed";
  } finally { await framed.close(); }
});
await test("a_frame_of_another_origin_or_a_sandboxed_one_refuses_the_type_by_name_and_nothing_is_written", async () => {
  const framed = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
    await framed.setContent(FRAMED);
    await framed.waitForTimeout(150);
    for (const handle of ["#sealed >> #pin", "#other >> #pin"]) {
      const typed = await evalJson(framed, twin.typeScript(handle, SECRET_WORDS, "setter"));
      assert(!typed.ok && typed.code === "frame_sealed", `${handle}: a frame the page may not read is refused by name`, typed);
    }
    const missing = await evalJson(framed, twin.typeScript("#none >> #pin", SECRET_WORDS, "setter"));
    assert(!missing.ok && missing.code === "selector_not_found", "a frame that is not there is a selector that finds nothing", missing);
    assert(await framed.evaluate(() => document.getElementById("who").value) === "", "nothing was written to the page");
    return "refused";
  } finally { await framed.close(); }
});
await test("a_type_into_a_frame_held_to_the_form_its_agent_read_is_refused_when_the_form_is_no_longer_that_one", async () => {
  const framed = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
    await framed.setContent(FRAMED);
    await framed.waitForTimeout(150);
    const read = await readFields(framed);
    const held = await evalJson(framed, twin.typeScript("#same >> #pin", SECRET_WORDS, "setter", read.fingerprint));
    assert(held.ok, "the form is the one that was read: the value goes in", held);
    await framed.evaluate(() => { const inner = document.getElementById("same").contentDocument; inner.body.insertAdjacentHTML("beforeend", '<input id="extra" aria-label="Another field">'); });
    const stale = await evalJson(framed, twin.typeScript("#same >> #pin", "other-words", "setter", read.fingerprint));
    assert(!stale.ok && stale.code === "form_stale", "a field that came into the frame since the read: nothing is written", stale);
    assert(await framed.evaluate(() => document.getElementById("same").contentDocument.getElementById("pin").value) === SECRET_WORDS, "and the field keeps what it held");
    return "stale";
  } finally { await framed.close(); }
});

/* The value a `type` writes is in the page script's request and in nothing that script answers (t-41720): every answer the typing's page script encodes — in the page and in a frame — is read for
 * the words of the value, and none holds them; the driver's step for a type says the value is not in its trace. The answer of the Rust side is the page's report and nothing else. */
await test("the_typing_body_answers_without_the_value_it_typed_in_the_page_and_in_a_frame", () => {
  const answers = [...TYPE_BODY.matchAll(/zcEncode\(([\s\S]*?)\);/g)].map((one) => one[1]);
  assert(answers.length >= 3, "the typing answers in a few places", answers.length);
  for (const answer of answers) assert(!/request\.text/.test(answer), "an answer of the typing never carries the value it typed", answer);
  assert(HELPERS.includes("frame_sealed") && TYPE_BODY.includes("form_stale"), "and the two refusals of a field in a frame are the picker's and the typing's");
  return `${answers.length} answers`;
});

/* A control inside a frame of the page's own origin, or inside an open shadow root, is reached by a path — what holds
 * it, " >> ", the selector in there — by every verb that takes a selector, and pressed as one on the page is: with the
 * events of its own window, at a point of its own viewport, and never through what covers it. */
const INSIDE = `<!doctype html><title>inside</title><style>body{margin:0;font:16px system-ui} iframe{display:block;width:600px;height:260px;border:4px solid;margin:30px 0 0 40px}</style>
  <a href="#top" id="top" title="Home >> News">Top</a>
  <iframe id="main" srcdoc='<!doctype html><style>body{margin:0;font:16px system-ui}</style><div style="height:60px">Post</div><button id="go">Open the post</button><button id="late" style="position:absolute;top:900px">Far below</button><my-card id="card">Card words</my-card><script>
    window.heard = [];
    for (const type of ["pointerdown", "mousedown", "click"]) document.addEventListener(type, (event) => heard.push([type, event.composedPath()[0].id, event instanceof MouseEvent, event.view === window, Math.round(event.clientX), Math.round(event.clientY)]));
    card.attachShadow({ mode: "open" }).innerHTML = "<button id=deep><slot></slot></button>";
  </script>'></iframe>
  <x-bar id="bar"><b>Pay</b> now</x-bar>
  <x-list id="list"></x-list>
  <iframe id="shut" sandbox="allow-scripts" srcdoc="<button id=go>Go</button>"></iframe>
  <script>
    window.pressed = [];
    bar.attachShadow({ mode: "open" }).innerHTML = "<button id=pay><span><slot></slot></span></button><button id=icon><x-icon></x-icon></button>";
    bar.shadowRoot.querySelector("x-icon").attachShadow({ mode: "open" }).innerHTML = "<i id=mark style='display:inline-block;width:20px;height:20px'></i>";
    list.attachShadow({ mode: "open" }).innerHTML = "<div><div><button>Deep one</button></div></div><div><button>Second</button></div>";
    for (const root of [bar.shadowRoot, list.shadowRoot]) root.addEventListener("click", (event) => pressed.push(event.target.textContent || event.target.id));
  </script>`;
const openInside = async () => {
  const inside = await browser.newPage({ viewport: { width: 900, height: 700 } });
  await inside.setContent(INSIDE);
  await inside.waitForTimeout(150);
  return inside;
};
await test("a_control_inside_a_frame_or_an_open_shadow_root_is_pressed_by_its_path", async () => {
  const inside = await openInside();
  try {
    const press = (selector, held = undefined) => evalJson(inside, script({ selector, held }, CLICK_BODY));
    const go = await press("#main >> #go");
    assert(go.ok, "the button in the frame was not pressed", go);
    const heard = await inside.evaluate(() => document.getElementById("main").contentWindow.heard);
    const at = await inside.evaluate(() => { const r = document.getElementById("main").contentDocument.getElementById("go").getBoundingClientRect(); return [Math.round(r.left + r.width / 2), Math.round(r.top + r.height / 2), r.left, r.top]; });
    assert(JSON.stringify(heard.map((one) => one.slice(0, 4))) === JSON.stringify(["pointerdown", "mousedown", "click"].map((type) => [type, "go", true, true])), "the frame did not hear its own window's press", heard);
    for (const [type, , , , x, y] of heard.slice(0, 2)) assert(Math.abs(x - at[0]) <= 1 && Math.abs(y - at[1]) <= 1, `${type} stands at another point of the frame's viewport`, { heard, at });
    // The rectangle answered is where the control stands on the page's own screen.
    const frame = await inside.evaluate(() => { const r = document.getElementById("main").getBoundingClientRect(); return [r.left + 4, r.top + 4]; });
    assert(Math.abs(go.value.rect[0] - frame[0] - at[2]) < 1 && Math.abs(go.value.rect[1] - frame[1] - at[3]) < 1, "the rectangle is not on the page's screen", { rect: go.value.rect, frame, at });
    // One scrolled out of the frame's own window is brought into it first; a component inside the frame is a second step of the path.
    for (const [path, id] of [["#main >> #late", "late"], ["#main >> #card >> #deep", "deep"]]) {
      const one = await press(path);
      assert(one.ok, `${path} was not pressed`, one);
      assert((await inside.evaluate(() => document.getElementById("main").contentWindow.heard.at(-1)))[1] === id, `${path} pressed something else`);
    }
    for (const path of ["#bar >> #icon", "#list >> :host > div:nth-of-type(2) > button"]) assert((await press(path)).ok, `${path} was not pressed`);
    assert(JSON.stringify(await inside.evaluate(() => window.pressed)) === JSON.stringify(["icon", "Second"]), "the shadow root's button did not hear its press");
    // What covers it is refused, wherever the cover stands.
    await inside.evaluate(() => document.body.insertAdjacentHTML("beforeend", '<div id="cover" style="position:fixed;inset:0;background:#fff8"></div>'));
    assert((await press("#main >> #go")).code === "element_obscured", "a covered frame was pressed through");
    assert((await press("#bar >> #icon")).code === "element_obscured", "a covered component was pressed through");
    await inside.evaluate(() => document.getElementById("cover").remove());
    // Each step that cannot be taken says why, and what is CSS as it stands is no path.
    const codes = {};
    for (const path of ["#shut >> #go", "#none >> #go", "#main >> #none", "#main >> <<<", "#top >> #go"]) codes[path] = (await press(path)).code;
    assert(JSON.stringify(Object.values(codes)) === JSON.stringify(["frame_sealed", "selector_not_found", "selector_not_found", "invalid_selector", "frame_sealed"]), "a step's refusal", codes);
    assert((await press('a[title="Home >> News"]')).ok, "a selector whose words hold the separator was read as a path");
    await inside.evaluate(() => { document.getElementById("main").style.display = "none"; });
    assert((await press("#main >> #go")).code === "element_not_visible", "a hidden frame's button");
    return JSON.stringify(codes);
  } finally { await inside.close(); }
});

/* A press by words (`click --text`): what an agent has read, pressed as it read it. The words are looked for on the
 * whole page, not on the part a look numbered, and pressed by the script that found them. */
const SHOP = `<!doctype html><title>shop</title>
  <style>body{margin:0;font:16px/24px system-ui} section{height:120px;padding:8px} #box{position:absolute;opacity:0;width:0;height:0}</style>
  <header><a href="/home">Home</a><nav id="menu" hidden><a id="out" href="/out">Sign out</a></nav></header>
  <section><h3>Blue kettle</h3><p>Boils a litre</p><button id="blue">Add to cart</button></section>
  <section><h3>Red kettle</h3><p>Boils two litres</p><button id="red">Add to cart</button></section>
  <section><p>Sign in</p><button id="in">Sign <b>in</b></button><button id="wipe">Delete forever</button><button id="pay">Pay now</button></section>
  <section><a id="flood" href="https://news.example/1"><img alt="Flood warning" width="20" height="20"></a><a href="https://news.example/1">Flood warning</a>
    <label id="agree"><input id="box" type="checkbox">I agree</label><button id="reply"></button><button id="tied">Phone&nbsp;15&nbsp;Pro</button></section>
  <div style="height:3000px"></div><button id="far">Contact us</button>
  <script>
    document.getElementById("reply").textContent = "답글".normalize("NFD");
    window.heard = [];
    addEventListener("click", (event) => { heard.push(event.target.id || event.target.tagName); if (event.target.closest("a")) event.preventDefault(); }, true);
  </script>`;
const openShop = async () => { const shop = await browser.newPage({ viewport: { width: 900, height: 600 } }); await shop.setContent(SHOP); return shop; };
await test("a_press_by_words_presses_the_one_control_they_name_wherever_the_page_keeps_it", async () => {
  const shop = await openShop();
  try {
    const press = (words, more = {}) => evalJson(shop, twin.namedScript({ words, ...more }));
    const heard = () => shop.evaluate(() => window.heard.splice(0).join());
    // Below the fold, spaced and cased otherwise, split by an element, composed otherwise, tied by no-break spaces: the control, not the same words beside it.
    for (const [words, id, others] of [["Contact us", "far", 0], ["  SIGN   in ", "in", 1], ["답글", "reply", 0], ["Phone 15 Pro", "tied", 0], ["Flood warning", "flood", 0]]) {
      const answer = await press(words);
      assert(answer.ok && answer.value.control === true && answer.value.others === others, `「${words}」 was not pressed as a control`, answer);
      const went = await heard();
      assert(went === id, `「${words}」 pressed something else`, went);
    }
    // A box a page draws by its label is pressed by the label.
    assert((await press("I agree")).ok && await shop.evaluate(() => document.getElementById("box").checked), "the label's box was not checked");
    await heard();
    // Words that are no control are pressed themselves, and the answer says so.
    const plain = await press("Boils a litre");
    assert(plain.ok && plain.value.control === false && await heard() === "P", "plain words were not pressed as plain words", plain);
    return "off screen, split, composed, two links to one address, a label's box, plain words";
  } finally { await shop.close(); }
});
await test("a_press_by_words_that_name_several_or_none_presses_nothing_and_lists_what_it_saw", async () => {
  const shop = await openShop();
  try {
    const press = (words, more = {}, held = undefined) => evalJson(shop, twin.namedScript({ words, ...more }, held));
    const still = async (why) => { const now = await shop.evaluate(() => [window.heard.length, window.scrollY]); assert(JSON.stringify(now) === "[0,0]", `${why}: the page was sent something, or moved`, now); };
    const two = await press("Add to cart");
    assert(!two.ok && two.code === "not_one_named" && two.found === 2, "two buttons of one name", two);
    assert(two.list[0].beside.includes("Blue kettle") && two.list[1].beside.includes("Red kettle") && !two.list[0].beside.includes("Red"), "each is told by the words of its own card", two.list);
    for (const [more, why] of [[{ near: "kettle" }, "words beside both"], [{ near: "green" }, "words beside neither"], [{ nth: 3 }, "the third of two"]]) {
      const none = await press("Add to cart", more);
      assert(none.code === "not_one_named" && none.found === 2 && none.list.length === 2, why, none);
    }
    // A name that only holds the words is listed, never pressed for them.
    const part = await press("Delete");
    assert(part.code === "not_one_named" && part.found === 0 && part.holds.map((one) => one.label).join() === "Delete forever", "「Delete」 is not 「Delete forever」", part);
    const shut = await press("Sign out");
    assert(shut.code === "not_one_named" && shut.found === 0 && shut.hidden === 1, "a link in a shut menu is told as hidden", shut);
    const paid = await press("Pay now", {}, [{ kind: "payment", words: ["pay now"] }]);
    assert(paid.code === "held_press", "a walk's press by words paid", paid);
    await still("refused");
    await shop.evaluate(() => { document.getElementById("menu").hidden = false; });
    const went = [];
    for (const [words, more] of [["Add to cart", { near: "Red kettle" }], ["Add to cart", { nth: 1 }], ["Sign out", {}]]) {
      const answer = await press(words, more);
      assert(answer.ok, `「${words}」 ${JSON.stringify(more)} was refused`, answer);
      went.push(await shop.evaluate(() => window.heard.pop()));
    }
    assert(went.join() === "red,blue,out", "another one was pressed", went);
    return `refused with a list; then ${went.join(", ")}`;
  } finally { await shop.close(); }
});
await test("a_press_by_words_reaches_into_frames_and_components_and_leaves_the_settles_watch_standing", async () => {
  const inside = await openInside();
  try {
    await inside.evaluate(() => {
      const page = document.getElementById("main").contentDocument;
      page.body.insertAdjacentHTML("beforeend", "<div style='height:900px'></div><button id='under'>Under it all</button><button id='pinned' style='position:fixed;right:0;bottom:0'>Pinned</button>");
      document.getElementById("main").style.marginTop = "2000px";
      page.getElementById("go").addEventListener("click", () => setTimeout(() => { page.body.append("Opened"); }, 40));
    });
    for (const [words, id] of [["Pinned", "pinned"], ["Under it all", "under"], ["Far below", "late"], ["Card words", "deep"], ["Open the post", "go"]]) {
      const answer = await evalJson(inside, twin.namedScript({ words }));
      assert(answer.ok, `「${words}」 inside the frame was refused`, answer);
      assert((await inside.evaluate(() => document.getElementById("main").contentWindow.heard.at(-1)))[1] === id, `「${words}」 pressed something else`);
      if (id !== "go") continue;
      // What the press changes later is heard: the watch stood before its first event, in the document the answer names.
      await inside.waitForTimeout(80);
      const facts = (await evalJson(inside, settleScript())).value;
      assert(facts.watched && facts.documentEpoch === answer.value.epoch && facts.last > answer.value.pressedAt, "the settle did not hear what the press changed", { facts, answer });
    }
    assert((await evalJson(inside, twin.namedScript({ words: "Second" }))).ok, "a component's button was refused");
    assert(JSON.stringify(await inside.evaluate(() => window.pressed)) === '["Second"]', "the component did not hear its press");
    // Words that stand in a component by themselves are pressed as the component.
    await inside.evaluate(() => {
      const bare = document.body.appendChild(document.createElement("x-bare"));
      bare.attachShadow({ mode: "open" }).innerHTML = "<b>Bare</b> words";
      bare.addEventListener("click", () => window.pressed.push("bare"));
    });
    assert((await evalJson(inside, twin.namedScript({ words: "Bare words" }))).ok, "a component's bare words were refused");
    assert(await inside.evaluate(() => window.pressed.at(-1)) === "bare", "the component did not hear its bare words pressed");
    return "a frame, below its fold, a slot, a shadow root, a component's bare words";
  } finally { await inside.close(); }
});

/* Rows that look alike, and what stands beside the words in them: a press by words goes to what they name, and to
 * nothing that only stands near it, holds them, or shares an address with it. */
const ROWS = `<!doctype html><title>rows</title>
  <style>body{margin:0;font:16px/24px system-ui} ul{margin:0;padding:0} .off{position:absolute;opacity:0;width:0;height:0} #drawer{position:fixed;top:0;left:100%;width:200px}</style>
  <script>let scrollY; let innerWidth = "the page's own";</script>
  <header><button id="login">Log in</button></header><div id="drawer"><button id="hidden-login">Log in</button></div>
  <ul><li id="kettle">Blue kettle <button id="drop" aria-label="Throw away"><svg width="16" height="16"></svg></button></li></ul>
  <p id="notes">Notices on <input id="bell" type="checkbox"></p>
  <button id="wipe">Erase <b>for good</b></button>
  <a id="card" href="https://shop.example/lamp"><h3 id="lamp">Lamp</h3><p>19,000</p></a>
  <p id="charge">Pay 19,000 <button id="ok">Confirm</button></p>
  <div role="menuitem" id="item"><div>Delete</div><div>report.pdf</div></div><div id="bin" onclick="0">Shred <b>notes.txt</b></div>
  <input class="off" id="terms" type="checkbox"><label id="must" for="terms">[Must] <a id="read" href="/terms">Terms</a> agreed</label>
  <label id="news"><input class="off" id="mail" type="checkbox">News by mail <span id="more">What we send</span></label>
  <label><input class="off" type="checkbox" disabled>Everything</label>
  <button id="step" disabled><div>Next</div><div>2 of 3</div></button>
  <ul>${["one", "two", "three"].map((row, at) => `<li id="row-${row}"><p>Row ${row}</p><a href="${["#none", "#!", ""][at]}">Remove</a> <a href="/basket">Take</a> <p>Reply from ${row}</p><button>Reply</button>${at === 2 ? "<button>Cancel</button>" : ""}</li>`).join("")}</ul>
  <a href="/cart" data-id="1">Buy</a> <a href="/cart" data-id="2">Buy</a>
  <div onclick="0"><b>Stir</b></div> <button>Stir</button>
  <a href="/news/1">${"Long name ".repeat(12)}end</a> <a href="/news/2">${"Long name ".repeat(30)}end</a>
  <ul>${["Red", "Green"].map((name) => `<li id="${name}"><h3>Order</h3><p>${name} kettle</p><button>Order</button></li>`).join("")}</ul>
  <p id="shy">Daten&shy;schutz&#8203;</p>
  <h3 id="species">Welwitschia mirabilis</h3><a href="/species/1">Welwitschia mirabilis Hook.f.</a>
  ${[["A", 700], ["B", 500], ["C", 150]].map(([id, gap]) => `<div style="height:${gap}px"></div><button id="${id}">Pick</button>`).join("")}<div style="height:700px"></div>
  <script>
    window.heard = [];
    addEventListener("click", (event) => { const one = event.target; heard.push(one.id || (one.closest("li") || {}).id || one.tagName); if (one.closest("a")) event.preventDefault(); }, true);
    more.addEventListener("click", (event) => { event.preventDefault(); heard.push("told"); });
  </script>`;
// Served under an address, for the links that lead back to the page's own.
const openRows = async (body = ROWS) => {
  const rows = await browser.newPage({ viewport: { width: 900, height: 600 } });
  await rows.route("**/*", (route) => route.fulfill({ contentType: "text/html", body }));
  await rows.goto("https://shop.example/rows");
  return rows;
};
const pressIn = (page) => async (words, more = {}, held = undefined) => {
  const answer = await evalJson(page, twin.namedScript({ words, ...more }, held));
  return { answer, heard: (await page.evaluate(() => window.heard.splice(0))).join() };
};
await test("a_press_by_words_goes_to_what_they_name_and_to_nothing_that_stands_beside_it", async () => {
  const rows = await openRows();
  try {
    const press = pressIn(rows);
    const ticked = () => rows.evaluate(() => [terms.checked, mail.checked].join());
    // Each presses the thing its words are, whatever else its row holds.
    for (const [words, more, went, why] of [
      ["Log in", {}, "login", "a drawer shut off the right edge is not on the page"],
      ["Blue kettle", {}, "kettle", "a button that says something else is not what the row's words name"],
      ["Notices on", {}, "notes", "a box whose value stands in the words beside it"],
      ["Lamp", {}, "lamp", "a whole line of a link's text"],
      ["Terms", {}, "read", "a link inside a box's label"],
      ["What we send", {}, "more,told", "words that listen for themselves inside a box's label"],
      ["Take", {}, "row-one", "links to one address are one"],
      ["Take", { near: "Row two" }, "row-two", "the words beside, where all lead to one address"],
      ["Take", { near: "Remove Take Reply from two" }, "row-two", "the words beside, as a refusal lists them"],
      ["Remove", { near: "Row three" }, "row-three", "the words beside, where all lead nowhere"],
      ["Reply", { near: "Reply from two" }, "row-two", "words beside that hold the button's own"],
      ["Order", { near: "Green kettle" }, "Green", "a button under a heading of its own words"],
      ["Datenschutz", {}, "shy", "characters nobody sees"],
      ["notes.txt", {}, "B", "words in a box that listens for them, whatever else it says"],
      ["Welwitschia mirabilis", { nth: 1 }, "species", "plain words by their number, though a link's name holds them"],
    ]) {
      const { answer, heard } = await press(words, more);
      assert(answer.ok && heard === went, `「${words}」 ${JSON.stringify(more)}: ${why}`, { answer, heard });
    }
    assert(await ticked() === "false,false", "a box was ticked by the press of something in its label");
    const agreed = await press("[Must] Terms agreed");
    assert(agreed.answer.ok && await ticked() === "true,false", "the label's words did not tick its box", agreed);
    // And where they name no one thing, or one that takes no press, nothing is pressed.
    for (const [words, more, code, why] of [
      ["Erase", {}, "not_one_named", "a name that only holds the words, whatever its markup"],
      ["Remove", {}, "not_one_named", "links that lead nowhere are not one link"],
      ["Buy", {}, "not_one_named", "links to one address that say they are two"],
      ["Stir", {}, "not_one_named", "a box that listens for its words, and a button of the same"],
      ["Cancel", { near: "Row one" }, "not_one_named", "the one button there is, in another row than the words beside"],
      ["Welwitschia mirabilis", {}, "not_one_named", "plain words, where a link's name holds them"],
      ["Welwitschia mirabilis", { near: "Hook.f." }, "not_one_named", "the same, with words beside them"],
      ["Everything", {}, "element_disabled", "the label of a box that takes no press"],
      ["Next", {}, "element_disabled", "a line of a button that takes no press"],
    ]) {
      const { answer, heard } = await press(words, more);
      assert(!answer.ok && answer.code === code && heard === "", `「${words}」: ${why}`, { answer, heard });
    }
    // A walk nobody watches presses nothing that pays or deletes, whichever words name it.
    const kept = [{ kind: "payment", words: ["pay "] }, { kind: "delete", words: ["delete", "shred"] }];
    for (const words of ["Pay 19,000 Confirm", "report.pdf", "notes.txt"]) {
      const { answer, heard } = await press(words, {}, kept);
      assert(answer.code === "held_press" && heard === "", `「${words}」 was pressed on a walk nobody watches`, { answer, heard });
    }
    assert((await press("Pay 19,000 Confirm")).heard === "ok", "words that take in their one button's name press it");
    // A page that listens as a whole says every word it shows, and holds none of them.
    await rows.evaluate(() => document.body.setAttribute("onclick", "0"));
    assert((await press("Blue kettle", {}, kept)).heard === "kettle", "a word elsewhere on the page held the press");
    // A name that only holds the words is told whole, or says that it is cut.
    const { answer: { holds } } = await press("Long name");
    assert(holds.length === 2 && holds[0].label.endsWith("name end") && holds[1].label.endsWith("…"), "a name was cut without a word", holds);
    const plain = (await press("Welwitschia mirabilis")).answer;
    assert(plain.list.map((one) => one.role).join() === "text" && plain.holds.map((one) => one.label).join() === "Welwitschia mirabilis Hook.f.", "the link that may be meant was not told", plain);
    return "fifteen pressed, a box ticked, nine refused, three held";
  } finally { await rows.close(); }
});
await test("a_press_by_words_keeps_its_numbers_when_a_press_moves_the_page", async () => {
  const rows = await openRows();
  try {
    const listed = await evalJson(rows, twin.namedScript({ words: "Pick" }));
    assert(listed.code === "not_one_named" && listed.found === 3, "three of one name", listed);
    const went = [];
    for (const nth of [1, 2, 3]) {
      assert((await evalJson(rows, twin.namedScript({ words: "Pick", nth }))).ok, `the ${nth}. was refused`);
      went.push(await rows.evaluate(() => window.heard.pop()));
    }
    assert(went.join("") === "ABC", "a number named another one after a press", went);
    return went.join("");
  } finally { await rows.close(); }
});

/* Several things that say the same words, of which a person means one; and some of which none is surely meant. */
const TWINS = `<!doctype html><title>twins</title>
  <style>body{margin:0;font:16px/24px system-ui} ul{margin:0;padding:0} .off{position:absolute;opacity:0;width:0;height:0} .card{position:relative;display:block}
    .shade::after{content:"";position:absolute;inset:0} .over{position:absolute;inset:0;width:100%;height:100%;margin:0;opacity:0} #chat{position:fixed;right:0;bottom:0}</style>
  <div><nav><a id="shop" href="/shop" data-spot="1" data-item="shop">Shop</a></nav></div>
  <header><nav><a id="sale" href="/sale">Sale</a> <a id="help" href="/help" data-spot="1">Help</a></nav>
    <ul><li>Teapot <a href="/cart" data-id="17">Take out</a></li><li>Bulb <a href="/cart" data-id="18">Take out</a></li></ul></header>
  <main>
    <a href="/kettle/1"><div>Sale</div><div>Blue kettle</div></a> <a href="/kettle/2"><div>Sale</div><div>Red kettle</div></a>
    <label for="q">Search</label><input id="q"><button id="go">Search</button>
    <input value="Seoul"><p><b id="seoul" style="cursor:pointer">Seoul</b></p><input value="Busan"><p id="busan">Busan</p>
    <a class="card shade" href="/lamp"><h3 id="lamp">Desk lamp</h3><p>In stock</p></a>
    <label class="card shade"><input class="off" id="mail" type="checkbox"><span id="letters">Weekly letters</span></label>
    <ul><li id="ten">Order 10 <button>Cancel</button> <button>Return</button></li><li id="one">Order 1 <button>Cancel</button></li></ul>
    <ul><li id="milk">Buy milk<button>Done</button></li><li>Buy bread<button>Done</button></li></ul>
    <article>Kim <ul><li id="kims"><button>Like</button> 3</li></ul></article>
    <ul><li id="red">red.pdf <button>Delete</button></li></ul><p>blue.pdf is gone</p>
    <ul><li>One <a href="#ask">Drop</a></li><li>Two <a href="#ask">Drop</a></li></ul>
    <section><h3>Subscribe</h3><p>A letter a week</p></section><button>Subscribe</button>
    <div role="button" id="again">Buy
      <b>again</b></div>
    <label><input type="checkbox" disabled>Express <span id="why" onclick="heard.push('told')">Why not?</span></label>
    <a href="/tan/1">Tan kettle</a><ul role="listbox"><li id="tan" role="option">Tan</li></ul>
    <a href="/ways/card">Ways to pay by card</a><details><summary id="ways">Ways to pay</summary></details>
    <ul><li>Box 7 <button>Packed</button></li></ul><ul role="listbox"><li role="option">Packed</li></ul>
    <ul>${["<div>Please find it attached</div>", ""].map((more, at) => `<li><a href="/mail/${at}"><div>Re: lease</div>${more}</a></li>`).join("")}</ul>
    ${["<div>From nine to ten</div>", ""].map((more, at) => `<div><a href="/day/${at}"><div>Dentist</div>${more}</a></div>`).join("")}
    <nav><a href="/settings/mail"><div>Email</div><div>Where we write to you</div></a></nav><label id="mailbox" for="to">Email</label><input id="to">
    <input id="state" readonly value="Approved">
    <button>Menu</button><div id="men">Men</div><input placeholder="Search products"><p id="products">Products</p>
    <select><option>Sent back</option><option>Refunded</option></select><p id="back">Refunded</p><button>Throw away</button>
    <div style="height:900px"></div>
    <label class="card"><input class="over" id="fast" type="radio"><span id="quick">Fast delivery</span></label><button>Send</button>
  </main>
  <footer><a href="/help" data-spot="9">Help</a><nav><a href="/shop" data-spot="9">Shop</a></nav></footer>
  <div id="chat" role="dialog"><button>Send</button></div>
  <dialog id="ask">Delete red.pdf? <button id="sure">Delete</button>
    <div style="height:200px;overflow:auto"><button>Choose</button><div style="height:600px"></div><button>Choose</button></div></dialog>
  <div id="sheet" role="dialog" hidden>Delete red.pdf? <button id="yes">Delete</button></div>
  <div id="old" role="dialog" aria-hidden="true" hidden>Throw red.pdf away? <button>Throw away</button></div>
  <script>
    window.heard = [];
    addEventListener("click", (event) => { const one = event.target; heard.push(one.id || (one.closest("li") || {}).id || one.tagName); if (one.closest("a")) event.preventDefault(); }, true);
    again.attachShadow({ mode: "open" }).innerHTML = "<slot></slot>";
  </script>`;
await test("a_press_by_words_goes_to_the_one_a_person_means_where_several_say_them", async () => {
  const twins = await openRows(TWINS);
  try {
    const press = pressIn(twins), wrong = [];
    const goes = async (words, more, went, why) => {
      const { answer, heard } = await press(words, more);
      if ((went ? !answer.ok : answer.code !== "not_one_named") || heard !== went) wrong.push([words, why, heard || answer.code]);
    };
    const refuses = (words, more, why) => goes(words, more, "", why);
    for (const [words, more, why] of [
      ["Return", { near: "Order 1" }, "another row's button, whose number only begins with these words"],
      ["Delete", { near: "blue.pdf" }, "the one button there is, in an item that does not say the words beside"],
      ["Subscribe", { near: "A letter a week" }, "a heading that stands closer to the words beside than its button"],
      ["Drop", {}, "links that open one dialog of this page, each for its own row"],
      ["Buy", {}, "a line break of the page's source, in a button built of a component"],
      ["Send", {}, "a button below the fold, and one in a chat that shuts nothing away"],
      ["Take out", {}, "two rows of a list the page's header keeps"],
      ["Packed", {}, "a row's button, and a choice of an open list"],
      ["Re: lease", {}, "two letters of one list, one of them with nothing under its title"],
      ["Dentist", {}, "the same, in a list of plain boxes"],
    ]) await refuses(words, more, why);
    for (const [words, more, went, why] of [
      ["Sale", {}, "sale", "the link called just so, not the cards that have it on a line"],
      ["Help", {}, "help", "one address in the page's header and its footer, apart by their counters alone"],
      ["Shop", {}, "shop", "the same in the page's own nav bar and in its footer's"],
      ["Search", {}, "go", "the button, not the field of the same label beside it"],
      ["Seoul", {}, "seoul", "a choice, not the field these words were typed in"],
      ["Busan", {}, "busan", "the same, where the choice looks like no control"],
      ["Desk lamp", {}, "lamp", "words their own link lies over"],
      ["Weekly letters", {}, "letters,mail", "words their box's own label lies over"],
      ["Cancel", { near: "Order 1" }, "one", "words beside that another row's only begin with"],
      ["Done", { near: "Buy milk" }, "milk", "words beside with no space before the button"],
      ["Like", { near: "Kim" }, "kims", "the one button of its kind, where the words stand in an item around its own"],
      ["Why not?", {}, "why,told", "what listens inside the label of a box that takes no press"],
      ["Fast delivery", {}, "quick,fast", "words below the fold their own unseen box lies over"],
      ["Tan", {}, "tan", "a choice of an open list, though a link's name holds its word"],
      ["Ways to pay", {}, "ways", "a fold's own words, though a link's name holds them"],
      ["Email", {}, "mailbox,to", "a field called just so, not the menu's link that has the word on a line"],
      ["Approved", {}, "state", "what a field shows that nobody types in"],
      ["Men", {}, "men", "plain words that stand in a button's name only as a part of its word"],
      ["Products", {}, "products", "plain words a field only hints at"],
      ["Refunded", {}, "back", "plain words among a shut list's choices"],
    ]) await goes(words, more, went, why);
    const { answer } = await press("Sale");
    assert(answer.value.control === true && answer.value.others === 2, "the cards that say it too were not told", answer);
    // An open dialog shuts the page around it away, by itself or by hiding it from a reader; of its own it is asked which.
    await twins.evaluate(() => ask.showModal());
    await refuses("Choose", {}, "two of an open dialog, one of them scrolled into sight");
    await goes("Delete", {}, "sure", "an open dialog's button");
    await twins.evaluate(() => { ask.close(); document.querySelector("main").setAttribute("aria-hidden", "true"); sheet.hidden = false; });
    await goes("Delete", {}, "yes", "the button a reader is told");
    await twins.evaluate(() => { document.querySelector("main").removeAttribute("aria-hidden"); sheet.hidden = true; old.hidden = false; });
    await refuses("Throw away", {}, "a button, and one in an open dialog the page still calls hidden");
    // Cards that keep a footer each: no footer of the page's own.
    const cards = await openRows(`<script>window.heard = []</script>${[1, 2].map((id) => `<div>Lamp ${id}<footer><a href="/cart" data-id="${id}" onclick="heard.push(1)">Add</a></footer></div>`).join("")}`);
    const { answer: added, heard: went } = await pressIn(cards)("Add");
    await cards.close();
    if (added.code !== "not_one_named" || went) wrong.push(["Add", "links in the footers of two cards", went || added.code]);
    assert(!wrong.length, "another thing than a person means", wrong);
    return "thirteen refused; twenty-two pressed";
  } finally { await twins.close(); }
});

/* A form hands out its fields as properties of its own: with a field named id, `form.id` is that field, not a word. */
await test("a_button_in_a_form_with_a_field_named_id_is_pressed_by_the_path_its_look_gives", async () => {
  const page = await browser.newPage();
  try {
    await page.setContent(`<form><input name="id" aria-label="아이디"><button type="button" onclick="window.pressed = true">로그인</button></form>`);
    const face = (await evalJson(page, lookScript())).value.faces.find((one) => one.label === "로그인");
    const pressed = await evalJson(page, script({ selector: face.selector }, CLICK_BODY));
    assert(pressed.ok && await page.evaluate(() => window.pressed === true), "the button its look numbered was not found again", { face, pressed });
    return face.selector;
  } finally { await page.close(); }
});

await test("a_press_by_number_proves_the_control_its_path_names", async () => {
  const inside = await openInside();
  try {
    for (const [path, label] of [["#main >> #go", "Open the post"], ["#list >> :host > div:nth-of-type(2) > button", "Second"], ["#bar >> #pay", "Pay now"], ["#main >> #card >> #deep", "Card words"]]) {
      const now = await evalJson(inside, remeasureScript(path));
      assert(now.ok && now.value.found && now.value.label === label, `${path} was not measured`, now);
    }
    const [now, frame, own] = [(await evalJson(inside, remeasureScript("#main >> #go"))).value,
      ...(await inside.evaluate(() => { const f = document.getElementById("main"); return [f, f.contentDocument.getElementById("go")].map((el) => { const r = el.getBoundingClientRect(); return [r.left, r.top]; }); }))];
    assert(Math.abs(now.x - frame[0] - 4 - own[0]) < 1 && Math.abs(now.y - frame[1] - 4 - own[1]) < 1, "the pin measures another place", { now, frame, own });
    assert((await evalJson(inside, remeasureScript("#shut >> #go"))).value.found === false, "a sealed frame's button was found");
    // The same words in the next page of the frame are another control: what the pin keeps of it differs.
    const kept = now.valueDigest;
    await inside.evaluate(() => new Promise((done) => { const f = document.getElementById("main"); f.onload = done; f.srcdoc = f.srcdoc + " "; }));
    const next = (await evalJson(inside, remeasureScript("#main >> #go"))).value;
    assert(next.found && next.label === now.label && kept && next.valueDigest !== kept, "the frame's next page holds the same pin", { kept, next });
    const pressed = await evalJson(inside, pressScript("#main >> #go", { epoch: next.documentEpoch, value: kept, watch: WATCH }));
    assert(pressed.code === "value_changed", "a control of the frame's earlier page was pressed", pressed);
    return next.valueDigest;
  } finally { await inside.close(); }
});

/* What a component shows is often built in its shadow root and filled from outside it: the button's own text is empty
 * and its words stand in a slot. A walk's held press reads what a person reads there, on every road that presses. */
await test("a_walk_holds_a_button_whose_words_stand_in_a_slot_or_around_a_shadow_root", async () => {
  const inside = await openInside();
  try {
    const held = [{ kind: "payment", words: ["pay now"] }];
    for (const path of ["#bar >> #pay", "#bar"]) {
      const answer = await evalJson(inside, script({ selector: path, held }, CLICK_BODY));
      assert(answer.code === "held_press" && answer.said === "Pay now", `${path} pressed a payment`, answer);
    }
    // A point inside the button's icon, which is a component of its own, presses the button.
    await inside.evaluate(() => { document.getElementById("bar").shadowRoot.getElementById("icon").insertAdjacentText("beforeend", "Pay now"); });
    const point = await inside.evaluate(() => { const r = document.getElementById("bar").shadowRoot.querySelector("x-icon").shadowRoot.getElementById("mark").getBoundingClientRect(); return { x: (r.left + r.width / 2) * devicePixelRatio, y: (r.top + r.height / 2) * devicePixelRatio }; });
    const answer = await evalJson(inside, script({ ...point, held }, rustText(DOOR, "POINT_PRESS_BODY")));
    assert(answer.code === "held_press", "a point on the button's icon pressed a payment", answer);
    assert((await inside.evaluate(() => window.pressed)).length === 0, "the page heard a held press");
    assert((await evalJson(inside, script({ selector: "#bar >> #icon", held: [{ kind: "delete", words: ["delete"] }] }, CLICK_BODY))).ok, "a button that says no such word was held");
    return "held";
  } finally { await inside.close(); }
});

await test("a_field_inside_a_shadow_root_or_a_frame_takes_its_text_and_its_file_by_its_path", async () => {
  const inside = await openInside();
  try {
    await inside.evaluate(() => { document.getElementById("list").shadowRoot.innerHTML = '<input id="q" aria-label="Search"><input id="pw" type="password">'; });
    const typed = await evalJson(inside, twin.typeScript("#list >> #q", "first words", "keys"));
    assert(typed.ok && await inside.evaluate(() => document.getElementById("list").shadowRoot.getElementById("q").value) === "first words", "the words did not go in", typed);
    const secret = await evalJson(inside, twin.typeScript("#list >> #pw", "first words", "keys"));
    assert(secret.ok && secret.value.method === "held" && secret.value.secureField === true, "a password field in a shadow root took keys", secret);
    await inside.evaluate(() => document.getElementById("main").contentDocument.body.insertAdjacentHTML("afterbegin", '<input id="file" type="file">'));
    const sent = await evalJson(inside, twin.uploadScript("#main >> #file", [{ name: "note.txt", mime: "text/plain", data: "aGk=" }]));
    assert(sent.ok && sent.value.verified === true && await inside.evaluate(() => document.getElementById("main").contentDocument.getElementById("file").files[0].name) === "note.txt", "the frame's file field did not take the file", sent);
    return typed.value.method;
  } finally { await inside.close(); }
});

/* A walk sends a Return on a page from a search field alone, so the look says which fields those are: the ones the page
 * declares, and the one-line ones whose own name or words say it. A sign-in, a message to a room named for a search, a
 * post's keywords, a research topic and a secret are none. */
await test("a_look_says_which_fields_a_person_searches_with", async () => {
  const look = await browser.newPage({ viewport: { width: 900, height: 900 } });
  try {
    await look.setContent(`<!doctype html><title>search fields</title><input id=typed type=search><input id=roled role=searchbox><input id=hinted enterkeyhint=search>
      <form role=search><input id=inside aria-label=Where></form><input id=named name=searchWord2><input id=held placeholder="검색어를 입력하세요"><label>Search the docs <input id=labelled></label>
      <form method=get><input id=mail type=email placeholder="you@example.com"></form><input id=login name=acct><textarea id=note aria-label="Message to search-team"></textarea><input id=tags name=keywords>
      <input id=topic aria-label="Research topic"><input id=short name=q><form role=search><input id=pw type=password aria-label=Password></form><input id=other>`);
    const answer = await evalJson(look, lookScript());
    assert(answer.ok, "the look was refused", answer);
    const said = answer.value.faces.filter((face) => face.field && face.field[KEYS.search] === true).map((face) => face.selector.slice(1));
    assert(JSON.stringify(said) === JSON.stringify(["typed", "roled", "hinted", "inside", "named", "held", "labelled", "short"]), "the search fields", said);
    assert(answer.value.faces.filter((face) => face.field).length === 15, "a field was not read", answer.value.faces.map((face) => face.selector));
    return `${said.length} of 15`;
  } finally { await look.close(); }
});

/* A look numbers what a person sees, wherever the page keeps it: a blog's whole body is a frame of the page's own
 * origin, a site's buttons are components whose own button stands in a shadow root. Each is numbered once, where it
 * stands on the page's screen and in the page's order, by the words it shows; what the frame's own edge cuts off, what
 * something covers and what a frame of another origin holds is not. */
const NUMBERED_INSIDE = `<!doctype html><title>numbered inside</title><style>body{margin:0;font:16px system-ui} x-save,x-find{cursor:pointer} iframe{display:block;border:0} .p{cursor:pointer}</style>
  <button id="first">First</button>
  <iframe id="body" style="width:700px;height:300px;margin-left:50px" srcdoc='<!doctype html><style>body{margin:0;font:16px system-ui} .p{cursor:pointer}</style><h1>Today</h1><a href="#post" onclick="return false">Read the post</a> <div class=p style="width:90px">Like it</div>
    <label>Search <input id=q value=tea></label><input id=pw type=password value=hidden aria-label=Password><ul><li>One row of the list</li></ul><x-more id=more>More posts</x-more>
    <button style="position:absolute;top:290px;height:60px">Cut by the edge</button><button style="position:absolute;top:1200px">Far below</button>
    <iframe style="width:200px;height:60px;border:0" srcdoc="<button>Inner of inner</button>"></iframe>
    <script>more.attachShadow({ mode: "open" }).innerHTML = "<p>Heading</p><p><button><slot></slot></button></p>";</script>'></iframe>
  <x-save id="save">Save <b>this</b></x-save>
  <x-find><input aria-label="Slotted"></x-find>
  <button id="under" style="position:absolute;left:720px;top:10px;width:80px;height:40px">Under</button><x-cover id="cover" style="position:absolute;left:720px;top:10px;width:80px;height:40px"></x-cover>
  <iframe id="shut" sandbox="allow-scripts" style="width:200px;height:50px" srcdoc="<button>Sealed</button>"></iframe>
  <button id="last">Last</button>
  <script>
    save.attachShadow({ mode: "open" }).innerHTML = "<button><span><slot></slot></span></button><div role=button style='display:inline-block'>Menu</div>";
    document.querySelector("x-find").attachShadow({ mode: "open" }).innerHTML = "<div><button>Before</button><slot></slot></div>";
    cover.attachShadow({ mode: "open" }).innerHTML = "<a href='#over' style='position:absolute;inset:0;background:#fff'>Over</a>";
  </script>`;
await test("a_look_numbers_the_controls_inside_the_pages_own_frames_and_open_shadow_roots", async () => {
  const look = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
    await look.setContent(NUMBERED_INSIDE);
    await look.waitForTimeout(250);
    const answer = await evalJson(look, lookScript());
    assert(answer.ok, "the look was refused", answer);
    const faces = answer.value.faces.filter((face) => face.hit);
    const wanted = ["button · First", "link · Read the post", " · Like it", "textbox · tea", "textbox · Password", "button · More posts", "button · Inner of inner",
      "button · Save this", "button · Menu", "button · Before", "textbox · Slotted", "link · Over", "button · Last"];
    const said = faces.map((face) => face.role + " · " + face.label.replace(/\s+/g, " "));
    assert(JSON.stringify(said) === JSON.stringify(wanted), "the numbered controls", said);
    // Each number finds its own control again, at its place on the page's screen, and presses it.
    for (const face of faces) {
      const again = await evalJson(look, remeasureScript(face.selector));
      assert(again.value.found && ["tag", "role", "label", "x", "y"].every((key) => again.value[key] === face[key]), "the pin reads another face", [face, again.value]);
      assert((face.valueDigest ?? null) === again.value.valueDigest, "the pin holds something the look did not read", [face, again.value]);
    }
    for (const face of faces) {
      const pressed = await evalJson(look, pressScript(face.selector, { epoch: answer.value.snapshot[KEYS.epoch], value: face.valueDigest ?? null, watch: WATCH }));
      assert(pressed.ok, "a numbered control was not pressed", [face, pressed]);
    }
    const [post, frame] = [faces[1], await look.evaluate(() => { const r = document.getElementById("body").getBoundingClientRect(); return { x: r.left, y: r.top }; })];
    assert(post.x >= frame.x && post.y > frame.y, "the frame's link stands off the page's screen", { post, frame });
    // A field in there is read as one on the page is, a secret never.
    const fields = faces.filter((face) => face.field).map((face) => [face.field[KEYS.label], face.field.masked, face.field[KEYS.value], face.field[KEYS.near]]);
    assert(JSON.stringify(fields) === JSON.stringify([["Search", false, "tea", "Today"], ["Password", true, "", "Today"], ["Slotted", false, "", ""]]), "the fields", fields);
    assert(!JSON.stringify(answer).includes("hidden") && faces[4].valueDigest.endsWith(" secret"), "a secret in a frame left its page", faces[4]);
    const rows = answer.value.snapshot[KEYS.rows].map((row) => row[KEYS.text]);
    assert(rows.includes("One row of the list"), "the frame's rows are not in the look", answer.value.snapshot);
    return `${faces.length} numbered`;
  } finally { await look.close(); }
});

/* What a page shows is also what its frames and its open shadow roots show: a read and a count answer all of it,
 * the page's own text first, and nothing a component keeps folded away. */
await test("a_read_and_a_count_answer_the_text_inside_frames_and_shadow_roots", async () => {
  const shown = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
    await shown.setContent(`<!doctype html><title>words inside</title><p>Outer words</p>
      <iframe id="main" style="width:300px;height:80px" srcdoc="<style>p{margin:0}</style><p>Post of <b>today</b></p><p style='display:none'>Folded post</p><x-in></x-in><script>document.querySelector('x-in').attachShadow({ mode: 'open' }).innerHTML = '<p>Deep words</p>';</script>"></iframe>
      <iframe hidden srcdoc="Unseen frame"></iframe>
      <x-card id="card">Slotted words</x-card><x-shut style="display:none"></x-shut><x-bare></x-bare>
      <script>
        card.attachShadow({ mode: "open" }).innerHTML = "<style>p { margin: 0 }</style><p>Card <b>title</b></p><div style='display:contents'><p>Contents words</p></div><slot></slot><div hidden>Folded card</div><p style='visibility:hidden'>Blank card</p>";
        document.querySelector("x-shut").attachShadow({ mode: "open" }).innerHTML = "<p>Unseen card</p>";
        document.querySelector("x-bare").attachShadow({ mode: "open" }).append("Bare words");
      </script>`);
    await shown.waitForTimeout(200);
    const said = (await evalJson(shown, twin.readScript())).value.text;
    const count = async (words) => (await evalJson(shown, twin.countScript(words))).value.count;
    const seen = ["Outer words", "Slotted words", "Post of today", "Card title", "Contents words", "Bare words", "Deep words"];
    for (const words of seen) assert(said.replace(/\s+/g, " ").split(words).length === 2 && await count(words) === 1, `"${words}" is not read once`, { said, count: await count(words) });
    for (const words of ["Unseen", "Folded", "Blank", "margin"]) assert(!said.includes(words) && await count(words) === 0, `"${words}" is not on the screen`, said);
    assert(said.startsWith("Outer words") && await count("words") === 5, "the page's own text is not first", said);
    // One element read by its selector says what stands inside it, its own words first; one with nothing inside, as before.
    const card = (await evalJson(shown, twin.readScript("#card"))).value.text;
    assert(/^Slotted words\s+Card title\s+Contents words\s*$/.test(card), "a component read by its selector", card);
    assert((await evalJson(shown, twin.readScript("p"))).value.text === "Outer words", "a plain paragraph is read as it was");
    return said.replace(/\s+/g, " ");
  } finally { await shown.close(); }
});

/* What a page shows besides its text — the fields to write in, and the buttons and links that are a picture — cost an
 * agent a look of its own each time (15 of 144 turns, 2026-12-23). A read of the whole page tells them: a field by the
 * handle `type` and `fill` take, a button by the name a press by words takes. */
await test("a_read_tells_the_fields_and_the_buttons_that_show_no_words", async () => {
  const shown = await browser.newPage({ viewport: { width: 900, height: 700 } });
  const icon = `src="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='16' height='16'/%3E"`;
  try {
    await shown.setContent(`<!doctype html><title>Album</title>
      <button aria-label="Menu"><svg width="16" height="16"></svg></button>
      <form onsubmit="return false"><input id="q" type="search" placeholder="Search..."><input id="pw" type="password" value="s3cret"><input type="submit" value="Go"></form>
      <label><input type="checkbox" id="all"> Every room</label> <input id="n" role="spinbutton" value="3">
      <ul>${["Mount Geumgang", "River Han"].map((name) => `<li><a href="#${name[0]}"><img ${icon} alt="${name}"></a><p>${name}</p><button title="Share"><img ${icon}></button></li>`).join("")}</ul>
      <a href="#more">Read more</a> <button><svg width="16" height="16"></svg></button>
      <a href="#prev" style="display:none"><img ${icon} alt="Previous"></a>
      <a href="#next"><img ${icon} alt="Next"></a> <a href="#last"><img ${icon} alt="Last page"></a>
      <x-deep></x-deep>
      <script>document.querySelector("x-deep").attachShadow({ mode: "open" }).innerHTML = "<button aria-label='Deep'><svg width=16 height=16></svg></button>";
        window.heard = []; for (const root of [document, document.querySelector("x-deep").shadowRoot]) root.addEventListener("click", (event) => { const at = event.composedPath()[0].closest("a, button, input"); if (at) heard.push(at.getAttribute("aria-label") || at.value || (at.querySelector("img") || {}).alt); event.preventDefault(); }, true);</script>`);
    const answer = await evalJson(shown, twin.asideScript());
    assert(answer.ok, "the read's second look was refused", answer);
    const { fields, wordless, fingerprint, actions } = answer.value;
    // The form it tells of is the one `fields` reads, so that a fill with its handles can be held to it.
    const asked = (await evalJson(shown, twin.fieldsScript())).value;
    assert(fingerprint && JSON.stringify([fingerprint, actions]) === JSON.stringify([asked.fingerprint, asked.actions]), "the form told of is not the one `fields` reads", { fingerprint, actions, asked });
    const kinds = fields.filter(({ handle }) => handle !== "#n").map((field) => [field.handle, field.kind]);
    assert(kinds.length === fields.length - 1 && JSON.stringify(kinds) === JSON.stringify([["#q", "search"], ["#pw", "password"], ["#all", "checkbox"]]), "the fields", fields);
    assert(!JSON.stringify(answer).includes("s3cret"), "a secret left its page", fields);
    const said = wordless.map(({ name, times }) => `${name} ${times}`);
    assert(JSON.stringify(said) === JSON.stringify(["Menu 1", "Go 1", "Mount Geumgang 1", "Share 2", "River Han 1", "Next 1", "Last page 1", "Deep 1"]), "the buttons that show no words", said);
    // Each one told is one the press by words takes by that name.
    for (const name of ["Menu", "Go", "Next", "Last page", "Deep"]) {
      const pressed = await evalJson(shown, twin.namedScript({ words: name }));
      const heard = await shown.evaluate(() => window.heard.splice(0));
      assert(pressed.ok && heard.length && heard.every((one) => one === name), `「${name}」 was told and not pressed`, { pressed, heard });
    }
    // A switch or a tab made of a box shows no words either; a plain box is a field.
    await shown.setContent(`<!doctype html><title>Settings</title><input type="checkbox" role="switch" aria-label="Dark mode">
      <input type="radio" name="day" role="tab" aria-label="Today"><input type="checkbox" aria-label="Every room">`);
    const made = (await evalJson(shown, twin.asideScript())).value.wordless.map(({ name }) => name);
    assert(JSON.stringify(made) === JSON.stringify(["Dark mode", "Today"]), "a switch and a tab made of a box", made);
    return said.join(" · ");
  } finally { await shown.close(); }
});

/* A page that draws its answer says it in the picture's own words and in no others: one number of Wolfram's cost an
 * agent five looks at pictures of the screen (2026-12-24). A read tells the words of each picture that is no control,
 * with the last words drawn before it. */
await test("a_read_tells_the_words_of_the_pictures_a_page_answers_with", async () => {
  const shown = await browser.newPage({ viewport: { width: 900, height: 700 } });
  const drawn = `width="80" height="20" src="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='80' height='20'/%3E"`;
  try {
    await shown.setContent(`<!doctype html><title>answer</title>
      <a href="/"><img ${drawn} alt="The logo"></a> <button><img ${drawn} alt="Go"></button>
      <section><h2>Result:</h2><span style="display:none">unseen words</span><div><img ${drawn} alt="235 W/(m K)"></div></section>
      <section><h2>Plot</h2><div role="img" aria-label="A rising line" style="width:80px;height:20px"></div></section>
      <img ${drawn} alt=""><img ${drawn} alt="Folded" style="display:none"><x-deep></x-deep>
      <script>document.querySelector("x-deep").attachShadow({ mode: "open" }).innerHTML = "<p>Deep</p><img width=80 height=20 alt='Deep words'>";</script>`);
    const { pictures, wordless } = (await evalJson(shown, twin.asideScript())).value;
    const told = pictures.map(({ after, words }) => `${after}|${words}`);
    assert(JSON.stringify(told) === JSON.stringify(["Result:|235 W/(m K)", "Plot|A rising line", "Deep|Deep words"]), "the words of the pictures", told);
    assert(JSON.stringify(wordless.map(({ name }) => name)) === JSON.stringify(["The logo", "Go"]), "a control's picture is told as the control", wordless);
    return told.join(" · ");
  } finally { await shown.close(); }
});

/* A title whose fold opens by a button beside it was pressed in vain, and the agent read the help twice to learn how to
 * press the button (a small-body database, 2026-12-23): a press on plain words names the few controls of the smallest
 * box around them, and none where there are many — a paragraph's links are not what its words do. */
await test("a_press_on_plain_words_names_the_control_beside_them", async () => {
  const folds = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
    await folds.setContent(`<!doctype html><title>folds</title>
      ${["Orbit", "Discovery"].map((name) => `<section><div><h4>${name}</h4><button>[show]</button></div><p>${name} folded</p></section>`).join("")}
      <p id="prose">Prose with <a href="#1">one</a> <a href="#2">two</a> <a href="#3">three</a> <a href="#4">four</a></p>
      <div><span>Alone</span></div>`);
    const beside = async (words) => { const answer = await evalJson(folds, twin.namedScript({ words })); assert(answer.ok, `「${words}」 was refused`, answer); return answer.value.beside; };
    assert(JSON.stringify(await beside("Discovery")) === '["[show]"]', "the fold's button is not named", await beside("Discovery"));
    assert(JSON.stringify(await beside("Prose with")) === "[]", "a paragraph's links were named", await beside("Prose with"));
    assert(JSON.stringify(await beside("Alone")) === "[]", "the whole page was read as what stands beside", await beside("Alone"));
    // A press on a control says nothing of the others.
    assert((await beside("one")) === undefined, "a link's press named what stands beside it");
    // What it names is pressed by the words that were pressed in vain.
    const pressed = await evalJson(folds, twin.namedScript({ words: "[show]", near: "Discovery" }));
    assert(pressed.ok && pressed.value.control, "the button named was not pressed", pressed);
    return "the fold's own button";
  } finally { await folds.close(); }
});

/* A library of 2008 that shops still load teaches every list to write itself, as words (Prototype.js 1.6): the marks and
 * the form of such a page came back as words, and nothing on it could be pressed or filled (a bookshop's first page,
 * 2026-12-23). */
await test("a_page_whose_library_writes_lists_as_words_is_read_and_pressed_as_any", async () => {
  const shop = await browser.newPage({ viewport: { width: 900, height: 700 } });
  try {
    await shop.setContent(`<!doctype html><title>Shop</title><form onsubmit="return false"><input id="q" type="search"><button id="go">Find</button></form>
      <p>One book</p><p>Two books</p>
      <script>Array.prototype.toJSON = function () { return "[" + this.map((one) => JSON.stringify(one)).join(", ") + "]"; };
        Array.prototype.reduce = function () { return this.length > 1 ? this : this[0]; };
        window.pressed = 0; document.getElementById("go").addEventListener("click", () => { window.pressed += 1; });</script>`);
    const marks = await evalJson(shop, twin.marksScript());
    assert(marks.ok && Array.isArray(marks.value.faces) && marks.value.faces.length === 2, "the marks came as words", marks);
    const form = await evalJson(shop, twin.fieldsScript());
    assert(form.ok && Array.isArray(form.value.fields) && form.value.fields[0].handle === "#q", "the form came as words", form);
    const count = await evalJson(shop, twin.countScript("book"));
    assert(count.ok && count.value.count === 2, "the words were not counted", count);
    const press = await evalJson(shop, twin.namedScript({ words: "Find" }));
    assert(press.ok && await shop.evaluate(() => window.pressed) === 1, "the press did not go", press);
    assert(await shop.evaluate(() => typeof Array.prototype.toJSON) === "function", "the page lost what its library taught it");
    return `${marks.value.faces.length} marks, ${form.value.fields.length} field`;
  } finally { await shop.close(); }
});

/* A page whose content stands in a box or a frame of its own has nowhere to scroll itself, and a page's scroll moved
 * nothing on it: a scroll moves what a wheel over the middle of the screen would. A page that can scroll does. */
await test("a_scroll_moves_the_box_or_the_frame_a_wheel_would_when_the_page_has_nowhere_to_go", async () => {
  const boxed = await browser.newPage({ viewport: { width: 800, height: 600 } });
  const tall = "<div style='height:3000px'>Tall</div>";
  const scroll = async (asked) => (await evalJson(boxed, twin.scrollScript(asked))).value;
  const page = Math.floor(600 * twin.SCROLL_PAGE_PERCENT / 100);
  try {
    const said = [];
    for (const [name, body, stands] of [
      ["box", `<div id=box style="height:600px;overflow-y:auto">${tall}</div>`, () => document.getElementById("box").scrollTop],
      ["shadow box", `<x-app></x-app><script>document.querySelector("x-app").attachShadow({ mode: "open" }).innerHTML = "<main style='height:600px;overflow:auto'>${tall}</main>";</script>`, () => document.querySelector("x-app").shadowRoot.querySelector("main").scrollTop],
      ["frame", `<iframe id=main style="display:block;width:100%;height:600px;border:0" srcdoc="<!doctype html><body style='margin:0'>${tall}"></iframe>`, () => document.getElementById("main").contentWindow.scrollY],
      ["page", `<div id=box style="height:400px;overflow-y:auto">${tall}</div>${tall}`, () => window.scrollY],
    ]) {
      await boxed.setContent(`<!doctype html><style>body{margin:0}</style>${body}`);
      await boxed.waitForTimeout(100);
      const steps = [];
      for (const [asked, y] of [[{ kind: "page", direction: "down" }, page], [{ kind: "by", dx: 0, dy: 40 }, page + 40], [{ kind: "page", direction: "up" }, 40], [{ kind: "bottom" }, null], [{ kind: "top" }, 0]]) {
        const answer = await scroll(asked);
        assert(answer.y === await boxed.evaluate(stands) && (y === null ? answer.y > 2000 : answer.y === y), `${name}: ${asked.kind}`, { answer, y });
        steps.push(answer.y);
      }
      said.push(`${name} ${steps.join("/")}`);
    }
    // A box a wheel would not move, or one the middle of the screen is not over, stays.
    await boxed.setContent(`<!doctype html><style>body{margin:0}</style><div style="height:300px;overflow:hidden">${tall}</div><div id=side style="position:absolute;left:0;top:0;width:100px;height:600px;overflow:auto">${tall}</div>`);
    const still = await scroll({ kind: "page", direction: "down" });
    assert(still.y === 0 && await boxed.evaluate(() => [...document.querySelectorAll("div")].every((one) => one.scrollTop === 0)), "a box no wheel would move was scrolled", still);
    return said.join(", ");
  } finally { await boxed.close(); }
});

/* A page may ask for smooth scrolling (GitHub, MDN and gov.kr do). A script's scroll then only begins: the scroll
 * answered where the page stood before it, a control off the screen was refused as covered, and the next look
 * numbered a page on the move. Every scroll of the door lands before it answers. */
await test("a_page_that_scrolls_smoothly_is_where_the_door_scrolled_it_at_once", async () => {
  const smooth = await browser.newPage({ viewport: { width: 800, height: 600 } });
  try {
    await smooth.setContent(`<style>html { scroll-behavior: smooth }</style><p id="top">Top</p><div style="height: 4000px"></div>
      <button id="go" onclick="this.textContent = 'Went'">Go</button><input id="who"><input id="file" type="file"><div style="height: 4000px"></div>`);
    const stands = () => smooth.evaluate(() => Math.round(window.scrollY));
    const home = () => smooth.evaluate(() => window.scrollTo({ top: 0, behavior: "instant" }));
    for (const [asked, lands] of [[{ kind: "page", direction: "down" }, Math.floor(600 * twin.SCROLL_PAGE_PERCENT / 100)], [{ kind: "by", dx: 0, dy: 300 }, 300], [{ kind: "top" }, 0], [{ kind: "selector", selector: "#go" }, null], [{ kind: "bottom" }, null]]) {
      await home();
      if (asked.kind === "top") await smooth.evaluate(() => window.scrollTo({ top: 900, behavior: "instant" }));
      const answer = await evalJson(smooth, twin.scrollScript(asked));
      assert(answer.ok && answer.value.y === await stands() && (lands === null ? answer.value.y > 3000 : answer.value.y === lands), "the scroll answered before it landed", { asked, answer });
    }
    await home();
    const pressed = await evalJson(smooth, pressScript("#go", null));
    assert(pressed.ok && await smooth.evaluate(() => document.getElementById("go").textContent) === "Went", "a control off the screen was not pressed", pressed);
    await home();
    const typed = await evalJson(smooth, twin.typeScript("#who", "Kim", "setter"));
    assert(typed.ok && await stands() > 3000 && await smooth.evaluate(() => document.getElementById("who").value) === "Kim", "a field off the screen was not typed into", typed);
    await home();
    const sent = await evalJson(smooth, twin.uploadScript("#file", [{ name: "note.txt", mime: "text/plain", data: "aGk=" }]));
    assert(sent.ok && sent.value.verified === true, "a file field off the screen took no file", sent);
    return "scroll, press, type, upload";
  } finally { await smooth.close(); }
});

/* A canvas grid (t-70755): the scene a person showed — a web spreadsheet written through Computer Use. Its
 * cells are pixels on a canvas, and its name box and formula bar commit on Enter alone, as the real ones do;
 * the page says what it holds in its title (`grid B3=42`). The fixture is the one the window's own walk was
 * measured on. The typing alone writes no cell; a key press after each entry writes every one; a point of the
 * pane's picture — device pixels, the page scrolled — selects a cell, and keys write it. A key press reaches
 * the page as a keyboard's does, keydown → keypress → keyup, its modifiers down before it and up after, and
 * a key that writes is held at a password field. The bodies and the key tables are read from the Rust. */
const GRID = await readFile(resolve(UI, "../crates/zerocode-shell/tests/fixtures/canvas-grid.html"), "utf8");
const GRID_CELLS = [["B3", "42"], ["C5", "hi"], ["H20", "end"]];
const rustBody = (name) => {
  const body = rustText(DOOR, name);
  if (!body) throw new Error(`${name} is not in the Rust the pane runs`);
  return body;
};
/* `PAGE_KEYS` and `PAGE_MODIFIERS` (agent_browser.rs): `("name", "key", "code", keyCode)` rows. */
const rustRows = (name) => {
  const held = CORE.match(new RegExp(`const ${name}: [^=]*=\\s*&?\\[([\\s\\S]*?)\\];\\n`));
  if (!held) throw new Error(`${name} is not in the Rust the pane runs`);
  return [...held[1].matchAll(/\(\s*"((?:[^"\\]|\\.)*)",\s*"((?:[^"\\]|\\.)*)",\s*"((?:[^"\\]|\\.)*)",\s*(\d+),?\s*\)/g)]
    .map((row) => [JSON.parse(`"${row[1]}"`), JSON.parse(`"${row[2]}"`), JSON.parse(`"${row[3]}"`), Number(row[4])]);
};
/* `page_press` (agent_browser.rs) for the chords these checks press on this machine's road (macOS: Cmd is the
 * primary modifier, and Shift and Option write a character): a letter or a digit by its glyph, a named key by the
 * table, the text a keypress carries for a key that writes a character, and for Enter with nothing but Shift. */
const pagePress = (spec) => {
  const parts = spec.split("+");
  const name = parts.pop();
  const flagOf = { shift: "shiftKey", ctrl: "ctrlKey", alt: "altKey", cmd: "metaKey", cmdorctrl: "metaKey" };
  const modifiers = rustRows("PAGE_MODIFIERS");
  const held = parts.map((part) => {
    const row = modifiers.find(([flag]) => flag === flagOf[part]);
    return { flag: row[0], key: row[1], code: row[2], keyCode: row[3] };
  });
  const shift = parts.includes("shift");
  let key;
  if (/^[a-z]$/.test(name)) key = { key: shift ? name.toUpperCase() : name, code: `Key${name.toUpperCase()}`, keyCode: name.toUpperCase().charCodeAt(0) };
  else if (/^[0-9]$/.test(name)) key = { key: name, code: `Digit${name}`, keyCode: name.charCodeAt(0) };
  else {
    const row = rustRows("PAGE_KEYS").find(([one]) => one === name);
    key = { key: row[1], code: row[2], keyCode: row[3] };
  }
  const onlyShift = parts.every((part) => part === "shift");
  const character = parts.every((part) => part === "shift" || part === "alt") && (name === "space" || [...name].length === 1);
  const text = character ? key.key.charCodeAt(0) : onlyShift && key.key === "Enter" ? key.keyCode : 0;
  return { held, key, text, writes: character ? "character" : "nothing" };
};
const keyScript = (spec, selector = null) => {
  const { writes, ...press } = pagePress(spec);
  return keyRequest({ selector, writes, press });
};
/* As `automate_press` asks: with the words a search field is known by. */
const keyRequest = (request) => script({ ...request, search: MARKS_REQUEST.field.search }, `${MARK_HELPERS}\n${rustBody("KEY_PRESS_BODY")}`);
const pointScript = (x, y) => script({ x, y }, rustBody("POINT_PRESS_BODY"));
const typeInto = (selector, text) => script({ selector, text, road: "keys" }, TYPE_BODY);
const timed = async (target, source) => {
  const started = performance.now();
  const answer = await evalJson(target, source);
  return { answer, ms: performance.now() - started };
};
const median = (values) => [...values].sort((a, b) => a - b)[Math.floor(values.length / 2)];
const gridPage = async (options = {}) => {
  const grid = await browser.newPage({ viewport: { width: 900, height: 600 }, ...options });
  await grid.setContent(GRID);
  return grid;
};
const written = (title) => GRID_CELLS.filter(([cell, value]) => title.split(" ").includes(`${cell}=${value}`)).length;

await test("a_field_that_drops_what_it_shows_at_the_first_key_keeps_the_words_typed_and_enter_sends_them", async () => {
  // A bookshop's search box (2026-12-25): an advertisement stands in it until the first key, and an empty one says so in a box.
  const page = await browser.newPage();
  try {
    await page.setContent(`<form onsubmit="document.title = 'sent ' + this.q.value; return false;">
      <input id="q" name="q" value="오늘의 책"
        onkeydown="keys.push(event.keyCode); if (!this.dropped) { this.dropped = true; this.value = ''; }">
      <input type="submit" value="검색"></form><script>const keys = [];</script>`);
    const typed = await evalJson(page, typeInto("#q", "러스트"));
    const after = await page.evaluate(() => [document.getElementById("q").value, keys.join()]);
    assert(typed.ok && after[0] === "러스트", "the words are in the field", { typed, after });
    assert(after[1] === "229", "one key goes down", after);
    await evalJson(page, keyScript("enter"));
    const title = await page.title();
    assert(title === "sent 러스트", "the Enter dropped the words", title);
    return title;
  } finally { await page.close(); }
});

await test("a_canvas_grid_takes_no_cell_from_the_typing_alone_the_name_box_and_formula_bar_wait_for_enter", async () => {
  const grid = await gridPage();
  try {
    const ms = [];
    for (const [cell, value] of GRID_CELLS) {
      const named = await timed(grid, typeInto("#name-box", cell));
      const typed = await timed(grid, typeInto("#formula-bar", value));
      assert(named.answer.ok && typed.answer.ok, "the typing itself went in", { named, typed });
      ms.push(named.ms + typed.ms);
    }
    const title = await grid.title();
    assert(written(title) === 0, "a cell was written without Enter", title);
    return `0/${GRID_CELLS.length} cells (title "${title}"), ${median(ms).toFixed(1)} ms a cell (two typings)`;
  } finally { await grid.close(); }
});

await test("a_canvas_grid_takes_every_cell_through_its_name_box_enter_its_formula_bar_and_enter", async () => {
  const grid = await gridPage();
  try {
    const ms = [];
    for (const [cell, value] of GRID_CELLS) {
      let took = 0;
      for (const source of [typeInto("#name-box", cell), keyScript("enter"), typeInto("#formula-bar", value), keyScript("enter")]) {
        const step = await timed(grid, source);
        assert(step.answer.ok, "a step of the entry was refused", step.answer);
        took += step.ms;
      }
      ms.push(took);
    }
    const title = await grid.title();
    assert(written(title) === GRID_CELLS.length, "not every cell was written", title);
    const answer = await evalJson(grid, keyScript("enter"));
    assert(answer.value.method === "synthetic-keys" && answer.value.secureField === false, "a press says its road", answer);
    return `${written(title)}/${GRID_CELLS.length} cells (title "${title}"), ${median(ms).toFixed(1)} ms a cell (two typings, two presses)`;
  } finally { await grid.close(); }
});

await test("a_point_of_the_panes_picture_selects_the_cell_under_it_at_device_ratio_two_on_a_scrolled_page_and_keys_write_it", async () => {
  // A short viewport scrolled down: the picture shows the grid's lower rows, at two device pixels a CSS pixel.
  const grid = await gridPage({ viewport: { width: 900, height: 320 }, deviceScaleFactor: 2 });
  try {
    await grid.evaluate(() => window.scrollTo(0, 200));
    const facts = await grid.evaluate(() => {
      const box = document.getElementById("grid").getBoundingClientRect();
      return { left: box.left, top: box.top, ratio: window.devicePixelRatio, scrolled: window.scrollY };
    });
    assert(facts.ratio === 2 && facts.scrolled === 200, "the page is not at ratio 2, scrolled", facts);
    // The fixture's own grid: a 40 px head and 90 px columns across, a 24 px head and 24 px rows down.
    const centre = (column, row) => [
      Math.round((facts.left + 40 + 90 * column + 45) * facts.ratio),
      Math.round((facts.top + 24 + 24 * row + 12) * facts.ratio),
    ];
    const ms = [];
    for (const [cell, value, column, row] of [["B12", "42", 1, 11], ["D15", "7", 3, 14]]) {
      const [x, y] = centre(column, row);
      const point = await timed(grid, pointScript(x, y));
      assert(point.answer.ok && point.answer.value.method === "dom-point", "the point press was refused", point.answer);
      const at = await grid.evaluate(() => document.getElementById("name-box").value);
      assert(at === cell, "the press selected another cell", { cell, at, x, y });
      let took = point.ms;
      for (const key of [...value, "enter"]) {
        const step = await timed(grid, keyScript(key));
        assert(step.answer.ok, "a key was refused", step.answer);
        took += step.ms;
      }
      ms.push(took);
    }
    const title = await grid.title();
    assert(title.includes("B12=42") && title.includes("D15=7"), "the keys after a point press wrote no cell", title);
    const outside = await evalJson(grid, pointScript(900 * 2 + 10, 10));
    assert(!outside.ok && outside.code === "point_outside", "a point off the picture is refused before any event", outside);
    return `2/2 cells (title "${title}"), ${median(ms).toFixed(1)} ms a cell (a point press, the keys, Enter)`;
  } finally { await grid.close(); }
});

await test("a_key_press_reaches_the_page_as_a_keyboard_does_keydown_keypress_keyup_and_its_modifiers_around_it", async () => {
  const keys = await browser.newPage();
  try {
    await keys.setContent(`<input id="one"><input id="two"><script>
      window.heard = [];
      for (const type of ["keydown", "keypress", "keyup"]) document.addEventListener(type, (event) => window.heard.push(
        [type, event.key, event.code, event.keyCode, event.charCode, event.shiftKey, event.metaKey, event.target.id].join(" ")), true);
    </script>`);
    await keys.focus("#one");
    const heard = async (source) => {
      await keys.evaluate(() => { window.heard = []; });
      const answer = await evalJson(keys, source);
      assert(answer.ok, "the press was refused", answer);
      return keys.evaluate(() => window.heard);
    };
    const enter = await heard(keyScript("enter"));
    assert(JSON.stringify(enter) === JSON.stringify(["keydown Enter Enter 13 0 false false one", "keypress Enter Enter 13 13 false false one", "keyup Enter Enter 13 0 false false one"]), "Enter", enter);
    const tab = await heard(keyScript("shift+tab", "#two"));
    assert(JSON.stringify(tab) === JSON.stringify(["keydown Shift ShiftLeft 16 0 true false two", "keydown Tab Tab 9 0 true false two", "keyup Tab Tab 9 0 true false two", "keyup Shift ShiftLeft 16 0 false false two"]), "Shift+Tab, at the selector's element, which took the focus", tab);
    assert(await keys.evaluate(() => document.activeElement.id) === "two", "the selector's element did not take the focus");
    const letter = await heard(keyScript("shift+a"));
    assert(letter.length === 5 && letter[2] === "keypress A KeyA 65 65 true false two", "Shift+A writes a capital", letter);
    const chord = await heard(keyScript("cmdorctrl+a"));
    assert(chord.length === 4 && chord.every((line) => !line.startsWith("keypress")), "a chord with the primary modifier writes nothing", chord);
    return `${enter.length + tab.length + letter.length + chord.length} events in order`;
  } finally { await keys.close(); }
});

/* The oracle is the browser itself: the same page is given the door's Enter and
 * a real one, field by field, and must send the same forms by the same buttons. */
await test("enter_in_a_field_sends_the_form_a_persons_enter_sends_and_a_walks_is_held_at_a_button_that_pays", async () => {
  const forms = await browser.newPage();
  try {
    await forms.setContent(`
      <form id="search"><input id="q" type="search"><button type="button">Clear</button><button id="go">Go</button><button id="other">Other</button></form>
      <form id="picture"><input id="word"><input id="lens" type="image" alt="Find"></form>
      <form id="alone"><input id="only"></form>
      <form id="pair"><input id="left"><input id="right" type="email"></form>
      <form id="shut"><input id="closed"><button id="off" disabled>Send</button></form>
      <form id="own"><input id="mine"><button>Go</button></form>
      <form id="long"><textarea id="area"></textarea><button>Go</button></form>
      <form id="away"></form><input id="far" form="away"><button id="farther" form="away">Go</button>
      <input id="loose">
      <form id="till"><input id="card"><button id="pay">결제하기</button></form>
      <form id="seek"><input id="asked" placeholder="Search"><button id="find" aria-label="Submit search"></button></form>
      <form id="mail"><input id="people" placeholder="Search people"><button id="post">Send</button></form>
      <form id="paid"><input id="wanted" placeholder="Search"><button id="buy">Search and 결제</button></form>
      <script>
        window.sent = []; window.keys = 0;
        document.addEventListener("keydown", (event) => { window.keys += 1; if (event.target.id === "mine") event.preventDefault(); }, true);
        document.addEventListener("submit", (event) => { event.preventDefault(); window.sent.push(event.target.id + " by " + (event.submitter ? event.submitter.id : "itself")); }, true);
      </script>`);
    const sentBy = async (id, how) => {
      await forms.evaluate(() => { window.sent = []; window.keys = 0; });
      await forms.focus("#" + id);
      const answer = await how();
      return { answer, sent: await forms.evaluate(() => window.sent.join(", ")), keys: await forms.evaluate(() => window.keys) };
    };
    const said = [];
    for (const id of ["q", "word", "only", "left", "closed", "mine", "area", "far", "loose", "card"]) {
      const person = await sentBy(id, () => forms.keyboard.press("Enter"));
      const door = await sentBy(id, () => evalJson(forms, keyScript("enter")));
      assert(door.answer.ok && door.sent === person.sent, "Enter sent another form than a person's does", { id, door, person });
      said.push(id + ":" + (door.sent || "nothing"));
    }
    const chord = await sentBy("q", () => evalJson(forms, keyScript("cmdorctrl+enter")));
    assert(chord.answer.ok && chord.sent === "", "a chord sent the form", chord);

    // On a walk nobody is watching: held before the page hears a key, as a press on that button is.
    const { writes, ...press } = pagePress("enter");
    const walk = (selector) => keyRequest({ selector, writes, press, held: [{ kind: "payment", words: ["결제"] }, { kind: "commit", words: ["submit", "send"] }] });
    const held = await sentBy("card", () => evalJson(forms, walk(null)));
    assert(!held.answer.ok && held.answer.code === "held_press" && held.answer.kind === "payment" && held.keys === 0 && held.sent === "",
      "an Enter paid on a walk nobody is watching", held);
    const free = await sentBy("only", () => evalJson(forms, walk("#q")));
    assert(free.answer.ok && free.sent === "search by go", "a walk's Enter that pays nothing was held", free);
    // Asking a site to look is no sending, whatever its button is called; a message to a person looked up is.
    const asked = await sentBy("asked", () => evalJson(forms, walk(null)));
    assert(asked.answer.ok && asked.sent === "seek by find", "a search was held for its button's 「Submit search」", asked);
    for (const [id, kind] of [["people", "commit"], ["wanted", "payment"]]) {
      const kept = await sentBy(id, () => evalJson(forms, walk(null)));
      assert(!kept.answer.ok && kept.answer.kind === kind && kept.sent === "", "a search field's Enter sent more than a search", { id, kept });
    }
    return said.join(" · ");
  } finally { await forms.close(); }
});

/* An agent's own press carries the words the settings ask about, and, once the person has allowed it, what the
 * control they were asked about said (`confirm::hold_press`): it is held until then, and goes once, to that control. */
const guarded = await readFile(resolve(UI, "../crates/zerocode-core/src/guarded.rs"), "utf8");
const ASKED_WORDS = [["payment", "PAYMENT_WORDS"], ["transfer", "TRANSFER_WORDS"], ["delete", "DELETE_WORDS"]].map(([kind, name]) => ({ kind, words: rustList(guarded, name) }));
const OWN_HOSTS = rustList(await readFile(resolve(UI, "../crates/zerocode-core/src/localhost_label.rs"), "utf8"), "LOOPBACK_HOSTS");
const asksOf = (allowed = null) => ({ held: ASKED_WORDS, asks: { allowed, own: OWN_HOSTS } });
// A recipe's money step, whatever its control says and wherever its page is.
const everyOf = (allowed = null) => ({ held: ASKED_WORDS, asks: { allowed, every: true } });
const TILL = `<!doctype html><title>till</title>
  <button id="pay"><span id="words">지금 결제하기</span></button>
  <div id="drop" role="button" tabindex="0">모두 삭제</div>
  <div id="plain" tabindex="0">바로 결제</div>
  <input id="amount" aria-label="결제 금액">
  <form id="card"><input id="number"><button id="send">결제</button></form>
  <script>
    window.went = [];
    for (const kind of ["click", "keydown"]) document.addEventListener(kind, (event) => window.went.push(event.target.closest("button, div, input").id + " " + kind));
    document.addEventListener("submit", (event) => event.preventDefault());
  </script>`;
const openTill = async (url = "https://shop.example/", body = TILL) => {
  const till = await browser.newPage();
  await till.route("**/*", (route) => route.fulfill({ contentType: "text/html; charset=utf-8", body }));
  await till.goto(url);
  return till;
};
const wentOn = (till) => till.evaluate(() => window.went.splice(0).join());

await test("an_agents_press_that_pays_or_deletes_waits_for_the_person_on_every_road_and_goes_once", async () => {
  const till = await openTill();
  try {
    const at = await till.evaluate(() => { const r = document.getElementById("words").getBoundingClientRect(); return { x: (r.left + r.width / 2) * devicePixelRatio, y: (r.top + r.height / 2) * devicePixelRatio }; });
    const key = (spec, selector) => (allowed) => { const { writes, ...press } = pagePress(spec); return keyRequest({ selector, writes, press, ...asksOf(allowed) }); };
    const roads = {
      "a selector": [(allowed) => script({ selector: "#words", ...asksOf(allowed) }, CLICK_BODY), "payment", "지금 결제하기", "pay click"],
      "its words": [(allowed) => twin.namedScript({ words: "지금 결제하기" }, ASKED_WORDS, asksOf(allowed).asks), "payment", "지금 결제하기", "pay click"],
      "a point": [(allowed) => script({ ...at, ...asksOf(allowed) }, rustBody("POINT_PRESS_BODY")), "payment", "지금 결제하기", "pay click"],
      "Enter in a form": [key("enter", "#number"), "payment", "결제", "number keydown,send click"],
      "Enter on it": [key("enter", "#drop"), "delete", "모두 삭제", "drop keydown"],
      "Space on it": [key("space", "#drop"), "delete", "모두 삭제", "drop keydown"],
      "Shift and Enter on it": [key("shift+enter", "#drop"), "delete", "모두 삭제", "drop keydown,drop keydown"],
      "Enter on a plain box": [key("enter", "#plain"), "payment", "바로 결제", "plain keydown"],
    };
    for (const [road, [press, kind, said, heard]] of Object.entries(roads)) {
      const held = await evalJson(till, press(null));
      assert(held.code === "held_press" && held.kind === kind && held.said === said && held.site === "shop.example" && await wentOn(till) === "", `${road}: pressed before the person was asked`, held);
      const allowed = await evalJson(till, press(said));
      const went = await wentOn(till);
      assert(allowed.ok && went === heard, `${road}: a yes did not press it`, { allowed, went });
      const again = await evalJson(till, press(said));
      assert(again.code === "held_changed" && await wentOn(till) === "", `${road}: one yes pressed twice`, again);
    }
    // A field is written in, whatever it is called.
    const field = await evalJson(till, key("enter", "#amount")(null));
    assert(field.ok && await wentOn(till) === "amount keydown", "an Enter in a field was held for the field's name", field);
    // On a walk nobody is asked: a control with the focus is held at these keys as at a press on it.
    const { writes, ...enter } = pagePress("enter");
    const walk = await evalJson(till, keyRequest({ selector: "#drop", writes, press: enter, held: ASKED_WORDS }));
    assert(walk.code === "held_press" && await wentOn(till) === "", "a walk deleted with a key", walk);
    return Object.keys(roads).join(", ");
  } finally { await till.close(); }
});

await test("a_yes_presses_nothing_once_the_control_the_person_was_asked_about_has_changed", async () => {
  const changed = async (asks) => {
    const till = await openTill();
    try {
      const press = (allowed, selector = "#pay") => evalJson(till, script({ selector, ...asks(allowed) }, CLICK_BODY));
      const says = (words) => till.evaluate((words) => { document.getElementById("words").textContent = words; }, words);
      const changes = {
        "says more": () => says("전부 결제하기"),
        "says something else": () => says("취소"),
        "another in its place": () => till.evaluate(() => { document.getElementById("pay").outerHTML = document.getElementById("pay").outerHTML; }),
        "a new page": () => till.reload(),
        // A second question about it holds the new words: the yes was to the first.
        "says more, and is asked about again": async () => { await says("전부 결제하기"); assert((await press(null)).said === "전부 결제하기", "the second was not held"); },
      };
      for (const [what, change] of Object.entries(changes)) {
        await till.reload();
        assert((await press(null)).code === "held_press", "it was not held", what);
        await change();
        const now = await press("지금 결제하기");
        assert(now.code === "held_changed" && await wentOn(till) === "", `${what}: pressed all the same`, now);
      }
      // The clock of an offer goes on while the person reads: a yes that never came in time for it would be no yes.
      await says("결제하기 04:59");
      await press(null);
      await says("결제하기 04:51");
      const later = await press("결제하기 04:59");
      assert(later.ok && await wentOn(till) === "pay click", "a clock in its words made a yes useless", later);
      await till.reload();
      await press(null);
      const other = await press("지금 결제하기", "#drop");
      assert(other.code === "held_changed" && await wentOn(till) === "", "a yes to one control pressed another", other);
      return Object.keys(changes).join(", ");
    } finally { await till.close(); }
  };
  return `an agent's press and a money step: ${await changed(asksOf)}; ${await changed(everyOf)}`;
});

/* A recipe's money step is read for the person's card with nothing pressed (`confirm::read_at_the_gate`): whatever its
 * control says, on this machine's own pages too, and a key that no button takes. Their yes presses it once. */
await test("a_money_step_is_read_unpressed_whatever_it_says_and_goes_once_on_a_yes", async () => {
  const till = await openTill("http://localhost:4321/", `<!doctype html><title>till</title>
    <button id="next"><b id="words">다음</b></button>
    <button id="icon" aria-label="보내기"><svg width="9" height="9"></svg></button>
    <input id="value" type="button" value="확인">
    <a id="link" href="#paid">계속</a>
    <button id="bare" style="width: 20px; height: 20px"></button>
    <input id="amount">
    <script>
      window.went = [];
      for (const kind of ["pointerdown", "mousedown", "keydown", "click"]) document.addEventListener(kind, (event) => window.went.push(event.target.closest("button, input, a").id + " " + kind));
    </script>`);
  try {
    const at = await till.evaluate(() => { const r = document.getElementById("words").getBoundingClientRect(); return { x: (r.left + r.width / 2) * devicePixelRatio, y: (r.top + r.height / 2) * devicePixelRatio }; });
    const click = (selector) => (allowed) => script({ selector, ...everyOf(allowed) }, CLICK_BODY);
    const { writes, ...enter } = pagePress("enter");
    const roads = {
      "a selector": [click("#words"), "다음", "next click"],
      "its words": [(allowed) => twin.namedScript({ words: "다음" }, ASKED_WORDS, everyOf(allowed).asks), "다음", "next click"],
      "a point": [(allowed) => script({ ...at, ...everyOf(allowed) }, rustBody("POINT_PRESS_BODY")), "다음", "next click"],
      "an icon": [click("#icon"), "보내기", "icon click"],
      "a button's value": [click("#value"), "확인", "value click"],
      "a link": [click("#link"), "계속", "link click"],
      "no words": [click("#bare"), "", "bare click"],
      "a key": [(allowed) => keyRequest({ selector: "#amount", writes, press: enter, ...everyOf(allowed) }), "", "amount keydown"],
    };
    for (const [road, [press, said, heard]] of Object.entries(roads)) {
      const held = await evalJson(till, press(null));
      assert(held.code === "held_press" && held.said === said && held.site === "localhost" && await wentOn(till) === "", `${road}: pressed before the person was asked`, held);
      const allowed = await evalJson(till, press(said));
      const went = await wentOn(till);
      assert(allowed.ok && went.split(",").at(-1) === heard, `${road}: a yes did not press it`, { allowed, went });
      const again = await evalJson(till, press(said));
      assert(again.code === "held_changed" && await wentOn(till) === "", `${road}: one yes pressed twice`, again);
    }
    return Object.keys(roads).join(", ");
  } finally { await till.close(); }
});

await test("a_person_is_asked_only_about_a_press_that_can_be_made_and_the_page_stays_as_it_stood", async () => {
  const till = await openTill(undefined, `<!doctype html><title>till</title>
    <button id="off" disabled>결제하기</button>
    <button id="hidden" style="visibility: hidden">결제하기</button>
    <div style="position: relative"><button id="under">결제하기</button><div style="position: absolute; inset: 0; background: #fff">쿠키</div></div>
    <form><input id="number"><button disabled>결제</button></form>
    <div style="height: 4000px"></div>
    <div id="box" style="height: 100px; overflow: auto"><div style="height: 900px"></div><button id="far">결제하기</button></div>
    <div style="height: 4000px"></div>`);
  try {
    const said = [];
    for (const [selector, code] of [["#off", "element_disabled"], ["#hidden", "element_not_visible"], ["#under", "element_obscured"], ["#far", "held_press"]]) {
      const answer = await evalJson(till, script({ selector, ...asksOf() }, CLICK_BODY));
      assert(answer.code === code, `${selector}: the person was asked about it, or was not`, answer);
      said.push(`${selector} ${answer.code}`);
    }
    const stands = await till.evaluate(() => [scrollY, document.getElementById("box").scrollTop].join());
    assert(stands === "0,0", "the question moved the page", stands);
    const { writes, ...enter } = pagePress("enter");
    const sent = await evalJson(till, keyRequest({ selector: "#number", writes, press: enter, ...asksOf() }));
    assert(sent.ok, "asked about a button that sends nothing", sent);
    return said.join(", ");
  } finally { await till.close(); }
});

await test("a_page_of_this_machine_is_pressed_unasked_but_not_on_a_walk_nor_one_that_is_only_called_like_it", async () => {
  const said = [];
  for (const [url, held] of [["http://localhost:4321/", false], ["http://127.0.0.1:4321/", false], ["http://[::1]:4321/", false], ["http://shop.localhost:4321/", false],
    ["https://localhost.shop.example/", true], ["https://notlocalhost/", true]]) {
    const till = await openTill(url);
    try {
      const answer = await evalJson(till, script({ selector: "#pay", ...asksOf() }, CLICK_BODY));
      assert(held ? answer.code === "held_press" : answer.ok && await wentOn(till) === "pay click", `${url}: held ${!held}`, answer);
      const walk = await evalJson(till, script({ selector: "#pay", held: ASKED_WORDS }, CLICK_BODY));
      assert(walk.code === "held_press" && await wentOn(till) === "", `${url}: a walk paid`, walk);
      said.push(`${new URL(url).hostname}: ${held ? "asked" : "not asked"}`);
    } finally { await till.close(); }
  }
  // A page without an address of its own puts no word of its own in the address's place.
  const blank = await browser.newPage();
  try {
    await blank.setContent("<button>bank.example · 결제하기</button>");
    const answer = await evalJson(blank, script({ selector: "button", ...asksOf() }, CLICK_BODY));
    assert(answer.code === "held_press" && answer.site === "about:", "a page without an address gave none", answer);
  } finally { await blank.close(); }
  return said.join(", ");
});

/* A switch that pays, moves money or deletes once it is on is left as it was by a fill, which says so; the rest of the
 * bundle is written, and so is what a press would not be asked about. A press by its name, as the fill advises, is
 * asked about, though the page draws the switch by its label. */
const SWITCHES = `
  <label>이름 <input id="name"></label>
  <button id="auto" type="button" role="switch" aria-checked="false" onclick="this.setAttribute('aria-checked', this.getAttribute('aria-checked') !== 'true')">자동 결제</button>
  <label class="switch"><input id="monthly" type="checkbox" style="opacity: 0; width: 0; height: 0"> 정기 구독</label>
  <label class="switch"><input id="kept" type="checkbox" checked> 자동 충전</label>
  <label class="switch"><input id="night" type="checkbox"> 야간 모드</label>
  <label><input id="agree" type="checkbox"> 결제 진행에 동의합니다</label>`;

await test("a_fill_leaves_a_switch_that_pays_alone_and_writes_the_rest", async () => {
  const asked = { "#name": "김하나", "#auto": true, "#monthly": true, "#kept": true, "#night": true, "#agree": true };
  const entries = Object.entries(asked).map(([handle, value]) => ({ handle, value }));
  const stands = () => ({ name: document.querySelector("#name").value, auto: document.querySelector("#auto").getAttribute("aria-checked") === "true",
    ...Object.fromEntries(["monthly", "kept", "night", "agree"].map((id) => [id, document.getElementById(id).checked])) });
  const fill = async (url, guards, turned = asked, then = () => null) => {
    const till = await openTill(url, `<form>${SWITCHES}</form>`);
    try {
      const wrote = await evalJson(till, fillWriteScript(Object.entries(turned).map(([handle, value]) => ({ handle, value })), null, guards));
      const read = await evalJson(till, fillReadScript(wrote.value.held, wrote.value.epoch));
      const now = await till.evaluate(stands);
      return { now, said: Object.fromEntries(read.value.results.map((one) => [one.handle, one.status])), then: await then(till) };
    } finally { await till.close(); }
  };
  const all = { name: "김하나", auto: true, monthly: true, kept: true, night: true, agree: true };
  const { asks } = asksOf(), shop = "https://shop.example/";
  for (const [who, guards] of [["an agent's", { held: ASKED_WORDS, asks }], ["a walk's", { held: ASKED_WORDS }]]) {
    const { now, said, then } = await fill(shop, guards, asked, async (till) => {
      const held = [];
      for (const words of ["자동 결제", "정기 구독"]) held.push(await evalJson(till, twin.namedScript({ words }, guards.held, guards.asks)));
      return { held, stood: JSON.stringify(await till.evaluate(stands)) };
    });
    assert(JSON.stringify(now) === JSON.stringify({ ...all, auto: false, monthly: false }), `${who} fill turned a paying switch on, or left more`, now);
    assert(said["#auto"] === "guarded" && said["#monthly"] === "guarded" && said["#kept"] === "same" && said["#name"] === "set", `${who} fill said otherwise`, said);
    assert(then.held.every((one) => one.code === "held_press" && one.kind === "payment") && then.stood === JSON.stringify(now), `${who} press by the switch's name was not held`, then);
  }
  for (const [why, url, guards] of [["on this machine's own page", "http://localhost:4321/", { held: ASKED_WORDS, asks }],
    ["for a kind the settings do not ask about", shop, { held: ASKED_WORDS.filter((row) => row.kind !== "payment"), asks }], ["with no guards", shop, {}]]) {
    const { now } = await fill(url, guards);
    assert(JSON.stringify(now) === JSON.stringify(all), `${why} a switch was left`, now);
  }
  const off = await fill(shop, { held: ASKED_WORDS, asks }, { "#kept": false });
  assert(off.now.kept === false && off.said["#kept"] === "set", "a switch was not turned off", off);
  return `${entries.length} fields, 2 left`;
});

/* What an agent's own press is asked about, out of what pages hold: `data-press` is what is pressed, else the row's
 * first element. The goods and the counts are links and cards of real shops; the acts are how shops, boards, WordPress,
 * WooCommerce, Rails and ASP.NET write theirs. */
const LEADS_OR_CHOOSES = `
  <a href="/goods/1">아이폰 고속 충전 케이블 20W 12,900원 무료배송</a>
  <a href="/goods/2">무선충전 거치대</a>
  <a href="/goods/3">나이키 덩크 로우 구매 2,304 리뷰 512</a>
  <a href="#review">구매후기 312</a>
  <a href="/my/orders">주문배송조회</a>
  <a href="https://video.example/@c">구독자 3.2만명 침착맨</a>
  <a href="/goods/4" onclick="sent('goods')">공기청정기 먼지 제거 필터</a>
  <a href="/iphone/buy">Buy</a>
  <a href="/search?q=remove+stains">Remove stains</a>
  <a href="/wiki/Trash_can">Trash can</a>
  <a href="/docs/delete-a-branch">Delete a branch</a>
  <a href="javascript:void(0)"><b data-press>초고속 케이블 2M 화이트</b> <i>사용자 별점 5.0</i> <i>상품평 4건</i> <i>13,500원</i> <i>카드/페이 결제 시 무료배송</i></a>
  <a href="javascript:void(0)">초고속 케이블 2M 화이트 사용자 별점 5.0 상품평 4건 13,500원 카드/페이 결제 시 무료배송</a>
  <a href="/goods/5" onclick="return goOtherCR(this, 'a=tit')">고속충전 케이블 - Temu</a>
  <a href="#review" onclick="tab(2)">구매후기 312</a>
  <a href="/memo/1">메모 1 <button aria-label="삭제">×</button></a>
  <div onclick="open(1)"><span data-press>메모 1</span> <button aria-label="삭제">×</button></div>
  <div onclick="open(2)"><b data-press>나이키 에어포스 1 07 로우 트리플 화이트 남녀공용 운동화 270mm</b> <span onclick="del(2)">삭제</span></div>
  <div onclick="open(3)"><b data-press>나이키 에어포스 1 07 로우 트리플 화이트 남녀공용 운동화 270mm</b> <em>구매하기</em></div>
  <button role="tab">고속충전</button>
  <label><input type="text"> <span data-press>결제 금액</span></label>
  <div><input data-press aria-label="주문자 이름"></div>
  <button role="combobox">결제 수단</button>
  <div contenteditable="true"><p data-press>결제 부탁드립니다</p></div>
  <label><input type="radio" name="by"> 카드 결제</label>
  <label><input type="checkbox" class="PrivateSwitchBase-input"> 결제 진행에 동의합니다</label>
  <ul role="listbox"><li role="option" data-press>간편 결제</li></ul>`;
const NAMES_NO_ACT = `
  <a href="/goods/6">아이폰 고속 충전기 20W 12,900원 무료배송</a>
  <button>무선 고속충전기 20W</button>
  <button>무선 충전식 스피커 담기</button>
  <button>Order history</button>`;
const ACTS = `
  <button>검색어 삭제</button>
  <a href="#none" onclick="product_submit(1)">구매하기</a>
  <a href="#none">결제하기</a>
  <a href="javascript:pay()">결제 진행</a>
  <a>바로 주문</a>
  <a role="button" href="/checkout">결제하기</a>
  <button>구매확정</button>
  <button>구입하기</button>
  <button>포인트충전</button>
  <button>충전선물하기</button>
  <button>Order</button>
  <button aria-expanded="false">Buy now</button>
  <button aria-expanded="false">송금</button>
  <button aria-expanded="false" aria-haspopup="dialog">Pay $30</button>
  <details><summary data-press>파일 삭제</summary>되돌릴 수 없습니다.</details>
  <a href="/orders/3#pay" onclick="go()">결제하기</a>
  <button>위 주문 내용을 모두 확인하였으며 정보 제공과 결제 진행에 동의합니다. 총 128,000원 결제하기</button>
  <div onclick="order()"><span data-press>12,000원</span> <em>결제하기</em></div>
  <div onclick="order()">위 주문 내용을 모두 확인하였으며 정보 제공과 결제 진행에 동의합니다. 총 128,000원 결제하기</div>
  <div><label data-press for="paid"><img width="60" height="20"></label><input id="paid" type="button" value="결제하기"></div>
  <div style="cursor: pointer"><span data-press>12,000원</span> <em>결제하기</em></div>
  <a href="/goods/9">무선 청소기 <span data-press onclick="buy(9); return false">바로구매</span></a>
  <a href="/bbs/delete.php?wr_id=3" onclick="del(this.href); return false;">삭제</a>
  <a href="/board/view?no=3">삭제</a>
  <a href="/bbs/board.php?mode=del&amp;no=3">글 삭제</a>
  <a href="/board/3/out" onclick="return confirm('정말 삭제할까요?')">글 삭제</a>
  <a href="/post.php?post=1&amp;action=trash" aria-label="Move “Hello” to the Trash">Trash</a>
  <a href="/post.php?post=1&amp;action=delete">Delete Permanently</a>
  <a href="/cart/?remove_item=ab12" aria-label="Remove Beanie from cart">×</a>
  <a href="/Products/Delete/3">Delete</a>
  <a href="/posts/3/destroy">글 삭제</a>
  <a href="/member/memberDelete.do?id=3">회원 삭제</a>
  <a data-method="delete" href="/posts/3">Delete this post</a>
  <label><input type="checkbox"> 파일 삭제</label>
  <button role="switch">자동 결제</button>
  <label><input type="checkbox" role="switch"> <span data-press>자동충전</span></label>
  <div><input data-press id="auto" type="checkbox" role="switch"><label for="auto">자동결제</label></div>
  <label class="switch"><input type="checkbox"><i data-press>●</i> 정기결제</label>
  <div class="custom-switch"><input data-press id="regular" type="checkbox"><label for="regular">정기결제</label></div>
  <span><input data-press type="submit" aria-labelledby="order"><span id="order" aria-hidden="true">Place your order</span></span>
  <div><button data-press aria-labelledby="tip"><svg width="9" height="9"></svg></button><span id="tip">Delete file</span></div>
  <div onclick="open(1)">메모 1 <button data-press aria-label="삭제">×</button></div>
  <a href="#" onclick="pay()"><button>결제하기</button></a>
  <a href="" ng-click="pay()">결제하기</a>
  <a href="#review" onclick="fnPay()">결제하기</a>
  <a href="/order" onclick="return fnOrder()">주문하기</a>
  <a href="/cash" onclick="return go()">충전하기</a>
  <a href="/give" onclick="return go()">기부하기</a>
  <a href="/order/pay.do" onclick="return fnPay();">결제하기</a>
  <a href="/board/3/out" onclick="return chkDel()">글 삭제</a>
  <a href="/contacts/3" hx-delete="/contacts/3">Delete Contact</a>
  <a href="/comment.php?c=5&amp;action=deletecomment">영구적으로 삭제</a>
  <a href="/cart/3/out">削除する</a>
  <a href="#none">나이키 에어포스 1 07 로우 트리플 화이트 남녀공용 운동화 270mm 삭제</a>
  <a href="javascript:order()"><b data-press>위 주문 내용을 모두 확인하였으며 정보 제공과</b> 결제 진행에 동의합니다. 총 128,000원 결제하기</a>`;

await test("a_link_that_only_leads_on_a_choice_and_a_card_of_goods_are_not_asked_about_and_each_act_is", async () => {
  const till = await openTill("https://shop.example/orders/3", `<!doctype html><title>shelf</title><base href="/"><main id="leads">${LEADS_OR_CHOOSES}</main><main id="free">${NAMES_NO_ACT}</main><main id="acts">${ACTS}</main><section id="review">후기</section>`);
  const BODY = `
    const rows = (id) => [...document.getElementById(id).children].map((row) => {
      const pressed = row.querySelector("[data-press]") || row, held = (asks) => { const answer = zcHeldPress([pressed], request.held, asks); return answer ? JSON.parse(answer).kind : null; };
      return { row: row.outerHTML, own: held(request.asks), walk: held(undefined) };
    });
    return zcEncode({ ok: true, value: { leads: rows("leads"), free: rows("free"), acts: rows("acts") } });`;
  try {
    const { value } = await evalJson(till, script(asksOf(), BODY));
    const asked = value.leads.filter((one) => one.own), missed = value.acts.filter((one) => !one.own);
    assert(!asked.length, "asked about what does nothing yet", asked);
    assert(!missed.length, "not asked about an act", missed);
    // On a walk nobody is there to be asked: each act is held there too, and so is all that only names one.
    const pressed = value.acts.filter((one) => !one.walk);
    assert(!pressed.length, "a walk pressed what a person is asked about", pressed);
    const free = value.leads.filter((one) => !one.walk && !/data-press/.test(one.row));
    assert(!free.length, "a walk pressed what it was held at", free);
    const held = value.free.filter((one) => one.own || one.walk);
    assert(!held.length, "held at words that name no act", held);
    return `${value.leads.length + value.free.length} not asked, ${value.acts.length} asked`;
  } finally { await till.close(); }
});

/* Every recording saved before the door's Enter sent a form goes on to press the send
 * button itself. Its page may stay where it is, so both would send it twice. */
await test("a_recordings_enter_is_its_keys_alone_and_the_button_it_presses_next_sends_the_form_once", async () => {
  const page = await browser.newPage();
  try {
    await page.setContent(`
      <form id="pay"><input id="amount"><button id="send">송금하기</button></form>
      <script>
        window.sent = 0; window.keys = [];
        for (const kind of ["keydown", "keypress", "keyup"]) document.addEventListener(kind, (event) => window.keys.push(kind + " " + event.key), true);
        document.addEventListener("submit", (event) => { event.preventDefault(); window.sent += 1; }, true);
      </script>`);
    const { writes, ...press } = pagePress("enter");
    const enter = await evalJson(page, keyRequest({ selector: "#amount", writes, press, keysOnly: true }));
    const afterEnter = await page.evaluate(() => ({ sent: window.sent, keys: window.keys }));
    assert(enter.ok && afterEnter.sent === 0, "a recording's Enter sent the form", { enter, afterEnter });
    assert(JSON.stringify(afterEnter.keys) === JSON.stringify(["keydown Enter", "keypress Enter", "keyup Enter"]), "its keys went unheard", afterEnter);
    const pressed = await evalJson(page, script({ selector: "#send" }, rustBody("CLICK_BODY")));
    const sent = await page.evaluate(() => window.sent);
    assert(pressed.ok && sent === 1, "the recording sent its form twice", { pressed, sent });
    return "Enter, then the button: sent once";
  } finally { await page.close(); }
});

await test("a_key_that_writes_is_held_at_a_password_field_before_its_first_event_and_enter_is_not", async () => {
  const secret = await browser.newPage();
  try {
    await secret.setContent(`<input id="pw" type="password"><script>
      window.heard = 0; document.addEventListener("keydown", () => { window.heard += 1; }, true);
    </script>`);
    await secret.focus("#pw");
    const held = await evalJson(secret, keyScript("a"));
    assert(held.ok && held.value.method === "held" && held.value.secureField === true, "a letter into a password field is held", held);
    assert(await secret.evaluate(() => window.heard) === 0, "the page heard a key it was held from");
    const enter = await evalJson(secret, keyScript("enter"));
    assert(enter.ok && enter.value.method === "synthetic-keys", "Enter writes nothing, and goes", enter);
    return "held, then Enter";
  } finally { await secret.close(); }
});

await test("marked password code and card values stay out of fields and numbered looks", async () => {
  const secret = await browser.newPage();
  try {
    for (const mark of ['new-password', 'current-password', 'one-time-code', 'cc-number', 'cc-csc', 'cc-exp', 'cc-exp-month', 'cc-exp-year']) {
      await secret.setContent(`<label>New value<input autocomplete="${mark}" value="SYNTHETIC_INPUT_ONLY"></label>`);
      const read = JSON.parse(await secret.evaluate(fieldsScript())).value;
      assert(read.fields[0].masked && read.fields[0].value === '', 'a marked value escaped the form read');
      const look = await secret.evaluate(lookScript());
      assert(!look.includes('SYNTHETIC_INPUT_ONLY'), 'a marked value escaped a numbered look');
    }
  } finally { await secret.close(); }
});

/* `read --full` of a long page answers the page's front, says it was cut,
 * and fits every cap on its way: the body's, the encoder's, and what Rust
 * takes back (`BROWSER_CALLBACK_CAP`, measured as the engine hands it over —
 * the encoded answer again as a JSON string, in UTF-8 bytes). A 70,000
 * character ASCII page was refused whole as `result_too_large` (review 199
 * ②); a page of short lines and a Korean one are cut the same way. */
await test("read --full answers a long page's front, marked cut, within every cap on the way", async () => {
  const fullCap = rustNumber(DOOR, "BROWSER_READ_FULL_CAP");
  const answerCap = rustNumber(DOOR, "BROWSER_CALLBACK_CAP");
  const plainCap = rustNumber(DOOR, "BROWSER_READ_CAP");
  const long = await browser.newPage();
  try {
    const pages = {
      ascii: `<p>${"abcdefghij".repeat(7000)}</p>`,
      lines: `<pre>${"ab\n".repeat(26000)}</pre>`,
      korean: `<p>${"가나다라마바사아자차".repeat(7000)}</p>`,
      short: "<p>a short page</p>",
    };
    const seen = {};
    for (const [name, html] of Object.entries(pages)) {
      await long.setContent(`<!doctype html><title>${name}</title><body>${html}</body>`);
      const whole = await long.evaluate(() => document.body.innerText);
      const raw = await long.evaluate(script({ selector: null }, readBody(fullCap)));
      const crossed = Buffer.byteLength(JSON.stringify(raw), "utf8");
      const answer = JSON.parse(raw);
      assert(answer.ok, `the ${name} page was refused`, answer);
      const { text, truncated } = answer.value;
      assert(crossed <= answerCap, `the ${name} answer is over what Rust takes back`, crossed);
      assert(whole.startsWith(text), `the ${name} answer is not the page's front`, text.slice(0, 40));
      if (name === "short") {
        assert(text === whole && truncated === false, "a short page is read whole and not marked cut", answer.value);
      } else {
        assert(truncated === true, `the cut ${name} page is not marked cut`, answer.value.truncated);
        assert(text.length > plainCap, `the ${name} full read is no longer than a plain read`, text.length);
      }
      seen[name] = `${text.length}/${whole.length} chars, ${crossed} bytes`;
    }
    return JSON.stringify(seen);
  } finally { await long.close(); }
});

/* A read behind an act asks again while it finds the page its agent read before
 * it: two readings are of the same one by its document and all its words, those
 * past the cut too, whatever part of it was asked for; and not by the title and
 * address a page may change first, nor by the pictures that come in late. */
await test("two_readings_of_a_page_are_the_same_only_by_its_document_and_all_its_words", async () => {
  const listed = await browser.newPage();
  try {
    const cap = rustNumber(DOOR, "BROWSER_READ_CAP");
    const read = async (selector = null) => (await evalJson(listed, script({ selector }, readBody(cap)))).value;
    const body = `<!doctype html><title>volcano</title><ul id="hits"><li>one</li></ul><img alt=""><p id="tail">${"words ".repeat(cap / 4)}</p>`;
    await listed.route("**/*", (route) => route.fulfill({ contentType: "text/html", body }));
    await listed.goto("https://list.example/search?q=volcano");
    const first = await read();
    assert(first.truncated && first.seen, "a long page, cut", first.seen);
    assert((await read()).seen === first.seen, "the same page reads as another");
    const part = await read("#hits");
    assert(part.text === "one" && part.seen === first.seen, "a part of the same page reads as another page", part);
    await listed.evaluate(() => { document.title = "earthquake"; history.pushState(null, "", "?q=earthquake"); document.querySelector("img").alt = "a crater"; });
    const named = await read();
    assert(named.title === "earthquake" && named.seen === first.seen, "a new title or picture over the former words is told as new words", named);
    await listed.evaluate(() => { document.getElementById("tail").append("the end"); });
    const longer = await read();
    assert(longer.text === first.text && longer.seen !== first.seen, "a change past the cut is not seen", longer.seen);
    await listed.reload();
    const anew = await read();
    assert(anew.text === first.text && anew.seen !== first.seen, "another document with the same words reads as the former one", anew.seen);
    // A page may call something of its own `performance`: it is read as ever, and compared with nothing.
    await listed.evaluate(() => { window.performance = { q1: 12 }; });
    const own = await read();
    assert(own.text === first.text && own.seen === "", "a page with a `performance` of its own", own.seen);
    return first.seen;
  } finally { await listed.close(); }
});

/* A check that asks "are you a person?" stands in a frame of its maker's, or in a
 * shadow root it keeps shut, and no read reaches a word of it: an agent spent six
 * seconds on a wait, a second read and a picture before it knew why a translation
 * did not come (2027-01-01). As the makers' own pages have them: one that only
 * watches says `size=invisible`, a puzzle nobody was asked yet waits hidden, and
 * one that was passed holds its answer. */
await test("a_read_names_the_check_that_asks_for_a_person", async () => {
  const asked = await browser.newPage();
  try {
    const checks = [...DOOR.match(/const PERSON_CHECKS: [^=]*= &\[([\s\S]*?)\n\];/)[1].matchAll(/\(\s*"([^"]+)",\s*"([^"]+)",?\s*\)/g)].map(([, css, maker]) => [css, maker]);
    await asked.route("**/*", (route) => route.fulfill({ contentType: "text/html", body: "<p>Select all squares with boats" }));
    await asked.goto("https://words.example/translate");
    const frame = (address, style = "") => `<iframe src="https://${address}" style="width:300px;height:80px;${style}"></iframe>`;
    const answer = (name, held = "") => `<textarea name="${name}" style="display:none">${held}</textarea>`;
    const turnstile = (height, held = "") => `<div style="height:${height}px"><input type="hidden" name="cf-turnstile-response" value="${held}"></div>`;
    const pages = {
      "a puzzle": [frame("www.google.com/recaptcha/api2/bframe?k=1") + answer("g-recaptcha-response"), "reCAPTCHA"],
      "a puzzle nobody was asked yet": [frame("www.google.com/recaptcha/api2/bframe?k=1", "visibility:hidden"), null],
      "one that only watches": [frame("www.google.com/recaptcha/enterprise/anchor?k=1&size=invisible&cb=2"), null],
      "a box to tick": [frame("www.google.com/recaptcha/api2/anchor?k=1&size=normal"), "reCAPTCHA"],
      "a ticked box": [frame("www.google.com/recaptcha/api2/anchor?k=1&size=normal") + answer("g-recaptcha-response", "passed"), null],
      "hCaptcha's box": [frame("newassets.hcaptcha.com/captcha/v1/1/static/hcaptcha.html#frame=checkbox"), "hCaptcha"],
      "DataDome's page": [frame("geo.captcha-delivery.com/captcha/?cid=1"), "DataDome"],
      "Cloudflare's box": [turnstile(70), "Cloudflare"],
      "Cloudflare's box, passed": [turnstile(70, "passed"), null],
      "Cloudflare's that shows nothing": [turnstile(0), null],
      "a page that writes of them": ['<a href="https://www.google.com/recaptcha/about/">reCAPTCHA</a>', null],
      "a frame of the page's own": [frame("words.example/recaptcha/api2/bframe"), null],
    };
    for (const [name, [body, maker]] of Object.entries(pages)) {
      await asked.evaluate((html) => { document.body.innerHTML = html; }, `<h1>Translate</h1>${body}`);
      const { asks, text } = (await evalJson(asked, script({ selector: null, checks }, readBody(rustNumber(DOOR, "BROWSER_READ_CAP"))))).value;
      assert((asks ?? null) === maker && text.startsWith("Translate"), name, { asks, text });
    }
    return checks.map(([, maker]) => maker).join(" · ");
  } finally { await asked.close(); }
});

await browser.close();

let failed = 0;
for (const result of results) {
  if (!result.pass) failed += 1;
  const detail = result.detail ? `  — ${result.detail}` : "";
  console.log(`${result.pass ? "PASS" : "FAIL"}  ${result.name}${detail}`);
}
console.log(`\n${results.length - failed}/${results.length} passed`);
endRun(failed ? 1 : 0);
