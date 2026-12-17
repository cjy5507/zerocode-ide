/* One conversation on the PC, selected by its paired phone. Recognition,
 * speech, contact selection and the dialer run only in the installed app. */
self.phoneAssistant = function phoneAssistant(context) {
  "use strict";

  const { t, lang, node, button, entry, issue, sheet, dismiss, empty, device, request,
    isOffline, pace, seeWork, permissions, clock, refresh, icon, place, prose, smooth, follower, haptic, once } = context;
  // A spoken chunk fits well under the native bridge's byte limit and
  // finishes before its reply timeout, including on slow system voices.
  const SPOKEN_CHARS = 140;
  // While a reply is read aloud as it arrives, it is read this often.
  // A reply is read aloud in pieces: the first ends at the first clause past
  // a few words, later ones at whole sentences. A stop needs a space after
  // it, so 1.1.217 is never cut.
  const CLAUSE = /[.!?,;:](?=\s)|[。？！，、；：\n]/g;
  const SENTENCE = /[.!?](?=\s)|[。？！\n]/g;
  const endpoint = "/api/assistant";
  const CALL_REFRESH_MS = 5000; // OpenClaw batches final utterances at this cadence.
  const actions = {
    listen: ["assistant.voice", "mic", dictate],
    contact: ["assistant.dial", "call", pickContact],
    today: ["assistant.today", "calendar", today],
    addEvent: ["assistant.addEvent", "edit", addEvent],
    photo: ["assistant.photo", "photo", addPhoto],
    camera: ["assistant.camera", "camera", addPhoto],
    location: ["assistant.location", "pin", addLocation],
  };
  // A deleted conversation can come back this long.
  const UNDO_MS = 5000;
  const approved = new Set();
  let photo;
  let attachment;
  let binding;
  let visible = false;
  let root;
  let editor;
  let log;
  let sticky;
  // The reply still arriving: one node, its newest block patched in place.
  let stream = null;
  // Each turn drawn once, for as long as the conversation holds it.
  let drawn = new WeakMap();
  let note;
  let send;
  let mic;
  let talk;
  let optionsPill;
  let cursor = 0;
  let timer;
  let callTimer;
  let call;
  let callView;
  let checking = "";
  let callRead = 0;
  let picking = false;
  let waiting = false;
  let reading = false;
  let pending = false;
  let choosing = false;
  let listening = false;
  let liveVoice = false;
  let spoken = false;
  let queue = [];
  let reply = null;
  let generation = 0;
  let audio = 0;
  // The last stop sent to the phone. It runs one action at a time, so the next
  // one waits until the phone has let go.
  let stopping = Promise.resolve();
  let text = "";
  let turns = [];
  let live = "";
  let failure = "";
  // The phone tool running now, and a call waiting for the person's press.
  let tool = "";
  let card = null;
  let standalone = false;
  let title = null;
  // The undo bar on screen goes with its timer and its sheet's listener.
  let dismissToast = null;
  const chosen = () => binding?.providers?.find((agent) => agent.id === binding.agent);
  // The name is the phone's: a reply with no name for it (a PC's null) keeps it.
  const named = (value) => typeof value?.name === "string" ? value.name : binding?.name;
  // The phone's own assistant answers with the PC out of reach.
  const ready = () => !!chosen() && !!binding.key && (!isOffline() || !!binding.direct);
  const canTalk = () => visible && ready() && !photo && !binding.inCall && checking !== "call" && !document.hidden;
  const say = (key) => {
    if (note) {
      note.textContent = key ? t(key) : "";
      note.hidden = !key;
    }
  };

  // One static voice mark, drawn in the same palette as the work view.
  function voiceMark() {
    const mark = node("div", "work-orb", icon("voice"));
    const rings = 24;
    for (let i = 0; i < rings; i++) {
      const band = document.createElementNS(mark.firstChild.namespaceURI, "path");
      band.setAttribute("d", "M2 11C1 5 9 1 15 4S24 16 17 18 5 24 2 11Z");
      band.setAttribute("transform", `rotate(${i * 90 / rings} 12 12)`);
      mark.firstChild.append(band);
    }
    return mark;
  }

  // Every stop ends live voice too: only its own steps keep it going.
  function stopAudio(clearDevice = false) {
    audio++;
    if (device && (clearDevice || listening || spoken === "speaking")) stopping = device("cancel");
    listening = liveVoice = false;
    spoken = false;
    queue = [];
    reply = null;
    return stopping;
  }

  function pause(leaving = false) {
    clearTimeout(timer);
    clearTimeout(callTimer);
    timer = callTimer = null;
    if (picking && !leaving) return;
    generation++;
    reading = false;
    checking = "";
    pending = choosing = false;
    stopAudio(leaving && visible);
  }

  function hide() {
    pause(true);
    dismissToast?.();
    visible = false;
    root = log = sticky = note = editor = send = mic = talk = callView = optionsPill = title = null;
  }

  function clear() {
    pause(true);
    dismissToast?.();
    call = null;
    approved.clear();
    photo = attachment = null;
    cursor = 0;
    turns = [];
    stream = null;
    drawn = new WeakMap();
    live = text = failure = tool = "";
    card = null;
    waiting = false;
    dismiss();
  }

  function reset() {
    clear();
    hide();
    binding = null;
  }

  function sync(board) {
    standalone = !!board.standalone;
    const next = board.assistant;
    // A busy handshake deliberately withholds the key; it does not select
    // another assistant or empty the conversation.
    if (next && !next.key) return;
    if (next?.scope !== binding?.scope || next?.agent !== binding?.agent) {
      clear();
      binding = next;
      if (visible) {
        render();
        void read();
        if (binding?.hasCall) void callAction("callStatus");
      }
    } else if (!pending && !checking && next?.key) {
      const moved = next.key !== binding?.key;
      binding = next;
      if (moved && visible) void read();
    }
    if (visible) {
      if (liveVoice && !canTalk()) stopAudio();
      paintInput();
      if (ready() && waiting && !reading && !timer) void read();
      if (ready() && binding.inCall && !checking && !callTimer) void callAction("callStatus");
    }
  }

  function picker() {
    if (binding?.inCall || checking === "call") return say("call.active");
    if (!binding?.providers?.length) return permissions();
    sheet(t("assistant.pick"), node("p", "work-sub", t("assistant.separate")),
      ...binding.providers.map((provider) => button("work-choice",
        node("span", "work-line", context.agentMark(provider.id), provider.name), () => {
        if (provider.id === binding.agent) dismiss();
        else if (!chosen()) void select(provider.id);
        else confirmSwitch(provider);
      }, provider.id === binding.agent ? "ok" : null)),
      ...(chosen() ? [button("work-choice", t("assistant.end"), () => confirmSwitch(null), "close")] : []));
  }

  function confirmSwitch(provider) {
    sheet(t("assistant.switch"), node("p", "work-sub", t("assistant.switchNote")),
      button("work-primary", provider?.name || t("assistant.end"), () => select(provider?.id ?? null)),
      button("work-choice", t("work.cancel"), dismiss));
  }

  async function select(agent) {
    // The phone's own conversation starts and ends on the phone, the PC away.
    const local = String(agent).startsWith("direct:") || agent === null && !!binding?.direct;
    if (pending || !binding || (isOffline() && !local)) return;
    dismiss();
    const start = generation;
    pending = true;
    paintInput();
    const { status, value } = await request(endpoint, { action: "select", key: binding.key, agent });
    if (start !== generation) return;
    pending = false;
    if (status === 200 && value.agent === agent) {
      clear();
      // The name is the phone's: it stays across a switch of provider.
      binding = { providers: binding.providers, nameMax: binding.nameMax, ...value, name: named(value) };
      render();
    } else {
      say("assistant.changed");
      paintInput();
    }
    void refresh();
  }

  // Whether the assistant names any model or effort to pick from.
  const some = (values) => Array.isArray(values) && values.length > 0;
  const offersOptions = () => some(binding?.models) || some(binding?.efforts);

  // An effort in words; a rung this page has no word for shows as it is named.
  function effortLabel(effort) {
    const key = `effort.${effort || "auto"}`;
    const word = t(key);
    return word === key ? String(effort) : word;
  }

  // The assistant answers with the model and effort the person picks here;
  // with none picked the provider's own default answers, and a road that
  // takes no effort shows only its model.
  function optionsLabel() {
    const model = typeof binding.model === "string" && binding.model ? binding.model : t("effort.auto");
    return some(binding.efforts) ? `${model} · ${effortLabel(binding.effort)}` : model;
  }

  // What the phone says it offers now: a list it read live replaces its own.
  function adopt(value) {
    if (!Array.isArray(value?.models) && !Array.isArray(value?.efforts) || value.key !== binding?.key) return false;
    const { model, models, effort, efforts } = value;
    Object.assign(binding, { model, models, effort, efforts });
    return true;
  }

  // The sheet opens on what the page holds; a list the phone reads live
  // fills it in when it lands.
  async function chooseOptions() {
    if (choosing || pending || waiting) return;
    const list = node("div");
    const fill = () => {
      const choices = (field, values, label) => values.map((one) => button("work-choice", label(one),
        () => setOptions({ [field]: one }), one === binding[field] ? "ok" : null));
      list.replaceChildren(...(some(binding.models) ? [node("p", "work-sub", t("assistant.model")),
        ...choices("model", binding.models, (model) => model)] : []),
        ...(some(binding.efforts) ? [node("p", "work-sub", t("assistant.effort")),
          ...choices("effort", ["auto", ...binding.efforts], effortLabel)] : []));
    };
    fill();
    sheet(t("assistant.options"), list);
    const key = binding.key;
    const { status, value } = await request(endpoint, { action: "options", key });
    if (status === 200 && binding?.key === key && adopt(value)) {
      if (list.isConnected) fill();
      paintInput();
    }
  }

  async function setOptions(change) {
    dismiss();
    const start = generation;
    choosing = true;
    paintInput();
    const { status, value } = await request(endpoint, { action: "setOptions", key: binding.key, ...change });
    if (start !== generation) return;
    choosing = false;
    failure = status === 200 && adopt(value) ? "" : "assistant.optionsFailed";
    paintInput();
  }

  // The title is the name the person gave their assistant on this phone,
  // whichever provider answers; a tap renames it. A binding with no name
  // from the phone keeps the tab's own.
  const nameable = () => typeof binding?.name === "string" && binding.nameMax > 0;
  function heading() {
    const name = nameable() && binding.name || t("work.mobile");
    if (!nameable()) return node("h2", "work-subheading", name);
    title = button("work-chat-name", node("span", "work-options-label", name), rename);
    title.setAttribute("aria-label", `${t("assistant.rename")}: ${name}`);
    return node("h2", "work-subheading", title);
  }

  function render() {
    root.replaceChildren();
    const pick = button("work-picker", node("span", "work-options-label", chosen()?.name || t("assistant.pick")), picker);
    if (chosen()) pick.prepend(context.agentMark(chosen().id));
    pick.append(icon("down"));
    const controls = device && chosen() ? ["device.settings", access] : ["work.permissions", permissions];
    // One row for one hand: a new conversation, and the ones the phone keeps,
    // sit by the title. A PC keeps no list the phone could show.
    const threading = chosen() ? [
      button("work-icon", t("assistant.newChat"), newChat, "newChat", true),
      ...binding.direct ? [button("work-icon", t("assistant.threads"), threads, "history", true)] : [],
    ] : [];
    root.append(node("header", "work-line work-chat-head", heading(), pick, ...threading,
      button("work-icon", t(controls[0]), controls[1], "settings", true)));
    callView = node("section", "work-call");
    callView.hidden = true;
    log = node("div", "work-log");
    log.tabIndex = 0;
    log.setAttribute("aria-label", t("work.assistant"));
    sticky = follower(log);
    note = node("p", "work-sub");
    note.setAttribute("role", "status");
    root.append(callView, node("div", "work-log-wrap", log, sticky.down), note);
    if (!chosen()) {
      editor = send = mic = talk = null;
      const available = !!binding?.providers?.length;
      const explanation = binding ? t(available ? "assistant.separate" : "assistant.none")
        : context.accessHint("assistant.grant");
      log.append(node("div", "work-greeting", voiceMark(),
        node("h3", "", t("assistant.pick")), empty(explanation),
        button("work-primary", t(available ? "assistant.pick" : "work.permissions"), picker, "assistant")));
      say("");
      return;
    }
    // Enter sends; it never stops a reply being written.
    editor = entry(t("assistant.placeholder", { name: chosen().name }), () => send?.dataset.stop !== "true" && submit());
    editor.value = text;
    editor.enterKeyHint = "send";
    editor.addEventListener("input", () => {
      if (liveVoice) stopAudio();
      text = editor.value;
      failure = "";
      paintInput();
    });
    send = button("work-send", t("instruct.send"), once(submit), "up", true);
    mic = button("work-icon", t("assistant.voice"), voice, "mic", true);
    // Live voice takes the send button's place while there is nothing to send.
    talk = device ? button("work-live-voice", t("assistant.liveVoice"), () => {
      if (!liveVoice) return use("listen", startLive);
      stopAudio();
      paintInput();
    }, "voice", true) : null;
    const options = button("work-icon", t("assistant.actions"), deviceMenu, "plus", true);
    const compose = node("div", "work-editor", options, editor);
    if (device) compose.append(mic, talk);
    compose.append(send);
    attachment = node("div", "work-line work-attachment");
    optionsPill = button("work-options", "", chooseOptions);
    root.append(attachment, optionsPill, compose);
    paintPhoto();
    paintCall();
    draw();
    paintInput();
  }

  function deviceMenu() {
    const items = device ? [...numbers(), ...["today", "addEvent", "photo", "camera", "location"].map(choice)]
      : [empty(t("assistant.appOnly"))];
    sheet(t("assistant.actions"), ...items);
  }

  function choice(name) {
    const [label, symbol] = actions[name];
    return button("work-choice", t(label), () => use(name), symbol);
  }

  // The phone's own assistant: what the model may use, drawn from the
  // phone's one table of tools, in its sections, each with its tier.
  const toolRows = () => Array.isArray(binding?.tools) ? binding.tools.flatMap((group) => group.tools) : [];

  function toolGroups() {
    return binding.tools.map((group) => {
      const rows = group.tools.filter((row) => row.available).map((row) => {
        const toggle = button("work-choice work-tool-row", node("span", "work-body", t(row.label)), once(() => setTool(row, toggle)));
        toggle.append(node("span", "work-tier", t(`tool.tier.${row.tier}`)));
        toggle.setAttribute("role", "switch");
        toggle.setAttribute("aria-checked", String(row.on));
        toggle.dataset.tool = row.wire;
        return toggle;
      });
      return rows.length ? node("section", "work-access-group", node("h3", "work-group", t(`tool.group.${group.group}`)), ...rows) : null;
    }).filter(Boolean);
  }

  function toolSections() {
    if (!binding?.direct || !Array.isArray(binding.tools)) return [];
    const shown = [node("p", "work-sub", t("device.toolsNote")), ...toolGroups()];
    if (binding.memories > 0) {
      const forget = button("work-choice", node("span", "work-body", t("memory.clear"),
        node("span", "work-sub", t("memory.count", { n: binding.memories }))), () => void forgetAll(forget), "close");
      shown.push(forget);
    }
    return shown;
  }

  // One press turns one tool; a second press while it lands does nothing.
  // A tool another one needs shows or goes in the open sheet at once.
  async function setTool(row, toggle) {
    if (toggle.getAttribute("aria-busy") === "true" || !binding) return;
    haptic?.();
    const on = !row.on;
    const start = generation;
    toggle.setAttribute("aria-busy", "true");
    toggle.setAttribute("aria-checked", String(on));
    const { status, value } = await request(endpoint, { action: "setTool", key: binding.key, wire: row.wire, on });
    toggle.removeAttribute("aria-busy");
    if (start !== generation || !binding) return;
    if (status === 200 && Array.isArray(value?.tools)) {
      binding.key = value.key ?? binding.key;
      binding.tools = value.tools;
      row.on = on;
      repaintTools(toggle);
    } else toggle.setAttribute("aria-checked", String(row.on));
  }

  function repaintTools(toggle) {
    const sheet = toggle.isConnected ? toggle.closest("dialog") : null;
    const shown = sheet ? [...sheet.querySelectorAll(".work-access-group")] : [];
    if (!shown.length) return;
    const focused = document.activeElement === toggle;
    shown[0].before(...toolGroups());
    for (const group of shown) group.remove();
    if (focused) sheet.querySelector(`[data-tool="${toggle.dataset.tool}"]`)?.focus();
  }

  async function forgetAll(forget) {
    if (forget.disabled || !binding) return;
    forget.disabled = true;
    const start = generation;
    const { status, value } = await request(endpoint, { action: "forgetAll", key: binding.key });
    forget.disabled = false;
    if (start !== generation || !binding || status !== 200) return;
    binding.key = value.key ?? binding.key;
    binding.memories = value.memories ?? 0;
    forget.replaceWith(node("p", "work-sub", t("memory.cleared")));
  }

  // These switches skip the local explanation only for this conversation.
  // The OS and the person still own actual permission and each selection.
  function access() {
    const rows = Object.entries(actions).map(([name, [label, symbol]]) => {
      const toggle = button("work-choice", t(label), () => {
        if (approved.delete(name)) {
          if (name === "listen" || name === "contact") stopAudio(true);
          if (photo?.source === name) removePhoto();
          paintInput();
        } else approved.add(name);
        toggle.setAttribute("aria-checked", String(approved.has(name)));
      }, symbol);
      toggle.setAttribute("role", "switch");
      toggle.setAttribute("aria-checked", String(approved.has(name)));
      return toggle;
    });
    sheet(t("device.settings"), ...toolSections(), node("p", "work-sub", t("device.policy", { name: chosen().name })),
      ...rows, button("work-choice", t("work.permissions"), permissions, "settings"));
  }

  /* ---- the phone's own conversations ------------------------------------- */

  // The conversation on screen moved (another one, or a new one): what the
  // page drew of the one before goes, and a read still out is dropped.
  function adoptThread(value) {
    const { page: _, threads: __, ...rest } = value;
    clear();
    binding = { ...binding, ...rest, name: named(value) };
    render();
    void read();
  }

  // One conversation action at a time; a reply that names another
  // conversation redraws the page on it.
  async function threadAction(body) {
    if (pending || !binding) return null;
    const start = generation;
    pending = true;
    paintInput();
    const { status, value } = await request(endpoint, { ...body, key: binding.key });
    if (start !== generation) return null;
    pending = false;
    if (status !== 200 || !value?.key) {
      failure = "assistant.changed";
      paintInput();
      void refresh();
      return null;
    }
    if (value.scope !== binding.scope) adoptThread(value);
    else {
      binding.key = value.key;
      binding.name = named(value);
      paintInput();
    }
    return value;
  }

  // On a PC, a new conversation is the PC's own reset: the agent and its
  // voice-call grant stay.
  async function newChat() {
    if (pending) return;
    haptic?.("light");
    await threadAction(binding.direct ? { action: "newThread" } : { action: "reset" });
  }

  async function threads() {
    if (pending) return;
    const list = node("div", "work-threads");
    sheet(t("assistant.threads"), list, button("work-choice", t("assistant.clearChat"), clearChat, "close"));
    const value = await threadAction({ action: "threads" });
    if (value && list.isConnected) fillThreads(list, value.threads ?? []);
  }

  function fillThreads(list, rows) {
    if (!rows.length) return list.replaceChildren(empty(t("assistant.noThreads")));
    list.replaceChildren(...rows.map((row) => {
      const open = button("work-choice", node("span", "work-body", row.title || t("assistant.untitled"),
        node("span", "work-sub", row.current ? t("assistant.current") : clock(row.at))),
      () => row.current ? dismiss() : void threadAction({ action: "openThread", id: row.id }), row.current ? "ok" : "assistant");
      const item = node("div", "work-line work-thread", open);
      item.append(button("work-icon", t("assistant.deleteThread"), once(() => deleteThread(row, list)), "close", true));
      item.dataset.thread = row.id;
      return item;
    }));
  }

  // Gone at once, back with one press for a few seconds (LobeHub); the
  // focus moves to the row that took its place (Open WebUI).
  async function deleteThread(row, list) {
    if (pending) return;
    const at = [...list.children].findIndex((item) => item.dataset.thread === row.id);
    const value = await threadAction({ action: "deleteThread", id: row.id });
    if (!value) return;
    haptic?.("light");
    if (list.isConnected) {
      fillThreads(list, value.threads ?? []);
      const next = list.children[Math.min(at, list.children.length - 1)]?.querySelector("button");
      (next ?? list.closest("dialog")?.querySelector("button"))?.focus();
    }
    undoBar(row);
  }

  // Over an open sheet the bar lives in it, where a press reaches it; when
  // the sheet goes first, the bar moves back to the page for its seconds.
  function undoBar(row) {
    dismissToast?.();
    if (!root) return;
    const bar = node("div", "work-toast", node("span", "", t("assistant.deleted")));
    bar.setAttribute("role", "status");
    const open = document.querySelector("dialog.work-sheet[open]");
    const move = () => { if (root) root.append(bar); };
    const end = () => {
      clearTimeout(timer);
      open?.removeEventListener("close", move);
      bar.remove();
      if (dismissToast === end) dismissToast = null;
    };
    const timer = setTimeout(end, UNDO_MS);
    bar.append(button("work-link", t("assistant.undo"), async () => {
      end();
      const value = await threadAction({ action: "restoreThread", id: row.id });
      const list = document.querySelector(".work-threads");
      if (value && list) fillThreads(list, value.threads ?? []);
    }));
    (open ?? root).append(bar);
    open?.addEventListener("close", move, { once: true });
    dismissToast = end;
  }

  async function clearChat() {
    if (pending) return;
    haptic?.("light");
    await threadAction({ action: "clearThread" });
  }

  // The person names their assistant: one line, as long as the phone keeps
  // (`nameMax`), used from the next conversation on. The phone answers this
  // itself, whichever provider is chosen.
  function rename() {
    const field = entry(t("assistant.renameField"), () => save.click());
    field.maxLength = binding.nameMax;
    field.value = binding.name || "";
    const save = button("work-primary", t("assistant.save"), async () => {
      if (save.disabled || !binding) return;
      save.disabled = true;
      const name = [...field.value.trim()].slice(0, binding.nameMax).join("");
      const { status, value } = await request(endpoint, { action: "rename", key: binding.key, name });
      save.disabled = false;
      if (status !== 200 || typeof value?.name !== "string" || !binding) return;
      binding.name = value.name;
      dismiss();
      paintTitle();
    }, "ok");
    sheet(t("assistant.rename"), node("p", "work-sub", t("assistant.renameHint")), field, save);
    field.focus();
  }

  function paintTitle() {
    if (!title) return;
    const name = binding.name || t("work.mobile");
    title.firstChild.textContent = name;
    title.setAttribute("aria-label", `${t("assistant.rename")}: ${name}`);
  }

  // The microphone stops whatever is heard or read aloud, live voice too;
  // otherwise it dictates an editable draft.
  function voice() {
    if (!liveVoice && spoken !== "speaking") return use("listen");
    stopAudio();
    paintInput();
  }

  function use(name, run = actions[name][2]) {
    if (liveVoice) {
      stopAudio();
      paintInput();
    }
    if (!device || !ready() || picking || pending) return;
    const [label, symbol] = actions[name];
    const start = generation;
    const proceed = async () => {
      dismiss();
      await stopping;
      if (start === generation && ready()) void run(name);
    };
    if (approved.has(name) || name === "listen" && listening) return proceed();
    sheet(t(label), node("p", "work-sub", t(`device.${name === "camera" ? "photo" : name}`)),
      button("work-primary", t("device.once"), proceed, symbol),
      button("work-choice", t("device.settings"), access, "settings"));
  }

  function draw() {
    if (!log || !chosen()) return;
    const pinned = sticky.pinned();
    if (!turns.length && !live && !waiting) {
      const hero = node("div", "work-greeting", voiceMark(),
        node("h3", "", t("assistant.hello")), node("p", "work-sub", t("assistant.separate")));
      if (device) hero.append(button("work-voice", t("assistant.voice"), voice, "voice"));
      const shortcuts = node("div", "work-choices");
      if (device) shortcuts.append(button("work-choice", t("call.choose"), () => sheet(t("call.choose"), ...numbers()), "call"),
        choice("today"));
      if (!standalone) shortcuts.append(button("work-choice", t("assistant.work"), seeWork, "work"));
      log.replaceChildren(hero, shortcuts);
      sticky.down.hidden = true;
      return;
    }
    let arrived = 0;
    const parts = turns.map((item) => {
      if (drawn.has(item)) return drawn.get(item);
      arrived++;
      const mine = item.role === "user";
      const head = node("div", "work-sub", mine ? t("work.me") : chosen().name);
      if (!mine && device) head.append(button("work-link", t("assistant.play"), () => speak(item.text), "voice"));
      const message = node("article", "work-message", head,
        mine ? node("p", "", item.text) : prose(node("div", "work-prose"), item.text));
      message.dataset.role = item.role;
      drawn.set(item, message);
      return message;
    });
    if (live || waiting) {
      if (!stream) {
        stream = node("article", "work-message work-stream", node("div", "work-sub", chosen().name),
          node("p", "work-tool-pill"), node("div", "work-prose"));
        stream.dataset.role = "assistant";
      }
      stream.classList.toggle("work-thinking", !live);
      const pill = stream.children[1];
      pill.hidden = !tool;
      pill.textContent = tool ? progress(tool) : "";
      // Only the view eases in: live voice reads `live` itself, as it came.
      smooth(stream.lastElementChild, live || (tool ? "" : t("assistant.thinking")), waiting, sticky);
      parts.push(stream);
    }
    if (card) parts.push(card.node);
    place(log, parts);
    sticky.settle(pinned, arrived);
  }

  // What a phone tool is doing, in words: its row's own, else its name.
  function progress(wire) {
    const row = toolRows().find((one) => one.wire === wire);
    if (row?.progress) return t(row.progress);
    const name = t(row?.label || `tool.name.${wire}`);
    return name.startsWith("tool.") ? t("assistant.thinking") : t("tool.working", { tool: name });
  }

  function paintInput() {
    if (!editor) return;
    // Only the phone's own assistant offers a model and an effort.
    // Any provider that names its models and efforts offers the same pill.
    optionsPill.hidden = !offersOptions();
    if (!optionsPill.hidden) {
      const label = optionsLabel();
      if (optionsPill.firstChild?.textContent !== label) {
        optionsPill.replaceChildren(node("span", "work-options-label", label), icon("down"));
      }
      optionsPill.setAttribute("aria-label", `${t("assistant.options")}: ${label}`);
      optionsPill.disabled = choosing || pending || waiting;
    }
    const problem = issue(text.trim(), binding?.maxTextBytes);
    const busy = pending || binding?.inCall || checking === "call";
    // While the assistant writes, on the phone or on a PC, the send button stops it.
    const stoppable = !!binding && waiting && !liveVoice;
    // Live voice listens with the field open: typing there ends it.
    editor.readOnly = busy || listening && !liveVoice;
    send.disabled = stoppable ? pending : editor.readOnly || waiting || !ready() || !!problem || !text.trim();
    if (send.dataset.stop !== String(stoppable)) {
      send.dataset.stop = String(stoppable);
      send.replaceChildren(icon(stoppable ? "stop" : "up"));
      send.title = t(stoppable ? "assistant.stopReply" : "instruct.send");
      send.setAttribute("aria-label", send.title);
    }
    if (device) {
      const active = listening || spoken === "speaking" || liveVoice;
      mic.disabled = !active && (!ready() || busy || waiting);
      mic.setAttribute("aria-label", t(active ? "assistant.stop" : "assistant.voice"));
      mic.replaceChildren(icon(active ? "stop" : "mic"));
      talk.hidden = stoppable || !liveVoice && (!!text.trim() || !!photo);
      send.hidden = !talk.hidden;
      talk.setAttribute("aria-pressed", String(liveVoice));
      talk.disabled = !liveVoice && (!ready() || busy || waiting || active);
    }
    if (problem) {
      note.textContent = problem;
      note.hidden = false;
    } else say(failure || (liveVoice ? "assistant.liveOn" : listening ? "assistant.listening" : pending ? "instruct.sending"
      : checking === "call" ? "call.starting" : ""));
  }

  function submit() {
    if (!send || send.disabled) return;
    haptic?.("light");
    if (send.dataset.stop === "true") void stopReply();
    else void post(text.trim());
  }

  // The assistant stops its reply: what it wrote so far stays, and a piece
  // already on its way to the page is dropped.
  async function stopReply() {
    if (pending || !binding || !waiting) return;
    const start = ++generation;
    clearTimeout(timer);
    timer = null;
    reading = false;
    pending = true;
    paintInput();
    const { status, value } = await request(endpoint, { action: "cancel", key: binding.key });
    if (start !== generation) return;
    pending = false;
    if (status === 200) {
      binding.key = value?.key ?? binding.key;
      waiting = false;
      live = tool = "";
    } else failure = "assistant.unknown";
    draw();
    paintInput();
    void read();
  }

  async function post(words) {
    if (pending || waiting || !ready() || !words || issue(words, binding?.maxTextBytes)) return;
    const start = generation;
    pending = true;
    clearTimeout(timer);
    failure = "";
    paintInput();
    const { status, value } = await request(endpoint, {
      action: "send", key: binding.key, text: words, ...(photo ? { photo: photo.data } : {}),
    });
    if (start !== generation) return;
    pending = false;
    if (status === 200 && value.scope === binding.scope) {
      binding.key = value.key;
      waiting = true;
      if (spoken === "reply") reply = { from: turns.length, said: 0, spoke: false, fenced: false, code: false };
      text = editor.value = "";
      removePhoto();
      draw();
      void read();
    } else {
      failure = value?.error === "photo-unsupported" ? "assistant.photoUnsupported"
        : value?.error === "photo-invalid" ? "assistant.noPhoto"
        : value?.error === "assistant-unavailable" ? "assistant.unavailable"
        : value?.error === "assistant-busy" ? "assistant.busy"
          : value?.error === "real-device-in-use" ? "instruct.busy" : "assistant.unknown";
      // A heard request that did not go stays on screen to send again.
      if (liveVoice) {
        stopAudio();
        text = editor.value = words;
      }
      void refresh();
    }
    paintInput();
  }

  async function read() {
    // A PC out of reach ends live voice before its reply could be spoken later.
    if (liveVoice && !ready()) {
      stopAudio();
      paintInput();
    }
    if (!visible || !ready() || reading || pending || document.hidden) return;
    clearTimeout(timer);
    timer = null;
    const start = generation;
    const key = binding.key;
    reading = true;
    // The phone's own assistant holds a read for the next piece a moment.
    const { status, value } = await request(endpoint,
      { action: "read", key, after: cursor, ...(binding.direct ? { waitMs: pace.directWaitMs } : {}) });
    if (start !== generation) return;
    reading = false;
    if (binding?.key !== key || pending) return;
    if (status === 403 || value?.error === "assistant-changed") {
      clear();
      binding = null;
      render();
      void refresh();
      return;
    }
    if (status === 200 && value?.page) {
      adopt(value);
      const page = value.page;
      const ask = page.status === "asking" ? page.pendingAction ?? null : null;
      const changed = page.next !== cursor || live !== (page.live || "") || waiting !== (page.status === "working")
        || tool !== (page.tool || "") || (card?.action.actionId ?? "") !== (ask?.actionId ?? "");
      tool = page.tool || "";
      if (!ask) card = null;
      else if (card?.action.actionId !== ask.actionId) card = { action: ask, node: askCard(ask) };
      // A call waiting for a press ends live voice without stopping the phone:
      // a stop there would forget the number the person picked.
      if (ask) liveVoice = false;
      if (page.next < cursor) {
        turns = [];
        if (reply) stopAudio();
      }
      cursor = page.next;
      turns.push(...page.events);
      live = page.live || "";
      waiting = page.status === "working";
      if (page.status === "asking" && !ask) failure = "assistant.blocked";
      else if (["failed", "ended"].includes(page.status)) failure = "assistant.unavailable";
      else if (page.skipped) failure = "work.skipped";
      else if (failure === "assistant.unknown") failure = "";
      if (changed) draw();
      paintInput();
      if (reply) follow(page.status);
    } else if (status !== 200) {
      failure = "assistant.unknown";
      paintInput();
    }
    const again = binding?.direct ? pace.directPollMs : reply ? Math.min(pace.pcPollMs, pace.voicePollMs) : pace.pcPollMs;
    if (waiting && visible) timer = setTimeout(() => { timer = null; void read(); }, again);
  }

  // Something the phone's own assistant asks to do — a call, an app, a PC
  // task: it waits here, with its exact target, until the person runs it or
  // cancels it, once.
  // Its heading, icon and words come with it from the phone's table.
  function askCard(action) {
    const target = action.targetKey ? t(action.target) : action.target;
    const what = [t(action.label || `tool.name.${action.tool}`), action.name, target].filter(Boolean).join(" · ");
    const box = node("article", "work-message work-ask", node("div", "work-sub", t(action.ask || "tool.confirmTitle")),
      node("p", "", node("strong", "", what)));
    box.dataset.role = "ask";
    box.dataset.tool = action.tool;
    if (action.reason) box.append(node("p", "work-sub", action.reason));
    box.append(node("div", "work-line work-ask-actions",
      button("work-primary", t("tool.run"), once(() => decide(action, true)), action.icon || "ok"),
      button("work-choice", t("tool.cancel"), () => decide(action, false), "close")));
    return box;
  }

  async function decide(action, run) {
    if (pending || card?.action.actionId !== action.actionId) return;
    if (run) haptic?.("light");
    const start = generation;
    pending = true;
    for (const one of card.node.querySelectorAll("button")) one.disabled = true;
    paintInput();
    const { status, value } = await request(endpoint,
      { action: run ? "confirmTool" : "cancelTool", key: binding.key, actionId: action.actionId });
    if (start !== generation) return;
    pending = false;
    card = null;
    if (status === 200) {
      binding.key = value.key;
      waiting = true;
      failure = "";
    } else failure = "assistant.changed";
    draw();
    paintInput();
    void read();
  }

  // Reads a reply aloud as it arrives, and what is left once the turn ends.
  function follow(status) {
    const said = turns.slice(reply.from).filter((turn) => turn.role === "assistant").map((turn) => turn.text);
    if (live) said.push(live);
    const idle = status === "idle";
    const next = pieces(said.join("\n"), reply, idle);
    const ok = reply.spoke;
    if (status !== "working") {
      reply = null;
      // A turn that ends asking for something or failing ends live voice.
      if (liveVoice && !idle) {
        stopAudio();
        return paintInput();
      }
    }
    queue.push(...next);
    if (queue.length) void drain();
    else if (!reply && spoken !== "speaking") over(ok);
  }

  // Splits text for the phone's voice. Unless the text is final, it holds
  // back what may still be the middle of a sentence.
  function pieces(text, state, final) {
    const out = [];
    let rest = text.slice(state.said);
    while (rest) {
      let end = cut(rest, !state.spoke && !out.length);
      if (!end && final) end = rest.length > SPOKEN_CHARS ? space(rest, SPOKEN_CHARS) : rest.length;
      if (!end) break;
      const words = speakable(rest.slice(0, end), state);
      state.said += end;
      rest = rest.slice(end);
      if (words) out.push(words);
    }
    state.spoke ||= out.length > 0;
    if (final && !state.spoke && state.code) out.push(t("assistant.codeShown"));
    return out;
  }

  function cut(text, first) {
    const stops = first ? CLAUSE : SENTENCE;
    const least = first ? 20 : 15;
    stops.lastIndex = 0;
    for (let found; (found = stops.exec(text)) && found.index < SPOKEN_CHARS;) {
      if (found.index + 1 >= least) return found.index + 1;
    }
    // With no stop in sight, a long run is cut at a space rather than waited on.
    const limit = first ? 45 : SPOKEN_CHARS;
    return text.length > limit ? space(text, limit) : 0;
  }

  function space(text, limit) {
    const at = text.lastIndexOf(" ", limit);
    if (at > 0) return at + 1;
    // Never between the two halves of one character, such as an emoji.
    const code = text.charCodeAt(limit - 1);
    return code >= 0xD800 && code <= 0xDBFF ? limit - 1 : limit;
  }

  // Only words are read aloud: no code, tables, addresses or markdown
  // marks. The conversation on screen keeps every character.
  function speakable(text, state) {
    const lines = [];
    for (const line of text.split("\n")) {
      if (/^\s*(```|~~~)/.test(line)) state.fenced = !state.fenced;
      else if (state.fenced) state.code = true;
      else if (!/^\s*\|.*\|\s*$/.test(line)) lines.push(line.replace(/^\s*(?:#{1,6}|[-*+•>]|\d+[.)])\s+/, ""));
    }
    return lines.join(" ")
      .replace(/!?\[([^\]]*)\]\([^)]*\)/g, "$1")
      .replace(/https?:\/\/\S+/g, "")
      .replace(/[*`~]+|_{2,}|\p{Extended_Pictographic}/gu, "")
      .replace(/\s+/g, " ")
      .trim();
  }

  // One reader speaks the queue in order; a stop empties it at once.
  async function drain() {
    if (spoken === "speaking") return;
    const run = audio;
    let ok = true;
    spoken = "speaking";
    paintInput();
    while (queue.length && run === audio) {
      const result = await device("speak", { text: queue.shift() });
      if (run === audio && result.status !== 200) {
        failure = "assistant.noAudio";
        ok = false;
        queue = [];
        reply = null;
      }
    }
    if (run !== audio) return;
    if (reply) {
      spoken = "reply";
      paintInput();
    } else over(ok);
  }

  // A reply is over. Live voice listens again only after one it read out.
  function over(ok) {
    spoken = false;
    if (liveVoice && (!ok || failure || !canTalk())) stopAudio();
    paintInput();
    if (liveVoice) void hear();
  }

  async function speak(words) {
    if (!device || !words || !visible || listening) return;
    const stopped = stopAudio();
    const run = audio;
    await stopped;
    if (run !== audio) return;
    queue = pieces(words, { said: 0, spoke: false, fenced: false, code: false }, true);
    void drain();
  }

  function startLive() {
    if (liveVoice || !canTalk() || pending || waiting || listening || spoken === "speaking" || text.trim()) return;
    liveVoice = true;
    void hear();
  }

  // Live voice: listen, send what was heard to this conversation, read the
  // reply aloud, listen again. Anything else the person does, and any change
  // of screen, assistant, call or PC, stops it.
  async function hear() {
    const start = generation;
    const run = ++audio;
    listening = true;
    failure = "";
    paintInput();
    const { status, value } = await device("listen");
    if (run !== audio || start !== generation || !visible) return;
    listening = false;
    const words = status === 200 ? value?.text?.trim() : "";
    if (!words || issue(words, binding?.maxTextBytes) || !canTalk() || pending || waiting) {
      stopAudio();
      if (words) text = editor.value = words;
      else if (status === 503) failure = "assistant.noAudio";
      paintInput();
      return;
    }
    spoken = "reply";
    void post(words);
  }

  async function dictate() {
    if (!device || !ready() || waiting || pending || binding.inCall || checking === "call") return;
    if (listening) {
      await device("finish");
      return;
    }
    const run = ++audio;
    listening = true;
    failure = "";
    paintInput();
    const { status, value } = await device("listen");
    if (run !== audio || !visible) return;
    listening = false;
    if (status === 200 && value?.text) {
      text = editor.value = [text, value.text].filter(Boolean).join(" ");
      spoken = "reply";
      failure = "assistant.review";
      editor.focus();
    } else failure = "assistant.noAudio";
    paintInput();
  }

  function preview(words) {
    dismiss();
    text = editor.value = [text, words].filter(Boolean).join(" ");
    paintInput();
    editor.focus();
  }

  function removePhoto() {
    photo = null;
    paintPhoto();
    paintInput();
  }

  function paintPhoto() {
    if (!attachment) return;
    attachment.hidden = !photo;
    attachment.replaceChildren();
    editor.placeholder = photo ? t("assistant.photoRequest") : t("assistant.placeholder", { name: chosen().name });
    if (!photo) return;
    const preview = node("img", "");
    preview.alt = t(actions[photo.source][0]);
    preview.src = "data:image/jpeg;base64," + photo.data;
    attachment.append(preview, button("work-link", t("assistant.removePhoto"), removePhoto, "close"));
  }

  async function addPhoto(source) {
    const start = generation;
    picking = true;
    const { status, value } = await device(source);
    picking = false;
    if (start !== generation || status === 204) return;
    if (status !== 200 || !value) return say("assistant.noPhoto");
    photo = { source, data: value };
    paintPhoto();
    paintInput();
    editor.focus();
  }

  async function addLocation() {
    const start = generation;
    const { status, value } = await device("location");
    if (start !== generation) return;
    if (status !== 200 || !value) return say("assistant.noLocation");
    preview(t("assistant.approx", { where: value }));
  }

  async function today() {
    if (!device || !ready()) return;
    dismiss();
    const start = generation;
    const { status, value } = await device("today");
    if (start !== generation) return;
    if (status !== 200) return say("assistant.noCalendar");
    const list = value.map((event) => {
      const summary = [event.at ? clock(event.at) : t("assistant.allDay"), event.title].join(" · ");
      return button("work-choice", summary, () => preview(summary), "calendar");
    });
    sheet(t("assistant.today"), list.length ? node("p", "work-sub", t("assistant.calendarHint"))
      : empty(t("assistant.noEvents")), ...list, choice("addEvent"));
  }

  async function addEvent() {
    dismiss();
    const start = generation;
    const reply = await device("addEvent", { title: text });
    if (start === generation && reply.status !== 200) say("assistant.noCalendar");
  }

  function numbers() {
    return [
      choice("contact"),
      button("work-choice", t("call.type"), typeNumber, "edit"),
    ];
  }

  function typeNumber() {
    if (!binding?.voice || binding.inCall) return callUnavailable();
    // Nothing heard while a number is typed may be sent.
    if (liveVoice) {
      stopAudio();
      paintInput();
    }
    const start = generation;
    const field = entry(t("call.phone"), () => next.click());
    field.type = "tel";
    const problem = node("p", "work-sub");
    problem.setAttribute("role", "status");
    const next = button("work-primary", t("call.review"), async () => {
      next.disabled = true;
      await stopping;
      if (start !== generation) return;
      const result = await device("international", { number: field.value });
      if (start !== generation || !field.closest("dialog[open]")) return;
      next.disabled = false;
      if (result.status === 200 && result.value) confirmCall("", result.value);
      else problem.textContent = t("call.number");
    });
    sheet(t("call.type"), field, problem, next);
    field.focus();
  }

  async function pickContact() {
    if (!device || !ready() || picking) return;
    dismiss();
    const start = generation;
    picking = true;
    const { status, value } = await device("contact");
    picking = false;
    if (start !== generation || status === 204) return;
    if (status !== 200) return say("assistant.noContact");
    const { name, number, international } = value;
    sheet(name || t("assistant.dial"), node("p", "work-number", number),
      node("p", "work-sub", t("assistant.phoneHint")),
      button("work-primary", t("assistant.phoneApp"), async () => {
        dismiss();
        if (start !== generation || !ready()) return;
        const reply = await device("dial", { number });
        if (start === generation && reply.status !== 200) say("assistant.noDial");
      }, "call"),
      button("work-choice", t("call.delegate"), () => confirmCall(name, international), "voice"),
      button("work-choice", t("assistant.planCall"), () => preview(t("assistant.callDraft")), "assistant"));
  }

  function callUnavailable() {
    sheet(t("call.delegate"), empty(t(binding?.inCall ? "call.active" : "call.grant")),
      button("work-choice", t("work.close"), dismiss));
  }

  // Selecting a contact never transmits it. The number, service and exact
  // purpose must all be visible at the press that spends a single PC grant.
  function confirmCall(name, number) {
    if (!binding?.voice || binding.inCall) return callUnavailable();
    if (!number) return typeNumber();
    const key = binding.key;
    const field = entry(t("call.purpose"), () => field.blur(), 3);
    field.value = text;
    const problem = node("p", "work-sub");
    const dial = button("work-primary", t("call.confirm"), () => {
      const task = field.value.trim();
      if (dial.disabled || !task || issue(task) || !ready()) return;
      if (key !== binding.key) {
        dismiss();
        say("assistant.changed");
        return;
      }
      dial.disabled = true;
      dismiss();
      void callAction("call", { number, task, language: lang });
    }, "call");
    const validate = () => {
      problem.textContent = issue(field.value.trim());
      dial.disabled = !field.value.trim() || !!problem.textContent;
    };
    field.addEventListener("input", validate);
    validate();
    const last = turns.at(-1);
    const draft = !field.value && last?.role === "assistant" ? [
      button("work-link", t("call.lastReply"), () => {
        field.value = last.text.replace(/\s+/gu, " ").trim();
        validate();
        field.focus();
      }),
    ] : [];
    sheet(t("call.delegate"), node("h3", "", name || ""), node("p", "work-number", number),
      node("p", "work-sub", t("call.provider", { name: binding.voice })),
      node("p", "work-sub", t("call.disclosure")), ...draft, field, problem, dial,
      button("work-choice", t("work.cancel"), dismiss));
  }

  function callState(state) {
    if (["initiated", "ringing"].includes(state)) return "call.pending";
    if (["answered", "active", "speaking", "listening"].includes(state)) return "call.talking";
    if (["error", "failed", "busy", "no-answer", "timeout"].includes(state)) return "call.unanswered";
    if (state === "voicemail") return "call.voicemail";
    return "";
  }

  function paintCall() {
    if (!visible || !callView) return;
    callView.hidden = !call;
    if (!call) return;
    const title = call.error ? "call.unknown" : call.inCall ? "call.active" : "call.finished";
    callView.classList.toggle("work-ongoing", !!call.inCall);
    const row = node("div", "work-line", node("strong", "", t(title)));
    const details = node("div", "work-call-log");
    const previous = callView.querySelector(".work-call-log");
    const follow = !previous || previous.scrollHeight - previous.scrollTop - previous.clientHeight < 32;
    const state = callState(call.state);
    if (state) details.append(node("p", "work-sub", t(state)));
    const notes = call.notes;
    if (notes?.report) details.append(node("p", "", notes.report));
    if (notes?.live?.length) {
      for (const line of notes.live.join("\n").split("\n")) {
        const match = /^(Assistant|Callee): (.*)/.exec(line);
        if (match) details.append(node("p", "", node("strong", "work-sub",
          t(match[1] === "Assistant" ? "call.robot" : "call.other")), "\n", match[2]));
        else details.append(node("p", "", line));
      }
    } else if (!notes?.report) details.append(node("p", "work-sub", t("call.noReport")));
    if (binding?.inCall || call.inCall) {
      row.append(button("work-end", t("call.end"), () => callAction("hangUp"), "stop"));
    }
    if (binding?.hasCall) row.append(button("work-link", t("call.check"), () => callAction("callStatus")));
    else row.append(button("work-icon", t("work.close"), () => { call = null; paintCall(); }, "close", true));
    const meta = [call.destination, call.provider && t("call.provider", { name: call.provider })]
      .filter(Boolean).join(" · ");
    callView.replaceChildren(row, ...(meta ? [node("p", "work-sub", meta)] : []), details);
    if (call.inCall) details.scrollTop = follow ? details.scrollHeight : previous.scrollTop;
  }

  async function callAction(action, data = {}) {
    const ending = action === "hangUp" && binding?.inCall;
    if ((!ready() && !ending) || (checking && !(ending && checking === "callStatus")) || pending || !visible) return;
    const start = generation;
    const seq = ++callRead;
    clearTimeout(callTimer);
    callTimer = null;
    checking = action;
    if (action === "call") {
      stopAudio();
      call = null;
      paintCall();
      failure = "";
      paintInput();
    }
    const { status, value } = await request(endpoint, { ...data, action, key: binding.key });
    if (start !== generation || seq !== callRead) return;
    checking = "";
    if (status === 200 && value?.scope === binding.scope) {
      binding.key = value.key;
      binding.hasCall = true;
      binding.inCall = value.page.inCall;
      if (action === "call") {
        binding.voice = null;
        editor.value = text = "";
      }
      // Keep the approved destination only on this page. The PC does not
      // echo a number or contact from gateway messages.
      call = { ...value.page, notes: value.page.notes ?? call?.notes, destination: data.number || call?.destination };
      paintInput();
    } else {
      // An uncertain initiation is never repeated. Only ask for the PC's
      // current state, which may already have an active call.
      call = { ...call, error: true };
      say("call.unknown");
      void refresh();
    }
    paintCall();
    if (binding.inCall || action === "hangUp" && status === 200) {
      callTimer = setTimeout(() => {
        callTimer = null;
        void callAction("callStatus");
      }, CALL_REFRESH_MS);
    }
  }

  function open() {
    visible = true;
    root = node("section", "work-private");
    render();
    void read();
    if (binding?.hasCall) void callAction("callStatus");
    return root;
  }

  function resume() {
    if (visible) {
      paintInput();
      void read();
      if (binding?.inCall) void callAction("callStatus");
    }
  }

  return { open, hide, sync, pause, resume, reset, inCall: () => !!binding?.inCall };
};
