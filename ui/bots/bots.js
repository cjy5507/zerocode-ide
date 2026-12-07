/* ZeroCode Bots Window Controller:
 * - Single-IPC `bots_bootstrap` on boot
 * - Real-time rAF-coalesced `bots:delta` stream
 * - Explicit `zerocode-hand: person` propagation for person-only commands
 * - Pause background animations on document.hidden
 */
(function () {
  const { bt, applyDom } = window.BOTS_I18N;
  const { SHAPES, PALETTES, renderAvatar } = window.BOT_CHARACTERS;

  const THEME_STORAGE_KEY = "zerocode-bots-theme";

  function resolveInitialTheme() {
    try {
      const saved = window.localStorage?.getItem(THEME_STORAGE_KEY);
      if (saved === "light" || saved === "dark") return saved;
    } catch {
      // Ignore storage restrictions in headless/sandbox contexts.
    }
    if (window.matchMedia?.("(prefers-color-scheme: light)").matches) return "light";
    return document.documentElement.dataset.theme || "dark";
  }

  const initialTheme = resolveInitialTheme();
  document.documentElement.dataset.theme = initialTheme;

  const state = {
    registry: { schema_version: 1, bots: [] },
    accounts: [],
    lineup: {},
    activeChannelId: "ch-main",
    channels: ["ch-main"],
    activeBotId: null,
    messages: [],
    seenSeqs: new Set(),
    nextBeforeOffset: null,
    hasMore: false,
    moods: {},
    approvals: [],
    routines: [],
    runtimeBudget: { active_processes: 0, max_processes: 3, idle_processes: 0, active_turns: 0 },
    editingBotId: null,
    takeoverByBot: new Set(),
    peerRepliesUsed: 0,
    isSending: false,
    isPickingFolder: false,
    dirtyWhileHidden: false,
    liveStream: null,
    theme: initialTheme,
  };

  let armedDeleteBotId = null;
  let deleteArmTimer = null;
  let lastRailSig = "";
  let lastMentionSig = "";

  function getInvoker() {
    if (window.__BOTS_BRIDGE__?.invoke) return window.__BOTS_BRIDGE__.invoke;
    if (window.__TAURI__?.core?.invoke) return window.__TAURI__.core.invoke;
    throw new Error("Tauri bridge unavailable");
  }

  function getListener() {
    if (window.__BOTS_BRIDGE__?.listen) return window.__BOTS_BRIDGE__.listen;
    if (window.__TAURI__?.event?.listen) return window.__TAURI__.event.listen;
    return null;
  }

  function invokeCmd(cmd, args = {}) {
    return getInvoker()(cmd, args);
  }

  function invokePerson(cmd, args = {}, event = null) {
    if (event && event.isTrusted === false && window.__ALLOW_SYNTHETIC_TESTS__ !== true) {
      return Promise.reject(new Error("Synthetic event cannot perform person-only action"));
    }
    return getInvoker()(cmd, args, { headers: { "zerocode-hand": "person" } });
  }

  const dom = {
    rail: document.getElementById("bots-rail"),
    inspector: document.getElementById("bots-inspector"),
    botsList: document.getElementById("bots-list"),
    botsCount: document.getElementById("bots-count"),
    channelsList: document.getElementById("channels-list"),
    channelsCount: document.getElementById("channels-count"),
    channelForm: document.getElementById("channel-form"),
    channelNameInput: document.getElementById("channel-name-input"),
    mentionChips: document.getElementById("mention-chips"),
    routinesList: document.getElementById("routines-list"),
    routinesCount: document.getElementById("routines-count"),
    budgetPill: document.getElementById("budget-pill"),
    activeAvatar: document.getElementById("active-bot-avatar"),
    activeName: document.getElementById("active-bot-name"),
    activeWire: document.getElementById("active-bot-wire"),
    activeAccount: document.getElementById("active-bot-account"),
    activeSummary: document.getElementById("active-bot-summary"),
    relayPill: document.getElementById("relay-status-pill"),
    approvalsStrip: document.getElementById("approvals-strip"),
    viewport: document.getElementById("transcript-viewport"),
    spacer: document.getElementById("transcript-spacer"),
    itemsHost: document.getElementById("transcript-items"),
    empty: document.getElementById("transcript-empty"),
    liveStreamBanner: document.getElementById("live-stream-banner"),
    liveStreamSender: document.getElementById("live-stream-sender"),
    liveStreamText: document.getElementById("live-stream-text"),
    composerForm: document.getElementById("composer-form"),
    composerInput: document.getElementById("composer-input"),
    btnSend: document.getElementById("btn-send"),
    reanchorCheck: document.getElementById("chk-force-reanchor"),
    compileInfo: document.getElementById("last-compile-info"),
    roleDoc: document.getElementById("doc-role-md"),
    memoryDoc: document.getElementById("doc-memory-md"),
    roleBytes: document.getElementById("role-bytes-label"),
    memoryBytes: document.getElementById("memory-bytes-label"),
    inspectorFeedback: document.getElementById("inspector-feedback"),
    routineFeedback: document.getElementById("routine-feedback"),
    btnTakeControl: document.getElementById("btn-take-control"),
    btnPeerRelay: document.getElementById("btn-peer-relay"),
    modal: document.getElementById("bot-modal"),
    modalTitle: document.getElementById("modal-title"),
    modalPreview: document.getElementById("modal-avatar-preview"),
    modalWireHint: document.getElementById("modal-wire-hint"),
    modalError: document.getElementById("modal-error"),
    form: document.getElementById("bot-form"),
    formShape: document.getElementById("form-shape"),
    formPalette: document.getElementById("form-palette"),
    formId: document.getElementById("form-bot-id"),
    formName: document.getElementById("form-bot-name"),
    formSummary: document.getElementById("form-bot-summary"),
    formProvider: document.getElementById("form-provider"),
    formAccount: document.getElementById("form-account"),
    formModel: document.getElementById("form-model"),
    formEffort: document.getElementById("form-effort"),
    formWorkspacePath: document.getElementById("form-workspace-path"),
    btnFolderDisplay: document.getElementById("btn-folder-display"),
    btnPickWorkspace: document.getElementById("btn-pick-workspace"),
    btnClearWorkspace: document.getElementById("btn-clear-workspace"),
    folderPickingStrip: document.getElementById("folder-picking-strip"),
    btnRecallFolder: document.getElementById("btn-recall-folder"),
    btnCancelFolder: document.getElementById("btn-cancel-folder"),
    workspaceFolderName: document.getElementById("workspace-folder-name"),
    workspaceFolderPath: document.getElementById("workspace-folder-path"),
  };

  function utf8Len(text) {
    return new TextEncoder().encode(text || "").length;
  }

  function updateDocByteLabels() {
    dom.roleBytes.textContent = `${utf8Len(dom.roleDoc.value).toLocaleString()} / 16,384 B`;
    dom.memoryBytes.textContent = `${utf8Len(dom.memoryDoc.value).toLocaleString()} / 8,192 B`;
  }

  function activeBot() {
    return state.registry.bots.find((b) => b.id === state.activeBotId) || state.registry.bots[0] || null;
  }

  function resetMessages(list) {
    state.seenSeqs.clear();
    const deduped = [];
    for (const msg of list || []) {
      if (!msg) continue;
      if (msg.seq != null) {
        if (state.seenSeqs.has(msg.seq)) continue;
        state.seenSeqs.add(msg.seq);
      }
      deduped.push(msg);
    }
    state.messages = deduped;
    dom.empty.hidden = deduped.length > 0;
    vlist.setItems(deduped, { scrollToBottom: true });
  }

  function appendMessageIfNew(msg) {
    if (!msg) return false;
    if (msg.seq != null) {
      if (state.seenSeqs.has(msg.seq)) return false;
      state.seenSeqs.add(msg.seq);
    }
    if (document.hidden) {
      state.messages.push(msg);
      state.dirtyWhileHidden = true;
      return true;
    }
    state.messages.push(msg);
    vlist.appendItem(msg);
    dom.empty.hidden = state.messages.length > 0;
    return true;
  }

  function prependMessagesIfNew(msgs) {
    const fresh = [];
    for (const msg of msgs || []) {
      if (!msg) continue;
      if (msg.seq != null) {
        if (state.seenSeqs.has(msg.seq)) continue;
        state.seenSeqs.add(msg.seq);
      }
      fresh.push(msg);
    }
    if (!fresh.length) return false;
    state.messages = fresh.concat(state.messages);
    dom.empty.hidden = state.messages.length > 0;
    vlist.prependItems(fresh);
    return true;
  }

  function disarmDeleteButton() {
    armedDeleteBotId = null;
    if (deleteArmTimer) {
      clearTimeout(deleteArmTimer);
      deleteArmTimer = null;
    }
    const btn = document.getElementById("btn-delete-bot");
    if (btn) {
      delete btn.dataset.armed;
      btn.textContent = bt("deleteBot");
    }
  }

  const vlist = window.createBotsVirtualList({
    viewport: dom.viewport,
    spacer: dom.spacer,
    itemsHost: dom.itemsHost,
    getRowKey(msg) {
      if (msg.kind === "human") return `${msg.seq}:human:${msg.text?.length || 0}`;
      const sender = state.registry.bots.find((b) => b.id === msg.sender_id);
      const mood = state.moods[msg.sender_id] || sender?.appearance?.mood || "idle";
      return `${msg.seq}:${sender?.name || msg.sender_id}:${sender?.appearance?.shape || "bloub"}:${sender?.appearance?.palette || "emerald"}:${mood}:${msg._relay_index || ""}`;
    },
    renderRow(node, msg) {
      const kindClass =
        msg.kind === "human"
          ? "bots-msg bots-msg-human"
          : msg.kind === "peer_relay"
            ? "bots-msg bots-msg-peer"
            : "bots-msg";
      node.className = kindClass;
      node.innerHTML = "";

      const avatarBox = document.createElement("div");
      if (msg.kind === "human") {
        renderAvatar(avatarBox, { shape: "pebble", palette: "sky", mood: "responded" });
      } else {
        const sender = state.registry.bots.find((b) => b.id === msg.sender_id);
        renderAvatar(avatarBox, {
          shape: sender?.appearance?.shape || "bloub",
          palette: sender?.appearance?.palette || "emerald",
          mood: state.moods[msg.sender_id] || sender?.appearance?.mood || "idle",
        });
      }

      const body = document.createElement("div");
      body.className = "bots-msg-body";

      const head = document.createElement("div");
      head.className = "bots-msg-head";
      const senderStrong = document.createElement("strong");
      senderStrong.textContent =
        msg.kind === "human"
          ? bt("youLabel")
          : state.registry.bots.find((b) => b.id === msg.sender_id)?.name || msg.sender_id;
      const timeSpan = document.createElement("span");
      timeSpan.className = "bots-msg-time";
      timeSpan.textContent = new Date(msg.created_at_ms).toLocaleTimeString([], {
        hour: "2-digit",
        minute: "2-digit",
      });
      head.append(senderStrong, timeSpan);

      if (msg.kind === "peer_relay") {
        const badge = document.createElement("span");
        badge.className = "bots-pill";
        badge.textContent = bt("relayCountFmt", { n: msg._relay_index || state.peerRepliesUsed || 1 });
        head.append(badge);
      }

      const textDiv = document.createElement("div");
      textDiv.className = "bots-msg-text";
      textDiv.textContent = msg.text;
      body.append(head, textDiv);
      node.append(avatarBox, body);
    },
    async onReachTop() {
      if (!state.hasMore || state.nextBeforeOffset == null) return;
      const page = await invokeCmd("bots_channel_page", {
        channel_id: state.activeChannelId,
        before_offset: state.nextBeforeOffset,
        limit: 60,
      });
      if (page?.messages?.length) {
        prependMessagesIfNew(page.messages);
        state.nextBeforeOffset = page.next_before_offset ?? null;
        state.hasMore = Boolean(page.has_more);
      } else {
        state.hasMore = false;
      }
    },
  });

  function wireLabel(provider) {
    switch (provider) {
      case "codex":
        return "app-server (mux)";
      case "claude":
        return "claude-stream";
      case "acp":
        return "acp (mux)";
      case "antigravity":
        return "slot-locked";
      default:
        return provider || "-";
    }
  }

  function renderBotsRail() {
    const active = activeBot();
    state.activeBotId = active ? active.id : null;
    const sig =
      `${state.activeBotId || ""}|` +
      state.registry.bots
        .map((b) => {
          const mood = state.moods[b.id] || b.appearance?.mood || "idle";
          return `${b.id}:${b.name}:${b.binding.provider}:${b.binding.model}:${b.appearance?.shape || ""}:${b.appearance?.palette || ""}:${mood}`;
        })
        .join(";");
    if (sig === lastRailSig) return;
    lastRailSig = sig;
    dom.botsCount.textContent = String(state.registry.bots.length);
    const frag = document.createDocumentFragment();
    for (const bot of state.registry.bots) {
      const li = document.createElement("li");
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "bots-item";
      btn.setAttribute("role", "option");
      btn.setAttribute("aria-selected", String(bot.id === state.activeBotId));
      btn.addEventListener("click", () => selectBot(bot.id));

      const av = document.createElement("div");
      renderAvatar(av, {
        ...bot.appearance,
        mood: state.moods[bot.id] || bot.appearance?.mood || "idle",
      });

      const meta = document.createElement("div");
      meta.className = "bots-item-meta";
      const name = document.createElement("div");
      name.className = "bots-item-name";
      name.textContent = bot.name;
      const sub = document.createElement("div");
      sub.className = "bots-item-sub";
      sub.textContent = `${bot.binding.provider} · ${bot.binding.model}`;
      meta.append(name, sub);

      btn.append(av, meta);
      li.appendChild(btn);
      frag.appendChild(li);
    }
    dom.botsList.replaceChildren(frag);
    renderMentionChips();
  }

  function renderMentionChips() {
    if (!dom.mentionChips) return;
    const mentionSig = state.registry.bots.map((b) => b.id).join(",");
    if (mentionSig === lastMentionSig) return;
    lastMentionSig = mentionSig;
    const frag = document.createDocumentFragment();
    for (const bot of state.registry.bots) {
      const chip = document.createElement("button");
      chip.type = "button";
      chip.className = "bots-mention-chip";
      chip.textContent = `@${bot.id}`;
      chip.addEventListener("click", () => {
        const prefix = dom.composerInput.value && !dom.composerInput.value.endsWith(" ") ? " " : "";
        dom.composerInput.value += `${prefix}@${bot.id} `;
        dom.composerInput.focus();
      });
      frag.appendChild(chip);
    }
    dom.mentionChips.replaceChildren(frag);
  }

  function renderChannels() {
    if (!dom.channelsList || !dom.channelsCount) return;
    dom.channelsCount.textContent = String(state.channels.length);
    const frag = document.createDocumentFragment();
    for (const ch of state.channels) {
      const li = document.createElement("li");
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "bots-channel-btn";
      btn.setAttribute("role", "option");
      btn.dataset.channelId = ch;
      btn.setAttribute("aria-selected", String(ch === state.activeChannelId));
      btn.textContent = `#${ch}`;
      btn.addEventListener("click", () => void switchChannel(ch));
      li.appendChild(btn);
      frag.appendChild(li);
    }
    dom.channelsList.replaceChildren(frag);
  }

  async function switchChannel(channelId) {
    if (!channelId || channelId === state.activeChannelId) return;
    state.activeChannelId = channelId;
    if (!state.channels.includes(channelId)) {
      state.channels.push(channelId);
    }
    state.peerRepliesUsed = 0;
    state.liveStream = null;
    dom.relayPill.textContent = bt("relayHint");
    syncLiveStreamBanner();
    renderChannels();
    try {
      const page = await invokeCmd("bots_channel_page", {
        channel_id: channelId,
        before_offset: null,
        limit: 60,
      });
      if (state.activeChannelId !== channelId) return;
      state.nextBeforeOffset = page?.next_before_offset ?? null;
      state.hasMore = Boolean(page?.has_more);
      resetMessages(page?.messages || []);
    } catch (err) {
      dom.compileInfo.textContent = String(err);
    }
  }

  function renderStageBanner() {
    const bot = activeBot();
    dom.budgetPill.textContent = bt("budgetFmt", {
      active: state.runtimeBudget.active_processes,
      max: state.runtimeBudget.max_processes,
      idle: state.runtimeBudget.idle_processes,
    });

    if (!bot) {
      dom.activeName.textContent = bt("newBot");
      dom.activeWire.textContent = "-";
      dom.activeAccount.textContent = "-";
      dom.activeSummary.textContent = "";
      dom.activeAvatar.innerHTML = "";
      return;
    }

    const mood = state.moods[bot.id] || bot.appearance?.mood || "idle";
    renderAvatar(dom.activeAvatar, { ...bot.appearance, mood }, true);
    dom.activeName.textContent = bot.name;
    dom.activeWire.textContent = wireLabel(bot.binding.provider);
    const acc = state.accounts.find((a) => a.id === bot.binding.account_id);
    dom.activeAccount.textContent = acc
      ? `${acc.label} (${acc.short_id})`
      : bot.binding.account_id || "system";
    dom.activeSummary.textContent = `${bot.binding.model}${
      bot.binding.effort ? ` · ${bot.binding.effort}` : ""
    } — ${bot.summary}`;

    const isTaken = state.takeoverByBot.has(bot.id);
    dom.btnTakeControl.setAttribute("aria-pressed", String(isTaken));
  }

  function renderApprovals() {
    const pending = state.approvals.filter((a) => a.status === "pending");
    dom.approvalsStrip.hidden = pending.length === 0;
    if (!pending.length) {
      dom.approvalsStrip.innerHTML = "";
      return;
    }
    const frag = document.createDocumentFragment();
    for (const appr of pending) {
      const card = document.createElement("div");
      card.className = "bots-approval-card";
      const text = document.createElement("span");
      text.textContent = `[${appr.bot_id}] ${appr.tool}: ${appr.summary}`;
      const actions = document.createElement("div");
      actions.className = "bots-approval-actions";

      for (const [decision, labelKey, cls] of [
        ["allow", "allow", "bots-btn bots-btn-primary"],
        ["deny", "deny", "bots-btn bots-btn-danger"],
        ["take_control", "takeControl", "bots-btn bots-btn-you"],
      ]) {
        const b = document.createElement("button");
        b.type = "button";
        b.className = cls;
        b.textContent = bt(labelKey);
        b.addEventListener("click", async (ev) => {
          try {
            const updated = await invokePerson(
              "bots_resolve_approval",
              { approval_id: appr.id, decision },
              ev,
            );
            const idx = state.approvals.findIndex((x) => x.id === appr.id);
            if (idx >= 0) state.approvals[idx] = updated;
            if (decision === "take_control") state.takeoverByBot.add(appr.bot_id);
            renderApprovals();
            renderBotsRail();
            renderStageBanner();
          } catch (err) {
            dom.compileInfo.textContent = String(err);
          }
        });
        actions.appendChild(b);
      }
      card.append(text, actions);
      frag.appendChild(card);
    }
    dom.approvalsStrip.replaceChildren(frag);
  }

  function setRoutineFeedback(message = "") {
    if (!dom.routineFeedback) return;
    dom.routineFeedback.textContent = message;
    dom.routineFeedback.hidden = !message;
  }

  function renderRoutines() {
    const enabledCount = state.routines.filter((r) => r.spec.enabled).length;
    dom.routinesCount.textContent = `${enabledCount}/20`;
    const frag = document.createDocumentFragment();
    for (const r of state.routines) {
      const li = document.createElement("li");
      li.className = "bots-routine-card";
      if (r.paused_for_fatigue) li.classList.add("is-fatigued");
      if (!r.spec.enabled) li.classList.add("is-disabled");
      const info = document.createElement("div");
      const mins = Math.round(r.spec.interval_ms / 60000);
      info.textContent = `${r.spec.prompt} (${mins}m)`;
      li.appendChild(info);

      if (r.paused_for_fatigue) {
        const badge = document.createElement("span");
        badge.className = "bots-routine-badge";
        badge.textContent = bt("fatiguePaused");
        li.appendChild(badge);
      }

      const actions = document.createElement("div");
      actions.className = "bots-routine-actions";

      if (r.paused_for_fatigue) {
        const resumeBtn = document.createElement("button");
        resumeBtn.type = "button";
        resumeBtn.className = "bots-btn bots-btn-secondary";
        resumeBtn.textContent = bt("resumeRoutine");
        resumeBtn.addEventListener("click", async (ev) => {
          setRoutineFeedback("");
          try {
            state.routines = await invokePerson(
              "bots_routine_resume",
              { routine_id: r.spec.id },
              ev,
            );
            renderRoutines();
          } catch (err) {
            setRoutineFeedback(String(err));
          }
        });
        actions.appendChild(resumeBtn);
      }

      const toggleBtn = document.createElement("button");
      toggleBtn.type = "button";
      toggleBtn.className = "bots-btn bots-btn-secondary";
      toggleBtn.textContent = bt(r.spec.enabled ? "pauseRoutine" : "enableRoutine");
      toggleBtn.addEventListener("click", async () => {
        setRoutineFeedback("");
        try {
          state.routines = await invokeCmd("bots_routine_toggle", {
            routine_id: r.spec.id,
            enabled: !r.spec.enabled,
          });
          renderRoutines();
        } catch (err) {
          setRoutineFeedback(String(err));
        }
      });

      const delBtn = document.createElement("button");
      delBtn.type = "button";
      delBtn.className = "bots-btn bots-btn-danger";
      delBtn.textContent = bt("deleteRoutine");
      delBtn.addEventListener("click", async (ev) => {
        setRoutineFeedback("");
        try {
          state.routines = await invokePerson(
            "bots_routine_delete",
            { routine_id: r.spec.id },
            ev,
          );
          renderRoutines();
        } catch (err) {
          setRoutineFeedback(String(err));
        }
      });

      actions.append(toggleBtn, delBtn);
      li.appendChild(actions);
      frag.appendChild(li);
    }
    dom.routinesList.replaceChildren(frag);
  }

  async function selectBot(botId) {
    disarmDeleteButton();
    state.activeBotId = botId;
    renderBotsRail();
    renderStageBanner();
    try {
      const docs = await invokeCmd("bots_read_docs", { bot_id: botId });
      dom.roleDoc.value = docs.role_md || "";
      dom.memoryDoc.value = docs.memory_md || "";
      dom.inspectorFeedback.textContent = "";
      updateDocByteLabels();
    } catch (err) {
      dom.inspectorFeedback.textContent = String(err);
    }
  }

  function populateModalPickers() {
    dom.formShape.innerHTML = SHAPES.map((s) => `<option value="${s.id}">${s.label}</option>`).join("");
    dom.formPalette.innerHTML = PALETTES.map((p) => `<option value="${p.id}">${p.label}</option>`).join("");
    dom.formProvider.innerHTML = [
      ["codex", "Codex (app-server mux)"],
      ["claude", "Claude (stream-json)"],
      ["antigravity", "Antigravity (slot-locked)"],
    ]
      .map(([v, label]) => `<option value="${v}">${label}</option>`)
      .join("");
  }

  function modelsForProvider(provider) {
    const rows = state.lineup?.[provider];
    return Array.isArray(rows) && rows.length
      ? rows
      : [{ id: "auto", efforts: ["medium", "high"] }];
  }

  function refreshEffortOptions() {
    const prev = dom.formEffort.value;
    const models = modelsForProvider(dom.formProvider.value);
    const picked = models.find((m) => m.id === dom.formModel.value) || models[0];
    const efforts = picked?.efforts?.length ? picked.efforts : ["low", "medium", "high"];
    const frag = document.createDocumentFragment();
    for (const e of efforts) {
      const opt = document.createElement("option");
      opt.value = e;
      opt.textContent = e;
      frag.appendChild(opt);
    }
    dom.formEffort.replaceChildren(frag);
    if (prev && efforts.includes(prev)) dom.formEffort.value = prev;
  }

  function refreshModalCascade() {
    const provider = dom.formProvider.value;
    const hintKey =
      provider === "codex"
        ? "wireHintCodex"
        : provider === "claude"
          ? "wireHintClaude"
          : provider === "acp"
            ? "wireHintAcp"
            : "wireHintAgy";
    dom.modalWireHint.textContent = bt(hintKey);

    const matchingAccounts = state.accounts.filter((a) => a.provider === provider);
    const accFrag = document.createDocumentFragment();
    const defaultOpt = document.createElement("option");
    defaultOpt.value = "";
    defaultOpt.textContent = bt("systemDefaultAccount");
    accFrag.appendChild(defaultOpt);
    for (const a of matchingAccounts) {
      const opt = document.createElement("option");
      opt.value = a.id;
      opt.textContent = `${a.label} (${a.short_id})`;
      accFrag.appendChild(opt);
    }
    dom.formAccount.replaceChildren(accFrag);

    const models = modelsForProvider(provider);
    const modelFrag = document.createDocumentFragment();
    for (const m of models) {
      const opt = document.createElement("option");
      opt.value = m.id;
      opt.textContent = m.id;
      modelFrag.appendChild(opt);
    }
    dom.formModel.replaceChildren(modelFrag);
    refreshEffortOptions();
  }

  function updateModalAvatar() {
    renderAvatar(
      dom.modalPreview,
      { shape: dom.formShape.value, palette: dom.formPalette.value, mood: "idle" },
      true,
    );
  }

  function setModalError(message = "") {
    if (!dom.modalError) return;
    dom.modalError.textContent = message;
    dom.modalError.hidden = !message;
  }

  function folderBasename(path) {
    const trimmed = (path || "").trim().replace(/[\\/]+$/, "");
    if (!trimmed) return "";
    const parts = trimmed.split(/[\\/]/).filter(Boolean);
    return parts.at(-1) || trimmed;
  }

  function setModalWorkspacePath(path = "") {
    const clean = (path || "").trim();
    if (dom.formWorkspacePath) dom.formWorkspacePath.value = clean;
    if (dom.btnFolderDisplay) {
      dom.btnFolderDisplay.classList.toggle("is-empty", !clean);
      dom.btnFolderDisplay.title = clean || bt("noFolderSelected");
    }
    if (dom.workspaceFolderName) {
      dom.workspaceFolderName.textContent = clean ? folderBasename(clean) : bt("noFolderSelected");
    }
    if (dom.workspaceFolderPath) {
      dom.workspaceFolderPath.textContent = clean;
      dom.workspaceFolderPath.hidden = !clean;
    }
    if (dom.btnPickWorkspace) {
      dom.btnPickWorkspace.textContent = state.isPickingFolder
        ? bt("pickingFolder")
        : bt(clean ? "changeFolder" : "openFolder");
    }
    if (dom.btnClearWorkspace) {
      dom.btnClearWorkspace.hidden = !clean;
    }
  }

  async function pickWorkspaceFolder() {
    if (state.isPickingFolder) {
      void invokeCmd("recall_folder_panel").catch(() => {});
      return;
    }
    setModalError("");
    state.isPickingFolder = true;
    dom.btnPickWorkspace?.setAttribute("aria-busy", "true");
    dom.btnFolderDisplay?.setAttribute("aria-busy", "true");
    if (dom.folderPickingStrip) dom.folderPickingStrip.hidden = false;
    if (dom.btnPickWorkspace) dom.btnPickWorkspace.textContent = bt("pickingFolder");
    try {
      const start = dom.formWorkspacePath?.value.trim() || null;
      const chosen = await invokeCmd("choose_project", { start });
      if (typeof chosen === "string" && chosen.trim()) {
        setModalWorkspacePath(chosen.trim());
      }
    } catch (err) {
      setModalError(String(err));
    } finally {
      state.isPickingFolder = false;
      dom.btnPickWorkspace?.removeAttribute("aria-busy");
      dom.btnFolderDisplay?.removeAttribute("aria-busy");
      if (dom.folderPickingStrip) dom.folderPickingStrip.hidden = true;
      setModalWorkspacePath(dom.formWorkspacePath?.value || "");
    }
  }

  function openBotModal(bot = null) {
    state.editingBotId = bot ? bot.id : null;
    setModalError("");
    populateModalPickers();
    dom.modalTitle.textContent = bt(bot ? "editBotTitle" : "createBotTitle");
    dom.formId.value = bot ? bot.id : "";
    dom.formId.disabled = Boolean(bot);
    dom.formName.value = bot ? bot.name : "";
    dom.formSummary.value = bot ? bot.summary : "";
    dom.formShape.value = bot?.appearance?.shape || "bloub";
    dom.formPalette.value = bot?.appearance?.palette || "emerald";
    if (bot?.binding?.provider === "acp") {
      const legacyOpt = document.createElement("option");
      legacyOpt.value = "acp";
      legacyOpt.textContent = "ACP (legacy)";
      dom.formProvider.appendChild(legacyOpt);
    }
    dom.formProvider.value = bot?.binding?.provider || "codex";
    refreshModalCascade();
    if (bot?.binding?.account_id) dom.formAccount.value = bot.binding.account_id;
    if (bot?.binding?.model) {
      if (!Array.from(dom.formModel.options).some((o) => o.value === bot.binding.model)) {
        const extra = document.createElement("option");
        extra.value = bot.binding.model;
        extra.textContent = bot.binding.model;
        dom.formModel.appendChild(extra);
      }
      dom.formModel.value = bot.binding.model;
      refreshEffortOptions();
    }
    if (bot?.binding?.effort) dom.formEffort.value = bot.binding.effort;
    setModalWorkspacePath(bot?.workspace_path || "");
    updateModalAvatar();
    dom.modal.hidden = false;
    (bot ? dom.formName : dom.formId).focus();
  }

  function closeModal() {
    if (state.isPickingFolder) {
      state.isPickingFolder = false;
      void invokeCmd("cancel_folder_panel").catch(() => {});
    }
    dom.modal.hidden = true;
    state.editingBotId = null;
    setModalError("");
  }

  function syncLiveStreamBanner() {
    if (!dom.liveStreamBanner) return;
    if (state.liveStream) {
      dom.liveStreamSender.textContent = state.liveStream.sender;
      dom.liveStreamText.textContent = state.liveStream.text;
      dom.liveStreamBanner.hidden = false;
    } else {
      dom.liveStreamBanner.hidden = true;
      dom.liveStreamText.textContent = "";
    }
  }

  let pendingDeltaRaf = false;
  const queuedDeltas = [];
  function handleDelta(delta) {
    queuedDeltas.push(delta);
    if (pendingDeltaRaf) return;
    pendingDeltaRaf = true;
    requestAnimationFrame(() => {
      pendingDeltaRaf = false;
      let channelsChanged = false;
      while (queuedDeltas.length) {
        const ev = queuedDeltas.shift();
        if (ev.runtime_budget) state.runtimeBudget = ev.runtime_budget;
        if (ev.bot_id && ev.mood) state.moods[ev.bot_id] = ev.mood;
        if (ev.channel_id && !state.channels.includes(ev.channel_id)) {
          state.channels.push(ev.channel_id);
          channelsChanged = true;
        }
        if (ev.approval) {
          const idx = state.approvals.findIndex((a) => a.id === ev.approval.id);
          if (idx >= 0) state.approvals[idx] = ev.approval;
          else state.approvals.push(ev.approval);
        }
        const sameChannel = !ev.channel_id || ev.channel_id === state.activeChannelId;
        if (ev.kind === "turn_streaming" && ev.live_text && ev.channel_id === state.activeChannelId) {
          const senderName =
            state.registry.bots.find((b) => b.id === ev.bot_id)?.name || ev.bot_id || "Bot";
          state.liveStream = { sender: senderName, text: ev.live_text };
        }
        if ((ev.kind === "turn_completed" || ev.kind === "take_control") && sameChannel) {
          state.liveStream = null;
        }
        if (ev.message && ev.message.channel_id === state.activeChannelId) {
          appendMessageIfNew(ev.message);
        }
      }
      if (document.hidden) {
        state.dirtyWhileHidden = true;
        return;
      }
      syncLiveStreamBanner();
      renderBotsRail();
      if (channelsChanged) renderChannels();
      renderStageBanner();
      renderApprovals();
    });
  }

  function wireEvents() {
    document.addEventListener("visibilitychange", () => {
      document.documentElement.dataset.windowHidden = String(document.hidden);
      if (!document.hidden && state.dirtyWhileHidden) {
        state.dirtyWhileHidden = false;
        dom.empty.hidden = state.messages.length > 0;
        vlist.setItems(state.messages, { scrollToBottom: false });
        syncLiveStreamBanner();
        renderBotsRail();
        renderChannels();
        renderStageBanner();
        renderApprovals();
      }
    });
    window.addEventListener("pagehide", () => {
      vlist.destroy();
    });

    document.getElementById("btn-focus-ide").addEventListener("click", () => {
      void invokeCmd("focus_ide_window");
    });

    document.getElementById("btn-theme").addEventListener("click", () => {
      state.theme = state.theme === "dark" ? "light" : "dark";
      document.documentElement.dataset.theme = state.theme;
      try {
        window.localStorage?.setItem(THEME_STORAGE_KEY, state.theme);
      } catch {
        // Ignore storage restrictions.
      }
    });

    document.getElementById("btn-toggle-rail").addEventListener("click", () => {
      dom.rail.classList.toggle("is-open");
    });

    document.getElementById("btn-toggle-inspector").addEventListener("click", () => {
      if (window.matchMedia("(max-width: 1020px)").matches) {
        dom.inspector.classList.toggle("is-open");
      } else {
        dom.inspector.hidden = !dom.inspector.hidden;
      }
    });

    document.getElementById("btn-new-bot").addEventListener("click", () => openBotModal(null));
    document.getElementById("btn-edit-bot").addEventListener("click", () => {
      const bot = activeBot();
      if (bot) openBotModal(bot);
    });
    document.getElementById("btn-close-modal").addEventListener("click", closeModal);
    document.getElementById("btn-cancel-modal").addEventListener("click", closeModal);
    dom.btnFolderDisplay?.addEventListener("click", () => void pickWorkspaceFolder());
    dom.btnPickWorkspace?.addEventListener("click", () => void pickWorkspaceFolder());
    dom.btnClearWorkspace?.addEventListener("click", () => setModalWorkspacePath(""));
    dom.btnRecallFolder?.addEventListener("click", () => {
      void invokeCmd("recall_folder_panel").catch(() => {});
    });
    dom.btnCancelFolder?.addEventListener("click", () => {
      void invokeCmd("cancel_folder_panel").catch(() => {});
    });
    dom.modal.addEventListener("click", (ev) => {
      if (ev.target === dom.modal) closeModal();
    });
    document.addEventListener("keydown", (ev) => {
      if (ev.key === "Escape" && !dom.modal.hidden) {
        closeModal();
      }
    });
    async function sendComposerMessage(triggerEvent) {
      if (state.isSending) return;
      const bot = activeBot();
      const text = dom.composerInput.value.trim();
      if (!bot || !text) return;
      const targetChannelId = state.activeChannelId;
      state.isSending = true;
      if (dom.btnSend) {
        dom.btnSend.disabled = true;
        dom.btnSend.textContent = bt("sendingLabel");
      }
      dom.composerInput.value = "";
      state.peerRepliesUsed = 0;
      const forceReanchor = dom.reanchorCheck.checked;
      let out;
      try {
        out = await invokePerson(
          "bots_send_message",
          {
            channel_id: targetChannelId,
            bot_id: bot.id,
            text,
            force_reanchor: forceReanchor,
          },
          triggerEvent,
        );
        dom.reanchorCheck.checked = false;
        if (state.activeChannelId === targetChannelId) {
          state.liveStream = null;
          syncLiveStreamBanner();
          if (out?.human_message) appendMessageIfNew(out.human_message);
          if (out?.bot_message) appendMessageIfNew(out.bot_message);
          dom.relayPill.textContent = bt("relayHint");
        }
        dom.compileInfo.textContent = `${out.binding_mode} · ${
          out.dynamic_memory_sent ? "delta sent" : "cache-warm"
        }`;
        renderStageBanner();
      } catch (err) {
        if (state.activeChannelId === targetChannelId) {
          state.liveStream = null;
          syncLiveStreamBanner();
          if (!dom.composerInput.value) dom.composerInput.value = text;
        }
        dom.compileInfo.textContent = String(err);
      } finally {
        state.isSending = false;
        if (dom.btnSend) {
          dom.btnSend.disabled = false;
          dom.btnSend.textContent = bt("sendBtn");
        }
      }
    }

    dom.composerInput.addEventListener("keydown", (ev) => {
      if (ev.key === "Enter" && !ev.shiftKey && !ev.isComposing) {
        ev.preventDefault();
        void sendComposerMessage(ev);
      }
    });
    dom.formShape.addEventListener("change", updateModalAvatar);
    dom.formPalette.addEventListener("change", updateModalAvatar);
    dom.formProvider.addEventListener("change", refreshModalCascade);
    dom.formModel.addEventListener("change", refreshEffortOptions);

    dom.form.addEventListener("submit", async (ev) => {
      ev.preventDefault();
      setModalError("");
      const draft = {
        id: dom.formId.value.trim(),
        name: dom.formName.value.trim(),
        summary: dom.formSummary.value.trim(),
        appearance: {
          shape: dom.formShape.value,
          palette: dom.formPalette.value,
          mood: "idle",
        },
        binding: {
          provider: dom.formProvider.value,
          account_id: dom.formAccount.value || null,
          model: dom.formModel.value,
          effort: dom.formEffort.value || null,
        },
        workspace_path: dom.formWorkspacePath?.value.trim() || null,
        role_md: `# ${dom.formName.value.trim()}\n${dom.formSummary.value.trim()}\n`,
      };
      const cmd = state.editingBotId ? "bots_update" : "bots_create";
      try {
        const saved = await invokeCmd(cmd, { draft });
        const idx = state.registry.bots.findIndex((b) => b.id === saved.id);
        if (idx >= 0) state.registry.bots[idx] = saved;
        else state.registry.bots.push(saved);
        closeModal();
        await selectBot(saved.id);
      } catch (err) {
        setModalError(String(err));
      }
    });

    dom.composerForm.addEventListener("submit", async (ev) => {
      ev.preventDefault();
      await sendComposerMessage(ev);
    });

    dom.btnPeerRelay.addEventListener("click", async () => {
      const bots = state.registry.bots;
      if (bots.length < 2) return;
      const targetChannelId = state.activeChannelId;
      const current = activeBot();
      const peer = bots[(state.peerRepliesUsed + (current === bots[0] ? 1 : 0)) % bots.length];
      let res;
      try {
        res = await invokeCmd("bots_peer_reply", {
          channel_id: targetChannelId,
          speaker_bot_id: peer.id,
          text: "",
        });
      } catch (err) {
        if (state.activeChannelId === targetChannelId) {
          dom.relayPill.textContent = String(err);
        }
        return;
      }
      if (state.activeChannelId !== targetChannelId) return;
      if (res.allowed && res.message) {
        state.peerRepliesUsed = res.reply_index || state.peerRepliesUsed + 1;
        res.message._relay_index = state.peerRepliesUsed;
        appendMessageIfNew(res.message);
        dom.relayPill.textContent = res.is_winding_down
          ? bt("windingDown")
          : bt("relayCountFmt", { n: state.peerRepliesUsed });
      } else if (res.deny_reason) {
        dom.relayPill.textContent = `${bt("relayHint")} (${res.deny_reason})`;
      }
    });

    if (dom.channelForm) {
      dom.channelForm.addEventListener("submit", async (ev) => {
        ev.preventDefault();
        const raw = (dom.channelNameInput?.value || "").trim().toLowerCase();
        if (!/^[a-z0-9][a-z0-9_-]{0,47}$/.test(raw)) return;
        dom.channelNameInput.value = "";
        await switchChannel(raw);
      });
    }

    dom.btnTakeControl.addEventListener("click", async (ev) => {
      const bot = activeBot();
      if (!bot) return;
      const next = !state.takeoverByBot.has(bot.id);
      try {
        const mood = await invokePerson("bots_take_control", { bot_id: bot.id, active: next }, ev);
        if (next) state.takeoverByBot.add(bot.id);
        else state.takeoverByBot.delete(bot.id);
        state.moods[bot.id] = mood;
        renderBotsRail();
        renderStageBanner();
      } catch (err) {
        dom.compileInfo.textContent = String(err);
      }
    });

    dom.roleDoc.addEventListener("input", updateDocByteLabels);
    dom.memoryDoc.addEventListener("input", updateDocByteLabels);

    document.getElementById("btn-save-docs").addEventListener("click", async () => {
      const bot = activeBot();
      if (!bot) return;
      try {
        const saved = await invokeCmd("bots_save_docs", {
          bot_id: bot.id,
          role_md: dom.roleDoc.value,
          memory_md: dom.memoryDoc.value,
        });
        dom.roleDoc.value = saved.role_md;
        dom.memoryDoc.value = saved.memory_md;
        updateDocByteLabels();
        dom.inspectorFeedback.textContent = bt("docsSaved");
      } catch (err) {
        dom.inspectorFeedback.textContent = String(err);
      }
    });

    document.getElementById("btn-delete-bot").addEventListener("click", async (ev) => {
      const bot = activeBot();
      if (!bot) return;
      const btn = ev.currentTarget;
      if (armedDeleteBotId !== bot.id) {
        armedDeleteBotId = bot.id;
        btn.dataset.armed = "true";
        btn.textContent = bt("confirmDeleteBot");
        if (deleteArmTimer) clearTimeout(deleteArmTimer);
        deleteArmTimer = setTimeout(disarmDeleteButton, 4000);
        return;
      }
      disarmDeleteButton();
      try {
        await invokePerson("bots_delete", { bot_id: bot.id }, ev);
        state.registry.bots = state.registry.bots.filter((b) => b.id !== bot.id);
        state.activeBotId = state.registry.bots[0]?.id || null;
        renderBotsRail();
        if (state.activeBotId) await selectBot(state.activeBotId);
        else renderStageBanner();
      } catch (err) {
        dom.inspectorFeedback.textContent = String(err);
      }
    });

    document.getElementById("routine-form").addEventListener("submit", async (ev) => {
      ev.preventDefault();
      setRoutineFeedback("");
      const bot = activeBot();
      const prompt = document.getElementById("routine-prompt").value.trim();
      const mins = Number(document.getElementById("routine-minutes").value || 15);
      if (!bot || !prompt) return;
      const spec = {
        id: `r-${Date.now()}`,
        bot_id: bot.id,
        channel_id: state.activeChannelId,
        prompt,
        interval_ms: Math.max(15, mins) * 60 * 1000,
        enabled: true,
      };
      try {
        state.routines = await invokeCmd("bots_routine_save", { spec });
        document.getElementById("routine-prompt").value = "";
        renderRoutines();
      } catch (err) {
        setRoutineFeedback(String(err));
      }
    });
  }

  async function boot() {
    applyDom();
    populateModalPickers();
    wireEvents();

    const listener = getListener();
    if (listener) {
      await listener("bots:delta", (event) => handleDelta(event.payload || event));
    }

    const snap = await invokeCmd("bots_bootstrap");
    state.registry = snap.registry || { schema_version: 1, bots: [] };
    state.accounts = snap.accounts || [];
    state.lineup = snap.lineup || {};
    state.activeChannelId = snap.active_channel_id || "ch-main";
    state.channels = Array.isArray(snap.channels) && snap.channels.length ? snap.channels : [state.activeChannelId];
    state.moods = snap.moods || {};
    state.approvals = snap.approvals || [];
    state.routines = snap.routines || [];
    state.runtimeBudget = snap.runtime_budget || state.runtimeBudget;

    const msgs = snap.recent_page?.messages || [];
    state.nextBeforeOffset = snap.recent_page?.next_before_offset ?? null;
    state.hasMore = Boolean(snap.recent_page?.has_more);
    resetMessages(msgs);

    renderBotsRail();
    renderChannels();
    renderStageBanner();
    renderApprovals();
    renderRoutines();
    if (state.registry.bots[0]) {
      await selectBot(state.registry.bots[0].id);
    }

    window.__BOTS_DEBUG__ = {
      getMountedMessageCount: () => vlist.getMountedCount(),
      getMessageCount: () => state.messages.length,
      setBulkMessages: (bulk) => resetMessages(bulk),
      getScrollViewport: () => dom.viewport,
    };
  }

  document.addEventListener("DOMContentLoaded", () => {
    void boot();
  });
})();
