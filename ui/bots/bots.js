/* ZeroCode Bots Window Controller:
 * - Single-IPC `bots_bootstrap` on boot
 * - Real-time rAF-coalesced `bots:delta` stream
 * - Explicit `zerocode-hand: person` propagation for person-only commands
 * - Pause background animations on document.hidden
 */
(function () {
  const { applyDom } = window.BOTS_I18N;
  const { SHAPES, PALETTES, renderAvatar } = window.BOT_CHARACTERS;

  /* The person's ZeroCode theme and language (`settings_snapshot`): read when the window opens and again the
   * moment the person changes one in another ZeroCode window (`settings:changed`, shown or hidden), so the window
   * keeps no theme or language of its own (review 1.1.200, item 7). `system` is the machine's, as in the main
   * window (`applyTheme`, `localeCatalogCode`). */
  const asksForLight = window.matchMedia("(prefers-color-scheme: light)");
  let themeChoice = "system";
  function applyTheme() {
    const light = themeChoice === "light" || (themeChoice === "system" && asksForLight.matches);
    document.documentElement.dataset.theme = light ? "light" : "dark";
  }
  asksForLight.addEventListener("change", () => {
    if (themeChoice === "system") applyTheme();
  });

  /* Answers whether the language on screen changed. `locale` and `systemLocale` are the catalogs' own
   * (`../shell-i18n.js`), which `t()` reads. */
  async function followPersonSettings() {
    const settings = await invokeCmd("settings_snapshot");
    themeChoice = settings?.theme ?? "system";
    applyTheme();
    const before = activeLocaleCode();
    systemLocale = settings?.system_locale ?? "ko";
    locale = settings?.locale ?? "system";
    await ensureLocaleCatalog(locale);
    document.documentElement.lang = activeLocaleCode();
    return activeLocaleCode() !== before;
  }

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
    formEffortField: document.getElementById("form-effort-field"),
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
      btn.textContent = t("bots.deleteBot", "봇 삭제");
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
          ? t("bots.youLabel", "나")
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
        badge.textContent = t("bots.relayCountFmt", "릴레이 {{n}}/2", { n: msg._relay_index || state.peerRepliesUsed || 1 });
        head.append(badge);
      }

      const textDiv = document.createElement("div");
      textDiv.className = "bots-msg-text";
      textDiv.textContent =
        msg.kind === "system_handoff"
          ? t("bots.handoffNote", "사용자가 직접 제어를 넘겨받았습니다.")
          : msg.kind === "turn_failed"
            ? turnFailedNote(msg.text)
            : msg.text;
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

  /* A turn that did not run keeps its fixed reason alone (`account`, `run`), and the window says it in the person's
   * language — never the text its row holds, which an older build filled with the CLI's diagnostic (review 1.1.200,
   * round 3, item 5). */
  function turnFailedNote(reason) {
    return reason === "account"
      ? t("bots.turnFailedAccount", "이 차례는 돌지 않았습니다. 봇에 묶인 계정이 지금 쓰는 계정으로 확인되지 않았습니다.")
      : t("bots.turnFailedRun", "이 차례는 돌지 않았습니다. 봇의 CLI가 시작하지 못했거나 답하지 않았습니다.");
  }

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
    dom.relayPill.textContent = t("bots.relayHint", "봇 간 연쇄 응답 최대 2회 제한");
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
    dom.budgetPill.textContent = t("bots.budgetFmt", "{{active}}/{{max}} 활성 · 유휴 {{idle}} 프로세스", {
      active: state.runtimeBudget.active_processes,
      max: state.runtimeBudget.max_processes,
      idle: state.runtimeBudget.idle_processes,
    });

    if (!bot) {
      dom.activeName.textContent = t("bots.newBot", "+ 새 봇 만들기");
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

      for (const [decision, label, cls] of [
        ["allow", t("bots.allow", "허용"), "bots-btn bots-btn-primary"],
        ["deny", t("bots.deny", "거절"), "bots-btn bots-btn-danger"],
        ["take_control", t("bots.takeControl", "직접 제어"), "bots-btn bots-btn-you"],
      ]) {
        const b = document.createElement("button");
        b.type = "button";
        b.className = cls;
        b.textContent = label;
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
        badge.textContent = t("bots.fatiguePaused", "연속 실패로 정지됨");
        li.appendChild(badge);
      }

      const actions = document.createElement("div");
      actions.className = "bots-routine-actions";

      if (r.paused_for_fatigue) {
        const resumeBtn = document.createElement("button");
        resumeBtn.type = "button";
        resumeBtn.className = "bots-btn bots-btn-secondary";
        resumeBtn.textContent = t("bots.resumeRoutine", "피로 일시정지 해제");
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
      toggleBtn.textContent = r.spec.enabled ? t("bots.pauseRoutine", "중지") : t("bots.enableRoutine", "활성화");
      toggleBtn.addEventListener("click", async (ev) => {
        setRoutineFeedback("");
        try {
          state.routines = await invokePerson(
            "bots_routine_toggle",
            {
              routine_id: r.spec.id,
              enabled: !r.spec.enabled,
            },
            ev,
          );
          renderRoutines();
        } catch (err) {
          setRoutineFeedback(String(err));
        }
      });

      const delBtn = document.createElement("button");
      delBtn.type = "button";
      delBtn.className = "bots-btn bots-btn-danger";
      delBtn.textContent = t("bots.deleteRoutine", "삭제");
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
    // Codex takes no effort from a bot's turn (its wire sets the model only): no field to set one (review 1.1.200, item 6).
    dom.formEffortField.hidden = provider === "codex";
    dom.modalWireHint.textContent =
      provider === "codex"
        ? t("bots.wireHintCodex", "Codex app-server: 계정/워크스페이스당 1 프로세스 멀티플렉싱 + turn/steer 지원")
        : provider === "claude"
          ? t("bots.wireHintClaude", "Claude stream-json: 유휴 0 프로세스 · 온디맨드 --resume · 중간 개입 지원")
          : provider === "acp"
            ? t("bots.wireHintAcp", "ACP (--acp): 프로필당 1 프로세스 다중 세션 공유 (Gemini/외부 봇)")
            : t("bots.wireHintAgy", "Antigravity: 단일 슬롯 보호 락 (NativeSlotSwap 직렬화)");

    const matchingAccounts = state.accounts.filter((a) => a.provider === provider);
    const accFrag = document.createDocumentFragment();
    const defaultOpt = document.createElement("option");
    defaultOpt.value = "";
    defaultOpt.textContent = t("bots.systemDefaultAccount", "시스템 / 기본값");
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
      dom.btnFolderDisplay.title = clean || t("bots.noFolderSelected", "선택된 폴더 없음 (기본 경로 사용)");
    }
    if (dom.workspaceFolderName) {
      dom.workspaceFolderName.textContent = clean ? folderBasename(clean) : t("bots.noFolderSelected", "선택된 폴더 없음 (기본 경로 사용)");
    }
    if (dom.workspaceFolderPath) {
      dom.workspaceFolderPath.textContent = clean;
      dom.workspaceFolderPath.hidden = !clean;
    }
    if (dom.btnPickWorkspace) {
      dom.btnPickWorkspace.textContent = state.isPickingFolder
        ? t("bots.pickingFolder", "폴더 선택 중…")
        : clean
          ? t("bots.changeFolder", "변경…")
          : t("bots.openFolder", "폴더 열기…");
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
    if (dom.btnPickWorkspace) dom.btnPickWorkspace.textContent = t("bots.pickingFolder", "폴더 선택 중…");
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
    dom.modalTitle.textContent = bot ? t("bots.editBotTitle", "봇 설정 수정") : t("bots.createBotTitle", "새 봇 만들기");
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
        dom.btnSend.textContent = t("bots.sendingLabel", "전송 중...");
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
          dom.relayPill.textContent = t("bots.relayHint", "봇 간 연쇄 응답 최대 2회 제한");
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
          dom.btnSend.textContent = t("bots.sendBtn", "전송");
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
          effort: dom.formEffortField.hidden ? null : dom.formEffort.value || null,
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

    dom.btnPeerRelay.addEventListener("click", async (ev) => {
      const bots = state.registry.bots;
      if (bots.length < 2) return;
      const targetChannelId = state.activeChannelId;
      const current = activeBot();
      const peer = bots[(state.peerRepliesUsed + (current === bots[0] ? 1 : 0)) % bots.length];
      let res;
      try {
        res = await invokePerson(
          "bots_peer_reply",
          {
            channel_id: targetChannelId,
            speaker_bot_id: peer.id,
            text: "",
          },
          ev,
        );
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
          ? t("bots.windingDown", "마무리 2/2")
          : t("bots.relayCountFmt", "릴레이 {{n}}/2", { n: state.peerRepliesUsed });
      } else if (res.deny_reason) {
        dom.relayPill.textContent = `${t("bots.relayHint", "봇 간 연쇄 응답 최대 2회 제한")} (${res.deny_reason})`;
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
        dom.inspectorFeedback.textContent = t("bots.docsSaved", "ROLE.md · MEMORY.md 원자적 저장 완료");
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
        btn.textContent = t("bots.confirmDeleteBot", "정말 삭제? (다시 클릭)");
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
        state.routines = await invokePerson("bots_routine_save", { spec }, ev);
        document.getElementById("routine-prompt").value = "";
        renderRoutines();
      } catch (err) {
        setRoutineFeedback(String(err));
      }
    });
  }

  /* The words drawn from data rather than markup, again in the language now in force. */
  function repaintWords() {
    applyDom();
    renderStageBanner();
    renderApprovals();
    renderRoutines();
    if (!dom.modal.hidden) {
      dom.modalTitle.textContent = state.editingBotId
        ? t("bots.editBotTitle", "봇 설정 수정")
        : t("bots.createBotTitle", "새 봇 만들기");
      setModalWorkspacePath(dom.formWorkspacePath.value);
    }
    vlist.clearCache();
    vlist.refreshNow();
  }

  async function boot() {
    populateModalPickers();
    wireEvents();

    const listener = getListener();
    if (listener) {
      await listener("bots:delta", (event) => handleDelta(event.payload || event));
      await listener("settings:changed", () => {
        void followPersonSettings()
          .then((changed) => {
            if (changed) repaintWords();
          })
          .catch(() => {});
      });
    }

    const [snap] = await Promise.all([
      invokeCmd("bots_bootstrap"),
      followPersonSettings().catch(() => false),
    ]);
    applyDom();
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
