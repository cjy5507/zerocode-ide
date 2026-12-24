/* One conversation on the PC, selected by its paired phone. Recognition,
 * speech, contact selection and the dialer run only in the installed app. */
self.phoneAssistant = function phoneAssistant(context) {
  "use strict";

  const { t, lang, node, button, entry, issue, sheet, dismiss, empty, device, request,
    isOffline, pace, seeWork, permissions, clock, when, refresh, icon, place, prose, smooth, follower, haptic, once } = context;
  // A spoken chunk fits well under the native bridge's byte limit and
  // finishes before its reply timeout, including on slow system voices.
  const SPOKEN_CHARS = 140;
  // While a reply is read aloud as it arrives, it is read this often.
  // A reply is read aloud in pieces: the first ends at the first clause past
  // a few words, later ones at whole sentences. A stop needs a space after
  // it, so 1.1.217 is never cut.
  const CLAUSE = /[.!?,;:](?=\s)|[。？！，、；：\n]/g;
  const SENTENCE = /[.!?](?=\s)|[。？！\n]/g;
  // Where a written answer makes its point: its first paragraph, with the
  // heading that may stand over it.
  const OPENING = /^\s*(?:#{1,6} .*\n\s*)*[^]*?(?=\n\s*\n|$)/;
  // What went wrong with the voice matters only until the person moves on.
  const VOICE_NOTES = ["assistant.noAudio", "assistant.unheard", "assistant.unread"];
  const endpoint = "/api/assistant";
  // The installed page carries the same limits as its Dart bridge. A
  // partial binding must never turn a local chat into a PC instruction.
  const nativeLimit = name => Number(document.querySelector(`meta[name="${name}"]`)?.content) || undefined;
  const inputLimit = nativeLimit("assistant-input-bytes");
  const photoLimit = nativeLimit("assistant-photo-limit");
  const draftIssue = words => {
    const direct = binding?.direct === true;
    const limit = binding?.maxTextBytes ?? (direct ? inputLimit ?? Infinity : undefined);
    return issue(words, limit, { allowSlash: direct, multiline: direct });
  };
  const CALL_REFRESH_MS = 5000; // OpenClaw batches final utterances at this cadence.
  const SHORTCUT_MAX = 100;
  const GMAIL_PREVIEW_BYTES = 8000;
  // Matches DirectAssistantService._send and phone.js CONTROL.
  const FORBIDDEN_CTRL = /[\u0000-\u001f\u007f-\u009f\u2028\u2029\u202a-\u202e\u2066-\u2069]/gu;
  const HAS_CTRL = /[\u0000-\u001f\u007f-\u009f\u2028\u2029\u202a-\u202e\u2066-\u2069]/u;
  const BASE64_PATTERN = /^[A-Za-z0-9+/]+={0,2}$/;
  const attachments = {
    today: ["assistant.today", "calendar", today],
    addEvent: ["assistant.addEvent", "edit", addEvent],
    photo: ["assistant.photo", "photo", addPhoto],
    camera: ["assistant.camera", "camera", addPhoto],
    location: ["assistant.location", "pin", addLocation],
    pasteImage: ["assistant.pasteImage", "photo", pasteClipboardImage],
  };
  const actions = {
    listen: ["assistant.voice", "mic", dictate],
    contact: ["assistant.dial", "call", pickContact],
    ...attachments,
  };
  const LIVE_STOP_PHRASES = new Set([
    "멈춰", "그만", "종료", "취소", "보이스 종료", "음성 종료",
    "stop", "cancel", "goodbye", "end voice",
    "止めて", "やめて", "終了",
    "停止", "结束",
    "parar", "detener",
  ]);
  const isLiveStopPhrase = (words) => {
    const norm = String(words || "")
      .trim()
      .toLowerCase()
      .replace(/^[.!?,~。！？\s]+|[.!?,~。！？\s]+$/g, "");
    return LIVE_STOP_PHRASES.has(norm);
  };
  // A deleted conversation can come back this long.
  const UNDO_MS = 5000;
  // Manual actions still go through the OS picker and never send a draft.
  // A local override belongs to this conversation, not the next assistant.
  let quick = null;
  let pairedAccess = false;
  let pcOffline = false;
  const isDirectId = (id) => String(id ?? "").startsWith("direct:");
  const isPairedIdeId = (id) => String(id ?? "").startsWith("ide:");
  const isPairedIde = (target = binding) => !!(target?.pairedIde === true && !target?.direct);
  const pcUnavailable = () => isOffline() || pcOffline;
  const automated = () => isPairedIde() ? false : (binding?.direct ? binding.automation === true : quick ?? pairedAccess);
  let photo;
  let attachment;
  let binding;
  let visible = false;
  let root;
  let editor;
  let log;
  let sticky;
  let readingPosition = null;
  // The notification pressed last that this page went to, and the turn it
  // was set at until that is on screen.
  let alerted = 0;
  let spot = null;
  // The reply still arriving: one node, its newest block patched in place.
  let stream = null;
  const zero = robot();
  // Each turn drawn once, for as long as the conversation holds it.
  let drawn = new WeakMap();
  const moments = new WeakMap();
  let note;
  let caption;
  let barge;
  let liveBar;
  let voiceGear;
  let send;
  let mic;
  let talk;
  let optionsPill;
  let turnStatus;
  let expandDraft;
  let measuredDraft;
  let compacting = false;
  // Whether the conversation's first read came back: until then the page
  // does not know that nothing was said in it.
  let seen = false;
  let activityList = null;
  let activitySteps = [];
  let usedTools = new Set();
  let accessBanner;
  let ideHint;
  let skillBar;
  let literalDraft = false;
  let liveVia;
  let skillDismissed = false;
  let pickedSkill = "";
  let hubBtn;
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
  // A mail, page or file went into the draft: what goes out is not all theirs.
  let imported = false;
  let turns = [];
  let live = "";
  let failure = "";
  // The phone tool running now, and a call waiting for the person's press.
  let tool = "";
  let card = null;
  let asking = false;
  let learnedStyle = null;
  let noted = null;
  let unanswered = false;
  // The question whether to remember the person, or the line its answer left;
  // whether it waits for a later answer or was passed over on this visit.
  let memoryNode = null, memoryAsk = "";
  let teamButton;
  let teamReport = null;
  let lastReport = null;
  let nextChoice = "";
  let choiceChip;
  let requests;
  let storage = null;
  let storageNode = null;
  let storageSeq = 0;
  let syncSheetStorage = null;
  let osPermSeq = 0;
  let osPermRefresh = null;
  let voiceSeq = 0;
  let hubSeq = 0;
  let hubDialog = null;
  let appSeq = 0;
  let appSheet = null;
  const MODEL_LIST_STATES = new Set(["idle", "live", "unavailable", "cached"]);
  let optionsSeq = 0;
  let optionsDialog = null;
  let pickerSeq = 0;
  let pickerDialog = null;
  let standalone = false;
  let title = null;
  // The undo bar on screen goes with its timer and its sheet's listener.
  let dismissToast = null;
  const chosen = () => binding?.providers?.find((agent) => agent.id === binding.agent);
  const alias = (provider) => binding?.direct && binding.teamProfiles?.names?.[provider?.id];
  const teamName = (provider) => alias(provider) ? `${alias(provider)} · ${provider.name}` : provider.name;
  const hasIdeProviders = (target = binding) => (target?.providers ?? []).some((p) => isPairedIdeId(p.id));
  const providerMode = (id) => isDirectId(id) ? "phone" : isPairedIdeId(id) ? "ide" : "pc";
  const providerModeLabel = (id) => t(isDirectId(id) ? "assistant.onPhone"
    : isPairedIdeId(id) ? "assistant.onIde" : "instruct.pc");
  const providerDisplayName = (provider) => {
    if (!provider) return t("assistant.end");
    if (isPairedIdeId(provider.id) || (isDirectId(provider.id) && (hasIdeProviders() || isPairedIde()))) {
      return `${teamName(provider)} · ${providerModeLabel(provider.id)}`;
    }
    return teamName(provider);
  };
  function closeHubSheet() {
    hubSeq++;
    const dialog = hubDialog;
    hubDialog = null;
    if (dialog?.isConnected) {
      dialog.close();
      dialog.remove();
    }
  }
  function closePickerSheet() {
    pickerSeq++;
    const dialog = pickerDialog;
    pickerDialog = null;
    if (dialog?.isConnected) {
      dialog.close();
      dialog.remove();
    }
  }
  const validAppPlatform = (value) => value === "ios" || value === "android" ? value : "";
  const appPlatform = () => {
    if (!device || !binding?.direct || isPairedIde() || !chosen() || !binding.key) return "";
    if (binding.appPlatform !== undefined) return validAppPlatform(binding.appPlatform);
    return validAppPlatform(binding.appAccess);
  };
  const appAccessPlatform = () => {
    const platform = appPlatform();
    if (!platform || binding?.automation !== true) return "";
    return validAppPlatform(binding.appAccess) === platform ? platform : "";
  };
  const gmailState = () => {
    if (isPairedIde()) return "";
    const state = binding?.gmail;
    return state === "connected" || state === "off" || state === "unconfigured" ? state : "";
  };
  // The installed app owns the catalog. Older bindings expose labels only.
  const appIdsFor = platform => {
    const ids = Array.isArray(binding?.appIds) ? binding.appIds
      : Object.keys(self.PHONE_I18N.CATALOG.en).filter(key => key.startsWith("app.")).map(key => key.slice(4));
    return ids.filter(id => platform !== "android" || id !== "shortcuts");
  };
  const searchSites = () => appAccessPlatform() && Array.isArray(binding.searchApps) ? binding.searchApps : [];
  // The name is the phone's: a reply with no name for it (a PC's null) keeps it.
  const named = (value) => typeof value?.name === "string" ? value.name : binding?.name;
  // The phone's own assistant answers with the PC out of reach.
  const ready = () => !!chosen() && !!binding.key && (!!binding.direct || !pcUnavailable());
  const canTalk = () => visible && ready() && !photo && !binding.inCall && checking !== "call" && !document.hidden;
  const say = (key) => {
    if (!note) return;
    const words = key ? t(key) : "";
    if (note.dataset.key === key && (note.firstChild?.textContent ?? "") === words) return;
    note.dataset.key = key;
    note.textContent = words;
    if (key === "assistant.auth" && device) note.append(button("work-link", t("assistant.accounts"), accounts));
    note.hidden = !key;
  };
  // What went wrong stays written until the next thing is done.
  const fail = (key) => {
    if (!visible) return;
    failure = key;
    say(key);
    paintInput();
  };

  // What the phone learned by itself, with the press that takes it back.
  function learningReceipts() {
    const { id, kept = [], dropped = [] } = noted ?? {};
    const say = (title, lines) => lines.length ? [t(title), ...lines.map(line => node("span", "work-sub", line))] : [];
    return [
      ...learnedStyle ? [learningReceipt("assistant", say("memory.learned", [learnedStyle]),
        { action: "undoStyle" }, "memory.undone")] : [],
      ...noted ? [learningReceipt("notes", [...say("memory.noted", kept), ...say("memory.dropped", dropped)],
        { action: "undoNoted", id }, "memory.restored")] : [],
    ];
  }

  function learningReceipt(glyph, words, body, undone) {
    const undo = button("work-link", t("assistant.undo"), async event => {
      if (!event.isTrusted || !undo.isConnected || undo.disabled || pending || !binding?.direct) return;
      undo.disabled = true;
      const restored = await threadAction(body);
      if (!receipt.isConnected) return;
      if (body.action === "undoStyle") learnedStyle = null;
      else noted = null;
      if (!restored) return receipt.remove();
      haptic?.("light");
      receipt.replaceChildren(icon("ok"), node("span", "", t(undone)));
    });
    const receipt = node("aside", "work-learned", icon(glyph),
      node("span", "work-body", ...words), undo);
    receipt.setAttribute("role", "status");
    return receipt;
  }

  // The one question whether the phone may remember the person. It stands
  // under a finished answer, never beside another question, until it is
  // answered or the person goes on talking.
  function memoryPrompt() {
    if (memoryAsk || !device || !binding?.direct || binding.remember !== null || binding.automation == null ||
        waiting || asking || live || unanswered || !turns.some(item => item.role === "assistant")) {
      if (memoryNode?.dataset.memory === "prompt") memoryNode = null;
      return memoryNode;
    }
    if (memoryNode) return memoryNode;
    const buttons = [button("work-primary", t("memory.askYes"), once(() => answerMemory(true, buttons)), "ok"),
      button("work-choice", t("device.notNow"), once(() => answerMemory(false, buttons)))];
    memoryNode = node("section", "work-call",
      node("p", "", node("strong", "", t("memory.askTitle"))),
      node("p", "work-sub", t("memory.askBody")),
      node("div", "work-line work-ask-actions", ...buttons));
    memoryNode.dataset.memory = "prompt";
    return memoryNode;
  }

  async function answerMemory(on, buttons) {
    if (!binding || pending || buttons.some(one => one.disabled)) return;
    const start = generation, key = binding.key;
    haptic?.();
    for (const one of buttons) one.disabled = true;
    const { status, value } = await request(endpoint, { action: "setMemory", key, on });
    for (const one of buttons) one.disabled = false;
    if (start !== generation || key !== binding?.key) return;
    if (status !== 200 || value?.remember !== on) {
      fail("memory.openFailed");
      void refresh();
      return;
    }
    fail("");
    binding.remember = on;
    binding.memories = value.memories;
    memoryNode = node("aside", "work-learned", icon("notes"), node("span", "work-body", t(on ? "memory.on" : "memory.later")),
      ...on ? [button("work-link", t("memory.show"), memories)] : []);
    memoryNode.dataset.memory = "answered";
    memoryNode.setAttribute("role", "status");
    draw();
  }

  // Zero as in the picture of its home, seen from the front and drawn in CSS so
  // that it can look, nod and speak. What it does is the page's mood alone, and
  // how it looks is what the person chose for that AI.
  function robot(id) {
    const face = node("span", "work-zero", node("span", "work-zero-head", node("i"),
      node("span", "work-zero-shell", node("span", "work-zero-visor",
        node("span", "work-zero-eyes", node("i"), node("i")), node("b")))));
    face.setAttribute("aria-hidden", "true");
    if (id && hasHome()) dress(face, id);
    return face;
  }
  function dress(face, id) {
    face.dataset.of = id;
    face.dataset.look = home.look(id);
  }

  // Told by what the page already knows. The words for it stay beside it.
  function mood() {
    if (listening) return "listening";
    if (spoken === "speaking") return "speaking";
    if (asking) return "asking";
    if (waiting) return live ? "writing" : "thinking";
    if (failure || unanswered) return "trouble";
    return turns.at(-1)?.role === "assistant" && ["thinking", "writing", "done"].includes(root.dataset.mood) ? "done" : "rest";
  }

  // Zero sits at the newest answer alone: the one being written, or the last.
  function seatZero() {
    const head = hasHome() && (stream || !unanswered && [...log.querySelectorAll('[data-role="assistant"]')].at(-1))?.firstElementChild;
    if (!head) return zero.remove();
    dress(zero, head.querySelector(".work-bot-name")?.dataset.via || binding.agent);
    if (zero.parentNode !== head) head.prepend(zero);
  }

  // Every stop ends live voice too: only its own steps keep it going.
  function stopAudio(clearDevice = false) {
    audio++;
    if (device && (clearDevice || listening || spoken === "speaking")) stopping = device("cancel");
    listening = liveVoice = false;
    clearCaption();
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
    osPermSeq++;
    storageSeq++;
    appSeq++;
    hubSeq++;
    optionsSeq++;
    pickerSeq++;
    voiceSeq++;
    reading = false;
    checking = "";
    pending = choosing = false;
    stopAudio(leaving && visible && !!chosen());
  }

  function hide() {
    home?.close();
    if (turns.length && sticky) readingPosition = sticky.position();
    pause(true);
    closeOptionsSheet();
    closePickerSheet();
    closeHubSheet();
    dismissToast?.();
    if (VOICE_NOTES.includes(failure)) failure = "";
    visible = false;
    storageNode = null;
    syncSheetStorage = null;
    appSheet = null;
    root = log = sticky = note = caption = barge = liveBar = voiceGear = editor = send = mic = talk = callView = optionsPill = turnStatus = expandDraft = accessBanner = ideHint = skillBar = hubBtn = title = attachment = null;
    skillDismissed = false;
    pickedSkill = "";
  }

  function clear() {
    home?.close();
    pause(true);
    dismissToast?.();
    call = null;
    quick = null;
    photo = attachment = null;
    cursor = 0;
    seen = false;
    turns = [];
    readingPosition = spot = null;
    stream = null;
    drawn = new WeakMap();
    measuredDraft = null;
    live = text = failure = tool = "";
    literalDraft = imported = false;
    liveVia = null;
    compacting = false;
    activitySteps = [];
    usedTools = new Set();
    activityList = null;
    skillDismissed = false;
    pickedSkill = "";
    card = null;
    asking = false;
    learnedStyle = noted = null;
    unanswered = false;
    memoryNode = null;
    teamReport = null;
    lastReport = null;
    nextChoice = "";
    choiceChip = null;
    storage = null;
    storageNode = null;
    syncSheetStorage = null;
    appSheet = null;
    hubDialog = null;
    optionsDialog = null;
    pickerDialog = null;
    waiting = false;
    dismiss();
  }

  function reset() {
    osPermSeq++;
    osPermRefresh = null;
    clear();
    hide();
    binding = null;
  }

  function sync(board) {
    standalone = !!board.standalone;
    pcOffline = board.pcOffline === true;
    pairedAccess = board.mobileAccess === true && !board.pcOffline;
    const next = board.assistant;
    const wasName = displayName();
    const wasAlias = alias(chosen());
    // A busy handshake deliberately withholds the key; it does not select
    // another assistant or empty the conversation.
    if (next && !next.key) return;
    const told = next?.alert && next.alert.n !== alerted ? next.alert : null;
    // What is half written is the person's: it comes along.
    const draft = told ? [text, imported, photo, literalDraft] : null;
    if (next?.scope !== binding?.scope || next?.agent !== binding?.agent ||
        isPairedIde(next) !== isPairedIde(binding)) {
      clear();
      if (draft) [text, imported, photo, literalDraft] = draft;
      binding = next;
      if (visible) {
        render();
        void read();
        if (binding?.hasCall && !isPairedIde()) void callAction("callStatus");
      }
    } else if (!pending && !checking && next?.key) {
      const moved = next.key !== binding?.key;
      const providersChanged = JSON.stringify(next.providers) !== JSON.stringify(binding?.providers);
      const hadChosen = !!chosen();
      const accessChanged = next.automation !== binding?.automation;
      const appChanged = next.appPlatform !== binding?.appPlatform ||
        next.appAccess !== binding?.appAccess || next.gmail !== binding?.gmail ||
        next.direct !== binding?.direct || next.screenTarget !== binding?.screenTarget ||
        JSON.stringify(next.screenTargets) !== JSON.stringify(binding?.screenTargets);
      const hubChanged = appChanged || next.mcpCount !== binding?.mcpCount || next.imapEmail !== binding?.imapEmail;
      const memoryChanged = next.remember !== binding?.remember;
      const hadStorage = canShowStorage();
      binding = next;
      const hasChosen = !!chosen();
      const hasStorage = canShowStorage();
      if (moved || providersChanged || appChanged) closePickerSheet();
      if (moved || providersChanged) home?.close();
      if (providersChanged && visible && hasHome()) {
        root.querySelector(".work-chat-crew")?.firstChild.replaceWith(crewFaces());
      }
      if (!hasStorage) clearStorage(true);
      else if (moved) storageSeq++;
      if (hadStorage !== hasStorage || moved || appChanged) syncSheetStorage?.(moved);
      if (moved || accessChanged || appChanged) {
        appSeq++;
        appSheet?.sync({ moved, accessChanged, appChanged });
      }
      if (hadChosen && !hasChosen) {
        clear();
        if (visible) render();
      } else if (visible && !hadChosen && (providersChanged || hasChosen)) {
        render();
      }
      if (visible && accessChanged && chosen()) {
        paintAccess();
        if (!turns.length) draw();
      }
      if (visible && memoryChanged && turns.length) draw();
      if (visible && (providersChanged || moved) && chosen()) paintIdeHint();
      if (visible && hubChanged) updateHubBadge();
      if (moved && visible && ready()) void read();
    }
    if (told) {
      alerted = told.n;
      readingPosition = null;
      spot = told.spot ?? null;
      if (told.gone) failure = "assistant.alertGone";
      if (visible) draw();
    }
    if (wasName !== displayName() || wasAlias !== alias(chosen())) {
      if (visible && title) paintTitle();
      else context.renameTab(displayName());
    }
    if (visible) {
      if (liveVoice && !canTalk()) stopAudio();
      paintInput();
      // The phone may note something while nothing is being asked.
      const news = !!binding?.direct && (binding.noted ?? null) !== (noted?.id ?? null);
      if (ready() && (waiting || news || (asking && !binding.direct)) && !reading && !timer) void read();
      if (ready() && binding.inCall && !checking && !callTimer && !isPairedIde()) void callAction("callStatus");
    }
  }

  async function accounts() {
    if (!device) return;
    const start = generation;
    dismiss();
    stopAudio();
    paintInput();
    const { status } = await device("accounts");
    if (start === generation && visible && status !== 200) fail("assistant.accountsFailed");
    void refresh();
  }

  const accountChoice = () => button("work-choice", t("assistant.accounts"), accounts, "plus");

  const hasUnsentInput = () => !!(text.trim() || photo || pending || waiting || binding?.inCall || stream ||
    (card?.draft && context.hasDraftAnswer(card.draft)));

  // Each AI on the phone keeps its own chat, so going from one to another
  // loses only what is being written or waits for an answer.
  const losesNothing = (provider) => isDirectId(provider.id) && isDirectId(binding.agent) && !asking && !hasUnsentInput();

  function providerChoices(snapshot = null) {
    const snap = snapshot ?? {
      key: binding?.key,
      agent: binding?.agent,
      scope: binding?.scope,
      pairedIde: isPairedIde(),
      gen: generation,
    };
    const showBadge = !standalone || hasIdeProviders();
    return (binding?.providers ?? []).map((provider) => {
      const mode = providerMode(provider.id);
      const badge = providerModeLabel(provider.id);
      const label = node("span", "work-line", context.agentMark(provider.id, provider.name), teamName(provider));
      if (showBadge) {
        const tag = node("span", "work-sub", badge);
        tag.dataset.providerBadge = mode;
        label.append(tag);
      }
      const item = button("work-choice", label, () => {
        if (!binding || snap.gen !== generation || binding.key !== snap.key ||
            binding.agent !== snap.agent || binding.scope !== snap.scope ||
            isPairedIde() !== snap.pairedIde ||
            !(binding.providers ?? []).some((one) => one.id === provider.id)) {
          closePickerSheet();
          fail("assistant.changed");
          return;
        }
        if (provider.id === binding.agent) {
          dismiss();
          return;
        }
        if (isPairedIdeId(provider.id) || chosen() && !losesNothing(provider)) confirmSwitch(provider, snap);
        else void select(provider.id, snap);
      }, provider.id === binding.agent ? "ok" : null);
      item.dataset.providerId = provider.id;
      item.dataset.providerMode = mode;
      if (showBadge) item.setAttribute("aria-label", `${teamName(provider)}, ${badge}`);
      return item;
    });
  }

  function picker(options = null) {
    if (binding?.inCall || checking === "call") return fail("call.active");
    const snap = {
      key: binding?.key,
      agent: binding?.agent,
      scope: binding?.scope,
      pairedIde: isPairedIde(),
      gen: generation,
    };
    const seq = ++pickerSeq;
    const intro = node("p", "work-sub", t(isDirectId(binding?.agent) ? "assistant.separateAis" : "assistant.separate"));
    sheet(t("assistant.pick"), intro,
      ...providerChoices(snap), ...(device ? [accountChoice()] : []), ...(options ? [options] : []),
      ...(chosen() ? [button("work-choice", t("assistant.end"), () => confirmSwitch(null, snap), "close")] : []));
    const dialog = intro.closest("dialog");
    pickerDialog = dialog;
    dialog?.addEventListener("close", () => {
      if (pickerDialog === dialog) pickerDialog = null;
      if (seq === pickerSeq) pickerSeq++;
    }, { once: true });
  }

  function confirmSwitch(provider, snapshot = null) {
    const snap = snapshot ?? {
      key: binding?.key,
      agent: binding?.agent,
      scope: binding?.scope,
      pairedIde: isPairedIde(),
      gen: generation,
    };
    const toIde = !!provider && isPairedIdeId(provider.id);
    const resume = toIde && provider.id === binding?.pendingProvider;
    const hadChat = !!chosen();
    // The phone keeps its own chats; a PC begins anew when chosen again.
    const kept = isDirectId(binding?.agent);
    const headingKey = toIde
      ? (hadChat ? "assistant.switchIdeTitle" : "assistant.useIdeTitle")
      : kept ? "assistant.leave" : "assistant.switch";
    const noteText = toIde
      ? t(hadChat ? "assistant.switchIdeNote" : "assistant.useIdeNote", { name: provider.name })
      : t(kept ? "assistant.leaveNote" : "assistant.switchNote");
    const seq = ++pickerSeq;
    const confirmBtn = button("work-primary", providerDisplayName(provider), () => {
      if (seq !== pickerSeq || !binding || snap.gen !== generation ||
          binding.key !== snap.key || binding.agent !== snap.agent || binding.scope !== snap.scope ||
          isPairedIde() !== snap.pairedIde ||
          (provider && !(binding.providers ?? []).some((one) => one.id === provider.id))) {
        closePickerSheet();
        fail("assistant.changed");
        return;
      }
      void select(provider?.id ?? null, snap, resume);
    });
    if (toIde) confirmBtn.dataset.confirmDestination = "ide";
    sheet(t(headingKey), node("p", "work-sub", noteText),
      confirmBtn,
      button("work-choice", t("work.cancel"), dismiss));
    const dialog = confirmBtn.closest("dialog");
    pickerDialog = dialog;
    dialog?.addEventListener("close", () => {
      if (pickerDialog === dialog) pickerDialog = null;
      if (seq === pickerSeq) pickerSeq++;
    }, { once: true });
  }

  async function select(agent, snapshot = null, resume = false) {
    // The phone's own conversation starts and ends on the phone, the PC away.
    const local = isDirectId(agent) || (agent === null && !!binding?.direct);
    if (pending || !binding) return;
    if (snapshot && (snapshot.gen !== generation || binding.key !== snapshot.key ||
        binding.agent !== snapshot.agent || binding.scope !== snapshot.scope ||
        isPairedIde() !== snapshot.pairedIde)) {
      closePickerSheet();
      fail("assistant.changed");
      return;
    }
    if (!local && pcUnavailable()) {
      closePickerSheet();
      fail("assistant.unavailable");
      return;
    }
    closePickerSheet();
    dismiss();
    const start = generation;
    const expectedKey = binding.key;
    const expectedAgent = binding.agent;
    const expectedScope = binding.scope;
    pending = true;
    paintInput();
    const { status, value } = await request(endpoint, { action: resume ? "resume" : "select", key: expectedKey, agent });
    if (start !== generation) return;
    pending = false;
    if (!binding || binding.key !== expectedKey || binding.agent !== expectedAgent || binding.scope !== expectedScope) {
      fail("assistant.changed");
      return;
    }
    if (status === 200 && value?.agent === agent) {
      clear();
      // The name is the phone's: it stays across a switch of provider,
      // except on a paired IDE session which carries no local phone name.
      const nextPairedIde = isPairedIde(value);
      binding = {
        providers: Array.isArray(value.providers) ? value.providers : binding.providers,
        ...(nextPairedIde ? {} : { nameMax: binding.nameMax }),
        ...value,
        ...(nextPairedIde ? { name: null, nameMax: 0 } : { name: named(value) }),
      };
      const goesOn = resume || value.resumed;
      seen = !goesOn;
      render();
      if (goesOn) void read();
    } else {
      fail(value?.error === "action-changed" ? "answer.changed" : "assistant.changed");
    }
    void refresh();
  }

  // Whether the assistant names any model or effort to pick from.
  const some = (values) => Array.isArray(values) && values.length > 0;
  const hasModelId = (value) => typeof value === "string" && value.trim().length > 0;
  const validModelListState = (value) => MODEL_LIST_STATES.has(value) ? value : "";
  const isPhoneDirectOpenAI = (target = binding) => !!(device && target?.direct && target?.agent === "direct:openai");
  const modelChoicesOf = (values) => {
    const seen = new Set();
    const out = [];
    if (!Array.isArray(values)) return out;
    for (const one of values) {
      if (typeof one === "string" && one.length > 0 && !seen.has(one)) {
        seen.add(one);
        out.push(one);
      }
    }
    return out;
  };
  function closeOptionsSheet() {
    optionsSeq++;
    const dialog = optionsDialog;
    optionsDialog = null;
    if (dialog?.isConnected) {
      dialog.close();
      dialog.remove();
    }
  }
  const offersOptions = () => some(binding?.models) || some(binding?.efforts)
    || (isPhoneDirectOpenAI() && (!!validModelListState(binding?.modelListState) || hasModelId(binding?.model)));

  // An effort in words; a rung this page has no word for shows as it is named.
  function effortLabel(effort) {
    const key = `effort.${effort || "auto"}`;
    const word = t(key);
    return word === key ? String(effort) : word;
  }

  // The assistant answers with the model and effort the person picks here;
  // with none picked the provider's own default answers, and a road that
  // takes no effort shows only its model.
  function optionsLabel(brief = false) {
    const model = hasModelId(binding.model) ? binding.model : t("effort.auto");
    return some(binding.efforts) && !(brief && (binding.effort || "auto") === "auto") ? `${model} · ${effortLabel(binding.effort)}` : model;
  }

  // What the phone says it offers now: a list it read live replaces its own.
  function adopt(value, expected = null) {
    if (!value || !binding || value.key !== binding.key) return false;
    if (expected && (binding.key !== expected.key || binding.scope !== expected.scope ||
        binding.agent !== expected.agent || !!binding.direct !== expected.direct)) {
      return false;
    }
    if ("agent" in value && value.agent !== undefined && value.agent !== binding.agent) return false;
    if ("scope" in value && value.scope !== undefined && value.scope !== binding.scope) return false;
    const phoneOpenAI = isPhoneDirectOpenAI();
    const state = phoneOpenAI ? validModelListState(value.modelListState) : "";
    const hasLists = Array.isArray(value.models) || Array.isArray(value.efforts);
    const hasDirectModel = phoneOpenAI && "model" in value && hasModelId(value.model);
    if (!hasLists && !state && !hasDirectModel) return false;
    if ("model" in value) binding.model = value.model;
    if (Array.isArray(value.models)) binding.models = value.models;
    if ("effort" in value) binding.effort = value.effort;
    if (Array.isArray(value.efforts)) binding.efforts = value.efforts;
    if (phoneOpenAI && "modelListState" in value) {
      if (state) binding.modelListState = state;
      else delete binding.modelListState;
    }
    return true;
  }

  // The sheet opens on what the page holds; a list the phone reads live
  // fills it in when it lands.
  async function chooseOptions() {
    if (choosing || pending || waiting || !binding) return;
    const expected = {
      key: binding.key,
      agent: binding.agent,
      scope: binding.scope,
      direct: !!binding.direct,
    };
    const start = generation;
    const phoneOpenAI = isPhoneDirectOpenAI();
    const list = node("div", phoneOpenAI ? "work-options-body" : "");
    let dialog = null;
    let loading = false;
    let viewState = phoneOpenAI ? (validModelListState(binding.modelListState) || "idle") : "";
    let activeSeq = 0;

    const sameContext = () => !!(binding && start === generation &&
      binding.key === expected.key && binding.agent === expected.agent &&
      binding.scope === expected.scope && !!binding.direct === expected.direct);
    const isSheetLive = () => !!(dialog && optionsDialog === dialog && dialog.isConnected &&
      dialog.open && !dialog.classList.contains("work-leaving") && list.isConnected);

    const pickOption = (field, value) => {
      if (!sameContext()) {
        closeOptionsSheet();
        return;
      }
      void setOptions({ [field]: value });
    };

    const fillPlain = () => {
      const choices = (field, values, label) => values.map((one) => button("work-choice", label(one),
        () => pickOption(field, one), one === binding[field] ? "ok" : null));
      list.replaceChildren(
        ...(some(binding.models) ? [node("p", "work-sub", t("assistant.model")),
          ...choices("model", binding.models, (model) => model)] : []),
        ...(some(binding.efforts) ? [node("p", "work-sub", t("assistant.effort")),
          ...choices("effort", ["auto", ...binding.efforts], effortLabel)] : []),
      );
    };

    const modelSection = phoneOpenAI ? node("section", "work-options-section") : null;
    const modelHeadingId = phoneOpenAI ? `work-models-heading-${optionsSeq + 1}` : "";
    const modelHeading = phoneOpenAI ? node("p", "work-group", t("assistant.model")) : null;
    if (modelHeading) modelHeading.id = modelHeadingId;
    const statusLine = phoneOpenAI ? node("p", "work-sub work-model-status") : null;
    if (statusLine) {
      statusLine.setAttribute("role", "status");
      statusLine.setAttribute("aria-live", "polite");
    }
    const modelListHost = phoneOpenAI ? node("div") : null;
    const effortSection = phoneOpenAI ? node("section", "work-options-section") : null;
    if (phoneOpenAI) {
      modelSection.append(modelHeading, statusLine, modelListHost);
      list.append(modelSection, effortSection);
    }

    const fillPhoneOpenAI = () => {
      const listed = modelChoicesOf(binding.models);
      const shownModels = listed.length ? listed : (hasModelId(binding.model) ? [binding.model] : []);
      const state = loading ? "loading" : viewState;
      modelSection.dataset.modelListState = state;
      modelSection.setAttribute("aria-busy", String(loading));

      let statusText = "";
      if (loading) {
        statusText = t("assistant.modelsLoading");
      } else if (state === "live") {
        statusText = shownModels.length ? "" : t("assistant.modelsEmpty");
      } else if (state === "cached") {
        statusText = shownModels.length ? t("assistant.modelsCached") : t("assistant.modelsEmpty");
      } else {
        statusText = shownModels.length ? t("assistant.modelsUnavailable") : t("assistant.modelsEmpty");
      }
      statusLine.dataset.state = state;
      statusLine.textContent = statusText;
      statusLine.hidden = !statusText;

      if (shownModels.length) {
        const ul = node("ul", "work-model-list");
        ul.setAttribute("aria-labelledby", modelHeadingId);
        for (const modelId of shownModels) {
          const selected = modelId === binding.model;
          const label = node("span", "work-model-id", modelId);
          const btn = button("work-choice work-model-option", label, () => pickOption("model", modelId));
          btn.dataset.modelId = modelId;
          btn.setAttribute("aria-pressed", String(selected));
          if (selected) btn.append(icon("ok"));
          ul.append(node("li", "", btn));
        }
        modelListHost.replaceChildren(ul);
      } else {
        modelListHost.replaceChildren();
      }

      if (!loading && (state !== "live" || !shownModels.length)) {
        const retry = button("work-choice work-model-retry", t("assistant.modelsRetry"), () => {
          if (loading) return;
          if (!sameContext()) {
            closeOptionsSheet();
            return;
          }
          void fetchOptions();
        });
        retry.dataset.modelRetry = "true";
        modelListHost.append(retry);
      }

      if (some(binding.efforts)) {
        effortSection.hidden = false;
        const effortButtons = ["auto", ...binding.efforts].map((one) => {
          const selected = one === (binding.effort || "auto");
          const btn = button("work-choice", effortLabel(one), () => pickOption("effort", one), selected ? "ok" : null);
          btn.setAttribute("aria-pressed", String(selected));
          return btn;
        });
        effortSection.replaceChildren(node("p", "work-group", t("assistant.effort")), ...effortButtons);
      } else {
        effortSection.hidden = true;
        effortSection.replaceChildren();
      }
    };

    const fill = phoneOpenAI ? fillPhoneOpenAI : fillPlain;

    async function fetchOptions() {
      if (!sameContext()) return;
      const seq = ++optionsSeq;
      activeSeq = seq;
      if (phoneOpenAI) {
        loading = true;
        fill();
      }
      const { status, value } = await request(endpoint, { action: "options", key: expected.key });
      if (seq !== optionsSeq || !sameContext() || !isSheetLive()) return;
      if (phoneOpenAI) {
        loading = false;
        if (status === 200 && adopt(value, expected)) {
          const nextState = validModelListState(value?.modelListState);
          viewState = nextState || (modelChoicesOf(binding.models).length ? "live" : "unavailable");
          fill();
          paintInput();
        } else {
          viewState = "unavailable";
          fill();
        }
        return;
      }
      if (status === 200 && adopt(value, expected)) {
        fill();
        paintInput();
      }
    }

    if (hasHome()) picker(list);
    else sheet(t("assistant.options"), list);
    dialog = list.closest("dialog");
    optionsDialog = dialog;
    dialog?.addEventListener("close", () => {
      if (optionsDialog === dialog) optionsDialog = null;
      if (activeSeq && activeSeq === optionsSeq) optionsSeq++;
    }, { once: true });

    if (!phoneOpenAI) fill();
    void fetchOptions();
  }

  async function setOptions(change) {
    if (choosing || pending || waiting || !binding) return;
    const expected = {
      key: binding.key,
      agent: binding.agent,
      scope: binding.scope,
      direct: !!binding.direct,
    };
    closeOptionsSheet();
    const start = generation;
    const seq = ++optionsSeq;
    choosing = true;
    paintInput();
    const { status, value } = await request(endpoint, { action: "setOptions", key: expected.key, ...change });
    if (start !== generation) return;
    if (seq === optionsSeq) choosing = false;
    if (seq !== optionsSeq || !binding || binding.key !== expected.key ||
        binding.agent !== expected.agent || binding.scope !== expected.scope ||
        !!binding.direct !== expected.direct) {
      paintInput();
      return;
    }
    failure = status === 200 && adopt(value, expected) ? "" : "assistant.optionsFailed";
    paintInput();
  }

  // Only the installed assistant owns local names and relationships. PC
  // bindings and older app bundles keep the original rename control.
  const nameable = () => !isPairedIde() && typeof binding?.name === "string" && binding.nameMax > 0;
  const displayName = () => nameable() && binding.name || (binding?.direct && binding.defaultName) || t("work.assistant");
  const speakerName = () => alias(chosen()) || binding?.direct && (binding.name || binding.defaultName) || chosen()?.name;
  const recipientName = id => {
    const provider = binding?.providers?.find(p => p.id === id);
    return alias(provider) || provider?.name || String(id).replace(/^direct:/, "");
  };
  function replyHeading(via) {
    const head = context.replyHead(via ? recipientName(via) : speakerName());
    if (via) head.firstElementChild.dataset.via = via;
    return head;
  }
  const placeholderName = () => isPairedIde() ? `${chosen().name} (${t("assistant.onIde")})` : speakerName();
  const home = device ? self.phoneTeamHome?.(context, {
    binding: () => binding, people: () => [chosen(), ...teammates()], teamStamp,
    name: displayName, alias, rename, personalize: () => personalize(), memoryRow, threads, chooseTeam, accounts, activeTeam: () => activeTeam(), robot,
    events: () => turns, report: () => teamReport?.data ?? lastReport, attachComparison,
    card: data => teamCard(data, true),
    busy: () => pending || waiting || asking || listening || liveVoice,
    save: async (change) => {
      const value = await threadAction({ action: "setTeamProfile", ...change });
      if (value?.error === "team-name") return "team.invalidName";
      if (!value?.saved || !binding?.direct || value.scope !== binding.scope || value.key !== binding.key) {
        return "team.saveFailed";
      }
      binding.teamProfiles = value.teamProfiles;
      paintInput();
      if (change.id === binding.agent && "name" in change) paintTitle();
      if (change.look) for (const face of root.querySelectorAll(".work-zero[data-of]")) dress(face, face.dataset.of);
      return "";
    },
  }) : null;
  const hasHome = () => home && binding?.direct && !!binding.teamProfiles && !!chosen();
  const crewFaces = () => teammates().length ? home.crew() : icon("people");
  const titleAction = (name) => hasHome() ? t("team.home", { name }) : `${t("assistant.rename")}: ${name}`;
  function openHome() {
    // The keyboard can resize the log before its pending scroll event.
    // Commit the actual position before the sheet takes focus.
    sticky.settle(sticky.pinned());
    home.open(root);
  }

  // Selection is local draft state. Only a typed, explicitly sent follow-up
  // may carry this visible quote, never an approval, a voice turn or a PC.
  function attachComparison(box, turn) {
    if (!binding?.direct || !self.phoneComparison) return;
    self.phoneComparison.attach(box, turn, root, summary => {
      if (!binding?.direct || !ready() || !visible || pending || asking || liveVoice) return;
      nextChoice = t("compare.selected", { choice: summary });
      haptic?.();
      paintInput();
    });
  }
  function withChoice(words) {
    return words && nextChoice && binding?.direct && !photo && !pickedSkill
      ? words + "\n\n" + nextChoice : words;
  }
  function heading() {
    const name = displayName();
    if (!hasHome() && !nameable()) return node("h2", "work-subheading", name);
    const label = node("span", "work-options-label", name);
    title = button("work-chat-name", hasHome() ? robot(binding.agent) : label, hasHome() ? openHome : rename);
    title.setAttribute("aria-label", titleAction(name));
    if (!hasHome()) return node("h2", "work-subheading", title);
    title.append(icon("house"));
    return node("div", "work-line work-nameplate", title, node("div", "work-nameplate-words", node("h2", "work-subheading", label)));
  }

  function updateHubBadge() {
    if (!hubBtn) return;
    const active = (binding?.mcpCount ?? 0) > 0 || !!binding?.imapEmail;
    hubBtn.dataset.hubActive = active ? "true" : "false";
    let badge = hubBtn.querySelector(".work-hub-badge");
    if (active && !badge) {
      badge = node("span", "work-hub-badge");
      badge.setAttribute("aria-hidden", "true");
      hubBtn.append(badge);
    } else if (!active && badge) {
      badge.remove();
    }
  }

  function render() {
    home?.close();
    if (turns.length && sticky && log?.isConnected) readingPosition = sticky.position();
    root.replaceChildren();
    title = null;
    context.renameTab(displayName());
    const agent = chosen();
    const paired = isPairedIde();
    const showPickMode = !!agent && (paired || (binding.direct && hasIdeProviders()));
    const pickMode = agent ? providerMode(agent.id) : "";
    const pickModeText = agent ? providerModeLabel(agent.id) : "";
    const pick = agent ? button("work-picker",
      node("span", "work-options-label", showPickMode ? `${teamName(agent)} · ${pickModeText}` : teamName(agent)),
      () => picker()) : null;
    if (pick) {
      pick.prepend(context.agentMark(agent.id, agent.name));
      pick.append(icon("down"));
      if (showPickMode) {
        pick.dataset.destination = pickMode;
        pick.setAttribute("aria-label", `${t("assistant.pick")}: ${agent.name} (${pickModeText})`);
      }
    }
    const controls = device && agent && !paired ? ["device.settings", access] : ["work.permissions", permissions];
    // One row for one hand: a new conversation, and the ones the phone keeps,
    // sit by the title. A PC keeps no list the phone could show.
    const shortcuts = [];
    if (agent) {
      shortcuts.push(["assistant.newChat", newChat, "newChat"]);
      if (binding.direct) shortcuts.push(["assistant.threads", threads, "history"]);
    }
    if (device) shortcuts.push(["hub.title", () => openConnectionsHub("mcp"), "hub"]);
    if (agent || (!standalone && !binding?.direct)) shortcuts.push([...controls, "settings"]);
    const header = node("header", "work-line work-chat-head");
    const start = () => device("home");
    if (hasHome()) header.append(button("work-icon work-past", t("assistant.threads"), threads, "history", true));
    else if (standalone && device) header.append(button("work-icon work-home", t("assistant.home"), start, "back", true));
    header.append(heading());
    if (pick && !hasHome()) header.append(pick);
    hubBtn = null;
    if (hasHome()) {
      const menu = () => {
        const row = ([word, run, glyph]) => button("work-choice", t(word), () => { dismiss(); run(); }, glyph);
        const [first, ...rest] = shortcuts.filter(([word]) => word !== "assistant.threads");
        if (standalone) rest.push(["assistant.home", start, "back"]);
        sheet(t("team.actions"), row(first), ...memoryRow(),
          ...[["team.edit", chooseTeam, "people"], ["team.profiles", home.edit, "edit"], ...rest].map(row));
      };
      hubBtn = button("work-icon work-hub-btn work-chat-more", t("team.actions"), menu, "more", true);
      header.append(hubBtn);
    } else {
      for (const [word, run, glyph] of shortcuts) {
        const item = button("work-icon", t(word), run, glyph, true);
        if (glyph === "hub") {
          hubBtn = item;
          item.classList.add("work-hub-btn");
          item.dataset.openHub = "true";
        }
        header.append(item);
      }
    }
    updateHubBadge();
    root.append(header);
    accessBanner = node("div", "");
    accessBanner.hidden = true;
    ideHint = null;
    callView = node("section", "work-call");
    callView.hidden = true;
    log = node("div", "work-log");
    log.tabIndex = 0;
    log.setAttribute("aria-label", displayName());
    sticky = follower(log, opening);
    note = node("p", "work-sub");
    note.setAttribute("role", "status");
    caption = node("p", "work-caption");
    caption.hidden = true;
    barge = device ? button("work-voice-barge", t("assistant.bargeIn"), bargeIn, "mic") : null;
    if (barge) {
      barge.dataset.voiceBarge = "true";
      barge.hidden = true;
    }
    voiceGear = device ? button("work-voice-settings-live", t("voice.settingsShort"), () => openVoiceSettings(), "settings") : null;
    if (voiceGear) {
      voiceGear.dataset.voiceSettingsLive = "true";
      voiceGear.hidden = true;
    }
    liveBar = device ? node("div", "work-voice-live-bar", barge, voiceGear) : null;
    if (liveBar) liveBar.hidden = true;
    requests = node("section", "work-requests");
    requests.setAttribute("aria-live", "polite");
    requests.setAttribute("aria-label", t("answer.pending"));
    root.append(accessBanner, callView, node("div", "work-log-wrap", log, sticky.down), requests, caption, ...(liveBar ? [liveBar] : []), note);
    if (!chosen()) {
      editor = send = mic = talk = null;
      const available = !!binding?.providers?.length;
      const explanation = binding
        ? t(available ? "assistant.separate" : binding.direct ? "assistant.phoneNone" : "assistant.none")
        : device ? t("assistant.phoneNone") : context.accessHint("assistant.grant");
      // Offer each account directly and keep sign-in local to the phone.
      log.append(node("div", "work-greeting", robot(),
        node("h3", "", t("assistant.pick")), empty(explanation)),
        node("div", "work-choices", ...providerChoices(), ...device ? [accountChoice()] : [],
          ...!device && !available ? [button("work-primary", t("work.permissions"), permissions, "settings")] : []));
      say("");
      return;
    }
    // Enter sends; it never stops a reply being written.
    editor = entry(t("assistant.placeholder", { name: placeholderName() }),
      () => send?.dataset.stop !== "true" && submit(), 1);
    editor.value = text;
    // A suggestion consumes Return before the composer's send shortcut.
    editor.addEventListener("keydown", event => {
      if (event.isComposing || event.keyCode === 229 || !skillBar?.dataset.mentions) return;
      const options = [...skillBar.querySelectorAll("[data-mention]")];
      const at = options.findIndex(item => item.dataset.active);
      if (event.key === "Escape" && skillBar.dataset.mentions === "pick") {
        event.preventDefault();
        event.stopImmediatePropagation();
        literalDraft = true;
        paintInput();
      } else if (options.length && ["ArrowDown", "ArrowUp"].includes(event.key)) {
        event.preventDefault();
        const next = options[(at + (event.key === "ArrowDown" ? 1 : at < 0 ? 0 : -1) + options.length) % options.length];
        if (at >= 0) delete options[at].dataset.active;
        next.dataset.active = "true";
        next.scrollIntoView({ block: "nearest", inline: "nearest" });
      } else if (options.length && !event.shiftKey && ["Enter", "Tab"].includes(event.key)) {
        event.preventDefault();
        event.stopImmediatePropagation();
        if (!event.repeat) options[Math.max(at, 0)].click();
      }
    }, true);
    editor.enterKeyHint = "send";
    editor.addEventListener("input", () => {
      if (liveVoice) stopAudio();
      // The PC types a single command. Phone models can receive paragraphs.
      if (!binding.direct && editor.value.includes("\n")) {
        const caret = editor.selectionStart;
        editor.value = editor.value.replaceAll("\n", " ");
        editor.setSelectionRange(caret, caret);
      }
      text = editor.value;
      if (!text.trim() || (typeof literalDraft === "string" && !text.startsWith(literalDraft)) ||
          (literalDraft === true && !/[@＠]/.test(text))) literalDraft = false;
      if (pickedSkill && !text.startsWith(pickedSkill)) pickedSkill = "";
      if (!text.trim()) imported = false;
      skillDismissed = false;
      failure = "";
      paintInput();
    });
    editor.addEventListener("keydown", (event) => {
      if (event.key === "Escape" && skillBar && !skillBar.hidden && !skillBar.dataset.mentions) {
        event.preventDefault();
        skillDismissed = true;
        hideSkills();
      }
    });
    editor.addEventListener("paste", (event) => {
      const file = findClipboardImageFile(event.clipboardData);
      if (!file) {
        // WebKit may expose an image type without a File. Only an actual
        // paste may invoke the native fallback, never a keystroke or focus.
        if (device && event.isTrusted && Array.from(event.clipboardData?.types ?? []).some(type => type.startsWith("image/"))) {
          event.preventDefault();
          void pasteClipboardImage();
        }
        return;
      }
      event.preventDefault();
      if (photo) {
        failure = "apps.photoExists";
        paintInput();
        return;
      }
      const start = generation;
      const expectedKey = binding?.key;
      void encodePastedImage(file).then((base64) => {
        if (start !== generation || !visible || !editor || binding?.key !== expectedKey) return;
        if (!base64) {
          failure = "assistant.noPhoto";
          paintInput();
          return;
        }
        attach("photo", base64);
      });
    });
    send = button("work-send", t("assistant.send"), once(submit), "up", true);
    mic = button("work-icon", t("assistant.voice"), voice, "mic", true);
    // Live voice takes the send button's place while there is nothing to send.
    talk = device ? button("work-live-voice", t("assistant.liveVoice"), () => {
      if (!liveVoice) return use("listen", startLive);
      stopAudio();
      if (teamReport && waiting) void stopReply();
      paintInput();
    }, "voice", true) : null;
    const options = button("work-icon", t("assistant.actions"), deviceMenu, "plus", true);
    const compose = node("div", "work-editor", options, editor);
    measuredDraft = null;
    if (binding.direct) {
      expandDraft = button("work-expand-draft", t("assistant.editDraft"), editDraft, "expand", true);
      expandDraft.hidden = true;
      compose.append(expandDraft);
    } else expandDraft = null;
    if (device) compose.append(mic, talk);
    compose.append(send);
    ideHint = node("div", "work-ide-hint");
    ideHint.dataset.idePhoneHint = "true";
    ideHint.hidden = true;
    attachment = node("div", "work-line work-attachment");
    optionsPill = button("work-options", "", () => offersOptions() ? chooseOptions() : picker());
    turnStatus = node("div", "work-turn-status", button("work-activity-open", "", showActivity));
    turnStatus.setAttribute("role", "status");
    turnStatus.setAttribute("aria-atomic", "true");
    turnStatus.hidden = true;
    teamButton = null;
    if (hasHome()) {
      // Under its name Zero says whose AI answers, or what it is doing now. The
      // faces beside it ask the whole team, and the chat gets the room below.
      teamButton = button("work-team-pick work-chat-crew", crewFaces(), once(toggleTeam));
      teamButton.append(node("span", "work-team-count"));
      header.querySelector(".work-nameplate-words").append(optionsPill, turnStatus);
      hubBtn.before(teamButton);
    }
    skillBar = node("div", "work-skill-bar");
    skillBar.hidden = true;
    skillBar.setAttribute("role", "listbox");
    skillBar.setAttribute("aria-label", t("assistant.skillsHint"));
    choiceChip = binding.direct ? button("work-comparison-chip", node("span"), () => {
      nextChoice = "";
      paintInput();
    }) : null;
    if (choiceChip) {
      choiceChip.append(icon("close"));
      choiceChip.hidden = true;
    }
    root.append(ideHint, attachment, ...(choiceChip ? [choiceChip] : []), ...(hasHome() ? [] : [optionsPill, turnStatus]), skillBar, compose);
    paintPhoto();
    paintCall();
    paintAccess();
    paintIdeHint();
    draw();
    paintInput();
    if (readingPosition) {
      sticky.restore(readingPosition);
      readingPosition = null;
    }
  }

  function paintIdeHint() {
    if (!ideHint) return;
    const directPhone = isPairedIde() ? (binding?.providers ?? []).find((p) => isDirectId(p.id)) : null;
    if (!directPhone) {
      ideHint.hidden = true;
      ideHint.replaceChildren();
      return;
    }
    ideHint.hidden = false;
    const switchBtn = button("work-ide-switch", t("assistant.switchToPhone"), once(() => {
      const target = (binding?.providers ?? []).find((p) => isDirectId(p.id));
      if (target) void select(target.id);
    }));
    switchBtn.dataset.switchPhone = directPhone.id;
    switchBtn.disabled = pending || !!binding?.inCall;
    ideHint.replaceChildren(node("p", "work-sub", t("assistant.ideToolsNote")), switchBtn);
  }

  function paintAccess() {
    if (!accessBanner) return;
    // Once declined, only an empty chat still offers it; the menu always does.
    if (!device || !binding?.direct || !chosen() || binding.automation === true ||
        binding.automation === false && (!seen || turns.length)) {
      accessBanner.hidden = true;
      accessBanner.replaceChildren();
      return;
    }
    accessBanner.hidden = false;
    if (binding.automation === false) {
      const allow = button("work-info", t("device.allowBanner"), access, "settings");
      allow.dataset.access = "off";
      accessBanner.replaceChildren(allow);
      return;
    }
    const allow = button("work-primary", t("device.allow"), once(() => applyAccess(true, [allow, later])), "ok");
    const later = button("work-choice", t("device.notNow"), once(() => applyAccess(false, [allow, later])));
    const box = node("section", "work-call",
      node("p", "", node("strong", "", t("device.grantTitle"))),
      node("p", "work-sub", t("device.grantBody")),
      node("div", "work-line work-ask-actions", allow, later));
    box.dataset.access = "prompt";
    accessBanner.replaceChildren(box);
  }

  function applyAutomationState(value, on) {
    binding.automation = on;
    binding.tools = value.tools;
    for (const name of ["appIds", "searchApps", "screenActions", "screenTargets", "screenTarget"]) {
      if (name in value) binding[name] = value[name];
      else delete binding[name];
    }
    if ("appPlatform" in value) {
      if (value.appPlatform === undefined) delete binding.appPlatform;
      else binding.appPlatform = value.appPlatform;
    }
    const grantedAccess = on ? validAppPlatform(value.appAccess) : "";
    if (grantedAccess) binding.appAccess = grantedAccess;
    else delete binding.appAccess;
    if ("gmail" in value) {
      if (value.gmail === "connected" || value.gmail === "off" || value.gmail === "unconfigured") {
        binding.gmail = value.gmail;
      } else {
        delete binding.gmail;
      }
    }
  }

  async function applyAccess(on, buttons) {
    if (!binding || buttons.some((one) => one.disabled)) return;
    const start = generation;
    storageSeq++;
    appSeq++;
    haptic?.();
    for (const one of buttons) {
      one.disabled = true;
      one.setAttribute("aria-busy", "true");
    }
    const key = binding.key;
    const answer = await request(endpoint, { action: "setAutomation", key, on });
    for (const one of buttons) {
      one.disabled = false;
      one.removeAttribute("aria-busy");
    }
    if (start !== generation || !binding) return;
    const value = answer.value;
    if (answer.status !== 200 || value?.key !== key || key !== binding.key ||
        value.automation !== on || !Array.isArray(value.tools)) {
      fail("device.changeFailed");
      syncSheetStorage?.(true);
      void refresh();
      return;
    }
    // One question at a time: the next one waits for another answer.
    if (binding.automation == null) memoryAsk ||= "later";
    applyAutomationState(value, on);
    if (!canShowStorage()) clearStorage(true);
    else storageSeq++;
    syncSheetStorage?.();
    appSheet?.sync({ moved: false, accessChanged: true, appChanged: true });
    paintAccess();
    if (value.saved === false) fail("device.unsaved");
    if (!on) {
      stopAudio(true);
      if (photo) removePhoto();
      if (card) void read();
    }
    if (!turns.length) draw();
    paintInput();
  }

  const CHART_EXCHANGES = Object.freeze(["NASDAQ", "NYSE", "AMEX", "KRX"]);

  function chartUrl(exchange, rawSymbol) {
    if (!CHART_EXCHANGES.includes(exchange) || typeof rawSymbol !== "string" || HAS_CTRL.test(rawSymbol)) return null;
    const symbol = rawSymbol.trim().replace(/[a-z]/g, (ch) => ch.toUpperCase());
    const valid = exchange === "KRX"
      ? /^[0-9][0-9A-Z]{5}$/.test(symbol)
      : /^[A-Z]{1,6}(?:\.[A-Z]{1,2})?$/.test(symbol);
    return valid ? `https://www.tradingview.com/symbols/${exchange}-${symbol}/` : null;
  }

  function chartChoice() {
    const item = button("work-choice", t("assistant.chart"), openChartSheet, "search");
    item.dataset.chartAction = "open";
    return item;
  }

  function openChartSheet() {
    if (!device || !chosen()) return;
    const exchangeId = "work-chart-exchange";
    const exchangeLabel = node("label", "", t("assistant.chartExchange"));
    exchangeLabel.htmlFor = exchangeId;
    const exchange = node("select", "work-entry");
    exchange.id = exchangeId;
    exchange.dataset.chartField = "exchange";
    for (const market of CHART_EXCHANGES) exchange.append(new Option(market, market));

    const symbolId = "work-chart-symbol";
    const symbolLabel = node("label", "", t("assistant.chartSymbol"));
    symbolLabel.htmlFor = symbolId;
    const symbol = entry(t("assistant.chartPlaceholder"), () => { if (!open.disabled) open.focus(); });
    symbol.id = symbolId;
    symbol.dataset.chartField = "symbol";
    symbol.setAttribute("aria-label", t("assistant.chartSymbol"));
    symbol.autocapitalize = "characters";
    symbol.spellcheck = false;
    symbol.maxLength = 12;

    const status = node("p", "work-sub");
    status.setAttribute("role", "status");
    status.dataset.chartStatus = "true";
    status.hidden = true;

    const setStatus = (key, isError) => {
      status.textContent = key ? t(key) : "";
      status.hidden = !key;
      if (isError && key) status.dataset.error = "true";
      else delete status.dataset.error;
    };

    const source = node("p", "work-sub", t("assistant.chartSource"));
    source.dataset.chartSource = "tradingview";

    const open = button("work-primary", t("assistant.chartOpen"), async (event) => {
      if (!event?.isTrusted || open.disabled) return;
      const url = chartUrl(exchange.value, symbol.value);
      if (!url) {
        setStatus("assistant.chartInvalid", true);
        return;
      }
      open.disabled = true;
      const res = await context.openLink(url, event, (key) => {
        if (status.isConnected) setStatus(key, !!key);
      });
      if (!open.isConnected) return;
      open.disabled = false;
      if (res.ok) dismiss();
    }, "next");
    open.dataset.chartAction = "submit";

    exchange.addEventListener("change", () => setStatus("", false));
    symbol.addEventListener("input", () => setStatus("", false));

    sheet(
      t("assistant.chart"),
      node("p", "work-group", exchangeLabel),
      exchange,
      node("p", "work-group", symbolLabel),
      symbol,
      source,
      status,
      open,
    );
    symbol.focus();
  }

  // Both the manual sheet and completed chat turns use the same source
  // list. Only a link the person picks can leave the app, via openLink.
  function webSources(rows, attach = false) {
    const urls = new Map();
    for (const value of rows) {
      const row = typeof value === "string" ? { url: value } : value;
      if (!context.publicAddress(row?.url)) continue;
      if (urls.has(row.url) && row.kind !== "page") continue;
      urls.set(row.url, row);
    }
    if (!urls.size) return null;
    const panel = node("details", "work-team-sources work-web-sources",
      node("summary", "", t("web.sources", { n: urls.size }), icon("down")));
    panel.open = attach;
    for (const [url, row] of urls) {
      const host = new URL(url).hostname;
      const title = typeof row.title === "string" ? row.title.trim() : "";
      const open = button("work-team-source work-web-source", "", (event) =>
        void context.openLink(url, event, say));
      const badge = t(row.kind === "page" ? "web.read" : "web.result");
      open.append(node("span", "", node("strong", "", title || host),
        node("small", "", title ? `${host} · ${badge}` : badge)), icon("next"));
      const line = node("div", "work-web-row", open);
      if (attach) {
        const add = button("work-icon", t("web.add"), () => preview(url), "plus", true);
        add.setAttribute("aria-label", `${t("web.add")} · ${host}`);
        line.append(add);
      }
      panel.append(line);
    }
    return panel;
  }

  // The places an answer names, on the phone's own map.
  function placesUnder(item, index) {
    const send = async (body) => {
      if (turns[index] !== item) return null;
      const { status, value } = await request(endpoint, { key: binding.key, index, ...body });
      return status === 200 ? value : null;
    };
    return self.phonePlaces(item.places.length, context, {
      ask: async (size) => (await send({ action: "placeMap", ...size }))?.map,
      open: async (how, place) => {
        if (!await send({ action: "openPlace", how, place })) fail("apps.error");
      },
    });
  }

  // Explicit lookups keep the chat, any team draft and model context apart.
  function checkWeb() {
    const { key, scope } = binding;
    const start = generation;
    const sites = searchSites();
    const where = node("select", "work-entry");
    where.setAttribute("aria-label", t("web.where"));
    if (canUseTool("web_search") || canUseTool("web_fetch")) where.append(new Option(t("web.title"), ""));
    for (const id of sites) where.append(new Option(t("app." + id), id));
    const field = entry(t("web.query"), () => submit.click());
    field.type = "search";
    const result = node("div", "work-web-results");
    const notice = node("p", "work-sub", t("web.private"));
    notice.setAttribute("role", "status");
    const wire = () => /^https?:\/\//i.test(field.value.trim()) ? "web_fetch" : "web_search";
    function refreshButton() {
      const app = where.value;
      field.placeholder = t(app ? "web.siteTerms" : "web.query");
      field.setAttribute("aria-label", field.placeholder);
      if (app) {
        submit.textContent = t("tool.name.app_search");
        submit.disabled = !field.value.trim() || !searchSites().includes(app) || pending || waiting || asking;
        notice.textContent = t("web.siteHint");
        return;
      }
      const type = wire();
      submit.textContent = t("tool.name." + type);
      submit.disabled = !field.value.trim() || !canUseTool(type);
      notice.textContent = field.value.trim() && !canUseTool(type) ? t("device.off") : t("web.private");
    }
    const submit = button("work-primary", "", async () => {
      if (submit.disabled || start !== generation || key !== binding?.key) return;
      const app = where.value;
      const tool = wire();
      const input = field.value.trim();
      if (app && (!searchSites().includes(app) || pending || waiting || asking)) return;
      if (!app && tool === "web_fetch" && !context.publicAddress(input)) {
        notice.textContent = t("link.unsupported");
        return;
      }
      field.blur();
      where.disabled = field.disabled = submit.disabled = true;
      result.replaceChildren();
      notice.textContent = t("tool.working", { tool: submit.textContent });
      if (app && (listening || liveVoice)) stopAudio();
      const { status, value } = await request(endpoint, app
        ? { action: "appSearch", key, app, query: input }
        : { action: "checkWeb", key, tool, input });
      if (!field.isConnected || start !== generation || key !== binding?.key || scope !== binding.scope) return;
      where.disabled = field.disabled = false;
      refreshButton();
      if (status !== 200 || value?.key !== key || value.scope !== scope) {
        notice.textContent = t(status === 400 ? "web.invalid" : value?.error === "phone-access-off" ? "device.off" : "web.failed");
        return;
      }
      if (app) {
        if (value.text && searchSites().includes(app)) {
          const added = insertDraftText(value.text);
          if (!added.ok) notice.textContent = added.error;
        }
        return;
      }
      const links = webSources(value.sources ?? [], true);
      if (!links) {
        notice.textContent = t("web.empty");
        return;
      }
      result.append(links);
      if (value.excerpt) result.append(node("p", "work-web-excerpt", value.excerpt + (value.truncated ? "…" : "")));
    });
    field.addEventListener("input", refreshButton);
    where.addEventListener("change", () => {
      result.replaceChildren();
      refreshButton();
    });
    refreshButton();
    sheet(t("web.title"), ...(sites.length ? [where] : []), field, notice, submit, result);
    field.focus();
  }

  // Expand the existing field in place, so editing is never a second copy
  // of a draft and returning to the chat doesn't submit it.
  function editDraft() {
    if (!editor || !expandDraft) return;
    const expanded = editor.classList.toggle("work-draft-expanded");
    expandDraft.setAttribute("aria-pressed", String(expanded));
    expandDraft.setAttribute("aria-label", t(expanded ? "assistant.foldDraft" : "assistant.editDraft"));
    expandDraft.replaceChildren(icon(expanded ? "down" : "expand"));
    editor.focus({ preventScroll: true });
  }

  function imageStudio() {
    if (!device || !binding?.direct || !ready() || waiting || pending || asking) return;
    dismiss();
    const key = binding.key;
    const draft = text.trim();
    if (draftIssue(draft)) return paintInput();
    void device("imageStudio", { key, text: draft, ...(photo ? { photo: photo.data } : {}) }).then(({ status }) => {
      if (binding?.key === key && status !== 200) fail("apps.unavailable");
    });
  }

  // Keep the site separate from the goal sent to the selected phone AI.
  function startScreenTask() {
    if (!device || !binding?.direct || !binding.screenActions || !ready() || pending || waiting || asking || photo) return;
    const stamp = teamStamp();
    const address = entry(t("screen.site"), () => goal.focus());
    address.type = "url";
    address.autocapitalize = "none";
    address.spellcheck = false;
    const goal = entry(t("screen.goal"), () => goal.blur(), 2);
    const url = text.match(/https:\/\/[^\s<>"`]+/iu)?.[0]?.replace(/[.,!?)]+$/, "");
    address.value = url || "";
    goal.value = (url ? text.replace(url, "") : text).trim();
    const notice = node("p", "work-sub");
    notice.setAttribute("role", "status");
    const valid = () => {
      const plan = addressDraft(goal.value);
      const actor = plan?.targets[0] || chosen();
      const problem = plan?.incomplete || plan?.targets.length > 1 ? t("screen.one") :
        address.value && !context.publicAddress(address.value.trim()) ? t("link.unsupported") :
        draftIssue(goal.value.trim());
      notice.textContent = problem || t("screen.explain", { name: actor && teamName(actor) });
      run.disabled = !goal.value.trim() || !address.value.trim() || !!problem;
      return !run.disabled;
    };
    const run = button("work-primary", t("screen.open"), event => {
      if (!event.isTrusted || !valid()) return;
      if (stamp !== teamStamp() || pending || waiting || asking || photo || !binding?.screenActions) {
        notice.textContent = t("assistant.changed");
        return;
      }
      if (liveVoice || listening) stopAudio();
      dismiss();
      text = editor.value = goal.value;
      void post(text, { screenUrl: address.value.trim() });
    }, "next");
    address.addEventListener("input", valid);
    goal.addEventListener("input", valid);
    valid();
    sheet(t("screen.task"), address, goal, notice, run);
    (address.value ? goal : address).focus();
  }

  // What people add most comes first and largest; nothing else moves out of
  // the sheet for it.
  function deviceMenu() {
    if (!device) return sheet(t("assistant.actions"), empty(t("assistant.appOnly")));
    const pictures = node("div", "work-attach", choice("photo"), choice("camera"));
    const items = [pictures, ...["pasteImage", "location", "today", "addEvent"].map(choice), ...numbers()];
    if (searchSites().length || canUseTool("web_search") || canUseTool("web_fetch")) {
      const search = button("work-choice", t("web.title"), checkWeb, "search");
      search.dataset.webAction = "open";
      items.push(search);
    }
    if (binding?.direct && !isPairedIde() && !activeTeam()) {
      const document = button("work-choice", t("web.document"), async (event) => {
        if (!event.isTrusted || !ready() || pending || waiting || asking || activeTeam()) return;
        if (photo) return fail("apps.photoExists");
        const start = generation;
        const key = binding.key;
        dismiss();
        if (listening || liveVoice) stopAudio();
        const { status, value } = await device("pickDocument", {});
        if (start !== generation || !visible || !ready() || binding?.key !== key || activeTeam() || status === 204) return;
        if (status !== 200) return fail("web.fileError");
        if (value?.photo) attach("document", value.photo);
        else if (!value?.text || !insertDraftText(value.text).ok) fail("web.fileError");
      }, "folder");
      document.dataset.fileAction = "open";
      pictures.append(document);
    }
    if (binding?.direct && binding.imageStudio) {
      const create = button("work-choice", t("assistant.createImage"), event => {
        if (event.isTrusted) imageStudio();
      }, "assistant");
      create.dataset.createImage = "true";
      create.disabled = pending || waiting || asking;
      items.push(create);
    }
    if (binding?.direct && chosen()) {
      const invite = button("work-choice", t("mention.invite"), () => {
        dismiss();
        if (!editor || pending || asking || waiting || !ready()) return;
        if (listening || liveVoice) stopAudio();
        literalDraft = false;
        const plan = addressDraft(text);
        let cursor = plan?.incomplete?.end ?? plan?.tags.at(-1)?.end ?? 0;
        if (!plan?.incomplete) {
          const before = cursor ? " @" : "@";
          const tail = text.slice(cursor);
          text = editor.value = text.slice(0, cursor) + before + (tail && !/^\s/.test(tail) ? " " : "") + tail;
          cursor += before.length;
        }
        editor.focus({ preventScroll: true });
        editor.setSelectionRange(cursor, cursor);
        paintInput();
      }, "people");
      invite.disabled = pending || asking || waiting;
      invite.dataset.mentionOpen = "true";
      items.push(invite);
    }
    if (binding?.direct && binding.screenActions) {
      const screen = button("work-choice", t("screen.task"), startScreenTask, "assistant");
      screen.dataset.screenTask = "true";
      screen.disabled = pending || waiting || asking || !!photo;
      items.push(screen);
    }
    sheet(t("assistant.actions"), ...items, chartChoice(), ...(appPlatform() ? [appConnectChoice()] : []));
  }

  function appConnectChoice() {
    const item = button("work-choice", t("apps.connect"), () => openAppSheet(), "work");
    item.dataset.appAction = "open";
    return item;
  }

  function choice(name) {
    const [label, symbol] = actions[name];
    if (name === "pasteImage") {
      return button("work-choice", t(label), () => {
        if (liveVoice) {
          stopAudio();
          paintInput();
        }
        dismiss();
        void pasteClipboardImage();
      }, symbol);
    }
    return button("work-choice", t(label), () => use(name), symbol);
  }

  // The phone's own assistant: what the model may use, drawn from the
  // phone's one table of tools, in its sections, each with its tier.
  const toolRows = () => !isPairedIde() && Array.isArray(binding?.tools) ? binding.tools.flatMap((group) => group.tools) : [];
  const canUseTool = (wire) => toolRows().some(row => row.wire === wire && row.on && row.available);
  const storageTool = () => toolRows().find((row) => row.wire === "device_storage");
  const canShowStorage = () => !!(device && binding?.direct && !isPairedIde() && chosen() && binding.key &&
    binding.automation === true && storageTool()?.available === true && storageTool()?.on === true);

  function storageTitle() {
    const key = "tool.name.device_storage";
    const label = t(key);
    return label !== key ? label : t("device.storageTitle");
  }

  function toolLabel(row) {
    const label = t(row.label);
    if (label !== row.label) return label;
    if (row.wire === "device_storage") return t("device.storageTitle");
    return label;
  }

  function parseStorage(raw) {
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) return null;
    const { totalBytes, freeBytes, cacheBytes } = raw;
    if (typeof totalBytes !== "number" || !Number.isFinite(totalBytes) || totalBytes <= 0) return null;
    if (typeof freeBytes !== "number" || !Number.isFinite(freeBytes) || freeBytes < 0 || freeBytes > totalBytes) return null;
    if (cacheBytes == null) return { totalBytes, freeBytes, cacheBytes: null };
    if (typeof cacheBytes !== "number" || !Number.isFinite(cacheBytes) || cacheBytes < 0 || cacheBytes > totalBytes) return null;
    return { totalBytes, freeBytes, cacheBytes };
  }

  const storageKey = (data) => data ? `${data.totalBytes}:${data.freeBytes}:${data.cacheBytes ?? ""}` : "";

  function formatBytes(bytes) {
    const units = ["B", "KB", "MB", "GB", "TB"];
    let value = bytes;
    let index = 0;
    while (value >= 1000 && index < units.length - 1) {
      value /= 1000;
      index++;
    }
    let rounded = index === 0 ? Math.round(value) : Math.round(value * 10) / 10;
    if (rounded >= 1000 && index < units.length - 1) {
      value /= 1000;
      index++;
      rounded = Math.round(value * 10) / 10;
    }
    const maxFrac = index === 0 ? 0 : 1;
    let formatted;
    try {
      formatted = new Intl.NumberFormat(lang || undefined, { maximumFractionDigits: maxFrac }).format(rounded);
    } catch {
      formatted = String(rounded);
    }
    return `${formatted} ${units[index]}`;
  }

  function storageCard(data, source) {
    const headingText = storageTitle();
    const freeTotal = t("device.storageFreeTotal", {
      free: formatBytes(data.freeBytes),
      total: formatBytes(data.totalBytes),
    });
    const cacheValue = data.cacheBytes == null
      ? t("device.storageCacheUnavailable")
      : formatBytes(data.cacheBytes);
    const box = node("section", "work-call",
      node("div", "work-line", node("strong", "", headingText), node("span", "", freeTotal)),
      node("div", "work-line work-sub", node("span", "", t("device.storageCache")), node("span", "", cacheValue)),
      node("p", "work-sub", t("device.storageLocalNote")));
    box.dataset.storage = source;
    box.setAttribute("aria-label", headingText);
    return box;
  }

  function clearStorage(redraw = false) {
    storageSeq++;
    const had = !!storage;
    storage = null;
    storageNode = null;
    if (redraw && had && visible) draw();
  }

  // Details are explanatory, never a second list of permission controls.
  function toolList(expanded = false) {
    const summary = node("summary", "work-line", t("device.tools"), icon("down"));
    const list = node("details", "work-tool-list", summary);
    // The collapsed sheet stays small even as the catalog grows.
    if (expanded) {
      list.open = true;
      fillTools(list);
    } else summary.addEventListener("click", () => fillTools(list), { once: true });
    return list;
  }

  function fillTools(list) {
    for (const group of binding?.tools ?? []) {
      const rows = group.tools.filter((row) => row.available).map((row) => {
        const item = node("div", "work-line work-tool-row", node("span", "work-body", toolLabel(row)),
          node("span", "work-tier", t(row.on ? `tool.tier.${row.tier}` : "work.off")));
        item.dataset.tool = row.wire;
        return item;
      });
      if (rows.length) list.append(node("section", "work-access-group",
        node("h3", "work-group", t(`tool.group.${group.group}`)), ...rows));
    }
  }

  async function setAutomation(toggle, status, details) {
    if (!binding || toggle.disabled) return;
    const start = generation;
    const on = !automated();
    let saved = true;
    storageSeq++;
    appSeq++;
    haptic();
    if (binding.direct) {
      toggle.disabled = true;
      toggle.setAttribute("aria-busy", "true");
      const key = binding.key;
      const answer = await request(endpoint, { action: "setAutomation", key, on });
      toggle.disabled = false;
      toggle.removeAttribute("aria-busy");
      if (start !== generation || !binding) return;
      const value = answer.value;
      if (answer.status !== 200 || value?.key !== key || key !== binding.key ||
          value.automation !== on || !Array.isArray(value.tools)) {
        status.textContent = t("device.changeFailed");
        syncSheetStorage?.(true);
        void refresh();
        return;
      }
      applyAutomationState(value, on);
      saved = value.saved !== false;
      details.replaceChildren(toolList(details.firstChild?.open));
      if (!canShowStorage()) clearStorage(true);
      else storageSeq++;
      syncSheetStorage?.();
      appSheet?.sync({ moved: false, accessChanged: true, appChanged: true });
      paintAccess();
    } else quick = on;
    toggle.setAttribute("aria-checked", String(on));
    status.textContent = saved ? policy() : t("device.unsaved");
    if (!on) {
      stopAudio(true);
      if (photo) removePhoto();
      if (card) void read();
    }
    if (!turns.length) draw();
    paintInput();
  }

  function policy() {
    if (!binding.direct) return t("device.policy");
    return t(automated() ? "device.toolsNote" : "device.grantBody");
  }

  // The phone's own screens for the soul and the memories: the page is told
  // how many memories there are, never what they say.
  async function openPersonal(path) {
    if (!device) return;
    dismiss();
    const start = generation;
    const { status } = await device(path);
    if (start === generation && status !== 200) fail("memory.openFailed");
  }
  const personalize = () => openPersonal("personalization");
  const memories = () => openPersonal("memories");

  // The way to the memories, where the phone keeps any.
  function memoryRow() {
    const count = binding?.memories;
    if (!device || !Number.isInteger(count)) return [];
    return [button("work-choice", node("span", "work-body", t("memory.notes"),
      ...count ? [node("span", "work-sub", t("memory.count", { count }))] : []), memories, "notes")];
  }

  async function checkStorage(check, result, storageBox) {
    if (check.disabled || !canShowStorage()) return;
    const start = generation;
    const seq = ++storageSeq;
    const key = binding.key;
    const scope = binding.scope;
    check.disabled = true;
    check.setAttribute("aria-busy", "true");
    const answer = await request(endpoint, { action: "storageOverview", key });
    const dialog = storageBox.closest("dialog");
    if (start !== generation || seq !== storageSeq || !storageBox.isConnected ||
        !dialog?.open || dialog.classList.contains("work-leaving") ||
        !canShowStorage() || binding.key !== key || binding.scope !== scope) {
      return;
    }
    check.disabled = false;
    check.removeAttribute("aria-busy");
    const parsed = answer.status === 200 && answer.value?.key === key
      ? parseStorage(answer.value?.storage)
      : null;
    result.hidden = false;
    if (parsed) result.replaceChildren(storageCard(parsed, "access"));
    else result.replaceChildren(node("p", "work-sub", t("device.storageUnavailable")));
  }

  function truncateUtf8(raw, maxBytes = GMAIL_PREVIEW_BYTES) {
    const encoder = new TextEncoder();
    if (encoder.encode(raw).length <= maxBytes) return { text: raw, truncated: false };
    let bytes = 0;
    let out = "";
    for (const ch of raw) {
      const size = encoder.encode(ch).length;
      if (bytes + size > maxBytes) return { text: out, truncated: true };
      out += ch;
      bytes += size;
    }
    return { text: out, truncated: false };
  }

  function normalizeForDraft(raw) {
    if (binding?.direct) {
      return String(raw ?? "").replace(/\r\n?/g, "\n").replace(FORBIDDEN_CTRL, mark =>
        mark === "\n" || mark === "\t" ? mark : "").trim();
    }
    return String(raw ?? "")
      .replace(/\r\n|[\r\n\t\v\f\u2028\u2029]+/g, " ")
      .replace(FORBIDDEN_CTRL, "")
      .replace(/ {2,}/g, " ")
      .trim();
  }

  function validPhotoData(raw) {
    if (typeof raw !== "string") return "";
    const clean = raw.replace(/\s+/g, "");
    return clean && (!photoLimit || clean.length <= photoLimit) && BASE64_PATTERN.test(clean) ? clean : "";
  }

  function openAssistantView() {
    if (visible && editor) return true;
    if (typeof self.zeroideShow === "function") self.zeroideShow("assistant");
    else document.querySelector('.work-nav button[data-tab="assistant"]')?.click();
    return !!(visible && editor);
  }

  function insertDraftText(rawText, current = () => true) {
    if (!binding || !chosen() || !ready()) {
      return { ok: false, error: t("settings.assistantAccessPick") };
    }
    const added = normalizeForDraft(rawText);
    if (!added) return { ok: false, error: t("apps.emptyResult") };
    const existing = text.trim();
    const merged = existing ? `${existing} ${added}` : added;
    const problem = draftIssue(merged);
    if (problem) return { ok: false, error: problem };
    if (!visible || !editor) {
      if (!openAssistantView()) return { ok: false, error: t("apps.routeAssistantFailed") };
    }
    if (!current()) return { ok: false, error: t("assistant.changed") };
    if (!visible || !editor || !ready()) {
      return { ok: false, error: t("apps.routeAssistantFailed") };
    }
    if (liveVoice || listening) stopAudio();
    dismiss();
    text = editor.value = merged;
    imported = true;
    failure = "";
    paintInput();
    editor.focus();
    return { ok: true };
  }

  const EMAIL_PRESETS = Object.freeze([
    { id: "gmail", label: "Gmail", host: "imap.gmail.com", port: 993, domain: "gmail.com", helpUrl: "https://myaccount.google.com/apppasswords" },
    { id: "naver", label: "Naver", host: "imap.naver.com", port: 993, domain: "naver.com", helpUrl: "https://mail.naver.com" },
    { id: "icloud", label: "iCloud", host: "imap.mail.me.com", port: 993, domain: "icloud.com", helpUrl: "https://account.apple.com" },
    { id: "outlook", label: "Outlook", host: "outlook.office365.com", port: 993, domain: "outlook.com", helpUrl: null },
    { id: "daum", label: "Daum", host: "imap.daum.net", port: 993, domain: "daum.net", helpUrl: null },
    { id: "custom", label: null, host: "", port: 993, domain: "", helpUrl: null },
  ]);

  const MCP_PRESETS = Object.freeze([
    { slug: "exa", label: "Exa", url: "https://mcp.exa.ai/mcp", keyless: true },
    { slug: "context7", label: "Context7", url: "https://mcp.context7.com/mcp", keyless: true },
    { slug: "deepwiki", label: "DeepWiki", url: "https://mcp.deepwiki.com/mcp", keyless: true },
    { slug: "huggingface", label: "Hugging Face", url: "https://huggingface.co/mcp", keyless: true },
    { slug: "github", label: "GitHub", url: "https://api.githubcopilot.com/mcp/", keyless: false },
    { slug: "notion", label: "Notion", url: "https://mcp.notion.com/mcp", keyless: false },
    { slug: "linear", label: "Linear", url: "https://mcp.linear.app/mcp", keyless: false },
  ]);

  const STARTER_SKILLS_FALLBACK = Object.freeze([
    { slug: "nearby", name: "근처 카페·맛집 빠른 찾기", trigger: "현재 위치 기준 근처 영업 중인 장소 추천" },
    { slug: "morning", name: "아침 브리핑", trigger: "오늘 일정·알림·주요 뉴스 요약" },
    { slug: "market", name: "주식·시장 빠른 체크", trigger: "주요 지수·종목 뉴스와 차트 확인" },
    { slug: "brief", name: "뉴스·웹 3줄 요약", trigger: "웹 문서나 최신 뉴스 핵심 3줄 요약" },
    { slug: "plan", name: "말로 일정·루틴 정리", trigger: "말한 계획을 일정과 루틴으로 등록" },
    { slug: "miniapp", name: "미니앱 바로 만들기", trigger: "오프라인 단일 파일 미니앱 코딩 및 저장" },
  ]);

  const MINIAPP_STARTER_HTML = [
    "<!doctype html>",
    '<html lang="ko"><head><meta charset="utf-8">',
    '<meta name="viewport" content="width=device-width,initial-scale=1">',
    "<title>Mini-App</title>",
    "<style>",
    "body{margin:0;padding:16px;font:15px/1.5 system-ui,sans-serif;background:#f8fafc;color:#0f172a}",
    ".card{padding:16px;border-radius:12px;background:#fff;border:1px solid #e2e8f0}",
    "h1{margin:0 0 8px;font-size:18px}",
    ".row{display:flex;gap:8px;margin-top:12px}",
    "button{flex:1;min-height:44px;border:1px solid #cbd5e1;border-radius:8px;background:#0f172a;color:#fff;font:600 15px system-ui,sans-serif;cursor:pointer}",
    "button.alt{background:#fff;color:#0f172a}",
    "<\/style><\/head><body>",
    '<div class="card"><h1>Count: <span id="n">0<\/span><\/h1>',
    '<div class="row"><button class="alt" id="dec">-1<\/button><button id="inc">+1<\/button><\/div><\/div>',
    "<script>",
    "let n=0;const el=document.getElementById('n');",
    "document.getElementById('inc').onclick=()=>{el.textContent=String(++n)};",
    "document.getElementById('dec').onclick=()=>{el.textContent=String(--n)};",
    "<\/script><\/body><\/html>",
  ].join("\n");

  function openConnectionsHub(initialTab = "mcp") {
    if (liveVoice) {
      stopAudio();
      paintInput();
    }
    closeHubSheet();
    const seq = ++hubSeq;
    const body = node("div", "work-hub");
    body.dataset.hub = "true";
    const sub = node("p", "work-sub", t("hub.sub"));
    const tabBar = node("div", "work-hub-tabs");
    tabBar.setAttribute("role", "tablist");
    const panel = node("div", "work-hub-panel");
    panel.setAttribute("role", "tabpanel");
    body.append(sub, tabBar, panel);

    let activeTab = ["mcp", "skills", "miniapps", "email"].includes(initialTab) ? initialTab : "mcp";
    let dialog = null;

    let mcpLoaded = false;
    let mcpLoading = false;
    let mcpBusy = false;
    let mcpServers = [];
    let mcpFormOpen = false;
    let mcpName = "";
    let mcpUrl = "";
    let mcpAuth = "";
    let mcpAllowLan = false;
    let mcpError = "";
    let mcpSelectedPreset = "";
    let mcpFocusAuth = false;

    let skillsLoaded = false;
    let skillsLoading = false;
    let skillsBusy = false;
    let skillsError = "";
    let skillsInstalled = [];
    let skillsCatalog = [];
    let skillCreateOpen = false;
    let skillSlug = "";
    let skillName = "";
    let skillTrigger = "";
    let skillSteps = "";

    let miniappsLoaded = false;
    let miniappsLoading = false;
    let miniappsBusy = false;
    let miniappsError = "";
    let miniApps = [];
    let miniappEditorOpen = false;
    let miniappSlug = "";
    let miniappName = "";
    let miniappDesc = "";
    let miniappHtml = "";
    let miniappFocusCode = false;

    let emailLoaded = false;
    let emailLoading = false;
    let emailBusy = false;
    let emailView = "status";
    let imapState = { connected: false, email: "", host: "", port: 993 };
    let emailPreset = "gmail";
    let emailAddress = "";
    let emailPassword = "";
    let emailHost = "";
    let emailPort = "993";
    let emailError = "";
    let emailInbox = null;
    let emailPreview = null;

    let appsBusy = false;
    let appsStatus = null;

    const skillsEndpoint = "/api/assistant/skills";
    const skillsDeleteEndpoint = "/api/assistant/skills/delete";
    const miniappsEndpoint = "/api/assistant/miniapps";
    const miniappsDeleteEndpoint = "/api/assistant/miniapps/delete";

    const hubKey = () => binding?.key || "";
    const isHubLive = () => !!(dialog && hubDialog === dialog && dialog.isConnected &&
      dialog.open && !dialog.classList.contains("work-leaving") && body.isConnected);
    const sameHub = (s) => s === seq && isHubLive();

    const syncCounts = ({ mcpCount, imapEmail }) => {
      if (!binding) return;
      if (typeof mcpCount === "number") binding.mcpCount = mcpCount;
      if (typeof imapEmail === "string") binding.imapEmail = imapEmail;
      if (visible) updateHubBadge();
    };

    const syncBindingSkills = (list) => {
      if (!binding || !binding.direct || !Array.isArray(list)) return;
      binding.skills = list
        .filter((s) => s && typeof s.slug === "string" && s.slug)
        .map((s) => ({
          slug: s.slug,
          name: typeof s.name === "string" ? s.name : "",
          trigger: typeof s.trigger === "string" ? s.trigger : "",
        }));
    };

    const normMcpUrl = (u) => String(u || "").trim().replace(/\/+$/, "").toLowerCase();
    const findConnectedPreset = (preset) =>
      mcpServers.find((srv) => normMcpUrl(srv?.url) === normMcpUrl(preset.url));

    const mcpToolNames = (srv) => Array.isArray(srv?.tools)
      ? srv.tools.map((one) => typeof one === "string" ? one : (one?.name || "")).filter(Boolean)
      : [];

    const mcpErrorMessage = (code) => {
      if (code === "invalid-url" || code === "mcp-invalid-url") return t("hub.mcpErrInvalidUrl");
      if (code === "lan-consent" || code === "mcp-lan-consent") return t("hub.mcpErrLanConsent");
      if (code === "auth-https" || code === "mcp-auth-https") return t("hub.mcpErrAuthHttps");
      return t("hub.mcpErrConnect");
    };

    const emailErrorMessage = (code) => {
      if (code === "invalid" || code === "imap-invalid") return t("hub.emailErrInvalid");
      if (code === "auth-failed" || code === "imap-auth-failed") return t("hub.emailErrAuth");
      return t("hub.emailErrConnect");
    };

    const TABS = [
      ["mcp", "hub.tabMcp"],
      ["skills", "hub.tabSkills"],
      ["miniapps", "hub.tabMiniapps"],
      ["email", "hub.tabEmail"],
    ];

    function paintTabs() {
      tabBar.replaceChildren(...TABS.map(([id, labelKey]) => {
        const tabBtn = button("work-hub-tab", t(labelKey), () => {
          if (activeTab === id) return;
          activeTab = id;
          renderHub();
        });
        tabBtn.setAttribute("role", "tab");
        tabBtn.setAttribute("aria-selected", String(activeTab === id));
        tabBtn.dataset.hubTab = id;
        return tabBtn;
      }));
    }

    async function loadMcp() {
      if (mcpLoading) return;
      mcpLoading = true;
      mcpError = "";
      renderPanel();
      let res;
      try {
        res = await request(endpoint, { action: "mcpList", key: hubKey() });
      } catch {
        res = { status: 0, value: null };
      }
      if (!sameHub(seq)) return;
      mcpLoading = false;
      if (res.status === 200 && Array.isArray(res.value?.servers)) {
        mcpLoaded = true;
        mcpServers = res.value.servers;
        syncCounts({ mcpCount: mcpServers.filter((s) => s.enabled !== false).length });
      } else {
        mcpLoaded = true;
        mcpError = mcpErrorMessage(res.value?.error);
      }
      renderPanel();
    }

    async function saveMcp() {
      if (mcpBusy) return;
      const url = mcpUrl.trim();
      const name = mcpName.trim();
      const token = mcpAuth.trim();
      if (!url) {
        mcpError = t("hub.mcpErrInvalidUrl");
        renderPanel();
        return;
      }
      mcpBusy = true;
      mcpError = "";
      renderPanel();
      let res;
      try {
        res = await request(endpoint, {
          action: "mcpSave",
          key: hubKey(),
          name,
          url,
          allowLanHttp: mcpAllowLan,
          ...(token ? { authToken: token } : {}),
        });
      } catch {
        res = { status: 0, value: null };
      }
      if (!sameHub(seq)) return;
      mcpBusy = false;
      if (res.status === 200 && res.value) {
        mcpLoaded = true;
        if (Array.isArray(res.value.servers)) mcpServers = res.value.servers;
        else if (res.value.server) mcpServers = [...mcpServers.filter((s) => s.id !== res.value.server.id), res.value.server];
        mcpName = "";
        mcpUrl = "";
        mcpAuth = "";
        mcpAllowLan = false;
        mcpFormOpen = false;
        mcpError = "";
        syncCounts({ mcpCount: mcpServers.filter((s) => s.enabled !== false).length });
      } else {
        mcpError = mcpErrorMessage(res.value?.error);
      }
      renderPanel();
    }

    async function toggleMcp(srv) {
      if (mcpBusy || !srv?.id) return;
      const nextEnabled = srv.enabled === false;
      mcpBusy = true;
      mcpError = "";
      renderPanel();
      let res;
      try {
        res = await request(endpoint, { action: "mcpToggle", key: hubKey(), id: srv.id, enabled: nextEnabled });
      } catch {
        res = { status: 0, value: null };
      }
      if (!sameHub(seq)) return;
      mcpBusy = false;
      if (res.status === 200 && res.value) {
        if (Array.isArray(res.value.servers)) mcpServers = res.value.servers;
        else mcpServers = mcpServers.map((one) => one.id === srv.id ? { ...one, ...(res.value.server || {}), enabled: nextEnabled } : one);
        syncCounts({ mcpCount: mcpServers.filter((s) => s.enabled !== false).length });
      } else {
        mcpError = mcpErrorMessage(res.value?.error);
      }
      renderPanel();
    }

    async function refreshMcp(srv) {
      if (mcpBusy || !srv?.id) return;
      mcpBusy = true;
      mcpError = "";
      renderPanel();
      let res;
      try {
        res = await request(endpoint, { action: "mcpRefresh", key: hubKey(), id: srv.id });
      } catch {
        res = { status: 0, value: null };
      }
      if (!sameHub(seq)) return;
      mcpBusy = false;
      if (res.status === 200 && res.value) {
        if (Array.isArray(res.value.servers)) mcpServers = res.value.servers;
        else if (res.value.server) mcpServers = mcpServers.map((one) => one.id === srv.id ? res.value.server : one);
        else if (Array.isArray(res.value.tools)) mcpServers = mcpServers.map((one) => one.id === srv.id ? { ...one, tools: res.value.tools } : one);
        syncCounts({ mcpCount: mcpServers.filter((s) => s.enabled !== false).length });
      } else {
        mcpError = mcpErrorMessage(res.value?.error);
      }
      renderPanel();
    }

    async function deleteMcp(srv) {
      if (mcpBusy || !srv?.id) return;
      mcpBusy = true;
      mcpError = "";
      renderPanel();
      let res;
      try {
        res = await request(endpoint, { action: "mcpDelete", key: hubKey(), id: srv.id });
      } catch {
        res = { status: 0, value: null };
      }
      if (!sameHub(seq)) return;
      mcpBusy = false;
      if (res.status === 200) {
        if (Array.isArray(res.value?.servers)) mcpServers = res.value.servers;
        else mcpServers = mcpServers.filter((one) => one.id !== srv.id);
        syncCounts({ mcpCount: mcpServers.filter((s) => s.enabled !== false).length });
      } else {
        mcpError = mcpErrorMessage(res.value?.error);
      }
      renderPanel();
    }

    async function loadImapStatus() {
      if (emailLoading) return;
      emailLoading = true;
      emailError = "";
      renderPanel();
      let res;
      try {
        res = await request(endpoint, { action: "imapStatus", key: hubKey() });
      } catch {
        res = { status: 0, value: null };
      }
      if (!sameHub(seq)) return;
      emailLoading = false;
      emailLoaded = true;
      if (res.status === 200 && res.value) {
        const connected = !!(res.value.connected ?? res.value.email);
        imapState = connected
          ? {
              connected: true,
              email: typeof res.value.email === "string" ? res.value.email : "",
              host: typeof res.value.host === "string" ? res.value.host : "",
              port: typeof res.value.port === "number" ? res.value.port : 993,
            }
          : { connected: false, email: "", host: "", port: 993 };
        syncCounts({ imapEmail: imapState.connected ? imapState.email : "" });
      } else {
        emailError = emailErrorMessage(res.value?.error);
      }
      renderPanel();
    }

    async function connectImap() {
      if (emailBusy) return;
      const presetObj = EMAIL_PRESETS.find((p) => p.id === emailPreset) || EMAIL_PRESETS[0];
      const rawAddr = emailAddress.trim();
      const addr = (!rawAddr || rawAddr.includes("@") || !presetObj.domain) ? rawAddr : `${rawAddr}@${presetObj.domain}`;
      const pass = (emailPreset === "gmail" || emailPreset === "icloud")
        ? emailPassword.replace(/\s+/g, "").trim()
        : emailPassword;
      const host = emailPreset === "custom" ? emailHost.trim() : presetObj.host;
      const port = emailPreset === "custom" ? (parseInt(emailPort, 10) || 993) : presetObj.port;
      if (!addr || !pass || !host) {
        emailError = t("hub.emailErrInvalid");
        renderPanel();
        return;
      }
      emailBusy = true;
      emailError = "";
      renderPanel();
      let res;
      try {
        res = await request(endpoint, {
          action: "imapConnect",
          key: hubKey(),
          preset: emailPreset,
          email: addr,
          password: pass,
          host,
          port,
        });
      } catch {
        res = { status: 0, value: null };
      }
      if (!sameHub(seq)) return;
      emailBusy = false;
      if (res.status === 200) {
        const connectedEmail = typeof res.value?.email === "string" && res.value.email ? res.value.email : addr;
        const connectedHost = typeof res.value?.host === "string" && res.value.host ? res.value.host : host;
        const connectedPort = typeof res.value?.port === "number" ? res.value.port : port;
        imapState = { connected: true, email: connectedEmail, host: connectedHost, port: connectedPort };
        emailPassword = "";
        emailView = "status";
        emailError = "";
        syncCounts({ imapEmail: connectedEmail });
      } else {
        emailError = emailErrorMessage(res.value?.error);
      }
      renderPanel();
    }

    async function disconnectImap() {
      if (emailBusy) return;
      emailBusy = true;
      emailError = "";
      renderPanel();
      let res;
      try {
        res = await request(endpoint, { action: "imapDisconnect", key: hubKey() });
      } catch {
        res = { status: 0, value: null };
      }
      if (!sameHub(seq)) return;
      emailBusy = false;
      if (res.status === 200) {
        imapState = { connected: false, email: "", host: "", port: 993 };
        emailView = "status";
        emailInbox = null;
        emailPreview = null;
        emailError = "";
        syncCounts({ imapEmail: "" });
      } else {
        emailError = emailErrorMessage(res.value?.error);
      }
      renderPanel();
    }

    async function loadImapInbox() {
      if (emailBusy) return;
      emailBusy = true;
      emailError = "";
      emailView = "inbox";
      renderPanel();
      let res;
      try {
        res = await request(endpoint, { action: "imapInbox", key: hubKey() });
      } catch {
        res = { status: 0, value: null };
      }
      if (!sameHub(seq)) return;
      emailBusy = false;
      if (res.status === 200 && Array.isArray(res.value?.messages)) {
        emailInbox = res.value.messages
          .filter((m) => m && typeof m === "object")
          .map((m) => {
            const msgId = typeof m.uid === "string" && m.uid ? m.uid : (typeof m.id === "string" ? m.id : "");
            return {
              id: msgId,
              uid: msgId,
              from: typeof m.from === "string" ? m.from : "",
              subject: typeof m.subject === "string" ? m.subject : "",
              date: typeof m.date === "string" ? m.date : "",
            };
          })
          .filter((m) => m.id);
      } else {
        emailInbox = [];
        emailError = emailErrorMessage(res.value?.error);
      }
      renderPanel();
    }

    async function readImapMessage(msg) {
      const msgUid = msg?.uid || msg?.id;
      if (emailBusy || !msgUid) return;
      emailBusy = true;
      emailError = "";
      renderPanel();
      let res;
      try {
        res = await request(endpoint, { action: "imapRead", key: hubKey(), uid: msgUid, id: msgUid });
      } catch {
        res = { status: 0, value: null };
      }
      if (!sameHub(seq)) return;
      emailBusy = false;
      if (res.status === 200 && typeof res.value?.text === "string") {
        const bounded = truncateUtf8(res.value.text.replace(/\r\n?/g, "\n"), GMAIL_PREVIEW_BYTES);
        emailPreview = {
          text: bounded.text,
          truncated: bounded.truncated || res.value.truncated === true,
          meta: msg,
        };
        emailView = "read";
      } else {
        emailError = emailErrorMessage(res.value?.error);
      }
      renderPanel();
    }

    function appendQuickDeviceActions(targetNodes) {
      if (!device) return;
      const pasteImgBtn = button("work-choice", t("assistant.pasteImage"), once(async () => {
        if (appsBusy) return;
        appsBusy = true;
        appsStatus = null;
        renderPanel();
        await pasteClipboardImage((msg, isErr) => {
          if (!sameHub(seq)) return;
          appsStatus = { text: msg, error: isErr };
        });
        if (!sameHub(seq)) return;
        appsBusy = false;
        renderPanel();
      }), "photo");
      pasteImgBtn.dataset.hubAction = "pasteImage";
      pasteImgBtn.disabled = appsBusy;
      targetNodes.push(pasteImgBtn);

      if (binding?.direct && binding?.automation === true && !isPairedIde()) {
        const pasteTextBtn = button("work-choice", t("apps.pasteText"), once(async () => {
          if (appsBusy) return;
          appsBusy = true;
          appsStatus = null;
          renderPanel();
          let res;
          try {
            res = await request(endpoint, { action: "pasteAppText", key: hubKey() });
          } catch {
            res = { status: 0, value: null };
          }
          if (!sameHub(seq)) return;
          appsBusy = false;
          if (res.status === 200 && typeof res.value?.text === "string" && res.value.text.trim()) {
            const out = insertDraftText(res.value.text);
            if (!out.ok) appsStatus = { text: out.error, error: true };
            else return;
          } else if (res.status === 204 || res.value?.empty === true || res.value?.text === "") {
            appsStatus = { text: t("apps.emptyResult"), error: false };
          } else {
            appsStatus = { text: t("apps.error"), error: true };
          }
          renderPanel();
        }), "edit");
        pasteTextBtn.dataset.hubAction = "pasteText";
        pasteTextBtn.disabled = appsBusy;
        targetNodes.push(pasteTextBtn);
      }

      if (appPlatform()) {
        const appsBtn = button("work-choice", t("apps.connect"), () => openAppSheet(), "work");
        appsBtn.dataset.hubAction = "openApps";
        appsBtn.disabled = appsBusy;
        targetNodes.push(appsBtn);
      }

      if (appsStatus) {
        const statusEl = node("p", "work-sub", appsStatus.text);
        statusEl.setAttribute("role", "status");
        statusEl.dataset.hubAppsStatus = "true";
        if (appsStatus.error) statusEl.dataset.error = "true";
        targetNodes.push(statusEl);
      }
    }

    function renderMcpTab() {
      if (!mcpLoaded && !mcpLoading) void loadMcp();
      const nodes = [];
      if (binding?.screenTargets?.[binding.screenTarget] && canUseTool("phone_screen_read")) {
        const statusPill = node("span", "work-tier work-hub-status-connected", t("settings.connected"));
        statusPill.dataset.hubStatus = "connected";
        const head = node("div", "work-hub-card-head",
          node("strong", "", t("hub.mobileCuTitle")), statusPill);
        const desc = node("p", "work-sub", t("hub.mobileCuActive"));
        const cuCard = node("section", "work-hub-card", head, desc);
        cuCard.dataset.hubMobileCu = "true";
        nodes.push(cuCard);
      }
      if (mcpLoading) nodes.push(node("p", "work-sub", t("apps.loading")));
      if (mcpError) {
        const err = node("p", "work-sub", mcpError);
        err.setAttribute("role", "status");
        err.dataset.error = "true";
        err.dataset.mcpError = "true";
        nodes.push(err);
      }
      if (mcpLoaded && !mcpServers.length && !mcpLoading) {
        const emptyNote = node("p", "work-sub", t("hub.mcpEmpty"));
        emptyNote.dataset.mcpEmpty = "true";
        nodes.push(emptyNote);
      }
      for (const srv of mcpServers) {
        const tools = mcpToolNames(srv);
        const toolCount = typeof srv.toolCount === "number" ? srv.toolCount : tools.length;
        const enabled = srv.enabled !== false;
        const countPill = node("span", "work-tier", t("hub.mcpToolsCount", { count: toolCount }));
        countPill.dataset.mcpCount = String(toolCount);
        const head = node("div", "work-hub-card-head", node("strong", "", srv.name || srv.url || ""), countPill);
        const urlEl = node("p", "work-sub work-hub-url", srv.url || "");
        const toggleBtn = button("work-choice", t(enabled ? "work.on" : "work.off"),
          () => void toggleMcp(srv));
        toggleBtn.setAttribute("role", "switch");
        toggleBtn.setAttribute("aria-checked", String(enabled));
        toggleBtn.dataset.mcpAction = "toggle";
        toggleBtn.dataset.mcpId = String(srv.id || "");
        toggleBtn.disabled = mcpBusy;
        const refreshBtn = button("work-choice", t("hub.mcpRefresh"), () => void refreshMcp(srv));
        refreshBtn.dataset.mcpAction = "refresh";
        refreshBtn.dataset.mcpId = String(srv.id || "");
        refreshBtn.disabled = mcpBusy;
        const deleteBtn = button("work-choice", t("hub.mcpDelete"), () => void deleteMcp(srv));
        deleteBtn.dataset.mcpAction = "delete";
        deleteBtn.dataset.mcpId = String(srv.id || "");
        deleteBtn.disabled = mcpBusy;
        const cardEl = node("section", "work-hub-card", head, urlEl, toggleBtn,
          node("div", "work-hub-card-actions", refreshBtn, deleteBtn));
        cardEl.dataset.mcpServer = String(srv.id || "");
        if (tools.length) {
          const summary = node("summary", "work-line", t("hub.mcpToolsCount", { count: toolCount }), icon("down"));
          const details = node("details", "work-tool-list", summary,
            ...tools.map((name) => node("div", "work-line work-tool-row", node("span", "work-body", name))));
          cardEl.append(details);
        }
        nodes.push(cardEl);
      }

      const presetsLabel = node("p", "work-group", t("hub.mcpPresets"));
      const presetsBox = node("div", "work-hub-presets", ...MCP_PRESETS.map((preset) => {
        const connectedSrv = findConnectedPreset(preset);
        const isConnected = !!connectedSrv;
        const isSelected = isConnected || (mcpFormOpen && normMcpUrl(mcpUrl) === normMcpUrl(preset.url)) || mcpSelectedPreset === preset.slug;
        const chip = button(
          `work-hub-preset${isConnected ? " work-hub-preset-connected" : ""}`,
          isConnected ? `✓ ${preset.label}` : preset.label,
          () => {
            if (mcpBusy) return;
            mcpSelectedPreset = preset.slug;
            mcpError = "";
            const already = findConnectedPreset(preset);
            if (already) {
              renderPanel();
              return;
            }
            mcpName = preset.label;
            mcpUrl = preset.url;
            mcpAllowLan = false;
            mcpFormOpen = true;
            if (preset.keyless) {
              mcpAuth = "";
              void saveMcp();
            } else {
              mcpFocusAuth = true;
              renderPanel();
            }
          },
        );
        chip.dataset.mcpPreset = preset.slug;
        chip.dataset.mcpKeyless = String(preset.keyless);
        if (isConnected) chip.dataset.mcpConnected = "true";
        chip.setAttribute("aria-pressed", String(isSelected));
        chip.disabled = mcpBusy;
        return chip;
      }));
      presetsBox.dataset.mcpPresets = "true";
      nodes.push(presetsLabel, presetsBox);

      const addBtn = button("work-choice", t("hub.mcpAdd"), () => {
        mcpFormOpen = !mcpFormOpen;
        if (!mcpFormOpen) mcpSelectedPreset = "";
        mcpError = "";
        renderPanel();
      }, mcpFormOpen ? "close" : "plus");
      addBtn.dataset.mcpAction = "openAdd";
      addBtn.disabled = mcpBusy;
      nodes.push(addBtn);

      let authInputToFocus = null;
      if (mcpFormOpen) {
        const nameField = entry(t("hub.mcpName"), () => urlField.focus());
        nameField.value = mcpName;
        nameField.dataset.mcpField = "name";
        nameField.disabled = mcpBusy;
        nameField.addEventListener("input", () => { mcpName = nameField.value; });

        const urlField = entry(t("hub.mcpUrl"), () => saveBtn.click());
        urlField.type = "url";
        urlField.value = mcpUrl;
        urlField.dataset.mcpField = "url";
        urlField.disabled = mcpBusy;
        urlField.addEventListener("input", () => { mcpUrl = urlField.value; });

        const authField = entry(t("hub.mcpAuth"), () => saveBtn.click());
        authField.type = "password";
        authField.value = mcpAuth;
        authField.dataset.mcpField = "authToken";
        authField.disabled = mcpBusy;
        authField.addEventListener("input", () => { mcpAuth = authField.value; });
        authInputToFocus = authField;

        const lanSwitch = button("work-choice", t("hub.mcpLanHttp"), () => {
          mcpAllowLan = !mcpAllowLan;
          lanSwitch.setAttribute("aria-checked", String(mcpAllowLan));
        });
        lanSwitch.setAttribute("role", "switch");
        lanSwitch.setAttribute("aria-checked", String(mcpAllowLan));
        lanSwitch.dataset.mcpField = "allowLanHttp";
        lanSwitch.disabled = mcpBusy;

        const saveBtn = button("work-primary", t("hub.mcpSave"), once(() => void saveMcp()), "ok");
        saveBtn.dataset.mcpAction = "save";
        saveBtn.disabled = mcpBusy;

        const form = node("div", "work-hub-form", nameField, urlField, authField, lanSwitch, saveBtn);
        form.dataset.mcpForm = "true";
        nodes.push(form);
      }

      appendQuickDeviceActions(nodes);
      panel.replaceChildren(...nodes);
      if (mcpFocusAuth && authInputToFocus) {
        mcpFocusAuth = false;
        authInputToFocus.focus();
      }
    }

    async function loadSkills() {
      if (skillsLoading) return;
      skillsLoading = true;
      skillsError = "";
      renderPanel();
      let res;
      try {
        res = await request(skillsEndpoint, undefined, "GET");
      } catch {
        res = { status: 0, value: null };
      }
      if (!sameHub(seq)) return;
      skillsLoading = false;
      skillsLoaded = true;
      if (res.status === 200 && res.value && typeof res.value === "object") {
        skillsInstalled = Array.isArray(res.value.installed)
          ? res.value.installed
          : (Array.isArray(res.value.skills) ? res.value.skills : []);
        skillsCatalog = Array.isArray(res.value.catalog)
          ? res.value.catalog
          : [...STARTER_SKILLS_FALLBACK];
        syncBindingSkills(skillsInstalled);
      } else {
        skillsInstalled = Array.isArray(binding?.skills) ? [...binding.skills] : [];
        skillsCatalog = [...STARTER_SKILLS_FALLBACK];
      }
      renderPanel();
    }

    function applySkillsPayload(val, fallbackAdded = null, removedSlug = "") {
      if (Array.isArray(val?.installed)) {
        skillsInstalled = val.installed;
      } else if (Array.isArray(val?.skills)) {
        skillsInstalled = val.skills;
      } else if (removedSlug) {
        skillsInstalled = skillsInstalled.filter((s) => s?.slug !== removedSlug);
      } else {
        const item = (val?.skill && typeof val.skill === "object") ? val.skill : fallbackAdded;
        if (item?.slug) {
          skillsInstalled = [...skillsInstalled.filter((s) => s?.slug !== item.slug), item];
        }
      }
      if (Array.isArray(val?.catalog)) skillsCatalog = val.catalog;
      syncBindingSkills(skillsInstalled);
    }

    async function installStarterSkill(slug) {
      if (skillsBusy || !slug) return;
      skillsBusy = true;
      skillsError = "";
      renderPanel();
      let res;
      try {
        res = await request(skillsEndpoint, { starterSlug: slug });
      } catch {
        res = { status: 0, value: null };
      }
      if (!sameHub(seq)) return;
      skillsBusy = false;
      if (res.status === 200) {
        const catItem = skillsCatalog.find((c) => c?.slug === slug) || { slug, name: slug, trigger: "" };
        applySkillsPayload(res.value, catItem);
      } else {
        skillsError = t("hub.skillErrSave");
      }
      renderPanel();
    }

    async function saveCustomSkill() {
      if (skillsBusy) return;
      const slug = skillSlug.trim().toLowerCase();
      const name = skillName.trim();
      const trigger = skillTrigger.trim();
      const steps = skillSteps.trim();
      if (!/^[a-z0-9][a-z0-9_-]{0,31}$/.test(slug) || !name || !trigger || !steps) {
        skillsError = t("hub.skillErrSave");
        renderPanel();
        return;
      }
      skillsBusy = true;
      skillsError = "";
      renderPanel();
      let res;
      try {
        res = await request(skillsEndpoint, { slug, name, trigger, steps });
      } catch {
        res = { status: 0, value: null };
      }
      if (!sameHub(seq)) return;
      skillsBusy = false;
      if (res.status === 200) {
        applySkillsPayload(res.value, { slug, name, trigger, steps });
        skillSlug = "";
        skillName = "";
        skillTrigger = "";
        skillSteps = "";
        skillCreateOpen = false;
      } else {
        skillsError = t("hub.skillErrSave");
      }
      renderPanel();
    }

    async function deleteSkill(slug) {
      if (skillsBusy || !slug) return;
      skillsBusy = true;
      skillsError = "";
      renderPanel();
      let res;
      try {
        res = await request(skillsDeleteEndpoint, { slug });
      } catch {
        res = { status: 0, value: null };
      }
      if (!sameHub(seq)) return;
      skillsBusy = false;
      if (res.status === 200) {
        applySkillsPayload(res.value, null, slug);
      } else {
        skillsError = t("hub.skillErrSave");
      }
      renderPanel();
    }

    function useSkillInComposer(slug) {
      const clean = String(slug || "").trim();
      if (!clean) return;
      if (!visible || !editor) {
        if (!openAssistantView()) return;
      }
      if (!visible || !editor) return;
      if (liveVoice || listening) stopAudio();
      dismiss();
      const prefix = `/${clean} `;
      pickedSkill = prefix;
      skillDismissed = true;
      text = editor.value = prefix;
      failure = "";
      paintInput();
      editor.focus();
    }

    function renderSkillsTab() {
      if (!skillsLoaded && !skillsLoading) void loadSkills();
      const nodes = [];
      if (skillsLoading) nodes.push(node("p", "work-sub", t("apps.loading")));
      if (skillsError) {
        const err = node("p", "work-hub-alert", skillsError);
        err.setAttribute("role", "status");
        err.dataset.error = "true";
        err.dataset.skillsError = "true";
        nodes.push(err);
      }

      const installedSlugs = new Set(
        skillsInstalled.map((s) => String(s?.slug || "").trim()).filter(Boolean),
      );

      const installedTitle = node("p", "work-group", t("hub.skillsInstalled"));
      const voiceHint = node("p", "work-sub", t("hub.skillsVoiceHint"));
      voiceHint.dataset.skillsVoiceHint = "true";
      const installedBox = node("div", "work-hub-list");
      installedBox.dataset.skillsInstalled = "true";

      if (!skillsInstalled.length && !skillsLoading) {
        installedBox.append(node("p", "work-sub", t("hub.skillsEmpty")));
      } else {
        for (const sk of skillsInstalled) {
          const slug = String(sk?.slug || "").trim();
          if (!slug) continue;
          const slugPill = node("span", "work-tier", `/${slug}`);
          const head = node("div", "work-hub-card-head",
            node("strong", "", sk.name || slug), slugPill);
          const useBtn = button("work-primary", t("hub.skillUse"), () => useSkillInComposer(slug));
          useBtn.dataset.skillUse = slug;
          useBtn.dataset.skillAction = "use";
          useBtn.disabled = skillsBusy;
          const delBtn = button("work-choice", t("hub.mcpDelete"), () => void deleteSkill(slug));
          delBtn.dataset.skillDelete = slug;
          delBtn.dataset.skillAction = "delete";
          delBtn.disabled = skillsBusy;
          const card = node("section", "work-hub-card",
            head,
            ...(sk.trigger ? [node("p", "work-sub", sk.trigger)] : []),
            node("div", "work-hub-card-actions", useBtn, delBtn));
          card.dataset.skillCard = slug;
          installedBox.append(card);
        }
      }
      nodes.push(installedTitle, voiceHint, installedBox);

      const catalogTitle = node("p", "work-group", t("hub.skillsCatalog"));
      const catalogBox = node("div", "work-hub-list");
      catalogBox.dataset.skillsCatalog = "true";
      for (const item of skillsCatalog) {
        const slug = String(item?.slug || "").trim();
        if (!slug) continue;
        const isInstalled = installedSlugs.has(slug);
        const rightPill = isInstalled
          ? node("span", "work-tier work-hub-status-connected", t("hub.skillInstalled"))
          : node("span", "work-tier", `/${slug}`);
        if (isInstalled) rightPill.dataset.skillInstalled = slug;
        const head = node("div", "work-hub-card-head",
          node("strong", "", item.name || slug), rightPill);
        const descText = item.trigger || item.description || "";
        const cardChildren = [head, ...(descText ? [node("p", "work-sub", descText)] : [])];
        if (!isInstalled) {
          const installBtn = button("work-choice", t("hub.skillInstall"),
            () => void installStarterSkill(slug));
          installBtn.dataset.skillInstall = slug;
          installBtn.dataset.skillAction = "install";
          installBtn.disabled = skillsBusy;
          cardChildren.push(installBtn);
        }
        const card = node("section", "work-hub-card", ...cardChildren);
        card.dataset.catalogSkill = slug;
        catalogBox.append(card);
      }
      nodes.push(catalogTitle, catalogBox);

      const slugField = entry(t("hub.skillSlug"), () => nameField.focus());
      slugField.value = skillSlug;
      slugField.autocapitalize = "none";
      slugField.spellcheck = false;
      slugField.dataset.skillField = "slug";
      slugField.disabled = skillsBusy;
      slugField.addEventListener("input", () => { skillSlug = slugField.value; });

      const nameField = entry(t("hub.skillName"), () => triggerField.focus());
      nameField.value = skillName;
      nameField.dataset.skillField = "name";
      nameField.disabled = skillsBusy;
      nameField.addEventListener("input", () => { skillName = nameField.value; });

      const triggerField = entry(t("hub.skillTrigger"), () => stepsField.focus());
      triggerField.value = skillTrigger;
      triggerField.dataset.skillField = "trigger";
      triggerField.disabled = skillsBusy;
      triggerField.addEventListener("input", () => { skillTrigger = triggerField.value; });

      const stepsField = node("textarea", "work-entry work-hub-textarea");
      stepsField.placeholder = t("hub.skillSteps");
      stepsField.setAttribute("aria-label", t("hub.skillSteps"));
      stepsField.rows = 3;
      stepsField.value = skillSteps;
      stepsField.dataset.skillField = "steps";
      stepsField.disabled = skillsBusy;
      stepsField.addEventListener("input", () => { skillSteps = stepsField.value; });

      const saveSkillBtn = button("work-primary", t("hub.skillSave"), once(() => void saveCustomSkill()), "ok");
      saveSkillBtn.dataset.skillAction = "save";
      saveSkillBtn.disabled = skillsBusy;

      const createForm = node("div", "work-hub-form", slugField, nameField, triggerField, stepsField, saveSkillBtn);
      const summary = node("summary", "work-line work-hub-details-summary",
        node("span", "", t("hub.skillCreate")), icon("down"));
      const details = node("details", "work-hub-details", summary, createForm);
      details.dataset.skillCreate = "true";
      details.open = skillCreateOpen;
      details.addEventListener("toggle", () => { skillCreateOpen = details.open; });
      nodes.push(details);

      panel.replaceChildren(...nodes);
    }

    async function loadMiniapps() {
      if (miniappsLoading) return;
      miniappsLoading = true;
      miniappsError = "";
      renderPanel();
      let res;
      try {
        res = await request(miniappsEndpoint, undefined, "GET");
      } catch {
        res = { status: 0, value: null };
      }
      if (!sameHub(seq)) return;
      miniappsLoading = false;
      miniappsLoaded = true;
      if (res.status === 200 && Array.isArray(res.value?.apps)) {
        miniApps = res.value.apps;
      } else {
        miniApps = [];
      }
      renderPanel();
    }

    function openNewMiniapp() {
      miniappSlug = "quick-counter";
      miniappName = "Quick Counter";
      miniappDesc = "Interactive offline counter";
      miniappHtml = MINIAPP_STARTER_HTML;
      miniappEditorOpen = true;
      miniappsError = "";
      miniappFocusCode = true;
      renderPanel();
    }

    function editMiniapp(app) {
      miniappSlug = String(app?.slug || "");
      miniappName = String(app?.name || "");
      miniappDesc = String(app?.description || "");
      miniappHtml = String(app?.html || MINIAPP_STARTER_HTML);
      miniappEditorOpen = true;
      miniappsError = "";
      miniappFocusCode = true;
      renderPanel();
    }

    // A stored revision opens in its own native WebView. Keep scripts,
    // preview frames and device access out of each other's documents.
    async function runMiniapp(app) {
      if (!sameHub(seq) || miniappsBusy) return;
      const { slug, updatedAtMs } = app || {};
      const reply = device && slug && Number.isSafeInteger(updatedAtMs)
        ? await device("previewMiniApp", { slug, updatedAtMs }) : null;
      if (sameHub(seq) && reply?.status !== 200) {
        miniappsError = t("hub.miniappErrRun");
        renderPanel();
      }
    }

    async function saveAndRunMiniapp() {
      if (miniappsBusy) return;
      const slug = miniappSlug.trim().toLowerCase();
      const name = miniappName.trim();
      const description = miniappDesc.trim() || name;
      const html = miniappHtml;
      if (!/^[a-z0-9][a-z0-9_-]{0,31}$/.test(slug) || !name || !html.trim()) {
        miniappsError = t("hub.miniappErrSave");
        renderPanel();
        return;
      }
      miniappsBusy = true;
      miniappsError = "";
      renderPanel();
      let res;
      try {
        res = await request(miniappsEndpoint, { slug, name, description, html });
      } catch {
        res = { status: 0, value: null };
      }
      if (!sameHub(seq)) return;
      miniappsBusy = false;
      if (res.status !== 200 || !Array.isArray(res.value?.apps)) {
        miniappsError = t("hub.miniappErrSave");
        renderPanel();
        return;
      }
      miniApps = res.value.apps;
      miniappEditorOpen = false;
      renderPanel();
      await runMiniapp(miniApps.find(app => app.slug === slug));
    }

    async function deleteMiniapp(slug) {
      if (miniappsBusy || !slug) return;
      miniappsBusy = true;
      miniappsError = "";
      renderPanel();
      let res;
      try {
        res = await request(miniappsDeleteEndpoint, { slug });
      } catch {
        res = { status: 0, value: null };
      }
      if (!sameHub(seq)) return;
      miniappsBusy = false;
      if (res.status === 200) {
        if (Array.isArray(res.value?.apps)) miniApps = res.value.apps;
        else miniApps = miniApps.filter((a) => a?.slug !== slug);
      } else {
        miniappsError = t("hub.miniappErrSave");
      }
      renderPanel();
    }

    function renderMiniappsTab() {
      if (!miniappsLoaded && !miniappsLoading) void loadMiniapps();
      const nodes = [];

      if (miniappsError) {
        const err = node("p", "work-hub-alert", miniappsError);
        err.setAttribute("role", "status");
        err.dataset.error = "true";
        err.dataset.miniappsError = "true";
        nodes.push(err);
      }

      if (miniappsLoading) nodes.push(node("p", "work-sub", t("apps.loading")));
      nodes.push(
        node("p", "work-group", t("hub.miniappsTitle")),
        node("p", "work-sub", t("hub.miniappSandboxHint")),
      );

      const listBox = node("div", "work-hub-list");
      listBox.dataset.miniappsList = "true";
      if (!miniApps.length && !miniappsLoading) {
        listBox.append(node("p", "work-sub", t("hub.miniappsEmpty")));
      } else {
        for (const app of miniApps) {
          const slug = String(app?.slug || "").trim();
          if (!slug) continue;
          const head = node("div", "work-hub-card-head",
            node("strong", "", app.name || slug),
            node("span", "work-tier", slug));
          const runBtn = button("work-primary", t("hub.miniappRun"), once(event => {
            if (event.isTrusted) void runMiniapp(app);
          }));
          runBtn.dataset.miniappRun = slug;
          runBtn.disabled = miniappsBusy;
          const editBtn = button("work-choice", t("hub.miniappEdit"), () => editMiniapp(app));
          editBtn.dataset.miniappEdit = slug;
          editBtn.disabled = miniappsBusy;
          const delBtn = button("work-choice", t("hub.mcpDelete"), () => void deleteMiniapp(slug));
          delBtn.dataset.miniappDelete = slug;
          delBtn.disabled = miniappsBusy;
          const card = node("section", "work-hub-card",
            head,
            ...(app.description ? [node("p", "work-sub", app.description)] : []),
            node("div", "work-hub-card-actions", runBtn, editBtn, delBtn));
          card.dataset.miniappCard = slug;
          listBox.append(card);
        }
      }
      nodes.push(listBox);

      const newBtn = button("work-choice", t("hub.miniappNew"), () => {
        if (miniappEditorOpen) {
          miniappEditorOpen = false;
          renderPanel();
        } else {
          openNewMiniapp();
        }
      }, miniappEditorOpen ? "close" : "plus");
      newBtn.dataset.miniappAction = "new";
      newBtn.disabled = miniappsBusy;
      nodes.push(newBtn);

      let codeAreaToFocus = null;
      if (miniappEditorOpen) {
        const slugField = entry(t("hub.miniappSlug"), () => nameField.focus());
        slugField.value = miniappSlug;
        slugField.autocapitalize = "none";
        slugField.spellcheck = false;
        slugField.dataset.miniappField = "slug";
        slugField.disabled = miniappsBusy;
        slugField.addEventListener("input", () => { miniappSlug = slugField.value; });

        const nameField = entry(t("hub.miniappName"), () => descField.focus());
        nameField.value = miniappName;
        nameField.dataset.miniappField = "name";
        nameField.disabled = miniappsBusy;
        nameField.addEventListener("input", () => { miniappName = nameField.value; });

        const descField = entry(t("hub.miniappDesc"), () => codeField.focus());
        descField.value = miniappDesc;
        descField.dataset.miniappField = "description";
        descField.disabled = miniappsBusy;
        descField.addEventListener("input", () => { miniappDesc = descField.value; });

        const codeField = node("textarea", "work-entry work-miniapp-code");
        codeField.placeholder = t("hub.miniappCodeHint");
        codeField.setAttribute("aria-label", t("hub.miniappCodeHint"));
        codeField.spellcheck = false;
        codeField.autocapitalize = "none";
        codeField.rows = 8;
        codeField.value = miniappHtml;
        codeField.dataset.miniappCode = "true";
        codeField.dataset.miniappField = "html";
        codeField.disabled = miniappsBusy;
        codeField.addEventListener("input", () => { miniappHtml = codeField.value; });
        codeAreaToFocus = codeField;

        const saveRunBtn = button("work-primary", t("hub.miniappSaveRun"),
          once(event => { if (event.isTrusted) void saveAndRunMiniapp(); }), "ok");
        saveRunBtn.dataset.miniappAction = "saveRun";
        saveRunBtn.disabled = miniappsBusy;

        const form = node("div", "work-hub-form", slugField, nameField, descField, codeField, saveRunBtn);
        form.dataset.miniappForm = "true";
        nodes.push(form);
      }

      panel.replaceChildren(...nodes);
      if (miniappFocusCode && codeAreaToFocus) {
        miniappFocusCode = false;
        codeAreaToFocus.focus();
      }
    }

    let emailShowPass = false;

    function renderEmailTab() {
      if (!emailLoaded && !emailLoading) void loadImapStatus();
      const nodes = [];
      if (emailLoading) nodes.push(node("p", "work-sub", t("apps.loading")));

      const makeEmailAlert = () => {
        if (!emailError) return null;
        const err = node("p", "work-hub-alert", emailError);
        err.setAttribute("role", "status");
        err.dataset.error = "true";
        err.dataset.emailError = "true";
        return err;
      };

      if (emailLoaded || !emailLoading) {
        if (!imapState.connected) {
          const presetObj = EMAIL_PRESETS.find((p) => p.id === emailPreset) || EMAIL_PRESETS[0];
          const presetsLabel = node("p", "work-group", t("hub.emailPresets"));
          const presetsBox = node("div", "work-hub-presets", ...EMAIL_PRESETS.map((preset) => {
            const chip = button("work-hub-preset", preset.label || t("hub.emailPresetCustom"), () => {
              emailPreset = preset.id;
              emailError = "";
              renderPanel();
            });
            chip.dataset.emailPreset = preset.id;
            chip.setAttribute("aria-pressed", String(emailPreset === preset.id));
            chip.disabled = emailBusy;
            return chip;
          }));

          const hasDomain = Boolean(presetObj.domain);
          const addrLabel = node("span", "work-hub-field-label", hasDomain ? t("hub.emailId") : t("hub.emailAddress"));
          const addrField = entry(hasDomain ? t("hub.emailId") : t("hub.emailAddress"), () => passField.focus());
          addrField.type = hasDomain ? "text" : "email";
          addrField.autocomplete = "username";
          addrField.autocapitalize = "none";
          addrField.spellcheck = false;
          addrField.value = emailAddress;
          addrField.dataset.emailField = "address";
          addrField.disabled = emailBusy;

          const domainSuffix = node("span", "work-email-suffix", hasDomain ? `@${presetObj.domain}` : "");
          domainSuffix.dataset.emailSuffix = presetObj.domain || "";
          const syncSuffix = () => {
            domainSuffix.hidden = !hasDomain || emailAddress.includes("@");
          };
          syncSuffix();
          addrField.addEventListener("input", () => {
            emailAddress = addrField.value;
            syncSuffix();
          });
          const addrWrap = node("div", "work-email-input-wrap", addrField, domainSuffix);
          const addrGroup = node("label", "work-email-field-group", addrLabel, addrWrap);

          const passHeader = node("div", "work-email-label-row", node("span", "work-hub-field-label", t("hub.emailPassword")));
          if (presetObj.helpUrl && context.openLink) {
            const helpBtn = button("work-email-help", t("hub.emailOpenAppPass"), (ev) => {
              void context.openLink(presetObj.helpUrl, ev);
            });
            helpBtn.dataset.emailHelp = presetObj.id;
            passHeader.append(helpBtn);
          }

          const passField = entry(t("hub.emailPassword"), () => connectBtn.click());
          passField.type = emailShowPass ? "text" : "password";
          passField.autocomplete = "current-password";
          passField.value = emailPassword;
          passField.dataset.emailField = "password";
          passField.disabled = emailBusy;
          passField.addEventListener("input", () => { emailPassword = passField.value; });

          const togglePass = button("work-email-pass-toggle", emailShowPass ? t("hub.emailHidePass") : t("hub.emailShowPass"), () => {
            emailShowPass = !emailShowPass;
            passField.type = emailShowPass ? "text" : "password";
            togglePass.textContent = emailShowPass ? t("hub.emailHidePass") : t("hub.emailShowPass");
            togglePass.setAttribute("aria-pressed", String(emailShowPass));
          });
          togglePass.dataset.emailTogglePass = "true";
          togglePass.setAttribute("aria-pressed", String(emailShowPass));
          togglePass.disabled = emailBusy;

          const passWrap = node("div", "work-email-input-wrap", passField, togglePass);
          const passGroup = node("div", "work-email-field-group", passHeader, passWrap);

          const formChildren = [addrGroup, passGroup];
          if (emailPreset === "custom") {
            const hostField = entry(t("hub.emailHost"), () => portField.focus());
            hostField.value = emailHost;
            hostField.dataset.emailField = "host";
            hostField.disabled = emailBusy;
            hostField.addEventListener("input", () => { emailHost = hostField.value; });

            const portField = entry(t("hub.emailPort"), () => connectBtn.click());
            portField.type = "number";
            portField.value = emailPort;
            portField.dataset.emailField = "port";
            portField.disabled = emailBusy;
            portField.addEventListener("input", () => { emailPort = portField.value; });
            formChildren.push(hostField, portField);
          }

          const errNode = makeEmailAlert();
          if (errNode) formChildren.push(errNode);

          const connectBtn = button("work-primary", t("hub.emailConnect"), once(() => void connectImap()), "ok");
          connectBtn.dataset.emailAction = "connect";
          connectBtn.disabled = emailBusy;
          formChildren.push(connectBtn);

          const form = node("div", "work-hub-form work-hub-form-flat", ...formChildren);
          form.dataset.emailForm = "true";
          nodes.push(presetsLabel, presetsBox, form, node("p", "work-sub", t("hub.emailHint")));
        } else if (emailView === "inbox") {
          const errNode = makeEmailAlert();
          if (errNode) nodes.push(errNode);
          const backBtn = button("work-link", t("hub.emailBack"), () => {
            emailView = "status";
            emailError = "";
            renderPanel();
          }, "back");
          backBtn.dataset.emailAction = "backStatus";
          nodes.push(backBtn);

          if (Array.isArray(emailInbox) && emailInbox.length) {
            const list = node("div", "work-app-inbox");
            list.dataset.emailInbox = "list";
            for (const msg of emailInbox) {
              const subject = msg.subject.trim() || t("apps.gmailNoSubject");
              const meta = [msg.from.trim(), msg.date.trim()].filter(Boolean).join(" · ");
              const row = button("work-choice work-app-mail", node("span", "", subject),
                () => void readImapMessage(msg));
              if (meta) row.append(node("span", "work-sub", meta));
              row.dataset.emailMsgId = msg.id;
              row.disabled = emailBusy;
              list.append(row);
            }
            nodes.push(list);
          } else if (!emailBusy) {
            nodes.push(node("p", "work-sub", t("hub.emailEmpty")));
          }
          const disconnectBtn = button("work-choice", t("hub.emailDisconnect"), () => void disconnectImap(), "close");
          disconnectBtn.dataset.emailAction = "disconnect";
          disconnectBtn.disabled = emailBusy;
          nodes.push(disconnectBtn);
        } else if (emailView === "read" && emailPreview) {
          const errNode = makeEmailAlert();
          if (errNode) nodes.push(errNode);
          const backBtn = button("work-link", t("hub.emailBack"), () => {
            emailView = "inbox";
            emailError = "";
            renderPanel();
          }, "back");
          backBtn.dataset.emailAction = "backInbox";
          const subject = emailPreview.meta?.subject?.trim() || t("apps.gmailNoSubject");
          const metaLine = [emailPreview.meta?.from?.trim(), emailPreview.meta?.date?.trim()].filter(Boolean).join(" · ");
          const card = node("section", "work-hub-card", node("strong", "", subject),
            ...(metaLine ? [node("p", "work-sub", metaLine)] : []));
          const pre = node("pre", "work-app-preview-text", emailPreview.text);
          pre.dataset.emailPreview = "text";
          const draftBtn = button("work-primary", t("apps.addToDraft"), () => {
            const summaryText = [subject, metaLine, emailPreview.text].filter(Boolean).join(" — ");
            const out = insertDraftText(summaryText);
            if (!out.ok) {
              emailError = out.error;
              renderPanel();
            }
          }, "ok");
          draftBtn.dataset.emailAction = "addToDraft";
          nodes.push(backBtn, card, pre,
            ...(emailPreview.truncated ? [node("p", "work-sub", t("apps.gmailTruncated"))] : []),
            draftBtn);
        } else {
          const errNode = makeEmailAlert();
          if (errNode) nodes.push(errNode);
          const hostLine = imapState.host ? `${imapState.host}${imapState.port ? `:${imapState.port}` : ""}` : "";
          const statusCard = node("section", "work-hub-card",
            node("strong", "", imapState.email),
            ...(hostLine ? [node("p", "work-sub", hostLine)] : []),
            node("p", "work-sub", t("hub.emailConnectedNote")));
          statusCard.dataset.emailConnected = "true";
          const inboxBtn = button("work-primary", t("hub.emailInbox"), () => void loadImapInbox(), "next");
          inboxBtn.dataset.emailAction = "inbox";
          inboxBtn.disabled = emailBusy;
          const disconnectBtn = button("work-choice", t("hub.emailDisconnect"), () => void disconnectImap(), "close");
          disconnectBtn.dataset.emailAction = "disconnect";
          disconnectBtn.disabled = emailBusy;
          nodes.push(statusCard, inboxBtn, disconnectBtn);
        }
      }

      panel.replaceChildren(...nodes);
    }

    function renderPanel() {
      if (!isHubLive() && dialog) return;
      panel.dataset.hubPanel = activeTab;
      if (activeTab === "skills") renderSkillsTab();
      else if (activeTab === "miniapps") renderMiniappsTab();
      else if (activeTab === "email") renderEmailTab();
      else renderMcpTab();
    }

    function renderHub() {
      paintTabs();
      renderPanel();
    }

    renderHub();
    sheet(t("hub.title"), body);
    dialog = body.closest("dialog");
    hubDialog = dialog;
    dialog?.addEventListener("close", () => {
      if (hubDialog === dialog) hubDialog = null;
      if (seq === hubSeq) hubSeq++;
    }, { once: true });
  }

  function importTextToDraft(rawText, expectedKey, expectedScope, expectedAgent, expectedPlatform) {
    const current = () => binding && chosen() && binding.key === expectedKey && binding.scope === expectedScope &&
      binding.agent === expectedAgent && appAccessPlatform() === expectedPlatform;
    return current() ? insertDraftText(rawText, current) : { ok: false, error: t("assistant.changed") };
  }

  function importPhotoToDraft(photoData, expectedKey, expectedScope, expectedAgent, expectedPlatform) {
    if (!binding || !chosen() || binding.key !== expectedKey || binding.scope !== expectedScope ||
        binding.agent !== expectedAgent || appAccessPlatform() !== expectedPlatform) {
      return { ok: false, error: t("assistant.changed") };
    }
    if (photo) return { ok: false, error: t("apps.photoExists") };
    if (!visible || !editor) {
      if (!openAssistantView()) return { ok: false, error: t("apps.routeAssistantFailed") };
    }
    if (!visible || !editor || !ready() || binding.key !== expectedKey ||
        binding.scope !== expectedScope || binding.agent !== expectedAgent ||
        appAccessPlatform() !== expectedPlatform) {
      return { ok: false, error: t("apps.routeAssistantFailed") };
    }
    if (photo) return { ok: false, error: t("apps.photoExists") };
    if (liveVoice || listening) stopAudio();
    dismiss();
    photo = { source: "appPhoto", data: photoData };
    paintPhoto();
    paintInput();
    editor.focus();
    return { ok: true };
  }

  function openAppSheet() {
    const initialPlatform = appPlatform();
    if (!initialPlatform) return;
    if (liveVoice) {
      stopAudio();
      paintInput();
    }
    appSeq++;
    const body = node("div", "work-app-sheet");
    body.dataset.appSheet = initialPlatform;
    let view = "main";
    let busy = false;
    let activeRequestSeq = 0;
    let status = null;
    let inbox = null;
    let previewData = null;
    let shortcutInput = "";
    let shortcutPending = "";
    let shortcutError = "";
    let dialog = null;

    const isSheetLive = () => !!(dialog && dialog.isConnected && dialog.open &&
      !dialog.classList.contains("work-leaving") && body.isConnected);

    const setHeading = (label) => {
      if (!dialog) return;
      const headingEl = dialog.querySelector("header h2");
      if (headingEl) headingEl.textContent = label;
      dialog.setAttribute("aria-label", label);
    };

    const setView = (next) => {
      view = next;
      status = null;
      if (next !== "shortcut") {
        shortcutPending = "";
        shortcutError = "";
      }
      if (next !== "preview") previewData = null;
      renderView();
      if (dialog) dialog.scrollTop = 0;
    };

    async function runAppRequest(action, payload = {}, opts = {}) {
      const { requireAccess = true, requireGmailConnected = false } = opts;
      if (busy || !isSheetLive()) return { ignored: true };
      const platform = appPlatform();
      if (!platform || platform !== initialPlatform || !binding?.direct || !binding.key) return { ignored: true };
      if (requireAccess && appAccessPlatform() !== initialPlatform) return { ignored: true };
      if (requireGmailConnected && gmailState() !== "connected") return { ignored: true };
      const start = generation;
      const seq = ++appSeq;
      const key = binding.key;
      const scope = binding.scope;
      const agent = binding.agent;
      activeRequestSeq = seq;
      busy = true;
      status = null;
      renderView();
      let answer;
      try {
        answer = await request(endpoint, { action, key, ...payload });
      } catch {
        answer = { status: 0, value: null };
      }
      const isCurrent = activeRequestSeq === seq;
      if (isCurrent) activeRequestSeq = 0;
      const stillValid = start === generation && seq === appSeq && isSheetLive() &&
        appPlatform() === initialPlatform && binding?.direct === true &&
        binding.key === key && binding.scope === scope && binding.agent === agent &&
        (!requireAccess || appAccessPlatform() === initialPlatform) &&
        (!requireGmailConnected || gmailState() === "connected");
      if (!stillValid) {
        if (isCurrent && busy) {
          busy = false;
          if (isSheetLive()) renderView();
        }
        return { ignored: true };
      }
      busy = false;
      if (answer.status === 204) return { state: "cancelled" };
      if (answer.status === 409 &&
          (answer.value?.error === "cancelled" || answer.value?.error === "gmail-cancelled")) {
        return { state: "cancelled" };
      }
      if (answer.status === 501 || answer.status === 503) return { state: "unavailable" };
      if (answer.status !== 200 || !answer.value || typeof answer.value !== "object") {
        return { state: "error" };
      }
      if (answer.value.key !== key) return { state: "stale" };
      if (answer.value.cancelled === true || answer.value.canceled === true) return { state: "cancelled" };
      if (answer.value.unavailable === true) return { state: "unavailable" };
      return { state: "ok", value: answer.value, key, scope, agent };
    }

    function handleOutcome(res, retryFn) {
      if (res.ignored) return false;
      if (res.state === "ok") return true;
      const messageKey = res.state === "cancelled" ? "apps.cancelled"
        : res.state === "unavailable" ? "apps.unavailable" : "apps.error";
      status = {
        kind: res.state,
        text: t(messageKey),
        tone: res.state === "cancelled" ? "info" : "error",
        retry: retryFn,
      };
      renderView();
      return false;
    }

    async function doTakeAppInput() {
      const res = await runAppRequest("takeAppInput");
      if (!handleOutcome(res, doTakeAppInput)) return;
      const { value, key, scope, agent } = res;
      const img = validPhotoData(value.photo);
      if (img) {
        previewData = { kind: "photo", photo: img, key, scope, agent };
        status = null;
        view = "preview";
        renderView();
        return;
      }
      if (typeof value.text === "string" && value.text.trim()) {
        previewData = { kind: "text", text: value.text.replace(/\r\n?/g, "\n"), truncated: false, key, scope, agent };
        status = null;
        view = "preview";
        renderView();
        return;
      }
      if (value.empty === true || value.text === "" || (value.text == null && value.photo == null)) {
        status = { kind: "empty", text: t("apps.emptyResult"), tone: "info", retry: doTakeAppInput };
        renderView();
        return;
      }
      status = { kind: "error", text: t("apps.error"), tone: "error", retry: doTakeAppInput };
      renderView();
    }

    async function doPasteAppText() {
      const res = await runAppRequest("pasteAppText");
      if (!handleOutcome(res, doPasteAppText)) return;
      const { value, key, scope, agent } = res;
      if (typeof value.text === "string" && value.text.trim()) {
        previewData = { kind: "text", text: value.text.replace(/\r\n?/g, "\n"), truncated: false, key, scope, agent };
        status = null;
        view = "preview";
        renderView();
        return;
      }
      if (value.empty === true || value.text === "" || value.text == null) {
        status = { kind: "empty", text: t("apps.emptyResult"), tone: "info", retry: doPasteAppText };
        renderView();
        return;
      }
      status = { kind: "error", text: t("apps.error"), tone: "error", retry: doPasteAppText };
      renderView();
    }

    async function doOpenApp(appId) {
      if (!appIdsFor(initialPlatform).includes(appId)) return;
      const res = await runAppRequest("openApp", { app: appId });
      if (!handleOutcome(res, () => doOpenApp(appId))) return;
      const { value } = res;
      if (value.opened === true) {
        const appName = t(`app.${appId}`);
        status = {
          kind: "ok",
          text: t(value.web === true ? "apps.openedWeb" : "apps.openedApp", { app: appName }),
          tone: "info",
        };
        renderView();
        return;
      }
      if (value.opened === false) {
        status = { kind: "unavailable", text: t("apps.unavailable"), tone: "error", retry: () => doOpenApp(appId) };
        renderView();
        return;
      }
      status = { kind: "error", text: t("apps.error"), tone: "error", retry: () => doOpenApp(appId) };
      renderView();
    }

    async function doRunShortcut(exactName) {
      if (initialPlatform !== "ios") return;
      if (!exactName || exactName.length > SHORTCUT_MAX || [...exactName].length > SHORTCUT_MAX || HAS_CTRL.test(exactName)) return;
      const res = await runAppRequest("runShortcut", { name: exactName });
      if (!handleOutcome(res, () => doRunShortcut(exactName))) return;
      const { value } = res;
      if (value.opened === true) {
        shortcutPending = "";
        status = { kind: "ok", text: t("apps.shortcutOpened", { name: exactName }), tone: "info" };
        renderView();
        return;
      }
      if (value.opened === false) {
        status = { kind: "unavailable", text: t("apps.unavailable"), tone: "error", retry: () => doRunShortcut(exactName) };
        renderView();
        return;
      }
      status = { kind: "error", text: t("apps.error"), tone: "error", retry: () => doRunShortcut(exactName) };
      renderView();
    }

    async function doGmailConnect() {
      if (gmailState() !== "off" || appAccessPlatform() !== initialPlatform) return;
      const res = await runAppRequest("gmailConnect");
      if (!handleOutcome(res, doGmailConnect)) return;
      const { value } = res;
      if (value.gmail === "connected") {
        binding.gmail = "connected";
        status = { kind: "ok", text: t("apps.gmailConnected"), tone: "info" };
        renderView();
        return;
      }
      if (value.gmail === "off") {
        binding.gmail = "off";
        status = { kind: "cancelled", text: t("apps.cancelled"), tone: "info", retry: doGmailConnect };
        renderView();
        return;
      }
      status = { kind: "error", text: t("apps.error"), tone: "error", retry: doGmailConnect };
      renderView();
    }

    async function doGmailDisconnect() {
      if (gmailState() !== "connected") return;
      const res = await runAppRequest("gmailDisconnect", {}, { requireAccess: false, requireGmailConnected: true });
      if (!handleOutcome(res, doGmailDisconnect)) return;
      const { value } = res;
      if (value.gmail === "off") {
        binding.gmail = "off";
        inbox = null;
        if (previewData?.kind === "gmail") previewData = null;
        view = "main";
        status = { kind: "ok", text: t("apps.gmailDisconnected"), tone: "info" };
        renderView();
        return;
      }
      if (value.gmail === "connected") {
        binding.gmail = "connected";
        status = { kind: "error", text: t("apps.error"), tone: "error", retry: doGmailDisconnect };
        renderView();
        return;
      }
      status = { kind: "error", text: t("apps.error"), tone: "error", retry: doGmailDisconnect };
      renderView();
    }

    async function doGmailInbox() {
      if (busy || gmailState() !== "connected" || appAccessPlatform() !== initialPlatform) return;
      view = "gmailInbox";
      const res = await runAppRequest("gmailInbox", {}, { requireAccess: true, requireGmailConnected: true });
      if (!handleOutcome(res, doGmailInbox)) return;
      const { value } = res;
      if (!Array.isArray(value.messages)) {
        inbox = null;
        status = { kind: "error", text: t("apps.error"), tone: "error", retry: doGmailInbox };
        renderView();
        return;
      }
      inbox = value.messages
        .filter((m) => m && typeof m === "object" && typeof m.id === "string" && m.id)
        .map((m) => ({
          id: m.id,
          from: typeof m.from === "string" ? m.from : "",
          subject: typeof m.subject === "string" ? m.subject : "",
          date: typeof m.date === "string" ? m.date : "",
        }));
      status = inbox.length ? null : { kind: "empty", text: t("apps.gmailEmpty"), tone: "info", retry: doGmailInbox };
      renderView();
    }

    async function doGmailRead(msg) {
      if (gmailState() !== "connected" || !msg?.id || appAccessPlatform() !== initialPlatform) return;
      const res = await runAppRequest("gmailRead", { id: msg.id }, { requireAccess: true, requireGmailConnected: true });
      if (!handleOutcome(res, () => doGmailRead(msg))) return;
      const { value, key, scope, agent } = res;
      if (typeof value.text === "string" && value.text.trim()) {
        const bounded = truncateUtf8(value.text.replace(/\r\n?/g, "\n"), GMAIL_PREVIEW_BYTES);
        previewData = {
          kind: "gmail",
          text: bounded.text,
          truncated: bounded.truncated,
          meta: msg,
          key,
          scope,
          agent,
        };
        status = null;
        view = "preview";
        renderView();
        return;
      }
      if (value.empty === true || value.text === "") {
        status = { kind: "empty", text: t("apps.emptyResult"), tone: "info", retry: () => doGmailRead(msg) };
        renderView();
        return;
      }
      status = { kind: "error", text: t("apps.error"), tone: "error", retry: () => doGmailRead(msg) };
      renderView();
    }

    function statusBlock() {
      if (busy) {
        const loading = node("p", "work-sub", t("apps.loading"));
        loading.setAttribute("role", "status");
        loading.setAttribute("aria-live", "polite");
        loading.dataset.appStatus = "loading";
        return loading;
      }
      if (!status) return null;
      const line = node("p", "work-sub", status.text);
      if (status.tone === "error") line.dataset.error = "true";
      const box = node("div", "work-app-status", line);
      box.setAttribute("role", "status");
      box.setAttribute("aria-live", "polite");
      box.dataset.appStatus = status.kind;
      if (status.retry) {
        const retryBtn = button("work-choice", t("apps.retry"), once(() => {
          const fn = status.retry;
          status = null;
          void fn();
        }));
        retryBtn.dataset.appAction = "retry";
        box.append(retryBtn);
      }
      return box;
    }

    function gmailSection(accessOn) {
      const state = gmailState();
      if (!state) return null;
      const section = node("section", "work-app-section", node("h3", "work-group", t("apps.sectionGmail")));
      section.dataset.appGmail = state;
      if (state === "unconfigured") {
        section.append(node("p", "work-sub", t("apps.gmailUnconfigured")));
        return section;
      }
      if (!accessOn) {
        if (state === "connected") {
          section.append(node("p", "work-sub", t("apps.gmailConnectedOff")));
          const unlink = button("work-choice", t("apps.gmailDisconnect"), once(() => void doGmailDisconnect()), "close");
          unlink.dataset.appAction = "gmailDisconnect";
          unlink.disabled = busy;
          section.append(unlink);
        } else {
          section.append(node("p", "work-sub", t("apps.gmailOffNeedsAccess")));
        }
        return section;
      }
      section.append(node("p", "work-sub", t("apps.gmailReadOnlyNote")));
      if (state === "off") {
        const connect = button("work-choice", t("apps.gmailConnect"), once(() => void doGmailConnect()), "plus");
        connect.dataset.appAction = "gmailConnect";
        connect.disabled = busy;
        section.append(connect);
      } else if (state === "connected") {
        const openInbox = button("work-choice", t("apps.gmailInbox"), once(() => void doGmailInbox()), "next");
        openInbox.dataset.appAction = "gmailInbox";
        openInbox.disabled = busy;
        const unlink = button("work-choice", t("apps.gmailDisconnect"), once(() => void doGmailDisconnect()), "close");
        unlink.dataset.appAction = "gmailDisconnect";
        unlink.disabled = busy;
        section.append(openInbox, unlink);
      }
      return section;
    }

    function renderMain() {
      setHeading(t("apps.connect"));
      const accessOn = appAccessPlatform() === initialPlatform;
      const nodes = [
        node("p", "work-sub", t("apps.scopeNote")),
        node("p", "work-sub", t(initialPlatform === "ios" ? "apps.iosHow" : "apps.androidHow")),
      ];
      if (!accessOn) {
        const switchBtn = button("work-primary", t("apps.openAccessSwitch"), () => access(), "settings");
        switchBtn.dataset.appAction = "openAccess";
        const box = node("section", "work-call",
          node("p", "", node("strong", "", t("apps.accessOffTitle"))),
          node("p", "work-sub", t("apps.accessOffBody")),
          switchBtn);
        box.dataset.appAccess = "off";
        nodes.push(box);
      } else {
        const takeBtn = button("work-choice", t(initialPlatform === "ios" ? "apps.takeInputIos" : "apps.takeInputAndroid"),
          once(() => void doTakeAppInput()), "photo");
        takeBtn.dataset.appAction = "takeAppInput";
        takeBtn.disabled = busy;
        const pasteBtn = button("work-choice", t("apps.pasteText"), once(() => void doPasteAppText()), "edit");
        pasteBtn.dataset.appAction = "pasteAppText";
        pasteBtn.disabled = busy;
        nodes.push(node("section", "work-app-section",
          node("h3", "work-group", t("apps.sectionInput")), takeBtn, pasteBtn));

        const listBtn = button("work-choice", t("apps.openAppList"), () => setView("apps"), "next");
        listBtn.dataset.appAction = "openAppList";
        listBtn.disabled = busy;
        const openSection = node("section", "work-app-section",
          node("h3", "work-group", t("apps.sectionOpen")), listBtn);
        if (initialPlatform === "ios") {
          const shortcutBtn = button("work-choice", t("apps.shortcutOpen"), () => setView("shortcut"), "terminal");
          shortcutBtn.dataset.appAction = "openShortcut";
          shortcutBtn.disabled = busy;
          openSection.append(shortcutBtn);
        }
        nodes.push(openSection);
      }
      const mail = gmailSection(accessOn);
      if (mail) nodes.push(mail);
      const feedback = statusBlock();
      if (feedback) nodes.push(feedback);
      body.replaceChildren(...nodes);
    }

    function renderApps() {
      setHeading(t("apps.openAppList"));
      const back = button("work-link", t("apps.back"), () => setView("main"), "back");
      back.dataset.appAction = "back";
      const nodes = [
        back,
        node("p", "work-sub", t(initialPlatform === "ios" ? "apps.iosOtherAppTip" : "apps.androidAppListNote")),
      ];
      if (initialPlatform === "ios") {
        const toShortcut = button("work-choice", t("apps.shortcutOpen"), () => setView("shortcut"), "terminal");
        toShortcut.dataset.appAction = "openShortcut";
        toShortcut.disabled = busy;
        nodes.push(toShortcut);
      }
      const grid = node("div", "work-app-grid");
      grid.dataset.appList = initialPlatform;
      for (const id of appIdsFor(initialPlatform)) {
        const item = button("work-choice", t(`app.${id}`), once(() => void doOpenApp(id)));
        item.dataset.appId = id;
        item.disabled = busy;
        grid.append(item);
      }
      nodes.push(grid);
      const feedback = statusBlock();
      if (feedback) nodes.push(feedback);
      body.replaceChildren(...nodes);
    }

    function renderShortcut() {
      setHeading(t("apps.shortcutOpen"));
      const back = button("work-link", t("apps.back"), () => setView("main"), "back");
      back.dataset.appAction = "back";
      // Enter never executes the shortcut and never sends any assistant draft.
      const field = entry(t("apps.shortcutPlaceholder"), () => field.blur());
      field.maxLength = SHORTCUT_MAX;
      field.value = shortcutInput;
      field.disabled = busy;
      field.dataset.appField = "shortcutName";
      const errNote = node("p", "work-sub", shortcutError);
      errNote.setAttribute("role", "status");
      errNote.dataset.error = "true";
      errNote.hidden = !shortcutError;
      const confirmSlot = node("div");

      const paintConfirm = () => {
        if (!shortcutPending) {
          confirmSlot.replaceChildren();
          return;
        }
        const nameEl = node("strong", "", shortcutPending);
        nameEl.dataset.appShortcutName = "true";
        const confirmBtn = button("work-primary", t("apps.shortcutConfirmRun"),
          once(() => void doRunShortcut(shortcutPending)), "ok");
        confirmBtn.dataset.appAction = "shortcutConfirm";
        confirmBtn.disabled = busy;
        const cancelBtn = button("work-choice", t("work.cancel"), () => {
          shortcutPending = "";
          paintConfirm();
        });
        cancelBtn.dataset.appAction = "shortcutCancel";
        cancelBtn.disabled = busy;
        const box = node("section", "work-call",
          node("p", "", node("strong", "", t("apps.shortcutConfirmTitle"))),
          node("p", "work-sub", t("apps.shortcutConfirmBody")),
          node("p", "", nameEl),
          node("div", "work-line work-ask-actions", confirmBtn, cancelBtn));
        box.dataset.appConfirm = "shortcut";
        confirmSlot.replaceChildren(box);
      };

      field.addEventListener("input", () => {
        shortcutInput = field.value;
        shortcutError = "";
        errNote.textContent = "";
        errNote.hidden = true;
        if (shortcutPending && shortcutInput.trim() !== shortcutPending) {
          shortcutPending = "";
          paintConfirm();
        }
      });

      const reviewBtn = button("work-primary", t("apps.shortcutReview"), () => {
        if (busy) return;
        const candidate = field.value.trim();
        if (!candidate || candidate.length > SHORTCUT_MAX || [...candidate].length > SHORTCUT_MAX || HAS_CTRL.test(candidate)) {
          shortcutPending = "";
          shortcutError = t("apps.shortcutInvalid");
          errNote.textContent = shortcutError;
          errNote.hidden = false;
          paintConfirm();
          return;
        }
        shortcutInput = candidate;
        field.value = candidate;
        shortcutError = "";
        errNote.textContent = "";
        errNote.hidden = true;
        shortcutPending = candidate;
        paintConfirm();
      }, "ok");
      reviewBtn.dataset.appAction = "shortcutReview";
      reviewBtn.disabled = busy;

      paintConfirm();
      const nodes = [
        back,
        node("p", "work-sub", t("apps.shortcutNote")),
        field,
        errNote,
        reviewBtn,
        confirmSlot,
      ];
      const feedback = statusBlock();
      if (feedback) nodes.push(feedback);
      body.replaceChildren(...nodes);
    }

    function renderGmailInbox() {
      setHeading(t("apps.gmailInboxTitle"));
      const back = button("work-link", t("apps.back"), () => setView("main"), "back");
      back.dataset.appAction = "back";
      const nodes = [
        back,
        node("p", "work-sub", t("apps.gmailReadOnlyNote")),
      ];
      if (Array.isArray(inbox) && inbox.length) {
        const list = node("div", "work-app-inbox");
        list.dataset.appInbox = "list";
        for (const msg of inbox) {
          const subject = msg.subject.trim() || t("apps.gmailNoSubject");
          const meta = [msg.from.trim(), msg.date.trim()].filter(Boolean).join(" · ");
          const row = button("work-choice work-app-mail",
            node("span", "", subject),
            once(() => void doGmailRead(msg)));
          if (meta) row.append(node("span", "work-sub", meta));
          row.dataset.mailId = msg.id;
          row.disabled = busy;
          list.append(row);
        }
        nodes.push(list);
      }
      const feedback = statusBlock();
      if (feedback) nodes.push(feedback);
      const refreshBtn = button("work-choice", t("apps.retry"), once(() => void doGmailInbox()));
      refreshBtn.dataset.appAction = "gmailRefresh";
      refreshBtn.disabled = busy;
      const unlinkBtn = button("work-choice", t("apps.gmailDisconnect"), once(() => void doGmailDisconnect()), "close");
      unlinkBtn.dataset.appAction = "gmailDisconnect";
      unlinkBtn.disabled = busy;
      if (!status?.retry) nodes.push(refreshBtn);
      nodes.push(unlinkBtn);
      body.replaceChildren(...nodes);
    }

    function renderPreview() {
      if (!previewData) {
        view = "main";
        return renderMain();
      }
      setHeading(t("apps.previewTitle"));
      const backTarget = previewData.kind === "gmail" ? "gmailInbox" : "main";
      const back = button("work-link", t(backTarget === "gmailInbox" ? "apps.backInbox" : "apps.back"),
        () => setView(backTarget), "back");
      back.dataset.appAction = "back";
      const agent = chosen();
      const nodes = [
        back,
        node("p", "work-sub", t("apps.previewTarget", { name: agent?.name || t("work.assistant") })),
      ];
      if (!visible) nodes.push(node("p", "work-sub", t("apps.previewRouteNote")));
      if (previewData.kind === "gmail") {
        nodes.push(node("p", "work-sub", t("apps.gmailPreviewNote")));
        const subject = previewData.meta?.subject?.trim() || t("apps.gmailNoSubject");
        const metaLine = [previewData.meta?.from?.trim(), previewData.meta?.date?.trim()].filter(Boolean).join(" · ");
        const headerBox = node("div", "work-call", node("p", "", node("strong", "", subject)));
        if (metaLine) headerBox.append(node("p", "work-sub", metaLine));
        headerBox.dataset.appPreview = "mailHeader";
        nodes.push(headerBox);
      }

      const errorBox = node("p", "work-sub");
      errorBox.setAttribute("role", "status");
      errorBox.setAttribute("aria-live", "polite");
      errorBox.dataset.error = "true";
      errorBox.hidden = true;

      let canAdd = true;
      if (previewData.kind === "photo") {
        const img = node("img", "");
        img.alt = t("apps.photoAlt");
        img.src = `data:image/jpeg;base64,${previewData.photo}`;
        const media = node("div", "work-app-preview-media", img);
        media.dataset.appPreview = "photo";
        nodes.push(media);
        if (photo) {
          canAdd = false;
          errorBox.textContent = t("apps.photoExists");
          errorBox.hidden = false;
        }
      } else {
        const pre = node("pre", "work-app-preview-text", previewData.text);
        pre.dataset.appPreview = "text";
        nodes.push(pre);
        if (previewData.truncated) nodes.push(node("p", "work-sub", t("apps.gmailTruncated")));
      }
      nodes.push(errorBox);

      const addBtn = button("work-primary", t(visible ? "apps.addToDraft" : "apps.openAssistantAdd"), once(() => {
        if (!previewData) return;
        const result = previewData.kind === "photo"
          ? importPhotoToDraft(previewData.photo, previewData.key, previewData.scope, previewData.agent, initialPlatform)
          : importTextToDraft(previewData.text, previewData.key, previewData.scope, previewData.agent, initialPlatform);
        if (!result.ok) {
          errorBox.textContent = result.error;
          errorBox.hidden = false;
        }
      }), "ok");
      addBtn.dataset.appAction = "addToDraft";
      addBtn.disabled = busy || !canAdd;

      const cancelBtn = button("work-choice", t("work.cancel"), () => dismiss(), "close");
      cancelBtn.dataset.appAction = "cancelPreview";

      nodes.push(node("div", "work-line work-ask-actions", addBtn, cancelBtn));
      body.replaceChildren(...nodes);
    }

    function renderView() {
      if (!isSheetLive() && dialog) return;
      const accessOn = appAccessPlatform() === initialPlatform;
      body.dataset.appView = view;
      if (view === "apps" && accessOn) renderApps();
      else if (view === "shortcut" && accessOn && initialPlatform === "ios") renderShortcut();
      else if (view === "gmailInbox" && accessOn && gmailState() === "connected") renderGmailInbox();
      else if (view === "preview" && previewData && accessOn) renderPreview();
      else {
        view = "main";
        body.dataset.appView = "main";
        renderMain();
      }
    }

    renderView();
    sheet(t("apps.connect"), body);
    dialog = body.closest("dialog");
    dialog?.addEventListener("close", () => {
      appSeq++;
      busy = false;
      activeRequestSeq = 0;
      inbox = null;
      previewData = null;
      shortcutInput = "";
      shortcutPending = "";
      status = null;
      if (appSheet?.dialog === dialog) appSheet = null;
    }, { once: true });
    appSheet = {
      dialog,
      sync({ moved, accessChanged, appChanged }) {
        if (!isSheetLive()) {
          if (appSheet?.dialog === dialog) appSheet = null;
          return;
        }
        busy = false;
        activeRequestSeq = 0;
        if (!appPlatform() || appPlatform() !== initialPlatform) {
          dismiss();
          return;
        }
        const accessOn = appAccessPlatform() === initialPlatform;
        if (moved || !accessOn) {
          previewData = null;
          inbox = null;
          shortcutPending = "";
          status = null;
          if (!accessOn) view = "main";
        }
        if (appChanged && gmailState() !== "connected") {
          inbox = null;
          if (previewData?.kind === "gmail") {
            previewData = null;
            view = "main";
          }
          if (view === "gmailInbox") view = "main";
        }
        renderView();
      },
    };
  }

  const OS_PERM_TONES = Object.freeze({
    granted: "ready",
    limited: "warn",
    notDetermined: "warn",
    denied: "halt",
    restricted: "halt",
  });

  function osPermLabel(id) {
    const key = `perm.${id}`;
    const word = t(key);
    return word !== key ? word : String(id || "");
  }

  function osPermStatusLabel(status) {
    const key = `perm.status.${status}`;
    const word = t(key);
    return word !== key ? word : String(status || "");
  }

  function osPermissionsPanel({ autoLoad = false } = {}) {
    if (!device) return empty(t("device.osPermissionsEmpty"));
    const block = node("section", "work-os-perm-block");
    block.dataset.osPermBlock = "1";
    const summary = node("p", "work-sub", "");
    summary.dataset.osPermSummary = "1";
    summary.hidden = true;
    const requestAll = button("work-primary", t("device.requestAllPermissions"),
      once(() => void runRequest(null)), "ok");
    requestAll.dataset.osPermRequestAll = "1";
    requestAll.hidden = !!autoLoad;
    requestAll.disabled = !!autoLoad;
    const settingsBtn = button("work-choice", t("device.openSystemSettings"),
      once(() => void openDeviceSettings()), "settings");
    settingsBtn.dataset.osPermSettings = "1";
    const actionsBox = node("div", "work-os-perm-actions", requestAll, settingsBtn);

    const detailsSummary = node("summary", "work-line", t("device.osPermissionsDetails"), icon("down"));
    const note = node("p", "work-sub", t("device.osPermissionsNote"));
    const list = node("div", "work-os-perm-list");
    list.dataset.osPermList = "1";
    const details = node("details", "work-os-perm-details", detailsSummary, note, list);
    details.dataset.osPermDetails = "1";
    block.append(summary, actionsBox, details);

    let busy = false;
    let requesting = false;
    let loaded = false;
    let interacted = !!autoLoad;
    let rows = [];

    const getDialog = () => block.closest("dialog");
    const isLive = () => {
      const dialog = getDialog();
      return !!(block.isConnected && dialog && dialog.open && !dialog.classList.contains("work-leaving"));
    };

    function syncRequestAll() {
      const show = loaded ? rows.some((one) => one.status === "notDetermined") : !autoLoad;
      requestAll.hidden = !show;
      requestAll.disabled = busy || !show;
    }

    function setBusy(nextBusy, nextRequesting = false) {
      busy = nextBusy;
      requesting = nextRequesting;
      if (busy) {
        list.setAttribute("aria-busy", "true");
        requestAll.setAttribute("aria-busy", "true");
      } else {
        list.removeAttribute("aria-busy");
        requestAll.removeAttribute("aria-busy");
      }
      syncRequestAll();
      for (const btn of list.querySelectorAll(".work-os-perm-row")) btn.disabled = busy;
    }

    function paint(rawPermissions) {
      loaded = true;
      const valid = Array.isArray(rawPermissions)
        ? rawPermissions.filter((one) => one && typeof one.id === "string" && one.id && typeof one.status === "string" && one.status)
        : [];
      rows = valid;
      if (!rows.length) {
        summary.textContent = "";
        summary.hidden = true;
        list.replaceChildren(empty(t("device.osPermissionsEmpty")));
        syncRequestAll();
        return;
      }
      const granted = rows.filter((one) => one.status === "granted").length;
      summary.textContent = t("device.osPermissionsSummary", { granted, total: rows.length });
      summary.hidden = false;
      syncRequestAll();
      list.replaceChildren(...rows.map((perm) => {
        const status = perm.status;
        const badge = node("span", "work-setting-state", osPermStatusLabel(status));
        badge.dataset.tone = OS_PERM_TONES[status] ?? "warn";
        const rowBtn = button("work-os-perm-row",
          node("span", "work-os-perm-label", osPermLabel(perm.id)),
          () => {
            if (busy || !isLive()) return;
            if (status === "notDetermined") void runRequest(perm.id);
            else if (status === "denied" || status === "limited") void openDeviceSettings();
          });
        rowBtn.dataset.osPerm = perm.id;
        rowBtn.dataset.osPermStatus = status;
        rowBtn.disabled = busy;
        rowBtn.append(badge);
        return rowBtn;
      }));
    }

    async function loadPermissions() {
      if (!isLive()) return;
      interacted = true;
      const seq = ++osPermSeq;
      setBusy(true, false);
      const { status, value } = await device("permissions", {});
      if (seq !== osPermSeq || !isLive()) return;
      setBusy(false, false);
      if (status === 200 && Array.isArray(value?.permissions)) paint(value.permissions);
      else if (!rows.length) paint([]);
    }

    async function runRequest(id) {
      if (busy || !isLive()) return;
      interacted = true;
      const seq = ++osPermSeq;
      setBusy(true, true);
      const body = id ? { id } : {};
      const { status, value } = await device("requestPermissions", body);
      if (seq !== osPermSeq || !isLive()) return;
      setBusy(false, false);
      if (status === 200 && Array.isArray(value?.permissions)) paint(value.permissions);
      else void loadPermissions();
    }

    async function openDeviceSettings() {
      if (!isLive()) return;
      await device("openSettings", {});
    }

    details.addEventListener("toggle", () => {
      if (!details.open || !isLive()) return;
      interacted = true;
      if (!loaded && !busy) void loadPermissions();
    });

    const refreshList = () => {
      if (!isLive()) {
        if (osPermRefresh === refreshList) osPermRefresh = null;
        return;
      }
      if (requesting || !interacted) return;
      void loadPermissions();
    };
    osPermRefresh = refreshList;
    queueMicrotask(() => {
      const dialog = getDialog();
      if (!dialog) {
        if (osPermRefresh === refreshList) osPermRefresh = null;
        return;
      }
      dialog.addEventListener("close", () => {
        osPermSeq++;
        if (osPermRefresh === refreshList) osPermRefresh = null;
      }, { once: true });
      if (autoLoad && isLive()) void loadPermissions();
    });

    return block;
  }

  function openOsPermissions() {
    if (!device) {
      sheet(t("device.osPermissions"), empty(t("device.osPermissionsEmpty")));
      return;
    }
    sheet(t("device.osPermissions"), osPermissionsPanel({ autoLoad: true }));
  }

  function onResume() {
    osPermRefresh?.();
  }

  function openVoiceSettings() {
    if (!device) {
      sheet(t("voice.settings"), empty(t("voice.empty")));
      return;
    }
    if (liveVoice || listening || spoken === "speaking") {
      stopAudio(true);
      paintInput();
    }
    const seq = ++voiceSeq;
    const body = node("div", "work-voice-sheet");
    body.dataset.voiceSheet = "true";

    const clamp = (val, min, max, fallback) => {
      const num = Number(val);
      if (!Number.isFinite(num)) return fallback;
      return Math.round(Math.min(max, Math.max(min, num)) * 100) / 100;
    };
    const parseVoiceValue = (raw) => {
      if (!raw) return { name: "", locale: "" };
      const at = raw.indexOf("||");
      return at < 0 ? { name: raw, locale: "" } : { name: raw.slice(0, at), locale: raw.slice(at + 2) };
    };
    const formatRate = (rate) => `${(rate / 0.5).toFixed(2)}x`;
    const formatPitch = (pitch) => pitch.toFixed(2);
    const normalizeVoices = (raw) => Array.isArray(raw)
      ? raw.filter((v) => v && typeof v.name === "string" && v.name)
      : [];
    const voiceOptionText = (v) => {
      const loc = typeof v.locale === "string" ? v.locale : "";
      const label = typeof v.label === "string" && v.label.trim() ? v.label.trim() : v.name;
      return loc && !label.endsWith(`(${loc})`) ? `${label} (${loc})` : label;
    };

    let currentEngine = "system";
    let systemVoices = [];
    let neuralVoices = [];
    const remembered = {
      system: { name: "", locale: "" },
      neural: { name: "", locale: "" },
    };

    const engineLabel = node("span", "work-voice-label", t("voice.engine"));
    const systemEngineBtn = button("work-voice-engine", t("voice.engineSystem"), () => switchEngine("system"));
    systemEngineBtn.dataset.voiceEngine = "system";
    systemEngineBtn.setAttribute("aria-pressed", "true");
    const neuralEngineBtn = button("work-voice-engine", t("voice.engineNeural"), () => switchEngine("neural"));
    neuralEngineBtn.dataset.voiceEngine = "neural";
    neuralEngineBtn.setAttribute("aria-pressed", "false");
    const engineGroup = node("div", "work-voice-engines", systemEngineBtn, neuralEngineBtn);
    engineGroup.setAttribute("role", "group");
    engineGroup.setAttribute("aria-label", t("voice.engine"));

    const pickerId = "work-voice-picker";
    const pickerLabel = node("label", "work-voice-label", t("voice.settingsShort"));
    pickerLabel.htmlFor = pickerId;
    const pickerSelect = node("select", "work-voice-select");
    pickerSelect.id = pickerId;
    pickerSelect.dataset.voicePicker = "true";
    pickerSelect.setAttribute("aria-label", t("voice.settingsShort"));
    pickerSelect.append(new Option(t("voice.defaultVoice"), ""));

    const emptyNote = node("p", "work-sub", t("voice.empty"));
    emptyNote.dataset.voiceEmpty = "true";
    emptyNote.hidden = true;

    const rateId = "work-voice-rate";
    const rateOut = node("span", "work-voice-value", formatRate(0.5));
    rateOut.dataset.voiceRateValue = "true";
    const rateLabel = node("label", "work-voice-label", t("voice.rate"));
    rateLabel.htmlFor = rateId;
    const rateInput = node("input", "work-voice-slider");
    rateInput.id = rateId;
    rateInput.type = "range";
    rateInput.min = "0.25";
    rateInput.max = "0.75";
    rateInput.step = "0.05";
    rateInput.value = "0.5";
    rateInput.dataset.voiceRate = "true";
    rateInput.setAttribute("aria-label", t("voice.rate"));

    const pitchId = "work-voice-pitch";
    const pitchOut = node("span", "work-voice-value", formatPitch(1.0));
    pitchOut.dataset.voicePitchValue = "true";
    const pitchLabel = node("label", "work-voice-label", t("voice.pitch"));
    pitchLabel.htmlFor = pitchId;
    const pitchInput = node("input", "work-voice-slider");
    pitchInput.id = pitchId;
    pitchInput.type = "range";
    pitchInput.min = "0.70";
    pitchInput.max = "1.40";
    pitchInput.step = "0.05";
    pitchInput.value = "1";
    pitchInput.dataset.voicePitch = "true";
    pitchInput.setAttribute("aria-label", t("voice.pitch"));

    const currentPayload = () => {
      const { name, locale } = parseVoiceValue(pickerSelect.value);
      return {
        engine: currentEngine,
        name,
        locale,
        rate: clamp(rateInput.value, 0.25, 0.75, 0.5),
        pitch: clamp(pitchInput.value, 0.70, 1.40, 1.0),
      };
    };

    const previewBtn = button("work-primary", t("voice.preview"), () => {
      if (!isLive()) return;
      void device("setVoiceSettings", {
        ...currentPayload(),
        preview: t("voice.previewSample"),
      });
    }, "voice");
    previewBtn.dataset.voicePreview = "true";

    const tip = node("p", "work-sub work-voice-tip", t("voice.iosTip"));
    tip.dataset.voiceTip = "true";

    body.append(
      node("div", "work-voice-field", engineLabel, engineGroup),
      node("div", "work-voice-field", pickerLabel, pickerSelect, emptyNote),
      node("div", "work-voice-field",
        node("div", "work-line work-voice-row", rateLabel, rateOut), rateInput),
      node("div", "work-voice-field",
        node("div", "work-line work-voice-row", pitchLabel, pitchOut), pitchInput),
      previewBtn,
      tip,
    );

    let dialog = null;
    const isLive = () => !!(seq === voiceSeq && dialog && dialog.isConnected &&
      dialog.open && !dialog.classList.contains("work-leaving") && body.isConnected);

    const setControlsDisabled = (disabled) => {
      systemEngineBtn.disabled = disabled;
      neuralEngineBtn.disabled = disabled;
      pickerSelect.disabled = disabled;
      rateInput.disabled = disabled;
      pitchInput.disabled = disabled;
      previewBtn.disabled = disabled;
    };

    const applyEngine = (engine, preferred = null) => {
      currentEngine = engine === "neural" ? "neural" : "system";
      systemEngineBtn.setAttribute("aria-pressed", String(currentEngine === "system"));
      neuralEngineBtn.setAttribute("aria-pressed", String(currentEngine === "neural"));
      const isNeural = currentEngine === "neural";
      const list = isNeural ? neuralVoices : systemVoices;
      const opts = (!isNeural || list.length === 0) ? [new Option(t("voice.defaultVoice"), "")] : [];
      for (const v of list) {
        const loc = typeof v.locale === "string" ? v.locale : "";
        opts.push(new Option(voiceOptionText(v), `${v.name}||${loc}`));
      }
      pickerSelect.replaceChildren(...opts);
      const wantName = typeof preferred?.name === "string" ? preferred.name : "";
      const wantLocale = typeof preferred?.locale === "string" ? preferred.locale : "";
      const match = wantName
        ? list.find((v) => v.name === wantName && (!wantLocale || v.locale === wantLocale))
        : null;
      if (match) {
        pickerSelect.value = `${match.name}||${typeof match.locale === "string" ? match.locale : ""}`;
      } else if (isNeural && list.length > 0) {
        const first = list[0];
        pickerSelect.value = `${first.name}||${typeof first.locale === "string" ? first.locale : ""}`;
      } else {
        pickerSelect.value = "";
      }
      remembered[currentEngine] = parseVoiceValue(pickerSelect.value);
      emptyNote.textContent = t(isNeural ? "voice.neuralEmpty" : "voice.empty");
      emptyNote.hidden = list.length > 0;
      tip.textContent = t(isNeural ? "voice.neuralHint" : "voice.iosTip");
    };

    const saveSettings = () => {
      if (!isLive()) return;
      void device("setVoiceSettings", currentPayload());
    };

    function switchEngine(nextEngine) {
      if (!isLive()) return;
      const normalized = nextEngine === "neural" ? "neural" : "system";
      if (normalized === currentEngine) return;
      remembered[currentEngine] = parseVoiceValue(pickerSelect.value);
      applyEngine(normalized, remembered[normalized]);
      saveSettings();
    }

    rateInput.addEventListener("input", () => {
      rateOut.textContent = formatRate(clamp(rateInput.value, 0.25, 0.75, 0.5));
    });
    pitchInput.addEventListener("input", () => {
      pitchOut.textContent = formatPitch(clamp(pitchInput.value, 0.70, 1.40, 1.0));
    });
    pickerSelect.addEventListener("change", () => {
      remembered[currentEngine] = parseVoiceValue(pickerSelect.value);
      saveSettings();
    });
    rateInput.addEventListener("change", saveSettings);
    pitchInput.addEventListener("change", saveSettings);

    setControlsDisabled(true);
    sheet(t("voice.settings"), body);
    dialog = body.closest("dialog");
    dialog?.addEventListener("close", () => {
      if (seq === voiceSeq) voiceSeq++;
    }, { once: true });

    void (async () => {
      await stopping;
      if (!isLive()) return;
      const { status, value } = await device("voiceSettings", {});
      if (!isLive()) return;
      setControlsDisabled(false);
      systemVoices = status === 200 ? normalizeVoices(value?.voices) : [];
      neuralVoices = status === 200 ? normalizeVoices(value?.neuralVoices) : [];
      const selected = status === 200 && value?.selected && typeof value.selected === "object"
        ? value.selected
        : null;
      const initialEngine = selected?.engine === "neural" ? "neural" : "system";
      applyEngine(initialEngine, {
        name: typeof selected?.name === "string" ? selected.name : "",
        locale: typeof selected?.locale === "string" ? selected.locale : "",
      });
      const rate = clamp(selected?.rate, 0.25, 0.75, 0.5);
      const pitch = clamp(selected?.pitch, 0.70, 1.40, 1.0);
      rateInput.value = String(rate);
      rateOut.textContent = formatRate(rate);
      pitchInput.value = String(pitch);
      pitchOut.textContent = formatPitch(pitch);
    })();
  }

  function chooseScreenTarget() {
    const stamp = teamStamp();
    const pick = (target, label) => {
      const selected = (binding.screenTarget ?? null) === target;
      const item = button("work-choice", label, once(async event => {
        if (!event.isTrusted) return;
        if (selected) return access();
        dismiss();
        if (!appAccessPlatform() || stamp !== teamStamp() || (target && !binding.screenTargets?.[target])) {
          return fail("assistant.changed");
        }
        const value = await threadAction({ action: "selectScreenTarget", target });
        if (!value || !binding?.direct || value.scope !== binding.scope || value.key !== binding.key) return;
        applyAutomationState(value, value.automation);
        access();
      }));
      item.setAttribute("aria-pressed", String(selected));
      if (selected) item.append(icon("ok"));
      item.disabled = !!(pending || waiting || asking || liveVoice);
      return item;
    };
    sheet(t("screen.choose"), node("p", "work-sub", t("screen.hint")),
      pick(null, t("screen.local")),
      ...Object.entries(binding.screenTargets).map(([id, label]) => pick(id, label)));
  }

  function access() {
    if (isPairedIde()) return;
    storageSeq++;
    const details = node("div");
    const note = node("p", "work-sub", policy());
    note.setAttribute("role", "status");
    const appBox = node("div");
    appBox.hidden = true;
    const screenBox = node("div");
    screenBox.hidden = true;
    const storageBox = node("div");
    storageBox.hidden = true;
    let checkButton = null;
    const syncStorage = (resetBusy = false) => {
      if (!storageBox.isConnected) {
        if (syncSheetStorage === syncStorage) syncSheetStorage = null;
        return;
      }
      if (!appPlatform()) {
        appBox.hidden = true;
        appBox.replaceChildren();
      } else if (appBox.hidden || !appBox.firstChild) {
        appBox.replaceChildren(appConnectChoice());
        appBox.hidden = false;
      }
      const screens = appAccessPlatform() && binding.screenTargets;
      screenBox.hidden = !screens || !Object.keys(screens).length;
      if (!screenBox.hidden) {
        const label = screens[binding.screenTarget] ?? t("screen.local");
        screenBox.replaceChildren(button("work-choice",
          node("span", "work-body", t("screen.choose"), node("span", "work-sub", label)),
          chooseScreenTarget, "settings"));
      }
      if (!canShowStorage()) {
        storageBox.hidden = true;
        storageBox.replaceChildren();
        checkButton = null;
        return;
      }
      if (storageBox.hidden || !checkButton) {
        const result = node("div");
        result.setAttribute("role", "status");
        result.setAttribute("aria-live", "polite");
        result.hidden = true;
        const check = button("work-choice", t("device.storageCheck"), once(() => {
          void checkStorage(check, result, storageBox);
        }));
        check.dataset.storageAction = "check";
        checkButton = check;
        storageBox.replaceChildren(check, result);
        storageBox.hidden = false;
      } else if (resetBusy && checkButton.disabled) {
        checkButton.disabled = false;
        checkButton.removeAttribute("aria-busy");
      }
    };
    const toggle = button("work-choice", t(binding.direct ? "device.automation" : "device.quick"),
      once(() => setAutomation(toggle, note, details)));
    toggle.setAttribute("role", "switch");
    toggle.setAttribute("aria-checked", String(automated()));
    const rows = [toggle, note];
    if (device) {
      if (binding.direct) rows.push(button("work-choice",
        node("span", "work-body", t("memory.title"), node("span", "work-sub", t("memory.sub"))),
        personalize, "assistant"));
      if (hasHome()) rows.push(button("work-choice", t("team.profiles"), home.edit, "people"));
      const voiceRow = button("work-choice",
        node("span", "work-body", t("voice.settings"), node("span", "work-sub", t("voice.settingsSub"))),
        () => openVoiceSettings(), "voice");
      voiceRow.dataset.voiceSettingsOpen = "true";
      rows.push(voiceRow);
    }
    if (binding.direct) {
      if (device) rows.push(osPermissionsPanel({ autoLoad: false }));
      rows.push(appBox, screenBox, storageBox);
      if (Array.isArray(binding.tools)) {
        details.append(toolList());
        rows.push(details);

      }
    }
    if (!standalone && !binding.direct) rows.push(button("work-choice", t("work.permissions"), permissions, "settings"));
    sheet(t("device.settings"), ...rows);
    syncSheetStorage = syncStorage;
    syncStorage();
  }

  /* ---- the phone's own conversations ------------------------------------- */

  // The conversation on screen moved (another one, or a new one): what the
  // page drew of the one before goes, and a read still out is dropped.
  function adoptThread(value) {
    const { page: _, threads: __, ...rest } = value;
    // What is half written is the person's: it comes along.
    const draft = [text, imported, photo, literalDraft];
    clear();
    [text, imported, photo, literalDraft] = draft;
    // One that was with another AI brings that AI, and what it can do.
    const { providers, nameMax } = binding, moved = value.agent && value.agent !== binding.agent;
    binding = { ...(moved ? { providers, nameMax } : binding), ...rest, name: named(value) };
    render();
    void read();
    if (moved) void refresh();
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
    if (body.action === "setTeamProfile" && value?.error === "team-name") {
      paintInput();
      return value;
    }
    if (status !== 200 || !value?.key) {
      failure = body.action === "clearThreads" ? "assistant.clearFailed" : "assistant.changed";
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
    clearStorage(true);
    await threadAction(binding.direct ? { action: "newThread" } : { action: "reset" });
  }

  async function threads() {
    if (pending) return;
    const list = node("div", "work-threads");
    sheet(t("assistant.threads"), button("work-choice", t("assistant.newChat"), newChat, "newChat"), list);
    const value = await threadAction({ action: "threads" });
    if (value && list.isConnected) fillThreads(list, value.threads ?? []);
  }

  function fillThreads(list, rows) {
    list.parentElement.querySelector(".work-clear")?.remove();
    if (rows.length) list.after(button("work-link work-clear", t("assistant.clearThreads"), () => askClear(rows.length), "trash"));
    if (!rows.length) return list.replaceChildren(empty(t("assistant.noThreads")));
    list.replaceChildren(...rows.map((row) => {
      const ai = binding.providers?.find((one) => one.id === row.agent);
      const about = [ai && teamName(ai), row.last].filter(Boolean).join(" · ");
      const open = button("work-choice", node("span", "work-body",
        node("span", "work-line", node("strong", "", row.title || t("assistant.untitled")),
          node("span", "work-sub", row.current ? t("assistant.current") : when(row.at))),
        ...about ? [node("span", "work-sub", about)] : []),
      () => row.current ? dismiss() : void threadAction({ action: "openThread", id: row.id }));
      if (row.current) open.setAttribute("aria-current", "true");
      const item = node("div", "work-line work-thread", open);
      item.append(button("work-icon", t("assistant.deleteThread"), once(() => deleteThread(row, list)), "trash", true));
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
      // The list keeps its height: the rows below move up, nothing drops
      // under the finger, and the undo bar has the room left at the end.
      list.style.minHeight = `${list.offsetHeight}px`;
      fillThreads(list, value.threads ?? []);
      const next = list.children[Math.min(at, list.children.length - 1)]?.querySelector("button");
      (next ?? list.closest("dialog")?.querySelector("button"))?.focus();
    }
    undoBar(row);
  }

  // Nothing brings these back: the person first reads how many go.
  function askClear(count) {
    if (pending) return;
    sheet(t("assistant.clearQuestion", { count }), node("p", "work-sub", t("assistant.clearHelp")),
      button("work-primary work-halt", t("assistant.clearConfirm"), once(async () => {
        if (pending) return;
        haptic?.("light");
        // The history shows what is left: nothing.
        if (await threadAction({ action: "clearThreads", count })) await threads();
        else dismiss();
      }), "trash"),
      button("work-choice", t("tool.cancel"), threads, "close"));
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
    const name = displayName();
    context.renameTab(name);
    log?.setAttribute("aria-label", name);
    if (editor && chosen()) paintPlaceholder();
    for (const label of root.querySelectorAll(".work-bot-name")) {
      label.textContent = label.dataset.via ? recipientName(label.dataset.via) : speakerName();
    }
    root.querySelector(".work-chat-head .work-subheading .work-options-label").textContent = name;
    title.setAttribute("aria-label", titleAction(name));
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
    if (automated() || name === "listen" && listening) return proceed();
    const live = run === startLive;
    sheet(t(live ? "assistant.liveVoice" : label), node("p", "work-sub",
      t(live ? "device.live" : `device.${name === "camera" ? "photo" : name}`)),
      button("work-primary", t("device.once"), proceed, symbol),
      isPairedIde()
        ? button("work-choice", t("work.cancel"), dismiss)
        : button("work-choice", t("device.settings"), access, "settings"));
  }

  const roster = () => binding?.direct && binding.teamPreset?.lead === binding.agent ? binding.teamPreset : null;
  const activeTeam = () => roster()?.enabled ? roster() : null;
  const teamPayload = ({ ids, search, discuss, adaptive }) => ({
    team: ids, search, discuss, ...(adaptive ? { adaptive: true } : {}),
  });
  function toggleTeam() {
    const saved = roster();
    if (!saved) return chooseTeam();
    if (!pending && !waiting && !asking && !liveVoice) void applyTeam(saved.enabled ? null : saved, teamStamp());
  }

  async function applyTeam(choice, stamp) {
    dismiss();
    if (!binding?.direct || stamp !== teamStamp()) return fail("assistant.changed");
    const value = await threadAction({ action: "setTeam", ...(choice ? teamPayload(choice) : { team: null }) });
    if (!value || !binding?.direct || value.scope !== binding.scope || value.key !== binding.key) return;
    binding.teamPreset = value.teamPreset ?? null;
    failure = value.saved === false || (!!choice !== !!activeTeam()) ? "team.saveFailed" : "";
    paintInput();
  }

  const teammates = () => (binding?.providers || []).filter((p) => isDirectId(p.id) && p.id !== binding.agent);
  function teamStamp() {
    return JSON.stringify([binding?.key, binding?.scope, binding?.agent, teammates().map((p) => p.id)]);
  }

  function chooseTeam() {
    if (!binding?.direct || !chosen() || pending || waiting || asking || liveVoice) return;
    const members = teammates();
    const title = node("div", "work-team-lead", node("strong", "", teamName(chosen())), node("span", "work-sub", t("team.lead")));
    if (!members.length) return sheet(t("team.title"), title, node("p", "work-sub", t("team.connect")),
      button("work-primary", t("assistant.accounts"), () => void accounts()));
    const stamp = teamStamp();
    const selected = roster();
    const included = new Set(selected?.ids ?? []);
    const canSearch = canUseTool("web_search");
    let search = canSearch && selected?.search === true;
    // A saved team keeps the participation the person chose before Auto existed.
    let mode = !selected || selected.adaptive ? "auto" : selected.discuss ? "debate" : "all";
    const modes = node("div", "work-tabs work-team-modes");
    modes.setAttribute("role", "group");
    modes.setAttribute("aria-label", t("team.mode"));
    const hint = node("p", "work-sub");
    hint.setAttribute("aria-live", "polite");
    for (const name of ["auto", "all", "debate"]) {
      const pick = button("", t("team." + name), () => { mode = name; refreshApply(); });
      pick.dataset.mode = name;
      modes.append(pick);
    }
    const apply = button("work-primary", "", () => {
      if (!apply.isConnected || !included.size) return;
      void applyTeam({ ids: [...included], search, discuss: mode === "debate", adaptive: mode === "auto" }, stamp);
    });
    function refreshApply() {
      if (included.size < 2 && mode === "debate") mode = "all";
      for (const pick of modes.children) {
        pick.hidden = pick.dataset.mode === "debate" && included.size < 2;
        pick.setAttribute("aria-pressed", String(mode === pick.dataset.mode));
      }
      hint.textContent = t(`team.${mode}Hint`);
      apply.disabled = !included.size;
      apply.textContent = mode === "auto" ? t("team.applyAuto") : t("team.apply", { n: included.size + 1 });
    }
    const choices = members.map((member) => {
      const row = button("work-choice work-team-member", teamName(member), () => {
        if (included.has(member.id)) included.delete(member.id);
        else included.add(member.id);
        row.setAttribute("aria-pressed", String(included.has(member.id)));
        refreshApply();
      });
      row.prepend(context.agentMark(member.id, member.name));
      row.dataset.member = member.id;
      row.setAttribute("aria-pressed", String(included.has(member.id)));
      return row;
    });
    const web = button("work-choice", t("team.search"), () => {
      search = !search;
      web.setAttribute("aria-checked", String(search));
    });
    web.dataset.teamSearch = "true";
    web.setAttribute("role", "switch");
    web.setAttribute("aria-checked", String(search));
    refreshApply();
    sheet(t("team.title"), title, ...choices, modes, hint,
      canSearch ? web : node("p", "work-sub", t("team.noSearch")),
      node("p", "work-sub", t("team.notice")), apply);
  }

  // Keep each speaker's node across deltas. Only the spoken text streams.
  // The plan is private until the whole assignment list has been checked.
  function teamCard(team, inHome = false) {
    const status = node("span", "work-sub");
    status.setAttribute("role", "status");
    const header = node("summary", "work-team-heading",
      node("strong", "", t("team.chat", { n: team.jobs.length + 1 })), status, icon("down"));
    const thread = node("div", "work-team-thread");
    const panel = node("details", "work-team", header, thread);
    panel.open = true;
    let inspected = inHome;
    panel.addEventListener("click", () => { inspected = true; }, { once: true });
    let sources = null;
    const members = new Map();
    const speaker = (key, id, name, replyTo) => {
      if (!members.has(key)) {
        const state = node("span", "work-sub");
        const author = node("div", "work-team-author", node("strong", "", name));
        if (replyTo) author.append(node("span", "work-team-target", "→ " + replyTo));
        author.append(state);
        const content = node("div", "work-team-content", author);
        const provider = binding.providers.find(p => p.id === id);
        if (inHome && provider && provider.name !== name) {
          author.firstChild.after(node("span", "work-house-service", provider.name));
        }
        const face = hasHome() ? home.portrait(provider ?? {id, name}) : context.agentMark(id, name);
        const row = node("div", "work-team-job", face, content);
        const words = node("div", "work-prose");
        if (key === "lead" || replyTo) {
          content.append(words);
        } else {
          const preview = node("div", "work-team-preview", words);
          const more = button("work-team-more", t("team.more"), () => {
            const open = content.classList.toggle("work-team-expanded");
            more.textContent = t(open ? "team.less" : "team.more");
            more.setAttribute("aria-expanded", String(open));
          });
          more.setAttribute("aria-expanded", "false");
          more.hidden = true;
          content.append(preview, more);
          // Watch the natural answer and its viewport. A line break alone
          // doesn't imply overflow, and a stream can shrink as it settles.
          const fit = new ResizeObserver(() => {
            if (!preview.clientHeight || content.classList.contains("work-team-expanded")) return;
            const clipped = preview.scrollHeight > preview.clientHeight;
            if (more.hidden !== clipped) return;
            content.classList.toggle("work-team-short", clipped);
            more.hidden = !clipped;
          });
          fit.observe(words);
          fit.observe(preview);
        }
        members.set(key, { row, words, state });
      }
      return members.get(key);
    };
    const lead = speaker("lead", team.leadId, team.lead);
    for (const job of team.jobs) {
      const target = node("span", "work-team-target", "@" + job.name);
      const request = node("p", "work-team-task", target, " ", job.task);
      if (job.task.length > 88) {
        const short = node("summary", "", target.cloneNode(true), " ", [...job.task].slice(0, 70).join("") + "…");
        lead.words.append(node("details", "work-team-long", short, request));
      } else lead.words.append(request);
    }
    let lastSources = "";
    function update(data) {
      panel.dataset.phase = data.phase;
      // Leave a reader's inspection, focus and selection alone when the answer arrives.
      if (data.phase === "done" && !inspected && sticky.pinned() &&
          !panel.contains(document.activeElement) && !panel.contains(document.getSelection()?.anchorNode)) {
        panel.open = false;
      }
      const lines = [lead.row];
      function message(job, i, review) {
        const state = review ? job.reviewState : job.state;
        const person = speaker((review ? "reply-" : "job-") + i, job.id, job.name, review && job.replyTo);
        const pending = state === "working" || state === "reviewing";
        const text = (review ? job.review : job.report) || (pending && job.draft) || "";
        person.row.dataset.state = state;
        person.row.classList.toggle("work-team-reply", review);
        person.state.textContent = state === "done" ? "" : t("team." + state);
        if (person.text !== text || person.pending !== pending) {
          person.text = text;
          person.pending = pending;
          smooth(person.words, text, pending, inHome ? null : sticky);
        }
        lines.push(person.row);
      }
      data.jobs.forEach((job, i) => message(job, i, false));
      data.jobs.forEach((job, i) => { if (job.reviewState) message(job, i, true); });
      place(thread, lines);
      const urls = data.jobs.flatMap(job => job.sources ?? []);
      const signature = JSON.stringify(urls);
      if (lastSources !== signature) {
        lastSources = signature;
        const expanded = sources?.open;
        sources?.remove();
        sources = webSources(urls);
        if (sources) {
          sources.open = !!expanded;
          panel.append(sources);
        }
      }
      const noLinks = !sources && data.jobs.some(job => Array.isArray(job.sources) && job.state === "done");
      const evidence = sources?.firstElementChild.textContent || (noLinks ? t("team.noLinks") : "");
      status.textContent = data.phase === "done" && evidence ? evidence : t("team." + data.phase);
      if (noLinks) {
        if (!panel.querySelector(".work-team-empty")) panel.append(node("p", "work-team-empty work-sub", t("team.noLinks")));
      } else panel.querySelector(".work-team-empty")?.remove();
    }
    return { node: panel, update };
  }

  // The day once, then only the time: over the first turn, over a new day's
  // and over one that comes an hour or more after the turn before it.
  function moment(at, before) {
    const day = new Date(at).toDateString() !== new Date(before || 0).toDateString();
    if (!at || !day && at - before < 3_600_000) return null;
    const date = day && new Date(at).toLocaleDateString(lang, { month: "long", day: "numeric", weekday: "short",
      year: new Date(at).getFullYear() === new Date().getFullYear() ? undefined : "numeric" });
    return node("time", "work-moment", date ? `${date} ${clock(at)}` : clock(at));
  }

  // Under a question no answer came to, or a reply that broke off. Only the
  // person sends it again.
  function unansweredRow() {
    return node("aside", "work-learned", ...(hasHome() ? [robot(binding.agent)] : []), node("span", "work-body", t(unanswered)),
      button("work-link", t("assistant.again"), once(askAgain)));
  }

  // A long answer is read from its question on; under a long question, or
  // while a team's work stands open between them, from its own first line.
  function opening() {
    const report = teamReport?.node;
    if (report?.open) return report.nextElementSibling;
    const asked = drawn.get(turns.findLast((turn) => turn.role === "user"));
    return asked && asked.offsetHeight * 3 > log.clientHeight ? asked.nextElementSibling : asked;
  }

  function draw() {
    if (!log || !chosen()) return;
    if (binding.automation === false) paintAccess();
    const pinned = sticky.pinned();
    place(requests, card ? [card.node] : []);
    if (!turns.length && !live && !waiting && !asking) {
      if (!seen) return log.replaceChildren();
      const hero = node("div", "work-greeting", robot(binding.agent), node("h3", "", t("assistant.hello")),
        node("p", "work-sub", t(device ? "assistant.voiceHint" : "assistant.separate")));
      const shortcuts = node("div", "work-choices");
      // A starter is editable. Only Send requests a tool, and the system
      // picker or its confirmation card still owns the final action.
      const starters = toolRows().filter((row) => row.on && row.available && row.draft);
      if (device && starters.length) {
        shortcuts.classList.add("work-starters");
        for (const row of starters) {
          shortcuts.append(button("work-choice", t(row.label), () => {
            if (!ready() || pending || waiting || text.trim()) return;
            if (liveVoice || listening) stopAudio();
            preview(t(row.draft));
          }, row.icon));
        }
      } else if (device) {
        shortcuts.append(button("work-choice", t(binding.direct ? "assistant.dial" : "call.choose"),
          () => sheet(t("call.choose"), ...numbers()), "call"), choice("today"));
      }
      if (!standalone && !starters.length) shortcuts.append(button("work-choice", t("assistant.work"), seeWork, "work"));
      log.replaceChildren(hero, shortcuts, ...learningReceipts());
      sticky.down.hidden = true;
      return;
    }
    let arrived = 0;
    const parts = turns.map((item, index) => {
      if (drawn.has(item)) return drawn.get(item);
      arrived++;
      const mine = item.role === "user";
      const after = [];
      let message;
      if (mine) {
        const names = binding.direct && !item.byName && Array.isArray(item.mentions) && !/^[@＠]/.test(item.text)
          ? item.mentions.map(id => "@" + recipientName(id)) : [];
        message = context.userMessage([...names, item.text].join(" "));
      } else {
        const head = replyHeading(item.via || turns[index - 1]?.mentions?.[0]);
        if (device && binding?.direct && binding.copyReply) {
          const copy = button("work-icon work-copy-reply", t("work.copy"), async event => {
            if (!event.isTrusted || copy.disabled || turns[index] !== item) return;
            copy.disabled = true;
            const { status } = await request(endpoint, { action: "copyReply", key: binding.key, index });
            if (!copy.isConnected) return;
            copy.disabled = false;
            if (status !== 200) return fail("apps.error");
            copy.replaceChildren(icon("ok"));
            copy.setAttribute("aria-label", t("work.copied"));
            setTimeout(() => {
              copy.replaceChildren(icon("copy"));
              copy.setAttribute("aria-label", t("work.copy"));
            }, 1600);
          }, "copy", true);
          after.push(copy);
        }
        if (device) after.push(button("work-link", t("assistant.play"), () => speak(item.text), "voice"));
        if (stream && !waiting && !live && index === turns.length - 1) {
          // Commit the streamed answer in place, keeping table scroll and selected text.
          message = stream;
          stream = null;
          message.classList.remove("work-stream");
          message.firstElementChild.replaceWith(head);
          message.querySelector(".work-tool-pill")?.remove();
          smooth(message.lastElementChild, item.text, false, sticky);
        } else {
          message = node("article", "work-message", head, prose(node("div", "work-prose"), item.text));
        }
        attachComparison(message, item);
        if (item.places?.length && self.phonePlaces) message.append(placesUnder(item, index));
      }
      if (!mine && Array.isArray(item.activities)) {
        const compacted = item.activities.includes(t("assistant.compacted"));
        message.append(node("details", "work-turn-log", node("summary", "", icon("clock"),
          compacted ? t("assistant.compacted") : item.used || t("assistant.activity"), icon("down")),
          activityRows(item.activities)));
      }
      if (!mine && Array.isArray(item.sources)) {
        const list = webSources(item.sources);
        if (list) message.append(list);
      }
      if (after.length) message.append(node("div", "work-line work-reply-tools", ...after));
      message.dataset.role = item.role;
      drawn.set(item, message);
      const mark = moment(item.at, turns[index - 1]?.at);
      if (mark) moments.set(message, mark);
      return message;
    });
    if (teamReport?.next) {
      teamReport.update(teamReport.next);
      teamReport.next = null;
    }
    for (let i = turns.length - 1; i >= 0; i--) {
      if (turns[i].teamNode) parts.splice(i + 1, 0, turns[i].teamNode);
    }
    if (teamReport) parts.splice(teamReport.turn + 1, 0, teamReport.node);
    if (live || (waiting && !teamReport)) {
      if (!stream) {
        stream = node("article", "work-message work-stream", replyHeading(liveVia),
          node("p", "work-tool-pill"), node("div", "work-prose"));
        stream.dataset.role = "assistant";
      }
      const pill = stream.children[1];
      const phase = activityLabel();
      const preparing = phase === t("assistant.preparing");
      stream.firstElementChild.hidden = preparing && !liveVia && !hasHome();
      pill.hidden = !phase || (!!live && !tool);
      if (preparing) {
        if (!pill.firstElementChild) pill.replaceChildren(context.waitingBubble());
        // Zero's own line in the header says it already.
        if (hasHome()) pill.firstElementChild.setAttribute("aria-hidden", "true");
      } else {
        pill.textContent = pill.hidden ? "" : phase;
      }
      // Only the view eases in: live voice reads `live` itself, as it came.
      smooth(stream.lastElementChild, live, waiting && !!live, sticky);
      parts.push(stream);
    } else stream = null;
    if (unanswered && !waiting && !asking) parts.push(unansweredRow());
    parts.push(...learningReceipts());
    const asks = memoryPrompt();
    if (asks) parts.push(asks);
    if (storage && canShowStorage()) {
      const sig = storageKey(storage);
      if (storageNode?.sig !== sig) storageNode = { sig, node: storageCard(storage, "chat") };
      parts.push(storageNode.node);
    }
    place(log, parts.flatMap(part => moments.has(part) ? [moments.get(part), part] : [part]));
    seatZero();
    sticky.settle(pinned, arrived);
    const asked = spot === null ? null : drawn.get(turns[spot]);
    if (asked) {
      spot = null;
      sticky.restore({ top: sticky.topOf(moments.get(asked) ?? asked), unread: 0 });
    }
  }

  // A phone tool's name in words, empty when this page has none for it.
  function toolName(wire) {
    const key = toolRows().find((one) => one.wire === wire)?.label || `tool.name.${wire}`;
    const name = t(key);
    return name !== key ? name : wire === "device_storage" ? t("device.storageTitle") : "";
  }

  // What a phone tool is doing, in words: its row's own, else its name.
  function progress(wire) {
    const row = toolRows().find((one) => one.wire === wire);
    if (row?.progress) return t(row.progress);
    const name = toolName(wire);
    return name ? t("tool.working", { tool: name }) : t("assistant.thinking");
  }

  // Listen for a direct address, not a provider discussed as a topic. All
  // labels are data, including user-chosen names with regex punctuation.
  function nameCall(line, labels) {
    const opening = /^\s*(?:(?:안녕|헤이|저기|hi|hey|hello)[\s,!，]+)?/iu.exec(line)[0];
    const words = line.slice(opening.length);
    if (!words) return null;
    const lower = words.slice(0, labels[0].name.length).toLowerCase();
    for (const { name, person } of labels) {
      if (!lower.startsWith(name)) continue;
      const rest = words.slice(name.length);
      const ending = /^\s*(?:아|야|님|씨)(?=$|[\s,.:;!?，：、。！？~])/u.exec(rest)?.[0] || "";
      const tail = rest.slice(ending.length);
      if (!ending && !/^(?:\s*$|\s*[,!:?，：、。！？~]|\s*\.(?:\s|$))/u.test(tail)) {
        const calling = /^\s+(?:안녕|있니|있어|어디야|나와|너(?:는|가|도|의|$|\s)|넌|네가|니가|네 생각|대답해|답해|답변해|직접|can you\b|could you\b|please\b|what do you\b|are you\b)/iu;
        const summon = /^(?:를|을)?\s*(?:불러|소환해)(?:\s*줘|\s*주세요)?[.!?~\s]*$/u;
        const ask = /^(?:한테|에게|보고)\s.*(?:물어봐|물어보자|물어봐\s*줘|답해\s*달라고\s*해)[.!?~\s]*$/u;
        if (!calling.test(tail) && !summon.test(tail) && !ask.test(tail) && !(opening.trim() && /^\s/.test(rest))) continue;
      }
      const continuation = tail.replace(/^[\s,.:;!?，：、。！？~]+/u, "").toLowerCase();
      if (!ending && labels.some(other => other.person !== person && continuation.startsWith(other.name))) continue;
      return { person, start: opening.length, end: opening.length + name.length + ending.length };
    }
    return null;
  }

  // Only the current draft may select a recipient. Explicit @ tags win.
  function addressDraft(raw) {
    if (!binding?.direct || isPairedIde() || !chosen() || literalDraft ||
        !raw.trim() || raw.trimStart().startsWith("/")) return null;
    const people = [chosen(), ...teammates()].filter(p => isDirectId(p.id));
    if (!people.length) return null;
    const labels = people.flatMap(person => {
      const names = [alias(person), person.name, person.id.slice("direct:".length), ...(binding.mentionAliases?.[person.id] || [])];
      if (person.id === binding.agent) names.push(binding.name || binding.defaultName);
      return names.filter(Boolean).map((name, rank) => ({ person, rank, name: name.toLowerCase() }));
    }).sort((a, b) => b.name.length - a.name.length || a.rank - b.rank);
    const line = raw.split("\n", 1)[0];
    const tags = [];
    const targets = [];
    let incomplete;
    for (const mark of line.matchAll(/`[^`]*(?:`|$)|(?:^|[ \t,，、])[@＠]/gu)) {
      if (mark[0].startsWith("`")) continue;
      const start = mark.index + mark[0].length - 1;
      if (start < (tags.at(-1)?.end || 0)) continue;
      const after = line.slice(start + 1);
      const name = after.slice(0, labels[0].name.length).toLowerCase();
      const found = labels.find(row => name.startsWith(row.name) &&
        /^(?:[아야님])?(?:$|[\s,:;!?，：、。！？]|\.(?:$|\s))/.test(after.slice(row.name.length)));
      if (!found) {
        const prefix = after.split(/[\s,:;!?，：、。！？]/, 1)[0];
        if (/[/@]/.test(prefix) || /\.\w/.test(prefix)) continue;
        const query = prefix.toLowerCase();
        const matches = people.filter(p => labels.some(row => row.person === p && row.name.includes(query)));
        incomplete = { start, end: start + 1 + prefix.length, matches };
        break;
      }
      const suffix = /^[아야님]/.test(after.slice(found.name.length)) ? 1 : 0;
      const end = start + 1 + found.name.length + suffix;
      tags.push({ start, end, person: found.person });
      if (!targets.includes(found.person)) targets.push(found.person);
    }
    if (!incomplete && !tags.length) {
      const call = nameCall(line, labels);
      if (!call) return null;
      return { targets: [call.person], tags: [call], natural: true, words: raw.trim() };
    }
    const words = withoutTags(raw, tags).trim();
    return { targets, tags, incomplete, words: words || (!photo && targets.length === 1 ? raw.trim() : "") };
  }

  function withoutTags(raw, tags) {
    let words = "", from = 0;
    for (const { start, end } of tags) {
      words += raw.slice(from, start);
      from = end + raw.slice(end).match(/^[,.:，：、。]?[ \t]*/)[0].length;
    }
    return words + raw.slice(from);
  }

  function paintAddresses(plan) {
    if (!skillBar) return;
    if (!plan || waiting || asking || liveVoice) {
      if (skillBar.dataset.mentions) {
        delete skillBar.dataset.mentions;
        skillBar.setAttribute("role", "listbox");
        skillBar.setAttribute("aria-label", t("assistant.skillsHint"));
      }
      paintSkills();
      return;
    }
    const { targets, tags, incomplete } = plan;
    const candidates = incomplete ? incomplete.matches.filter(p => !targets.includes(p)) : [];
    const sig = JSON.stringify([plan.natural, tags.map(t => [t.start, t.end, t.person.id]),
      incomplete?.start, incomplete?.end, targets.map(teamName), candidates.map(p => [p.id, teamName(p)])]);
    if (skillBar.dataset.sig === sig && !skillBar.hidden) return;
    skillBar.dataset.sig = sig;
    skillBar.dataset.mentions = incomplete ? "pick" : "chosen";
    skillBar.hidden = false;
    skillBar.setAttribute("role", "group");
    skillBar.setAttribute("aria-label", t("mention.title"));
    const current = () => skillBar?.dataset.sig === sig && !pending && !waiting && !asking;
    function edit(value, caret) {
      if (!current()) return;
      if (listening) stopAudio();
      text = editor.value = value;
      failure = "";
      editor.focus({ preventScroll: true });
      editor.setSelectionRange(caret, caret);
      paintInput();
    }
    const chip = (p, active) => {
      const label = teamName(p);
      const name = node("span", "work-mention-name", node("strong", "", alias(p) || p.name));
      if (alias(p)) name.append(node("small", "", p.name));
      const chip = button("work-skill-chip work-mention", name, () => {
        if (active) {
          if (plan.natural) {
            literalDraft = text.slice(0, tags[0].end);
            edit(text, text.length);
            return;
          }
          const value = withoutTags(text, tags.filter(tag => tag.person === p));
          edit(value, value.length);
        } else {
          const token = "@" + (alias(p) || p.name) + " ";
          const tail = text.slice(incomplete.end).replace(/^ +/, "");
          edit(text.slice(0, incomplete.start) + token + tail, incomplete.start + token.length);
        }
      });
      chip.dataset[active ? "recipient" : "mention"] = p.id;
      chip.prepend(hasHome() ? home.portrait(p) : context.agentMark(p.id, p.name));
      if (active) chip.append(icon("close"));
      chip.setAttribute("aria-label", active ? t("mention.remove", { name: label }) : "@" + label);
      chip.addEventListener("mousedown", event => event.preventDefault());
      return chip;
    };
    const showTitle = !candidates.length && targets.length < 3;
    skillBar.replaceChildren(
      ...(showTitle ? [node("span", "work-sub", t(incomplete ? "mention.missing" : "mention.once"))] : []),
      ...candidates.map(p => chip(p, false)), ...targets.map(p => chip(p, true)));
    skillBar.scrollLeft = 0;
    if (incomplete && !candidates.length) {
      skillBar.append(button("work-skill-chip", t("mention.literal"), () => {
        if (!current()) return;
        literalDraft = true;
        paintInput();
        editor.focus();
      }));
    }
  }

  function hideSkills() {
    if (!skillBar || skillBar.hidden) return;
    skillBar.hidden = true;
    skillBar.dataset.sig = "";
    skillBar.replaceChildren();
  }

  function paintSkills() {
    if (!skillBar) return;
    if (pickedSkill && text.startsWith(pickedSkill)) return hideSkills();
    if (!text.startsWith("/")) {
      pickedSkill = "";
      skillDismissed = false;
    }
    if (skillDismissed || binding?.direct !== true || !Array.isArray(binding.skills) || !binding.skills.length || !text.startsWith("/")) {
      hideSkills();
      return;
    }
    const q = text.slice(1).trim().toLowerCase();
    const matches = binding.skills.filter((skill) => {
      const slug = String(skill?.slug ?? "").toLowerCase();
      const name = String(skill?.name ?? "").toLowerCase();
      const trigger = String(skill?.trigger ?? "").toLowerCase();
      return slug && (!q || slug.includes(q) || name.includes(q) || trigger.includes(q));
    }).slice(0, 6);
    if (!matches.length) return hideSkills();
    const sig = matches.map((skill) => `${skill.slug}\0${skill.name ?? ""}`).join("\n");
    if (skillBar.dataset.sig !== sig) {
      skillBar.dataset.sig = sig;
      skillBar.replaceChildren(...matches.map((skill) => {
        const label = skill.name ? `/${skill.slug} · ${skill.name}` : `/${skill.slug}`;
        const chip = button("work-skill-chip", label, () => {
          if (liveVoice) stopAudio();
          pickedSkill = `/${skill.slug} `;
          skillDismissed = true;
          text = editor.value = pickedSkill;
          failure = "";
          hideSkills();
          paintInput();
          editor.focus();
        });
        chip.dataset.skillChip = skill.slug;
        return chip;
      }));
    }
    skillBar.hidden = false;
  }

  // Record only labels witnessed in the current reply. No questions,
  // arguments, hidden model text or separate timer are needed.
  function recordActivity(label) {
    if (!label || activitySteps.at(-1) === label) return;
    activitySteps.push(label);
    if (activityList?.isConnected) activityList.append(node("li", "", label));
  }

  const activityRows = steps => node("ol", "work-activity-steps", ...steps.map(label => node("li", "", label)));

  function showActivity() {
    activityList = activityRows(activitySteps);
    sheet(t("assistant.activity"), activityList);
  }

  // The model control is unavailable during a turn. Use its space for
  // progress, independent of the transcript's scroll and team disclosure.
  function activityLabel() {
    if (!waiting || asking || binding?.inCall || !ready() || failure === "assistant.unknown") return "";
    if (pending) return t("assistant.stopping");
    if (compacting) return t("assistant.compacting");
    if (tool) return progress(tool);
    if (live) return t("assistant.writing");
    return teamReport?.stage || t("assistant.preparing");
  }

  function paintInput() {
    if (!editor) return;
    const address = addressDraft(text);
    paintAddresses(address);
    paintPlaceholder();
    // Any provider that names its models and efforts offers the same pill.
    const activity = activityLabel();
    if (turnStatus.dataset.phase !== activity) {
      turnStatus.dataset.phase = activity;
      recordActivity(activity);
      turnStatus.firstChild.setAttribute("aria-label", `${activity} · ${t("assistant.activity")}`);
      turnStatus.firstChild.textContent = activity === t("assistant.preparing") && !hasHome() ? t("assistant.activity") : activity;
      turnStatus.hidden = !activity;
    }
    optionsPill.hidden = !!activity || !hasHome() && !offersOptions();
    if (!optionsPill.hidden) {
      const model = offersOptions() && optionsLabel(hasHome());
      // "Claude · claude-…" names one thing twice, and a phone cuts off the end.
      const twice = model && model.toLowerCase().startsWith(chosen().name.toLowerCase());
      const who = hasHome() && (twice ? alias(chosen()) : teamName(chosen()));
      const label = [who, model].filter(Boolean).join(" · ");
      if (optionsPill.firstChild?.textContent !== label) {
        optionsPill.replaceChildren(node("span", "work-options-label", label), icon("down"));
      }
      optionsPill.setAttribute("aria-label", `${t(hasHome() ? "assistant.pick" : "assistant.options")}: ${label}`);
      optionsPill.disabled = choosing || pending || waiting;
    }
    const starters = log.querySelector(".work-starters");
    if (starters) starters.hidden = !!text.trim() || !!photo || listening || liveVoice;
    if (teamButton) {
      const saved = roster();
      const choice = activeTeam();
      teamButton.disabled = pending || asking || waiting || listening || liveVoice || (!!photo && !choice);
      const n = saved ? saved.ids.length + 1 : 0;
      const label = saved ? t(choice ? "team.disable" : "team.enable", { n }) : t("team.title");
      teamButton.setAttribute("aria-pressed", String(!!choice));
      teamButton.setAttribute("aria-label", label);
      teamButton.title = label;
      teamButton.lastElementChild.textContent = choice?.adaptive ? t("team.auto") : n ? String(n) : "";
    }
    if (choiceChip) {
      const show = !!nextChoice && !photo && !pickedSkill && !asking && !liveVoice;
      if (choiceChip.hidden === show) choiceChip.hidden = !show;
      if (show && choiceChip.firstChild.textContent !== nextChoice) {
        choiceChip.firstChild.textContent = nextChoice;
        choiceChip.setAttribute("aria-label", t("compare.remove", { choice: nextChoice }));
      }
    }
    const question = address?.words ?? text.trim();
    const problem = photo && address?.targets.length > 1 ? t("mention.onePhoto") : draftIssue(withChoice(question));
    if (photo && binding.direct) {
      const label = attachment?.querySelector("small");
      const recipient = t("assistant.photoTo", { name: address?.targets[0]?.name || chosen().name });
      if (label && label.textContent !== recipient) label.textContent = recipient;
    }
    const busy = pending || asking || binding?.inCall || checking === "call";
    if (card) card.node.inert = pending || !ready() || card.key !== binding?.key;
    const delegated = binding?.direct && !asking && !pcUnavailable() && isPairedIdeId(binding.pendingProvider)
      && binding.providers?.find((agent) => agent.id === binding.pendingProvider);
    let resume = requests.querySelector(".work-request-open");
    if (resume && resume.dataset.providerId !== delegated?.id) {
      resume.remove();
      resume = null;
    }
    if (delegated && !resume) {
      resume = button("work-request-open", t("answer.pending") + " · " + providerDisplayName(delegated),
        () => { if (binding?.pendingProvider === delegated.id) confirmSwitch(delegated); });
      resume.dataset.providerId = delegated.id;
      resume.append(icon("next"));
      requests.append(resume);
    }
    if (resume) resume.disabled = busy || waiting;
    // While the assistant writes, on the phone or on a PC, the send button stops it.
    const stoppable = !!binding && (waiting || (asking && !card)) && !liveVoice;
    // Live voice listens with the field open: typing there ends it.
    editor.readOnly = busy || listening && !liveVoice;
    if (expandDraft && measuredDraft !== text) {
      // Do not force layout for every streamed token or phone poll.
      measuredDraft = text;
      if (!text) {
        editor.classList.remove("work-draft-expanded");
        expandDraft.removeAttribute("aria-pressed");
        expandDraft.setAttribute("aria-label", t("assistant.editDraft"));
        expandDraft.replaceChildren(icon("expand"));
      }
      expandDraft.hidden = !text || (!editor.classList.contains("work-draft-expanded") &&
        editor.scrollHeight <= editor.clientHeight + 1);
    }
    const sendable = !address?.incomplete && (!!question || (!!photo && binding.direct));
    send.disabled = stoppable ? pending : editor.readOnly || waiting || !ready() || !!problem || !sendable;
    if (send.dataset.stop !== String(stoppable)) {
      send.dataset.stop = String(stoppable);
      send.replaceChildren(icon(stoppable ? "stop" : "up"));
      send.title = t(stoppable ? "assistant.stopReply" : "assistant.send");
      send.setAttribute("aria-label", send.title);
    }
    const now = mood();
    if (root.dataset.mood !== now) root.dataset.mood = now;
    if (device) {
      const active = listening || spoken === "speaking" || liveVoice;
      const state = listening ? "listening" : spoken === "speaking" ? "speaking" : "";
      if (root.dataset.audio !== state) root.dataset.audio = state;
      mic.disabled = !active && (!ready() || busy || waiting);
      const micLabel = t(active ? "assistant.stop" : "assistant.voice");
      if (mic.title !== micLabel) {
        mic.title = micLabel;
        mic.setAttribute("aria-label", micLabel);
        mic.replaceChildren(icon(active ? "stop" : "mic"));
      }
      talk.hidden = stoppable || !liveVoice && (!!text.trim() || !!photo);
      send.hidden = !talk.hidden;
      if (talk.getAttribute("aria-pressed") !== String(liveVoice)) {
        talk.setAttribute("aria-pressed", String(liveVoice));
        talk.title = t(liveVoice ? "assistant.stop" : "assistant.liveVoice");
        talk.setAttribute("aria-label", talk.title);
        talk.replaceChildren(icon(liveVoice ? "stop" : "voice"));
        mic.hidden = liveVoice;
      }
      talk.disabled = !liveVoice && (!ready() || busy || waiting || active);
      if (barge) barge.hidden = !(liveVoice && spoken === "speaking");
      if (voiceGear) voiceGear.hidden = !liveVoice;
      if (liveBar) liveBar.hidden = !liveVoice;
    }
    if (problem) {
      note.textContent = problem;
      note.hidden = false;
    } else say(failure || (!binding.direct && pcUnavailable() ? "list.offline"
      : liveVoice ? "assistant.liveReady" : listening ? "assistant.listening" : pending && !waiting ? "instruct.sending"
      : checking === "call" ? "call.starting" : learnedStyle === "" && !text.trim() && !waiting ? "memory.learned" : ""));
    const switchBtn = ideHint?.querySelector("[data-switch-phone]");
    if (switchBtn) switchBtn.disabled = pending || !!binding?.inCall;
  }

  function submit() {
    if (!send || send.disabled) return;
    haptic?.("light");
    if (send.dataset.stop === "true") void stopReply();
    else void post(text);
  }

  // The assistant stops its reply: what it wrote so far stays, and a piece
  // already on its way to the page is dropped.
  async function stopReply() {
    if (pending || !binding || (!waiting && !(asking && !card))) return;
    const start = ++generation;
    clearTimeout(timer);
    timer = null;
    reading = false;
    pending = true;
    clearStorage(true);
    paintInput();
    const { status, value } = await request(endpoint, { action: "cancel", key: binding.key });
    if (start !== generation) return;
    pending = false;
    if (status === 200) {
      binding.key = value?.key ?? binding.key;
      waiting = asking = compacting = false;
      recordActivity(t("team.stopped"));
      failure = live = tool = "";
    } else failure = "assistant.unknown";
    draw();
    paintInput();
    void read();
  }

  async function post(words, options = {}) {
    const address = addressDraft(words);
    if (options.voiceTurn && address &&
        (address.incomplete || address.targets.length !== 1 ||
          ![binding.agent, ...(activeTeam()?.ids || [])].includes(address.targets[0].id))) {
      stopAudio();
      text = editor.value = words;
      failure = "assistant.review";
      paintInput();
      return;
    }
    if (address?.incomplete || (photo && address?.targets.length > 1)) return;
    words = (address?.words ?? words.trim()) || (photo && binding.direct ? t("assistant.describePhoto") : "");
    if (!options.voiceTurn && !options.screenUrl) words = withChoice(words);
    if (pending || waiting || asking || !ready() || !words || draftIssue(words)) return;
    // Attachments stay with the selected lead. Keep the user's team preset.
    const choice = photo || address || options.screenUrl ? null : activeTeam();
    const start = generation;
    pending = true;
    clearTimeout(timer);
    learnedStyle = noted = null;
    memoryAsk = memoryNode?.dataset.memory === "prompt" ? "passed" : memoryAsk === "later" ? "" : memoryAsk;
    memoryNode = null;
    failure = "";
    clearStorage(true);
    paintInput();
    const { status, value } = await request(endpoint, {
      action: "send",
      key: binding.key,
      text: words,
      ...(photo ? { photo: photo.data } : {}),
      ...(imported && binding.direct ? { imported } : {}),
      ...(options.voiceTurn === true && binding?.direct ? { voiceTurn: true } : {}),
      ...(address?.natural ? { byName: true } : {}),
      ...(options.screenUrl ? { screenUrl: options.screenUrl } : {}),
      ...(address ? { mentions: address.targets.map(p => p.id) } : choice ? teamPayload(choice) : {}),
    });
    if (start !== generation) return;
    pending = false;
    if (status === 200 && value.scope === binding.scope) {
      binding.key = value.key;
      if (teamReport && turns[teamReport.turn]) {
        teamReport.node.open = false;
        turns[teamReport.turn].teamNode = teamReport.node;
        lastReport = teamReport.data;
      }
      onItsWay();
      if (spoken === "reply") reply = { from: turns.length, said: 0, spoke: false, fenced: false, code: false };
      liveVia = address?.targets[0]?.id;
      literalDraft = imported = false;
      text = editor.value = "";
      nextChoice = "";
      removePhoto();
      draw();
      // Wherever they were reading, what they sent is what they see.
      sticky?.end();
      void read();
    } else {
      failure = options.screenUrl ? "screen.failed" : address ? "mention.changed" : choice ? "team.failed" : value?.error === "photo-unsupported" ? "assistant.photoUnsupported"
        : value?.error === "photo-invalid" ? "assistant.noPhoto"
        : value?.error === "assistant-unavailable" ? (binding?.direct ? "assistant.phoneUnavailable" : "assistant.unavailable")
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

  function onItsWay() {
    teamReport = null;
    compacting = false;
    activitySteps = [];
    usedTools = new Set();
    activityList = null;
    waiting = true;
  }

  // The last question once more, in the bubble it has. The phone knows what
  // was asked and of whom; what is being typed stays.
  async function askAgain() {
    if (pending || waiting || asking || !ready()) return;
    const start = generation;
    pending = true;
    clearTimeout(timer);
    learnedStyle = noted = null;
    failure = "";
    paintInput();
    const { status, value } = await request(endpoint, { action: "again", key: binding.key });
    if (start !== generation) return;
    pending = false;
    if (status === 200 && value.scope === binding.scope) {
      binding.key = value.key;
      // What had come of the reply makes room for the new one.
      const kept = turns.findLastIndex((item) => item.role === "user") + 1;
      cursor -= turns.length - kept;
      turns.length = kept;
      onItsWay();
      draw();
      sticky?.end();
      void read();
    } else {
      failure = value?.error === "assistant-unavailable" ? "assistant.phoneUnavailable" : "assistant.againGone";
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
    const first = !seen;
    seen = true;
    if (status === 403 || value?.error === "assistant-changed") {
      clear();
      binding = null;
      render();
      void refresh();
      return;
    }
    if (status === 200 && value?.page) {
      if (!optionsDialog?.isConnected) adopt(value);
      const page = value.page;
      const wasLearned = learnedStyle, wasNoted = noted?.id, wasUnanswered = unanswered;
      unanswered = page.unanswered === true && (page.cut === true ? "assistant.cut" : "assistant.unanswered");
      noted = binding.direct && page.noted || null;
      learnedStyle = binding.direct && page.styleUpdated === true && page.status === "idle"
        ? (Array.isArray(page.styleChanges) ? page.styleChanges.join(" · ") : "") : null;
      const team = binding.direct && Array.isArray(page.team?.jobs) && page.team.jobs.some(job => job.task) ? page.team : null;
      const signature = team ? JSON.stringify(team) : null;
      const teamChanged = signature !== (teamReport?.signature ?? null);
      if (!team) teamReport = null;
      else if (teamChanged) {
        if (!teamReport || teamReport.turn !== team.turn) teamReport = { ...teamCard(team), turn: team.turn };
        const searching = team.phase === "research" && team.jobs.some(job => job.state === "searching");
        teamReport.stage = ["planning", "research", "discussion", "combining"].includes(team.phase)
          ? t(searching ? "team.searching" : "team." + team.phase) : "";
        teamReport.signature = signature;
        teamReport.data = team;
        teamReport.next = team;
      }
      const isAsking = page.status === "asking";
      const ask = isAsking && page.pendingAction?.actionId ? page.pendingAction : null;
      const nextStorage = canShowStorage() && (value.key == null || value.key === key)
        ? parseStorage(page.storage) : null;
      const changed = first || teamChanged || learnedStyle !== wasLearned || noted?.id !== wasNoted ||
        unanswered !== wasUnanswered || page.next !== cursor || live !== (page.live || "") || waiting !== (page.status === "working")
        || asking !== isAsking || (card && card.key !== binding.key)
        || tool !== (page.tool || "") || (card?.action.actionId ?? "") !== (ask?.actionId ?? "")
        || storageKey(storage) !== storageKey(nextStorage);
      if (page.summarized && !activitySteps.includes(t("assistant.compacted"))) {
        recordActivity(t("assistant.compacted"));
      }
      compacting = page.compacting === true;
      if (isAsking) {
        home?.close();
        recordActivity(t("answer.pending"));
        if (activityList?.isConnected) dismiss();
      }
      if (waiting && page.status === "idle") recordActivity(t("team.done"));
      if (waiting && ["failed", "ended"].includes(page.status)) recordActivity(t("team.failed"));
      tool = page.tool || "";
      if (tool) usedTools.add(toolName(tool));
      asking = isAsking;
      if (!ask) card = null;
      else if (card?.action.actionId !== ask.actionId || card.key !== binding.key) {
        const question = ask.kind === "question";
        const draft = question && ask.request?.questions?.length ? context.answerDraft(ask.request) : null;
        card = question && !draft ? null : { action: ask, key: binding.key, draft, node: askCard(ask, draft) };
        requests.scrollTop = 0;
      }
      // A call waiting for a press ends live voice without stopping the phone:
      // a stop there would forget the number the person picked.
      if (ask) liveVoice = false;
      if (page.next < cursor) {
        turns = [];
        if (reply) stopAudio();
      }
      cursor = page.next;
      // Keep a short record on the answer, also when a fast summary
      // finished between polls. A resumed conversation starts a fresh list.
      const final = page.events.at(-1);
      if (page.status === "idle" && final?.role === "assistant" && activitySteps.length &&
          (page.summarized || !team && activitySteps.some(label => ![t("assistant.preparing"), t("assistant.writing"), t("team.done")].includes(label)))) {
        final.activities = activitySteps.slice();
        final.used = [...usedTools].filter(Boolean).join(" · ");
      }
      turns.push(...page.events);
      if (binding.direct && final?.role === "user") liveVia = final.via || final.mentions?.[0];
      live = page.live || "";
      waiting = page.status === "working";
      storage = nextStorage;
      if (!storage) storageNode = null;
      if (asking && !card) failure = "assistant.blocked";
      else if (["failed", "ended"].includes(page.status)) {
        const reason = String(page.failure || "").split(":", 1)[0];
        const known = ["auth", "rate", "network", "disabled", "stream", "http"];
        const stage = page.team?.failure;
        failure = reason === "noLocation" ? "team.noLocation"
          : reason === "team" ? (["plan", "reports", "summary"].includes(stage) ? `team.failed.${stage}` : "team.failed")
          : binding.direct
          ? (known.includes(reason) ? `assistant.${reason}` : "assistant.phoneUnavailable")
          : "assistant.unavailable";
      }
      else if (page.skipped) failure = "work.skipped";
      else if (["assistant.unknown", "assistant.blocked", "assistant.auth"].includes(failure)) failure = "";
      if (changed) draw();
      if (!asking && (teamChanged || page.events.length || changed && !waiting)) home?.refresh();
      paintInput();
      if (reply) follow(page.status);
    } else if (first || status !== 200) {
      if (status !== 200) failure = "assistant.unknown";
      if (first) draw();
      paintInput();
    }
    const again = binding?.direct ? pace.directPollMs : reply ? Math.min(pace.pcPollMs, pace.voicePollMs) : pace.pcPollMs;
    // A paired PC can resolve a request independently while this page is open.
    if (visible && (waiting || (asking && !binding?.direct))) {
      timer = setTimeout(() => { timer = null; void read(); }, asking ? pace.retryMs : again);
    }
  }

  // Something the phone's own assistant asks to do — a call, an app, a PC
  // task: it waits here, with its exact target, until the person runs it or
  // cancels it, once.
  // Its heading, icon and words come with it from the phone's table.
  function askCard(action, draft) {
    if (draft) {
      const box = node("article", "work-message work-ask",
        node("div", "work-sub", t("answer.pending")),
        context.questionForm(action.request, draft, () => decide(action, true)));
      box.dataset.role = "ask";
      return box;
    }
    const target = action.targetKey ? t(action.target) : action.target;
    if (action.kind === "clarify" && Array.isArray(action.options) && action.options.length > 0) {
      const box = node("article", "work-message work-ask",
        node("div", "work-sub", t(action.ask || "tool.clarifyTitle")),
        ...(target ? [node("p", "", node("strong", "", target))] : []));
      box.dataset.role = "ask";
      box.dataset.tool = action.tool || "clarify";
      if (action.reason) box.append(node("p", "work-sub", action.reason));
      const optionsBox = node("div", "work-clarify-options");
      for (const opt of action.options) {
        const label = String(opt ?? "");
        const btn = button("work-choice work-clarify-option", label, once(() => decide(action, true, undefined, label)));
        btn.dataset.clarifyOption = label;
        optionsBox.append(btn);
      }
      box.append(optionsBox, node("div", "work-line work-ask-actions",
        button("work-choice", t("tool.cancel"), () => decide(action, false), "close")));
      return box;
    }
    const what = [t(action.label || `tool.name.${action.tool}`), action.name, target].filter(Boolean).join(" · ");
    const box = node("article", "work-message work-ask", node("div", "work-sub", t(action.ask || "tool.confirmTitle")),
      node("p", "", node("strong", "", what)));
    box.dataset.role = "ask";
    box.dataset.tool = action.tool;
    if (action.reason) box.append(node("p", "work-sub", action.reason));
    const actions = node("div", "work-line work-ask-actions");
    const screenHost = binding.direct && action.screenHost;
    if (screenHost) {
      const operate = button("work-primary", t("screen.runHere", { host: screenHost }),
        once(() => decide(action, true, "screen")), "assistant");
      operate.dataset.operateHere = "true";
      actions.append(operate);
    }
    const allowAlwaysBtn = action.allowAlways === true
      ? button("work-choice", t("tool.allowAlways"), once(() => decide(action, true, "always")), action.icon || "ok")
      : null;
    if (allowAlwaysBtn) allowAlwaysBtn.dataset.allowAlways = "true";
    const run = screenHost ? button("work-choice", t("screen.openOnly"), once(() => decide(action, true)), "next")
      : button("work-primary", t(action.runLabel || (binding.direct ? "tool.run" : "answer.once")), once(() => decide(action, true)), action.icon || "ok");
    actions.append(run,
      ...(allowAlwaysBtn ? [allowAlwaysBtn] : []),
      button("work-choice", t(binding.direct ? "tool.cancel" : "answer.deny"), () => decide(action, false), "close"));
    box.append(actions);
    return box;
  }

  async function decide(action, run, mode, choice) {
    if (pending || !visible || !ready() || card?.action !== action || !card.node.isConnected || card.key !== binding.key) return;
    if (run) haptic?.("light");
    // A read begun before this choice can return after it. Retire that
    // snapshot so it cannot redraw a card the PC has just consumed.
    clearTimeout(timer);
    timer = null;
    if (reading) {
      generation++;
      reading = false;
    }
    const start = generation;
    pending = true;
    const previous = card;
    paintInput();
    const payload = { key: card.key, actionId: action.actionId, ...(card.draft
      ? { action: "answerQuestion", selections: card.draft.selections }
      : { action: run ? "confirmTool" : "cancelTool" }) };
    if (run && mode) payload.mode = mode;
    if (run && choice !== undefined) payload.choice = choice;
    const { status, value } = await request(endpoint, payload);
    if (start !== generation) return;
    pending = false;
    if (card !== previous) return;
    if (status === 200) {
      card = null;
      asking = false;
      binding.key = value.key;
      waiting = true;
      failure = "";
    } else if (value?.error === "real-device-in-use" || status === 0 || status >= 500) {
      failure = status === 409 ? "answer.busy" : "answer.retry";
    } else {
      card = null;
      failure = value?.error === "action-changed" ? "answer.changed" : "assistant.changed";
    }
    draw();
    paintInput();
    void read();
  }

  // Reads a reply aloud as it arrives, and what is left once the turn ends.
  // Live voice asks for a short one and reads it all. A dictated question gets
  // a written answer, so only its opening is read; the rest is there to see.
  function follow(status) {
    const heard = (text) => liveVoice ? text : OPENING.exec(text)[0];
    const said = turns.slice(reply.from).filter((turn) => turn.role === "assistant").map((turn) => heard(turn.text));
    if (live) said.push(heard(live));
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
        failure = "assistant.unread";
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
    failure = "";
    void drain();
  }

  function startLive() {
    if (liveVoice || !canTalk() || pending || waiting || listening || spoken === "speaking" || text.trim()) return;
    liveVoice = true;
    void hear();
  }

  async function bargeIn() {
    if (!liveVoice || spoken !== "speaking" || !device || !canTalk()) return;
    const run = ++audio;
    queue = [];
    spoken = false;
    reply = null;
    paintInput();
    const cancel = device("cancel");
    stopping = cancel;
    await cancel;
    if (run !== audio || !liveVoice || !visible || !canTalk() || pending || waiting) return;
    void hear();
  }

  function clearCaption() {
    if (!caption || caption.hidden) return;
    caption.textContent = "";
    caption.hidden = true;
  }

  async function listen(run) {
    const answer = await device("listen", null, (words) => {
      if (run !== audio || !listening || !caption || document.hidden || caption.textContent === words) return;
      caption.textContent = words;
      caption.hidden = !words;
      caption.scrollTop = caption.scrollHeight;
    });
    if (run === audio) clearCaption();
    return answer;
  }

  // Silence is no fault of the microphone: the person just speaks again.
  const unheard = (status) => status === 503 ? "assistant.noAudio" : "assistant.unheard";

  // Only the final result of a live turn is sent. A stop, a new
  // assistant or a change of screen discards both partial and final words.
  async function hear() {
    const start = generation;
    const run = ++audio;
    listening = true;
    failure = "";
    paintInput();
    const { status, value } = await listen(run);
    if (run !== audio || start !== generation || !visible) return;
    listening = false;
    const words = status === 200 ? value?.text?.trim() : "";
    if (!words || draftIssue(words) || !canTalk() || pending || waiting) {
      stopAudio();
      if (words) text = editor.value = words;
      else failure = unheard(status);
      paintInput();
      return;
    }
    if (isLiveStopPhrase(words)) {
      stopAudio();
      paintInput();
      return;
    }
    spoken = "reply";
    void post(words, { voiceTurn: true });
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
    const { status, value } = await listen(run);
    if (run !== audio || !visible) return;
    listening = false;
    if (status === 200 && value?.text) {
      text = editor.value = [text, value.text].filter(Boolean).join(" ");
      spoken = "reply";
      failure = "assistant.review";
      editor.focus();
    } else failure = unheard(status);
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

  function paintPlaceholder() {
    const words = card ? t("assistant.cardFirst") : photo ? t("assistant.photoRequest")
      : t("assistant.placeholder", { name: placeholderName() });
    if (editor.placeholder === words) return;
    editor.placeholder = words;
    editor.setAttribute("aria-label", words);
  }

  function paintPhoto() {
    if (!attachment || !editor) return;
    attachment.hidden = !photo;
    attachment.replaceChildren();
    paintPlaceholder();
    if (!photo) return;
    const preview = node("img", "");
    preview.alt = t(photo.source === "document" ? "web.document" : actions[photo.source]?.[0] ?? "apps.photoAlt");
    preview.src = "data:image/jpeg;base64," + photo.data;
    attachment.append(preview);
    if (binding.direct) attachment.append(node("small", "work-sub", t("assistant.photoTo", { name: chosen().name })));
    attachment.append(button("work-link", t("assistant.removePhoto"), removePhoto, "close"));
  }

  function findClipboardImageFile(clipboardData) {
    if (!clipboardData) return null;
    const items = clipboardData.items ? [...clipboardData.items] : [];
    for (const item of items) {
      if (item.type && item.type.startsWith("image/")) {
        const file = item.getAsFile?.();
        if (file) return file;
      }
    }
    const files = clipboardData.files ? [...clipboardData.files] : [];
    for (const file of files) {
      if (file.type && file.type.startsWith("image/")) return file;
    }
    return null;
  }

  async function encodePastedImage(file) {
    // The installed page allows local data images only. Decode clipboard
    // pixels directly and keep a data URL fallback for older WebViews.
    let img;
    try {
      if (typeof createImageBitmap === "function") {
        img = await createImageBitmap(file).catch(() => null);
      }
      if (!img) {
        img = new Image();
        img.src = await new Promise((resolve, reject) => {
          const reader = new FileReader();
          reader.onload = () => resolve(reader.result);
          reader.onerror = reader.onabort = () => reject(reader.error);
          reader.readAsDataURL(file);
        });
        await img.decode();
      }
      const w = img.naturalWidth || img.width;
      const h = img.naturalHeight || img.height;
      if (!w || !h) return "";
      const canvas = document.createElement("canvas");
      const ctx = canvas.getContext("2d");
      if (!ctx) return "";
      // Try a clearer screenshot first. The bridge checks the final base64
      // length, so a dense photo gets a smaller encoding before preview.
      for (const edge of [1440, 1024, 768]) {
        const scale = Math.min(1, edge / Math.max(w, h));
        canvas.width = Math.max(1, Math.round(w * scale));
        canvas.height = Math.max(1, Math.round(h * scale));
        ctx.fillStyle = "white";
        ctx.fillRect(0, 0, canvas.width, canvas.height);
        ctx.drawImage(img, 0, 0, canvas.width, canvas.height);
        for (const quality of [.82, .65, .45]) {
          const data = canvas.toDataURL("image/jpeg", quality);
          if (!data.startsWith("data:image/jpeg;base64,")) return "";
          const encoded = data.slice(data.indexOf(",") + 1);
          if (!photoLimit || encoded.length <= photoLimit) return encoded;
        }
      }
      return "";
    } catch {
      return "";
    } finally {
      img?.close?.();
    }
  }

  function attach(source, data) {
    const clean = validPhotoData(data);
    if (!clean) {
      failure = "assistant.noPhoto";
      paintInput();
      return false;
    }
    if (photo) {
      failure = "apps.photoExists";
      paintInput();
      return false;
    }
    if (liveVoice) stopAudio();
    photo = { source, data: clean };
    failure = "";
    paintPhoto();
    paintInput();
    editor?.focus();
    return true;
  }

  async function pasteClipboardImage(report = null) {
    if (!device) return;
    if (photo) {
      failure = "apps.photoExists";
      paintInput();
      report?.(t("apps.photoExists"), true);
      return;
    }
    const start = generation;
    const expectedKey = binding?.key;
    const { status, value } = await device("pasteImage", {});
    if (start !== generation || (expectedKey !== undefined && binding?.key !== expectedKey)) return;
    if (status === 204) {
      failure = "assistant.noClipboardImage";
      paintInput();
      report?.(t("assistant.noClipboardImage"), true);
      return;
    }
    if (status !== 200) {
      failure = "assistant.noPhoto";
      paintInput();
      report?.(t("assistant.noPhoto"), true);
      return;
    }
    const clean = validPhotoData(value?.photo);
    if (!clean) {
      failure = "assistant.noPhoto";
      paintInput();
      report?.(t("assistant.noPhoto"), true);
      return;
    }
    if (!binding || !chosen() || !ready()) {
      report?.(t("settings.assistantAccessPick"), true);
      return;
    }
    if (!visible || !editor) {
      if (!openAssistantView()) {
        report?.(t("apps.routeAssistantFailed"), true);
        return;
      }
    }
    if (attach("photo", clean)) dismiss();
    else if (failure) report?.(t(failure), true);
  }

  async function addPhoto(source) {
    const start = generation;
    picking = true;
    const { status, value } = await device(source);
    picking = false;
    if (start !== generation || status === 204) return;
    if (status !== 200 || !value) return fail("assistant.noPhoto");
    photo = { source, data: value };
    paintPhoto();
    paintInput();
    editor.focus();
  }

  async function addLocation() {
    const start = generation;
    const { status, value } = await device("location");
    if (start !== generation) return;
    if (status !== 200 || !value) return fail("assistant.noLocation");
    preview(t("assistant.approx", { where: value }));
  }

  async function today() {
    if (!device || !ready()) return;
    dismiss();
    const start = generation;
    const { status, value } = await device("today");
    if (start !== generation) return;
    if (status !== 200) return fail("assistant.noCalendar");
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
    if (start === generation && reply.status !== 200) fail("assistant.noCalendar");
  }

  function numbers() {
    return [
      choice("contact"),
      ...(binding.direct || isPairedIde()) ? [] : [button("work-choice", t("call.type"), typeNumber, "edit")],
    ];
  }

  function typeNumber() {
    if (isPairedIde()) return;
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
    if (status !== 200) return fail("assistant.noContact");
    const { name, number, international } = value;
    sheet(name || t("assistant.dial"), node("p", "work-number", number),
      node("p", "work-sub", t("assistant.phoneHint")),
      button("work-primary", t("assistant.phoneApp"), async () => {
        dismiss();
        if (start !== generation || !ready()) return;
        const reply = await device("dial", { number });
        if (start === generation && reply.status !== 200) fail("assistant.noDial");
      }, "call"),
      ...(binding.direct || isPairedIde()) ? [] : [button("work-choice", t("call.delegate"), () => confirmCall(name, international), "voice")],
      button("work-choice", t("assistant.planCall"), () => preview(t("assistant.callDraft")), "assistant"));
  }

  function callUnavailable() {
    sheet(t("call.delegate"), empty(t(binding?.inCall ? "call.active" : "call.grant")),
      button("work-choice", t("work.close"), dismiss));
  }

  // Selecting a contact never transmits it. The number, service and exact
  // purpose must all be visible at the press that spends a single PC grant.
  function confirmCall(name, number) {
    if (isPairedIde()) return;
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
        fail("assistant.changed");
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
    if (isPairedIde()) return;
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
      fail("call.unknown");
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

  function open(mount) {
    visible = true;
    root = node("section", "work-private");
    // Measure the log with its final viewport before restoring the reader.
    mount(root);
    render();
    void read();
    if (binding?.hasCall && !isPairedIde()) void callAction("callStatus");
  }

  function resume() {
    if (visible) {
      paintInput();
      void read();
      if (binding?.inCall && !isPairedIde()) void callAction("callStatus");
    }
  }

  return {
    open, hide, sync, pause, resume, reset, displayName,
    backToChat: () => home?.close(),
    hasUnsentInput,
    inCall: () => !!binding?.inCall && !isPairedIde(),
    canAccess: () => !!(device && chosen() && !isPairedIde()),
    openAccess: () => { if (device && chosen() && !isPairedIde()) access(); },
    openVoiceSettings,
    osPermissionsPanel: device ? osPermissionsPanel : null,
    openOsPermissions,
    openConnectionsHub,
    openToolsHub: openConnectionsHub,
    onResume,
    isAutomated: () => automated(),
  };
};
