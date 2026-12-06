/* ---- 기기 프레임 맞춤(1-g45) ----
 *
 * CSS에 맡길 수 없는 자리다: 베젤은 가운데 정렬된 flex 상자라 제 높이가
 * 내용으로 정해지고(indefinite), 그 안의 화면이 든 max-height:100%는
 * 명세대로 무시된다 — 화면이 제 원본 픽셀(1080×2400)로 서던 실기기 버그
 * 두 건(Android·iOS)의 전부. 그래서 Orca처럼 판을 재서 픽셀로 말한다
 * (fitDeviceFrameToPane 실측 이식). */

function clampBetween(value, low, high) {
  return Math.min(high, Math.max(low, value));
}

/* 이름이 말하면 이름을 믿고(iPad·iPhone·tablet), 모르는 이름은 화면의
 * 비율로 가른다 — 정사각에 가까우면(0.62~1.62) 태블릿이다. */
function resolveEmulatorFrameKind(deviceName, aspectRatio) {
  if (/ipad|tablet/i.test(deviceName ?? "")) return "tablet";
  if (/iphone/i.test(deviceName ?? "")) return "phone";
  return aspectRatio > 0.62 && aspectRatio < 1.62 ? "tablet" : "phone";
}

/* 첫 그림이 오기 전의 화면꼴. 기기가 제 크기를 말하기 전에도 껍데기는 서야
 * 하므로 — 서지 않으면 사람은 베젤 없는 빈 사각형을 본다 — 꼴마다 하나씩
 * 둔다. 원본은 꼴을 가리지 않고 9:19 하나로 세우지만(`emulator-device-frame-
 * layout.ts:64-65`의 `?? 9 / ?? 19`), 그 값은 아이패드 판을 폰 모양으로 세운다.
 * 첫 그림이 오는 순간 진짜 비율이 이 값을 대체하고, 그때 껍데기는 자리를
 * 지킨 채 비율만 바뀐다. */
const EMULATOR_FALLBACK_ASPECT = Object.freeze({ phone: 9 / 19, tablet: 3 / 4 });

/* 폰 옆구리의 하드웨어 버튼이 앉는 자리 — `top`은 껍데기 높이에 대한 비율,
 * 길이는 그 높이에 비례하되(`ratio`) 제 띠 안에 죈다(`min`/`max`).
 *
 * 값은 실측된 것이고 원본과 일치하므로 한 자도 바꾸지 않는다. 여기로 옮긴
 * 이유는 둘이다: 여덟 개의 무명 숫자가 이름을 얻고, 이 표가 레이아웃마다
 * 새로 태어나지 않는다 — 분할을 끄는 동안 초당 예순 개가 만들어지던 자리다. */
const EMULATOR_SIDE_KEY_SEATS = Object.freeze({
  action: Object.freeze({ top: 0.16, ratio: 0.04, min: 18, max: 34 }),
  "volume-up": Object.freeze({ top: 0.24, ratio: 0.08, min: 34, max: 64 }),
  "volume-down": Object.freeze({ top: 0.33, ratio: 0.08, min: 34, max: 64 }),
  power: Object.freeze({ top: 0.24, ratio: 0.095, min: 42, max: 76 }),
});

/* 기기가 설 수 있는 자리 — 판의 사각형에서 그 판이 입은 여백을 뺀 것.
 *
 * 여백의 값을 여기 적지 않는 이유는 그것이 이미 `--device-stage-inset-*`에
 * 있고, 같은 수를 두 곳에 적으면 한쪽만 고쳐지는 날이 오기 때문이다. 판은
 * 토큰을 padding으로 입고, 이 함수는 입은 것을 되읽는다.
 *
 * `getBoundingClientRect()`가 이미 스타일을 최신으로 만든 뒤이므로 여기의
 * 계산된 값 읽기는 두 번째 리플로를 부르지 않는다. 그리고 이 함수는 프레임마다
 * 아니라 판이 크기를 바꾸거나 화면꼴이 바뀔 때만 돈다. */
function emulatorStageRoom(body) {
  const rect = body.getBoundingClientRect();
  const worn = getComputedStyle(body);
  const inset = (side) => Number.parseFloat(worn.getPropertyValue(`padding-${side}`)) || 0;
  return {
    width: Math.floor(rect.width) - inset("left") - inset("right"),
    height: Math.floor(rect.height) - inset("top") - inset("bottom"),
  };
}

/* contain 수학: 판이 화면꼴보다 넓으면 높이에, 아니면 너비에 맞춘다. */
function fitEmulatorScreenToPane(pane, aspectRatio) {
  if (!pane || pane.width <= 0 || pane.height <= 0 || aspectRatio <= 0) return null;
  if (pane.width / pane.height > aspectRatio) {
    return { width: Math.max(1, pane.height * aspectRatio), height: pane.height };
  }
  return { width: pane.width, height: Math.max(1, pane.width / aspectRatio) };
}

/* 화면 크기에 비례하는 껍데기 치수(실측): 베젤 두께, 폰의 하드웨어 버튼이
 * 설 바깥 여유, 그 버튼의 두께. */
function measureEmulatorChrome(screen, kind) {
  const short = Math.min(screen.width, screen.height);
  return {
    bezel:
      kind === "phone" ? clampBetween(short * 0.021, 7, 15) : clampBetween(short * 0.026, 8, 22),
    hardwareOutset: kind === "phone" ? clampBetween(short * 0.012, 3, 7) : 0,
    sideButtonThickness: kind === "phone" ? clampBetween(short * 0.01, 3, 6) : 0,
  };
}

/* 판 안에 화면과 껍데기가 함께 서도록 맞춘다. 껍데기는 화면 크기에
 * 비례하고 화면은 껍데기를 뺀 자리에 맞으므로 서로를 부른다 — Orca처럼
 * 네 번 되먹여 수렴시킨다. */
function fitEmulatorFrameToPane(pane, aspectRatio, kind) {
  if (!pane || pane.width <= 0 || pane.height <= 0 || aspectRatio <= 0) return null;
  let screen = fitEmulatorScreenToPane(pane, aspectRatio);
  for (let pass = 0; pass < 4; pass += 1) {
    if (!screen) return null;
    const chrome = measureEmulatorChrome(screen, kind);
    screen = fitEmulatorScreenToPane(
      {
        width: Math.max(1, pane.width - chrome.hardwareOutset * 2 - chrome.bezel * 2 - 0.5),
        height: Math.max(1, pane.height - chrome.bezel * 2 - 0.5),
      },
      aspectRatio,
    );
  }
  if (!screen) return null;
  const { bezel, hardwareOutset, sideButtonThickness } = measureEmulatorChrome(screen, kind);
  const short = Math.min(screen.width, screen.height);
  const outerRadius =
    kind === "phone" ? clampBetween(short * 0.135, 44, 92) : clampBetween(short * 0.065, 24, 56);
  const innerRadius =
    kind === "phone"
      ? clampBetween(outerRadius - bezel, 34, 82)
      : clampBetween(outerRadius - bezel * 0.7, 18, 48);
  const shellWidth = screen.width + bezel * 2;
  const shellHeight = screen.height + bezel * 2;
  return {
    kind,
    width: shellWidth + hardwareOutset * 2,
    height: shellHeight,
    shellWidth,
    shellHeight,
    bezel,
    hardwareOutset,
    outerRadius,
    innerRadius,
    sideButtonThickness,
  };
}

/* 판을 재서 껍데기와 화면을 픽셀로 앉힌다 — 스트림 크기를 아직 모르면
 * 인라인을 걷어 CSS 폴백이 서게 둔다. 버튼 자리(실측): 왼쪽에 액션·볼륨
 * 둘, 오른쪽에 전원 — 높이는 껍데기 높이에 비례하고 저마다의 띠 안에
 * 죈다. */
/* 백엔드와 같은 눈금. ios.rs의 LONG_EDGE_QUANTUM_PX와 짝이어야 한다 —
 * 눈금이 어긋나면 보낸 값과 백엔드가 고른 값이 달라져, 매번 다르다고 판단해
 * 헬퍼의 인코더를 계속 다시 만든다. */
const EMULATOR_VIEWPORT_QUANTUM_PX = 64;

/* 드래그가 멈추기를 기다리는 시간. 드래그 한 번은 이 자리를 초당 수십 번
 * 지나가고, 그때마다 보내면 헬퍼가 크기마다 VTCompressionSession을 버리고 새로
 * 만든다. */
const EMULATOR_VIEWPORT_SETTLE_MS = 150;

/* 판이 실제로 칠하는 긴 변 — CSS 상자 × 디스플레이 배율.
 *
 * 배율을 곱하는 것이 핵심이다. 레티나에서 300pt 판은 600픽셀을 칠하고, 300을
 * 보내면 백엔드가 정확히 절반 크기의 그림을 보내 판이 그것을 두 배로 늘려
 * 그린다 — 그게 바로 흐림이다. */
function emulatorViewportLongEdge(layout) {
  const scale = window.devicePixelRatio || 1;
  // 재는 것은 껍데기가 아니라 화면이다 — 베셸은 그림이 앚지 않는 테두리다.
  const width = Math.max(1, layout.shellWidth - layout.bezel * 2);
  const height = Math.max(1, layout.shellHeight - layout.bezel * 2);
  const longEdge = Math.max(width, height) * scale;
  return Math.ceil(longEdge / EMULATOR_VIEWPORT_QUANTUM_PX) * EMULATOR_VIEWPORT_QUANTUM_PX;
}

/* 백엔드에 누가 보고 있는지 알린다 — 값이 바뀔 때만. 스트림이 새로 살아날 때는
 * 지난 스트림의 기억을 지우고 지금 상태를 다시 말한다: 백엔드의 새 제어는
 * '주의 있음'으로 태어나므로, 포인터가 밖에 있는 판은 그 말을 들어야 낮아진다. */
function reportEmulatorAttention(host, engaged) {
  const tab = host?._emulatorTab;
  if (!tab?.stream || tab.engaged === engaged) return;
  tab.engaged = engaged;
  void invoke("set_emulator_stream_engaged", { stream: tab.stream, engaged }).catch(() => {});
}

function emulatorAttentionOf(host) {
  return host.matches(":hover") || host.contains(document.activeElement);
}

/* 백엔드에 판의 크기를 알린다 — 눈금을 넘을 때만, 그리고 손이 멈춘 뒤에. */
function reportEmulatorViewport(tab, layout) {
  if (!tab || tab.kind !== "emulator" || !layout) return;
  const longEdgePx = emulatorViewportLongEdge(layout);
  if (tab.viewportLongEdge === longEdgePx) return;
  // 스트림이 아직 없는 판도 치수는 기억해둔다 — start_emulator_stream이 그걸
  // 실어 보내야 첫 그림부터 제 해상도로 온다.
  tab.viewportLongEdge = longEdgePx;
  if (tab.viewportAt) clearTimeout(tab.viewportAt);
  if (!tab.stream) return;
  tab.viewportAt = setTimeout(() => {
    tab.viewportAt = null;
    if (!tab.stream) return;
    void invoke("set_emulator_stream_viewport", {
      stream: tab.stream,
      viewport: { longEdgePx },
    }).catch(() => {});
  }, EMULATOR_VIEWPORT_SETTLE_MS);
}

function layoutEmulatorScreen(host, tab) {
  const body = host.querySelector(".emulator-body");
  const shell = host.querySelector(".emulator-shell");
  const bezel = host.querySelector(".emulator-bezel");
  const frame = host.querySelector(".emulator-frame");
  const screen = host.querySelector(".emulator-canvas");
  // 기다리는 판은 화면이 설 자리에 같은 치수로 서기 때문에, 치수를 매기는 이곳이
  // 그 판을 세우고 눕히는 곳이기도 하다. 두 화면 가운데 하나라도 보이면 픽셀이
  // 이미 도착한 것이므로 판은 물러난다.
  const waiting = host.querySelector(".emulator-skeleton");
  waiting.hidden = frame.hidden === false || screen.hidden === false;
  const media = [frame, screen, waiting];
  const keys = [...host.querySelectorAll(".emulator-side-key")];
  const size = tab?.screenSize;
  const kind = resolveEmulatorFrameKind(tab?.deviceName, size ? size.width / size.height : 0);
  // 아직 크기를 모르는 판도 껍데기는 세운다 — 기다리는 동안 보이는 것이
  // 빈 사각형이 아니라 그 기기여야 한다.
  const aspect = size ? size.width / size.height : EMULATOR_FALLBACK_ASPECT[kind];
  bezel.classList.toggle("is-tablet", kind === "tablet");
  const layout = fitEmulatorFrameToPane(emulatorStageRoom(body), aspect, kind);
  if (!layout) {
    for (const one of [shell, bezel]) one.removeAttribute("style");
    // 화면에는 내가 얹은 것만 걷는다 — 표식 없이 걷으면 다른 손(하네스의
    // 가짜 프레임 크기 같은)의 인라인까지 걷어 간다.
    for (const one of media) {
      if (one.dataset.fitted === undefined) continue;
      delete one.dataset.fitted;
      one.style.removeProperty("border-radius");
      one.style.removeProperty("width");
      one.style.removeProperty("height");
    }
    for (const key of keys) key.hidden = true;
    return;
  }
  // 재자리가 이곳이므로 판의 크기도 여기서 백엔드에 간다 — 분할 드래그, 창 크기
  // 변경, 사이드바 접기가 전부 이 함수를 지난다.
  reportEmulatorViewport(tab, layout);
  shell.style.width = `${layout.width}px`;
  shell.style.height = `${layout.height}px`;
  // 버튼이 설 왼쪽 여유만큼 베젤을 민다 — 오른쪽 여유는 껍데기 너비가
  // 이미 품고 있다.
  bezel.style.marginLeft = `${layout.hardwareOutset}px`;
  bezel.style.width = `${layout.shellWidth}px`;
  bezel.style.height = `${layout.shellHeight}px`;
  bezel.style.padding = `${layout.bezel}px`;
  bezel.style.borderRadius = `${layout.outerRadius}px`;
  // 잰 내경을 화면이 가득 쓴다 — CSS의 max-*:100%는 축소만 알아서, 내경보다
  // 작은 원본(iOS 120×256 같은)은 그냥 제 크기로 남는다. 베젤이 인라인 px로
  // 선(definite) 동안만 %가 유효하므로 이 두 줄도 layout과 같은 손이 얹고
  // 걷는다.
  for (const one of media) {
    // 위 걷기의 기준 — 이 표식이 있어야 내가 앉힌 인라인이다.
    one.dataset.fitted = "1";
    one.style.borderRadius = `${layout.innerRadius}px`;
    one.style.width = "100%";
    one.style.height = "100%";
  }
  const inset = layout.hardwareOutset - layout.sideButtonThickness;
  for (const key of keys) {
    const seat = EMULATOR_SIDE_KEY_SEATS[key.dataset.key];
    key.hidden =
      layout.kind !== "phone" || !seat || (key.dataset.key === "action" && tab?.platform !== "ios");
    if (!seat) continue;
    key.style.top = `${layout.shellHeight * seat.top}px`;
    key.style.height = `${clampBetween(layout.shellHeight * seat.ratio, seat.min, seat.max)}px`;
    key.style.width = `${layout.sideButtonThickness}px`;
    if (key.dataset.side === "right") key.style.right = `${inset}px`;
    else key.style.left = `${inset}px`;
  }
}

/* 시뮬레이터 거울(1-g28): bytes가 objectURL이 되어 img에 앉고, 앞 프레임의
 * URL은 그 자리에서 해제된다. 입력 capability가 선 기기는 같은 표면의
 * 정규화 좌표·IME 문을 각 플랫폼 어댑터로 보낸다. */
/* Orca의 툴바 실측 그대로(EmulatorPaneToolbar): 기기 글리프+이름, 상태
 * (Connected/Working…/Not connected), 기기 Select, 살아 있으면 Shutdown —
 * 아니면 Attach. Home·Rotate는 backend가 실제 입력 capability를 답한 경우에만
 * 선다 — iOS는 자체 SimulatorKit HID helper, Android는 adb가 그 문이다. */
function buildEmulatorView() {
  const root = document.createElement("div");
  root.className = "emulator-view";
  root.hidden = true;
  const bar = document.createElement("div");
  bar.className = "emulator-toolbar";
  const glyph = document.createElement("span");
  glyph.className = "emulator-glyph";
  glyph.innerHTML = icon("phone");
  const name = document.createElement("span");
  name.className = "emulator-name";
  const status = document.createElement("span");
  status.className = "emulator-status";
  const gap = document.createElement("span");
  gap.className = "emulator-gap";
  const pick = document.createElement("select");
  pick.className = "emulator-pick";
  pick.setAttribute("aria-label", t("emulator.choose", "기기 선택"));
  const power = document.createElement("button");
  power.className = "icon-btn emulator-power";
  power.type = "button";
  const outward = document.createElement("button");
  outward.className = "icon-btn emulator-outward";
  outward.type = "button";
  outward.innerHTML = icon("external");
  labelButton(outward, t("emulator.openApp", "Simulator에서 열기"));
  // Android의 하드웨어 3버튼(Orca BUTTON_KEYCODES) — iOS 미러엔 없다.
  const keys = document.createElement("span");
  keys.className = "emulator-keys";
  keys.hidden = true;
  const install = document.createElement("button");
  install.className = "icon-btn emulator-install";
  install.type = "button";
  install.innerHTML = icon("upload");
  labelButton(install, t("emulator.install", "앱 설치…"));
  const rotate = document.createElement("button");
  rotate.className = "icon-btn emulator-rotate";
  rotate.type = "button";
  rotate.innerHTML = icon("forward");
  labelButton(rotate, t("emulator.rotate", "회전"));
  keys.appendChild(rotate);
  for (const [name, glyphName, label] of [
    ["back", "arrow-left", t("emulator.back", "뒤로")],
    ["home", "circle-dashed", t("emulator.home", "홈")],
    ["recents", "columns", t("emulator.recents", "최근")],
  ]) {
    const key = document.createElement("button");
    key.className = "icon-btn emulator-key";
    key.type = "button";
    key.dataset.button = name;
    key.innerHTML = icon(glyphName);
    labelButton(key, label);
    keys.appendChild(key);
  }
  bar.append(glyph, name, status, gap, keys, install, pick, power, outward);
  const body = document.createElement("div");
  body.className = "emulator-body";
  // 주의(attention): 포인터가 화면 위에 있거나 키보드 포커스가 안에 있는 동안,
  // 그리고 기기 입력(사람의 터치·에이전트의 탭) 직후 몇 초는 헬퍼가 60fps
  // 상한 그대로 밀고, 그 밖에 거울처럼 놓여 있을 때만 12fps다. 2026-09-02
  // 실측 — 애니메이션 배경화면 하나가 1122×2436을 초당 42~50장 밀어 GPU 31%·
  // WindowServer 40%를 먹고 옆 터미널 타자를 버벅이게 했다. 보는 것과 쓰는
  // 것은 다른 값이고, 쓰는 동안의 매끄러움은 시뮬레이터 그대로다.
  for (const [name, engaged] of [
    ["pointerenter", true],
    ["pointerleave", false],
    ["focusin", true],
    ["focusout", false],
  ]) {
    body.addEventListener(name, () => reportEmulatorAttention(root, engaged));
  }
  // 껍데기 한 겹(1-g45): 레이아웃이 잰 픽셀은 여기 앉고, 폰 옆구리의
  // 하드웨어 버튼 장식이 베젤 밖 여유에 선다.
  const shell = document.createElement("div");
  shell.className = "emulator-shell";
  const bezel = document.createElement("div");
  bezel.className = "emulator-bezel";
  const frame = document.createElement("img");
  frame.className = "emulator-frame";
  frame.alt = "";
  frame.hidden = true;
  frame.draggable = false;
  bezel.appendChild(frame);
  // H264 터널이 서면 그림은 여기 앉는다(1-g35) — <img>는 screencap의 자리고,
  // 둘 중 하나만 보인다.
  const screen = document.createElement("canvas");
  screen.className = "emulator-canvas";
  screen.hidden = true;
  bezel.appendChild(screen);
  /* 화면이 아직 오지 않은 동안 그 자리를 지키는 판(1-g45). 안내 글귀는 몸통 아래에
   * 서므로 화면이 설 자리는 비어 있게 되는데, 거기에 화면과 똑같은 치수의 판을
   * 세워 두면 첫 프레임이 도착할 때 자리가 흔들리지 않는다. */
  const waiting = document.createElement("div");
  waiting.className = "emulator-skeleton";
  bezel.appendChild(waiting);
  shell.appendChild(bezel);
  // 폰 껍데기의 실제 하드웨어 입력. 모양과 누름은 같은 요소가 소유해
  // 레이아웃을 복제하지 않고 iOS HID/Android keyevent로만 갈라진다.
  for (const [name, side, label] of [
    ["action", "left", t("emulator.action", "동작 버튼")],
    ["volume-up", "left", t("emulator.volumeUp", "음량 높이기")],
    ["volume-down", "left", t("emulator.volumeDown", "음량 낮추기")],
    ["power", "right", t("emulator.power", "전원")],
  ]) {
    const key = document.createElement("button");
    key.className = "emulator-side-key";
    key.type = "button";
    key.dataset.key = name;
    key.dataset.side = side;
    labelButton(key, label);
    key.hidden = true;
    shell.appendChild(key);
  }
  const note = document.createElement("div");
  note.className = "emulator-note";
  note.textContent = t("emulator.waking", "기기를 깨우는 중…");
  body.append(shell, note);
  root.append(bar, body);
  return root;
}

const EMULATOR_INPUT_ERROR_THROTTLE_MS = 5_000;

/* 글자가 아닌 키가 기기에서 불리는 이름. 표를 모듈에 두는 이유는 이것이
 * 상수이기 때문이다 — 핸들러 안에 두면 사람이 누르는 키마다 표가 하나씩
 * 태어난다. */
const EMULATOR_NAMED_KEYS = Object.freeze({
  Enter: "enter",
  Backspace: "del",
  Delete: "forward_del",
  Escape: "escape",
  Tab: "tab",
  ArrowUp: "up",
  ArrowDown: "down",
  ArrowLeft: "left",
  ArrowRight: "right",
});

function emulatorErrorMessage(key) {
  if (key === "emulator.inputFailed") return t("emulator.inputFailed", "에뮬레이터에 입력을 보내지 못했습니다.");
  if (key === "emulator.shutdownFailed") return t("emulator.shutdownFailed", "에뮬레이터를 종료하지 못했습니다.");
  if (key === "emulator.installFailed") return t("emulator.installFailed", "앱을 설치하지 못했습니다.");
  return t("emulator.connectionFailed", "에뮬레이터에 연결하지 못했습니다.");
}

/* 부팅 자막이 흐른 초를 고쳐 쓰는 주기(D6). */
const EMULATOR_BOOT_CAPTION_TICK_MS = 1_000;

/* 「부팅 중 · <기기> · n초」.
 *
 * 기기 이름은 스트림이 답해야 오는데(콜드 부팅이면 그게 수십 초다) 자막은
 * 판이 서는 순간 서야 하므로, 아직 이름이 없는 동안은 이름 칸이 없는 쪽을
 * 말한다 — 빈 칸에 가운뎃점만 남는 「부팅 중 ·  · 3초」가 되지 않게. */
function emulatorBootWords(tab, now = Date.now()) {
  const seconds = Math.max(0, Math.round((now - tab.bootingSince) / 1_000));
  const device = tab.deviceName || tab.deviceId || "";
  return device
    ? t("emulator.booting", "부팅 중 · {{device}} · {{seconds}}초", { device, seconds })
    : t("emulator.bootingUnnamed", "부팅 중 · {{seconds}}초", { seconds });
}

/* 이 탭이 제 말을 써도 되는 쪽지 칸, 아니면 null.
 *
 * 한 그룹의 에뮬레이터 화면은 그 그룹의 탭들이 나눠 쓰고, 그룹 0은 모든
 * 체크아웃의 것이다 — 다른 체크아웃에 선 거울(t-6379)도 같은 번호를 든다.
 * 다른 탭이 잡고 있는 화면에 자막이나 쪽지를 쓰면 사람이 보는 기기 밑에
 * 남의 기기 말이 선다. 임자가 없는 화면은 받는다 — 프레임이 그러듯
 * (`receiveEmulatorFrame`). */
function emulatorNoteOf(tab) {
  const host = groupOf(tab.pane)?.emulatorView;
  if (!host || (host._emulatorTab && host._emulatorTab !== tab)) return null;
  return host.querySelector(".emulator-note");
}

/* 자막을 지금 한 번 쓴다 — 부팅 중인 탭에만. */
function paintEmulatorBootCaption(tab) {
  if (tab.bootingSince == null) return;
  const note = emulatorNoteOf(tab);
  if (!note) return;
  note.textContent = emulatorBootWords(tab);
  note.hidden = false;
}

/* 자막을 세운다: 지금 한 번, 그리고 1초마다.
 *
 * 판이 서는 그 턴에 불리므로 첫 글자는 프레임 하나 안에 선다 — 스트림이
 * 대답하기를 기다리면 콜드 부팅 동안 판이 빈칸으로 남는다(실측 42.3 s). */
function standEmulatorBootCaption(tab) {
  dropEmulatorBootCaption(tab);
  tab.bootingSince = Date.now();
  paintEmulatorBootCaption(tab);
  tab.bootCaptionAt = setInterval(() => {
    if (!tabs.includes(tab) || tab.live) dropEmulatorBootCaption(tab);
    else paintEmulatorBootCaption(tab);
  }, EMULATOR_BOOT_CAPTION_TICK_MS);
}

/* 자막을 눕힌다 — 첫 프레임, 다른 소식, 닫힌 탭. */
function dropEmulatorBootCaption(tab) {
  if (tab.bootCaptionAt) clearInterval(tab.bootCaptionAt);
  tab.bootCaptionAt = null;
  tab.bootingSince = null;
}

/* 판 아래 한 줄이 자막 말고 다른 말을 한다 — 실패든 복구든 꺼짐이든.
 *
 * 네 자리가 저마다 세 줄로 같은 일을 적고 있었고, 자막이 붙은 지금은 그
 * 세 줄에 「자막을 먼저 눕힌다」가 더해진다. 빠뜨린 한 자리는 1초 뒤 자막이
 * 그 소식을 덮어쓰는 것으로 나타난다. */
function sayInEmulatorNote(tab, words) {
  dropEmulatorBootCaption(tab);
  const note = emulatorNoteOf(tab);
  if (!note) return;
  note.textContent = words;
  note.hidden = false;
}

/* 기기가 판 아래에서 사라졌다는 한 낱말. 쪽지도, 거절당한 탭도 이것을 들고
 * 오므로 두 자리가 서로 다른 말을 할 수 없다(백엔드 `EmulatorNoteCode::code`). */
const EMULATOR_DEVICE_OFFLINE = "device-offline";

function emulatorNoteMessage(code, fallback = "") {
  if (code === EMULATOR_DEVICE_OFFLINE) return t("emulator.deviceOffline", "기기가 꺼졌습니다 — 다시 켜지면 이어집니다.");
  if (code === "frame-unavailable") return t("emulator.frameUnavailable", "화면이 오지 않습니다. 기기가 멈춰 있으면 재부팅해 보세요.");
  if (code === "stream-ended") return t("emulator.streamEnded", "화면 연결이 종료됐습니다.");
  if (code === "video-start-failed") return t("emulator.videoStartFailed", "Android 비디오 인코더를 시작하지 못했습니다.");
  return fallback;
}

/* 사람이 친 글을 실은 요청이 실패하면 로그에는 실패했다는 사실만 적는다
 * (t-11740). Android는 그 글을 기기의 셸(`adb shell input text`)에 넘기고,
 * 셸의 오류는 친 글의 조각을 그대로 되돌려 준다 — 그 오류를 통째로 적던
 * 창 로그는 사람의 글을 남겼다. 토스트는 원래 고정 문장이다. */
const EMULATOR_TYPED_FAILURE = "typed text was not delivered; the device's answer is withheld because it quotes the text";

function reportEmulatorError(tab, error, key, throttle = false) {
  const detail = String(error);
  const message = emulatorErrorMessage(key);
  const now = Date.now();
  if (!throttle || !tab || now - (tab.inputErrorAt ?? 0) >= EMULATOR_INPUT_ERROR_THROTTLE_MS) {
    if (tab) tab.inputErrorAt = now;
    void invoke("log_window_error", { message: `emulator: ${detail}` }).catch(() => {});
    showError(message);
  }
  return message;
}

/* 한 탭이 가리키는 기기의 문. 안드로이드는 실행 중인 serial로, iOS는 udid로
 * 불린다 — 그 한 줄의 갈림이 이 블록에 아홉 번 적혀 있었다. */
function emulatorDoor(tab) {
  return tab.platform === "android" ? { serial: tab.udid } : { udid: tab.udid };
}

/* 그 기기에 낱말 하나를 보낸다.
 *
 * 명령의 이름은 플랫폼이 앞에 붙은 같은 동사이고, 실패는 어느 자리에서 나든
 * 같은 문장으로 말한다. 그 두 가지가 여덟 자리에 저마다 다른 줄바꿈으로
 * 적혀 있었고, 그중 하나만 고쳐지는 날이 오는 것이 이 함수가 막는 일이다. */
function sendEmulatorInput(tab, verb, extra = {}, { throttle = false } = {}) {
  const prefix = tab.platform === "android" ? "android" : "ios";
  return invoke(`${prefix}_${verb}`, { ...emulatorDoor(tab), ...extra }).catch((error) => {
    /* 기기가 꺼져서 거절된 입력은 「보내지 못했습니다」가 아니다 — 거절이
     * 쪽지의 코드를 그대로 들고 오므로, 판 아래에 이미 서 있는 그 문장을
     * 다시 말한다. 토스트를 띄우면 펌프가 조용히 기다리는 동안 사람은 제
     * 손이 고장 난 줄 안다. */
    if (String(error).includes(EMULATOR_DEVICE_OFFLINE)) {
      sayInEmulatorNote(tab, emulatorNoteMessage(EMULATOR_DEVICE_OFFLINE));
      return undefined;
    }
    return reportEmulatorError(
      tab, verb === "text" ? EMULATOR_TYPED_FAILURE : error, "emulator.inputFailed", throttle,
    );
  });
}

/* 이 판이 지금 만질 수 있는 탭 — 아니면 아무것도 아니다. 일곱 자리가 같은
 * 세 조건을 물었다. (설치 버튼의 `appWorking`과 옆 버튼의 `disabled`는 이
 * 물음이 아니므로 그 자리에 그대로 남는다.) */
function liveEmulatorTab(host) {
  const tab = host._emulatorTab;
  return tab && tab.interactive && tab.live ? tab : null;
}

/* 버튼이 제 이름을 두 번 말한다 — 손끝의 말풍선에게 한 번, 보조기술에게 한 번.
 * 두 번 말하는 것은 맞지만 두 곳에 적을 일은 아니다. */
function labelButton(node, text) {
  node.dataset.tip = text;
  node.setAttribute("aria-label", text);
}

/* 그룹≠0의 판은 템플릿의 clone이라 리스너가 없다 — 브라우저 뷰의
 * `wireBrowserHost` 관용구 그대로, 첫 paint가 배선한다(중복 없음). */
function wireEmulatorHost(host) {
  if (host._emulatorWired) return;
  host._emulatorWired = true;
  // 프레임 그림의 디코드는 비동기로 — 초당 수십 장이 앉는 <img>이고, 동기
  // 디코드는 그 모두를 메인 스레드의 페인트에 얹는다. 에이전트 넷이 도는
  // 창에서 그 스레드는 이미 바쁘고, 여기서 밀린 만큼이 곧 미러의 프레임이다.
  host.querySelector(".emulator-frame").decoding = "async";
  host.querySelector(".emulator-outward").addEventListener("click", () => {
    const tab = host._emulatorTab;
    if (!tab || tab.platform !== "ios") return;
    void invoke("open_mobile_emulator", { udid: tab.udid }).catch((error) =>
      reportEmulatorError(
        tab,
        error,
        "emulator.connectionFailed",
      ),
    );
  });
  const pick = host.querySelector(".emulator-pick");
  pick.addEventListener("change", () => {
    const tab = host._emulatorTab;
    if (!tab || !pick.value) return;
    const [platform, ...rest] = pick.value.split(":");
    const id = rest.join(":");
    if (platform === tab.platform && id === (tab.deviceId ?? tab.udid)) return;
    void switchEmulatorDevice(tab, platform, id);
  });
  host.querySelector(".emulator-power").addEventListener("click", () => {
    const tab = host._emulatorTab;
    if (!tab) return;
    if (tab.live) void shutdownEmulatorTab(tab);
    else void attachEmulatorTab(tab);
  });
  host.querySelector(".emulator-install").addEventListener("click", async () => {
    const tab = host._emulatorTab;
    if (!tab || !tab.interactive || !tab.live || tab.appWorking) return;
    const epoch = tab.emulatorEpoch ?? 0;
    tab.appWorking = true;
    paintEmulatorView(tab);
    try {
      const path = await invoke("choose_emulator_app", { platform: tab.platform });
      if (!path) return;
      if (!tabs.includes(tab) || tab.emulatorEpoch !== epoch || !tab.live) return;
      const prefix = tab.platform === "android" ? "android" : "ios";
      await invoke(`${prefix}_install_app`, {
        ...emulatorDoor(tab),
        path,
        reinstall: tab.platform === "android",
      });
      toast(t("emulator.installDone", "앱을 설치했습니다"), "done");
    } catch (error) {
      reportEmulatorError(tab, error, "emulator.installFailed");
    } finally {
      tab.appWorking = false;
      if (tabs.includes(tab)) paintEmulatorView(tab);
    }
  });
  for (const key of host.querySelectorAll(".emulator-key")) {
    key.addEventListener("click", () => {
      const tab = liveEmulatorTab(host);
      if (!tab) return;
      const name = key.dataset.button;
      if (tab.platform === "ios" && name !== "home") return;
      void sendEmulatorInput(tab, "button", { name });
    });
  }
  host.querySelector(".emulator-rotate").addEventListener("click", () => {
    const tab = liveEmulatorTab(host);
    if (!tab) return;
    tab.rotation = tab.rotation === 1 ? 0 : 1;
    void sendEmulatorInput(tab, "rotate", { rotation: tab.rotation });
  });
  for (const key of host.querySelectorAll(".emulator-side-key")) {
    key.addEventListener("click", () => {
      const tab = liveEmulatorTab(host);
      if (!tab || key.disabled) return;
      const name = key.dataset.key;
      if (tab.platform === "android" && name === "action") return;
      void sendEmulatorInput(tab, "button", { name });
    });
  }
  // 화면을 만지면 그 손이 기기에 닿는다 — 그 화면은 screencap의 <img>이거나
  // H264 터널의 <canvas>다(1-g35). 어느 쪽이 앞에 서 있든 손은 같으므로 둘 다
  // 같은 손을 맨다.
  bindEmulatorTouch(host, host.querySelector(".emulator-frame"));
  bindEmulatorTouch(host, host.querySelector(".emulator-canvas"));
  // 미러가 활성일 때의 타이핑은 플랫폼 어댑터 하나로 흘러간다. 글자는 text,
  // 엔터·백스페이스는 HID/keyevent 버튼이다.
  host._emulatorKeydown = (event) => {
    const tab = liveEmulatorTab(host);
    if (!tab) return;
    const named = EMULATOR_NAMED_KEYS[event.key];
    if (named) {
      void sendEmulatorInput(tab, "button", { name: named }, { throttle: true });
    } else if (event.key.length === 1 && !event.metaKey && !event.ctrlKey) {
      void sendEmulatorInput(tab, "text", { text: event.key }, { throttle: true });
    } else {
      return;
    }
    event.preventDefault();
    event.stopImmediatePropagation?.();
  };
  // 판이 늘고 줄면 화면도 다시 잰다 — Orca처럼 rAF로 한 박자에 한 번만
  // (분할 드래그가 프레임마다 발화해도 계산은 그리기 박자를 따른다).
  let refitAt = null;
  host._emulatorResizeObserver = new ResizeObserver(() => {
    if (refitAt !== null) cancelAnimationFrame(refitAt);
    refitAt = requestAnimationFrame(() => {
      refitAt = null;
      if (host._emulatorTab) layoutEmulatorScreen(host, host._emulatorTab);
    });
  });
  host._emulatorResizeObserver.observe(host.querySelector(".emulator-body"));
}

const EMULATOR_WHEEL_GESTURE_IDLE_MS = 80;
const EMULATOR_WHEEL_MAX_TRAVEL = 0.65;

/* 한 표면에 손을 매단다: 누른 점과 뗀 점이 같으면 탭, 멀면
 * 스와이프 — 좌표는 그 표면 안에서 정규화(0..1)한다. */
function bindEmulatorTouch(host, surface) {
  const normal = (event) => {
    const rect = surface.getBoundingClientRect();
    if (rect.width === 0 || rect.height === 0) return null;
    return {
      x: Math.min(1, Math.max(0, (event.clientX - rect.left) / rect.width)),
      y: Math.min(1, Math.max(0, (event.clientY - rect.top) / rect.height)),
    };
  };
  let down = null;
  const pointers = new Map();
  let pointerContext = null;
  let multiTouch = null;
  let wheel = null;
  /* iOS 한 손가락은 실시간으로 중계된다 — begin이 누르는 순간에, move가
   * 움직이는 동안에, end가 놓는 순간에 기기로 간다. 놓을 때 260ms짜리
   * 스와이프 하나로 재생하던 옛 길은 두 가지를 부쉈다: 기기는 제스처가 다
   * 끝난 뒤에야 듣기 시작했고(홈을 끄는 손과 화면이 따로 놀았다 — "색이
   * 덮어지는것같고"의 절반은 뜻하지 않게 뽑힌 Spotlight/앱 보관함의 블러다),
   * 그 재생이 헬퍼의 한 줄 서기를 통째로 차지하는 동안 프레임 요청까지 뒤에
   * 줄을 섰다("체감상 시뮬레이터에 비해 현저히 느려"). 속도의 뜻도 이제
   * 사람의 손이다 — 천천히 끌면 천천히 끌린다.
   *
   * 사슬 하나로 순서를 지킨다: invoke는 도착 순서를 약속하지 않으므로, end가
   * move를 앞지르면 기기에 손가락이 낀다. move는 사슬에 하나만 태우고 보낼
   * 때 마지막 좌표를 읽는다 — 밀린 중간 좌표는 버려지는 것이 맞다. */
  let iosTouch = null;
  let touchChain = Promise.resolve();
  const sendTouchPhase = (stream, phase, point) => {
    touchChain = touchChain
      .then(() =>
        invoke("ios_touch", {
          udid: stream.udid,
          phase,
          x: point.x,
          y: point.y,
        }),
      )
      .catch((error) => {
        const tab = host._emulatorTab;
        if (tab) reportEmulatorError(tab, error, "emulator.inputFailed", true);
      });
  };
  const queueTouchMove = (stream) => {
    if (stream.moveQueued) return;
    stream.moveQueued = true;
    touchChain = touchChain
      .then(() => {
        stream.moveQueued = false;
        if (iosTouch !== stream) return undefined;
        return invoke("ios_touch", {
          udid: stream.udid,
          phase: "move",
          x: stream.last.x,
          y: stream.last.y,
        });
      })
      .catch(() => {
        stream.moveQueued = false;
      });
  };
  /* 시작한 터치는 반드시 끝난다 — end를 잃은 begin은 기기에 낀 손가락이고,
   * 낀 홈 제스처는 화면 전체를 반쯤 뽑힌 블러로 덮는다. 그래서 end는 문맥이
   * 어긋나도(기기를 갈아탔어도) begin이 갔던 그 udid로 간다. */
  const endIosTouch = (point = null) => {
    if (!iosTouch) return;
    const stream = iosTouch;
    iosTouch = null;
    if (point) stream.last = point;
    sendTouchPhase(stream, "end", stream.last);
  };
  const contextFor = (tab) => ({
    tab,
    epoch: tab.emulatorEpoch ?? 0,
    platform: tab.platform,
    udid: tab.udid,
  });
  const contextMatches = (context, tab) =>
    Boolean(context) && context.tab === tab && context.epoch === (tab?.emulatorEpoch ?? 0) &&
    context.platform === tab?.platform && context.udid === tab?.udid;
  const clearPointers = () => {
    endIosTouch();
    down = null;
    multiTouch = null;
    pointerContext = null;
    pointers.clear();
  };
  surface.addEventListener("pointerdown", (event) => {
    const tab = host._emulatorTab;
    if (!tab || !tab.interactive || !tab.live) return;
    if (pointerContext && !contextMatches(pointerContext, tab)) clearPointers();
    pointerContext ??= contextFor(tab);
    const point = normal(event);
    if (point) {
      const pointerId = event.pointerId ?? 0;
      pointers.set(pointerId, point);
      if (tab.platform === "ios" && pointers.size === 2) {
        // 둘째 손가락이 오면 흐르던 한 손가락은 그 자리에서 든다 — 두 손가락
        // 제스처는 새로 시작하는 것이고, 기기에 낀 첫 손가락 위에 얹는 것이
        // 아니다.
        endIosTouch();
        const pair = [...pointers.entries()];
        multiTouch = {
          ids: [pair[0][0], pair[1][0]],
          start: [pair[0][1], pair[1][1]],
          current: [pair[0][1], pair[1][1]],
        };
        down = null;
      } else if (pointers.size === 1) {
        if (tab.platform === "ios") {
          iosTouch = { pointerId, udid: tab.udid, last: point, moveQueued: false };
          sendTouchPhase(iosTouch, "begin", point);
        } else {
          down = { pointerId, point };
        }
      }
      try {
        surface.setPointerCapture?.(event.pointerId);
      } catch {
        // Synthetic accessibility/test pointers have no native capture slot.
      }
    }
    keySink.focus();
  });
  surface.addEventListener("pointermove", (event) => {
    const pointerId = event.pointerId ?? 0;
    if (!pointers.has(pointerId)) return;
    const point = normal(event);
    if (!point) return;
    pointers.set(pointerId, point);
    if (iosTouch && iosTouch.pointerId === pointerId) {
      iosTouch.last = point;
      queueTouchMove(iosTouch);
    }
    if (multiTouch) {
      multiTouch.current = multiTouch.ids.map((id, index) => pointers.get(id) ?? multiTouch.current[index]);
    }
  });
  surface.addEventListener("pointerup", (event) => {
    const tab = host._emulatorTab;
    const pointerId = event.pointerId ?? 0;
    const point = normal(event);
    if (point && pointers.has(pointerId)) pointers.set(pointerId, point);
    if (multiTouch && contextMatches(pointerContext, tab) && tab?.platform === "ios" && tab.interactive && tab.live) {
      multiTouch.current = multiTouch.ids.map((id, index) => pointers.get(id) ?? multiTouch.current[index]);
      const [start1, start2] = multiTouch.start;
      const [end1, end2] = multiTouch.current;
      void invoke("ios_multi_touch", {
        udid: tab.udid,
        x1: start1.x, y1: start1.y,
        x2: start2.x, y2: start2.y,
        x3: end1.x, y3: end1.y,
        x4: end2.x, y4: end2.y,
        ms: 260,
      }).catch((error) => reportEmulatorError(tab, error, "emulator.inputFailed"));
      clearPointers();
      return;
    }
    pointers.delete(pointerId);
    // 흐르던 iOS 손가락은 여기서 든다 — 문맥이 어긋났어도(기기를 갈아탔어도)
    // end는 간다: begin이 갔던 기기에 손가락이 끼는 것이 더 나쁜 결과다.
    if (iosTouch && iosTouch.pointerId === pointerId) {
      endIosTouch(point ?? null);
      if (pointers.size === 0) pointerContext = null;
      return;
    }
    if (!contextMatches(pointerContext, tab) || !tab?.interactive || !tab.live || !down || down.pointerId !== pointerId) {
      if (pointers.size === 0 || !contextMatches(pointerContext, tab)) clearPointers();
      return;
    }
    const up = point ?? down.point;
    const far = Math.hypot(up.x - down.point.x, up.y - down.point.y) > 0.02;
    const prefix = tab.platform === "android" ? "android" : "ios";
    const target = tab.platform === "android" ? { serial: tab.udid } : { udid: tab.udid };
    if (far) {
      void invoke(`${prefix}_swipe`, {
        ...target,
        x1: down.point.x, y1: down.point.y, x2: up.x, y2: up.y, ms: 260,
      }).catch((error) => reportEmulatorError(
        tab, error, "emulator.inputFailed",
      ));
    } else {
      void invoke(`${prefix}_tap`, { ...target, x: down.point.x, y: down.point.y }).catch((error) =>
        reportEmulatorError(tab, error, "emulator.inputFailed"),
      );
    }
    down = null;
    if (pointers.size === 0) pointerContext = null;
  });
  surface.addEventListener("pointercancel", (event) => {
    const pointerId = event.pointerId ?? 0;
    pointers.delete(pointerId);
    if (iosTouch && iosTouch.pointerId === pointerId) endIosTouch();
    if (down?.pointerId === pointerId) down = null;
    if (multiTouch?.ids.includes(pointerId)) {
      clearPointers();
    } else if (pointers.size === 0) {
      pointerContext = null;
    }
  });
  surface.addEventListener("wheel", (event) => {
    const tab = host._emulatorTab;
    if (!tab || !tab.interactive || !tab.live) return;
    const start = normal(event);
    const rect = surface.getBoundingClientRect();
    if (!start || rect.width === 0 || rect.height === 0) return;
    event.preventDefault();
    if (wheel && !contextMatches(wheel.context, tab) && wheel.timer !== null) {
      clearTimeout(wheel.timer);
    }
    if (!wheel || !contextMatches(wheel.context, tab)) {
      wheel = { start, dx: 0, dy: 0, timer: null, context: contextFor(tab) };
    }
    wheel.dx += event.deltaX / rect.width;
    wheel.dy += event.deltaY / rect.height;
    if (wheel.timer !== null) clearTimeout(wheel.timer);
    wheel.timer = setTimeout(() => {
      const pending = wheel;
      wheel = null;
      const current = host._emulatorTab;
      if (!pending || !contextMatches(pending.context, current) || !tab.live) return;
      const travel = (value) => Math.max(-EMULATOR_WHEEL_MAX_TRAVEL, Math.min(EMULATOR_WHEEL_MAX_TRAVEL, value));
      const end = {
        x: Math.max(0, Math.min(1, pending.start.x - travel(pending.dx))),
        y: Math.max(0, Math.min(1, pending.start.y - travel(pending.dy))),
      };
      if (Math.hypot(end.x - pending.start.x, end.y - pending.start.y) < 0.01) return;
      const prefix = tab.platform === "android" ? "android" : "ios";
      const target = tab.platform === "android" ? { serial: tab.udid } : { udid: tab.udid };
      void invoke(`${prefix}_swipe`, {
        ...target,
        x1: pending.start.x,
        y1: pending.start.y,
        x2: end.x,
        y2: end.y,
        ms: 160,
      }).catch((error) => reportEmulatorError(tab, error, "emulator.inputFailed"));
    }, EMULATOR_WHEEL_GESTURE_IDLE_MS);
  }, { passive: false });
}

function paintEmulatorView(tab) {
  const host = docHost(tab.pane, "emulator");
  wireEmulatorHost(host);
  host._emulatorTab = tab;
  host.querySelector(".emulator-name").textContent = tab.deviceName ?? "";
  const status = host.querySelector(".emulator-status");
  // 낱말 옆의 점은 같은 세 갈래를 형태로 되풀이한다. 색만으로 말하지 않기 위한
  // 것이므로(`docs/design/direction.md` 1항) 낱말과 다른 판단에서 나오면 안 되고,
  // 그래서 갈래를 한 번만 정해 낱말과 점이 함께 그것을 읽는다.
  status.dataset.state = tab.working ? "working" : tab.live ? "live" : "off";
  status.textContent = tab.working
    ? t("emulator.working", "작업 중…")
    : tab.live
      ? t("emulator.connected", "연결됨")
      : t("emulator.detached", "연결 안 됨");
  const power = host.querySelector(".emulator-power");
  power.innerHTML = icon(tab.live ? "circle-x" : "forward");
  const said = tab.live
    ? t("emulator.shutdown", "에뮬레이터 끄기")
    : t("emulator.attach", "연결");
  labelButton(power, said);
  power.disabled = tab.working === true || tab.appWorking === true;
  const install = host.querySelector(".emulator-install");
  const installLabel = tab.appWorking
    ? t("emulator.installing", "앱을 설치하는 중…")
    : t("emulator.install", "앱 설치…");
  labelButton(install, installLabel);
  install.disabled = !tab.interactive || !tab.live || tab.appWorking === true;
  const keys = host.querySelector(".emulator-keys");
  keys.hidden = !tab.interactive;
  host.querySelector(".emulator-rotate").hidden = !tab.interactive;
  for (const key of host.querySelectorAll(".emulator-key")) {
    key.hidden = !tab.interactive || (tab.platform === "ios" && key.dataset.button !== "home");
  }
  for (const key of host.querySelectorAll(".emulator-side-key")) {
    key.disabled = !tab.interactive || !tab.live;
  }
  host.querySelector(".emulator-outward").hidden = tab.platform !== "ios";
  const canTouch = tab.interactive === true && tab.live;
  const frame = host.querySelector(".emulator-frame");
  frame.classList.toggle("is-interactive", canTouch);
  host.querySelector(".emulator-canvas").classList.toggle("is-interactive", canTouch);
  const pick = host.querySelector(".emulator-pick");
  pick.disabled = tab.working === true || tab.appWorking === true;
  if (document.activeElement !== pick) {
    const fleet = Array.isArray(mobileEmulatorList) ? mobileEmulatorList : [];
    const signature = JSON.stringify(fleet.map(({ platform, id, name }) => [platform, id, name]));
    if (pick._painted !== signature) {
      pick._painted = signature;
      pick.replaceChildren(...fleet.map((device) => {
        const option = document.createElement("option");
        option.value = `${device.platform}:${device.id}`;
        option.textContent = device.name + (device.platform === "android" ? " · Android" : "");
        return option;
      }));
    }
    pick.value = `${tab.platform}:${tab.deviceId ?? tab.udid ?? ""}`;
  }
  // 첫 프레임이 `live` 를 세우는 곳이 바로 여기다 — 그러니 자막이 눕는
  // 자리도 여기고, 그림이 아직 없는 동안은 이 판을 다시 그릴 때마다 자막이
  // 제 자리에 남는다(판을 갈아 끼우면 note 는 새 것이다).
  if (tab.live) dropEmulatorBootCaption(tab);
  else paintEmulatorBootCaption(tab);
  // 프레임 베젤은 이름이 말하는 꼴을 입고, 화면은 판을 재서 앉는다(1-g45).
  layoutEmulatorScreen(host, tab);
}

/* 기기 갈아타기: 옛 펌프를 멈추고 고른 기기로 새 스트림 — 탭은 그대로,
 * 이름표만 그 기기의 것이 된다.
 *
 * `focus`는 이 여는 일이 화면을 가져가도 되는가다. 에이전트의 자동 열기는
 * 체크아웃과 무관하게 안 된다. 같은 기기의 스트림이 이미 있어 그 탭으로
 * 합쳐질 때도 사람의 화면과 입력 수신자를 유지한다.
 *
 * `borrower`는 이 여는 일을 부탁한 에이전트의 판이다(t-6336) — 에이전트의
 * open만 싣는다. 백엔드는 이 시작이 기기를 부팅했을 때만 그 판에 빌려 준
 * 것으로 적고, 그 판의 일이 끝나면 끈다. 사람이 고른 기기, 사람이 다시 붙인
 * 기기는 누구의 빌림도 아니다. */
async function switchEmulatorDevice(tab, platform, id, { focus = true, borrower = null } = {}) {
  const epoch = (tab.emulatorEpoch ?? 0) + 1;
  tab.emulatorEpoch = epoch;
  tab.working = true;
  tab.live = false;
  if (stillShowing(tab)) paintEmulatorView(tab);
  // 자막은 여기서 선다(D6) — 판이 서는 것과 같은 턴이고, 기기를 갈아타도
  // 새 기기의 초부터 다시 센다.
  standEmulatorBootCaption(tab);
  const previous = tab.stream;
  dropEmulatorBinaryDoor(tab);
  tab.video = false;
  tab.streamPaused = undefined;
  // 크기도 옛 기기의 것이다 — 새 기기의 첫 그림이 제 크기를 다시 잰다(1-g45).
  tab.screenSize = null;
  await teardownEmulatorStream(previous);
  let failure = null;
  const binaryDoor = makeEmulatorBinaryDoor(
    "frame",
    platform === "android" ? "image/png" : "image/jpeg",
  );
  try {
    // 기기를 대지 않고 부를 수 있다 — 새 탭이 그 길로 온다. 그때 고르는 일은
    // 백엔드의 몫이고(부팅된 것 우선), 창은 그것이 답한 이름을 입는다.
    const lent = borrower === null ? {} : { borrower };
    const said =
      platform === "android"
        ? await invoke("start_android_stream", {
            ...(id ? { avd: id } : {}),
            ...(binaryDoor ? { onFrame: binaryDoor.channel } : {}),
            ...lent,
          })
        : await invoke("start_emulator_stream", {
            ...(id ? { udid: id } : {}),
            ...(tab.viewportLongEdge ? { viewport: { longEdgePx: tab.viewportLongEdge } } : {}),
            ...(binaryDoor ? { onFrame: binaryDoor.channel } : {}),
            ...lent,
          });
    if (tab.emulatorEpoch !== epoch || !tabs.includes(tab)) {
      binaryDoor?.dispose();
      if (said?.stream) void invoke("stop_emulator_stream", { stream: said.stream }).catch(() => {});
      return;
    }
    const existing = said?.reused
      ? tabs.find((one) => one !== tab && one.kind === "emulator" && one.stream === said.stream)
      : null;
    if (existing) {
      // The backend has already handed frames to this request's channel.
      // Keep that channel on the surviving tab before removing the temporary
      // tab. A normal close would also move the main document's keyboard.
      dropEmulatorBinaryDoor(existing);
      existing.binaryDoor = binaryDoor;
      binaryDoor?.bind(said.stream);
      dropTab(tab.id);
      if (focus) setActiveTab(existing.id);
      syncEmulatorStreamVisibility();
      return;
    }
    tab.platform = platform;
    tab.stream = said.stream;
    binaryDoor?.bind(said.stream);
    tab.binaryDoor = binaryDoor;
    // iOS: udid IS the device id. Android: the device id is the AVD name, and
    // `udid` becomes the running serial the input doors need.
    tab.udid = said.udid;
    tab.deviceId = platform === "android" ? said.name : said.udid;
    tab.deviceName = said.name;
    tab.interactive = platform === "android" ? said.interactive !== false : said.interactive === true;
    // 판이 서자마자 H264 터널로 갈아탄다 — 문이 닫혀 있으면 screencap 그대로.
    await standEmulatorVideo(tab, epoch);
  } catch (error) {
    binaryDoor?.dispose();
    failure = reportEmulatorError(
      tab,
      error,
      "emulator.connectionFailed",
    );
  }
  if (tab.emulatorEpoch !== epoch || !tabs.includes(tab)) return;
  tab.working = false;
  if (stillShowing(tab)) {
    const host = docHost(tab.pane, "emulator");
    const frame = host.querySelector(".emulator-frame");
    frame.hidden = true;
    // 갈아탄 기기는 제 첫 그림부터 다시 시작한다 — 옛 터널이 남긴 그림은
    // 이 기기의 것이 아니다.
    host.querySelector(".emulator-canvas").hidden = true;
    // 기기가 섰다고 그림이 온 것은 아니다 — 실패만 자막의 자리를 가져간다.
    if (failure === null) paintEmulatorBootCaption(tab);
    else sayInEmulatorNote(tab, failure);
    paintEmulatorView(tab);
  }
  syncEmulatorStreamVisibility();
  renderTabs();
}

async function attachEmulatorTab(tab) {
  await switchEmulatorDevice(tab, tab.platform, tab.deviceId ?? tab.udid);
}

async function shutdownEmulatorTab(tab) {
  tab.emulatorEpoch = (tab.emulatorEpoch ?? 0) + 1;
  tab.working = true;
  paintEmulatorView(tab);
  dropEmulatorBinaryDoor(tab);
  tab.video = false;
  await teardownEmulatorStream(tab.stream);
  tab.streamPaused = undefined;
  let failure = null;
  try {
    if (tab.platform === "android") {
      await invoke("shutdown_android_emulator", { serial: tab.udid });
    } else {
      await invoke("shutdown_mobile_emulator", { udid: tab.udid });
    }
  } catch (error) {
    failure = reportEmulatorError(
      tab,
      error,
      "emulator.shutdownFailed",
    );
  }
  tab.working = false;
  tab.live = false;
  // 꺼진 화면의 크기는 없다 — 다시 붙는 기기가 제 크기를 새로 잰다(1-g45).
  tab.screenSize = null;
  // 끈 판은 빈 판으로 남지 않는다: 같은 자리에 빈 셸이 선다 ("ios를 끄면
  // 화면이 비[어] … 자동으로 터미널창이 켜져야함"). 갈아끼우는 순서가 뜻이다 —
  // 셸이 먼저 자리에 앉고 에뮬레이터 탭이 나중에 빠지므로, 그 자리(분할 칸)가
  // 비는 프레임이 없다. 실패한 끄기는 그대로 남는다: 기기가 아직 살아 있고,
  // 판을 갈아치우면 그 사실도 다시 시도할 전원 단추도 함께 사라진다.
  if (failure === null && tabs.includes(tab)) {
    let term = null;
    try {
      term = await invoke("open_term_tab", { rows: 24, cols: 96, plain: true });
    } catch {
      term = null;
    }
    if (term !== null) {
      const seat = tab.pane;
      const shell = {
        id: termTabId(term),
        kind: "term",
        term,
        worktree: activeWorktreePath,
        layout: paneLeaf(term),
        activePane: term,
        ...(seat == null ? {} : { pane: seat }),
      };
      renderPanes(shell);
      openTab(shell, { focus: stillShowing(tab) });
      dropTab(tab.id);
      if (seat != null) persistStageLayouts();
      termViews.get(term)?.measure();
      resizeTermTab(term);
      return;
    }
  }
  if (stillShowing(tab)) {
    const host = docHost(tab.pane, "emulator");
    host.querySelector(".emulator-frame").hidden = true;
    host.querySelector(".emulator-canvas").hidden = true;
    sayInEmulatorNote(tab, t("emulator.off", "에뮬레이터가 꺼졌습니다"));
    paintEmulatorView(tab);
  }
}

/* 스트림별 앞 프레임의 objectURL — 해제는 다음 프레임이 앉는 순간이다. */
const emulatorFrames = new Map();

/* 그 스트림이 들고 있던 그림을 놓는다.
 *
 * objectURL은 문서가 살아 있는 한 회수되지 않으므로, 잊는 것과 놓는 것은
 * 반드시 같은 동작이어야 한다 — 네 자리가 저마다 세 줄로 그 둘을 적고 있었고,
 * 한 자리에서 `delete`만 하고 `revoke`를 빠뜨리는 것이 이 함수가 막는 일이다. */
function releaseEmulatorFrame(stream) {
  const held = emulatorFrames.get(stream);
  if (held) URL.revokeObjectURL(held);
  emulatorFrames.delete(stream);
}

/* 스트림 하나를 완전히 내린다 — 비디오 문, 백엔드 펌프, 붙잡고 있던 그림.
 *
 * 같은 세 줄이 다섯 자리에 합어져 있었고 자리마다 하나씩 빠져 있었다 — 비디오
 * 복구는 그림을 놓지 않았고, 비디오 승격은 문을 걷지 않았다. 셋 다 없는
 * 스트림에는 아무 일도 하지 않으므로 한 자리에서 셋을 다 부르는 것이 안전하다. */
async function teardownEmulatorStream(stream) {
  if (!stream) return;
  dropEmulatorVideo(stream);
  releaseEmulatorFrame(stream);
  await invoke("stop_emulator_stream", { stream }).catch(() => {});
}
const EMULATOR_BINARY_HEADER_BYTES = 8;

function makeEmulatorBinaryDoor(kind, mime = null) {
  if (typeof TauriChannel !== "function") return null;
  const channel = new TauriChannel();
  const door = { channel, stream: null, pending: null };
  const deliver = ({ sequence, bytes }) => {
    if (kind === "video") receiveEmulatorVideo(door.stream, bytes, sequence);
    else receiveEmulatorFrame(door.stream, bytes, sequence, mime);
  };
  channel.onmessage = (message) => {
    const packet = new Uint8Array(message);
    if (packet.byteLength < EMULATOR_BINARY_HEADER_BYTES) return;
    const sequence = Number(new DataView(
      packet.buffer,
      packet.byteOffset,
      EMULATOR_BINARY_HEADER_BYTES,
    ).getBigUint64(0));
    const payload = {
      sequence,
      bytes: packet.subarray(EMULATOR_BINARY_HEADER_BYTES),
    };
    if (door.stream === null) door.pending = payload;
    else deliver(payload);
  };
  door.bind = (stream) => {
    door.stream = stream;
    if (door.pending) {
      const pending = door.pending;
      door.pending = null;
      deliver(pending);
    }
  };
  door.dispose = () => {
    door.pending = null;
    door.stream = null;
    channel.onmessage = () => {};
    channel.cleanupCallback?.();
  };
  return door;
}

function dropEmulatorBinaryDoor(tab) {
  tab?.binaryDoor?.dispose?.();
  if (tab) tab.binaryDoor = null;
}

/* 숨은 탭은 화면을 소비하지 않는다. 백엔드도 같은 사실을 알아야 캡처·인코더가
 * 메모리와 CPU를 쓰지 않는다. 스트림마다 마지막 답을 기억해 stage repaint가
 * 같은 IPC를 반복하지 않게 한다. */
function syncEmulatorStreamVisibility() {
  for (const tab of tabs) {
    if (tab.kind !== "emulator" || !tab.stream) continue;
    const host = groupOf(tab.pane)?.emulatorView;
    // `host.hidden`은 그룹이 에뮬레이터를 보여주는지만 말한다. 한 그룹에
    // 에뮬레이터 탭이 둘이면 뒤에 가려진 쪽도 같은 보이는 자리를 가리키므로
    // 저 물음만으로는 영영 멈추지 않고, 캡처와 인코더가 아무도 안 보는
    // 그림을 계속 만든다.
    const paused =
      document.hidden ||
      !host ||
      host.hidden ||
      (host._emulatorTab != null && host._emulatorTab !== tab);
    if (tab.streamPaused === paused) continue;
    tab.streamPaused = paused;
    void invoke("set_emulator_stream_paused", { stream: tab.stream, paused }).catch(() => {});
  }
}

document.addEventListener("visibilitychange", syncEmulatorStreamVisibility);

function base64Bytes(bytes) {
  // Current WebView engines decode straight into the destination buffer,
  // avoiding `atob`'s full-size UTF-16-ish intermediary and the JS byte loop.
  // Older engines keep the compatible path below.
  if (typeof Uint8Array.fromBase64 === "function") return Uint8Array.fromBase64(bytes);
  const raw = atob(bytes);
  const held = new Uint8Array(raw.length);
  for (let at = 0; at < raw.length; at += 1) held[at] = raw.charCodeAt(at);
  return held;
}

/* ---- H264 비디오 문(1-g35) ----
 *
 * WebCodecs가 있으면 screencap 폴링(~1.5fps)을 내리고 기기 인코더의 스트림을
 * canvas에 그린다. 오는 것은 Annex-B라 시작 코드로 갈라 NAL로 만들고, 매개변수
 * 셋(SPS·PPS)이 모인 뒤 첫 IDR에서 디코더가 선다. 회전은 재spawn이 새 SPS로
 * 답하고 — 그때 디코더는 눕고 새 크기로 다시 선다 — 정지 화면은 스트림이
 * 조용한 것이지 죽은 게 아니다. */
const EMULATOR_NAL_SLICE = 1;
const EMULATOR_NAL_IDR = 5;
const EMULATOR_NAL_SPS = 7;
const EMULATOR_NAL_PPS = 8;
const EMULATOR_MAX_NAL_CARRY_BYTES = 2 * 1024 * 1024;
const EMULATOR_MAX_DECODE_QUEUE = 2;

/* 읽기 한 번이 NAL 경계에서 끝난다는 보장은 없다: 시작 코드(3바이트 00 00 01,
 * 또는 앞에 0이 하나 더 붙은 4바이트)로 갈라 온전한 것만 내주고, 마지막 시작
 * 코드부터는 아직 열린 NAL로 보아 코드째 남긴다 — 다음 먹이가 그 자리를 잇는다. */
function splitAnnexBNals(held) {
  const nals = [];
  let codeAt = -1;
  let from = -1;
  let at = 0;
  while (at + 2 < held.length) {
    if (held[at] !== 0 || held[at + 1] !== 0) {
      at += 1;
      continue;
    }
    const size = held[at + 2] === 1 ? 3 : held[at + 2] === 0 && held[at + 3] === 1 ? 4 : 0;
    if (size === 0) {
      at += 1;
      continue;
    }
    if (from >= 0 && at > from) nals.push(held.subarray(from, at));
    codeAt = at;
    from = at + size;
    at = from;
  }
  return { nals, rest: codeAt < 0 ? held : held.subarray(codeAt) };
}

/* WebCodecs의 avc1은 avcC 상자로 말문을 연다 — 프로필·호환·레벨은 SPS의 1..3
 * 바이트가 쥐고 있고, 디코더는 그것을 보고서야 선다. */
function avccOfParameterSets(sps, pps) {
  const held = new Uint8Array(11 + sps.length + pps.length);
  held.set([1, sps[1], sps[2], sps[3], 0xff, 0xe1, (sps.length >> 8) & 0xff, sps.length & 0xff]);
  held.set(sps, 8);
  held.set([1, (pps.length >> 8) & 0xff, pps.length & 0xff], 8 + sps.length);
  held.set(pps, 11 + sps.length);
  return held;
}

/* avcC로 선 디코더는 시작 코드가 아니라 길이 접두(4바이트 빅엔디안)를 먹는다. */
function lengthPrefixedNal(nal) {
  const held = new Uint8Array(4 + nal.length);
  held[0] = (nal.length >>> 24) & 0xff;
  held[1] = (nal.length >>> 16) & 0xff;
  held[2] = (nal.length >>> 8) & 0xff;
  held[3] = nal.length & 0xff;
  held.set(nal, 4);
  return held;
}

/* 한 스트림의 문: 바이트를 먹고 프레임을 뱉는다. `paint`는 선 프레임을 받고,
 * `fell`은 디코더가 넘어졌을 때 그 말을 받는다. */
function makeEmulatorVideoDoor(paint, fell) {
  const door = {
    paint,
    fell,
    carry: new Uint8Array(0),
    sps: null,
    pps: null,
    decoder: null,
    tick: 0,
    down: false,
  };
  door.feed = (bytes) => {
    if (door.down) return;
    if (door.carry.length + bytes.length > EMULATOR_MAX_NAL_CARRY_BYTES) {
      door.down = true;
      door.fell(t("emulator.videoOverflow", "비디오 프레임 경계가 너무 큽니다"));
      return;
    }
    const held = new Uint8Array(door.carry.length + bytes.length);
    held.set(door.carry);
    held.set(bytes, door.carry.length);
    const { nals, rest } = splitAnnexBNals(held);
    // 남은 꼬리는 제 복사본으로 — subarray는 방금 만든 판을 붙들고 있다.
    door.carry = rest.slice();
    for (const nal of nals) {
      const kind = nal[0] & 0x1f;
      if (kind === EMULATOR_NAL_SPS) {
        door.sps = nal.slice();
        // 회전 뒤의 새 SPS — 옛 디코더를 눕히고 새 크기로 다시 선다.
        door.close();
        continue;
      }
      if (kind === EMULATOR_NAL_PPS) {
        door.pps = nal.slice();
        continue;
      }
      if (kind !== EMULATOR_NAL_IDR && kind !== EMULATOR_NAL_SLICE) continue;
      // 키프레임 전의 조각은 그릴 수 없다 — 매개변수 셋과 IDR을 기다린다.
      if (!door.decoder && (!door.sps || !door.pps || kind !== EMULATOR_NAL_IDR)) continue;
      try {
        if (!door.decoder) {
          const codec =
            "avc1." +
            [...door.sps.slice(1, 4)].map((one) => one.toString(16).padStart(2, "0")).join("");
          door.decoder = new VideoDecoder({
            output: (frame) => {
              door.paint(frame);
              frame.close();
            },
            error: (error) => {
              door.down = true;
              door.fell(String(error));
            },
          });
          // 미러는 만지는 판이다 — 디코더가 프레임을 몇 장 쥐고 있다가
          // 내보내면 그만큼 손이 늦는다. `optimizeForLatency`는 오는 대로
          // 내보내라는 말(실측: 이것 없이는 첫 장만 나오고 나머지는 버퍼에
          // 머문다).
          door.decoder.configure({
            codec,
            description: avccOfParameterSets(door.sps, door.pps),
            optimizeForLatency: true,
          });
        }
        // WebCodecs가 그리기보다 입력을 늦게 먹으면 오래된 delta를 버린다.
        // 키프레임은 복구점이라 절대 버리지 않는다.
        if (
          kind !== EMULATOR_NAL_IDR &&
          door.decoder.decodeQueueSize > EMULATOR_MAX_DECODE_QUEUE
        ) continue;
        door.decoder.decode(
          new EncodedVideoChunk({
            type: kind === EMULATOR_NAL_IDR ? "key" : "delta",
            timestamp: door.tick * 1000,
            data: lengthPrefixedNal(nal),
          }),
        );
        door.tick += 1;
      } catch (error) {
        // 넘어진 문은 다시 세우지 않는다 — 다음 attach가 새 문을 연다.
        door.down = true;
        door.fell(String(error));
        return;
      }
    }
  };
  door.close = () => {
    if (!door.decoder) return;
    try {
      door.decoder.close();
    } catch {
      // 이미 누운 디코더 — 닫는 일에 두 번은 없다.
    }
    door.decoder = null;
  };
  door.dispose = () => {
    door.down = true;
    door.close();
    door.carry = new Uint8Array(0);
    door.sps = null;
    door.pps = null;
  };
  return door;
}

/* 스트림별로 열려 있는 비디오 문. */
const emulatorVideoDoors = new Map();

/* screencap에서 H264로 갈아탄다: 창이 WebCodecs를 가졌고 판이 Android일 때만
 * 두 번째 문을 두드린다. 문이 열리면 옛 스트림을 내리고 canvas가 <img>를
 * 대신하며, 열리지 않으면 아무 일도 없었던 듯 screencap이 그대로 흐른다. */
async function recoverEmulatorVideo(tab, failedStream, error) {
  if (!tabs.includes(tab) || tab.stream !== failedStream || tab.platform !== "android") return;
  await teardownEmulatorStream(failedStream);
  dropEmulatorBinaryDoor(tab);
  const epoch = tab.emulatorEpoch ?? 0;
  const binaryDoor = makeEmulatorBinaryDoor("frame", "image/png");
  try {
    const said = await invoke("start_android_stream", {
      avd: tab.deviceId,
      ...(binaryDoor ? { onFrame: binaryDoor.channel } : {}),
    });
    if (!tabs.includes(tab) || tab.emulatorEpoch !== epoch) {
      binaryDoor?.dispose();
      if (said?.stream) void invoke("stop_emulator_stream", { stream: said.stream }).catch(() => {});
      return;
    }
    tab.stream = said.stream;
    binaryDoor?.bind(said.stream);
    tab.binaryDoor = binaryDoor;
    tab.video = false;
    tab.streamPaused = undefined;
    tab.interactive = said.interactive !== false;
    tab.live = false;
    const host = groupOf(tab.pane)?.emulatorView;
    if (host) {
      host.querySelector(".emulator-canvas").hidden = true;
      sayInEmulatorNote(tab, t("emulator.videoFallback", "비디오 연결을 복구하는 중…"));
      paintEmulatorView(tab);
    }
    syncEmulatorStreamVisibility();
  } catch (fallbackError) {
    binaryDoor?.dispose();
    sayInEmulatorNote(
      tab,
      reportEmulatorError(tab, `${error} · ${fallbackError}`, "emulator.connectionFailed"),
    );
  }
}

async function standEmulatorVideo(tab, epoch = tab.emulatorEpoch ?? 0) {
  if (tab.platform !== "android" || typeof VideoDecoder === "undefined") return;
  let said;
  const binaryDoor = makeEmulatorBinaryDoor("video");
  try {
    said = await invoke("start_emulator_video", {
      serial: tab.udid,
      ...(binaryDoor ? { onVideo: binaryDoor.channel } : {}),
    });
  } catch {
    binaryDoor?.dispose();
    // 폴백: 이 기계엔 터널이 없다 — 폴링이 계속 그린다.
    return;
  }
  // 대답이 비어도 같은 폴백이다 — 문 없는 백엔드가 null로 답할 수 있다.
  if (!said?.stream) {
    binaryDoor?.dispose();
    return;
  }
  if (!tabs.includes(tab) || tab.emulatorEpoch !== epoch) {
    binaryDoor?.dispose();
    void invoke("stop_emulator_stream", { stream: said.stream }).catch(() => {});
    return;
  }
  const shed = tab.stream;
  const shedBinary = tab.binaryDoor;
  const videoStream = said.stream;
  binaryDoor?.bind(videoStream);
  const door = makeEmulatorVideoDoor(
    (frame) => {
      const host = groupOf(tab.pane)?.emulatorView;
      const screen = host?.querySelector(".emulator-canvas");
      if (!screen) return;
      if (screen.width !== frame.displayWidth || screen.height !== frame.displayHeight) {
        screen.width = frame.displayWidth;
        screen.height = frame.displayHeight;
        // 크기는 첫 프레임과 회전(재spawn의 새 SPS)만 바꾼다 — 그때만
        // 판을 다시 잰다(1-g45).
        tab.screenSize = { width: frame.displayWidth, height: frame.displayHeight };
        layoutEmulatorScreen(host, tab);
      }
      screen.getContext("2d")?.drawImage(frame, 0, 0);
      if (screen.hidden) {
        screen.hidden = false;
        host.querySelector(".emulator-frame").hidden = true;
      }
      const note = host.querySelector(".emulator-note");
      if (note) note.hidden = true;
      if (!tab.live) {
        tab.live = true;
        paintEmulatorView(tab);
      }
    },
    (error) => {
      void recoverEmulatorVideo(tab, videoStream, error);
    },
  );
  emulatorVideoDoors.set(videoStream, door);
  tab.video = true;
  tab.stream = videoStream;
  tab.binaryDoor = binaryDoor;
  tab.streamPaused = undefined;
  await teardownEmulatorStream(shed);
  shedBinary?.dispose?.();
  syncEmulatorStreamVisibility();
}

/* 터널을 걷는다 — 스트림이 죽는 자리마다(탭 닫기·기기 갈아타기·전원 끄기). */
function dropEmulatorVideo(stream) {
  const door = emulatorVideoDoors.get(stream);
  if (!door) return;
  door.dispose();
  emulatorVideoDoors.delete(stream);
}

function receiveEmulatorVideo(stream, bytes, sequence) {
  const door = emulatorVideoDoors.get(stream);
  try {
    if (door) door.feed(bytes);
  } finally {
    if (Number.isSafeInteger(sequence)) {
      void invoke("acknowledge_emulator_payload", { stream, sequence }).catch(() => {});
    }
  }
}

listen("emulator:video", (event) => {
  const { stream, bytes, sequence } = event.payload;
  receiveEmulatorVideo(stream, base64Bytes(bytes), sequence);
});

/* 슬롯은 바이트가 도착한 그 자리에서 돌려준다 — 그림이 화면에 앉기를
 * 기다리지 않는다.
 *
 * ack가 `frame.onload`에 매달려 있으면 그것은 역압(backpressure) 신호가
 * 아니라 지연(latency) 신호다. 펌프는 고리의 맨 위에서 슬롯부터
 * 기다리고(ios.rs:533 `wait_for_payload_slot`), 그 다음에야 시계를 켜
 * `FRAME_CEILING`을 잰다 — 그러니 ack가 늦은 만큼은 16ms 안에 흡수되는
 * 것이 아니라 16ms 위에 그대로 얹힌다. 그리고 그 ack는 그림이 다
 * 읽힐 때까지 기다린 뒤에야 두 번째 IPC 왕복(macOS에서 invoke는 ipc
 * 커스텀 프로토콜로 가는 fetch다)을 통째로 더 태운다.
 *
 * 창이 하나보다 넓어지는 순간 onload는 신뢰할 수 없는 자리이기도 하다:
 * 같은 <img>에 src를 두 번 연달아 얹으면 WebKit은 앞 장의 로드를
 * 중단하고 마지막 것에만 load를 발화한다. `onerror`도 같은 이유로
 * 사라진다 — 그것이 하던 일은 ack를 흘리지 않는 것뿐이었고, 이제 ack는
 * 그림보다 먼저 떠난다. 바이트가 깨진 그림은 안 앉아도 ack되고, 펌프는
 * 멈추는 대신 계속 간다 — onerror가 바로 그것을 주선하고 있었다. */
function receiveEmulatorFrame(stream, bytes, sequence, mime = "image/jpeg") {
  if (Number.isSafeInteger(sequence)) {
    void invoke("acknowledge_emulator_payload", { stream, sequence }).catch(() => {});
  }
  const tab = tabs.find((one) => one.kind === "emulator" && one.stream === stream);
  if (!tab) return;
  const host = groupOf(tab.pane)?.emulatorView;
  const frame = host?.querySelector(".emulator-frame");
  if (!frame) return;
  // 이 자리는 그룹의 것이고, 같은 그룹의 에뮬레이터 탭들이 그것 하나를 나눠
  // 쓴다(22731과 같은 사실). 가려진 탭의 프레임을 여기에 앉히면 앞에 있는
  // 탭의 화면이 남의 기기로 바뀌고, 아래의 `frame.hidden = false`와 쪽지
  // 감추기가 그 탭이 아직 기다리고 있는 말을 대신 지운다. 임자가 없는
  // 자리는 아무도 보고 있지 않으므로 그대로 받는다 — 첫 그림이 첫
  // paintEmulatorView보다 빨리 와도 잃지 않기 위해서다.
  if (host._emulatorTab && host._emulatorTab !== tab) return;
  const was = emulatorFrames.get(stream);
  let url;
  try {
    url = URL.createObjectURL(new Blob([bytes], { type: mime }));
  } catch {
    return;
  }
  emulatorFrames.set(stream, url);
  // onload 속성이라 프레임마다 갈아끼워도 리스너가 쌓이지 않는다 — 크기가
  // 같은 다음 그림은 그냥 앉고, 첫 그림과 회전만 판을 다시 잰다(1-g45).
  //
  // 이제 이 자리가 지는 것은 치수뿐이다. 다음 장이 앞 장의 로드를 끊으면 이
  // 되불림은 그 한 장에 대해 건너뛰어지고, 실제로 앉는 다음 그림이 같은
  // 조건을 다시 재므로 스스로 낫는다 — 다만 첫 치수가 반드시 첫 장에서
  // 온다는 보장은 이제 없다.
  frame.onload = () => {
    if (
      frame.naturalWidth > 0 &&
      (tab.screenSize?.width !== frame.naturalWidth ||
        tab.screenSize?.height !== frame.naturalHeight)
    ) {
      tab.screenSize = { width: frame.naturalWidth, height: frame.naturalHeight };
      layoutEmulatorScreen(host, tab);
    }
  };
  frame.src = url;
  frame.hidden = false;
  const note = host.querySelector(".emulator-note");
  if (note) note.hidden = true;
  if (was) URL.revokeObjectURL(was);
  if (!tab.live) {
    tab.live = true;
    paintEmulatorView(tab);
    tab.engaged = undefined;
    reportEmulatorAttention(host, emulatorAttentionOf(host));
  }
}

listen("emulator:frame", (event) => {
  const { stream, bytes, sequence, mime = "image/jpeg" } = event.payload;
  try {
    receiveEmulatorFrame(stream, base64Bytes(bytes), sequence, mime);
  } catch {
    if (Number.isSafeInteger(sequence)) {
      void invoke("acknowledge_emulator_payload", { stream, sequence }).catch(() => {});
    }
  }
});

/* 입력 문이 열렸다는 소식. 스트림을 여는 대답에 실려 오지 않는 이유는 그것을
 * 알아내는 값이 헬퍼의 콜드 스타트이고, 첫 그림은 그 값을 기다릴 이유가 없기
 * 때문이다 — 판은 그동안 그리고 있고, 만질 수 있게 되는 순간 이 말이 온다. */
listen("emulator:capability", (event) => {
  const { stream, interactive } = event.payload;
  const tab = tabs.find((one) => one.kind === "emulator" && one.stream === stream);
  if (!tab || tab.interactive === interactive) return;
  tab.interactive = interactive;
  paintEmulatorView(tab);
});

listen("emulator:note", (event) => {
  const { stream, code, note } = event.payload;
  const message = emulatorNoteMessage(code, note);
  const tab = tabs.find((one) => one.kind === "emulator" && one.stream === stream);
  if (!tab) return;
  /* 기기가 꺼진 것은 스트림의 병이 아니다. 펌프는 그 자리에서 기다리다가
   * 기기가 돌아오면 같은 판에 새 스트림을 잇는다 — 여기서 비디오 복구로
   * 넘어가면 멀쩡한 스트림을 헐고 느린 녹화 길로 내려앉는다. 판은 말만
   * 바꾸고, 첫 그림이 오는 순간 `live`가 스스로 되살아난다. */
  if (code === EMULATOR_DEVICE_OFFLINE) {
    sayInEmulatorNote(tab, message);
    if (tab.live) {
      tab.live = false;
      paintEmulatorView(tab);
    }
    return;
  }
  if (tab.video) {
    void recoverEmulatorVideo(tab, stream, message);
    return;
  }
  sayInEmulatorNote(tab, message);
  if (tab.live) {
    tab.live = false;
    paintEmulatorView(tab);
  }
});

/* 팔레트의 에뮬레이터 문(1-g28): 스트림을 열고 그 거울을 탭으로 세운다 —
 * Orca처럼 창 '안'이다 (라이브 보고 2026-08-15 "orca는 창안에뜸"). */
let mobileEmulatorList = [];

/* 두 플랫폼을 한 목록으로: 선택기가 iOS 시뮬레이터와 Android AVD를 함께
 * 든다. value는 `<platform>:<id>` — id는 udid(iOS)이거나 AVD 이름(Android). */
async function refreshEmulatorFleet() {
  const [ios, android] = await Promise.all([
    invoke("mobile_emulators", {}).catch(() => []),
    invoke("android_emulators", {}).catch(() => []),
  ]);
  mobileEmulatorList = [
    ...(Array.isArray(ios) ? ios : []).map((device) => ({
      platform: "ios",
      id: device.udid,
      name: device.name,
    })),
    ...(Array.isArray(android) ? android : []).map((device) => ({
      platform: "android",
      id: device.avd,
      name: device.avd,
    })),
  ];
  return mobileEmulatorList;
}

/* 이 창이 주는 에뮬레이터 탭 이름. 스트림이 아니라 창이 이름을 주는 이유는
 * 스트림이 기기를 갈아탈 때마다 바뀌기 때문이다 — 스트림을 찾는 자리는 전부
 * `tab.stream`을 보므로 이름에서 스트림을 읽어 가는 손은 없다. */
let emulatorTabSeq = 0;

/* 새 에뮬레이터 탭: 판을 먼저 세우고, 붙는 일은 기기 갈아타기와 같은 문으로
 * 보낸다.
 *
 * 판을 먼저 세우는 이유는 원본이 그 이유를 자기 주석에 적어 두었다 —
 * `open-mobile-emulator-tab.ts:88`의 동기 마운트가 `:100`의 attach await보다
 * 앞이고, 주석은 "the pane is visible but inert while serve-sim settles"라고
 * 말한다. 기다린 뒤에 세우면 그 사이 사람은 빈 무대를 본다(실측 609ms).
 *
 * 붙는 절차 — 이진 문 만들기·스트림 시작·이미 붙어 있던 스트림을 그 탭에
 * 넘겨주기·이름표 갈아입기·H264 터널로 갈아타기 — 는 `switchEmulatorDevice`가
 * 이미 전부 들고 있다. 여기서 다시 쓰지 않는다. */
async function openEmulatorTab(platform = "ios", device, { from = null, agent = false } = {}) {
  const caller = from === null ? null : tabOfTerm(from);
  const away = caller !== null && caller.worktree !== activeWorktreePath;
  if (agent && caller === null) {
    toast(t(
      "emulator.agentOpenUnseated",
      "에이전트가 에뮬레이터를 열었지만 요청한 터미널을 알 수 없어, 현재 그룹에 비활성 탭으로 추가했습니다.",
    ));
  }
  const focus = !agent && !away;
  const stood = !focus ? null : caller !== null ? standBeside(caller.pane) : standBesideFocused();
  if (stood !== null) optimizeRichStageGroup(stood);
  emulatorTabSeq += 1;
  const id = `emulator:${emulatorTabSeq}`;
  openTab({
    id,
    kind: "emulator",
    platform,
    deviceId: device ?? null,
    interactive: false,
    working: true,
    live: false,
    emulatorEpoch: 0,
    ...(caller === null ? {} : { worktree: caller.worktree, pane: caller.pane }),
    ...(stood === null ? {} : { pane: stood }),
    // 누구의 거울인가(t-6336): 그 판의 일이 끝나 기기가 반납되면 이 탭이 걷힌다.
    ...(caller === null ? {} : { borrower: from }),
  }, { focus });
  if (stood !== null) persistStageLayouts();
  const tab = tabs.find((one) => one.id === id);
  if (!tab) return;
  // 기기 목록은 첫 그림과 인과가 없다 — 고르는 상자를 채우려는 것뿐이므로
  // 붙는 길을 막지 않고 따로 채운다.
  void refreshEmulatorFleet()
    .then(() => {
      if (tabs.includes(tab) && stillShowing(tab)) paintEmulatorView(tab);
    })
    .catch(() => {});
  await switchEmulatorDevice(tab, platform, device, {
    focus,
    borrower: caller === null ? null : from,
  });
}

/* A Computer Use agent opens the exact same in-window surface as the palette.
 * Revalidate the event at the frontend boundary: emitted payloads are data,
 * never instructions or a model-specific device shortcut. The backend fleet
 * lookup decides which installed device is available when `device` is absent.
 * `term` is the pane whose door asked (t-6379): the mirror is seated in that
 * pane's checkout, and only a whole number names one. */
listen("emulator:agent-open", (event) => {
  if (isPopout) return;
  const payload = event?.payload ?? {};
  const platform = payload.platform;
  if (platform !== "ios" && platform !== "android") return;
  const candidate = typeof payload.device === "string" ? payload.device : "";
  const device = candidate.trim() && candidate.length <= 512 ? candidate : undefined;
  const from = Number.isInteger(payload.term) && payload.term >= 0 ? payload.term : null;
  void openEmulatorTab(platform, device, { from, agent: true });
});

/* A device an agent borrowed was returned (t-6336): its borrower's work
 * ended, and the backend has already stopped its streams and put it down.
 * The mirrors that agent opened of it go with it — a mirror of a device that
 * is off stood for three hours on 09-23 (14:49–18:00). A mirror the person
 * opened is theirs and stays. */
listen("emulator:loan-returned", (event) => {
  if (isPopout) return;
  const { platform, device } = event?.payload ?? {};
  if (typeof device !== "string" || device === "") return;
  for (const tab of tabs.filter((one) => one.kind === "emulator"
    && one.borrower != null
    && one.platform === platform
    && (one.deviceId === device || one.udid === device))) {
    closeTab(tab.id);
  }
});

/* 「빌린 기기 n · 마지막 사용」 — how many devices agents' panes borrowed and
 * when one was last used (t-6336). Standing only while something is lent,
 * and read again once a minute while it stands, because a borrowed device's
 * last use moves with every door verb and nothing announces that. */
const EMULATOR_LOANS_TICK_MS = 60_000;
let emulatorLoans = { count: 0, lastUsedMs: null };

/* The loan book's one sentence, for the status bar's chip and for the task
 * board's machine strip (t-6588) — one state, one sentence, two places it
 * stands. Empty while nothing is lent. */
function emulatorLoansWords(now) {
  const { count, lastUsedMs } = emulatorLoans;
  if (count === 0) return "";
  return lastUsedMs === null || now - lastUsedMs < 60_000
    ? t("emulator.loansNow", "빌린 기기 {{count}} · 방금 사용", { count })
    : t("emulator.loans", "빌린 기기 {{count}} · 마지막 사용 {{ago}} 전", {
        count,
        ago: agoWord(lastUsedMs, now),
      });
}

function paintEmulatorLoans(summary) {
  const count = Number.isSafeInteger(summary?.count) && summary.count > 0 ? summary.count : 0;
  const lastUsedMs = Number.isFinite(summary?.lastUsedMs) ? summary.lastUsedMs : null;
  emulatorLoans = { count, lastUsedMs };
  const chip = el("sb-loans");
  chip.hidden = count === 0;
  if (count > 0) say(el("sb-loans-words"), () => emulatorLoansWords(Date.now()));
  emulatorLoansTick.sync();
}

function refreshEmulatorLoans() {
  void invoke("emulator_loans").then(paintEmulatorLoans).catch(() => {});
}

const emulatorLoansTick = idlePoller({
  wanted: () => emulatorLoans.count > 0,
  every: EMULATOR_LOANS_TICK_MS,
  tick: refreshEmulatorLoans,
  onResume: refreshEmulatorLoans,
});

listen("emulator:loans", (event) => {
  if (isPopout) return;
  paintEmulatorLoans(event?.payload);
});
if (!isPopout) refreshEmulatorLoans();

/* `zerocode-ssh open` — the shell is already connected when this arrives.
 *
 * The backend dials, because that is what lets `open` answer the agent with a
 * pane id at once; the only thing left is the seat, which is this window's to
 * give. So this mounts a shell that EXISTS rather than starting one, and a
 * payload naming a term this window never made simply finds no screen —
 * `mountTermTab` builds the view, and the backend is the only thing that can
 * feed it. Same revalidation as the emulator door: emitted payloads are data,
 * never instructions.
 *
 * Seated where it was asked for (t-66346), by the emulator door's rule:
 * `from` is the terminal whose door asked, read off the pane key the door
 * presented — never a word of the command — and the tab goes into that
 * terminal's checkout and group. Asked from another checkout, it stands there
 * and the person's screen stays as it was (10-20 15:58: an SSH tab another
 * project's agent opened stood on the stage the person was reading, and took
 * it); asked from the checkout in front, it stands beside the pane that asked
 * and takes the keyboard, as before; asked from a terminal this window cannot
 * name, it is added to the current group without taking anything, and a line
 * says why. Then the window says where it seated it, for the agent's answer
 * (`seatedIn`). */
listen("ssh:agent-open", (event) => {
  if (isPopout) return;
  const payload = event?.payload ?? {};
  const term = payload.term;
  if (!Number.isInteger(term) || term < 0) return;
  const label = typeof payload.label === "string" && payload.label.trim()
    ? payload.label.slice(0, 200)
    : undefined;
  const remoteHost = typeof payload.remoteHost === "string" && payload.remoteHost.trim()
    ? payload.remoteHost.slice(0, 512)
    : undefined;
  const from = Number.isInteger(payload.from) && payload.from >= 0 ? payload.from : null;
  const caller = from === null ? null : tabOfTerm(from);
  if (caller === null) {
    toast(t(
      "ssh.agentOpenUnseated",
      "에이전트가 터미널을 열었지만 요청한 터미널을 알 수 없어, 현재 그룹에 비활성 탭으로 추가했습니다.",
    ));
  }
  const focus = caller !== null && caller.worktree === activeWorktreePath;
  mountTermTab(term, {
    ...(label === undefined ? {} : { label }),
    ...(remoteHost === undefined ? {} : { remoteHost }),
    ...(caller === null ? {} : { worktree: caller.worktree, pane: caller.pane }),
  }, { placement: "tab", focus });
  const seated = tabOfTerm(term);
  void invoke("ssh_agent_seated", {
    term,
    worktree: seated?.worktree ?? null,
    group: seated?.pane ?? null,
  }).catch(() => {});
});

