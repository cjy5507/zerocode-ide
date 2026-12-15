/* The phone app: one list of this window's agents, and a way to be told.
 *
 * Plain DOM and fetch, no framework and no window internals: the same files
 * can later sit inside an app shell. The device token lives in this origin's
 * localStorage; a 401 forgets it and shows pairing again. */
(() => {
  "use strict";

  const { language, phoneT } = self.PHONE_I18N;
  const TOKEN_KEY = "zerocode.phone.token";
  const POLL_MS = 5000;
  const lang = language(navigator.languages?.length ? navigator.languages : [navigator.language]);
  const t = (key, vars) => phoneT(lang, key, vars);
  const el = (id) => document.getElementById(id);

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

  function readToken() {
    try { return localStorage.getItem(TOKEN_KEY); } catch { return null; }
  }
  function writeToken(token) {
    try {
      if (token) localStorage.setItem(TOKEN_KEY, token);
      else localStorage.removeItem(TOKEN_KEY);
    } catch { /* private mode: the session keeps it in memory below */ }
    memoryToken = token;
    session += 1;
    wanted = null;
  }
  let memoryToken = readToken();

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

  async function pair(code) {
    const submit = el("phone-pair-submit");
    submit.disabled = true;
    submit.textContent = t("pair.working");
    say("phone-pair-error", "");
    try {
      const { status, value } = await api("POST", "/api/pair", {
        code: String(code).trim().toUpperCase(),
        name: phoneName(),
      });
      if (status === 200 && value?.token) {
        writeToken(value.token);
        vapidKey = value.vapidPublicKey ?? null;
        history.replaceState(null, "", "/");
        await start();
        return;
      }
      const reason = value?.error;
      say("phone-pair-error",
        reason === "owner" ? t("pair.owner")
          : reason === "code" ? t("pair.code_wrong")
            : status === 410 || reason === "burned" ? t("pair.code_gone")
              : t("pair.failed"));
    } catch {
      say("phone-pair-error", t("pair.failed"));
    } finally {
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
    show("phone-pair", true);
    el("phone-machine").textContent = "";
  }

  /* A list belongs to the pairing it was read under: the next pairing starts
   * from nothing, not from this one's rows, drafts or update time. */
  function clearList() {
    lastPanes = null;
    drawn = "";
    drafts.clear();
    answered.clear();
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

  function row(pane, nowMs, canAnswer) {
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
    title.textContent = pane.task ? `${pane.name} · ${pane.task}` : pane.name;
    const sub = document.createElement("p");
    sub.className = "phone-row-sub";
    sub.textContent = rowSub(pane, nowMs);
    text.append(title, sub);
    if (canAnswer && pane.group === "attention" && pane.question && drafts.has(pane.id)) {
      text.append(questionCard(pane));
    }
    item.append(mark, text);
    return item;
  }

  function hasDraftAnswer(draft) {
    return draft.selections.some((sel) => sel.indices.length > 0 || sel.other.trim().length > 0);
  }

  function syncDrafts(answer) {
    if (!answer?.canAnswer) {
      drafts.clear();
      return;
    }
    const panes = Array.isArray(answer.panes) ? answer.panes : [];
    const active = new Set();
    for (const pane of panes) {
      const q = pane.question;
      if (pane.group !== "attention" || !q || !Array.isArray(q.questions) || !q.questions.length) {
        continue;
      }
      if (answered.get(pane.id) === q.questionId) continue;
      active.add(pane.id);
      const held = drafts.get(pane.id);
      if (!held || held.questionId !== q.questionId) {
        drafts.set(pane.id, {
          questionId: q.questionId,
          selections: q.questions.map(() => ({ indices: [], other: "" })),
          submitting: false,
          error: "",
        });
      }
    }
    for (const id of drafts.keys()) {
      if (!active.has(id)) drafts.delete(id);
    }
    for (const [id, questionId] of answered) {
      if (!panes.some((pane) => pane.id === id && pane.question?.questionId === questionId)) answered.delete(id);
    }
  }

  /* The row whose answer box holds the focus, while its question stands. */
  function typingRow() {
    const active = document.activeElement;
    const card = active?.tagName === "INPUT" ? active.closest(".phone-answer") : null;
    return card && drafts.get(card.dataset.paneId)?.questionId === card.dataset.questionId
      ? card.closest(".phone-row")
      : null;
  }

  function questionCard(pane) {
    const draft = drafts.get(pane.id);
    const qView = pane.question;
    const card = document.createElement("div");
    card.className = "phone-answer";
    card.dataset.paneId = pane.id;
    card.dataset.questionId = qView.questionId;

    const submit = document.createElement("button");
    submit.type = "button";
    submit.className = "phone-button phone-button--primary phone-answer-submit";
    const err = document.createElement("p");
    err.className = "phone-error phone-answer-error";
    err.setAttribute("role", "alert");

    const syncControls = () => {
      submit.disabled = draft.submitting || !hasDraftAnswer(draft);
      submit.textContent = draft.submitting ? t("answer.sending") : t("answer.submit");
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
      if (Array.isArray(item.options) && item.options.length) {
        const list = document.createElement("div");
        list.className = "phone-answer-options";
        const optionButtons = [];
        item.options.forEach((opt, oi) => {
          const btn = document.createElement("button");
          btn.type = "button";
          btn.className = "phone-answer-option";
          btn.disabled = draft.submitting;
          btn.setAttribute("aria-pressed", String(sel.indices.includes(oi)));
          const label = document.createElement("span");
          label.className = "phone-answer-option-label";
          label.textContent = opt.label;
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
      const input = document.createElement("input");
      input.type = "text";
      input.className = "phone-answer-other";
      input.placeholder = t("answer.other");
      input.value = sel.other;
      input.disabled = draft.submitting;
      input.addEventListener("input", () => {
        sel.other = input.value;
        draft.error = "";
        syncControls();
      });
      block.append(input);
      card.append(block);
    });

    const actions = document.createElement("div");
    actions.className = "phone-answer-actions";
    submit.addEventListener("click", () => void submitAnswer(pane, draft));
    actions.append(submit);
    card.append(actions, err);
    syncControls();
    return card;
  }

  async function submitAnswer(pane, draft) {
    if (draft.submitting || !hasDraftAnswer(draft)) return;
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
      if (asked !== session) return;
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
        draft.error = code === "answer-in-flight" ? t("answer.inFlight") : t("answer.changed");
        await refresh();
        return;
      }
      if (code === "read-only") {
        draft.error = t("answer.readOnly");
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

  function paintList(answer, fresh) {
    syncDrafts(answer);
    const nowMs = answer.now || Date.now();
    const canAnswer = answer.canAnswer === true;
    const panes = Array.isArray(answer.panes) ? answer.panes : [];
    // A list that only moved in time keeps its nodes, and the focus in them.
    const shows = JSON.stringify([canAnswer, panes,
      [...drafts].map(([id, draft]) => [id, draft.questionId, draft.submitting, draft.error])]);
    if (shows === drawn) {
      for (const item of el("phone-groups").querySelectorAll(".phone-row")) {
        const pane = panes.find((one) => one.id === item.dataset.paneId);
        if (pane) item.querySelector(".phone-row-sub").textContent = rowSub(pane, nowMs);
      }
    } else {
      drawRows(panes, nowMs, canAnswer);
      drawn = shows;
    }
    const time = new Date(nowMs).toLocaleTimeString(lang, { hour: "2-digit", minute: "2-digit" });
    el("phone-updated").textContent = t("list.updated", { time });
    if (fresh && wanted) showWanted(panes);
  }

  function drawRows(panes, nowMs, canAnswer) {
    const sections = [];
    for (const group of ["attention", "working", "done"]) {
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
      list.append(...members.map((pane) => row(pane, nowMs, canAnswer)));
      section.append(head, list);
      sections.push(section);
    }
    const typing = typingRow();
    if (typing) keepRow(typing, sections);
    else el("phone-groups").replaceChildren(...sections);
    show("phone-list-empty", sections.length === 0);
  }

  /* The row a person is typing an answer in stays the node it is — moving it
   * would drop the focus and a Korean syllable still being composed — and the
   * freshly drawn rows and groups are set around it. */
  function keepRow(kept, sections) {
    const twin = sections.flatMap((section) => [...section.querySelectorAll(".phone-row")])
      .find((item) => item.dataset.paneId === kept.dataset.paneId);
    for (const part of [".phone-row-title", ".phone-row-sub"]) {
      kept.querySelector(part).textContent = twin.querySelector(part).textContent;
    }
    const list = kept.parentElement;
    const section = list.parentElement;
    const neighbours = [...twin.parentElement.children];
    const at = neighbours.indexOf(twin);
    for (const item of [...list.children]) if (item !== kept) item.remove();
    kept.before(...neighbours.slice(0, at));
    kept.after(...neighbours.slice(at + 1));
    const fresh = twin.closest(".phone-group");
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
      if (status !== 200 || !value) throw new Error(String(status));
      listShown = mine;
      lastPanes = value;
      say("phone-list-error", "");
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
    const { status, value } = await api("GET", "/api/status").catch(() => ({ status: 0 }));
    if (asked !== session) return;
    if (status === 401) {
      writeToken(null);
      showPairing();
      return;
    }
    if (status === 200 && value) {
      el("phone-machine").textContent = value.name || "";
      vapidKey = value.vapidPublicKey ?? vapidKey;
    }
    show("phone-list", true);
    await refresh();
    // A first list refused with 401 has shown pairing: no timer, no notification card.
    if (asked !== session) return;
    startPolling();
    await paintNotify().catch(() => {});
  }

  /* ---- boot ------------------------------------------------------------- */

  applyTheme();
  matchMedia("(prefers-color-scheme: light)").addEventListener("change", applyTheme);
  applyWords();
  if (pushSupported()) {
    navigator.serviceWorker.register("/sw.js", { scope: "/" }).catch(() => {});
  }
  navigator.serviceWorker?.addEventListener("message", (event) => {
    if (typeof event.data?.open !== "string") return;
    if (aim(new URL(event.data.open, location.href).hash) && memoryToken) void refresh();
  });
  el("phone-pair-form").addEventListener("submit", (event) => {
    event.preventDefault();
    const code = el("phone-pair-code").value;
    if (code.trim()) void pair(code);
  });
  el("phone-notify-enable").addEventListener("click", () => void enableNotifications());
  document.addEventListener("visibilitychange", () => {
    if (!memoryToken) return;
    if (document.visibilityState === "visible") {
      void refresh();
      startPolling();
    } else {
      stopPolling();
    }
  });

  const offered = location.pathname === "/pair" ? location.hash.slice(1) : "";
  if (!offered && aim(location.hash)) history.replaceState(null, "", location.pathname);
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
  } else if (memoryToken) {
    void start();
  } else {
    showPairing();
  }
})();
