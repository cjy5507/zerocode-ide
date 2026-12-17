/* ---- Remote link (phone, stage 1) -----------------------------------------
 *
 * The native side owns every decision — Tailscale's state, which HTTPS port,
 * whether Funnel or the hook bridge refuse the link, the pairing code and its
 * QR. This pane draws what `phone_link_status` answers and sends the
 * person's presses: on/off by the road chosen, a new code, revoke, a test
 * notice, and the answer to a phone asking to pair on a TLS road.
 *
 * Loaded on demand (shell-boot.js `ensureRemoteLink`): the first time the
 * pane opens or a phone event reaches the window (shell-remote.js). */
let remoteLinkStatus = null;
let remoteLinkBusy = false;
let remoteLinkError = null;
let remoteLinkCode = null;
let remoteLinkTested = null;
/* Status reads asked for so far. A code keeps the count it arrived at: only a
 * read asked for after that can say the code no longer stands. */
let remoteLinkReads = 0;
let remoteLinkCodeTimer = null;
/* The road the person picked while the link is off; null keeps the status's. */
let remoteLinkMode = null;
/* The one phone waiting to pair on a TLS road (`phone-link:pair-request`),
 * with the notice that points at it, until it is answered or closed. */
let remoteLinkAsk = null;
/* What `phone_link_enable_tls` refuses with (phone_link.rs); a closed file
 * panel is the person's own no and says nothing. */
const REMOTE_LINK_TLS_REFUSALS = new Set(["tls-address", "tls-certificate", "tls-listen", "tls-busy", "tls-cancelled"]);

function remoteLinkAgo(epochMs) {
  if (!epochMs) return "";
  const minutes = Math.max(0, Math.floor((Date.now() - epochMs) / 60000));
  if (minutes < 1) return t("settings.remoteLink.justNow", "방금");
  if (minutes < 60) return t("settings.remoteLink.minutesAgo", "{{count}}분 전", { count: minutes });
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return t("settings.remoteLink.hoursAgo", "{{count}}시간 전", { count: hours });
  return t("settings.remoteLink.daysAgo", "{{count}}일 전", { count: Math.floor(hours / 24) });
}

/** The HTTPS ports the link may use, as the window says them (`phonePorts`). */
function remoteLinkPorts(status) {
  return (status?.phonePorts ?? []).join(", ");
}

function remoteLinkProblemWords(problem, status) {
  switch (problem) {
    case "tailscale":
      return t("settings.remoteLink.noTailscale", "Tailscale이 없습니다. 설치하고 로그인한 뒤 다시 확인하세요.");
    case "tailscale-stopped":
      return t("settings.remoteLink.stopped", "Tailscale이 꺼져 있습니다. Tailscale을 켜고 다시 확인하세요.");
    case "tailscale-name":
    case "tailscale-https":
      return t("settings.remoteLink.noHttps", "이 tailnet은 HTTPS 인증서를 쓸 수 없습니다. Tailscale 관리 화면에서 MagicDNS와 HTTPS를 켜세요.");
    case "hook-exposed":
      return t("settings.remoteLink.hookExposed", "에이전트 훅 브리지 포트가 Serve나 Funnel에 올라가 있어 켤 수 없습니다. 그 매핑을 먼저 지우세요.");
    case "port-taken":
    case "no-free-port":
      return t("settings.remoteLink.portTaken", "쓸 수 있는 HTTPS 포트({{ports}})를 다른 Serve 매핑이 모두 쓰고 있습니다.", { ports: remoteLinkPorts(status) });
    case "refused":
      return t("settings.remoteLink.funnel", "이 포트에 Funnel(인터넷 공개)이 켜져 있어 폰 기능을 껐습니다.");
    case "listener-shared":
      return t("settings.remoteLink.shared", "폰 리스너 포트를 다른 Serve 매핑도 가리키고 있어 폰 기능을 껐습니다. 그 매핑을 지우고 다시 켜세요.");
    case "serve-shape":
      return t("settings.remoteLink.serveShape", "Tailscale Serve 설정에 이 판이 모르는 항목이 있어 폰 기능을 켜지 않았습니다. ZeroCode를 업데이트하세요.");
    case "port-moved":
      return t("settings.remoteLink.portMoved", "폰 기능이 쓰던 HTTPS 포트를 지금은 쓸 수 없어 꺼 두었습니다. 끄고 다시 켜면 빈 포트를 고릅니다.");
    case "tls-address":
      return t("settings.remoteLink.tlsAddress", "HTTPS 주소나 받을 주소가 이 방식에 맞지 않습니다. 이 방식의 규칙을 확인하세요.");
    case "tls-certificate":
      return t("settings.remoteLink.tlsCertificate", "인증서가 HTTPS 주소의 이름과 맞지 않거나 키가 인증서와 짝이 아닙니다. 인증서와 그 키가 함께 든 PEM 파일을 고르세요.");
    case "tls-listen":
      return t("settings.remoteLink.tlsListen", "그 주소와 포트에서 받을 수 없습니다. 다른 프로그램이 쓰고 있는지 확인하세요.");
    case "tls-busy":
      return t("settings.remoteLink.tlsBusy", "다른 연결이 켜져 있습니다. 먼저 끄세요.");
    case "tls-cancelled":
      return null;
    default:
      return problem ? String(problem) : null;
  }
}

/* The same refusals for the app road, which has no address, file or
 * certificate of the person's to check. */
function remoteLinkAppProblemWords(problem) {
  switch (problem) {
    case "tls-listen":
      return t("settings.remoteLink.appListen", "이 PC에서 앱 연결을 받을 수 없습니다. 다른 프로그램이 포트를 쓰고 있는지 확인하세요.");
    case "tls-address":
    case "tls-certificate":
      return t("settings.remoteLink.appFailed", "모바일 앱 연결을 켜지 못했습니다. 다시 켜 보세요.");
    default:
      return remoteLinkProblemWords(problem);
  }
}

function remoteLinkRoad(status) {
  const tailscale = status?.tailscale ?? {};
  if (!tailscale.installed) {
    return { state: "disconnected", summary: t("settings.remoteLink.off", "꺼짐"), words: remoteLinkProblemWords("tailscale"), can: false };
  }
  if (!tailscale.running) {
    return { state: "disconnected", summary: t("settings.remoteLink.off", "꺼짐"), words: remoteLinkProblemWords("tailscale-stopped"), can: false };
  }
  if (!tailscale.httpsReady) {
    return { state: "disconnected", summary: t("settings.remoteLink.off", "꺼짐"), words: remoteLinkProblemWords("tailscale-https"), can: false };
  }
  if (status.exposure === "hookExposed") {
    // Refused, never stuck: an enabled link can still be turned off here.
    return { state: "error", summary: t("settings.remoteLink.refused", "거절됨"), words: remoteLinkProblemWords("hook-exposed"), can: status.enabled };
  }
  if (status.exposure === "funnel") {
    return { state: "error", summary: t("settings.remoteLink.refused", "거절됨"), words: remoteLinkProblemWords("refused"), can: status.enabled };
  }
  if (status.enabled && status.listening && status.url) {
    return {
      state: "connected",
      summary: t("settings.remoteLink.on", "켜짐"),
      words: t("settings.remoteLink.onWords", "tailnet 안에서만 열려 있습니다 · {{url}}", { url: status.url }),
      can: true,
    };
  }
  return {
    state: "disconnected",
    summary: t("settings.remoteLink.off", "꺼짐"),
    words: t("settings.remoteLink.offWords", "켜면 이 기기의 tailnet 이름에 HTTPS 포트 하나를 열고, 다른 Serve 매핑은 건드리지 않습니다."),
    can: true,
  };
}

/* The road the pane shows: the one the link is on, or the one picked while it
 * is off. A status that names none is Tailscale's. One that names a road this
 * pane does not know is no road it can draw: nothing is picked or started for
 * it, and a link on it can still be turned off. */
function remoteLinkModeOf(status) {
  const named = status?.mode;
  const listed = named === undefined || named === null || named === ""
    ? "tailscale"
    : ["tailscale", "lan", "relay", "app"].includes(named) ? named : "unknown";
  return status?.enabled ? listed : remoteLinkMode ?? listed;
}

function remoteLinkModeName(mode) {
  if (mode === "lan") return t("settings.remoteLink.modeLan", "같은 Wi-Fi");
  if (mode === "relay") return t("settings.remoteLink.modeRelay", "암호화 중계");
  if (mode === "app") return t("settings.remoteLink.modeApp", "모바일 앱");
  if (mode === "tailscale" || mode === undefined || mode === null || mode === "") return "Tailscale";
  return t("settings.remoteLink.modeUnknown", "알 수 없는 연결");
}

function remoteLinkUnknownRoad(status) {
  if (status.enabled) {
    return {
      state: "unavailable",
      summary: t("settings.remoteLink.on", "켜짐"),
      words: t("settings.remoteLink.modeUnknownOn", "이 판이 모르는 연결 방식으로 켜져 있습니다. 끌 수는 있습니다. ZeroCode를 업데이트하세요."),
      can: true,
    };
  }
  return {
    state: "disconnected",
    summary: t("settings.remoteLink.off", "꺼짐"),
    words: t("settings.remoteLink.modeUnknownOff", "이 PC가 마지막에 쓴 연결 방식을 이 판은 모릅니다. 켜려면 위에서 방식을 고르세요."),
    can: false,
  };
}

/* The app road says what this PC holds open for the installed app — an
 * address on its private network, its own Tailscale address while
 * Tailscale already runs here, a connection to a relay server someone set
 * up — and never that a phone gets through, or that a relay is there to be
 * had. A Tailscale address held open is no permission: only the devices of
 * this PC's own Tailscale user pair through it. A status that does not
 * name the Tailscale address reads as before. Its address is the native
 * side's sentinel, never shown. */
function remoteLinkAppRoad(status) {
  if (!(status.enabled && status.listening)) {
    return {
      state: "disconnected",
      summary: t("settings.remoteLink.off", "꺼짐"),
      words: status.enabled ? "" : t("settings.remoteLink.appOffWords", "켜면 이 PC가 스스로 만든 인증서로 같은 네트워크에서 앱을 받고, 설정된 중계 서버가 있으면 그쪽으로도 연결합니다. 이 PC에서 Tailscale이 이미 실행 중이면 이 PC의 Tailscale 주소에서도 받으며, Tailscale 설정은 바꾸지 않습니다. 주소나 인증서를 고를 필요가 없습니다."),
      can: true,
    };
  }
  const direct = status.appDirect === true;
  const relay = status.appRelay === true;
  const tailnet = status.appTailnet === true;
  const facts = [
    direct
      ? t("settings.remoteLink.appDirectOn", "같은 네트워크에서 받는 중")
      : t("settings.remoteLink.appDirectOff", "같은 네트워크 주소 없음"),
    relay
      ? t("settings.remoteLink.appRelayOn", "중계 서버에 연결됨")
      : t("settings.remoteLink.appRelayOff", "중계 서버 연결 없음"),
  ];
  if (tailnet) {
    facts.push(t("settings.remoteLink.appTailnetOn", "이 PC의 Tailscale 주소에서 받는 중(이 PC와 같은 Tailscale 사용자의 기기만 등록)"));
  }
  if (!direct && !relay && !tailnet) {
    facts.push(t("settings.remoteLink.appNoRoad", "지금은 앱이 이 PC에 닿을 길이 없습니다. 이 PC를 폰과 같은 Wi-Fi에 연결하세요."));
  }
  return {
    state: direct || relay || tailnet ? "connected" : "unavailable",
    summary: t("settings.remoteLink.on", "켜짐"),
    words: facts.join(" · "),
    can: true,
  };
}

/* A TLS road needs no Tailscale. The relay's says what this PC can see —
 * TLS taken on 127.0.0.1 — and never that a phone gets through. */
function remoteLinkTlsRoad(status, mode) {
  if (status.enabled && status.listening && status.url) {
    const url = status.url;
    return {
      state: "connected",
      summary: t("settings.remoteLink.on", "켜짐"),
      words: mode === "relay"
        ? t("settings.remoteLink.relayOn", "127.0.0.1에서 TLS를 받고 있습니다 · {{url}}. 중계가 폰까지 이어지는지는 이 PC가 알 수 없습니다.", { url })
        : t("settings.remoteLink.lanOn", "같은 사설 네트워크의 폰만 들어옵니다 · {{url}}", { url }),
      can: true,
    };
  }
  return { state: "disconnected", summary: t("settings.remoteLink.off", "꺼짐"), words: "", can: true };
}

/* What tells two phones of one name apart: when each paired and the end of
 * the id this PC gave it. Both are the PC's own and stand apart from the
 * name, which the phone chose. */
function remoteLinkDeviceTag(device) {
  const paired = Number(device.pairedMs) > 0
    ? t("settings.remoteLink.pairedAt", "{{time}} 등록", {
      time: new Date(Number(device.pairedMs)).toLocaleString([], { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" }),
    })
    : null;
  const tail = t("settings.remoteLink.idTail", "ID 끝 {{tail}}", { tail: String(device.id ?? "").slice(-4) });
  return [paired, tail].filter(Boolean).join(" · ");
}

/* A phone of the installed app's book that waits to be let back in here
 * (`needsReapproval`): the PC could not confirm ZeroCode's last close. The
 * web's phones never wait so, and a flag on one draws nothing. */
function remoteLinkWaits(device) {
  return remoteLinkStatus?.mode === "app" && device.needsReapproval === true;
}

function remoteLinkRevokeButton(device) {
  return integrationActionButton(
    "btn--halt remote-link-revoke",
    t("settings.remoteLink.revoke", "철회"),
    remoteLinkBusy,
    () => void remoteLinkPress("phone_link_revoke", { id: device.id }, handNow()),
  );
}

/* While it waits no grant of its is said or offered: it comes back read-only,
 * that phone alone, by the person's press here after a question that tells
 * it apart from a phone of the same name — or it is revoked. */
function remoteLinkWaitingNode(row, device) {
  const summary = document.createElement("span");
  summary.className = "integration-site-summary";
  say(summary, () => [
    remoteLinkDeviceTag(device),
    t("settings.remoteLink.lastSeen", "{{when}} 접속", { when: remoteLinkAgo(device.lastSeenMs) }),
    t("settings.remoteLink.waiting", "다시 승인 대기"),
  ].join(" · "));
  const why = document.createElement("span");
  why.className = "integration-site-summary";
  say(why, () => t("settings.remoteLink.waitingWhy", "ZeroCode가 정상적으로 종료됐는지 확인하지 못해 이 폰의 연결을 멈췄습니다. 다시 승인하면 읽기 전용으로만 돌아옵니다."));
  const actions = document.createElement("div");
  actions.className = "integration-site-actions";
  const label = t("settings.remoteLink.reapprove", "다시 승인");
  actions.append(integrationActionButton("remote-link-reapprove", label, remoteLinkBusy, async () => {
    const started = handNow();
    if (await askConfirm({
      title: t("settings.remoteLink.reapproveTitle", "{{name}}의 연결을 읽기 전용으로 다시 승인할까요?", { name: device.name }),
      body: t("settings.remoteLink.reapproveBody", "이 폰은 읽기 전용으로만 다시 연결됩니다. 질문 답, 봇 승인, 작업 지시는 돌아오지 않으니 필요하면 따로 허용하세요. 내 폰이 맞을 때만 승인하세요."),
      detail: t("settings.remoteLink.reapproveWhich", "이 기기: {{tag}}", { tag: remoteLinkDeviceTag(device) }),
      confirm: label,
      deny: t("app.cancel", "취소"),
      cancel: false,
      initial: null,
    }) !== true) return;
    const hand = flowHand(started);
    void remoteLinkPress(
      "phone_link_set_device_can_answer",
      { id: device.id, canAnswer: false, reapprove: true },
      hand,
    );
  }), remoteLinkRevokeButton(device));
  row.append(summary, why, actions);
  return row;
}

// These grants last only for this device and this run. Older PCs that
// supplied neither field keep their original controls.
function remoteLinkAccessButton(device, access, on, enable, disable, description) {
  const label = on ? disable : enable;
  return integrationActionButton(`remote-link-${access}`, label, remoteLinkBusy, async () => {
    const started = handNow();
    if (!on && await askConfirm({
      title: label,
      body: description,
      detail: t("settings.remoteLink.instructWhich", "이 기기: {{tag}}", { tag: remoteLinkDeviceTag(device) }),
      confirm: label,
      deny: t("app.cancel", "취소"),
      cancel: false,
      initial: null,
    }) !== true) return;
    const hand = on ? started : flowHand(started);
    void remoteLinkPress("phone_link_set_device_access", { id: device.id, access, allowed: !on }, hand);
  });
}

function remoteLinkTaskOpened({ term, agent, worktree, started }) {
  if (started) {
    void openWirePage(agent, worktree, { attached: started });
  } else {
    noteFirstAsk(term);
    mountTermTab(term, { agent: agentName(agent), worktree }, { focus: false, placement: "tab" });
  }
  void refreshWorktrees();
}

function remoteLinkDeviceNode(device) {
  const instructs = device.canInstruct === true;
  const row = document.createElement("div");
  row.className = "integration-site";
  row.dataset.deviceId = device.id;
  row.setAttribute("role", "listitem");
  const name = document.createElement("span");
  name.className = "integration-site-pick";
  say(name, () => device.name);
  row.appendChild(name);
  if (remoteLinkWaits(device)) return remoteLinkWaitingNode(row, device);
  const summary = document.createElement("span");
  summary.className = "integration-site-summary";
  say(summary, () => [
    remoteLinkDeviceTag(device),
    t("settings.remoteLink.lastSeen", "{{when}} 접속", { when: remoteLinkAgo(device.lastSeenMs) }),
    device.push
      ? t("settings.remoteLink.pushOn", "알림 켜짐")
      : t("settings.remoteLink.pushOff", "알림 꺼짐"),
    device.canAnswer
      ? t("settings.remoteLink.canAnswerOn", "질문 답 허용")
      : t("settings.remoteLink.canAnswerOff", "질문 답 안 함"),
    // A bot's approval is a grant only an answering phone can hold.
    ...(device.canAnswer
      ? [device.canApproveBots
        ? t("settings.remoteLink.canApproveBotsOn", "봇 1회 승인 허용")
        : t("settings.remoteLink.canApproveBotsOff", "봇 승인 안 함")]
      : []),
    instructs
      ? t("settings.remoteLink.canInstructOn", "작업 지시 허용(이번 실행만)")
      : t("settings.remoteLink.canInstructOff", "작업 지시 안 함"),
    ...(device.canStart ? device.parents ?? [] : []),
  ].join(" · "));
  row.appendChild(summary);
  const actions = document.createElement("div");
  actions.className = "integration-site-actions";
  if (typeof device.canReview === "boolean") {
    actions.appendChild(remoteLinkAccessButton(device, "review", device.canReview,
      t("settings.remoteLink.allowReview", "작업 내역 허용"),
      t("settings.remoteLink.stopReview", "작업 내역 끄기"),
      t("settings.remoteLink.reviewBody", "이번 실행 동안 이 창과 공유를 켠 Orca의 작업 제목, 대화, 도구 실행 결과와 코드 변경을 이 폰에 보여 줍니다. 민감한 프로젝트 내용이 포함될 수 있습니다. 작업 지시는 별도로 허용합니다.")));
  }
  if (typeof device.canAssist === "boolean") {
    actions.appendChild(remoteLinkAccessButton(device, "assistant", device.canAssist,
      t("settings.remoteLink.allowAssistant", "개인 비서 허용"),
      t("settings.remoteLink.stopAssistant", "개인 비서 끄기"),
      t("settings.remoteLink.assistantBody", "이번 실행 동안 이 폰이 PC의 AI 계정으로 별도 대화를 열 수 있습니다. 확인해서 보낸 음성 인식문과 요청이 선택한 AI에 전달되며 사용량이 차감될 수 있습니다. 폰의 기기 권한은 따로 확인합니다.")));
  }
  if (typeof device.canCall === "boolean") {
    actions.appendChild(remoteLinkAccessButton(device, "call", device.canCall,
      t("settings.remoteLink.allowCall", "AI 전화 1회 허용"),
      t("settings.remoteLink.stopCall", "AI 전화 허용 취소"),
      t("settings.remoteLink.callBody", "이 폰에서 확인한 번호와 용건을 OpenClaw 통화 서비스에 전달합니다. 설정한 실시간 AI가 상대방과 대화합니다. 통신사 요금과 AI 사용료가 발생할 수 있습니다. 발신 시도 한 번에만 적용됩니다.")));
  }
  actions.appendChild(integrationActionButton(
    "remote-link-can-answer",
    device.canAnswer
      ? t("settings.remoteLink.disallowAnswer", "질문 답 끄기")
      : t("settings.remoteLink.allowAnswer", "질문 답 허용"),
    remoteLinkBusy,
    () => void remoteLinkPress(
      "phone_link_set_device_can_answer",
      { id: device.id, canAnswer: !device.canAnswer },
      handNow(),
    ),
  ));
  if (device.canAnswer) {
    actions.appendChild(integrationActionButton(
      "remote-link-can-approve-bots",
      device.canApproveBots
        ? t("settings.remoteLink.disallowBotApproval", "봇 승인 끄기")
        : t("settings.remoteLink.allowBotApproval", "봇 1회 승인 허용"),
      remoteLinkBusy,
      () => void remoteLinkPress(
        "phone_link_set_device_can_answer",
        { id: device.id, canAnswer: true, canApproveBots: !device.canApproveBots },
        handNow(),
      ),
    ));
  }
  const grant = instructs
    ? t("settings.remoteLink.disallowInstruct", "작업 지시 끄기")
    : t("settings.remoteLink.allowInstruct", "작업 지시 허용");
  actions.appendChild(integrationActionButton("remote-link-can-instruct", grant, remoteLinkBusy, async () => {
    const started = handNow();
    if (!instructs && await askConfirm({
      title: t("settings.remoteLink.instructTitle", "{{name}}에 작업 지시를 허용할까요?", { name: device.name }),
      body: t("settings.remoteLink.instructBody", "이 폰이 에이전트에게 작업을 지시하고 이 PC의 Computer Use를 모두 멈출 수 있습니다. 화면 공유와 민감한 확인은 이 PC에서만 합니다. 답·봇 승인과 별개이며 ZeroCode를 다시 시작하면 꺼집니다."),
      detail: t("settings.remoteLink.instructWhich", "이 기기: {{tag}}", { tag: remoteLinkDeviceTag(device) }),
      confirm: grant,
      deny: t("app.cancel", "취소"),
      cancel: false,
      initial: null,
    }) !== true) return;
    const hand = instructs ? started : flowHand(started);
    void remoteLinkPress("phone_link_set_device_can_instruct", { id: device.id, canInstruct: !instructs }, hand);
  }));
  if (instructs && typeof device.canStart === "boolean") {
    actions.appendChild(remoteLinkAccessButton(device, "start", device.canStart,
      t("settings.remoteLink.allowStart", "새 작업 허용"),
      t("settings.remoteLink.stopStart", "새 작업 끄기"),
      t("settings.remoteLink.startBody", "이번 실행 동안 이 폰이 열린 프로젝트와 여기서 추가한 폴더 안에서 하위 폴더를 보고 만들며 PC의 에이전트를 실행할 수 있습니다. 에이전트는 PC에 설정된 권한을 사용하며 사용료가 발생할 수 있습니다.")));
    if (device.canStart) {
      const parent = (clear, label) => integrationActionButton(
        clear ? "remote-link-clear" : "remote-link-parent", label, remoteLinkBusy,
        () => void remoteLinkPress("phone_link_choose_parent", { id: device.id, clear }, handNow()));
      actions.appendChild(parent(false, t("settings.remoteLink.addParent", "상위 폴더 허용")));
      if (device.parents?.length) actions.appendChild(parent(true,
        t("settings.remoteLink.clearParents", "추가 폴더 허용 취소")));
    }
  }
  actions.appendChild(remoteLinkRevokeButton(device));
  row.appendChild(actions);
  return row;
}

function paintRemoteLinkCode() {
  clearTimeout(remoteLinkCodeTimer);
  remoteLinkCodeTimer = null;
  if (remoteLinkCode && !(remoteLinkCode.expiresMs > Date.now())) remoteLinkCode = null;
  const pair = el("remote-link-pair");
  const live = remoteLinkCode && remoteLinkStatus?.listening;
  pair.hidden = !live;
  const qr = el("remote-link-qr");
  // The app reads its code from the QR alone: the tile is drawn large enough
  // for a camera to take a long one, and the code is never written beside it.
  const app = remoteLinkStatus?.mode === "app";
  pair.classList.toggle("remote-link-pair--app", app);
  say(el("remote-link-qr-label"), () => (app
    ? t("settings.remoteLink.scanApp", "폰에서 모바일 앱을 열고 앱의 스캐너로 이 QR을 찍으세요. 폰의 기본 카메라 앱으로는 연결되지 않습니다.")
    : t("settings.remoteLink.scan", "폰 카메라로 QR을 찍으세요")));
  if (!live) {
    qr.replaceChildren();
    qr.style.removeProperty("--qr-side");
    say(el("remote-link-code"), () => "");
    say(el("remote-link-expires"), () => "");
    return;
  }
  const drawn = new DOMParser().parseFromString(remoteLinkCode.qrSvg, "image/svg+xml").documentElement;
  if (drawn?.nodeName === "svg") {
    drawn.setAttribute("aria-hidden", "true");
    drawn.setAttribute("focusable", "false");
    qr.replaceChildren(document.importNode(drawn, true));
  }
  fitRemoteLinkQr();
  // Held here, not read back later: a language change re-asks these words
  // after the code may have gone.
  const { code, expiresMs } = remoteLinkCode;
  say(el("remote-link-code"), () => (app ? "" : code));
  say(el("remote-link-expires"), () => t("settings.remoteLink.expires", "{{time}}까지", {
    time: new Date(expiresMs).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" }),
  }));
  // The code goes when its own clock runs out, whether or not anything is read.
  remoteLinkCodeTimer = setTimeout(paintRemoteLinkCode, Math.max(0, expiresMs - Date.now()));
}

/* The native side draws a QR as the qrcode crate does: one square path a dark
 * module, the first at the corner of a quiet zone four modules wide. Its side
 * gives the modules across; a drawing of another shape gives none. */
function remoteLinkQrModules(svg) {
  const side = svg.viewBox.baseVal?.width ?? 0;
  const first = /^M(\d+) (\d+)h(\d+)v\3(?!\d)/.exec(svg.querySelector("path[fill='currentColor']")?.getAttribute("d") ?? "");
  if (!first) return 0;
  const [left, top, unit] = first.slice(1).map(Number);
  return unit > 0 && left === 4 * unit && top === 4 * unit && side % unit === 0 ? side / unit : 0;
}

/* A camera reads the app's long QR when its modules share one width: it is
 * drawn at the most whole device pixels a module its tile holds. Stretched
 * to fill the tile, rounding gives its modules two widths, and some sizes
 * then read as no code at all. */
function fitRemoteLinkQr() {
  const qr = el("remote-link-qr");
  const svg = qr.querySelector("svg");
  const modules = svg && el("remote-link-pair").classList.contains("remote-link-pair--app") ? remoteLinkQrModules(svg) : 0;
  const style = getComputedStyle(qr);
  const room = qr.clientWidth - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight);
  const scale = window.devicePixelRatio || 1;
  const perModule = modules ? Math.floor((room * scale) / modules) : 0;
  if (perModule > 0) qr.style.setProperty("--qr-side", `${(perModule * modules) / scale}px`);
  else qr.style.removeProperty("--qr-side");
}

/* What a status read says of the code on screen: the native side names the
 * one code standing (`codeExpiresMs`). A read asked for before this code
 * arrived predates it and says nothing about it. */
function settleRemoteLinkCode(status, read) {
  if (!remoteLinkCode) return;
  if (!status?.listening
    || (read > remoteLinkCode.read && status.codeExpiresMs !== remoteLinkCode.expiresMs)) {
    remoteLinkCode = null;
  }
}

function paintRemoteLink() {
  const status = remoteLinkStatus;
  const summary = el("remote-link-summary");
  const mode = remoteLinkModeOf(status);
  const tls = mode !== "tailscale";
  // The app road is a TLS road the person writes nothing for.
  const app = mode === "app";
  const typed = mode === "lan" || mode === "relay";
  const unknown = mode === "unknown";
  const road = !status ? null
    : unknown ? remoteLinkUnknownRoad(status)
      : app ? remoteLinkAppRoad(status)
        : tls ? remoteLinkTlsRoad(status, mode) : remoteLinkRoad(status);
  const on = status?.enabled === true;
  el("remote-link-mark").textContent = unknown ? "?" : app ? "APP" : tls ? (mode === "lan" ? "LAN" : "TLS") : "TS";
  say(el("remote-link-road-title"), () => (tls ? remoteLinkModeName(mode) : "Tailscale Serve"));
  // One road at a time: picked while the link is off, held while it is on.
  for (const radio of document.querySelectorAll("input[name='remote-link-mode']")) {
    radio.checked = radio.value === mode;
    radio.disabled = remoteLinkBusy || !status || on;
  }
  el("remote-link-mode-locked").hidden = !on;
  el("remote-link-tls").hidden = !typed || on;
  say(el("remote-link-fields-hint"), () => (mode === "relay"
    ? t("settings.remoteLink.relayFields", "HTTPS 주소는 중계가 쓰는 https://이름[:포트], 받을 주소는 127.0.0.1:포트(1024 이상)입니다. 그 이름의 DNS와 이 포트로 넘겨주는 TCP 중계(frpc 등)는 직접 준비해 둡니다.")
    : t("settings.remoteLink.lanFields", "HTTPS 주소는 https://이름:포트 또는 https://사설 IPv4:포트, 받을 주소는 이 PC의 사설 IPv4와 같은 포트(1024 이상)입니다.")));
  el("remote-link-cert-hint").hidden = tls;
  el("remote-link-phones-hint").hidden = tls;
  el("remote-link-phones-hint-tls").hidden = !typed;
  el("remote-link-phones-hint-app").hidden = !app;
  if (remoteLinkBusy && !status) {
    summary.dataset.state = "checking";
    say(summary, () => t("settings.integrations.checking", "확인 중…"));
  } else if (road) {
    summary.dataset.state = road.state;
    say(summary, () => road.summary);
  } else {
    // No status in hand says neither on nor off.
    summary.dataset.state = "unchecked";
    say(summary, () => t("settings.integrations.unchecked", "확인 전"));
  }
  say(el("remote-link-road-desc"), () => road?.words ?? "");
  // A TLS road says its own problems, never Tailscale's.
  const listed = tls && !REMOTE_LINK_TLS_REFUSALS.has(status?.problem) ? null : status?.problem;
  const problem = remoteLinkError ?? (app ? remoteLinkAppProblemWords(listed) : remoteLinkProblemWords(listed, status));
  const error = el("remote-link-error");
  error.hidden = !problem;
  if (problem) say(error, () => problem);
  const toggle = el("remote-link-toggle");
  say(toggle, () => (on
    ? t("settings.remoteLink.turnOff", "끄기")
    : t("settings.remoteLink.turnOn", "켜기")));
  toggle.classList.toggle("btn--primary", !on);
  // A TLS road turns on with both addresses written; the native side judges them.
  const written = ["remote-link-origin", "remote-link-bind"].every((id) => el(id).value.trim() !== "");
  toggle.disabled = remoteLinkBusy || !road?.can || (typed && !on && !written);
  el("remote-link-refresh").disabled = remoteLinkBusy;
  const devices = status?.devices ?? [];
  el("remote-link-devices").replaceChildren(...devices.map(remoteLinkDeviceNode));
  el("remote-link-empty").hidden = devices.length > 0;
  // A road this pane does not know offers no code: it could not say how to use one.
  el("remote-link-new-code").disabled = remoteLinkBusy || unknown || !(status?.listening && status?.url);
  // The app takes no web notification.
  el("remote-link-test").hidden = app;
  el("remote-link-test").disabled = remoteLinkBusy || !status?.pushReady
    || !devices.some((device) => device.push);
  const tested = el("remote-link-test-result");
  const counts = remoteLinkTested;
  tested.hidden = !counts || app;
  if (counts) {
    say(tested, () => t("settings.remoteLink.testResult", "보냄 {{sent}} · 실패 {{failed}}", counts));
  }
  paintRemoteLinkCode();
  paintRemoteLinkAsk();
}


/* `hand` is the press's own (shell-boot.js `handNow`), taken where the press
 * is answered: these five commands are the person's alone. */
async function remoteLinkPress(command, args, hand, turningOff = false) {
  if (remoteLinkBusy) return;
  remoteLinkBusy = true;
  remoteLinkError = null;
  paintRemoteLink();
  const read = ++remoteLinkReads;
  try {
    remoteLinkStatus = await invoke(command, args, { hand });
    settleRemoteLinkCode(remoteLinkStatus, read);
  } catch (error) {
    const code = typeof error === "string" ? error : error?.message;
    const words = args?.mode === "app" ? remoteLinkAppProblemWords : remoteLinkProblemWords;
    const unsaved = typeof code === "string" && code.startsWith("phone_link_book_unsaved:");
    if (unsaved) {
      // The off, or a change in a phone's trust, was not confirmed written
      // down (app.rs `UNSAVED`): the pane reads the link as it stands now,
      // never sends the press twice, and says what to check in its own words.
      // A status it cannot read says neither on nor off.
      const after = ++remoteLinkReads;
      try {
        remoteLinkStatus = await invoke("phone_link_status");
      } catch {
        remoteLinkStatus = null;
      }
      settleRemoteLinkCode(remoteLinkStatus, after);
      remoteLinkError = turningOff
        ? t("settings.remoteLink.offUnsaved", "이 PC가 모바일 앱 연결을 끈 것을 기록하지 못했습니다. 디스크와 OS 자격증명 저장소에 쓸 수 있는지 확인한 뒤, 연결을 다시 켰다가 끄세요.")
        : t("settings.remoteLink.trustUnsaved", "이 변경을 저장했는지 확인하지 못했습니다. ZeroCode를 다시 시작하면 이전 권한이 남을 수 있으니, 디스크와 OS 자격증명 저장소에 쓸 수 있는지 확인한 뒤 다시 적용하세요.");
    } else {
      remoteLinkError = REMOTE_LINK_TLS_REFUSALS.has(code) ? words(code) : String(error);
    }
  }
  remoteLinkBusy = false;
  paintRemoteLink();
}

async function remoteLinkRead() {
  if (remoteLinkBusy) return;
  remoteLinkBusy = true;
  remoteLinkError = null;
  paintRemoteLink();
  const read = ++remoteLinkReads;
  try {
    remoteLinkStatus = await invoke("phone_link_status");
    settleRemoteLinkCode(remoteLinkStatus, read);
  } catch (error) {
    remoteLinkError = String(error);
  }
  remoteLinkBusy = false;
  paintRemoteLink();
}

el("remote-link-refresh").addEventListener("click", () => void remoteLinkRead());

/* A phone paired (phone_link.rs `PAIRED_EVENT`). Anything on this machine can
 * reach the listener from loopback, so the person is the one who knows the
 * phone is theirs: the window says its name and time until they look. */
function remoteLinkPaired(payload) {
  // A phone pairs by spending the one code standing.
  remoteLinkCode = null;
  paintRemoteLinkCode();
  const name = String(payload?.name ?? "");
  const at = Number(payload?.atMs) || Date.now();
  const time = new Date(at).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  // Sticky: it goes when the person opens the device list from it.
  const note = toast(t("settings.remoteLink.paired", "새 폰이 연결됐습니다: {{name}} · {{time}}", { name, time }), "", {
    sticky: true,
    action: {
      label: t("settings.remoteLink.pairedOpen", "기기 보기"),
      run: () => {
        closing(note, () => note.remove());
        setSettingsOpen(true, "remote-link");
        el("remote-link-phones-title")?.closest(".integration-provider")?.scrollIntoView({ block: "center" });
        el("remote-link-new-code")?.focus({ preventScroll: true });
      },
    },
  });
  if (settingsPane === "permissions" && !settingsView.hidden) void remoteLinkRead();
}
// The tile's width follows the pane's, and its QR is fitted again to each.
new ResizeObserver(fitRemoteLinkQr).observe(el("remote-link-qr"));
el("remote-link-toggle").addEventListener("click", () => {
  const mode = remoteLinkModeOf(remoteLinkStatus);
  if (remoteLinkStatus?.enabled || mode === "tailscale") {
    const turningOff = Boolean(remoteLinkStatus?.enabled);
    void remoteLinkPress(turningOff ? "phone_link_disable" : "phone_link_enable", {}, handNow(), turningOff);
    return;
  }
  if (mode === "unknown") return;
  // The certificate is picked in the native panel this opens, never typed
  // here; the app road's is this PC's own, and it takes no address at all.
  const app = mode === "app";
  void remoteLinkPress("phone_link_enable_tls", {
    mode,
    origin: app ? "" : el("remote-link-origin").value.trim(),
    bind: app ? "" : el("remote-link-bind").value.trim(),
  }, handNow());
});
el("remote-link-mode").addEventListener("change", (event) => {
  if (remoteLinkStatus?.enabled || event.target.name !== "remote-link-mode") return;
  remoteLinkMode = event.target.value;
  remoteLinkError = null;
  paintRemoteLink();
});
for (const id of ["remote-link-origin", "remote-link-bind"]) el(id).addEventListener("input", paintRemoteLink);
// The sidebar opens the same pairing controls. Never replace another
// window's active code or turn on a listener as a side effect of navigation.
async function remoteLinkShortcut(hand) {
  const here = () => !settingsView.hidden && settingsPane === "permissions" && settingsSection === "remote-link";
  if (!here() || remoteLinkBusy) return;
  const status = remoteLinkStatus;
  if (status && !status.enabled) {
    remoteLinkMode = "app";
    paintRemoteLink();
  }
  const next = el("remote-link-new-code");
  if (hand === "person" && status?.mode === "app" && !next.disabled &&
      !remoteLinkCode && !remoteLinkAsk && !remoteLinkError && !(status.codeExpiresMs > Date.now())) {
    await makeRemoteLinkCode(hand);
  }
  if (!here()) return;
  const target = !next.disabled ? next : el("remote-link-toggle");
  const tile = el("remote-link-pair");
  (tile.hidden ? target : tile).scrollIntoView({ block: "center" });
  (target.disabled ? el("remote-link-refresh") : target).focus({ preventScroll: true });
}

el("remote-link-new-code").addEventListener("click", () => void makeRemoteLinkCode(handNow()));
async function makeRemoteLinkCode(hand) {
  if (remoteLinkBusy) return;
  remoteLinkBusy = true;
  remoteLinkError = null;
  paintRemoteLink();
  try {
    const made = await invoke("phone_link_new_code", {}, { hand });
    // The app's code rides its QR alone, so the pane keeps no copy of it.
    remoteLinkCode = remoteLinkStatus?.mode === "app"
      ? { expiresMs: made.expiresMs, qrSvg: made.qrSvg, read: remoteLinkReads }
      : { ...made, read: remoteLinkReads };
  } catch (error) {
    remoteLinkCode = null;
    remoteLinkError = String(error);
  }
  remoteLinkBusy = false;
  paintRemoteLink();
}
el("remote-link-test").addEventListener("click", async () => {
  if (remoteLinkBusy) return;
  remoteLinkBusy = true;
  remoteLinkTested = null;
  paintRemoteLink();
  try {
    const sent = await invoke("phone_link_test_push", {}, { hand: handNow() });
    remoteLinkTested = {
      sent: sent?.sent ?? 0,
      failed: (sent?.failed ?? 0) + (sent?.gone ?? 0),
    };
  } catch (error) {
    remoteLinkError = String(error);
  }
  remoteLinkBusy = false;
  await remoteLinkRead();
});

/* ---- a phone asking to pair on a TLS road ------------------------------
 *
 * The native side sends `phone-link:pair-request` {id, name, mode, matchCode}
 * once a phone hands over a valid code, and `phone-link:pair-closed` {id} when
 * the question ends — answered, its 60 seconds gone, or withdrawn. One stands
 * at a time. Its card is drawn anew for each request, so a press meant for one
 * request never answers the next, and the answer is the press's own hand.
 * `matchCode` is the six digits the asking phone shows on its own screen: the
 * card sets them apart from the name the phone chose, and a request without
 * them can only be refused. */
function remoteLinkAskWords(ask) {
  if (ask.mode === "app") {
    return t("settings.remoteLink.askWordsApp", "{{name}} 폰이 모바일 앱으로 연결하려고 합니다. 내 폰이 맞을 때만 허용하세요.", { name: ask.name });
  }
  return t("settings.remoteLink.askWords", "{{name}} 폰이 {{road}}로 연결하려고 합니다. 내 폰이 맞을 때만 허용하세요.", {
    name: ask.name,
    road: remoteLinkModeName(ask.mode),
  });
}

function remoteLinkAsked(payload) {
  remoteLinkDropAsk();
  const match = typeof payload?.matchCode === "string" && /^[0-9]{6}$/.test(payload.matchCode) ? payload.matchCode : "";
  const ask = { id: String(payload?.id ?? ""), name: String(payload?.name ?? ""), mode: payload?.mode, match, note: null };
  remoteLinkAsk = ask;
  ask.note = toast(remoteLinkAskWords(ask), "", {
    sticky: true,
    action: {
      label: t("settings.remoteLink.pairedOpen", "기기 보기"),
      run: () => {
        const note = ask.note;
        ask.note = null;
        closing(note, () => note.remove());
        setSettingsOpen(true, "remote-link");
        el("remote-link-asks").scrollIntoView({ block: "center" });
      },
    },
  });
  paintRemoteLinkAsk();
}

function remoteLinkClosed(payload) {
  if (remoteLinkAsk?.id === String(payload?.id ?? "")) remoteLinkDropAsk();
}

function remoteLinkDropAsk() {
  const note = remoteLinkAsk?.note;
  if (note) closing(note, () => note.remove());
  remoteLinkAsk = null;
  paintRemoteLinkAsk();
}

function paintRemoteLinkAsk() {
  const box = el("remote-link-asks");
  const ask = remoteLinkAsk;
  box.hidden = !ask;
  if (!ask) {
    box.replaceChildren();
    return;
  }
  if (box.firstElementChild?.dataset.askId === ask.id) return;
  const row = document.createElement("div");
  row.className = "integration-site remote-link-ask";
  row.dataset.askId = ask.id;
  row.setAttribute("role", "listitem");
  const words = document.createElement("span");
  words.className = "integration-site-pick";
  say(words, () => remoteLinkAskWords(ask));
  // The number in a block of its own, under a label of the PC's own: the
  // phone's name never shares a line with it.
  const match = document.createElement("div");
  match.className = "remote-link-pair-text remote-link-ask-match";
  const label = document.createElement("p");
  label.className = "remote-link-pair-label";
  match.append(label);
  if (ask.match) {
    const caption = document.createElement("span");
    say(caption, () => t("settings.remoteLink.askMatch", "확인 번호"));
    const digits = document.createElement("code");
    digits.className = "remote-link-code remote-link-ask-number";
    digits.textContent = ask.match;
    label.append(caption, " ", digits);
    const rule = document.createElement("span");
    rule.className = "integration-site-summary";
    say(rule, () => t("settings.remoteLink.askMatchHint", "폰 화면에도 이 번호가 똑같이 보일 때만 허용하세요. 다르면 거부하세요."));
    match.append(rule);
  } else {
    say(label, () => t("settings.remoteLink.askNoMatch", "이 요청에는 확인 번호가 없어 내 폰인지 맞춰 볼 수 없습니다. 거부하세요."));
  }
  const hint = document.createElement("span");
  hint.className = "integration-site-summary";
  say(hint, () => t("settings.remoteLink.askHint", "60초 안에 아무도 답하지 않으면 연결하지 않습니다."));
  const actions = document.createElement("div");
  actions.className = "integration-site-actions";
  const answer = (allow) => {
    const button = document.createElement("button");
    button.type = "button";
    button.className = allow ? "btn btn--primary remote-link-ask-allow" : "btn btn--halt remote-link-ask-deny";
    say(button, () => (allow ? t("perm.allow", "허용") : t("perm.deny", "거부")));
    button.addEventListener("click", () => void remoteLinkAnswer(ask.id, allow, handNow()));
    return button;
  };
  actions.append(answer(false));
  if (ask.match) actions.append(answer(true));
  row.append(words, match, hint, actions);
  box.replaceChildren(row);
}

async function remoteLinkAnswer(id, allow, hand) {
  if (remoteLinkAsk?.id !== id || (allow && !remoteLinkAsk.match)) return;
  remoteLinkDropAsk();
  let refused = null;
  try {
    await invoke("phone_link_confirm_pairing", { id, allow }, { hand });
  } catch (error) {
    refused = String(error);
  }
  await remoteLinkRead();
  if (refused !== null) {
    remoteLinkError = refused;
    paintRemoteLink();
  }
}
