/* The phone app: one list of this window's agents, and a way to be told.
 *
 * Plain DOM and fetch, no framework and no window internals: the same files
 * also sit inside the installed app (mobile/). In a browser the device token
 * lives in this origin's localStorage; a 401 forgets it and shows pairing
 * again. In the app the native side holds the token and the road to the PC,
 * and this page asks through its channel. */
(() => {
  "use strict";

  const { language, phoneT } = self.PHONE_I18N;
  const TOKEN_KEY = "zerocode.phone.token";
  const POLL_MS = 5000;
  /* The longest instruction the PC takes, in UTF-8 bytes; an assistant
   * binding may name its own (`maxTextBytes`). */
  const INSTRUCT_BYTES = 1000;
  /* What an instruction may not hold: C0 and C1 controls (a line break among
   * them), the line and paragraph separators and the bidi overrides. */
  const CONTROL = /[\u0000-\u001f\u007f-\u009f\u2028\u2029\u202a-\u202e\u2066-\u2069]/u;
  /* How long a request through the app waits for its reply: past the PC's own
   * longest hold — an instruction waits on its delivery, well under a minute. */
  const APP_REPLY_MS = 60_000;
  /* How long the app's page waits for its PC before it asks for the list:
   * the app answers that one itself while the PC is out of reach. */
  const PC_WAIT_MS = 1000;
  const lang = language(navigator.languages?.length ? navigator.languages : [navigator.language]);
  const t = (key, vars) => phoneT(lang, key, vars);
  const el = (id) => document.getElementById(id);

  /* The installed app opens these files from its own bundle, already paired,
   * and sets one channel, `ZeroIDEApp`, before this script runs. Only a page
   * of its own — a local file, a data document or about:blank, and never one
   * over http(s), the PC's included — takes that road. */
  function appBridge() {
    const local = location.protocol === "file:" || location.protocol === "data:" || location.href === "about:blank";
    const channel = self.ZeroIDEApp;
    return local && self === self.top && typeof channel?.postMessage === "function" ? channel : null;
  }
  const bridge = appBridge();
  const supportsWork = (board) => board?.workVersion === 2;

  let vapidKey = null;
  let pollTimer = null;
  let lastPanes = null;
  /* A pairing is one session: a reply asked under an earlier one — a late
   * list, a late 401 — changes nothing. Lists are numbered as they are asked,
   * and one older than the list on screen is dropped too. */
  let session = 0;
  let listsAsked = 0;
  let listShown = 0;
  /* What the rows on screen were drawn from, less the clock. */
  let drawn = "";
  /* The row a tapped notice points at, until the next list read in this
   * pairing is drawn. */
  let wanted = null;
  const drafts = new Map();
  /* The question each pane's answer was taken for: it stays closed until a
   * list shows that pane on another question or none. */
  const answered = new Map();
  /* What a phone allowed to instruct is writing to each agent, by pane, for
   * the key the list gave that row: in memory alone, never stored or logged,
   * and gone with the seat, the permission or the pairing. */
  const orders = new Map();
  /* A draft whose row the last list showed with no key, or not at all — as
   * the PC does while it passes an instruction on — with words, a send or
   * the PC's reply to one: out of sight, in memory alone, until a list shows
   * the row on the same seat again. */
  const paused = new Map();
  /* The stop for the PC's Computer Use, one request at a time. */
  let stop = { sending: false, note: "", at: 0 };
  // The stop note the person put away; a later stop shows again.
  let stopSeen = -1;
  /* One pairing request at a time, and what the PC's refusals of it say. */
  let pairing = false;
  const PAIR_REFUSALS = new Map([
    ["owner", "pair.owner"],
    ["code", "pair.code_wrong"],
    ["pair-denied", "pair.denied"],
    ["pair-expired", "pair.expired"],
    ["pair-pending", "pair.pending"],
  ]);
  /* Whether the last list let this phone instruct, and whether a later list
   * of the same pairing took that away. */
  let instructing = false;
  let revoked = false;

  function readToken() {
    try { return localStorage.getItem(TOKEN_KEY); } catch { return null; }
  }
  function writeToken(token) {
    if (bridge) {
      // The app's token is native and this page stores nothing: a 401 ends
      // the pairing the app made, and the app pairs again on its own screen.
      appPaired = false;
    } else {
      try {
        if (token) localStorage.setItem(TOKEN_KEY, token);
        else localStorage.removeItem(TOKEN_KEY);
      } catch { /* private mode: the session keeps it in memory below */ }
      memoryToken = token;
    }
    session += 1;
    wanted = null;
  }
  let memoryToken = bridge ? null : readToken();
  let appPaired = bridge !== null;
  /* Whether this page reads the PC: on its own token, or on the app's pairing. */
  const linked = () => (bridge ? appPaired : !!memoryToken);

  function applyTheme() {
    const light = matchMedia("(prefers-color-scheme: light)").matches;
    document.documentElement.dataset.theme = light ? "light" : "dark";
  }

  function applyWords() {
    document.documentElement.lang = lang;
    for (const node of document.querySelectorAll("[data-i18n]")) {
      node.textContent = t(node.dataset.i18n);
    }
  }

  async function api(method, path, body) {
    if (bridge) return appApi(method, path, body);
    const headers = { Accept: "application/json" };
    if (memoryToken) headers.Authorization = `Bearer ${memoryToken}`;
    if (body !== undefined) headers["Content-Type"] = "application/json";
    const response = await fetch(path, {
      method,
      headers,
      body: body === undefined ? undefined : JSON.stringify(body),
      cache: "no-store",
      credentials: "omit",
    });
    let value = null;
    try { value = await response.json(); } catch { value = null; }
    return { status: response.status, value };
  }

  /* One request through the app: `{id, method, path, body}` as JSON text,
   * and one `zeroideReply(id, status, value)` back with the PC's decoded
   * JSON, or status 0 and null when the PC was not reached. The native side
   * adds the token and sends nothing again; a reply that never comes ends the
   * request as one unheard, and a reply for no request waiting is dropped. */
  const appWaiting = new Map();
  let appAsked = 0;

  function appApi(method, path, body, preview) {
    return new Promise((resolve) => {
      const id = ++appAsked;
      // A link waits on the person's choice in the app's own dialog, and the app
      // bounds the launch itself and always answers: no deadline here may end that
      // consent early and leave an error on screen after the person cancels.
      const reviewing = (method === "DEVICE" && (path === "openLink" || path === "pickDocument")) ||
        (method === "POST" && path === "/api/assistant" && body?.action === "appSearch");
      const timer = reviewing ? null : setTimeout(() => appSettle(id, 0, null), APP_REPLY_MS);
      appWaiting.set(id, { resolve, preview, timer });
      try {
        bridge.postMessage(JSON.stringify({ id, method, path, body: body ?? null }));
      } catch {
        appSettle(id, 0, null);
      }
    });
  }

  function appSettle(id, status, value) {
    const waiting = appWaiting.get(id);
    if (!waiting) return;
    // The installed app may preview words while a local listen is pending.
    // Keep its original timeout and deliver only the final answer to await.
    if (status === 102 && waiting.preview) {
      if (typeof value?.partial === "string") waiting.preview(value.partial);
      return;
    }
    appWaiting.delete(id);
    clearTimeout(waiting.timer);
    waiting.resolve({ status, value });
  }

  if (bridge) {
    Object.defineProperty(self, "zeroideReply", {
      value: (id, status, value) => {
        if (!Number.isSafeInteger(id) || id < 1) return;
        const heard = Number.isInteger(status) && status >= 100 && status <= 599;
        appSettle(id, heard ? status : 0, heard ? value ?? null : null);
      },
    });
  }

  function show(id, visible) {
    el(id).hidden = !visible;
  }

  function say(id, words) {
    const node = el(id);
    node.textContent = words ?? "";
    node.hidden = !words;
  }

  /* ---- pairing ---------------------------------------------------------- */

  function phoneName() {
    const agent = navigator.userAgent || "";
    if (/iPad/.test(agent)) return "iPad";
    if (/iPhone/.test(agent)) return "iPhone";
    if (/Android/.test(agent)) return "Android";
    return "Phone";
  }

  /* The six digits one pairing request shows here and hands the PC, whose
   * question shows them again: the person allows the phone there only when
   * both screens show the same number. Drawn anew for each request, kept
   * nowhere and proving nothing alone — the PC's allow is the decision. */
  function matchNumber() {
    const drawn = new Uint32Array(1);
    // 4,294,000,000 is the last multiple of a million under 2^32: a draw at or
    // above it is drawn again, so no number comes up more often than another.
    do crypto.getRandomValues(drawn); while (drawn[0] >= 4_294_000_000);
    return String(drawn[0] % 1_000_000).padStart(6, "0");
  }

  /* The number's own lines on the pairing card, under the wait. */
  function buildMatch() {
    const part = document.createElement("div");
    part.className = "phone-form";
    part.id = "phone-pair-match";
    part.hidden = true;
    part.setAttribute("role", "group");
    part.setAttribute("aria-labelledby", "phone-pair-match-label");
    const label = document.createElement("span");
    label.className = "phone-label";
    label.id = "phone-pair-match-label";
    label.dataset.i18n = "pair.match";
    const digits = document.createElement("p");
    digits.className = "phone-title";
    digits.id = "phone-pair-match-code";
    const help = document.createElement("p");
    help.className = "phone-note";
    help.dataset.i18n = "pair.matchHelp";
    part.append(label, digits, help);
    el("phone-pair-wait").after(part);
  }

  function showMatch(number) {
    el("phone-pair-match-code").textContent = number;
    show("phone-pair-match", !!number);
  }

  async function pair(code) {
    if (pairing || bridge) return;
    pairing = true;
    const submit = el("phone-pair-submit");
    submit.disabled = true;
    submit.textContent = t("pair.working");
    say("phone-pair-error", "");
    // A PC on its own TLS road holds the request until the person there
    // answers, for 60 seconds at most; nothing goes again meanwhile.
    say("phone-pair-wait", t("pair.wait"));
    const matchCode = matchNumber();
    showMatch(matchCode);
    try {
      const { status, value } = await api("POST", "/api/pair", {
        code: String(code).trim().toUpperCase(),
        name: phoneName(),
        matchCode,
      });
      showMatch("");
      if (status === 200 && value?.token) {
        writeToken(value.token);
        vapidKey = value.vapidPublicKey ?? null;
        history.replaceState(null, "", "/");
        await start();
        return;
      }
      const reason = value?.error;
      say("phone-pair-error", t(PAIR_REFUSALS.get(reason)
        ?? (status === 410 || reason === "burned" ? "pair.code_gone" : "pair.failed")));
    } catch {
      say("phone-pair-error", t("pair.failed"));
    } finally {
      pairing = false;
      say("phone-pair-wait", "");
      showMatch("");
      submit.disabled = false;
      submit.textContent = t("pair.submit");
    }
  }

  function showPairing() {
    stopPolling();
    clearList();
    show("phone-list", false);
    show("phone-notify", false);
    show("phone-install", false);
    // The app pairs on its own native screen, never on this page.
    show("phone-pair", !bridge);
    el("phone-machine").textContent = "";
  }

  /* A list belongs to the pairing it was read under: the next pairing starts
   * from nothing, not from this one's rows, drafts or update time. */
  function clearList() {
    work.reset();
    lastPanes = null;
    drawn = "";
    drafts.clear();
    answered.clear();
    orders.clear();
    paused.clear();
    stop = { sending: false, note: "", at: 0 };
    instructing = false;
    revoked = false;
    paintStop(false);
    el("phone-groups").replaceChildren();
    el("phone-updated").textContent = "";
    show("phone-list-empty", false);
    say("phone-list-error", "");
  }

  /* ---- notifications ---------------------------------------------------- */

  const standalone = () => navigator.standalone === true
    || matchMedia("(display-mode: standalone)").matches;
  const isIos = () => /iPhone|iPad|iPod/.test(navigator.userAgent || "");
  const pushSupported = () => "serviceWorker" in navigator && "PushManager" in self
    && "Notification" in self;

  function keyBytes(base64url) {
    const padded = base64url.replace(/-/g, "+").replace(/_/g, "/")
      + "===".slice((base64url.length + 3) % 4);
    return Uint8Array.from(atob(padded), (char) => char.charCodeAt(0));
  }

  async function subscribe() {
    if (!vapidKey) return false;
    const registration = await navigator.serviceWorker.ready;
    let subscription = await registration.pushManager.getSubscription();
    if (!subscription) {
      subscription = await registration.pushManager.subscribe({
        userVisibleOnly: true,
        applicationServerKey: keyBytes(vapidKey),
      });
    }
    const asked = session;
    const { status } = await api("POST", "/api/push/subscribe", subscription.toJSON());
    if (asked !== session) return false;
    if (status === 401) {
      writeToken(null);
      showPairing();
      return false;
    }
    return status === 200;
  }

  async function paintNotify() {
    show("phone-notify", true);
    const button = el("phone-notify-enable");
    if (!pushSupported()) {
      show("phone-install", isIos() && !standalone());
      button.hidden = true;
      say("phone-notify-state", isIos() && !standalone() ? "" : t("notify.unsupported"));
      return;
    }
    show("phone-install", false);
    if (Notification.permission === "denied") {
      button.hidden = true;
      say("phone-notify-state", t("notify.denied"));
      return;
    }
    if (Notification.permission === "granted") {
      button.hidden = true;
      const asked = session;
      const ok = await subscribe().catch(() => false);
      if (asked !== session) return;
      say("phone-notify-state", ok ? t("notify.on") : t("list.offline"));
      return;
    }
    button.hidden = false;
    say("phone-notify-state", "");
  }

  async function enableNotifications() {
    const button = el("phone-notify-enable");
    button.disabled = true;
    try {
      await Notification.requestPermission();
    } finally {
      button.disabled = false;
    }
    await paintNotify();
  }

  /* ---- the list --------------------------------------------------------- */

  function ago(sinceMs, nowMs) {
    if (!sinceMs) return "";
    const minutes = Math.max(0, Math.floor((nowMs - sinceMs) / 60000));
    if (minutes < 1) return t("time.now");
    if (minutes < 60) return t("time.minutes", { n: minutes });
    const hours = Math.floor(minutes / 60);
    if (hours < 24) return t("time.hours", { n: hours });
    return t("time.days", { n: Math.floor(hours / 24) });
  }

  function rowSub(pane, nowMs) {
    const words = [pane.agent];
    if (pane.waiting) words.push(t(`wait.${pane.waiting}`));
    const when = ago(pane.sinceMs, nowMs);
    if (when) words.push(when);
    return words.filter(Boolean).join(" · ");
  }

  function row(pane, nowMs, view) {
    const item = document.createElement("li");
    item.className = "phone-row";
    item.dataset.group = pane.group;
    item.dataset.paneId = pane.id;
    const mark = document.createElement("span");
    mark.className = "phone-dot";
    mark.setAttribute("aria-hidden", "true");
    const text = document.createElement("div");
    text.className = "phone-row-text";
    const title = document.createElement("p");
    title.className = "phone-row-title";
    title.id = `phone-title-${pane.id}`;
    title.textContent = pane.task ? `${pane.name} · ${pane.task}` : pane.name;
    const sub = document.createElement("p");
    sub.className = "phone-row-sub";
    sub.textContent = rowSub(pane, nowMs);
    text.append(title, sub);
    if (view.canAnswer && pane.group === "attention" && drafts.has(pane.id)) {
      text.append(questionCard(pane));
    }
    if (orders.has(pane.id)) text.append(orderPart(pane, view.targets));
    item.append(mark, text);
    return item;
  }

  function hasDraftAnswer(draft) {
    return draft.selections.some((sel) => sel.indices.length > 0 || sel.other.trim().length > 0);
  }

  const questionOf = (pane) => pane.review?.request ?? pane.question;
  const answerDraft = (q) => ({
    questionId: q.questionId,
    selections: q.questions.map(() => ({ indices: [], other: "" })),
    submitting: false,
    error: "",
  });

  function syncDrafts(answer) {
    if (!answer?.canAnswer) {
      drafts.clear();
      return;
    }
    const panes = Array.isArray(answer.panes) ? answer.panes : [];
    const active = new Set();
    for (const pane of panes) {
      const q = questionOf(pane);
      if (pane.group !== "attention" || !q || !Array.isArray(q.questions) || !q.questions.length) {
        continue;
      }
      if (answered.get(pane.id) === q.questionId) continue;
      active.add(pane.id);
      const held = drafts.get(pane.id);
      if (!held || held.questionId !== q.questionId) {
        drafts.set(pane.id, answerDraft(q));
      }
    }
    for (const id of drafts.keys()) {
      if (!active.has(id)) drafts.delete(id);
    }
    for (const [id, questionId] of answered) {
      if (!panes.some((pane) => pane.id === id && questionOf(pane)?.questionId === questionId)) answered.delete(id);
    }
  }

  /* The row whose answer box holds the focus, while its question stands, or
   * whose instruction holds it anywhere, while its key stands. */
  function typingRow() {
    const active = document.activeElement;
    const order = active?.closest?.(".phone-order");
    if (order) {
      return orders.get(order.dataset.paneId)?.seat === order.dataset.seat ? order.closest(".phone-row") : null;
    }
    const card = active?.tagName === "INPUT" ? active.closest(".phone-answer") : null;
    return card && drafts.get(card.dataset.paneId)?.questionId === card.dataset.questionId
      ? card.closest(".phone-row")
      : null;
  }

  function questionCard(pane) {
    const draft = drafts.get(pane.id);
    const card = questionForm(questionOf(pane), draft, () => submitAnswer(pane, draft));
    card.dataset.paneId = pane.id;
    return card;
  }

  function questionForm(qView, draft, send) {
    const card = document.createElement("div");
    card.className = "phone-answer";
    const structured = Array.isArray(qView.allowOther);
    const permission = qView.kind === "approval";
    const complete = () => structured
      ? draft.selections.every((sel) => sel.indices.length || sel.other.trim())
      : hasDraftAnswer(draft);
    if (permission) card.append(Object.assign(document.createElement("strong"), { textContent: t("wait.permission") }));
    card.dataset.questionId = qView.questionId;

    const submit = document.createElement("button");
    submit.type = "button";
    submit.className = "phone-button phone-button--primary phone-answer-submit";
    const err = document.createElement("p");
    err.className = "phone-error phone-answer-error";
    err.setAttribute("role", "alert");

    const syncControls = () => {
      submit.disabled = draft.submitting || !complete();
      submit.textContent = draft.submitting ? t("answer.sending") : t(permission ? "answer.confirm" : "answer.submit");
      err.textContent = draft.error || "";
      err.hidden = !draft.error;
    };

    qView.questions.forEach((item, qi) => {
      const sel = draft.selections[qi];
      const block = document.createElement("div");
      block.className = "phone-answer-item";
      if (item.header) {
        const header = document.createElement("span");
        header.className = "phone-answer-header";
        header.textContent = item.header;
        block.append(header);
      }
      if (item.question) {
        const prompt = document.createElement("p");
        prompt.className = "phone-answer-question";
        prompt.textContent = item.question;
        block.append(prompt);
      }
      let input;
      const optionButtons = [];
      if (Array.isArray(item.options) && item.options.length) {
        const list = document.createElement("div");
        list.className = "phone-answer-options";
        if (permission) list.classList.add("phone-permission-options");
        item.options.forEach((opt, oi) => {
          const btn = document.createElement("button");
          btn.type = "button";
          btn.className = "phone-answer-option";
          btn.disabled = draft.submitting;
          btn.setAttribute("aria-pressed", String(sel.indices.includes(oi)));
          const label = document.createElement("span");
          label.className = "phone-answer-option-label";
          label.textContent = permission ? t(opt.label === "allow_once" ? "answer.once" : "answer.deny") : opt.label;
          btn.append(label);
          if (opt.description) {
            const desc = document.createElement("span");
            desc.className = "phone-answer-option-desc";
            desc.textContent = opt.description;
            btn.append(desc);
          }
          btn.addEventListener("click", () => {
            if (draft.submitting) return;
            draft.error = "";
            if (item.multiSelect) {
              const at = sel.indices.indexOf(oi);
              if (at >= 0) sel.indices.splice(at, 1);
              else {
                sel.indices.push(oi);
                sel.indices.sort((a, b) => a - b);
              }
            } else {
              sel.indices = sel.indices[0] === oi ? [] : [oi];
              if (structured && input) input.value = sel.other = "";
            }
            optionButtons.forEach((otherBtn, idx) => {
              otherBtn.setAttribute("aria-pressed", String(sel.indices.includes(idx)));
            });
            syncControls();
          });
          optionButtons.push(btn);
          list.append(btn);
        });
        block.append(list);
      }
      if (!structured || qView.allowOther[qi]) {
        input = document.createElement("input");
        input.type = "text";
        input.className = "phone-answer-other";
        input.placeholder = t("answer.other");
        input.setAttribute("aria-label", item.question || input.placeholder);
        input.value = sel.other;
        input.disabled = draft.submitting;
        input.addEventListener("input", () => {
          sel.other = input.value;
          if (structured && !item.multiSelect && sel.other.trim()) {
            sel.indices = [];
            for (const option of optionButtons) option.setAttribute("aria-pressed", "false");
          }
          draft.error = "";
          syncControls();
        });
        block.append(input);
      }
      card.append(block);
    });

    const actions = document.createElement("div");
    actions.className = "phone-answer-actions";
    submit.addEventListener("click", () => {
      if (card.isConnected && !draft.submitting && complete()) void send();
    });
    actions.append(submit);
    card.append(actions, err);
    syncControls();
    return card;
  }

  async function submitAnswer(pane, draft) {
    if (draft.submitting || !hasDraftAnswer(draft) || drafts.get(pane.id) !== draft ||
        !lastPanes?.canAnswer || !lastPanes.panes.some((row) =>
          row.id === pane.id && questionOf(row)?.questionId === draft.questionId)) return;
    const asked = session;
    draft.submitting = true;
    draft.error = "";
    if (lastPanes) paintList(lastPanes);
    try {
      const { status, value } = await api("POST", "/api/panes/answer", {
        paneId: pane.id,
        questionId: draft.questionId,
        selections: draft.selections,
      });
      if (asked !== session || drafts.get(pane.id) !== draft) return;
      if (status === 401) {
        writeToken(null);
        showPairing();
        return;
      }
      if (status === 200) {
        answered.set(pane.id, draft.questionId);
        if (lastPanes) paintList(lastPanes);
        await refresh();
        return;
      }
      draft.submitting = false;
      const code = value?.error;
      if (status === 409) {
        // A device in use refuses for now: the answer stays as chosen.
        draft.error = code === "answer-in-flight" ? t("answer.inFlight")
          : code === "real-device-in-use" ? t("answer.busy") : t("answer.changed");
        await refresh();
        return;
      }
      if (code === "read-only") {
        draft.error = t(typeof lastPanes?.mobileAccess === "boolean" ? "work.pcGrant" : "answer.readOnly");
        await refresh();
        return;
      }
      draft.error = t("answer.failed");
      if (lastPanes) paintList(lastPanes);
    } catch {
      if (asked !== session) return;
      draft.submitting = false;
      draft.error = t("answer.failed");
      if (lastPanes) paintList(lastPanes);
    }
  }

  /* ---- instructions and the stop ---------------------------------------- */

  function clock(ms) {
    return new Date(ms).toLocaleTimeString(lang, { hour: "2-digit", minute: "2-digit" });
  }

  // As a messenger dates a chat: the time today, "yesterday", then the date.
  function when(ms) {
    const days = Math.round((new Date().setHours(0, 0, 0, 0) - new Date(ms).setHours(0, 0, 0, 0)) / 86_400_000);
    if (days < 1) return clock(ms);
    if (days === 1) return new Intl.RelativeTimeFormat(lang, { numeric: "auto" }).format(-1, "day");
    const year = new Date(ms).getFullYear() === new Date().getFullYear() ? undefined : "numeric";
    return new Date(ms).toLocaleDateString(lang, { year, month: "short", day: "numeric" });
  }

  function keyOf(pane) {
    return typeof pane?.instructKey === "string" ? pane.instructKey : "";
  }

  /* What a draft belongs to: one agent's pairing, task and session
   * (`instructSeat`), which outlives the key the PC turns over every few
   * minutes. A PC that names no seat has the key stand for one. */
  function seatOf(pane) {
    // A review seat stays available while the agent is busy. It identifies
    // a draft only. Sending still requires the latest instruction key.
    if (pane?.review?.seat) return pane.instructSeat || pane.review.seat;
    const key = keyOf(pane);
    return key && typeof pane.instructSeat === "string" && pane.instructSeat ? pane.instructSeat : key;
  }

  /* The devices the PC lets an agent work on besides itself, as the list names
   * them. The PC is the phone's own first choice (`pc`), never one of these. */
  function cuTargets(answer) {
    if (answer?.canInstruct !== true || !Array.isArray(answer.cuTargets)) return [];
    const seen = new Set(["pc"]);
    const targets = [];
    for (const one of answer.cuTargets) {
      const id = typeof one?.id === "string" ? one.id : "";
      const label = typeof one?.label === "string" ? one.label.trim() : "";
      if (!id || !label || seen.has(id)) continue;
      seen.add(id);
      targets.push({ id, label });
    }
    return targets;
  }

  /* What keeps a sentence from going: the PC takes one short line of words. */
  function orderFault(text, limit = INSTRUCT_BYTES, { allowSlash = false, multiline = false } = {}) {
    if (CONTROL.test(multiline ? text.replace(/[\n\r\t]/g, "") : text)) return "control";
    if (/^!/.test(text) || (!allowSlash && /^\//.test(text))) return "slash";
    if (new TextEncoder().encode(text).length > limit) return "long";
    return "";
  }

  /* A request id as the PC takes one, a hyphenated lowercase UUID. A page the
   * app opens from its bundle may be no secure context, where the browser
   * keeps `randomUUID` back; `getRandomValues` is there in every context. */
  function requestId() {
    if (typeof crypto.randomUUID === "function") return crypto.randomUUID();
    const bytes = crypto.getRandomValues(new Uint8Array(16));
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    const hex = Array.from(bytes, (byte) => byte.toString(16).padStart(2, "0")).join("");
    return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
  }

  /* Each row a list lets this phone instruct keeps one draft. A row whose seat
   * changed holds another task or session: what was written for the last one
   * is dropped, sent or not, never sent to this one. A key turned over on the
   * same seat keeps it, and so does a row back on its seat after a list that
   * gave it no key. A chosen device the list no longer names leaves the
   * choice empty — the PC is never chosen in its place. */
  function syncOrders(answer) {
    const allowed = answer?.canInstruct === true;
    if (instructing && !allowed) revoked = true;
    if (allowed) revoked = false;
    instructing = allowed;
    if (!allowed) {
      orders.clear();
      paused.clear();
      return;
    }
    const targets = cuTargets(answer);
    const live = new Set();
    for (const pane of Array.isArray(answer.panes) ? answer.panes : []) {
      if (pane.review?.readOnly) continue;
      const seat = seatOf(pane);
      if (!seat) continue;
      live.add(pane.id);
      const held = orders.get(pane.id) ?? paused.get(pane.id);
      paused.delete(pane.id);
      if (!held || held.seat !== seat) {
        const dropped = !!held && !held.sending && held.text.trim() !== "";
        orders.set(pane.id, {
          seat,
          open: held?.open ?? false,
          target: pane.review ? "follow" : "",
          text: "",
          sending: false,
          note: dropped ? "reset" : "",
          at: 0,
          retry: null,
        });
      } else {
        orders.set(pane.id, held);
      }
    }
    // A draft holding nothing but a choice, or a note of the phone's own, goes
    // with its key; its words, its send and the PC's reply wait for the seat.
    for (const [id, draft] of [...orders]) {
      if (live.has(id)) continue;
      orders.delete(id);
      const kept = draft.sending || draft.text.trim() !== "" || !["", "reset", "gone"].includes(draft.note);
      if (kept) paused.set(id, draft);
    }
    for (const draft of [...orders.values(), ...paused.values()]) {
      if (draft.target && !["pc", "follow"].includes(draft.target) && !targets.some((one) => one.id === draft.target)) {
        draft.target = "";
        draft.note = "gone";
      }
    }
  }

  function orderPart(pane, targets) {
    const part = document.createElement("div");
    part.className = "phone-order";
    part.dataset.paneId = pane.id;
    part.dataset.seat = orders.get(pane.id).seat;
    const held = () => {
      const draft = orders.get(pane.id);
      return draft?.seat === part.dataset.seat ? draft : null;
    };

    const toggle = document.createElement("button");
    toggle.type = "button";
    toggle.className = "phone-button phone-order-toggle";
    toggle.textContent = t("instruct.open");
    toggle.setAttribute("aria-controls", `phone-order-${pane.id}`);
    toggle.setAttribute("aria-describedby", `phone-title-${pane.id}`);
    toggle.addEventListener("click", () => {
      const draft = held();
      if (!draft) return;
      draft.open = !draft.open;
      paintOrder(part);
      remember();
    });

    const form = document.createElement("form");
    form.className = "phone-order-form";
    form.id = `phone-order-${pane.id}`;
    form.noValidate = true;
    form.addEventListener("submit", (event) => event.preventDefault());

    const to = document.createElement("p");
    to.className = "phone-order-to";
    to.textContent = t("instruct.to", { who: [pane.agent, pane.name, pane.task].filter(Boolean).join(" · ") });

    const where = document.createElement("fieldset");
    where.className = "phone-order-targets";
    const legend = document.createElement("legend");
    legend.textContent = t("instruct.target");
    const whereHelp = document.createElement("p");
    whereHelp.className = "phone-note phone-order-where";
    whereHelp.textContent = t("instruct.targetHelp");
    where.append(legend, whereHelp);
    where.addEventListener("change", (event) => {
      const draft = held();
      if (!draft || draft.sending || event.target?.type !== "radio") return;
      draft.target = event.target.value;
      if (draft.retry && draft.retry.target !== draft.target) draft.retry = null;
      if (draft.note === "gone") draft.note = "";
      paintOrder(part);
      remember();
    });

    const label = document.createElement("label");
    label.className = "phone-label";
    label.htmlFor = `phone-order-text-${pane.id}`;
    label.textContent = t("instruct.label");
    // A box that wraps, so the whole sentence is read before it goes, and
    // keeps a pasted line break for the check below to refuse, not hide.
    const input = document.createElement("textarea");
    input.rows = 3;
    input.id = `phone-order-text-${pane.id}`;
    input.className = "phone-order-text";
    input.autocomplete = "off";
    input.enterKeyHint = "send";
    input.placeholder = t("instruct.placeholder");
    input.value = orders.get(pane.id).text;
    input.setAttribute("aria-describedby", `phone-order-problem-${pane.id}`);
    input.addEventListener("input", () => {
      const draft = held();
      if (!draft || draft.sending) return;
      draft.text = input.value;
      if (draft.retry && draft.retry.text !== draft.text.trim()) draft.retry = null;
      paintOrder(part);
    });
    input.addEventListener("keydown", (event) => {
      // The Enter that closes a syllable still being composed sends nothing.
      if (event.key !== "Enter" || event.isComposing || event.keyCode === 229) return;
      event.preventDefault();
      void sendOrder(pane.id, part.dataset.seat);
    });

    const problem = document.createElement("p");
    problem.className = "phone-note phone-order-problem";
    problem.id = `phone-order-problem-${pane.id}`;
    problem.setAttribute("aria-live", "polite");
    const help = document.createElement("p");
    help.className = "phone-note";
    help.textContent = t("instruct.help");
    const send = document.createElement("button");
    send.type = "button";
    send.className = "phone-button phone-button--primary phone-order-send";
    send.addEventListener("click", () => void sendOrder(pane.id, part.dataset.seat));
    const note = document.createElement("p");
    note.className = "phone-note phone-order-note";
    note.setAttribute("role", "status");

    form.append(to, where, label, input, problem, help, send, note);
    part.append(toggle, form);
    paintOrder(part, targets);
    return part;
  }

  /* Draws a row's instruction from its draft, in place: the box being typed in
   * keeps its node, its words and the syllable being composed. */
  function paintOrder(part, targets = cuTargets(lastPanes)) {
    const draft = orders.get(part.dataset.paneId);
    if (!draft || draft.seat !== part.dataset.seat) return;
    const form = part.querySelector(".phone-order-form");
    part.querySelector(".phone-order-toggle").setAttribute("aria-expanded", String(draft.open));
    form.hidden = !draft.open;
    const where = form.querySelector(".phone-order-targets");
    const choices = [{ id: "pc", label: t("instruct.pc") }, ...targets];
    const listed = JSON.stringify(choices);
    if (where.dataset.choices !== listed) {
      where.dataset.choices = listed;
      for (const tile of where.querySelectorAll(".phone-order-target")) tile.remove();
      const help = where.querySelector(".phone-order-where");
      for (const choice of choices) {
        const tile = document.createElement("label");
        tile.className = "phone-order-target";
        const radio = document.createElement("input");
        radio.type = "radio";
        radio.name = `phone-order-target-${part.dataset.paneId}`;
        radio.value = choice.id;
        const words = document.createElement("span");
        words.textContent = choice.label;
        tile.append(radio, words);
        where.insertBefore(tile, help);
      }
    }
    for (const radio of where.querySelectorAll("input")) {
      radio.checked = radio.value === draft.target;
      radio.disabled = draft.sending;
    }
    const input = form.querySelector(".phone-order-text");
    if (input.value !== draft.text) input.value = draft.text;
    input.readOnly = draft.sending;
    const text = draft.text.trim();
    const fault = orderFault(text);
    const problem = form.querySelector(".phone-order-problem");
    problem.textContent = fault
      ? t(`instruct.${fault}`, { n: new TextEncoder().encode(text).length, limit: INSTRUCT_BYTES })
      : text && !draft.target && draft.note !== "gone" ? t("instruct.pick") : "";
    problem.hidden = !problem.textContent;
    problem.dataset.tone = fault ? "error" : "";
    const send = form.querySelector(".phone-order-send");
    send.textContent = draft.sending ? t("instruct.sending") : t("instruct.send");
    // Never `disabled`: a press in flight keeps its button, and the focus on it.
    send.setAttribute("aria-disabled", String(draft.sending || !text || !!fault || !draft.target));
    const note = form.querySelector(".phone-order-note");
    note.textContent = draft.note ? t(`instruct.${draft.note}`, { time: clock(draft.at) }) : "";
    note.hidden = !draft.note;
    note.dataset.tone = draft.note && draft.note !== "accepted" ? "error" : "";
  }

  /* One press sends one request, to the target chosen on screen, with the key
   * the last list gave the row, and nothing is sent again by itself: a
   * failure says so and waits for the person. A press after a send whose fate
   * the phone does not know, of the same words to the same place on the same
   * seat, carries that send's request id, so a PC that took the first takes no
   * second; other words, another place or a plain no from the PC starts a new
   * one. The seat, the permission and the pairing take the id with the draft. */
  async function sendOrder(paneId, seat) {
    const draft = orders.get(paneId);
    if (!draft || draft.seat !== seat || draft.sending || !lastPanes) return;
    const pane = (Array.isArray(lastPanes.panes) ? lastPanes.panes : []).find((one) => one.id === paneId);
    const key = keyOf(pane);
    const text = draft.text.trim();
    const { target } = draft;
    const followUp = target === "follow" && !!pane?.review;
    const listed = followUp || target === "pc" || cuTargets(lastPanes).some((one) => one.id === target);
    if (!key || seatOf(pane) !== seat || !listed || !text || orderFault(text)) return;
    const asked = session;
    const again = draft.retry?.target === target && draft.retry.text === text;
    draft.retry = { requestId: again ? draft.retry.requestId : requestId(), target, text };
    draft.sending = true;
    draft.note = "";
    paintList(lastPanes);
    let status = 0;
    let value = null;
    try {
      ({ status, value } = await api("POST", "/api/cu/instruct", {
        pane: paneId,
        instructKey: key,
        ...(followUp ? { target: "pc", followUp: true } : { target }),
        text,
        requestId: draft.retry.requestId,
      }));
    } catch {
      status = 0;
    }
    // A reply for an earlier pairing, a withdrawn permission or the row's last
    // task changes nothing on the screen there is now. One for a draft out of
    // sight while its row has no key waits in it for the row's seat.
    if (asked !== session || (orders.get(paneId) !== draft && paused.get(paneId) !== draft)) return;
    draft.sending = false;
    if (status === 401) {
      writeToken(null);
      showPairing();
      return;
    }
    const error = status === 409 ? value?.error : "";
    if (status === 200 && value?.accepted === true) {
      // Handed to the agent, which is not the work done.
      draft.text = "";
      draft.retry = null;
      draft.note = "accepted";
      draft.at = Date.now();
    } else if (error === "duplicate-request") {
      // The PC holds this request already and passed nothing on again.
      draft.note = "duplicate";
    } else if (error === "delivery-unknown") {
      draft.note = "unknown";
    } else if (status < 400 || status >= 500) {
      // No reply, a reply that says nothing, or a PC in trouble: only a 4xx is
      // the PC's plain no, and a 503 is no proof it took nothing.
      draft.note = "unsure";
    } else {
      draft.retry = null;
      if (status === 403) {
        draft.note = "refused";
      } else if (status === 409) {
        // Busy is for now: the words stay for the same row. A refused delivery
        // was never passed on. Any other 409 is a row that moved on, and the
        // list read below drops the words if its key did.
        draft.note = error === "real-device-in-use" ? "busy" : error === "delivery-refused" ? "undelivered" : "changed";
      } else if (status === 400 || status === 413 || status === 422) {
        draft.note = "rejected";
      } else {
        draft.note = "failed";
      }
    }
    paintList(lastPanes);
    if (status === 403 || status === 409) await refresh();
  }

  function paintStop(allowed) {
    show("phone-cu", allowed);
    const button = el("phone-cu-stop");
    const words = stop.sending ? t("cu.stopping") : t(work.active() ? "work.stop" : "cu.stop");
    if (button.textContent !== words) button.textContent = words;
    button.setAttribute("aria-disabled", String(stop.sending));
    const noted = stop.note && stop.at !== stopSeen;
    say("phone-cu-state", noted ? t(`cu.${stop.note}`, { time: clock(stop.at) }) : "");
    el("phone-cu-state").dataset.tone = stop.note && stop.note !== "stopped" ? "error" : "";
    // In the assistant's view the note is one line that can be put away.
    let away = el("phone-cu-dismiss");
    if (!away) {
      away = document.createElement("button");
      away.type = "button";
      away.id = "phone-cu-dismiss";
      away.className = "phone-cu-dismiss";
      away.textContent = "×";
      away.addEventListener("click", () => {
        stopSeen = stop.at;
        paintStop(!el("phone-cu").hidden);
      });
      el("phone-cu-state").after(away);
    }
    away.setAttribute("aria-label", t("cu.dismiss"));
    away.hidden = !noted;
    say("phone-instruct-note", revoked ? t("instruct.revoked") : "");
  }

  /* The PC's Computer Use, all of it, and nothing else: agents keep running. */
  async function stopComputerUse() {
    if (stop.sending || lastPanes?.canInstruct !== true) return;
    const asked = session;
    stop = { sending: true, note: "", at: 0 };
    paintStop(true);
    let status = 0;
    let value = null;
    try {
      ({ status, value } = await api("POST", "/api/cu/stop", {}));
    } catch {
      status = 0;
    }
    if (asked !== session) return;
    if (status === 401) {
      writeToken(null);
      showPairing();
      return;
    }
    const refused = status === 403 || status === 409;
    stop = {
      sending: false,
      note: status === 200 && value?.stopped === true ? "stopped" : refused ? "refused" : "failed",
      at: Date.now(),
    };
    paintStop(lastPanes?.canInstruct === true);
    if (refused) await refresh();
  }

  /* What the rows on screen are drawn from, less the clock, the words being
   * typed and the key a seat carries: a key turned over draws nothing new. */
  function picture(answer) {
    return JSON.stringify([
      answer.canAnswer === true,
      Array.isArray(answer.panes) ? answer.panes : [],
      [...drafts].map(([id, draft]) => [id, draft.questionId, draft.submitting, draft.error]),
      cuTargets(answer),
      [...orders].map(([id, order]) => [id, order.seat, order.open, order.target, order.sending, order.note, order.at]),
    ], (name, value) => (name === "instructKey" ? undefined : value));
  }

  /* A row a press changed in place now is what a fresh draw of it would be. */
  function remember() {
    if (lastPanes) drawn = picture(lastPanes);
  }

  function paintList(answer, fresh) {
    syncDrafts(answer);
    syncOrders(answer);
    // The installed page owns its layout. The PC advertises capabilities
    // independently, including while an update is waiting for a restart.
    if (bridge || supportsWork(answer)) {
      work.update(answer, fresh && wanted);
      if (fresh) wanted = null;
      paintStop(answer.canInstruct === true);
      return;
    }
    if (work.active()) {
      work.reset();
      drawn = "";
    }
    const nowMs = answer.now || Date.now();
    const view = { canAnswer: answer.canAnswer === true, targets: cuTargets(answer) };
    const panes = Array.isArray(answer.panes) ? answer.panes : [];
    // A list that only moved in time keeps its nodes, and the focus in them.
    const shows = picture(answer);
    if (shows === drawn) {
      for (const item of el("phone-groups").querySelectorAll(".phone-row")) {
        const pane = panes.find((one) => one.id === item.dataset.paneId);
        if (pane) item.querySelector(".phone-row-sub").textContent = rowSub(pane, nowMs);
      }
    } else {
      drawRows(panes, nowMs, view);
      drawn = shows;
    }
    paintStop(answer.canInstruct === true);
    const time = new Date(nowMs).toLocaleTimeString(lang, { hour: "2-digit", minute: "2-digit" });
    el("phone-updated").textContent = t("list.updated", { time });
    if (fresh && wanted) showWanted(panes);
  }

  function drawRows(panes, nowMs, view) {
    const sections = [];
    for (const group of ["attention", "working", "idle", "done"]) {
      const members = panes
        .filter((pane) => pane.group === group)
        .sort((one, other) => (other.sinceMs || 0) - (one.sinceMs || 0));
      if (!members.length) continue;
      const section = document.createElement("section");
      section.className = "phone-group";
      section.dataset.group = group;
      const head = document.createElement("h2");
      head.className = "phone-group-head";
      const label = document.createElement("span");
      label.textContent = t(`group.${group}`);
      const count = document.createElement("span");
      count.className = "phone-count";
      count.textContent = String(members.length);
      head.append(label, count);
      const list = document.createElement("ul");
      list.className = "phone-rows";
      list.append(...members.map((pane) => row(pane, nowMs, view)));
      section.append(head, list);
      sections.push(section);
    }
    const typing = typingRow();
    if (typing) keepRow(typing, sections, view);
    else el("phone-groups").replaceChildren(...sections);
    show("phone-list-empty", sections.length === 0);
  }

  /* The row a person is typing an answer in stays the node it is — moving it
   * would drop the focus and a Korean syllable still being composed — and the
   * freshly drawn rows and groups are set around it. Its part being typed in
   * stays too; its other parts are the fresh list's. */
  function keepRow(kept, sections, view) {
    const twin = sections.flatMap((section) => [...section.querySelectorAll(".phone-row")])
      .find((item) => item.dataset.paneId === kept.dataset.paneId);
    for (const part of [".phone-row-title", ".phone-row-sub"]) {
      kept.querySelector(part).textContent = twin.querySelector(part).textContent;
    }
    kept.dataset.group = twin.dataset.group;
    const active = document.activeElement;
    const text = kept.querySelector(".phone-row-text");
    for (const part of [".phone-answer", ".phone-order"]) {
      const mine = text.querySelector(`:scope > ${part}`);
      if (mine?.contains(active)) continue;
      const theirs = twin.querySelector(`.phone-row-text > ${part}`);
      if (mine && theirs) mine.replaceWith(theirs);
      else if (mine) mine.remove();
      else if (theirs) {
        text.insertBefore(theirs, part === ".phone-answer" ? text.querySelector(":scope > .phone-order") : null);
      }
    }
    const order = text.querySelector(":scope > .phone-order");
    if (order?.contains(active)) paintOrder(order, view.targets);
    const list = kept.parentElement;
    const section = list.parentElement;
    const neighbours = [...twin.parentElement.children];
    const at = neighbours.indexOf(twin);
    for (const item of [...list.children]) if (item !== kept) item.remove();
    kept.before(...neighbours.slice(0, at));
    kept.after(...neighbours.slice(at + 1));
    const fresh = twin.closest(".phone-group");
    section.dataset.group = fresh.dataset.group;
    section.firstElementChild.replaceWith(fresh.firstElementChild);
    const place = sections.indexOf(fresh);
    for (const other of [...el("phone-groups").children]) if (other !== section) other.remove();
    section.before(...sections.slice(0, place));
    section.after(...sections.slice(place + 1));
  }

  /* Where a tapped notice points: `#pane=term-N&task=t-N`, the address the
   * service worker opens a new window on, or posts to a window already open. */
  function aim(hash) {
    const asked = new URLSearchParams(hash.replace(/^#/, ""));
    const pane = asked.get("pane") ?? "";
    const task = asked.get("task") ?? "";
    if (!/^term-\d+$/.test(pane)) return false;
    wanted = { pane, task: /^t-\d+$/.test(task) ? task : "" };
    return true;
  }

  /* The notice's row is scrolled to and focused, once: the row holding its
   * task, its own pane first, or — for a notice naming no task — its pane.
   * With no such row the list stays as it is; nothing is pressed or sent. */
  function showWanted(panes) {
    const { pane, task } = wanted;
    wanted = null;
    const matches = panes.filter((one) => (task ? one.task === task : one.id === pane));
    const found = matches.find((one) => one.id === pane) ?? matches[0];
    const item = found
      ? [...el("phone-groups").querySelectorAll(".phone-row")].find((one) => one.dataset.paneId === found.id)
      : null;
    if (!item) return;
    item.tabIndex = -1;
    item.addEventListener("blur", () => item.removeAttribute("tabindex"), { once: true });
    item.scrollIntoView({ block: "center" });
    item.focus({ preventScroll: true });
  }

  async function refresh() {
    const asked = session;
    const mine = ++listsAsked;
    const late = () => asked !== session || mine < listShown;
    try {
      const { status, value } = await api("GET", "/api/panes");
      if (late()) return;
      if (status === 401) {
        writeToken(null);
        showPairing();
        return;
      }
      if (status === 403 && work.active()) {
        clearList();
        listShown = mine;
        say("phone-list-error", t("work.revoked"));
        return;
      }
      if (status !== 200 || !value) throw new Error(String(status));
      listShown = mine;
      lastPanes = value;
      // The phone answered for a PC out of reach: its own assistant still works.
      say("phone-list-error", value.pcOffline ? t("list.offline") : "");
      paintList(value, true);
    } catch {
      if (late()) return;
      say("phone-list-error", t("list.offline"));
      if (lastPanes) paintList(lastPanes);
    }
  }

  function stopPolling() {
    if (pollTimer !== null) clearInterval(pollTimer);
    pollTimer = null;
  }

  function startPolling() {
    stopPolling();
    if (document.visibilityState !== "visible") return;
    pollTimer = setInterval(() => void refresh(), POLL_MS);
  }

  async function start() {
    const asked = session;
    show("phone-pair", false);
    const known = api("GET", "/api/status").catch(() => ({ status: 0 })).then(({ status, value }) => {
      if (asked !== session) return;
      if (status === 401) {
        writeToken(null);
        showPairing();
      } else if (status === 200 && value) {
        el("phone-machine").textContent = value.name || "";
        vapidKey = value.vapidPublicKey ?? vapidKey;
      }
    });
    await (bridge ? Promise.race([known, new Promise((go) => setTimeout(go, PC_WAIT_MS))]) : known);
    if (asked !== session) return;
    show("phone-list", true);
    await refresh();
    // A first list refused with 401 has shown pairing: no timer, no notification card.
    if (asked !== session) return;
    // The app answered for a PC still out of reach: this one comes when the PC does.
    if (bridge && lastPanes?.pcOffline) void refresh();
    startPolling();
    // The app takes no web notification.
    if (!bridge) await paintNotify().catch(() => {});
  }

  /* ---- boot ------------------------------------------------------------- */

  // The phone's assistant started work on the PC.
  if (bridge) self.zeroideRefresh = () => void refresh();
  // Native host switching asks only whether replacing this view needs
  // confirmation. No draft or address crosses the bridge.
  if (bridge) self.zeroideHasUnsentInput = () =>
    [...orders.values(), ...paused.values()].some((one) => one.sending || one.text.trim()) ||
    [...drafts.values()].some((one) => one.submitting || hasDraftAnswer(one)) ||
    work.hasUnsentInput() || [...document.querySelectorAll("dialog[open] textarea")].some((box) => box.value.trim());

  const work = self.phoneWork({
    root: el("phone-groups"), t, lang, ago, clock, when, drafts, answered, orders, keyOf, pollMs: POLL_MS,
    questionCard, questionForm, answerDraft, hasDraftAnswer, sendOrder, orderFault, instructBytes: INSTRUCT_BYTES, cuTargets, requestId, refresh, supportsWork,
    isOffline: () => !el("phone-list-error").hidden,
    device: bridge ? (action, body, preview) => appApi("DEVICE", action, body, preview) : null,
    invalidate: (pane, revoked) => {
      // An in-flight list must not restore a withdrawn grant. Discard the
      // visible preview even if the subsequent refresh goes offline.
      listShown = ++listsAsked;
      if (revoked) {
        clearList();
        say("phone-list-error", t("work.revoked"));
      } else if (lastPanes) {
        lastPanes = { ...lastPanes, panes: lastPanes.panes.filter((row) => row.id !== pane.id) };
        paintList(lastPanes);
      }
      void refresh();
    },
    request: async (path, body, method = "POST") => {
      const asked = session;
      const reply = await api(method, path, body).catch(() => ({ status: 0 }));
      if (asked !== session) return { status: 0 };
      if (reply.status === 401) {
        writeToken(null);
        showPairing();
      }
      return reply;
    },
  });

  applyTheme();
  matchMedia("(prefers-color-scheme: light)").addEventListener("change", applyTheme);
  buildMatch();
  applyWords();
  // The app keeps no service worker: no notice, no cache, no second page.
  if (!bridge && pushSupported()) {
    navigator.serviceWorker.register("/sw.js", { scope: "/" }).catch(() => {});
  }
  if (!bridge) {
    navigator.serviceWorker?.addEventListener("message", (event) => {
      if (typeof event.data?.open !== "string") return;
      if (aim(new URL(event.data.open, location.href).hash) && memoryToken) void refresh();
    });
  }
  el("phone-pair-form").addEventListener("submit", (event) => {
    event.preventDefault();
    const code = el("phone-pair-code").value;
    if (code.trim()) void pair(code);
  });
  el("phone-notify-enable").addEventListener("click", () => void enableNotifications());
  el("phone-cu-stop").addEventListener("click", () => void stopComputerUse());
  document.addEventListener("visibilitychange", () => {
    if (!linked()) return;
    if (document.visibilityState === "visible") {
      void refresh();
      startPolling();
    } else {
      stopPolling();
    }
  });

  // The app opens this page paired, at no address of the PC's: no code to
  // spend and no notice to aim at.
  const offered = !bridge && location.pathname === "/pair" ? location.hash.slice(1) : "";
  if (!bridge && !offered && aim(location.hash)) history.replaceState(null, "", location.pathname);
  if (offered && isIos() && !standalone()) {
    // A Home Screen app keeps its own storage: a token taken here, in Safari,
    // would not reach it. The code is kept on screen, unspent, for the app.
    showPairing();
    el("phone-pair-code").value = offered;
    show("phone-install", true);
  } else if (offered) {
    showPairing();
    el("phone-pair-code").value = offered;
    void pair(offered);
  } else if (linked()) {
    void start();
  } else {
    showPairing();
  }
})();
