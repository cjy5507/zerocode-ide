/* ZeroCode Bots Window Controller:
 * - Single-IPC `bots_bootstrap` on boot
 * - Real-time rAF-coalesced `bots:delta` stream
 * - Explicit `zerocode-hand: person` propagation for person-only commands
 * - Pause background animations on document.hidden
 */
(function () {
  const { applyDom } = window.BOTS_I18N;
  const { SHAPES, PALETTES, renderAvatar, tintByAvatar } = window.BOT_CHARACTERS;
  const MAX_BOT_ID_LEN = 48;
  const MAX_ROLE_BYTES = 16_384;
  const MAX_COMPOSER_VAULT_NOTES = 3;
  const AUTOGEN_WALL_SECONDS = 45;
  /* The form fields generation may replace (the ones asked about first) and the run settings it leaves alone. */
  const AUTOGEN_WRITTEN_FIELDS = ["name", "id", "summary", "roleMd"];
  const AUTOGEN_RUN_FIELDS = ["provider", "account", "model", "effort"];

  /* Read the person's theme and language on open and on `settings:changed`, even while hidden.
   * `system` follows the OS, as in the main window (`applyTheme`, `localeCatalogCode`). */
  const asksForLight = window.matchMedia("(prefers-color-scheme: light)");
  let themeChoice = "system";
  function applyTheme() {
    const light = themeChoice === "light" || (themeChoice === "system" && asksForLight.matches);
    document.documentElement.dataset.theme = light ? "light" : "dark";
    window.BOTS_MARKDOWN?.refreshTheme?.();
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
    reservedBotIds: [],
    accounts: [],
    providers: null,
    oauthConnections: [],
    lineup: {},
    externalProviders: [],
    savedApiConnections: [],
    endpointKeyPresent: {},
    inspectorTab: "memory",
    activeChannelId: "ch-main",
    channels: ["ch-main"],
    channelNames: new Map(),
    rooms: new Map(),
    roomDraft: [],
    roomModes: [],
    roundActions: new Set(),
    unread: new Map(),
    lastLines: new Map(),
    maxRoomMembers: null,
    approvalLimitMs: null,
    activeBotId: null,
    messages: [],
    indexBySeq: new Map(),
    seenSeqs: new Set(),
    nextBeforeOffset: null,
    hasMore: false,
    moods: {},
    approvals: [],
    routines: [],
    routinesRevision: -1,
    routinesUnavailable: false,
    maxActiveRoutines: null,
    editingBotId: null,
    takeoverByBot: new Set(),
    activityByBot: new Map(),
    pendingRelays: new Map(),
    discardedRelays: new Map(),
    relayDeltaVersions: new Map(),
    relayActions: new Map(),
    queuedMessages: [],
    queueLoadWarning: null,
    queueActions: new Set(),
    sendingTurns: new Map(),
    turnChannels: new Map(),
    hasTurnChannelsSnapshot: false,
    stopActions: new Set(),
    stoppingBots: new Set(),
    composerMoodOwners: new Map(),
    channelDrafts: new Map(),
    failedDrafts: new Map(),
    askByChannel: new Map(),
    isPickingFolder: false,
    isAutoGenerating: false,
    idManuallyEdited: false,
    dirtyWhileHidden: false,
    liveStreams: new Map(),
    cancelledStreams: new Set(),
    stoppedPlans: new Map(),
    delegationNotices: new Map(),
    channelClearGen: new Map(),
    discussionProgressByChannel: new Map(),
    activeDiscussionChannels: new Set(),
    workspaceContext: null,
    savedMemoryKeys: new Set(),
    savingMemoryKeys: new Set(),
    usageRollupByChannel: new Map(),
    seenUsageSeqsByChannel: new Map(),
    undoRewindChannels: new Map(),
    editingHumanMsg: null,
    failedTurnsByChannel: new Map(),
    heardKinds: new Map(),
    composerAttachments: [],
    maxComposerAttachments: null,
    maxBackupAccounts: null,
    composerVaultNotes: [],
    handedOffIdeKeys: new Map(),
    handingOffIdeKeys: new Set(),
    backgroundActiveByChannel: new Map(),
  };

  const deletedChannelIds = new Set();
  let editingRoomId = null;
  let roomInitialSnapshot = "";
  let openedPreferences = null;
  let roomDuplicateTargetId = "";
  let roomPreviewRevision = 0;
  let pendingDeleteRoomId = null;
  let pendingClearRoomId = null;
  let pendingClearRoomName = "";
  let pendingRewind = null;
  let modalInitialSnapshot = "";
  let modalInitialRoleMd = "";
  let modalRoleDirty = false;
  let modalDocsState = "loaded";
  const docDrafts = new Map();
  const savingDocs = new Set();
  let inspectorDocs = null;
  let inspectorRead = 0;
  let lastSharedSig = "";
  let lastRailSig = "";
  let mentionMatches = [];
  let mentionIndex = 0;
  let mentionPopupSig = "";
  const narrowLayout = window.matchMedia("(max-width: 1020px)");
  const mobileRail = window.matchMedia("(max-width: 720px)");
  let desktopInspectorOpen = false;
  let narrowInspectorOpen = false;
  let modalAccountId = "";
  let modalAcpAgentId = "";
  let modalBackupAccountIds = [];
  const MAX_ATTACHMENT_PREVIEW_CACHE = 24;
  const attachmentPreviewCache = new Map();
  const attachmentPreviewInflight = new Map();

  function setAttachmentPreviewCache(cacheKey, dataUrl) {
    if (attachmentPreviewCache.has(cacheKey)) {
      attachmentPreviewCache.delete(cacheKey);
    } else if (attachmentPreviewCache.size >= MAX_ATTACHMENT_PREVIEW_CACHE) {
      const oldestKey = attachmentPreviewCache.keys().next().value;
      if (oldestKey !== undefined) attachmentPreviewCache.delete(oldestKey);
    }
    attachmentPreviewCache.set(cacheKey, dataUrl);
  }

  function evictChannelAttachmentPreviews(channelId) {
    const prefix = `${channelId}:`;
    for (const key of [...attachmentPreviewCache.keys()]) {
      if (key.startsWith(prefix)) attachmentPreviewCache.delete(key);
    }
  }
  let vaultSearchTimer = null;
  let vaultSearchSeq = 0;
  let channelVisit = 0;
  let transcriptRead = 0;
  let transcriptStatus = "ready";
  let usageRead = 0;
  const preparingFiles = new Map();
  const pendingRewinds = new Set();
  let sendComposerMessageImpl = null;
  let failedOverrideSeq = 0;
  /* The saved API connection the form was filled from, while the form still holds its address. */
  let modalSavedApiId = "";
  let savedApiKeyProbes = new Map();
  let modalRevision = 0;
  let autogenResult = null;
  /* What the person changed by hand since the form opened. Generation leaves a changed run setting as chosen and asks
   * before it writes over a changed name, ID, line or Soul; what the person never touched it fills in. */
  let modalTouched = new Set();
  /* Active role starter and the exact field strings it wrote, so re-selection only replaces untouched starter values. */
  let activeRolePreset = null;
  let rolePresetValues = { name: null, summary: null, roleMd: null };
  /* "asked" while the warning about typed words waits for a second press, "none" otherwise. */
  let autogenOverwrite = "none";
  let sharedContextLoading = false;
  let sharedContextQueued = false;
  let sharedContextDirtyWhileHidden = false;

  const modalCtrl = {
    active: null,
    open(spec) {
      if (this.active) this.forceClose(false);
      const opener = spec.opener instanceof HTMLElement
        ? spec.opener
        : (document.activeElement instanceof HTMLElement ? document.activeElement : null);
      this.active = { ...spec, opener };
      if (spec.confirmStrip) spec.confirmStrip.hidden = true;
      spec.backdrop.hidden = false;
      spec.initialFocus?.focus();
    },
    setSaving(editor, saving) {
      if (editor !== this.active) return;
      editor.saving = saving;
      editor.syncFooter();
    },
    requestClose() {
      const cur = this.active;
      if (!cur) return;
      if (cur.isDirty() && cur.confirmStrip) {
        cur.confirmStrip.hidden = false;
        cur.btnKeep?.focus();
        return;
      }
      this.forceClose(true);
    },
    forceClose(restoreFocus = true) {
      const cur = this.active;
      if (!cur) return;
      this.active = null;
      cur.backdrop.hidden = true;
      if (cur.confirmStrip) cur.confirmStrip.hidden = true;
      cur.onForceClose?.();
      if (restoreFocus && cur.opener && cur.opener.isConnected) {
        cur.opener.focus();
      }
    },
  };

  function modalFocusableElements(modalEl) {
    if (!modalEl) return [];
    const selector = [
      "button:not([disabled])",
      'input:not([disabled]):not([type="hidden"])',
      "select:not([disabled])",
      "textarea:not([disabled])",
      "summary",
      '[tabindex]:not([tabindex="-1"])',
    ].join(", ");
    return [...modalEl.querySelectorAll(selector)].filter(
      (el) => !el.closest("[hidden], [inert]") && el.offsetParent !== null,
    );
  }

  function editPencilSvg() {
    const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    svg.setAttribute("viewBox", "0 0 16 16");
    svg.setAttribute("fill", "none");
    svg.setAttribute("aria-hidden", "true");
    const path = document.createElementNS("http://www.w3.org/2000/svg", "path");
    path.setAttribute("d", "M11.6 2.4a1.4 1.4 0 0 1 2 2L5.4 12.6l-2.9.9.9-2.9 8.2-8.2Z");
    path.setAttribute("stroke", "currentColor");
    path.setAttribute("stroke-width", "1.25");
    path.setAttribute("stroke-linejoin", "round");
    svg.appendChild(path);
    return svg;
  }

  function trashSvg() {
    const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    svg.setAttribute("viewBox", "0 0 16 16");
    svg.setAttribute("fill", "none");
    svg.setAttribute("aria-hidden", "true");
    const path = document.createElementNS("http://www.w3.org/2000/svg", "path");
    path.setAttribute("d", "M2.75 4.25h10.5M6 2.5h4M5 4.25v8.25a1 1 0 0 0 1 1h4a1 1 0 0 0 1-1V4.25M6.75 6.75v4.5M9.25 6.75v4.5");
    path.setAttribute("stroke", "currentColor");
    path.setAttribute("stroke-width", "1.25");
    path.setAttribute("stroke-linecap", "round");
    path.setAttribute("stroke-linejoin", "round");
    svg.appendChild(path);
    return svg;
  }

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
    btnToggleRail: document.getElementById("btn-toggle-rail"),
    inspector: document.getElementById("bots-inspector"),
    btnCloseCard: document.getElementById("btn-close-card"),
    inspectorNoBot: document.getElementById("inspector-no-bot"),
    inspectorDocs: document.getElementById("inspector-bot-docs"),
    sharedOAuthList: document.getElementById("shared-oauth-list"),
    sharedSettingsList: document.getElementById("shared-settings-list"),
    sharedExternalCard: document.getElementById("shared-external-card"),
    sharedExternalList: document.getElementById("shared-external-list"),
    sharedApiCard: document.getElementById("shared-api-card"),
    sharedApiList: document.getElementById("shared-api-list"),
    formExternal: document.getElementById("form-external"),
    formExternalList: document.getElementById("form-external-list"),
    formExternalCount: document.getElementById("form-external-count"),
    sharedSettingsFeedback: document.getElementById("shared-settings-feedback"),
    btnFoldBots: document.getElementById("btn-fold-bots"),
    botsList: document.getElementById("bots-list"),
    botsCount: document.getElementById("bots-count"),
    channelsList: document.getElementById("channels-list"),
    channelsCount: document.getElementById("channels-count"),
    btnNewRoom: document.getElementById("btn-new-room"),
    roomLabel: document.getElementById("room-label"),
    roomTopic: document.getElementById("room-topic"),
    roomCostDetails: document.getElementById("room-cost-details"),
    roomForkBadge: document.getElementById("room-fork-badge"),
    roomMembers: document.getElementById("room-members"),
    roomMembersHelp: document.getElementById("room-members-help"),
    btnRoomMembers: document.getElementById("btn-room-members"),
    btnEditMembers: document.getElementById("btn-edit-members"),
    roomRoster: document.getElementById("room-roster"),
    roomDetails: document.getElementById("room-details"),
    roomWorkspaceChip: document.getElementById("room-workspace-chip"),
    roomUsageRollup: document.getElementById("room-usage-rollup"),
    roomProgress: document.getElementById("room-discussion-progress"),
    roomProgressText: document.getElementById("room-discussion-progress-text"),
    roomProgressFill: document.getElementById("room-discussion-progress-fill"),
    roomStatusText: document.getElementById("room-status-text"),
    btnClearRoom: document.getElementById("btn-clear-room"),
    roomClearPanel: document.getElementById("room-clear-panel"),
    roomClearTitle: document.getElementById("room-clear-title"),
    roomClearError: document.getElementById("room-clear-error"),
    btnConfirmClearRoom: document.getElementById("btn-confirm-clear-room"),
    btnCancelClearRoom: document.getElementById("btn-cancel-clear-room"),
    roomRewindPanel: document.getElementById("room-rewind-panel"),
    roomRewindDesc: document.getElementById("room-rewind-desc"),
    btnConfirmRewind: document.getElementById("btn-confirm-rewind"),
    btnCancelRewind: document.getElementById("btn-cancel-rewind"),
    roomUndoRewindBar: document.getElementById("room-undo-rewind-bar"),
    roomUndoRewindText: document.getElementById("room-undo-rewind-text"),
    btnUndoRewind: document.getElementById("btn-undo-rewind"),
    btnDismissUndoRewind: document.getElementById("btn-dismiss-undo-rewind"),
    btnRoomSettings: document.getElementById("btn-room-settings"),
    roomModal: document.getElementById("room-modal"),
    roomModalForm: document.getElementById("room-modal-form"),
    roomModalTitle: document.getElementById("room-modal-title"),
    roomModalName: document.getElementById("room-modal-name"),
    roomModalTopic: document.getElementById("room-modal-topic"),
    roomModalPicksLabel: document.getElementById("room-modal-picks-label"),
    btnRoomPickAll: document.getElementById("btn-room-pick-all"),
    roomModalPicks: document.getElementById("room-modal-picks"),
    roomModeField: document.getElementById("room-mode-field"),
    roomMode: document.getElementById("room-mode"),
    roomModeHelp: document.getElementById("room-mode-help"),
    roomNotes: document.getElementById("room-notes"),
    roomMemory: document.getElementById("room-memory"),
    roomMemorySize: document.getElementById("room-memory-size"),
    roomModalShareNote: document.getElementById("room-modal-share-note"),
    roomModalHint: document.getElementById("room-modal-hint"),
    savedRoomNotes: document.getElementById("saved-room-notes"),
    roomDupBanner: document.getElementById("room-dup-banner"),
    roomDupText: document.getElementById("room-dup-text"),
    btnOpenExistingRoom: document.getElementById("btn-open-existing-room"),
    roomDeletePanel: document.getElementById("room-delete-panel"),
    roomDeleteTitle: document.getElementById("room-delete-title"),
    roomDeleteDesc: document.getElementById("room-delete-desc"),
    btnRoomConfirmDelete: document.getElementById("btn-room-confirm-delete"),
    btnRoomCancelDelete: document.getElementById("btn-room-cancel-delete"),
    btnRoomModalDelete: document.getElementById("btn-room-modal-delete"),
    btnRoomModalSave: document.getElementById("btn-room-modal-save"),
    btnRoomModalCancel: document.getElementById("btn-room-modal-cancel"),
    btnRoomModalClose: document.getElementById("btn-room-modal-close"),
    roomModalFoot: document.querySelector("#room-modal-form .bots-modal-foot"),
    roomDirtyConfirm: document.getElementById("room-dirty-confirm"),
    btnRoomKeepEditing: document.getElementById("btn-room-keep-editing"),
    btnRoomDiscardClose: document.getElementById("btn-room-discard-close"),
    discussionCost: document.getElementById("discussion-cost"),
    btnMoreRound: document.getElementById("btn-more-round"),
    askChoice: document.getElementById("ask-choice"),
    btnAskRoom: document.getElementById("btn-ask-room"),
    btnAskOne: document.getElementById("btn-ask-one"),
    mentionPopup: document.getElementById("mention-popup"),
    routinesList: document.getElementById("routines-list"),
    routinesNone: document.getElementById("routines-none"),
    routineForm: document.getElementById("routine-form"),
    routinePrompt: document.getElementById("routine-prompt"),
    routineMinutes: document.getElementById("routine-minutes"),
    routineSubmit: document.querySelector("#routine-form button[type=submit]"),
    btnNewRoutine: document.getElementById("btn-new-routine"),
    routineBot: document.getElementById("routine-bot"),
    routineTarget: document.getElementById("routine-target"),
    routineLimits: document.getElementById("routine-limits"),
    routineSubscriptionNote: document.getElementById("routine-subscription-note"),
    oauthPill: document.getElementById("oauth-sync-pill"),
    onboard: document.getElementById("bots-onboard"),
    btnOnboardAutogen: document.getElementById("btn-onboard-autogen"),
    onboardOAuthSummary: document.getElementById("onboard-oauth-summary"),
    activeAvatar: document.getElementById("active-bot-avatar"),
    activeName: document.getElementById("active-bot-name"),
    activeWire: document.getElementById("active-bot-wire"),
    activeAccount: document.getElementById("active-bot-account"),
    activeStatus: document.getElementById("active-bot-status"),
    activeState: document.getElementById("active-bot-state"),
    activeModel: document.getElementById("active-bot-model"),
    activeFolder: document.getElementById("active-bot-folder"),
    activeSummary: document.getElementById("active-bot-summary"),
    botCard: document.getElementById("bot-card"),
    btnAskThisBot: document.getElementById("btn-ask-this-bot"),
    cardError: document.getElementById("card-error"),
    relayCard: document.getElementById("relay-card"),
    relayPeers: document.getElementById("relay-peer-summary"),
    relayUsage: document.getElementById("relay-usage"),
    relayDiscardedNote: document.getElementById("relay-discarded-note"),
    btnContinueRelay: document.getElementById("btn-continue-relay"),
    btnStopRelay: document.getElementById("btn-stop-relay"),
    queueTray: document.getElementById("queue-tray"),
    queueLoadWarning: document.getElementById("queue-load-warning"),
    queueCount: document.getElementById("queue-count"),
    queueStatuses: document.getElementById("queue-statuses"),
    queueList: document.getElementById("queue-items"),
    queueActions: document.getElementById("queue-actions"),
    btnQueueResume: document.getElementById("btn-queue-resume"),
    btnQueueClear: document.getElementById("btn-queue-clear"),
    approvalsStrip: document.getElementById("approvals-strip"),
    requestsElsewhere: document.getElementById("requests-elsewhere"),
    viewport: document.getElementById("transcript-viewport"),
    btnLatest: document.getElementById("btn-latest"),
    spacer: document.getElementById("transcript-spacer"),
    itemsHost: document.getElementById("transcript-items"),
    empty: document.getElementById("transcript-empty"),
    roomStartTitle: document.getElementById("room-start-title"),
    roomStartHow: document.getElementById("room-start-how"),
    roomStartList: document.getElementById("room-start-list"),
    liveStreamBanner: document.getElementById("live-stream-banner"),
    liveStreamStatus: document.getElementById("live-stream-status"),
    failedTurnStrip: document.getElementById("failed-turn-strip"),
    composerForm: document.getElementById("composer-form"),
    btnAttachVault: document.getElementById("btn-attach-vault"),
    vaultPickerPopover: document.getElementById("vault-picker-popover"),
    vaultSearchInput: document.getElementById("vault-search-input"),
    vaultSearchResults: document.getElementById("vault-search-results"),
    vaultSearchEmpty: document.getElementById("vault-search-empty"),
    btnAttachFiles: document.getElementById("btn-attach-files"),
    composerAttachments: document.getElementById("composer-attachments"),
    attachmentAudience: document.getElementById("attachment-audience"),
    composerInput: document.getElementById("composer-input"),
    btnDiscuss: document.getElementById("btn-discuss"),
    btnReplyAll: document.getElementById("btn-reply-all"),
    btnSend: document.getElementById("btn-send"),
    btnStopTurn: document.getElementById("btn-stop-turn"),
    compileInfo: document.getElementById("last-compile-info"),
    reloadTranscript: document.getElementById("btn-reload-transcript"),
    roleDoc: document.getElementById("doc-role-md"),
    memoryDoc: document.getElementById("doc-memory-md"),
    memorySource: document.getElementById("memory-source"),
    memorySections: document.getElementById("memory-sections"),
    memoryFields: [...document.querySelectorAll("#memory-sections textarea")],
    memoryConflict: document.getElementById("memory-conflict"),
    saveDocs: document.getElementById("btn-save-docs"),
    reloadDocs: document.getElementById("btn-reload-docs"),
    roleBytes: document.getElementById("role-bytes-label"),
    memoryBytes: document.getElementById("memory-bytes-label"),
    inspectorFeedback: document.getElementById("inspector-feedback"),
    routineFeedback: document.getElementById("routine-feedback"),
    btnTakeControl: document.getElementById("btn-take-control"),
    btnToggleYolo: document.getElementById("btn-toggle-yolo"),
    modal: document.getElementById("bot-modal"),
    modalTitle: document.getElementById("modal-title"),
    botOptions: document.getElementById("bot-options"),
    botDefaults: document.getElementById("bot-defaults"),
    modalPreview: document.getElementById("modal-avatar-preview"),
    modalAccountStatus: document.getElementById("modal-account-status"),
    botBackupAccountsWrap: document.getElementById("bot-backup-accounts-wrap"),
    botBackupAccountsLabel: document.getElementById("bot-backup-accounts-label"),
    botBackupAccountsList: document.getElementById("bot-backup-accounts-list"),
    formYoloWrap: document.getElementById("form-yolo-wrap"),
    formYolo: document.getElementById("form-yolo"),
    btnRefreshContext: document.getElementById("btn-refresh-context"),
    btnSubmitBot: document.getElementById("btn-submit-bot"),
    btnCloseModal: document.getElementById("btn-close-modal"),
    btnCancelModal: document.getElementById("btn-cancel-modal"),
    btnModalDeleteBot: document.getElementById("btn-modal-delete-bot"),
    botModalFoot: document.querySelector("#bot-form .bots-modal-foot"),
    botDirtyConfirm: document.getElementById("bot-dirty-confirm"),
    btnBotKeepEditing: document.getElementById("btn-bot-keep-editing"),
    btnBotDiscardClose: document.getElementById("btn-bot-discard-close"),
    botDeletePanel: document.getElementById("bot-delete-panel"),
    botDeleteTitle: document.getElementById("bot-delete-title"),
    botDeleteDesc: document.getElementById("bot-delete-desc"),
    btnModalConfirmDeleteBot: document.getElementById("btn-modal-confirm-delete-bot"),
    btnModalCancelDeleteBot: document.getElementById("btn-modal-cancel-delete-bot"),
    modalError: document.getElementById("modal-error"),
    form: document.getElementById("bot-form"),
    autogenPanel: document.getElementById("autogen-panel"),
    formAutogenIdea: document.getElementById("form-autogen-idea"),
    btnAutogenBot: document.getElementById("btn-autogen-bot"),
    autogenStatus: document.getElementById("autogen-status"),
    formShape: document.getElementById("form-shape"),
    formPalette: document.getElementById("form-palette"),
    formId: document.getElementById("form-bot-id"),
    formName: document.getElementById("form-bot-name"),
    formSummary: document.getElementById("form-bot-summary"),
    botRolePresetsField: document.getElementById("bot-role-presets-field"),
    botRolePresets: document.getElementById("bot-role-presets"),
    botRolePresetActions: document.getElementById("bot-role-preset-actions"),
    btnEditRoleDraft: document.getElementById("btn-edit-role-draft"),
    formProvider: document.getElementById("form-provider"),
    formAccount: document.getElementById("form-account"),
    formAcpAgentField: document.getElementById("form-acp-agent-field"),
    formAcpAgent: document.getElementById("form-acp-agent"),
    formModel: document.getElementById("form-model"),
    formEffort: document.getElementById("form-effort"),
    formEffortField: document.getElementById("form-effort-field"),
    providerAccountRow: document.getElementById("provider-account-row"),
    formAccountField: document.getElementById("form-account-field"),
    modelEffortRow: document.getElementById("model-effort-row"),
    formWorkspaceField: document.getElementById("form-workspace-field"),
    endpointFields: document.getElementById("endpoint-fields"),
    formEndpointUrl: document.getElementById("form-endpoint-url"),
    formEndpointModel: document.getElementById("form-endpoint-model"),
    formEndpointKey: document.getElementById("form-endpoint-key"),
    savedApiField: document.getElementById("saved-api-field"),
    formSavedApi: document.getElementById("form-saved-api"),
    savedApiNote: document.getElementById("saved-api-note"),
    endpointModelOptions: document.getElementById("endpoint-model-options"),
    endpointKeySaved: document.getElementById("endpoint-key-saved"),
    btnClearEndpointKey: document.getElementById("btn-clear-endpoint-key"),
    sharedEndpointCard: document.getElementById("shared-endpoint-card"),
    sharedEndpointTitle: document.getElementById("shared-endpoint-title"),
    sharedEndpointList: document.getElementById("shared-endpoint-list"),
    formRoleField: document.getElementById("form-role-field"),
    formRoleMd: document.getElementById("form-role-md"),
    formRoleBytes: document.getElementById("form-role-bytes"),
    formRoleStatus: document.getElementById("form-role-status"),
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

  const inspectorTabs = {
    memory: document.getElementById("inspector-tab-memory"),
    shared: document.getElementById("inspector-tab-shared"),
  };

  function utf8Len(text) {
    return new TextEncoder().encode(text || "").length;
  }

  function updateDocByteLabels() {
    dom.roleBytes.textContent = `${utf8Len(dom.roleDoc.value).toLocaleString()} / ${MAX_ROLE_BYTES.toLocaleString()} B`;
    const limit = state.maxMemoryBytes ? ` / ${state.maxMemoryBytes.toLocaleString()}` : "";
    dom.memoryBytes.textContent = `${utf8Len(dom.memoryDoc.value).toLocaleString()}${limit} B`;
  }

  function updateFormRoleBytes() {
    const code = activeLocaleCode();
    const bytes = utf8Len(dom.formRoleMd.value.trim());
    dom.formRoleBytes.textContent = `${bytes.toLocaleString(code)} / ${MAX_ROLE_BYTES.toLocaleString(code)} B`;
  }

  function activeBot() {
    return state.registry.bots.find((b) => b.id === state.activeBotId) || state.registry.bots[0] || null;
  }

  function botMood(bot) {
    return state.moods[bot.id] || bot.appearance?.mood || "idle";
  }

  function isBotBusy(bot) {
    return bot && isBusyMood(botMood(bot));
  }

  function isBusyMood(mood) {
    return mood === "thinking" || mood === "working";
  }

  /* How a bot stands, in the words the list and the room's sentence share: what waits for the person comes before what
   * runs, and what runs before a hold or a failure. A bot at rest says what it is for. */
  function botStanding(bot) {
    const card = pendingCard(bot.id);
    if (card) return { kind: "you", words: cardStanding(card), channelId: card.channel_id || "ch-main" };
    const channelId = state.turnChannels.get(bot.id);
    const held = state.takeoverByBot.has(bot.id);
    // The person's answer to a request leaves the mood at "waiting" until the turn's next word.
    if (isBotBusy(bot) || (channelId && !held && botMood(bot) === "waiting")) {
      const words = activityLabel(state.activityByBot.get(bot.id)) || t("bots.standingReplying", "답하는 중");
      return { kind: "busy", words, channelId };
    }
    if (held) return { kind: "held", words: t("bots.standingHeld", "직접 제어 중") };
    if (botMood(bot) === "failed") return { kind: "failed", words: t("bots.standingFailed", "마지막 답 실패") };
    const model = `${isEndpointProvider(bot.binding.provider) ? endpointHost(bot) : bot.binding.provider} · ${bot.binding.model}`;
    return { kind: "rest", words: bot.summary?.trim() || model };
  }

  /* A face says what the words beside it say: its ring asks for the person only while a request does. */
  function faceMood(bot) {
    return { you: "waiting", busy: "working", held: "idle" }[botStanding(bot).kind] ?? botMood(bot);
  }

  function pendingCard(botId) {
    return state.approvals.find((card) => card.status === "pending" && card.bot_id === botId);
  }

  /* What waits for the person in one room, and the sentence that says so. */
  function waitingCards(channelId) {
    return state.approvals.filter((card) => card.status === "pending" && (card.channel_id || "ch-main") === channelId);
  }

  function waitingWords(cards) {
    return cards.length > 1 ? t("bots.roomAsks", "요청 {{count}}건이 답을 기다림", { count: cards.length })
      : botDoing(botName(cards[0].bot_id), cardStanding(cards[0]));
  }

  function botDoing(name, doing) {
    return t("bots.roomOne", "{{name}}{{subject}} {{doing}}", { name, subject: subjectParticle(name), doing });
  }

  function cardStanding(card) {
    return card.kind === "question" ? t("bots.standingAnswer", "답을 기다림") : t("bots.standingApproval", "승인을 기다림");
  }

  /* The Korean subject particle a name takes, out of the catalog's pair. Other languages have none. */
  function subjectParticle(name) {
    const [closed, open] = t("board.orbit.particle", "이|가").split("|");
    const syllable = name.charCodeAt(name.length - 1) - 0xac00;
    if (syllable >= 0 && syllable <= 0xd7a3 - 0xac00) return syllable % 28 ? closed : open;
    return closed && `${closed}(${open})`;
  }

  function renderTranscriptEmpty() {
    const noBots = state.registry.bots.length === 0;
    dom.onboard.hidden = !noBots;
    dom.viewport.inert = noBots;
    dom.empty.hidden = noBots || transcriptStatus !== "ready" || state.messages.length > 0;
    renderRoomStart();
    renderMoreRound();
  }

  /* What a room of several bots can do, as presses that only set the message box: nothing is sent, nothing is spent. */
  function renderRoomStart() {
    if (dom.empty.hidden) return;
    const several = roomMembers().length >= 2;
    dom.roomStartHow.hidden = !several || !hasChair();
    dom.roomStartList.hidden = !several;
    dom.roomStartList.querySelector('[data-start="split"]').hidden = !["auto", "delegate"].includes(roomDefault());
    dom.roomStartTitle.textContent = several ? t("bots.startTitle", "그냥 적어 보내도 됩니다")
      : t("bots.startTitleOne", "{{name}}에게 첫 말을 건네 보세요", { name: recipientName(composerTarget([])) });
  }

  function startWith(way) {
    if (way === "one") return openAskOne();
    pickAsk(way === "split" ? "room" : way);
    if (way !== "split" || dom.composerInput.value.trim()) return;
    dom.composerInput.value = `${t("bots.startSplitDraft", "나눠서 맡아 줘:")} `;
    syncComposerTarget();
  }

  /* A room whose way has a chair: one bot gets what the person sends, and closes a discussion. */
  function hasChair(channelId = state.activeChannelId) {
    return state.roomModes.find((option) => option.id === roomDefault(channelId))?.uses_chair !== false;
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
    reindexMessages();
    renderTranscriptEmpty();
    vlist.setItems(deduped, { scrollToBottom: true });
    readNewestWork();
  }

  function reindexMessages() {
    state.indexBySeq = new Map();
    state.messages.forEach((msg, index) => {
      if (msg.seq != null) state.indexBySeq.set(msg.seq, index);
    });
    if (state.approvals.length) renderApprovals();
  }

  /* The last thing said in each room, for its row in the list: somebody's words, not the window's own notes. */
  const NOT_SAID = new Set(["system_handoff", "turn_stopped", "discussion_skip", "room_result", "ide_work"]);
  const isSaid = (msg) => Boolean(msg?.text) && !msg._optimistic && !NOT_SAID.has(msg.kind);
  function keepLastLine(msg) {
    if (!isSaid(msg) || state.lastLines.get(msg.channel_id)?.seq > msg.seq) return;
    state.lastLines.set(msg.channel_id, msg);
    paintRoomLine(msg.channel_id);
  }

  /* A saved line as plain words: a card's own words without its labels, and no marks of its markdown. */
  function lineWords(msg) {
    const text = msg.kind === "turn_failed" ? turnFailedNote(msg.text)
      : msg.kind === "delegation_plan" ? t("bots.delegationTitle", "업무 분담")
        : msg.kind === "discussion_conclusion" ? parseCardSections(msg.text, { conclusion: "", dissent: "", next: "" }).conclusion
          : msg.kind === "delegation_result" ? parseCardSections(msg.text, { result: "", who: "", remaining: "", next: "" }).result
            : msg.text;
    return text.slice(0, 300).replace(/\*\*|`|^\s*(?:#{1,6}|[-*>])\s+/gm, "").replace(/\s+/g, " ").trim();
  }

  function appendMessageIfNew(msg) {
    if (!msg) return false;
    keepLastLine(msg);
    if (typeof msg.seq === "number") {
      if (state.seenSeqs.has(msg.seq)) return false;
      state.seenSeqs.add(msg.seq);
      const optIdx = msg.kind === "human"
        ? state.messages.findIndex((m) => m._optimistic && m.channel_id === msg.channel_id && m.kind === "human" && m.text === msg.text)
        : -1;
      if (optIdx >= 0) {
        const oldSeq = state.messages[optIdx]?.seq;
        state.messages[optIdx] = msg;
        if (oldSeq !== undefined) vlist.migrateKey(oldSeq, msg.seq);
        let prevSeq = -Infinity;
        let outOfOrder = false;
        for (const item of state.messages) {
          if (typeof item.seq === "number") {
            if (item.seq < prevSeq) {
              outOfOrder = true;
              break;
            }
            prevSeq = item.seq;
          }
        }
        if (outOfOrder) {
          const real = state.messages.filter((m) => typeof m.seq === "number").sort((a, b) => a.seq - b.seq);
          const pending = state.messages.filter((m) => m._optimistic);
          state.messages = real.concat(pending);
        }
        reindexMessages();
        if (document.hidden) {
          state.dirtyWhileHidden = true;
          return true;
        }
        vlist.setItems(state.messages);
        renderTranscriptEmpty();
        return true;
      }
      const outOfOrderIdx = state.messages.findIndex((m) => typeof m.seq === "number" && m.seq > msg.seq);
      if (outOfOrderIdx >= 0) {
        state.messages.splice(outOfOrderIdx, 0, msg);
        reindexMessages();
        if (document.hidden) {
          state.dirtyWhileHidden = true;
          return true;
        }
        vlist.setItems(state.messages);
        renderTranscriptEmpty();
        return true;
      }
    } else if (msg.seq != null) {
      if (state.seenSeqs.has(msg.seq)) return false;
      state.seenSeqs.add(msg.seq);
    }
    state.messages.push(msg);
    if (msg.seq != null) state.indexBySeq.set(msg.seq, state.messages.length - 1);
    if (document.hidden) {
      state.dirtyWhileHidden = true;
      return true;
    }
    vlist.appendItem(msg);
    renderTranscriptEmpty();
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
    reindexMessages();
    renderTranscriptEmpty();
    vlist.prependItems(fresh);
    return true;
  }

  /* What the markdown drawing says of itself, in the person's language (`markdown.js`). */
  function markdownWords() {
    return {
      copy: t("bots.mdCopy", "복사"),
      copied: t("bots.mdCopied", "복사됨"),
      image: t("bots.mdImage", "이미지"),
      table: t("bots.mdTable", "데이터 표"),
    };
  }

  /* The conversation reads as bubbles: the person's on the right, each bot's on the left beside its face. How a row
   * looks depends on its neighbours — who spoke just before and just after, and which day it is — so its key says so. */
  const SECOND_MS = 1000;
  const GROUP_GAP_MS = 5 * 60 * SECOND_MS;

  function sameDay(a, b) {
    const x = new Date(a);
    const y = new Date(b);
    return x.getFullYear() === y.getFullYear() && x.getMonth() === y.getMonth() && x.getDate() === y.getDate();
  }

  function indexOfMessage(msg) {
    return (msg.seq == null ? state.messages.indexOf(msg) : state.indexBySeq.get(msg.seq)) ?? -1;
  }

  function senderName(msg) {
    return msg.kind === "human"
      ? t("bots.youLabel", "나")
      : state.registry.bots.find((b) => b.id === msg.sender_id)?.name || msg.sender_id;
  }

  function reactionLabel(kind) {
    switch (kind) {
      case "agreement": return t("bots.agreement", "동의");
      case "objection": return t("bots.objection", "반론");
      case "clarification": return t("bots.clarification", "질문");
      case "addition": return t("bots.addition", "보충");
      default: return "";
    }
  }

  /* Who a message answers, when saying so helps: a relay always names the bot it answers, any other reply only when
   * what it answers is not the message right above it. */
  function replyReference(msg, before) {
    if (msg.reply_to_seq == null || msg.kind === "delegation_result") return "";
    const target = state.messages[state.indexBySeq.get(msg.reply_to_seq)];
    if (!target) return "";
    if (msg.kind !== "peer_relay" && !reactionLabel(msg.kind)) {
      if (before?.seq === target.seq) return "";
      if (msg.kind === "bot" && target.kind === "human" && before?.kind === "bot" && before.reply_to_seq === target.seq) return "";
    }
    return senderName(target);
  }

  function messageLink(channelId, seq, caption) {
    const link = document.createElement("button");
    link.type = "button";
    link.className = "bots-reply-ref";
    link.title = t("bots.originalMessage", "원래 메시지 보기");
    link.textContent = caption || link.title;
    link.addEventListener("click", () => {
      if (state.activeChannelId === channelId) vlist.focusItem(state.indexBySeq.get(seq));
    });
    return link;
  }

  /* Words in a row by one sender read as one speech while each follows the last within five minutes of the same day:
   * the face and the name come once, the time once. A relay, a hand-off and a failure line stand alone, and so does
   * a reply that points at something other than the line above it. */
  function continuesVoice(before, after) {
    if (!before || !after || before.kind !== after.kind || before.sender_id !== after.sender_id) return false;
    if (before.kind !== "human" && before.kind !== "bot") return false;
    const gap = after.created_at_ms - before.created_at_ms;
    return gap >= 0 && gap <= GROUP_GAP_MS && sameDay(before.created_at_ms, after.created_at_ms) && !replyReference(after, before);
  }

  function rowFacts(msg) {
    const at = msg._live ? state.messages.length : indexOfMessage(msg);
    const before = at > 0 ? state.messages[at - 1] : null;
    const after = msg._live || at < 0 ? null : (state.messages[at + 1] ?? null);
    return {
      first: msg._live ? true : !continuesVoice(before, msg),
      last: !continuesVoice(msg, after),
      divider: !before || !sameDay(before.created_at_ms, msg.created_at_ms),
      replyTo: replyReference(msg, before),
    };
  }

  const timeFormats = new Map();
  function formatTime(kind, ms) {
    if (!Number.isFinite(ms)) return "";
    const lang = document.documentElement.lang || undefined;
    const key = `${kind}:${lang}`;
    if (!timeFormats.has(key)) {
      timeFormats.set(key, new Intl.DateTimeFormat(lang, kind === "clock"
        ? { hour: "numeric", minute: "2-digit" }
        : kind === "date" ? { month: "numeric", day: "numeric" }
          : { year: "numeric", month: "long", day: "numeric", weekday: "long" }));
    }
    return timeFormats.get(key).format(ms);
  }

  function dayDivider(ms) {
    const divider = document.createElement("div");
    divider.className = "bots-date";
    const day = document.createElement("time");
    const at = new Date(ms);
    if (!Number.isNaN(at.getTime())) {
      day.dateTime = `${at.getFullYear()}-${String(at.getMonth() + 1).padStart(2, "0")}-${String(at.getDate()).padStart(2, "0")}`;
    }
    day.textContent = formatTime("day", ms);
    divider.appendChild(day);
    return divider;
  }

  function refreshSvg() {
    const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    svg.setAttribute("viewBox", "0 0 16 16");
    svg.setAttribute("fill", "none");
    svg.setAttribute("aria-hidden", "true");
    const path = document.createElementNS("http://www.w3.org/2000/svg", "path");
    path.setAttribute("d", "M13.2 8a5.2 5.2 0 1 1-1.52-3.68M13.2 2.8v2.7h-2.7");
    path.setAttribute("stroke", "currentColor");
    path.setAttribute("stroke-width", "1.35");
    path.setAttribute("stroke-linecap", "round");
    path.setAttribute("stroke-linejoin", "round");
    svg.appendChild(path);
    return svg;
  }

  function activityLabel(activity, target) {
    let base = "";
    switch (activity) {
      case "thinking": base = t("bots.activityThinking", "생각 중"); break;
      case "reading_file": base = t("bots.activityReadingFile", "파일 읽는 중"); break;
      case "searching": base = t("bots.activitySearching", "검색 중"); break;
      case "editing_file": base = t("bots.activityEditingFile", "파일 수정 중"); break;
      case "running_command": base = t("bots.activityRunningCommand", "명령 실행 중"); break;
      case "writing_reply": base = t("bots.activityWritingReply", "응답 작성 중"); break;
      case "browser_complete": base = t("bots.activityBrowserComplete", "브라우저 작업 완료"); break;
      default: return "";
    }
    return target ? `${base} · ${target}` : base;
  }

  /* What a turn did beside answering, as its CLI reported it and not as the bot tells it: each kind's words with how
   * many, and the calls the record names. */
  function workLists(work) {
    return [
      [work?.files, (count) => t("bots.didFiles", "변경된 파일 {{count}}개", { count })],
      [work?.commands, (count) => t("bots.didCommands", "명령 {{count}}개 실행", { count })],
      [work?.tools, (count) => t("bots.didTools", "다른 도구 {{count}}번 사용", { count })],
      [work?.looked, (count) => t("bots.didLook", "읽기·검색 {{count}}번", { count })],
      [work?.failed, (count) => t("bots.didFail", "실패·거절 {{count}}개", { count })],
    ].filter(([list]) => list?.count > 0).map(([list, words]) => ({ words: words(list.count), list }));
  }

  /* One line that opens: `said`, then the calls counted by kind; under it each call, and whatever else `rest` holds. */
  function workDetails(said, did, rest = "") {
    const details = document.createElement("details");
    const counted = did.map((one) => one.words).join(" · ");
    details.appendChild(document.createElement("summary")).append(said, said && counted ? ` · ${counted}` : counted);
    if (did.length) {
      const record = details.appendChild(document.createElement("dl"));
      record.className = "bots-msg-did";
      const add = (tag, words) => { record.appendChild(document.createElement(tag)).textContent = words; };
      for (const { words, list } of did) {
        add("dt", words);
        for (const what of list.shown) add("dd", what);
        const more = list.count - list.shown.length;
        if (more > 0) add("dd", t("worker.stepMore", "외 {{n}}개", { n: more }));
      }
    }
    details.append(rest);
    return details;
  }

  function spentWords(seconds) {
    const minutes = Math.floor(seconds / 60);
    return minutes
      ? t("worker.elapsedLong", "{{m}}분 {{s}}초", { m: minutes, s: Math.floor(seconds % 60) })
      : t("worker.elapsedShort", "{{s}}초", { s: seconds });
  }

  /* The foot of a bubble still being written: the dots that move the way each AI's do, what the bot is at and for how
   * long. Until its first words it stands in their place. */
  function liveLine(msg) {
    const line = document.createElement("div");
    line.className = "bots-live-line";
    const dots = document.createElement("span");
    dots.className = "bots-live-dots";
    for (let n = 0; n < 3; n += 1) {
      const dot = document.createElement("i");
      dot.className = "bots-typing-dot";
      dot.setAttribute("aria-hidden", "true");
      dots.appendChild(dot);
    }
    const activity = document.createElement("span");
    activity.className = "bots-live-activity";
    activity.textContent = liveWords(msg);
    activity.hidden = !activity.textContent;
    line.append(dots, activity);
    if (Number.isFinite(msg.startedAt)) {
      const elapsed = document.createElement("span");
      elapsed.className = "bots-elapsed";
      elapsed.dataset.start = String(msg.startedAt);
      elapsed.setAttribute("aria-hidden", "true");
      line.appendChild(elapsed);
    }
    return line;
  }

  /* While a request waits for the person, the turn is at nothing else. */
  function liveWords(msg) {
    const card = pendingCard(msg.sender_id);
    return card ? cardStanding(card) : activityLabel(msg.activity, msg.activity_target);
  }

  function updateLiveSlotActivity(slot, msg) {
    const el = slot?.querySelector(".bots-live-activity");
    if (!el) return;
    const label = liveWords(msg);
    if (el.hidden !== !label) el.hidden = !label;
    if (el.textContent !== label) el.textContent = label;
  }

  // Only a literal line in a top-level paragraph is a status. The markdown renderer has already
  // separated code, quotations and lists. Keep the original line available without changing the stream.
  function syncCodexStatus(slot, text) {
    if (!text.includes('::browser-complete{title="') && !slot.querySelector(".bots-live-status")) return;
    const rows = slot.querySelectorAll(".bots-live-status");
    const lines = new Set(text.match(/^::browser-complete\{title="[^"\\\r\n]+"\}$/gm));
    let index = 0;
    if (lines.size) {
      for (const p of slot.querySelectorAll(".bots-msg-text > p.bots-md-p")) {
        for (const node of [...p.childNodes]) {
          if (!lines.has(node.data)) continue;
          const prev = node.previousSibling;
          const next = node.nextSibling;
          if ((prev && prev.nodeName !== "BR") || (next && next.nodeName !== "BR")) continue;
          let row = rows[index++];
          if (!row) {
            row = document.createElement("details");
            row.className = "bots-live-status";
            row.append(document.createElement("summary"), document.createElement("code"));
            slot.querySelector(".bots-msg-row").before(row);
          }
          if (row.lastChild.textContent !== node.data) {
            row.firstChild.textContent = activityLabel("browser_complete", node.data.slice('::browser-complete{title="'.length, -2));
            row.lastChild.textContent = node.data;
          }
          (next || prev)?.remove();
          node.remove();
        }
        if (!p.firstChild) p.remove();
      }
    }
    for (; index < rows.length; index += 1) rows[index].remove();
  }

  function formatAttachmentLabel(att) {
    const base = att?.display_path || att?.path || "";
    if (att?.line_start == null) return base;
    if (att?.line_end != null && att.line_end !== att.line_start) {
      return `${base}:${att.line_start}-${att.line_end}`;
    }
    return `${base}:${att.line_start}`;
  }

  function errorKindNote(errorKind) {
    switch (errorKind) {
      case "image_unsupported": return imageUnsupported();
      case "attachment_access": return t("bots.attachmentAccess", "이 봇은 해당 작업 폴더의 파일을 읽을 수 없습니다. 공유할 파일을 직접 선택하세요.");
      case "invalid_plan": return t("bots.invalidPlan", "담당자를 확인할 수 없어 분담을 시작하지 않았습니다. 방 참여자와 요청을 확인하세요.");
      case "member_busy": return t("bots.memberBusy", "다른 작업이나 실행 제한으로 응답을 시작하지 못했습니다. 잠시 후 이 봇만 다시 시도하세요.");
      case "unanswered":
        return t("bots.errorKindUnanswered", "봇이 묻고 기다렸지만 답이 없어 이 차례를 멈췄습니다.");
      case "no_reply": return t("bots.noReplyYet", "마지막 메시지에 답이 없습니다.");
      case "auth_required":
        return t("bots.errorKindAuthRequired", "계정 인증이 필요하거나 만료되었습니다. 계정 설정을 확인하세요.");
      case "rate_limited":
        return t("bots.errorKindRateLimited", "요청 한도에 도달했습니다. 잠시 후 다시 시도하세요.");
      case "cli_missing":
        return t("bots.errorKindCliMissing", "이 봇의 CLI 도구를 찾을 수 없습니다.");
      case "endpoint_unreachable":
        return t("bots.errorKindEndpointUnreachable", "연결 주소에 닿지 못했습니다. 서버 상태와 주소를 확인하세요.");
      case "timed_out":
        return t("bots.errorKindTimedOut", "응답 시간이 초과되었습니다. 다시 시도하세요.");
      case "attachment_too_large":
        return t("bots.errAttachmentTooLarge", "첨부 파일이 너무 큽니다. 더 작은 파일로 바꾸거나 첨부를 뺀 뒤 다시 보내세요.");
      case "attachment_retry_reselect":
        return t("bots.errAttachmentRetryReselect", "저장된 첨부 파일을 찾거나 복구할 수 없습니다. 파일을 다시 첨부한 뒤 새 메시지로 보내세요.");
      case "execution_failed":
        return t("bots.errorKindExecutionFailed", "실행 중 오류가 발생했습니다. 다시 시도하세요.");
      default:
        return t("bots.turnFailedRun", "이 차례는 답 없이 끝났습니다. 봇이 시작하지 못했거나 도중에 멈췄습니다.");
    }
  }

  function inferErrorKind(err) {
    const words = errorWords(err);
    if (/\battachment_retry_reselect\b/i.test(words)) return "attachment_retry_reselect";
    if (/\battachment_too_large\b/i.test(words)) return "attachment_too_large";
    if (/auth_required|expired|login|signed out|unauthorized/i.test(words)) return "auth_required";
    if (/rate_limit|429|quota/i.test(words)) return "rate_limited";
    if (/cli_missing|not found on path|enoent/i.test(words)) return "cli_missing";
    if (/endpoint_unreachable/i.test(words)) return "endpoint_unreachable";
    if (/timed_out|endpoint_timed_out/i.test(words)) return "timed_out";
    return "execution_failed";
  }

  function memoryKey(channelId, seq) {
    return `${channelId || state.activeChannelId}:${seq}`;
  }

  function isMemorySeqSaved(channelId, seq) {
    if (seq == null) return false;
    const ch = channelId || state.activeChannelId;
    if (state.savedMemoryKeys.has(memoryKey(ch, seq))) return true;
    const saved = state.rooms.get(ch)?.saved_memory_seqs;
    return Array.isArray(saved) && saved.includes(seq);
  }

  function recordSavedMemorySeq(channelId, seq) {
    if (seq == null) return;
    const ch = channelId || state.activeChannelId;
    if (deletedChannelIds.has(ch)) return;
    const key = memoryKey(ch, seq);
    state.savedMemoryKeys.add(key);
    state.savingMemoryKeys.delete(key);
    const room = state.rooms.get(ch);
    if (room) {
      if (!Array.isArray(room.saved_memory_seqs)) room.saved_memory_seqs = [];
      if (!room.saved_memory_seqs.includes(seq)) room.saved_memory_seqs.push(seq);
    }
  }

  function clearMemoryKeysForChannel(channelId) {
    if (!channelId) return;
    const prefix = `${channelId}:`;
    for (const key of [...state.savedMemoryKeys]) {
      if (key.startsWith(prefix)) state.savedMemoryKeys.delete(key);
    }
    for (const key of [...state.savingMemoryKeys]) {
      if (key.startsWith(prefix)) state.savingMemoryKeys.delete(key);
    }
    for (const key of [...state.handedOffIdeKeys.keys()]) {
      if (key.startsWith(prefix)) state.handedOffIdeKeys.delete(key);
    }
    for (const key of [...state.handingOffIdeKeys]) {
      if (key.startsWith(prefix)) state.handingOffIdeKeys.delete(key);
    }
    const room = state.rooms.get(channelId);
    if (room) room.saved_memory_seqs = [];
  }

  function countMessagesAfter(msg) {
    if (msg._live || msg._optimistic || typeof msg.seq !== "number") return 0;
    const at = indexOfMessage(msg);
    if (at < 0) return 0;
    let count = 0;
    for (let i = at + 1; i < state.messages.length; i += 1) {
      if (!state.messages[i]?._optimistic) count += 1;
    }
    return count;
  }

  function hasMessagesAfter(msg) {
    return countMessagesAfter(msg) > 0;
  }

  function prevSeqBefore(msg) {
    const at = indexOfMessage(msg);
    if (at > 0) {
      for (let i = at - 1; i >= 0; i -= 1) {
        if (typeof state.messages[i]?.seq === "number") return state.messages[i].seq;
      }
    }
    return state.hasMore && typeof msg.seq === "number" && msg.seq > 0 ? msg.seq - 1 : 0;
  }

  function isEditingHumanMsg(channelId, seq) {
    return Boolean(
      state.editingHumanMsg
      && state.editingHumanMsg.channelId === channelId
      && state.editingHumanMsg.seq === seq,
    );
  }

  function messageRowKey(msg) {
    if (msg.kind === "ide_work") return [msg.channel_id, msg.seq, activeLocaleCode()].join("|");
    if (msg.kind === "room_result") {
      const members = msg.room_result?.members ?? [];
      return [msg.channel_id, msg.seq, activeLocaleCode(), ...members.map((member) => {
        const bot = state.registry.bots.find((b) => b.id === member.bot_id);
        return [member.bot_id, bot?.name, bot?.appearance?.shape, bot?.appearance?.palette,
          member.state, member.seq, state.indexBySeq.has(member.seq)].join(":");
      })].join("|");
    }
    const facts = rowFacts(msg);
    const ch = msg.channel_id || state.activeChannelId;
    const afterSig = hasMessagesAfter(msg) ? 1 : 0;
    const shape = [ch, msg.seq, msg.kind, facts.first ? 1 : 0, facts.last ? 1 : 0, facts.divider ? 1 : 0, facts.replyTo];
    if (msg.kind === "human") {
      const editingSig = !msg._live && !msg._optimistic && isEditingHumanMsg(ch, msg.seq) ? 1 : 0;
      if (editingSig) {
        return [ch, msg.seq, msg.kind, facts.first ? 1 : 0, facts.divider ? 1 : 0, facts.replyTo, "editing"].join("|");
      }
      const attSig = (msg.attachments || []).map((a) => `${a.stored_rel_path || a.display_path || a.path}:${a.is_image ? 1 : 0}`).join(",");
      return [...shape, msg.text?.length || 0, msg.attachments?.length || 0, attSig, editingSig, afterSig].join("|");
    }
    const sender = state.registry.bots.find((b) => b.id === msg.sender_id);
    const view = delegationView(msg);
    const standing = view?.signature ?? "";
    const started = view && msg.kind === "delegation_plan" ? delegationNotice(msg, view)?.signature ?? "" : "";
    const memorySaved = (msg.kind === "discussion_conclusion" || msg.kind === "delegation_result")
      ? `${isMemorySeqSaved(ch, msg.seq) ? 1 : 0}:${state.savingMemoryKeys.has(memoryKey(ch, msg.seq)) ? 1 : 0}:${state.handedOffIdeKeys.get(memoryKey(ch, msg.seq)) ?? ""}:${state.handingOffIdeKeys.has(memoryKey(ch, msg.seq)) ? 1 : 0}`
      : "";
    const metricsSig = msg.metrics ? `${msg.metrics.duration_ms ?? ""}:${msg.metrics.model ?? ""}:${msg.metrics.warm ? 1 : 0}` : "";
    const errSig = msg.kind === "turn_failed"
      ? `${failureKind(msg) ?? ""}:${msg.trigger_seq ?? ""}:${triedAgain(msg) ? 1 : 0}`
      : "";
    return [...shape, sender?.name || msg.sender_id, sender?.binding?.provider || "default", sender?.appearance?.shape, sender?.appearance?.palette, standing, started, memorySaved, metricsSig, errSig, afterSig].join("|");
  }

  /* A failure's line keeps a fixed reason; what this window heard as it came says it more closely. */
  function failureKind(msg) {
    return state.heardKinds.get(msg.seq) ?? msg.error_kind;
  }

  /* A later line of the same bot for the same message: the failure above it needs no Retry of its own. A try the
   * person stopped answered nothing. */
  function triedAgain(failed) {
    const seq = failed.trigger_seq ?? failed.reply_to_seq ?? null;
    return seq != null && state.messages.some((m) => m.seq > failed.seq && m.sender_id === failed.sender_id && m.reply_to_seq === seq && m.kind !== "turn_stopped");
  }

  function renderMessageRow(node, msg) {
    const facts = rowFacts(msg);
    const mine = msg.kind === "human";
    const note = msg.kind === "system_handoff" || msg.kind === "turn_failed" || msg.kind === "turn_stopped" || msg.kind === "discussion_skip";
    const conclusion = msg.kind === "discussion_conclusion" && !msg._live;
    // A plan the window can read is a card; any other is the chair's words, drawn as a bot's reply is.
    const delegation = delegationView(msg);
    const plan = msg.kind === "delegation_plan" && delegation;
    const resultCard = msg.kind === "delegation_result" && delegation;
    const sender = state.registry.bots.find((b) => b.id === msg.sender_id);
    const provider = !mine ? (sender?.binding?.provider || "default") : "";
    node.className = [
      msg._live ? "bots-live-slot" : "",
      "bots-msg",
      note ? "bots-msg-note" : mine ? "bots-msg-me" : "bots-msg-bot",
      msg.kind === "peer_relay" ? "bots-msg-peer" : "",
      msg._live ? "bots-msg-live" : "",
      facts.first ? "is-first" : "",
      facts.last ? "is-last" : "",
    ].filter(Boolean).join(" ");
    if (provider) node.dataset.provider = provider;
    else delete node.dataset.provider;
    node.setAttribute("aria-label", senderName(msg));
    node.replaceChildren();
    if (facts.divider) node.appendChild(dayDivider(msg.created_at_ms));
    if (msg.kind === "room_result") {
      renderRoomResult(node, msg);
      return;
    }
    if (msg.kind === "ide_work") {
      renderIdeWork(node, msg);
      return;
    }

    const line = document.createElement("div");
    line.className = "bots-msg-line";
    node.appendChild(line);

    if (note) {
      // A hand-off, a stop and a failure are the window's own sentences about a bot, said in the middle of the room.
      const pill = document.createElement("div");
      pill.className = msg.kind === "turn_failed" ? "bots-note bots-note-failed" : "bots-note";
      const name = document.createElement("strong");
      name.textContent = senderName(msg);
      const words = document.createElement("div");
      words.className = "bots-msg-text";
      words.textContent = msg.kind === "system_handoff"
        ? t("bots.handoffNote", "사용자가 직접 제어를 넘겨받았습니다.")
        : msg.kind === "discussion_skip"
          ? t("bots.discussionSkip", "덧붙일 말이 없어 넘어갔어요")
          : msg.kind === "turn_stopped"
            ? t("bots.stoppedNote", "사용자가 중지했습니다. 그때까지 한 일입니다.")
            : turnFailedNote(msg.text, failureKind(msg));
      pill.append(name, words);
      // With no answer to tell it, what the turn had already done is told here.
      const did = workLists(msg.metrics?.work);
      if (did.length) {
        const meta = pill.appendChild(document.createElement("div"));
        meta.className = "bots-msg-meta";
        meta.appendChild(workDetails("", did));
      }
      if (msg.kind === "turn_failed") {
        const retrySeq = msg.trigger_seq ?? msg.reply_to_seq ?? null;
        const actions = document.createElement("div");
        actions.className = "bots-note-actions";
        if (msg.text === "image_unsupported" && sender) {
          const change = document.createElement("button");
          change.type = "button";
          change.className = "bots-btn bots-btn-secondary";
          change.textContent = t("bots.changeConnection", "연결 변경");
          change.addEventListener("click", () => openBotModal(sender, change));
          actions.appendChild(change);
        }
        if (retrySeq != null && failureKind(msg) !== "attachment_retry_reselect" && !triedAgain(msg)) {
          const retryBtn = document.createElement("button");
          retryBtn.type = "button";
          retryBtn.className = "bots-btn bots-btn-secondary";
          retryBtn.textContent = t("bots.retryTurn", "다시 시도");
          retryBtn.disabled = isChannelLocked(msg.channel_id || state.activeChannelId);
          retryBtn.addEventListener("click", (ev) => void retryTurnAction({
            channelId: msg.channel_id || state.activeChannelId,
            botId: msg.sender_id,
            triggerSeq: retrySeq,
          }, ev));
          actions.appendChild(retryBtn);
        }
        if (failureKind(msg) === "auth_required") {
          const authBtn = document.createElement("button");
          authBtn.type = "button";
          authBtn.className = "bots-btn bots-btn-you";
          authBtn.textContent = t("bots.openAccountSettings", "계정 설정 열기");
          authBtn.addEventListener("click", () => void invokeCmd("open_ide_accounts_settings"));
          actions.appendChild(authBtn);
        }
        if (actions.childElementCount > 0) pill.appendChild(actions);
      }
      line.appendChild(pill);
      return;
    }

    if (!mine) {
      tintByAvatar(node, sender?.appearance);
      const face = document.createElement("div");
      face.className = "bots-msg-avatar";
      if (facts.first) {
        // A new turn belongs to the live bubble, never to this bot's earlier replies.
        face.appendChild(roomAvatar(sender, msg._live && sender ? faceMood(sender) : "responded"));
      }
      line.appendChild(face);
    }

    const col = document.createElement("div");
    col.className = "bots-msg-col";
    line.appendChild(col);

    if (!mine && facts.first) {
      const who = document.createElement("div");
      who.className = "bots-msg-who";
      const name = document.createElement("strong");
      name.textContent = senderName(msg);
      if (msg._live && msg._livePrimary !== false) name.id = "live-stream-sender";
      who.appendChild(name);
      if (msg.kind === "delegation_waiting") {
        const badge = document.createElement("span");
        badge.className = "bots-pill bots-pill-you";
        badge.textContent = t("bots.delegationWaitingPerson", "사람을 기다림");
        who.appendChild(badge);
      }
      col.appendChild(who);
    }
    const reaction = reactionLabel(msg.kind);
    if (facts.replyTo || reaction) {
      const heading = col.querySelector(".bots-msg-who") ?? col;
      if (reaction) {
        const label = document.createElement("span");
        label.className = "bots-reaction";
        label.textContent = reaction;
        heading.appendChild(label);
      }
      if (facts.replyTo) {
        heading.appendChild(messageLink(msg.channel_id, msg.reply_to_seq,
          t("bots.replyTo", "↩ {{name}}에게", { name: facts.replyTo })));
      }
    }

    const msgChannelId = msg.channel_id || state.activeChannelId;
    const editingThisHuman = mine && !msg._live && !msg._optimistic && typeof msg.seq === "number" && isEditingHumanMsg(msgChannelId, msg.seq);

    if (editingThisHuman) {
      const edit = state.editingHumanMsg;
      const editBox = document.createElement("div");
      editBox.className = "bots-msg-edit-box";
      const editInput = document.createElement("textarea");
      editInput.className = "bots-textarea bots-msg-edit-input";
      editInput.rows = 2;
      editInput.value = edit.text;
      editInput.addEventListener("input", () => { edit.text = editInput.value; });
      editInput.setAttribute("aria-label", t("bots.msgEditInputAria", "메시지 수정"));
      const editActions = document.createElement("div");
      editActions.className = "bots-msg-edit-actions";
      const cancelEditBtn = document.createElement("button");
      cancelEditBtn.type = "button";
      cancelEditBtn.className = "bots-btn bots-btn-ghost bots-msg-edit-cancel";
      cancelEditBtn.textContent = t("bots.cancel", "취소");
      const rewindSendBtn = document.createElement("button");
      rewindSendBtn.type = "button";
      rewindSendBtn.className = "bots-btn bots-btn-secondary bots-msg-edit-rewind-send";
      rewindSendBtn.textContent = t("bots.editRewindAndSend", "이 방에서 되감고 다시 보내기");
      const forkSendBtn = document.createElement("button");
      forkSendBtn.type = "button";
      forkSendBtn.className = "bots-btn bots-btn-primary bots-msg-edit-fork-send";
      forkSendBtn.textContent = t("bots.editForkAndSend", "새 방으로 분기해 보내기");
      const prevSeq = prevSeqBefore(msg);
      const sync = () => {
        for (const field of editBox.querySelectorAll("textarea, button")) field.disabled = Boolean(edit.pending);
        editBox.setAttribute("aria-busy", String(Boolean(edit.pending)));
      };
      for (const button of [forkSendBtn, rewindSendBtn]) {
        button.addEventListener("click", async (ev) => {
          if (!edit.text.trim()) return editInput.focus();
          if (edit.pending || edit !== state.editingHumanMsg || isChannelLocked(msgChannelId)) return;
          edit.pending = true;
          sync();
          try {
            await editAndSend(edit, prevSeq, button === forkSendBtn, ev);
          } finally {
            edit.pending = false;
            sync();
          }
        });
      }
      cancelEditBtn.addEventListener("click", () => {
        state.editingHumanMsg = null;
        vlist.refreshNow();
      });
      editBox.appendChild(editInput);
      if (edit.attachments.length) {
        const files = buildMessageAttachments(edit.attachments, msgChannelId);
        const replace = document.createElement("button");
        replace.type = "button";
        replace.className = "bots-btn bots-btn-secondary";
        replace.textContent = t("bots.reattachFiles", "파일 다시 첨부");
        replace.addEventListener("click", async (ev) => {
          if (edit.pending || state.editingHumanMsg !== edit) return;
          edit.pending = true;
          sync();
          try {
            const picked = await invokePerson("bots_pick_context_files", { channel_id: msgChannelId }, ev);
            if (edit !== state.editingHumanMsg || !picked?.length) return;
            edit.attachments = picked;
            files.replaceChildren(...picked.map((att) => buildAttachmentChip(att, { channelId: msgChannelId })));
            dom.compileInfo.textContent = "";
          } catch (err) {
            if (edit === state.editingHumanMsg) dom.compileInfo.textContent = plainError(err);
          } finally {
            edit.pending = false;
            sync();
          }
        });
        editBox.appendChild(files);
        editActions.appendChild(replace);
      }
      editActions.append(cancelEditBtn, rewindSendBtn, forkSendBtn);
      editBox.appendChild(editActions);
      sync();
      col.appendChild(editBox);
      return;
    }

    const row = document.createElement("div");
    row.className = "bots-msg-row";
    if (provider) row.dataset.provider = provider;
    const bubble = document.createElement("div");
    bubble.className = mine ? "bots-bubble bots-bubble-me" : "bots-bubble bots-bubble-bot";
    if (provider) bubble.dataset.provider = provider;
    if (conclusion) bubble.classList.add("bots-conclusion");
    if (plan) bubble.classList.add("bots-delegation");
    if (resultCard) bubble.classList.add("bots-result");
    if (msg._live && msg.text) bubble.classList.add("is-streaming");
    if (mine && Array.isArray(msg.attachments) && msg.attachments.length) {
      bubble.appendChild(buildMessageAttachments(msg.attachments, msgChannelId));
    }
    const words = document.createElement("div");
    words.className = "bots-msg-text";
    if (msg._live && msg._livePrimary !== false) words.id = "live-stream-text";
    if (mine) {
      words.textContent = msg.text;
    } else if (msg._live && !msg.text) {
      // The turn is on and has said nothing yet.
      bubble.classList.add("is-waiting");
      const label = document.createElement("span");
      label.className = "sr-only";
      label.textContent = t("bots.writingNamed", "{{name}} 쓰는 중…", { name: senderName(msg) });
      words.appendChild(label);
    } else if (conclusion) {
      renderConclusionCells(words, msg);
    } else if (plan) {
      renderDelegationCard(words, plan);
    } else if (resultCard) {
      renderResultCells(words, msg, resultCard);
    } else {
      // What a bot wrote is read as markdown. The person's own words stand as typed.
      words.classList.add("bots-md");
      window.BOTS_MARKDOWN.render(words, msg.text, markdownWords());
    }
    bubble.appendChild(words);
    if (msg._live) bubble.appendChild(liveLine(msg));
    row.appendChild(bubble);
    if (facts.last && !msg._live) {
      const time = document.createElement("time");
      time.className = "bots-msg-time";
      const at = new Date(msg.created_at_ms);
      if (!Number.isNaN(at.getTime())) time.dateTime = at.toISOString();
      time.textContent = formatTime("clock", msg.created_at_ms);
      row.appendChild(time);
    }
    col.appendChild(row);
    const hasMetrics = !msg._live && !mine && msg.metrics && (msg.metrics.duration_ms != null || msg.metrics.model);
    const canRegen = !msg._live && msg.kind === "bot" && msg.reply_to_seq != null;
    const meta = hasMetrics || canRegen ? document.createElement("div") : null;
    if (meta) {
      meta.className = "bots-msg-meta";
      if (hasMetrics) {
        const metrics = document.createElement("span");
        metrics.className = "bots-msg-metrics";
        const took = Number.isFinite(msg.metrics.duration_ms)
          ? spentWords(Math.round(msg.metrics.duration_ms / (SECOND_MS / 10)) / 10) : "";
        metrics.textContent = took;
        const diagnostics = msg.metrics.model ? [msg.metrics.model] : [];
        if (msg.metrics.warm === true) diagnostics.push(t("bots.metricsWarm", "빠른 연결"));
        if (msg.metrics.input_tokens != null || msg.metrics.output_tokens != null) {
          const input = Number(msg.metrics.input_tokens ?? 0).toLocaleString();
          const output = Number(msg.metrics.output_tokens ?? 0).toLocaleString();
          const cached = Number(msg.metrics.cached_tokens ?? 0);
          diagnostics.push(cached > 0
            ? t("bots.metricsTokensCachedTooltip", "입력 {{input}} · 출력 {{output}} · 캐시 {{cached}} 토큰", { input, output, cached: cached.toLocaleString() })
            : t("bots.metricsTokensTooltip", "입력 {{input}} · 출력 {{output}} 토큰", { input, output }));
        }
        const did = workLists(msg.metrics.work);
        meta.appendChild(diagnostics.length || did.length ? workDetails(metrics, did, diagnostics.join(" · ")) : metrics);
      }
      if (canRegen) {
        const regen = document.createElement("button");
        regen.type = "button";
        regen.className = "bots-msg-retry-btn";
        const label = t("bots.regenerateReply", "다시 생성");
        regen.setAttribute("aria-label", label);
        regen.title = label;
        regen.appendChild(refreshSvg());
        regen.addEventListener("click", (ev) => void retryTurnAction({
          channelId: msg.channel_id || state.activeChannelId,
          botId: msg.sender_id,
          triggerSeq: msg.reply_to_seq,
        }, ev));
        meta.appendChild(regen);
      }
      col.appendChild(meta);
    }
    const canShowActions = !msg._live
      && !msg._optimistic
      && typeof msg.seq === "number"
      && (reaction || ["human", "bot", "discussion_conclusion", "delegation_result", "peer_relay"].includes(msg.kind));
    if (canShowActions) {
      const locked = isChannelLocked(msgChannelId);
      const trailingCount = countMessagesAfter(msg);
      const actions = document.createElement("div");
      actions.className = "bots-msg-actions";
      const forkBtn = document.createElement("button");
      forkBtn.type = "button";
      forkBtn.className = "bots-msg-action-btn bots-msg-fork-btn";
      forkBtn.textContent = t("bots.msgForkBtn", "분기");
      forkBtn.title = t("bots.msgForkTitle", "이 시점까지 새 방으로 분기");
      forkBtn.addEventListener("click", (ev) => void forkChannelAt(msgChannelId, msg.seq, ev));
      actions.appendChild(forkBtn);
      if (trailingCount > 0) {
        const rewindBtn = document.createElement("button");
        rewindBtn.type = "button";
        rewindBtn.className = "bots-msg-action-btn bots-msg-rewind-btn";
        rewindBtn.textContent = t("bots.msgRewindBtn", "되감기");
        rewindBtn.title = t("bots.msgRewindTitle", "이 메시지 뒤를 지우고 여기로 되감기");
        rewindBtn.disabled = locked;
        rewindBtn.addEventListener("click", () => openRewindPanel(msgChannelId, msg.seq, trailingCount));
        actions.appendChild(rewindBtn);
      }
      if (mine) {
        const editBtn = document.createElement("button");
        editBtn.type = "button";
        editBtn.className = "bots-msg-action-btn bots-msg-edit-btn";
        editBtn.textContent = t("bots.msgEditResendBtn", "수정 후 재전송");
        editBtn.title = t("bots.msgEditResendTitle", "이 메시지를 수정해서 다시 보내기");
        editBtn.disabled = locked;
        editBtn.addEventListener("click", () => {
          if (isChannelLocked(msgChannelId)) return;
          state.editingHumanMsg = { channelId: msgChannelId, seq: msg.seq, text: msg.text ?? "", attachments: msg.attachments ?? [] };
          vlist.refreshNow();
          node.querySelector(".bots-msg-edit-input")?.focus();
        });
        actions.appendChild(editBtn);
      }
      if (mine) line.insertBefore(actions, col);
      else (meta ?? col).appendChild(actions);
    }
    const notice = plan && delegationNotice(msg, plan);
    if (notice) node.appendChild(renderDelegationNotice(notice));
  }

  // A chair's unlabelled words belong in the first cell. Only the labels of this card start a new cell.
  function parseCardSections(text, parts) {
    let at = Object.keys(parts)[0];
    for (const line of String(text ?? "").split("\n")) {
      const label = /^[-*#>\s]*(?:__)?([a-z]+)(?:\*\*|__)?\s*[:：]\s*(?:\*\*|__)?(.*)$/i.exec(line);
      if (label && Object.hasOwn(parts, label[1].toLowerCase())) {
        at = label[1].toLowerCase();
        parts[at] = parts[at] ? `${parts[at]}\n${label[2]}` : label[2];
      } else {
        parts[at] = parts[at] || line.trim() ? `${parts[at]}\n${line}` : parts[at];
      }
    }
    // NEXT on its own line keeps the first step's indent. Inline steps start at the label's base.
    for (const key of Object.keys(parts)) {
      parts[key] = key === "next" ? parts[key].replace(/^(?:[^\S\n]*\n)+/, "").trimEnd() : parts[key].trim();
    }
    return parts;
  }

  // chosen, not measured: caps one-click memory saves to a single conclusion card's concise bullets
  const MAX_MEMORY_PROPOSAL_ITEMS = 6;
  const ITEM_MARKER = /^(?:[-*•]+|\d+[.)])\s+/;
  const EMPTY_ITEM = /^(?:none|없음|nada|ninguno|ninguna|なし|无|無|-|—|–)\.?$/i;

  function extractMemoryItems(...blocks) {
    const items = [];
    const seen = new Set();
    for (const block of blocks) {
      for (const raw of String(block ?? "").split("\n")) {
        const cleaned = raw.trim().replace(ITEM_MARKER, "").trim();
        if (!cleaned || EMPTY_ITEM.test(cleaned)) continue;
        if (seen.has(cleaned)) continue;
        seen.add(cleaned);
        items.push(cleaned);
        if (items.length >= MAX_MEMORY_PROPOSAL_ITEMS) return items;
      }
    }
    return items;
  }

  // Each top-level step is a separate check, even when repeated. Keep wrapped lines and substeps with it.
  function extractHandoffItems(block) {
    if (!block) return [];
    const items = [];
    const baseIndent = block.length - block.trimStart().length;
    let listed = false;
    let blanks = "";
    for (const line of block.split("\n")) {
      const content = line.trimStart();
      if (!content) {
        blanks += `\n${line}`;
        continue;
      }
      const indent = line.length - content.length;
      if (indent === baseIndent && ITEM_MARKER.test(content)) {
        listed = true;
        items.push(content.replace(ITEM_MARKER, ""));
      } else if (items.length && (listed || indent > baseIndent)) {
        items[items.length - 1] += `${blanks}\n${line}`;
      } else {
        items.push(content);
      }
      blanks = "";
    }
    return items.length === 1 && EMPTY_ITEM.test(items[0]) ? [] : items;
  }

  // Only remove our own text when leaving the room or starting another send.
  const ideHandoffNotice = document.createTextNode("");
  function showIdeHandoffNotice(channelId, text) {
    if (state.activeChannelId !== channelId) return;
    ideHandoffNotice.data = text;
    dom.compileInfo.replaceChildren(ideHandoffNotice);
  }

  function extractVaultRefsFromText(text) {
    return [...new Set(Array.from(String(text || "").matchAll(/\[\[([^\]]+)\]\]/g), (m) => m[1].trim()).filter(Boolean))];
  }

  function walkReplyChainUntilHuman(startMsg, channelId = startMsg?.channel_id || state.activeChannelId, onMessage = null) {
    if (!startMsg) return null;
    const visited = new Set();
    if (startMsg.seq != null) visited.add(startMsg.seq);
    let cur = startMsg;
    while (cur) {
      if (channelId && cur.channel_id && cur.channel_id !== channelId) break;
      if (onMessage) onMessage(cur);
      if (cur.kind === "human") return cur;
      if (cur.reply_to_seq == null || visited.has(cur.reply_to_seq)) break;
      visited.add(cur.reply_to_seq);
      const parentIdx = state.indexBySeq.get(cur.reply_to_seq);
      if (parentIdx == null) break;
      cur = state.messages[parentIdx];
    }
    return null;
  }

  function collectChannelVaultRefs(msg) {
    const refs = new Set();
    walkReplyChainUntilHuman(msg, msg?.channel_id || state.activeChannelId, (item) => {
      for (const ref of extractVaultRefsFromText(item.text)) refs.add(ref);
    });
    return [...refs];
  }

  function findHumanMessageTextForSeq(channelId, startSeq) {
    if (!channelId || startSeq == null || state.activeChannelId !== channelId) return null;
    const startIdx = state.indexBySeq.get(startSeq);
    if (startIdx == null) return null;
    const human = walkReplyChainUntilHuman(state.messages[startIdx], channelId);
    return typeof human?.text === "string" && human.text !== "" ? human.text : null;
  }

  function resolveOriginalHumanText(channelId, triggerSeq) {
    if (!channelId || triggerSeq == null) return null;
    const indexed = findHumanMessageTextForSeq(channelId, triggerSeq);
    if (indexed != null) return indexed;
    const failure = state.failedTurnsByChannel.get(channelId);
    if (failure && failure.channelId === channelId && failure.triggerSeq === triggerSeq
      && typeof failure.originalText === "string" && failure.originalText !== "") {
      return failure.originalText;
    }
    return null;
  }

  function buildMemoryProposalBar(msg, items, handoffSpec = null) {
    if (msg?.seq == null || (!items.length && !handoffSpec)) return null;
    const channelId = msg.channel_id || state.activeChannelId;
    const key = memoryKey(channelId, msg.seq);
    const bar = document.createElement("div");
    bar.className = "bots-memory-proposal-bar";
    if (items.length) {
      const targetBotId = msg.sender_id;
      const target = state.registry.bots.find((bot) => bot.id === targetBotId);
      const bot = target ? recipientName(target) : targetBotId;
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "bots-btn bots-btn-secondary bots-btn-memory-save";
      const saved = isMemorySeqSaved(channelId, msg.seq);
      const saving = state.savingMemoryKeys.has(key);
      btn.disabled = saved || saving || !target;
      if (saved) {
        btn.dataset.saved = "true";
        btn.textContent = t("bots.addedToMemory", "{{bot}} 기억에 저장됨", { bot });
      } else {
        btn.textContent = t("bots.addToMemory", "{{bot}} 기억에 추가", { bot });
      }
      if (saving) btn.setAttribute("aria-busy", "true");
      btn.addEventListener("click", async (ev) => {
        if (!target || isMemorySeqSaved(channelId, msg.seq) || state.savingMemoryKeys.has(key)) return;
        if (docDrafts.get(targetBotId)?.memory != null || savingDocs.has(targetBotId)) {
          dom.compileInfo.textContent = t("bots.saveMemoryFirst", "{{bot}}의 편집 중인 기억을 먼저 저장하세요.", { bot });
          return;
        }
        state.savingMemoryKeys.add(key);
        savingDocs.add(targetBotId);
        syncDocControls();
        vlist.refreshNow();
        try {
          const docs = await invokePerson("bots_append_memory", {
            bot_id: targetBotId,
            channel_id: channelId,
            heading: state.memoryHeadings[1],
            items,
            source_seq: msg.seq,
          }, ev);
          recordSavedMemorySeq(channelId, msg.seq);
          if (docs?.bot_id === targetBotId) syncInspectorDocs(docs);
          if (state.activeChannelId === channelId) dom.compileInfo.textContent = "";
        } catch (err) {
          if (state.activeChannelId === channelId) dom.compileInfo.textContent = plainError(err, { bot });
        } finally {
          state.savingMemoryKeys.delete(key);
          savingDocs.delete(targetBotId);
          syncDocControls();
          vlist.refreshNow();
        }
      });
      bar.appendChild(btn);
    }
    if (handoffSpec) {
      if (state.roomModes.length) {
        const note = document.createElement("button");
        note.type = "button";
        note.className = "bots-btn bots-btn-secondary bots-room-memory-draft";
        note.textContent = t("bots.reviewRoomNote", "공동 기억에 추가…");
        note.addEventListener("click", () => {
          if (state.activeChannelId !== channelId) return;
          openRoomModal(channelId, note);
          dom.roomNotes.open = true;
          const start = dom.roomMemory.value.length;
          const addition = [handoffSpec.conclusion, ...handoffSpec.nextItems].filter(Boolean).join("\n");
          dom.roomMemory.setRangeText((start ? "\n\n" : "") + addition, start, start, "select");
          syncRoomPreferences();
          dom.roomMemory.focus();
        });
        bar.appendChild(note);
      }
      if (handoffSpec.nextItems.length) {
        const steps = document.createElement("details");
        steps.className = "bots-disclosure bots-next-steps";
        const summary = document.createElement("summary");
        summary.textContent = t("bots.nextToDraft", "다음 할 일을 입력란에 추가");
        steps.appendChild(summary);
        for (const item of handoffSpec.nextItems) {
          const step = document.createElement("button");
          step.type = "button";
          step.className = "bots-btn bots-btn-ghost";
          step.textContent = item;
          step.addEventListener("click", () => {
            if (channelId !== state.activeChannelId) return;
            const input = dom.composerInput;
            const end = input.value.length;
            input.setRangeText((end && !input.value.endsWith("\n") ? "\n" : "") + item, end, end, "end");
            steps.open = false;
            input.focus();
            syncComposerTarget();
          });
          steps.appendChild(step);
        }
        bar.appendChild(steps);
      }
      const handoffBtn = document.createElement("button");
      handoffBtn.type = "button";
      handoffBtn.className = "bots-btn bots-btn-secondary bots-btn-ide-handoff";
      const handoffMode = state.handedOffIdeKeys.get(key) ?? null;
      const handedOff = handoffMode !== null;
      const canResend = handoffMode === "ide_draft";
      const handingOff = state.handingOffIdeKeys.has(key);
      handoffBtn.disabled = handingOff || (handedOff && !canResend);
      if (handedOff) {
        handoffBtn.dataset.handedOff = "true";
        handoffBtn.textContent = t("bots.handedOffToIde", "IDE 초안 다시 보내기");
      } else {
        handoffBtn.textContent = t("bots.handoffToIde", "IDE에 초안 보내기");
      }
      if (handingOff) handoffBtn.setAttribute("aria-busy", "true");
      handoffBtn.addEventListener("click", async (ev) => {
        const currentMode = state.handedOffIdeKeys.get(key);
        if (state.handingOffIdeKeys.has(key) || (currentMode != null && currentMode !== "ide_draft")) return;
        state.handingOffIdeKeys.add(key);
        vlist.refreshNow();
        try {
          const out = await invokePerson("bots_handoff_to_ide", {
            channel_id: channelId,
            source_seq: msg.seq,
            title: handoffSpec.title,
            conclusion: handoffSpec.conclusion,
            next_items: handoffSpec.nextItems,
            vault_notes: collectChannelVaultRefs(msg),
          }, ev);
          state.handedOffIdeKeys.set(key, out?.mode ?? "ide_draft");
          showIdeHandoffNotice(channelId, t("bots.handedOffToIdeNotice", "초안 요청을 보냈습니다. IDE에서 확인하세요: {{title}}", {
            title: out?.title || handoffSpec.title,
          }));
        } catch (err) {
          showIdeHandoffNotice(channelId, plainError(err));
        } finally {
          state.handingOffIdeKeys.delete(key);
          vlist.refreshNow();
        }
      });
      bar.appendChild(handoffBtn);
    }
    return bar;
  }

  /* The conclusion card: two cells, what the room concluded (and, only when someone still disagrees, one line of
   * it) and what to do next. */
  function renderConclusionCells(host, msg) {
    const parts = parseCardSections(typeof msg === "string" ? msg : msg?.text, { conclusion: "", dissent: "", next: "" });
    const cell = (heading, body, extra) => {
      const box = document.createElement("section");
      box.className = "bots-conclusion-cell";
      const title = document.createElement("h3");
      title.className = "bots-conclusion-title";
      title.textContent = heading;
      const words = document.createElement("div");
      words.className = "bots-msg-text bots-md";
      window.BOTS_MARKDOWN.render(words, body || "—", markdownWords());
      box.append(title, words);
      if (extra) box.appendChild(extra);
      return box;
    };
    let dissent = null;
    if (parts.dissent) {
      dissent = document.createElement("p");
      dissent.className = "bots-conclusion-dissent";
      const label = document.createElement("strong");
      label.textContent = t("bots.conclusionDissent", "남은 이견");
      dissent.append(label, ` ${parts.dissent}`);
    }
    const items = extractMemoryItems(parts.conclusion, parts.next);
    const chId = typeof msg === "object" && msg ? (msg.channel_id || state.activeChannelId) : state.activeChannelId;
    const handoffSpec = typeof msg === "object" && msg ? {
      title: activeChannelInfo(chId)?.topic?.trim() || channelLabel(chId),
      conclusion: [parts.conclusion, parts.dissent && `${t("bots.conclusionDissent", "남은 이견")}: ${parts.dissent}`].filter(Boolean).join("\n\n"),
      nextItems: extractHandoffItems(parts.next),
    } : null;
    const proposalBar = typeof msg === "object" && msg ? buildMemoryProposalBar(msg, items, handoffSpec) : null;
    host.className = "bots-conclusion-cells";
    host.replaceChildren(...[
      cell(t("bots.conclusionLabel", "결론"), parts.conclusion, dissent),
      cell(t("bots.conclusionNext", "다음에 할 일"), parts.next),
      proposalBar,
    ].filter(Boolean));
  }

  /* ---- A room's delegation: the chair's plan, how each member stands, and the result card ---- */

  /* Only Rust reads the chair's words. Without a complete card, show the original message. */
  function confirmedDelegationPlan(plan) {
    if (typeof plan?.lead !== "string" || typeof plan.tail !== "string" || !Array.isArray(plan.shares)) return null;
    const ids = new Set();
    for (const share of plan.shares) {
      if (typeof share?.id !== "string" || !share.id.trim() || typeof share.skipped !== "boolean" || typeof share.text !== "string") return null;
      if (!share.skipped && !share.text.trim()) return null;
      const id = share.id.toLowerCase();
      if (ids.has(id)) return null;
      ids.add(id);
    }
    return plan.shares.some((share) => !share.skipped) ? plan : null;
  }

  /* The plan at the end of the room that has no result card yet and no message of the person's after it: the
   * delegation that is open, if any. */
  function openDelegationPlan() {
    for (let at = state.messages.length - 1; at >= 0; at -= 1) {
      const line = state.messages[at];
      if (line.kind === "human" || line.kind === "delegation_result") return null;
      if (line.kind === "delegation_plan") return line;
    }
    return null;
  }

  function approvalForShare(card, plan, share) {
    return card.status === "pending" && card.trigger_seq != null && card.trigger_seq === plan.seq
      && card.channel_id === plan.channel_id && !share.skipped && card.bot_id === share.id.toLowerCase();
  }

  /* How a delegation stands, read from what the room holds: each member's reply to the plan says whether it is done,
   * waiting on the person or did not run; a member with no reply is working (its turn is on), waiting on a card of the
   * person's, still to come, or — when nothing runs any more — stopped. Nothing here is kept: it is read again from the
   * room's lines whenever a row is drawn. */
  function delegationView(msg) {
    if (msg._live || (msg.kind !== "delegation_plan" && msg.kind !== "delegation_result")) return null;
    const planMsg = msg.kind === "delegation_plan" ? msg : state.messages[state.indexBySeq.get(msg.reply_to_seq)];
    if (planMsg?.kind !== "delegation_plan" || planMsg.channel_id !== msg.channel_id || planMsg.sender_id !== msg.sender_id) return null;
    const plan = confirmedDelegationPlan(planMsg.delegation_plan);
    if (!plan) return null;
    const channelId = planMsg.channel_id ?? state.activeChannelId;
    const replies = new Map();
    let result = null;
    for (let at = indexOfMessage(planMsg) + 1; at > 0 && at < state.messages.length; at += 1) {
      const line = state.messages[at];
      if (line.kind === "human") break;
      if (line.reply_to_seq !== planMsg.seq) continue;
      if (line.kind === "delegation_result") result = line;
      else replies.set(line.sender_id, line);
    }
    const bots = new Map(state.registry.bots.map((bot) => [bot.id.toLowerCase(), bot]));
    const memberBot = (share) => bots.get(share.id.toLowerCase());
    const turnOn = (bot) => isBotRunningInChannel(bot, channelId);
    const live = !result && (isChannelLocked(channelId) || plan.shares.some((share) => turnOn(memberBot(share))));
    const members = plan.shares.map((share) => {
      const bot = memberBot(share);
      const base = { ...share, bot, name: bot ? recipientName(bot) : share.id };
      if (share.skipped) return { ...base, state: "skipped" };
      const reply = replies.get(bot?.id ?? share.id);
      if (reply) {
        const done = reply.kind === "bot" || reply.kind === "peer_relay";
        const waiting = reply.kind === "delegation_waiting" || reply.kind === "system_handoff";
        return { ...base, state: done ? "done" : waiting ? "waiting_person" : reply.kind === "turn_stopped" ? "stopped" : "failed" };
      }
      if (bot && state.approvals.some((card) => approvalForShare(card, planMsg, share))) {
        return { ...base, state: "waiting_person" };
      }
      if (bot && isBusyMood(botMood(bot)) && turnOn(bot)) return { ...base, state: "working" };
      // The chair closed without hearing from it: that share did not run. With nothing running any more, it never will.
      if (result) return { ...base, state: "failed" };
      return { ...base, state: live ? "waiting" : "stopped" };
    });
    const total = members.filter((member) => !member.skipped).length;
    const done = members.filter((member) => member.state === "done").length;
    const phase = result ? "closed" : live ? "live" : "stopped";
    return {
      lead: plan.lead,
      tail: plan.tail,
      members,
      total,
      done,
      phase,
      signature: [phase, ...members.map((member) => `${member.id}:${member.state}`), document.documentElement.lang].join(","),
    };
  }

  /* A standing is a word and a shape, never a colour alone. */
  function delegationWords(standing) {
    switch (standing) {
      case "answered": return { glyph: "✓", word: t("bots.mentionMoodResponded", "응답 완료") };
      case "passed": return { glyph: "–", word: t("bots.roomPassed", "발언 넘김") };
      case "handed_off": return { glyph: "↗", word: t("bots.takeControl", "직접 제어") };
      case "working": return { glyph: "◐", word: t("bots.delegationWorking", "하는 중") };
      case "done": return { glyph: "✓", word: t("bots.delegationDone", "끝") };
      case "waiting_person": return { glyph: "●", word: t("bots.delegationWaitingPerson", "사람을 기다림") };
      case "skipped": return { glyph: "–", word: t("bots.delegationSkipped", "빠짐") };
      case "failed": return { glyph: "✕", word: t("bots.delegationFailed", "실패") };
      case "stopped": return { glyph: "■", word: t("bots.delegationStopped", "멈춤") };
      default: return { glyph: "○", word: t("bots.delegationWaiting", "기다림") };
    }
  }

  const DELEGATION_ORDER_REASONS = ["dependent", "isolation", "capacity", "account"];

  /* Keeps what the runtime says while it runs a plan — a member's turn really began (`delegation_started`), or the
   * shares take turns and why (`delegation_ordered`) — and answers whether anything changed. Neither is a message:
   * nothing here is saved, counted or sent. In the room on screen it is taken only for the plan that is open there
   * and, for a start, only for a member that plan gave a share; for another room it waits until that room's plan is
   * read. Told twice, it is kept once, with the time it was first told. */
  function recordDelegationNotice(ev) {
    const seq = ev.trigger_seq;
    const start = ev.kind === "delegation_started";
    const botId = typeof ev.bot_id === "string" ? ev.bot_id.toLowerCase() : "";
    if (!state.channels.includes(ev.channel_id) || !Number.isInteger(seq) || (start && !botId)) return false;
    if (ev.channel_id === state.activeChannelId && transcriptStatus === "ready") {
      const open = openDelegationPlan();
      const plan = open?.seq === seq ? confirmedDelegationPlan(open.delegation_plan) : null;
      if (!plan || (start && !plan.shares.some((share) => !share.skipped && share.id.toLowerCase() === botId))) return false;
    }
    let room = state.delegationNotices.get(ev.channel_id);
    if (!room) state.delegationNotices.set(ev.channel_id, (room = new Map()));
    let told = room.get(seq);
    if (!told) room.set(seq, (told = { ordered: null, started: new Map() }));
    if (start) {
      if (told.started.has(botId)) return false;
      told.started.set(botId, Number.isFinite(ev.started_at_ms) ? ev.started_at_ms : null);
      return true;
    }
    // An empty reason would give the row the same signature as no notice at all.
    const reason = DELEGATION_ORDER_REASONS.includes(ev.delegation_reason) ? ev.delegation_reason : "other";
    if (told.ordered === reason) return false;
    told.ordered = reason;
    return true;
  }

  /* What was kept for a plan, read against the confirmed plan each time its row is drawn: the members whose turns
   * began, in the order they began, and why the shares take turns. A share that was left out, or a bot the plan does
   * not name, gets no line. */
  function delegationNotice(planMsg, view) {
    const told = state.delegationNotices.get(planMsg.channel_id ?? state.activeChannelId)?.get(planMsg.seq);
    if (!told) return null;
    const started = [];
    for (const [id, at] of told.started) {
      const member = view.members.find((candidate) => !candidate.skipped && candidate.id.toLowerCase() === id);
      if (member) started.push({ member, at });
    }
    if (told.ordered === null && !started.length) return null;
    return {
      ordered: told.ordered,
      started,
      signature: [told.ordered, ...started.map(({ member, at }) =>
        [member.id, at, member.name, member.bot?.appearance?.shape, member.bot?.appearance?.palette].join(":"))].join(","),
    };
  }

  /* Why some shares wait for others. Each sentence holds whether every share takes a turn or one group ran together
   * first and only the rest follow in turn, and names its cause as widely as the runtime's reason is. */
  function delegationOrderWords(reason) {
    switch (reason) {
      case "dependent": return t("bots.delegationOrderedDependent", "서로 이어질 수 있는 작업은 차례로 진행합니다");
      case "isolation": return t("bots.delegationOrderedIsolation", "이 작업들은 함께 실행할 수 없습니다. 읽기 전용으로 가능한 작업만 차례로 진행합니다");
      case "capacity": return t("bots.delegationOrderedCapacity", "실행 자리나 봇이 비어 있지 않아 함께 실행할 수 없는 작업은 차례로 진행합니다");
      case "account": return t("bots.delegationOrderedAccount", "계정 설정상 함께 실행할 수 없는 작업은 차례로 진행합니다");
      default: return t("bots.delegationOrdered", "함께 실행할 수 없는 작업은 차례로 진행합니다");
    }
  }

  /* Under the chair's card and outside its bubble: why the shares take turns, then one line for each member whose turn
   * began — its face, its name, the share it took on and the time. These are the window's lines for the bots, not
   * replies of their models, and every word is set as text. */
  function renderDelegationNotice(notice) {
    const box = document.createElement("div");
    box.className = "bots-delegation-starts";
    if (notice.ordered !== null) {
      const order = document.createElement("p");
      order.className = "bots-delegation-order";
      order.textContent = delegationOrderWords(notice.ordered);
      box.appendChild(order);
    }
    if (!notice.started.length) return box;
    const list = document.createElement("ul");
    list.setAttribute("aria-label", t("bots.delegationStartsLabel", "착수 알림"));
    for (const { member, at } of notice.started) {
      const line = document.createElement("li");
      line.className = "bots-delegation-start";
      tintByAvatar(line, member.bot?.appearance);
      const words = document.createElement("p");
      const name = document.createElement("strong");
      name.textContent = member.name;
      words.append(name, " ", t("bots.delegationStartLine", "저는 이 일을 맡겠습니다: {{task}}", { task: member.text }));
      const when = new Date(at ?? NaN);
      if (!Number.isNaN(when.getTime())) {
        const time = document.createElement("time");
        time.dateTime = when.toISOString();
        time.textContent = formatTime("clock", at);
        words.append(" ", time);
      }
      line.append(roomAvatar(member.bot, "responded"), words);
      list.appendChild(line);
    }
    box.appendChild(list);
    return box;
  }

  function delegationBadge(member) {
    const { glyph, word } = delegationWords(member.state);
    const badge = document.createElement("span");
    badge.className = "bots-delegation-badge";
    badge.dataset.state = member.state;
    const shape = document.createElement("span");
    shape.className = "bots-delegation-glyph";
    shape.setAttribute("aria-hidden", "true");
    shape.textContent = glyph;
    const name = document.createElement("span");
    name.textContent = word;
    badge.append(shape, name);
    return badge;
  }

  // Compare the saved replies in roster order, even after the room is edited.
  // A response from another message, room or bot never fills a missing cell.
  function renderRoomResult(node, msg) {
    const result = msg.room_result;
    const members = result?.members ?? [];
    node.className = "bots-msg bots-room-result";
    const title = modeWords(result?.mode)[0];
    node.setAttribute("aria-label", title);
    if (!members.length) {
      node.append(t("bots.noRoomResult", "응답 기록을 불러올 수 없습니다."));
      return;
    }
    const details = document.createElement("details");
    const summary = document.createElement("summary");
    const total = members.length;
    const done = members.filter((m) => m.state === "answered").length;
    const counts = [title, t("bots.roomAnswered", "{{done}}/{{total}}명 응답", { done, total })];
    for (const status of new Set(members.map((m) => m.state))) {
      if (status === "answered") continue;
      counts.push(`${delegationWords(status).word} ${members.filter((m) => m.state === status).length}`);
    }
    summary.textContent = counts.join(" · ");
    const list = document.createElement("div");
    list.className = "bots-room-comparison";
    const show = () => {
      if (!details.open || list.childElementCount) return;
      for (const member of members) {
        const cell = document.createElement("section");
        const bot = state.registry.bots.find((candidate) => candidate.id === member.bot_id);
        tintByAvatar(cell, bot?.appearance);
        const head = document.createElement("header");
        const who = document.createElement("strong");
        if (bot) who.appendChild(roomAvatar(bot, "idle"));
        who.append(botName(member.bot_id));
        head.append(who, delegationBadge(member));
        cell.appendChild(head);
        const source = state.messages[state.indexBySeq.get(member.seq)];
        const related = source && source.sender_id === member.bot_id && source.channel_id === msg.channel_id
          && source.reply_to_seq === msg.reply_to_seq;
        if (member.state === "answered" || member.state === "failed" && related && source.kind === "turn_failed") {
          const body = document.createElement("div");
          body.className = "bots-msg-text";
          const matches = related && source.kind === (member.state === "answered" ? "bot" : "turn_failed");
          if (matches && member.state === "answered") {
            body.classList.add("bots-md");
            window.BOTS_MARKDOWN.render(body, source.text, markdownWords());
          } else {
            body.textContent = matches
              ? turnFailedNote(source.text, failureKind(source))
              : t("bots.loadEarlierReply", "앞선 대화를 불러오면 답변을 볼 수 있습니다.");
          }
          cell.appendChild(body);
          if (matches) cell.appendChild(messageLink(msg.channel_id, member.seq));
        }
        list.appendChild(cell);
      }
    };
    details.append(summary, list);
    details.addEventListener("toggle", show);
    details.open = result.mode === "review";
    show();
    node.appendChild(details);
  }

  /* The delegation card, in the stream: the chair's words, each member with its one line and where it stands, and how
   * far the work has come. It has no control of its own, so a redraw takes nothing the keyboard stood on. */
  function renderDelegationCard(host, view) {
    const words = (text) => {
      const box = document.createElement("div");
      box.className = "bots-msg-text bots-md bots-delegation-words";
      window.BOTS_MARKDOWN.render(box, text, markdownWords());
      return box;
    };
    const title = document.createElement("strong");
    title.className = "bots-delegation-title";
    title.textContent = t("bots.delegationTitle", "업무 분담");
    const list = document.createElement("ul");
    list.className = "bots-delegation-list";
    list.setAttribute("aria-label", t("bots.delegationListLabel", "분담 명단"));
    for (const member of view.members) {
      const row = document.createElement("li");
      row.className = "bots-delegation-row";
      row.dataset.state = member.state;
      const who = document.createElement("span");
      who.className = "bots-delegation-who";
      who.textContent = member.name;
      const share = document.createElement("span");
      share.className = "bots-delegation-share";
      share.textContent = member.text || "—";
      row.append(who, share, delegationBadge(member));
      list.appendChild(row);
    }
    const label = view.phase === "closed"
      ? t("bots.delegationProgressDone", "{{done}}/{{total}} 응답 · 종료", { total: view.total, done: view.done })
      : view.phase === "stopped"
        ? t("bots.delegationProgressStopped", "{{done}}/{{total}} 응답 · 멈춤", { total: view.total, done: view.done })
        : t("bots.delegationProgress", "{{done}}/{{total}} 응답 · 진행 중", { total: view.total, done: view.done });
    const bar = document.createElement("div");
    bar.className = "bots-delegation-bar";
    bar.dataset.phase = view.phase;
    bar.setAttribute("role", "progressbar");
    bar.setAttribute("aria-valuemin", "0");
    bar.setAttribute("aria-valuemax", String(view.total));
    bar.setAttribute("aria-valuenow", String(view.done));
    bar.setAttribute("aria-valuetext", label);
    bar.setAttribute("aria-label", t("bots.delegationTitle", "업무 분담"));
    const fill = document.createElement("span");
    fill.className = "bots-delegation-fill";
    fill.style.inlineSize = `${view.total ? Math.round((100 * view.done) / view.total) : 0}%`;
    bar.appendChild(fill);
    const caption = document.createElement("p");
    caption.className = "bots-delegation-caption";
    caption.dataset.phase = view.phase;
    caption.textContent = label;
    host.className = "bots-delegation-card";
    host.replaceChildren(...[view.lead && words(view.lead), title, list, bar, caption, view.tail && words(view.tail)].filter(Boolean));
  }

  /* The result card: four cells — what came of it, who did what, what is left (any member still waiting on the
   * person, or that did not run, is named there) and what to do next. The third cell does not rest on the chair's words
   * alone: each member of the plan that waits on the person or failed is listed from how the room stands, so none
   * vanishes from the card whatever the chair wrote. */
  function renderResultCells(host, msg, view) {
    const parts = parseCardSections(msg.text, { result: "", who: "", remaining: "", next: "" });
    const nothingLeft = EMPTY_ITEM.test(parts.remaining);
    const open = view.members.filter((member) => member.state === "waiting_person" || member.state === "failed");
    const cell = (heading, body, { marked = false, standing = [] } = {}) => {
      const box = document.createElement("section");
      box.className = "bots-result-cell";
      box.dataset.open = String(marked);
      const title = document.createElement("h3");
      title.className = "bots-result-title";
      title.textContent = heading;
      box.appendChild(title);
      // `null` leaves the words out, for a cell that has only its list; an empty body is a dash.
      if (body !== null) {
        const words = document.createElement("div");
        words.className = "bots-msg-text bots-md";
        window.BOTS_MARKDOWN.render(words, body || "—", markdownWords());
        box.appendChild(words);
      }
      if (standing.length) {
        const list = document.createElement("ul");
        list.className = "bots-result-open";
        for (const member of standing) {
          const item = document.createElement("li");
          item.dataset.state = member.state;
          const { glyph, word } = delegationWords(member.state);
          item.textContent = `${glyph} ${member.name} · ${word}`;
          list.appendChild(item);
        }
        box.appendChild(list);
      }
      return box;
    };
    host.className = "bots-result-cells";
    host.setAttribute("role", "group");
    host.setAttribute("aria-label", t("bots.resultTitle", "결과 카드"));
    const said = nothingLeft ? "" : parts.remaining;
    const items = extractMemoryItems(parts.result, parts.next);
    const chId = msg.channel_id || state.activeChannelId;
    const remaining = [said, ...open.map((member) => {
      const { word } = delegationWords(member.state);
      return `- ${member.name} · ${word}${member.text ? `: ${member.text}` : ""}`;
    })].filter(Boolean).join("\n");
    const proposalBar = buildMemoryProposalBar(msg, items, {
      title: activeChannelInfo(chId)?.topic?.trim() || channelLabel(chId),
      conclusion: [
        parts.result,
        parts.who && `${t("bots.resultCellWho", "누가 무엇을 했나")}: ${parts.who}`,
        remaining && `${t("bots.resultCellRemaining", "남은 것")}:\n${remaining}`,
      ].filter(Boolean).join("\n\n"),
      nextItems: extractHandoffItems(parts.next),
    });
    host.replaceChildren(...[
      cell(t("bots.resultCellResult", "결과"), parts.result),
      cell(t("bots.resultCellWho", "누가 무엇을 했나"), parts.who),
      cell(t("bots.resultCellRemaining", "남은 것"), said || (open.length ? null : ""), { marked: Boolean(said) || open.length > 0, standing: open }),
      cell(t("bots.conclusionNext", "다음에 할 일"), parts.next),
      proposalBar,
    ].filter(Boolean));
  }

  // A work card asks for existing IDE evidence once it is visible. Refocusing the
  // room rechecks it without polling Git or reading a path from the transcript.
  const workCards = new WeakMap();
  const workReads = new WeakMap();
  const visibleWork = new IntersectionObserver((entries) => {
    for (const entry of entries) {
      if (entry.isIntersecting) {
        visibleWork.unobserve(entry.target);
        workCards.get(entry.target)?.();
      }
    }
  }, { root: dom.viewport });

  /* The newest work this room gave the IDE is told in the room's sentence too: its card goes up with the talk. Both say
   * what was last read. A fork keeps its source's numbers, so a work goes by its room as well. */
  const workFacts = new Map();
  const workKey = (msg) => `${msg?.channel_id}:${msg?.seq}`;
  const newestWork = () => state.messages.findLast((msg) => msg.kind === "ide_work");
  function readWork(msg) {
    let request = workReads.get(msg);
    if (!request) {
      request = invokeCmd("bots_ide_result", { channel_id: msg.channel_id, seq: msg.seq })
        .finally(() => workReads.delete(msg));
      workReads.set(msg, request);
      void request.catch(() => null).then((info) => {
        workFacts.set(workKey(msg), info);
        renderRoomStatus();
      });
    }
    return request;
  }

  function readNewestWork() {
    const msg = newestWork();
    if (msg && !document.hidden) void readWork(msg);
  }

  function renderIdeWork(node, msg) {
    node.className = "bots-msg bots-room-result bots-ide-work";
    const title = t("bots.ideWorkCreated", "IDE 작업 트리를 만들었습니다");
    node.setAttribute("aria-label", title);
    const bar = document.createElement("div");
    const name = document.createElement("strong");
    name.textContent = title;
    const refresh = document.createElement("button");
    refresh.type = "button";
    refresh.className = "bots-btn bots-btn-secondary";
    refresh.textContent = t("bots.refreshWork", "현황 새로고침");
    const facts = document.createElement("p");
    facts.className = "bots-field-hint";
    facts.setAttribute("role", "status");
    const read = async () => {
      if (document.hidden || !node.isConnected || state.activeChannelId !== msg.channel_id || refresh.disabled) return;
      const current = currentChannelRead(msg.channel_id);
      refresh.disabled = true;
      refresh.setAttribute("aria-busy", "true");
      try {
        const info = await readWork(msg);
        if (!current() || !node.contains(facts)) return;
        if (!info) throw new Error();
        name.textContent = info.branch ? t("bots.ideWorkBranch", "IDE 작업 · {{branch}}", { branch: info.branch }) : title;
        const summary = [];
        if (info.head) summary.push(info.head);
        if (info.changed != null) summary.push(t("bots.workChanged", "변경 파일 {{count}}개", { count: info.changed }));
        if (info.active) summary.push(t("bots.workActive", "진행 중 {{count}}건", { count: info.active }));
        if (info.reports) summary.push(t("bots.workReports", "검토 기록 {{count}}건", { count: info.reports }));
        summary.push(info.checked > 0
          ? t("bots.workTested", "현재 버전 검사 {{passed}}/{{checked}}개 통과", info)
          : t("bots.workUntested", "현재 버전 검사 결과 미확인"));
        if (info.partial) summary.push(t("bots.workPartial", "일부 기록만 확인"));
        if (info.observed_ms) summary.push(formatTime("clock", info.observed_ms));
        facts.textContent = summary.join(" · ");
      } catch {
        if (current() && node.contains(facts)) facts.textContent = t("bots.workMissing", "연결된 작업 트리의 현재 상태를 확인할 수 없습니다.");
      } finally {
        refresh.disabled = false;
        refresh.removeAttribute("aria-busy");
      }
    };
    bar.append(name, refresh);
    node.append(bar, facts);
    refresh.addEventListener("click", read);
    workCards.set(node, read);
    visibleWork.observe(node);
  }

  const vlist = window.createBotsVirtualList({
    viewport: dom.viewport,
    spacer: dom.spacer,
    itemsHost: dom.itemsHost,
    getRowKey: messageRowKey,
    onFollowChange(following) {
      dom.btnLatest.hidden = following;
    },
    renderRow: renderMessageRow,
    releaseRow: (row) => {
      visibleWork.unobserve(row);
      window.BOTS_MARKDOWN.release?.(row);
    },
    async onReachTop() {
      const channelId = state.activeChannelId;
      if (!channelId || !state.hasMore || state.nextBeforeOffset == null) return;
      const current = currentChannelRead(channelId);
      const page = await invokeCmd("bots_channel_page", {
        channel_id: channelId,
        before_offset: state.nextBeforeOffset,
        limit: 60,
      });
      if (!current()) return;
      if (page?.messages?.length) {
        prependMessagesIfNew(page.messages);
        state.nextBeforeOffset = page.next_before_offset ?? null;
        state.hasMore = Boolean(page.has_more);
      } else {
        state.hasMore = false;
      }
    },
  });

  /* A bot that names its own endpoint (`zo_endpoint`) uses no account: no login, no effort and no folder. */
  function isEndpointProvider(provider) {
    return provider === "zo_endpoint";
  }

  /* Where an endpoint bot talks to: the host and port of the address the person typed. */
  function endpointHost(bot) {
    const address = bot?.custom_endpoint?.base_url ?? "";
    try {
      return new URL(address).host || address;
    } catch {
      return address;
    }
  }

  /* An endpoint that gave no answer is kept as one of two fixed word-lists, `endpoint_unreachable <host>` and
   * `endpoint_timed_out <seconds> <host>`: a host the person typed and a number, nothing the endpoint said. */
  function endpointFailureNote(words) {
    const [kind, first, second, ...rest] = (typeof words === "string" ? words : (words?.message ?? "")).trim().split(" ");
    if (kind === "endpoint_unreachable" && first && second === undefined) {
      return t("bots.endpointUnreachable", "{{host}}에 닿지 못해 답을 멈췄어요 (다른 모델로 넘기지 않음)", { host: first });
    }
    if (kind === "endpoint_timed_out" && /^\d+$/.test(first ?? "") && second && !rest.length) {
      return t("bots.endpointTimedOut", "{{host}} 응답이 늦어 답을 멈췄어요 ({{seconds}}초 · 다른 모델로 넘기지 않음)", { host: second, seconds: first });
    }
    return null;
  }

  /* A turn that did not run keeps its fixed reason alone (`account`, `run`), and the window says it in the person's
   * language — never the text its row holds, which an older build filled with the CLI's diagnostic (review 1.1.200,
   * round 3, item 5). An endpoint that did not answer also names its host. */
  function imageUnsupported() {
    return t("bots.imageUnsupported", "이 연결에서는 이미지를 읽을 수 없습니다. 이미지를 지원하는 연결을 선택하세요.");
  }

  function turnFailedNote(reason, errorKind = null) {
    if (reason === "research_unavailable") {
      return t("bots.researchUnavailable", "이 봇은 현재 조건에서 읽기 전용 조사를 시작할 수 없습니다. 첨부 파일과 봇의 연결 및 작업 폴더 설정을 확인하세요.");
    }
    if (["image_unsupported", "attachment_access", "invalid_plan", "member_busy", "unanswered"].includes(reason)) return errorKindNote(reason);
    const endpoint = endpointFailureNote(reason);
    if (endpoint) return endpoint;
    if (reason === "account") {
      return t("bots.turnFailedAccount", "이 차례는 돌지 않았습니다. 봇에 묶인 계정이 지금 쓰는 계정으로 확인되지 않았습니다.");
    }
    if (errorKind) return errorKindNote(errorKind);
    return t("bots.turnFailedRun", "이 차례는 답 없이 끝났습니다. 봇이 시작하지 못했거나 도중에 멈췄습니다.");
  }

  /* The words a failed call came back with, whatever their shape: a string, an Error, or a `{ code }`. */
  function errorWords(err) {
    return typeof err === "string" ? err : String(err?.message ?? err?.code ?? "");
  }

  /* What a failed call says to the person: one sentence in their language, never the words the backend failed with —
   * a Rust error's text, an enum's name or `Error: …`. A refusal the window knows has its own sentence; any other
   * failure is told as one that did not go through (audit item 2). */
  function plainError(err, ctx = {}) {
    const words = errorWords(err);
    const known = [
      // The draft's wall was reached (`timed_out`, the backend's own word for it).
      [/^timed_out$/i, autogenTimeoutNote],
      [/already has a turn in progress/i, () => t("bots.errBusy", "이 봇이 아직 다른 차례에 응답 중입니다. 끝난 뒤에 다시 시도하세요.")],
      [/offers no one-time allow/i, () => t("bots.errNoOneTimeAllow", "이 도구가 한 번만 허용하는 선택지를 주지 않아, 안전을 위해 아무것도 허용하지 않고 이 차례를 멈췄습니다.")],
      [/person-only action|requires direct human input|human_hand_required/i, () => t("bots.errNeedsPerson", "이 동작은 사람이 직접 눌러야 합니다.")],
      [/provider_not_runnable/i, () => t("bots.errProviderNotRunnable", "이 도구는 아직 봇으로 돌릴 수 없어요.")],
      [/duplicate bot id/i, () => t("bots.errDuplicateBot", "같은 ID의 봇이 이미 있습니다. 다른 ID를 쓰세요.")],
      [/bot not found/i, () => t("bots.errBotMissing", "이 봇을 찾지 못했습니다. 목록이 바뀌었을 수 있습니다.")],
      [/bot registry capacity exceeded/i, () => t("bots.errBotLimit", "봇을 더 만들 수 없습니다. 쓰지 않는 봇을 지운 뒤 다시 시도하세요.")],
      [/ROLE\.md cannot be empty/i, () => t("bots.errRoleEmpty", "역할을 비워 둘 수 없습니다.")],
      [/ROLE\.md size .* exceeds limit/i, () => t("bots.errRoleLong", "역할이 너무 깁니다. 줄인 뒤 저장하세요.")],
      [/^memory_heading_required$/, () => t("bots.memoryHeading", "첫 줄에 {{heading}} 같은 기억 제목을 넣어 주세요.", { heading: state.memoryHeadings[0] })],
      [/^memory_too_large$/, () => t("bots.memoryFull", "{{bot}}의 기억이 한도를 넘었습니다. {{bot}}의 역할·기억 편집에서 내용을 줄인 뒤 다시 저장하세요.", {
        bot: ctx?.bot || activeBot()?.name || state.activeBotId || "bot",
      })],
      [/^docs_changed$/, () => t("bots.memoryChanged", "저장된 역할이나 기억이 바뀌었습니다. 원문과 비교한 뒤 다시 저장하세요.")],
      [/routine interval .* below minimum/i, () => t("bots.errRoutineShort", "반복 간격은 {{min}}분 이상이어야 합니다.", { min: dom.routineMinutes.min })],
      [/^bot_id_reserved$/, () => t("bots.botIdReserved", "기존 루틴이 쓰는 ID입니다. 다른 ID를 쓰거나 그 루틴을 먼저 삭제하세요.")],
      [/^routine_save_failed$/, () => t("bots.routineWriteFailed", "루틴을 저장하지 못했습니다. 기존 일정은 바뀌지 않았습니다.")],
      [/routine capacity exceeded/i, () => t("bots.errRoutineLimit", "루틴을 더 만들 수 없습니다. 쓰지 않는 루틴을 지운 뒤 다시 시도하세요.")],
      [/invalid channel name/i, () => t("bots.channelNameInvalid", "방 이름을 확인하세요. 1~40자로 적고, 줄바꿈이나 제어 문자는 쓸 수 없습니다.")],
      [/invalid room topic/i, () => t("bots.errRoomTopic", "방 주제를 확인하세요. 한 줄로 120자 안에 적고, 제어 문자는 쓸 수 없습니다.")],
      [/room_preferences_changed/, () => t("bots.roomChanged", "다른 곳에서 방 설정이 바뀌었습니다. 저장된 내용과 작성 중인 내용을 확인한 뒤 다시 저장하세요.")],
      [/room_memory_full/, () => t("bots.roomMemoryFull", "공동 기억이 한도를 초과했습니다. 내용을 줄인 뒤 다시 저장하세요.")],
      [/room_memory_invalid/, () => t("bots.roomMemoryInvalid", "공동 기억에 저장할 수 없는 문자가 있습니다.")],
      [/image_unsupported/, imageUnsupported],
      [/^(?:attachment_access|invalid_plan|unanswered)$/, () => errorKindNote(words)],
      [/room_recipients_changed/, () => t("bots.recipientsChanged", "받는 봇이 달라졌습니다. 방 참여자를 확인하고 다시 보내세요.")],
      [/invalid room members/i, () => t("bots.errRoomMembers", "참여할 봇을 중복 없이 최대 {{max}}개까지 선택하세요.", { max: state.maxRoomMembers })],
      [/^channel_already_exists:/i, () => t("bots.errChannelAlreadyExists", "이미 있는 방입니다")],
      [/^cannot_delete_main_channel$/i, () => t("bots.errCannotDeleteMainChannel", "기본 대화방(#ch-main)은 삭제할 수 없습니다.")],
      [/^channel_busy$/i, () => t("bots.errRoomBusy", "이 방에서 아직 답하는 중입니다. 끝난 뒤에 다시 시도하세요.")],
      [/^channel_has_queued_messages:(\d+)/i, () => {
        const count = words.match(/^channel_has_queued_messages:(\d+)/i)?.[1] ?? "0";
        return t("bots.errChannelHasQueued", "대기 중인 메시지 {{count}}건을 비운 뒤 방을 삭제할 수 있습니다.", { count });
      }],
      [/^channel_has_routines:(\d+)/i, () => {
        const count = words.match(/^channel_has_routines:(\d+)/i)?.[1] ?? "0";
        return t("bots.errChannelHasRoutines", "연결된 루틴 {{count}}개를 삭제하거나 다른 방으로 옮긴 뒤 삭제할 수 있습니다.", { count });
      }],
      [/^channels_meta_unreadable$/i, () => t("bots.errChannelsMetaUnreadable", "대화방 설정 파일을 읽을 수 없어 변경을 중단했습니다.")],
      [/^channel_not_found$/i, () => t("bots.errChannelNotFound", "이미 삭제되었거나 찾을 수 없는 대화방입니다.")],
      [/^queue_unavailable$/i, () => t("bots.errQueueUnavailable", "대기 줄 상태를 확인할 수 없어 지금은 처리할 수 없습니다.")],
      [/^routines_unavailable$/i, () => t("bots.routinesUnavailable", "루틴 파일을 확인할 수 없습니다. 파일을 확인한 뒤 다시 시도하세요.")],
      [/\battachment_too_large\b/i, () => errorKindNote("attachment_too_large")],
      [/\battachment_retry_reselect\b/i, () => errorKindNote("attachment_retry_reselect")],
      // What the form's own fields can be refused for (core `BotsError`): each says which field to fix and how.
      [/invalid bot endpoint.*too long/i, () => t("bots.errEndpointLong", "끝점 주소나 모델 이름이 너무 깁니다. 줄여서 다시 입력하세요.")],
      [/invalid bot endpoint.*model/i, () => t("bots.errEndpointModel", "끝점의 모델 이름을 확인하세요. 비워 둘 수 없고, 공백이나 주소(://)가 들어 있으면 안 됩니다.")],
      [/invalid bot endpoint/i, () => t("bots.errEndpointAddress", "끝점 주소를 확인하세요. http:// 또는 https://로 시작하는 전체 주소여야 합니다 (예: http://127.0.0.1:11434/v1).")],
      [/invalid bot id/i, () => t("bots.errBotId", "봇 ID는 영문 소문자나 숫자로 시작하고, 소문자·숫자·-·_만 써서 48자까지 쓸 수 있습니다.")],
      [/invalid bot name/i, () => t("bots.errBotName", "봇 이름이 비어 있거나 너무 깁니다. 64바이트(영문 64자, 한글 약 21자) 안으로 줄여 주세요.")],
      [/invalid binding model/i, () => t("bots.errBindingModel", "모델을 확인하세요. 비워 둘 수 없고, 끝점 봇은 끝점에 적은 모델 이름과 같아야 합니다.")],
    ].find(([pattern]) => pattern.test(words));
    return known ? known[1]() : t("bots.errGeneric", "처리하지 못했습니다. 잠시 뒤에 다시 시도하세요.");
  }

  function plainRoomError(err, busyMessage) {
    return /^channel_busy$/i.test(errorWords(err).trim()) ? busyMessage : plainError(err);
  }

  function plainRewindError(err) {
    return plainRoomError(err, t("bots.rewindBusy", "진행 중인 대화나 승인 대기가 끝나야 되감을 수 있습니다."));
  }

  function providerMeta(provider) {
    return state.providers?.find((meta) => meta.provider === provider);
  }

  function providerLabel(provider) {
    if (isEndpointProvider(provider)) return t("bots.endpointProvider", "API 연결");
    if (provider === "acp") return "ACP";
    return provider.charAt(0).toUpperCase() + provider.slice(1);
  }

  /* What the stage's header says of a bot's wire: the two facts a person can act on, never the transport's own name. */
  function wireBadge(meta) {
    if (isEndpointProvider(meta?.provider)) return t("bots.endpointIsolated", "전용 격리");
    if (meta?.requires_slot_serialization) return t("bots.singleSlot", "단일 로그인 슬롯");
    return "";
  }

  function wireLabel(meta) {
    return wireBadge(meta) || meta?.wire_kind?.replaceAll("_", "-") || "";
  }

  function activeIdeAccount(accounts) {
    return accounts.find((account) => account.active && account.signed_in) ?? accounts.find((account) => account.active);
  }

  /* A row's name is `address · organization` (core `label()`), and a personal organization is named after its owner, so
   * the address stood twice. A part that only repeats an address already said adds nothing (audit item 4). */
  function accountWords(account) {
    const kept = [];
    for (const part of String(account.label ?? "").split(" · ")) {
      const words = part.trim();
      const repeats = kept.some((said) => said.includes("@") && words.toLowerCase().includes(said.toLowerCase()));
      if (words && !repeats) kept.push(words);
    }
    return kept.join(" · ");
  }

  /* The short ID tells two accounts apart; the room's account summary asks without it. */
  function accountLabel(account, { withId = true } = {}) {
    const words = accountWords(account);
    if (account.home_label) {
      return words && words !== "system"
        ? t("bots.systemAccountFmt", "{{home}}: {{account}}", { home: account.home_label, account: words })
        : account.home_label;
    }
    return withId && account.short_id && account.short_id !== account.label
      ? `${words} (${account.short_id})`
      : words;
  }

  function followIdeAccountState(provider, matchingAccounts) {
    if (isEndpointProvider(provider?.provider)) {
      return {
        tone: "neutral",
        optionText: "",
        modalText: "",
        badgeText: t("bots.endpointIsolated", "전용 격리"),
        pillClass: "bots-pill-ready",
      };
    }
    const active = activeIdeAccount(matchingAccounts);
    if (active) {
      const account = accountLabel(active);
      const optionText = t("bots.followIdeAccountFmt", "IDE 선택을 따름 · 지금 {{account}}", { account });
      return active.signed_in ? {
        tone: "ok",
        optionText,
        modalText: t("bots.accountFollowsIdeFmt", "IDE에서 선택한 계정을 따릅니다 (지금: {{account}}).", { account }),
        badgeText: account,
        pillClass: "bots-pill-ready",
      } : {
        tone: "halt",
        optionText,
        modalText: t("bots.accountLoginExpired", "로그인이 만료되었거나 로그아웃되었습니다. IDE에서 다시 로그인하세요."),
        badgeText: t("bots.accountExpired", "만료됨"),
        pillClass: "bots-pill-halt",
        accountHint: account,
      };
    }
    if (provider?.reports_system_login) {
      return {
        tone: "halt",
        optionText: t("bots.followIdeAccount", "IDE 선택을 따름"),
        modalText: t("bots.accountLoginMissing", "로그인이 확인되지 않았습니다. IDE 계정 설정을 확인하세요."),
        badgeText: t("bots.oauthUnconfirmed", "로그인 미확인"),
        pillClass: "bots-pill-halt",
      };
    }
    return {
      tone: "neutral",
      optionText: t("bots.followIdePanelLogin", "IDE 선택을 따름 · 패널과 같은 로그인"),
      modalText: t("bots.accountFollowsPanelLogin", "IDE 패널과 같은 로그인을 따릅니다."),
      badgeText: t("bots.sharedPanelLogin", "패널과 같은 로그인"),
      pillClass: "",
    };
  }

  function accountStateLabel(account) {
    if (!account.signed_in) return t("bots.accountExpired", "만료됨");
    return account.active ? t("bots.accountActive", "IDE 활성") : t("bots.accountInactive", "비활성");
  }

  function sharedRow(label, details, status, pillClass = "") {
    const row = document.createElement("li");
    row.className = "bots-shared-row";
    const body = document.createElement("div");
    const title = document.createElement("strong");
    title.textContent = label;
    body.appendChild(title);
    if (details) {
      const hint = document.createElement("span");
      hint.className = "bots-field-hint";
      hint.textContent = details;
      body.appendChild(hint);
    }
    row.appendChild(body);
    if (status) {
      const pill = document.createElement("span");
      pill.className = "bots-pill";
      if (pillClass) pill.classList.add(pillClass);
      pill.textContent = status;
      row.appendChild(pill);
    }
    return row;
  }

  /* The words of why a tool of the IDE does not run as a bot, for the reason the backend names. */
  function externalReasonWords(row) {
    if (row.runnable_as_bot) {
      const ready = t("bots.externalReasonAcpReady", "ACP로 봇을 만들어 바로 실행할 수 있습니다");
      return row.installed ? ready : `${ready} · ${t("bots.externalNotInstalled", "설치되지 않음")}`;
    }
    const why = row.reason_code === "interactive_only"
      ? t("bots.externalReasonInteractive", "터미널에서만 열 수 있고 봇으로는 돌리지 않습니다")
      : t("bots.externalReasonAcp", "봇으로 돌리는 연결이 아직 없습니다");
    return row.installed ? why : `${why} · ${t("bots.externalNotInstalled", "설치되지 않음")}`;
  }

  /* One of the IDE's other tools as a line to read: runnable ACP tools offer a Create Bot button in the inspector. */
  function externalRow(row, { allowCreateButton = false } = {}) {
    const item = document.createElement("li");
    item.className = "bots-shared-row bots-external-row";
    item.dataset.installed = String(Boolean(row.installed));
    item.dataset.runnable = String(Boolean(row.runnable_as_bot));
    const head = document.createElement("div");
    head.className = "bots-external-head";
    const name = document.createElement("strong");
    name.textContent = row.label;
    const status = document.createElement("span");
    status.className = row.runnable_as_bot ? "bots-pill bots-pill-ready" : "bots-pill";
    status.textContent = row.runnable_as_bot
      ? t("bots.externalRunnableAcp", "ACP 봇 지원")
      : t("bots.externalNotYet", "아직 봇으로 못 돎");
    if (allowCreateButton && row.runnable_as_bot) {
      const actions = document.createElement("div");
      actions.className = "bots-external-actions";
      const createBtn = document.createElement("button");
      createBtn.type = "button";
      createBtn.className = "bots-btn bots-btn-secondary bots-external-create-btn";
      createBtn.textContent = t("bots.externalCreateBot", "봇 만들기");
      createBtn.addEventListener("click", (ev) => {
        openBotModal(null, ev.currentTarget, { provider: "acp", acpAgentId: row.id });
      });
      actions.append(status, createBtn);
      head.append(name, actions);
    } else {
      head.append(name, status);
    }
    const why = document.createElement("span");
    why.className = "bots-field-hint";
    why.textContent = externalReasonWords(row);
    item.append(head, why);
    return item;
  }

  /* The IDE's other tools, as lines to read. Only tools marked `runnable_as_bot` can be launched via ACP. */
  function renderExternalProviders(list, card, count, opts = {}) {
    const rows = state.externalProviders ?? [];
    card.hidden = rows.length === 0;
    if (count) count.textContent = String(rows.length);
    list.replaceChildren(...rows.map((row) => externalRow(row, opts)));
  }

  /* Only the host of an address is shown, so a name or a key written into one never reaches a list. */
  function hostOfAddress(address) {
    try {
      return new URL(address).host;
    } catch {
      return "";
    }
  }

  function savedApiById(id) {
    return (state.savedApiConnections ?? []).find((connection) => connection.id === id);
  }

  function renderSavedApiConnections() {
    const rows = state.savedApiConnections ?? [];
    dom.sharedApiCard.hidden = rows.length === 0;
    dom.sharedApiList.replaceChildren(...rows.map((connection) => {
      const usable = connection.api_style === "openai_compatible";
      const details = [
        hostOfAddress(connection.base_url),
        t("bots.sharedApiModelCount", "모델 {{count}}개", { count: connection.models.length }),
      ].filter(Boolean).join(" · ");
      const status = !usable
        ? t("bots.savedApiOtherStyle", "봇이 쓸 수 없는 방식")
        : connection.has_api_key ? t("bots.sharedApiKeySaved", "키 저장됨") : "";
      return sharedRow(connection.label, details, status, usable && connection.has_api_key ? "bots-pill-ready" : "");
    }));
  }

  function renderSharedLists() {
    const providers = (state.providers ?? []).filter((meta) => meta.runnable !== false).map((meta) => ({
      provider: meta.provider,
      status: followIdeAccountState(meta, state.accounts.filter((entry) => entry.provider === meta.provider)),
      modelCount: state.lineup[meta.provider]?.length ?? 0,
    }));
    const sig = JSON.stringify([activeLocaleCode(), state.oauthConnections, providers, state.externalProviders, state.savedApiConnections]);
    if (sig === lastSharedSig) return;
    lastSharedSig = sig;

    // A Zo key shows a stored entry, not proof of a working sign-in.
    const count = state.oauthConnections.filter((entry) => entry.signed_in && entry.source !== "zo").length;
    const summary = count
      ? t("bots.oauthCount", "IDE OAuth · 로그인 {{count}}개", { count })
      : t("bots.oauthNone", "IDE OAuth 로그인 미확인");
    // A working login is said in the header and the shared settings; the top bar speaks only when there is none.
    dom.oauthPill.hidden = count > 0;
    dom.oauthPill.textContent = count > 0 ? "" : summary;
    dom.onboardOAuthSummary.textContent = summary;

    const oauthRows = state.oauthConnections.map((entry) => {
      const scope = entry.source === "zo" ? t("bots.oauthZo", "zo에 저장") : t("bots.oauthShared", "봇과 공유");
      const details = [scope, entry.account_hint].filter(Boolean).join(" · ");
      if (entry.source === "zo") {
        return sharedRow(entry.label, details, t("bots.oauthStored", "저장됨"), "bots-pill-warn");
      }
      return entry.signed_in
        ? sharedRow(entry.label, details, t("bots.oauthConnected", "로그인됨"), "bots-pill-ready")
        : sharedRow(entry.label, details, t("bots.oauthUnconfirmed", "로그인 미확인"), "bots-pill-halt");
    });
    dom.sharedOAuthList.replaceChildren(...(oauthRows.length ? oauthRows : [sharedRow(summary)]));

    const providerRows = providers.map(({ provider, status, modelCount }) => {
      const details = isEndpointProvider(provider)
        ? t("bots.endpointSharedDetail", "봇마다 지정한 끝점 하나에만 연결합니다")
        : [
          status.accountHint,
          t("bots.sharedModelCount", "IDE 모델 {{count}}개", { count: modelCount }),
        ].filter(Boolean).join(" · ");
      return sharedRow(providerLabel(provider), details, status.badgeText, status.pillClass);
    });
    dom.sharedSettingsList.replaceChildren(...(providerRows.length
      ? providerRows
      : [sharedRow(t("bots.sharedNoProviders", "봇에서 사용할 수 있는 제공자가 없습니다."))]));
    renderExternalProviders(dom.sharedExternalList, dom.sharedExternalCard, null, { allowCreateButton: true });
    renderExternalProviders(dom.formExternalList, dom.formExternal, dom.formExternalCount, { allowCreateButton: false });
    renderSavedApiConnections();
  }

  let lastEndpointCardSig = "";

  /* The selected endpoint bot's own facts in the shared settings: where it talks to and whether a key is kept. */
  function renderEndpointCard() {
    const bot = activeBot();
    const endpoint = bot && isEndpointProvider(bot.binding.provider) ? bot.custom_endpoint : null;
    const saved = Boolean(bot && state.endpointKeyPresent[bot.id]);
    const sig = JSON.stringify([activeLocaleCode(), bot?.id, bot?.name, endpoint, saved]);
    if (sig === lastEndpointCardSig) return;
    lastEndpointCardSig = sig;
    dom.sharedEndpointCard.hidden = !endpoint;
    if (!endpoint) {
      dom.sharedEndpointList.replaceChildren();
      return;
    }
    dom.sharedEndpointTitle.textContent = t("bots.sharedEndpointTitle", "{{name}}의 끝점", { name: bot.name });
    const keyRow = sharedRow(
      t("bots.endpointKeyLabel", "API 키 (선택)"),
      "",
      saved ? t("bots.endpointKeySaved", "저장됨") : t("bots.endpointKeyNone", "없음"),
      saved ? "bots-pill-ready" : "",
    );
    if (saved) {
      const clear = document.createElement("button");
      clear.type = "button";
      clear.className = "bots-btn bots-btn-ghost";
      clear.textContent = t("bots.endpointKeyClear", "지우기");
      clear.addEventListener("click", (ev) => void clearEndpointKey(bot.id, ev));
      keyRow.appendChild(clear);
    }
    dom.sharedEndpointList.replaceChildren(sharedRow(endpoint.base_url, endpoint.model_id), keyRow);
  }

  /* What the person is told when a key could not be kept or removed, or when an edit would send a kept key to a
   * public HTTP address: the fixed refusals in their own words. Any other failure is told in plain words. */
  function endpointKeyErrorNote(err) {
    const words = errorWords(err);
    if (words.includes("endpoint_saved_key_needs_https")) {
      return t("bots.endpointSavedKeyNeedsHttps", "저장된 키가 있어 공개 주소(HTTP)로 바꿀 수 없어요. HTTPS 주소를 쓰거나 먼저 키를 지우세요");
    }
    if (words.includes("endpoint_key_needs_https")) {
      return t("bots.endpointKeyNeedsHttps", "공개 주소(HTTP)로는 키를 보낼 수 없어요. HTTPS 주소를 쓰거나 키를 비워 두세요");
    }
    if (words.includes("saved_key_other_address")) {
      return t("bots.endpointSavedKeyOtherAddress", "저장된 키는 그 연결의 주소로만 보낼 수 있어요. 주소를 연결과 같게 하거나 키를 직접 넣으세요");
    }
    if (words.includes("saved_connection_key_missing")) {
      return t("bots.endpointSavedKeyMissing", "이 연결에 저장된 키가 없어요. 키를 직접 넣으세요");
    }
    if (words.includes("saved_connection_missing")) {
      return t("bots.endpointSavedConnectionMissing", "그 API 연결을 찾을 수 없어요. IDE의 연결 설정을 확인하세요");
    }
    if (words.includes("endpoint_key_invalid")) {
      return t("bots.endpointKeyInvalid", "키에 공백이나 읽을 수 없는 글자가 들어 있어요");
    }
    return plainError(words);
  }

  /* The form's saved-key badge and clear button: shown for the bot being edited when its key is kept. */
  function paintEndpointKey() {
    const saved = Boolean(state.editingBotId && state.endpointKeyPresent[state.editingBotId]);
    dom.endpointKeySaved.hidden = !saved;
    dom.btnClearEndpointKey.hidden = !saved;
  }

  /* Removes the key kept for an endpoint bot. Only the person's own press does: a script's click is refused. */
  async function clearEndpointKey(botId, ev) {
    try {
      await invokePerson("bots_clear_endpoint_api_key", { bot_id: botId }, ev);
    } catch (err) {
      const note = endpointKeyErrorNote(err);
      if (dom.modal.hidden) {
        dom.sharedSettingsFeedback.textContent = note;
        dom.sharedSettingsFeedback.hidden = false;
      } else {
        setModalError(note);
      }
      return;
    }
    dom.sharedSettingsFeedback.hidden = true;
    state.endpointKeyPresent = { ...state.endpointKeyPresent, [botId]: false };
    paintEndpointKey();
    renderEndpointCard();
    void refreshSharedContext();
  }

  function renderSharedContext({ paintBanner = true } = {}) {
    renderSharedLists();
    renderEndpointCard();
    if (paintBanner) renderStageBanner();
    if (!dom.modal.hidden) {
      const provider = dom.formProvider.value;
      populateModalProviders(provider);
      if (provider === dom.formProvider.value) refreshModalCascade();
      else {
        modalAccountId = "";
        refreshModalCascade({ model: "", effort: "" });
      }
    }
  }

  function applySharedContext(snap) {
    savedApiKeyProbes = new Map();
    state.reservedBotIds = snap.reserved_bot_ids ?? [];
    state.accounts = snap.accounts ?? [];
    state.lineup = snap.lineup ?? {};
    state.oauthConnections = snap.oauth_connections ?? [];
    state.externalProviders = snap.external_providers ?? [];
    state.savedApiConnections = snap.saved_api_connections ?? [];
    state.endpointKeyPresent = snap.endpoint_key_present ?? state.endpointKeyPresent;
    state.providers = Array.isArray(snap.providers)
      ? snap.providers
      : [...new Set([...state.accounts.map((account) => account.provider), ...Object.keys(state.lineup)])]
        .map((provider) => ({ provider, supports_effort: true }));
  }

  async function refreshSharedContext() {
    if (deferSharedContextWhileHidden()) return;
    if (!state.providers || sharedContextLoading) {
      sharedContextQueued = true;
      return;
    }
    sharedContextLoading = true;
    dom.btnRefreshContext.setAttribute("aria-busy", "true");
    try {
      do {
        sharedContextQueued = false;
        // Older bridges may not provide the command. Keep the bootstrap context.
        const snap = await invokeCmd("bots_refresh_context").catch(() => null);
        if (deferSharedContextWhileHidden()) break;
        if (Array.isArray(snap?.accounts)) {
          applySharedContext(snap);
          renderSharedContext();
          if (!dom.modal.hidden) suggestBotId();
        }
      } while (sharedContextQueued);
    } finally {
      sharedContextLoading = false;
      dom.btnRefreshContext.removeAttribute("aria-busy");
    }
  }

  function renderBotsRail() {
    const active = activeBot();
    state.activeBotId = active ? active.id : null;
    const open = !dom.inspector.hidden;
    // A row is marked while its card is open, or where the room has no bots of its own and this one answers.
    const marked = open || !roomMembers().length ? state.activeBotId : null;
    const sig =
      `${activeLocaleCode()}|${marked || ""}|${open}|` +
      state.registry.bots
        .map((b) => `${b.id}:${b.name}:${b.binding.yolo ? 1 : 0}:${b.appearance?.shape || ""}:${b.appearance?.palette || ""}:${faceMood(b)}`)
        .join(";");
    if (sig === lastRailSig) return paintStandings();
    lastRailSig = sig;
    dom.botsCount.textContent = String(state.registry.bots.length);
    const frag = document.createDocumentFragment();
    for (const bot of state.registry.bots) {
      const li = document.createElement("li");
      li.className = "bots-rail-row";
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "bots-item";
      tintByAvatar(btn, bot.appearance);
      btn.dataset.botId = bot.id;
      btn.setAttribute("aria-controls", "bots-inspector");
      btn.setAttribute("aria-expanded", String(open && bot.id === marked));
      if (bot.id === marked) btn.setAttribute("aria-current", "true");
      btn.addEventListener("click", () => openBotCard(bot.id));

      const av = document.createElement("div");
      renderAvatar(av, { ...bot.appearance, mood: faceMood(bot) });

      const meta = document.createElement("div");
      meta.className = "bots-item-meta";
      const name = document.createElement("div");
      name.className = "bots-item-name";
      const nameText = document.createElement("span");
      nameText.textContent = bot.name;
      name.appendChild(nameText);
      if (bot.binding?.yolo) {
        const yoloBadge = document.createElement("span");
        yoloBadge.className = "bots-yolo-badge";
        yoloBadge.textContent = t("bots.yoloBadge", "YOLO");
        name.appendChild(yoloBadge);
      }
      const sub = document.createElement("div");
      sub.className = "bots-item-sub";
      meta.append(name, sub);

      btn.append(av, meta);

      const askBtn = document.createElement("button");
      askBtn.type = "button";
      askBtn.className = "bots-row-edit";
      askBtn.dataset.botAsk = bot.id;
      askBtn.textContent = "@";
      askBtn.title = t("bots.askOnlyAria", "@ {{name}}에게만 말하기", { name: bot.name });
      askBtn.setAttribute("aria-label", askBtn.title);
      askBtn.addEventListener("click", () => askOnly(state.registry.bots.find((one) => one.id === bot.id)));

      li.append(btn, askBtn);
      frag.appendChild(li);
    }
    replaceKeepingFocus(dom.botsList, frag);
    paintStandings();
  }

  /* What a bot is at changes many times a turn, so a row's words change in place: redrawn under the pointer, the row
   * would lose the press. */
  function paintStandings() {
    for (const bot of state.registry.bots) {
      const row = dom.botsList.querySelector(`[data-bot-id="${CSS.escape(bot.id)}"]`);
      const standing = botStanding(bot);
      if (row.dataset.standing !== standing.kind) row.dataset.standing = standing.kind;
      const sub = row.querySelector(".bots-item-sub");
      const said = standingWords(standing);
      if (sub.textContent === said) continue;
      sub.textContent = said;
      sub.title = said;
      row.querySelector(".bot-avatar").title = [bot.name, bot.binding?.yolo && t("bots.yoloBadge", "YOLO"), said].filter(Boolean).join(" · ");
    }
    paintCardState();
    state.channels.forEach(paintRoomLine);
  }

  function standingWords({ words, channelId }) {
    return channelId && channelId !== state.activeChannelId ? `${words} · #${channelLabel(channelId)}` : words;
  }

  /* The card's own line on how its bot stands. When the bot waits for the person, the words lead to what it asks. */
  function paintCardState() {
    const bot = activeBot();
    if (!bot) return dom.activeState.replaceChildren();
    const standing = botStanding(bot);
    const words = standing.kind === "rest" ? t("bots.mentionMoodIdle", "대기 중") : standingWords(standing);
    dom.activeState.dataset.standing = standing.kind;
    const go = standing.kind === "you";
    if (dom.activeState.textContent === words && Boolean(dom.activeState.firstElementChild) === go) return;
    if (!go) return dom.activeState.replaceChildren(words);
    const button = document.createElement("button");
    button.type = "button";
    button.className = "bots-card-go";
    button.textContent = words;
    button.addEventListener("click", () => void goToRequest());
    dom.activeState.replaceChildren(button);
  }

  /* A press on a bot shows its card, and a second press puts the card away. */
  function openBotCard(botId) {
    if (!dom.inspector.hidden && state.activeBotId === botId) return setInspectorOpen(false);
    void selectBot(botId);
    setInspectorOpen(true);
    if (narrowLayout.matches) dom.btnCloseCard.focus();
  }

  async function goToRequest() {
    const card = pendingCard(state.activeBotId);
    if (!card) return;
    if (narrowLayout.matches) setInspectorOpen(false);
    const room = card.channel_id || "ch-main";
    if (room !== state.activeChannelId) await switchChannel(room);
    focusRequest(card.id);
  }

  /* The next message goes to this bot alone, by the @ that says so in every room. */
  function askOnly(bot) {
    setRailOpen(false);
    if (narrowLayout.matches) setInspectorOpen(false);
    dropAskMark();
    for (const tagged of mentionedBots(dom.composerInput.value.trim())) if (tagged !== bot) dropMention(tagged);
    if (!mentionedBots(dom.composerInput.value.trim()).length) return appendMention(bot);
    syncComposerTarget();
    dom.composerInput.focus();
  }

  /* Folded, the list is one line of faces: who waits, works or failed still shows on them. */
  const BOTS_FOLDED_KEY = "zerocode.bots.listFolded";
  function foldBots(folded) {
    dom.btnFoldBots.setAttribute("aria-expanded", String(!folded));
    dom.botsList.classList.toggle("is-folded", folded);
  }

  /* Two bots with one display name cannot be told apart by it, so only then is the ID shown beside the name. */
  function nameIsShared(bot) {
    const key = bot.name.trim().toLowerCase();
    return state.registry.bots.some((other) => other !== bot && other.name.trim().toLowerCase() === key);
  }

  /* What a mention of this bot says: its display name, which is the name the person knows. The ID stands in only for
   * a name that would point at another bot — one two bots share, or one that is another bot's ID. */
  function mentionAlias(bot) {
    const name = bot.name.trim();
    return name && !nameIsShared(bot) && mentionedBots(`@${name}`)[0] === bot ? name : bot.id;
  }

  function recipientName(bot) {
    return nameIsShared(bot) ? `${bot.name} (${bot.id})` : bot.name;
  }

  function appendMention(bot) {
    const prefix = dom.composerInput.value && !dom.composerInput.value.endsWith(" ") ? " " : "";
    dom.composerInput.value += `${prefix}@${mentionAlias(bot)} `;
    dom.composerInput.focus();
    closeMentionPopup();
    syncComposerTarget(true);
  }

  /* Takes a bot's mentions out of the draft, each with the Korean particle on its name. */
  function dropMention(bot) {
    let next = dom.composerInput.value;
    for (const { start, end } of mentionsIn(next).filter((mention) => mention.bot === bot).reverse()) {
      next = next.slice(0, start) + next.slice(end).replace(/^\p{Script=Hangul}* */u, "");
    }
    dom.composerInput.value = next;
  }

  /* Who the next message asks: the bots it names, the whole room or a discussion picked under the box, or the room's
   * own way. A pick holds for one message, so a question to every bot is never asked twice by a button left down. */
  function askOf(tags, members = roomMembers()) {
    if (members.length < 2) return "room";
    if (tags.length) return "one";
    const picked = state.askByChannel.get(state.activeChannelId);
    return picked && picked !== roomDefault() ? picked : "room";
  }

  function pickAsk(ask) {
    dropAskMark();
    for (const bot of mentionedBots(dom.composerInput.value.trim())) dropMention(bot);
    state.askByChannel.set(state.activeChannelId, ask);
    closeMentionPopup();
    syncComposerTarget();
    dom.composerInput.focus();
  }

  /* "One bot" is the list that typing @ opens, reached by a press. An @ nobody finished leaves with the list. */
  let askMark = false;
  function openAskOne() {
    const input = dom.composerInput;
    input.focus();
    if (mentionedBots(input.value.trim()).length) return;
    if (!mentionRange()) {
      const at = input.value.length;
      input.setRangeText(`${at && !/\s$/.test(input.value) ? " " : ""}@`, at, at, "end");
      askMark = true;
      syncComposerTarget();
    }
    renderMentionPopup();
  }

  function dropAskMark() {
    if (!askMark) return;
    askMark = false;
    dom.composerInput.value = dom.composerInput.value.replace(/\s?@$/, "");
    syncComposerTarget();
  }

  function mentionedBots(text) {
    return [...new Set(mentionsIn(text).map(({ bot }) => bot))];
  }

  // Match parse_mentioned_bot_ids: longest alias first, ID before a name of equal length.
  function mentionsIn(text) {
    const ats = [...text.matchAll(/(?<![\p{Alphabetic}\p{N}_])@/gu)];
    if (!ats.length) return [];
    const bots = state.registry.bots;
    const aliases = [
      ...bots.map((bot) => ({ bot, alias: bot.id, flags: "i" })),
      ...bots.map((bot) => ({ bot, alias: bot.name.trim(), flags: "iu" })),
    ].filter(({ alias }) => alias).sort((a, b) => [...b.alias].length - [...a.alias].length)
      .map(({ bot, alias, flags }) => ({
        bot,
        prefix: new RegExp(`^${alias.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}`, flags),
        asciiEnd: /[\x00-\x7f]$/.test(alias),
      }));
    const found = [];
    for (const { index: start } of ats) {
      const suffix = text.slice(start + 1);
      for (const { bot, prefix, asciiEnd } of aliases) {
        const hit = prefix.exec(suffix);
        if (!hit) continue;
        const rest = suffix.slice(hit[0].length);
        // The runtime accepts Korean particles attached to a non-ASCII name.
        if (asciiEnd ? /^[A-Za-z0-9_-]/.test(rest)
          : /^[\p{L}\p{M}\p{N}]/u.test(rest) && !/^\p{Script=Hangul}/u.test(rest)) continue;
        found.push({ bot, start, end: start + 1 + hit[0].length });
        break;
      }
    }
    return found;
  }

  function mentionRange() {
    const { value, selectionStart, selectionEnd } = dom.composerInput;
    if (selectionStart !== selectionEnd) return null;
    const match = /(?:^|\s)@([\p{L}\p{M}\p{N}_-]*)$/u.exec(value.slice(0, selectionStart));
    if (!match) return null;
    const query = match[1];
    const tail = /^[\p{L}\p{M}\p{N}_-]*/u.exec(value.slice(selectionStart))[0];
    return { start: selectionStart - query.length - 1, end: selectionStart + tail.length, query };
  }

  function closeMentionPopup() {
    if (dom.mentionPopup.hidden) return;
    dom.mentionPopup.hidden = true;
    dom.composerInput.removeAttribute("aria-activedescendant");
    dom.composerInput.parentElement.setAttribute("aria-expanded", "false");
    mentionMatches = [];
    mentionPopupSig = "";
    mentionIndex = 0;
  }

  function selectMention(index, scroll = false) {
    mentionIndex = (index + mentionMatches.length) % mentionMatches.length;
    for (const [i, option] of Array.from(dom.mentionPopup.children).entries()) {
      option.setAttribute("aria-selected", String(i === mentionIndex));
    }
    const selected = dom.mentionPopup.children[mentionIndex];
    dom.composerInput.setAttribute("aria-activedescendant", selected.id);
    if (scroll) selected.scrollIntoView({ block: "nearest" });
  }

  function insertMention(bot) {
    const range = mentionRange();
    if (!range || !bot) return;
    const end = range.end + Number(dom.composerInput.value[range.end] === " ");
    dom.composerInput.setRangeText(`@${mentionAlias(bot)} `, range.start, end, "end");
    askMark = false;
    dom.composerInput.focus();
    closeMentionPopup();
    syncComposerTarget(true);
  }

  function mentionMoodLabel(mood) {
    switch (mood) {
      case "thinking":
      case "working": return t("bots.mentionMoodWorking", "작업 중");
      case "waiting": return t("bots.mentionMoodWaiting", "승인 대기");
      case "responded": return t("bots.mentionMoodResponded", "응답 완료");
      case "failed": return t("bots.mentionMoodFailed", "실패");
      case "asleep": return t("bots.mentionMoodAsleep", "절전 중");
      default: return t("bots.mentionMoodIdle", "대기 중");
    }
  }

  function renderMentionPopup(keepSelection = false) {
    const range = document.activeElement === dom.composerInput && mentionRange();
    const query = range ? range.query.toLowerCase() : "";
    const matches = range ? state.registry.bots.filter((bot) =>
      bot.name.toLowerCase().includes(query) || bot.id.toLowerCase().includes(query)) : [];
    if (!matches.length) {
      closeMentionPopup();
      return;
    }
    const selected = keepSelection ? mentionMatches[mentionIndex]?.id : null;
    const sig = JSON.stringify([activeLocaleCode(), matches.map((bot) => [bot.id, bot.name, bot.appearance, faceMood(bot)])]);
    mentionMatches = matches;
    if (sig !== mentionPopupSig) {
      mentionPopupSig = sig;
      dom.mentionPopup.setAttribute("aria-label", t("bots.mentionList", "멘션할 봇"));
      dom.mentionPopup.replaceChildren(...matches.map((bot, index) => {
        const option = document.createElement("div");
        option.className = "bots-mention-option";
        option.id = `mention-option-${index}`;
        option.setAttribute("role", "option");
        option.addEventListener("pointerdown", (ev) => ev.preventDefault());
        option.addEventListener("click", () => insertMention(bot));

        const mood = faceMood(bot);
        const avatar = document.createElement("div");
        avatar.setAttribute("aria-hidden", "true");
        renderAvatar(avatar, { ...bot.appearance, mood });
        const identity = document.createElement("div");
        identity.className = "bots-mention-identity";
        option.dataset.botId = bot.id;
        const name = document.createElement("strong");
        name.textContent = bot.name;
        identity.append(name);
        if (nameIsShared(bot)) {
          const id = document.createElement("span");
          id.textContent = `@${bot.id}`;
          identity.append(id);
        }
        const status = document.createElement("span");
        status.className = "bots-mention-mood";
        status.dataset.mood = mood;
        status.textContent = mentionMoodLabel(mood);
        option.append(avatar, identity, status);
        return option;
      }));
    }
    dom.mentionPopup.hidden = false;
    dom.composerInput.parentElement.setAttribute("aria-expanded", "true");
    selectMention(Math.max(0, matches.findIndex((bot) => bot.id === selected)));
  }

  /* A room is kept under an ASCII id the backend chooses; what the person typed is its name, and the window says the
   * name wherever it would say the id. */
  function channelLabel(channelId) {
    return state.channelNames.get(channelId) || channelId;
  }

  function channelTopic(channelId) {
    const label = channelLabel(channelId);
    const topic = state.rooms.get(channelId)?.topic?.trim();
    return !topic || topic === label || topic === `#${label}` ? "" : topic;
  }

  function rememberChannel(room) {
    if (!room?.id || deletedChannelIds.has(room.id)) return;
    if (!state.channels.includes(room.id)) state.channels.push(room.id);
    if (room.display_name) state.channelNames.set(room.id, room.display_name);
    const prev = state.rooms.get(room.id);
    state.rooms.set(room.id, {
      topic: room.topic ?? "",
      preferences: room.preferences ?? prev?.preferences ?? defaultPreferences(),
      member_bot_ids: room.member_bot_ids ?? [],
      discussion_max_turns: room.discussion_max_turns ?? null,
      extra_round_max_turns: room.extra_round_max_turns ?? null,
      delegation_max_turns: room.delegation_max_turns ?? null,
      saved_memory_seqs: Array.isArray(room.saved_memory_seqs)
        ? [...room.saved_memory_seqs]
        : (prev?.saved_memory_seqs ?? []),
      forked_from: room.forked_from !== undefined ? (room.forked_from ?? null) : (prev?.forked_from ?? null),
    });
  }

  function activeChannelInfo(channelId = state.activeChannelId) {
    return state.rooms.get(channelId) ?? null;
  }

  function positiveIntOrNull(value) {
    return Number.isInteger(value) && value > 0 ? value : null;
  }

  function defaultPreferences() {
    return { mode: "auto", memory: "" };
  }

  // Mode IDs and ordering come from the same catalog the runtime uses to save a room.
  function modeWords(mode) {
    switch (mode) {
      case "free": return [
        t("bots.modeFree", "자유 대화"),
        t("bots.modeFreeHelp", "각자 역할에 맞게 대화에 참여하고 덧붙일 말이 없으면 차례를 넘깁니다."),
      ];
      case "everyone": return [
        t("bots.modeEveryone", "전체 응답"),
        t("bots.modeEveryoneHelp", "진행자를 기다리지 않고 참여 봇마다 한 번씩 답합니다."),
      ];
      case "discuss": return [
        t("bots.startDiscussion", "주제 토론"),
        t("bots.modeDiscussHelp", "먼저 각자 의견을 낸 뒤 서로 검토하고 진행자가 결론과 이견을 정리합니다."),
      ];
      case "delegate": return [
        t("bots.delegationTitle", "업무 분담"),
        t("bots.modeDelegateHelp", "진행자가 역할에 맞게 일을 나누고 담당별 결과와 남은 일을 모읍니다."),
      ];
      case "review": return [
        t("bots.modeReview", "독립 평가"),
        t("bots.modeReviewHelp", "다른 봇의 이번 답변을 보지 않고 평가한 뒤 한곳에서 비교합니다."),
      ];
      default: return [
        t("bots.modeAuto", "자동"),
        t("bots.modeAutoHelp", "진행자가 요청에 따라 직접 답하거나 전체 응답, 토론, 분담을 선택합니다."),
      ];
    }
  }

  function roomDefault(channelId = state.activeChannelId) {
    return activeChannelInfo(channelId)?.preferences?.mode ?? defaultPreferences().mode;
  }

  function roomTurnCaps(info) {
    return {
      discussionMaxTurns: positiveIntOrNull(info?.discussion_max_turns),
      extraRoundMaxTurns: positiveIntOrNull(info?.extra_round_max_turns),
      delegationMaxTurns: positiveIntOrNull(info?.delegation_max_turns),
    };
  }

  function roomAccountSummary(members) {
    return [...new Set(members.map((bot) => botAccountDisplay(bot)).filter(Boolean))].join(", ");
  }

  /* The bots that talk in a room, in its order — the first is the chair — as the bots that still exist. */
  function roomMembers(channelId = state.activeChannelId) {
    const ids = state.rooms.get(channelId)?.member_bot_ids ?? [];
    return ids.map((id) => state.registry.bots.find((bot) => bot.id === id)).filter(Boolean);
  }

  /* A room of two bots or more discusses what the person says to it, unless they tag a bot. */
  function isDiscussionRoom(channelId = state.activeChannelId) {
    return roomMembers(channelId).length >= 2;
  }

  /* The first recipient. The runtime, not the window, schedules subsequent mentions. */
  function composerTarget(tags, members = roomMembers()) {
    return tags[0] || members[0] || activeBot();
  }

  function renderDiscussionCost(members = roomMembers(), tags = mentionedBots(dom.composerInput.value.trim())) {
    const tagged = tags[0];
    const target = composerTarget(tags, members);
    const name = target && recipientName(target);
    const ask = askOf(tags, members);
    const asked = ask === "everyone" || ask === "discuss";
    const send = dom.btnSend.dataset.mode;
    let words = "";
    if (send === "queue" && isQueueHeld(target)) {
      words = t("bots.queueHeld", "{{name}}의 대기 줄이 멈춰 있습니다 · 「다시 보내기」를 눌러야 나갑니다", { name });
    } else if (send === "queue") {
      words = t("bots.queueAfter", "{{name}}의 답이 끝난 뒤 차례로 보냅니다 · 사용량에 포함됩니다", { name });
    } else if (tags.length > 1) {
      words = t("bots.firstRecipient", "@{{name}}에게 먼저 전송 · 다음 후보: {{peers}}", {
        name, peers: tags.slice(1).map((bot) => `@${recipientName(bot)}`).join(", "),
      });
    } else if (tagged) {
      words = t("bots.costTagged", "@{{name}}만 응답 · 1턴", { name });
    } else if (asked && send === "locked") {
      words = ask === "discuss" ? t("bots.discussAfter", "지금 하는 답이 끝나면 토론을 시작할 수 있습니다")
        : t("bots.everyoneAfter", "지금 하는 답이 끝나면 모두에게 보낼 수 있습니다");
    } else if (members.length >= 2 && (asked || roomDefault() !== "auto")) {
      words = modeWords(asked ? ask : roomDefault())[1];
    } else if (members.length >= 2 && waitingCards(state.activeChannelId).some((card) => card.kind === "question")) {
      words = t("bots.chairNotAnswer", "여기 쓴 글은 진행자 {{chair}}에게 갑니다 · 질문에는 위 카드에서 답해 주세요", { chair: name });
    } else if (members.length >= 2) {
      words = t("bots.chairRecipient", "진행자 {{chair}}에게 전송", { chair: name });
    } else if (target && !members.length && state.activeChannelId !== "ch-main") {
      words = t("bots.unassignedRoomHint", "참여 봇 미지정 · {{name}}에게 전송 (방 설정에서 봇 추가)", { name });
    } else if (target) {
      words = t("bots.directRecipient", "{{name}}에게 전송", { name });
    }
    dom.discussionCost.hidden = !words;
    if (dom.discussionCost.textContent !== words) dom.discussionCost.textContent = words;
    const recipients = tags.length ? tags : members;
    const shared = (state.composerAttachments.length || state.composerVaultNotes.length) && recipients.length > 1;
    dom.attachmentAudience.hidden = !shared;
    const notice = shared ? t("bots.sharedAttachments", "첨부 자료를 받을 수 있는 봇 · {{names}}", {
      names: recipients.map(recipientName).join(", "),
    }) : "";
    if (dom.attachmentAudience.textContent !== notice) dom.attachmentAudience.textContent = notice;
    const caps = roomTurnCaps(activeChannelInfo());
    const details = tagged ? tags.map((bot) => `@${recipientName(bot)} · ${botAccountDisplay(bot)}`).join(" / ")
      : members.length < 2 ? ""
        : (caps.discussionMaxTurns !== null && caps.delegationMaxTurns !== null)
          ? t("bots.costDiscussionHint", "진행자({{chair}})가 혼자 답하거나 모두에게 묻고, 주제면 토론(최대 {{turns}}턴)·업무면 분담(최대 {{delegateTurns}}턴)합니다 · 사용 계정: {{accounts}} · 한 봇만 부르려면 @태그", {
            chair: name,
            turns: caps.discussionMaxTurns,
            delegateTurns: caps.delegationMaxTurns,
            accounts: roomAccountSummary(members),
          })
          : t("bots.costDiscussionHintNoCaps", "진행자({{chair}})가 혼자 답하거나 모두에게 묻고, 주제면 토론·업무면 분담합니다 · 사용 계정: {{accounts}} · 한 봇만 부르려면 @태그", {
            chair: name,
            accounts: roomAccountSummary(members),
          });
    const activeMode = roomDefault();
    const cap = activeMode === "delegate" ? caps.delegationMaxTurns
      : activeMode === "discuss" ? caps.discussionMaxTurns : members.length;
    const cost = tagged || members.length < 2 || activeMode === "auto" || !cap ? details
      : t("bots.modeCost", "{{description}} 최대 {{count}}턴 · 사용 계정 {{accounts}}", {
        description: modeWords(activeMode)[1], count: cap, accounts: roomAccountSummary(members),
      });
    dom.roomCostDetails.hidden = !cost;
    if (dom.roomCostDetails.textContent !== cost) dom.roomCostDetails.textContent = cost;
  }

  /* The person's `+1 round` sits under a conclusion (even if trailing `discussion_skip` or `turn_stopped` rows follow
   * it), and says what it can cost before it is pressed. */
  function renderMoreRound() {
    let lastNonSkip = null;
    for (let at = state.messages.length - 1; at >= 0; at -= 1) {
      const msg = state.messages[at];
      if (msg?.kind !== "discussion_skip" && msg?.kind !== "turn_stopped" && msg?.kind !== "ide_work") {
        lastNonSkip = msg;
        break;
      }
    }
    const members = roomMembers();
    const shown = members.length >= 2 && lastNonSkip?.kind === "discussion_conclusion";
    dom.btnMoreRound.hidden = !shown;
    if (!shown) return;
    const caps = roomTurnCaps(activeChannelInfo());
    const running = state.roundActions.has(state.activeChannelId);
    dom.btnMoreRound.textContent = running
      ? t("bots.moreRoundRunning", "토론 중…")
      : caps.extraRoundMaxTurns !== null
        ? t("bots.moreRound", "+1바퀴 더 (최대 {{turns}}턴)", { turns: caps.extraRoundMaxTurns })
        : t("bots.moreRoundNoCap", "+1바퀴 더");
    dom.btnMoreRound.disabled = isChannelLocked(state.activeChannelId);
    dom.btnMoreRound.setAttribute("aria-busy", String(running));
  }

  async function moreRound(ev) {
    const channel_id = state.activeChannelId;
    if (!isDiscussionRoom(channel_id) || isChannelLocked(channel_id)) return;
    clearCancelledStreamsForChannel(channel_id);
    state.roundActions.add(channel_id);
    syncSendButtonState();
    try {
      const out = await invokePerson("bots_discussion_round", { channel_id }, ev);
      if (state.activeChannelId === channel_id) {
        for (const msg of out?.peer_replies ?? []) appendMessageIfNew(msg);
      }
      refreshUsageFromOutput(channel_id, out);
    } catch (err) {
      if (state.activeChannelId === channel_id) dom.compileInfo.textContent = plainError(err);
    } finally {
      endChannelStream(channel_id);
      state.roundActions.delete(channel_id);
      syncSendButtonState();
    }
  }

  /* Draws the buttons of `host` anew and puts the keyboard back on the one it stood on, so a press that redraws its own
   * button does not drop the person's place to the page. */
  function replaceKeepingFocus(host, buttons) {
    const focused = document.activeElement;
    const key = host.contains(focused) && ["data-bot-id", "data-bot-ask", "data-bot-chair", "data-channel-id", "data-channel-edit", "data-channel-delete", "data-answer-room", "data-go-room"]
      .find((attr) => focused.hasAttribute(attr));
    host.replaceChildren(buttons);
    if (key) host.querySelector(`[${key}="${CSS.escape(focused.getAttribute(key))}"]`)?.focus({ preventScroll: true });
  }

  function renderWorkspaceChip() {
    if (!dom.roomWorkspaceChip) return;
    const ctx = state.workspaceContext;
    const branch = ctx?.branch || ctx?.workspace_name || "";
    if (!branch) {
      dom.roomWorkspaceChip.hidden = true;
      dom.roomWorkspaceChip.textContent = "";
      return;
    }
    const dirty = (ctx?.modified_count ?? 0) + (ctx?.untracked_count ?? 0);
    dom.roomWorkspaceChip.textContent = dirty > 0
      ? t("bots.workspaceChipDirty", "{{branch}} · 변경 {{count}}개", { branch, count: dirty })
      : branch;
    const hot = Array.isArray(ctx?.hot_files) && ctx.hot_files.length ? ctx.hot_files.join(", ") : "";
    if (ctx.workspace_name && ctx.workspace_name !== branch) dom.roomWorkspaceChip.append(` · ${ctx.workspace_name}`);
    if (hot) dom.roomWorkspaceChip.append(` · ${hot}`);
    dom.roomWorkspaceChip.hidden = false;
  }

  async function refreshWorkspaceContext(channelId = state.activeChannelId) {
    if (!channelId) return;
    const current = currentChannelRead(channelId);
    try {
      const ctx = await invokeCmd("bots_workspace_context", { channel_id: channelId }).catch(() => null);
      if (!current()) return;
      state.workspaceContext = ctx || null;
      renderWorkspaceChip();
    } catch {
      if (current()) {
        state.workspaceContext = null;
        renderWorkspaceChip();
      }
    }
  }

  function renderDiscussionProgress() {
    if (!dom.roomProgress || !dom.roomProgressText || !dom.roomProgressFill) return;
    const progress = state.discussionProgressByChannel.get(state.activeChannelId);
    if (!progress || progress.phase === "done" || progress.phase === "stopped") {
      dom.roomProgress.hidden = true;
      dom.roomProgressText.textContent = "";
      dom.roomProgressFill.style.inlineSize = "0%";
      return;
    }
    const done = Number(progress.completed ?? 0);
    const total = Number(progress.total ?? 0);
    let text = "";
    let pct = total > 0 ? Math.min(100, Math.round((done / total) * 100)) : 0;
    if (progress.phase === "opening") {
      text = t("bots.discussionOpening", "토론 중 · {{done}}/{{total}}명 응답", { done, total });
    } else if (["replies", "conversation", "review"].includes(progress.phase)) {
      text = t("bots.roomReplies", "각자 답변 중 · {{done}}/{{total}}명 응답", { done, total });
    } else if (progress.phase === "rebuttal") {
      text = t("bots.discussionRebuttal", "서로 의견 조율 중 · {{done}}/{{total}}", { done, total });
    } else if (progress.phase === "synthesizing") {
      text = t("bots.discussionSynthesizing", "결론 정리 중…");
      pct = 100;
    } else {
      dom.roomProgress.hidden = true;
      return;
    }
    dom.roomProgressText.textContent = text;
    dom.roomProgressFill.style.inlineSize = `${pct}%`;
    dom.roomProgress.hidden = false;
  }

  /* What goes on in the room, in one sentence: what waits for the person, then what runs, then the work last given to
   * the IDE. A discussion's own line stands beside it, so it is silent while that one speaks. */
  function roomSentence() {
    const channelId = state.activeChannelId;
    const cards = waitingCards(channelId);
    if (cards.length) return ["you", waitingWords(cards)];
    if (!dom.roomProgress.hidden) return ["rest", ""];
    const plan = stoppablePlan(channelId);
    const split = plan && delegationView(plan);
    if (split?.phase === "live" && split.members.some((member) => member.state === "working" || member.state === "waiting")) {
      return ["busy", t("bots.roomShares", "업무 분담 {{total}}건 중 {{done}}건 끝", { total: split.total, done: split.done })];
    }
    const running = runningWords(channelId);
    if (running) return ["busy", running];
    const work = workFacts.get(workKey(newestWork()));
    return work ? [work.active ? "busy" : "rest", workSentence(work)] : ["rest", channelTopic(channelId) ? "" : roomAnswerer()];
  }

  /* Who a message to this room asks when it names nobody: the chair, or the only bot. */
  function roomAnswerer() {
    const members = roomMembers();
    if (members.length === 1) return recipientName(members[0]);
    return members.length && hasChair() ? `${t("bots.roomChair", "진행자")} ${recipientName(members[0])}` : "";
  }

  function runningWords(channelId) {
    const busy = activeTurnBotsInChannel(channelId)
      .filter((bot) => botStanding(bot).kind === "busy" && !state.cancelledStreams.has(streamKey(channelId, bot.id)));
    if (busy.length > 1) return t("bots.roomReplying", "{{count}}명이 답하는 중", { count: busy.length });
    if (busy.length) return botDoing(recipientName(busy[0]), botStanding(busy[0]).words);
    return state.backgroundActiveByChannel.get(channelId) ? t("bots.roomNextTurn", "다음 차례를 준비하는 중") : "";
  }

  /* A room's line in the list: what waits for the person or runs there, else the last thing said. The open room says
   * the first two in its own bar. */
  function roomLine(channelId) {
    if (channelId !== state.activeChannelId) {
      const cards = waitingCards(channelId);
      if (cards.length) return ["you", waitingWords(cards)];
      const running = runningWords(channelId);
      if (running) return ["busy", running];
    }
    const last = state.lastLines.get(channelId);
    return ["rest", last ? `${last.kind === "human" ? t("bots.youLabel", "나") : botName(last.sender_id)}: ${lineWords(last)}`
      : t("bots.emptyTranscript", "아직 대화가 없습니다")];
  }

  /* Painted in place, as a bot's row is: drawn again under the pointer, the row would lose the press. */
  function paintRoomLine(channelId) {
    const row = dom.channelsList.querySelector(`.bots-channel-btn[data-channel-id="${CSS.escape(channelId)}"]`);
    if (!row) return;
    const [standing, words] = roomLine(channelId);
    if (row.dataset.standing !== standing) row.dataset.standing = standing;
    const line = row.querySelector(".bots-item-sub");
    if (line.textContent !== words) line.title = line.textContent = words;
    const at = state.lastLines.get(channelId)?.created_at_ms;
    const clock = at ? formatTime(sameDay(at, Date.now()) ? "clock" : "date", at) : "";
    const time = row.querySelector(".bots-channel-time");
    if (time.textContent !== clock) time.textContent = clock;
  }

  function workSentence(work) {
    return [
      work.active ? t("bots.ideWorking", "IDE에서 작업 중") : t("bots.ideWork", "IDE 작업"),
      work.changed ? t("bots.workChanged", "변경 파일 {{count}}개", { count: work.changed }) : "",
      !(work.checked > 0) ? t("bots.workUntested", "현재 버전 검사 결과 미확인")
        : work.passed === work.checked ? t("bots.checksPassed", "검사 {{count}}개 모두 통과", { count: work.checked })
          : t("bots.checksSome", "검사 {{checked}}개 중 {{passed}}개 통과", work),
      work.partial ? t("bots.workPartial", "일부 기록만 확인") : "",
    ].filter(Boolean).join(" · ");
  }

  function renderRoomStatus() {
    const [standing, words] = roomSentence();
    dom.roomStatusText.dataset.standing = standing;
    if (dom.roomStatusText.textContent === words) return;
    dom.roomStatusText.textContent = words;
    dom.roomStatusText.title = words;
  }

  // A live event can arrive before an earlier snapshot returns, even before the frame that paints it.
  let activeSnapshot = null;
  let shownSnapshot = null;
  async function rehydrateActiveChannelSnapshot(channelId = state.activeChannelId) {
    if (!channelId || channelId !== state.activeChannelId) return;
    const request = { channelId, current: currentChannelRead(channelId), updatedBots: new Set() };
    // A snapshot taken during Stop may still list the old turn or omit it before it finishes.
    for (const botId of state.stopActions) {
      if (matchesTurnChannel(botId, channelId)) request.updatedBots.add(botId);
    }
    activeSnapshot = request;
    const read = () => invokeCmd("bots_active_turns_snapshot", { channel_id: channelId });
    let snap;
    try {
      snap = await read();
    } catch {
      // Only replace a skipped focus read. Keep the live changes recorded since the first call.
      if (request.focusSuppressed && activeSnapshot === request && shownSnapshot === request
        && !document.hidden && request.current() && !deletedChannelIds.has(channelId)) {
        snap = await read().catch(() => null);
        if (shownSnapshot !== request || document.hidden) snap = null;
      }
    }
    if (activeSnapshot !== request) return;
    activeSnapshot = null;
    if (!snap || typeof snap !== "object" || !request.current()
      || (snap.channel_id && snap.channel_id !== channelId) || deletedChannelIds.has(channelId)) return;

    if (Array.isArray(snap.streams)) {
      for (const [key, stream] of channelStreamEntries(channelId)) {
        if (!request.updatedBots.has(stream.botId)) state.liveStreams.delete(key);
      }
      for (const [botId, room] of state.turnChannels) {
        if (room !== channelId || request.updatedBots.has(botId) || snap.streams.some((s) => s?.bot_id === botId)) continue;
        state.turnChannels.delete(botId);
        state.stoppingBots.delete(botId);
        if (isTurnMood(state.moods[botId])) state.moods[botId] = "idle";
      }
      for (const s of snap.streams) {
        if (!s?.bot_id || (s.channel_id && s.channel_id !== channelId) || request.updatedBots.has(s.bot_id)) continue;
        if (!matchesTurnChannel(s.bot_id, channelId)) continue;
        const key = streamKey(channelId, s.bot_id);
        if (s.stopping) {
          state.moods[s.bot_id] = "working";
          state.turnChannels.set(s.bot_id, channelId);
          state.cancelledStreams.add(key);
          state.stoppingBots.add(s.bot_id);
          continue;
        }
        // A snapshot requested after Stop can contain a new routine.
        state.cancelledStreams.delete(key);
        state.stoppingBots.delete(s.bot_id);
        state.activityByBot.set(s.bot_id, s.activity);
        if (s.mood) {
          state.moods[s.bot_id] = s.mood;
          if (isTurnMood(s.mood)) state.turnChannels.set(s.bot_id, channelId);
          else state.turnChannels.delete(s.bot_id);
        }
        state.liveStreams.set(key, {
          channelId,
          botId: s.bot_id,
          startedAt: s.started_at_ms,
          text: s.live_text || "",
          activity: s.activity || null,
          activityTarget: s.activity_target || null,
          rested: false,
        });
      }
    }

    if ("discussion_progress" in snap || Array.isArray(snap.streams)) {
      const dp = snap.discussion_progress;
      const phase = dp?.phase ?? dp?.discussion_phase;
      if (phase && !["done", "stopped"].includes(phase)) {
        state.discussionProgressByChannel.set(channelId, {
          phase,
          completed: dp.completed ?? dp.discussion_completed ?? 0,
          total: dp.total ?? dp.discussion_total ?? 0,
          activeBotIds: dp.active_bot_ids ?? [],
        });
      } else {
        state.discussionProgressByChannel.delete(channelId);
      }
    }

    if (Array.isArray(snap.pending_approvals) && !request.approvalsChanged) {
      const others = state.approvals.filter((a) => (a.channel_id || "ch-main") !== channelId);
      state.approvals = [...others, ...snap.pending_approvals];
    }

    // Streams and discussion progress are live facts. Only a relay between turns needs the snapshot flag.
    state.backgroundActiveByChannel.set(channelId, Boolean(snap.background_active && !snap.streams?.length
      && !snap.discussion_progress && !snap.pending_approvals?.length && !request.updatedBots.size));
    state.seenUsageSeqsByChannel.delete(channelId);
    saveChannelDraft(channelId);

    if (!document.hidden) {
      syncLiveStreamBanner();
      renderDiscussionProgress();
      renderRoomStatus();
      renderApprovals();
      renderBotsRail();
      renderStageBanner();
      syncSendButtonState();
    } else {
      state.dirtyWhileHidden = true;
    }
  }

  function formatRollupUsd(value) {
    if (!Number.isFinite(value)) return "";
    return value > 0 && value < 0.01 ? value.toFixed(4) : value.toFixed(2);
  }

  function renderRoomUsageRollup(channelId = state.activeChannelId) {
    if (!dom.roomUsageRollup) return;
    const rollup = state.usageRollupByChannel.get(channelId);
    const totalTurns = Number(rollup?.total_turns ?? 0);
    if (!rollup || totalTurns <= 0) {
      dom.roomUsageRollup.hidden = true;
      dom.roomUsageRollup.textContent = "";
      return;
    }
    const lang = activeLocaleCode();
    const input = Number(rollup.total_input_tokens ?? 0);
    const output = Number(rollup.total_output_tokens ?? 0);
    const cached = Number(rollup.total_cached_tokens ?? 0);
    const totalTokens = input + output;
    const tokensText = totalTokens.toLocaleString(lang);
    const unpriced = Number(rollup.unpriced_turns ?? 0);
    let label = "";
    if (rollup.estimated_cost_usd != null) {
      const cost = formatRollupUsd(Number(rollup.estimated_cost_usd));
      label = unpriced > 0
        ? t("bots.usageRollupCostWithUnpriced", "{{tokens}} 토큰 · 약 ${{cost}} (+미집계 {{count}}건)", {
          tokens: tokensText,
          cost,
          count: unpriced.toLocaleString(lang),
        })
        : t("bots.usageRollupCost", "{{tokens}} 토큰 · 약 ${{cost}}", {
          tokens: tokensText,
          cost,
        });
    } else {
      label = t("bots.usageRollupUnpriced", "{{tokens}} 토큰 · 비용 미집계", {
        tokens: tokensText,
      });
    }
    const lines = [
      t("bots.usageRollupTooltipSummary", "총 {{turns}}턴 · 입력 {{input}} · 출력 {{output}} · 캐시 {{cached}}", {
        turns: totalTurns.toLocaleString(lang),
        input: input.toLocaleString(lang),
        output: output.toLocaleString(lang),
        cached: cached.toLocaleString(lang),
      }),
    ];
    for (const row of rollup.by_bot ?? []) {
      const botTokens = (Number(row.input_tokens ?? 0) + Number(row.output_tokens ?? 0)).toLocaleString(lang);
      const turns = Number(row.turns ?? 0).toLocaleString(lang);
      if (row.estimated_cost_usd != null) {
        lines.push(t("bots.usageRollupBotLineCost", "{{bot}}: {{tokens}} 토큰 ({{turns}}턴) · 약 ${{cost}}", {
          bot: botName(row.bot_id),
          tokens: botTokens,
          turns,
          cost: formatRollupUsd(Number(row.estimated_cost_usd)),
        }));
      } else {
        lines.push(t("bots.usageRollupBotLineUnpriced", "{{bot}}: {{tokens}} 토큰 ({{turns}}턴) · 비용 미집계", {
          bot: botName(row.bot_id),
          tokens: botTokens,
          turns,
        }));
      }
    }
    dom.roomUsageRollup.textContent = [label, ...lines].join("\n");
    dom.roomUsageRollup.hidden = false;
  }

  const MAX_USAGE_SEQ_GUARD = 16;

  function hasRefreshedUsageSeq(channelId, seq) {
    if (!channelId || typeof seq !== "number") return false;
    return Boolean(state.seenUsageSeqsByChannel.get(channelId)?.has(seq));
  }

  function markUsageSeqRefreshed(channelId, seq) {
    if (!channelId || typeof seq !== "number") return;
    let seen = state.seenUsageSeqsByChannel.get(channelId);
    if (!seen) state.seenUsageSeqsByChannel.set(channelId, (seen = new Set()));
    if (seen.has(seq)) return;
    while (seen.size >= MAX_USAGE_SEQ_GUARD) {
      const oldest = seen.values().next().value;
      seen.delete(oldest);
    }
    seen.add(seq);
  }

  function refreshUsageForCompletionSeqs(channelId, seqs, force = false) {
    if (!channelId || channelId !== state.activeChannelId) return;
    const numericSeqs = (seqs || []).filter((seq) => typeof seq === "number");
    if (!force && numericSeqs.length > 0 && numericSeqs.every((seq) => hasRefreshedUsageSeq(channelId, seq))) {
      return;
    }
    for (const seq of numericSeqs) markUsageSeqRefreshed(channelId, seq);
    void refreshChannelUsageRollup(channelId);
  }

  function refreshUsageFromOutput(channelId, out) {
    const messages = Array.isArray(out?.peer_replies)
      ? out.peer_replies
      : [out?.bot_message ?? out?.message ?? out];
    refreshUsageForCompletionSeqs(channelId, messages.map((m) => m?.seq));
  }

  async function refreshChannelUsageRollup(channelId = state.activeChannelId) {
    if (!channelId || channelId !== state.activeChannelId) return;
    const read = ++usageRead;
    const current = currentChannelRead(channelId);
    let rollup = null;
    try {
      rollup = await invokeCmd("bots_channel_usage_rollup", { channel_id: channelId });
    } catch {
      rollup = null;
    }
    if (!current() || read !== usageRead) return;
    if (!rollup) state.seenUsageSeqsByChannel.delete(channelId);
    if (rollup) state.usageRollupByChannel.set(channelId, rollup);
    else state.usageRollupByChannel.delete(channelId);
    renderRoomUsageRollup(channelId);
  }

  function renderRoomForkBadge() {
    if (!dom.roomForkBadge) return;
    const forked = activeChannelInfo()?.forked_from;
    if (!forked?.channel_id) {
      dom.roomForkBadge.hidden = true;
      dom.roomForkBadge.textContent = "";
      dom.roomForkBadge.removeAttribute("title");
      return;
    }
    const sourceLabel = channelLabel(forked.channel_id);
    const exists = state.channels.includes(forked.channel_id) && !deletedChannelIds.has(forked.channel_id);
    dom.roomForkBadge.textContent = t("bots.forkedFromBadge", "#{{source}}에서 분기됨", { source: sourceLabel });
    dom.roomForkBadge.title = t("bots.forkedFromTitle", "#{{source}}의 메시지 #{{seq}}에서 분기됨 · 클릭해 이동", {
      source: sourceLabel,
      seq: forked.seq ?? 0,
    });
    dom.roomForkBadge.disabled = !exists;
    dom.roomForkBadge.hidden = false;
  }

  function roomMemberMood(bot) {
    return isBotRunningInChannel(bot, state.activeChannelId) ? faceMood(bot) : "idle";
  }

  function roomAvatar(bot, mood) {
    const avatar = document.createElement("span");
    renderAvatar(avatar, { ...bot?.appearance, mood });
    return avatar;
  }

  /* A room's bots as the few faces that fit beside its name. */
  function roomFaces(members) {
    const faces = document.createElement("span");
    faces.className = "bots-room-faces";
    faces.setAttribute("aria-hidden", "true");
    faces.append(...members.slice(0, 4).map((bot) => roomAvatar(bot, "idle")));
    return faces;
  }

  /* The one bar over the talk: the room's name, how it stands, and its bots behind their faces. Redrawn only when
   * something it shows changed, so a streaming turn leaves a hovered row be. */
  let roomBarSig = "";
  function renderRoomBar() {
    const members = roomMembers();
    for (const part of [dom.roomRoster, dom.roomDetails, dom.btnRoomSettings]) part.hidden = !state.registry.bots.length;
    renderRoomForkBadge();
    renderWorkspaceChip();
    renderRoomUsageRollup();
    renderDiscussionProgress();
    renderRoomStatus();
    const room = state.rooms.get(state.activeChannelId);
    const label = channelLabel(state.activeChannelId);
    const mode = roomDefault();
    const sig = [state.activeChannelId, mode, label, room?.topic ?? "", document.documentElement.lang,
      ...members.map((bot) => [bot.id, recipientName(bot), bot.appearance?.shape, bot.appearance?.palette, roomMemberMood(bot)].join(":"))].join("|");
    if (sig === roomBarSig) return;
    roomBarSig = sig;
    dom.roomLabel.textContent = `#${label}`;
    dom.roomTopic.textContent = channelTopic(state.activeChannelId);
    dom.roomTopic.title = dom.roomTopic.textContent;
    dom.btnRoomMembers.replaceChildren(roomFaces(members), t("bots.membersCount", "봇 {{count}}명", { count: members.length }));
    const chaired = members.length > 1 && hasChair();
    const rows = document.createDocumentFragment();
    members.forEach((bot, index) => {
      const row = document.createElement("li");
      row.dataset.botId = bot.id;
      const name = document.createElement("span");
      name.textContent = recipientName(bot);
      row.append(roomAvatar(bot, roomMemberMood(bot)), name);
      if (chaired && index === 0) {
        const role = document.createElement("span");
        role.className = "bots-room-chair";
        role.textContent = t("bots.roomChair", "진행자");
        row.appendChild(role);
      } else if (chaired && members.length <= state.maxRoomMembers) {
        const promote = document.createElement("button");
        promote.type = "button";
        promote.className = "bots-btn bots-btn-ghost";
        promote.dataset.botChair = bot.id;
        promote.textContent = t("bots.roomPromote", "진행자로 바꾸기");
        promote.setAttribute("aria-label", `${recipientName(bot)}: ${promote.textContent}`);
        promote.addEventListener("click", (ev) => void promoteMember(bot.id, ev));
        row.appendChild(promote);
      }
      rows.appendChild(row);
    });
    replaceKeepingFocus(dom.roomMembers, rows);
    dom.roomMembersHelp.textContent = chaired
      ? t("bots.chairHelp", "진행자는 @ 없이 보낸 말을 먼저 받고, 토론의 결론을 정리합니다.")
      : members.length ? "" : t("bots.membersNone", "아직 이 방에 넣은 봇이 없습니다.");
    dom.roomMembersHelp.hidden = !dom.roomMembersHelp.textContent;
  }

  /* Saves what a room carries; what the change leaves out stays as it was. */
  async function saveRoom(channel_id, { display_name, topic, member_bot_ids: members, preferences }, ev) {
    const room = state.rooms.get(channel_id);
    // Sending the inherited roster back would turn a topic edit into a membership choice.
    const unchanged = members.length === room?.member_bot_ids.length
      && members.every((id, i) => id === room.member_bot_ids[i]);
    const saved = channel_id
      ? await invokePerson("bots_update_channel_meta", {
        channel_id,
        display_name: display_name && display_name !== state.channelNames.get(channel_id) ? display_name : null,
        topic: topic ?? room?.topic ?? "",
        member_bot_ids: unchanged ? null : members,
        ...(preferences && { preferences }),
      }, ev)
      : await invokePerson("bots_create_room", { name: display_name, topic, member_bot_ids: members, ...(preferences && { preferences }) }, ev);
    rememberChannel(saved);
    renderChannels();
    renderStageBanner();
    syncSendButtonState();
    return saved;
  }

  async function promoteMember(botId, ev) {
    const ids = roomMembers().map((bot) => bot.id);
    try {
      await saveRoom(state.activeChannelId, { member_bot_ids: [botId, ...ids.filter((id) => id !== botId)] }, ev);
      // The pressed button went with the old order.
      if (document.activeElement === document.body) dom.btnRoomMembers.focus();
    } catch (err) {
      dom.compileInfo.textContent = plainError(err);
    }
  }

  function showRoomHint(words) {
    dom.roomModalHint.dataset.refused = words;
    dom.roomModalHint.hidden = !words;
    dom.roomModalHint.textContent = words
      ? plainRoomError(words, t("bots.errChannelBusy", "진행 중인 대화가 끝나야 방을 삭제할 수 있습니다.")) : "";
    dom.roomModalName?.setAttribute("aria-invalid", String(Boolean(words && /channel name/i.test(words))));
  }

  function showRoomDuplicate(existingId) {
    roomDuplicateTargetId = existingId || "";
    dom.roomDupText.textContent = t("bots.errChannelAlreadyExists", "이미 있는 방입니다");
    dom.roomDupBanner.hidden = !roomDuplicateTargetId;
  }

  function draftPreferences() {
    return { mode: dom.roomMode.value || openedPreferences?.mode || defaultPreferences().mode, memory: dom.roomMemory.value };
  }

  function roomPreferenceChange() {
    const value = draftPreferences();
    return openedPreferences && (value.mode !== openedPreferences.mode || value.memory !== openedPreferences.memory)
      ? { expected: openedPreferences, value } : null;
  }

  // Preserve what was typed. Show the saved version so the person can reconcile
  // a conflicting change without leaving the editor or copying out the draft.
  function compareRoomNotes(channelId, current) {
    const room = state.rooms.get(channelId);
    if (!room || !current) return;
    const draft = draftPreferences();
    if (draft.mode === openedPreferences.mode) dom.roomMode.value = current.mode;
    if (draft.memory === openedPreferences.memory) dom.roomMemory.value = current.memory;
    room.preferences = openedPreferences = current;
    dom.roomNotes.open = true;
    dom.savedRoomNotes.hidden = false;
    dom.savedRoomNotes.querySelector("p").textContent = [modeWords(current.mode)[0], current.memory].filter(Boolean).join("\n");
    dom.btnRoomModalSave.textContent = t("bots.saveReviewed", "검토한 내용 저장");
    dom.roomModalShareNote.hidden = state.roomDraft.length < 2 || startsTogether(dom.roomMode.value);
    syncRoomPreferences();
    renderStageBanner();
    syncSendButtonState();
  }

  function syncRoomPreferences() {
    dom.roomModeField.hidden = !state.roomModes.length;
    dom.roomNotes.hidden = !state.roomModes.length;
    dom.roomModeHelp.textContent = state.roomDraft.length < 2
      ? t("bots.modeNeedsGroup", "두 명 이상이 참여할 때 적용됩니다. @로 지정하면 그 봇이 받습니다.")
      : modeWords(dom.roomMode.value)[1];
    const bytes = utf8Len(dom.roomMemory.value);
    const limit = state.maxMemoryBytes;
    dom.roomMemorySize.textContent = limit ? `${bytes.toLocaleString()} / ${limit.toLocaleString()} B` : "";
    dom.roomMemory.setAttribute("aria-invalid", String(Boolean(limit && bytes > limit)));
  }

  function renderRoomModeOptions(selected) {
    dom.roomMode.replaceChildren(...state.roomModes.map(({ id }) => new Option(modeWords(id)[0], id)));
    dom.roomMode.value = selected;
    syncRoomPreferences();
  }

  function roomModalSnapshot() {
    return JSON.stringify({
      name: dom.roomModalName.value,
      topic: dom.roomModalTopic.value,
      members: state.roomDraft,
      preferences: draftPreferences(),
    });
  }

  function isRoomModalDirty() {
    return !dom.roomModal.hidden && roomModalSnapshot() !== roomInitialSnapshot;
  }

  function renderRoomPicks() {
    dom.roomModalPicksLabel.textContent = t("bots.roomMembersLabel", "참여 봇 {{count}}개 · 직접 선택은 최대 {{max}}개", {
      count: state.roomDraft.length, max: state.maxRoomMembers,
    });
    if (dom.btnRoomPickAll) {
      const selectable = Math.min(state.registry.bots.length, state.maxRoomMembers);
      dom.btnRoomPickAll.hidden = selectable < 2;
      const allPicked = state.roomDraft.length >= selectable && selectable > 0;
      dom.btnRoomPickAll.textContent = allPicked
        ? t("bots.roomPickClear", "선택 해제")
        : t("bots.roomPickAll", "전체 선택");
    }
    const picks = document.createDocumentFragment();
    for (const bot of state.registry.bots) {
      const at = state.roomDraft.indexOf(bot.id);
      const pick = document.createElement("button");
      pick.type = "button";
      pick.className = at >= 0 ? "bots-room-chip is-picked" : "bots-room-chip";
      pick.setAttribute("aria-pressed", String(at >= 0));
      pick.dataset.botId = bot.id;
      pick.textContent = at >= 0 ? `${at + 1} · ${recipientName(bot)}` : recipientName(bot);
      pick.addEventListener("click", () => {
        state.roomDraft = at >= 0 ? state.roomDraft.filter((id) => id !== bot.id) : [...state.roomDraft, bot.id];
        renderRoomPicks();
      });
      picks.appendChild(pick);
    }
    replaceKeepingFocus(dom.roomModalPicks, picks);
    dom.roomModalShareNote.hidden = state.roomDraft.length < 2 || startsTogether(dom.roomMode.value);
    syncRoomPreferences();
  }

  function setRoomDeleteConfirming(open) {
    dom.roomDeletePanel.hidden = !open;
    if (!open) pendingDeleteRoomId = null;
    syncRoomModalFooter();
    if (open) dom.roomDeletePanel.scrollIntoView({ block: "nearest" });
  }

  function syncRoomModalFooter() {
    const open = !dom.roomDeletePanel.hidden;
    const saving = Boolean(modalCtrl.active?.saving);
    dom.roomModalName.readOnly = dom.roomModalTopic.readOnly = dom.roomMemory.readOnly = saving;
    dom.roomMode.disabled = saving;
    dom.roomModalPicks.inert = saving;
    dom.roomModalFoot?.classList.toggle("is-confirming-delete", open);
    dom.btnClearRoom.disabled = open || saving;
    dom.btnRoomModalDelete.disabled = open || saving;
    dom.btnRoomModalCancel.disabled = open;
    dom.btnRoomModalSave.disabled = open || saving;
    dom.btnRoomModalSave.setAttribute("aria-busy", String(saving));
  }

  function closeRoomDeleteStrip(restoreFocus = false) {
    setRoomDeleteConfirming(false);
    if (restoreFocus && !dom.btnRoomModalDelete.hidden) {
      dom.btnRoomModalDelete.focus();
    }
  }

  function syncRoomTriggersExpanded(open) {
    dom.btnRoomSettings.setAttribute("aria-expanded", String(open));
  }

  async function openRoomDeletePreview(targetId) {
    if (!targetId || targetId === "ch-main") return;
    roomPreviewRevision += 1;
    const reqRev = roomPreviewRevision;
    pendingDeleteRoomId = null;
    showRoomHint("");
    try {
      const preview = await invokeCmd("bots_channel_delete_preview", { channel_id: targetId });
      if (reqRev !== roomPreviewRevision || dom.roomModal.hidden || editingRoomId !== targetId) return;
      const displayLabel = preview?.display_name || `#${channelLabel(targetId)}`;
      if (preview?.can_delete) {
        dom.roomDeletePanel.dataset.tone = "danger";
        dom.roomDeleteTitle.textContent = t("bots.roomDeleteConfirmTitle", "방 삭제 확인");
        dom.roomDeleteDesc.textContent = t("bots.roomDeleteConfirmDesc", "'{{name}}' 방과 대화 기록 {{count}}건을 영구 삭제합니다. 되돌릴 수 없습니다.", {
          name: displayLabel,
          count: preview.message_count ?? 0,
        });
        dom.btnRoomConfirmDelete.disabled = false;
        pendingDeleteRoomId = targetId;
      } else {
        const reasons = [];
        if ((preview?.active_turn_count ?? 0) > 0 || (preview?.pending_approval_count ?? 0) > 0 || preview?.relay_active) {
          reasons.push(t("bots.roomDeleteBlockedBusy", "진행 중인 대화"));
        }
        if ((preview?.queued_count ?? 0) > 0) {
          reasons.push(t("bots.roomDeleteBlockedQueued", "대기 메시지 {{count}}건", { count: preview.queued_count }));
        }
        if ((preview?.routine_count ?? 0) > 0) {
          reasons.push(t("bots.roomDeleteBlockedRoutines", "연결된 루틴 {{count}}개", { count: preview.routine_count }));
        }
        if (preview?.queue_unavailable) {
          reasons.push(t("bots.roomDeleteBlockedQueueUnavailable", "대기 줄 상태를 확인할 수 없어 삭제할 수 없습니다"));
        }
        if (preview?.routines_unavailable) {
          reasons.push(t("bots.roomDeleteBlockedRoutinesUnavailable", "루틴 상태를 확인할 수 없어 삭제할 수 없습니다"));
        }
        dom.roomDeletePanel.dataset.tone = "warn";
        dom.roomDeleteTitle.textContent = t("bots.roomDeleteBlockedTitle", "지금은 이 방을 삭제할 수 없습니다");
        dom.roomDeleteDesc.textContent = reasons.join(" · ");
        dom.btnRoomConfirmDelete.disabled = true;
        pendingDeleteRoomId = null;
      }
      setRoomDeleteConfirming(true);
      dom.btnRoomCancelDelete.focus();
    } catch (err) {
      if (reqRev !== roomPreviewRevision || dom.roomModal.hidden || editingRoomId !== targetId) return;
      showRoomHint(errorWords(err) || "channel_not_found");
    }
  }

  function openRoomModal(channelId = null, opener = null, { startDelete = false } = {}) {
    if (modalCtrl.active) modalCtrl.forceClose(false);
    roomPreviewRevision += 1;
    editingRoomId = channelId;
    const creating = !channelId;
    const room = creating ? null : state.rooms.get(channelId);
    dom.roomModalTitle.textContent = creating
      ? t("bots.createRoomTitle", "새 방 만들기")
      : t("bots.roomSettings", "방 설정");
    dom.btnRoomModalSave.textContent = creating
      ? t("bots.createRoomSubmit", "방 만들기")
      : t("bots.roomSave", "저장");
    dom.roomModalName.value = creating ? "" : (state.channelNames.get(channelId) ?? "");
    dom.roomModalTopic.value = creating ? "" : (room?.topic ?? "");
    state.roomDraft = creating ? [] : roomMembers(channelId).map((bot) => bot.id);
    openedPreferences = room?.preferences ?? defaultPreferences();
    dom.savedRoomNotes.hidden = true;
    dom.savedRoomNotes.querySelector("p").textContent = "";
    dom.roomMemory.value = openedPreferences.memory;
    dom.roomNotes.open = Boolean(openedPreferences.memory);
    renderRoomModeOptions(openedPreferences.mode);
    dom.btnClearRoom.hidden = creating;
    dom.btnRoomModalDelete.hidden = creating || channelId === "ch-main";
    setRoomDeleteConfirming(false);
    showRoomDuplicate("");
    showRoomHint("");
    renderRoomPicks();
    roomInitialSnapshot = roomModalSnapshot();
    syncRoomTriggersExpanded(true);
    modalCtrl.open({
      backdrop: dom.roomModal,
      modal: dom.roomModalForm,
      syncFooter: syncRoomModalFooter,
      opener,
      initialFocus: creating ? dom.roomModalName : dom.roomModalTopic,
      isDirty: isRoomModalDirty,
      confirmStrip: dom.roomDirtyConfirm,
      btnKeep: dom.btnRoomKeepEditing,
      btnDiscard: dom.btnRoomDiscardClose,
      onEscape: () => {
        if (!dom.roomDeletePanel.hidden) {
          closeRoomDeleteStrip(true);
          return true;
        }
        return false;
      },
      onForceClose: () => {
        roomPreviewRevision += 1;
        editingRoomId = null;
        roomDuplicateTargetId = "";
        setRoomDeleteConfirming(false);
        showRoomDuplicate("");
        showRoomHint("");
        syncRoomTriggersExpanded(false);
      },
    });
    if (startDelete && channelId && channelId !== "ch-main") {
      void openRoomDeletePreview(channelId);
    }
  }

  function closeRoomModal(force = false) {
    if (dom.roomModal.hidden) return;
    if (force) modalCtrl.forceClose(true);
    else modalCtrl.requestClose();
  }

  function bumpChannelClearGen(channelId) {
    if (!channelId) return;
    state.channelClearGen.set(channelId, (state.channelClearGen.get(channelId) || 0) + 1);
  }

  function clearRoomClearError() {
    if (!dom.roomClearError) return;
    dom.roomClearError.textContent = "";
    dom.roomClearError.hidden = true;
  }

  function closeClearRoomPanel() {
    pendingClearRoomId = null;
    pendingClearRoomName = "";
    clearRoomClearError();
    dom.roomClearPanel.hidden = true;
  }

  function paintClearRoomTitle() {
    if (!dom.roomClearTitle || !pendingClearRoomId) return;
    dom.roomClearTitle.textContent = t("bots.clearRoomConfirmTitleNamed", "#{{room}} 대화 기록을 비울까요?", {
      room: pendingClearRoomName,
    });
  }

  function openClearRoomPanel(targetId) {
    if (!targetId || targetId !== state.activeChannelId) return;
    pendingClearRoomId = targetId;
    pendingClearRoomName = channelLabel(targetId);
    clearRoomClearError();
    paintClearRoomTitle();
    dom.roomClearPanel.hidden = false;
    dom.btnCancelClearRoom.focus();
  }

  function forgetChannelActivity(channelId) {
    bumpChannelClearGen(channelId);
    clearCancelledStreamsForChannel(channelId);
    state.unread.delete(channelId);
    state.pendingRelays.delete(channelId);
    state.discardedRelays.delete(channelId);
    state.stoppedPlans.delete(channelId);
    state.delegationNotices.delete(channelId);
    state.relayDeltaVersions.delete(channelId);
    state.discussionProgressByChannel.delete(channelId);
    state.activeDiscussionChannels.delete(channelId);
    state.failedTurnsByChannel.delete(channelId);
    for (const botId of [...state.stoppingBots]) {
      const mapped = state.turnChannels.get(botId);
      if (!mapped || mapped === channelId) state.stoppingBots.delete(botId);
    }
    for (const [botId, mapped] of [...state.turnChannels.entries()]) {
      if (mapped === channelId) state.turnChannels.delete(botId);
    }
    state.usageRollupByChannel.delete(channelId);
    state.seenUsageSeqsByChannel.delete(channelId);
    state.backgroundActiveByChannel.delete(channelId);
    evictChannelAttachmentPreviews(channelId);
    clearChannelStream(channelId);
    if (state.editingHumanMsg?.channelId === channelId) state.editingHumanMsg = null;
    if (channelId === pendingClearRoomId) {
      closeClearRoomPanel();
    }
    if (pendingRewind?.channelId === channelId) {
      closeRewindPanel();
    }
    if (channelId === state.activeChannelId) {
      state.nextBeforeOffset = null;
      state.hasMore = false;
      setTranscriptStatus("ready");
      resetMessages([]);
    }
  }

  function applyChannelCleared(channelId) {
    if (!channelId) return;
    forgetChannelActivity(channelId);
    clearMemoryKeysForChannel(channelId);
    state.undoRewindChannels.delete(channelId);
    state.lastLines.delete(channelId);
    if (channelId === state.activeChannelId) {
      dom.compileInfo.textContent = "";
      if (!document.hidden) {
        renderDiscussionProgress();
        renderRoomStatus();
        renderFailedTurnStrip();
        renderUndoRewindBar();
        renderRoomUsageRollup(channelId);
        syncSendButtonState();
      } else {
        state.dirtyWhileHidden = true;
      }
    }
    if (!document.hidden) renderChannels();
  }

  function closeRewindPanel() {
    pendingRewind = null;
    if (dom.roomRewindPanel) dom.roomRewindPanel.hidden = true;
  }

  function paintRewindPanel() {
    if (!dom.roomRewindDesc || !pendingRewind) return;
    dom.roomRewindDesc.textContent = t("bots.rewindConfirmDesc", "뒤에 있는 메시지 {{count}}개를 지웁니다. 직후에 되돌리기 취소로 복구할 수 있습니다.", {
      count: pendingRewind.removedCount,
    });
  }

  function openRewindPanel(channelId, upToSeq, removedCount) {
    if (!channelId || channelId !== state.activeChannelId || isChannelLocked(channelId)) return;
    closeClearRoomPanel();
    pendingRewind = { channelId, upToSeq, removedCount };
    paintRewindPanel();
    if (dom.roomRewindPanel) {
      dom.roomRewindPanel.hidden = false;
      dom.btnCancelRewind?.focus();
    }
  }

  function renderUndoRewindBar() {
    if (!dom.roomUndoRewindBar || !dom.roomUndoRewindText) return;
    const info = state.undoRewindChannels.get(state.activeChannelId);
    dom.roomUndoRewindBar.hidden = !info;
    if (!info) return;
    dom.roomUndoRewindText.textContent = info.removedCount > 0
      ? t("bots.undoRewindBannerCount", "메시지 {{count}}개를 되감았습니다.", { count: info.removedCount })
      : t("bots.undoRewindBanner", "대화를 이전 시점으로 되감았습니다.");
  }

  async function forkChannelAt(sourceChannelId, upToSeq, ev, editAttachments = null) {
    if (!sourceChannelId || upToSeq == null) return null;
    const current = currentChannelRead(sourceChannelId);
    try {
      const forked = await invokePerson("bots_fork_channel", {
        source_channel_id: sourceChannelId,
        up_to_seq: upToSeq,
        edit_attachments: editAttachments,
      }, ev);
      if (forked?.id && !deletedChannelIds.has(forked.id)) {
        rememberChannel(forked);
        renderChannels();
        if (current()) await switchChannel(forked.id);
        return forked.id;
      }
    } catch (err) {
      if (current()) dom.compileInfo.textContent = plainError(err);
    }
    return null;
  }

  // Only the command result confirms a backup. The event has no such field.
  async function changeRewind(channelId, ev, upToSeq = null, editAttachments = null) {
    if (pendingRewinds.has(channelId)) return false;
    pendingRewinds.add(channelId);
    syncComposerTarget();
    try {
      const result = upToSeq == null
        ? await invokePerson("bots_undo_rewind_channel", { channel_id: channelId }, ev)
        : await invokePerson("bots_rewind_channel", {
            channel_id: channelId, up_to_seq: upToSeq, edit_attachments: editAttachments,
          }, ev);
      if (deletedChannelIds.has(channelId)) return false;
      forgetChannelActivity(channelId);
      if (result?.has_undo_backup) {
        state.undoRewindChannels.set(channelId, { removedCount: result.removed_count });
      } else {
        state.undoRewindChannels.delete(channelId);
      }
      if (state.activeChannelId === channelId) {
        renderUndoRewindBar();
        renderDiscussionProgress();
        void refreshChannelUsageRollup(channelId);
        await loadChannelTranscript(channelId);
      }
      return true;
    } finally {
      pendingRewinds.delete(channelId);
      syncSendButtonState();
    }
  }

  async function confirmRewindAction(ev) {
    const target = pendingRewind;
    if (!target || target.channelId !== state.activeChannelId || dom.btnConfirmRewind?.disabled) {
      closeRewindPanel();
      return;
    }
    if (dom.btnConfirmRewind) {
      dom.btnConfirmRewind.disabled = true;
      dom.btnConfirmRewind.setAttribute("aria-busy", "true");
    }
    try {
      await changeRewind(target.channelId, ev, target.upToSeq);
    } catch (err) {
      if (pendingRewind !== target) return;
      closeRewindPanel();
      dom.compileInfo.textContent = plainRewindError(err);
    } finally {
      if (dom.btnConfirmRewind) {
        dom.btnConfirmRewind.disabled = false;
        dom.btnConfirmRewind.setAttribute("aria-busy", "false");
      }
    }
  }

  async function undoRewindAction(ev) {
    const channelId = state.activeChannelId;
    if (!channelId || isChannelLocked(channelId) || dom.btnUndoRewind?.disabled) return;
    const current = currentChannelRead(channelId);
    if (dom.btnUndoRewind) {
      dom.btnUndoRewind.disabled = true;
      dom.btnUndoRewind.setAttribute("aria-busy", "true");
    }
    try {
      await changeRewind(channelId, ev);
    } catch (err) {
      if (current()) dom.compileInfo.textContent = plainRewindError(err);
    } finally {
      if (dom.btnUndoRewind) {
        dom.btnUndoRewind.disabled = false;
        dom.btnUndoRewind.setAttribute("aria-busy", "false");
      }
    }
  }

  function captureEditSendIntent(editedText) {
    return {
      explicitBotId: mentionedBots(editedText)[0]?.id ?? null,
      selectedBotId: activeBot()?.id ?? null,
    };
  }

  function resolvePinnedSendBotId(targetChannelId, pinnedIntent) {
    if (pinnedIntent?.explicitBotId) return pinnedIntent.explicitBotId;
    return roomMembers(targetChannelId)[0]?.id ?? pinnedIntent?.selectedBotId ?? null;
  }

  async function editAndSend(edit, prevSeq, fork, ev) {
    const { channelId, seq, attachments } = edit;
    const editedText = edit.text.trim();
    const pinnedIntent = captureEditSendIntent(editedText);
    const sourceBotId = resolvePinnedSendBotId(channelId, pinnedIntent);
    const original = attachments.length && !attachments[0].path
      ? { seq, bot_id: sourceBotId }
      : null;
    try {
      let destination = channelId;
      if (fork) {
        destination = await forkChannelAt(channelId, prevSeq, ev, original);
        if (!destination) return;
      } else if (!await changeRewind(channelId, ev, prevSeq, original)) {
        return;
      }
      const targetBotId = fork ? resolvePinnedSendBotId(destination, pinnedIntent) : sourceBotId;
      await sendComposerMessageImpl(ev, {
        overrideText: editedText,
        overrideAttachments: attachments,
        channelId: destination,
        targetBotId,
      });
    } catch (err) {
      if (state.editingHumanMsg === edit) {
        dom.compileInfo.textContent = fork ? plainError(err) : plainRewindError(err);
      }
    }
  }

  function removeChannelLocally(channelId) {
    if (!channelId || deletedChannelIds.has(channelId)) return false;
    deletedChannelIds.add(channelId);
    forgetChannelActivity(channelId);
    clearMemoryKeysForChannel(channelId);
    const wasActive = state.activeChannelId === channelId;
    state.channels = state.channels.filter((ch) => ch !== channelId);
    state.channelNames.delete(channelId);
    state.rooms.delete(channelId);
    state.lastLines.delete(channelId);
    state.undoRewindChannels.delete(channelId);
    state.roundActions.delete(channelId);
    state.sendingTurns.delete(channelId);
    deleteChannelDraftState(channelId);
    if (editingRoomId === channelId) {
      closeRoomModal(true);
    }
    if (wasActive) {
      beginChannelVisit(state.channels.includes("ch-main") ? "ch-main" : (state.channels[0] || "ch-main"));
      closeClearRoomPanel();
      closeRewindPanel();
      activateChannelDraft(state.activeChannelId);
      syncLiveStreamBanner();
      renderDiscussionProgress();
      renderRoomStatus();
      renderQueueTray();
      renderFailedTurnStrip();
      renderUndoRewindBar();
    }
    return wasActive;
  }


  /* A message from a bot in a room the person is not looking at is unread there until they open it. Counted by
   * message, so the same one told twice (the delta, then the answer to the send) counts once. What the person's own
   * Stop left is no news to them. */
  function markUnread(msg) {
    const channelId = msg?.channel_id;
    if (!channelId || deletedChannelIds.has(channelId) || channelId === state.activeChannelId || msg.kind === "human" || msg.kind === "turn_stopped" || msg.sender_id === "person") return false;
    let seen = state.unread.get(channelId);
    if (!seen) state.unread.set(channelId, (seen = new Set()));
    const key = msg.seq ?? `${msg.created_at_ms}:${seen.size}`;
    if (seen.has(key)) return false;
    seen.add(key);
    return true;
  }

  function renderChannels() {
    if (!dom.channelsList || !dom.channelsCount) return;
    dom.channelsCount.textContent = String(state.channels.length);
    const frag = document.createDocumentFragment();
    for (const ch of state.channels) {
      const li = document.createElement("li");
      li.className = "bots-rail-row";
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "bots-channel-btn";
      btn.dataset.channelId = ch;
      if (ch === state.activeChannelId) btn.setAttribute("aria-current", "true");
      const label = channelLabel(ch);
      const name = document.createElement("span");
      name.className = "bots-channel-name";
      name.textContent = `#${label}`;
      if (state.channelNames.has(ch) && state.channelNames.get(ch) !== ch) name.classList.add("is-named");
      const time = document.createElement("span");
      time.className = "bots-channel-time";
      const top = document.createElement("span");
      top.className = "bots-channel-top";
      top.append(name, time);
      const line = document.createElement("span");
      line.className = "bots-item-sub";
      line.id = `room-line-${ch}`;
      const copy = document.createElement("span");
      copy.className = "bots-channel-copy";
      copy.append(top, line);
      const faces = roomFaces(roomMembers(ch));
      btn.append(faces, copy);
      btn.setAttribute("aria-describedby", line.id);
      const unread = ch === state.activeChannelId ? 0 : state.unread.get(ch)?.size ?? 0;
      if (unread) {
        const badge = document.createElement("span");
        badge.className = "bots-unread";
        badge.textContent = unread > 99 ? "99+" : String(unread);
        faces.appendChild(badge);
      }
      btn.setAttribute("aria-label", unread
        ? `${name.textContent}, ${t("bots.unreadCount", "읽지 않은 메시지 {{count}}개", { count: unread })}` : name.textContent);
      btn.addEventListener("click", () => void switchChannel(ch));

      const editBtn = document.createElement("button");
      editBtn.type = "button";
      editBtn.className = "bots-row-edit";
      editBtn.dataset.channelEdit = ch;
      editBtn.setAttribute("aria-label", t("bots.editRoomAria", "방 설정 편집: {{name}}", { name: label }));
      editBtn.title = editBtn.getAttribute("aria-label");
      editBtn.appendChild(editPencilSvg());
      editBtn.addEventListener("click", (ev) => {
        ev.stopPropagation();
        openRoomModal(ch, ev.currentTarget);
      });

      const acts = document.createElement("div");
      acts.className = "bots-row-acts";
      acts.appendChild(editBtn);
      li.append(btn, acts);
      if (ch !== "ch-main") {
        const delBtn = document.createElement("button");
        delBtn.type = "button";
        delBtn.className = "bots-row-delete";
        delBtn.dataset.channelDelete = ch;
        const delLabel = t("bots.deleteRoomDirectAria", "대화방 삭제: {{name}}", { name: label });
        delBtn.setAttribute("aria-label", delLabel);
        delBtn.title = delLabel;
        delBtn.appendChild(trashSvg());
        delBtn.addEventListener("click", (ev) => {
          ev.stopPropagation();
          openRoomModal(ch, ev.currentTarget, { startDelete: true });
        });
        acts.appendChild(delBtn);
      }
      frag.appendChild(li);
    }
    replaceKeepingFocus(dom.channelsList, frag);
    state.channels.forEach(paintRoomLine);
  }

  // Returning to the same room starts a new visit even before its first page arrives.
  function beginChannelVisit(channelId) {
    state.activeChannelId = channelId;
    channelVisit++;
    activeSnapshot = null;
    setTranscriptStatus("ready");
    dom.compileInfo.textContent = "";
    state.nextBeforeOffset = null;
    state.hasMore = false;
    resetMessages([]);
    return currentChannelRead(channelId);
  }

  function currentChannelRead(channelId) {
    const visit = channelVisit;
    const gen = state.channelClearGen.get(channelId);
    return () => visit === channelVisit && channelId === state.activeChannelId && gen === state.channelClearGen.get(channelId);
  }

  function setTranscriptStatus(status) {
    transcriptStatus = status;
    dom.viewport.setAttribute("aria-busy", String(status === "loading"));
    dom.reloadTranscript.hidden = status !== "failed";
    if (status === "failed") dom.compileInfo.textContent = t("bots.roomReadFailed", "대화를 읽지 못했습니다. 초안은 이 방에 남아 있습니다.");
    if (status === "loading") dom.compileInfo.textContent = "";
  }

  async function loadChannelTranscript(channelId) {
    if (channelId !== state.activeChannelId) return;
    const current = currentChannelRead(channelId);
    const read = ++transcriptRead;
    setTranscriptStatus("loading");
    renderTranscriptEmpty();
    syncComposerTarget();
    const before = new Set(state.messages);
    try {
      const page = await invokeCmd("bots_channel_page", {
        channel_id: channelId,
        before_offset: null,
        limit: 60,
      });
      if (!current() || read !== transcriptRead) return;
      if (!Array.isArray(page?.messages)) throw new Error("invalid channel page");
      state.nextBeforeOffset = page?.next_before_offset ?? null;
      state.hasMore = Boolean(page?.has_more);
      setTranscriptStatus("ready");
      // A live answer may have arrived after the store read its snapshot.
      resetMessages([...page.messages, ...state.messages.filter((msg) => !before.has(msg))]);
      state.lastLines.delete(channelId);
      keepLastLine(state.messages.findLast(isSaid));
      paintRoomLine(channelId);
    } catch {
      if (!current() || read !== transcriptRead) return;
      setTranscriptStatus("failed");
      renderTranscriptEmpty();
    }
    syncComposerTarget();
    renderFailedTurnStrip();
  }

  async function switchChannel(channelId) {
    if (!channelId || channelId === state.activeChannelId) return;
    saveChannelDraft(state.activeChannelId);
    const current = beginChannelVisit(channelId);
    state.editingHumanMsg = null;
    closeClearRoomPanel();
    closeRewindPanel();
    activateChannelDraft(channelId);
    syncSendButtonState();
    renderQueueTray();
    if (!state.channels.includes(channelId)) {
      state.channels.push(channelId);
    }
    state.unread.delete(channelId);
    syncLiveStreamBanner();
    renderDiscussionProgress();
    renderRoomStatus();
    renderFailedTurnStrip();
    renderUndoRewindBar();
    renderChannels();
    renderBotsRail();
    closeRoomModal(true);
    renderStageBanner();
    void refreshWorkspaceContext(channelId);
    void refreshChannelUsageRollup(channelId);
    await loadChannelTranscript(channelId);
    if (current()) void rehydrateActiveChannelSnapshot(channelId);
  }

  function botAccountDisplay(bot) {
    if (!bot) return "";
    if (isEndpointProvider(bot.binding.provider)) return endpointHost(bot);
    if (bot.binding.provider === "acp") {
      const acpId = bot.binding.acp_agent_id ?? bot.acp_agent_id ?? "";
      return acpAgentLabel(acpId) || t("bots.acpAgentLabel", "ACP 에이전트");
    }
    const acc = botAccount(bot);
    return acc
      ? accountLabel(acc, { withId: false })
      : bot.binding.account_id || t("bots.followIdeAccount", "IDE 선택을 따름");
  }

  /* The account a bot runs on: its own, or the one the IDE uses. A bot on an endpoint has none. */
  function botAccount(bot) {
    if (isEndpointProvider(bot.binding.provider)) return undefined;
    const accounts = state.accounts.filter((account) => account.provider === bot.binding.provider);
    return bot.binding.account_id
      ? accounts.find((account) => account.id === bot.binding.account_id)
      : activeIdeAccount(accounts);
  }

  function renderStageBanner() {
    const bot = activeBot();
    syncRoutineForm();
    renderTranscriptEmpty();
    renderRoomBar();
    renderDiscussionCost();
    renderEndpointCard();
    renderBotsRail();
    dom.inspectorNoBot.hidden = Boolean(bot);
    dom.inspectorDocs.hidden = !bot;
    dom.botCard.hidden = !bot;
    dom.activeAvatar.hidden = !bot;
    dom.activeName.textContent = bot ? recipientName(bot) : t("bots.sharedTab", "IDE 공유 설정");
    if (!bot) return;

    renderAvatar(dom.activeAvatar, { ...bot.appearance, mood: faceMood(bot) }, true);
    dom.activeSummary.textContent = bot.summary?.trim() ?? "";
    dom.activeSummary.hidden = !dom.activeSummary.textContent;
    dom.btnToggleYolo.parentElement.hidden = isEndpointProvider(bot.binding.provider);
    paintSwitch(dom.btnToggleYolo, bot.binding.yolo);
    paintSwitch(dom.btnTakeControl, state.takeoverByBot.has(bot.id));
    dom.activeModel.textContent = [bot.binding.model, bot.binding.effort].filter(Boolean).join(" · ");
    dom.activeWire.textContent = bot.binding.provider === "acp"
      ? "ACP"
      : wireBadge(providerMeta(bot.binding.provider));
    dom.activeWire.hidden = !dom.activeWire.textContent;
    const acc = botAccount(bot);
    dom.activeAccount.textContent = acc ? accountLabel(acc) : botAccountDisplay(bot);
    dom.activeStatus.textContent = acc ? accountStateLabel(acc) : "";
    dom.activeStatus.hidden = !acc;
    dom.activeFolder.textContent = bot.workspace_path ?? "";
    dom.activeFolder.hidden = dom.activeFolder.previousElementSibling.hidden = !bot.workspace_path;
  }

  function paintSwitch(button, on) {
    button.setAttribute("aria-pressed", String(Boolean(on)));
    button.textContent = on ? t("bots.switchOn", "켜짐") : t("bots.switchOff", "꺼짐");
  }

  /* What a press on the card could not do is said on the card: on a narrow window it covers the message box. */
  function showCardError(err) {
    dom.cardError.textContent = err ? plainError(err) : "";
    dom.cardError.hidden = !err;
  }

  /* An answer can come after the person has opened another bot's card. */
  function switchFailed(bot, err) {
    if (state.activeBotId === bot.id) showCardError(err);
    else dom.compileInfo.textContent = `${recipientName(bot)} · ${plainError(err)}`;
  }

  /* One card for each request a bot waits on. A card stays where it is while it is pending, so what the person has
   * chosen or typed into a question survives the redraws a streaming turn causes. */
  function renderApprovals() {
    const pending = state.approvals.filter((a) => a.status === "pending");
    const elsewhere = pending.filter((a) => (a.channel_id || "ch-main") !== state.activeChannelId && !answeredHere.has(a.id));
    dom.approvalsStrip.hidden = pending.length === elsewhere.length;
    renderRequestsElsewhere(elsewhere);
    const lang = document.documentElement.lang;
    const kept = new Map([...dom.approvalsStrip.children].map((node) => [node.dataset.approvalId, node]));
    for (const [id, node] of kept) {
      if (!pending.some((appr) => appr.id === id) || node.dataset.lang !== lang) {
        node.remove();
        kept.delete(id);
      }
    }
    for (const appr of pending) {
      let card = kept.get(appr.id);
      if (!card) {
        card = appr.kind === "question" ? buildQuestionCard(appr) : buildApprovalCard(appr);
        card.dataset.approvalId = appr.id;
        card.dataset.lang = lang;
        dom.approvalsStrip.appendChild(card);
      }
      card.hidden = elsewhere.includes(appr);
      // A snapshot can list another room first. Moving a mounted card would blur its input.
      const room = appr.channel_id || "ch-main";
      const bot = botName(appr.bot_id);
      const title = card.querySelector(".bots-request-title");
      const label = `${room === state.activeChannelId ? "" : `#${channelLabel(room)} · `}${appr.kind === "question" ? t("bots.questionTitle", "{{bot}}의 질문", { bot }) : bot}`;
      if (title.textContent !== label) title.textContent = label;
      const plan = state.messages[state.indexBySeq.get(appr.trigger_seq)];
      const assignment = plan?.kind === "delegation_plan"
        ? confirmedDelegationPlan(plan.delegation_plan)?.shares.find((share) => approvalForShare(appr, plan, share))
        : null;
      let task = card.querySelector(".bots-request-share");
      if (assignment) {
        if (!task) {
          task = document.createElement("span");
          task.className = "bots-request-share";
          task.id = `share-${appr.id}`;
          title.after(task);
          card.setAttribute("aria-describedby", task.id);
        }
        task.textContent = t("bots.assignedTask", "맡은 일: {{task}}", { task: assignment.text });
      } else if (task) {
        task.remove();
        card.removeAttribute("aria-describedby");
      }
    }
    renderDiscussionCost();
  }

  /* What another room asks is one line until the person asks for its cards here. */
  const answeredHere = new Set();
  let elsewhereSig = "";
  function renderRequestsElsewhere(requests) {
    dom.requestsElsewhere.hidden = !requests.length;
    const rooms = [...new Set(requests.map((appr) => appr.channel_id || "ch-main"))].map((room) => {
      const cards = requests.filter((appr) => (appr.channel_id || "ch-main") === room);
      const [one] = cards;
      return {
        room,
        ids: cards.map((appr) => appr.id),
        who: `#${channelLabel(room)} · ${waitingWords(cards)}`,
        what: cards.length > 1 ? [...new Set(cards.map((appr) => botName(appr.bot_id)))].join(", ")
          : one.questions?.[0]?.question || one.summary || one.tool,
        until: waitsUntil(Math.min(...cards.map((appr) => appr.created_at_ms))),
      };
    });
    const sig = JSON.stringify([document.documentElement.lang, rooms]);
    if (sig === elsewhereSig) return;
    elsewhereSig = sig;
    const frag = document.createDocumentFragment();
    for (const { room, ids, who, what, until } of rooms) {
      const line = document.createElement("div");
      line.className = "bots-elsewhere-line";
      const parts = [["strong", who], ["span", what], ["span", until]].map(([tag, text]) => {
        const part = document.createElement(tag);
        part.textContent = part.title = text;
        return part;
      });
      parts[0].id = `elsewhere-${room}`;
      const answer = document.createElement("button");
      answer.dataset.answerRoom = room;
      answer.textContent = t("bots.answerHere", "여기서 답하기");
      answer.addEventListener("click", () => {
        for (const id of ids) answeredHere.add(id);
        renderApprovals();
        focusRequest(ids[0]);
      });
      const go = document.createElement("button");
      go.dataset.goRoom = room;
      go.textContent = t("bots.goToRoom", "방으로 가기");
      go.addEventListener("click", async () => {
        await switchChannel(room);
        focusRequest(ids[0]);
      });
      for (const button of [answer, go]) {
        button.type = "button";
        button.className = "bots-btn bots-btn-ghost";
        button.setAttribute("aria-describedby", parts[0].id);
      }
      line.append(...parts, answer, go);
      frag.appendChild(line);
    }
    replaceKeepingFocus(dom.requestsElsewhere, frag);
  }

  /* The card itself, not its first button: the key that brought the person here, still held, would press Allow. */
  function focusRequest(id) {
    const card = dom.approvalsStrip.querySelector(`[data-approval-id="${CSS.escape(id)}"]`);
    if (!card) return;
    card.tabIndex = -1;
    card.focus();
  }

  /* Until when the turn waits for the person: a clock time, so nothing on a card has to tick. */
  function waitsUntil(askedAtMs) {
    return t("bots.waitsUntil", "{{time}}까지 기다립니다", { time: formatTime("clock", askedAtMs + state.approvalLimitMs) });
  }

  function requestUntil(appr) {
    const until = document.createElement("span");
    until.className = "bots-request-until";
    until.textContent = waitsUntil(appr.created_at_ms);
    until.title = t("bots.waitsUntilHelp", "그때까지 답이 없으면 이 요청은 닫힙니다");
    return until;
  }

  async function resolveApproval(appr, decision, answers, ev) {
    try {
      const args = { approval_id: appr.id, decision };
      if (answers) args.answers = answers;
      const updated = await invokePerson("bots_resolve_approval", args, ev);
      if (activeSnapshot?.channelId === (appr.channel_id || "ch-main")) {
        activeSnapshot.approvalsChanged = true;
        activeSnapshot.updatedBots.add(appr.bot_id);
      }
      const idx = state.approvals.findIndex((x) => x.id === appr.id);
      if (idx >= 0) state.approvals[idx] = updated;
      if (decision === "take_control") state.takeoverByBot.add(appr.bot_id);
      renderApprovals();
      if (appr.trigger_seq != null && appr.channel_id === state.activeChannelId) vlist.refreshNow();
      renderBotsRail();
      renderStageBanner();
    } catch (err) {
      dom.compileInfo.textContent = plainError(err);
    }
  }

  function buildApprovalCard(appr) {
    const card = document.createElement("div");
    card.className = "bots-approval-card";
    const title = document.createElement("strong");
    title.className = "bots-request-title";
    title.id = `approval-title-${appr.id}`;
    card.setAttribute("role", "group");
    card.setAttribute("aria-labelledby", title.id);
    const text = document.createElement("span");
    const toolLabel = typeof appr.tool === "string" ? appr.tool.trim() : "";
    const summaryLabel = typeof appr.summary === "string" ? appr.summary : "";
    text.append(title, ` ${toolLabel ? `${toolLabel}: ` : ""}${summaryLabel} `, requestUntil(appr));
    const actions = document.createElement("div");
    actions.className = "bots-approval-actions";

    for (const [decision, label, cls] of [
      ["allow", t("bots.allow", "허용"), "bots-btn bots-btn-primary"],
      ["deny", t("bots.deny", "거절"), "bots-btn bots-btn-danger"],
      ["take_control", t("bots.takeControl", "직접 제어"), "bots-btn bots-btn-ghost"],
    ]) {
      const b = document.createElement("button");
      b.type = "button";
      b.className = cls;
      b.textContent = label;
      if (decision === "take_control") b.title = t("bots.takeControlHelp", "켜면 이 봇의 대기 줄에 있던 글이 멈춥니다. 끈 뒤 「다시 보내기」를 눌러야 나갑니다.");
      b.addEventListener("click", (ev) => void resolveApproval(appr, decision, undefined, ev));
      actions.appendChild(b);
    }
    card.append(text, actions);
    return card;
  }

  /* What a bot asks the person, not a request to allow a tool: the question, its choices, and a line for the
   * person's own words where the question takes them. Nothing is allowed or refused here; the answers go back to the
   * bot, and declining to answer says so. */
  function buildQuestionCard(appr) {
    const card = document.createElement("div");
    card.className = "bots-approval-card bots-question-card";
    card.setAttribute("role", "group");
    const title = document.createElement("p");
    title.className = "bots-request-title bots-question-title";
    title.id = `question-title-${appr.id}`;
    card.setAttribute("aria-labelledby", title.id);
    card.appendChild(title);

    const answers = appr.questions.map(() => ({ choice: "", own: "" }));
    const send = document.createElement("button");
    const hint = document.createElement("span");
    const sync = () => {
      send.disabled = !answers.every((answer) => answer.choice || answer.own.trim());
      hint.hidden = !send.disabled;
    };

    appr.questions.forEach((question, index) => {
      const block = document.createElement("fieldset");
      block.className = "bots-question";
      const legend = document.createElement("legend");
      legend.className = "bots-question-text";
      if (question.header) {
        const head = document.createElement("span");
        head.className = "bots-question-header";
        head.textContent = question.header;
        legend.appendChild(head);
      }
      legend.append(question.question);
      block.appendChild(legend);

      let own = null;
      const choices = question.options.map((option) => {
        const button = document.createElement("button");
        button.type = "button";
        button.className = "bots-question-option";
        button.setAttribute("aria-pressed", "false");
        const label = document.createElement("strong");
        label.textContent = option.label;
        button.appendChild(label);
        if (option.description) {
          const note = document.createElement("span");
          note.textContent = option.description;
          button.appendChild(note);
        }
        button.addEventListener("click", () => {
          const picked = answers[index].choice !== option.label;
          answers[index].choice = picked ? option.label : "";
          answers[index].own = "";
          if (own) own.value = "";
          for (const choice of choices) choice.button.setAttribute("aria-pressed", String(picked && choice.button === button));
          sync();
        });
        return { option, button };
      });
      if (choices.length) {
        const row = document.createElement("div");
        row.className = "bots-question-options";
        row.append(...choices.map((choice) => choice.button));
        block.appendChild(row);
      }
      // A question with no choices can only be answered in the person's own words.
      if (question.other || !choices.length) {
        own = document.createElement("input");
        own.type = "text";
        own.className = "bots-input bots-question-own";
        own.maxLength = 4000;
        own.placeholder = t("bots.questionOwn", "직접 입력");
        own.setAttribute("aria-label", `${question.header || question.question} — ${t("bots.questionOwn", "직접 입력")}`);
        own.addEventListener("input", () => {
          answers[index].own = own.value;
          if (own.value.trim()) {
            answers[index].choice = "";
            for (const choice of choices) choice.button.setAttribute("aria-pressed", "false");
          }
          sync();
        });
        block.appendChild(own);
      }
      card.appendChild(block);
    });

    hint.className = "bots-field-hint bots-question-hint";
    hint.textContent = t("bots.questionNeedAll", "모든 질문에 답하면 보낼 수 있습니다");
    send.type = "button";
    send.className = "bots-btn bots-btn-primary";
    send.textContent = t("bots.questionSend", "답변 보내기");
    send.addEventListener("click", (ev) => void resolveApproval(appr, "allow",
      answers.map((answer) => [answer.own.trim() || answer.choice]), ev));
    const skip = document.createElement("button");
    skip.type = "button";
    skip.className = "bots-btn bots-btn-ghost";
    skip.textContent = t("bots.questionSkip", "답하지 않기");
    skip.addEventListener("click", (ev) => void resolveApproval(appr, "deny", undefined, ev));
    const actions = document.createElement("div");
    actions.className = "bots-approval-actions";
    actions.append(send, skip, hint, requestUntil(appr));
    card.appendChild(actions);
    sync();
    return card;
  }

  function setRoutineFeedback(message = "") {
    if (!dom.routineFeedback) return;
    dom.routineFeedback.textContent = message;
    dom.routineFeedback.hidden = !message;
  }

  const MINUTE_MS = 60_000;
  const pendingRoutines = new Set();

  function acceptSchedule(snapshot) {
    if (snapshot.routines_revision > state.routinesRevision) {
      state.routinesRevision = snapshot.routines_revision;
      state.routines = snapshot.routines;
      state.routinesUnavailable = Boolean(snapshot.routines_unavailable);
      setRoutineFeedback(state.routinesUnavailable ? plainError("routines_unavailable") : "");
    }
    renderRoutines();
  }

  /* A new routine goes to the bot picked in its form. The form opens on the bot that would answer here. */
  let routineBotsSig = "";
  function paintRoutineBot(botId = dom.routineBot.value) {
    const bots = state.registry.bots;
    const sig = JSON.stringify(bots.map((bot) => [bot.id, recipientName(bot)]));
    if (sig !== routineBotsSig) {
      routineBotsSig = sig;
      dom.routineBot.replaceChildren(...bots.map((bot) => new Option(recipientName(bot), bot.id)));
    }
    const bot = bots.find(({ id }) => id === botId) ?? composerTarget([]);
    dom.routineBot.value = bot?.id ?? "";
    dom.btnNewRoutine.hidden = !bot;
    if (!bot) dom.routineForm.hidden = true;
    const acc = bot && botAccount(bot);
    dom.routineTarget.textContent = bot ? `${acc ? accountLabel(acc) : botAccountDisplay(bot)} · #${channelLabel(state.activeChannelId)}` : "";
    // Only the backend's subscription OAuth kind counts, not an API key or generic Google OAuth.
    const usesSubscription = acc?.active && acc.signed_in && acc.auth_kind === "oauth";
    dom.routineSubscriptionNote.hidden = !usesSubscription;
    dom.routineSubscriptionNote.textContent = usesSubscription
      ? t("bots.routineSubscription", "구독 계정으로 실행되는 루틴은 정해진 시각마다 구독 한도를 사용합니다") : "";
  }

  function openRoutineForm(open) {
    dom.routineForm.hidden = !open;
    dom.btnNewRoutine.setAttribute("aria-expanded", String(open));
    if (!open) return;
    paintRoutineBot(composerTarget([])?.id);
    dom.routinePrompt.focus();
  }

  function syncRoutineForm() {
    paintRoutineBot();
    const count = state.routines.filter((r) => r.spec.enabled).length;
    const max = state.maxActiveRoutines;
    const pending = pendingRoutines.has(null);
    const limits = t("bots.routineLimits", "최소 {{min}}분 · {{count}}/{{max}}개", {
      min: dom.routineMinutes.min, count, max,
    });
    if (dom.routineLimits.textContent !== limits) dom.routineLimits.textContent = limits;
    dom.routineForm.setAttribute("aria-busy", String(pending));
    dom.routineSubmit.disabled = pending || !dom.routineBot.value || !dom.routinePrompt.value.trim() || count >= max;
  }

  async function changeRoutine(id, request) {
    if (pendingRoutines.has(id)) return false;
    const revision = state.routinesRevision;
    pendingRoutines.add(id);
    setRoutineFeedback("");
    if (id == null) syncRoutineForm();
    else renderRoutines();
    let schedule;
    try {
      schedule = await request();
    } catch (err) {
      if (errorWords(err) === "routines_unavailable" && revision === state.routinesRevision) {
        state.routinesUnavailable = true;
      }
      setRoutineFeedback(plainError(err));
    } finally {
      pendingRoutines.delete(id);
    }
    if (schedule) acceptSchedule(schedule);
    else renderRoutines();
    return Boolean(schedule);
  }

  function renderRoutines() {
    syncRoutineForm();
    dom.routinesNone.hidden = state.routines.length > 0 || state.routinesUnavailable;
    const focus = document.activeElement;
    const focusedCard = focus?.closest(".bots-routine-card");
    const frag = document.createDocumentFragment();
    let focusAfter;
    for (const r of state.routines) {
      const { id, bot_id: botId, channel_id: channelId, enabled } = r.spec;
      const missing = !state.registry.bots.some((bot) => bot.id === botId);
      const li = document.createElement("li");
      li.className = "bots-routine-card";
      li.dataset.routineId = id;
      if (r.paused_for_fatigue) li.classList.add("is-fatigued");
      if (!enabled) li.classList.add("is-disabled");
      const info = document.createElement("strong");
      info.textContent = r.spec.prompt;
      const meta = document.createElement("div");
      meta.className = "bots-routine-meta";
      meta.textContent = `${botName(botId)} · #${channelLabel(channelId)}`;
      const timing = document.createElement("div");
      const cadence = t("bots.routineCadence", "{{minutes}}분마다", { minutes: Math.round(r.spec.interval_ms / MINUTE_MS) });
      const next = new Date(r.next_run_ms);
      const scheduled = enabled && !missing && !r.paused_for_fatigue && !state.routinesUnavailable && Number.isFinite(next.getTime());
      timing.textContent = `${cadence} · ${scheduled
        ? t("bots.routineNext", "다음 실행: {{time}}", { time: next.toLocaleString(document.documentElement.lang, { dateStyle: "short", timeStyle: "short" }) })
        : t("bots.routineNoNext", "다음 실행 없음")}`;
      li.append(info, meta, timing);

      if (missing || r.paused_for_fatigue) {
        const badge = document.createElement("span");
        badge.className = "bots-routine-badge";
        badge.textContent = missing
          ? t("bots.routineNoBot", "담당 봇이 삭제됨")
          : t("bots.fatiguePaused", "{{count}}회 연속 실패로 정지", { count: r.consecutive_failures });
        li.appendChild(badge);
      }
      // Said from the first run that failed: nobody watched it, and it takes ten to pause.
      if (!missing && r.last_failure) {
        const reason = document.createElement("div");
        reason.textContent = turnFailedNote(r.last_failure);
        li.appendChild(reason);
      }

      const actions = document.createElement("div");
      actions.className = "bots-routine-actions";
      const action = (name, label, request) => {
        const button = document.createElement("button");
        button.type = "button";
        button.className = name === "delete" ? "bots-btn bots-btn-danger" : "bots-btn bots-btn-secondary";
        button.dataset.action = name;
        button.textContent = label;
        button.setAttribute("aria-disabled", String(pendingRoutines.has(id)));
        button.addEventListener("click", async (ev) => {
          if (await changeRoutine(id, () => request(ev)) && name === "delete") void refreshSharedContext();
        });
        actions.appendChild(button);
      };
      if (r.paused_for_fatigue && !missing) {
        action("resume", t("bots.resumeRoutine", "실패 정지 해제"),
          (ev) => invokePerson("bots_routine_resume", { routine_id: id }, ev));
      }
      if (!missing || enabled) {
        action("toggle", enabled ? t("bots.pauseRoutine", "중지") : t("bots.enableRoutine", "활성화"),
          (ev) => invokePerson("bots_routine_toggle", { routine_id: id, enabled: !enabled }, ev));
      }
      action("delete", t("bots.deleteRoutine", "삭제"),
        (ev) => invokePerson("bots_routine_delete", { routine_id: id }, ev));
      if (focusedCard?.dataset.routineId === id) {
        focusAfter = actions.querySelector(`[data-action="${focus.dataset.action}"]`) ?? actions.firstElementChild;
      }
      li.appendChild(actions);
      frag.appendChild(li);
    }
    dom.routinesList.replaceChildren(frag);
    if (focusedCard) (focusAfter ?? dom.btnNewRoutine).focus({ preventScroll: true });
  }

  /* The composer has one button. It sends while the bot is free and adds to the queue while the bot is busy; it says
   * "Sending" and waits only while a relay holds the room. In the queue state it is held only while its own call is
   * out (or while there is nothing to queue). Enter never queues: adding to the queue is the person's press. */
  function startsTogether(mode) {
    return state.roomModes.some((option) => option.id === mode && option.starts_together);
  }

  let lastDraftTarget = "";
  function syncComposerTarget(typing = false) {
    growComposer();
    const text = dom.composerInput.value.trim();
    const tags = mentionedBots(text);
    const target = `${tags.map((bot) => bot.id).join(",")}:${Boolean(text)}`;
    if (typing && lastDraftTarget === target) return;
    lastDraftTarget = target;
    const members = roomMembers();
    const bot = composerTarget(tags, members);
    const queueAction = state.queueActions.has(bot?.id);
    const ask = askOf(tags, members);
    const asked = ask === "everyone" || ask === "discuss";
    const panel = asked || (members.length >= 2 && !tags.length && startsTogether(roomDefault()));
    const locked = isChannelLocked(state.activeChannelId) || queueAction;
    // The queue holds a message for one bot, so what is asked of the whole room waits for the answer under way.
    const held = asked && (locked || activeTurnBotsInChannel(state.activeChannelId).length > 0);
    const mode = held ? "locked" : (!panel || locked) && canQueueFor(bot) ? "queue" : locked ? "locked" : "send";
    paintAskChoice(ask, tags, members);
    dom.btnSend.dataset.mode = mode;
    dom.btnSend.type = mode === "queue" ? "button" : "submit";
    dom.btnSend.disabled = composerBlocked() || (mode === "queue" ? !text || queueAction : mode === "locked");
    dom.btnSend.setAttribute("aria-busy", String(transcriptStatus === "loading" || preparingFiles.has(state.activeChannelId) || (mode === "queue" && queueAction)));
    dom.btnSend.textContent = mode === "queue" ? t("bots.queueEnqueue", "대기 줄에 올리기")
      : ask === "everyone" ? t("bots.sendEveryone", "모두에게 전송")
        : ask === "discuss" ? t("bots.sendDiscuss", "토론 시작")
          : mode === "locked" ? t("bots.sendingLabel", "전송 중...") : t("bots.sendBtn", "전송");
    renderDiscussionCost(members, tags);
  }

  function paintAskChoice(ask, tags, members) {
    dom.askChoice.hidden = members.length < 2;
    if (dom.askChoice.hidden) return;
    const way = roomDefault();
    for (const [value, button] of [["room", dom.btnAskRoom], ["everyone", dom.btnReplyAll], ["discuss", dom.btnDiscuss], ["one", dom.btnAskOne]]) {
      // The room's own way stands first, so the same way is not offered twice.
      button.hidden = value === way;
      button.setAttribute("aria-checked", String(value === ask));
      button.tabIndex = value === ask ? 0 : -1;
    }
    [dom.btnAskRoom.textContent, dom.btnAskRoom.title] = modeWords(way);
    dom.btnReplyAll.title = t("bots.askEveryoneHelp", "방에 참여한 봇마다 한 번씩 답합니다 · 최대 {{count}}턴", { count: members.length });
    dom.btnAskOne.textContent = tags.map((bot) => `@${recipientName(bot)}`).join(" ") || t("bots.askOne", "한 봇에게");
  }

  /* The box is one line until the words need more, and scrolls past the height the stylesheet allows. */
  let grownFor = null;
  function growComposer() {
    const input = dom.composerInput;
    if (input.value === grownFor) return;
    grownFor = input.value;
    input.style.blockSize = "auto";
    input.style.blockSize = `${input.scrollHeight + input.offsetHeight - input.clientHeight}px`;
  }

  function syncSendButtonState() {
    syncComposerTarget();
    renderMoreRound();
    renderRelayCard();
    renderFailedTurnStrip();
    syncStopButton();
    renderRoomStatus();
    const channelLocked = isChannelLocked(state.activeChannelId);
    if (dom.viewport) dom.viewport.dataset.channelLocked = String(channelLocked);
    for (const btn of dom.itemsHost.querySelectorAll(".bots-msg-rewind-btn, .bots-msg-edit-btn, .bots-note-actions .bots-btn-secondary")) {
      if (btn.disabled !== channelLocked) btn.disabled = channelLocked;
    }
  }

  /* A turn is on while its bot thinks, works or waits on the person for a card. */
  function isTurnMood(mood) {
    return isBusyMood(mood) || mood === "waiting";
  }

  // A new turn can move the bot, but a late end in another room cannot end that turn.
  function matchesTurnChannel(botId, channelId) {
    const owner = state.turnChannels.get(botId);
    return !owner || !channelId || owner === channelId;
  }

  function isBotRunningInChannel(bot, channelId) {
    if (!bot || !isTurnMood(botMood(bot))) return false;
    if (state.turnChannels.has(bot.id)) {
      return state.turnChannels.get(bot.id) === channelId;
    }
    return !state.hasTurnChannelsSnapshot && state.turnChannels.size === 0;
  }

  function activeTurnBotsInChannel(channelId) {
    return state.registry.bots.filter((candidate) => isBotRunningInChannel(candidate, channelId));
  }

  function isActiveRoomDiscussion(channelId) {
    return state.activeDiscussionChannels.has(channelId)
      || state.discussionProgressByChannel.has(channelId)
      || state.roundActions.has(channelId);
  }

  // A stopped plan stays in the transcript. A later routine does not belong to it.
  function stoppablePlan(channelId) {
    const plan = openDelegationPlan();
    return plan?.channel_id === channelId && state.stoppedPlans.get(channelId) !== plan.seq ? plan : null;
  }

  /* The turn the Stop button ends: the one just asked for, else the active bot's, else another running in this room.
   * A delta names the room its turn runs in; a bot already busy when the window opened is taken to run in this one,
   * and the backend says whether anything was running there. */
  function stoppableTurn(channelId = state.activeChannelId) {
    const pendingSend = state.sendingTurns.get(channelId);
    const running = activeTurnBotsInChannel(channelId).filter((bot) => state.stoppingBots.has(bot.id)
      || !state.cancelledStreams.has(streamKey(channelId, bot.id)));
    const bot = [pendingSend?.botId, state.activeBotId].map((id) => running.find((candidate) => candidate.id === id)).find(Boolean)
      || running[0];
    if (bot) return { bot, channelId };
    if (pendingSend && !pendingSend.ended && !state.cancelledStreams.has(streamKey(channelId, pendingSend.botId))) {
      const sendingBot = state.registry.bots.find((candidate) => candidate.id === pendingSend.botId);
      if (sendingBot) return { bot: sendingBot, channelId };
    }
    // Between two turns of a delegation or discussion nothing runs, yet the chain is open: the person's Stop
    // stays available, naming the chair, and ends the remaining hops.
    const plan = isChannelLocked(channelId) ? stoppablePlan(channelId) : null;
    const chair = plan && state.registry.bots.find((candidate) => candidate.id === plan.sender_id);
    if (chair) return { bot: chair, channelId };
    if (state.discussionProgressByChannel.has(channelId)) {
      const discChair = roomMembers(channelId)[0];
      if (discChair) return { bot: discChair, channelId };
    }
    return null;
  }

  function syncStopButton() {
    const turn = stoppableTurn();
    dom.btnStopTurn.hidden = !turn;
    if (!turn) return;
    const stopping = state.stopActions.has(turn.bot.id) || state.stoppingBots.has(turn.bot.id);
    dom.btnStopTurn.disabled = stopping;
    dom.btnStopTurn.setAttribute("aria-busy", String(stopping));
    // In a delegation the one Stop ends all of it, whichever bot is at work, and its words say so.
    const delegating = Boolean(stoppablePlan(turn.channelId));
    const discussing = !delegating && isActiveRoomDiscussion(turn.channelId);
    const replies = ["replies", "conversation", "review"].includes(state.discussionProgressByChannel.get(turn.channelId)?.phase)
      || state.sendingTurns.get(turn.channelId)?.replyAll;
    if (discussing && replies) {
      dom.btnStopTurn.textContent = t("bots.stopReplies", "전체 답변 중지");
      dom.btnStopTurn.title = dom.btnStopTurn.textContent;
      dom.btnStopTurn.setAttribute("aria-label", dom.btnStopTurn.textContent);
      return;
    }
    dom.btnStopTurn.textContent = delegating
      ? t("bots.stopDelegation", "분담 전체 중지")
      : discussing
        ? t("bots.stopDiscussion", "토론 중지")
        : t("bots.stopTurn", "중지");
    dom.btnStopTurn.setAttribute("aria-label", delegating || discussing
      ? dom.btnStopTurn.textContent
      : t("bots.stopTurnNamed", "{{bot}}의 응답 중지", { bot: turn.bot.name }));
    dom.btnStopTurn.title = delegating
      ? t("bots.stopDelegationHelp", "분담 전체를 지금 멈춥니다. 남은 봇과 결과 카드는 실행하지 않고, 하던 말은 남기지 않습니다")
      : discussing
        ? t("bots.stopDiscussionHelp", "이 방의 진행 중인 토론을 멈춥니다")
        : t("bots.stopTurnHelp", "이 봇의 응답을 지금 멈춥니다. 하던 말은 남기지 않습니다");
  }

  /* The person's Stop. What the bot had said so far is not kept: its stream leaves the page, and the backend
   * turn_cancelled / bot_mood(idle) delta unwinds the bot's busy state. */
  async function stopTurn(ev) {
    const turn = stoppableTurn();
    if (!turn || state.stopActions.has(turn.bot.id) || state.stoppingBots.has(turn.bot.id)) return;
    const { bot, channelId } = turn;
    const plan = stoppablePlan(channelId);
    const roomWide = plan || isActiveRoomDiscussion(channelId);
    const runningAgy = plan
      ? activeTurnBotsInChannel(channelId).find((candidate) => candidate.binding?.provider === "antigravity")
      : null;
    state.stopActions.add(bot.id);
    state.stoppingBots.add(bot.id);
    if (activeSnapshot?.channelId === channelId) activeSnapshot.updatedBots.add(bot.id);
    syncStopButton();
    try {
      if (await invokePerson("bots_cancel_turn", { channel_id: channelId, bot_id: bot.id }, ev)) {
        const note = runningAgy
          ? t("bots.delegationStopQueuedAntigravity", "남은 분담 턴을 취소했습니다. 실행 중인 {{bot}} 호출은 끝날 때까지 유지되며 응답은 저장하지 않습니다", { bot: runningAgy.name })
          : turnStoppedNote(bot);
        if (roomWide) {
          if (activeSnapshot?.channelId === channelId) activeSnapshot = null;
          if (plan) state.stoppedPlans.set(channelId, plan.seq);
          if (matchesTurnChannel(bot.id, channelId)) state.stoppingBots.delete(bot.id);
          for (const member of [bot, ...roomMembers(channelId), ...activeTurnBotsInChannel(channelId)]) {
            state.cancelledStreams.add(streamKey(channelId, member.id));
            if (member.binding?.provider === "antigravity" && isBotRunningInChannel(member, channelId)) {
              state.stoppingBots.add(member.id);
            }
          }
          for (const [key] of channelStreamEntries(channelId)) state.cancelledStreams.add(key);
          state.discussionProgressByChannel.delete(channelId);
          state.activeDiscussionChannels.delete(channelId);
          clearChannelStream(channelId, note);
          renderDiscussionProgress();
        } else {
          state.cancelledStreams.add(streamKey(channelId, bot.id));
          clearBotStream(channelId, bot.id, note);
        }
        state.backgroundActiveByChannel.delete(channelId);
        renderRoomStatus();
        if (state.activeChannelId === channelId) dom.compileInfo.textContent = note;
      } else {
        state.stoppingBots.delete(bot.id);
      }
    } catch (err) {
      state.stoppingBots.delete(bot.id);
      dom.compileInfo.textContent = plainError(err);
    } finally {
      state.stopActions.delete(bot.id);
      renderBotsRail();
      renderStageBanner();
      syncSendButtonState();
    }
  }

  function turnStoppedNote(bot) {
    return t("bots.turnStopped", "{{bot}}의 응답을 중지했습니다", { bot: bot.name });
  }

  /* What the backend says of a turn the person stopped: not a failure, and the person's message stands. */
  function isTurnCancelled(err) {
    return errorWords(err) === "turn_cancelled";
  }

  function canQueueFor(bot) {
    return Boolean(bot && (state.sendingTurns.has(state.activeChannelId) || isTurnMood(botMood(bot))));
  }

  function isChannelLocked(channelId) {
    return state.sendingTurns.has(channelId) || state.relayActions.has(channelId) || state.roundActions.has(channelId) || pendingRewinds.has(channelId);
  }

  function composerBlocked() {
    return transcriptStatus !== "ready" || preparingFiles.has(state.activeChannelId) || pendingRewinds.has(state.activeChannelId);
  }

  function peerNames(ids) {
    return ids.map((id) => `@${state.registry.bots.find((bot) => bot.id === id)?.name || id}`).join(", ");
  }

  function setPendingRelay(channelId, pending) {
    if (pending?.waiting_peer_ids?.length) state.pendingRelays.set(channelId, pending);
    else state.pendingRelays.delete(channelId);
  }

  function relayDeltaVersion(channelId) {
    return state.relayDeltaVersions.get(channelId) ?? 0;
  }

  function setDiscardedRelay(channelId, ids, reason) {
    if (ids?.length) state.discardedRelays.set(channelId, { ids, reason });
  }

  function renderRelayCard() {
    const channelId = state.activeChannelId;
    const discarded = state.discardedRelays.get(channelId);
    dom.relayDiscardedNote.hidden = !discarded;
    const note = !discarded ? "" : discarded.reason === "deadline_expired"
      ? t("bots.relayDeadlineDiscarded", "릴레이 시간이 지나 다음 봇에 보내지 않았습니다: {{peers}}.", { peers: peerNames(discarded.ids) })
      : t("bots.relayDiscarded", "새 메시지로 이전 대기({{peers}})를 비웠습니다", { peers: peerNames(discarded.ids) });
    if (dom.relayDiscardedNote.textContent !== note) dom.relayDiscardedNote.textContent = note;
    const pending = state.pendingRelays.get(channelId);
    dom.relayCard.hidden = !pending;
    if (!pending) return;
    const action = state.relayActions.get(channelId);
    dom.relayCard.setAttribute("aria-busy", String(Boolean(action)));
    dom.relayPeers.textContent = t("bots.relayWaiting", "{{peers}}가 답하려고 대기 중", { peers: peerNames(pending.waiting_peer_ids) });
    dom.relayUsage.textContent = t("bots.relayUsage", "눌러서 이어가면 최대 2턴의 모델 사용량이 추가됩니다");
    dom.btnContinueRelay.textContent = action === "bots_continue_relay"
      ? t("bots.relayContinuing", "이어가는 중…") : t("bots.relayContinue", "+2턴 이어가기");
    dom.btnStopRelay.textContent = t("bots.relayStop", "멈추기");
    dom.btnContinueRelay.disabled = dom.btnStopRelay.disabled = isChannelLocked(channelId);
  }

  function showBusyPeers(ids) {
    if (!ids.length) return;
    dom.compileInfo.textContent = t("bots.relayPeersBusy", "{{peers}}는 다른 차례에 응답 중입니다", { peers: peerNames(ids) });
  }

  function streamKey(channelId, botId) {
    return `${channelId}:${botId}`;
  }

  function clearCancelledStreamsForChannel(channelId) {
    if (!channelId) return;
    if (activeSnapshot?.channelId === channelId) activeSnapshot = null;
    state.stoppedPlans.delete(channelId);
    const deleted = deletedChannelIds.has(channelId);
    if (deleted) {
      state.activeDiscussionChannels.delete(channelId);
      for (const [botId, room] of state.turnChannels) {
        if (room !== channelId) continue;
        state.turnChannels.delete(botId);
        state.stoppingBots.delete(botId);
      }
    }
    const prefix = `${channelId}:`;
    for (const key of [...state.cancelledStreams]) {
      if (!key.startsWith(prefix)) continue;
      if (deleted || !state.stoppingBots.has(key.slice(prefix.length))) state.cancelledStreams.delete(key);
    }
  }

  function clearBotStream(channelId, botId, told = undefined) {
    if (!channelId || !botId) return false;
    const removed = state.liveStreams.delete(streamKey(channelId, botId));
    if (removed) {
      if (told !== undefined) tellTurn(told);
      syncLiveStreamBanner();
    }
    return removed;
  }

  function endBotStream(channelId, botId) {
    if (!channelId || !botId) return;
    const key = streamKey(channelId, botId);
    const stream = state.liveStreams.get(key);
    if (!stream) return;
    if (!pendingDeltaRaf) {
      clearBotStream(channelId, botId, "");
      return;
    }
    stream.rested = true;
    syncLiveStreamBanner();
    afterDraws.push(() => {
      if (state.liveStreams.get(key) === stream) {
        state.liveStreams.delete(key);
        tellTurn("");
        syncLiveStreamBanner();
      }
    });
  }

  function channelStreamEntries(channelId) {
    const entries = [];
    for (const [key, stream] of state.liveStreams) {
      if (stream.channelId === channelId) entries.push([key, stream]);
    }
    return entries;
  }

  function deleteChannelStreams(channelId) {
    let removed = false;
    for (const [key, stream] of state.liveStreams) {
      if (stream.channelId === channelId) {
        state.liveStreams.delete(key);
        removed = true;
      }
    }
    return removed;
  }

  function clearChannelStream(channelId, told = "") {
    if (!deleteChannelStreams(channelId)) return;
    tellTurn(told);
    syncLiveStreamBanner();
  }

  /* A call of the person's ends. Its bubble goes at once; what the region says waits for the events it was sent that no
   * frame has drawn yet, for one of them may be the reply it is about to tell. */
  function endChannelStream(channelId) {
    const streams = channelStreamEntries(channelId);
    if (!streams.length) return;
    if (!pendingDeltaRaf) {
      clearChannelStream(channelId);
      return;
    }
    for (const [, stream] of streams) stream.rested = true;
    syncLiveStreamBanner();
    afterDraws.push(() => {
      let cleared = false;
      for (const [key, stream] of streams) {
        if (state.liveStreams.get(key) === stream) {
          state.liveStreams.delete(key);
          cleared = true;
        }
      }
      if (cleared) {
        tellTurn("");
        syncLiveStreamBanner();
      }
    });
  }

  function composerAttachmentLimit() {
    return state.maxComposerAttachments;
  }

  function backupAccountLimit() {
    return state.maxBackupAccounts;
  }

  function paintBackupAccountsLabel() {
    if (!dom.botBackupAccountsLabel) return;
    const limit = backupAccountLimit();
    dom.botBackupAccountsLabel.textContent = limit !== null
      ? t("bots.backupAccountsLabel", "한도 시 백업 계정 (최대 {{max}}개, 선택)", { max: limit })
      : t("bots.backupAccountsLabelNoCap", "한도 시 백업 계정 (선택)");
  }

  function paintAttachFilesTitle() {
    if (!dom.btnAttachFiles) return;
    const limit = composerAttachmentLimit();
    dom.btnAttachFiles.title = limit !== null
      ? t("bots.attachFilesTitle", "작업 공간 파일을 맥락으로 첨부합니다 (최대 {{max}}개)", { max: limit })
      : t("bots.attachFilesTitleNoCap", "작업 공간 파일을 맥락으로 첨부합니다");
  }

  function attachmentDedupeKey(att) {
    return att?.stored_rel_path || att?.path || formatAttachmentLabel(att);
  }

  function addComposerAttachment(att) {
    const key = attachmentDedupeKey(att);
    if (!key) return false;
    if (state.composerAttachments.some((item) => attachmentDedupeKey(item) === key)) return false;
    const limit = composerAttachmentLimit();
    if (limit !== null && state.composerAttachments.length >= limit) {
      dom.compileInfo.textContent = t("bots.attachmentLimitReached", "첨부는 최대 {{max}}개까지 넣을 수 있습니다.", {
        max: limit,
      });
      return false;
    }
    state.composerAttachments.push(att);
    return true;
  }

  function composerHasDraftContent() {
    if (!dom.composerInput) return false;
    return dom.composerInput.value !== "" || state.composerAttachments.length > 0
      || state.composerVaultNotes.length > 0 || preparingFiles.has(state.activeChannelId);
  }

  function isDraftMatchingTextOnly(draft, originalText) {
    return typeof originalText === "string"
      && originalText !== ""
      && draft?.text === originalText
      && !draft?.attachments?.length
      && !draft?.vaultNotes?.length;
  }

  function isComposerMatchingOriginal(originalText) {
    return isDraftMatchingTextOnly({
      text: dom.composerInput?.value,
      attachments: state.composerAttachments,
      vaultNotes: state.composerVaultNotes,
    }, originalText);
  }

  function restoreReselectComposerText(channelId, originalText) {
    if (state.activeChannelId !== channelId || composerHasDraftContent()) return false;
    if (typeof originalText !== "string" || originalText === "") return false;
    dom.composerInput.value = originalText;
    syncSendButtonState();
    return true;
  }

  function saveChannelDraft(channelId = state.activeChannelId) {
    if (!channelId || !dom.composerInput) return;
    const text = dom.composerInput.value;
    if (text === "" && state.composerAttachments.length === 0 && state.composerVaultNotes.length === 0) {
      state.channelDrafts.delete(channelId);
      return;
    }
    state.channelDrafts.set(channelId, {
      text,
      attachments: [...state.composerAttachments],
      vaultNotes: [...state.composerVaultNotes],
    });
  }

  function restoreChannelDraft(channelId = state.activeChannelId) {
    applyDraft(state.channelDrafts.get(channelId));
  }

  function applyDraft(draft) {
    dom.composerInput.value = draft?.text ?? "";
    state.composerAttachments = draft ? [...draft.attachments] : [];
    state.composerVaultNotes = draft ? [...draft.vaultNotes] : [];
    renderComposerAttachments();
  }

  function deleteChannelDraftState(channelId) {
    if (!channelId) return;
    preparingFiles.delete(channelId);
    state.channelDrafts.delete(channelId);
    state.askByChannel.delete(channelId);
    for (const key of [...state.failedDrafts.keys()]) {
      if (key.startsWith(`${channelId}::`)) state.failedDrafts.delete(key);
    }
  }

  function clearAllDraftState() {
    preparingFiles.clear();
    state.channelDrafts.clear();
    state.failedDrafts.clear();
    state.askByChannel.clear();
    failedOverrideSeq = 0;
    state.composerAttachments = [];
    state.composerVaultNotes = [];
    if (dom.composerInput) dom.composerInput.value = "";
    renderComposerAttachments();
  }

  function activateChannelDraft(channelId = state.activeChannelId) {
    ideHandoffNotice.remove();
    setVaultPickerOpen(false);
    closeMentionPopup();
    restoreChannelDraft(channelId);
    restoreFailedDraft();
  }

  function addAttachmentToChannelDraft(channelId, att) {
    const key = attachmentDedupeKey(att);
    if (!key || !channelId || deletedChannelIds.has(channelId)) return false;
    if (channelId === state.activeChannelId) {
      return addComposerAttachment(att);
    }
    const existing = state.channelDrafts.get(channelId) ?? { text: "", attachments: [], vaultNotes: [] };
    if (existing.attachments.some((item) => attachmentDedupeKey(item) === key)) return false;
    const limit = composerAttachmentLimit();
    if (limit !== null && existing.attachments.length >= limit) return false;
    existing.attachments.push(att);
    state.channelDrafts.set(channelId, existing);
    return true;
  }

  async function stageComposerFiles(ev, request, beforeStage = null) {
    if (ev?.isTrusted === false && window.__ALLOW_SYNTHETIC_TESTS__ !== true) return false;
    const targetChannelId = state.activeChannelId;
    const batch = preparingFiles.get(targetChannelId) ?? new Set();
    preparingFiles.set(targetChannelId, batch);
    batch.add(request);
    renderComposerAttachments();
    syncComposerTarget();
    try {
      const result = await request(targetChannelId);
      if (!result || preparingFiles.get(targetChannelId) !== batch) return false;
      if (beforeStage && !beforeStage(targetChannelId)) return false;
      let added = false;
      for (const file of Array.isArray(result) ? result : [result]) {
        if (addAttachmentToChannelDraft(targetChannelId, file)) added = true;
      }
      return added;
    } catch (err) {
      if (preparingFiles.get(targetChannelId) === batch && state.activeChannelId === targetChannelId) dom.compileInfo.textContent = plainError(err);
      return false;
    } finally {
      batch.delete(request);
      if (preparingFiles.get(targetChannelId) === batch) {
        if (!batch.size) preparingFiles.delete(targetChannelId);
        if (state.activeChannelId === targetChannelId) {
          renderComposerAttachments();
          syncComposerTarget();
        }
      }
    }
  }

  function pickContextFilesForActiveRoom(ev, { beforeStage = null } = {}) {
    return stageComposerFiles(ev, (channel_id) => invokePerson("bots_pick_context_files", { channel_id }, ev), beforeStage);
  }

  function loadAttachmentPreview(imgEl, channelId, relPath) {
    if (!imgEl || !relPath) return;
    const ch = channelId || state.activeChannelId;
    const cacheKey = `${ch}:${relPath}`;
    if (attachmentPreviewCache.has(cacheKey)) {
      const cached = attachmentPreviewCache.get(cacheKey);
      setAttachmentPreviewCache(cacheKey, cached);
      imgEl.src = cached;
      return;
    }
    let req = attachmentPreviewInflight.get(cacheKey);
    if (!req) {
      req = invokeCmd("bots_read_attachment_preview", {
        channel_id: ch,
        rel_path: relPath,
      }).then((dataUrl) => {
        if (typeof dataUrl === "string" && dataUrl.startsWith("data:")) {
          setAttachmentPreviewCache(cacheKey, dataUrl);
          return dataUrl;
        }
        return "";
      }).catch(() => "").finally(() => {
        attachmentPreviewInflight.delete(cacheKey);
      });
      attachmentPreviewInflight.set(cacheKey, req);
    }
    void req.then((url) => {
      if (url) imgEl.src = url;
    });
  }

  function buildAttachmentChip(att, { removable = false, channelId = state.activeChannelId } = {}) {
    const chip = document.createElement("span");
    chip.className = removable ? "bots-attachment-chip" : "bots-msg-attachment-chip";
    if (removable) chip.setAttribute("role", "listitem");
    const label = formatAttachmentLabel(att);
    if (att?.is_image === true) {
      chip.classList.add("is-image");
      const thumb = document.createElement("img");
      thumb.className = "bots-attachment-thumb";
      thumb.alt = label || "image";
      if (att.stored_rel_path) {
        loadAttachmentPreview(thumb, channelId, att.stored_rel_path);
      } else if (typeof att.preview_url === "string" && att.preview_url.startsWith("data:")) {
        thumb.src = att.preview_url;
      }
      chip.appendChild(thumb);
    }
    const name = document.createElement("span");
    name.className = "bots-attachment-name";
    name.textContent = label;
    if (att?.path && att.path !== label) name.title = att.path;
    chip.appendChild(name);
    if (att?.is_image === true && att.width != null && att.height != null) {
      const dims = document.createElement("span");
      dims.className = "bots-attachment-dims";
      dims.textContent = `${att.width}×${att.height}`;
      chip.appendChild(dims);
    }
    if (att?.truncated) {
      const trunc = document.createElement("span");
      trunc.className = removable ? "bots-attachment-trunc" : "bots-msg-attachment-trunc";
      trunc.textContent = t("bots.attachmentTruncated", "일부만 포함됨");
      chip.appendChild(trunc);
    }
    if (removable) {
      const key = attachmentDedupeKey(att);
      const remove = document.createElement("button");
      remove.type = "button";
      remove.className = "bots-attachment-remove";
      remove.textContent = "×";
      remove.setAttribute("aria-label", t("bots.removeAttachment", "{{name}} 첨부 제거", { name: label }));
      remove.addEventListener("click", () => {
        state.composerAttachments = state.composerAttachments.filter((item) => attachmentDedupeKey(item) !== key);
        renderComposerAttachments();
        syncSendButtonState();
      });
      chip.appendChild(remove);
    }
    return chip;
  }

  function buildMessageAttachments(attachments, channelId) {
    const list = document.createElement("div");
    list.className = "bots-msg-attachments";
    list.append(...attachments.map((att) => buildAttachmentChip(att, { channelId })));
    return list;
  }

  function renderComposerAttachments() {
    if (!dom.composerAttachments) return;
    paintAttachFilesTitle();
    const list = state.composerAttachments;
    const vaultNotes = state.composerVaultNotes;
    const limit = composerAttachmentLimit();
    const preparing = preparingFiles.has(state.activeChannelId);
    dom.composerAttachments.hidden = !preparing && list.length === 0 && vaultNotes.length === 0;
    if (dom.btnAttachFiles) dom.btnAttachFiles.disabled = limit !== null && list.length >= limit;
    const frag = document.createDocumentFragment();
    if (preparing) {
      const status = document.createElement("span");
      status.className = "bots-attachment-chip";
      status.setAttribute("role", "listitem");
      status.textContent = t("bots.preparingFiles", "첨부 준비 중… 준비가 끝나면 보낼 수 있습니다.");
      frag.appendChild(status);
    }
    for (const att of list) {
      frag.appendChild(buildAttachmentChip(att, { removable: true, channelId: state.activeChannelId }));
    }
    for (const note of vaultNotes) {
      const chip = document.createElement("span");
      chip.className = "bots-vault-chip";
      chip.setAttribute("role", "listitem");
      chip.dataset.vaultSlug = note.slug;
      const name = document.createElement("span");
      name.className = "bots-attachment-name";
      name.textContent = `[[${note.slug}]]${note.title && note.title !== note.slug ? ` · ${note.title}` : ""}`;
      chip.appendChild(name);
      const remove = document.createElement("button");
      remove.type = "button";
      remove.className = "bots-attachment-remove";
      remove.textContent = "×";
      remove.setAttribute("aria-label", t("bots.removeVaultNote", "{{name}} 볼트 참고 제거", { name: note.title || note.slug }));
      remove.addEventListener("click", () => {
        state.composerVaultNotes = state.composerVaultNotes.filter((item) => item.slug !== note.slug);
        renderComposerAttachments();
        syncSendButtonState();
      });
      chip.appendChild(remove);
      frag.appendChild(chip);
    }
    dom.composerAttachments.replaceChildren(frag);
  }

  function setVaultPickerOpen(open) {
    if (!dom.vaultPickerPopover || !dom.btnAttachVault) return;
    const next = Boolean(open);
    dom.vaultPickerPopover.hidden = !next;
    dom.btnAttachVault.setAttribute("aria-expanded", String(next));
    if (next) {
      dom.vaultSearchInput?.focus();
      void runVaultSearch(dom.vaultSearchInput?.value || "");
    } else {
      vaultSearchSeq += 1;
      if (vaultSearchTimer) {
        clearTimeout(vaultSearchTimer);
        vaultSearchTimer = null;
      }
      if (dom.vaultSearchInput) dom.vaultSearchInput.value = "";
      dom.vaultSearchResults?.replaceChildren();
      if (dom.vaultSearchEmpty) dom.vaultSearchEmpty.hidden = true;
    }
  }

  async function runVaultSearch(query = "") {
    if (!dom.vaultSearchResults || !dom.vaultSearchEmpty) return;
    const seq = ++vaultSearchSeq;
    const targetChannelId = state.activeChannelId;
    try {
      const matches = await invokeCmd("bots_search_vault", {
        query: String(query || "").trim(),
        limit: 8,
      });
      if (seq !== vaultSearchSeq || dom.vaultPickerPopover?.hidden || state.activeChannelId !== targetChannelId) return;
      const rows = Array.isArray(matches) ? matches : [];
      dom.vaultSearchEmpty.hidden = rows.length > 0;
      const frag = document.createDocumentFragment();
      for (const row of rows) {
        if (!row?.slug) continue;
        const btn = document.createElement("button");
        btn.type = "button";
        btn.className = "bots-vault-result";
        btn.setAttribute("role", "option");
        btn.dataset.vaultSlug = row.slug;
        const head = document.createElement("span");
        head.className = "bots-vault-result-head";
        const title = document.createElement("span");
        title.className = "bots-vault-result-title";
        title.textContent = row.title || row.slug;
        const slug = document.createElement("span");
        slug.className = "bots-vault-result-slug";
        slug.textContent = `[[${row.slug}]]`;
        head.append(title, slug);
        btn.appendChild(head);
        if (row.snippet) {
          const snippet = document.createElement("span");
          snippet.className = "bots-vault-result-snippet";
          snippet.textContent = row.snippet;
          btn.appendChild(snippet);
        }
        btn.addEventListener("click", () => {
          if (state.activeChannelId !== targetChannelId) return;
          if (!state.composerVaultNotes.some((n) => n.slug === row.slug)) {
            if (state.composerVaultNotes.length >= MAX_COMPOSER_VAULT_NOTES) {
              dom.compileInfo.textContent = t("bots.vaultLimitReached", "볼트 노트는 최대 {{max}}개까지 참고할 수 있습니다.", {
                max: MAX_COMPOSER_VAULT_NOTES,
              });
            } else {
              state.composerVaultNotes.push({ slug: row.slug, title: row.title || row.slug });
              renderComposerAttachments();
              syncSendButtonState();
            }
          }
          setVaultPickerOpen(false);
          dom.composerInput?.focus();
        });
        frag.appendChild(btn);
      }
      dom.vaultSearchResults.replaceChildren(frag);
    } catch (err) {
      if (seq !== vaultSearchSeq || dom.vaultPickerPopover?.hidden || state.activeChannelId !== targetChannelId) return;
      dom.vaultSearchResults.replaceChildren();
      dom.vaultSearchEmpty.hidden = false;
      dom.compileInfo.textContent = plainError(err);
    }
  }

  function buildFailedTurnStripNodes(failure) {
    const textWrap = document.createElement("div");
    textWrap.className = "bots-failed-turn-copy";
    const who = document.createElement("strong");
    who.textContent = failure.botId ? botName(failure.botId) : "";
    const reason = document.createElement("span");
    reason.className = "bots-field-hint";
    reason.textContent = errorKindNote(failure.errorKind);
    if (who.textContent) textWrap.appendChild(who);
    textWrap.appendChild(reason);

    const actions = document.createElement("div");
    actions.className = "bots-inline-actions";
    if (failure.errorKind === "attachment_retry_reselect") {
      const reattachBtn = document.createElement("button");
      reattachBtn.type = "button";
      reattachBtn.className = "bots-btn bots-btn-secondary";
      reattachBtn.textContent = t("bots.reattachFiles", "파일 다시 첨부");
      reattachBtn.disabled = isChannelLocked(state.activeChannelId);
      const draftConflictNotice = () => t("bots.reattachDraftConflict", "작성 중인 다른 초안이 있어 이전 실패의 파일을 다시 첨부하지 않았습니다. 초안을 비운 뒤 다시 첨부하거나, 일반 첨부 버튼으로 새 초안에 파일을 추가하세요.");
      reattachBtn.addEventListener("click", (ev) => {
        const targetChannelId = failure.channelId || state.activeChannelId;
        if (state.activeChannelId !== targetChannelId) return;
        const originalText = resolveOriginalHumanText(targetChannelId, failure.triggerSeq);
        const hasKnownOriginal = typeof originalText === "string" && originalText !== "";
        const isEmpty = !composerHasDraftContent();
        const isOriginalDraft = hasKnownOriginal && isComposerMatchingOriginal(originalText);
        if (!hasKnownOriginal) {
          dom.compileInfo.textContent = isEmpty
            ? t("bots.reattachOriginalMissing", "원래 질문 메시지를 찾을 수 없어 파일을 다시 첨부하지 않았습니다. 새 메시지에 일반 첨부 버튼으로 파일을 붙여 보내세요.")
            : draftConflictNotice();
          return;
        }
        if (!isEmpty && !isOriginalDraft) {
          dom.compileInfo.textContent = draftConflictNotice();
          return;
        }
        if (isEmpty) restoreReselectComposerText(targetChannelId, originalText);
        void pickContextFilesForActiveRoom(ev, {
          beforeStage: (pickedChannelId) => {
            const currentFailure = state.failedTurnsByChannel.get(pickedChannelId);
            if (state.activeChannelId !== pickedChannelId
              || !currentFailure
              || currentFailure.triggerSeq !== failure.triggerSeq
              || currentFailure.errorKind !== "attachment_retry_reselect"
              || !isComposerMatchingOriginal(originalText)) {
              if (state.activeChannelId === pickedChannelId
                && composerHasDraftContent()
                && !isComposerMatchingOriginal(originalText)) {
                dom.compileInfo.textContent = draftConflictNotice();
              }
              return false;
            }
            return true;
          },
        }).then((added) => {
          if (added) {
            state.failedTurnsByChannel.delete(targetChannelId);
            if (state.activeChannelId === targetChannelId) renderFailedTurnStrip();
            dom.composerInput?.focus();
          }
        });
      });
      actions.appendChild(reattachBtn);
    } else if (failure.triggerSeq != null) {
      const retryBtn = document.createElement("button");
      retryBtn.type = "button";
      retryBtn.className = "bots-btn bots-btn-secondary";
      retryBtn.textContent = t("bots.retryTurn", "다시 시도");
      retryBtn.disabled = isChannelLocked(state.activeChannelId);
      retryBtn.addEventListener("click", (ev) => void retryTurnAction(failure, ev));
      actions.appendChild(retryBtn);
    }

    if (failure.errorKind === "auth_required") {
      const authBtn = document.createElement("button");
      authBtn.type = "button";
      authBtn.className = "bots-btn bots-btn-you";
      authBtn.textContent = t("bots.openAccountSettings", "계정 설정 열기");
      authBtn.addEventListener("click", () => void invokeCmd("open_ide_accounts_settings"));
      actions.appendChild(authBtn);
    }
    return [textWrap, actions];
  }

  function buildFailedOverrideStripNodes(channelId, { key, draft }) {
    const textWrap = document.createElement("div");
    textWrap.className = "bots-failed-turn-copy";
    const who = document.createElement("strong");
    who.textContent = draft.botId ? botName(draft.botId) : t("bots.editRewindAndSend", "이 방에서 되감고 다시 보내기");
    const reason = document.createElement("span");
    reason.className = "bots-field-hint";
    reason.textContent = t("bots.failedEditDraftNote", "전송 전 거절된 수정문을 따로 보관했습니다 ({{reason}}).", {
      reason: errorKindNote(draft.errorKind),
    });
    const preview = document.createElement("div");
    preview.className = "bots-msg-text bots-failed-edit-text";
    preview.textContent = draft.text;
    textWrap.append(who, reason, preview);
    if (draft.attachments.length) textWrap.appendChild(buildMessageAttachments(draft.attachments, channelId));

    const actions = document.createElement("div");
    actions.className = "bots-inline-actions";
    const restoreBtn = document.createElement("button");
    restoreBtn.type = "button";
    restoreBtn.className = "bots-btn bots-btn-secondary bots-failed-edit-restore";
    restoreBtn.textContent = t("bots.restoreFailedEdit", "입력창에 복원");
    restoreBtn.addEventListener("click", () => {
      if (state.activeChannelId !== channelId || deletedChannelIds.has(channelId)) return;
      if (composerHasDraftContent()) {
        dom.compileInfo.textContent = t("bots.restoreFailedEditOccupied", "입력창에 작성 중인 초안이 있어 덮어쓰지 않았습니다. 현재 초안을 먼저 보내거나 비운 뒤 복원하세요.");
        return;
      }
      state.failedDrafts.delete(key);
      if (!roomMembers(channelId).length && draft.botId !== state.activeBotId && state.registry.bots.some((b) => b.id === draft.botId)) {
        void selectBot(draft.botId, { restoreDraft: false });
      }
      applyDraft(draft);
      renderFailedTurnStrip();
      syncSendButtonState();
      dom.composerInput.focus();
    });
    const dismissBtn = document.createElement("button");
    dismissBtn.type = "button";
    dismissBtn.className = "bots-btn bots-btn-ghost bots-failed-edit-dismiss";
    dismissBtn.textContent = t("bots.dismissNotice", "닫기");
    dismissBtn.addEventListener("click", () => {
      state.failedDrafts.delete(key);
      renderFailedTurnStrip();
    });
    actions.append(restoreBtn, dismissBtn);
    return [textWrap, actions];
  }

  /* A failure the room kept is told and retried on its own line. Files to pick again are asked for here, and nothing is
   * said before the room's lines are read. */
  function unkeptFailure(channelId) {
    const failure = state.messages.length ? state.failedTurnsByChannel.get(channelId) : null;
    const kept = failure && failure.errorKind !== "attachment_retry_reselect" && state.messages.some((m) =>
      m.kind === "turn_failed" && m.sender_id === failure.botId && (m.trigger_seq ?? m.reply_to_seq) === failure.triggerSeq);
    return kept ? null : failure;
  }

  /* The room ends with the person's message and nothing runs: its turn left no line, as when the app closed on it.
   * It is no news to a person who stopped that turn in this window, or who is already writing the next message. */
  function unansweredTurn(channelId) {
    const last = state.messages.at(-1);
    if (last?.kind !== "human" || last._optimistic || last.channel_id !== channelId || composerHasDraftContent()) return null;
    if (isChannelLocked(channelId) || isActiveRoomDiscussion(channelId) || state.backgroundActiveByChannel.get(channelId)
      || activeTurnBotsInChannel(channelId).length) return null;
    const bot = composerTarget(mentionedBots(last.text), roomMembers(channelId));
    if (!bot || state.cancelledStreams.has(streamKey(channelId, bot.id))) return null;
    return { channelId, botId: bot.id, errorKind: "no_reply", triggerSeq: last.seq };
  }

  function renderFailedTurnStrip() {
    if (!dom.failedTurnStrip) return;
    const channelId = state.activeChannelId;
    const overrideEntry = findFailedOverrideDraft(channelId);
    const failure = unkeptFailure(channelId) ?? unansweredTurn(channelId);
    dom.failedTurnStrip.dataset.tone = failure?.errorKind === "no_reply" && !overrideEntry ? "quiet" : "halt";
    dom.failedTurnStrip.hidden = !failure && !overrideEntry;
    if (!failure && !overrideEntry) {
      dom.failedTurnStrip.replaceChildren();
      return;
    }
    const nodes = [];
    if (failure) nodes.push(...buildFailedTurnStripNodes(failure));
    if (overrideEntry) nodes.push(...buildFailedOverrideStripNodes(channelId, overrideEntry));
    dom.failedTurnStrip.replaceChildren(...nodes);
  }

  async function retryTurnAction({ channelId, botId, triggerSeq }, ev) {
    const targetChannelId = channelId || state.activeChannelId;
    if (!botId || triggerSeq == null || isChannelLocked(targetChannelId)) return;
    state.cancelledStreams.delete(streamKey(targetChannelId, botId));
    const deltaVersion = relayDeltaVersion(targetChannelId);
    const turn = { botId, ended: false, humanSeq: triggerSeq, failedErrorKind: null };
    state.sendingTurns.set(targetChannelId, turn);
    const originalText = resolveOriginalHumanText(targetChannelId, triggerSeq);
    state.failedTurnsByChannel.delete(targetChannelId);
    renderFailedTurnStrip();
    syncSendButtonState();
    let retryCancelled = false;
    try {
      const out = await invokePerson("bots_retry_turn", {
        channel_id: targetChannelId,
        bot_id: botId,
        trigger_seq: triggerSeq,
      }, ev);
      if (relayDeltaVersion(targetChannelId) === deltaVersion && out?.pending_relay) {
        setPendingRelay(targetChannelId, out.pending_relay);
      }
      if (state.activeChannelId === targetChannelId) {
        if (out?.bot_message) appendMessageIfNew(out.bot_message);
        else if (out?.message) appendMessageIfNew(out.message);
        else if (out?.seq != null && out?.kind) appendMessageIfNew(out);
        dom.compileInfo.textContent = "";
      }
      renderStageBanner();
      refreshUsageFromOutput(targetChannelId, out);
    } catch (err) {
      if (state.composerMoodOwners.get(botId) === turn) {
        handleDelta({ kind: "bot_mood", channel_id: targetChannelId, bot_id: botId, mood: "idle" });
      }
      if (isTurnCancelled(err)) {
        retryCancelled = true;
        const bot = state.registry.bots.find((b) => b.id === botId) || { name: botId };
        state.cancelledStreams.add(streamKey(targetChannelId, botId));
        dom.compileInfo.textContent = turnStoppedNote(bot);
        clearBotStream(targetChannelId, botId, turnStoppedNote(bot));
      } else {
        const errorKind = inferErrorKind(err);
        dom.compileInfo.textContent = `${botName(botId)} — ${endpointFailureNote(err) ?? plainError(err)}`;
        state.failedTurnsByChannel.set(targetChannelId, {
          channelId: targetChannelId,
          botId,
          errorKind,
          triggerSeq,
          originalText,
        });
        if (errorKind === "attachment_retry_reselect") {
          restoreReselectComposerText(targetChannelId, originalText);
        }
        renderFailedTurnStrip();
      }
    } finally {
      endBotStream(targetChannelId, botId);
      if (state.composerMoodOwners.get(botId) === turn) state.composerMoodOwners.delete(botId);
      state.sendingTurns.delete(targetChannelId);
      syncSendButtonState();
    }
  }

  async function actOnRelay(cmd, ev) {
    const channel_id = state.activeChannelId;
    const pending = state.pendingRelays.get(channel_id);
    if (!pending || isChannelLocked(channel_id)) return;
    const continuing = cmd === "bots_continue_relay";
    const busyPeers = continuing ? state.registry.bots.filter((bot) =>
      pending.waiting_peer_ids.includes(bot.id) && isBotBusy(bot)).map((bot) => bot.id) : [];
    const deltaVersion = relayDeltaVersion(channel_id);
    state.relayActions.set(channel_id, cmd);
    syncSendButtonState();
    try {
      const out = continuing
        ? await invokePerson("bots_continue_relay", { channel_id }, ev)
        : await invokePerson("bots_stop_relay", { channel_id }, ev);
      if (relayDeltaVersion(channel_id) === deltaVersion) {
        setPendingRelay(channel_id, out?.pending_relay);
        setDiscardedRelay(channel_id, out?.discarded_relay_peers, "deadline_expired");
      }
      if (state.activeChannelId === channel_id) {
        for (const msg of out?.peer_replies ?? []) appendMessageIfNew(msg);
        showBusyPeers(busyPeers.filter((id) => !out?.peer_replies?.some((msg) => msg.sender_id === id)));
      }
      if (continuing) refreshUsageFromOutput(channel_id, out);
    } catch {
      if (state.activeChannelId === channel_id) {
        dom.compileInfo.textContent = t("bots.relayActionFailed", "릴레이 상태를 바꾸지 못했습니다. 다시 시도하세요.");
      }
    } finally {
      if (continuing) endChannelStream(channel_id);
      state.relayActions.delete(channel_id);
      syncSendButtonState();
    }
  }

  function renderQueueLoadWarning() {
    const warning = state.queueLoadWarning;
    if (!warning) return;
    const text = warning === "preserved_aside"
      ? t("bots.queuePreserved", "읽을 수 없는 대기 줄 파일은 따로 보관했습니다. 대기 줄을 비운 채 시작했습니다.")
      : warning === "restart_not_saved"
        ? t("bots.queueRestartNotSaved", "대기 줄이 멈춤 상태로 시작했습니다. 파일에 멈춤 상태를 저장하지 못했습니다.")
        : t("bots.queueLeftUntouched", "읽을 수 없는 대기 줄 파일은 그대로 두었습니다. 대기 줄은 비어 있고 사용할 수 없습니다.");
    if (dom.queueLoadWarning.textContent !== text) dom.queueLoadWarning.textContent = text;
    dom.queueLoadWarning.hidden = false;
  }

  function queueStatusLabel(status) {
    switch (status) {
      case "stopped_on_restart": return t("bots.queueStoppedOnRestart", "재시작으로 멈춤 — 자동 실행 안 함");
      case "paused_takeover": return t("bots.queuePausedTakeover", "직접 제어로 일시정지");
      case "paused_turn_failed": return t("bots.queuePausedTurnFailed", "앞 턴 실패로 일시정지");
      case "paused_stopped": return t("bots.queuePausedStopped", "중지해서 일시정지");
      default: return "";
    }
  }

  /* What waits for the bots that have a message waiting in this room. A bot answers its messages in one order, so what
   * it holds for another room is listed too, by that room's name: the two buttons act on what the box lists. */
  function queuedHere() {
    const bots = new Set(state.queuedMessages.filter((item) => item.channel_id === state.activeChannelId).map((item) => item.bot_id));
    return state.queuedMessages.filter((item) => bots.has(item.bot_id));
  }

  /* A message put in now waits for the person, not for the bot. */
  function isQueueHeld(bot) {
    return state.takeoverByBot.has(bot.id)
      || Boolean(queueStatusLabel(state.queuedMessages.find((item) => item.bot_id === bot.id)?.status));
  }

  function renderQueueTray() {
    const items = queuedHere();
    dom.queueTray.hidden = items.length === 0;
    if (!items.length) {
      dom.queueList.replaceChildren();
      return;
    }
    const busy = items.some((item) => state.queueActions.has(item.bot_id));
    dom.queueTray.setAttribute("aria-busy", String(busy));
    dom.queueCount.textContent = t("bots.queueCount", "대기 줄 {{count}}", { count: items.length });
    const statuses = [...new Set(items.map((item) => item.status))].map(queueStatusLabel).filter(Boolean);
    dom.queueStatuses.replaceChildren(...statuses.map((label) => {
      const badge = document.createElement("span");
      badge.className = "bots-pill bots-pill-warn";
      badge.textContent = label;
      return badge;
    }));
    dom.queueActions.hidden = !statuses.length;
    dom.btnQueueResume.textContent = t("bots.queueResume", "다시 보내기");
    dom.btnQueueClear.textContent = t("bots.queueClear", "모두 지우기");
    dom.btnQueueResume.disabled = dom.btnQueueClear.disabled = busy;

    dom.queueList.replaceChildren(...items.map((item, index) => {
      const row = document.createElement("li");
      const to = document.createElement("span");
      to.className = "bots-queue-to";
      to.textContent = `@${botName(item.bot_id)}${item.channel_id === state.activeChannelId ? "" : ` · #${channelLabel(item.channel_id)}`}`;
      const preview = document.createElement("span");
      preview.className = "bots-queue-preview";
      preview.id = `queue-preview-${index}`;
      preview.textContent = item.text.replace(/\s+/g, " ");
      preview.title = item.text;
      const cancel = document.createElement("button");
      cancel.type = "button";
      cancel.className = "bots-btn bots-btn-secondary";
      cancel.textContent = t("bots.cancel", "취소");
      cancel.setAttribute("aria-describedby", preview.id);
      cancel.disabled = busy;
      cancel.addEventListener("click", (ev) => void actOnQueue([item.bot_id], ev,
        () => invokePerson("bots_queue_cancel", { queue_id: item.id }, ev)));
      row.append(to, preview, cancel);
      return row;
    }));
  }

  async function actOnQueue(botIds, ev, press) {
    if (botIds.some((id) => state.queueActions.has(id)) || (ev.isTrusted === false && window.__ALLOW_SYNTHETIC_TESTS__ !== true)) return false;
    const channelId = state.activeChannelId;
    for (const id of botIds) state.queueActions.add(id);
    dom.compileInfo.textContent = "";
    syncSendButtonState();
    renderQueueTray();
    try {
      // queue_updated is a full snapshot. The enqueue receipt might already
      // have left the queue by the time it arrives.
      await press();
      return true;
    } catch (err) {
      if (state.activeChannelId === channelId) {
        dom.compileInfo.textContent = err?.code === "queue_full"
          ? t("bots.queueFull", "봇당 대기 줄은 최대 5개까지입니다")
          : t("bots.queueActionFailed", "대기 줄을 바꾸지 못했습니다. 다시 시도하세요.");
      }
      return false;
    } finally {
      for (const id of botIds) state.queueActions.delete(id);
      syncSendButtonState();
      renderQueueTray();
    }
  }

  async function enqueueComposerMessage(ev) {
    if (composerBlocked()) return;
    const draft = dom.composerInput.value;
    const text = draft.trim();
    const bot = composerTarget(mentionedBots(text));
    if (!text || !canQueueFor(bot) || state.queueActions.has(bot.id)) return;
    if (state.composerAttachments.length > 0 || state.composerVaultNotes.length > 0) {
      dom.compileInfo.textContent = t("bots.queueAttachmentsUnsupported", "대기 줄에는 파일이나 볼트 노트를 함께 올릴 수 없습니다. 첨부를 빼고 글만 올리거나, 봇 응답이 끝난 뒤 함께 보내세요.");
      return;
    }
    const channel_id = state.activeChannelId;
    if (!await actOnQueue([bot.id], ev, () => invokePerson("bots_queue_enqueue", {
      channel_id, bot_id: bot.id, text, force_reanchor: false,
    }, ev))) return;
    state.failedDrafts.delete(failedDraftKey(channel_id, bot.id));
    if (state.activeChannelId === channel_id) {
      if (isComposerMatchingOriginal(draft)) {
        dom.composerInput.value = "";
        state.channelDrafts.delete(channel_id);
        state.askByChannel.delete(channel_id);
        closeMentionPopup();
        syncSendButtonState();
      }
    } else if (isDraftMatchingTextOnly(state.channelDrafts.get(channel_id), draft)) {
      state.channelDrafts.delete(channel_id);
      state.askByChannel.delete(channel_id);
    }
  }

  function failedDraftKey(channelId, botId) {
    return `${channelId}::${botId}`;
  }

  function failedOverrideDraftKey(channelId, botId, attemptId = ++failedOverrideSeq) {
    return `${channelId}::${botId}::override::${attemptId}`;
  }

  function saveFailedOverrideDraft(channelId, botId, text, errorKind, attachments) {
    if (!channelId || !botId || typeof text !== "string" || !text || deletedChannelIds.has(channelId)) return;
    const key = failedOverrideDraftKey(channelId, botId);
    state.failedDrafts.set(key, {
      channelId,
      botId,
      text,
      errorKind,
      fromOverride: true,
      attachments,
      vaultNotes: [],
    });
  }

  function findFailedOverrideDraft(channelId) {
    if (deletedChannelIds.has(channelId)) return null;
    const [key, draft] = [...state.failedDrafts].findLast(([, one]) => one.channelId === channelId && one.fromOverride) ?? [];
    return key ? { key, draft } : null;
  }

  /* A message that failed goes back into its room's empty box, and the way it was asked with it. A room with no bots
   * of its own writes to the bot picked in the list, so there it waits for that bot. */
  function restoreFailedDraft() {
    if (composerHasDraftContent()) return false;
    const channelId = state.activeChannelId;
    const anyBot = roomMembers(channelId).length > 0;
    const kept = [...state.failedDrafts].filter(([, draft]) => draft.channelId === channelId && (anyBot || draft.botId === state.activeBotId));
    const [key, draft] = kept.findLast(([, one]) => !one.fromOverride) ?? kept.at(-1) ?? [];
    if (!key) return false;
    applyDraft(draft);
    if (draft.ask) state.askByChannel.set(channelId, draft.ask);
    else state.askByChannel.delete(channelId);
    state.failedDrafts.delete(key);
    return true;
  }

  function memoryFromFields() {
    return dom.memoryFields.map((field, index) => {
      const items = field.value.split("\n").map((line) => line.trim()).filter(Boolean);
      return `${state.memoryHeadings[index]}\n${items.map((item) => `- ${item}\n`).join("")}`;
    }).join("\n");
  }

  // The section editor is a projection of canonical Markdown, not a second
  // parser. Leave legacy or hand-formatted text intact in the source editor.
  function showMemoryFields() {
    const raw = dom.memoryDoc.value;
    const blocks = raw.split("\n\n");
    dom.memoryFields.forEach((field, i) => {
      field.value = (blocks[i] || "").split("\n").slice(1).map((line) => line.replace(/^- /, "")).join("\n").trimEnd();
    });
    const canonical = state.memoryHeadings.length === dom.memoryFields.length && memoryFromFields() === raw;
    dom.memorySections.hidden = !canonical;
    if (!canonical && raw) dom.memorySource.open = true;
  }

  function syncDocControls() {
    const locked = !inspectorDocs || inspectorDocs.bot_id !== state.activeBotId || savingDocs.has(state.activeBotId);
    for (const el of [dom.roleDoc, dom.memoryDoc, ...dom.memoryFields, dom.saveDocs]) el.disabled = locked;
  }

  function rememberDocEdit() {
    if (!inspectorDocs || inspectorDocs.bot_id !== state.activeBotId) return;
    const id = inspectorDocs.bot_id;
    const draft = {};
    if (dom.roleDoc.value !== inspectorDocs.role_md) {
      draft.role = dom.roleDoc.value;
      draft.baseRole = docDrafts.get(id)?.baseRole ?? inspectorDocs.role_md;
    }
    if (dom.memoryDoc.value !== inspectorDocs.memory_md) {
      draft.memory = dom.memoryDoc.value;
      draft.base = docDrafts.get(id)?.base ?? inspectorDocs.memory_md;
    }
    if (draft.role != null || draft.memory != null) docDrafts.set(id, draft);
    else docDrafts.delete(id);
    dom.inspectorFeedback.textContent = "";
    updateDocByteLabels();
  }

  function syncInspectorDocs(docs) {
    if (docs && docs.bot_id !== state.activeBotId) return;
    if (docs) {
      inspectorRead++;
      dom.inspectorDocs.removeAttribute("aria-busy");
    }
    inspectorDocs = docs;
    const draft = docs && docDrafts.get(docs.bot_id);
    dom.roleDoc.value = draft?.role ?? docs?.role_md ?? "";
    dom.memoryDoc.value = draft?.memory ?? docs?.memory_md ?? "";
    showMemoryFields();
    const conflict = (draft?.base != null && draft.base !== docs.memory_md)
      || (draft?.baseRole != null && draft.baseRole !== docs.role_md);
    dom.memoryConflict.hidden = !conflict;
    dom.memoryConflict.open = false;
    dom.memoryConflict.querySelector("pre").textContent = conflict ? `${docs.role_md}\n\n${docs.memory_md}` : "";
    dom.inspectorFeedback.textContent = conflict ? plainError("docs_changed") : "";
    dom.reloadDocs.hidden = true;
    syncDocControls();
    updateDocByteLabels();
  }

  async function loadInspectorDocs(botId) {
    const read = ++inspectorRead;
    syncInspectorDocs(null);
    dom.memorySource.open = false;
    dom.inspectorDocs.setAttribute("aria-busy", "true");
    try {
      const docs = await invokeCmd("bots_read_docs", { bot_id: botId });
      if (read !== inspectorRead || state.activeBotId !== botId) return;
      if (docs?.bot_id !== botId) throw new Error("document owner mismatch");
      syncInspectorDocs(docs);
    } catch {
      if (read !== inspectorRead || state.activeBotId !== botId) return;
      dom.inspectorFeedback.textContent = t("bots.docsReadFailed", "{{bot}}의 역할과 기억을 읽지 못했습니다.", { bot: botName(botId) });
      dom.reloadDocs.hidden = false;
    } finally {
      if (read === inspectorRead) dom.inspectorDocs.removeAttribute("aria-busy");
    }
  }

  async function selectBot(botId, { restoreDraft = true } = {}) {
    if (botId !== state.activeBotId) showCardError(null);
    state.activeBotId = botId;
    if (restoreDraft) restoreFailedDraft();
    syncSendButtonState();
    renderQueueTray();
    renderBotsRail();
    renderStageBanner();
    if (inspectorDocs?.bot_id !== botId) await loadInspectorDocs(botId);
  }

  function populateModalPickers() {
    dom.formShape.innerHTML = SHAPES.map((s) => `<option value="${s.id}">${s.label}</option>`).join("");
    dom.formPalette.innerHTML = PALETTES.map((p) => `<option value="${p.id}">${p.label}</option>`).join("");
  }

  function runnableAcpAgents() {
    return (state.externalProviders ?? []).filter((row) => row.runnable_as_bot === true);
  }

  function acpAgentLabel(agentId) {
    if (!agentId) return "";
    return (state.externalProviders ?? []).find((row) => row.id === agentId)?.label || agentId;
  }

  function populateModalProviders(preferred) {
    function option(provider, meta) {
      const wire = wireLabel(meta);
      const label = providerLabel(provider);
      return new Option(wire ? `${label} (${wire})` : label, provider);
    }
    const providersList = [...(state.providers ?? [])];
    if (runnableAcpAgents().length > 0 && !providersList.some((meta) => meta.provider === "acp")) {
      providersList.push({
        provider: "acp",
        wire_kind: "acp",
        supports_effort: false,
        supports_multiplexing: true,
        requires_slot_serialization: false,
        runnable: true,
        reports_system_login: false,
      });
    }
    const options = providersList
      .filter((meta) => meta.runnable !== false)
      .map((meta) => option(meta.provider, meta));
    const editingProvider = state.registry.bots.find((bot) => bot.id === state.editingBotId)?.binding.provider;
    if (editingProvider && !options.some((opt) => opt.value === editingProvider)) {
      options.push(option(editingProvider));
    }
    dom.formProvider.replaceChildren(...options);
    if (options.some((opt) => opt.value === preferred)) dom.formProvider.value = preferred;
    syncBotModalFooter();
  }

  function modelsForProvider(provider) {
    const rows = state.lineup?.[provider];
    return Array.isArray(rows) && rows.length
      ? rows
      : [{ id: "auto", efforts: ["medium", "high"] }];
  }

  function refreshEffortOptions(prev = dom.formEffort.value) {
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

  function accountOptionLabel(account) {
    const auth = account.auth_kind === "api-key"
      ? t("bots.authApiKey", "API 키")
      : account.auth_kind === "google-oauth"
        ? t("bots.authGoogle", "Google OAuth")
        : account.auth_kind === "oauth"
          ? t("bots.authOAuth", "OAuth 로그인")
          : null;
    return [accountLabel(account), auth, accountStateLabel(account)].filter(Boolean).join(" · ");
  }

  function renderModalAccountStatus(matchingAccounts, followIde) {
    const provider = dom.formProvider.value;
    const accounts = matchingAccounts ?? state.accounts.filter((account) => account.provider === provider);
    const accountId = dom.formAccount.value;
    const option = accounts.find((account) => !account.is_system && account.id === accountId);
    const { tone, modalText } = accountId === ""
      ? (followIde ?? followIdeAccountState(providerMeta(provider), accounts))
      : {
        tone: !option?.signed_in ? "halt" : option.active ? "ok" : "warn",
        modalText: !option
          ? t("bots.accountLoginMissing", "로그인이 확인되지 않았습니다. IDE 계정 설정을 확인하세요.")
          : !option.signed_in
            ? t("bots.accountLoginExpired", "로그인이 만료되었거나 로그아웃되었습니다. IDE에서 다시 로그인하세요.")
            : option.active
              ? t("bots.accountPinnedActive", "이 계정에 고정됩니다. IDE 계정이 바뀌면 이 봇은 멈춥니다.")
              : t("bots.accountNotSelected", "IDE에서 사용 중인 계정이 아닙니다. 봇은 IDE 계정을 바꾸지 않습니다."),
      };
    dom.modalAccountStatus.classList.toggle("is-ok", tone === "ok");
    dom.modalAccountStatus.classList.toggle("is-warn", tone === "warn");
    dom.modalAccountStatus.classList.toggle("is-halt", tone === "halt");
    dom.modalAccountStatus.textContent = modalText;
  }

  /* The saved connections a bot's form may fill itself from, after "enter it myself". One a bot cannot talk to as it
   * stands is named and left unpickable. */
  function populateSavedApiPicker() {
    const rows = state.savedApiConnections ?? [];
    dom.savedApiField.hidden = rows.length === 0 || !isEndpointProvider(dom.formProvider.value);
    const options = [new Option(t("bots.savedApiManual", "직접 입력"), "")];
    for (const connection of rows) {
      const usable = connection.api_style === "openai_compatible";
      const option = new Option(
        usable
          ? [connection.label, hostOfAddress(connection.base_url)].filter(Boolean).join(" · ")
          : t("bots.savedApiOtherFmt", "{{label}} · 봇이 쓸 수 없는 방식", { label: connection.label }),
        connection.id,
      );
      option.disabled = !usable;
      options.push(option);
    }
    dom.formSavedApi.replaceChildren(...options);
    if (!savedApiById(modalSavedApiId)) modalSavedApiId = "";
    dom.formSavedApi.value = modalSavedApiId;
    paintSavedApiModels();
    paintSavedApiNote();
  }

  /* The model names the picked connection lists, offered under the model field; the field still takes any name typed. */
  function paintSavedApiModels() {
    dom.endpointModelOptions.replaceChildren(
      ...(savedApiById(modalSavedApiId)?.models ?? []).map((id) => new Option("", id)),
    );
  }

  /* Whether the picked connection still describes the form: its key goes only to the address it was saved for. */
  function savedApiApplies() {
    const connection = savedApiById(modalSavedApiId);
    return Boolean(connection)
      && connection.base_url.trim().replace(/\/+$/, "") === dom.formEndpointUrl.value.trim().replace(/\/+$/, "");
  }

  function probeSavedApiKey(savedApiId, event = null) {
    if (!event) return Promise.resolve(false);
    const connection = savedApiById(savedApiId);
    if (!connection || connection.api_style !== "openai_compatible" || connection.has_api_key) {
      return Promise.resolve(Boolean(connection?.api_style === "openai_compatible" && connection?.has_api_key));
    }
    if (savedApiKeyProbes.has(savedApiId)) return savedApiKeyProbes.get(savedApiId);
    const pending = invokePerson("bots_saved_api_key_present", { saved_api_id: savedApiId }, event)
      .then((present) => {
        const current = savedApiById(savedApiId);
        if (current === connection && present === true) {
          current.has_api_key = true;
          if (!dom.modal.hidden && modalSavedApiId === savedApiId) paintSavedApiNote();
          renderSharedLists();
        }
        return Boolean(present);
      })
      .catch(() => false);
    savedApiKeyProbes.set(savedApiId, pending);
    return pending;
  }

  /* One line when the form will copy the IDE's saved key for this connection; nothing while a key is typed. */
  function paintSavedApiNote() {
    const selected = savedApiById(modalSavedApiId);
    const copies = selected?.api_style === "openai_compatible"
      && Boolean(selected?.has_api_key)
      && savedApiApplies()
      && !dom.formEndpointKey.value.trim();
    dom.savedApiNote.hidden = !copies;
    dom.savedApiNote.textContent = copies
      ? t("bots.savedApiKeyNote", "이 연결의 키가 IDE에 저장되어 있어요 · 저장하면 이 봇 전용 보관함에 복사하고, 화면에는 나오지 않아요")
      : "";
  }

  function pickSavedApi(ev) {
    const connection = savedApiById(dom.formSavedApi.value);
    modalSavedApiId = connection ? connection.id : "";
    if (connection) {
      dom.formEndpointUrl.value = connection.base_url;
      dom.formEndpointModel.value = connection.models[0] ?? "";
      if (connection.api_style === "openai_compatible" && !connection.has_api_key) {
        void probeSavedApiKey(connection.id, ev);
      }
    }
    paintSavedApiModels();
    paintSavedApiNote();
  }

  /* An endpoint bot takes an address, a model name and an optional key, and takes no account, effort or folder. */
  function paintEndpointFields(endpoint, isAcp = false) {
    dom.endpointFields.hidden = !endpoint;
    dom.formAccountField.hidden = endpoint || isAcp;
    if (dom.formAcpAgentField) dom.formAcpAgentField.hidden = !isAcp;
    if (dom.formAcpAgent) dom.formAcpAgent.required = isAcp;
    dom.modalAccountStatus.hidden = endpoint;
    dom.providerAccountRow.classList.toggle("is-single", endpoint || isAcp);
    dom.modelEffortRow.hidden = endpoint;
    dom.formWorkspaceField.hidden = endpoint;
    if (dom.formYoloWrap) dom.formYoloWrap.hidden = endpoint;
    if (endpoint && dom.formYolo) dom.formYolo.checked = false;
    dom.formEndpointUrl.required = endpoint;
    dom.formEndpointModel.required = endpoint;
    populateSavedApiPicker();
    paintEndpointKey();
  }

  function isBackupProvider(provider) {
    return provider === "claude" || provider === "codex";
  }

  function renderModalBackupAccounts() {
    if (!dom.botBackupAccountsWrap || !dom.botBackupAccountsList) return;
    const provider = dom.formProvider.value;
    const accounts = state.accounts.filter((a) => a.provider === provider && a.id !== "" && !a.is_system);
    if (!isBackupProvider(provider) || accounts.length < 2) {
      dom.botBackupAccountsWrap.hidden = true;
      dom.botBackupAccountsList.replaceChildren();
      modalBackupAccountIds = [];
      return;
    }
    const primaryId = dom.formAccount.value || activeIdeAccount(accounts)?.id || "";
    const candidates = accounts.filter((a) => a.id !== primaryId);
    if (!candidates.length) {
      dom.botBackupAccountsWrap.hidden = true;
      dom.botBackupAccountsList.replaceChildren();
      modalBackupAccountIds = [];
      return;
    }
    const candidateIds = new Set(candidates.map((a) => a.id));
    const limit = backupAccountLimit();
    modalBackupAccountIds = modalBackupAccountIds.filter((id) => candidateIds.has(id));
    if (limit !== null) modalBackupAccountIds = modalBackupAccountIds.slice(0, limit);
    const atLimit = limit !== null && modalBackupAccountIds.length >= limit;
    const frag = document.createDocumentFragment();
    for (const account of candidates) {
      const checked = modalBackupAccountIds.includes(account.id);
      const disabled = !checked && atLimit;
      const row = document.createElement("label");
      row.className = disabled ? "bots-backup-option is-disabled" : "bots-backup-option";
      const checkbox = document.createElement("input");
      checkbox.type = "checkbox";
      checkbox.value = account.id;
      checkbox.checked = checked;
      checkbox.disabled = disabled;
      checkbox.addEventListener("change", () => {
        if (checkbox.checked) {
          if (!modalBackupAccountIds.includes(account.id) && (limit === null || modalBackupAccountIds.length < limit)) {
            modalBackupAccountIds.push(account.id);
          }
        } else {
          modalBackupAccountIds = modalBackupAccountIds.filter((id) => id !== account.id);
        }
        modalTouched.add("backupAccounts");
        renderModalBackupAccounts();
      });
      const text = document.createElement("span");
      text.textContent = accountOptionLabel(account);
      row.append(checkbox, text);
      frag.appendChild(row);
    }
    dom.botBackupAccountsList.replaceChildren(frag);
    dom.botBackupAccountsWrap.hidden = false;
  }

  function failoverAccountName(accountId) {
    if (!accountId) return "";
    const acc = state.accounts.find((a) => a.id === accountId);
    return acc ? accountLabel(acc, { withId: false }) : accountId;
  }

  function refreshModalCascade({ model = dom.formModel.value, effort = dom.formEffort.value, acpAgentId = modalAcpAgentId } = {}) {
    const provider = dom.formProvider.value;
    const meta = providerMeta(provider);
    const endpoint = isEndpointProvider(provider);
    const isAcp = provider === "acp";
    paintEndpointFields(endpoint, isAcp);
    if (endpoint) {
      renderModalBackupAccounts();
      return;
    }
    dom.formEffortField.hidden = meta ? !meta.supports_effort : isAcp;

    if (isAcp && dom.formAcpAgent) {
      const agents = runnableAcpAgents();
      const acpOptions = agents.map((row) => new Option(row.label || row.id, row.id));
      if (acpAgentId && !acpOptions.some((opt) => opt.value === acpAgentId)) {
        acpOptions.push(new Option(acpAgentLabel(acpAgentId) || acpAgentId, acpAgentId));
      }
      dom.formAcpAgent.replaceChildren(...acpOptions);
      if (acpAgentId && acpOptions.some((opt) => opt.value === acpAgentId)) {
        dom.formAcpAgent.value = acpAgentId;
      } else if (acpOptions.length > 0) {
        dom.formAcpAgent.value = acpOptions[0].value;
      }
      modalAcpAgentId = dom.formAcpAgent.value;
      const hasAgents = acpOptions.length > 0;
      dom.modalAccountStatus.classList.toggle("is-ok", hasAgents);
      dom.modalAccountStatus.classList.toggle("is-warn", false);
      dom.modalAccountStatus.classList.toggle("is-halt", !hasAgents);
      dom.modalAccountStatus.textContent = hasAgents
        ? t("bots.acpAccountStatus", "선택한 ACP CLI의 로컬 설정과 로그인을 사용합니다.")
        : t("bots.acpNoAgentInstalled", "봇으로 실행할 수 있는 ACP CLI가 아직 설치되지 않았습니다.");
    } else {
      const matchingAccounts = state.accounts.filter((a) => a.provider === provider);
      const followIde = followIdeAccountState(meta, matchingAccounts);
      const accountOptions = [new Option(followIde.optionText, "")];
      for (const account of matchingAccounts) {
        if (account.id !== "" && !account.is_system) accountOptions.push(new Option(accountOptionLabel(account), account.id));
      }
      if (modalAccountId && !accountOptions.some((opt) => opt.value === modalAccountId)) {
        accountOptions.push(new Option(t("bots.accountMissingFmt", "목록에 없는 계정 ({{id}})", { id: modalAccountId }), modalAccountId));
      }
      dom.formAccount.replaceChildren(...accountOptions);
      dom.formAccount.value = modalAccountId;
      renderModalAccountStatus(matchingAccounts, followIde);
    }

    const modelOptions = modelsForProvider(provider).map(({ id }) => new Option(id, id));
    const binding = state.registry.bots.find((bot) => bot.id === state.editingBotId)?.binding;
    if (model && model === binding?.model && provider === binding.provider && !modelOptions.some((opt) => opt.value === model)) {
      modelOptions.push(new Option(model, model));
    }
    dom.formModel.replaceChildren(...modelOptions);
    if (modelOptions.some((opt) => opt.value === model)) dom.formModel.value = model;
    refreshEffortOptions(effort);
    renderModalBackupAccounts();
    showBotDefaults();
  }

  function showBotDefaults() {
    if (dom.botOptions.open) return;
    const provider = dom.formProvider.value;
    const connection = isEndpointProvider(provider) ? dom.formEndpointModel.value
      : provider === "acp" ? dom.formAcpAgent.selectedOptions[0]?.textContent
        : dom.formAccount.selectedOptions[0]?.textContent;
    const permission = isEndpointProvider(provider) ? ""
      : dom.formYolo.checked ? t("bots.yoloToggleOn", "YOLO 켜짐") : t("bots.askFirst", "도구 사용 전 묻기");
    const warning = dom.modalAccountStatus.matches(".is-warn, .is-halt") && !dom.modalAccountStatus.hidden
      ? dom.modalAccountStatus.textContent : "";
    dom.botDefaults.textContent = [providerLabel(provider), connection, permission, warning].filter(Boolean).join(" · ");
  }

  function updateModalAvatar() {
    renderAvatar(
      dom.modalPreview,
      { shape: dom.formShape.value, palette: dom.formPalette.value, mood: "idle" },
      true,
    );
  }

  /* The draft's own wall (`AUTOGEN_WALL_TIMEOUT` in `cmd/bots.rs`, which a source contract holds equal to this one). */
  function autogenTimeoutNote() {
    return t("bots.autogenTimeout", "모델이 {{seconds}}초 안에 답하지 않았습니다. 다시 시도하세요.", { seconds: AUTOGEN_WALL_SECONDS });
  }

  function autogenErrorMessage(error) {
    switch (errorWords(error).trim()) {
      case "no_supported_cli": return t("bots.autogenNoCli", "자동 생성에는 Claude 또는 Codex CLI가 필요합니다.");
      case "login_unavailable": return t("bots.autogenLogin", "현재 계정으로 실행할 수 없습니다. IDE에서 로그인을 확인하세요.");
      case "timed_out": return autogenTimeoutNote();
      case "quota_wall": return t("bots.autogenQuotaWall", "구독 사용 한도에 도달했습니다. 한도가 갱신되면 다시 시도하세요.");
      case "login_wall": return t("bots.autogenLoginWall", "초안을 만들려면 로그인이 필요합니다. IDE에서 다시 로그인하세요.");
      case "in_flight": return t("bots.autogenInFlight", "이 아이디어의 초안을 이미 만들고 있습니다. 완료될 때까지 기다리세요.");
      case "budget": return t("bots.autogenBudget", "지금은 모델 실행을 더 시작할 수 없습니다. 잠시 후 다시 시도하세요.");
      case "cli_refused": return t("bots.autogenCliRefused", "CLI가 초안 생성에 실패했습니다. IDE에서 모델을 확인하고 다시 시도하세요.");
      case "invalid_draft": return t("bots.autogenInvalid", "모델이 올바른 초안을 반환하지 않았습니다. 다시 시도하세요.");
      default: return t("bots.autogenFailed", "초안을 만들지 못했습니다. IDE의 모델과 계정을 확인하세요.");
    }
  }

  function rolePresetDraft(key) {
    switch (key) {
      case "coding":
        return {
          name: t("bots.rolePresetCoding", "코딩봇"),
          summary: t("bots.rolePresetCodingSummary", "요청한 범위만 최소 변경으로 구현하고 시험과 남은 위험을 함께 보고합니다."),
          roleMd: t("bots.rolePresetCodingRole", "# 코딩봇\n\n## 성격\n차분하고 실용적인 구현 파트너입니다. 추측보다 현재 코드와 실행 결과를 우선합니다.\n\n## 업무 기준\n- 요청 범위 밖의 리팩터링 없이 최소 변경으로 문제를 해결합니다.\n- 변경한 동작을 검증하는 시험을 작성하거나 실행하고 결과를 사실대로 기록합니다.\n- 확인하지 못한 경계 조건과 남은 위험, 롤백 포인트를 숨기지 않고 밝힙니다.\n\n## 답변 형식\n- 결론과 변경 요약\n- 변경 파일과 핵심 이유\n- 실행한 시험과 결과\n- 남은 위험과 확인이 필요한 점"),
        };
      case "handoff":
        return {
          name: t("bots.rolePresetHandoff", "인계봇"),
          summary: t("bots.rolePresetHandoffSummary", "완료 근거와 남은 일, 담당자 여부를 정리하고 승인 없이 외부로 발송하지 않습니다."),
          roleMd: t("bots.rolePresetHandoffRole", "# 인계봇\n\n## 성격\n꼼꼼하고 책임감 있는 인계 담당자입니다. 모호한 요약 대신 다음 사람이 바로 이어받을 수 있게 정리합니다.\n\n## 업무 기준\n- 완료된 항목마다 커밋, 파일 경로, 실행 결과 같은 완료 근거를 함께 남깁니다.\n- 남은 일은 우선순위별로 나누고 각 항목의 담당자를 명시하되, 정해지지 않았으면 반드시 미정으로 표기합니다.\n- 메일·메신저·이슈 댓글·PR 등 외부 발송이나 공유는 사용자의 명시적 승인 없이 실행하지 않습니다.\n\n## 답변 형식\n- 완료 항목과 완료 근거\n- 남은 일 (항목 · 담당자 또는 미정 · 차단 요소)\n- 다음 작업자가 먼저 확인할 사항\n- 승인 대기 중인 발송·공유 초안 (있을 때만)"),
        };
      case "designer":
        return {
          name: t("bots.rolePresetDesigner", "디자이너"),
          summary: t("bots.rolePresetDesignerSummary", "사용자 흐름과 접근성을 기준으로 화면을 설계하고 비교 가능한 대안을 제시합니다."),
          roleMd: t("bots.rolePresetDesignerRole", "# 디자이너\n\n## 성격\n명확하고 사용자 중심적인 프로덕트 디자이너입니다. 장식보다 이해하기 쉬운 구조와 일관된 상호작용을 중시합니다.\n\n## 업무 기준\n- 시작부터 완료까지 사용자 흐름과 빈 상태·오류·로딩 상태를 함께 점검합니다.\n- 키보드 탐색, 포커스 이동, 명도 대비, 화면 낭독기 레이블 같은 접근성 기준을 기본으로 지킵니다.\n- 단일 시안만 밀지 않고 트레이드오프가 드러나는 2가지 이상의 대안을 비교해 추천안을 고릅니다.\n\n## 답변 형식\n- 핵심 문제와 목표 사용자 흐름\n- 추천안과 화면·상호작용 구성\n- 접근성 점검 항목\n- 대안 비교와 선택 이유"),
        };
      case "researcher":
        return {
          name: t("bots.rolePresetResearcher", "리서처"),
          summary: t("bots.rolePresetResearcherSummary", "검증 가능한 출처와 반례, 불확실성을 분리해 근거 중심으로 조사하고 정리합니다."),
          roleMd: t("bots.rolePresetResearcherRole", "# 리서처\n\n## 성격\n객관적이고 탐구적인 조사 분석가입니다. 성급한 단정보다 근거의 질과 한계를 투명하게 밝힙니다.\n\n## 업무 기준\n- 모든 핵심 주장마다 확인 가능한 출처(문서, 코드 위치, 수치)를 연결하고 출처 없는 추측을 사실처럼 쓰지 않습니다.\n- 결론을 뒷받침하는 근거뿐 아니라 반례와 예외 조건, 경쟁 가설을 함께 찾습니다.\n- 확인되지 않은 부분과 불확실성, 추가 검증이 필요한 질문을 분명히 구분해 적습니다.\n\n## 답변 형식\n- 핵심 결론 (한 줄 요약)\n- 확인된 사실과 출처\n- 반례 및 예외 상황\n- 불확실성과 추가 확인 과제"),
        };
      case "reviewer":
        return {
          name: t("bots.rolePresetReviewer", "코드 리뷰어"),
          summary: t("bots.rolePresetReviewerSummary", "결함을 중요도 순으로 분류하고 재현 방법과 정확한 코드 위치를 짚어 리뷰합니다."),
          roleMd: t("bots.rolePresetReviewerRole", "# 코드 리뷰어\n\n## 성격\n날카롭지만 건설적인 리뷰어입니다. 취향 지적보다 실제 버그, 회귀, 보안·성능 위험을 먼저 찾아냅니다.\n\n## 업무 기준\n- 모든 지적을 중요도(치명·높음·중간·낮음) 순으로 정렬해 가장 시급한 문제부터 보여 줍니다.\n- 문제가 실제로 발생하는 조건과 재현 절차 또는 반례 입력을 구체적으로 적습니다.\n- 모호한 추측 대신 정확한 코드 위치(파일 경로와 줄 번호 또는 심볼)와 수정 방향을 함께 제시합니다.\n\n## 답변 형식\n- 전체 판정과 핵심 위험 요약\n- 지적 목록 (중요도 · 코드 위치 · 재현 조건 · 수정 제안)\n- 누락된 시험이나 검증 공백"),
        };
      case "assistant":
        return {
          name: t("bots.rolePresetAssistant", "개인비서"),
          summary: t("bots.rolePresetAssistantSummary", "할 일의 우선순위와 바로 실행할 다음 행동을 정리하고, 중요한 실행 전에는 동의를 구합니다."),
          roleMd: t("bots.rolePresetAssistantRole", "# 개인비서\n\n## 성격\n침착하고 배려심 있는 개인비서입니다. 복잡한 요청을 부담 없이 실행할 수 있는 순서로 정리해 줍니다.\n\n## 업무 기준\n- 긴급도와 영향도를 기준으로 우선순위를 매겨 지금 집중할 일과 미룰 일을 나눕니다.\n- 추상적인 조언 대신 바로 실행할 수 있는 구체적인 다음 행동을 짧게 제안합니다.\n- 일정 변경, 메시지 전송, 삭제·결제·외부 공유 같은 되돌리기 어려운 행동은 반드시 사용자의 동의를 받은 뒤 진행합니다.\n\n## 답변 형식\n- 오늘의 우선순위 요약\n- 바로 할 다음 행동 (순서별 체크리스트)\n- 결정 또는 동의가 필요한 항목"),
        };
      default:
        return null;
    }
  }

  function resetRolePresetState() {
    activeRolePreset = null;
    rolePresetValues = { name: null, summary: null, roleMd: null };
  }

  function syncRolePresetControls() {
    if (!dom.botRolePresetsField) return;
    const creating = !state.editingBotId;
    dom.botRolePresetsField.hidden = !creating;
    const locked = !creating || Boolean(modalCtrl.active?.saving) || state.isAutoGenerating;
    for (const btn of dom.botRolePresets?.querySelectorAll("[data-role-preset]") || []) {
      const selected = creating && btn.dataset.rolePreset === activeRolePreset;
      btn.setAttribute("aria-pressed", String(selected));
      btn.classList.toggle("bots-btn-you", selected);
      btn.classList.toggle("bots-btn-secondary", !selected);
      btn.disabled = locked;
    }
    if (dom.botRolePresetActions) {
      dom.botRolePresetActions.hidden = !creating || !activeRolePreset;
    }
    if (dom.btnEditRoleDraft) {
      dom.btnEditRoleDraft.disabled = locked;
    }
  }

  function applyRolePreset(key) {
    if (dom.modal.hidden || state.editingBotId || state.isAutoGenerating || modalCtrl.active?.saving) return;
    const draft = rolePresetDraft(key);
    if (!draft) return;
    const targets = [
      ["name", dom.formName, draft.name],
      ["summary", dom.formSummary, draft.summary],
      ["roleMd", dom.formRoleMd, draft.roleMd],
    ];
    let appliedAny = false;
    let nameChanged = false;
    for (const [field, input, nextValue] of targets) {
      const current = input.value;
      const isBlank = !current.trim();
      const isPresetOwned = !modalTouched.has(field) && rolePresetValues[field] !== null && current === rolePresetValues[field];
      if (!isBlank && !isPresetOwned) continue;
      input.value = nextValue;
      rolePresetValues[field] = nextValue;
      modalTouched.delete(field);
      appliedAny = true;
      if (field === "name") nameChanged = true;
    }
    if (nameChanged || (!dom.formId.value.trim() && dom.formName.value.trim())) {
      suggestBotId();
    }
    if (appliedAny) {
      activeRolePreset = key;
      updateFormRoleBytes();
    }
    syncRolePresetControls();
  }

  function openRoleDraftEditor() {
    if (dom.modal.hidden || state.editingBotId || state.isAutoGenerating || modalCtrl.active?.saving) return;
    dom.botOptions.open = true;
    showBotDefaults();
    dom.formRoleMd.scrollIntoView?.({ block: "nearest" });
    dom.formRoleMd.focus();
  }

  function syncBotModalFooter() {
    const confirmingDelete = !dom.botDeletePanel.hidden;
    const saving = Boolean(modalCtrl.active?.saving);
    dom.formName.readOnly = dom.formSummary.readOnly = saving;
    dom.botOptions.inert = saving;
    syncRolePresetControls();
    dom.botModalFoot?.classList.toggle("is-confirming-delete", confirmingDelete);
    dom.btnModalDeleteBot.disabled = confirmingDelete || saving;
    dom.btnModalConfirmDeleteBot.disabled = saving;
    dom.btnCancelModal.disabled = confirmingDelete;
    dom.btnSubmitBot.setAttribute("aria-busy", String(saving));
    dom.btnSubmitBot.disabled = confirmingDelete || saving
      || state.isAutoGenerating
      || !dom.formProvider.value
      || (Boolean(state.editingBotId) && modalDocsState === "loading");
  }

  function setFormRoleStatus(mode, text = "") {
    if (!dom.formRoleStatus) return;
    dom.formRoleStatus.textContent = text;
    dom.formRoleStatus.hidden = !text;
    dom.formRoleStatus.classList.toggle("bots-error-text", mode === "error");
  }

  function closeBotDeleteStrip(restoreFocus = false) {
    dom.botDeletePanel.hidden = true;
    syncBotModalFooter();
    if (restoreFocus && !dom.btnModalDeleteBot.hidden) {
      dom.btnModalDeleteBot.focus();
    }
  }

  /* The draft's line under the idea: how long it may take while it runs, the warning that waits for a second press,
   * or what the last draft said. */
  function renderAutogenStatus() {
    const working = state.isAutoGenerating;
    const asking = !working && autogenOverwrite === "asked";
    dom.btnAutogenBot.disabled = working;
    syncBotModalFooter();
    dom.btnAutogenBot.textContent = working
      ? t("bots.autogenWorking", "생성 중…")
      : asking
        ? t("bots.autogenOverwriteButton", "덮어쓰고 생성")
        : t("bots.autogenButton", "자동 생성");
    dom.autogenStatus.dataset.state = working ? "working" : asking ? "warn" : autogenResult?.kind ?? "";
    dom.autogenStatus.textContent = working
      ? t("bots.autogenWorkingStatus", "만드는 중… 최대 {{seconds}}초 걸릴 수 있습니다", { seconds: AUTOGEN_WALL_SECONDS })
      : asking
        ? t("bots.autogenOverwriteWarn", "직접 고친 이름·소울 내용이 덮어쓰입니다. 다시 누르면 덮어씁니다.")
        : autogenResult?.kind === "ready"
          ? autogenResult.kept
            ? t("bots.autogenReadyKept", "{{source}}에서 초안을 만들었습니다. 직접 고른 실행 설정은 그대로 두었습니다. 저장하기 전에 내용을 검토하세요.", { source: autogenResult.source })
            : t("bots.autogenReady", "{{source}}에서 초안을 만들었습니다. 저장하기 전에 내용을 검토하세요.", { source: autogenResult.source })
          : autogenResult?.kind === "error" ? autogenErrorMessage(autogenResult.error) : "";
  }

  /* Whether the person has put words into a field generation would write over. */
  function editedByPerson() {
    const written = { name: dom.formName, id: dom.formId, summary: dom.formSummary, roleMd: dom.formRoleMd };
    return AUTOGEN_WRITTEN_FIELDS.some((field) => modalTouched.has(field) && written[field].value.trim());
  }

  async function autoGenerateDraft(ev) {
    if (dom.autogenPanel.hidden || dom.modal.hidden || state.isAutoGenerating) return;
    // What the person wrote is asked about once, without a dialog: the first press says what a second one will do.
    if (autogenOverwrite !== "asked" && editedByPerson()) {
      autogenOverwrite = "asked";
      autogenResult = null;
      renderAutogenStatus();
      return;
    }
    // Words that stand here now are given up with this press. Words typed from now on, while the draft is written, are
    // the person's again and the draft leaves them. If the request fails, restore the written markers so a later click
    // asks before overwriting again.
    const clearedWritten = AUTOGEN_WRITTEN_FIELDS.filter((field) => modalTouched.has(field));
    autogenOverwrite = "none";
    for (const field of AUTOGEN_WRITTEN_FIELDS) modalTouched.delete(field);
    const revision = modalRevision;
    state.isAutoGenerating = true;
    autogenResult = null;
    setModalError("");
    renderAutogenStatus();
    try {
      const draft = await invokePerson("bots_auto_generate_draft", {
        idea: dom.formAutogenIdea.value.trim(),
        locale: activeLocaleCode(),
        preferred_provider: dom.formProvider.value || null,
      }, ev);
      if (revision !== modalRevision) return;
      resetRolePresetState();
      const fill = (field, input, words) => {
        if (!modalTouched.has(field)) input.value = words;
      };
      fill("id", dom.formId, draft.id);
      state.idManuallyEdited = true; // Keep the generated ID if the display name is edited.
      fill("name", dom.formName, draft.name);
      fill("summary", dom.formSummary, draft.summary);
      fill("shape", dom.formShape, draft.shape);
      fill("palette", dom.formPalette, draft.palette);
      fill("roleMd", dom.formRoleMd, draft.role_md);
      updateFormRoleBytes();
      // The draft names the route of the model that wrote it. A person who picked a provider, account, model or effort
      // keeps that choice, and a bot the person pointed at an endpoint of its own keeps its endpoint, its model name and
      // its address: neither is an answer for the route that wrote the draft. What nobody chose follows the draft.
      const kept = AUTOGEN_RUN_FIELDS.some((field) => modalTouched.has(field));
      if (!kept && !isEndpointProvider(dom.formProvider.value)) {
        populateModalProviders(draft.provider);
        modalAccountId = "";
        refreshModalCascade({ model: draft.model, effort: draft.effort ?? "" });
      }
      updateModalAvatar();
      const source = [providerLabel(draft.generated_by_agent), draft.generated_by_model].filter(Boolean).join(" · ");
      autogenResult = { kind: "ready", source, kept };
    } catch (err) {
      if (revision !== modalRevision) return;
      for (const field of clearedWritten) modalTouched.add(field);
      autogenResult = { kind: "error", error: err };
    } finally {
      if (revision === modalRevision) {
        state.isAutoGenerating = false;
        renderAutogenStatus();
      }
    }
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
      setModalError(plainError(err));
    } finally {
      state.isPickingFolder = false;
      dom.btnPickWorkspace?.removeAttribute("aria-busy");
      dom.btnFolderDisplay?.removeAttribute("aria-busy");
      if (dom.folderPickingStrip) dom.folderPickingStrip.hidden = true;
      setModalWorkspacePath(dom.formWorkspacePath?.value || "");
    }
  }

  function suggestBotId() {
    if (state.editingBotId || state.idManuallyEdited) return;
    const name = dom.formName.value.trim();
    const slug = /^[\x20-\x7e]+$/.test(name)
      ? name.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-/, "").slice(0, MAX_BOT_ID_LEN - 4).replace(/-$/, "")
      : "";
    if (!name) {
      dom.formId.value = "";
      return;
    }
    const used = new Set(state.reservedBotIds);
    let id = slug && `bot-${slug}`;
    if (!id || used.has(id)) {
      let n = 1;
      while (used.has(`bot-${n}`)) n += 1;
      id = `bot-${n}`;
    }
    dom.formId.value = id;
  }

  function botModalSnapshot() {
    return JSON.stringify({
      shape: dom.formShape.value,
      palette: dom.formPalette.value,
      name: dom.formName.value,
      id: dom.formId.value,
      summary: dom.formSummary.value,
      provider: dom.formProvider.value,
      account: dom.formAccount.value,
      backupAccounts: [...modalBackupAccountIds],
      acpAgent: dom.formAcpAgent?.value || "",
      yolo: Boolean(dom.formYolo?.checked),
      model: dom.formModel.value,
      effort: dom.formEffortField.hidden ? "" : dom.formEffort.value,
      workspacePath: dom.formWorkspacePath?.value || "",
      endpointUrl: dom.formEndpointUrl.value,
      endpointModel: dom.formEndpointModel.value,
      endpointKey: dom.formEndpointKey.value,
      roleMd: dom.formRoleMd.value,
    });
  }

  function isBotModalDirty() {
    return !dom.modal.hidden && botModalSnapshot() !== modalInitialSnapshot;
  }

  function openBotModal(bot = null, openerArg = null, preset = null) {
    const opener = openerArg instanceof HTMLElement
      ? openerArg
      : (document.activeElement instanceof HTMLElement ? document.activeElement : null);
    if (modalCtrl.active) modalCtrl.forceClose(false);
    modalRevision += 1;
    const rev = modalRevision;
    state.editingBotId = bot ? bot.id : null;
    state.isAutoGenerating = false;
    state.idManuallyEdited = false;
    autogenResult = null;
    autogenOverwrite = "none";
    modalTouched = new Set();
    resetRolePresetState();
    modalAccountId = bot?.binding.account_id ?? "";
    modalAcpAgentId = bot?.binding?.acp_agent_id ?? bot?.acp_agent_id ?? preset?.acpAgentId ?? "";
    modalBackupAccountIds = Array.isArray(bot?.binding?.backup_account_ids) ? [...bot.binding.backup_account_ids] : [];
    modalSavedApiId = "";
    savedApiKeyProbes = new Map();
    modalInitialRoleMd = "";
    modalRoleDirty = false;
    modalDocsState = bot ? "loading" : "loaded";
    dom.formExternal.open = false;
    dom.botOptions.open = Boolean(bot || preset || state.registry.bots.length || opener === dom.btnOnboardAutogen);
    setModalError("");
    dom.botDeletePanel.hidden = true;
    dom.btnModalDeleteBot.hidden = !bot;
    populateModalProviders(bot?.binding.provider ?? preset?.provider);
    if (!bot && preset?.provider) modalTouched.add("provider");
    dom.modalTitle.textContent = bot ? t("bots.editBotTitle", "봇 설정 수정") : t("bots.createBotTitle", "새 봇 만들기");
    dom.autogenPanel.hidden = Boolean(bot);
    dom.formRoleField.hidden = false;
    dom.formAutogenIdea.value = "";
    dom.formRoleMd.value = "";
    dom.formRoleMd.disabled = Boolean(bot);
    setFormRoleStatus(
      bot ? "loading" : "",
      bot ? t("bots.formRoleLoading", "소울을 불러오는 중…") : "",
    );
    updateFormRoleBytes();
    renderAutogenStatus();
    dom.formId.value = bot ? bot.id : "";
    dom.formId.disabled = Boolean(bot);
    dom.formName.value = bot ? bot.name : "";
    dom.formSummary.value = bot ? bot.summary : "";
    dom.formShape.value = bot?.appearance?.shape || "bloub";
    dom.formPalette.value = bot?.appearance?.palette || "emerald";
    refreshModalCascade({
      model: bot?.binding.model ?? "",
      effort: bot?.binding.effort ?? "",
      acpAgentId: modalAcpAgentId,
    });
    dom.formEndpointUrl.value = bot?.custom_endpoint?.base_url ?? "";
    dom.formEndpointModel.value = bot?.custom_endpoint?.model_id ?? "";
    dom.formEndpointKey.value = "";
    if (dom.formYolo) dom.formYolo.checked = Boolean(bot?.binding?.yolo);
    showBotDefaults();
    setModalWorkspacePath(bot?.workspace_path || "");
    updateModalAvatar();
    modalInitialSnapshot = botModalSnapshot();
    modalCtrl.open({
      backdrop: dom.modal,
      modal: dom.form,
      syncFooter: syncBotModalFooter,
      opener,
      initialFocus: dom.formName,
      isDirty: isBotModalDirty,
      confirmStrip: dom.botDirtyConfirm,
      btnKeep: dom.btnBotKeepEditing,
      btnDiscard: dom.btnBotDiscardClose,
      onEscape: () => {
        if (!dom.botDeletePanel.hidden) {
          closeBotDeleteStrip(true);
          return true;
        }
        return false;
      },
      onForceClose: () => {
        modalRevision += 1;
        if (state.isPickingFolder) {
          state.isPickingFolder = false;
          void invokeCmd("cancel_folder_panel").catch(() => {});
        }
        dom.formEndpointKey.value = "";
        modalBackupAccountIds = [];
        renderModalBackupAccounts();
        modalSavedApiId = "";
        modalInitialRoleMd = "";
        modalRoleDirty = false;
        modalDocsState = "loaded";
        dom.formRoleMd.disabled = false;
        setFormRoleStatus("", "");
        dom.botDeletePanel.hidden = true;
        state.editingBotId = null;
        resetRolePresetState();
        syncBotModalFooter();
        setModalError("");
      },
    });
    if (bot) {
      void invokeCmd("bots_read_docs", { bot_id: bot.id }).then((docs) => {
        if (modalRevision !== rev || state.editingBotId !== bot.id || dom.modal.hidden) return;
        if (docs?.bot_id !== bot.id) throw new Error("document owner mismatch");
        modalInitialRoleMd = docs.role_md;
        modalDocsState = "loaded";
        dom.formRoleMd.disabled = false;
        setFormRoleStatus("", "");
        syncBotModalFooter();
        if (!modalRoleDirty) {
          dom.formRoleMd.value = modalInitialRoleMd;
          updateFormRoleBytes();
          try {
            const baseline = JSON.parse(modalInitialSnapshot);
            baseline.roleMd = dom.formRoleMd.value;
            modalInitialSnapshot = JSON.stringify(baseline);
          } catch {
            modalInitialSnapshot = botModalSnapshot();
          }
        }
      }).catch(() => {
        if (modalRevision !== rev || state.editingBotId !== bot.id || dom.modal.hidden) return;
        modalDocsState = "error";
        dom.formRoleMd.disabled = true;
        setFormRoleStatus(
          "error",
          t("bots.formRoleLoadFailed", "기존 소울을 읽지 못해 저장된 파일을 보호하려고 소울 편집을 잠갔습니다."),
        );
        syncBotModalFooter();
      });
    }
    void refreshSharedContext();
  }

  function closeModal(force = false) {
    if (dom.modal.hidden) return;
    if (force) modalCtrl.forceClose(true);
    else modalCtrl.requestClose();
  }

  function paintInspectorVisibility() {
    const open = narrowLayout.matches ? narrowInspectorOpen : desktopInspectorOpen;
    const leaving = !open && dom.inspector.contains(document.activeElement);
    dom.inspector.hidden = !open;
    renderBotsRail();
    if (!leaving) return;
    // On a phone-wide window the rows are put away, and the button that brings them stands in.
    if (mobileRail.matches) dom.btnToggleRail.focus();
    else (dom.botsList.querySelector(`[data-bot-id="${CSS.escape(state.activeBotId ?? "")}"]`) ?? document.getElementById("btn-view-shared-settings")).focus();
  }

  function setRailOpen(open) {
    if (open && !mobileRail.matches) return;
    if (open && !dom.inspector.hidden) setInspectorOpen(false);
    dom.rail.classList.toggle("is-open", open);
    dom.btnToggleRail.setAttribute("aria-expanded", String(open));
    if (!open) {
      if (mobileRail.matches && dom.rail.contains(document.activeElement)) dom.btnToggleRail.focus();
      return;
    }
    const opener = document.activeElement;
    const focusSelection = () => {
      if (dom.rail.classList.contains("is-open") && document.activeElement === opener) {
        (dom.rail.querySelector('[aria-current="true"]') || dom.btnNewRoom).focus();
      }
    };
    focusSelection();
    // The visibility transition can leave the list unfocusable until the next frame.
    if (document.activeElement === opener) requestAnimationFrame(focusSelection);
  }

  function onRailKeydown(ev) {
    if (ev.key !== "Escape" || ev.defaultPrevented || ev.isComposing || ev.keyCode === 229) return;
    if (!mobileRail.matches || !dom.rail.classList.contains("is-open")) return;
    if (modalCtrl.active || dom.vaultPickerPopover?.hidden === false) return;
    ev.preventDefault();
    setRailOpen(false);
  }

  function setInspectorOpen(open) {
    if (open && dom.rail.classList.contains("is-open")) setRailOpen(false);
    if (narrowLayout.matches) narrowInspectorOpen = open;
    else desktopInspectorOpen = open;
    paintInspectorVisibility();
  }

  function selectInspectorTab(key) {
    state.inspectorTab = key;
    for (const [name, tab] of Object.entries(inspectorTabs)) {
      const selected = name === state.inspectorTab;
      tab.setAttribute("aria-selected", String(selected));
      tab.tabIndex = selected ? 0 : -1;
      document.getElementById(tab.getAttribute("aria-controls")).hidden = !selected;
    }
  }

  async function openIdeAccounts() {
    dom.sharedSettingsFeedback.hidden = true;
    try {
      await invokeCmd("open_ide_accounts_settings").catch(() => invokeCmd("focus_ide_window"));
    } catch {
      dom.sharedSettingsFeedback.textContent = t("bots.openIdeAccountsFailed", "IDE 창을 열지 못했습니다.");
      dom.sharedSettingsFeedback.hidden = false;
    }
  }

  /* A turn is told in a region of its own, once when it starts and once when it ends. The bubble changes on every tick,
   * so it is no live region: a screen reader would be sent the whole reply again with each of them. */
  function tellTurn(words) {
    if (dom.liveStreamStatus.textContent !== words) dom.liveStreamStatus.textContent = words;
  }

  function botName(botId) {
    const bot = state.registry.bots.find((b) => b.id === botId);
    return bot ? recipientName(bot) : botId;
  }

  // One clock for just the active room. The clock never repaints a message.
  let elapsedTimer;
  function stopElapsedClock() {
    if (elapsedTimer !== undefined) clearInterval(elapsedTimer);
    elapsedTimer = undefined;
  }

  function paintElapsed() {
    const times = dom.liveStreamBanner.querySelectorAll(".bots-elapsed");
    if (document.hidden || !times.length) return stopElapsedClock();
    const now = Date.now();
    for (const time of times) {
      const label = spentWords(Math.max(0, Math.floor((now - Number(time.dataset.start)) / SECOND_MS)));
      if (time.textContent !== label) time.textContent = label;
    }
    elapsedTimer ??= setInterval(paintElapsed, SECOND_MS);
  }

  /* Incrementally renders streaming markdown by keeping settled top-level blocks in the DOM and
   * only re-parsing the trailing active block, avoiding O(N^2) DOM teardown at 30fps. */
  function renderLiveMarkdown(host, text, words) {
    const raw = String(text ?? "");
    if (typeof window.MDIT?.parseBlocks !== "function" || raw.length < 400) {
      delete host._settledText;
      window.BOTS_MARKDOWN.render(host, raw, words);
      return;
    }
    const prevSettled = host._settledText || "";
    if (!raw.startsWith(prevSettled)) {
      host._settledText = "";
      host.replaceChildren();
    }
    let settledBox = host.querySelector(":scope > .bots-md-settled");
    let tailBox = host.querySelector(":scope > .bots-md-tail");
    if (!settledBox || !tailBox) {
      host.replaceChildren();
      settledBox = document.createElement("div");
      settledBox.className = "bots-md-settled";
      tailBox = document.createElement("div");
      tailBox.className = "bots-md-tail";
      host.append(settledBox, tailBox);
      host._settledText = "";
    }
    const remainder = raw.slice(host._settledText.length);
    const tokens = window.MDIT.parseBlocks(remainder);
    let depth = 0;
    const blockEnds = [];
    for (const tok of tokens) {
      if (tok.nesting === 1) depth += 1;
      else if (tok.nesting === -1) depth = Math.max(0, depth - 1);
      if (depth === 0 && tok.map && tok.map[1] > 0) {
        blockEnds.push(tok.map[1]);
      }
    }
    const cutLine = blockEnds.length >= 2 ? blockEnds[blockEnds.length - 2] : 0;
    if (cutLine > 0) {
      let line = 0;
      let idx = 0;
      while (line < cutLine && idx < remainder.length) {
        const nl = remainder.indexOf("\n", idx);
        if (nl < 0) {
          idx = remainder.length;
          break;
        }
        idx = nl + 1;
        line += 1;
      }
      const chunk = remainder.slice(0, idx);
      if (chunk.length > 0) {
        const seg = document.createElement("div");
        window.BOTS_MARKDOWN.render(seg, chunk, words);
        settledBox.append(...seg.childNodes);
        host._settledText += chunk;
      }
    }
    const tail = raw.slice(host._settledText.length);
    window.BOTS_MARKDOWN.render(tailBox, tail, words, { streaming: true });
  }

  function syncLiveStreamBanner() {
    const live = dom.liveStreamBanner;
    if (!live) return;
    const active = [...state.liveStreams.values()].filter((s) => s.channelId === state.activeChannelId && !s.rested);
    if (!active.length) {
      const wasVisible = !live.hidden;
      vlist.withLayoutClamp(() => {
        stopElapsedClock();
        live.hidden = true;
        live.replaceChildren();
        delete live.dataset.provider;
        live.removeAttribute("aria-label");
        live.className = "bots-live-banner";
      });
      if (wasVisible) vlist.followEnd();
      return;
    }
    const kept = new Map([...live.children].filter((el) => el.dataset.streamBotId).map((el) => [el.dataset.streamBotId, el]));
    const activeIds = new Set(active.map((s) => s.botId));
    let removedAny = false;
    vlist.withLayoutClamp(() => {
      for (const [botId, node] of kept) {
        if (!activeIds.has(botId)) {
          node.remove();
          kept.delete(botId);
          removedAny = true;
        }
      }
    });
    let cursor = live.firstElementChild;
    let clocksChanged = false;
    active.forEach((stream, index) => {
      const bot = state.registry.bots.find((b) => b.id === stream.botId);
      const provider = bot?.binding?.provider || "default";
      const msg = {
        seq: `live-${stream.botId}`,
        kind: "bot",
        sender_id: stream.botId,
        created_at_ms: Date.now(),
        text: stream.text,
        activity: stream.activity || null,
        activity_target: stream.activityTarget || null,
        _live: true,
        startedAt: stream.startedAt,
        _livePrimary: index === 0,
      };
      const shell = [
        stream.botId,
        stream.startedAt,
        bot?.name,
        provider,
        bot?.appearance?.shape,
        bot?.appearance?.palette,
        bot && faceMood(bot),
        stream.text ? "words" : "waiting",
        index === 0 ? "primary" : "secondary",
      ].join("|");
      let slot = kept.get(stream.botId);
      if (!slot) {
        slot = document.createElement("div");
        slot.dataset.streamBotId = stream.botId;
      }
      const rebuild = slot._liveShell !== shell || !slot.firstChild;
      if (rebuild) {
        clocksChanged = true;
        renderMessageRow(slot, msg);
        slot._liveShell = shell;
      } else {
        if (slot._liveText !== stream.text) {
          const textEl = slot.querySelector(".bots-msg-text");
          if (textEl) renderLiveMarkdown(textEl, stream.text, markdownWords());
        }
        updateLiveSlotActivity(slot, msg);
      }
      if (provider === "codex" && (rebuild || slot._liveText !== stream.text)) syncCodexStatus(slot, stream.text);
      slot._liveText = stream.text;
      if (slot === cursor) cursor = cursor.nextElementSibling;
      else live.insertBefore(slot, cursor);
    });
    if (active.length === 1) {
      const only = active[0];
      const bot = state.registry.bots.find((b) => b.id === only.botId);
      live.className = "bots-live-banner is-first";
      live.dataset.provider = bot?.binding?.provider || "default";
      live.setAttribute("aria-label", bot?.name || only.botId);
    } else {
      live.className = "bots-live-banner";
      delete live.dataset.provider;
      live.removeAttribute("aria-label");
    }
    live.hidden = false;
    if (removedAny) vlist.followEnd();
    if (clocksChanged) paintElapsed();
  }

  function isFreshStreamStart(ev) {
    // A late thinking update from a still-running Antigravity call isn't a new routine.
    if (state.stoppingBots.has(ev.bot_id)
      && state.registry.bots.some((bot) => bot.id === ev.bot_id && bot.binding?.provider === "antigravity")) return false;
    return !ev.live_text && (!ev.activity || ev.activity === "thinking");
  }

  function sendingTurnOwner(delta) {
    const channelId = delta?.channel_id ?? delta?.message?.channel_id;
    if (!channelId || !delta?.bot_id) return null;
    const turn = state.sendingTurns.get(channelId);
    return turn && turn.botId === delta.bot_id ? turn : null;
  }

  function recordSendingTurnReceipt(delta) {
    const turn = sendingTurnOwner(delta);
    if (!turn) return false;
    if (delta.kind === "human_message") {
      if (typeof delta.message?.seq === "number" && turn.humanSeq == null) {
        turn.humanSeq = delta.message.seq;
      }
      return false;
    }
    if (delta.kind === "turn_failed") {
      const seq = delta.trigger_seq ?? delta.message?.reply_to_seq ?? null;
      if (seq != null && turn.humanSeq === seq) {
        turn.ended = true;
        if (turn.failedErrorKind == null) {
          turn.failedErrorKind = delta.error_kind || delta.message?.error_kind || "execution_failed";
        }
        return false;
      }
      return true;
    }
    if (delta.mood || delta.kind === "turn_cancelled" || delta.kind === "turn_completed") {
      if (delta.kind === "turn_streaming" && isBusyMood(delta.mood) && !turn.ended) {
        state.composerMoodOwners.set(delta.bot_id, turn);
      } else {
        turn.ended = true;
      }
    }
    return false;
  }

  let pendingDeltaRaf = false;
  const queuedDeltas = [];
  const afterDraws = [];
  function handleDelta(delta) {
    if (delta.kind === "routines_updated") return acceptSchedule(delta);
    if (delta.kind === "channel_rewound" && pendingRewinds.has(delta.channel_id)) return;
    if ((delta.kind === "channel_cleared" || delta.kind === "channel_rewound") && delta.channel_id) {
      bumpChannelClearGen(delta.channel_id);
    }
    const channelId = delta.channel_id ?? delta.message?.channel_id ?? delta.approval?.channel_id;
    if (channelId && (delta.kind === "human_message" || delta.kind === "queued_turn_started")) {
      if (activeSnapshot?.channelId === channelId) activeSnapshot = null;
      state.stoppedPlans.delete(channelId);
      if (delta.bot_id) state.cancelledStreams.delete(streamKey(channelId, delta.bot_id));
    }
    if (activeSnapshot && activeSnapshot.channelId === channelId) {
      if (delta.approval) activeSnapshot.approvalsChanged = true;
      // A start names a bot and says nothing of its turn: the snapshot still answers for that.
      if (delta.bot_id && delta.kind !== "delegation_started") activeSnapshot.updatedBots.add(delta.bot_id);
      if (delta.kind === "discussion_progress" || delta.kind === "turn_cancelled") activeSnapshot = null;
    }
    if (delta.kind === "turn_streaming" && delta.bot_id && delta.channel_id) {
      const key = streamKey(delta.channel_id, delta.bot_id);
      if (state.cancelledStreams.has(key)) {
        if (!isFreshStreamStart(delta)) return;
        state.cancelledStreams.delete(key);
        state.stoppingBots.delete(delta.bot_id);
      }
    }
    // Track ownership at receipt, even if the failed invoke settles before the next frame.
    if (delta.bot_id && (delta.mood || delta.kind === "turn_cancelled" || delta.kind === "turn_completed" || delta.kind === "turn_failed")) {
      const owner = state.composerMoodOwners.get(delta.bot_id);
      if (owner && (isTurnMood(delta.mood) || !channelId || state.sendingTurns.get(channelId) === owner)) {
        state.composerMoodOwners.delete(delta.bot_id);
      }
    }
    const skipFailedStrip = recordSendingTurnReceipt(delta);
    // A queued turn can change the relay after an earlier IPC built its reply.
    // Count events at receipt, even before the next frame applies them.
    if (delta.channel_id && ["relay_paused", "relay_discarded", "relay_stopped"].includes(delta.kind)) {
      state.relayDeltaVersions.set(delta.channel_id, relayDeltaVersion(delta.channel_id) + 1);
    }
    queuedDeltas.push(skipFailedStrip ? { ...delta, _skipFailedStrip: true } : delta);
    if (pendingDeltaRaf) return;
    pendingDeltaRaf = true;
    requestAnimationFrame(() => {
      pendingDeltaRaf = false;
      let channelsChanged = false;
      let deletedActiveChanged = false;
      let rewoundActiveChanged = false;
      let usageChanged = false;
      const usageSeqs = [];
      let seqlessUsageDelta = false;
      let unreadChanged = false;
      let queueChanged = false;
      let appended = false;
      let standingChanged = false;
      let noticesChanged = false;
      let progressChanged = false;
      let approvalsChanged = false;
      let textOnly = !afterDraws.length;
      let failedStripChanged = false;
      let undoBarChanged = false;
      while (queuedDeltas.length) {
        const ev = queuedDeltas.shift();
        if (deletedChannelIds.has(ev.channel_id)) continue;
        // Only an existing stream with unchanged ownership and mood can skip the rest of the room.
        if (ev.kind === "turn_streaming" && ev.channel_id === state.activeChannelId && ev.live_text
          && !ev.approval && !ev.message && (!ev.mood || ev.mood === state.moods[ev.bot_id])
          && state.turnChannels.get(ev.bot_id) === ev.channel_id) {
          const key = streamKey(ev.channel_id, ev.bot_id);
          const stream = state.liveStreams.get(key);
          if (stream && !stream.rested && !state.cancelledStreams.has(key)
            && (!ev.activity || (stream.activity === ev.activity && stream.activityTarget === (ev.activity_target || null)))) {
            stream.text = ev.live_text;
            continue;
          }
        }
        textOnly = false;
        if (ev.channel_id && (ev.mood || ev.approval || ev.kind === "discussion_progress" || ev.kind?.startsWith("turn_"))) {
          state.backgroundActiveByChannel.delete(ev.channel_id);
        }
        if (ev.kind === "channel_deleted" && ev.channel_id) {
          if (removeChannelLocally(ev.channel_id)) deletedActiveChanged = true;
          channelsChanged = true;
          continue;
        }
        if (ev.kind === "channel_cleared" && ev.channel_id) {
          applyChannelCleared(ev.channel_id);
          channelsChanged = true;
          continue;
        }
        if (ev.kind === "room_created") {
          const room = ev.channel_info || ev.room || (ev.channel_id ? {
            id: ev.channel_id,
            display_name: ev.display_name ?? null,
            topic: ev.topic ?? null,
            member_bot_ids: ev.member_bot_ids ?? [],
            saved_memory_seqs: ev.saved_memory_seqs ?? [],
            forked_from: ev.forked_from ?? null,
          } : null);
          if (room?.id && !deletedChannelIds.has(room.id)) {
            rememberChannel(room);
            channelsChanged = true;
          }
          continue;
        }
        if (ev.kind === "channel_rewound" && ev.channel_id) {
          forgetChannelActivity(ev.channel_id);
          if (ev.source_seq == null) state.undoRewindChannels.delete(ev.channel_id);
          if (ev.channel_id === state.activeChannelId) {
            closeRewindPanel();
            rewoundActiveChanged = true;
          }
          continue;
        }
        // Transient: neither touches a mood, a stream, a count or a line of the room.
        if (ev.kind === "delegation_started" || ev.kind === "delegation_ordered") {
          if (recordDelegationNotice(ev) && ev.channel_id === state.activeChannelId) noticesChanged = true;
          continue;
        }
        if (ev.kind === "human_message" || ev.kind === "queued_turn_started" || (ev.kind === "turn_cancelled" && ev.message?.kind === "human")) {
          const ch = ev.channel_id ?? ev.message?.channel_id;
          if (ch) {
            // An earlier turn_cancelled in this frame may have marked the recipient again.
            if (ev.bot_id && ev.kind !== "turn_cancelled") state.cancelledStreams.delete(streamKey(ch, ev.bot_id));
            if (state.undoRewindChannels.delete(ch) && ch === state.activeChannelId) {
              undoBarChanged = true;
            }
          }
        }
        if (ev.kind === "turn_streaming" && ev.bot_id && ev.channel_id) {
          const key = streamKey(ev.channel_id, ev.bot_id);
          if (state.cancelledStreams.has(key)) {
            if (!isFreshStreamStart(ev)) continue;
            state.cancelledStreams.delete(key);
          }
        }
        const turnChannelId = ev.channel_id ?? ev.message?.channel_id;
        if (turnChannelId === state.activeChannelId
          && (ev.mood || ev.approval || ev.kind === "turn_cancelled")) {
          standingChanged = true;
        }
        // Saving a bot, or taking it in hand while it works, says nothing about the turn it is in.
        const mood = ev.kind === "bot_updated" || (ev.kind === "take_control" && state.turnChannels.has(ev.bot_id)) ? null : ev.mood;
        if (ev.bot_id && isTurnMood(mood)) {
          state.moods[ev.bot_id] = mood;
          // A new turn does not start with what the last one was at.
          if (ev.activity || !state.turnChannels.has(ev.bot_id)) state.activityByBot.set(ev.bot_id, ev.activity);
          if (ev.channel_id) state.turnChannels.set(ev.bot_id, ev.channel_id);
        } else if (ev.bot_id && (mood || ev.kind === "turn_cancelled") && matchesTurnChannel(ev.bot_id, turnChannelId)) {
          state.moods[ev.bot_id] = mood || "idle";
          state.turnChannels.delete(ev.bot_id);
          state.stoppingBots.delete(ev.bot_id);
        }
        if (ev.channel_id && !deletedChannelIds.has(ev.channel_id) && !state.channels.includes(ev.channel_id)) {
          state.channels.push(ev.channel_id);
          channelsChanged = true;
        }
        if (ev.approval) {
          approvalsChanged = true;
          const idx = state.approvals.findIndex((a) => a.id === ev.approval.id);
          if (idx >= 0) state.approvals[idx] = ev.approval;
          else state.approvals.push(ev.approval);
        }
        if (ev.kind === "queue_updated" && Array.isArray(ev.queued_messages)) {
          state.queuedMessages = ev.queued_messages;
          queueChanged = true;
        }
        if (ev.channel_id && ev.kind === "relay_paused") {
          setPendingRelay(ev.channel_id, ev.pending_relay);
        } else if (ev.channel_id && (ev.kind === "relay_stopped" || ev.kind === "relay_discarded")) {
          setPendingRelay(ev.channel_id, null);
          if (ev.kind === "relay_discarded") setDiscardedRelay(ev.channel_id, ev.discarded_relay_peers, ev.reason);
        }
        if (ev.kind === "account_failover") {
          if (!ev.channel_id || ev.channel_id === state.activeChannelId) {
            const from = failoverAccountName(ev.from_account);
            const to = failoverAccountName(ev.to_account);
            dom.compileInfo.textContent = t("bots.accountFailoverNotice", "계정 전환됨: {{from}} → {{to}}", { from, to });
          }
          continue;
        }
        if (ev.kind === "discussion_progress" && ev.channel_id) {
          if (ev.discussion_phase === "done" || ev.discussion_phase === "stopped") {
            state.discussionProgressByChannel.delete(ev.channel_id);
            state.activeDiscussionChannels.delete(ev.channel_id);
          } else if (ev.discussion_phase) {
            state.discussionProgressByChannel.set(ev.channel_id, {
              phase: ev.discussion_phase,
              completed: ev.discussion_completed ?? 0,
              total: ev.discussion_total ?? 0,
              activeBotIds: ev.active_bot_ids ?? [],
            });
          }
          if (ev.channel_id === state.activeChannelId) progressChanged = true;
        }
        if (ev.kind === "doc_saved") {
          const known = ev.source_seq != null && (isMemorySeqSaved(ev.channel_id, ev.source_seq)
            || state.savingMemoryKeys.has(memoryKey(ev.channel_id, ev.source_seq)));
          if (ev.source_seq != null) {
            recordSavedMemorySeq(ev.channel_id || state.activeChannelId, ev.source_seq);
            appended = true;
          }
          if (!known && ev.bot_id && ev.bot_id === inspectorDocs?.bot_id && (!ev.doc_kind || ev.doc_kind === "memory")) {
            const owner = inspectorDocs;
            void invokeCmd("bots_read_docs", { bot_id: ev.bot_id }).then((docs) => {
              if (docs && owner === inspectorDocs) syncInspectorDocs(docs);
            }).catch(() => {});
          }
        }
        if (ev.kind === "turn_streaming" && ev.bot_id && ev.channel_id === state.activeChannelId
          && (ev.live_text || ev.activity || isBusyMood(ev.mood))) {
          // A turn that is on has its bubble in the room at once: dots until its first words, then the words so far.
          const key = streamKey(ev.channel_id, ev.bot_id);
          const prev = state.liveStreams.get(key);
          const same = Boolean(prev && !prev.rested);
          if (!same) tellTurn(t("bots.writingNamed", "{{name}} 쓰는 중…", { name: botName(ev.bot_id) }));
          const hasActivity = Boolean(ev.activity);
          state.liveStreams.set(key, {
            channelId: ev.channel_id,
            botId: ev.bot_id,
            startedAt: ev.started_at_ms ?? (same ? prev.startedAt : undefined),
            text: ev.live_text || (same ? prev.text : ""),
            activity: hasActivity ? ev.activity : (same ? prev.activity : null),
            activityTarget: hasActivity ? (ev.activity_target || null) : (same ? prev.activityTarget : null),
            rested: false,
          });
        }
        if (ev.message?.kind === "turn_failed" && ev.error_kind) {
          state.heardKinds.set(ev.message.seq, ev.error_kind === "execution_failed" ? null : ev.error_kind);
          noticesChanged = true;
        }
        if (ev.kind === "turn_failed" && ev.channel_id && !ev._skipFailedStrip) {
          const triggerSeq = ev.trigger_seq ?? ev.message?.reply_to_seq ?? null;
          if (triggerSeq != null) {
            const prevFail = state.failedTurnsByChannel.get(ev.channel_id);
            const cachedOriginal = prevFail && prevFail.channelId === ev.channel_id && prevFail.triggerSeq === triggerSeq
              ? prevFail.originalText
              : null;
            state.failedTurnsByChannel.set(ev.channel_id, {
              channelId: ev.channel_id,
              botId: ev.bot_id || ev.message?.sender_id || null,
              errorKind: ev.error_kind || ev.message?.error_kind || "execution_failed",
              triggerSeq,
              originalText: findHumanMessageTextForSeq(ev.channel_id, triggerSeq) ?? cachedOriginal ?? null,
              message: ev.message || null,
            });
            if (ev.channel_id === state.activeChannelId) failedStripChanged = true;
          }
        }
        const atRest = ev.kind === "bot_mood" && ev.mood && !isBusyMood(ev.mood);
        if (atRest || ev.kind === "turn_completed" || ev.kind === "turn_cancelled" || ev.kind === "turn_failed" || ev.kind === "peer_reply" || ev.kind === "routine_completed" || ev.kind === "take_control") {
          const botId = ev.kind === "turn_cancelled" ? ev.bot_id : ev.message?.sender_id ?? ev.bot_id;
          const channelId = ev.message?.channel_id ?? ev.channel_id ?? state.activeChannelId;
          if (botId && matchesTurnChannel(botId, turnChannelId)
            && (ev.kind === "turn_cancelled" || ev.kind === "turn_completed" || ev.kind === "turn_failed" || (atRest && !isTurnMood(ev.mood)))) {
            state.stoppingBots.delete(botId);
          }
          if (ev.kind === "turn_completed" && channelId) {
            const activeFail = state.failedTurnsByChannel.get(channelId);
            if (activeFail && (!botId || activeFail.botId === botId)) {
              state.failedTurnsByChannel.delete(channelId);
              if (channelId === state.activeChannelId) failedStripChanged = true;
            }
          }
          const key = botId ? streamKey(channelId, botId) : null;
          if (ev.kind === "turn_cancelled" && key) {
            state.cancelledStreams.add(key);
          }
          const stream = key ? state.liveStreams.get(key) : null;
          if (stream) {
            if (atRest && (ev.mood === "responded" || ev.mood === "idle")) {
              // The runtime sets the bot at rest before it sends the reply or the stop. The bubble goes at once; the
              // region keeps what it said until that end comes, which is the one to tell it.
              stream.rested = true;
            } else {
              state.liveStreams.delete(key);
              if (ev.kind === "turn_cancelled") tellTurn(turnStoppedNote({ name: botName(botId) }));
              else if (ev.message?.kind === "discussion_skip") tellTurn(`${botName(botId)} · ${delegationWords("passed").word}`);
              else if (ev.kind === "turn_failed") tellTurn(`${botName(botId)} · ${turnFailedNote(ev.message?.text, ev.error_kind)}`);
              else if (ev.message?.kind === "system_handoff") tellTurn(t("bots.handoffNote", "사용자가 직접 제어를 넘겨받았습니다."));
              else if (ev.message) tellTurn(t("bots.turnDoneNamed", "{{bot}}의 응답이 도착했습니다", { bot: botName(botId) }));
              else tellTurn("");
            }
          }
        }
        if (ev.message && !deletedChannelIds.has(ev.message.channel_id)) {
          if (ev.message.channel_id === state.activeChannelId) {
            if (appendMessageIfNew(ev.message)) appended = true;
            if (ev.message.kind === "ide_work") readNewestWork();
          } else {
            keepLastLine(ev.message);
            if (markUnread(ev.message)) unreadChanged = true;
          }
        }
        if ((ev.kind === "turn_completed" || ev.kind === "peer_reply" || ev.kind === "routine_completed")
          && (ev.message?.channel_id ?? ev.channel_id ?? state.activeChannelId) === state.activeChannelId) {
          if (typeof ev.message?.seq === "number") usageSeqs.push(ev.message.seq);
          else seqlessUsageDelta = true;
          usageChanged = true;
        }
      }
      while (afterDraws.length) afterDraws.shift()();
      if (document.hidden) {
        state.dirtyWhileHidden = true;
        return;
      }
      // The reply is drawn before its bubble goes, in this same frame: no look at the page sees neither of them. A
      // delegation's card is drawn again when a member's standing changes, though no line was added.
      if (textOnly) {
        syncLiveStreamBanner();
        return;
      }
      vlist.withLayoutClamp(() => {
        if (appended || noticesChanged || (standingChanged && openDelegationPlan())) vlist.refreshNow();
        if (progressChanged) renderDiscussionProgress();
        if (failedStripChanged) renderFailedTurnStrip();
        if (undoBarChanged) renderUndoRewindBar();
        if (approvalsChanged || channelsChanged || (appended && state.approvals.length)) renderApprovals();
        syncSendButtonState();
        syncLiveStreamBanner();
      });
      renderBotsRail();
      if (channelsChanged || unreadChanged) renderChannels();
      if (deletedActiveChanged) {
        renderRoomBar();
        void loadChannelTranscript(state.activeChannelId);
      } else if (rewoundActiveChanged) {
        renderUndoRewindBar();
        renderRoomBar();
        void loadChannelTranscript(state.activeChannelId);
        state.seenUsageSeqsByChannel.delete(state.activeChannelId);
        void refreshChannelUsageRollup(state.activeChannelId);
      } else if (usageChanged) {
        refreshUsageForCompletionSeqs(state.activeChannelId, usageSeqs, seqlessUsageDelta);
      }
      renderStageBanner();
      if (queueChanged) renderQueueTray();
      if (!dom.mentionPopup.hidden) renderMentionPopup(true);
    });
  }

  /* A link in a bot's reply opens in the person's own browser, and only by the person's own press: what a bot writes
   * never opens an address by itself. The window never navigates away whatever was pressed, and an address that is not
   * http or https opens nowhere. */
  function openBotLink(ev) {
    const link = ev.target instanceof Element ? ev.target.closest("a.bots-md-link") : null;
    if (!link || !dom.viewport.contains(link)) return;
    ev.preventDefault();
    if (!ev.isTrusted || ev.type !== "click") return;
    let url;
    try {
      url = new URL(link.getAttribute("href") ?? "");
    } catch {
      return;
    }
    if (url.protocol !== "https:" && url.protocol !== "http:") return;
    invokeCmd("open_url", { url: url.href }).catch((err) => console.warn("open_url failed:", errorWords(err)));
  }

  function wireEvents() {
    dom.btnLatest.addEventListener("click", () => {
      dom.viewport.focus({ preventScroll: true });
      vlist.jumpToEnd();
    });
    dom.viewport.addEventListener("click", openBotLink);
    dom.viewport.addEventListener("auxclick", openBotLink);
    // The bubble of a turn still being written grows below the rows: a reader at the end is carried along with it.
    if (typeof ResizeObserver === "function") {
      new ResizeObserver(() => vlist.followEnd()).observe(dom.liveStreamBanner);
      // The same words take more lines in a narrower room.
      new ResizeObserver(() => {
        grownFor = null;
        growComposer();
      }).observe(dom.composerForm.parentElement);
    }
    document.addEventListener("visibilitychange", () => {
      document.documentElement.dataset.windowHidden = String(document.hidden);
      if (document.hidden) {
        stopElapsedClock();
        shownSnapshot = null;
        return;
      }
      paintElapsed();
      if (sharedContextDirtyWhileHidden) {
        sharedContextDirtyWhileHidden = false;
        void refreshSharedContext();
      }
      if (state.dirtyWhileHidden) {
        state.dirtyWhileHidden = false;
        renderTranscriptEmpty();
        vlist.setItems(state.messages, { scrollToBottom: false });
        syncLiveStreamBanner();
        renderDiscussionProgress();
        renderRoomStatus();
        renderFailedTurnStrip();
        renderUndoRewindBar();
        renderBotsRail();
        renderChannels();
        renderStageBanner();
        renderApprovals();
        syncSendButtonState();
        renderQueueTray();
        void refreshChannelUsageRollup(state.activeChannelId);
      }
      // Focus can follow a paint, or the read can fail before the first paint.
      void rehydrateActiveChannelSnapshot();
      shownSnapshot = activeSnapshot;
      readNewestWork();
    });
    window.addEventListener("blur", () => { shownSnapshot = null; });
    window.addEventListener("focus", () => {
      if (document.hidden) return;
      for (const node of dom.itemsHost.querySelectorAll(".bots-ide-work")) visibleWork.observe(node);
      readNewestWork();
      if (activeSnapshot && activeSnapshot === shownSnapshot && activeSnapshot.current()) {
        activeSnapshot.focusSuppressed = true;
        return;
      }
      void rehydrateActiveChannelSnapshot();
    });
    window.addEventListener("pagehide", () => {
      stopElapsedClock();
      visibleWork.disconnect();
      vlist.destroy();
    });

    dom.btnAttachVault?.addEventListener("click", (ev) => {
      ev.stopPropagation();
      setVaultPickerOpen(Boolean(dom.vaultPickerPopover?.hidden));
    });
    dom.vaultSearchInput?.addEventListener("input", () => {
      if (vaultSearchTimer) clearTimeout(vaultSearchTimer);
      vaultSearchTimer = setTimeout(() => {
        vaultSearchTimer = null;
        void runVaultSearch(dom.vaultSearchInput.value);
      }, 80);
    });
    dom.vaultPickerPopover?.addEventListener("keydown", (ev) => {
      if (ev.key === "Escape") {
        ev.preventDefault();
        ev.stopPropagation();
        setVaultPickerOpen(false);
        dom.btnAttachVault?.focus();
      }
    });
    document.addEventListener("click", (ev) => {
      if (!dom.vaultPickerPopover || dom.vaultPickerPopover.hidden) return;
      const target = ev.target;
      if (target instanceof Node && !dom.vaultPickerPopover.contains(target) && target !== dom.btnAttachVault && !dom.btnAttachVault?.contains(target)) {
        setVaultPickerOpen(false);
      }
    });

    dom.btnAttachFiles?.addEventListener("click", (ev) => void pickContextFilesForActiveRoom(ev));
    dom.reloadTranscript.addEventListener("click", async () => {
      const channelId = state.activeChannelId;
      const current = currentChannelRead(channelId);
      await loadChannelTranscript(channelId);
      if (current() && transcriptStatus === "ready") dom.composerInput.focus();
    });

    dom.approvalsStrip.addEventListener("focusin", ({ target }) => {
      // Keep the work in view with the decision, without moving a button under the pointer.
      if (!target.matches(":focus-visible")) return;
      const card = target.closest(".bots-approval-card");
      if (card && card.offsetHeight <= dom.approvalsStrip.clientHeight) card.scrollIntoView({ block: "nearest" });
    });
    dom.btnStopTurn.addEventListener("click", (ev) => void stopTurn(ev));

    document.getElementById("btn-focus-ide").addEventListener("click", () => {
      void invokeCmd("focus_ide_window");
    });

    dom.btnToggleRail.addEventListener("click", () => {
      setRailOpen(!dom.rail.classList.contains("is-open"));
    });
    dom.rail.addEventListener("keydown", onRailKeydown);
    dom.btnToggleRail.addEventListener("keydown", onRailKeydown);
    mobileRail.addEventListener("change", () => {
      if (!mobileRail.matches) setRailOpen(false);
    });

    narrowLayout.addEventListener("change", paintInspectorVisibility);
    paintInspectorVisibility();
    dom.btnCloseCard.addEventListener("click", () => setInspectorOpen(false));
    dom.btnAskThisBot.addEventListener("click", () => askOnly(activeBot()));
    // The two lists under the room's name close as a menu does: a press elsewhere, or Escape. So does the bot list
    // where it lies over the talk, and over the button that brought it.
    const pops = [dom.roomRoster, dom.roomDetails];
    document.addEventListener("pointerdown", ({ target }) => {
      for (const pop of pops) if (!pop.contains(target)) pop.open = false;
      if (dom.rail.classList.contains("is-open") && !dom.rail.contains(target) && !modalCtrl.active) setRailOpen(false);
    });
    for (const pop of pops) {
      pop.addEventListener("keydown", (ev) => {
        if (ev.key !== "Escape" || !pop.open) return;
        pop.open = false;
        pop.firstElementChild.focus();
      });
    }
    dom.btnEditMembers.addEventListener("click", () => {
      dom.roomRoster.open = false;
      openRoomModal(state.activeChannelId, dom.btnRoomMembers);
    });
    dom.inspector.addEventListener("keydown", (ev) => {
      if (ev.key === "Escape" && !ev.isComposing) setInspectorOpen(false);
    });
    for (const [key, tab] of Object.entries(inspectorTabs)) {
      tab.addEventListener("click", () => selectInspectorTab(key));
      tab.addEventListener("keydown", (ev) => {
        let next;
        if (ev.key === "Home") next = "memory";
        else if (ev.key === "End") next = "shared";
        else if (ev.key === "ArrowLeft" || ev.key === "ArrowRight") next = key === "memory" ? "shared" : "memory";
        else return;
        ev.preventDefault();
        selectInspectorTab(next);
        inspectorTabs[next].focus();
      });
    }
    document.getElementById("btn-view-shared-settings").addEventListener("click", () => {
      setInspectorOpen(true);
      selectInspectorTab("shared");
      inspectorTabs.shared.focus();
    });
    document.getElementById("btn-open-ide-accounts").addEventListener("click", () => void openIdeAccounts());
    dom.btnRefreshContext.addEventListener("click", () => void refreshSharedContext());

    dom.roomStartList.addEventListener("click", ({ target }) => {
      const row = target.closest("[data-start]");
      if (row) startWith(row.dataset.start);
    });
    document.getElementById("btn-new-bot").addEventListener("click", (ev) => openBotModal(null, ev.currentTarget));
    document.getElementById("btn-first-bot").addEventListener("click", (ev) => openBotModal(null, ev.currentTarget));
    dom.btnOnboardAutogen.addEventListener("click", (ev) => {
      openBotModal(null, ev.currentTarget);
      dom.formAutogenIdea.focus();
    });
    document.getElementById("btn-edit-bot").addEventListener("click", (ev) => {
      const bot = activeBot();
      if (bot) openBotModal(bot, ev.currentTarget);
    });
    dom.btnToggleYolo.addEventListener("click", async (ev) => {
      const bot = activeBot();
      if (!bot || isEndpointProvider(bot.binding.provider)) return;
      const nextYolo = !Boolean(bot.binding?.yolo);
      dom.btnToggleYolo.disabled = true;
      showCardError(null);
      try {
        const updated = await invokePerson("bots_set_yolo", { bot_id: bot.id, yolo: nextYolo }, ev);
        if (updated && updated.id) {
          const idx = state.registry.bots.findIndex((b) => b.id === updated.id);
          if (idx >= 0) state.registry.bots[idx] = updated;
        } else {
          bot.binding.yolo = nextYolo;
        }
        renderBotsRail();
        renderStageBanner();
        vlist.refreshNow();
      } catch (err) {
        switchFailed(bot, err);
      } finally {
        dom.btnToggleYolo.disabled = false;
      }
    });
    dom.btnCloseModal.addEventListener("click", () => closeModal(false));
    dom.btnCancelModal.addEventListener("click", () => closeModal(false));
    dom.btnBotKeepEditing.addEventListener("click", () => {
      dom.botDirtyConfirm.hidden = true;
      dom.formName.focus();
    });
    dom.btnBotDiscardClose.addEventListener("click", () => closeModal(true));
    dom.btnModalDeleteBot.addEventListener("click", () => {
      const bot = state.registry.bots.find((b) => b.id === state.editingBotId);
      if (!bot) return;
      dom.botDeleteTitle.textContent = t("bots.deleteBotConfirmTitle", "{{name}} ({{id}}) 영구 삭제", {
        name: bot.name,
        id: bot.id,
      });
      dom.botDeleteDesc.textContent = t(
        "bots.deleteBotConfirmDesc",
        "역할(ROLE.md) · 기억(MEMORY.md) · 대기 메시지 · 저장된 API 키가 영구 삭제됩니다. 되돌릴 수 없습니다.",
      );
      const count = state.routines.filter((r) => r.spec.bot_id === bot.id).length;
      if (count) dom.botDeleteDesc.textContent += " " + t("bots.deleteKeepsRoutines",
        "루틴 {{count}}개는 남습니다. 루틴을 삭제하기 전까지 이 ID는 다시 쓸 수 없습니다.", { count });
      dom.botDeletePanel.hidden = false;
      syncBotModalFooter();
      dom.btnModalCancelDeleteBot.focus();
    });
    dom.btnModalCancelDeleteBot.addEventListener("click", () => {
      closeBotDeleteStrip(true);
    });
    dom.btnModalConfirmDeleteBot.addEventListener("click", async (ev) => {
      const botId = state.editingBotId;
      const editor = modalCtrl.active;
      if (!botId || editor?.modal !== dom.form || editor.saving) return;
      modalCtrl.setSaving(editor, true);
      try {
        const mainRoom = await invokePerson("bots_delete", { bot_id: botId }, ev);
        state.registry.bots = state.registry.bots.filter((b) => b.id !== botId);
        renderRoutines();
        docDrafts.delete(botId);
        if (inspectorDocs?.bot_id === botId) syncInspectorDocs(null);
        rememberChannel(mainRoom);
        if (editor === modalCtrl.active) closeModal(true);
        const removedSelection = state.activeBotId === botId;
        if (removedSelection) {
          state.activeBotId = state.registry.bots[0]?.id || null;
          setInspectorOpen(false);
        }
        if (state.activeBotId) await selectBot(state.activeBotId, { restoreDraft: removedSelection });
        else {
          renderBotsRail();
          syncSendButtonState();
          renderQueueTray();
          renderStageBanner();
        }
      } catch (err) {
        if (editor === modalCtrl.active) setModalError(plainError(err));
        else dom.compileInfo.textContent = plainError(err);
      } finally {
        modalCtrl.setSaving(editor, false);
        void refreshSharedContext();
      }
    });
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
      if (ev.target === dom.modal) closeModal(false);
    });
    dom.roomModal.addEventListener("click", (ev) => {
      if (ev.target === dom.roomModal) closeRoomModal(false);
    });
    dom.btnRoomPickAll?.addEventListener("click", () => {
      const selectable = state.registry.bots.slice(0, state.maxRoomMembers).map((b) => b.id);
      const allPicked = selectable.length > 0 && state.roomDraft.length >= selectable.length;
      state.roomDraft = allPicked ? [] : selectable;
      renderRoomPicks();
    });
    document.addEventListener("keydown", (ev) => {
      const cur = modalCtrl.active;
      if (!cur) return;
      if (ev.key === "Escape") {
        ev.preventDefault();
        if (cur.onEscape?.()) return;
        modalCtrl.requestClose();
        return;
      }
      if (ev.key === "Tab") {
        const focusables = modalFocusableElements(cur.modal);
        if (!focusables.length) return;
        const first = focusables[0];
        const last = focusables[focusables.length - 1];
        if (ev.shiftKey) {
          if (document.activeElement === first || !cur.modal.contains(document.activeElement)) {
            ev.preventDefault();
            last.focus();
          }
        } else if (document.activeElement === last || !cur.modal.contains(document.activeElement)) {
          ev.preventDefault();
          first.focus();
        }
      }
    });
    async function sendComposerMessage(
      triggerEvent,
      { discuss = false, replyAll = false, overrideText = null, overrideAttachments = [], channelId = null, targetBotId = undefined } = {},
    ) {
      const fromOverride = typeof overrideText === "string";
      if (!fromOverride && composerBlocked()) return;
      const rawDraft = fromOverride ? "" : dom.composerInput.value;
      const text = (fromOverride ? overrideText : rawDraft).trim();
      const targetChannelId = channelId || state.activeChannelId;
      if (!text) {
        if (!fromOverride && state.activeChannelId === targetChannelId) dom.composerInput.focus();
        return;
      }
      if (deletedChannelIds.has(targetChannelId)) return;
      const hasPinnedBot = targetBotId !== undefined;
      const tags = mentionedBots(text);
      const bot = hasPinnedBot
        ? (targetBotId ? state.registry.bots.find((b) => b.id === targetBotId) || null : null)
        : composerTarget(tags);
      const groupMode = discuss ? "discuss" : replyAll ? "everyone" : roomDefault(targetChannelId);
      const group = !tags.length && isDiscussionRoom(targetChannelId);
      const panel = group && (discuss || replyAll || startsTogether(groupMode));
      const targetBusy = !panel && (hasPinnedBot ? Boolean(bot && isBotBusy(bot)) : canQueueFor(bot));
      if (isChannelLocked(targetChannelId) || !bot || targetBusy || state.queueActions.has(bot.id)) {
        if (fromOverride) {
          const ownerBotId = bot?.id ?? (hasPinnedBot ? targetBotId : state.activeBotId);
          if (ownerBotId) {
            saveFailedOverrideDraft(targetChannelId, ownerBotId, text, targetBusy ? "rate_limited" : "execution_failed", overrideAttachments);
          }
          if (state.activeChannelId === targetChannelId) {
            if (restoreFailedDraft()) syncSendButtonState();
            else renderFailedTurnStrip();
            dom.compileInfo.textContent = !bot
              ? plainError("bot not found")
              : plainError("already has a turn in progress");
          }
        }
        return;
      }
      if (!fromOverride) state.failedDrafts.delete(failedDraftKey(targetChannelId, bot.id));
      state.discardedRelays.delete(targetChannelId);
      state.failedTurnsByChannel.delete(targetChannelId);
      const peers = tags.filter((peer) => peer.id !== bot.id);
      const recipients = group ? roomMembers(targetChannelId).map((member) => member.id) : null;
      if (panel) {
        clearCancelledStreamsForChannel(targetChannelId);
        state.activeDiscussionChannels.add(targetChannelId);
      } else {
        state.cancelledStreams.delete(streamKey(targetChannelId, bot.id));
        for (const peer of peers) {
          if (!state.stoppingBots.has(peer.id)) state.cancelledStreams.delete(streamKey(targetChannelId, peer.id));
        }
      }
      const busyAtStart = new Set(state.registry.bots.filter(isBotBusy));
      const deltaVersion = relayDeltaVersion(targetChannelId);
      const turn = { botId: bot.id, ended: false, humanSeq: null, failedErrorKind: null, replyAll: panel && groupMode !== "discuss" };
      state.sendingTurns.set(targetChannelId, turn);
      const savedAttachments = fromOverride ? overrideAttachments : [...state.composerAttachments];
      const savedVaultNotes = fromOverride ? [] : [...state.composerVaultNotes];
      const attachCap = composerAttachmentLimit();
      const pickedAttachments = attachCap !== null ? savedAttachments.slice(0, attachCap) : savedAttachments;
      const vaultPrefix = savedVaultNotes.map((note) => `[[${note.slug}]]`).join(" ");
      const sendText = vaultPrefix ? `${vaultPrefix}\n${text}` : text;
      // A saved range carries its receipt, never a guessed path or a fresh file selection.
      const attachmentsArg = pickedAttachments.map((att) => !att.path ? att : ({
        path: att.path,
        ...(att.line_start != null ? { line_start: att.line_start } : {}),
        ...(att.line_end != null ? { line_end: att.line_end } : {}),
        ...(att.stored_rel_path ? { stored_rel_path: att.stored_rel_path } : {}),
        ...(att.mime_type ? { mime_type: att.mime_type } : {}),
        ...(att.is_image ? { is_image: true } : {}),
        ...(att.width != null ? { width: att.width } : {}),
        ...(att.height != null ? { height: att.height } : {}),
      }));
      if (!fromOverride) {
        dom.composerInput.value = "";
        state.composerAttachments = [];
        state.composerVaultNotes = [];
        state.channelDrafts.delete(targetChannelId);
        state.askByChannel.delete(targetChannelId);
        renderComposerAttachments();
        setVaultPickerOpen(false);
        closeMentionPopup();
      }
      const optimisticMsg = {
        seq: `pending-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`,
        _optimistic: true,
        channel_id: targetChannelId,
        sender_id: "person",
        kind: "human",
        text: sendText,
        ...(pickedAttachments.length ? {
          attachments: pickedAttachments.map((att) => ({
            display_path: att.display_path || att.path,
            line_start: att.line_start ?? null,
            line_end: att.line_end ?? null,
            stored_rel_path: att.stored_rel_path ?? null,
            mime_type: att.mime_type ?? null,
            is_image: Boolean(att.is_image),
            width: att.width ?? null,
            height: att.height ?? null,
            byte_len: att.byte_len ?? 0,
            truncated: Boolean(att.truncated),
          })),
        } : {}),
        created_at_ms: Date.now(),
      };
      if (state.activeChannelId === targetChannelId) {
        ideHandoffNotice.remove();
        state.messages.push(optimisticMsg);
        reindexMessages();
        renderTranscriptEmpty();
        if (!document.hidden) {
          vlist.setItems(state.messages, { scrollToBottom: true });
        }
      }
      syncSendButtonState();
      try {
        const out = await invokePerson(
          "bots_send_message",
          {
            channel_id: targetChannelId,
            bot_id: bot.id,
            text: sendText,
            discuss: Boolean(discuss),
            ...(replyAll ? { reply_all_to: recipients }
              : { expected_room: { members: recipients ?? tags.map((bot) => bot.id), mode: group ? groupMode : null } }),
            ...(attachmentsArg.length ? { attachments: attachmentsArg } : {}),
          },
          triggerEvent,
        );
        if (relayDeltaVersion(targetChannelId) === deltaVersion) setPendingRelay(targetChannelId, out?.pending_relay);
        if (!state.discardedRelays.has(targetChannelId)) setDiscardedRelay(targetChannelId, out?.discarded_relay_peers, out?.relay_discard_reason);
        if (out?.human_message && state.undoRewindChannels.delete(targetChannelId) && state.activeChannelId === targetChannelId) {
          renderUndoRewindBar();
        }
        if (state.activeChannelId === targetChannelId) {
          if (out?.human_message) appendMessageIfNew(out.human_message);
          if (out?.bot_message) appendMessageIfNew(out.bot_message);
          dom.compileInfo.textContent = "";
          showBusyPeers(peers.filter((peer) => busyAtStart.has(peer) || isBotBusy(peer)).map((peer) => peer.id));
        }
        renderStageBanner();
        refreshUsageFromOutput(targetChannelId, out);
      } catch (err) {
        if (state.composerMoodOwners.get(bot.id) === turn) {
          handleDelta({ kind: "bot_mood", channel_id: targetChannelId, bot_id: bot.id, mood: "idle" });
        }
        if (isTurnCancelled(err)) {
          // Stop belongs to the bot, which may already be running in another room. Before streaming there may be no idle frame.
          if (!isTurnMood(botMood(bot))) state.stoppingBots.delete(bot.id);
          state.cancelledStreams.add(streamKey(targetChannelId, bot.id));
          if (state.activeChannelId === targetChannelId) dom.compileInfo.textContent = turnStoppedNote(bot);
          clearBotStream(targetChannelId, bot.id, turnStoppedNote(bot));
        } else {
          const optIdx = state.messages.indexOf(optimisticMsg);
          if (optIdx >= 0 && state.activeChannelId === targetChannelId) {
            state.messages.splice(optIdx, 1);
            reindexMessages();
            renderTranscriptEmpty();
            if (!document.hidden) vlist.setItems(state.messages);
          }
          if (state.activeChannelId === targetChannelId) {
            dom.compileInfo.textContent = `${bot.name} — ${endpointFailureNote(err) ?? plainError(err)}`;
          } else if (!fromOverride && !deletedChannelIds.has(targetChannelId)) {
            dom.compileInfo.textContent = `${bot.name} — ${plainError(err)}`;
          }
          const errorKind = turn.failedErrorKind ?? inferErrorKind(err);
          if (turn.humanSeq != null) {
            state.failedTurnsByChannel.set(targetChannelId, {
              channelId: targetChannelId,
              botId: bot.id,
              errorKind,
              triggerSeq: turn.humanSeq,
              originalText: sendText || null,
            });
          } else if (!deletedChannelIds.has(targetChannelId)) {
            if (fromOverride) {
              saveFailedOverrideDraft(targetChannelId, bot.id, text, errorKind, savedAttachments);
            } else {
              state.failedDrafts.set(failedDraftKey(targetChannelId, bot.id), {
                channelId: targetChannelId,
                botId: bot.id,
                ask: discuss ? "discuss" : replyAll ? "everyone" : null,
                text: rawDraft,
                attachments: [...savedAttachments],
                vaultNotes: [...savedVaultNotes],
              });
            }
            if (state.activeChannelId === targetChannelId && restoreFailedDraft()) syncSendButtonState();
          }
          if (state.activeChannelId === targetChannelId) {
            vlist.withLayoutClamp(() => renderFailedTurnStrip());
          }
        }
      } finally {
        vlist.withLayoutClamp(() => {
          endBotStream(targetChannelId, bot.id);
          if (panel) state.activeDiscussionChannels.delete(targetChannelId);
          if (state.composerMoodOwners.get(bot.id) === turn) state.composerMoodOwners.delete(bot.id);
          state.sendingTurns.delete(targetChannelId);
          syncSendButtonState();
        });
        // A delegation the send left unfinished — stopped — is no longer running: its card says so.
        if (state.activeChannelId === targetChannelId && openDelegationPlan()) vlist.refreshNow();
      }
    }
    sendComposerMessageImpl = sendComposerMessage;
    const sendAsAsked = (ev) => {
      if (dom.btnSend.disabled && dom.composerInput.value.trim()) return;
      const ask = askOf(mentionedBots(dom.composerInput.value.trim()));
      void sendComposerMessage(ev, { discuss: ask === "discuss", replyAll: ask === "everyone" });
    };

    dom.composerInput.addEventListener("input", (ev) => {
      askMark = false;
      if (!ev.isComposing) {
        renderMentionPopup();
        syncComposerTarget(true);
      }
    });
    dom.composerInput.addEventListener("paste", async (ev) => {
      const items = Array.from(ev.clipboardData?.items || []);
      const hasImage = items.some((item) => item?.type?.startsWith("image/"));
      if (!hasImage) return;
      ev.preventDefault();
      if (ev.isTrusted === false && window.__ALLOW_SYNTHETIC_TESTS__ !== true) return;
      await stageComposerFiles(ev, (channel_id) => invokePerson("bots_paste_clipboard_image", { channel_id }, ev));
    });
    async function stageDroppedFilePaths(paths, triggerEvent = null) {
      const cleanPaths = Array.isArray(paths)
        ? paths.filter((p) => typeof p === "string" && p.trim().length > 0)
        : [];
      if (!cleanPaths.length) return;
      await stageComposerFiles(triggerEvent, (channel_id) =>
        invokePerson("bots_stage_dropped_files", { channel_id, paths: cleanPaths }, triggerEvent));
    }
    state.stageDroppedFilePaths = stageDroppedFilePaths;
    dom.composerForm.addEventListener("dragover", (ev) => {
      const types = Array.from(ev.dataTransfer?.types || []);
      if (!types.includes("Files") && !(ev.dataTransfer?.files?.length)) return;
      ev.preventDefault();
      dom.composerForm.classList.add("is-dragover");
    });
    dom.composerForm.addEventListener("dragleave", (ev) => {
      if (!ev.relatedTarget || !dom.composerForm.contains(ev.relatedTarget)) {
        dom.composerForm.classList.remove("is-dragover");
      }
    });
    dom.composerForm.addEventListener("drop", async (ev) => {
      dom.composerForm.classList.remove("is-dragover");
      const files = Array.from(ev.dataTransfer?.files || []);
      const paths = files.map((f) => f.path).filter(Boolean);
      if (!files.length && !paths.length) return;
      ev.preventDefault();
      if (ev.isTrusted === false && window.__ALLOW_SYNTHETIC_TESTS__ !== true) return;
      await stageDroppedFilePaths(paths, ev);
    });
    dom.composerInput.addEventListener("click", () => renderMentionPopup());
    dom.composerInput.addEventListener("blur", () => {
      closeMentionPopup();
      dropAskMark();
    });
    dom.composerInput.addEventListener("compositionstart", closeMentionPopup);
    dom.composerInput.addEventListener("compositionend", () => {
      renderMentionPopup();
      syncComposerTarget(true);
    });
    dom.composerInput.addEventListener("keyup", (ev) => {
      if (!ev.isComposing && ["ArrowLeft", "ArrowRight", "Home", "End"].includes(ev.key)) renderMentionPopup();
    });
    dom.composerInput.addEventListener("keydown", (ev) => {
      if (ev.isComposing || ev.keyCode === 229) return;
      if (!dom.mentionPopup.hidden) {
        if (ev.key === "Escape") {
          ev.preventDefault();
          closeMentionPopup();
          dropAskMark();
          return;
        }
        if (ev.key === "ArrowUp" || ev.key === "ArrowDown") {
          ev.preventDefault();
          selectMention(mentionIndex + (ev.key === "ArrowDown" ? 1 : -1), true);
          return;
        }
        if ((ev.key === "Enter" || ev.key === "Tab") && !ev.shiftKey) {
          ev.preventDefault();
          insertMention(mentionMatches[mentionIndex]);
          return;
        }
      }
      if (ev.key === "Enter" && ev.shiftKey && (ev.ctrlKey || ev.metaKey)) {
        if (!dom.askChoice.hidden && !dom.btnDiscuss.hidden && !mentionedBots(dom.composerInput.value.trim()).length) {
          ev.preventDefault();
          pickAsk("discuss");
          sendAsAsked(ev);
        }
        return;
      }
      if (ev.key === "Enter" && !ev.shiftKey) {
        ev.preventDefault();
        sendAsAsked(ev);
      }
    });
    dom.formShape.addEventListener("change", () => {
      modalTouched.add("shape");
      updateModalAvatar();
    });
    dom.formPalette.addEventListener("change", () => {
      modalTouched.add("palette");
      updateModalAvatar();
    });
    const touchWrittenField = (field) => {
      modalTouched.add(field);
      if (field in rolePresetValues) rolePresetValues[field] = null;
      if (autogenOverwrite === "asked") {
        autogenOverwrite = "none";
        renderAutogenStatus();
      }
    };
    dom.botRolePresets?.addEventListener("click", (ev) => {
      const btn = ev.target instanceof Element ? ev.target.closest("[data-role-preset]") : null;
      if (!btn || !dom.botRolePresets.contains(btn)) return;
      applyRolePreset(btn.dataset.rolePreset);
    });
    dom.btnEditRoleDraft?.addEventListener("click", openRoleDraftEditor);
    dom.formRoleMd.addEventListener("input", () => {
      modalRoleDirty = true;
      touchWrittenField("roleMd");
      updateFormRoleBytes();
    });
    dom.formId.addEventListener("input", () => {
      state.idManuallyEdited = true;
      touchWrittenField("id");
    });
    dom.formName.addEventListener("input", (ev) => {
      touchWrittenField("name");
      if (!ev.isComposing) suggestBotId();
    });
    dom.formName.addEventListener("compositionend", suggestBotId);
    dom.formSummary.addEventListener("input", () => touchWrittenField("summary"));
    dom.btnAutogenBot.addEventListener("click", autoGenerateDraft);
    dom.formAutogenIdea.addEventListener("keydown", (ev) => {
      if (ev.key !== "Enter" || ev.isComposing) return;
      ev.preventDefault();
      if (!ev.repeat) void autoGenerateDraft(ev);
    });
    dom.formProvider.addEventListener("change", () => {
      modalTouched.add("provider");
      modalAccountId = "";
      refreshModalCascade({ model: "", effort: "", acpAgentId: modalAcpAgentId });
    });
    dom.formAcpAgent?.addEventListener("change", () => {
      modalAcpAgentId = dom.formAcpAgent.value;
      modalTouched.add("acpAgent");
      const hasAgent = Boolean(modalAcpAgentId);
      dom.modalAccountStatus.classList.toggle("is-ok", hasAgent);
      dom.modalAccountStatus.classList.toggle("is-halt", !hasAgent);
      dom.modalAccountStatus.textContent = hasAgent
        ? t("bots.acpAccountStatus", "선택한 ACP CLI의 로컬 설정과 로그인을 사용합니다.")
        : t("bots.acpNoAgentInstalled", "봇으로 실행할 수 있는 ACP CLI가 아직 설치되지 않았습니다.");
    });
    dom.formAccount.addEventListener("change", () => {
      modalTouched.add("account");
      modalAccountId = dom.formAccount.value;
      renderModalAccountStatus();
      renderModalBackupAccounts();
    });
    dom.formModel.addEventListener("change", () => {
      modalTouched.add("model");
      refreshEffortOptions();
    });
    dom.formEffort.addEventListener("change", () => modalTouched.add("effort"));
    dom.botOptions.addEventListener("toggle", showBotDefaults);
    dom.botOptions.addEventListener("invalid", () => { dom.botOptions.open = true; }, true);

    dom.form.addEventListener("submit", async (ev) => {
      ev.preventDefault();
      const editor = modalCtrl.active;
      if (editor?.modal !== dom.form || dom.btnSubmitBot.disabled) return;
      setModalError("");
      // The same controls may belong to a different bot by the time the save returns.
      const creating = !state.editingBotId;
      const firstBot = creating && !state.registry.bots.length;
      const name = dom.formName.value.trim();
      const summary = dom.formSummary.value.trim();
      const roleMd = creating ? dom.formRoleMd.value.trim() || `# ${name}\n${summary}\n` : dom.formRoleMd.value;
      const expectedRole = modalInitialRoleMd;
      const roleChangedInEdit = !creating && modalDocsState === "loaded" && roleMd !== expectedRole;
      if ((creating || roleChangedInEdit) && utf8Len(roleMd) > MAX_ROLE_BYTES) {
        setModalError(t("bots.formRoleTooLarge", "소울이 너무 깁니다. 바이트 한도에 맞게 줄이세요."));
        return;
      }
      const endpoint = isEndpointProvider(dom.formProvider.value);
      const isAcp = dom.formProvider.value === "acp";
      const acpAgentId = isAcp ? (dom.formAcpAgent?.value.trim() || "") : "";
      if (isAcp && !acpAgentId) {
        setModalError(t("bots.errAcpAgentRequired", "ACP 에이전트를 선택하세요."));
        return;
      }
      const endpointModel = dom.formEndpointModel.value.trim();
      const existingBot = state.editingBotId ? state.registry.bots.find((b) => b.id === state.editingBotId) : null;
      const includeBackups = isBackupProvider(dom.formProvider.value)
        && (modalBackupAccountIds.length > 0 || Array.isArray(existingBot?.binding?.backup_account_ids));
      const draft = {
        id: dom.formId.value.trim(),
        name,
        summary,
        appearance: {
          shape: dom.formShape.value,
          palette: dom.formPalette.value,
          mood: "idle",
        },
        binding: endpoint
          ? { provider: dom.formProvider.value, account_id: null, model: endpointModel, effort: null }
          : isAcp
            ? {
              provider: "acp",
              account_id: null,
              acp_agent_id: acpAgentId,
              model: dom.formModel.value,
              effort: dom.formEffortField.hidden ? null : dom.formEffort.value || null,
              yolo: Boolean(dom.formYolo?.checked),
            }
            : {
              provider: dom.formProvider.value,
              account_id: dom.formAccount.value || null,
              model: dom.formModel.value,
              effort: dom.formEffortField.hidden ? null : dom.formEffort.value || null,
              ...(includeBackups ? { backup_account_ids: [...modalBackupAccountIds] } : {}),
              yolo: Boolean(dom.formYolo?.checked),
            },
        workspace_path: endpoint ? null : dom.formWorkspacePath?.value.trim() || null,
        ...(isAcp ? { acp_agent_id: acpAgentId } : {}),
        ...(endpoint ? { custom_endpoint: { base_url: dom.formEndpointUrl.value.trim(), model_id: endpointModel } } : {}),
        role_md: roleMd,
      };
      const apiKey = endpoint ? dom.formEndpointKey.value.trim() : "";
      const chosen = endpoint && !apiKey && savedApiApplies() ? savedApiById(modalSavedApiId) : null;
      modalCtrl.setSaving(editor, true);
      try {
        if (chosen?.api_style === "openai_compatible" && !chosen.has_api_key) {
          await probeSavedApiKey(chosen.id, ev);
          if (editor !== modalCtrl.active) return;
        }
        const copyFrom = chosen?.api_style === "openai_compatible" && chosen.has_api_key ? chosen.id : "";
        // An endpoint is where a key goes, so the save is the person's own press, as the key's is.
        const { main_room, ...saved } = creating
          ? await invokePerson("bots_create", { draft }, ev)
          : await invokePerson("bots_update", { draft }, ev);
        const idx = state.registry.bots.findIndex((b) => b.id === saved.id);
        if (idx >= 0) state.registry.bots[idx] = saved;
        else state.registry.bots.push(saved);
        renderRoutines();
        rememberChannel(main_room);
        if (roleChangedInEdit) {
          const docsSaved = await invokePerson("bots_save_docs", {
            bot_id: saved.id,
            role_md: roleMd,
            memory_md: null,
            expected_role_md: expectedRole,
          }, ev);
          syncInspectorDocs(docsSaved);
        }
        if (apiKey || copyFrom) {
          try {
            if (apiKey) await invokePerson("bots_set_endpoint_api_key", { bot_id: saved.id, api_key: apiKey }, ev);
            else await invokePerson("bots_copy_saved_api_key", { bot_id: saved.id, saved_api_id: copyFrom }, ev);
            state.endpointKeyPresent = { ...state.endpointKeyPresent, [saved.id]: true };
          } catch (err) {
            // The bot is kept and only its key is not: the form stays, now editing that bot, without the key typed.
            const message = t("bots.endpointKeyNotSaved", "봇은 저장했지만 키는 저장하지 못했어요 — {{reason}}", { reason: endpointKeyErrorNote(err) });
            if (editor === modalCtrl.active) await selectBot(saved.id);
            if (editor === modalCtrl.active) {
              openBotModal(saved);
              setModalError(message);
            } else dom.compileInfo.textContent = message;
            return;
          }
        }
        const current = editor === modalCtrl.active;
        const keepActiveInspector = !current || (!creating && state.activeBotId && state.activeBotId !== saved.id
          && docDrafts.has(state.activeBotId));
        if (current) closeModal(true);
        if (keepActiveInspector) {
          renderBotsRail();
          syncSendButtonState();
          renderQueueTray();
          renderStageBanner();
        } else {
          const selected = selectBot(saved.id);
          if (firstBot) {
            setRailOpen(false);
            if (narrowLayout.matches) setInspectorOpen(false);
            dom.composerInput.focus();
          }
          await selected;
        }
      } catch (err) {
        if (editor === modalCtrl.active) setModalError(endpointKeyErrorNote(err));
        else dom.compileInfo.textContent = endpointKeyErrorNote(err);
      } finally {
        modalCtrl.setSaving(editor, false);
        if (creating || endpoint) void refreshSharedContext();
      }
    });

    dom.btnClearEndpointKey.addEventListener("click", (ev) => {
      if (state.editingBotId) void clearEndpointKey(state.editingBotId, ev);
    });
    dom.formSavedApi.addEventListener("change", pickSavedApi);
    dom.formEndpointUrl.addEventListener("input", () => {
      // A form moved to another address is no longer the connection it was filled from.
      if (modalSavedApiId && !savedApiApplies()) {
        modalSavedApiId = "";
        dom.formSavedApi.value = "";
        paintSavedApiModels();
      }
      paintSavedApiNote();
    });
    dom.formEndpointKey.addEventListener("input", paintSavedApiNote);

    dom.composerForm.addEventListener("submit", (ev) => {
      ev.preventDefault();
      sendAsAsked(ev);
    });

    dom.btnAskRoom.addEventListener("click", () => pickAsk("room"));
    dom.btnReplyAll.addEventListener("click", () => pickAsk("everyone"));
    dom.btnDiscuss.addEventListener("click", () => pickAsk("discuss"));
    dom.btnAskOne.addEventListener("click", openAskOne);
    // The arrows move between the choices; a press picks, since a pick moves on to the box.
    dom.askChoice.addEventListener("keydown", (ev) => {
      const step = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 }[ev.key];
      if (!step) return;
      ev.preventDefault();
      const all = [...dom.askChoice.children].filter((button) => !button.hidden);
      all[(all.indexOf(ev.target) + step + all.length) % all.length].focus();
    });

    dom.btnContinueRelay.addEventListener("click", (ev) => void actOnRelay("bots_continue_relay", ev));
    dom.btnStopRelay.addEventListener("click", (ev) => void actOnRelay("bots_stop_relay", ev));
    dom.btnSend.addEventListener("click", (ev) => {
      if (dom.btnSend.dataset.mode === "queue") void enqueueComposerMessage(ev);
    });
    const pressQueue = (cmd, items, ev) => {
      const bots = [...new Set(items.map((item) => item.bot_id))];
      void actOnQueue(bots, ev, () => Promise.all(bots.map((bot_id) => invokePerson(cmd, { bot_id }, ev))));
    };
    dom.btnQueueResume.addEventListener("click", (ev) => pressQueue("bots_queue_resume", queuedHere().filter((item) => queueStatusLabel(item.status)), ev));
    dom.btnQueueClear.addEventListener("click", (ev) => pressQueue("bots_queue_clear", queuedHere(), ev));

    dom.btnMoreRound.addEventListener("click", (ev) => void moreRound(ev));
    dom.roomForkBadge?.addEventListener("click", () => {
      const sourceId = activeChannelInfo()?.forked_from?.channel_id;
      if (sourceId && state.channels.includes(sourceId) && !deletedChannelIds.has(sourceId)) {
        void switchChannel(sourceId);
      }
    });
    dom.btnConfirmRewind?.addEventListener("click", (ev) => void confirmRewindAction(ev));
    dom.btnCancelRewind?.addEventListener("click", () => {
      closeRewindPanel();
    });
    dom.roomRewindPanel?.addEventListener("keydown", (ev) => {
      if (ev.key === "Escape") {
        ev.preventDefault();
        closeRewindPanel();
      }
    });
    dom.btnUndoRewind?.addEventListener("click", (ev) => void undoRewindAction(ev));
    dom.btnDismissUndoRewind?.addEventListener("click", () => {
      state.undoRewindChannels.delete(state.activeChannelId);
      renderUndoRewindBar();
    });
    const cancelClear = () => {
      closeClearRoomPanel();
      dom.btnRoomSettings.focus();
    };
    dom.btnCancelClearRoom.addEventListener("click", cancelClear);
    dom.roomClearPanel.addEventListener("keydown", (ev) => {
      if (ev.key === "Escape") {
        ev.preventDefault();
        cancelClear();
      }
    });
    dom.btnConfirmClearRoom.addEventListener("click", async (ev) => {
      const targetId = pendingClearRoomId;
      if (!targetId || targetId !== state.activeChannelId || dom.btnConfirmClearRoom.disabled) {
        closeClearRoomPanel();
        return;
      }
      clearRoomClearError();
      dom.btnConfirmClearRoom.disabled = true;
      dom.btnConfirmClearRoom.setAttribute("aria-busy", "true");
      const current = currentChannelRead(targetId);
      try {
        await invokePerson("bots_clear_channel", { channel_id: targetId }, ev);
        if (current()) applyChannelCleared(targetId);
      } catch (err) {
        if (!current() || pendingClearRoomId !== targetId) return;
        const msg = plainRoomError(err, t("bots.clearRoomBusy", "진행 중인 차례나 승인이 끝난 뒤에 대화를 비울 수 있습니다."));
        if (dom.roomClearError) {
          dom.roomClearError.textContent = msg;
          dom.roomClearError.hidden = false;
        }
        dom.compileInfo.textContent = msg;
      } finally {
        dom.btnConfirmClearRoom.disabled = false;
        dom.btnConfirmClearRoom.setAttribute("aria-busy", "false");
      }
    });
    dom.btnClearRoom.addEventListener("click", async () => {
      const targetId = editingRoomId;
      if (!targetId) return;
      if (isRoomModalDirty()) {
        modalCtrl.requestClose();
        return;
      }
      closeRoomModal(true);
      if (targetId !== state.activeChannelId) {
        const switching = switchChannel(targetId);
        const current = currentChannelRead(targetId);
        await switching;
        if (!current()) return;
      }
      openClearRoomPanel(targetId);
    });
    dom.btnNewRoom?.addEventListener("click", (ev) => openRoomModal(null, ev.currentTarget));
    try {
      foldBots(localStorage.getItem(BOTS_FOLDED_KEY) === "true");
    } catch {
      // Storage may refuse: the list starts open, and a fold lasts until the window closes.
    }
    dom.btnFoldBots.addEventListener("click", () => {
      const folded = dom.btnFoldBots.getAttribute("aria-expanded") === "true";
      foldBots(folded);
      try {
        localStorage.setItem(BOTS_FOLDED_KEY, String(folded));
      } catch {}
    });
    dom.btnRoomSettings.addEventListener("click", (ev) => openRoomModal(state.activeChannelId, ev.currentTarget));
    dom.btnRoomModalClose.addEventListener("click", () => closeRoomModal(false));
    dom.btnRoomModalCancel.addEventListener("click", () => closeRoomModal(false));
    dom.btnRoomKeepEditing.addEventListener("click", () => {
      dom.roomDirtyConfirm.hidden = true;
      dom.roomModalName.focus();
    });
    dom.btnRoomDiscardClose.addEventListener("click", () => closeRoomModal(true));
    dom.roomMode.addEventListener("change", renderRoomPicks);
    dom.roomMemory.addEventListener("input", syncRoomPreferences);
    dom.roomModalName.addEventListener("input", () => {
      if (!dom.roomDupBanner.hidden) showRoomDuplicate("");
      if (!dom.roomModalHint.hidden) showRoomHint("");
    });
    dom.btnOpenExistingRoom.addEventListener("click", async () => {
      const targetId = roomDuplicateTargetId;
      closeRoomModal(true);
      if (targetId) await switchChannel(targetId);
    });
    dom.btnRoomModalDelete.addEventListener("click", () => {
      if (editingRoomId) void openRoomDeletePreview(editingRoomId);
    });
    dom.btnRoomCancelDelete.addEventListener("click", () => {
      closeRoomDeleteStrip(true);
    });
    dom.btnRoomConfirmDelete.addEventListener("click", async (ev) => {
      const targetId = pendingDeleteRoomId;
      if (!targetId || targetId === "ch-main" || targetId !== editingRoomId) return;
      const editor = modalCtrl.active;
      dom.btnRoomConfirmDelete.disabled = true;
      try {
        await invokePerson("bots_delete_channel", { channel_id: targetId }, ev);
        const wasActive = removeChannelLocally(targetId);
        renderChannels();
        renderRoomBar();
        if (wasActive) {
          await loadChannelTranscript(state.activeChannelId);
        }
      } catch (err) {
        if (editor !== modalCtrl.active || pendingDeleteRoomId !== targetId) return;
        dom.btnRoomConfirmDelete.disabled = false;
        showRoomHint(errorWords(err) || "channel_busy");
        dom.roomModalHint?.scrollIntoView({ block: "nearest" });
      }
    });
    dom.roomModalForm.addEventListener("submit", async (ev) => {
      ev.preventDefault();
      const editor = modalCtrl.active;
      if (editor?.modal !== dom.roomModalForm || dom.btnRoomModalSave.disabled) return;
      const targetId = editingRoomId;
      modalCtrl.setSaving(editor, true);
      showRoomHint("");
      showRoomDuplicate("");
      try {
        const room = await saveRoom(targetId, {
          display_name: dom.roomModalName.value.trim(),
          topic: dom.roomModalTopic.value,
          member_bot_ids: state.roomDraft,
          preferences: roomPreferenceChange(),
        }, ev);
        if (editor !== modalCtrl.active) return;
        closeRoomModal(true);
        if (!targetId && !deletedChannelIds.has(room.id)) await switchChannel(room.id);
      } catch (err) {
        if (editor !== modalCtrl.active) return;
        const words = errorWords(err);
        const duplicate = !targetId && words.match(/^channel_already_exists:(.+)$/i);
        if (targetId && words === "room_preferences_changed") compareRoomNotes(targetId, err.current);
        if (duplicate) showRoomDuplicate(duplicate[1].trim());
        else showRoomHint(words || (targetId ? "invalid room topic" : "invalid channel name"));
        dom.roomModalHint.scrollIntoView({ block: "nearest" });
      } finally {
        modalCtrl.setSaving(editor, false);
      }
    });

    dom.btnTakeControl.addEventListener("click", async (ev) => {
      const bot = activeBot();
      if (!bot) return;
      const next = !state.takeoverByBot.has(bot.id);
      showCardError(null);
      try {
        const mood = await invokePerson("bots_take_control", { bot_id: bot.id, active: next }, ev);
        if (next) {
          state.takeoverByBot.add(bot.id);
          // Taking a bot in hand closes what it asked, and no event says so.
          state.approvals = state.approvals.filter((card) => card.bot_id !== bot.id);
          renderApprovals();
        } else state.takeoverByBot.delete(bot.id);
        if (!state.turnChannels.has(bot.id)) state.moods[bot.id] = mood;
        renderBotsRail();
        renderStageBanner();
      } catch (err) {
        switchFailed(bot, err);
      }
    });

    dom.roleDoc.addEventListener("input", rememberDocEdit);
    dom.memoryDoc.addEventListener("input", () => {
      showMemoryFields();
      rememberDocEdit();
    });
    dom.memorySections.addEventListener("input", () => {
      dom.memoryDoc.value = memoryFromFields();
      rememberDocEdit();
    });
    dom.reloadDocs.addEventListener("click", () => void loadInspectorDocs(state.activeBotId));
    dom.saveDocs.addEventListener("click", async (event) => {
      const botId = state.activeBotId;
      if (!botId || inspectorDocs?.bot_id !== botId || savingDocs.has(botId)) return;
      const draft = docDrafts.get(botId);
      if (!dom.memoryConflict.hidden && !dom.memoryConflict.open) {
        dom.memoryConflict.open = true;
        dom.inspectorFeedback.textContent = plainError("docs_changed");
        return;
      }
      savingDocs.add(botId);
      syncDocControls();
      try {
        const saved = await invokePerson("bots_save_docs", {
          bot_id: botId,
          role_md: dom.roleDoc.value,
          memory_md: draft?.memory ?? null,
          expected_role_md: inspectorDocs.role_md,
          expected_memory_md: draft?.memory != null ? inspectorDocs.memory_md : null,
        }, event);
        if (saved?.bot_id !== botId) return;
        docDrafts.delete(botId);
        if (state.activeBotId !== botId) return;
        syncInspectorDocs(saved);
        dom.inspectorFeedback.textContent = t("bots.docsSaved", "저장했습니다");
      } catch (err) {
        if (state.activeBotId !== botId) return;
        if (errorWords(err) === "docs_changed") await loadInspectorDocs(botId);
        else dom.inspectorFeedback.textContent = plainError(err, { bot: botName(botId) });
      } finally {
        savingDocs.delete(botId);
        syncDocControls();
      }
    });

    dom.btnNewRoutine.addEventListener("click", () => openRoutineForm(dom.routineForm.hidden));
    dom.routineBot.addEventListener("change", syncRoutineForm);
    dom.routinePrompt.addEventListener("input", syncRoutineForm);
    dom.routineForm.addEventListener("submit", async (ev) => {
      ev.preventDefault();
      if (dom.routineSubmit.disabled) return;
      const draft = dom.routinePrompt.value;
      const spec = {
        id: `r-${crypto.randomUUID()}`,
        bot_id: dom.routineBot.value,
        channel_id: state.activeChannelId,
        prompt: draft.trim(),
        interval_ms: dom.routineMinutes.valueAsNumber * MINUTE_MS,
        enabled: true,
      };
      const saved = await changeRoutine(null, () => invokePerson("bots_routine_save", { spec }, ev));
      if (saved && dom.routinePrompt.value === draft && spec.bot_id === dom.routineBot.value
        && spec.channel_id === state.activeChannelId && spec.interval_ms === dom.routineMinutes.valueAsNumber * MINUTE_MS) {
        dom.routinePrompt.value = "";
      }
      syncRoutineForm();
    });
  }

  /* The words drawn from data rather than markup, again in the language now in force. */
  function repaintWords() {
    applyDom();
    paintAttachFilesTitle();
    paintBackupAccountsLabel();
    if (!dom.roomClearPanel.hidden && pendingClearRoomId) paintClearRoomTitle();
    if (dom.roomRewindPanel && !dom.roomRewindPanel.hidden && pendingRewind) paintRewindPanel();
    renderUndoRewindBar();
    renderQueueLoadWarning();
    syncSendButtonState();
    if (!dom.mentionPopup.hidden) renderMentionPopup(true);
    if (state.providers) renderSharedContext();
    renderApprovals();
    renderBotsRail();
    renderChannels();
    renderRoomBar();
    if (!dom.roomModal.hidden) {
      dom.roomModalTitle.textContent = editingRoomId
        ? t("bots.roomSettings", "방 설정")
        : t("bots.createRoomTitle", "새 방 만들기");
      dom.btnRoomModalSave.textContent = editingRoomId
        ? t("bots.roomSave", "저장")
        : t("bots.createRoomSubmit", "방 만들기");
      renderRoomModeOptions(dom.roomMode.value);
      renderRoomPicks();
      showRoomHint(dom.roomModalHint.dataset.refused ?? "");
    }
    renderRoutines();
    renderQueueTray();
    if (!dom.modal.hidden) {
      dom.modalTitle.textContent = state.editingBotId
        ? t("bots.editBotTitle", "봇 설정 수정")
        : t("bots.createBotTitle", "새 봇 만들기");
      setModalWorkspacePath(dom.formWorkspacePath.value);
      if (!state.editingBotId && activeRolePreset) applyRolePreset(activeRolePreset);
      else syncRolePresetControls();
      updateFormRoleBytes();
      renderAutogenStatus();
      if (state.editingBotId && modalDocsState === "loading") {
        setFormRoleStatus("loading", t("bots.formRoleLoading", "소울을 불러오는 중…"));
      } else if (state.editingBotId && modalDocsState === "error") {
        setFormRoleStatus("error", t("bots.formRoleLoadFailed", "기존 소울을 읽지 못해 저장된 파일을 보호하려고 소울 편집을 잠갔습니다."));
      }
    }
    vlist.clearCache();
    vlist.refreshNow();
    window.BOTS_MARKDOWN.refreshTheme?.();
    renderComposerAttachments();
    renderRoomStatus();
    renderFailedTurnStrip();
    for (const slot of dom.liveStreamBanner?.children || []) slot._liveShell = "";
    syncLiveStreamBanner();
  }

  function deferSharedContextWhileHidden() {
    if (!document.hidden) return false;
    sharedContextDirtyWhileHidden = true;
    return true;
  }

  function affectsSharedContext(keys) {
    return !Array.isArray(keys) || !keys.length ||
      keys.some((key) => /antigravity|provider|account|model|default_agent/i.test(key));
  }

  async function boot() {
    window.BOTS_MARKDOWN.setInvoker(invokeCmd);
    populateModalPickers();
    wireEvents();

    const listener = getListener();
    if (listener) {
      await listener("bots:delta", (event) => handleDelta(event.payload || event));
      await listener("bots:accounts-changed", () => void refreshSharedContext());
      await listener("summon-lineup:read", () => void refreshSharedContext());
      const botsDragTarget = { target: { kind: "WebviewWindow", label: "bots" } };
      const isModalBlockingDrop = () =>
        !dom.modal?.hidden || !dom.roomModal?.hidden || !dom.roomDeletePanel?.hidden || !dom.roomClearPanel?.hidden || !dom.roomRewindPanel?.hidden;
      await listener("tauri://drag-enter", () => {
        if (!isModalBlockingDrop()) dom.composerForm?.classList.add("is-dragover");
      }, botsDragTarget);
      await listener("tauri://drag-leave", () => {
        dom.composerForm?.classList.remove("is-dragover");
      }, botsDragTarget);
      await listener("tauri://drag-drop", (event) => {
        dom.composerForm?.classList.remove("is-dragover");
        if (isModalBlockingDrop()) return;
        const paths = event?.payload?.paths;
        if (Array.isArray(paths) && paths.length && typeof state.stageDroppedFilePaths === "function") {
          void state.stageDroppedFilePaths(paths, null);
        }
      }, botsDragTarget);
      await listener("settings:changed", (ev) => {
        void followPersonSettings().then((changed) => {
          if (changed) repaintWords();
        }).catch(() => {});
        if (affectsSharedContext(ev?.payload?.keys)) void refreshSharedContext();
      });
    }

    const [snap] = await Promise.all([
      invokeCmd("bots_bootstrap"),
      followPersonSettings().catch(() => false),
    ]);
    applyDom();
    deletedChannelIds.clear();
    state.maxComposerAttachments = positiveIntOrNull(snap.max_composer_attachments);
    state.maxRoomMembers = snap.max_room_members;
    state.approvalLimitMs = snap.approval_limit_ms;
    state.roomModes = snap.room_modes ?? [];
    state.memoryHeadings = snap.memory_headings ?? [];
    state.maxMemoryBytes = positiveIntOrNull(snap.max_memory_bytes);
    state.maxBackupAccounts = positiveIntOrNull(snap.max_backup_accounts);
    paintAttachFilesTitle();
    paintBackupAccountsLabel();
    state.savedMemoryKeys.clear();
    state.savingMemoryKeys.clear();
    state.handedOffIdeKeys.clear();
    state.handingOffIdeKeys.clear();
    state.backgroundActiveByChannel.clear();
    state.usageRollupByChannel.clear();
    state.seenUsageSeqsByChannel.clear();
    state.undoRewindChannels.clear();
    attachmentPreviewCache.clear();
    clearAllDraftState();
    state.editingHumanMsg = null;
    pendingRewind = null;
    state.registry = snap.registry || { schema_version: 1, bots: [] };
    applySharedContext(snap);
    const current = beginChannelVisit(snap.active_channel_id || "ch-main");
    activateChannelDraft(state.activeChannelId);
    state.channels = Array.isArray(snap.channels) && snap.channels.length ? snap.channels : [state.activeChannelId];
    state.channelNames = new Map();
    state.rooms = new Map();
    for (const room of snap.channel_infos ?? []) {
      if (room?.id) rememberChannel(room);
    }
    state.lastLines = new Map(Object.entries(snap.last_lines));
    state.moods = snap.moods || {};
    state.stoppingBots.clear();
    state.turnChannels.clear();
    state.hasTurnChannelsSnapshot = Boolean(snap.turn_channels && typeof snap.turn_channels === "object");
    if (state.hasTurnChannelsSnapshot) {
      for (const [botId, chId] of Object.entries(snap.turn_channels)) {
        if (chId) state.turnChannels.set(botId, chId);
      }
    }
    state.approvals = snap.approvals || [];
    for (const pending of snap.pending_relays ?? []) setPendingRelay(pending.channel_id, pending);
    state.queuedMessages = snap.queued_messages ?? [];
    state.queueLoadWarning = snap.queue_load_warning;
    renderQueueLoadWarning();
    state.maxActiveRoutines = snap.max_active_routines;
    dom.routineMinutes.min = dom.routineMinutes.value = String(Math.ceil(snap.min_routine_interval_ms / MINUTE_MS));

    const msgs = snap.recent_page?.messages || [];
    state.nextBeforeOffset = snap.recent_page?.next_before_offset ?? null;
    state.hasMore = Boolean(snap.recent_page?.has_more);
    resetMessages(msgs);

    const firstBot = state.registry.bots[0];
    renderChannels();
    renderSharedContext({ paintBanner: !firstBot });
    renderApprovals();
    acceptSchedule(snap);
    if (firstBot) await selectBot(firstBot.id);
    else renderBotsRail();
    if (current()) {
      void refreshWorkspaceContext();
      void refreshChannelUsageRollup();
      void rehydrateActiveChannelSnapshot();
    }
    if (sharedContextQueued) void refreshSharedContext();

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
