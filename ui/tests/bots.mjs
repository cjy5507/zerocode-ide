/* End-to-end Playwright verification for ZeroCode Bots UI (`ui/bots/index.html`):
 * 1. Single-IPC `bots_bootstrap` without waterfall fetches
 * 2. Bot creation modal (`snake_case` payload, account/model/effort cascade, cute SVG)
 * 3. 10,000-message virtualization DOM cap (`mounted <= 120`) + smooth scroll
 * 4. Peer relay (`MAX_PEER_REPLIES = 2`), Take Control (`zerocode-hand: person`), docs save
 * 5. Dark, light, and 390px responsive overflow + 0 console/page errors + screenshots
 * 6. The main window (`ui/index.html`) on the window suites' own backend: its Bots button, 0 page errors
 * 7. Room mentions, relay continuation, the human queue, and subscription routines in all five locales
 * 8. The isolated `zo_endpoint` provider: its form, its key (the person's own press), its failures told by host
 * 9. The 12-09 audit: replies drawn as Markdown, plain words for a refused relay and a failed call, an account said once,
 *    display names, one Send button, a room name's refusal, a header with no transport name, plain labels, one name for
 *    the role and memory, a top bar that speaks of logins only when there is none, a routine's interval with its unit,
 *    and one window title - each in the five languages where it speaks
 * 10. 1.1.202 slice 1: the conversation as bubbles (sides, runs, days, who a message answers, notes, a long reply kept
 *    whole, a turn being written as a bubble its reply replaces, a reader who scrolled up left where they are), the
 *    person's Stop, question cards, rooms named in Korean and their unread dots, the relay button's new name
 * 11. Slice-1 review: the next bot's reply stopped without a red failure, a wide-allow-only refusal told in plain words, Stop
 *    kept after a card is refused, a turn told once at its start and its end (also when the bot rests before its reply, as the
 *    runtime sends them, in a relay of two bots, and when the send ends before the frame of its events), one streaming tick of
 *    a 20,000-character reply
 * 12. 1.1.202 slice 2: a room's topic and its bots (the first is the chair), what a send costs said before it is sent,
 *    a tag answering alone, the conclusion card, a bot standing aside, `+1 round` (its conclusion told when it arrives), a
 *    deleted member that does not block the room's settings, the keyboard kept on a pressed chip, and the person-only room commands
 * 13. 1.1.202 auto-generation: a run setting the person chose is kept, words the person typed are asked about once, one
 *    short help line, and the wait that says how long it may take, in the five languages
 * 14. 1.1.202 providers: the IDE's other tools as quiet lines nobody can pick, the API connection filled from the IDE's saved ones
 *    (its key copied in the backend, never through the page) and typed by hand, in the five languages
 *
 * 15. 1.1.203: a room's work split — the chair's plan drawn as a card with each member's one line and a standing that follows the
 *    chain by its deltas (waiting, at work, done, waiting for the person, left out, failed, stopped), a progress bar and its words,
 *    the chair's four-cell result card, a reply with no labels kept whole, one Stop for the whole of it (also between two turns),
 *    what a send costs said as N + 2, a tag still running one bot alone, and the room settings' line on what the chair is told
 *    of its members' soul and memory, the keyboard kept where it stood - each in the five languages where it speaks
 * 16. A split's real starts: under the chair's card and outside its bubble, a line for each member whose turn the runtime
 *    says began (its face, its name, the share the plan gave it, the time) and why some shares wait for others - drawn
 *    from the confirmed plan alone, told once, never for a share left out, another plan or another room, forgotten by
 *    a rewind or a clear, kept through the result, with no line, count, call, bubble or card of the room moved by them,
 *    wrapped at 320px, in the five languages
 *
 *   node ui/tests/bots.mjs
 *   BOTS_SHOTS_ONLY=<name> node ui/tests/bots.mjs   (only the pictures of the delegation scene: <name>-{dark,light}-ko.png, and the room's
 *   settings open, <name>-settings-{dark,light}-ko.png)
 *   BOTS_SHOTS_ONLY=<name> BOTS_SHOTS_VIEW=<discussion|providers|inspector|autogen|autogen-working|autogen-asking> node ui/tests/bots.mjs
 *                                                      (only the two pictures of that view of the discussion, new-bot form, or shared tab)
 */

import { createRequire } from "node:module";
import { spawn } from "node:child_process";
import { createServer } from "node:http";
import { mkdir, readFile } from "node:fs/promises";
import { cpus, tmpdir } from "node:os";
import { dirname, extname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { runInNewContext } from "node:vm";
import { loadNote, loadNow } from "./machine-load.mjs";
import { createWindowServer, openWindowTestPage } from "./window-boot.mjs";

const UI_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "..");
/* The help under the idea: one sentence for every account and every provider (A6, 1.1.202). */
const AUTOGEN_HINT = "한 줄로 설명하면 메인 모델이 이름·캐릭터·소울을 만들어 줍니다 (모델 사용량이 듭니다)";

/* A wait for the page to settle (a 150 ms transition, a debounce, a frame) is wall-clock, and a machine under build load
 * stretches the page's frames but not the wait. The release gate runs this beside worker builds at a one-minute load of
 * 30 to 50, so every fixed wait and every short timeout here is stretched by how far that load stands past the core
 * count: never shorter than written, at most eight times, read when the wait is asked for (machine-load.mjs reads it the
 * same way for a frame budget). Windows cannot read its load (loadavg is zero there), so it waits as written. Nothing in
 * this suite judges a wall-clock number: what it measures is printed with the load it was measured under. */
const stretch = () => Math.min(8, Math.max(1, loadNow() / cpus().length));
const slow = (ms) => Math.round(ms * stretch());
const pause = (page, ms) => page.waitForTimeout(slow(ms));
const SCREENSHOT_DIR = process.env.BOTS_SCREENSHOT_DIR || join(tmpdir(), "zerocode-bots-screenshots");

const MIME = {
  ".html": "text/html; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".js": "application/javascript; charset=utf-8",
  ".woff2": "font/woff2",
  ".svg": "image/svg+xml",
  ".png": "image/png",
};

async function loadChromium() {
  const require = createRequire(import.meta.url);
  let entry;
  try {
    entry = require.resolve("playwright");
  } catch {
    const root = await new Promise((done) => {
      const npm = spawn("npm", ["root", "-g"], { stdio: ["ignore", "pipe", "ignore"] });
      let out = "";
      npm.stdout.on("data", (chunk) => (out += chunk));
      npm.on("close", () => done(out.trim()));
      npm.on("error", () => done(""));
    });
    entry = require.resolve(resolve(root, "playwright"));
  }
  return require(entry).chromium;
}

function assert(cond, msg) {
  if (!cond) throw new Error(`ASSERTION FAILED: ${msg}`);
}

/* The review items' checks (12-08, 1.1.200) are gathered rather than thrown, so a run against a tree
 * without one of the fixes names every item that fails, not only the first. */
const failed = [];
function expect(cond, msg) {
  if (!cond) failed.push(msg);
}

async function checkBotsCatalogs() {
  const files = ["bots/bots.js", "bots/index.html", "index.html", "shell-workspace.js"];
  const callers = (await Promise.all(files.map((file) => readFile(join(UI_ROOT, file), "utf8")))).join("\n");
  const pattern = /(?:\bt\("|\bdata-i18n(?:-[a-z]+)?=")(bots\.[\w.]+)"/g;
  const requested = new Set([...callers.matchAll(pattern)].map((match) => match[1]));
  assert(requested.size > 0, "Bots locale check found no callers");
  for (const locale of ["en", "es", "ja", "zh"]) {
    const source = await readFile(join(UI_ROOT, `shell-i18n-${locale}.js`), "utf8");
    const definitions = [...source.matchAll(/^\s*"(bots\.[\w.]+)":/gm)].map((match) => match[1]);
    runInNewContext(source, {
      registerI18nCatalog(code, words) {
        assert(code === locale, `wrong catalog code in the ${locale} file`);
        const keys = new Set(Object.keys(words).filter((key) => key.startsWith("bots.")));
        const missing = [...requested].filter((key) => !words[key]?.trim());
        const unused = [...keys].filter((key) => !requested.has(key));
        assert(!missing.length && !unused.length, `${locale} Bots keys; missing: ${missing.join(", ")}; unused: ${unused.join(", ")}`);
        assert(definitions.length === keys.size, `${locale} has duplicate Bots keys`);
      },
    });
  }
  console.log(`BOTS_I18N_OK keys=${requested.size} catalogs=4 missing=0 unused=0 duplicates=0`);
}

/* A bot's card, opened from its row as a person does. With no id it is the first bot's. */
async function openCard(page, id = "") {
  const row = page.locator(`#bots-list .bots-item${id && `[data-bot-id="${id}"]`}`).first();
  if (await row.getAttribute("aria-expanded") === "false") await row.click();
  await page.locator("#bot-card").waitFor();
}

/* The bubble of a turn still being written is gone: hidden, and holding neither name nor words. */
const streamIsGone = (stream) => stream.evaluate((banner) => banner.hidden && banner.childElementCount === 0 && banner.textContent === "");

async function stageB2Case(page, baseUrl, name, run, extraQuery = "") {
  try {
    page.setDefaultTimeout(slow(3500));
    await page.goto(`${baseUrl}?stage-b2${extraQuery}`);
    await page.waitForFunction(() => window.__BOTS_DEBUG__, null, { timeout: slow(3000) });
    await run();
  } catch (err) {
    expect(false, `Stage B-2 ${name}: ${err.message}`);
  }
}

async function checkStageBDelta(page, baseUrl) {
  const composer = page.locator("#composer-input");
  const send = page.locator("#btn-send");
  const info = page.locator("#last-compile-info");

  await stageB2Case(page, baseUrl, "failed stream returns to Send", async () => {
    await page.evaluate(() => {
      Object.assign(window.__TEST_STATE__, { sendStreamOnly: true, sendStreamMood: "working" });
    });
    await composer.fill("흐르다가 실패하는 응답");
    await send.click();
    const stream = page.locator("#live-stream-banner");
    await stream.waitFor();
    assert(await send.isDisabled(), "Send must wait while the bot streams");
    await page.evaluate(() => window.__TEST_STATE__.pendingSend.reject(new Error("fixture stream failed")));
    await info.filter({ hasText: GENERIC_FAILURE }).waitFor();
    expect(!(await info.textContent()).includes("fixture stream failed"), "audit item 2: a failed send must not show the backend's words");
    await page.evaluate(() => new Promise(requestAnimationFrame));
    const ready = await send.isEnabled() && (await send.textContent()).trim() === "전송";
    expect(ready, "Stage B delta: failed streaming Send must be enabled and say 전송");
    expect(await stream.isHidden(), "Stage B delta: a failed stream must disappear");
    expect(await page.locator('.bots-item[aria-current="true"] [data-mood="idle"]').count() === 1, "Stage B delta: the failed bot must return to idle in the sidebar");
    await composer.fill("@");
    const mention = page.locator("#mention-popup").getByRole("option", { name: /^기획봇/ });
    await mention.waitFor();
    expect(await mention.getByText("대기 중", { exact: true }).count() === 1, "Stage B delta: the failed bot must return to idle in mentions");
    if (ready) {
      // Enter selects a mention while the menu is open. Dismiss it before testing Send.
      await composer.press("Escape");
      await page.locator("#mention-popup").waitFor({ state: "hidden" });
      const retry = "Enter로 다시 보내기";
      await composer.fill(retry);
      await composer.press("Enter");
      await page.waitForFunction((text) => {
        const { counts, lastSendArgs } = window.__TEST_STATE__;
        return counts.bots_send_message === 2 && lastSendArgs?.text === text;
      }, retry);
    }
  });

  await stageB2Case(page, baseUrl, "failed Send leaves a newer turn busy", async () => {
    await page.evaluate(() => {
      Object.assign(window.__TEST_STATE__, { sendStreamOnly: true, sendStreamMood: "thinking" });
    });
    await composer.fill("다른 차례가 뒤따르는 응답");
    await send.click();
    await page.locator("#live-stream-banner").waitFor();
    await page.evaluate(() => {
      const { deltaListener, pendingSend } = window.__TEST_STATE__;
      const bot_id = "bot-research";
      deltaListener({ kind: "bot_mood", bot_id, channel_id: "ch-main", mood: "failed" });
      // This queued turn's event reaches the pane before the earlier send rejects.
      deltaListener({ kind: "queued_turn_started", bot_id, channel_id: "ch-main", mood: "working" });
      deltaListener({ kind: "turn_streaming", bot_id, channel_id: "ch-main", mood: "working" });
      pendingSend.reject(new Error("earlier send failed"));
    });
    await info.filter({ hasText: GENERIC_FAILURE }).waitFor();
    await page.locator('.bots-item[aria-current="true"] [data-mood="working"]').waitFor();
    assert(await send.getAttribute("data-mode") === "queue" && (await send.textContent()).trim() === "대기 줄에 올리기", "an earlier failure must not reset a newer turn's working mood: the one button must still offer the queue, not Send");
  });

  await stageB2Case(page, baseUrl, "turn end delta clears a background stream", async () => {
    const stream = page.locator("#live-stream-banner");
    await page.evaluate(() => window.__TEST_STATE__.deltaListener({
      kind: "turn_streaming", channel_id: "ch-main", bot_id: "bot-research", mood: "working", live_text: "실패할 응답",
    }));
    await stream.waitFor();
    await page.evaluate(async () => {
      window.__TEST_STATE__.deltaListener({ kind: "bot_mood", channel_id: "ch-main", bot_id: "bot-research", mood: "failed" });
      await new Promise(requestAnimationFrame);
    });
    assert(await stream.isHidden() && await send.isEnabled(), "turn end mood must clear the stream and enable Send without a Send response");
  });

  await stageB2Case(page, baseUrl, "deadline notice names the skipped peer", async () => {
    const note = page.locator("#relay-discarded-note");
    await page.evaluate(() => window.__TEST_STATE__.deltaListener({
      kind: "relay_discarded", channel_id: "ch-main", reason: "deadline_expired", discarded_relay_peers: ["bot-reviewer"],
    }));
    await note.waitFor();
    assert((await note.textContent()).includes("릴레이 시간이 지나") && (await note.textContent()).includes("@디자이너"), "a deadline notice must explain the timeout and name the skipped peer");
  });

  await stageB2Case(page, baseUrl, "preserved queue notice", async () => {
    const warning = page.getByText("읽을 수 없는 대기 줄 파일은 따로 보관했습니다. 대기 줄을 비운 채 시작했습니다.", { exact: true });
    assert(await warning.count() === 1 && await warning.isVisible(), "bootstrap must show one quiet notice for a preserved queue file");
    assert(await page.locator("#queue-tray").isHidden(), "the queue starts empty after recovery");
  }, "&queue-warning");

  await stageB2Case(page, baseUrl, "document save requires a trusted event", async () => {
    await openCard(page);
    const save = page.locator("#btn-save-docs");
    await page.evaluate(() => { window.__ALLOW_SYNTHETIC_TESTS__ = false; });
    await save.dispatchEvent("click");
    const count = () => page.evaluate(() => window.__TEST_STATE__.counts.bots_save_docs ?? 0);
    expect(await count() === 0, "Stage B delta: a synthetic click must not invoke bots_save_docs");
    await save.click();
    const hands = await page.evaluate(() => window.__TEST_STATE__.personHeadersSeen.filter(({ cmd }) => cmd === "bots_save_docs"));
    expect(hands.length === 1 && hands[0].hand === "person", "Stage B delta: a real save click must pass the person hand header");
  });
}

async function checkStageB2MentionsAndRelay(page, baseUrl) {
  const composer = page.locator("#composer-input");
  const send = page.locator("#btn-send");
  const popup = page.locator("#mention-popup");
  const options = popup.getByRole("option");
  const card = page.locator("#relay-card");
  const note = page.locator("#relay-discarded-note");
  const research = page.locator("#bots-list").getByRole("button", { name: /^기획봇/ });
  const designer = page.locator("#bots-list").getByRole("button", { name: /^디자이너/ });
  const room = (name) => page.locator("#channels-list").getByRole("button", { name: `#${name}`, exact: true });
  const sendCount = () => page.evaluate(() => window.__TEST_STATE__.counts.bots_send_message || 0);
  const sendText = async (text) => {
    await composer.fill(text);
    await send.click();
    await page.locator("#btn-send:not([disabled])").waitFor();
  };

  await stageB2Case(page, baseUrl, "mention autocomplete and routing", async () => {
    const originalSends = await sendCount();
    await composer.press("@");
    assert(await popup.isVisible(), "typing @ must open the popup");
    assert(await options.count() === 3, "@ must list all three workspace bots");
    assert(await popup.getByText("대기 중", { exact: true }).count() === 3, "mention rows must show bot mood as text");
    const [inputBox, popupBox] = await Promise.all([composer.boundingBox(), popup.boundingBox()]);
    assert(popupBox.y + popupBox.height <= inputBox.y && popupBox.x === inputBox.x, "the popup must anchor above the textarea");
    assert(await page.locator('html[lang="ko"][data-theme="dark"]').count() === 1, "the mention screenshot must be dark Korean");
    await page.screenshot({ path: join(SCREENSHOT_DIR, "bots-stage-b-mention-popup.png"), animations: "disabled" });

    await composer.fill("@자이");
    assert(await options.count() === 1 && (await options.textContent()).includes("디자이너"), "Korean substrings must filter the list");
    await composer.press("Enter");
    assert(await composer.inputValue() === "@디자이너 " && await popup.isHidden(), "Enter must select a Korean display name");
    assert(await sendCount() === originalSends, "Enter in the popup must not send a message");
    await composer.press("End");
    await composer.press("Backspace");
    await page.keyboard.insertText("가 ");
    await composer.press("Enter");
    await page.getByText("[bot-reviewer] live wire reply to: @디자이너가", { exact: true }).waitFor();
    assert(await page.evaluate(() => window.__TEST_STATE__.lastSendArgs.bot_id) === "bot-reviewer", "send must go to the first tagged bot");

    await composer.fill("먼저 @STUD");
    assert(await options.count() === 1 && (await options.textContent()).includes("Studio Bot"), "ASCII filtering must ignore case");
    await composer.press("Tab");
    assert(await composer.inputValue() === "먼저 @Studio Bot ", "audit item 7: Tab must insert the display name, spaces and all");
    await composer.fill("@REVIEWER");
    assert(await options.count() === 1, "filtering must also match bot IDs");
    await composer.press("Escape");
    assert(await popup.isHidden() && await composer.inputValue() === "@REVIEWER", "Escape must dismiss without changing the draft");

    await composer.fill("@");
    await composer.press("ArrowDown");
    assert(await options.nth(1).getAttribute("aria-selected") === "true", "ArrowDown must highlight the next option");
    await composer.press("ArrowUp");
    assert(await options.first().getAttribute("aria-selected") === "true", "ArrowUp must highlight the previous option");
    await options.nth(2).click();
    assert(await composer.inputValue() === "@Studio Bot ", "clicking an option must insert the display name without sending");

    await sendText("먼저 @STUDIO 확인, 뒤에 @디자이너");
    assert(await page.evaluate(() => window.__TEST_STATE__.lastSendArgs.bot_id) === "studio", "the first valid explicit tag must win even mid-message");
    await sendText("example@studio @bot-reviewer-extra @unknown");
    assert(await page.evaluate(() => window.__TEST_STATE__.lastSendArgs.bot_id) === "bot-research", "invalid tags name nobody: the room's chair answers");
  });

  await stageB2Case(page, baseUrl, "relay cards and notices", async () => {
    assert(await card.count() === 1 && await card.isHidden(), "waiting relays must stay in their own rooms");
    await room("ch-design").click();
    assert((await card.textContent()).includes("@디자이너"), "a waiting relay must hydrate from bootstrap");
    const stop = card.getByRole("button", { name: "멈추기" });
    await page.evaluate(() => { window.__ALLOW_SYNTHETIC_TESTS__ = false; });
    await stop.dispatchEvent("click");
    assert(!await page.evaluate(() => window.__TEST_STATE__.lastStopArgs), "a synthetic click must not stop the relay");
    await stop.click();
    await card.waitFor({ state: "hidden" });
    assert(await page.evaluate(() => window.__TEST_STATE__.lastStopArgs.channel_id) === "ch-design", "stop must use channel_id");

    await room("ch-main").click();
    const pending = { channel_id: "ch-main", waiting_peer_ids: ["bot-reviewer", "studio"], total_replies_used: 2, max_replies: 2 };
    await page.evaluate((pending_relay) => { window.__TEST_STATE__.nextSendOutcome = { pending_relay }; }, pending);
    await sendText("두 봇의 의견을 알려 주세요.");
    assert((await card.textContent()).includes("@디자이너, @Studio Bot"), "a send response alone must populate the relay card");
    assert((await card.textContent()).includes("눌러서 이어가면 최대 2턴의 모델 사용량이 추가됩니다"), "the card must disclose the extra model usage");
    const extend = card.getByRole("button", { name: "+2턴 이어가기", exact: true });
    await extend.dispatchEvent("click");
    assert(!await page.evaluate(() => window.__TEST_STATE__.lastContinueArgs), "a synthetic click must not continue the relay");
    await extend.click();
    assert(await card.getByRole("button", { name: "이어가는 중…" }).isDisabled() && await stop.isDisabled(), "relay controls must lock while continuing");
    await page.getByText("디자이너의 릴레이 답변", { exact: true }).waitFor();
    await page.evaluate(() => window.__TEST_STATE__.finishRelay());
    await page.getByText("스튜디오의 릴레이 답변", { exact: true }).waitFor();
    assert(await page.getByText("디자이너의 릴레이 답변", { exact: true }).count() === 1, "a reply delivered by both IPC and delta must appear once");
    await extend.waitFor();
    assert(await extend.isEnabled() && (await card.textContent()).includes("@기획봇"), "a continuation response must update the waiting peers");
    assert(await page.evaluate(() => window.__TEST_STATE__.lastContinueArgs.channel_id) === "ch-main", "continue must use channel_id");

    await page.evaluate((pending_relay) => window.__TEST_STATE__.deltaListener({ kind: "relay_paused", channel_id: "ch-main", pending_relay }), pending);
    await card.getByText(/@디자이너, @Studio Bot/).waitFor();
    await page.evaluate(() => {
      window.__TEST_STATE__.nextSendOutcome = { pending_relay: null, discarded_relay_peers: ["bot-reviewer", "studio"] };
    });
    await sendText("이전 응답은 기다리지 않아도 됩니다.");
    assert(await card.isHidden() && (await note.textContent()).includes("이전 대기(@디자이너, @Studio Bot)를 비웠습니다"), "a new send must explain a discarded relay from its response");
    await page.evaluate(async (pending_relay) => {
      const { deltaListener } = window.__TEST_STATE__;
      deltaListener({ kind: "relay_paused", channel_id: "ch-main", pending_relay });
      deltaListener({ kind: "relay_discarded", channel_id: "ch-design", discarded_relay_peers: ["studio"] });
      await new Promise(requestAnimationFrame);
    }, pending);
    assert(await card.isVisible() && !(await note.textContent()).includes("대기(@Studio Bot)"), "another room's discard must not change the visible room");
    await page.evaluate(() => window.__TEST_STATE__.deltaListener({ kind: "relay_discarded", channel_id: "ch-main", discarded_relay_peers: ["bot-reviewer"] }));
    await note.filter({ hasText: /이전 대기\(@디자이너\)를 비웠습니다/ }).waitFor();
    assert(await card.isHidden(), "an active room's discard delta must also hide its card");
    const relayHands = await page.evaluate(() => window.__TEST_STATE__.personHeadersSeen.filter(({ cmd }) => ["bots_continue_relay", "bots_stop_relay"].includes(cmd)));
    assert(relayHands.length === 2 && relayHands.every(({ hand }) => hand === "person"), "relay actions must use the person header");

    // A queued turn can discard a paused relay while a continuation result is still in transit.
    await page.evaluate((pending_relay) => window.__TEST_STATE__.deltaListener({ kind: "relay_paused", channel_id: "ch-main", pending_relay }), pending);
    await extend.waitFor();
    await extend.click();
    await page.evaluate(() => window.__TEST_STATE__.deltaListener({ kind: "relay_discarded", channel_id: "ch-main", discarded_relay_peers: ["studio"] }));
    await card.waitFor({ state: "hidden" });
    await page.evaluate(() => window.__TEST_STATE__.finishRelay());
    await page.locator("#btn-send:not([disabled])").waitFor();
    assert(await card.isHidden(), "a late continuation result must not revive a relay that the queue discarded");
  });

  await stageB2Case(page, baseUrl, "send lock and stream cleanup", async () => {
    await page.evaluate(() => { window.__TEST_STATE__.sendStreamOnly = true; });
    await composer.fill("완료 이벤트가 없는 차례");
    await send.click();
    const stream = page.locator("#live-stream-banner");
    await stream.getByText("응답을 쓰는 중", { exact: true }).waitFor();
    expect(await page.locator("#btn-peer-relay").count() === 0, "Stage B-2: #btn-peer-relay clutter is removed");
    await page.evaluate(() => window.__TEST_STATE__.pendingSend.resolve());
    await page.locator("#btn-send:not([disabled])").waitFor();
    assert(await streamIsGone(stream), "send finally must hide and clear the stream without a turn_completed or peer_reply delta");
    await page.evaluate(async () => {
      window.__TEST_STATE__.deltaListener({ kind: "turn_streaming", channel_id: "ch-design", bot_id: "bot-reviewer", mood: "working" });
      await new Promise(requestAnimationFrame);
    });
    await sendText("@기획봇 @디자이너 의견을 모아 주세요.");
    assert((await page.locator("#last-compile-info").textContent()).includes("@디자이너는 다른 차례에 응답 중입니다"), "a busy mentioned peer must get a quiet note");
    await page.evaluate(() => { window.__TEST_STATE__.nextBotReply = "@디자이너에게 확인해 주세요."; });
    await sendText("답안을 검토해 주세요.");
    assert(!(await page.locator("#last-compile-info").textContent()).includes("@디자이너는 다른 차례에 응답 중입니다"), "a bot reply mentioning a busy peer must not trigger unsolicited peer-relay notices");
  });

  await stageB2Case(page, baseUrl, "stale failed draft", async () => {
    await page.evaluate(() => { window.__TEST_STATE__.holdSendForBot = "bot-research"; });
    await composer.fill("이전 실패 초안");
    await send.click();
    await page.waitForFunction(() => window.__TEST_STATE__.pendingSend);
    await composer.fill("직접 다시 쓴 메시지");
    await page.evaluate(() => window.__TEST_STATE__.pendingSend.reject(new Error("Fixture send failure")));
    await page.locator("#btn-send:not([disabled])").waitFor();
    assert(await composer.inputValue() === "직접 다시 쓴 메시지", "failure must not overwrite a new draft");
    await send.click();
    await page.locator("#btn-send:not([disabled])").waitFor();
    await designer.click();
    await research.click();
    assert(await composer.inputValue() === "", "a manual resend must clear the previous failed draft");
  });
}

/* Audit item 1 (12-09): a bot's reply is drawn as markdown, node by node, and what a bot writes cannot run. */
const GENERIC_FAILURE = "처리하지 못했습니다. 잠시 뒤에 다시 시도하세요.";
const NEEDS_PERSON = "이 동작은 사람이 직접 눌러야 합니다.";

const MARKDOWN_REPLY = [
  "## 정리 결과",
  "",
  "볼트(`/Users/dev/vault`)는 **정상**입니다. **\"고치지 않았다\"**며 적어 둔 메모에 *기울임*과 ~~취소선~~이 있습니다. @디자이너 도 확인해 주세요.",
  "",
  "| 항목 | 내용 |",
  "|---|:---:|",
  "| 제목 | `rewind_turns`가 되감지 못함 |",
  "| 원문 | **\"고치지 않았다\"**며 적어 둔 범위 밖 메모 |",
  "",
  "- 첫째 항목",
  "- [ ] 아직 안 한 일",
  "- [x] 끝낸 일",
  "",
  "1. 순서 하나",
  "2. 순서 둘",
  "",
  "> 인용한 말입니다.",
  "",
  "```sh",
  "git log --oneline -5",
  "cargo test -p example rewind_turns",
  "```",
  "",
  "---",
  "",
  "[문서](https://example.com/docs) [위험](javascript:alert(1)) [데이터](data:text/html,x) [메일](mailto:dev@example.com)",
  "",
  "![그림 설명](https://example.com/x.png)",
  "",
  "<img src=x onerror=\"window.__xss=1\">",
  "",
  "<script>window.__xss=2</script>",
  "",
  "문장 속 <b onmouseover=\"window.__xss=3\">태그</b> 도 글자입니다.",
  "",
  "| 하나 | 둘 | 셋 | 넷 | 다섯 | 여섯 | 일곱 | 여덟 |",
  "|---|---|---|---|---|---|---|---|",
  "| 가가가가 | 나나나나 | 다다다다 | 라라라라 | 마마마마 | 바바바바 | 사사사사 | 아아아아 |",
].join("\n");

async function checkBotMarkdown(page, baseUrl) {
  const composer = page.locator("#composer-input");
  const send = page.locator("#btn-send");
  const reply = page.locator(".bots-msg-text.bots-md").last();
  const sendText = async (text) => {
    await composer.fill(text);
    await send.click();
    await page.locator("#btn-send:not([disabled])").waitFor();
  };

  await stageB2Case(page, baseUrl, "a bot's reply is markdown, and nothing in it runs", async () => {
    await page.evaluate((text) => { window.__TEST_STATE__.nextBotReply = text; }, MARKDOWN_REPLY);
    await sendText("마크다운으로 답해 주세요. **굵게** 그대로 `코드`");
    await reply.locator("table").first().waitFor();

    const facts = await reply.evaluate((node) => {
      const all = (selector) => [...node.querySelectorAll(selector)];
      const texts = (selector) => all(selector).map((el) => el.textContent);
      const wrap = node.querySelector(".bots-md-table-wrap");
      const table = node.querySelector("table");
      const strong = all("strong").find((el) => el.textContent === "\"고치지 않았다\"");
      return {
        heading: node.querySelector("h3")?.textContent,
        tableInScroller: Boolean(table && table.parentElement === wrap),
        headCells: texts("thead th").slice(0, 2),
        bodyRows: table.querySelectorAll("tbody tr").length,
        centered: getComputedStyle(node.querySelector("tbody td:nth-child(2)")).textAlign,
        strongTexts: texts("strong"),
        cjkTail: strong?.nextSibling?.textContent.startsWith("며") ?? false,
        em: texts("em"),
        del: texts("s"),
        inlineCode: texts("code.bots-md-inline"),
        pre: node.querySelector("pre code")?.textContent,
        lang: node.querySelector(".bots-md-lang")?.textContent,
        copyButtons: all(".bots-md-copy").length,
        bullets: all("ul > li").length,
        numbered: all("ol > li").length,
        tasks: all("input.bots-md-task").map((box) => ({ checked: box.checked, disabled: box.disabled })),
        quote: node.querySelector("blockquote")?.textContent,
        rule: all("hr").length,
        mention: node.textContent.includes("@디자이너"),
        stars: node.textContent.includes("**"),
        links: all("a").map((a) => ({ href: a.getAttribute("href"), target: a.target, rel: a.rel, text: a.textContent })),
        executable: all("script, img, iframe, object, embed, style, svg, form, link, meta, base").length,
        handlers: all("*").filter((el) => [...el.attributes].some((attr) => /^on/i.test(attr.name))).length,
        badHrefs: all("[href], [src]").filter((el) => !/^https?:\/\//.test(el.getAttribute("href") ?? el.getAttribute("src"))).length,
        text: node.textContent,
        bubbleFits: node.scrollWidth <= node.clientWidth,
        xss: window.__xss,
      };
    });
    expect(facts.heading === "정리 결과", `audit item 1: a ## heading must be an h3, one level below the window's h1 and h2, got ${JSON.stringify(facts.heading)}`);
    expect(facts.tableInScroller && facts.headCells.join("|") === "항목|내용" && facts.bodyRows === 2, `audit item 1: a GFM table must be a table inside its own scroll box: ${JSON.stringify(facts)}`);
    expect(facts.centered === "center", `audit item 1: a table column's alignment must follow its separator row, got ${facts.centered}`);
    expect(facts.strongTexts.filter((words) => words === "\"고치지 않았다\"").length === 2 && facts.cjkTail && facts.strongTexts.includes("정상"), `audit item 1: bold before a Korean particle must close as <strong>: ${JSON.stringify(facts.strongTexts)}`);
    expect(!facts.stars, "audit item 1: no literal ** may stand in a rendered reply");
    expect(facts.em.join() === "기울임" && facts.del.join() === "취소선", "audit item 1: italics and strikethrough must render as em and s");
    expect(facts.inlineCode.includes("rewind_turns") && facts.inlineCode.includes("/Users/dev/vault"), `audit item 1: inline code must render as code: ${JSON.stringify(facts.inlineCode)}`);
    expect(facts.pre?.includes("cargo test -p example rewind_turns") && facts.lang === "sh" && facts.copyButtons === 1, "audit item 1: a fenced block must be pre > code with its language and one copy button");
    expect(facts.bullets === 3 && facts.numbered === 2, `audit item 1: lists must be ul and ol: ${facts.bullets}/${facts.numbered}`);
    expect(facts.tasks.length === 2 && facts.tasks.every((box) => box.disabled) && facts.tasks[0].checked === false && facts.tasks[1].checked === true, `audit item 1: task boxes must be drawn disabled: ${JSON.stringify(facts.tasks)}`);
    expect(facts.quote === "인용한 말입니다." && facts.rule === 1, "audit item 1: a blockquote and a rule must render");
    expect(facts.mention, "audit item 1: an @mention must stay readable in a reply");

    expect(facts.xss === undefined, `audit item 1: nothing a bot wrote may run, window.__xss is ${facts.xss}`);
    expect(facts.executable === 0 && facts.handlers === 0, `audit item 1: no script, img, iframe or event handler may exist in a reply: ${facts.executable}/${facts.handlers}`);
    expect(facts.badHrefs === 0, "audit item 1: every href in a reply must be http or https");
    expect(facts.links.length === 1 && facts.links[0].href === "https://example.com/docs" && facts.links[0].target === "_blank" && facts.links[0].rel === "noopener noreferrer", `audit item 1: only the https link may be a link, opened outside with noopener: ${JSON.stringify(facts.links)}`);
    expect(facts.text.includes("javascript:alert(1)") && facts.text.includes("위험") && facts.text.includes("메일") && !facts.links.some((link) => /javascript|mailto|data:/.test(link.href)), "audit item 1: a refused link must stay as its words, never a link");
    expect(facts.text.includes("[이미지: 그림 설명]"), "audit item 1: an image must stand as its description, never be fetched");
    expect(facts.text.includes("<img src=x onerror=\"window.__xss=1\">") && facts.text.includes("<script>window.__xss=2</script>") && facts.text.includes("<b onmouseover=\"window.__xss=3\">태그</b>"), "audit item 1: a tag a bot wrote must be drawn as the characters it is");
    expect(facts.bubbleFits, "audit item 1: a reply must not push its bubble wider than itself");

    // The person's own words are not markdown.
    const own = page.locator(".bots-msg-text", { hasText: "그대로" }).first();
    expect(await own.locator("strong, code").count() === 0 && (await own.textContent()).includes("**굵게**"), "audit item 1: the person's own message must stay as typed");

    // The same properties in both themes: each is drawn by a token, so each differs between dark and light.
    const colors = () => reply.evaluate((node) => {
      const cell = getComputedStyle(node.querySelector("th"));
      return {
        rule: cell.borderInlineStartColor,
        head: cell.backgroundColor,
        ink: getComputedStyle(node).color,
        codeGround: getComputedStyle(node.querySelector(".bots-md-codeblock")).backgroundColor,
        quote: getComputedStyle(node.querySelector("blockquote")).borderInlineStartColor,
      };
    });
    await page.mouse.move(0, 0);
    const dark = await colors();
    await page.screenshot({ path: join(SCREENSHOT_DIR, "bots-markdown-dark.png"), animations: "disabled" });
    await page.evaluate(() => {
      const mock = window.__TEST_STATE__;
      mock.settings = { theme: "light", locale: "ko", system_locale: "ko" };
      mock.settingsListener?.({ payload: { keys: ["theme"] } });
    });
    await page.waitForFunction(() => document.documentElement.dataset.theme === "light");
    const light = await colors();
    expect(Object.keys(dark).every((part) => dark[part] !== light[part] && light[part] !== "rgba(0, 0, 0, 0)"), `audit item 1: the markdown must follow both themes' tokens: ${JSON.stringify({ dark, light })}`);
    await page.screenshot({ path: join(SCREENSHOT_DIR, "bots-markdown-light.png"), animations: "disabled" });

    // A wide table scrolls inside its own box on a phone's width; the page does not.
    await page.setViewportSize({ width: 390, height: 844 });
    const narrow = await page.evaluate(() => {
      const wrap = [...document.querySelectorAll(".bots-md-table-wrap")].pop();
      return { page: document.documentElement.scrollWidth <= window.innerWidth, scrolls: wrap.scrollWidth > wrap.clientWidth, within: wrap.getBoundingClientRect().right <= window.innerWidth };
    });
    expect(narrow.page && narrow.scrolls && narrow.within, `audit item 1: at 390 px a wide table must scroll inside its box: ${JSON.stringify(narrow)}`);
    await page.setViewportSize({ width: 1440, height: 900 });
  });
}

/* Audit items 4, 7, 8 and 11 (12-09): what the chat says of accounts, names, its one button and its rooms. */
async function checkAuditChat(page, baseUrl) {
  const composer = page.locator("#composer-input");
  const send = page.locator("#btn-send");
  await stageB2Case(page, baseUrl, "noisy peer-relay and debug chrome stay removed", async () => {
    for (const removed of ["#relay-status-pill", "#btn-peer-relay", "#chk-force-reanchor", "#take-control-help", "#active-room-name"]) {
      expect(await page.locator(removed).count() === 0, `noisy/dead chrome ${removed} must be removed`);
    }
  }, "&audit");

  await stageB2Case(page, baseUrl, "a bot's card says its account once (audit item 4)", async () => {
    const badge = page.locator("#active-bot-account");
    await page.waitForFunction(() => document.getElementById("active-bot-account").textContent.includes("dev@example.com"));
    expect(await badge.isHidden() && !/dev@example|\/Users\/dev/.test(await page.locator(".bots-stage").innerText()), "private account and workspace must start out of sight");
    await openCard(page);
    const words = await badge.innerText();
    expect(await badge.isVisible() && words.includes("dev@example.com (a…27-0)") && (words.match(/dev@example\.com/g) ?? []).length === 1 && !words.includes("Organization"), `account and short ID must be readable once without hover: ${words}`);
    expect((await page.locator("#active-bot-folder").innerText()).includes("/Users/dev/acme"), "the workspace path must be readable on the card");
    await page.click("#inspector-tab-shared");
    // The shared settings keep the account in full.
    const shared = await page.locator("#shared-settings-list").textContent();
    expect(shared.includes("dev@example.com (a…27-0)") && (shared.match(/dev@example\.com/g) ?? []).length === 1 && !shared.includes("Organization"), `audit item 4: the shared settings must keep the account in full, once: ${shared}`);

    // An organization with a name of its own is told apart from the address, so it stays.
    await page.evaluate(() => {
      const mock = window.__TEST_STATE__;
      mock.bootstrap.accounts[1].label = "dev@example.com · Acme";
      mock.accountsListener({});
    });
    await page.waitForFunction(() => document.getElementById("active-bot-account").textContent.includes("dev@example.com · Acme"));
  }, "&audit");

  await stageB2Case(page, baseUrl, "a bot is its display name where it is named and in the list (audit item 7)", async () => {
    const popup = page.locator("#mention-popup");
    const ask = (id) => page.locator(`#bots-list [data-bot-ask="${id}"]`);
    await ask("bot-research").click();
    expect(await composer.inputValue() === "@기획봇 ", `audit item 7: a bot's @ must insert its display name, got ${JSON.stringify(await composer.inputValue())}`);
    await ask("studio").click();
    expect(await composer.inputValue() === "@Studio Bot ", "audit item 7: a display name with a space must be inserted as it is, and only this bot is asked");
    await ask("bot-reviewer").click();
    expect(await composer.inputValue() === "@bot-reviewer ", "audit item 7: a name two bots share must be told apart by the ID");
    expect(await page.locator("#bots-inspector").isHidden(), "asking a bot does not open its card");

    // The words typed reach the bot they name.
    await composer.fill("@기획봇 안녕하세요");
    await send.click();
    await page.waitForFunction(() => window.__TEST_STATE__.lastSendArgs?.text === "@기획봇 안녕하세요");
    expect(await page.evaluate(() => window.__TEST_STATE__.lastSendArgs.bot_id) === "bot-research", "audit item 7: a mention by display name must route to that bot");
    await page.locator("#btn-send:not([disabled])").waitFor();
    await composer.fill("@Studio Bot 확인해 주세요");
    await send.click();
    await page.waitForFunction(() => window.__TEST_STATE__.lastSendArgs?.text === "@Studio Bot 확인해 주세요");
    expect(await page.evaluate(() => window.__TEST_STATE__.lastSendArgs.bot_id) === "studio", "audit item 7: a mention by a display name with a space must route to that bot");
    await page.locator("#btn-send:not([disabled])").waitFor();

    // The list shows the ID only where it tells two bots apart.
    await composer.fill("@");
    await popup.waitFor();
    const rows = await popup.getByRole("option").evaluateAll((all) => all.map((row) => row.querySelector(".bots-mention-identity").textContent));
    expect(rows.join("|") === "기획봇|디자이너@bot-reviewer|Studio Bot|디자이너@twin", `audit item 7: the list must show the ID only beside a shared name: ${JSON.stringify(rows)}`);
    await composer.fill("@디자");
    await popup.getByRole("option").nth(1).click();
    expect(await composer.inputValue() === "@twin ", "audit item 7: choosing the second of two shared names must insert its own ID");
    await composer.press("End");
    await page.keyboard.insertText("@기획봇 ");
    expect(await page.locator("#discussion-cost").innerText() === "@디자이너 (twin)에게 먼저 전송 · 다음 후보: @기획봇", "a second name must not replace the first matched recipient in a relay");
  }, "&audit");

  await stageB2Case(page, baseUrl, "the composer has one button, and the queue's cost is said once (audit item 8)", async () => {
    const bar = page.locator(".bots-composer-bar");
    const tray = page.locator("#queue-tray");
    const primary = () => bar.locator(".bots-btn-primary:visible").count();
    const foot = () => page.locator("#discussion-cost").innerText();
    const button = () => page.evaluate(() => {
      const el = document.getElementById("btn-send");
      return { same: el === window.__firstSendButton, label: el.textContent.trim(), mode: el.dataset.mode, type: el.type, disabled: el.disabled, busy: el.getAttribute("aria-busy") };
    });
    await page.evaluate(() => { window.__firstSendButton = document.getElementById("btn-send"); });

    const idle = await button();
    expect(idle.label === "전송" && idle.mode === "send" && idle.type === "submit" && !idle.disabled, `audit item 8: an idle composer has Send: ${JSON.stringify(idle)}`);
    expect(await primary() === 1 && await foot() === "기획봇에게 전송", "audit item 8: an idle composer has one button and says who gets the message");

    // The bot is busy with the person's turn: the same button offers the queue.
    await page.evaluate(() => { window.__TEST_STATE__.holdSendForBot = "bot-research"; });
    await composer.fill("첫 요청");
    await send.click();
    await page.waitForFunction(() => window.__TEST_STATE__.pendingSend);
    const busy = await button();
    expect(busy.same && busy.label === "대기 줄에 올리기" && busy.mode === "queue" && busy.type === "button", `audit item 8: a busy bot must turn the one button into Add to queue: ${JSON.stringify(busy)}`);
    expect(busy.disabled, "audit item 8: with nothing typed there is nothing to queue");
    expect(await primary() === 1 && await bar.locator(".bots-composer-actions button:not(#btn-stop-turn):visible").count() === 1 && await bar.getByText("전송 중...").count() === 0, "audit item 8: a busy composer must not show a second, disabled Sending button");
    const cost = "기획봇의 답이 끝난 뒤 차례로 보냅니다 · 사용량에 포함됩니다";
    expect(await foot() === cost && await page.getByText("사용량에 포함됩니다").count() === 1, `audit item 8: a busy composer says when the message goes and what it costs, once: ${await foot()}`);

    // A draft enables it; Enter still never queues.
    await composer.fill("두 번째 요청");
    expect(!(await button()).disabled, "audit item 8: a draft must enable Add to queue");
    await composer.press("Enter");
    expect(await page.evaluate(() => window.__TEST_STATE__.queueCalls.length) === 0, "audit item 8: Enter must not queue");

    // The button is held only while its own call is out.
    await page.evaluate(() => {
      const mock = window.__TEST_STATE__;
      mock.queueGate = new Promise((release) => { mock.releaseQueue = release; });
    });
    await send.click();
    await page.waitForFunction(() => document.getElementById("btn-send").getAttribute("aria-busy") === "true");
    const inFlight = await button();
    expect(inFlight.disabled && inFlight.busy === "true" && inFlight.label === "대기 줄에 올리기", `audit item 8: the button must be held only while its own call is out: ${JSON.stringify(inFlight)}`);
    await page.evaluate(() => window.__TEST_STATE__.releaseQueue());
    await tray.waitFor();
    await page.waitForFunction(() => document.getElementById("btn-send").getAttribute("aria-busy") === "false");

    expect(await foot() === cost && await page.getByText("사용량에 포함됩니다").count() === 1, "audit item 8: with a message waiting the cost is still said once");

    // The bot is free again: Send is back, and so is who gets the message.
    await page.evaluate(() => window.__TEST_STATE__.pendingSend.resolve());
    await page.waitForFunction(() => document.getElementById("btn-send").dataset.mode === "send");
    const free = await button();
    expect(free.same && free.label === "전송" && free.type === "submit" && !free.disabled, `audit item 8: a free bot must give Send back on the same button: ${JSON.stringify(free)}`);
    expect(await foot() === "기획봇에게 전송", "audit item 8: a free bot takes the next message at once");
    await tray.getByRole("button", { name: "취소", exact: true }).click();
    await tray.waitFor({ state: "hidden" });
    expect(await primary() === 1, "audit item 8: with the queue empty and the bot free there is one button");
  }, "&audit");

}

/* Audit items 5, 6, 12, 13, 14 and 15 (12-09), the one-line help for 직접 제어, and the two controls that stay until the
 * person decides on them (3 and 9): what the window's chrome says, in the five languages. */
const CHROME_WORDS = {
  ko: { roleMemory: "역할 · 기억", save: "저장", role: "역할", memory: "기억", edit: "봇 편집 · 삭제", every: "반복 간격", unit: "분마다", limits: "최소 15분 · 1/20개", saved: "저장했습니다", help: "켜면 이 봇의 대기 줄에 있던 글이 멈춥니다. 끈 뒤 「다시 보내기」를 눌러야 나갑니다." },
  en: { roleMemory: "Role · Memory", save: "Save", role: "Role", memory: "Memory", edit: "Edit / delete bot", every: "Repeat every", unit: "minutes", limits: "At least 15 min · 1/20 routines", saved: "Saved", help: "Turning this on pauses what is waiting in this bot’s queue. To send it, turn this off, then press “Resume sending”." },
  es: { roleMemory: "Rol · Memoria", save: "Guardar", role: "Rol", memory: "Memoria", edit: "Editar / eliminar bot", every: "Repetir cada", unit: "minutos", limits: "Mínimo 15 min · 1/20 rutinas", saved: "Guardado", help: "Al activarlo, queda en pausa lo que espera en la cola de este bot. Para enviarlo, desactívalo y pulsa «Reanudar envíos»." },
  ja: { roleMemory: "役割 · 記憶", save: "保存", role: "役割", memory: "記憶", edit: "ボット編集 · 削除", every: "繰り返し間隔", unit: "分ごと", limits: "最短 15 分 · 1/20 件", saved: "保存しました", help: "オンにすると、このボットの待機列にある文が止まります。オフにしてから「送信を再開」を押すと送られます。" },
  zh: { roleMemory: "角色 · 记忆", save: "保存", role: "角色", memory: "记忆", edit: "编辑 · 删除机器人", every: "重复间隔", unit: "分钟一次", limits: "最短 15 分钟 · 1/20 个", saved: "已保存", help: "开启后，此机器人队列中等待的消息会暂停。关闭后点击“恢复发送”才会发出。" },
};

async function checkConversationLayout(page, baseUrl) {
  const focused = (selector) => page.evaluate((selector) => document.activeElement.matches(selector), selector);
  await stageB2Case(page, baseUrl, "room disclosures and sidebar keyboard navigation", async () => {
    const card = page.locator("#bots-inspector");
    const row = page.locator('#bots-list [data-bot-id="bot-research"]');
    expect(await row.getAttribute("aria-expanded") === "false" && await row.getAttribute("aria-controls") === "bots-inspector" && await card.isHidden(), "no card stands open at first");
    await row.press("Enter");
    expect(await card.isVisible() && await focused('[data-bot-id="bot-research"][aria-expanded="true"]') && await page.locator("#btn-edit-bot").isVisible(), "a press on a bot opens its card beside the talk and keeps the focus");
    await page.focus("#btn-close-card");
    await page.keyboard.press("Escape");
    expect(await focused('[data-bot-id="bot-research"][aria-expanded="false"]') && await card.isHidden(), "Escape closes the card and returns to its bot");
    const newRoutine = page.locator("#btn-new-routine");
    expect(await page.locator("#routine-form").isHidden() && await newRoutine.getAttribute("aria-expanded") === "false" && await page.locator("#routines-list button").first().isVisible(), "saved routines remain available outside the folded form");
    await newRoutine.press("Space");
    expect(await focused("#routine-prompt") && await newRoutine.getAttribute("aria-expanded") === "true" && await page.locator("#routine-subscription-note").isVisible(), "the new routine includes subscription help and starts at what to do");
    await newRoutine.press("Enter");
    expect(await page.locator("#routine-form").isHidden(), "a second press folds the form");
    const rail = page.locator("#bots-rail");
    const railToggle = page.locator("#btn-toggle-rail");
    await page.keyboard.press("Escape");
    expect(await rail.isVisible() && await focused("#btn-new-routine"), "Escape leaves the desktop list pinned and focused");
    await page.setViewportSize({ width: 320, height: 580 });
    try {
      expect(await railToggle.getAttribute("aria-controls") === "bots-rail" && await railToggle.getAttribute("aria-expanded") === "false", "the list toggle starts collapsed");
      await railToggle.press("Enter");
      expect(await focused('#bots-rail [aria-current="true"]') && await railToggle.getAttribute("aria-expanded") === "true", "the press that opens the list has the focus on a selection and announces the expanded state");
      const bots = page.getByRole("list", { name: "내 봇" });
      const rooms = page.getByRole("list", { name: "공유 대화방" });
      await bots.getByRole("button", { name: /^디자이너/ }).press("Enter");
      expect(await focused("#btn-close-card") && await card.isVisible() && await railToggle.getAttribute("aria-expanded") === "false", "on a narrow window the card takes the list's place and the focus");
      await page.keyboard.press("Escape");
      expect(await card.isHidden() && await focused("#btn-toggle-rail"), "closing the card returns to the button that brings the list");
      await rail.waitFor({ state: "hidden" });
      await railToggle.press("Enter");
      expect(await focused('#bots-list [data-bot-id="bot-reviewer"]') && await bots.getByRole("listitem").count() === 3, "the chosen bot keeps focus in a native list");
      await page.keyboard.press("Tab");
      await page.evaluate(() => window.__TEST_STATE__.deltaListener({ kind: "bot_mood", bot_id: "bot-reviewer", channel_id: "ch-main", mood: "working" }));
      await page.locator('#bots-list [aria-current] [data-mood="working"]').waitFor();
      expect(await focused('[data-bot-ask="bot-reviewer"]'), "the @ button keeps focus during a mood update");
      await rooms.getByRole("button", { name: "#ch-design", exact: true }).press("Space");
      expect(await focused('#channels-list [aria-current="true"]'), "room selection keeps focus");
      await page.keyboard.press("Tab");
      expect(await focused('[data-channel-edit="ch-design"]'), "room editing is a separate tab stop");
      await page.keyboard.press("Tab");
      expect(await focused('[data-channel-delete="ch-design"]'), "room deletion is a separate tab stop");
      await page.dispatchEvent(":focus", "keydown", { key: "Escape", isComposing: true });
      expect(await focused('[data-channel-delete="ch-design"]') && await railToggle.getAttribute("aria-expanded") === "true", "Escape during composition leaves the list open");
      await page.keyboard.press("Escape");
      expect(await focused("#btn-toggle-rail") && await railToggle.getAttribute("aria-expanded") === "false", "Escape closes the list and restores toggle focus");
      const summary = page.locator("#btn-room-members");
      await summary.press("Enter");
      expect(await page.locator("#room-roster[open]").count() === 1, "Enter opens the room's bots after the list closes");
      await page.keyboard.press("Escape");
      expect(await page.locator("#room-roster[open]").count() === 0 && await focused("#btn-room-members"), "Escape closes them as a menu does");
      await summary.click();
      await page.click("#composer-input");
      expect(await page.locator("#room-roster[open]").count() === 0, "so does a press elsewhere");
      await page.fill("#composer-input", "draft");
      await railToggle.press("Enter");
      await bots.getByRole("button", { name: /^기획봇/ }).press("Enter");
      expect(await card.isVisible() && await railToggle.getAttribute("aria-expanded") === "false", "opening a card closes the overlay list");
      await page.evaluate(() => document.getElementById("btn-toggle-rail").focus());
      await railToggle.press("Enter");
      expect(await card.isHidden(), "opening the overlay list closes the card");
      await railToggle.press("Escape");
      expect(await railToggle.getAttribute("aria-expanded") === "false" && await focused("#btn-toggle-rail"), "Escape also works on the toggle itself");
      expect(await page.inputValue("#composer-input") === "draft" && await page.locator('[data-channel-id="ch-design"][aria-current="true"]').count() === 1, "overlay changes preserve the draft and selected room");
    } finally {
      await page.setViewportSize({ width: 1440, height: 900 });
    }
  });

  await stageB2Case(page, baseUrl, "conversation reflows with a pending approval and live work", async () => {
    const card = page.locator('[data-seq="7"] .bots-delegation');
    await card.waitFor();
    await page.evaluate(() => window.__TEST_STATE__.deltaListener({ kind: "turn_streaming", bot_id: "bot-reviewer", channel_id: "ch-main", mood: "working", live_text: "" }));
    const stop = page.locator("#btn-stop-turn");
    await stop.waitFor();
    expect((await card.boundingBox()).width > 560 && (await page.locator(".bots-result").first().boundingBox()).width <= 560, "only the work list needs a wider card");
    try {
      for (const [width, height, theme] of [[320, 580, "light"], [740, 320, "dark"], [320, 320, "dark"]]) {
        await page.setViewportSize({ width, height });
        await page.evaluate((theme) => {
          window.__TEST_STATE__.settings.theme = theme;
          window.__TEST_STATE__.settingsListener({ payload: { keys: ["theme"] } });
        }, theme);
        await page.locator(`html[data-theme="${theme}"]`).waitFor();
        await card.scrollIntoViewIfNeeded();
        const approve = page.locator("#approvals-strip button").first();
        await approve.press("Tab");
        const approvalFits = await page.locator("#approvals-strip").evaluate((strip) => {
          const stage = strip.closest(".bots-stage").getBoundingClientRect();
          const box = strip.getBoundingClientRect();
          const card = strip.querySelector(".bots-approval-card").getBoundingClientRect();
          const active = document.activeElement;
          return active.matches(".bots-approval-actions button:focus-visible") && getComputedStyle(active).outlineWidth === "2px"
            && card.top >= Math.max(stage.top, box.top) && card.bottom <= Math.min(stage.bottom, box.bottom);
        });
        expect(approvalFits, `${width}x${height}: keyboard focus must show the bot, assignment and decisions together`);
        if (height === 580) {
          const end = await stop.evaluate((btn) => btn.getBoundingClientRect().bottom);
          expect(end <= height, `320x580: Stop must be in view below the pending approval (bottom ${end}px)`);
        }
        const overflow = await page.evaluate(() => [...document.querySelectorAll(".bots-stage, .bots-delegation, .bots-delegation-row, .bots-delegation-share, .bots-delegation-badge")]
          .filter((node) => node.scrollWidth > node.clientWidth + 1).map((node) => node.className));
        expect(!overflow.length && (await page.locator(".bots-transcript-wrap").boundingBox()).height >= 90, `${width}x${height} chat and status lines must fit: ${overflow}`);
        await page.screenshot({ path: join(SCREENSHOT_DIR, `bots-work-${width}-${height}.png`), animations: "disabled" });
        await approve.click({ trial: true });
        await page.focus("#composer-input");
        await page.keyboard.press("Tab");
        expect(await focused('#ask-choice [aria-checked="true"]'), `${width}x${height}: Tab from the draft reaches who answers, one stop for the four`);
        for (let step = 0; step < 3; step += 1) await page.keyboard.press("Tab");
        expect(await focused("#btn-stop-turn"), `${width}x${height}: then the two attachments and Stop`);
        await stop.click({ trial: true });
        await page.click("#room-details > summary");
        expect(await page.locator("#room-cost-details").isVisible() && await page.locator(".bots-stage").evaluate((el) => el.scrollWidth === el.clientWidth), `${width}x${height}: full details wrap`);
        await page.press("#room-details > summary", "Space");
      }
    } finally {
      await page.setViewportSize({ width: 1440, height: 900 });
    }
  }, "&delegation");
}

async function checkAuditChrome(page, baseUrl) {
  const pick = async (option, shown) => {
    const row = page.locator("#bots-list").getByRole("button", { name: option }).first();
    if (await row.getAttribute("aria-expanded") === "false") await row.click();
    await page.waitForFunction((shown) => document.getElementById("active-bot-name")?.textContent === shown, shown);
  };
  const setLocale = async (locale) => {
    await page.evaluate((locale) => {
      window.__TEST_STATE__.settings.locale = locale;
      window.__TEST_STATE__.settingsListener({ payload: { keys: ["locale"] } });
    }, locale);
    await page.locator(`html[lang="${locale}"]`).waitFor();
    await page.waitForFunction((words) => document.getElementById("inspector-tab-memory").textContent.trim() === words, CHROME_WORDS[locale].roleMemory);
  };
  const KO = CHROME_WORDS.ko;

  await stageB2Case(page, baseUrl, "the card names no transport, only what a person can use (audit item 5)", async () => {
    const wire = page.locator("#active-bot-wire");
    const stageText = () => page.locator("#bot-card").innerText();
    // Claude over its stream, Codex over its app server: a transport's own name is not a fact a person can use.
    // Two bots of this scene are called 디자이너, so the card says which one it is.
    for (const [option, shown, label] of [[/^기획봇/, "기획봇", "Claude"], [/^디자이너/, "디자이너 (bot-reviewer)", "Codex"]]) {
      await pick(option, shown);
      const text = await stageText();
      expect(await wire.isHidden() && !/stream|app[-_ ]?server|pending/i.test(text), `audit item 5: a ${label} bot's header must not name its transport on the card: ${JSON.stringify(text)}`);
    }
    await pick(/^슬롯 봇/, "슬롯 봇");
    expect(await wire.isVisible() && await wire.textContent() === "단일 로그인 슬롯", `audit item 5: a single-login bot keeps its badge, got ${JSON.stringify(await wire.textContent())}`);
    await pick(/^로컬 봇/, "로컬 봇");
    expect(await wire.isVisible() && await wire.textContent() === "전용 격리" && (await page.locator("#active-bot-account").innerText()).endsWith("127.0.0.1:11434"), "audit item 5: an isolated bot keeps its 전용 격리 badge beside its host");
    // The new-bot form still names the wire where the person chooses one.
    await page.click("#btn-new-bot");
    const options = await page.locator("#form-provider option").allTextContents();
    expect(options.some((words) => words.includes("claude-stream")), `audit item 5: the new-bot form must keep the wire in its provider choice: ${JSON.stringify(options)}`);
    await page.keyboard.press("Escape");
  }, "&audit&chrome&stage-c2");

  await stageB2Case(page, baseUrl, "the bar and the headings say a name once, in plain words (audit items 6, 12 and 15)", async () => {
    // 15: the window's title is the title bar's; the bar over the talk does not say it again.
    expect(await page.title() === "ZeroCode 봇", "audit item 15: the window keeps its title for the title bar");
    expect(await page.locator(".bots-brand, .bots-brand-title").count() === 0, "audit item 15: no visible heading may repeat the window's title");
    const heading = page.locator("h1.sr-only");
    const headingBox = await heading.boundingBox();
    expect(await page.locator("h1").count() === 1 && await heading.textContent() === "ZeroCode 봇" && headingBox !== null && headingBox.width <= 1 && headingBox.height <= 1,
      "1.1.202 item 15: one visually hidden h1 keeps the window's name for a screen reader");
    expect(await page.locator(".bots-topbar").count() === 0 && !(await page.locator("#room-bar").innerText()).includes("ZeroCode 봇"), `audit item 15: the one bar must not say the window's name: ${JSON.stringify(await page.locator("#room-bar").innerText())}`);

    // 6: the process count is the machine's, not the person's.
    expect(await page.locator("#budget-pill, .bots-budget-pill").count() === 0 && !/프로세스|\d+\/\d+ 활성/.test(await page.locator("body").innerText()), "audit item 6: the process-count pill must be gone");

    // 6: plain names in the inspector.
    await openCard(page);
    const inspector = page.locator("#bots-inspector");
    expect(await page.locator('label[for="doc-role-md"]').textContent() === KO.role && await page.locator('label[for="doc-memory-md"]').textContent() === KO.memory, "audit item 6: the two documents are named 역할 and 기억");
    expect(await page.locator("#btn-edit-bot").textContent() === KO.edit, `audit item 6: the binding button says what it changes, got ${JSON.stringify(await page.locator("#btn-edit-bot").textContent())}`);
    const inspectorText = await inspector.evaluate((node) => node.textContent);
    expect(!/ROLE\.md|MEMORY\.md|0600|원자|바인딩|고정 앵커|상한 자동/.test(inspectorText), `audit item 6: no file name or storage word may stand in the inspector: ${JSON.stringify(inspectorText.replace(/\s+/g, " ").slice(0, 200))}`);
    await page.fill("#doc-role-md", "# 역할\n오래 남길 말");
    await page.click("#btn-save-docs");
    await page.waitForFunction((words) => document.getElementById("inspector-feedback").textContent === words, KO.saved);
    const fine = await page.locator("#inspector-feedback").textContent();
    expect(fine === KO.saved, `audit item 6: a saved role says it plainly, got ${JSON.stringify(fine)}`);

    // 12: one name for the role and the memory, on their tab.
    expect((await page.locator("#inspector-tab-memory").textContent()).trim() === KO.roleMemory && await page.locator("#inspector-bot-docs .bots-section-head > span").count() === 0, "audit item 12: the tab names the role and the memory, and nothing says it again");
    expect((await page.locator("#btn-save-docs").textContent()).trim() === KO.save, "audit item 12: the save button is 저장, under the heading that names what it saves");
    const page_text = await page.locator("body").evaluate((node) => node.textContent);
    expect(!/기억·설정|절대 안 까먹는/.test(page_text), "audit item 12: no older name for the role and memory may stay in the page");
  }, "&audit");

  await stageB2Case(page, baseUrl, "the bar speaks of logins only when there is none (audit item 13)", async () => {
    const pill = page.locator("#oauth-sync-pill");
    const sign = async (connections) => {
      await page.evaluate((connections) => {
        const mock = window.__TEST_STATE__;
        mock.bootstrap.oauth_connections = connections;
        mock.accountsListener({});
      }, connections);
    };
    const GOOGLE = { id: "google", label: "Google", source: "google", signed_in: true, account_hint: "dev@example.com", runnable_in_bots: true };
    const STORED = { id: "openai_oauth", label: "OpenAI", source: "zo", signed_in: true, runnable_in_bots: false };
    expect(await pill.isHidden() && !(await page.locator("#room-bar").innerText()).includes("OAuth"), "audit item 13: with a login the bar must say nothing of OAuth");

    await sign([STORED]);
    await pill.waitFor();
    expect(await pill.textContent() === "IDE OAuth 로그인 미확인" && await pill.getAttribute("role") === "status" && (await pill.getAttribute("class")).includes("bots-pill-warn"), `audit item 13: a key kept in zo is no login, so the top bar must say so quietly, got ${JSON.stringify(await pill.textContent())}`);
    await sign([]);
    expect(await pill.isVisible(), "audit item 13: with no connection at all the top bar must say so");

    await sign([STORED, GOOGLE]);
    await pill.waitFor({ state: "hidden" });
    expect(await pill.textContent() === "", "audit item 13: a hidden notice must not keep its words");

    // The login is still said where it matters.
    await openCard(page);
    await page.click("#inspector-tab-shared");
    const shared = await page.locator("#shared-oauth-list").textContent();
    expect(shared.includes("Google") && shared.includes("dev@example.com"), `audit item 13: the shared settings keep the login: ${shared}`);
  }, "&audit");

  await stageB2Case(page, baseUrl, "the routine's interval has a name, a unit and one line of limits (audit item 14)", async () => {
    await page.click("#btn-new-routine");
    const row = page.locator(".bots-routine-row").filter({ has: page.locator("#routine-minutes") });
    const limits = page.locator("#routine-limits");
    expect(await page.locator("#routine-minutes").evaluate((input) => input.labels[0]?.textContent.trim()) === KO.every, "audit item 14: the interval's number must have a label of its own");
    expect((await row.innerText()).replace(/\s+/g, " ") === `${KO.every} ${KO.unit} 추가`, `audit item 14: the row must read 반복 간격 [15] 분마다 [추가]: ${JSON.stringify(await row.innerText())}`);
    expect(await limits.textContent() === KO.limits && await page.locator("#routines-count").count() === 0, `audit item 14: the count and the floor are one line, got ${JSON.stringify(await limits.textContent())}`);
    const rail = await page.locator("#bots-rail").innerText();
    expect((rail.match(/\/20/g) ?? []).length === 1 && (rail.match(/최소 15분/g) ?? []).length === 1 && !rail.includes("최대 20개"), `audit item 14: the limits must be said once: ${JSON.stringify(rail)}`);
    expect(await page.locator("#routine-minutes").getAttribute("aria-describedby") === "routine-limits", "audit item 14: the number is described by the limits line");

    await page.fill("#routine-prompt", "매일 아침 정리");
    await page.press("#routine-prompt", "Enter");
    await page.waitForFunction(() => document.getElementById("routine-limits").textContent === "최소 15분 · 2/20개");
    expect(await page.locator("#routines-list > li").count() === 2, "audit item 14: the count follows the routines");
  }, "&audit");

  await stageB2Case(page, baseUrl, "직접 제어 says what it does on the card, and noisy controls stay removed", async () => {
    await openCard(page);
    const take = page.locator("#btn-take-control");
    expect(await page.locator("#take-help").innerText() === KO.help && await take.getAttribute("aria-describedby") === "take-help", "직접 제어: what it does stands under it, and a screen reader hears it with the switch");

    // The approval strip's own 직접 제어 says the same.
    await page.evaluate(() => window.__TEST_STATE__.deltaListener({
      kind: "approval_requested", bot_id: "bot-research", channel_id: "ch-main",
      approval: { id: "appr-chrome", bot_id: "bot-research", channel_id: "ch-main", tool: "browser", summary: "확인이 필요합니다.", created_at_ms: Date.now(), status: "pending" },
    }));
    const card = page.locator(".bots-approval-card").getByRole("button", { name: "직접 제어", exact: true });
    await card.waitFor();
    expect(await card.getAttribute("title") === KO.help, "직접 제어: the approval strip's button must carry the same tooltip");
    expect(await page.locator("#btn-peer-relay").count() === 0 && await page.locator("#chk-force-reanchor").count() === 0, "removed controls stay out of DOM");
  }, "&audit");

  await stageB2Case(page, baseUrl, "an empty stage shows no line for a button it does not show", async () => {
    expect(await page.locator("#btn-take-control").isHidden(), "직접 제어: with no bot the button hides");
  }, "&empty");

  await stageB2Case(page, baseUrl, "the chrome's words are in each of the five languages (audit items 6, 12, 14)", async () => {
    await page.click("#btn-new-routine");
    await openCard(page);
    for (const locale of ["en", "es", "ja", "zh", "ko"]) {
      await setLocale(locale);
      const words = CHROME_WORDS[locale];
      const seen = await page.evaluate(() => {
        const text = (selector) => document.querySelector(selector)?.textContent.trim().replace(/\s+/g, " ");
        return {
          tab: text("#inspector-tab-memory"),
          save: text("#btn-save-docs"),
          role: text('label[for="doc-role-md"]'),
          memory: text('label[for="doc-memory-md"]'),
          edit: text("#btn-edit-bot"),
          every: text('label[for="routine-minutes"]'),
          unit: text("#routine-minutes + span"),
          limits: text("#routine-limits"),
          take: text("#take-help"),
          windowTitle: document.title,
        };
      });
      const wanted = { tab: words.roleMemory, save: words.save, role: words.role, memory: words.memory, edit: words.edit, every: words.every, unit: words.unit, limits: words.limits, take: words.help };
      const wrong = Object.entries(wanted).filter(([part, said]) => seen[part] !== said).map(([part, said]) => `${part}: wanted ${JSON.stringify(said)}, got ${JSON.stringify(seen[part])}`);
      expect(wrong.length === 0, `the ${locale} chrome must carry its own words: ${wrong.join("; ")}`);
      // The longer words of a language must still fit the rail, the header and the inspector.
      const spill = await page.evaluate(() => ["#bots-rail", "#routine-form", "#room-bar", "#bot-card", "#inspector-bot-docs"]
        .map((selector) => [selector, document.querySelector(selector).scrollWidth - document.querySelector(selector).clientWidth])
        .filter(([, extra]) => extra > 0));
      expect(spill.length === 0, `the ${locale} chrome must not overflow its boxes: ${JSON.stringify(spill)}`);
      await page.mouse.move(0, 0);
      await page.screenshot({ path: join(SCREENSHOT_DIR, `bots-chrome-${locale}-1440.png`), animations: "disabled" });
      if (locale !== "ko") {
        const korean = Object.entries(seen).filter(([, said]) => /[가-힣]/.test(said ?? "")).map(([part]) => part);
        expect(korean.length === 0, `the ${locale} chrome must not fall back to Korean: ${korean.join(", ")}`);
        await page.click("#btn-save-docs");
        await page.waitForFunction((words) => document.getElementById("inspector-feedback").textContent === words, words.saved);
      }
    }
  }, "&audit");
}

async function checkStageB2QueueAndRoutines(page, baseUrl) {
  const composer = page.locator("#composer-input");
  const send = page.locator("#btn-send");
  const enqueue = page.getByRole("button", { name: "대기 줄에 올리기", exact: true });
  const tray = page.locator("#queue-tray");
  const notice = page.locator("#routine-subscription-note");
  const research = page.locator("#bots-list").getByRole("button", { name: /^기획봇/ });
  const designer = page.locator("#bots-list").getByRole("button", { name: /^디자이너/ });
  const queueCommands = () => page.evaluate(() => window.__TEST_STATE__.queueCalls);
  const waitForCount = (n) => tray.getByText(`대기 줄 ${n}`, { exact: true }).waitFor();
  const pauseQueue = (status) => page.evaluate((status) => {
    const { bootstrap, emitQueueUpdate } = window.__TEST_STATE__;
    for (const item of bootstrap.queued_messages) {
      if (item.bot_id === "bot-research") item.status = status;
    }
    emitQueueUpdate("bot-research");
  }, status);

  await stageB2Case(page, baseUrl, "manual queue controls and busy enqueue", async () => {
    assert(await tray.isVisible(), "bootstrap must show what waits in the open room");
    await waitForCount(3);
    const restarted = tray.getByText("재시작으로 멈춤 — 자동 실행 안 함", { exact: true });
    await restarted.waitFor();
    const waiting = () => tray.locator("li").evaluateAll((rows) => rows.map((row) => `${row.querySelector(".bots-queue-to").textContent} ${row.querySelector(".bots-queue-preview").textContent}`).join(" | "));
    expect(await waiting() === "@기획봇 시안 두 가지를 비교해 주세요. | @기획봇 · #ch-design 작은 화면에서 버튼 위치를 다시 확인해 주세요. | @디자이너 디자이너의 다음 요청",
      `each message names its bot, and one the same bot holds for another room names that room: ${await waiting()}`);
    assert(await enqueue.isHidden(), "a stopped queue alone must not switch the composer to enqueue mode");
    assert((await queueCommands()).length === 0, "bootstrap must not resume stopped items");
    const resume = tray.getByRole("button", { name: "다시 보내기", exact: true });
    const clear = tray.getByRole("button", { name: "모두 지우기", exact: true });
    await page.evaluate(() => { window.__ALLOW_SYNTHETIC_TESTS__ = false; });
    await resume.dispatchEvent("click");
    assert((await queueCommands()).length === 0 && await restarted.isVisible(), "a synthetic click must not resume the queue");
    await page.evaluate(() => {
      window.__TEST_STATE__.deltaListener({
        kind: "relay_paused", channel_id: "ch-main",
        pending_relay: { channel_id: "ch-main", waiting_peer_ids: ["bot-reviewer"], total_replies_used: 2, max_replies: 2 },
      });
    });
    await page.locator("#relay-card").waitFor();
    assert(await page.locator('html[lang="ko"][data-theme="dark"]').count() === 1, "the relay and queue screenshot must be dark Korean");
    await page.screenshot({ path: join(SCREENSHOT_DIR, "bots-stage-b-relay-and-queue.png"), animations: "disabled" });

    await resume.press("Enter");
    await restarted.waitFor({ state: "hidden" });
    await waitForCount(3);
    assert((await queueCommands()).some(({ cmd, args }) => cmd === "bots_queue_resume" && args.bot_id === "bot-research"), "resume must name the bot whose messages were held");
    assert(!(await queueCommands()).some(({ cmd, args }) => cmd === "bots_queue_resume" && args.bot_id === "bot-reviewer"), "and no bot whose queue was running");
    await pauseQueue("paused_turn_failed");
    await tray.getByText("앞 턴 실패로 일시정지", { exact: true }).waitFor();
    await page.locator('.bots-channel-btn[data-channel-id="ch-design"]').click();
    await waitForCount(2);
    assert(await waiting() === "@기획봇 · #ch-main 시안 두 가지를 비교해 주세요. | @기획봇 작은 화면에서 버튼 위치를 다시 확인해 주세요.", "a bot with nothing waiting in this room is not in its box");
    await page.locator('.bots-channel-btn[data-channel-id="ch-main"]').click();
    await waitForCount(3);
    await clear.click();
    await tray.waitFor({ state: "hidden" });
    assert((await queueCommands()).filter(({ cmd }) => cmd === "bots_queue_clear").map(({ args }) => args.bot_id).join() === "bot-research,bot-reviewer", "clear must take what the box listed");
    await page.locator('.bots-channel-btn[data-channel-id="ch-main"][aria-current="true"]').waitFor();

    await page.evaluate(() => { window.__TEST_STATE__.holdSendForBot = "bot-research"; });
    await composer.fill("첫 요청을 처리해 주세요.");
    await send.click();
    await page.waitForFunction(() => window.__TEST_STATE__.pendingSend);
    assert(await send.isDisabled() && await enqueue.isVisible() && await send.getAttribute("data-mode") === "queue", "a channel send lock must offer queueing instead of plain Send");
    expect(await page.locator("#discussion-cost").innerText() === "기획봇의 답이 끝난 뒤 차례로 보냅니다 · 사용량에 포함됩니다", "Stage B delta: the enqueue action must disclose account usage even with an empty queue");
    for (let n = 1; n <= 5; n += 1) {
      await composer.fill(`후속 요청 ${n}`);
      await enqueue.click();
      await waitForCount(n);
      assert(await composer.inputValue() === "", `accepted queue item ${n} must clear the draft`);
    }
    const calls = await queueCommands();
    const queued = calls.filter(({ cmd }) => cmd === "bots_queue_enqueue");
    assert(queued.length === 5 && JSON.stringify(queued[0].args) === JSON.stringify({ channel_id: "ch-main", bot_id: "bot-research", text: "후속 요청 1", force_reanchor: false }), "enqueue must send the exact snake_case payload");
    await composer.fill("후속 요청 6");
    await composer.press("Enter");
    assert(await page.evaluate(() => window.__TEST_STATE__.counts.bots_send_message) === 1, "Enter must not double-send a busy bot's message");
    assert((await queueCommands()).length === calls.length, "Enter must not silently enqueue");
    await enqueue.click();
    await page.getByText("봇당 대기 줄은 최대 5개까지입니다", { exact: true }).waitFor();
    assert(await composer.inputValue() === "후속 요청 6", "queue_full must leave the draft intact");
    await waitForCount(5);
    await tray.getByRole("button", { name: "취소", exact: true }).first().click();
    await waitForCount(4);
    assert((await queueCommands()).some(({ cmd, args }) => cmd === "bots_queue_cancel" && args.queue_id === "test-queue-1"), "cancel must send the chosen queue_id");
    await pauseQueue("paused_takeover");
    await tray.getByText("직접 제어로 일시정지", { exact: true }).waitFor();
    expect(await page.locator("#discussion-cost").innerText() === "기획봇의 대기 줄이 멈춰 있습니다 · 「다시 보내기」를 눌러야 나갑니다", "a message put in a held queue is not said to go out by itself");
    assert(await resume.isVisible() && await clear.isVisible(), "takeover must show both manual controls");
    await page.evaluate(() => window.__TEST_STATE__.pendingSend.resolve());
    await enqueue.waitFor({ state: "hidden" });
    await page.evaluate(() => window.__TEST_STATE__.deltaListener({ kind: "turn_streaming", channel_id: "ch-design", bot_id: "bot-research", mood: "thinking" }));
    await enqueue.waitFor();
    assert(await send.getAttribute("data-mode") === "queue" && await enqueue.isEnabled(), "a busy bot in another room must offer queueing without a local send lock");
    assert((await queueCommands()).every(({ hand }) => hand === "person"), "every queue command must carry the person header");
  });

  await stageB2Case(page, baseUrl, "one routine per submission, without clearing the next draft", async () => {
    await page.click("#btn-new-routine");
    const prompt = page.locator("#routine-prompt");
    const add = page.locator("#routine-form button");
    await page.evaluate(() => {
      const state = window.__TEST_STATE__;
      state.routineGate = new Promise((resolve) => { state.releaseRoutine = resolve; });
    });
    await prompt.fill("Review changes");
    await prompt.press("Enter");
    await prompt.press("Enter");
    expect(await add.isDisabled() && await page.evaluate(() => window.__TEST_STATE__.counts.bots_routine_save === 1),
      "a held submission must not register a duplicate");
    await prompt.fill("Check the next build");
    await page.evaluate(() => window.__TEST_STATE__.releaseRoutine());
    await page.locator("#routines-list").getByText("Review changes", { exact: false }).first().waitFor();
    expect(await prompt.inputValue() === "Check the next build", "an old receipt must leave the next draft in place");
    await page.evaluate(() => { window.__TEST_STATE__.nextRoutineError = "routines_unavailable"; });
    await prompt.press("Enter");
    await page.locator("#routine-feedback").waitFor();
    expect(await prompt.inputValue() === "Check the next build" && await add.isEnabled()
      && !/삭제/.test(await page.innerText("#routine-feedback")), "unreadable storage keeps a retryable draft, not a deletion notice");
    expect(!(await page.innerText("#routines-list")).includes("다음 실행:"), "a rejected read also stops promising a next run");
    await prompt.press("Enter");
    await page.locator("#routines-list").getByText("Check the next build", { exact: false }).waitFor();
    expect(await prompt.inputValue() === "" && (await page.innerText("#routines-list")).includes("다음 실행:"),
      "a confirmed retry clears just its own draft and shows the saved schedule");
    await page.evaluate(() => {
      const s = window.__TEST_STATE__;
      s.routineGate = new Promise((done) => { s.releaseRoutine = done; });
      s.nextRoutineError = "routines_unavailable";
    });
    await prompt.fill("Leave this draft");
    await prompt.press("Enter");
    await page.evaluate(() => {
      const s = window.__TEST_STATE__;
      s.deltaListener({ kind: "routines_updated", routines_revision: ++s.bootstrap.routines_revision, routines: s.bootstrap.routines });
      s.releaseRoutine();
    });
    await page.locator('#routine-form[aria-busy="false"]').waitFor();
    expect((await page.innerText("#routines-list")).includes("다음 실행:") && await prompt.inputValue() === "Leave this draft",
      "a late refusal does not cancel the newer schedule or discard the draft");
  });

  await stageB2Case(page, baseUrl, "a live fatigue pause names the cause and survives an older receipt", async () => {
    const list = page.locator("#routines-list");
    await page.evaluate(() => {
      const state = window.__TEST_STATE__;
      const record = state.bootstrap.routines[0];
      state.bootstrap.routines_revision = 3;
      const tell = (revision, paused) => state.deltaListener({
        kind: "routines_updated", routines_revision: revision,
        routines: [{ ...record, consecutive_failures: paused ? 10 : 0, last_failure: paused ? "account" : null, paused_for_fatigue: paused }],
      });
      tell(3, true);
      tell(2, false);
    });
    await list.getByText(/계정/).waitFor();
    expect(await list.locator(".is-fatigued").count() === 1 && !(await list.innerText()).includes("다음 실행:"),
      "the paused routine has no upcoming run, even after an old response");
    await list.locator(".bots-routine-actions button").first().press("Enter");
    await list.getByText(/다음 실행:/).waitFor();
    expect(await list.locator(".is-fatigued").count() === 0
      && await page.evaluate(() => window.__TEST_STATE__.personHeadersSeen.some(({ cmd, hand }) => cmd === "bots_routine_resume" && hand === "person")),
    "only a person's resume restarts a paused routine");
    await page.evaluate(() => {
      const { bootstrap, deltaListener } = window.__TEST_STATE__;
      deltaListener({ kind: "routines_updated", routines_revision: ++bootstrap.routines_revision,
        routines: [{ ...bootstrap.routines[0], consecutive_failures: 1, last_failure: "run", paused_for_fatigue: false }] });
    });
    const once = await list.innerText();
    expect(once.includes("답 없이 끝났습니다") && once.includes("다음 실행:") && await list.locator(".bots-routine-badge").count() === 0,
      `one failed run says why, and the routine goes on: ${JSON.stringify(once)}`);
    const storageChange = (unavailable) => page.evaluate((unavailable) => {
      const { bootstrap, deltaListener } = window.__TEST_STATE__;
      deltaListener({
        kind: "routines_updated", routines_revision: ++bootstrap.routines_revision,
        routines_unavailable: unavailable, routines: unavailable ? bootstrap.routines : [],
      });
    }, unavailable);
    await storageChange(true);
    expect(await page.isVisible("#routine-feedback") && !(await list.innerText()).includes("다음 실행:"),
      "a schedule the runner cannot read must not promise a next run");
    await storageChange(false);
    expect(await page.isHidden("#routine-feedback") && await list.locator("li").count() === 0,
      "an empty repaired schedule replaces the old one without restarting the window");
  });

  await stageB2Case(page, baseUrl, "a new routine goes to the bot picked in its form", async () => {
    await designer.click();
    await page.click("#btn-new-routine");
    const bot = page.locator("#routine-bot");
    expect(await bot.inputValue() === "bot-reviewer", "the form opens on the bot that answers here");
    expect((await bot.locator("option").allTextContents()).join() === "기획봇,디자이너,Studio Bot", "every bot can be picked");
    await bot.selectOption("studio");
    await research.click();
    expect(await bot.inputValue() === "studio", "looking at another bot's card leaves the pick");
    await page.fill("#routine-prompt", "시안 정리");
    await page.press("#routine-prompt", "Enter");
    const card = page.locator("#routines-list li").filter({ hasText: "시안 정리" });
    await card.waitFor();
    expect(await page.evaluate(() => window.__TEST_STATE__.bootstrap.routines.at(-1).spec.bot_id) === "studio" && (await card.innerText()).includes("Studio Bot"), "the routine is the picked bot's");
  });

  await stageB2Case(page, baseUrl, "a deleted bot's routine keeps its identity", async () => {
    await openCard(page, "bot-research");
    await page.click("#btn-edit-bot");
    await page.click("#btn-modal-delete-bot");
    expect((await page.innerText("#bot-delete-desc")).includes("루틴 1개"), "say what stays before deleting the bot");
    await page.click("#btn-modal-confirm-delete-bot");
    await page.locator("#bot-modal").waitFor({ state: "hidden" });
    expect((await page.innerText("#routines-list")).includes("bot-research"), "identify a routine whose bot is gone");
    await page.click("#btn-new-bot");
    await page.fill("#form-bot-name", "Replacement");
    await page.fill("#form-bot-id", "bot-research");
    await page.fill("#form-bot-summary", "Check changes");
    await page.evaluate(() => { window.__TEST_STATE__.nextCreateError = "bot_id_reserved"; });
    await page.click("#btn-submit-bot");
    await page.locator("#modal-error").waitFor();
    expect((await page.innerText("#modal-error")).includes("루틴") && await page.inputValue("#form-bot-id") === "bot-research",
      "a manual ID collision explains the reservation without losing the form");
  });

  await stageB2Case(page, baseUrl, "the routine subscription notice and locale changes", async () => {
    await page.click("#btn-new-routine");
    const bot = page.locator("#routine-bot");
    const routineWords = "구독 계정으로 실행되는 루틴은 정해진 시각마다 구독 한도를 사용합니다";
    assert(await notice.isVisible() && await notice.textContent() === routineWords, "a bot bound to the active subscription must disclose routine usage");
    await bot.selectOption("bot-reviewer");
    assert(await notice.isHidden(), "a bot following an API key must not show the subscription notice");
    await bot.selectOption("studio");
    assert(await notice.isHidden(), "a bot pinned to an inactive OAuth account cannot run on that subscription");

    await bot.selectOption("bot-reviewer");
    await page.evaluate(() => {
      const { bootstrap, accountsListener } = window.__TEST_STATE__;
      bootstrap.accounts.find(({ is_system }) => is_system).active = false;
      bootstrap.accounts.find(({ id }) => id === "fixture-subscription").active = true;
      accountsListener({});
    });
    await notice.waitFor();
    assert(await notice.textContent() === routineWords, "following a new IDE OAuth account must update the routine notice");
    await composer.fill("@");
    for (const [locale, idle] of [["en", "Idle"], ["es", "En espera"], ["ja", "待機中"], ["zh", "空闲"], ["ko", "대기 중"]]) {
      await page.evaluate((locale) => {
        const state = window.__TEST_STATE__;
        state.settings.locale = locale;
        state.settingsListener({ payload: { keys: ["locale"] } });
      }, locale);
      await page.locator(`html[lang="${locale}"]`).waitFor();
      await page.locator("#mention-popup").getByText(idle, { exact: true }).first().waitFor();
      assert(((await notice.textContent()) === routineWords) === (locale === "ko"), `the routine notice must show ${locale} words`);
      assert(((await tray.textContent()).includes("대기 줄 3")) === (locale === "ko"), `the queue tray must show ${locale} words`);
    }
    await composer.press("Escape");
    await page.evaluate(() => {
      const state = window.__TEST_STATE__;
      state.settings.theme = "light";
      state.settingsListener({ payload: { keys: ["theme"] } });
      state.deltaListener({ kind: "relay_paused", channel_id: "ch-main", pending_relay: {
        channel_id: "ch-main", waiting_peer_ids: ["bot-reviewer"], total_replies_used: 2, max_replies: 2,
      } });
    });
    await page.locator('html[data-theme="light"]').waitFor();
    await page.locator("#relay-card").waitFor();
    try {
      await page.setViewportSize({ width: 320, height: 320 });
      const queueStop = tray.getByRole("button", { name: "모두 지우기" });
      await queueStop.scrollIntoViewIfNeeded();
      const stage = await page.locator(".bots-stage").evaluate((el) => ({ width: el.clientWidth, scrollWidth: el.scrollWidth }));
      assert(stage.width === stage.scrollWidth, "relay and queue must not cause horizontal overflow at 320 px");
      await composer.scrollIntoViewIfNeeded();
      await composer.fill("@디자");
      const suggestion = page.locator("#mention-popup").getByRole("option").first();
      await suggestion.click();
      assert(await composer.inputValue() === "@디자이너 ", "light-theme mention controls must stay reachable in a short, narrow pane");
    } finally {
      await page.setViewportSize({ width: 1440, height: 900 });
    }
  });
}

/* The isolated `zo_endpoint` provider (Stage C-2): a bot that names its own endpoint takes an address, a model name
 * and an optional key, and no account; its key is kept and removed only by the person's own press; and an endpoint
 * that did not answer is told by its host in the person's language. The fixture bot is `bot-local`, with a key kept. */
/* 1.1.202: a room is named in the person's own words, kept under an ASCII id the backend chooses, and a bot's message
 * in a room the person is not looking at is unread there until they open it. */
async function checkRoomNamesAndUnread(page, baseUrl) {
  const openCreate = () => page.locator("#btn-new-room").click();
  const modal = page.locator("#room-modal");
  const nameInput = page.locator("#room-modal-name");
  const topicInput = page.locator("#room-modal-topic");
  const note = page.locator("#room-modal-hint");
  const dupBanner = page.locator("#room-dup-banner");
  const save = page.locator("#btn-room-modal-save");
  const rooms = () => page.locator(".bots-channel-btn");
  const named = (label) => page.locator(".bots-channel-btn").filter({ has: page.locator(".bots-channel-name", { hasText: new RegExp(`^#${label}$`) }) });

  await stageB2Case(page, baseUrl, "a topic identical to the room name appears once", async () => {
    await openCreate();
    await nameInput.fill("기획 회의방");
    await topicInput.fill("기획 회의방");
    await save.click();
    await page.getByRole("heading", { name: "#기획 회의방", exact: true }).waitFor();
    await page.press("#btn-room-settings", "Enter");
    expect(await topicInput.inputValue() === "기획 회의방", "settings retain the original topic");
    await page.keyboard.press("Escape");
    await modal.waitFor({ state: "hidden" });
    expect(await page.locator("#btn-room-settings").evaluate((el) => document.activeElement === el && el.getAttribute("aria-expanded") === "false"), "closing settings returns to its only room-bar opener");
  });

  await stageB2Case(page, baseUrl, "a room is made of the words the person types, under an id of its own", async () => {
    const before = await rooms().count();
    await openCreate();
    await modal.waitFor();
    await nameInput.fill("기획 회의방");
    await topicInput.fill("출시 순서");
    await save.click();
    await modal.waitFor({ state: "hidden" });
    const room = named("기획 회의방");
    await room.waitFor();
    const id = await room.getAttribute("data-channel-id");
    expect(/^ch-[0-9a-f]{8}$/.test(id) && await room.getAttribute("aria-current") === "true" && await rooms().count() === before + 1,
      `1.1.202 rooms: the Korean name is listed and opened, kept under an ASCII id: ${id}`);
    const calls = await page.evaluate(() => window.__TEST_STATE__.createRoomCalls);
    expect(calls.length === 1 && calls[0].name === "기획 회의방" && calls[0].topic === "출시 순서" && calls[0].hand === "person",
      `1.1.202 rooms: one person-only call with the typed words: ${JSON.stringify(calls)}`);

    // The same words show duplicate notice + Open existing room without overwriting!
    await page.locator(".bots-channel-btn", { hasText: "#ch-main" }).first().click();
    await openCreate();
    await nameInput.fill("기획   회의방");
    await topicInput.fill("덮어쓰면 안됨");
    await save.click();
    await dupBanner.waitFor();
    expect((await dupBanner.textContent()).includes("이미 있는 방입니다"), "duplicate name shows inline notice");
    await page.locator("#btn-open-existing-room").click();
    await modal.waitFor({ state: "hidden" });
    await page.waitForFunction((id) => document.querySelector(`.bots-channel-btn[data-channel-id="${id}"]`)?.getAttribute("aria-current") === "true", id);
    expect(await rooms().count() === before + 1 && (await page.locator("#room-topic").textContent()) === "출시 순서", "1.1.202 rooms: opening existing room preserves original topic");

    // A name that is a valid id is the room's id as well; capitals and spaces are only words.
    await openCreate();
    await nameInput.fill("design-2");
    await save.click();
    await modal.waitFor({ state: "hidden" });
    await page.locator('.bots-channel-btn[data-channel-id="design-2"]').waitFor();
    await openCreate();
    await nameInput.fill("Design Room");
    await save.click();
    await modal.waitFor({ state: "hidden" });
    const spaced = named("Design Room");
    await spaced.waitFor();
    expect(/^ch-/.test(await spaced.getAttribute("data-channel-id")), "1.1.202 rooms: words with capitals or spaces are kept under an ASCII id");
    expect(await page.evaluate(() => [...document.querySelectorAll(".bots-channel-btn")].every((node) => /^[a-z0-9][a-z0-9_-]*$/.test(node.dataset.channelId))),
      "1.1.202 rooms: every room is kept under an id of ASCII letters, digits, - and _");
  });

  await stageB2Case(page, baseUrl, "a refused room name says why in the person's language and stays typed", async () => {
    const before = await rooms().count();
    await openCreate();
    await nameInput.fill("나쁜\u0007이름");
    await save.click();
    await note.waitFor();
    expect(await note.getAttribute("role") === "alert" && await nameInput.inputValue() === "나쁜\u0007이름" && await nameInput.getAttribute("aria-invalid") === "true" && await rooms().count() === before,
      "1.1.202 rooms: a refused name is told, stays typed, and makes no room");
    expect(await note.textContent() === "방 이름을 확인하세요. 1~40자로 적고, 줄바꿈이나 제어 문자는 쓸 수 없습니다.", `1.1.202 rooms: the sentence says what to fix: ${await note.textContent()}`);
    for (const locale of ["en", "es", "ja", "zh"]) {
      const want = (await catalogWords(locale))["bots.channelNameInvalid"];
      await page.evaluate((locale) => {
        window.__TEST_STATE__.settings.locale = locale;
        window.__TEST_STATE__.settingsListener({ payload: { keys: ["locale"] } });
      }, locale);
      await page.locator(`html[lang="${locale}"]`).waitFor();
      await page.waitForFunction((words) => document.getElementById("room-modal-hint").textContent === words, want);
    }
    await nameInput.fill("좋은 이름");
    await note.waitFor({ state: "hidden" });
    expect(await nameInput.getAttribute("aria-invalid") === "false", "1.1.202 rooms: typing on clears the line");
    expect(await nameInput.getAttribute("maxlength") === "40", "1.1.202 rooms: the field holds the 40 characters a name may have");
    await page.keyboard.press("Escape");
    await page.locator("#btn-room-discard-close").click();
    await modal.waitFor({ state: "hidden" });
  });

  await stageB2Case(page, baseUrl, "a bot's message in a room not being looked at is unread there until it is opened", async () => {
    const badge = (id) => page.locator(`.bots-channel-btn[data-channel-id="${id}"] .bots-unread`);
    const speak = (channel, seq, extra = {}) => page.evaluate(({ channel, seq, extra }) => {
      window.__TEST_STATE__.deltaListener({
        kind: "peer_reply", bot_id: "bot-reviewer", channel_id: channel,
        message: { seq, channel_id: channel, sender_id: "bot-reviewer", kind: "bot", text: `말 ${seq}`, reply_to_seq: null, created_at_ms: Date.now(), ...extra },
      });
    }, { channel, seq, extra });

    expect(await page.locator(".bots-unread").count() === 0, "1.1.202 unread: a fresh window has nothing unread");
    await speak("ch-design", 5001);
    await badge("ch-design").waitFor();
    expect(await badge("ch-design").textContent() === "1", "1.1.202 unread: one message makes a 1");
    await speak("ch-design", 5002);
    await page.waitForFunction(() => document.querySelector('.bots-channel-btn[data-channel-id="ch-design"] .bots-unread')?.textContent === "2");
    await speak("ch-design", 5002);
    await speak("ch-design", 5003, { sender_id: "person", kind: "human" });
    await speak("ch-main", 5004);
    await page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))));
    expect(await badge("ch-design").textContent() === "2" && await page.locator(".bots-unread").count() === 1,
      "1.1.202 unread: the same message counts once, the person's own never counts, and the room being looked at never shows a badge");
    const label = await page.locator('.bots-channel-btn[data-channel-id="ch-design"]').getAttribute("aria-label");
    expect(label === "#ch-design, 읽지 않은 메시지 2개", `1.1.202 unread: the badge is said in words too: ${label}`);
    expect(await page.locator("#channels-list").getByRole("button", { name: "#ch-main", exact: true }).count() === 1, "1.1.202 unread: the open room keeps its plain name");

    // Opening the room clears it at once, before its messages have come.
    const cleared = await page.evaluate(() => {
      document.querySelector('.bots-channel-btn[data-channel-id="ch-design"]').click();
      return document.querySelectorAll(".bots-unread").length;
    });
    expect(cleared === 0, `1.1.202 unread: opening a room clears its badge in the same moment: ${cleared}`);
    // Messages in the room now being looked at are read as they come.
    await speak("ch-design", 5005);
    await page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))));
    expect(await page.locator(".bots-unread").count() === 0, "1.1.202 unread: a message in the open room is not unread");
    // And a room the person leaves starts counting again from nothing.
    await page.locator("#channels-list").getByRole("button", { name: "#ch-main", exact: true }).click();
    await speak("ch-design", 5006);
    await badge("ch-design").waitFor();
    expect(await badge("ch-design").textContent() === "1", "1.1.202 unread: the count starts again from the messages that came after the person left");

    const en = (await catalogWords("en"))["bots.unreadCount"].replace("{{count}}", "1");
    await page.evaluate(() => {
      window.__TEST_STATE__.settings.locale = "en";
      window.__TEST_STATE__.settingsListener({ payload: { keys: ["locale"] } });
    });
    await page.locator('html[lang="en"]').waitFor();
    await page.waitForFunction((words) => document.querySelector('.bots-channel-btn[data-channel-id="ch-design"]')?.getAttribute("aria-label") === words, `#ch-design, ${en}`);
  });
}

/* 1.1.202: the person's Stop ends a running turn and keeps nothing of the bot's; a question a bot asks is a card of its
 * own, with its choices and a line for the person's own words, and is never an allow or a refusal. */
async function checkBots213bFixes(page, baseUrl) {
  const frames = () => page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))));

  // #1b: memory_too_large message names the bot and where to shorten it (역할·기억 편집)
  await stageB2Case(page, baseUrl, "213b #1b: full memory refusal names the bot and its Role · Memory editor", async () => {
    await page.evaluate(() => {
      const bridge = window.__BOTS_BRIDGE__;
      const orig = bridge.invoke;
      bridge.invoke = (cmd, ...args) => cmd === "bots_append_memory"
        ? Promise.reject("memory_too_large")
        : orig(cmd, ...args);
    });
    const saveBtn = page.locator(".bots-btn-memory-save").first();
    await saveBtn.waitFor();
    await saveBtn.click();
    await page.waitForFunction(() => document.querySelector("#last-compile-info")?.textContent?.trim());
    const note = (await page.locator("#last-compile-info").textContent()).trim();
    expect(
      note.includes("기획봇") && note.includes("역할") && note.includes("기억"),
      `213b #1b: memory_too_large must name the bot and Role · Memory editor, got: ${note}`,
    );
    expect(await saveBtn.isEnabled() && (await saveBtn.getAttribute("data-saved")) !== "true", "213b #1b: refused append must leave button retryable");
  }, "&discussion");

  // #8: editing a human message keeps textarea node and focus when room lock state changes
  await stageB2Case(page, baseUrl, "213b #8: editing a human message keeps textarea and focus across room lock changes", async () => {
    await page.evaluate(() => {
      window.__TEST_STATE__.deltaListener({
        kind: "turn_completed",
        channel_id: "ch-main",
        bot_id: "bot-research",
        mood: "failed",
        message: { seq: 6, channel_id: "ch-main", sender_id: "bot-research", kind: "turn_failed", text: "run", created_at_ms: Date.now() },
      });
    });
    await frames();
    const question = page.locator('#transcript-items .bots-msg[data-seq="3"]');
    await question.locator(".bots-msg-edit-btn").click();
    const edit = question.locator(".bots-msg-edit-input");
    await edit.waitFor();
    await edit.focus();
    await edit.fill("한글 조합 중");
    await page.evaluate(() => {
      const s = window.__TEST_STATE__;
      window.__TEST_EDIT_TEXTAREA__ = document.querySelector('#transcript-items .bots-msg[data-seq="3"] .bots-msg-edit-input');
      s.rewindGate = new Promise((_, reject) => { s.rejectRewind = () => reject("channel_busy"); });
    });
    await question.locator(".bots-msg-edit-rewind-send").click();
    await page.evaluate(() => {
      window.__TEST_STATE__.deltaListener({ kind: "bot_mood", channel_id: "ch-main", bot_id: "bot-research", mood: "working" });
    });
    await frames();
    const lockedSame = await page.evaluate(() => {
      const cur = document.querySelector('#transcript-items .bots-msg[data-seq="3"] .bots-msg-edit-input');
      return cur === window.__TEST_EDIT_TEXTAREA__ && cur?.value === "한글 조합 중";
    });
    expect(lockedSame, "213b #8: locking room while editing must not remount textarea");
    await page.evaluate(() => window.__TEST_STATE__.rejectRewind());
    await frames();
    const unlockedSame = await page.evaluate(() => {
      const cur = document.querySelector('#transcript-items .bots-msg[data-seq="3"] .bots-msg-edit-input');
      return cur === window.__TEST_EDIT_TEXTAREA__ && cur?.value === "한글 조합 중";
    });
    expect(unlockedSame, "213b #8: unlocking room while editing must not remount textarea");
  }, "&v3-phase1&edit-files");

  // #9 (D5): edit-and-rewind refused with channel_busy shows rewind message, not delete-room message
  await stageB2Case(page, baseUrl, "213b #9 D5: edit-and-rewind busy refusal uses rewind message, not delete-room message", async () => {
    await page.evaluate(() => {
      window.__TEST_STATE__.rewindGate = () => { throw "channel_busy"; };
    });
    const question = page.locator('#transcript-items .bots-msg[data-seq="3"]');
    await question.locator(".bots-msg-edit-btn").click();
    await question.locator(".bots-msg-edit-input").fill("다시 묻기");
    await question.locator(".bots-msg-edit-rewind-send").click();
    await page.waitForFunction(() => document.querySelector("#last-compile-info")?.textContent?.trim());
    const note = (await page.locator("#last-compile-info").textContent()).trim();
    expect(
      note.includes("되감을 수 있습니다") && !note.includes("방을 삭제"),
      `213b #9 D5: edit-and-rewind busy refusal must say rewind busy, not room delete: ${note}`,
    );
  }, "&v3-phase1&edit-files");

  // #10 (R5): renaming a bot updates routine cards immediately while keeping bot_id
  await stageB2Case(page, baseUrl, "213b #10 R5: renaming a bot updates routine card display name while keeping bot_id", async () => {
    await openCard(page, "bot-research");
    const meta = page.locator('#routines-list .bots-routine-card[data-routine-id="r-init-1"] .bots-routine-meta');
    await meta.waitFor();
    expect((await meta.textContent()).includes("기획봇"), `213b #10 R5: expected initial bot name in routine meta, got: ${await meta.textContent()}`);
    await page.click("#btn-edit-bot");
    await page.locator("#bot-modal").waitFor({ state: "visible" });
    await page.fill("#form-bot-name", "전략봇");
    await page.click("#btn-submit-bot");
    await page.locator("#bot-modal").waitFor({ state: "hidden" });
    await frames();
    const afterMeta = (await meta.textContent()).trim();
    const keptBotId = await page.evaluate(() => window.__TEST_STATE__.bootstrap.routines.find((r) => r.spec.id === "r-init-1")?.spec?.bot_id);
    expect(
      afterMeta.includes("전략봇") && !afterMeta.includes("기획봇") && keptBotId === "bot-research",
      `213b #10 R5: routine meta must reflect renamed bot while keeping bot_id (meta=${afterMeta}, bot_id=${keptBotId})`,
    );
  });
}

async function checkBotsRoomUxAndCharts(page, baseUrl) {
  const frames = () => page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))));

  // 1. Room modal select-all (#btn-room-pick-all) starts empty and toggles all bots in 1 click.
  await stageB2Case(page, baseUrl, "room UX: #btn-room-pick-all toggles selecting and clearing all bots", async () => {
    await page.click("#btn-new-room");
    await page.locator("#room-modal").waitFor({ state: "visible" });
    const picks = page.locator("#room-modal-picks .bots-room-chip");
    const totalPicks = await picks.count();
    expect(totalPicks >= 2, `room UX: expected at least 2 bot picks, got ${totalPicks}`);
    expect(
      await page.locator('#room-modal-picks .bots-room-chip[aria-pressed="true"]').count() === 0,
      "room UX: room modal must still open with empty draft selection",
    );
    await page.click("#btn-room-pick-all");
    await frames();
    const afterAll = await page.locator('#room-modal-picks .bots-room-chip[aria-pressed="true"]').count();
    expect(afterAll === totalPicks, `room UX: clicking #btn-room-pick-all must select all ${totalPicks} bots, got ${afterAll}`);
    await page.click("#btn-room-pick-all");
    await frames();
    const afterClear = await page.locator('#room-modal-picks .bots-room-chip[aria-pressed="true"]').count();
    expect(afterClear === 0, `room UX: clicking #btn-room-pick-all again must clear selection, got ${afterClear}`);
    await page.keyboard.press("Escape");
    await page.locator("#room-modal").waitFor({ state: "hidden" });
  }, "&discussion");

  // 2. Who answers is one choice under the box, and it holds for one message.
  await stageB2Case(page, baseUrl, "who answers: one choice under the box, and what it says is what is sent", async () => {
    const box = page.locator("#composer-input");
    const send = page.locator("#btn-send");
    const foot = page.locator("#discussion-cost");
    const pick = (name) => page.locator("#ask-choice").getByRole("radio", { name });
    const picked = () => page.locator('#ask-choice [aria-checked="true"]').allTextContents().then((all) => all.map((words) => words.trim()).join());
    const sent = (text) => page.waitForFunction((text) => window.__TEST_STATE__.lastSendArgs?.text === text, text);
    const free = async () => { await page.locator('#btn-send[data-mode="send"]').waitFor(); };

    expect((await page.locator("#ask-choice button:visible").allTextContents()).map((words) => words.trim()).join() === "자동,모두에게,주제 토론,한 봇에게", "four ways to be answered, in one place");
    expect(await page.locator("#ask-choice").getAttribute("role") === "radiogroup" && await picked() === "자동" && await foot.innerText() === "진행자 기획봇에게 전송", "a room starts on its own way and says who gets the message");
    const blue = await page.evaluate(() => {
      const probe = document.body.appendChild(document.createElement("span"));
      probe.style.backgroundColor = "var(--signal-you-ground)";
      const ground = getComputedStyle(probe).backgroundColor;
      probe.remove();
      return [...document.querySelectorAll("#ask-choice button")].some((button) => getComputedStyle(button).backgroundColor === ground);
    });
    expect(!blue, "a choice is not in the colour of what waits for the person");

    // Everyone: the button says so before it is pressed, and the pick is spent by the send.
    await pick("모두에게").click();
    expect(await picked() === "모두에게" && (await send.textContent()).trim() === "모두에게 전송", "a pick sends nothing, and the button says what it will do");
    expect(await page.evaluate(() => window.__TEST_STATE__.counts.bots_send_message ?? 0) === 0, "no message left by picking");
    await box.fill("각자 의견을 주세요");
    await send.click();
    await sent("각자 의견을 주세요");
    expect(await page.evaluate(() => window.__TEST_STATE__.lastSendArgs.reply_all_to?.join()) === "bot-research,bot-reviewer,bot-writer", "every bot of the room is asked");
    await free();
    expect(await picked() === "자동" && (await send.textContent()).trim() === "전송", "after the send the room is back on its own way");

    // One bot: the pick opens the @ list, and the bot named under the box is the bot that is asked.
    await pick("한 봇에게").click();
    const names = page.locator("#mention-popup").getByRole("option");
    await names.first().waitFor();
    await names.filter({ hasText: "디자이너" }).click();
    expect(await box.inputValue() === "@디자이너 " && await picked() === "@디자이너" && await foot.innerText() === "@디자이너만 응답 · 1턴", `the pick and the line under the box name the bot: ${await picked()} / ${await foot.innerText()}`);
    await box.press("End");
    await page.keyboard.insertText("이 화면 어때요?");
    await send.click();
    await sent("@디자이너 이 화면 어때요?");
    const one = await page.evaluate(() => window.__TEST_STATE__.lastSendArgs);
    expect(one.bot_id === "bot-reviewer" && !one.reply_all_to && !one.discuss, `the message goes to the bot that was named: ${JSON.stringify(one)}`);
    await free();
    expect(await picked() === "자동", "a tag is spent with its message");

    // Another pick takes the tag back, and an @ nobody finished leaves with its list.
    await pick("한 봇에게").click();
    await names.filter({ hasText: "문서봇" }).click();
    await pick("주제 토론").click();
    expect(await box.inputValue() === "" && await picked() === "주제 토론" && (await send.textContent()).trim() === "토론 시작", "picking a discussion takes the tag back");
    await pick("한 봇에게").click();
    expect(await box.inputValue() === "@", "one bot is the list that typing @ opens");
    await pick("자동").click();
    expect(await box.inputValue() === "" && await page.locator("#mention-popup").isHidden() && await picked() === "자동", "an unfinished @ leaves with the list");

    // While a bot answers, a question for all of them waits, and says so before it is pressed.
    await box.fill("모두 확인해 주세요");
    await page.evaluate(() => window.__TEST_STATE__.deltaListener({ kind: "turn_streaming", channel_id: "ch-main", bot_id: "bot-reviewer", mood: "working" }));
    await pick("모두에게").click();
    await page.locator("#btn-send[disabled]").waitFor();
    expect(await send.isDisabled() && await foot.innerText() === "지금 하는 답이 끝나면 모두에게 보낼 수 있습니다", `held, with the reason: ${await foot.innerText()}`);
    await pick("주제 토론").click();
    expect(await send.isDisabled() && await foot.innerText() === "지금 하는 답이 끝나면 토론을 시작할 수 있습니다", "a discussion waits too");
    await page.evaluate(() => window.__TEST_STATE__.deltaListener({ kind: "turn_completed", channel_id: "ch-main", bot_id: "bot-reviewer", mood: "idle" }));
    await page.locator("#btn-send:not([disabled])").waitFor();
    expect(await box.inputValue() === "모두 확인해 주세요" && await picked() === "주제 토론", "the words and the pick outlast the wait");

    // The arrows move, a press picks.
    await pick("주제 토론").focus();
    await page.keyboard.press("ArrowLeft");
    expect(await page.evaluate(() => document.activeElement.id) === "btn-reply-all" && await picked() === "주제 토론", "an arrow moves the focus and picks nothing");
    await page.keyboard.press("Enter");
    expect(await picked() === "모두에게", "Enter picks");

    // A bot's @ in the list asks that bot alone, whatever was picked.
    await page.locator('#bots-list [data-bot-ask="bot-writer"]').click();
    expect(await picked() === "@문서봇" && (await box.inputValue()).includes("@문서봇"), "the list's @ names one bot");
    await page.locator('#bots-list [data-bot-ask="bot-research"]').click();
    expect(await picked() === "@기획봇" && !(await box.inputValue()).includes("@문서봇"), "and another @ takes its place");
  }, "&discussion");

  await stageB2Case(page, baseUrl, "who answers: a name with a particle on it is taken back whole, and a pick is spent by a queued message too", async () => {
    const box = page.locator("#composer-input");
    const pick = (name) => page.locator("#ask-choice").getByRole("radio", { name });
    const picked = () => page.locator('#ask-choice [aria-checked="true"]').innerText();
    await box.fill("@디자이너에게 물어봐");
    await pick("모두에게").click();
    expect(await box.inputValue() === "물어봐" && await picked() === "모두에게", `a pick takes the name back: ${await box.inputValue()} / ${await picked()}`);
    await box.fill("먼저 @문서봇에게 물어봐");
    await page.click('#bots-list [data-bot-ask="bot-reviewer"]');
    expect(await box.inputValue() === "먼저 물어봐 @디자이너 " && await picked() === "@디자이너", `and so does another bot's @: ${await box.inputValue()}`);

    await box.fill("");
    await pick("모두에게").click();
    await page.evaluate(() => window.__TEST_STATE__.deltaListener({ kind: "turn_streaming", channel_id: "ch-main", bot_id: "bot-writer", mood: "working" }));
    await box.fill("@문서봇 끝나면 이것도요");
    await page.locator('#btn-send[data-mode="queue"]').click();
    await page.waitForFunction(() => document.getElementById("composer-input").value === "");
    expect(await picked() === "자동", `the next message is not for everyone: ${await picked()}`);
  }, "&discussion");

  await stageB2Case(page, baseUrl, "Stop ends the turn just asked for, not another bot's in the same room", async () => {
    const works = (bot_id) => page.evaluate((bot_id) => window.__TEST_STATE__.deltaListener({ kind: "turn_streaming", channel_id: "ch-main", bot_id, mood: "working" }), bot_id);
    const names = () => page.locator("#btn-stop-turn").getAttribute("aria-label");
    await openCard(page, "bot-research");
    await works("bot-research");
    await page.evaluate(() => { window.__TEST_STATE__.holdSendForBot = "bot-reviewer"; });
    await page.fill("#composer-input", "@디자이너 이것부터요");
    await page.click("#btn-send");
    await page.waitForFunction(() => window.__TEST_STATE__.pendingSend);
    await works("bot-reviewer");
    await frames();
    expect(await names() === "디자이너의 응답 중지", `Stop names the bot that was asked: ${await names()}`);
  }, "&discussion");

  await stageB2Case(page, baseUrl, "who answers: a room of one bot has nothing to pick, and its own bot answers", async () => {
    await page.locator('#bots-list [data-bot-id="bot-research"]').click();
    await page.click('.bots-channel-btn[data-channel-id="ch-design"]');
    await page.locator('.bots-channel-btn[data-channel-id="ch-design"][aria-current="true"]').waitFor();
    expect(await page.locator("#ask-choice").isHidden() && await page.locator("#discussion-cost").innerText() === "디자이너에게 전송", "the room's one bot is named under the box");
    await page.fill("#composer-input", "안녕하세요");
    await page.click("#btn-send");
    await page.waitForFunction(() => window.__TEST_STATE__.lastSendArgs?.text === "안녕하세요");
    expect(await page.evaluate(() => window.__TEST_STATE__.lastSendArgs.bot_id) === "bot-reviewer", "and answers, whichever card is open");
  }, "&discussion");

  // 3. Zero bottom clipping when #live-stream-banner hides and #failed-turn-strip appears.
  await stageB2Case(page, baseUrl, "room UX: failed-turn-strip after live-stream keeps stickBottom without clipping", async () => {
    await page.setViewportSize({ width: 1280, height: 640 });
    await page.locator('#transcript-items .bots-msg[data-seq="5"]').waitFor();
    await page.evaluate(() => {
      const s = window.__TEST_STATE__;
      for (let seq = 6; seq <= 14; seq++) {
        s.deltaListener({
          kind: "turn_completed",
          channel_id: "ch-main",
          bot_id: seq % 2 === 0 ? null : "bot-research",
          mood: seq % 2 === 0 ? undefined : "idle",
          message: {
            seq,
            channel_id: "ch-main",
            sender_id: seq % 2 === 0 ? "human" : "bot-research",
            kind: seq % 2 === 0 ? "human" : "bot",
            text: `대화 메시지 ${seq} — 긴 본문으로 스크롤 영역이 충분히 채워지도록 합니다.\n둘째 줄 내용입니다.`,
            created_at_ms: Date.now() + seq,
          },
        });
      }
    });
    await frames();
    await page.evaluate(() => {
      window.__TEST_STATE__.deltaListener({
        kind: "turn_streaming",
        channel_id: "ch-main",
        bot_id: "bot-reviewer",
        mood: "working",
        live_text: "응답 생성 중...",
      });
    });
    await page.locator("#live-stream-banner").waitFor({ state: "visible" });
    await frames();
    await page.evaluate(() => {
      window.__TEST_STATE__.deltaListener({
        kind: "turn_failed",
        channel_id: "ch-main",
        bot_id: "bot-reviewer",
        mood: "failed",
        error_kind: "timeout",
        trigger_seq: 14,
      });
    });
    await page.locator("#failed-turn-strip").waitFor({ state: "visible" });
    await frames();
    const geom = await page.evaluate(() => {
      const vp = document.getElementById("transcript-viewport");
      const latestHidden = document.getElementById("btn-latest")?.hidden === true;
      const bannerHidden = document.getElementById("live-stream-banner")?.hidden === true;
      const rows = [...document.querySelectorAll("#transcript-items .bots-msg")];
      const last = rows.at(-1);
      const vpRect = vp.getBoundingClientRect();
      const lastRect = last ? last.getBoundingClientRect() : null;
      return {
        latestHidden,
        bannerHidden,
        lastBottom: lastRect?.bottom ?? 0,
        vpBottom: vpRect.bottom,
        overflow: lastRect ? lastRect.bottom - vpRect.bottom : 0,
      };
    });
    expect(
      geom.latestHidden && geom.bannerHidden && geom.overflow <= 1.5,
      `room UX: stickBottom must stay engaged and last message must not clip under failed-turn-strip: ${JSON.stringify(geom)}`,
    );
  }, "&discussion");

  // 4. Charts (JSON dual-axis, Mermaid xychart/pie, Mermaid flowchart) & Markdown in room_result cards.
  await stageB2Case(page, baseUrl, "charts & diagrams: Chart.js JSON, Mermaid xychart/flowchart, and room_result markdown", async () => {
    await page.evaluate(() => {
      const chartReply = [
        "### 지표 비교",
        "![local](results/test%20chart.png)",
        "![outside](../other.png) ![remote](https://example.invalid/chart.png)",
        "",
        "```chart",
        JSON.stringify({
          type: "line",
          title: "BTC vs USD",
          labels: ["2024", "2025", "2026"],
          datasets: [
            { label: "BTC ($k)", data: [65, 95, 120], yAxisID: "y" },
            { label: "Dominance (%)", data: [52, 56, 58], yAxisID: "y1" },
          ],
          scales: {
            y: { position: "left", title: "USD k" },
            y1: { position: "right", title: "%" },
          },
        }),
        "```",
        "",
        "```mermaid",
        "xychart-beta",
        "  title \"분기별 추이\"",
        "  x-axis [Q1, Q2, Q3]",
        "  bar [10, 25, 40]",
        "```",
        "",
        "```mermaid",
        "flowchart LR",
        "  A[Start] --> B[End]",
        "```",
      ].join("\n");
      const s = window.__TEST_STATE__;
      s.deltaListener({
        kind: "turn_completed",
        channel_id: "ch-main",
        message: {
          seq: 20,
          channel_id: "ch-main",
          sender_id: "human",
          kind: "human",
          text: "비교 차트와 요약 부탁해요",
          created_at_ms: Date.now() + 30,
        },
      });
      s.deltaListener({
        kind: "turn_completed",
        channel_id: "ch-main",
        bot_id: "bot-research",
        mood: "idle",
        message: {
          seq: 21,
          channel_id: "ch-main",
          sender_id: "bot-research",
          kind: "bot",
          reply_to_seq: 20,
          text: chartReply,
          created_at_ms: Date.now() + 31,
        },
      });
      s.deltaListener({
        kind: "turn_completed",
        channel_id: "ch-main",
        bot_id: "bot-reviewer",
        mood: "idle",
        message: {
          seq: 22,
          channel_id: "ch-main",
          sender_id: "bot-reviewer",
          kind: "bot",
          reply_to_seq: 20,
          text: "리뷰 결과 **핵심 요약**과 `코드` 확인 완료",
          created_at_ms: Date.now() + 32,
        },
      });
      s.deltaListener({
        kind: "turn_completed",
        channel_id: "ch-main",
        bot_id: "bot-research",
        mood: "idle",
        message: {
          seq: 23,
          channel_id: "ch-main",
          sender_id: "bot-research",
          kind: "room_result",
          reply_to_seq: 20,
          text: "",
          room_result: {
            mode: "review",
            members: [
              { bot_id: "bot-research", state: "answered", seq: 21 },
              { bot_id: "bot-reviewer", state: "answered", seq: 22 },
            ],
          },
          created_at_ms: Date.now() + 33,
        },
      });
    });
    const chartBubble = page.locator('#transcript-items .bots-msg[data-seq="21"]');
    const local = chartBubble.locator('img.bots-md-image[alt="local"]');
    await local.first().waitFor({ timeout: slow(5000) });
    expect(await local.first().evaluate((img) => img.src.startsWith("data:image/png;base64,")) &&
      await page.evaluate(() => window.__TEST_STATE__.imageReads.every((path) => path === "results/test chart.png")),
      "local Markdown images must use the native image reply and skip remote and parent paths");
    await chartBubble.locator(".bots-md-chart-canvas canvas").first().waitFor({ timeout: slow(5000) });
    await chartBubble.locator("svg.mmd").first().waitFor({ timeout: slow(5000) });
    await page.waitForFunction(() => {
      const canvases = [...document.querySelectorAll('#transcript-items .bots-msg[data-seq="21"] .bots-md-chart-canvas canvas')];
      return canvases.length >= 2 && canvases.every((c) => c.width > 0 && c.height > 0 && window.ZCHART?.Chart.getChart(c));
    }, null, { timeout: slow(5000) });

    const stats = await page.evaluate(() => {
      const bubble = document.querySelector('#transcript-items .bots-msg[data-seq="21"]');
      const canvases = [...bubble.querySelectorAll(".bots-md-chart-canvas canvas")];
      const tables = [...bubble.querySelectorAll(".bots-md-chart-table table")];
      const axes = window.ZCHART.Chart.getChart(canvases[0]).scales;
      const toggle = bubble.querySelector(".bots-md-chart-actions button");
      toggle.click();
      const svgText = bubble.querySelector("svg.mmd")?.textContent ?? "";
      const resultMsg = document.querySelector('#transcript-items .bots-msg[data-seq="23"]');
      const details = resultMsg?.querySelector("details");
      const strongs = [...(resultMsg?.querySelectorAll(".bots-room-comparison .bots-md strong") ?? [])].map((n) => n.textContent);
      return {
        canvasCount: canvases.length,
        titles: [axes.y.options.title.text, axes.y1.options.title.text],
        tableOpen: !tables[0].parentElement.hidden && toggle.getAttribute("aria-pressed") === "true",
        tableRows: tables.map((tbl) => tbl.querySelectorAll("tbody tr").length),
        svgHasStart: svgText.includes("Start"),
        resultOpen: details?.open === true,
        resultStrongs: strongs,
      };
    });
    expect(
      stats.canvasCount >= 2 && stats.tableRows.every((n) => n >= 3) && stats.svgHasStart &&
        stats.tableOpen && stats.titles.join("/") === "USD k/%",
      `charts & diagrams: expected >=2 canvases, accessible table rows, and Start SVG node: ${JSON.stringify(stats)}`,
    );
    expect(
      stats.resultOpen && stats.resultStrongs.includes("핵심 요약"),
      `room_result: review comparison card must open automatically and render markdown: ${JSON.stringify(stats)}`,
    );
  }, "&discussion");
}

async function checkRoomReturns(page, baseUrl) {
  const main = page.locator('.bots-channel-btn[data-channel-id="ch-main"]');
  const design = page.locator('.bots-channel-btn[data-channel-id="ch-design"]');
  const composer = page.locator("#composer-input");
  const frames = () => page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
  const pending = {
    channel_id: "ch-main",
    streams: [{ bot_id: "bot-reviewer", mood: "working", live_text: "현재 작업" }],
    discussion_progress: { phase: "opening", completed: 1, total: 2 },
    pending_approvals: [{ id: "ask-now", channel_id: "ch-main", bot_id: "bot-research", kind: "question", status: "pending",
      questions: [{ id: "date", question: "언제 시작할까요?", options: [] }] }],
  };
  const working = () => page.evaluate(() => Boolean(document.querySelector('[data-approval-id="ask-now"] input')?.getClientRects().length
    && document.getElementById("live-stream-text")?.textContent === "현재 작업"
    && !document.getElementById("room-discussion-progress").hidden
    && !document.getElementById("btn-stop-turn").hidden && !document.getElementById("btn-stop-turn").disabled));
  const snapshots = () => page.evaluate(() => window.__TEST_STATE__.counts.bots_active_turns_snapshot);
  const holdDesign = (commands) => page.evaluate((commands) => {
    const state = window.__TEST_STATE__;
    const invoke = window.__BOTS_BRIDGE__.invoke;
    state.heldReads = {};
    window.__BOTS_BRIDGE__.invoke = (cmd, args, opts) => {
      if (args?.channel_id === "ch-design" && commands.includes(cmd) && !state.heldReads[cmd]) {
        return new Promise((resolve, reject) => { state.heldReads[cmd] = { resolve, reject }; });
      }
      return invoke(cmd, args, opts);
    };
  }, commands);
  const releaseDesign = async (values, fail) => {
    await page.evaluate(({ values, fail }) => {
      for (const [cmd, value] of Object.entries(values)) {
        const read = window.__TEST_STATE__.heldReads[cmd];
        if (fail) read.reject(new Error("old read failed"));
        else read.resolve(value);
      }
    }, { values, fail });
    await frames();
  };

  for (const order of ["main first", "old page first", "old page fails"]) {
    await stageB2Case(page, baseUrl, `return to main: ${order}`, async () => {
      await holdDesign(["bots_channel_page"]);
      const before = await snapshots();
      await composer.fill("첫 방 초안");
      await design.click();
      await page.evaluate((snap) => { Object.assign(window.__TEST_STATE__, { activeTurnsSnapshot: snap, holdSnapshot: true }); }, pending);
      await main.click();
      await frames();
      const releaseMain = () => page.evaluate(() => window.__TEST_STATE__.releaseSnapshot());
      if (order === "main first") await releaseMain();
      await releaseDesign({ bots_channel_page: { messages: [] } }, order === "old page fails");
      if (order !== "main first") await releaseMain();
      await frames();
      expect(await snapshots() === before + 1, `${order}: leaving design must cancel its follow-up snapshot`);
      expect(await working(), `${order}: main must show its question, stream, progress and enabled Stop`);
      expect(await composer.inputValue() === "첫 방 초안" && !await page.locator("#last-compile-info").textContent(), `${order}: preserve the draft without an old error`);
      if (order === "old page first") {
        assert(await working(), "the restored turn must be stoppable");
        await page.locator("#btn-stop-turn").click();
        const calls = await page.evaluate(() => window.__TEST_STATE__.cancelCalls);
        expect(calls?.length === 1 && calls[0].hand === "person" && calls[0].channel_id === "ch-main" && calls[0].bot_id === "bot-reviewer", "Stop must target the restored main turn once");
      }
    });
  }

  for (const failure of [false, true]) {
    const name = `first design visit ${failure ? "fails" : "succeeds"} after the second`;
    await stageB2Case(page, baseUrl, name, async () => {
      const transcript = (seq, text) => ({ messages: [{ channel_id: "ch-design", seq, text, kind: "bot", sender_id: "bot-reviewer", created_at_ms: 1700000000000 }] });
      const old = { bots_channel_page: transcript(1, "이전 기록"), bots_workspace_context: { branch: "old" },
        bots_channel_usage_rollup: { total_turns: 1, total_input_tokens: 111 } };
      await holdDesign(Object.keys(old));
      await design.click();
      await composer.fill("디자인 초안");
      await main.click();
      await page.evaluate((current) => {
        const state = window.__TEST_STATE__;
        state.channelPageOverrides = { "ch-design:null": current };
        state.workspaceContextByChannel = { "ch-design": { branch: "current" } };
        state.usageRollupsByChannel = { "ch-design": { total_turns: 1, total_input_tokens: 222 } };
      }, transcript(2, "최신 기록"));
      await design.click();
      await frames();
      const before = await snapshots();
      await releaseDesign(old, failure);
      expect(await snapshots() === before, `${name}: no extra snapshot`);
      expect(await page.getByText("최신 기록", { exact: true }).isVisible() && !await page.locator("#last-compile-info").textContent(), `${name}: keep the latest transcript without an old error`);
      expect(await page.locator("#room-workspace-chip").textContent() === "current", `${name}: keep the current workspace`);
      expect((await page.locator("#room-usage-rollup").textContent()).includes("222"), `${name}: keep the current usage`);
      expect(await composer.inputValue() === "디자인 초안", `${name}: keep the design draft`);
    });
  }

  await stageB2Case(page, baseUrl, "old snapshot during the next visit's page load", async () => {
    await page.evaluate((snap) => {
      const state = window.__TEST_STATE__;
      state.holdSnapshot = true;
      state.activeTurnsSnapshot = { ...snap, channel_id: "ch-design", pending_approvals: [] };
    }, pending);
    await design.click();
    await frames();
    await page.evaluate(() => {
      const state = window.__TEST_STATE__;
      state.activeTurnsSnapshot = null;
      state.channelPageGate = { "ch-main": new Promise((resolve) => { state.releaseMainPage = resolve; }) };
    });
    await main.click();
    await holdDesign(["bots_channel_page"]);
    await design.click();
    const before = await snapshots();
    await design.click();
    await page.evaluate(() => window.__TEST_STATE__.releaseSnapshot());
    await frames();
    expect(await snapshots() === before && await page.locator("#btn-stop-turn").isHidden(), "reselecting design must not revive its first snapshot or restart a pending visit");
    await releaseDesign({ bots_channel_page: null }, true);
    await page.evaluate(() => window.__TEST_STATE__.releaseMainPage());
    await frames();
    expect(await snapshots() === before + 1 && Boolean(await page.locator("#last-compile-info").textContent()), "a current page error must still report it and read the active turn");
  });

  await page.clock.install({ time: new Date("2026-01-01T00:00:00Z") });
  let hour = 1;
  const windowReturn = (name, run) => stageB2Case(page, baseUrl, name, async () => {
    await page.clock.pauseAt(new Date(Date.UTC(2026, 0, 1, hour++)));
    try { await run(); } finally { await page.clock.resume(); }
  });
  const events = (...types) => page.evaluate((types) => {
    for (const type of types) {
      if (type === "focus" || type === "blur") window.dispatchEvent(new Event(type));
      else {
        Object.defineProperty(document, "hidden", { configurable: true, value: type === "hidden" });
        document.dispatchEvent(new Event("visibilitychange"));
      }
    }
  }, types);
  await windowReturn("one snapshot per window return", async () => {
    const before = await snapshots();
    await page.evaluate((snap) => {
      const state = window.__TEST_STATE__;
      state.activeTurnsSnapshot = snap;
      state.holdSnapshot = true;
    }, pending);
    await events("hidden", "focus");
    await page.clock.runFor(120);
    expect(await snapshots() === before, "hidden focus must not read the room");
    await events("visible", "focus");
    await page.evaluate(() => { window.__TEST_STATE__.failSnapshot = true; });
    await page.clock.runFor(120);
    expect(await snapshots() === before + 1, "visible and focus must not schedule a second snapshot");
    await page.evaluate(() => window.__TEST_STATE__.releaseSnapshot());
    expect(await working(), "a duplicate failed read must not cost the question, stream, progress or Stop");
    const paired = await snapshots();
    await events("blur", "focus");
    await page.clock.runFor(120);
    expect(await snapshots() === paired + 1, "a separate focus must read the room");
    await page.evaluate(() => {
      window.__TEST_STATE__.failSnapshot = false;
      window.__TEST_STATE__.activeTurnsSnapshot = { streams: [], pending_approvals: [] };
    });
    await events("hidden", "visible");
    await page.clock.runFor(120);
    expect(await snapshots() === paired + 2 && await page.locator("#btn-stop-turn").isHidden(), "showing the window alone must retry after failure");
    await page.evaluate((snap) => { Object.assign(window.__TEST_STATE__, { activeTurnsSnapshot: snap, holdSnapshot: true }); }, pending);
    await events("blur", "focus");
    await page.clock.runFor(120);
    const separate = await snapshots();
    expect(separate === paired + 3, "focus alone must start just one read");
    await page.evaluate(() => { window.__TEST_STATE__.failSnapshot = true; });
    await events("hidden", "visible", "focus");
    await page.clock.runFor(120);
    await page.evaluate(() => window.__TEST_STATE__.releaseSnapshot());
    expect(await snapshots() === separate + 2 && await page.locator("#btn-stop-turn").isHidden(), "a failed separate return must retry once without reviving the earlier snapshot");
  });

  const holdReturn = async () => {
    await page.evaluate((snap) => { Object.assign(window.__TEST_STATE__, { activeTurnsSnapshot: snap, holdSnapshot: true }); }, pending);
    await events("hidden", "visible");
    await page.evaluate(() => { window.__TEST_STATE__.failSnapshot = true; });
  };
  for (const failAgain of [false, true]) {
    const name = `visible read rejects after focus; recovery ${failAgain ? "fails" : "succeeds"}`;
    await windowReturn(name, async () => {
      const before = await snapshots();
      await holdReturn();
      await page.clock.runFor(420);
      await events("focus");
      expect(await snapshots() === before + 1 && await page.locator("#btn-stop-turn").isHidden(), `${name}: focus must wait for the first read`);
      await page.evaluate((failAgain) => {
        const state = window.__TEST_STATE__;
        state.failSnapshot = failAgain;
        state.rejectSnapshot();
      }, failAgain);
      await page.clock.runFor(420);
      const reads = await snapshots() - before;
      expect(reads === 2, `${name}: expected exactly two snapshots, got ${reads}`);
      if (failAgain) {
        expect(await page.locator("#btn-stop-turn").isHidden() && !await page.locator('[data-approval-id="ask-now"]').count(), `${name}: keep the room idle`);
        await page.evaluate(() => { window.__TEST_STATE__.failSnapshot = false; });
        await events("blur", "focus");
        expect(await snapshots() === before + 3, `${name}: the next independent return must read once`);
      }
      expect(await working(), `${name}: restore the question, stream, progress and enabled Stop`);
    });
  }
  for (const delay of [40, 420]) {
    const name = `focus ${delay} ms after showing the window`;
    await windowReturn(name, async () => {
      const before = await snapshots();
      await holdReturn();
      await page.evaluate(() => { requestAnimationFrame(() => { window.__TEST_STATE__.painted = true; }); });
      await page.clock.runFor(delay);
      expect(await snapshots() === before + 1 && await page.evaluate(() => window.__TEST_STATE__.painted && !!window.__TEST_STATE__.releaseSnapshot),
        `${name}: the first read must still be pending after a frame`);
      await events("focus");
      await page.clock.runFor(120);
      const reads = await snapshots() - before;
      expect(reads === 1, `${name}: expected one snapshot, got ${reads}`);
      await page.evaluate(() => window.__TEST_STATE__.releaseSnapshot());
      expect(await working(), `${name}: keep the question, stream, progress and enabled Stop`);
    });
  }

  for (const reason of ["blur", "hidden", "channel_cleared"]) {
    await windowReturn(`focus after ${reason}`, async () => {
      const before = await snapshots();
      await holdReturn();
      if (reason === "channel_cleared") {
        await page.evaluate(() => window.__TEST_STATE__.deltaListener({ kind: "channel_cleared", channel_id: "ch-main" }));
        await events("focus");
      } else if (reason === "hidden") await events("hidden", "visible", "focus");
      else await events("blur", "focus");
      await page.evaluate(() => window.__TEST_STATE__.releaseSnapshot());
      const recovery = reason === "hidden" ? 1 : 0; // Only the new visible read suppressed a focus.
      expect(await snapshots() === before + 2 + recovery && await page.locator("#btn-stop-turn").isHidden()
        && !await page.locator('[data-approval-id="ask-now"]').count(), `${reason}: a failed new read must not revive the old turn`);
    });
  }

  for (const fail of [true, false]) {
    const name = `focus before paint after the first snapshot ${fail ? "fails" : "finishes"}`;
    await windowReturn(name, async () => {
      const before = await snapshots();
      await page.evaluate((fail) => {
        window.__TEST_STATE__.failSnapshot = fail;
        window.__TEST_STATE__.activeTurnsSnapshot = { streams: [], pending_approvals: [] };
      }, fail);
      await events("hidden", "visible");
      await page.evaluate((snap) => { Object.assign(window.__TEST_STATE__, { activeTurnsSnapshot: snap, failSnapshot: false }); }, pending);
      await events("focus");
      expect(await snapshots() === before + 2 && await working(), `${name}: read again and restore the current turn`);
    });
  }
}

async function checkRoomActivity(page, baseUrl) {
  const frames = () => page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
  const snapshot = async (snap, hold = false) => {
    const count = await page.evaluate(({ snap, hold }) => {
      const state = window.__TEST_STATE__;
      state.activeTurnsSnapshot = snap;
      state.holdSnapshot = hold;
      const before = state.counts.bots_active_turns_snapshot || 0;
      window.dispatchEvent(new Event("focus"));
      return before;
    }, { snap, hold });
    await page.waitForFunction((before) => window.__TEST_STATE__.counts.bots_active_turns_snapshot > before, count);
    await frames();
  };

  await stageB2Case(page, baseUrl, "pending requests identify their room and keep answers across updates", async () => {
    const question = { id: "main", channel_id: "ch-main", bot_id: "bot-research", kind: "question", status: "pending",
      questions: [{ id: "when", header: "", question: "언제 시작할까요?", options: [] }] };
    const pending = { streams: [], pending_approvals: [question], background_active: true };
    await snapshot(pending);
    const standing = () => page.evaluate(() => document.getElementById("room-status-text").dataset.standing);
    expect(await standing() === "you", "a pending card alone is not running work");
    await snapshot({ ...pending, discussion_progress: { phase: "opening", completed: 0, total: 2 },
      streams: [{ bot_id: question.bot_id, mood: "waiting", activity: "waiting_approval" }] });
    expect(await standing() === "you", "discussion progress does not turn a waiting room into running work");
    await page.evaluate((question) => {
      const input = document.querySelector('[data-approval-id="main"] input');
      input.focus();
      input.value = "내일";
      input.dispatchEvent(new Event("input"));
      window.__TEST_STATE__.answer = input;
      for (const approval of [
        { ...question, id: "other", channel_id: "ch-design" },
        { ...question, id: "allow", channel_id: "ch-design", kind: "approval", tool: "Read", summary: "안내문" },
        { ...question, id: "unknown", channel_id: "ch-extra", bot_id: "bot-extra", kind: "approval", tool: "Read", summary: "안내문" },
      ]) window.__TEST_STATE__.deltaListener({ kind: "approval_requested", channel_id: approval.channel_id, approval });
    }, question);
    await frames();
    await snapshot(pending);
    const cards = await page.evaluate(() => {
      const answer = window.__TEST_STATE__.answer;
      return { typed: answer.value, focused: document.activeElement === answer,
        shown: [...document.querySelectorAll("#approvals-strip .bots-approval-card")].filter((el) => el.checkVisibility()).map((el) => el.dataset.approvalId).join(),
        main: document.querySelector('[data-approval-id="main"]').innerText,
        lines: [...document.querySelectorAll("#requests-elsewhere .bots-elsewhere-line")].map((el) => el.innerText) };
    });
    expect(cards.focused && cards.typed === "내일", "a snapshot must not move focus or lose a typed answer");
    expect(cards.shown === "main" && cards.main.includes("기획봇") && !cards.main.includes("#"), `only this room's request is a card here: ${JSON.stringify(cards)}`);
    expect(cards.lines.length === 2 && cards.lines[0].includes("#디자인 리뷰 · 요청 2건이 답을 기다림") && cards.lines[0].includes("기획봇")
      && cards.lines[1].includes("#ch-extra · bot-extra"), `each other room is one line that names the room and the bot: ${JSON.stringify(cards.lines)}`);
    await snapshot(pending, true);
    await page.evaluate(() => document.querySelector('[data-approval-id="main"] .bots-btn-primary').click());
    await page.waitForFunction(() => !document.querySelector('[data-approval-id="main"]'));
    await page.evaluate(() => {
      const s = window.__TEST_STATE__;
      s.deltaListener({ kind: "turn_streaming", bot_id: "bot-reviewer", channel_id: "ch-main", mood: "working", live_text: "합류" });
    });
    await frames();
    await page.evaluate(() => window.__TEST_STATE__.releaseSnapshot());
    await frames();
    expect(await page.evaluate(() => window.__TEST_STATE__.resolveCalls[0].approval_id === "main"
      && !document.querySelector('[data-approval-id="main"]') && document.querySelector('[data-approval-id="other"]') !== null
      && document.getElementById("live-stream-text")?.textContent === "합류"), "a stale snapshot must not undo an answer or a newly joined stream");
  }, "&bubbles");

  await stageB2Case(page, baseUrl, "delegation Stop covers both live members and late snapshots", async () => {
    const streams = ["bot-reviewer", "bot-writer"].map((bot_id) => ({ channel_id: "ch-main", bot_id, mood: "working", live_text: bot_id }));
    const running = { streams, pending_approvals: [], background_active: true };
    await snapshot(running);
    expect(await page.evaluate(() => document.querySelectorAll(".bots-live-slot").length === 2
      && document.getElementById("btn-stop-turn").innerText === "분담 전체 중지"), "two active members under a plan are a split, not a discussion");
    await snapshot(running, true);
    await page.evaluate(() => {
      Object.assign(window.__TEST_STATE__, { pendingPeer: {}, deferCancelDelta: true });
      document.getElementById("btn-stop-turn").click();
    });
    await frames();
    await page.evaluate((streams) => {
      const s = window.__TEST_STATE__;
      s.releaseSnapshot();
      for (const stream of streams) s.deltaListener({ ...stream, kind: "turn_streaming", live_text: "늦은 응답" });
    }, streams);
    await frames();
    const stopped = () => page.evaluate(() => document.getElementById("live-stream-banner").hidden && document.getElementById("room-status-text").dataset.standing !== "busy");
    expect(await stopped(), "no peer stream or running work returns after a room Stop");
    const approval = { id: "retry", bot_id: "bot-reviewer", channel_id: "ch-main", status: "pending", kind: "approval", tool: "Read" };
    await snapshot({ streams: [], pending_approvals: [approval], background_active: false });
    expect(await stopped() && await page.evaluate(() => !!document.querySelector('[data-approval-id="retry"]')), "new pending cards survive a stop without reviving the old reply");
    await page.evaluate((approval) => {
      const tell = window.__TEST_STATE__.deltaListener;
      tell({ kind: "approval_resolved", channel_id: "ch-main", approval: { ...approval, status: "cancelled" } });
      // Routines have no human_message. The runtime first sends thinking without any words.
      tell({ kind: "turn_streaming", channel_id: "ch-main", bot_id: approval.bot_id, mood: "working", activity: "thinking" });
    }, approval);
    await frames();
    expect(await page.evaluate(() => !document.querySelector('[data-approval-id="retry"]') && !document.getElementById("live-stream-banner").hidden
      && !document.getElementById("btn-stop-turn").hidden && document.getElementById("btn-stop-turn").innerText === "중지"
      && !document.getElementById("btn-stop-turn").disabled), "a routine after the split has its own Stop and no cancelled request");
    await snapshot({ ...running, discussion_progress: { phase: "opening", completed: 1, total: 2 } });
    expect(await page.evaluate(() => !document.getElementById("room-discussion-progress").hidden
      && document.getElementById("btn-stop-turn").innerText === "토론 중지"), "new discussion progress after a split has its own Stop");
    await page.evaluate(() => document.getElementById("btn-stop-turn").click());
    await frames();
    await snapshot({ streams: [{ ...streams[1], live_text: "다시 시작" }], background_active: true });
    expect(await page.evaluate(() => document.getElementById("live-stream-text")?.textContent === "다시 시작"
      && document.getElementById("btn-stop-turn").innerText === "중지"), "a snapshot requested after Stop can join a new turn without a human message");
    await snapshot({ streams: [], pending_approvals: [], background_active: false });
    expect(await stopped() && await page.evaluate(() => document.getElementById("btn-stop-turn").hidden), "an authoritative idle snapshot clears the last Stop");
  }, "&delegation");

  for (const [when, empty] of [["before", false], ["before", true], ["during", false], ["during", true]]) {
    const overlap = `${empty ? "empty" : "live"} snapshot requested ${when} Stop`;
    await stageB2Case(page, baseUrl, `Antigravity ignores an overlapping ${overlap}`, async () => {
      const stream = { channel_id: "ch-main", bot_id: "bot-research", mood: "working" };
      const peer = { ...stream, bot_id: "bot-reviewer", live_text: "동료 응답" };
      const approval = { id: "peer", bot_id: "bot-writer", channel_id: "ch-main", status: "pending", kind: "approval", tool: "Read" };
      const stale = { streams: empty ? [] : [{ ...stream, live_text: "이전 상태" }, peer], pending_approvals: [approval] };
      const stop = page.locator("#btn-stop-turn");
      const banner = page.locator("#live-stream-banner");
      await snapshot({ streams: [{ ...stream, live_text: "중지 전" }] });
      if (when === "before") await snapshot(stale, true);
      await page.evaluate(() => {
        Object.assign(window.__TEST_STATE__, { pendingPeer: {}, antigravityStillRunning: true, holdCancel: true });
      });
      await stop.click();
      await page.waitForFunction(() => !!window.__TEST_STATE__.releaseCancel);
      if (when === "before") {
        await page.evaluate(() => window.__TEST_STATE__.releaseSnapshot());
        await frames();
      } else {
        await snapshot(stale);
      }
      expect(await stop.isVisible() && await stop.isDisabled() && (await banner.textContent()).includes("중지 전"),
        `${overlap} must not replace the pending turn`);
      expect(await page.locator('[data-approval-id="peer"]').isVisible() && (empty || (await banner.textContent()).includes(peer.live_text)),
        `${overlap} must still update other bots and approvals`);
      if (!empty) await snapshot({ streams: [stream, { ...peer, live_text: "동료 응답 계속" }] }, true);
      await page.evaluate(() => window.__TEST_STATE__.releaseCancel());
      await frames();
      if (!empty) {
        await page.evaluate(() => window.__TEST_STATE__.releaseSnapshot());
        await frames();
        expect((await banner.textContent()).includes("동료 응답 계속"), `Stop must not discard a later peer update after the ${overlap}`);
      }
      await page.evaluate((stream) => {
        const tell = window.__TEST_STATE__.deltaListener;
        tell({ ...stream, kind: "turn_streaming", activity: "thinking" });
        tell({ ...stream, kind: "turn_streaming", live_text: "늦은 응답" });
      }, stream);
      await frames();
      expect(await stop.isVisible() && await stop.isDisabled() && await stop.getAttribute("aria-busy") === "true",
        `${overlap} must keep Stop pending until the real finish`);
      expect(empty ? await streamIsGone(banner) : await banner.locator(".bots-live-slot").count() === 1 && (await banner.textContent()).includes(peer.live_text),
        `${overlap} must not bring back the cancelled reply`);
      await page.evaluate((stream) => window.__TEST_STATE__.deltaListener({ ...stream, kind: "bot_mood", mood: "idle" }), stream);
      await frames();
      await snapshot({ streams: [{ ...stream, live_text: "새 작업" }] });
      expect(await stop.isVisible() && await stop.isEnabled() && (await banner.textContent()).includes("새 작업"),
        `a fresh routine must resume after finish despite the ${overlap}`);
    }, "&delegation&past&antigravity-chair");
  }

  await stageB2Case(page, baseUrl, "+1 round resumes a peer but not a stopping Antigravity bot", async () => {
    const stream = { channel_id: "ch-main", bot_id: "bot-research", mood: "working" };
    const peer = { ...stream, bot_id: "bot-reviewer" };
    await page.locator('.bots-item[data-bot-id="bot-reviewer"]').click();
    await snapshot({ streams: [{ ...stream, stopping: true }] });
    await page.evaluate((peer) => {
      window.__TEST_STATE__.holdRound = true;
      window.__TEST_STATE__.deltaListener({ ...peer, kind: "turn_cancelled", mood: "idle" });
    }, peer);
    await frames();
    await page.locator("#btn-more-round").click();
    await page.waitForFunction(() => !!window.__TEST_STATE__.releaseRound);
    await page.evaluate(({ stream, peer }) => {
      const tell = window.__TEST_STATE__.deltaListener;
      tell({ ...peer, kind: "turn_streaming", live_text: "동료 응답" });
      tell({ ...stream, kind: "turn_streaming", live_text: "늦은 응답" });
    }, { stream, peer });
    await frames();
    const banner = page.locator("#live-stream-banner");
    expect(await banner.locator(".bots-live-slot").count() === 1 && (await banner.textContent()).includes("동료 응답"),
      "+1 round must show only the resumed peer, not the cancelled reply of the unselected bot");
    await page.evaluate(() => window.__TEST_STATE__.releaseRound());
  }, "&discussion&antigravity-chair");

  await stageB2Case(page, baseUrl, "Antigravity stays busy without a reply across focus and room changes until finish", async () => {
    const stream = { channel_id: "ch-main", bot_id: "bot-research", mood: "working" };
    const stopping = { channel_id: "ch-main", streams: [{ ...stream, stopping: true }], background_active: true };
    const stop = page.locator("#btn-stop-turn");
    const mood = page.locator('#bots-list [data-bot-id="bot-research"] [data-mood]');
    const banner = page.locator("#live-stream-banner");
    const expectStopping = async (when) => {
      expect(await mood.getAttribute("data-mood") === "working" && await stop.isVisible() && await stop.isDisabled()
        && await stop.getAttribute("aria-busy") === "true", `Antigravity must stay working with Stop pending ${when}`);
      expect(await streamIsGone(banner), `no cancelled text or activity may return ${when}`);
    };
    await snapshot({ streams: [{ ...stream, live_text: "이전 응답" }] });
    await page.evaluate(() => { Object.assign(window.__TEST_STATE__, { pendingPeer: {}, antigravityStillRunning: true }); });
    await stop.click();
    await snapshot(stopping);
    await page.evaluate((stream) => {
      const tell = window.__TEST_STATE__.deltaListener;
      tell({ ...stream, kind: "turn_streaming", activity: "thinking" });
      tell({ ...stream, kind: "turn_streaming", live_text: "늦은 응답" });
    }, stream);
    await frames();
    await expectStopping("after focus");
    await page.locator('.bots-channel-btn[data-channel-id="ch-design"]').click();
    expect(await stop.isHidden(), "a different room must not own the pending Stop");
    await page.locator('.bots-channel-btn[data-channel-id="ch-main"]').click();
    await frames();
    await expectStopping("after switching back");
    await page.evaluate((stream) => window.__TEST_STATE__.deltaListener({ ...stream, kind: "bot_mood", mood: "idle" }), stream);
    await frames();
    expect(await stop.isHidden() && await mood.getAttribute("data-mood") === "idle", "the real finish clears the pending Stop");
    await snapshot({ streams: [{ ...stream, live_text: "새 응답" }] });
    expect(await stop.isVisible() && await stop.isEnabled() && (await banner.textContent()).includes("새 응답"), "a new routine can start after finish");
    for (const kind of ["human_message", "queued_turn_started"]) {
      await snapshot(stopping);
      await page.evaluate(({ stream, kind }) => {
        const tell = window.__TEST_STATE__.deltaListener;
        const peer = { channel_id: stream.channel_id, bot_id: "bot-reviewer" };
        tell({ ...peer, kind: "turn_cancelled", mood: "idle" });
        tell({ ...peer, kind, mood: kind === "queued_turn_started" ? "working" : null });
        tell({ ...peer, kind: "turn_streaming", mood: "working", live_text: "동료 응답" });
        tell({ ...stream, kind: "turn_streaming", activity: "thinking" });
      }, { stream, kind });
      await frames();
      await page.evaluate((stream) => window.__TEST_STATE__.deltaListener({ ...stream, kind: "turn_streaming", live_text: "늦은 응답" }), stream);
      await frames();
      expect(await stop.isVisible() && await stop.isDisabled() && await banner.locator(".bots-live-slot").count() === 1
        && (await banner.textContent()).includes("동료 응답"), `${kind} must restart only its recipient, not the stopping bot in the same room`);
      await snapshot({ streams: [{ ...stream, live_text: "다음 작업" }] });
      expect(await stop.isVisible() && await stop.isEnabled() && (await banner.textContent()).includes("다음 작업"),
        `a fresh live snapshot after ${kind} must enable Stop even without an idle event`);
    }
    await snapshot(stopping);
    await expectStopping("when joining a cancellation");
    await snapshot({ streams: [] });
    expect(await stop.isHidden() && await mood.getAttribute("data-mood") === "idle", "an empty snapshot also clears the pending Stop");
    await snapshot(stopping, true);
    await page.evaluate((stream) => window.__TEST_STATE__.deltaListener({ ...stream, channel_id: "ch-design", kind: "turn_streaming", live_text: "새 작업" }), stream);
    await frames();
    await page.evaluate(() => window.__TEST_STATE__.releaseSnapshot());
    await frames();
    expect(await stop.isHidden() && await mood.getAttribute("data-mood") === "working", "a late stopping snapshot cannot reclaim the bot from another room");
  }, "&delegation&past&antigravity-chair");

  await stageB2Case(page, baseUrl, "Codex status is separate from a live answer without redrawing other controls", async () => {
    const marker = '::browser-complete{title="Checked browser availability"}';
    const stream = async (text, bot = "bot-reviewer") => {
      await page.evaluate(({ text, bot }) => window.__TEST_STATE__.deltaListener({
        kind: "turn_streaming", channel_id: "ch-main", bot_id: bot, mood: "working", live_text: text,
      }), { text, bot });
      await frames();
    };
    await stream("일반 답변");
    await page.evaluate(() => {
      const state = window.__TEST_STATE__;
      state.words = document.getElementById("live-stream-text");
      state.approval = document.querySelector(".bots-approval-card");
      state.mutations = 0;
      const observer = new MutationObserver((records) => { state.mutations += records.length; });
      for (const id of ["bots-rail", "bot-card", "approvals-strip", "discussion-cost", "shared-settings-list"]) {
        observer.observe(document.getElementById(id), { childList: true, attributes: true, subtree: true, characterData: true });
      }
    });
    for (const literal of [marker.slice(0, -1), `예시: ${marker}`, `${marker} 설명`, `> ${marker}`, `\`${marker}\``, `\`\`\`\n${marker}\n\`\`\``, `~~~\n${marker}`]) {
      await stream(literal);
      expect(await page.evaluate(() => document.getElementById("live-stream-text").textContent.includes("::browser-complete")
        && !document.querySelector(".bots-live-slot details")), `keep literal text: ${literal}`);
    }
    await stream(marker);
    expect(await page.evaluate(() => document.querySelector(".bots-live-slot .bots-live-line").offsetHeight > 0), "a bubble that holds only a status keeps its dots");
    await stream(`시작\n${marker}`);
    await page.evaluate(() => {
      const details = document.querySelector(".bots-live-slot details");
      if (details) details.open = true;
    });
    await stream(`시작\n${marker}\n계속`);
    const result = await page.evaluate(() => {
      const details = document.querySelector(".bots-live-slot details");
      const s = window.__TEST_STATE__;
      return { stable: s.words === document.getElementById("live-stream-text"), text: s.words.textContent, mutations: s.mutations,
        approval: s.approval?.isConnected && s.approval.getClientRects().length && s.approval.querySelectorAll("button").length === 3,
        title: details?.querySelector("summary")?.textContent, open: details?.open, raw: details?.textContent };
    });
    expect(result.stable && result.text.includes("시작") && result.text.includes("계속") && !result.text.includes("::browser-complete")
      && result.open && result.title.includes("Checked browser availability") && result.raw.includes(marker), `live status and answer: ${JSON.stringify(result)}`);
    expect(result.mutations === 0, `text-only updates changed unrelated controls ${result.mutations} times`);
    expect(result.approval, "the pending approval stays expanded with all its actions while another bot streams");
    await stream(marker, "bot-research");
    expect(await page.evaluate(() => document.querySelector('[data-stream-bot-id="bot-research"] .bots-msg-text').textContent.includes("::browser-complete")), "other providers keep the text");
    await page.evaluate((text) => {
      for (const [seq, kind, sender_id] of [[21, "human", "person"], [22, "bot", "bot-reviewer"]]) {
        window.__TEST_STATE__.deltaListener({ kind: kind === "human" ? "human_message" : "turn_completed", bot_id: sender_id, channel_id: "ch-main",
          message: { seq, kind, sender_id, channel_id: "ch-main", text, created_at_ms: Date.now() } });
      }
    }, marker);
    await frames();
    expect(await page.evaluate(() => [21, 22].every((seq) => document.querySelector(`[data-seq="${seq}"] .bots-msg-text`)?.textContent.includes("::browser-complete"))), "human and completed content stays intact");
  }, "&delegation");
}

/* What each bot is at is said in the same words by the list, the room's sentence, the bubble and the faces, and blue is
 * kept for what waits for the person. */
async function checkBotsAtWork(page, baseUrl) {
  const frames = () => page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
  const tell = async (...events) => {
    await page.evaluate((events) => {
      for (const ev of events) window.__TEST_STATE__.deltaListener({ channel_id: "ch-main", ...ev });
    }, events);
    await frames();
  };
  const turn = (bot_id, activity, more) => ({ kind: "turn_streaming", bot_id, mood: "working", activity, ...more });
  // After a stop only a turn that starts afresh, by thinking, is taken for a new one.
  const starts = (bot_id, activity, more) => [turn(bot_id, "thinking", more), turn(bot_id, activity, more)];
  const asks = (id, bot_id, kind) => ({
    id, bot_id, channel_id: "ch-main", kind, status: "pending", tool: kind === "question" ? "" : "Read", summary: "안내문", created_at_ms: Date.now(),
    questions: kind === "question" ? [{ id: "when", header: "", question: "언제 시작할까요?", options: [] }] : [],
  });
  const asked = (card) => ({ kind: "approval_requested", bot_id: card.bot_id, mood: "waiting", approval: card });
  const answered = (card, status) => ({ kind: "approval_resolved", bot_id: card.bot_id, approval: { ...card, status } });
  const setLocale = async (locale) => {
    await page.evaluate((locale) => {
      window.__TEST_STATE__.settings.locale = locale;
      window.__TEST_STATE__.settingsListener({ payload: { keys: ["locale"] } });
    }, locale);
    await page.locator(`html[lang="${locale}"]`).waitFor();
    await frames();
  };
  const room = () => page.locator("#room-status-text").evaluate((line) => `${line.dataset.standing}: ${line.textContent}`);
  const inList = (id) => page.locator(`#bots-list [data-bot-id="${id}"]`).evaluate((row) =>
    [row.dataset.standing, row.querySelector(".bots-item-sub").textContent, row.querySelector(".bot-avatar").dataset.mood].join(" | "));
  const inBubble = (id) => page.locator(`#live-stream-banner [data-stream-bot-id="${id}"]`).evaluate((slot) =>
    [slot.querySelector(".bots-live-activity").textContent, slot.querySelector(".bot-avatar").dataset.mood].join(" | "));
  const same = (got, want, what) => expect(got === want, `${what}: ${JSON.stringify(got)}, not ${JSON.stringify(want)}`);
  const scene = "&delegation&past";

  await stageB2Case(page, baseUrl, "standing: one bot's turn is told alike everywhere, and its request in blue", async () => {
    same(await inList("bot-writer"), "rest | 결과를 문서로 정리합니다. | idle", "a bot at rest says what it is for");
    same(await room(), "rest: ", "a room at rest leaves the line to its topic");
    expect(await page.locator("#room-topic").innerText() === "베타 공개 준비", "the topic stands on the room's line");

    await tell(turn("bot-writer"));
    same(await inList("bot-writer"), "busy | 답하는 중 | working", "a turn that has not said what it is at");
    await tell(turn("bot-writer", "reading_file", { activity_target: "notes.md" }));
    same(await inList("bot-writer"), "busy | 파일 읽는 중 | working", "the list says what it is at");
    same(await room(), "busy: 문서봇이 파일 읽는 중", "the room says who is at what");
    same(await inBubble("bot-writer"), "파일 읽는 중 · notes.md | working", "the bubble adds on what");

    const card = asks("when", "bot-writer", "question");
    await tell(turn("bot-writer", "waiting_approval"), asked(card));
    same(await inList("bot-writer"), "you | 답을 기다림 | waiting", "a question in the list");
    same(await room(), "you: 문서봇이 답을 기다림", "a question in the room's line");
    same(await inBubble("bot-writer"), "답을 기다림 | waiting", "a question in its bubble");
    const blue = await page.evaluate(() => {
      const probe = document.body.appendChild(document.createElement("i"));
      probe.style.color = "var(--signal-you-ink)";
      const you = getComputedStyle(probe).color;
      probe.remove();
      return [...document.querySelectorAll("#bots-list .bots-item")].filter((row) => getComputedStyle(row.querySelector(".bots-item-sub")).color === you).map((row) => row.dataset.botId);
    });
    same(blue.join(), "bot-writer", "only a bot that waits for the person is blue in the list");

    await tell(asked(asks("read", "studio", "approval")));
    same(await inList("studio"), "you | 승인을 기다림 | waiting", "an approval in the list");
    same(await room(), "you: 요청 2건이 답을 기다림", "two requests are counted");
    await tell(answered(asks("read", "studio", "approval"), "allowed"), { kind: "turn_cancelled", bot_id: "studio", mood: "idle" });

    // The answer arrives without a mood: nothing asks any more, though the turn has not said its next word.
    await tell(answered(card, "answered"));
    same(await inList("bot-writer"), "busy | 답하는 중 | working", "an answered bot is at work again in the list");
    same(await room(), "busy: 문서봇이 답하는 중", "an answered bot is at work again in the room's line");
    same(await inBubble("bot-writer"), " | working", "an answered bot's bubble asks for nothing");

    await tell(turn("studio", "thinking"));
    same(await room(), "busy: 2명이 답하는 중", "two at work are counted");
    await tell({ kind: "turn_failed", bot_id: "bot-writer", mood: "failed" }, { kind: "turn_cancelled", bot_id: "studio", mood: "idle" });
    same(await inList("bot-writer"), "failed | 마지막 답 실패 | failed", "a failed turn stays in the list");
    same(await room(), "rest: ", "a failed turn is not running work");
  }, scene);

  await stageB2Case(page, baseUrl, "standing: work in another room names it, and a hold comes after the work", async () => {
    await tell(turn("bot-qa", "searching", { channel_id: "ch-design" }));
    same(await inList("bot-qa"), "busy | 검색 중 · #디자인 리뷰 | working", "work in another room names the room");
    same(await room(), "rest: ", "this room does not tell another room's work");
    expect(await page.locator('#room-members [data-bot-id="bot-qa"] .bot-avatar').getAttribute("data-mood") === "idle", "the room's own list tells only this room's work");
    await tell({ kind: "turn_cancelled", bot_id: "bot-qa", channel_id: "ch-design", mood: "idle" });

    const held = "bot-research";
    await openCard(page, held);
    const hold = async (on) => {
      await page.locator("#btn-take-control").click();
      await page.waitForFunction((on) => document.getElementById("btn-take-control").getAttribute("aria-pressed") === String(on), on);
    };
    await tell(turn(held, "searching"), asked(asks("read", held, "approval")));
    await hold(true);
    same(await inList(held), "held | 직접 제어 중 | idle", "taking a bot in hand closes what it asked");
    same(await room(), "rest: ", "and the room waits for nobody");
    expect(await page.locator("#approvals-strip").isHidden(), "and no card is left to press");
    await page.fill("#composer-input", "@");
    expect(await page.locator(`#mention-popup [data-bot-id="${held}"] .bots-mention-mood`).getAttribute("data-mood") === "idle", "nor does the @ list say it asks");
    await page.fill("#composer-input", "");
    await tell({ kind: "turn_completed", bot_id: held, mood: "responded" });
    same(await inList(held), "held | 직접 제어 중 | idle", "a held bot at rest");
    await tell(turn(held, "searching"));
    same(await inList(held), "busy | 검색 중 | working", "a routine still runs while its bot is held");
    await tell({ kind: "bot_updated", bot_id: held, mood: "idle" });
    await hold(false);
    same(await inList(held), "busy | 검색 중 | working", "saving a bot or letting go of it ends no turn");
    same(await room(), "busy: 기획봇이 검색 중", "nor in the room's line");
    await tell({ kind: "turn_completed", bot_id: held, mood: "responded" });
    expect((await inList(held)).startsWith("rest | "), "a hold let go of leaves no word behind");

    // The room is entered: its name leaves the list at once, before anything is read.
    await tell(...starts("bot-qa", "searching", { channel_id: "ch-design" }));
    await page.evaluate(() => { window.__TEST_STATE__.holdSnapshot = true; });
    await page.click('.bots-channel-btn[data-channel-id="ch-design"]');
    same(await inList("bot-qa"), "busy | 검색 중 | working", "in its own room the list does not name it");
    same(await room(), "busy: 검수봇이 검색 중", "the room that is entered tells its work");
  }, scene);

  await stageB2Case(page, baseUrl, "a request stands right over the message box and says until when it waits", async () => {
    const card = asks("when", "bot-writer", "question");
    await tell(turn("bot-writer", "waiting_approval"), asked(card));
    const clock = (ms) => page.evaluate((ms) => new Intl.DateTimeFormat("ko", { hour: "numeric", minute: "2-digit" }).format(ms), ms);
    const until = page.locator('[data-approval-id="when"] .bots-request-until');
    same(await until.textContent(), `${await clock(card.created_at_ms + 300_000)}까지 기다립니다`, "the clock time the backend stops waiting at");
    expect(await page.evaluate(() => {
      const strip = document.getElementById("approvals-strip");
      return strip.nextElementSibling.id === "composer-form" && strip.getBoundingClientRect().top >= document.getElementById("transcript-viewport").getBoundingClientRect().bottom - 1;
    }), "nothing stands between the request and the box");

    // Another room's request: one line that says who, what and until when. Answering it leaves the person where they are.
    const other = { ...asks("read", "bot-qa", "approval"), channel_id: "ch-design" };
    await tell({ ...asked(other), channel_id: "ch-design" });
    const line = page.locator("#requests-elsewhere .bots-elsewhere-line");
    const parts = await line.locator("strong, span").allTextContents();
    same(parts.join(" | "), `#디자인 리뷰 · 검수봇이 승인을 기다림 | 안내문 | ${await clock(other.created_at_ms + 300_000)}까지 기다립니다`, "one line for the other room");
    same(await room(), "you: 문서봇이 답을 기다림", "this room's sentence is its own");
    const here = page.locator('[data-approval-id="read"]');
    expect(await here.isHidden(), "the other room's card is not here yet");
    await page.fill("#composer-input", "쓰던 글");
    await line.getByRole("button", { name: "여기서 답하기", exact: true }).click();
    expect(await here.isVisible() && await line.count() === 0 && await here.evaluate((node) => node === document.activeElement), "asked for, its card is here and has the keyboard, and a key still held presses none of its buttons");
    expect((await here.locator(".bots-request-title").textContent()).startsWith("#디자인 리뷰"), "and says which room it is of");
    await here.getByRole("button", { name: "허용", exact: true }).click();
    await here.waitFor({ state: "detached" });
    const answer = await page.evaluate(() => window.__TEST_STATE__.resolveCalls.at(-1));
    expect(answer.approval_id === "read" && answer.decision === "allow" && answer.hand === "person", `the answer goes to that request: ${JSON.stringify(answer)}`);
    expect(await page.locator('.bots-channel-btn[aria-current="true"]').getAttribute("data-channel-id") === "ch-main" && await page.inputValue("#composer-input") === "쓰던 글", "the room and the message being written stay");

    // Or the person goes there.
    await tell({ ...asked({ ...other, id: "read-2" }), channel_id: "ch-design" });
    await line.getByRole("button", { name: "방으로 가기", exact: true }).click();
    await page.locator('.bots-channel-btn[data-channel-id="ch-design"][aria-current="true"]').waitFor();
    await page.locator('[data-approval-id="read-2"]:focus').waitFor();
    expect(await page.locator('[data-approval-id="read-2"]').isVisible() && (await line.locator("strong").textContent()).startsWith("#ch-main · 문서봇"), `in its room the request is a card, and the room left behind is the line: ${await line.allTextContents()}`);
  }, scene);

  await stageB2Case(page, baseUrl, "a bot's card: a press opens it, a press puts it away, and its blue words lead to the request", async () => {
    const row = page.locator('#bots-list .bots-item[data-bot-id="bot-writer"]');
    const card = page.locator("#bots-inspector");
    expect(await card.isHidden() && await row.getAttribute("aria-expanded") === "false", "the talk has the window to itself");
    await row.click();
    expect(await card.isVisible() && await row.getAttribute("aria-expanded") === "true", "a press opens the card");
    const said = await page.evaluate(() => Object.fromEntries(["active-bot-name", "active-bot-state", "active-bot-summary", "active-bot-model", "active-bot-account", "yolo-help", "take-help", "btn-toggle-yolo", "btn-take-control"]
      .map((id) => [id, document.getElementById(id).innerText.trim()])));
    expect(Object.values(said).every(Boolean) && said["active-bot-name"] === "문서봇" && said["active-bot-state"] === "대기 중" && said["btn-toggle-yolo"] === "꺼짐" && said["btn-take-control"] === "꺼짐",
      `what a person can know and set of a bot is on it: ${JSON.stringify(said)}`);
    await row.click();
    expect(await card.isHidden() && await row.getAttribute("aria-expanded") === "false", "a second press puts it away");
    await row.click();
    await page.locator('#bots-list .bots-item[data-bot-id="studio"]').click();
    expect(await card.isVisible() && await row.getAttribute("aria-expanded") === "false" && await page.locator('#bots-list .bots-item[aria-expanded="true"]').getAttribute("data-bot-id") === "studio", "another bot's row changes whose card it is");
    await page.click("#btn-close-card");
    expect(await card.isHidden() && await page.evaluate(() => document.activeElement.dataset.botId) === "studio", "✕ puts it away and gives the keyboard back to the row");

    // The card's own @.
    await openCard(page, "bot-writer");
    await page.click("#btn-ask-this-bot");
    expect(await page.inputValue("#composer-input") === "@문서봇 " && await page.locator("#discussion-cost").innerText() === "@문서봇만 응답 · 1턴", "the card's @ asks this bot alone");
    await page.fill("#composer-input", "");

    // What it waits for is a press away, even in another room.
    const other = { ...asks("when", "bot-writer", "question"), channel_id: "ch-design" };
    await tell({ ...asked(other), channel_id: "ch-design" });
    const go = page.locator("#active-bot-state").getByRole("button", { name: "답을 기다림 · #디자인 리뷰", exact: true });
    await go.click();
    await page.locator('.bots-channel-btn[data-channel-id="ch-design"][aria-current="true"]').waitFor();
    expect(await page.locator('[data-approval-id="when"]').evaluate((node) => node.checkVisibility() && node.contains(document.activeElement)), "the words lead to the request");
    await tell({ ...answered(other, "answered"), channel_id: "ch-design" });
    expect(await page.locator("#active-bot-state button").count() === 0, "with nothing to answer they are words again");

    // A switch that did not take says so on the card, where the press was.
    await page.evaluate(() => {
      const bridge = window.__BOTS_BRIDGE__, ask = bridge.invoke;
      bridge.invoke = (cmd, args, options) => cmd === "bots_set_yolo" ? new Promise((_, refuse) => { window.__REFUSE__ = () => refuse("fixture refused"); }) : ask(cmd, args, options);
    });
    await page.click("#btn-toggle-yolo");
    await page.evaluate(() => window.__REFUSE__());
    await page.locator("#card-error").waitFor();
    expect(await page.locator("#btn-toggle-yolo").getAttribute("aria-pressed") === "false" && (await page.locator("#card-error").textContent()).trim() !== "", "a refused switch stays off and says why");
    await page.locator('#bots-list .bots-item[data-bot-id="studio"]').click();
    expect(await page.locator("#card-error").isHidden(), "the reason leaves with the bot it was about");
    await page.click("#btn-toggle-yolo");
    await row.click();
    await page.evaluate(() => window.__REFUSE__());
    await page.locator("#last-compile-info").filter({ hasText: /^Studio Bot · / }).waitFor();
    expect(await page.locator("#card-error").isHidden(), "a reason that comes late is told by its bot's name, not on another bot's card");
  }, scene);

  await stageB2Case(page, baseUrl, "the room list says the last thing said, and what a room waits for or does", async () => {
    const rowOf = (id) => page.locator(`.bots-channel-btn[data-channel-id="${id}"]`);
    const line = async (id) => `${await rowOf(id).getAttribute("data-standing")}: ${await rowOf(id).locator(".bots-item-sub").textContent()}`;
    const at = await page.evaluate(() => window.__TEST_STATE__.bootstrap.last_lines["ch-design"].created_at_ms);
    const said = (seq, sender_id, text) => ({ seq, channel_id: "ch-design", sender_id, kind: sender_id === "person" ? "human" : "bot", text, created_at_ms: at, reply_to_seq: null });

    // Rooms the window has not opened yet: their last lines come with the first answer from the backend.
    same(await line("ch-design"), "rest: 디자이너: 여백을 넓혔어요. 첫 화면", "a room not opened since the window opened, in plain words");
    same(await line("ch-3f9a7c10"), "rest: 아직 대화가 없습니다", "a room with no talk says so");
    same(await rowOf("ch-design").locator(".bots-channel-time").textContent(), await page.evaluate((at) => new Intl.DateTimeFormat("ko", { hour: "numeric", minute: "2-digit" }).format(at), at), "and when");
    expect(await rowOf("ch-main").locator(".bot-avatar").count() === 4, "a room of five bots shows four faces");
    expect(await page.locator('[data-channel-edit="ch-design"]').isVisible() && await page.locator('[data-channel-delete="ch-design"]').isVisible(), "the pencil and the bin are always there");

    // Words change in place: the row under the pointer is the row that is pressed.
    await rowOf("ch-design").evaluate((row) => { window.__ROW__ = row; });
    await tell({ kind: "human_message", channel_id: "ch-design", message: said(41, "person", "고마워요") });
    same(await line("ch-design"), "rest: 나: 고마워요", "what is said next");
    await tell({ ...turn("bot-reviewer", "searching"), channel_id: "ch-design" });
    same(await line("ch-design"), "busy: 디자이너가 검색 중", "work in a room not open");
    const card = { ...asks("when", "bot-reviewer", "question"), channel_id: "ch-design" };
    await tell({ ...asked(card), channel_id: "ch-design" });
    same(await line("ch-design"), "you: 디자이너가 답을 기다림", "a request comes first");
    expect(await rowOf("ch-design").evaluate((row) => row === window.__ROW__), "the row was never drawn again");
    await tell({ ...answered(card, "answered"), channel_id: "ch-design" }, { kind: "turn_completed", bot_id: "bot-reviewer", channel_id: "ch-design", mood: "responded", message: said(42, "bot-reviewer", "끝냈어요") });
    same(await line("ch-design"), "rest: 디자이너: 끝냈어요", "and the answer closes it");
  }, `${scene}&last-said`);

  await stageB2Case(page, baseUrl, "a new room says what it can do, and a press only gets the message ready", async () => {
    await page.evaluate(() => { window.__TEST_STATE__.clearedChannels = new Set(["ch-main"]); });
    await tell({ kind: "channel_cleared" });
    const guide = page.locator("#transcript-empty");
    await guide.waitFor();
    const start = (way) => guide.locator(`[data-start="${way}"]`);
    const seen = () => page.evaluate(() => [document.querySelector('#ask-choice [aria-checked="true"]').textContent.trim(), document.getElementById("composer-input").value, document.getElementById("btn-send").textContent.trim()].join(" | "));
    same((await guide.locator("[data-start] strong").allTextContents()).join(), "모두에게 묻기,주제 토론,일 나눠 맡기기,한 봇과 이야기", "four things a room can do");
    expect((await start("discuss").innerText()).includes("IDE에 초안으로"), "that a conclusion can go to the IDE is said here");
    await start("everyone").click();
    same(await seen(), "모두에게 |  | 모두에게 전송", "ask everyone");
    await start("discuss").click();
    same(await seen(), "주제 토론 |  | 토론 시작", "discuss");
    await start("split").click();
    same(await seen(), "자동 | 나눠서 맡아 줘:  | 전송", "split the work");
    await page.fill("#composer-input", "내가 쓴 글");
    await start("split").click();
    same(await seen(), "자동 | 내가 쓴 글 | 전송", "what the person wrote is not written over");
    await page.fill("#composer-input", "");
    await start("one").click();
    await page.locator("#mention-popup").getByRole("option").first().waitFor();
    expect(await page.evaluate(() => (window.__TEST_STATE__.counts.bots_send_message ?? 0)) === 0, "not one press sent anything");
    await page.keyboard.press("Escape");
    await page.click('.bots-channel-btn[data-channel-id="ch-design"]');
    await page.evaluate(() => { window.__TEST_STATE__.clearedChannels.add("ch-design"); });
    await tell({ kind: "channel_cleared", channel_id: "ch-design" });
    await guide.waitFor();
    same(await page.locator("#room-start-title").textContent(), "디자이너에게 첫 말을 건네 보세요", "a room of one bot names it");
    expect(await page.locator("#room-start-list").isHidden() && await page.locator("#room-start-how").isHidden(), "and has nothing to choose");
  }, scene);

  await stageB2Case(page, baseUrl, "the faces in the bar open the room's bots, one box at a time", async () => {
    const roster = page.locator("#room-roster");
    const usage = page.locator("#room-details");
    const open = (box) => box.evaluate((node) => node.open);
    await page.click("#btn-room-members");
    expect(await open(roster) && await page.locator("#room-members > li").count() === 5, "the bots of the room, all five");
    await usage.locator("summary").click();
    expect(await open(usage) && !await open(roster), "the usage takes its place");
    await page.keyboard.press("Escape");
    expect(!await open(usage) && await usage.locator("summary").evaluate((node) => node === document.activeElement), "Escape closes it and keeps the keyboard there");
    await page.click("#btn-room-members");
    await page.click("#composer-input");
    expect(!await open(roster), "a press elsewhere closes it");
    await page.click("#btn-room-members");
    await page.click("#btn-edit-members");
    expect(await page.locator("#room-modal").isVisible(), "the bots are put in and taken out in the room's settings");
  }, scene);

  await stageB2Case(page, baseUrl, "standing: a room at rest with no topic says who answers there", async () => {
    same(await room(), "rest: 진행자 기획봇", "the chair of a room of two");
    await tell(turn("bot-reviewer", "searching"));
    same(await room(), "busy: 디자이너가 검색 중", "work takes the line");
    await tell({ kind: "turn_cancelled", bot_id: "bot-reviewer", channel_id: "ch-main", mood: "idle" });
    same(await room(), "rest: 진행자 기획봇", "and gives it back");
    await page.click('.bots-channel-btn[data-channel-id="ch-design"]');
    await page.waitForFunction(() => document.getElementById("room-status-text").textContent === "디자이너");
    same(await room(), "rest: 디자이너", "the only bot of a room");
  }, "&main-members");

  await stageB2Case(page, baseUrl, "standing: every language says it in its own words, and the line keeps its height", async () => {
    const card = asks("when", "bot-writer", "question");
    const tall = () => page.locator("#room-bar").evaluate((bar) => bar.offsetHeight);
    const was = page.viewportSize();
    try {
      for (const width of [1440, 760, 560, 480, 420, 320]) {
        await page.setViewportSize({ width, height: 900 });
        await frames();
        const rest = await tall();
        await tell(...starts("bot-writer", "searching"));
        same(await room(), "busy: 문서봇이 검색 중", `a turn is on in a ${width}px window`);
        const busy = await tall();
        await tell(asked(card));
        const waits = await tall();
        await tell({ kind: "discussion_progress", discussion_phase: "rebuttal", discussion_completed: 1, discussion_total: 2 });
        const line = await page.locator("#room-status-text").evaluate((line) => ({
          fits: line.clientWidth > 0 && line.scrollWidth <= line.clientWidth, text: line.textContent, standing: line.dataset.standing,
          px: [line.clientWidth, line.scrollWidth, line.getBoundingClientRect().width, line.parentElement.getBoundingClientRect().width],
        }));
        expect(line.fits, `a request is read whole beside a discussion in a ${width}px window: ${JSON.stringify(line)}`);
        await tell({ kind: "discussion_progress", discussion_phase: "done" }, answered(card, "answered"), { kind: "turn_cancelled", bot_id: "bot-writer", mood: "idle" });
        expect(rest === busy && busy === waits, `the talk does not jump in a ${width}px window: ${[rest, busy, waits]}`);
        expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `nothing runs off a ${width}px window`);
      }
    } finally {
      await page.setViewportSize(was);
    }
    await tell(...starts("bot-writer", "searching"));
    for (const locale of ["en", "ja", "zh", "es"]) {
      await setLocale(locale);
      const words = await catalogWords(locale);
      const searching = words["bots.activitySearching"];
      same(await room(), `busy: ${formatCatalog(words, "bots.roomOne", { name: "문서봇", doing: searching })}`, `the room's line in ${locale}`);
      same(await inList("bot-writer"), `busy | ${searching} | working`, `the list in ${locale}`);
    }
    await setLocale("ko");
  }, scene);

  await stageB2Case(page, baseUrl, "the room's line tells the work it gave the IDE while its bots rest", async () => {
    const seen = (words) => page.waitForFunction((words) => document.getElementById("room-status-text").textContent === words, words);
    const back = (evidence) => page.evaluate((evidence) => {
      window.__TEST_STATE__.ideEvidence = evidence;
      window.dispatchEvent(new Event("focus"));
    }, evidence);
    const work = (seq, channel_id) => ({ seq, sender_id: "bot-research", kind: "ide_work", channel_id, created_at_ms: Date.now(), reply_to_seq: 5, text: "private reference" });
    await page.evaluate(() => {
      window.__TEST_STATE__.ideEvidence = { branch: "review", changed: 4, active: 1, checked: 3, passed: 3 };
    });
    await tell({ kind: "ide_work", message: work(9, "ch-main") });
    await seen("IDE에서 작업 중 · 변경 파일 4개 · 검사 3개 모두 통과");
    await tell(turn("bot-writer", "searching"));
    same(await room(), "busy: 문서봇이 검색 중", "a bot at work comes before the IDE's work");
    await tell({ kind: "turn_cancelled", bot_id: "bot-writer", mood: "idle" });
    await seen("IDE에서 작업 중 · 변경 파일 4개 · 검사 3개 모두 통과");
    await back({ branch: "review", changed: 1, checked: 3, passed: 2, partial: true });
    await seen("IDE 작업 · 변경 파일 1개 · 검사 3개 중 2개 통과 · 일부 기록만 확인");
    await back({ branch: "review", changed: 1, active: 1, checked: null, passed: null });
    await seen("IDE에서 작업 중 · 변경 파일 1개 · 현재 버전 검사 결과 미확인");
    await back(null);
    await seen("");
    same(await room(), "rest: ", "a work that cannot be read leaves the line to the topic");
    await back({ branch: "review", changed: 4, checked: 3, passed: 3 });
    await seen("IDE 작업 · 변경 파일 4개 · 검사 3개 모두 통과");
    await page.locator("#transcript-items .bots-msg-rewind-btn").first().click();
    await page.click("#btn-confirm-rewind");
    await page.locator("#transcript-items .bots-ide-work").waitFor({ state: "detached" });
    await seen("");

    // A fork keeps its source's numbers: what is read of the source's work, however late, is not told in the fork.
    await page.evaluate((copy) => {
      const s = window.__TEST_STATE__, line = document.getElementById("room-status-text");
      s.channelMessages = { ...s.channelMessages, "ch-design": [copy] };
      s.ideFork = "ch-design";
      s.ideGate = { "ch-main:11": new Promise((resolve) => { s.openIdeGate = resolve; }) };
      s.lineSaid = [];
      new MutationObserver(() => s.lineSaid.push(line.textContent)).observe(line, { childList: true });
    }, work(11, "ch-design"));
    const reading = (channel) => page.waitForFunction((channel) => window.__TEST_STATE__.ideReads.some((read) => read.seq === 11 && read.channel_id === channel), channel);
    await tell({ kind: "ide_work", message: work(11, "ch-main") });
    await reading("ch-main");
    await page.click('.bots-channel-btn[data-channel-id="ch-design"]');
    await reading("ch-design");
    await page.evaluate(() => window.__TEST_STATE__.openIdeGate());
    await frames();
    same(JSON.stringify(await page.evaluate(() => window.__TEST_STATE__.lineSaid)), '["디자이너"]', "a fork says who answers there, and never the work of the room it came from");
  }, scene);

  await stageB2Case(page, baseUrl, "the bot list folds into a line of faces and stays as the person left it", async () => {
    const fold = page.locator("#btn-fold-bots");
    const list = page.getByRole("list", { name: "내 봇" });
    const shape = () => page.locator("#bots-list").evaluate((list) => ({
      height: list.offsetHeight,
      lines: new Set([...list.querySelectorAll(".bots-item")].map((row) => Math.round(row.getBoundingClientRect().top))).size,
      pencils: [...list.querySelectorAll(".bots-row-edit")].filter((one) => one.checkVisibility({ visibilityProperty: true })).length,
      resizing: list.getAnimations({ subtree: true }).some((one) => one.transitionProperty === "width"),
    }));
    try {
      const open = await shape();
      expect(await fold.getAttribute("aria-expanded") === "true" && open.lines === 5 && open.pencils === 5, `the list starts open: ${JSON.stringify(open)}`);
      await fold.press("Enter");
      const folded = await shape();
      expect(await fold.getAttribute("aria-expanded") === "false" && folded.lines === 1 && folded.pencils === 0 && !folded.resizing && folded.height < open.height / 3,
        `folded, the bots are one line of faces at once: ${JSON.stringify(folded)}`);
      expect(await page.evaluate(() => document.activeElement.id) === "btn-fold-bots", "folding keeps the keyboard where it was");
      await tell(turn("bot-writer", "waiting_approval"), asked(asks("when", "bot-writer", "question")));
      same(await inList("bot-writer"), "you | 답을 기다림 | waiting", "a folded face still asks");
      await openCard(page);
      await page.locator("#btn-toggle-yolo").click();
      await page.locator('#bots-list .bot-avatar[title*="YOLO"]').waitFor();
      await list.getByRole("button", { name: /^문서봇.*답을 기다림/ }).click();
      expect(await page.locator('#bots-list [data-bot-id="bot-writer"]').getAttribute("aria-current") === "true" && await page.locator("#active-bot-name").innerText() === "문서봇", "a folded face still opens its bot's card");

      await page.reload();
      await page.waitForFunction(() => window.__BOTS_DEBUG__);
      expect(await fold.getAttribute("aria-expanded") === "false" && (await shape()).lines === 1, "a window opened again keeps the list folded");
      const was = page.viewportSize();
      await page.setViewportSize({ width: 320, height: 640 });
      try {
        await page.locator("#btn-toggle-rail").press("Enter");
        await page.locator("#bots-rail :focus").waitFor();
        expect(await page.evaluate(() => {
          const rail = document.getElementById("bots-rail");
          return rail.scrollWidth <= rail.clientWidth && document.documentElement.scrollWidth <= innerWidth;
        }), "the folded list fits the narrow window's drawer");
        await page.keyboard.press("Escape");
      } finally {
        await page.setViewportSize(was);
      }
      await fold.click();
      expect(await fold.getAttribute("aria-expanded") === "true" && (await shape()).lines === 5, "unfolded, every bot has its row again");
    } finally {
      await page.evaluate(() => localStorage.removeItem("zerocode.bots.listFolded"));
    }
  }, scene);

  await stageB2Case(page, baseUrl, "an empty list of routines says what one is, and a busy room is not told to be deleted", async () => {
    const none = page.locator("#routines-none");
    const routines = (more) => page.evaluate((more) => {
      const s = window.__TEST_STATE__;
      s.deltaListener({ kind: "routines_updated", routines_revision: ++s.bootstrap.routines_revision, routines: s.bootstrap.routines, ...more });
    }, more);
    expect(await none.isHidden(), "a routine in the list speaks for itself");
    await routines({ routines: [] });
    await none.waitFor();
    same(await none.innerText(), "정해 둔 간격마다 봇에게 같은 일을 맡깁니다. 이 앱이 켜져 있을 때 돕니다.", "what a routine is");

    await page.evaluate(() => { window.__TEST_STATE__.nextSendError = "channel_busy"; });
    await page.fill("#composer-input", "지금 되나요?");
    await page.locator("#btn-send").click();
    const info = page.locator("#last-compile-info");
    await info.filter({ hasText: "아직 답하는 중입니다" }).waitFor();
    expect(!(await info.innerText()).includes("삭제"), "a room that is still answering says so to the person who sends");
  });
}

async function checkStopAndQuestions(page, baseUrl) {
  const composer = page.locator("#composer-input");
  const send = page.locator("#btn-send");
  const stop = page.locator("#btn-stop-turn");
  const info = page.locator("#last-compile-info");
  const transcript = page.locator("#transcript-items");

  await stageB2Case(page, baseUrl, "Stop ends the running turn, keeps the person's message and nothing of the bot's", async () => {
    expect(await stop.isHidden(), "1.1.202 stop: no turn runs, so there is nothing to stop");
    await page.evaluate(() => { Object.assign(window.__TEST_STATE__, { sendStreamOnly: true, sendStreamMood: "working" }); });
    await composer.fill("이 일을 하다가 멈출 거예요");
    await send.click();
    await page.locator("#live-stream-banner").waitFor();
    await stop.waitFor();
    expect(await stop.isEnabled() && (await stop.textContent()).trim() === "중지" && /의 응답 중지$/.test(await stop.getAttribute("aria-label")),
      "1.1.202 stop: a streaming turn shows 중지, named for its bot");
    expect(await send.isDisabled(), "1.1.202 stop: Send still waits while the bot streams");

    await stop.click();
    await info.filter({ hasText: "응답을 중지했습니다" }).waitFor();
    await stop.waitFor({ state: "hidden" });
    await transcript.getByText("이 일을 하다가 멈출 거예요").waitFor();
    await page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))));
    const calls = await page.evaluate(() => window.__TEST_STATE__.cancelCalls);
    expect(calls.length === 1 && calls[0].channel_id === "ch-main" && calls[0].bot_id === "bot-research" && calls[0].hand === "person",
      `1.1.202 stop: one person-only call naming the room and the bot: ${JSON.stringify(calls)}`);
    expect(await stop.isHidden() && await page.locator("#live-stream-banner").isHidden(),
      "1.1.202 stop: the button and the bot's stream are gone");
    expect(await send.isEnabled() && (await send.textContent()).trim() === "전송", "1.1.202 stop: the composer is ready again");
    expect(await composer.inputValue() === "", "1.1.202 stop: nothing is put back to retry — the person's message was sent");
    expect(!/실패|다시 시도/.test(await info.textContent()), "1.1.202 stop: a stop is not told as a failure");
    const kept = await transcript.evaluate((node) => node.textContent);
    expect(!kept.includes("응답을 쓰는 중") && !kept.includes("live wire reply"), "1.1.202 stop: nothing the bot had said so far stays");
    expect(await page.locator('.bots-item[aria-current="true"] [data-mood="idle"]').count() === 1, "1.1.202 stop: the bot rests");
    // A second press has nothing to stop: the button is gone with the turn.
    expect(await stop.isHidden(), "1.1.202 stop: no button is left to press twice");
  });

  await stageB2Case(page, baseUrl, "a question is a card of its own and never an allow or a refusal", async () => {
    const asked = (questions) => page.evaluate((questions) => {
      window.__TEST_STATE__.deltaListener({
        kind: "approval_requested", bot_id: "bot-research", channel_id: "ch-main", mood: "waiting",
        approval: { id: "q-1", bot_id: "bot-research", channel_id: "ch-main", tool: "request_user_input", summary: "request_user_input",
          created_at_ms: Date.now(), status: "pending", kind: "question", questions },
      });
    }, questions);
    await asked([
      { id: "colour", header: "색", question: "어떤 색으로 할까요?", options: [{ label: "빨강", description: "따뜻한 느낌" }, { label: "파랑", description: "" }], other: true },
      { id: "why", header: "이유", question: "이유를 알려 주세요", options: [], other: false },
    ]);
    const card = page.locator(".bots-question-card");
    await card.waitFor();
    const sendAnswers = card.getByRole("button", { name: "답변 보내기", exact: true });
    expect(/의 질문$/.test(await card.locator(".bots-question-title").textContent()), "1.1.202 question: the card says whose question it is");
    expect(await card.getByRole("button", { name: /^(허용|거절|직접 제어)$/ }).count() === 0, "1.1.202 question: no allow or refuse buttons");
    expect(await card.getByText("어떤 색으로 할까요?").count() === 1 && await card.getByText("이유를 알려 주세요").count() === 1, "1.1.202 question: both questions are shown");
    expect(await card.locator(".bots-question-option").count() === 2 && await card.locator("input.bots-question-own").count() === 2,
      "1.1.202 question: choices for the first, and a line of the person's own words for both (the second has no choices)");
    expect(await card.getByRole("button", { name: /^빨강/ }).textContent() === "빨강따뜻한 느낌", "1.1.202 question: a choice carries its description");
    expect(await sendAnswers.isDisabled() && await card.locator(".bots-question-hint").isVisible(), "1.1.202 question: nothing is sent before every question has an answer");

    const red = card.getByRole("button", { name: /^빨강/ });
    const blue = card.getByRole("button", { name: /^파랑/ });
    const ownColour = card.locator("input.bots-question-own").nth(0);
    const ownWhy = card.locator("input.bots-question-own").nth(1);
    await red.click();
    expect(await red.getAttribute("aria-pressed") === "true" && await blue.getAttribute("aria-pressed") === "false" && await sendAnswers.isDisabled(),
      "1.1.202 question: one choice is picked, and the second question still waits");
    await ownColour.fill("보라");
    expect(await red.getAttribute("aria-pressed") === "false", "1.1.202 question: the person's own words replace a choice");
    await blue.click();
    expect(await ownColour.inputValue() === "" && await blue.getAttribute("aria-pressed") === "true", "1.1.202 question: a choice replaces the person's own words");
    await red.click();
    await ownWhy.fill("마음에 들어서");

    // A stream's redraws do not undo what the person has put in, or take their focus.
    await ownWhy.focus();
    await page.evaluate(() => {
      window.__qcard = document.querySelector(".bots-question-card");
      window.__TEST_STATE__.deltaListener({ kind: "turn_streaming", bot_id: "bot-research", channel_id: "ch-main", mood: "waiting", live_text: "기다리는 중" });
    });
    await page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))));
    const same = await page.evaluate(() => ({
      node: document.querySelector(".bots-question-card") === window.__qcard,
      typed: document.querySelectorAll(".bots-question-own")[1].value,
      focused: document.activeElement === document.querySelectorAll(".bots-question-own")[1],
    }));
    expect(same.node && same.typed === "마음에 들어서" && same.focused, `1.1.202 question: a redraw keeps the card, the words and the focus: ${JSON.stringify(same)}`);

    expect(await sendAnswers.isEnabled() && await card.locator(".bots-question-hint").isHidden(), "1.1.202 question: every question answered, so it can be sent");
    await sendAnswers.click();
    await card.waitFor({ state: "detached" });
    const resolved = await page.evaluate(() => window.__TEST_STATE__.resolveCalls);
    expect(resolved.length === 1 && resolved[0].approval_id === "q-1" && resolved[0].decision === "allow" && resolved[0].hand === "person"
      && JSON.stringify(resolved[0].answers) === JSON.stringify([["빨강"], ["마음에 들어서"]]),
      `1.1.202 question: the answers go back as the person gave them, by the person's own press: ${JSON.stringify(resolved)}`);

    // Not answering is told to the bot as a refusal to answer, with no answers.
    await asked([{ id: "ok", header: "", question: "계속할까요?", options: [{ label: "네", description: "" }], other: false }]);
    await card.waitFor();
    await card.getByRole("button", { name: "답하지 않기", exact: true }).click();
    await card.waitFor({ state: "detached" });
    const skipped = (await page.evaluate(() => window.__TEST_STATE__.resolveCalls)).at(-1);
    expect(skipped.decision === "deny" && !("answers" in skipped) && skipped.hand === "person", `1.1.202 question: declining answers nothing: ${JSON.stringify(skipped)}`);

    // An ordinary request keeps its three buttons.
    await page.evaluate(() => window.__TEST_STATE__.deltaListener({
      kind: "approval_requested", bot_id: "bot-research", channel_id: "ch-main", mood: "waiting",
      approval: { id: "a-9", bot_id: "bot-research", channel_id: "ch-main", tool: "Bash", summary: "테스트를 실행합니다", created_at_ms: Date.now(), status: "pending", kind: "approval", questions: [] },
    }));
    const request = page.locator(".bots-approval-card:not(.bots-question-card)").filter({ hasText: "테스트를 실행합니다" });
    await request.waitFor();
    expect(await request.getByRole("button").count() === 3 && await request.getByRole("button", { name: "허용", exact: true }).count() === 1, "1.1.202 question: a request to allow a tool is still allow, refuse or take control");
  });

  await stageB2Case(page, baseUrl, "a question card speaks the window's language", async () => {
    const catalogs = Object.fromEntries(await Promise.all(["en", "es", "ja", "zh"].map(async (locale) => [locale, await catalogWords(locale)])));
    await page.evaluate(() => window.__TEST_STATE__.deltaListener({
      kind: "approval_requested", bot_id: "bot-research", channel_id: "ch-main", mood: "waiting",
      approval: { id: "q-2", bot_id: "bot-research", channel_id: "ch-main", tool: "request_user_input", summary: "", created_at_ms: Date.now(), status: "pending", kind: "question",
        questions: [{ id: "a", header: "", question: "Which?", options: [{ label: "A", description: "" }], other: true }] },
    }));
    const card = page.locator(".bots-question-card");
    await card.waitFor();
    const botName = await page.evaluate(() => window.__TEST_STATE__.bootstrap.registry.bots.find((bot) => bot.id === "bot-research").name);
    for (const locale of ["en", "es", "ja", "zh"]) {
      await page.evaluate((locale) => {
        window.__TEST_STATE__.settings.locale = locale;
        window.__TEST_STATE__.settingsListener({ payload: { keys: ["locale"] } });
      }, locale);
      await page.locator(`html[lang="${locale}"]`).waitFor();
      await page.waitForFunction((words) => document.querySelector(".bots-question-card .bots-btn-primary")?.textContent === words, catalogs[locale]["bots.questionSend"]);
      const words = await card.evaluate((node) => ({
        send: node.querySelector(".bots-btn-primary").textContent,
        skip: node.querySelector(".bots-btn-ghost").textContent,
        own: node.querySelector("input.bots-question-own").placeholder,
        hint: node.querySelector(".bots-question-hint").textContent,
        title: node.querySelector(".bots-question-title").textContent,
        stop: document.getElementById("btn-stop-turn").getAttribute("aria-label"),
      }));
      const want = catalogs[locale];
      expect(words.send === want["bots.questionSend"] && words.skip === want["bots.questionSkip"] && words.own === want["bots.questionOwn"] && words.hint === want["bots.questionNeedAll"],
        `1.1.202 question (${locale}): the card's words come from the ${locale} catalog: ${JSON.stringify(words)}`);
      expect(words.title === want["bots.questionTitle"].replace("{{bot}}", botName), `1.1.202 question (${locale}): the title names the bot in ${locale}, and the open room needs no name: ${words.title}`);
      expect(words.stop === want["bots.stopTurnNamed"].replace("{{bot}}", botName), `1.1.202 stop (${locale}): the button is named in ${locale}: ${words.stop}`);
    }
  });
}

/* 1.1.202: a link in a bot's reply opens outside the window by the person's own press alone, a bot's headings stay
 * below the window's one h1, and a form field the backend refused is told in plain words, in every language. */
const LINK_REPLY = [
  "# 하나",
  "",
  "###### 여섯",
  "",
  "[문서](https://example.com/docs) 와 [위험](javascript:alert(1)) 와 [파일](file:///etc/hosts)",
].join("\n");

/* What each refusal of the backend is told as in Korean (the source words the window keeps beside its markup); the
 * other four languages are read from their catalogs. */
const FIELD_REFUSALS = [
  { key: "bots.errEndpointAddress", backend: "invalid bot endpoint: bot base URL must be HTTP(S) with an explicit host and no credentials, query, or fragment", ko: "끝점 주소를 확인하세요. http:// 또는 https://로 시작하는 전체 주소여야 합니다 (예: http://127.0.0.1:11434/v1)." },
  { key: "bots.errEndpointModel", backend: "invalid bot endpoint: invalid bot model ID", ko: "끝점의 모델 이름을 확인하세요. 비워 둘 수 없고, 공백이나 주소(://)가 들어 있으면 안 됩니다." },
  { key: "bots.errEndpointLong", backend: "invalid bot endpoint: the endpoint address is too long", ko: "끝점 주소나 모델 이름이 너무 깁니다. 줄여서 다시 입력하세요." },
  { key: "bots.errBotId", backend: "invalid bot id `Bad Id`", ko: "봇 ID는 영문 소문자나 숫자로 시작하고, 소문자·숫자·-·_만 써서 48자까지 쓸 수 있습니다." },
  { key: "bots.errBotName", backend: "invalid bot name ``", ko: "봇 이름이 비어 있거나 너무 깁니다. 64바이트(영문 64자, 한글 약 21자) 안으로 줄여 주세요." },
  { key: "bots.errBindingModel", backend: "invalid binding model ``", ko: "모델을 확인하세요. 비워 둘 수 없고, 끝점 봇은 끝점에 적은 모델 이름과 같아야 합니다." },
];

async function catalogWords(locale) {
  const source = await readFile(join(UI_ROOT, `shell-i18n-${locale}.js`), "utf8");
  let words = {};
  runInNewContext(source, { registerI18nCatalog: (_code, table) => { words = table; } });
  return words;
}

function formatCatalog(catalog, key, args = {}) {
  return Object.entries(args).reduce((out, [name, value]) => out.replace(`{{${name}}}`, value), catalog[key]);
}

async function checkLinksAndFieldRefusals(page, baseUrl) {
  const modal = page.locator("#bot-modal");
  const composer = page.locator("#composer-input");
  const opened = () => page.evaluate(() => window.__TEST_STATE__.openedUrls ?? []);

  await stageB2Case(page, baseUrl, "a link opens outside the window by a trusted press alone; a bot's headings stay below the h1", async () => {
    await page.evaluate((text) => { window.__TEST_STATE__.nextBotReply = text; }, LINK_REPLY);
    await composer.fill("링크가 든 답을 주세요");
    await page.locator("#btn-send").click();
    await page.locator("#btn-send:not([disabled])").waitFor();
    const reply = page.locator(".bots-msg-text.bots-md").last();
    const link = reply.locator("a.bots-md-link");
    await link.first().waitFor();
    expect(await link.count() === 1 && await link.getAttribute("href") === "https://example.com/docs",
      "1.1.202 links: only the https address is a link; javascript: and file: stay words");
    expect(await link.evaluate((anchor) => anchor.draggable === false),
      "slice-1 review 1: a link in a bot's reply cannot be dragged, so it never lands on the window as an address");

    const heads = await reply.evaluate((node) => ({
      h1: node.querySelectorAll("h1").length,
      h2: node.querySelector("h2")?.textContent,
      h6: node.querySelector("h6")?.textContent,
      page: document.querySelectorAll("h1").length,
    }));
    expect(heads.h1 === 0 && heads.h2 === "하나" && heads.h6 === "여섯" && heads.page === 1,
      `1.1.202 links: # is an h2 and ###### an h6, so the window keeps its one h1: ${JSON.stringify(heads)}`);

    // A press a script makes opens nothing, and the window does not navigate.
    const synthetic = await link.evaluate((anchor) => {
      const press = new MouseEvent("click", { bubbles: true, cancelable: true });
      anchor.dispatchEvent(press);
      return { trusted: press.isTrusted, prevented: press.defaultPrevented };
    });
    expect(!synthetic.trusted && synthetic.prevented && (await opened()).length === 0,
      `1.1.202 links: a click a script makes must open nothing and be refused its default: ${JSON.stringify(synthetic)}`);

    // The person's own press opens the address, once, in their browser: no window of this one's.
    const windows = [];
    const onPage = (opened) => windows.push(opened.url());
    page.context().on("page", onPage);
    const before = page.url();
    await link.click();
    await page.waitForFunction(() => (window.__TEST_STATE__.openedUrls ?? []).length === 1);
    page.context().off("page", onPage);
    expect(JSON.stringify(await opened()) === JSON.stringify(["https://example.com/docs"]) && page.url() === before && !windows.length,
      `1.1.202 links: a trusted press opens https://example.com/docs once through open_url: ${JSON.stringify(await opened())}`);
    const args = await page.evaluate(() => window.__TEST_STATE__.counts.open_url);
    expect(args === 1, `1.1.202 links: open_url was asked once, got ${args}`);

    // Keyboard: Enter on the focused link is a trusted click, and the focus ring shows.
    await page.keyboard.press("Tab");
    await link.focus();
    const ring = await link.evaluate((anchor) => {
      const style = getComputedStyle(anchor);
      return { style: style.outlineStyle, width: style.outlineWidth, offset: style.outlineOffset };
    });
    expect(ring.style === "solid" && ring.width === "2px" && ring.offset === "2px",
      `1.1.202 links: a focused link shows a 2px ring: ${JSON.stringify(ring)}`);
    await page.keyboard.press("Enter");
    await page.waitForFunction(() => (window.__TEST_STATE__.openedUrls ?? []).length === 2);

    // An address that is not http or https opens nowhere, whatever stands in the reply.
    await reply.evaluate((node) => {
      for (const href of ["file:///etc/hosts", "javascript:void(0)", "ftp://example.com/x"]) {
        const anchor = document.createElement("a");
        anchor.className = "bots-md-link";
        anchor.href = href;
        anchor.textContent = `odd ${href}`;
        node.append(anchor, " ");
      }
    });
    for (const href of ["file:///etc/hosts", "javascript:void(0)", "ftp://example.com/x"]) {
      await reply.locator(`a.bots-md-link[href="${href}"]`).click();
    }
    expect((await opened()).length === 2 && page.url() === before,
      `1.1.202 links: file:, javascript: and ftp: addresses open nowhere: ${JSON.stringify(await opened())}`);
  });

  await stageB2Case(page, baseUrl, "a field the backend refused is told in plain words, in every language", async () => {
    const error = page.locator("#modal-error");
    const catalogs = Object.fromEntries(await Promise.all(["en", "es", "ja", "zh"].map(async (locale) => [locale, await catalogWords(locale)])));
    const setLocale = async (locale) => {
      await page.evaluate((locale) => {
        window.__TEST_STATE__.settings.locale = locale;
        window.__TEST_STATE__.settingsListener({ payload: { keys: ["locale"] } });
      }, locale);
      await page.locator(`html[lang="${locale}"]`).waitFor();
      await page.waitForFunction((words) => document.getElementById("inspector-tab-memory").textContent.trim() === words, CHROME_WORDS[locale].roleMemory);
    };
    const submitAndRead = async () => {
      await page.click("#btn-submit-bot");
      return page.waitForFunction(() => {
        const node = document.getElementById("modal-error");
        return !node.hidden && node.textContent.trim() ? node.textContent.trim() : null;
      }, null, { timeout: slow(4000) }).then((seen) => seen.jsonValue()).catch(() => "(nothing shown)");
    };

    for (const locale of ["ko", "en", "es", "ja", "zh"]) {
      await setLocale(locale);
      await page.click("#btn-new-bot");
      await page.selectOption("#form-provider", "zo_endpoint");
      await page.fill("#form-bot-name", "Local Bad");
      await page.fill("#form-bot-summary", "An address with no scheme.");
      await page.fill("#form-endpoint-url", "127.0.0.1:11434/v1");
      await page.fill("#form-endpoint-model", "qwen2.5-coder:14b");
      for (const refusal of FIELD_REFUSALS) {
        // The first is what the form's own address earns; the others are what a backend can say of any save.
        if (refusal.key !== "bots.errEndpointAddress") await page.evaluate((words) => { window.__TEST_STATE__.nextCreateError = words; }, refusal.backend);
        const shown = await submitAndRead();
        const expected = locale === "ko" ? refusal.ko : catalogs[locale][refusal.key];
        expect(shown === expected, `1.1.202 refusals (${locale}) ${refusal.key}: shown ${JSON.stringify(shown)}, wanted ${JSON.stringify(expected)}`);
        expect(!/잠시 뒤에 다시 시도|try again in a moment|invalid bot|base URL/i.test(shown), `1.1.202 refusals (${locale}) ${refusal.key}: neither the generic retry nor the backend's words may stand: ${JSON.stringify(shown)}`);
      }
      expect(await modal.isVisible() && await page.evaluate(() => window.__TEST_STATE__.createdPayloads.length) === 0, `1.1.202 refusals (${locale}): the form stays open and saves nothing`);
      await page.keyboard.press("Escape");
      await page.click("#btn-bot-discard-close");
      await modal.waitFor({ state: "hidden" });
    }
    await setLocale("ko");
  }, "&stage-c2");
}

/* 1.1.202: the conversation reads as bubbles — the person's on the right, each bot's on the left beside its face — a run
 * of one voice shares one face, name and time, the day is said once, who a message answers is said when it helps, and a
 * long reply is kept whole. A turn still being written is a bubble of its own that its reply then replaces, and a reader
 * who scrolled up is left where they are. */
async function checkBubbles(page, baseUrl) {
  const live = page.locator("#live-stream-banner");
  const frames = (count = 2) => page.evaluate((count) => new Promise((resolve) => {
    const next = (left) => (left === 0 ? resolve() : requestAnimationFrame(() => next(left - 1)));
    next(count);
  }), count);
  const tell = (event) => page.evaluate((event) => window.__TEST_STATE__.deltaListener(event), event);
  const writing = (live_text) => ({ kind: "turn_streaming", bot_id: "bot-research", channel_id: "ch-main", mood: "working", ...(live_text ? { live_text } : {}) });
  const said = (seq, text, extra = {}) => ({
    kind: "turn_completed", bot_id: "bot-research", channel_id: "ch-main", mood: "responded",
    message: { seq, channel_id: "ch-main", sender_id: "bot-research", kind: "bot", text, reply_to_seq: null, created_at_ms: Date.now(), ...extra },
  });
  const setLocale = async (locale) => {
    await page.evaluate((locale) => {
      window.__TEST_STATE__.settings.locale = locale;
      window.__TEST_STATE__.settingsListener({ payload: { keys: ["locale"] } });
    }, locale);
    await page.locator(`html[lang="${locale}"]`).waitFor();
  };
  const setTheme = async (theme) => {
    await page.evaluate((theme) => {
      window.__TEST_STATE__.settings.theme = theme;
      window.__TEST_STATE__.settingsListener({ payload: { keys: ["theme"] } });
    }, theme);
    await page.waitForFunction((theme) => document.documentElement.dataset.theme === theme, theme);
  };
  const scene = "&bubbles";

  await stageB2Case(page, baseUrl, "bubbles: sides, runs, days, answers and notes", async () => {
    await page.locator('#transcript-items .bots-msg[data-seq="8"]').waitFor();
    const readRows = () => page.evaluate(() => {
      const view = document.getElementById("transcript-viewport").getBoundingClientRect();
      const day = (ms) => {
        const at = new Date(ms);
        return `${at.getFullYear()}-${String(at.getMonth() + 1).padStart(2, "0")}-${String(at.getDate()).padStart(2, "0")}`;
      };
      const first = Date.UTC(2026, 2, 3, 12, 10, 0);
      const words = new Intl.DateTimeFormat(document.documentElement.lang, { year: "numeric", month: "long", day: "numeric", weekday: "long" });
      const rows = Object.fromEntries([...document.querySelectorAll("#transcript-items .bots-msg")].map((node) => {
        const box = (node.querySelector(".bots-bubble") ?? node.querySelector(".bots-note")).getBoundingClientRect();
        const text = (selector) => node.querySelector(selector)?.textContent ?? null;
        return [node.dataset.seq, {
          me: node.classList.contains("bots-msg-me"),
          note: node.classList.contains("bots-msg-note"),
          peer: node.classList.contains("bots-msg-peer"),
          first: node.classList.contains("is-first"),
          last: node.classList.contains("is-last"),
          label: node.getAttribute("aria-label"),
          who: text(".bots-msg-who strong"),
          pill: text(".bots-msg-who .bots-pill"),
          noteWho: text(".bots-note strong"),
          noteWords: text(".bots-note .bots-msg-text"),
          face: node.querySelector(".bots-msg-avatar .bot-avatar") !== null,
          ref: text(".bots-reply-ref"),
          time: text("time.bots-msg-time"),
          stamp: node.querySelector("time.bots-msg-time")?.getAttribute("datetime") ?? null,
          date: node.querySelector(".bots-date time")?.getAttribute("datetime") ?? null,
          dateWords: text(".bots-date time"),
          markdown: node.querySelector(".bots-md") !== null,
          items: node.querySelectorAll(".bots-md li").length,
          strong: text(".bots-md strong"),
          code: text(".bots-md code"),
          left: Math.round(box.left - view.left),
          right: Math.round(view.right - box.right),
          centre: Math.round((box.left + box.right) / 2 - (view.left + view.right) / 2),
        }];
      }));
      return { rows, day1: day(first), day2: day(first + 86_400_000), words1: words.format(first), words2: words.format(first + 86_400_000) };
    });
    const { rows: r, day1, day2, words1, words2 } = await readRows();
    expect(Object.keys(r).join() === "1,2,3,4,5,6,7,8", `1.1.202 bubbles: every message is a row: ${Object.keys(r)}`);
    expect(r[1].me && r[1].first && r[1].last && r[1].who === null && !r[1].face && r[1].time !== null && !r[1].markdown && r[1].label === "나",
      `1.1.202 bubbles: the person's words are one bubble with no name and no face, drawn as typed: ${JSON.stringify(r[1])}`);
    expect(r[1].right <= 40 && r[1].left >= 200, `1.1.202 bubbles: the person's bubble stands on the right: ${JSON.stringify(r[1])}`);
    expect(!r[2].me && r[2].first && !r[2].last && r[2].who === "기획봇" && r[2].face && r[2].time === null && r[2].ref === null && r[2].label === "기획봇",
      `1.1.202 bubbles: a bot's first bubble of a run carries its face and name and no time: ${JSON.stringify(r[2])}`);
    expect(r[2].left >= 50 && r[2].left <= 80 && r[2].right >= 100, `1.1.202 bubbles: a bot's bubble stands on the left beside its face: ${JSON.stringify(r[2])}`);
    expect(!r[3].first && r[3].last && r[3].who === null && !r[3].face && r[3].time !== null && r[3].stamp !== null && r[3].ref === null && r[3].left === r[2].left,
      `1.1.202 bubbles: the next bubble of the run keeps the face and name once, shows the time once and lines up under the first: ${JSON.stringify(r[3])}`);
    expect(r[4].peer && r[4].first && r[4].last && r[4].who === "디자이너" && r[4].face && r[4].pill === null && r[4].ref === "↩ 기획봇에게",
      `1.1.202 bubbles: a relay starts its own bubble without a relay badge and says whom it follows: ${JSON.stringify(r[4])}`);
    expect(r[5].me && r[5].first && r[5].last && r[5].time !== null, `1.1.202 bubbles: the person's second line stands alone after a bot spoke: ${JSON.stringify(r[5])}`);
    expect(r[6].first && r[6].who === "기획봇" && r[6].ref === "↩ 나에게", `1.1.202 bubbles: a late reply says whom it answers: ${JSON.stringify(r[6])}`);
    expect(r[2].ref === null && r[3].ref === null, "1.1.202 bubbles: a reply to the line right above it does not repeat whom it answers");
    expect(r[1].date === day1 && r[7].date === day2 && r[1].dateWords === words1 && r[7].dateWords === words2
      && Object.entries(r).filter(([, row]) => row.date).map(([seq]) => seq).join() === "1,7",
      `1.1.202 bubbles: each day is said once, before its first row: ${JSON.stringify({ day1, day2, words1, words2, dates: Object.entries(r).map(([seq, row]) => [seq, row.date]) })}`);
    expect(r[7].me && r[7].first && r[7].last, "1.1.202 bubbles: a new day starts a new run");
    expect(r[8].note && r[8].noteWho === "기획봇" && r[8].noteWords === "이 차례는 답 없이 끝났습니다. 봇이 시작하지 못했거나 도중에 멈췄습니다."
      && Math.abs(r[8].centre) <= 24 && r[8].label === "기획봇",
      `1.1.202 bubbles: a turn that did not run is a note in the middle of the room, naming its bot: ${JSON.stringify(r[8])}`);
    expect(r[2].markdown && r[2].items === 2 && r[2].strong === "두 단계" && r[2].code === "최대 2번",
      `1.1.202 bubbles: a bot's words are read as markdown inside the bubble: ${JSON.stringify(r[2])}`);

    // The words around a row follow the person's language: the answer, the day, the time.
    await setLocale("en");
    await page.locator('#transcript-items .bots-msg[data-seq="4"] .bots-reply-ref').waitFor();
    const en = await catalogWords("en");
    const inEnglish = (await readRows()).rows;
    const answers = (name) => en["bots.replyTo"].replace("{{name}}", name);
    expect(inEnglish[4].ref === answers("기획봇") && inEnglish[6].ref === answers(en["bots.youLabel"]),
      `1.1.202 bubbles: the answer line follows the language: ${inEnglish[4].ref} / ${inEnglish[6].ref}`);
    expect(inEnglish[1].dateWords !== words1 && /March/.test(inEnglish[1].dateWords), `1.1.202 bubbles: the day follows the language: ${inEnglish[1].dateWords}`);
    await setLocale("ko");
  }, scene);

  await stageB2Case(page, baseUrl, "bubbles: bubbles are drawn by tokens and read in both themes", async () => {
    await page.locator('#transcript-items .bots-msg[data-seq="8"]').waitFor();
    const readColours = () => page.evaluate(() => {
      const canvas = document.createElement("canvas");
      canvas.width = canvas.height = 1;
      const paint = canvas.getContext("2d", { willReadFrequently: true });
      const flatten = (layers) => {
        paint.clearRect(0, 0, 1, 1);
        paint.fillStyle = "#808080";
        paint.fillRect(0, 0, 1, 1);
        for (const layer of layers) {
          paint.fillStyle = layer;
          paint.fillRect(0, 0, 1, 1);
        }
        return [...paint.getImageData(0, 0, 1, 1).data].slice(0, 3);
      };
      const ground = (node) => {
        const layers = [];
        for (let at = node; at; at = at.parentElement) layers.unshift(getComputedStyle(at).backgroundColor);
        return layers;
      };
      const luminance = ([r, g, b]) => {
        const lin = (c) => ((c / 255) <= 0.03928 ? (c / 255) / 12.92 : (((c / 255) + 0.055) / 1.055) ** 2.4);
        return 0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b);
      };
      const ratio = (a, b) => {
        const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x);
        return (hi + 0.05) / (lo + 0.05);
      };
      const measure = (selector) => {
        const bubble = document.querySelector(selector);
        const words = bubble.querySelector(".bots-msg-text");
        const back = flatten(ground(bubble));
        const ink = flatten([...ground(bubble), getComputedStyle(words).color]);
        return { own: getComputedStyle(bubble).backgroundColor, ratio: Math.round(ratio(ink, back) * 10) / 10 };
      };
      const token = (name) => {
        const probe = document.createElement("i");
        probe.style.background = `var(${name})`;
        document.body.appendChild(probe);
        const colour = getComputedStyle(probe).backgroundColor;
        probe.remove();
        return colour;
      };
      return {
        mine: measure('#transcript-items .bots-msg[data-seq="1"] .bots-bubble'),
        theirs: measure('#transcript-items .bots-msg[data-seq="2"] .bots-bubble'),
        solid: token("--signal-you-solid"),
        raised: token("--surface-raised"),
      };
    });
    for (const theme of ["dark", "light"]) {
      await setTheme(theme);
      await frames(2);
      const c = await readColours();
      expect(c.mine.ratio >= 4.5 && c.theirs.ratio >= 4.5, `1.1.202 bubbles: the words read at 4.5:1 or better on both bubbles in the ${theme} theme: ${JSON.stringify(c)}`);
      expect(c.mine.own === c.solid && c.theirs.own === c.raised,
        `1.1.202 bubbles: the person's bubble is the you-solid token and a bot's the raised-surface token in the ${theme} theme: ${JSON.stringify(c)}`);
    }
    await setTheme("dark");
  }, scene);

  await stageB2Case(page, baseUrl, "bubbles: a long reply is kept whole, with no folding", async () => {
    await page.locator('#transcript-items .bots-msg[data-seq="8"]').waitFor();
    const lines = Array.from({ length: 14 }, (_, n) => `${n + 1}번째 줄입니다.`);
    await tell(said(30, lines.join("\n\n")));
    const row = page.locator('#transcript-items .bots-msg[data-seq="30"]');
    await row.waitFor();
    await frames(3);
    const long = await row.evaluate((node) => {
      const bubble = node.querySelector(".bots-bubble");
      const words = node.querySelector(".bots-msg-text");
      const style = getComputedStyle(words);
      return {
        height: Math.round(bubble.getBoundingClientRect().height),
        paragraphs: words.querySelectorAll("p").length,
        maxHeight: style.maxHeight,
        overflowY: style.overflowY,
        clamp: style.webkitLineClamp,
        clipped: words.scrollHeight > words.clientHeight + 1,
        folds: node.querySelectorAll("button:not(.bots-msg-action-btn), summary, details, [aria-expanded]").length,
        last: words.querySelector("p:last-child")?.textContent,
      };
    });
    expect(long.paragraphs === 14 && long.last === "14번째 줄입니다." && long.height >= 14 * 18 && long.maxHeight === "none" && long.overflowY === "visible"
      && long.clamp === "none" && !long.clipped && long.folds === 0,
      `1.1.202 bubbles: fourteen lines are all there, none folded or clipped: ${JSON.stringify(long)}`);
  }, scene);

  await stageB2Case(page, baseUrl, "bubbles: a turn being written is a bubble that its reply replaces", async () => {
    await page.locator('#transcript-items .bots-msg[data-seq="8"]').waitFor();
    expect(!await live.evaluate((node) => node.closest("[aria-live], [role=status], [role=log]") !== null) && await live.isHidden(),
      "1.1.202 live: the bubble of a turn is no live region (it changes every tick), and hidden while no turn is on");

    // The turn starts: the bot's own bubble, with dots until it has said something.
    await tell(writing());
    await live.waitFor();
    const waiting = await live.evaluate((node) => ({
      dots: node.querySelectorAll(".bots-bubble.is-waiting .bots-typing-dot").length,
      name: node.querySelector("#live-stream-sender")?.textContent ?? null,
      face: node.querySelector(".bot-avatar") !== null,
      label: node.querySelector(".sr-only")?.textContent ?? null,
      hiddenDots: [...node.querySelectorAll(".bots-typing-dot")].every((dot) => dot.getAttribute("aria-hidden") === "true"),
      spokenAs: node.getAttribute("aria-label"),
    }));
    expect(waiting.dots === 3 && waiting.name === "기획봇" && waiting.face && waiting.label === "기획봇 쓰는 중…" && waiting.hiddenDots && waiting.spokenAs === "기획봇",
      `1.1.202 live: a turn with nothing said yet is a bubble of dots that says who is writing: ${JSON.stringify(waiting)}`);
    await page.emulateMedia({ reducedMotion: "reduce" });
    expect(await live.locator(".bots-typing-dot").first().evaluate((dot) => getComputedStyle(dot).animationName) === "none", "1.1.202 live: the dots stand still for a person who asks for less motion");
    await page.emulateMedia({ reducedMotion: "no-preference" });
    for (const locale of ["ja", "es", "zh", "en"]) {
      await setLocale(locale);
      const want = (await catalogWords(locale))["bots.writingNamed"].replace("{{name}}", "기획봇");
      await page.waitForFunction((words) => document.querySelector("#live-stream-banner .sr-only")?.textContent === words, want);
    }
    await setLocale("ko");
    await live.locator(".bots-typing-dot").first().waitFor();

    // Its first words: the dots go and the words are drawn as markdown, in the same bubble.
    await tell(writing("첫 번째 **줄**을 쓰는 중"));
    await live.locator("strong", { hasText: "줄" }).waitFor();
    expect(await live.locator(".is-waiting").count() === 0 && await live.locator("#live-stream-text").textContent() === "첫 번째 줄을 쓰는 중"
      && await live.locator("#live-stream-sender").textContent() === "기획봇" && await live.locator(".bots-msg-time").count() === 0,
      "1.1.202 live: the first words replace the dots in the same bubble, with the bot's name and no time yet");

    // More words: it grows below the last row and stays in view for a reader at the end.
    const grown = "첫 번째 **줄**을 쓰는 중입니다.\n\n" + Array.from({ length: 8 }, (_, n) => `- 항목 ${n + 1}`).join("\n");
    await tell(writing(grown));
    await live.locator("li").nth(7).waitFor();
    await frames(3);
    const place = await page.evaluate(() => {
      const view = document.getElementById("transcript-viewport").getBoundingClientRect();
      const bubble = document.getElementById("live-stream-banner").getBoundingClientRect();
      const lastRow = [...document.querySelectorAll("#transcript-items .bots-msg")].at(-1).getBoundingClientRect();
      const box = document.getElementById("transcript-viewport");
      return {
        below: bubble.top >= lastRow.bottom - 1,
        inView: bubble.top >= view.top && bubble.bottom <= view.bottom + 1,
        gap: Math.round(box.scrollHeight - box.scrollTop - box.clientHeight),
      };
    });
    expect(place.below && place.inView && place.gap <= 2, `1.1.202 live: the growing bubble stands below the last row and the reader at the end is carried with it: ${JSON.stringify(place)}`);

    // The reply is the message that ends the turn: it replaces the bubble in one frame, and is there once.
    const frameLog = await page.evaluate(async (event) => {
      const bubble = document.getElementById("live-stream-banner");
      const seen = [];
      let stop = false;
      const look = () => {
        seen.push([!bubble.hidden, document.querySelector('#transcript-items .bots-msg[data-seq="31"]') !== null]);
        if (!stop) requestAnimationFrame(look);
      };
      requestAnimationFrame(look);
      window.__TEST_STATE__.deltaListener(event);
      await new Promise((resolve) => setTimeout(resolve, 250));
      stop = true;
      return seen;
    }, said(31, "첫 번째 **줄**을 쓰는 중입니다.\n\n" + Array.from({ length: 8 }, (_, n) => `- 항목 ${n + 1}`).join("\n") + "\n\n이상입니다."));
    expect(frameLog.every(([bubble, row]) => bubble !== row) && frameLog.at(-1)[1] === true && frameLog.some(([bubble, row]) => !bubble && row),
      `1.1.202 live: the reply and the end of its bubble go out in one frame, never neither and never both: ${JSON.stringify(frameLog)}`);
    expect(await streamIsGone(live), "1.1.202 live: the bubble is hidden and empty once its reply is there");
    expect(await page.locator("#transcript-items .bots-msg-text", { hasText: "이상입니다." }).count() === 1, "1.1.202 live: the reply is on the page once");
    const swapped = await page.locator('#transcript-items .bots-msg[data-seq="31"]').evaluate((node) => ({
      mine: node.classList.contains("bots-msg-bot"), first: node.classList.contains("is-first"), face: node.querySelector(".bot-avatar") !== null,
      name: node.querySelector(".bots-msg-who strong")?.textContent,
    }));
    expect(swapped.mine && swapped.first && swapped.face && swapped.name === "기획봇", `1.1.202 live: the reply is a bubble like any other: ${JSON.stringify(swapped)}`);

    // A turn the person stopped leaves nothing at all: the bubble goes, no message comes.
    await tell(writing("지우게 될 말"));
    await live.locator("#live-stream-text").getByText("지우게 될 말").waitFor();
    // The room's messages, not the rows drawn: the list takes a row far above the reader off the page.
    const held = () => page.evaluate(() => window.__BOTS_DEBUG__.getMessageCount());
    const before = await held();
    await tell({ kind: "turn_cancelled", bot_id: "bot-research", channel_id: "ch-main", mood: "idle" });
    await frames(3);
    expect(await streamIsGone(live) && await held() === before && await page.getByText("지우게 될 말").count() === 0,
      "1.1.202 live: a stopped turn's bubble leaves, and none of its words stay");
  }, scene);

  await stageB2Case(page, baseUrl, "bubbles: a late scroll notification cannot cancel following a growing reply", async () => {
    const box = page.locator("#transcript-viewport");
    await box.evaluate((view) => {
      const debug = window.__BOTS_DEBUG__;
      const messages = window.__TEST_STATE__.bootstrap.recent_page.messages;
      debug.setBulkMessages(messages);
      view.scrollTop = 0;
    });
    await frames(4);
    await box.evaluate((view) => {
      // Two paints target the same end. A new bubble grows before the browser
      // delivers the scroll event from the first paint to the list.
      const messages = window.__TEST_STATE__.bootstrap.recent_page.messages;
      for (const paint of [messages, messages]) window.__BOTS_DEBUG__.setBulkMessages(paint);
      const live = document.getElementById("live-stream-banner");
      live.hidden = false;
      live.style.minHeight = `${view.clientHeight}px`;
      view.dispatchEvent(new Event("scroll"));
    });
    await frames(4);
    const gap = await box.evaluate((view) => view.scrollHeight - view.clientHeight - view.scrollTop);
    expect(gap <= 2, `a programmatic scroll still follows the end after content grows: ${gap}`);
  }, scene);

  await stageB2Case(page, baseUrl, "bubbles: keep the newest line in view while a long send awaits its receipt", async () => {
    await page.locator('#transcript-items .bots-msg[data-seq="8"]').waitFor();
    await page.evaluate(() => {
      window.__TEST_STATE__.sendStreamOnly = true;
      window.__TEST_STATE__.sendStreamMood = "working";
    });
    await page.fill("#composer-input", Array.from({ length: 24 }, (_, line) => `문단 ${line}`).join("\n"));
    await page.press("#composer-input", "Enter");
    await live.waitFor();
    await frames(4);
    const measure = () => page.evaluate(() => {
      const viewport = window.__BOTS_DEBUG__.getScrollViewport();
      const stream = document.getElementById("live-stream-banner").getBoundingClientRect();
      const row = document.getElementById("transcript-items").lastElementChild.getBoundingClientRect();
      return { gap: viewport.scrollHeight - viewport.scrollTop - viewport.clientHeight, overlap: row.bottom - stream.top };
    });
    const initial = await measure();
    expect(initial.overlap <= 1 && initial.gap <= 2, `pending rows reserve their measured height above a reply: ${JSON.stringify(initial)}`);
    await tell(writing("빠르게 늘어나는 답변\n\n" + "본문\n\n".repeat(32)));
    await frames(4);
    const growing = await measure();
    expect(growing.overlap <= 1 && growing.gap <= 2, `a long stream follows a pending send: ${JSON.stringify(growing)}`);
    await page.evaluate(() => window.__TEST_STATE__.pendingSend.resolve());
    await frames(5);
    const settled = await page.evaluate(() => {
      const viewport = window.__BOTS_DEBUG__.getScrollViewport();
      return {
        gap: viewport.scrollHeight - viewport.scrollTop - viewport.clientHeight,
        latestHidden: document.getElementById("btn-latest").hidden,
      };
    });
    expect(settled.gap <= 2 && settled.latestHidden && await streamIsGone(live),
      `a resolved pending send stays at the bottom with latest hidden: ${JSON.stringify(settled)}`);
    await tell(writing("확정 뒤 이어지는 답변\n\n" + "다음 본문\n\n".repeat(24)));
    await live.waitFor();
    await frames(4);
    const following = await measure();
    expect(following.overlap <= 1 && following.gap <= 2 && await page.locator("#btn-latest").isHidden(),
      `a stream after send settlement keeps following the bottom: ${JSON.stringify(following)}`);
  }, scene);

  await stageB2Case(page, baseUrl, "bubbles: a reader who scrolled up is left where they are, one at the end is carried", async () => {
    await page.locator('#transcript-items .bots-msg[data-seq="8"]').waitFor();
    await page.evaluate(() => {
      const base = Date.now();
      for (let n = 0; n < 40; n += 1) {
        window.__TEST_STATE__.deltaListener({
          kind: "turn_completed", bot_id: n % 2 ? "bot-research" : "bot-reviewer", channel_id: "ch-main", mood: "responded",
          message: {
            seq: 100 + n, channel_id: "ch-main", sender_id: n % 2 ? "bot-research" : "bot-reviewer", kind: "bot",
            text: `채움 ${n}번\n${"긴 줄 ".repeat(n % 5 * 6)}`, reply_to_seq: null, created_at_ms: base + n * 1000,
          },
        });
      }
    });
    await page.locator('#transcript-items .bots-msg[data-seq="139"]').waitFor();
    await frames(4);
    const gap = () => page.evaluate(() => {
      const box = document.getElementById("transcript-viewport");
      return Math.round(box.scrollHeight - box.scrollTop - box.clientHeight);
    });
    const topRow = () => page.evaluate(() => {
      const view = document.getElementById("transcript-viewport").getBoundingClientRect();
      const row = [...document.querySelectorAll("#transcript-items .bots-msg")].find((node) => node.getBoundingClientRect().bottom > view.top + 1);
      return { seq: row.dataset.seq, top: Math.round(row.getBoundingClientRect().top - view.top), scroll: Math.round(document.getElementById("transcript-viewport").scrollTop) };
    });
    const where = (seq) => page.evaluate((seq) => {
      const view = document.getElementById("transcript-viewport").getBoundingClientRect();
      return Math.round(document.querySelector(`#transcript-items .bots-msg[data-seq="${seq}"]`).getBoundingClientRect().top - view.top);
    }, seq);
    expect(await gap() <= 2, `1.1.202 scroll: a window opened on a room starts at its end: ${await gap()}`);
    const overflowAnchor = await page.evaluate(() => getComputedStyle(document.getElementById("transcript-viewport")).overflowAnchor);
    expect(overflowAnchor === "none", `1.1.202 scroll: transcript viewport turns off native scroll anchoring (overflow-anchor: ${overflowAnchor})`);

    // The reader goes up to the middle and reads.
    await page.evaluate(() => {
      const box = document.getElementById("transcript-viewport");
      box.scrollTop = (box.scrollHeight - box.clientHeight) / 2;
    });
    await frames(4);
    await pause(page, 80);
    const reading = await topRow();
    const latest = page.locator("#btn-latest");
    expect(await latest.isVisible(), "reading history offers a return to the newest message");

    // A row wholly above them grows (an image arrives, a font loads): they keep their line.
    const grew = await page.evaluate(() => {
      const view = document.getElementById("transcript-viewport").getBoundingClientRect();
      const above = [...document.querySelectorAll("#transcript-items .bots-msg")].reverse().find((node) => node.getBoundingClientRect().bottom <= view.top - 1);
      if (!above) return null;
      const filler = document.createElement("div");
      filler.style.height = "120px";
      above.appendChild(filler);
      return above.dataset.seq;
    });
    expect(grew !== null, "1.1.202 scroll: a row stands wholly above the reader to grow");
    await frames(4);
    await pause(page, 80);
    const afterGrowth = await where(reading.seq);
    expect(Math.abs(afterGrowth - reading.top) <= 2, `1.1.202 scroll: a row growing above the reader does not move what they read: ${reading.top} -> ${afterGrowth}`);

    // Words arrive and a reply is kept while they read: they stay exactly where they are.
    const scrollBefore = (await topRow()).scroll;
    await tell(writing("읽는 동안 흐르는 말"));
    await live.locator("#live-stream-text").getByText("읽는 동안 흐르는 말").waitFor();
    await tell(writing("읽는 동안 흐르는 말\n\n" + "더 긴 말 ".repeat(40)));
    await frames(3);
    const kept = await page.evaluate(() => window.__BOTS_DEBUG__.getMessageCount());
    await tell(said(200, "읽는 동안 도착한 답"));
    await page.waitForFunction((count) => window.__BOTS_DEBUG__.getMessageCount() === count + 1, kept);
    await frames(4);
    await pause(page, 80);
    const staying = await topRow();
    const stayed = await where(reading.seq);
    expect(Math.abs(stayed - reading.top) <= 2 && Math.abs(staying.scroll - scrollBefore) <= 2 && await gap() > 100,
      `1.1.202 scroll: new words and a new reply do not pull a reader who scrolled up: ${JSON.stringify({ reading, stayed, scrollBefore, now: staying.scroll, gap: await gap() })}`);

    // A partially clipped top row (top < 0) must not double-anchor when a row wholly above it grows.
    await page.evaluate(() => {
      const box = document.getElementById("transcript-viewport");
      const view = box.getBoundingClientRect();
      const row = [...document.querySelectorAll("#transcript-items .bots-msg")].find((node) => node.getBoundingClientRect().bottom > view.top + 1);
      if (row) {
        const rect = row.getBoundingClientRect();
        const offset = Math.round(rect.top - view.top);
        if (offset >= -4) box.scrollTop += Math.max(20, Math.round(rect.height / 2));
      }
    });
    await frames(4);
    await pause(page, 80);
    const midReading = await topRow();
    expect(midReading.top < 0, `1.1.202 scroll: mid-row scroll leaves the top visible row partially above the viewport: ${JSON.stringify(midReading)}`);
    const midGrew = await page.evaluate(() => {
      const view = document.getElementById("transcript-viewport").getBoundingClientRect();
      const above = [...document.querySelectorAll("#transcript-items .bots-msg")].reverse().find((node) => node.getBoundingClientRect().bottom <= view.top - 1 && !node.querySelector("[data-anchor-filler]"));
      if (!above) return null;
      const filler = document.createElement("div");
      filler.dataset.anchorFiller = "1";
      filler.style.height = "120px";
      above.appendChild(filler);
      return above.dataset.seq;
    });
    expect(midGrew !== null, "1.1.202 scroll: a row stands wholly above the mid-row reader to grow");
    await frames(4);
    await pause(page, 80);
    const midAfterGrowth = await where(midReading.seq);
    expect(Math.abs(midAfterGrowth - midReading.top) <= 2,
      `1.1.202 scroll: mid-row reader does not jump when a row above grows: ${midReading.top} -> ${midAfterGrowth} (scroll ${midReading.scroll} -> ${(await topRow()).scroll})`);

    // The reader can return explicitly, including from the keyboard.
    await latest.press("Enter");
    await frames(4);
    await pause(page, 80);
    expect(await latest.isHidden() && await page.locator("#transcript-viewport").evaluate((box) => box === document.activeElement),
      "returning hides the button and leaves focus in the conversation");
    expect(await gap() <= 2, `1.1.202 scroll: the reader is at the end: ${await gap()}`);
    await tell(writing("끝에서 읽는 말"));
    await live.locator("#live-stream-text").getByText("끝에서 읽는 말").waitFor();
    for (const lines of [3, 9, 20]) {
      await tell(writing("끝에서 읽는 말\n\n" + Array.from({ length: lines }, (_, n) => `- 줄 ${n + 1}`).join("\n")));
      await live.locator("li").nth(lines - 1).waitFor();
      await frames(3);
      expect(await gap() <= 2, `1.1.202 scroll: a bubble growing to ${lines} lines carries the reader at the end with it: ${await gap()}`);
    }
    await tell(said(201, "끝에서 받은 답"));
    await page.locator('#transcript-items .bots-msg[data-seq="201"]').waitFor();
    await frames(4);
    await pause(page, 80);
    expect(await gap() <= 2 && await streamIsGone(live), `1.1.202 scroll: and the reply that ends it is at the end too: ${await gap()}`);

    // A wheel reader can also rejoin without pressing the button. Two simultaneous
    // streams shrink and grow independently as the completed rows replace them.
    await page.locator("#transcript-viewport").hover();
    await page.mouse.wheel(0, -reading.scroll);
    await latest.waitFor();
    await page.mouse.wheel(0, await gap() + reading.scroll);
    await latest.waitFor({ state: "hidden" });
    const peer = "bot-reviewer";
    await tell(writing("첫 번째 답변\n\n".repeat(18)));
    await tell({ ...writing("두 번째 답변\n\n".repeat(20)), bot_id: peer });
    await live.locator(".bots-live-slot").nth(1).waitFor();
    await frames(4);
    expect(await gap() <= 2, `both live replies follow the wheel back to the end: ${await gap()}`);
    await tell(said(202, "짧은 답변"));
    await tell({ ...writing("두 번째 답변\n\n".repeat(25)), bot_id: peer });
    await frames(4);
    expect(await gap() <= 2 && await latest.isHidden(), `the second stream still follows the first completion: ${await gap()}`);
    await tell({ ...said(203, "두 번째 답변\n\n".repeat(26), { sender_id: peer }), bot_id: peer });
    await frames(4);
    expect(await gap() <= 2 && await streamIsGone(live), `the last completed reply stays at the bottom: ${await gap()}`);
  }, scene);
}

/* The conversation scene as two pictures, dark and light, in Korean: two days of talk in bubbles, a turn being written,
 * rooms named in Korean with one unread. `BOTS_SHOTS_ONLY=<name>` takes only these, as <name>-dark-ko.png and
 * <name>-light-ko.png, so one build's window can be set beside another's. */
async function shootConversation(page, baseUrl, name) {
  await stageB2Case(page, baseUrl, "the conversation scene, in pictures", async () => {
    // Tall enough for the whole scene to be seen at once.
    await page.setViewportSize({ width: 1440, height: 1120 });
    await page.locator('#transcript-items .bots-msg-text').last().waitFor();
    await page.evaluate(() => {
      const tell = window.__TEST_STATE__.deltaListener;
      tell({
        kind: "peer_reply", bot_id: "bot-reviewer", channel_id: "ch-3f9a7c10",
        message: { seq: 7001, channel_id: "ch-3f9a7c10", sender_id: "bot-reviewer", kind: "bot", text: "시안을 올렸어요.", reply_to_seq: null, created_at_ms: Date.now() },
      });
      tell({
        kind: "turn_streaming", bot_id: "bot-research", channel_id: "ch-main", mood: "working",
        live_text: "다시 정리해 볼게요.\n\n1. **요구 사항**을 읽고\n2. 화면 구성을 비교해요",
      });
    });
    await page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))));
    await pause(page, 300);
    for (const theme of ["dark", "light"]) {
      await page.evaluate((theme) => {
        window.__TEST_STATE__.settings.theme = theme;
        window.__TEST_STATE__.settingsListener({ payload: { keys: ["theme"] } });
      }, theme);
      await page.waitForFunction((theme) => document.documentElement.dataset.theme === theme && document.documentElement.lang === "ko", theme);
      await pause(page, 250);
      await page.screenshot({ path: join(SCREENSHOT_DIR, `${name}-${theme}-ko.png`), fullPage: false });
    }
    await page.setViewportSize({ width: 1440, height: 900 });
  }, "&bubbles");
}

/* What the backend says of a turn that offered the person only a wider allow than once: nothing was allowed. */
const NO_ONE_TIME_ALLOW = "bot `bot-research` could not be allowed: the request offers no one-time allow";
const NO_ONE_TIME_ALLOW_KO = "이 도구가 한 번만 허용하는 선택지를 주지 않아, 안전을 위해 아무것도 허용하지 않고 이 차례를 멈췄습니다.";

/* A reply of `size` characters in Markdown, as a long answer is: headings, a numbered and a bulleted list, a table,
 * a link, a code fence and Korean sentences, cut at `size`. */
function longMarkdownReply(size) {
  const section = (n) => [
    `## ${n}단계 점검 결과`,
    "",
    `이 단계에서는 **${n}번째 모듈**의 *동작*을 확인했고 \`cfg_${n}\` 값은 [문서](https://example.com/docs/${n})에 적었습니다. 한국어 문장이 길게 이어져도 줄바꿈과 단락이 자연스럽게 읽혀야 하므로, 이 문단은 일부러 여러 문장으로 씁니다. 두 번째 문장은 원인을 설명하고, 세 번째 문장은 다음 할 일을 정리합니다.`,
    "",
    `1. 입력을 읽고 검증합니다 (${n}-1)`,
    `2. 결과를 계산하고 기록합니다 (${n}-2)`,
    `3. 실패하면 이유를 사람의 말로 알립니다 (${n}-3)`,
    "",
    `- 확인한 파일: \`src/module_${n}.rs\``,
    "- 남은 위험: 낮음, 다음 단계에서 다시 봅니다",
    `- 담당: 봇 ${n}`,
    "",
    "| 항목 | 값 | 비고 |",
    "| --- | --- | --- |",
    `| 지연 시간 | ${n * 3} ms | 허용 범위 |`,
    `| 메모리 | ${n * 7} MB | 기준 이하 |`,
    "| 오류 | 0 | 없음 |",
    "",
    "```rust",
    `fn step_${n}(input: &str) -> Result<usize, String> {`,
    "    let words = input.split_whitespace().count();",
    '    if words == 0 { return Err("빈 입력".to_string()); }',
    `    Ok(words * ${n})`,
    "}",
    "```",
    "",
  ].join("\n");
  let out = "# 점검 보고서\n\n";
  for (let n = 1; out.length < size; n += 1) out += section(n);
  return out.slice(0, size);
}

/* Slice-1 review (1.1.202): the next bot's reply is stopped without a red failure, a turn refused for a wide allow says
 * why, a card refused mid-turn leaves the Stop button, and a turn being written is told once when it starts and once
 * when it ends instead of on every tick, however long its reply grows. */
async function checkSliceOneReview(page, baseUrl) {
  const composer = page.locator("#composer-input");
  const send = page.locator("#btn-send");
  const stop = page.locator("#btn-stop-turn");
  const info = page.locator("#last-compile-info");
  const live = page.locator("#live-stream-banner");
  const status = page.locator("#live-stream-status");
  const frames = (count = 2) => page.evaluate((count) => new Promise((resolve) => {
    const next = (left) => (left === 0 ? resolve() : requestAnimationFrame(() => next(left - 1)));
    next(count);
  }), count);
  const tell = (event) => page.evaluate((event) => window.__TEST_STATE__.deltaListener(event), event);
  const writing = (live_text, bot_id = "bot-research") => ({ kind: "turn_streaming", bot_id, channel_id: "ch-main", mood: "working", ...(live_text ? { live_text } : {}) });
  const request = (id, kind, extra = {}) => ({
    kind: "approval_requested", bot_id: "bot-research", channel_id: "ch-main", mood: "waiting",
    approval: { id, bot_id: "bot-research", channel_id: "ch-main", tool: "Bash", summary: "테스트를 실행합니다", created_at_ms: Date.now(), status: "pending", kind, questions: [], ...extra },
  });
  const catalogs = Object.fromEntries(await Promise.all(["en", "es", "ja", "zh"].map(async (locale) => [locale, await catalogWords(locale)])));
  const setLocale = async (locale) => {
    await page.evaluate((locale) => {
      window.__TEST_STATE__.settings.locale = locale;
      window.__TEST_STATE__.settingsListener({ payload: { keys: ["locale"] } });
    }, locale);
    await page.locator(`html[lang="${locale}"]`).waitFor();
    await page.waitForFunction((words) => document.getElementById("inspector-tab-memory").textContent.trim() === words, CHROME_WORDS[locale].roleMemory);
  };
  // What the status region is told, one entry for each change of its words, however many come in one frame.
  const watchTold = () => page.evaluate(() => {
    const region = document.getElementById("live-stream-status");
    window.__told = [];
    new MutationObserver((records) => {
      for (const record of records) window.__told.push(record.addedNodes[0]?.data ?? "");
    }).observe(region, { childList: true, characterData: true, subtree: true });
  });
  const toldSince = () => page.evaluate(() => window.__told.splice(0));
  const toldAs = (got, want, what) => expect(JSON.stringify(got) === JSON.stringify(want),
    `slice-1 review 5 (${what}): told ${JSON.stringify(got)}, wanted ${JSON.stringify(want)}`);
  const startOf = (name) => `${name} 쓰는 중…`;
  const doneOf = (name) => `${name}의 응답이 도착했습니다`;
  const stoppedOf = (name) => `${name}의 응답을 중지했습니다`;

  await stageB2Case(page, baseUrl, "Stop on the next bot's reply ends it without a red failure", async () => {
    await page.evaluate(() => {
      window.__TEST_STATE__.holdPeerReply = true;
      window.__TEST_STATE__.deltaListener({
        kind: "relay_paused",
        channel_id: "ch-main",
        pending_relay: { channel_id: "ch-main", waiting_peer_ids: ["bot-reviewer"], total_replies_used: 2, max_replies: 2 },
      });
    });
    await page.locator("#btn-continue-relay").click();
    await page.waitForFunction(() => Boolean(window.__TEST_STATE__.pendingPeer));
    await tell(writing("이어서 쓰는 중", "bot-reviewer"));
    await stop.waitFor();
    await stop.click();
    await info.filter({ hasText: "응답을 중지했습니다" }).waitFor();
    expect(/디자이너의 응답을 중지했습니다/.test(await info.textContent()) && !(await info.textContent()).includes(GENERIC_FAILURE),
      `slice-1 review 3: the stop is said as a stop: ${JSON.stringify(await info.textContent())}`);
    const calls = await page.evaluate(() => window.__TEST_STATE__.cancelCalls ?? []);
    expect(calls.length === 1 && calls[0].bot_id === "bot-reviewer" && calls[0].channel_id === "ch-main" && calls[0].hand === "person",
      `slice-1 review 3: one person-only stop naming the peer: ${JSON.stringify(calls)}`);
    await stop.waitFor({ state: "hidden" });
    expect(await stop.isHidden(), "slice-1 review 3: the stop button leaves with the turn");
    expect(await streamIsGone(live), "slice-1 review 3: the stopped peer's bubble is gone");
  });

  await stageB2Case(page, baseUrl, "a turn refused for a wide allow says why, in every language", async () => {
    for (const locale of ["ko", "en", "es", "ja", "zh"]) {
      await setLocale(locale);
      const want = locale === "ko" ? NO_ONE_TIME_ALLOW_KO : catalogs[locale]["bots.errNoOneTimeAllow"];
      const generic = locale === "ko" ? GENERIC_FAILURE : catalogs[locale]["bots.errGeneric"];
      expect(Boolean(want?.trim()), `slice-1 review 4 (${locale}): the catalog has a sentence for it`);
      await page.evaluate((words) => { window.__TEST_STATE__.nextSendError = words; }, NO_ONE_TIME_ALLOW);
      await composer.fill("권한이 필요한 일을 해 주세요");
      await send.click();
      await page.waitForFunction((words) => document.getElementById("last-compile-info").textContent.includes(words), want).catch(() => {});
      const shown = (await info.textContent()).trim();
      expect(shown.endsWith(want) && !shown.includes(generic) && !/could not be allowed/.test(shown),
        `slice-1 review 4 (${locale}): the refusal is told as ${JSON.stringify(want)}, not the generic retry: ${JSON.stringify(shown)}`);
      expect(await composer.inputValue() === "권한이 필요한 일을 해 주세요", `slice-1 review 4 (${locale}): the person's words are given back`);
    }
    await setLocale("ko");
  });

  await stageB2Case(page, baseUrl, "Stop stays when a card is refused while the turn goes on", async () => {
    await page.evaluate(() => { Object.assign(window.__TEST_STATE__, { sendStreamOnly: true, sendStreamMood: "working" }); });
    await composer.fill("승인이 필요한 일을 해 주세요");
    await send.click();
    await stop.waitFor();
    const resolved = () => page.evaluate(() => window.__TEST_STATE__.resolveCalls ?? []);

    await tell(request("a-1", "approval"));
    const card = page.locator(".bots-approval-card:not(.bots-question-card)").filter({ hasText: "테스트를 실행합니다" });
    await card.waitFor();
    expect(await stop.isVisible(), "slice-1 review 7: a turn waiting on a card can be stopped");
    await card.getByRole("button", { name: "거절", exact: true }).click();
    await card.waitFor({ state: "detached" });
    await frames(3);
    expect(await stop.isVisible() && await stop.isEnabled() && (await resolved()).at(-1)?.decision === "deny",
      "slice-1 review 7: after 거절 the turn goes on and 중지 stays");

    await tell(writing("거절을 받고 이어서 씁니다"));
    await tell(request("q-7", "question", {
      tool: "request_user_input", summary: "request_user_input",
      questions: [{ id: "ok", header: "", question: "계속할까요?", options: [{ label: "네", description: "" }], other: false }],
    }));
    const question = page.locator(".bots-question-card");
    await question.waitFor();
    await question.getByRole("button", { name: "답하지 않기", exact: true }).click();
    await question.waitFor({ state: "detached" });
    await frames(3);
    expect(await stop.isVisible() && await stop.isEnabled() && (await resolved()).at(-1)?.decision === "deny",
      "slice-1 review 7: after 답하지 않기 the turn goes on and 중지 stays");

    await tell(writing("답을 받지 못해도 마무리합니다"));
    await stop.click();
    await info.filter({ hasText: "응답을 중지했습니다" }).waitFor();
    await stop.waitFor({ state: "hidden" });
  });

  await stageB2Case(page, baseUrl, "a turn is told when it starts and when it ends, never on each tick", async () => {
    expect(await status.count() === 1 && await status.getAttribute("role") === "status" && await status.getAttribute("aria-live") === "polite"
      && await status.evaluate((node) => node.classList.contains("sr-only") && node.textContent === ""),
      "slice-1 review 5: one polite status region, out of sight, says nothing until a turn is on");
    await page.evaluate(() => {
      const region = document.getElementById("live-stream-status");
      window.__told = [];
      new MutationObserver(() => window.__told.push(region.textContent)).observe(region, { childList: true, characterData: true, subtree: true });
    });
    const told = () => page.evaluate(() => window.__told.slice());

    await tell(writing());
    await live.waitFor();
    await frames(3);
    for (let n = 1; n <= 12; n += 1) {
      await tell(writing(`쓰는 중 ${"단어 ".repeat(n * 4)}`));
      await frames(1);
    }
    expect(JSON.stringify(await told()) === JSON.stringify(["기획봇 쓰는 중…"]),
      `slice-1 review 5: thirteen ticks are told once, as the start: ${JSON.stringify(await told())}`);
    expect(await live.evaluate((node) => node.closest("[aria-live], [role=status], [role=log]") === null && !node.hasAttribute("aria-live")),
      "slice-1 review 5: the bubble that changes on every tick is not a live region");

    await tell({
      kind: "turn_completed", bot_id: "bot-research", channel_id: "ch-main", mood: "responded",
      message: { seq: 501, channel_id: "ch-main", sender_id: "bot-research", kind: "bot", text: "끝났습니다.", reply_to_seq: null, created_at_ms: Date.now() },
    });
    await frames(3);
    expect(JSON.stringify(await told()) === JSON.stringify(["기획봇 쓰는 중…", "기획봇의 응답이 도착했습니다"]),
      `slice-1 review 5: the reply is told once: ${JSON.stringify(await told())}`);

    await tell(writing("멈출 말"));
    await frames(2);
    await tell({ kind: "turn_cancelled", bot_id: "bot-research", channel_id: "ch-main", mood: "idle" });
    await frames(3);
    expect(JSON.stringify((await told()).slice(2)) === JSON.stringify(["기획봇 쓰는 중…", "기획봇의 응답을 중지했습니다"]),
      `slice-1 review 5: a stopped turn is told as a start and a stop: ${JSON.stringify(await told())}`);

    for (const locale of ["en", "es", "ja", "zh"]) {
      await setLocale(locale);
      await tell(writing());
      await frames(2);
      const want = catalogs[locale]["bots.writingNamed"].replace("{{name}}", "기획봇");
      expect(await status.textContent() === want, `slice-1 review 5 (${locale}): the start is told in the window's language: ${JSON.stringify(await status.textContent())}`);
      await tell({ kind: "turn_cancelled", bot_id: "bot-research", channel_id: "ch-main", mood: "idle" });
      await frames(2);
      expect(await status.textContent() === catalogs[locale]["bots.turnStopped"].replace("{{bot}}", "기획봇"),
        `slice-1 review 5 (${locale}): the stop is told in the window's language: ${JSON.stringify(await status.textContent())}`);
    }
    await setLocale("ko");
  }, "&bubbles");

  /* The runtime sets a bot at rest (`bot_mood`, no words) before it sends the reply (`turn_completed`, `peer_reply`,
   * `routine_completed`) or the stop (`turn_cancelled`), so the rest must neither wipe the region nor stand for the end. */
  await stageB2Case(page, baseUrl, "a turn is told at its end when the bot rests before its reply, as the runtime sends them", async () => {
    await watchTold();
    const rests = (bot_id, mood = "responded") => ({ kind: "bot_mood", bot_id, channel_id: "ch-main", mood, live_text: null, message: null });
    const stops = (bot_id) => ({ kind: "turn_cancelled", bot_id, channel_id: "ch-main", mood: "idle", live_text: null, message: null });
    const replies = (kind, bot_id, seq) => ({
      kind, bot_id, channel_id: "ch-main", mood: "responded", live_text: null,
      message: { seq, channel_id: "ch-main", sender_id: bot_id, kind: kind === "peer_reply" ? "peer_relay" : "bot", text: `답 ${seq}`, reply_to_seq: null, created_at_ms: Date.now() },
    });

    for (const [kind, seq] of [["turn_completed", 601], ["peer_reply", 602], ["routine_completed", 603]]) {
      await tell(writing());
      await frames(2);
      await tell(rests("bot-research"));
      await frames(3);
      toldAs(await toldSince(), [startOf("기획봇")], `${kind}: the bot at rest says nothing and leaves its start standing`);
      expect(await streamIsGone(live), `slice-1 review 5 (${kind}): the bubble leaves when the bot rests`);
      await tell(replies(kind, "bot-research", seq));
      await frames(3);
      toldAs(await toldSince(), [doneOf("기획봇")], `${kind}: the reply that follows the rest is told once`);
    }

    const relay = [
      writing("", "bot-research"), rests("bot-research"), replies("turn_completed", "bot-research", 611),
      writing("", "bot-reviewer"), rests("bot-reviewer"), replies("peer_reply", "bot-reviewer", 612),
    ];
    const relayed = [startOf("기획봇"), doneOf("기획봇"), startOf("디자이너"), doneOf("디자이너")];
    for (const event of relay) {
      await tell(event);
      await frames(2);
    }
    toldAs(await toldSince(), relayed, "two bots one after the other, a frame between events");
    await page.evaluate((events) => events.forEach((event) => window.__TEST_STATE__.deltaListener(event)), relay.map((event) => (
      event.message ? { ...event, message: { ...event.message, seq: event.message.seq + 10 } } : event)));
    await frames(3);
    toldAs(await toldSince(), relayed, "two bots one after the other, every event in one frame");

    for (const [order, events] of [
      ["the stop and then the rest", [stops("bot-research"), rests("bot-research", "idle")]],
      ["the rest and then the stop", [rests("bot-research", "idle"), stops("bot-research")]],
    ]) {
      await tell(writing());
      await frames(2);
      for (const event of events) {
        await tell(event);
        await frames(2);
      }
      toldAs(await toldSince(), [startOf("기획봇"), stoppedOf("기획봇")], `${order}: a stopped turn is told as a stop, and the idle after it wipes nothing`);
      expect(await streamIsGone(live), `slice-1 review 5 (${order}): the stopped turn's bubble is gone`);
    }
  }, "&bubbles");

  /* The person's call can end before the frame that draws the reply's events: it must not wipe what they are about to say. */
  await stageB2Case(page, baseUrl, "a send that ends before the frame of its reply's events leaves the end to be told", async () => {
    await page.evaluate(() => { Object.assign(window.__TEST_STATE__, { sendStreamOnly: true, sendStreamMood: "working" }); });
    await watchTold();
    await composer.fill("답이 프레임보다 먼저 끝나는 차례");
    await send.click();
    await live.getByText("응답을 쓰는 중", { exact: true }).waitFor();
    const ended = await page.evaluate(async () => {
      const state = window.__TEST_STATE__;
      const real = window.requestAnimationFrame;
      const held = [];
      window.requestAnimationFrame = (run) => held.push(run);
      try {
        const at = Date.now();
        state.deltaListener({ kind: "bot_mood", bot_id: "bot-research", channel_id: "ch-main", mood: "responded", live_text: null, message: null });
        state.deltaListener({
          kind: "turn_completed", bot_id: "bot-research", channel_id: "ch-main", mood: "responded", live_text: null,
          message: { seq: at, channel_id: "ch-main", sender_id: "bot-research", kind: "bot", text: "마쳤습니다.", reply_to_seq: null, created_at_ms: at },
        });
        state.pendingSend.resolve();
        // The room's send lock lifts when the call ends; Send itself waits on the mood, which is drawn with the frame.
        for (let n = 0; n < 200 && document.getElementById("btn-send").dataset.mode === "locked"; n += 1) await new Promise((resolve) => setTimeout(resolve, 5));
        return document.getElementById("btn-send").dataset.mode !== "locked" && held.length > 0;
      } finally {
        window.requestAnimationFrame = real;
        for (const run of held) real(run);
      }
    });
    expect(ended, "slice-1 review 5: the send ended while the frame of its reply's events was still to come");
    await frames(3);
    toldAs(await toldSince(), [startOf("기획봇"), doneOf("기획봇")], "a send that ends first still lets its reply be told");
    expect(await streamIsGone(live), "slice-1 review 5: and the bubble is gone");
  });

  /* The person's Stop ends the held send as an error (`turn_cancelled`); the stop is told once, whichever call ends first. */
  await stageB2Case(page, baseUrl, "the person's Stop on a send is told as a stop whichever call ends first", async () => {
    await page.evaluate(() => { Object.assign(window.__TEST_STATE__, { sendStreamOnly: true, sendStreamMood: "working" }); });
    await watchTold();
    await composer.fill("멈출 차례");
    await send.click();
    await stop.waitFor();
    await stop.click();
    await info.filter({ hasText: "응답을 중지했습니다" }).waitFor();
    await stop.waitFor({ state: "hidden" });
    await frames(3);
    toldAs(await toldSince(), [startOf("기획봇"), stoppedOf("기획봇")], "the Stop button on a send is told as a start and a stop");
    expect(await streamIsGone(live), "slice-1 review 5: and the stopped turn's bubble is gone");

    // A send that ends as a stop with no event sent for it, before any Stop of this window answers: the call tells it.
    await page.evaluate(() => { Object.assign(window.__TEST_STATE__, { sendStreamOnly: true, sendStreamMood: "working" }); });
    await composer.fill("다른 곳에서 멈춘 차례");
    await send.click();
    await live.getByText("응답을 쓰는 중", { exact: true }).waitFor();
    await page.evaluate(() => window.__TEST_STATE__.pendingSend.reject("turn_cancelled"));
    await page.locator("#btn-send:not([disabled])").waitFor();
    await frames(3);
    toldAs(await toldSince(), [startOf("기획봇"), stoppedOf("기획봇")], "a send that ends as a stop is told as a stop, not wiped");
    expect(await streamIsGone(live), "slice-1 review 5: and that bubble is gone too");
  });

  await stageB2Case(page, baseUrl, "one streaming tick of a 20,000-character reply", async () => {
    const reply = longMarkdownReply(20_000);
    expect(reply.length === 20_000, "slice-1 review 5: the measured reply is 20,000 characters");
    await tell(writing(reply.slice(0, 19_000)));
    await frames(3);
    // A tick is the frame that draws one `turn_streaming`: the window's own work for it, then the page's layout.
    const costs = await page.evaluate(async ({ reply, count, step }) => {
      const next = () => new Promise((resolve) => requestAnimationFrame(resolve));
      const out = [];
      for (let n = 1; n <= count; n += 1) {
        let start = 0;
        const began = new Promise((resolve) => requestAnimationFrame(() => { start = performance.now(); resolve(); }));
        window.__TEST_STATE__.deltaListener({ kind: "turn_streaming", bot_id: "bot-research", channel_id: "ch-main", mood: "working", live_text: reply.slice(0, 19_000 + n * step) });
        const ended = new Promise((resolve) => requestAnimationFrame(() => {
          void document.body.offsetHeight;
          out.push(performance.now() - start);
          resolve();
        }));
        await Promise.all([began, ended]);
        await next();
      }
      return out;
    }, { reply, count: 40, step: 25 });
    const sorted = costs.slice().sort((a, b) => a - b);
    const median = (sorted[19] + sorted[20]) / 2;
    const p95 = sorted[Math.ceil(sorted.length * 0.95) - 1];
    console.log(`BOTS_TICK_20K ticks=${costs.length} chars=20000 median=${median.toFixed(2)}ms p95=${p95.toFixed(2)}ms max=${sorted.at(-1).toFixed(2)}ms (${loadNote()}; recorded, never judged)`);
    expect(await live.locator("h3").count() > 5 && await live.locator("table").count() > 0, "slice-1 review 5: the measured bubble shows the Markdown, drawn as it is");
  }, "&bubbles");
}

/* The discussion scene as two pictures, dark and light, in Korean: a room of three bots with its topic, what a
 * send will cost, each bot's answer in its bubble and the chair's conclusion card with `+1 round` below it.
 * `BOTS_SHOTS_ONLY=<name>` takes only these, as <name>-dark-ko.png and <name>-light-ko.png, so one build's window can
 * be set beside another's: a window from before the discussion draws the same fixtures without its header and card. */
async function shootDiscussion(page, baseUrl, name) {
  await stageB2Case(page, baseUrl, "the discussion scene, in pictures", async () => {
    await page.setViewportSize({ width: 1440, height: 1120 });
    await page.locator('#transcript-items .bots-msg[data-seq="5"]').waitFor();
    await page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))));
    for (const theme of ["dark", "light"]) {
      await page.evaluate((theme) => {
        window.__TEST_STATE__.settings.theme = theme;
        window.__TEST_STATE__.settingsListener({ payload: { keys: ["theme"] } });
      }, theme);
      await page.waitForFunction((theme) => document.documentElement.dataset.theme === theme && document.documentElement.lang === "ko", theme);
      await pause(page, 250);
      await page.screenshot({ path: join(SCREENSHOT_DIR, `${name}-${theme}-ko.png`), fullPage: false });
    }
    await page.setViewportSize({ width: 1440, height: 900 });
  }, "&discussion");
}

async function checkDiscussion(page, baseUrl) {
  const scene = "&discussion";
  const composer = page.locator("#composer-input");
  const cost = page.locator("#discussion-cost");
  const more = page.locator("#btn-more-round");
  const members = page.locator("#room-members > li");
  const memberIds = () => members.evaluateAll((rows) => rows.map((row) => row.dataset.botId));
  const makeChair = (id) => page.locator(`#room-members [data-bot-chair="${id}"]`);
  const openRoster = async () => {
    if (!await page.locator("#room-roster[open]").count()) await page.click("#btn-room-members");
  };
  const frames = () => page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  const setLocale = async (locale) => {
    await page.evaluate((locale) => {
      window.__TEST_STATE__.settings.locale = locale;
      window.__TEST_STATE__.settingsListener({ payload: { keys: ["locale"] } });
    }, locale);
    await page.locator(`html[lang="${locale}"]`).waitFor();
    await frames();
  };
  const enter = async (box, words) => {
    await box.fill(words);
    await frames();
  };

  await stageB2Case(page, baseUrl, "room defaults are per room, human-edited and overridden by mentions", async () => {
    const editor = page.locator("#room-modal");
    const choices = page.locator("#room-mode");
    const memory = page.locator("#room-memory");
    const open = async () => {
      await page.click("#btn-room-settings");
      await editor.waitFor();
    };
    await open();
    const modes = await page.evaluate(() => window.__TEST_STATE__.bootstrap.room_modes.map(({ id }) => id));
    expect(await choices.inputValue() === "auto" && await choices.locator("option").count() === modes.length,
      "an existing room defaults to auto and offers the server's mode catalog");
    for (const mode of modes) {
      await choices.selectOption(mode);
      expect(Boolean((await page.innerText("#room-mode-help")).trim()), `the room explains ${mode}`);
    }
    await choices.selectOption("review");
    await page.click("#room-notes summary");
    await memory.fill("출시 순서와 아직 합의하지 못한 조건을 구분해서 기록한다.");
    await page.screenshot({ path: join(SCREENSHOT_DIR, "room-settings.png"), animations: "disabled" });
    await page.click("#btn-room-modal-save");
    await editor.waitFor({ state: "hidden" });
    const sent = await page.evaluate(() => window.__TEST_STATE__.metaCalls.at(-1));
    expect(sent.hand === "person" && sent.preferences?.value.mode === "review"
      && sent.preferences.expected.mode === "auto" && sent.member_bot_ids === null,
      "saving the mode must not turn inherited membership into an explicit list");
    expect((await page.locator("#btn-ask-room").innerText()).trim() === "독립 평가" && (await cost.innerText()).startsWith("다른 봇의 이번 답변을 보지 않고"), "the composer names the room's own way first and says what it does");
    await openRoster();
    expect(await members.count() === 3 && !await page.locator("#room-members .bots-room-chair, #room-members [data-bot-chair]").count(), "independent reviews have no moderator, and nobody to make one");
    await page.locator('#bots-list [data-bot-ask="bot-writer"]').click();
    expect((await composer.inputValue()).includes("@문서봇"), "a bot's @ asks it directly in an independent room");
    await enter(composer, "@문서봇 확인해줘");
    expect((await cost.innerText()).includes("1턴"), "a direct tag overrides even independent review");
    await composer.press("Escape");
    await open();
    expect(await choices.inputValue() === "review" && await memory.inputValue() === sent.preferences.value.memory,
      "the selected mode and edited note come back together");
    await page.click("#btn-room-modal-cancel");
    await page.locator(".bots-room-memory-draft").first().click();
    expect((await memory.inputValue()).includes("2주") && (await memory.inputValue()).startsWith(sent.preferences.value.memory),
      "reviewing a conclusion includes its dissent and keeps the existing room notes");
    expect(await page.evaluate(() => window.__TEST_STATE__.metaCalls.length) === 1,
      "a proposed note is never saved without a second person action");
    const current = { mode: "everyone", memory: "다른 창에서 정한 조건" };
    await page.evaluate((saved) => { window.__TEST_STATE__.staleRoom = saved; }, current);
    await page.click("#btn-room-modal-save");
    await page.locator("#room-modal-hint").waitFor();
    expect((await memory.inputValue()).includes("2주") && (await page.innerText("#room-modal-hint")).includes("다른 곳"),
      "conflict leaves the new draft in the editor");
    expect((await editor.locator("#saved-room-notes").innerText()).includes(current.memory)
      && await choices.inputValue() === current.mode, "compare the saved note and retain changes to fields the person left alone");
    await page.evaluate(() => { window.__TEST_STATE__.staleRoom = null; });
    await memory.fill([current.memory, await memory.inputValue()].join("\n"));
    await page.click("#btn-room-modal-save");
    await editor.waitFor({ state: "hidden" });
    const resolved = await page.evaluate(() => window.__TEST_STATE__.metaCalls.at(-1).preferences);
    expect(resolved.expected.memory === current.memory && resolved.value.memory.includes("2주")
      && resolved.value.memory.includes(current.memory), "the second save checks the reviewed version");
    await enter(composer, "차례대로 한 가지씩 알려 주세요.");
    await composer.press("Enter");
    await page.waitForFunction(() => window.__TEST_STATE__.lastSendArgs);
    const audience = await page.evaluate(() => window.__TEST_STATE__.lastSendArgs.expected_room);
    const displayed = await memberIds();
    expect(audience.mode === current.mode && JSON.stringify(audience.members) === JSON.stringify(displayed),
      "pressing Enter binds both mode and roster to what the person saw");
  }, scene);

  await stageB2Case(page, baseUrl, "independent review keeps answers, failures and passes distinct", async () => {
    const roster = await memberIds();
    await page.evaluate((ids) => {
      const channel_id = "ch-main";
      const msg = (seq, kind, sender_id, text, fields = {}) => ({
        seq, channel_id, sender_id, text, kind, created_at_ms: Date.now(), reply_to_seq: 10, ...fields,
      });
      const members = ids.map((bot_id, index) => ({
        bot_id, state: ["failed", "answered", "passed"][index], seq: index + 11,
      }));
      window.__BOTS_DEBUG__.setBulkMessages([
        msg(10, "human", "person", "각자 독립적으로 검토해 주세요.", {reply_to_seq:null}),
        msg(11, "turn_failed", ids[0], "image_unsupported"),
        msg(12, "bot", ids[1], "작은 화면에서는 주요 버튼을 고정하는 편이 좋습니다."),
        msg(13, "discussion_skip", ids[2], ""),
        msg(14, "room_result", ids[0], "hidden internal payload", {room_result:{ mode:"review", members }}),
      ]);
    }, roster);
    const result = page.locator(".bots-room-result");
    const header = await result.locator("summary").innerText();
    expect(header.includes("1/3") && header.includes("실패 1") && header.includes("발언 넘김 1"),
      `the denominator is the original roster and only actual answers count: ${header}`);
    expect(await result.locator("section").count() === roster.length && (await result.innerText()).includes("작은 화면")
      && !(await result.innerText()).includes("internal payload"), "compare only saved answers under their own names");
    expect((await page.locator('[data-seq="11"]').innerText()).includes("이미지"), "image support is reported independently of account failures");
    expect((await result.locator("section").first().innerText()).includes("이미지"), "the comparison includes the safe retry reason");
    await page.screenshot({ path: join(SCREENSHOT_DIR, "room-report.png"), animations: "disabled" });
    await result.locator("section").nth(1).getByRole("button").press("Enter");
    expect(await page.evaluate(() => document.activeElement?.dataset.seq === "12"),
      "a comparison links back to the original saved answer");
    await page.setViewportSize({ width: 360, height: 640 });
    try {
      expect(await result.evaluate((node) => node.scrollWidth <= node.clientWidth), "the comparison fits a narrow room");
    } finally {
      await page.setViewportSize({ width: 1440, height: 900 });
    }
  }, scene);

  await stageB2Case(page, baseUrl, "a reaction focuses a specific view without sending anything", async () => {
    await page.evaluate(() => {
      const message = (seq, kind, sender_id, text, reply_to_seq) => ({
        seq, kind, sender_id, text, reply_to_seq, channel_id: "ch-main", created_at_ms: Date.now(),
      });
      window.__BOTS_DEBUG__.setBulkMessages([
        message(1, "human", "person", "어떤 순서로 출시하면 좋을까?", null),
        message(2, "bot", "bot-research", "새 기능은 모든 계정에 동시에 공개하자.", 1),
        message(3, "objection", "bot-reviewer", "먼저 작은 그룹에 공개하고 오류율을 확인하자.", 2),
      ]);
    });
    const reaction = page.locator('[data-seq="3"]');
    expect(await reaction.locator(".bots-reaction").innerText() === "반론", "the response states the relation");
    await reaction.locator(".bots-reply-ref").click();
    expect(await page.evaluate(() => document.activeElement?.dataset.seq === "2" && !window.__TEST_STATE__.lastSendArgs),
      "a reply to the preceding view stays actionable and local");
  }, scene);

  await stageB2Case(page, baseUrl, "compare independent views by member, regardless of arrival order", async () => {
    await page.click("#btn-room-settings");
    await page.selectOption("#room-mode", "review");
    await page.click("#btn-room-modal-save");
    await page.locator("#room-modal").waitFor({ state: "hidden" });
    const roster = await memberIds();
    const answers = [
      "기존 사용자부터 시작해요. 첫 주 재방문율을 보고 공개 범위를 넓히면 이탈 원인을 찾기 쉬워요.",
      "모바일에서는 주요 기능을 찾기 어려워요. 작은 화면에서 첫 작업을 마칠 수 있는지 먼저 확인하고 싶어요.",
      "첫 사용 안내는 준비됐어요. 다만 이전 버전으로 돌아가는 방법을 문서에 추가한 뒤 공개하는 편이 안전해요.",
    ];
    await page.evaluate(({ roster, answers }) => {
      const channel_id = "ch-main";
      const question = { channel_id, seq: 101, sender_id: "person", kind: "human", created_at_ms: Date.now(),
        text: "신제품을 다음 주에 바로 공개할까? 각자 검토해 줘." };
      window.__BOTS_DEBUG__.setBulkMessages([question]);
      const members = roster.map((bot_id, position) => ({
        bot_id, seq: question.seq + roster.length - position, state: "answered",
      }));
      const emit = (kind, message) => window.__TEST_STATE__.deltaListener({
        kind, channel_id, message: { ...message, channel_id, reply_to_seq: question.seq, created_at_ms: Date.now() },
      });
      for (const {bot_id, seq} of [...members].reverse()) {
        emit("turn_completed", { seq, sender_id: bot_id, kind: "bot", text: answers[roster.indexOf(bot_id)] });
      }
      emit("room_result", { seq: question.seq + members.length + 1, sender_id: roster[0],
        kind: "room_result", room_result: { mode: "review", members } });
    }, { roster, answers });
    const comparison = page.locator(".bots-room-comparison");
    await comparison.waitFor();
    const actual = await comparison.locator(".bots-msg-text").allTextContents();
    expect(JSON.stringify(actual) === JSON.stringify(answers), "parallel replies are compared in the room's order");
    await frames();
    await page.screenshot({ path: join(SCREENSHOT_DIR, "room-review.png"), animations: "disabled" });
    await page.setViewportSize({ width: 390, height: 844 });
    try {
      await frames();
      expect(await comparison.evaluate((element) => element.scrollWidth <= element.clientWidth), "review remains readable on mobile");
      await page.screenshot({ path: join(SCREENSHOT_DIR, "room-review-small.png"), animations: "disabled" });
    } finally {
      await page.setViewportSize({ width: 1440, height: 900 });
    }
  }, scene);

  await stageB2Case(page, baseUrl, "the original room reads IDE evidence and never mistakes a missing check for a pass", async () => {
    await page.evaluate(() => {
      const state = window.__TEST_STATE__;
      state.ideEvidence = { branch: "review", changed: 3, active: 1, checked: null, passed: null };
      state.deltaListener({
        kind: "ide_work", channel_id: "ch-main", message: {
          seq: 9, sender_id: "bot-research", kind: "ide_work", channel_id: "ch-main",
          created_at_ms: Date.now(), reply_to_seq: 5, text: "private reference",
        },
      });
    });
    const card = page.locator(".bots-ide-work");
    await card.getByText(/현재 버전 검사 결과 미확인/).waitFor();
    expect(!(await card.innerText()).includes("private reference"), "opaque link data is never displayed");
    const request = await page.evaluate(() => window.__TEST_STATE__.ideReads[0]);
    expect(request.channel_id === "ch-main" && request.seq === 9 && !("path" in request), "evidence reads use the room receipt, never a client path");
    await page.evaluate(() => {
      window.__TEST_STATE__.ideEvidence = { branch: "review", changed: 1, reports: 1, checked: 3, passed: 2, partial: true };
    });
    await card.getByRole("button").click();
    await card.getByText(/2\/3개 통과/).waitFor();
    expect((await card.innerText()).includes("일부 기록"), "a partial ledger cannot be mistaken for complete evidence");
    await page.screenshot({ path: join(SCREENSHOT_DIR, "ide-return.png"), animations: "disabled" });
    await page.evaluate(() => { window.__TEST_STATE__.ideEvidence = null; });
    await card.getByRole("button").click();
    await card.getByText(/현재 상태를 확인할 수 없습니다/).waitFor();
    expect(!(await card.innerText()).includes("2/3"), "an unavailable workspace clears the old result");
  }, scene);

  await stageB2Case(page, baseUrl, "room: the whole roster answers once, distinct from tagging or debate", async () => {
    const all = page.locator("#btn-reply-all");
    const roster = await memberIds();
    expect(roster.length > 1 && await members.locator(".bot-avatar").count() === roster.length,
      "the selected room shows each of its own members");
    expect(await page.locator('[data-channel-id="ch-main"] .bots-room-faces .bot-avatar').count() === roster.length,
      "the sidebar shows the same room, including only its members");
    await enter(composer, "@Studio");
    await page.locator('#mention-popup [data-bot-id="studio"]').click();
    expect(await composer.inputValue() === "@Studio Bot ", "the full mention search still reaches bots outside this room");
    await enter(composer, "");
    for (const code of ["en", "es", "ja", "zh", "ko"]) {
      await setLocale(code);
      expect((await all.getAttribute("title")).includes(String(roster.length)),
        `the room action states the real number of recipients in ${code}`);
    }
    await enter(composer, "@문서봇 한마디만 해 주세요");
    expect(await all.getAttribute("aria-checked") === "false", "an explicit mention cannot silently expand to the whole room");
    await enter(composer, "여기 있는 분들의 의견이 궁금해요.");
    await all.click();
    const text = await composer.inputValue();
    await page.evaluate(() => { window.__TEST_STATE__.sendStreamOnly = true; });
    await page.click("#btn-send");
    await page.waitForFunction(() => window.__TEST_STATE__.pendingSend);
    const args = await page.evaluate(() => window.__TEST_STATE__.lastSendArgs);
    expect(args.text === text && !args.discuss && args.bot_id === roster[0] && JSON.stringify(args.reply_all_to) === JSON.stringify(roster),
      `send one request naming the displayed roster, preserving the original text: ${JSON.stringify(args)}`);
    await page.evaluate((ids) => window.__TEST_STATE__.deltaListener({
      kind: "discussion_progress", channel_id: "ch-main", discussion_phase: "replies",
      discussion_completed: 1, discussion_total: ids.length, active_bot_ids: ids.slice(1),
    }), roster);
    await page.locator("#room-discussion-progress").waitFor();
    expect(await page.locator("#btn-send").isDisabled() && (await page.locator("#btn-stop-turn").innerText()).trim() === "전체 답변 중지",
      "one Stop, with no duplicate room send while answers are in progress");
    expect((await page.locator("#room-discussion-progress-text").textContent()).includes(`1/${roster.length}`),
      "individual replies show progress without promising a conclusion");
    await page.evaluate(() => {
      window.__TEST_STATE__.deltaListener({ kind: "discussion_progress", channel_id: "ch-main", discussion_phase: "done" });
      window.__TEST_STATE__.pendingSend.resolve();
    });
    await page.waitForFunction(() => !document.getElementById("btn-send").disabled);
    await enter(composer, "둘 중 누가 맡을까요?");
    await composer.press("Enter");
    await page.waitForFunction((previous) => window.__TEST_STATE__.lastSendArgs.text !== previous, text);
    expect(!await page.evaluate(() => "reply_all_to" in window.__TEST_STATE__.lastSendArgs),
      "the group action affects only the message it sent");
  }, scene);

  await stageB2Case(page, baseUrl, "discussion: header, cost, tag and card", async () => {
    await page.locator('#transcript-items .bots-msg[data-seq="5"]').waitFor();
    expect((await page.locator("#room-topic").textContent()) === "신제품 출시 순서 정하기", "discussion: the room's topic is one line in its header");
    expect(await page.getByRole("heading", { name: /#ch-main.*신제품 출시 순서 정하기/ }).isVisible() && await page.locator('#room-bar [aria-controls="room-modal"]').count() === 1, "the room heading is not another settings control");
    expect(await page.locator("#room-cost-details").isHidden() && await cost.innerText() === "진행자 기획봇에게 전송", "the composer names the chair without exposing accounts or turn caps");
    expect((await page.locator("#btn-room-members").innerText()).trim() === "봇 3명" && await members.first().isHidden(), "discussion: the room's bots are behind their faces");
    await openRoster();
    const labels = await members.evaluateAll((rows) => rows.map((row) => row.innerText.replace(/\s+/g, " ").trim()));
    expect(labels.join("|") === "기획봇 진행자|디자이너 진행자로 바꾸기|문서봇 진행자로 바꾸기", `discussion: three bots, the first the chair: ${JSON.stringify(labels)}`);

    await page.press("#room-details > summary", "Enter");
    expect(await members.first().isHidden(), "discussion: one of the bar's lists at a time");
    const expectedChairHint = "진행자(기획봇)가 혼자 답하거나 모두에게 묻고, 주제면 토론(최대 6턴)·업무면 분담(최대 5턴)합니다 · 사용 계정: 예제 구독 계정, 예제 API 계정 · 한 봇만 부르려면 @태그";
    const line = (await page.locator("#room-cost-details").innerText()).trim();
    expect(line === expectedChairHint, `discussion: the cost is said before the send: ${line}`);
    const discussBtn = page.locator("#btn-discuss");
    expect(await discussBtn.isVisible() && await discussBtn.isEnabled(), "discussion: #btn-discuss is visible and enabled in a multi-bot room");
    await enter(composer, "@문서봇 한마디만 해 주세요");
    expect((await cost.textContent()).trim() === "@문서봇만 응답 · 1턴", "discussion: a tag says it runs alone, without a split or the room's discussion");
    expect((await page.locator('#ask-choice [aria-checked="true"]').innerText()).trim() === "@문서봇", "discussion: a tag is the one pick");
    await composer.press("Escape");
    await enter(composer, "");
    expect((await page.locator("#room-cost-details").innerText()).trim() === expectedChairHint, "discussion: the cost line comes back when no one is tagged");
    expect(await page.locator("#btn-ask-room").getAttribute("aria-checked") === "true", "discussion: without the tag the room is back on its own way");

    // The extra round sits under the conclusion and says its cost first; a newer line takes it away.
    expect((await more.textContent()).trim() === "+1바퀴 더 (최대 4턴)" && await more.isVisible(), `discussion: +1 round says its cost: ${JSON.stringify(await more.textContent())} visible=${await more.isVisible()}`);

    // Fix #4: Even when a non-chair bot (디자이너) is selected in the sidebar, pre-send hint explicitly shows the receiving chair (기획봇) and ALL participating accounts,
    // and both normal #btn-send (discuss: false) and #btn-discuss (discuss: true) route untagged sends to the chair.
    await page.locator("#bots-list").getByRole("button", { name: /^디자이너/ }).click();
    await frames();
    const hintWithNonChairSelected = (await page.locator("#room-cost-details").textContent()).trim();
    expect(
      hintWithNonChairSelected === expectedChairHint && hintWithNonChairSelected.includes("기획봇") && hintWithNonChairSelected.includes("예제 구독 계정") && hintWithNonChairSelected.includes("예제 API 계정"),
      `discussion: selecting non-chair bot must still show chair + all participating accounts in pre-send hint: ${hintWithNonChairSelected}`,
    );
    await enter(composer, "출시 순서를 정해 주세요");
    await page.locator("#btn-send").click();
    await page.waitForFunction(() => window.__TEST_STATE__.counts.bots_send_message === 1);
    expect(await page.evaluate(() => window.__TEST_STATE__.lastSendArgs.bot_id === "bot-research" && window.__TEST_STATE__.lastSendArgs.discuss === false), "discussion: normal send goes to the chair with discuss: false");
    await page.waitForFunction(() => !document.getElementById("btn-send").disabled);
    await enter(composer, "주제 토론을 시작해 주세요");
    await discussBtn.click();
    await page.locator("#btn-send").click();
    await page.waitForFunction(() => window.__TEST_STATE__.counts.bots_send_message === 2);
    expect(await page.evaluate(() => window.__TEST_STATE__.lastSendArgs.bot_id === "bot-research" && window.__TEST_STATE__.lastSendArgs.discuss === true), "discussion: a picked discussion sends to the chair with discuss: true");
    await page.waitForFunction(() => !document.getElementById("btn-send").disabled);
    await enter(composer, "@문서봇 정리만 부탁해요");
    await composer.press("Escape");
    await page.locator("#btn-send").click();
    await page.waitForFunction(() => window.__TEST_STATE__.counts.bots_send_message === 3);
    expect(await page.evaluate(() => window.__TEST_STATE__.lastSendArgs.bot_id === "bot-writer" && window.__TEST_STATE__.lastSendArgs.discuss === false), "discussion: a tagged send goes to the tagged bot with discuss: false");

    expect(await more.isHidden(), "discussion: +1 round goes once a newer line stands under the conclusion");
    // The conclusion card: two cells, and one line of what is still disputed, only when someone disputes.
    const card = await page.evaluate(() => {
      const box = document.querySelector('#transcript-items .bots-msg[data-seq="5"] .bots-conclusion');
      return box && {
        titles: [...box.querySelectorAll(".bots-conclusion-title")].map((node) => node.textContent),
        cells: box.querySelectorAll(".bots-conclusion-cell").length,
        dissent: box.querySelector(".bots-conclusion-dissent")?.textContent ?? null,
        next: [...box.querySelectorAll(".bots-conclusion-cell")][1]?.querySelectorAll("li").length ?? 0,
        raw: box.textContent.includes("CONCLUSION:") || box.textContent.includes("NEXT:"),
      };
    });
    expect(card && card.cells === 2 && card.titles.join("|") === "결론|다음에 할 일" && card.next === 2 && !card.raw, `discussion: the card has two cells: ${JSON.stringify(card)}`);
    expect(card?.dissent?.startsWith("남은 이견") && card.dissent.includes("2주"), `discussion: one line of dissent: ${card?.dissent}`);
    expect(await page.locator('#transcript-items .bots-msg[data-seq="4"] .bots-msg-time, #transcript-items .bots-msg[data-seq="3"] .bots-msg-time').count() >= 1, "discussion: bubbles keep their times");
    expect(await page.locator('#transcript-items .bots-msg[data-seq="3"] .bots-msg-avatar .bot-avatar').count() === 1, "discussion: bubbles keep their faces");

  }, scene);

  await stageB2Case(page, baseUrl, "discussion: +1 round, a bot standing aside, and Stop", async () => {
    await page.locator('#transcript-items .bots-msg[data-seq="5"]').waitFor();
    await page.evaluate(() => { window.__TEST_STATE__.holdRound = true; });
    await more.click();
    await page.waitForFunction(() => window.__TEST_STATE__.counts.bots_discussion_round === 1);
    const press = await page.evaluate(() => window.__TEST_STATE__.roundCalls[0]);
    expect(press.hand === "person" && press.channel_id === "ch-main", `discussion: +1 round is the person's press: ${JSON.stringify(press)}`);
    expect(await more.isDisabled() && await page.locator("#btn-send").isDisabled(), "discussion: the room is held while the round runs");
    // A turn of the round is on: Stop is there to press, labeled for the active discussion.
    await page.evaluate(() => window.__TEST_STATE__.deltaListener({ kind: "turn_streaming", bot_id: "bot-reviewer", channel_id: "ch-main", mood: "working" }));
    await frames();
    expect(await page.locator("#btn-stop-turn").isVisible(), "discussion: Stop is offered during any turn of the round");
    expect((await page.locator("#btn-stop-turn").textContent()).trim() === "토론 중지" && (await page.locator("#btn-stop-turn").getAttribute("title")).includes("진행 중인 토론"), "discussion: Stop button uses discussion wording during active room discussion");
    await page.evaluate(() => window.__TEST_STATE__.releaseRound());
    await page.locator('#transcript-items .bots-msg-note:has-text("덧붙일 말이 없어 넘어갔어요")').first().waitFor();
    const skips = await page.locator('#transcript-items .bots-msg-note').count();
    expect(skips === 2, `discussion: a bot that stood aside is a quiet note, not a padded turn: ${skips}`);
    const conclusions = await page.locator("#transcript-items .bots-conclusion").count();
    expect(conclusions === 2, `discussion: the chair's updated card follows: ${conclusions}`);
    expect(await more.isEnabled(), "discussion: +1 round is offered again under the new card");
  }, scene);

  await stageB2Case(page, baseUrl, "discussion: the room's bots and settings", async () => {
    await page.locator('#transcript-items .bots-msg[data-seq="5"]').waitFor();
    // The keyboard reaches the bots behind the faces, and each stop shows the 2px ring every control here shows.
    await page.press("#btn-room-members", "Enter");
    await page.keyboard.press("Tab");
    const ring = await page.evaluate(() => {
      const style = getComputedStyle(document.activeElement);
      return { chair: document.activeElement.dataset.botChair, style: style.outlineStyle, width: style.outlineWidth };
    });
    expect(ring.chair === "bot-reviewer" && ring.style === "solid" && ring.width === "2px", `discussion: a focused choice shows its ring: ${JSON.stringify(ring)}`);

    // Another bot is made the chair there.
    await makeChair("bot-writer").click();
    await page.waitForFunction(() => window.__TEST_STATE__.counts.bots_update_channel_meta === 1);
    const promote = await page.evaluate(() => window.__TEST_STATE__.metaCalls[0]);
    expect(promote.hand === "person" && promote.channel_id === "ch-main" && promote.member_bot_ids.join() === "bot-writer,bot-research,bot-reviewer" && promote.topic === "신제품 출시 순서 정하기" && promote.display_name === null, `discussion: making a chair is the person's press and only reorders: ${JSON.stringify(promote)}`);
    await page.waitForFunction(() => document.querySelector("#room-members > li").textContent.includes("문서봇"));
    expect((await members.first().innerText()).includes("진행자") && await makeChair("bot-writer").count() === 0 && await makeChair("bot-research").count() === 1, "discussion: the new chair wears the mark, and the old one can take it back");
    await enter(composer, "다음 순서를 정해 주세요");
    await page.locator("#btn-send").click();
    await page.waitForFunction(() => window.__TEST_STATE__.counts.bots_send_message === 1);
    expect(await page.evaluate(() => window.__TEST_STATE__.lastSendArgs.bot_id) === "bot-writer", "discussion: the new chair is who an untagged send goes to");

    // The settings: a topic of one line, the bots in the order they were picked.
    await page.locator("#btn-room-settings").click();
    await page.locator("#room-modal").waitFor();
    expect(await page.locator("#btn-room-settings").getAttribute("aria-expanded") === "true", "discussion: the settings button says it opened the dialog");
    await page.locator("#room-modal-topic").fill("  출시   일정  ");
    const picks = page.locator("#room-modal-picks .bots-room-chip");
    await picks.nth(1).click();
    expect((await picks.allTextContents()).join("|") === "2 · 기획봇|디자이너|Studio Bot|1 · 문서봇", `discussion: picks show their order: ${(await picks.allTextContents()).join("|")}`);
    await page.locator("#btn-room-modal-save").click();
    await page.waitForFunction(() => window.__TEST_STATE__.counts.bots_update_channel_meta === 2);
    const saved = await page.evaluate(() => window.__TEST_STATE__.metaCalls[1]);
    expect(saved.hand === "person" && saved.topic === "  출시   일정  " && saved.member_bot_ids.join() === "bot-writer,bot-research", `discussion: the settings are the person's press: ${JSON.stringify(saved)}`);
    await page.locator("#room-modal").waitFor({ state: "hidden" });
    expect((await page.locator("#room-topic").textContent()) === "출시 일정", "discussion: the saved topic is the one the backend kept");
    await page.press("#room-details > summary", "Enter");
    expect((await page.locator("#room-cost-details").innerText()).trim() === "진행자(문서봇)가 혼자 답하거나 모두에게 묻고, 주제면 토론(최대 4턴)·업무면 분담(최대 4턴)합니다 · 사용 계정: 예제 API 계정, 예제 구독 계정 · 한 봇만 부르려면 @태그", `discussion: the cost follows the members: ${await page.locator("#room-cost-details").innerText()}`);

    // A refusal is told in words, and a room of one bot discusses nothing.
    await page.locator("#btn-room-settings").click();
    await page.locator("#room-modal-topic").evaluate((node) => { node.removeAttribute("maxlength"); });
    await page.locator("#room-modal-topic").fill("가".repeat(121));
    await page.locator("#btn-room-modal-save").click();
    await page.locator("#room-modal-hint").waitFor();
    expect((await page.locator("#room-modal-hint").textContent()).includes("120자"), "discussion: a refused topic is told in the person's words");
    await page.keyboard.press("Escape");
    await page.locator("#btn-room-discard-close").click();
    await page.locator("#room-modal").waitFor({ state: "hidden" });
    await page.locator('.bots-channel-btn[data-channel-id="ch-design"]').click();
    await frames();
    expect(await more.isHidden() && await page.locator("#btn-discuss").isHidden() && await members.count() === 1, "discussion: a room of one bot never discusses");
    expect(await members.textContent() === "디자이너" && await cost.innerText() === "디자이너에게 전송", "the sole participant is not a chair, and it receives the message");
    await page.locator('.bots-channel-btn[data-channel-id="ch-3f9a7c10"]').click();
    await frames();
    expect((await cost.innerText()).startsWith("참여 봇 미지정 · ") && await page.locator("#btn-discuss").isHidden() && await members.count() === 0 && await page.getByRole("heading", { name: "#기획 회의방", exact: true }).isVisible(), "discussion: a room from before topics shows none and discusses nothing");

    // No hand, no change: the backend refuses what the person did not press.
    const refused = await page.evaluate(async () => {
      const out = {};
      for (const [cmd, args] of [["bots_update_channel_meta", { channel_id: "ch-main", display_name: null, topic: "x", member_bot_ids: [] }], ["bots_discussion_round", { channel_id: "ch-main" }]]) {
        try { await window.__BOTS_BRIDGE__.invoke(cmd, args); out[cmd] = "allowed"; } catch (err) { out[cmd] = err?.code ?? String(err); }
      }
      return out;
    });
    expect(refused.bots_update_channel_meta === "human_hand_required" && refused.bots_discussion_round === "human_hand_required", `discussion: both room commands are person-only: ${JSON.stringify(refused)}`);
  }, scene);

  await stageB2Case(page, baseUrl, "discussion: one request, first recipient and possible relay", async () => {
    await page.locator('#transcript-items .bots-msg[data-seq="5"]').waitFor();
    await enter(composer, "@문서봇 @기획봇");
    await enter(composer, "@unknown dev@example.com @문서봇에게 @디자이너 @문서봇 한마디씩 해 주세요");
    await composer.press("Escape");
    const said = (await cost.textContent()).trim();
    expect(said === "@문서봇에게 먼저 전송 · 다음 후보: @디자이너", `discussion: relay order shown once per bot: ${said}`);
    await page.press("#room-details > summary", "Enter");
    const accounts = await page.locator("#room-cost-details").innerText();
    expect(accounts.includes("@문서봇 · 예제 API 계정") && accounts.includes("@디자이너 ·"), "both recipients' accounts are available before sending");
    await page.locator("#btn-send").click();
    await page.waitForFunction(() => window.__TEST_STATE__.counts.bots_send_message === 1);
    const sent = await page.evaluate(() => window.__TEST_STATE__.lastSendArgs);
    expect(sent.bot_id === "bot-writer" && sent.channel_id === "ch-main", `discussion: initial recipient: ${JSON.stringify(sent)}`);
    expect(await page.evaluate(() => window.__TEST_STATE__.counts.bots_send_message) === 1, "the window must not submit the relay itself");
  }, scene);

  /* A member bot deleted from the room must not wedge the room's settings: the form shows the bots that exist, and what
   * it saves is only those. */
  await stageB2Case(page, baseUrl, "discussion: a deleted member does not block saving the room's settings", async () => {
    await page.locator('#transcript-items .bots-msg[data-seq="5"]').waitFor();
    await openCard(page, "bot-writer");
    await page.locator("#btn-edit-bot").click();
    await page.locator("#bot-modal").waitFor();
    await page.locator("#btn-modal-delete-bot").click();
    await page.locator("#btn-modal-confirm-delete-bot").click();
    await page.waitForFunction(() => (window.__TEST_STATE__.counts.bots_delete || 0) === 1);
    await page.locator("#bot-modal").waitFor({ state: "hidden" });
    await page.waitForFunction(() => document.querySelectorAll("#room-members > li").length === 2);
    expect(await page.locator("#bots-inspector").isHidden(), "discussion: a deleted bot's card goes with it");
    await page.locator("#btn-room-settings").click();
    await page.locator("#room-modal").waitFor();
    const picks = page.locator("#room-modal-picks .bots-room-chip");
    expect((await picks.allTextContents()).join("|") === "1 · 기획봇|2 · 디자이너|Studio Bot", `discussion: the form shows the members that exist: ${(await picks.allTextContents()).join("|")}`);
    await picks.nth(2).click();
    expect((await picks.nth(2).textContent()) === "3 · Studio Bot", `discussion: the next pick is the third, with no number skipped: ${await picks.nth(2).textContent()}`);
    await picks.nth(2).click();
    await page.locator("#room-modal-topic").fill("출시 일정");
    await page.locator("#btn-room-modal-save").click();
    await page.waitForFunction(() => window.__TEST_STATE__.counts.bots_update_channel_meta === 1);
    const saved = await page.evaluate(() => window.__TEST_STATE__.metaCalls[0]);
    expect(saved.member_bot_ids.join() === "bot-research,bot-reviewer" && saved.topic === "출시 일정", `discussion: the save carries only the bots that exist: ${JSON.stringify(saved)}`);
    await page.locator("#room-modal").waitFor({ state: "hidden" });
    expect(await page.locator("#room-modal-hint").isHidden() && (await page.locator("#room-topic").textContent()) === "출시 일정", "discussion: the settings were saved, with no refusal");
    // Making a chair saves the room too, and it too carries only the bots that exist.
    await openRoster();
    await makeChair("bot-reviewer").click();
    await page.waitForFunction(() => window.__TEST_STATE__.counts.bots_update_channel_meta === 2);
    const promoted = await page.evaluate(() => window.__TEST_STATE__.metaCalls[1]);
    expect(promoted.member_bot_ids.join() === "bot-reviewer,bot-research", `discussion: promoting after a deletion saves only the bots that exist: ${JSON.stringify(promoted)}`);
  }, scene);

  /* The round's call can end before the frame that draws the chair's conclusion: the end is still told, once. */
  await stageB2Case(page, baseUrl, "discussion: +1 round leaves the conclusion's arrival to be told", async () => {
    await page.locator('#transcript-items .bots-msg[data-seq="5"]').waitFor();
    await page.evaluate(() => {
      window.__TEST_STATE__.holdRound = true;
      const region = document.getElementById("live-stream-status");
      window.__told = [];
      new MutationObserver(() => window.__told.push(region.textContent)).observe(region, { childList: true, characterData: true, subtree: true });
    });
    await more.click();
    await page.waitForFunction(() => window.__TEST_STATE__.counts.bots_discussion_round === 1);
    await page.evaluate(() => window.__TEST_STATE__.deltaListener({ kind: "turn_streaming", bot_id: "bot-research", channel_id: "ch-main", mood: "working" }));
    await frames();
    const ended = await page.evaluate(async () => {
      const state = window.__TEST_STATE__;
      const real = window.requestAnimationFrame;
      const held = [];
      window.requestAnimationFrame = (run) => held.push(run);
      try {
        const at = Date.now();
        state.deltaListener({ kind: "bot_mood", bot_id: "bot-research", channel_id: "ch-main", mood: "responded", live_text: null, message: null });
        state.deltaListener({
          kind: "peer_reply", bot_id: "bot-research", channel_id: "ch-main", mood: "responded", live_text: null,
          message: { seq: at, channel_id: "ch-main", sender_id: "bot-research", kind: "discussion_conclusion", text: "CONCLUSION: 끝냈어요.", reply_to_seq: 1, created_at_ms: at },
        });
        state.releaseRound();
        const button = document.getElementById("btn-more-round");
        for (let n = 0; n < 200 && button.getAttribute("aria-busy") === "true"; n += 1) await new Promise((resolve) => setTimeout(resolve, 5));
        return button.getAttribute("aria-busy") !== "true" && held.length > 0;
      } finally {
        window.requestAnimationFrame = real;
        for (const run of held) real(run);
      }
    });
    expect(ended, "discussion: the round's call ended while the frame of the conclusion's event was still to come");
    await frames(); await frames();
    const told = await page.evaluate(() => window.__told.slice());
    expect(JSON.stringify(told) === JSON.stringify(["기획봇 쓰는 중…", "기획봇의 응답이 도착했습니다"]), `discussion: +1 round tells the conclusion arrived, and wipes nothing: ${JSON.stringify(told)}`);
    expect(await streamIsGone(page.locator("#live-stream-banner")), "discussion: and the bubble is gone");
  }, scene);

  /* A press redraws what was pressed: the keyboard must still have its place afterwards. */
  await stageB2Case(page, baseUrl, "discussion: the keyboard keeps its place after a new chair or a pick", async () => {
    await page.locator('#transcript-items .bots-msg[data-seq="5"]').waitFor();
    const standing = () => page.evaluate(() => {
      const node = document.activeElement;
      return { bot: node?.dataset?.botId ?? null, pick: Boolean(node?.closest?.("#room-modal-picks")), pressed: node?.getAttribute?.("aria-pressed") ?? null, tag: node?.tagName ?? null };
    });
    await openRoster();
    await makeChair("bot-writer").press("Enter");
    await page.waitForFunction(() => window.__TEST_STATE__.counts.bots_update_channel_meta === 1);
    await page.waitForFunction(() => document.querySelector("#room-members > li").textContent.includes("문서봇"));
    await page.locator("#btn-room-members:focus").waitFor();
    expect(await page.locator("#room-roster[open]").count() === 1, "discussion: the list stays open with the new chair, and the keyboard is on the button that opened it");

    await page.locator("#btn-room-settings").click();
    await page.locator("#room-modal").waitFor();
    const picks = page.locator("#room-modal-picks .bots-room-chip");
    await picks.nth(1).focus();
    await page.keyboard.press("Space");
    await frames();
    const off = await standing();
    expect(off.tag === "BUTTON" && off.bot === "bot-reviewer" && off.pick && off.pressed === "false", `discussion: the keyboard stays on a pick it took out: ${JSON.stringify(off)}`);
    await page.keyboard.press("Space");
    await frames();
    const on = await standing();
    expect(on.tag === "BUTTON" && on.bot === "bot-reviewer" && on.pick && on.pressed === "true", `discussion: and on the pick it put back: ${JSON.stringify(on)}`);
  }, scene);

  await stageB2Case(page, baseUrl, "discussion: five languages", async () => {
    await page.click("#room-details > summary");
    await page.locator('#transcript-items .bots-msg[data-seq="5"]').waitFor();
    for (const locale of ["en", "es", "ja", "zh", "ko"]) {
      await setLocale(locale);
      const words = locale === "ko" ? null : await catalogWords(locale);
      if (locale === "ko") {
        expect((await page.locator("#room-cost-details").innerText()).trim() === "진행자(기획봇)가 혼자 답하거나 모두에게 묻고, 주제면 토론(최대 6턴)·업무면 분담(최대 5턴)합니다 · 사용 계정: 예제 구독 계정, 예제 API 계정 · 한 봇만 부르려면 @태그", "discussion: the cost line in Korean");
        continue;
      }
      const shown = (await page.locator("#room-cost-details").innerText()).trim();
      expect(shown === formatCatalog(words, "bots.costDiscussionHint", { chair: "기획봇", turns: 6, delegateTurns: 5, accounts: "예제 구독 계정, 예제 API 계정" }), `discussion: the cost line in ${locale}: ${shown}`);
      expect((await page.locator("#btn-discuss").textContent()).trim() === words["bots.startDiscussion"], `discussion: #btn-discuss in ${locale}`);
      expect((await more.textContent()).trim() === formatCatalog(words, "bots.moreRound", { turns: 4 }), `discussion: +1 round in ${locale}`);
      expect((await page.locator(".bots-conclusion-title").first().textContent()) === words["bots.conclusionLabel"], `discussion: the card's first cell in ${locale}`);
      expect((await page.locator("#btn-room-settings").textContent()).trim() === words["bots.roomSettings"], `discussion: the settings button in ${locale}`);
      await composer.fill("@문서봇 ");
      await frames();
      expect((await cost.textContent()).trim() === formatCatalog(words, "bots.costTagged", { name: "문서봇" }), `discussion: a tag's cost line in ${locale}`);
      await composer.fill("");
    }
  }, scene);

  await stageB2Case(page, baseUrl, "discussion: omitted turn caps leave out numbers", async () => {
    await page.click("#room-details > summary");
    await page.locator('#transcript-items .bots-msg[data-seq="5"]').waitFor();
    expect(
      (await page.locator("#room-cost-details").innerText()).trim() === "진행자(기획봇)가 혼자 답하거나 모두에게 묻고, 주제면 토론·업무면 분담합니다 · 사용 계정: 예제 구독 계정, 예제 API 계정 · 한 봇만 부르려면 @태그",
      `discussion: omitted turn caps omit turn numbers in cost line: ${await page.locator("#room-cost-details").innerText()}`,
    );
    expect((await more.textContent()).trim() === "+1바퀴 더", `discussion: omitted turn cap omits turn number in +1 round: ${await more.textContent()}`);
    await setLocale("en");
    const words = await catalogWords("en");
    expect(
      (await page.locator("#room-cost-details").innerText()).trim() === formatCatalog(words, "bots.costDiscussionHintNoCaps", { chair: "기획봇", accounts: "예제 구독 계정, 예제 API 계정" }),
      `discussion: omitted turn caps in en: ${await page.locator("#room-cost-details").innerText()}`,
    );
    expect((await more.textContent()).trim() === words["bots.moreRoundNoCap"], `discussion: omitted turn cap in en: ${await more.textContent()}`);
  }, `${scene}&no-turn-caps`);
}

/* The delegation scene as pictures, dark and light, in Korean (1.1.203): a room of five bots, the chair's finished split
 * closed by its four-cell result card, and a second split under way — one member done, one at work, one waiting on the
 * person, one left out, and under its card why some shares wait and the three members' own start lines — with what a
 * send costs under it; then the room's settings, open, with the line on what the chair
 * is told of its members. `BOTS_SHOTS_ONLY=<name>` takes only these, as <name>-{dark,light}-ko.png and
 * <name>-settings-{dark,light}-ko.png, so one build's window can be set beside another's: a window from before the
 * delegation draws the same fixtures as plain bubbles, with no card and no badge. */
async function shootDelegation(page, baseUrl, name) {
  await stageB2Case(page, baseUrl, "the delegation scene, in pictures", async () => {
    await page.setViewportSize({ width: 1440, height: 1120 });
    await page.locator('#transcript-items .bots-msg[data-seq="8"]').waitFor();
    const frames = () => page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))));
    // The designer is at work on its share, as the runtime tells the page: the bot's mood, with nothing said yet.
    await page.evaluate(() => window.__TEST_STATE__.deltaListener({ kind: "bot_mood", bot_id: "bot-reviewer", channel_id: "ch-main", mood: "working" }));
    // And what the runtime said as it ran this split: the shares take turns, and three of them really began.
    await page.evaluate((at) => {
      const tell = (delta) => window.__TEST_STATE__.deltaListener({ channel_id: "ch-main", trigger_seq: 7, ...delta });
      tell({ kind: "delegation_ordered", delegation_reason: "capacity" });
      tell({ kind: "delegation_started", bot_id: "bot-writer", started_at_ms: at + 325_000 });
      tell({ kind: "delegation_started", bot_id: "bot-reviewer", started_at_ms: at + 380_000 });
      tell({ kind: "delegation_started", bot_id: "studio", started_at_ms: at + 395_000 });
    }, Date.UTC(2026, 2, 3, 12, 10, 0));
    await frames();
    const wear = async (theme) => {
      await page.evaluate((theme) => {
        window.__TEST_STATE__.settings.theme = theme;
        window.__TEST_STATE__.settingsListener({ payload: { keys: ["theme"] } });
      }, theme);
      await page.waitForFunction((theme) => document.documentElement.dataset.theme === theme && document.documentElement.lang === "ko", theme);
      await pause(page, 250);
    };
    for (const theme of ["dark", "light"]) {
      await wear(theme);
      await page.screenshot({ path: join(SCREENSHOT_DIR, `${name}-${theme}-ko.png`), fullPage: false });
    }
    await page.locator("#btn-room-settings").click();
    await page.locator("#room-modal").waitFor();
    for (const theme of ["dark", "light"]) {
      await wear(theme);
      await page.screenshot({ path: join(SCREENSHOT_DIR, `${name}-settings-${theme}-ko.png`), fullPage: false });
    }
    await page.setViewportSize({ width: 1440, height: 900 });
  }, "&delegation");
}

async function checkDelegation(page, baseUrl) {
  const scene = "&delegation";
  const past = "&delegation&past";
  const composer = page.locator("#composer-input");
  const cost = page.locator("#discussion-cost");
  const stop = page.locator("#btn-stop-turn");
  const frames = () => page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  const tell = async (delta) => {
    await page.evaluate((delta) => window.__TEST_STATE__.deltaListener(delta), delta);
    await frames();
  };
  const setLocale = async (locale) => {
    await page.evaluate((locale) => {
      window.__TEST_STATE__.settings.locale = locale;
      window.__TEST_STATE__.settingsListener({ payload: { keys: ["locale"] } });
    }, locale);
    await page.locator(`html[lang="${locale}"]`).waitFor({ timeout: slow(15_000) });
    await frames();
  };
  /* A plan's card as the page draws it: each member's line and standing, the bar, and the words around it. */
  const card = (seq) => page.evaluate((seq) => {
    const box = document.querySelector(`#transcript-items .bots-msg[data-seq="${seq}"] .bots-delegation-card`);
    if (!box) return null;
    const bar = box.querySelector(".bots-delegation-bar");
    return {
      title: box.querySelector(".bots-delegation-title")?.textContent ?? null,
      list: box.querySelector(".bots-delegation-list")?.getAttribute("aria-label") ?? null,
      lead: box.querySelector(".bots-delegation-words")?.textContent.trim() ?? null,
      rows: [...box.querySelectorAll(".bots-delegation-row")].map((row) => ({
        who: row.querySelector(".bots-delegation-who").textContent,
        share: row.querySelector(".bots-delegation-share").textContent,
        state: row.dataset.state,
        word: row.querySelector(".bots-delegation-badge").lastElementChild.textContent,
        glyph: row.querySelector(".bots-delegation-glyph").textContent,
        glyphHidden: row.querySelector(".bots-delegation-glyph").getAttribute("aria-hidden"),
      })),
      columns: new Set([...box.querySelectorAll(".bots-delegation-share")].map((share) => Math.round(share.getBoundingClientRect().left))).size,
      caption: box.querySelector(".bots-delegation-caption")?.textContent ?? null,
      phase: bar?.dataset.phase ?? null,
      role: bar?.getAttribute("role") ?? null,
      now: bar?.getAttribute("aria-valuenow") ?? null,
      max: bar?.getAttribute("aria-valuemax") ?? null,
      valueText: bar?.getAttribute("aria-valuetext") ?? null,
      fill: box.querySelector(".bots-delegation-fill")?.style.inlineSize ?? null,
      raw: /DELEGATE:|SKIP/.test(box.textContent),
    };
  }, seq);
  const words = (rows) => rows.map((row) => `${row.who}:${row.word}`).join("|");
  /* What stands under a plan's card, outside its bubble: why some shares wait, and a line for each member whose turn
   * really began. */
  const starts = (seq) => page.evaluate((seq) => {
    const row = document.querySelector(`#transcript-items .bots-msg[data-seq="${seq}"]`);
    const box = row?.querySelector(".bots-delegation-starts");
    if (!box) return null;
    return {
      order: box.querySelector(".bots-delegation-order")?.textContent ?? null,
      label: box.querySelector("ul")?.getAttribute("aria-label") ?? null,
      lines: [...box.querySelectorAll(".bots-delegation-start")].map((line) => ({
        who: line.querySelector("strong").textContent,
        said: line.querySelector("p").textContent,
        time: line.querySelector("time")?.textContent ?? null,
        faces: line.querySelectorAll(".bot-avatar svg").length,
      })),
      outside: !box.closest(".bots-bubble") && box.getBoundingClientRect().top >= row.querySelector(".bots-bubble").getBoundingClientRect().bottom,
      images: row.querySelectorAll("img").length,
    };
  }, seq);
  const started = (bot_id, more = {}) => ({ kind: "delegation_started", channel_id: "ch-main", bot_id, trigger_seq: 7, ...more });
  const ordered = (delegation_reason, more = {}) => ({ kind: "delegation_ordered", channel_id: "ch-main", trigger_seq: 7, delegation_reason, ...more });
  const ORDER_WORDS = {
    dependent: ["bots.delegationOrderedDependent", "서로 이어질 수 있는 작업은 차례로 진행합니다"],
    isolation: ["bots.delegationOrderedIsolation", "이 작업들은 함께 실행할 수 없습니다. 읽기 전용으로 가능한 작업만 차례로 진행합니다"],
    capacity: ["bots.delegationOrderedCapacity", "실행 자리나 봇이 비어 있지 않아 함께 실행할 수 없는 작업은 차례로 진행합니다"],
    account: ["bots.delegationOrderedAccount", "계정 설정상 함께 실행할 수 없는 작업은 차례로 진행합니다"],
    "": ["bots.delegationOrdered", "함께 실행할 수 없는 작업은 차례로 진행합니다"],
  };
  /* The page's own clock words for a time, in the language it speaks now. */
  const clock = (ms) => page.evaluate((ms) => new Intl.DateTimeFormat(document.documentElement.lang, { hour: "numeric", minute: "2-digit" }).format(ms), ms);
  /* Everything a start or its reason must leave alone: the room's lines, the commands sent, what a turn is told as, the
   * bubble of a turn being written, the card's own words and count, each bot's mood, the rooms and their unread marks,
   * the person's cards, Stop and Send. */
  const untouched = () => page.evaluate(() => JSON.stringify({
    messages: window.__BOTS_DEBUG__.getMessageCount(),
    calls: window.__TEST_STATE__.counts,
    told: document.getElementById("live-stream-status").textContent,
    live: !document.getElementById("live-stream-banner").hidden,
    card: document.querySelector('#transcript-items .bots-msg[data-seq="7"] .bots-delegation-card')?.textContent ?? null,
    done: document.querySelector('#transcript-items .bots-msg[data-seq="7"] .bots-delegation-bar')?.getAttribute("aria-valuenow") ?? null,
    moods: [...document.querySelectorAll("#bots-list [data-mood]")].map((face) => face.dataset.mood),
    rooms: document.getElementById("channels-count").textContent,
    unread: document.querySelectorAll(".bots-unread").length,
    cards: [...document.getElementById("approvals-strip").children].map((node) => node.textContent),
    stop: document.getElementById("btn-stop-turn").hidden ? null : document.getElementById("btn-stop-turn").textContent,
    send: document.getElementById("btn-send").disabled,
  }));
  /* A result card as the page draws it, and the colours it and its neighbour wear. */
  const result = (seq) => page.evaluate((seq) => {
    const bubble = document.querySelector(`#transcript-items .bots-msg[data-seq="${seq}"] .bots-result`);
    if (!bubble) return null;
    const colour = (token) => {
      const probe = document.createElement("i");
      probe.style.color = `var(${token})`;
      document.body.appendChild(probe);
      const out = getComputedStyle(probe).color;
      probe.remove();
      return out;
    };
    const cells = [...bubble.querySelectorAll(".bots-result-cell")];
    const plain = document.querySelector('#transcript-items .bots-msg-bot .bots-bubble:not(.bots-result):not(.bots-delegation)');
    return {
      group: bubble.querySelector(".bots-result-cells")?.getAttribute("role") ?? null,
      titles: cells.map((cell) => cell.querySelector(".bots-result-title").textContent),
      bodies: cells.map((cell) => cell.querySelector(".bots-msg-text")?.textContent.trim() ?? null),
      items: cells.map((cell) => cell.querySelectorAll(".bots-md li").length),
      standing: [...(cells[2]?.querySelectorAll(".bots-result-open li") ?? [])].map((item) => item.textContent),
      open: cells.map((cell) => cell.dataset.open),
      border: getComputedStyle(bubble).borderTopColor,
      plainBorder: plain ? getComputedStyle(plain).borderTopColor : null,
      ready: colour("--signal-ready"),
      titleInk: getComputedStyle(cells[0]?.querySelector(".bots-result-title") ?? bubble).color,
      readyInk: colour("--signal-ready-ink"),
      openInk: cells[2] ? getComputedStyle(cells[2].querySelector(".bots-result-title")).color : null,
      waitInk: colour("--signal-wait-ink"),
      raw: /RESULT:|WHO:|REMAINING:|NEXT:/.test(bubble.textContent),
    };
  }, seq);
  const person = (seq, text) => ({ seq, channel_id: "ch-main", sender_id: "person", kind: "human", text, reply_to_seq: null, created_at_ms: Date.now() + seq });
  const bot = (seq, sender_id, kind, text, reply_to_seq) => ({ seq, channel_id: "ch-main", sender_id, kind, text, reply_to_seq, created_at_ms: Date.now() + seq });
  const planMessage = () => ({
    ...bot(7, "bot-research", "delegation_plan", "이렇게 나눴어요.\n\nDELEGATE:\nbot-writer: 안내 글을 쓴다\nbot-reviewer: 시안을 고친다\nstudio: 시안을 비교한다\nbot-qa: SKIP 나중에 부탁할게요", 6),
    delegation_plan: {
      lead: "이렇게 나눴어요.", tail: "",
      shares: [
        { id: "bot-writer", skipped: false, text: "안내 글을 쓴다" },
        { id: "bot-reviewer", skipped: false, text: "시안을 고친다" },
        { id: "studio", skipped: false, text: "시안을 비교한다" },
        { id: "bot-qa", skipped: true, text: "나중에 부탁할게요" },
      ],
    },
  });

  await stageB2Case(page, baseUrl, "delegation: the card follows the confirmed shares, not an example in the chair's words", async () => {
    await page.locator('#transcript-items .bots-msg[data-seq="5"]').waitFor();
    const lead = "Example:\n```\nDELEGATE:\nbot-a: example only\n\n```";
    const tail = "~~~\nbot-a: another example\n~~~";
    const text = `${lead}\n\n\`DELEGATE:\`\n1. @BOT-B：real\twork\n2) \`bot-gone\`: SKIP — (busy)\n${tail}`;
    const delegation_plan = { lead, tail, shares: [
      { id: "bot-b", skipped: false, text: "real work" },
      { id: "bot-gone", skipped: true, text: "busy" },
    ] };
    const send = (message) => tell({ kind: "peer_reply", bot_id: message.sender_id, channel_id: "ch-main", mood: "responded", message });
    await send({ ...bot(6, "bot-research", "delegation_plan", text, 1), delegation_plan });
    await send(bot(7, "bot-b", "turn_failed", "run", 6));
    expect((await card(6))?.rows[0]?.state === "failed", "delegation: the first attempt failed");
    await send(bot(8, "bot-b", "peer_relay", "Done", 6));
    await send(bot(9, "bot-gone", "bot", "Not assigned", 6));
    const shown = await card(6);
    expect(shown?.rows.map((row) => `${row.who}:${row.share}:${row.state}`).join("|") === "bot-b:real work:done|bot-gone:busy:skipped" && shown.now === "1", `delegation: historical members keep their ids, shares and latest replies: ${JSON.stringify(shown)}`);
    const surrounding = await page.locator('#transcript-items .bots-msg[data-seq="6"] .bots-delegation-words').allTextContents();
    expect(surrounding.length === 2 && surrounding[0].includes("example only") && surrounding[1].includes("another example"), `delegation: both examples stay outside the list: ${surrounding}`);
    await send(bot(10, "bot-b", "turn_failed", "run", 6));
    const failed = await card(6);
    expect(failed?.rows.map((row) => row.state).join() === "failed,skipped" && failed.now === "0", `delegation: a failed retry replaces the earlier success: ${JSON.stringify(failed)}`);

    const raw = "DELEGATE:\nbot-writer: plain words";
    for (const message of [
      bot(11, "bot-research", "bot", raw, 1),
      bot(12, "bot-research", "delegation_plan", raw, 1),
      { ...bot(13, "bot-research", "delegation_plan", raw, 1), delegation_plan: { lead: "", tail: "", shares: [null] } },
      { ...bot(14, "bot-research", "delegation_plan", raw, 1), delegation_plan: { ...delegation_plan, shares: [...delegation_plan.shares, { id: "BOT-B", skipped: false, text: "twice" }] } },
    ]) {
      await send(message);
      const bubble = page.locator(`#transcript-items .bots-msg[data-seq="${message.seq}"] .bots-bubble`);
      expect(await card(message.seq) === null && (await bubble.textContent()).includes("bot-writer: plain words"), `delegation: no valid projection, keep the original message ${message.seq}`);
    }
    await send(bot(15, "bot-research", "delegation_result", "RESULT: not confirmed", 14));
    const unconfirmed = page.locator('#transcript-items .bots-msg[data-seq="15"] .bots-bubble');
    expect(!await unconfirmed.locator(".bots-result-cells").count() && (await unconfirmed.innerText()).includes("RESULT: not confirmed"),
      "an invalid plan cannot lend a result card or actions to a reply");
  }, past);

  await stageB2Case(page, baseUrl, "delegation: permission belongs to one share, not every plan in a room", async () => {
    const request = page.locator('[data-approval-id="appr-delegation"]');
    const assignment = "시안 두 가지를 비교한다";
    expect((await request.innerText()).includes(assignment), "the approval names the actual work, even when the plan is off screen");
    const question = {
      id: "design", bot_id: "bot-reviewer", channel_id: "ch-main", trigger_seq: 7, kind: "question", status: "pending",
      questions: [{ id: "page", question: "Which page?", options: [] }],
    };
    await tell({ kind: "approval_requested", channel_id: question.channel_id, bot_id: question.bot_id, approval: question });
    const design = page.locator('[data-approval-id="design"]');
    expect((await design.innerText()).includes("첫 화면 시안을 고친다") && !(await design.innerText()).includes(assignment),
      "two requests for the same plan must each name their own bot's share");
    await design.locator("input").fill("First page");
    const allow = request.getByRole("button", { name: "허용", exact: true });
    await allow.press("Enter");
    await request.waitFor({ state: "hidden" });
    await frames();
    const permitted = await card(7);
    expect(permitted.rows.length > 1 && permitted.columns === 1, `the words of every share start at one place, whatever its badge says: ${permitted.columns}`);
    expect(permitted.now === "1" && permitted.rows[2].state !== "waiting_person",
      "allowing one tool neither answers the request nor leaves it waiting for permission");
    expect(permitted.rows[1].state === "waiting_person" && await design.locator("input").inputValue() === "First page",
      "allowing a different bot's tool leaves the pending answer intact");
    const unrelated = { id: "another", bot_id: "studio", channel_id: "ch-main", tool: "file", summary: "Open file", status: "pending" };
    for (const fields of [{ trigger_seq: 2 }, { trigger_seq: 7, channel_id: "ch-design" }, { trigger_seq: 7, bot_id: "bot-qa" }, {}]) {
      const approval = { ...unrelated, ...fields };
      await tell({ kind: "approval_requested", channel_id: approval.channel_id, bot_id: approval.bot_id, approval });
      expect(!await page.locator('[data-approval-id="another"] .bots-request-share').count()
        && (await card(7)).rows[2].state !== "waiting_person", "a different room, plan, skipped bot or direct turn cannot claim this share");
      await tell({ kind: "approval_resolved", channel_id: approval.channel_id, bot_id: approval.bot_id, approval: { ...approval, status: "allowed" } });
    }
    await tell({ kind: "peer_reply", bot_id: "studio", channel_id: "ch-main", mood: "responded",
      message: bot(9, "studio", "bot", "Compared the two drafts", 7) });
    expect((await card(7)).now === "2", "only the reply to this plan advances the count");
  }, scene);

  await stageB2Case(page, baseUrl, "delegation: a next step can join a draft without sending or replacing it", async () => {
    const row = page.locator('#transcript-items .bots-msg[data-seq="5"]');
    await composer.fill("Draft");
    await row.locator(".bots-next-steps > summary").press("Enter");
    await row.getByRole("button", { name: "검수봇에게 품질 기준 검사 맡기기" }).press("Enter");
    expect(await composer.inputValue() === "Draft\n검수봇에게 품질 기준 검사 맡기기"
      && await composer.evaluate((el) => document.activeElement === el), "keep the draft, insert just the chosen step and focus the input");
    expect(await page.evaluate(() => !window.__TEST_STATE__.counts.bots_send_message && !window.__TEST_STATE__.handoffCalls?.length),
      "choosing a next step does not execute it");
  }, past);

  await stageB2Case(page, baseUrl, "delegation: the plan as a card, each member's standing, the result as four cells", async () => {
    await page.locator('#transcript-items .bots-msg[data-seq="8"]').waitFor();
    await tell({ kind: "turn_streaming", bot_id: "bot-reviewer", channel_id: "ch-main", mood: "working", live_text: "" });
    const live = await card(7);
    expect(live !== null, "delegation: the chair's plan is drawn as a card, not as bubble text");
    expect(
      JSON.stringify(live?.rows.map((row) => [row.who, row.share, row.word])) === JSON.stringify([
        ["문서봇", "공개 안내 글을 쓴다", "끝"],
        ["디자이너", "첫 화면 시안을 고친다", "하는 중"],
        ["Studio Bot", "시안 두 가지를 비교한다", "사람을 기다림"],
        ["검수봇", "기준이 정해진 뒤에 부탁할게요", "빠짐"],
      ]),
      `delegation: each member's one line and where it stands: ${JSON.stringify(live?.rows)}`,
    );
    expect(live.rows.map((row) => row.state).join() === "done,working,waiting_person,skipped", `delegation: the four standings: ${live.rows.map((row) => row.state)}`);
    expect(live.caption === "1/3 응답 · 진행 중" && live.phase === "live", `delegation: the bar says how far it has come: ${live.caption} ${live.phase}`);
    expect(live.role === "progressbar" && live.now === "1" && live.max === "3" && live.valueText === live.caption && live.fill === "33%", `delegation: the bar is a labelled progress bar: ${JSON.stringify(live)}`);
    expect(live.title === "업무 분담" && live.list === "분담 명단" && live.lead === "베타 공개 준비를 이렇게 나눴어요." && !live.raw, `delegation: the chair's own words stay and the plan's lines do not: ${JSON.stringify(live)}`);
    // A standing is a shape and a word, never a colour alone.
    expect(new Set(live.rows.map((row) => row.glyph)).size === 4 && live.rows.every((row) => row.glyphHidden === "true"), `delegation: each standing has a shape of its own that a screen reader skips: ${live.rows.map((row) => row.glyph)}`);

    // The first split is closed: every share done or left out, and the result card follows it.
    const closed = await card(2);
    expect(words(closed?.rows ?? []) === "문서봇:끝|디자이너:끝|Studio Bot:빠짐" && closed.caption === "2/2 응답 · 종료" && closed.phase === "closed" && closed.fill === "100%", `delegation: a split the chair closed: ${JSON.stringify(closed)}`);

    const done = await result(5);
    expect(done !== null && !done.raw, `delegation: the chair's last turn is drawn as a card, not as its labelled lines: ${JSON.stringify(done)}`);
    expect(done?.titles.join("|") === "결과|누가 무엇을 했나|남은 것|다음에 할 일" && done.group === "group", `delegation: four cells in the person's words: ${JSON.stringify(done)}`);
    expect(done.bodies[0].includes("품질 기준 3가지가 준비됐어요") && done.bodies[1].includes("문서봇은") && done.bodies[2] === "—" && done.items[3] === 2, `delegation: what each cell holds, and a dash where nothing is left: ${JSON.stringify(done.bodies)} ${done.items}`);
    expect(done.open.join() === "false,false,false,false", `delegation: nothing left marks no cell open: ${done.open}`);
    expect(done.border === done.ready && done.border !== done.plainBorder && done.titleInk === done.readyInk, `delegation: the result card is the green one, set apart from a plain bubble: ${done.border} / ${done.plainBorder} / ${done.ready}`);
  }, scene);

  await stageB2Case(page, baseUrl, "delegation: a result that leaves something says so, and a reply with no labels is not lost", async () => {
    await page.locator('#transcript-items .bots-msg[data-seq="8"]').waitFor();
    await tell({ kind: "peer_reply", bot_id: "bot-research", channel_id: "ch-main", mood: "responded", message: bot(9, "bot-research", "delegation_result", "RESULT: 반만 끝났어요.\nWHO: 문서봇만 끝냈어요.\nREMAINING: Studio Bot은 승인을 기다리고, 디자이너는 답하지 못했어요.\nNEXT: 승인한 뒤에 이어가기", 7) });
    const left = await result(9);
    expect(left?.open.join() === "false,false,true,false" && left.bodies[2].includes("Studio Bot은 승인을 기다리고"), `delegation: what is left is named in the third cell and that cell is marked: ${JSON.stringify(left)}`);
    expect(left.openInk === left.waitInk, `delegation: a cell that holds something open takes the waiting ink: ${left.openInk} / ${left.waitInk}`);
    expect(JSON.stringify(left.standing) === JSON.stringify(["✕ 디자이너 · 실패", "● Studio Bot · 사람을 기다림"]), `delegation: the third cell lists each member that waits on the person or failed, from how the room stands: ${JSON.stringify(left.standing)}`);
    const closed = await card(7);
    expect(closed?.phase === "closed" && closed.rows.map((row) => row.state).join() === "done,failed,waiting_person,skipped" && closed.caption === "1/3 응답 · 종료", `delegation: after the result, a share that never answered reads as failed and a waiting one still waits: ${JSON.stringify(closed)}`);
    await tell({ kind: "peer_reply", bot_id: "bot-research", channel_id: "ch-main", mood: "responded", message: bot(10, "bot-research", "delegation_result", "그냥 한 줄로 끝냈어요.", 7) });
    const bare = await result(10);
    expect(bare?.bodies[0] === "그냥 한 줄로 끝냈어요." && bare.bodies[1] === "—" && bare.bodies[3] === "—" && bare.bodies[2] === null && bare.standing.length === 2, `delegation: a result with none of the labels is kept whole in its first cell, and the card still lists who waits or failed: ${JSON.stringify(bare)}`);
    // The chair says nothing is left, and two members are: the card still lists them, and says no more than that.
    await tell({ kind: "peer_reply", bot_id: "bot-research", channel_id: "ch-main", mood: "responded", message: bot(12, "bot-research", "delegation_result", "RESULT: 다 끝났어요.\nWHO: 모두요.\nREMAINING: 없음\nNEXT: 없음", 7) });
    const claimed = await result(12);
    expect(claimed?.bodies[2] === null && claimed.open[2] === "true" && claimed.standing.length === 2, `delegation: a result that claims nothing is left does not hide a member that waits or failed: ${JSON.stringify(claimed)}`);
    // A plan the page cannot read as one is the chair's words, shown whole.
    await tell({ kind: "peer_reply", bot_id: "bot-research", channel_id: "ch-main", mood: "responded", message: bot(11, "bot-research", "delegation_plan", "나누기 전에 먼저 이야기해 봐요.", 6) });
    expect(await card(11) === null && (await page.locator('#transcript-items .bots-msg[data-seq="11"] .bots-bubble').textContent()).includes("나누기 전에 먼저 이야기해 봐요."), "delegation: a plan with no lines to read is shown as the chair's words");
  }, scene);

  const nextCases = [
    ["flat bullets", "NEXT:\n- 일\n- 이\n- 삼", ["일", "이", "삼"]],
    ["separated bullets", "NEXT:\n- A\n\n- B", ["A", "B"]],
    ["separators and substeps", "NEXT:\n  - 일\n\n    - 하위\n  \n\n  - 일", ["일\n\n    - 하위", "일"]],
    ["repeated plain lines", "NEXT:\n확인\n저장\n확인", ["확인", "저장", "확인"]],
    ["indented bullets", "NEXT:\n  - 일\n  - 이\n  - 삼", ["일", "이", "삼"]],
    ["indented bullets with children", "NEXT:\n\n  - 일\n    - 하위\n      설명\n\n    이어서\n  - 이\n  - 이",
      ["일\n    - 하위\n      설명\n\n    이어서", "이", "이"]],
    ["indented numbers", "NEXT:\n    1. 일\n       1) 하위\n          설명\n    2. 이\n    3. 삼",
      ["일\n       1) 하위\n          설명", "이", "삼"]],
    ["nested bullets", "NEXT:\n- 일\n  - 하위\n    - 세부\n- 이", ["일\n  - 하위\n    - 세부", "이"]],
    ["inline first marker", "NEXT:  - 일\n  - 하위\n- 이", ["일\n  - 하위", "이"]],
  ];
  for (const [kind, label, query, replyTo] of [
    ["delegation_result", "RESULT", scene, 7],
    ["discussion_conclusion", "CONCLUSION", "&discussion", 1],
  ]) {
    for (const [name, next, expected] of nextCases) {
      await stageB2Case(page, baseUrl, `IDE handoff: ${kind} ${name}`, async () => {
        await page.locator('#transcript-items .bots-msg[data-seq="5"]').waitFor();
        const message = bot(9, "bot-research", kind, `${label}: 결정\n${next}`, replyTo);
        await tell({ kind: "peer_reply", bot_id: message.sender_id, channel_id: "ch-main", mood: "responded", message });
        await page.locator('#transcript-items .bots-msg[data-seq="9"] .bots-btn-ide-handoff').click();
        await page.waitForFunction(() => window.__TEST_STATE__.handoffCalls?.length === 1);
        const first = await page.evaluate(() => window.__TEST_STATE__.handoffCalls[0]);
        assert(first.source_seq === 9 && JSON.stringify(first.next_items) === JSON.stringify(expected),
          `expected ${JSON.stringify(expected)}, got ${JSON.stringify(first.next_items)} from message ${first.source_seq}`);
      }, query);
    }
  }

  await stageB2Case(page, baseUrl, "IDE handoff keeps the whole card, not just the memory proposal", async () => {
    await page.locator('#transcript-items .bots-msg[data-seq="8"]').waitFor();
    const steps = ["시안 확인\n   첫 화면에서", "시안 확인\n   설정에서", "초안 저장", "검수 요청", "초안 저장", "승인 요청", "공개하기"];
    const next = steps.map((step, i) => `${i + 1}. ${step}`).join("\n");
    const send = async (message) => {
      await tell({ kind: "peer_reply", bot_id: message.sender_id, channel_id: "ch-main", mood: "responded", message });
      const row = page.locator(`#transcript-items .bots-msg[data-seq="${message.seq}"]`);
      await row.locator(".bots-btn-ide-handoff").click();
      await row.locator('.bots-btn-ide-handoff[data-handed-off="true"]').waitFor();
      return page.evaluate(() => window.__TEST_STATE__.handoffCalls.at(-1));
    };
    const resultDraft = await send(bot(9, "bot-research", "delegation_result",
      `RESULT: 초안 준비\nWHO: 문서봇이 작성\nREMAINING: 접근성 검사\n키보드로 확인\nNEXT:\n${next}`, 7));
    expect(JSON.stringify(resultDraft.next_items) === JSON.stringify(steps), `IDE result steps lost order or context: ${JSON.stringify(resultDraft.next_items)}`);
    for (const detail of ["초안 준비", "문서봇이 작성", "접근성 검사\n키보드로 확인", "디자이너 · 실패", "Studio Bot · 사람을 기다림", "시안 두 가지를 비교한다"]) {
      expect(resultDraft.conclusion.includes(detail), `IDE result is missing ${detail}: ${resultDraft.conclusion}`);
    }
    const claimed = await send(bot(10, "bot-research", "delegation_result", "RESULT: 완료\nREMAINING: 없음\nNEXT: 없음", 7));
    expect(claimed.next_items.length === 0 && claimed.conclusion.includes("디자이너 · 실패") && claimed.conclusion.includes("Studio Bot · 사람을 기다림"),
      `IDE handoff must retain open owners even when the chair says none: ${JSON.stringify(claimed)}`);

    const discussion = await send(bot(11, "bot-research", "discussion_conclusion", `CONCLUSION: 출시 결정\nDISSENT: 일정 재검토\nNEXT:\n${next}`, 6));
    expect(discussion.conclusion.includes("출시 결정") && discussion.conclusion.includes("일정 재검토"), `IDE discussion lost context: ${discussion.conclusion}`);
    expect(JSON.stringify(discussion.next_items) === JSON.stringify(steps), `IDE discussion steps lost order or context: ${JSON.stringify(discussion.next_items)}`);
    await page.locator('#transcript-items .bots-msg[data-seq="11"] .bots-btn-memory-save').click();
    await page.waitForFunction(() => window.__TEST_STATE__.appendMemoryCalls?.length === 1);
    const memory = await page.evaluate(() => window.__TEST_STATE__.appendMemoryCalls[0].items);
    expect(memory.length === 6 && new Set(memory).size === 6, `only memory should still take six distinct lines: ${JSON.stringify(memory)}`);
  }, scene);

  await stageB2Case(page, baseUrl, "delegation: the card follows the chain by its deltas and ends with the result", async () => {
    await page.locator('#transcript-items .bots-msg[data-seq="5"]').waitFor();
    await page.evaluate(() => { window.__TEST_STATE__.sendStreamOnly = true; });
    await composer.fill("베타 공개 준비도 나눠서 진행해 주세요.");
    await frames();
    await page.click("#room-details > summary");
    expect((await page.locator("#room-cost-details").innerText()).trim() === "진행자(기획봇)가 혼자 답하거나 모두에게 묻고, 주제면 토론(최대 8턴)·업무면 분담(최대 7턴)합니다 · 사용 계정: 예제 구독 계정, 예제 API 계정, 예제 구독 프로필 · 한 봇만 부르려면 @태그", `delegation: the cost is said before the send: ${await page.locator("#room-cost-details").innerText()}`);
    await page.locator("#btn-send").click();
    await page.waitForFunction(() => window.__TEST_STATE__.counts.bots_send_message === 1);
    expect(await page.evaluate(() => window.__TEST_STATE__.lastSendArgs.bot_id) === "bot-research", "delegation: an untagged send goes to the chair, who splits");
    await tell({ kind: "peer_reply", channel_id: "ch-main", bot_id: "person", message: person(6, "베타 공개 준비도 나눠서 진행해 주세요.") });
    await tell({ kind: "turn_completed", bot_id: "bot-research", channel_id: "ch-main", mood: "responded", message: planMessage() });
    const states = async () => (await card(7))?.rows.map((row) => row.state).join();
    expect(await states() === "waiting,waiting,waiting,skipped" && (await card(7)).caption === "0/3 응답 · 진행 중", `delegation: the plan arrives with every share waiting: ${await states()}`);
    // The keyboard stands on Stop through all that follows: a redraw of the card takes nothing from it.
    await stop.focus();
    const told = () => page.locator("#live-stream-status").textContent();
    await tell({ kind: "turn_streaming", bot_id: "bot-writer", channel_id: "ch-main", mood: "working", live_text: "" });
    expect(await states() === "working,waiting,waiting,skipped", `delegation: the member at work reads working: ${await states()}`);
    expect(await told() === "문서봇 쓰는 중…", `delegation: each member's turn is told when it starts, as any turn is: ${await told()}`);
    await tell({ kind: "peer_reply", bot_id: "bot-writer", channel_id: "ch-main", mood: "responded", message: bot(8, "bot-writer", "bot", "안내 글을 썼어요.", 7) });
    expect(await states() === "done,waiting,waiting,skipped" && (await card(7)).caption === "1/3 응답 · 진행 중" && (await card(7)).fill === "33%", `delegation: a reply flips its member to done and moves the bar: ${JSON.stringify(await card(7))}`);
    expect(await told() === "문서봇의 응답이 도착했습니다", `delegation: and its reply is told when it arrives: ${await told()}`);
    const line = () => page.locator("#room-status-text").textContent();
    expect(await line() === "업무 분담 3건 중 1건 끝", `delegation: the room's line says how much of it is done: ${await line()}`);
    await tell({ kind: "turn_streaming", bot_id: "bot-reviewer", channel_id: "ch-main", mood: "working", live_text: "" });
    await tell({ kind: "peer_reply", bot_id: "bot-reviewer", channel_id: "ch-main", mood: "responded", message: bot(9, "bot-reviewer", "bot", "시안을 고쳤어요.", 7) });
    await tell({ kind: "turn_streaming", bot_id: "studio", channel_id: "ch-main", mood: "working", live_text: "" });
    // The third member's turn raises a card, and the turn waits at it: the member waits on the person.
    await tell({ kind: "approval_requested", bot_id: "studio", channel_id: "ch-main", mood: "waiting", approval: { id: "appr-live", bot_id: "studio", channel_id: "ch-main", trigger_seq: 7, tool: "browser", summary: "예제 화면을 열어도 되는지 확인이 필요합니다.", created_at_ms: Date.now(), status: "pending", kind: "approval", questions: [] } });
    expect(await states() === "done,done,waiting_person,skipped" && (await card(7)).caption === "2/3 응답 · 진행 중", `delegation: a member that waits at a card of the person's reads as waiting for them: ${JSON.stringify(await card(7))}`);
    expect(await page.evaluate(() => document.activeElement?.id) === "btn-stop-turn", "delegation: the keyboard stays on Stop while the card is redrawn");
    // A member whose turn ended at that card is kept as waiting, its words as they were.
    await tell({ kind: "peer_reply", bot_id: "studio", channel_id: "ch-main", mood: "responded", message: bot(10, "studio", "delegation_waiting", "브라우저를 열어야 해서 승인을 기다려요.", 7) });
    expect(await states() === "done,done,waiting_person,skipped", `delegation: its line says it waits on the person: ${await states()}`);
    expect(await page.locator('#transcript-items .bots-msg[data-seq="10"] .bots-pill-you').count() === 1, "delegation: the waiting member's own line wears the waiting mark");
    // The chair closes: the card ends and the result card follows it.
    await tell({ kind: "approval_resolved", bot_id: "studio", channel_id: "ch-main", approval: { id: "appr-live", bot_id: "studio", channel_id: "ch-main", trigger_seq: 7, status: "expired" } });
    await tell({ kind: "turn_streaming", bot_id: "bot-research", channel_id: "ch-main", mood: "working", live_text: "" });
    expect(await line() === "기획봇이 답하는 중", `delegation: with no share still out, the room's line tells the chair's turn: ${await line()}`);
    await tell({ kind: "peer_reply", bot_id: "bot-research", channel_id: "ch-main", mood: "responded", message: bot(11, "bot-research", "delegation_result", "RESULT: 둘은 끝났고 하나는 승인을 기다려요.\nWHO: 문서봇과 디자이너가 끝냈어요.\nREMAINING: Studio Bot은 사람의 승인을 기다려요.\nNEXT: 승인하면 이어서 해요", 7) });
    const closed = await card(7);
    expect(closed?.phase === "closed" && closed.caption === "2/3 응답 · 종료" && closed.rows.map((row) => row.state).join() === "done,done,waiting_person,skipped", `delegation: the chair's result closes the card: ${JSON.stringify(closed)}`);
    expect(await told() === "기획봇의 응답이 도착했습니다", `delegation: the chair's result is told when it arrives: ${await told()}`);
    const last = await result(11);
    expect(last?.open.join() === "false,false,true,false" && last.bodies[2].includes("Studio Bot") && JSON.stringify(last.standing) === JSON.stringify(["● Studio Bot · 사람을 기다림"]), `delegation: the third cell names who waits: ${JSON.stringify(last)}`);
    await page.evaluate(() => window.__TEST_STATE__.pendingSend.resolve());
    await page.waitForFunction(() => !document.getElementById("btn-send").disabled);
    expect(await stop.isHidden(), "delegation: Stop goes when the chain has ended");
  }, past);

  await stageB2Case(page, baseUrl, "delegation: one Stop ends the whole of it, between two turns too", async () => {
    await page.locator('#transcript-items .bots-msg[data-seq="5"]').waitFor();
    await page.evaluate(() => { window.__TEST_STATE__.sendStreamOnly = true; window.__TEST_STATE__.cancelResolvesSend = true; });
    await composer.fill("베타 공개 준비도 나눠서 진행해 주세요.");
    await page.locator("#btn-send").click();
    await page.waitForFunction(() => window.__TEST_STATE__.counts.bots_send_message === 1);
    await tell({ kind: "peer_reply", channel_id: "ch-main", bot_id: "person", message: person(6, "베타 공개 준비도 나눠서 진행해 주세요.") });
    await tell({ kind: "turn_completed", bot_id: "bot-research", channel_id: "ch-main", mood: "responded", message: planMessage() });
    await tell({ kind: "turn_streaming", bot_id: "bot-writer", channel_id: "ch-main", mood: "working", live_text: "" });
    await tell({ kind: "peer_reply", bot_id: "bot-writer", channel_id: "ch-main", mood: "responded", message: bot(8, "bot-writer", "bot", "안내 글을 썼어요.", 7) });
    await tell({ kind: "bot_mood", bot_id: "bot-writer", channel_id: "ch-main", mood: "idle" });
    // Nobody is at work in the gap before the next member begins, and Stop is still there, for all of it.
    expect(await stop.isVisible(), "delegation: Stop is offered in the gap between two turns of a split");
    expect(await stop.innerText() === "분담 전체 중지" && await stop.getAttribute("aria-label") === "분담 전체 중지" && (await stop.getAttribute("title")).startsWith("분담 전체를 지금 멈춥니다"), `delegation: Stop says it ends the whole split: ${await stop.getAttribute("aria-label")}`);
    await stop.click();
    await page.waitForFunction(() => window.__TEST_STATE__.cancelCalls?.length === 1);
    const press = await page.evaluate(() => window.__TEST_STATE__.cancelCalls[0]);
    expect(press.hand === "person" && press.channel_id === "ch-main" && press.bot_id === "bot-research", `delegation: Stop is the person's press, in this room, naming the chair when no one is at work: ${JSON.stringify(press)}`);
    await page.waitForFunction(() => !document.getElementById("btn-send").disabled);
    await frames();
    const stopped = await card(7);
    expect(stopped?.phase === "stopped" && stopped.rows.map((row) => row.state).join() === "done,stopped,stopped,skipped" && stopped.caption === "1/3 응답 · 멈춤", `delegation: the shares that did not run read as stopped: ${JSON.stringify(stopped)}`);
    expect(words(stopped.rows) === "문서봇:끝|디자이너:멈춤|Studio Bot:멈춤|검수봇:빠짐", `delegation: and say so: ${words(stopped.rows)}`);
    expect(await stop.isHidden() && await page.locator('#transcript-items .bots-result').count() === 1, "delegation: Stop is gone and no result card of this split was drawn");
    expect(await page.evaluate(() => window.__TEST_STATE__.counts.bots_cancel_turn) === 1, "delegation: one press was enough");
  }, past);

  await stageB2Case(page, baseUrl, "delegation: Stop stays available between turns when the chair uses Antigravity", async () => {
    await page.locator('#transcript-items .bots-msg[data-seq="5"]').waitFor();
    await page.evaluate(() => {
      window.__TEST_STATE__.sendStreamOnly = true;
      window.__TEST_STATE__.cancelResolvesSend = true;
    });
    await composer.fill("Antigravity 진행자 분담을 시작해 주세요.");
    await page.locator("#btn-send").click();
    await page.waitForFunction(() => window.__TEST_STATE__.counts.bots_send_message === 1);
    await tell({ kind: "peer_reply", channel_id: "ch-main", bot_id: "person", message: person(6, "Antigravity 진행자 분담을 시작해 주세요.") });
    await tell({ kind: "turn_completed", bot_id: "bot-research", channel_id: "ch-main", mood: "responded", message: planMessage() });
    await tell({ kind: "turn_streaming", bot_id: "bot-writer", channel_id: "ch-main", mood: "working", live_text: "" });
    await tell({ kind: "peer_reply", bot_id: "bot-writer", channel_id: "ch-main", mood: "responded", message: bot(8, "bot-writer", "bot", "안내 글을 썼어요.", 7) });
    await tell({ kind: "bot_mood", bot_id: "bot-writer", channel_id: "ch-main", mood: "idle" });
    expect(await stop.isVisible(), "delegation: Stop stays visible between turns even when the chair uses Antigravity");
    await stop.click();
    await page.waitForFunction(() => window.__TEST_STATE__.cancelCalls?.length === 1);
    const press = await page.evaluate(() => window.__TEST_STATE__.cancelCalls[0]);
    expect(press.hand === "person" && press.channel_id === "ch-main" && press.bot_id === "bot-research", `delegation: Antigravity chair Stop sends person hand in channel: ${JSON.stringify(press)}`);
    await page.waitForFunction(() => !document.getElementById("btn-send").disabled);
    await frames();
    const stopped = await card(7);
    expect(stopped?.phase === "stopped" && await stop.isHidden(), "delegation: Stop ends the Antigravity-chair delegation cleanly");
  }, `${past}&antigravity-chair`);

  await stageB2Case(page, baseUrl, "delegation: Stop while an Antigravity turn is running keeps it working and says only remaining turns cancelled", async () => {
    await page.locator('#transcript-items .bots-msg[data-seq="5"]').waitFor();
    await page.evaluate(() => {
      window.__TEST_STATE__.sendStreamOnly = true;
      window.__TEST_STATE__.cancelResolvesSend = true;
      window.__TEST_STATE__.antigravityStillRunning = true;
    });
    await composer.fill("Antigravity 호출 실행 중 중지 시험입니다.");
    await page.locator("#btn-send").click();
    await page.waitForFunction(() => window.__TEST_STATE__.counts.bots_send_message === 1);
    await tell({ kind: "peer_reply", channel_id: "ch-main", bot_id: "person", message: person(6, "Antigravity 호출 실행 중 중지 시험입니다.") });
    await tell({ kind: "turn_completed", bot_id: "bot-research", channel_id: "ch-main", mood: "responded", message: planMessage() });
    // Chair (Antigravity) is actively running its own closing/share turn when Stop is clicked.
    await tell({ kind: "turn_streaming", bot_id: "bot-research", channel_id: "ch-main", mood: "working", live_text: "" });
    expect(await stop.isVisible(), "delegation: Stop is offered during a running Antigravity delegation turn");
    await stop.click();
    await page.waitForFunction(() => window.__TEST_STATE__.cancelCalls?.length === 1);
    await page.locator("#last-compile-info").filter({ hasText: "남은 분담 턴을 취소했습니다" }).waitFor();
    expect(await stop.isVisible() && await stop.isDisabled(), "a running Antigravity call keeps Stop pending immediately after a room Stop");
    const info = (await page.locator("#last-compile-info").textContent()).trim();
    const chairMoodWhileRunning = await page.locator('.bots-item[data-bot-id="bot-research"] [data-mood]').getAttribute("data-mood");
    expect(
      info.includes("남은 분담 턴을 취소했습니다") && !info.includes("중지했습니다") && chairMoodWhileRunning === "working",
      `delegation: running Antigravity bot stays working and notice is honest: info="${info}", mood=${chairMoodWhileRunning}`,
    );
    await tell({ kind: "bot_mood", bot_id: "bot-research", channel_id: "ch-main", mood: "idle" });
    await page.evaluate(() => {
      window.__TEST_STATE__.pendingSend?.resolve({ binding_mode: "direct", dynamic_memory_sent: false });
    });
    await page.waitForFunction(() => !document.getElementById("btn-send").disabled);
    const chairMoodAfterFinish = await page.locator('.bots-item[data-bot-id="bot-research"] [data-mood]').getAttribute("data-mood");
    expect(chairMoodAfterFinish === "idle", `delegation: Antigravity bot returns to idle only after backend finish_turn: ${chairMoodAfterFinish}`);
  }, `${past}&antigravity-chair`);

  await stageB2Case(page, baseUrl, "delegation: a tag runs one bot alone and a room's settings say what the chair is told", async () => {
    await page.locator('#transcript-items .bots-msg[data-seq="8"]').waitFor();
    await composer.fill("@문서봇 한마디만 해 주세요");
    await frames();
    await composer.press("Escape");
    expect((await cost.textContent()).trim() === "@문서봇만 응답 · 1턴", `delegation: a tag says it runs alone, with no split: ${await cost.textContent()}`);
    await page.locator("#btn-send").click();
    await page.waitForFunction(() => window.__TEST_STATE__.counts.bots_send_message === 1);
    expect(await page.evaluate(() => window.__TEST_STATE__.lastSendArgs.bot_id) === "bot-writer", "delegation: a tagged send goes to the tagged bot");
    await page.waitForFunction(() => !document.getElementById("btn-send").disabled);

    const note = page.locator("#room-modal-share-note");
    expect(await note.isHidden(), "delegation: the line on what the chair is told stays out of the way until the settings are open");
    await page.locator("#btn-room-settings").click();
    await page.locator("#room-modal").waitFor();
    const said = (await note.textContent()).trim();
    expect(await note.isVisible() && said.includes("2개 이상") && !said.includes("서로 다른 제공자") && said.includes("ROLE.md") && said.includes("MEMORY.md") && said.includes("바이트 상한") && said.includes("진행자의 모델"), `delegation: one quiet line in the settings says rooms with 2+ bots send bounded summaries of every member's role and memory to the chair's model: ${said}`);
    expect(await note.evaluate((node) => node.tagName === "P" && node.getAttribute("role") === null), "delegation: it is a plain paragraph, not an alert");
    // With one member left there is no split, and nothing is sent.
    const picks = page.locator("#room-modal-picks .bots-room-chip");
    for (const at of [1, 2, 3, 4]) await picks.nth(at).click();
    await frames();
    expect(await picks.evaluateAll((nodes) => nodes.filter((node) => node.getAttribute("aria-pressed") === "true").length) === 1 && await note.isHidden(), "delegation: with one bot picked the line goes");
    await picks.nth(1).click();
    await frames();
    expect(await note.isVisible(), "delegation: and comes back with a second");
  }, scene);

  await stageB2Case(page, baseUrl, "delegation: a refused lookup leaves a reason, not a start or an answer", async () => {
    await page.locator('#transcript-items .bots-msg[data-seq="5"]').waitFor();
    await tell({ kind: "human_message", channel_id: "ch-main", message: person(6, "자료를 나눠서 확인해 주세요.") });
    await tell({ kind: "turn_completed", bot_id: "bot-research", channel_id: "ch-main", mood: "responded", message: planMessage() });
    await tell({ kind: "peer_turn_failed", bot_id: "bot-writer", channel_id: "ch-main", trigger_seq: 7,
      message: bot(8, "bot-writer", "turn_failed", "research_unavailable", 7) });
    const shown = await card(7);
    const reason = await page.locator('#transcript-items .bots-msg[data-seq="8"]').innerText();
    expect(shown?.now === "0" && shown.rows[0].state === "failed" && await starts(7) === null,
      "a blocked investigation never starts or counts as a reply");
    expect(reason.includes("읽기 전용 조사") && !reason.includes("research_unavailable"), `blocked: ${reason}`);
  }, past);

  await stageB2Case(page, baseUrl, "delegation: a plan and two starts in one frame count only actual replies", async () => {
    await page.locator('#transcript-items .bots-msg[data-seq="5"]').waitFor();
    const plan = planMessage();
    plan.delegation_plan.shares[2].skipped = true;
    const batch = async (events) => {
      await page.evaluate((events) => events.forEach((ev) => window.__TEST_STATE__.deltaListener(ev)), events);
      await frames();
    };
    const inRoom = (kind, bot_id, mood, message) => ({ kind, bot_id, mood, message, channel_id: "ch-main" });
    await batch([
      inRoom("human_message", "person", null, person(6, "두 가지를 함께 확인해 주세요.")),
      inRoom("turn_completed", "bot-research", "responded", plan),
      inRoom("turn_streaming", "bot-writer", "working"), started("bot-writer"),
      inRoom("turn_streaming", "bot-reviewer", "working"), started("bot-reviewer"),
    ]);
    const live = await card(7);
    expect(live?.now === "0" && live.max === "2" && live.rows.filter((share) => share.state === "working").length === 2,
      `starts: both are working, neither has answered: ${JSON.stringify(live)}`);
    expect((await starts(7))?.lines.length === 2, "starts: a plan received in the same frame already owns both notices");
    const reply = (seq, id, text) => inRoom("peer_reply", id, "responded", bot(seq, id, "bot", text, 7));
    await batch([reply(8, "bot-reviewer", "비교했습니다."), reply(9, "bot-writer", "확인했습니다.")]);
    expect((await card(7)).now === "2", "starts: only the two answers advance the count");
    const report = inRoom("peer_reply", "bot-research", "responded", bot(10, "bot-research", "delegation_result", "RESULT: 확인 완료\nWHO: 두 명\nREMAINING: 없음\nNEXT: 없음", 7));
    await batch([report, report]);
    expect((await card(7)).phase === "closed" && (await starts(7)).lines.length === 2
      && await page.locator('#transcript-items .bots-msg[data-seq="10"] .bots-result').count() === 1,
      "starts: the chair closes once and the two notices remain distinct from replies");
  }, past);

  await stageB2Case(page, baseUrl, "delegation: a member says what it took on when its turn really begins, and why some shares wait", async () => {
    await page.locator('#transcript-items .bots-msg[data-seq="5"]').waitFor();
    await page.evaluate(() => { window.__TEST_STATE__.sendStreamOnly = true; });
    const asked = "베타 공개 준비도 나눠서 진행해 주세요.";
    await composer.fill(asked);
    await page.locator("#btn-send").click();
    await page.waitForFunction(() => window.__TEST_STATE__.counts.bots_send_message === 1);
    const plan = planMessage();
    // Words a chair could write: none of them becomes markup, or a slot of the sentence.
    plan.delegation_plan.shares[0].text = "<img src=x onerror=alert(1)> {{task}} 안내 글을 쓴다";
    await tell({ kind: "peer_reply", channel_id: "ch-main", bot_id: "person", message: person(6, asked) });
    await tell({ kind: "turn_completed", bot_id: "bot-research", channel_id: "ch-main", mood: "responded", message: plan });
    const states = async () => (await card(7))?.rows.map((row) => row.state).join();
    expect(await starts(7) === null && await states() === "waiting,waiting,waiting,skipped", `starts: a plan nobody has begun has no line under it: ${await states()}`);
    const before = await untouched();
    const at = Date.UTC(2026, 2, 3, 12, 16, 0);

    await tell(ordered("a-reason-this-window-does-not-know"));
    let shown = await starts(7);
    expect(shown?.order === ORDER_WORDS[""][1] && shown.lines.length === 0 && shown.label === null && shown.outside,
      `starts: an unknown reason alone shows the general notice before anyone begins: ${JSON.stringify(shown)}`);
    await tell(ordered("capacity"));
    shown = await starts(7);
    expect(shown.order === ORDER_WORDS.capacity[1] && shown.lines.length === 0 && shown.outside,
      `starts: a known reason replaces the general notice: ${JSON.stringify(shown)}`);
    await tell(started("bot-writer", { started_at_ms: at }));
    shown = await starts(7);
    const first = `문서봇 저는 이 일을 맡겠습니다: <img src=x onerror=alert(1)> {{task}} 안내 글을 쓴다 ${await clock(at)}`;
    expect(shown.lines.length === 1 && shown.lines[0].who === "문서봇" && shown.lines[0].said === first && shown.lines[0].time === await clock(at) && shown.lines[0].faces === 1,
      `starts: the member's own line — its face, its name, the share the plan gave it and when it began: ${JSON.stringify(shown.lines)}`);
    expect(shown.label === "착수 알림" && shown.outside && shown.images === 0, `starts: the lines are a named list under the card, and a share's words stay text: ${JSON.stringify(shown)}`);
    expect(await untouched() === before, `starts: a start and its reason add no line to the room, send no command, tell no turn and move no count:\n${await untouched()}\n${before}`);

    const kept = JSON.stringify(shown);
    for (const stray of [
      started("bot-qa"), // the share the chair left out
      started("bot-research"), // the chair, which the plan gave no share
      started("nobody"),
      started(null),
      started("bot-reviewer", { trigger_seq: 2 }), // a split the chair closed
      ordered("account", { trigger_seq: 2 }),
      started("bot-reviewer", { trigger_seq: 6 }), // the person's own message
      started("bot-reviewer", { trigger_seq: 99 }), // no line of this room
      started("bot-reviewer", { trigger_seq: "7" }),
      started("bot-reviewer", { channel_id: "ch-design" }), // another room's seventh line
      started("bot-reviewer", { channel_id: "ch-nowhere" }),
      started("bot-writer", { started_at_ms: at + 3_600_000 }), // told again: the first stands
      started("BOT-WRITER", { started_at_ms: at + 7_200_000 }),
      ordered("capacity"),
    ]) await tell(stray);
    expect(JSON.stringify(await starts(7)) === kept && await starts(2) === null,
      `starts: a share left out, a bot the plan does not name, another plan, another room and a second telling draw nothing: ${JSON.stringify(await starts(7))} / ${JSON.stringify(await starts(2))}`);
    expect(await untouched() === before, `starts: and none of them adds a room, an unread mark or a call: ${await untouched()}`);

    // Two members whose turns begin in one frame, the plan's third before its second.
    await page.evaluate((deltas) => deltas.forEach((delta) => window.__TEST_STATE__.deltaListener(delta)),
      [started("studio", { started_at_ms: at + 60_000 }), started("bot-reviewer", { started_at_ms: at + 120_000 })]);
    await frames();
    shown = await starts(7);
    expect(shown.lines.map((line) => line.who).join("|") === "문서봇|Studio Bot|디자이너" && shown.lines[0].said === first,
      `starts: members that begin together each get a line, in the order their turns began: ${JSON.stringify(shown.lines)}`);
    expect(shown.lines[1].said === `Studio Bot 저는 이 일을 맡겠습니다: 시안을 비교한다 ${await clock(at + 60_000)}`
      && shown.lines[2].said === `디자이너 저는 이 일을 맡겠습니다: 시안을 고친다 ${await clock(at + 120_000)}`, `starts: each says its own share: ${JSON.stringify(shown.lines)}`);
    expect(await untouched() === before, `starts: three starts on, every share still waits and the count has not moved: ${await untouched()}`);

    for (const reason of ["account", "isolation", "dependent", "capacity"]) {
      await tell(ordered(reason));
      expect((await starts(7)).order === ORDER_WORDS[reason][1], `starts: the ${reason} reason in the person's words: ${(await starts(7)).order}`);
    }
    for (const unknown of ["<img src=x onerror=alert(1)>", undefined]) {
      await tell(ordered(unknown));
      shown = await starts(7);
      expect(shown.order === ORDER_WORDS[""][1] && shown.images === 0 && shown.lines.length === 3,
        `starts: a reason the window does not know still says the shares take turns, in the window's words alone: ${JSON.stringify(shown)}`);
    }
    expect(await untouched() === before, "starts: a reason moves nothing either");

    await page.evaluate(() => window.__TEST_STATE__.pendingSend.resolve());
    await page.waitForFunction(() => !document.getElementById("btn-send").disabled);
    await frames();
    expect((await card(7)).phase === "stopped" && (await starts(7))?.lines.length === 3, `starts: the lines stay when the send ends with shares unanswered: ${JSON.stringify(await starts(7))}`);
  }, past);

  await stageB2Case(page, baseUrl, "delegation: the start lines leave a turn's bubble and the person's cards alone, and stay through the result", async () => {
    await page.locator('#transcript-items .bots-msg[data-seq="8"]').waitFor();
    const request = page.locator('[data-approval-id="appr-delegation"]');
    await request.waitFor();
    const before = await untouched();
    await tell(started("bot-reviewer"));
    const alone = await starts(7);
    expect(alone?.lines.length === 1 && alone.lines[0].said === "디자이너 저는 이 일을 맡겠습니다: 첫 화면 시안을 고친다" && alone.lines[0].time === null && alone.order === null,
      `starts: a start told with no time is a line with no clock, and with no reason told none is said: ${JSON.stringify(alone)}`);
    expect(await untouched() === before && (await request.innerText()).includes("시안 두 가지를 비교한다"),
      `starts: the card that waits for the person, and the share it names, are as they were: ${await untouched()}`);

    const told = () => page.locator("#live-stream-status").textContent();
    await tell({ kind: "turn_streaming", bot_id: "bot-reviewer", channel_id: "ch-main", mood: "working", live_text: "" });
    await tell({ kind: "turn_streaming", bot_id: "bot-reviewer", channel_id: "ch-main", mood: "working", live_text: "시안을 고치는 중이에요" });
    expect((await card(7)).rows.map((row) => row.state).join() === "done,working,waiting_person,skipped" && await told() === "디자이너 쓰는 중…"
      && (await page.locator("#live-stream-text").textContent()).includes("시안을 고치는 중이에요"), `starts: the member's turn streams as any turn does: ${await told()}`);

    // A start told while the person reads another room is kept for the room it names.
    await page.locator('[data-channel-id="ch-design"]').click();
    await page.locator('#transcript-items .bots-msg[data-seq="901"]').waitFor();
    const unread = await page.locator(".bots-unread").count();
    await tell(started("studio"));
    expect(await page.locator(".bots-delegation-starts").count() === 0 && await page.locator(".bots-unread").count() === unread, "starts: another room draws none of them and counts nothing unread");
    await page.locator('[data-channel-id="ch-main"]').click();
    await page.locator('#transcript-items .bots-msg[data-seq="7"] .bots-delegation-card').waitFor();
    expect((await starts(7))?.lines.map((line) => line.who).join("|") === "디자이너|Studio Bot", `starts: back in the room, both lines stand under its plan: ${JSON.stringify(await starts(7))}`);

    await tell({ kind: "peer_reply", bot_id: "bot-research", channel_id: "ch-main", mood: "responded", message: bot(9, "bot-research", "delegation_result", "RESULT: 반만 끝났어요.\nWHO: 문서봇만 끝냈어요.\nREMAINING: 없음\nNEXT: 없음", 7) });
    const closed = await starts(7);
    expect((await card(7)).phase === "closed" && closed?.lines.length === 2, `starts: the lines stay under the plan after the chair's result closes it: ${JSON.stringify(closed)}`);
    // A split that is closed began nothing more: a late start and a late reason are not drawn.
    await tell(started("bot-writer"));
    await tell(ordered("account"));
    expect(JSON.stringify(await starts(7)) === JSON.stringify(closed), `starts: a closed split takes no late start and no late reason: ${JSON.stringify(await starts(7))}`);
  }, scene);

  await stageB2Case(page, baseUrl, "delegation: a rewound or cleared room forgets its start lines", async () => {
    await page.locator('#transcript-items .bots-msg[data-seq="8"]').waitFor();
    await tell(ordered("dependent"));
    await tell(started("bot-reviewer"));
    expect((await starts(7))?.lines.length === 1 && (await starts(7)).order === ORDER_WORDS.dependent[1], `starts: a line and a reason to forget: ${JSON.stringify(await starts(7))}`);
    const read = await page.evaluate(() => window.__TEST_STATE__.counts.bots_channel_page || 0);
    await tell({ kind: "channel_rewound", channel_id: "ch-main" });
    await page.waitForFunction((read) => (window.__TEST_STATE__.counts.bots_channel_page || 0) > read, read);
    await page.locator('#transcript-items .bots-msg[data-seq="7"] .bots-delegation-card').waitFor();
    expect(await starts(7) === null, `starts: the room was rewound, so the plan its store still holds is drawn without them: ${JSON.stringify(await starts(7))}`);
    await tell(started("studio"));
    expect((await starts(7))?.lines.map((line) => line.who).join() === "Studio Bot" && (await starts(7)).order === null, `starts: a turn that begins after the rewind is told as any other: ${JSON.stringify(await starts(7))}`);
    await tell({ kind: "channel_cleared", channel_id: "ch-main" });
    await page.waitForFunction(() => window.__BOTS_DEBUG__.getMessageCount() === 0);
    // The numbers come round again in a cleared room: a new plan numbered 7 inherits nothing.
    await tell({ kind: "peer_reply", bot_id: "bot-research", channel_id: "ch-main", mood: "responded", message: planMessage() });
    await page.locator('#transcript-items .bots-msg[data-seq="7"] .bots-delegation-card').waitFor();
    expect(await starts(7) === null, `starts: a cleared room forgets them too: ${JSON.stringify(await starts(7))}`);
  }, scene);

  await stageB2Case(page, baseUrl, "delegation: the start lines begin where the card does and wrap in a narrow room", async () => {
    await page.locator('#transcript-items .bots-msg[data-seq="5"]').waitFor();
    const plan = planMessage();
    // Shares with no place to break: one long Korean word, and an address.
    plan.delegation_plan.shares[1].text = "첫화면시안을고친다".repeat(8);
    plan.delegation_plan.shares[2].text = `https://example.com/${"a".repeat(90)}`;
    await tell({ kind: "peer_reply", channel_id: "ch-main", bot_id: "person", message: person(6, "베타 공개 준비도 나눠서 진행해 주세요.") });
    await tell({ kind: "peer_reply", bot_id: "bot-research", channel_id: "ch-main", mood: "responded", message: plan });
    const at = Date.UTC(2026, 2, 3, 12, 16, 0);
    for (const delta of [ordered("isolation"), started("bot-writer", { started_at_ms: at }), started("bot-reviewer", { started_at_ms: at }), started("studio", { started_at_ms: at })]) await tell(delta);
    const box = page.locator('#transcript-items .bots-msg[data-seq="7"] .bots-delegation-starts');
    await box.waitFor();
    const measure = () => page.evaluate(() => {
      const row = document.querySelector('#transcript-items .bots-msg[data-seq="7"]');
      const box = row.querySelector(".bots-delegation-starts");
      const textStart = (node) => {
        const range = document.createRange();
        range.selectNodeContents(node);
        return range.getClientRects()[0].left;
      };
      return {
        overflow: [...document.querySelectorAll(".bots-stage, .bots-delegation-starts, .bots-delegation-order, .bots-delegation-start, .bots-delegation-start p")]
          .filter((node) => node.scrollWidth > node.clientWidth + 1).map((node) => node.className || node.tagName),
        end: document.querySelector(".bots-transcript-viewport").getBoundingClientRect().right,
        card: row.querySelector(".bots-bubble").getBoundingClientRect().left,
        order: textStart(box.querySelector(".bots-delegation-order")),
        lines: [...box.querySelectorAll(".bots-delegation-start")].map((line) => {
          const face = line.querySelector(".bot-avatar").getBoundingClientRect();
          const said = line.querySelector("p").getBoundingClientRect();
          return { face: face.width, faceEnd: face.right, name: textStart(line.querySelector("strong")), end: said.right, height: said.height };
        }),
      };
    });
    try {
      for (const [width, height, theme] of [[1440, 900, "dark"], [320, 580, "light"], [740, 320, "dark"], [320, 320, "dark"]]) {
        await page.setViewportSize({ width, height });
        await page.evaluate((theme) => {
          window.__TEST_STATE__.settings.theme = theme;
          window.__TEST_STATE__.settingsListener({ payload: { keys: ["theme"] } });
        }, theme);
        await page.locator(`html[data-theme="${theme}"]`).waitFor();
        await box.scrollIntoViewIfNeeded();
        await frames();
        const fit = await measure();
        expect(!fit.overflow.length && fit.lines.length === 3 && fit.lines.every((line) => line.end <= fit.end + 0.5), `${width}x${height}: the start lines and their reason stay inside the room: ${JSON.stringify(fit)}`);
        expect(Math.abs(fit.order - fit.card) <= 1 && fit.lines.every((line) => Math.abs(line.name - fit.card) <= 1 && line.face === 24 && line.faceEnd <= line.name),
          `${width}x${height}: the words begin where the card does, each beside its bot's small face: ${JSON.stringify(fit)}`);
        if (width === 320) expect(fit.lines[1].height > 36 && fit.lines[2].height > 36, `${width}x${height}: a long share wraps under its own name: ${JSON.stringify(fit.lines)}`);
        await page.screenshot({ path: join(SCREENSHOT_DIR, `bots-delegation-starts-${width}-${height}.png`), animations: "disabled" });
      }
    } finally {
      await page.setViewportSize({ width: 1440, height: 900 });
    }
  }, past);

  await stageB2Case(page, baseUrl, "delegation: five languages", async () => {
    await page.locator('#transcript-items .bots-msg[data-seq="8"]').waitFor();
    await tell({ kind: "turn_streaming", bot_id: "bot-reviewer", channel_id: "ch-main", mood: "working", live_text: "" });
    const begun = Date.UTC(2026, 2, 3, 12, 16, 0);
    await tell(started("bot-reviewer", { started_at_ms: begun }));
    await page.click("#room-details > summary");
    await page.locator("#btn-room-settings").click();
    await page.locator("#room-modal").waitFor();
    for (const locale of ["en", "es", "ja", "zh", "ko"]) {
      await setLocale(locale);
      const live = await card(7);
      const closedCard = await card(2);
      const done = await result(5);
      const catalog = locale === "ko" ? null : await catalogWords(locale);
      for (const [reason, [key, korean]] of Object.entries(ORDER_WORDS)) {
        await tell(ordered(reason));
        const order = (await starts(7))?.order;
        expect(order === (catalog ? catalog[key] : korean), `delegation: why shares wait (${reason || "a reason unknown"}) in ${locale}: ${order}`);
      }
      const line = await starts(7);
      const said = catalog ? formatCatalog(catalog, "bots.delegationStartLine", { task: "첫 화면 시안을 고친다" }) : "저는 이 일을 맡겠습니다: 첫 화면 시안을 고친다";
      expect(line?.lines[0]?.said === `디자이너 ${said} ${await clock(begun)}` && line.label === (catalog ? catalog["bots.delegationStartsLabel"] : "착수 알림"),
        `delegation: a member's start line in ${locale}: ${JSON.stringify(line)}`);
      if (locale === "ko") {
        expect(live?.title === "업무 분담" && live.caption === "1/3 응답 · 진행 중" && done?.titles.join("|") === "결과|누가 무엇을 했나|남은 것|다음에 할 일", "delegation: the card in Korean");
        continue;
      }
      expect(live?.title === catalog["bots.delegationTitle"] && live.list === catalog["bots.delegationListLabel"], `delegation: the card's title in ${locale}: ${live?.title}`);
      expect(live.caption === formatCatalog(catalog, "bots.delegationProgress", { total: 3, done: 1 }) && closedCard.caption === formatCatalog(catalog, "bots.delegationProgressDone", { total: 2, done: 2 }), `delegation: the bar's words in ${locale}: ${live.caption} / ${closedCard.caption}`);
      expect(live.rows.map((row) => row.word).join("|") === [catalog["bots.delegationDone"], catalog["bots.delegationWorking"], catalog["bots.delegationWaitingPerson"], catalog["bots.delegationSkipped"]].join("|"), `delegation: the four standings in ${locale}: ${live.rows.map((row) => row.word)}`);
      expect(done?.titles.join("|") === [catalog["bots.resultCellResult"], catalog["bots.resultCellWho"], catalog["bots.resultCellRemaining"], catalog["bots.conclusionNext"]].join("|"), `delegation: the result card's cells in ${locale}: ${done?.titles}`);
      expect((await page.locator("#room-modal-share-note").textContent()).trim() === catalog["bots.roomShareNote"].trim(), `delegation: what the chair is told, said in ${locale}`);
      expect((await page.locator("#room-cost-details").textContent()).trim() === formatCatalog(catalog, "bots.costDiscussionHint", { chair: "기획봇", turns: 8, delegateTurns: 7, accounts: "예제 구독 계정, 예제 API 계정, 예제 구독 프로필" }), `delegation: the cost line in ${locale}: ${await page.locator("#room-cost-details").textContent()}`);
      expect((await stop.getAttribute("aria-label")) === catalog["bots.stopDelegation"], `delegation: Stop in ${locale}: ${await stop.getAttribute("aria-label")}`);
      await composer.fill("@문서봇 ");
      await frames();
      expect((await page.locator("#discussion-cost").textContent()).trim() === formatCatalog(catalog, "bots.costTagged", { name: "문서봇" }), `delegation: a tag's cost line in ${locale}`);
      await composer.fill("");
    }
  }, scene);
}

async function checkStageC2Endpoint(page, baseUrl) {
  const modal = page.locator("#bot-modal");
  const local = page.locator("#bots-list").getByRole("button", { name: /^로컬 봇/ });
  const card = page.locator("#shared-endpoint-card");
  const keyCalls = () => page.evaluate(() => window.__TEST_STATE__.keyCalls);
  const handOf = (cmd) => page.evaluate((cmd) => window.__TEST_STATE__.personHeadersSeen.filter((seen) => seen.cmd === cmd).map((seen) => seen.hand), cmd);
  const count = (cmd) => page.evaluate((cmd) => window.__TEST_STATE__.counts[cmd] || 0, cmd);
  const darkKorean = async (what) => assert(await page.locator('html[lang="ko"][data-theme="dark"]').count() === 1, `${what} must be dark Korean`);
  const c2Case = (name, run) => stageB2Case(page, baseUrl, `C-2 ${name}`, run, "&stage-c2");

  await c2Case("the form of a new endpoint bot", async () => {
    await page.click("#btn-new-bot");
    assert(await page.locator("#form-provider option").count() === 4, "the form offers the three account providers and the endpoint");
    assert(await page.locator('#form-provider option[value="zo_endpoint"]').textContent() === "API 연결 (전용 격리)", "the endpoint is offered as an API connection, with its isolation badge after it");
    assert(await page.locator("#endpoint-fields").isHidden(), "an account provider shows no endpoint fields");
    await page.selectOption("#form-provider", "zo_endpoint");
    assert(await page.locator("#endpoint-fields").isVisible(), "the endpoint provider shows its fields");
    for (const hidden of ["#form-account-field", "#modal-account-status", "#model-effort-row", "#form-workspace-field", "#endpoint-key-saved", "#btn-clear-endpoint-key"]) {
      assert(await page.locator(hidden).isHidden(), `${hidden} must not be drawn for a new endpoint bot`);
    }
    assert(await page.locator("#form-endpoint-url").getAttribute("placeholder") === "http://127.0.0.1:11434/v1", "the address field shows the local example");
    assert(await page.locator("#form-endpoint-model").getAttribute("placeholder") === "qwen2.5-coder:14b", "the model field shows an example name");
    assert(await page.locator("#form-endpoint-key").getAttribute("type") === "password", "the key is typed into a password field");
    assert(await page.locator("#endpoint-notice").textContent() === "구독 로그인을 쓰지 않고 지정한 끝점 하나에만 연결합니다 · 실패해도 다른 모델로 넘기지 않습니다", "the one quiet notice says what the endpoint is");
    assert((await page.locator("#endpoint-key-hint").textContent()).includes("로컬 서버는 비워도 됩니다"), "the key hint says a local server needs none");
    const buttons = await modal.getByRole("button").allTextContents();
    assert(!buttons.some((text) => /테스트|test/i.test(text)), `the form must not offer a connection test: ${buttons.join(" | ")}`);
    assert(await count("bots_test_endpoint_connection") === 0, "no connection test is ever asked of the backend");

    await page.fill("#form-bot-name", "Local Two");
    await page.fill("#form-bot-summary", "내 컴퓨터의 모델로 답합니다.");
    await page.fill("#form-endpoint-url", "http://127.0.0.1:11434/v1");
    await page.fill("#form-endpoint-model", "qwen2.5-coder:14b");
    await page.fill("#form-endpoint-key", "sk-local-fixture-key");
    await darkKorean("the endpoint form screenshot");
    await pause(page, 100);
    await page.screenshot({ path: join(SCREENSHOT_DIR, "bots-stage-c2-modal-zo-endpoint.png"), animations: "disabled" });

    await page.click("#btn-submit-bot");
    await modal.waitFor({ state: "hidden" });
    const draft = await page.evaluate(() => window.__TEST_STATE__.createdPayloads.at(-1));
    assert(JSON.stringify(draft.binding) === JSON.stringify({ provider: "zo_endpoint", account_id: null, model: "qwen2.5-coder:14b", effort: null }), `an endpoint bot binds no account and no effort: ${JSON.stringify(draft.binding)}`);
    assert(JSON.stringify(draft.custom_endpoint) === JSON.stringify({ base_url: "http://127.0.0.1:11434/v1", model_id: "qwen2.5-coder:14b" }), `the draft carries the endpoint: ${JSON.stringify(draft.custom_endpoint)}`);
    assert(draft.workspace_path === null && !JSON.stringify(draft).includes("sk-local-fixture-key"), "the folder is not asked and the key is no part of the bot");
    assert((await handOf("bots_create")).join() === "person", "saving an endpoint bot is the person's own press");
    const [keyCall, ...others] = await keyCalls();
    assert(!others.length && keyCall.cmd === "bots_set_endpoint_api_key" && keyCall.bot_id === draft.id && keyCall.api_key === "sk-local-fixture-key" && keyCall.hand === "person", `the typed key is kept once, for the new bot, by the person: ${JSON.stringify(await keyCalls())}`);
    assert(await page.inputValue("#form-endpoint-key") === "", "the key typed is not left in the form");
    await openCard(page, draft.id);
    assert(await page.locator("#active-bot-wire").textContent() === "전용 격리" && (await page.locator("#active-bot-account").innerText()).endsWith("127.0.0.1:11434"), "the card says where the endpoint bot talks to, not an account");
    assert(await page.locator('.bots-item[aria-current="true"] .bots-item-sub').textContent() === "내 컴퓨터의 모델로 답합니다.", "the list says what the bot is for");
    await page.click("#btn-new-routine");
    assert(await page.locator("#routine-subscription-note").isHidden(), "an endpoint bot's routines use no subscription, so the notice stays away");
  });

  await c2Case("the shared settings and the edit form of a saved endpoint bot", async () => {
    await page.click("#btn-new-routine");
    await page.selectOption("#routine-bot", "bot-research");
    assert(await page.locator("#routine-subscription-note").isVisible(), "an account bot on a subscription still says so");
    await page.selectOption("#routine-bot", "bot-local");
    assert(await page.locator("#routine-subscription-note").isHidden(), "the endpoint bot's routines say nothing of a subscription");
    await local.click();
    await page.click("#inspector-tab-shared");
    const row = page.locator("#shared-settings-list li").filter({ hasText: "API 연결" });
    assert(await row.count() === 1, "the shared providers list the endpoint provider");
    const rowText = await row.textContent();
    assert(rowText.includes("전용 격리") && rowText.includes("봇마다 지정한 끝점 하나에만 연결합니다") && !rowText.includes("IDE 모델"), `the endpoint row names no IDE model and no account: ${rowText}`);
    assert(await card.isVisible() && await card.locator("h2").textContent() === "로컬 봇의 끝점", "the selected endpoint bot shows its own endpoint");
    const rows = card.locator("li");
    const first = await rows.nth(0).textContent();
    assert(first.includes("http://127.0.0.1:11434/v1") && first.includes("qwen2.5-coder:14b"), `the card names the address and the model: ${first}`);
    assert((await rows.nth(1).textContent()).includes("저장됨") && await rows.nth(1).getByRole("button", { name: "지우기", exact: true }).isVisible(), "the kept key shows as saved, with its clear button");
    assert(!(await card.textContent()).includes("sk-"), "the key itself is never on screen");
    await darkKorean("the endpoint inspector screenshot");
    await pause(page, 100);
    await page.screenshot({ path: join(SCREENSHOT_DIR, "bots-stage-c2-inspector-zo-endpoint.png"), animations: "disabled" });
    await page.locator("#bots-list").getByRole("button", { name: /^기획봇/ }).click();
    assert(await card.isHidden(), "an account bot has no endpoint card");
    await local.click();

    await page.click("#inspector-tab-memory");
    await page.click("#btn-edit-bot");
    assert(await page.inputValue("#form-provider") === "zo_endpoint" && await page.inputValue("#form-endpoint-url") === "http://127.0.0.1:11434/v1" && await page.inputValue("#form-endpoint-model") === "qwen2.5-coder:14b", "the form opens on the bot's own endpoint");
    assert(await page.inputValue("#form-endpoint-key") === "" && await page.locator("#endpoint-key-saved").isVisible() && await page.locator("#btn-clear-endpoint-key").isVisible(), "a kept key shows as saved and never in the field");
    assert(await page.locator("#form-account-field").isHidden() && await page.locator("#form-workspace-field").isHidden(), "an endpoint bot's form has no account and no folder");
    await page.fill("#form-endpoint-model", "qwen2.5-coder:7b");
    await page.click("#btn-submit-bot");
    await modal.waitFor({ state: "hidden" });
    const updated = await page.evaluate(() => window.__TEST_STATE__.updatedDraft);
    assert(updated.binding.model === "qwen2.5-coder:7b" && updated.custom_endpoint.model_id === "qwen2.5-coder:7b" && updated.custom_endpoint.base_url === "http://127.0.0.1:11434/v1", `the edit changes the model alone: ${JSON.stringify(updated)}`);
    assert((await handOf("bots_update")).join() === "person" && (await keyCalls()).length === 0, "the edit is the person's, and an empty key field keeps the kept key without sending one");
    await page.click("#inspector-tab-shared");
    assert((await rows.nth(1).textContent()).includes("저장됨"), "the key is still kept after the model changed");

    await page.click("#inspector-tab-memory");
    await page.click("#btn-edit-bot");
    await page.fill("#form-endpoint-url", "http://models.example.com/v1");
    await page.click("#btn-submit-bot");
    const savedKeyRefusal = "저장된 키가 있어 공개 주소(HTTP)로 바꿀 수 없어요. HTTPS 주소를 쓰거나 먼저 키를 지우세요";
    await modal.locator("#modal-error").filter({ hasText: savedKeyRefusal }).waitFor();
    const shown = await modal.locator("#modal-error").textContent();
    assert(!shown.includes("endpoint_saved_key_needs_https"), `the code is not shown: ${shown}`);
    assert(await modal.isVisible() && (await page.evaluate(() => window.__TEST_STATE__.updatedDraft.custom_endpoint.base_url)) === "http://127.0.0.1:11434/v1", "an edit that would send a kept key to a public HTTP address changes nothing");
    await page.fill("#form-endpoint-url", "http://127.0.0.1:11435/v1");
    await page.click("#btn-submit-bot");
    await modal.waitFor({ state: "hidden" });
    await page.click("#inspector-tab-shared");
    await rows.nth(1).getByText("없음", { exact: true }).waitFor();
    assert(await rows.nth(1).getByRole("button", { name: "지우기" }).count() === 0, "a key does not follow its bot to another host, and the window shows the truth");
  });

  await c2Case("only the person's own press keeps or removes a key", async () => {
    await local.click();
    await page.click("#inspector-tab-shared");
    const clear = card.getByRole("button", { name: "지우기", exact: true });
    await page.evaluate(() => { window.__ALLOW_SYNTHETIC_TESTS__ = false; });
    await clear.dispatchEvent("click");
    assert((await keyCalls()).length === 0 && await clear.isVisible(), "a script's click on the card must not remove the key");

    await page.click("#inspector-tab-memory");
    await page.click("#btn-edit-bot");
    await page.fill("#form-endpoint-key", "sk-typed-by-a-script");
    await page.locator("#bot-form").dispatchEvent("submit");
    await modal.locator("#modal-error").filter({ hasText: NEEDS_PERSON }).waitFor();
    assert(await count("bots_update") === 0 && (await keyCalls()).length === 0, "a script's save sends neither the bot nor its key");
    await page.locator("#btn-clear-endpoint-key").dispatchEvent("click");
    assert((await keyCalls()).length === 0 && await page.locator("#endpoint-key-saved").isVisible(), "a script's click on the form must not remove the key");

    await page.locator("#btn-clear-endpoint-key").click();
    await page.waitForFunction(() => window.__TEST_STATE__.keyCalls.length === 1);
    const [call] = await keyCalls();
    assert(call.cmd === "bots_clear_endpoint_api_key" && call.bot_id === "bot-local" && call.hand === "person", `the person's press removes the key: ${JSON.stringify(call)}`);
    assert(await page.locator("#endpoint-key-saved").isHidden() && await page.locator("#btn-clear-endpoint-key").isHidden(), "a removed key shows no badge and no button");
    await page.keyboard.press("Escape");
    await page.click("#btn-bot-discard-close");
    await page.click("#inspector-tab-shared");
    await card.locator("li").nth(1).getByText("없음", { exact: true }).waitFor();
  });

  await c2Case("a key that may not go to a public HTTP address is refused, and the bot is kept", async () => {
    await page.click("#btn-new-bot");
    await page.selectOption("#form-provider", "zo_endpoint");
    await page.fill("#form-bot-name", "Remote Bot");
    await page.fill("#form-bot-summary", "A remote endpoint.");
    await page.fill("#form-endpoint-url", "http://models.example.com/v1");
    await page.fill("#form-endpoint-model", "remote-model");
    await page.fill("#form-endpoint-key", "sk-remote-fixture-key");
    await page.click("#btn-submit-bot");
    const error = page.locator("#modal-error");
    await error.waitFor();
    const words = await error.textContent();
    assert(words.includes("봇은 저장했지만 키는 저장하지 못했어요") && words.includes("공개 주소(HTTP)로는 키를 보낼 수 없어요"), `the refusal is said in the person's words: ${words}`);
    assert(!words.includes("sk-remote-fixture-key") && !words.includes("endpoint_key_needs_https"), "neither the key nor the code is shown");
    assert(await modal.isVisible() && await page.locator("#modal-title").textContent() === "봇 설정 수정", "the form goes on, now editing the kept bot");
    assert(await page.inputValue("#form-endpoint-key") === "" && await page.locator("#form-bot-id").isDisabled(), "the refused key is not kept in the form, and the bot's ID cannot change");
    await page.fill("#form-endpoint-url", "https://models.example.com/v1");
    await page.fill("#form-endpoint-key", "sk-remote-fixture-key");
    await page.click("#btn-submit-bot");
    await modal.waitFor({ state: "hidden" });
    assert(await count("bots_create") === 1 && await count("bots_update") === 1, "the retry updates the kept bot instead of creating it again");
    assert((await keyCalls()).filter(({ cmd }) => cmd === "bots_set_endpoint_api_key").length === 2, "the key was offered twice and kept the second time");
  });

  await c2Case("an endpoint that did not answer is told by its host, in every language", async () => {
    await local.click();
    const host = "127.0.0.1:11434";
    await page.evaluate((words) => { window.__TEST_STATE__.nextSendError = words; }, `endpoint_timed_out 45 ${host}`);
    await page.locator("#composer-input").fill("답해 주세요");
    await page.click("#btn-send");
    await page.locator("#last-compile-info").filter({ hasText: `로컬 봇 — ${host} 응답이 늦어 답을 멈췄어요 (45초 · 다른 모델로 넘기지 않음)` }).waitFor();
    await page.evaluate((words) => { window.__TEST_STATE__.nextSendError = words; }, `endpoint_unreachable ${host}`);
    await page.locator("#composer-input").fill("답해 주세요");
    await page.click("#btn-send");
    await page.locator("#last-compile-info").filter({ hasText: `로컬 봇 — ${host}에 닿지 못해 답을 멈췄어요 (다른 모델로 넘기지 않음)` }).waitFor();

    await page.evaluate((host) => {
      const failed = (seq, text) => ({ seq, channel_id: "ch-main", sender_id: "bot-local", kind: "turn_failed", text, reply_to_seq: null, created_at_ms: Date.now() });
      const { deltaListener } = window.__TEST_STATE__;
      deltaListener({ kind: "turn_completed", bot_id: "bot-local", channel_id: "ch-main", mood: "failed", message: failed(9001, `endpoint_unreachable ${host}`) });
      deltaListener({ kind: "turn_completed", bot_id: "bot-local", channel_id: "ch-main", mood: "failed", message: failed(9002, `endpoint_timed_out 45 ${host}`) });
    }, host);
    const korean = { "bots.endpointUnreachable": "{{host}}에 닿지 못해 답을 멈췄어요 (다른 모델로 넘기지 않음)", "bots.endpointTimedOut": "{{host}} 응답이 늦어 답을 멈췄어요 ({{seconds}}초 · 다른 모델로 넘기지 않음)" };
    const said = async (language, key, vars) => {
      const words = language === "ko" ? korean[key] : await page.evaluate(([language, key]) => CATALOG[language]?.[key] ?? null, [language, key]);
      assert(words, `the ${language} catalog must say ${key}`);
      return words.replace(/\{\{(\w+)\}\}/g, (whole, name) => vars[name] ?? whole);
    };
    for (const language of ["en", "es", "ja", "zh", "ko"]) {
      await page.evaluate((language) => {
        const state = window.__TEST_STATE__;
        state.settings.locale = language;
        state.settingsListener({ payload: { keys: ["locale"] } });
      }, language);
      await page.locator(`html[lang="${language}"]`).waitFor();
      const unreachable = await said(language, "bots.endpointUnreachable", { host });
      const late = await said(language, "bots.endpointTimedOut", { host, seconds: 45 });
      assert(unreachable.includes(host) && late.includes(host) && late.includes("45"), `${language}: the words name the host and the seconds: ${unreachable} | ${late}`);
      await page.locator("#transcript-items .bots-msg-text").getByText(unreachable, { exact: true }).waitFor();
      await page.locator("#transcript-items .bots-msg-text").getByText(late, { exact: true }).waitFor();
    }
  });

  await c2Case("a script cannot make or change a bot, an account bot included", async () => {
    await page.evaluate(() => { window.__ALLOW_SYNTHETIC_TESTS__ = false; });
    const refused = modal.locator("#modal-error").filter({ hasText: NEEDS_PERSON });
    await page.click("#btn-new-bot");
    assert(await page.inputValue("#form-provider") !== "zo_endpoint", "the new form starts on an account provider");
    await page.fill("#form-bot-id", "bot-by-script");
    await page.fill("#form-bot-name", "Script Bot");
    await page.fill("#form-bot-summary", "A bot a script tried to make.");
    await page.locator("#bot-form").dispatchEvent("submit");
    await refused.waitFor();
    assert(await count("bots_create") === 0, "a script's submit makes no bot, whatever its provider");
    await page.keyboard.press("Escape");
    await page.click("#btn-bot-discard-close");
    await modal.waitFor({ state: "hidden" });

    await page.locator("#bots-list").getByRole("button", { name: /^기획봇/ }).click();
    await page.click("#btn-edit-bot");
    await page.fill("#form-bot-summary", "Changed by a script.");
    await page.locator("#bot-form").dispatchEvent("submit");
    await refused.waitFor();
    assert(await count("bots_update") === 0, "a script's submit changes no bot, whatever its provider");
    await page.keyboard.press("Escape");
    await page.click("#btn-bot-discard-close");
    await modal.waitFor({ state: "hidden" });

    await page.evaluate(() => { window.__ALLOW_SYNTHETIC_TESTS__ = true; });
    await page.click("#btn-edit-bot");
    await page.fill("#form-bot-summary", "Changed by the person.");
    await page.click("#btn-submit-bot");
    await modal.waitFor({ state: "hidden" });
    assert(await count("bots_update") === 1 && (await handOf("bots_update")).join() === "person", "the person's own press of the same form saves, with the person's hand");
  });

  await c2Case("a generated draft fills the soul and keeps an endpoint bot on its endpoint", async () => {
    await page.click("#btn-new-bot");
    await page.selectOption("#form-provider", "zo_endpoint");
    await page.fill("#form-endpoint-url", "http://127.0.0.1:11434/v1");
    await page.fill("#form-endpoint-model", "qwen2.5-coder:14b");
    await page.fill("#form-autogen-idea", "Review pull requests");
    await page.click("#btn-autogen-bot");
    await page.waitForFunction(() => Boolean(window.__TEST_STATE__.finishAutogen));
    const asked = await page.evaluate(() => window.__TEST_STATE__.autogenRequests.at(-1));
    assert(asked.preferred_provider === "zo_endpoint", `the generation is told the provider picked: ${JSON.stringify(asked)}`);
    await page.evaluate(() => { window.__TEST_STATE__.finishAutogen(); });
    await page.locator('#autogen-status[data-state="ready"]').waitFor();
    assert(await page.inputValue("#form-bot-name") === "Change Reviewer" && await page.inputValue("#form-bot-id") === "bot-change-reviewer", "the draft fills the name and the ID");
    assert(await page.inputValue("#form-provider") === "zo_endpoint", "the draft must not move an endpoint bot onto the route that wrote it");
    assert(await page.locator("#endpoint-fields").isVisible() && await page.locator("#form-account-field").isHidden(), "the endpoint fields stay and no account is asked");
    assert(await page.inputValue("#form-endpoint-url") === "http://127.0.0.1:11434/v1" && await page.inputValue("#form-endpoint-model") === "qwen2.5-coder:14b", "the address and the model name the person typed are kept");
    await page.click("#btn-submit-bot");
    await modal.waitFor({ state: "hidden" });
    const saved = await page.evaluate(() => window.__TEST_STATE__.createdPayloads.at(-1));
    assert(saved.id === "bot-change-reviewer" && saved.binding.provider === "zo_endpoint" && saved.binding.model === "qwen2.5-coder:14b" && saved.binding.account_id === null && saved.custom_endpoint.base_url === "http://127.0.0.1:11434/v1", `the saved bot is the endpoint bot: ${JSON.stringify(saved)}`);
  });

  await c2Case("the form speaks every language", async () => {
    await page.click("#btn-new-bot");
    await page.selectOption("#form-provider", "zo_endpoint");
    const keys = { "#endpoint-notice": "bots.endpointNotice", 'label[for="form-endpoint-url"]': "bots.endpointUrlLabel", 'label[for="form-endpoint-model"]': "bots.endpointModelLabel", 'label[for="form-endpoint-key"]': "bots.endpointKeyLabel", "#endpoint-key-hint": "bots.endpointKeyHint" };
    for (const language of ["en", "es", "ja", "zh"]) {
      await page.evaluate((language) => {
        const state = window.__TEST_STATE__;
        state.settings.locale = language;
        state.settingsListener({ payload: { keys: ["locale"] } });
      }, language);
      await page.locator(`html[lang="${language}"]`).waitFor();
      for (const [selector, key] of Object.entries(keys)) {
        const expected = await page.evaluate(([language, key]) => CATALOG[language]?.[key], [language, key]);
        assert(expected && await page.locator(selector).textContent() === expected, `${language}: ${selector} must say ${key}`);
      }
      for (const key of ["bots.endpointKeyNeedsHttps", "bots.endpointSavedKeyNeedsHttps"]) {
        assert(await page.evaluate(([language, key]) => Boolean(CATALOG[language]?.[key]), [language, key]), `${language}: the catalog must say ${key}`);
      }
      const [provider, isolated] = await page.evaluate((language) => [CATALOG[language]["bots.endpointProvider"], CATALOG[language]["bots.endpointIsolated"]], language);
      assert(await page.locator('#form-provider option[value="zo_endpoint"]').textContent() === `${provider} (${isolated})`, `${language}: the provider list names the endpoint provider, isolation badge after it`);
      assert(await page.locator("#endpoint-fields").isVisible(), `${language}: a language change keeps the endpoint fields`);
    }
  });
}

/* The queue tray and its usage notice at 390 px, dark and Korean, for a bot whose queue stopped on a restart. */
/* 1.1.202 providers: the IDE's other tools are quiet lines and never an option, the endpoint provider is an "API
 * connection" that can be filled from the IDE's saved ones with its key copied in the backend and never through the
 * page, and typing it all by hand still works. Names and addresses are samples. */
async function checkIdeTools(page, baseUrl) {
  const toolsCase = (name, run) => stageB2Case(page, baseUrl, `ide tools ${name}`, run, "&stage-c2&ide-tools");
  const keyCalls = () => page.evaluate(() => window.__TEST_STATE__.keyCalls);
  const count = (cmd) => page.evaluate((cmd) => window.__TEST_STATE__.counts[cmd] || 0, cmd);
  const handOf = (cmd) => page.evaluate((cmd) => window.__TEST_STATE__.personHeadersSeen.filter((seen) => seen.cmd === cmd).map((seen) => seen.hand), cmd);
  const picker = page.locator("#form-saved-api");
  const note = page.locator("#saved-api-note");
  const speak = async (language) => {
    await page.evaluate((language) => {
      const state = window.__TEST_STATE__;
      state.settings.locale = language;
      state.settingsListener({ payload: { keys: ["locale"] } });
    }, language);
    await page.locator(`html[lang="${language}"]`).waitFor();
  };
  const said = (language, key, words = {}) => page.evaluate(([language, key, words]) => {
    const text = CATALOG[language]?.[key];
    return text && text.replace(/\{\{(\w+)\}\}/g, (whole, name) => String(words[name] ?? whole));
  }, [language, key, words]);
  const fillIdentity = async (name) => {
    await page.fill("#form-bot-name", name);
    await page.fill("#form-bot-summary", "Answers from one endpoint.");
  };
  const save = async () => {
    await page.click("#btn-submit-bot");
    await page.locator("#bot-modal").waitFor({ state: "hidden" });
    return page.evaluate(() => window.__TEST_STATE__.createdPayloads.at(-1));
  };
  const openEndpointForm = async () => {
    await page.click("#btn-new-bot");
    await page.selectOption("#form-provider", "zo_endpoint");
    await picker.waitFor();
  };

  await toolsCase("the modal folds the other tools under a title and lists them as quiet lines that cannot be picked", async () => {
    await page.click("#btn-new-bot");
    const card = page.locator("#form-external");
    await card.waitFor();
    assert((await page.locator("#form-external-title").textContent()) === "IDE의 다른 도구", "the fold names the IDE's other tools");
    assert((await page.locator("#form-external-count").textContent()) === "3", "the fold says how many there are");
    assert(await card.evaluate((el) => el.open) === false && await page.locator("#form-external-list").isHidden(), "the list is folded until the person opens it, so it does not push the form's fields away");
    await card.locator("summary").click();
    assert(await card.evaluate((el) => el.open) && await page.locator("#form-external-list").isVisible(), "the title opens the list");
    const rows = page.locator("#form-external-list li");
    assert(await rows.count() === 3, `Devin, OpenCode and the installed tool are listed: ${await rows.count()}`);
    const [devin, opencode, qwen] = await rows.allTextContents();
    assert(devin.includes("Devin") && devin.includes("터미널에서만 열 수 있고 봇으로는 돌리지 않습니다") && devin.includes("아직 봇으로 못 돎"), `Devin says it is only opened in a terminal: ${devin}`);
    assert(opencode.includes("OpenCode") && opencode.includes("봇으로 돌리는 연결이 아직 없습니다") && opencode.includes("설치되지 않음") && opencode.includes("아직 봇으로 못 돎"), `OpenCode says it is not installed and not a bot yet: ${opencode}`);
    assert(qwen.includes("Qwen Code") && qwen.includes("아직 봇으로 못 돎") && !qwen.includes("설치되지 않음"), `an installed tool is not called uninstalled: ${qwen}`);
    const values = await page.locator("#form-provider option").evaluateAll((options) => options.map((option) => option.value));
    assert(JSON.stringify(values) === JSON.stringify(["codex", "claude", "antigravity", "zo_endpoint"]), `the provider list holds only what a bot runs on: ${values}`);
    assert(await page.locator("#form-external-list").locator("button, input, select, a, [tabindex]").count() === 0, "a line of the other tools holds no control");
    assert(await rows.evaluateAll((list) => list.every((row) => row.getAttribute("aria-disabled") === null)), "plain list items do not carry invalid aria-disabled");
    assert(await rows.evaluateAll((list) => list.map((row) => row.dataset.installed).join()) === "true,false,true", "the lines know which tool is installed");
    await rows.first().click();
    await rows.nth(1).click();
    assert(await page.inputValue("#form-provider") === "codex", "pressing a line chooses nothing");
    assert(await page.evaluate(() => (window.__TEST_STATE__.counts.bots_create || 0) === 0), "pressing a line saves nothing");
    await page.click("#btn-close-modal");
    await page.click("#btn-new-bot");
    assert(await card.evaluate((el) => el.open) === false, "a form opened anew finds the list folded again");
  });

  await toolsCase("the inspector lists the same tools and the saved connections without an address or a key", async () => {
    await openCard(page);
    await page.click("#inspector-tab-shared");
    const tools = page.locator("#shared-external-list li");
    assert(await tools.count() === 3 && (await page.locator("#shared-external-title").textContent()) === "IDE의 다른 도구", "the shared tab lists the same three tools");
    assert(await tools.first().locator(".bots-pill").isVisible() && await tools.last().locator(".bots-pill").isVisible(), "every line keeps its status beside its name");
    const sides = await tools.evaluateAll((list) => list.map((row) => Math.round(row.querySelector(".bots-pill").getBoundingClientRect().right - row.getBoundingClientRect().right)));
    assert(new Set(sides).size === 1, `the status of every line sits at the same edge: ${sides}`);
    assert((await tools.first().textContent()).includes("아직 봇으로 못 돎"), "the shared tab says Devin is not a bot yet");
    const api = page.locator("#shared-api-list li");
    assert(await api.count() === 3 && (await page.locator("#shared-api-title").textContent()) === "IDE에 저장된 API 연결", "the shared tab lists the saved API connections");
    const [acme, local, client] = await api.allTextContents();
    assert(acme.includes("예제 API 연결") && acme.includes("api.example.com") && acme.includes("모델 2개") && acme.includes("키 저장됨"), `a key-signed connection shows its host, its models and that a key is kept: ${acme}`);
    assert(local.includes("로컬 서버") && local.includes("127.0.0.1:11434") && !local.includes("키 저장됨"), `a local server shows no key: ${local}`);
    assert(client.includes("봇이 쓸 수 없는 방식"), `a connection a bot cannot talk to says so: ${client}`);
    const everything = await page.locator("#shared-api-list").textContent();
    assert(!everything.includes("https://") && !everything.includes("/v1") && !everything.includes("sk-"), "the list shows a host and never a full address or a key");
    const provider = page.locator("#shared-settings-list li").filter({ hasText: "API 연결" });
    assert(await provider.count() === 1 && (await provider.textContent()).includes("전용 격리"), "the endpoint provider is an API connection with its isolation badge");
  });

  await toolsCase("a saved connection fills the address and the model and its key is copied without passing through the page", async () => {
    await openEndpointForm();
    assert((await page.locator('label[for="form-saved-api"]').textContent()) === "IDE에 저장된 API 연결에서 고르기", "the picker says what it picks from");
    const options = await picker.locator("option").evaluateAll((list) => list.map((option) => [option.value, option.textContent, option.disabled]));
    assert(JSON.stringify(options) === JSON.stringify([
      ["", "직접 입력", false],
      ["connection-acme", "예제 API 연결 · api.example.com", false],
      ["connection-local", "로컬 서버 · 127.0.0.1:11434", false],
      ["connection-client", "클라이언트가 필요한 게이트웨이 · 봇이 쓸 수 없는 방식", true],
    ]), `the picker lists manual entry first and a connection a bot cannot use as unpickable: ${JSON.stringify(options)}`);
    assert(await picker.inputValue() === "" && await note.isHidden(), "nothing is picked until the person picks");
    await picker.selectOption("connection-acme");
    assert(await page.inputValue("#form-endpoint-url") === "https://api.example.com/v1" && await page.inputValue("#form-endpoint-model") === "example-large", "picking fills the address and the model");
    assert(JSON.stringify(await page.locator("#endpoint-model-options option").evaluateAll((list) => list.map((option) => option.value))) === JSON.stringify(["example-large", "example-small"]), "the connection's models are offered under the model field");
    assert(await note.isVisible() && (await note.textContent()).includes("화면에는 나오지 않아요"), "the form says the saved key is copied and never shown");
    await fillIdentity("Example Bot");
    const draft = await save();
    assert(JSON.stringify(draft.custom_endpoint) === JSON.stringify({ base_url: "https://api.example.com/v1", model_id: "example-large" }) && draft.binding.provider === "zo_endpoint", `the bot is saved on the connection's address and model: ${JSON.stringify(draft)}`);
    assert(!JSON.stringify(draft).toLowerCase().includes("key"), "the saved draft carries no key");
    const calls = await keyCalls();
    assert(calls.length === 1 && calls[0].cmd === "bots_copy_saved_api_key" && calls[0].saved_api_id === "connection-acme" && calls[0].bot_id === draft.id && calls[0].hand === "person", `the key is copied by the person's own press: ${JSON.stringify(calls)}`);
    assert(JSON.stringify(calls[0].names) === JSON.stringify(["bot_id", "saved_api_id"]) && !JSON.stringify(calls).includes("sk-"), "the page names a connection and a bot and sends no key");
    assert(await page.evaluate((id) => window.__TEST_STATE__.endpointKeys.has(id), draft.id), "the bot keeps the key afterwards");
    assert((await page.locator("#shared-endpoint-card").textContent()).includes("저장됨"), "the bot's own endpoint card says a key is kept");
  });

  await toolsCase("typing it by hand still works, and a typed key wins over the saved one", async () => {
    await openEndpointForm();
    await page.fill("#form-endpoint-url", "http://127.0.0.1:8080/v1");
    await page.fill("#form-endpoint-model", "my-model");
    await page.fill("#form-endpoint-key", "sk-typed-by-hand");
    await fillIdentity("Hand Bot");
    const hand = await save();
    assert(hand.custom_endpoint.base_url === "http://127.0.0.1:8080/v1" && hand.custom_endpoint.model_id === "my-model", "an address typed by hand is saved as typed");
    let calls = await keyCalls();
    assert(calls.length === 1 && calls[0].cmd === "bots_set_endpoint_api_key" && calls[0].api_key === "sk-typed-by-hand", `a typed key is saved as before: ${JSON.stringify(calls)}`);

    await openEndpointForm();
    await picker.selectOption("connection-acme");
    assert(await note.isVisible(), "the note shows while no key is typed");
    await page.fill("#form-endpoint-key", "sk-typed-over-saved");
    assert(await note.isHidden(), "typing a key takes the note away");
    await fillIdentity("Both Bot");
    await save();
    calls = await keyCalls();
    assert(calls.length === 2 && calls[1].cmd === "bots_set_endpoint_api_key" && calls[1].api_key === "sk-typed-over-saved", `a typed key wins over the saved one: ${JSON.stringify(calls)}`);
  });

  await toolsCase("moving the address drops the picked connection, so its key goes only where it was saved", async () => {
    await openEndpointForm();
    await picker.selectOption("connection-acme");
    await page.fill("#form-endpoint-url", "https://api.example.com/v2");
    assert(await picker.inputValue() === "" && await note.isHidden(), "another address is no longer the connection");
    assert(await page.locator("#endpoint-model-options option").count() === 0, "the connection's models are no longer offered");
    assert(await page.inputValue("#form-endpoint-url") === "https://api.example.com/v2" && await page.inputValue("#form-endpoint-model") === "example-large", "the typed address and the filled model stay");
    await fillIdentity("Moved Bot");
    await save();
    assert((await keyCalls()).length === 0, "no key is copied to an address the connection does not have");
  });

  await toolsCase("a connection with no saved key fills the form and copies nothing", async () => {
    await openEndpointForm();
    await picker.selectOption("connection-local");
    assert(await page.inputValue("#form-endpoint-url") === "http://127.0.0.1:11434/v1" && await page.inputValue("#form-endpoint-model") === "qwen2.5-coder:14b", "a local connection fills the form");
    assert(await note.isHidden(), "no key is kept, so the form says nothing of one");
    await fillIdentity("Local Bot");
    await save();
    assert((await keyCalls()).length === 0, "nothing is copied for a connection without a key");
  });

  await toolsCase("a connection unprobed on bootstrap probes its key lazily only when picked", async () => {
    await page.evaluate(() => {
      window.__TEST_STATE__.lazySavedKeys = new Set(["connection-lazy"]);
      window.__TEST_STATE__.bootstrap.saved_api_connections.push({
        id: "connection-lazy",
        label: "지연 확인 연결",
        base_url: "https://lazy.example.com/v1",
        api_style: "openai_compatible",
        models: ["lazy-model"],
        has_api_key: false,
      });
    });
    await openEndpointForm();
    assert((await count("bots_saved_api_key_present")) === 0, "bootstrap and modal refresh do not probe saved connection keys upfront");
    const nonPersonProbe = await page.evaluate(async () => {
      try {
        await window.__BOTS_BRIDGE__.invoke("bots_saved_api_key_present", { saved_api_id: "connection-lazy" });
        return "allowed";
      } catch (err) {
        return err?.code ?? String(err);
      }
    });
    assert(nonPersonProbe === "human_hand_required", `bots_saved_api_key_present refuses non-person calls: ${nonPersonProbe}`);
    await picker.selectOption("connection-lazy");
    await note.waitFor();
    assert((await count("bots_saved_api_key_present")) === 2 && (await handOf("bots_saved_api_key_present")).join() === "person", "picking the connection probes that one connection lazily with the person's hand");
    await fillIdentity("Lazy Bot");
    const lazy = await save();
    const calls = await keyCalls();
    assert(calls.some((call) => call.cmd === "bots_copy_saved_api_key" && call.bot_id === lazy.id && call.saved_api_id === "connection-lazy"), "the lazily probed key is copied on save");
  });

  await toolsCase("a refused copy keeps the bot and says why", async () => {
    await openEndpointForm();
    await page.evaluate(() => { window.__TEST_STATE__.nextCopyError = "saved_key_other_address"; });
    await picker.selectOption("connection-acme");
    await fillIdentity("Refused Bot");
    await page.click("#btn-submit-bot");
    await page.locator("#modal-error").filter({ hasText: "저장된 키는 그 연결의 주소로만 보낼 수 있어요" }).waitFor();
    const said = await page.locator("#modal-error").textContent();
    assert(said.includes("봇은 저장했지만 키는 저장하지 못했어요"), `the bot is kept and the key is not: ${said}`);
    assert(await page.locator("#modal-title").textContent() === "봇 설정 수정", "the form stays, now editing the bot that was saved");
    assert(await page.evaluate(() => window.__TEST_STATE__.createdPayloads.length) === 1, "the bot was saved once");
  });

  await toolsCase("a provider with no road is refused in the person's words", async () => {
    await page.click("#btn-new-bot");
    await fillIdentity("Road Bot");
    await page.evaluate(() => { window.__TEST_STATE__.nextCreateError = "provider_not_runnable"; });
    await page.click("#btn-submit-bot");
    await page.locator("#modal-error").filter({ hasText: "이 도구는 아직 봇으로 돌릴 수 없어요." }).waitFor();
    assert(await page.evaluate(() => window.__TEST_STATE__.createdPayloads.length) === 0, "nothing is saved and nothing is run in its place");
  });

  await toolsCase("the tools, the picker and the refusals are worded in every language", async () => {
    await openEndpointForm();
    for (const language of ["en", "es", "ja", "zh"]) {
      await speak(language);
      const title = await said(language, "bots.externalTitle");
      assert(title && await page.locator("#form-external-title").textContent() === title && await page.locator("#shared-external-title").textContent() === title, `${language}: the tools are titled`);
      const rows = page.locator("#form-external-list li");
      const [devin, opencode] = await rows.allTextContents();
      const notYet = await said(language, "bots.externalNotYet");
      const interactive = await said(language, "bots.externalReasonInteractive");
      const acp = await said(language, "bots.externalReasonAcp");
      const notInstalled = await said(language, "bots.externalNotInstalled");
      assert(notYet && interactive && acp && notInstalled, `${language}: the catalog words the status and the reasons`);
      assert(devin.includes(notYet) && devin.includes(interactive), `${language}: Devin says why: ${devin}`);
      assert(opencode.includes(notYet) && opencode.includes(`${acp} · ${notInstalled}`), `${language}: OpenCode says it is not installed: ${opencode}`);
      assert(await page.locator('label[for="form-saved-api"]').textContent() === await said(language, "bots.savedApiLabel"), `${language}: the picker says what it picks from`);
      assert(await picker.locator("option").first().textContent() === await said(language, "bots.savedApiManual"), `${language}: manual entry`);
      assert((await picker.locator("option").last().textContent()) === await said(language, "bots.savedApiOtherFmt", { label: "클라이언트가 필요한 게이트웨이" }), `${language}: a connection a bot cannot use says so`);
      const [provider, isolated] = await Promise.all([said(language, "bots.endpointProvider"), said(language, "bots.endpointIsolated")]);
      assert(await page.locator('#form-provider option[value="zo_endpoint"]').textContent() === `${provider} (${isolated})`, `${language}: the endpoint is an API connection with its isolation badge`);
      assert(await page.locator("#shared-api-title").textContent() === await said(language, "bots.sharedApiTitle"), `${language}: the saved connections are titled`);
      assert((await page.locator("#shared-api-list li").first().textContent()).includes(await said(language, "bots.sharedApiModelCount", { count: 2 })), `${language}: the model count`);
      for (const key of ["bots.savedApiKeyNote", "bots.endpointSavedKeyOtherAddress", "bots.endpointSavedKeyMissing", "bots.endpointSavedConnectionMissing", "bots.errProviderNotRunnable"]) {
        assert(await said(language, key), `${language}: the catalog words ${key}`);
      }
    }
    await speak("ko");
    assert(await page.locator('#form-provider option[value="zo_endpoint"]').textContent() === "API 연결 (전용 격리)", "Korean is the language the window was written in");
  });
}

/* 1.1.202 auto-generation: a run setting the person chose is kept, words the person typed are asked about once, the
 * help is one short line, and the wait says how long it may take - in the five languages where it speaks. */
async function checkAutogenChoices(page, baseUrl) {
  const idea = page.locator("#form-autogen-idea");
  const button = page.locator("#btn-autogen-bot");
  const status = page.locator("#autogen-status");
  const ready = page.locator('#autogen-status[data-state="ready"]');
  const warning = page.locator('#autogen-status[data-state="warn"]');
  const count = (cmd) => page.evaluate((cmd) => window.__TEST_STATE__.counts[cmd] || 0, cmd);
  const started = () => page.waitForFunction(() => Boolean(window.__TEST_STATE__.finishAutogen));
  const finish = async () => {
    await started();
    await page.evaluate(() => {
      const done = window.__TEST_STATE__.finishAutogen;
      window.__TEST_STATE__.finishAutogen = null;
      done();
    });
  };
  const generate = async () => {
    await button.click();
    await finish();
    await ready.waitFor();
  };
  const speak = async (language) => {
    await page.evaluate((language) => {
      const state = window.__TEST_STATE__;
      state.settings.locale = language;
      state.settingsListener({ payload: { keys: ["locale"] } });
    }, language);
    await page.locator(`html[lang="${language}"]`).waitFor();
  };
  const said = async (language, key, words = {}) => {
    const text = await page.evaluate(([language, key]) => CATALOG[language]?.[key], [language, key]);
    assert(text, `${language} must word ${key}`);
    return Object.entries(words).reduce((line, [name, value]) => line.replaceAll(`{{${name}}}`, String(value)), text);
  };
  const autogenCase = (name, run) => stageB2Case(page, baseUrl, `autogen ${name}`, run);

  await autogenCase("an untouched form follows the draft, and a second draft asks nothing", async () => {
    await page.click("#btn-new-bot");
    assert(await page.inputValue("#form-provider") === "codex", "a new form starts on the first provider");
    await idea.fill("A study buddy for linear algebra");
    await button.click();
    await started();
    assert(await status.getAttribute("data-state") === "working" && (await status.textContent()) === "만드는 중… 최대 45초 걸릴 수 있습니다", "while the model runs, the status must say how long it may take");
    assert((await button.textContent()).trim() === "생성 중…", "the button must say it is working");
    await finish();
    await ready.waitFor();
    for (const [field, value] of Object.entries({ provider: "claude", model: "claude-opus-4", effort: "medium", "bot-name": "Change Reviewer", "bot-id": "bot-change-reviewer" })) {
      assert(await page.inputValue(`#form-${field}`) === value, `a form nobody changed must take the draft's ${field}`);
    }
    assert(!(await status.textContent()).includes("직접 고른"), "a draft that moved the run settings must not claim it kept them");
    await button.click();
    await started();
    assert(await count("bots_auto_generate_draft") === 2 && await status.getAttribute("data-state") === "working", "what stands in the fields is the draft's, so a second draft runs at once, with no warning");
    await finish();
    await ready.waitFor();
  });

  await autogenCase("a provider the person chose is kept while the identity and the soul are filled", async () => {
    await page.click("#btn-new-bot");
    await page.selectOption("#form-provider", "antigravity");
    await idea.fill("A calm friend for late-night questions");
    await generate();
    assert(await page.inputValue("#form-provider") === "antigravity", "the draft's own provider must not replace the one the person chose");
    assert(await page.inputValue("#form-bot-name") === "Change Reviewer" && await page.inputValue("#form-bot-id") === "bot-change-reviewer" && await page.inputValue("#form-bot-summary") === "Looks for regressions before merge.", "the name, the ID and the line are still filled");
    assert((await page.inputValue("#form-role-md")).startsWith("# Change Reviewer"), "the soul is still filled");
    assert(await page.inputValue("#form-shape") === "star" && await page.inputValue("#form-palette") === "violet", "an appearance nobody chose follows the draft");
    assert((await status.textContent()).includes("직접 고른 실행 설정은 그대로 두었습니다"), "the status must say the chosen run settings were kept");
    await page.click("#btn-submit-bot");
    await page.locator("#bot-modal").waitFor({ state: "hidden" });
    const saved = await page.evaluate(() => window.__TEST_STATE__.createdPayloads.at(-1));
    assert(saved.id === "bot-change-reviewer" && saved.binding.provider === "antigravity", `the saved bot runs where the person chose: ${JSON.stringify(saved.binding)}`);
  });

  await autogenCase("a model, an effort and an appearance the person chose are kept", async () => {
    await page.click("#btn-new-bot");
    await page.selectOption("#form-provider", "claude");
    await page.selectOption("#form-model", "claude-sonnet-4");
    await page.selectOption("#form-effort", "high");
    await page.selectOption("#form-shape", "pebble");
    await idea.fill("A mentor for first-time managers");
    await generate();
    assert(await page.inputValue("#form-provider") === "claude" && await page.inputValue("#form-model") === "claude-sonnet-4" && await page.inputValue("#form-effort") === "high", "the model and the effort the person chose stay, though the draft was written on another");
    assert(await page.inputValue("#form-shape") === "pebble" && await page.inputValue("#form-palette") === "violet", "a shape the person chose stays and the palette nobody chose follows the draft");
    assert(await page.inputValue("#form-bot-name") === "Change Reviewer", "the identity is still filled");
  });

  await autogenCase("words the person typed are asked about once, in one line", async () => {
    await page.click("#btn-new-bot");
    await page.fill("#form-bot-name", "Sofie");
    await idea.fill("A study buddy for linear algebra");
    await button.click();
    await warning.waitFor();
    assert(await count("bots_auto_generate_draft") === 0 && await page.inputValue("#form-bot-name") === "Sofie", "the first press must neither run the model nor touch the name");
    assert((await status.textContent()).split(/[.。]/).filter(Boolean).length <= 2, "the warning is one short line");
    await generate();
    assert(await page.inputValue("#form-bot-name") === "Change Reviewer", "the second press writes the draft");

    await page.fill("#form-role-md", "My own soul.");
    await button.click();
    await warning.waitFor();
    assert(await count("bots_auto_generate_draft") === 1 && await page.inputValue("#form-role-md") === "My own soul.", "a soul the person wrote is asked about too, and kept until the second press");
    await generate();
    assert((await page.inputValue("#form-role-md")).startsWith("# Change Reviewer"), "the second press replaces the soul");
    assert(await count("bots_auto_generate_draft") === 2, "two drafts ran for two confirmed presses");

    // A name typed and then emptied leaves nothing to lose, and the ID it suggested is the window's own, not the person's.
    await page.keyboard.press("Escape");
    await page.click("#btn-bot-discard-close");
    await page.click("#btn-new-bot");
    await page.fill("#form-bot-name", "x");
    await page.fill("#form-bot-name", "");
    await idea.fill("A quiet coach");
    await button.click();
    await started();
    assert(await status.getAttribute("data-state") === "working", "an emptied field is not asked about");
    await finish();
    await ready.waitFor();
  });

  await autogenCase("words typed while the draft is written are kept", async () => {
    await page.click("#btn-new-bot");
    await idea.fill("A study buddy for linear algebra");
    await button.click();
    await started();
    await page.fill("#form-bot-name", "Mine");
    await finish();
    await ready.waitFor();
    assert(await page.inputValue("#form-bot-name") === "Mine", "a name typed while the draft was written must stay");
    assert(await page.inputValue("#form-bot-id") === "bot-change-reviewer" && await page.inputValue("#form-bot-summary") === "Looks for regressions before merge." && (await page.inputValue("#form-role-md")).startsWith("# Change Reviewer"), "what was not typed in is the draft's");
    await button.click();
    await warning.waitFor();
    assert(await count("bots_auto_generate_draft") === 1, "the word typed in flight is asked about by the next press");
  });

  await autogenCase("editing after the warning or a failed generation re-arms the overwrite warning", async () => {
    await page.click("#btn-new-bot");
    await page.fill("#form-bot-name", "Sofie");
    await idea.fill("A study buddy");
    await button.click();
    await warning.waitFor();
    await page.fill("#form-bot-summary", "Quick and kind.");
    assert((await status.getAttribute("data-state")) !== "warn", "editing after the warning re-arms the overwrite check");
    await idea.press("Enter");
    await warning.waitFor();
    assert(await count("bots_auto_generate_draft") === 0, "pressing Enter after editing while warned warns again instead of overwriting");

    await page.evaluate(() => { window.__TEST_STATE__.autogenRefusal = "budget"; });
    await button.click();
    await page.locator('#autogen-status[data-state="error"]').waitFor();
    assert(await page.inputValue("#form-bot-name") === "Sofie", "a failed draft leaves the words alone");
    await page.evaluate(() => { window.__TEST_STATE__.autogenRefusal = null; });
    await button.click();
    await warning.waitFor();
    assert(await count("bots_auto_generate_draft") === 1, "a later click after a failed draft warns again instead of silently overwriting");
    await button.click();
    await started();
    assert(await status.getAttribute("data-state") === "working", "the confirmed second press runs the draft");
    await finish();
    await ready.waitFor();
  });

  await autogenCase("the help is one short line without a file name, in every language", async () => {
    await page.click("#btn-new-bot");
    const soul = { ko: "소울", en: "Soul", es: "alma", ja: "ソウル", zh: "灵魂" };
    for (const language of ["ko", "en", "es", "ja", "zh"]) {
      await speak(language);
      const hint = await page.locator("#autogen-hint").textContent();
      assert(hint.length > 20 && hint.length < 140, `${language}: the help must be one short line, not ${hint.length} characters: ${hint}`);
      assert(hint.toLowerCase().includes(soul[language].toLowerCase()) && !hint.includes("ROLE.md"), `${language}: the help keeps the word for the Soul and drops the file name: ${hint}`);
      const label = await page.locator('label[for="form-role-md"]').textContent();
      assert(label.trim().length > 2 && !label.includes("ROLE.md"), `${language}: the Soul field is not named after a file: ${label}`);
      // Korean is written where it is used; the four catalogs carry the other languages.
      for (const key of language === "ko" ? [] : ["bots.autogenHint", "bots.formRoleLabel"]) {
        assert(!(await said(language, key)).includes("ROLE.md"), `${language}: ${key} must not carry a file name`);
      }
    }
    await speak("ko");
  });

  await autogenCase("the wait, the warning and the timeout are worded in every language", async () => {
    await page.click("#btn-new-bot");
    await page.fill("#form-bot-name", "Sofie");
    await idea.fill("A study buddy");
    await button.click();
    await warning.waitFor();
    for (const language of ["en", "es", "ja", "zh", "ko"]) {
      await speak(language);
      const expected = language === "ko" ? "직접 고친 이름·소울 내용이 덮어쓰입니다. 다시 누르면 덮어씁니다." : await said(language, "bots.autogenOverwriteWarn");
      assert((await status.textContent()) === expected, `${language}: the warning must be said in the person's language`);
      const press = language === "ko" ? "덮어쓰고 생성" : await said(language, "bots.autogenOverwriteButton");
      assert((await button.textContent()).trim() === press, `${language}: the button must say what the next press does`);
    }
    await button.click();
    await started();
    for (const language of ["en", "es", "ja", "zh", "ko"]) {
      await speak(language);
      const expected = language === "ko" ? "만드는 중… 최대 45초 걸릴 수 있습니다" : await said(language, "bots.autogenWorkingStatus", { seconds: 45 });
      assert((await status.textContent()) === expected, `${language}: the wait must name its wall while the model runs`);
      assert((await status.textContent()).includes("45"), `${language}: the wait names 45 seconds`);
    }
    await finish();
    await ready.waitFor();

    await page.evaluate(() => { window.__TEST_STATE__.autogenRefusal = "timed_out"; });
    await button.click();
    await page.locator('#autogen-status[data-state="error"]').waitFor();
    for (const language of ["en", "es", "ja", "zh", "ko"]) {
      await speak(language);
      const expected = language === "ko" ? "모델이 45초 안에 답하지 않았습니다. 다시 시도하세요." : await said(language, "bots.autogenTimeout", { seconds: 45 });
      assert((await status.textContent()) === expected, `${language}: a draft that ran out of time must say so, with the wall`);
    }
    await page.evaluate(() => { window.__TEST_STATE__.autogenRefusal = null; });

    // The window's one plain-words door for a failed call knows the same word.
    await page.fill("#form-bot-summary", "Quiet and kind.");
    await page.evaluate(() => { window.__TEST_STATE__.nextCreateError = "timed_out"; });
    await page.click("#btn-submit-bot");
    await page.locator("#modal-error").waitFor();
    assert((await page.locator("#modal-error").textContent()) === "모델이 45초 안에 답하지 않았습니다. 다시 시도하세요.", "a timeout told through the plain-error door has the same one sentence");
  });
}

async function checkRolePresets(page, baseUrl) {
  const presets = [
    { key: "coding", name: "코딩봇", mustHave: ["최소 변경", "시험", "위험", "## 성격", "## 업무 기준", "## 답변 형식"] },
    { key: "handoff", name: "인계봇", mustHave: ["완료 근거", "남은 일", "담당자", "미정", "승인 없이", "## 성격", "## 업무 기준", "## 답변 형식"] },
    { key: "designer", name: "디자이너", mustHave: ["흐름", "접근성", "대안", "## 성격", "## 업무 기준", "## 답변 형식"] },
    { key: "researcher", name: "리서처", mustHave: ["출처", "반례", "불확실성", "## 성격", "## 업무 기준", "## 답변 형식"] },
    { key: "reviewer", name: "코드 리뷰어", mustHave: ["중요도", "재현", "코드 위치", "## 성격", "## 업무 기준", "## 답변 형식"] },
    { key: "assistant", name: "개인비서", mustHave: ["우선순위", "다음 행동", "동의", "## 성격", "## 업무 기준", "## 답변 형식"] },
  ];
  const presetBtn = (key) => page.locator(`#bot-role-presets button[type="button"][data-role-preset="${key}"]`);
  const ipcSnapshot = () => page.evaluate(() => {
    const c = window.__TEST_STATE__.counts || {};
    return {
      create: c.bots_create || 0,
      update: c.bots_update || 0,
      saveDocs: c.bots_save_docs || 0,
      autogen: c.bots_auto_generate_draft || 0,
      send: c.bots_send_message || 0,
    };
  });
  const runSnapshot = () => page.evaluate(() => ({
    shape: document.getElementById("form-shape").value,
    palette: document.getElementById("form-palette").value,
    yolo: document.getElementById("form-yolo").checked,
    provider: document.getElementById("form-provider").value,
    account: document.getElementById("form-account").value,
    model: document.getElementById("form-model").value,
    effort: document.getElementById("form-effort").value,
    workspace: document.getElementById("form-workspace-path").value,
  }));

  await stageB2Case(page, baseUrl, "role presets: 6 roles, re-selection, detail edit, dirty-close, save, and zero IPC on click", async () => {
    await page.click("#btn-first-bot");
    await page.locator("#bot-role-presets-field").waitFor({ state: "visible" });
    expect(await page.locator('#bot-role-presets button[type="button"][data-role-preset]').count() === 6,
      "role presets render 6 keyboard-accessible type=button choices");
    expect(await page.locator("#bot-options").evaluate((el) => el.open) === false,
      "first-bot creation starts with #bot-options collapsed");
    expect(await page.locator("#bot-role-preset-actions").isHidden(),
      "detail edit action stays hidden until a role is picked");

    const beforeIpc = await ipcSnapshot();
    const beforeRun = await runSnapshot();

    for (const [idx, role] of presets.entries()) {
      const btn = presetBtn(role.key);
      if (idx === 0) {
        await btn.focus();
        await page.keyboard.press("Enter");
      } else {
        await btn.click();
      }
      expect(await btn.getAttribute("aria-pressed") === "true", `role preset ${role.key} marks aria-pressed=true`);
      expect(await page.locator('#bot-role-presets button[aria-pressed="true"]').count() === 1,
        `only ${role.key} is pressed at once`);
      const name = await page.inputValue("#form-bot-name");
      const summary = await page.inputValue("#form-bot-summary");
      const roleMd = await page.inputValue("#form-role-md");
      const botId = await page.inputValue("#form-bot-id");
      expect(name === role.name && summary.trim().length > 0 && /^bot-/.test(botId),
        `role preset ${role.key} fills name/summary/id immediately: ${JSON.stringify({ name, botId, summary })}`);
      for (const token of role.mustHave) {
        expect(roleMd.includes(token), `role preset ${role.key} roleMd includes "${token}"`);
      }
      const expectedBytes = `${new TextEncoder().encode(roleMd.trim()).length.toLocaleString("ko")} / ${(16384).toLocaleString("ko")} B`;
      expect((await page.locator("#form-role-bytes").textContent()) === expectedBytes,
        `role preset ${role.key} updates #form-role-bytes`);
      expect(await page.locator("#btn-edit-role-draft").isVisible(),
        `role preset ${role.key} exposes detail role editor button`);
    }

    expect(JSON.stringify(await ipcSnapshot()) === JSON.stringify(beforeIpc),
      `clicking all 6 role presets invokes zero IPC/save/model calls: ${JSON.stringify(await ipcSnapshot())}`);
    expect(JSON.stringify(await runSnapshot()) === JSON.stringify(beforeRun),
      "clicking role presets leaves character, permissions, model, account, and workspace untouched");

    // Open #bot-options and focus #form-role-md from the role edit button, edit, verify dirty-close, and save.
    await page.click("#btn-edit-role-draft");
    expect(await page.locator("#bot-options").evaluate((el) => el.open) === true,
      "clicking detail role edit opens #bot-options");
    expect(await page.evaluate(() => document.activeElement?.id === "form-role-md"),
      "clicking detail role edit focuses #form-role-md");
    const editedRole = `${await page.inputValue("#form-role-md")}\n- 사용자 맞춤 세부 기준`;
    await page.fill("#form-role-md", editedRole);
    await page.keyboard.press("Escape");
    await page.locator("#bot-dirty-confirm").waitFor({ state: "visible" });
    await page.click("#btn-bot-keep-editing");
    expect(await page.locator("#bot-dirty-confirm").isHidden(), "keep editing keeps the role preset edits");
    await page.click("#btn-submit-bot");
    await page.locator("#bot-modal").waitFor({ state: "hidden" });
    const created = await page.evaluate(() => window.__TEST_STATE__.createdPayloads.at(-1));
    expect(created.name === "개인비서" && created.role_md === editedRole
      && created.appearance.shape === beforeRun.shape && created.appearance.palette === beforeRun.palette
      && created.binding.provider === beforeRun.provider && !created.binding.yolo,
      `saving a role preset persists edited role_md and untouched run settings: ${JSON.stringify(created)}`);

    // Reopening resets preset selection; editing an existing bot hides presets completely.
    await page.click("#btn-new-bot");
    expect(await page.locator("#bot-role-presets-field").isVisible(), "reopened new-bot modal shows role presets");
    expect(await page.locator('#bot-role-presets button[aria-pressed="true"]').count() === 0
      && await page.locator("#bot-role-preset-actions").isHidden()
      && (await page.inputValue("#form-bot-name")) === ""
      && (await page.inputValue("#form-bot-summary")) === ""
      && (await page.inputValue("#form-role-md")) === "",
      "reopening new-bot modal resets role preset selection and fields");
    await page.keyboard.press("Escape");
    await page.locator("#bot-modal").waitFor({ state: "hidden" });

    await openCard(page);
    await page.click("#btn-edit-bot");
    expect(await page.locator("#bot-role-presets-field").isHidden(),
      "editing an existing bot never shows role starter presets");
  }, "&empty");

  await stageB2Case(page, baseUrl, "role presets: preserve person input and AI draft, lock during autogen, and translate", async () => {
    // 1. Typed name/ID stay intact while empty summary/role fill; re-selection keeps edited fields only.
    await page.click("#btn-new-bot");
    await page.fill("#form-bot-name", "직접 지은 이름");
    await page.fill("#form-bot-id", "my-custom-id");
    await presetBtn("coding").click();
    expect(await page.inputValue("#form-bot-name") === "직접 지은 이름"
      && await page.inputValue("#form-bot-id") === "my-custom-id"
      && (await page.inputValue("#form-bot-summary")).includes("최소 변경")
      && (await page.inputValue("#form-role-md")).includes("# 코딩봇"),
      "preset preserves custom name and ID while filling blank summary and role");

    await presetBtn("reviewer").click();
    expect(await page.inputValue("#form-bot-name") === "직접 지은 이름"
      && await page.inputValue("#form-bot-id") === "my-custom-id"
      && (await page.inputValue("#form-bot-summary")).includes("중요도")
      && (await page.inputValue("#form-role-md")).includes("# 코드 리뷰어"),
      "re-selection replaces only previous starter values, never custom name/ID");

    await page.fill("#form-role-md", "직접 작성한 역할 규칙");
    await presetBtn("designer").click();
    expect(await page.inputValue("#form-bot-name") === "직접 지은 이름"
      && await page.inputValue("#form-bot-id") === "my-custom-id"
      && (await page.inputValue("#form-bot-summary")).includes("접근성")
      && await page.inputValue("#form-role-md") === "직접 작성한 역할 규칙",
      "re-selection keeps manually edited roleMd while updating untouched starter summary");

    // 2. When all 4 fields are manually filled, clicking a preset overwrites nothing.
    await page.fill("#form-bot-summary", "직접 적은 한 줄");
    await presetBtn("assistant").click();
    expect(await page.inputValue("#form-bot-name") === "직접 지은 이름"
      && await page.inputValue("#form-bot-id") === "my-custom-id"
      && await page.inputValue("#form-bot-summary") === "직접 적은 한 줄"
      && await page.inputValue("#form-role-md") === "직접 작성한 역할 규칙",
      "preset never overwrites manually written name, ID, summary, or roleMd");

    // 3. AI autogen locks preset controls in flight and its finished draft is never overwritten by presets.
    await page.keyboard.press("Escape");
    await page.click("#btn-bot-discard-close");
    await page.click("#btn-new-bot");
    await presetBtn("coding").click();
    await page.fill("#form-autogen-idea", "Review security regressions");
    await page.click("#btn-autogen-bot");
    await page.waitForFunction(() => Boolean(window.__TEST_STATE__.finishAutogen));
    expect(await presetBtn("coding").isDisabled() && await page.locator("#btn-edit-role-draft").isDisabled(),
      "preset controls are disabled while AI autogen is running");
    await page.evaluate(() => {
      const done = window.__TEST_STATE__.finishAutogen;
      window.__TEST_STATE__.finishAutogen = null;
      done();
    });
    await page.locator('#autogen-status[data-state="ready"]').waitFor();
    expect(await page.locator('#bot-role-presets button[aria-pressed="true"]').count() === 0
      && await page.locator("#bot-role-preset-actions").isHidden(),
      "AI draft clears role starter selection");
    const aiBefore = {
      name: await page.inputValue("#form-bot-name"),
      id: await page.inputValue("#form-bot-id"),
      summary: await page.inputValue("#form-bot-summary"),
      roleMd: await page.inputValue("#form-role-md"),
    };
    await presetBtn("handoff").click();
    expect(await page.inputValue("#form-bot-name") === aiBefore.name
      && await page.inputValue("#form-bot-id") === aiBefore.id
      && await page.inputValue("#form-bot-summary") === aiBefore.summary
      && await page.inputValue("#form-role-md") === aiBefore.roleMd,
      "clicking a role preset never overwrites an existing AI draft");

    // 4. Switching locale translates preset buttons and untouched preset draft across en/ja/zh/es.
    await page.keyboard.press("Escape");
    await page.click("#btn-bot-discard-close");
    await page.click("#btn-new-bot");
    await presetBtn("handoff").click();
    const expectedByLocale = {
      en: { name: "Handoff Bot", token: "TBD" },
      ja: { name: "引き継ぎボット", token: "未定" },
      zh: { name: "交接机器人", token: "待定" },
      es: { name: "Bot de relevo", token: "Por definir" },
    };
    for (const [locale, want] of Object.entries(expectedByLocale)) {
      await page.evaluate((code) => {
        window.__TEST_STATE__.settings.locale = code;
        window.__TEST_STATE__.settingsListener({ payload: { keys: ["locale"] } });
      }, locale);
      await page.locator(`html[lang="${locale}"]`).waitFor();
      expect((await presetBtn("handoff").textContent()).trim() === want.name
        && await page.inputValue("#form-bot-name") === want.name
        && (await page.inputValue("#form-role-md")).includes(want.token),
        `role preset translates to ${locale}: got name=${await page.inputValue("#form-bot-name")}`);
    }
  });
}

async function checkMobileQueue(page, baseUrl) {
  await stageB2Case(page, baseUrl, "the queue tray at 390 px", async () => {
    try {
      await page.setViewportSize({ width: 390, height: 844 });
      const tray = page.locator("#queue-tray");
      await tray.waitFor();
      await tray.scrollIntoViewIfNeeded();
      await tray.getByText("대기 줄 3", { exact: true }).waitFor();
      await tray.getByText("재시작으로 멈춤 — 자동 실행 안 함", { exact: true }).first().waitFor();
      const seen = await page.evaluate(() => {
        const inView = (el) => {
          const box = el.getBoundingClientRect();
          return box.top >= 0 && box.bottom <= window.innerHeight && box.left >= 0 && box.right <= window.innerWidth;
        };
        return {
          tray: inView(document.getElementById("queue-tray").querySelector(".bots-queue-head")),
          overflow: document.documentElement.scrollWidth - window.innerWidth,
          stage: document.querySelector(".bots-stage").scrollWidth - document.querySelector(".bots-stage").clientWidth,
        };
      });
      assert(seen.tray, `the tray's head must be on screen: ${JSON.stringify(seen)}`);
      assert(seen.overflow <= 0 && seen.stage <= 0, `the tray must not widen the page at 390 px: ${JSON.stringify(seen)}`);
      assert(await page.locator('html[lang="ko"][data-theme="dark"]').count() === 1, "the 390 px queue screenshot must be dark Korean");
      await pause(page, 100);
      await page.screenshot({ path: join(SCREENSHOT_DIR, "bots-stage-b-mobile-390-queue.png"), animations: "disabled" });
    } finally {
      await page.setViewportSize({ width: 1440, height: 900 });
    }
  });
}

/* The new-bot form and the shared tab as pictures, dark and light, in Korean, so one build's window can be set beside
 * another's: `BOTS_SHOTS_ONLY=<name> BOTS_SHOTS_VIEW=<view>` takes <name>-dark-ko.png and <name>-light-ko.png of
 *   providers         the endpoint provider filled from a saved connection (typed by hand where a build has none)
 *   inspector         the shared tab beside the bot list
 *   autogen           the form after a draft, with a provider the person picked before asking
 *   autogen-working   the form while the draft is being written
 *   autogen-asking    the form when a draft would write over a name the person typed
 * A build from before a view's parts draws the same fixtures without them. Names, addresses and the draft are samples
 * (the draft stands where a model's reply would). */
async function shootCreateBot(page, baseUrl, name, view) {
  await stageB2Case(page, baseUrl, "the new-bot form, in pictures", async () => {
    await page.setViewportSize({ width: 1440, height: 1120 });
    await page.evaluate(() => {
      window.__TEST_STATE__.autogenDraft = {
        id: "bot-seoa",
        name: "서아",
        summary: "주말마다 같이 선형대수를 공부해 주는 친구",
        shape: "star",
        palette: "violet",
        role_md: "# 서아\n\n친구처럼 편하게 말하는 공부 메이트예요. 모르는 걸 같이 풀어 가요.\n\n## 방에서 말하는 법\n- 인사나 잡담에는 한두 문장으로 가볍게 답해요.\n- 개념을 찾아보거나 문제를 풀 때는 차근차근 자세히 설명해요.\n\n## 이렇게 말한다\n- \"안녕! 오늘은 고유값부터 같이 볼까?\"\n- \"여기서 막혔구나. 행렬 곱부터 다시 짚어 보자.\"\n- \"그 풀이가 맞아. 왜 맞는지도 한 줄로 말해 볼래?\"\n",
      };
    });
    const idea = "주말마다 같이 선형대수를 공부해 주는 친구";
    if (view === "inspector") {
      await openCard(page);
      await page.click("#inspector-tab-shared");
    } else {
      await page.click("#btn-new-bot");
    }
    if (view === "providers") {
      await page.selectOption("#form-provider", "zo_endpoint");
      if (await page.locator("#form-external > summary").count()) await page.click("#form-external > summary");
      if (await page.locator("#form-saved-api").count()) {
        await page.selectOption("#form-saved-api", "connection-acme");
      } else {
        await page.fill("#form-endpoint-url", "https://api.example.com/v1");
        await page.fill("#form-endpoint-model", "example-large");
      }
      await page.fill("#form-bot-name", "예제 봇");
      await page.fill("#form-bot-summary", "내 API 연결로 답하는 봇");
    } else if (view.startsWith("autogen")) {
      await page.selectOption("#form-provider", "antigravity");
      await page.fill("#form-autogen-idea", idea);
      if (view === "autogen-asking") await page.fill("#form-bot-name", "내가 지은 이름");
      await page.click("#btn-autogen-bot");
      if (view === "autogen-asking") {
        await page.locator('#autogen-status[data-state="warn"]').waitFor();
      } else {
        await page.waitForFunction(() => Boolean(window.__TEST_STATE__.finishAutogen));
        if (view === "autogen") {
          await page.evaluate(() => window.__TEST_STATE__.finishAutogen());
          await page.locator('#autogen-status[data-state="ready"]').waitFor();
        }
      }
    }
    await page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))));
    for (const theme of ["dark", "light"]) {
      await page.evaluate((theme) => {
        window.__TEST_STATE__.settings.theme = theme;
        window.__TEST_STATE__.settingsListener({ payload: { keys: ["theme"] } });
      }, theme);
      await page.waitForFunction((theme) => document.documentElement.dataset.theme === theme && document.documentElement.lang === "ko", theme);
      await page.waitForTimeout(250);
      await page.screenshot({ path: join(SCREENSHOT_DIR, `${name}-${theme}-ko.png`), fullPage: false });
    }
    await page.setViewportSize({ width: 1440, height: 900 });
  }, "&stage-c2&ide-tools&no-mailbox");
}

async function checkCrudModals(page, baseUrl) {
  await stageB2Case(page, baseUrl, "first bot: only the name and job are needed", async () => {
    await page.press("#btn-first-bot", "Enter");
    const visible = await page.locator("#bot-form :is(input,select,textarea):visible").evaluateAll((nodes) => nodes.map((n) => n.id));
    expect(visible.join() === "form-bot-name,form-bot-summary", `first questions: ${visible}`);
    expect(await page.evaluate(() => document.activeElement?.id === "form-bot-name"), "start with the name");
    await page.keyboard.type("Reader");
    await page.keyboard.press("Tab");
    expect(await page.evaluate(() => document.activeElement?.id === "form-bot-summary"), "Tab reaches the job, not an internal ID");
    await page.fill("#form-bot-summary", "Summarize notes");
    await page.press("#form-bot-summary", "Enter");
    await page.locator("#bot-modal").waitFor({ state: "hidden" });
    const drafts = await page.evaluate(() => window.__TEST_STATE__.createdPayloads);
    expect(drafts.length === 1 && drafts[0].binding.account_id === null && !drafts[0].binding.yolo
      && drafts[0].role_md.includes("Summarize notes"), "a simple creation uses the regular role, account and permission defaults");
    expect(await page.evaluate(() => document.activeElement?.id === "composer-input" && !window.__TEST_STATE__.counts.bots_send_message),
      "creating a bot puts the person at the first question without sending it");
  }, "&empty");

  const scene = "&discussion&no-mailbox";
  const frames = () => page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  const wear = async (theme) => {
    await page.evaluate((theme) => {
      window.__TEST_STATE__.settings.theme = theme;
      window.__TEST_STATE__.settingsListener({ payload: { keys: ["theme"] } });
    }, theme);
    await page.waitForFunction((theme) => document.documentElement.dataset.theme === theme && document.documentElement.lang === "ko", theme);
    await pause(page, 200);
  };

  for (const create of [true, false]) {
    await stageB2Case(page, baseUrl, `a late room ${create ? "creation" : "edit"} only updates the list`, async () => {
      const command = create ? "bots_create_room" : "bots_update_channel_meta";
      await page.evaluate(() => {
        const s = window.__TEST_STATE__;
        s.roomGate = new Promise((done) => { s.finishRoom = done; });
      });
      await page.click(create ? "#btn-new-room" : "#btn-room-settings");
      await page.fill("#room-modal-name", "Prior room");
      const submit = page.locator("#btn-room-modal-save");
      await submit.click();
      await page.locator("#room-modal-form").evaluate((form) => form.requestSubmit());
      expect(await submit.isDisabled() && await page.evaluate((cmd) => window.__TEST_STATE__.counts[cmd] === 1, command),
        `${command}: a pending form submits once`);
      await page.keyboard.press("Escape");
      await page.click("#btn-room-discard-close");
      await page.click(create ? "#btn-room-settings" : "#btn-new-room");
      await page.fill("#room-modal-topic", "Next topic");
      await page.evaluate(() => window.__TEST_STATE__.finishRoom());
      await page.locator(".bots-channel-btn").filter({ hasText: "Prior room" }).waitFor();
      expect(await page.isVisible("#room-modal") && await page.inputValue("#room-modal-topic") === "Next topic"
        && await submit.isEnabled() && await page.isVisible('[data-channel-id="ch-main"][aria-current="true"]'),
      `${command}: a late success cannot close the next form or switch rooms`);
    }, "&discussion");
  }

  await stageB2Case(page, baseUrl, "the explicit selection limit does not trim an inherited roster", async () => {
    await page.click("#btn-room-settings");
    const members = page.locator("#room-modal-picks .is-picked");
    const label = await page.innerText("#room-modal-picks-label");
    expect(await members.count() === 3 && label.includes("3") && label.includes("2"), `current roster and selection limit: ${label}`);
    await page.fill("#room-modal-topic", "New topic");
    await page.click("#btn-room-modal-save");
    await page.locator("#room-modal").waitFor({ state: "hidden" });
    expect(await page.locator("#room-members > li").count() === 3, "keep every member on a topic-only change");
    await page.click("#btn-room-settings");
    const pick = page.locator("#room-modal-picks button").first();
    await pick.click();
    await pick.click();
    await page.click("#btn-room-modal-save");
    await page.locator("#room-modal-hint").waitFor();
    expect((await page.innerText("#room-modal-hint")).includes("2") && await members.count() === 3,
      "changing the order is a membership change; show the actual limit and keep the selection");
  }, "&discussion&small-roster");

  await stageB2Case(page, baseUrl, "crud modals: room create, duplicate jump, edit, delete preview, and channel_deleted delta", async () => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.locator("#btn-new-room").click();
    await page.locator("#room-modal").waitFor();
    expect(await page.locator("#btn-room-modal-delete").isHidden(), "create room modal hides delete button");
    expect(await page.evaluate(() => document.activeElement?.id) === "room-modal-name", "create room focuses name input");

    await page.locator("#room-modal-name").fill("디자인 리뷰방");
    await page.locator("#room-modal-topic").fill("UI 일관성 점검");
    const picks = page.locator("#room-modal-picks .bots-room-chip");
    await picks.nth(0).click();
    await picks.nth(2).click();
    await frames();
    expect(await page.locator("#room-modal-share-note").isVisible(), "cross-provider note shows when picked bots span providers");
    await page.locator("#btn-room-modal-save").click();
    await page.locator("#room-modal").waitFor({ state: "hidden" });

    const createdId = await page.evaluate(() => window.__TEST_STATE__.bootstrap.channels.at(-1));
    expect(Boolean(createdId) && (await page.locator("#room-topic").textContent()) === "UI 일관성 점검", "created room is selected with topic");

    // Duplicate room name shows inline notice + Open existing room without overwriting topic.
    await page.locator("#btn-new-room").click();
    await page.locator("#room-modal-name").fill("디자인   리뷰방");
    await page.locator("#room-modal-topic").fill("덮어쓰면 안됨");
    await page.locator("#btn-room-modal-save").click();
    await page.locator("#room-dup-banner").waitFor();
    expect((await page.locator("#room-dup-text").textContent()).includes("이미 있는 방입니다"), "duplicate room banner shows Korean warning");
    await page.locator("#btn-open-existing-room").click();
    await page.locator("#room-modal").waitFor({ state: "hidden" });
    expect((await page.locator("#room-topic").textContent()) === "UI 일관성 점검", "existing room topic stays intact");

    // ch-main has no delete button in Edit modal.
    await page.locator('.bots-row-edit[data-channel-edit="ch-main"]').click();
    await page.locator("#room-modal").waitFor();
    expect(await page.locator("#btn-room-modal-delete").isHidden(), "ch-main must not expose delete button");
    await page.keyboard.press("Escape");
    await page.locator("#room-modal").waitFor({ state: "hidden" });

    // Blocked room shows exact counts & disables confirm delete.
    await page.evaluate((id) => {
      window.__TEST_STATE__.previewOverrides = {
        [id]: {
          channel_id: id,
          display_name: "디자인 리뷰방",
          is_main: false,
          message_count: 5,
          active_turn_count: 1,
          pending_approval_count: 0,
          relay_active: false,
          queued_count: 2,
          routine_count: 1,
          can_delete: false,
        },
      };
    }, createdId);
    await page.locator(`.bots-row-edit[data-channel-edit="${createdId}"]`).click();
    await page.locator("#room-modal").waitFor();
    await page.locator("#btn-room-modal-delete").click();
    await page.locator("#room-delete-panel").waitFor();
    const blockedText = await page.locator("#room-delete-desc").textContent();
    expect(blockedText.includes("진행 중인 대화") && blockedText.includes("대기 메시지 2건") && blockedText.includes("연결된 루틴 1개"), `blocked delete preview shows counts: ${blockedText}`);
    expect(await page.locator("#btn-room-confirm-delete").isDisabled(), "confirm delete is disabled when blocked");
    await page.locator("#btn-room-cancel-delete").click();

    // Deletable room shows name + message count, captures dark/light Korean screenshots, and deletes cleanly.
    await page.evaluate((id) => {
      window.__TEST_STATE__.previewOverrides = null;
      window.__TEST_STATE__.roomMessageCounts = { [id]: 5 };
    }, createdId);
    await page.locator("#btn-room-modal-delete").click();
    await page.locator("#room-delete-panel").waitFor();
    const confirmText = await page.locator("#room-delete-desc").textContent();
    expect(confirmText.includes("디자인 리뷰방") && confirmText.includes("5건"), `deletable preview shows name and count: ${confirmText}`);
    expect(await page.locator("#btn-room-confirm-delete").isEnabled(), "confirm delete is enabled when deletable");

    for (const theme of ["dark", "light"]) {
      await wear(theme);
      await page.screenshot({ path: join(SCREENSHOT_DIR, `room-modal-${theme}-ko.png`), fullPage: false });
    }
    await wear("dark");

    await page.locator("#btn-room-confirm-delete").click();
    await page.locator("#room-modal").waitFor({ state: "hidden" });
    await page.waitForFunction((id) => !document.querySelector(`.bots-channel-btn[data-channel-id="${id}"]`), createdId);
    expect(await page.locator('.bots-channel-btn[data-channel-id="ch-main"]').getAttribute("aria-current") === "true", "deleting active room returns to ch-main");

    // External channel_deleted delta switches away from deleted room & clears unread.
    await page.locator("#btn-new-room").click();
    await page.locator("#room-modal-name").fill("임시방");
    await page.locator("#btn-room-modal-save").click();
    await page.locator("#room-modal").waitFor({ state: "hidden" });
    const tempId = await page.evaluate(() => window.__TEST_STATE__.bootstrap.channels.at(-1));
    await page.evaluate((id) => {
      window.__TEST_STATE__.deltaListener({ kind: "channel_deleted", bot_id: null, channel_id: id });
    }, tempId);
    await page.waitForFunction((id) => !document.querySelector(`.bots-channel-btn[data-channel-id="${id}"]`), tempId);
    expect(await page.locator('.bots-channel-btn[data-channel-id="ch-main"]').getAttribute("aria-current") === "true", "external channel_deleted switches active room to ch-main");
  }, scene);

  await stageB2Case(page, baseUrl, "crud modals: bot 3-section modal, sticky header/footer, edit ROLE.md, dirty guard, focus trap/return, and dark/light shots", async () => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await openCard(page, "bot-research");
    await page.click("#btn-edit-bot");
    await page.locator("#bot-modal").waitFor();

    // 3 sections + Edit ROLE.md visible & populated.
    for (const id of ["#bot-section-basic", "#bot-section-connection", "#bot-section-soul"]) {
      expect(await page.locator(id).isVisible(), `bot modal section ${id} is visible`);
    }
    await page.waitForFunction(() => document.getElementById("form-role-md").value.includes("Research Bot"));
    for (const theme of ["dark", "light"]) {
      await wear(theme);
      await page.screenshot({ path: join(SCREENSHOT_DIR, `bot-modal-${theme}-ko.png`), fullPage: false });
    }
    await wear("dark");

    // Sticky header & footer while .bots-modal-body scrolls in short viewport.
    await page.setViewportSize({ width: 1440, height: 560 });
    await frames();
    const sticky = await page.evaluate(() => {
      const head = document.querySelector("#bot-modal .bots-modal-head");
      const body = document.querySelector("#bot-modal .bots-modal-body");
      const foot = document.querySelector("#bot-modal .bots-modal-foot");
      const beforeHead = head.getBoundingClientRect().top;
      const beforeFoot = foot.getBoundingClientRect().bottom;
      body.scrollTop = 260;
      return {
        scrollTop: body.scrollTop,
        headDelta: Math.abs(head.getBoundingClientRect().top - beforeHead),
        footDelta: Math.abs(foot.getBoundingClientRect().bottom - beforeFoot),
      };
    });
    expect(sticky.scrollTop > 0 && sticky.headDelta <= 1 && sticky.footDelta <= 1, `sticky modal header/footer failed: ${JSON.stringify(sticky)}`);
    await page.setViewportSize({ width: 1440, height: 900 });

    // Edit ROLE.md inside modal and verify inspector syncs.
    await page.locator("#form-role-md").fill("# Research Bot\nUpdated soul in modal.");
    await page.locator("#btn-submit-bot").click();
    await page.locator("#bot-modal").waitFor({ state: "hidden" });
    expect((await page.locator("#doc-role-md").inputValue()).includes("Updated soul in modal."), "editing ROLE.md in modal updates inspector");

    // Edit ROLE.md in inspector, save via bots_save_docs, reopen modal, and verify two-way sync.
    await page.locator("#doc-role-md").fill("# Research Bot\nUpdated soul in inspector.");
    await page.locator("#btn-save-docs").click();
    await page.waitForFunction(() => Boolean(document.getElementById("inspector-feedback")?.textContent?.trim()));

    // Dirty-form guard: edit summary -> Escape shows inline strip -> Keep editing -> Escape -> Discard closes & returns focus!
    const editBtn = page.locator("#btn-edit-bot");
    await editBtn.focus();
    await editBtn.click();
    await page.locator("#bot-modal").waitFor();
    await page.waitForFunction(() => document.getElementById("form-role-md").value.includes("Updated soul in inspector."));
    expect(await page.locator("#form-role-md").inputValue() === "# Research Bot\nUpdated soul in inspector.", "editing ROLE.md in inspector updates reopened modal");
    await page.locator("#form-bot-summary").fill("Dirty change");
    await page.keyboard.press("Escape");
    await page.locator("#bot-dirty-confirm").waitFor();
    expect(await page.locator("#bot-modal").isVisible(), "dirty guard keeps modal open on Escape");
    await page.locator("#btn-bot-keep-editing").click();
    expect(await page.locator("#bot-dirty-confirm").isHidden(), "keep editing hides confirm strip");

    // Focus trap inside modal: Tab from last wraps to first; Shift+Tab from first wraps to last.
    await page.locator("#btn-submit-bot").focus();
    await page.keyboard.press("Tab");
    const wrappedFirst = await page.evaluate(() => Boolean(document.activeElement?.closest("#bot-form")) && document.activeElement.id === "btn-close-modal");
    expect(wrappedFirst, "Tab from last modal control wraps to first");
    await page.keyboard.press("Shift+Tab");
    const wrappedLast = await page.evaluate(() => document.activeElement?.id === "btn-submit-bot");
    expect(wrappedLast, "Shift+Tab from first modal control wraps to last");

    await page.keyboard.press("Escape");
    await page.locator("#bot-dirty-confirm").waitFor();
    await page.locator("#btn-bot-discard-close").click();
    await page.locator("#bot-modal").waitFor({ state: "hidden" });
    expect(await page.evaluate(() => document.activeElement?.id) === "btn-edit-bot", "discarding modal restores focus to opener");

    // Clean modal closes immediately on Escape & restores focus.
    const newBtn = page.locator("#btn-new-bot");
    await newBtn.focus();
    await newBtn.click();
    await page.locator("#bot-modal").waitFor();
    await page.keyboard.press("Escape");
    await page.locator("#bot-modal").waitFor({ state: "hidden" });
    expect(await page.evaluate(() => document.activeElement?.id) === "btn-new-bot", "clean Escape closes immediately and restores focus");
  }, scene);

  await stageB2Case(page, baseUrl, "crud modals: review guards (docs load/fail/memory_md=null/inspector, late channel delta, preview race, same-provider note, Esc delete strip)", async () => {
    await page.setViewportSize({ width: 1440, height: 900 });

    // #1 Part A: delayed bots_read_docs disables #form-role-md & Save, preserves summary edit made while loading, and sends memory_md: null.
    await page.evaluate(() => {
      window.__TEST_STATE__.docs["bot-reviewer"].memory_md = "## Confirmed Facts\n- Keep this memory byte-for-byte.";
      window.__TEST_STATE__.readDocsGate = {
        "bot-reviewer": new Promise((resolve) => { window.__TEST_STATE__.resolveReviewerDocs = resolve; }),
      };
    });
    await openCard(page, "bot-reviewer");
    await page.click("#btn-edit-bot");
    await page.locator("#bot-modal").waitFor();
    expect(await page.locator("#form-role-md").isDisabled(), "#1 loading: #form-role-md must be disabled while bots_read_docs is pending");
    expect(await page.locator("#btn-submit-bot").isDisabled(), "#1 loading: Save must be disabled while bots_read_docs is pending");
    await page.locator("#form-bot-summary").fill("Edited while docs loading");
    await page.evaluate(() => window.__TEST_STATE__.resolveReviewerDocs());
    await page.waitForFunction(() => !document.getElementById("form-role-md").disabled && document.getElementById("form-role-md").value.includes("Check security"));
    expect(await page.locator("#btn-submit-bot").isEnabled(), "#1 loaded: Save becomes enabled");

    // Bonus dirty-snapshot check: summary edit made before docs resolved still triggers dirty guard.
    await page.keyboard.press("Escape");
    await page.locator("#bot-dirty-confirm").waitFor();
    expect(await page.locator("#bot-modal").isVisible(), "#1 bonus: dirty guard triggers after async docs load");
    await page.locator("#btn-bot-keep-editing").click();

    await page.locator("#form-role-md").fill("# Reviewer Bot\nSafely updated soul.");
    await page.locator("#btn-submit-bot").click();
    await page.locator("#bot-modal").waitFor({ state: "hidden" });
    const reviewerSaved = await page.evaluate(() => ({
      call: window.__TEST_STATE__.saveDocsCalls?.at(-1) ?? null,
      memory: window.__TEST_STATE__.docs["bot-reviewer"].memory_md,
    }));
    expect(reviewerSaved.call && reviewerSaved.call.memory_md === null, `#1: modal soul save must send memory_md: null, got ${JSON.stringify(reviewerSaved.call)}`);
    expect(reviewerSaved.memory === "## Confirmed Facts\n- Keep this memory byte-for-byte.", "#1: MEMORY.md must stay 100% untouched");

    // #1 Part B: failing bots_read_docs keeps #form-role-md disabled, shows inline status, and skips bots_save_docs on save.
    await page.evaluate(() => {
      window.__TEST_STATE__.readDocsGate = null;
      window.__TEST_STATE__.readDocsError = { "bot-reviewer": "disk read error" };
    });
    const saveCallsBeforeError = await page.evaluate(() => window.__TEST_STATE__.saveDocsCalls?.length ?? 0);
    await openCard(page, "bot-reviewer");
    await page.click("#btn-edit-bot");
    await page.locator("#bot-modal").waitFor();
    await page.locator("#form-role-status").waitFor();
    expect(await page.locator("#form-role-md").isDisabled(), "#1 error: #form-role-md stays disabled when bots_read_docs fails");
    expect((await page.locator("#form-role-status").textContent()).trim().length > 0, "#1 error: inline status shows error message");
    await page.locator("#btn-submit-bot").click();
    await page.locator("#bot-modal").waitFor({ state: "hidden" });
    const afterErrorSave = await page.evaluate(() => ({
      calls: window.__TEST_STATE__.saveDocsCalls?.length ?? 0,
      role: window.__TEST_STATE__.docs["bot-reviewer"].role_md,
      memory: window.__TEST_STATE__.docs["bot-reviewer"].memory_md,
    }));
    expect(afterErrorSave.calls === saveCallsBeforeError, "#1 error: failed read must not invoke bots_save_docs");
    expect(afterErrorSave.role === "# Reviewer Bot\nSafely updated soul.", "#1 error: ROLE.md stays intact");
    expect(afterErrorSave.memory === "## Confirmed Facts\n- Keep this memory byte-for-byte.", "#1 error: MEMORY.md stays intact");

    // #1 Part C: preserve unsaved inspector #doc-role-md and #doc-memory-md across modal save.
    await page.evaluate(() => { window.__TEST_STATE__.readDocsError = null; });
    await openCard(page, "bot-research");
    await page.waitForFunction(() => document.getElementById("doc-role-md").value.includes("Research Bot"));
    await page.locator("#doc-role-md").fill("# Unsaved inspector role");
    await page.click("#memory-source > summary");
    await page.locator("#doc-memory-md").fill("## Unsaved inspector memory");
    await page.locator("#btn-edit-bot").click();
    await page.locator("#bot-modal").waitFor();
    await page.waitForFunction(() => !document.getElementById("form-role-md").disabled && document.getElementById("form-role-md").value.includes("Research Bot"));
    await page.locator("#form-role-md").fill("# Research Bot\nUpdated in modal while inspector dirty.");
    await page.locator("#btn-submit-bot").click();
    await page.locator("#bot-modal").waitFor({ state: "hidden" });
    await frames();
    expect((await page.locator("#doc-role-md").inputValue()) === "# Unsaved inspector role", "#1 inspector: unsaved #doc-role-md must not be overwritten");
    expect((await page.locator("#doc-memory-md").inputValue()) === "## Unsaved inspector memory", "#1 inspector: unsaved #doc-memory-md must not be overwritten");

    // #2: late deltas referencing a deleted channel must never resurrect it in #channels-list.
    await page.locator("#btn-new-room").click();
    await page.locator("#room-modal-name").fill("지울방");
    await page.locator("#btn-room-modal-save").click();
    await page.locator("#room-modal").waitFor({ state: "hidden" });
    const deletedRoomId = await page.evaluate(() => window.__TEST_STATE__.bootstrap.channels.at(-1));
    await page.evaluate((id) => {
      window.__TEST_STATE__.deltaListener({ kind: "channel_deleted", bot_id: null, channel_id: id });
    }, deletedRoomId);
    await page.waitForFunction((id) => !document.querySelector(`.bots-channel-btn[data-channel-id="${id}"]`), deletedRoomId);
    await page.evaluate((id) => {
      window.__TEST_STATE__.deltaListener({ kind: "bot_mood", bot_id: "bot-research", channel_id: id, mood: "idle" });
      window.__TEST_STATE__.deltaListener({
        kind: "turn_completed",
        bot_id: "bot-research",
        channel_id: id,
        mood: "responded",
        message: { seq: 99991, channel_id: id, sender_id: "bot-research", kind: "bot", text: "late", created_at_ms: Date.now() },
      });
      window.__TEST_STATE__.deltaListener({ kind: "routine_completed", bot_id: "bot-research", channel_id: id, mood: "idle" });
    }, deletedRoomId);
    await frames();
    expect(await page.locator(`.bots-channel-btn[data-channel-id="${deletedRoomId}"]`).count() === 0, "#2: late deltas must not resurrect deleted channel");

    // #4: stale delete preview response from Room A must not show delete strip in Room B modal.
    await page.locator("#btn-new-room").click();
    await page.locator("#room-modal-name").fill("경쟁방 A");
    await page.locator("#btn-room-modal-save").click();
    await page.locator("#room-modal").waitFor({ state: "hidden" });
    const roomAId = await page.evaluate(() => window.__TEST_STATE__.bootstrap.channels.at(-1));
    await page.locator("#btn-new-room").click();
    await page.locator("#room-modal-name").fill("경쟁방 B");
    await page.locator("#btn-room-modal-save").click();
    await page.locator("#room-modal").waitFor({ state: "hidden" });
    const roomBId = await page.evaluate(() => window.__TEST_STATE__.bootstrap.channels.at(-1));

    await page.evaluate((id) => {
      window.__TEST_STATE__.previewGate = {
        [id]: new Promise((resolve) => { window.__TEST_STATE__.resolveRoomAPreview = resolve; }),
      };
    }, roomAId);
    await page.locator(`.bots-row-edit[data-channel-edit="${roomAId}"]`).click();
    await page.locator("#room-modal").waitFor();
    await page.locator("#btn-room-modal-delete").click();
    await page.locator("#btn-room-modal-close").click();
    await page.locator("#room-modal").waitFor({ state: "hidden" });
    await page.locator(`.bots-row-edit[data-channel-edit="${roomBId}"]`).click();
    await page.locator("#room-modal").waitFor();
    await page.evaluate(() => window.__TEST_STATE__.resolveRoomAPreview());
    await frames();
    expect(await page.locator("#room-delete-panel").isHidden(), "#4: stale Room A preview must not open delete strip in Room B modal");

    // #5: picking two bots with the SAME provider (codex: bot-reviewer + studio) still shows #room-modal-share-note.
    const picks = page.locator("#room-modal-picks .bots-room-chip");
    await picks.nth(1).click();
    await picks.nth(2).click();
    await frames();
    expect(await page.locator("#room-modal-share-note").isVisible(), "#5: share note must be visible for 2+ bots even with same provider");

    // #6 Room modal: Esc closes ONLY delete strip (never dirty strip or modal) and footer is disabled/dimmed while open.
    await page.locator("#room-modal-topic").fill("Unsaved topic");
    await page.locator("#btn-room-modal-delete").click();
    await page.locator("#room-delete-panel").waitFor();
    expect(await page.locator("#room-modal-form .bots-modal-foot.is-confirming-delete").count() === 1, "#6 room: footer has is-confirming-delete class");
    expect(await page.locator("#btn-room-modal-cancel").isDisabled() && await page.locator("#btn-room-modal-save").isDisabled(), "#6 room: footer buttons are disabled while confirming delete");
    await page.keyboard.press("Escape");
    await page.locator("#room-delete-panel").waitFor({ state: "hidden" });
    expect(await page.locator("#room-modal").isVisible(), "#6 room: Escape closes only delete strip, keeping modal open");
    expect(await page.locator("#room-dirty-confirm").isHidden(), "#6 room: Escape on delete strip must not open dirty-close strip");
    expect(await page.evaluate(() => document.activeElement?.id) === "btn-room-modal-delete", "#6 room: Escape returns focus to delete button");
    expect(await page.locator("#btn-room-modal-cancel").isEnabled() && await page.locator("#btn-room-modal-save").isEnabled(), "#6 room: footer buttons re-enabled after strip closes");
    await page.locator("#btn-room-modal-close").click();
    await page.locator("#room-dirty-confirm").waitFor();
    await page.locator("#btn-room-discard-close").click();
    await page.locator("#room-modal").waitFor({ state: "hidden" });

    // #6 Bot modal: Esc closes ONLY delete strip (never dirty strip or modal) and footer is disabled/dimmed while open.
    await page.locator("#btn-edit-bot").click();
    await page.locator("#bot-modal").waitFor();
    await page.waitForFunction(() => !document.getElementById("form-role-md").disabled);
    await page.locator("#form-bot-summary").fill("Unsaved summary");
    await page.locator("#btn-modal-delete-bot").click();
    await page.locator("#bot-delete-panel").waitFor();
    expect(await page.locator("#bot-form .bots-modal-foot.is-confirming-delete").count() === 1, "#6 bot: footer has is-confirming-delete class");
    expect(await page.locator("#btn-cancel-modal").isDisabled() && await page.locator("#btn-submit-bot").isDisabled(), "#6 bot: footer buttons are disabled while confirming delete");
    await page.keyboard.press("Escape");
    await page.locator("#bot-delete-panel").waitFor({ state: "hidden" });
    expect(await page.locator("#bot-modal").isVisible(), "#6 bot: Escape closes only delete strip, keeping modal open");
    expect(await page.locator("#bot-dirty-confirm").isHidden(), "#6 bot: Escape on delete strip must not open dirty-close strip");
    expect(await page.evaluate(() => document.activeElement?.id) === "btn-modal-delete-bot", "#6 bot: Escape returns focus to delete button");
    expect(await page.locator("#btn-cancel-modal").isEnabled() && await page.locator("#btn-submit-bot").isEnabled(), "#6 bot: footer buttons re-enabled after strip closes");
    await page.locator("#btn-close-modal").click();
    await page.locator("#bot-dirty-confirm").waitFor();
    await page.locator("#btn-bot-discard-close").click();
    await page.locator("#bot-modal").waitFor({ state: "hidden" });
  }, scene);
}

async function openClearRoom(page) {
  await page.click("#btn-room-settings");
  await page.click("#btn-clear-room");
  await page.locator("#room-clear-panel").waitFor();
}

async function checkBotsEfficiencySlice2(page, baseUrl) {
  const frames = (count = 2) => page.evaluate((count) => new Promise((resolve) => {
    const next = (left) => (left === 0 ? resolve() : requestAnimationFrame(() => next(left - 1)));
    next(count);
  }), count);

  await stageB2Case(page, baseUrl, "slice 2: direct sidebar room delete, queue_unavailable block, clear room, and routine metadata", async () => {
    await page.setViewportSize({ width: 1440, height: 900 });
    expect(await page.locator('.bots-row-delete[data-channel-delete="ch-main"]').count() === 0, "main room must not have a direct delete icon");
    const designDelete = page.locator('.bots-row-delete[data-channel-delete="ch-design"]');
    await designDelete.waitFor();
    expect((await designDelete.getAttribute("aria-label"))?.includes("#ch-design") || (await designDelete.getAttribute("aria-label"))?.includes("ch-design"),
      `direct delete button must carry accessible room label, got ${await designDelete.getAttribute("aria-label")}`);

    // Routine metadata shows bot name and #roomName
    await page.click("#btn-new-routine");
    await page.fill("#routine-prompt", "Daily summary check");
    await page.press("#routine-prompt", "Enter");
    const meta = page.locator("#routines-list .bots-routine-meta").first();
    await meta.waitFor();
    expect((await meta.textContent()).trim() === "기획봇 · #ch-main", `routine meta must show bot and room: ${await meta.textContent()}`);

    // queue_unavailable preview blocks deletion cleanly
    await page.locator("#btn-new-room").click();
    await page.locator("#room-modal-name").fill("차단될방");
    await page.locator("#btn-room-modal-save").click();
    await page.locator("#room-modal").waitFor({ state: "hidden" });
    const blockedId = await page.evaluate(() => window.__TEST_STATE__.bootstrap.channels.at(-1));
    await page.evaluate((id) => {
      window.__TEST_STATE__.previewOverrides = {
        [id]: {
          channel_id: id,
          display_name: "차단될방",
          is_main: false,
          message_count: 2,
          active_turn_count: 0,
          pending_approval_count: 0,
          relay_active: false,
          queued_count: 0,
          routine_count: 0,
          queue_unavailable: true,
          can_delete: false,
        },
      };
    }, blockedId);
    await page.locator(`.bots-row-delete[data-channel-delete="${blockedId}"]`).click();
    await page.locator("#room-delete-panel").waitFor();
    expect(await page.locator("#btn-room-confirm-delete").isDisabled(), "queue_unavailable must disable confirm delete");
    expect((await page.locator("#room-delete-desc").textContent()).includes("대기 줄 상태"), `queue_unavailable must explain reason: ${await page.locator("#room-delete-desc").textContent()}`);
    await page.locator("#btn-room-cancel-delete").click();
    await page.locator("#btn-room-modal-close").click();
    await page.locator("#room-modal").waitFor({ state: "hidden" });

    // Direct sidebar delete on a clean room opens #room-delete-panel directly and deletes on confirm
    await page.evaluate(() => { window.__TEST_STATE__.previewOverrides = {}; });
    await page.locator(`.bots-row-delete[data-channel-delete="${blockedId}"]`).click();
    await page.locator("#room-delete-panel").waitFor();
    expect(await page.locator("#btn-room-confirm-delete").isEnabled(), "clean room delete preview enables confirm button");
    await page.locator("#btn-room-confirm-delete").click();
    await page.locator("#room-modal").waitFor({ state: "hidden" });
    await page.waitForFunction((id) => !document.querySelector(`.bots-channel-btn[data-channel-id="${id}"]`), blockedId);
    expect((await page.evaluate(() => window.__TEST_STATE__.deleteChannelCalls?.at(-1)))?.hand === "person", "direct delete must send person hand");

    // Clearing the conversation is available once, inside the room's settings.
    await page.locator('.bots-channel-btn[data-channel-id="ch-main"]').click();
    await page.fill("#composer-input", "비우기 전 메시지");
    await page.click("#btn-send");
    await page.locator("#transcript-items .bots-msg").first().waitFor();
    expect(await page.locator('[data-i18n="bots.clearRoom"]').count() === 1 && await page.locator("#btn-clear-room").isHidden(),
      "the room header has no second clear command");
    await openClearRoom(page);
    await page.click("#btn-cancel-clear-room");
    await page.locator("#room-clear-panel").waitFor({ state: "hidden" });
    expect(await page.evaluate(() => document.activeElement?.id) === "btn-room-settings", "canceling clear returns to room settings");
    await openClearRoom(page);
    await page.click("#btn-confirm-clear-room");
    await page.locator("#room-clear-panel").waitFor({ state: "hidden" });
    await page.waitForFunction(() => window.__BOTS_DEBUG__.getMessageCount() === 0);
    expect(await page.locator("#transcript-empty").isVisible(), "clearing #ch-main must show empty transcript state");
    expect(await page.locator('.bots-channel-btn[data-channel-id="ch-main"]').isVisible(), "clearing #ch-main must preserve the room");
    expect((await page.evaluate(() => window.__TEST_STATE__.clearChannelCalls?.at(-1)))?.hand === "person", "bots_clear_channel must carry person hand");

    // Clear a custom room, then receive a background channel_cleared delta.
    await page.locator('.bots-channel-btn[data-channel-id="ch-design"]').click();
    await page.locator("#transcript-items .bots-msg").first().waitFor();
    await openClearRoom(page);
    await page.locator("#room-modal").waitFor({ state: "hidden" });
    await page.click("#btn-confirm-clear-room");
    await page.waitForFunction(() => window.__BOTS_DEBUG__.getMessageCount() === 0);
    expect(await page.locator('.bots-channel-btn[data-channel-id="ch-design"]').isVisible(), "clearing custom room preserves room");
    // Unread badge on ch-main clears when channel_cleared delta arrives in background
    await page.evaluate(() => {
      window.__TEST_STATE__.deltaListener({
        kind: "turn_completed",
        bot_id: "bot-research",
        channel_id: "ch-main",
        mood: "responded",
        message: { seq: 91001, channel_id: "ch-main", sender_id: "bot-research", kind: "bot", text: "unread", created_at_ms: Date.now() },
      });
    });
    await page.locator('.bots-channel-btn[data-channel-id="ch-main"] .bots-unread').waitFor();
    await page.evaluate(() => {
      window.__TEST_STATE__.deltaListener({ kind: "channel_cleared", bot_id: null, channel_id: "ch-main" });
    });
    await page.locator('.bots-channel-btn[data-channel-id="ch-main"] .bots-unread').waitFor({ state: "detached" });

    // Clearing a busy room shows clear-specific notice instead of room-delete wording
    await page.evaluate(() => { window.__TEST_STATE__.clearChannelError = "channel_busy"; });
    await openClearRoom(page);
    await page.click("#btn-confirm-clear-room");
    await page.locator("#last-compile-info").filter({ hasText: "대화를 비울 수 있습니다" }).waitFor();
    const busyMsg = (await page.locator("#last-compile-info").textContent()).trim();
    expect(busyMsg.includes("대화를 비울 수 있습니다") && !busyMsg.includes("방을 삭제할 수 있습니다"), `clear-room channel_busy must use clear-specific wording: ${busyMsg}`);
  });

  await stageB2Case(page, baseUrl, "slice 2: optimistic human render, #btn-discuss + Ctrl+Shift+Enter, and 5 locales", async () => {
    await page.locator('#transcript-items .bots-msg[data-seq="5"]').waitFor();
    const beforeCount = await page.evaluate(() => window.__BOTS_DEBUG__.getMessageCount());
    await page.evaluate(() => { window.__TEST_STATE__.holdSendForBot = "bot-research"; });
    await page.fill("#composer-input", "즉시 보이는 사람 메시지");
    await page.press("#composer-input", "Enter");
    // Immediately rendered in transcript BEFORE IPC resolves!
    await page.locator("#transcript-items .bots-msg-me", { hasText: "즉시 보이는 사람 메시지" }).waitFor();
    expect(await page.evaluate(() => window.__BOTS_DEBUG__.getMessageCount()) === beforeCount + 1, "human message must render optimistically before IPC resolves");
    expect(await page.evaluate(() => window.__TEST_STATE__.lastSendArgs?.discuss) === false, "Enter send must send discuss: false");
    await page.evaluate(() => window.__TEST_STATE__.pendingSend.resolve());
    await page.waitForFunction(() => !document.getElementById("btn-send").disabled);
    await frames();
    expect(await page.locator("#transcript-items .bots-msg-me", { hasText: "즉시 보이는 사람 메시지" }).count() === 1, "optimistic human message must be replaced in place without duplicate");
    expect(await page.evaluate(() => window.__BOTS_DEBUG__.getMessageCount()) === beforeCount + 2, "final count after IPC must be +2");
    const domOrder = await page.evaluate(() => {
      const nodes = [...document.querySelectorAll("#transcript-items .bots-msg")];
      const humanIdx = nodes.findIndex((n) => n.classList.contains("bots-msg-me") && n.textContent.includes("즉시 보이는 사람 메시지"));
      const botIdx = nodes.findIndex((n) => n.classList.contains("bots-msg-bot") && n.textContent.includes("즉시 보이는 사람 메시지"));
      return { humanIdx, botIdx };
    });
    expect(domOrder.humanIdx >= 0 && domOrder.botIdx > domOrder.humanIdx, `human message must stay above bot reply: ${JSON.stringify(domOrder)}`);

    // Out-of-order seq insertion: inject a fresh unused seq (100) between seq 5 and newer messages
    await page.evaluate(() => {
      window.__TEST_STATE__.deltaListener({
        kind: "human_message",
        channel_id: "ch-main",
        bot_id: null,
        message: { seq: 100, channel_id: "ch-main", sender_id: "person", kind: "human", text: "중간에 끼어든 메시지(seq=100)", created_at_ms: Date.now() - 10000 },
      });
    });
    await frames();
    const seqOrderOk = await page.evaluate(() => {
      const nodes = [...document.querySelectorAll("#transcript-items .bots-msg")];
      const seqs = nodes.map((n) => Number(n.dataset.seq));
      const seq5Idx = seqs.indexOf(5);
      const insertedIdx = nodes.findIndex((n) => Number(n.dataset.seq) === 100 && n.textContent.includes("중간에 끼어든 메시지(seq=100)"));
      const newerIdx = nodes.findIndex((n) => n.classList.contains("bots-msg-me") && n.textContent.includes("즉시 보이는 사람 메시지"));
      return seq5Idx >= 0 && insertedIdx > seq5Idx && newerIdx > insertedIdx && seqs.every((v, i) => i === 0 || seqs[i - 1] <= v);
    });
    expect(seqOrderOk, "out-of-order fresh seq=100 message must render strictly between seq=5 and newer message in ascending seq order");

    // Ctrl+Shift+Enter starts a topic discussion at once (discuss: true), with nothing picked
    await page.fill("#composer-input", "단축키로 주제 토론 시작");
    await page.press("#composer-input", "Control+Shift+Enter");
    await page.waitForFunction(() => window.__TEST_STATE__.counts.bots_send_message === 2);
    expect(await page.evaluate(() => window.__TEST_STATE__.lastSendArgs?.discuss) === true, "Ctrl+Shift+Enter must send discuss: true");
    await page.waitForFunction(() => !document.getElementById("btn-send").disabled);

    // 5-locale check on new controls
    for (const locale of ["ko", "en", "ja", "zh", "es"]) {
      await page.evaluate((loc) => {
        window.__TEST_STATE__.settings.locale = loc;
        window.__TEST_STATE__.settingsListener({ payload: { keys: ["locale"] } });
      }, locale);
      await page.locator(`html[lang="${locale}"]`).waitFor();
      await frames();
      const words = locale === "ko" ? null : await catalogWords(locale);
      const discussText = (await page.locator("#btn-discuss").textContent()).trim();
      const clearText = (await page.locator("#btn-clear-room").textContent()).trim();
      if (locale === "ko") {
        expect(discussText === "주제 토론" && clearText === "대화 비우기", `ko labels: ${discussText} / ${clearText}`);
      } else {
        expect(discussText === words["bots.startDiscussion"] && clearText === words["bots.clearRoom"], `${locale} labels: ${discussText} / ${clearText}`);
        expect(!/[가-힣]/.test(discussText) && !/[가-힣]/.test(clearText), `${locale} must not leak Korean`);
      }
    }
  }, "&discussion");

  await stageB2Case(page, baseUrl, "slice 2: per-AI dot streaming shapes, colors, animations, first=true, and reduced motion", async () => {
    // stage-c2 has claude (bot-research), codex (bot-reviewer), and zo_endpoint (bot-local); add an antigravity bot via the modal.
    await page.click("#btn-new-bot");
    await page.selectOption("#form-provider", "antigravity");
    await page.fill("#form-bot-id", "bot-agy");
    await page.fill("#form-bot-name", "Agy Bot");
    await page.fill("#form-bot-summary", "Antigravity helper");
    await page.click("#btn-submit-bot");
    await page.locator("#bot-modal").waitFor({ state: "hidden" });
    await frames();

    // Even when bot-research JUST spoke in transcript, live stream from bot-research MUST have is-first (avatar + header visible)
    await page.evaluate(() => {
      window.__TEST_STATE__.deltaListener({
        kind: "turn_completed",
        bot_id: "bot-research",
        channel_id: "ch-main",
        mood: "responded",
        message: { seq: 95001, channel_id: "ch-main", sender_id: "bot-research", kind: "bot", text: "방금 말했어요.", reply_to_seq: null, created_at_ms: Date.now() },
      });
    });
    await page.locator('#transcript-items .bots-msg[data-seq="95001"]').waitFor();

    const observed = {};
    let prevBotId = null;
    for (const [botId, provider] of [
      ["bot-research", "claude"],
      ["bot-reviewer", "codex"],
      ["bot-agy", "antigravity"],
      ["bot-local", "zo_endpoint"],
    ]) {
      await page.evaluate(({ botId, prevBotId }) => {
        if (prevBotId) {
          window.__TEST_STATE__.deltaListener({ kind: "turn_cancelled", channel_id: "ch-main", bot_id: prevBotId, mood: "idle" });
        }
        window.__TEST_STATE__.deltaListener({ kind: "turn_streaming", channel_id: "ch-main", bot_id: botId, mood: "working", live_text: "" });
      }, { botId, prevBotId });
      prevBotId = botId;
      const live = page.locator("#live-stream-banner");
      await live.waitFor();
      await frames();
      const info = await live.evaluate((node) => {
        const dot = node.querySelector(".bots-typing-dot");
        const style = dot ? getComputedStyle(dot) : null;
        return {
          provider: node.dataset.provider ?? null,
          isFirst: node.classList.contains("is-first"),
          avatar: node.querySelector(".bots-msg-avatar .bot-avatar") !== null,
          sender: node.querySelector("#live-stream-sender")?.textContent ?? null,
          head: node.querySelector(".bots-msg-who")?.textContent ?? null,
          typingDots: node.querySelectorAll(".bots-bubble .bots-live-line .bots-typing-dot").length,
          anim: style?.animationName ?? null,
          color: style?.backgroundColor ?? null,
          radius: style?.borderRadius ?? null,
        };
      });
      expect(
        info.provider === provider &&
          info.isFirst &&
          info.avatar &&
          info.sender &&
          info.head === info.sender &&
          info.typingDots === 3,
        `per-AI waiting live bubble mismatch for ${provider}: ${JSON.stringify(info)}`,
      );
      observed[provider] = info;

      // Active text streaming keeps .is-streaming and the same dots under the words
      await page.evaluate(({ botId }) => {
        window.__TEST_STATE__.deltaListener({ kind: "turn_streaming", channel_id: "ch-main", bot_id: botId, mood: "working", live_text: "스트리밍 응답..." });
      }, { botId });
      await frames();
      const streamingInfo = await live.evaluate((node) => ({
        streaming: node.querySelector(".bots-bubble")?.classList.contains("is-streaming") ?? false,
        dotAnim: getComputedStyle(node.querySelector(".bots-msg-text ~ .bots-live-line .bots-typing-dot")).animationName,
      }));
      expect(
        streamingInfo.streaming && streamingInfo.dotAnim === info.anim,
        `per-AI active streaming mismatch for ${provider}: ${JSON.stringify(streamingInfo)}`,
      );
    }

    const anims = new Set(Object.values(observed).map((o) => o.anim));
    expect(anims.size === 4, `expected 4 distinct animations across providers, got ${JSON.stringify(observed)}`);
    expect(
      observed.claude.anim === "bots-dot-claude" &&
        observed.codex.anim === "bots-dot-codex" &&
        observed.antigravity.anim === "bots-dot-antigravity" &&
        observed.zo_endpoint.anim === "bots-dot-endpoint",
      `expected exact provider keyframe names, got ${JSON.stringify(observed)}`,
    );

    await page.emulateMedia({ reducedMotion: "reduce" });
    expect(await page.locator("#live-stream-banner .bots-typing-dot").first().evaluate((el) => getComputedStyle(el).animationName) === "none",
      "reduced motion must stop the dots");
    await page.emulateMedia({ reducedMotion: "no-preference" });
  }, "&bubbles&stage-c2");
}

async function checkBotsV2Slice3(page, baseUrl) {
  const frames = () => page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  await stageB2Case(page, baseUrl, "slice 3 multi-stream, progress, workspace, memory, retry, attachments", async () => {
    // 1. Concurrent multi-bot streaming + sibling preservation + all 7 BotActivityKind labels
    await page.evaluate(() => {
      window.__TEST_STATE__.deltaListener({
        kind: "turn_streaming",
        channel_id: "ch-main",
        bot_id: "bot-research",
        mood: "working",
        live_text: "첫 번째 봇 응답",
        started_at_ms: Date.now() - 7000,
        activity: "reading_file",
        activity_target: "bots_runtime.rs",
      });
      window.__TEST_STATE__.deltaListener({
        kind: "turn_streaming",
        channel_id: "ch-main",
        bot_id: "bot-reviewer",
        mood: "working",
        live_text: "두 번째 봇 응답",
        activity: "searching",
      });
    });

    await page.waitForFunction(() => document.querySelectorAll("#live-stream-banner .bots-live-slot").length === 2);
    const clocks = page.locator("#live-stream-banner .bots-elapsed");
    expect(await clocks.count() === 1 && parseInt(await clocks.first().innerText(), 10) >= 7,
      "only a stream with an actual starting time gets a clock");
    const multiSnap = await page.evaluate(() => {
      const slots = [...document.querySelectorAll("#live-stream-banner .bots-live-slot")];
      window.__SLICE3_REVIEWER_SLOT__ = slots.find((el) => el.dataset.streamBotId === "bot-reviewer") ?? null;
      return slots.map((el) => ({
        botId: el.dataset.streamBotId,
        provider: el.dataset.provider,
        activity: el.querySelector(".bots-live-activity")?.textContent ?? "",
        dots: el.querySelectorAll(".bots-typing-dot").length,
        text: el.querySelector(".bots-msg-text")?.textContent?.trim() ?? "",
      }));
    });
    expect(
      multiSnap.length === 2 &&
        multiSnap[0].botId === "bot-research" &&
        multiSnap[0].activity === "파일 읽는 중 · bots_runtime.rs" &&
        multiSnap[1].botId === "bot-reviewer" &&
        multiSnap[1].activity === "검색 중" &&
        multiSnap[0].dots === 3 &&
        multiSnap[1].dots === 3,
      `multi-bot live slots mismatch: ${JSON.stringify(multiSnap)}`,
    );

    // Retire Bot A while Bot B continues — Bot B's slot DOM node must stay identical (no flicker/reset)
    await page.evaluate(() => {
      window.__TEST_STATE__.deltaListener({
        kind: "turn_completed",
        channel_id: "ch-main",
        bot_id: "bot-research",
        mood: "responded",
        message: {
          seq: 9101,
          channel_id: "ch-main",
          sender_id: "bot-research",
          kind: "bot",
          text: "첫 번째 봇 완료",
          reply_to_seq: 1,
          created_at_ms: Date.now(),
        },
      });
    });
    await page.waitForFunction(() => document.querySelectorAll("#live-stream-banner .bots-live-slot").length === 1);
    const preserved = await page.evaluate(() => {
      const slot = document.querySelector('#live-stream-banner .bots-live-slot[data-stream-bot-id="bot-reviewer"]');
      return slot !== null && slot === window.__SLICE3_REVIEWER_SLOT__;
    });
    expect(preserved, "retiring Bot A must preserve Bot B's live slot DOM node in place");

    // Check remaining activity kinds on Bot B
    const expectedActivities = [
      ["thinking", "생각 중"],
      ["reading_file", "파일 읽는 중"],
      ["searching", "검색 중"],
      ["editing_file", "파일 수정 중"],
      ["running_command", "명령 실행 중"],
      ["writing_reply", "응답 작성 중"],
    ];
    for (const [kind, label] of expectedActivities) {
      await page.evaluate((act) => {
        window.__TEST_STATE__.deltaListener({
          kind: "turn_streaming",
          channel_id: "ch-main",
          bot_id: "bot-reviewer",
          mood: "working",
          activity: act,
        });
      }, kind);
      await page.waitForFunction((expected) => {
        return document.querySelector('#live-stream-banner .bots-live-slot[data-stream-bot-id="bot-reviewer"] .bots-live-activity')?.textContent === expected;
      }, label);
    }

    await page.evaluate(() => {
      window.__TEST_STATE__.deltaListener({
        kind: "turn_completed",
        channel_id: "ch-main",
        bot_id: "bot-reviewer",
        mood: "responded",
        message: {
          seq: 9102,
          channel_id: "ch-main",
          sender_id: "bot-reviewer",
          kind: "bot",
          text: "두 번째 봇 완료",
          reply_to_seq: 1,
          created_at_ms: Date.now(),
        },
      });
    });
    await page.waitForFunction(() => document.getElementById("live-stream-banner").hidden);
    expect(await streamIsGone(page.locator("#live-stream-banner")), "banner must clear after all bots finish");

    // 2. #room-discussion-progress & #room-workspace-chip
    await page.evaluate(() => {
      window.__TEST_STATE__.workspaceContextByChannel = {
        "ch-design": {
          workspace_name: "zerocode",
          branch: "feat/bots-v2",
          modified_count: 2,
          untracked_count: 1,
          hot_files: ["ui/bots/bots.js"],
        },
      };
      window.__TEST_STATE__.deltaListener({
        kind: "discussion_progress",
        channel_id: "ch-main",
        discussion_phase: "opening",
        discussion_completed: 1,
        discussion_total: 3,
        active_bot_ids: ["bot-research"],
      });
    });
    await page.waitForFunction(() => !document.getElementById("room-discussion-progress").hidden);
    expect(
      (await page.locator("#room-discussion-progress-text").textContent()) === "토론 중 · 1/3명 응답",
      "opening phase text mismatch",
    );
    await page.evaluate(() => {
      window.__TEST_STATE__.deltaListener({
        kind: "discussion_progress",
        channel_id: "ch-main",
        discussion_phase: "rebuttal",
        discussion_completed: 2,
        discussion_total: 3,
        active_bot_ids: ["bot-reviewer"],
      });
    });
    await page.waitForFunction(() => document.getElementById("room-discussion-progress-text").textContent === "서로 의견 조율 중 · 2/3");
    await page.evaluate(() => {
      window.__TEST_STATE__.deltaListener({
        kind: "discussion_progress",
        channel_id: "ch-main",
        discussion_phase: "synthesizing",
        discussion_completed: 3,
        discussion_total: 3,
        active_bot_ids: [],
      });
    });
    await page.waitForFunction(() => document.getElementById("room-discussion-progress-text").textContent === "결론 정리 중…");
    await page.evaluate(() => {
      window.__TEST_STATE__.deltaListener({
        kind: "discussion_progress",
        channel_id: "ch-main",
        discussion_phase: "done",
        discussion_completed: 3,
        discussion_total: 3,
        active_bot_ids: [],
      });
    });
    await page.waitForFunction(() => document.getElementById("room-discussion-progress").hidden);

    // Switch to #ch-design to verify #room-workspace-chip
    await page.locator('#channels-list button[data-channel-id="ch-design"]').click();
    await page.waitForFunction(() => !document.getElementById("room-workspace-chip").hidden);
    expect(await page.locator("#room-workspace-chip").isHidden(), "workspace paths stay folded by default");
    await page.click("#room-details > summary");
    expect(
      (await page.locator("#room-workspace-chip").innerText()) === "feat/bots-v2 · 변경 3개 · zerocode · ui/bots/bots.js",
      "workspace chip must display branch and dirty count",
    );
    await page.locator('#channels-list button[data-channel-id="ch-main"]').click();
    await page.waitForFunction(() => document.getElementById("room-workspace-chip").hidden);

    // 3. Failed turn recovery (auth_required), retry, metrics, regenerate, and composer file attachments
    await page.evaluate(() => {
      const now = Date.now();
      window.__TEST_STATE__.deltaListener({
        kind: "turn_failed",
        channel_id: "ch-main",
        bot_id: "bot-research",
        mood: "failed",
        error_kind: "auth_required",
        trigger_seq: 1,
        message: {
          seq: 9201,
          channel_id: "ch-main",
          sender_id: "bot-research",
          kind: "turn_failed",
          text: "auth_required",
          error_kind: "auth_required",
          trigger_seq: 1,
          reply_to_seq: 1,
          created_at_ms: now,
        },
      });
    });
    const strip = page.locator("#failed-turn-strip");
    const failedRow = page.locator('#transcript-items .bots-msg[data-seq="9201"]');
    await failedRow.waitFor();
    expect(
      (await failedRow.textContent()).includes("계정 인증이 필요하거나 만료되었습니다") && await strip.isHidden(),
      "a failed turn the room kept must show auth_required on its own line and nowhere else",
    );
    await failedRow.getByRole("button", { name: "계정 설정 열기" }).click();
    await page.waitForFunction(() => (window.__TEST_STATE__.counts.open_ide_accounts_settings || 0) === 1);

    await failedRow.getByRole("button", { name: "다시 시도" }).click();
    await page.waitForFunction(() => (window.__TEST_STATE__.retryCalls?.length || 0) === 1);
    expect(await strip.isHidden(), "no failed turn strip after a retry that answered");
    const retryCall = await page.evaluate(() => window.__TEST_STATE__.retryCalls[0]);
    expect(retryCall.hand === "person" && retryCall.trigger_seq === 1, "bots_retry_turn must require person hand and pass trigger_seq");

    const metrics = page.locator(".bots-msg-metrics").first();
    await metrics.waitFor();
    const diagnostics = metrics.locator("../..");
    expect((await metrics.innerText()) === "1.5초" && !/gpt-6.2-sol|빠른 연결/.test(await diagnostics.innerText()), "only the time stays visible, without the model or a warm badge");
    await diagnostics.locator("summary").press("Enter");
    const diagnosticText = await diagnostics.innerText();
    expect(["gpt-6.2-sol", "빠른 연결", "800", "120", "400"].every((word) => diagnosticText.includes(word)), `keyboard-accessible turn metrics: ${diagnosticText}`);

    await page.locator(".bots-msg-retry-btn").first().click();
    await page.waitForFunction(() => (window.__TEST_STATE__.retryCalls?.length || 0) === 2);

    // Failed-turn row's "다시 시도" button disables while channel is locked and re-enables when unlocked
    const lateFailure = Date.now() + 20;
    await page.evaluate((seq) => window.__TEST_STATE__.deltaListener({
      kind: "turn_failed", channel_id: "ch-main", bot_id: "bot-research", mood: "failed", error_kind: "timed_out", trigger_seq: 3,
      message: { seq, channel_id: "ch-main", sender_id: "bot-research", kind: "turn_failed", text: "run", reply_to_seq: 3, created_at_ms: seq },
    }), lateFailure);
    const failedRowRetry = page.locator(`#transcript-items .bots-msg[data-seq="${lateFailure}"] button:has-text("다시 시도")`);
    await failedRowRetry.waitFor();
    expect(await failedRowRetry.isEnabled(), "failed row retry starts enabled when channel is idle");
    await page.evaluate(() => { window.__TEST_STATE__.holdSendForBot = "bot-research"; });
    await page.fill("#composer-input", "잠금 중 실패 줄 다시 시도 버튼 확인");
    await page.click("#btn-send");
    await page.waitForFunction(() => Boolean(window.__TEST_STATE__.pendingSend));
    await frames();
    expect(await failedRowRetry.isDisabled(), "failed row retry disables while channel is locked");
    await page.evaluate(() => window.__TEST_STATE__.pendingSend.resolve());
    await page.waitForFunction(() => !document.getElementById("btn-send").disabled);
    await frames();
    expect(await failedRowRetry.isEnabled(), "failed row retry re-enables automatically once channel unlocks");

    // Composer file attachments (server max_composer_attachments = 3)
    await page.evaluate(() => {
      window.__TEST_STATE__.pickedFiles = [
        { path: "/Users/dev/acme/ui/bots/bots.js", display_path: "ui/bots/bots.js", line_start: 10, line_end: 25, byte_len: 320, truncated: false },
        { path: "/Users/dev/acme/README.md", display_path: "README.md", line_start: null, line_end: null, byte_len: 16000, truncated: true },
        { path: "/Users/dev/acme/ui/bots/bots.css", display_path: "ui/bots/bots.css", line_start: 1, line_end: 10, byte_len: 120, truncated: false },
        { path: "/Users/dev/acme/ui/tokens.css", display_path: "ui/tokens.css", line_start: 1, line_end: 10, byte_len: 120, truncated: false },
      ];
    });
    await page.click("#btn-attach-files");
    await page.waitForFunction(() => document.querySelectorAll("#composer-attachments .bots-attachment-chip").length === 3);
    expect(await page.locator("#btn-attach-files").isDisabled(), "attach button disables at max_composer_attachments limit");
    await page.locator("#composer-attachments .bots-attachment-chip").nth(2).locator(".bots-attachment-remove").click();
    await page.locator("#composer-attachments .bots-attachment-chip").nth(1).locator(".bots-attachment-remove").click();
    await page.waitForFunction(() => document.querySelectorAll("#composer-attachments .bots-attachment-chip").length === 1);
    expect(await page.locator("#btn-attach-files").isEnabled(), "attach button re-enables below max_composer_attachments limit");

    // Failed send restores composerAttachments alongside the draft text
    await page.evaluate(() => { window.__TEST_STATE__.nextSendError = "send_failed_fixture"; });
    await page.fill("#composer-input", "실패 시 첨부 복원 확인");
    await page.click("#btn-send");
    await page.waitForFunction(() => !document.getElementById("btn-send").disabled);
    await frames();
    expect((await page.inputValue("#composer-input")) === "실패 시 첨부 복원 확인", "failed send must restore draft text");
    expect(await page.locator("#composer-attachments .bots-attachment-chip").count() === 1, "failed send must restore composerAttachments");

    await page.fill("#composer-input", "첨부 파일 확인");
    await page.click("#btn-send");
    await page.waitForFunction(() => window.__TEST_STATE__.lastSendArgs?.text === "첨부 파일 확인");
    const sentAtts = await page.evaluate(() => window.__TEST_STATE__.lastSendArgs.attachments);
    expect(
      Array.isArray(sentAtts) && sentAtts.length === 1 && sentAtts[0].path === "/Users/dev/acme/ui/bots/bots.js" && sentAtts[0].line_start === 10 && sentAtts[0].line_end === 25,
      `attachments payload mismatch: ${JSON.stringify(sentAtts)}`,
    );
    expect(await page.locator("#composer-attachments").isHidden(), "composer attachments must clear after send");
    await page.locator(".bots-msg-me .bots-msg-attachments .bots-msg-attachment-chip").first().waitFor();

    // Reduced motion check on new classes
    await page.emulateMedia({ reducedMotion: "reduce" });
    expect(
      await page.evaluate(() => getComputedStyle(document.getElementById("room-discussion-progress-fill")).transitionDuration) === "0s",
      "reduced motion must disable transition on .bots-room-progress-fill",
    );
    await page.emulateMedia({ reducedMotion: "no-preference" });

    // Dark & Light screenshots of Slice 3 workspace
    await page.screenshot({ path: join(SCREENSHOT_DIR, "bots-slice3-dark.png"), fullPage: false });
    await page.evaluate(() => {
      window.__TEST_STATE__.settings.theme = "light";
      window.__TEST_STATE__.settingsListener?.({ payload: { keys: ["theme"] } });
    });
    await page.waitForFunction(() => document.documentElement.dataset.theme === "light");
    await page.screenshot({ path: join(SCREENSHOT_DIR, "bots-slice3-light.png"), fullPage: false });

    // Locale repaint check ("en")
    await page.evaluate(() => {
      window.__TEST_STATE__.settings.locale = "en";
      window.__TEST_STATE__.settingsListener?.({ payload: { keys: ["locale"] } });
    });
    await page.waitForFunction(() => document.documentElement.lang === "en");
    expect(
      (await page.locator("#btn-attach-files span").textContent()) === "Attach files",
      "locale switch to en must repaint #btn-attach-files",
    );
  });

  // 4. 1-click memory proposal on conclusion cards
  await stageB2Case(page, baseUrl, "slice 3 conclusion 1-click memory save", async () => {
    const saveBtn = page.locator(".bots-btn-memory-save").first();
    await saveBtn.waitFor();
    expect((await saveBtn.textContent()).trim() === "기획봇 기억에 추가", "conclusion card must name the memory owner");
    await saveBtn.click();
    await page.waitForFunction(() => (window.__TEST_STATE__.appendMemoryCalls?.length || 0) === 1);
    await page.waitForFunction(() => document.querySelector(".bots-btn-memory-save")?.dataset.saved === "true");
    const call = await page.evaluate(() => window.__TEST_STATE__.appendMemoryCalls[0]);
    expect(
      call.hand === "person" && call.heading === "## Active Decisions" && call.source_seq === 5 && call.items.length >= 2,
      `bots_append_memory args mismatch: ${JSON.stringify(call)}`,
    );
    expect(
      (await page.locator(".bots-btn-memory-save").first().textContent()).trim() === "기획봇 기억에 저장됨" &&
        (await page.locator(".bots-btn-memory-save").first().isDisabled()),
      "saved memory button must show 기억에 저장됨 and be disabled",
    );
    await openCard(page);
    const memVal = await page.inputValue("#doc-memory-md");
    expect(memVal.includes("## Active Decisions") && memVal.includes("품질 기준"), "inspector MEMORY.md must sync after append");
  }, "&discussion");

  // 5. Codex review fixes #1, #5-UI, #6, #9, #10 + Korean title attributes + localized Endpoint badge
  await stageB2Case(page, baseUrl, "codex review #1 clear room pinned to target room & Korean titles", async () => {
    await page.locator('#transcript-items .bots-msg[data-seq="5"]').waitFor();
    const titles = await page.evaluate(() => ({
      discuss: document.getElementById("btn-discuss")?.getAttribute("title") || "",
      clearRoom: document.getElementById("btn-clear-room")?.getAttribute("title") || "",
      attach: document.getElementById("btn-attach-files")?.getAttribute("title") || "",
    }));
    expect(titles.discuss.length > 0 && titles.clearRoom.length > 0 && titles.attach.length > 0, `Korean titles must be populated on boot: ${JSON.stringify(titles)}`);

    // Start clearing Room B, hold its page load, switch to Room C, then release Room B.
    await page.evaluate(() => {
      window.__TEST_STATE__.channelPageGate ??= {};
      window.__TEST_STATE__.channelPageGate["ch-design"] = () => new Promise((resolve) => {
        window.__TEST_STATE__.releaseDesignPage = resolve;
      });
    });
    await page.locator('[data-channel-edit="ch-design"]').click();
    await page.locator("#room-modal").waitFor();
    await page.locator("#btn-clear-room").click();
    await page.locator('.bots-channel-btn[data-channel-id="ch-3f9a7c10"]').click();
    await page.evaluate(() => window.__TEST_STATE__.releaseDesignPage?.());
    await frames();
    expect(await page.locator("#room-clear-panel").isHidden(), "Fix #1: #room-clear-panel must NOT open for Room C after switching away during Room B await");
    expect(await page.evaluate(() => (window.__TEST_STATE__.clearChannelCalls || []).length) === 0, "Fix #1: zero bots_clear_channel calls may fire for Room C");

    // Opening clear confirm directly shows the pinned room name and closes if the person switches rooms.
    await openClearRoom(page);
    const clearTitle = (await page.locator("#room-clear-title").textContent()).trim();
    expect(clearTitle.includes("#기획 회의방"), `Fix #1: clear-room title must name target room: ${clearTitle}`);
    await page.locator('.bots-channel-btn[data-channel-id="ch-main"]').click();
    await frames();
    expect(await page.locator("#room-clear-panel").isHidden(), "Fix #1: switching channels must close #room-clear-panel");
  }, "&discussion");

  await stageB2Case(page, baseUrl, "codex review #5-UI stop during Antigravity turn & #6 +1 round after skip", async () => {
    await page.locator('#transcript-items .bots-msg[data-seq="5"]').waitFor();
    // Fix #6: trailing discussion_skip after discussion_conclusion keeps #btn-more-round visible
    await page.evaluate(() => {
      window.__TEST_STATE__.deltaListener({
        kind: "peer_reply",
        channel_id: "ch-main",
        bot_id: "bot-writer",
        mood: "idle",
        message: { seq: 6, channel_id: "ch-main", sender_id: "bot-writer", kind: "discussion_skip", text: "", reply_to_seq: 1, created_at_ms: Date.now() },
      });
    });
    await frames();
    expect(await page.locator("#btn-more-round").isVisible() && await page.locator("#btn-more-round").isEnabled(), "Fix #6: #btn-more-round stays visible when trailing discussion_skip follows discussion_conclusion");
    // So does the line of an extra round the person stopped.
    await page.evaluate(() => window.__TEST_STATE__.deltaListener({ kind: "turn_stopped", channel_id: "ch-main",
      message: { seq: 7, channel_id: "ch-main", sender_id: "bot-writer", kind: "turn_stopped", text: "", reply_to_seq: 1, created_at_ms: Date.now(),
        metrics: { duration_ms: 0, work: { commands: { count: 1, shown: ["cargo test"] } } } } }));
    await page.locator('#transcript-items .bots-msg[data-seq="7"]').waitFor();
    await frames();
    expect(await page.locator("#btn-more-round").isVisible(), "#btn-more-round stays visible when a stopped round's line follows discussion_conclusion");

    // Fix #5-UI: Stop is available during a running Antigravity turn in a discussion room
    await page.evaluate(() => {
      window.__TEST_STATE__.sendStreamOnly = true;
    });
    await page.fill("#composer-input", "안티그래비티 중지 테스트");
    await page.locator("#btn-send").click();
    await page.waitForFunction(() => window.__TEST_STATE__.counts.bots_send_message === 1);
    await page.evaluate(() => {
      window.__TEST_STATE__.deltaListener({ kind: "turn_streaming", channel_id: "ch-main", bot_id: "bot-research", mood: "working", live_text: "안티그래비티 응답 중..." });
    });
    await frames();
    const stopBtn = page.locator("#btn-stop-turn");
    expect(await stopBtn.isVisible() && await stopBtn.isEnabled(), "Fix #5-UI: Stop must be enabled during Antigravity discussion turn");
    await stopBtn.click();
    await page.waitForFunction(() => (window.__TEST_STATE__.cancelCalls?.length || 0) === 1);
    const cancelCall = await page.evaluate(() => window.__TEST_STATE__.cancelCalls[0]);
    expect(cancelCall.bot_id === "bot-research" && cancelCall.channel_id === "ch-main", `Fix #5-UI: Stop must invoke bots_cancel_turn for Antigravity bot: ${JSON.stringify(cancelCall)}`);
  }, "&discussion&antigravity-chair");

  await stageB2Case(page, baseUrl, "codex review #9 per-bot stop preserves sibling stream and drops late deltas", async () => {
    await page.locator('#transcript-items .bots-msg[data-seq="5"]').waitFor();
    await page.evaluate(() => {
      window.__TEST_STATE__.sendStreamOnly = true;
    });
    await page.fill("#composer-input", "동시 스트리밍 테스트");
    await page.locator("#btn-send").click();
    await page.waitForFunction(() => window.__TEST_STATE__.counts.bots_send_message === 1);
    await page.evaluate(() => {
      window.__TEST_STATE__.deltaListener({ kind: "turn_streaming", channel_id: "ch-main", bot_id: "bot-research", mood: "working", live_text: "봇 A 초기 응답" });
      window.__TEST_STATE__.deltaListener({ kind: "turn_streaming", channel_id: "ch-main", bot_id: "bot-reviewer", mood: "working", live_text: "봇 B 동시 응답" });
    });
    await frames();
    expect(await page.locator("#live-stream-banner .bots-msg-live").count() === 2, "Fix #9: both bots stream concurrently");
    expect(await page.locator("#btn-stop-turn").innerText() === "중지", "two live bots without discussion progress do not make a discussion");

    await page.locator("#btn-stop-turn").click();
    await page.waitForFunction(() => (window.__TEST_STATE__.cancelCalls?.length || 0) === 1);
    await frames();
    const afterStop = await page.evaluate(() => ({
      count: document.querySelectorAll("#live-stream-banner .bots-msg-live").length,
      text: document.getElementById("live-stream-banner")?.textContent || "",
    }));
    expect(afterStop.count === 1 && afterStop.text.includes("봇 B 동시 응답") && !afterStop.text.includes("봇 A 초기 응답"), `Fix #9: stopping Bot A must keep Bot B streaming: ${JSON.stringify(afterStop)}`);

    // Late turn_streaming with non-empty live_text for stopped Bot A must be dropped
    await page.evaluate(() => {
      window.__TEST_STATE__.deltaListener({ kind: "turn_streaming", channel_id: "ch-main", bot_id: "bot-research", mood: "working", live_text: "취소 뒤 늦게 도착한 토큰" });
    });
    await frames();
    const afterLate = await page.evaluate(() => ({
      count: document.querySelectorAll("#live-stream-banner .bots-msg-live").length,
      text: document.getElementById("live-stream-banner")?.textContent || "",
    }));
    expect(afterLate.count === 1 && !afterLate.text.includes("취소 뒤 늦게 도착한 토큰"), `Fix #9: late turn_streaming after stop must NOT reopen closed bubble: ${JSON.stringify(afterLate)}`);

    // Late activity-only delta (no live_text) must ALSO be dropped and must NOT clear cancelledStreams
    await page.evaluate(() => {
      window.__TEST_STATE__.deltaListener({ kind: "turn_streaming", channel_id: "ch-main", bot_id: "bot-research", mood: "working", activity: "reading_file", activity_target: "src/main.rs" });
    });
    await frames();
    expect(await page.locator("#live-stream-banner .bots-msg-live").count() === 1, "Bonus #3: late activity-only turn_streaming after stop must NOT reopen closed bubble");
    await page.evaluate(() => {
      window.__TEST_STATE__.deltaListener({ kind: "turn_streaming", channel_id: "ch-main", bot_id: "bot-research", mood: "working", live_text: "활동 뒤 늦은 토큰" });
    });
    await frames();
    expect(await page.locator("#live-stream-banner .bots-msg-live").count() === 1, "Bonus #3: late activity-only delta must keep cancelledStreams active");

    // Fresh turn start (empty live_text, no non-thinking activity) clears cancelled guard and opens Bot A's stream again
    await page.evaluate(() => {
      window.__TEST_STATE__.deltaListener({ kind: "turn_streaming", channel_id: "ch-main", bot_id: "bot-research", mood: "working", live_text: "" });
    });
    await frames();
    expect(await page.locator("#live-stream-banner .bots-msg-live").count() === 2, "Fix #9: fresh turn start must allow Bot A stream again");
  }, "&discussion");

  await stageB2Case(page, baseUrl, "codex review #10 stale channel_page & onReachTop cannot resurrect cleared messages", async () => {
    // Part A: Initial load race against channel_cleared (channel_cleared paints first via 2 rAFs, THEN stale page resolves)
    await page.evaluate(() => {
      window.__TEST_STATE__.channelPageGate ??= {};
      window.__TEST_STATE__.channelPageGate["ch-design"] = () => new Promise((resolve) => {
        window.__TEST_STATE__.releaseDesignInitial = resolve;
      });
    });
    await page.locator('.bots-channel-btn[data-channel-id="ch-design"]').click();
    await page.waitForFunction(() => Boolean(window.__TEST_STATE__.releaseDesignInitial));
    await page.evaluate(() => {
      window.__TEST_STATE__.deltaListener({ kind: "channel_cleared", channel_id: "ch-design", bot_id: null });
    });
    await frames();
    await page.evaluate(() => {
      window.__TEST_STATE__.releaseDesignInitial?.();
    });
    await frames();
    expect(await page.locator("#transcript-items .bots-msg").count() === 0, "Fix #10A: stale initial bots_channel_page must not resurrect cleared messages");

    // Part B: Infinite scroll (onReachTop) race against channel_cleared (channel_cleared paints first via 2 rAFs, THEN stale page resolves)
    await page.evaluate(() => {
      window.__TEST_STATE__.channelPageOverrides ??= {};
      const msgs = Array.from({ length: 24 }, (_, idx) => ({
        seq: 200 + idx,
        channel_id: "ch-3f9a7c10",
        sender_id: idx % 2 === 0 ? "person" : "bot-research",
        kind: idx % 2 === 0 ? "human" : "bot",
        text: `페이지 메시지 ${idx + 1}\n둘째 줄 내용`,
        reply_to_seq: null,
        created_at_ms: 1700000000000 + idx * 1000,
      }));
      window.__TEST_STATE__.channelPageOverrides["ch-3f9a7c10:null"] = {
        messages: msgs,
        next_before_offset: 24,
        has_more: true,
      };
      window.__TEST_STATE__.channelPageOverrides["ch-3f9a7c10:24"] = {
        messages: [{ seq: 10, channel_id: "ch-3f9a7c10", sender_id: "bot-research", kind: "bot", text: "부활하면 안 되는 옛 메시지", reply_to_seq: null, created_at_ms: 1699999900000 }],
        next_before_offset: null,
        has_more: false,
      };
    });
    await page.locator('.bots-channel-btn[data-channel-id="ch-3f9a7c10"]').click();
    await page.locator('#transcript-items .bots-msg[data-seq="223"]').waitFor();
    await page.evaluate(() => {
      window.__TEST_STATE__.channelPageGate["ch-3f9a7c10"] = () => new Promise((resolve) => {
        window.__TEST_STATE__.releaseReachTop = resolve;
      });
      const vp = document.getElementById("transcript-viewport");
      vp.scrollTop = 0;
      vp.dispatchEvent(new Event("scroll"));
    });
    await page.waitForFunction(() => Boolean(window.__TEST_STATE__.releaseReachTop));
    await page.evaluate(() => {
      window.__TEST_STATE__.deltaListener({ kind: "channel_cleared", channel_id: "ch-3f9a7c10", bot_id: null });
    });
    await frames();
    await page.evaluate(() => {
      window.__TEST_STATE__.releaseReachTop();
    });
    await frames();
    expect(await page.locator("#transcript-items .bots-msg").count() === 0, "Fix #10B: stale onReachTop bots_channel_page must not resurrect cleared messages");
  }, "&bubbles&stage-c2");
}

async function checkBots208Fixes(page, baseUrl) {
  const frames = () => page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))));

  // (a) Bug #4: Busy room Clear Room failure keeps #room-clear-panel open and renders error inline in #room-clear-error (role="alert")
  await stageB2Case(page, baseUrl, "bots-208 #4: clear room failure stays open with inline role=alert error", async () => {
    await openClearRoom(page);
    await page.evaluate(() => { window.__TEST_STATE__.clearChannelError = "channel_busy"; });
    await page.locator("#btn-confirm-clear-room").click();
    const inlineErr = page.locator("#room-clear-error");
    await inlineErr.waitFor();
    expect(await page.locator("#room-clear-panel").isVisible(), "bots-208 #4: #room-clear-panel must stay open on failure");
    expect((await inlineErr.getAttribute("role")) === "alert", "bots-208 #4: #room-clear-error must carry role=alert");
    expect((await inlineErr.textContent()).includes("대화를 비울 수 있습니다"), `bots-208 #4: inline clear error must explain reason: ${await inlineErr.textContent()}`);
    expect((await page.locator("#last-compile-info").textContent()).includes("대화를 비울 수 있습니다"), "bots-208 #4: #last-compile-info must also preserve clear error text");

    // Canceling closes panel and resets inline error for the next open
    await page.locator("#btn-cancel-clear-room").click();
    await page.locator("#room-clear-panel").waitFor({ state: "hidden" });
    await openClearRoom(page);
    expect(await inlineErr.isHidden() && (await inlineErr.textContent()) === "", "bots-208 #4: reopening #room-clear-panel must clear stale inline error");
  });

  // (b) Bug #9: Delete Room preview with routines_unavailable, scroll-into-view error, and visible sidebar delete icon
  await stageB2Case(page, baseUrl, "bots-208 #9: routines_unavailable reason, visible delete icon, and scroll-into-view error", async () => {
    await page.setViewportSize({ width: 1440, height: 900 });
    const designDelete = page.locator('.bots-row-delete[data-channel-delete="ch-design"]');
    await designDelete.waitFor();
    const unselectedOpacity = await designDelete.evaluate((el) => parseFloat(getComputedStyle(el).opacity));
    expect(unselectedOpacity > 0, `bots-208 #9: unselected room delete icon must have opacity > 0, got ${unselectedOpacity}`);

    await page.evaluate(() => {
      window.__TEST_STATE__.previewOverrides = {
        "ch-design": {
          channel_id: "ch-design",
          display_name: "ch-design",
          is_main: false,
          message_count: 1,
          active_turn_count: 0,
          pending_approval_count: 0,
          relay_active: false,
          queued_count: 0,
          routine_count: 0,
          queue_unavailable: false,
          routines_unavailable: true,
          can_delete: false,
        },
      };
    });
    await designDelete.click();
    await page.locator("#room-delete-panel").waitFor();
    expect(await page.locator("#btn-room-confirm-delete").isDisabled(), "bots-208 #9: routines_unavailable must disable confirm delete");
    const reasonKo = (await page.locator("#room-delete-desc").textContent()).trim();
    expect(reasonKo.includes("루틴 상태를 확인할 수 없어"), `bots-208 #9: routines_unavailable must render localized reason (ko): ${reasonKo}`);

    await page.locator("#btn-room-cancel-delete").click();
    await page.locator("#btn-room-modal-close").click();
    await page.locator("#room-modal").waitFor({ state: "hidden" });

    // Confirm delete error scrolls #room-modal-hint into view in compact modal
    try {
      await page.setViewportSize({ width: 900, height: 380 });
      await page.evaluate(() => {
        window.__TEST_STATE__.previewOverrides = {
          "ch-design": {
            channel_id: "ch-design",
            display_name: "ch-design",
            is_main: false,
            message_count: 1,
            active_turn_count: 0,
            pending_approval_count: 0,
            relay_active: false,
            queued_count: 0,
            routine_count: 0,
            queue_unavailable: false,
            routines_unavailable: false,
            can_delete: true,
          },
        };
        window.__TEST_STATE__.deleteChannelError = "channel_busy";
      });
      await designDelete.click();
      await page.locator("#room-delete-panel").waitFor();
      await page.locator("#btn-room-confirm-delete").click();
      const modalHint = page.locator("#room-modal-hint");
      await modalHint.waitFor();
      expect((await modalHint.textContent()).includes("방을 삭제할 수 있습니다"), "channel_busy on delete must keep the room deletion notice");
      const hintVisibleInBody = await page.evaluate(() => {
        const body = document.querySelector("#room-modal-form .bots-modal-body");
        const hint = document.getElementById("room-modal-hint");
        if (!body || !hint) return false;
        const br = body.getBoundingClientRect();
        const hr = hint.getBoundingClientRect();
        return hr.bottom <= br.bottom + 2 && hr.top >= br.top - 2;
      });
      expect(hintVisibleInBody, "bots-208 #9: #room-modal-hint must be scrolled into view inside .bots-modal-body");
    } finally {
      await page.setViewportSize({ width: 1440, height: 900 });
    }
  });

  // (c) Bug #5: #ch-main receiving default participating bots shows them, the chair's mark, #btn-discuss, and @bot-A @bot-B replies
  await stageB2Case(page, baseUrl, "bots-208 #5: #ch-main default participating bots UX and multi-mention replies", async () => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.click("#btn-room-members");
    const members = page.locator("#room-members > li");
    await members.first().waitFor();
    expect((await members.count()) === 2, `bots-208 #5: #ch-main must show 2 member bots, got ${await members.count()}`);
    expect((await members.first().locator(".bots-room-chair").textContent()).trim() === "진행자", "bots-208 #5: the chair is marked on #ch-main");
    expect(await page.locator("#btn-discuss").isVisible() && await page.locator("#btn-discuss").isEnabled(), "bots-208 #5: #btn-discuss must be visible and enabled on #ch-main");

    await page.evaluate(() => { window.__TEST_STATE__.emitMentionPeers = true; });
    await page.fill("#composer-input", "@기획봇 @디자이너 두 봇 모두 답해 주세요");
    await page.click("#btn-send");
    await page.locator("#transcript-items .bots-msg").filter({ hasText: "live wire reply" }).waitFor();
    await page.locator("#transcript-items .bots-msg").filter({ hasText: "Peer reply from bot-reviewer" }).waitFor();
    const transcriptText = await page.locator("#transcript-items").textContent();
    expect(
      transcriptText.includes("live wire reply") && transcriptText.includes("Peer reply from bot-reviewer"),
      `bots-208 #5: sending @bot-A @bot-B must render both bots' replies cleanly: ${transcriptText}`,
    );
  }, "&main-members");

  // (d) Bug #8: Bootstrap with turn_channels maps busy bot strictly to its active room
  await stageB2Case(page, baseUrl, "bots-208 #8: bootstrap turn_channels scopes Stop to active room", async () => {
    await page.setViewportSize({ width: 1440, height: 900 });
    const stop = page.locator("#btn-stop-turn");
    expect(await stop.isHidden(), "bots-208 #8: #btn-stop-turn must stay hidden on #ch-main when bot-reviewer runs in ch-design");

    await page.locator('.bots-channel-btn[data-channel-id="ch-design"]').click();
    await stop.waitFor();
    expect(await stop.isVisible() && await stop.isEnabled(), "bots-208 #8: #btn-stop-turn must be visible and enabled when viewing #ch-design");
    const ariaLabel = (await stop.getAttribute("aria-label")) || "";
    expect(ariaLabel.includes("디자이너"), `bots-208 #8: Stop on #ch-design must name bot-reviewer (디자이너), got ${ariaLabel}`);
  }, "&turn-channels");

  // (e) Bug #1: Stop UX clickable immediately on send startup & stays stopping until terminal delta
  const stop = page.locator("#btn-stop-turn");
  const startHeldSend = async () => {
    await page.evaluate(() => {
      window.__TEST_STATE__.holdSendForBot = "bot-research";
      window.__TEST_STATE__.deferCancelDelta = true;
    });
    await page.fill("#composer-input", "시작 직후 중지 테스트");
    await page.click("#btn-send");
    await stop.waitFor();
  };
  const stopWorkingTurn = async (channel_id) => {
    await page.evaluate((channel_id) => {
      window.__TEST_STATE__.deltaListener({ kind: "turn_streaming", channel_id, bot_id: "bot-research", mood: "working", live_text: "" });
    }, channel_id);
    await frames();
    await stop.click();
    await page.waitForFunction((id) => window.__TEST_STATE__.cancelCalls?.some((call) => call.channel_id === id && call.bot_id === "bot-research"), channel_id);
    await frames();
  };
  const checkStop = async (idleSource) => {
    await startHeldSend();
    expect(await stop.isEnabled(), "bots-208 #1: #btn-stop-turn must be clickable immediately on send startup before turn_streaming arrives");
    await stopWorkingTurn("ch-main");
    if (idleSource === "other-room-idle") {
      await page.evaluate(() => {
        window.__TEST_STATE__.deltaListener({ kind: "bot_mood", channel_id: "ch-design", bot_id: "bot-research", mood: "idle" });
      });
      await frames();
    }
    expect(await stop.isVisible() && await stop.isDisabled(), "bots-208 #1: #btn-stop-turn must remain disabled while backend is unwinding cancel");
    const moodDuringCancel = await page.locator('.bots-item[aria-current="true"] [data-mood]').getAttribute("data-mood");
    expect(moodDuringCancel === "working", `bots-208 #1: bot mood must not prematurely flip to idle before terminal delta, got ${moodDuringCancel}`);

    await stop.evaluate((button, idleSource) => {
      const state = window.__TEST_STATE__;
      // A later frame can hide the mismatch before waitFor returns.
      const observer = new MutationObserver(() => {
        if (!button.hidden) return;
        observer.disconnect();
        state.moodWhenStopHid = document.querySelector('.bots-item[aria-current="true"] [data-mood]')?.dataset.mood;
      });
      observer.observe(button, { attributeFilter: ["hidden"] });
      if (idleSource === "turn_cancelled") {
        state.deltaListener({ kind: "turn_cancelled", channel_id: "ch-main", bot_id: "bot-research", mood: "idle" });
      }
      state.pendingSend.reject("turn_cancelled");
    }, idleSource);
    await stop.waitFor({ state: "hidden" });
    const moodAfterCancel = await page.locator('.bots-item[aria-current="true"] [data-mood]').getAttribute("data-mood");
    expect(moodAfterCancel === "idle", `bots-208 #1: bot mood must become idle after ${idleSource} delta, got ${moodAfterCancel}`);
    const moodWhenStopHid = await page.evaluate(() => window.__TEST_STATE__.moodWhenStopHid);
    expect(moodWhenStopHid === "idle", `bots-208 #1: Stop hid with mood ${moodWhenStopHid} instead of idle (${idleSource})`);
  };
  await stageB2Case(page, baseUrl, "bots-208 #1: Stop is clickable during startup and waits for terminal delta to set idle", () => checkStop("turn_cancelled"));
  await stageB2Case(page, baseUrl, "bots-208 #1: Stop waits for the idle fallback when rejection comes first", () => checkStop("fallback"));
  await stageB2Case(page, baseUrl, "bots-208 #1: another room's idle does not prevent the send's idle fallback", () => checkStop("other-room-idle"));
  await stageB2Case(page, baseUrl, "bots-208 #1: late cancellation in main leaves the same bot stopping in design", async () => {
    const mood = page.locator('#bots-list [data-bot-id="bot-research"] [data-mood]');
    const cancelled = async (channel_id) => {
      await page.evaluate((channel_id) => {
        window.__TEST_STATE__.deltaListener({ kind: "turn_cancelled", channel_id, bot_id: "bot-research", mood: "idle" });
      }, channel_id);
      await frames();
    };
    const expectStopping = async (when) => {
      expect(await stop.isVisible() && await stop.isDisabled(), `bots-208 #1: design must show disabled Stop ${when}`);
      expect(await mood.getAttribute("data-mood") === "working", `bots-208 #1: design must stay working ${when}`);
    };
    await startHeldSend();
    await stopWorkingTurn("ch-main");
    await cancelled("ch-main");
    expect(await stop.isHidden(), "bots-208 #1: main's cancellation must hide Stop before its send rejects");
    await page.locator('.bots-channel-btn[data-channel-id="ch-design"]').click();
    await page.locator('.bots-channel-btn[data-channel-id="ch-design"][aria-current="true"]').waitFor();
    await stopWorkingTurn("ch-design");
    await expectStopping("before main's send rejects");
    await page.evaluate(() => window.__TEST_STATE__.pendingSend.reject("turn_cancelled"));
    await frames();
    await expectStopping("after main's send rejects");
    await cancelled("ch-main");
    await expectStopping("after main's duplicate cancellation");
    await cancelled("ch-design");
    expect(await stop.isHidden() && await mood.getAttribute("data-mood") === "idle", "bots-208 #1: design's own cancellation must hide Stop and set idle");
  });
  await stageB2Case(page, baseUrl, "bots-208 #1: Stop works again after a cancellation before streaming", async () => {
    await startHeldSend();
    await stop.click();
    await page.waitForFunction(() => (window.__TEST_STATE__.cancelCalls?.length || 0) === 1);
    await page.evaluate(() => window.__TEST_STATE__.pendingSend.reject("turn_cancelled"));
    await stop.waitFor({ state: "hidden" });
    await startHeldSend();
    expect(await stop.isEnabled(), "bots-208 #1: cancelling before streaming without a delta must not disable Stop on the next send");
  });
}

async function checkBotsV3Phase1(page, baseUrl) {
  const frames = () => page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));

  await stageB2Case(page, baseUrl, "room becomes busy during rewind confirmation", async () => {
    await page.locator('#transcript-items .bots-msg[data-seq="2"] .bots-msg-rewind-btn').click();
    const panel = page.locator("#room-rewind-panel");
    await panel.waitFor();
    await page.evaluate(() => {
      window.__TEST_STATE__.rewindGate = () => { throw "channel_busy"; };
    });
    await page.click("#btn-confirm-rewind");
    await panel.waitFor({ state: "hidden" });
    const notice = (await page.locator("#last-compile-info").innerText()).trim();
    expect(
      notice.includes("대화") && notice.includes("승인 대기") && notice.includes("되감") && !notice.includes("삭제"),
      `channel_busy on rewind must explain when to rewind: ${notice}`,
    );
  }, "&v3-phase1");

  await stageB2Case(page, baseUrl, "v3 phase 1: #6D persisted saved_memory_seqs, #6C usage rollup, #3 fork/rewind/undo/edit-resend, #5 ACP bot", async () => {
    await page.evaluate(() => sessionStorage.removeItem("bots_v3_saved_memory"));
    await page.waitForFunction(() => window.__BOTS_DEBUG__, null, { timeout: slow(3000) });

    // 1. Pillar #6C: priced, unpriced and empty usage, without relying on hover.
    expect(await page.locator("#room-usage-rollup").isHidden(), "usage starts folded");
    await page.press("#room-details > summary", "Enter");
    const rollupPill = page.locator("#room-usage-rollup");
    await rollupPill.waitFor({ state: "visible" });
    const mainRollupText = (await rollupPill.textContent()).trim();
    assert(
      mainRollupText.startsWith("1,500 토큰 · 약 $0.04 (+미집계 1건)"),
      `#6C priced rollup mismatch: got ${JSON.stringify(mainRollupText)}`,
    );
    assert(
      mainRollupText.includes("기획봇") && mainRollupText.includes("디자이너") && mainRollupText.includes("캐시"),
      `#6C visible per-bot breakdown missing: ${JSON.stringify(mainRollupText)}`,
    );

    // Switch to ch-design (all turns unpriced -> NEVER "$0.00"!)
    await page.locator('.bots-channel-btn[data-channel-id="ch-design"]').click();
    await page.locator('#transcript-items .bots-msg[data-seq="5"]').waitFor();
    const designRollupText = (await rollupPill.textContent()).trim();
    assert(
      designRollupText.startsWith("500 토큰 · 비용 미집계") && !designRollupText.includes("$0.00"),
      `#6C unpriced rollup mismatch (must never say $0.00): got ${JSON.stringify(designRollupText)}`,
    );

    // Switch to empty-usage room (0 turns -> hidden)
    await page.locator('.bots-channel-btn[data-channel-id="ch-empty-usage"]').click();
    await page.waitForFunction(() => document.getElementById("room-usage-rollup").hidden === true);

    // 2. Pillar #6D: Per-Channel Persisted saved_memory_seqs (no collision on seq 5 + survives reload)
    await page.locator('.bots-channel-btn[data-channel-id="ch-main"]').click();
    const mainSaveBtn = page.locator('#transcript-items .bots-msg[data-seq="5"] .bots-btn-memory-save');
    await mainSaveBtn.waitFor({ state: "visible" });
    assert((await mainSaveBtn.textContent()).trim() === "기획봇 기억에 추가", "ch-main seq 5 must start unsaved");
    await mainSaveBtn.click();
    await page.waitForFunction(() => {
      const btn = document.querySelector('#transcript-items .bots-msg[data-seq="5"] .bots-btn-memory-save');
      return btn?.dataset.saved === "true" && btn.disabled === true;
    });
    assert((await mainSaveBtn.textContent()).trim() === "기획봇 기억에 저장됨", "ch-main seq 5 must transition to 기억에 저장됨");
    const lastMemCall = await page.evaluate(() => window.__TEST_STATE__.appendMemoryCalls.at(-1));
    assert(lastMemCall?.channel_id === "ch-main" && lastMemCall?.source_seq === 5, `bots_append_memory must pass channel_id: ${JSON.stringify(lastMemCall)}`);

    // Switch to ch-design (also has seq 5!) — must NOT collide with ch-main seq 5
    await page.locator('.bots-channel-btn[data-channel-id="ch-design"]').click();
    const designSaveBtn = page.locator('#transcript-items .bots-msg[data-seq="5"] .bots-btn-memory-save');
    await designSaveBtn.waitFor({ state: "visible" });
    assert((await designSaveBtn.textContent()).trim() === "디자이너 기억에 추가" && await designSaveBtn.isEnabled(), "ch-design seq 5 must NOT collide with ch-main seq 5");

    // Reload window -> ch-main seq 5 must STILL be saved while ch-design seq 5 remains unsaved
    await page.reload({ waitUntil: "networkidle" });
    await page.waitForFunction(() => window.__BOTS_DEBUG__, null, { timeout: slow(3000) });
    const reloadedMainBtn = page.locator('#transcript-items .bots-msg[data-seq="5"] .bots-btn-memory-save');
    await reloadedMainBtn.waitFor({ state: "visible" });
    assert((await reloadedMainBtn.textContent()).trim() === "기획봇 기억에 저장됨" && await reloadedMainBtn.isDisabled(), "#6D saved_memory_seqs must survive window reload");
    await page.locator('.bots-channel-btn[data-channel-id="ch-design"]').click();
    await designSaveBtn.waitFor({ state: "visible" });
    assert((await designSaveBtn.textContent()).trim() === "디자이너 기억에 추가", "after reload, ch-design seq 5 must still remain unsaved");

    // 3. Pillar #3: 1-click Fork -> #room-fork-badge -> source room stays intact
    await page.locator('.bots-channel-btn[data-channel-id="ch-main"]').click();
    await page.locator('#transcript-items .bots-msg[data-seq="5"]').waitFor();
    const msg2ForkBtn = page.locator('#transcript-items .bots-msg[data-seq="2"] .bots-msg-fork-btn');
    await msg2ForkBtn.click();
    await page.waitForFunction(() => !document.getElementById("room-fork-badge").hidden);
    const forkBadgeText = (await page.locator("#room-fork-badge").textContent()).trim();
    assert(forkBadgeText === "#ch-main에서 분기됨", `expected fork badge #ch-main에서 분기됨, got ${JSON.stringify(forkBadgeText)}`);
    const forkedSeqs = await page.locator("#transcript-items .bots-msg").evaluateAll((els) => els.map((el) => Number(el.dataset.seq)));
    assert(JSON.stringify(forkedSeqs) === JSON.stringify([1, 2]), `forked room must keep only seq <= 2: ${JSON.stringify(forkedSeqs)}`);
    const forkCall = await page.evaluate(() => window.__TEST_STATE__.forkCalls.at(-1));
    assert(forkCall?.hand === "person" && forkCall?.source_channel_id === "ch-main" && forkCall?.up_to_seq === 2, `fork call mismatch: ${JSON.stringify(forkCall)}`);

    // Clicking #room-fork-badge returns to ch-main with all 5 messages intact
    await page.locator("#room-fork-badge").click();
    await page.locator('#transcript-items .bots-msg[data-seq="5"]').waitFor();
    const sourceSeqs = await page.locator("#transcript-items .bots-msg").evaluateAll((els) => els.map((el) => Number(el.dataset.seq)));
    assert(sourceSeqs.length === 5 && sourceSeqs[4] === 5, `source room must stay intact after fork: ${JSON.stringify(sourceSeqs)}`);

    // 4. Pillar #3: Rewind confirmation -> trims trailing -> Undo Rewind restores
    await page.locator('#transcript-items .bots-msg[data-seq="2"] .bots-msg-rewind-btn').click();
    await page.locator("#room-rewind-panel").waitFor({ state: "visible" });
    assert((await page.locator("#room-rewind-desc").textContent()).includes("3개"), "rewind confirm must count trailing 3 messages");
    await page.click("#btn-confirm-rewind");
    await page.locator("#room-rewind-panel").waitFor({ state: "hidden" });
    await page.locator("#room-undo-rewind-bar").waitFor({ state: "visible" });
    await frames();
    const rewoundSeqs = await page.locator("#transcript-items .bots-msg").evaluateAll((els) => els.map((el) => Number(el.dataset.seq)));
    assert(JSON.stringify(rewoundSeqs) === JSON.stringify([1, 2]), `rewind must trim trailing messages > 2: ${JSON.stringify(rewoundSeqs)}`);
    assert((await page.locator("#btn-undo-rewind").textContent()).trim() === "되돌리기 취소", "undo rewind button label mismatch");

    await page.click("#btn-undo-rewind");
    await page.locator("#room-undo-rewind-bar").waitFor({ state: "hidden" });
    await page.locator('#transcript-items .bots-msg[data-seq="5"]').waitFor();
    const restoredSeqs = await page.locator("#transcript-items .bots-msg").evaluateAll((els) => els.map((el) => Number(el.dataset.seq)));
    assert(restoredSeqs.length === 5 && restoredSeqs[4] === 5, `undo rewind must restore all 5 messages: ${JSON.stringify(restoredSeqs)}`);

    // 5. Pillar #3: Inline Human Edit & Resend (Fork-and-Send AND Rewind-and-Send)
    const msg3EditBtn = page.locator('#transcript-items .bots-msg[data-seq="3"] .bots-msg-edit-btn');
    await msg3EditBtn.click();
    const editBox = page.locator('#transcript-items .bots-msg[data-seq="3"] .bots-msg-edit-box');
    await editBox.waitFor({ state: "visible" });
    const editInput = editBox.locator(".bots-msg-edit-input");
    assert((await editInput.inputValue()) === "세 번째 사람 질문", `inline edit must pre-fill original text, got ${JSON.stringify(await editInput.inputValue())}`);
    await editInput.fill("수정해서 새 방으로");
    await editBox.locator(".bots-msg-edit-fork-send").click();
    await page.waitForFunction(() => {
      const badge = document.getElementById("room-fork-badge");
      return badge && !badge.hidden && window.__TEST_STATE__.lastSendArgs?.text === "수정해서 새 방으로";
    });
    const forkSendTexts = await page.locator("#transcript-items .bots-msg-text").allTextContents();
    assert(
      forkSendTexts.some((t) => t.includes("수정해서 새 방으로")) && !forkSendTexts.some((t) => t.includes("세 번째 사람 질문")),
      `fork-and-send must fork up to prevSeq (2) and send edited text: ${JSON.stringify(forkSendTexts)}`,
    );

    // Switch back to ch-main and test Rewind-and-Send on seq 3
    await page.locator("#room-fork-badge").click();
    await page.locator('#transcript-items .bots-msg[data-seq="5"]').waitFor();
    await page.locator('#transcript-items .bots-msg[data-seq="3"] .bots-msg-edit-btn').click();
    await editBox.waitFor({ state: "visible" });
    await editInput.fill("수정해서 이 방에서 다시");
    await editBox.locator(".bots-msg-edit-rewind-send").click();
    await page.waitForFunction(() => {
      return window.__TEST_STATE__.lastSendArgs?.text === "수정해서 이 방에서 다시"
        && !document.querySelector('#transcript-items .bots-msg[data-seq="5"]');
    });
    const rewindSendTexts = await page.locator("#transcript-items .bots-msg-text").allTextContents();
    assert(
      rewindSendTexts.some((t) => t.includes("수정해서 이 방에서 다시")) && !rewindSendTexts.some((t) => t.includes("다섯 번째")),
      `rewind-and-send must trim seq >= 3 and resend edited text: ${JSON.stringify(rewindSendTexts)}`,
    );

    // 6. Pillar #5: ACP Bot Creation from External Providers + Bot Modal + [data-provider="acp"] live dots
    await openCard(page);
    await page.click("#inspector-tab-shared");
    const openCodeRow = page.locator('#shared-external-list li', { hasText: "OpenCode" });
    await openCodeRow.waitFor({ state: "visible" });
    await openCodeRow.locator(".bots-external-create-btn").click();
    await page.locator("#bot-modal").waitFor({ state: "visible" });
    assert(await page.inputValue("#form-provider") === "acp", "Create bot from OpenCode must pre-select acp provider");
    assert(await page.locator("#form-acp-agent-field").isVisible(), "ACP agent selector must show when provider=acp");
    assert(await page.inputValue("#form-acp-agent") === "opencode", "ACP agent selector must pre-select opencode");
    assert(await page.locator("#form-account-field").isHidden(), "account selector must hide when provider=acp");

    await page.selectOption("#form-acp-agent", "gemini");
    await page.fill("#form-bot-name", "제미니 ACP");
    await page.fill("#form-bot-summary", "ACP CLI로 동작하는 봇");
    await page.click("#btn-submit-bot");
    await page.locator("#bot-modal").waitFor({ state: "hidden" });

    const createdAcp = await page.evaluate(() => window.__TEST_STATE__.createdPayloads.at(-1));
    assert(
      createdAcp?.binding?.provider === "acp" && createdAcp?.binding?.acp_agent_id === "gemini",
      `ACP bot creation payload mismatch: ${JSON.stringify(createdAcp)}`,
    );
    assert((await page.locator("#active-bot-wire").textContent()).trim() === "ACP", "the card must display the ACP badge");
    assert((await page.locator("#active-bot-account").innerText()).endsWith("Gemini"), "the card must display the selected ACP agent label");

    // Emit live turn_streaming for the newly created ACP bot and check [data-provider="acp"] styling + 3 dots
    await page.evaluate((botId) => {
      window.__TEST_STATE__.deltaListener({
        kind: "turn_streaming",
        channel_id: "ch-main",
        bot_id: botId,
        mood: "working",
        live_text: "ACP 스트리밍 중",
      });
    }, createdAcp.id);
    await page.waitForFunction(() => document.querySelector('#live-stream-banner [data-provider="acp"]') !== null);
    const acpDotCount = await page.locator('#live-stream-banner [data-provider="acp"] .bots-typing-dot').count();
    assert(acpDotCount === 3, `expected 3 ACP live dots, got ${acpDotCount}`);
    await page.evaluate((botId) => {
      window.__TEST_STATE__.deltaListener({ kind: "turn_cancelled", channel_id: "ch-main", bot_id: botId, mood: "idle" });
    }, createdAcp.id);

    await page.evaluate(() => sessionStorage.removeItem("bots_v3_saved_memory"));
  }, "&v3-phase1");
}

async function checkBotsV3Phase2(page, baseUrl) {
  const frames = () => page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));

  await stageB2Case(page, baseUrl, "IDE handoff: a new send clears only the previous request in this room", async () => {
    const notice = page.locator("#last-compile-info");
    await page.locator('#transcript-items .bots-msg[data-seq="5"] .bots-btn-ide-handoff').click();
    await notice.filter({ hasText: "IDE" }).waitFor();
    await page.locator("#composer-input").fill("다음 질문");
    assert((await notice.textContent()).includes("IDE"), "typing must not clear the IDE request");
    await notice.evaluate((node) => {
      node.append("다른 알림");
      window.__TEST_STATE__.sendStreamOnly = true;
    });
    await page.locator("#btn-send").click();
    await page.waitForFunction(() => Boolean(window.__TEST_STATE__.pendingSend));
    const duringSend = await notice.textContent();
    await page.evaluate(() => window.__TEST_STATE__.pendingSend.resolve());
    assert(duringSend === "다른 알림", `only the unrelated notice should remain during the send: ${duringSend}`);
  }, "&v3-phase1");

  await stageB2Case(page, baseUrl, "IDE handoff reports refusal and keeps notices in their own room", async () => {
    const send = page.locator('#transcript-items .bots-msg[data-seq="5"] .bots-btn-ide-handoff');
    const notice = page.locator("#last-compile-info");
    await page.evaluate(() => {
      const state = window.__TEST_STATE__;
      state.handoffGate = new Promise((_, reject) => { state.rejectHandoff = () => reject("handoff_emit_failed: window unavailable"); });
    });
    await send.click();
    await page.waitForFunction(() => window.__TEST_STATE__.handoffCalls?.length === 1);
    await page.evaluate(() => window.__TEST_STATE__.rejectHandoff());
    await frames();
    expect((await notice.textContent()) === GENERIC_FAILURE && await send.isEnabled() && !(await send.getAttribute("data-handed-off")),
      "a failed IDE request must show a safe generic error and allow retry, not report a send");
    await send.click();
    await page.locator('.bots-btn-ide-handoff[data-handed-off="true"]').waitFor();
    expect((await notice.textContent()).includes("IDE"), "a retry in the original room must show its request");
    await page.evaluate(() => {
      const state = window.__TEST_STATE__;
      state.handoffGate = new Promise((resolve) => { state.releaseHandoff = resolve; });
    });
    await send.click();
    await page.waitForFunction(() => window.__TEST_STATE__.handoffCalls?.length === 3);
    await page.locator('.bots-channel-btn[data-channel-id="ch-design"]').click();
    expect(!(await notice.textContent()).includes("IDE"), "a completed handoff notice must not follow a room switch");
    await page.evaluate(() => window.__TEST_STATE__.releaseHandoff());
    await frames();
    expect(!(await notice.textContent()).includes("IDE") && !(await send.getAttribute("data-handed-off")),
      "a late handoff must not mark a different room's card with the same sequence or replace its notice");
  }, "&v3-phase1");

  await stageB2Case(page, baseUrl, "v3 phase 2: #1 backup failover, #2 paste/drop/thumbs, #4 IDE handoff & vault picker, #6A/B snapshot rehydrate", async () => {
    await page.waitForFunction(() => window.__BOTS_DEBUG__, null, { timeout: slow(3000) });

    // 1. Pillar #1: Backup account opt-in selector in #bot-modal + account_failover delta
    await page.click("#btn-new-bot");
    await page.locator("#bot-modal").waitFor({ state: "visible" });
    await page.selectOption("#form-provider", "claude");
    await page.locator("#bot-backup-accounts-wrap").waitFor({ state: "visible" });
    const backupCheckboxes = page.locator('#bot-backup-accounts-list input[type="checkbox"]');
    expect(await backupCheckboxes.count() === 2, `expected 2 backup account candidates excluding primary, got ${await backupCheckboxes.count()}`);
    await backupCheckboxes.first().check();
    await page.fill("#form-bot-name", "백업 봇");
    await page.fill("#form-bot-summary", "한도 전환 테스트");
    await page.click("#btn-submit-bot");
    await page.locator("#bot-modal").waitFor({ state: "hidden" });

    const createdBackupBot = await page.evaluate(() => window.__TEST_STATE__.createdPayloads.at(-1));
    assert(
      Array.isArray(createdBackupBot?.binding?.backup_account_ids) && createdBackupBot.binding.backup_account_ids.length === 1 && createdBackupBot.binding.backup_account_ids[0] === "profile-c2",
      `backup_account_ids mismatch: ${JSON.stringify(createdBackupBot?.binding)}`,
    );

    // Non-claude/codex provider (antigravity) must hide backup account wrap
    await page.click("#btn-new-bot");
    await page.selectOption("#form-provider", "antigravity");
    expect(await page.locator("#bot-backup-accounts-wrap").isHidden(), "backup account selector must hide for antigravity");
    await page.click("#btn-cancel-modal");
    await page.click("#btn-bot-discard-close");
    await page.locator("#bot-modal").waitFor({ state: "hidden" });

    // account_failover delta notice
    await page.evaluate(() => {
      window.__TEST_STATE__.deltaListener({
        kind: "account_failover",
        bot_id: "bot-research",
        channel_id: "ch-main",
        from_account: "a",
        to_account: "b",
      });
    });
    await page.waitForFunction(() => document.getElementById("last-compile-info").textContent.includes("계정 전환됨: a → b"));

    // 2. Pillar #2: Cmd+V clipboard image paste + thumbnail preview + drag-drop + human bubble image thumb
    await page.evaluate(() => {
      const input = document.getElementById("composer-input");
      const dt = new DataTransfer();
      const pngBytes = new Uint8Array([137, 80, 78, 71, 13, 10, 26, 10]);
      dt.items.add(new File([pngBytes], "clip.png", { type: "image/png" }));
      const ev = new ClipboardEvent("paste", { clipboardData: dt, bubbles: true, cancelable: true });
      input.dispatchEvent(ev);
    });
    await page.locator("#composer-attachments .bots-attachment-chip.is-image").first().waitFor({ state: "visible" });
    await page.waitForFunction(() => {
      const img = document.querySelector("#composer-attachments .bots-attachment-chip.is-image .bots-attachment-thumb");
      return img && img.getAttribute("src")?.startsWith("data:image/png;base64,");
    });
    const pasteChipText = (await page.locator("#composer-attachments .bots-attachment-chip.is-image").first().textContent()) || "";
    assert(pasteChipText.includes("320×180"), `pasted image chip must show dimensions 320×180, got ${JSON.stringify(pasteChipText)}`);

    // Native Tauri OS drag-drop (tauri://drag-enter / tauri://drag-drop) scoped strictly to the bots WebviewWindow
    const dragTargets = await page.evaluate(() => ({
      enter: window.__TEST_STATE__.dragEnterOpts?.target,
      leave: window.__TEST_STATE__.dragLeaveOpts?.target,
      drop: window.__TEST_STATE__.dragDropOpts?.target,
    }));
    const isBotsWebviewTarget = (t) => t?.kind === "WebviewWindow" && t?.label === "bots";
    expect(
      isBotsWebviewTarget(dragTargets.enter) && isBotsWebviewTarget(dragTargets.leave) && isBotsWebviewTarget(dragTargets.drop),
      `tauri drag-drop listeners must target WebviewWindow "bots" only, got ${JSON.stringify(dragTargets)}`,
    );
    await page.evaluate(() => {
      window.__TEST_STATE__.dragEnterListener?.({ payload: { paths: ["/Users/dev/acme/notes.txt"] } });
    });
    expect(await page.locator("#composer-form.is-dragover").count() === 1, "tauri://drag-enter must highlight .bots-composer with .is-dragover");
    await page.evaluate(() => {
      window.__TEST_STATE__.dragDropListener?.({ payload: { paths: ["/Users/dev/acme/notes.txt"] } });
    });
    await page.waitForFunction(() => document.querySelectorAll("#composer-attachments .bots-attachment-chip").length === 2);
    expect(await page.locator("#composer-form.is-dragover").count() === 0, "tauri://drag-drop must clear .is-dragover");

    // 3. Pillar #4: Vault picker (#btn-attach-vault) attaching [[wiki/...]] chip + 1-click IDE handoff
    await page.click("#btn-attach-vault");
    await page.locator("#vault-picker-popover").waitFor({ state: "visible" });
    await page.fill("#vault-search-input", "architecture");
    const vaultMatch = page.locator('#vault-search-results .bots-vault-result[data-vault-slug="wiki/architecture"]');
    await vaultMatch.waitFor({ state: "visible" });
    await vaultMatch.click();
    await page.locator("#vault-picker-popover").waitFor({ state: "hidden" });
    await page.locator('#composer-attachments .bots-vault-chip[data-vault-slug="wiki/architecture"]').waitFor({ state: "visible" });

    await page.fill("#composer-input", "스크린샷과 볼트 참고 확인");
    await page.click("#btn-send");
    await page.waitForFunction(() => window.__TEST_STATE__.lastSendArgs?.text?.includes("스크린샷과 볼트 참고 확인"));
    const sentInfo = await page.evaluate(() => ({
      text: window.__TEST_STATE__.lastSendArgs.text,
      attachments: window.__TEST_STATE__.lastSendArgs.attachments,
    }));
    assert(sentInfo.text.startsWith("[[wiki/architecture]]\n"), `sent message must prepend [[wiki/architecture]]: ${JSON.stringify(sentInfo.text)}`);
    assert(sentInfo.attachments?.length === 2 && sentInfo.attachments[0]?.is_image === true, `sent attachments must preserve image metadata: ${JSON.stringify(sentInfo.attachments)}`);

    // Human bubble must render image thumbnail from bots_read_attachment_preview
    const msgThumb = page.locator(".bots-msg-me .bots-msg-attachments .bots-msg-attachment-chip.is-image .bots-attachment-thumb").first();
    await msgThumb.waitFor({ state: "visible" });
    await page.waitForFunction(() => {
      const img = document.querySelector(".bots-msg-me .bots-msg-attachments .bots-msg-attachment-chip.is-image .bots-attachment-thumb");
      return img && img.getAttribute("src")?.startsWith("data:image/png;base64,");
    });

    // 1-click IDE handoff on seq 5 conclusion card (explicit resend allowed for ide_draft, guarded while in-flight)
    const handoffBtn = page.locator('#transcript-items .bots-msg[data-seq="5"] .bots-btn-ide-handoff');
    await handoffBtn.waitFor({ state: "visible" });
    assert((await handoffBtn.textContent()).trim() === "IDE에 초안 보내기", "the handoff requests a draft, not task execution");
    assert((await handoffBtn.getAttribute("type")) === "button", "IDE handoff button must have type=button");
    await handoffBtn.click();
    await page.waitForFunction(() => {
      const btn = document.querySelector('#transcript-items .bots-msg[data-seq="5"] .bots-btn-ide-handoff');
      return btn?.dataset.handedOff === "true" && btn.disabled === false;
    });
    assert((await handoffBtn.textContent()).trim() === "IDE 초안 다시 보내기", "IDE handoff button must switch to IDE 초안 다시 보내기");
    const handoffCall = await page.evaluate(() => window.__TEST_STATE__.handoffCalls.at(-1));
    assert((await page.locator("#last-compile-info").textContent()) === `초안 요청을 보냈습니다. IDE에서 확인하세요: ${handoffCall.title}`,
      "Bots can only confirm sending the request, not whether the IDE accepted the draft");
    assert(
      handoffCall?.hand === "person" && handoffCall?.channel_id === "ch-main" && handoffCall?.source_seq === 5,
      `bots_handoff_to_ide args mismatch: ${JSON.stringify(handoffCall)}`,
    );

    await page.evaluate(() => {
      window.__TEST_STATE__.handoffGate = new Promise((r) => { window.__TEST_STATE__.releaseHandoff = r; });
    });
    await handoffBtn.click();
    await page.waitForFunction(() => {
      const btn = document.querySelector('#transcript-items .bots-msg[data-seq="5"] .bots-btn-ide-handoff');
      return btn?.disabled === true && btn.getAttribute("aria-busy") === "true";
    });
    await page.evaluate(() => window.__TEST_STATE__.releaseHandoff?.());
    await page.waitForFunction(() => {
      const btn = document.querySelector('#transcript-items .bots-msg[data-seq="5"] .bots-btn-ide-handoff');
      return btn?.disabled === false && !btn.hasAttribute("aria-busy") && (window.__TEST_STATE__.handoffCalls?.length || 0) === 2;
    });

    // 4. Pillar #6A/B: bots_active_turns_snapshot rehydrating live stream + discussion progress on visibility restore
    await page.evaluate(() => {
      window.__TEST_STATE__.activeTurnsSnapshot = {
        streams: [
          {
            bot_id: "bot-research",
            channel_id: "ch-main",
            mood: "working",
            activity: "writing_reply",
            activity_target: "ui/bots/bots.js",
            live_text: "백그라운드에서 이어서 쓰는 중",
          },
        ],
        discussion_progress: {
          discussion_phase: "rebuttal",
          discussion_completed: 1,
          discussion_total: 2,
          active_bot_ids: ["bot-research"],
        },
        pending_approvals: [],
        background_active: true,
      };
      Object.defineProperty(document, "hidden", { configurable: true, get: () => false });
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await page.locator("#live-stream-banner").getByText("백그라운드에서 이어서 쓰는 중").waitFor({ state: "visible" });
    await page.locator("#room-discussion-progress").waitFor({ state: "visible" });
    expect((await page.locator("#room-status-text").textContent()) === "", "the discussion's own line says what goes on, and nothing says it twice");

    // 4b. YOLO mode 1-click toggle (#btn-toggle-yolo), live sidebar badge, and modal sync (default OFF)
    await openCard(page, "bot-research");
    const yoloBtn = page.locator("#btn-toggle-yolo");
    await yoloBtn.waitFor({ state: "visible" });
    expect(await yoloBtn.getAttribute("aria-pressed") === "false", "YOLO toggle must default to off");
    await yoloBtn.click();
    await page.waitForFunction(() => document.getElementById("btn-toggle-yolo")?.getAttribute("aria-pressed") === "true");
    expect(await page.locator(".bots-item .bots-yolo-badge").count() >= 1, "sidebar bot item must render YOLO badge when enabled");
    expect(await page.locator("#transcript-items .bots-yolo-badge").count() === 0, "a bubble says who speaks, not how the bot is set");
    await page.click("#btn-edit-bot");
    await page.locator("#bot-modal:not([hidden])").waitFor({ state: "visible" });
    expect(await page.locator("#form-yolo").isChecked(), "modal #form-yolo must reflect enabled YOLO state");
    await page.click("#btn-cancel-modal");
    await page.locator("#bot-modal").waitFor({ state: "hidden" });
    await yoloBtn.click();
    await page.waitForFunction(() => document.getElementById("btn-toggle-yolo")?.getAttribute("aria-pressed") === "false");
    expect(await page.locator(".bots-item .bots-yolo-badge").count() === 0, "sidebar YOLO badge must disappear when disabled");

    // 5. Reduced motion + Dark/Light screenshots + English repaint check
    await page.emulateMedia({ reducedMotion: "reduce" });
    const reduced = await page.evaluate(() => ({
      composer: getComputedStyle(document.getElementById("composer-form")).transitionDuration,
      fold: getComputedStyle(document.getElementById("btn-fold-bots"), "::before").transitionDuration,
      handoff: getComputedStyle(document.querySelector(".bots-btn-ide-handoff")).transitionDuration,
    }));
    expect(
      reduced.composer === "0s" && reduced.fold === "0s" && reduced.handoff === "0s",
      `reduced motion must disable Phase 2 transitions: ${JSON.stringify(reduced)}`,
    );
    await page.emulateMedia({ reducedMotion: "no-preference" });

    await page.screenshot({ path: join(SCREENSHOT_DIR, "bots-v3-phase2-dark.png"), fullPage: false });
    await page.evaluate(() => {
      window.__TEST_STATE__.settings.theme = "light";
      window.__TEST_STATE__.settingsListener?.({ payload: { keys: ["theme"] } });
    });
    await page.waitForFunction(() => document.documentElement.dataset.theme === "light");
    await page.screenshot({ path: join(SCREENSHOT_DIR, "bots-v3-phase2-light.png"), fullPage: false });

    await page.evaluate(() => {
      window.__TEST_STATE__.settings.locale = "en";
      window.__TEST_STATE__.settingsListener?.({ payload: { keys: ["locale"] } });
    });
    await page.waitForFunction(() => document.documentElement.lang === "en");
    expect(await page.locator("#room-discussion-progress-text").textContent() === "Reconciling views · 1/2", "en repaint for the discussion's line");
    expect((await page.locator("#btn-attach-vault span").textContent()).trim() === "Vault ref", "en repaint for #btn-attach-vault");

    // Background settles -> snapshot clears the discussion's line on focus
    await pause(page, 140);
    await page.evaluate(() => {
      window.__TEST_STATE__.activeTurnsSnapshot = {
        streams: [],
        discussion_progress: null,
        pending_approvals: [],
        background_active: false,
      };
      window.dispatchEvent(new Event("focus"));
    });
    await page.locator("#room-discussion-progress").waitFor({ state: "hidden" });
    await frames();
  }, "&v3-phase1&v3-phase2");
}

async function checkBots210Fixes(page, baseUrl) {
  const frames = () => page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));

  await stageB2Case(page, baseUrl, "210: per-room draft isolation, deletion cleanup, and async leakage", async () => {
    const composer = page.locator("#composer-input");
    const chMain = page.locator('.bots-channel-btn[data-channel-id="ch-main"]');
    const chDesign = page.locator('.bots-channel-btn[data-channel-id="ch-design"]');

    await page.evaluate(() => {
      window.__TEST_STATE__.pickedFiles = [
        { path: "/Users/dev/acme/src/a.js", display_path: "src/a.js", line_start: null, line_end: null, byte_len: 120, truncated: false },
      ];
    });
    await composer.fill("A방 초안");
    await page.click("#btn-attach-files");
    await page.locator("#composer-attachments .bots-attachment-chip").first().waitFor({ state: "visible" });
    await page.click("#btn-attach-vault");
    await page.locator('#vault-search-results .bots-vault-result[data-vault-slug="wiki/architecture"]').click();
    await page.locator('#composer-attachments .bots-vault-chip[data-vault-slug="wiki/architecture"]').waitFor({ state: "visible" });

    // Switch to Room B: must start empty with no cross-room leakage
    await chDesign.click();
    await page.locator('#transcript-items .bots-msg[data-seq="5"]').waitFor();
    expect(await composer.inputValue() === "", "switching to ch-design must not leak ch-main text");
    expect(await page.locator("#composer-attachments .bots-attachment-chip").count() === 0, "switching to ch-design must not leak ch-main file attachments");
    expect(await page.locator("#composer-attachments .bots-vault-chip").count() === 0, "switching to ch-design must not leak ch-main vault notes");

    // Compose in Room B, switch back to Room A, then back to Room B
    await composer.fill("B방 초안");
    await page.evaluate(() => {
      const input = document.getElementById("composer-input");
      const dt = new DataTransfer();
      dt.items.add(new File([new Uint8Array([137, 80, 78, 71])], "b.png", { type: "image/png" }));
      input.dispatchEvent(new ClipboardEvent("paste", { clipboardData: dt, bubbles: true, cancelable: true }));
    });
    await page.locator("#composer-attachments .bots-attachment-chip.is-image").first().waitFor({ state: "visible" });

    await chMain.click();
    await page.locator('#transcript-items .bots-msg[data-seq="5"]').waitFor();
    expect(await composer.inputValue() === "A방 초안", "switching back to ch-main must restore its text draft");
    expect(await page.locator("#composer-attachments .bots-attachment-chip").count() === 1, "switching back to ch-main must restore its file attachment");
    expect(await page.locator('#composer-attachments .bots-vault-chip[data-vault-slug="wiki/architecture"]').count() === 1, "switching back to ch-main must restore its vault note");

    await chDesign.click();
    expect(await composer.inputValue() === "B방 초안", "switching back to ch-design must restore its text draft");
    expect(await page.locator("#composer-attachments .bots-attachment-chip.is-image").count() === 1, "switching back to ch-design must restore its pasted image");

    // Delete active room ch-design: fallback ch-main must NOT receive ch-design draft, and ch-main's own draft survives
    await page.click("#btn-room-settings");
    await page.click("#btn-room-modal-delete");
    await page.click("#btn-room-confirm-delete");
    await page.locator("#room-modal").waitFor({ state: "hidden" });
    await page.waitForFunction(() => document.querySelector('.bots-channel-btn[data-channel-id="ch-main"][aria-current="true"]') !== null);
    expect(await composer.inputValue() === "A방 초안", "deleting ch-design must preserve ch-main's draft");
    expect(await page.locator("#composer-attachments .bots-attachment-chip").count() === 1, "deleting ch-design must preserve ch-main's file attachment");

    // Async leakage: pick files, paste image, drop files, and vault search gated across room switch
    const chEmpty = page.locator('.bots-channel-btn[data-channel-id="ch-empty-usage"]');
    await composer.fill("");
    await page.locator("#composer-attachments .bots-attachment-remove").first().click();
    await page.locator("#composer-attachments .bots-attachment-remove").first().click();

    await page.evaluate(() => {
      window.__TEST_STATE__.pickedFiles = [
        { path: "/Users/dev/acme/src/late.js", display_path: "src/late.js", line_start: null, line_end: null, byte_len: 90, truncated: false },
      ];
      window.__TEST_STATE__.pickFilesGate = new Promise((r) => { window.__TEST_STATE__.releasePickFiles = r; });
      window.__TEST_STATE__.dropFilesGate = new Promise((r) => { window.__TEST_STATE__.releaseDropFiles = r; });
      window.__TEST_STATE__.vaultSearchGate = new Promise((r) => { window.__TEST_STATE__.releaseVaultSearch = r; });
    });

    await page.click("#btn-attach-files");
    await page.evaluate(() => {
      window.__TEST_STATE__.dragDropListener?.({ payload: { paths: ["/Users/dev/acme/src/dropped.txt"] } });
    });
    await page.click("#btn-attach-vault");
    await page.fill("#vault-search-input", "security");

    // Switch to ch-empty-usage BEFORE async operations resolve
    await chEmpty.click();
    await page.waitForFunction(() => document.querySelector('.bots-channel-btn[data-channel-id="ch-empty-usage"][aria-current="true"]') !== null);
    await page.evaluate(() => {
      window.__TEST_STATE__.releasePickFiles?.();
      window.__TEST_STATE__.releaseDropFiles?.();
      window.__TEST_STATE__.releaseVaultSearch?.();
    });
    await frames();
    expect(await page.locator("#vault-picker-popover").isHidden(), "switching rooms must close vault picker and drop stale search results");
    expect(await page.locator("#composer-attachments .bots-attachment-chip").count() === 0, "async picked/dropped files from ch-main must not leak into ch-empty-usage");

    await chMain.click();
    await page.waitForFunction(() => document.querySelectorAll("#composer-attachments .bots-attachment-chip").length === 2);
  }, "&v3-phase1");

  await stageB2Case(page, baseUrl, "210: failed draft ownership, no attachment grafting, no stealing overrideText or @mention", async () => {
    const composer = page.locator("#composer-input");
    const send = page.locator("#btn-send");

    // 1. Pre-persist failure while user typed a different question in-flight must never graft failed attachments/notes
    await page.evaluate(() => {
      window.__TEST_STATE__.pickedFiles = [
        { path: "/Users/dev/acme/src/old.js", display_path: "src/old.js", line_start: null, line_end: null, byte_len: 50, truncated: false },
      ];
      window.__TEST_STATE__.holdSendForBot = "bot-research";
    });
    await page.click("#btn-attach-files");
    await page.locator("#composer-attachments .bots-attachment-chip").first().waitFor({ state: "visible" });
    await page.click("#btn-attach-vault");
    await page.locator('#vault-search-results .bots-vault-result[data-vault-slug="wiki/architecture"]').click();
    await composer.fill("실패할 원래 질문");
    await send.click();
    await page.waitForFunction(() => Boolean(window.__TEST_STATE__.pendingSend));

    await composer.fill("새 질문만 보냅니다");
    await page.evaluate(() => window.__TEST_STATE__.pendingSend.reject(new Error("Pre-persist failure")));
    await page.locator("#btn-send:not([disabled])").waitFor();
    await frames();
    expect(await composer.inputValue() === "새 질문만 보냅니다", "failure must preserve exact new typed text");
    expect(await page.locator("#composer-attachments .bots-attachment-chip").count() === 0, "failed attachment must never be grafted onto a different new question");
    expect(await page.locator("#composer-attachments .bots-vault-chip").count() === 0, "failed vault note must never be grafted onto a different new question");

    // Sending the new question and switching bots must not resurrect the old failed draft
    await send.click();
    await page.locator("#btn-send:not([disabled])").waitFor();
    await page.locator('#bots-list .bots-item', { hasText: "디자이너" }).click();
    await page.locator('#bots-list .bots-item', { hasText: "기획봇" }).click();
    expect(await composer.inputValue() === "", "after sending new question, old failed draft must stay cleared");
    expect(await page.locator("#composer-attachments .bots-attachment-chip").count() === 0, "after sending new question, old failed attachments must not reappear");

    // 2. @mention mid-send calls selectBot internally without stealing draft or attachments
    await page.evaluate(() => {
      window.__TEST_STATE__.pickedFiles = [
        { path: "/Users/dev/acme/src/mention.js", display_path: "src/mention.js", line_start: null, line_end: null, byte_len: 80, truncated: false },
      ];
    });
    await page.click("#btn-attach-files");
    await composer.fill("@디자이너 검토 부탁");
    await send.click();
    await page.locator("#btn-send:not([disabled])").waitFor();
    const mentionSent = await page.evaluate(() => window.__TEST_STATE__.lastSendArgs);
    expect(mentionSent?.bot_id === "bot-reviewer" && mentionSent?.attachments?.length === 1, `@mention mid-send must send to tagged bot with attachments: ${JSON.stringify(mentionSent)}`);

    // 3. overrideText (edit & rewind-send) failure must not overwrite composer input
    await page.locator('#transcript-items .bots-msg[data-seq="3"] .bots-msg-edit-btn').click();
    const editBox = page.locator('#transcript-items .bots-msg[data-seq="3"] .bots-msg-edit-box');
    await editBox.waitFor({ state: "visible" });
    await composer.fill("작성 중이던 초안");
    await page.evaluate(() => { window.__TEST_STATE__.nextSendError = "override_send_failed"; });
    await editBox.locator(".bots-msg-edit-input").fill("수정 재전송 텍스트");
    await editBox.locator(".bots-msg-edit-rewind-send").click();
    await page.locator("#btn-send:not([disabled])").waitFor();
    await frames();
    expect(await composer.inputValue() === "작성 중이던 초안", "failed overrideText send must not steal or overwrite composer input");
    expect(await page.locator("#failed-turn-strip").isVisible() && (await page.locator("#failed-turn-strip").textContent()).includes("수정 재전송 텍스트"), "failed overrideText send with occupied composer must keep edited text recoverable in strip");
  }, "&v3-phase1");

  await stageB2Case(page, baseUrl, "210: queue blocks attachments and vault notes with notice while keeping text queue", async () => {
    const composer = page.locator("#composer-input");
    const send = page.locator("#btn-send");

    // Hold a turn so bot-research is busy and composer enters queue mode
    await page.evaluate(() => { window.__TEST_STATE__.holdSendForBot = "bot-research"; });
    await composer.fill("진행 중인 질문");
    await send.click();
    await page.waitForFunction(() => Boolean(window.__TEST_STATE__.pendingSend));

    await page.evaluate(() => {
      window.__TEST_STATE__.pickedFiles = [
        { path: "/Users/dev/acme/src/q.js", display_path: "src/q.js", line_start: null, line_end: null, byte_len: 40, truncated: false },
      ];
    });
    await page.click("#btn-attach-files");
    await page.locator("#composer-attachments .bots-attachment-chip").first().waitFor({ state: "visible" });
    await page.click("#btn-attach-vault");
    await page.locator('#vault-search-results .bots-vault-result[data-vault-slug="wiki/architecture"]').click();
    await composer.fill("첨부와 함께 대기 요청");
    await page.waitForFunction(() => document.getElementById("btn-send").dataset.mode === "queue");

    const beforeQueueCount = await page.evaluate(() => window.__TEST_STATE__.counts.bots_queue_enqueue || 0);
    await send.click();
    await frames();
    const afterQueueCount = await page.evaluate(() => window.__TEST_STATE__.counts.bots_queue_enqueue || 0);
    const notice = (await page.locator("#last-compile-info").textContent()).trim();
    expect(afterQueueCount === beforeQueueCount, "queuing with files or vault notes must block before invoking bots_queue_enqueue");
    expect(notice.length > 0 && !notice.includes("잠시 뒤에 다시 시도"), `queue block must show an actionable localized notice, got ${JSON.stringify(notice)}`);
    expect(await composer.inputValue() === "첨부와 함께 대기 요청", "blocked queue must retain composer text");
    expect(await page.locator("#composer-attachments .bots-attachment-chip").count() === 1, "blocked queue must retain file attachments");
    expect(await page.locator("#composer-attachments .bots-vault-chip").count() === 1, "blocked queue must retain vault notes");

    // Removing files and vault notes restores normal text queue
    await page.locator("#composer-attachments .bots-attachment-remove").first().click();
    await page.locator("#composer-attachments .bots-attachment-remove").first().click();
    await send.click();
    await page.waitForFunction((prev) => (window.__TEST_STATE__.counts.bots_queue_enqueue || 0) === prev + 1, beforeQueueCount);
    expect(await composer.inputValue() === "", "normal text queue after removing attachments must enqueue and clear text");
    await page.evaluate(() => window.__TEST_STATE__.pendingSend?.resolve());
    await page.locator("#btn-send:not([disabled])").waitFor();
  });

  await stageB2Case(page, baseUrl, "210: pre-persist refusal vs persisted retry, undo-rewind, attachment_too_large, attachment_retry_reselect, and ide handoff vault refs", async () => {
    const composer = page.locator("#composer-input");
    const send = page.locator("#btn-send");
    const info = page.locator("#last-compile-info");
    const strip = page.locator("#failed-turn-strip");
    const undoBar = page.locator("#room-undo-rewind-bar");

    // 1. Rewind room -> undo bar visible -> pre-persist attachment_too_large refusal must keep undo bar, restore draft, show actionable error, and NOT offer generic retry
    await page.locator('#transcript-items .bots-msg[data-seq="2"] .bots-msg-rewind-btn').click();
    await page.click("#btn-confirm-rewind");
    await undoBar.waitFor({ state: "visible" });

    await page.evaluate(() => {
      window.__TEST_STATE__.pickedFiles = [
        { path: "/Users/dev/acme/huge.bin", display_path: "huge.bin", line_start: null, line_end: null, byte_len: 900, truncated: false },
      ];
      window.__TEST_STATE__.nextSendError = "attachment_too_large";
    });
    await page.click("#btn-attach-files");
    await composer.fill("큰 첨부 질문");
    await send.click();
    await page.locator("#btn-send:not([disabled])").waitFor();
    await frames();

    const tooLargeText = (await info.textContent()).trim();
    expect(await strip.isHidden(), "pre-persist refusal must NOT offer generic retry with triggerSeq null");
    expect(await composer.inputValue() === "큰 첨부 질문", "pre-persist refusal must restore draft text");
    expect(await page.locator("#composer-attachments .bots-attachment-chip").count() === 1, "pre-persist refusal must restore attachment");
    expect(!tooLargeText.includes("잠시 뒤에 다시 시도") && tooLargeText.length > 0, `attachment_too_large must show actionable replace/remove notice, got ${JSON.stringify(tooLargeText)}`);
    expect(await undoBar.isVisible(), "undo rewind banner must remain visible until next actual human message saves");

    // Undo rewind still restores the messages cleanly
    await page.click("#btn-undo-rewind");
    await undoBar.waitFor({ state: "hidden" });
    await page.locator('#transcript-items .bots-msg[data-seq="5"]').waitFor();

    // Remove attachment and check unsent composerVaultNotes and earlier human discussion are NOT included in IDE handoff
    await page.locator("#composer-attachments .bots-attachment-remove").first().click();
    await page.click("#btn-attach-vault");
    await page.locator('#vault-search-results .bots-vault-result[data-vault-slug="wiki/security"]').click();
    await page.evaluate(() => {
      const at = Date.now();
      for (const message of [
        { seq: 80, channel_id: "ch-main", sender_id: "person", kind: "human", text: "[[wiki/old-human]] 이전 질문", reply_to_seq: null, created_at_ms: at },
        { seq: 81, channel_id: "ch-main", sender_id: "bot-research", kind: "bot", text: "[[wiki/old-bot]] 이전 답변", reply_to_seq: 80, created_at_ms: at + 1 },
        { seq: 82, channel_id: "ch-main", sender_id: "person", kind: "human", text: "[[wiki/architecture]] 현재 질문", reply_to_seq: 81, created_at_ms: at + 2 },
        {
          seq: 83,
          channel_id: "ch-main",
          sender_id: "bot-research",
          kind: "discussion_conclusion",
          text: "CONCLUSION: [[wiki/selected-note]] 결론\nDECISION: 결정 하나\nNEXT: 다음 확인",
          reply_to_seq: 82,
          created_at_ms: at + 3,
        },
      ]) {
        window.__TEST_STATE__.deltaListener?.({ kind: "turn_completed", channel_id: "ch-main", bot_id: "bot-research", message });
      }
    });
    await page.locator('#transcript-items .bots-msg[data-seq="83"] .bots-btn-ide-handoff').click();
    await page.waitForFunction(() => (window.__TEST_STATE__.handoffCalls?.length || 0) === 1);
    const handoffCall = await page.evaluate(() => window.__TEST_STATE__.handoffCalls.at(-1));
    expect(
      handoffCall.vault_notes?.includes("wiki/selected-note")
        && handoffCall.vault_notes?.includes("wiki/architecture")
        && !handoffCall.vault_notes?.includes("wiki/old-human")
        && !handoffCall.vault_notes?.includes("wiki/old-bot")
        && !handoffCall.vault_notes?.includes("wiki/security"),
      `IDE handoff must keep only selected answer + first human refs, got: ${JSON.stringify(handoffCall.vault_notes)}`,
    );
    await page.locator("#composer-attachments .bots-attachment-remove").first().click();

    // 2. Persisted turn failure retry targeted at actual human message seq (including reverse/async event order)
    await page.evaluate(() => {
      window.__TEST_STATE__.emitHumanDeltaOnSend = 801;
      window.__TEST_STATE__.emitTurnFailedOnSend = true;
      window.__TEST_STATE__.nextSendError = "execution_failed";
    });
    await composer.fill("저장 후 실패 질문 1");
    await send.click();
    await page.locator("#btn-send:not([disabled])").waitFor();
    await strip.waitFor({ state: "visible" });
    expect(await composer.inputValue() === "", "persisted human message must not restore draft");
    await strip.getByRole("button", { name: "다시 시도" }).click();
    await page.waitForFunction(() => (window.__TEST_STATE__.retryCalls?.length || 0) === 1);
    const retry1 = await page.evaluate(() => window.__TEST_STATE__.retryCalls.at(-1));
    expect(retry1.trigger_seq === 801, `persisted turn retry must target saved human seq 801, got ${JSON.stringify(retry1)}`);

    // Async ordering: human_message arrives (with stored [[note]] prefix), send rejects BEFORE turn_failed delta arrives
    await page.evaluate(() => {
      window.__TEST_STATE__.emitHumanDeltaOnSend = 802;
      window.__TEST_STATE__.emitTurnFailedOnSend = false;
      window.__TEST_STATE__.nextSendError = "execution_failed";
    });
    await page.click("#btn-attach-vault");
    await page.locator('#vault-search-results .bots-vault-result[data-vault-slug="wiki/architecture"]').click();
    await composer.fill("저장 후 실패 질문 2");
    await send.click();
    await page.locator("#btn-send:not([disabled])").waitFor();
    await strip.waitFor({ state: "visible" });

    // attachment_retry_reselect on retry: restores original human text (with [[note]] prefix) when composer is empty
    await page.evaluate(() => { window.__TEST_STATE__.nextRetryError = "attachment_retry_reselect"; });
    await strip.getByRole("button", { name: "다시 시도" }).click();
    await page.waitForFunction(() => (window.__TEST_STATE__.retryCalls?.length || 0) === 2);
    await frames();
    const retry2 = await page.evaluate(() => window.__TEST_STATE__.retryCalls.at(-1));
    expect(retry2.trigger_seq === 802, `async-ordered persisted turn retry must target 802, got ${JSON.stringify(retry2)}`);
    const retryReselectInfo = (await info.textContent()).trim();
    const stripReselectText = (await strip.textContent()).trim();
    expect(!retryReselectInfo.includes("잠시 뒤에 다시 시도"), `attachment_retry_reselect retry info must be actionable, got ${JSON.stringify(retryReselectInfo)}`);
    expect(!stripReselectText.includes("실행 중 오류가 발생했습니다") && stripReselectText.length > 0, `attachment_retry_reselect strip must explain reattach & resend, got ${JSON.stringify(stripReselectText)}`);
    expect(await strip.getByRole("button", { name: "다시 시도" }).count() === 0, "attachment_retry_reselect must not leave a broken retry loop button");
    expect(await composer.inputValue() === "[[wiki/architecture]]\n저장 후 실패 질문 2", "attachment_retry_reselect on empty composer must restore original text with [[note]] prefix");

    // Reattach button with a different draft (text + file + vault note) must refuse without invoking picker, preserve draft, keep failure, and regular Attach still works
    await composer.fill("새로 쓴 초안");
    await page.evaluate(() => {
      window.__TEST_STATE__.pickedFiles = [
        { path: "/Users/dev/acme/other.txt", display_path: "other.txt", line_start: null, line_end: null, byte_len: 16, truncated: false },
      ];
    });
    await page.click("#btn-attach-files");
    await page.locator("#composer-attachments .bots-attachment-chip").first().waitFor({ state: "visible" });
    await page.click("#btn-attach-vault");
    await page.locator('#vault-search-results .bots-vault-result[data-vault-slug="wiki/security"]').click();
    const picksBeforeRefusal = await page.evaluate(() => window.__TEST_STATE__.pickFilesCalls?.length || 0);
    await page.evaluate(() => {
      window.__TEST_STATE__.pickedFiles = [
        { path: "/Users/dev/acme/reattached.txt", display_path: "reattached.txt", line_start: null, line_end: null, byte_len: 32, truncated: false },
      ];
    });
    await strip.locator("button").first().click();
    await frames();
    expect((await page.evaluate(() => window.__TEST_STATE__.pickFilesCalls?.length || 0)) === picksBeforeRefusal, "reattach with a different draft must not invoke file picker");
    expect(await strip.isVisible(), "reattach refusal must keep failed-turn strip visible");
    expect(await composer.inputValue() === "새로 쓴 초안", "reattach refusal must preserve new draft text");
    expect(await page.locator("#composer-attachments .bots-attachment-chip").count() === 1, "reattach refusal must preserve existing file without grafting reattached file");
    expect(await page.locator("#composer-attachments .bots-vault-chip").count() === 1, "reattach refusal must preserve existing vault note");
    const refusalInfo = (await info.textContent()).trim();
    expect(refusalInfo.length > 0 && !refusalInfo.includes("잠시 뒤에 다시 시도"), `reattach refusal must show actionable notice, got ${JSON.stringify(refusalInfo)}`);

    // Clear new draft, test stale picker completion rejection when draft is edited while dialog open, then succeed on restored original
    await composer.fill("");
    await page.locator("#composer-attachments .bots-attachment-remove").first().click();
    await page.locator("#composer-attachments .bots-attachment-remove").first().click();
    await page.evaluate(() => {
      window.__TEST_STATE__.pickFilesGate = new Promise((r) => { window.__TEST_STATE__.releasePickFiles = r; });
    });
    await strip.locator("button").first().click();
    await page.waitForFunction(() => (window.__TEST_STATE__.pickFilesCalls?.length || 0) > 0 && window.__TEST_STATE__.releasePickFiles);
    await composer.fill("열린 동안 바꾼 초안");
    await page.evaluate(() => window.__TEST_STATE__.releasePickFiles?.());
    await frames();
    expect(await composer.inputValue() === "열린 동안 바꾼 초안", "stale reattach picker must preserve draft edited while dialog open");
    expect(await page.locator("#composer-attachments .bots-attachment-chip").count() === 0, "stale reattach picker must not graft file onto edited draft");
    expect(await strip.isVisible(), "stale reattach picker must keep failure strip visible");

    await composer.fill("");
    await strip.locator("button").first().click();
    await strip.waitFor({ state: "hidden" });
    expect(await composer.inputValue() === "[[wiki/architecture]]\n저장 후 실패 질문 2", "reattach from empty composer must restore original text with [[note]] prefix");
    expect(await page.locator("#composer-attachments .bots-attachment-chip").count() === 1, "reattach on original draft must stage the reselected file");
    await composer.fill("");
    await page.locator("#composer-attachments .bots-attachment-remove").first().click();

    // Retry targeting a bot message with no human parent must never restore bot text on attachment_retry_reselect
    await page.evaluate(() => {
      window.__TEST_STATE__.deltaListener?.({
        kind: "turn_completed",
        channel_id: "ch-main",
        bot_id: "bot-research",
        message: { seq: 899, channel_id: "ch-main", sender_id: "bot-research", kind: "bot", text: "복원되면 안 되는 봇 답변", reply_to_seq: null, created_at_ms: Date.now() },
      });
      window.__TEST_STATE__.deltaListener?.({
        kind: "turn_failed",
        channel_id: "ch-main",
        bot_id: "bot-research",
        mood: "failed",
        error_kind: "execution_failed",
        trigger_seq: 899,
      });
    });
    await strip.waitFor({ state: "visible" });
    await page.evaluate(() => { window.__TEST_STATE__.nextRetryError = "attachment_retry_reselect"; });
    await strip.getByRole("button", { name: "다시 시도" }).click();
    await page.waitForFunction(() => (window.__TEST_STATE__.retryCalls?.length || 0) === 3);
    await frames();
    expect(await composer.inputValue() === "", "attachment_retry_reselect without known human message must never restore bot text");
    const picksWithNoHuman = await page.evaluate(() => window.__TEST_STATE__.pickFilesCalls?.length || 0);
    await strip.locator("button").first().click();
    await frames();
    expect((await page.evaluate(() => window.__TEST_STATE__.pickFilesCalls?.length || 0)) === picksWithNoHuman, "reattach with no known human message must not invoke picker");
    expect(await composer.inputValue() === "", "reattach with no known human message must leave empty composer unchanged");

    // attachment_retry_reselect on normal send error
    await page.evaluate(() => { window.__TEST_STATE__.nextSendError = "attachment_retry_reselect"; });
    await composer.fill("일반 전송 오류 확인");
    await send.click();
    await page.locator("#btn-send:not([disabled])").waitFor();
    await frames();
    const normalReselectInfo = (await info.textContent()).trim();
    expect(
      normalReselectInfo === retryReselectInfo && !normalReselectInfo.includes("잠시 뒤에 다시 시도"),
      `normal attachment_retry_reselect error must match actionable retry notice, got ${JSON.stringify(normalReselectInfo)} vs ${JSON.stringify(retryReselectInfo)}`,
    );

    // Rewind -> actual human message saved -> undo bar hides
    await page.evaluate(() => {
      const vp = document.getElementById("transcript-viewport");
      if (vp) {
        vp.scrollTop = 0;
        vp.dispatchEvent(new Event("scroll"));
      }
    });
    await page.locator('#transcript-items .bots-msg[data-seq="2"] .bots-msg-rewind-btn').click();
    await page.click("#btn-confirm-rewind");
    await undoBar.waitFor({ state: "visible" });
    await composer.fill("실제 저장되는 새 질문");
    await send.click();
    await page.locator("#btn-send:not([disabled])").waitFor();
    await undoBar.waitFor({ state: "hidden" });
  }, "&v3-phase1");

  await stageB2Case(page, baseUrl, "210: usage rollup IPC called once per completion (2 -> 1) in all arrival orders", async () => {
    const composer = page.locator("#composer-input");
    const send = page.locator("#btn-send");
    await frames();

    const usageCount = () => page.evaluate(() => window.__TEST_STATE__.counts.bots_channel_usage_rollup || 0);
    const baseCount = await usageCount();

    // 1. Normal send (turn_completed delta + response): must call usage rollup ONCE (2 -> 1)
    await composer.fill("첫 번째 사용량 확인");
    await send.click();
    await page.locator("#btn-send:not([disabled])").waitFor();
    await frames();
    expect((await usageCount()) - baseCount === 1, `normal send must call bots_channel_usage_rollup once, got ${(await usageCount()) - baseCount}`);

    // 2. Rapid second separate message: must NOT suppress fresh completion
    await composer.fill("두 번째 사용량 확인");
    await send.click();
    await page.locator("#btn-send:not([disabled])").waitFor();
    await frames();
    expect((await usageCount()) - baseCount === 2, `rapid second send must refresh usage again (total +2), got ${(await usageCount()) - baseCount}`);

    // 3. Command-only success (no turn_completed delta)
    await page.evaluate(() => { window.__TEST_STATE__.omitTurnCompletedDelta = true; });
    await composer.fill("델타 없는 완료");
    await send.click();
    await page.locator("#btn-send:not([disabled])").waitFor();
    await frames();
    expect((await usageCount()) - baseCount === 3, `command-only send without delta must still refresh usage once (total +3), got ${(await usageCount()) - baseCount}`);

    // 4. Reverse arrival order (response resolves before turn_completed delta arrives)
    await page.evaluate(() => { window.__TEST_STATE__.deferTurnCompletedDelta = true; });
    await composer.fill("역순 도착 완료");
    await send.click();
    await page.waitForFunction(() => Boolean(window.__TEST_STATE__.emitDeferredTurnCompleted));
    await frames();
    await page.evaluate(() => window.__TEST_STATE__.emitDeferredTurnCompleted?.());
    await page.locator("#btn-send:not([disabled])").waitFor();
    await frames();
    expect((await usageCount()) - baseCount === 4, `reverse arrival order must still refresh usage once (total +4), got ${(await usageCount()) - baseCount}`);

    // 5. Delta-only routine_completed
    await page.evaluate(() => {
      window.__TEST_STATE__.deltaListener?.({
        kind: "routine_completed",
        channel_id: "ch-main",
        bot_id: "bot-research",
        mood: "responded",
        message: {
          seq: 9991,
          channel_id: "ch-main",
          sender_id: "bot-research",
          kind: "bot",
          text: "Routine output",
          reply_to_seq: null,
          created_at_ms: Date.now(),
        },
      });
    });
    await frames();
    expect((await usageCount()) - baseCount === 5, `delta-only routine_completed must refresh usage once (total +5), got ${(await usageCount()) - baseCount}`);
  });

  await stageB2Case(page, baseUrl, "210: queued turn failure preserves reply_to_seq across completion, later send, reselect, reload and missing-seq guard", async () => {
    const composer = page.locator("#composer-input");
    const send = page.locator("#btn-send");
    const strip = page.locator("#failed-turn-strip");
    await page.evaluate(() => sessionStorage.removeItem("bots_v3_channel_messages"));
    try {
      await page.locator('#transcript-items .bots-msg[data-seq="5"]').waitFor();
      await page.evaluate(() => {
        const now = Date.now();
        const queuedHuman = {
          seq: 910,
          channel_id: "ch-main",
          sender_id: "person",
          kind: "human",
          text: "대기열 실패 질문",
          reply_to_seq: null,
          created_at_ms: now,
        };
        const queuedFail = {
          seq: 911,
          channel_id: "ch-main",
          sender_id: "bot-research",
          kind: "turn_failed",
          text: "execution_failed",
          reply_to_seq: 910,
          created_at_ms: now + 1,
        };
        const missingSeqFail = {
          seq: 912,
          channel_id: "ch-main",
          sender_id: "bot-research",
          kind: "turn_failed",
          text: "execution_failed",
          reply_to_seq: null,
          created_at_ms: now + 2,
        };
        window.__TEST_STATE__.deltaListener?.({
          kind: "queued_turn_started",
          bot_id: "bot-research",
          channel_id: "ch-main",
          mood: "working",
          message: queuedHuman,
        });
        window.__TEST_STATE__.deltaListener?.({
          kind: "turn_failed",
          bot_id: "bot-research",
          channel_id: "ch-main",
          mood: "failed",
          error_kind: "execution_failed",
          trigger_seq: 910,
        });
        window.__TEST_STATE__.deltaListener?.({
          kind: "turn_completed",
          bot_id: "bot-research",
          channel_id: "ch-main",
          mood: "failed",
          message: queuedFail,
        });
        window.__TEST_STATE__.deltaListener?.({
          kind: "turn_completed",
          bot_id: "bot-research",
          channel_id: "ch-main",
          mood: "failed",
          message: missingSeqFail,
        });
        (window.__TEST_STATE__.channelMessages["ch-main"] ??= []).push(queuedHuman, queuedFail, missingSeqFail);
      });

      await page.locator('#transcript-items .bots-msg[data-seq="911"]').waitFor({ state: "visible" });
      await page.locator('#transcript-items .bots-msg[data-seq="912"]').waitFor({ state: "visible" });
      await strip.waitFor({ state: "hidden" });

      const queuedRetryBtn = page.locator('#transcript-items .bots-msg[data-seq="911"] button:has-text("다시 시도")');
      const missingSeqRetryBtn = page.locator('#transcript-items .bots-msg[data-seq="912"] button:has-text("다시 시도")');
      expect(await queuedRetryBtn.count() === 1 && await queuedRetryBtn.isEnabled(), "queued failure record with reply_to_seq must offer Retry after turn_completed");
      expect(await missingSeqRetryBtn.count() === 0, "failure record without reply_to_seq must not infer latest human message");

      // Send a later human message so seq > 910 exists in the room, then persist transcript across reselect + reload
      await composer.fill("나중 일반 질문");
      await send.click();
      await page.locator("#btn-send:not([disabled])").waitFor();
      await frames();
      await page.evaluate(() => {
        sessionStorage.setItem("bots_v3_channel_messages", JSON.stringify(window.__TEST_STATE__.channelMessages));
      });

      // Reselect another room and return
      await page.locator('.bots-channel-btn[data-channel-id="ch-design"]').click();
      await page.locator('#transcript-items .bots-msg[data-seq="5"]').waitFor({ state: "visible" });
      await page.locator('.bots-channel-btn[data-channel-id="ch-main"]').click();
      await page.locator('#transcript-items .bots-msg[data-seq="911"]').waitFor({ state: "visible" });
      expect(await missingSeqRetryBtn.count() === 0, "after room reselect, missing-seq row must still omit Retry");

      // Reload window and verify persisted transcript still targets exact seq 910
      await page.reload({ waitUntil: "networkidle" });
      await page.waitForFunction(() => window.__BOTS_DEBUG__, null, { timeout: slow(3000) });
      await page.locator('#transcript-items .bots-msg[data-seq="911"]').waitFor({ state: "visible" });
      expect(await missingSeqRetryBtn.count() === 0, "after reload, missing-seq row must still omit Retry");
      await queuedRetryBtn.click();
      await page.waitForFunction(() => (window.__TEST_STATE__.retryCalls?.length || 0) === 1);
      const retryCall = await page.evaluate(() => window.__TEST_STATE__.retryCalls.at(-1));
      expect(
        retryCall?.hand === "person"
          && retryCall?.channel_id === "ch-main"
          && retryCall?.bot_id === "bot-research"
          && retryCall?.trigger_seq === 910,
        `reloaded queued failure retry must target exact saved human seq 910, got ${JSON.stringify(retryCall)}`,
      );
    } finally {
      await page.evaluate(() => sessionStorage.removeItem("bots_v3_channel_messages"));
    }
  }, "&v3-phase1");

  const switchRoom = async (channelId) => {
    await page.locator(`.bots-channel-btn[data-channel-id="${channelId}"]`).click();
    await page.locator(`.bots-channel-btn[data-channel-id="${channelId}"][aria-current="true"]`).waitFor();
  };

  const row = (seq) => page.locator(`#transcript-items .bots-msg[data-seq="${seq}"]`);
  const line = (seq, sender_id, kind, text, reply_to_seq = null) => (
    { seq, channel_id: "ch-main", sender_id, kind, text, reply_to_seq, created_at_ms: Date.now() - 60_000 + seq });
  const reopen = async (rows) => {
    await page.evaluate((kept) => sessionStorage.setItem("bots_v3_channel_messages", JSON.stringify({ "ch-main": kept })), rows);
    await page.reload({ waitUntil: "networkidle" });
    await page.waitForFunction(() => window.__BOTS_DEBUG__, null, { timeout: slow(3000) });
    await row(rows.at(-1).seq).waitFor();
    await frames();
  };
  const shoot = async (name) => {
    for (const theme of ["light", "dark"]) {
      await page.evaluate((now) => { document.documentElement.dataset.theme = now; }, theme);
      await page.screenshot({ path: join(SCREENSHOT_DIR, `${name}-${theme}-ko.png`), animations: "disabled" });
    }
  };

  /* A person's message is never left alone: the room keeps why its turn failed, and the page says so when the turn
   * left nothing at all — the app closed on it. Each has one Retry, and it asks for that message again. */
  await stageB2Case(page, baseUrl, "a message with no answer says why, or that none came, with one Retry", async () => {
    const composer = page.locator("#composer-input");
    const send = page.locator("#btn-send");
    const strip = page.locator("#failed-turn-strip");
    const retryIn = (place) => place.getByRole("button", { name: "다시 시도", exact: true });
    const mood = async (word) => {
      await page.evaluate((now) => window.__TEST_STATE__.deltaListener({ kind: "bot_mood", bot_id: "bot-research", channel_id: "ch-main", mood: now }), word);
      await frames();
    };
    const retried = async (count) => {
      await page.waitForFunction((want) => (window.__TEST_STATE__.retryCalls?.length || 0) === want, count);
      return page.evaluate(() => window.__TEST_STATE__.retryCalls.at(-1));
    };
    try {
      // The app closed on the last message. The earlier one with no answer was left behind by the person, who went on.
      await reopen([
        line(1, "person", "human", "답 없이 지나간 질문"), line(2, "person", "human", "다음 질문"),
        line(3, "bot-research", "bot", "다음 답", 2), line(4, "person", "human", "앱이 꺼져 답을 못 받은 질문"),
      ]);
      await shoot("bots-no-reply");
      expect(await strip.isVisible() && (await strip.textContent()).includes("마지막 메시지에 답이 없습니다."),
        `a last message with no answer must say so when the window opens again: ${JSON.stringify(await strip.textContent())}`);
      const was = page.viewportSize();
      await page.setViewportSize({ width: 320, height: 640 });
      const worn = await strip.evaluate((node) => {
        const border = (tone) => { node.dataset.tone = tone; return getComputedStyle(node).borderTopColor; };
        const tone = node.dataset.tone;
        const [halt, quiet] = [border("halt"), border("quiet")];
        const box = node.getBoundingClientRect();
        return { tone, halt, quiet, fits: box.left >= 0 && box.right <= innerWidth && node.scrollWidth <= node.clientWidth };
      });
      await page.setViewportSize(was);
      expect(worn.tone === "quiet" && worn.quiet !== worn.halt, `and not in a failure's colour: nobody knows of one: ${JSON.stringify(worn)}`);
      expect(worn.fits, `and it fits a 320px window: ${JSON.stringify(worn)}`);
      await mood("working");
      expect(await strip.isHidden(), "a message whose bot is at work is not unanswered");
      await mood("idle");
      await composer.fill("이어서 쓰는 말");
      await mood("idle");
      expect(await strip.isHidden(), "a person already writing the next message is not told of the last one");
      await composer.fill("");
      await mood("idle");
      await retryIn(strip).click();
      const asked = await retried(1);
      expect(asked.trigger_seq === 4 && asked.bot_id === "bot-research" && asked.hand === "person",
        `its Retry asks for that message, not the earlier one: ${JSON.stringify(asked)}`);
      await strip.waitFor({ state: "hidden" });

      // A failure the room kept: its line says the closest reason this window heard, and no second Retry stands below.
      const seq = Date.now() + 10_000;
      await page.evaluate((human) => Object.assign(window.__TEST_STATE__, {
        emitHumanDeltaOnSend: human, emitTurnFailedOnSend: true, failedLineOnSend: { text: "run", error_kind: "rate_limited" }, nextSendError: "execution_failed",
      }), seq);
      await composer.fill("한도에 걸린 질문");
      await send.click();
      await row(seq + 1).waitFor();
      await page.locator("#btn-send:not([disabled])").waitFor();
      await frames();
      expect(await strip.isHidden() && await retryIn(row(seq + 1)).count() === 1, "a failure with a line of its own has one Retry, on that line");
      const why = async () => (await row(seq + 1).textContent()).includes("요청 한도에 도달했습니다.");
      expect(await why(), `and says why: ${JSON.stringify(await row(seq + 1).textContent())}`);
      await page.evaluate((kept) => { (window.__TEST_STATE__.channelMessages ??= {})["ch-main"] = kept; },
        [line(seq, "person", "human", "한도에 걸린 질문"), line(seq + 1, "bot-research", "turn_failed", "run", seq)]);
      await switchRoom("ch-design");
      await switchRoom("ch-main");
      await row(seq + 1).waitFor();
      await frames();
      expect(await why() && await strip.isHidden(), `the same reason stands when the person comes back to the room: ${JSON.stringify(await row(seq + 1).textContent())}`);

      // Opened again, the line is still there; once a try after it is answered it offers no Retry.
      await reopen([line(10, "person", "human", "실패한 질문"), line(11, "bot-research", "turn_failed", "run", 10)]);
      await shoot("bots-kept-failure");
      expect(await strip.isHidden() && (await row(11).textContent()).includes("이 차례는 답 없이 끝났습니다."),
        `a failed turn is still told after the window opens again: ${JSON.stringify(await row(11).textContent())}`);
      await retryIn(row(11)).click();
      expect((await retried(1)).trigger_seq === 10, "the line's Retry asks for the message it answers");
      await page.locator("#transcript-items .bots-msg-bot").last().waitFor();
      await frames();
      expect(await retryIn(row(11)).count() === 0, "a failure tried again and answered offers no Retry");

      await reopen([line(20, "person", "human", "물어볼 것이 있던 일"), line(21, "bot-research", "turn_failed", "unanswered", 20)]);
      expect((await row(21).textContent()).includes("봇이 묻고 기다렸지만 답이 없어 이 차례를 멈췄습니다."),
        `a card nobody answered is not told as a bot that did not run: ${JSON.stringify(await row(21).textContent())}`);

      // The person's own Stop is no news to them.
      const stopped = Date.now() + 20_000;
      await page.evaluate((human) => Object.assign(window.__TEST_STATE__, {
        emitHumanDeltaOnSend: human, sendStreamOnly: true, sendStreamMood: "working",
      }), stopped);
      await composer.fill("멈출 질문");
      await send.click();
      await row(stopped).waitFor();
      await page.click("#btn-stop-turn");
      await page.locator("#btn-send:not([disabled])").waitFor();
      await frames();
      expect(await strip.isHidden(), "a turn the person stopped is not said to them again");
    } finally {
      await page.evaluate(() => sessionStorage.removeItem("bots_v3_channel_messages"));
    }
  }, "&v3-phase1");

  /* A bot allowed to act on its own asks nobody first, so its answer carries what it did, as its CLI reported it:
   * counted on the line under the reply, and named when the person opens that line. A turn that ended with no answer
   * says it on the line that says so: Retry would do it again. */
  await stageB2Case(page, baseUrl, "a reply says what its turn did, and names it when opened", async () => {
    const work = {
      files: { count: 2, shown: ["ui/bots/bots.js", "<b>notes</b>.md"] },
      commands: { count: 22, shown: [`cargo test ${"--package=acme-core".repeat(12)}`, ...Array.from({ length: 19 }, (_, n) => `echo ${n + 1}`)] },
      looked: { count: 1, shown: ["ui/bots/bots.css"] },
      failed: { count: 1, shown: ["rm -rf build"] },
    };
    try {
      await reopen([
        line(1, "person", "human", "고쳐 주세요"),
        { ...line(2, "bot-research", "bot", "고치고 시험했습니다.", 1), metrics: { duration_ms: 41_200, model: "gpt-6.2-sol", output_tokens: 794, work } },
        line(3, "person", "human", "고맙습니다"),
        { ...line(4, "bot-research", "bot", "언제든지요.", 3), metrics: { duration_ms: 1500, model: "gpt-6.2-sol" } },
        line(5, "person", "human", "이제 올려 주세요"),
        { ...line(6, "bot-research", "turn_failed", "run", 5), metrics: { duration_ms: 0, work: { commands: { count: 2, shown: ["just build", "just upload"] } } } },
      ]);
      const told = row(2).locator(".bots-msg-meta details");
      const said = await told.locator("summary").innerText();
      expect(said === "41.2초 · 변경된 파일 2개 · 명령 22개 실행 · 읽기·검색 1번 · 실패·거절 1개",
        `the line under a reply counts what its turn did: ${JSON.stringify(said)}`);
      const readings = await told.locator(".bots-msg-metrics").textContent();
      expect(readings === "41.2초", `only its time is set as a reading, the counts are words: ${JSON.stringify(readings)}`);
      const bare = await row(4).locator(".bots-msg-meta").evaluate((meta) => [meta.querySelector(".bots-msg-metrics").textContent, meta.querySelectorAll("details").length]);
      expect(bare[0] === "1.5초" && bare[1] === 1, `a reply that only answered says its time, and its model when opened: ${JSON.stringify(bare)}`);
      const was = page.viewportSize();
      const sizes = [was, { width: 800, height: 640 }, { width: 320, height: 640 }];
      for (const size of sizes) {
        await page.setViewportSize(size);
        await frames();
        const under = await told.evaluate((node) => Math.max(...[...node.parentElement.children].map((one) => one.getBoundingClientRect().top)) - node.getBoundingClientRect().bottom);
        expect(under < 0, `its unseen buttons take no empty row under it in a ${size.width}px window: ${under}`);
      }
      await page.setViewportSize(was);
      const cut = row(6).locator("details");
      expect((await cut.locator("summary").innerText()) === "명령 2개 실행" && !(await cut.innerText()).includes("just upload"),
        `a turn with no answer says what it had done: ${JSON.stringify(await cut.innerText())}`);
      await cut.locator("summary").press("Enter");
      await shoot("bots-did");
      const opened = await cut.innerText();
      expect(opened.includes("just upload") && opened.split("명령 2개 실행").length === 2, `and names it when opened, its one kind once: ${JSON.stringify(opened)}`);
      await told.locator("summary").press("Enter");
      await frames();
      const named = await told.locator("dl").evaluate((list) => [...list.children].map((one) => `${one.tagName} ${one.textContent}`));
      const wants = (words, list, rest = []) => [`DT ${words}`, ...list.shown.map((what) => `DD ${what}`), ...rest];
      expect(JSON.stringify(named) === JSON.stringify([
        ...wants("변경된 파일 2개", work.files), ...wants("명령 22개 실행", work.commands, ["DD 외 2개"]),
        ...wants("읽기·검색 1번", work.looked), ...wants("실패·거절 1개", work.failed),
      ]), `opened, it names each call as words, never as markup: ${JSON.stringify(named)}`);
      await row(2).evaluate((node) => node.scrollIntoView({ block: "start" }));
      await frames();
      await shoot("bots-did-opened");
      for (const size of sizes) {
        await page.setViewportSize(size);
        await frames();
        const laid = await told.evaluate((node) => {
          const list = node.querySelector("dl");
          const mine = node.closest(".bots-msg");
          const next = mine.nextElementSibling;
          return {
            over: Math.max(0, ...[...list.children].map((one) => one.scrollWidth - one.clientWidth), list.getBoundingClientRect().right - innerWidth),
            gap: next.getBoundingClientRect().top - mine.getBoundingClientRect().bottom,
            ring: list.getBoundingClientRect().top - node.querySelector("summary").getBoundingClientRect().bottom,
          };
        });
        expect(laid.over <= 0 && laid.gap >= -0.5 && laid.ring >= 3.5,
          `and stays inside a ${size.width}px window, clear of the next message and of the focus ring: ${JSON.stringify(laid)}`);
      }
      await page.setViewportSize(was);
    } finally {
      await page.evaluate(() => sessionStorage.removeItem("bots_v3_channel_messages"));
    }
  }, "&v3-phase1");

  /* A turn the person stopped answers nothing, yet what it had changed or run stands: the room says so in one quiet
   * line, opened again or live. It is no failure, asks for no Retry, and takes none from the failure it tried again. */
  await stageB2Case(page, baseUrl, "a stopped turn's line says what it had done, and is no failure", async () => {
    const strip = page.locator("#failed-turn-strip");
    const retryIn = (place) => place.getByRole("button", { name: "다시 시도", exact: true });
    const did = (work) => ({ metrics: { duration_ms: 0, work } });
    const changed = { count: 2, shown: ["ui/login.css", `ui/${"long-folder-name/".repeat(9)}login.js`] };
    const ran = { count: 1, shown: ["cargo test"] };
    const SAID = "사용자가 중지했습니다. 그때까지 한 일입니다.";
    try {
      await reopen([
        line(1, "person", "human", "로그인 화면을 고쳐 주세요"),
        line(2, "bot-research", "turn_failed", "run", 1),
        { ...line(3, "bot-research", "turn_stopped", "", 1), ...did({ files: changed, commands: ran }) },
        line(4, "person", "human", "나눠서 해 주세요"),
        { ...line(5, "bot-research", "delegation_plan", "DELEGATE:\nbot-writer: 안내 글\nbot-reviewer: 시안", 4),
          delegation_plan: { lead: "", tail: "", shares: [{ id: "bot-writer", skipped: false, text: "안내 글" }, { id: "bot-reviewer", skipped: false, text: "시안" }] } },
        { ...line(6, "bot-writer", "turn_stopped", "", 5), ...did({ commands: ran }) },
      ]);
      const note = await row(3).evaluate((node) => {
        const pill = node.querySelector(".bots-note");
        const ink = (name) => { const probe = node.appendChild(document.createElement("i")); probe.style.color = `var(${name})`; const now = getComputedStyle(probe).color; probe.remove(); return now; };
        return pill && {
          words: pill.querySelector(".bots-msg-text").textContent, did: pill.querySelector("summary")?.innerText,
          buttons: node.querySelectorAll("button").length, ink: getComputedStyle(pill).color, quiet: ink("--ink-mist"), halt: ink("--signal-halt-ink"),
        };
      });
      expect(note?.words === SAID && note.did === "변경된 파일 2개 · 명령 1개 실행",
        `a stopped turn says who stopped it and what it had done: ${JSON.stringify(note)}`);
      expect(note?.buttons === 0 && note.ink === note.quiet && note.ink !== note.halt,
        `with no Retry, in no failure's colour: ${JSON.stringify(note)}`);
      expect(await retryIn(row(2)).count() === 1, "a failure whose next try was stopped still offers its Retry");
      expect(await strip.isHidden(), "and nothing below the room says it failed or got no answer");
      const shares = await row(5).locator(".bots-delegation-row").evaluateAll((rows) => rows.map((one) => one.dataset.state));
      expect(shares.join() === "stopped,stopped", `a share the person stopped is not told as failed: ${shares}`);
      await shoot("bots-stopped");
      await row(3).locator("summary").press("Enter");
      await row(3).evaluate((node) => node.scrollIntoView({ block: "center" }));
      await shoot("bots-stopped-opened");
      const named = await row(3).locator("dd").allTextContents();
      expect(JSON.stringify(named) === JSON.stringify([...changed.shown, ...ran.shown]), `opened, it names each: ${JSON.stringify(named)}`);
      const was = page.viewportSize();
      for (const width of [800, 320]) {
        await page.setViewportSize({ width, height: 640 });
        await row(3).evaluate((node) => node.scrollIntoView({ block: "center" }));
        await frames();
        const over = await row(3).evaluate((node) => Math.max(0, ...[...node.querySelectorAll(".bots-note, .bots-note *")]
          .map((one) => Math.max(one.getBoundingClientRect().right - innerWidth, one.scrollWidth - Math.max(one.clientWidth, one.offsetWidth)))));
        expect(over <= 0, `and stays inside a ${width}px window: ${over}`);
        await shoot(`bots-stopped-${width}`);
      }
      await page.setViewportSize(was);

      // Live: the line comes after the stop was told, and is no answer that arrived, here or in a room not looked at.
      const asked = Date.now() + 30_000;
      await page.evaluate((human) => Object.assign(window.__TEST_STATE__, {
        emitHumanDeltaOnSend: human, sendStreamOnly: true, sendStreamMood: "working",
      }), asked);
      await page.locator("#composer-input").fill("멈출 일");
      await page.locator("#btn-send").click();
      await row(asked).waitFor();
      await page.click("#btn-stop-turn");
      await page.locator("#btn-send:not([disabled])").waitFor();
      const said = () => page.locator("#live-stream-status").textContent();
      const toldBefore = await said();
      const tell = (channel_id, seq) => page.evaluate((message) => window.__TEST_STATE__.deltaListener(
        { kind: "turn_stopped", channel_id: message.channel_id, message }), { ...line(seq, "bot-research", "turn_stopped", "", asked), channel_id, ...did({ commands: ran }) });
      await tell("ch-main", asked + 1);
      await tell("ch-design", asked + 2);
      await row(asked + 1).waitFor();
      await frames();
      expect((await row(asked + 1).textContent()).includes(SAID) && await strip.isHidden(), "the line comes to a room that is open");
      expect(await said() === toldBefore && toldBefore.includes("중지했습니다"), `and is not told as an answer that arrived: ${JSON.stringify([toldBefore, await said()])}`);
      expect(await page.locator(".bots-unread").count() === 0, "what the person's own Stop left is not unread in another room");
      expect(await page.locator("#btn-stop-turn").isHidden() && await page.locator("#btn-send").isEnabled(), "and the bot stays at rest");
    } finally {
      await page.evaluate(() => sessionStorage.removeItem("bots_v3_channel_messages"));
    }
  }, "&v3-phase1");

  const attachFileAndVault = async (vaultSlug, pickedFile) => {
    if (pickedFile) {
      await page.evaluate((file) => { window.__TEST_STATE__.pickedFiles = [file]; }, pickedFile);
    }
    await page.click("#btn-attach-files");
    await page.locator("#composer-attachments .bots-attachment-chip").first().waitFor({ state: "visible" });
    await page.click("#btn-attach-vault");
    await page.locator(`#vault-search-results .bots-vault-result[data-vault-slug="${vaultSlug}"]`).click();
    await page.locator(`#composer-attachments .bots-vault-chip[data-vault-slug="${vaultSlug}"]`).waitFor({ state: "visible" });
  };

  const clearComposerAndAttachments = async () => {
    await page.locator("#composer-input").fill("");
    const removeBtns = page.locator("#composer-attachments .bots-attachment-remove");
    while (await removeBtns.count() > 0) {
      await removeBtns.first().click();
    }
  };

  await stageB2Case(page, baseUrl, "210: per-bot send ownership isolates queued failures, mismatches, and late events", async () => {
    const composer = page.locator("#composer-input");
    const send = page.locator("#btn-send");
    const strip = page.locator("#failed-turn-strip");
    await page.locator('#transcript-items .bots-msg[data-seq="5"]').waitFor();

    const emitQueuedFailure = async ({ botId, humanSeq, failSeq, text }) => {
      await page.evaluate(({ botId: id, humanSeq: hSeq, failSeq: fSeq, text: body }) => {
        const now = Date.now();
        window.__TEST_STATE__.deltaListener?.({
          kind: "queued_turn_started",
          bot_id: id,
          channel_id: "ch-main",
          mood: "working",
          message: { seq: hSeq, channel_id: "ch-main", sender_id: "person", kind: "human", text: body, reply_to_seq: null, created_at_ms: now },
        });
        window.__TEST_STATE__.deltaListener?.({
          kind: "turn_failed",
          bot_id: id,
          channel_id: "ch-main",
          mood: "failed",
          error_kind: "execution_failed",
          trigger_seq: hSeq,
        });
        window.__TEST_STATE__.deltaListener?.({
          kind: "turn_completed",
          bot_id: id,
          channel_id: "ch-main",
          mood: "failed",
          message: { seq: fSeq, channel_id: "ch-main", sender_id: id, kind: "turn_failed", text: "execution_failed", reply_to_seq: hSeq, created_at_ms: now + 1 },
        });
      }, { botId, humanSeq, failSeq, text });
      await frames();
    };

    // 1. Hold direct B (bot-reviewer) before persistence while queued A (bot-research) fails with A's trigger_seq
    await page.locator('#bots-list .bots-item', { hasText: "디자이너" }).click();
    await page.evaluate(() => { window.__TEST_STATE__.holdSendForBot = "bot-reviewer"; });
    await attachFileAndVault("wiki/architecture", {
      path: "/Users/dev/acme/src/b-draft.js",
      display_path: "src/b-draft.js",
      line_start: null,
      line_end: null,
      byte_len: 48,
      truncated: false,
    });
    await composer.fill("@디자이너 B의 직접 질문");
    await send.click();
    await page.waitForFunction(() => Boolean(window.__TEST_STATE__.pendingSend));

    await emitQueuedFailure({ botId: "bot-research", humanSeq: 910, failSeq: 911, text: "A 대기열 질문" });

    await page.evaluate(() => window.__TEST_STATE__.pendingSend?.reject(new Error("attachment_too_large")));
    await page.locator("#btn-send:not([disabled])").waitFor();
    await frames();

    expect(await composer.inputValue() === "@디자이너 B의 직접 질문", "3x9: pre-persist B failure must restore B text despite queued A failure");
    expect(await page.locator("#composer-attachments .bots-attachment-chip").count() === 1, "3x9: pre-persist B failure must restore B file attachment");
    expect(await page.locator('#composer-attachments .bots-vault-chip[data-vault-slug="wiki/architecture"]').count() === 1, "3x9: pre-persist B failure must restore B vault note");
    expect(await strip.isHidden(), "3x9: B must not receive a Retry strip referencing A's queued failure");

    const queuedRetryBtnA = page.locator('#transcript-items .bots-msg[data-seq="911"] button:has-text("다시 시도")');
    expect(await queuedRetryBtnA.count() === 1 && await queuedRetryBtnA.isEnabled(), "3x9: queued A failure must stay retryable in transcript");
    const retryCountBeforeA = await page.evaluate(() => window.__TEST_STATE__.retryCalls?.length || 0);
    await queuedRetryBtnA.click();
    await page.waitForFunction((prev) => (window.__TEST_STATE__.retryCalls?.length || 0) === prev + 1, retryCountBeforeA);
    const retryA = await page.evaluate(() => window.__TEST_STATE__.retryCalls.at(-1));
    expect(retryA?.bot_id === "bot-research" && retryA?.trigger_seq === 910, `3x9: queued A Retry must keep its own bot and seq 910, got ${JSON.stringify(retryA)}`);

    // 2. Same-bot unproven direct B send must not claim a queued/stale turn_failed for B before persistence
    if (await composer.inputValue() === "") {
      await composer.fill("@디자이너 B 미저장 테스트");
    }
    if (await page.locator("#composer-attachments .bots-attachment-chip").count() === 0) {
      await page.click("#btn-attach-files");
      await page.locator("#composer-attachments .bots-attachment-chip").first().waitFor({ state: "visible" });
    }
    if (await page.locator("#composer-attachments .bots-vault-chip").count() === 0) {
      await page.click("#btn-attach-vault");
      await page.locator('#vault-search-results .bots-vault-result[data-vault-slug="wiki/architecture"]').click();
    }
    const beforeStep2Text = await composer.inputValue();
    await page.evaluate(() => { window.__TEST_STATE__.holdSendForBot = "bot-reviewer"; });
    await send.click();
    await page.waitForFunction(() => Boolean(window.__TEST_STATE__.pendingSend));
    await emitQueuedFailure({ botId: "bot-reviewer", humanSeq: 920, failSeq: 921, text: "B 이전 대기열" });
    await page.evaluate(() => window.__TEST_STATE__.pendingSend?.reject(new Error("attachment_too_large")));
    await page.locator("#btn-send:not([disabled])").waitFor();
    await frames();
    expect(await composer.inputValue() === beforeStep2Text, "3x9: unproven direct B send must restore text even on same-bot queued turn_failed");
    expect(await page.locator("#composer-attachments .bots-attachment-chip").count() === 1, "3x9: unproven direct B send must restore file");
    expect(await page.locator("#composer-attachments .bots-vault-chip").count() === 1, "3x9: unproven direct B send must restore vault note");
    expect(await strip.isHidden(), "3x9: unproven direct B send must not show Retry referencing same-bot queued seq 920");

    // Clear B's draft before testing proven post-save failure + late/mismatched events
    await clearComposerAndAttachments();

    // 3. Matching failure, mismatched existing seq, and no clobber on late events (including rAF after reject)
    await page.evaluate(() => { window.__TEST_STATE__.holdSendForBot = "bot-reviewer"; });
    await composer.fill("@디자이너 B 저장 후 실패 질문");
    await send.click();
    await page.waitForFunction(() => Boolean(window.__TEST_STATE__.pendingSend));
    await page.evaluate(() => {
      const now = Date.now();
      window.__TEST_STATE__.deltaListener?.({
        kind: "human_message",
        bot_id: "bot-reviewer",
        channel_id: "ch-main",
        message: { seq: 930, channel_id: "ch-main", sender_id: "person", kind: "human", text: "B 저장 후 실패 질문", reply_to_seq: null, created_at_ms: now },
      });
      window.__TEST_STATE__.deltaListener?.({
        kind: "turn_failed",
        bot_id: "bot-reviewer",
        channel_id: "ch-main",
        mood: "failed",
        error_kind: "auth_required",
        trigger_seq: 930,
      });
      // Late/mismatched events must not clobber seq 930 or auth_required error kind
      window.__TEST_STATE__.deltaListener?.({
        kind: "human_message",
        bot_id: "bot-reviewer",
        channel_id: "ch-main",
        message: { seq: 931, channel_id: "ch-main", sender_id: "person", kind: "human", text: "다른 지연 메시지", reply_to_seq: null, created_at_ms: now + 1 },
      });
      window.__TEST_STATE__.deltaListener?.({
        kind: "turn_failed",
        bot_id: "bot-reviewer",
        channel_id: "ch-main",
        mood: "failed",
        error_kind: "execution_failed",
        trigger_seq: 777,
      });
      window.__TEST_STATE__.pendingSend?.reject(new Error("auth_required"));
    });
    await page.locator("#btn-send:not([disabled])").waitFor();
    await frames();
    expect(await composer.inputValue() === "", "3x9: proven persisted direct send must not restore draft");
    expect(await strip.isVisible(), "3x9: matching persisted direct failure must show Retry strip");
    expect((await strip.textContent()).includes("디자이너"), "3x9: Retry strip must name owning bot B");
    expect(await strip.getByRole("button", { name: "계정 설정 열기" }).count() === 1, "3x9: late mismatched turn_failed must not clobber auth_required");
    const retryCountBeforeB = await page.evaluate(() => window.__TEST_STATE__.retryCalls?.length || 0);
    await strip.getByRole("button", { name: "다시 시도" }).click();
    await page.waitForFunction((prev) => (window.__TEST_STATE__.retryCalls?.length || 0) === prev + 1, retryCountBeforeB);
    const retryB = await page.evaluate(() => window.__TEST_STATE__.retryCalls.at(-1));
    expect(retryB?.bot_id === "bot-reviewer" && retryB?.trigger_seq === 930, `3x9: Retry must keep exact seq 930 against late/mismatched deltas, got ${JSON.stringify(retryB)}`);
  }, "&v3-phase1");

  await stageB2Case(page, baseUrl, "210: delayed bots_queue_enqueue across room switch clears only matching text-only draft", async () => {
    const composer = page.locator("#composer-input");
    const send = page.locator("#btn-send");
    await page.locator('#transcript-items .bots-msg[data-seq="5"]').waitFor();

    const startGatedEnqueue = async (text) => {
      const prevCount = await page.evaluate(() => {
        window.__TEST_STATE__.queueGate = new Promise((resolve, reject) => {
          window.__TEST_STATE__.resolveQueueGate = resolve;
          window.__TEST_STATE__.rejectQueueGate = reject;
        });
        return window.__TEST_STATE__.counts.bots_queue_enqueue || 0;
      });
      if (text !== undefined) await composer.fill(text);
      await send.click();
      await page.locator('#btn-send[aria-busy="true"]').waitFor();
      await page.waitForFunction(
        (expected) => (window.__TEST_STATE__.counts.bots_queue_enqueue || 0) === expected && window.__TEST_STATE__.queueGate === null,
        prevCount + 1,
      );
    };

    const settleQueuedGate = async (errMessage = null) => {
      await page.evaluate((msg) => {
        if (msg) window.__TEST_STATE__.rejectQueueGate?.(new Error(msg));
        else window.__TEST_STATE__.resolveQueueGate?.();
      }, errMessage);
      await page.locator('#btn-send[aria-busy="false"]:not([data-mode="locked"])').waitFor();
      await frames();
    };

    // Clear pre-seeded queue items so repeated enqueue tests never hit max 5
    await page.evaluate(() => {
      window.__TEST_STATE__.bootstrap.queued_messages = [];
      window.__TEST_STATE__.emitQueueUpdate?.("bot-research");
      window.__TEST_STATE__.holdSendForBot = "bot-research";
    });
    await composer.fill("선행 진행 중 질문");
    await send.click();
    await page.waitForFunction(() => Boolean(window.__TEST_STATE__.pendingSend));
    await page.locator('#btn-send[data-mode="queue"]').waitFor();

    // 1. Delayed acceptance while in another room must NOT revive accepted text-only draft on return
    await startGatedEnqueue("대기열 지연 수락 텍스트");
    await switchRoom("ch-design");
    await settleQueuedGate();
    await switchRoom("ch-main");
    await frames();
    expect(await composer.inputValue() === "", "3x4: returning to ch-main must not revive accepted text-only queued draft");
    expect((await page.locator("#queue-tray").textContent()).includes("대기열 지연 수락 텍스트"), "3x4: accepted queued message must appear in queue tray");

    // 2. Return to active room and edit text + attach file + vault note before acceptance -> preserve all while still active
    await startGatedEnqueue("수정 전 대기 텍스트");
    await switchRoom("ch-design");
    await switchRoom("ch-main");
    await composer.fill("돌아와 새로 쓴 입력");
    await attachFileAndVault("wiki/architecture", {
      path: "/Users/dev/acme/src/new-edit.js",
      display_path: "src/new-edit.js",
      line_start: null,
      line_end: null,
      byte_len: 36,
      truncated: false,
    });
    await settleQueuedGate();
    expect(await composer.inputValue() === "돌아와 새로 쓴 입력", "3x4: active room newer text must survive delayed enqueue acceptance");
    expect(await page.locator("#composer-attachments .bots-attachment-chip").count() === 1, "3x4: active room file must survive delayed enqueue acceptance");
    expect(await page.locator("#composer-attachments .bots-vault-chip").count() === 1, "3x4: active room vault note must survive delayed enqueue acceptance");

    // 3. Same text kept in active room while file + vault note added -> must NOT clear text or attachments
    await clearComposerAndAttachments();
    await startGatedEnqueue("글자 동일 첨부 추가");
    await attachFileAndVault("wiki/security");
    await settleQueuedGate();
    expect(await composer.inputValue() === "글자 동일 첨부 추가", "3x4: active room with same text plus newly added file/note must not clear text");
    expect(await page.locator("#composer-attachments .bots-attachment-chip").count() === 1, "3x4: newly added file with same text must survive");
    expect(await page.locator("#composer-attachments .bots-vault-chip").count() === 1, "3x4: newly added vault note with same text must survive");

    // 4. Edit newer text + file + note, switch away again before acceptance -> preserve all on return
    await clearComposerAndAttachments();
    await startGatedEnqueue("전환 전 원래 초안");
    await switchRoom("ch-design");
    await switchRoom("ch-main");
    await composer.fill("재전환 뒤 보관할 초안");
    await attachFileAndVault("wiki/architecture");
    await switchRoom("ch-design");
    await settleQueuedGate();
    await switchRoom("ch-main");
    await frames();
    expect(await composer.inputValue() === "재전환 뒤 보관할 초안", "3x4: newer saved room draft text must survive delayed enqueue acceptance");
    expect(await page.locator("#composer-attachments .bots-attachment-chip").count() === 1, "3x4: newer saved room draft file must survive delayed enqueue acceptance");
    expect(await page.locator("#composer-attachments .bots-vault-chip").count() === 1, "3x4: newer saved room draft vault note must survive delayed enqueue acceptance");

    // 5. Enqueue failure across room switch and in active room must NOT clear draft
    await clearComposerAndAttachments();
    await startGatedEnqueue("실패 시 보존될 대기 초안");
    await switchRoom("ch-design");
    await settleQueuedGate("enqueue failed");
    await switchRoom("ch-main");
    await frames();
    expect(await composer.inputValue() === "실패 시 보존될 대기 초안", "3x4: failed enqueue across room switch must preserve draft");

    await startGatedEnqueue();
    await settleQueuedGate("enqueue failed");
    expect(await composer.inputValue() === "실패 시 보존될 대기 초안", "3x4: failed enqueue in active room must preserve draft");

    await page.evaluate(() => window.__TEST_STATE__.pendingSend?.resolve());
    await page.locator("#btn-send:not([disabled])").waitFor();
  }, "&v3-phase1");

  await stageB2Case(page, baseUrl, "210: edit rewind and fork pre-persist rejection preserves edits separately from drafts and rooms", async () => {
    const composer = page.locator("#composer-input");
    const send = page.locator("#btn-send");
    const strip = page.locator("#failed-turn-strip");
    const info = page.locator("#last-compile-info");

    // 1. Empty rewind pre-persistence rejection restores edited text to composer with no ghost Retry
    await page.locator('#transcript-items .bots-msg[data-seq="3"] .bots-msg-edit-btn').click();
    const editBox3 = page.locator('#transcript-items .bots-msg[data-seq="3"] .bots-msg-edit-box');
    await editBox3.waitFor({ state: "visible" });
    await page.evaluate(() => { window.__TEST_STATE__.nextSendError = "override_send_failed"; });
    await editBox3.locator(".bots-msg-edit-input").fill("빈 입력창 되감기 수정문");
    await editBox3.locator(".bots-msg-edit-rewind-send").click();
    await page.locator("#btn-send:not([disabled])").waitFor();
    await frames();
    expect(await page.locator('#transcript-items .bots-msg[data-seq="3"]').count() === 0, "empty rewind must have trimmed seq 3");
    expect(await composer.inputValue() === "빈 입력창 되감기 수정문", "empty rewind pre-persist rejection must restore edited text into composer");
    expect(await strip.isHidden(), "empty rewind pre-persist rejection must not show ghost Retry strip");
    expect((await info.textContent()).trim().length > 0, "empty rewind pre-persist rejection must keep error notice");

    // Empty rewind while switching away before rejection must not leak into other room and must restore on return
    await clearComposerAndAttachments();
    await page.locator('#transcript-items .bots-msg[data-seq="1"] .bots-msg-edit-btn').click();
    const editBox1 = page.locator('#transcript-items .bots-msg[data-seq="1"] .bots-msg-edit-box');
    await editBox1.waitFor({ state: "visible" });
    await page.evaluate(() => { window.__TEST_STATE__.holdSendForBot = "bot-research"; });
    await editBox1.locator(".bots-msg-edit-input").fill("전환 중 되감기 수정문");
    await editBox1.locator(".bots-msg-edit-rewind-send").click();
    await page.waitForFunction(() => Boolean(window.__TEST_STATE__.pendingSend));
    await switchRoom("ch-design");
    await page.evaluate(() => window.__TEST_STATE__.pendingSend?.reject(new Error("runtime_budget")));
    await frames();
    expect(await composer.inputValue() === "", "switching away during rewind must never leak edited text into active room ch-design");
    expect(await strip.isHidden(), "ch-design must not show ch-main failed edit strip");
    await switchRoom("ch-main");
    await frames();
    expect(await composer.inputValue() === "전환 중 되감기 수정문", "returning to empty ch-main must restore rejected rewind edit");
    expect(await strip.isHidden(), "returning to empty ch-main must not show ghost Retry");

    // 2. Occupied rewind (text + file + vault note): preserve normal draft, keep edited text separately across switch & ordinary send, recover BOTH
    await clearComposerAndAttachments();
    await composer.fill("씨앗 질문");
    await send.click();
    await page.locator("#btn-send:not([disabled])").waitFor();
    const seededHumanSeq = await page.evaluate(() => window.__TEST_STATE__.channelMessages["ch-main"].findLast((m) => m.kind === "human")?.seq);
    expect(typeof seededHumanSeq === "number", "seeded human seq must exist for occupied rewind test");

    await attachFileAndVault("wiki/architecture", {
      path: "/Users/dev/acme/src/occupied.js",
      display_path: "src/occupied.js",
      line_start: null,
      line_end: null,
      byte_len: 64,
      truncated: false,
    });
    await composer.fill("작성 중이던 일반 초안");
    await page.locator(`#transcript-items .bots-msg[data-seq="${seededHumanSeq}"] .bots-msg-edit-btn`).click();
    const seededEditBox = page.locator(`#transcript-items .bots-msg[data-seq="${seededHumanSeq}"] .bots-msg-edit-box`);
    await seededEditBox.waitFor({ state: "visible" });
    await page.evaluate(() => { window.__TEST_STATE__.holdSendForBot = "bot-research"; });
    await seededEditBox.locator(".bots-msg-edit-input").fill("보존될 되감기 수정문");
    await seededEditBox.locator(".bots-msg-edit-rewind-send").click();
    await page.waitForFunction(() => Boolean(window.__TEST_STATE__.pendingSend));
    await switchRoom("ch-design");
    await page.evaluate(() => window.__TEST_STATE__.pendingSend?.reject(new Error("rate_limit")));
    await frames();
    expect(await composer.inputValue() === "", "occupied rewind rejection while in ch-design must not touch ch-design composer");
    expect(await strip.isHidden(), "ch-design must not show ch-main failed edit recovery strip");

    await switchRoom("ch-main");
    await frames();
    expect(await composer.inputValue() === "작성 중이던 일반 초안", "occupied rewind must preserve existing normal draft text");
    expect(await page.locator("#composer-attachments .bots-attachment-chip").count() === 1, "occupied rewind must preserve existing file attachment");
    expect(await page.locator('#composer-attachments .bots-vault-chip[data-vault-slug="wiki/architecture"]').count() === 1, "occupied rewind must preserve existing vault note");
    expect(await strip.isVisible(), "occupied rewind pre-persist failure must expose visible recovery strip");
    expect((await strip.textContent()).includes("보존될 되감기 수정문"), "occupied rewind recovery strip must display the exact rejected edit text");
    expect(await strip.getByRole("button", { name: "다시 시도" }).count() === 0, "occupied rewind pre-persist failure must not show ghost Retry button");

    // Non-destructive restore click while occupied must refuse overwrite
    await strip.locator(".bots-failed-edit-restore").click();
    await frames();
    expect(await composer.inputValue() === "작성 중이던 일반 초안", "restore while occupied must not overwrite normal draft");
    expect(await page.locator("#composer-attachments .bots-attachment-chip").count() === 1, "restore while occupied must preserve file attachment");
    expect(await strip.isVisible() && (await strip.textContent()).includes("보존될 되감기 수정문"), "restore while occupied must keep failed edit recoverable");

    // Ordinary send of the normal draft must NOT lose the kept failed edit, then restore recovers the second text cleanly
    await send.click();
    await page.locator("#btn-send:not([disabled])").waitFor();
    await frames();
    const ordinarySent = await page.evaluate(() => window.__TEST_STATE__.lastSendArgs);
    expect(
      ordinarySent?.text === "[[wiki/architecture]]\n작성 중이던 일반 초안" && ordinarySent?.attachments?.length === 1,
      `ordinary draft send must keep its own text, vault note, and attachment: ${JSON.stringify(ordinarySent)}`,
    );
    expect(await composer.inputValue() === "", "ordinary send must clear composer after succeeding");
    expect(await strip.isVisible() && (await strip.textContent()).includes("보존될 되감기 수정문"), "ordinary send must not silently discard kept failed edit");

    await strip.locator(".bots-failed-edit-restore").click();
    await frames();
    expect(await composer.inputValue() === "보존될 되감기 수정문", "restore after composer empties must recover the exact failed edit text");
    expect(await strip.isHidden(), "recovery strip must hide once failed edit is restored");

    // 3. Fork destination vs source room isolation and room-deletion cleanup
    await composer.fill("포크 기준 질문");
    await send.click();
    await page.locator("#btn-send:not([disabled])").waitFor();
    const forkSourceSeq = await page.evaluate(() => window.__TEST_STATE__.channelMessages["ch-main"].findLast((m) => m.kind === "human")?.seq);

    await attachFileAndVault("wiki/security", {
      path: "/Users/dev/acme/src/source-keep.js",
      display_path: "src/source-keep.js",
      line_start: null,
      line_end: null,
      byte_len: 42,
      truncated: false,
    });
    await composer.fill("원본 방 유지 초안");
    await page.locator(`#transcript-items .bots-msg[data-seq="${forkSourceSeq}"] .bots-msg-edit-btn`).click();
    const forkEditBox = page.locator(`#transcript-items .bots-msg[data-seq="${forkSourceSeq}"] .bots-msg-edit-box`);
    await forkEditBox.waitFor({ state: "visible" });
    await page.evaluate(() => { window.__TEST_STATE__.holdSendForBot = "bot-research"; });
    await forkEditBox.locator(".bots-msg-edit-input").fill("분기 방 수정 질문");
    await forkEditBox.locator(".bots-msg-edit-fork-send").click();
    await page.locator("#room-fork-badge").waitFor({ state: "visible" });
    await page.waitForFunction(() => Boolean(window.__TEST_STATE__.pendingSend));
    const forkedId = await page.locator('.bots-channel-btn[aria-current="true"]').getAttribute("data-channel-id");
    expect(Boolean(forkedId && forkedId !== "ch-main"), `fork must open destination room, got ${forkedId}`);

    await switchRoom("ch-main");
    await page.evaluate(() => window.__TEST_STATE__.pendingSend?.reject(new Error("fork_prepersist_failed")));
    await frames();
    expect(await composer.inputValue() === "원본 방 유지 초안", "fork pre-persist failure must keep source room normal draft");
    expect(await page.locator("#composer-attachments .bots-attachment-chip").count() === 1, "fork pre-persist failure must keep source room file");
    expect(await page.locator('#composer-attachments .bots-vault-chip[data-vault-slug="wiki/security"]').count() === 1, "fork pre-persist failure must keep source room vault note");
    expect(await strip.isHidden(), "fork pre-persist failure must not leak recovery strip into source room");

    await switchRoom(forkedId);
    await page.locator("#room-fork-badge").waitFor({ state: "visible" });
    await page.waitForFunction(() => document.querySelectorAll("#transcript-items .bots-msg").length === 2);
    await frames();
    expect(await composer.inputValue() === "분기 방 수정 질문", "switching to empty fork destination room must restore rejected fork edit");
    expect(await strip.isHidden(), "empty fork destination room must not show ghost Retry");

    // Occupied fork room + room deletion cleanup must clear only the deleted room
    await composer.fill("분기 방 새 초안");
    const forkHumanSeq = await page.evaluate((id) => window.__TEST_STATE__.channelMessages[id]?.findLast((m) => m.kind === "human")?.seq, forkedId);
    await page.locator(`#transcript-items .bots-msg[data-seq="${forkHumanSeq}"] .bots-msg-edit-btn`).click();
    const forkDestEditBox = page.locator(`#transcript-items .bots-msg[data-seq="${forkHumanSeq}"] .bots-msg-edit-box`);
    await forkDestEditBox.waitFor({ state: "visible" });
    await page.evaluate(() => { window.__TEST_STATE__.nextSendError = "override_send_failed"; });
    await forkDestEditBox.locator(".bots-msg-edit-input").fill("분기 방 보류 수정문");
    await forkDestEditBox.locator(".bots-msg-edit-rewind-send").click();
    await page.locator("#btn-send:not([disabled])").waitFor();
    await frames();
    expect(await composer.inputValue() === "분기 방 새 초안", "occupied fork rewind must preserve fork destination draft");
    expect(await strip.isVisible() && (await strip.textContent()).includes("분기 방 보류 수정문"), "occupied fork rewind must show recovery strip in fork room");

    await page.locator(`.bots-row-delete[data-channel-delete="${forkedId}"]`).click();
    await page.locator("#btn-room-confirm-delete").click();
    await page.locator(`.bots-channel-btn[data-channel-id="${forkedId}"]`).waitFor({ state: "hidden" });
    expect(await composer.inputValue() === "원본 방 유지 초안", "deleting fork room must restore ch-main without losing ch-main draft");
    expect(await strip.isHidden(), "deleting fork room must clear only fork room failed edit, never leak to ch-main");

    // Dismissing a failed-edit recovery strip drops only that room's pending edit without altering composer
    await composer.fill("닫기 확인용 초안");
    const dismissSeq = await page.evaluate(() => window.__TEST_STATE__.channelMessages["ch-main"].findLast((m) => m.kind === "human")?.seq);
    await page.locator(`#transcript-items .bots-msg[data-seq="${dismissSeq}"] .bots-msg-edit-btn`).click();
    const dismissEditBox = page.locator(`#transcript-items .bots-msg[data-seq="${dismissSeq}"] .bots-msg-edit-box`);
    await dismissEditBox.waitFor({ state: "visible" });
    await page.evaluate(() => { window.__TEST_STATE__.nextSendError = "override_send_failed"; });
    await dismissEditBox.locator(".bots-msg-edit-input").fill("닫힐 수정문");
    await dismissEditBox.locator(".bots-msg-edit-rewind-send").click();
    await page.locator("#btn-send:not([disabled])").waitFor();
    await strip.waitFor({ state: "visible" });
    await strip.locator(".bots-failed-edit-dismiss").click();
    await strip.waitFor({ state: "hidden" });
    expect(await composer.inputValue() === "닫기 확인용 초안", "dismissing failed-edit strip must preserve occupied composer draft");

    // 4. Ordinary post-persistence failure after edit-and-rewind uses normal retry with confirmed human seq only
    await clearComposerAndAttachments();
    await composer.fill("재시도 기준 질문");
    await send.click();
    await page.locator("#btn-send:not([disabled])").waitFor();
    const retryTargetSeq = await page.evaluate(() => window.__TEST_STATE__.channelMessages["ch-main"].findLast((m) => m.kind === "human")?.seq);
    await page.locator(`#transcript-items .bots-msg[data-seq="${retryTargetSeq}"] .bots-msg-edit-btn`).click();
    const postPersistBox = page.locator(`#transcript-items .bots-msg[data-seq="${retryTargetSeq}"] .bots-msg-edit-box`);
    await postPersistBox.waitFor({ state: "visible" });
    await page.evaluate(() => {
      window.__TEST_STATE__.emitHumanDeltaOnSend = 940;
      window.__TEST_STATE__.emitTurnFailedOnSend = true;
      window.__TEST_STATE__.nextSendError = "execution_failed";
    });
    await postPersistBox.locator(".bots-msg-edit-input").fill("저장 후 실패할 수정문");
    await postPersistBox.locator(".bots-msg-edit-rewind-send").click();
    await page.locator("#btn-send:not([disabled])").waitFor();
    await strip.waitFor({ state: "visible" });
    expect(await composer.inputValue() === "", "persisted edit-and-rewind must not restore into composer");
    expect(await strip.locator(".bots-failed-edit-restore").count() === 0, "persisted edit-and-rewind must not show pre-persist edit recovery");
    const retryBtn = strip.getByRole("button", { name: "다시 시도" });
    expect(await retryBtn.count() === 1, "persisted edit-and-rewind failure must offer normal Retry");
    const retriesBefore = await page.evaluate(() => window.__TEST_STATE__.retryCalls?.length || 0);
    await retryBtn.click();
    await page.waitForFunction((prev) => (window.__TEST_STATE__.retryCalls?.length || 0) === prev + 1, retriesBefore);
    const lastRetry = await page.evaluate(() => window.__TEST_STATE__.retryCalls.at(-1));
    expect(lastRetry?.trigger_seq === 940, `persisted edit-and-rewind Retry must target confirmed human seq 940, got ${JSON.stringify(lastRetry)}`);
  }, "&v3-phase1");

  await stageB2Case(page, baseUrl, "210: edit rewind and fork pin click-time bot, @mention, and destination room across switches", async () => {
    const composer = page.locator("#composer-input");
    const send = page.locator("#btn-send");
    const strip = page.locator("#failed-turn-strip");
    const openRoom = async (roomId) => {
      const before = await page.evaluate(() => ({
        active: document.querySelector('.bots-channel-btn[aria-current="true"]')?.dataset.channelId,
        pages: window.__TEST_STATE__.counts.bots_channel_page || 0,
      }));
      if (before.active === roomId) return;
      await switchRoom(roomId);
      await page.waitForFunction((n) => (window.__TEST_STATE__.counts.bots_channel_page || 0) >= n, before.pages + 1);
      await frames();
    };
    const setRoomMembers = async (roomId, botIds) => {
      await openRoom(roomId);
      await page.click("#btn-room-settings");
      await page.locator("#room-modal").waitFor({ state: "visible" });
      while (await page.locator('#room-modal-picks .bots-room-chip[aria-pressed="true"]').count() > 0) {
        await page.locator('#room-modal-picks .bots-room-chip[aria-pressed="true"]').first().click();
      }
      for (const botId of botIds) {
        await page.locator(`#room-modal-picks .bots-room-chip[data-bot-id="${botId}"]`).click();
      }
      await page.click("#btn-room-modal-save");
      await page.locator("#room-modal").waitFor({ state: "hidden" });
    };
    const startDelayedEdit = async (seq, mode, text) => {
      const gateName = mode === "fork" ? "forkGate" : "rewindGate";
      const countKey = mode === "fork" ? "bots_fork_channel" : "bots_rewind_channel";
      const prevCount = await page.evaluate(({ gateName: g, countKey: k }) => {
        window.__TEST_STATE__[g] = new Promise((resolve) => {
          window.__TEST_STATE__.resolveEditGate = resolve;
        });
        window.__TEST_STATE__.lastSendArgs = null;
        return window.__TEST_STATE__.counts[k] || 0;
      }, { gateName, countKey });
      const msg = page.locator(`#transcript-items .bots-msg[data-seq="${seq}"]`);
      await msg.locator(".bots-msg-edit-btn").click();
      await msg.locator(".bots-msg-edit-input").fill(text);
      await msg.locator(`.bots-msg-edit-${mode}-send`).click();
      await page.waitForFunction(
        ({ countKey: k, expected }) => (window.__TEST_STATE__.counts[k] || 0) === expected,
        { countKey, expected: prevCount + 1 },
      );
    };
    const finishDelayedEdit = async (expectedText) => {
      await page.evaluate(() => window.__TEST_STATE__.resolveEditGate?.());
      await page.waitForFunction((text) => window.__TEST_STATE__.lastSendArgs?.text === text, expectedText);
      await page.locator("#btn-send:not([disabled])").waitFor();
      return page.evaluate(() => window.__TEST_STATE__.lastSendArgs);
    };

    // 1. Room A with no bots of its own (bot-research selected) -> delayed rewind -> switch to discussion room B (chair bot-reviewer)
    await setRoomMembers("ch-main", ["bot-reviewer", "bot-research"]);
    await setRoomMembers("ch-design", []);
    await page.locator('#bots-list .bots-item', { hasText: "기획봇" }).click();
    await composer.fill("일반 방 씨앗 질문");
    await send.click();
    await page.locator("#btn-send:not([disabled])").waitFor();
    const designSeq1 = await page.evaluate(() => window.__TEST_STATE__.channelMessages["ch-design"].findLast((m) => m.kind === "human")?.seq);
    await startDelayedEdit(designSeq1, "rewind", "일반 A 되감기 중 B로 이동");
    await openRoom("ch-main");
    const req1 = await finishDelayedEdit("일반 A 되감기 중 B로 이동");
    expect(req1?.channel_id === "ch-design" && req1?.bot_id === "bot-research", `rewind normal A -> discussion B must send to A's selected bot-research, got ${JSON.stringify(req1)}`);
    expect(await composer.inputValue() === "" && await strip.isHidden(), "room B must stay clean after delayed rewind in room A");

    // 2. Opposite: discussion room A (chair bot-reviewer) while bot-research is active -> delayed rewind -> normal room B + persisted retry seq
    await openRoom("ch-main");
    await startDelayedEdit(3, "rewind", "토론 A 되감기 후 저장 실패 질문");
    await page.evaluate(() => {
      window.__TEST_STATE__.emitHumanDeltaOnSend = 955;
      window.__TEST_STATE__.emitTurnFailedOnSend = true;
      window.__TEST_STATE__.nextSendError = "execution_failed";
    });
    await openRoom("ch-design");
    const req2 = await finishDelayedEdit("토론 A 되감기 후 저장 실패 질문");
    expect(req2?.channel_id === "ch-main" && req2?.bot_id === "bot-reviewer", `rewind discussion A -> normal B must send to A's chair bot-reviewer, got ${JSON.stringify(req2)}`);
    expect(await strip.isHidden(), "room B must not show room A's Retry strip");
    await openRoom("ch-main");
    await strip.waitFor({ state: "visible" });
    expect((await strip.textContent()).includes("디자이너"), `persisted rewind Retry must name owning chair bot-reviewer, got ${await strip.textContent()}`);
    const retryBefore = await page.evaluate(() => window.__TEST_STATE__.retryCalls?.length || 0);
    await strip.getByRole("button", { name: "다시 시도" }).click();
    await page.waitForFunction((prev) => (window.__TEST_STATE__.retryCalls?.length || 0) === prev + 1, retryBefore);
    const retryCall = await page.evaluate(() => window.__TEST_STATE__.retryCalls.at(-1));
    expect(
      retryCall?.channel_id === "ch-main" && retryCall?.bot_id === "bot-reviewer" && retryCall?.trigger_seq === 955,
      `persisted rewind Retry must keep destination channel, chair bot, and confirmed seq 955, got ${JSON.stringify(retryCall)}`,
    );

    // 3. Normal room bot-selection change while rewind awaits keeps click-time recipient without clobbering new selection
    await openRoom("ch-design");
    await page.locator('#bots-list .bots-item', { hasText: "기획봇" }).click();
    await composer.fill("봇 변경 시험 씨앗");
    await send.click();
    await page.locator("#btn-send:not([disabled])").waitFor();
    const designSeq2 = await page.evaluate(() => window.__TEST_STATE__.channelMessages["ch-design"].findLast((m) => m.kind === "human")?.seq);
    await startDelayedEdit(designSeq2, "rewind", "일반 방 봇 변경 중 되감기");
    await page.locator('#bots-list .bots-item', { hasText: "디자이너" }).click();
    const req3 = await finishDelayedEdit("일반 방 봇 변경 중 되감기");
    expect(req3?.channel_id === "ch-design" && req3?.bot_id === "bot-research", `changing bot during rewind wait must keep click-time bot-research, got ${JSON.stringify(req3)}`);
    expect((await page.locator('#bots-list .bots-item[aria-current="true"]').textContent()).includes("디자이너"), "delayed edit send must not overwrite the bot the user switched to while waiting");

    // 4. @mention wins over destination discussion chair and switched room/bot during delayed fork
    await openRoom("ch-main");
    await page.locator('#bots-list .bots-item', { hasText: "기획봇" }).click();
    await page.evaluate(() => { window.__TEST_STATE__.nextForkMemberBotIds = ["bot-reviewer", "bot-research"]; });
    await startDelayedEdit(1, "fork", "@Studio Bot 멘션 우선 분기 질문");
    await openRoom("ch-design");
    const req4 = await finishDelayedEdit("@Studio Bot 멘션 우선 분기 질문");
    expect(req4?.channel_id === "ch-fork-1" && req4?.bot_id === "studio", `@mention must beat destination chair and switched room, got ${JSON.stringify(req4)}`);

    // 5. Fork destination room members decide chair (non-discussion fork vs discussion fork across switches)
    await openRoom("ch-design");
    await page.locator('#bots-list .bots-item', { hasText: "기획봇" }).click();
    const designSeq3 = await page.evaluate(() => window.__TEST_STATE__.channelMessages["ch-design"].findLast((m) => m.kind === "human")?.seq);
    await page.evaluate(() => { window.__TEST_STATE__.nextForkMemberBotIds = ["bot-research"]; });
    await startDelayedEdit(designSeq3, "fork", "일반 분기 방으로 전송");
    await openRoom("ch-main");
    const req5 = await finishDelayedEdit("일반 분기 방으로 전송");
    expect(req5?.channel_id === "ch-fork-2" && req5?.bot_id === "bot-research", `non-discussion fork destination must keep click-time bot-research, got ${JSON.stringify(req5)}`);

    await setRoomMembers("ch-main", ["bot-research", "bot-reviewer"]);
    await openRoom("ch-design");
    await page.locator('#bots-list .bots-item', { hasText: "기획봇" }).click();
    await page.evaluate(() => { window.__TEST_STATE__.nextForkMemberBotIds = ["bot-reviewer", "bot-research"]; });
    await startDelayedEdit(designSeq3, "fork", "토론 분기 방 진행자로 전송");
    await openRoom("ch-main");
    const req6 = await finishDelayedEdit("토론 분기 방 진행자로 전송");
    expect(req6?.channel_id === "ch-fork-3" && req6?.bot_id === "bot-reviewer", `discussion fork destination must pick returned chair bot-reviewer, got ${JSON.stringify(req6)}`);

    // 6. Deleted pinned bot must never be reassigned to another bot
    await openRoom("ch-design");
    await page.locator('#bots-list .bots-item', { hasText: "Studio Bot" }).click();
    const sendsBeforeMissing = await page.evaluate(() => window.__TEST_STATE__.counts.bots_send_message || 0);
    await startDelayedEdit(designSeq3, "rewind", "사라진 봇 확인 수정문");
    await openCard(page, "studio");
    await page.click("#btn-edit-bot");
    await page.click("#btn-modal-delete-bot");
    await page.click("#btn-modal-confirm-delete-bot");
    await page.locator("#bot-modal").waitFor({ state: "hidden" });
    await page.evaluate(() => window.__TEST_STATE__.resolveEditGate?.());
    await frames();
    const sendsAfterMissing = await page.evaluate(() => window.__TEST_STATE__.counts.bots_send_message || 0);
    expect(sendsAfterMissing === sendsBeforeMissing, `deleted pinned bot must not trigger bots_send_message to a fallback bot (${sendsBeforeMissing} -> ${sendsAfterMissing})`);
    expect(await strip.isVisible() && (await strip.textContent()).includes("사라진 봇 확인 수정문"), "deleted pinned bot edit must remain preserved in failed-edit strip rather than reassigned");
  }, "&v3-phase1");

  await stageB2Case(page, baseUrl, "210: consecutive pre-persist edit rejections preserve all edits, normal draft, files, and notes", async () => {
    const composer = page.locator("#composer-input");
    const send = page.locator("#btn-send");
    const strip = page.locator("#failed-turn-strip");
    const preview = strip.locator(".bots-failed-edit-text");
    await page.locator('#transcript-items .bots-msg[data-seq="5"]').waitFor();

    const rejectRewindEdit = async (seq, text, error = "runtime_budget") => {
      const msg = page.locator(`#transcript-items .bots-msg[data-seq="${seq}"]`);
      await msg.locator(".bots-msg-edit-btn").click();
      await msg.locator(".bots-msg-edit-input").fill(text);
      await page.evaluate((err) => { window.__TEST_STATE__.nextSendError = err; }, error);
      await msg.locator(".bots-msg-edit-rewind-send").click();
      await page.locator("#btn-send:not([disabled])").waitFor();
      await frames();
    };

    // 1. Keep normal draft + file + vault note while rejecting seq 3 then seq 1 in ch-main
    await attachFileAndVault("wiki/architecture", {
      path: "/Users/dev/acme/src/keep-both.js",
      display_path: "src/keep-both.js",
      line_start: null,
      line_end: null,
      byte_len: 48,
      truncated: false,
    });
    await composer.fill("작성 중인 다른 초안");
    await rejectRewindEdit(3, "첫 번째 수정문을 보존해 주세요.", "runtime_budget");
    expect(await composer.inputValue() === "작성 중인 다른 초안", "first rejected edit must preserve normal draft");
    expect(await page.locator("#composer-attachments .bots-attachment-chip").count() === 1, "first rejected edit must preserve file");
    expect(await page.locator('#composer-attachments .bots-vault-chip[data-vault-slug="wiki/architecture"]').count() === 1, "first rejected edit must preserve vault note");
    expect((await preview.allTextContents()).includes("첫 번째 수정문을 보존해 주세요."), "strip must show first rejected edit");

    await rejectRewindEdit(1, "두 번째 수정문도 보존해 주세요.", "rate_limit");
    expect(await composer.inputValue() === "작성 중인 다른 초안", "second rejected edit must preserve normal draft");
    expect(await page.locator("#composer-attachments .bots-attachment-chip").count() === 1, "second rejected edit must preserve file");
    expect(await page.locator('#composer-attachments .bots-vault-chip[data-vault-slug="wiki/architecture"]').count() === 1, "second rejected edit must preserve vault note");

    await switchRoom("ch-design");
    await switchRoom("ch-main");
    await frames();
    const beforeDismiss = await preview.allTextContents();
    expect(beforeDismiss.length === 1 && beforeDismiss[0] === "두 번째 수정문도 보존해 주세요.", `strip must show latest rejected edit before dismiss, got ${JSON.stringify(beforeDismiss)}`);

    // 2. Dismissing one reveals the earlier stored edit across room switches, then normal send + restore recovers it
    await strip.locator(".bots-failed-edit-dismiss").click();
    await frames();
    await switchRoom("ch-design");
    await switchRoom("ch-main");
    await frames();
    const afterDismiss = await preview.allTextContents();
    expect(afterDismiss.length === 1 && afterDismiss[0] === "첫 번째 수정문을 보존해 주세요.", `dismissing second edit must reveal first edit, got ${JSON.stringify(afterDismiss)}`);
    expect(await composer.inputValue() === "작성 중인 다른 초안", "dismissing second edit must still preserve normal draft");

    await send.click();
    await page.locator("#btn-send:not([disabled])").waitFor();
    await frames();
    const normalSent = await page.evaluate(() => window.__TEST_STATE__.lastSendArgs);
    expect(normalSent?.text === "[[wiki/architecture]]\n작성 중인 다른 초안" && normalSent?.attachments?.length === 1, `ordinary send must keep its own attachments and text, got ${JSON.stringify(normalSent)}`);
    expect(await composer.inputValue() === "", "composer must empty after ordinary send");
    expect((await preview.allTextContents())[0] === "첫 번째 수정문을 보존해 주세요.", "first edit must still remain after ordinary send");

    await strip.locator(".bots-failed-edit-restore").click();
    await frames();
    expect(await composer.inputValue() === "첫 번째 수정문을 보존해 주세요.", "restore must recover remaining first edit");
    expect(await strip.isHidden(), "strip must hide after restoring final edit");

    // 3. Restoring one from two consecutive rejections also reveals and preserves the remaining edit
    await composer.fill("씨앗 질문 가");
    await send.click();
    await page.locator("#btn-send:not([disabled])").waitFor();
    const seqA = await page.evaluate(() => window.__TEST_STATE__.channelMessages["ch-main"].findLast((m) => m.kind === "human")?.seq);
    await composer.fill("씨앗 질문 나");
    await send.click();
    await page.locator("#btn-send:not([disabled])").waitFor();
    const seqB = await page.evaluate(() => window.__TEST_STATE__.channelMessages["ch-main"].findLast((m) => m.kind === "human")?.seq);

    await composer.fill("보존할 일반 글");
    await rejectRewindEdit(seqB, "연속 거절 나", "runtime_budget");
    await rejectRewindEdit(seqA, "연속 거절 가", "runtime_budget");
    await send.click();
    await page.locator("#btn-send:not([disabled])").waitFor();
    await frames();
    expect(await composer.inputValue() === "", "composer must empty after sending normal text");
    await strip.locator(".bots-failed-edit-restore").click();
    await frames();
    expect(await composer.inputValue() === "연속 거절 가", "restore must bring back the latest rejected edit first");
    expect((await preview.allTextContents())[0] === "연속 거절 나", "restoring one rejected edit must immediately reveal the earlier preserved edit");

    await send.click();
    await page.locator("#btn-send:not([disabled])").waitFor();
    await frames();
    expect((await preview.allTextContents())[0] === "연속 거절 나", "sending restored edit must not discard or revive the earlier preserved edit");
    await strip.locator(".bots-failed-edit-restore").click();
    await frames();
    expect(await composer.inputValue() === "연속 거절 나", "second restore must recover the earlier preserved edit");
    expect(await strip.isHidden(), "strip must hide after restoring both edits");
  }, "&v3-phase1");
}

async function checkBotDraftRecovery(page, baseUrl) {
  const composer = page.locator("#composer-input");
  const send = page.locator("#btn-send");
  const design = page.locator('.bots-channel-btn[data-channel-id="ch-design"]');
  const main = page.locator('.bots-channel-btn[data-channel-id="ch-main"]');
  const rows = page.locator("#transcript-items .bots-msg");
  const frames = () => page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
  const question = page.locator('.bots-msg[data-seq="3"]');
  const edit = question.locator(".bots-msg-edit-input");
  await stageB2Case(page, baseUrl, "clearing history leaves the unsent draft alone", async () => {
    await composer.fill("not part of the history");
    await page.evaluate(() => {
      const state = window.__TEST_STATE__;
      state.pickedFiles = [{ path: "src/draft.txt", display_path: "draft.txt" }];
    });
    await page.click("#btn-attach-files");
    await page.evaluate(() => window.__TEST_STATE__.deltaListener({ kind: "channel_cleared", channel_id: "ch-main" }));
    await frames();
    expect(!await rows.count() && await composer.inputValue() === "not part of the history"
      && (await page.innerText("#composer-attachments")).includes("draft.txt"), "clearing messages is not an instruction to discard an unsent draft");
  }, "&v3-phase1");
  await stageB2Case(page, baseUrl, "an unrelated busy bot cannot queue a free recipient's question", async () => {
    await page.evaluate(() => window.__TEST_STATE__.deltaListener({
      kind: "turn_streaming", bot_id: "bot-research", channel_id: "ch-design", mood: "working",
    }));
    await frames();
    await composer.fill("@bot-reviewer check");
    expect(await send.getAttribute("data-mode") === "send", "the tagged bot is free despite the selected bot being busy elsewhere");
    await composer.press("Enter");
    expect(await page.evaluate(() => window.__TEST_STATE__.lastSendArgs?.bot_id === "bot-reviewer"), "send to the tagged bot without enqueuing");
  }, "&v3-phase1");
  await stageB2Case(page, baseUrl, "a failed room read leaves no actions from the previous room", async () => {
    await page.evaluate(() => {
      const s = window.__TEST_STATE__;
      s.channelPageGate = { "ch-design": new Promise((_, fail) => { s.failRead = fail; }) };
    });
    await design.click();
    await composer.fill("design draft");
    expect(await rows.count() === 0 && await send.isDisabled(), "previous transcript and actions disappear before the new read finishes");
    await page.evaluate(() => window.__TEST_STATE__.failRead("page failed"));
    await frames();
    await composer.press("Enter");
    expect(!await page.evaluate(() => window.__TEST_STATE__.lastSendArgs) && !await rows.count(), "failed room never submits or offers an old reply");
    await page.click("#btn-reload-transcript");
    await rows.first().waitFor();
    expect((await rows.first().innerText()).includes("ch-design") && await composer.inputValue() === "design draft" && await send.isEnabled(), "reloading reads only the destination and preserves typing");
  }, "&v3-phase1");
  await stageB2Case(page, baseUrl, "slow attachments belong to the question being composed", async () => {
    await composer.fill("with files");
    await page.evaluate(() => {
      const s = window.__TEST_STATE__;
      s.pickedFiles = [{ path: "src/first.txt", display_path: "first.txt" }];
      s.pickFilesGate = new Promise((done) => { s.releasePick = done; });
      s.dropFilesGate = new Promise((done) => { s.releaseDrop = done; });
      s.dragDropListener({ payload: { paths: ["/Users/dev/acme/second.txt"] } });
    });
    await page.click("#btn-attach-files");
    await composer.press("Enter");
    await composer.press("Control+Shift+Enter");
    expect(await send.isDisabled() && !await page.evaluate(() => window.__TEST_STATE__.lastSendArgs), "keyboard and button must wait for all files");
    await page.evaluate(() => window.__TEST_STATE__.releasePick());
    await frames();
    expect(await send.isDisabled(), "finishing one of two preparations does not unblock send");
    await design.click();
    expect(await send.isEnabled(), "another room can send");
    await main.click();
    await page.evaluate(() => window.__TEST_STATE__.releaseDrop());
    await send.click();
    const sent = await page.evaluate(() => window.__TEST_STATE__.lastSendArgs);
    expect(sent?.text === "with files" && sent.attachments?.length === 2 && sent.attachments.some((a) => a.path.endsWith("first.txt")), "both files must accompany their original question");
    await composer.fill("@bot-reviewer no files");
    await send.click();
    expect(!await page.evaluate(() => window.__TEST_STATE__.lastSendArgs?.attachments), "no prepared file leaks to a later recipient");
  }, "&v3-phase1");
  await stageB2Case(page, baseUrl, "the newest usage request wins even when the total fell", async () => {
    await page.press("#room-details > summary", "Enter");
    await page.evaluate(() => {
      const s = window.__TEST_STATE__;
      const bridge = window.__BOTS_BRIDGE__;
      const invoke = bridge.invoke;
      s.usageReads = [];
      bridge.invoke = (cmd, ...args) => cmd === "bots_channel_usage_rollup"
        ? new Promise((done) => s.usageReads.push((n) => done({ channel_id: "ch-main", total_turns: 1, total_input_tokens: n })))
        : invoke(cmd, ...args);
    });
    for (const seq of [6, 7]) {
      await page.evaluate((seq) => window.__TEST_STATE__.deltaListener({
        kind: "turn_completed", channel_id: "ch-main", bot_id: "bot-research",
        message: { seq, channel_id: "ch-main", sender_id: "bot-research", kind: "bot", text: "response", created_at_ms: Date.now() },
      }), seq);
      await frames();
    }
    await page.evaluate(() => {
      const reads = window.__TEST_STATE__.usageReads;
      reads[1](117);
      reads[0](338);
    });
    await frames();
    expect((await page.innerText("#room-usage-rollup")).includes("117"), "old rollups cannot overwrite a newer one");
  }, "&v3-phase1");
  for (const mode of ["rewind", "fork"]) {
    await stageB2Case(page, baseUrl, `edited ${mode}: keep verified files apart from an occupied composer`, async () => {
      await composer.fill("unrelated draft");
      await page.evaluate(() => {
        const s = window.__TEST_STATE__;
        s.pickedFiles = [{ path: "src/other.txt", display_path: "other.txt" }];
        s.nextSendError = "runtime_budget";
      });
      await page.click("#btn-attach-files");
      await question.locator(".bots-msg-edit-btn").click();
      await edit.fill("amended");
      expect((await question.innerText()).includes("original.txt"), "the original file stays visible during edit");
      await question.locator(`.bots-msg-edit-${mode}-send`).click();
      await page.waitForFunction(() => window.__TEST_STATE__.lastSendArgs?.text === "amended");
      await frames();
      const { call, sent } = await page.evaluate((mode) => {
        const s = window.__TEST_STATE__;
        return { call: (mode === "fork" ? s.forkCalls : s.rewindCalls).at(-1), sent: s.lastSendArgs };
      }, mode);
      expect(call.edit_attachments?.seq === 3 && call.edit_attachments.bot_id === sent.bot_id && sent.attachments?.length === 1
        && sent.attachments[0].retry_fingerprint === "saved-range" && sent.attachments[0].line_start === 2, "check the original question before changing rooms and again at send");
      if (mode === "rewind") {
        expect(await composer.inputValue() === "unrelated draft" && (await page.innerText("#composer-attachments")).includes("other.txt"), "do not replace the open draft");
        await page.click("#btn-undo-rewind");
        await page.locator('.bots-msg[data-seq="5"]').waitFor();
        expect(await rows.count() === 5, "a refusal before persistence keeps the real undo backup available");
        await composer.fill("");
        await page.click(".bots-attachment-remove");
        await page.click(".bots-failed-edit-restore");
      }
      expect(await composer.inputValue() === "amended" && (await page.innerText("#composer-attachments")).includes("original.txt"), "failed edit restores the original file with the new text");
      await send.click();
      await page.locator("#btn-send:not([disabled])").waitFor();
      expect(await page.evaluate(() => window.__TEST_STATE__.lastSendArgs.attachments?.[0].retry_fingerprint === "saved-range"), "recovered file must still use verification");
      if (mode === "fork") {
        await main.click();
        expect(await composer.inputValue() === "unrelated draft" && (await page.innerText("#composer-attachments")).includes("other.txt"), "fork leaves draft and file in the source room");
      }
    }, "&v3-phase1&edit-files");
  }
  await stageB2Case(page, baseUrl, "a changed attachment needs a new selection before rewinding", async () => {
    await page.evaluate(() => {
      const s = window.__TEST_STATE__;
      s.rewindGate = () => { throw "attachment_retry_reselect"; };
      s.pickedFiles = [{ path: "src/replacement.txt", display_path: "replacement.txt" }];
    });
    await question.locator(".bots-msg-edit-btn").click();
    await edit.fill("keep this edit");
    await question.locator(".bots-msg-edit-rewind-send").click();
    expect(await rows.count() === 5 && await edit.inputValue() === "keep this edit" && !await page.evaluate(() => window.__TEST_STATE__.lastSendArgs), "keep the discussion and edit on refusal");
    await question.getByRole("button", { name: "파일 다시 첨부" }).click();
    await question.locator(".bots-msg-edit-rewind-send").click();
    await page.waitForFunction(() => window.__TEST_STATE__.lastSendArgs?.text === "keep this edit");
    expect(await page.evaluate(() => window.__TEST_STATE__.lastSendArgs.attachments?.[0].path === "src/replacement.txt"), "explicit reselection replaces the original file");
  }, "&v3-phase1&edit-files");
}

async function checkBotOwnership(page, baseUrl) {
  const pick = (id) => page.click(`.bots-item[data-bot-id="${id}"]`);
  const save = page.locator("#btn-save-docs");
  const role = page.locator("#doc-role-md");
  const memory = page.locator("#doc-memory-md");
  const reviewer = "bot-reviewer";
  const research = "bot-research";
  await stageB2Case(page, baseUrl, "documents: a failed or outstanding read cannot save the previous bot", async () => {
    await openCard(page, research);
    await role.fill("unfinished role");
    await page.evaluate(() => {
      const state = window.__TEST_STATE__;
      state.readDocsGate = { "bot-reviewer": new Promise((done) => { state.resumeRead = done; }) };
      state.readDocsError = { "bot-reviewer": "read failed" };
    });
    await pick(reviewer);
    expect(await role.isDisabled() && await memory.isDisabled() && await save.isDisabled(), "lock documents before the read");
    expect(!await role.inputValue() && !await memory.inputValue(), "never show the previous owner's text");
    await page.evaluate(() => window.__TEST_STATE__.resumeRead());
    await page.waitForFunction(() => document.querySelector("#inspector-feedback").textContent);
    await save.dispatchEvent("click");
    expect(await save.isDisabled() && !await page.evaluate(() => window.__TEST_STATE__.saveDocsCalls?.length), "a rejected read is not an empty document");
    await page.evaluate(() => { window.__TEST_STATE__.readDocsError = null; });
    await page.click("#btn-reload-docs");
    await page.waitForFunction(() => document.querySelector("#doc-role-md").value.includes("Check security"));
    expect(await save.isEnabled(), "retry enables editing the selected bot");
    await pick(research);
    await page.waitForFunction(() => !document.querySelector("#btn-save-docs").disabled);
    expect(await role.inputValue() === "unfinished role", "a manual switch keeps the original bot's draft");
  });
  await stageB2Case(page, baseUrl, "documents: a save cannot repaint a different inspector", async () => {
    await openCard(page, research);
    await page.evaluate(() => {
      const state = window.__TEST_STATE__;
      state.saveDocsGate = new Promise((done) => { state.finishSave = done; });
    });
    await role.fill("pending save");
    await save.click();
    await pick(reviewer);
    await page.waitForFunction(() => document.querySelector("#doc-role-md").value.includes("Check security"));
    await page.evaluate(() => window.__TEST_STATE__.finishSave());
    await page.waitForFunction(() => window.__TEST_STATE__.docs["bot-research"].role_md === "pending save");
    expect((await role.inputValue()).includes("Check security"), "the other bot's save response must not supply this role");
    await save.click();
    const sent = await page.evaluate(() => window.__TEST_STATE__.saveDocsCalls.at(-1));
    expect(sent.bot_id === reviewer && sent.role_md.includes("Check security"), "save uses the visible document owner");
  });
  await stageB2Case(page, baseUrl, "a pending bot edit owns its role even after another form opens", async () => {
    await page.evaluate(() => {
      const s = window.__TEST_STATE__;
      s.docs["bot-reviewer"].role_md = s.docs["bot-research"].role_md;
      s.updateGate = new Promise((done) => { s.finishUpdate = done; });
    });
    const edit = async (id, text) => {
      await openCard(page, id);
      await page.click("#btn-edit-bot");
      await page.fill("#form-role-md", text);
    };
    await edit(research, "First role");
    await page.click("#btn-submit-bot");
    await page.waitForFunction(() => window.__TEST_STATE__.counts.bots_update);
    expect(await page.isDisabled("#btn-submit-bot"), "the person cannot submit a pending bot edit twice");
    await page.keyboard.press("Escape");
    await page.click("#btn-bot-discard-close");
    await edit(reviewer, "Second role");
    await page.evaluate(() => window.__TEST_STATE__.finishUpdate());
    await page.waitForFunction(() => window.__TEST_STATE__.saveDocsCalls?.length);
    const stored = await page.evaluate(() => window.__TEST_STATE__.docs["bot-research"].role_md);
    expect(stored === "First role" && await page.isVisible("#bot-modal") && await page.inputValue("#form-role-md") === "Second role",
      "the receipt must neither read nor close the next editor, even with identical original roles");
  });
  await stageB2Case(page, baseUrl, "a bot deletion cannot close another bot's editor", async () => {
    await page.evaluate(() => {
      const s = window.__TEST_STATE__;
      s.deleteGate = new Promise((done) => { s.finishDelete = done; });
      s.mainRoom = { id: "ch-main", member_bot_ids: ["bot-reviewer", "studio"] };
    });
    await openCard(page, research);
    await page.click("#btn-edit-bot");
    await page.click("#btn-modal-delete-bot");
    await page.click("#btn-modal-confirm-delete-bot");
    expect(await page.isDisabled("#btn-modal-confirm-delete-bot"), "do not offer to delete the same bot twice");
    await page.keyboard.press("Escape");
    await page.keyboard.press("Escape");
    await openCard(page, reviewer);
    await page.click("#btn-edit-bot");
    await page.fill("#form-role-md", "New role");
    await page.evaluate(() => window.__TEST_STATE__.finishDelete());
    await page.locator(`#bots-list [data-bot-id="${research}"]`).waitFor({ state: "detached" });
    expect(await page.isVisible("#bot-modal") && await page.inputValue("#form-role-md") === "New role"
      && await page.locator("#room-members > li").count() === 2, "update the deleted bot's room, not the next editor");
  });
  await stageB2Case(page, baseUrl, "documents: the version seen is the only version a save may replace", async () => {
    await openCard(page, research);
    await page.fill("#memory-threads", "draft");
    await page.evaluate(() => {
      window.__TEST_STATE__.docs["bot-research"].memory_md += "- elsewhere\n";
    });
    await save.click();
    const stored = () => page.evaluate(() => window.__TEST_STATE__.docs["bot-research"].memory_md);
    await page.locator("#memory-conflict").waitFor();
    expect((await stored()).includes("elsewhere") && (await memory.inputValue()).includes("draft"), "the disk edit and the draft both survive");
    await save.click();
    expect((await stored()).includes("elsewhere") && (await page.innerText("#memory-conflict")).includes("elsewhere"), "show the other version before a deliberate replacement");
    await page.fill("#memory-threads", "draft\nelsewhere");
    await save.click();
    expect((await stored()).endsWith("- draft\n- elsewhere\n"), "save the person's resolution");
  });
  await stageB2Case(page, baseUrl, "documents: sending elsewhere keeps the draft and a conclusion cannot overwrite it", async () => {
    await openCard(page, research);
    await role.fill("unsaved role");
    await page.fill("#memory-facts", "unsaved decision");
    expect((await memory.inputValue()).startsWith("## Confirmed Facts\n- unsaved decision\n"), "plain text belongs under the selected heading");
    await page.fill("#composer-input", "@디자이너 확인");
    await page.click("#btn-send");
    await page.waitForFunction(() => window.__TEST_STATE__.lastSendArgs?.bot_id === "bot-reviewer");
    expect(await page.locator("#active-bot-name").innerText() === "기획봇", "asking another bot leaves the open card where it is");
    await pick(reviewer);
    await pick(research);
    expect(await role.inputValue() === "unsaved role" && (await memory.inputValue()).includes("unsaved decision"), "mention preserves both unsaved fields");
    const append = page.locator(".bots-btn-memory-save").first();
    await append.click();
    expect(!await page.evaluate(() => window.__TEST_STATE__.appendMemoryCalls?.length), "the saved marker cannot outrun a conflicting memory edit");
    expect(await append.isEnabled(), "the proposal remains available after a conflict");
    await save.click();
    await append.click();
    await page.waitForFunction(() => document.querySelector(".bots-btn-memory-save")?.dataset.saved === "true");
    expect((await memory.inputValue()).includes("품질 기준") && (await memory.inputValue()).includes("unsaved decision"), "both changes survive in order");
  }, "&discussion");
  for (const members of [[], ["bot-first", "bot-second"]]) {
    await stageB2Case(page, baseUrl, `new bot: use returned room with ${members.length} members`, async () => {
      for (const name of ["First", "Second"]) {
        await page.click("#btn-new-bot");
        await page.fill("#form-bot-name", name);
        await page.fill("#form-bot-summary", "Review");
        await page.evaluate((ids) => {
          window.__TEST_STATE__.mainRoom = { id: "ch-main", member_bot_ids: ids };
        }, name === "Second" ? members : []);
        await page.click("#btn-submit-bot");
        await page.locator("#bot-modal").waitFor({ state: "hidden" });
      }
      expect(await page.locator("#room-members > li").count() === members.length, "member count follows the returned roster, not the registry");
      await page.click("#btn-room-settings");
      await page.fill("#room-modal-topic", "Review");
      await page.click("#btn-room-modal-save");
      await page.locator("#room-modal").waitFor({ state: "hidden" });
      expect(await page.evaluate(() => window.__TEST_STATE__.metaCalls.at(-1).member_bot_ids === null), "a topic edit makes no membership choice");
      await page.fill("#composer-input", "Review this");
      await page.click("#btn-send");
      const target = await page.evaluate(() => window.__TEST_STATE__.lastSendArgs?.bot_id);
      expect(target === (members[0] || "bot-second"), `unexpected first recipient after creation: ${target}`);
    }, "&empty");
  }
}

async function main() {
  if (!process.env.BOTS_SHOTS_ONLY) await checkBotsCatalogs();
  await mkdir(SCREENSHOT_DIR, { recursive: true });
  const chromium = await loadChromium();

  const server = createServer(async (req, res) => {
    try {
      const cleanPath = (req.url || "/").split("?")[0].replace(/^\/+/, "");
      const rel = cleanPath || "bots/index.html";
      const filePath = resolve(UI_ROOT, rel);
      if (!filePath.startsWith(UI_ROOT)) {
        res.writeHead(403).end();
        return;
      }
      const data = await readFile(filePath);
      res.writeHead(200, { "Content-Type": MIME[extname(filePath)] || "application/octet-stream" });
      res.end(data);
    } catch {
      res.writeHead(404).end();
    }
  });

  await new Promise((ok) => server.listen(0, "127.0.0.1", ok));
  const port = server.address().port;
  const baseUrl = `http://127.0.0.1:${port}/bots/index.html`;

  const browser = await chromium.launch();
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  const errors = [];
  page.on("console", (msg) => {
    if (msg.type() === "error") errors.push(`console.error: ${msg.text()}`);
  });
  page.on("pageerror", (err) => errors.push(`pageerror: ${err.message}`));

  await page.addInitScript(() => {
    const query = new URLSearchParams(window.location.search);
    window.__ALLOW_SYNTHETIC_TESTS__ = true;
    const state = {
      counts: {},
      createdPayloads: [],
      autogenRequests: [],
      personHeadersSeen: [],
      docs: {
        "bot-research": {
          bot_id: "bot-research",
          role_md: "# Research Bot\nVerify hypotheses against real code before answering.",
          memory_md: "## Confirmed Facts\n- ZeroCode uses snake_case everywhere.\n\n## Active Decisions\n- Multiplex codex app-server threads.\n\n## Open Threads\n",
          role_bytes: 73,
          memory_bytes: 121,
          cursor: { last_role_hash: null, last_memory_hash: null, compaction_epoch: 0 },
        },
        "bot-reviewer": {
          bot_id: "bot-reviewer",
          role_md: "# Reviewer Bot\nCheck security, memory ceilings, and Windows parity.",
          memory_md: "## Confirmed Facts\n\n## Active Decisions\n\n## Open Threads\n",
          role_bytes: 68,
          memory_bytes: 55,
          cursor: { last_role_hash: null, last_memory_hash: null, compaction_epoch: 0 },
        },
      },
      bootstrap: {
        registry: {
          schema_version: 1,
          bots: [
            {
              id: "bot-research",
              name: "Research Bot",
              summary: "Explores repos & benchmarks performance.",
              appearance: { shape: "cloud", palette: "sky", mood: "idle" },
              binding: { provider: "claude", account_id: "profile-c1", model: "claude-sonnet-4", effort: "high" },
              workspace_path: "/Users/dev/acme",
              created_at_ms: 1700000000000,
              updated_at_ms: 1700000000000,
            },
            {
              id: "bot-reviewer",
              name: "Reviewer Bot",
              summary: "Audits diff quality and leaks.",
              appearance: { shape: "catbot", palette: "violet", mood: "idle" },
              binding: { provider: "codex", account_id: null, model: "gpt-6.2-astra", effort: "high" },
              workspace_path: "/Users/dev/acme",
              created_at_ms: 1700000001000,
              updated_at_ms: 1700000001000,
            },
          ],
        },
        accounts: [
          { provider: "codex", id: "profile-a1", short_id: "p…a1", label: "Work Codex", signed_in: true, active: true },
          { provider: "claude", id: "profile-c1", short_id: "p…c1", label: "Team Claude", signed_in: true, active: true },
          { provider: "antigravity", id: "profile-g1", short_id: "p…g1", label: "Agy Slot", signed_in: true, active: true },
        ],
        providers: [
          { provider: "codex", wire_kind: "app_server", supports_effort: false, supports_multiplexing: true, requires_slot_serialization: false, runnable: true, reports_system_login: true },
          { provider: "claude", wire_kind: "claude_stream", supports_effort: true, supports_multiplexing: false, requires_slot_serialization: false, runnable: true, reports_system_login: false },
          { provider: "antigravity", wire_kind: "pending", supports_effort: true, supports_multiplexing: false, requires_slot_serialization: true, runnable: true, reports_system_login: false },
        ],
        oauth_connections: [
          { id: "google", label: "Google", source: "google", signed_in: true, account_hint: "dev@example.com", runnable_in_bots: true },
          { id: "openai_oauth", label: "OpenAI", source: "zo", signed_in: true, runnable_in_bots: false },
        ],
        lineup: {
          codex: [
            { provider: "openai", id: "gpt-6.2-astra", efforts: ["low", "medium", "high"] },
            { provider: "openai", id: "gpt-6-astra", efforts: ["medium", "high"] },
          ],
          claude: [
            { provider: "anthropic", id: "claude-sonnet-4", efforts: ["medium", "high", "max"] },
            { provider: "anthropic", id: "claude-opus-4", efforts: ["low", "medium", "high", "max"] },
          ],
        },
        active_channel_id: "ch-main",
        channels: ["ch-main", "arch-review", "ch-design"],
        recent_page: {
          messages: [
            {
              seq: 1,
              channel_id: "ch-main",
              sender_id: "bot-research",
              kind: "bot",
              text: "Ready in warm dual-window mode with zero idle CLI processes.",
              reply_to_seq: null,
              created_at_ms: 1700000002000,
            },
          ],
          next_before_offset: null,
          has_more: false,
        },
        moods: { "bot-research": "idle", "bot-reviewer": "idle" },
        approvals: [
          {
            id: "appr-1",
            bot_id: "bot-research",
            channel_id: "ch-main",
            tool: "browser",
            summary: "Example login page requires confirmation or Take Control.",
            created_at_ms: 1700000003000,
            status: "pending",
          },
        ],
        max_room_members: query.has("small-roster") ? 2 : 6,
        approval_limit_ms: 300000,
        last_lines: {},
        room_modes: ["auto", "free", "everyone", "discuss", "delegate", "review"].map((id) => ({
          id, starts_together: !["auto", "delegate"].includes(id),
          uses_chair: ["auto", "discuss", "delegate"].includes(id),
        })),
        min_routine_interval_ms: 900000,
        max_active_routines: 20,
        routines_revision: 0,
        routines: [
          {
            spec: {
              id: "r-init-1",
              bot_id: "bot-research",
              channel_id: "ch-main",
              prompt: "Check flaky CI build",
              interval_ms: 900000,
              enabled: true,
            },
            next_run_ms: 1700000900000,
            last_run_ms: 1700000000000,
            consecutive_failures: 10,
            paused_for_fatigue: true,
          },
        ],
        runtime_budget: { active_processes: 0, max_processes: 3, idle_processes: 0, active_turns: 0 },
        max_composer_attachments: 3,
        memory_headings: ["## Confirmed Facts", "## Active Decisions", "## Open Threads"],
        max_memory_bytes: 8192,
        max_backup_accounts: 3,
      },
      holdSendForBot: null,
      pendingSend: null,
      // The person's ZeroCode settings as `settings_snapshot` answers them: the window's theme and language.
      settings: { theme: "dark", locale: "ko", system_locale: "ko" },
    };

    const stageB2 = query.has("stage-b2");
    if (stageB2) {
      const [research, designer] = state.bootstrap.registry.bots;
      Object.assign(research, { name: "기획봇", summary: "요구 사항을 검토합니다." });
      Object.assign(designer, { name: "디자이너", summary: "화면 구성을 제안합니다." });
      state.bootstrap.registry.bots.push({ ...designer, id: "studio", name: "Studio Bot", summary: "시안을 비교합니다.", binding: { ...designer.binding, account_id: "fixture-subscription" } });
      Object.assign(state.bootstrap.accounts[0], { id: "", is_system: true, short_id: "api-key", label: "예제 API 계정", auth_kind: "api-key" });
      Object.assign(state.bootstrap.accounts[1], { label: "예제 구독 계정", short_id: "", auth_kind: "oauth" });
      state.bootstrap.accounts.push({ provider: "codex", id: "fixture-subscription", label: "예제 구독 프로필", signed_in: true, active: false, auth_kind: "oauth" });
      state.bootstrap.approvals = [];
      state.bootstrap.recent_page.messages[0].text = "초안을 읽었습니다. 화면 구성부터 함께 검토해 볼까요?";
      state.bootstrap.routines[0].spec.prompt = "새 시안 확인";
      state.bootstrap.pending_relays = [{ channel_id: "ch-design", waiting_peer_ids: ["bot-reviewer"], total_replies_used: 2, max_replies: 2 }];
      state.bootstrap.queued_messages = [
        { id: "saved-1", bot_id: research.id, channel_id: "ch-main", text: "시안 두 가지를 비교해 주세요.", status: "stopped_on_restart" },
        { id: "saved-2", bot_id: research.id, channel_id: "ch-design", text: "작은 화면에서 버튼 위치를 다시 확인해 주세요.", status: "stopped_on_restart" },
        { id: "saved-3", bot_id: designer.id, channel_id: "ch-main", text: "디자이너의 다음 요청", status: "pending" },
      ].map((item, index) => ({ ...item, force_reanchor: false, created_ms: 1700000100000 + index }));
      state.queueCalls = [];
      state.nextQueueId = 0;
      state.emitQueueUpdate = (bot_id) => state.deltaListener({ kind: "queue_updated", bot_id, queued_messages: structuredClone(state.bootstrap.queued_messages) });
    }
    if (stageB2 && query.has("audit")) {
      // The audit scene (12-09): an account whose name repeats its address, two bots that share a display name,
      // and no waiting messages or relays.
      const [, reviewer] = state.bootstrap.registry.bots;
      Object.assign(state.bootstrap.accounts[1], { label: "dev@example.com · dev@example.com's Organization", short_id: "a…27-0" });
      state.bootstrap.registry.bots.push({ ...reviewer, id: "twin", summary: "같은 이름을 가진 다른 봇입니다." });
      state.bootstrap.moods.twin = "idle";
      state.bootstrap.queued_messages = [];
      state.bootstrap.pending_relays = [];
    }
    if (stageB2 && query.has("chrome")) {
      // The chrome scene (12-09): a bot on the single-login wire beside the fixture's Claude and Codex ones.
      const [, reviewer] = state.bootstrap.registry.bots;
      state.bootstrap.registry.bots.push({ ...reviewer, id: "agy-bot", name: "슬롯 봇", summary: "로그인 하나를 나눠 씁니다.", binding: { provider: "antigravity", account_id: null, model: "gemini-3", effort: null } });
      state.bootstrap.moods["agy-bot"] = "idle";
    }
    if (stageB2 && query.has("bubbles")) {
      // The bubbles scene (1.1.202): two days of talk - a question and its answer in two parts, a relay, a late reply,
      // a turn that did not run - in rooms the person named in Korean.
      const at = Date.UTC(2026, 2, 3, 12, 10, 0);
      const say = (seq, sender_id, kind, text, created_at_ms, reply_to_seq = null) =>
        ({ seq, channel_id: "ch-main", sender_id, kind, text, reply_to_seq, created_at_ms });
      state.bootstrap.recent_page.messages = [
        say(1, "person", "human", "릴레이는 어떻게 이어지나요?", at),
        say(2, "bot-research", "bot", "**두 단계**로 이어져요:\n\n- 먼저 제가 답하고\n- 다음 봇이 이어 말해요\n\n`최대 2번`까지만요.", at + 30_000, 1),
        say(3, "bot-research", "bot", "멈추고 싶으면 언제든 누르세요.", at + 90_000),
        say(4, "bot-reviewer", "peer_relay", "이어서 말할게요. 화면에서는 버튼 하나로 보입니다.", at + 180_000, 3),
        say(5, "person", "human", "고마워요!", at + 240_000),
        say(6, "bot-research", "bot", "천만에요.", at + 20 * 60_000, 1),
        say(7, "person", "human", "내일 이어서 해요", at + 86_400_000),
        say(8, "bot-research", "turn_failed", "run", at + 86_400_000 + 20_000, 7),
      ];
      state.bootstrap.queued_messages = [];
      state.bootstrap.pending_relays = [];
      state.bootstrap.channels = ["ch-main", "ch-3f9a7c10", "ch-design"];
      state.bootstrap.channel_infos = [
        { id: "ch-3f9a7c10", display_name: "기획 회의방" },
        { id: "ch-design", display_name: "디자인 리뷰" },
      ];
    }
    if (stageB2 && query.has("antigravity-chair")) {
      const chair = state.bootstrap.registry.bots.find((bot) => bot.id === "bot-research");
      if (chair) chair.binding.provider = "antigravity";
    }
    if (stageB2 && query.has("discussion")) {
      // The discussion scene (1.1.202 slice 2): a room of three bots with a topic, a question each of them answered in
      // turn, the chair's conclusion card, and a room of one bot beside it.
      const [, reviewer] = state.bootstrap.registry.bots;
      state.bootstrap.registry.bots.push({
        ...reviewer, id: "bot-writer", name: "문서봇", summary: "결과를 문서로 정리합니다.",
        appearance: { shape: "sprout", palette: "amber", mood: "idle" },
      });
      state.bootstrap.moods["bot-writer"] = "idle";
      const at = Date.UTC(2026, 2, 3, 12, 10, 0);
      const say = (seq, sender_id, kind, text, created_at_ms, reply_to_seq = null) =>
        ({ seq, channel_id: "ch-main", sender_id, kind, text, reply_to_seq, created_at_ms });
      state.bootstrap.recent_page.messages = [
        say(1, "person", "human", "새 제품은 어떤 순서로 내놓는 게 좋을까요?", at),
        say(2, "bot-research", "bot", "시장 반응을 먼저 봐야 해서 **베타 공개**부터를 권해요.", at + 20_000, 1),
        say(3, "bot-reviewer", "bot", "베타는 좋지만 품질 기준 없이 열면 후기가 갈려요. 기준을 먼저 정해요.", at + 50_000, 1),
        say(4, "bot-writer", "bot", "공개 전에 안내 문서 초안은 제가 준비할게요.", at + 80_000, 1),
        say(5, "bot-research", "discussion_conclusion",
          "CONCLUSION: 품질 기준을 먼저 정하고, 통과하면 베타를 공개해요.\nDISSENT: 리뷰봇은 베타 기간을 2주로 줄이자고 했어요.\nNEXT:\n- 품질 기준 3가지 정하기\n- 안내 문서 초안 작성", at + 110_000, 1),
      ];
      state.bootstrap.queued_messages = [];
      state.bootstrap.pending_relays = [];
      state.bootstrap.channels = ["ch-main", "ch-3f9a7c10", "ch-design"];
      state.bootstrap.channel_infos = [
        {
          id: "ch-main",
          display_name: null,
          topic: "신제품 출시 순서 정하기",
          member_bot_ids: ["bot-research", "bot-reviewer", "bot-writer"],
          ...(query.has("no-turn-caps") ? { discussion_max_turns: null, extra_round_max_turns: null, delegation_max_turns: null } : {}),
        },
        { id: "ch-3f9a7c10", display_name: "기획 회의방", topic: null, member_bot_ids: [] },
        { id: "ch-design", display_name: "디자인 리뷰", topic: null, member_bot_ids: ["bot-reviewer"] },
      ];
    }
    if (stageB2 && query.has("delegation")) {
      // The delegation scene (1.1.203): a room of five bots, the chair first, in which the chair split two requests of the
      // person's. The first is finished and closed by its result card. In the second one member has finished, one is at work
      // (the page is told so), one waits on a card the person has not answered, and one was left out. `past` keeps only the
      // first, for the cases that run the second by hand.
      const [, reviewer] = state.bootstrap.registry.bots;
      state.bootstrap.registry.bots.push(
        { ...reviewer, id: "bot-writer", name: "문서봇", summary: "결과를 문서로 정리합니다.", appearance: { shape: "sprout", palette: "amber", mood: "idle" } },
        { ...reviewer, id: "bot-qa", name: "검수봇", summary: "빠진 곳을 찾아 알려 줍니다.", appearance: { shape: "pebble", palette: "sky", mood: "idle" } },
      );
      state.bootstrap.moods["bot-writer"] = "idle";
      state.bootstrap.moods["bot-qa"] = "idle";
      const at = Date.UTC(2026, 2, 3, 12, 10, 0);
      const say = (seq, sender_id, kind, text, created_at_ms, reply_to_seq = null) =>
        ({ seq, channel_id: "ch-main", sender_id, kind, text, reply_to_seq, created_at_ms });
      state.bootstrap.recent_page.messages = [
        say(1, "person", "human", "출시 전에 해야 할 일을 나눠서 끝내 주세요.", at),
        {
          ...say(2, "bot-research", "delegation_plan",
            "출시 준비를 이렇게 나눴어요.\n\nDELEGATE:\nbot-writer: 안내 문서 초안을 쓴다\nbot-reviewer: 품질 기준 3가지를 정한다\nstudio: SKIP 이번에는 시안이 필요 없다", at + 20_000, 1),
          delegation_plan: {
            lead: "출시 준비를 이렇게 나눴어요.", tail: "",
            shares: [
              { id: "bot-writer", skipped: false, text: "안내 문서 초안을 쓴다" },
              { id: "bot-reviewer", skipped: false, text: "품질 기준 3가지를 정한다" },
              { id: "studio", skipped: true, text: "이번에는 시안이 필요 없다" },
            ],
          },
        },
        say(3, "bot-writer", "bot", "안내 문서 초안을 썼어요. 설치와 첫 실행, 두 부분으로 나눴습니다.", at + 50_000, 2),
        say(4, "bot-reviewer", "bot", "품질 기준 3가지를 정했어요: 첫 실행 성공, 오류 문구, 반응 속도.", at + 80_000, 2),
        say(5, "bot-research", "delegation_result",
          "RESULT: 안내 문서 초안과 품질 기준 3가지가 준비됐어요.\nWHO: 문서봇은 안내 문서 초안을 썼고, 디자이너는 품질 기준을 정했어요.\nREMAINING: 없음\nNEXT:\n- 베타 공개 일정 정하기\n- 검수봇에게 품질 기준 검사 맡기기", at + 110_000, 2),
        say(6, "person", "human", "이어서 베타 공개 준비도 나눠서 진행해 주세요.", at + 300_000),
        {
          ...say(7, "bot-research", "delegation_plan",
            "베타 공개 준비를 이렇게 나눴어요.\n\nDELEGATE:\nbot-writer: 공개 안내 글을 쓴다\nbot-reviewer: 첫 화면 시안을 고친다\nstudio: 시안 두 가지를 비교한다\nbot-qa: SKIP 기준이 정해진 뒤에 부탁할게요", at + 320_000, 6),
          delegation_plan: {
            lead: "베타 공개 준비를 이렇게 나눴어요.", tail: "",
            shares: [
              { id: "bot-writer", skipped: false, text: "공개 안내 글을 쓴다" },
              { id: "bot-reviewer", skipped: false, text: "첫 화면 시안을 고친다" },
              { id: "studio", skipped: false, text: "시안 두 가지를 비교한다" },
              { id: "bot-qa", skipped: true, text: "기준이 정해진 뒤에 부탁할게요" },
            ],
          },
        },
        say(8, "bot-writer", "bot", "공개 안내 글을 올렸어요. 날짜만 정해지면 바로 쓸 수 있어요.", at + 350_000, 7),
      ];
      state.bootstrap.approvals = [{ id: "appr-delegation", bot_id: "studio", channel_id: "ch-main", trigger_seq: 7, tool: "browser", summary: "예제 로그인 화면을 열어도 되는지 확인이 필요합니다.", created_at_ms: at + 400_000, status: "pending" }];
      if (query.has("past")) {
        state.bootstrap.recent_page.messages = state.bootstrap.recent_page.messages.slice(0, 5);
        state.bootstrap.approvals = [];
      }
      state.bootstrap.queued_messages = [];
      state.bootstrap.pending_relays = [];
      state.bootstrap.channels = ["ch-main", "ch-3f9a7c10", "ch-design"];
      state.bootstrap.channel_infos = [
        { id: "ch-main", display_name: null, topic: "베타 공개 준비", member_bot_ids: ["bot-research", "bot-writer", "bot-reviewer", "studio", "bot-qa"] },
        { id: "ch-3f9a7c10", display_name: "기획 회의방", topic: null, member_bot_ids: [] },
        { id: "ch-design", display_name: "디자인 리뷰", topic: null, member_bot_ids: ["bot-reviewer"] },
      ];
    }
    if (query.has("last-said")) {
      state.bootstrap.last_lines = {
        "ch-design": { seq: 40, channel_id: "ch-design", sender_id: "bot-reviewer", kind: "bot", text: "**여백**을 넓혔어요.\n\n- 첫 화면", reply_to_seq: null, created_at_ms: new Date().setHours(9, 25, 0, 0) },
      };
    }
    state.endpointKeys = new Set();
    state.keyCalls = [];
    if (query.has("no-mailbox")) {
      // The pictures show no mailbox, not even a sample one.
      for (const connection of state.bootstrap.oauth_connections) connection.account_hint = "";
    }
    if (query.has("stage-c2")) {
      state.bootstrap.providers.push({ provider: "zo_endpoint", wire_kind: "zo_endpoint", supports_effort: false, supports_multiplexing: false, requires_slot_serialization: false, runnable: true, reports_system_login: false });
      state.bootstrap.registry.bots.push({
        id: "bot-local",
        name: "로컬 봇",
        summary: "내 컴퓨터의 모델로 답합니다.",
        appearance: { shape: "pebble", palette: "emerald", mood: "idle" },
        binding: { provider: "zo_endpoint", account_id: null, model: "qwen2.5-coder:14b", effort: null },
        workspace_path: null,
        custom_endpoint: { base_url: "http://127.0.0.1:11434/v1", model_id: "qwen2.5-coder:14b" },
        created_at_ms: 1700000004000,
        updated_at_ms: 1700000004000,
      });
      state.bootstrap.moods["bot-local"] = "idle";
      state.endpointKeys.add("bot-local");
    }
    if (query.has("ide-tools")) {
      // What the IDE holds besides the four providers a bot runs on, as the backend lists it. Names and addresses are samples.
      state.bootstrap.external_providers = [
        { id: "devin", label: "Devin", installed: true, runnable_as_bot: false, status: "not_yet_supported", reason_code: "interactive_only" },
        { id: "opencode", label: "OpenCode", installed: false, runnable_as_bot: false, status: "not_yet_supported", reason_code: "acp_not_wired" },
        { id: "qwen-code", label: "Qwen Code", installed: true, runnable_as_bot: false, status: "not_yet_supported", reason_code: "acp_not_wired" },
      ];
      state.bootstrap.saved_api_connections = [
        { id: "connection-acme", label: "예제 API 연결", base_url: "https://api.example.com/v1", api_style: "openai_compatible", models: ["example-large", "example-small"], has_api_key: true },
        { id: "connection-local", label: "로컬 서버", base_url: "http://127.0.0.1:11434/v1", api_style: "openai_compatible", models: ["qwen2.5-coder:14b"], has_api_key: false },
        { id: "connection-client", label: "클라이언트가 필요한 게이트웨이", base_url: "https://client.example.com/v1", api_style: "other", models: ["client-model"], has_api_key: true },
      ];
    }
    if (query.has("v3-phase1")) {
      state.v3Phase1Enabled = true;
      const at = Date.UTC(2026, 2, 4, 10, 0, 0);
      const persistedSaved = JSON.parse(sessionStorage.getItem("bots_v3_saved_memory") || "{}");
      state.bootstrap.channels = ["ch-main", "ch-design", "ch-empty-usage"];
      state.bootstrap.channel_infos = [
        {
          id: "ch-main",
          display_name: null,
          topic: "Phase 1 검증",
          member_bot_ids: ["bot-research", "bot-reviewer"],
          saved_memory_seqs: persistedSaved["ch-main"] ?? [],
          forked_from: null,
        },
        {
          id: "ch-design",
          display_name: "디자인 리뷰",
          topic: "미집계 테스트",
          member_bot_ids: ["bot-reviewer"],
          saved_memory_seqs: persistedSaved["ch-design"] ?? [],
          forked_from: null,
        },
        {
          id: "ch-empty-usage",
          display_name: "빈 사용량",
          topic: "턴 없음",
          member_bot_ids: ["bot-research"],
          saved_memory_seqs: [],
          forked_from: null,
        },
      ];
      state.bootstrap.recent_page.messages = [
        { seq: 1, channel_id: "ch-main", sender_id: "person", kind: "human", text: "첫 번째 질문", reply_to_seq: null, created_at_ms: at },
        { seq: 2, channel_id: "ch-main", sender_id: "bot-research", kind: "bot", text: "첫 번째 답변", reply_to_seq: 1, created_at_ms: at + 10_000 },
        { seq: 3, channel_id: "ch-main", sender_id: "person", kind: "human", text: "세 번째 사람 질문", reply_to_seq: null, created_at_ms: at + 20_000 },
        { seq: 4, channel_id: "ch-main", sender_id: "bot-reviewer", kind: "bot", text: "네 번째 봇 답변", reply_to_seq: 3, created_at_ms: at + 30_000 },
        {
          seq: 5,
          channel_id: "ch-main",
          sender_id: "bot-research",
          kind: "discussion_conclusion",
          text: "CONCLUSION: ch-main 결론\nDECISION: 결정 하나\nNEXT: 다음 할 일",
          reply_to_seq: 3,
          created_at_ms: at + 40_000,
        },
      ];
      const persistedChannels = JSON.parse(sessionStorage.getItem("bots_v3_channel_messages") || "null");
      if (query.has("edit-files")) {
        state.bootstrap.recent_page.messages[2].attachments = [{
          display_path: "src/original.txt", byte_len: 12, truncated: false, line_start: 2, line_end: 3, retry_fingerprint: "saved-range",
        }];
      }
      if (persistedChannels?.["ch-main"]) {
        state.bootstrap.recent_page.messages = persistedChannels["ch-main"];
      }
      state.channelMessages = persistedChannels ?? {
        "ch-main": structuredClone(state.bootstrap.recent_page.messages),
        "ch-design": [
          {
            seq: 5,
            channel_id: "ch-design",
            sender_id: "bot-reviewer",
            kind: "discussion_conclusion",
            text: "CONCLUSION: ch-design 결론\nDECISION: 디자인 결정\nNEXT: 시안 반영",
            reply_to_seq: null,
            created_at_ms: at + 50_000,
          },
        ],
        "ch-empty-usage": [],
      };
      if (query.has("v3-phase2")) {
        state.bootstrap.accounts.push(
          { provider: "claude", id: "profile-c2", short_id: "p…c2", label: "Personal Claude", signed_in: true, active: false },
          { provider: "claude", id: "profile-c3", short_id: "p…c3", label: "Backup Claude", signed_in: true, active: false },
          { provider: "codex", id: "profile-a2", short_id: "p…a2", label: "Backup Codex", signed_in: true, active: false },
        );
      }
      state.usageRollupsByChannel = {
        "ch-main": {
          channel_id: "ch-main",
          total_input_tokens: 1000,
          total_output_tokens: 500,
          total_cached_tokens: 200,
          total_turns: 3,
          warm_turns: 1,
          priced_turns: 2,
          unpriced_turns: 1,
          estimated_cost_usd: 0.04,
          by_bot: [
            { bot_id: "bot-research", input_tokens: 700, output_tokens: 300, cached_tokens: 200, turns: 2, warm_turns: 1, priced_turns: 2, unpriced_turns: 0, estimated_cost_usd: 0.04 },
            { bot_id: "bot-reviewer", input_tokens: 300, output_tokens: 200, cached_tokens: 0, turns: 1, warm_turns: 0, priced_turns: 0, unpriced_turns: 1, estimated_cost_usd: null },
          ],
        },
        "ch-design": {
          channel_id: "ch-design",
          total_input_tokens: 400,
          total_output_tokens: 100,
          total_cached_tokens: 0,
          total_turns: 2,
          warm_turns: 0,
          priced_turns: 0,
          unpriced_turns: 2,
          estimated_cost_usd: null,
          by_bot: [
            { bot_id: "bot-reviewer", input_tokens: 400, output_tokens: 100, cached_tokens: 0, turns: 2, warm_turns: 0, priced_turns: 0, unpriced_turns: 2, estimated_cost_usd: null },
          ],
        },
        "ch-empty-usage": {
          channel_id: "ch-empty-usage",
          total_input_tokens: 0,
          total_output_tokens: 0,
          total_cached_tokens: 0,
          total_turns: 0,
          warm_turns: 0,
          priced_turns: 0,
          unpriced_turns: 0,
          estimated_cost_usd: null,
          by_bot: [],
        },
      };
      state.bootstrap.external_providers = [
        { id: "opencode", label: "OpenCode", installed: true, runnable_as_bot: true, status: "ready", reason_code: "acp_ready" },
        { id: "gemini", label: "Gemini", installed: true, runnable_as_bot: true, status: "ready", reason_code: "acp_ready" },
        { id: "devin", label: "Devin", installed: true, runnable_as_bot: false, status: "not_yet_supported", reason_code: "interactive_only" },
      ];
      state.bootstrap.queued_messages = [];
      state.bootstrap.pending_relays = [];
      state.nextForkId = 0;
      state.rewindUndoBackups = {};
    }
    if (query.has("queue-warning")) {
      state.bootstrap.queue_load_warning = "preserved_aside";
      state.bootstrap.queued_messages = [];
    }
    if (query.has("empty")) {
      state.bootstrap.registry.bots = [];
      state.bootstrap.recent_page.messages = [];
      state.bootstrap.approvals = [];
      state.bootstrap.routines = [];
    }
    if (query.has("main-members")) {
      state.bootstrap.channel_infos = [
        { id: "ch-main", display_name: null, topic: null, member_bot_ids: ["bot-research", "bot-reviewer"] },
        { id: "ch-design", display_name: "디자인 리뷰", topic: null, member_bot_ids: ["bot-reviewer"] },
      ];
    }
    if (query.has("turn-channels")) {
      state.bootstrap.moods["bot-reviewer"] = "working";
      state.bootstrap.turn_channels = { "bot-reviewer": "ch-design" };
    }
    window.__TEST_STATE__ = state;
    const savedSchedule = () => ({
      routines_revision: ++state.bootstrap.routines_revision,
      routines: structuredClone(state.bootstrap.routines),
    });
    const reservedBotIds = () => [...new Set([
      ...state.bootstrap.registry.bots.map((bot) => bot.id),
      ...state.bootstrap.routines.map((routine) => routine.spec.bot_id),
      ...(state.extraReservedBotIds ?? []),
    ])].sort();
    // What the backend says about keys: whether one is kept for each endpoint bot, never the key.
    // Explicit static fixture turn caps keyed by room size (never mirror the server formula in test code).
    const ROOM_TURN_CAPS_FIXTURES = {
      0: { discussion_max_turns: 1, extra_round_max_turns: 1, delegation_max_turns: 2 },
      1: { discussion_max_turns: 1, extra_round_max_turns: 2, delegation_max_turns: 3 },
      2: { discussion_max_turns: 4, extra_round_max_turns: 3, delegation_max_turns: 4 },
      3: { discussion_max_turns: 6, extra_round_max_turns: 4, delegation_max_turns: 5 },
      4: { discussion_max_turns: 7, extra_round_max_turns: 5, delegation_max_turns: 6 },
      5: { discussion_max_turns: 8, extra_round_max_turns: 6, delegation_max_turns: 7 },
      6: { discussion_max_turns: 9, extra_round_max_turns: 7, delegation_max_turns: 8 },
    };
    const channelTurnCaps = (memberIds = []) => {
      const count = Array.isArray(memberIds) ? memberIds.length : 0;
      return ROOM_TURN_CAPS_FIXTURES[count] ?? {
        discussion_max_turns: null,
        extra_round_max_turns: null,
        delegation_max_turns: null,
      };
    };
    const selectedMembers = (ids) => {
      if (ids.length > state.bootstrap.max_room_members || new Set(ids).size !== ids.length) {
        throw "invalid room members: a bot is listed twice or there are too many";
      }
      return ids.filter((id) => state.bootstrap.registry.bots.some((bot) => bot.id === id));
    };
    const makeChannelInfo = (info) => ({
      display_name: null,
      topic: null,
      member_bot_ids: [],
      ...channelTurnCaps(info?.member_bot_ids),
      ...info,
    });
    const endpointKeyPresent = () => Object.fromEntries(
      state.bootstrap.registry.bots
        .filter((bot) => bot.binding.provider === "zo_endpoint")
        .map((bot) => [bot.id, state.endpointKeys.has(bot.id)]),
    );
    const pixel = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    window.__BOTS_BRIDGE__ = {
      async listen(eventName, cb, opts) {
        if (eventName === "bots:delta") state.deltaListener = cb;
        if (eventName === "settings:changed") state.settingsListener = cb;
        if (eventName === "bots:accounts-changed") state.accountsListener = cb;
        if (eventName === "summon-lineup:read") state.lineupListener = cb;
        if (eventName === "tauri://drag-enter") {
          state.dragEnterListener = cb;
          state.dragEnterOpts = opts;
        }
        if (eventName === "tauri://drag-leave") {
          state.dragLeaveListener = cb;
          state.dragLeaveOpts = opts;
        }
        if (eventName === "tauri://drag-drop") {
          state.dragDropListener = cb;
          state.dragDropOpts = opts;
        }
        return () => {};
      },
      async invoke(cmd, args = {}, opts = {}) {
        state.counts[cmd] = (state.counts[cmd] || 0) + 1;
        const hand = opts?.headers?.["zerocode-hand"];
        if (hand) state.personHeadersSeen.push({ cmd, hand });
        const queueAction = cmd.startsWith("bots_queue_");
        if (queueAction) state.queueCalls.push({ cmd, args, hand });
        if (queueAction || cmd === "bots_continue_relay" || cmd === "bots_stop_relay" || cmd === "bots_save_docs" || cmd === "bots_cancel_turn" || cmd === "bots_resolve_approval" || cmd === "bots_create_room" || cmd === "bots_update_channel_meta" || cmd === "bots_discussion_round") {
          if (hand !== "person") throw { code: "human_hand_required" };
        }
        switch (cmd) {
          case "bots_bootstrap": {
            const snap = { ...state.bootstrap, reserved_bot_ids: reservedBotIds(), endpoint_key_present: endpointKeyPresent() };
            if (Array.isArray(snap.channel_infos)) {
              snap.channel_infos = snap.channel_infos.map(makeChannelInfo);
            }
            return structuredClone(snap);
          }
          case "bots_refresh_context": {
            if (state.contextRefreshGate) await state.contextRefreshGate;
            const { accounts, providers, oauth_connections, lineup, external_providers, saved_api_connections } = state.context ?? state.bootstrap;
            return structuredClone({ accounts, providers, oauth_connections, lineup, external_providers, saved_api_connections, reserved_bot_ids: reservedBotIds(), endpoint_key_present: endpointKeyPresent() });
          }
          case "settings_snapshot":
            return structuredClone(state.settings);
          case "bots_read_docs":
            if (state.readDocsGate?.[args.bot_id]) await state.readDocsGate[args.bot_id];
            if (state.readDocsError?.[args.bot_id]) throw state.readDocsError[args.bot_id];
            return structuredClone(state.docs[args.bot_id]) || {
              bot_id: args.bot_id,
              role_md: `# ${args.bot_id}\nRole anchor`,
              memory_md: "## Confirmed Facts\n\n## Active Decisions\n\n## Open Threads\n",
              role_bytes: 24,
              memory_bytes: 55,
              cursor: { last_role_hash: null, last_memory_hash: null, compaction_epoch: 0 },
            };
          case "bots_save_docs": {
            (state.saveDocsCalls ??= []).push({ ...args });
            if (state.saveDocsGate) await state.saveDocsGate;
            const existing = state.docs[args.bot_id] || {
              bot_id: args.bot_id,
              role_md: `# ${args.bot_id}\nRole anchor`,
              memory_md: "## Confirmed Facts\n\n## Active Decisions\n\n## Open Threads\n",
            };
            if (args.expected_role_md !== existing.role_md
              || (args.memory_md != null && args.expected_memory_md !== existing.memory_md)) throw "docs_changed";
            const memory_md = args.memory_md == null ? existing.memory_md : args.memory_md;
            const payload = {
              bot_id: args.bot_id,
              role_md: args.role_md,
              memory_md,
              role_bytes: new TextEncoder().encode(args.role_md).length,
              memory_bytes: new TextEncoder().encode(memory_md).length,
              cursor: { last_role_hash: 1, last_memory_hash: 2, compaction_epoch: 0 },
            };
            state.docs[args.bot_id] = payload;
            return payload;
          }
          case "bots_auto_generate_draft": {
            state.autogenRequests.push(args);
            if (state.failAutogen) throw new Error("CLI diagnostic must not appear in the window");
            if (state.autogenRefusal) throw state.autogenRefusal;
            await new Promise((resolve) => { state.finishAutogen = resolve; });
            return {
              id: "bot-change-reviewer",
              name: "Change Reviewer",
              summary: "Looks for regressions before merge.",
              shape: "star",
              palette: "violet",
              role_md: "# Change Reviewer\n\n## Working Style\nCheck the diff and explain each finding.",
              provider: "claude",
              account_id: null,
              model: "claude-opus-4",
              effort: "medium",
              generated_by_agent: "claude",
              generated_by_model: "claude-opus-4",
              ...(state.autogenDraft ?? {}),
            };
          }
          case "bots_create": {
            if (hand !== "person") throw "human_hand_required";
            if (args.draft.id === "dup-bot") {
              throw new Error("duplicate bot id `dup-bot`");
            }
            if (state.nextCreateError) {
              const failure = state.nextCreateError;
              state.nextCreateError = null;
              throw failure;
            }
            if (args.draft.binding.provider === "acp") {
              const acpAgentId = args.draft.binding.acp_agent_id ?? args.draft.acp_agent_id;
              const runnableAcp = (state.bootstrap.external_providers ?? []).some(
                (p) => p.runnable_as_bot === true && p.id === acpAgentId,
              );
              if (!runnableAcp) throw "provider_not_runnable";
            }
            // What the backend says of an address that is not a full http(s) one (`zo_isolation::validate_base_url`).
            if (args.draft.custom_endpoint && !/^https?:\/\/[^\s/?#@]+/i.test(args.draft.custom_endpoint.base_url.trim())) {
              throw "invalid bot endpoint: bot base URL must be HTTP(S) with an explicit host and no credentials, query, or fragment";
            }
            state.createdPayloads.push(args.draft);
            const created = { ...args.draft, created_at_ms: Date.now(), updated_at_ms: Date.now() };
            state.bootstrap.registry.bots.push(created);
            state.docs[created.id] = {
              bot_id: created.id,
              role_md: args.draft.role_md,
              memory_md: "## Confirmed Facts\n\n## Active Decisions\n\n## Open Threads\n",
              role_bytes: args.draft.role_md.length,
              memory_bytes: 55,
              cursor: { last_role_hash: null, last_memory_hash: null, compaction_epoch: 0 },
            };
            if (state.mainRoom) state.bootstrap.channel_infos = [state.mainRoom];
            return { ...created, main_room: structuredClone(state.mainRoom) };
          }
          case "bots_update": {
            if (state.updateGate) await state.updateGate;
            const registered = state.bootstrap.registry.bots.find((bot) => bot.id === args.draft.id);
            if (hand !== "person") throw "human_hand_required";
            // A bot that keeps a key may only be pointed at an address a key may go to.
            const keyed = args.draft.custom_endpoint && state.endpointKeys.has(args.draft.id);
            if (keyed && /^http:\/\/(?!127\.0\.0\.1|localhost|192\.168\.)/.test(args.draft.custom_endpoint.base_url)) throw "endpoint_saved_key_needs_https";
            state.updatedDraft = args.draft;
            if (registered?.binding.provider === "zo_endpoint") {
              // The key follows its endpoint's host: another host starts without one.
              const host = (bot) => new URL(bot.custom_endpoint.base_url).host;
              if (args.draft.custom_endpoint && host(args.draft) !== host(registered)) state.endpointKeys.delete(registered.id);
              Object.assign(registered, args.draft);
            }
            return { ...registered, ...args.draft, updated_at_ms: Date.now() };
          }
          case "bots_set_yolo": {
            if (hand !== "person") throw "human_hand_required";
            const target = state.bootstrap.registry.bots.find((bot) => bot.id === args.bot_id);
            if (!target) throw `bot \`${args.bot_id}\` not found`;
            if (args.yolo && target.binding.provider === "zo_endpoint") throw "yolo_unsupported_for_endpoint";
            target.binding.yolo = Boolean(args.yolo);
            state.yoloCalls = state.yoloCalls || [];
            state.yoloCalls.push({ bot_id: args.bot_id, yolo: Boolean(args.yolo) });
            return structuredClone(target);
          }
          case "bots_set_endpoint_api_key": {
            if (hand !== "person") throw "human_hand_required";
            state.keyCalls.push({ cmd, bot_id: args.bot_id, api_key: args.api_key, hand });
            const url = state.bootstrap.registry.bots.find((bot) => bot.id === args.bot_id)?.custom_endpoint?.base_url ?? "";
            if (!args.api_key.trim() || /\s/.test(args.api_key.trim())) throw "endpoint_key_invalid";
            if (/^http:\/\/(?!127\.0\.0\.1|localhost|192\.168\.)/.test(url)) throw "endpoint_key_needs_https";
            state.endpointKeys.add(args.bot_id);
            return null;
          }
          case "bots_saved_api_key_present": {
            if (hand !== "person") throw "human_hand_required";
            const connection = (state.bootstrap.saved_api_connections ?? []).find(
              (row) => row.id === args.saved_api_id && row.api_style === "openai_compatible",
            );
            return Boolean(connection && (connection.has_api_key || state.lazySavedKeys?.has(args.saved_api_id)));
          }
          case "bots_copy_saved_api_key": {
            if (hand !== "person") throw "human_hand_required";
            state.keyCalls.push({ cmd, bot_id: args.bot_id, saved_api_id: args.saved_api_id, hand, names: Object.keys(args) });
            if (state.nextCopyError) {
              const failure = state.nextCopyError;
              state.nextCopyError = null;
              throw failure;
            }
            const connection = (state.bootstrap.saved_api_connections ?? []).find(
              (row) => row.id === args.saved_api_id && (row.has_api_key || state.lazySavedKeys?.has(args.saved_api_id)) && row.api_style === "openai_compatible",
            );
            if (!connection) throw "saved_connection_missing";
            const url = state.bootstrap.registry.bots.find((bot) => bot.id === args.bot_id)?.custom_endpoint?.base_url ?? "";
            if (url.trim().replace(/\/+$/, "") !== connection.base_url.replace(/\/+$/, "")) throw "saved_key_other_address";
            state.endpointKeys.add(args.bot_id);
            return null;
          }
          case "bots_clear_endpoint_api_key":
            if (hand !== "person") throw "human_hand_required";
            state.keyCalls.push({ cmd, bot_id: args.bot_id, hand });
            state.endpointKeys.delete(args.bot_id);
            return null;
          case "bots_send_message": {
            state.lastSendArgs = args;
            if (state.emitHumanDeltaOnSend != null) {
              const seq = state.emitHumanDeltaOnSend;
              const emitFail = Boolean(state.emitTurnFailedOnSend);
              const keptLine = state.failedLineOnSend;
              state.emitHumanDeltaOnSend = null;
              state.emitTurnFailedOnSend = false;
              state.failedLineOnSend = null;
              state.deltaListener?.({
                kind: "human_message",
                bot_id: args.bot_id,
                channel_id: args.channel_id,
                message: {
                  seq,
                  channel_id: args.channel_id,
                  sender_id: "person",
                  kind: "human",
                  text: args.text,
                  reply_to_seq: null,
                  created_at_ms: Date.now(),
                },
              });
              if (emitFail) {
                state.deltaListener?.({
                  kind: "turn_failed",
                  bot_id: args.bot_id,
                  channel_id: args.channel_id,
                  mood: "failed",
                  error_kind: keptLine?.error_kind ?? "execution_failed",
                  trigger_seq: seq,
                  ...(keptLine ? {
                    message: {
                      seq: seq + 1,
                      channel_id: args.channel_id,
                      sender_id: args.bot_id,
                      kind: "turn_failed",
                      text: keptLine.text,
                      reply_to_seq: seq,
                      created_at_ms: Date.now(),
                    },
                  } : {}),
                });
              }
            }
            if (state.nextSendError) {
              const failure = state.nextSendError;
              state.nextSendError = null;
              throw failure;
            }
            const relayToReviewer = !stageB2 && args.text.includes("@bot-reviewer");
            const holdSend = state.holdSendForBot === args.bot_id;
            const streamOnly = state.sendStreamOnly;
            state.sendStreamOnly = false;
            if (holdSend) state.holdSendForBot = null;
            const waitForRelease = async () => {
              try {
                await new Promise((resolve, reject) => { state.pendingSend = { resolve, reject }; });
              } finally {
                state.pendingSend = null;
              }
            };
            if (holdSend && !relayToReviewer) await waitForRelease();
            const seqBase = (state.nextSeqCounter = Math.max(Date.now(), (state.nextSeqCounter ?? 0) + 10));
            const now = seqBase;
            const botMsg = {
              seq: now + 1,
              channel_id: args.channel_id,
              sender_id: args.bot_id,
              kind: "bot",
              text: state.nextBotReply ?? `[${args.bot_id}] live wire reply to: ${args.text}`,
              reply_to_seq: now,
              created_at_ms: now + 1,
            };
            state.nextBotReply = null;
            const omitDelta = Boolean(state.omitTurnCompletedDelta);
            state.omitTurnCompletedDelta = false;
            const deferDelta = Boolean(state.deferTurnCompletedDelta);
            state.deferTurnCompletedDelta = false;
            // Simulate real Tauri event race: live_text streaming then turn_completed BEFORE IPC resolves
            if (streamOnly) {
              state.deltaListener({ kind: "turn_streaming", channel_id: args.channel_id, bot_id: args.bot_id, mood: state.sendStreamMood, live_text: "응답을 쓰는 중" });
              state.sendStreamMood = undefined;
              await waitForRelease();
            } else if (state.deltaListener) {
              const completedDelta = {
                kind: "turn_completed",
                bot_id: args.bot_id,
                channel_id: args.channel_id,
                mood: "responded",
                message: botMsg,
                runtime_budget: state.bootstrap.runtime_budget,
              };
              if (deferDelta) {
                state.deltaListener({
                  kind: "turn_streaming",
                  bot_id: args.bot_id,
                  channel_id: args.channel_id,
                  mood: "working",
                  live_text: "Checking workspace...",
                  runtime_budget: state.bootstrap.runtime_budget,
                });
                state.emitDeferredTurnCompleted = () => {
                  state.emitDeferredTurnCompleted = null;
                  state.deltaListener?.(completedDelta);
                };
              } else if (!omitDelta) {
                state.deltaListener({
                  kind: "turn_streaming",
                  bot_id: args.bot_id,
                  channel_id: args.channel_id,
                  mood: "working",
                  live_text: "Checking workspace...",
                  runtime_budget: state.bootstrap.runtime_budget,
                });
                state.deltaListener(completedDelta);
              }
              if (state.emitMentionPeers) {
                for (const candidate of state.bootstrap.registry.bots) {
                  if (candidate.id === args.bot_id) continue;
                  if (args.text.includes(`@${candidate.name}`) || args.text.includes(`@${candidate.id}`)) {
                    state.deltaListener({
                      kind: "peer_reply",
                      channel_id: args.channel_id,
                      bot_id: candidate.id,
                      mood: "responded",
                      message: {
                        seq: now + 10 + state.bootstrap.registry.bots.indexOf(candidate),
                        channel_id: args.channel_id,
                        sender_id: candidate.id,
                        kind: "bot",
                        text: `Peer reply from ${candidate.id}`,
                        reply_to_seq: now,
                        created_at_ms: now + 10,
                      },
                    });
                  }
                }
              }
              if (relayToReviewer) {
                state.deltaListener({
                  kind: "turn_streaming",
                  channel_id: args.channel_id,
                  bot_id: "bot-reviewer",
                  live_text: "Checking the first reply...",
                });
                await new Promise(requestAnimationFrame);
                state.deltaListener({
                  kind: "peer_reply",
                  message: {
                    ...botMsg,
                    seq: now + 2,
                    sender_id: "bot-reviewer",
                    kind: "peer_relay",
                    text: "Reviewer follow-up",
                    reply_to_seq: botMsg.seq,
                  },
                });
              }
            }
            // Keep the relay result pending so the test can check the event before IPC resolves.
            if (holdSend && relayToReviewer) await waitForRelease();
            const relayOutcome = state.nextSendOutcome;
            state.nextSendOutcome = null;
            const human_message = {
              seq: now,
              channel_id: args.channel_id,
              sender_id: "person",
              kind: "human",
              text: args.text,
              ...(Array.isArray(args.attachments) && args.attachments.length ? {
                attachments: args.attachments.map((att) => ({
                  display_path: att.display_path ?? att.path.split("/").slice(-2).join("/"),
                  retry_fingerprint: att.retry_fingerprint,
                  line_start: att.line_start ?? null,
                  line_end: att.line_end ?? null,
                  stored_rel_path: att.stored_rel_path ?? null,
                  mime_type: att.mime_type ?? null,
                  is_image: Boolean(att.is_image),
                  width: att.width ?? null,
                  height: att.height ?? null,
                  byte_len: 128,
                  truncated: false,
                })),
              } : {}),
              reply_to_seq: null,
              created_at_ms: now,
            };
            if (state.v3Phase1Enabled) {
              (state.channelMessages[args.channel_id] ??= []).push(human_message, botMsg);
            }
            return {
              human_message,
              bot_message: botMsg,
              binding_mode: "multiplexed",
              reanchored: Boolean(args.force_reanchor),
              dynamic_memory_sent: Boolean(args.force_reanchor),
              pending_relay: null,
              discarded_relay_peers: [],
              ...relayOutcome,
            };
          }
          case "bots_continue_relay": {
            state.lastContinueArgs = args;
            if (state.holdPeerReply) {
              state.holdPeerReply = false;
              let cancelled = false;
              try {
                await new Promise((resolve, reject) => { state.pendingPeer = { resolve, reject }; });
              } catch {
                cancelled = true;
              } finally {
                state.pendingPeer = null;
              }
              if (cancelled) return { peer_replies: [], pending_relay: null, discarded_relay_peers: [] };
            }
            const now = Date.now();
            const peer_replies = [
              ["bot-reviewer", "디자이너의 릴레이 답변"], ["studio", "스튜디오의 릴레이 답변"],
            ].map(([sender_id, text], index) => ({
              seq: now + index, channel_id: args.channel_id, kind: "peer_relay", sender_id, text, created_at_ms: now,
            }));
            state.deltaListener({ kind: "peer_reply", message: peer_replies[0] });
            await new Promise((resolve) => { state.finishRelay = resolve; });
            return {
              peer_replies,
              pending_relay: { channel_id: args.channel_id, waiting_peer_ids: ["bot-research"], total_replies_used: 4, max_replies: 4 },
            };
          }
          case "bots_stop_relay":
            state.lastStopArgs = args;
            state.deltaListener({ kind: "relay_stopped", channel_id: args.channel_id });
            return null;
          case "bots_queue_enqueue": {
            if (state.queueGate) {
              const gate = state.queueGate;
              state.queueGate = null;
              await gate;
            }
            const items = state.bootstrap.queued_messages.filter((item) => item.bot_id === args.bot_id);
            if (items.length === 5) throw { code: "queue_full", max: 5 };
            const item = { ...args, id: `test-queue-${++state.nextQueueId}`, status: items[0]?.status ?? "pending", created_ms: Date.now() };
            state.bootstrap.queued_messages.push(item);
            state.emitQueueUpdate(args.bot_id);
            return item;
          }
          case "bots_queue_cancel":
            state.bootstrap.queued_messages = state.bootstrap.queued_messages.filter((item) => item.id !== args.queue_id);
            state.emitQueueUpdate(null);
            return true;
          case "bots_queue_resume":
            for (const item of state.bootstrap.queued_messages) {
              if (item.bot_id === args.bot_id) item.status = "pending";
            }
            state.emitQueueUpdate(args.bot_id);
            return true;
          case "bots_queue_clear":
            state.bootstrap.queued_messages = state.bootstrap.queued_messages.filter((item) => item.bot_id !== args.bot_id);
            state.emitQueueUpdate(args.bot_id);
            return true;
          case "bots_delete":
            if (state.deleteGate) await state.deleteGate;
            state.bootstrap.registry.bots = state.bootstrap.registry.bots.filter((bot) => bot.id !== args.bot_id);
            return structuredClone(state.mainRoom);
          case "bots_create_room": {
            (state.createRoomCalls ??= []).push({ ...args, hand });
            if (state.roomGate) await state.roomGate;
            if (hand !== "person") throw "human_hand_required";
            if (!args.name || !args.name.trim() || /[\u0000-\u001f\u007f]/.test(args.name) || args.name.trim().length > 40) {
              throw "invalid channel name: it holds a control character";
            }
            if (/[\u0000-\u001f\u007f]/.test(args.topic || "") || (args.topic || "").length > 120) {
              throw "invalid room topic: it must be one line of at most 120 characters";
            }
            const name = args.name.trim().replace(/\s+/g, " ");
            const topic = (args.topic || "").trim().replace(/\s+/g, " ") || null;
            const members = selectedMembers(args.member_bot_ids || []);
            const names = (state.roomNames ??= new Map());
            const infos = (state.bootstrap.channel_infos ??= []);
            const channels = (state.bootstrap.channels ??= ["ch-main"]);
            if (name === "ch-main" || channels.includes(name)) throw `channel_already_exists:${name}`;
            const dup = [...names].find(([, shown]) => shown === name) || infos.find((r) => r.display_name === name);
            if (dup) throw `channel_already_exists:${Array.isArray(dup) ? dup[0] : dup.id}`;
            const retired = (state.retiredRoomIds ??= new Set());
            const id = /^[a-z0-9][a-z0-9_-]{0,47}$/.test(name) && !retired.has(name) && !channels.includes(name)
              ? name
              : `ch-${(names.size + retired.size + 1).toString(16).padStart(8, "0")}`;
            names.set(id, name);
            if (!channels.includes(id)) channels.push(id);
            const info = makeChannelInfo({ id, display_name: name, topic, member_bot_ids: members, preferences: args.preferences?.value });
            infos.push(info);
            return structuredClone(info);
          }
          case "bots_channel_delete_preview": {
            if (state.previewGate?.[args.channel_id]) await state.previewGate[args.channel_id];
            const override = state.previewOverrides?.[args.channel_id];
            if (override) return structuredClone(override);
            const infos = (state.bootstrap.channel_infos ??= []);
            const info = infos.find((r) => r.id === args.channel_id);
            const display_name = state.roomNames?.get(args.channel_id) ?? info?.display_name ?? null;
            const queued_count = (state.bootstrap.queued_messages || []).filter((q) => q.channel_id === args.channel_id).length;
            const routine_count = (state.bootstrap.routines || []).filter((r) => r.spec.channel_id === args.channel_id).length;
            const is_main = args.channel_id === "ch-main";
            return {
              channel_id: args.channel_id,
              display_name,
              is_main,
              message_count: state.roomMessageCounts?.[args.channel_id] ?? 0,
              active_turn_count: 0,
              pending_approval_count: 0,
              relay_active: false,
              queued_count,
              routine_count,
              queue_unavailable: Boolean(override?.queue_unavailable),
              can_delete: !is_main && queued_count === 0 && routine_count === 0 && !override?.queue_unavailable,
            };
          }
          case "bots_clear_channel": {
            (state.clearChannelCalls ??= []).push({ ...args, hand });
            if (hand !== "person") throw "human_hand_required";
            if (state.clearChannelError) {
              const failure = state.clearChannelError;
              state.clearChannelError = null;
              throw failure;
            }
            if (args.channel_id === "busy-room") throw "channel_busy";
            if (args.channel_id === "queue-err-room") throw "queue_unavailable";
            if (args.channel_id === "ch-main") {
              state.bootstrap.recent_page.messages = [];
            } else {
              state.clearedChannels ??= new Set();
              state.clearedChannels.add(args.channel_id);
            }
            state.deltaListener?.({ kind: "channel_cleared", bot_id: null, channel_id: args.channel_id });
            return null;
          }
          case "bots_delete_channel": {
            (state.deleteChannelCalls ??= []).push({ ...args, hand });
            if (hand !== "person") throw "human_hand_required";
            if (args.channel_id === "ch-main") throw "cannot_delete_main_channel";
            if (state.deleteChannelError) {
              const failure = state.deleteChannelError;
              state.deleteChannelError = null;
              throw failure;
            }
            const override = state.previewOverrides?.[args.channel_id];
            if (override && !override.can_delete) {
              if (override.queue_unavailable) throw "queue_unavailable";
              if (override.active_turn_count > 0 || override.pending_approval_count > 0 || override.relay_active) throw "channel_busy";
              if (override.queued_count > 0) throw `channel_has_queued_messages:${override.queued_count}`;
              if (override.routine_count > 0) throw `channel_has_routines:${override.routine_count}`;
            }
            const retired = (state.retiredRoomIds ??= new Set());
            retired.add(args.channel_id);
            state.roomNames?.delete(args.channel_id);
            state.bootstrap.channels = (state.bootstrap.channels || []).filter((c) => c !== args.channel_id);
            state.bootstrap.channel_infos = (state.bootstrap.channel_infos || []).filter((c) => c.id !== args.channel_id);
            state.deltaListener?.({ kind: "channel_deleted", bot_id: null, channel_id: args.channel_id });
            return null;
          }
          // What a room carries: its name when one is given, its topic and the bots that talk in it, the chair first.
          case "bots_update_channel_meta": {
            (state.metaCalls ??= []).push({ ...args, hand });
            if (state.roomGate) await state.roomGate;
            if (state.staleRoom) throw { code: "room_preferences_changed", current: state.staleRoom };
            if (/[\u0000-\u001f\u007f]/.test(args.topic) || args.topic.length > 120) throw "invalid room topic: it must be one line of at most 120 characters";
            // A member that was deleted drops out of the room; the rest is kept in its order.
            const rooms = (state.bootstrap.channel_infos ??= []);
            let room = rooms.find((kept) => kept.id === args.channel_id);
            if (!room) rooms.push((room = { id: args.channel_id, display_name: null, topic: null, member_bot_ids: [] }));
            const ids = args.member_bot_ids == null ? room.member_bot_ids ?? [] : selectedMembers(args.member_bot_ids);
            if (args.display_name) room.display_name = args.display_name.trim().replace(/\s+/g, " ");
            room.topic = args.topic.trim().replace(/\s+/g, " ") || null;
            room.member_bot_ids = ids;
            if (args.preferences) room.preferences = structuredClone(args.preferences.value);
            Object.assign(room, channelTurnCaps(ids));
            return structuredClone(room);
          }
          // The person's `+1 round`: every member once more (each may stand aside), then the chair concludes again.
          case "bots_discussion_round": {
            (state.roundCalls ??= []).push({ ...args, hand });
            if (state.holdRound) await new Promise((resolve) => { state.releaseRound = resolve; });
            const now = Date.now();
            const line = (n, sender_id, kind, text) => ({ seq: now + n, channel_id: args.channel_id, sender_id, kind, text, reply_to_seq: 1, created_at_ms: now + n });
            return {
              peer_replies: [
                line(1, "bot-research", "discussion_skip", ""),
                line(2, "bot-reviewer", "bot", "기간만 2주로 줄이면 좋겠어요."),
                line(3, "bot-writer", "discussion_skip", ""),
                line(4, "bot-research", "discussion_conclusion", "CONCLUSION: 베타는 2주로 하고 품질 기준부터 정해요.\nNEXT: 일정 확정"),
              ],
              pending_relay: null,
              discarded_relay_peers: [],
            };
          }
          case "bots_channel_page": {
            if (state.channelPageGate?.[args.channel_id]) {
              const gate = state.channelPageGate[args.channel_id];
              delete state.channelPageGate[args.channel_id];
              await (typeof gate === "function" ? gate(args) : gate);
            }
            const overrideKey = `${args.channel_id}:${args.before_offset ?? "null"}`;
            if (state.channelPageOverrides?.[overrideKey]) {
              return structuredClone(state.channelPageOverrides[overrideKey]);
            }
            if (state.channelPageOverrides?.[args.channel_id]) {
              return structuredClone(state.channelPageOverrides[args.channel_id]);
            }
            const messages =
              state.clearedChannels?.has(args.channel_id)
                ? []
                : state.channelMessages?.[args.channel_id]
                ? structuredClone(state.channelMessages[args.channel_id])
                : args.channel_id === "ch-main"
                ? structuredClone(state.bootstrap.recent_page.messages)
                : args.channel_id === "arch-review" || args.channel_id === "ch-design"
                ? [
                    {
                      seq: 901,
                      channel_id: args.channel_id,
                      sender_id: "bot-reviewer",
                      kind: "bot",
                      text: `Shared session room #${args.channel_id} ready for all bots.`,
                      reply_to_seq: null,
                      created_at_ms: 1700000090000,
                    },
                  ]
                : [];
            return { messages, next_before_offset: null, has_more: false };
          }
          case "bots_take_control":
            return args.active ? "waiting" : "idle";
          case "bots_resolve_approval":
            (state.resolveCalls ??= []).push({ ...args, hand });
            return { id: args.approval_id, bot_id: "bot-research", channel_id: "ch-main", tool: "browser", summary: "ok", created_at_ms: Date.now(), status: args.decision === "allow" ? "allowed" : args.decision, kind: args.answers ? "question" : "approval", questions: [] };
          // The backend ends the running turn, tells the page the person's own message stands, and the send that
          // carried it ends as an error the window reads as a stop (`turn_cancelled`).
          case "bots_cancel_turn": {
            (state.cancelCalls ??= []).push({ ...args, hand });
            if (state.holdCancel) await new Promise((resolve) => { state.releaseCancel = resolve; });
            const held = state.pendingSend ?? state.pendingPeer;
            if (!held) return false;
            const at = Date.now();
            if (!state.antigravityStillRunning && !state.deferCancelDelta) {
              state.deltaListener({
                kind: "turn_cancelled", bot_id: args.bot_id, channel_id: args.channel_id, mood: "idle",
                ...(state.pendingSend && !state.cancelResolvesSend ? { message: { seq: at, channel_id: args.channel_id, sender_id: "person", kind: "human", text: state.lastSendArgs.text, reply_to_seq: null, created_at_ms: at } } : {}),
                runtime_budget: state.bootstrap.runtime_budget,
              });
            }
            // A turn the person stops ends its send as an error; a delegation's Stop ends the chain, and the send as it was.
            if (!state.antigravityStillRunning && !state.deferCancelDelta) {
              queueMicrotask(() => (state.cancelResolvesSend ? held.resolve() : held.reject("turn_cancelled")));
            }
            return true;
          }
          case "bots_routine_save": {
            if (state.routineGate) await state.routineGate;
            if (state.nextRoutineError) {
              const err = state.nextRoutineError;
              state.nextRoutineError = null;
              throw err;
            }
            const rec = {
              spec: args.spec,
              next_run_ms: Date.now() + args.spec.interval_ms,
              last_run_ms: null,
              consecutive_failures: 0,
              paused_for_fatigue: false,
            };
            state.bootstrap.routines.push(rec);
            return savedSchedule();
          }
          case "bots_routine_toggle": {
            state.bootstrap.routines = state.bootstrap.routines.map((r) =>
              r.spec.id === args.routine_id
                ? { ...r, spec: { ...r.spec, enabled: args.enabled } }
                : r,
            );
            return savedSchedule();
          }
          case "bots_routine_resume": {
            state.bootstrap.routines = state.bootstrap.routines.map((r) =>
              r.spec.id === args.routine_id
                ? { ...r, paused_for_fatigue: false, consecutive_failures: 0 }
                : r,
            );
            return savedSchedule();
          }
          case "bots_routine_delete": {
            state.bootstrap.routines = state.bootstrap.routines.filter(
              (r) => r.spec.id !== args.routine_id,
            );
            return savedSchedule();
          }
          case "choose_project": {
            state.chooseProjectStarts = state.chooseProjectStarts || [];
            state.chooseProjectStarts.push(args.start ?? null);
            if (state.holdChooseProject) {
              return new Promise((resolve) => {
                state.resolveChooseProject = resolve;
              });
            }
            return "/Users/dev/acme";
          }
          case "recall_folder_panel":
            return true;
          case "cancel_folder_panel":
            if (state.resolveChooseProject) {
              const r = state.resolveChooseProject;
              state.resolveChooseProject = null;
              r(null);
            }
            return true;
          case "open_url":
            (state.openedUrls ??= []).push(args.url);
            return null;
          case "bots_workspace_context":
            return state.workspaceContextByChannel?.[args.channel_id] ?? state.workspaceContext ?? null;
          case "bots_pick_context_files":
            if (hand !== "person") throw "human_hand_required";
            (state.pickFilesCalls ??= []).push({ ...args, hand });
            if (state.pickFilesGate) {
              const gate = state.pickFilesGate;
              state.pickFilesGate = null;
              await gate;
            }
            return state.pickedFiles ?? [];
          case "bots_append_memory": {
            if (hand !== "person") throw "human_hand_required";
            (state.appendMemoryCalls ??= []).push({ ...args, hand });
            const cur = state.docs[args.bot_id] ??= {
              bot_id: args.bot_id,
              role_md: "",
              memory_md: "",
              role_bytes: 0,
              memory_bytes: 0,
              cursor: { last_role_hash: null, last_memory_hash: null, compaction_epoch: 0 },
            };
            const bullets = (args.items || []).map((item) => `- ${item}`).join("\n");
            const addition = `${args.heading}\n${bullets}\n`;
            cur.memory_md = cur.memory_md ? `${cur.memory_md.trimEnd()}\n\n${addition}` : addition;
            cur.memory_bytes = new TextEncoder().encode(cur.memory_md).length;
            if (args.channel_id && args.source_seq != null) {
              const room = (state.bootstrap.channel_infos ?? []).find((r) => r.id === args.channel_id);
              if (room) {
                room.saved_memory_seqs ??= [];
                if (!room.saved_memory_seqs.includes(args.source_seq)) room.saved_memory_seqs.push(args.source_seq);
              }
              if (state.v3Phase1Enabled) {
                const persistedSaved = JSON.parse(sessionStorage.getItem("bots_v3_saved_memory") || "{}");
                const arr = (persistedSaved[args.channel_id] ??= []);
                if (!arr.includes(args.source_seq)) arr.push(args.source_seq);
                sessionStorage.setItem("bots_v3_saved_memory", JSON.stringify(persistedSaved));
              }
            }
            state.deltaListener?.({
              kind: "doc_saved",
              bot_id: args.bot_id,
              channel_id: args.channel_id ?? null,
              doc_kind: "memory",
              source_seq: args.source_seq ?? null,
            });
            return structuredClone(cur);
          }
          case "bots_channel_usage_rollup": {
            return structuredClone(state.usageRollupsByChannel?.[args.channel_id] ?? {
              channel_id: args.channel_id,
              total_input_tokens: 0,
              total_output_tokens: 0,
              total_cached_tokens: 0,
              total_turns: 0,
              warm_turns: 0,
              priced_turns: 0,
              unpriced_turns: 0,
              estimated_cost_usd: null,
              by_bot: [],
            });
          }
          case "bots_fork_channel": {
            if (hand !== "person") throw "human_hand_required";
            (state.forkCalls ??= []).push({ ...args, hand });
            if (state.forkGate) {
              const gate = state.forkGate;
              state.forkGate = null;
              await (typeof gate === "function" ? gate(args) : gate);
            }
            const sourceId = args.source_channel_id;
            const upToSeq = Number(args.up_to_seq ?? 0);
            const sourceInfo = (state.bootstrap.channel_infos ?? []).find((r) => r.id === sourceId);
            const forkedId = args.name?.trim() || `ch-fork-${++state.nextForkId}`;
            const sourceMsgs = state.channelMessages?.[sourceId] ?? (sourceId === "ch-main" ? state.bootstrap.recent_page.messages : []);
            const copied = sourceMsgs
              .filter((m) => typeof m.seq === "number" && m.seq <= upToSeq)
              .map((m) => ({ ...structuredClone(m), channel_id: forkedId }));
            state.channelMessages ??= {};
            state.channelMessages[forkedId] = copied;
            if (!state.bootstrap.channels.includes(forkedId)) state.bootstrap.channels.push(forkedId);
            const forkMembers = state.nextForkMemberBotIds ?? sourceInfo?.member_bot_ids ?? [];
            state.nextForkMemberBotIds = null;
            const info = makeChannelInfo({
              id: forkedId,
              display_name: args.name?.trim() || `분기 #${state.nextForkId}`,
              topic: sourceInfo?.topic ?? null,
              member_bot_ids: [...forkMembers],
              saved_memory_seqs: [],
              forked_from: { channel_id: sourceId, seq: upToSeq },
            });
            (state.bootstrap.channel_infos ??= []).push(info);
            state.deltaListener?.({ kind: "room_created", channel_info: structuredClone(info) });
            return structuredClone(info);
          }
          case "bots_rewind_channel": {
            if (hand !== "person") throw "human_hand_required";
            (state.rewindCalls ??= []).push({ ...args, hand });
            if (state.rewindGate) {
              const gate = state.rewindGate;
              state.rewindGate = null;
              await (typeof gate === "function" ? gate(args) : gate);
            }
            const ch = args.channel_id;
            const upToSeq = Number(args.up_to_seq ?? 0);
            state.channelMessages ??= {};
            const current = state.channelMessages[ch] ?? (ch === "ch-main" ? state.bootstrap.recent_page.messages : []);
            state.rewindUndoBackups ??= {};
            state.rewindUndoBackups[ch] = structuredClone(current);
            const kept = current.filter((m) => typeof m.seq !== "number" || m.seq <= upToSeq);
            const removedCount = current.length - kept.length;
            state.channelMessages[ch] = kept;
            if (ch === "ch-main") state.bootstrap.recent_page.messages = structuredClone(kept);
            state.deltaListener?.({
              kind: "channel_rewound",
              channel_id: ch,
              source_seq: upToSeq,
            });
            return {
              channel_id: ch,
              up_to_seq: upToSeq,
              removed_count: removedCount,
              has_undo_backup: true,
            };
          }
          case "bots_undo_rewind_channel": {
            if (hand !== "person") throw "human_hand_required";
            (state.undoRewindCalls ??= []).push({ ...args, hand });
            const ch = args.channel_id;
            const backup = state.rewindUndoBackups?.[ch] ?? [];
            delete state.rewindUndoBackups?.[ch];
            state.channelMessages ??= {};
            state.channelMessages[ch] = structuredClone(backup);
            if (ch === "ch-main") state.bootstrap.recent_page.messages = structuredClone(backup);
            state.deltaListener?.({
              kind: "channel_rewound",
              channel_id: ch,
            });
            return backup.length;
          }
          case "bots_retry_turn": {
            if (hand !== "person") throw "human_hand_required";
            (state.retryCalls ??= []).push({ ...args, hand });
            if (state.nextRetryError) {
              const failure = state.nextRetryError;
              state.nextRetryError = null;
              throw failure;
            }
            const now = Date.now();
            const botMsg = {
              seq: now + 5,
              channel_id: args.channel_id,
              sender_id: args.bot_id,
              kind: "bot",
              text: `[${args.bot_id}] retried reply (trigger=${args.trigger_seq ?? "none"})`,
              reply_to_seq: args.trigger_seq ?? null,
              created_at_ms: now + 5,
              metrics: state.nextRetryMetrics ?? {
                duration_ms: 1450,
                model: "gpt-6.2-sol",
                warm: true,
                input_tokens: 800,
                output_tokens: 120,
                cached_tokens: 400,
              },
            };
            state.deltaListener?.({
              kind: "turn_completed",
              bot_id: args.bot_id,
              channel_id: args.channel_id,
              mood: "responded",
              message: botMsg,
              runtime_budget: state.bootstrap.runtime_budget,
            });
            return { bot_message: botMsg };
          }
          case "bots_paste_clipboard_image": {
            if (hand !== "person") throw "human_hand_required";
            (state.pasteImageCalls ??= []).push({ ...args, hand });
            const rel = `attachments/${args.channel_id || "ch-main"}/clip-1.png`;
            return {
              path: `/Users/dev/acme/${rel}`,
              display_path: "clip-1.png",
              stored_rel_path: rel,
              mime_type: "image/png",
              is_image: true,
              width: 320,
              height: 180,
              byte_len: 4096,
              truncated: false,
            };
          }
          case "bots_stage_dropped_files": {
            if (hand !== "person") throw "human_hand_required";
            (state.dropFilesCalls ??= []).push({ ...args, hand });
            if (state.dropFilesGate) {
              const gate = state.dropFilesGate;
              state.dropFilesGate = null;
              await gate;
            }
            return (args.paths || []).map((p) => ({
              path: p,
              display_path: p.split("/").slice(-1)[0],
              stored_rel_path: null,
              mime_type: "text/plain",
              is_image: false,
              width: null,
              height: null,
              byte_len: 64,
              truncated: false,
            }));
          }
          case "render_mermaid":
            return { drawing: {
              width: 220, height: 80,
              marks: [
                { mark: "rect", x: 10, y: 10, width: 80, height: 40, radius: 6, class: "mmd-node" },
                { mark: "text", x: 50, y: 35, anchor: "middle", class: "mmd-text", text: "Start" },
              ],
            } };
          case "read_image_file": {
            (state.imageReads ??= []).push(args.path);
            return { mime: "image/png", data: pixel, bytes: 68 };
          }
          case "bots_read_attachment_preview": {
            (state.previewReads ??= []).push(args);
            return "data:image/png;base64," + pixel;
          }
          case "bots_ide_result": {
            (state.ideReads ??= []).push(args);
            await state.ideGate?.[`${args.channel_id}:${args.seq}`];
            // A fork's copy of the card still links to the room it came from.
            if (args.channel_id === state.ideFork) throw "handoff_source_missing";
            if (!state.ideEvidence) throw "worktree_unavailable";
            return structuredClone(state.ideEvidence);
          }
          case "bots_handoff_to_ide": {
            if (hand !== "person") throw "human_hand_required";
            (state.handoffCalls ??= []).push({ ...args, hand });
            if (state.handoffGate) {
              const gate = state.handoffGate;
              state.handoffGate = null;
              await gate;
            }
            return {
              mode: "ide_draft",
              title: args.title || "IDE Task",
              spec_bytes: 512,
            };
          }
          case "bots_search_vault": {
            (state.vaultSearchCalls ??= []).push(args);
            if (state.vaultSearchGate) {
              const gate = state.vaultSearchGate;
              state.vaultSearchGate = null;
              await gate;
            }
            const allNotes = [
              { slug: "wiki/architecture", title: "Bots Architecture", snippet: "Warm wire pool & channel orchestration" },
              { slug: "wiki/security", title: "Security Boundaries", snippet: "Person-only IPC and private data masking" },
            ];
            const q = String(args.query || "").toLowerCase();
            return allNotes.filter((n) => !q || n.slug.toLowerCase().includes(q) || n.title.toLowerCase().includes(q) || n.snippet.toLowerCase().includes(q)).slice(0, args.limit ?? 8);
          }
          case "bots_active_turns_snapshot": {
            if (state.failSnapshot) throw new Error("snapshot failed");
            const snap = state.activeTurnsSnapshot ? structuredClone(state.activeTurnsSnapshot) : null;
            if (!state.holdSnapshot) return snap;
            state.holdSnapshot = false;
            return new Promise((resolve, reject) => {
              state.releaseSnapshot = () => resolve(snap);
              state.rejectSnapshot = () => reject(new Error("snapshot failed"));
            });
          }
          case "open_ide_accounts_settings":
          case "focus_ide_window":
            return null;
          default:
            return null;
        }
      },
    };
  });

  if (process.env.BOTS_SHOTS_ONLY) {
    if (process.env.BOTS_SHOTS_VIEW === "crud-modals") {
      await checkCrudModals(page, baseUrl);
    } else if (process.env.BOTS_SHOTS_VIEW === "discussion") {
      await shootDiscussion(page, baseUrl, process.env.BOTS_SHOTS_ONLY);
    } else if (process.env.BOTS_SHOTS_VIEW) {
      await shootCreateBot(page, baseUrl, process.env.BOTS_SHOTS_ONLY, process.env.BOTS_SHOTS_VIEW);
    } else {
      await shootDelegation(page, baseUrl, process.env.BOTS_SHOTS_ONLY);
    }
    await browser.close();
    server.close();
    if (failed.length > 0) throw new Error(`ASSERTION FAILED (${failed.length}):\n  ${failed.join("\n  ")}`);
    console.log(`BOTS_SHOTS_OK ${join(SCREENSHOT_DIR, process.env.BOTS_SHOTS_ONLY)}-{dark,light}-ko.png and -settings-{dark,light}-ko.png`);
    return;
  }

  await page.goto(baseUrl, { waitUntil: "networkidle" });

  // Test 1: Single-IPC Bootstrap
  const bootCounts = await page.evaluate(() => window.__TEST_STATE__.counts);
  assert(bootCounts.bots_bootstrap === 1, `expected 1 bots_bootstrap IPC, got ${bootCounts.bots_bootstrap}`);

  // Review item 7 (12-08): the window wears the person's ZeroCode theme and language (`settings_snapshot`), read
  // when it opens or receives `settings:changed`, even while hidden.
  // The machine asks for light here
  // (Playwright's default scheme) while the person's setting says dark.
  const worn = () =>
    page.evaluate(() => ({
      theme: document.documentElement.dataset.theme,
      lang: document.documentElement.lang,
      newBot: document.getElementById("btn-new-bot").textContent.trim(),
      themeSwitch: Boolean(document.getElementById("btn-theme")),
      asked: window.__TEST_STATE__.counts.settings_snapshot || 0,
      contextReads: window.__TEST_STATE__.counts.bots_refresh_context || 0,
    }));
  // The person changes a setting in another ZeroCode window, and the backend says so.
  const personSets = (settings) =>
    page.evaluate((next) => {
      const state = window.__TEST_STATE__;
      state.settings = next;
      state.settingsListener?.({ event: "settings:changed", payload: { revision: 1, keys: ["theme", "locale"] } });
    }, settings);
  // The words on screen are that language's catalog entry; Korean, the source, is written where it is used.
  const wears = (theme, language) =>
    page
      .waitForFunction(
        ([theme, language]) => {
          const words =
            language === "ko"
              ? "+ 새 봇"
              : typeof CATALOG === "object"
                ? CATALOG[language]?.["bots.newBot"]
                : null;
          return (
            document.documentElement.dataset.theme === theme &&
            document.documentElement.lang === language &&
            Boolean(words) &&
            document.getElementById("btn-new-bot").textContent.trim() === words
          );
        },
        [theme, language],
        { timeout: slow(3000) },
      )
      .then(
        () => true,
        () => false,
      );
  const openedIn = await wears("dark", "ko");
  const atBoot = await worn();
  expect(
    openedIn && atBoot.asked >= 1 && !atBoot.themeSwitch,
    `item 7: the window must open in the person's dark theme and Korean, with no theme switch of its own: ${JSON.stringify(atBoot)}`,
  );
  await page.evaluate(() => {
    const mock = window.__TEST_STATE__;
    mock.oauthRow = document.querySelector("#shared-oauth-list li");
    mock.providerRow = document.querySelector("#shared-settings-list li");
  });
  await personSets({ theme: "light", locale: "en", system_locale: "ko" });
  expect(
    await wears("light", "en"),
    `item 7: a change the person makes must be worn at once — light theme and English: ${JSON.stringify(await worn())}`,
  );
  expect((await worn()).contextReads === atBoot.contextReads, "theme and locale changes must not reload Bots context");
  expect(await page.evaluate(() => {
    const mock = window.__TEST_STATE__;
    return mock.oauthRow !== document.querySelector("#shared-oauth-list li") &&
      mock.providerRow !== document.querySelector("#shared-settings-list li");
  }), "a language change must repaint both shared lists");
  // `system` is the machine's, both ways, as in the main window (`applyTheme`, `localeCatalogCode`).
  await page.emulateMedia({ colorScheme: "dark" });
  await personSets({ theme: "system", locale: "system", system_locale: "ja" });
  expect(
    await wears("dark", "ja"),
    `item 7: \`system\` must follow the machine's dark scheme and language: ${JSON.stringify(await worn())}`,
  );
  await page.emulateMedia({ colorScheme: "light" });
  expect(
    await wears("light", "ja"),
    `item 7: under \`system\` the window must turn light with the machine: ${JSON.stringify(await worn())}`,
  );
  await personSets({ theme: "dark", locale: "ko", system_locale: "ko" });
  expect(
    await wears("dark", "ko"),
    `item 7: the window must come back to the person's dark theme and Korean: ${JSON.stringify(await worn())}`,
  );

  const beforeHide = await worn();
  await page.evaluate(() => {
    const mock = window.__TEST_STATE__;
    Object.defineProperty(document, "hidden", { configurable: true, value: true });
    document.dispatchEvent(new Event("visibilitychange"));
    mock.settings = { theme: "light", locale: "en", system_locale: "ko" };
    mock.settingsListener({ payload: { keys: ["theme", "locale", "default_agent"] } });
  });
  expect(await wears("light", "en"), "theme and locale must update while Bots is still hidden");
  const whileHidden = await worn();
  expect(whileHidden.asked === beforeHide.asked + 1, "the hidden settings change must read the new theme and locale immediately");
  expect(whileHidden.contextReads === beforeHide.contextReads, "only the settings event's shared context read must wait");
  await page.evaluate(() => {
    const mock = window.__TEST_STATE__;
    mock.oauthRow = document.querySelector("#shared-oauth-list li");
    mock.providerRow = document.querySelector("#shared-settings-list li");
    mock.accountsListener({ payload: null });
    mock.lineupListener({ payload: 0 });
  });
  expect((await worn()).contextReads === beforeHide.contextReads, "account and model refreshes must wait while hidden, too");
  await page.evaluate(() => {
    delete document.hidden;
    document.dispatchEvent(new Event("visibilitychange"));
  });
  await page.waitForFunction(() => !document.getElementById("btn-refresh-context").hasAttribute("aria-busy"));
  const afterShow = await worn();
  expect(afterShow.asked === whileHidden.asked, "showing Bots must not reread theme or locale");
  expect(afterShow.contextReads === beforeHide.contextReads + 1, "showing Bots must read context once for all hidden events");
  expect(await page.evaluate(() => {
    const mock = window.__TEST_STATE__;
    return mock.oauthRow === document.querySelector("#shared-oauth-list li") &&
      mock.providerRow === document.querySelector("#shared-settings-list li");
  }), "refreshing unchanged context must keep both lists intact");

  for (const [index, payload] of [{ keys: ["default_agent"] }, {}].entries()) {
    await page.evaluate((payload) => window.__TEST_STATE__.settingsListener({ payload }), payload);
    expect((await worn()).contextReads === afterShow.contextReads + index + 1, "routing and generic settings events must reload context");
    await page.waitForFunction(() => !document.getElementById("btn-refresh-context").hasAttribute("aria-busy"));
  }
  await personSets({ theme: "dark", locale: "ko", system_locale: "ko" });
  expect(await wears("dark", "ko"), "the theme must return to dark for the remaining checks");

  // The inspector owns no grid width when hidden and remains a toggleable overlay at narrower widths.
  assert(await page.locator("#bots-inspector").isHidden(), "desktop starts with the inspector folded");
  const firstRow = page.locator("#bots-list .bots-item").first();
  assert(await firstRow.getAttribute("aria-expanded") === "false", "a bot whose card is closed must report collapsed");
  const rightGap = await page.locator(".bots-stage").evaluate((stage) => window.innerWidth - stage.getBoundingClientRect().right);
  assert(rightGap === 0, `closing the inspector left a ${rightGap}px gap at the stage's right edge`);
  const railGap = await page.locator(".bots-stage").evaluate((stage) => stage.getBoundingClientRect().left - document.getElementById("bots-rail").getBoundingClientRect().right);
  assert(railGap === 0, `the Bots rail and stage must meet without a gap or overlap: ${railGap}px`);
  await page.screenshot({ path: join(SCREENSHOT_DIR, "bots-collapsed-inspector-dark-1440.png"), fullPage: false });
  await firstRow.click();
  await page.setViewportSize({ width: 1000, height: 900 });
  await page.locator("#bots-inspector").waitFor({ state: "hidden" });
  await firstRow.click();
  assert(await page.locator("#bots-inspector").isVisible(), "narrow layout must open the card over the talk");
  assert(await firstRow.getAttribute("aria-expanded") === "true", "a bot whose card is open must report expanded");
  assert(await page.evaluate(() => document.activeElement.id) === "btn-close-card", "over the talk, the card takes the keyboard");
  await page.click("#btn-close-card");
  assert(await page.locator("#bots-inspector").isHidden() && await firstRow.evaluate((row) => row === document.activeElement), "closing it returns to the bot's row");
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.click("#inspector-tab-shared");
  assert(await page.locator("#inspector-shared").isVisible() && await page.locator("#inspector-memory").isHidden(), "Shared settings must replace role and memory");
  assert((await page.locator("#shared-oauth-list").textContent()).includes("dev@example.com"), "shared Google sign-in must show the account hint");
  await page.click("#btn-open-ide-accounts");
  assert(await page.evaluate(() => window.__TEST_STATE__.counts.open_ide_accounts_settings) === 1, "shared settings must open the IDE account pane");
  await page.screenshot({ path: join(SCREENSHOT_DIR, "bots-shared-ide-dark-1440.png"), fullPage: false });
  await page.press("#inspector-tab-shared", "ArrowLeft");
  assert(await page.locator("#inspector-memory").isVisible() && await page.locator("#inspector-shared").isHidden(), "arrow keys must return to role and memory");

  // Opening the modal reads fresh context, then follows the IDE until the person chooses an account.
  await page.locator("#bots-list").getByRole("button", { name: /^Reviewer Bot/ }).click();
  const initialContextReads = await page.evaluate(() => {
    const mock = window.__TEST_STATE__;
    mock.context = structuredClone(mock.bootstrap);
    mock.context.accounts.find((account) => account.provider === "codex").active = false;
    mock.context.accounts.unshift({ provider: "codex", id: "", short_id: "oauth", label: "dev@example.com", signed_in: true, active: true, is_system: true, home_label: "~/.codex", auth_kind: "oauth" });
    return mock.counts.bots_refresh_context;
  });
  await page.click("#btn-new-bot");
  const modalAccountStatus = page.locator("#modal-account-status");
  const accountOptions = page.locator("#form-account option");
  const quotaHint = page.locator("#autogen-hint");
  await page.waitForFunction(() => document.querySelector('#form-account option[value=""]')?.textContent.includes("dev@example.com"));
  assert(await page.evaluate(() => window.__TEST_STATE__.counts.bots_refresh_context) > initialContextReads, "opening a new bot must read IDE context again");
  const optionValues = await accountOptions.evaluateAll((options) => options.map((option) => option.value));
  assert(JSON.stringify(optionValues) === JSON.stringify(["", "profile-a1"]), "Codex must list Follow IDE once and first, followed only by managed accounts");
  assert((await accountOptions.first().textContent()).includes("IDE 선택을 따름 · 지금 ~/.codex: dev@example.com"), "Follow IDE must name the active Codex system login");
  assert(await page.inputValue("#form-account") === "", "a new bot must follow the IDE when the system login is active");
  assert(await modalAccountStatus.evaluate((element) => element.classList.contains("is-ok")) && (await modalAccountStatus.textContent()).includes("IDE에서 선택한 계정을 따릅니다"), "an active system login must show the Follow IDE status");
  assert(await quotaHint.textContent() === AUTOGEN_HINT, "the help is the one sentence while a system login is active");
  for (const label of ["#active-bot-account", "#shared-settings-list"]) {
    assert((await page.locator(label).textContent()).includes("~/.codex: dev@example.com"), `${label} must show the active Codex system login`);
  }
  await page.screenshot({ path: join(SCREENSHOT_DIR, "bots-review-fixed-modal-dark-ko.png") });

  await page.evaluate(() => {
    const mock = window.__TEST_STATE__;
    for (const account of mock.context.accounts.filter((account) => account.provider === "codex")) account.active = !account.is_system;
    mock.accountsListener({ payload: null });
  });
  await page.waitForFunction(() => document.querySelector('#form-account option[value=""]')?.textContent.includes("Work Codex"));
  assert(await page.inputValue("#form-account") === "", "switching the active IDE account must not pin a new bot");
  assert(await page.locator("#modal-account-status.is-ok").isVisible(), "the new active account must be usable without pinning");
  assert(await quotaHint.textContent() === AUTOGEN_HINT, "the help does not change when the IDE account switches");
  for (const label of ["#active-bot-account", "#shared-settings-list"]) {
    assert((await page.locator(label).textContent()).includes("Work Codex"), `${label} must follow the IDE switch to the managed account`);
  }
  await page.selectOption("#form-account", "profile-a1");
  await page.selectOption("#form-model", "gpt-6-astra");
  assert((await modalAccountStatus.textContent()).includes("IDE 계정이 바뀌면 이 봇은 멈춥니다"), "choosing the active account explicitly must explain the pin");

  await page.evaluate(() => {
    const mock = window.__TEST_STATE__;
    mock.context.lineup.codex.push({ provider: "openai", id: "acme-model", efforts: [] });
    for (const account of mock.context.accounts.filter((account) => account.provider === "codex")) account.active = account.is_system;
    mock.lineupListener({ payload: 0 });
  });
  await page.waitForFunction(() => [...document.getElementById("form-model").options].some((option) => option.value === "acme-model"));
  assert(await page.inputValue("#form-account") === "profile-a1" && await page.inputValue("#form-model") === "gpt-6-astra", "live refresh must preserve explicit account and model choices");
  assert(await page.locator("#modal-account-status.is-warn").isVisible(), "an inactive pinned account must warn without switching it");
  await page.selectOption("#form-account", "");
  await page.evaluate(() => { window.__TEST_STATE__.context.accounts.find((account) => account.is_system).signed_in = false; });
  await page.click("#btn-refresh-context");
  await page.locator("#modal-account-status.is-halt").waitFor();
  assert((await modalAccountStatus.textContent()).includes("만료"), "following an expired active login must say it expired");
  await page.evaluate(() => {
    const mock = window.__TEST_STATE__;
    mock.context.accounts = mock.context.accounts.filter((account) => account.provider !== "codex");
    mock.accountsListener({ payload: null });
  });
  await page.locator('#form-account option[value="profile-a1"]').waitFor({ state: "detached" });
  assert(await accountOptions.count() === 1 && await page.inputValue("#form-account") === "", "Codex without accounts must offer only Follow IDE");
  assert(await accountOptions.first().textContent() === "IDE 선택을 따름", "Codex without a login must not promise a panel login");
  assert(await page.locator("#modal-account-status.is-halt").isVisible() && await page.locator("#modal-account-status.is-ok").count() === 0, "Codex without a login must halt, not report ready");
  assert(await modalAccountStatus.textContent() === "로그인이 확인되지 않았습니다. IDE 계정 설정을 확인하세요.", "the status must say no Codex login was confirmed");
  assert(!(await quotaHint.textContent()).includes("dev@example.com"), "the quota hint must not name a missing account");
  assert(await wears("dark", "ko"), "the Codex missing login screenshot must be dark Korean");
  await page.screenshot({ path: join(SCREENSHOT_DIR, "bots-delta2-codex-no-login-dark-ko.png"), animations: "disabled" });

  // Claude can use the panel's login even when no managed accounts exist.
  await page.selectOption("#form-provider", "claude");
  await page.locator('#form-account option[value="profile-c1"]').waitFor({ state: "attached" });
  await page.evaluate(() => {
    const mock = window.__TEST_STATE__;
    mock.context.accounts = mock.context.accounts.filter((account) => account.provider !== "claude");
    mock.accountsListener({ payload: null });
  });
  await page.locator('#form-account option[value="profile-c1"]').waitFor({ state: "detached" });
  assert(await page.inputValue("#form-account") === "", "Claude must follow the panel without a managed account");
  assert(await accountOptions.first().textContent() === "IDE 선택을 따름 · 패널과 같은 로그인", "Follow IDE must name the panel login");
  assert(await modalAccountStatus.textContent() === "IDE 패널과 같은 로그인을 따릅니다.", "the status must say Claude follows the panel login");
  assert(await page.locator("#modal-account-status:is(.is-ok, .is-warn, .is-halt)").count() === 0, "the panel login must have a neutral status");
  assert(await quotaHint.textContent() === AUTOGEN_HINT, "the help is the same sentence when Claude follows the panel login");
  assert(await wears("dark", "ko"), "the Claude panel login screenshot must be dark Korean");
  await page.screenshot({ path: join(SCREENSHOT_DIR, "bots-delta2-claude-panel-login-dark-ko.png"), animations: "disabled" });
  await page.click("#btn-cancel-modal");
  await page.click("#btn-bot-discard-close");

  // The shared inspector must agree with the modal when both providers have no account rows.
  await page.click("#inspector-tab-shared");
  const sharedProviderRows = page.locator("#shared-settings-list li");
  const claudePill = sharedProviderRows.filter({ has: page.getByText("Claude", { exact: true }) }).locator(".bots-pill");
  const codexPill = sharedProviderRows.filter({ has: page.getByText("Codex", { exact: true }) }).locator(".bots-pill");
  assert(await claudePill.isVisible() && await claudePill.textContent() === "패널과 같은 로그인", "the inspector must say Claude follows the panel login");
  assert(await claudePill.getAttribute("class") === "bots-pill", "the inspector must not show Claude's panel login as missing or ready");
  assert(await codexPill.isVisible() && await codexPill.textContent() === "로그인 미확인", "the inspector must say no Codex login was confirmed");
  assert(await codexPill.evaluate((pill) => pill.classList.contains("bots-pill-halt") && !pill.classList.contains("bots-pill-ready")), "the inspector must show Codex's missing login as a halt, not ready");
  assert(await wears("dark", "ko"), "the shared inspector screenshot must be dark Korean");
  await page.screenshot({ path: join(SCREENSHOT_DIR, "bots-delta3-shared-inspector-dark-ko.png"), animations: "disabled" });

  const longAccountLabel = "verylongunbrokensharedaccountidentifier0123456789@example.com";
  await page.evaluate((label) => {
    const mock = window.__TEST_STATE__;
    mock.context.accounts.push({ provider: "codex", id: "", short_id: "oauth", label, signed_in: true, active: true, is_system: true, home_label: "~/.codex", auth_kind: "oauth" });
    mock.accountsListener({ payload: null });
  }, longAccountLabel);
  const longCodexPill = codexPill.filter({ hasText: longAccountLabel });
  await longCodexPill.waitFor();
  const sharedAccountBounds = await longCodexPill.evaluate((pill) => {
    const row = pill.closest(".bots-shared-row");
    const card = pill.closest(".bots-shared-card");
    const bounds = (element) => {
      const { left, right, width } = element.getBoundingClientRect();
      return { left, right, width };
    };
    return { pill: bounds(pill), row: bounds(row), card: bounds(card), cardScrollWidth: card.scrollWidth, cardClientWidth: card.clientWidth };
  });
  const { pill: pillRect, row: rowRect, card: cardRect, cardScrollWidth, cardClientWidth } = sharedAccountBounds;
  const rectMeasurements = JSON.stringify(sharedAccountBounds);
  expect(
    [rowRect, cardRect].every((rect) => pillRect.left >= rect.left && pillRect.right <= rect.right && pillRect.width <= rect.width) &&
      cardScrollWidth <= cardClientWidth,
    `item 13: the long shared account pill must fit inside the row and card (px): ${rectMeasurements}`,
  );
  console.log(`BOTS_SHARED_LONG_ACCOUNT_RECT_PX ${rectMeasurements}`);
  await page.locator("#bots-inspector").screenshot({ path: join(SCREENSHOT_DIR, "bots-shared-long-email-dark-1440.png"), animations: "disabled" });
  await page.evaluate(() => {
    const mock = window.__TEST_STATE__;
    mock.context.accounts.pop();
    mock.accountsListener({ payload: null });
  });
  await codexPill.filter({ hasText: "로그인 미확인" }).waitFor();
  await page.press("#inspector-tab-shared", "ArrowLeft");

  // A missing pinned account must remain selected when the person edits and saves the bot.
  await page.locator("#bots-list").getByRole("button", { name: /^Research Bot/ }).click();
  await page.click("#btn-edit-bot");
  const missing = page.locator('#form-account option[value="profile-c1"]');
  await page.waitForFunction(() => document.querySelector('#form-account option[value="profile-c1"]')?.textContent.includes("목록에 없는 계정"));
  assert((await missing.textContent()).includes("profile-c1") && await page.inputValue("#form-account") === "profile-c1", "a missing account must remain selected and keep its ID");
  assert(await page.locator("#modal-account-status.is-halt").isVisible(), "a missing pin must halt, not silently follow the IDE");
  await page.click("#btn-submit-bot");
  await page.locator("#bot-modal").waitFor({ state: "hidden" });
  assert(await page.evaluate(() => window.__TEST_STATE__.updatedDraft.binding.account_id) === "profile-c1", "saving the form must not rebind a missing account");
  await page.evaluate(() => { window.__TEST_STATE__.context = null; });

  // Test 2: Create Bot Modal with Account + Model->Effort Cascade + Cute Avatar + Escape close
  await page.click("#btn-new-bot");
  const providerOpts = await page.evaluate(() =>
    Array.from(document.querySelectorAll("#form-provider option")).map((o) => o.value),
  );
  assert(!providerOpts.includes("acp"), `create modal should not offer unbacked acp provider: ${JSON.stringify(providerOpts)}`);
  await page.selectOption("#form-provider", "antigravity");
  assert(await page.inputValue("#form-account") === "" && await page.locator("#modal-account-status.is-ok").isVisible(), "new Antigravity bots must follow the active IDE account");
  const agyModels = await page.evaluate(() =>
    Array.from(document.querySelectorAll("#form-model option")).map((o) => o.value),
  );
  assert(!agyModels.includes("gpt-6.2-astra"), `antigravity must not fall back to codex models: ${JSON.stringify(agyModels)}`);

  // Review item 6 (12-08): Codex takes no effort from this window (its wire sets the model only), so the
  // field goes while Codex is chosen and comes back, with its cascade, for a provider that takes one.
  await page.selectOption("#form-provider", "codex");
  const codexEffort = await page.evaluate(() => ({
    fieldHidden: document.getElementById("form-effort-field")?.hidden ?? null,
    drawn: document.getElementById("form-effort").getClientRects().length > 0,
  }));
  expect(
    codexEffort.fieldHidden === true && codexEffort.drawn === false,
    `item 6: the create modal offers Codex an effort it never applies: ${JSON.stringify(codexEffort)}`,
  );
  await page.selectOption("#form-provider", "claude");
  await page.waitForFunction(() => document.querySelector('#form-account option[value=""]')?.textContent.includes("Team Claude"));
  assert(await page.inputValue("#form-account") === "" && await page.locator("#modal-account-status.is-ok").isVisible(), "new Claude bots must follow the active IDE account");
  const claudeEffortDrawn = await page.evaluate(() => document.getElementById("form-effort").getClientRects().length > 0);
  expect(claudeEffortDrawn, "item 6: the create modal must offer Claude its efforts");
  await page.selectOption("#form-model", "claude-sonnet-4");
  const effortsFirst = await page.evaluate(() =>
    Array.from(document.querySelectorAll("#form-effort option")).map((o) => o.value),
  );
  assert(
    JSON.stringify(effortsFirst) === JSON.stringify(["medium", "high", "max"]),
    `expected efforts for claude-sonnet-4, got ${JSON.stringify(effortsFirst)}`,
  );
  await page.selectOption("#form-model", "claude-opus-4");
  const effortsAfterModelChange = await page.evaluate(() =>
    Array.from(document.querySelectorAll("#form-effort option")).map((o) => o.value),
  );
  assert(
    JSON.stringify(effortsAfterModelChange) === JSON.stringify(["low", "medium", "high", "max"]),
    `model->effort cascade failed: ${JSON.stringify(effortsAfterModelChange)}`,
  );
  await page.selectOption("#form-provider", "codex");

  // Fill form and capture clean modal screenshot before submit
  await page.fill("#form-bot-id", "bot-architect");
  await page.fill("#form-bot-name", "Architect Bot");
  await page.fill("#form-bot-summary", "Keeps architecture deep and fast.");
  await page.selectOption("#form-shape", "sprout");
  await page.selectOption("#form-palette", "emerald");
  await page.selectOption("#form-account", "profile-a1");
  await page.selectOption("#form-model", "gpt-6.2-astra");
  await page.click("#btn-pick-workspace");
  await page.waitForFunction(() => document.getElementById("workspace-folder-name")?.textContent === "acme");
  const folderDisplayState = await page.evaluate(() => ({
    name: document.getElementById("workspace-folder-name")?.textContent,
    path: document.getElementById("workspace-folder-path")?.textContent,
    clearHidden: document.getElementById("btn-clear-workspace")?.hidden,
  }));
  assert(
    folderDisplayState.name === "acme" &&
      folderDisplayState.path === "/Users/dev/acme" &&
      folderDisplayState.clearHidden === false,
    `folder picker display mismatch: ${JSON.stringify(folderDisplayState)}`,
  );
  await pause(page, 100);
  await page.screenshot({ path: join(SCREENSHOT_DIR, "bots-modal-1440.png"), fullPage: false });

  // Test Escape opens dirty guard when fields were changed, then discard closes modal cleanly
  await page.keyboard.press("Escape");
  await page.locator("#bot-dirty-confirm").waitFor({ state: "visible" });
  await page.click("#btn-bot-discard-close");
  const modalHiddenAfterEsc = await page.evaluate(() => document.getElementById("bot-modal").hidden);
  assert(modalHiddenAfterEsc === true, "Escape + discard should close bot modal");

  await page.click("#btn-new-bot");
  await page.fill("#form-bot-id", "dup-bot");
  await page.fill("#form-bot-name", "Duplicate Test");
  await page.fill("#form-bot-summary", "Triggers error.");
  await page.click("#btn-submit-bot");
  await page.waitForFunction(() => !document.getElementById("modal-error").hidden);
  const modalErrText = await page.textContent("#modal-error");
  assert(modalErrText.includes("같은 ID의 봇이 이미 있습니다") && !modalErrText.includes("duplicate bot id"), `audit item 2: a duplicate ID must be told in plain words, got ${modalErrText}`);

  await page.fill("#form-bot-id", "bot-architect");
  await page.fill("#form-bot-name", "Architect Bot");
  await page.fill("#form-bot-summary", "Keeps architecture deep and fast.");
  await page.selectOption("#form-shape", "sprout");
  await page.selectOption("#form-palette", "emerald");
  await page.selectOption("#form-provider", "codex");
  await page.selectOption("#form-account", "profile-a1");
  await page.selectOption("#form-model", "gpt-6.2-astra");
  await page.click("#btn-pick-workspace");
  await page.waitForFunction(() => document.getElementById("workspace-folder-name")?.textContent === "acme");
  await page.click("#btn-clear-workspace");
  const clearedHidden = await page.evaluate(() => document.getElementById("btn-clear-workspace")?.hidden);
  assert(clearedHidden === true, "clear button should hide after clearing selected folder");

  // While choose_project dialog is open, #folder-picking-strip shows recall & cancel controls.
  await page.evaluate(() => { window.__TEST_STATE__.holdChooseProject = true; });
  await page.click("#btn-pick-workspace");
  await page.waitForFunction(() => document.getElementById("folder-picking-strip")?.hidden === false);
  await page.click("#btn-recall-folder");
  await page.click("#btn-cancel-folder");
  await page.waitForFunction(() => document.getElementById("folder-picking-strip")?.hidden === true);
  await page.evaluate(() => { window.__TEST_STATE__.holdChooseProject = false; });

  await page.click("#btn-folder-display");
  await page.waitForFunction(() => document.getElementById("workspace-folder-name")?.textContent === "acme");
  await page.click("#btn-submit-bot");
  await page.waitForSelector(".bots-list > li:nth-child(3) .bots-item");

  const saveHands = await page.evaluate(() => window.__TEST_STATE__.personHeadersSeen.filter(({ cmd }) => cmd === "bots_create" || cmd === "bots_update"));
  assert(
    saveHands.some(({ cmd }) => cmd === "bots_create") &&
      saveHands.some(({ cmd }) => cmd === "bots_update") &&
      saveHands.every(({ hand }) => hand === "person"),
    `making and changing a bot, an account bot too, must carry the person header: ${JSON.stringify(saveHands)}`,
  );
  const created = await page.evaluate(() => window.__TEST_STATE__.createdPayloads[0]);
  const countsAfterModal = await page.evaluate(() => window.__TEST_STATE__.counts);
  const pickCount = countsAfterModal.choose_project || 0;
  assert(
    pickCount >= 3 &&
      (countsAfterModal.recall_folder_panel || 0) >= 1 &&
      (countsAfterModal.cancel_folder_panel || 0) >= 1,
    `expected choose_project + recall/cancel panel calls, got ${JSON.stringify(countsAfterModal)}`,
  );
  assert(created.binding.account_id === "profile-a1", "snake_case account_id must persist");
  assert(created.binding.model === "gpt-6.2-astra", "selected model must persist");
  expect(created.binding.effort === null, `item 6: a Codex bot is saved with an effort: ${JSON.stringify(created.binding)}`);
  assert(created.workspace_path === "/Users/dev/acme", "workspace_path must persist");
  assert(created.appearance.shape === "sprout", "selected character shape must persist");

  // Test 4 (run before bulk messages): Composer Enter-to-send + seq dedup + Peer Relay + Take Control + Docs Save + 2-step delete
  const beforeSendCount = await page.evaluate(() => window.__BOTS_DEBUG__.getMessageCount());
  await page.fill("#composer-input", "Inspect memory budget");
  await page.press("#composer-input", "Enter");
  await page.waitForFunction((prev) => window.__BOTS_DEBUG__.getMessageCount() === prev + 2, beforeSendCount);
  await pause(page, 60);
  const afterSendCount = await page.evaluate(() => window.__BOTS_DEBUG__.getMessageCount());
  assert(
    afterSendCount === beforeSendCount + 2,
    `expected +2 msgs (deduped bots:delta + IPC reply), got ${beforeSendCount} -> ${afterSendCount}`,
  );
  const liveHidden = await page.evaluate(() => document.getElementById("live-stream-banner").hidden);
  assert(liveHidden === true, "live stream banner should hide on turn_completed");
  assert(await page.locator("#btn-peer-relay").count() === 0 && await page.locator("#relay-status-pill").count() === 0, "removed peer relay clutter stays out of DOM");

  // Test Shared Rooms switching + the list's @
  await page.click('#bots-list [data-bot-ask="bot-reviewer"]');
  const composerAfterAsk = await page.inputValue("#composer-input");
  assert(composerAfterAsk === "@Reviewer Bot ", `a bot's @ should insert the display name, got ${composerAfterAsk}`);
  await page.fill("#composer-input", "");

  await page.click('.bots-channel-btn[data-channel-id="arch-review"]');
  await page.waitForFunction(() => document.querySelector(".bots-msg-text")?.textContent?.includes("#arch-review"));
  await page.click('.bots-channel-btn[data-channel-id="ch-main"]');
  await page.waitForFunction(() => document.querySelector(".bots-msg-text")?.textContent?.includes("warm dual-window mode"));

  // Test cross-channel isolation: delta for #arch-review while viewing #ch-main must not leak into stage/banner
  const countBeforeOtherDelta = await page.evaluate(() => window.__BOTS_DEBUG__.getMessageCount());
  await page.evaluate(() => {
    window.__TEST_STATE__.deltaListener({
      kind: "turn_streaming",
      channel_id: "arch-review",
      bot_id: "bot-reviewer",
      mood: "working",
      live_text: "Background room streaming",
    });
    window.__TEST_STATE__.deltaListener({
      kind: "turn_completed",
      channel_id: "arch-review",
      bot_id: "bot-reviewer",
      mood: "responded",
      message: {
        seq: 88888,
        channel_id: "arch-review",
        sender_id: "bot-reviewer",
        kind: "bot",
        text: "Should stay in arch-review only.",
        created_at_ms: Date.now(),
      },
    });
  });
  await pause(page, 80);
  const leakCheck = await page.evaluate(() => ({
    msgCount: window.__BOTS_DEBUG__.getMessageCount(),
    bannerHidden: document.getElementById("live-stream-banner").hidden,
  }));
  assert(
    leakCheck.msgCount === countBeforeOtherDelta && leakCheck.bannerHidden === true,
    `cross-channel delta leaked into active room: ${JSON.stringify({ countBeforeOtherDelta, leakCheck })}`,
  );

  const research = page.locator("#bots-list").getByRole("button", { name: /^Research Bot/ });
  const reviewer = page.locator("#bots-list").getByRole("button", { name: /^Reviewer Bot/ });
  const mainRoom = page.locator("#channels-list").getByRole("button", { name: "#ch-main" });
  const designRoom = page.locator("#channels-list").getByRole("button", { name: "#ch-design" });
  const send = page.locator("#btn-send");
  const composer = page.locator("#composer-input");
  const liveBanner = page.locator("#live-stream-banner");
  const streamIsCleared = () => streamIsGone(liveBanner);
  const holdResearch = () => page.evaluate(() => { window.__TEST_STATE__.holdSendForBot = "bot-research"; });
  const waitForPendingSend = () => page.waitForFunction(() => Boolean(window.__TEST_STATE__.pendingSend));
  const waitForSendEnabled = () => page.locator("#btn-send:not([disabled])").waitFor();
  await research.click();
  await holdResearch();
  await composer.fill("@bot-research ask @bot-reviewer to check the response");
  await send.click();
  await page.getByText("Reviewer follow-up", { exact: true }).waitFor();
  await waitForPendingSend();
  expect(await streamIsCleared(), "A4 #1: peer_reply must hide and empty the live stream before the send resolves");
  await page.evaluate(() => window.__TEST_STATE__.pendingSend.resolve());
  await waitForSendEnabled();
  expect(await streamIsCleared(), "A4 #1: the live stream must stay hidden and empty after the relay finishes");

  // Keyboard and form submits must respect the room lock after a bot switch.
  await holdResearch();
  const sendsBeforeLock = await page.evaluate(() => window.__TEST_STATE__.counts.bots_send_message || 0);
  await composer.fill("Locked turn once");
  await send.click();
  await waitForPendingSend();
  await reviewer.click();
  expect(await send.getAttribute("data-mode") === "queue" && await send.textContent() === "대기 줄에 올리기" && await send.isDisabled(), "A4 #3: switching bots must not unlock a busy room: the one button offers the queue, and waits for a draft");
  await composer.fill("Duplicate keyboard attempt");
  await composer.press("Enter");
  await composer.fill("Duplicate form attempt");
  const sendsWhileLocked = await page.evaluate(() => {
    document.getElementById("composer-form").dispatchEvent(new Event("submit", { cancelable: true }));
    return window.__TEST_STATE__.counts.bots_send_message;
  });
  expect(sendsWhileLocked === sendsBeforeLock + 1, "A4 #3: keyboard and form submits must not start another send in a busy room");

  await designRoom.click();
  await page.getByText("Shared session room #ch-design ready for all bots.", { exact: true }).waitFor();
  assert(await send.isEnabled() && await send.textContent() === "전송", "A4 #3: switching to an idle room must enable Send");
  await composer.fill("Concurrent review");
  await send.click();
  const reviewReply = page.getByText("[bot-reviewer] live wire reply to: Concurrent review", { exact: true });
  await reviewReply.waitFor();
  await waitForSendEnabled();
  assert(await page.evaluate(() => Boolean(window.__TEST_STATE__.pendingSend)), "the reviewer must finish before the first bot is released");

  await mainRoom.click();
  expect(await composer.inputValue() === "Duplicate form attempt", "returning to ch-main must restore its own draft after sending in ch-design");
  await composer.fill("");
  expect(await send.getAttribute("data-mode") === "queue", "A4 #3: the room switch alone must restore the busy room's lock");
  await research.click();
  assert(await send.isDisabled() && await send.getAttribute("data-mode") === "queue" && await send.textContent() === "대기 줄에 올리기", "returning to a busy room must show the one button as the queue");
  await send.screenshot({ path: join(SCREENSHOT_DIR, "bots-pending-send.png") });
  await personSets({ theme: "dark", locale: "en", system_locale: "ko" });
  assert(await wears("dark", "en"), "the Bots window must switch to English");
  assert(await send.isDisabled() && await send.textContent() === "Add to queue", "a language change must translate the busy room's one button");
  await personSets({ theme: "dark", locale: "ko", system_locale: "ko" });
  assert(await wears("dark", "ko"), "the Bots window must switch back to Korean");
  await page.evaluate(() => window.__TEST_STATE__.deltaListener({
    kind: "turn_streaming",
    channel_id: "ch-main",
    bot_id: "bot-reviewer",
    live_text: "Reviewer partial without a completion event",
  }));
  await liveBanner.waitFor({ timeout: slow(3000) });
  await page.evaluate(() => window.__TEST_STATE__.pendingSend.resolve());
  await waitForSendEnabled();
  expect(
    await liveBanner.isVisible() && (await liveBanner.textContent()).includes("Reviewer partial without a completion event"),
    "Bonus #2: finishing one bot's send must preserve another bot's concurrent live stream",
  );
  await page.evaluate(async () => {
    window.__TEST_STATE__.deltaListener({
      kind: "turn_completed",
      bot_id: "bot-reviewer",
      channel_id: "ch-main",
      mood: "responded",
      message: {
        seq: Date.now(),
        channel_id: "ch-main",
        sender_id: "bot-reviewer",
        kind: "bot",
        text: "Reviewer finished concurrently",
        created_at_ms: Date.now(),
      },
    });
    await new Promise(requestAnimationFrame);
  });
  expect(await streamIsCleared(), "A4 #1: turn_completed clears its own bot's live stream");

  // A rejection in another room must show the failure without replacing the visible draft or stream.
  await holdResearch();
  await composer.fill("Unsent research message");
  await send.click();
  await waitForPendingSend();
  await designRoom.click();
  await reviewer.click();
  await page.evaluate(() => {
    const { deltaListener } = window.__TEST_STATE__;
    deltaListener({ kind: "turn_streaming", channel_id: "ch-design", bot_id: "bot-reviewer", live_text: "Reviewer is still working" });
    deltaListener({ kind: "take_control", bot_id: "bot-research", mood: "waiting" });
  });
  await liveBanner.waitFor({ timeout: slow(3000) });
  await page.evaluate(async () => {
    window.__TEST_STATE__.pendingSend.reject(new Error("Send failed"));
    await new Promise(requestAnimationFrame);
  });
  const failure = await page.locator("#last-compile-info").textContent();
  expect(failure.startsWith("Research Bot — ") && failure.includes(GENERIC_FAILURE) && !failure.includes("Send failed"), `A4 #2: a failed send must show its bot name and a plain sentence in another room, got ${failure}`);
  expect(await composer.inputValue() === "", "A4 #2: a failed send must not restore its draft in another room");
  assert(await liveBanner.isVisible(), "a send finishing in the background must not clear the active room's live reply");
  await page.evaluate(async () => {
    window.__TEST_STATE__.deltaListener({
      kind: "routine_completed",
      message: {
        seq: Date.now(),
        channel_id: "ch-design",
        sender_id: "bot-reviewer",
        kind: "bot",
        text: "Routine check finished",
        created_at_ms: Date.now(),
      },
    });
    await new Promise(requestAnimationFrame);
  });
  expect(await streamIsCleared(), "A4 #1: routine_completed must clear its sender's live stream");
  await research.click();
  expect(await composer.inputValue() === "", "A4 #2: the failed draft must stay in its original room even for the same bot");
  await mainRoom.click();
  expect(await composer.inputValue() === "Unsent research message", "A4 #2: returning to the original room and bot must restore its failed draft");
  await composer.fill("");
  await reviewer.click();
  await research.click();
  expect(await composer.inputValue() === "", "A4 #2: a failed draft must only be restored once");
  await page.locator("#bots-list").getByRole("button", { name: /^Architect Bot/ }).click();

  // Test routine fatigue badge, pause/enable toggle, resume, and delete (person-only)
  const fatigueVisible = await page.evaluate(() => Boolean(document.querySelector(".bots-routine-badge")));
  assert(fatigueVisible, "fatiguePaused badge should render on fatigued routine");
  await page.click(".bots-routine-card .bots-routine-actions button:nth-child(2)");
  await page.waitForFunction(() => document.querySelector(".bots-routine-card")?.classList.contains("is-disabled"));
  await page.click(".bots-routine-card .bots-routine-actions button:nth-child(1)");
  await page.waitForFunction(() => !document.querySelector(".bots-routine-card")?.classList.contains("is-fatigued"));
  await page.click(".bots-routine-card .bots-routine-actions .bots-btn-danger");
  await page.waitForFunction(() => document.querySelectorAll("#routines-list > li").length === 0);
  // Stood up from the form, a routine runs with nobody watching: the person's hand saves it (review item 5).
  await page.click("#btn-new-routine");
  await page.fill("#routine-prompt", "Check the nightly build");
  await page.press("#routine-prompt", "Enter");
  await page.waitForFunction(() => document.querySelectorAll("#routines-list > li").length === 1);

  await page.click("#btn-take-control");
  const takePressed = await page.getAttribute("#btn-take-control", "aria-pressed");
  assert(takePressed === "true", "Take Control toggle should press");

  await page.fill("#doc-role-md", "# Architect Bot\nNever drop bounds checks.");
  await page.click("#btn-save-docs");
  const saveAck = await page.textContent("#inspector-feedback");
  assert(saveAck.length > 0, "expected docs save feedback");

  const handRecords = await page.evaluate(() => window.__TEST_STATE__.personHeadersSeen);
  assert(
    handRecords.some((r) => r.cmd === "bots_send_message" && r.hand === "person") &&
      handRecords.some((r) => r.cmd === "bots_take_control" && r.hand === "person") &&
      handRecords.some((r) => r.cmd === "bots_routine_resume" && r.hand === "person") &&
      handRecords.some((r) => r.cmd === "bots_routine_delete" && r.hand === "person"),
    "person-only commands must carry zerocode-hand=person",
  );
  // Review item 5 (12-08): a turn a relay starts and a routine stood up or switched on are the person's too.
  for (const cmd of ["bots_send_message", "bots_routine_toggle", "bots_routine_save"]) {
    expect(
      handRecords.some((r) => r.cmd === cmd && r.hand === "person"),
      `item 5: \`${cmd}\` must carry zerocode-hand=person: ${JSON.stringify(handRecords)}`,
    );
  }

  // Issue j (12-08): a turn the person took over is kept as a handoff with no words of its own, and the window
  // says it in the person's language — the transcript holds no sentence fixed in one.
  await page.evaluate(() => {
    const now = Date.now() + 1000;
    window.__TEST_STATE__.deltaListener({
      kind: "turn_completed",
      channel_id: "ch-main",
      bot_id: "bot-research",
      mood: "responded",
      message: {
        seq: now,
        channel_id: "ch-main",
        sender_id: "bot-research",
        kind: "system_handoff",
        text: "",
        reply_to_seq: null,
        created_at_ms: now,
      },
    });
  });
  const handoffSaid = await page
    .waitForFunction(
      () =>
        [...document.querySelectorAll(".bots-msg-text")].some(
          (node) => node.textContent === "사용자가 직접 제어를 넘겨받았습니다.",
        ),
      null,
      { timeout: slow(3000) },
    )
    .then(
      () => true,
      () => false,
    );
  expect(handoffSaid, "issue j: a handoff row must say, in the person's language, that the person took control");

  // Round 3, item 5 (12-08): a turn that did not run keeps its fixed reason alone, and the window says it in the
  // person's language — never the text its row holds, which an older build filled with the CLI's diagnostic.
  await page.evaluate(() => {
    const now = Date.now() + 2000;
    const said = ["account", "agy exited with status 1: signed in as person.private@example.org"];
    said.forEach((text, at) => {
      window.__TEST_STATE__.deltaListener({
        kind: "peer_turn_failed",
        channel_id: "ch-main",
        bot_id: "bot-research",
        mood: "failed",
        message: {
          seq: now + at,
          channel_id: "ch-main",
          sender_id: "bot-research",
          kind: "turn_failed",
          text,
          reply_to_seq: null,
          created_at_ms: now + at,
        },
      });
    });
  });
  const failedSaid = await page
    .waitForFunction(
      () => {
        const rows = [...document.querySelectorAll(".bots-msg-text")].map((node) => node.textContent);
        return (
          rows.includes("이 차례는 돌지 않았습니다. 봇에 묶인 계정이 지금 쓰는 계정으로 확인되지 않았습니다.") &&
          rows.includes("이 차례는 답 없이 끝났습니다. 봇이 시작하지 못했거나 도중에 멈췄습니다.") &&
          !rows.some((row) => row.includes("person.private@example.org"))
        );
      },
      null,
      { timeout: slow(3000) },
    )
    .then(
      () => true,
      () => false,
    );
  expect(
    failedSaid,
    "round 3, item 5: a turn that did not run must be said by the window from its reason, never by the text its row holds",
  );

  // Dark and light screenshots, each in the person's setting: the window has no theme switch of its own.
  await personSets({ theme: "dark", locale: "ko", system_locale: "ko" });
  expect(await wears("dark", "ko"), "bots-dark screenshot must be dark theme");
  await page.mouse.move(0, 0);
  await pause(page, 240);
  await page.screenshot({ path: join(SCREENSHOT_DIR, "bots-dark-1440.png"), fullPage: false });

  // Light (wait past the 150ms --motion-fast transition so the settled theme renders)
  await personSets({ theme: "light", locale: "ko", system_locale: "ko" });
  expect(await wears("light", "ko"), "bots-light screenshot must be light theme");
  await page.mouse.move(0, 0);
  await pause(page, 250);
  await page.screenshot({ path: join(SCREENSHOT_DIR, "bots-light-1440.png"), fullPage: false });
  await personSets({ theme: "dark", locale: "ko", system_locale: "ko" });
  await pause(page, 220);

  // Test 3: 10,000-Message Virtualization DOM Cap & Scroll Smoothness
  const virtStats = await page.evaluate(async () => {
    const bulk = Array.from({ length: 10000 }, (_, i) => ({
      seq: i + 1,
      channel_id: "ch-main",
      sender_id: i % 2 === 0 ? "bot-architect" : "person",
      kind: i % 2 === 0 ? "bot" : "human",
      text: `Message #${i + 1}: verified bounded DOM virtualization row.`,
      reply_to_seq: null,
      created_at_ms: 1700000000000 + i * 1000,
    }));
    window.__BOTS_DEBUG__.setBulkMessages(bulk);
    const vp = window.__BOTS_DEBUG__.getScrollViewport();
    const waitFrame = () => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));

    await waitFrame();
    const bottomCount = window.__BOTS_DEBUG__.getMountedMessageCount();

    const t0 = performance.now();
    vp.scrollTop = Math.floor(vp.scrollHeight * 0.5);
    await waitFrame();
    const midCount = window.__BOTS_DEBUG__.getMountedMessageCount();

    vp.scrollTop = 0;
    await waitFrame();
    const firstBeforeNoop = document.querySelector("#transcript-items > article");
    vp.dispatchEvent(new Event("scroll"));
    await waitFrame();
    const firstAfterNoop = document.querySelector("#transcript-items > article");
    const sameNodeOnNoop = Boolean(firstBeforeNoop && firstBeforeNoop === firstAfterNoop);
    const topCount = window.__BOTS_DEBUG__.getMountedMessageCount();
    const elapsedMs = performance.now() - t0;

    return { bottomCount, midCount, topCount, domMsgNodes: document.querySelectorAll(".bot-msg, .bots-msg").length, sameNodeOnNoop, elapsedMs };
  });

  assert(
    virtStats.bottomCount <= 120 && virtStats.midCount <= 120 && virtStats.topCount <= 120 && virtStats.domMsgNodes <= 120 && virtStats.sameNodeOnNoop,
    `DOM node cap / noop reuse check failed at 10,000 msgs: ${JSON.stringify(virtStats)}`,
  );

  // Test 5: Responsive 390px mobile overflow check + main & rail drawer screenshots
  await page.setViewportSize({ width: 390, height: 844 });
  await pause(page, 100);
  const mobileOverflow = await page.evaluate(() => ({
    scrollWidth: document.documentElement.scrollWidth,
    innerWidth: window.innerWidth,
  }));
  assert(
    mobileOverflow.scrollWidth <= mobileOverflow.innerWidth,
    `390px horizontal overflow: ${JSON.stringify(mobileOverflow)}`,
  );
  await page.screenshot({ path: join(SCREENSHOT_DIR, "bots-mobile-390.png"), fullPage: false });
  await page.click("#btn-toggle-rail");
  await pause(page, 180);
  await page.screenshot({ path: join(SCREENSHOT_DIR, "bots-mobile-rail-390.png"), fullPage: false });
  await page.mouse.click(370, 300);
  await page.locator("#bots-rail").waitFor({ state: "hidden" });
  assert(
    (await page.getAttribute("#btn-toggle-rail", "aria-expanded")) === "false",
    "the list lies over the button that brought it, so a press beside it puts it away",
  );

  const desktopOverflow = await (async () => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await pause(page, 50);
    return page.evaluate(() => ({
      scrollWidth: document.documentElement.scrollWidth,
      innerWidth: window.innerWidth,
    }));
  })();
  assert(
    desktopOverflow.scrollWidth <= desktopOverflow.innerWidth,
    `1440px horizontal overflow: ${JSON.stringify(desktopOverflow)}`,
  );

  // In-modal delete confirmation test (no 4s timer; names bot & what disappears)
  await page.click("#btn-edit-bot");
  await page.locator("#bot-modal").waitFor({ state: "visible" });
  await page.click("#btn-modal-delete-bot");
  const armed = await page.evaluate(() => ({
    panelVisible: !document.getElementById("bot-delete-panel").hidden,
    title: document.getElementById("bot-delete-title").textContent,
    desc: document.getElementById("bot-delete-desc").textContent,
    deleteCalls: window.__TEST_STATE__.counts.bots_delete || 0,
  }));
  assert(
    armed.panelVisible &&
      armed.title.includes("Architect Bot") &&
      armed.desc.includes("ROLE.md") &&
      armed.desc.includes("MEMORY.md") &&
      armed.deleteCalls === 0,
    `expected in-modal delete confirmation without deleting yet: ${JSON.stringify(armed)}`,
  );
  await page.click("#btn-modal-confirm-delete-bot");
  await page.waitForFunction(() => (window.__TEST_STATE__.counts.bots_delete || 0) === 1);
  await page.locator("#bot-modal").waitFor({ state: "hidden" });

  assert(errors.length === 0, `browser errors encountered:\n${errors.join("\n")}`);

  // Test 6: Main IDE page (`ui/index.html`) showing the #nav-bots entry button, on the window suites' own backend:
  // it answers every command the boot asks — the settings snapshot among them — so a page error is a defect here.
  const { files: ideFiles, origin: ideOrigin } = await createWindowServer();
  const ideErrors = [];
  const { page: idePage } = await openWindowTestPage(browser, ideOrigin, {
    faults: ideErrors,
    context: { viewport: { width: 1440, height: 900 } },
  });
  const navBotsBox = await idePage.evaluate(() => {
    const el = document.getElementById("nav-bots");
    if (!el) return null;
    const r = el.getBoundingClientRect();
    return { width: r.width, height: r.height, hidden: el.hidden };
  });
  assert(navBotsBox && navBotsBox.width > 0 && navBotsBox.height > 0 && !navBotsBox.hidden, `IDE #nav-bots missing/invisible: ${JSON.stringify(navBotsBox)}`);
  await idePage.screenshot({ path: join(SCREENSHOT_DIR, "ide-main-dark-1440.png"), fullPage: false });

  // Issue k (12-08): a Bots window that does not open says why, to the person and not only to the console.
  const refusal = "bots window refused by the test backend";
  await idePage.evaluate((reason) => {
    window.__ANSWER__.open_bots_window = () => Promise.reject(reason);
  }, refusal);
  await idePage.click("#nav-bots");
  const reasonShown = await idePage
    .waitForFunction((reason) => document.body.innerText.includes(reason), refusal, { timeout: slow(3000) })
    .then(
      () => true,
      () => false,
    );
  expect(reasonShown, "issue k: the Bots button's failure must show its reason");
  await idePage.evaluate(() => {
    for (const listener of window.__LISTENERS__["settings:open"] ?? []) {
      listener({ event: "settings:open", payload: "provider-accounts" });
    }
  });
  await idePage.locator('.settings-pane[data-pane="provider-accounts"]').waitFor({ state: "visible" });

  // 210: IDE handoff receiver (`bots:handoff-task`) populates empty #wt-spec and protects existing #wt-spec draft via askConfirm
  await idePage.evaluate(() => {
    window.__CREATE_WORKTREE_COUNT__ = 0;
    window.__ANSWER__.create_worktree = () => {
      window.__CREATE_WORKTREE_COUNT__ += 1;
      return Promise.resolve(null);
    };
    for (const listener of window.__LISTENERS__["bots:handoff-task"] ?? []) {
      listener({
        event: "bots:handoff-task",
        payload: { channel_id: "ch-main", source_seq: 5, draft_id: "draft-a", title: "첫 번째 안건", spec: "## Goal\n첫 번째 명세" },
      });
    }
  });
  await idePage.locator("#wt-new-scrim").waitFor({ state: "visible" });
  expect(await idePage.isChecked("#wt-bot-return") && !await idePage.isChecked("#wt-bot-start"), "a draft offers results without starting work");
  const firstHandoff = await idePage.evaluate(() => {
    const spec = document.getElementById("wt-spec");
    return {
      value: spec.value,
      selStart: spec.selectionStart,
      selEnd: spec.selectionEnd,
      created: window.__CREATE_WORKTREE_COUNT__,
    };
  });
  expect(
    firstHandoff.value === "첫 번째 안건\n## Goal\n첫 번째 명세"
      && firstHandoff.selStart === 0
      && firstHandoff.selEnd === "첫 번째 안건".length
      && firstHandoff.created === 0,
    `empty IDE handoff mismatch: ${JSON.stringify(firstHandoff)}`,
  );

  // User edits #wt-spec and selects a span; second handoff must ask confirmation and preserve text+selection on decline
  try {
    await idePage.evaluate(() => {
      const spec = document.getElementById("wt-spec");
      spec.value = "기존 작업 초안";
      spec.focus();
      spec.setSelectionRange(2, 5);
      for (const listener of window.__LISTENERS__["bots:handoff-task"] ?? []) {
        listener({
          event: "bots:handoff-task",
          payload: { channel_id: "ch-main", source_seq: 6, title: "두 번째 안건", spec: "## Goal\n새 명세" },
        });
      }
    });
    await idePage.locator("#ask-scrim").waitFor({ state: "visible", timeout: slow(1500) });
    expect((await idePage.inputValue("#wt-spec")) === "기존 작업 초안", "second IDE handoff must not overwrite #wt-spec before user confirmation");
    await idePage.click("#ask-no");
    await idePage.locator("#ask-scrim").waitFor({ state: "hidden", timeout: slow(1500) });
    const declinedHandoff = await idePage.evaluate(() => {
      const spec = document.getElementById("wt-spec");
      return {
        value: spec.value,
        selStart: spec.selectionStart,
        selEnd: spec.selectionEnd,
        created: window.__CREATE_WORKTREE_COUNT__,
      };
    });
    expect(
      declinedHandoff.value === "기존 작업 초안"
        && declinedHandoff.selStart === 2
        && declinedHandoff.selEnd === 5
        && declinedHandoff.created === 0,
      `declining IDE handoff overwrite must preserve existing text and selection: ${JSON.stringify(declinedHandoff)}`,
    );

    // Confirming replaces #wt-spec cleanly with incoming handoff and never creates a worktree automatically
    await idePage.evaluate(() => {
      for (const listener of window.__LISTENERS__["bots:handoff-task"] ?? []) {
        listener({
          event: "bots:handoff-task",
          payload: { channel_id: "ch-main", source_seq: 7, title: "두 번째 안건", spec: "## Goal\n새 명세" },
        });
      }
    });
    await idePage.locator("#ask-scrim").waitFor({ state: "visible", timeout: slow(1500) });
    await idePage.click("#ask-yes");
    await idePage.locator("#ask-scrim").waitFor({ state: "hidden", timeout: slow(1500) });
    const acceptedHandoff = await idePage.evaluate(() => {
      const spec = document.getElementById("wt-spec");
      return {
        value: spec.value,
        selStart: spec.selectionStart,
        selEnd: spec.selectionEnd,
        created: window.__CREATE_WORKTREE_COUNT__,
      };
    });
    expect(
      acceptedHandoff.value === "두 번째 안건\n## Goal\n새 명세"
        && acceptedHandoff.selStart === 0
        && acceptedHandoff.selEnd === "두 번째 안건".length
        && acceptedHandoff.created === 0,
      `confirmed IDE handoff overwrite mismatch: ${JSON.stringify(acceptedHandoff)}`,
    );

    // Both confirmations start from the same draft. Accepting the second must explain how to resend it.
    const firstResult = "검색 결과 정렬";
    const resendNotice = idePage.locator(".toast").filter({ hasText: /초안이 바뀌.*봇 대화에서 다시 보낼/ });
    await idePage.evaluate((titles) => {
      const event = "bots:handoff-task";
      for (const title of titles) {
        for (const listener of window.__LISTENERS__[event]) listener({ event, payload: { title } });
      }
    }, [firstResult, "검색 기록 삭제"]);
    await idePage.click("#ask-yes");
    expect((await idePage.inputValue("#wt-spec")) === firstResult, "the first queued handoff must replace the original draft");
    expect(await resendNotice.isHidden(), "the first replacement must not show a resend notice");
    await idePage.click("#ask-yes");
    await idePage.locator("#ask-scrim").waitFor({ state: "hidden", timeout: slow(1500) });
    expect((await idePage.inputValue("#wt-spec")) === firstResult, "the stale handoff must keep the first accepted draft");
    expect(
      await resendNotice.isVisible(),
      "a stale handoff must explain that the draft changed and the result can be resent from Bots",
    );
    const measureHandoffControls = (notes) => {
      const notices = notes.map((note) => note.getBoundingClientRect());
      const blocked = [".wt-more", "#wt-more", "#wt-create", "#wt-new-close", "#wt-spec"].filter((selector) => {
        const control = document.querySelector(`#wt-new-scrim ${selector}`);
        const r = control.getBoundingClientRect();
        const hit = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2);
        return !control.contains(hit) || notices.some((n) =>
          n.left < r.right && n.right > r.left && n.top < r.bottom && n.bottom > r.top);
      });
      return { notices: notices.length, blocked };
    };
    const originalViewport = idePage.viewportSize();
    try {
      for (const [width, height] of [[1440, 900], [640, 480], [390, 844]]) {
        await idePage.setViewportSize({ width, height });
        const handoffControls = await idePage.locator(".toast:visible").evaluateAll(measureHandoffControls);
        expect(
          handoffControls.notices >= 2 && handoffControls.blocked.length === 0,
          `${width}x${height}: both handoff notices must leave the worktree controls reachable: ${JSON.stringify(handoffControls)}`,
        );
      }
    } finally {
      await idePage.setViewportSize(originalViewport);
    }

    // A resend can have the same room title. Declining a competing request must keep the entire accepted spec.
    const resentSpec = "## Goal\n초안 준비\n\n남은 것: 접근성 검사\n- 디자이너 · 실패\n- Studio Bot · 사람을 기다림\n\n## Acceptance Criteria\n- [ ] 시안 확인\n   첫 화면에서\n- [ ] 공개하기";
    await idePage.evaluate(({ title, spec }) => {
      const event = "bots:handoff-task";
      for (const body of [spec, "## Goal\n다른 작업"]) {
        for (const listener of window.__LISTENERS__[event]) listener({ event, payload: { title, spec: body } });
      }
    }, { title: firstResult, spec: resentSpec });
    await idePage.click("#ask-yes");
    await idePage.click("#ask-no");
    await idePage.locator("#ask-scrim").waitFor({ state: "hidden", timeout: slow(1500) });
    expect((await idePage.inputValue("#wt-spec")) === `${firstResult}\n${resentSpec}`, "a declined queued request must leave the full resent draft intact");

    // Stale confirmation when #wt-spec changes while askConfirm is open must be ignored
    await idePage.evaluate(() => {
      for (const listener of window.__LISTENERS__["bots:handoff-task"] ?? []) {
        listener({
          event: "bots:handoff-task",
          payload: { channel_id: "ch-main", source_seq: 8, title: "세 번째 안건", spec: "## Goal\n덮어쓰기 금지" },
        });
      }
    });
    await idePage.locator("#ask-scrim").waitFor({ state: "visible", timeout: slow(1500) });
    await idePage.evaluate(() => { document.getElementById("wt-spec").value = "대화창 중 수정한 초안"; });
    await idePage.click("#ask-yes");
    await idePage.locator("#ask-scrim").waitFor({ state: "hidden", timeout: slow(1500) });
    expect((await idePage.inputValue("#wt-spec")) === "대화창 중 수정한 초안", "stale IDE confirm after #wt-spec edit must be ignored");

    // Stale confirmation when #wt-new-scrim closes while askConfirm is open must stay hidden and never reopen form
    await idePage.evaluate(() => {
      for (const listener of window.__LISTENERS__["bots:handoff-task"] ?? []) {
        listener({
          event: "bots:handoff-task",
          payload: { channel_id: "ch-main", source_seq: 9, title: "네 번째 안건", spec: "## Goal\n다시 열기 금지" },
        });
      }
    });
    await idePage.locator("#ask-scrim").waitFor({ state: "visible", timeout: slow(1500) });
    await idePage.evaluate(() => { document.getElementById("wt-new-close").click(); });
    await idePage.locator("#wt-new-scrim").waitFor({ state: "hidden", timeout: slow(1500) });
    await idePage.click("#ask-yes");
    await idePage.locator("#ask-scrim").waitFor({ state: "hidden", timeout: slow(1500) });
    expect(await idePage.locator("#wt-new-scrim").isHidden(), "stale IDE confirm after closing worktree form must never reopen it");

    // Resolved Jira draft: decline preserves draft/Jira/selection; approved handoff clears derived name & Jira link/context and submits clean spec; delayed work_item_seed is dropped
    await idePage.evaluate(async () => {
      window.__JIRA_STATUS__ = {
        connected: true,
        sites: [{ id: "site-ex", site_url: "https://jira.example.com", email: "dev@example.com" }],
        credential_error: null,
      };
      await refreshJiraStatus();
      window.__SEED_PROMISES__ = [];
      window.__ANSWER__.work_item_seed = (args) => {
        const text = (args.text ?? "").trim();
        if (text === "https://jira.example.com/browse/OPS-42") {
          return {
            item: { kind: "jira", number: 42, key: "OPS-42", repo: null },
            label: "Jira OPS-42",
            display_name: "Fix OPS-42",
            seed_name: "fix-ops-42",
            apply_auto_name: (args.current ?? "") === "" || (args.current ?? "") === (args.lastAuto ?? null),
            fallback: "quartz",
          };
        }
        if (text === "https://jira.example.com/browse/OPS-99") {
          return new Promise((resolve) => {
            window.__SEED_PROMISES__.push(() => resolve({
              item: { kind: "jira", number: 99, key: "OPS-99", repo: null },
              label: "Jira OPS-99",
              display_name: "Fix OPS-99",
              seed_name: "fix-ops-99",
              apply_auto_name: (args.current ?? "") === "" || (args.current ?? "") === (args.lastAuto ?? null),
              fallback: "quartz",
            }));
          });
        }
        return { item: null, label: "", display_name: text, seed_name: "", apply_auto_name: false, fallback: "quartz" };
      };
      window.__ANSWER__.jira_agent_context = (args) => ({
        title: `Issue ${args.key}`,
        status: "In Progress",
        comment_count: 1,
        prompt: `OLD_JIRA_CONTEXT_${args.key}`,
        orchestration_prompt: `OLD_JIRA_ORCH_${args.key}`,
      });
      window.__ANSWER__.jira_issue_options = () => ({ transitions: [] });
      window.__CREATED_JOBS__ = [];
      window.__LINK_JIRA_CALLS__ = [];
      // The window refreshes its active checkout from the catalog after switching.
      // Keep the fake catalog consistent with the path the fake Git command accepted.
      const projects = await invoke("project_catalog");
      const trees = projects[0].worktrees;
      window.__ANSWER__.project_catalog = () => structuredClone(projects);
      window.__ANSWER__.set_active_worktree = ({ path }) => {
        const chosen = trees.find((tree) => tree.path === path);
        if (!chosen) throw "worktree_unavailable";
        for (const tree of trees) tree.active = tree === chosen;
        return chosen.branch;
      };
      window.__ANSWER__.create_worktree = (args) => {
        window.__CREATED_JOBS__.push(args);
        const branch = `handoff-${window.__CREATED_JOBS__.length}`;
        const tree = {
          path: `${projects[0].path}/.worktrees/${branch}`,
          branch,
          is_main: false,
          is_folder: false,
          prunable: false,
          active: false,
          setup: { kind: "nothing" },
        };
        trees.push(tree);
        return Promise.resolve(structuredClone(tree));
      };
      window.__ANSWER__.link_jira_worktree = (args) => {
        window.__LINK_JIRA_CALLS__.push(args);
        return null;
      };
      setWorktreeForm(true);
      const agentPicker = document.getElementById("wt-agent");
      agentPicker.value = "codex";
      agentPicker.dispatchEvent(new Event("change"));
      const spec = document.getElementById("wt-spec");
      spec.value = "https://jira.example.com/browse/OPS-42";
      spec.dispatchEvent(new Event("input"));
    });
    await idePage.locator("#wt-jira-link").waitFor({ state: "visible", timeout: slow(2000) });
    await idePage.waitForFunction(() => document.getElementById("wt-jira-context-preview")?.textContent.includes("OLD_JIRA_CONTEXT_OPS-42"));

    // Decline with resolved Jira preserves text, selection, derived name and Jira link
    await idePage.evaluate(() => {
      const spec = document.getElementById("wt-spec");
      spec.focus();
      spec.setSelectionRange(0, 5);
      for (const listener of window.__LISTENERS__["bots:handoff-task"] ?? []) {
        listener({
          event: "bots:handoff-task",
          payload: { channel_id: "ch-main", source_seq: 10, title: "거절될 안건", spec: "## Goal\n유지 확인" },
        });
      }
    });
    await idePage.locator("#ask-scrim").waitFor({ state: "visible", timeout: slow(1500) });
    await idePage.click("#ask-no");
    await idePage.locator("#ask-scrim").waitFor({ state: "hidden", timeout: slow(1500) });
    const afterDeclineJira = await idePage.evaluate(() => {
      const spec = document.getElementById("wt-spec");
      return {
        spec: spec.value,
        selStart: spec.selectionStart,
        selEnd: spec.selectionEnd,
        nameText: document.getElementById("wt-name-text").value,
        jiraHidden: document.getElementById("wt-jira-link").hidden,
        agent: document.getElementById("wt-agent").value,
      };
    });
    expect(
      afterDeclineJira.spec === "https://jira.example.com/browse/OPS-42"
        && afterDeclineJira.selStart === 0
        && afterDeclineJira.selEnd === 5
        && afterDeclineJira.nameText === "Fix OPS-42"
        && !afterDeclineJira.jiraHidden
        && afterDeclineJira.agent === "codex",
      `declining handoff over resolved Jira must keep draft, selection, Jira link and agent: ${JSON.stringify(afterDeclineJira)}`,
    );

    // Confirm over resolved Jira clears stale derived name and Jira link/context, keeps agent, and submits clean spec
    await idePage.evaluate(() => {
      for (const listener of window.__LISTENERS__["bots:handoff-task"] ?? []) {
        listener({
          event: "bots:handoff-task",
          payload: { channel_id: "ch-main", source_seq: 11, draft_id: "draft-b", title: "두 번째 안건", spec: "## Goal\n새 명세" },
        });
      }
    });
    await idePage.locator("#ask-scrim").waitFor({ state: "visible", timeout: slow(1500) });
    await idePage.click("#ask-yes");
    await idePage.locator("#ask-scrim").waitFor({ state: "hidden", timeout: slow(1500) });
    const afterAcceptJira = await idePage.evaluate(() => ({
      spec: document.getElementById("wt-spec").value,
      nameText: document.getElementById("wt-name-text").value,
      jiraHidden: document.getElementById("wt-jira-link").hidden,
      seedHidden: document.getElementById("wt-seed").hidden,
      agent: document.getElementById("wt-agent").value,
    }));
    expect(
      afterAcceptJira.spec === "두 번째 안건\n## Goal\n새 명세"
        && afterAcceptJira.nameText === ""
        && afterAcceptJira.jiraHidden
        && afterAcceptJira.seedHidden
        && afterAcceptJira.agent === "codex",
      `confirmed handoff must clear derived name/Jira link while keeping agent: ${JSON.stringify(afterAcceptJira)}`,
    );

    const launchesBefore1 = await idePage.evaluate(() => window.__LAUNCHES__ ?? 0);
    await idePage.locator("#wt-bot-origin").screenshot({ path: join(SCREENSHOT_DIR, "ide-choices.png"), animations: "disabled" });
    await idePage.click("#wt-create");
    await idePage.locator("#wt-new-scrim").waitFor({ state: "hidden", timeout: slow(2000) });
    await idePage.waitForFunction((n) => (window.__LAUNCHES__ ?? 0) === n + 1, launchesBefore1);
    const submit1 = await idePage.evaluate(() => ({
      created: window.__CREATED_JOBS__.at(-1),
      linkCalls: window.__LINK_JIRA_CALLS__.length,
      launched: window.__LAUNCHED__,
    }));
    expect(
      submit1.created?.spec === "두 번째 안건\n## Goal\n새 명세"
        && submit1.created.botDraftId === "draft-b"
        && submit1.linkCalls === 0
        && submit1.launched?.agent === "codex"
        && submit1.launched?.prompt === "",
      `submission after approved handoff must carry no old derived name, Jira link, or Jira context: ${JSON.stringify(submit1)}`,
    );

    // Delayed work_item_seed result arriving after approved handoff must be ignored
    await idePage.evaluate(() => {
      setWorktreeForm(true);
      const agentPicker = document.getElementById("wt-agent");
      agentPicker.value = "codex";
      agentPicker.dispatchEvent(new Event("change"));
      const spec = document.getElementById("wt-spec");
      spec.value = "https://jira.example.com/browse/OPS-99";
      spec.dispatchEvent(new Event("input"));
    });
    await idePage.waitForFunction(() => (window.__SEED_PROMISES__?.length || 0) === 1, null, { timeout: slow(1500) });
    await idePage.evaluate(() => {
      for (const listener of window.__LISTENERS__["bots:handoff-task"] ?? []) {
        listener({
          event: "bots:handoff-task",
          payload: { channel_id: "ch-main", source_seq: 12, draft_id: "draft-c", title: "지연 차단 안건", spec: "## Goal\n늦은 응답 무시" },
        });
      }
    });
    await idePage.locator("#ask-scrim").waitFor({ state: "visible", timeout: slow(1500) });
    await idePage.click("#ask-yes");
    await idePage.locator("#ask-scrim").waitFor({ state: "hidden", timeout: slow(1500) });
    await idePage.evaluate(async () => {
      window.__SEED_PROMISES__.shift()?.();
      await new Promise((r) => setTimeout(r, 40));
    });
    const afterDelayedSeed = await idePage.evaluate(() => ({
      spec: document.getElementById("wt-spec").value,
      nameText: document.getElementById("wt-name-text").value,
      jiraHidden: document.getElementById("wt-jira-link").hidden,
      seedHidden: document.getElementById("wt-seed").hidden,
      agent: document.getElementById("wt-agent").value,
    }));
    expect(
      afterDelayedSeed.spec === "지연 차단 안건\n## Goal\n늦은 응답 무시"
        && afterDelayedSeed.nameText === ""
        && afterDelayedSeed.jiraHidden
        && afterDelayedSeed.seedHidden
        && afterDelayedSeed.agent === "codex",
      `delayed work_item_seed after approved handoff must be dropped: ${JSON.stringify(afterDelayedSeed)}`,
    );
    const launchesBefore2 = await idePage.evaluate(() => window.__LAUNCHES__ ?? 0);
    const draftSpec = idePage.locator("#wt-spec");
    await draftSpec.fill(afterDelayedSeed.spec + " 수정");
    expect(!await idePage.isChecked("#wt-bot-return"), "editing a bot draft always resets room sharing");
    await idePage.check("#wt-bot-return");
    await idePage.check("#wt-bot-start");
    await draftSpec.fill(afterDelayedSeed.spec);
    expect(!await idePage.isChecked("#wt-bot-return") && !await idePage.isChecked("#wt-bot-start"),
      "restoring the original words cannot inherit choices made for a different draft");
    await idePage.check("#wt-bot-start");
    await idePage.click("#wt-create");
    await idePage.locator("#wt-new-scrim").waitFor({ state: "hidden", timeout: slow(2000) });
    await idePage.waitForFunction((n) => (window.__LAUNCHES__ ?? 0) === n + 1, launchesBefore2);
    const submit2 = await idePage.evaluate(() => ({
      created: window.__CREATED_JOBS__.at(-1),
      linkCalls: window.__LINK_JIRA_CALLS__.length,
      launched: window.__LAUNCHED__,
    }));
    expect(
      submit2.created?.spec === "지연 차단 안건\n## Goal\n늦은 응답 무시"
        && !("botDraftId" in submit2.created)
        && submit2.linkCalls === 0
        && submit2.launched?.agent === "codex"
        && submit2.launched?.prompt === submit2.created.spec,
      `submission after delayed work_item_seed must carry no stale seed/Jira link/context: ${JSON.stringify(submit2)}`,
    );

    // A creation may succeed while navigation fails. The current terminal must
    // receive no prompt for a different checkout, and creation must not repeat.
    const beforeBlocked = await idePage.evaluate(() => {
      window.__ANSWER__.set_active_worktree = () => { throw "worktree_unavailable"; };
      for (const listener of window.__LISTENERS__["bots:handoff-task"] ?? []) {
        listener({ event: "bots:handoff-task", payload: {
          channel_id: "ch-main", source_seq: 13, draft_id: "draft-d", title: "새 폴더에서만 실행", spec: "새 폴더 확인",
        } });
      }
      return { launches: window.__LAUNCHES__, creates: window.__CREATED_JOBS__.length };
    });
    await idePage.locator("#wt-new-scrim").waitFor({ state: "visible" });
    await idePage.evaluate(() => {
      const picker = document.getElementById("wt-agent");
      picker.value = "codex";
      picker.dispatchEvent(new Event("change"));
    });
    await idePage.check("#wt-bot-start");
    await idePage.click("#wt-create");
    await idePage.waitForFunction(() => document.body.innerText.includes("작업 트리를 열지 못해 명세를 보내지 않았습니다"));
    expect(await idePage.evaluate(({ launches, creates }) =>
      window.__LAUNCHES__ === launches && window.__CREATED_JOBS__.length === creates + 1, beforeBlocked),
      "a successful create with failed navigation cannot prompt the previous terminal or retry creation");

    await idePage.evaluate(async () => {
      delete window.__ANSWER__.work_item_seed;
      delete window.__ANSWER__.jira_agent_context;
      delete window.__ANSWER__.jira_issue_options;
      delete window.__ANSWER__.link_jira_worktree;
      delete window.__ANSWER__.create_worktree;
      window.__JIRA_STATUS__ = { connected: false, sites: [] };
      await refreshJiraStatus();
    });
  } catch (err) {
    expect(false, `IDE handoff draft preservation failed: ${err.message}`);
  }

  await idePage.close();
  ideFiles.close();
  expect(ideErrors.length === 0, `the IDE page raised errors:\n${ideErrors.join("\n")}`);

  await page.goto(`${baseUrl}?empty`, { waitUntil: "networkidle" });
  assert(await page.locator("#bots-onboard").isVisible(), "onboarding must show when there are no bots");
  assert(await page.locator("#active-bot-wire").isHidden() && await page.locator("#transcript-empty").isHidden(), "the unconfigured stage must not show placeholders intended for a bot");
  assert(await page.locator("#room-label").textContent() === "#ch-main", "the empty stage must show the active channel");
  assert(await page.locator("#btn-take-control").isHidden(), "the empty stage must hide controls that require a bot");
  await page.screenshot({ path: join(SCREENSHOT_DIR, "bots-onboarding-dark-1440.png"), fullPage: false });
  await page.click('[data-channel-id="arch-review"]');
  assert(await page.locator("#room-label").textContent() === "#arch-review", "the empty stage title must follow channel selection");
  await page.click('[data-channel-id="ch-main"]');
  await page.click("#btn-view-shared-settings");
  assert(await page.locator("#inspector-shared").isVisible(), "onboarding must link to the shared inspector");
  await page.click("#btn-close-card");
  assert(await page.evaluate(() => document.activeElement.id) === "btn-view-shared-settings", "with no bot to go back to, closing it returns to the button that opened it");
  await page.click("#btn-view-shared-settings");
  await page.evaluate(() => {
    const mock = window.__TEST_STATE__;
    mock.extraReservedBotIds = ["bot-1"];
    mock.contextRefreshGate = new Promise((release) => { mock.releaseContextRefresh = release; });
  });
  await page.click("#btn-first-bot");
  assert(await page.locator("#bot-modal").isVisible(), "the onboarding button must open the new bot form");
  await page.fill("#form-bot-name", "성능 리뷰어");
  assert(await page.inputValue("#form-bot-id") === "bot-1", "before refresh, the first fallback ID should be available");
  await page.evaluate(() => window.__TEST_STATE__.releaseContextRefresh());
  await page.waitForFunction(() => document.getElementById("form-bot-id").value === "bot-2");
  await page.evaluate(() => {
    const mock = window.__TEST_STATE__;
    mock.extraReservedBotIds = [];
    mock.contextRefreshGate = null;
  });
  await page.keyboard.press("Escape");
  await page.click("#btn-bot-discard-close");

  await page.setViewportSize({ width: 390, height: 844 });
  await page.click("#btn-onboard-autogen");
  const idea = page.locator("#form-autogen-idea");
  assert(await idea.evaluate((input) => document.activeElement === input), "quick generation must focus the bot idea");
  const autogenFits = await page.locator(".bots-autogen-row").evaluate((row) => {
    const [input, button] = row.children;
    return row.scrollWidth === row.clientWidth && button.offsetTop > input.offsetTop;
  });
  assert(autogenFits, "the generation controls must stack without overflow at 390 px");
  await page.setViewportSize({ width: 1440, height: 900 });

  assert(await quotaHint.textContent() === AUTOGEN_HINT, "the help is the same sentence whichever account drafts");
  await page.waitForFunction(() => !document.getElementById("btn-refresh-context").hasAttribute("aria-busy"));
  await page.fill("#form-bot-name", "성능 리뷰어");
  assert(await page.inputValue("#form-bot-id") === "bot-1", "Korean names must suggest a valid fallback ID");
  await page.fill("#form-bot-name", "Sample Bot");
  assert(await page.inputValue("#form-bot-id") === "bot-sample-bot", "ASCII names should suggest a bot ID");
  await page.fill("#form-bot-id", "my-bot");
  await page.fill("#form-bot-name", "Another Name");
  assert(await page.inputValue("#form-bot-id") === "my-bot", "name edits must not replace a manually entered ID");
  await page.fill("#form-bot-summary", "A workspace teammate.");

  // The name, the ID and the line above were typed by the person, so the first press only says what a second one does.
  await idea.fill("  Review pull requests  ");
  await idea.press("Enter");
  const askingStatus = page.locator('#autogen-status[data-state="warn"]');
  await askingStatus.waitFor();
  assert((await askingStatus.textContent()) === "직접 고친 이름·소울 내용이 덮어쓰입니다. 다시 누르면 덮어씁니다.", "the first press must warn in one line before it writes over what the person typed");
  assert((await page.locator("#btn-autogen-bot").textContent()).trim() === "덮어쓰고 생성", "the button must say what the next press does");
  assert(await page.evaluate(() => !window.__TEST_STATE__.counts.bots_auto_generate_draft), "the warning press must not run the model");
  assert(await page.inputValue("#form-bot-name") === "Another Name" && await page.inputValue("#form-bot-id") === "my-bot" && await page.inputValue("#form-bot-summary") === "A workspace teammate.", "the warning press must leave the typed words alone");

  await page.evaluate(() => { window.__TEST_STATE__.failAutogen = true; });
  await idea.press("Enter");
  const failedStatus = page.locator('#autogen-status[data-state="error"]');
  await failedStatus.waitFor();
  assert((await failedStatus.textContent()).includes("초안을 만들지 못했습니다"), "generation errors must show a safe, localized message");
  assert(await idea.inputValue() === "  Review pull requests  ", "generation errors must not erase the idea");
  assert(await page.evaluate(() => !window.__TEST_STATE__.counts.bots_create), "Enter in the idea field must not save the form");

  await page.evaluate(() => { window.__TEST_STATE__.failAutogen = false; });
  for (const [reason, words] of [
    ["quota_wall", "구독 사용 한도에 도달했습니다"],
    ["login_wall", "로그인이 필요합니다"],
    ["in_flight", "이미 만들고 있습니다"],
    ["budget", "모델 실행을 더 시작할 수 없습니다"],
    ["cli_refused", "CLI가 초안 생성에 실패했습니다"],
    ["timed_out", "모델이 45초 안에 답하지 않았습니다"],
  ]) {
    await page.evaluate((reason) => { window.__TEST_STATE__.autogenRefusal = reason; }, reason);
    await page.click("#btn-autogen-bot");
    await askingStatus.waitFor();
    await page.click("#btn-autogen-bot");
    await failedStatus.waitFor();
    assert((await failedStatus.textContent()).includes(words), `${reason} must have its own localized explanation`);
  }
  await page.evaluate(() => { window.__TEST_STATE__.autogenRefusal = null; });
  await page.click("#btn-autogen-bot");
  await askingStatus.waitFor();
  await page.click("#btn-autogen-bot");
  await page.waitForFunction(() => Boolean(window.__TEST_STATE__.finishAutogen));
  assert(await page.locator("#btn-autogen-bot").isDisabled(), "generation must disable the button while the model is running");
  assert(await page.locator("#btn-submit-bot").isDisabled(), "save must wait for the draft");
  assert((await page.locator("#autogen-status").textContent()) === "만드는 중… 최대 45초 걸릴 수 있습니다", "while the model runs, the status must say the wall it may take");
  const gen = await page.evaluate(() => ({
    args: window.__TEST_STATE__.autogenRequests.at(-1),
    press: window.__TEST_STATE__.personHeadersSeen.at(-1),
  }));
  assert(gen.press.cmd === "bots_auto_generate_draft" && gen.press.hand === "person", "generating must send the person header");
  assert(gen.args.idea === "Review pull requests" && gen.args.locale === "ko" && gen.args.preferred_provider === "codex", "generating must send the trimmed idea, locale, and provider preference");
  await page.evaluate(() => { window.__TEST_STATE__.finishAutogen(); });
  const readyStatus = page.locator('#autogen-status[data-state="ready"]');
  await readyStatus.waitFor();
  assert((await readyStatus.textContent()).includes("Claude · claude-opus-4"), "the draft must name the model that generated it");
  const fields = {
    "bot-id": "bot-change-reviewer",
    "bot-name": "Change Reviewer",
    "bot-summary": "Looks for regressions before merge.",
    shape: "star",
    palette: "violet",
    provider: "claude",
    account: "",
    model: "claude-opus-4",
    effort: "medium",
    "role-md": "# Change Reviewer\n\n## Working Style\nCheck the diff and explain each finding.",
  };
  for (const [field, value] of Object.entries(fields)) {
    assert(await page.inputValue(`#form-${field}`) === value, `draft must populate ${field}`);
  }
  assert(await page.locator("#form-role-bytes").textContent() === `${new TextEncoder().encode(fields["role-md"]).length} / 16,384 B`, "the editor must count the generated Soul bytes");
  await page.screenshot({ path: join(SCREENSHOT_DIR, "bots-autogen-draft.png"), fullPage: false });
  await page.click("#btn-submit-bot");
  await page.locator("#bot-modal").waitFor({ state: "hidden" });
  const draft = await page.evaluate(() => window.__TEST_STATE__.createdPayloads.at(-1));
  assert(draft.id === fields["bot-id"] && draft.role_md === fields["role-md"], "saving must persist the generated Soul as ROLE.md");
  assert(draft.binding.account_id === null, "a generated draft must save as Follow IDE, not as an account pin");

  await page.click("#inspector-tab-memory");
  await page.click("#btn-edit-bot");
  assert(await page.locator("#autogen-panel").isHidden() && await page.locator("#form-role-field").isVisible(), "editing a saved bot must hide generation and show the Soul editor");
  await page.keyboard.press("Escape");
  await page.locator("#bot-modal").waitFor({ state: "hidden" });
  assert(await page.locator("#btn-take-control").isVisible(), "the card must show bot controls after creation");

  await page.click("#btn-new-bot");
  await page.fill("#form-bot-name", "성능 리뷰어");
  await page.fill("#form-bot-summary", "Reviews performance.");
  await page.click("#btn-submit-bot");
  await page.locator("#bot-modal").waitFor({ state: "hidden" });
  const koreanBot = await page.evaluate(() => window.__TEST_STATE__.createdPayloads.at(-1));
  assert(koreanBot.id === "bot-1", "a Korean name must save without a manual ID");
  assert(koreanBot.binding.account_id === null, "a manual draft must also save as Follow IDE by default");
  await page.click("#btn-new-bot");
  await page.fill("#form-bot-name", "성능 리뷰어");
  assert(await page.inputValue("#form-bot-id") === "bot-2", "fallback IDs must skip existing bots");
  await page.keyboard.press("Escape");
  await page.click("#btn-bot-discard-close");

  await page.click("#btn-new-routine");
  await page.fill("#routine-prompt", "Check the nightly build");
  await page.press("#routine-prompt", "Enter");
  await page.waitForFunction(() => document.querySelectorAll("#routines-list > li").length === 1);
  await page.click("#btn-edit-bot");
  await page.click("#btn-modal-delete-bot");
  await page.click("#btn-modal-confirm-delete-bot");
  await page.locator("#bots-list").getByRole("button", { name: /성능 리뷰어/ }).waitFor({ state: "hidden" });
  assert(await page.evaluate(() => window.__TEST_STATE__.bootstrap.routines.some(({ spec }) => spec.bot_id === "bot-1")), "the deleted bot's routine must still reference bot-1 in this fixture");
  await page.click("#btn-new-bot");
  await page.fill("#form-bot-name", "테스트 리뷰어");
  assert(await page.inputValue("#form-bot-id") === "bot-2", "fallback IDs must skip bot-1 while a routine still references it");
  await page.keyboard.press("Escape");
  await page.click("#btn-bot-discard-close");
  await page.setViewportSize({ width: 1440, height: 900 });
  page.setDefaultTimeout(slow(3500));
  await checkStageB2MentionsAndRelay(page, baseUrl);
  await checkBotMarkdown(page, baseUrl);
  await checkAuditChat(page, baseUrl);
  await checkConversationLayout(page, baseUrl);
  await checkAuditChrome(page, baseUrl);
  await checkStageB2QueueAndRoutines(page, baseUrl);
  await checkStageBDelta(page, baseUrl);
  await checkRoomNamesAndUnread(page, baseUrl);
  await checkRoomActivity(page, baseUrl);
  await checkBotsAtWork(page, baseUrl);
  await checkStopAndQuestions(page, baseUrl);
  await checkLinksAndFieldRefusals(page, baseUrl);
  await checkBubbles(page, baseUrl);
  await checkSliceOneReview(page, baseUrl);
  await shootConversation(page, baseUrl, "bots-bubbles");
  await checkDiscussion(page, baseUrl);
  await shootDiscussion(page, baseUrl, "bots-discussion");
  await checkDelegation(page, baseUrl);
  await shootDelegation(page, baseUrl, "bots-delegation");
  await checkStageC2Endpoint(page, baseUrl);
  await checkAutogenChoices(page, baseUrl);
  await checkRolePresets(page, baseUrl);
  await checkIdeTools(page, baseUrl);
  await checkMobileQueue(page, baseUrl);
  await checkCrudModals(page, baseUrl);
  await checkBotsEfficiencySlice2(page, baseUrl);
  await checkBotsV2Slice3(page, baseUrl);
  await checkBots208Fixes(page, baseUrl);
  await checkBotsV3Phase1(page, baseUrl);
  await checkBotsV3Phase2(page, baseUrl);
  await checkBots210Fixes(page, baseUrl);
  await checkBotOwnership(page, baseUrl);
  await checkBotDraftRecovery(page, baseUrl);
  await checkRoomReturns(page, baseUrl);
  await checkBots213bFixes(page, baseUrl);
  await checkBotsRoomUxAndCharts(page, baseUrl);
  assert(errors.length === 0, `browser errors encountered:\n${errors.join("\n")}`);

  await browser.close();
  server.close();

  if (failed.length > 0) {
    throw new Error(`ASSERTION FAILED (${failed.length}):\n  ${failed.join("\n  ")}`);
  }

  console.log(
    `BOTS_E2E_OK bootstrap=${bootCounts.bots_bootstrap} dom_10k=${JSON.stringify(virtStats)} mobile=${mobileOverflow.scrollWidth}/${mobileOverflow.innerWidth} desktop=${desktopOverflow.scrollWidth}/${desktopOverflow.innerWidth} screenshots=${SCREENSHOT_DIR} (${loadNote()})`,
  );
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
