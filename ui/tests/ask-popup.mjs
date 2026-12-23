import { openWindowTestPage, recordBootPhases, waitBootSettled } from "./window-boot.mjs";

/* The ask popup: every question the window puts to the person, in one place.
 *
 * A tool permission, a question an agent asks (zo's image retry), the
 * Computer Use confirm and its hand-over, and the window's own confirm
 * (`askConfirm`) are five KINDS of ask. They share one frame, one queue, one
 * keyboard and one seat in the middle of the window, and each kind wears its
 * own title and body. This suite drives the popup only through what the
 * backend sends (`session:frame`, `computer:confirm`, `computer:handoff`) and
 * what a person does (keys and clicks), and reads it back off the document —
 * never through the popup's own variables — so it says what the person sees.
 *
 *   WINDOW_SUITES=ask-popup node ui/tests/window.mjs */

/* The titles in the five languages the window speaks, pinned here in words so
 * a catalog that drifted into another language, or into a key nobody
 * translated, fails instead of agreeing with itself. */
export const ASK_TITLES = Object.freeze({
  tool: { ko: "이 도구를 실행할까요?", en: "Run this tool?", ja: "このツールを実行しますか？", zh: "要运行这个工具吗？", es: "¿Ejecutar esta herramienta?" },
  declined_images: { ko: "이미지 없이 다시 시도할까요?", en: "Retry without the images?", ja: "画像なしで再試行しますか？", zh: "要不带图片重试吗？", es: "¿Reintentar sin las imágenes?" },
  question: { ko: "에이전트가 묻습니다", en: "The agent has a question", ja: "エージェントから質問があります", zh: "智能体有个问题", es: "El agente tiene una pregunta" },
  payment: { ko: "결제 단추를 누를까요?", en: "Press the payment control?", ja: "支払いボタンを押しますか？", zh: "要按下支付按钮吗？", es: "¿Pulsar el control de pago?" },
  transfer: { ko: "이체 단추를 누를까요?", en: "Press the transfer control?", ja: "振込ボタンを押しますか？", zh: "要按下转账按钮吗？", es: "¿Pulsar el control de transferencia?" },
  delete: { ko: "삭제 단추를 누를까요?", en: "Press the delete control?", ja: "削除ボタンを押しますか？", zh: "要按下删除按钮吗？", es: "¿Pulsar el control de borrado?" },
  handoff: { ko: "사람이 할 차례", en: "Your turn", ja: "あなたの番です", zh: "轮到你了", es: "Te toca a ti" },
});

/* The code card (t-40807) in the five languages the window speaks, pinned in
 * words for the same reason as the titles: a catalog that drifted, or a key
 * nobody translated, fails here instead of agreeing with itself. `{{min}}` and
 * `{{max}}` are the window's numbers, written out the way the page shows them. */
export const ASK_CODE_WORDS = Object.freeze({
  ko: { title: "인증번호를 입력해 주세요", label: "인증번호", hint: "4~10자의 숫자·영문 · 창이 에이전트가 정한 칸에 한 번 입력합니다. 에이전트는 번호를 받지 않습니다", send: "보내기", cancel: "취소", invalid: "4~10자의 숫자·영문으로 입력해 주세요" },
  en: { title: "Enter the code", label: "Code", hint: "4–10 letters or digits · the window types it once into the field the agent named; the agent never receives it", send: "Send", cancel: "Cancel", invalid: "Enter 4–10 letters or digits" },
  ja: { title: "コードを入力してください", label: "コード", hint: "4〜10文字の英数字 · エージェントが指定した欄にウィンドウが一度だけ入力します。エージェントには渡りません", send: "送信", cancel: "キャンセル", invalid: "4〜10文字の英数字で入力してください" },
  zh: { title: "请输入验证码", label: "验证码", hint: "4–10 位数字或字母 · 由窗口一次性输入到智能体指定的输入框；智能体不会收到验证码", send: "发送", cancel: "取消", invalid: "请输入 4–10 位数字或字母" },
  es: { title: "Escribe el código", label: "Código", hint: "De 4 a 10 letras o dígitos · la ventana lo escribe una vez en el campo que indicó el agente; el agente no lo recibe", send: "Enviar", cancel: "Cancelar", invalid: "Escribe de 4 a 10 letras o dígitos" },
});

/* What a card whose answer was refused says of the terminal the same question
 * stands in, in the five languages the window speaks — for a question with
 * three choices, so the numbers are 1/2/3 (t-49081). */
export const ASK_TERMINAL_WORDS = Object.freeze({
  ko: "터미널에서도 답할 수 있습니다 — 번호(1/2/3)를 누르거나, ↑↓로 골라 Enter를 누르세요.",
  en: "You can also answer in the terminal: press 1/2/3, or pick with ↑↓ and press Enter.",
  ja: "ターミナルでも答えられます — 番号(1/2/3)を押すか、↑↓ で選んで Enter を押してください。",
  zh: "也可以在终端里回答 — 按数字(1/2/3)，或用 ↑↓ 选好后按 Enter。",
  es: "También puedes responder en la terminal: pulsa 1/2/3, o elige con ↑↓ y pulsa Enter.",
});

/* What the window says when a press finds that nobody can take the answer any
 * more, in the five languages the window speaks (t-51007). */
export const ASK_GONE_WORDS = Object.freeze({
  ko: "이 질문을 한 세션에 더는 닿을 수 없습니다 — 답을 받을 곳이 없어 질문을 닫았습니다.",
  en: "The session that asked this can no longer be reached — nothing can take the answer, so the question was closed.",
  ja: "この質問をしたセッションにはもう届きません — 回答を受け取る相手がいないため、質問を閉じました。",
  zh: "已无法连接提出这个问题的会话 — 回答无处可送，问题已关闭。",
  es: "Ya no se puede llegar a la sesión que hizo esta pregunta — nadie puede recibir la respuesta, así que la pregunta se cerró.",
});

/* What the backend answers for a card whose session it can no longer reach:
 * it holds no channel for the session, or the channel it holds refuses the
 * connection (`SESSION_UNREACHABLE`, shell_runtime.rs). A marker, not prose. */
const UNREACHABLE = "zerocode:session-unreachable";

/* What the window sends for a card with a line: the plain card's fields and
 * the limits the page may show (`codeAsk`, from core's one table). */
const CODE_CARD = Object.freeze({ reason: "카카오톡 인증번호", timeoutMs: 180000, codeAsk: { min: 4, max: 10, typedMax: 20 } });

/* The hands every scenario shares, put on the page once: what the backend
 * says (`frame`, `event`), what the popup shows (`look`), and the two
 * answers it can be given (`sent`: a permission's, `answered`: Computer
 * Use's). */
const installHands = () => {
  const T = {
    settle: (ms = 90) => new Promise((done) => setTimeout(done, ms)),
    fire(name, payload) {
      for (const handler of window.__LISTENERS__[name] ?? []) handler({ payload });
    },
    frame(session, body) {
      T.fire("session:frame", { session, frame: body });
    },
    ended(session) {
      T.fire("session:ended", { session, reason: null });
    },
    sent: [],
    answered: [],
    codes: [],
    /* The backend's verdict on a typed code: the one rule of core's
     * `OneTimeCode::parse` (groups dropped, four to ten letters or digits),
     * written out as the stub's own — the page never judges. */
    codeVerdict(typed) {
      if (T.gone) return "gone";
      return /^[A-Za-z0-9]{4,10}$/.test(String(typed).replace(/[ -]/g, "")) ? "delivered" : "invalid";
    },
    gone: false,
    reset() {
      T.sent.length = 0;
      T.answered.length = 0;
      T.codes.length = 0;
      T.gone = false;
    },
    /* Puts text in the card's field the way a hand would leave it (no key
     * events); a card with no field takes nothing, so a card that lost its
     * line fails the checks beside it, not this call. */
    typeIn(text) {
      const input = document.getElementById("ask-code-input");
      if (input) input.value = text;
      return input?.value ?? null;
    },
    /* What the person would see of the card's line right now. */
    code() {
      const row = document.getElementById("ask-code");
      const input = document.getElementById("ask-code-input");
      const said = (id) => {
        const node = document.getElementById(id);
        return node && !node.hidden && !node.closest("[hidden]") ? node.textContent.trim() : null;
      };
      if (!row || !input) return { present: false };
      return {
        present: true,
        shown: !row.hidden && !row.closest("[hidden]") && row.getClientRects().length > 0,
        label: said("ask-code-label"),
        hint: said("ask-code-hint"),
        error: said("ask-code-error"),
        labelledBy: input.labels?.[0]?.id ?? null,
        describedBy: (input.getAttribute("aria-describedby") ?? "").split(/\s+/).filter(Boolean),
        invalid: input.getAttribute("aria-invalid"),
        autocomplete: input.getAttribute("autocomplete"),
        type: input.type,
        maxLength: input.maxLength,
        value: input.value,
        focused: document.activeElement === input,
      };
    },
    /* What the person would read off the popup right now. A part that is
     * hidden reads as null, so "no tool chip" is `mono === null`. */
    look() {
      const scrim = document.getElementById("ask-scrim");
      const section = scrim?.querySelector(".permission");
      if (!scrim || !section) return { present: false, shown: false };
      const said = (id) => {
        const node = document.getElementById(id);
        return node && !node.hidden && !node.closest("[hidden]") ? node.textContent.trim() : null;
      };
      const rect = section.getBoundingClientRect();
      const buttons = [...section.querySelectorAll("button")].filter((one) => !one.closest("[hidden]"));
      const focus = document.activeElement;
      return {
        present: true,
        shown: !scrim.hidden && !scrim.classList.contains("is-closing"),
        kind: section.dataset.kind ?? null,
        agent: said("ask-agent"),
        title: said("ask-title"),
        mono: said("ask-body"),
        why: said("ask-why"),
        fallback: said("ask-fallback"),
        clock: said("ask-clock"),
        more: said("ask-more"),
        buttons: buttons.map((one) => one.textContent.trim()),
        focus: focus && scrim.contains(focus)
          ? (focus.tagName === "BUTTON" ? focus.textContent.trim() : focus.tagName === "INPUT" ? `#${focus.id}` : "(dialog)")
          : null,
        rect: {
          cx: Math.round(rect.left + rect.width / 2),
          cy: Math.round(rect.top + rect.height / 2),
          top: Math.round(rect.top),
          bottom: Math.round(rect.bottom),
          width: Math.round(rect.width),
          vw: innerWidth,
          vh: innerHeight,
        },
      };
    },
  };
  window.__ASK_T__ = T;
  window.__ANSWER__.respond_permission = (args) => {
    T.sent.push(JSON.parse(JSON.stringify(args)));
    return null;
  };
  window.__ANSWER__.computer_confirm_answer = (args) => {
    T.answered.push(JSON.parse(JSON.stringify(args)));
    return true;
  };
  window.__ANSWER__.computer_handoff_code = (args) => {
    T.codes.push(JSON.parse(JSON.stringify(args)));
    return T.codeVerdict(args.code);
  };
};

/* Waits `count` painted frames — for a check that something did NOT happen, where there is no event to wait for. */
const frames = (page, count) =>
  page.evaluate((n) => new Promise((done) => {
    const step = (left) => (left === 0 ? done() : requestAnimationFrame(() => step(left - 1)));
    step(n);
  }), count);

/* Runs one scenario on a fresh page and turns a throw into a failed check
 * with its reason, so one broken scenario does not hide the rest. */
async function scenario(browser, origin, name, ok, body) {
  const { page, faults } = await openWindowTestPage(browser, origin, { before: recordBootPhases });
  try {
    await page.evaluate(installHands);
    await body(page, faults);
  } catch (error) {
    ok(`the ${name} scenario ran to its end`, false, String(error?.stack ?? error).split("\n").slice(0, 3).join(" | "));
  } finally {
    await page.close();
  }
}

/* ------------------------------------------------------------------ kinds */

async function tool(browser, origin, ok) {
  await scenario(browser, origin, "tool permission", ok, async (page, faults) => {
    const seen = await page.evaluate(async () => {
      const T = window.__ASK_T__;
      T.frame("s-a", {
        type: "permission_prompt",
        prompt_id: 11,
        tool_name: "bash",
        reasoning: "git status를 실행해 작업 트리 상태를 확인합니다.",
        audit_hint: "risk: medium; explicitly unblock with [y] Allow once",
        choices: [
          { key: "y", label: "한 번 허용", decision: "allow_once" },
          { key: "n", label: "거부", decision: "deny" },
        ],
      });
      await T.settle();
      return { ...T.look(), shortSession: shortSession("s-a") };
    });
    ok(
      "a tool permission wears its own title, its tool chip and its risk line, and the key that opens it is the first choice",
      seen.shown && seen.kind === "tool" && seen.title === ASK_TITLES.tool.ko && seen.mono === "bash"
        && seen.why.includes("git status") && seen.why.includes("risk: medium")
        && seen.agent.includes(seen.shortSession) && seen.buttons.join() === "한 번 허용,거부"
        && seen.focus === "한 번 허용" && seen.more === null,
      JSON.stringify(seen),
    );
    await page.keyboard.press("Enter");
    await page.waitForTimeout(90);
    const answered = await page.evaluate(() => window.__ASK_T__.sent.slice());
    ok(
      "Enter answers the tool permission with the choice it opened on, by the permission road",
      answered.length === 1 && answered[0].session === "s-a" && answered[0].promptId === 11 && answered[0].decision === "allow_once",
      JSON.stringify(answered),
    );

    // The same question in the middle of a sentence, after a pause to pick the next word or a line only broken: the
    // next key is the sentence's, not an answer.
    const interrupted = [];
    for (const [last, promptId] of [["a", 131], ["Shift+Enter", 132], ["Alt+Enter", 133]]) {
      await page.evaluate(async () => {
        window.__ASK_T__.reset();
        await openTermTab({ placement: "tab" });
        keySink.focus();
      });
      await page.keyboard.press(last);
      await page.waitForTimeout(1300);
      const midway = await page.evaluate((prompt_id) => {
        const T = window.__ASK_T__;
        T.frame("s-a", {
          type: "permission_prompt", prompt_id, tool_name: "bash", reasoning: "rm -r build", audit_hint: null,
          choices: [{ key: "y", label: "한 번 허용", decision: "allow_once" }, { key: "n", label: "거부", decision: "deny" }],
        });
        return document.activeElement?.classList.contains("permission") ?? false;
      }, promptId);
      await page.keyboard.press("Space");
      await page.keyboard.press("Enter");
      const typedOver = await page.evaluate(() => window.__ASK_T__.sent.length);
      await page.keyboard.press("Tab");
      await page.keyboard.press("Enter");
      await page.waitForTimeout(90);
      const meant = await page.evaluate(() => window.__ASK_T__.sent.map((one) => one.decision).join());
      interrupted.push({ last, midway, typedOver, meant });
    }
    ok(
      "a permission that comes up in the middle of a sentence takes none of its keys for an answer, and Tab then Enter still gives one",
      interrupted.every((one) => one.midway && one.typedOver === 0 && one.meant === "allow_once"),
      JSON.stringify(interrupted),
    );

    // A frame that names the classifier's decline as its tool but says nothing
    // of its kind is a tool prompt: the window never recognises a question by
    // a tool string.
    const decline = await page.evaluate(async () => {
      const T = window.__ASK_T__;
      T.reset();
      T.frame("s-a", {
        type: "permission_prompt",
        prompt_id: 12,
        tool_name: "safety-classifier decline",
        reasoning: "declined",
        audit_hint: null,
        choices: [{ key: "y", label: "허용", decision: "allow_once" }, { key: "n", label: "거부", decision: "deny" }],
      });
      await T.settle();
      return T.look();
    });
    ok(
      "a frame with no kind is a tool prompt whatever its tool is called",
      decline.kind === "tool" && decline.title === ASK_TITLES.tool.ko && decline.mono === "safety-classifier decline",
      JSON.stringify(decline),
    );
    await page.keyboard.press("Escape");
    await page.waitForTimeout(90);
    const escaped = await page.evaluate(() => window.__ASK_T__.sent.slice());
    ok(
      "Escape refuses a tool permission: the deny choice goes back for that very prompt",
      escaped.length === 1 && escaped[0].promptId === 12 && escaped[0].decision === "deny",
      JSON.stringify(escaped),
    );
    const explicit = await page.evaluate(async () => {
      const T = window.__ASK_T__;
      T.frame("s-a", { type: "permission_prompt", prompt_id: 13, kind: "tool", tool_name: "write", reasoning: "", audit_hint: null });
      await T.settle();
      const seen = T.look();
      T.reset();
      return seen;
    });
    ok(
      "a frame that says kind tool is the same tool prompt, with the default allow and deny when it lists no choices",
      explicit.kind === "tool" && explicit.title === ASK_TITLES.tool.ko && explicit.mono === "write"
        && explicit.buttons.join() === "허용,거부" && explicit.why === null,
      JSON.stringify(explicit),
    );
    // The prompt above still stands: refused here, so the next one opens alone
    // instead of waiting behind it.
    await page.keyboard.press("Escape");
    await page.waitForTimeout(90);
    // A question only the person may answer (zo's `person_only` on the frame):
    // Enter is no answer — neither an allow nor a refusal — and the person
    // picks one. The frame is the shape zo sends: two choices, the field last.
    // Its words are the ones zo's schedule guard writes for a schedule of its
    // own (five lines), and its risk note is the one every tool prompt carries.
    const personOnly = await page.evaluate(async () => {
      const T = window.__ASK_T__;
      T.reset();
      T.frame("s-a", {
        type: "permission_prompt",
        prompt_id: 14,
        tool_name: "CronCreate",
        reasoning: "A schedule runs by itself: each time it comes due, zo opens a turn here on this prompt, with nobody watching.\nCalled: Morning check\nRuns: \"Run the wallet check and report\"\nWhen: 0 9 * * 1-5 (Asia/Seoul time). Next: Thu 2026-11-12 09:00 · Fri 2026-11-13 09:00 · Mon 2026-11-16 09:00\nWhere: /Users/dev/project",
        audit_hint: "risk: high; explicitly unblock with [o] Allow once",
        risk_level: "high",
        choices: [
          { key: "o", label: "Allow once", decision: "allow_once" },
          { key: "n", label: "Deny", decision: "deny" },
        ],
        person_only: true,
      });
      await T.settle();
      const opened = T.look();
      // The terminal's key sink focused behind the popup: the keyboard comes
      // back to the frame, not to a choice.
      keySink.focus();
      const why = document.getElementById("ask-why");
      return {
        opened,
        returned: T.look().focus,
        // What the person reads: a reason of several lines, line by line.
        lines: why.innerText.split("\n").map((line) => line.trim()).filter(Boolean),
        space: getComputedStyle(why).whiteSpace,
      };
    });
    ok(
      "a reason of several lines is read line by line",
      personOnly.space === "pre-line" && personOnly.lines.length === 6
        && personOnly.lines[1] === "Called: Morning check" && personOnly.lines[4] === "Where: /Users/dev/project"
        && personOnly.lines[5].startsWith("risk: high"),
      JSON.stringify({ lines: personOnly.lines, space: personOnly.space }),
    );
    ok(
      "a question only the person may answer opens on none of its choices, and a focus that left comes back to the frame",
      personOnly.opened.shown && personOnly.opened.kind === "tool" && personOnly.opened.mono === "CronCreate"
        && personOnly.opened.buttons.join() === "Allow once,Deny" && personOnly.opened.focus === "(dialog)"
        && personOnly.returned === "(dialog)",
      JSON.stringify(personOnly),
    );
    await page.keyboard.press("Enter");
    await page.waitForTimeout(90);
    const unanswered = await page.evaluate(() => ({ sent: window.__ASK_T__.sent.slice(), shown: window.__ASK_T__.look().shown }));
    ok(
      "Enter answers such a question nothing: no decision goes back and the question stands",
      unanswered.sent.length === 0 && unanswered.shown === true,
      JSON.stringify(unanswered),
    );
    await page.keyboard.press("Tab");
    const walked = await page.evaluate(() => window.__ASK_T__.look().focus);
    await page.locator("#ask-scrim").getByRole("button", { name: "Allow once", exact: true }).click();
    await page.waitForTimeout(90);
    const picked = await page.evaluate(() => window.__ASK_T__.sent.slice());
    ok(
      "Tab reaches its first choice, and the person's click on a choice answers it for that very prompt",
      walked === "Allow once" && picked.length === 1 && picked[0].promptId === 14 && picked[0].decision === "allow_once",
      JSON.stringify({ walked, picked }),
    );
    ok("the tool permission scenario raised no renderer errors", faults.length === 0, faults.join("\n"));
  });
}

async function question(browser, origin, ok) {
  await scenario(browser, origin, "agent question", ok, async (page, faults) => {
    const seen = await page.evaluate(async () => {
      const T = window.__ASK_T__;
      T.frame("s-zo", {
        type: "permission_prompt",
        prompt_id: 21,
        kind: "question",
        topic: "declined_images",
        title: "Retry without the images?",
        tool_name: "",
        reasoning: "거절된 요청에 이미지가 2장 있었습니다. 이미지 없이 다시 보낼까요?",
        audit_hint: null,
        choices: [
          { key: "o", label: "이미지 빼고 다시 시도", decision: "allow_once" },
          { key: "n", label: "그대로 두기", decision: "deny" },
        ],
      });
      await T.settle();
      return { ...T.look(), shortSession: shortSession("s-zo") };
    });
    ok(
      "zo's declined-images question reads 「이미지 없이 다시 시도할까요?」 with no tool chip and no risk line",
      seen.shown && seen.kind === "question" && seen.title === ASK_TITLES.declined_images.ko && seen.mono === null
        && seen.why === "거절된 요청에 이미지가 2장 있었습니다. 이미지 없이 다시 보낼까요?"
        && !JSON.stringify(seen).includes("risk") && !JSON.stringify(seen).includes("이 도구"),
      JSON.stringify(seen),
    );
    ok(
      "the question keeps its own choices, opens on the first, and names who asks",
      seen.buttons.join() === "이미지 빼고 다시 시도,그대로 두기" && seen.focus === "이미지 빼고 다시 시도" && seen.agent.includes(seen.shortSession),
      JSON.stringify(seen),
    );
    await page.locator("#ask-scrim").getByRole("button", { name: "그대로 두기", exact: true }).click();
    await page.waitForTimeout(90);
    const declined = await page.evaluate(() => window.__ASK_T__.sent.slice());
    ok(
      "the question is answered by the permission road with the decision tag of the choice pressed",
      declined.length === 1 && declined[0].session === "s-zo" && declined[0].promptId === 21 && declined[0].decision === "deny",
      JSON.stringify(declined),
    );

    // An audit_hint on a question is not drawn: a question has no risk to name.
    const hinted = await page.evaluate(async () => {
      const T = window.__ASK_T__;
      T.reset();
      T.frame("s-zo", {
        type: "permission_prompt",
        prompt_id: 22,
        kind: "question",
        topic: "declined_images",
        title: "Retry without the images?",
        tool_name: "read_file",
        reasoning: "이미지를 빼고 다시 시도할까요?",
        audit_hint: "risk: high; explicitly unblock with [y] Retry",
      });
      await T.settle();
      return T.look();
    });
    ok(
      "a question never draws a tool chip or a risk line even if the frame carries them, and its topic still gives its title",
      hinted.kind === "question" && hinted.title === ASK_TITLES.declined_images.ko && hinted.mono === null
        && hinted.why === "이미지를 빼고 다시 시도할까요?",
      JSON.stringify(hinted),
    );
    await page.keyboard.press("Escape");
    await page.waitForTimeout(90);
    const refused = await page.evaluate(() => window.__ASK_T__.sent.slice());
    ok(
      "Escape refuses a question by the same road, for that question",
      refused.length === 1 && refused[0].promptId === 22 && refused[0].decision === "deny",
      JSON.stringify(refused),
    );

    // A topic the window has no words for falls back to the frame's own title;
    // a question with neither says only that it is one.
    const unknown = await page.evaluate(async () => {
      const T = window.__ASK_T__;
      T.reset();
      T.frame("s-zo", { type: "permission_prompt", prompt_id: 23, kind: "question", topic: "made_up_topic", title: "Do the thing?", reasoning: "질문" });
      await T.settle();
      return T.look();
    });
    await page.keyboard.press("Escape");
    await page.waitForTimeout(260);
    const nameless = await page.evaluate(async () => {
      const T = window.__ASK_T__;
      T.frame("s-zo", { type: "permission_prompt", prompt_id: 24, kind: "question", reasoning: "말없는 질문" });
      await T.settle();
      return T.look();
    });
    ok(
      "an unknown topic falls back to the frame's own title, and a question with neither has the generic one",
      unknown.title === "Do the thing?" && unknown.kind === "question" && nameless.title === ASK_TITLES.question.ko,
      JSON.stringify({ unknown, nameless }),
    );
    // The nameless question is still up: put it away before the next.
    await page.keyboard.press("Escape");
    await page.waitForTimeout(260);
    // Enter gives the choice that applies ONCE, wherever the frame lists it —
    // never the one that stays ("from now on"), which is picked by a Tab or a click.
    const once = await page.evaluate(async () => {
      const T = window.__ASK_T__;
      T.reset();
      T.frame("s-zo", {
        type: "permission_prompt", prompt_id: 25, kind: "question", topic: "declined_images", reasoning: "질문", audit_hint: null,
        choices: [
          { key: "a", label: "이후로 계속", decision: "allow_always" },
          { key: "y", label: "이번만", decision: "allow_once" },
          { key: "n", label: "그대로 두기", decision: "deny" },
        ],
      });
      await T.settle(300);
      return T.look();
    });
    await page.keyboard.press("Enter");
    await page.waitForTimeout(150);
    const onceSent = await page.evaluate(() => window.__ASK_T__.sent.slice());
    ok(
      "Enter on a question gives the choice that applies once, wherever the frame lists it — never the one that stays",
      once.buttons.join() === "이후로 계속,이번만,그대로 두기" && once.focus === "이번만"
        && onceSent.length === 1 && onceSent[0].promptId === 25 && onceSent[0].decision === "allow_once",
      JSON.stringify({ once, onceSent }),
    );
    // With no once-only choice Enter gets the plain refusal, and with nothing safe it gets nothing.
    const stays = await page.evaluate(async () => {
      const T = window.__ASK_T__;
      T.reset();
      T.frame("s-zo", {
        type: "permission_prompt", prompt_id: 26, kind: "question", topic: "declined_images", reasoning: "질문", audit_hint: null,
        choices: [
          { key: "a", label: "이후로 계속", decision: "allow_always" },
          { key: "n", label: "그대로 두기", decision: "deny" },
        ],
      });
      await T.settle(300);
      return T.look().focus;
    });
    await page.keyboard.press("Enter");
    await page.waitForTimeout(150);
    const staysSent = await page.evaluate(() => window.__ASK_T__.sent.slice());
    const nothing = await page.evaluate(async () => {
      const T = window.__ASK_T__;
      T.reset();
      T.frame("s-zo", {
        type: "permission_prompt", prompt_id: 27, kind: "question", topic: "declined_images", reasoning: "질문", audit_hint: null,
        choices: [{ key: "a", label: "이후로 계속", decision: "allow_always" }],
      });
      await T.settle(300);
      return T.look().focus;
    });
    await page.keyboard.press("Enter");
    await page.waitForTimeout(150);
    const nothingSent = await page.evaluate(() => window.__ASK_T__.sent.slice());
    ok(
      "a question with no once-only choice hands Enter its refusal, and one with nothing safe hands it nothing",
      stays === "그대로 두기" && staysSent.length === 1 && staysSent[0].decision === "deny"
        && nothing === "(dialog)" && nothingSent.length === 0,
      JSON.stringify({ stays, staysSent, nothing, nothingSent }),
    );
    ok("the agent question scenario raised no renderer errors", faults.length === 0, faults.join("\n"));
  });
}

async function computerConfirm(browser, origin, ok) {
  await scenario(browser, origin, "Computer Use confirm", ok, async (page, faults) => {
    const seen = await page.evaluate(async () => {
      const T = window.__ASK_T__;
      T.fire("computer:confirm", { id: "confirm-1", kind: "payment", label: "Place order", verb: "mouse-click", timeoutMs: 120000 });
      await T.settle();
      const look = T.look();
      return { ...look, oldPillIsNode: document.getElementById("computer-confirm") !== null };
    });
    ok(
      "the Computer Use confirm is a popup of its own kind: its title, the control it will press, and its clock",
      seen.shown && seen.kind === "computer-confirm" && seen.title === ASK_TITLES.payment.ko
        && seen.why.includes("Place order") && seen.clock.includes("120") && seen.agent === "컴퓨터 사용",
      JSON.stringify(seen),
    );
    ok(
      "it stands in the middle of the window, not along the top edge",
      Math.abs(seen.rect.cx - seen.rect.vw / 2) <= 2 && Math.abs(seen.rect.cy - seen.rect.vh / 2) <= seen.rect.vh * 0.1
        && seen.rect.top > seen.rect.vh * 0.2,
      JSON.stringify(seen.rect),
    );
    ok(
      "the old pill at the top of the window is gone — the question lives in the one popup",
      seen.oldPillIsNode === false,
      JSON.stringify({ oldPill: seen.oldPillIsNode }),
    );
    ok(
      "it keeps its default of refusing: the refusal is first, has the focus, and the clock counts toward it",
      seen.buttons.join() === "거부,허용" && seen.focus === "거부" && seen.clock.includes("거부"),
      JSON.stringify(seen),
    );

    // The clock counts down on its own.
    const ticking = await page.evaluate(async () => {
      const T = window.__ASK_T__;
      T.fire("computer:confirm-closed", { id: "confirm-1", decision: "timedout" });
      await T.settle(260);
      T.fire("computer:confirm", { id: "confirm-2", kind: "delete", label: "Delete account", verb: "click", timeoutMs: 6000 });
      await T.settle();
      const first = T.look().clock;
      await T.settle(1300);
      return { first, later: T.look().clock, title: T.look().title };
    });
    const seconds = (words) => Number.parseInt((words ?? "").replace(/\D+/g, ""), 10);
    ok(
      "the clock is repainted every second, and a delete confirm has its own title",
      seconds(ticking.later) < seconds(ticking.first) && ticking.title === ASK_TITLES.delete.ko,
      JSON.stringify(ticking),
    );

    // Enter, Escape and a click each answer by id.
    await page.keyboard.press("Enter");
    await page.waitForTimeout(90);
    await page.evaluate(() => window.__ASK_T__.fire("computer:confirm", { id: "confirm-3", kind: "transfer", label: "Send", timeoutMs: 120000 }));
    await page.waitForTimeout(260);
    await page.keyboard.press("Escape");
    await page.waitForTimeout(90);
    await page.evaluate(() => window.__ASK_T__.fire("computer:confirm", { id: "confirm-4", kind: "payment", label: "Pay", timeoutMs: 120000 }));
    await page.waitForTimeout(260);
    await page.locator("#ask-scrim").getByRole("button", { name: "허용", exact: true }).click();
    await page.waitForTimeout(90);
    const answered = await page.evaluate(() => window.__ASK_T__.answered.slice());
    ok(
      "Enter refuses, Escape refuses, and only pressing 허용 allows — each answers by the id it was asked under",
      JSON.stringify(answered) === JSON.stringify([
        { id: "confirm-2", allow: false },
        { id: "confirm-3", allow: false },
        { id: "confirm-4", allow: true },
      ]),
      JSON.stringify(answered),
    );
    ok("the Computer Use confirm scenario raised no renderer errors", faults.length === 0, faults.join("\n"));
  });
}

async function computerHandoff(browser, origin, ok) {
  await scenario(browser, origin, "Computer Use hand-over", ok, async (page, faults) => {
    const seen = await page.evaluate(async () => {
      const T = window.__ASK_T__;
      T.fire("computer:handoff", { id: "handoff-1", reason: "휴대폰의 2FA 코드를 입력해 주세요", timeoutMs: 600000 });
      await T.settle();
      return { ...T.look(), oldCard: document.getElementById("computer-handoff") !== null };
    });
    ok(
      "the person's turn is a popup of its own kind: its title, the reason, and its clock",
      seen.shown && seen.kind === "computer-handoff" && seen.title === ASK_TITLES.handoff.ko
        && seen.why.includes("2FA") && seen.clock.includes("600") && seen.agent === "컴퓨터 사용" && seen.oldCard === false,
      JSON.stringify(seen),
    );
    ok(
      "it stands in the corner and takes no keyboard: both answers are there, neither holds the focus",
      seen.rect.cx > seen.rect.vw / 2 && seen.rect.cy > seen.rect.vh / 2
        && seen.buttons.join() === "취소,다 했어요" && seen.focus === null,
      JSON.stringify(seen),
    );
    // Enter says nothing: 「다 했어요」 is the person saying they did a thing on
    // their desktop, and a stray Enter must not say it for them.
    await page.keyboard.press("Enter");
    await page.waitForTimeout(120);
    const enterOnly = await page.evaluate(() => ({ answered: window.__ASK_T__.answered.slice(), shown: window.__ASK_T__.look().shown }));
    // The card takes no keyboard of its own, so the hand reaches 「다 했어요」 by
    // the card's own buttons, and Enter there says done.
    const onDone = await page.evaluate(() => {
      const button = [...document.querySelectorAll("#ask-choices button")].find((one) => one.textContent.trim() === "다 했어요");
      button.focus();
      return window.__ASK_T__.look().focus;
    });
    await page.keyboard.press("Enter");
    await page.waitForTimeout(90);
    // The window's own reason for a covered press comes as a key and its
    // arguments and is said in the language of the window.
    const covered = await page.evaluate(async () => {
      const T = window.__ASK_T__;
      T.fire("computer:handoff", { id: "handoff-2", reason: "", reasonKey: "computer.cover.ask", reasonArgs: { app: "Safari" }, timeoutMs: 600000 });
      await T.settle(260);
      return T.look();
    });
    // Escape is the person's for what they are doing; 「취소」 hands the desk back.
    await page.keyboard.press("Escape");
    await page.waitForTimeout(90);
    const escaped = await page.evaluate(() => ({ answered: window.__ASK_T__.answered.slice(), shown: window.__ASK_T__.look().shown }));
    await page.evaluate(() => [...document.querySelectorAll("#ask-choices button")].find((one) => one.textContent.trim() === "취소").click());
    await page.waitForTimeout(90);
    const answered = await page.evaluate(() => window.__ASK_T__.answered.slice());
    ok(
      "Enter alone answers nothing; Enter on 「다 했어요」 says done; Escape answers nothing and 「취소」 hands the desk back unfinished",
      enterOnly.answered.length === 0 && enterOnly.shown === true && onDone === "다 했어요"
        && escaped.answered.length === 1 && escaped.shown === true
        && JSON.stringify(answered) === JSON.stringify([{ id: "handoff-1", allow: true }, { id: "handoff-2", allow: false }]),
      JSON.stringify({ enterOnly, onDone, escaped, answered }),
    );
    ok(
      "a covered press is said in the window's words, with the app that covers it",
      covered.why.includes("Safari") && covered.why.includes("다 했어요"),
      JSON.stringify(covered),
    );
    // A schedule an agent asks for comes down the same road, and its card is
    // an approval, not a thing done elsewhere: its own title, 「허락」 for the
    // yes — never the 「다 했어요」 a hand presses by habit — and the job in the
    // window's words.
    const asked = await page.evaluate(async () => {
      const T = window.__ASK_T__;
      T.fire("computer:handoff", {
        id: "handoff-3",
        reason: "",
        reasonKey: "auto.asked.card",
        reasonArgs: {
          flow: "Wallet QA",
          name: "Morning wallet",
          policy: "dry",
          schedule: { cadence: "daily", time: "09:30", day_of_week: 1, custom: "" },
          cron: "30 9 * * *",
          next: [29_906_490],
          workspace: "/Users/dev/app",
          pane: "term:7",
          hidden: 0,
        },
        timeoutMs: 180000,
      });
      await T.settle(260);
      // This card's words hold what an asker named: its reason is a paragraph.
      return { ...T.look(), space: getComputedStyle(document.getElementById("ask-why")).whiteSpace };
    });
    await page.keyboard.press("Enter");
    await page.waitForTimeout(90);
    const unallowed = await page.evaluate(() => window.__ASK_T__.answered.length);
    await page.evaluate(() => [...document.querySelectorAll("#ask-choices button")].find((one) => one.textContent.trim() === "허락").click());
    await page.waitForTimeout(90);
    const allowed = await page.evaluate(() => window.__ASK_T__.answered.slice(-1)[0]);
    ok(
      "a schedule an agent asks for is an approval card: its own title, 「허락」 for the yes and the job in the window's words; Enter allows nothing and the click does",
      asked.title === "예약을 허락할까요?" && asked.buttons.join() === "취소,허락"
        && ["Wallet QA", "Morning wallet", "30 9 * * *", "「/Users/dev/app」", "term:7"].every((shown) => asked.why.includes(shown))
        && asked.space !== "pre-line"
        && unallowed === 2 && allowed?.id === "handoff-3" && allowed?.allow === true,
      JSON.stringify({ asked, unallowed, allowed }),
    );
    ok("the hand-over scenario raised no renderer errors", faults.length === 0, faults.join("\n"));
  });
}

/* The person's turn asks for something done ELSEWHERE — a Settings row, a
 * window on the desktop — so the plain card must not stand over it (t-79119,
 * the card that sent the person to Settings and covered the whole window).
 * Every other kind is a question the person must stop and answer, and keeps
 * covering. Read the way a hand meets it: what is under a point, and what a
 * real press at that point opens. */
async function computerHandoffDocked(browser, origin, ok) {
  await scenario(browser, origin, "docked hand-over", ok, async (page, faults) => {
    const hands = () => {
      const T = window.__ASK_T__;
      const scrim = document.getElementById("ask-scrim");
      const centerOf = (id) => {
        const box = document.getElementById(id).getBoundingClientRect();
        return { x: box.left + box.width / 2, y: box.top + box.height / 2 };
      };
      const under = (at) => document.elementFromPoint(at.x, at.y);
      const covered = (id) => scrim.contains(under(centerOf(id)));
      const card = document.querySelector("#ask-scrim .permission").getBoundingClientRect();
      const usage = document.getElementById("sb-usage-roster");
      const usageBox = usage.getBoundingClientRect();
      return {
        settingsCovered: covered("foot-settings"),
        // The status bar's right end (usage gauges, model) is read all the time; a tile with no
        // size would pass "not covered" for nothing, so the size is part of the fact.
        usage: {
          sized: usageBox.width > 0 && usageBox.height > 0,
          overlapped: card.left < usageBox.right && card.right > usageBox.left && card.top < usageBox.bottom && card.bottom > usageBox.top,
        },
        aboveStatusBar: card.bottom <= document.querySelector(".statusbar").getBoundingClientRect().top,
        middleCovered: scrim.contains(document.elementFromPoint(innerWidth / 2, innerHeight / 2)),
        modal: document.querySelector("#ask-scrim .permission").getAttribute("aria-modal"),
        docked: scrim.hasAttribute("data-docked"),
        keyboardInCard: scrim.contains(document.activeElement),
        corner: { right: Math.round(innerWidth - card.right), bottom: Math.round(innerHeight - card.bottom) },
        look: T.look(),
      };
    };
    const raised = await page.evaluate(async (read) => {
      window.__ASK_T__.fire("computer:handoff", { id: "dock-1", reason: "설정의 브라우저에서 프로필 줄을 눌러 주세요", timeoutMs: 600000 });
      await window.__ASK_T__.settle(260);
      return new Function(`return (${read})()`)();
    }, hands.toString());
    ok(
      "the person's turn stands in the corner as a card with its clock and both answers, over nothing",
      raised.look.shown && raised.docked && raised.modal === "false" && raised.look.clock.includes("600")
        && raised.look.buttons.join() === "취소,다 했어요" && raised.corner.right <= 24,
      JSON.stringify(raised),
    );
    ok(
      "the card rests above the status bar: not one pixel of the usage gauges at its right end is under it",
      raised.usage.sized && raised.usage.overlapped === false && raised.aboveStatusBar === true,
      JSON.stringify({ usage: raised.usage, aboveStatusBar: raised.aboveStatusBar, corner: raised.corner }),
    );
    ok(
      "no part of the window is under the card's backdrop: not the middle, not the Settings button, and the keyboard stays where the person's hand was",
      raised.middleCovered === false && raised.settingsCovered === false && raised.keyboardInCard === false,
      JSON.stringify(raised),
    );

    // What the card asked for can be done while it stands: a real press opens
    // Settings and a real press inside it picks the browser page.
    const settings = await page.evaluate(() => {
      const box = document.getElementById("foot-settings").getBoundingClientRect();
      return { x: box.left + box.width / 2, y: box.top + box.height / 2 };
    });
    await page.mouse.click(settings.x, settings.y);
    await page.locator("#settings-view").waitFor({ state: "visible", timeout: 4000 });
    const rail = await page.evaluate(() => {
      const item = document.querySelector('.settings-rail-item[data-pane="browser"]');
      if (!item) return null;
      item.scrollIntoView({ block: "center" });
      const box = item.getBoundingClientRect();
      return { x: box.left + box.width / 2, y: box.top + box.height / 2 };
    });
    if (rail) await page.mouse.click(rail.x, rail.y);
    // The press is over when the rail item says it is the current page — an event, not a pause.
    await page.waitForFunction(() => document.querySelector('.settings-rail-item[data-pane="browser"]')?.getAttribute("aria-current") === "page", null, { timeout: 4000 });
    const inside = await page.evaluate(() => ({
      settingsOpen: !document.getElementById("settings-view").hidden,
      browserPage: document.querySelector('.settings-pane[data-pane="browser"]')?.hidden === false,
      railCurrent: document.querySelector('.settings-rail-item[data-pane="browser"]')?.getAttribute("aria-current") ?? null,
      card: window.__ASK_T__.look(),
    }));
    ok(
      "Settings opens and an item inside it can be pressed while the card stands, and the card is still there with its clock",
      inside.settingsOpen && inside.browserPage && inside.railCurrent === "page" && inside.card.shown && inside.card.clock !== null,
      JSON.stringify(inside),
    );

    // Escape belongs to what the person is doing; only the card's buttons answer.
    await page.keyboard.press("Escape");
    // Nothing is the event being waited for: two painted frames after the key are the window's chance to answer.
    await frames(page, 2);
    const afterEscape = await page.evaluate(() => ({ answered: window.__ASK_T__.answered.slice(), shown: window.__ASK_T__.look().shown }));
    ok(
      "Escape answers nothing for a docked card — the card stays until a button answers it",
      afterEscape.answered.length === 0 && afterEscape.shown === true,
      JSON.stringify(afterEscape),
    );
    const done = await page.evaluate(() => {
      const button = [...document.querySelectorAll("#ask-choices button")].find((one) => one.textContent.trim() === "다 했어요");
      const box = button.getBoundingClientRect();
      return { x: box.left + box.width / 2, y: box.top + box.height / 2 };
    });
    await page.mouse.click(done.x, done.y);
    await page.waitForFunction(() => window.__ASK_T__.look().shown === false, null, { timeout: 4000 });
    const finished = await page.evaluate(() => ({ answered: window.__ASK_T__.answered.slice(), shown: window.__ASK_T__.look().shown }));
    ok(
      "pressing 「다 했어요」 on the card answers the hand-over and the card leaves",
      JSON.stringify(finished.answered) === JSON.stringify([{ id: "dock-1", allow: true }]) && finished.shown === false,
      JSON.stringify(finished),
    );

    // The kinds a person must stop for keep covering the window, and the line
    // between the two is crossed in both directions without a stale backdrop.
    const kinds = await page.evaluate(async (read) => {
      const T = window.__ASK_T__;
      const probe = new Function(`return (${read})()`);
      const seen = {};
      const stand = async (name, raise, close) => {
        T.reset();
        raise();
        await T.settle(260);
        seen[name] = probe();
        close();
        await T.settle(260);
      };
      await stand("tool",
        () => T.frame("s-d", { type: "permission_prompt", prompt_id: 71, tool_name: "bash", reasoning: "", audit_hint: null }),
        () => T.ended("s-d"));
      await stand("confirm",
        () => T.fire("computer:confirm", { id: "dock-c", kind: "payment", label: "Pay", timeoutMs: 120000 }),
        () => T.fire("computer:confirm-closed", { id: "dock-c", decision: "refused" }));
      await stand("share",
        () => T.fire("computer:share", { id: "dock-s", app: "Safari", timeoutMs: 120000 }),
        () => T.fire("computer:share-closed", { id: "dock-s", decision: "refused" }));
      await stand("code",
        () => T.fire("computer:handoff", { id: "dock-k", reason: "카카오톡 인증번호", timeoutMs: 180000, codeAsk: { min: 4, max: 10, typedMax: 20 } }),
        () => T.fire("computer:handoff-closed", { id: "dock-k", decision: "refused" }));
      // A permission arriving while a docked card stands takes the window at once — its agent is stopped for as
      // long as the card waits, up to ten minutes — and the card docks again when the permission is answered.
      T.reset();
      T.fire("computer:handoff", { id: "dock-m", reason: "x", timeoutMs: 600000 });
      await T.settle(260);
      seen.dockedAlone = probe();
      T.frame("s-e", { type: "permission_prompt", prompt_id: 72, tool_name: "bash", reasoning: "", audit_hint: null });
      await T.settle(260);
      seen.dockedFirst = probe();
      document.querySelector("#ask-choices button").click();
      await T.settle(260);
      seen.dockedSecond = probe();
      [...document.querySelectorAll("#ask-choices button")].find((one) => one.textContent.trim() === "다 했어요")?.click();
      await T.settle(260);
      // The card's own answer on its way is not cut off: a permission arriving then waits for the answer to land.
      T.reset();
      let release = null;
      const wire = window.__ANSWER__.computer_confirm_answer;
      window.__ANSWER__.computer_confirm_answer = (args) => {
        T.answered.push(JSON.parse(JSON.stringify(args)));
        return new Promise((done) => { release = () => done(true); });
      };
      T.fire("computer:handoff", { id: "dock-p", reason: "x", timeoutMs: 600000 });
      await T.settle(260);
      [...document.querySelectorAll("#ask-choices button")].find((one) => one.textContent.trim() === "다 했어요")?.click();
      await T.settle();
      T.frame("s-g", { type: "permission_prompt", prompt_id: 74, tool_name: "bash", reasoning: "", audit_hint: null });
      await T.settle(260);
      seen.sending = probe();
      release?.();
      await T.settle(260);
      seen.afterSending = probe();
      window.__ANSWER__.computer_confirm_answer = wire;
      T.ended("s-g");
      await T.settle(260);
      // And the other way: a permission in front, the card behind it docks when it comes up.
      T.reset();
      T.frame("s-f", { type: "permission_prompt", prompt_id: 73, tool_name: "bash", reasoning: "", audit_hint: null });
      T.fire("computer:handoff", { id: "dock-n", reason: "x", timeoutMs: 600000 });
      await T.settle(260);
      seen.modalFirst = probe();
      document.querySelector("#ask-choices button").click();
      await T.settle(260);
      seen.modalThenDocked = probe();
      // The card this scene left standing is answered, so it does not count among the asks of the next one.
      [...document.querySelectorAll("#ask-choices button")].find((one) => one.textContent.trim() === "다 했어요")?.click();
      await T.settle(260);
      // Modals keep their order among themselves, and the card never holds one back — however many came first.
      // Card, then pane A's permission (in front), then pane B's: B comes up when A is answered, not after the card.
      T.reset();
      T.fire("computer:handoff", { id: "dock-q", reason: "x", timeoutMs: 600000 });
      await T.settle(260);
      T.frame("s-qa", { type: "permission_prompt", prompt_id: 91, tool_name: "bash", reasoning: "", audit_hint: null });
      T.frame("s-qb", { type: "permission_prompt", prompt_id: 92, tool_name: "edit_file", reasoning: "", audit_hint: null });
      await T.settle(260);
      seen.queuedFirst = probe();
      document.querySelector("#ask-choices button").click();
      await T.settle(260);
      seen.queuedSecond = probe();
      document.querySelector("#ask-choices button").click();
      await T.settle(260);
      seen.queuedCard = probe();
      [...document.querySelectorAll("#ask-choices button")].find((one) => one.textContent.trim() === "다 했어요")?.click();
      await T.settle(260);
      // The card's answer fails on the wire while a permission waits behind it: the permission takes the window
      // when the failure lands, without waiting for another ask to arrive, and the card returns with its failure.
      T.reset();
      let fail = null;
      const sendWire = window.__ANSWER__.computer_confirm_answer;
      window.__ANSWER__.computer_confirm_answer = () => new Promise((_, refuse) => { fail = () => refuse(new Error("offline")); });
      T.fire("computer:handoff", { id: "dock-f", reason: "x", timeoutMs: 600000 });
      await T.settle(260);
      [...document.querySelectorAll("#ask-choices button")].find((one) => one.textContent.trim() === "다 했어요")?.click();
      await T.settle();
      T.frame("s-fa", { type: "permission_prompt", prompt_id: 93, tool_name: "bash", reasoning: "", audit_hint: null });
      await T.settle(260);
      seen.failWaiting = probe();
      fail?.();
      await T.settle(260);
      seen.failModal = probe();
      document.querySelector("#ask-choices button").click();
      await T.settle(260);
      seen.failCard = probe();
      window.__ANSWER__.computer_confirm_answer = sendWire;
      [...document.querySelectorAll("#ask-choices button")].find((one) => one.textContent.trim() === "취소")?.click();
      await T.settle(260);
      return seen;
    }, hands.toString());
    ok(
      "a permission, the last-step confirm, a window share and the code card each stand over the whole window as modals",
      ["tool", "confirm", "share", "code"].every((name) => {
        const one = kinds[name];
        return one.look.shown && one.docked === false && one.modal === "true" && one.settingsCovered === true && one.middleCovered === true;
      }),
      JSON.stringify(kinds),
    );
    ok(
      "the line between the two is crossed both ways: a card behind a modal docks when its turn comes, and a modal arriving at a docked card is put in front of it at once",
      kinds.dockedAlone.look.kind === "computer-handoff" && kinds.dockedAlone.settingsCovered === false
        && kinds.dockedFirst.look.kind === "tool" && kinds.dockedFirst.settingsCovered === true
        && kinds.dockedFirst.docked === false && kinds.dockedFirst.look.more === "1개 더 대기 중"
        && kinds.dockedSecond.look.kind === "computer-handoff" && kinds.dockedSecond.docked === true
        && kinds.dockedSecond.settingsCovered === false && kinds.dockedSecond.look.more === null
        && kinds.modalFirst.look.kind === "tool" && kinds.modalFirst.settingsCovered === true
        && kinds.modalThenDocked.look.kind === "computer-handoff" && kinds.modalThenDocked.docked === true
        && kinds.modalThenDocked.settingsCovered === false && kinds.modalThenDocked.modal === "false",
      JSON.stringify({ alone: kinds.dockedAlone, first: kinds.dockedFirst, second: kinds.dockedSecond, modalFirst: kinds.modalFirst, then: kinds.modalThenDocked }),
    );
    ok(
      "a modal that arrives while the card's own answer is on its way waits for that answer, then takes the window",
      kinds.sending.look.kind === "computer-handoff" && kinds.sending.docked === true && kinds.sending.look.more === "1개 더 대기 중"
        && kinds.afterSending.look.kind === "tool" && kinds.afterSending.docked === false && kinds.afterSending.settingsCovered === true,
      JSON.stringify({ sending: kinds.sending, after: kinds.afterSending }),
    );
    ok(
      "a second permission waits behind the first only: the card never holds a permission back, however many came before it",
      kinds.queuedFirst.look.mono === "bash" && kinds.queuedFirst.docked === false && kinds.queuedFirst.look.more === "2개 더 대기 중"
        && kinds.queuedSecond.look.kind === "tool" && kinds.queuedSecond.look.mono === "edit_file"
        && kinds.queuedSecond.docked === false && kinds.queuedSecond.settingsCovered === true && kinds.queuedSecond.look.more === "1개 더 대기 중"
        && kinds.queuedCard.look.kind === "computer-handoff" && kinds.queuedCard.docked === true && kinds.queuedCard.look.more === null,
      JSON.stringify({ first: kinds.queuedFirst, second: kinds.queuedSecond, card: kinds.queuedCard }),
    );
    ok(
      "a permission that waited for the card's answer takes the window when that answer fails, and the card comes back with its failure",
      kinds.failWaiting.look.kind === "computer-handoff" && kinds.failWaiting.look.more === "1개 더 대기 중"
        && kinds.failModal.look.kind === "tool" && kinds.failModal.docked === false && kinds.failModal.settingsCovered === true
        && kinds.failCard.look.kind === "computer-handoff" && kinds.failCard.docked === true
        && String(kinds.failCard.look.why).includes("닿지 못했습니다"),
      JSON.stringify({ waiting: kinds.failWaiting, modal: kinds.failModal, card: kinds.failCard }),
    );
    ok("the docked hand-over scenario raised no renderer errors", faults.length === 0, faults.join("\n"));
  });
}

/* The docked card is no modal and takes no focus, so the keyboard and the
 * assistive technology must reach it by their own roads (t-79119 r2): a polite
 * announcement when it comes up, one key that puts the hand on it even from a
 * terminal, Tab to its answers, Escape to give the hand back — and the window's
 * own shortcuts (Ctrl+Tab, ⌘K on the board) keep working beside it, while a
 * real modal still blocks them. Keys are real key presses, never `focus()`. */
async function computerHandoffDockedKeys(browser, origin, ok) {
  await scenario(browser, origin, "docked hand-over keys", ok, async (page, faults) => {
    const primary = await page.evaluate(() => (window.__TEST_PRIMARY_EVENT__.metaKey ? "Meta" : "Control"));
    const hand = () => page.evaluate(() => {
      const frame = document.querySelector("#ask-scrim .permission");
      const at = document.activeElement;
      return {
        sink: at === keySink,
        frame: at === frame,
        button: at?.tagName === "BUTTON" && frame.contains(at) ? at.textContent.trim() : null,
      };
    });
    const standCard = (id) => page.evaluate(async (cardId) => {
      window.__ASK_T__.fire("computer:handoff", { id: cardId, reason: "설정의 브라우저에서 프로필 줄을 눌러 주세요", timeoutMs: 600000 });
      await window.__ASK_T__.settle(260);
    }, id);
    await page.evaluate(async () => {
      openTab({ id: "dock-a", kind: "board" });
      openTab({ id: "dock-b", kind: "board" });
      keySink.focus();
      await window.__ASK_T__.settle();
    });

    // Nothing docked stands: the key finds nothing and the hand stays where it was.
    await page.keyboard.press(`${primary}+Shift+H`);
    const nothing = await hand();
    ok("the key to the docked card does nothing while no card stands", nothing.sink === true, JSON.stringify(nothing));

    await standCard("key-1");
    const live = await page.evaluate(() => {
      const node = document.getElementById("ask-live");
      return { text: node?.textContent ?? "", role: node?.getAttribute("role") ?? null, polite: node?.getAttribute("aria-live") ?? null };
    });
    ok(
      "a card coming up is announced once, politely: its title, its reason and its clock",
      live.role === "status" && live.polite === "polite" && live.text.includes(ASK_TITLES.handoff.ko)
        && live.text.includes("프로필 줄") && live.text.includes("600"),
      JSON.stringify(live),
    );

    // The hand is in the terminal's key floor; the key reaches the card, Tab reaches each answer, Enter on one answers.
    const before = await hand();
    await page.keyboard.press(`${primary}+Shift+H`);
    const onCard = await hand();
    await page.keyboard.press("Tab");
    const first = await hand();
    await page.keyboard.press("Tab");
    const second = await hand();
    ok(
      "from the terminal's key floor, one key puts the hand on the card and Tab walks its two answers",
      before.sink === true && onCard.frame === true && first.button === "취소" && second.button === "다 했어요",
      JSON.stringify({ before, onCard, first, second }),
    );

    // Ctrl+Tab and the board's ⌘K work beside the card; the card is not a modal.
    await page.keyboard.press("Escape");
    await page.keyboard.down("Control");
    await page.keyboard.press("Tab");
    const switcher = await page.evaluate(() => !el("tab-switcher").hidden);
    await page.keyboard.up("Control");
    await page.waitForFunction(() => el("tab-switcher").hidden, null, { timeout: 4000 });
    await page.evaluate(() => { setWorkspaceBoardOpen(true); keySink.focus(); });
    await page.keyboard.press(`${primary}+k`);
    const boardKey = await page.evaluate(() => document.activeElement?.id);
    await page.evaluate(() => setWorkspaceBoardOpen(false));
    ok(
      "with the card standing, Ctrl+Tab opens the tab switcher and ⌘K reaches the board's search",
      switcher === true && boardKey === "workspace-board-query",
      JSON.stringify({ switcher, boardKey }),
    );

    // Escape on the card answers nothing and gives the hand back to the terminal.
    await page.evaluate(() => keySink.focus());
    await page.keyboard.press(`${primary}+Shift+H`);
    const again = await hand();
    await page.keyboard.press("Escape");
    const back = await hand();
    const kept = await page.evaluate(() => ({ answered: window.__ASK_T__.answered.slice(), shown: window.__ASK_T__.look().shown }));
    ok(
      "Escape on the card gives the hand back to where it was and answers nothing",
      again.frame === true && back.sink === true && kept.answered.length === 0 && kept.shown === true,
      JSON.stringify({ again, back, kept }),
    );

    // Enter on the answer the hand walked to says done, and the marks of the docked card go with the card.
    await page.keyboard.press(`${primary}+Shift+H`);
    await page.keyboard.press("Tab");
    await page.keyboard.press("Tab");
    await page.keyboard.press("Enter");
    await page.waitForFunction(() => window.__ASK_T__.answered.length === 1, null, { timeout: 4000 });
    await page.waitForFunction(() => document.getElementById("ask-scrim").hidden, null, { timeout: 4000 });
    const gone = await page.evaluate(() => ({
      answered: window.__ASK_T__.answered.slice(),
      docked: document.getElementById("ask-scrim").hasAttribute("data-docked"),
      owner: document.querySelector("#ask-scrim .permission").hasAttribute("data-keyboard-owner"),
      live: document.getElementById("ask-live")?.textContent ?? null,
    }));
    ok(
      "the answer pressed by keys is sent, and the card leaves with its docked marks and its announcement",
      JSON.stringify(gone.answered) === JSON.stringify([{ id: "key-1", allow: true }])
        && gone.docked === false && gone.owner === false && gone.live === "",
      JSON.stringify(gone),
    );

    // A modal still blocks both shortcuts — the gate was narrowed to the docked card, not removed.
    await page.evaluate(() => {
      window.__ASK_T__.frame("s-k", { type: "permission_prompt", prompt_id: 91, tool_name: "bash", reasoning: "", audit_hint: null });
      setWorkspaceBoardOpen(true);
    });
    await page.waitForFunction(() => window.__ASK_T__.look().kind === "tool", null, { timeout: 4000 });
    await page.keyboard.down("Control");
    await page.keyboard.press("Tab");
    const blockedSwitcher = await page.evaluate(() => !el("tab-switcher").hidden);
    await page.keyboard.up("Control");
    await page.evaluate(() => document.getElementById("key-sink").focus());
    await page.keyboard.press(`${primary}+k`);
    const blockedBoard = await page.evaluate(() => document.activeElement?.id);
    ok(
      "a permission's modal still blocks Ctrl+Tab and the board's ⌘K",
      blockedSwitcher === false && blockedBoard !== "workspace-board-query",
      JSON.stringify({ blockedSwitcher, blockedBoard }),
    );
    await page.evaluate(() => { window.__ASK_T__.ended("s-k"); setWorkspaceBoardOpen(false); });

    // The key is on the shortcut list in Settings, where a person finds and can move it.
    const listed = await page.evaluate(async () => {
      setSettingsOpen(true);
      showSettingsPane("shortcuts");
      await window.__ASK_T__.settle();
      const row = [...document.querySelectorAll("#settings-keys .keys-row")]
        .find((one) => one.querySelector(".keys-title")?.textContent === t("ask.focusDocked", "모서리 카드로 이동"));
      return { present: row !== undefined, label: shortcutLabel("ask.focusDocked") };
    });
    ok("the key to the docked card is listed with the other shortcuts", listed.present && !listed.label.includes("지정 안 됨"), JSON.stringify(listed));
    ok("the docked hand-over keys scenario raised no renderer errors", faults.length === 0, faults.join("\n"));
  });
}

async function confirm(browser, origin, ok) {
  await scenario(browser, origin, "window confirm", ok, async (page, faults) => {
    const seen = await page.evaluate(async () => {
      const T = window.__ASK_T__;
      window.__RESULT__ = "pending";
      void askConfirm({ title: "프로젝트를 옮길까요?", body: "에이전트 2개가 아직 일하고 있습니다.", confirm: "옮기기", deny: "취소", cancel: false })
        .then((answer) => { window.__RESULT__ = answer; });
      await T.settle();
      return T.look();
    });
    ok(
      "the window's own confirm is the same popup, in the middle, with the words its caller gave",
      seen.shown && seen.kind === "confirm" && seen.title === "프로젝트를 옮길까요?" && seen.mono === "에이전트 2개가 아직 일하고 있습니다."
        && seen.buttons.join() === "옮기기,취소" && seen.focus === "옮기기"
        && Math.abs(seen.rect.cx - seen.rect.vw / 2) <= 2 && Math.abs(seen.rect.cy - seen.rect.vh / 2) <= seen.rect.vh * 0.1,
      JSON.stringify(seen),
    );
    await page.keyboard.press("Escape");
    await page.waitForTimeout(260);
    const escaped = await page.evaluate(() => window.__RESULT__);
    ok("Escape closes a confirm as a no-answer, exactly as before", escaped === null, JSON.stringify(escaped));
    // And Enter is the confirm's own yes, as it always was: the person asked for this question.
    const entered = await page.evaluate(async () => {
      window.__RESULT__ = "pending";
      void askConfirm({ title: "저장할까요?", body: "설정", confirm: "저장", deny: "취소" }).then((answer) => { window.__RESULT__ = answer; });
      await window.__ASK_T__.settle();
      return window.__ASK_T__.look().focus;
    });
    await page.keyboard.press("Enter");
    await page.waitForTimeout(260);
    const yes = await page.evaluate(() => window.__RESULT__);
    ok("Enter on a confirm the person asked for is its yes", entered === "저장" && yes === true, JSON.stringify({ entered, yes }));

    // Behind a permission that is already on screen, the confirm waits its turn.
    const waited = await page.evaluate(async () => {
      const T = window.__ASK_T__;
      window.__RESULT__ = "pending";
      T.frame("s-a", { type: "permission_prompt", prompt_id: 31, tool_name: "bash", reasoning: "", audit_hint: null });
      await T.settle();
      void askConfirm({ title: "이 워크스페이스의 준비 스크립트를 실행할까요?", body: "npm ci", confirm: "실행", deny: "건너뛰기" })
        .then((answer) => { window.__RESULT__ = answer; });
      await T.settle();
      return { first: T.look(), pending: window.__RESULT__ };
    });
    ok(
      "a confirm asked while a permission stands waits behind it, and the count says so",
      waited.first.kind === "tool" && waited.first.more === "1개 더 대기 중" && waited.pending === "pending",
      JSON.stringify(waited),
    );
    await page.keyboard.press("Enter");
    await page.waitForTimeout(150);
    const next = await page.evaluate(() => ({ look: window.__ASK_T__.look(), sent: window.__ASK_T__.sent.slice() }));
    ok(
      "answering the permission brings up the confirm in the same popup, and the answer to the permission went first",
      next.look.kind === "confirm" && next.look.title === "이 워크스페이스의 준비 스크립트를 실행할까요?" && next.look.more === null
        && next.sent.length === 1 && next.sent[0].promptId === 31,
      JSON.stringify(next),
    );
    await page.locator("#ask-scrim").getByRole("button", { name: "실행", exact: true }).click();
    await page.waitForTimeout(260);
    const done = await page.evaluate(() => ({ result: window.__RESULT__, look: window.__ASK_T__.look() }));
    ok(
      "the confirm's caller gets its answer, and the popup goes down when nothing is left",
      done.result === true && done.look.shown === false,
      JSON.stringify(done),
    );
    ok("the confirm scenario raised no renderer errors", faults.length === 0, faults.join("\n"));
  });
}

/* ------------------------------------------------------------ one at a time */

async function queue(browser, origin, ok) {
  await scenario(browser, origin, "ask queue", ok, async (page, faults) => {
    const seen = await page.evaluate(async () => {
      const T = window.__ASK_T__;
      const trail = [];
      const note = () => { const one = T.look(); trail.push({ kind: one.kind, title: one.title, more: one.more }); return one; };
      // Four kinds at once, in the order they arrive.
      T.frame("s-a", { type: "permission_prompt", prompt_id: 41, tool_name: "bash", reasoning: "", audit_hint: null });
      T.frame("s-b", { type: "permission_prompt", prompt_id: 42, kind: "question", topic: "declined_images", tool_name: "", reasoning: "질문", audit_hint: null });
      T.fire("computer:confirm", { id: "confirm-9", kind: "payment", label: "Pay", timeoutMs: 120000 });
      T.fire("computer:handoff", { id: "handoff-9", reason: "코드를 입력해 주세요", timeoutMs: 600000 });
      await T.settle();
      const first = note();
      const visibleDialogs = [...document.querySelectorAll('[role="dialog"], [role="alertdialog"]')]
        .filter((node) => node.getClientRects().length > 0 && !node.closest("[hidden]")).length;
      const stackedAtOnce = visibleDialogs;
      // A backend that closes a waiting ask takes it out of the line without touching the one on screen.
      T.fire("computer:handoff-closed", { id: "handoff-9", decision: "timedout" });
      await T.settle();
      const afterClose = note();
      // Answer the first: the next kind takes its place, in arrival order.
      document.querySelector("#ask-choices button").click();
      await T.settle(150);
      const second = note();
      document.querySelector("#ask-choices button").click();
      await T.settle(150);
      const third = note();
      return { first, stackedAtOnce, afterClose, second, third, trail, sent: T.sent.slice() };
    });
    ok(
      "asks of every kind show one at a time, oldest first, and the count says how many wait",
      seen.first.kind === "tool" && seen.first.more === "3개 더 대기 중" && seen.stackedAtOnce === 1
        && seen.afterClose.more === "2개 더 대기 중" && seen.second.kind === "question" && seen.second.more === "1개 더 대기 중"
        && seen.third.kind === "computer-confirm" && seen.third.more === null,
      JSON.stringify(seen),
    );
    ok(
      "each answer goes back for its own prompt, in the order the asks were put",
      seen.sent.length === 2 && seen.sent[0].promptId === 41 && seen.sent[0].session === "s-a"
        && seen.sent[1].promptId === 42 && seen.sent[1].session === "s-b",
      JSON.stringify(seen.sent),
    );

    // A session that ends takes its waiting asks with it; a Computer Use ask
    // has no session and is not touched.
    const ended = await page.evaluate(async () => {
      const T = window.__ASK_T__;
      T.reset();
      T.frame("s-c", { type: "permission_prompt", prompt_id: 51, tool_name: "rm", reasoning: "", audit_hint: null });
      T.frame("s-d", { type: "permission_prompt", prompt_id: 52, tool_name: "git", reasoning: "", audit_hint: null });
      await T.settle();
      const before = T.look().more;
      T.ended("s-d");
      await T.settle();
      const withdrawn = T.look();
      return { before, withdrawn };
    });
    ok(
      "a session that ends leaves the line, and a Computer Use ask that was already up is not touched by it",
      ended.before === "2개 더 대기 중" && ended.withdrawn.kind === "computer-confirm" && ended.withdrawn.more === "1개 더 대기 중",
      JSON.stringify(ended),
    );

    // A key press that lands twice is one answer; a failed delivery keeps the ask.
    const flight = await page.evaluate(async () => {
      const T = window.__ASK_T__;
      T.reset();
      // Empty the line first: the computer confirm is answered, the remaining permission is next.
      document.querySelector("#ask-choices button:last-child").click();
      await T.settle(200);
      const now = T.look();
      let attempts = 0;
      window.__ANSWER__.respond_permission = async (args) => {
        attempts += 1;
        await new Promise((done) => setTimeout(done, 120));
        if (attempts === 1) throw new Error("channel gone");
        T.sent.push(JSON.parse(JSON.stringify(args)));
        return null;
      };
      const button = document.querySelector("#ask-choices button");
      button?.click();
      button?.click();
      await T.settle(30);
      const disabledInFlight = document.querySelector("#ask-choices button")?.disabled === true;
      await T.settle(200);
      const failed = T.look();
      const stillThere = failed.shown && failed.why?.includes("channel gone");
      document.querySelector("#ask-choices button")?.click();
      await T.settle(300);
      return { now, attempts, disabledInFlight, stillThere, sentAfterRetry: T.sent.length, shownAfterRetry: T.look().shown };
    });
    ok(
      "an answer in flight cannot be pressed twice, a failed delivery keeps the ask with its reason, and the retry goes through",
      flight.now.kind === "tool" && flight.attempts === 2 && flight.disabledInFlight && flight.stillThere
        && flight.sentAfterRetry === 1 && flight.shownAfterRetry === false,
      JSON.stringify(flight),
    );
    ok("the queue scenario raised no renderer errors", faults.length === 0, faults.join("\n"));
  });
}

/* ------------------------------------------------------- a refused answer */

/* The answer an agent's channel refused keeps the card — and the card says
 * where else the same question can be answered (t-49081). zo draws every
 * question it puts to the window in its own terminal too, as a numbered menu
 * in the order the card draws its buttons, and a number answers it there. The
 * person whose every press came back 「permission.respond failed (-32002)」 (a
 * zo typed into a shell pane, 10-12) had only a button that kept failing. A
 * Computer Use confirm has no terminal of its own, and says nothing of one. */
/* The boot restores a terminal tab and hands that tab's key sink the keyboard. A question that arrived first keeps it: the
 * boot's restoring is raced here on purpose, from the first boot phase at which the window can hear a question. */
const raiseBeforeTheBootsTabs = (page) => page.addInitScript(() => {
  const race = { raisedAtPhase: null, restoredTerm: null, routedTerm: null, sinkFocusedBehind: 0 };
  window.__BOOT_RACE__ = race;
  window.__BOOT_PHASES__ = [];
  const real = HTMLElement.prototype.focus;
  HTMLElement.prototype.focus = function focusWatched(...args) {
    if (this.id === "key-sink" && window.__BOOT_RACE__.raisedAtPhase !== null) window.__BOOT_RACE__.sinkFocusedBehind += 1;
    return real.apply(this, args);
  };
  window.__ANSWER__.boot_phase = (args) => {
    window.__BOOT_PHASES__.push(args?.phase ?? null);
    if (args?.phase === "panes_restored" && race.raisedAtPhase !== null) {
      const tab = currentTab();
      if (tab?.kind === "term" && termFloat.hidden) race.restoredTerm = activePaneOf(tab);
      // setActiveTab records the terminal for keyboard routing even when the modal keeps DOM focus.
      race.routedTerm = focusedTerm;
    }
    const hearing = window.__LISTENERS__["session:frame"] ?? [];
    if (window.__BOOT_RACE__.raisedAtPhase !== null || hearing.length === 0) return null;
    window.__BOOT_RACE__.raisedAtPhase = args?.phase ?? null;
    for (const handler of hearing) {
      handler({ payload: { session: "s-boot", frame: {
        type: "permission_prompt",
        prompt_id: 71,
        tool_name: "bash",
        reasoning: "",
        audit_hint: null,
        choices: [
          { key: "y", label: "한 번 허용", decision: "allow_once" },
          { key: "n", label: "거부", decision: "deny" },
        ],
      } } });
    }
    return null;
  };
});

async function bootRace(browser, origin, ok) {
  const { page, faults } = await openWindowTestPage(browser, origin, { before: raiseBeforeTheBootsTabs });
  try {
    await waitBootSettled(page);
    await page.evaluate(installHands);
    const seen = await page.evaluate(() => ({ race: window.__BOOT_RACE__, look: window.__ASK_T__.look() }));
    ok(
      "a question raised before the boot restores its tabs keeps the keyboard when the boot hands the terminal its key sink",
      Number.isInteger(seen.race.restoredTerm) && seen.race.routedTerm === seen.race.restoredTerm
        && seen.race.sinkFocusedBehind === 0 && seen.look.shown && seen.look.focus === "한 번 허용",
      JSON.stringify({ race: seen.race, focus: seen.look.focus, shown: seen.look.shown }),
    );
    await page.keyboard.press("Tab");
    const tabbed = await page.evaluate(() => window.__ASK_T__.look().focus);
    ok("and Tab goes on from there to the next answer", tabbed === "거부", JSON.stringify(tabbed));
    await page.keyboard.press("Shift+Tab");
    await page.keyboard.press("Enter");
    await page.waitForTimeout(90);
    const sent = await page.evaluate(() => window.__ASK_T__.sent.slice());
    ok("and Enter answers the question, not the terminal", sent.length === 1 && sent[0].promptId === 71 && sent[0].decision === "allow_once", JSON.stringify(sent));
    ok("the boot race raised no renderer errors", faults.length === 0, faults.join("\n"));
  } catch (error) {
    ok("the boot race scenario ran to its end", false, String(error?.stack ?? error).split("\n").slice(0, 3).join(" | "));
  } finally {
    await page.close();
  }
}

/* The floating terminal is drawn over everything without a scrim: it keeps its keys over a dialog that dims nothing. */
async function floatOverManager(browser, origin, ok) {
  await scenario(browser, origin, "floating terminal", ok, async (page, faults) => {
    const seen = await page.evaluate(async () => {
      const T = window.__ASK_T__;
      const manager = document.createElement("section");
      manager.id = "sftp-manager";
      manager.innerHTML = '<input id="sftp-host">';
      document.body.appendChild(manager);
      showModal(manager);
      const atManager = document.activeElement?.id;
      termFloat.hidden = false;
      keySink.focus();
      const overManager = document.activeElement?.id;
      termFloat.hidden = true;
      keySink.blur();
      keySink.focus();
      const floatGone = document.activeElement?.id;
      hideModal(manager);
      manager.remove();
      termFloat.hidden = false;
      T.frame("s-f", { type: "permission_prompt", prompt_id: 81, tool_name: "bash", reasoning: "", audit_hint: null });
      await T.settle();
      keySink.focus();
      const overQuestion = T.look().focus;
      termFloat.hidden = true;
      return { atManager, overManager, floatGone, overQuestion };
    });
    ok("a floating terminal keeps the key sink over the SFTP manager, which dims nothing",
      seen.atManager === "sftp-host" && seen.overManager === "key-sink", JSON.stringify(seen));
    ok("with the terminal not floating, the manager keeps the keyboard", seen.floatGone === "sftp-host", JSON.stringify(seen));
    ok("a question's scrim covers even a floating terminal, so the question keeps the keyboard", seen.overQuestion === "허용", JSON.stringify(seen));
    ok("the floating terminal scenario raised no renderer errors", faults.length === 0, faults.join("\n"));
  });
}

async function refused(browser, origin, ok) {
  await scenario(browser, origin, "refused answer", ok, async (page, faults) => {
    const refusal = "permission.respond failed (-32002): missing or wrong token for this events channel";
    const seen = await page.evaluate(async (refusal) => {
      const T = window.__ASK_T__;
      // What tauri hands the page for a command's `Err`: the string itself.
      window.__ANSWER__.respond_permission = async () => {
        throw refusal;
      };
      T.frame("s-hand", {
        type: "permission_prompt",
        prompt_id: 4,
        kind: "question",
        topic: "declined_images",
        title: "Retry without the images?",
        tool_name: "",
        reasoning: "거절된 요청에 이미지가 2장 있었습니다. 이미지 없이 다시 보낼까요?",
        audit_hint: null,
        choices: [
          { key: "a", label: "Always retry without them", decision: "allow_always" },
          { key: "o", label: "Retry without them", decision: "allow_once" },
          { key: "n", label: "Keep them", decision: "deny" },
        ],
      });
      await T.settle();
      const before = T.look();
      document.querySelector("#ask-choices button")?.click();
      await T.settle(200);
      const after = T.look();
      const languages = {};
      for (const code of ["ko", "en", "ja", "zh", "es"]) {
        setLocale(code, { persist: false, refresh: false });
        await T.settle(30);
        languages[code] = T.look().fallback;
      }
      setLocale("ko", { persist: false, refresh: false });
      await T.settle(30);
      // A tool permission with two choices names two numbers.
      T.frame("s-hand", {
        type: "permission_prompt",
        prompt_id: 5,
        tool_name: "bash",
        reasoning: "",
        audit_hint: null,
        choices: [
          { key: "y", label: "한 번 허용", decision: "allow_once" },
          { key: "n", label: "거부", decision: "deny" },
        ],
      });
      T.frame("s-hand", { type: "prompt_resolved", prompt_id: 4, resolved_by: "pane" });
      await T.settle(200);
      const tool = T.look();
      document.querySelector("#ask-choices button")?.click();
      await T.settle(200);
      const toolRefused = T.look();
      return { before, after, languages, tool, toolRefused };
    }, refusal);
    ok(
      "a refused answer keeps the card, its reason and its buttons, and says the terminal answers the same question by its number",
      seen.before.fallback === null
        && seen.after.shown && seen.after.kind === "question" && seen.after.why?.includes(refusal)
        && seen.after.buttons.join() === "Always retry without them,Retry without them,Keep them"
        && seen.after.fallback === ASK_TERMINAL_WORDS.ko,
      JSON.stringify(seen),
    );
    const wrong = Object.keys(ASK_TERMINAL_WORDS).filter((code) => seen.languages[code] !== ASK_TERMINAL_WORDS[code]);
    ok(
      "the terminal line is said in all five languages and follows a language change on a card already up",
      wrong.length === 0,
      JSON.stringify({ wrong, seen: seen.languages }),
    );
    ok(
      "the question the terminal answered leaves, and a refused tool permission with two choices names two numbers",
      seen.tool.shown && seen.tool.kind === "tool" && seen.tool.fallback === null
        && seen.toolRefused.fallback === ASK_TERMINAL_WORDS.ko.replace("1/2/3", "1/2"),
      JSON.stringify({ tool: seen.tool, toolRefused: seen.toolRefused }),
    );

    // A Computer Use confirm that could not be delivered points at no terminal.
    const computer = await page.evaluate(async () => {
      const T = window.__ASK_T__;
      T.ended("s-hand");
      await T.settle(200);
      window.__ANSWER__.computer_confirm_answer = async () => {
        throw "the confirm is gone";
      };
      T.fire("computer:confirm", { id: "confirm-refused", kind: "delete", label: "Delete repo", verb: "mouse-click", timeoutMs: 120000 });
      await T.settle();
      document.querySelector("#ask-choices button")?.click();
      await T.settle(200);
      return T.look();
    });
    ok(
      "a Computer Use confirm whose answer was refused keeps its reason and says nothing of a terminal",
      computer.shown && computer.kind === "computer-confirm" && computer.why?.includes("the confirm is gone")
        && computer.fallback === null,
      JSON.stringify(computer),
    );
    ok("the refused answer scenario raised no renderer errors", faults.length === 0, faults.join("\n"));
  });
}

/* ------------------------------------------- a session nobody can reach */

/* A question whose session can no longer answer it must not stand (t-51007).
 * zo raised its model-switch question, its process ended, and the window
 * never heard the session end: every press came back refused, Escape answered
 * through the same failing road, and the scrim held the whole window until a
 * restart. A press the backend answers with the unreachable marker takes the
 * question down the way a session end does — every question of that session,
 * and no other session's — and says why; a refusal on a channel that is still
 * there keeps the card, its buttons and its reason. */
async function unreachable(browser, origin, ok) {
  await scenario(browser, origin, "unreachable session", ok, async (page, faults) => {
    const pressed = await page.evaluate(async (UNREACHABLE) => {
      const T = window.__ASK_T__;
      window.__ANSWER__.respond_permission = async (args) => {
        T.sent.push(JSON.parse(JSON.stringify(args)));
        if (args.session === "s-gone") throw UNREACHABLE;
        return null;
      };
      T.frame("s-gone", {
        type: "permission_prompt",
        prompt_id: 7,
        kind: "question",
        topic: "declined_images",
        title: "Retry without the images?",
        tool_name: "",
        reasoning: "거절된 요청에 이미지가 2장 있었습니다.",
        audit_hint: null,
        choices: [
          { key: "a", label: "Always retry without them", decision: "allow_always" },
          { key: "o", label: "Retry without them", decision: "allow_once" },
          { key: "n", label: "Keep them", decision: "deny" },
        ],
      });
      T.frame("s-gone", { type: "permission_prompt", prompt_id: 8, tool_name: "bash", reasoning: "", audit_hint: null });
      T.frame("s-live", { type: "permission_prompt", prompt_id: 9, tool_name: "git", reasoning: "", audit_hint: null });
      await T.settle();
      const before = T.look();
      document.querySelector("#ask-choices button")?.click();
      await T.settle(250);
      return {
        before,
        after: T.look(),
        told: [...document.querySelectorAll(".toasts .toast")].map((note) => note.textContent.trim()),
        markerShown: document.body.innerText.includes(UNREACHABLE),
        sent: T.sent.slice(),
      };
    }, UNREACHABLE);
    ok(
      "a press its session can no longer receive takes down every question of that session, and another session's stays up",
      pressed.before.kind === "question" && pressed.before.more === "2개 더 대기 중"
        && pressed.sent.length === 1 && pressed.sent[0].session === "s-gone" && pressed.sent[0].promptId === 7
        && pressed.after.shown && pressed.after.kind === "tool" && pressed.after.mono === "git"
        && pressed.after.more === null && pressed.after.why === null,
      JSON.stringify(pressed),
    );
    ok(
      "the person is told the question closed because nobody can take the answer, and never reads the marker",
      pressed.told.includes(ASK_GONE_WORDS.ko) && !pressed.markerShown,
      JSON.stringify({ told: pressed.told, markerShown: pressed.markerShown }),
    );

    // Escape answers through the same road, so it takes such a question down too.
    await page.evaluate(async () => {
      const T = window.__ASK_T__;
      document.querySelector("#ask-choices button")?.click();
      await T.settle(250);
      T.reset();
      T.frame("s-gone", {
        type: "permission_prompt",
        prompt_id: 10,
        tool_name: "rm",
        reasoning: "",
        audit_hint: null,
        choices: [
          { key: "y", label: "한 번 허용", decision: "allow_once" },
          { key: "n", label: "거부", decision: "deny" },
        ],
      });
      await T.settle();
    });
    await page.keyboard.press("Escape");
    await page.waitForTimeout(400);
    const escaped = await page.evaluate(() => ({ look: window.__ASK_T__.look(), sent: window.__ASK_T__.sent.slice() }));
    ok(
      "Escape on a question its session can no longer receive takes it down instead of holding the window",
      escaped.look.shown === false && escaped.sent.length === 1 && escaped.sent[0].promptId === 10
        && escaped.sent[0].decision === "deny",
      JSON.stringify(escaped),
    );

    // A refusal on a channel that is still there is today's failure: the card stays.
    const transient = await page.evaluate(async (gone) => {
      const T = window.__ASK_T__;
      const goneSaid = () => [...document.querySelectorAll(".toasts .toast")]
        .filter((note) => note.textContent.trim() === gone).length;
      const toldBefore = goneSaid();
      window.__ANSWER__.respond_permission = async () => {
        throw "permission.respond failed (-32603): the channel is busy";
      };
      T.frame("s-live", { type: "permission_prompt", prompt_id: 11, tool_name: "git", reasoning: "", audit_hint: null });
      await T.settle();
      document.querySelector("#ask-choices button")?.click();
      await T.settle(250);
      const look = T.look();
      const live = [...document.querySelectorAll("#ask-choices button")].every((button) => button.disabled === false);
      return { look, live, toldMore: goneSaid() - toldBefore };
    }, ASK_GONE_WORDS.ko);
    ok(
      "a refusal on a channel that is still there keeps the card, its live buttons and its reason, and closes nothing",
      transient.look.shown && transient.look.mono === "git" && transient.look.why?.includes("the channel is busy")
        && transient.live && transient.toldMore === 0,
      JSON.stringify(transient),
    );

    // The words in every language the window speaks.
    const languages = await page.evaluate(async (UNREACHABLE) => {
      const T = window.__ASK_T__;
      T.ended("s-live");
      await T.settle(250);
      window.__ANSWER__.respond_permission = async () => {
        throw UNREACHABLE;
      };
      const said = {};
      for (const [at, code] of ["ko", "en", "ja", "zh", "es"].entries()) {
        setLocale(code, { persist: false, refresh: false });
        T.frame("s-gone", { type: "permission_prompt", prompt_id: 20 + at, tool_name: "bash", reasoning: "", audit_hint: null });
        await T.settle();
        document.querySelector("#ask-choices button")?.click();
        await T.settle(250);
        said[code] = [...document.querySelectorAll(".toasts .toast")].at(-1)?.textContent.trim() ?? null;
      }
      setLocale("ko", { persist: false, refresh: false });
      return said;
    }, UNREACHABLE);
    const wrong = Object.keys(ASK_GONE_WORDS).filter((code) => languages[code] !== ASK_GONE_WORDS[code]);
    ok(
      "why the question closed is said in all five languages",
      wrong.length === 0,
      JSON.stringify({ wrong, languages }),
    );
    ok("the unreachable session scenario raised no renderer errors", faults.length === 0, faults.join("\n"));
  });
}

/* ------------------------------------------- a question the terminal asks */

/* zo's model-switch question is answered in zo's own terminal (t-51267). zo
 * draws it there as a numbered menu and takes a number for the answer, and the
 * card only stood over a question the terminal at the bottom was already
 * asking. So it raises no card: the window marks the lane that asks as
 * waiting, and calms the lane when zo says the prompt is resolved — answered in
 * the terminal, or dismissed by the end of its turn. Every other question of
 * the same session keeps its card, and an answer to one of those cards does not
 * calm a lane whose terminal is still asking. */
const SWITCH_QUESTION = Object.freeze({
  type: "permission_prompt",
  kind: "question",
  topic: "model_switch",
  title: "Switch models?",
  tool_name: "",
  reasoning: "The safety classifier declined claude-sonnet-5-5's answer twice. Continue this turn on claude-opus-5-5, the category's route?",
  audit_hint: null,
  choices: [
    { key: "y", label: "Switch, and from now on", decision: "allow_always" },
    { key: "o", label: "Switch for this turn", decision: "allow_once" },
    { key: "n", label: "Stay on claude-sonnet-5-5", decision: "deny" },
  ],
});

/* The question zo asks just before it when the declined request carried
 * images. */
const IMAGES_QUESTION = Object.freeze({
  type: "permission_prompt",
  kind: "question",
  topic: "declined_images",
  title: "Retry without the images?",
  tool_name: "",
  reasoning: "The declined request carried images (2). Retry without the 2?",
  audit_hint: null,
  choices: [
    { key: "o", label: "Retry without them", decision: "allow_once" },
    { key: "n", label: "Keep them", decision: "deny" },
  ],
});

async function terminalOnly(browser, origin, ok) {
  await scenario(browser, origin, "model switch in the terminal", ok, async (page, faults) => {
    const seen = await page.evaluate(async ({ asked, images }) => {
      const T = window.__ASK_T__;
      const gates = [];
      window.__ANSWER__.gate_lane = (args) => {
        gates.push(JSON.parse(JSON.stringify(args)));
        return null;
      };
      // What the backend was last told about a lane's mark.
      const mark = (lane) => gates.filter((one) => one.id === lane).at(-1)?.gate ?? null;
      const press = (label) =>
        [...document.querySelectorAll("#ask-choices button")].find((one) => one.textContent.trim() === label)?.click();
      for (const [id, session] of [["lane-switch", "s-switch"], ["lane-ended", "s-ended"], ["lane-history", "s-history"]]) {
        upsertLane({ id, title: "zo", state: "streaming", session_id: session, worktree_id: null, agent: "zo" });
      }
      const out = {};

      T.frame("s-switch", { ...asked, prompt_id: 601 });
      await T.settle(300);
      out.asked = { look: T.look(), hidden: document.getElementById("ask-scrim").hidden, mark: mark("lane-switch") };
      // Another session's card stands alone, and once it is answered nothing is behind it.
      T.frame("s-other", { type: "permission_prompt", prompt_id: 1, tool_name: "bash", reasoning: "", audit_hint: null });
      await T.settle(300);
      out.next = T.look();
      document.querySelector("#ask-choices button")?.click();
      await T.settle(300);
      out.drained = { look: T.look(), sent: T.sent.slice(), mark: mark("lane-switch") };
      // The terminal answered: zo resolves the prompt.
      T.frame("s-switch", { type: "prompt_resolved", prompt_id: 601, by: "pane" });
      await T.settle(120);
      out.answered = { look: T.look(), mark: mark("lane-switch") };

      // The turn ends with the question unanswered: zo dismisses the prompt, then says the turn ended.
      T.frame("s-switch", { ...asked, prompt_id: 602 });
      await T.settle(120);
      const raised = { look: T.look(), mark: mark("lane-switch") };
      T.frame("s-switch", { type: "prompt_resolved", prompt_id: 602, by: "dismissed" });
      T.frame("s-switch", { type: "turn", turn_id: 2, phase: "end", outcome: "completed" });
      await T.settle(120);
      out.turnEnded = { raised, look: T.look(), mark: mark("lane-switch") };

      // The same session's tool prompt and images question keep their cards.
      T.reset();
      T.frame("s-switch", { type: "permission_prompt", prompt_id: 603, tool_name: "bash", reasoning: "", audit_hint: null });
      T.frame("s-switch", { ...images, prompt_id: 604 });
      await T.settle(300);
      const toolCard = { look: T.look(), mark: mark("lane-switch") };
      document.querySelector("#ask-choices button")?.click();
      await T.settle(300);
      const imagesCard = T.look();
      press("Keep them");
      await T.settle(300);
      out.cards = { tool: toolCard, images: imagesCard, sent: T.sent.slice(), look: T.look(), mark: mark("lane-switch") };

      // zo asks the switch question as soon as the images answer reaches it, and
      // the road that answer took can come back after the question arrived.
      T.reset();
      window.__ANSWER__.respond_permission = (args) => new Promise((done) => setTimeout(() => {
        T.sent.push(JSON.parse(JSON.stringify(args)));
        done(null);
      }, 250));
      T.frame("s-switch", { ...images, prompt_id: 605 });
      await T.settle(300);
      press("Keep them");
      await T.settle(30);
      T.frame("s-switch", { type: "prompt_resolved", prompt_id: 605, by: "ide" });
      T.frame("s-switch", { ...asked, prompt_id: 606 });
      await T.settle(500);
      out.late = { look: T.look(), sent: T.sent.slice(), mark: mark("lane-switch") };
      T.frame("s-switch", { type: "prompt_resolved", prompt_id: 606, by: "pane" });
      await T.settle(120);
      out.late.resolved = mark("lane-switch");

      // The session ends while its question stands.
      T.frame("s-ended", { ...asked, prompt_id: 607 });
      await T.settle(120);
      const before = mark("lane-ended");
      T.ended("s-ended");
      await T.settle(120);
      out.ended = { before, look: T.look(), mark: mark("lane-ended") };

      // The hydration road: the question unanswered, as the history's last word.
      T.fire("session:history", {
        session: "s-history",
        history: [{ type: "turn", turn_id: 9, phase: "start" }, { ...asked, prompt_id: 608 }],
      });
      await T.settle(300);
      out.history = { look: T.look(), hidden: document.getElementById("ask-scrim").hidden, mark: mark("lane-history") };
      return out;
    }, { asked: SWITCH_QUESTION, images: IMAGES_QUESTION });
    ok(
      "zo's model-switch question raises no card: the popup stays down and the lane that asks is marked as waiting",
      seen.asked.look.shown === false && seen.asked.hidden === true && seen.asked.mark === "awaiting_permission",
      JSON.stringify(seen.asked),
    );
    ok(
      "nothing of it waits in line: the next card stands alone, and once it is answered the popup goes down with nothing behind it",
      seen.next.shown && seen.next.kind === "tool" && seen.next.more === null
        && seen.drained.look.shown === false && seen.drained.sent.length === 1 && seen.drained.sent[0].session === "s-other"
        && seen.drained.mark === "awaiting_permission",
      JSON.stringify({ next: seen.next, drained: seen.drained }),
    );
    ok(
      "zo resolving the prompt the terminal answered calms the lane, and no card is left",
      seen.answered.look.shown === false && seen.answered.mark === "idle",
      JSON.stringify(seen.answered),
    );
    ok(
      "a turn that ends with the question unanswered dismisses the prompt first, and that calms the lane too",
      seen.turnEnded.raised.look.shown === false && seen.turnEnded.raised.mark === "awaiting_permission"
        && seen.turnEnded.look.shown === false && seen.turnEnded.mark === "idle",
      JSON.stringify(seen.turnEnded),
    );
    ok(
      "the same session's tool prompt and declined-images question still raise their cards, one after the other",
      seen.cards.tool.look.shown && seen.cards.tool.look.kind === "tool" && seen.cards.tool.look.more === "1개 더 대기 중"
        && seen.cards.tool.mark === "awaiting_permission"
        && seen.cards.images.shown && seen.cards.images.kind === "question" && seen.cards.images.title === ASK_TITLES.declined_images.ko
        && JSON.stringify(seen.cards.sent.map((one) => [one.promptId, one.decision])) === JSON.stringify([[603, "allow_once"], [604, "deny"]])
        && seen.cards.look.shown === false && seen.cards.mark === "idle",
      JSON.stringify(seen.cards),
    );
    ok(
      "an answer to the session's card that comes back after the switch question arrived leaves the lane marked until zo resolves the question",
      seen.late.look.shown === false && seen.late.sent.length === 1 && seen.late.sent[0].promptId === 605
        && seen.late.sent[0].decision === "deny" && seen.late.mark === "awaiting_permission" && seen.late.resolved === "idle",
      JSON.stringify(seen.late),
    );
    ok(
      "a session that ends while its switch question stands leaves its lane blocked, with no card",
      seen.ended.before === "awaiting_permission" && seen.ended.look.shown === false && seen.ended.mark === "blocked",
      JSON.stringify(seen.ended),
    );
    ok(
      "an unanswered switch question replayed as the history's last word raises no card either, and marks its lane",
      seen.history.look.shown === false && seen.history.hidden === true && seen.history.mark === "awaiting_permission",
      JSON.stringify(seen.history),
    );
    ok("the model switch in the terminal scenario raised no renderer errors", faults.length === 0, faults.join("\n"));
  });
}

/* ------------------------------------------------------ keyboard and focus */

async function keyboard(browser, origin, ok) {
  await scenario(browser, origin, "ask keyboard", ok, async (page, faults) => {
    await page.evaluate(async () => {
      window.__ASK_T__.frame("s-k", {
        type: "permission_prompt",
        prompt_id: 61,
        tool_name: "bash",
        reasoning: "",
        audit_hint: null,
        choices: [
          { key: "y", label: "한 번 허용", decision: "allow_once" },
          { key: "a", label: "항상 허용", decision: "allow_always" },
          { key: "n", label: "거부", decision: "deny" },
        ],
      });
      await window.__ASK_T__.settle();
    });
    // The terminal's key sink focused behind the popup, as a tab the boot restores does: the keyboard stays on the answers.
    const kept = await page.evaluate(() => {
      keySink.focus();
      return window.__ASK_T__.look().focus;
    });
    ok("a focus given to the terminal behind the popup comes back to the popup", kept === "한 번 허용", JSON.stringify(kept));
    const order = [];
    for (let step = 0; step < 4; step += 1) {
      order.push(await page.evaluate(() => window.__ASK_T__.look().focus));
      await page.keyboard.press("Tab");
    }
    ok(
      "Tab walks the popup's controls and wraps inside it",
      order.join() === "한 번 허용,항상 허용,거부,한 번 허용",
      JSON.stringify(order),
    );
    // Now on the second control: back to the first, and back once more wraps to the last.
    await page.keyboard.press("Shift+Tab");
    await page.keyboard.press("Shift+Tab");
    const backwards = await page.evaluate(() => window.__ASK_T__.look().focus);
    ok("Shift+Tab wraps backwards to the last control", backwards === "거부", JSON.stringify(backwards));
    // Two Tabs on: the focus rests on a control that is not the refusal.
    await page.keyboard.press("Tab");
    await page.keyboard.press("Tab");
    const resting = await page.evaluate(() => window.__ASK_T__.look().focus);
    await page.keyboard.press("Escape");
    await page.waitForTimeout(90);
    const escaped = await page.evaluate(() => window.__ASK_T__.sent.slice());
    ok(
      "Escape with the focus on a control that allows still answers the safe choice, refusing",
      resting === "항상 허용" && escaped.length === 1 && escaped[0].decision === "deny" && escaped[0].promptId === 61,
      JSON.stringify({ resting, escaped }),
    );
    // The focus goes back to where it was, and a click outside a permission is not an answer.
    const outside = await page.evaluate(async () => {
      const T = window.__ASK_T__;
      T.reset();
      T.frame("s-k", { type: "permission_prompt", prompt_id: 62, tool_name: "bash", reasoning: "", audit_hint: null });
      await T.settle();
      document.getElementById("ask-scrim").dispatchEvent(new MouseEvent("mousedown", { bubbles: true }));
      await T.settle(150);
      return { shown: T.look().shown, sent: T.sent.length };
    });
    ok(
      "a click on the backdrop answers nothing for an agent's ask — only the person's keys and buttons do",
      outside.shown === true && outside.sent === 0,
      JSON.stringify(outside),
    );
    ok("the keyboard scenario raised no renderer errors", faults.length === 0, faults.join("\n"));
  });
}

/* --------------------------------------------------- five languages and ink */

async function languages(browser, origin, ok) {
  await scenario(browser, origin, "ask languages", ok, async (page, faults) => {
    const titles = await page.evaluate(async (want) => {
      const T = window.__ASK_T__;
      const seen = {};
      for (const code of ["ko", "en", "ja", "zh", "es"]) {
        setLocale(code, { persist: false, refresh: false });
        seen[code] = {};
        T.frame(`s-${code}`, { type: "permission_prompt", prompt_id: 100, tool_name: "bash", reasoning: "", audit_hint: null });
        await T.settle(120);
        seen[code].tool = T.look().title;
        T.frame(`s-${code}`, { type: "prompt_resolved", prompt_id: 100, by: "pane" });
        await T.settle(260);
        T.frame(`s-${code}`, { type: "permission_prompt", prompt_id: 101, kind: "question", reasoning: "?", audit_hint: null });
        await T.settle(120);
        seen[code].question = T.look().title;
        // The language changes under an ask that is already up: it is redrawn, not consumed.
        const others = code === "ko" ? "en" : "ko";
        setLocale(others, { persist: false, refresh: false });
        seen[code].redrawn = T.look().title;
        setLocale(code, { persist: false, refresh: false });
        T.frame(`s-${code}`, { type: "prompt_resolved", prompt_id: 101, by: "pane" });
        await T.settle(260);
        T.frame(`s-${code}`, { type: "permission_prompt", prompt_id: 102, kind: "question", topic: "declined_images", reasoning: "?", audit_hint: null });
        await T.settle(120);
        seen[code].declined_images = T.look().title;
        T.frame(`s-${code}`, { type: "prompt_resolved", prompt_id: 102, by: "pane" });
        await T.settle(260);
        for (const kind of ["payment", "transfer", "delete"]) {
          T.fire("computer:confirm", { id: `c-${code}-${kind}`, kind, label: "x", timeoutMs: 120000 });
          await T.settle(120);
          seen[code][kind] = T.look().title;
          T.fire("computer:confirm-closed", { id: `c-${code}-${kind}`, decision: "refused" });
          await T.settle(260);
        }
        T.fire("computer:handoff", { id: `h-${code}`, reason: "x", timeoutMs: 600000 });
        await T.settle(120);
        seen[code].handoff = T.look().title;
        T.fire("computer:handoff-closed", { id: `h-${code}`, decision: "refused" });
        await T.settle(260);
      }
      setLocale("ko", { persist: false, refresh: false });
      return seen;
    }, ASK_TITLES);
    const wrong = [];
    for (const code of ["ko", "en", "ja", "zh", "es"]) {
      for (const kind of ["tool", "question", "declined_images", "payment", "transfer", "delete", "handoff"]) {
        if (titles[code]?.[kind] !== ASK_TITLES[kind][code]) {
          wrong.push(`${code}/${kind}: ${JSON.stringify(titles[code]?.[kind])} != ${JSON.stringify(ASK_TITLES[kind][code])}`);
        }
      }
      const other = code === "ko" ? "en" : "ko";
      if (titles[code]?.redrawn !== ASK_TITLES.question[other]) wrong.push(`${code}: an ask on screen did not follow a language change`);
    }
    ok("every kind of ask is titled in its own words in all five languages, and a language change redraws an ask already up", wrong.length === 0, wrong.join(" | "));
    ok("the ask languages scenario raised no renderer errors", faults.length === 0, faults.join("\n"));
  });
}

/* WCAG relative luminance and the ratio between two colours, so the ink of
 * each part is judged against what it is actually drawn on. */
const measureInk = () => {
  // A colour the engine derived by mixing comes back as `color(srgb 1 1 1 / 0.9)`,
  // in 0..1; the rest come back as `rgba(23, 23, 23, 0.9)`, in 0..255.
  const parse = (value) => {
    const [r, g, b, a = 1] = value.match(/-?[\d.]+/g).map(Number);
    const scale = value.startsWith("color(") ? 255 : 1;
    return { r: r * scale, g: g * scale, b: b * scale, a };
  };
  const over = (top, bottom) => {
    const a = top.a + bottom.a * (1 - top.a);
    const mix = (t, b) => (t * top.a + b * bottom.a * (1 - top.a)) / (a || 1);
    return { r: mix(top.r, bottom.r), g: mix(top.g, bottom.g), b: mix(top.b, bottom.b), a };
  };
  const light = (c) => {
    const lin = (v) => { const s = v / 255; return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4; };
    return 0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b);
  };
  const ratio = (a, b) => { const [hi, lo] = [light(a), light(b)].sort((x, y) => y - x); return (hi + 0.05) / (lo + 0.05); };
  const ground = (node) => {
    const chain = [];
    for (let at = node; at; at = at.parentElement) chain.push(getComputedStyle(at).backgroundColor);
    let colour = { r: 255, g: 255, b: 255, a: 1 };
    for (const value of chain.reverse()) {
      const one = parse(value);
      if (one.a > 0) colour = over(one, { ...colour, a: 1 });
    }
    return colour;
  };
  const rows = {};
  for (const id of ["ask-agent", "ask-title", "ask-body", "ask-why", "ask-clock", "ask-more", "ask-code-label", "ask-code-hint", "ask-code-input"]) {
    const node = document.getElementById(id);
    if (!node || node.hidden || node.closest("[hidden]")) continue;
    const ink = parse(getComputedStyle(node).color);
    rows[id] = Math.round(ratio(over(ink, ground(node)), ground(node)) * 100) / 100;
  }
  document.querySelectorAll("#ask-scrim button").forEach((button, at) => {
    if (button.closest("[hidden]")) return;
    const ink = parse(getComputedStyle(button).color);
    const face = ground(button);
    rows[`button-${at}`] = Math.round(ratio(over(ink, face), face) * 100) / 100;
  });
  return rows;
};

async function ink(browser, origin, ok) {
  await scenario(browser, origin, "ask ink", ok, async (page, faults) => {
    const rows = {};
    for (const theme of ["dark", "light"]) {
      await page.evaluate((one) => { document.documentElement.dataset.theme = one; }, theme);
      for (const [name, raise] of [
        ["tool", () => window.__ASK_T__.frame("s-i", { type: "permission_prompt", prompt_id: 201, tool_name: "bash", reasoning: "명령을 실행합니다", audit_hint: "risk: medium" })],
        ["question", () => window.__ASK_T__.frame("s-i", { type: "permission_prompt", prompt_id: 202, kind: "question", topic: "declined_images", reasoning: "이미지 없이 다시 시도할까요?", audit_hint: null })],
        ["confirm", () => window.__ASK_T__.fire("computer:confirm", { id: "ink-c", kind: "payment", label: "Pay", timeoutMs: 120000 })],
        ["handoff", () => window.__ASK_T__.fire("computer:handoff", { id: "ink-h", reason: "코드를 입력해 주세요", timeoutMs: 600000 })],
        ["handoff-code", () => window.__ASK_T__.fire("computer:handoff", { id: "ink-hc", reason: "카카오톡 인증번호", timeoutMs: 180000, codeAsk: { min: 4, max: 10, typedMax: 20 } })],
      ]) {
        await page.evaluate(raise);
        await page.waitForTimeout(320);
        rows[`${theme}/${name}`] = await page.evaluate(measureInk);
        await page.keyboard.press("Escape");
        // A docked card does not answer to Escape: the backend closes it.
        await page.evaluate(() => window.__ASK_T__.fire("computer:handoff-closed", { id: "ink-h", decision: "refused" }));
        await page.waitForTimeout(260);
      }
    }
    const low = Object.entries(rows).flatMap(([where, parts]) =>
      Object.entries(parts).filter(([, value]) => value < 4.5).map(([part, value]) => `${where} ${part} ${value}`));
    const counted = Object.values(rows).reduce((sum, parts) => sum + Object.keys(parts).length, 0);
    ok(
      "every part of every kind of ask reads at 4.5:1 or better against what it is drawn on, in the dark and the light window",
      low.length === 0 && counted >= 24 && Object.keys(rows["dark/handoff-code"] ?? {}).includes("ask-code-input"),
      JSON.stringify({ low, counted }),
    );
    ok("the ink scenario raised no renderer errors", faults.length === 0, faults.join("\n"));
  });
}

async function motion(browser, origin, ok) {
  await scenario(browser, origin, "ask motion", ok, async (page, faults) => {
    await page.emulateMedia({ reducedMotion: "reduce" });
    const seen = await page.evaluate(async () => {
      const T = window.__ASK_T__;
      T.frame("s-m", { type: "permission_prompt", prompt_id: 301, tool_name: "bash", reasoning: "", audit_hint: null });
      await T.settle(120);
      const section = document.querySelector("#ask-scrim .permission");
      const scrim = document.getElementById("ask-scrim");
      return {
        section: getComputedStyle(section).animationName,
        scrim: getComputedStyle(scrim).animationName,
        transition: getComputedStyle(document.querySelector("#ask-choices button")).transitionDuration,
      };
    });
    ok(
      "with reduced motion the popup arrives without its entrance",
      seen.section === "none" && seen.scrim === "none" && /^0s(, 0s)*$/.test(seen.transition),
      JSON.stringify(seen),
    );
    await page.emulateMedia({ reducedMotion: "no-preference" });
    ok("the ask motion scenario raised no renderer errors", faults.length === 0, faults.join("\n"));
  });
}

/* ---------------------------------------------- what is not an ask stays put */

async function status(browser, origin, ok) {
  await scenario(browser, origin, "status that asks nothing", ok, async (page, faults) => {
    const seen = await page.evaluate(async () => {
      const T = window.__ASK_T__;
      T.fire("computer:activity", { active: true, verb: "mouse-click", actions: 3, stopped: null });
      await T.settle();
      const band = document.getElementById("computer-band");
      const rect = band.getBoundingClientRect();
      const bar = document.querySelector(".statusbar").getBoundingClientRect();
      return {
        bandShown: !band.hidden,
        // In the status bar's row at the window's foot (2026-11-15), far from
        // the popup's middle.
        inStatusRow: rect.top >= bar.top - 0.5 && rect.bottom <= bar.bottom + 0.5,
        popup: T.look().shown,
      };
    });
    ok(
      "the Computer Use band says it is working in the status bar's row and raises no popup",
      seen.bandShown && seen.inStatusRow && seen.popup === false,
      JSON.stringify(seen),
    );
    ok("the status scenario raised no renderer errors", faults.length === 0, faults.join("\n"));
  });
}

/* -------------------------------------------------------------- who is asking */

async function askers(browser, origin, ok) {
  await scenario(browser, origin, "who asks", ok, async (page, faults) => {
    const seen = await page.evaluate(async () => {
      const T = window.__ASK_T__;
      // An agent this window has never heard of by name: the chip says what the
      // catalog calls it, because no name is written into the popup.
      agentRows.push({ id: "acme", name: "Acme Agent" });
      paneSessions.set(83, { agent: "acme", session: { key: "session_id", id: "s-acme" }, resumable: true });
      T.frame("s-acme", { type: "permission_prompt", prompt_id: 401, tool_name: "bash", reasoning: "", audit_hint: null });
      await T.settle();
      const named = T.look().agent;
      T.frame("s-acme", { type: "prompt_resolved", prompt_id: 401, by: "pane" });
      await T.settle(260);
      T.frame("s-nobody", { type: "permission_prompt", prompt_id: 402, tool_name: "bash", reasoning: "", audit_hint: null });
      await T.settle();
      return { named, unnamed: T.look().agent, short: shortSession("s-nobody"), shortAcme: shortSession("s-acme") };
    });
    ok(
      "the chip names the asker from the agent catalog, and says only the session when no agent is known",
      seen.named.startsWith("Acme Agent") && seen.named.includes(seen.shortAcme)
        && seen.unnamed === seen.short && !/\bZO\b/i.test(seen.unnamed),
      JSON.stringify(seen),
    );
    ok("the who-asks scenario raised no renderer errors", faults.length === 0, faults.join("\n"));
  });
}

/* An ask that arrives while another is being answered changes the count and
 * nothing else: the buttons under the person's finger are the very nodes they
 * pressed, still off while their answer travels — a repaint here is how one
 * answer becomes two. And an ask taken away while its answer is on the way
 * moves the popup on once, not twice: the answer is for the ask that was
 * pressed, and only that ask lets the line move. */
async function midAnswer(browser, origin, ok) {
  await scenario(browser, origin, "asks arriving and leaving mid-answer", ok, async (page, faults) => {
    const late = await page.evaluate(async () => {
      const T = window.__ASK_T__;
      T.frame("s-l", { type: "permission_prompt", prompt_id: 91, tool_name: "first", reasoning: "", audit_hint: null });
      await T.settle(300);
      const button = document.querySelector("#ask-choices button");
      window.__ANSWER__.respond_permission = (args) => new Promise((done) => setTimeout(() => { T.sent.push(JSON.parse(JSON.stringify(args))); done(null); }, 250));
      button.click();
      await T.settle(30);
      const before = { off: button.disabled, mono: T.look().mono };
      T.frame("s-m", { type: "permission_prompt", prompt_id: 92, tool_name: "second", reasoning: "", audit_hint: null });
      T.frame("s-n", { type: "permission_prompt", prompt_id: 93, kind: "question", topic: "declined_images", reasoning: "질문", audit_hint: null });
      await T.settle(30);
      const during = {
        sameNode: document.querySelector("#ask-choices button") === button && button.isConnected,
        off: button.disabled,
        mono: T.look().mono,
        more: T.look().more,
      };
      await T.settle(400);
      return { before, during, after: { mono: T.look().mono, more: T.look().more }, sent: T.sent.slice() };
    });
    ok(
      "an ask that arrives while an answer is on its way changes only the count: the pressed buttons are the same nodes, still off",
      late.before.off && late.before.mono === "first" && late.during.sameNode && late.during.off && late.during.mono === "first"
        && late.during.more === "2개 더 대기 중" && late.sent.length === 1 && late.sent[0].promptId === 91 && late.after.mono === "second",
      JSON.stringify(late),
    );

    ok("the late-arrival scenario raised no renderer errors", faults.length === 0, faults.join("\n"));
  });
  await scenario(browser, origin, "an ask withdrawn mid-answer", ok, async (page, faults) => {
    const flight = await page.evaluate(async () => {
      const T = window.__ASK_T__;
      for (const [id, tool] of [[101, "A-tool"], [102, "B-tool"], [103, "C-tool"]]) {
        T.frame("s-w", { type: "permission_prompt", prompt_id: id, tool_name: tool, reasoning: "", audit_hint: null });
      }
      await T.settle(300);
      window.__ANSWER__.respond_permission = (args) => new Promise((done) => setTimeout(() => { T.sent.push(JSON.parse(JSON.stringify(args))); done(null); }, 250));
      document.querySelector("#ask-choices button").click();
      await T.settle(30);
      // The pane answered A first while our answer travels: the channel retires it.
      T.frame("s-w", { type: "prompt_resolved", prompt_id: 101, by: "pane" });
      await T.settle(60);
      const midway = T.look();
      await T.settle(400);
      const after = T.look();
      return { midway: midway.mono, midwayMore: midway.more, after: after.mono, afterMore: after.more, sent: T.sent.slice() };
    });
    ok(
      "an ask withdrawn while its answer travels moves the popup on once: the next ask is shown, and the answer's arrival does not skip it",
      flight.midway === "B-tool" && flight.midwayMore === "1개 더 대기 중" && flight.after === "B-tool" && flight.afterMore === "1개 더 대기 중"
        && flight.sent.length === 1 && flight.sent[0].promptId === 101,
      JSON.stringify(flight),
    );
    ok("the mid-answer scenario raised no renderer errors", faults.length === 0, faults.join("\n"));
  });
}

/* One key, one answer. Two asks stand; the key that answers the first, held
 * down, repeats — and a repeat is not an answer to the second, which its person
 * has not read. */
async function oneKey(browser, origin, ok) {
  await scenario(browser, origin, "one key one answer", ok, async (page, faults) => {
    await page.evaluate(async () => {
      const T = window.__ASK_T__;
      T.frame("s-r", { type: "permission_prompt", prompt_id: 71, tool_name: "first-tool", reasoning: "", audit_hint: null });
      T.frame("s-r", { type: "permission_prompt", prompt_id: 72, tool_name: "second-tool", reasoning: "", audit_hint: null });
      await T.settle(300);
    });
    // Playwright marks a second `down` of a key already down as a repeat, the
    // way the keyboard does when a key is held.
    await page.keyboard.down("Enter");
    await page.waitForTimeout(80);
    await page.keyboard.down("Enter");
    await page.waitForTimeout(80);
    await page.keyboard.down("Enter");
    await page.waitForTimeout(80);
    await page.keyboard.up("Enter");
    const held = await page.evaluate(() => ({ look: window.__ASK_T__.look(), sent: window.__ASK_T__.sent.slice() }));
    ok(
      "Enter held down answers the first ask only: the repeats leave the second on screen with its own choices",
      held.sent.length === 1 && held.sent[0].promptId === 71 && held.look.mono === "second-tool" && held.look.shown && held.look.more === null
        && held.look.focus === "허용",
      JSON.stringify(held),
    );
    await page.keyboard.press("Enter");
    await page.waitForTimeout(90);
    const then = await page.evaluate(() => window.__ASK_T__.sent.slice());
    ok(
      "and a press of its own answers the second, so the repeats had not used it up",
      then.length === 2 && then[1].promptId === 72 && then[1].decision === "allow_once",
      JSON.stringify(then),
    );

    // The same for Escape, which refuses.
    await page.evaluate(async () => {
      const T = window.__ASK_T__;
      T.reset();
      await T.settle(300);
      T.frame("s-r", { type: "permission_prompt", prompt_id: 81, tool_name: "one", reasoning: "", audit_hint: null });
      T.frame("s-r", { type: "permission_prompt", prompt_id: 82, tool_name: "two", reasoning: "", audit_hint: null });
      await T.settle(300);
    });
    await page.keyboard.down("Escape");
    await page.waitForTimeout(80);
    await page.keyboard.down("Escape");
    await page.waitForTimeout(80);
    await page.keyboard.up("Escape");
    const escapes = await page.evaluate(() => ({ look: window.__ASK_T__.look(), sent: window.__ASK_T__.sent.slice() }));
    ok(
      "Escape held down refuses the first ask only",
      escapes.sent.length === 1 && escapes.sent[0].promptId === 81 && escapes.sent[0].decision === "deny"
        && escapes.look.mono === "two" && escapes.look.shown,
      JSON.stringify(escapes),
    );
    ok("the one-key scenario raised no renderer errors", faults.length === 0, faults.join("\n"));
  });
}

/* The id of a prompt counts per channel, so two sessions each on their first
 * prompt both say 1. They are two asks: the second is not the first again. */
async function identity(browser, origin, ok) {
  await scenario(browser, origin, "ask identity", ok, async (page, faults) => {
    const seen = await page.evaluate(async () => {
      const T = window.__ASK_T__;
      const raise = (session, tool) => T.frame(session, { type: "permission_prompt", prompt_id: 1, tool_name: tool, reasoning: "", audit_hint: null });
      raise("s-x", "from-x");
      raise("s-y", "from-y");
      // The same channel hydrating again names the same prompt: still one ask.
      raise("s-y", "from-y");
      await T.settle(300);
      const first = T.look();
      document.querySelector("#ask-choices button").click();
      await T.settle(300);
      const second = T.look();
      document.querySelector("#ask-choices button").click();
      await T.settle(300);
      return { first, second, sent: T.sent.slice(), last: T.look().shown };
    });
    ok(
      "two sessions that both say prompt 1 are two asks, each answered to its own session, and a repeat from the same session is not a third",
      seen.first.mono === "from-x" && seen.first.more === "1개 더 대기 중" && seen.second.mono === "from-y" && seen.second.more === null
        && seen.sent.length === 2 && seen.sent[0].session === "s-x" && seen.sent[1].session === "s-y" && seen.last === false,
      JSON.stringify(seen),
    );
    ok("the ask identity scenario raised no renderer errors", faults.length === 0, faults.join("\n"));
  });
}

/* ------------------------------------------- the card with a line for a code */

/* t-40807: `zerocode-computer handoff --ask-code` puts the person's-turn card
 * up with one line to type in. The page paints what the window sends and
 * holds nothing of its own — the limits come in the payload, the verdict on a
 * typed code comes from the window, the code leaves by the one door that
 * takes it and is gone from the field the moment it has. */
async function computerHandoffCode(browser, origin, ok) {
  await scenario(browser, origin, "code card", ok, async (page, faults) => {
    const raised = await page.evaluate(async (card) => {
      const T = window.__ASK_T__;
      T.fire("computer:handoff", { id: "code-1", ...card });
      await T.settle();
      return { ...T.look(), line: T.code() };
    }, CODE_CARD);
    ok(
      "a card the window says has a line shows its title, the agent's reason, its clock and one labelled field",
      raised.shown && raised.kind === "computer-handoff" && raised.title === ASK_CODE_WORDS.ko.title
        && raised.why === CODE_CARD.reason && raised.clock.includes("180")
        && raised.line.shown === true && raised.line.label === ASK_CODE_WORDS.ko.label
        && raised.line.labelledBy === "ask-code-label",
      JSON.stringify(raised),
    );
    ok(
      "the field says what it takes and what becomes of it, and is wired for a code and for no one else's secrets: one-time-code, not a password, room for the groups the window allows",
      raised.line.hint === ASK_CODE_WORDS.ko.hint && raised.line.describedBy.includes("ask-code-hint")
        && raised.line.autocomplete === "one-time-code" && raised.line.type === "text"
        && raised.line.maxLength === CODE_CARD.codeAsk.typedMax && raised.line.value === "",
      JSON.stringify(raised.line),
    );
    ok(
      "the keyboard starts in the field, and the answers are Cancel and Send — there is no bare 「다 했어요」 for a card that wants a code",
      raised.focus === "#ask-code-input" && raised.buttons.join() === `${ASK_CODE_WORDS.ko.cancel},${ASK_CODE_WORDS.ko.send}`,
      JSON.stringify({ focus: raised.focus, buttons: raised.buttons }),
    );

    // Enter on an empty field says nothing to the window and says why on the card.
    await page.keyboard.press("Enter");
    await page.waitForTimeout(120);
    const empty = await page.evaluate(() => ({ ...window.__ASK_T__.look(), line: window.__ASK_T__.code(), codes: window.__ASK_T__.codes.slice() }));
    ok(
      "Enter on an empty field sends nothing, keeps the card and the keyboard, and says in the card's words what a code is",
      empty.shown && empty.codes.length === 0 && empty.line.error === ASK_CODE_WORDS.ko.invalid
        && empty.line.invalid === "true" && empty.line.focused === true,
      JSON.stringify(empty),
    );

    // What is typed that is not a code: the window judges, the card stays.
    await page.keyboard.type("12");
    await page.keyboard.press("Enter");
    await page.waitForTimeout(150);
    const wrong = await page.evaluate(() => ({ ...window.__ASK_T__.look(), line: window.__ASK_T__.code(), codes: window.__ASK_T__.codes.slice(), answered: window.__ASK_T__.answered.slice() }));
    ok(
      "a code the window refuses as no code leaves the card standing with the reason, the field as typed, the buttons live again and no failure message",
      wrong.shown && wrong.codes.length === 1 && wrong.codes[0].id === "code-1" && wrong.codes[0].code === "12"
        && wrong.line.error === ASK_CODE_WORDS.ko.invalid && wrong.line.value === "12" && wrong.line.focused === true
        && wrong.why === CODE_CARD.reason && wrong.answered.length === 0,
      JSON.stringify(wrong),
    );

    // The right code, grouped as people write it: sent as typed, once; the card goes; nothing stays.
    await page.evaluate(() => { const input = document.getElementById("ask-code-input"); if (input) input.value = ""; });
    await page.keyboard.type("493 021");
    await page.keyboard.press("Enter");
    await page.waitForTimeout(300);
    const done = await page.evaluate(() => {
      const T = window.__ASK_T__;
      const where = (needle) => ({
        html: document.documentElement.outerHTML.includes(needle),
        local: (() => { try { return JSON.stringify({ ...localStorage }).includes(needle); } catch { return false; } })(),
        session: (() => { try { return JSON.stringify({ ...sessionStorage }).includes(needle); } catch { return false; } })(),
      });
      return { ...T.look(), line: T.code(), codes: T.codes.slice(), answered: T.answered.slice(), grouped: where("493 021"), joined: where("493021") };
    });
    ok(
      "a delivered code goes by the code door once, as typed; the card leaves and the confirm door heard nothing",
      done.shown === false && done.codes.length === 2 && done.codes[1].id === "code-1" && done.codes[1].code === "493 021"
        && done.answered.length === 0,
      JSON.stringify({ shown: done.shown, codes: done.codes, answered: done.answered }),
    );
    ok(
      "the code is in no place of the page once sent: not in the field, not in the markup, not in the page's storage",
      done.line.value === "" && !done.grouped.html && !done.grouped.local && !done.grouped.session
        && !done.joined.html && !done.joined.local && !done.joined.session,
      JSON.stringify({ line: done.line, grouped: done.grouped, joined: done.joined }),
    );
    ok("the code card scenario raised no renderer errors", faults.length === 0, faults.join("\n"));
  });

  await scenario(browser, origin, "code card answers", ok, async (page, faults) => {
    // Send by the button is Send by Enter; Escape cancels through the confirm door and clears the field.
    const clicked = await page.evaluate(async (card) => {
      const T = window.__ASK_T__;
      T.fire("computer:handoff", { id: "code-2", ...card });
      await T.settle();
      T.typeIn("A1b2C3");
      [...document.querySelectorAll("#ask-choices button")].find((one) => one.classList.contains("btn--primary"))?.click();
      await T.settle(200);
      return { ...T.look(), codes: T.codes.slice() };
    }, CODE_CARD);
    ok(
      "the Send button sends what is in the field, and the Send button is the card's primary",
      clicked.shown === false && clicked.codes.length === 1 && clicked.codes[0].code === "A1b2C3",
      JSON.stringify(clicked),
    );
    const cancelled = await page.evaluate(async (card) => {
      const T = window.__ASK_T__;
      T.reset();
      T.fire("computer:handoff", { id: "code-3", ...card });
      await T.settle();
      T.typeIn("991122");
      return T.code().value;
    }, CODE_CARD);
    await page.keyboard.press("Escape");
    await page.waitForTimeout(250);
    const escaped = await page.evaluate(() => ({ ...window.__ASK_T__.look(), line: window.__ASK_T__.code(), answered: window.__ASK_T__.answered.slice(), codes: window.__ASK_T__.codes.slice() }));
    ok(
      "Escape on a card with a typed code hands the desk back unfinished through the confirm door, sends no code, and clears the field",
      cancelled === "991122" && escaped.shown === false && JSON.stringify(escaped.answered) === JSON.stringify([{ id: "code-3", allow: false }])
        && escaped.codes.length === 0 && escaped.line.value === "",
      JSON.stringify({ cancelled, escaped }),
    );

    // The window closing the card (time ran out, answered elsewhere) takes the typed code with it.
    const timedOut = await page.evaluate(async (card) => {
      const T = window.__ASK_T__;
      T.reset();
      T.fire("computer:handoff", { id: "code-4", ...card });
      await T.settle();
      T.typeIn("774411");
      T.fire("computer:handoff-closed", { id: "code-4", decision: "timedout" });
      await T.settle(300);
      return { ...T.look(), line: T.code(), html: document.documentElement.outerHTML.includes("774411") };
    }, CODE_CARD);
    ok(
      "a card the window closes under the person takes the typed code with it",
      timedOut.shown === false && timedOut.line.value === "" && timedOut.html === false,
      JSON.stringify(timedOut),
    );

    // A code already gone from the window (answered a moment before) is not a failure to retry.
    const gone = await page.evaluate(async (card) => {
      const T = window.__ASK_T__;
      T.reset();
      T.gone = true;
      T.fire("computer:handoff", { id: "code-5", ...card });
      await T.settle();
      T.typeIn("552211");
      [...document.querySelectorAll("#ask-choices button")].find((one) => one.classList.contains("btn--primary"))?.click();
      await T.settle(300);
      return { ...T.look(), line: T.code(), codes: T.codes.length };
    }, CODE_CARD);
    ok(
      "a code the window no longer waits for leaves the card without a failure, and no value stays",
      gone.codes === 1 && gone.shown === false && gone.line.value === "",
      JSON.stringify(gone),
    );

    // A card without a line is the card it was: no field, the two answers, and Enter says nothing.
    const plain = await page.evaluate(async () => {
      const T = window.__ASK_T__;
      T.reset();
      T.fire("computer:handoff", { id: "plain-1", reason: "휴대폰의 2FA 코드를 입력해 주세요", timeoutMs: 600000 });
      await T.settle();
      return { ...T.look(), line: T.code() };
    });
    ok(
      "a card the window says has no line is the plain turn: no field, Cancel and Done, and it takes no keyboard",
      plain.shown && plain.line.shown === false && plain.buttons.join() === "취소,다 했어요" && plain.focus === null
        && plain.title === ASK_TITLES.handoff.ko,
      JSON.stringify(plain),
    );
    ok("the code card answers scenario raised no renderer errors", faults.length === 0, faults.join("\n"));
  });
}

/* The card in the five languages: its title, its field and what it says of
 * the code, and what it says to a typed code that is not one. */
async function computerHandoffCodeLanguages(browser, origin, ok) {
  await scenario(browser, origin, "code card languages", ok, async (page, faults) => {
    const seen = await page.evaluate(async (card) => {
      const T = window.__ASK_T__;
      const out = {};
      for (const code of ["ko", "en", "ja", "zh", "es"]) {
        setLocale(code, { persist: false, refresh: false });
        T.reset();
        T.fire("computer:handoff", { id: `lang-${code}`, ...card });
        await T.settle(150);
        const raised = T.look();
        const line = T.code();
        T.typeIn("1");
        [...document.querySelectorAll("#ask-choices button")].find((one) => one.classList.contains("btn--primary"))?.click();
        await T.settle(150);
        const refused = T.code();
        // The language changes under a card that is up: redrawn, and the typed value stays where the hand put it.
        const other = code === "ko" ? "en" : "ko";
        setLocale(other, { persist: false, refresh: false });
        const redrawn = { title: T.look().title, label: T.code().label, value: T.code().value };
        setLocale(code, { persist: false, refresh: false });
        out[code] = {
          title: raised.title, label: line.label, hint: line.hint, send: raised.buttons[1], cancel: raised.buttons[0], invalid: refused.error, redrawn,
        };
        T.fire("computer:handoff-closed", { id: `lang-${code}`, decision: "refused" });
        await T.settle(260);
      }
      setLocale("ko", { persist: false, refresh: false });
      return out;
    }, CODE_CARD);
    const wrong = [];
    for (const code of ["ko", "en", "ja", "zh", "es"]) {
      for (const part of ["title", "label", "hint", "send", "cancel", "invalid"]) {
        if (seen[code]?.[part] !== ASK_CODE_WORDS[code][part]) {
          wrong.push(`${code}/${part}: ${JSON.stringify(seen[code]?.[part])} != ${JSON.stringify(ASK_CODE_WORDS[code][part])}`);
        }
      }
      const other = code === "ko" ? "en" : "ko";
      if (seen[code]?.redrawn?.title !== ASK_CODE_WORDS[other].title || seen[code]?.redrawn?.label !== ASK_CODE_WORDS[other].label || seen[code]?.redrawn?.value !== "1") {
        wrong.push(`${code}: a card on screen did not follow a language change, or lost what was typed: ${JSON.stringify(seen[code]?.redrawn)}`);
      }
    }
    ok("the card with a line speaks all five languages, says the same of a wrong code in each, and follows a language change without losing what was typed", wrong.length === 0, wrong.join(" | "));
    ok("the code card languages scenario raised no renderer errors", faults.length === 0, faults.join("\n"));
  });
}

/* A card that is not up costs nothing: no timer outlives it, the line has
 * none of its own while it stands, and motion is the sheet's one rule. */
async function computerHandoffCodeQuiet(browser, origin, ok) {
  await scenario(browser, origin, "code card quiet", ok, async (page, faults) => {
    await page.emulateMedia({ reducedMotion: "reduce" });
    const seen = await page.evaluate(async (card) => {
      const T = window.__ASK_T__;
      // Count every timer from here on that is armed and not yet cleared.
      const live = { interval: new Set(), timeout: new Set() };
      // Bound to the window: a timer function called as a method of another object is an illegal invocation.
      const original = { setInterval: window.setInterval, clearInterval: window.clearInterval, setTimeout: window.setTimeout, clearTimeout: window.clearTimeout };
      const real = { si: original.setInterval.bind(window), ci: original.clearInterval.bind(window), st: original.setTimeout.bind(window), ct: original.clearTimeout.bind(window) };
      window.setInterval = (...args) => { const id = real.si(...args); live.interval.add(id); return id; };
      window.clearInterval = (id) => { live.interval.delete(id); return real.ci(id); };
      window.setTimeout = (...args) => {
        const id = real.st((...inner) => { live.timeout.delete(id); return args[0](...inner); }, ...args.slice(1));
        live.timeout.add(id);
        return id;
      };
      window.clearTimeout = (id) => { live.timeout.delete(id); return real.ct(id); };
      const counts = () => ({ intervals: live.interval.size, timeouts: live.timeout.size });
      const before = counts();
      T.fire("computer:handoff", { id: "quiet-1", ...card });
      await T.settle(1300);
      const standing = { ...counts(), clock: T.look().clock };
      // A card that lost its line has no row to read: that is a failed check, not a thrown error.
      const row = document.getElementById("ask-code");
      const field = document.getElementById("ask-code-input");
      const motion = {
        animation: row ? getComputedStyle(row).animationName : "no row",
        transition: field ? getComputedStyle(field).transitionDuration : "no field",
      };
      T.typeIn("123456");
      [...document.querySelectorAll("#ask-choices button")].find((one) => one.classList.contains("btn--primary"))?.click();
      await T.settle(700);
      const after = { ...counts(), shown: T.look().shown };
      Object.assign(window, original);
      return { before, standing, after, motion };
    }, CODE_CARD);
    ok(
      "while a card stands it has the one clock a card has, and once it has gone no timer of the card is armed",
      seen.standing.intervals - seen.before.intervals === 1 && seen.after.intervals === seen.before.intervals && seen.after.shown === false,
      JSON.stringify(seen),
    );
    ok(
      "with reduced motion the line arrives without an entrance and the field does not ease",
      seen.motion.animation === "none" && /^0s(, 0s)*$/.test(seen.motion.transition),
      JSON.stringify(seen.motion),
    );
    await page.emulateMedia({ reducedMotion: "no-preference" });
    ok("the code card quiet scenario raised no renderer errors", faults.length === 0, faults.join("\n"));
  });
}

/* A measurement, not a gate (t-40807): how long a card takes to stand — from
 * the window's event to the frame it is painted in, the keyboard already in
 * its field — for the plain card and for the card with a line. Run once as it
 * is and once with `WINDOW_CPU_THROTTLE=4` (the page's CPU slowed four times:
 * the low-spec profile), before and after the change:
 *
 *   ASK_CARD_MEASURE=1 [WINDOW_CPU_THROTTLE=4] WINDOW_SUITES=ask-popup node ui/tests/window.mjs */
const MEASURE_ROUNDS = 30;

async function measureCards(browser, origin, ok) {
  await scenario(browser, origin, "card timing", ok, async (page) => {
    const numbers = await page.evaluate(async ({ rounds, card }) => {
      const T = window.__ASK_T__;
      const frame = () => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done)));
      const median = (list) => [...list].sort((a, b) => a - b)[Math.floor(list.length / 2)];
      const p95 = (list) => [...list].sort((a, b) => a - b)[Math.min(list.length - 1, Math.floor(list.length * 0.95))];
      const measure = async (name, payload) => {
        const handled = [];
        const painted = [];
        for (let at = 0; at < rounds; at += 1) {
          const id = `measure-${name}-${at}`;
          const began = performance.now();
          T.fire("computer:handoff", { id, ...payload });
          handled.push(performance.now() - began);
          await frame();
          painted.push(performance.now() - began);
          T.fire("computer:handoff-closed", { id, decision: "refused" });
          await T.settle(40);
        }
        return {
          handledMedianMs: Math.round(median(handled) * 100) / 100,
          paintedMedianMs: Math.round(median(painted) * 100) / 100,
          paintedP95Ms: Math.round(p95(painted) * 100) / 100,
        };
      };
      await measure("warmup", { reason: "x", timeoutMs: 1000 });
      return {
        plain: await measure("plain", { reason: "휴대폰의 2FA 코드", timeoutMs: 600000 }),
        withLine: await measure("line", card),
      };
    }, { rounds: MEASURE_ROUNDS, card: CODE_CARD });
    numbers.cpuThrottle = Number(process.env.WINDOW_CPU_THROTTLE ?? 1) || 1;
    console.log(`ASK_CARD_NUMBERS ${JSON.stringify(numbers)}`);
    ok("the card timing was taken", Number.isFinite(numbers.plain.paintedMedianMs) && Number.isFinite(numbers.withLine.paintedMedianMs), JSON.stringify(numbers));
  });
}

export async function testAskPopup(browser, origin, ok) {
  await tool(browser, origin, ok);
  await question(browser, origin, ok);
  await computerConfirm(browser, origin, ok);
  await computerHandoff(browser, origin, ok);
  await computerHandoffCode(browser, origin, ok);
  await computerHandoffDocked(browser, origin, ok);
  await computerHandoffDockedKeys(browser, origin, ok);
  await confirm(browser, origin, ok);
  await queue(browser, origin, ok);
  await refused(browser, origin, ok);
  await unreachable(browser, origin, ok);
  await terminalOnly(browser, origin, ok);
  await keyboard(browser, origin, ok);
  await bootRace(browser, origin, ok);
  await floatOverManager(browser, origin, ok);
  await midAnswer(browser, origin, ok);
  await oneKey(browser, origin, ok);
  await identity(browser, origin, ok);
  await languages(browser, origin, ok);
  await computerHandoffCodeLanguages(browser, origin, ok);
  await ink(browser, origin, ok);
  await motion(browser, origin, ok);
  await computerHandoffCodeQuiet(browser, origin, ok);
  await status(browser, origin, ok);
  await askers(browser, origin, ok);
  if (process.env.ASK_CARD_MEASURE === "1") await measureCards(browser, origin, ok);
}
