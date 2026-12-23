/* The view layer, and only that (ADR 0002). Rust owns the grids, the VT state
 * machine, input encoding and the protocol; this file paints what it is sent
 * and reports intent. If logic wants to live here, it belongs in a crate
 * behind a Tauri command instead.
 *
 * Two surfaces paint cells under GridDelta's shift contract
 * (crates/zerocode-pty/src/grid.rs): the stage — the focused lane's real TUI,
 * unwrapped, tmux-style — and the floating shell terminal. The structured
 * channel (zo's SerializableRenderBlock frames) is signals only: row
 * states, the permission modal, status-bar numbers. Unknown frame types flow
 * past silently (제품 원칙 5). */

const { invoke: invokeBackend, Channel: TauriChannel } = window.__TAURI__.core;
const { listen: listenToBackend } = window.__TAURI__.event;

/* Whose hand made a command (t-74927, t-75209). The window runs a person-only
 * command (`PERSON_ONLY_COMMANDS`, self_surface.rs) only when the page says
 * the person made it, so every call says so in `zerocode-hand`. The hand is
 * the flow's, never the page's last input: the person moving elsewhere while
 * an agent's flow awaits gives that flow nothing.
 *
 *  - `person` inside the person's own event — a pointer, a touch, a key or
 *    the text they type, which the browser marks `isTrusted`, what the page
 *    answers it with, and the microtasks it settles (a question's answer) —
 *    made outside a press. A focus, a blur, a change or a submit is trusted
 *    too when the page's own focus() or click() sets it off, so it is the
 *    person's only inside their event, or as a checkbox's change the hand of
 *    the click that flipped it (t-75431), or as a drop-down's change: the
 *    list is the browser's own, and only a pick in it fires one; a handler
 *    that saves on blur carries the hand that wrote what it saves;
 *  - `agent` inside an agent's press in this window (shell-self-act.js), and
 *    for the rest of the flow it started, when the flow carries its hand;
 *  - `none` anywhere else: after an await that left the event behind, a
 *    timer, a backend event. A flow that awaits before its person-only
 *    command carries the hand it started with (`flowHand`); and an event
 *    the page itself sets off in a later step — the text `execCommand`
 *    inserts, which the browser marks trusted whoever asked — is the hand
 *    that step carries (`asHand`, t-75676);
 *  - `program`, asked for by name, for the one road no hand starts and the
 *    window still runs a person-only command on: the update clock's quiet
 *    download.
 *
 * No clock decides, and no input a flow did not start with moves its hand. */
const HAND_HEADER = "zerocode-hand";
const PERSON_MOVES = [
  "pointerdown", "pointerup", "mousedown", "mouseup", "click", "auxclick", "dblclick", "contextmenu",
  "touchstart", "touchend", "keydown", "keyup",
];
let agentPressing = false;
// The hand a step runs under, for the events the page sets off in it
// (`asHand`); `null` outside one.
let carriedHand = null;
// The person's own event the browser is dispatching, if one is: a page's
// `click()` inside it (Enter pressing a button) is still the person's.
let personEvent = null;
// The last click the page saw, whoever made it, with its hand: a checkbox's
// change is fired after that click's dispatch, and answers it.
let lastClick = null;
// A label's own click() forwards a click to its control, and the browser
// marks that click trusted whoever clicked the label (t-75676): it, and the
// change it flips, are the label click's hand. Held until the click() that
// set it off returns.
let labelForward = null;
let forwardedClick = null;

// Before the person's moves are read: a forwarded click is none of theirs.
window.addEventListener("click", (event) => {
  forwardedClick = labelForward?.control === event.target ? { event, hand: labelForward.hand } : null;
  labelForward = null;
  const label = event.target instanceof Element ? event.target.closest("label") : null;
  if (!event.isTrusted && label?.control && !label.control.contains(event.target)) {
    labelForward = { control: label.control, hand: handNow() };
    queueMicrotask(() => { labelForward = null; });
  }
  lastClick = { target: event.target, hand: handNow() };
}, true);
for (const kind of PERSON_MOVES) {
  window.addEventListener(kind, (event) => {
    if (event.isTrusted && !agentPressing && forwardedClick?.event !== event) personEvent = event;
  }, true);
}

/* Whether a trusted event is the person's own move: a pointer, a touch, a
 * key, a paste — the page cannot set one off — or text typed, pasted or
 * dropped (an InputEvent — the input a checkbox's click() fires is a plain
 * Event). */
function personMove(event) {
  return PERSON_MOVES.includes(event.type) || event.type === "paste" || event instanceof InputEvent;
}

/* One key, one press (t-75153, R7b). A held Enter or Space repeats, and each
 * repeat on a focused button, link or box presses it again — as the person's
 * own key. The ask popup has said so since it stood (shell-term.js); every
 * control the keyboard can press says it here. Typing keeps its repeats: a
 * field, an editor and the terminal are not pressed. */
function stopRepeatedPress(event) {
  if (!event.repeat || (event.key !== "Enter" && event.key !== " ")) return false;
  event.preventDefault();
  event.stopPropagation();
  return true;
}

const PRESSED_BY_KEY = 'button, a[href], summary, [role="button"], [role="menuitem"], [role="link"], '
  + 'input[type="button"], input[type="submit"], input[type="reset"], input[type="checkbox"], input[type="radio"]';

function stopRepeatedControlPress(event) {
  if (event.target instanceof Element && event.target.matches(PRESSED_BY_KEY)) stopRepeatedPress(event);
}

window.addEventListener("keydown", stopRepeatedControlPress, true);

/* The hand of the event the page is answering right now. */
function handNow() {
  if (agentPressing) return "agent";
  if (carriedHand !== null) return carriedHand;
  const event = window.event;
  if (!event) return "none";
  if (forwardedClick !== null && forwardedClick.event === event) return forwardedClick.hand;
  if (event.isTrusted && personMove(event)) return "person";
  const flipped = event.target;
  const changed = event.isTrusted && (event.type === "change" || event.type === "input");
  if (changed && flipped instanceof HTMLSelectElement) return "person";
  if (changed && flipped instanceof HTMLInputElement && (flipped.type === "checkbox" || flipped.type === "radio")
    && lastClick?.target === flipped) {
    return lastClick.hand;
  }
  return personEvent !== null && personEvent.eventPhase !== Event.NONE ? "person" : "none";
}

/* The hand of a flow that started with `started` (`handNow()` before its
 * first await), said at one of its later steps: the agent's flow stays the
 * agent's whatever the person pressed meanwhile — a question it opened too;
 * a flow no hand started is the person's when the person's own answer is the
 * event this step answers (the window's close, asked by the backend). */
function flowHand(started) {
  const now = handNow();
  if (started === "agent" || now === "agent") return "agent";
  return now === "person" ? "person" : started;
}

/* `step` runs with `hand` as the hand of every event the page sets off in it
 * (t-75676): a later step of a flow that inserts text by `execCommand` — the
 * paste the person started, or a road no hand did — answers the input event
 * the browser marks trusted with the hand the flow carries, not as the
 * person's typing. */
function asHand(hand, step) {
  const outer = carriedHand;
  carriedHand = hand;
  try {
    return step();
  } finally {
    carriedHand = outer;
  }
}

/* An agent's press: `press` runs as the agent's, and the flow it starts
 * carries that hand. */
function asAgentPress(press) {
  agentPressing = true;
  try {
    return press();
  } finally {
    agentPressing = false;
  }
}

/* A form whose submission runs a command that is the person's alone reads the
 * hand at the press — its button's click, or Enter in one of its one-line
 * fields — and never in `submit`. The browser submits as the press's default
 * action, after the press has been dispatched, and a hand read there is
 * nobody's (`handNow`): the window would refuse the person's own press. So
 * `submit` only keeps the page where it is, and `send(hand)` runs once for a
 * press that would have submitted a form the browser finds valid — not while
 * its button is switched off, as the browser's own submission is not. Enter
 * while an input method is composing confirms the composition, as it always
 * did; an Enter this handler leaves alone (a box, a list, a field that took
 * the key for itself) goes the browser's way, whose press of the form's
 * button is the click read here. */
function submitByPress(form, button, send) {
  const press = (event) => {
    event.preventDefault();
    if (!button.disabled && form.reportValidity()) send(handNow());
  };
  form.addEventListener("submit", (event) => event.preventDefault());
  button.addEventListener("click", press);
  form.addEventListener("keydown", (event) => {
    if (event.key !== "Enter" || event.defaultPrevented || event.isComposing || event.keyCode === 229) return;
    const field = event.target;
    if (!(field instanceof HTMLInputElement) || field.type === "checkbox" || field.type === "radio") return;
    // One key, one press: a held Enter sends once (`stopRepeatedPress`).
    if (event.repeat) event.preventDefault();
    else press(event);
  });
}

/* Tauri's `invoke`, saying whose hand made the call: `options.hand` when the
 * caller carries a flow's hand or names the `program` road, the event the
 * page is answering otherwise. */
const invoke = (command, args, options) => {
  const { hand = handNow(), ...rest } = options ?? {};
  return invokeBackend(command, args, { ...rest, headers: { ...rest.headers, [HAND_HEADER]: hand } });
};

/* The backend event this window is answering right now, by name — what the
 * black box says moved the stage when a program did (t-69526: a worker's pane
 * came in front at 19:46:01 and the log could not say by which road). A
 * handler's synchronous half is covered by `listen`. What runs after an
 * `await` is covered only where it names its event again through
 * `answeringBackendEvent`, or a run of typing reads that move as nobody's and
 * follows it (t-97132). Two halves do: the placement seat's split of a
 * summoned worker (`term:worker`), and a bell's road into another checkout
 * (`notify:activate`) — the stage's first step into that checkout
 * (`activateWorktree`'s `answering`, t-97449) and the bell's last move to its
 * pane. Whatever a checkout's restore moves after its own reads is not. */
let backendEventNow = "";

function answeringBackendEvent(name, answer) {
  const outer = backendEventNow;
  backendEventNow = name;
  try {
    return answer();
  } finally {
    backendEventNow = outer;
  }
}

const listen = (name, handler, options) =>
  listenToBackend(name, (event) => answeringBackendEvent(name, () => handler(event)), options);
const TERMINAL_CLIPBOARD_WRITE_EVENT = "terminal:clipboard-write";

/* ---- 웹뷰 오류의 착륙장 (1-fm) ----
 *
 * A release webview has no console anybody can read, so a thrown listener
 * dies in silence and the symptom arrives as "안 보임" with nothing to hold
 * it to. Every uncaught error and rejection lands in the backend's own log
 * file instead (`note_webview_error`). Registered FIRST, before anything
 * that could throw at module scope — the crash this exists to catch is
 * exactly the one that would stop a later registration from running. */
for (const { kind, read } of [
  { kind: "error", read: (event) => `${event.message} @ ${event.filename}:${event.lineno}` },
  {
    kind: "unhandledrejection",
    read: (event) => String(event.reason?.stack ?? event.reason ?? "rejection"),
  },
]) {
  window.addEventListener(kind, (event) => {
    invoke("note_webview_error", { text: kind + ": " + read(event) }).catch(() => {});
  });
}

/* ---- 타이틀바가 손잡이다 ----
 *
 * `data-tauri-drag-region` 속성은 마크업에 있지만(1-dq) 실기기에서 조용히
 * 듣지 않았다 — 속성 방식은 웹뷰 내장 스크립트가 정확히 그 요소를 밟는
 * mousedown에만 반응하고, 실패해도 아무 말이 없다. 그래서 창을 끄는 일은
 * 여기서 직접 말한다: 왼쪽 버튼이 타이틀바의 드래그 표면을 누르면
 * `start_dragging`, 두 번이면 최대화 토글. 탭·버튼 같은 대화형 자식은
 * 제외 — 그 위의 누름은 그 컨트롤의 것이다.
 */
/* 왜 `event.detail`이 아닌가: `start_dragging`이 창을 넘기면 OS가 드래그를
 * 가져가고, 그 드래그의 mouseup은 이 웹뷰에 **영영 도착하지 않는다**. 그러면
 * WebKit의 클릭 카운터는 다음 누름을 더블클릭의 둘째 타로 세고, 두 번째
 * 드래그 시도가 전부 최대화 분기로 빠진다 — "처음엔 되는데 그다음부터 안
 * 된다"가 정확히 이것이다. 시계는 우리가 직접 찬다.
 *
 * 표식도 우리 것이다(`data-drag-surface`): `data-tauri-drag-region`은 웹뷰
 * 내장 핸들러도 듣는 이름이라, 실기기에서 그쪽이 간헐적으로 살아나면 같은
 * 제스처의 주인이 둘이 된다. 캡처 단계에서 듣는 이유도 같다 — 자식의
 * stopPropagation이 손잡이를 가릴 수 없어야 한다. */
/* The tab strip no longer drags the window. Keep the miss margin for the
 * controls still in the titlebar: if a near miss starts an OS drag, the
 * webview loses the mouseup and a quick retry can maximize the window. */
const GRIP_MISS_SLOP = 8;
function pressBesideControl(grip, x, y) {
  const titlebar = grip.closest("#titlebar");
  if (!titlebar) return null;
  // In 「집중 보기」 the tabs stand over the title bar.
  const lifted = document.querySelectorAll("[data-focus-layout] #tabstrip :is(button, [role=\"tab\"])");
  for (const child of [...titlebar.querySelectorAll("button, [role=\"tab\"], input, select, a"), ...lifted]) {
    const box = child.getBoundingClientRect();
    if (!box.width || !box.height) continue;
    if (
      x >= box.left - GRIP_MISS_SLOP && x <= box.right + GRIP_MISS_SLOP
      && y >= box.top - GRIP_MISS_SLOP && y <= box.bottom + GRIP_MISS_SLOP
    ) return child;
  }
  return null;
}
let gripPressedAt = 0;
document.addEventListener(
  "mousedown",
  (event) => {
    if (event.button !== 0) return;
    const grip = event.target.closest?.("[data-drag-surface]");
    if (!grip) return;
    if (event.target.closest("button, [role=\"tab\"], input, select, a")) return;
    const beside = pressBesideControl(grip, event.clientX, event.clientY);
    if (beside) {
      void invoke("log_window_error", {
        message: `titlebar: bare press ${event.clientX},${event.clientY} beside `
          + `${beside.tagName.toLowerCase()}${beside.classList[0] ? `.${beside.classList[0]}` : ""}`
          + " — kept from drag",
      }).catch(() => {});
      return;
    }
    const now = Date.now();
    const again = now - gripPressedAt < 350;
    gripPressedAt = again ? 0 : now;
    const door = again ? "plugin:window|internal_toggle_maximize" : "plugin:window|start_dragging";
    void invoke(door).catch((error) => {
      // 조용한 실패가 이 손잡이의 원죄였다 — 안 되면 왜 안 되는지 남긴다.
      console.error(`titlebar ${again ? "maximize" : "drag"} failed`, error);
    });
  },
  true,
);


/* The boot timeline's page side (t-20078): the backend keeps the clock, the
 * page says when it reached each of its own phases. Fire and forget — a
 * measurement must never be the thing that holds the boot, and a harness
 * whose `invoke` knows no such command must not be thrown by it. The names
 * are the backend's `Phase::FROM_PAGE` keys, pinned by a unit test there. */
function markBootPhase(phase) {
  try {
    void Promise.resolve(invoke("boot_phase", { phase })).catch(() => {});
  } catch {
    // Measuring never fails the boot.
  }
}

const el = (id) => document.getElementById(id);

/* 이 창의 라벨 — 백엔드가 이 창 앞으로 부치는 이름의 절반.
 *
 * 터미널 프레임을 당기러 오라는 알림은 `term:dirty:<label>`로 온다. 이벤트
 * 이름에 라벨이 들어가는 것은 Tauri가 **이름별 리스너 맵을 먼저 보고** 그 이름을
 * 듣지 않는 웹뷰는 아예 건너뛰기 때문이다(`emit_js_filter`) — `listen`이
 * `EventTarget::Any`로 등록되는 이상 `emit_to`의 필터로는 좁힐 수 없는 일을,
 * 이름이 대신 한다.
 *
 * **창이 아니라 웹뷰의 라벨이다.** Tauri는 둘을 따로 심고(`currentWindow`,
 * `currentWebview`), 이름을 거르는 쪽은 웹뷰 라벨로 키를 단다 —
 * `emit_js_filter`가 보는 것은 `js_listeners[webview.label()]`이고,
 * `set_watched_terms`·`term_pull`이 독자로 적는 것도 `webview.label()`이다. 지금
 * 이 앱의 모든 창은 `WebviewWindowBuilder`가 만들어 둘이 같은 글자지만, 한 창에
 * 웹뷰가 둘인 날이 오면 창 라벨로 부친 알림은 아무도 듣지 않는 이름으로 나가고 —
 * 조용하던 화면이 영영 깨어나지 않는, 이 파일이 막으려는 바로 그 고장이 된다.
 *
 * Tauri가 부팅 스크립트에 심어 주는 값이므로 여기서 한 번만 읽는다. 없으면
 * `main`: 이 창이 하나뿐인 것이 이 앱의 보통이다. 틀렸을 때의 벌은 알림을 놓치는
 * 것이다 — 선언 뒤의 당김과 흐르는 화면의 박자 당김은 알림 없이도 오지만, 조용한
 * 화면은 깨어날 이름을 잃는다. 그래서 읽는 곳은 Tauri 자신의 메타데이터뿐이다. */
const WINDOW_LABEL =
  window.__TAURI_INTERNALS__?.metadata?.currentWebview?.label
  ?? window.__TAURI_INTERNALS__?.metadata?.currentWindow?.label
  ?? "main";


/* ---- 이 웹뷰가 무엇인가 ----
 *
 * 이 파일은 두 창에서 돈다. 메인 창과, 보드 하나만 담은 팝아웃 창
 * (`open_board_popout`, crates/zerocode-shell/src/main.rs). 두 창은 **같은
 * 문서와 같은 스크립트**를 싣고 질의 문자열로만 갈린다.
 *
 * 두 번째 파일을 만들지 않는 이유는 절약이 아니라 정확성이다. 카드 렌더러를
 * 복사하면 그 순간부터 두 보드는 서로 다르게 자라고, 어느 쪽이 맞는지 아무도
 * 모르게 된다. Orca도 같은 `AgentKanbanBoard`를 인-윈도우와 팝아웃 양쪽에서
 * 쓴다(스펙 §4d) — 다른 것은 기본 핸들러뿐이다. 여기서도 같다: 갈라지는 곳은
 * 부트 하나(`bootPopout`)와, 카드가 눌렀을 때 어디로 가느냐 둘뿐이다. */
const isPopout = new URLSearchParams(window.location.search).get("surface") === "popout";
// 선택자 하나로 크롬 전체를 접기 위해, 무엇보다 먼저 문서에 적는다 — 팝아웃이
// 사이드바를 한 프레임 그렸다가 지우는 것은 창이 자기를 고치는 모습이다.
if (isPopout) document.documentElement.dataset.surface = "popout";

/* The canonical `mod` key follows the operating system.
 *
 * Keep the platform decision in one place. On Apple keyboards `mod` is
 * Command; on Windows (and the other desktop targets) it is Control. Reading
 * the browser's platform is the only synchronous fact available before the
 * first shortcut can be pressed, and both WebKit and Chromium expose it in a
 * desktop webview. `userAgentData` is preferred where Chromium provides it;
 * `platform` keeps WebKit and older webviews on the same path. */
const reportedPlatform = navigator.userAgentData?.platform || navigator.platform || "";
const usesCommandModifier = /^(mac|iphone|ipad|ipod)/i.test(reportedPlatform);
const usesWindowsPlatform = /^win/i.test(reportedPlatform);
const usesLinuxPlatform = /^linux/i.test(reportedPlatform);

function hasPrimaryModifier(event) {
  return usesCommandModifier ? event.metaKey : event.ctrlKey;
}

function primaryModifierLabel() {
  return usesCommandModifier ? "⌘" : "Ctrl";
}

/* A default binding the original ships on macOS and NOWHERE ELSE.
 *
 * `platformBindings` in the original takes a table per platform, and one entry
 * uses it to say something this window has to say too — its own comment, at
 * `shared/keybindings.ts:551-553`: "macOS only — Windows Ctrl+Alt is AltGr and
 * Linux Ctrl+Alt+T is the desktop 'open terminal', so no safe default there."
 * Binding it anyway on those two would swallow a chord the platform already
 * owns, which is worse than shipping the command unbound: the palette still
 * reaches it, and the keybinding pane still lets somebody choose their own.
 *
 * `null` rather than `[]` because that is the spelling `chordsFor` and the
 * backend's registry already agree on for "no default". */
function darwinOnly(chord) {
  return usesCommandModifier ? chord : null;
}

/* Anything this window throws, said out loud on the process's own stderr.
 *
 * A webview that dies during boot dies quietly — the window is up, the panels
 * are drawn, and nothing on screen explains why the stage never filled. It is
 * the hardest class of bug to see from outside, so the window stops keeping
 * it to itself. */
function describeWindowFault(event) {
  if (event.reason !== undefined) return `unhandled rejection: ${event.reason}`;
  return `${event.message} (${event.filename}:${event.lineno})`;
}

/* The one door from this window's scripts into the backend's window log
 * (`log_window_error`) for anything that says itself "a fault": the uncaught
 * errors and rejections below, and the Korean-input husk (`shell-input.js`).
 *
 * Two rules live here and nowhere else.
 *
 * A report is a request, and the backend may refuse it — it refuses every
 * command of a webview it does not know — so the report's own rejection is
 * taken here. An uncaught one is a fault, which is reported, which is refused,
 * which is a fault again: a request chain for as long as the page lives, one
 * chain for every fault the page's boot throws. The 7.4 s hang of 2026-10-01
 * 17:28 ended with the thumbnail of this window's own page, taken in the
 * artifact gallery's hidden pane, a webview the backend does not know
 * (`tools/ipc-road`, its `storm` page: such a page asks about ten thousand
 * times a second).
 *
 * And a fault that repeats every frame (a listener that throws on each
 * mousemove) must not be one request and one log line every frame. Ten at once
 * cover a boot's cascade; one more a second keeps a recurring fault in the log
 * for as long as it recurs, at a thousandth of that rate; what was held back is
 * counted and said with the next report that goes. */
const FAULT_REPORT_BURST = 10;
const FAULT_REPORT_REFILL_MS = 1000;
let faultReportAllowance = FAULT_REPORT_BURST;
let faultReportRefilledAt = performance.now();
let faultReportsHeldBack = 0;

function tellWindowLog(message) {
  const earned = Math.floor((performance.now() - faultReportRefilledAt) / FAULT_REPORT_REFILL_MS);
  if (earned > 0) {
    faultReportAllowance = Math.min(FAULT_REPORT_BURST, faultReportAllowance + earned);
    faultReportRefilledAt += earned * FAULT_REPORT_REFILL_MS;
  }
  if (faultReportAllowance === 0) {
    faultReportsHeldBack += 1;
    return;
  }
  faultReportAllowance -= 1;
  const heldBack = faultReportsHeldBack;
  faultReportsHeldBack = 0;
  try {
    window.__TAURI__.core
      .invoke("log_window_error", {
        message: heldBack > 0 ? `${message} (+${heldBack} like it not reported)` : message,
      })
      .catch(() => {});
  } catch {
    // Reporting must never be the thing that fails.
  }
}

function reportWindowFault(event) {
  tellWindowLog(describeWindowFault(event));
}

for (const fault of ["error", "unhandledrejection"]) {
  window.addEventListener(fault, reportWindowFault);
}

/* Whether nobody can see the window — both spellings of it: `hidden` is the
 * boolean, and `visibilityState` is what a window that was never shown reports
 * first. The one answer for every beat (`idlePoller`) and for a read that
 * waits until the window is seen again (`pollHelperPages`). */
function windowAway() {
  return document.hidden || document.visibilityState !== "visible";
}
/* One idle-aware poller for every background beat this window keeps.
 *
 * A poller has a target — something on screen worth ticking for — and it
 * runs only while the window is visible and that target exists: the beat
 * stops when the last target goes and starts again when one appears, so an
 * empty or hidden window pays no timer round trip at all. Every beat used to
 * spell this out for itself (stop when nothing is there, guard on
 * `document.hidden`, re-check inside the tick, listen for visibility) — eight
 * copies of one rule is how the ninth forgets a clause. `sync()` is the only
 * verb: call it wherever the target set may have changed, and the poller
 * settles itself. `onResume` runs once when the window comes back with a
 * target standing, for the beats that owe an immediate look after an absence. */
function idlePoller({ wanted, every, tick, onResume }) {
  let handle = null;
  const away = windowAway;
  const stop = () => {
    if (handle === null) return;
    clearInterval(handle);
    handle = null;
  };
  const sync = () => {
    if (away() || !wanted()) {
      stop();
      return;
    }
    if (handle !== null) return;
    handle = window.setInterval(() => {
      if (away() || !wanted()) {
        stop();
        return;
      }
      tick();
    }, every);
  };
  document.addEventListener("visibilitychange", () => {
    sync();
    if (!away() && wanted()) onResume?.();
  });
  return { sync };
}

const dynamicScriptLoads = new Map();
let vendorCm6Failed = false;
let vendorThreeFailed = false;

function loadDynamicScript(src, isReady, label = "expected readiness") {
  if (isReady()) return Promise.resolve();
  let pending = dynamicScriptLoads.get(src);
  if (pending) return pending;
  pending = new Promise((resolve, reject) => {
    const script = document.createElement("script");
    script.src = src;
    script.onload = () => {
      if (isReady()) {
        resolve();
      } else {
        dynamicScriptLoads.delete(src);
        reject(new Error(`${src} loaded without ${label}`));
      }
    };
    script.onerror = () => {
      dynamicScriptLoads.delete(src);
      reject(new Error(`failed to load ${src}`));
    };
    document.head.appendChild(script);
  });
  dynamicScriptLoads.set(src, pending);
  return pending;
}

function loadVendorScript(src, globalName) {
  return loadDynamicScript(
    src,
    () => typeof window[globalName] === "object" && window[globalName] !== null,
    `window.${globalName}`,
  ).then(() => window[globalName]);
}

function ensureVendorCm6() {
  return loadVendorScript("./vendor/cm6.js", "CM6").catch((error) => {
    vendorCm6Failed = true;
    throw error;
  });
}

function ensureVendorThree() {
  return loadVendorScript("./vendor/three.js", "THREE").catch((error) => {
    vendorThreeFailed = true;
    throw error;
  });
}

function loadShellScript(src, isReady) {
  return loadDynamicScript(src, isReady);
}

// The ordinary text path loads neither the renderer nor its dependencies.
function loadAnswerMedia() {
  return loadShellScript("./shell-answer-media.js", () => typeof answerMedia !== "undefined")
    .then(() => answerMedia.ready);
}

function loadFocusLayout() {
  return loadShellScript("./shell-focus-layout.js", () => typeof focusLayout !== "undefined")
    .then(() => focusLayout.ready);
}

// A conversation's code in colour: the editor's table, and what reads with it.
function ensureCodeColours() {
  return Promise.all([
    ensureVendorCm6(),
    loadShellScript("./shell-code-colours.js", () => typeof stepCodeJob === "function"),
  ]);
}

function ensureKnowledge3d() {
  return loadShellScript("./shell-knowledge-3d.js", () => typeof makeKnowledgeGlPainter === "function");
}

function ensureKnowledgeSupply() {
  return loadShellScript("./shell-knowledge-supply.js", () => typeof knowledgeSupplyView === "function");
}

function ensureKnowledgeReading() {
  return loadShellScript("./shell-knowledge-reading.js", () => typeof knowledgeReadingPaint === "function");
}

function ensureKnowledgeUniverse() {
  return loadShellScript("./shell-knowledge-universe.js", () => typeof paintKnowledgeUniverse === "function");
}

function ensureBoardOrbit() {
  return loadShellScript("./shell-board-orbit.js", () => typeof paintAgentOrbit === "function");
}

function ensureRemoteLink() {
  return loadShellScript("./shell-remote-link.js", () => typeof remoteLinkRead === "function");
}

const tabstrip = el("tabstrip");
const stage = el("stage");
const placeholder = el("placeholder");
const termFloat = el("term-float");
const keySink = el("key-sink");
const fileTree = el("file-tree");
const askScrim = el("ask-scrim");

