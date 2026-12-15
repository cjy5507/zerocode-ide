/* ---- Remote link (phone, stage 1) -----------------------------------------
 *
 * The native side owns every decision — Tailscale's state, which HTTPS port,
 * whether Funnel or the hook bridge refuse the link, the pairing code and its
 * QR. This pane draws what `phone_link_status` answers and sends five
 * presses: on/off, a new code, revoke, and a test notice.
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
    default:
      return problem ? String(problem) : null;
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
  const summary = document.createElement("span");
  summary.className = "integration-site-summary";
  say(summary, () => [
    t("settings.remoteLink.lastSeen", "{{when}} 접속", { when: remoteLinkAgo(device.lastSeenMs) }),
    device.push
      ? t("settings.remoteLink.pushOn", "알림 켜짐")
      : t("settings.remoteLink.pushOff", "알림 꺼짐"),
    device.canAnswer
      ? t("settings.remoteLink.canAnswerOn", "질문 답 허용")
      : t("settings.remoteLink.canAnswerOff", "읽기 전용"),
    // A bot's approval is a grant only an answering phone can hold.
    ...(device.canAnswer
      ? [device.canApproveBots
        ? t("settings.remoteLink.canApproveBotsOn", "봇 1회 승인 허용")
        : t("settings.remoteLink.canApproveBotsOff", "봇 승인 안 함")]
      : []),
    instructs
      ? t("settings.remoteLink.canInstructOn", "작업 지시 허용(이번 실행만)")
      : t("settings.remoteLink.canInstructOff", "작업 지시 안 함"),
  ].join(" · "));
  row.appendChild(summary);
  const actions = document.createElement("div");
  actions.className = "integration-site-actions";
  actions.appendChild(integrationActionButton(
    "remote-link-can-answer",
    device.canAnswer
      ? t("settings.remoteLink.disallowAnswer", "읽기 전용으로")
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
      confirm: grant,
      deny: t("app.cancel", "취소"),
      initial: null,
    }) !== true) return;
    void remoteLinkPress("phone_link_set_device_can_instruct", { id: device.id, canInstruct: !instructs },
      instructs ? started : flowHand(started));
  }));
  actions.appendChild(integrationActionButton(
    "btn--halt remote-link-revoke",
    t("settings.remoteLink.revoke", "철회"),
    remoteLinkBusy,
    () => void remoteLinkPress("phone_link_revoke", { id: device.id }, handNow()),
  ));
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
  if (!live) {
    qr.replaceChildren();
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
  // Held here, not read back later: a language change re-asks these words
  // after the code may have gone.
  const { code, expiresMs } = remoteLinkCode;
  say(el("remote-link-code"), () => code);
  say(el("remote-link-expires"), () => t("settings.remoteLink.expires", "{{time}}까지", {
    time: new Date(expiresMs).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" }),
  }));
  // The code goes when its own clock runs out, whether or not anything is read.
  remoteLinkCodeTimer = setTimeout(paintRemoteLinkCode, Math.max(0, expiresMs - Date.now()));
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
  const road = status ? remoteLinkRoad(status) : null;
  if (remoteLinkBusy && !status) {
    summary.dataset.state = "checking";
    say(summary, () => t("settings.integrations.checking", "확인 중…"));
  } else if (road) {
    summary.dataset.state = road.state;
    say(summary, () => road.summary);
  }
  say(el("remote-link-road-desc"), () => road?.words ?? "");
  const problem = remoteLinkError ?? remoteLinkProblemWords(status?.problem, status);
  const error = el("remote-link-error");
  error.hidden = !problem;
  if (problem) say(error, () => problem);
  const toggle = el("remote-link-toggle");
  const on = status?.enabled === true;
  say(toggle, () => (on
    ? t("settings.remoteLink.turnOff", "끄기")
    : t("settings.remoteLink.turnOn", "켜기")));
  toggle.classList.toggle("btn--primary", !on);
  toggle.disabled = remoteLinkBusy || !road?.can;
  el("remote-link-refresh").disabled = remoteLinkBusy;
  const devices = status?.devices ?? [];
  el("remote-link-devices").replaceChildren(...devices.map(remoteLinkDeviceNode));
  el("remote-link-empty").hidden = devices.length > 0;
  el("remote-link-new-code").disabled = remoteLinkBusy || !(status?.listening && status?.url);
  el("remote-link-test").disabled = remoteLinkBusy || !status?.pushReady
    || !devices.some((device) => device.push);
  const tested = el("remote-link-test-result");
  const counts = remoteLinkTested;
  tested.hidden = !counts;
  if (counts) {
    say(tested, () => t("settings.remoteLink.testResult", "보냄 {{sent}} · 실패 {{failed}}", counts));
  }
  paintRemoteLinkCode();
}

/* `hand` is the press's own (shell-boot.js `handNow`), taken where the press
 * is answered: these five commands are the person's alone. */
async function remoteLinkPress(command, args, hand) {
  if (remoteLinkBusy) return;
  remoteLinkBusy = true;
  remoteLinkError = null;
  paintRemoteLink();
  const read = ++remoteLinkReads;
  try {
    remoteLinkStatus = await invoke(command, args, { hand });
    settleRemoteLinkCode(remoteLinkStatus, read);
  } catch (error) {
    remoteLinkError = String(error);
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
  if (settingsPane === "ssh" && !settingsView.hidden) void remoteLinkRead();
}
el("remote-link-toggle").addEventListener("click", () => void remoteLinkPress(
  remoteLinkStatus?.enabled ? "phone_link_disable" : "phone_link_enable",
  {},
  handNow(),
));
el("remote-link-new-code").addEventListener("click", async () => {
  if (remoteLinkBusy) return;
  remoteLinkBusy = true;
  remoteLinkError = null;
  paintRemoteLink();
  try {
    const made = await invoke("phone_link_new_code", {}, { hand: handNow() });
    remoteLinkCode = { ...made, read: remoteLinkReads };
  } catch (error) {
    remoteLinkCode = null;
    remoteLinkError = String(error);
  }
  remoteLinkBusy = false;
  paintRemoteLink();
});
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
